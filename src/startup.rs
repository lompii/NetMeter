//! Используем только уже разрешённое пользователем задание NetMeter для этой же установки.
//! Новые задания, пароли и изменения политики UAC не требуются.
use std::sync::Mutex;
use std::time::Instant;
use windows::core::{BSTR, Interface, VARIANT};
use windows::Win32::Foundation::VARIANT_BOOL;
use windows::Win32::System::Com::*;
use windows::Win32::System::TaskScheduler::*;

use crate::util::w;

fn current_account(name: &str) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Security::*;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut buf = [0u64; 64];
        let mut n = 0;
        let ok = GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), 512, &mut n);
        CloseHandle(token);
        if ok == 0 { return false; }
        let mut sid = [0u64; 16];
        let mut domain = [0u16; 256];
        let (mut size, mut chars, mut kind) = (128, 256, 0);
        if LookupAccountNameW(std::ptr::null(), w(name).as_ptr(), sid.as_mut_ptr().cast(),
                              &mut size, domain.as_mut_ptr(), &mut chars, &mut kind) == 0 {
            return false;
        }
        let user = &*buf.as_ptr().cast::<TOKEN_USER>();
        kind == SidTypeUser && EqualSid(user.User.Sid, sid.as_mut_ptr().cast()) != 0
    }
}

fn matches_action(exe: &str, path: &str, args: &str) -> bool {
    !exe.is_empty() && path.trim().trim_matches('"').eq_ignore_ascii_case(exe)
        && matches!(args.trim(), "" | "--autostart")
}

fn with_task<T>(exe: &str, f: impl FnOnce(&IRegisteredTask, bool) -> T) -> Option<T> {
    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        struct Com(bool);
        impl Drop for Com { fn drop(&mut self) { if self.0 { unsafe { CoUninitialize(); } } } }
        let _com = Com(init.is_ok());
        let scheduler: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER).ok()?;
        let empty = VARIANT::default();
        scheduler.Connect(&empty, &empty, &empty, &empty).ok()?;
        let root = scheduler.GetFolder(&BSTR::from("\\")).ok()?;
        let task = root.GetTask(&BSTR::from("NetMeter")).ok()?;
        let def = task.Definition().ok()?;
        let actions = def.Actions().ok()?;
        let mut n = 0;
        actions.Count(&mut n).ok()?;
        if n != 1 { return None; }
        let action: IExecAction = actions.get_Item(1).ok()?.cast().ok()?;
        let (mut path, mut args) = (BSTR::new(), BSTR::new());
        action.Path(&mut path).ok()?;
        action.Arguments(&mut args).ok()?;
        if !matches_action(exe, &path.to_string(), &args.to_string()) { return None; }
        let principal = def.Principal().ok()?;
        let (mut level, mut typ, mut name) = (TASK_RUNLEVEL_TYPE(0), TASK_LOGON_TYPE(0), BSTR::new());
        principal.RunLevel(&mut level).ok()?;
        principal.LogonType(&mut typ).ok()?;
        principal.UserId(&mut name).ok()?;
        if level != TASK_RUNLEVEL_HIGHEST || typ != TASK_LOGON_INTERACTIVE_TOKEN
            || !current_account(&name.to_string()) { return None; }
        let triggers = def.Triggers().ok()?;
        triggers.Count(&mut n).ok()?;
        if n != 1 { return None; }
        let trigger = triggers.get_Item(1).ok()?;
        let (mut ty, mut on) = (TASK_TRIGGER_TYPE2(0), VARIANT_BOOL(0));
        trigger.Type(&mut ty).ok()?;
        trigger.Enabled(&mut on).ok()?;
        if ty != TASK_TRIGGER_LOGON || !on.as_bool() { return None; }
        let logon: ILogonTrigger = trigger.cast().ok()?;
        let mut target = BSTR::new();
        logon.UserId(&mut target).ok()?;
        if !target.is_empty() && !current_account(&target.to_string()) { return None; }
        Some(f(&task, task.Enabled().ok()?.as_bool()))
    }
}

static CACHE: Mutex<Option<(String, Instant, bool)>> = Mutex::new(None);

pub fn enabled(exe: &str) -> bool {
    if let Ok(cache) = CACHE.lock() {
        if let Some((path, when, on)) = cache.as_ref() {
            if path == exe && when.elapsed().as_secs() < 30 { return *on; }
        }
    }
    let on = with_task(exe, |_, on| on).unwrap_or(false);
    if let Ok(mut cache) = CACHE.lock() {
        *cache = Some((exe.into(), Instant::now(), on));
    }
    on
}

/// None — подходящего задания нет. При отказе Windows не создаём второй автозапуск.
pub fn set_existing(exe: &str, value: bool) -> Option<bool> {
    let result = with_task(exe, |task, enabled| {
        enabled == value || unsafe { task.SetEnabled(VARIANT_BOOL::from(value)).is_ok() }
    });
    if let Ok(mut cache) = CACHE.lock() { *cache = None; }
    result
}

/// Только для обычного запуска установленного EXE. Решение о доступе принимает планировщик.
pub fn request_start(exe: &str) -> bool {
    with_task(exe, |task, enabled| unsafe {
        if !enabled { return false; }
        match task.State() {
            Ok(TASK_STATE_READY) => task.Run(&VARIANT::default()).is_ok(),
            Ok(TASK_STATE_RUNNING | TASK_STATE_QUEUED) => true,
            _ => false,
        }
    }).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_matching_installation_and_arguments() {
        let exe = r"C:\Programs\NetMeter\NetMeter.exe";
        assert!(matches_action(exe, &format!("\"{exe}\""), ""));
        assert!(matches_action(exe, exe, "--autostart"));
        assert!(!matches_action(exe, exe, "--other"));
        assert!(!matches_action(exe, r"D:\NetMeter.exe", ""));
    }

    #[test]
    #[ignore = "Read-only check of an existing Windows logon task"]
    fn registered_installation() {
        let path = std::env::var("NETMETER_TEST_INSTALLED_EXE").unwrap();
        assert!(enabled(&path));
        assert!(!enabled(&crate::util::exe_path()));
    }
}
