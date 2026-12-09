//! Анимированная шапка окна статистики по теме: снег и гирлянда, лепестки, солнце и облака, листья.
//! Неподвижная часть рисуется один раз в картинку, каждый кадр двигаются только частицы.

use std::f64::consts::PI;

use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Graphics::GdiPlus as gp;

pub struct Banner {
    key: &'static str,
    w: i32,
    h: i32,
    sc: f64,
    scene: HBITMAP,
    parts: Vec<[f64; 6]>, // x, y, скорость, размер, угол, вид
    clouds: Vec<[f64; 3]>,
    t: u32,
    rng: u64,
    /// интерфейс ("" — старый, мультяшная шапка) и цвет фона окна
    style: &'static str,
    bg: u32,
    /// шрифт символов-частиц Терминала (создаётся один раз)
    tfont: HFONT,
    /// небо справа: верх, низ, насколько проступает поверх фона окна (0 — нет), с какого x
    sky: (u32, u32, f64, f64),
    /// цвет за объектами сцены (фон окна, смешанный с небом) — с ним смешиваются силуэты
    back: u32,
    /// время суток: 0 — день, 1 — рассвет/закат, 2 — ночь
    phase: u8,
}

const BULBS: [u32; 6] = [0xef5350, 0xffd54f, 0x66bb6a, 0x42a5f5, 0xab47bc, 0xff7043];
const LEAVES: [u32; 4] = [0xff9800, 0xf4511e, 0xffca28, 0xd84315];
const PETALS: [u32; 4] = [0xf8bbd0, 0xf48fb1, 0xfce4ec, 0xffffff];

/// Цвет 0xRRGGBB — непрозрачный; с байтом прозрачности сверху (0xAARRGGBB, AA > 0) — как есть.
fn argb(c: u32) -> u32 {
    if c >> 24 != 0 { c } else { 0xff00_0000 | c }
}

/// Полупрозрачный цвет: a — 0…1.
fn alpha(c: u32, a: f64) -> u32 {
    (((a.clamp(0.004, 1.0) * 255.0) as u32) << 24) | (c & 0xff_ffff)
}

fn mix(a: u32, b: u32, t: f64) -> u32 {
    let ch = |s: u32| {
        let (x, y) = (((a >> s) & 0xff) as f64, ((b >> s) & 0xff) as f64);
        ((x + (y - x) * t).round() as u32) << s
    };
    ch(16) | ch(8) | ch(0)
}

struct G(*mut gp::GpGraphics);

impl G {
    fn new(dc: HDC) -> G {
        let mut g = std::ptr::null_mut();
        unsafe {
            gp::GdipCreateFromHDC(dc, &mut g);
            if !g.is_null() {
                gp::GdipSetSmoothingMode(g, gp::SmoothingModeAntiAlias);
            }
        }
        G(g)
    }
    fn brush<R>(&self, col: u32, f: impl FnOnce(*mut gp::GpBrush) -> R) -> R {
        unsafe {
            let mut b = std::ptr::null_mut();
            gp::GdipCreateSolidFill(argb(col), &mut b);
            let r = f(b as *mut gp::GpBrush);
            gp::GdipDeleteBrush(b as *mut gp::GpBrush);
            r
        }
    }
    fn ellipse(&self, x0: f64, y0: f64, x1: f64, y1: f64, col: u32) {
        if self.0.is_null() {
            return;
        }
        self.brush(col, |b| unsafe {
            gp::GdipFillEllipse(self.0, b, x0 as f32, y0 as f32, (x1 - x0) as f32, (y1 - y0) as f32);
        });
    }
    fn polygon(&self, pts: &[(f64, f64)], col: u32) {
        if self.0.is_null() {
            return;
        }
        let p: Vec<gp::PointF> = pts.iter().map(|(x, y)| gp::PointF { X: *x as f32, Y: *y as f32 }).collect();
        self.brush(col, |b| unsafe {
            gp::GdipFillPolygon(self.0, b, p.as_ptr(), p.len() as i32, gp::FillModeAlternate);
        });
    }
    fn ellipse_line(&self, x0: f64, y0: f64, x1: f64, y1: f64, col: u32, width: f64) {
        if self.0.is_null() {
            return;
        }
        unsafe {
            let mut pen = std::ptr::null_mut();
            gp::GdipCreatePen1(argb(col), width as f32, gp::UnitPixel, &mut pen);
            gp::GdipDrawEllipse(self.0, pen, x0 as f32, y0 as f32, (x1 - x0) as f32, (y1 - y0) as f32);
            gp::GdipDeletePen(pen);
        }
    }
    fn lines(&self, pts: &[(f64, f64)], col: u32, width: f64) {
        if self.0.is_null() || pts.len() < 2 {
            return;
        }
        let p: Vec<gp::PointF> = pts.iter().map(|(x, y)| gp::PointF { X: *x as f32, Y: *y as f32 }).collect();
        unsafe {
            let mut pen = std::ptr::null_mut();
            gp::GdipCreatePen1(argb(col), width as f32, gp::UnitPixel, &mut pen);
            gp::GdipDrawLines(self.0, pen, p.as_ptr(), p.len() as i32);
            gp::GdipDeletePen(pen);
        }
    }
}

impl Drop for G {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { gp::GdipDeleteGraphics(self.0) };
        }
    }
}

impl Banner {
    pub fn new(key: &'static str, w: i32, h: i32, sc: f64) -> Banner {
        let mut b = Banner { key, w, h, sc, scene: std::ptr::null_mut(), parts: Vec::new(), clouds: Vec::new(), t: 0,
                             rng: 0x2545_F491_4F6C_DD1D ^ (w as u64) << 17 ^ std::process::id() as u64,
                             style: "", bg: 0x1b1f25, tfont: std::ptr::null_mut(),
                             sky: (0, 0, 0.0, 0.0), back: 0x1b1f25, phase: 0 };
        let n = match key { "ny" => 70, "winter" => 90, "spring" => 40, "autumn" => 28, _ => 0 };
        for _ in 0..n {
            let p = [b.rand(0.0, w as f64), b.rand(0.0, h as f64), b.rand(0.3, 1.2), b.rand(1.2, 3.2),
                     b.rand(0.0, 6.28), (b.rand(0.0, 4.0) as usize).min(3) as f64];
            b.parts.push(p);
        }
        if key == "summer" {
            for _ in 0..4 {
                let c = [b.rand(0.0, w as f64), b.rand(10.0 * sc, 30.0 * sc), b.rand(0.15, 0.4)];
                b.clouds.push(c);
            }
        }
        b
    }

    /// Шапка в стиле нового интерфейса: фон окна, приглушённые силуэты, своя манера рисования
    /// (Графит — мягкие заливки, Неон — светящиеся контуры, HUD — плоские угловатые фигуры,
    /// Терминал — тонкие линии и символы).
    pub fn styled(mut self, style: &'static str, bg: u32) -> Banner {
        self.style = style;
        self.bg = bg;
        self.back = bg;
        self
    }

