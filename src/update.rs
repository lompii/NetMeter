//! Автообновление: NetMeter сам смотрит последний релиз на GitHub (lompii/NetMeter),
//! предлагает обновиться и по кнопке скачивает установщик и ставит его поверх (с прежними настройками).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use windows_sys::Win32::Networking::WinHttp::*;

use crate::ui;
use crate::util::*;
use crate::{with_app, App};

const API: &str = "https://api.github.com/repos/lompii/NetMeter/releases/latest";
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Default)]
pub struct Release {
    pub tag: String,
    pub url: String,
    pub notes: String,
}

#[derive(Default)]
pub struct UpdState {
    pub checking: bool,
    pub downloading: bool,
    pub newer: Option<Release>,
    /// последняя проверка прошла, обновлений нет
    pub up_to_date: bool,
    pub error: String,
    pub progress: f64,
    shown: bool,
}

pub type Upd = Arc<Mutex<UpdState>>;

/// "v1.4.1" → [1, 4, 1]
fn ver(s: &str) -> Vec<u32> {
    s.trim_start_matches(['v', 'V']).split(|c: char| !c.is_ascii_digit())
        .filter(|x| !x.is_empty()).map(|x| x.parse().unwrap_or(0)).collect()
}

fn newer(tag: &str) -> bool {
    let (mut a, mut b) = (ver(tag), ver(CURRENT));
    let n = a.len().max(b.len());
    a.resize(n, 0);
    b.resize(n, 0);
    a > b
}

/// HTTPS GET через WinHTTP (системный прокси, переадресации). `progress` — доля скачанного.
fn http_get(url: &str, mut progress: impl FnMut(f64)) -> Result<Vec<u8>, String> {
    let rest = url.strip_prefix("https://").ok_or("https only")?;
    let (host, path) = rest.split_once('/').map(|(h, p)| (h, format!("/{p}"))).unwrap_or((rest, "/".into()));
    unsafe {
        let ua = w(&format!("NetMeter/{CURRENT}"));
        let s = WinHttpOpen(ua.as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, std::ptr::null(), std::ptr::null(), 0);
        if s.is_null() {
            return Err(format!("WinHttpOpen {}", windows_sys::Win32::Foundation::GetLastError()));
        }
        let close = |h: *mut core::ffi::c_void| { WinHttpCloseHandle(h); };
        WinHttpSetTimeouts(s, 10_000, 10_000, 15_000, 30_000);
        let c = WinHttpConnect(s, w(host).as_ptr(), INTERNET_DEFAULT_HTTPS_PORT as u16, 0);
        if c.is_null() {
            close(s);
            return Err("connect".into());
        }
        let r = WinHttpOpenRequest(c, w("GET").as_ptr(), w(&path).as_ptr(), std::ptr::null(), std::ptr::null(),
                                   std::ptr::null(), WINHTTP_FLAG_SECURE);
        let fail = |what: &str| {
            let e = windows_sys::Win32::Foundation::GetLastError();
            format!("{what} ({e})")
        };
        let result = (|| {
            if r.is_null() {
                return Err(fail("request"));
            }
            let hdr = w("Accept: application/vnd.github+json, application/octet-stream\r\n");
            if WinHttpSendRequest(r, hdr.as_ptr(), u32::MAX, std::ptr::null(), 0, 0, 0) == 0 {
                return Err(fail("send"));
            }
            if WinHttpReceiveResponse(r, std::ptr::null_mut()) == 0 {
                return Err(fail("receive"));
            }
            let mut status = 0u32;
            let mut len = 4u32;
            WinHttpQueryHeaders(r, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, std::ptr::null(),
                                &mut status as *mut u32 as *mut _, &mut len, std::ptr::null_mut());
            if status != 200 {
                return Err(format!("HTTP {status}"));
            }
            let mut total = 0u32;
            let mut len = 4u32;
            WinHttpQueryHeaders(r, WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER, std::ptr::null(),
                                &mut total as *mut u32 as *mut _, &mut len, std::ptr::null_mut());
            let mut out = Vec::new();
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                let mut got = 0u32;
                if WinHttpReadData(r, buf.as_mut_ptr() as *mut _, buf.len() as u32, &mut got) == 0 {
                    return Err(fail("read"));
                }
                if got == 0 {
                    break;
                }
                out.extend_from_slice(&buf[..got as usize]);
                if total > 0 {
                    progress(out.len() as f64 / total as f64);
                }
                if out.len() > 64 * 1024 * 1024 {
                    return Err("too big".into());
                }
            }
            Ok(out)
        })();
        if !r.is_null() {
            close(r);
        }
        close(c);
        close(s);
        result
    }
}

