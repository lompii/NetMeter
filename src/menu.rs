//! Меню по правой кнопке в стиле темы. Само меню — системное (поэтому всегда открывается
//! над панелью задач и правильно закрывается), а каждый пункт рисуем сами: цвета темы,
//! подсветка, галочки, шапка «❄ NetMeter ❄» с гирляндой.

use std::cell::RefCell;
use std::f64::consts::PI;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Controls::{DRAWITEMSTRUCT, MEASUREITEMSTRUCT, ODS_SELECTED, ODT_MENU};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::theme::Theme;
use crate::util::w;

#[derive(Clone, PartialEq)]
enum Kind {
    Item,
    Sep,
    Banner,
}

struct Item {
    text: String,
    kind: Kind,
    checked: bool,
    sub: bool,
    disabled: bool,
}

struct Style {
    items: Vec<Item>,
    font: HFONT,
    font_b: HFONT,
    font_sym: HFONT,
    bg: u32,
    fg: u32,
    hover: u32,
    line: u32,
    acc: u32,
    title: u32,
    sym_col: u32,
    sym: &'static str,
    key: &'static str,
    sc: f64,
    phase: u32,
    brush: HBRUSH,
    menus: Vec<HMENU>,
}

thread_local! {
    static ST: RefCell<Option<Style>> = RefCell::new(None);
    static HOST: std::cell::Cell<isize> = std::cell::Cell::new(0);
}

fn cref(c: u32) -> COLORREF {
    ((c & 0xff) << 16) | (c & 0xff00) | ((c >> 16) & 0xff)
}

fn mkfont(pt: f64, sc: f64, face: &str, weight: i32) -> HFONT {
    unsafe {
        let px = -((pt * sc * 96.0 / 72.0).round() as i32);
        CreateFontW(px, 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, 5, 0, w(face).as_ptr())
    }
}

/// Начать новое меню в цветах темы.
pub fn begin(t: &'static Theme, sc: f64) {
    end();
    ST.with(|s| {
        *s.borrow_mut() = Some(Style {
            items: Vec::new(),
            font: mkfont(9.5, sc, crate::style::face(false), 400),
            font_b: mkfont(9.5, sc, crate::style::face(true), crate::style::weight(true)),
            font_sym: mkfont(9.0, sc, "Segoe UI Symbol", 400),
            bg: t.m_bg, fg: t.m_fg, hover: t.m_hover, line: t.m_line, acc: t.m_acc, title: t.title,
            sym_col: t.sym_col, sym: if t.sym.is_empty() { "" } else { t.sym }, key: t.key, sc, phase: 0,
            brush: unsafe { CreateSolidBrush(cref(t.m_bg)) },
            menus: Vec::new(),
        })
    });
}

/// Освободить шрифты и кисть (после закрытия меню).
pub fn end() {
    ST.with(|s| {
        if let Some(st) = s.borrow_mut().take() {
            unsafe {
                DeleteObject(st.font);
                DeleteObject(st.font_b);
                DeleteObject(st.font_sym);
                DeleteObject(st.brush);
            }
        }
    });
}

fn push(it: Item) -> usize {
    ST.with(|s| {
        let mut s = s.borrow_mut();
        let st = s.as_mut().expect("menu::begin");
        st.items.push(it);
        st.items.len() // 0 — «нет данных», поэтому номера с 1
    })
}

/// Новое (под)меню с фоном темы.
pub fn create() -> HMENU {
    unsafe {
        let m = CreatePopupMenu();
        ST.with(|s| {
            if let Some(st) = s.borrow_mut().as_mut() {
                let mut mi: MENUINFO = std::mem::zeroed();
                mi.cbSize = std::mem::size_of::<MENUINFO>() as u32;
                mi.fMask = MIM_BACKGROUND;
                mi.hbrBack = st.brush;
                SetMenuInfo(m, &mi);
                st.menus.push(m);
            }
        });
        m
    }
}

pub fn item(m: HMENU, id: usize, text: &str, checked: bool) {
    let n = push(Item { text: crate::i18n::tr(text).into_owned(), kind: Kind::Item, checked, sub: false, disabled: false });
    unsafe {
        AppendMenuW(m, MF_OWNERDRAW | if checked { MF_CHECKED } else { 0 }, id, n as *const u16);
    }
}

pub fn disabled(m: HMENU, text: &str) {
    let n = push(Item { text: crate::i18n::tr(text).into_owned(), kind: Kind::Item, checked: false, sub: false, disabled: true });
    unsafe {
        AppendMenuW(m, MF_OWNERDRAW | MF_GRAYED, 0, n as *const u16);
    }
}

pub fn submenu(m: HMENU, sub: HMENU, text: &str) {
    let n = push(Item { text: crate::i18n::tr(text).into_owned(), kind: Kind::Item, checked: false, sub: true, disabled: false });
    unsafe {
        AppendMenuW(m, MF_OWNERDRAW | MF_POPUP, sub as usize, n as *const u16);
    }
}

