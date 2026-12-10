//! Окно «Настройки»: всё в одном месте, по вкладкам, простыми переключателями.

use serde_json::{json, Value};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::ping::{region_name, STAT_REGIONS};
use crate::theme::{self, THEMES};
use crate::ui;
use crate::util::*;
use crate::{game, overlay, with_app};

/// Снимок настроек на один кадр окна.
pub(crate) struct Snap {
    widget_ping: bool,
    widget_zapret: bool,
    ov_start: bool,
    zapret: (bool, bool),
    zapret_path: String,
    zapret_mode: usize,
    zapret_hide: bool,
    month: bool,
    bits: bool,
    hide_fs: bool,
    target: String,
    target_label: String,
    customs: Vec<(String, String)>,
    pops_ok: Vec<&'static str>,
    auto: bool,
    auto_note: String,
    ov: bool,
    ov_mode: usize,
    ov_pos: String,
    ov_scale: f64,
    ov_keys: String,
    ov_rtss: bool,
    theme: &'static str,
    shortcut: bool,
    autostart: bool,
    admin_cfg: bool,
    limit: f64,
    multi: bool,
    english: bool,
    upd_on: bool,
    custom_bg: u32,
    custom_acc: u32,
    skin: String,
    ov_low: bool,
    ov_gpu: bool,
    ov_cpu: bool,
    ov_mem: bool,
    ov_graph: String,
    ov_style: String,
    ov_opacity: f64,
    lan_watch: bool,
    ui_style: String,
}

pub(crate) fn snap() -> Option<Snap> {
    with_app(|a| {
        let p = a.ping.lock().unwrap();
        let target = p.target.clone();
        let pops_ok = STAT_REGIONS.iter().copied()
            .filter(|c| !p.pops.is_object() || p.pops.get(*c).is_some()).collect();
        drop(p);
        let customs = a.cfg.custom_targets();
        let target_label = a.auto_label().map(|l| format!("авто · {l}"))
            .or_else(|| region_name(&target).map(|n| format!("CS2 · {n}")))
            .or_else(|| customs.iter().find(|(_, ad)| *ad == target).map(|(n, ad)| format!("{n} ({ad})")))
            .unwrap_or_else(|| target.clone());
        Snap {
            widget_ping: a.cfg.b("widget_ping"),
            widget_zapret: a.cfg.b("widget_zapret"),
            ov_start: a.cfg.b("ov_show_on_start"),
            zapret: a.zapret,
            zapret_path: a.cfg.s("zapret_desk").to_string(),
            zapret_mode: a.cfg.f("zapret_mode").unwrap_or(0.0) as usize,
            zapret_hide: a.cfg.b("zapret_hide_off"),
            month: a.cfg.s("sum_mode") == "month",
            bits: a.cfg.b("bits"),
            hide_fs: a.cfg.b("hide_fullscreen"),
            target: a.cfg.s("target"),
            target_label,
            customs,
            pops_ok,
            auto: a.auto_on(),
            auto_note: a.auto.note.clone(),
            ov: a.cfg.b("overlay"),
            ov_mode: a.ov_mode(),
            ov_pos: { let p = a.cfg.s("ov_pos"); if p.is_empty() { "tl".into() } else { p } },
            ov_scale: a.cfg.f("ov_scale").unwrap_or(1.0),
            ov_keys: overlay::keys_name(&a.ov_keys()),
            ov_rtss: a.cfg.b("overlay_rtss"),
            theme: a.theme.key,
            shortcut: a.cfg.v.get("desktop_shortcut").and_then(|v| v.as_bool()).unwrap_or(true),
            autostart: autostart_get(),
            admin_cfg: a.cfg.b("admin"),
            limit: a.cfg.f("month_limit_gb").unwrap_or(0.0),
            multi: a.cfg.v.get("multi_monitor").and_then(|v| v.as_bool()).unwrap_or(true),
            english: crate::i18n::english(),
            upd_on: a.updates_on(),
            custom_bg: a.cfg.f("custom_bg").map_or(0x1e2230, |v| v as u32),
            custom_acc: a.cfg.f("custom_acc").map_or(0x7c4dff, |v| v as u32),
            skin: a.cfg.s("skin"),
            ov_low: a.cfg.b("ov_low"),
            ov_gpu: a.cfg.b("ov_gpu"),
            ov_cpu: a.cfg.b("ov_cpu"),
            ov_mem: a.cfg.b("ov_mem"),
            ov_graph: a.cfg.s("ov_graph"),
            ov_style: a.cfg.s("ov_style"),
            ov_opacity: a.cfg.f("ov_opacity").unwrap_or(1.0),
            lan_watch: a.cfg.b("lan_watch"),
            ui_style: crate::style::get().key.to_string(),
        }
    })
}

