#![allow(dead_code)]
//! Небольшие тёмные окна (поиск сервера, свой адрес, поправки пинга, сочетание клавиш).
//! Интерфейс описывается функцией, которая каждый раз заново «рисует» окно:
//! `ui.text(..)`, `if ui.button(..) { .. }`, `let s = ui.edit(..)` — проще, чем вручную вести раскладку.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::util::w;

const WM_MOUSELEAVE: u32 = 0x02A3;

pub const FG: u32 = 0xf2f2f2;
pub const DIM: u32 = 0x9a9a9a;
pub const ACCENT: u32 = 0x4fc3f7;
pub const GREEN: u32 = 0x2e7d32;
pub const BAD: u32 = 0xe57373;
pub const GOOD: u32 = 0x81c784;
/// белый текст на зелёной/цветной кнопке — не подменяется на светлой теме
pub const ON_ACC: u32 = 0xfffffe;

pub fn cref(c: u32) -> COLORREF {
    ((c & 0xff) << 16) | (c & 0xff00) | ((c >> 16) & 0xff)
}

pub type UiFn = Box<dyn FnMut(&mut Ui) -> bool>;

#[derive(Clone, Copy)]
pub struct Fonts {
    pub norm: HFONT,
    pub bold: HFONT,
    pub big: HFONT,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Font {
    Norm,
    Bold,
    Big,
}

struct Form {
    ui: Option<UiFn>,
    edits: HashMap<u32, HWND>,
    fonts: Fonts,
    font_style: &'static str,
    dark: BOOL,
    hits: Vec<RECT>,
    width: i32,
    height: i32,
    /// последний нарисованный кадр: показываем его, если новый кадр пропущен (данные заняты),
    /// иначе окно на миг пустеет — это и было «мигание» при наведении на пункты меню
    last: HBITMAP,
    /// прокрутка: сколько пикселей содержимого ушло вверх (окно не выше экрана — остальное колёсиком)
    scroll: i32,
}

/// Высота клиентской области окна.
fn client_h(hwnd: HWND) -> i32 {
    unsafe {
        let mut rc: RECT = std::mem::zeroed();
        GetClientRect(hwnd, &mut rc);
        rc.bottom
    }
}

/// Самая большая высота содержимого, при которой окно ещё помещается на экран.
fn max_client_h(hwnd: HWND) -> i32 {
    unsafe {
        let mut wa: RECT = std::mem::zeroed();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut wa as *mut _ as *mut _, 0);
        let mut rc = RECT { left: 0, top: 0, right: 100, bottom: 100 };
        AdjustWindowRectEx(&mut rc, GetWindowLongW(hwnd, GWL_STYLE) as u32, 0, GetWindowLongW(hwnd, GWL_EXSTYLE) as u32);
        (wa.bottom - wa.top) - (rc.bottom - rc.top - 100)
    }
}

thread_local! {
    static FORMS: RefCell<HashMap<isize, Form>> = RefCell::new(HashMap::new());
    /// где мышь над окном (по WM_MOUSEMOVE; убирается по WM_MOUSELEAVE)
    static MOUSE: RefCell<HashMap<isize, (i32, i32)>> = RefCell::new(HashMap::new());
    static EDIT_BRUSH: RefCell<(u32, HBRUSH)> = RefCell::new((u32::MAX, std::ptr::null_mut()));
    /// цвета окон по теме: фон, карточка, кнопка, номер иконки
    static PAL: std::cell::Cell<(u32, u32, u32, u16)> = std::cell::Cell::new((0x161616, 0x212121, 0x2a2a2a, 0));
}

thread_local!(static QUIT_ON_CLOSE: std::cell::Cell<isize> = std::cell::Cell::new(0));

/// Закрытие этого окна завершает программу (для установщика).
pub fn quit_on_close(hwnd: HWND) {
    QUIT_ON_CLOSE.with(|q| q.set(hwnd as isize));
}

pub fn set_palette(bg: u32, card: u32, btn: u32, icon: u16) {
    PAL.with(|p| p.set((bg, card, btn, icon)));
}

fn bg() -> u32 {
    PAL.with(|p| p.get().0)
}
pub fn card() -> u32 {
    PAL.with(|p| p.get().1)
}
pub fn btn() -> u32 {
    PAL.with(|p| p.get().2)
}

/// Иконка окна по теме (иконки лежат в ресурсах exe под номерами 101–106).
pub fn set_icon(hwnd: HWND, id: u16) {
    if id == 0 {
        return;
    }
    unsafe {
        let inst = GetModuleHandleW(std::ptr::null());
        for (kind, size) in [(ICON_BIG, 32), (ICON_SMALL, 16)] {
            let sz = (size as f64 * scale()) as i32;
            let h = LoadImageW(inst, id as usize as *const u16, IMAGE_ICON, sz, sz, LR_DEFAULTCOLOR);
            if !h.is_null() {
                SendMessageW(hwnd, WM_SETICON, kind as usize, h as isize);
            }
        }
    }
}

