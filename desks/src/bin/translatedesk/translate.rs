//! Перевод через Google Translate (тот же сервис, что в браузере). Нужен интернет.

use desk::common::{http, json_of, urlenc};

/// До какого времени Google просил подождать (ответ 429 «слишком много запросов»).
static COOL: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

const BUSY: &str = "Google просит немного подождать (слишком много переводов подряд) — переведу через минуту";

/// Перевести `text` на язык `to` (ru, en, …). Возвращает (перевод, язык оригинала).
/// Два адреса Google с разными лимитами: если первый ответил «подожди» (429), пробуем второй;
/// если оба — минуту не дёргаем сервис вовсе, чтобы лимит быстрее сбросился.
pub fn translate(text: &str, to: &str) -> Result<(String, String), String> {
    if COOL.lock().unwrap().map_or(false, |t| std::time::Instant::now() < t) {
        return Err(BUSY.into());
    }
    let mut limited = false;
    match gtx(text, to) {
        Ok(r) => return Ok(r),
        Err(429) => limited = true,
        Err(_) => {}
    }
    match dict(text, to) {
        Ok(r) => Ok(r),
        Err(code) => {
            if limited || code == 429 {
                *COOL.lock().unwrap() = Some(std::time::Instant::now() + std::time::Duration::from_secs(60));
                Err(BUSY.into())
            } else if code == 0 {
                Err("нет связи с сервисом перевода".into())
            } else {
                Err(format!("сервис перевода ответил {code}"))
            }
        }
    }
}

/// translate.googleapis.com (как в браузере). Ошибка — код ответа (0 — нет связи).
fn gtx(text: &str, to: &str) -> Result<(String, String), u16> {
    let body = format!("q={}", urlenc(text));
    let url = format!("https://translate.googleapis.com/translate_a/single?client=gtx&sl=auto&tl={to}&dt=t");
    let r = http("POST", &url, &["Content-Type: application/x-www-form-urlencoded;charset=UTF-8".into()], body.as_bytes(), |_| {})
        .map_err(|_| 0u16)?;
    if r.status != 200 {
        return Err(r.status as u16);
    }
    let v = json_of(&r.body);
    let mut out = String::new();
    for part in v[0].as_array().ok_or(1u16)? {
        if let Some(s) = part[0].as_str() {
            out.push_str(s);
        }
    }
    Ok((out, v[2].as_str().unwrap_or("").to_string()))
}

/// Запасной адрес Google (тот, что у расширения переводчика в Chrome) — у него свой лимит.
fn dict(text: &str, to: &str) -> Result<(String, String), u16> {
    let body = format!("q={}", urlenc(text));
    let url = format!("https://clients5.google.com/translate_a/t?client=dict-chrome-ex&sl=auto&tl={to}");
    let r = http("POST", &url, &["Content-Type: application/x-www-form-urlencoded;charset=UTF-8".into()], body.as_bytes(), |_| {})
        .map_err(|_| 0u16)?;
    if r.status != 200 {
        return Err(r.status as u16);
    }
    let v = json_of(&r.body);
    // [["перевод","en"]] или ["перевод"]
    let first = &v[0];
    if let Some(t) = first.as_str() {
        return Ok((t.to_string(), String::new()));
    }
    match (first[0].as_str(), first[1].as_str()) {
        (Some(t), lang) => Ok((t.to_string(), lang.unwrap_or("").to_string())),
        _ => Err(1),
    }
}

/// Языки перевода: (код, название).
pub const TARGETS: [(&str, &str); 6] = [
    ("ru", "Русский"), ("en", "English"), ("kk", "Қазақша"), ("uk", "Українська"), ("de", "Deutsch"), ("zh-CN", "中文"),
];

/// Перевод по строкам: каждая строка — со своим языком (в чате пишут на разных),
/// уже переведённые строки берутся из памяти, новые переводятся параллельно.
pub fn translate_lines(lines: &[String], to: &str) -> Result<String, String> {
    // строки → сообщения (перенесённые строки склеиваем), у каждого отделяем «[Чат] Ник:» — его не переводим
    let msgs = messages(lines);
    let parts: Vec<(String, String)> = msgs.iter().map(|m| split_prefix(m)).collect();
    let bodies: Vec<String> = parts.iter().map(|(_, b)| b.clone()).collect();
    let done = translate_bodies(&bodies, to)?;
    Ok(parts.iter().zip(done).map(|((p, _), t)| format!("{p}{t}")).collect::<Vec<_>>().join("\n"))
}

