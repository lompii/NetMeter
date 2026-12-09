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

/// Перевод по строкам: каждая строка — со своим языком (в чате пишут на разных),
/// уже переведённые строки берутся из памяти, новые переводятся параллельно.
pub fn translate_lines(lines: &[String], to: &str) -> Result<String, String> {
    use std::collections::HashMap;
    use std::sync::Mutex;
    static CACHE: Mutex<Option<HashMap<(String, String), String>>> = Mutex::new(None);
    let key = |l: &str| (to.to_string(), l.trim().to_string());
    let todo: Vec<String> = {
        let c = CACHE.lock().unwrap();
        let mut v: Vec<String> = lines.iter()
            .filter(|l| !l.trim().is_empty() && c.as_ref().map_or(true, |m| !m.contains_key(&key(l))))
            .map(|l| l.trim().to_string()).collect();
        v.dedup();
        v
    };
    let mut err = None;
    for chunk in todo.chunks(8) {
        let hs: Vec<_> = chunk.iter().map(|l| {
            let (l, to) = (l.clone(), to.to_string());
            std::thread::spawn(move || (translate(&l, &to), l))
        }).collect();
        for h in hs {
            let Ok((r, l)) = h.join() else { continue };
            match r {
                Ok((dst, _)) => {
                    let mut c = CACHE.lock().unwrap();
                    let m = c.get_or_insert_with(HashMap::new);
                    if m.len() > 2000 {
                        m.clear();
                    }
                    m.insert((to.to_string(), l), dst);
                }
                Err(e) => err = Some(e),
            }
        }
    }
    let c = CACHE.lock().unwrap();
    let mut out = Vec::new();
    for l in lines.iter().filter(|l| !l.trim().is_empty()) {
        match c.as_ref().and_then(|m| m.get(&key(l))) {
            Some(t) => out.push(t.clone()),
            None => return Err(err.unwrap_or_else(|| "перевод не получен".into())),
        }
    }
    Ok(out.join("\n"))
}

/// Письменность строки: 0 — латиница/цифры, 1 — кириллица, 2 — прочее.
fn script(t: &str) -> u8 {
    let (mut lat, mut cyr, mut oth) = (0, 0, 0);
    for c in t.chars().filter(|c| c.is_alphabetic()) {
        if c.is_ascii() || ('\u{00C0}'..='\u{024F}').contains(&c) {
            lat += 1;
        } else if ('\u{0400}'..='\u{04FF}').contains(&c) {
            cyr += 1;
        } else {
            oth += 1;
        }
    }
    if cyr > lat && cyr >= oth { 1 } else if oth > lat { 2 } else { 0 }
}

/// Текст на одной письменности переводится целиком (лучше связность),
/// а если строки на разных языках — по строкам.
pub fn translate_smart(text: &str, to: &str) -> Result<(String, String), String> {
    let lines: Vec<String> = text.lines().filter(|l| !l.trim().is_empty()).map(String::from).collect();
    let mixed = lines.len() > 1 && lines.iter().any(|l| script(l) != script(&lines[0]));
    if mixed {
        Ok((translate_lines(&lines, to)?, String::new()))
    } else {
        translate(text, to)
    }
}
