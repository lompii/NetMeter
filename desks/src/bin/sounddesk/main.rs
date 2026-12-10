//! Sound Desk — громкость каждой программы горячими клавишами, не сворачивая игру:
//! Ctrl+Alt+↑/↓ — активное окно (игра), Ctrl+Alt+PageUp/PageDown — Discord (или другая программа),
//! Ctrl+Alt+M — микрофон вкл/выкл, Ctrl+Alt+O — наушники ⇄ колонки. Поверх игры — плашка с уровнем.
#![windows_subsystem = "windows"]

mod audio;

use std::cell::RefCell;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::Instant;

use desk::common::*;
use desk::games::{self, pretty};
use desk::ui::{self, cref};
use desk::util::w;
use serde_json::{json, Value};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const CLASS: &str = "SoundDeskHost";
const HK_FG_UP: i32 = 1;
const HK_FG_DOWN: i32 = 2;
const HK_2_UP: i32 = 3;
const HK_2_DOWN: i32 = 4;
const HK_MIC: i32 = 5;
const HK_OUT: i32 = 6;
const HK_FG_MUTE: i32 = 7;

const HOTKEYS: [(i32, &str, Hk, &str); 7] = [
    (HK_FG_UP, "hk_fg_up", Hk::ctrl_alt(0x26), "активное окно (игра): громче"),
    (HK_FG_DOWN, "hk_fg_down", Hk::ctrl_alt(0x28), "активное окно (игра): тише"),
    (HK_FG_MUTE, "hk_fg_mute", Hk::ctrl_alt(0x4e), "активное окно: без звука / со звуком"),
    (HK_2_UP, "hk_2_up", Hk::ctrl_alt(0x21), "вторая программа: громче"),
    (HK_2_DOWN, "hk_2_down", Hk::ctrl_alt(0x22), "вторая программа: тише"),
    (HK_MIC, "hk_mic", Hk::ctrl_alt(0x4d), "микрофон: выкл / вкл"),
    (HK_OUT, "hk_out", Hk::ctrl_alt(0x4f), "переключить вывод (наушники ⇄ колонки)"),
];

const EV_HOTKEYS: usize = 2;
const ACC: u32 = 0x4fc3f7;

static HOST: AtomicIsize = AtomicIsize::new(0);
static WIN: AtomicIsize = AtomicIsize::new(0);