    fn rand(&mut self, a: f64, b: f64) -> f64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        a + (self.rng >> 11) as f64 / (1u64 << 53) as f64 * (b - a)
    }

    fn s(&self, v: f64) -> f64 {
        v * self.sc
    }

    pub fn tick(&mut self) {
        let (w, h) = (self.w as f64, self.h as f64);
        let snow = self.key == "ny" || self.key == "winter";
        let t = self.t as f64;
        for i in 0..self.parts.len() {
            let mut p = self.parts[i];
            p[1] += p[2];
            p[0] += ((t + p[3] * 20.0) / 15.0).sin() * if snow { 0.4 } else { 0.9 };
            p[4] += 0.08;
            if p[1] > h {
                p[1] = -4.0;
                p[0] = self.rand(0.0, w);
            }
            self.parts[i] = p;
        }
        let wrap = w + self.s(90.0);
        for c in self.clouds.iter_mut() {
            c[0] += c[2];
            if c[0] > w + 60.0 * self.sc {
                c[0] -= wrap;
            }
        }
        self.t = self.t.wrapping_add(1);
    }

    /// Неподвижная часть: небо, земля, ёлки, цветы, деревья, солнце, провод гирлянды.
    fn build_scene(&mut self, dc: HDC) {
        if !self.style.is_empty() {
            return self.build_styled(dc);
        }
        unsafe {
            let mem = CreateCompatibleDC(dc);
            self.scene = CreateCompatibleBitmap(dc, self.w, self.h);
            let old = SelectObject(mem, self.scene);
            let (w, h) = (self.w as f64, self.h as f64);
            let sky: [(u32, u32, u32); 2] = match self.key {
                "ny" => [(0x0b, 0x14, 0x26), (0x1d, 0x35, 0x5e)],
                "winter" => [(0x0d, 0x17, 0x26), (0x2a, 0x45, 0x6e)],
                "spring" => [(0x10, 0x20, 0x1a), (0x2e, 0x5e, 0x4a)],
                "summer" => [(0x0d, 0x47, 0xa1), (0x42, 0xa5, 0xf5)],
                _ => [(0x1c, 0x13, 0x0d), (0x6d, 0x3a, 0x1a)],
            };
            for i in 0..8 {
                let k = |a: u32, b: u32| (a as f64 + (b as f64 - a as f64) * i as f64 / 7.0) as u32;
                let c = (k(sky[0].0, sky[1].0)) | (k(sky[0].1, sky[1].1) << 8) | (k(sky[0].2, sky[1].2) << 16);
                let br = CreateSolidBrush(c);
                let rc = windows_sys::Win32::Foundation::RECT {
                    left: 0, top: (h * i as f64 / 8.0) as i32, right: self.w, bottom: (h * (i + 1) as f64 / 8.0).ceil() as i32,
                };
                FillRect(mem, &rc, br);
                DeleteObject(br);
            }
            let g = G::new(mem);
            let s = |v: f64| v * self.sc;
            if self.key == "summer" {
                let (sx, sy) = (w - s(60.0), s(22.0));
                g.ellipse(sx - s(11.0), sy - s(11.0), sx + s(11.0), sy + s(11.0), 0xffd54f);
            }
            let ground = match self.key { "ny" => 0xe3f2fd, "winter" => 0xeef6ff, "spring" => 0x7cb342,
                                          "summer" => 0xffe082, _ => 0xbf6a1e };
            g.ellipse(-w * 0.2, h - s(10.0), w * 1.2, h + s(40.0), ground);
            let base = h - s(6.0);
            if self.key == "ny" || self.key == "winter" {
                for (x0, hh) in [(s(30.0), s(34.0)), (s(62.0), s(26.0)), (w - s(40.0), s(36.0)), (w - s(74.0), s(24.0))] {
                    g.polygon(&[(x0, base - hh), (x0 - hh * 0.45, base), (x0 + hh * 0.45, base)], 0x2e7d32);
                    if self.key == "winter" {
                        g.polygon(&[(x0, base - hh), (x0 - hh * 0.18, base - hh * 0.6), (x0 + hh * 0.18, base - hh * 0.6)], 0xffffff);
                    } else {
                        // звезда на макушке
                        let r = s(4.0);
                        let star: Vec<(f64, f64)> = (0..10).map(|k| {
                            let a = -PI / 2.0 + PI * k as f64 / 5.0;
                            let rr = if k % 2 == 0 { r } else { r * 0.45 };
                            (x0 + rr * a.cos(), base - hh - s(2.0) + rr * a.sin())
                        }).collect();
                        g.polygon(&star, 0xffd54f);
                    }
                }
            }
            if self.key == "ny" {
                let pts: Vec<(f64, f64)> = (0..=60).map(|i| (w * i as f64 / 60.0, s(4.0) + s(9.0) * (PI * i as f64 / 12.0).sin().abs())).collect();
                g.lines(&pts, 0x1b5e20, 2.0 * self.sc);
            }
            if self.key == "spring" {
                for (k, x0) in [s(26.0), s(52.0), s(80.0), w - s(30.0), w - s(58.0), w - s(86.0)].into_iter().enumerate() {
                    let y0 = h - s(10.0);
                    g.lines(&[(x0, y0), (x0, y0 - s(12.0))], 0x33691e, 2.0 * self.sc);
                    for a in 0..5 {
                        let ang = 2.0 * PI * a as f64 / 5.0;
                        let (px, py) = (x0 + s(4.0) * ang.cos(), y0 - s(14.0) + s(4.0) * ang.sin());
                        g.ellipse(px - s(3.0), py - s(3.0), px + s(3.0), py + s(3.0), PETALS[(k + a) % 3]);
                    }
                    g.ellipse(x0 - s(2.0), y0 - s(16.0), x0 + s(2.0), y0 - s(12.0), 0xffd54f);
                }
            }
            if self.key == "autumn" {
                for (x0, hh) in [(s(34.0), s(30.0)), (w - s(44.0), s(34.0))] {
                    g.lines(&[(x0, base), (x0, base - hh)], 0x5d4037, 4.0 * self.sc);
                    g.ellipse(x0 - hh * 0.55, base - hh * 1.5, x0 + hh * 0.55, base - hh * 0.6, 0xe65100);
                    g.ellipse(x0 - hh * 0.35, base - hh * 1.7, x0 + hh * 0.45, base - hh, 0xff8f00);
                }
            }
            drop(g);
            SelectObject(mem, old);
            DeleteDC(mem);
        }
    }

    /// Нарисовать шапку в dc (в точке 0,0).
    pub fn draw(&mut self, dc: HDC) {
        if self.scene.is_null() {
            self.build_scene(dc);
        }
        unsafe {
            let mem = CreateCompatibleDC(dc);
            let old = SelectObject(mem, self.scene);
            BitBlt(dc, 0, 0, self.w, self.h, mem, 0, 0, SRCCOPY);
            SelectObject(mem, old);
            DeleteDC(mem);
        }
        if !self.style.is_empty() {
            return self.draw_styled(dc);
        }
        let g = G::new(dc);
        let s = |v: f64| v * self.sc;
        let (w, t) = (self.w as f64, self.t as f64);
        if self.key == "summer" {
            let (sx, sy) = (w - s(60.0), s(22.0));
            for k in 0..12 {
                let a = 2.0 * PI * k as f64 / 12.0 + t * 0.02;
                g.lines(&[(sx + s(14.0) * a.cos(), sy + s(14.0) * a.sin()), (sx + s(21.0) * a.cos(), sy + s(21.0) * a.sin())],
                        0xffeb3b, 3.0 * self.sc);
            }
            for c in &self.clouds {
                let (x, y) = (c[0] - s(30.0), c[1]);
                for (dx, dy, r) in [(0.0, 0.0, 9.0), (10.0, -5.0, 11.0), (21.0, 0.0, 9.0), (10.0, 3.0, 10.0)] {
                    let (cx, cy, rx, ry) = (x + s(dx), y + s(dy), s(r), s(r) * 0.7);
                    g.ellipse(cx - rx, cy - ry, cx + rx, cy + ry, 0xffffff);
                }
            }
        }
        if self.key == "ny" {
            let ph = (self.t / 8) as usize;
            for (k, i) in (1..60).step_by(2).enumerate() {
                let x = w * i as f64 / 60.0;
                let y = s(4.0) + s(9.0) * (PI * i as f64 / 12.0).sin().abs() + s(4.0);
                g.ellipse(x - s(3.0), y - s(2.0), x + s(3.0), y + s(5.0), BULBS[(k + ph) % BULBS.len()]);
            }
        }
        for p in &self.parts {
            let (x, y) = (p[0], p[1]);
            let r = p[3] * self.sc * 0.6;
            match self.key {
                "ny" | "winter" => g.ellipse(x - r, y - r, x + r, y + r, 0xffffff),
                "spring" => {
                    let rr = r * 1.4;
                    g.ellipse(x - rr, y - rr * 0.6, x + rr, y + rr * 0.6, PETALS[p[5] as usize % 4]);
                }
                "autumn" => {
                    let rr = r * 2.2;
                    let pts: Vec<(f64, f64)> = [1.0, 0.45, 1.0, 0.45].iter().enumerate().map(|(k, f)| {
                        let ang = p[4] + k as f64 * PI / 2.0;
                        (x + rr * f * ang.cos(), y + rr * f * ang.sin())
                    }).collect();
                    g.polygon(&pts, LEAVES[p[5] as usize % 4]);
                }
                _ => {}
            }
        }
    }
}

// ------------------------------------------------------------------ шапка новых интерфейсов

impl Banner {
    /// Цвета сезона в палитре интерфейса: (главный, второй, светлый, частицы).
    fn pal(&self) -> (u32, u32, u32, u32) {
        let base = match self.key {
            "ny" => (0x2e7d32, 0xe53935, 0xffd54f, 0xffffff),
            "winter" => (0x5c8fbf, 0xb3d4f5, 0xffffff, 0xffffff),
            "spring" => (0x6aa84f, 0xf48fb1, 0xffd54f, 0xf8bbd0),
            "summer" => (0x1e88e5, 0xffd54f, 0xffffff, 0xffffff),
            _ => (0xbf6a1e, 0xff8f00, 0xffca28, 0xff9800),
        };
        match self.style {
            "neon" => match self.key {
                "ny" => (0x39ff7a, 0xff2bd6, 0xffe14d, 0x00e5ff),
                "winter" => (0x00e5ff, 0xa85cff, 0xd8fbff, 0x00e5ff),
                "spring" => (0x39ff7a, 0xff2bd6, 0xffe14d, 0xff7ae6),
                "summer" => (0x00e5ff, 0xffe14d, 0xff2bd6, 0xffe14d),
                _ => (0xff8a1f, 0xff2bd6, 0xffe14d, 0xff8a1f),
            },
            "terminal" => match self.key {
                "ny" => (0x9ece6a, 0xf7768e, 0xe0af68, 0xc0caf5),
                "winter" => (0x7aa2f7, 0x89ddff, 0xc0caf5, 0xc0caf5),
                "spring" => (0x9ece6a, 0xbb9af7, 0xe0af68, 0xbb9af7),
                "summer" => (0x7aa2f7, 0xe0af68, 0xc0caf5, 0xe0af68),
                _ => (0xff9e64, 0xe0af68, 0xf7768e, 0xff9e64),
            },
            "hud" => (base.0, 0xff8a1f, base.2, base.3),
            _ => base,
        }
    }

