//! Окно «Статистика и графики»: пинг, скорость, серверы CS2, трафик, дни, сеть, тест скорости.
//! Всё рисуется вручную (GDI + GDI+ для сглаженных графиков) в стиле Python-версии.

use std::time::Instant;

use serde_json::json;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Graphics::GdiPlus as gp;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::ping::{region_name, Status};
use crate::util::*;
use crate::{net, with_app, App};

// ---------------------------------------------------------------- цвета (0xRRGGBB)

const FG: u32 = 0xf2f2f2;
const DIM: u32 = 0x9a9a9a;
const C_DOWN: u32 = 0x4fc3f7;
const C_UP: u32 = 0xffb74d;
const C_GOOD: u32 = 0x81c784;
const C_MID: u32 = 0xfff176;
const C_BAD: u32 = 0xe57373;
const C_PING_LINE: u32 = 0x80cbc4;
const C_AREA: u32 = 0x1b3a4a;
const C_SEL: u32 = 0x2b3a2e;
const C_BTN_GREEN: u32 = 0x2e7d32;
const C_BTN_GREEN_OFF: u32 = 0x24452a;

fn cref(c: u32) -> COLORREF {
    ((c & 0xff) << 16) | (c & 0xff00) | ((c >> 16) & 0xff)
}

fn argb(c: u32) -> u32 {
    0xff00_0000 | c
}

fn ping_col(ms: f64) -> u32 {
    if ms < 60.0 { C_GOOD } else if ms < 120.0 { C_MID } else { C_BAD }
}

// ---------------------------------------------------------------- даты

fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y } as i64;
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> Date {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = (yoe + era * 400) as i32 + if m <= 2 { 1 } else { 0 };
    Date { y, m, d }
}

pub fn add_days_pub(d: Date, n: i64) -> Date {
    add_days(d, n)
}

fn add_days(d: Date, n: i64) -> Date {
    civil_from_days(days_from_civil(d.y, d.m, d.d) + n)
}

fn days_in_month(y: i32, m: u32) -> u32 {
    let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    (days_from_civil(ny, nm, 1) - days_from_civil(y, m, 1)) as u32
}

// ---------------------------------------------------------------- состояние окна

#[derive(Clone, PartialEq)]
pub enum Hit {
    Region(String),
    Limit,
    SpeedTest,
    Units,
    CopyIp,
    CloseApp,
    ResetStats,
    FlushDns,
    Apps,
    Settings,
    Nav(u8),
}

struct Fonts {
    norm: HFONT,
    bold: HFONT,
    big: HFONT,
    mid: HFONT,
    small: HFONT,
}

/// Сеть: (адаптер, канал, локальный IP), обновляется раз в 5 секунд.
impl Drop for Fonts {
    fn drop(&mut self) {
        unsafe {
            for f in [self.norm, self.bold, self.big, self.mid, self.small] {
                if !f.is_null() { DeleteObject(f); }
            }
        }
    }
}

pub struct NetInfo {
    pub at: Option<Instant>,
    pub nic: String,
    pub link: String,
    pub ip: String,
}

impl Default for NetInfo {
    fn default() -> Self {
        NetInfo { at: None, nic: "—".into(), link: "—".into(), ip: "—".into() }
    }
}

fn font(px_pt: f64, scale: f64, bold: bool) -> HFONT {
    unsafe {
        let px = -((px_pt * scale * 96.0 / 72.0).round() as i32);
        let face = crate::style::face(bold);
        CreateFontW(px, 0, 0, 0, crate::style::weight(bold), 0, 0, 0, 1, 0, 0, 5, 0, w(face).as_ptr())
    }
}

// ---------------------------------------------------------------- рисование: мелочи

struct Pen<'a> {
    dc: HDC,
    fonts: &'a Fonts,
}

#[derive(Clone, Copy)]
enum F {
    Norm,
    Bold,
    Big,
    Mid,
    Small,
}

impl<'a> Pen<'a> {
    fn f(&self, f: F) -> HFONT {
        match f {
            F::Norm => self.fonts.norm,
            F::Bold => self.fonts.bold,
            F::Big => self.fonts.big,
            F::Mid => self.fonts.mid,
            F::Small => self.fonts.small,
        }
    }
    fn line_h(&self, f: F) -> i32 {
        unsafe {
            SelectObject(self.dc, self.f(f));
            let mut tm: TEXTMETRICW = std::mem::zeroed();
            GetTextMetricsW(self.dc, &mut tm);
            tm.tmHeight
        }
    }
    fn tw(&self, f: F, t: &str) -> i32 {
        let t = &*crate::i18n::tr(t);
        unsafe {
            SelectObject(self.dc, self.f(f));
            let wt: Vec<u16> = t.encode_utf16().chain(std::iter::once(0)).collect();
            let mut sz = SIZE { cx: 0, cy: 0 };
            GetTextExtentPoint32W(self.dc, wt.as_ptr(), (wt.len() - 1) as i32, &mut sz);
            sz.cx
        }
    }
    /// Текст: align 0 — слева от x, 1 — справа до x, 2 — по центру x. Возвращает ширину.
    fn text(&self, x: i32, y: i32, t: &str, f: F, col: u32, align: u8) -> i32 {
        let t = &*crate::i18n::tr(t);
        unsafe {
            let tw = self.tw(f, t);
            let x = match align { 1 => x - tw, 2 => x - tw / 2, _ => x };
            SetTextColor(self.dc, cref(crate::theme::fix(col)));
            let wt: Vec<u16> = t.encode_utf16().chain(std::iter::once(0)).collect();
            TextOutW(self.dc, x, y, wt.as_ptr(), (wt.len() - 1) as i32);
            tw
        }
    }
    /// Текст, обрезанный «…» по ширине `maxw` — чтобы ничего не налезало на соседей.
    fn clip(&self, x: i32, y: i32, t: &str, f: F, col: u32, maxw: i32) {
        if maxw <= 0 || t.is_empty() {
            return;
        }
        let t = &*crate::i18n::tr(t);
        unsafe {
            SelectObject(self.dc, self.f(f));
            SetTextColor(self.dc, cref(crate::theme::fix(col)));
            let mut wt: Vec<u16> = t.encode_utf16().chain(std::iter::once(0)).collect();
            let mut rc = RECT { left: x, top: y, right: x + maxw, bottom: y + 400 };
            DrawTextW(self.dc, wt.as_mut_ptr(), (wt.len() - 1) as i32, &mut rc,
                      DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX | DT_LEFT | DT_TOP);
        }
    }

