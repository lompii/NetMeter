#![allow(dead_code)]
//! Мелкие помощники: строки Windows, пути, лог, реестр, дата.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::Registry::*;

static APP_NAME: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();

/// Имя программы (папка настроек, автозапуск, заголовки сообщений). Задаётся в начале main.
pub fn set_app(name: &'static str) {
    let _ = APP_NAME.set(name);
}

pub fn app() -> &'static str {
    APP_NAME.get().copied().unwrap_or("Desk")
}
pub const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";

/// Строка Rust -> UTF-16 с нулём на конце (для Win32).
pub fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// UTF-16 буфер (до нуля) -> String.
pub fn from_w(buf: &[u16]) -> String {
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

pub fn data_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    let p = PathBuf::from(base).join(app()).join("data");
    let _ = fs::create_dir_all(&p);
    p
}

/// Лог ошибок с ограничением размера (как в Python-версии: 256 КБ, потом .old).
pub fn log(msg: &str) {
    let p = data_dir().join("error.log");
    if let Ok(m) = fs::metadata(&p) {
        if m.len() > 256 * 1024 {
            let _ = fs::rename(&p, p.with_extension("log.old"));
        }
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&p) {
        let _ = writeln!(f, "[{}] {}", now_string(), msg);
    }
}

// ---------- дата/время без внешних библиотек ----------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Date {
    pub y: i32,
    pub m: u32,
    pub d: u32,
}

impl Date {
    pub fn iso(&self) -> String {
        format!("{:04}-{:02}-{:02}", self.y, self.m, self.d)
    }
    pub fn ym(&self) -> String {
        format!("{:04}-{:02}", self.y, self.m)
    }
}

pub fn today() -> Date {
    unsafe {
        let mut st: SYSTEMTIME = std::mem::zeroed();
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut st);
        Date { y: st.wYear as i32, m: st.wMonth as u32, d: st.wDay as u32 }
    }
}

pub fn now_string() -> String {
    unsafe {
        let mut st: SYSTEMTIME = std::mem::zeroed();
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut st);
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
        )
    }
}

// ---------- реестр (автозапуск, светлая тема) ----------

pub fn reg_get_string(root: HKEY, key: &str, name: &str) -> Option<String> {
    unsafe {
        let mut hk: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(root, w(key).as_ptr(), 0, KEY_READ, &mut hk) != 0 {
            return None;
        }
        let mut buf = vec![0u16; 2048];
        let mut size = (buf.len() * 2) as u32;
        let mut ty = 0u32;
        let r = RegQueryValueExW(hk, w(name).as_ptr(), std::ptr::null(), &mut ty,
                                 buf.as_mut_ptr() as *mut u8, &mut size);
        RegCloseKey(hk);
        if r != 0 || (ty != REG_SZ && ty != REG_EXPAND_SZ) {
            return None;
        }
        Some(from_w(&buf))
    }
}

pub fn reg_get_dword(root: HKEY, key: &str, name: &str) -> Option<u32> {
    unsafe {
        let mut hk: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(root, w(key).as_ptr(), 0, KEY_READ, &mut hk) != 0 {
            return None;
        }
        let mut v = 0u32;
        let mut size = 4u32;
        let mut ty = 0u32;
        let r = RegQueryValueExW(hk, w(name).as_ptr(), std::ptr::null(), &mut ty,
                                 &mut v as *mut u32 as *mut u8, &mut size);
        RegCloseKey(hk);
        if r == 0 && ty == REG_DWORD { Some(v) } else { None }
    }
}

pub fn reg_set_string(root: HKEY, key: &str, name: &str, value: &str) -> bool {
    unsafe {
        let mut hk: HKEY = std::ptr::null_mut();
        if RegCreateKeyExW(root, w(key).as_ptr(), 0, std::ptr::null(), 0, KEY_SET_VALUE,
                           std::ptr::null(), &mut hk, std::ptr::null_mut()) != 0 {
            return false;
        }
        let data = w(value);
        let r = RegSetValueExW(hk, w(name).as_ptr(), 0, REG_SZ, data.as_ptr() as *const u8,
                               (data.len() * 2) as u32);
        RegCloseKey(hk);
        r == 0
    }
}

pub fn reg_delete_value(root: HKEY, key: &str, name: &str) {
    unsafe {
        let mut hk: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(root, w(key).as_ptr(), 0, KEY_SET_VALUE, &mut hk) == 0 {
            RegDeleteValueW(hk, w(name).as_ptr());
            RegCloseKey(hk);
        }
    }
}

pub fn exe_path() -> String {
    std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default()
}

pub fn autostart_get() -> bool {
    reg_get_string(HKEY_CURRENT_USER, RUN_KEY, app()).is_some()
}

/// Автозапуск только через реестр, без планировщика и без прав администратора.
pub fn autostart_set(on: bool) {
    reg_delete_value(HKEY_CURRENT_USER, RUN_KEY, app());
    if on {
        reg_set_string(HKEY_CURRENT_USER, RUN_KEY, app(), &format!("\"{}\" --autostart", exe_path()));
    }
}

