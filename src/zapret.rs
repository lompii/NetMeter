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
}

static DL: Mutex<Dl> = Mutex::new(Dl { running: false, progress: 0.0, error: String::new(), done: None });

pub fn dl() -> Dl {
    DL.lock().unwrap().clone()
}

const URLS: [&str; 2] = [
    "https://raw.githubusercontent.com/lompii/NetMeter/main/extras/ZapretDesk.exe",
    "https://github.com/lompii/NetMeter/raw/main/extras/ZapretDesk.exe",
];

/// Скачать Zapret Desk с GitHub на рабочий стол.
pub fn download() {
    {
        let mut g = DL.lock().unwrap();
        if g.running {
            return;
        }
        *g = Dl { running: true, ..Default::default() };
    }
    std::thread::spawn(|| {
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
        let res = data.ok_or(last).and_then(|b| {
            let dir = desktop_dir().ok_or("не нашёл рабочий стол")?;
            let path = dir.join("ZapretDesk.exe");
            std::fs::write(&path, b).map_err(|e| e.to_string())?;
            Ok(path)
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