    fn fill(&self, l: i32, t: i32, r: i32, b: i32, col: u32) {
        unsafe {
            let br = CreateSolidBrush(cref(crate::theme::fix_fill(col)));
            let rc = RECT { left: l, top: t, right: r, bottom: b };
            FillRect(self.dc, &rc, br);
            DeleteObject(br);
        }
    }
}

/// Сглаженные линии и заливки через GDI+.
struct Gfx(*mut gp::GpGraphics);

impl Gfx {
    fn new(dc: HDC) -> Gfx {
        let mut g = std::ptr::null_mut();
        unsafe {
            gp::GdipCreateFromHDC(dc, &mut g);
            if !g.is_null() {
                gp::GdipSetSmoothingMode(g, gp::SmoothingModeAntiAlias);
            }
        }
        Gfx(g)
    }
    fn lines(&self, pts: &[gp::PointF], col: u32, width: f32) {
        if self.0.is_null() || pts.len() < 2 {
            return;
        }
        unsafe {
            let mut pen = std::ptr::null_mut();
            gp::GdipCreatePen1(argb(crate::theme::fix(col)), width, gp::UnitPixel, &mut pen);
            gp::GdipSetPenLineJoin(pen, gp::LineJoinRound);
            gp::GdipDrawLines(self.0, pen, pts.as_ptr(), pts.len() as i32);
            gp::GdipDeletePen(pen);
        }
    }
    fn polygon(&self, pts: &[gp::PointF], col: u32) {
        if self.0.is_null() || pts.len() < 3 {
            return;
        }
        unsafe {
            let mut br = std::ptr::null_mut();
            gp::GdipCreateSolidFill(argb(crate::theme::fix(col)), &mut br);
            gp::GdipFillPolygon(self.0, br as *mut gp::GpBrush, pts.as_ptr(), pts.len() as i32, gp::FillModeAlternate);
            gp::GdipDeleteBrush(br as *mut gp::GpBrush);
        }
    }
}

impl Drop for Gfx {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { gp::GdipDeleteGraphics(self.0) };
        }
    }
}

fn nice_max(v: f64) -> f64 {
    if v <= 0.0 {
        return 1.0;
    }
    let e = 10f64.powf(v.log10().floor());
    for m in [1.0, 1.5, 2.0, 2.5, 3.0, 4.0, 5.0, 6.0, 8.0, 10.0] {
        if v <= m * e {
            return m * e;
        }
    }
    10.0 * e
}

fn pf(x: f64, y: f64) -> gp::PointF {
    gp::PointF { X: x as f32, Y: y as f32 }
}

// ---------------------------------------------------------------- App: окно статистики

impl App {
    pub fn open_stats(&mut self) {
        crate::mainwin::open(crate::mainwin::P_OVERVIEW);
    }

    /// Внешний IP — один раз за запуск, в фоне (повтор, если не получилось).
    pub(crate) fn fetch_ext_ip(&mut self) {
        if self.ext_ip.lock().unwrap().is_some() || self.ext_ip_t.map_or(false, |t| t.elapsed().as_secs() < 30) {
            return;
        }
        self.ext_ip_t = Some(Instant::now());
        let ip = self.ext_ip.clone();
        std::thread::spawn(move || {
            if let Some(b) = net::https_get("api.ipify.org", "/") {
                let s = String::from_utf8_lossy(&b).trim().to_string();
                if !s.is_empty() && s.len() < 64 {
                    *ip.lock().unwrap() = Some(s);
                }
            }
        });
    }

    /// Для главного окна новых интерфейсов: внешний и локальный IP, адаптер.
    pub fn refresh_net_info(&mut self) {
        self.fetch_ext_ip();
        self.net_info();
    }

    pub fn start_speedtest(&mut self) {
        if self.speed.lock().unwrap().running {
            return;
        }
        self.speed.lock().unwrap().running = true;
        let st = self.speed.clone();
        std::thread::spawn(move || net::speedtest(st));
    }

    fn net_info(&mut self) {
        if self.netinfo.at.map_or(false, |t| t.elapsed().as_secs() < 5) {
            return;
        }
        let mut ni = NetInfo { at: Some(Instant::now()), ..Default::default() };
        if let Some((name, speed)) = net::main_adapter() {
            ni.nic = name;
            if speed > 0 {
                ni.link = if speed >= 1_000_000_000 {
                    format!("{:.1} Гбит/с", speed as f64 / 1e9)
                } else {
                    format!("{} Мбит/с", speed / 1_000_000)
                };
            }
        }
        if let Some(ip) = net::local_ip() {
            ni.ip = ip;
        }
        self.netinfo = ni;
    }

    fn sum(&self, pred: impl Fn(&str) -> bool) -> (f64, f64) {
        let (mut rx, mut tx) = (0.0, 0.0);
        if let Some(m) = self.usage.v["days"].as_object() {
            for (k, d) in m {
                if pred(k) {
                    rx += d.get(0).and_then(|x| x.as_f64()).unwrap_or(0.0);
                    tx += d.get(1).and_then(|x| x.as_f64()).unwrap_or(0.0);
                }
            }
        }
        (rx, tx)
    }

}

fn fmt_gb(v: f64) -> String {
    if v.fract() == 0.0 { format!("{v:.0}") } else { format!("{v}") }
}

// ---------------------------------------------------------------- действия (вне заимствования App)

fn msg(hwnd: HWND, text: &str, flags: MESSAGEBOX_STYLE) -> i32 {
    unsafe { MessageBoxW(hwnd, w(text).as_ptr(), w("NetMeter").as_ptr(), flags) }
}

