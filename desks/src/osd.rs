//! Плашка-подсказка поверх всего (как индикатор громкости Windows): «GTA 5 — 40 %», «Игровой режим включён».
//! Не забирает фокус и пропускает клики — играть не мешает. Сама прячется через пару секунд.

use std::cell::Cell;
use std::cell::RefCell;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::ui::scale;
use crate::util::w;

thread_local! {
    static WIN: Cell<HWND> = Cell::new(std::ptr::null_mut());
    static DATA: RefCell<(String, String, Option<f64>, u32)> = RefCell::new((String::new(), String::new(), None, 0));
}

const BG: u32 = 0x1b1f25;
const TIMER: usize = 7;

fn bgr(c: u32) -> u32 {
    ((c & 0xff) << 16) | (c & 0xff00) | ((c >> 16) & 0xff)
}

unsafe extern "system" fn proc_(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let dc = BeginPaint(h, &mut ps);
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(h, &mut rc);
            let sc = scale();
            let s = |v: f64| (v * sc).round() as i32;
            let br = CreateSolidBrush(bgr(BG));
            FillRect(dc, &rc, br);
            DeleteObject(br);
            let (title, value, frac, col) = DATA.with(|d| d.borrow().clone());
            let face = w("Segoe UI");
            let fb = CreateFontW(-s(15.0), 0, 0, 0, 600, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
            let fs = CreateFontW(-s(13.0), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
            SetBkMode(dc, TRANSPARENT as i32);
            let pad = s(14.0);
            let txt = |x: i32, y: i32, t: &str, f: HFONT, c: u32, right: bool| {
                SelectObject(dc, f);
                SetTextColor(dc, bgr(c));
                let wt: Vec<u16> = t.encode_utf16().collect();
                let mut sz = SIZE { cx: 0, cy: 0 };
                GetTextExtentPoint32W(dc, wt.as_ptr(), wt.len() as i32, &mut sz);
                TextOutW(dc, if right { x - sz.cx } else { x }, y, wt.as_ptr(), wt.len() as i32);
            };
            txt(pad, s(10.0), &title, fb, 0xf2f2f2, false);
            txt(rc.right - pad, s(11.0), &value, fs, col, true);
            if let Some(f) = frac {
                let (y0, y1) = (s(38.0), s(44.0));
                let br = CreateSolidBrush(bgr(0x2e3440));
                FillRect(dc, &RECT { left: pad, top: y0, right: rc.right - pad, bottom: y1 }, br);
                DeleteObject(br);
                let br = CreateSolidBrush(bgr(col));
                let wbar = ((rc.right - 2 * pad) as f64 * f.clamp(0.0, 1.0)) as i32;
                FillRect(dc, &RECT { left: pad, top: y0, right: pad + wbar, bottom: y1 }, br);
                DeleteObject(br);
            }
            // тонкая рамка
            let pen = CreatePen(PS_SOLID, 1, bgr(0x3a4250));
            let op = SelectObject(dc, pen);
            let ob = SelectObject(dc, GetStockObject(NULL_BRUSH));
            Rectangle(dc, 0, 0, rc.right, rc.bottom);
            SelectObject(dc, op);
            SelectObject(dc, ob);
            DeleteObject(pen);
            DeleteObject(fb);
            DeleteObject(fs);
            EndPaint(h, &ps);
            0
        }
        WM_TIMER if wp == TIMER => {
            KillTimer(h, TIMER);
            ShowWindow(h, SW_HIDE);
            0
        }
        WM_NCHITTEST => HTTRANSPARENT as LRESULT,
        _ => DefWindowProcW(h, m, wp, lp),
    }
}

/// Показать плашку вверху по центру экрана, где сейчас активное окно.
/// `frac` — полоса уровня (0..1), `col` — цвет значения и полосы (RGB).
pub fn show(title: &str, value: &str, frac: Option<f64>, col: u32) {
    unsafe {
        DATA.with(|d| *d.borrow_mut() = (title.to_string(), value.to_string(), frac, col));
        let sc = scale();
        let s = |v: f64| (v * sc).round() as i32;
        let (wd, ht) = (s(300.0), if frac.is_some() { s(58.0) } else { s(42.0) });
        let fg = GetForegroundWindow();
        let mon = MonitorFromWindow(fg, MONITOR_DEFAULTTOPRIMARY);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(mon, &mut mi);
        let r = mi.rcMonitor;
        let (x, y) = ((r.left + r.right - wd) / 2, r.top + s(48.0));
        let mut h = WIN.with(|c| c.get());
        if h.is_null() || IsWindow(h) == 0 {
            let cls = w("DeskOsd");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(proc_),
                hInstance: GetModuleHandleW(std::ptr::null()),
                lpszClassName: cls.as_ptr(),
                hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
                ..std::mem::zeroed()
            };
            RegisterClassW(&wc);
            h = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT,
                                cls.as_ptr(), cls.as_ptr(), WS_POPUP, x, y, wd, ht, std::ptr::null_mut(),
                                std::ptr::null_mut(), GetModuleHandleW(std::ptr::null()), std::ptr::null());
            SetLayeredWindowAttributes(h, 0, 238, LWA_ALPHA);
            WIN.with(|c| c.set(h));
        }
        SetWindowPos(h, HWND_TOPMOST, x, y, wd, ht, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        InvalidateRect(h, std::ptr::null(), 1);
        UpdateWindow(h);
        SetTimer(h, TIMER, 1600, None);
    }
}
