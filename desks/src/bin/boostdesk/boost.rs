//! Что делает игровой режим и как всё вернуть обратно.
//! Всё, что поменяли, сразу записываем в настройки («restore»): если программа вылетит или ПК
//! выключат посреди игры, при следующем запуске Boost Desk вернёт как было.

use std::time::Duration;

use desk::common::*;
use desk::util::*;
use serde_json::{json, Value};
use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::Registry::HKEY_CURRENT_USER;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const HIGH_PERF: &str = "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c";
const TOAST_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\PushNotifications";
const DVR_KEY1: &str = "System\\GameConfigStore";
const DVR_KEY2: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\GameDVR";
/// Фоновые загрузки Windows: обновления, оптимизация доставки, фоновая передача.
const SERVICES: [&str; 3] = ["wuauserv", "DoSvc", "BITS"];

/// Шаги игрового режима: ключ настройки, название, пояснение, включён по умолчанию.
pub const STEPS: [(&str, &str, &str, bool); 7] = [
    ("s_power", "Питание «Высокая производительность»", "процессор не сбрасывает частоту — меньше просадок FPS", true),
    ("s_close", "Закрыть выбранные программы", "список — на вкладке «Программы»; после игры можно запустить их снова", true),
    ("s_mem", "Освободить оперативную память", "сбросить кэш Windows и лишнюю память фоновых программ (игру не трогаем)", true),
    ("s_toasts", "Не показывать уведомления Windows", "всплывашки не выбивают из игры", true),
    ("s_dvr", "Выключить фоновую запись Xbox Game Bar", "запись «последних минут» Windows отнимает FPS; лучше включать до запуска игры", true),
    ("s_updates", "Приостановить фоновые загрузки Windows", "обновления и оптимизация доставки не забирают интернет и диск", false),
    ("s_prio", "Высокий приоритет игре", "Windows отдаёт игре процессор в первую очередь", false),
];

pub fn step_on(key: &str) -> bool {
    STEPS.iter().find(|s| s.0 == key).map_or(false, |s| cfg_b(key, s.3))
}

// ------------------------------------------------------------------ GUID

fn guid_str(g: &GUID) -> String {
    format!("{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}", g.data1, g.data2, g.data3,
            g.data4[0], g.data4[1], g.data4[2], g.data4[3], g.data4[4], g.data4[5], g.data4[6], g.data4[7])
}

fn guid_parse(s: &str) -> Option<GUID> {
    let h: String = s.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if h.len() != 32 {
        return None;
    }
    let n = u128::from_str_radix(&h, 16).ok()?;
    Some(GUID::from_u128(n))
}

fn power_get() -> Option<String> {
    use windows_sys::Win32::System::Power::PowerGetActiveScheme;
    unsafe {
        let mut p: *mut GUID = std::ptr::null_mut();
        if PowerGetActiveScheme(std::ptr::null_mut(), &mut p) != 0 || p.is_null() {
            return None;
        }
        let s = guid_str(&*p);
        windows_sys::Win32::Foundation::LocalFree(p as _);
        Some(s)
    }
}

fn power_set(g: &str) -> bool {
    use windows_sys::Win32::System::Power::PowerSetActiveScheme;
    guid_parse(g).map_or(false, |g| unsafe { PowerSetActiveScheme(std::ptr::null_mut(), &g) == 0 })
}

// ------------------------------------------------------------------ память

fn avail_mb() -> f64 {
    use windows_sys::Win32::System::SystemInformation::*;
    unsafe {
        let mut m: MEMORYSTATUSEX = std::mem::zeroed();
        m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        GlobalMemoryStatusEx(&mut m);
        m.ullAvailPhys as f64 / 1048576.0
    }
}

fn enable_privilege(name: &str) -> bool {
    use windows_sys::Win32::Security::*;
    unsafe {
        let mut tok: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut tok) == 0 {
            return false;
        }
        let mut tp: TOKEN_PRIVILEGES = std::mem::zeroed();
        tp.PrivilegeCount = 1;
        tp.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
        let ok = LookupPrivilegeValueW(std::ptr::null(), w(name).as_ptr(), &mut tp.Privileges[0].Luid) != 0
            && AdjustTokenPrivileges(tok, 0, &tp, 0, std::ptr::null_mut(), std::ptr::null_mut()) != 0
            && GetLastError() == 0;
        CloseHandle(tok);
        ok
    }
}

