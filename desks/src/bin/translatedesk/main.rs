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
    id: usize,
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
    id: 0, busy: false, stage: String::new(), src: String::new(), dst: String::new(), from: String::new(), error: String::new(), fresh: false,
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

fn publish_state(h: HWND) {
    let title = format!("TranslateDesk:{}:{}", live::on() as u8, target());
    unsafe { SetWindowTextW(h, desk::util::w(&title).as_ptr()); }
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
    publish_state(host);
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
        NET_ACTION => {
            match wp {
                1 => select_area(),
                2 => from_clipboard(),
                3 => toggle_live(),
                _ => {}
            }
            Some(0)
        }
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
                publish_state(h);
                if live::on() {
                    if let Some((r, t)) = live::OUT.lock().unwrap().take() {
                        if t.is_empty() {
                            if popup::is_live() { popup::close(); }
                        } else { popup::show(r, &t, true); }
                    }
                } else if popup::is_live() {
                    popup::close();
                }
            } else if wp == EV_SELECT {
                select_area();
            } else if wp == EV_DONE {
                let j = JOB.lock().unwrap().clone();
                if j.busy || j.id != lp as usize { return Some(0); }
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
        None => start_job("Проверяю текст…", None, || Err("В буфере обмена нет текста.".into()))
    }
}