pub fn scale() -> f64 {
    unsafe { GetDpiForSystem() as f64 / 96.0 }
}

fn mkfont(pt: f64, bold: bool) -> HFONT {
    unsafe {
        let px = -((pt * scale() * 96.0 / 72.0).round() as i32);
        let face = crate::style::face(bold);
        CreateFontW(px, 0, 0, 0, crate::style::weight(bold), 0, 0, 0, 1, 0, 0, 5, 0, w(face).as_ptr())
    }
}

impl Fonts {
    fn current() -> Self {
        Self { norm: mkfont(9.0, false), bold: mkfont(9.0, true), big: mkfont(16.0, true) }
    }

    fn release(self) {
        unsafe {
            for f in [self.norm, self.bold, self.big] {
                if !f.is_null() { DeleteObject(f); }
            }
        }
    }
}

impl Form {
    /// Обновление до начала нового кадра, когда старые шрифты уже не выбраны в DC.
    fn sync_appearance(&mut self, hwnd: HWND) {
        let style = crate::style::get().key;
        if self.font_style != style {
            let old = std::mem::replace(&mut self.fonts, Fonts::current());
            for &edit in self.edits.values() {
                unsafe { SendMessageW(edit, WM_SETFONT, self.fonts.norm as usize, 0); }
            }
            self.font_style = style;
            old.release();
        }
        let dark = (!crate::theme::light()) as BOOL;
        if self.dark != dark {
            unsafe { DwmSetWindowAttribute(hwnd, 20, &dark as *const _ as *const _, 4); }
            self.dark = dark;
        }
    }
}

/// Открыть окно. `width` — ширина содержимого в «логических» пикселях, `tick_ms` — как часто перерисовывать.
pub fn open(title: &str, width: f64, tick_ms: u32, ui: UiFn) -> HWND {
    open_ex(title, width, tick_ms, true, ui)
}

/// То же, `topmost` — окно поверх всех (диалоги) или обычное (главное окно).
pub fn open_ex(title: &str, width: f64, tick_ms: u32, topmost: bool, ui: UiFn) -> HWND {
    unsafe {
        let inst = GetModuleHandleW(std::ptr::null());
        let class = w("NetMeterForm");
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(form_proc),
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
        let sc = scale();
        let cw = (width * sc) as i32;
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
        let ex = if topmost { WS_EX_TOPMOST } else { 0 };
        let style = if topmost { style } else { style | WS_MINIMIZEBOX };
        let hwnd = CreateWindowExW(ex, class.as_ptr(), w(&crate::i18n::tr(title)).as_ptr(), style,
                                   0, 0, cw, 100, std::ptr::null_mut(), std::ptr::null_mut(), inst, std::ptr::null());
        if hwnd.is_null() {
            return hwnd;
        }
        let dark: BOOL = (!crate::theme::light()) as BOOL;
        DwmSetWindowAttribute(hwnd, 20, &dark as *const _ as *const _, 4);
        set_icon(hwnd, PAL.with(|p| p.get().3));
        let fonts = Fonts::current();
        FORMS.with(|m| m.borrow_mut().insert(hwnd as isize, Form {
            font_style: crate::style::get().key, dark,
            ui: Some(ui), edits: HashMap::new(), fonts, hits: Vec::new(), width: cw, height: 0,
            last: std::ptr::null_mut(), scroll: 0,
        }));
        // первый проход — узнаём высоту, ставим окно по центру (на треть сверху)
        run(hwnd, None, None);
        let (cw, ch) = FORMS.with(|m| m.borrow().get(&(hwnd as isize)).map(|f| (f.width, f.height))).unwrap_or((cw, 100));
        let mut rc = RECT { left: 0, top: 0, right: cw, bottom: ch.min(max_client_h(hwnd)) };
        AdjustWindowRectEx(&mut rc, style, 0, ex);
        let (ww, wh) = (rc.right - rc.left, rc.bottom - rc.top);
        // по центру рабочей области (без панели задач)
        let mut wa: RECT = std::mem::zeroed();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut wa as *mut _ as *mut _, 0);
        let x = (wa.left + (wa.right - wa.left - ww) / 2).max(wa.left);
        let y = (wa.top + (wa.bottom - wa.top - wh) / 2).max(wa.top);
        SetWindowPos(hwnd, std::ptr::null_mut(), x, y, ww, wh, SWP_NOZORDER);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        if tick_ms > 0 {
            SetTimer(hwnd, 1, tick_ms, None);
        }
        hwnd
    }
}

