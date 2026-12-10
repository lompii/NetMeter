//! Boost Desk — игровой режим одной кнопкой (Ctrl+Alt+B) или сам при запуске игры:
//! высокая производительность, закрыть лишние программы, освободить память, без уведомлений
//! и фоновой записи Windows. После игры всё возвращается как было.
#![windows_subsystem = "windows"]

mod boost;

use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use desk::common::*;
use desk::games;
use desk::ui;
use serde_json::{json, Value};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const CLASS: &str = "BoostDeskHost";
const HK_TOGGLE: i32 = 1;
const VK_B: u16 = 0x42;
const HOTKEYS: [(i32, &str, Hk, &str); 1] = [(HK_TOGGLE, "hk_toggle", Hk::ctrl_alt(VK_B), "игровой режим: вкл / выкл")];

const EV_DONE: usize = 1;
const EV_HOTKEYS: usize = 2;
const TIMER_AUTO: usize = 5;

static HOST: AtomicIsize = AtomicIsize::new(0);
static WIN: AtomicIsize = AtomicIsize::new(0);
/// игра, во время которой режим выключили вручную — для неё сам не включаем
static SKIP_PID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

#[derive(Clone, Default)]
struct State {
    on: bool,
    busy: bool,
    /// включили сами, когда запустилась игра — выключим, когда она закроется
    auto_pid: Option<u32>,
    game: String,
    report: Vec<String>,
    since: Option<Instant>,
}

static ST: Mutex<Option<State>> = Mutex::new(None);

fn st() -> State {
    ST.lock().unwrap().clone().unwrap_or_default()
}

fn with_st(f: impl FnOnce(&mut State)) {
    let mut g = ST.lock().unwrap();
    f(g.get_or_insert_with(State::default));
}

fn wake(ev: usize) {
    let h = HOST.load(Ordering::Relaxed);
    if h != 0 {
        unsafe { PostMessageW(h as HWND, WM_WAKE, ev, 0) };
    }
}

fn hk_name() -> String {
    cfg_hk(HOTKEYS[0].1, HOTKEYS[0].2).name()
}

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

/// Включить (в фоне: закрытие программ ждёт несколько секунд).
fn turn_on(auto: Option<(u32, String)>) {
    let s = st();
    if s.on || s.busy {
        return;
    }
    with_st(|s| s.busy = true);
    let game = auto.clone().or_else(games::running_game);
    std::thread::spawn(move || {
        let report = boost::enable(game.clone());
        with_st(|s| {
            s.busy = false;
            s.on = true;
            s.auto_pid = auto.as_ref().map(|a| a.0);
            s.game = game.as_ref().map(|g| games::pretty(&g.1)).unwrap_or_default();
            s.report = report;
            s.since = Some(Instant::now());
        });
        cfg_set("was_on", json!(true));
        wake(EV_DONE);
    });
}

fn turn_off() {
    let s = st();
    if !s.on || s.busy {
        return;
    }
    with_st(|s| s.busy = true);
    std::thread::spawn(move || {
        let report = boost::disable();
        with_st(|s| {
            s.busy = false;
            s.on = false;
            s.auto_pid = None;
            s.game.clear();
            s.report = report;
            s.since = None;
        });
        cfg_set("was_on", json!(false));
        wake(EV_DONE);
    });
}

fn toggle() {
    if st().on {
        if let Some(g) = games::running_game() {
            SKIP_PID.store(g.0, Ordering::Relaxed);
        }
        turn_off()
    } else {
        turn_on(None)
    }
}

fn main() {
    desk::util::set_app("BoostDesk");
    if std::env::args().any(|a| a == "--wait") {
        std::thread::sleep(std::time::Duration::from_millis(1500));
    }
    if !single_instance(CLASS) {
        return;
    }
    desk::init_look();
    let autostart = std::env::args().any(|a| a == "--autostart");
    // прошлый раз закрылись посреди игры — вернуть настройки Windows
    if boost::pending_restore() {
        boost::disable();
    }
    let host = host_window(CLASS, Box::new(host_proc));
    HOST.store(host as isize, Ordering::Relaxed);
    tray_add(host, &format!("Boost Desk — {}", hk_name()));
    let busy = register_all(host);
    if !busy.is_empty() {
        notify(host, "Boost Desk", &format!("{} занято другой программой — смени сочетание в «Настройках».", busy.join(", ")));
    }
    unsafe { SetTimer(host, TIMER_AUTO, 3000, None) };
    if !autostart {
        open_window();
    }
    run_loop();
    // выход — всё вернуть
    if st().on {
        boost::disable();
    }
    tray_remove(host);
}