    fn greeting(&self) -> String {
        let t = match self.key {
            "ny" => "С Новым годом",
            "winter" => "Зима",
            "spring" => "Весна",
            "summer" => "Лето",
            _ => "Осень",
        };
        let t = crate::i18n::tr(t).into_owned();
        match self.style {
            "hud" => format!("СЕЗОН // {}", t.to_uppercase()),
            "terminal" => format!("$ season --{}", self.key),
            "neon" => t.to_uppercase(),
            _ => t,
        }
    }

    /// Фигура в манере интерфейса. `tone` — насколько фигура «проявлена» (0…1): для заливок это
    /// доля цвета поверх фона (тени темнее, блики светлее), для контуров — яркость линии.
    fn shape_t(&self, g: &G, pts: &[(f64, f64)], col: u32, tone: f64) {
        let mut closed = pts.to_vec();
        closed.push(pts[0]);
        match self.style {
            "neon" => {
                g.lines(&closed, alpha(col, 0.16 * tone), 5.0 * self.sc);
                g.lines(&closed, alpha(col, 0.95 * tone), 1.3 * self.sc);
            }
            "terminal" => g.lines(&closed, alpha(col, 0.9 * tone), 1.0 * self.sc),
            "hud" => g.polygon(pts, mix(self.back, col, (0.62 * tone).min(1.0))),
            _ => g.polygon(pts, mix(self.back, col, (0.55 * tone).min(1.0))),
        }
    }

    fn shape(&self, g: &G, pts: &[(f64, f64)], col: u32) {
        self.shape_t(g, pts, col, 1.0);
    }

    /// Овал в манере интерфейса.
    fn oval(&self, g: &G, x: f64, y: f64, rx: f64, ry: f64, col: u32, tone: f64) {
        match self.style {
            "neon" => {
                g.ellipse_line(x - rx, y - ry, x + rx, y + ry, alpha(col, 0.16 * tone), 5.0 * self.sc);
                g.ellipse_line(x - rx, y - ry, x + rx, y + ry, alpha(col, 0.95 * tone), 1.3 * self.sc);
            }
            "terminal" => g.ellipse_line(x - rx, y - ry, x + rx, y + ry, alpha(col, 0.9 * tone), 1.0 * self.sc),
            "hud" => {
                // HUD — восьмиугольники вместо кругов
                let p: Vec<(f64, f64)> = (0..8).map(|k| {
                    let a = PI / 8.0 + PI * k as f64 / 4.0;
                    (x + rx * a.cos(), y + ry * a.sin())
                }).collect();
                g.polygon(&p, mix(self.back, col, (0.62 * tone).min(1.0)));
            }
            _ => g.ellipse(x - rx, y - ry, x + rx, y + ry, mix(self.back, col, (0.55 * tone).min(1.0))),
        }
    }

    /// Мягкое свечение (солнце, луна, окна): концентрические полупрозрачные круги.
    fn glow(&self, g: &G, x: f64, y: f64, r: f64, col: u32, a: f64) {
        if self.style == "terminal" {
            return;
        }
        for k in (1..=6).rev() {
            let rr = r * (1.0 + k as f64 * 0.35);
            g.ellipse(x - rr, y - rr, x + rr, y + rr, alpha(col, a * 0.07));
        }
    }

    /// Ель ярусами: ствол, 4 яруса с неровным краем, светлая и тёмная половины, снег на лапах.
    fn spruce(&self, g: &G, x: f64, base: f64, hh: f64, green: u32, snow: f64, deco: Option<(u32, u32, u32)>) {
        let s = |v: f64| v * self.sc;
        let trunk = 0x6d4c41;
        self.shape_t(g, &[(x - hh * 0.05, base), (x + hh * 0.05, base), (x + hh * 0.05, base - hh * 0.16), (x - hh * 0.05, base - hh * 0.16)], trunk, 0.9);
        let tiers = 4;
        for t in 0..tiers {
            let k = t as f64 / tiers as f64;
            let top = base - hh * (0.42 + 0.58 * (t as f64 + 1.0) / tiers as f64);
            let bot = base - hh * (0.12 + 0.62 * k);
            let half = hh * 0.44 * (1.0 - 0.7 * k);
            // зубчатый нижний край — как лапы
            let n = 6;
            let mut left = vec![(x, top)];
            for i in 0..=n {
                let fx = -half + 2.0 * half * i as f64 / n as f64;
                let dy = if i % 2 == 0 { 0.0 } else { -hh * 0.035 };
                left.push((x + fx, bot + dy));
            }
            let fill_style = self.style == "graphite" || self.style == "hud";
            if fill_style {
                // тёмная правая половина, светлая левая — объём
                let lh: Vec<(f64, f64)> = left.iter().cloned().filter(|p| p.0 <= x + 0.1).chain(std::iter::once((x, bot))).collect();
                let rh: Vec<(f64, f64)> = std::iter::once((x, top)).chain(left.iter().cloned().filter(|p| p.0 >= x - 0.1)).collect();
                self.shape_t(g, &lh, mix(green, 0xffffff, 0.12), 1.05);
                self.shape_t(g, &rh, mix(green, 0x000000, 0.25), 1.0);
            } else {
                self.shape_t(g, &left, green, 1.0 - 0.1 * k);
            }
            if snow > 0.0 {
                // снег на верхушке яруса
                let sh = (bot - top) * 0.32 * snow;
                let sw = half * 0.45 * snow;
                self.shape_t(g, &[(x, top), (x - sw, top + sh), (x - sw * 0.3, top + sh * 0.8), (x + sw * 0.2, top + sh * 1.05), (x + sw, top + sh)], 0xffffff, 0.95);
            }
            if let Some((a, b, c)) = deco {
                // шарики на ярусе
                let cols = [a, b, c];
                for i in 0..3 {
                    let fx = (-0.55 + 0.55 * i as f64) * half * 0.8;
                    let fy = bot - (bot - top) * (0.18 + 0.1 * (i % 2) as f64);
                    self.dot(g, x + fx, fy, s(1.4) + hh * 0.012, cols[(i + t) % 3], 0.95);
                }
            }
        }
    }

    /// Лиственное дерево: ствол с ветками и крона из облачков разного тона.
    fn deciduous(&self, g: &G, x: f64, base: f64, hh: f64, cols: &[u32]) {
        let trunk = 0x5d4037;
        self.shape_t(g, &[(x - hh * 0.06, base), (x + hh * 0.06, base), (x + hh * 0.03, base - hh * 0.55), (x - hh * 0.03, base - hh * 0.55)], trunk, 0.95);
        let br = alpha(mix(self.bg, trunk, 0.8), 1.0);
        g.lines(&[(x, base - hh * 0.35), (x - hh * 0.22, base - hh * 0.62)], br, hh * 0.04);
        g.lines(&[(x, base - hh * 0.42), (x + hh * 0.24, base - hh * 0.66)], br, hh * 0.035);
        let blobs = [(-0.26, -0.70, 0.24), (0.24, -0.72, 0.24), (0.0, -0.86, 0.28), (-0.12, -0.62, 0.2), (0.14, -0.6, 0.2), (0.02, -0.7, 0.22)];
        for (k, (dx, dy, r)) in blobs.iter().enumerate() {
            let c = cols[k % cols.len()];
            self.oval(g, x + dx * hh, base + dy * hh, r * hh, r * hh * 0.85, c, 0.85 + 0.05 * (k % 3) as f64);
        }
        // блики сверху-слева
        if self.style == "graphite" {
            self.oval(g, x - 0.1 * hh, base - 0.9 * hh, 0.1 * hh, 0.07 * hh, 0xffffff, 0.25);
        }
    }

    /// Тюльпан: стебель, лист, бутон из трёх лепестков.
    fn tulip(&self, g: &G, x: f64, base: f64, hh: f64, col: u32) {
        let green = 0x558b2f;
        g.lines(&[(x, base), (x + hh * 0.04, base - hh * 0.75)], alpha(mix(self.bg, green, 0.75), 1.0), (hh * 0.06).max(1.0));
        self.shape_t(g, &[(x, base - hh * 0.1), (x - hh * 0.28, base - hh * 0.5), (x - hh * 0.05, base - hh * 0.3)], green, 0.85);
        let (cx, cy) = (x + hh * 0.04, base - hh * 0.82);
        let w = hh * 0.2;
        self.shape_t(g, &[(cx - w, cy - w * 0.4), (cx - w * 0.9, cy + w * 0.8), (cx, cy + w * 1.05), (cx + w * 0.9, cy + w * 0.8), (cx + w, cy - w * 0.4), (cx + w * 0.45, cy), (cx, cy - w * 0.7), (cx - w * 0.45, cy)], col, 1.0);
        self.shape_t(g, &[(cx - w * 0.3, cy - w * 0.1), (cx, cy - w * 0.7), (cx + w * 0.3, cy - w * 0.1), (cx, cy + w * 0.9)], mix(col, 0xffffff, 0.3), 0.8);
    }