fn check(st: Upd) {
    {
        let mut g = st.lock().unwrap();
        if g.checking || g.downloading {
            return;
        }
        g.checking = true;
        g.error.clear();
    }
    std::thread::spawn(move || {
        let r = http_get(API, |_| {}).and_then(|b| serde_json::from_slice::<Value>(&b).map_err(|e| e.to_string()));
        let mut g = st.lock().unwrap();
        g.checking = false;
        match r {
            Ok(v) => {
                let tag = v.get("tag_name").and_then(|t| t.as_str()).unwrap_or("").to_string();
                let url = v.get("assets").and_then(|a| a.as_array()).into_iter().flatten()
                    .filter_map(|a| a.get("browser_download_url").and_then(|u| u.as_str()))
                    .find(|u| { let l = u.to_lowercase(); l.ends_with(".exe") && l.contains("setup") })
                    .unwrap_or("").to_string();
                let notes = v.get("body").and_then(|b| b.as_str()).unwrap_or("").chars().take(700).collect();
                if !tag.is_empty() && newer(&tag) && !url.is_empty() {
                    log(&format!("обновление: есть {tag}"));
                    g.newer = Some(Release { tag, url, notes });
                    g.up_to_date = false;
                } else {
                    g.newer = None;
                    g.up_to_date = true;
                }
            }
            Err(e) => {
                log(&format!("обновление: проверка не удалась: {e}"));
                g.error = e;
            }
        }
    });
}

/// Скачать установщик и запустить его в режиме обновления. NetMeter закроет сам установщик.
fn download_and_install(st: Upd) {
    let Some(rel) = ({
        let mut g = st.lock().unwrap();
        if g.downloading {
            return;
        }
        g.downloading = true;
        g.progress = 0.0;
        g.error.clear();
        g.newer.clone()
    }) else { return };
    std::thread::spawn(move || {
        let st2 = st.clone();
        let r = http_get(&rel.url, |f| st2.lock().unwrap().progress = f).and_then(|data| {
            // настоящий ли это exe
            if data.len() < 100 * 1024 || &data[..2] != b"MZ" {
                return Err("bad file".into());
            }
            let p = std::env::temp_dir().join(format!("NetMeterSetup-{}.exe", rel.tag));
            std::fs::write(&p, &data).map_err(|e| e.to_string())?;
            Ok(p)
        });
        match r {
            Ok(p) => {
                log(&format!("обновление: скачано {}, запускаю установщик", p.display()));
                let ok = std::process::Command::new(&p).arg("--update").spawn().is_ok();
                if ok {
                    with_app_exit();
                } else {
                    st.lock().unwrap().error = "не удалось запустить установщик".into();
                }
            }
            Err(e) => {
                log(&format!("обновление: скачать не удалось: {e}"));
                let mut g = st.lock().unwrap();
                g.error = e;
                g.downloading = false;
            }
        }
    });
}

/// Попросить главное окно закрыться (из любого потока).
fn with_app_exit() {
    let h = HOST.lock().unwrap().0;
    if h != 0 {
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                h as _, windows_sys::Win32::UI::WindowsAndMessaging::WM_CLOSE, 0, 0);
        }
    }
}

