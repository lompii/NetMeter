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