    /// Ромашка: стебель и лепестки вокруг жёлтой серединки.
    fn daisy(&self, g: &G, x: f64, base: f64, hh: f64, petal: u32, mid: u32) {
        g.lines(&[(x, base), (x, base - hh * 0.7)], alpha(mix(self.bg, 0x558b2f, 0.75), 1.0), (hh * 0.05).max(1.0));
        let (cx, cy) = (x, base - hh * 0.75);
        for k in 0..8 {
            let a = PI * k as f64 / 4.0;
            self.oval(g, cx + hh * 0.13 * a.cos(), cy + hh * 0.13 * a.sin(), hh * 0.08, hh * 0.08, petal, 0.9);
        }
        self.oval(g, cx, cy, hh * 0.08, hh * 0.08, mid, 1.0);
    }

    /// Облако: несколько кругов, снизу темнее, сверху светлее.
    fn cloud(&self, g: &G, x: f64, y: f64, r: f64, col: u32) {
        for (dx, dy, k, t) in [(-1.1, 0.25, 0.7, 0.75), (1.1, 0.25, 0.75, 0.75), (0.0, 0.3, 0.85, 0.8), (-0.45, -0.25, 0.8, 0.95), (0.5, -0.15, 0.9, 0.95)] {
            self.oval(g, x + dx * r, y + dy * r, k * r, k * r * 0.8, col, t);
        }
    }

    /// Тыква: дольки и хвостик.
    fn pumpkin(&self, g: &G, x: f64, base: f64, r: f64) {
        let c = 0xef6c00;
        for (dx, t) in [(-0.45, 0.8), (0.45, 0.8), (0.0, 1.0)] {
            self.oval(g, x + dx * r, base - r * 0.72, r * 0.55, r * 0.72, c, t);
        }
        self.shape_t(g, &[(x - r * 0.08, base - r * 1.4), (x + r * 0.1, base - r * 1.4), (x + r * 0.05, base - r * 1.75), (x - r * 0.02, base - r * 1.75)], 0x6d8b2f, 0.9);
    }

    /// Домик: стены, крыша со снегом, светящееся окно, труба.
    fn house(&self, g: &G, x: f64, base: f64, w: f64, snow: bool) {
        let h = w * 0.6;
        self.shape_t(g, &[(x - w / 2.0, base), (x + w / 2.0, base), (x + w / 2.0, base - h), (x - w / 2.0, base - h)], 0x8d6e63, 0.85);
        self.shape_t(g, &[(x - w * 0.62, base - h), (x + w * 0.62, base - h), (x, base - h - w * 0.45)], 0x5d4037, 0.95);
        if snow {
            self.shape_t(g, &[(x - w * 0.62, base - h), (x, base - h - w * 0.45), (x + w * 0.62, base - h), (x + w * 0.5, base - h + w * 0.06), (x, base - h - w * 0.36), (x - w * 0.5, base - h + w * 0.06)], 0xffffff, 0.95);
        }
        self.shape_t(g, &[(x + w * 0.22, base - h - w * 0.2), (x + w * 0.34, base - h - w * 0.2), (x + w * 0.34, base - h - w * 0.42), (x + w * 0.22, base - h - w * 0.42)], 0x6d4c41, 0.9);
        let (wx, wy, ws) = (x - w * 0.18, base - h * 0.62, w * 0.2);
        self.glow(g, wx, wy, ws * 0.8, 0xffcc66, 0.9);
        self.shape_t(g, &[(wx - ws / 2.0, wy - ws / 2.0), (wx + ws / 2.0, wy - ws / 2.0), (wx + ws / 2.0, wy + ws / 2.0), (wx - ws / 2.0, wy + ws / 2.0)], 0xffcc66, 1.4);
    }

    /// Снеговик: три кома, глазки, нос-морковка, шарф и ведро.
    fn snowman(&self, g: &G, x: f64, base: f64, hh: f64) {
        let r = [hh * 0.22, hh * 0.16, hh * 0.12];
        let mut y = base;
        let mut cy = [0.0; 3];
        for k in 0..3 {
            cy[k] = y - r[k];
            self.oval(g, x, cy[k], r[k], r[k] * 0.95, 0xffffff, 1.2 - 0.1 * k as f64);
            y -= r[k] * 1.75;
        }
        let s = |v: f64| v * self.sc;
        self.dot(g, x - r[2] * 0.35, cy[2] - r[2] * 0.15, s(0.8), 0x222222, 1.0);
        self.dot(g, x + r[2] * 0.35, cy[2] - r[2] * 0.15, s(0.8), 0x222222, 1.0);
        self.shape_t(g, &[(x, cy[2]), (x + r[2] * 0.9, cy[2] + r[2] * 0.15), (x, cy[2] + r[2] * 0.25)], 0xff7043, 1.3);
        self.shape_t(g, &[(x - r[1] * 0.9, cy[1] - r[1] * 0.75), (x + r[1] * 0.9, cy[1] - r[1] * 0.75), (x + r[1] * 0.8, cy[1] - r[1] * 0.45), (x - r[1] * 0.8, cy[1] - r[1] * 0.45)], 0xe53935, 1.2);
        self.shape_t(g, &[(x - r[2] * 0.6, cy[2] - r[2] * 0.75), (x + r[2] * 0.6, cy[2] - r[2] * 0.75), (x + r[2] * 0.45, cy[2] - r[2] * 1.5), (x - r[2] * 0.45, cy[2] - r[2] * 1.5)], 0x546e7a, 1.1);
        let arm = alpha(mix(self.bg, 0x6d4c41, 0.8), 1.0);
        g.lines(&[(x - r[1] * 0.9, cy[1]), (x - r[1] * 1.9, cy[1] - r[1] * 0.8)], arm, s(1.2));
        g.lines(&[(x + r[1] * 0.9, cy[1]), (x + r[1] * 1.9, cy[1] - r[1] * 0.6)], arm, s(1.2));
    }

    /// Подарки: коробки с лентами.
    fn gifts(&self, g: &G, x: f64, base: f64, sz: f64, cols: [u32; 3]) {
        for (k, (dx, w, h)) in [(-1.1, 1.0, 0.8), (0.0, 1.2, 1.0), (1.15, 0.8, 0.65)].into_iter().enumerate() {
            let (l, r, t) = (x + dx * sz - w * sz / 2.0, x + dx * sz + w * sz / 2.0, base - h * sz);
            self.shape_t(g, &[(l, base), (r, base), (r, t), (l, t)], cols[k], 1.1);
            let m = (l + r) / 2.0;
            let rib = if self.style == "graphite" || self.style == "hud" { mix(self.bg, 0xffd54f, 0.8) } else { alpha(0xffd54f, 0.9) };
            g.lines(&[(m, base), (m, t)], rib, 1.2 * self.sc);
            g.lines(&[(l, (base + t) / 2.0), (r, (base + t) / 2.0)], rib, 1.2 * self.sc);
            self.oval(g, m - sz * 0.12, t - sz * 0.08, sz * 0.12, sz * 0.08, 0xffd54f, 1.1);
            self.oval(g, m + sz * 0.12, t - sz * 0.08, sz * 0.12, sz * 0.08, 0xffd54f, 1.1);
        }
    }

    /// Радуга: дуги семи цветов.
    fn rainbow(&self, g: &G, x: f64, base: f64, r: f64) {
        let cols = [0xe53935, 0xfb8c00, 0xfdd835, 0x43a047, 0x1e88e5, 0x3949ab, 0x8e24aa];
        let a = if self.style == "neon" || self.style == "terminal" { 0.85 } else { 0.5 };
        for (k, c) in cols.iter().enumerate() {
            let rr = r - k as f64 * 2.2 * self.sc;
            let pts: Vec<(f64, f64)> = (0..=24).map(|i| {
                let t = PI + PI * i as f64 / 24.0;
                (x + rr * t.cos(), base + rr * t.sin())
            }).collect();
            g.lines(&pts, alpha(*c, a), 2.2 * self.sc);
        }
    }

    /// Подсолнух: высокий стебель, листья, жёлтые лепестки и тёмная серединка.
    fn sunflower(&self, g: &G, x: f64, base: f64, hh: f64) {
        g.lines(&[(x, base), (x, base - hh * 0.8)], alpha(mix(self.bg, 0x558b2f, 0.8), 1.0), (hh * 0.05).max(1.2));
        self.shape_t(g, &[(x, base - hh * 0.35), (x - hh * 0.25, base - hh * 0.5), (x - hh * 0.05, base - hh * 0.45)], 0x558b2f, 0.9);
        self.shape_t(g, &[(x, base - hh * 0.5), (x + hh * 0.25, base - hh * 0.62), (x + hh * 0.05, base - hh * 0.6)], 0x558b2f, 0.9);
        let (cx, cy) = (x, base - hh * 0.85);
        for k in 0..12 {
            let a = PI * k as f64 / 6.0;
            self.oval(g, cx + hh * 0.13 * a.cos(), cy + hh * 0.13 * a.sin(), hh * 0.07, hh * 0.07, 0xfdd835, 1.0);
        }
        self.oval(g, cx, cy, hh * 0.09, hh * 0.09, 0x5d4037, 1.2);
    }

