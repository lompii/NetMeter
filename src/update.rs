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

/// Описание релиза с GitHub (Markdown) → обычный текст: без #, **, `, списки — с «•».
pub fn plain(md: &str) -> String {
    let mut out = Vec::new();
    for line in md.replace("\r", "").lines() {
        let mut l = line.trim_end().to_string();
        let t = l.trim_start();
        if t.starts_with('#') {
            l = t.trim_start_matches('#').trim().to_string();
        } else if let Some(r) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")) {
            l = format!("• {}", r.trim());
        }
        let l = l.replace("**", "").replace("__", "").replace('`', "");
        // [текст](ссылка) → текст
        let mut res = String::new();
        let mut rest = l.as_str();
        while let Some(i) = rest.find('[') {
            match (rest[i..].find("]("), rest[i..].find(')')) {
                (Some(a), Some(b)) if a < b => {
                    res.push_str(&rest[..i]);
                    res.push_str(&rest[i + 1..i + a]);
                    rest = &rest[i + b + 1..];
                }
                _ => break,
            }
        }
        res.push_str(rest);
        // не больше одной пустой строки подряд
        if res.is_empty() && out.last().map_or(true, |x: &String| x.is_empty()) {
            continue;
        }
        out.push(res);
    }
    out.join("\n").trim().to_string()
}

