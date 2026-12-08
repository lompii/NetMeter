//! Zapret (обход блокировок): запущен ли он и где лежит Zapret Desk.
//! Только смотрим список процессов и запускаем программу — в сам zapret не лезем.

use std::path::PathBuf;

use crate::util::*;

/// Ядро zapret (winws) работает — значит обход включён.
pub fn running(procs: &[(u32, u32, String)]) -> bool {
    procs.iter().any(|p| matches!(p.2.as_str(), "winws.exe" | "winws2.exe"))
}

pub fn desk_running(procs: &[(u32, u32, String)]) -> bool {
    procs.iter().any(|p| p.2 == "zapretdesk.exe")
}

/// Где Zapret Desk: путь из настроек, иначе рабочий стол и обычные папки программ.
pub fn find_desk(saved: &str) -> Option<PathBuf> {
    if !saved.is_empty() && PathBuf::from(saved).exists() {
        return Some(PathBuf::from(saved));
    }
    let mut c: Vec<PathBuf> = Vec::new();
    if let Some(d) = desktop_dir() {
        c.push(d.join("ZapretDesk.exe"));
        c.push(d.join("Zapret Desk.lnk"));
    }
    for (var, sub) in [("LOCALAPPDATA", "Programs\\ZapretDesk\\ZapretDesk.exe"), ("LOCALAPPDATA", "ZapretDesk\\ZapretDesk.exe"),
                       ("ProgramFiles", "ZapretDesk\\ZapretDesk.exe"), ("ProgramFiles(x86)", "ZapretDesk\\ZapretDesk.exe"),
                       ("APPDATA", "Microsoft\\Windows\\Start Menu\\Programs\\Zapret Desk.lnk")] {
        if let Ok(b) = std::env::var(var) {
            c.push(PathBuf::from(b).join(sub));
        }
    }
    c.into_iter().find(|p| p.exists())
}

/// Выбрать exe/ярлык Zapret Desk вручную.
pub fn pick(owner: windows_sys::Win32::Foundation::HWND) -> Option<PathBuf> {
    use windows_sys::Win32::UI::Controls::Dialogs::*;
    unsafe {
        let mut buf = vec![0u16; 1024];
        let filter: Vec<u16> = "Zapret Desk (*.exe;*.lnk)\0*.exe;*.lnk\0\0".encode_utf16().collect();
        let mut of: OPENFILENAMEW = std::mem::zeroed();
        of.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
        of.hwndOwner = owner;
        of.lpstrFilter = filter.as_ptr();
        of.lpstrFile = buf.as_mut_ptr();
        of.nMaxFile = buf.len() as u32;
        of.Flags = OFN_NOCHANGEDIR | OFN_EXPLORER | OFN_FILEMUSTEXIST;
        (GetOpenFileNameW(&mut of) != 0).then(|| PathBuf::from(from_w(&buf)))
    }
}

// ---------------------------------------------------------------- доступность Discord и YouTube

use std::sync::Mutex;
use std::time::Instant;

/// Открываются ли Discord и YouTube: None — ещё не проверяли / проверяем.
#[derive(Clone, Default)]
pub struct Svc {
    pub discord: Option<bool>,
    pub youtube: Option<bool>,
    pub busy: bool,
    pub at: Option<Instant>,
}

static SVC: Mutex<Svc> = Mutex::new(Svc { discord: None, youtube: None, busy: false, at: None });

pub fn svc() -> Svc {
    SVC.lock().unwrap().clone()
}

/// Проверить в фоне (не чаще раза в `every` секунд; 0 — сейчас).
pub fn check_services(every: u64) {
    {
        let mut g = SVC.lock().unwrap();
        if g.busy || g.at.map_or(false, |t| t.elapsed().as_secs() < every) {
            return;
        }
        g.busy = true;
        g.at = Some(Instant::now());
    }
    std::thread::spawn(|| {
        // при блокировке соединение рвётся или виснет на TLS — тогда ответа нет вовсе
        let d = crate::net::https_get("discord.com", "/api/v9/gateway").is_some();
        let y = crate::net::https_get("www.youtube.com", "/generate_204").is_some();
        let mut g = SVC.lock().unwrap();
        g.discord = Some(d);
        g.youtube = Some(y);
        g.busy = false;
        g.at = Some(Instant::now());
    });
}

// ---------------------------------------------------------------- скачать Zapret Desk в один клик

#[derive(Clone, Default)]
pub struct Dl {
    pub running: bool,
    pub progress: f64,
    pub error: String,
    pub done: Option<PathBuf>,
    /// это было обновление уже установленного (а не первое скачивание)
    pub update: bool,
}

static DL: Mutex<Dl> = Mutex::new(Dl { running: false, progress: 0.0, error: String::new(), done: None, update: false });

pub fn dl() -> Dl {
    DL.lock().unwrap().clone()
}

const URLS: [&str; 2] = [
    "https://raw.githubusercontent.com/lompii/NetMeter/main/extras/ZapretDesk.exe",
    "https://github.com/lompii/NetMeter/raw/main/extras/ZapretDesk.exe",
];

