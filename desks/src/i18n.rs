//! Desk-программы пока только на русском: перевод — заглушка с тем же интерфейсом, что в NetMeter.
use std::borrow::Cow;

pub fn tr(s: &str) -> Cow<'_, str> {
    Cow::Borrowed(s)
}

pub fn english() -> bool {
    false
}
