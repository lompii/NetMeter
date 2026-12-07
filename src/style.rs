#![allow(dead_code)]
//! Интерфейс окон NetMeter: «старый» (как было) и пять новых — Графит, Неон, Светлый, HUD, Терминал.
//! Стиль задаёт цвета окон и меню, шрифт, акцентный цвет, вид заголовков разделов и главных кнопок.
//! Виджет на панели задач и его темы от стиля не зависят.

use std::sync::atomic::{AtomicUsize, Ordering};

use crate::theme::Theme;

pub struct Style {
    pub key: &'static str,
    pub label: &'static str,
    /// цвета окон и меню (None — как в выбранной теме оформления)
    pub theme: Option<Theme>,
    pub font: &'static str,
    pub font_b: &'static str,
    pub bold_w: i32,
    /// цвет заголовков разделов, вкладок и ссылок
    pub accent: u32,
    /// фон главной кнопки (текст на ней белый)
    pub primary: u32,
    /// заголовок раздела: 0 — как есть, 1 — ПРОПИСНЫМИ, 2 — «┤ рамкой ├»
    pub title: u8,
}

const fn t(key: &'static str, label: &'static str, bg: u32, card: u32, line: u32, title: u32, btn: u32,
           m_bg: u32, m_fg: u32, m_hover: u32, m_line: u32, m_acc: u32) -> Theme {
    Theme { key, label, bg, card, line, title, btn, sym: "", sym_col: title, up: 0xffb74d, icon: 106,
            m_bg, m_fg, m_hover, m_line, m_acc }
}

pub static STYLES: [Style; 6] = [
    Style { key: "", label: "Старый", theme: None, font: "Segoe UI", font_b: "Segoe UI Semibold", bold_w: 600,
            accent: 0x4fc3f7, primary: 0x2e7d32, title: 0 },
    Style { key: "graphite", label: "Графит",
            theme: Some(t("graphite", "Графит", 0x0f1115, 0x1b1f25, 0x262a31, 0x5fb4ff, 0x272c34,
                          0x15181d, 0xe8eaed, 0x1f3a55, 0x262a31, 0x5fb4ff)),
            font: "Segoe UI", font_b: "Segoe UI Semibold", bold_w: 600, accent: 0x5fb4ff, primary: 0x2f6fb0, title: 0 },
    Style { key: "neon", label: "Неон",
            theme: Some(t("neon", "Неон", 0x07070d, 0x100e20, 0x2a2350, 0xff2bd6, 0x1a1633,
                          0x0b0a16, 0xe9e6ff, 0x3a1440, 0x2a2350, 0x00e5ff)),
            font: "Bahnschrift", font_b: "Bahnschrift SemiBold", bold_w: 600, accent: 0x00e5ff, primary: 0x8a1f7a, title: 1 },
    Style { key: "fluent", label: "Светлый",
            theme: Some(t("fluent", "Светлый", 0xf3f5f8, 0xffffff, 0xe1e5eb, 0x0b5cad, 0xe4e8ee,
                          0xfafafa, 0x1b1b1f, 0xd6e6f7, 0xe0e0e0, 0x0b5cad)),
            font: "Segoe UI", font_b: "Segoe UI Semibold", bold_w: 600, accent: 0x0b5cad, primary: 0x0b5cad, title: 0 },
    Style { key: "hud", label: "HUD",
            theme: Some(t("hud", "HUD", 0x111316, 0x1c2026, 0x2b3038, 0xff8a1f, 0x262b33,
                          0x16191d, 0xeceff3, 0x4a2e12, 0x2b3038, 0xff8a1f)),
            font: "Bahnschrift", font_b: "Bahnschrift SemiBold", bold_w: 700, accent: 0xff8a1f, primary: 0xc2410c, title: 1 },
    Style { key: "terminal", label: "Терминал",
            theme: Some(t("terminal", "Терминал", 0x07080c, 0x0d0f17, 0x2a2f45, 0x7aa2f7, 0x1a1e2e,
                          0x0d0f17, 0xc8d3f5, 0x1f2540, 0x2a2f45, 0x7aa2f7)),
            font: "Consolas", font_b: "Consolas", bold_w: 700, accent: 0x7aa2f7, primary: 0x3b4a9a, title: 2 },
];

static CUR: AtomicUsize = AtomicUsize::new(0);

pub fn set(key: &str) {
    CUR.store(STYLES.iter().position(|s| s.key == key).unwrap_or(0), Ordering::Relaxed);
}

pub fn get() -> &'static Style {
    &STYLES[CUR.load(Ordering::Relaxed)]
}

pub fn is_old() -> bool {
    CUR.load(Ordering::Relaxed) == 0
}

pub fn face(bold: bool) -> &'static str {
    if bold { get().font_b } else { get().font }
}

pub fn weight(bold: bool) -> i32 {
    if bold { get().bold_w } else { 400 }
}

pub fn accent() -> u32 {
    get().accent
}

pub fn primary() -> u32 {
    get().primary
}

/// Заголовок раздела в духе стиля (уже переведённый текст).
pub fn title(s: &str) -> String {
    match get().title {
        1 => s.to_uppercase(),
        2 => format!("┤ {} ├", s.to_lowercase()),
        _ => s.to_string(),
    }
}