/// Получить текст (OCR или буфер) и перевести — в фоне.
fn start_job(stage: &str, at: Option<RECT>, get: impl FnOnce() -> Result<String, String> + Send + 'static) {
    let to = target();
    let source = translate::source();
    let chat = translate::chat();
    let id = {
        let mut j = JOB.lock().unwrap();
        j.id += 1;
        j.busy = true;
        j.stage = stage.into();
        j.error.clear();
        j.at = at;
        j.id
    };
    std::thread::spawn(move || {
        // Если пользователь быстро меняет язык, в очереди остаётся только последний запрос.
        static WORKER: Mutex<()> = Mutex::new(());
        let _turn = WORKER.lock().unwrap();
        if JOB.lock().unwrap().id != id { return; }
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        let r = get().and_then(|src| {
            let mut j = JOB.lock().unwrap();
            if j.id != id { return Err(String::new()); }
            j.stage = "Перевожу…".into();
            drop(j);
            translate::translate_smart(&src, &source, &to, chat).map(|(dst, from)| (src, dst, from))
        });
        let mut j = JOB.lock().unwrap();
        if j.id != id { return; }
        j.busy = false;
        match r {
            Ok((src, dst, from)) => {
                if cfg_b("auto_copy", true) {
                    desk::util::copy_text(&dst);
                }
                if cfg_b("keep_history", true) { push_history(&src, &dst, &to); }
                j.src = src;
                j.dst = dst;
                j.from = from;
                j.fresh = true;
            }
            Err(e) => j.error = e,
        }
        drop(j);
        let h = HOST.load(Ordering::Relaxed);
        if h != 0 { unsafe { PostMessageW(h as HWND, WM_WAKE, EV_DONE, id as isize); } }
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

fn push_history(src: &str, dst: &str, to: &str) {
    let mut h: Vec<Value> = cfg_get("history").as_array().cloned().unwrap_or_default();
    h.retain(|e| e["src"].as_str() != Some(src) || e["to"].as_str() != Some(to));
    h.insert(0, json!({ "src": src, "dst": dst, "to": to }));
    h.truncate(50);
    cfg_set("history", Value::Array(h));
}

fn history_matches(e: &Value, term: &str) -> bool {
    term.is_empty() || ["src","dst"].iter().any(|k| e[*k].as_str().unwrap_or("").to_lowercase().contains(term))
}

fn replace_text(src: &str, dst: &str) {
    let mut j = JOB.lock().unwrap();
    *j = Job { id: j.id + 1, src: src.into(), dst: dst.into(), fresh: true, ..Job::default() };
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
    let mut query = String::new();
    let mut history_page = 0usize;
    let mut settings_page = 0;
    let mut copied = None::<std::time::Instant>;
    let mut capturing: Option<usize> = None;
    let hwnd = ui::open_ex("Translate Desk", 784.0, 1000, false, Box::new(move |u| {
        if take_keys() { tab = 2; settings_page = 1; }
        tab = u.studio(false, &["Перевод", "История", "Настройки"], tab);
        u.set_min_h(u.s(510.));
        let j = {
            let mut job = JOB.lock().unwrap();
            let snap = job.clone();
            job.fresh = false;
            snap
        };
        if first || j.fresh {
            u.set_edit(201, &j.src);
            u.set_edit(202, &j.dst);
            first = false;
        }
        match tab {
            0 => {
                let live = live::on();
                let keys = [hk_name(0), hk_name(1), hk_name(2)];
                match u.actions([(0,"Область экрана",&keys[0],false), (1,"Из буфера",&keys[1],false),
                    (2,if live {"Остановить"} else {"Живой перевод"},&keys[2],live)]) {
                    Some(0) => wake(EV_SELECT),
                    Some(1) => from_clipboard(),
                    Some(2) => wake(EV_LIVE_TOGGLE),
                    _ => {}
                }
                let chat = translate::chat();
                let mut rerun = false;
                u.row(|u| {
                    if let Some(i) = u.choice(&["Игровой чат", "Обычный текст"], Some((!chat) as usize)) {
                        if chat != (i==0) {
                            cfg_set("chat_mode", json!(i==0));
                            rerun = true;
                        }
                    }
                    u.text_right(if chat {"Сохраняем ники, время, ID и теги"} else {"Перевод целыми абзацами"}, ui::DIM);
                });
                u.gap(12.);
                let (x,y) = u.pos();
                let w = u.width;
                let gap = u.s(12.);
                let half = (w-gap)/2;
                let mut sources = vec![("auto","Автоопределение")];
                sources.extend(translate::TARGETS);
                let original = if j.from.is_empty() { "Оригинал".into() } else { format!("Оригинал  ·  {}",j.from.to_uppercase()) };
                u.set_area(x,y,half);
                let (src,from) = u.language_panel(&original,&translate::source(),&sources,201,&j.src,false);
                u.set_area(x+half+gap,y,w-half-gap);
                let (dst,to) = u.language_panel("Перевод",&target(),&translate::TARGETS,202,&j.dst,true);
                u.set_area(x,u.pos().1,w);
                if let Some(code) = from { cfg_set("from_lang",json!(code)); rerun=true; }
                if let Some(code) = to {
                    cfg_set("to",json!(code));
                    publish_state(HOST.load(Ordering::Relaxed) as HWND);
                    rerun=true;
                }
                if rerun && !src.trim().is_empty() { translate_text(src.clone()); }
                u.gap(13.);
                u.row(|u| {
                    if u.button("Перевести", true) && !src.trim().is_empty() { translate_text(src.clone()); }
                    for (label,value) in [("Копировать перевод",&dst),("Копировать текст",&src)] {
                        if u.button(label, false) && !value.is_empty() {
                            desk::util::copy_text(value);
                            copied = Some(std::time::Instant::now());
                        }
                    }
                    if u.button("Очистить", false) { replace_text("", ""); }
                    u.text_right(&format!("{} символов",src.chars().count()),ui::DIM);
                });
                u.gap(14.);
                if j.busy { u.text(&j.stage, ui::DIM); }
                else if !j.error.is_empty() { u.text(&j.error, ui::BAD); }
                else if copied.is_some_and(|t| t.elapsed().as_secs()<2) { u.text("Скопировано",ui::GOOD); }
                else if live { u.text("Живой перевод включён. Переместить плашку можно правой кнопкой мыши с зажатым Ctrl.", ui::GOOD); }
                else { u.text("Текст распознаётся на компьютере. Для перевода текст отправляется в Google.", ui::DIM); }
            }
            1 => {
                let mut keep = cfg_b("keep_history", true);
                if u.check("Сохранять последние 50 переводов на этом компьютере", &mut keep) {
                    cfg_set("keep_history", json!(keep));
                }
                let h = cfg_get("history");
                let all = h.as_array().map(Vec::as_slice).unwrap_or(&[]);
                if all.is_empty() {
                    u.text(if keep { "История пока пуста." } else { "Новые переводы не сохраняются." }, ui::DIM);
                } else {
                    u.gap(5.);
                    u.text("Поиск по оригиналу или переводу", ui::DIM);
                    let term = u.edit(203, "", 0.).trim().to_lowercase();
                    if term != query { query = term; history_page = 0; }
                    let matches: Vec<_> = all.iter().filter(|e| history_matches(e, &query)).collect();
                    let pages = matches.len().div_ceil(6).max(1);
                    history_page = history_page.min(pages - 1);
                    u.gap(6.);
                    if matches.is_empty() { u.text("Совпадений нет.", ui::DIM); }
                    for e in matches.iter().skip(history_page*6).take(6) {
                        let (s,d) = (e["src"].as_str().unwrap_or(""), e["dst"].as_str().unwrap_or(""));
                        let lang = e["to"].as_str().unwrap_or("").to_uppercase();
                        let label = if lang.is_empty() { one_line(d,40) } else { format!("{lang}  ·  {}",one_line(d,36)) };
                        if u.list_row(&label, &one_line(s,23), ui::FG, false) {
                            replace_text(s,d);
                            tab = 0;
                        }
                    }
                    u.gap(8.);
                    u.row(|u| {
                        if history_page > 0 && u.button("Назад", false) { history_page -= 1; }
                        if history_page+1 < pages && u.button("Дальше", false) { history_page += 1; }
                        if u.button("Очистить историю", false)
                            && ui::msg(u.hwnd, "Удалить всю историю переводов?", MB_YESNO | MB_ICONQUESTION) == IDYES {
                            cfg_set("history", json!([]));
                            u.set_edit(203, "");
                        }
                    });
                    u.text(&format!("Найдено {}  ·  Страница {} из {pages}", matches.len(), history_page+1), ui::DIM);
                }
            }
            _ => {
                if let Some(i)=u.choice(&["Экран и перевод", "Горячие клавиши и вид"],Some(settings_page)) {settings_page=i;}
                u.gap(12.);
                if settings_page==0 {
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
                } else {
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
        }
        u.set_tick(if capturing.is_some() { 40 } else if j.busy { 150 } else { 1000 });
        true
    }));
    WIN.store(hwnd as isize, Ordering::Relaxed);
}