fn redraw() {
    let w = WIN.load(Ordering::Relaxed);
    if w != 0 {
        ui::invalidate(w as HWND);
    }
}

fn host_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    match m {
        WM_HOTKEY => {
            toggle();
            redraw();
            Some(0)
        }
        WM_TIMER if wp == TIMER_AUTO => {
            // авто: игра запустилась — включить; закрылась — выключить
            let s = st();
            if s.busy {
                return Some(0);
            }
            if s.on {
                if let Some(pid) = s.auto_pid {
                    if !games::alive(pid) {
                        turn_off();
                    }
                }
            } else if cfg_b("auto", true) {
                if let Some(g) = games::running_game().filter(|g| g.0 != SKIP_PID.load(Ordering::Relaxed)) {
                    if games::is_known(&g.1) || cfg_b("auto_fullscreen", false) {
                        turn_on(Some(g));
                    }
                }
            }
            redraw();
            Some(0)
        }
        WM_TRAY => {
            match lp as u32 {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => open_window(),
                WM_RBUTTONUP => {
                    let on = st().on;
                    match tray_menu(h, &[(1, "Открыть Boost Desk"), (0, ""),
                                         (2, &format!("{}\t{}", if on { "Выключить игровой режим" } else { "Включить игровой режим" }, hk_name())),
                                         (0, ""), (9, "Выход")]) {
                        1 => open_window(),
                        2 => toggle(),
                        9 => unsafe {
                            let w = WIN.load(Ordering::Relaxed);
                            if w != 0 {
                                DestroyWindow(w as HWND);
                            }
                            PostQuitMessage(0);
                        },
                        _ => {}
                    }
                }
                _ => {}
            }
            Some(0)
        }
        WM_WAKE => {
            if wp == EV_HOTKEYS {
                let busy = register_all(h);
                if !busy.is_empty() {
                    notify(h, "Boost Desk", &format!("{} занято другой программой — выбери другое сочетание.", busy.join(", ")));
                }
                tray_tip(h, &format!("Boost Desk — {}", hk_name()));
            } else if wp == EV_DONE {
                let s = st();
                let (title, col) = if s.on { ("Игровой режим включён", 0x81c784) } else { ("Игровой режим выключен", 0x9a9a9a) };
                let sub = s.report.iter().find(|r| r.starts_with("Освобождено")).cloned()
                    .unwrap_or_else(|| if s.on { s.game.clone() } else { "всё как было".into() });
                desk::osd::show(title, &sub, None, col);
                tray_tip(h, &format!("Boost Desk — {}", if s.on { "игровой режим включён" } else { "выключен" }));
                redraw();
            }
            Some(0)
        }
        _ => None,
    }
}

