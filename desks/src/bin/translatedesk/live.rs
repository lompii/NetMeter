//! Живой перевод: выбранная область экрана снимается каждые пару секунд, распознаётся,
//! и если текст изменился — переводится и показывается плашкой (например, чат в игре).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use windows_sys::Win32::Foundation::RECT;

pub static ON: AtomicBool = AtomicBool::new(false);

/// Последний результат для главного потока: (область, перевод).
pub static OUT: Mutex<Option<(RECT, String)>> = Mutex::new(None);

pub fn start(r: RECT) {
    if ON.swap(true, Ordering::Relaxed) {
        return;
    }
    std::thread::spawn(move || {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        let mut last = String::new();
        while ON.load(Ordering::Relaxed) {
            let (px, w, h) = crate::overlay::grab(r);
            let lang = desk::common::cfg_s("ocr_lang");
            if let Ok(text) = crate::ocr::recognize(&px, w, h, &lang) {
                // сравниваем без пробелов и регистра — OCR может чуть по-разному читать одно и то же
                let key: String = text.chars().filter(|c| !c.is_whitespace()).flat_map(|c| c.to_lowercase()).collect();
                if !key.is_empty() && key != last {
                    last = key;
                    if let Ok((dst, _)) = crate::translate::translate(&text, &crate::target()) {
                        if ON.load(Ordering::Relaxed) {
                            *OUT.lock().unwrap() = Some((r, dst));
                            crate::wake(crate::EV_LIVE);
                        }
                    }
                }
            }
            let secs = desk::common::cfg_n("live_secs", 2.0).clamp(1.0, 10.0);
            let steps = (secs * 10.0) as u32;
            for _ in 0..steps {
                if !ON.load(Ordering::Relaxed) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        crate::wake(crate::EV_LIVE);
    });
}

pub fn stop() {
    ON.store(false, Ordering::Relaxed);
}

pub fn on() -> bool {
    ON.load(Ordering::Relaxed)
}