pub fn taskbar_is_light() -> bool {
    reg_get_dword(HKEY_CURRENT_USER,
                  "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize",
                  "SystemUsesLightTheme") == Some(1)
}

// ---------- форматирование ----------

pub fn fmt_speed(bps: f64, bits: bool) -> String {
    let (mut v, units, base): (f64, [&str; 4], f64) = if bits {
        (bps * 8.0, ["бит/с", "Кбит/с", "Мбит/с", "Гбит/с"], 1000.0)
    } else {
        (bps, ["Б/с", "КБ/с", "МБ/с", "ГБ/с"], 1024.0)
    };
    let mut i = 0;
    while v >= base && i < 3 {
        v /= base;
        i += 1;
    }
    if v < 10.0 && i > 0 { format!("{:.1} {}", v, units[i]) } else { format!("{:.0} {}", v, units[i]) }
}

pub fn fmt_size(b: f64) -> String {
    let units = ["Б", "КБ", "МБ", "ГБ", "ТБ"];
    let (mut v, mut i) = (b, 0);
    while v >= 1024.0 && i < 4 {
        v /= 1024.0;
        i += 1;
    }
    if i <= 1 {
        format!("{:.0} {}", v, units[i])
    } else if v < 10.0 {
        format!("{:.2} {}", v, units[i])
    } else {
        format!("{:.1} {}", v, units[i])
    }
}

// ---------- процессы, права, запуск ----------

/// Все процессы: (pid, pid родителя, имя в нижнем регистре).
pub fn processes() -> Vec<(u32, u32, String)> {
    use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut e) != 0 {
            loop {
                out.push((e.th32ProcessID, e.th32ParentProcessID, from_w(&e.szExeFile).to_lowercase()));
                if Process32NextW(snap, &mut e) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }
    out
}

pub fn process_running(name: &str) -> bool {
    let n = name.to_lowercase();
    processes().iter().any(|p| p.2 == n)
}

pub fn is_admin() -> bool {
    unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() != 0 }
}

/// Перезапуск с правами администратора (Windows покажет запрос UAC). true — если запустили.
pub fn relaunch_as_admin() -> bool {
    unsafe {
        let r = windows_sys::Win32::UI::Shell::ShellExecuteW(
            std::ptr::null_mut(), w("runas").as_ptr(), w(&exe_path()).as_ptr(), w("--wait").as_ptr(),
            std::ptr::null(), 1);
        r as isize > 32
    }
}

/// Открыть файл, папку, программу или ссылку (как двойной клик).
pub fn shell_open(target: &str) {
    unsafe {
        windows_sys::Win32::UI::Shell::ShellExecuteW(std::ptr::null_mut(), w("open").as_ptr(), w(target).as_ptr(),
                                                     std::ptr::null(), std::ptr::null(), 1);
    }
}

/// Папка, где лежит NetMeter.exe.
pub fn exe_dir() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())).unwrap_or_default()
}

/// Файл рядом с программой (или папкой выше — на время, пока Rust-версия лежит в подпапке).
pub fn resource(name: &str) -> Option<PathBuf> {
    let d = exe_dir();
    [d.join(name), d.join("..").join(name)].into_iter().find(|p| p.exists())
}

pub fn copy_text(text: &str) -> bool {
    use windows_sys::Win32::System::DataExchange::*;
    use windows_sys::Win32::System::Memory::*;
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return false;
        }
        EmptyClipboard();
        let data: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let h = GlobalAlloc(GMEM_MOVEABLE, data.len() * 2);
        let mut ok = false;
        if !h.is_null() {
            let p = GlobalLock(h) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
                GlobalUnlock(h);
                ok = !SetClipboardData(13 /* CF_UNICODETEXT */, h as _).is_null();
            }
        }
        CloseClipboard();
        ok
    }
}

pub fn run_hidden(exe: &str, args: &[&str]) -> bool {
    use std::os::windows::process::CommandExt;
    std::process::Command::new(exe).args(args).creation_flags(0x0800_0000)
        .output().map_or(false, |o| o.status.success())
}

pub fn reg_set_dword(root: HKEY, key: &str, name: &str, value: u32) -> bool {
    unsafe {
        let mut hk: HKEY = std::ptr::null_mut();
        if RegCreateKeyExW(root, w(key).as_ptr(), 0, std::ptr::null(), 0, KEY_SET_VALUE,
                           std::ptr::null(), &mut hk, std::ptr::null_mut()) != 0 {
            return false;
        }
        let r = RegSetValueExW(hk, w(name).as_ptr(), 0, REG_DWORD, &value as *const u32 as *const u8, 4);
        RegCloseKey(hk);
        r == 0
    }
}

// ---------- папки Windows и ярлыки ----------

