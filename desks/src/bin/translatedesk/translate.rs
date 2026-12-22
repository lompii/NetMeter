//! Перевод через Google Translate (тот же сервис, что в браузере). Нужен интернет.

use desk::common::{http, json_of, urlenc};

/// До какого времени Google просил подождать (ответ 429 «слишком много запросов»).
static COOL: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

const BUSY: &str = "Google просит немного подождать (слишком много переводов подряд) — переведу через минуту";

/// Перевести `text` на язык `to` (ru, en, …). Возвращает (перевод, язык оригинала).
/// Два адреса Google с разными лимитами: если первый ответил «подожди» (429), пробуем второй;
/// если оба — минуту не дёргаем сервис вовсе, чтобы лимит быстрее сбросился.
fn translate(text: &str, from: &str, to: &str) -> Result<(String, String), String> {
    if from == to { return Ok((text.into(), from.into())); }
    translate_parts(text, |part| request(part, from, to))
}

// Ограничиваем длину запроса, разделяя только между символами Unicode.
// Между частями сохраняем пробелы и переводы строк.
fn translate_parts(mut rest: &str, mut send: impl FnMut(&str) -> Result<(String,String),String>) -> Result<(String,String),String> {
    const LIMIT: usize = 3500;
    let mut out = String::new();
    let mut from = String::new();
    while !rest.is_empty() {
        let end = rest.char_indices().nth(LIMIT).map_or(rest.len(), |(at,_)| {
            rest[..at].rfind(char::is_whitespace).filter(|&x| x >= at / 2).unwrap_or(at)
        });
        let (chunk, tail) = rest.split_at(end);
        let body = chunk.trim();
        if body.is_empty() {
            out.push_str(chunk);
        } else {
            let (translated, lang) = send(body)?;
            if translated.trim().is_empty() { return Err("Сервис вернул пустой перевод.".into()); }
            if from.is_empty() { from = lang; }
            out.push_str(&chunk[..chunk.len()-chunk.trim_start().len()]);
            out.push_str(translated.trim());
            out.push_str(&chunk[chunk.trim_end().len()..]);
        }
        rest = tail;
    }
    Ok((out, from))
}