struct HostHwnd(isize);
static HOST: Mutex<HostHwnd> = Mutex::new(HostHwnd(0));
static NEXT: Mutex<Option<Instant>> = Mutex::new(None);

impl App {
    pub fn updates_on(&self) -> bool {
        self.cfg.v.get("check_updates").and_then(|v| v.as_bool()).unwrap_or(true)
    }

    /// Раз в секунду: через 30 с после запуска и потом раз в 12 часов — проверка; новая версия — окошко.
    pub fn update_tick(&mut self) {
        HOST.lock().unwrap().0 = self.hwnd as isize;
        let due = {
            let mut n = NEXT.lock().unwrap();
            let now = Instant::now();
            let t = *n.get_or_insert(now + Duration::from_secs(30));
            if now >= t {
                *n = Some(now + Duration::from_secs(12 * 3600));
                true
            } else {
                false
            }
        };
        if due && self.updates_on() {
            check(self.upd.clone());
        }
        let show = {
            let mut g = self.upd.lock().unwrap();
            match &g.newer {
                Some(r) if !g.shown && self.cfg.s("update_skip") != r.tag => {
                    g.shown = true;
                    true
                }
                _ => false,
            }
        };
        if show {
            open_window(self.upd.clone());
        }
    }

    pub fn update_check_now(&mut self) {
        self.upd.lock().unwrap().up_to_date = false;
        check(self.upd.clone());
        open_window(self.upd.clone());
    }

    pub fn update_available(&self) -> Option<String> {
        self.upd.lock().unwrap().newer.as_ref().map(|r| r.tag.clone())
    }
}

/// Окно «Обновление NetMeter».
pub fn open_window(st: Upd) {
    ui::open("Обновление NetMeter", 480.0, 300, Box::new(move |u| {
        let g = st.lock().unwrap();
        let mut keep = true;
        u.text(&format!("установленная версия {CURRENT}"), ui::DIM);
        u.gap(8.0);
        let mut action = 0; // 1 — обновить, 2 — позже, 3 — проверить
        if g.checking {
            u.text("Проверяю…", ui::FG);
        } else if let Some(r) = g.newer.clone() {
            u.text_f(&format!("Доступна новая версия {}", r.tag), ui::GOOD, crate::ui::Font::Bold);
            if !r.notes.trim().is_empty() {
                u.gap(6.0);
                u.text("Что нового", ui::FG);
                u.gap(2.0);
                u.text(r.notes.trim(), ui::DIM);
            }
            u.gap(12.0);
            if g.downloading {
                u.text("Скачиваю…", ui::FG);
                u.gap(4.0);
                u.progress(g.progress);
            } else {
                u.row(|u| {
                    if u.button("Обновить", true) {
                        action = 1;
                    }
                    if u.button("Позже", false) {
                        action = 2;
                    }
                });
            }
        } else if !g.error.is_empty() {
            u.text(&format!("Не удалось проверить обновления: {}", g.error), ui::BAD);
            u.gap(10.0);
            u.row(|u| {
                if u.button("Проверить сейчас", false) {
                    action = 3;
                }
                if u.button("Закрыть", true) {
                    action = 2;
                }
            });
        } else {
            u.text_f("Установлена последняя версия", ui::GOOD, crate::ui::Font::Bold);
            u.gap(12.0);
            if u.button("Закрыть", true) {
                action = 2;
            }
        }
        if !g.error.is_empty() && g.newer.is_some() {
            u.gap(6.0);
            u.text(&format!("Не удалось скачать обновление: {}", g.error), ui::BAD);
        }
        let tag = g.newer.as_ref().map(|r| r.tag.clone());
        drop(g);
        match action {
            1 => download_and_install(st.clone()),
            2 => {
                if let Some(t) = tag {
                    with_app(|a| a.cfg.set("update_skip", json!(t)));
                }
                keep = false;
            }
            3 => check(st.clone()),
            _ => {}
        }
        keep
    }));
}