    /// Грибы: ножка и шляпка в белых точках.
    fn mushroom(&self, g: &G, x: f64, base: f64, hh: f64) {
        self.shape_t(g, &[(x - hh * 0.12, base), (x + hh * 0.12, base), (x + hh * 0.09, base - hh * 0.5), (x - hh * 0.09, base - hh * 0.5)], 0xf5f0e1, 1.0);
        let cap: Vec<(f64, f64)> = (0..=16).map(|i| {
            let t = PI + PI * i as f64 / 16.0;
            (x + hh * 0.42 * t.cos(), base - hh * 0.5 + hh * 0.42 * t.sin())
        }).collect();
        self.shape_t(g, &cap, 0xd32f2f, 1.15);
        for (dx, dy) in [(-0.2, -0.65), (0.15, -0.75), (0.02, -0.58)] {
            self.dot(g, x + dx * hh, base + dy * hh, (hh * 0.05).max(0.8), 0xffffff, 0.9);
        }
    }

    /// Луна: диск, тень-полумесяц, свечение.
    fn moon(&self, g: &G, x: f64, y: f64, r: f64) {
        self.glow(g, x, y, r, 0xfff3c4, 0.7);
        self.oval(g, x, y, r, r, 0xfff3c4, 1.4);
        if self.style == "graphite" || self.style == "hud" {
            // тень полумесяца — цветом неба в этой точке, чтобы не было «заплатки»
            let c = self.sky_at(x + r * 0.5, y);
            g.ellipse(x - r * 0.45, y - r * 1.05, x + r * 1.45, y + r * 0.85, c);
        }
    }

    fn dot(&self, g: &G, x: f64, y: f64, r: f64, col: u32, a: f64) {
        match self.style {
            "neon" => {
                g.ellipse(x - r * 2.6, y - r * 2.6, x + r * 2.6, y + r * 2.6, alpha(col, 0.12 * a));
                g.ellipse(x - r, y - r, x + r, y + r, alpha(col, a));
            }
            "hud" | "terminal" => g.polygon(&[(x - r, y - r), (x + r, y - r), (x + r, y + r), (x - r, y + r)], alpha(col, a)),
            _ => g.ellipse(x - r, y - r, x + r, y + r, alpha(col, a)),
        }
    }

    /// Цвет фона шапки в точке: фон окна, справа проступает небо.
    fn sky_at(&self, x: f64, y: f64) -> u32 {
        let (top, bot, amax, x0) = self.sky;
        let (w, h) = (self.w as f64, self.h as f64);
        let tint = if self.style == "terminal" { 0.0 } else { 0.10 * (y / h).clamp(0.0, 1.0) };
        let base = mix(self.bg, self.pal().0, tint);
        if amax <= 0.0 || x <= x0 {
            return base;
        }
        let a = (((x - x0) / (w - x0)).clamp(0.0, 1.0)).powf(0.8) * amax;
        mix(base, mix(top, bot, (y / h).clamp(0.0, 1.0)), a)
    }