fn request(text: &str, from: &str, to: &str) -> Result<(String, String), String> {
    if COOL.lock().unwrap().map_or(false, |t| std::time::Instant::now() < t) {
        return Err(BUSY.into());
    }
    let mut limited = false;
    match gtx(text, from, to) {
        Ok(r) => return Ok(r),
        Err(429) => limited = true,
        Err(_) => {}
    }
    match dict(text, from, to) {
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
fn gtx(text: &str, from: &str, to: &str) -> Result<(String, String), u16> {
    let body = format!("q={}", urlenc(text));
    let url = format!("https://translate.googleapis.com/translate_a/single?client=gtx&sl={from}&tl={to}&dt=t");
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
fn dict(text: &str, from: &str, to: &str) -> Result<(String, String), u16> {
    let body = format!("q={}", urlenc(text));
    let url = format!("https://clients5.google.com/translate_a/t?client=dict-chrome-ex&sl={from}&tl={to}");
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
pub const TARGETS: [(&str, &str); 10] = [
    ("ru", "Русский"), ("en", "English"), ("kk", "Қазақша"), ("uk", "Українська"), ("de", "Deutsch"), ("zh-CN", "中文"),
    ("es", "Español"), ("fr", "Français"), ("pl", "Polski"), ("tr", "Türkçe"),
];

pub fn source() -> String {
    let lang = desk::common::cfg_s("from_lang");
    if TARGETS.iter().any(|(code,_)| *code == lang) { lang } else { "auto".into() }
}

pub fn chat() -> bool { desk::common::cfg_b("chat_mode", true) }

fn skip_labels(mut s: &str) -> &str {
    loop {
        let close = match s.chars().next() {
            Some('[') => ']', Some('(') => ')', Some('<') => '>', Some('{') => '}', _ => break,
        };
        let Some(end) = s.find(close) else { break; };
        if s[..end].chars().count() > 32 { break; }
        s = s[end+1..].trim_start();
    }
    s
}

/// Разбираем метки времени, каналы, имена, ID игроков и разделители без перевода.
fn split_prefix(line: &str) -> (&str, &str) {
    let t = line.trim();
    let mut rest = skip_labels(t);
    if let Some((stamp, body)) = rest.split_once(' ') {
        let parts: Vec<_> = stamp.split(':').collect();
        if matches!(parts.len(), 2 | 3) && parts.iter().all(|v| v.len()==2 && v.bytes().all(|x| x.is_ascii_digit())) {
            rest = skip_labels(body.trim_start());
        }
    }
    let tagged = rest.len() != t.len();
    if let Some((pos,sep)) = [":", "：", " » ", " > ", " | ", " — ", " - "].into_iter()
        .filter_map(|sep| rest.find(sep).map(|i| (i,sep))).min_by_key(|p| p.0) {
        let nick = rest[..pos].trim();
        let tail = &rest[pos+sep.len()..];
        let words: Vec<_> = nick.split_whitespace().collect();
        let strong = tagged || nick.contains(['[','(','_','#']) || nick.chars().any(|c| c.is_ascii_digit());
        let proper = words.len()==2 && words.iter().all(|w| w.starts_with(char::is_uppercase));
        let valid = nick.chars().any(char::is_alphabetic) && nick.chars().count() <= 55
            && !tail.starts_with("//") && !nick.contains(['?','!',',','/']) && !words.is_empty()
            && !matches!(nick.to_ascii_lowercase().as_str(), "http"|"https"|"note"|"warning"|"error")
            && ((strong && words.len() <= 6) || proper || (words.len()==1 && matches!(sep, ":"|"："|" » "|" > "|" | ")));
        if valid { rest = tail.trim_start(); }
    }
    t.split_at(t.len()-rest.len())
}

// Имена внутри фразы заменяем метками. Переводчик получает контекст реплики целиком.
fn protect(body: &str, speakers: &[&str]) -> (String, Vec<String>) {
    let mut text = String::new();
    let mut names = Vec::new();
    let word = |c:char| c.is_alphanumeric() || matches!(c, '_'|'@'|'#');
    let mut rest = body;
    while !rest.is_empty() {
        let c = rest.chars().next().unwrap();
        if !word(c) {
            text.push(c);
            rest = &rest[c.len_utf8()..];
            continue;
        }
        let token = &rest[..rest.find(|x| !word(x)).unwrap_or(rest.len())];
        let name = speakers.iter().copied().filter(|n| rest.strip_prefix(n)
            .is_some_and(|s| !s.starts_with(word))).max_by_key(|n| n.len());
        let keep = name.is_some() || token.starts_with(['@','#']) || token.contains('_')
            || (token.chars().any(char::is_alphabetic) && token.chars().any(|c| c.is_ascii_digit()));
        let token = name.unwrap_or(token);
        if keep {
            text.push_str(&format!("⟦{}⟧", names.len()));
            names.push(token.to_owned());
        } else { text.push_str(token); }
        rest = &rest[token.len()..];
    }
    (text,names)
}

fn restore(text: &str, names: &[String]) -> Option<String> {
    let mut result = text.to_owned();
    for (i, name) in names.iter().enumerate() {
        let marker = format!("⟦{i}⟧");
        if result.matches(&marker).count() != 1 { return None; }
        result = result.replace(&marker,name);
    }
    Some(result)
}

fn chat_lines(lines: &[String], mut request: impl FnMut(&[String]) -> Result<Vec<String>,String>) -> Result<String,String> {
    let parts: Vec<_> = lines.iter().map(|s| split_prefix(s)).collect();
    let speakers: Vec<&str> = parts.iter().filter_map(|(head,_)| {
        let n = skip_labels(head).trim_end_matches([':', '：', ' ', '»', '>', '|', '—', '-']);
        let n = n.split(['[','(','#']).next()?.trim();
        (!n.is_empty() && n.chars().any(char::is_alphabetic)).then_some(n)
    }).collect();
    let masked: Vec<_> = parts.iter().map(|(_,s)| protect(s, &speakers)).collect();
    let bodies: Vec<_> = masked.iter().map(|(s,_)| if s.chars().any(char::is_alphabetic) { s.clone() } else { String::new() }).collect();
    let translations = request(&bodies)?;
    let mut out = Vec::new();
    for (i, (prefix, src)) in parts.iter().enumerate() {
        let (body,names) = &masked[i];
        let translated = if bodies[i].is_empty() { src.to_string() }
        else if let Some(done) = restore(&translations[i], names) { done }
        else {
            // Если сервис изменил метку, переводим только участки между именами.
            let mut tail = body.as_str();
            let mut spans = Vec::new();
            for j in 0..names.len() {
                let (s,t) = tail.split_once(&format!("⟦{j}⟧")).ok_or("Не удалось восстановить ник")?;
                spans.push(s);
                tail=t;
            }
            spans.push(tail);
            let texts: Vec<_> = spans.iter().map(|s| s.trim().to_string()).collect();
            let converted = request(&texts)?;
            let mut line = String::new();
            for (j,s) in spans.iter().enumerate() {
                if s.trim().is_empty() { line.push_str(s); }
                else {
                    line.push_str(&s[..s.len()-s.trim_start().len()]);
                    line.push_str(&converted[j]);
                    line.push_str(&s[s.trim_end().len()..]);
                }
                if let Some(name) = names.get(j) { line.push_str(name); }
            }
            line
        };
        out.push(format!("{prefix}{translated}"));
    }
    Ok(out.join("\n"))
}

pub fn translate_smart(text: &str, from: &str, to: &str, chat: bool) -> Result<(String,String),String> {
    if !chat { return translate(text, from, to); }
    let lines: Vec<String> = text.lines().map(str::to_string).collect();
    let done = chat_lines(&lines, |b| translate_bodies(b, from, to))?;
    Ok((done, if from == "auto" { String::new() } else { from.into() }))
}

/// Перевод текстов сообщений: из памяти или параллельно.
fn translate_bodies(lines: &[String], from: &str, to: &str) -> Result<Vec<String>, String> {
    use std::collections::HashMap;
    use std::sync::Mutex;
    static CACHE: Mutex<Option<HashMap<(String, String), String>>> = Mutex::new(None);
    let key = |l: &str| (format!("{from}/{to}"), l.trim().to_string());
    let todo: Vec<String> = {
        let c = CACHE.lock().unwrap();
        let mut v: Vec<String> = lines.iter()
            .filter(|l| !l.trim().is_empty() && c.as_ref().map_or(true, |m| !m.contains_key(&key(l))))
            .map(|l| l.trim().to_string()).collect();
        let mut seen = std::collections::HashSet::new();
        v.retain(|line| seen.insert(line.clone()));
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
        m.insert(key(src), dst);
    };
    for (_, g) in groups {
        match translate(&g.join("\n"), from, to) {
            Ok((dst, _)) => {
                let parts: Vec<&str> = dst.split('\n').collect();
                if parts.len() == g.len() && parts.iter().all(|p| !p.trim().is_empty()) {
                    for (src, t) in g.iter().zip(parts) {
                        save(src, t.trim().to_string());
                    }
                } else {
                    // строки склеились или разбились иначе — переводим по одной, без спешки
                    for src in &g {
                        match translate(src, from, to) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_chat_keeps_names_ids_and_mentions() {
        let input = [
            "[12:31] [Team] Ghost: Wait for Mike_Ross!",
            "Mike_Ross [127]: Cover me",
            "Oleg: @Jane44 help Ghost",
            "14:03:55 John Smith (235): Ready?",
            "<Player_1> Go!",
            "Друг: давай",
        ].map(String::from);
        let translated = chat_lines(&input, |messages| {
            assert_eq!(messages, &["Wait for ⟦0⟧!", "Cover me", "⟦0⟧ help ⟦1⟧", "Ready?", "Go!", "давай"]);
            Ok(["Подожди ⟦0⟧!", "Прикрой меня", "⟦0⟧ помоги ⟦1⟧", "Готов?", "Вперёд!", "давай"].map(String::from).to_vec())
        }).unwrap();
        assert_eq!(translated, "[12:31] [Team] Ghost: Подожди Mike_Ross!\nMike_Ross [127]: Прикрой меня\nOleg: @Jane44 помоги Ghost\n14:03:55 John Smith (235): Готов?\n<Player_1> Вперёд!\nДруг: давай");
    }

    #[test]
    fn corrupted_markers_are_not_shown() {
        let output = chat_lines(&["Ghost: Go to Max_Smith now".into()], |tokens| {
            Ok(if tokens.len()==1 {vec!["Повреждённая метка".into()]} else {vec!["К".into(),"быстро".into()]})
        }).unwrap();
        assert_eq!(output,"Ghost: К Max_Smith быстро");
    }

    #[test]
    fn unicode_chunks_never_cut_a_character() {
        let src = ("Ёжик🎮 ".repeat(1500)) + "\n" + &"界".repeat(3650);
        let result=translate_parts(&src, |s| {
            assert!(s.chars().count()<=3500); Ok((s.to_owned(),"ru".to_owned()))
        }).unwrap();
        assert_eq!(result.0,src);
    }
}