fn wake(ev: usize) {
    let h = HOST.load(Ordering::Relaxed);
    if h != 0 {
        unsafe { PostMessageW(h as HWND, WM_WAKE, ev, 0) };
    }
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

fn hk(i: usize) -> String {
    cfg_hk(HOTKEYS[i].1, HOTKEYS[i].2).name()
}

fn second() -> String {
    let s = cfg_s("second");
    if s.is_empty() { "discord.exe".into() } else { s }
}

fn step() -> f32 {
    cfg_n("step", 10.0) as f32 / 100.0
}

fn osd(title: &str, value: &str, frac: Option<f64>, col: u32) {
    if cfg_b("osd", true) {
        desk::osd::show(title, value, frac, col);
    }
}

fn pct(v: f32) -> String {
    format!("{:.0} %", v * 100.0)
}

/// Громкость программы: шаг вверх/вниз.
fn nudge(exe: &str, delta: f32) {
    match audio::app_vol(exe) {
        Some((v, _)) => {
            // шаг «по сетке», чтобы 37 % + 10 % = 50 %, а не 47 %
            let st = step();
            let n = if delta > 0.0 { ((v + 0.001) / st).floor() * st + st } else { ((v - 0.001) / st).ceil() * st - st };
            let n = n.clamp(0.0, 1.0);
            audio::set_app(exe, Some(n), Some(false));
            osd(&pretty(exe), &pct(n), Some(n as f64), ACC);
        }
        None => osd(&pretty(exe), "сейчас без звука", None, ui::DIM),
    }
}

fn fg_app() -> Option<String> {
    let (pid, exe) = games::foreground()?;
    audio::app_for_pid(pid).or_else(|| {
        osd(&pretty(&exe), "у этого окна нет звука", None, ui::DIM);
        None
    })
}

fn on_hotkey(id: i32) {
    let st = step();
    match id {
        HK_FG_UP => if let Some(e) = fg_app() { nudge(&e, st) },
        HK_FG_DOWN => if let Some(e) = fg_app() { nudge(&e, -st) },
        HK_FG_MUTE => if let Some(e) = fg_app() {
            let m = !audio::app_vol(&e).map_or(false, |a| a.1);
            audio::set_app(&e, None, Some(m));
            let v = audio::app_vol(&e).map_or(0.0, |a| a.0);
            osd(&pretty(&e), if m { "без звука" } else { "звук включён" }, Some(if m { 0.0 } else { v as f64 }), if m { ui::BAD } else { ACC });
        },
        HK_2_UP => nudge(&second(), st),
        HK_2_DOWN => nudge(&second(), -st),
        HK_MIC => {
            let m = !audio::master(true).map_or(false, |a| a.1);
            audio::set_master_mute(true, m);
            osd("Микрофон", if m { "выключен" } else { "включён" }, None, if m { ui::BAD } else { ui::GOOD });
        }
        HK_OUT => next_output(),
        _ => {}
    }
    redraw();
}

/// Следующее устройство вывода из выбранных (или из всех).
fn next_output() {
    let devs = audio::devices(false);
    let chosen: Vec<String> = cfg_get("out_cycle").as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect();
    let mut list: Vec<&audio::Device> = devs.iter().filter(|d| chosen.contains(&d.id)).collect();
    if list.len() < 2 {
        list = devs.iter().collect();
    }
    if list.len() < 2 {
        osd("Звук", "другого устройства нет", None, ui::DIM);
        return;
    }
    let cur = list.iter().position(|d| d.default).map_or(0, |i| i + 1) % list.len();
    let d = list[cur];
    if audio::set_default(&d.id) {
        osd("Звук через", &d.name, None, ACC);
    } else {
        osd("Звук", "не получилось переключить", None, ui::BAD);
    }
}

fn redraw() {
    let w = WIN.load(Ordering::Relaxed);
    if w != 0 {
        ui::invalidate(w as HWND);
    }
}

fn main() {
    desk::util::set_app("SoundDesk");
    if !single_instance(CLASS) {
        return;
    }
    desk::init_look();
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
    }
    let autostart = std::env::args().any(|a| a == "--autostart");
    let host = host_window(CLASS, Box::new(host_proc));
    HOST.store(host as isize, Ordering::Relaxed);
    tray_add(host, &format!("Sound Desk — {} / {}", hk(0), hk(1)));
    let busy = register_all(host);
    if !busy.is_empty() {
        notify(host, "Sound Desk", &format!("{} заняты другой программой — смени их в «Настройках».", busy.join(", ")));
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
            on_hotkey(wp as i32);
            Some(0)
        }
        WM_TRAY => {
            match lp as u32 {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => open_window(),
                WM_RBUTTONUP => match tray_menu(h, &[(1, "Открыть Sound Desk"), (0, ""),
                                                    (2, &format!("Переключить вывод\t{}", hk(6))),
                                                    (3, &format!("Микрофон вкл / выкл\t{}", hk(5))),
                                                    (0, ""), (9, "Выход")]) {
                    1 => open_window(),
                    2 => next_output(),
                    3 => on_hotkey(HK_MIC),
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
                    notify(h, "Sound Desk", &format!("{} занято другой программой — выбери другое сочетание.", busy.join(", ")));
                }
                tray_tip(h, &format!("Sound Desk — {} / {}", hk(0), hk(1)));
            }
            Some(0)
        }
        _ => None,
    }
}

// ------------------------------------------------------------------ полоса громкости

thread_local! {
    static FONTS: RefCell<Option<(i32, HFONT, HFONT)>> = RefCell::new(None);
}

fn fonts(sc: f64) -> (HFONT, HFONT) {
    FONTS.with(|f| {
        let mut f = f.borrow_mut();
        let key = (sc * 100.0) as i32 + desk::style::GEN.load(Ordering::Relaxed) as i32 * 1000;
        if f.as_ref().map_or(true, |x| x.0 != key) {
            let mk = |pt: f64, bold: bool| unsafe {
                CreateFontW(-((pt * sc * 96.0 / 72.0).round() as i32), 0, 0, 0, desk::style::weight(bold), 0, 0, 0,
                            1, 0, 0, 5, 0, w(desk::style::face(bold)).as_ptr())
            };
            *f = Some((key, mk(10.0, false), mk(10.0, true)));
        }
        let x = f.as_ref().unwrap();
        (x.1, x.2)
    })
}

unsafe fn txt(dc: HDC, x: i32, y: i32, t: &str, font: HFONT, col: u32, right: bool) -> i32 {
    SelectObject(dc, font);
    SetTextColor(dc, cref(desk::theme::fix(col)));
    let wt: Vec<u16> = t.encode_utf16().collect();
    let mut sz = SIZE { cx: 0, cy: 0 };
    GetTextExtentPoint32W(dc, wt.as_ptr(), wt.len() as i32, &mut sz);
    TextOutW(dc, if right { x - sz.cx } else { x }, y, wt.as_ptr(), wt.len() as i32);
    sz.cx
}