/// Сбросить «ожидающий» кэш Windows (как RAMMap → Empty Standby List). Нужны права администратора.
fn purge_standby() -> bool {
    unsafe {
        if !enable_privilege("SeProfileSingleProcessPrivilege") {
            return false;
        }
        let ntdll = windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(w("ntdll.dll").as_ptr());
        let Some(f) = windows_sys::Win32::System::LibraryLoader::GetProcAddress(ntdll, b"NtSetSystemInformation\0".as_ptr()) else {
            return false;
        };
        let f: unsafe extern "system" fn(u32, *mut core::ffi::c_void, u32) -> i32 = std::mem::transmute(f);
        let mut cmd: i32 = 4; // MemoryPurgeStandbyList
        f(80 /* SystemMemoryListInformation */, &mut cmd as *mut i32 as *mut _, 4) >= 0
    }
}

/// Лишняя память фоновых программ — в файл подкачки (игру и системные процессы не трогаем).
fn trim_background(skip: &[u32]) {
    use windows_sys::Win32::System::ProcessStatus::K32EmptyWorkingSet;
    let me = std::process::id();
    for (pid, _, name) in processes() {
        if pid <= 4 || pid == me || skip.contains(&pid)
            || matches!(name.as_str(), "csrss.exe" | "dwm.exe" | "audiodg.exe" | "lsass.exe" | "winlogon.exe"
                        | "system" | "registry" | "memory compression" | "smss.exe" | "wininit.exe" | "services.exe") {
            continue;
        }
        unsafe {
            let h = OpenProcess(PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if !h.is_null() {
                K32EmptyWorkingSet(h);
                CloseHandle(h);
            }
        }
    }
}

// ------------------------------------------------------------------ службы

/// Остановить службу. true — была запущена и остановлена.
fn service_stop(name: &str) -> bool {
    use windows_sys::Win32::System::Services::*;
    unsafe {
        let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        if scm.is_null() {
            return false;
        }
        let s = OpenServiceW(scm, w(name).as_ptr(), SERVICE_STOP | SERVICE_QUERY_STATUS);
        let mut ok = false;
        if !s.is_null() {
            let mut st: SERVICE_STATUS = std::mem::zeroed();
            if QueryServiceStatus(s, &mut st) != 0 && st.dwCurrentState == SERVICE_RUNNING {
                ok = ControlService(s, SERVICE_CONTROL_STOP, &mut st) != 0;
            }
            CloseServiceHandle(s);
        }
        CloseServiceHandle(scm);
        ok
    }
}

fn service_start(name: &str) {
    use windows_sys::Win32::System::Services::*;
    unsafe {
        let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        if scm.is_null() {
            return;
        }
        let s = OpenServiceW(scm, w(name).as_ptr(), SERVICE_START);
        if !s.is_null() {
            StartServiceW(s, 0, std::ptr::null());
            CloseServiceHandle(s);
        }
        CloseServiceHandle(scm);
    }
}

// ------------------------------------------------------------------ программы

/// Видимые окна процесса.
fn windows_of(pid: u32) -> Vec<HWND> {
    struct Ctx {
        pid: u32,
        out: Vec<HWND>,
    }
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> BOOL {
        let c = &mut *(lp as *mut Ctx);
        let mut p = 0u32;
        GetWindowThreadProcessId(h, &mut p);
        if p == c.pid && IsWindowVisible(h) != 0 && GetWindow(h, GW_OWNER).is_null() {
            c.out.push(h);
        }
        1
    }
    let mut c = Ctx { pid, out: Vec::new() };
    unsafe { EnumWindows(Some(cb), &mut c as *mut Ctx as LPARAM) };
    c.out
}

/// Не предлагаем закрывать: система, оболочка, игры, сами Desk-программы и NetMeter.
pub fn protected(exe: &str) -> bool {
    matches!(exe, "explorer.exe" | "netmeter.exe" | "boostdesk.exe" | "sounddesk.exe" | "zapretdesk.exe"
        | "replaydesk.exe" | "translatedesk.exe" | "applicationframehost.exe" | "textinputhost.exe"
        | "searchhost.exe" | "startmenuexperiencehost.exe" | "shellexperiencehost.exe" | "systemsettings.exe"
        | "taskmgr.exe" | "lockapp.exe" | "dwm.exe" | "csrss.exe" | "svchost.exe" | "audiodg.exe"
        | "ctfmon.exe" | "sihost.exe" | "winlogon.exe" | "conhost.exe" | "rundll32.exe" | "dllhost.exe"
        | "securityhealthsystray.exe" | "nvcontainer.exe" | "nvidia overlay.exe" | "rtss.exe" | "msiafterburner.exe")
        || desk::games::is_known(exe)
}

/// Программы, которые сейчас открыты (с окном) — кандидаты в «закрывать на время игры».
pub fn candidates() -> Vec<String> {
    let mut v: Vec<String> = processes().into_iter()
        .filter(|(pid, _, n)| !protected(n) && !windows_of(*pid).is_empty())
        .map(|p| p.2).collect();
    v.sort();
    v.dedup();
    v
}

/// Закрыть программы из списка: сначала вежливо (как крестик), через 4 с — принудительно.
/// Возвращает (имя, путь к exe) закрытых — чтобы потом запустить снова.
fn close_apps(list: &[String]) -> Vec<(String, String)> {
    let procs: Vec<(u32, String)> = processes().into_iter()
        .filter(|(_, _, n)| list.iter().any(|l| l == n) && !protected(n))
        .map(|(p, _, n)| (p, n)).collect();
    let mut closed: Vec<(String, String)> = Vec::new();
    for (pid, name) in &procs {
        let path = process_path(*pid).map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
        if !closed.iter().any(|c| &c.0 == name) {
            closed.push((name.clone(), path));
        }
        for h in windows_of(*pid) {
            unsafe { PostMessageW(h, WM_CLOSE, 0, 0) };
        }
    }
    if procs.is_empty() {
        return closed;
    }
    std::thread::sleep(Duration::from_secs(4));
    let alive: Vec<u32> = processes().into_iter().map(|p| p.0).collect();
    for (pid, _) in &procs {
        if alive.contains(pid) {
            unsafe {
                let h = OpenProcess(PROCESS_TERMINATE, 0, *pid);
                if !h.is_null() {
                    TerminateProcess(h, 0);
                    CloseHandle(h);
                }
            }
        }
    }
    closed
}

// ------------------------------------------------------------------ включить / выключить

/// Включить игровой режим. `game` — процесс игры (pid, имя), если знаем.
/// Возвращает строки «что сделано».
pub fn enable(game: Option<(u32, String)>) -> Vec<String> {
    let mut done = Vec::new();
    let mut restore = json!({});
    let admin = is_admin();
    if step_on("s_power") {
        if let Some(cur) = power_get() {
            if cur != HIGH_PERF {
                let mut ok = power_set(HIGH_PERF);
                if !ok {
                    // на многих ноутбуках схема спрятана — возвращаем стандартную и включаем
                    run_hidden("powercfg", &["-duplicatescheme", HIGH_PERF, HIGH_PERF]);
                    ok = power_set(HIGH_PERF);
                }
                if ok {
                    restore["power"] = json!(cur);
                    done.push("Питание: высокая производительность".to_string());
                } else {
                    done.push("Питание: не удалось включить высокую производительность".to_string());
                }
            } else {
                done.push("Питание: уже высокая производительность".to_string());
            }
        }
        cfg_set("restore", restore.clone());
    }
    if step_on("s_toasts") {
        let old = reg_get_dword(HKEY_CURRENT_USER, TOAST_KEY, "ToastEnabled").unwrap_or(1);
        if old != 0 && reg_set_dword(HKEY_CURRENT_USER, TOAST_KEY, "ToastEnabled", 0) {
            restore["toasts"] = json!(old);
        }
        done.push("Уведомления Windows: выключены".to_string());
        cfg_set("restore", restore.clone());
    }
    if step_on("s_dvr") {
        let a = reg_get_dword(HKEY_CURRENT_USER, DVR_KEY1, "GameDVR_Enabled").unwrap_or(1);
        let b = reg_get_dword(HKEY_CURRENT_USER, DVR_KEY2, "AppCaptureEnabled").unwrap_or(1);
        if a != 0 || b != 0 {
            reg_set_dword(HKEY_CURRENT_USER, DVR_KEY1, "GameDVR_Enabled", 0);
            reg_set_dword(HKEY_CURRENT_USER, DVR_KEY2, "AppCaptureEnabled", 0);
            restore["dvr"] = json!([a, b]);
        }
        done.push("Фоновая запись Xbox Game Bar: выключена".to_string());
        cfg_set("restore", restore.clone());
    }
    if step_on("s_updates") {
        if admin {
            let stopped: Vec<&str> = SERVICES.iter().copied().filter(|s| service_stop(s)).collect();
            restore["services"] = json!(stopped);
            done.push("Фоновые загрузки Windows: приостановлены".to_string());
        } else {
            done.push("Фоновые загрузки: нужны права администратора".to_string());
        }
        cfg_set("restore", restore.clone());
    }
    if step_on("s_close") {
        let list: Vec<String> = cfg_get("close_list").as_array().into_iter().flatten()
            .filter_map(|v| v.as_str().map(String::from)).collect();
        if !list.is_empty() {
            let closed = close_apps(&list);
            if !closed.is_empty() {
                let names: Vec<String> = closed.iter().map(|c| desk::games::pretty(&c.0)).collect();
                done.push(format!("Закрыто: {}", names.join(", ")));
                restore["closed"] = json!(closed.iter().map(|c| c.1.clone()).filter(|p| !p.is_empty()).collect::<Vec<_>>());
                cfg_set("restore", restore.clone());
            }
        }
    }
    if step_on("s_mem") {
        let before = avail_mb();
        let skip: Vec<u32> = game.as_ref().map(|g| vec![g.0]).unwrap_or_default();
        trim_background(&skip);
        let purged = admin && purge_standby();
        std::thread::sleep(Duration::from_millis(300));
        let freed = (avail_mb() - before).max(0.0);
        done.push(if freed >= 1024.0 {
            format!("Освобождено памяти: {:.1} ГБ", freed / 1024.0)
        } else {
            format!("Освобождено памяти: {freed:.0} МБ")
        });
        if !purged {
            done.push("Кэш Windows не сброшен — нужны права администратора".to_string());
        }
    }
    if step_on("s_prio") {
        if let Some((pid, name)) = &game {
            unsafe {
                let h = OpenProcess(PROCESS_SET_INFORMATION, 0, *pid);
                if !h.is_null() && SetPriorityClass(h, HIGH_PRIORITY_CLASS) != 0 {
                    restore["prio"] = json!(pid);
                    done.push(format!("Приоритет {}: высокий", desk::games::pretty(name)));
                }
                if !h.is_null() {
                    CloseHandle(h);
                }
            }
            cfg_set("restore", restore.clone());
        }
    }
    cfg_set("restore", restore);
    done
}

/// Вернуть всё, что поменяли (по записи «restore»). Возвращает, что сделано.
pub fn disable() -> Vec<String> {
    let r = cfg_get("restore");
    let mut done = Vec::new();
    if let Some(p) = r["power"].as_str() {
        power_set(p);
        done.push("Питание: как было".to_string());
    }
    if let Some(t) = r["toasts"].as_u64() {
        reg_set_dword(HKEY_CURRENT_USER, TOAST_KEY, "ToastEnabled", t as u32);
        done.push("Уведомления: включены".to_string());
    }
    if let Some(d) = r["dvr"].as_array() {
        reg_set_dword(HKEY_CURRENT_USER, DVR_KEY1, "GameDVR_Enabled", d.first().and_then(|v| v.as_u64()).unwrap_or(1) as u32);
        reg_set_dword(HKEY_CURRENT_USER, DVR_KEY2, "AppCaptureEnabled", d.get(1).and_then(|v| v.as_u64()).unwrap_or(1) as u32);
    }
    for s in r["services"].as_array().into_iter().flatten().filter_map(|v| v.as_str()) {
        service_start(s);
    }
    if let Some(pid) = r["prio"].as_u64() {
        unsafe {
            let h = OpenProcess(PROCESS_SET_INFORMATION, 0, pid as u32);
            if !h.is_null() {
                SetPriorityClass(h, NORMAL_PRIORITY_CLASS);
                CloseHandle(h);
            }
        }
    }
    if cfg_b("reopen", true) {
        let paths: Vec<String> = r["closed"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect();
        let running: Vec<String> = processes().into_iter().map(|p| p.2).collect();
        for p in &paths {
            let exe = std::path::Path::new(p).file_name().map(|f| f.to_string_lossy().to_lowercase()).unwrap_or_default();
            if !running.contains(&exe) {
                unsafe {
                    windows_sys::Win32::UI::Shell::ShellExecuteW(std::ptr::null_mut(), w("open").as_ptr(), w(p).as_ptr(),
                                                                 std::ptr::null(), std::ptr::null(), SW_SHOWMINNOACTIVE);
                }
            }
        }
        if !paths.is_empty() {
            done.push(format!("Запущено снова: {}", paths.len()));
        }
    }
    cfg_set("restore", Value::Null);
    done
}

/// Есть несохранённые изменения с прошлого раза (программа закрылась посреди игры).
pub fn pending_restore() -> bool {
    cfg_get("restore").as_object().map_or(false, |o| !o.is_empty())
}