fn limit_menu(hwnd: HWND, cur: f64) -> Option<f64> {
    const PRESETS: &[f64] = &[0.0, 10.0, 25.0, 50.0, 100.0, 200.0, 300.0, 500.0, 1000.0];
    unsafe {
        let m = CreatePopupMenu();
        for (i, v) in PRESETS.iter().enumerate() {
            let label = if *v == 0.0 { "Без лимита".to_string() } else if *v >= 1000.0 { "1 ТБ".to_string() } else { format!("{v:.0} ГБ") };
            let fl = if (cur - v).abs() < 0.001 { MF_STRING | MF_CHECKED } else { MF_STRING };
            AppendMenuW(m, fl, i + 1, w(&label).as_ptr());
        }
        if cur > 0.0 && !PRESETS.iter().any(|v| (cur - v).abs() < 0.001) {
            AppendMenuW(m, MF_SEPARATOR, 0, std::ptr::null());
            AppendMenuW(m, MF_STRING | MF_CHECKED | MF_GRAYED, 99, w(&format!("Сейчас: {} ГБ", fmt_gb(cur))).as_ptr());
        }
        AppendMenuW(m, MF_SEPARATOR, 0, std::ptr::null());
        AppendMenuW(m, MF_STRING, 50, w("Своё значение…").as_ptr());
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd, std::ptr::null());
        if cmd == 50 {
            PostMessageW(hwnd, WM_NULL, 0, 0);
            DestroyMenu(m);
            crate::game::open_custom_limit();
            return None;
        }
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(m);
        if cmd >= 1 && (cmd as usize) <= PRESETS.len() { Some(PRESETS[cmd as usize - 1]) } else { None }
    }
}

pub(crate) fn on_click(hwnd: HWND, hit: Hit) {
    match hit {
        Hit::Region(code) => {
            with_app(|a| a.set_target(&code));
        }
        Hit::Apps => crate::apps::open_window(),
        Hit::Settings => { with_app(|a| a.post_form(crate::ID_SETTINGS)); }
        Hit::Nav(i) => match i {
            0 => {}
            1 => { with_app(|a| a.post_form(crate::ID_SETTINGS_PING)); }
            2 => crate::apps::open_window(),
            3 => { with_app(|a| a.post_form(crate::ID_SETTINGS_OV)); }
            4 => crate::lan::open_window(),
            _ => { with_app(|a| a.post_form(crate::ID_SETTINGS)); }
        },
        Hit::Limit => {
            let cur = with_app(|a| a.cfg.f("month_limit_gb").unwrap_or(0.0)).unwrap_or(0.0);
            if let Some(v) = limit_menu(hwnd, cur) {
                with_app(|a| a.cfg.set("month_limit_gb", json!(v)));
            }
        }
        Hit::SpeedTest => {
            crate::speedwin::open_window();
            with_app(|a| a.start_speedtest());
        }
        Hit::Units => {
            with_app(|a| {
                let b = !a.cfg.b("bits");
                a.cfg.set("bits", json!(b));
            });
        }
        Hit::CopyIp => {
            if let Some(Some(ip)) = with_app(|a| a.ext_ip.lock().unwrap().clone()) {
                if copy_text(&ip) {
                    msg(hwnd, &format!("Внешний IP скопирован:\n{ip}"), MB_ICONINFORMATION);
                }
            }
        }
        Hit::CloseApp => {
            if msg(hwnd, "Закрыть NetMeter полностью?\nВиджет пропадёт с панели задач до следующего запуска.",
                   MB_YESNO | MB_ICONQUESTION) != IDYES {
                return;
            }
            if let Some(h) = with_app(|a| a.hwnd) {
                unsafe { PostMessageW(h, WM_CLOSE, 0, 0) };
            }
        }
        Hit::ResetStats => {
            if msg(hwnd, "Удалить всю статистику трафика, включая данные по программам?\nЭто нельзя отменить.", MB_YESNO | MB_ICONWARNING) == IDYES {
                with_app(|a| {
                    a.usage.v = json!({"days": {}, "peaks": {}, "reset_time": crate::history::now()});
                    a.last = crate::net::read_counters();
                    a.last_t = std::time::Instant::now();
                    a.usage.remember(&a.last, crate::boot_time());
                    a.usage.save();
                    a.reset_apps();
                });
            }
        }
        Hit::FlushDns => {
            let hw = hwnd as isize;
            std::thread::spawn(move || {
                let ok = run_hidden("ipconfig", &["/flushdns"]);
                msg(hw as HWND, if ok { "Кэш DNS очищен." } else { "Не удалось очистить кэш DNS." }, MB_ICONINFORMATION);
            });
        }
    }
    unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
    with_app(|a| a.render());
}

/// Цвета карточек в стиле интерфейса: (загрузка, отдача, пинг, трафик).
fn dash_cols(key: &str) -> (u32, u32, u32, u32) {
    match key {
        "neon" => (0x00e5ff, 0xff2bd6, 0x39ff7a, 0xa85cff),
        "terminal" => (0x89ddff, 0xff9e64, 0x9ece6a, 0xbb9af7),
        "hud" => (0xff8a1f, 0xa6adb7, 0x4cd964, 0xff8a1f),
        _ => (0x5fb4ff, 0xffb36b, 0x7fd18b, 0x5fb4ff),
    }
}

const NAV: [&str; 6] = ["Обзор", "Пинг", "Трафик", "Оверлей", "Кто в сети", "Настройки"];

struct DM {
    ban: i32,
    side: i32,
    top: i32,
    pad: i32,
    gap: i32,
    colw: i32,
    r1: i32,
    r2: i32,
    r3: i32,
    r4: i32,
    r5: i32,
}

impl App {
    fn dash_metrics(&self) -> DM {
        let s = |v: f64| self.s(v);
        let key = crate::style::get().key;
        let side_nav = key == "graphite";
        DM {
            ban: if self.theme.festive() { s(64.0) } else { 0 },
            side: if side_nav { s(190.0) } else { 0 },
            top: if side_nav { 0 } else { s(50.0) },
            pad: s(18.0),
            gap: s(14.0),
            colw: s(300.0),
            r1: s(112.0),
            r2: s(170.0),
            r3: s(170.0),
            r4: s(76.0),
            r5: s(44.0),
        }
    }

    fn dash_size(&self) -> (i32, i32) {
        let m = self.dash_metrics();
        let w = m.side + 2 * m.pad + 3 * m.colw + 2 * m.gap;
        let h = m.ban + m.top + 2 * m.pad + m.r1 + m.r2 + m.r3 + m.r4 + m.r5 + 4 * m.gap;
        (w, h)
    }

