//! Главное окно новых интерфейсов: одно окно со страницами вместо отдельных окон.
//! Слева меню (логотип, страницы, версия, выход), справа страница: сводка, трафик по программам,
//! кто в сети и все вкладки настроек. Клик по пункту меню переключает страницу в этом же окне.

use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering};

use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::stats::Hit;
use crate::{ui, with_app};

pub const PAGES: [&str; 15] = ["Обзор", "Трафик", "Кто в сети", "Виджет", "Пинг", "Оверлей", "Оформление", "Инструменты", "Система", "Zapret", "Клипы", "Перевод", "Игровой режим", "Звук", "Тест скорости"];
pub const P_OVERVIEW: usize = 0;
pub const P_APPS: usize = 1;
pub const P_LAN: usize = 2;
/// вкладки настроек: P_SETTINGS + номер вкладки (0 — виджет … 5 — система)
pub const P_SETTINGS: usize = 3;
pub const P_ZAPRET: usize = 9;
pub const P_REPLAY: usize = 10;
pub const P_TRANSLATE: usize = 11;
pub const P_BOOST: usize = 12;
pub const P_SOUND: usize = 13;
pub const P_SPEED: usize = 14;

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
            P_SPEED => crate::speedwin::open_window(),
            P_ZAPRET | P_REPLAY | P_TRANSLATE | P_BOOST | P_SOUND => crate::settings::open(4),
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
    let win_bg = with_app(|a| a.wt().bg).unwrap_or(0x1b1f25);
    let mut page = page.min(PAGES.len() - 1);
    let mut reopen = false;
    let mut period = 0usize;
    let mut lan = crate::lan::LanPage::default();
    let mut banner: Option<crate::banner::Banner> = None;
    let mut last_h = 0i32;
    // подсветка пунктов меню при наведении (0…1) и когда кадр был в прошлый раз
    let mut glow = vec![0.0f64; PAGES.len() + 1];
    let mut glow_t = std::time::Instant::now();
    // какой таймер перерисовки сейчас стоит (меняем, только когда нужен другой)
    let mut cur_tick = if festive { 80 } else { 1000 };
    let base_tick = if festive { 80 } else { 1000 };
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
        let ban = if festive { s(56.0) } else { 0 };
        if festive {
            let b = banner.get_or_insert_with(|| crate::banner::Banner::new(theme_key, fw, ban, sc).styled(crate::style::get().key, win_bg));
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
        // наведение: какой пункт под мышью — тот плавно загорается, остальные гаснут
        let ih = s(34.0);
        let top0 = ban + s(18.0) + s(44.0);
        let hover = u.mouse().and_then(|(mx, my)| {
            if mx < s(10.0) || mx >= side - s(10.0) {
                return None;
            }
            let i = (my - top0).div_euclid(ih + s(4.0));
            if my >= top0 && (i as usize) < PAGES.len() && (my - top0) % (ih + s(4.0)) < ih {
                return Some(i as usize);
            }
            let ey = ban + nav_h - s(48.0);
            (my >= ey && my < ey + ih).then_some(PAGES.len())
        });
        let dt = glow_t.elapsed().as_secs_f64().min(0.1);
        glow_t = std::time::Instant::now();
        let mut moving = false;
        for (i, g) in glow.iter_mut().enumerate() {
            let target = if hover == Some(i) { 1.0 } else { 0.0 };
            let speed = if target > *g { 9.0 } else { 5.0 }; // загорается быстро, гаснет мягче
            let ng = if target > *g { (*g + speed * dt).min(1.0) } else { (*g - speed * dt).max(0.0) };
            if (ng - target).abs() > 0.001 {
                moving = true;
            }
            *g = ng;
        }
        // сколько ждать до следующего кадра: анимация подсветки — 16 мс, страницы с прогрессом — 150–200 мс
        let mut want = if moving { 16 } else { base_tick };
        let gl = glow.clone();
        let Some(nav_hit) = with_app(|a| u.canvas(|dc| a.side_nav_into(dc, 0, ban, side, nav_h, page, &PAGES, &gl))) else {
            u.skip();
            return true;
        };
        match nav_hit {
            Some(Hit::Nav(i)) => page = i as usize,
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
            P_SPEED => {
                u.section("Тест скорости");
                if crate::speedwin::page(u) {
                    want = want.min(150); // цифры и график по ходу замера
                }
            }
            P_REPLAY | P_TRANSLATE | P_BOOST | P_SOUND => {
                let e = match page {
                    P_REPLAY => &crate::extras::REPLAY,
                    P_TRANSLATE => &crate::extras::TRANSLATE,
                    P_BOOST => &crate::extras::BOOST,
                    _ => &crate::extras::SOUND,
                };
                match page {
                    P_REPLAY => crate::settings::replay_body(u),
                    P_TRANSLATE => crate::settings::translate_body(u),
                    P_BOOST => crate::settings::boost_body(u),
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
                crate::settings::tab_body(u, page - P_SETTINGS, &snap, &mut reopen);
            }
        }
        if want != cur_tick {
            cur_tick = want;
            u.set_tick(want);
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