    /// Небо по сезону и времени суток (по часам компьютера).
    fn choose_sky(&mut self) {
        let hour = unsafe {
            let mut st: windows_sys::Win32::Foundation::SYSTEMTIME = std::mem::zeroed();
            windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut st);
            st.wHour as u32
        };
        // для снимков-превью время суток можно задать: NM_PHASE=0/1/2
        let forced = std::env::var("NM_PHASE").ok().and_then(|v| v.parse::<u8>().ok());
        let winter = matches!(self.key, "ny" | "winter");
        // зимой темнеет раньше
        let (dawn, day, dusk, night) = if winter { (7, 9, 16, 18) } else { (5, 7, 19, 21) };
        self.phase = if hour >= day && hour < dusk { 0 } else if (hour >= dawn && hour < day) || (hour >= dusk && hour < night) { 1 } else { 2 };
        if let Some(p) = forced {
            self.phase = p.min(2);
        }
        let (top, bot) = match (self.phase, self.key) {
            (0, "ny" | "winter") => (0x8fb8e0, 0xe6f0fa),
            (0, "autumn") => (0x7fa6c9, 0xe9d8bd),
            (0, _) => (0x3f97dc, 0xbfe2ff),
            (1, _) => (0x3c3a78, 0xff9d6c),
            _ => (0x0a1230, 0x2b376b),
        };
        let amax = match self.style { "terminal" => 0.0, "neon" => 0.35, "hud" => 0.6, _ => 0.8 };
        self.sky = (top, bot, amax, self.w as f64 * 0.42);
        self.back = mix(self.sky_at(self.w as f64, self.h as f64 * 0.8), self.bg, 0.15);
    }

    /// Звёзды в небе справа.
    fn stars(&mut self, g: &G, n: usize) {
        let (w, h) = (self.w as f64, self.h as f64);
        for _ in 0..n {
            let x = self.rand(w * 0.5, w - self.s(4.0));
            let y = self.rand(h * 0.08, h * 0.6);
            let r = self.rand(0.5, 1.3) * self.sc;
            let a = self.rand(0.35, 0.95);
            g.ellipse(x - r, y - r, x + r, y + r, alpha(0xffffff, a));
        }
    }

    /// Солнце с лучами (днём) или низкое оранжевое (на закате).
    fn sun(&self, g: &G, x: f64, y: f64, r: f64) {
        let col = if self.phase == 1 { 0xff8a50 } else if matches!(self.key, "ny" | "winter") { 0xfff1b8 } else { 0xffc928 };
        self.glow(g, x, y, r * 1.3, col, 1.0);
        if self.phase == 0 && self.style != "terminal" {
            for k in 0..12 {
                let a = PI * k as f64 / 6.0 + 0.13;
                let (r0, r1) = (r * 1.35, r * if k % 2 == 0 { 1.9 } else { 1.65 });
                g.lines(&[(x + r0 * a.cos(), y + r0 * a.sin()), (x + r1 * a.cos(), y + r1 * a.sin())], alpha(col, 0.75), 1.4 * self.sc);
            }
        }
        self.oval(g, x, y, r, r, col, 1.6);
        if self.style == "graphite" || self.style == "hud" {
            self.oval(g, x - r * 0.3, y - r * 0.3, r * 0.4, r * 0.4, 0xffffff, 0.3);
        }
    }

    /// Солнце или луна со звёздами — по времени суток.
    fn sky_light(&mut self, g: &G, x: f64, y: f64, r: f64) {
        match self.phase {
            0 => self.sun(g, x, y, r),
            1 if !matches!(self.key, "ny" | "winter") => self.sun(g, x, self.h as f64 * 0.72, r * 1.15),
            _ => {
                self.stars(g, 26);
                self.moon(g, x, y, r * 0.75);
            }
        }
    }

    /// Птицы «галочками».
    fn birds(&self, g: &G, x: f64, y: f64, sz: f64, n: usize) {
        let col = if self.phase == 2 { 0xb0bec5 } else { 0x37474f };
        for k in 0..n {
            let (bx, by) = (x + k as f64 * sz * 2.6, y + ((k as f64 * 1.7).sin()) * sz * 0.9 + (k % 2) as f64 * sz * 0.6);
            g.lines(&[(bx - sz, by - sz * 0.45), (bx - sz * 0.35, by - sz * 0.05), (bx, by + sz * 0.2), (bx + sz * 0.35, by - sz * 0.05), (bx + sz, by - sz * 0.45)],
                    alpha(mix(self.back, col, 0.85), 0.95), 1.2 * self.sc);
        }
    }

    /// Бабочка.
    fn butterfly(&self, g: &G, x: f64, y: f64, sz: f64, col: u32) {
        self.oval(g, x - sz * 0.55, y - sz * 0.3, sz * 0.55, sz * 0.45, col, 1.2);
        self.oval(g, x + sz * 0.55, y - sz * 0.3, sz * 0.55, sz * 0.45, col, 1.2);
        self.oval(g, x - sz * 0.4, y + sz * 0.35, sz * 0.35, sz * 0.3, col, 1.0);
        self.oval(g, x + sz * 0.4, y + sz * 0.35, sz * 0.35, sz * 0.3, col, 1.0);
        g.lines(&[(x, y - sz * 0.6), (x, y + sz * 0.6)], alpha(0x3e2723, 0.9), 1.2 * self.sc);
    }

    /// Деревянный забор (со снегом на столбиках).
    fn fence(&self, g: &G, x0: f64, x1: f64, base: f64, hh: f64, snow: bool) {
        let wood = 0x8d6e63;
        let step = hh * 0.55;
        let mut x = x0;
        while x <= x1 {
            self.shape_t(g, &[(x - hh * 0.1, base), (x + hh * 0.1, base), (x + hh * 0.1, base - hh), (x, base - hh * 1.15), (x - hh * 0.1, base - hh)], wood, 0.9);
            if snow {
                self.oval(g, x, base - hh * 1.12, hh * 0.16, hh * 0.08, 0xffffff, 1.0);
            }
            x += step;
        }
        for k in [0.35, 0.75] {
            let y = base - hh * k;
            self.shape_t(g, &[(x0 - hh * 0.15, y - hh * 0.05), (x1 + hh * 0.15, y - hh * 0.05), (x1 + hh * 0.15, y + hh * 0.05), (x0 - hh * 0.15, y + hh * 0.05)], 0x795548, 0.9);
        }
    }

    /// Фонарь; светится в сумерках и ночью.
    fn lamp(&self, g: &G, x: f64, base: f64, hh: f64) {
        let pole = 0x455a64;
        self.shape_t(g, &[(x - hh * 0.03, base), (x + hh * 0.03, base), (x + hh * 0.03, base - hh), (x - hh * 0.03, base - hh)], pole, 1.0);
        self.shape_t(g, &[(x - hh * 0.11, base - hh), (x + hh * 0.11, base - hh), (x + hh * 0.07, base - hh * 1.14), (x - hh * 0.07, base - hh * 1.14)], 0x263238, 1.0);
        let lit = self.phase > 0;
        let c = if lit { 0xffd27a } else { 0xcfd8dc };
        if lit {
            self.glow(g, x, base - hh * 0.95, hh * 0.22, c, 1.0);
            g.polygon(&[(x - hh * 0.06, base - hh * 0.92), (x + hh * 0.06, base - hh * 0.92), (x + hh * 0.35, base), (x - hh * 0.35, base)], alpha(c, 0.08));
        }
        self.oval(g, x, base - hh * 0.95, hh * 0.07, hh * 0.06, c, 1.5);
    }

    /// Дым из трубы.
    fn smoke(&self, g: &G, x: f64, y: f64, sz: f64) {
        for k in 0..5 {
            let kk = k as f64;
            let r = sz * (0.5 + kk * 0.25);
            g.ellipse(x + kk * sz * 0.7 - r, y - kk * sz * 1.1 - r, x + kk * sz * 0.7 + r, y - kk * sz * 1.1 + r, alpha(0xcfd8dc, 0.32 - kk * 0.05));
        }
    }

    /// Стог сена.
    fn haystack(&self, g: &G, x: f64, base: f64, r: f64) {
        self.oval(g, x, base - r * 0.55, r, r * 0.7, 0xd4a64a, 1.1);
        self.oval(g, x - r * 0.2, base - r * 0.8, r * 0.55, r * 0.4, 0xe8c26a, 0.9);
        for k in 0..6 {
            let xx = x - r * 0.75 + k as f64 * r * 0.3;
            g.lines(&[(xx, base - r * 0.1), (xx + r * 0.12, base - r * 0.9)], alpha(0xa1772e, 0.6), 1.0 * self.sc);
        }
    }

    /// Куст.
    fn bush(&self, g: &G, x: f64, base: f64, r: f64, col: u32) {
        for (dx, dy, k, t) in [(-0.6, 0.0, 0.6, 0.8), (0.6, 0.0, 0.65, 0.8), (0.0, -0.3, 0.75, 1.0)] {
            self.oval(g, x + dx * r, base - r * 0.45 + dy * r, k * r, k * r * 0.8, col, t);
        }
    }

    /// Гирлянда: провод дугой и лампочки.
    fn garland(&self, g: &G, x0: f64, x1: f64, y: f64, sag: f64) {
        let n = 16;
        let pts: Vec<(f64, f64)> = (0..=n).map(|k| {
            let t = k as f64 / n as f64;
            (x0 + (x1 - x0) * t, y + sag * (1.0 - (2.0 * t - 1.0).powi(2)))
        }).collect();
        g.lines(&pts, alpha(0x263238, 0.8), 1.0 * self.sc);
        for (k, (x, yy)) in pts.iter().enumerate().skip(1).step_by(2) {
            let c = BULBS[k % BULBS.len()];
            self.glow(g, *x, *yy + self.s(2.5), self.s(2.0), c, 0.7);
            self.oval(g, *x, *yy + self.s(2.5), self.s(1.8), self.s(2.4), c, 1.6);
        }
    }

    fn build_styled(&mut self, dc: HDC) {
        unsafe {
            let mem = CreateCompatibleDC(dc);
            self.scene = CreateCompatibleBitmap(dc, self.w, self.h);
            let old = SelectObject(mem, self.scene);
            let (w, h) = (self.w as f64, self.h as f64);
            let scv = self.sc;
            let s = move |v: f64| v * scv;
            let (c1, c2, c3, _) = self.pal();
            let g = G::new(mem);
            self.choose_sky();
            // фон — как у окна, книзу чуть тонируется цветом сезона; справа проступает небо
            let (cols, rows) = (40, 12);
            for i in 0..rows {
                for j in 0..cols {
                    let (x0, y0) = (w * j as f64 / cols as f64, h * i as f64 / rows as f64);
                    let (x1, y1) = (x0 + w / cols as f64 + 1.0, y0 + h / rows as f64 + 1.0);
                    g.polygon(&[(x0, y0), (x1, y0), (x1, y1), (x0, y1)], self.sky_at((x0 + x1) / 2.0, (y0 + y1) / 2.0));
                }
            }
            let _ = c1;
            if self.style == "hud" {
                // косая штриховка справа
                let mut x = w * 0.55;
                while x < w + h {
                    g.lines(&[(x, h), (x + h, 0.0)], alpha(0xffffff, 0.035), s(6.0));
                    x += s(18.0);
                }
            }
            if self.style == "terminal" {
                // рамка как у панелей btop
                g.lines(&[(s(4.0), s(4.0)), (w - s(4.0), s(4.0)), (w - s(4.0), h - s(3.0)), (s(4.0), h - s(3.0)), (s(4.0), s(4.0))],
                        alpha(c1, 0.45), 1.0 * self.sc);
            }
            let base = h - s(4.0);
            // сцена справа — подробные объекты в манере интерфейса
            let night = self.phase == 2;
            match self.key {
                "ny" => {
                    self.sky_light(&g, w - s(250.0), h * 0.34, s(10.0));
                    // сугробы
                    self.oval(&g, w - s(120.0), base + s(6.0), s(170.0), s(12.0), 0xeaf2ff, 0.55);
                    self.house(&g, w - s(330.0), base, s(30.0), true);
                    self.smoke(&g, w - s(323.0), base - s(36.0), s(2.6));
                    self.lamp(&g, w - s(290.0), base, s(34.0));
                    self.fence(&g, w - s(275.0), w - s(215.0), base, s(9.0), true);
                    self.spruce(&g, w - s(132.0), base, s(34.0), c1, 0.6, Some((c2, c3, 0x42a5f5)));
                    self.spruce(&g, w - s(46.0), base, s(46.0), c1, 0.6, Some((c2, c3, 0x42a5f5)));
                    self.spruce(&g, w - s(92.0), base, s(30.0), c1, 0.6, Some((c3, c2, 0xab47bc)));
                    // звезда на большой ели
                    let (sx, sy, r) = (w - s(46.0), base - s(46.0) - s(2.0), s(4.5));
                    self.glow(&g, sx, sy, r, c3, 0.8);
                    let star: Vec<(f64, f64)> = (0..10).map(|k| {
                        let a = -PI / 2.0 + PI * k as f64 / 5.0;
                        let rr = if k % 2 == 0 { r } else { r * 0.45 };
                        (sx + rr * a.cos(), sy + rr * a.sin())
                    }).collect();
                    self.shape_t(&g, &star, c3, 1.5);
                    // подарки под ёлкой, снеговик, гирлянда через всю сцену
                    self.gifts(&g, w - s(46.0), base, s(6.0), [c2, 0x42a5f5, 0xab47bc]);
                    self.gifts(&g, w - s(118.0), base, s(4.5), [0xffd54f, c2, 0x66bb6a]);
                    self.snowman(&g, w - s(180.0), base, s(30.0));
                    self.garland(&g, w * 0.5, w - s(8.0), s(4.0), s(9.0));
                }
                "winter" => {
                    self.sky_light(&g, w - s(270.0), h * 0.32, s(10.0));
                    if !night {
                        self.cloud(&g, w - s(190.0), h * 0.26, s(7.0), 0xffffff);
                    }
                    self.oval(&g, w - s(140.0), base + s(8.0), s(190.0), s(14.0), 0xeaf2ff, 0.6);
                    self.house(&g, w - s(170.0), base, s(30.0), true);
                    self.smoke(&g, w - s(163.0), base - s(36.0), s(2.6));
                    self.lamp(&g, w - s(132.0), base, s(32.0));
                    self.fence(&g, w - s(330.0), w - s(250.0), base, s(9.0), true);
                    // снегири на заборе
                    for x in [w - s(312.0), w - s(285.0)] {
                        self.oval(&g, x, base - s(11.5), s(2.4), s(2.0), 0xe53935, 1.3);
                        self.oval(&g, x + s(1.6), base - s(13.4), s(1.5), s(1.4), 0x263238, 1.3);
                    }
                    self.spruce(&g, w - s(40.0), base, s(44.0), c1, 1.0, None);
                    self.spruce(&g, w - s(84.0), base, s(32.0), c1, 1.0, None);
                    self.spruce(&g, w - s(108.0), base, s(24.0), c1, 1.0, None);
                    self.spruce(&g, w - s(225.0), base, s(28.0), c1, 1.0, None);
                    self.snowman(&g, w - s(212.0), base, s(26.0));
                }
                "spring" => {
                    self.sky_light(&g, w - s(70.0), h * 0.32, s(10.0));
                    if !night {
                        self.cloud(&g, w - s(240.0), h * 0.28, s(7.0), 0xffffff);
                        self.cloud(&g, w - s(140.0), h * 0.2, s(5.0), 0xffffff);
                        self.birds(&g, w - s(330.0), h * 0.3, s(3.0), 3);
                    }
                    // холм с травой
                    self.oval(&g, w - s(120.0), base + s(10.0), s(190.0), s(16.0), 0x6aa84f, 0.7);
                    if self.phase == 0 {
                        self.rainbow(&g, w - s(300.0), base + s(4.0), s(40.0));
                    }
                    self.bush(&g, w - s(255.0), base, s(9.0), 0x7cb342);
                    self.deciduous(&g, w - s(190.0), base, s(40.0), &[0xf8bbd0, 0xf48fb1, 0xfce4ec, 0xffffff]);
                    self.deciduous(&g, w - s(345.0), base, s(30.0), &[0xfce4ec, 0xffffff, 0xf8bbd0]);
                    for (k, x0) in [w - s(30.0), w - s(56.0), w - s(84.0), w - s(112.0), w - s(140.0)].into_iter().enumerate() {
                        if k % 2 == 0 {
                            self.tulip(&g, x0, base, s(26.0 - 4.0 * (k % 3) as f64), [c2, 0xe53935, 0xffd54f][k % 3]);
                        } else {
                            self.daisy(&g, x0, base, s(22.0), 0xffffff, c3);
                        }
                    }
                    if !night {
                        self.butterfly(&g, w - s(160.0), base - s(34.0), s(3.5), 0xffb74d);
                        self.butterfly(&g, w - s(98.0), base - s(40.0), s(3.0), 0x64b5f6);
                    }
                    // травинки
                    let mut x = w - s(300.0);
                    while x < w {
                        let hh = s(4.0) + s(3.0) * ((x * 0.37).sin().abs());
                        g.lines(&[(x, base + s(2.0)), (x + s(1.5), base - hh)], alpha(mix(self.back, 0x7cb342, 0.7), 1.0), 1.0 * self.sc);
                        x += s(5.0);
                    }
                }
                "summer" => {
                    self.sky_light(&g, w - s(76.0), h * 0.38, s(12.0));
                    if !night {
                        self.cloud(&g, w - s(160.0), h * 0.3, s(9.0), 0xffffff);
                        self.cloud(&g, w - s(300.0), h * 0.22, s(6.0), 0xffffff);
                        self.birds(&g, w - s(240.0), h * 0.42, s(3.0), 2);
                    }
                    // холмы
                    self.oval(&g, w - s(230.0), base + s(12.0), s(130.0), s(18.0), 0x43a047, 0.6);
                    self.oval(&g, w - s(60.0), base + s(14.0), s(110.0), s(20.0), 0x66bb6a, 0.7);
                    self.fence(&g, w - s(350.0), w - s(270.0), base, s(9.0), false);
                    self.bush(&g, w - s(255.0), base, s(9.0), 0x388e3c);
                    self.deciduous(&g, w - s(30.0), base, s(44.0), &[0x2e7d32, 0x43a047, 0x66bb6a]);
                    self.sunflower(&g, w - s(200.0), base, s(40.0));
                    self.sunflower(&g, w - s(222.0), base, s(30.0));
                    self.sunflower(&g, w - s(130.0), base, s(26.0));
                    if night {
                        // светлячки
                        for k in 0..9 {
                            let (x, y) = (w - s(300.0) + s(31.0) * k as f64, base - s(10.0) - s(9.0) * ((k as f64 * 1.9).sin().abs()));
                            self.glow(&g, x, y, s(1.2), 0xd4ff6a, 1.0);
                            g.ellipse(x - s(0.9), y - s(0.9), x + s(0.9), y + s(0.9), alpha(0xeaff9a, 0.95));
                        }
                    } else {
                        self.butterfly(&g, w - s(165.0), base - s(30.0), s(3.5), 0xff8a65);
                        self.butterfly(&g, w - s(300.0), base - s(24.0), s(3.0), 0xba68c8);
                    }
                }
                _ => {
                    self.sky_light(&g, w - s(260.0), h * 0.34, s(10.0));
                    if !night {
                        self.cloud(&g, w - s(150.0), h * 0.24, s(8.0), 0xeceff1);
                        // птицы улетают на юг
                        self.birds(&g, w - s(330.0), h * 0.28, s(2.6), 5);
                    }
                    self.oval(&g, w - s(140.0), base + s(8.0), s(200.0), s(13.0), 0x8d5524, 0.6);
                    self.fence(&g, w - s(345.0), w - s(285.0), base, s(9.0), false);
                    self.haystack(&g, w - s(240.0), base, s(14.0));
                    self.deciduous(&g, w - s(48.0), base, s(46.0), &[0xe65100, 0xff8f00, 0xffca28, 0xd84315]);
                    self.deciduous(&g, w - s(120.0), base, s(36.0), &[0xffb300, 0xf57c00, 0xc62828]);
                    self.pumpkin(&g, w - s(165.0), base, s(7.0));
                    self.pumpkin(&g, w - s(182.0), base, s(5.0));
                    self.mushroom(&g, w - s(84.0), base, s(12.0));
                    self.mushroom(&g, w - s(74.0), base, s(8.0));
                    self.mushroom(&g, w - s(205.0), base, s(10.0));
                    // опавшие листья у корней
                    for k in 0..22 {
                        let x = w - s(210.0) + s(9.0) * k as f64;
                        let c = [0xe65100, 0xffb300, 0xd84315][k % 3];
                        self.oval(&g, x, base - s(1.0) - s(1.5) * (k % 2) as f64, s(3.0), s(1.4), c, 0.9);
                    }
                }
            }
            // линия снизу — граница с окном
            let line = match self.style { "neon" => c2, "hud" => 0xff8a1f, _ => mix(self.bg, c1, 0.5) };
            let lw = if self.style == "hud" { 2.0 } else { 1.0 };
            g.lines(&[(0.0, h - lw * self.sc / 2.0), (w, h - lw * self.sc / 2.0)], line, lw * self.sc);
            if self.style == "neon" {
                g.lines(&[(0.0, h - s(2.0)), (w, h - s(2.0))], alpha(line, 0.25), 4.0 * self.sc);
            }
            drop(g);
            // подпись сезона слева — шрифтом интерфейса
            let face = crate::style::get().font_b;
            let f = crate::util::w(face);
            let hf = CreateFontW(-(s(if self.style == "hud" { 15.0 } else { 14.0 }) as i32), 0, 0, 0,
                                 crate::style::get().bold_w as i32, 0, 0, 0, 1, 0, 0, 5, 0, f.as_ptr());
            let of = SelectObject(mem, hf);
            SetBkMode(mem, 1);
            let tc = match self.style { "neon" => c2, "terminal" => c1, "hud" => 0xe8eaed, _ => mix(self.bg, 0xffffff, 0.75) };
            SetTextColor(mem, ((tc & 0xff) << 16) | (tc & 0xff00) | ((tc >> 16) & 0xff));
            let txt = crate::util::w(&self.greeting());
            let x0 = if self.style == "hud" { s(26.0) } else { s(18.0) };
            let mut sz = windows_sys::Win32::Foundation::SIZE { cx: 0, cy: 0 };
            GetTextExtentPoint32W(mem, txt.as_ptr(), (txt.len() - 1) as i32, &mut sz);
            TextOutW(mem, x0 as i32, ((h - sz.cy as f64) / 2.0) as i32, txt.as_ptr(), (txt.len() - 1) as i32);
            SelectObject(mem, of);
            DeleteObject(hf);
            if self.style == "hud" {
                let g = G::new(mem);
                g.polygon(&[(s(14.0), h * 0.3), (s(18.0), h * 0.3), (s(18.0), h * 0.7), (s(14.0), h * 0.7)], 0xff8a1f);
            }
            SelectObject(mem, old);
            DeleteDC(mem);
        }
    }

    fn draw_styled(&mut self, dc: HDC) {
        unsafe {
            let mem = CreateCompatibleDC(dc);
            let old = SelectObject(mem, self.scene);
            BitBlt(dc, 0, 0, self.w, self.h, mem, 0, 0, SRCCOPY);
            SelectObject(mem, old);
            DeleteDC(mem);
        }
        let g = G::new(dc);
        let s = |v: f64| v * self.sc;
        let (w, t) = (self.w as f64, self.t as f64);
        let (_, c2, c3, cp) = self.pal();
        if self.key == "ny" {
            // гирлянда: тонкий провод и огоньки, мигают по очереди
            let pts: Vec<(f64, f64)> = (0..=60).map(|i| (w * i as f64 / 60.0, s(3.0) + s(6.0) * (PI * i as f64 / 12.0).sin().abs())).collect();
            g.lines(&pts, alpha(mix(self.bg, 0xffffff, 0.3), 0.8), 1.0 * self.sc);
            let ph = (self.t / 10) as usize;
            let cols = [c2, c3, self.pal().0, cp];
            for (k, i) in (1..60).step_by(2).enumerate() {
                let x = w * i as f64 / 60.0;
                let y = s(3.0) + s(6.0) * (PI * i as f64 / 12.0).sin().abs() + s(3.0);
                let on = (k + ph) % 3 != 0;
                self.dot(&g, x, y, s(2.0), cols[k % 4], if on { 0.95 } else { 0.3 });
            }
        }
        // звёзды мерцают
        if self.key == "ny" || self.key == "winter" {
            for k in 0..14 {
                let x = w * (0.3 + 0.045 * k as f64) + s(7.0) * ((k * 37) % 11) as f64;
                let y = s(8.0) + s(4.0) * ((k * 53) % 7) as f64;
                let tw = 0.35 + 0.55 * ((t * 0.07 + k as f64 * 1.7).sin() * 0.5 + 0.5);
                self.dot(&g, x, y, s(0.9), 0xffffff, tw);
            }
        }
        // падающая звезда — раз в несколько секунд
        if self.key == "ny" || self.key == "winter" {
            let cyc = (self.t % 260) as f64;
            if cyc < 26.0 {
                let k = cyc / 26.0;
                let (x0, y0) = (w * 0.62 - s(90.0) * k, s(6.0) + s(22.0) * k);
                let tail = s(20.0);
                g.lines(&[(x0, y0), (x0 + tail, y0 - tail * 0.25)], alpha(0xffffff, 0.25 * (1.0 - k)), 2.0 * self.sc);
                g.lines(&[(x0, y0), (x0 + tail * 0.5, y0 - tail * 0.12)], alpha(0xffffff, 0.8 * (1.0 - k)), 1.2 * self.sc);
            }
        }
        // дым из трубы
        if self.key == "winter" && self.style != "terminal" {
            let (cx, cy) = (w - s(170.0) + s(28.0) * 0.28, self.h as f64 - s(4.0) - s(30.0) * 0.6 - s(30.0) * 0.42);
            for k in 0..5 {
                let ph = ((t * 0.02 + k as f64 * 0.2) % 1.0 + 1.0) % 1.0;
                let r = s(2.0) + s(4.0) * ph;
                self.oval(&g, cx + s(6.0) * ph + s(2.0) * (t * 0.05 + k as f64).sin(), cy - s(22.0) * ph, r, r * 0.8, 0xcfd8dc, 0.6 * (1.0 - ph));
            }
        }
        // пчела над подсолнухами
        if self.key == "summer" {
            let x = w - s(210.0) + s(30.0) * (t * 0.02).sin();
            let y = self.h as f64 * 0.45 + s(6.0) * (t * 0.05).cos();
            self.oval(&g, x, y, s(3.0), s(2.0), 0xfdd835, 1.4);
            g.lines(&[(x - s(1.0), y - s(2.0)), (x - s(1.0), y + s(2.0))], alpha(0x222222, 0.9), 1.0 * self.sc);
            let f = (t * 0.6).sin().abs();
            self.oval(&g, x - s(1.0), y - s(3.0) * f - s(1.0), s(1.8), s(1.2), 0xffffff, 0.8);
        }
        // птицы летят
        if self.key == "summer" {
            for k in 0..3 {
                let x = (t * 0.6 + k as f64 * s(40.0)) % (w + s(60.0)) - s(30.0);
                let y = s(14.0) + s(6.0) * k as f64 + s(2.0) * (t * 0.05 + k as f64).sin();
                let f = s(3.5) * (0.6 + 0.4 * (t * 0.25 + k as f64).sin());
                g.lines(&[(x - s(5.0), y - f), (x, y), (x + s(5.0), y - f)], alpha(mix(self.bg, 0xffffff, 0.6), 0.9), 1.3 * self.sc);
            }
        }
        // бабочка порхает
        if self.key == "spring" {
            let x = w - s(250.0) + s(60.0) * (t * 0.012).sin();
            let y = self.h as f64 * 0.4 + s(8.0) * (t * 0.031).sin();
            let f = (t * 0.4).sin().abs() * 0.8 + 0.2;
            self.oval(&g, x - s(3.0) * f, y, s(3.0) * f, s(2.4), c2, 1.2);
            self.oval(&g, x + s(3.0) * f, y, s(3.0) * f, s(2.4), c2, 1.2);
        }
        if self.key == "summer" && self.style != "terminal" {
            let (sx, sy) = (w - s(76.0), self.h as f64 * 0.42);
            for k in 0..8 {
                let a = 2.0 * PI * k as f64 / 8.0 + t * 0.01;
                g.lines(&[(sx + s(17.0) * a.cos(), sy + s(17.0) * a.sin()), (sx + s(22.0) * a.cos(), sy + s(22.0) * a.sin())],
                        alpha(c2, 0.7), 1.5 * self.sc);
            }
        }
        if self.style == "terminal" {
            // частицы — символами
            unsafe {
                if self.tfont.is_null() {
                    let f = crate::util::w("Consolas");
                    self.tfont = CreateFontW(-(s(11.0) as i32), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, f.as_ptr());
                }
                let of = SelectObject(dc, self.tfont);
                SetBkMode(dc, 1);
                SetTextColor(dc, ((cp & 0xff) << 16) | (cp & 0xff00) | ((cp >> 16) & 0xff));
                let ch = match self.key { "ny" | "winter" => "*", "spring" => "✿", "autumn" => "❧", _ => "·" };
                let wc = crate::util::w(ch);
                for p in self.parts.iter().step_by(2) {
                    TextOutW(dc, p[0] as i32, p[1] as i32 - s(6.0) as i32, wc.as_ptr(), (wc.len() - 1) as i32);
                }
                SelectObject(dc, of);
            }
            return;
        }
        for p in &self.parts {
            let (x, y) = (p[0], p[1]);
            let r = p[3] * self.sc * 0.45;
            let a = 0.35 + 0.5 * (p[3] - 1.2) / 2.0; // крупные — ярче, мелкие — дальше и бледнее
            match self.key {
                "ny" | "winter" => self.dot(&g, x, y, r, cp, a),
                "spring" => {
                    let rr = r * 1.3;
                    g.ellipse(x - rr, y - rr * 0.6, x + rr, y + rr * 0.6, alpha(cp, a));
                }
                "autumn" => {
                    let rr = r * 2.0;
                    let pts: Vec<(f64, f64)> = [1.0, 0.45, 1.0, 0.45].iter().enumerate().map(|(k, f)| {
                        let ang = p[4] + k as f64 * PI / 2.0;
                        (x + rr * f * ang.cos(), y + rr * f * ang.sin())
                    }).collect();
                    g.polygon(&pts, alpha(if p[5] as usize % 2 == 0 { cp } else { c3 }, a));
                }
                _ => {}
            }
        }
    }
}

