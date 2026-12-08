//! Общее для Desk-программ: одна копия программы, значок в трее, горячие клавиши, настройки,
//! HTTP (WinHTTP), буфер обмена, уведомления.

use std::cell::RefCell;
use std::path::PathBuf;

use serde_json::{json, Value};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Networking::WinHttp::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::util::{data_dir, from_w, w};

pub const WM_TRAY: u32 = WM_APP + 1;
/// Сообщение главному окну из других потоков: перерисовать / показать уведомление.
pub const WM_WAKE: u32 = WM_APP + 2;

// ------------------------------------------------------------------ одна копия программы

/// true — мы первая копия. Иначе ищем окно уже запущенной и показываем его.
pub fn single_instance(class: &str) -> bool {
    unsafe {
        let name = w(&format!("Local\\{}-single", class));
        CreateMutexW(std::ptr::null(), 1, name.as_ptr());
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let h = FindWindowW(w(class).as_ptr(), std::ptr::null());
            if !h.is_null() {
                PostMessageW(h, WM_TRAY, 0, WM_LBUTTONDBLCLK as isize);
            }
            return false;
        }
        true
    }
}

// ------------------------------------------------------------------ настройки

/// Настройки общие для всех потоков (запись и загрузка идут в фоне).
static CFG: std::sync::Mutex<Option<Value>> = std::sync::Mutex::new(None);

fn cfg_path() -> PathBuf {
    data_dir().join("settings.json")
}