/// Рабочий стол (учитывает перенесённую папку, например «раб стол»).
pub fn desktop_dir() -> Option<PathBuf> {
    known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_Desktop)
}

/// «Пуск» → Программы.
pub fn start_menu_dir() -> Option<PathBuf> {
    known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_Programs)
}

fn known_folder(id: &windows_sys::core::GUID) -> Option<PathBuf> {
    use windows_sys::Win32::UI::Shell::SHGetKnownFolderPath;
    unsafe {
        let mut p: windows_sys::core::PWSTR = std::ptr::null_mut();
        if SHGetKnownFolderPath(id, 0, std::ptr::null_mut(), &mut p) != 0 || p.is_null() {
            return None;
        }
        let mut n = 0;
        while *p.add(n) != 0 {
            n += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
        windows_sys::Win32::System::Com::CoTaskMemFree(p as *const _);
        Some(PathBuf::from(s))
    }
}

/// Ярлык .lnk через Windows (COM IShellLinkW + IPersistFile) — без PowerShell.
/// `icon` — (файл, номер); отрицательный номер = id иконки в ресурсах exe.
pub fn make_shortcut(lnk: &std::path::Path, target: &str, args: &str, workdir: &str,
                     icon: Option<(&str, i32)>, desc: &str) -> bool {
    use windows_sys::core::{GUID, HRESULT};
    use windows_sys::Win32::System::Com::*;
    type Raw = *mut *const usize; // объект COM: указатель на таблицу методов
    const CLSID_SHELL_LINK: GUID = GUID::from_u128(0x00021401_0000_0000_c000_000000000046);
    const IID_SHELL_LINK_W: GUID = GUID::from_u128(0x000214f9_0000_0000_c000_000000000046);
    const IID_PERSIST_FILE: GUID = GUID::from_u128(0x0000010b_0000_0000_c000_000000000046);
    unsafe fn method<T>(obj: Raw, idx: usize) -> T {
        std::mem::transmute_copy(&*(*obj).add(idx))
    }
    unsafe {
        let inited = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        let mut sl: Raw = std::ptr::null_mut();
        let mut ok = false;
        if CoCreateInstance(&CLSID_SHELL_LINK, std::ptr::null_mut(), CLSCTX_INPROC_SERVER, &IID_SHELL_LINK_W,
                            &mut sl as *mut Raw as *mut _) == 0 && !sl.is_null() {
            type SetStr = unsafe extern "system" fn(Raw, *const u16) -> HRESULT;
            type SetIcon = unsafe extern "system" fn(Raw, *const u16, i32) -> HRESULT;
            type Qi = unsafe extern "system" fn(Raw, *const GUID, *mut Raw) -> HRESULT;
            type Release = unsafe extern "system" fn(Raw) -> u32;
            type Save = unsafe extern "system" fn(Raw, *const u16, i32) -> HRESULT;
            // IShellLinkW: 7 SetDescription, 9 SetWorkingDirectory, 11 SetArguments, 17 SetIconLocation, 20 SetPath
            method::<SetStr>(sl, 20)(sl, w(target).as_ptr());
            method::<SetStr>(sl, 11)(sl, w(args).as_ptr());
            method::<SetStr>(sl, 9)(sl, w(workdir).as_ptr());
            method::<SetStr>(sl, 7)(sl, w(desc).as_ptr());
            if let Some((file, idx)) = icon {
                method::<SetIcon>(sl, 17)(sl, w(file).as_ptr(), idx);
            }
            let mut pf: Raw = std::ptr::null_mut();
            if method::<Qi>(sl, 0)(sl, &IID_PERSIST_FILE, &mut pf) == 0 && !pf.is_null() {
                // IPersistFile: 6 Save
                ok = method::<Save>(pf, 6)(pf, w(&lnk.display().to_string()).as_ptr(), 1) == 0;
                method::<Release>(pf, 2)(pf);
            }
            method::<Release>(sl, 2)(sl);
        }
        if inited >= 0 {
            CoUninitialize();
        }
        if ok {
            // Проводник перерисует иконку ярлыка
            let p = w(&lnk.display().to_string());
            windows_sys::Win32::UI::Shell::SHChangeNotify(0x0000_2000 /* UPDATEITEM */, 0x0005 /* PATHW */,
                                                          p.as_ptr() as *const _, std::ptr::null());
        }
        ok
    }
}

pub fn refresh_shell() {
    unsafe {
        windows_sys::Win32::UI::Shell::SHChangeNotify(0x0800_0000 /* ASSOCCHANGED */, 0, std::ptr::null(), std::ptr::null());
    }
}

pub const UNINST_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\NetMeter";

/// Полный путь к exe процесса.
pub fn process_path(pid: u32) -> Option<PathBuf> {
    use windows_sys::Win32::System::Threading::*;
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut buf = [0u16; 1024];
        let mut n = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut n) != 0;
        CloseHandle(h);
        ok.then(|| PathBuf::from(String::from_utf16_lossy(&buf[..n as usize])))
    }
}
