//! Распознавание текста на картинке встроенным OCR Windows 10/11 (локально, без интернета).
//! В режиме «Авто» картинка читается сразу всеми установленными языками распознавания,
//! и для каждой строки берётся тот, который её прочитал «своими» буквами — так в одном чате
//! можно читать и русский, и английский, и, например, китайский.

use windows::core::HSTRING;
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Security::Cryptography::CryptographicBuffer;

/// Языки OCR, установленные в Windows: (тег, название).
pub fn languages() -> Vec<(String, String)> {
    (|| -> windows::core::Result<Vec<(String, String)>> {
        let mut v = Vec::new();
        for l in OcrEngine::AvailableRecognizerLanguages()? {
            v.push((l.LanguageTag()?.to_string(), l.NativeName()?.to_string()));
        }
        Ok(v)
    })().unwrap_or_default()
}

/// Строка текста и её место на картинке.
#[derive(Clone)]
pub struct Line {
    pub text: String,
    top: f32,
    bottom: f32,
    left: f32,
}

/// Распознать BGRA-картинку и вернуть строки сверху вниз. `lang` пустой — все языки сразу.
pub fn recognize_lines(bgra: &[u8], w: u32, h: u32, lang: &str) -> Result<Vec<Line>, String> {
    // мелкий текст (чат в игре) OCR читает с ошибками — увеличиваем картинку в 2–3 раза
    let k = if h < 160 { 3 } else if h < 700 { 2 } else { 1 };
    let k = if w * k > 8000 || h * k > 8000 { 1 } else { k };
    let big;
    let (bgra, w, h) = if k > 1 {
        big = upscale(bgra, w, h, k);
        (&big[..], w * k, h * k)
    } else {
        (bgra, w, h)
    };
    let r = (|| -> windows::core::Result<Vec<Line>> {
        let buf = CryptographicBuffer::CreateFromByteArray(bgra)?;
        let bmp = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(&buf, BitmapPixelFormat::Bgra8, w as i32, h as i32, BitmapAlphaMode::Premultiplied)?;
        if !lang.is_empty() {
            let eng = OcrEngine::TryCreateFromLanguage(&Language::CreateLanguage(&HSTRING::from(lang))?)?;
            return read(&eng, &bmp);
        }
        // все установленные языки (не больше шести — иначе медленно)
        let mut runs: Vec<(String, Vec<Line>)> = Vec::new();
        for l in OcrEngine::AvailableRecognizerLanguages()?.into_iter().take(6) {
            let tag = l.LanguageTag()?.to_string();
            if let Ok(eng) = OcrEngine::TryCreateFromLanguage(&l) {
                if let Ok(lines) = read(&eng, &bmp) {
                    runs.push((tag, lines));
                }
            }
        }
        if runs.is_empty() {
            return read(&OcrEngine::TryCreateFromUserProfileLanguages()?, &bmp);
        }
        Ok(merge(runs))
    })();
    r.map_err(|e| format!("OCR Windows: {}", e.message()))
}

/// Распознать и склеить строки через перевод строки.
pub fn recognize(bgra: &[u8], w: u32, h: u32, lang: &str) -> Result<String, String> {
    Ok(recognize_lines(bgra, w, h, lang)?.into_iter().map(|l| l.text).collect::<Vec<_>>().join("\n"))
}

fn read(eng: &OcrEngine, bmp: &SoftwareBitmap) -> windows::core::Result<Vec<Line>> {
    let res = eng.RecognizeAsync(bmp)?.get()?;
    let mut out = Vec::new();
    for line in res.Lines()? {
        let text = line.Text()?.to_string();
        let (mut top, mut bottom, mut left) = (f32::MAX, f32::MIN, f32::MAX);
        for word in line.Words()? {
            let r = word.BoundingRect()?;
            top = top.min(r.Y);
            bottom = bottom.max(r.Y + r.Height);
            left = left.min(r.X);
        }
        if !text.trim().is_empty() && top < bottom {
            out.push(Line { text, top, bottom, left });
        }
    }
    Ok(out)
}

/// Языки не на латинице: их движок читает свои буквы лучше латинского.
fn own_script(tag: &str) -> bool {
    let base = tag.split('-').next().unwrap_or("").to_ascii_lowercase();
    matches!(base.as_str(), "ru" | "uk" | "be" | "bg" | "kk" | "mk" | "mn" | "el" | "zh" | "ja" | "ko" | "ar" | "fa" | "he" | "hi" | "th")
        || tag.eq_ignore_ascii_case("sr-Cyrl") || tag.to_ascii_lowercase().starts_with("sr-cyrl")
}

/// Строка в основном не латиницей (кириллица, иероглифы…).
fn mostly_foreign(t: &str) -> bool {
    let ascii = t.chars().filter(|c| c.is_ascii_alphabetic()).count();
    let other = t.chars().filter(|c| c.is_alphabetic() && !c.is_ascii()).count();
    other > 0 && other >= ascii
}

/// Основа — латинский движок (лучше всего с английским), а строки, которые не-латинский
/// движок прочитал своими буквами, берутся у него.
fn merge(mut runs: Vec<(String, Vec<Line>)>) -> Vec<Line> {
    let latin = runs.iter().position(|(t, _)| t.to_ascii_lowercase().starts_with("en"))
        .or_else(|| runs.iter().position(|(t, _)| !own_script(t)));
    let mut base = match latin {
        Some(i) => runs.remove(i).1,
        None => runs.remove(0).1,
    };
    for (tag, lines) in runs {
        if !own_script(&tag) {
            continue;
        }
        for l in lines.into_iter().filter(|l| mostly_foreign(&l.text)) {
            let mid = (l.top + l.bottom) / 2.0;
            // та же строка у основы — по вертикали центр внутри её высоты
            match base.iter().position(|b| mid > b.top && mid < b.bottom) {
                Some(i) if !mostly_foreign(&base[i].text) => base[i] = l,
                Some(_) => {}
                None => base.push(l),
            }
        }
    }
    base.sort_by(|a, b| (a.top + a.bottom).partial_cmp(&(b.top + b.bottom)).unwrap_or(std::cmp::Ordering::Equal)
        .then(a.left.partial_cmp(&b.left).unwrap_or(std::cmp::Ordering::Equal)));
    base
}

/// Увеличить BGRA-картинку в `k` раз (билинейно — буквы получаются гладкими, OCR так читает лучше).
fn upscale(src: &[u8], w: u32, h: u32, k: u32) -> Vec<u8> {
    let (nw, nh) = (w * k, h * k);
    let mut out = vec![0u8; (nw * nh * 4) as usize];
    let px = |x: u32, y: u32, c: usize| src[((y.min(h - 1) * w + x.min(w - 1)) * 4) as usize + c] as f32;
    for y in 0..nh {
        let fy = ((y as f32 + 0.5) / k as f32 - 0.5).max(0.0);
        let (y0, ty) = (fy as u32, fy.fract());
        for x in 0..nw {
            let fx = ((x as f32 + 0.5) / k as f32 - 0.5).max(0.0);
            let (x0, tx) = (fx as u32, fx.fract());
            let o = ((y * nw + x) * 4) as usize;
            for c in 0..4 {
                let a = px(x0, y0, c) + (px(x0 + 1, y0, c) - px(x0, y0, c)) * tx;
                let b = px(x0, y0 + 1, c) + (px(x0 + 1, y0 + 1, c) - px(x0, y0 + 1, c)) * tx;
                out[o + c] = (a + (b - a) * ty).round() as u8;
            }
        }
    }
    out
}