pub fn sep(m: HMENU) {
    let n = push(Item { text: String::new(), kind: Kind::Sep, checked: false, sub: false, disabled: true });
    unsafe {
        AppendMenuW(m, MF_OWNERDRAW | MF_GRAYED, 0, n as *const u16);
    }
}

/// Шапка темы (только в праздничных темах).
pub fn banner(m: HMENU) {
    let festive = ST.with(|s| s.borrow().as_ref().map_or(false, |st| matches!(st.key, "ny" | "winter" | "spring" | "summer" | "autumn")));
    if !festive {
        return;
    }
    let n = push(Item { text: String::new(), kind: Kind::Banner, checked: false, sub: false, disabled: true });
    unsafe {
        AppendMenuW(m, MF_OWNERDRAW | MF_GRAYED, 0, n as *const u16);
    }
}

/// Показать меню у курсора; вернёт выбранный id (0 — ничего).
pub fn track(m: HMENU, owner: HWND) -> usize {
    unsafe {
        HOST.with(|h| h.set(owner as isize));
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        // без SetForegroundWindow меню может не закрываться по клику мимо
        SetForegroundWindow(owner);
        let timer = SetTimer(std::ptr::null_mut(), 0, 450, Some(tick));
        let cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_LEFTALIGN,
                                 pt.x, pt.y, 0, owner, std::ptr::null());
        KillTimer(std::ptr::null_mut(), timer);
        PostMessageW(owner, WM_NULL, 0, 0);
        DestroyMenu(m);
        end();
        cmd.max(0) as usize
    }
}

/// Мигание гирлянды в шапке, пока меню открыто.
unsafe extern "system" fn tick(_: HWND, _: u32, _: usize, _: u32) {
    let has_banner = ST.with(|s| {
        let mut s = s.borrow_mut();
        let Some(st) = s.as_mut() else { return false };
        st.phase = st.phase.wrapping_add(1);
        st.items.first().map_or(false, |i| i.kind == Kind::Banner)
    });
    if !has_banner {
        return;
    }
    let owner = HOST.with(|h| h.get()) as HWND;
    let Some(root) = ST.with(|s| s.borrow().as_ref().and_then(|st| st.menus.first().copied())) else { return };
    // окно меню (класс #32768) нашего потока
    let mut rc: RECT = std::mem::zeroed();
    if GetMenuItemRect(owner, root, 0, &mut rc) == 0 {
        return;
    }
    let mw = WindowFromPoint(POINT { x: rc.left + 2, y: rc.top + 2 });
    if mw.is_null() {
        return;
    }
    let mut p = POINT { x: rc.left, y: rc.top };
    ScreenToClient(mw, &mut p);
    let r = RECT { left: p.x, top: p.y, right: p.x + (rc.right - rc.left), bottom: p.y + (rc.bottom - rc.top) };
    InvalidateRect(mw, &r, 0);
}

fn text_size(dc: HDC, font: HFONT, t: &str) -> (i32, i32) {
    unsafe {
        SelectObject(dc, font);
        let wt: Vec<u16> = t.encode_utf16().chain(std::iter::once(0)).collect();
        let mut sz = SIZE { cx: 0, cy: 0 };
        GetTextExtentPoint32W(dc, wt.as_ptr(), (wt.len() - 1) as i32, &mut sz);
        (sz.cx, sz.cy)
    }
}

fn draw_text(dc: HDC, font: HFONT, x: i32, y: i32, t: &str, col: u32) {
    unsafe {
        SelectObject(dc, font);
        SetTextColor(dc, cref(col));
        let wt: Vec<u16> = t.encode_utf16().chain(std::iter::once(0)).collect();
        TextOutW(dc, x, y, wt.as_ptr(), (wt.len() - 1) as i32);
    }
}

fn fill(dc: HDC, r: &RECT, col: u32) {
    unsafe {
        let b = CreateSolidBrush(cref(col));
        FillRect(dc, r, b);
        DeleteObject(b);
    }
}

fn ellipse(dc: HDC, l: i32, t: i32, r: i32, b: i32, col: u32) {
    unsafe {
        let br = CreateSolidBrush(cref(col));
        let pen = CreatePen(PS_NULL, 0, 0);
        let ob = SelectObject(dc, br);
        let op = SelectObject(dc, pen);
        Ellipse(dc, l, t, r, b);
        SelectObject(dc, ob);
        SelectObject(dc, op);
        DeleteObject(br);
        DeleteObject(pen);
    }
}

/// WM_MEASUREITEM. true — это наш пункт.
pub fn measure(lp: LPARAM) -> bool {
    unsafe {
        let mis = &mut *(lp as *mut MEASUREITEMSTRUCT);
        if mis.CtlType != ODT_MENU {
            return false;
        }
        ST.with(|s| {
            let s = s.borrow();
            let Some(st) = s.as_ref() else { return false };
            let Some(it) = st.items.get(mis.itemData.wrapping_sub(1)) else { return false };
            let sc = |v: f64| (v * st.sc).round() as u32;
            match it.kind {
                Kind::Sep => {
                    mis.itemWidth = sc(40.0);
                    mis.itemHeight = sc(9.0);
                }
                Kind::Banner => {
                    mis.itemWidth = sc(200.0);
                    mis.itemHeight = sc(36.0);
                }
                Kind::Item => {
                    let dc = CreateCompatibleDC(std::ptr::null_mut());
                    let (tw, _) = text_size(dc, st.font, &it.text);
                    DeleteDC(dc);
                    // слева место под галочку, справа — под стрелку подменю
                    mis.itemWidth = tw as u32 + sc(26.0) + sc(30.0);
                    mis.itemHeight = sc(28.0);
                }
            }
            true
        })
    }
}

