//! Выделение области экрана: снимок всех мониторов, затемнение, рамка выделения с размером.
//! Отпустил мышь — вырезанная картинка уходит в OCR. Esc или правая кнопка — отмена.

use std::cell::RefCell;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, SetFocus, VK_ESCAPE};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use desk::util::w;

/// Готовая картинка: BGRA, ширина, высота.
pub type Shot = (Vec<u8>, u32, u32);
/// Картинка и где на экране была область.
pub type Pick = (Shot, RECT);

struct St {
    x0: i32,
    y0: i32,
    w: i32,
    h: i32,
    shot: HBITMAP,
    dim: HBITMAP,
    a: Option<POINT>,
    b: POINT,
    done: Option<Box<dyn FnOnce(Option<Pick>)>>,
}

thread_local! {
    static ST: RefCell<Option<St>> = RefCell::new(None);
}

/// Показать выделение; по завершении вызвать `done` (None — отменили).
pub fn select(done: Box<dyn FnOnce(Option<Pick>)>) {
    unsafe {
        if ST.with(|s| s.borrow().is_some()) {
            return;
        }
        let (x0, y0) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
        let (w_, h_) = (GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN));
        let sdc = GetDC(std::ptr::null_mut());
        let mdc = CreateCompatibleDC(sdc);
        let shot = CreateCompatibleBitmap(sdc, w_, h_);
        let o = SelectObject(mdc, shot);
        BitBlt(mdc, 0, 0, w_, h_, sdc, x0, y0, SRCCOPY | CAPTUREBLT);
        // затемнённая копия
        let ddc = CreateCompatibleDC(sdc);
        let dim = CreateCompatibleBitmap(sdc, w_, h_);
        let o2 = SelectObject(ddc, dim);
        BitBlt(ddc, 0, 0, w_, h_, mdc, 0, 0, SRCCOPY);
        let black = CreateCompatibleDC(sdc);
        let bb = CreateCompatibleBitmap(sdc, 1, 1);
        let o3 = SelectObject(black, bb);
        let bf = BLENDFUNCTION { BlendOp: 0, BlendFlags: 0, SourceConstantAlpha: 130, AlphaFormat: 0 };
        AlphaBlend(ddc, 0, 0, w_, h_, black, 0, 0, 1, 1, bf);
        SelectObject(black, o3);
        DeleteObject(bb);
        DeleteDC(black);
        SelectObject(ddc, o2);
        DeleteDC(ddc);
        SelectObject(mdc, o);
        DeleteDC(mdc);
        ReleaseDC(std::ptr::null_mut(), sdc);

        ST.with(|s| *s.borrow_mut() = Some(St { x0, y0, w: w_, h: h_, shot, dim, a: None, b: POINT { x: 0, y: 0 }, done: Some(done) }));
        let cls = w("TranslateDeskSelect");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(proc_),
            hInstance: GetModuleHandleW(std::ptr::null()),
            lpszClassName: cls.as_ptr(),
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_CROSS),
            ..std::mem::zeroed()
        };
        RegisterClassW(&wc);
        let h = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, cls.as_ptr(), cls.as_ptr(), WS_POPUP | WS_VISIBLE,
                                x0, y0, w_, h_, std::ptr::null_mut(), std::ptr::null_mut(), GetModuleHandleW(std::ptr::null()), std::ptr::null());
        SetForegroundWindow(h);
        SetFocus(h);
    }
}

fn rect(s: &St) -> RECT {
    let a = s.a.unwrap_or(s.b);
    RECT { left: a.x.min(s.b.x), top: a.y.min(s.b.y), right: a.x.max(s.b.x), bottom: a.y.max(s.b.y) }
}

unsafe fn finish(h: HWND, ok: bool) {
    let st = ST.with(|s| s.borrow_mut().take());
    DestroyWindow(h);
    let Some(mut st) = st else { return };
    let r = rect(&st);
    let res = if ok && r.right - r.left >= 4 && r.bottom - r.top >= 4 {
        let scr = RECT { left: r.left + st.x0, top: r.top + st.y0, right: r.right + st.x0, bottom: r.bottom + st.y0 };
        let sdc = GetDC(std::ptr::null_mut());
        let src = CreateCompatibleDC(sdc);
        let o = SelectObject(src, st.shot);
        let shot = scale_out(src, r);
        SelectObject(src, o);
        DeleteDC(src);
        ReleaseDC(std::ptr::null_mut(), sdc);
        Some((shot, scr))
    } else {
        None
    };
    DeleteObject(st.shot);
    DeleteObject(st.dim);
    if let Some(f) = st.done.take() {
        f(res);
    }
}

/// Снимок области экрана прямо сейчас (для живого перевода). Окна с исключением из захвата
/// (наша плашка с переводом) в снимок не попадают.
pub fn grab(r: RECT) -> Shot {
    unsafe {
        let sdc = GetDC(std::ptr::null_mut());
        let mem = CreateCompatibleDC(sdc);
        let (w_, h_) = (r.right - r.left, r.bottom - r.top);
        let bmp = CreateCompatibleBitmap(sdc, w_, h_);
        let o = SelectObject(mem, bmp);
        BitBlt(mem, 0, 0, w_, h_, sdc, r.left, r.top, SRCCOPY | CAPTUREBLT);
        let shot = scale_out(mem, RECT { left: 0, top: 0, right: w_, bottom: h_ });
        SelectObject(mem, o);
        DeleteObject(bmp);
        DeleteDC(mem);
        ReleaseDC(std::ptr::null_mut(), sdc);
        shot
    }
}

