//! NetMeter 2 (Rust) — виджет на панели задач Windows: скорость сети, пинг, трафик за день/месяц.
//! Шаг 1: виджет, меню, пинг до CS2 / своих адресов, подсчёт трафика, автозапуск.

#![windows_subsystem = "windows"]
#![allow(dead_code)]

mod net;
mod ping;
mod stats;
mod ui;
mod overlay;
mod game;
mod theme;
mod menu;
mod autogame;
mod cs2log;
mod i18n;
mod apps;
mod update;
mod transfer;
mod style;
mod mainwin;
mod zapret;
mod extras;
mod hw;
mod lan;
mod speedwin;
mod oui;
mod settings;
mod banner;
mod store;
mod util;

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde_json::{json, Value};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
use windows_sys::Win32::System::LibraryLoader::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use ping::{Shared, Status, CS2_REGIONS};
use store::{Config, Usage};
use util::*;

// ---------------------------------------------------------------- цвета

#[derive(Clone, Copy, PartialEq)]
struct Rgb(u8, u8, u8);

const C_GOOD: Rgb = Rgb(0x81, 0xc7, 0x84);
const C_MID: Rgb = Rgb(0xff, 0xf1, 0x76);
const C_BAD: Rgb = Rgb(0xe5, 0x73, 0x73);
const C_LOSS: Rgb = Rgb(0xff, 0x8a, 0x65);
const C_WARN: Rgb = Rgb(0xff, 0xb7, 0x4d);

struct Palette {
    fg: Rgb,
    dim: Rgb,
    down: Rgb,
    up: Rgb,
}

fn palette(light: bool) -> Palette {
    if light {
        Palette { fg: Rgb(0x11, 0x11, 0x11), dim: Rgb(0x55, 0x55, 0x55), down: Rgb(0x02, 0x77, 0xbd), up: Rgb(0xe6, 0x51, 0x00) }
    } else {
        Palette { fg: Rgb(0xff, 0xff, 0xff), dim: Rgb(0xbd, 0xbd, 0xbd), down: Rgb(0x4f, 0xc3, 0xf7), up: Rgb(0xff, 0xb7, 0x4d) }
    }
}

fn ping_color(ms: f64) -> Rgb {
    if ms < 60.0 { C_GOOD } else if ms < 120.0 { C_MID } else { C_BAD }
}

// ---------------------------------------------------------------- id пунктов меню

const ID_STATS: usize = 1;
const ID_SPEEDTEST: usize = 2;
const ID_FINDGAME: usize = 3;
const ID_CALIBRATE: usize = 303;
const ID_CLEAR_OFFS: usize = 304;
const ID_ADD_CUSTOM: usize = 305;
const ID_CLEAR_CUSTOM: usize = 306;
const ID_ADMIN: usize = 333;
const ID_LIMIT: usize = 340; // + индекс в LIMITS
const ID_LIMIT_CUSTOM: usize = 349;
const ID_T_DNS: usize = 350;
const ID_T_IP: usize = 351;
const ID_T_NETSET: usize = 352;
const ID_T_NCPA: usize = 353;
const ID_T_DATA: usize = 354;
const ID_OV_ON: usize = 400;
const ID_AUTO: usize = 480;
const ID_SETTINGS: usize = 481;
const ID_SETTINGS_OV: usize = 483;
const ID_SETTINGS_LOOK: usize = 484;
const ID_SETTINGS_PING: usize = 485;
const ID_WIDGET_PING: usize = 482;
const ID_THEME: usize = 460; // + индекс в THEMES
const ID_THEME_DATE: usize = 470;
const ID_SHORTCUT: usize = 471;
const ID_OV_FPS: usize = 401;
const ID_OV_POS: usize = 410; // + индекс в OV_POS
const ID_OV_MOVE: usize = 416;
const ID_OV_SCALE: usize = 420; // + индекс в OV_SCALES
const ID_OV_KEYS: usize = 430;
const ID_OV_RTSS: usize = 431;
const ID_OV_MODE: usize = 440; // + 0 только FPS, 1 только пинг, 2 оба
const ID_APPS: usize = 490;
const ID_UPDATE: usize = 491;
const ID_LAN: usize = 492;
const ID_ROLLBACK: usize = 493;

const OV_POS: [(&str, &str); 5] = [("tl", "Слева сверху"), ("tc", "По центру сверху"), ("tr", "Справа сверху"),
                                   ("bl", "Слева снизу"), ("br", "Справа снизу")];
const OV_SCALES: [f64; 6] = [0.75, 1.0, 1.25, 1.5, 1.75, 2.0];
const LIMITS: [f64; 9] = [0.0, 10.0, 25.0, 50.0, 100.0, 200.0, 300.0, 500.0, 1000.0];
const WM_APP_FORM: u32 = WM_APP + 1;
const ID_REGION: usize = 100; // + индекс в CS2_REGIONS
const ID_CUSTOM: usize = 200; // + индекс своего адреса
const ID_GOOGLE: usize = 300;
const ID_CLOUDFLARE: usize = 301;
const ID_SDR_REFRESH: usize = 302;
const ID_SUM_DAY: usize = 310;
const ID_SUM_MONTH: usize = 311;
const ID_BITS: usize = 320;
const ID_FULLSCREEN: usize = 330;
const ID_AUTOSTART: usize = 331;
const ID_RESET_POS: usize = 332;
const ID_EXIT: usize = 399;

const TIMER_TICK: usize = 1;
const TIMER_GUARD: usize = 2;
const TIMER_OVERLAY: usize = 3;
const TIMER_HOTKEY: usize = 4;

// ---------------------------------------------------------------- состояние

struct Drag {
    start: i32,
    off0: i32,
    moved: bool,
}

struct App {
    /// невидимое главное окно: таймеры, меню, сообщения
    hwnd: HWND,
    /// сам виджет — дочернее окно панели задач (или запасное отдельное окно)
    widget: HWND,
    embedded: bool,
    embed_failed: std::cell::Cell<bool>,
    tray: HWND,
    cfg: Config,
    usage: Usage,
    ping: Shared,
    last: HashMap<u64, (u64, u64)>,
    last_t: Instant,
    down: f64,
    up: f64,
    tick_n: u64,
    hidden: bool,
    light: bool,
    scale: f64,
    font: HFONT,
    font_b: HFONT,
    font_sym: HFONT,
    sym_w: i32,
    /// ширина колонки zapret справа (0 — не показываем)
    zw: i32,
    /// Replay Desk: (буфер идёт, пишется видео) и ширина метки REC справа
    rec: (bool, bool),
    rw: i32,
    theme: &'static theme::Theme,
    w: i32,
    h: i32,
    col_icon: i32,
    col_val: i32,
    line_h: i32,
    cur_off: i32,
    edge: &'static str,
    pos: (i32, i32),
    tray_rect: Option<RECT>,
    screen: (i32, i32),
    drag: Option<Drag>,
    stats: Option<stats::StatsWin>,
    spd_hist: VecDeque<(f64, f64)>,
    speed: net::SpeedShared,
    ext_ip: Arc<Mutex<Option<String>>>,
    /// zapret: (ядро работает, Zapret Desk открыт), когда проверяли
    zapret: (bool, bool),
    zapret_t: Option<Instant>,
    ext_ip_t: Option<Instant>,
    zapret_was: bool,
    netinfo: stats::NetInfo,
    ov: overlay::Overlay,
    auto: autogame::Auto,
    /// копии виджета на панелях задач других мониторов: (панель, окно)
    mirrors: Vec<(HWND, HWND)>,
    apps: apps::Apps,
    upd: update::Upd,
    lan: lan::Lan,
}

thread_local! {
    static APP: RefCell<Option<App>> = RefCell::new(None);
}

fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    // try_borrow: пока открыто меню (модальный цикл), таймеры приходят повторно — их просто пропускаем
    APP.with(|a| a.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

impl App {
    fn s(&self, v: f64) -> i32 {
        (v * self.scale).round() as i32
    }

    // ---------- шрифты и размеры ----------

    fn make_fonts(&mut self) {
        unsafe {
            for f in [self.font, self.font_b, self.font_sym] {
                if !f.is_null() {
                    DeleteObject(f);
                }
            }
            // скин «Крупный» — шрифт больше; свой шрифт — из настроек
            let skin = self.skin();
            // HUD — крупнее, как на макете
            let pt = if skin == "big" || (style::get().key == "hud" && skin.is_empty()) { 10.5 } else { 9.0 };
            let px = -((pt * self.scale * 96.0 / 72.0).round() as i32);
            let px_sym = -((15.0 * self.scale * 96.0 / 72.0).round() as i32);
            let face = self.cfg.s("widget_font");
            let (f_norm, f_bold, wb) = if face.is_empty() {
                // шрифт виджета — от интерфейса: неон и терминал — моноширинный, HUD — Bahnschrift
                match style::get().key {
                    "neon" => ("Consolas".to_string(), "Consolas".to_string(), 400),
                    "terminal" => ("Consolas".to_string(), "Consolas".to_string(), 700),
                    "hud" => ("Bahnschrift".to_string(), "Bahnschrift SemiBold".to_string(), 700),
                    _ => ("Segoe UI".to_string(), "Segoe UI Semibold".to_string(), 600),
                }
            } else {
                (face.clone(), face, 700)
            };
            let minimal = skin == "minimal";
            self.font_sym = CreateFontW(px_sym, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 4, 0, w("Segoe UI Symbol").as_ptr());
            self.font = CreateFontW(px, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 4, 0, w(&f_norm).as_ptr());
            self.font_b = CreateFontW(px, 0, 0, 0, if minimal { 400 } else { wb }, 0, 0, 0, 1, 0, 0, 4, 0, w(&f_bold).as_ptr());
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            SelectObject(dc, self.font_b);
            let mut tm: TEXTMETRICW = std::mem::zeroed();
            GetTextMetricsW(dc, &mut tm);
            self.line_h = tm.tmHeight;
            self.col_icon = ["↓", "↑", "●", "Σ"].iter().map(|t| text_w(dc, t)).max().unwrap_or(10);
            self.col_val = ["999.9 Кбит/с", "999 Мбит/с", "нет ответа", "999.9 ГБ", "999.9 КБ/с"]
                .iter().map(|t| {
                    let t = i18n::tr(t);
                    // HUD пишет единицы заглавными — они шире
                    if style::get().key == "hud" { text_w(dc, &t.to_uppercase()) } else { text_w(dc, &t) }
                }).max().unwrap_or(60);
            self.sym_w = 0;
            if self.hud_bar() {
                self.sym_w = self.s(6.0); // место под полоску HUD слева
            }
            if self.theme.festive() {
                SelectObject(dc, self.font_sym);
                self.sym_w = text_w(dc, self.theme.sym) + self.s(5.0);
            }
            // колонка zapret: плашка «zapret» и точки Discord / YouTube (или одна плашка Z)
            self.zw = 0;
            if self.zapret_shown() {
                SelectObject(dc, self.font_b);
                let pill = |t: &str| text_w(dc, t) + self.s(12.0);
                self.zw = if self.cfg.f("zapret_mode").unwrap_or(0.0) as usize == 1 {
                    pill("Z") + self.s(4.0)
                } else {
                    let dots = self.s(7.0) * 2 + self.s(3.0) * 2 + text_w(dc, "DS") + text_w(dc, "YT") + self.s(8.0);
                    pill("zapret").max(dots)
                } + self.s(10.0); // отступ от трафика
            }
            // метка REC (Replay Desk) — узкая колонка у самого правого края
            self.rw = if self.rec_shown() { self.s(16.0) } else { 0 };
            DeleteDC(dc);
            let pad = self.s(6.0);
            self.w = pad * 2 + self.sym_w + (self.col_icon + self.s(3.0) + self.col_val) * 2 + self.s(6.0) + self.zw + self.rw;
            self.h = self.line_h * 2 + self.s(2.0);
        }
    }

    // ---------- положение на панели задач ----------

    fn place(&mut self) {
        unsafe {
            let sw = GetSystemMetrics(SM_CXSCREEN);
            let sh = GetSystemMetrics(SM_CYSCREEN);
            self.screen = (sw, sh);
            let mut tr: Option<RECT> = None;
            if !self.tray.is_null() && IsWindow(self.tray) != 0 {
                let mut r: RECT = std::mem::zeroed();
                GetWindowRect(self.tray, &mut r);
                tr = Some(r);
            }
            self.tray_rect = tr;

            if self.embedded {
                // виджет внутри панели задач: координаты — относительно самой панели,
                // поэтому он двигается вместе с ней и не «слетает» после игр
                let r = tr.unwrap_or(RECT { left: 0, top: 0, right: sw, bottom: self.s(48.0) });
                let mut c: RECT = std::mem::zeroed();
                GetClientRect(self.tray, &mut c);
                let (cw, ch) = (c.right.max(r.right - r.left), c.bottom.max(r.bottom - r.top));
                let horizontal = cw >= ch;
                let mut off = self.cfg.f("offset_right").map(|v| v as i32).unwrap_or(self.s(330.0));
                let (cx, cy);
                if horizontal {
                    off = off.clamp(0, (cw - self.w).max(0));
                    cx = cw - off - self.w;
                    cy = ((ch - self.h) / 2).max(0);
                    self.edge = if r.top <= 0 && r.bottom < sh / 2 { "top" } else { "bottom" };
                } else {
                    off = off.clamp(0, (ch - self.h - self.s(8.0)).max(0));
                    cx = ((cw - self.w) / 2).max(0);
                    cy = ch - self.h - self.s(8.0) - off;
                    self.edge = if r.left <= 0 && r.right < sw / 2 { "left" } else { "right" };
                }
                self.cur_off = off;
                self.pos = (r.left + cx, r.top + cy);
                let show = if self.hidden { 0 } else { SWP_SHOWWINDOW };
                SetWindowPos(self.widget, HWND_TOP, cx, cy, self.w, self.h, SWP_NOACTIVATE | show);
                self.place_mirrors();
                self.render();
                return;
            }

            // запасной вариант: отдельное окно поверх панели
            let mut edge = "bottom";
            let mut rect = None;
            if let Some(r) = tr {
                let (tw, th) = (r.right - r.left, r.bottom - r.top);
                let ok;
                if tw >= th {
                    edge = if r.top <= 0 && r.bottom < sh / 2 { "top" } else { "bottom" };
                    ok = th > 0 && th < sh / 4 && (r.bottom == sh || r.top <= 0);
                } else {
                    edge = if r.left <= 0 && r.right < sw / 2 { "left" } else { "right" };
                    ok = tw > 0 && tw < sw / 3 && (r.left <= 0 || r.right == sw);
                }
                if ok {
                    rect = Some(r);
                } else {
                    edge = "bottom";
                }
            }
            let r = rect.unwrap_or(RECT { left: 0, top: sh - self.s(48.0), right: sw, bottom: sh });
            let mut off = self.cfg.f("offset_right").map(|v| v as i32).unwrap_or(self.s(330.0));
            let (x, y);
            if edge == "bottom" || edge == "top" {
                off = off.clamp(0, (r.right - r.left - self.w).max(0));
                x = r.right - off - self.w;
                y = r.top + ((r.bottom - r.top - self.h) / 2).max(0);
            } else {
                off = off.clamp(0, (r.bottom - r.top - self.h - self.s(8.0)).max(0));
                x = if edge == "left" { r.right + self.s(4.0) } else { r.left - self.w - self.s(4.0) };
                y = r.bottom - self.h - self.s(8.0) - off;
            }
            self.cur_off = off;
            self.edge = edge;
            self.pos = (x, y);
            self.render();
        }
    }

    /// Создать окно виджета: дочернее окно панели задач (как у TrafficMonitor).
    /// Не получилось — отдельное окно поверх панели, как раньше.
    fn create_widget(&mut self) {
        unsafe {
            if !self.widget.is_null() && IsWindow(self.widget) != 0 {
                DestroyWindow(self.widget);
            }
            self.widget = std::ptr::null_mut();
            self.tray = FindWindowW(w("Shell_TrayWnd").as_ptr(), std::ptr::null());
            let inst = GetModuleHandleW(std::ptr::null());
            let class = w("NetMeterWidget");
            if !self.tray.is_null() && !self.cfg.b("no_embed") && !self.embed_failed.get() {
                let h = CreateWindowExW(WS_EX_LAYERED | WS_EX_NOACTIVATE, class.as_ptr(), w("NetMeter").as_ptr(),
                                        WS_CHILD | WS_CLIPSIBLINGS, 0, 0, self.w, self.h, self.tray,
                                        std::ptr::null_mut(), inst, std::ptr::null());
                if !h.is_null() {
                    self.widget = h;
                    self.embedded = true;
                    return;
                }
                log(&format!("встроить в панель задач не удалось: {}", GetLastError()));
            }
            let h = CreateWindowExW(WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                                    class.as_ptr(), w("NetMeter").as_ptr(), WS_POPUP, 0, 0, 10, 10,
                                    std::ptr::null_mut(), std::ptr::null_mut(), inst, std::ptr::null());
            if !self.tray.is_null() {
                // панель задач — «владелец» виджета: владеемое окно всегда выше владельца
                SetWindowLongPtrW(h, GWLP_HWNDPARENT, self.tray as isize);
            }
            self.widget = h;
            self.embedded = false;
            if !self.hidden {
                ShowWindow(h, SW_SHOWNOACTIVATE);
            }
        }
    }

    // ---------- второй монитор ----------

    fn multi_monitor(&self) -> bool {
        self.cfg.v.get("multi_monitor").and_then(|v| v.as_bool()).unwrap_or(true)
    }

    /// Раз в секунду (каждый 4-й вызов сторожа).
    fn tick_guard(&self) -> bool {
        thread_local!(static N: std::cell::Cell<u32> = std::cell::Cell::new(0));
        N.with(|n| {
            n.set(n.get().wrapping_add(1));
            n.get() % 4 == 1
        })
    }

    /// Панели задач на других мониторах есть — на каждой своя копия виджета (как на главной).
    fn sync_mirrors(&mut self) {
        unsafe {
            let mut want: Vec<HWND> = Vec::new();
            if self.embedded && self.multi_monitor() {
                let class = w("Shell_SecondaryTrayWnd");
                let mut h: HWND = std::ptr::null_mut();
                loop {
                    h = FindWindowExW(std::ptr::null_mut(), h, class.as_ptr(), std::ptr::null());
                    if h.is_null() || want.len() >= 8 {
                        break;
                    }
                    want.push(h);
                }
            }
            let before = self.mirrors.len();
            self.mirrors.retain(|(t, m)| {
                let keep = want.contains(t) && IsWindow(*m) != 0 && GetParent(*m) == *t;
                if !keep && IsWindow(*m) != 0 {
                    DestroyWindow(*m);
                }
                keep
            });
            let mut changed = before != self.mirrors.len();
            let inst = GetModuleHandleW(std::ptr::null());
            for t in want {
                if self.mirrors.iter().any(|(tt, _)| *tt == t) {
                    continue;
                }
                let m = CreateWindowExW(WS_EX_LAYERED | WS_EX_NOACTIVATE, w("NetMeterWidget").as_ptr(), w("NetMeter").as_ptr(),
                                        WS_CHILD | WS_CLIPSIBLINGS, 0, 0, self.w, self.h, t,
                                        std::ptr::null_mut(), inst, std::ptr::null());
                if !m.is_null() {
                    self.mirrors.push((t, m));
                    changed = true;
                }
            }
            // положение (панель могла поменять размер) и «поверх соседей»
            if changed || self.mirrors.iter().any(|(_, m)| !GetWindow(*m, GW_HWNDPREV).is_null()) {
                self.place_mirrors();
                if changed {
                    self.render();
                }
            } else {
                self.place_mirrors();
            }
        }
    }

    fn place_mirrors(&self) {
        unsafe {
            for (t, m) in &self.mirrors {
                let mut c: RECT = std::mem::zeroed();
                GetClientRect(*t, &mut c);
                let (cw, ch) = (c.right, c.bottom);
                let (cx, cy) = if cw >= ch {
                    let off = self.cur_off.clamp(0, (cw - self.w).max(0));
                    (cw - off - self.w, ((ch - self.h) / 2).max(0))
                } else {
                    let off = self.cur_off.clamp(0, (ch - self.h - self.s(8.0)).max(0));
                    (((cw - self.w) / 2).max(0), ch - self.h - self.s(8.0) - off)
                };
                let mut wr: RECT = std::mem::zeroed();
                GetWindowRect(*m, &mut wr);
                let mut p = POINT { x: wr.left, y: wr.top };
                ScreenToClient(*t, &mut p);
                let show = if self.hidden { 0 } else { SWP_SHOWWINDOW };
                if p.x != cx || p.y != cy || wr.right - wr.left != self.w || !GetWindow(*m, GW_HWNDPREV).is_null()
                    || (IsWindowVisible(*m) == 0 && !self.hidden) {
                    SetWindowPos(*m, HWND_TOP, cx, cy, self.w, self.h, SWP_NOACTIVATE | show);
                }
            }
        }
    }

    // ---------- рисование ----------

    fn texts(&self) -> Vec<(String, Rgb, bool)> {
        let mut pal = palette(self.light);
        if self.theme.festive() && !self.light {
            let u = self.theme.up;
            pal.up = Rgb((u >> 16) as u8, (u >> 8) as u8, u as u8);
        }
        let bits = self.cfg.b("bits");
        let p = self.ping.lock().unwrap();
        let off = self.target_offset(&p.target, p.is_region(&p.target));
        let (ping_txt, ping_col) = match p.status {
            Status::Wait => ("…".to_string(), pal.dim),
            Status::Lost => ("нет ответа".to_string(), C_BAD),
            Status::Ok => {
                let ms = p.ms.unwrap_or(0.0) + off;
                let col = if p.loss >= 5.0 { C_LOSS } else { ping_color(ms) };
                (if ms < 1.0 { "<1 мс".into() } else { format!("{:.0} мс", ms) }, col)
            }
        };
        drop(p);
        let d = today();
        let month = self.usage.month_total(&d.ym());
        let sum = if self.cfg.s("sum_mode") == "month" { month } else { self.usage.day_total(&d.iso()) };
        let lim = self.cfg.f("month_limit_gb").unwrap_or(0.0) * 1024f64.powi(3);
        let sum_col = if lim > 0.0 && month >= lim {
            C_BAD
        } else if lim > 0.0 && month >= 0.9 * lim {
            C_WARN
        } else {
            pal.dim
        };
        let mut v = vec![
            ("↓".into(), pal.down, true), (fmt_speed(self.down, bits), pal.fg, true),
            ("↑".into(), pal.up, true), (fmt_speed(self.up, bits), pal.fg, true),
        ];
        if self.cfg.b("widget_ping") {
            v.push(("●".into(), ping_col, false));
            v.push((ping_txt, pal.fg, true));
        }
        v.push(("Σ".into(), sum_col, true));
        v.push((fmt_size(sum), pal.fg, true));
        // цвета значков — от интерфейса (как на макетах); на светлой панели — обычные тёмные
        if !self.light && !style::is_old() && !self.theme.festive() {
            let st = style::get();
            let (d, u, sg) = match st.key {
                "graphite" => (st.accent, 0xffb36b, 0x9aa0a6),
                "neon" => (0x00e5ff, 0xff2bd6, 0xa85cff),
                "hud" => (st.accent, 0xa6adb7, 0xa6adb7),
                "terminal" => (0x89ddff, 0xff9e64, 0xbb9af7),
                _ => (0, 0, 0),
            };
            if d != 0 {
                let rgb = |c: u32| Rgb((c >> 16) as u8, (c >> 8) as u8, c as u8);
                for it in v.iter_mut() {
                    match it.0.as_str() {
                        "↓" => it.1 = rgb(d),
                        "↑" => it.1 = rgb(u),
                        "Σ" if it.1 .0 == pal.dim.0 && it.1 .1 == pal.dim.1 => it.1 = rgb(sg),
                        _ => {}
                    }
                }
            }
            if st.key == "hud" {
                for (i, it) in v.iter_mut().enumerate() {
                    if i % 2 == 1 {
                        it.0 = i18n::tr(&it.0).to_uppercase();
                    }
                }
            }
        }
        // свой цвет цифр
        if let Some(c) = self.cfg.f("widget_color").map(|c| c as u32) {
            let c = Rgb((c >> 16) as u8, (c >> 8) as u8, c as u8);
            for (i, it) in v.iter_mut().enumerate() {
                if i % 2 == 1 && it.1 .0 == pal.fg.0 && it.1 .1 == pal.fg.1 && it.1 .2 == pal.fg.2 {
                    it.1 = c;
                }
            }
        }
        // «Минимализм»: значки приглушённые, цветным остаётся только пинг
        if self.skin() == "minimal" {
            for (i, it) in v.iter_mut().enumerate() {
                if i % 2 == 0 && it.0 != "●" {
                    it.1 = pal.dim;
                }
            }
        }
        v
    }

    /// Рисуем в 32-битную картинку с прозрачностью и показываем через UpdateLayeredWindow.
    /// Фон — почти прозрачный (альфа 1): его не видно, но клики по нему ловятся.
    fn render(&self) {
        unsafe {
            let (w_, h_) = (self.w, self.h);
            let screen = GetDC(std::ptr::null_mut());
            let dc = CreateCompatibleDC(screen);
            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = w_;
            bmi.bmiHeader.biHeight = -h_;
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let bmp = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            if bmp.is_null() || bits.is_null() {
                DeleteDC(dc);
                ReleaseDC(std::ptr::null_mut(), screen);
                return;
            }
            let old = SelectObject(dc, bmp);
            SetBkMode(dc, TRANSPARENT as i32);
            SetTextColor(dc, 0x00FFFFFF);

            // текст белым — потом по яркости получим прозрачность и раскрасим
            let texts = self.texts();
            let pad = self.s(6.0) + self.sym_w;
            let cols = [pad,
                        pad + self.col_icon + self.s(3.0),
                        pad + self.col_icon + self.s(3.0) + self.col_val + self.s(6.0),
                        pad + (self.col_icon + self.s(3.0)) * 2 + self.col_val + self.s(6.0)];
            let mut runs: Vec<(RECT, Rgb)> = Vec::new();
            // неон: для каждой надписи — (цвет текста, цвет свечения) по смыслу показателя
            let mut neon: Vec<(Rgb, Rgb)> = Vec::new();
            for (i, (t, col, bold)) in texts.iter().enumerate() {
                let row = (i / 4) as i32;
                let c = i % 4;
                SelectObject(dc, if *bold { self.font_b } else { self.font });
                let t = &*i18n::tr(t);
                let tw = text_w(dc, t);
                // значки (чётные колонки) — по правому краю своей колонки
                let x = if c % 2 == 0 { cols[c] + self.col_icon - tw } else { cols[c] };
                let y = row * self.line_h + self.s(1.0);
                let wt = w(t);
                TextOutW(dc, x, y, wt.as_ptr(), (wt.len() - 1) as i32);
                runs.push((RECT { left: x - 1, top: y, right: x + tw + 2, bottom: y + self.line_h }, *col));
                neon.push(neon_pair(&texts[i - i % 2].0, texts[i - i % 2].1, self.light));
            }
            if self.zw > 0 {
                self.draw_zapret(dc, w_ - self.s(6.0) - self.rw - self.zw + self.s(10.0), &mut runs, &mut neon);
            }
            if self.rw > 0 {
                self.draw_rec(dc, w_ - self.s(6.0) - self.rw, &mut runs, &mut neon);
            }
            if self.hud_bar() {
                // HUD: полоска цвета интерфейса слева
                let r = RECT { left: self.s(3.0), top: self.s(2.0), right: self.s(3.0) + self.s(3.0), bottom: h_ - self.s(2.0) };
                let br = CreateSolidBrush(0x00FF_FFFF);
                FillRect(dc, &r, br);
                DeleteObject(br);
                let a = style::get().accent;
                let c = Rgb((a >> 16) as u8, (a >> 8) as u8, a as u8);
                runs.push((r, c));
                neon.push((c, c));
            }
            if self.theme.festive() {
                // символ темы слева: ❄ ✿ ☀ ☂
                SelectObject(dc, self.font_sym);
                let tw = text_w(dc, self.theme.sym);
                let mut tm: TEXTMETRICW = std::mem::zeroed();
                GetTextMetricsW(dc, &mut tm);
                let (x, y) = (self.s(6.0), (h_ - tm.tmHeight) / 2);
                let wt = w(self.theme.sym);
                TextOutW(dc, x, y, wt.as_ptr(), (wt.len() - 1) as i32);
                let c = self.theme.sym_col;
                runs.push((RECT { left: x - 1, top: y, right: x + tw + 2, bottom: y + tm.tmHeight },
                           Rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)));
                let g = Rgb((c >> 16) as u8, (c >> 8) as u8, c as u8);
                neon.push((mix_rgb(g, if self.light { Rgb(0, 0, 0) } else { Rgb(255, 255, 255) }, 0.6), g));
            }
            GdiFlush();

            let px = std::slice::from_raw_parts_mut(bits as *mut u32, (w_ * h_) as usize);
            let skin = self.skin();
            // RGB: цвет бежит по виджету слева направо и меняется со временем
            let phase = if skin == "rgb" {
                (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0) % 6000) as f64 / 6000.0
            } else {
                0.0
            };
            if skin == "neon" {
                neon_render(px, w_, h_, &runs, &neon, self.scale, self.light);
            } else {
                for yy in 0..h_ {
                    for xx in 0..w_ {
                        let i = (yy * w_ + xx) as usize;
                        let p = px[i];
                        let cov = ((p >> 16) & 0xff).max((p >> 8) & 0xff).max(p & 0xff);
                        if cov == 0 {
                            px[i] = 0x0100_0000; // альфа 1 — невидимо, но кликабельно
                            continue;
                        }
                        let col = if skin == "rgb" {
                            rgb_wave(phase + xx as f64 / w_ as f64 * 0.45, self.light)
                        } else {
                            runs.iter().find(|(r, _)| xx >= r.left && xx < r.right && yy >= r.top && yy < r.bottom)
                                .map(|(_, c)| *c).unwrap_or(Rgb(255, 255, 255))
                        };
                        let a = cov;
                        px[i] = (a << 24) | ((col.0 as u32 * a / 255) << 16) | ((col.1 as u32 * a / 255) << 8)
                            | (col.2 as u32 * a / 255);
                    }
                }
            }

            let pt = POINT { x: self.pos.0, y: self.pos.1 };
            let size = SIZE { cx: w_, cy: h_ };
            let src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION { BlendOp: 0, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: 1 };
            // встроенный виджет двигаем через SetWindowPos (координаты панели), здесь — только картинка
            let ok = UpdateLayeredWindow(self.widget, screen, if self.embedded { std::ptr::null() } else { &pt },
                                         &size, dc, &src, 0, &blend, ULW_ALPHA);
            for (_, m) in &self.mirrors {
                UpdateLayeredWindow(*m, screen, std::ptr::null(), &size, dc, &src, 0, &blend, ULW_ALPHA);
            }
            if ok == 0 && self.embedded && !self.widget.is_null() {
                // старая Windows без прозрачных дочерних окон — запасной вариант
                log(&format!("прозрачный виджет внутри панели не поддерживается: {}", GetLastError()));
                self.embed_failed.set(true);
            }

            SelectObject(dc, old);
            DeleteObject(bmp);
            DeleteDC(dc);
            ReleaseDC(std::ptr::null_mut(), screen);
        }
    }

    // ---------- сеть ----------

    fn tick(&mut self) {
        let now = Instant::now();
        let cur = net::read_counters();
        let el = now.duration_since(self.last_t).as_secs_f64().max(0.001);
        let (mut drx, mut dtx) = (0u64, 0u64);
        for (k, (rx, tx)) in &cur {
            if let Some((prx, ptx)) = self.last.get(k) {
                drx += rx.saturating_sub(*prx);
                dtx += tx.saturating_sub(*ptx);
            }
        }
        self.last = cur;
        self.last_t = now;
        self.down = drx as f64 / el;
        self.up = dtx as f64 / el;
        let day = today().iso();
        self.usage.add(&day, drx, dtx, self.down, self.up);
        self.spd_hist.push_back((self.down, self.up));
        while self.spd_hist.len() > 120 {
            self.spd_hist.pop_front();
        }
        self.tick_n += 1;
        if self.tick_n == 1 {
            // досчитать трафик, прошедший, пока NetMeter был закрыт (после обновления, вылета, выхода)
            let (mrx, mtx) = self.usage.missed(&self.last, boot_time());
            if mrx + mtx > 0 {
                self.usage.add(&day, mrx, mtx, 0.0, 0.0);
            }
        }
        if self.tick_n % 5 == 0 || self.tick_n == 1 {
            self.usage.remember(&self.last, boot_time());
            self.usage.save();
        }
        self.auto_tick();
        mainwin::set_host(self.hwnd);
        self.zapret_tick();
        self.replay_tick();
        self.apps_tick();
        self.update_tick();
        self.lan_tick();
        self.render();
    }

    // ---------- «сторож»: место на панели, поверх неё, прятки в играх ----------

    fn guard(&mut self) {
        unsafe {
            // панель задач пересоздана (перезапуск Проводника) или виджет пропал — встраиваемся заново
            let tray_now = FindWindowW(w("Shell_TrayWnd").as_ptr(), std::ptr::null());
            let lost = self.widget.is_null() || IsWindow(self.widget) == 0
                || (self.embedded && (tray_now != self.tray || GetParent(self.widget) != self.tray))
                || (self.embedded && self.embed_failed.get())
                || (!self.embedded && !tray_now.is_null() && tray_now != self.tray);
            if lost && !tray_now.is_null() && self.drag.is_none() {
                self.create_widget();
                self.place();
            } else if !self.tray.is_null() && IsWindow(self.tray) != 0 {
                let mut r: RECT = std::mem::zeroed();
                GetWindowRect(self.tray, &mut r);
                let screen = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
                let changed = self.tray_rect.map_or(true, |t| {
                    t.left != r.left || t.top != r.top || t.right != r.right || t.bottom != r.bottom
                }) || screen != self.screen;
                if changed && self.drag.is_none() {
                    self.place();
                }
            }
            let fs = self.cfg.b("hide_fullscreen") && fullscreen_app_active(self.widget);
            if fs && !self.hidden {
                ShowWindow(self.widget, SW_HIDE);
                for (_, m) in &self.mirrors {
                    ShowWindow(*m, SW_HIDE);
                }
                self.hidden = true;
            } else if !fs && self.hidden {
                self.hidden = false;
                ShowWindow(self.widget, SW_SHOWNOACTIVATE);
                for (_, m) in &self.mirrors {
                    ShowWindow(*m, SW_SHOWNOACTIVATE);
                }
                self.place();
            }
            if self.tick_guard() {
                self.sync_mirrors();
            }
            if self.hidden || self.drag.is_some() {
                return;
            }
            if self.embedded {
                // кто-то из «соседей» внутри панели оказался поверх — поднимаем виджет наверх
                if !GetWindow(self.widget, GW_HWNDPREV).is_null() || IsWindowVisible(self.widget) == 0 {
                    SetWindowPos(self.widget, HWND_TOP, 0, 0, 0, 0,
                                 SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
                }
                // положение внутри панели «уехало» — возвращаем
                let mut wr: RECT = std::mem::zeroed();
                GetWindowRect(self.widget, &mut wr);
                if (wr.left - self.pos.0).abs() > 2 || (wr.top - self.pos.1).abs() > 2 {
                    self.place();
                }
            } else {
                // после выхода из игры Windows может сдвинуть окно — проверяем и возвращаем
                let mut wr: RECT = std::mem::zeroed();
                GetWindowRect(self.widget, &mut wr);
                if (wr.left - self.pos.0).abs() > 2 || (wr.top - self.pos.1).abs() > 2 {
                    self.render();
                }
                SetWindowPos(self.widget, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
    }

    // ---------- меню ----------

    fn shortcut_on(&self) -> bool {
        self.cfg.v.get("desktop_shortcut").and_then(|v| v.as_bool()).unwrap_or(true)
    }

    fn set_theme(&mut self, key: &str) {
        self.cfg.set("theme", json!(key));
        self.theme = theme::get(key);
        let wt = self.wt();
        theme::set_light(theme::is_light(wt.bg));
        ui::set_palette(wt.bg, wt.card, wt.btn, wt.icon);
        // главное окно новых интерфейсов — заново: другая шапка и цвета
        mainwin::restart(mainwin::P_SETTINGS + 3);
        self.make_fonts();
        self.place();
        self.update_shortcut(false);
        if let Some(s) = self.stats.as_ref() {
            // окно статистики переоткрываем в новой теме
            unsafe { PostMessageW(s.hwnd, WM_CLOSE, 0, 0) };
            self.post_form(ID_STATS);
        }
    }

    /// Цвета окон и меню: от выбранного интерфейса, у старого — от темы.
    fn wt(&self) -> &'static theme::Theme {
        // «Светлая» и «Своя» темы задают цвета окон и в новых интерфейсах
        if matches!(self.theme.key, "light" | "custom") {
            return self.theme;
        }
        style::get().theme.as_ref().unwrap_or(self.theme)
    }

    /// Сменить интерфейс окон (старый или один из новых).
    fn set_style(&mut self, key: &str) {
        self.cfg.set("ui_style", json!(key));
        style::set(key);
        let wt = self.wt();
        theme::set_light(theme::is_light(wt.bg));
        ui::set_palette(wt.bg, wt.card, wt.btn, wt.icon);
        if let Some(st) = self.stats.as_ref() {
            unsafe { PostMessageW(st.hwnd, WM_CLOSE, 0, 0) };
            self.post_form(ID_STATS);
        }
        // виджет — в стиле нового интерфейса: шрифт, цвета, неон / полоска HUD
        self.make_fonts();
        self.place();
        self.render();
    }

    fn set_language(&mut self, en: bool) {
        self.cfg.set("lang", json!(if en { "en" } else { "ru" }));
        i18n::set_english(en);
        self.make_fonts();
        self.place();
        if let Some(st) = self.stats.as_ref() {
            unsafe { PostMessageW(st.hwnd, WM_CLOSE, 0, 0) };
            self.post_form(ID_STATS);
        }
    }

    /// Ярлык «NetMeter» на рабочем столе с иконкой текущей темы.
    /// Только для установленной копии — чтобы пробный запуск из другой папки не перенастроил ярлык.
    fn update_shortcut(&mut self, force: bool) {
        if !self.shortcut_on() {
            return;
        }
        let exe = exe_path();
        let installed = reg_get_string(windows_sys::Win32::System::Registry::HKEY_CURRENT_USER, UNINST_KEY, "InstallLocation")
            .map_or(false, |d| exe_dir().to_string_lossy().to_lowercase().trim_end_matches('\\')
                == d.to_lowercase().trim_end_matches('\\'));
        if !installed {
            return;
        }
        let Some(desk) = desktop_dir() else { return };
        let lnk = desk.join("NetMeter.lnk");
        if !force && self.cfg.s("shortcut_theme") == self.theme.key && lnk.exists() {
            return;
        }
        let dir = exe_dir().display().to_string();
        if make_shortcut(&lnk, &exe, "", &dir, Some((&exe, -(self.theme.icon as i32))),
                         "Скорость сети, пинг и FPS") {
            self.cfg.set("shortcut_theme", json!(self.theme.key));
        }
    }

    /// Собрать меню. Показываем его уже вне App (см. widget_proc), чтобы пока меню открыто,
    /// окна настроек/статистики и оверлей продолжали обновляться.
    fn build_menu(&mut self) -> (HMENU, Vec<(String, String)>, HWND) {
        let p = self.ping.lock().unwrap();
        let target = p.target.clone();
        let pops = p.pops.clone();
        let regions = p.regions.clone();
        drop(p);
        menu::begin(self.wt(), self.scale);

        let m = menu::create();
        menu::banner(m);
        if let Some(tag) = self.update_available() {
            menu::item(m, ID_UPDATE, &format!("⬆ {} {tag}", i18n::tr("Обновить NetMeter до")), false);
            menu::sep(m);
        }
        menu::item(m, ID_STATS, "Статистика и графики", false);
        menu::item(m, ID_APPS, "Трафик по программам", false);
        menu::sep(m);
        menu::item(m, ID_SETTINGS, "Настройки…", false);
        menu::sep(m);
        menu::item(m, ID_EXIT, "Выход", false);
        let customs = self.cfg.custom_targets();
        if !self.cfg.b("full_menu") {
            // короткое меню: всё остальное — в окне настроек
            return (m, customs, self.hwnd);
        }
        menu::sep(m);
        menu::item(m, ID_SPEEDTEST, "Тест скорости", false);
        menu::sep(m);

        // Пинг до…
        let tm = menu::create();
        menu::item(tm, ID_AUTO, "Авто — до сервера, где сейчас играешь", self.auto_on());
        if let Some(l) = self.auto_label() {
            menu::disabled(tm, &format!("    сейчас: {l}"));
        } else if self.auto_on() && !self.auto.note.is_empty() {
            menu::disabled(tm, &format!("    {}", self.auto.note));
        }
        menu::sep(tm);
        for (i, (code, ru)) in CS2_REGIONS.iter().enumerate() {
            if pops.is_object() && pops.get(*code).is_none() {
                continue;
            }
            let extra = regions.get(*code).copied().flatten()
                .map(|ms| format!("   — {:.0} мс", ms + self.cfg.offset_for(code, true))).unwrap_or_default();
            menu::item(tm, ID_REGION + i, &format!("CS2 · {ru}{extra}"), target == *code);
        }
        menu::sep(tm);
        let customs = self.cfg.custom_targets();
        for (i, (name, addr)) in customs.iter().enumerate() {
            menu::item(tm, ID_CUSTOM + i, &format!("{name}  ({addr})"), target == *addr);
        }
        menu::item(tm, ID_FINDGAME, "Найти сервер GTA 5 RP…", false);
        menu::item(tm, ID_ADD_CUSTOM, "Свой адрес…", false);
        menu::sep(tm);
        menu::item(tm, ID_GOOGLE, "Google DNS 8.8.8.8", target == "8.8.8.8");
        menu::item(tm, ID_CLOUDFLARE, "Cloudflare 1.1.1.1", target == "1.1.1.1");
        menu::submenu(m, tm, "Пинг до…");

        menu::item(m, ID_WIDGET_PING, "Пинг на виджете", self.cfg.b("widget_ping"));
        // FPS и пинг в играх
        let ovm = menu::create();
        menu::item(ovm, ID_OV_ON, &format!("Показывать   ({} — показать / скрыть)", overlay::keys_name(&self.ov_keys())),
                   self.cfg.b("overlay"));
        let mode = self.ov_mode();
        for (i, l) in ["Только FPS", "Только пинг", "FPS и пинг"].iter().enumerate() {
            menu::item(ovm, ID_OV_MODE + i, l, mode == i);
        }
        menu::sep(ovm);
        let pm = menu::create();
        let pos = self.cfg.s("ov_pos");
        for (i, (v, l)) in OV_POS.iter().enumerate() {
            menu::item(pm, ID_OV_POS + i, l, pos == *v || (pos.is_empty() && *v == "tl"));
        }
        menu::sep(pm);
        menu::item(pm, ID_OV_MOVE, "Перетащить мышкой…", pos == "custom");
        menu::submenu(ovm, pm, "Где на экране");
        let zm = menu::create();
        let sc = self.cfg.f("ov_scale").unwrap_or(1.0);
        for (i, v) in OV_SCALES.iter().enumerate() {
            menu::item(zm, ID_OV_SCALE + i, &format!("{:.0}%", v * 100.0), (sc - v).abs() < 0.01);
        }
        menu::submenu(ovm, zm, "Размер");
        menu::item(ovm, ID_OV_KEYS, "Сменить сочетание клавиш…", false);
        menu::sep(ovm);
        menu::item(ovm, ID_SETTINGS_OV, "Все настройки оверлея…", false);
        menu::submenu(m, ovm, "FPS и пинг в играх");
        menu::sep(m);
        menu::item(m, ID_SETTINGS, "Настройки…", false);
        let tl = menu::create();
        menu::item(tl, ID_T_DNS, "Сбросить кэш DNS", false);
        menu::item(tl, ID_T_IP, "Скопировать внешний IP", false);
        menu::item(tl, ID_T_NETSET, "Параметры сети Windows", false);
        menu::item(tl, ID_T_NCPA, "Сетевые подключения", false);
        menu::sep(tl);
        menu::item(tl, ID_LAN, "Кто в моей сети", false);
        menu::item(tl, ID_UPDATE, "Проверить обновления", false);
        menu::item(tl, ID_ROLLBACK, "Другая версия (откат)…", false);
        menu::submenu(m, tl, "Инструменты");
        menu::sep(m);
        menu::item(m, ID_EXIT, "Выход", false);

        (m, customs, self.hwnd)
    }

    fn set_target(&mut self, t: &str) {
        self.auto_manual_override();
        self.cfg.set("target", json!(t));
        let mut p = self.ping.lock().unwrap();
        p.target = t.to_string();
        p.reset();
    }

    /// Окна открываем уже после того, как закончилась обработка меню.
    /// Скин виджета: выбранный в настройках, а если «Обычный» — от интерфейса (Неон — неоновый).
    fn skin(&self) -> String {
        let s = self.cfg.s("skin");
        if s.is_empty() && !self.light && style::get().key == "neon" {
            return "neon".into();
        }
        s.to_string()
    }

    /// Полоска цвета интерфейса слева у виджета (HUD).
    fn hud_bar(&self) -> bool {
        style::get().key == "hud" && self.cfg.s("skin").is_empty()
    }

    fn rec_shown(&self) -> bool {
        (self.rec.0 || self.rec.1) && self.cfg.v.get("widget_rec").and_then(|v| v.as_bool()).unwrap_or(true)
    }

    /// Метка Replay Desk: сверху точка (красная мигает — идёт запись видео, серая — работает буфер
    /// повторов), под ней «REC» сверху вниз.
    unsafe fn draw_rec(&self, dc: HDC, x: i32, runs: &mut Vec<(RECT, Rgb)>, neon: &mut Vec<(Rgb, Rgb)>) {
        use windows_sys::Win32::Graphics::GdiPlus as gp;
        let recording = self.rec.1;
        let blink = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis()) / 600 % 2 == 0;
        let col = if recording {
            if blink { Rgb(0xff, 0x3b, 0x3b) } else { Rgb(0x9c, 0x22, 0x22) }
        } else {
            Rgb(0x9e, 0x9e, 0x9e)
        };
        let cw = self.rw;
        let d = self.s(7.0);
        let (dx, dy) = (x + (cw - d) / 2, self.s(3.0));
        let mut g = std::ptr::null_mut();
        gp::GdipCreateFromHDC(dc, &mut g);
        gp::GdipSetSmoothingMode(g, gp::SmoothingModeAntiAlias);
        let mut white = std::ptr::null_mut();
        gp::GdipCreateSolidFill(0xffff_ffff, &mut white);
        gp::GdipFillEllipse(g, white as *mut gp::GpBrush, dx as f32, dy as f32, d as f32, d as f32);
        gp::GdipDeleteBrush(white as *mut gp::GpBrush);
        gp::GdipDeleteGraphics(g);
        GdiFlush();
        runs.push((RECT { left: dx - 1, top: dy - 1, right: dx + d + 1, bottom: dy + d + 1 }, col));
        neon.push((col, col));
        // «REC» сверху вниз: шрифт, повёрнутый на 270°
        let face = w("Segoe UI");
        let f = CreateFontW(-self.s(8.0), 0, 2700, 2700, 700, 0, 0, 0, 1, 0, 0, 4, 0, face.as_ptr());
        let of = SelectObject(dc, f);
        let t = w("REC");
        let mut sz = SIZE { cx: 0, cy: 0 };
        GetTextExtentPoint32W(dc, t.as_ptr(), 3, &mut sz);
        SetTextColor(dc, 0x00FF_FFFF);
        let ty = dy + d + self.s(3.0);
        // при повороте на 270° «верх» букв смотрит вправо: опорная точка — справа сверху
        let tx = x + (cw + sz.cy) / 2;
        TextOutW(dc, tx, ty, t.as_ptr(), 3);
        SelectObject(dc, of);
        DeleteObject(f);
        let tcol = if recording { Rgb(0xff, 0x5a, 0x5a) } else { Rgb(0x9e, 0x9e, 0x9e) };
        runs.push((RECT { left: tx - sz.cy - 1, top: ty - 1, right: tx + 1, bottom: ty + sz.cx + 1 }, tcol));
        neon.push((tcol, tcol));
    }

    /// Состояние Replay Desk из заголовка его скрытого окна («ReplayDesk:буфер:запись»).
    fn replay_tick(&mut self) {
        let st = unsafe {
            let h = FindWindowW(w("ReplayDeskHost").as_ptr(), std::ptr::null());
            if h.is_null() {
                (false, false)
            } else {
                let mut buf = [0u16; 64];
                let n = GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32);
                let t = String::from_utf16_lossy(&buf[..n.max(0) as usize]);
                let p: Vec<&str> = t.split(':').collect();
                (p.get(1) == Some(&"1"), p.get(2) == Some(&"1"))
            }
        };
        if st != self.rec {
            let was = self.rec_shown();
            self.rec = st;
            if was != self.rec_shown() {
                self.make_fonts();
                self.place();
            }
        }
    }

    /// Показывать ли колонку zapret на виджете.
    fn zapret_shown(&self) -> bool {
        self.cfg.b("widget_zapret") && (self.zapret.0 || !self.cfg.b("zapret_hide_off"))
    }

    /// Колонка zapret справа на виджете. Плашка залита цветом состояния (зелёная — обход работает,
    /// жёлтая — работает, но Discord/YouTube не открывается, красная — выключен), надпись на ней
    /// «вырезана» — сквозь неё видна панель задач. Ниже — точки Discord и YouTube.
    unsafe fn draw_zapret(&self, dc: HDC, x: i32, runs: &mut Vec<(RECT, Rgb)>, neon: &mut Vec<(Rgb, Rgb)>) {
        use windows_sys::Win32::Graphics::GdiPlus as gp;
        let sv = zapret::svc();
        let on = self.zapret.0;
        let broken = sv.discord == Some(false) || sv.youtube == Some(false);
        let state = if !on { C_BAD } else if broken { C_WARN } else { C_GOOD };
        let svc_col = |o: Option<bool>| match o { Some(true) => C_GOOD, Some(false) => C_BAD, None => Rgb(0x9e, 0x9e, 0x9e) };
        let compact = self.cfg.f("zapret_mode").unwrap_or(0.0) as usize == 1;
        let cw = self.zw - self.s(10.0);
        let mut g = std::ptr::null_mut();
        gp::GdipCreateFromHDC(dc, &mut g);
        gp::GdipSetSmoothingMode(g, gp::SmoothingModeAntiAlias);
        let mut white = std::ptr::null_mut();
        gp::GdipCreateSolidFill(0xffff_ffff, &mut white);
        let fill_pill = |l: i32, t: i32, r: i32, b: i32| {
            let (l, t, r, b) = (l as f32, t as f32, r as f32, b as f32);
            let d = b - t;
            let br = white as *mut gp::GpBrush;
            gp::GdipFillEllipse(g, br, l, t, d, d);
            gp::GdipFillEllipse(g, br, r - d, t, d, d);
            gp::GdipFillRectangle(g, br, l + d / 2.0, t, (r - l - d).max(0.0), d);
        };
        let neon_of = |c: Rgb| (mix_rgb(c, Rgb(255, 255, 255), 0.5), c);
        // плашка
        let (label, top, bot) = if compact {
            let ph = self.line_h + self.s(4.0);
            let t = (self.h - ph) / 2;
            ("Z", t, t + ph)
        } else {
            ("zapret", self.s(2.0), self.line_h)
        };
        SelectObject(dc, self.font_b);
        let lw = text_w(dc, label);
        let pw = if compact { cw } else { lw + self.s(12.0) };
        let pl = x + (cw - pw) / 2;
        fill_pill(pl, top, pl + pw, bot);
        let mut dots = Vec::new();
        if !compact {
            // точки Discord и YouTube
            let d = self.s(7.0);
            let y = self.line_h + (self.line_h - d) / 2 + self.s(1.0);
            let mut xx = x + (cw - (d * 2 + self.s(3.0) * 2 + text_w(dc, "DS") + text_w(dc, "YT") + self.s(8.0))) / 2;
            for (name, st) in [("DS", sv.discord), ("YT", sv.youtube)] {
                gp::GdipFillEllipse(g, white as *mut gp::GpBrush, xx as f32, y as f32, d as f32, d as f32);
                dots.push((RECT { left: xx - 1, top: y - 1, right: xx + d + 1, bottom: y + d + 1 }, svc_col(st)));
                xx += d + self.s(3.0);
                dots.push((RECT { left: xx, top: self.line_h, right: xx + text_w(dc, name) + 1, bottom: self.line_h * 2 + self.s(2.0) },
                           if on { Rgb(0xe0, 0xe0, 0xe0) } else { Rgb(0x9e, 0x9e, 0x9e) }));
                xx += text_w(dc, name) + self.s(8.0);
            }
        }
        gp::GdipDeleteBrush(white as *mut gp::GpBrush);
        gp::GdipDeleteGraphics(g);
        GdiFlush();
        // надпись на плашке — чёрным: там, где чёрное, виджет прозрачный
        SetTextColor(dc, 0);
        let ty = top + (bot - top - self.line_h) / 2;
        let wl = w(label);
        TextOutW(dc, pl + (pw - lw) / 2, ty, wl.as_ptr(), (wl.len() - 1) as i32);
        SetTextColor(dc, 0x00FF_FFFF);
        if !compact {
            let d = self.s(7.0);
            let mut xx = x + (cw - (d * 2 + self.s(3.0) * 2 + text_w(dc, "DS") + text_w(dc, "YT") + self.s(8.0))) / 2;
            for name in ["DS", "YT"] {
                xx += d + self.s(3.0);
                let wn = w(name);
                TextOutW(dc, xx, self.line_h + self.s(1.0), wn.as_ptr(), (wn.len() - 1) as i32);
                xx += text_w(dc, name) + self.s(8.0);
            }
        }
        runs.push((RECT { left: pl - 1, top: top - 1, right: pl + pw + 1, bottom: bot + 1 }, state));
        neon.push(neon_of(state));
        for (r, c) in dots {
            runs.push((r, c));
            neon.push(neon_of(c));
        }
    }

    /// Раз в 3 секунды смотрим, работает ли zapret (процесс winws).
    fn zapret_tick(&mut self) {
        if self.zapret_t.map_or(false, |t| t.elapsed().as_secs() < 3) {
            return;
        }
        self.zapret_t = Some(Instant::now());
        let procs = util::processes();
        self.zapret = (zapret::running(&procs), zapret::desk_running(&procs));
        // Discord/YouTube — раз в минуту и сразу после включения/выключения обхода
        if self.cfg.b("widget_zapret") || mainwin::is_open() {
            zapret::check_services(60);
        }
        if self.zapret.0 != self.zapret_was {
            self.zapret_was = self.zapret.0;
            zapret::check_services(0);
            if self.cfg.b("widget_zapret") && self.cfg.b("zapret_hide_off") {
                // колонка появилась / пропала — ширина виджета другая
                self.make_fonts();
                self.place();
            }
        }
        // внешний IP — чтобы был готов к открытию главного окна
        self.fetch_ext_ip();
    }

    fn post_form(&self, kind: usize) {
        mainwin::set_host(self.hwnd);
        unsafe { PostMessageW(self.hwnd, WM_APP_FORM, kind, 0) };
    }

    fn command(&mut self, id: usize, customs: &[(String, String)]) {
        match id {
            _ if (ID_REGION..ID_REGION + CS2_REGIONS.len()).contains(&id) => {
                let code = CS2_REGIONS[id - ID_REGION].0;
                self.set_target(code);
            }
            _ if (ID_CUSTOM..ID_CUSTOM + customs.len()).contains(&id) => {
                let addr = customs[id - ID_CUSTOM].1.clone();
                self.set_target(&addr);
            }
            _ if (ID_OV_POS..ID_OV_POS + OV_POS.len()).contains(&id) => {
                self.cfg.set("ov_pos", json!(OV_POS[id - ID_OV_POS].0));
                self.overlay_update();
            }
            _ if (ID_OV_SCALE..ID_OV_SCALE + OV_SCALES.len()).contains(&id) => {
                self.cfg.set("ov_scale", json!(OV_SCALES[id - ID_OV_SCALE]));
                self.overlay_update();
            }
            _ if (ID_LIMIT..ID_LIMIT + LIMITS.len()).contains(&id) => {
                self.cfg.set("month_limit_gb", json!(LIMITS[id - ID_LIMIT]));
            }
            _ if (ID_THEME..ID_THEME + theme::THEMES.len()).contains(&id) => {
                self.set_theme(theme::THEMES[id - ID_THEME].key);
            }
            ID_THEME_DATE => self.set_theme(theme::by_date(today())),
            ID_SHORTCUT => {
                let on = !self.shortcut_on();
                self.cfg.set("desktop_shortcut", json!(on));
                if on {
                    self.update_shortcut(true);
                } else if let Some(d) = desktop_dir() {
                    let _ = std::fs::remove_file(d.join("NetMeter.lnk"));
                }
            }
            ID_STATS => self.open_stats(),
            ID_SPEEDTEST => {
                speedwin::open_window();
                self.start_speedtest();
            }
            ID_FINDGAME | ID_ADD_CUSTOM | ID_CALIBRATE | ID_LIMIT_CUSTOM | ID_OV_KEYS => self.post_form(id),
            ID_CLEAR_OFFS => self.clear_offsets(),
            ID_CLEAR_CUSTOM => self.clear_custom(),
            ID_OV_ON | ID_OV_FPS | ID_OV_RTSS => {
                let was = self.cfg.b("overlay");
                let key = match id { ID_OV_ON => "overlay", ID_OV_FPS => "overlay_fps", _ => "overlay_rtss" };
                let v = !self.cfg.b(key);
                self.cfg.set(key, json!(v));
                self.overlay_settings_changed(was);
            }
            _ if (ID_OV_MODE..ID_OV_MODE + 3).contains(&id) => self.set_ov_mode(id - ID_OV_MODE),
            ID_OV_MOVE => self.ov_move_mode(),
            ID_SETTINGS | ID_SETTINGS_OV => self.post_form(id),
            ID_WIDGET_PING => {
                let v = !self.cfg.b("widget_ping");
                self.cfg.set("widget_ping", json!(v));
            }
            ID_AUTO => {
                let on = !self.auto_on();
                self.cfg.set("auto_game_ping", json!(on));
                if on && !is_admin() {
                    let r = ui::msg(self.hwnd, "Чтобы находить сервер игры, NetMeter должен смотреть сетевой трафик игры — \
                                    Windows разрешает это только с правами администратора.\n\nПерезапустить NetMeter от \
                                    имени администратора сейчас? (Настройки → «Запускать от имени администратора» включится.)",
                                    MB_YESNO | MB_ICONQUESTION);
                    if r == IDYES {
                        self.cfg.set("admin", json!(true));
                        if relaunch_as_admin() {
                            unsafe { PostMessageW(self.hwnd, WM_CLOSE, 0, 0) };
                        }
                    }
                }
                if !on {
                    self.auto_restore("");
                }
            }
            ID_GOOGLE => self.set_target("8.8.8.8"),
            ID_CLOUDFLARE => self.set_target("1.1.1.1"),
            ID_SDR_REFRESH => {
                let sh = self.ping.clone();
                std::thread::spawn(move || {
                    let p = ping::load_sdr(true);
                    if p.is_object() {
                        sh.lock().unwrap().pops = p;
                    }
                });
            }
            ID_SUM_DAY => self.cfg.set("sum_mode", json!("day")),
            ID_SUM_MONTH => self.cfg.set("sum_mode", json!("month")),
            ID_BITS => {
                let b = !self.cfg.b("bits");
                self.cfg.set("bits", json!(b));
            }
            ID_T_DNS => {
                std::thread::spawn(|| {
                    let ok = run_hidden("ipconfig", &["/flushdns"]);
                    ui::msg(std::ptr::null_mut(), if ok { "Кэш DNS очищен." } else { "Не удалось очистить кэш DNS." },
                            MB_ICONINFORMATION);
                });
            }
            ID_T_IP => {
                let ip = self.ext_ip.clone();
                std::thread::spawn(move || {
                    let cur = ip.lock().unwrap().clone();
                    let v = cur.or_else(|| net::https_get("api.ipify.org", "/")
                        .map(|b| String::from_utf8_lossy(&b).trim().to_string()).filter(|s| !s.is_empty() && s.len() < 64));
                    match v {
                        Some(v) => {
                            *ip.lock().unwrap() = Some(v.clone());
                            if copy_text(&v) {
                                ui::msg(std::ptr::null_mut(), &format!("Внешний IP скопирован:\n{v}"), MB_ICONINFORMATION);
                            }
                        }
                        None => { ui::msg(std::ptr::null_mut(), "Не удалось узнать внешний IP.", MB_ICONWARNING); }
                    }
                });
            }
            ID_T_NETSET => shell_open("ms-settings:network-status"),
            ID_T_NCPA => shell_open("ncpa.cpl"),
            ID_T_DATA => shell_open(&data_dir().display().to_string()),
            ID_FULLSCREEN => {
                let b = !self.cfg.b("hide_fullscreen");
                self.cfg.set("hide_fullscreen", json!(b));
            }
            ID_AUTOSTART => autostart_set(!autostart_get()),
            ID_ADMIN => {
                let on = !self.cfg.b("admin");
                self.cfg.set("admin", json!(on));
                if on && !is_admin() {
                    let r = ui::msg(self.hwnd, "Перезапустить NetMeter с правами администратора сейчас?\n\n\
                                     При автозапуске вместе с Windows права не запрашиваются — так не будет \
                                     окна UAC при каждом включении ПК.", MB_YESNO | MB_ICONQUESTION);
                    if r == IDYES && relaunch_as_admin() {
                        unsafe { PostMessageW(self.hwnd, WM_CLOSE, 0, 0) };
                    }
                }
            }
            ID_RESET_POS => {
                self.cfg.set("offset_right", Value::Null);
                self.place();
            }
            ID_APPS => apps::open_window(),
            ID_UPDATE => self.update_check_now(),
            ID_LAN => lan::open_window(),
            ID_ROLLBACK => update::open_rollback(),
            ID_EXIT => unsafe {
                self.usage.save();
                PostMessageW(self.hwnd, WM_CLOSE, 0, 0);
            },
            _ => {}
        }
        self.render();
    }

    // ---------- мышь: тянуть вдоль панели, ПКМ — меню ----------

    fn mouse_down(&mut self, hwnd: HWND) {
        let (x, y) = cursor();
        let vertical = self.edge == "left" || self.edge == "right";
        self.drag = Some(Drag { start: if vertical { y } else { x }, off0: self.cur_off, moved: false });
        unsafe { SetCapture(hwnd) };
    }

    fn mouse_move(&mut self) {
        let vertical = self.edge == "left" || self.edge == "right";
        let (x, y) = cursor();
        let cur = if vertical { y } else { x };
        if let Some(d) = self.drag.as_mut() {
            if (cur - d.start).abs() > 3 {
                d.moved = true;
            }
            if d.moved {
                let off = d.off0 - (cur - d.start);
                self.cfg.v.insert("offset_right".into(), json!(off));
                self.place();
            }
        }
    }

    fn mouse_up(&mut self) {
        unsafe { ReleaseCapture() };
        if let Some(d) = self.drag.take() {
            if d.moved {
                self.cfg.set("offset_right", json!(self.cur_off));
            } else {
                self.open_stats(); // простой клик по виджету — окно статистики
            }
        }
    }
}