    /// Карточка в стиле интерфейса; возвращает y, с которого начинается содержимое.
    fn dash_card(&self, p: &Pen, x: i32, y: i32, w: i32, h: i32, title: &str, col: u32) -> i32 {
        let s = |v: f64| self.s(v);
        let st = crate::style::get();
        let th = self.wt();
        let title = crate::style::title(&crate::i18n::tr(title));
        let (cpx, cpy) = (s(16.0), s(12.0));
        match st.key {
            "neon" => {
                rrect(p.dc, x, y, x + w, y + h, s(4.0), None, Some(mix(col, th.bg, 0.55)));
                p.clip(x + cpx, y + cpy, &title, F::Small, col, w - 2 * cpx);
                y + cpy + p.line_h(F::Small) + s(6.0)
            }
            "terminal" => {
                let ly = y + p.line_h(F::Bold) / 2;
                rrect(p.dc, x, ly, x + w, y + h, s(6.0), None, Some(mix(col, th.bg, 0.45)));
                let tw = p.tw(F::Bold, &title).min(w - s(40.0));
                p.fill(x + s(12.0), ly - 1, x + s(20.0) + tw, ly + 2, th.bg);
                p.clip(x + s(16.0), y, &title, F::Bold, col, tw + 2);
                y + p.line_h(F::Bold) + s(6.0)
            }
            "hud" => {
                p.fill(x, y, x + w, y + h, th.card);
                p.fill(x, y, x + s(4.0), y + h, col);
                p.clip(x + cpx + s(2.0), y + cpy, &title, F::Bold, 0xa6adb7, w - 2 * cpx);
                y + cpy + p.line_h(F::Bold) + s(4.0)
            }
            _ => {
                rrect(p.dc, x, y, x + w, y + h, s(10.0), Some(th.card), None);
                p.clip(x + cpx, y + cpy, &title, F::Norm, DIM, w - 2 * cpx);
                y + cpy + p.line_h(F::Norm) + s(4.0)
            }
        }
    }

    /// График: линия (или столбики у «Терминала») по значениям, None — пропуск.
    fn dash_graph(&self, p: &Pen, g: &Gfx, x: i32, y: i32, w: i32, h: i32, data: &[Option<f64>], n: usize,
                  vmax: f64, col: u32, area: bool) {
        let bars = crate::style::get().key == "terminal";
        let th = self.wt();
        for k in 1..4 {
            let yy = y + h * k / 4;
            p.fill(x, yy, x + w, yy + 1, th.line);
        }
        if bars {
            let cols = 48usize.min(n);
            let per = (n as f64 / cols as f64).max(1.0);
            let bw = w as f64 / cols as f64;
            let off = n.saturating_sub(data.len());
            for c in 0..cols {
                let (a, b) = ((c as f64 * per) as usize, (((c + 1) as f64 * per) as usize).min(n));
                let vals: Vec<f64> = (a..b).filter_map(|i| i.checked_sub(off).and_then(|j| data.get(j)).copied().flatten()).collect();
                if vals.is_empty() {
                    continue;
                }
                let v = vals.iter().cloned().fold(0.0, f64::max);
                let hh = ((v / vmax).min(1.0) * (h - 2) as f64) as i32;
                let bx = x + (c as f64 * bw) as i32;
                let c2 = if v / vmax > 0.75 { 0xe0af68 } else { col };
                p.fill(bx + 1, y + h - hh, bx + (bw as i32 - 1).max(2), y + h, c2);
            }
            return;
        }
        let step = w as f64 / (n.max(2) - 1) as f64;
        let off = n.saturating_sub(data.len());
        let mut pts: Vec<gp::PointF> = Vec::new();
        let mut segs: Vec<Vec<gp::PointF>> = Vec::new();
        for (i, v) in data.iter().enumerate() {
            let xx = x as f64 + (off + i) as f64 * step;
            match v {
                None => {
                    if pts.len() > 1 {
                        segs.push(std::mem::take(&mut pts));
                    }
                    pts.clear();
                }
                Some(v) => pts.push(pf(xx, y as f64 + h as f64 - 2.0 - (v / vmax).min(1.0) * (h as f64 - 6.0))),
            }
        }
        if pts.len() > 1 {
            segs.push(pts);
        }
        for sgm in &segs {
            if area {
                let mut poly = vec![pf(sgm[0].X as f64, (y + h) as f64)];
                poly.extend_from_slice(sgm);
                poly.push(pf(sgm[sgm.len() - 1].X as f64, (y + h) as f64));
                g.polygon(&poly, mix(col, th.card, 0.78));
            }
            g.lines(sgm, col, 2.2 * self.scale as f32);
        }
    }