/// Вырезать область из DC. Мелкий текст OCR читает плохо — маленькие области увеличиваем в 2–3 раза.
unsafe fn scale_out(src: HDC, r: RECT) -> Shot {
    let (cw, ch) = (r.right - r.left, r.bottom - r.top);
    let k = if ch < 60 { 3 } else if ch < 200 { 2 } else { 1 };
    let (ow, oh) = (cw * k, ch * k);
    let sdc = GetDC(std::ptr::null_mut());
    let dst = CreateCompatibleDC(sdc);
    let mut bi: BITMAPINFO = std::mem::zeroed();
    bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bi.bmiHeader.biWidth = ow;
    bi.bmiHeader.biHeight = -oh;
    bi.bmiHeader.biPlanes = 1;
    bi.bmiHeader.biBitCount = 32;
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let dib = CreateDIBSection(sdc, &bi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
    let o2 = SelectObject(dst, dib);
    SetStretchBltMode(dst, HALFTONE);
    StretchBlt(dst, 0, 0, ow, oh, src, r.left, r.top, cw, ch, SRCCOPY);
    GdiFlush();
    let mut px = std::slice::from_raw_parts(bits as *const u8, (ow * oh * 4) as usize).to_vec();
    for p in px.chunks_mut(4) {
        p[3] = 255;
    }
    SelectObject(dst, o2);
    DeleteObject(dib);
    DeleteDC(dst);
    ReleaseDC(std::ptr::null_mut(), sdc);
    (px, ow as u32, oh as u32)
}

unsafe extern "system" fn proc_(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let pt = || POINT { x: (lp & 0xffff) as i16 as i32, y: ((lp >> 16) & 0xffff) as i16 as i32 };
    match m {
        WM_LBUTTONDOWN => {
            SetCapture(h);
            ST.with(|s| {
                if let Some(s) = s.borrow_mut().as_mut() {
                    s.a = Some(pt());
                    s.b = pt();
                }
            });
            InvalidateRect(h, std::ptr::null(), 0);
            0
        }
        WM_MOUSEMOVE => {
            ST.with(|s| {
                if let Some(s) = s.borrow_mut().as_mut() {
                    s.b = pt();
                }
            });
            InvalidateRect(h, std::ptr::null(), 0);
            0
        }
        WM_LBUTTONUP => {
            ReleaseCapture();
            ST.with(|s| {
                if let Some(s) = s.borrow_mut().as_mut() {
                    s.b = pt();
                }
            });
            finish(h, true);
            0
        }
        WM_RBUTTONUP => {
            finish(h, false);
            0
        }
        WM_KEYDOWN if wp == VK_ESCAPE as usize => {
            finish(h, false);
            0
        }
        WM_KILLFOCUS => 0,
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let dc = BeginPaint(h, &mut ps);
            ST.with(|s| {
                let s = s.borrow();
                let Some(s) = s.as_ref() else { return };
                // двойная буферизация — без мерцания
                let mem = CreateCompatibleDC(dc);
                let bmp = CreateCompatibleBitmap(dc, s.w, s.h);
                let ob = SelectObject(mem, bmp);
                let src = CreateCompatibleDC(dc);
                let os = SelectObject(src, s.dim);
                BitBlt(mem, 0, 0, s.w, s.h, src, 0, 0, SRCCOPY);
                SelectObject(src, s.shot);
                let hint = w("Выдели текст мышью  ·  Esc — отмена");
                SetBkMode(mem, TRANSPARENT as i32);
                let f = CreateFontW(-22, 0, 0, 0, 600, 0, 0, 0, 1, 0, 0, 5, 0, w("Segoe UI").as_ptr());
                let of = SelectObject(mem, f);
                if s.a.is_some() {
                    let r = rect(s);
                    BitBlt(mem, r.left, r.top, r.right - r.left, r.bottom - r.top, src, r.left, r.top, SRCCOPY);
                    let pen = CreatePen(PS_SOLID, 2, 0x00ffb45f);
                    let op = SelectObject(mem, pen);
                    let obr = SelectObject(mem, GetStockObject(NULL_BRUSH));
                    Rectangle(mem, r.left - 1, r.top - 1, r.right + 1, r.bottom + 1);
                    SelectObject(mem, obr);
                    SelectObject(mem, op);
                    DeleteObject(pen);
                    let t = w(&format!("{} × {}", r.right - r.left, r.bottom - r.top));
                    SetTextColor(mem, 0x00ffffff);
                    TextOutW(mem, r.left, (r.top - 28).max(4), t.as_ptr(), (t.len() - 1) as i32);
                } else {
                    // подсказка по центру основного монитора
                    let (pw, ph) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
                    let mut sz = SIZE { cx: 0, cy: 0 };
                    GetTextExtentPoint32W(mem, hint.as_ptr(), (hint.len() - 1) as i32, &mut sz);
                    SetTextColor(mem, 0x00ffffff);
                    TextOutW(mem, -s.x0 + (pw - sz.cx) / 2, -s.y0 + ph / 2 - sz.cy / 2, hint.as_ptr(), (hint.len() - 1) as i32);
                }
                SelectObject(mem, of);
                DeleteObject(f);
                SelectObject(src, os);
                DeleteDC(src);
                BitBlt(dc, 0, 0, s.w, s.h, mem, 0, 0, SRCCOPY);
                SelectObject(mem, ob);
                DeleteObject(bmp);
                DeleteDC(mem);
            });
            EndPaint(h, &ps);
            0
        }
        _ => DefWindowProcW(h, m, wp, lp),
    }
}
