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
                             style: "", bg: 0x1b1f25 };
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

    /// Фигура в манере интерфейса.
    fn shape(&self, g: &G, pts: &[(f64, f64)], col: u32) {
        let mut closed = pts.to_vec();
        closed.push(pts[0]);
        match self.style {
            "neon" => {
                g.lines(&closed, alpha(col, 0.18), 6.0 * self.sc);
                g.lines(&closed, alpha(col, 0.35), 3.0 * self.sc);
                g.lines(&closed, col, 1.4 * self.sc);
            }
            "terminal" => g.lines(&closed, alpha(col, 0.85), 1.0 * self.sc),
            "hud" => g.polygon(pts, mix(self.bg, col, 0.55)),
            _ => g.polygon(pts, mix(self.bg, col, 0.45)),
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

    fn build_styled(&mut self, dc: HDC) {
        unsafe {
            let mem = CreateCompatibleDC(dc);
            self.scene = CreateCompatibleBitmap(dc, self.w, self.h);
            let old = SelectObject(mem, self.scene);
            let (w, h) = (self.w as f64, self.h as f64);
            let s = |v: f64| v * self.sc;
            let (c1, c2, c3, _) = self.pal();
            let g = G::new(mem);
            // фон — как у окна, книзу чуть тонируется цветом сезона
            for i in 0..12 {
                let t = i as f64 / 11.0;
                let tint = if self.style == "terminal" { 0.0 } else { 0.10 * t };
                let y0 = h * i as f64 / 12.0;
                g.polygon(&[(0.0, y0), (w, y0), (w, y0 + h / 12.0 + 1.0), (0.0, y0 + h / 12.0 + 1.0)], mix(self.bg, c1, tint));
            }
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
            // силуэты справа: ёлки / деревья / цветы / солнце
            match self.key {
                "ny" | "winter" => {
                    for (x0, hh) in [(w - s(46.0), s(36.0)), (w - s(84.0), s(26.0)), (w - s(118.0), s(31.0))] {
                        self.shape(&g, &[(x0, base - hh), (x0 - hh * 0.42, base), (x0 + hh * 0.42, base)], c1);
                        if self.key == "ny" {
                            self.dot(&g, x0, base - hh - s(1.0), s(2.4), c3, 1.0);
                        }
                    }
                }
                "spring" => {
                    for (k, x0) in [w - s(40.0), w - s(70.0), w - s(100.0), w - s(130.0)].into_iter().enumerate() {
                        let y0 = base - s(14.0) - s(4.0) * (k % 2) as f64;
                        g.lines(&[(x0, base), (x0, y0)], mix(self.bg, c1, 0.6), 1.5 * self.sc);
                        for a in 0..5 {
                            let ang = 2.0 * PI * a as f64 / 5.0;
                            self.dot(&g, x0 + s(4.0) * ang.cos(), y0 + s(4.0) * ang.sin(), s(2.6), c2, 0.75);
                        }
                        self.dot(&g, x0, y0, s(1.6), c3, 1.0);
                    }
                }
                "summer" => {
                    let (sx, sy, r) = (w - s(70.0), h * 0.45, s(13.0));
                    let ring: Vec<(f64, f64)> = (0..24).map(|k| {
                        let a = 2.0 * PI * k as f64 / 24.0;
                        (sx + r * a.cos(), sy + r * a.sin())
                    }).collect();
                    self.shape(&g, &ring, c2);
                }
                _ => {
                    for (x0, hh) in [(w - s(50.0), s(30.0)), (w - s(100.0), s(24.0))] {
                        g.lines(&[(x0, base), (x0, base - hh * 0.6)], mix(self.bg, c1, 0.5), 2.0 * self.sc);
                        let crown: Vec<(f64, f64)> = (0..8).map(|k| {
                            let a = 2.0 * PI * k as f64 / 8.0;
                            (x0 + hh * 0.45 * a.cos(), base - hh + hh * 0.32 * a.sin())
                        }).collect();
                        self.shape(&g, &crown, c2);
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
            TextOutW(mem, x0 as i32, (h / 2.0 - s(9.0)) as i32, txt.as_ptr(), (txt.len() - 1) as i32);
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
        if self.key == "summer" && self.style != "terminal" {
            let (sx, sy) = (w - s(70.0), self.h as f64 * 0.45);
            for k in 0..8 {
                let a = 2.0 * PI * k as f64 / 8.0 + t * 0.01;
                g.lines(&[(sx + s(17.0) * a.cos(), sy + s(17.0) * a.sin()), (sx + s(22.0) * a.cos(), sy + s(22.0) * a.sin())],
                        alpha(c2, 0.7), 1.5 * self.sc);
            }
        }
        if self.style == "terminal" {
            // частицы — символами
            unsafe {
                let f = crate::util::w("Consolas");
                let hf = CreateFontW(-(s(11.0) as i32), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, f.as_ptr());
                let of = SelectObject(dc, hf);
                SetBkMode(dc, 1);
                SetTextColor(dc, ((cp & 0xff) << 16) | (cp & 0xff00) | ((cp >> 16) & 0xff));
                let ch = match self.key { "ny" | "winter" => "*", "spring" => "✿", "autumn" => "❧", _ => "·" };
                let wc = crate::util::w(ch);
                for p in self.parts.iter().step_by(2) {
                    TextOutW(dc, p[0] as i32, p[1] as i32 - s(6.0) as i32, wc.as_ptr(), (wc.len() - 1) as i32);
                }
                SelectObject(dc, of);
                DeleteObject(hf);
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
    }
}