    fn draw_overview(&self, p: &Pen, x0: i32, y0: i32) -> Vec<(RECT, Hit)> {
        let s = |v: f64| self.s(v);
        let m = self.dash_metrics();
        let st = crate::style::get();
        let th = self.wt();
        let (c_down, c_up, c_ping, c_traf) = dash_cols(st.key);
        let bits = self.cfg.b("bits");
        let d = today();
        let g = Gfx::new(p.dc);
        let mut hits: Vec<(RECT, Hit)> = Vec::new();
        let colx = |c: i32| x0 + c * (m.colw + m.gap);
        let span = |n: i32| n * m.colw + (n - 1) * m.gap;
        let mut y = y0;

        // ---------------- ряд 1: загрузка, отдача, пинг ----------------
        let ps = self.ping.lock().unwrap();
        let target = ps.target.clone();
        let is_reg = ps.is_region(&target);
        let po = self.target_offset(&target, is_reg);
        let auto = self.auto_label();
        let pname = auto.clone().map(|l| format!("авто · {l}"))
            .or_else(|| region_name(&target).map(|n| format!("CS2 · {n}")))
            .or_else(|| self.cfg.custom_targets().iter().find(|(_, a)| *a == target).map(|(n, _)| n.clone()))
            .unwrap_or_else(|| target.clone());
        let ping_now = match ps.status { Status::Lost => None, _ => ps.ms.map(|v| (v + po).max(0.0)) };
        let pgraph: Vec<Option<f64>> = ps.graph.iter().map(|v| v.map(|x| (x + po).max(0.0))).collect();
        let loss = ps.loss;
        let method = if ps.status == Status::Ok { format!(" · {}", ps.method) } else { String::new() };
        drop(ps);
        let vals: Vec<f64> = pgraph.iter().filter_map(|v| *v).collect();
        let (mn, mean, mx, jit) = if vals.is_empty() { (0.0, 0.0, 0.0, 0.0) } else {
            let mean = vals.iter().sum::<f64>() / vals.len() as f64;
            let jit = if vals.len() > 1 { vals.windows(2).map(|w| (w[0] - w[1]).abs()).sum::<f64>() / (vals.len() - 1) as f64 } else { 0.0 };
            (vals.iter().cloned().fold(f64::MAX, f64::min), mean, vals.iter().cloned().fold(f64::MIN, f64::max), jit)
        };
        let peaks = &self.usage.v["peaks"][d.iso()];
        let pk_d = peaks.get(0).and_then(|x| x.as_f64()).unwrap_or(0.0);
        let pk_u = peaks.get(1).and_then(|x| x.as_f64()).unwrap_or(0.0);
        let bright = |c: u32| if matches!(st.key, "neon" | "terminal") { mix(c, 0xffffff, 0.75) } else { c };
        let big = |x: i32, y: i32, v: &str, unit: &str, col: u32| {
            let w1 = p.text(x, y, v, F::Big, col, 0);
            p.text(x + w1 + s(6.0), y + p.line_h(F::Big) - p.line_h(F::Norm) - s(4.0), unit, F::Norm, DIM, 0);
        };
        let split = |t: String| -> (String, String) {
            match t.rsplit_once(' ') { Some((a, b)) => (a.to_string(), b.to_string()), None => (t, String::new()) }
        };
        for (c, (title, val, sub, col)) in [
            ("Загрузка ↓", fmt_speed(self.down, bits), format!("пик сегодня {}", fmt_speed(pk_d, bits)), c_down),
            ("Отдача ↑", fmt_speed(self.up, bits), format!("пик сегодня {}", fmt_speed(pk_u, bits)), c_up),
        ].into_iter().enumerate() {
            let cy = self.dash_card(p, colx(c as i32), y, m.colw, m.r1, title, col);
            let (v, u) = split(val);
            big(colx(c as i32) + s(16.0), cy, &v, &u, bright(col));
            p.clip(colx(c as i32) + s(16.0), y + m.r1 - s(12.0) - p.line_h(F::Small), &sub, F::Small, DIM, m.colw - s(32.0));
        }
        {
            let cy = self.dash_card(p, colx(2), y, m.colw, m.r1, &format!("Пинг · {pname}"), c_ping);
            match ping_now {
                Some(v) => big(colx(2) + s(16.0), cy, &crate::ping::reading(v, po), "мс", ping_col(v)),
                None => { p.text(colx(2) + s(16.0), cy, "нет ответа", F::Big, C_BAD, 0); }
            }
            p.clip(colx(2) + s(16.0), y + m.r1 - s(12.0) - p.line_h(F::Small),
                   &format!("джиттер {jit:.1} мс · потери {loss:.0}%{method}"), F::Small, DIM, m.colw - s(32.0));
        }
        y += m.r1 + m.gap;

        // ---------------- ряд 2: график пинга + трафик ----------------
        {
            let w = span(2);
            let cy = self.dash_card(p, colx(0), y, w, m.r2, "Пинг — последние 300 замеров", c_ping);
            let info = if vals.is_empty() { String::new() } else {
                format!("мин {mn:.0} · сред {mean:.0} · макс {mx:.0}")
            };
            p.text(colx(0) + w - s(16.0), y + s(12.0), &info, F::Small, DIM, 1);
            let vmax = if vals.is_empty() { 100.0 } else { nice_max(mx * 1.2) };
            self.dash_graph(p, &g, colx(0) + s(16.0), cy + s(4.0), w - s(32.0), y + m.r2 - cy - s(18.0), &pgraph, 300, vmax, c_ping, false);
        }
        {
            let x = colx(2);
            let cy = self.dash_card(p, x, y, m.colw, m.r2, "Трафик Σ", c_traf);
            let ym = d.ym();
            let today_s = d.iso();
            let (tr, tt) = self.sum(|k| k == today_s);
            let (mr, mt) = self.sum(|k| k.starts_with(&ym));
            let lh = p.line_h(F::Norm) + s(6.0);
            let xr = x + m.colw - s(16.0);
            p.text(x + s(16.0), cy, "Сегодня", F::Norm, FG, 0);
            p.text(xr, cy, &fmt_size(tr + tt), F::Bold, FG, 1);
            p.text(x + s(16.0), cy + lh, "Месяц", F::Norm, FG, 0);
            p.text(xr, cy + lh, &fmt_size(mr + mt), F::Bold, FG, 1);
            let month = mr + mt;
            let lim_gb = self.cfg.f("month_limit_gb").unwrap_or(0.0);
            let by = cy + 2 * lh + s(6.0);
            let bw = m.colw - s(32.0);
            if st.key == "terminal" {
                let n = 24;
                let frac = if lim_gb > 0.0 { (month / (lim_gb * 1024f64.powi(3))).min(1.0) } else { 0.0 };
                for i in 0..n {
                    let bx = x + s(16.0) + i * bw / n;
                    let on = (i as f64) < frac * n as f64;
                    let t = i as f64 / n as f64;
                    let c = if !on { th.line } else if t < 0.5 { 0x9ece6a } else if t < 0.8 { 0xe0af68 } else { 0xf7768e };
                    p.fill(bx, by, bx + bw / n - s(2.0), by + s(10.0), c);
                }
            } else {
                rrect(p.dc, x + s(16.0), by, x + s(16.0) + bw, by + s(8.0), s(4.0), Some(th.line), None);
                if lim_gb > 0.0 {
                    let frac = (month / (lim_gb * 1024f64.powi(3))).min(1.0);
                    let col = if frac >= 1.0 { C_BAD } else if frac >= 0.9 { 0xffb74d } else { c_traf };
                    let fw = ((bw as f64 * frac) as i32).max(s(8.0));
                    rrect(p.dc, x + s(16.0), by, x + s(16.0) + fw, by + s(8.0), s(4.0), Some(col), None);
                }
            }
            let ty = by + s(18.0);
            let txt = if lim_gb > 0.0 {
                let left = days_in_month(d.y, d.m) - d.d + 1;
                format!("{} из {} ГБ · до конца месяца {} дн.", fmt_size(month), fmt_gb(lim_gb), left)
            } else {
                "лимит на месяц не задан".to_string()
            };
            p.clip(x + s(16.0), ty, &txt, F::Small, DIM, bw);
            let lt = "изменить лимит";
            let lw = p.tw(F::Small, lt);
            p.text(x + s(16.0), ty + p.line_h(F::Small) + s(4.0), lt, F::Small, st.accent, 0);
            hits.push((RECT { left: x + s(12.0), top: ty + p.line_h(F::Small), right: x + s(20.0) + lw, bottom: ty + 2 * p.line_h(F::Small) + s(8.0) }, Hit::Limit));
            let at = "по программам →";
            let aw = p.tw(F::Bold, at);
            let ay = y + m.r2 - s(14.0) - p.line_h(F::Bold);
            p.text(x + s(16.0), ay, at, F::Bold, st.accent, 0);
            hits.push((RECT { left: x + s(12.0), top: ay - s(4.0), right: x + s(20.0) + aw, bottom: ay + p.line_h(F::Bold) + s(4.0) }, Hit::Apps));
        }
        y += m.r2 + m.gap;

        // ---------------- ряд 3: скорость + по дням ----------------
        {
            let w = span(2);
            let cy = self.dash_card(p, colx(0), y, w, m.r3, "Скорость — последние 2 минуты", c_down);
            p.text(colx(0) + w - s(16.0), y + s(12.0), "↓ загрузка · ↑ отдача", F::Small, DIM, 1);
            let data: Vec<(f64, f64)> = self.spd_hist.iter().cloned().collect();
            let vmax = speed_scale(&data);
            let down: Vec<Option<f64>> = data.iter().map(|v| Some(v.0)).collect();
            let up: Vec<Option<f64>> = data.iter().map(|v| Some(v.1)).collect();
            let (gx, gy, gw, gh) = (colx(0) + s(16.0), cy + s(4.0), w - s(32.0), y + m.r3 - cy - s(18.0));
            self.dash_graph(p, &g, gx, gy, gw, gh, &down, 120, vmax, c_down, true);
            if st.key != "terminal" {
                self.dash_graph(p, &g, gx, gy, gw, gh, &up, 120, vmax, c_up, false);
            }
            p.text(gx + s(4.0), gy + s(2.0), &fmt_speed(vmax, bits), F::Small, DIM, 0);
        }
        {
            let x = colx(2);
            let cy = self.dash_card(p, x, y, m.colw, m.r3, "По дням — 14 дней", c_traf);
            let days: Vec<Date> = (0..14).map(|i| add_days(d, i - 13)).collect();
            let vals: Vec<(f64, f64)> = days.iter().map(|dd| {
                let v = &self.usage.v["days"][dd.iso()];
                (v.get(0).and_then(|x| x.as_f64()).unwrap_or(0.0), v.get(1).and_then(|x| x.as_f64()).unwrap_or(0.0))
            }).collect();
            let vmax = vals.iter().map(|(r, t)| r + t).fold(1.0, f64::max);
            let (gx, gw) = (x + s(16.0), m.colw - s(32.0));
            let yb = y + m.r3 - s(14.0) - p.line_h(F::Small) - s(4.0);
            let avail = (yb - cy - s(6.0)) as f64;
            let bw = gw as f64 / 14.0;
            for (i, (dd, (r, t))) in days.iter().zip(vals.iter()).enumerate() {
                let b0 = gx + (i as f64 * bw + bw * 0.18) as i32;
                let b1 = gx + ((i + 1) as f64 * bw - bw * 0.18) as i32;
                let hr = (r / vmax * avail) as i32;
                let ht = (t / vmax * avail) as i32;
                if r + t > 0.0 {
                    p.fill(b0, yb - hr, b1, yb, c_down);
                    p.fill(b0, yb - hr - ht, b1, yb - hr, c_up);
                } else {
                    p.fill(b0, yb - s(2.0), b1, yb, th.line);
                }
                if i % 2 == 1 || *dd == d {
                    p.text((b0 + b1) / 2, yb + s(4.0), &format!("{:02}", dd.d), F::Small, if *dd == d { FG } else { DIM }, 2);
                }
            }
            p.text(x + m.colw - s(16.0), y + s(12.0), &format!("макс. {}", fmt_size(vmax)), F::Small, DIM, 1);
        }
        y += m.r3 + m.gap;

        // ---------------- ряд 4: программы ----------------
        {
            let w = span(3);
            let today_s = d.iso();
            let report = self.app_report(0, true, |k| k == today_s);
            let source = if report.windows { "Windows" } else { "NetMeter" };
            let (rx, tx) = report.named();
            let total = rx + tx;
            let title = format!("Трафик по программам · сегодня · {source} · {}", fmt_size(total));
            let cy = self.dash_card(p, colx(0), y, w, m.r4, &title, c_traf);
            let rows = report.rows;
            if rows.is_empty() {
                p.clip(colx(0) + s(16.0), cy + s(4.0), &self.apps.status_or("Пока нет данных — NetMeter считает трафик программ с момента запуска."), F::Norm, DIM, w - s(32.0));
            }
            let cwid = (w - s(32.0)) / 4;
            for (i, (name, rx, tx)) in rows.iter().take(4).enumerate() {
                let cx = colx(0) + s(16.0) + i as i32 * cwid;
                p.clip(cx, cy + s(2.0), name, F::Bold, FG, cwid - s(12.0));
                let share = if total > 0.0 { format!(" · {}", crate::apps::share(rx + tx, total)) } else { String::new() };
                p.clip(cx, cy + s(4.0) + p.line_h(F::Bold), &format!("{}{share}", fmt_size(rx + tx)), F::Norm, DIM, cwid - s(12.0));
            }
            hits.push((RECT { left: colx(0), top: y, right: colx(0) + w, bottom: y + m.r4 }, Hit::Apps));
        }
        y += m.r4 + m.gap;

        // ---------------- ряд 5: тест скорости, IP ----------------
        {
            let sp = self.speed.lock().unwrap().clone();
            let bt = "Тест скорости";
            let btw = p.tw(F::Bold, bt) + s(28.0);
            let bh = m.r5 - s(6.0);
            let col = if sp.running { th.btn } else { crate::style::primary() };
            rrect(p.dc, x0, y, x0 + btw, y + bh, if matches!(st.key, "hud") { 0 } else { s(6.0) }, Some(col), None);
            p.text(x0 + btw / 2, y + (bh - p.line_h(F::Bold)) / 2, bt, F::Bold, if sp.running { DIM } else { 0xfffffe }, 2);
            if !sp.running {
                hits.push((RECT { left: x0, top: y, right: x0 + btw, bottom: y + bh }, Hit::SpeedTest));
            }
            let f = |v: Option<f64>| match v {
                None => "—".to_string(),
                Some(v) if bits => format!("{v:.1} Мбит/с"),
                Some(v) => format!("{:.1} МБ/с", v / 8.0),
            };
            let line = if sp.running || sp.down.is_some() {
                format!("{}   ↓ {}   ↑ {}   пинг {}", sp.phase, f(sp.down), f(sp.up), sp.ping.map_or("—".into(), |v| format!("{v:.0} мс")))
            } else {
                "через Cloudflare, ~15 сек".to_string()
            };
            let lx = x0 + btw + s(14.0);
            p.clip(lx, y + (bh - p.line_h(F::Norm)) / 2, &line, F::Norm, if sp.err.is_empty() { DIM } else { C_BAD }, s(420.0));
            let ext = self.ext_ip.lock().unwrap().clone();
            let ip = format!("IP {}  ·  {}", ext.as_deref().unwrap_or("…"), self.netinfo.ip);
            let rx = x0 + span(3);
            let iw = p.text(rx, y + (bh - p.line_h(F::Norm)) / 2, &ip, F::Norm, DIM, 1);
            if ext.is_some() {
                hits.push((RECT { left: rx - iw, top: y, right: rx, bottom: y + bh }, Hit::CopyIp));
            }
        }
        hits
    }

