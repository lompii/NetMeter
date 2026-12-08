//! Translate Desk — перевод с экрана и из буфера обмена.
//! Ctrl+Alt+T — выделяешь область экрана, Windows распознаёт текст, программа переводит.
//! Ctrl+Alt+Y — переводит то, что сейчас скопировано. Живёт в трее, хранит историю.
#![windows_subsystem = "windows"]

mod ocr;
mod overlay;
mod translate;

use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::Mutex;

use desk::common::*;
use desk::ui;
use serde_json::{json, Value};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const CLASS: &str = "TranslateDeskHost";
const HK_AREA: i32 = 1;
const HK_CLIP: i32 = 2;
const VK_T: u16 = 0x54;
const VK_Y: u16 = 0x59;

const EV_DONE: usize = 1;
const EV_SELECT: usize = 2;

static HOST: AtomicIsize = AtomicIsize::new(0);
static WIN: AtomicIsize = AtomicIsize::new(0);

#[derive(Clone, Default)]
struct Job {
    busy: bool,
    stage: String,
    src: String,
    dst: String,
    from: String,
    error: String,
    /// новый результат — подставить в поля окна
    fresh: bool,
}

static JOB: Mutex<Job> = Mutex::new(Job {
    busy: false, stage: String::new(), src: String::new(), dst: String::new(), from: String::new(), error: String::new(), fresh: false,
});

fn wake(ev: usize) {
    let h = HOST.load(Ordering::Relaxed);
    if h != 0 {
        unsafe { PostMessageW(h as HWND, WM_WAKE, ev, 0) };
    }
}

fn target() -> String {
    let t = cfg_s("to");
    if t.is_empty() { "ru".into() } else { t }
}

fn main() {
    desk::util::set_app("TranslateDesk");
    if !single_instance(CLASS) {
        return;
    }
    desk::init_look();
    // COM: окно выбора папки, OCR Windows (WinRT)
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
    }
    let autostart = std::env::args().any(|a| a == "--autostart");
    let host = host_window(CLASS, Box::new(host_proc));
    HOST.store(host as isize, Ordering::Relaxed);
    tray_add(host, "Translate Desk — Ctrl+Alt+T");
    let ok = hotkey(host, HK_AREA, VK_T) & hotkey(host, HK_CLIP, VK_Y);
    if !ok {
        notify(host, "Translate Desk", "Ctrl+Alt+T или Ctrl+Alt+Y заняты другой программой — пользуйся кнопками в окне.");
    }
    if !autostart {
        open_window();
    }
    run_loop();
    tray_remove(host);
}

fn host_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    match m {
        WM_HOTKEY => {
            if wp as i32 == HK_AREA {
                select_area();
            } else {
                from_clipboard();
            }
            Some(0)
        }
        WM_TRAY => {
            match lp as u32 {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => open_window(),
                WM_RBUTTONUP => match tray_menu(h, &[(1, "Открыть Translate Desk"), (0, ""), (2, "Перевести область экрана	Ctrl+Alt+T"),
                                                    (3, "Перевести скопированное	Ctrl+Alt+Y"), (0, ""), (9, "Выход")]) {
                    1 => open_window(),
                    2 => select_area(),
                    3 => from_clipboard(),
                    9 => unsafe {
                        let w = WIN.load(Ordering::Relaxed);
                        if w != 0 {
                            DestroyWindow(w as HWND);
                        }
                        PostQuitMessage(0);
                    },
                    _ => {}
                },
                _ => {}
            }
            Some(0)
        }
        WM_WAKE => {
            if wp == EV_SELECT {
                select_area();
            } else if wp == EV_DONE {
                let j = JOB.lock().unwrap().clone();
                if !j.error.is_empty() {
                    notify(h, "Translate Desk", &j.error);
                } else if cfg_b("notify", true) && !j.dst.is_empty() {
                    let short: String = j.dst.chars().take(200).collect();
                    notify(h, if cfg_b("auto_copy", true) { "Перевод скопирован" } else { "Перевод" }, &short);
                }
                if cfg_b("show_window", true) || !j.error.is_empty() {
                    open_window();
                }
                let w = WIN.load(Ordering::Relaxed);
                if w != 0 {
                    ui::invalidate(w as HWND);
                }
            }
            Some(0)
        }
        _ => None,
    }
}

