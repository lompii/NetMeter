//! Панорама шапки. Пейзаж и текст кэшируются, поверх движутся только лёгкие частицы.
use std::f64::consts::PI;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Graphics::GdiPlus as gp;

mod art;
#[cfg(test)]
mod preview;
pub const HEIGHT: f64 = 76.0;
pub struct Banner {
    key: &'static str,
    w: i32,
    h: i32,
    style: &'static str,
    bg: u32,
    scene: HBITMAP,
    start: std::time::Instant,
    time: f64,
    english: bool,
}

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
    pub fn new(key: &'static str, w: i32, h: i32, _sc: f64) -> Self {
        Self { key, w, h, style: "graphite", bg: 0x0f1115, scene: std::ptr::null_mut(),
               start: std::time::Instant::now(), time: 0.0, english: crate::i18n::english() }
    }

    pub fn styled(mut self, style: &'static str, bg: u32) -> Self {
        self.style = style;
        self.bg = bg;
        self
    }

    /// Размер окна может не меняться при переключении темы и стиля.
    pub fn current<'a>(slot: &'a mut Option<Self>, key: &'static str, w: i32, h: i32,
                   style: &'static str, bg: u32) -> &'a mut Self {
        let replace = slot.as_ref().is_some_and(|b| {
            b.key != key || b.style != style || b.bg != bg || b.w != w || b.h != h
                || b.english != crate::i18n::english()
        });
        if replace { *slot = None; }
        slot.get_or_insert_with(|| Self::new(key, w, h, 1.).styled(style, bg))
    }

    pub fn tick(&mut self) {
        self.time = self.start.elapsed().as_secs_f64();
    }

    pub fn draw(&mut self, dc: HDC) {
        if self.w <= 0 || self.h <= 0 { return; }
        unsafe {
            let mem = CreateCompatibleDC(dc);
            if mem.is_null() { return; }
            if self.scene.is_null() { self.scene = art::paint(self, mem); }
            if !self.scene.is_null() {
                let old = SelectObject(mem, self.scene);
                BitBlt(dc, 0, 0, self.w, self.h, mem, 0, 0, SRCCOPY);
                SelectObject(mem, old);
            }
            DeleteDC(mem);
        }
        art::particles(self, dc);
    }
}

impl Drop for Banner {
    fn drop(&mut self) {
        if !self.scene.is_null() { unsafe { DeleteObject(self.scene); } }
    }
}