    /// Размер сводки (без навигации и шапки).
    pub fn overview_size(&self) -> (i32, i32) {
        let m = self.dash_metrics();
        (3 * m.colw + 2 * m.gap, m.r1 + m.r2 + m.r3 + m.r4 + m.r5 + 4 * m.gap)
    }

    /// Нарисовать сводку в чужой DC (главное окно новых интерфейсов).
    pub fn overview_into(&self, dc: HDC, x: i32, y: i32) -> Vec<(RECT, Hit)> {
        DASH_FONTS.with(|f| {
            let mut f = f.borrow_mut();
            let key = (crate::style::get().key, (self.scale * 100.0) as i32);
            if f.as_ref().map_or(true, |(k, _)| *k != key) {
                *f = Some((key, make_fonts(self.scale)));
            }
            let p = Pen { dc, fonts: &f.as_ref().unwrap().1 };
            unsafe { SetBkMode(dc, TRANSPARENT as i32) };
            self.draw_overview(&p, x, y)
        })
    }

    /// Боковое меню главного окна: логотип, страницы, версия, выход.
    pub fn side_nav_into(&self, dc: HDC, x: i32, y: i32, w: i32, h: i32, sel: usize, pages: &[&str], mouse: Option<(i32, i32)>) -> Vec<(RECT, Hit)> {
        DASH_FONTS.with(|f| {
            let mut f = f.borrow_mut();
            let key = (crate::style::get().key, (self.scale * 100.0) as i32);
            if f.as_ref().map_or(true, |(k, _)| *k != key) {
                *f = Some((key, make_fonts(self.scale)));
            }
            let p = Pen { dc, fonts: &f.as_ref().unwrap().1 };
            unsafe { SetBkMode(dc, TRANSPARENT as i32) };
            Self::draw_side_nav(self.scale, self.wt(), &p, x, y, w, h, sel, pages, mouse)
        })
    }

