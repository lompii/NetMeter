//! Плашка с переводом прямо на экране — на месте выделенного текста.
//! Обычная: клик — скопировать и закрыть, правая кнопка — закрыть, сама исчезает через несколько секунд.
//! Живая: остаётся на месте и пропускает клики сквозь себя (играть не мешает).
//! Плашка исключена из снимков экрана — живой перевод видит под ней оригинальный текст.

use std::cell::RefCell;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use desk::util::w;

const BG: u32 = 0x00251f1b; // 0x1b1f25 в BGR
const LINE: u32 = 0x00ffb45f; // акцент Графита
const FG: u32 = 0x00f2f2f2;
const DIM: u32 = 0x009a9a9a;
const WDA_EXCLUDEFROMCAPTURE: u32 = 0x11;

struct P {
    hwnd: HWND,
    text: String,
    live: bool,
    font: HFONT,
    small: HFONT,
}

thread_local! {
    static POP: RefCell<Option<P>> = RefCell::new(None);
    /// Живая плашка, перенесённая мышью (Ctrl + правая кнопка): её левый верхний угол.
    static MOVED: std::cell::Cell<Option<POINT>> = std::cell::Cell::new(None);
    /// Перетаскивание: (плашка, сдвиг курсора от её угла).
    static DRAG: std::cell::Cell<Option<(HWND, POINT)>> = std::cell::Cell::new(None);
    static HOOK: std::cell::Cell<HHOOK> = std::cell::Cell::new(std::ptr::null_mut());
}

/// Забыть место, куда перенесли живую плашку (новая область — плашка снова у неё).
pub fn forget_pos() {
    MOVED.with(|m| m.set(None));
}

/// Живая плашка пропускает клики, поэтому переносим её через перехват мыши:
/// Ctrl + правая кнопка на плашке — тащить, отпустить — оставить там.
unsafe extern "system" fn mouse_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL};
    if code >= 0 {
        let info = &*(lp as *const MSLLHOOKSTRUCT);
        let pt = info.pt;
        match wp as u32 {
            WM_RBUTTONDOWN if GetAsyncKeyState(VK_CONTROL as i32) as u16 & 0x8000 != 0 => {
                let hwnd = POP.with(|p| p.borrow().as_ref().filter(|p| p.live).map(|p| p.hwnd));
                if let Some(h) = hwnd {
                    let mut r: RECT = std::mem::zeroed();
                    GetWindowRect(h, &mut r);
                    if pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom {
                        DRAG.with(|d| d.set(Some((h, POINT { x: pt.x - r.left, y: pt.y - r.top }))));
                        return 1; // правый клик не уходит в игру
                    }
                }
            }
            WM_MOUSEMOVE => {
                if let Some((h, off)) = DRAG.with(|d| d.get()) {
                    let (x, y) = (pt.x - off.x, pt.y - off.y);
                    SetWindowPos(h, std::ptr::null_mut(), x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                    MOVED.with(|m| m.set(Some(POINT { x, y })));
                }
            }
            WM_RBUTTONUP => {
                if DRAG.with(|d| d.take()).is_some() {
                    return 1;
                }
            }
            _ => {}
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, wp, lp)
}

fn hook_on(on: bool) {
    unsafe {
        let cur = HOOK.with(|h| h.get());
        if on && cur.is_null() {
            let h = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), GetModuleHandleW(std::ptr::null()), 0);
            HOOK.with(|c| c.set(h));
        } else if !on && !cur.is_null() {
            UnhookWindowsHookEx(cur);
            HOOK.with(|c| c.set(std::ptr::null_mut()));
            DRAG.with(|d| d.set(None));
        }
    }
}

fn scale() -> f64 {
    unsafe { windows_sys::Win32::UI::HiDpi::GetDpiForSystem() as f64 / 96.0 }
}