fn set(key: &str, v: Value) {
    with_app(|a| {
        a.cfg.set(key, v);
        a.render();
    });
}

fn ask_admin(hwnd: windows_sys::Win32::Foundation::HWND, why: &str) {
    if is_admin() {
        return;
    }
    let r = ui::msg(hwnd, &format!("{why}\n\nПерезапустить NetMeter от имени администратора сейчас?"),
                    MB_YESNO | MB_ICONQUESTION);
    if r == IDYES {
        set("admin", json!(true));
        if relaunch_as_admin() {
            if let Some(h) = with_app(|a| a.hwnd) {
                unsafe { PostMessageW(h, WM_CLOSE, 0, 0) };
            }
        }
    }
}

pub(crate) const TABS: [&str; 6] = ["Виджет", "Пинг", "Оверлей", "Оформление", "Инструменты", "Система"];
const POS: [(&str, &str); 5] = [("tl", "↖ Слева сверху"), ("tc", "↑ Сверху"), ("tr", "↗ Справа сверху"),
                                ("bl", "↙ Слева снизу"), ("br", "↘ Справа снизу")];
const SKINS: [(&str, &str); 5] = [("", "Обычный"), ("neon", "Неон"), ("minimal", "Минимализм"), ("rgb", "RGB"), ("big", "Крупный")];
const GRAPHS: [(&str, &str); 3] = [("", "Нет"), ("fps", "FPS"), ("ping", "Пинг")];
const STYLES: [(&str, &str); 3] = [("", "Обводка"), ("panel", "Плашка"), ("shadow", "Тень")];
const OPACITY: [f64; 4] = [1.0, 0.8, 0.6, 0.4];

fn widget_restyle() {
    with_app(|a| {
        a.make_fonts();
        a.place();
    });
}

const SCALES: [f64; 6] = [0.75, 1.0, 1.25, 1.5, 1.75, 2.0];
const LIMITS: [f64; 6] = [0.0, 50.0, 100.0, 200.0, 500.0, 1000.0];

pub fn open(tab: usize) {
    let mut tab = tab.min(TABS.len() - 1);
    let mut reopen = false;
    ui::open("NetMeter — настройки", 580.0, 1000, Box::new(move |u| {
        let Some(s) = snap() else { u.skip(); return true };
        if let Some(t) = u.tabs(&TABS, tab) {
            tab = t;
        }
        let mut keep = true;
        tab_body(u, tab, &s, &mut reopen);
        u.gap(18.0);
        u.row(|u| {
            if u.button("Готово", true) {
                keep = false;
            }
        });
        if reopen {
            // шрифты окна — от интерфейса: открываем настройки заново уже в новом виде
            with_app(|a| a.post_form(crate::ID_SETTINGS_LOOK));
            return false;
        }
        keep
    }));
}