fn with_cfg<R>(f: impl FnOnce(&mut Value) -> R) -> R {
    let mut c = CFG.lock().unwrap_or_else(|e| e.into_inner());
    if c.is_none() {
        let v = std::fs::read_to_string(cfg_path()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(json!({}));
        *c = Some(v);
    }
    f(c.as_mut().unwrap())
}

pub fn cfg_get(key: &str) -> Value {
    with_cfg(|v| v.get(key).cloned().unwrap_or(Value::Null))
}

pub fn cfg_b(key: &str, def: bool) -> bool {
    cfg_get(key).as_bool().unwrap_or(def)
}

pub fn cfg_s(key: &str) -> String {
    cfg_get(key).as_str().unwrap_or("").to_string()
}

pub fn cfg_n(key: &str, def: f64) -> f64 {
    cfg_get(key).as_f64().unwrap_or(def)
}

pub fn cfg_set(key: &str, val: Value) {
    with_cfg(|v| {
        v[key] = val;
        let tmp = cfg_path().with_extension("tmp");
        if std::fs::write(&tmp, serde_json::to_string_pretty(v).unwrap_or_default()).is_ok() {
            let _ = std::fs::rename(&tmp, cfg_path());
        }
    });
}

// ------------------------------------------------------------------ значок в трее

pub fn tray_add(hwnd: HWND, tip: &str) {
    unsafe {
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        nid.uCallbackMessage = WM_TRAY;
        nid.hIcon = LoadIconW(GetModuleHandleW(std::ptr::null()), 1 as _);
        if nid.hIcon.is_null() {
            nid.hIcon = LoadIconW(std::ptr::null_mut(), IDI_APPLICATION);
        }
        copy_w(&mut nid.szTip, tip);
        Shell_NotifyIconW(NIM_ADD, &nid);
    }
}

pub fn tray_tip(hwnd: HWND, tip: &str) {
    unsafe {
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        nid.uFlags = NIF_TIP;
        copy_w(&mut nid.szTip, tip);
        Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
}

pub fn tray_remove(hwnd: HWND) {
    unsafe {
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

/// Всплывающее уведомление Windows от значка в трее.
pub fn notify(hwnd: HWND, title: &str, text: &str) {
    unsafe {
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        nid.uFlags = NIF_INFO;
        nid.dwInfoFlags = NIIF_INFO | NIIF_NOSOUND;
        copy_w(&mut nid.szInfoTitle, title);
        copy_w(&mut nid.szInfo, text);
        Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
}

fn copy_w<const N: usize>(dst: &mut [u16; N], s: &str) {
    let v: Vec<u16> = s.encode_utf16().take(N - 1).collect();
    dst[..v.len()].copy_from_slice(&v);
    dst[v.len()] = 0;
}

/// Меню у значка: пункты (id, текст); 0 — разделитель. Возвращает выбранный id.
pub fn tray_menu(hwnd: HWND, items: &[(u32, &str)]) -> u32 {
    unsafe {
        let m = CreatePopupMenu();
        for (id, t) in items {
            if *id == 0 {
                AppendMenuW(m, MF_SEPARATOR, 0, std::ptr::null());
            } else {
                AppendMenuW(m, MF_STRING, *id as usize, w(t).as_ptr());
            }
        }
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        SetForegroundWindow(hwnd);
        let r = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, pt.x, pt.y, 0, hwnd, std::ptr::null());
        DestroyMenu(m);
        r as u32
    }
}

// ------------------------------------------------------------------ горячие клавиши

pub const MODS: u32 = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT;

/// Зарегистрировать Ctrl+Alt+клавиша. false — сочетание занято другой программой.
pub fn hotkey(hwnd: HWND, id: i32, vk: u16) -> bool {
    unsafe { RegisterHotKey(hwnd, id, MODS, vk as u32) != 0 }
}

pub fn unhotkey(hwnd: HWND, id: i32) {
    unsafe { UnregisterHotKey(hwnd, id) };
}

/// Название клавиши для подсказок: F8, T, Y…
pub fn key_name(vk: u16) -> String {
    match vk {
        0x70..=0x87 => format!("F{}", vk - 0x6f),
        0x30..=0x39 | 0x41..=0x5a => (vk as u8 as char).to_string(),
        _ => format!("#{vk}"),
    }
}

// ------------------------------------------------------------------ главное (скрытое) окно и цикл

pub type Handler = Box<dyn FnMut(HWND, u32, WPARAM, LPARAM) -> Option<LRESULT>>;

thread_local! {
    static HANDLER: RefCell<Option<Handler>> = RefCell::new(None);
}

unsafe extern "system" fn host_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let r = HANDLER.with(|c| {
        // обработчик может открыть модальное меню — тогда сообщения приходят повторно; пропускаем
        let Ok(mut c) = c.try_borrow_mut() else { return None };
        c.as_mut().and_then(|f| f(h, m, wp, lp))
    });
    match r {
        Some(v) => v,
        None => DefWindowProcW(h, m, wp, lp),
    }
}

/// Создать скрытое окно программы (класс = имя для поиска второй копией).
pub fn host_window(class: &str, handler: Handler) -> HWND {
    unsafe {
        let cls = w(class);
        let wc = WNDCLASSW {
            lpfnWndProc: Some(host_proc),
            hInstance: GetModuleHandleW(std::ptr::null()),
            lpszClassName: cls.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassW(&wc);
        HANDLER.with(|c| *c.borrow_mut() = Some(handler));
        CreateWindowExW(0, cls.as_ptr(), cls.as_ptr(), 0, 0, 0, 0, 0, std::ptr::null_mut(), std::ptr::null_mut(),
                        GetModuleHandleW(std::ptr::null()), std::ptr::null())
    }
}

pub fn run_loop() {
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

// ------------------------------------------------------------------ буфер обмена

pub fn clipboard_text() -> Option<String> {
    use windows_sys::Win32::System::DataExchange::*;
    use windows_sys::Win32::System::Memory::*;
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return None;
        }
        let h = GetClipboardData(13); // CF_UNICODETEXT
        let r = if h.is_null() {
            None
        } else {
            let p = GlobalLock(h as _) as *const u16;
            if p.is_null() {
                None
            } else {
                let mut n = 0;
                while *p.add(n) != 0 {
                    n += 1;
                }
                let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
                GlobalUnlock(h as _);
                Some(s)
            }
        };
        CloseClipboard();
        r
    }
}

// ------------------------------------------------------------------ HTTP

pub struct Resp {
    pub status: u32,
    pub body: Vec<u8>,
    pub set_cookie: Vec<String>,
}

/// HTTP(S)-запрос через WinHTTP (учитывает системный прокси). `headers` — строки «Имя: значение».
pub fn http(method: &str, url: &str, headers: &[String], body: &[u8], mut progress: impl FnMut(f64)) -> Result<Resp, String> {
    let (https, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return Err("неверный адрес".into());
    };
    let (hostport, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) if p.parse::<u16>().is_ok() => (h, p.parse().unwrap()),
        _ => (hostport, if https { 443 } else { 80 }),
    };
    unsafe {
        let ses = WinHttpOpen(w("Desk/1.0").as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, std::ptr::null(), std::ptr::null(), 0);
        if ses.is_null() {
            return Err("WinHTTP недоступен".into());
        }
        WinHttpSetTimeouts(ses, 10_000, 15_000, 60_000, 120_000);
        let con = WinHttpConnect(ses, w(host).as_ptr(), port, 0);
        let close = |a: *mut core::ffi::c_void, b: *mut core::ffi::c_void, c: *mut core::ffi::c_void| {
            if !c.is_null() {
                WinHttpCloseHandle(c);
            }
            if !b.is_null() {
                WinHttpCloseHandle(b);
            }
            WinHttpCloseHandle(a);
        };
        if con.is_null() {
            close(ses, std::ptr::null_mut(), std::ptr::null_mut());
            return Err(format!("не удалось подключиться к {host}"));
        }
        let req = WinHttpOpenRequest(con, w(method).as_ptr(), w(path).as_ptr(), std::ptr::null(), std::ptr::null(),
                                     std::ptr::null(), if https { WINHTTP_FLAG_SECURE } else { 0 });
        if req.is_null() {
            close(ses, con, std::ptr::null_mut());
            return Err("ошибка запроса".into());
        }
        let hdr = w(&headers.join("\r\n"));
        let total = body.len() as u32;
        let ok = WinHttpSendRequest(req, if headers.is_empty() { std::ptr::null() } else { hdr.as_ptr() },
                                    if headers.is_empty() { 0 } else { u32::MAX }, std::ptr::null(), 0, total, 0) != 0;
        if !ok {
            let e = GetLastError();
            close(ses, con, req);
            return Err(format!("нет связи ({e})"));
        }
        // тело — кусками, чтобы показывать прогресс
        let mut sent = 0usize;
        while sent < body.len() {
            let n = (body.len() - sent).min(256 * 1024);
            let mut wr = 0u32;
            if WinHttpWriteData(req, body[sent..].as_ptr() as _, n as u32, &mut wr) == 0 {
                close(ses, con, req);
                return Err("связь оборвалась при отправке".into());
            }
            sent += wr as usize;
            progress(sent as f64 / body.len().max(1) as f64);
        }
        if WinHttpReceiveResponse(req, std::ptr::null_mut()) == 0 {
            close(ses, con, req);
            return Err("сервер не ответил".into());
        }
        let mut status = 0u32;
        let mut sz = 4u32;
        WinHttpQueryHeaders(req, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, std::ptr::null(),
                            &mut status as *mut u32 as _, &mut sz, std::ptr::null_mut());
        // Set-Cookie (может быть несколько)
        let mut set_cookie = Vec::new();
        let mut idx = 0u32;
        loop {
            let mut buf = vec![0u16; 4096];
            let mut len = (buf.len() * 2) as u32;
            if WinHttpQueryHeaders(req, WINHTTP_QUERY_SET_COOKIE, std::ptr::null(), buf.as_mut_ptr() as _, &mut len, &mut idx) == 0 {
                break;
            }
            set_cookie.push(from_w(&buf));
        }
        let mut clen = 0u32;
        let mut sz2 = 4u32;
        WinHttpQueryHeaders(req, WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER, std::ptr::null(),
                            &mut clen as *mut u32 as _, &mut sz2, std::ptr::null_mut());
        let mut out = Vec::new();
        loop {
            let mut avail = 0u32;
            if WinHttpQueryDataAvailable(req, &mut avail) == 0 || avail == 0 {
                break;
            }
            let mut buf = vec![0u8; avail as usize];
            let mut rd = 0u32;
            if WinHttpReadData(req, buf.as_mut_ptr() as _, avail, &mut rd) == 0 {
                break;
            }
            out.extend_from_slice(&buf[..rd as usize]);
            if clen > 0 && body.is_empty() {
                progress(out.len() as f64 / clen as f64);
            }
        }
        close(ses, con, req);
        Ok(Resp { status, body: out, set_cookie })
    }
}

/// Процент-кодирование для адресов (всё, кроме безопасных символов).
pub fn urlenc(s: &str) -> String {
    let mut o = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

/// Папка программы (где лежит exe).
pub fn app_dir() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(|p| p.to_path_buf())).unwrap_or_else(|| ".".into())
}

pub fn json_of(b: &[u8]) -> Value {
    serde_json::from_slice(b).unwrap_or(Value::Null)
}
