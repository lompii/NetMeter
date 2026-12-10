//! Translate Desk — перевод с экрана и из буфера обмена.
//! Ctrl+Alt+T — выделяешь область экрана, Windows распознаёт текст, программа переводит.
//! Ctrl+Alt+Y — переводит то, что сейчас скопировано. Живёт в трее, хранит историю.
#![windows_subsystem = "windows"]

mod live;
mod ocr;
mod overlay;
mod popup;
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
const HK_LIVE: i32 = 3;
const VK_T: u16 = 0x54;
const VK_Y: u16 = 0x59;
const VK_L: u16 = 0x4c;

const EV_DONE: usize = 1;
const EV_SELECT: usize = 2;
pub const EV_LIVE: usize = 3;
const EV_HOTKEYS: usize = 4;
const EV_LIVE_TOGGLE: usize = 5;

const HOTKEYS: [(i32, &str, Hk, &str); 3] = [
    (HK_AREA, "hk_area", Hk::ctrl_alt(VK_T), "перевести область экрана"),
    (HK_CLIP, "hk_clip", Hk::ctrl_alt(VK_Y), "перевести скопированное"),
    (HK_LIVE, "hk_live", Hk::ctrl_alt(VK_L), "живой перевод: вкл / выкл"),
];

fn register_all(h: HWND) -> Vec<String> {
    let mut busy = Vec::new();
    for (id, key, def, _) in HOTKEYS {
        let hk = cfg_hk(key, def);
        if !register(h, id, hk) {
            busy.push(hk.name());
        }
    }
    busy
}

fn hk_name(i: usize) -> String {
    cfg_hk(HOTKEYS[i].1, HOTKEYS[i].2).name()
}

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
    /// где был текст на экране (для плашки с переводом); None — из буфера обмена
    at: Option<RECT>,
}

static JOB: Mutex<Job> = Mutex::new(Job {
    busy: false, stage: String::new(), src: String::new(), dst: String::new(), from: String::new(), error: String::new(), fresh: false,
    at: None,
});

pub fn wake(ev: usize) {
    let h = HOST.load(Ordering::Relaxed);
    if h != 0 {
        unsafe { PostMessageW(h as HWND, WM_WAKE, ev, 0) };
    }
}