// ---------------------------------------------------------------- мелочи Win32

fn mix_rgb(a: Rgb, b: Rgb, t: f64) -> Rgb {
    let f = |x: u8, y: u8| (x as f64 + (y as f64 - x as f64) * t).round() as u8;
    Rgb(f(a.0, b.0), f(a.1, b.1), f(a.2, b.2))
}

/// RGB-скин: насыщенный плавный перелив (HSV), на светлой панели — темнее, чтобы читалось.
fn rgb_wave(t: f64, light: bool) -> Rgb {
    let h = (t.fract() + 1.0).fract() * 6.0;
    let (s, v) = if light { (0.95, 0.62) } else { (0.72, 1.0) };
    let c = v * s;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let (r, g, b) = match h as i32 { 0 => (c, x, 0.0), 1 => (x, c, 0.0), 2 => (0.0, c, x),
                                     3 => (0.0, x, c), 4 => (x, 0.0, c), _ => (c, 0.0, x) };
    let m = v - c;
    let f = |u: f64| ((u + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    Rgb(f(r), f(g), f(b))
}

/// Неон: цвет свечения по показателю (скорость — голубой, отдача — розовый, пинг — по качеству,
/// трафик — фиолетовый или по лимиту). Текст — почти белый с оттенком свечения (на светлой панели — тёмный).
fn neon_pair(icon: &str, icon_col: Rgb, light: bool) -> (Rgb, Rgb) {
    let glow = match icon {
        "↓" => Rgb(0x00, 0xe5, 0xff),
        "↑" => Rgb(0xff, 0x2b, 0xd6),
        "●" | "Σ" => {
            let c = icon_col;
            if c == C_GOOD { Rgb(0x39, 0xff, 0x7a) }
            else if c == C_MID { Rgb(0xff, 0xe1, 0x4d) }
            else if c == C_BAD { Rgb(0xff, 0x4d, 0x4d) }
            else if c == C_LOSS || c == C_WARN { Rgb(0xff, 0x8c, 0x3c) }
            else if icon == "Σ" { Rgb(0xa8, 0x5c, 0xff) }
            else { Rgb(0xb0, 0xb0, 0xb0) }
        }
        _ => Rgb(0x00, 0xe5, 0xff),
    };
    // цифры — светлые, но не белые: мягкий оттенок цвета показателя, без «слепящего» белого
    let text = if light { mix_rgb(glow, Rgb(0, 0, 0), 0.45) } else { mix_rgb(mix_rgb(glow, Rgb(255, 255, 255), 0.55), Rgb(0xb8, 0xb8, 0xc8), 0.35) };
    (text, glow)
}

fn box_blur(src: &[f32], w: usize, h: usize, r: usize) -> Vec<f32> {
    if r == 0 || w == 0 || h == 0 {
        return src.to_vec();
    }
    let k = (2 * r + 1) as f32;
    let mut tmp = vec![0f32; w * h];
    for y in 0..h {
        for x in 0..w {
            let (a, b) = (x.saturating_sub(r), (x + r).min(w - 1));
            tmp[y * w + x] = src[y * w + a..=y * w + b].iter().sum::<f32>() / k;
        }
    }
    let mut out = vec![0f32; w * h];
    for y in 0..h {
        for x in 0..w {
            let (a, b) = (y.saturating_sub(r), (y + r).min(h - 1));
            out[y * w + x] = (a..=b).map(|yy| tmp[yy * w + x]).sum::<f32>() / k;
        }
    }
    out
}

/// Рисует неон: чёткий текст + узкое и широкое свечение цвета показателя.
/// На входе в `px` — белый текст (покрытие), на выходе — премультиплицированные ARGB.
fn neon_render(px: &mut [u32], w_: i32, h_: i32, runs: &[(RECT, Rgb)], neon: &[(Rgb, Rgb)], scale: f64, light: bool) {
    let (w, h) = (w_ as usize, h_ as usize);
    let cov: Vec<f32> = px.iter().map(|p| (((p >> 16) & 0xff).max((p >> 8) & 0xff).max(p & 0xff)) as f32).collect();
    let r1 = (1.0 * scale).round().max(1.0) as usize;
    let r2 = (2.0 * scale).round().max(2.0) as usize;
    let g1 = box_blur(&cov, w, h, r1);
    let g2 = box_blur(&box_blur(&cov, w, h, r2), w, h, r2);
    let strength = if light { 0.35 } else { 0.45 }; // свечение тонкое, не засвечивает цифры
    // ближайшая надпись (с запасом по краям — для свечения)
    let pad = (6.0 * scale) as i32;
    let pick = |x: i32, y: i32| -> Option<(Rgb, Rgb)> {
        let mut best: Option<(i32, usize)> = None;
        for (k, (r, _)) in runs.iter().enumerate() {
            let dx = if x < r.left { r.left - x } else if x >= r.right { x - r.right + 1 } else { 0 };
            let dy = if y < r.top { r.top - y } else if y >= r.bottom { y - r.bottom + 1 } else { 0 };
            let d = dx.max(dy);
            if d <= pad && best.map_or(true, |(bd, _)| d < bd) {
                best = Some((d, k));
            }
        }
        best.and_then(|(_, k)| neon.get(k).copied())
    };
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            let a = cov[i];
            let ga = ((g1[i] * 0.8 + g2[i] * 0.7).min(255.0) * strength).min(255.0);
            if a < 1.0 && ga < 1.0 {
                px[i] = 0x0100_0000;
                continue;
            }
            let Some((tc, gc)) = pick(x as i32, y as i32) else {
                px[i] = 0x0100_0000;
                continue;
            };
            let inv = 1.0 - a / 255.0;
            let ch = |t: u8, g: u8| ((t as f32 * a / 255.0) + (g as f32 * ga / 255.0) * inv).min(255.0) as u32;
            let na = (a + ga * inv).clamp(1.0, 255.0) as u32;
            px[i] = (na << 24) | (ch(tc.0, gc.0) << 16) | (ch(tc.1, gc.1) << 8) | ch(tc.2, gc.2);
        }
    }
}

