//! Тест скорости: большие цифры (загрузка, отдача, пинг), график по ходу замера,
//! что это значит для игр, видео и стримов, и история замеров.

use std::cell::RefCell;

use windows_sys::Win32::Foundation::{RECT, SIZE};
use windows_sys::Win32::Graphics::Gdi::*;

use crate::net::{self, SpeedRecord, SpeedTest};
use crate::ui::{self, cref};
use crate::util::w;
use crate::with_app;

/// Город сервера Cloudflare по коду аэропорта.
fn city(colo: &str) -> String {
    let n = match colo {
        "ARN" => "Стокгольм", "HEL" => "Хельсинки", "FRA" => "Франкфурт", "AMS" => "Амстердам",
        "WAW" => "Варшава", "DME" | "SVO" | "VKO" => "Москва", "LED" => "Санкт-Петербург", "ALA" => "Алматы",
        "NQZ" | "TSE" => "Астана", "TAS" => "Ташкент", "IST" => "Стамбул", "LHR" => "Лондон", "CDG" => "Париж",
        "KBP" | "KIV" => "Киев", "OTP" => "Бухарест", "PRG" => "Прага", "VIE" => "Вена", "BUD" => "Будапешт",
        "RIX" => "Рига", "VNO" => "Вильнюс", "TLL" => "Таллин", "DXB" => "Дубай", "FRU" => "Бишкек",
        "SVX" => "Екатеринбург", "OVB" => "Новосибирск", "KZN" => "Казань", "CIT" => "Шымкент", "GYD" => "Баку",
        "TBS" => "Тбилиси", "EVN" => "Ереван", "MSQ" => "Минск", "CPH" => "Копенгаген", "OSL" => "Осло",
        "MXP" | "MIL" => "Милан", "MAD" => "Мадрид", "SOF" => "София", "BEG" => "Белград", "KJA" => "Красноярск",
        "" => return String::new(),
        c => return c.to_string(),
    };
    format!("{n} ({colo})")
}

fn speed_s(v: f64, bits: bool) -> (String, &'static str) {
    if bits {
        (if v >= 100.0 { format!("{v:.0}") } else { format!("{v:.1}") }, "Мбит/с")
    } else {
        let b = v / 8.0;
        (if b >= 100.0 { format!("{b:.0}") } else { format!("{b:.1}") }, "МБ/с")
    }
}

thread_local! {
    /// шрифты плиток: (масштаб×100, крупный, мелкий)
    static FONTS: RefCell<Option<(i32, HFONT, HFONT)>> = RefCell::new(None);
}

fn fonts(sc: f64) -> (HFONT, HFONT) {
    FONTS.with(|f| {
        let mut f = f.borrow_mut();
        let key = (sc * 100.0) as i32;
        if f.as_ref().map_or(true, |x| x.0 != key) {
            let mk = |pt: f64, bold: bool| unsafe {
                CreateFontW(-((pt * sc * 96.0 / 72.0).round() as i32), 0, 0, 0, crate::style::weight(bold), 0, 0, 0,
                            1, 0, 0, 5, 0, w(crate::style::face(bold)).as_ptr())
            };
            *f = Some((key, mk(24.0, true), mk(9.0, false)));
        }
        let x = f.as_ref().unwrap();
        (x.1, x.2)
    })
}

unsafe fn txt(dc: HDC, x: i32, y: i32, t: &str, font: HFONT, col: u32) -> i32 {
    let t = &*crate::i18n::tr(t);
    SelectObject(dc, font);
    SetTextColor(dc, cref(crate::theme::fix(col)));
    let wt: Vec<u16> = t.encode_utf16().collect();
    TextOutW(dc, x, y, wt.as_ptr(), wt.len() as i32);
    let mut sz = SIZE { cx: 0, cy: 0 };
    GetTextExtentPoint32W(dc, wt.as_ptr(), wt.len() as i32, &mut sz);
    sz.cx
}

unsafe fn rect(dc: HDC, l: i32, t: i32, r: i32, b: i32, col: u32) {
    let br = CreateSolidBrush(cref(crate::theme::fix_fill(col)));
    FillRect(dc, &RECT { left: l, top: t, right: r, bottom: b }, br);
    DeleteObject(br);
}

/// Линия графика по точкам (значения 0..max → высота h).
unsafe fn line(dc: HDC, x: i32, y: i32, w: i32, h: i32, vals: &[f64], n: usize, max: f64, col: u32, px: i32) {
    if vals.len() < 2 || max <= 0.0 {
        return;
    }
    let pen = CreatePen(PS_SOLID, px, cref(crate::theme::fix(col)));
    let old = SelectObject(dc, pen);
    for (i, v) in vals.iter().enumerate() {
        let xx = x + (i as f64 / (n.max(2) - 1) as f64 * w as f64) as i32;
        let yy = y + h - (v / max * h as f64).min(h as f64) as i32;
        if i == 0 { MoveToEx(dc, xx, yy, std::ptr::null_mut()); } else { LineTo(dc, xx, yy); }
    }
    SelectObject(dc, old);
    DeleteObject(pen);
}