    fn draw_side_nav(scale: f64, th: &crate::theme::Theme, p: &Pen, x: i32, y: i32, w: i32, h: i32, sel: usize, pages: &[&str], mouse: Option<(i32, i32)>) -> Vec<(RECT, Hit)> {
        let s = |v: f64| (v * scale).round() as i32;
        let st = crate::style::get();
        let light = crate::theme::light();
        let mut hits = Vec::new();
        // белое «загорание» при наведении: фон светлеет, рамка и текст — к белому
        let hot = if light { 0x000000 } else { 0xffffff };
        let hovered = |rc: &RECT| {
            mouse.is_some_and(|(x, y)| x >= rc.left && x < rc.right && y >= rc.top && y < rc.bottom)
        };
        let lit = |rc: &RECT, bg: u32| {
            let strength = if light { 0.07 } else { 0.13 };
            let r = if st.key == "hud" || st.key == "terminal" { 0 } else if st.key == "neon" { s(3.0) } else { s(7.0) };
            rrect(p.dc, rc.left, rc.top, rc.right, rc.bottom, r, Some(mix(bg, hot, strength)), Some(mix(bg, hot, 0.45)));
        };
        let nav_bg = if light { mix(th.bg, 0x000000, 0.04) } else { mix(th.bg, 0x000000, 0.3) };
        p.fill(x, y, x + w, y + h, nav_bg);
        let edge = if st.key == "hud" { st.accent } else { th.line };
        p.fill(x + w - if st.key == "hud" { s(2.0) } else { 1 }, y, x + w, y + h, edge);
        let mut yy = y + s(18.0);
        let bx = x + s(16.0);
        let (brand, bcol) = match st.key {
            "neon" => ("NET//METER", 0xff2bd6),
            "hud" => ("NETMETER", FG),
            "terminal" => ("netmeter", st.accent),
            _ => ("NetMeter", FG),
        };
        if !matches!(st.key, "neon" | "terminal" | "hud") {
            rrect(p.dc, bx, yy, bx + s(24.0), yy + s(24.0), s(6.0), Some(st.accent), None);
            p.text(bx + s(34.0), yy + (s(24.0) - p.line_h(F::Mid)) / 2, brand, F::Mid, bcol, 0);
        } else {
            p.text(bx, yy + (s(24.0) - p.line_h(F::Mid)) / 2, brand, F::Mid, bcol, 0);
        }
        yy += s(44.0);
        let ih = s(34.0);
        for (i, t) in pages.iter().enumerate() {
            let rc = RECT { left: x + s(10.0), top: yy, right: x + w - s(10.0), bottom: yy + ih };
            let on = i == sel;
            let label = match st.key {
                "terminal" => format!("{} {}", i + 1, crate::i18n::tr(t).to_lowercase()),
                "hud" => crate::i18n::tr(t).to_uppercase(),
                _ => crate::i18n::tr(t).into_owned(),
            };
            let hover = hovered(&rc);
            if !on && hover {
                lit(&rc, nav_bg);
            }
            if on {
                match st.key {
                    "hud" => p.fill(rc.left, rc.top, rc.right, rc.bottom, st.accent),
                    "neon" => rrect(p.dc, rc.left, rc.top, rc.right, rc.bottom, s(3.0), Some(mix(0xff2bd6, th.bg, 0.85)), Some(0xff2bd6)),
                    _ => {
                        rrect(p.dc, rc.left, rc.top, rc.right, rc.bottom, s(7.0), Some(if light { mix(th.bg, 0x000000, 0.1) } else { mix(th.card, 0xffffff, 0.05) }), None);
                        p.fill(rc.left + s(4.0), rc.top + s(9.0), rc.left + s(7.0), rc.bottom - s(9.0), st.accent);
                    }
                }
            }
            let col = if on { if st.key == "hud" { 0x111316 } else if st.key == "neon" { if light { 0x8c0b70 } else { 0xffe0f6 } } else { FG } } else if hover { hot } else { DIM };
            p.text(rc.left + s(16.0), rc.top + (ih - p.line_h(F::Norm)) / 2, &label, if on { F::Bold } else { F::Norm }, col, 0);
            hits.push((rc, Hit::Nav(i as u8)));
            yy += ih + s(4.0);
        }
        let ey = y + h - s(48.0);
        let rc = RECT { left: x + s(10.0), top: ey, right: x + w - s(10.0), bottom: ey + ih };
        let ex = match st.key {
            "hud" => crate::i18n::tr("Закрыть NetMeter").to_uppercase(),
            "terminal" => format!("q {}", crate::i18n::tr("Закрыть NetMeter").to_lowercase()),
            _ => crate::i18n::tr("Закрыть NetMeter").into_owned(),
        };
        let hover = hovered(&rc);
        if hover {
            lit(&rc, nav_bg);
        }
        p.text(rc.left + s(16.0), rc.top + (ih - p.line_h(F::Norm)) / 2, &ex, F::Norm, if hover { hot } else { DIM }, 0);
        hits.push((rc, Hit::CloseApp));
        p.text(rc.left + s(16.0), ey - s(20.0), &format!("{} {}", crate::i18n::tr("версия"), crate::update::short(crate::update::CURRENT)), F::Small, DIM, 0);
        hits
    }
}

