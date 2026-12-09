#![allow(dead_code)]
//! Стили окон Desk-программ.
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
    /// фон главной кнопки
    pub primary: u32,
    /// заголовок раздела: 0 — как есть, 1 — ПРОПИСНЫМИ, 2 — «┤ рамкой ├»
    pub title: u8,
    /// скругление карточек и кнопок (логические пиксели; 99 — «таблетка»)
    pub radius: i32,
    /// светлые окна
    pub light: bool,
    /// цвет текста на главной кнопке
    pub on_primary: u32,
}

const fn t(key: &'static str, label: &'static str, bg: u32, card: u32, line: u32, title: u32, btn: u32,
           m_bg: u32, m_fg: u32, m_hover: u32, m_line: u32, m_acc: u32) -> Theme {
    Theme { key, label, bg, card, line, title, btn, sym: "", sym_col: title, up: 0xffb74d, icon: 106,
            m_bg, m_fg, m_hover, m_line, m_acc }
}

/// Стили Desk-программ: Полночь, Фарфор, Синтвейв, Карбон (как на макетах).
pub static STYLES: [Style; 4] = [
    Style { key: "midnight", label: "Полночь",
            theme: Some(t("midnight", "Полночь", 0x0f1629, 0x151e36, 0x243154, 0x5eead4, 0x1a2542,
                          0x0f1629, 0xe8ecf7, 0x1f3b4a, 0x243154, 0x5eead4)),
            font: "Segoe UI", font_b: "Segoe UI Semibold", bold_w: 600, accent: 0x5eead4, primary: 0x5eead4,
            title: 0, radius: 12, light: false, on_primary: 0x062a26 },
    Style { key: "porcelain", label: "Фарфор",
            theme: Some(t("porcelain", "Фарфор", 0xfaf8f4, 0xffffff, 0xe3ddd2, 0xe0573f, 0xf3efe8,
                          0xfaf8f4, 0x1c1a17, 0xf6dcd5, 0xe3ddd2, 0xe0573f)),
            font: "Segoe UI", font_b: "Segoe UI Semibold", bold_w: 600, accent: 0xc2412d, primary: 0xe0573f,
            title: 0, radius: 99, light: true, on_primary: 0xfffffe },
    Style { key: "synth", label: "Синтвейв",
            theme: Some(t("synth", "Синтвейв", 0x1a0b2e, 0x241040, 0x4a2475, 0xff3ea5, 0x2d1450,
                          0x1a0b2e, 0xf6e9ff, 0x4a1450, 0x4a2475, 0x22d3ee)),
            font: "Bahnschrift", font_b: "Bahnschrift SemiBold", bold_w: 600, accent: 0x22d3ee, primary: 0xff3ea5,
            title: 1, radius: 4, light: false, on_primary: 0x1a0b2e },
    Style { key: "carbon", label: "Карбон",
            theme: Some(t("carbon", "Карбон", 0x111113, 0x18181b, 0x2c2c31, 0xef3b2d, 0x1f1f23,
                          0x111113, 0xf4f4f5, 0x3a1512, 0x2c2c31, 0xef3b2d)),
            font: "Bahnschrift SemiCondensed", font_b: "Bahnschrift SemiBold SemiConden", bold_w: 700, accent: 0xef3b2d,
            primary: 0xef3b2d, title: 1, radius: 2, light: false, on_primary: 0xfffffe },
];

/// Меняется при каждой смене стиля: окна по нему пересоздают шрифты.
pub static GEN: AtomicUsize = AtomicUsize::new(0);

static CUR: AtomicUsize = AtomicUsize::new(0);

pub fn set(key: &str) {
    CUR.store(STYLES.iter().position(|s| s.key == key).unwrap_or(0), Ordering::Relaxed);
    GEN.fetch_add(1, Ordering::Relaxed);
}

pub fn radius() -> i32 {
    get().radius
}

pub fn on_primary() -> u32 {
    get().on_primary
}

pub fn get() -> &'static Style {
    &STYLES[CUR.load(Ordering::Relaxed)]
}

pub fn is_old() -> bool {
    false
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