/// Одна вкладка настроек (и страница главного окна в новых интерфейсах).
pub(crate) fn tab_body(u: &mut ui::Ui, tab: usize, s: &Snap, reopen: &mut bool) {
        match tab {
            // ---------------- Виджет ----------------
            0 => {
                u.section("Что показывать на панели задач");
                u.text("Скорость загрузки ↓ и отдачи ↑ видна всегда.", ui::DIM);
                u.gap(6.0);
                let mut v = s.widget_ping;
                if u.check("Пинг (●) — до сервера, выбранного во вкладке «Пинг»", &mut v) {
                    set("widget_ping", json!(v));
                }
                let mut v = s.widget_zapret;
                if u.check("Zapret — работает ли обход блокировок (отдельно справа)", &mut v) {
                    set("widget_zapret", json!(v));
                    widget_restyle();
                }
                u.gap(8.0);
                u.text("Трафик Σ:", ui::FG);
                u.gap(4.0);
                if let Some(i) = u.choice(&["за сегодня", "за месяц"], Some(s.month as usize)) {
                    set("sum_mode", json!(if i == 1 { "month" } else { "day" }));
                }
                u.gap(10.0);
                u.text("Скорость показывать в:", ui::FG);
                u.gap(4.0);
                if let Some(i) = u.choice(&["МБ/с (мегабайты)", "Мбит/с (как у провайдера)"], Some(s.bits as usize)) {
                    set("bits", json!(i == 1));
                }
                u.gap(10.0);
                let mut v = s.hide_fs;
                if u.check("Прятать виджет, когда игра на весь экран", &mut v) {
                    set("hide_fullscreen", json!(v));
                }
                u.text("Стиль виджета:", ui::FG);
                u.gap(4.0);
                let labels: Vec<&str> = SKINS.iter().map(|x| x.1).collect();
                if let Some(i) = u.choice(&labels, SKINS.iter().position(|x| x.0 == s.skin)) {
                    with_app(|a| a.cfg.set("skin", json!(SKINS[i].0)));
                    widget_restyle();
                }
                u.gap(4.0);
                let (mut fnt, mut col, mut rst) = (false, false, false);
                u.row(|u| {
                    fnt = u.button("Шрифт…", false);
                    col = u.button("Цвет цифр…", false);
                    rst = u.button("Сбросить шрифт и цвет", false);
                });
                if fnt {
                    let cur = with_app(|a| a.cfg.s("widget_font")).unwrap_or_default();
                    if let Some(f) = crate::transfer::pick_font(u.hwnd, &cur) {
                        with_app(|a| a.cfg.set("widget_font", json!(f)));
                        widget_restyle();
                    }
                }
                if col {
                    let cur = with_app(|a| a.cfg.f("widget_color").map(|c| c as u32)).flatten().unwrap_or(0xffffff);
                    if let Some(c) = crate::transfer::pick_color(u.hwnd, cur) {
                        set("widget_color", json!(c));
                    }
                }
                if rst {
                    with_app(|a| {
                        a.cfg.v.remove("widget_font");
                        a.cfg.v.remove("widget_color");
                        a.cfg.save();
                    });
                    widget_restyle();
                }
                u.gap(10.0);
                let mut v = s.multi;
                if u.check("Виджет на всех мониторах с панелью задач", &mut v) {
                    with_app(|a| {
                        a.cfg.set("multi_monitor", json!(v));
                        a.sync_mirrors();
                    });
                }
                u.gap(8.0);
                u.text("Виджет можно двигать мышкой вдоль панели задач.", ui::DIM);
                u.gap(6.0);
                if u.button("Вернуть виджет на место", false) {
                    with_app(|a| {
                        a.cfg.set("offset_right", Value::Null);
                        a.place();
                    });
                }
            }
            // ---------------- Пинг ----------------
            1 => {
                u.section("Пинг до");
                u.text(&format!("Сейчас: {}", s.target_label), ui::FG);
                u.gap(8.0);
                let mut v = s.auto;
                if u.check("Автоматически — до сервера игры, когда начинается катка", &mut v) {
                    set("auto_game_ping", json!(v));
                    if v {
                        ask_admin(u.hwnd, "Чтобы находить сервер игры, нужны права администратора \
                                          (Windows иначе не даёт смотреть сетевой трафик игры).");
                    } else {
                        with_app(|a| a.auto_restore(""));
                    }
                }
                if s.auto && !s.auto_note.is_empty() {
                    u.text(&s.auto_note, ui::DIM);
                }
                u.gap(10.0);
                u.text("Серверы CS2 (когда не в игре):", ui::FG);
                u.gap(4.0);
                let names: Vec<String> = s.pops_ok.iter().map(|c| region_name(c).unwrap_or(c).to_string()).collect();
                let refs: Vec<&str> = names.iter().map(|x| x.as_str()).collect();
                let sel = s.pops_ok.iter().position(|c| *c == s.target);
                if let Some(i) = u.choice(&refs, sel) {
                    let code = s.pops_ok[i];
                    with_app(|a| a.set_target(code));
                }
                if !s.customs.is_empty() {
                    u.gap(10.0);
                    u.text("Свои адреса:", ui::FG);
                    u.gap(4.0);
                    let names: Vec<&str> = s.customs.iter().map(|(n, _)| n.as_str()).collect();
                    let sel = s.customs.iter().position(|(_, a)| *a == s.target);
                    if let Some(i) = u.choice(&names, sel) {
                        let addr = s.customs[i].1.clone();
                        with_app(|a| a.set_target(&addr));
                    }
                }
                u.gap(10.0);
                u.text("Другое:", ui::FG);
                u.gap(4.0);
                let other = [("8.8.8.8", "Google DNS 8.8.8.8"), ("1.1.1.1", "Cloudflare 1.1.1.1")];
                let ol: Vec<&str> = other.iter().map(|x| x.1).collect();
                if let Some(i) = u.choice(&ol, other.iter().position(|x| x.0 == s.target)) {
                    let t = other[i].0;
                    with_app(|a| a.set_target(t));
                }
                u.gap(12.0);
                u.row(|u| {
                    if u.button("Найти сервер GTA 5 RP…", false) {
                        game::open_find_game();
                    }
                    if u.button("Свой адрес…", false) {
                        game::open_custom_address();
                    }
                    if u.button("Подогнать под CS2…", false) {
                        game::open_calibrate();
                    }
                });
            }
            // ---------------- Оверлей ----------------
            2 => {
                u.section("FPS и пинг поверх игр");
                let mut v = s.ov;
                if u.check("Показывать оверлей в играх", &mut v) {
                    with_app(|a| {
                        a.cfg.set("overlay", json!(v));
                        a.overlay_settings_changed(!v);
                    });
                }
                let mut v = s.ov_start;
                if u.check("Показывать сразу при запуске NetMeter (иначе — по сочетанию клавиш)", &mut v) {
                    set("ov_show_on_start", json!(v));
                }
                u.text(&format!("{} {}", crate::i18n::tr("Показать / скрыть оверлей:"), s.ov_keys), ui::DIM);
                u.gap(6.0);
                u.text("Что показывать:", ui::FG);
                u.gap(4.0);
                if let Some(i) = u.choice(&["Только FPS", "Только пинг", "FPS и пинг"], Some(s.ov_mode)) {
                    with_app(|a| a.set_ov_mode(i));
                    if i != 1 {
                        ask_admin(u.hwnd, "Счётчику FPS нужны права администратора.");
                    }
                }
                u.text("Для FPS нужен запуск от имени администратора.", ui::DIM);
                u.gap(6.0);
                for (key, label, cur) in [("ov_low", "1% low — насколько сильны просадки FPS", s.ov_low),
                                          ("ov_gpu", "Видеокарта: загрузка и температура", s.ov_gpu),
                                          ("ov_cpu", "Процессор: загрузка и температура", s.ov_cpu),
                                          ("ov_mem", "Видеопамять и оперативная память", s.ov_mem)] {
                    let mut v = cur;
                    if u.check(label, &mut v) {
                        set(key, json!(v));
                    }
                }
                if s.ov_cpu {
                    u.text("Температуру процессора Windows не отдаёт — её покажет, если запущен HWiNFO (с «Shared Memory Support») или LibreHardwareMonitor (с «Remote Web Server»).", ui::DIM);
                }
                u.gap(8.0);
                u.text("График в оверлее:", ui::FG);
                u.gap(4.0);
                let gl: Vec<&str> = GRAPHS.iter().map(|x| x.1).collect();
                if let Some(i) = u.choice(&gl, GRAPHS.iter().position(|x| x.0 == s.ov_graph)) {
                    set("ov_graph", json!(GRAPHS[i].0));
                }
                u.gap(8.0);
                u.text("Стиль оверлея:", ui::FG);
                u.gap(4.0);
                let sl: Vec<&str> = STYLES.iter().map(|x| x.1).collect();
                if let Some(i) = u.choice(&sl, STYLES.iter().position(|x| x.0 == s.ov_style)) {
                    set("ov_style", json!(STYLES[i].0));
                }
                u.gap(8.0);
                u.text("Прозрачность:", ui::FG);
                u.gap(4.0);
                let ol: Vec<String> = OPACITY.iter().map(|v| format!("{:.0}%", v * 100.0)).collect();
                let or: Vec<&str> = ol.iter().map(|x| x.as_str()).collect();
                if let Some(i) = u.choice(&or, OPACITY.iter().position(|v| (v - s.ov_opacity).abs() < 0.01)) {
                    set("ov_opacity", json!(OPACITY[i]));
                }
                u.gap(8.0);
                u.text(&format!("Показать / скрыть в игре: {}", s.ov_keys), ui::FG);
                u.gap(4.0);
                if u.button("Изменить сочетание…", false) {
                    with_app(|a| a.record_hotkey());
                }
                u.gap(10.0);
                u.text("Где на экране:", ui::FG);
                u.gap(4.0);
                let labels: Vec<&str> = POS.iter().map(|p| p.1).collect();
                if let Some(i) = u.choice(&labels, POS.iter().position(|p| p.0 == s.ov_pos)) {
                    with_app(|a| {
                        a.cfg.set("ov_pos", json!(POS[i].0));
                        a.overlay_update();
                    });
                }
                u.gap(4.0);
                if u.button(if s.ov_pos == "custom" { "Своё место ✓ — перетащить ещё раз" } else { "Перетащить мышкой…" }, false) {
                    with_app(|a| a.ov_move_mode());
                }
                u.gap(10.0);
                u.text("Размер:", ui::FG);
                u.gap(4.0);
                let sl: Vec<String> = SCALES.iter().map(|v| format!("{:.0}%", v * 100.0)).collect();
                let sr: Vec<&str> = sl.iter().map(|x| x.as_str()).collect();
                if let Some(i) = u.choice(&sr, SCALES.iter().position(|v| (v - s.ov_scale).abs() < 0.01)) {
                    with_app(|a| {
                        a.cfg.set("ov_scale", json!(SCALES[i]));
                        a.overlay_update();
                    });
                }
                u.gap(10.0);
                let mut r = s.ov_rtss;
                if u.check("Через RTSS — для игр в «эксклюзивном» полноэкранном режиме", &mut r) {
                    with_app(|a| {
                        a.cfg.set("overlay_rtss", json!(r));
                        a.overlay_settings_changed(true);
                    });
                }
            }
            // ---------------- Оформление ----------------
            3 => {
                u.section("Интерфейс");
                u.text("Как выглядят окна NetMeter: статистика, настройки, меню.", ui::DIM);
                u.gap(4.0);
                let sl: Vec<&str> = crate::style::STYLES.iter().map(|x| x.label).collect();
                if let Some(i) = u.choice(&sl, crate::style::STYLES.iter().position(|x| x.key == s.ui_style)) {
                    with_app(|a| a.set_style(crate::style::STYLES[i].key));
                    *reopen = true;
                }
                if !s.ui_style.is_empty() {
                    u.gap(4.0);
                    if u.button("Вернуть старый интерфейс", false) {
                        with_app(|a| a.set_style(""));
                        *reopen = true;
                    }
                }
                u.gap(12.0);
                u.section("Тема");
                if !s.ui_style.is_empty() {
                    u.text("Сезонные темы добавляют праздничную шапку, «Светлая» и «Своя» меняют цвета окон.", ui::DIM);
                    u.gap(4.0);
                }
                let mut labels: Vec<&str> = THEMES.iter().map(|t| t.label).collect();
                labels.push("Своя");
                let sel = if s.theme == "custom" { Some(THEMES.len()) } else { THEMES.iter().position(|t| t.key == s.theme) };
                if let Some(i) = u.choice(&labels, sel) {
                    with_app(|a| a.set_theme(if i < THEMES.len() { THEMES[i].key } else { "custom" }));
                }
                u.gap(6.0);
                if u.button("Выбрать по текущей дате", false) {
                    with_app(|a| a.set_theme(theme::by_date(today())));
                }
                if s.theme == "custom" {
                    u.gap(10.0);
                    u.text("Свои цвета", ui::FG);
                    u.text("Цвет фона и акцента для своей темы. Светлый фон — тёмный текст, и наоборот.", ui::DIM);
                    u.gap(4.0);
                    let (mut bg_click, mut acc_click) = (false, false);
                    u.row(|u| {
                        bg_click = u.button("Фон…", false);
                        acc_click = u.button("Акцент…", false);
                    });
                    let pick = if bg_click { Some(("custom_bg", s.custom_bg)) } else if acc_click { Some(("custom_acc", s.custom_acc)) } else { None };
                    if let Some((key, cur)) = pick {
                        if let Some(c) = crate::transfer::pick_color(u.hwnd, cur) {
                            with_app(|a| {
                                a.cfg.set(key, json!(c));
                                let (bg, acc) = (a.cfg.f("custom_bg").map_or(0x1e2230, |v| v as u32),
                                                 a.cfg.f("custom_acc").map_or(0x7c4dff, |v| v as u32));
                                theme::set_custom(bg, acc);
                                a.set_theme("custom");
                            });
                        }
                    }
                }
                u.gap(12.0);
                u.section("Язык");
                if let Some(i) = u.choice(&["Русский", "English"], Some(s.english as usize)) {
                    with_app(|a| a.set_language(i == 1));
                }
                u.gap(12.0);
                let mut v = s.shortcut;
                if u.check("Ярлык на рабочем столе (иконка меняется вместе с темой)", &mut v) {
                    with_app(|a| {
                        a.cfg.set("desktop_shortcut", json!(v));
                        if v {
                            a.update_shortcut(true);
                        } else if let Some(d) = desktop_dir() {
                            let _ = std::fs::remove_file(d.join("NetMeter.lnk"));
                        }
                    });
                }
            }
            // ---------------- Инструменты ----------------
            4 => {
                u.section("Инструменты");
                u.text("Раньше были в меню по правому клику.", ui::DIM);
                u.gap(6.0);
                for (id, label, hint) in [
                    (crate::ID_SPEEDTEST, "Тест скорости", "через Cloudflare, ~15 сек"),
                    (crate::ID_APPS, "Трафик по программам", "кто сколько скачал"),
                    (crate::ID_LAN, "Кто в моей сети", "устройства домашнего Wi-Fi"),
                    (crate::ID_T_DNS, "Сбросить кэш DNS", "если сайты не открываются"),
                    (crate::ID_T_IP, "Скопировать внешний IP", "сразу в буфер обмена"),
                    (crate::ID_T_NETSET, "Параметры сети Windows", "системные настройки"),
                    (crate::ID_T_NCPA, "Сетевые подключения", "адаптеры"),
                    (crate::ID_T_DATA, "Открыть папку с настройками", "%APPDATA%\\NetMeter"),
                ] {
                    if u.list_row(label, hint, ui::FG, false) {
                        with_app(|a| a.command(id, &[]));
                    }
                }
                if crate::style::is_old() {
                    // в новых интерфейсах у Zapret своя страница в меню слева
                    u.gap(12.0);
                    zapret_body(u, s);
                    u.gap(12.0);
                    replay_body(u);
                    u.gap(12.0);
                    translate_body(u);
                    u.gap(12.0);
                    boost_body(u);
                    u.gap(12.0);
                    sound_body(u);
                }
            }
            // ---------------- Система ----------------
            _ => {
                u.section("Запуск");
                let mut v = s.autostart;
                if u.check("Запускать вместе с Windows", &mut v) {
                    autostart_set(v);
                }
                let mut ad = s.admin_cfg;
                if u.check("Запускать от имени администратора", &mut ad) {
                    set("admin", json!(ad));
                    if ad {
                        ask_admin(u.hwnd, "Права администратора нужны для FPS в оверлее и автопинга до сервера игры.");
                    }
                }
                u.text("Нужно для FPS и автопинга. При автозапуске с Windows права не запрашиваются — \
                        без окна UAC при включении ПК.", ui::DIM);
                u.gap(12.0);
                u.section("Лимит трафика в месяц");
                let mut labels: Vec<String> = LIMITS.iter()
                    .map(|v| if *v == 0.0 { "Нет".into() } else if *v >= 1000.0 { "1 ТБ".into() } else { format!("{v:.0} ГБ") })
                    .collect();
                let custom = s.limit > 0.0 && !LIMITS.iter().any(|v| (v - s.limit).abs() < 0.001);
                labels.push(if custom { format!("{} ГБ…", s.limit) } else { "Своё…".into() });
                let lr: Vec<&str> = labels.iter().map(|x| x.as_str()).collect();
                let sel = if custom { Some(LIMITS.len()) } else { LIMITS.iter().position(|v| (v - s.limit).abs() < 0.001) };
                match u.choice(&lr, sel) {
                    Some(i) if i < LIMITS.len() => set("month_limit_gb", json!(LIMITS[i])),
                    Some(_) => game::open_custom_limit(),
                    None => {}
                }
                u.text("Когда трафик за месяц подходит к лимиту, Σ на виджете становится оранжевым, а потом красным.", ui::DIM);
                u.gap(12.0);
                u.section("Меню по правому клику");
                let mut fm = with_app(|a| a.cfg.b("full_menu")).unwrap_or(false);
                if u.check("Меню по правому клику, как раньше (без него правый клик открывает главное окно)", &mut fm) {
                    set("full_menu", json!(fm));
                }
                u.gap(12.0);
                u.section("Кто в моей сети");
                let mut v = s.lan_watch;
                if u.check("Следить за сетью и сообщать о новых устройствах", &mut v) {
                    set("lan_watch", json!(v));
                }
                u.row(|u| {
                    if u.button("Открыть список устройств", false) {
                        crate::lan::open_window();
                    }
                });
                u.gap(12.0);
                u.section("Обновления");
                let mut v = s.upd_on;
                if u.check("Проверять обновления на GitHub", &mut v) {
                    set("check_updates", json!(v));
                }
                u.row(|u| {
                    if u.button("Проверить сейчас", false) {
                        with_app(|a| a.update_check_now());
                    }
                });
                u.text(&format!("{} {}", crate::i18n::tr("установленная версия"), crate::update::CURRENT), ui::DIM);
                u.row(|u| {
                    if u.button("Другая версия (откат)…", false) {
                        crate::update::open_rollback();
                    }
                });
                u.gap(12.0);
                u.section("Перенос настроек");
                u.text("Настройки и статистика трафика сохраняются в один файл — его можно перенести на другой ПК.", ui::DIM);
                u.gap(4.0);
                let (mut ex, mut im) = (false, false);
                u.row(|u| {
                    ex = u.button("Сохранить настройки в файл…", false);
                    im = u.button("Загрузить настройки из файла…", false);
                });
                if ex {
                    crate::transfer::export(u.hwnd);
                }
                if im {
                    crate::transfer::import(u.hwnd);
                }
                u.gap(12.0);
                u.section("Данные");
                u.row(|u| {
                    if u.button("Открыть папку с настройками", false) {
                        shell_open(&data_dir().display().to_string());
                    }
                });
            }
        }
}

