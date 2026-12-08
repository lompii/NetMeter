//! Общая основа Desk-программ (Replay Desk, Translate Desk): интерфейс в стиле NetMeter и помощники.
#![allow(clippy::missing_safety_doc)]
pub mod common;
pub mod i18n;
pub mod style;
pub mod theme;
pub mod ui;
pub mod util;

/// Оформление окон: интерфейс «Графит» из NetMeter.
pub fn init_look() {
    style::set("graphite");
    if let Some(t) = style::get().theme.as_ref() {
        ui::set_palette(t.bg, t.card, t.btn, 1);
    }
}
