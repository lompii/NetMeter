//! Окно «Статистика и графики»: пинг, скорость, серверы CS2, трафик, дни, сеть, тест скорости.
//! Всё рисуется вручную (GDI + GDI+ для сглаженных графиков) в стиле Python-версии.

use std::time::Instant;

use serde_json::json;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Graphics::GdiPlus as gp;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::ping::{region_name, Status, RELAYLESS, STAT_REGIONS};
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
}

pub struct StatsWin {
    pub hwnd: HWND,
    fonts: Fonts,
    hits: Vec<(RECT, Hit)>,
    w: i32,
    h: i32,
    banner: Option<crate::banner::Banner>,
}

struct Fonts {
    norm: HFONT,
    bold: HFONT,
    big: HFONT,
    mid: HFONT,
    small: HFONT,
}

impl Drop for StatsWin {
    fn drop(&mut self) {
        unsafe {
            for f in [self.fonts.norm, self.fonts.bold, self.fonts.big, self.fonts.mid, self.fonts.small] {
                DeleteObject(f);
            }
        }
    }
}

/// Сеть: (адаптер, канал, локальный IP), обновляется раз в 5 секунд.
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
        unsafe {
            if let Some(s) = &self.stats {
                ShowWindow(s.hwnd, SW_RESTORE);
                SetForegroundWindow(s.hwnd);
                return;
            }
            let inst = GetModuleHandleW(std::ptr::null());
            let class = w("NetMeterStats");
            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(stats_wndproc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: inst,
                hIcon: LoadIconW(inst, 1 as *const u16),
                hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
                hbrBackground: std::ptr::null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: class.as_ptr(),
            };
            RegisterClassW(&wc); // повторная регистрация просто вернёт ошибку — не страшно

            let sc = self.scale;
            let fonts = Fonts {
                norm: font(9.0, sc, false),
                bold: font(9.0, sc, true),
                big: font(22.0, sc, true),
                mid: font(11.0, sc, true),
                small: font(8.0, sc, false),
            };
            // размер считаем той же раскладкой, что и рисуем
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            let (cw, ch) = {
                let p = Pen { dc, fonts: &fonts };
                self.layout_size(&p)
            };
            DeleteDC(dc);

            let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
            let mut rc = RECT { left: 0, top: 0, right: cw, bottom: ch };
            AdjustWindowRectEx(&mut rc, style, 0, 0);
            let (ww, wh) = (rc.right - rc.left, rc.bottom - rc.top);
            // над виджетом, правым краем к нему
            let mut wa: RECT = std::mem::zeroed();
            SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut wa as *mut _ as *mut _, 0);
            let right = self.pos.0 + self.w;
            let x = (right - ww).max(wa.left).min(wa.right - ww).max(wa.left);
            let y = (self.pos.1 - wh - self.s(40.0)).max(wa.top).min(wa.bottom - wh).max(wa.top);

            let hwnd = CreateWindowExW(0, class.as_ptr(), w(&crate::i18n::tr("NetMeter — статистика")).as_ptr(), style,
                                       x, y, ww, wh, std::ptr::null_mut(), std::ptr::null_mut(), inst,
                                       std::ptr::null());
            if hwnd.is_null() {
                log("stats: CreateWindowExW failed");
                return;
            }
            let dark: BOOL = (!crate::theme::light()) as BOOL;
            DwmSetWindowAttribute(hwnd, 20, &dark as *const _ as *const _, 4); // тёмный заголовок
            crate::ui::set_icon(hwnd, self.theme.icon);
            let wt = self.wt();
            let banner = if wt.festive() {
                SetTimer(hwnd, 2, 40, None); // анимация шапки — 25 кадров/с
                Some(crate::banner::Banner::new(self.theme.key, cw, self.s(64.0), self.scale))
            } else {
                None
            };
            self.stats = Some(StatsWin { hwnd, fonts, hits: Vec::new(), w: cw, h: ch, banner });
            if self.ext_ip.lock().unwrap().is_none() {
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
            ShowWindow(hwnd, SW_SHOW);
            SetForegroundWindow(hwnd);
            SetTimer(hwnd, 1, 1000, None);
        }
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

    // ---------- раскладка (общая для размера окна и рисования) ----------

    fn metrics(&self, p: &Pen) -> M {
        let s = |v: f64| self.s(v);
        let lh = p.line_h(F::Norm);
        let lhb = p.line_h(F::Bold);
        let big = p.line_h(F::Big);
        let mid = p.line_h(F::Mid);
        let sm = p.line_h(F::Small);
        let btn = lhb + s(8.0);
        let (pad, gap, cpx, cpy) = (s(12.0), s(12.0), s(14.0), s(10.0));
        let gw = s(400.0);
        let gh = s(90.0);
        let head = cpy + lhb + s(4.0);
        M {
            ban: if self.wt().festive() { s(64.0) } else { 0 },
            lh, lhb, big, mid, sm, btn, pad, gap, cpx, cpy, gw, gh,
            ping_h: head + big.max(2 * lh) + s(6.0) + gh + sm + cpy,
            speed_h: head + mid + s(6.0) + gh + sm + cpy,
            reg_row: lh + s(6.0),
            reg_h: head + 4 * (lh + s(6.0)) + cpy,
            traf_h: head + 6 * (lh + s(3.0)) + s(10.0) + lh + s(4.0) + s(8.0) + cpy,
            days_h: cpy + lhb + s(6.0) + s(120.0) + cpy,
            net_h: head + 3 * (lh + s(2.0)) + s(10.0) + btn.max(2 * lh) + cpy,
        }
    }

    fn layout_size(&self, p: &Pen) -> (i32, i32) {
        let m = self.metrics(p);
        let col = m.gw + 2 * m.cpx;
        let left = m.ping_h + m.speed_h + m.reg_h + 3 * m.gap + m.btn;
        let right = m.traf_h + m.days_h + m.net_h + 3 * m.gap + m.btn;
        (m.pad * 2 + col * 2 + m.gap, m.ban + m.pad * 2 + left.max(right))
    }

    // ---------- рисование ----------

    pub fn paint_stats(&mut self, hdc: HDC, rc: RECT) {
        let bh = self.s(64.0);
        let Some(sw) = self.stats.as_mut() else { return };
        let (cw, ch) = (sw.w, sw.h);
        // только шапка (кадр анимации) — не перерисовываем всё окно
        if let Some(b) = sw.banner.as_mut() {
            unsafe {
                let mem = CreateCompatibleDC(hdc);
                let bmp = CreateCompatibleBitmap(hdc, cw, bh);
                let old = SelectObject(mem, bmp);
                b.draw(mem);
                BitBlt(hdc, 0, 0, cw, bh, mem, 0, 0, SRCCOPY);
                SelectObject(mem, old);
                DeleteObject(bmp);
                DeleteDC(mem);
            }
            if rc.bottom <= bh {
                return;
            }
        }
        self.net_info();
        let Some(sw) = self.stats.as_ref() else { return };
        let ban = if sw.banner.is_some() { self.s(64.0) } else { 0 };
        unsafe {
            let mem = CreateCompatibleDC(hdc);
            let bmp = CreateCompatibleBitmap(hdc, cw, ch);
            let old = SelectObject(mem, bmp);
            SetBkMode(mem, TRANSPARENT as i32);
            let hits = {
                let p = Pen { dc: mem, fonts: &sw.fonts };
                p.fill(0, 0, cw, ch, self.wt().bg);
                self.draw_all(&p)
            };
            BitBlt(hdc, 0, ban, cw, ch - ban, mem, 0, ban, SRCCOPY);
            SelectObject(mem, old);
            DeleteObject(bmp);
            DeleteDC(mem);
            if let Some(sw) = self.stats.as_mut() {
                sw.hits = hits;
            }
        }
    }

    fn draw_all(&self, p: &Pen) -> Vec<(RECT, Hit)> {
        let m = self.metrics(p);
        let s = |v: f64| self.s(v);
        let mut hits: Vec<(RECT, Hit)> = Vec::new();
        let col_w = m.gw + 2 * m.cpx;
        let xl = m.pad;
        let xr = m.pad + col_w + m.gap;
        let bits = self.cfg.b("bits");
        let d = today();
        let g = Gfx::new(p.dc);

        let th = self.wt();
        let card = |x: i32, y: i32, h: i32, title: &str| -> i32 {
            p.fill(x, y, x + col_w, y + h, th.card);
            let maxw = col_w - 2 * m.cpx;
            if th.festive() {
                p.clip(x + m.cpx, y + m.cpy, &format!("{} {title}", th.sym), F::Bold, th.title, maxw);
            } else {
                let t = crate::style::title(&crate::i18n::tr(title));
                p.clip(x + m.cpx, y + m.cpy, &t, F::Bold, if crate::style::is_old() { DIM } else { crate::style::accent() }, maxw);
            }
            y + m.cpy + m.lhb + s(4.0)
        };
        let grid = |x: i32, y: i32, h: i32| {
            for k in 1..4 {
                let yy = y + h * k / 4;
                p.fill(x, yy, x + m.gw, yy + 1, th.line);
            }
        };

        // ---------------- пинг ----------------
        let ps = self.ping.lock().unwrap();
        let target = ps.target.clone();
        let is_reg = ps.is_region(&target);
        let po = self.target_offset(&target, is_reg);
        let customs = self.cfg.custom_targets();
        let auto = self.auto_label();
        let mut name = auto.clone().map(|l| format!("авто · {l}"))
            .or_else(|| region_name(&target).map(|n| format!("CS2 · {n}")))
            .or_else(|| customs.iter().find(|(_, a)| *a == target).map(|(n, _)| n.clone()))
            .unwrap_or_else(|| target.clone());
        if !ps.method.is_empty() && ps.method != "ICMP" && ps.method != "нет ответа" && !is_reg && auto.is_none() {
            name = format!("{name}  [{}]", ps.method);
        }
        let desc = ps.pops.get(&target).and_then(|v| v.get("desc")).and_then(|v| v.as_str()).unwrap_or("");
        let mut title = format!("Пинг — {name}");
        if !desc.is_empty() && desc != target {
            title += &format!("  ({desc})");
        }
        let mut y = m.ban + m.pad;
        let cy = card(xl, y, m.ping_h, &title);
        let x0 = xl + m.cpx;
        let (big_t, big_c) = match ps.status {
            Status::Lost => ("нет ответа".to_string(), C_BAD),
            _ => match ps.ms {
                None => ("—".to_string(), FG),
                Some(v) => {
                    let v = v + po;
                    (format!("{:.0} мс", v), ping_col(v))
                }
            },
        };
        let bw = p.text(x0, cy, &big_t, F::Big, big_c, 0);
        let vals: Vec<f64> = ps.graph.iter().filter_map(|v| v.map(|x| x + po)).collect();
        if !vals.is_empty() {
            let mean = vals.iter().sum::<f64>() / vals.len() as f64;
            let mn = vals.iter().cloned().fold(f64::MAX, f64::min);
            let mx = vals.iter().cloned().fold(f64::MIN, f64::max);
            let jit = if vals.len() > 1 {
                vals.windows(2).map(|w| (w[0] - w[1]).abs()).sum::<f64>() / (vals.len() - 1) as f64
            } else { 0.0 };
            let ty = cy + (m.big.max(2 * m.lh) - 2 * m.lh) / 2;
            let (sx, sw_) = (x0 + bw + s(16.0), m.gw - bw - s(16.0));
            p.clip(sx, ty, &format!("мин {mn:.0}   сред {mean:.0}   макс {mx:.0} мс"), F::Norm, DIM, sw_);
            p.clip(sx, ty + m.lh, &format!("джиттер {jit:.1} мс   потери {:.0}%", ps.loss), F::Norm, DIM, sw_);
        }
        let gy = cy + m.big.max(2 * m.lh) + s(6.0);
        grid(x0, gy, m.gh);
        {
            let n = 300usize; // 5 минут по 1 замеру в секунду
            let data: Vec<Option<f64>> = ps.graph.iter().map(|v| v.map(|x| x + po)).collect();
            let vmax = if vals.is_empty() { 100.0 } else { nice_max(vals.iter().cloned().fold(0.0, f64::max) * 1.15) };
            let step = m.gw as f64 / (n - 1) as f64;
            let off = n - data.len().min(n);
            let gh = m.gh as f64;
            let mut pts: Vec<gp::PointF> = Vec::new();
            for (i, v) in data.iter().enumerate() {
                let x = x0 as f64 + (off + i) as f64 * step;
                match v {
                    None => {
                        p.fill(x as i32 - s(1.0) / 2, gy + m.gh - s(10.0), x as i32 + s(1.0).max(2) / 2 + 1, gy + m.gh, C_BAD);
                        g.lines(&pts, C_PING_LINE, 2.0 * self.scale as f32);
                        pts.clear();
                    }
                    Some(v) => pts.push(pf(x, gy as f64 + gh - 3.0 - v / vmax * (gh - 8.0))),
                }
            }
            g.lines(&pts, C_PING_LINE, 2.0 * self.scale as f32);
            p.text(x0 + s(4.0), gy + s(3.0), &format!("{vmax:.0} мс"), F::Small, DIM, 0);
        }
        p.text(x0 + m.gw, gy + m.gh, "последние 5 минут", F::Small, DIM, 1);
        let regions = ps.regions.clone();
        let pops_obj = ps.pops.is_object();
        let pops = ps.pops.clone();
        drop(ps);
        y += m.ping_h + m.gap;

        // ---------------- скорость ----------------
        let cy = card(xl, y, m.speed_h, "Скорость");
        let w1 = p.text(x0, cy, &format!("↓ {}", fmt_speed(self.down, bits)), F::Mid, C_DOWN, 0);
        p.text(x0 + w1 + s(18.0), cy, &format!("↑ {}", fmt_speed(self.up, bits)), F::Mid, C_UP, 0);
        let pk = self.usage.v["peaks"][d.iso()].get(0).and_then(|x| x.as_f64()).unwrap_or(0.0);
        p.text(x0 + m.gw, cy + (m.mid - m.lh) / 2, &format!("пик сегодня ↓ {}", fmt_speed(pk, bits)), F::Norm, DIM, 1);
        let gy = cy + m.mid + s(6.0);
        grid(x0, gy, m.gh);
        {
            let n = 120usize;
            let data: Vec<(f64, f64)> = self.spd_hist.iter().cloned().collect();
            let vmax = nice_max(data.iter().map(|(a, b)| a.max(*b)).fold(1024.0, f64::max) * 1.1);
            let step = m.gw as f64 / (n - 1) as f64;
            let off = n - data.len().min(n);
            let gh = m.gh as f64;
            for (idx, col) in [(1usize, C_UP), (0, C_DOWN)] {
                let pts: Vec<gp::PointF> = data.iter().enumerate().map(|(i, dv)| {
                    let v = if idx == 0 { dv.0 } else { dv.1 };
                    pf(x0 as f64 + (off + i) as f64 * step, gy as f64 + gh - 3.0 - v / vmax * (gh - 8.0))
                }).collect();
                if pts.len() >= 2 {
                    if idx == 0 {
                        let mut poly = vec![pf(pts[0].X as f64, gy as f64 + gh)];
                        poly.extend_from_slice(&pts);
                        poly.push(pf(pts[pts.len() - 1].X as f64, gy as f64 + gh));
                        g.polygon(&poly, C_AREA);
                    }
                    g.lines(&pts, col, 2.0 * self.scale as f32);
                }
            }
            p.text(x0 + s(4.0), gy + s(3.0), &fmt_speed(vmax, bits), F::Small, DIM, 0);
        }
        p.text(x0 + m.gw, gy + m.gh, "последние 2 минуты", F::Small, DIM, 1);
        y += m.speed_h + m.gap;

        // ---------------- регионы CS2 ----------------
        let cy = card(xl, y, m.reg_h, "Серверы CS2 (релеи Valve) — клик, чтобы выбрать");
        let best = STAT_REGIONS.iter().filter_map(|c| regions.get(*c).copied().flatten())
            .fold(None, |a: Option<f64>, v| Some(a.map_or(v, |a| a.min(v))));
        let cell_w = (m.gw - s(8.0)) / 2;
        for (i, code) in STAT_REGIONS.iter().enumerate() {
            let (r, c) = ((i / 2) as i32, (i % 2) as i32);
            let cx = x0 + c * (cell_w + s(8.0));
            let ry = cy + r * m.reg_row;
            let rc = RECT { left: cx, top: ry, right: cx + cell_w, bottom: ry + m.reg_row };
            if target == *code {
                p.fill(rc.left, rc.top, rc.right, rc.bottom, C_SEL);
            }
            let ty = ry + s(3.0);
            let avail = !pops_obj || pops.get(*code).is_some();
            let (val, vcol, dcol) = if !avail {
                ("нет".to_string(), DIM, DIM)
            } else {
                match regions.get(*code) {
                    None => ("…".to_string(), DIM, DIM),
                    Some(None) => ("нет ответа".to_string(), C_BAD, C_BAD),
                    Some(Some(ms)) => {
                        let star = if best == Some(*ms) { "  ★" } else { "" };
                        let v = ms + self.cfg.offset_for(code, true);
                        (format!("{v:.0} мс{star}"), FG, ping_col(v))
                    }
                }
            };
            let dw = p.text(cx + s(6.0), ty, "●", F::Norm, dcol, 0);
            let approx = if RELAYLESS.iter().any(|(c, _)| c == code) { " ≈" } else { "" };
            p.text(cx + s(6.0) + dw + s(4.0), ty, &format!("{}{}", region_name(code).unwrap_or(code), approx), F::Norm, FG, 0);
            p.text(rc.right - s(6.0), ty, &val, F::Bold, vcol, 1);
            hits.push((rc, Hit::Region(code.to_string())));
        }

        // ---------------- трафик ----------------
        let mut y = m.ban + m.pad;
        let x0 = xr + m.cpx;
        let cy = card(xr, y, m.traf_h, "Трафик");
        {
            // ссылка «по программам →» справа в заголовке карточки
            let lt = "по программам →";
            let lw = p.tw(F::Norm, lt);
            let (lx, ly) = (xr + col_w - m.cpx - lw, y + m.cpy);
            p.text(lx, ly, lt, F::Norm, C_DOWN, 0);
            hits.push((RECT { left: lx - s(4.0), top: ly, right: lx + lw + s(4.0), bottom: ly + m.lh }, Hit::Apps));
        }
        let colx = [x0, x0 + s(110.0) + s(90.0), x0 + s(110.0) + s(180.0) + s(8.0), x0 + s(110.0) + s(270.0) + s(16.0)];
        let rh = m.lh + s(3.0);
        for (i, h) in ["↓ Загружено", "↑ Отдано", "Всего"].iter().enumerate() {
            p.text(colx[i + 1], cy, h, F::Norm, DIM, 1);
        }
        let yest = add_days(d, -1).iso();
        let ym = d.ym();
        let prev = add_days(Date { y: d.y, m: d.m, d: 1 }, -1).ym();
        let today_s = d.iso();
        let rows: [(&str, (f64, f64)); 5] = [
            ("Сегодня", self.sum(|k| k == today_s)),
            ("Вчера", self.sum(|k| k == yest)),
            ("Этот месяц", self.sum(|k| k.starts_with(&ym))),
            ("Прошлый месяц", self.sum(|k| k.starts_with(&prev))),
            ("За всё время", self.sum(|_| true)),
        ];
        for (i, (label, (rx, tx))) in rows.iter().enumerate() {
            let ry = cy + rh * (i as i32 + 1);
            p.text(colx[0], ry, label, F::Bold, FG, 0);
            p.text(colx[1], ry, &fmt_size(*rx), F::Norm, FG, 1);
            p.text(colx[2], ry, &fmt_size(*tx), F::Norm, FG, 1);
            p.text(colx[3], ry, &fmt_size(rx + tx), F::Norm, FG, 1);
        }
        let ly = cy + rh * 6 + s(10.0);
        let month = rows[2].1 .0 + rows[2].1 .1;
        let lim_gb = self.cfg.f("month_limit_gb").unwrap_or(0.0);
        let lim = lim_gb * 1024f64.powi(3);
        let lw = p.tw(F::Norm, "изменить");
        p.text(x0 + m.gw, ly, "изменить", F::Norm, C_DOWN, 1);
        hits.push((RECT { left: x0 + m.gw - lw - s(4.0), top: ly, right: x0 + m.gw + s(4.0), bottom: ly + m.lh }, Hit::Limit));
        let by = ly + m.lh + s(4.0);
        p.fill(x0, by, x0 + m.gw, by + s(8.0), th.line);
        if lim > 0.0 {
            let frac = (month / lim).min(1.0);
            let col = if frac >= 1.0 { C_BAD } else if frac >= 0.9 { 0xffb74d } else { C_GOOD };
            p.fill(x0, by, x0 + (m.gw as f64 * frac) as i32, by + s(8.0), col);
            let left = days_in_month(d.y, d.m) - d.d + 1;
            p.text(x0, ly, &format!("Лимит: {} из {} ГБ ({:.0}%), до конца месяца {} дн.",
                                    fmt_size(month), fmt_gb(lim_gb), month / lim * 100.0, left), F::Norm, DIM, 0);
        } else {
            p.text(x0, ly, "Лимит на месяц не задан", F::Norm, DIM, 0);
        }
        y += m.traf_h + m.gap;

        // ---------------- по дням ----------------
        card(xr, y, m.days_h, "По дням — 14 дней");
        {
            let top = y + m.cpy + m.lhb + s(6.0);
            let hh = s(120.0);
            let (t_pad, b_pad) = (s(14.0), s(16.0));
            let days: Vec<Date> = (0..14).map(|i| add_days(d, i - 13)).collect();
            let vals: Vec<(f64, f64)> = days.iter().map(|dd| {
                let v = &self.usage.v["days"][dd.iso()];
                (v.get(0).and_then(|x| x.as_f64()).unwrap_or(0.0), v.get(1).and_then(|x| x.as_f64()).unwrap_or(0.0))
            }).collect();
            let vmax = vals.iter().map(|(r, t)| r + t).fold(1.0, f64::max);
            let bw = m.gw as f64 / 14.0;
            let avail = (hh - t_pad - b_pad) as f64;
            let yb = top + hh - b_pad;
            for (i, (dd, (r, t))) in days.iter().zip(vals.iter()).enumerate() {
                let bx0 = x0 + (i as f64 * bw + bw * 0.18) as i32;
                let bx1 = x0 + ((i + 1) as f64 * bw - bw * 0.18) as i32;
                let hr = (r / vmax * avail) as i32;
                let ht = (t / vmax * avail) as i32;
                if r + t > 0.0 {
                    p.fill(bx0, yb - hr, bx1, yb, C_DOWN);
                    p.fill(bx0, yb - hr - ht, bx1, yb - hr, C_UP);
                } else {
                    p.fill(bx0, yb - s(2.0), bx1, yb, th.line);
                }
                p.text((bx0 + bx1) / 2, top + hh - m.sm, &format!("{:02}", dd.d), F::Small,
                       if *dd == d { FG } else { DIM }, 2);
            }
            p.text(x0 + m.gw, top - s(4.0), &format!("макс. {}", fmt_size(vmax)), F::Small, DIM, 1);
        }
        y += m.days_h + m.gap;

        // ---------------- сеть + тест скорости ----------------
        let cy = card(xr, y, m.net_h, "Сеть");
        let ni = &self.netinfo;
        let l2 = m.lh + s(2.0);
        p.clip(x0, cy, &format!("Адаптер:  {}   ·   канал {}", ni.nic, ni.link), F::Norm, FG, m.gw);
        p.clip(x0, cy + l2, &format!("Локальный IP:  {}", ni.ip), F::Norm, FG, m.gw);
        let ext = self.ext_ip.lock().unwrap().clone();
        let ew = p.text(x0, cy + 2 * l2, &format!("Внешний IP:  {}", ext.as_deref().unwrap_or("…")), F::Norm, FG, 0);
        if ext.is_some() {
            let cw = p.text(x0 + ew + s(10.0), cy + 2 * l2, "копировать", F::Norm, C_DOWN, 0);
            hits.push((RECT { left: x0 + ew + s(6.0), top: cy + 2 * l2, right: x0 + ew + s(14.0) + cw, bottom: cy + 3 * l2 }, Hit::CopyIp));
        }
        let ry = cy + 3 * l2 + s(10.0);
        let row_h = m.btn.max(2 * m.lh);
        let st = self.speed.lock().unwrap().clone();
        let bt = "Тест скорости";
        let btw = p.tw(F::Bold, bt) + s(24.0);
        let bty = ry + (row_h - m.btn) / 2;
        p.fill(x0, bty, x0 + btw, bty + m.btn, if st.running { C_BTN_GREEN_OFF } else if crate::style::is_old() { C_BTN_GREEN } else { crate::style::primary() });
        p.text(x0 + btw / 2, bty + (m.btn - m.lhb) / 2, bt, F::Bold, if st.running { DIM } else { 0xfffffe }, 2);
        if !st.running {
            hits.push((RECT { left: x0, top: bty, right: x0 + btw, bottom: bty + m.btn }, Hit::SpeedTest));
        }
        let ut = if bits { "в МБ/с" } else { "в Мбит/с" };
        let uw = p.tw(F::Norm, ut);
        p.text(x0 + m.gw, ry + (row_h - m.lh) / 2, ut, F::Norm, C_DOWN, 1);
        hits.push((RECT { left: x0 + m.gw - uw - s(4.0), top: ry, right: x0 + m.gw + s(4.0), bottom: ry + row_h }, Hit::Units));
        let sx = x0 + btw + s(12.0);
        let smax = x0 + m.gw - uw - s(16.0) - sx; // до ссылки «в Мбит/с»
        if st.phase.is_empty() {
            p.clip(sx, ry + (row_h - m.lh) / 2, "Через Cloudflare, ~15 сек", F::Norm, DIM, smax);
        } else {
            let f = |v: Option<f64>| match v {
                None => "—".to_string(),
                Some(v) if bits => format!("{v:.1} Мбит/с"),
                Some(v) => format!("{:.1} МБ/с", v / 8.0),
            };
            let pg = st.ping.map_or("—".to_string(), |v| format!("{v:.0} мс"));
            let line1 = format!("{}   ↓ {}   ↑ {}   пинг {}", st.phase, f(st.down), f(st.up), pg);
            if st.err.is_empty() {
                p.clip(sx, ry + (row_h - m.lh) / 2, &line1, F::Norm, FG, smax);
            } else {
                p.clip(sx, ry, &line1, F::Norm, FG, smax);
                p.clip(sx, ry + m.lh, &st.err, F::Norm, C_BAD, smax);
            }
        }
        y += m.net_h + m.gap;

        // ---------------- нижние кнопки ----------------
        {
            // «⚙ Настройки» — слева внизу, под серверами CS2
            let t = "Настройки";
            let tw = p.tw(F::Bold, t) + s(24.0);
            let col = if crate::style::is_old() { 0x2e7d32 } else { crate::style::primary() };
            let yb = m.ban + m.pad + m.ping_h + m.speed_h + m.reg_h + 3 * m.gap;
            p.fill(xl, yb, xl + tw, yb + m.btn, col);
            p.text(xl + tw / 2, yb + (m.btn - m.lhb) / 2, t, F::Bold, 0xfffffe, 2);
            hits.push((RECT { left: xl, top: yb, right: xl + tw, bottom: yb + m.btn }, Hit::Settings));
        }
        let mut bx = xr + col_w;
        for (t, hit) in [("Закрыть NetMeter", Hit::CloseApp), ("Сбросить статистику", Hit::ResetStats),
                         ("Сбросить DNS", Hit::FlushDns)] {
            let tw = p.tw(F::Norm, t) + s(20.0);
            let l = bx - tw;
            p.fill(l, y, bx, y + m.btn, th.btn);
            p.text(l + tw / 2, y + (m.btn - m.lh) / 2, t, F::Norm, FG, 2);
            hits.push((RECT { left: l, top: y, right: bx, bottom: y + m.btn }, hit));
            bx = l - s(6.0);
        }
        hits
    }

    pub fn stats_hit(&self, x: i32, y: i32) -> Option<Hit> {
        self.stats.as_ref()?.hits.iter()
            .find(|(r, _)| x >= r.left && x < r.right && y >= r.top && y < r.bottom)
            .map(|(_, h)| h.clone())
    }
}