/// Zapret: если Zapret Desk есть — состояние и что показывать на виджете; если нет — описание
/// и «Скачать в один клик». Общая для страницы главного окна и вкладки «Инструменты».
pub(crate) fn zapret_body(u: &mut ui::Ui, s: &Snap) {
    use crate::extras::ZAPRET;
    let about = ["Программа для обхода блокировок и замедления Discord и YouTube (для России).",
                 "Внутри — проверенные сборки zapret: Flowseal zapret-discord-youtube и bol-van zapret.",
                 "Сама обновляется с GitHub, включается одной кнопкой и сидит в трее.",
                 "NetMeter показывает на виджете, работает ли обход."];
    let Some(path) = crate::extras::page(u, &ZAPRET, &about, &s.zapret_path) else {
        u.gap(6.0);
        if u.button("Уже есть — указать, где лежит…", false) {
            if let Some(p) = crate::zapret::pick(u.hwnd) {
                set("zapret_desk", json!(p.display().to_string()));
            }
        }
        return;
    };
    // запомнить, где нашли (быстрее в следующий раз и виджет знает)
    if s.zapret_path != path.display().to_string() && path.extension().map_or(false, |x| x.eq_ignore_ascii_case("exe")) {
        set("zapret_desk", json!(path.display().to_string()));
    }
    u.gap(12.0);
    let (on, desk) = s.zapret;
    crate::zapret::check_services(60);
    let sv = crate::zapret::svc();
    u.section("Обход блокировок");
    u.text(if on { "Обход блокировок работает (winws запущен)." } else { "Обход блокировок выключен (winws не запущен)." },
           if on { ui::GOOD } else { ui::BAD });
    u.gap(4.0);
    for (name, st) in [("Discord", sv.discord), ("YouTube", sv.youtube)] {
        let (t, c) = match st {
            None => (crate::i18n::tr("проверяю…").into_owned(), ui::DIM),
            Some(true) => (crate::i18n::tr("открывается").into_owned(), ui::GOOD),
            Some(false) => (crate::i18n::tr("не открывается").into_owned(), ui::BAD),
        };
        u.list_row(name, &t, c, false);
    }
    u.gap(6.0);
    let _ = desk;
    u.row(|u| {
        if u.button("Проверить Discord и YouTube", false) {
            crate::zapret::check_services(0);
        }
        if u.button("Указать другой…", false) {
            if let Some(p) = crate::zapret::pick(u.hwnd) {
                set("zapret_desk", json!(p.display().to_string()));
            }
        }
    });
    u.gap(12.0);
    u.section("На виджете");
    let mut v = s.widget_zapret;
    if u.check("Показывать zapret на панели задач (справа от трафика)", &mut v) {
        set("widget_zapret", json!(v));
        widget_restyle();
    }
    if s.widget_zapret {
        u.gap(4.0);
        u.text("Вид:", ui::FG);
        u.gap(4.0);
        if let Some(i) = u.choice(&["Плашка zapret + Discord и YouTube", "Только плашка Z"], Some(s.zapret_mode.min(1))) {
            set("zapret_mode", json!(i));
            widget_restyle();
        }
        u.gap(4.0);
        let mut h = s.zapret_hide;
        if u.check("Прятать, когда обход выключен", &mut h) {
            set("zapret_hide_off", json!(h));
            widget_restyle();
        }
        u.gap(2.0);
        u.text("Плашка зелёная — обход работает, жёлтая — работает, но Discord или YouTube не открывается, красная — выключен. Точки: открывается ли Discord (DS) и YouTube (YT).", ui::DIM);
    }
}