/// WM_DRAWITEM. true — это наш пункт.
pub fn draw(lp: LPARAM) -> bool {
    unsafe {
        let dis = &*(lp as *const DRAWITEMSTRUCT);
        if dis.CtlType != ODT_MENU {
            return false;
        }
        ST.with(|s| {
            let s = s.borrow();
            let Some(st) = s.as_ref() else { return false };
            let Some(it) = st.items.get(dis.itemData.wrapping_sub(1)) else { return false };
            let dc = dis.hDC;
            let r = dis.rcItem;
            let sc = |v: f64| (v * st.sc).round() as i32;
            SetBkMode(dc, TRANSPARENT as i32);
            match it.kind {
                Kind::Sep => {
                    fill(dc, &r, st.bg);
                    let y = (r.top + r.bottom) / 2;
                    fill(dc, &RECT { left: r.left + sc(8.0), top: y, right: r.right - sc(8.0), bottom: y + 1 }, st.line);
                }
                Kind::Banner => draw_banner(st, dc, r),
                Kind::Item => {
                    let sel = dis.itemState & ODS_SELECTED != 0 && !it.disabled;
                    fill(dc, &r, if sel { st.hover } else { st.bg });
                    let (_, th) = text_size(dc, st.font, "Ag");
                    let ty = r.top + (r.bottom - r.top - th) / 2;
                    if it.checked {
                        draw_text(dc, st.font_b, r.left + sc(9.0), ty, "✓", if sel { st.fg } else { st.acc });
                    }
                    let col = if it.disabled { 0x9a9a9a } else { st.fg };
                    draw_text(dc, st.font, r.left + sc(26.0), ty, &it.text, col);
                    if it.sub {
                        let (aw, _) = text_size(dc, st.font_b, "›");
                        draw_text(dc, st.font_b, r.right - sc(12.0) - aw, ty, "›", st.fg);
                    }
                }
            }
            // своя стрелка подменю уже нарисована — системную не даём рисовать поверх
            ExcludeClipRect(dc, r.left, r.top, r.right, r.bottom);
            true
        })
    }
}

fn draw_banner(st: &Style, dc: HDC, r: RECT) {
    let sc = |v: f64| (v * st.sc).round() as i32;
    fill(dc, &r, st.bg);
    let wdt = (r.right - r.left) as f64;
    if st.key == "ny" {
        // гирлянда: провод и мигающие лампочки
        unsafe {
            let pen = CreatePen(PS_SOLID, sc(2.0), cref(0x2e7d32));
            let op = SelectObject(dc, pen);
            let n = 40;
            let pt = |i: i32| POINT {
                x: r.left + (wdt * i as f64 / n as f64) as i32,
                y: r.top + sc(6.0) + (7.0 * st.sc * (PI * (i % 10) as f64 / 10.0).sin()) as i32,
            };
            let pts: Vec<POINT> = (0..=n).map(pt).collect();
            Polyline(dc, pts.as_ptr(), pts.len() as i32);
            SelectObject(dc, op);
            DeleteObject(pen);
            let cols = [0xef5350, 0xffd54f, 0x66bb6a, 0x42a5f5, 0xab47bc];
            for (k, i) in (2..n).step_by(3).enumerate() {
                let p = pt(i);
                let y = p.y + sc(4.0);
                ellipse(dc, p.x - sc(3.0), y - sc(3.0), p.x + sc(3.0), y + sc(4.0),
                        cols[(k + st.phase as usize) % cols.len()]);
            }
        }
    } else {
        // волна из символов темы
        let cols = [st.acc, st.title, st.sym_col];
        for k in 0..9 {
            let x = r.left + (wdt * (k as f64 + 0.5) / 9.0) as i32;
            let y = r.top + sc(9.0) + (3.0 * st.sc * ((st.phase as f64 + k as f64) * 0.9).sin()) as i32;
            let (tw, th) = text_size(dc, st.font_sym, st.sym);
            draw_text(dc, st.font_sym, x - tw / 2, y - th / 2, st.sym, cols[(k + st.phase as usize) % 3]);
        }
    }
    let t = format!("{}  NetMeter  {}", st.sym, st.sym);
    let (tw, th) = text_size(dc, st.font_b, &t);
    draw_text(dc, st.font_b, r.left + (r.right - r.left - tw) / 2, r.top + sc(24.0) - th / 2,
              &t, if st.key == "ny" { 0xe3f2fd } else { st.fg });
}
