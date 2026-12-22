//! Главное окно новых интерфейсов: одно окно со страницами вместо отдельных окон.
//! Слева меню (логотип, страницы, версия, выход), справа страница: сводка, трафик по программам,
//! кто в сети и все вкладки настроек. Клик по пункту меню переключает страницу в этом же окне.

use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering};

use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::stats::Hit;
use crate::{ui, with_app};

pub const PAGES: [&str; 14] = ["Обзор", "Трафик", "Кто в сети", "Виджет", "Пинг", "Оверлей", "Оформление", "Инструменты", "Система", "Zapret", "Клипы", "Перевод", "Звук", "Тест скорости"];
pub const P_OVERVIEW: usize = 0;
pub const P_APPS: usize = 1;
pub const P_LAN: usize = 2;
/// вкладки настроек: P_SETTINGS + номер вкладки (0 — виджет … 5 — система)
pub const P_SETTINGS: usize = 3;
pub const P_ZAPRET: usize = 9;
pub const P_REPLAY: usize = 10;
pub const P_TRANSLATE: usize = 11;
pub const P_SOUND: usize = 12;
pub const P_SPEED: usize = 13;

static WIN: AtomicIsize = AtomicIsize::new(0);
static HOST: AtomicIsize = AtomicIsize::new(0);
static REQ: AtomicUsize = AtomicUsize::new(usize::MAX);

/// Сообщение главному окну программы: открыть страницу (wParam = MSG_BASE + страница).
pub const MSG_BASE: usize = 600;

pub fn set_host(h: windows_sys::Win32::Foundation::HWND) {
    HOST.store(h as isize, Ordering::Relaxed);
}

fn alive() -> Option<windows_sys::Win32::Foundation::HWND> {
    let h = WIN.load(Ordering::Relaxed);
    (h != 0 && unsafe { IsWindow(h as _) } != 0).then_some(h as _)
}

/// Открыть страницу. Окно уже открыто — переключаем страницу в нём; нет — создаём (через очередь
/// сообщений программы, чтобы не строить окно посреди другой работы).
pub fn open(page: usize) {
    if let Some(h) = alive() {
        REQ.store(page, Ordering::Relaxed);
        unsafe {
            ShowWindow(h, SW_RESTORE);
            SetForegroundWindow(h);
        }
        ui::invalidate(h);
        return;
    }
    let host = HOST.load(Ordering::Relaxed);
    if host != 0 {
        unsafe { PostMessageW(host as _, crate::WM_APP_FORM, MSG_BASE + page, 0) };
    }
}

/// Обновляем содержимое без смены HWND, фокуса, страницы и прокрутки.
pub fn refresh() {
    if let Some(h) = alive() {
        ui::invalidate(h);
    }
}

pub fn is_open() -> bool {
    alive().is_some()
}