impl Drop for Banner {
    fn drop(&mut self) {
        if !self.scene.is_null() {
            unsafe { DeleteObject(self.scene) };
        }
        if !self.tfont.is_null() {
            unsafe { DeleteObject(self.tfont) };
        }
    }
}

/// Снимки шапки для проверки: `NetMeter.exe --banner-shot <папка>` (после запуска GDI+).
pub fn shots(dir: &str) {
    unsafe {
        let sc = 1.5;
        let (w, h) = ((900.0 * sc) as i32, (56.0 * sc) as i32);
        for (st, bg) in [("graphite", 0x1b1f25u32), ("neon", 0x0d0614), ("hud", 0x101317), ("graphite", 0xf4f4f6)] {
            crate::style::set(st);
            for key in ["ny", "winter", "spring", "summer", "autumn"] {
                for ph in 0..3 {
                    std::env::set_var("NM_PHASE", ph.to_string());
                    let sdc = GetDC(std::ptr::null_mut());
                    let mem = CreateCompatibleDC(sdc);
                    let bmp = CreateCompatibleBitmap(sdc, w, h);
                    let old = SelectObject(mem, bmp);
                    let mut b = Banner::new(key, w, h, sc).styled(st, bg);
                    b.draw(mem);
                    let mut bi: BITMAPINFO = std::mem::zeroed();
                    bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
                    bi.bmiHeader.biWidth = w;
                    bi.bmiHeader.biHeight = h;
                    bi.bmiHeader.biPlanes = 1;
                    bi.bmiHeader.biBitCount = 32;
                    let mut px = vec![0u8; (w * h * 4) as usize];
                    SelectObject(mem, old);
                    GetDIBits(mem, bmp, 0, h as u32, px.as_mut_ptr() as *mut _, &mut bi, DIB_RGB_COLORS);
                    let mut f = Vec::new();
                    let size = 54 + px.len() as u32;
                    f.extend(b"BM");
                    f.extend(size.to_le_bytes());
                    f.extend([0u8; 4]);
                    f.extend(54u32.to_le_bytes());
                    f.extend(40u32.to_le_bytes());
                    f.extend(w.to_le_bytes());
                    f.extend(h.to_le_bytes());
                    f.extend(1u16.to_le_bytes());
                    f.extend(32u16.to_le_bytes());
                    f.extend([0u8; 24]);
                    f.extend(&px);
                    let light = if bg > 0x808080 { "-light" } else { "" };
                    let _ = std::fs::write(format!("{dir}\\{st}{light}-{key}-{ph}.bmp"), f);
                    DeleteObject(bmp);
                    DeleteDC(mem);
                    ReleaseDC(std::ptr::null_mut(), sdc);
                }
            }
        }
    }
}
