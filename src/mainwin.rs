//! Главное окно новых интерфейсов: одно окно со страницами вместо отдельных окон.
//! Слева меню (логотип, страницы, версия, выход), справа страница: сводка, трафик по программам,
//! кто в сети и все вкладки настроек. Клик по пункту меню переключает страницу в этом же окне.

use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering};

use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::stats::Hit;
use crate::{ui, with_app};

pub const PAGES: [&str; 9] = ["Обзор", "Трафик", "Кто в сети", "Виджет", "Пинг", "Оверлей", "Оформление", "Инструменты", "Система"];
pub const P_OVERVIEW: usize = 0;
pub const P_APPS: usize = 1;
pub const P_LAN: usize = 2;
/// вкладки настроек: P_SETTINGS + номер вкладки (0 — виджет … 5 — система)
pub const P_SETTINGS: usize = 3;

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

/// Закрыть и открыть заново (сменилась тема или интерфейс — новые шрифты и шапка).
pub fn restart(page: usize) {
    if let Some(h) = alive() {
        WIN.store(0, Ordering::Relaxed);
        unsafe { PostMessageW(h, WM_CLOSE, 0, 0) };
        if !crate::style::is_old() {
            open(page);
        }
    }
}

pub fn is_open() -> bool {
    alive().is_some()
}

/// Создать окно (вызывается из обработчика сообщений программы, App свободен).
pub fn create(page: usize) {
    if crate::style::is_old() {
        // старый интерфейс — отдельные окна, как раньше
        match page {
            P_OVERVIEW => { with_app(|a| a.open_stats()); }
            P_APPS => crate::apps::open_window(),
            P_LAN => crate::lan::open_window(),
            _ => crate::settings::open(page - P_SETTINGS),
        }
        return;
    }
    if let Some(h) = alive() {
        REQ.store(page, Ordering::Relaxed);
        unsafe { SetForegroundWindow(h) };
        return;
    }
    let festive = with_app(|a| a.theme.festive()).unwrap_or(false);
    let theme_key = with_app(|a| a.theme.key).unwrap_or("classic");
    let mut page = page.min(PAGES.len() - 1);
    let mut reopen = false;
    let mut period = 0usize;
    let mut lan = crate::lan::LanPage::default();
    let mut banner: Option<crate::banner::Banner> = None;
    let mut last_h = 0i32;
    let sc0 = ui::scale();
    let ow0 = with_app(|a| a.overview_size().0).unwrap_or((928.0 * sc0) as i32);
    let width = ((200.0 * sc0 + ow0 as f64 + 32.0 * sc0) / sc0).max(1000.0);
    let hwnd = ui::open_ex("NetMeter", width, if festive { 80 } else { 1000 }, false, Box::new(move |u| {
        let r = REQ.swap(usize::MAX, Ordering::Relaxed);
        if r != usize::MAX {
            page = r.min(PAGES.len() - 1);
        }
        let sc = ui::scale();
        let s = |v: f64| (v * sc).round() as i32;
        let (fw, pad) = (u.form_w(), u.pad());
        let ban = if festive { s(64.0) } else { 0 };
        if festive {
            let b = banner.get_or_insert_with(|| crate::banner::Banner::new(theme_key, fw, ban, sc));
            b.tick();
            u.canvas::<()>(|dc| {
                b.draw(dc);
                Vec::new()
            });
        }
        let side = s(200.0);
        let Some((ow, oh)) = with_app(|a| a.overview_size()) else { u.skip(); return true };
        let nav_min = s(150.0) + PAGES.len() as i32 * s(38.0) + s(110.0);
        let nav_h = nav_min.max(oh + 2 * pad).max(last_h - ban);
        let Some(nav_hit) = with_app(|a| u.canvas(|dc| a.side_nav_into(dc, 0, ban, side, nav_h, page, &PAGES))) else {
            u.skip();
            return true;
        };
        match nav_hit {
            Some(Hit::Nav(i)) => page = i as usize,
            Some(Hit::CloseApp) => {
                if let Some(h) = with_app(|a| a.hwnd) {
                    unsafe { PostMessageW(h, WM_CLOSE, 0, 0) };
                }
            }
            _ => {}
        }
        let cx = side + pad;
        u.set_area(cx, ban + pad, fw - side - 2 * pad);
        match page {
            P_OVERVIEW => {
                let Some(hit) = with_app(|a| u.canvas(|dc| a.overview_into(dc, cx, ban + pad))) else {
                    u.skip();
                    return true;
                };
                u.add_y(oh);
                let _ = ow;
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
            _ => {
                let Some(snap) = crate::settings::snap() else { u.skip(); return true };
                crate::settings::tab_body(u, page - P_SETTINGS, &snap, &mut reopen);
            }
        }
        last_h = u.pos().1 + pad;
        u.set_min_h(ban + nav_h);
        if reopen {
            // сменился интерфейс — окно заново, уже с новыми шрифтами (или старое окно настроек)
            WIN.store(0, Ordering::Relaxed);
            with_app(|a| a.post_form(crate::ID_SETTINGS_LOOK));
            return false;
        }
        true
    }));
    WIN.store(hwnd as isize, Ordering::Relaxed);
}