/// Один проход интерфейса. `paint` — DC окна (рисуем на экран), `click` — координаты клика.
fn run(hwnd: HWND, paint: Option<HDC>, click: Option<(i32, i32)>) {
    let key = hwnd as isize;
    let Some(mut form) = FORMS.with(|m| m.borrow_mut().remove(&key)) else { return };
    let Some(mut f) = form.ui.take() else {
        FORMS.with(|m| m.borrow_mut().insert(key, form));
        return;
    };
    form.sync_appearance(hwnd);
    let keep;
    unsafe {
        let wdc = GetDC(hwnd);
        let height = form.height.max(1);
        let view = client_h(hwnd).max(1);
        let mem = CreateCompatibleDC(wdc);
        let bh = height.max(view).max(2000) + 400;
        let sy = form.scroll;
        let click = click.map(|(x, y)| (x, y + sy));
        let bmp = CreateCompatibleBitmap(wdc, form.width, bh);
        let old = SelectObject(mem, bmp);
        SetBkMode(mem, TRANSPARENT as i32);
        let sc = scale();
        let pad = (16.0 * sc) as i32;
        let mut ui = Ui {
            hwnd, dc: mem, f: form.fonts, sc, pad, x: pad, y: pad, width: form.width - 2 * pad,
            row: None, click, hits: Vec::new(), edits: std::mem::take(&mut form.edits), used: HashSet::new(),
            skipped: false, min_y: 0, scroll: sy, view_h: view, to_top: false,
        };
        ui.fill(0, 0, form.width, bh, bg());
        keep = f(&mut ui);
        if ui.skipped {
            // данных сейчас нет (программа занята, например открыто меню) — окно оставляем как было
            form.edits = std::mem::take(&mut ui.edits);
            if let (Some(dc), false) = (paint, form.last.is_null()) {
                SelectObject(mem, form.last);
                BitBlt(dc, 0, 0, form.width, view, mem, 0, sy, SRCCOPY);
            }
            SelectObject(mem, old);
            DeleteObject(bmp);
            DeleteDC(mem);
            ReleaseDC(hwnd, wdc);
            form.ui = Some(f);
            if IsWindow(hwnd) != 0 {
                FORMS.with(|m| m.borrow_mut().insert(key, form));
                if paint.is_none() && click.is_some() {
                    invalidate(hwnd); // клик не обработан — попробуем на следующей перерисовке
                }
            }
            return;
        }
        let content_h = (ui.y + pad).max(ui.min_y);
        if ui.to_top && form.scroll != 0 {
            form.scroll = 0;
            invalidate(hwnd);
        }
        // поля ввода, которые в этот раз не понадобились, прячем
        for (id, e) in &ui.edits {
            if !ui.used.contains(id) {
                ShowWindow(*e, SW_HIDE);
            }
        }
        form.edits = std::mem::take(&mut ui.edits);
        form.hits = std::mem::take(&mut ui.hits);
        if let Some(dc) = paint {
            BitBlt(dc, 0, 0, form.width, view, mem, 0, sy, SRCCOPY);
        }
        SelectObject(mem, old);
        // кадр храним до следующего
        if !form.last.is_null() {
            DeleteObject(form.last);
        }
        form.last = bmp;
        DeleteDC(mem);
        ReleaseDC(hwnd, wdc);
        if content_h != form.height {
            let first = form.height == 0;
            form.height = content_h;
            if !first {
                let mut rc = RECT { left: 0, top: 0, right: form.width, bottom: content_h.min(max_client_h(hwnd)) };
                AdjustWindowRectEx(&mut rc, GetWindowLongW(hwnd, GWL_STYLE) as u32, 0,
                                   GetWindowLongW(hwnd, GWL_EXSTYLE) as u32);
                SetWindowPos(hwnd, std::ptr::null_mut(), 0, 0, rc.right - rc.left, rc.bottom - rc.top,
                             SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
        }
    }
    form.ui = Some(f);
    if unsafe { IsWindow(hwnd) } != 0 {
        // прокрутка не дальше конца содержимого
        let max = (form.height - client_h(hwnd)).max(0);
        if form.scroll > max {
            form.scroll = max;
            invalidate(hwnd);
        }
        FORMS.with(|m| m.borrow_mut().insert(key, form));
        if !keep {
            unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) };
        }
    }
}

pub fn invalidate(hwnd: HWND) {
    unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
}