fn fmt_dur(secs: u64) -> String {
    if secs >= 3600 { format!("{} ч {:02} мин", secs / 3600, secs / 60 % 60) } else { format!("{} мин", secs / 60) }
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
    let mut tab = 0usize;
    let mut capturing: Option<usize> = None;
    let mut cands: Vec<String> = Vec::new();
    let mut cands_at: Option<Instant> = None;
    let hwnd = ui::open_ex("Boost Desk", 600.0, 1000, false, Box::new(move |u| {
        if take_keys() {
            tab = 2;
        }
        let s = st();
        // большая плашка состояния
        let (title, col) = if s.busy {
            (if s.on { "Возвращаю как было…" } else { "Включаю игровой режим…" }, ui::DIM)
        } else if s.on {
            ("Игровой режим включён", ui::GOOD)
        } else {
            ("Игровой режим выключен", ui::FG)
        };
        u.text_f(title, col, ui::Font::Big);
        u.gap(2.0);
        let sub = if s.on {
            let since = s.since.map(|t| fmt_dur(t.elapsed().as_secs())).unwrap_or_default();
            match (&s.game, s.auto_pid) {
                (g, Some(_)) if !g.is_empty() => format!("{g} · включился сам · {since}"),
                (g, _) if !g.is_empty() => format!("{g} · {since}"),
                _ => since,
            }
        } else if cfg_b("auto", true) {
            "Включится сам, когда запустишь игру, и выключится, когда закроешь.".into()
        } else {
            format!("Включи кнопкой или сочетанием {}.", hk_name())
        };
        u.text(&sub, ui::DIM);
        u.gap(10.0);
        u.row(|u| {
            let label = if s.on { format!("Выключить   {}", hk_name()) } else { format!("Включить игровой режим   {}", hk_name()) };
            if u.button(&label, !s.on) && !s.busy {
                toggle();
            }
        });
        if !s.report.is_empty() {
            u.gap(10.0);
            for r in &s.report {
                let bad = r.contains("не удалось") || r.contains("нужны права");
                u.text(&format!("•  {r}"), if bad { ui::BAD } else { ui::FG });
            }
        }
        if !desk::util::is_admin() {
            u.gap(8.0);
            u.text("Без прав администратора не всё доступно: сброс кэша памяти и пауза обновлений.", ui::DIM);
            if u.link("Перезапустить от имени администратора") && desk::util::relaunch_as_admin() {
                unsafe { PostQuitMessage(0) };
            }
        }
        u.gap(12.0);
        if let Some(t) = u.tabs(&["Что делать", "Программы", "Настройки"], tab) {
            tab = t;
        }
        match tab {
            0 => {
                for (key, name, hint, def) in boost::STEPS {
                    let mut v = cfg_b(key, def);
                    if u.check(name, &mut v) {
                        cfg_set(key, json!(v));
                    }
                    u.text(&format!("      {hint}"), ui::DIM);
                    u.gap(4.0);
                }
                u.gap(4.0);
                u.text("Изменения действуют, пока игровой режим включён. Выключишь — всё вернётся.", ui::DIM);
            }
            1 => {
                if cands_at.map_or(true, |t| t.elapsed().as_secs() >= 5) {
                    cands = boost::candidates();
                    cands_at = Some(Instant::now());
                }
                let mut list: Vec<String> = cfg_get("close_list").as_array().into_iter().flatten()
                    .filter_map(|v| v.as_str().map(String::from)).collect();
                u.text("Отметь, что закрывать на время игры (браузер, лаунчеры, торрент, облака…).", ui::DIM);
                u.gap(6.0);
                let mut all: Vec<String> = cands.clone();
                for l in &list {
                    if !all.contains(l) {
                        all.push(l.clone());
                    }
                }
                all.sort_by_key(|e| desk::games::pretty(e).to_lowercase());
                if all.is_empty() {
                    u.text("Сейчас не открыто ни одной программы, которую можно закрыть.", ui::DIM);
                }
                let mut changed = false;
                for e in &all {
                    let mut v = list.contains(e);
                    let running = cands.contains(e);
                    let label = if running { desk::games::pretty(e) } else { format!("{}  (сейчас не запущена)", desk::games::pretty(e)) };
                    if u.check(&label, &mut v) {
                        if v { list.push(e.clone()) } else { list.retain(|x| x != e) }
                        changed = true;
                    }
                }
                if changed {
                    cfg_set("close_list", Value::Array(list.into_iter().map(Value::String).collect()));
                }
                u.gap(8.0);
                let mut v = cfg_b("reopen", true);
                if u.check("После игры запускать их снова (свёрнутыми)", &mut v) {
                    cfg_set("reopen", json!(v));
                }
                u.gap(4.0);
                u.text("Программы сначала закрываются как крестиком (успевают сохраниться), и только если не закрылись за 4 секунды — принудительно.", ui::DIM);
            }
            _ => {
                u.section("Когда включать");
                let mut v = cfg_b("auto", true);
                if u.check("Сам, когда запускаю игру (и выключать, когда закрываю)", &mut v) {
                    cfg_set("auto", json!(v));
                }
                if cfg_b("auto", true) {
                    let mut v = cfg_b("auto_fullscreen", false);
                    if u.check("Считать игрой любую программу на весь экран (кроме браузеров и плееров)", &mut v) {
                        cfg_set("auto_fullscreen", json!(v));
                    }
                    u.text("Без этого — только известные игры: CS2, Dota 2, GTA 5 и RAGE MP, Valorant, Apex, Fortnite, PUBG, Rust и другие.", ui::DIM);
                }
                u.gap(12.0);
                u.section("Горячая клавиша");
                for (i, (_, key, def, what)) in HOTKEYS.iter().enumerate() {
                    if capturing == Some(i) {
                        u.list_row("Нажми сочетание…", "Esc — отмена", ui::GOOD, true);
                        match capture_hotkey() {
                            Some(Some(hk)) => {
                                cfg_set_hk(key, hk);
                                wake(EV_HOTKEYS);
                                capturing = None;
                            }
                            Some(None) => capturing = None,
                            None => {}
                        }
                    } else if u.list_row(&cfg_hk(key, *def).name(), what, ui::FG, false) {
                        capturing = Some(i);
                    }
                }
                u.text("Нажми на строку, чтобы задать своё сочетание.", ui::DIM);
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
                u.gap(8.0);
                u.text("Boost Desk не трогает файлы и память игр — только настройки Windows и другие программы.", ui::DIM);
            }
        }
        u.set_tick(if capturing.is_some() { 40 } else if s.busy { 200 } else { 1000 });
        true
    }));
    WIN.store(hwnd as isize, Ordering::Relaxed);
}