/// Показать (или обновить) плашку у прямоугольника `at` (координаты экрана).
pub fn show(at: RECT, text: &str, live: bool) {
    unsafe {
        let sc = scale();
        let s = |v: f64| (v * sc).round() as i32;
        // пересоздаём, если сменился режим
        let reuse = POP.with(|p| p.borrow().as_ref().map_or(false, |p| p.live == live));
        if !reuse {
            close();
        }
        let (font, small) = POP.with(|p| p.borrow().as_ref().map(|p| (p.font, p.small))).unwrap_or_else(|| {
            let f = w("Segoe UI");
            (CreateFontW(-s(15.0), 0, 0, 0, 500, 0, 0, 0, 1, 0, 0, 5, 0, f.as_ptr()),
             CreateFontW(-s(11.0), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, f.as_ptr()))
        });
        // размер под текст: не уже области (и не уже 220), не шире 720
        let width = ((at.right - at.left).max(s(220.0))).min(s(720.0));
        let pad = s(10.0);
        let dc = GetDC(std::ptr::null_mut());
        let of = SelectObject(dc, font);
        let wt = w(text);
        let mut r = RECT { left: 0, top: 0, right: width - 2 * pad, bottom: 0 };
        DrawTextW(dc, wt.as_ptr(), (wt.len() - 1) as i32, &mut r, DT_WORDBREAK | DT_CALCRECT | DT_NOPREFIX);
        SelectObject(dc, of);
        ReleaseDC(std::ptr::null_mut(), dc);
        let footer = if live { 0 } else { s(16.0) };
        let height = r.bottom + 2 * pad + footer;
        // на месте текста; не влезает на экран — сдвигаем
        let mon = windows_sys::Win32::Graphics::Gdi::MonitorFromPoint(POINT { x: at.left, y: at.top }, 2);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(mon, &mut mi);
        let wa = mi.rcWork;
        let below = desk::common::cfg_b("popup_below", false);
        let mut x = at.left;
        let mut y = if below { at.bottom + s(4.0) } else { at.top };
        x = x.min(wa.right - width).max(wa.left);
        if y + height > wa.bottom {
            y = (at.top - height - s(4.0)).max(wa.top);
        }
        // живую плашку перенесли мышью — держим её там (но в пределах экрана)
        if live {
            if let Some(p) = MOVED.with(|m| m.get()) {
                let mon = MonitorFromPoint(p, 2);
                let mut mi: MONITORINFO = std::mem::zeroed();
                mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
                GetMonitorInfoW(mon, &mut mi);
                let wa = mi.rcWork;
                x = p.x.min(wa.right - width).max(wa.left);
                y = p.y.min(wa.bottom - height).max(wa.top);
            }
        }
        let existing = POP.with(|p| p.borrow().as_ref().map(|p| p.hwnd));
        let hwnd = match existing {
            Some(h) => {
                SetWindowPos(h, HWND_TOPMOST, x, y, width, height, SWP_NOACTIVATE | SWP_SHOWWINDOW);
                h
            }
            None => {
                let cls = w("TranslateDeskPopup");
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(proc_),
                    hInstance: GetModuleHandleW(std::ptr::null()),
                    lpszClassName: cls.as_ptr(),
                    hCursor: LoadCursorW(std::ptr::null_mut(), IDC_HAND),
                    ..std::mem::zeroed()
                };
                RegisterClassW(&wc);
                let mut ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_NOACTIVATE;
                if live {
                    ex |= WS_EX_TRANSPARENT; // клики проходят в игру
                }
                let h = CreateWindowExW(ex, cls.as_ptr(), cls.as_ptr(), WS_POPUP, x, y, width, height,
                                        std::ptr::null_mut(), std::ptr::null_mut(), GetModuleHandleW(std::ptr::null()), std::ptr::null());
                SetLayeredWindowAttributes(h, 0, if live { 225 } else { 240 }, LWA_ALPHA);
                SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE);
                ShowWindow(h, SW_SHOWNOACTIVATE);
                h
            }
        };
        POP.with(|p| *p.borrow_mut() = Some(P { hwnd, text: text.to_string(), live, font, small }));
        hook_on(live);
        InvalidateRect(hwnd, std::ptr::null(), 1);
        if !live {
            // сколько висит — из настроек (0 — пока не закроют); длинный текст — подольше
            let base = desk::common::cfg_n("popup_secs", 30.0) as u32;
            if base > 0 {
                let secs = base + (text.chars().count() / 20) as u32;
                SetTimer(hwnd, 1, secs * 1000, None);
            } else {
                KillTimer(hwnd, 1);
            }
        }
    }
}

pub fn close() {
    hook_on(false);
    let p = POP.with(|p| p.borrow_mut().take());
    if let Some(p) = p {
        unsafe {
            DestroyWindow(p.hwnd);
            DeleteObject(p.font);
            DeleteObject(p.small);
        }
    }
}

pub fn is_live() -> bool {
    POP.with(|p| p.borrow().as_ref().map_or(false, |p| p.live))
}

unsafe extern "system" fn proc_(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_TIMER => {
            // мышь на плашке — читают: подождать ещё
            let mut pt = POINT { x: 0, y: 0 };
            let mut r: RECT = std::mem::zeroed();
            GetCursorPos(&mut pt);
            GetWindowRect(h, &mut r);
            if pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom {
                SetTimer(h, 1, 2000, None);
                return 0;
            }
            close();
            0
        }
        WM_LBUTTONUP => {
            let t = POP.with(|p| p.borrow().as_ref().map(|p| p.text.clone()));
            if let Some(t) = t {
                desk::util::copy_text(&t);
            }
            close();
            0
        }
        WM_RBUTTONUP => {
            close();
            0
        }
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let dc = BeginPaint(h, &mut ps);
            POP.with(|p| {
                let p = p.borrow();
                let Some(p) = p.as_ref() else { return };
                let sc = scale();
                let s = |v: f64| (v * sc).round() as i32;
                let mut rc: RECT = std::mem::zeroed();
                GetClientRect(h, &mut rc);
                let br = CreateSolidBrush(BG);
                FillRect(dc, &rc, br);
                DeleteObject(br);
                // рамка цвета акцента; у живой — полоска слева
                let lb = CreateSolidBrush(LINE);
                if p.live {
                    let r = RECT { left: 0, top: 0, right: s(3.0), bottom: rc.bottom };
                    FillRect(dc, &r, lb);
                } else {
                    FrameRect(dc, &rc, lb);
                }
                DeleteObject(lb);
                SetBkMode(dc, TRANSPARENT as i32);
                let pad = s(10.0);
                let of = SelectObject(dc, p.font);
                SetTextColor(dc, FG);
                let wt = w(&p.text);
                let mut r = RECT { left: pad, top: pad, right: rc.right - pad, bottom: rc.bottom - pad };
                DrawTextW(dc, wt.as_ptr(), (wt.len() - 1) as i32, &mut r, DT_WORDBREAK | DT_NOPREFIX);
                if !p.live {
                    SelectObject(dc, p.small);
                    SetTextColor(dc, DIM);
                    let hint = w("клик — скопировать  ·  правая кнопка — закрыть");
                    let mut r = RECT { left: pad, top: rc.bottom - s(20.0), right: rc.right - pad, bottom: rc.bottom - s(4.0) };
                    DrawTextW(dc, hint.as_ptr(), (hint.len() - 1) as i32, &mut r, DT_SINGLELINE | DT_NOPREFIX);
                }
                SelectObject(dc, of);
            });
            EndPaint(h, &ps);
            0
        }
        _ => DefWindowProcW(h, m, wp, lp),
    }
}