struct M {
    ban: i32,
    lh: i32,
    lhb: i32,
    big: i32,
    mid: i32,
    sm: i32,
    btn: i32,
    pad: i32,
    gap: i32,
    cpx: i32,
    cpy: i32,
    gw: i32,
    gh: i32,
    ping_h: i32,
    speed_h: i32,
    reg_row: i32,
    reg_h: i32,
    traf_h: i32,
    days_h: i32,
    net_h: i32,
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

fn on_click(hwnd: HWND, hit: Hit) {
    match hit {
        Hit::Region(code) => {
            with_app(|a| a.set_target(&code));
        }
        Hit::Apps => crate::apps::open_window(),
        Hit::Settings => { with_app(|a| a.post_form(crate::ID_SETTINGS)); }
        Hit::Limit => {
            let cur = with_app(|a| a.cfg.f("month_limit_gb").unwrap_or(0.0)).unwrap_or(0.0);
            if let Some(v) = limit_menu(hwnd, cur) {
                with_app(|a| a.cfg.set("month_limit_gb", json!(v)));
            }
        }
        Hit::SpeedTest => {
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
            if let Some(h) = with_app(|a| a.hwnd) {
                unsafe { PostMessageW(h, WM_CLOSE, 0, 0) };
            }
        }
        Hit::ResetStats => {
            if msg(hwnd, "Удалить всю статистику трафика?\nЭто нельзя отменить.", MB_YESNO | MB_ICONWARNING) == IDYES {
                with_app(|a| {
                    a.usage.v = json!({"days": {}, "peaks": {}});
                    a.usage.save();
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

unsafe extern "system" fn stats_wndproc(hwnd: HWND, msg_: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg_ {
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let dc = BeginPaint(hwnd, &mut ps);
            let rc = ps.rcPaint;
            with_app(|a| a.paint_stats(dc, rc));
            EndPaint(hwnd, &ps);
            0
        }
        WM_ERASEBKGND => 1,
        WM_TIMER => {
            if wp == 2 {
                // кадр анимации шапки; свёрнутое окно не анимируем
                if IsIconic(hwnd) == 0 {
                    let h = with_app(|a| {
                        let bh = a.s(64.0);
                        a.stats.as_mut().and_then(|s| s.banner.as_mut()).map(|b| { b.tick(); bh })
                    }).flatten();
                    if let Some(bh) = h {
                        let rc = RECT { left: 0, top: 0, right: 10000, bottom: bh };
                        InvalidateRect(hwnd, &rc, 0);
                    }
                }
            } else {
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            0
        }
        WM_LBUTTONUP => {
            let (x, y) = ((lp & 0xffff) as i16 as i32, ((lp >> 16) & 0xffff) as i16 as i32);
            if let Some(Some(h)) = with_app(|a| a.stats_hit(x, y)) {
                on_click(hwnd, h);
            }
            0
        }
        WM_SETCURSOR => {
            if (lp & 0xffff) as u32 == HTCLIENT {
                let mut pt = POINT { x: 0, y: 0 };
                GetCursorPos(&mut pt);
                ScreenToClient(hwnd, &mut pt);
                if let Some(Some(_)) = with_app(|a| a.stats_hit(pt.x, pt.y)) {
                    SetCursor(LoadCursorW(std::ptr::null_mut(), IDC_HAND));
                    return 1;
                }
            }
            DefWindowProcW(hwnd, msg_, wp, lp)
        }
        WM_KEYDOWN if wp == VK_ESCAPE as usize => {
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
            0
        }
        WM_DESTROY => {
            KillTimer(hwnd, 1);
            KillTimer(hwnd, 2);
            with_app(|a| a.stats = None);
            0
        }
        _ => DefWindowProcW(hwnd, msg_, wp, lp),
    }
}
