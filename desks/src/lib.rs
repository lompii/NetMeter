//! Общая основа Desk-программ (Replay Desk, Translate Desk, Boost Desk, Sound Desk): интерфейс в стиле NetMeter и помощники.
#![allow(clippy::missing_safety_doc)]
pub mod common;
pub mod i18n;
pub mod games;
pub mod osd;
pub mod style;
pub mod theme;
pub mod ui;
pub mod util;

/// Оформление окон: стиль из настроек (по умолчанию «Полночь»).
pub fn init_look() {
    let key = common::cfg_s("look");
    apply_look(if key.is_empty() { "midnight" } else { &key });
}

/// Включить стиль сразу во всех окнах программы.
pub fn apply_look(key: &str) {
    style::set(key);
    let s = style::get();
    theme::set_light(s.light);
    if let Some(t) = s.theme.as_ref() {
        ui::set_palette(t.bg, t.card, t.btn, 1);
    }
}
