//! Живой перевод: выбранная область экрана снимается каждые пару секунд, распознаётся,
//! и если текст изменился — переводится и показывается плашкой (например, чат в игре).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use windows_sys::Win32::Foundation::RECT;

// Чётное значение — остановлено. Каждому выделению соответствует свой номер.
static SESSION: AtomicUsize = AtomicUsize::new(0);

fn key(lines: &[String], to: &str, ocr: &str) -> (String, String, String) {
    let text = lines.iter().map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase())
        .filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n");
    (text, to.to_owned(), ocr.to_owned())
}

fn publish(id: usize, r: RECT, text: String) {
    let mut result = OUT.lock().unwrap();
    if SESSION.load(Ordering::Acquire) == id {
        *result = Some((r, text));
        crate::wake(crate::EV_LIVE);
    }
}

/// Последний результат для главного потока: (область, перевод).
pub static OUT: Mutex<Option<(RECT, String)>> = Mutex::new(None);

pub fn start(r: RECT) {
    let prev = SESSION.load(Ordering::Acquire);
    if prev % 2 != 0 || SESSION.compare_exchange(prev, prev+1, Ordering::AcqRel, Ordering::Relaxed).is_err() { return; }
    let id = prev + 1;
    crate::wake(crate::EV_LIVE);
    std::thread::spawn(move || {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        let current = || SESSION.load(Ordering::Acquire) == id;
        let mut last = None;
        let mut empty = 0u32;
        let mut error = String::new();
        while current() {
            let (px, w, h) = crate::overlay::grab(r);
            let lang = desk::common::cfg_s("ocr_lang");
            let to = crate::target();
            let source = crate::translate::source();
            let chat = crate::translate::chat();
            let result = crate::ocr::recognize_lines(&px, w, h, &lang).and_then(|rows| {
                let lines: Vec<_> = rows.into_iter().map(|l| l.text).collect();
                let k = key(&lines, &format!("{source}/{to}/{chat}"), &lang);
                if k.0.is_empty() {
                    empty = empty.saturating_add(1);
                    if empty == 2 {
                        last = None;
                        error.clear();
                        publish(id, r, String::new());
                    }
                } else {
                    empty = 0;
                    if current() && last.as_ref() != Some(&k) {
                        let (text,_) = crate::translate::translate_smart(&lines.join("\n"), &source, &to, chat)?;
                        if to == crate::target() && lang == desk::common::cfg_s("ocr_lang")
                            && source==crate::translate::source() && chat==crate::translate::chat() {
                            error.clear();
                            last = Some(k);
                            publish(id, r, text);
                        }
                    }
                }
                Ok(())
            });
            if let Err(e) = result {
                last = None;
                if error != e {
                    error = e;
                    publish(id, r, format!("Не удалось перевести. {error}"));
                }
            }
            let secs = desk::common::cfg_n("live_secs", 2.0).clamp(1.0, 10.0);
            let steps = (secs * 10.0) as u32;
            for _ in 0..steps {
                if !current() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    });
}

pub fn stop() {
    let mut result = OUT.lock().unwrap();
    let _ = SESSION.fetch_update(Ordering::AcqRel, Ordering::Relaxed, |id| (id % 2 == 1).then_some(id + 1));
    *result = None;
    crate::wake(crate::EV_LIVE);
}

pub fn on() -> bool {
    SESSION.load(Ordering::Acquire) % 2 == 1
}