pub fn target() -> String {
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
    tray_add(host, &format!("Translate Desk — {}", hk_name(0)));
    let busy = register_all(host);
    if !busy.is_empty() {
        notify(host, "Translate Desk", &format!("{} заняты другой программой — смени их в «Настройках».", busy.join(", ")));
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
            match wp as i32 {
                HK_AREA => select_area(),
                HK_LIVE => toggle_live(),
                _ => from_clipboard(),
            }
            Some(0)
        }
        WM_TRAY => {
            match lp as u32 {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => open_window(),
                WM_RBUTTONUP => match tray_menu(h, &[(1, "Открыть Translate Desk"), (0, ""),
                                                    (2, &format!("Перевести область экрана\t{}", hk_name(0))),
                                                    (3, &format!("Перевести скопированное\t{}", hk_name(1))),
                                                    (4, &format!("{}\t{}", if live::on() { "Остановить живой перевод" } else { "Живой перевод области" }, hk_name(2))),
                                                    (0, ""), (9, "Выход")]) {
                    1 => open_window(),
                    2 => select_area(),
                    3 => from_clipboard(),
                    4 => toggle_live(),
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
            if wp == EV_HOTKEYS {
                let busy = register_all(h);
                if !busy.is_empty() {
                    notify(h, "Translate Desk", &format!("{} занято другой программой — выбери другое сочетание.", busy.join(", ")));
                }
                tray_tip(h, &format!("Translate Desk — {}", hk_name(0)));
            } else if wp == EV_LIVE_TOGGLE {
                toggle_live();
            } else if wp == EV_LIVE {
                if live::on() {
                    if let Some((r, t)) = live::OUT.lock().unwrap().take() {
                        popup::show(r, &t, true);
                    }
                } else if popup::is_live() {
                    popup::close();
                }
            } else if wp == EV_SELECT {
                select_area();
            } else if wp == EV_DONE {
                let j = JOB.lock().unwrap().clone();
                if !j.error.is_empty() {
                    notify(h, "Translate Desk", &j.error);
                } else if !j.dst.is_empty() {
                    let from_window = j.at.is_none() && WIN.load(Ordering::Relaxed) != 0
                        && unsafe { GetForegroundWindow() } == WIN.load(Ordering::Relaxed) as HWND;
                    if cfg_b("popup", true) && !live::on() && !from_window {
                        // плашка на месте текста; для скопированного — у курсора
                        let at = j.at.unwrap_or_else(|| {
                            let mut p = POINT { x: 0, y: 0 };
                            unsafe { GetCursorPos(&mut p) };
                            RECT { left: p.x + 12, top: p.y + 16, right: p.x + 12, bottom: p.y + 16 }
                        });
                        popup::show(at, &j.dst, false);
                    }
                    if cfg_b("notify", false) {
                        let short: String = j.dst.chars().take(200).collect();
                        notify(h, if cfg_b("auto_copy", true) { "Перевод скопирован" } else { "Перевод" }, &short);
                    }
                }
                if cfg_b("show_window", false) || !j.error.is_empty() {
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
        let Some(((px, sw, sh), at)) = shot else {
            if was_visible {
                unsafe { ShowWindow(w as HWND, SW_SHOW) };
            }
            return;
        };
        if was_visible {
            unsafe { ShowWindow(w as HWND, SW_SHOWNOACTIVATE) };
        }
        start_job("Распознаю текст…", Some(at), move || {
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
        Some(t) => start_job("Перевожу…", None, move || Ok(t)),
        None => {
            JOB.lock().unwrap().error = "В буфере обмена нет текста.".into();
            wake(EV_DONE);
        }
    }
}

/// Получить текст (OCR или буфер) и перевести — в фоне.
fn start_job(stage: &str, at: Option<RECT>, get: impl FnOnce() -> Result<String, String> + Send + 'static) {
    {
        let mut j = JOB.lock().unwrap();
        if j.busy {
            return;
        }
        j.busy = true;
        j.stage = stage.into();
        j.error.clear();
        j.at = at;
    }
    std::thread::spawn(move || {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        let r = get().and_then(|src| {
            JOB.lock().unwrap().stage = "Перевожу…".into();
            let to = target();
            translate::translate_smart(&src, &to).map(|(dst, from)| (src, dst, from))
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
    start_job("Перевожу…", None, move || Ok(src));
}

/// Живой перевод: выбрать область → переводить её каждые пару секунд. Повторно — выключить.
fn toggle_live() {
    if live::on() {
        live::stop();
        popup::close();
        return;
    }
    popup::close();
    overlay::select(Box::new(|pick| {
        if let Some((_, r)) = pick {
            popup::forget_pos();
            live::start(r);
        }
    }));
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
    let mut capturing: Option<usize> = None;
    let hwnd = ui::open_ex("Translate Desk", 620.0, 1000, false, Box::new(move |u| {
        if take_keys() {
            tab = 2;
        }
        let mut j = JOB.lock().unwrap().clone();
        if first || j.fresh {
            u.set_edit(201, &j.src);
            u.set_edit(202, &j.dst);
            JOB.lock().unwrap().fresh = false;
            j.fresh = false;
            first = false;
        }
        u.row(|u| {
            if u.button(&format!("Выделить на экране   {}", hk_name(0)), true) {
                wake(EV_SELECT); // после закрытия этого кадра — окно спрячется перед снимком
            }
            if u.button(&format!("Скопированное   {}", hk_name(1)), false) {
                from_clipboard();
            }
        });
        u.gap(6.0);
        u.row(|u| {
            if live::on() {
                if u.button("■  Остановить живой перевод", true) {
                    wake(EV_LIVE_TOGGLE);
                }
            } else if u.button(&format!("Живой перевод области   {}", hk_name(2)), false) {
                wake(EV_LIVE_TOGGLE);
            }
        });
        if live::on() {
            u.gap(4.0);
            u.text("Живой перевод включён: новые строки переводятся сами, с любого языка. Плашку можно перенести: Ctrl + правая кнопка мыши.", ui::GOOD);
        }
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
                let mut opts: Vec<String> = vec!["Авто (все языки сразу)".into()];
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
                let mut v = cfg_b("popup", true);
                if u.check("Показывать перевод плашкой прямо на экране", &mut v) {
                    cfg_set("popup", json!(v));
                }
                if cfg_b("popup", true) {
                    if let Some(i) = u.choice(&["Поверх текста", "Под текстом"], Some(cfg_b("popup_below", false) as usize)) {
                        cfg_set("popup_below", json!(i == 1));
                    }
                    u.gap(4.0);
                    u.text("Плашка висит:", ui::FG);
                    const SECS: [f64; 4] = [10.0, 30.0, 60.0, 0.0];
                    let cur = cfg_n("popup_secs", 30.0);
                    if let Some(i) = u.choice(&["10 секунд", "30 секунд", "1 минуту", "пока не закрою"], SECS.iter().position(|s| *s == cur)) {
                        cfg_set("popup_secs", json!(SECS[i]));
                    }
                    u.text("Пока на плашке мышь, она не исчезает. Клик — скопировать и закрыть, правая кнопка — закрыть.", ui::DIM);
                    u.gap(4.0);
                }
                let mut v = cfg_b("auto_copy", true);
                if u.check("Сразу копировать перевод в буфер обмена", &mut v) {
                    cfg_set("auto_copy", json!(v));
                }
                let mut v = cfg_b("notify", false);
                if u.check("Показывать перевод уведомлением Windows", &mut v) {
                    cfg_set("notify", json!(v));
                }
                let mut v = cfg_b("show_window", false);
                if u.check("Открывать окно программы", &mut v) {
                    cfg_set("show_window", json!(v));
                }
                u.gap(12.0);
                u.section("Живой перевод");
                u.text("Как часто проверять область", ui::FG);
                let cur = cfg_n("live_secs", 2.0) as usize;
                let opts = [1usize, 2, 3, 5];
                let names = ["1 с", "2 с", "3 с", "5 с"];
                if let Some(i) = u.choice(&names, opts.iter().position(|&o| o == cur)) {
                    cfg_set("live_secs", json!(opts[i]));
                }
                u.gap(2.0);
                u.text("Плашка живого перевода пропускает клики сквозь себя — играть не мешает.", ui::DIM);
                u.gap(12.0);
                u.section("Горячие клавиши");
                for (i, (_, key, def, what)) in HOTKEYS.iter().enumerate() {
                    if capturing == Some(i) {
                        u.list_row("Нажми сочетание…", "Esc — отмена", ui::GOOD, true);
                        match capture_hotkey() {
                            Some(Some(hk)) => {
                                let dup = HOTKEYS.iter().enumerate().any(|(j, (_, k, d, _))| j != i && cfg_hk(k, *d) == hk);
                                if !dup {
                                    cfg_set_hk(key, hk);
                                    wake(EV_HOTKEYS);
                                }
                                capturing = None;
                            }
                            Some(None) => capturing = None,
                            None => {}
                        }
                    } else if u.list_row(&cfg_hk(key, *def).name(), what, ui::FG, false) {
                        capturing = Some(i);
                    }
                }
                u.gap(2.0);
                u.text("Нажми на строку, чтобы задать своё сочетание.", ui::DIM);
                if u.button("Вернуть Ctrl+Alt+T / Y / L", false) {
                    for (_, key, def, _) in HOTKEYS {
                        cfg_set_hk(key, def);
                    }
                    wake(EV_HOTKEYS);
                }
                u.gap(12.0);
                u.section("Оформление");
                let looks: Vec<&str> = desk::style::STYLES.iter().map(|s| s.label).collect();
                let cur = desk::style::STYLES.iter().position(|s| s.key == desk::style::get().key);
                if let Some(i) = u.choice(&looks, cur) {
                    let key = desk::style::STYLES[i].key;
                    cfg_set("look", json!(key));
                    desk::apply_look(key);
                }
                u.gap(10.0);
                u.section("Запуск");
                let mut v = desk::util::autostart_get();
                if u.check("Запускать вместе с Windows (в трее)", &mut v) {
                    desk::util::autostart_set(v);
                }
                u.gap(12.0);
                u.text("Текст распознаётся на этом компьютере. Для перевода он отправляется в Google Translate.", ui::DIM);
            }
        }
        u.set_tick(if capturing.is_some() { 40 } else if j.busy { 150 } else { 1000 });
        true
    }));
    WIN.store(hwnd as isize, Ordering::Relaxed);
}