/// «[Chat] [Team] Mike_77: текст» → («[Chat] [Team] Mike_77: », «текст»). Ники и метки не переводим —
/// переводчик их коверкает и путает язык строки.
pub fn split_prefix(line: &str) -> (String, String) {
    let t = line.trim();
    let mut i = 0;
    let b = t.as_bytes();
    // метки в скобках в начале
    loop {
        let rest = &t[i..];
        let open = rest.chars().next();
        let close = match open { Some('[') => ']', Some('(') => ')', Some('<') => '>', Some('{') => '}', _ => break };
        match rest.find(close) {
            Some(j) if j <= 24 => {
                i += j + 1;
                while i < b.len() && b[i] == b' ' {
                    i += 1;
                }
            }
            _ => break,
        }
    }
    // ник до двоеточия. После «[метки]» — любой короткий; без метки — похожий на ник:
    // одно слово с «_» или цифрами (Ivan_Petrov, xX_Pro_77) или два слова с заглавных (Ivan Petrov),
    // чтобы обычные «Note:», «Внимание:» не принимать за ник
    let tagged = i > 0;
    let rest = &t[i..];
    if let Some(j) = rest.find(':') {
        let nick = &rest[..j];
        let words: Vec<&str> = nick.split_whitespace().collect();
        let nicklike = match words.len() {
            1 => words[0].contains('_') || words[0].chars().any(|c| c.is_ascii_digit()),
            2 => words.iter().all(|w| w.chars().next().map_or(false, |c| c.is_uppercase())),
            _ => false,
        };
        if !nick.is_empty() && nick.chars().count() <= 28 && words.len() <= 3 && !nick.contains("http") && (tagged || nicklike) {
            let mut k = i + j + 1;
            while k < b.len() && b[k] == b' ' {
                k += 1;
            }
            return (t[..k].to_string(), t[k..].to_string());
        }
    }
    (t[..i].to_string(), t[i..].to_string())
}

/// Склеить строки, перенесённые внутри одного сообщения (OCR видит их отдельными строками,
/// и переводчик терял смысл фразы). Новое сообщение — если у строки есть «[метка]»/«Ник:»,
/// или предыдущая закончилась точкой, а эта начинается с заглавной.
pub fn messages(lines: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for l in lines.iter().map(|l| l.trim()).filter(|l| l.chars().any(|c| c.is_alphanumeric())) {
        let has_prefix = !split_prefix(l).0.is_empty();
        let new = match out.last() {
            None => true,
            Some(prev) => {
                let ends = prev.trim_end().ends_with(['.', '!', '?', '…', ':', ')', '"', '»']);
                let upper = l.chars().next().map_or(false, |c| c.is_uppercase() || c.is_ascii_digit());
                has_prefix || (ends && upper) || script(&split_prefix(prev).1) != script(l)
            }
        };
        if new {
            out.push(l.to_string());
        } else if let Some(prev) = out.last_mut() {
            if prev.ends_with('-') {
                prev.pop();
            } else {
                prev.push(' ');
            }
            prev.push_str(l);
        }
    }
    out
}

/// Перевод текстов сообщений: из памяти или параллельно.
fn translate_bodies(lines: &[String], to: &str) -> Result<Vec<String>, String> {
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
    // одним запросом на каждую письменность (а не запросом на строку) — иначе Google быстро
    // упирается в лимит и отвечает 429; строки разделены переводом строки и так же возвращаются
    let mut groups: Vec<(u8, Vec<String>)> = Vec::new();
    for l in todo {
        let sc = script(&l);
        match groups.iter_mut().find(|g| g.0 == sc && g.1.len() < 30) {
            Some(g) => g.1.push(l),
            None => groups.push((sc, vec![l])),
        }
    }
    let save = |src: &str, dst: String| {
        let mut c = CACHE.lock().unwrap();
        let m = c.get_or_insert_with(HashMap::new);
        if m.len() > 2000 {
            m.clear();
        }
        m.insert((to.to_string(), src.to_string()), dst);
    };
    for (_, g) in groups {
        match translate(&g.join("\n"), to) {
            Ok((dst, _)) => {
                let parts: Vec<&str> = dst.split('\n').collect();
                if parts.len() == g.len() {
                    for (src, t) in g.iter().zip(parts) {
                        save(src, t.trim().to_string());
                    }
                } else {
                    // строки склеились или разбились иначе — переводим по одной, без спешки
                    for src in &g {
                        match translate(src, to) {
                            Ok((t, _)) => save(src, t),
                            Err(e) => {
                                err = Some(e);
                                break;
                            }
                        }
                        std::thread::sleep(std::time::Duration::from_millis(150));
                    }
                }
            }
            Err(e) => {
                err = Some(e);
                break;
            }
        }
    }
    let c = CACHE.lock().unwrap();
    let mut out = Vec::new();
    for l in lines {
        if l.trim().is_empty() {
            out.push(String::new());
            continue;
        }
        match c.as_ref().and_then(|m| m.get(&key(l))) {
            Some(t) => out.push(t.clone()),
            None => return Err(err.unwrap_or_else(|| "перевод не получен".into())),
        }
    }
    Ok(out)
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
    let msgs = messages(&lines);
    let chat = msgs.iter().any(|m| !split_prefix(m).0.is_empty());
    let mixed = msgs.len() > 1 && msgs.iter().any(|l| script(l) != script(&msgs[0]));
    if chat || mixed {
        Ok((translate_lines(&lines, to)?, String::new()))
    } else {
        // обычный текст: перенесённые строки склеены в абзацы — переводчик видит фразу целиком
        translate(&msgs.join("\n"), to)
    }
}
