//! Распознавание текста на картинке встроенным OCR Windows 10/11 (локально, без интернета).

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

/// Распознать BGRA-картинку. `lang` пустой — языки профиля Windows.
pub fn recognize(bgra: &[u8], w: u32, h: u32, lang: &str) -> Result<String, String> {
    let r = (|| -> windows::core::Result<String> {
        let buf = CryptographicBuffer::CreateFromByteArray(bgra)?;
        let bmp = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(&buf, BitmapPixelFormat::Bgra8, w as i32, h as i32, BitmapAlphaMode::Premultiplied)?;
        let eng = if lang.is_empty() {
            OcrEngine::TryCreateFromUserProfileLanguages()?
        } else {
            OcrEngine::TryCreateFromLanguage(&Language::CreateLanguage(&HSTRING::from(lang))?)?
        };
        let res = eng.RecognizeAsync(&bmp)?.get()?;
        let mut out = Vec::new();
        for line in res.Lines()? {
            out.push(line.Text()?.to_string());
        }
        Ok(out.join("\n"))
    })();
    r.map_err(|e| format!("OCR Windows: {}", e.message()))
}