/// Страница Replay Desk (клипы как ShadowPlay).
pub(crate) fn replay_body(u: &mut ui::Ui) {
    let about = ["Держит в памяти последние секунды экрана со звуком — как ShadowPlay.",
                 "Ctrl+Alt+F8 сохраняет 30 секунд, Ctrl+Alt+F9 — минуту, в MP4.",
                 "Записывает и обычное видео любой длины: Ctrl+Alt+F10 — старт и стоп.",
                 "Кодирует видеокартой (NVIDIA, AMD, Intel), игре почти не мешает.",
                 "Клип можно залить в LomCloud и сразу получить ссылку."];
    if let Some(path) = crate::extras::page(u, &crate::extras::REPLAY, &about, "") {
        u.gap(12.0);
        crate::extras::hotkeys(u, &crate::extras::REPLAY, &path, &[
            ("hk_30", 0x77, "сохранить 30 секунд"),
            ("hk_60", 0x78, "сохранить 60 секунд"),
            ("hk_rec", 0x79, "начать / остановить запись видео"),
        ]);
        u.gap(12.0);
        u.section("На виджете");
        let mut v = with_app(|a| a.cfg.v.get("widget_rec").and_then(|v| v.as_bool()).unwrap_or(true)).unwrap_or(true);
        if u.check("Метка REC справа: красная точка — идёт запись видео, серая — работает буфер", &mut v) {
            set("widget_rec", json!(v));
            widget_restyle();
        }
    }
}