fn text_w(dc: HDC, t: &str) -> i32 {
    unsafe {
        let wt = w(t);
        let mut sz = SIZE { cx: 0, cy: 0 };
        GetTextExtentPoint32W(dc, wt.as_ptr(), (wt.len() - 1) as i32, &mut sz);
        sz.cx
    }
}

fn cursor() -> (i32, i32) {
    let mut pt = POINT { x: 0, y: 0 };
    unsafe { GetCursorPos(&mut pt) };
    (pt.x, pt.y)
}

fn fullscreen_app_active(own: HWND) -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_null() || fg == own {
            return false;
        }
        let mut cls = [0u16; 64];
        GetClassNameW(fg, cls.as_mut_ptr(), 64);
        let c = from_w(&cls);
        if ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd",
            "TopLevelWindowForOverflowXamlIsland", "XamlExplorerHostIslandWindow"].contains(&c.as_str()) {
            return false;
        }
        let mut r: RECT = std::mem::zeroed();
        GetWindowRect(fg, &mut r);
        let mon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(mon, &mut mi) == 0 {
            return false;
        }
        let m = mi.rcMonitor;
        r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom
    }
}

/// Тёмные системные меню на тёмной теме Windows 10/11 (недокументированные функции uxtheme).
fn enable_dark_menus(hwnd: HWND) {
    unsafe {
        let ux = LoadLibraryW(w("uxtheme.dll").as_ptr());
        if ux.is_null() {
            return;
        }
        type SetMode = unsafe extern "system" fn(i32) -> i32;
        type AllowWin = unsafe extern "system" fn(HWND, i32) -> i32;
        type Flush = unsafe extern "system" fn();
        if let Some(f) = GetProcAddress(ux, 135 as *const u8) {
            let f: SetMode = std::mem::transmute(f);
            f(2); // ForceDark
        }
        if let Some(f) = GetProcAddress(ux, 133 as *const u8) {
            let f: AllowWin = std::mem::transmute(f);
            f(hwnd, 1);
        }
        if let Some(f) = GetProcAddress(ux, 136 as *const u8) {
            let f: Flush = std::mem::transmute(f);
            f();
        }
    }
}