/// Создать окно (вызывается из обработчика сообщений программы, App свободен).
pub fn create(page: usize) {
    if let Some(h) = alive() {
        REQ.store(page, Ordering::Relaxed);
        unsafe { SetForegroundWindow(h) };
        return;
    }
    let mut page = page.min(PAGES.len() - 1);
    let mut period = 0usize;
    let mut lan = crate::lan::LanPage::default();
    let mut banner: Option<crate::banner::Banner> = None;
    let initial_tick = with_app(|a| if a.theme.festive() { 90 } else { 1000 }).unwrap_or(1000);
    let mut cur_tick = initial_tick;
    let sc0 = ui::scale();
    let ow0 = with_app(|a| a.overview_size().0).unwrap_or((928.0 * sc0) as i32);
    let width = ((200.0 * sc0 + ow0 as f64 + 32.0 * sc0) / sc0).max(1000.0);
    let hwnd = ui::open_ex("NetMeter", width, initial_tick, false, Box::new(move |u| {
        let r = REQ.swap(usize::MAX, Ordering::Relaxed);
        if r != usize::MAX {
            page = r.min(PAGES.len() - 1);
        }
        let sc = ui::scale();
        let s = |v: f64| (v * sc).round() as i32;
        let (fw, pad) = (u.form_w(), u.pad());
        let ban = s(crate::banner::HEIGHT);
        // прокрутка: шапка и меню слева стоят на месте, крутится только страница справа
        let sy = u.scroll();
        let vh = u.view_h();
        let side = s(200.0);
        let Some((oh, theme, win_bg)) = with_app(|a| (a.overview_size().1, a.theme, a.wt().bg))
            else { u.skip(); return true };
        let style = crate::style::get().key;
        let nav_min = s(150.0) + PAGES.len() as i32 * s(38.0) + s(110.0);
        // меню — на всю видимую высоту окна (и не короче, чем нужно пунктам)
        let nav_h = nav_min.max(vh - ban);
        let nav_y = ban + sy;
        let mut want = if theme.festive() { 90 } else { 1000 };
        let mouse = u.mouse();
        let Some(nav_hit) = with_app(|a| {
            u.canvas(|dc| a.side_nav_into(dc, 0, nav_y, side, nav_h, page, &PAGES, mouse))
        }) else {
            u.skip();
            return true;
        };
        match nav_hit {
            Some(Hit::Nav(i)) => {
                page = i as usize;
                u.scroll_top();
            }
            Some(Hit::CloseApp) => crate::stats::on_click(u.hwnd, Hit::CloseApp),
            _ => {}
        }
        let cx = side + pad;
        u.set_area(cx, ban + pad, fw - side - 2 * pad);
        match page {
            P_OVERVIEW => {
                with_app(|a| a.refresh_net_info());
                let Some(hit) = with_app(|a| u.canvas(|dc| a.overview_into(dc, cx, ban + pad))) else {
                    u.skip();
                    return true;
                };
                u.add_y(oh);
                match hit {
                    Some(Hit::Apps) => page = P_APPS,
                    Some(h) => crate::stats::on_click(u.hwnd, h),
                    None => {}
                }
            }
            P_APPS => {
                u.section("Трафик по программам");
                if !crate::apps::page(u, &mut period) {
                    return true;
                }
            }
            P_LAN => {
                u.section("Кто в моей сети");
                crate::lan::page(u, &mut lan, false);
            }
            P_SPEED => {
                u.section("Тест скорости");
                if crate::speedwin::page(u) {
                    want = want.min(150); // цифры и график по ходу замера
                }
            }
            P_REPLAY | P_TRANSLATE | P_SOUND => {
                let e = match page {
                    P_REPLAY => &crate::extras::REPLAY,
                    P_TRANSLATE => &crate::extras::TRANSLATE,
                    _ => &crate::extras::SOUND,
                };
                match page {
                    P_REPLAY => crate::settings::replay_body(u),
                    P_TRANSLATE => crate::settings::translate_body(u),
                    _ => crate::settings::sound_body(u),
                }
                if crate::extras::dl(e).running {
                    want = want.min(200);
                }
            }
            P_ZAPRET => {
                let Some(snap) = crate::settings::snap() else { u.skip(); return true };
                crate::settings::zapret_body(u, &snap);
                if crate::extras::dl(&crate::extras::ZAPRET).running || crate::zapret::svc().busy {
                    want = want.min(200); // прогресс скачивания и проверки
                }
            }
            _ => {
                let Some(snap) = crate::settings::snap() else { u.skip(); return true };
                crate::settings::tab_body(u, page - P_SETTINGS, &snap);
                // Клик обрабатывался с прежними шрифтами и палитрой. Оставляем
                // последний цельный кадр до следующего WM_PAINT с новым оформлением.
                if style != crate::style::get().key || with_app(|a| a.theme.key) != Some(theme.key) {
                    u.skip();
                    return true;
                }
            }
        }
        if want != cur_tick {
            cur_tick = want;
            u.set_tick(want);
        }
        u.set_min_h(ban + nav_min);
        // шапка — поверх всего, вверху видимой части
        {
            let b = crate::banner::Banner::current(&mut banner, theme.key, fw, ban, style, win_bg);
            b.tick();
            u.canvas::<()>(|dc| unsafe {
                use windows_sys::Win32::Graphics::Gdi::*;
                if sy == 0 {
                    b.draw(dc);
                } else {
                    // рисуем шапку отдельно и ставим вверх видимой части
                    let mem = CreateCompatibleDC(dc);
                    let bmp = CreateCompatibleBitmap(dc, fw, ban);
                    let old = SelectObject(mem, bmp);
                    b.draw(mem);
                    BitBlt(dc, 0, sy, fw, ban, mem, 0, 0, SRCCOPY);
                    SelectObject(mem, old);
                    DeleteObject(bmp);
                    DeleteDC(mem);
                }
                Vec::new()
            });
        }
        true
    }));
    WIN.store(hwnd as isize, Ordering::Relaxed);
}