/// Скачать Zapret Desk с GitHub на рабочий стол.
pub fn download() {
    fetch(None);
}

/// Обновить уже установленный Zapret Desk по этому пути.
pub fn update(path: PathBuf) {
    fetch(Some(path));
}

fn fetch(replace: Option<PathBuf>) {
    {
        let mut g = DL.lock().unwrap();
        if g.running {
            return;
        }
        *g = Dl { running: true, update: replace.is_some(), ..Default::default() };
    }
    std::thread::spawn(move || {
        let mut last = String::new();
        let mut data = None;
        for u in URLS {
            match crate::update::http_get(u, |p| DL.lock().unwrap().progress = p) {
                // настоящая программа Windows, а не страница с ошибкой
                Ok(b) if b.len() > 100_000 && b.starts_with(b"MZ") => {
                    data = Some(b);
                    break;
                }
                Ok(_) => last = "скачался не тот файл".into(),
                Err(e) => last = e,
            }
        }
        let res = data.ok_or(last).and_then(|b| match &replace {
            Some(path) => {
                // запущенный exe нельзя перезаписать, но можно переименовать: старый → .old,
                // новый кладём на его место; .old удалим при следующей проверке
                let old = path.with_extension("old.exe");
                let _ = std::fs::remove_file(&old);
                let moved = std::fs::rename(path, &old).is_ok();
                if let Err(e) = std::fs::write(path, &b) {
                    if moved {
                        let _ = std::fs::rename(&old, path);
                    }
                    return Err(e.to_string());
                }
                let _ = std::fs::remove_file(&old); // не запущен — удалится сразу
                Ok(path.clone())
            }
            None => {
                let dir = desktop_dir().ok_or("не нашёл рабочий стол")?;
                let path = dir.join("ZapretDesk.exe");
                std::fs::write(&path, b).map_err(|e| e.to_string())?;
                Ok(path)
            }
        });
        let mut g = DL.lock().unwrap();
        g.running = false;
        match res {
            Ok(p) => {
                g.progress = 1.0;
                g.done = Some(p);
            }
            Err(e) => g.error = e,
        }
    });
}

// ---------------------------------------------------------------- версии: установленная и на GitHub

/// Версия exe из его свойств (FileVersion), например (1, 4, 5).
pub fn file_version(p: &std::path::Path) -> Option<(u32, u32, u32)> {
    use windows_sys::Win32::Storage::FileSystem::*;
    if !p.extension().map_or(false, |e| e.eq_ignore_ascii_case("exe")) {
        return None;
    }
    let wp = w(&p.display().to_string());
    unsafe {
        let n = GetFileVersionInfoSizeW(wp.as_ptr(), std::ptr::null_mut());
        if n == 0 {
            return None;
        }
        let mut buf = vec![0u8; n as usize];
        if GetFileVersionInfoW(wp.as_ptr(), 0, n, buf.as_mut_ptr() as *mut _) == 0 {
            return None;
        }
        let mut info: *mut core::ffi::c_void = std::ptr::null_mut();
        let mut len = 0u32;
        let root = w("\\");
        if VerQueryValueW(buf.as_ptr() as *const _, root.as_ptr(), &mut info, &mut len) == 0 || info.is_null() {
            return None;
        }
        let fi = &*(info as *const VS_FIXEDFILEINFO);
        Some((fi.dwFileVersionMS >> 16, fi.dwFileVersionMS & 0xffff, fi.dwFileVersionLS >> 16))
    }
}

pub fn parse_ver(s: &str) -> Option<(u32, u32, u32)> {
    let mut it = s.trim().trim_start_matches('v').split('.').map(|x| x.trim().parse::<u32>().ok());
    Some((it.next()??, it.next().flatten().unwrap_or(0), it.next().flatten().unwrap_or(0)))
}

pub fn ver_str(v: (u32, u32, u32)) -> String {
    format!("{}.{}.{}", v.0, v.1, v.2)
}

#[derive(Clone, Default)]
pub struct Latest {
    pub ver: Option<(u32, u32, u32)>,
    pub busy: bool,
    pub at: Option<Instant>,
}

static LATEST: Mutex<Latest> = Mutex::new(Latest { ver: None, busy: false, at: None });

pub fn latest() -> Latest {
    LATEST.lock().unwrap().clone()
}

/// Узнать в фоне, какая версия Zapret Desk лежит на GitHub (файл extras/ZapretDesk.version).
pub fn check_latest(every: u64) {
    {
        let mut g = LATEST.lock().unwrap();
        if g.busy || g.at.map_or(false, |t| t.elapsed().as_secs() < every) {
            return;
        }
        g.busy = true;
        g.at = Some(Instant::now());
    }
    std::thread::spawn(|| {
        let v = crate::net::https_get("raw.githubusercontent.com", "/lompii/NetMeter/main/extras/ZapretDesk.version")
            .and_then(|b| parse_ver(&String::from_utf8_lossy(&b)));
        let mut g = LATEST.lock().unwrap();
        if v.is_some() {
            g.ver = v;
        }
        g.busy = false;
    });
}