/// Что значат цифры — короткими строками.
fn verdicts(t: &SpeedTest) -> Vec<(String, u32)> {
    let mut v = Vec::new();
    if let (Some(p), Some(j)) = (t.ping, t.jitter) {
        let (s, c) = if p < 40.0 && j < 8.0 { ("отлично", ui::GOOD) }
            else if p < 80.0 && j < 20.0 { ("нормально", ui::FG) } else { ("возможны лаги", ui::BAD) };
        v.push((format!("Игры: {s} (пинг {p:.0} мс, разброс {j:.0} мс)"), c));
    }
    if let (Some(p), Some(l)) = (t.ping, t.loaded) {
        let d = (l - p).max(0.0);
        let (s, c) = if d < 30.0 { ("пинг почти не растёт, когда что-то качается", ui::GOOD) }
            else if d < 100.0 { ("во время загрузок пинг заметно растёт", ui::FG) }
            else { ("когда что-то качается — в играх будет лагать", ui::BAD) };
        v.push((format!("Под нагрузкой +{d:.0} мс: {s}"), c));
    }
    if let Some(d) = t.down {
        let s = if d >= 25.0 { "4K без задержек" } else if d >= 8.0 { "1080p" } else if d >= 3.0 { "720p" } else { "только низкое качество" };
        v.push((format!("Видео (YouTube, Twitch): {s}"), ui::FG));
    }
    if let Some(u) = t.up {
        let s = if u >= 8.0 { "1080p 60 к/с" } else if u >= 4.5 { "720p 60 к/с или 1080p 30 к/с" }
            else if u >= 2.0 { "720p 30 к/с" } else { "слабо — будет тормозить" };
        v.push((format!("Стрим и демонстрация экрана: {s}"), ui::FG));
    }
    v
}

/// Начать замер (если не идёт).
pub fn start() {
    with_app(|a| a.start_speedtest());
}

