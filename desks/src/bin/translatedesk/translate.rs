//! Перевод через Google Translate (тот же сервис, что в браузере). Нужен интернет.

use desk::common::{http, json_of, urlenc};

/// Перевести `text` на язык `to` (ru, en, …). Возвращает (перевод, язык оригинала).
pub fn translate(text: &str, to: &str) -> Result<(String, String), String> {
    let body = format!("q={}", urlenc(text));
    let url = format!("https://translate.googleapis.com/translate_a/single?client=gtx&sl=auto&tl={to}&dt=t");
    let r = http("POST", &url, &["Content-Type: application/x-www-form-urlencoded;charset=UTF-8".into()], body.as_bytes(), |_| {})?;
    if r.status != 200 {
        return Err(format!("сервис перевода ответил {}", r.status));
    }
    let v = json_of(&r.body);
    let mut out = String::new();
    for part in v[0].as_array().ok_or("непонятный ответ сервиса перевода")? {
        if let Some(s) = part[0].as_str() {
            out.push_str(s);
        }
    }
    Ok((out, v[2].as_str().unwrap_or("").to_string()))
}

/// Языки перевода: (код, название).
pub const TARGETS: [(&str, &str); 6] = [
    ("ru", "Русский"), ("en", "English"), ("kk", "Қазақша"), ("uk", "Українська"), ("de", "Deutsch"), ("zh-CN", "中文"),
];