unsafe fn rect(dc: HDC, l: i32, t: i32, r: i32, b: i32, col: u32) {
    let br = CreateSolidBrush(cref(desk::theme::fix_fill(col)));
    FillRect(dc, &RECT { left: l, top: t, right: r, bottom: b }, br);
    DeleteObject(br);
}

#[derive(Clone, Copy)]
enum Act {
    Set(f32),
    Mute,
}

/// Строка: имя, полоса (клик — поставить уровень), проценты, кнопка «без звука».
fn vol_row(u: &mut ui::Ui, label: &str, vol: f32, mute: bool, live: bool) -> Option<Act> {
    let sc = ui::scale();
    let s = |v: f64| (v * sc).round() as i32;
    let (x, y) = u.pos();
    let wd = u.form_w() - x - u.pad();
    let h = s(34.0);
    let (norm, bold) = fonts(sc);
    let hit = u.canvas(|dc| unsafe {
        SetBkMode(dc, TRANSPARENT as i32);
        rect(dc, x, y, x + wd, y + h - s(4.0), ui::card());
        let ty = y + (h - s(4.0)) / 2 - s(8.0);
        let name_w = s(170.0);
        txt(dc, x + s(12.0), ty, label, if live { bold } else { norm }, if live { ui::FG } else { ui::DIM }, false);
        let (bx0, bx1) = (x + name_w + s(10.0), x + wd - s(130.0));
        let (by0, by1) = (y + (h - s(4.0)) / 2 - s(3.0), y + (h - s(4.0)) / 2 + s(3.0));
        rect(dc, bx0, by0, bx1, by1, ui::btn());
        let fill = if mute { 0.0 } else { vol.clamp(0.0, 1.0) as f64 };
        rect(dc, bx0, by0, bx0 + ((bx1 - bx0) as f64 * fill) as i32, by1, if mute { ui::DIM } else { desk::style::accent() });
        txt(dc, x + wd - s(62.0), ty, &if mute { "выкл".to_string() } else { pct(vol) }, norm, if mute { ui::BAD } else { ui::FG }, true);
        // кнопка «без звука»
        let (mx0, mx1) = (x + wd - s(52.0), x + wd - s(8.0));
        rect(dc, mx0, y + s(5.0), mx1, y + h - s(9.0), if mute { 0x5a2a2a } else { ui::btn() });
        txt(dc, (mx0 + mx1) / 2 + s(14.0), ty, if mute { "🔇" } else { "🔊" }, norm, ui::FG, true);
        // зоны клика по полосе: 21 шаг (0, 5 … 100 %)
        let mut z: Vec<(RECT, Act)> = (0..=20).map(|i| {
            let cx = bx0 + ((bx1 - bx0) as f64 * i as f64 / 20.0) as i32;
            let half = (bx1 - bx0) / 40 + 1;
            (RECT { left: cx - half, top: y, right: cx + half, bottom: y + h - s(4.0) }, Act::Set(i as f32 / 20.0))
        }).collect();
        z.push((RECT { left: mx0, top: y, right: mx1, bottom: y + h - s(4.0) }, Act::Mute));
        z
    });
    u.add_y(h);
    hit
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
    let mut cache: Option<(Instant, Vec<audio::Device>, Vec<audio::Device>, Vec<audio::AppVol>)> = None;
    let hwnd = ui::open_ex("Sound Desk", 640.0, 1000, false, Box::new(move |u| {
        // устройства и программы — не чаще раза в 0,5 с (клик по полосе обновляет сразу)
        if cache.as_ref().map_or(true, |c| c.0.elapsed().as_millis() >= 500) {
            cache = Some((Instant::now(), audio::devices(false), audio::devices(true), audio::apps()));
        }
        let (_, outs, mics, apps) = cache.clone().unwrap();
        if take_keys() {
            tab = 1;
        }
        let mut dirty = false;
        if let Some(t) = u.tabs(&["Громкость", "Клавиши", "Настройки"], tab) {
            tab = t;
        }
        match tab {
            0 => {
                u.section("Вывод звука");
                let names: Vec<&str> = outs.iter().map(|d| d.name.as_str()).collect();
                if let Some(i) = u.choice(&names, outs.iter().position(|d| d.default)) {
                    audio::set_default(&outs[i].id);
                    dirty = true;
                }
                u.gap(6.0);
                if let Some((v, m)) = audio::master(false) {
                    match vol_row(u, "Общая громкость", v, m, true) {
                        Some(Act::Set(x)) => { audio::set_master(false, x); dirty = true; }
                        Some(Act::Mute) => { audio::set_master_mute(false, !m); dirty = true; }
                        None => {}
                    }
                }
                u.gap(12.0);
                u.section("Программы");
                if apps.is_empty() {
                    u.text("Сейчас ни одна программа не выводит звук.", ui::DIM);
                }
                for a in &apps {
                    let label = pretty(&a.exe);
                    match vol_row(u, &label, a.vol, a.mute, a.active) {
                        Some(Act::Set(x)) => { audio::set_app(&a.exe, Some(x), Some(false)); dirty = true; }
                        Some(Act::Mute) => { audio::set_app(&a.exe, None, Some(!a.mute)); dirty = true; }
                        None => {}
                    }
                }
                u.gap(2.0);
                u.text("Серые — программы, которые сейчас молчат. Клик по полосе — поставить громкость.", ui::DIM);
                u.gap(12.0);
                u.section("Микрофон");
                let names: Vec<&str> = mics.iter().map(|d| d.name.as_str()).collect();
                if mics.is_empty() {
                    u.text("Микрофон не найден.", ui::DIM);
                } else if let Some(i) = u.choice(&names, mics.iter().position(|d| d.default)) {
                    audio::set_default(&mics[i].id);
                    dirty = true;
                }
                u.gap(6.0);
                if let Some((v, m)) = audio::master(true) {
                    match vol_row(u, "Чувствительность", v, m, true) {
                        Some(Act::Set(x)) => { audio::set_master(true, x); dirty = true; }
                        Some(Act::Mute) => { audio::set_master_mute(true, !m); dirty = true; }
                        None => {}
                    }
                }
            }
            1 => {
                u.text("Работают в любой игре: плашка с уровнем появляется поверх неё (в оконном и «без рамки» режиме).", ui::DIM);
                u.gap(8.0);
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
                if u.button("Вернуть сочетания по умолчанию", false) {
                    for (_, key, def, _) in HOTKEYS {
                        cfg_set_hk(key, def);
                    }
                    wake(EV_HOTKEYS);
                }
                u.gap(12.0);
                u.section("Вторая программа");
                u.text(&format!("Сейчас: {}. Выбери из тех, что со звуком:", pretty(&second())), ui::FG);
                let mut opts: Vec<String> = apps.iter().map(|a| a.exe.clone()).collect();
                if !opts.contains(&second()) {
                    opts.insert(0, second());
                }
                let labels: Vec<String> = opts.iter().map(|e| pretty(e)).collect();
                let refs: Vec<&str> = labels.iter().map(|s| s.as_str()).collect();
                if let Some(i) = u.choice(&refs, opts.iter().position(|e| *e == second())) {
                    cfg_set("second", json!(opts[i]));
                }
                u.gap(12.0);
                u.section(&format!("Переключение вывода ({})", hk(6)));
                u.text("Между какими устройствами переключать (если не выбрано — между всеми):", ui::FG);
                let mut chosen: Vec<String> = cfg_get("out_cycle").as_array().into_iter().flatten()
                    .filter_map(|v| v.as_str().map(String::from)).collect();
                let mut changed = false;
                for d in &outs {
                    let mut v = chosen.contains(&d.id);
                    if u.check(&d.name, &mut v) {
                        if v { chosen.push(d.id.clone()) } else { chosen.retain(|x| x != &d.id) }
                        changed = true;
                    }
                }
                if changed {
                    cfg_set("out_cycle", Value::Array(chosen.into_iter().map(Value::String).collect()));
                }
            }
            _ => {
                u.section("Шаг громкости");
                let steps = [5.0, 10.0, 20.0];
                if let Some(i) = u.choice(&["5 %", "10 %", "20 %"], steps.iter().position(|s| *s == cfg_n("step", 10.0))) {
                    cfg_set("step", json!(steps[i]));
                }
                u.gap(10.0);
                let mut v = cfg_b("osd", true);
                if u.check("Показывать плашку с уровнем поверх игры", &mut v) {
                    cfg_set("osd", json!(v));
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
                u.gap(8.0);
                u.text("Sound Desk меняет только громкость в микшере Windows — в игру ничего не встраивается.", ui::DIM);
            }
        }
        if dirty {
            cache = None;
            ui::invalidate(u.hwnd);
        }
        u.set_tick(if capturing.is_some() { 40 } else { 1000 });
        true
    }));
    WIN.store(hwnd as isize, Ordering::Relaxed);
}
