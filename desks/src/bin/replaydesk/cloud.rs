//! Загрузка клипов в LomCloud: вход по нику и паролю (храним только сессию, пароль — нет),
//! загрузка в папку «Клипы» (большие файлы — кусками по 50 МБ) и прямая ссылка на скачивание.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use desk::common::{cfg_s, cfg_set, http, json_of, urlenc};
use serde_json::json;

#[derive(Clone, Default)]
pub struct Up {
    pub busy: bool,
    pub file: String,
    pub progress: f64,
    pub error: String,
    pub link: String,
}

pub static UP: Mutex<Up> = Mutex::new(Up { busy: false, file: String::new(), progress: 0.0, error: String::new(), link: String::new() });

pub fn base() -> String {
    let mut u = cfg_s("cloud_url").trim().trim_end_matches('/').to_string();
    if !u.is_empty() && !u.starts_with("http") {
        u = format!("https://{u}");
    }
    u
}

pub fn logged_in() -> bool {
    !cfg_s("cloud_cookie").is_empty()
}

fn cookie_hdr() -> String {
    format!("Cookie: {}", cfg_s("cloud_cookie"))
}

fn err_of(b: &[u8], status: u32) -> String {
    json_of(b)["error"].as_str().map(|s| s.to_string()).unwrap_or_else(|| format!("ошибка сервера ({status})"))
}

/// Войти: сохраняем сессию (cookie lc=…) и ник.
pub fn login(url: &str, nick: &str, pw: &str) -> Result<(), String> {
    cfg_set("cloud_url", json!(url.trim()));
    let b = base();
    if b.is_empty() {
        return Err("Укажи адрес облака".into());
    }
    let body = json!({ "nick": nick.trim(), "password": pw }).to_string();
    let r = http("POST", &format!("{b}/api/login"), &["Content-Type: application/json".into()], body.as_bytes(), |_| {})?;
    if r.status != 200 {
        return Err(err_of(&r.body, r.status));
    }
    let ck = r.set_cookie.iter().find_map(|c| c.split(';').next().filter(|p| p.starts_with("lc=")).map(|s| s.to_string()))
        .ok_or("облако не выдало сессию")?;
    cfg_set("cloud_cookie", json!(ck));
    cfg_set("cloud_nick", json!(json_of(&r.body)["me"]["nick"].as_str().unwrap_or(nick)));
    Ok(())
}

pub fn logout() {
    cfg_set("cloud_cookie", json!(""));
}

/// Ссылка на файл: каждая часть пути кодируется, «/» остаётся.
fn link_of(key: &str) -> String {
    let enc: Vec<String> = key.split('/').map(urlenc).collect();
    format!("{}/d/{}", base(), enc.join("/"))
}

/// Загрузить файл в фоне; по готовности ссылка копируется и приходит уведомление.
pub fn upload(path: PathBuf) {
    {
        let mut u = UP.lock().unwrap();
        if u.busy {
            return;
        }
        *u = Up { busy: true, file: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), ..Default::default() };
    }
    std::thread::spawn(move || {
        let r = upload_now(&path);
        let mut u = UP.lock().unwrap();
        u.busy = false;
        match r {
            Ok(link) => {
                desk::util::copy_text(&link);
                u.link = link;
                drop(u);
                crate::wake(crate::EV_UPLOADED);
            }
            Err(e) => {
                if e.contains("Войди") {
                    logout(); // сессия истекла
                }
                u.error = e;
                drop(u);
                crate::wake(crate::EV_ERROR_UP);
            }
        }
    });
}

fn upload_now(path: &Path) -> Result<String, String> {
    let b = base();
    if b.is_empty() || !logged_in() {
        return Err("Сначала войди в облако на вкладке «Облако»".into());
    }
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "clip.mp4".into());
    let key0 = format!("Клипы/{name}");
    let ck = cookie_hdr();
    const PART: usize = 50 * 1024 * 1024;
    if data.len() <= 90 * 1024 * 1024 {
        let r = http("PUT", &format!("{b}/api/upload?key={}", urlenc(&key0)),
                     &[ck, "Content-Type: video/mp4".into()], &data, |p| UP.lock().unwrap().progress = p)?;
        if r.status != 200 {
            return Err(err_of(&r.body, r.status));
        }
        let key = json_of(&r.body)["key"].as_str().unwrap_or(&key0).to_string();
        return Ok(link_of(&key));
    }
    // большой файл — кусками
    let body = json!({ "key": key0, "size": data.len(), "type": "video/mp4" }).to_string();
    let r = http("POST", &format!("{b}/api/mpu/create"), &[ck.clone(), "Content-Type: application/json".into()], body.as_bytes(), |_| {})?;
    if r.status != 200 {
        return Err(err_of(&r.body, r.status));
    }
    let v = json_of(&r.body);
    let key = v["key"].as_str().ok_or("облако не начало загрузку")?.to_string();
    let id = v["uploadId"].as_str().ok_or("облако не начало загрузку")?.to_string();
    let n = data.len().div_ceil(PART);
    let mut parts = Vec::new();
    for (i, chunk) in data.chunks(PART).enumerate() {
        let url = format!("{b}/api/mpu/part?key={}&uploadId={}&n={}", urlenc(&key), urlenc(&id), i + 1);
        let r = http("PUT", &url, &[ck.clone()], chunk, |p| UP.lock().unwrap().progress = (i as f64 + p) / n as f64)?;
        if r.status != 200 {
            let _ = http("POST", &format!("{b}/api/mpu/abort"), &[ck.clone(), "Content-Type: application/json".into()],
                         json!({ "key": key, "uploadId": id }).to_string().as_bytes(), |_| {});
            return Err(err_of(&r.body, r.status));
        }
        parts.push(json_of(&r.body));
    }
    let r = http("POST", &format!("{b}/api/mpu/complete"), &[ck, "Content-Type: application/json".into()],
                 json!({ "key": key, "uploadId": id, "parts": parts }).to_string().as_bytes(), |_| {})?;
    if r.status != 200 {
        return Err(err_of(&r.body, r.status));
    }
    Ok(link_of(json_of(&r.body)["key"].as_str().unwrap_or(&key)))
}