/// Закрываем другие копии NetMeter.exe (в том числе старую Python-версию из установщика).
fn kill_other_instances() {
    unsafe {
        let me = GetCurrentProcessId();
        let parent = parent_pid(me);
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return;
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut killed = Vec::new();
        if Process32FirstW(snap, &mut e) != 0 {
            loop {
                let name = from_w(&e.szExeFile).to_lowercase();
                if (name == "netmeter.exe") && e.th32ProcessID != me && Some(e.th32ProcessID) != parent {
                    let h = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, e.th32ProcessID);
                    if !h.is_null() {
                        TerminateProcess(h, 0);
                        killed.push(h);
                    }
                }
                if Process32NextW(snap, &mut e) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
        for h in killed {
            WaitForSingleObject(h, 3000);
            CloseHandle(h);
        }
    }
}

fn parent_pid(pid: u32) -> Option<u32> {
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut res = None;
        if Process32FirstW(snap, &mut e) != 0 {
            loop {
                if e.th32ProcessID == pid {
                    res = Some(e.th32ParentProcessID);
                    break;
                }
                if Process32NextW(snap, &mut e) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
        res
    }
}

// ---------------------------------------------------------------- окно

thread_local!(static TASKBAR_CREATED: std::cell::Cell<u32> = std::cell::Cell::new(0));

/// Окно самого виджета: мышь. Если панель задач пересоздаётся, окно уничтожается вместе с ней —
/// программа при этом не закрывается, «сторож» создаст виджет заново.
unsafe extern "system" fn widget_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_LBUTTONDOWN => { with_app(|a| a.mouse_down(hwnd)); 0 }
        WM_MOUSEMOVE => { with_app(|a| a.mouse_move()); 0 }
        WM_LBUTTONUP => { with_app(|a| a.mouse_up()); 0 }
        WM_RBUTTONUP => {
            // правый клик сразу открывает главное окно; меню — только если включено «полное меню» (или с Shift)
            let shift = windows_sys::Win32::UI::Input::KeyboardAndMouse::GetKeyState(0x10) < 0;
            if !shift && with_app(|a| !a.cfg.b("full_menu")).unwrap_or(true) {
                with_app(|a| a.post_form(ID_STATS));
                return 0;
            }
            if let Some((m, customs, owner)) = with_app(|a| a.build_menu()) {
                let cmd = menu::track(m, owner);
                if cmd > 0 {
                    with_app(|a| a.command(cmd, &customs));
                }
            }
            0
        }
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER => {
            match wp {
                TIMER_TICK => { with_app(|a| a.tick()); }
                TIMER_GUARD => {
                    with_app(|a| {
                        a.guard();

                    });
                }
                TIMER_OVERLAY => { with_app(|a| a.overlay_update()); }
                TIMER_HOTKEY => {
                    with_app(|a| {
                        a.hotkey_poll();
                        // RGB-скин переливается плавно (~12 кадров в секунду)
                        thread_local!(static N: std::cell::Cell<u32> = std::cell::Cell::new(0));
                        let n = N.with(|n| { n.set(n.get().wrapping_add(1)); n.get() });
                        if n % 2 == 0 && a.skin() == "rgb" && !a.hidden {
                            a.render();
                        }
                    });
                }
                _ => {}
            }
            0
        }
        WM_APP_FORM => {
            match wp {
                ID_FINDGAME => game::open_find_game(),
                ID_ADD_CUSTOM => game::open_custom_address(),
                ID_CALIBRATE => game::open_calibrate(),
                ID_LIMIT_CUSTOM => game::open_custom_limit(),
                ID_OV_KEYS => { with_app(|a| a.record_hotkey()); }
                // новые интерфейсы: всё — страницы одного главного окна
                _ if !style::is_old() && matches!(wp, ID_STATS | ID_SETTINGS | ID_SETTINGS_OV | ID_SETTINGS_LOOK | ID_SETTINGS_PING) => {
                    let page = match wp {
                        ID_STATS => mainwin::P_OVERVIEW,
                        ID_SETTINGS_OV => mainwin::P_SETTINGS + 2,
                        ID_SETTINGS_LOOK => mainwin::P_SETTINGS + 3,
                        ID_SETTINGS_PING => mainwin::P_SETTINGS + 1,
                        _ => mainwin::P_SETTINGS,
                    };
                    mainwin::create(page);
                }
                _ if (mainwin::MSG_BASE..mainwin::MSG_BASE + mainwin::PAGES.len()).contains(&wp) => {
                    mainwin::create(wp - mainwin::MSG_BASE);
                }
                ID_STATS => { with_app(|a| a.open_stats()); }
                ID_SETTINGS => settings::open(0),
                ID_SETTINGS_OV => settings::open(2),
                ID_SETTINGS_LOOK => settings::open(3),
                ID_SETTINGS_PING => settings::open(1),
                _ => {}
            }
            0
        }
        // пункты меню рисуем сами (menu.rs) — без App, он в это время занят
        WM_MEASUREITEM if menu::measure(lp) => 1,
        WM_DRAWITEM if menu::draw(lp) => 1,
        _ if msg != 0 && msg == TASKBAR_CREATED.with(|t| t.get()) => {
            // Проводник перезапустился — заново встраиваемся в новую панель задач
            with_app(|a| {
                a.create_widget();
                a.place();
            });
            0
        }
        // выключение / перезагрузка Windows — сохранить статистику
        WM_QUERYENDSESSION | WM_ENDSESSION => {
            with_app(|a| {
                a.usage.save();
                a.apps_save();
            });
            1
        }
        WM_DISPLAYCHANGE | WM_SETTINGCHANGE => {
            with_app(|a| {
                a.light = taskbar_is_light();
                a.place();
            });
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_DESTROY => {
            with_app(|a| {
                if !a.widget.is_null() {
                    unsafe { DestroyWindow(a.widget) };
                }
                a.usage.save();
                a.apps_save();
                apps::stop();
                for (_, m) in a.mirrors.drain(..) {
                    unsafe { DestroyWindow(m) };
                }
                a.overlay_hide();
                a.ov.fps.stop();
                unsafe {
                    KillTimer(a.hwnd, TIMER_TICK);
                    KillTimer(a.hwnd, TIMER_GUARD);
                }
            });
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// Сбой на уровне Windows (например, обращение к неверной памяти) — записываем, где именно,
/// чтобы по error.log можно было найти причину.
unsafe extern "system" fn crash_logger(info: *mut windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS) -> i32 {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleExW};
    let rec = &*(*info).ExceptionRecord;
    let code = rec.ExceptionCode as u32;
    if matches!(code, 0xC000_0005 | 0xC000_00FD | 0xC000_001D | 0xC000_0409 | 0xC000_0374) {
        let addr = rec.ExceptionAddress as usize;
        let mut m: HMODULE = std::ptr::null_mut();
        let mut name = [0u16; 260];
        let mut base = 0usize;
        if GetModuleHandleExW(0x4 | 0x2, addr as *const u16, &mut m) != 0 {
            GetModuleFileNameW(m, name.as_mut_ptr(), 260);
            base = m as usize;
        }
        let module = from_w(&name);
        let module = module.rsplit('\\').next().unwrap_or("?");
        log(&format!("СБОЙ Windows 0x{code:08X}: {module}+0x{:X}", addr.wrapping_sub(base)));
    }
    0 // дальше — как обычно
}

fn main() {
    unsafe {
        windows_sys::Win32::System::Diagnostics::Debug::AddVectoredExceptionHandler(1, Some(crash_logger));
    }
    // если что-то пойдёт не так — причина попадёт в error.log, а не просто «программа закрылась»
    std::panic::set_hook(Box::new(|info| {
        let msg = format!("СБОЙ: {info}");
        log(&msg);
        eprintln!("{msg}");
        unsafe {
            MessageBoxW(std::ptr::null_mut(), w(&format!("NetMeter столкнулся с ошибкой и закроется.\n\n{info}\n\n\
                        Подробности — в %APPDATA%\\NetMeter\\error.log")).as_ptr(), w("NetMeter").as_ptr(), MB_ICONERROR);
        }
    }));
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--wait") {
        std::thread::sleep(std::time::Duration::from_millis(1500));
    }
    unsafe {
        // масштаб фиксируется при запуске: виджет не «раздувается», когда игра меняет разрешение
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_SYSTEM_AWARE);
        // права администратора — только при ручном запуске, не при автозапуске (иначе UAC при каждом включении ПК)
        let cfg0 = Config::load();
        if cfg0.b("admin") && !is_admin() && !args.iter().any(|a| a == "--autostart") && relaunch_as_admin() {
            return;
        }
        kill_other_instances();
        CreateMutexW(std::ptr::null(), 0, w("Local\\NetMeter_single_instance").as_ptr());
        if GetLastError() == ERROR_ALREADY_EXISTS {
            MessageBoxW(std::ptr::null_mut(),
                        w("NetMeter уже запущен — скорее всего, старая версия.\n\nЗакрой её: правой кнопкой по виджету → «Выход», и запусти снова.").as_ptr(),
                        w("NetMeter").as_ptr(), MB_ICONINFORMATION);
            return;
        }

        let inst = GetModuleHandleW(std::ptr::null());
        for (name, proc_) in [("NetMeterHost", wndproc as unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT),
                              ("NetMeterWidget", widget_proc)] {
            let class = w(name);
            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(proc_),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: inst,
                hIcon: LoadIconW(inst, 1 as *const u16),
                hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
                hbrBackground: std::ptr::null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: class.as_ptr(),
            };
            RegisterClassW(&wc);
        }
        // невидимое главное окно (никогда не показывается)
        let hwnd = CreateWindowExW(WS_EX_TOOLWINDOW, w("NetMeterHost").as_ptr(), w("NetMeter").as_ptr(), WS_POPUP,
                                   0, 0, 0, 0, std::ptr::null_mut(), std::ptr::null_mut(), inst, std::ptr::null());
        if hwnd.is_null() {
            log("CreateWindowExW failed");
            return;
        }
        let tc = RegisterWindowMessageW(w("TaskbarCreated").as_ptr());
        TASKBAR_CREATED.with(|t| t.set(tc));
        // от имени администратора Windows иначе не пропустит это сообщение от Проводника
        ChangeWindowMessageFilterEx(hwnd, tc, MSGFLT_ALLOW, std::ptr::null_mut());
        // GDI+ — для сглаженных графиков в окне статистики
        let mut gp_token = 0usize;
        let gp_in = windows_sys::Win32::Graphics::GdiPlus::GdiplusStartupInput {
            GdiplusVersion: 1, DebugEventCallback: 0, SuppressBackgroundThread: 0, SuppressExternalCodecs: 0,
        };
        windows_sys::Win32::Graphics::GdiPlus::GdiplusStartup(&mut gp_token, &gp_in, std::ptr::null_mut());
        if let (Some(a), Some(d)) = (std::env::args().nth(1), std::env::args().nth(2)) {
            if a == "--banner-shot" {
                crate::banner::shots(&d);
                return;
            }
        }
        let light = taskbar_is_light();
        if !light {
            enable_dark_menus(hwnd);
        }

        let mut cfg = Config::load();
        // первый запуск новой версии: на виджете только скорость и трафик, оверлей выключен
        // (даже если в настройках старой версии он был включён) — всё включается в настройках
        if !cfg.b("v2_first_run_done") {
            cfg.set("overlay", json!(false));
            cfg.set("widget_ping", json!(false));
            cfg.set("v2_first_run_done", json!(true));
        }
        // поправки пинга, подогнанные под старый способ замера (1 пакет раз в 2 с), теперь неточные —
        // один раз сбрасываем к стандартной
        if !cfg.b("offsets_v2") {
            cfg.set("ping_offsets", json!({}));
            cfg.set("ping_offset", json!(0));
            cfg.set("offsets_v2", json!(true));
        }
        let ov_on = cfg.b("overlay");
        // оверлей при запуске скрыт — показывается по сочетанию клавиш (если не выбрано иначе)
        let ov_start = cfg.b("ov_show_on_start");
        // тема: при первом запуске — по дате, дальше — выбранная
        if cfg.s("theme").is_empty() {
            cfg.set("theme", json!(theme::by_date(today())));
        }
        i18n::init(&cfg.s("lang"));
        theme::set_custom(cfg.f("custom_bg").map_or(0x1e2230, |v| v as u32), cfg.f("custom_acc").map_or(0x7c4dff, |v| v as u32));
        style::set(&cfg.s("ui_style"));
        let theme_now = theme::get(&cfg.s("theme"));
        let wt = if matches!(theme_now.key, "light" | "custom") { theme_now } else { style::get().theme.as_ref().unwrap_or(theme_now) };
        theme::set_light(theme::is_light(wt.bg));
        ui::set_palette(wt.bg, wt.card, wt.btn, wt.icon);
        let target = { let t = cfg.s("target"); if t.is_empty() { "sto".to_string() } else { t } };
        let mut app = App {
            hwnd,
            widget: std::ptr::null_mut(),
            embedded: false,
            embed_failed: std::cell::Cell::new(false),
            tray: std::ptr::null_mut(),
            cfg,
            usage: Usage::load(),
            ping: ping::start(target),
            last: net::read_counters(),
            last_t: Instant::now(),
            down: 0.0,
            up: 0.0,
            tick_n: 0,
            hidden: false,
            light,
            scale: GetDpiForSystem() as f64 / 96.0,
            font: std::ptr::null_mut(),
            font_b: std::ptr::null_mut(),
            font_sym: std::ptr::null_mut(),
            sym_w: 0,
            zw: 0,
            rec: (false, false),
            rw: 0,
            theme: theme_now,
            w: 100,
            h: 30,
            col_icon: 10,
            col_val: 60,
            line_h: 15,
            cur_off: 0,
            edge: "bottom",
            pos: (0, 0),
            tray_rect: None,
            screen: (0, 0),
            drag: None,
            stats: None,
            spd_hist: VecDeque::new(),
            speed: Arc::new(Mutex::new(net::SpeedTest::default())),
            ext_ip: Arc::new(Mutex::new(None)),
            zapret: (false, false),
            zapret_t: None,
            ext_ip_t: None,
            zapret_was: false,
            netinfo: stats::NetInfo::default(),
            ov: overlay::Overlay::new(ov_on && ov_start),
            auto: autogame::Auto::default(),
            mirrors: Vec::new(),
            apps: apps::Apps::default(),
            upd: Default::default(),
            lan: lan::Lan::default(),
        };
        app.make_fonts();
        app.update_shortcut(false);
        app.create_widget();
        app.place();
        APP.with(|a| *a.borrow_mut() = Some(app));

        SetTimer(hwnd, TIMER_TICK, 1000, None);
        SetTimer(hwnd, TIMER_GUARD, 250, None);
        SetTimer(hwnd, TIMER_OVERLAY, 250, None); // оверлей — 4 раза в секунду
        SetTimer(hwnd, TIMER_HOTKEY, 40, None);
        if let Some(t) = args.iter().find_map(|a| a.strip_prefix("--open=")) {
            let id = match t { "settings" => ID_SETTINGS, "stats" => ID_STATS, "find" => ID_FINDGAME, _ => 0 };
            PostMessageW(hwnd, WM_APP_FORM, id, 0);
        }

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// Когда включился компьютер (секунды Unix) — по нему узнаём, не обнулились ли счётчики адаптеров.
fn boot_time() -> u64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let up = unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() } / 1000;
    now.saturating_sub(up)
}