/// Страница / окно «Тест скорости». Возвращает true, пока идёт замер (нужна частая перерисовка).
pub fn page(u: &mut ui::Ui) -> bool {
    let Some((t, bits)) = with_app(|a| (a.speed.lock().unwrap().clone(), a.cfg.b("bits"))) else {
        u.skip();
        return false;
    };
    let hist = net::history();
    let sc = ui::scale();
    let s = |v: f64| (v * sc).round() as i32;

    u.row(|u| {
        let label = if t.running { "Идёт замер…" } else if t.phase.is_empty() { "Начать тест" } else { "Повторить" };
        if u.button(label, !t.running) && !t.running {
            start();
        }
        let info = if !t.err.is_empty() {
            t.err.clone()
        } else if !t.colo.is_empty() {
            format!("Сервер Cloudflare: {}", city(&t.colo))
        } else {
            "Через серверы Cloudflare, около 20 секунд".into()
        };
        u.text(&info, if t.err.is_empty() { ui::DIM } else { ui::BAD });
    });
    u.gap(8.0);
    if t.running {
        u.progress(t.frac);
        u.gap(8.0);
    }

    // плитки: загрузка, отдача, пинг + график
    let (x, y) = u.pos();
    let wd = u.form_w() - x - u.pad();
    let th = s(92.0);
    let gh = s(90.0);
    let (big, small) = fonts(sc);
    let prev = hist.iter().rev().skip(if t.running || t.phase != "Готово" { 0 } else { 1 }).take(10)
        .map(|r| r.down).collect::<Vec<_>>();
    let typical = {
        let mut p = prev.clone();
        p.sort_by(|a, b| a.partial_cmp(b).unwrap());
        p.get(p.len() / 2).copied()
    };
    u.canvas::<()>(|dc| unsafe {
        SetBkMode(dc, TRANSPARENT as i32);
        let gap = s(10.0);
        let tw = (wd - 2 * gap) / 3;
        let tiles: [(&str, String, &str, u32); 3] = [
            ("↓ Загрузка", t.down.map_or("—".into(), |v| speed_s(v, bits).0), speed_s(0.0, bits).1, 0x4fc3f7),
            ("↑ Отдача", t.up.map_or("—".into(), |v| speed_s(v, bits).0), speed_s(0.0, bits).1, 0xba68c8),
            ("Пинг", t.ping.map_or("—".into(), |v| format!("{v:.0}")), "мс", 0x81c784),
        ];
        for (i, (name, val, unit, col)) in tiles.iter().enumerate() {
            let tx = x + i as i32 * (tw + gap);
            rect(dc, tx, y, tx + tw, y + th, ui::card());
            rect(dc, tx, y, tx + s(4.0), y + th, *col);
            txt(dc, tx + s(16.0), y + s(10.0), name, small, ui::DIM);
            let vw = txt(dc, tx + s(16.0), y + s(30.0), val, big, ui::FG);
            txt(dc, tx + s(22.0) + vw, y + s(50.0), unit, small, ui::DIM);
            let sub = match i {
                0 => typical.filter(|_| t.down.is_some() && !t.running).map(|ty| {
                    let d = (t.down.unwrap() / ty.max(0.01) - 1.0) * 100.0;
                    if d.abs() < 10.0 { "как обычно".to_string() }
                    else if d > 0.0 { format!("на {d:.0}% быстрее обычного") } else { format!("на {:.0}% медленнее обычного", -d) }
                }).unwrap_or_default(),
                2 => match (t.jitter, t.loaded) {
                    (Some(j), Some(l)) => format!("разброс {j:.0} · под нагрузкой {l:.0} мс"),
                    (Some(j), None) => format!("разброс {j:.0} мс"),
                    _ => String::new(),
                },
                _ => String::new(),
            };
            txt(dc, tx + s(16.0), y + th - s(24.0), &sub, small, ui::DIM);
        }
        // график по ходу замера
        let gy = y + th + gap;
        rect(dc, x, gy, x + wd, gy + gh, ui::card());
        let n = t.live_down.len().max(t.live_up.len()).max(30);
        let max = t.live_down.iter().chain(t.live_up.iter()).cloned().fold(1.0, f64::max) * 1.1;
        if t.live_down.is_empty() {
            txt(dc, x + s(14.0), gy + gh / 2 - s(8.0), "Здесь будет график скорости по ходу замера", small, ui::DIM);
        } else {
            let (ix, iy, iw, ih) = (x + s(10.0), gy + s(10.0), wd - s(20.0), gh - s(20.0));
            line(dc, ix, iy, iw, ih, &t.live_down, n, max, 0x4fc3f7, s(2.0));
            line(dc, ix, iy, iw, ih, &t.live_up, n, max, 0xba68c8, s(2.0));
            let (mv, mu) = speed_s(max / 1.1, bits);
            txt(dc, x + s(12.0), gy + s(6.0), &format!("макс. {mv} {mu}"), small, ui::DIM);
        }
        Vec::new()
    });
    u.add_y(th + s(10.0) + gh);
    u.gap(12.0);

    let v = verdicts(&t);
    if !v.is_empty() && !t.running {
        u.section("Что это значит");
        for (line, col) in v {
            u.text(&line, col);
            u.gap(2.0);
        }
        u.gap(10.0);
    }

    u.section("История замеров");
    if hist.is_empty() {
        u.text("Пока пусто — результаты каждого теста сохраняются здесь.", ui::DIM);
    } else {
        // маленький график загрузки по последним замерам
        let last: Vec<&SpeedRecord> = hist.iter().rev().take(30).collect::<Vec<_>>().into_iter().rev().collect();
        if last.len() >= 2 {
            let (x, y) = u.pos();
            let h = s(46.0);
            let wd = u.form_w() - x - u.pad();
            let downs: Vec<f64> = last.iter().map(|r| r.down).collect();
            let ups: Vec<f64> = last.iter().map(|r| r.up).collect();
            let max = downs.iter().chain(ups.iter()).cloned().fold(1.0, f64::max) * 1.1;
            u.canvas::<()>(|dc| unsafe {
                rect(dc, x, y, x + wd, y + h, ui::card());
                line(dc, x + s(8.0), y + s(6.0), wd - s(16.0), h - s(12.0), &downs, downs.len(), max, 0x4fc3f7, s(2.0));
                line(dc, x + s(8.0), y + s(6.0), wd - s(16.0), h - s(12.0), &ups, ups.len(), max, 0xba68c8, s(1.0));
                Vec::new()
            });
            u.add_y(h);
            u.gap(8.0);
        }
        for r in hist.iter().rev().take(12) {
            let when = r.when.get(5..16).unwrap_or(&r.when).replace('-', ".");
            let (d, du) = speed_s(r.down, bits);
            let (up, _) = speed_s(r.up, bits);
            let colo = if r.colo.is_empty() { String::new() } else { format!("  ·  {}", r.colo) };
            let lp = r.loaded.map_or(String::new(), |l| format!(" ({l:.0})"));
            u.list_row(&when, &format!("↓ {d}  ↑ {up} {du}  ·  пинг {:.0}{lp} мс{colo}", r.ping), ui::FG, false);
        }
        u.gap(8.0);
        if u.link("Очистить историю") {
            net::history_clear();
        }
    }
    t.running
}

/// Отдельное окно (старый интерфейс) или страница главного окна.
pub fn open_window() {
    if !crate::style::is_old() {
        crate::mainwin::open(crate::mainwin::P_SPEED);
        return;
    }
    ui::open("Тест скорости", 620.0, 1000, Box::new(move |u| {
        let running = page(u);
        u.set_tick(if running { 150 } else { 1000 });
        true
    }));
}