/// Короткий номер: "1.5.0" → "1.5".
pub fn short(v: &str) -> &str {
    v.strip_suffix(".0").unwrap_or(v)
}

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
pub(crate) fn http_get(url: &str, mut progress: impl FnMut(f64)) -> Result<Vec<u8>, String> {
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
        // GitHub API без входа — 60 запросов в час на адрес; кончились (403) — узнаём версию со страницы релизов
        let r = http_get(API, |_| {}).and_then(|b| serde_json::from_slice::<Value>(&b).map_err(|e| e.to_string()))
            .or_else(|e| latest_from_page().ok_or(e));
        let mut g = st.lock().unwrap();
        g.checking = false;
        match r {
            Ok(v) => {
                let tag = v.get("tag_name").and_then(|t| t.as_str()).unwrap_or("").to_string();
                let url = v.get("assets").and_then(|a| a.as_array()).into_iter().flatten()
                    .filter_map(|a| a.get("browser_download_url").and_then(|u| u.as_str()))
                    .find(|u| { let l = u.to_lowercase(); l.ends_with(".exe") && l.contains("setup") })
                    .unwrap_or("").to_string();
                let notes = plain(v.get("body").and_then(|b| b.as_str()).unwrap_or("")).chars().take(900).collect();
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

/// Последний релиз без GitHub API: страница /releases/latest переадресует на /releases/tag/vX.
/// Возвращает ответ в том же виде, что и API (tag_name, assets[].browser_download_url).
fn latest_from_page() -> Option<Value> {
    let b = http_get("https://github.com/lompii/NetMeter/releases/latest", |_| {}).ok()?;
    let page = String::from_utf8_lossy(&b);
    let i = page.find("/lompii/NetMeter/releases/tag/v")? + "/lompii/NetMeter/releases/tag/v".len();
    let ver: String = page[i..].chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    let ver = ver.trim_end_matches('.').to_string();
    if ver.is_empty() {
        return None;
    }
    let url = format!("https://github.com/lompii/NetMeter/releases/download/v{ver}/NetMeterSetup-{ver}.exe");
    Some(serde_json::json!({ "tag_name": format!("v{ver}"), "assets": [{ "browser_download_url": url }], "body": "" }))
}

/// Скачать установщик и запустить его в режиме обновления. NetMeter закроет сам установщик.
fn download_and_install(st: Upd) {
    let Some(rel) = st.lock().unwrap().newer.clone() else { return };
    install_release(st, rel);
}

/// Скачать установщик этого релиза и поставить поверх (обновление или откат).
fn install_release(st: Upd, rel: Release) {
    {
        let mut g = st.lock().unwrap();
        if g.downloading {
            return;
        }
        g.downloading = true;
        g.progress = 0.0;
        g.error.clear();
    }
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
                match launch(&p) {
                    Ok(()) => with_app_exit(),
                    Err(e) => {
                        log(&format!("обновление: не удалось запустить установщик: {e}"));
                        let mut g = st.lock().unwrap();
                        g.error = format!("не удалось запустить установщик ({e})");
                        g.downloading = false;
                    }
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

/// Запустить скачанный установщик. Свежий exe может несколько секунд держать антивирус —
/// поэтому несколько попыток, а напоследок — через оболочку Windows (она же спросит права, если нужно).
fn launch(p: &std::path::Path) -> Result<(), String> {
    std::thread::sleep(Duration::from_millis(700));
    let mut last = String::new();
    for _ in 0..10 {
        match std::process::Command::new(p).arg("--update").spawn() {
            Ok(_) => return Ok(()),
            Err(e) => {
                last = e.to_string();
                std::thread::sleep(Duration::from_millis(1000));
            }
        }
    }
    let r = unsafe {
        windows_sys::Win32::UI::Shell::ShellExecuteW(std::ptr::null_mut(), w("open").as_ptr(),
            w(&p.display().to_string()).as_ptr(), w("--update").as_ptr(), std::ptr::null(), 1)
    } as isize;
    if r > 32 { Ok(()) } else { Err(format!("{last}; ShellExecute {r}")) }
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

/// Все релизы с установщиком: (тег, ссылка, дата), новые сверху.
fn list_releases() -> Result<Vec<Release>, String> {
    let b = http_get("https://api.github.com/repos/lompii/NetMeter/releases?per_page=30", |_| {})?;
    let v: Value = serde_json::from_slice(&b).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for r in v.as_array().into_iter().flatten() {
        if r.get("draft").and_then(|d| d.as_bool()).unwrap_or(false) {
            continue;
        }
        let tag = r.get("tag_name").and_then(|t| t.as_str()).unwrap_or("").to_string();
        let url = r.get("assets").and_then(|a| a.as_array()).into_iter().flatten()
            .filter_map(|a| a.get("browser_download_url").and_then(|u| u.as_str()))
            .find(|u| { let l = u.to_lowercase(); l.ends_with(".exe") && l.contains("setup") })
            .unwrap_or("").to_string();
        let date = r.get("published_at").and_then(|d| d.as_str()).unwrap_or("").chars().take(10).collect();
        if !tag.is_empty() && !url.is_empty() {
            out.push(Release { tag, url, notes: date });
        }
    }
    out.sort_by(|a, b| ver(&b.tag).cmp(&ver(&a.tag)));
    Ok(out)
}

/// Окно «Откатить на прошлую версию»: список версий с GitHub, установка любой из них.
pub fn open_rollback() {
    let st: Upd = Default::default();
    let list: Arc<Mutex<Option<Result<Vec<Release>, String>>>> = Arc::new(Mutex::new(None));
    {
        let list = list.clone();
        std::thread::spawn(move || *list.lock().unwrap() = Some(list_releases()));
    }
    ui::open("Другая версия NetMeter", 460.0, 300, Box::new(move |u| {
        let mut keep = true;
        u.text(&format!("{} {}", crate::i18n::tr("установленная версия"), short(CURRENT)), ui::DIM);
        u.text("Если новая версия работает хуже — поставь прошлую. Настройки и статистика сохранятся.", ui::DIM);
        u.gap(10.0);
        let g = st.lock().unwrap();
        let downloading = g.downloading;
        let (progress, err) = (g.progress, g.error.clone());
        drop(g);
        if downloading {
            u.text("Скачиваю…", ui::FG);
            u.progress(progress);
            return true;
        }
        let mut pick: Option<Release> = None;
        match &*list.lock().unwrap() {
            None => u.text("Загружаю список версий…", ui::DIM),
            Some(Err(e)) => u.text(&format!("Не удалось проверить обновления: {e}"), ui::BAD),
            Some(Ok(rels)) => {
                for r in rels {
                    let cur = ver(&r.tag) == ver(CURRENT);
                    let right = if cur { crate::i18n::tr("установлена").into_owned() } else { r.notes.clone() };
                    if u.list_row(&r.tag, &right, if cur { ui::GOOD } else { ui::FG }, cur) && !cur {
                        pick = Some(r.clone());
                    }
                }
                if rels.is_empty() {
                    u.text("Версий на GitHub пока нет.", ui::DIM);
                }
            }
        }
        if !err.is_empty() {
            u.text(&format!("Не удалось скачать обновление: {err}"), ui::BAD);
        }
        if let Some(r) = pick {
            let older = ver(&r.tag) < ver(CURRENT);
            if !older || ui::msg(u.hwnd, &format!("{} {}?", crate::i18n::tr("Установить версию"), r.tag),
                                 windows_sys::Win32::UI::WindowsAndMessaging::MB_YESNO
                                     | windows_sys::Win32::UI::WindowsAndMessaging::MB_ICONQUESTION)
                == windows_sys::Win32::UI::WindowsAndMessaging::IDYES {
                // чтобы старая версия сразу не предложила обновиться обратно — новые версии до этой «отложены»
                if older {
                    let newest = with_app(|a| a.update_available()).flatten()
                        .unwrap_or_else(|| format!("v{}", short(CURRENT)));
                    with_app(|a| a.cfg.set("update_skip", json!(newest)));
                }
                install_release(st.clone(), r);
            }
        }
        u.gap(12.0);
        if u.button("Закрыть", true) {
            keep = false;
        }
        keep
    }));
}

/// После обновления — один раз окно «NetMeter обновлён до X» с описанием этой версии с GitHub.
fn show_whats_new(prev: String) {
    std::thread::spawn(move || {
        let tag = format!("v{}", short(CURRENT));
        let url = format!("https://api.github.com/repos/lompii/NetMeter/releases/tags/{tag}");
        let notes = http_get(&url, |_| {}).ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .and_then(|v| v.get("body").and_then(|b| b.as_str()).map(plain))
            .unwrap_or_default();
        *WHATS_NEW.lock().unwrap() = Some((prev, notes));
    });
}

static WHATS_NEW: Mutex<Option<(String, String)>> = Mutex::new(None);

fn open_whats_new(prev: String, notes: String) {
    ui::open("Обновление NetMeter", 480.0, 1000, Box::new(move |u| {
        u.text_f(&format!("{} {}", crate::i18n::tr("NetMeter обновлён до"), short(CURRENT)), ui::GOOD, crate::ui::Font::Bold);
        if !prev.is_empty() {
            u.text(&format!("{} {}", crate::i18n::tr("было:"), short(&prev)), ui::DIM);
        }
        if !notes.is_empty() {
            u.gap(8.0);
            u.text("Что нового", ui::FG);
            u.gap(2.0);
            u.text(&notes, ui::DIM);
        }
        u.gap(14.0);
        !u.button("Отлично", true)
    }));
}

impl App {
    pub fn updates_on(&self) -> bool {
        self.cfg.v.get("check_updates").and_then(|v| v.as_bool()).unwrap_or(true)
    }

    /// Раз в секунду: через 30 с после запуска и потом раз в 12 часов — проверка; новая версия — окошко.
    pub fn update_tick(&mut self) {
        HOST.lock().unwrap().0 = self.hwnd as isize;
        // первая секунда после запуска: запоминаем версию, после обновления — «что нового»
        let last = self.cfg.s("last_run_version");
        if last != CURRENT {
            self.cfg.set("last_run_version", json!(CURRENT));
            self.cfg.v.remove("update_skip");
            // в 1.4 версия ещё не запоминалась: старые настройки есть — значит, это обновление
            if !last.is_empty() || self.cfg.v.contains_key("offsets_v2") {
                show_whats_new(last);
            }
        }
        if let Some((prev, notes)) = WHATS_NEW.lock().unwrap().take() {
            open_whats_new(prev, notes);
        }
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
        {
            let mut g = self.upd.lock().unwrap();
            g.up_to_date = false;
            // окно уже открыто вручную — автоматически второе не открываем
            g.shown = true;
        }
        check(self.upd.clone());
        open_window(self.upd.clone());
    }

    pub fn update_available(&self) -> Option<String> {
        self.upd.lock().unwrap().newer.as_ref().map(|r| r.tag.clone())
    }
}

/// Окно обновления уже открыто — не открываем второе, а показываем его.
static WIN: Mutex<isize> = Mutex::new(0);

/// Окно «Обновление NetMeter» (одно на всю программу).
pub fn open_window(st: Upd) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{IsWindow, SetForegroundWindow, ShowWindow, SW_RESTORE};
    {
        let h = *WIN.lock().unwrap();
        if h != 0 && unsafe { IsWindow(h as _) } != 0 {
            unsafe {
                ShowWindow(h as _, SW_RESTORE);
                SetForegroundWindow(h as _);
            }
            return;
        }
    }
    let h = open_window_inner(st);
    *WIN.lock().unwrap() = h as isize;
}

fn open_window_inner(st: Upd) -> windows_sys::Win32::Foundation::HWND {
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
    }))
}
