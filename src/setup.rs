//! Установщик NetMeter — один файл, программа вшита внутрь.
//!
//! NetMeterSetup.exe                                   — установка
//! <папка программы>\uninstall\NetMeterSetup.exe --uninstall — удаление (так его запускают «Приложения» Windows)

#![windows_subsystem = "windows"]
#![allow(dead_code)]

mod ui;
mod startup;
mod util;
#[allow(dead_code)]
mod theme;
mod i18n;
#[allow(dead_code)]
mod style;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use ui::Font;
use util::*;

/// Версия из Cargo.toml ("1.4.0" → "1.4"), подставляет build.rs.
const VERSION: &str = env!("NM_VERSION");

static APP_EXE: &[u8] = include_bytes!("../payload/NetMeter.exe");
static PM_EXE: &[u8] = include_bytes!("../payload/PresentMon.exe");
static PM_LIC: &[u8] = include_bytes!("../payload/PresentMon-LICENSE.txt");

fn default_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| "C:\\".into());
    PathBuf::from(base).join("Programs").join("NetMeter")
}

fn installed_dir() -> Option<PathBuf> {
    reg_get_string(HKEY_CURRENT_USER, UNINST_KEY, "InstallLocation").map(PathBuf::from)
}

/// Папка установки всегда заканчивается на \NetMeter — тогда удаление может спокойно стереть её целиком.
fn norm_dir(s: &str) -> PathBuf {
    let s = s.trim().trim_matches('"').trim_end_matches(['\\', '/']);
    let d = if s.is_empty() { default_dir() } else { PathBuf::from(s) };
    if d.file_name().map_or(false, |n| n.to_string_lossy().eq_ignore_ascii_case("NetMeter")) {
        d
    } else {
        d.join("NetMeter")
    }
}

fn is_inside(path: &Path, dir: &Path) -> bool {
    path.to_string_lossy().to_lowercase().starts_with(&dir.to_string_lossy().to_lowercase())
}

fn process_path(pid: u32) -> Option<PathBuf> {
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

/// Закрыть запущенный NetMeter (любую копию) и PresentMon из папки программы.
fn kill_running(dir: &Path) {
    let me = unsafe { GetCurrentProcessId() };
    let mut handles = Vec::new();
    for (pid, _, name) in processes() {
        if pid == me {
            continue;
        }
        let ours = name == "netmeter.exe"
            || (name == "presentmon.exe" && process_path(pid).map_or(false, |p| is_inside(&p, dir)));
        if !ours {
            continue;
        }
        unsafe {
            let h = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, pid);
            if !h.is_null() {
                TerminateProcess(h, 0);
                handles.push(h);
            }
        }
    }
    for h in handles {
        unsafe {
            WaitForSingleObject(h, 3000);
            CloseHandle(h);
        }
    }
}