/// Страница Boost Desk (игровой режим).
pub(crate) fn boost_body(u: &mut ui::Ui) {
    let about = ["Игровой режим одной кнопкой — или сам, когда запускаешь игру.",
                 "Питание «Высокая производительность», без уведомлений и фоновой записи Xbox Game Bar.",
                 "Закрывает выбранные программы (браузер, лаунчеры, торрент) и освобождает оперативную память.",
                 "Может приостановить обновления Windows и дать игре высокий приоритет.",
                 "Закрыл игру — всё возвращается как было, программы запускаются снова."];
    if let Some(path) = crate::extras::page(u, &crate::extras::BOOST, &about, "") {
        u.gap(12.0);
        crate::extras::hotkeys(u, &crate::extras::BOOST, &path, &[("hk_toggle", 0x42, "игровой режим: вкл / выкл")]);
        u.gap(6.0);
        u.text("Что делать в игровом режиме и какие программы закрывать — в самом Boost Desk.", ui::DIM);
    }
}

/// Страница Sound Desk (громкость программ горячими клавишами).
pub(crate) fn sound_body(u: &mut ui::Ui) {
    let about = ["Громкость каждой программы — не сворачивая игру: игру тише, Discord громче.",
                 "Поверх игры появляется плашка с уровнем, как у громкости Windows.",
                 "Микрофон выкл/вкл одной клавишей, наушники ⇄ колонки — другой.",
                 "Микшер всех программ со звуком в одном окне."];
    if let Some(path) = crate::extras::page(u, &crate::extras::SOUND, &about, "") {
        u.gap(12.0);
        crate::extras::hotkeys(u, &crate::extras::SOUND, &path, &[
            ("hk_fg_up", 0x26, "активное окно (игра): громче"),
            ("hk_fg_down", 0x28, "активное окно (игра): тише"),
            ("hk_fg_mute", 0x4e, "активное окно: без звука / со звуком"),
            ("hk_2_up", 0x21, "вторая программа: громче"),
            ("hk_2_down", 0x22, "вторая программа: тише"),
            ("hk_mic", 0x4d, "микрофон: выкл / вкл"),
            ("hk_out", 0x4f, "переключить вывод (наушники ⇄ колонки)"),
        ]);
    }
}

/// Страница Translate Desk (перевод с экрана и из буфера обмена).
pub(crate) fn translate_body(u: &mut ui::Ui) {
    let about = ["Выделяешь область экрана — программа распознаёт текст и переводит.",
                 "Переводит и скопированный текст: Ctrl+Alt+Y. Перевод — плашкой прямо на экране.",
                 "Живой перевод: выбранная область (например, чат в игре) переводится сама каждые пару секунд.",
                 "Текст распознаётся на компьютере (OCR Windows), перевод — Google.",
                 "Перевод сразу копируется, последние переводы хранятся в истории."];
    if let Some(path) = crate::extras::page(u, &crate::extras::TRANSLATE, &about, "") {
        u.gap(12.0);
        crate::extras::hotkeys(u, &crate::extras::TRANSLATE, &path, &[
            ("hk_area", 0x54, "перевести область экрана"),
            ("hk_clip", 0x59, "перевести скопированное"),
            ("hk_live", 0x4c, "живой перевод области: вкл / выкл"),
        ]);
    }
}