/// Ctrl+Alt+T: выделение → OCR → перевод.
fn select_area() {
    // окно программы не должно попасть на снимок
    let w = WIN.load(Ordering::Relaxed);
    let was_visible = w != 0 && unsafe { IsWindowVisible(w as HWND) } != 0;
    if was_visible {
        unsafe { ShowWindow(w as HWND, SW_HIDE) };
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
    overlay::select(Box::new(move |shot| {
        let Some((px, sw, sh)) = shot else {
            if was_visible {
                unsafe { ShowWindow(w as HWND, SW_SHOW) };
            }
            return;
        };
        start_job("Распознаю текст…", move || {
            let lang = cfg_s("ocr_lang");
            let text = ocr::recognize(&px, sw, sh, &lang)?;
            if text.trim().is_empty() {
                return Err("Текст не найден. Выдели область поточнее или выбери язык текста в окне программы.".into());
            }
            Ok(text)
        });
    }));
}

/// Ctrl+Alt+Y: перевести скопированный текст.
fn from_clipboard() {
    match clipboard_text().filter(|t| !t.trim().is_empty()) {
        Some(t) => start_job("Перевожу…", move || Ok(t)),
        None => {
            JOB.lock().unwrap().error = "В буфере обмена нет текста.".into();
            wake(EV_DONE);
        }
    }
}

/// Получить текст (OCR или буфер) и перевести — в фоне.
fn start_job(stage: &str, get: impl FnOnce() -> Result<String, String> + Send + 'static) {
    {
        let mut j = JOB.lock().unwrap();
        if j.busy {
            return;
        }
        j.busy = true;
        j.stage = stage.into();
        j.error.clear();
    }
    std::thread::spawn(move || {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        let r = get().and_then(|src| {
            JOB.lock().unwrap().stage = "Перевожу…".into();
            let to = target();
            translate::translate(&src, &to).map(|(dst, from)| (src, dst, from))
        });
        let mut j = JOB.lock().unwrap();
        j.busy = false;
        match r {
            Ok((src, dst, from)) => {
                if cfg_b("auto_copy", true) {
                    desk::util::copy_text(&dst);
                }
                push_history(&src, &dst);
                j.src = src;
                j.dst = dst;
                j.from = from;
                j.fresh = true;
            }
            Err(e) => j.error = e,
        }
        drop(j);
        wake(EV_DONE);
    });
}

/// Перевести текст из поля окна (кнопка «Перевести»).
fn translate_text(src: String) {
    start_job("Перевожу…", move || Ok(src));
}

fn push_history(src: &str, dst: &str) {
    let mut h: Vec<Value> = cfg_get("history").as_array().cloned().unwrap_or_default();
    h.retain(|e| e["src"].as_str() != Some(src));
    h.insert(0, json!({ "src": src, "dst": dst }));
    h.truncate(20);
    cfg_set("history", Value::Array(h));
}

fn one_line(s: &str, n: usize) -> String {
    let t: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() > n {
        format!("{}…", t.chars().take(n).collect::<String>())
    } else {
        t
    }
}

fn open_window() {
    let w = WIN.load(Ordering::Relaxed);
    if w != 0 && unsafe { IsWindow(w as HWND) } != 0 {
        unsafe {
            ShowWindow(w as HWND, SW_RESTORE);
            SetForegroundWindow(w as HWND);
        }
        ui::invalidate(w as HWND);
        return;
    }
    let langs = ocr::languages();
    let mut tab = 0usize;
    let mut first = true;
    let hwnd = ui::open_ex("Translate Desk", 620.0, 1000, false, Box::new(move |u| {
        let mut j = JOB.lock().unwrap().clone();
        if first || j.fresh {
            u.set_edit(201, &j.src);
            u.set_edit(202, &j.dst);
            JOB.lock().unwrap().fresh = false;
            j.fresh = false;
            first = false;
        }
        u.row(|u| {
            if u.button("Выделить на экране   Ctrl+Alt+T", true) {
                wake(EV_SELECT); // после закрытия этого кадра — окно спрячется перед снимком
            }
            if u.button("Перевести скопированное   Ctrl+Alt+Y", false) {
                from_clipboard();
            }
        });
        u.gap(10.0);
        if let Some(t) = u.tabs(&["Перевод", "История", "Настройки"], tab) {
            tab = t;
        }
        match tab {
            0 => {
                let from = if j.from.is_empty() { String::new() } else { format!("  ·  язык: {}", j.from) };
                u.text(&format!("Текст{from}"), ui::DIM);
                u.gap(2.0);
                let src = u.area(201, &j.src, 6, false);
                u.gap(8.0);
                u.text("Перевести на", ui::DIM);
                let tg = target();
                let sel = translate::TARGETS.iter().position(|(c, _)| *c == tg);
                let names: Vec<&str> = translate::TARGETS.iter().map(|(_, n)| *n).collect();
                if let Some(i) = u.choice(&names, sel) {
                    cfg_set("to", json!(translate::TARGETS[i].0));
                    if !src.trim().is_empty() {
                        translate_text(src.clone());
                    }
                }
                u.gap(8.0);
                let dst = u.area(202, &j.dst, 6, true);
                u.gap(8.0);
                if j.busy {
                    u.text(&j.stage, ui::DIM);
                } else if !j.error.is_empty() {
                    u.text(&j.error, ui::BAD);
                }
                u.gap(4.0);
                u.row(|u| {
                    if u.button("Перевести", true) && !src.trim().is_empty() {
                        translate_text(src.clone());
                    }
                    if u.button("Копировать перевод", false) {
                        desk::util::copy_text(&dst);
                    }
                    if u.button("Копировать текст", false) {
                        desk::util::copy_text(&src);
                    }
                    if u.button("Очистить", false) {
                        let mut g = JOB.lock().unwrap();
                        g.src.clear();
                        g.dst.clear();
                        g.from.clear();
                        g.fresh = true;
                    }
                });
            }
            1 => {
                let h = cfg_get("history").as_array().cloned().unwrap_or_default();
                if h.is_empty() {
                    u.text("Здесь будут последние переводы.", ui::DIM);
                }
                for e in h.iter().take(12) {
                    let (s, d) = (e["src"].as_str().unwrap_or(""), e["dst"].as_str().unwrap_or(""));
                    if u.list_row(&one_line(d, 46), &one_line(s, 22), ui::FG, false) {
                        let mut g = JOB.lock().unwrap();
                        g.src = s.into();
                        g.dst = d.into();
                        g.fresh = true;
                        tab = 0;
                    }
                }
                if !h.is_empty() {
                    u.gap(8.0);
                    if u.button("Очистить историю", false) {
                        cfg_set("history", json!([]));
                    }
                }
            }
            _ => {
                u.section("Язык текста на картинке");
                let mut opts: Vec<String> = vec!["Авто (языки Windows)".into()];
                opts.extend(langs.iter().map(|(_, n)| n.clone()));
                let cur = cfg_s("ocr_lang");
                let sel = if cur.is_empty() { Some(0) } else { langs.iter().position(|(t, _)| *t == cur).map(|i| i + 1) };
                let refs: Vec<&str> = opts.iter().map(|s| s.as_str()).collect();
                if let Some(i) = u.choice(&refs, sel) {
                    cfg_set("ocr_lang", json!(if i == 0 { String::new() } else { langs[i - 1].0.clone() }));
                }
                u.gap(4.0);
                u.text("Другие языки распознавания добавляются в Windows: Параметры → Время и язык → Язык.", ui::DIM);
                u.gap(12.0);
                u.section("После перевода");
                let mut v = cfg_b("auto_copy", true);
                if u.check("Сразу копировать перевод в буфер обмена", &mut v) {
                    cfg_set("auto_copy", json!(v));
                }
                let mut v = cfg_b("notify", true);
                if u.check("Показывать перевод уведомлением", &mut v) {
                    cfg_set("notify", json!(v));
                }
                let mut v = cfg_b("show_window", true);
                if u.check("Открывать окно программы", &mut v) {
                    cfg_set("show_window", json!(v));
                }
                u.gap(12.0);
                u.section("Запуск");
                let mut v = desk::util::autostart_get();
                if u.check("Запускать вместе с Windows (в трее)", &mut v) {
                    desk::util::autostart_set(v);
                }
                u.gap(12.0);
                u.text("Текст распознаётся на этом компьютере. Для перевода он отправляется в Google Translate.", ui::DIM);
            }
        }
        u.set_tick(if j.busy { 150 } else { 1000 });
        true
    }));
    WIN.store(hwnd as isize, Ordering::Relaxed);
}