unsafe extern "system" fn form_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let dc = BeginPaint(hwnd, &mut ps);
            run(hwnd, Some(dc), None);
            EndPaint(hwnd, &ps);
            0
        }
        WM_ERASEBKGND => 1,
        WM_TIMER => {
            invalidate(hwnd);
            0
        }
        WM_LBUTTONUP => {
            let (x, y) = ((lp & 0xffff) as i16 as i32, ((lp >> 16) & 0xffff) as i16 as i32);
            run(hwnd, None, Some((x, y)));
            if IsWindow(hwnd) != 0 {
                invalidate(hwnd);
            }
            0
        }
        WM_SETCURSOR => {
            if (lp & 0xffff) as u32 == HTCLIENT {
                let mut pt = POINT { x: 0, y: 0 };
                GetCursorPos(&mut pt);
                ScreenToClient(hwnd, &mut pt);
                let over = FORMS.with(|m| m.borrow().get(&(hwnd as isize)).map_or(false, |f| {
                    let y = pt.y + f.scroll;
                    f.hits.iter().any(|r| pt.x >= r.left && pt.x < r.right && y >= r.top && y < r.bottom)
                }));
                if over {
                    SetCursor(LoadCursorW(std::ptr::null_mut(), IDC_HAND));
                    return 1;
                }
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_CTLCOLOREDIT => {
            let dc = wp as HDC;
            SetTextColor(dc, cref(crate::theme::fix(FG)));
            SetBkColor(dc, cref(btn()));
            EDIT_BRUSH.with(|b| {
                let mut b = b.borrow_mut();
                if b.0 != btn() {
                    if !b.1.is_null() {
                        DeleteObject(b.1);
                    }
                    *b = (btn(), CreateSolidBrush(cref(btn())));
                }
                b.1
            }) as LRESULT
        }
        WM_MOUSEMOVE => {
            // наведение: перерисовать (подсветка) и узнать, когда мышь уйдёт из окна
            let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE,
                                          hwndTrack: hwnd, dwHoverTime: 0 };
            TrackMouseEvent(&mut t);
            let (x, y) = ((lp & 0xffff) as i16 as i32, ((lp >> 16) & 0xffff) as i16 as i32);
            let moved = MOUSE.with(|m| m.borrow_mut().insert(hwnd as isize, (x, y))) != Some((x, y));
            if moved {
                invalidate(hwnd);
            }
            0
        }
        WM_MOUSEWHEEL => {
            // колёсико: прокрутка, если содержимое не помещается в окно
            let delta = ((wp >> 16) & 0xffff) as i16 as i32;
            let step = (60.0 * scale()) as i32;
            let ch = client_h(hwnd);
            let changed = FORMS.with(|m| {
                let mut m = m.borrow_mut();
                let Some(f) = m.get_mut(&(hwnd as isize)) else { return false };
                let max = (f.height - ch).max(0);
                let ns = (f.scroll - delta * step / 120).clamp(0, max);
                let ch = ns != f.scroll;
                f.scroll = ns;
                ch
            });
            if changed {
                invalidate(hwnd);
            }
            0
        }
        WM_MOUSELEAVE => {
            MOUSE.with(|m| m.borrow_mut().remove(&(hwnd as isize)));
            invalidate(hwnd);
            0
        }
        WM_KEYDOWN if wp == VK_ESCAPE as usize => {
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
            0
        }
        WM_DESTROY => {
            KillTimer(hwnd, 1);
            MOUSE.with(|m| m.borrow_mut().remove(&(hwnd as isize)));
            if QUIT_ON_CLOSE.with(|q| q.get()) == hwnd as isize {
                PostQuitMessage(0);
            }
            if let Some(f) = FORMS.with(|m| m.borrow_mut().remove(&(hwnd as isize))) {
                f.fonts.release();
                if !f.last.is_null() {
                    DeleteObject(f.last);
                }
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

#[allow(dead_code)]
struct Row {
    x: i32,
    h: i32,
    right: i32,
}

#[allow(dead_code)]
pub struct Ui {
    pub hwnd: HWND,
    dc: HDC,
    f: Fonts,
    sc: f64,
    pad: i32,
    x: i32,
    y: i32,
    pub width: i32,
    row: Option<Row>,
    click: Option<(i32, i32)>,
    hits: Vec<RECT>,
    edits: HashMap<u32, HWND>,
    used: HashSet<u32>,
    skipped: bool,
    /// окно не ниже этой высоты (боковое меню вкладок)
    min_y: i32,
    /// прокрутка содержимого и видимая высота окна
    scroll: i32,
    view_h: i32,
    /// вернуть прокрутку наверх (сменили страницу)
    to_top: bool,
}

impl Ui {
    /// Пропустить этот кадр: окно не перерисовывается и не меняет размер.
    pub fn skip(&mut self) {
        self.skipped = true;
    }

    pub fn s(&self, v: f64) -> i32 {
        (v * self.sc).round() as i32
    }

    fn font(&self, f: Font) -> HFONT {
        match f {
            Font::Norm => self.f.norm,
            Font::Bold => self.f.bold,
            Font::Big => self.f.big,
        }
    }

    pub fn fill(&self, l: i32, t: i32, r: i32, b: i32, col: u32) {
        unsafe {
            let br = CreateSolidBrush(cref(crate::theme::fix_fill(col)));
            FillRect(self.dc, &RECT { left: l, top: t, right: r, bottom: b }, br);
            DeleteObject(br);
        }
    }

    fn measure(&self, t: &str, f: Font) -> (i32, i32) {
        let t = &*crate::i18n::tr(t);
        unsafe {
            SelectObject(self.dc, self.font(f));
            let wt: Vec<u16> = t.encode_utf16().chain(std::iter::once(0)).collect();
            let mut sz = SIZE { cx: 0, cy: 0 };
            GetTextExtentPoint32W(self.dc, wt.as_ptr(), (wt.len() - 1) as i32, &mut sz);
            let mut tm: TEXTMETRICW = std::mem::zeroed();
            GetTextMetricsW(self.dc, &mut tm);
            (sz.cx, tm.tmHeight)
        }
    }

    fn draw(&self, x: i32, y: i32, t: &str, f: Font, col: u32) {
        let t = &*crate::i18n::tr(t);
        unsafe {
            SelectObject(self.dc, self.font(f));
            SetTextColor(self.dc, cref(crate::theme::fix(col)));
            let wt: Vec<u16> = t.encode_utf16().chain(std::iter::once(0)).collect();
            TextOutW(self.dc, x, y, wt.as_ptr(), (wt.len() - 1) as i32);
        }
    }

    fn clicked(&mut self, r: RECT) -> bool {
        self.hits.push(r);
        self.click.map_or(false, |(x, y)| x >= r.left && x < r.right && y >= r.top && y < r.bottom)
    }

    /// Место под элемент (w×h): в строке — слева направо, иначе — новой строкой.
    fn place(&mut self, w: i32, h: i32) -> (i32, i32) {
        if let Some(r) = self.row.as_mut() {
            let p = (r.x, self.y);
            r.x += w + (6.0 * self.sc) as i32;
            r.h = r.h.max(h);
            p
        } else {
            let p = (self.x, self.y);
            self.y += h;
            p
        }
    }

    pub fn gap(&mut self, v: f64) {
        self.y += self.s(v);
    }

    /// Элементы внутри `f` идут в одну строку.
    pub fn row(&mut self, f: impl FnOnce(&mut Ui)) {
        self.row = Some(Row { x: self.x, h: 0, right: self.x + self.width });
        f(self);
        let h = self.row.take().map_or(0, |r| r.h);
        self.y += h;
    }

    /// Текст; вне строки — с переносом по ширине окна.
    pub fn text(&mut self, t: &str, col: u32) {
        self.text_f(t, col, Font::Norm)
    }

    pub fn text_f(&mut self, t: &str, col: u32, f: Font) {
        if t.is_empty() {
            return;
        }
        if self.row.is_some() {
            let (tw, th) = self.measure(t, f);
            let (x, y) = self.place(tw, th);
            self.draw(x, y, t, f, col);
            return;
        }
        let t = &*crate::i18n::tr(t);
        unsafe {
            SelectObject(self.dc, self.font(f));
            SetTextColor(self.dc, cref(crate::theme::fix(col)));
            let mut wt: Vec<u16> = t.encode_utf16().chain(std::iter::once(0)).collect();
            let mut rc = RECT { left: self.x, top: self.y, right: self.x + self.width, bottom: self.y + 10000 };
            DrawTextW(self.dc, wt.as_mut_ptr(), (wt.len() - 1) as i32, &mut rc, DT_WORDBREAK | DT_CALCRECT | DT_NOPREFIX);
            let h = rc.bottom - rc.top;
            rc.right = self.x + self.width;
            DrawTextW(self.dc, wt.as_mut_ptr(), (wt.len() - 1) as i32, &mut rc, DT_WORDBREAK | DT_NOPREFIX);
            self.y += h;
        }
    }

    /// Текст в колонке фиксированной ширины (для ровных таблиц).
    pub fn cell(&mut self, t: &str, col: u32, width: f64) {
        let (_, th) = self.measure(t, Font::Norm);
        let w = self.s(width);
        let (x, y) = self.place(w, th);
        let dy = self.row.as_ref().map_or(0, |_| self.s(4.0));
        self.draw(x, y + dy, t, Font::Norm, col);
    }

    #[allow(dead_code)]
    /// Текст у правого края текущей строки (не двигает раскладку).
    pub fn text_right(&mut self, t: &str, col: u32) {
        let (tw, th) = self.measure(t, Font::Norm);
        let right = self.row.as_ref().map_or(self.x + self.width, |r| r.right);
        let y = self.y + self.row.as_ref().map_or(0, |r| (r.h - th).max(0) / 2);
        self.draw(right - tw, y, t, Font::Norm, col);
    }

    /// Выбор одного из вариантов (кнопки в ряд, выбранная подсвечена). Возвращает номер нажатой.
    pub fn choice(&mut self, opts: &[&str], sel: Option<usize>) -> Option<usize> {
        let own_row = self.row.is_none();
        if own_row {
            self.row = Some(Row { x: self.x, h: 0, right: self.x + self.width });
        }
        let mut hit = None;
        for (i, o) in opts.iter().enumerate() {
            let (tw, th) = self.measure(o, Font::Norm);
            let (bw, bh) = (tw + self.s(20.0), th + self.s(10.0));
            // не помещается — переносим на следующую строку
            if let Some(r) = self.row.as_mut() {
                if r.x + bw > r.right && r.x > self.x {
                    self.y += r.h + (5.0 * self.sc) as i32;
                    r.x = self.x;
                    r.h = 0;
                }
            }
            let (x, y) = self.place(bw, bh);
            let on = sel == Some(i);
            self.fill(x, y, x + bw, y + bh, if on { crate::style::primary() } else { btn() });
            self.draw(x + (bw - tw) / 2, y + (bh - th) / 2, o, Font::Norm, if on { ON_ACC } else { FG });
            if self.clicked(RECT { left: x, top: y, right: x + bw, bottom: y + bh }) {
                hit = Some(i);
            }
        }
        if own_row {
            let h = self.row.take().map_or(0, |r| r.h);
            self.y += h;
        }
        hit
    }

    /// Вкладки сверху окна.
    pub fn tabs(&mut self, opts: &[&str], sel: usize) -> Option<usize> {
        let (_, th) = self.measure("Ag", Font::Bold);
        let h = th + self.s(12.0);
        let (x0, y) = (self.x, self.y);
        let mut x = x0;
        let mut hit = None;
        for (i, o) in opts.iter().enumerate() {
            let (tw, _) = self.measure(o, Font::Bold);
            let w = tw + self.s(22.0);
            let on = i == sel;
            if on {
                self.fill(x, y, x + w, y + h, card());
            }
            self.draw(x + (w - tw) / 2, y + self.s(5.0), o, Font::Bold, if on { FG } else { DIM });
            if on {
                self.fill(x, y + h - self.s(3.0), x + w, y + h, crate::style::accent());
            }
            if self.clicked(RECT { left: x, top: y, right: x + w, bottom: y + h }) {
                hit = Some(i);
            }
            x += w + self.s(2.0);
        }
        self.fill(x0, y + h, x0 + self.width, y + h + 1, card());
        self.y += h + self.s(14.0);
        hit
    }

    /// Своя отрисовка в прямоугольнике (координаты окна). `draw` рисует в DC и отдаёт кликабельные зоны;
    /// возвращает зону, по которой кликнули в этом кадре.
    pub fn canvas<T: Clone>(&mut self, draw: impl FnOnce(HDC) -> Vec<(RECT, T)>) -> Option<T> {
        let zones = draw(self.dc);
        let mut hit = None;
        for (r, t) in zones {
            if self.clicked(r) {
                hit = Some(t);
            }
        }
        hit
    }

    /// Сколько содержимого прокручено вверх (рисуем всё как есть — окно само показывает нужную часть).
    pub fn scroll(&self) -> i32 {
        self.scroll
    }

    /// Вернуть прокрутку наверх (после смены страницы).
    pub fn scroll_top(&mut self) {
        self.to_top = true;
    }

    /// Видимая высота окна.
    pub fn view_h(&self) -> i32 {
        self.view_h
    }

    /// Где мышь (координаты окна), если она над этим окном.
    pub fn mouse(&self) -> Option<(i32, i32)> {
        // Где курсор — по его положению и размерам окна, без «какое окно под курсором» и без
        // WM_MOUSELEAVE: те на миг давали «мыши нет», и подсветка пункта под неподвижной мышью мигала.
        // Мышь стоит — ответ каждый кадр одинаковый.
        unsafe {
            if IsIconic(self.hwnd) != 0 || IsWindowVisible(self.hwnd) == 0 {
                return None;
            }
            let mut pt = POINT { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            ScreenToClient(self.hwnd, &mut pt);
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(self.hwnd, &mut rc);
            (pt.x >= 0 && pt.y >= 0 && pt.x < rc.right && pt.y < rc.bottom).then_some((pt.x, pt.y + self.scroll))
        }
    }

    /// Сменить частоту перерисовки (быстро — пока идёт анимация).
    pub fn set_tick(&self, ms: u32) {
        unsafe { SetTimer(self.hwnd, 1, ms, None) };
    }

    pub fn pad(&self) -> i32 {
        self.pad
    }

    /// Ширина окна целиком.
    /// Ширина текущей области раскладки.
    pub fn width(&self) -> i32 {
        self.width
    }

    pub fn form_w(&self) -> i32 {
        self.width + 2 * self.pad
    }

    pub fn pos(&self) -> (i32, i32) {
        (self.x, self.y)
    }

    /// Сдвинуть «курсор» раскладки: дальше элементы идут с (x, y) шириной w.
    pub fn set_area(&mut self, x: i32, y: i32, w: i32) {
        self.x = x;
        self.y = y;
        self.width = w;
    }

    pub fn set_min_h(&mut self, h: i32) {
        self.min_y = self.min_y.max(h);
    }

    pub fn add_y(&mut self, h: i32) {
        self.y += h;
    }

    /// Вкладки столбиком слева (новые интерфейсы). Содержимое дальше идёт справа от них.
    pub fn side_tabs(&mut self, opts: &[&str], sel: usize) -> Option<usize> {
        let sw = self.s(180.0);
        let (_, th) = self.measure("Ag", Font::Norm);
        let h = th + self.s(16.0);
        let side_bg = if crate::theme::light() { bg() } else { mix_u32(bg(), 0x000000, 0.25) };
        self.fill(0, 0, sw, self.y + 10000, side_bg);
        self.fill(sw - 1, 0, sw, self.y + 10000, btn());
        let mut y = self.y;
        let mut hit = None;
        for (i, o) in opts.iter().enumerate() {
            let on = i == sel;
            let (l, r) = (self.s(10.0), sw - self.s(10.0));
            if on {
                self.fill(l, y, r, y + h, card());
                self.fill(l, y + self.s(8.0), l + self.s(3.0), y + h - self.s(8.0), crate::style::accent());
            }
            let label = match crate::style::get().key {
                "hud" => crate::i18n::tr(o).to_uppercase(),
                "terminal" => format!("{} {}", i + 1, crate::i18n::tr(o).to_lowercase()),
                _ => crate::i18n::tr(o).into_owned(),
            };
            self.draw(l + self.s(14.0), y + (h - th) / 2, &label, if on { Font::Bold } else { Font::Norm }, if on { FG } else { DIM });
            if self.clicked(RECT { left: l, top: y, right: r, bottom: y + h }) {
                hit = Some(i);
            }
            y += h + self.s(4.0);
        }
        self.min_y = y + self.pad;
        self.x = sw + self.pad;
        self.width -= sw;
        hit
    }

    /// Заголовок раздела.
    pub fn section(&mut self, title: &str) {
        let t = crate::style::title(&crate::i18n::tr(title));
        self.text_f(&t, crate::style::accent(), Font::Bold);
        self.y += self.s(6.0);
    }

    pub fn button(&mut self, label: &str, primary: bool) -> bool {
        let (tw, th) = self.measure(label, Font::Bold);
        let (bw, bh) = (tw + self.s(24.0), th + self.s(8.0));
        let (x, y) = self.place(bw, bh);
        self.fill(x, y, x + bw, y + bh, if primary { crate::style::primary() } else { btn() });
        self.draw(x + (bw - tw) / 2, y + (bh - th) / 2, label, Font::Bold, if primary { ON_ACC } else { FG });
        self.clicked(RECT { left: x, top: y, right: x + bw, bottom: y + bh })
    }

    #[allow(dead_code)]
    pub fn link(&mut self, label: &str) -> bool {
        let (tw, th) = self.measure(label, Font::Norm);
        let (x, y) = self.place(tw, th);
        self.draw(x, y, label, Font::Norm, crate::style::accent());
        self.clicked(RECT { left: x - 2, top: y, right: x + tw + 2, bottom: y + th })
    }

    /// Строка-карточка во всю ширину: текст слева и справа. Возвращает true по клику.
    pub fn list_row(&mut self, left: &str, right: &str, left_col: u32, selected: bool) -> bool {
        let (_, th) = self.measure(left, Font::Bold);
        let h = th + self.s(10.0);
        let (x, y) = (self.x, self.y);
        self.y += h + self.s(3.0);
        self.fill(x, y, x + self.width, y + h, if selected { 0x2b3a2e } else { card() });
        self.draw(x + self.s(10.0), y + self.s(5.0), left, Font::Bold, left_col);
        let (rw, _) = self.measure(right, Font::Norm);
        self.draw(x + self.width - self.s(10.0) - rw, y + self.s(5.0), right, Font::Norm, DIM);
        self.clicked(RECT { left: x, top: y, right: x + self.width, bottom: y + h })
    }

    /// Строка с полосой-долей (как в «Использовании данных» Windows): имя, справа размер и проценты,
    /// подложка закрашена на `frac` ширины.
    pub fn bar_row(&mut self, left: &str, size: &str, pct: &str, frac: f64) {
        let (_, th) = self.measure(left, Font::Bold);
        let h = th + self.s(14.0);
        let (x, y) = (self.x, self.y);
        self.y += h + self.s(4.0);
        self.fill(x, y, x + self.width, y + h, card());
        let acc = crate::style::accent();
        let bw = (self.width as f64 * frac.clamp(0.0, 1.0)).round() as i32;
        if bw > 0 {
            self.fill(x, y, x + bw.max(self.s(3.0)), y + h, mix_u32(card(), acc, 0.30));
            self.fill(x, y, x + self.s(3.0), y + h, acc);
        }
        let ty = y + (h - th) / 2;
        let (pw, _) = self.measure(pct, Font::Norm);
        let px = x + self.width - self.s(12.0) - self.s(44.0).max(pw);
        self.draw(x + self.width - self.s(12.0) - pw, ty, pct, Font::Norm, DIM);
        let (sw, _) = self.measure(size, Font::Bold);
        let amount_x = px - self.s(14.0) - sw;
        self.draw(amount_x, ty, size, Font::Bold, FG);
        let mut label = left.to_string();
        let room = amount_x - x - self.s(24.0);
        if self.measure(&label, Font::Bold).0 > room {
            while !label.is_empty() && self.measure(&format!("{label}…"), Font::Bold).0 > room { label.pop(); }
            label.push('…');
        }
        self.draw(x + self.s(12.0), ty, &label, Font::Bold, FG);
    }

    /// Иконка из ресурсов exe.
    pub fn icon(&mut self, id: u16, size: f64) {
        let sz = self.s(size);
        let (x, y) = self.place(sz, sz);
        unsafe {
            let h = LoadImageW(GetModuleHandleW(std::ptr::null()), id as usize as *const u16, IMAGE_ICON, sz, sz, LR_DEFAULTCOLOR);
            if !h.is_null() {
                DrawIconEx(self.dc, x, y, h as HICON, sz, sz, 0, std::ptr::null_mut(), DI_NORMAL);
                DestroyIcon(h as HICON);
            }
        }
    }

    /// Флажок: строка-карточка с галочкой, клик по всей строке. Возвращает true, если переключили.
    pub fn check(&mut self, label: &str, on: &mut bool) -> bool {
        let (_, th) = self.measure(label, Font::Norm);
        let h = th + self.s(14.0);
        let (x, y) = (self.x, self.y);
        self.y += h + self.s(4.0);
        self.fill(x, y, x + self.width, y + h, card());
        let b = self.s(16.0);
        let (bx, by) = (x + self.s(10.0), y + (h - b) / 2);
        self.fill(bx, by, bx + b, by + b, if *on { crate::style::primary() } else { btn() });
        if *on {
            let (cw, chh) = self.measure("✓", Font::Bold);
            self.draw(bx + (b - cw) / 2, by + (b - chh) / 2, "✓", Font::Bold, ON_ACC);
        }
        self.draw(bx + b + self.s(10.0), y + (h - th) / 2, label, Font::Norm, FG);
        let hit = self.clicked(RECT { left: x, top: y, right: x + self.width, bottom: y + h });
        if hit {
            *on = !*on;
        }
        hit
    }

    /// Полоса прогресса во всю ширину.
    pub fn progress(&mut self, frac: f64) {
        let h = self.s(8.0);
        let (x, y) = (self.x, self.y);
        self.y += h;
        self.fill(x, y, x + self.width, y + h, btn());
        self.fill(x, y, x + (self.width as f64 * frac.clamp(0.0, 1.0)) as i32, y + h, GOOD);
    }

    /// Поле ввода. `id` — постоянный номер поля в этом окне; `init` — текст при первом показе.
    pub fn edit(&mut self, id: u32, init: &str, width: f64) -> String {
        let (_, th) = self.measure("Ag", Font::Norm);
        let ew_ = if width <= 0.0 { self.width } else { self.s(width) };
        let h = th + self.s(8.0);
        let (x, y) = self.place(ew_, h);
        self.fill(x, y, x + ew_, y + h, btn());
        self.used.insert(id);
        unsafe {
            let e = match self.edits.get(&id) {
                Some(e) => *e,
                None => {
                    let e = CreateWindowExW(0, w_static("EDIT"), w(init).as_ptr(),
                                            WS_CHILD | WS_VISIBLE | ES_AUTOHSCROLL as u32,
                                            0, 0, 10, 10, self.hwnd, id as usize as HMENU,
                                            GetModuleHandleW(std::ptr::null()), std::ptr::null());
                    SendMessageW(e, WM_SETFONT, self.f.norm as usize, 1);
                    if self.edits.is_empty() {
                        SetFocus(e);
                    }
                    self.edits.insert(id, e);
                    e
                }
            };
            let (ex, ey, ew, eh) = (x + self.s(6.0), y + (h - th) / 2 - self.scroll, ew_ - self.s(12.0), th);
            let mut r: RECT = std::mem::zeroed();
            GetWindowRect(e, &mut r);
            let mut p = POINT { x: r.left, y: r.top };
            ScreenToClient(self.hwnd, &mut p);
            if p.x != ex || p.y != ey || r.right - r.left != ew || r.bottom - r.top != eh || IsWindowVisible(e) == 0 {
                SetWindowPos(e, std::ptr::null_mut(), ex, ey, ew, eh, SWP_NOZORDER | SWP_SHOWWINDOW);
            }
            let mut buf = [0u16; 512];
            let n = GetWindowTextW(e, buf.as_mut_ptr(), buf.len() as i32);
            String::from_utf16_lossy(&buf[..n.max(0) as usize])
        }
    }

    /// Задать текст поля (например, после «Сбросить»).
    pub fn set_edit(&mut self, id: u32, text: &str) {
        if let Some(e) = self.edits.get(&id) {
            unsafe { SetWindowTextW(*e, w(text).as_ptr()) };
        }
    }
}

fn w_static(s: &str) -> *const u16 {
    // классы окон — короткие ASCII-строки; держим их в статической памяти
    thread_local!(static CACHE: RefCell<HashMap<String, Vec<u16>>> = RefCell::new(HashMap::new()));
    CACHE.with(|c| c.borrow_mut().entry(s.to_string()).or_insert_with(|| w(s)).as_ptr())
}

pub fn msg(hwnd: HWND, text: &str, flags: MESSAGEBOX_STYLE) -> i32 {
    let text = &*crate::i18n::tr(text);
    unsafe { MessageBoxW(hwnd, w(text).as_ptr(), w("NetMeter").as_ptr(), flags | MB_SETFOREGROUND) }
}

fn mix_u32(a: u32, b: u32, t: f64) -> u32 {
    let f = |sh: u32| {
        let (x, y) = (((a >> sh) & 0xff) as f64, ((b >> sh) & 0xff) as f64);
        ((x + (y - x) * t).round().clamp(0.0, 255.0) as u32) << sh
    };
    f(16) | f(8) | f(0)
}