/// Записать файл; если он ещё занят (процесс только что закрыт) — несколько попыток.
fn write_file(path: &Path, data: &[u8]) -> Result<(), String> {
    let mut last = String::new();
    for _ in 0..20 {
        match std::fs::write(path, data) {
            Ok(()) => return Ok(()),
            Err(e) => last = e.to_string(),
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    Err(format!("{}: {last}", path.display()))
}

fn merge_config(values: &[(&str, Value)]) {
    let dir = data_dir();
    let _ = std::fs::create_dir_all(&dir);
    let p = dir.join("config.json");
    let mut cfg: serde_json::Map<String, Value> = std::fs::read(&p).ok()
        .and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    for (k, v) in values {
        cfg.insert(k.to_string(), v.clone());
    }
    let _ = std::fs::write(&p, serde_json::to_vec_pretty(&Value::Object(cfg)).unwrap_or_default());
}

fn dir_size_kb(d: &Path) -> u32 {
    fn walk(d: &Path) -> u64 {
        std::fs::read_dir(d).map(|rd| rd.flatten().map(|e| {
            let p = e.path();
            if p.is_dir() { walk(&p) } else { e.metadata().map_or(0, |m| m.len()) }
        }).sum()).unwrap_or(0)
    }
    (walk(d) / 1024) as u32
}

#[derive(Clone)]
struct Opts {
    desk: bool,
    start: bool,
    auto: bool,
    run: bool,
}

#[derive(Default)]
struct Job {
    frac: f64,
    text: String,
    result: Option<Result<String, String>>,
}

type JobS = Arc<Mutex<Job>>;

fn step(j: &JobS, frac: f64, text: &str) {
    let mut g = j.lock().unwrap();
    g.frac = frac;
    g.text = text.into();
}

fn do_install(d: PathBuf, o: Opts, j: JobS) {
    let r = (|| -> Result<String, String> {
        let exe = d.join("NetMeter.exe");
        let exe_s = exe.display().to_string();
        let d_s = d.display().to_string();
        step(&j, 0.1, "Закрываю запущенный NetMeter…");
        kill_running(&d);
        step(&j, 0.25, "Копирую файлы…");
        // остатки прежней версии на Python — больше не нужны
        for old in ["_internal", "icons"] {
            let _ = std::fs::remove_dir_all(d.join(old));
        }
        let _ = std::fs::remove_dir_all(d.join("uninstall"));
        let _ = std::fs::remove_file(d.join("Uninstall.exe"));
        std::fs::create_dir_all(&d).map_err(|e| format!("Не удалось создать папку {d_s}: {e}"))?;
        write_file(&exe, APP_EXE)?;
        write_file(&d.join("PresentMon.exe"), PM_EXE)?;
        write_file(&d.join("PresentMon-LICENSE.txt"), PM_LIC)?;

        step(&j, 0.4, "Копирую программу удаления…");
        let un_dir = d.join("uninstall");
        let _ = std::fs::create_dir_all(&un_dir);
        let un = un_dir.join("NetMeterSetup.exe");
        let me = std::env::current_exe().map_err(|e| e.to_string())?;
        std::fs::copy(&me, &un).map_err(|e| format!("{}: {e}", un.display()))?;

        step(&j, 0.5, "Создаю ярлыки…");
        if let Some(sm) = start_menu_dir() {
            let lnk = sm.join("NetMeter.lnk");
            if o.start {
                make_shortcut(&lnk, &exe_s, "", &d_s, None, "Скорость сети, пинг и FPS");
            } else {
                let _ = std::fs::remove_file(lnk);
            }
        }
        // shortcut_theme = null — NetMeter при запуске сам поставит ярлыку иконку текущей темы
        merge_config(&[("desktop_shortcut", json!(o.desk)), ("shortcut_theme", Value::Null)]);
        if let Some(desk) = desktop_dir() {
            let lnk = desk.join("NetMeter.lnk");
            if o.desk {
                make_shortcut(&lnk, &exe_s, "", &d_s, None, "Скорость сети, пинг и FPS");
            } else {
                let _ = std::fs::remove_file(lnk);
            }
        }

        step(&j, 0.7, "Настраиваю автозапуск…");
        if !configure_startup(&exe_s, o.auto) {
            return Err("Windows не разрешила изменить автозапуск NetMeter. Запусти установщик от администратора.".into());
        }

        step(&j, 0.85, "Регистрирую в «Приложениях» Windows…");
        let un_s = un.display().to_string();
        let hk = HKEY_CURRENT_USER;
        reg_set_string(hk, UNINST_KEY, "DisplayName", "NetMeter");
        reg_set_string(hk, UNINST_KEY, "DisplayVersion", VERSION);
        reg_set_string(hk, UNINST_KEY, "Publisher", "lompii");
        reg_set_string(hk, UNINST_KEY, "DisplayIcon", &exe_s);
        reg_set_string(hk, UNINST_KEY, "InstallLocation", &d_s);
        reg_set_string(hk, UNINST_KEY, "UninstallString", &format!("\"{un_s}\" --uninstall"));
        reg_set_string(hk, UNINST_KEY, "QuietUninstallString", &format!("\"{un_s}\" --uninstall"));
        reg_set_dword(hk, UNINST_KEY, "EstimatedSize", dir_size_kb(&d));
        reg_set_dword(hk, UNINST_KEY, "NoModify", 1);
        reg_set_dword(hk, UNINST_KEY, "NoRepair", 1);
        refresh_shell();
        step(&j, 1.0, "Готово!");
        Ok(exe_s)
    })();
    j.lock().unwrap().result = Some(r);
}

fn do_uninstall(d: PathBuf, keep: bool, j: JobS) {
    step(&j, 0.15, "Закрываю NetMeter…");
    kill_running(&d);
    step(&j, 0.35, "Убираю автозапуск…");
    if !configure_startup(&d.join("NetMeter.exe").display().to_string(), false) {
        j.lock().unwrap().result = Some(Err("Запусти удаление от администратора, чтобы отключить автозапуск.".into()));
        return;
    }
    step(&j, 0.55, "Удаляю ярлыки…");
    for dir in [desktop_dir(), start_menu_dir()].into_iter().flatten() {
        let _ = std::fs::remove_file(dir.join("NetMeter.lnk"));
    }
    step(&j, 0.7, "Удаляю запись из «Приложений»…");
    unsafe {
        RegDeleteTreeW(HKEY_CURRENT_USER, w(UNINST_KEY).as_ptr());
        RegDeleteKeyW(HKEY_CURRENT_USER, w(UNINST_KEY).as_ptr());
    }
    if !keep {
        let _ = std::fs::remove_dir_all(data_dir());
    }
    step(&j, 0.85, "Удаляю файлы…");
    // программа удаления сама лежит в этой папке — всё, кроме неё, удаляем сейчас,
    // а саму папку — через пару секунд после выхода
    if d.file_name().map_or(false, |n| n.to_string_lossy().eq_ignore_ascii_case("NetMeter")) && d.is_dir() {
        if let Ok(rd) = std::fs::read_dir(&d) {
            for e in rd.flatten() {
                let p = e.path();
                if p.file_name().map_or(false, |n| n == "uninstall") {
                    continue;
                }
                let _ = if p.is_dir() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
            }
        }
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("cmd")
            .raw_arg(format!("/c timeout /t 2 /nobreak >nul & rmdir /s /q \"{}\"", d.display()))
            .creation_flags(0x0800_0000)
            .spawn();
    }
    refresh_shell();
    step(&j, 1.0, "Готово");
    j.lock().unwrap().result = Some(Ok(String::new()));
}

fn browse(owner: HWND) -> Option<String> {
    use windows_sys::Win32::UI::Shell::*;
    unsafe {
        windows_sys::Win32::System::Ole::OleInitialize(std::ptr::null_mut());
        let title = w("Куда установить NetMeter");
        let mut bi: BROWSEINFOW = std::mem::zeroed();
        bi.hwndOwner = owner;
        bi.lpszTitle = title.as_ptr();
        bi.ulFlags = BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE;
        let pidl = SHBrowseForFolderW(&bi);
        if pidl.is_null() {
            return None;
        }
        let mut buf = [0u16; 1024];
        let ok = SHGetPathFromIDListW(pidl, buf.as_mut_ptr()) != 0;
        windows_sys::Win32::System::Com::CoTaskMemFree(pidl as *const _);
        ok.then(|| from_w(&buf))
    }
}

#[derive(Clone, PartialEq)]
enum Page {
    Welcome,
    Options,
    Progress,
    Done(String),
    Error(String),
    Uninstall,
    Uninstalled,
}

fn header(u: &mut ui::Ui, uninstall: bool) {
    u.row(|u| {
        u.icon(1, 40.0);
        u.text_f("NetMeter", ui::FG, Font::Big);
    });
    u.gap(2.0);
    u.text(&format!("Скорость сети, пинг и FPS   ·   {}   ·   версия {VERSION}",
                    if uninstall { "удаление" } else { "установка" }), ui::DIM);
    u.gap(14.0);
}

fn main() {
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_SYSTEM_AWARE) };
    let uninstall = std::env::args().any(|a| a == "--uninstall");
    // язык — как в NetMeter (или как в Windows)
    let lang = std::fs::read(data_dir().join("config.json")).ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v.get("lang").and_then(|l| l.as_str()).map(String::from)).unwrap_or_default();
    i18n::init(&lang);
    // автообновление из NetMeter: ставим поверх с прежними настройками, без вопросов
    let update = !uninstall && std::env::args().any(|a| a == "--update") && installed_dir().is_some();
    let mut page = if uninstall { Page::Uninstall } else if update { Page::Progress } else { Page::Welcome };
    let mut dir = installed_dir().unwrap_or_else(default_dir).display().to_string();
    let mut o = Opts { desk: true, start: true, auto: true, run: true };
    let mut keep = true;
    let job: JobS = Arc::new(Mutex::new(Job::default()));
    if update {
        o.desk = desktop_dir().map_or(false, |d| d.join("NetMeter.lnk").exists());
        o.start = start_menu_dir().map_or(false, |d| d.join("NetMeter.lnk").exists());
        o.auto = reg_get_string(HKEY_CURRENT_USER, RUN_KEY, APP).is_some() || startup::enabled(&norm_dir(&dir).join("NetMeter.exe").display().to_string());
        let (d, oo, j) = (PathBuf::from(&dir), o.clone(), job.clone());
        std::thread::spawn(move || do_install(d, oo, j));
    }
    let un_dir = installed_dir().unwrap_or_else(|| {
        let here = exe_dir();
        if here.file_name().map_or(false, |n| n.to_string_lossy().eq_ignore_ascii_case("uninstall")) {
            here.parent().map(|p| p.to_path_buf()).unwrap_or(here)
        } else {
            here
        }
    });

    let title = if uninstall { "Удаление NetMeter" } else if update { "Обновление NetMeter" } else { "Установка NetMeter" };
    let hwnd = ui::open(title, 560.0, 150, Box::new(move |u| {
        header(u, uninstall);
        // результат фоновой работы
        if page == Page::Progress {
            if let Some(r) = job.lock().unwrap().result.take() {
                page = match r {
                    Ok(exe) if uninstall => { let _ = exe; Page::Uninstalled }
                    Ok(exe) if update => {
                        // обновились — сразу запускаем новую версию и закрываемся
                        shell_open(&exe);
                        return false;
                    }
                    Ok(exe) => Page::Done(exe),
                    Err(e) => Page::Error(e),
                };
            }
        }
        let mut keep_open = true;
        match page.clone() {
            Page::Welcome => {
                u.text_f("Установка NetMeter", ui::FG, Font::Bold);
                u.gap(6.0);
                u.text("Небольшой виджет на панели задач рядом с часами. Он показывает:", ui::DIM);
                u.gap(4.0);
                for line in ["скорость загрузки и отдачи в реальном времени",
                             "пинг до серверов CS2, GTA 5 RP и любых своих адресов",
                             "сколько трафика ушло за день и за месяц",
                             "FPS и пинг поверх игр — по Ctrl + Alt"] {
                    u.row(|u| {
                        u.text_f("•", ui::GOOD, Font::Bold);
                        u.text(line, ui::FG);
                    });
                }
                u.gap(14.0);
                u.text("Папка установки:", ui::DIM);
                u.gap(4.0);
                let mut browse_click = false;
                u.row(|u| {
                    dir = u.edit(1, &dir, 410.0);
                    browse_click = u.button("Обзор…", false);
                });
                if browse_click {
                    if let Some(p) = browse(u.hwnd) {
                        let d = norm_dir(&p).display().to_string();
                        u.set_edit(1, &d);
                        dir = d;
                    }
                }
                u.gap(18.0);
                u.row(|u| {
                    if u.button("Далее  →", true) {
                        dir = norm_dir(&dir).display().to_string();
                        page = Page::Options;
                    }
                    if u.button("Отмена", false) {
                        keep_open = false;
                    }
                });
            }
            Page::Options => {
                u.text_f("Что сделать при установке", ui::FG, Font::Bold);
                u.gap(8.0);
                u.check("Ярлык на рабочем столе", &mut o.desk);
                u.check("Ярлык в меню «Пуск»", &mut o.start);
                u.check("Запускать вместе с Windows", &mut o.auto);
                if o.auto && startup::enabled(&norm_dir(&dir).join("NetMeter.exe").display().to_string()) {
                    u.text("Автозапуск с правами администратора настроен в Планировщике Windows.", ui::GOOD);
                }
                u.check("Запустить NetMeter после установки", &mut o.run);
                u.gap(8.0);
                u.text(&format!("Будет установлено в: {dir}"), ui::DIM);
                u.gap(18.0);
                u.row(|u| {
                    if u.button("Установить", true) {
                        *job.lock().unwrap() = Job::default();
                        let (d, oo, j) = (PathBuf::from(&dir), o.clone(), job.clone());
                        std::thread::spawn(move || do_install(d, oo, j));
                        page = Page::Progress;
                    }
                    if u.button("←  Назад", false) {
                        page = Page::Welcome;
                    }
                    if u.button("Отмена", false) {
                        keep_open = false;
                    }
                });
            }
            Page::Progress => {
                let g = job.lock().unwrap();
                u.text_f(if uninstall { "Удаление…" } else if update { "Обновляю NetMeter…" } else { "Установка…" }, ui::FG, Font::Bold);
                u.gap(14.0);
                u.progress(g.frac);
                u.gap(8.0);
                u.text(&g.text, ui::DIM);
            }
            Page::Done(exe) => {
                u.text_f("NetMeter установлен ✓", 0xa5d6a7, Font::Bold);
                u.gap(8.0);
                u.text("Виджет появится на панели задач рядом с часами. Нажми на него правой кнопкой мыши — там все \
                        настройки: пинг до CS2 и NOVA, оверлей с FPS, темы оформления.", ui::DIM);
                u.gap(8.0);
                u.text("Удалить программу можно в «Параметры → Приложения».", ui::DIM);
                u.gap(18.0);
                if u.button("Готово", true) {
                    if o.run {
                        shell_open(&exe);
                    }
                    keep_open = false;
                }
            }
            Page::Error(msg) => {
                u.text_f(if uninstall { "Не получилось удалить" } else { "Не получилось установить" }, 0xef9a9a, Font::Bold);
                u.gap(6.0);
                u.text(&msg, ui::DIM);
                u.gap(6.0);
                u.text("Закрой NetMeter (ПКМ по виджету → «Выход») и попробуй ещё раз. Если NetMeter был запущен от имени \
                        администратора — запусти установщик тоже от имени администратора.", ui::DIM);
                u.gap(18.0);
                u.row(|u| {
                    if u.button("Повторить", true) {
                        *job.lock().unwrap() = Job::default();
                        let (d, oo, j) = (PathBuf::from(&dir), o.clone(), job.clone());
                        std::thread::spawn(move || do_install(d, oo, j));
                        page = Page::Progress;
                    }
                    if u.button("Закрыть", false) {
                        keep_open = false;
                    }
                });
            }
            Page::Uninstall => {
                u.text_f("Удалить NetMeter?", ui::FG, Font::Bold);
                u.gap(6.0);
                u.text(&format!("Папка программы: {}", un_dir.display()), ui::DIM);
                u.gap(10.0);
                u.check("Оставить статистику трафика и настройки (пригодятся, если поставишь снова)", &mut keep);
                u.gap(18.0);
                u.row(|u| {
                    if u.button("Удалить", true) {
                        *job.lock().unwrap() = Job::default();
                        let (d, k, j) = (un_dir.clone(), keep, job.clone());
                        std::thread::spawn(move || do_uninstall(d, k, j));
                        page = Page::Progress;
                    }
                    if u.button("Отмена", false) {
                        keep_open = false;
                    }
                });
            }
            Page::Uninstalled => {
                u.text_f("NetMeter удалён", 0xa5d6a7, Font::Bold);
                u.gap(6.0);
                u.text(if keep { "Спасибо, что пользовался! Статистика и настройки сохранены — при повторной установке всё вернётся." }
                       else { "Спасибо, что пользовался!" }, ui::DIM);
                u.gap(18.0);
                if u.button("Закрыть", true) {
                    keep_open = false;
                }
            }
        }
        keep_open
    }));
    if hwnd.is_null() {
        return;
    }
    unsafe {
        // окно установщика — обычное, не поверх всех
        SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        ui::quit_on_close(hwnd);
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