thread_local! {
    static DASH_FONTS: std::cell::RefCell<Option<((&'static str, i32), Fonts)>> = std::cell::RefCell::new(None);
}

fn make_fonts(sc: f64) -> Fonts {
    Fonts {
        norm: font(9.0, sc, false),
        bold: font(9.0, sc, true),
        big: font(22.0, sc, true),
        mid: font(11.0, sc, true),
        small: font(8.0, sc, false),
    }
}

#[test]
#[ignore = "Draw native sidebar in an isolated process at a fixed pointer position"]
fn stable_sidebar_hover() {
    // Никаких окон и перемещений системного курсора.
    unsafe {
        let screen = GetDC(std::ptr::null_mut());
        let dc = CreateCompatibleDC(screen);
        let (width, height) = (200, 850);
        let mut bi: BITMAPINFO = std::mem::zeroed();
        bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = width;
        bi.bmiHeader.biHeight = -height;
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        let mut bits = std::ptr::null_mut();
        let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
        assert!(!bmp.is_null() && !bits.is_null());
        let old = SelectObject(dc, bmp);
        SetBkMode(dc, TRANSPARENT as i32);
        for style in &crate::style::STYLES {
            crate::style::set(style.key);
            let fonts = make_fonts(1.);
            let p = Pen { dc, fonts: &fonts };
            let prev = SelectObject(dc, fonts.norm);
            let draw = |mouse| {
                App::draw_side_nav(1., style.theme.as_ref().unwrap(), &p, 0, 76, width, height - 76,
                                   0, &crate::mainwin::PAGES, mouse);
                GdiFlush();
                let row = bits.cast::<u32>().add((width * (76 + 62 + 38)) as usize);
                std::slice::from_raw_parts(row, (width * 34) as usize).to_vec()
            };
            let rest = draw(None);
            let over = Some((80, 191));
            let lit = draw(over);
            assert_ne!(lit, rest);
            for _ in 0..30 { assert!(draw(over) == lit, "hover changed in {}", style.key); }
            assert!(draw(None) == rest);
            SelectObject(dc, prev);
        }
        SelectObject(dc, old);
        DeleteObject(bmp);
        DeleteDC(dc);
        ReleaseDC(std::ptr::null_mut(), screen);
    }
}

/// Масштаб графика скорости по обычному уровню: редкий всплеск не сжимает остальное в линию —
/// его верхушка обрезается краем графика.
fn speed_scale(data: &[(f64, f64)]) -> f64 {
    let mut v: Vec<f64> = data.iter().map(|(a, b)| a.max(*b)).collect();
    if v.is_empty() {
        return nice_max(1024.0);
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let max = *v.last().unwrap();
    let p90 = v[(v.len() * 9 / 10).min(v.len() - 1)];
    nice_max((max * 1.1).min((p90 * 3.0).max(1024.0 * 64.0)).max(1024.0))
}

fn mix(a: u32, b: u32, t: f64) -> u32 {
    let f = |sh: u32| {
        let (x, y) = (((a >> sh) & 0xff) as f64, ((b >> sh) & 0xff) as f64);
        ((x + (y - x) * t).round().clamp(0.0, 255.0) as u32) << sh
    };
    f(16) | f(8) | f(0)
}

/// Прямоугольник со скруглёнными углами: заливка и/или рамка.
fn rrect(dc: HDC, l: i32, t: i32, r: i32, b: i32, rad: i32, fill: Option<u32>, border: Option<u32>) {
    unsafe {
        let br = match fill {
            Some(c) => CreateSolidBrush(cref(crate::theme::fix_fill(c))),
            None => GetStockObject(NULL_BRUSH) as HBRUSH,
        };
        let pen = match border {
            Some(c) => CreatePen(PS_SOLID, 1, cref(crate::theme::fix_fill(c))),
            None => GetStockObject(NULL_PEN) as HPEN,
        };
        let ob = SelectObject(dc, br);
        let op = SelectObject(dc, pen);
        if rad <= 0 {
            Rectangle(dc, l, t, r + if border.is_none() { 1 } else { 0 }, b + if border.is_none() { 1 } else { 0 });
        } else {
            RoundRect(dc, l, t, r, b, rad * 2, rad * 2);
        }
        SelectObject(dc, ob);
        SelectObject(dc, op);
        if fill.is_some() {
            DeleteObject(br);
        }
        if border.is_some() {
            DeleteObject(pen);
        }
    }
}
