//! Программы-спутники NetMeter (Zapret Desk, Replay Desk, Translate Desk): найти на компьютере,
//! установить в один клик (как NetMeter: своя папка, ярлыки на рабочем столе и в «Пуске»),
//! узнать версию и обновить. Файлы лежат в репозитории NetMeter, в папке extras.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Instant;

use crate::util::*;

pub struct Extra {
    pub key: &'static str,
    /// имя exe и папки в %LOCALAPPDATA% (как у установщиков этих программ)
    pub name: &'static str,
    pub title: &'static str,
}

pub const ZAPRET: Extra = Extra { key: "zapret", name: "ZapretDesk", title: "Zapret Desk" };
pub const REPLAY: Extra = Extra { key: "replay", name: "ReplayDesk", title: "Replay Desk" };
pub const TRANSLATE: Extra = Extra { key: "translate", name: "TranslateDesk", title: "Translate Desk" };
pub const SOUND: Extra = Extra { key: "sound", name: "SoundDesk", title: "Sound Desk" };

impl Extra {
    /// Сборки вместе с NetMeter. Более новая опубликованная версия имеет приоритет.
    fn bundled(&self) -> Option<((u32,u32,u32), &'static [u8])> {
        let (version, data): (&str, &[u8]) = match self.key {
            "translate" => (include_str!("../extras/TranslateDesk.version"), include_bytes!("../extras/TranslateDesk.exe")),
            "replay" => (include_str!("../extras/ReplayDesk.version"), include_bytes!("../extras/ReplayDesk.exe")),
            _ => return None,
        };
        Some((parse_ver(version)?, data))
    }

    pub fn exe(&self) -> String {
        format!("{}.exe", self.name)
    }

    /// Куда ставим: %LOCALAPPDATA%\<Имя>\App\<Имя>.exe
    pub fn install_path(&self) -> PathBuf {
        PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_default()).join(self.name).join("App").join(self.exe())
    }

    /// Найти программу: путь из настроек → запущенная копия → место установки → обычные папки,
    /// «Загрузки» и рабочий стол (друг мог скачать её сам) → ярлыки.
    pub fn find(&self, saved: &str) -> Option<PathBuf> {
        if !saved.is_empty() && PathBuf::from(saved).exists() {
            return Some(PathBuf::from(saved));
        }
        let lower = self.exe().to_lowercase();
        if let Some(p) = processes().iter().find(|p| p.2 == lower).and_then(|p| process_path(p.0)) {
            return Some(p);
        }
        let env = |v: &str| std::env::var(v).map(PathBuf::from).ok();
        let mut c: Vec<PathBuf> = vec![self.install_path()];
        if let Some(l) = env("LOCALAPPDATA") {
            c.push(l.join(self.name).join(self.exe()));
            c.push(l.join("Programs").join(self.name).join(self.exe()));
        }
        for v in ["ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(p) = env(v) {
                c.push(p.join(self.name).join(self.exe()));
            }
        }
        let desk = desktop_dir();
        if let Some(d) = &desk {
            c.push(d.join(self.exe()));
        }
        if let Some(u) = env("USERPROFILE") {
            c.push(u.join("Downloads").join(self.exe()));
            c.push(u.join("Desktop").join(self.exe()));
        }
        if let Some(d) = &desk {
            c.push(d.join(format!("{}.lnk", self.title)));
        }
        if let Some(s) = start_menu_dir() {
            c.push(s.join(format!("{}.lnk", self.title)));
        }
        c.into_iter().find(|p| p.is_file())
    }

    pub fn running(&self) -> bool {
        let lower = self.exe().to_lowercase();
        processes().iter().any(|p| p.2 == lower)
    }
}

// ------------------------------------------------------------------ установка / обновление

#[derive(Clone, Default)]
pub struct Dl {
    pub running: bool,
    pub progress: f64,
    pub error: String,
    pub done: Option<PathBuf>,
    pub update: bool,
}

static DL: Mutex<Option<HashMap<&'static str, Dl>>> = Mutex::new(None);

pub fn dl(e: &Extra) -> Dl {
    DL.lock().unwrap().as_ref().and_then(|m| m.get(e.key).cloned()).unwrap_or_default()
}

fn set_dl(key: &'static str, f: impl FnOnce(&mut Dl)) {
    let mut g = DL.lock().unwrap();
    f(g.get_or_insert_with(HashMap::new).entry(key).or_default());
}

/// Последний коммит репозитория: по нему файл берётся «как есть сейчас», а не из кэша GitHub,
/// который после загрузки новой версии ещё несколько минут отдаёт старый файл.
fn head_sha() -> Option<String> {
    // GitHub без входа даёт 60 запросов в час — помним ответ 5 минут на все программы
    static LAST: Mutex<Option<(Instant, String)>> = Mutex::new(None);
    if let Some((t, sha)) = LAST.lock().unwrap().as_ref() {
        if t.elapsed().as_secs() < 300 {
            return Some(sha.clone());
        }
    }
    let b = crate::net::https_get("api.github.com", "/repos/lompii/NetMeter/commits/main")?;
    let t = String::from_utf8_lossy(&b);
    let i = t.find("\"sha\":\"")? + 7;
    let sha: String = t[i..].chars().take_while(|c| c.is_ascii_hexdigit()).collect();
    if sha.len() != 40 {
        return None;
    }
    *LAST.lock().unwrap() = Some((Instant::now(), sha.clone()));
    Some(sha)
}

fn bust() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn urls(name: &str) -> Vec<String> {
    let mut v = Vec::new();
    if let Some(sha) = head_sha() {
        v.push(format!("https://raw.githubusercontent.com/lompii/NetMeter/{sha}/extras/{name}"));
    }
    v.push(format!("https://raw.githubusercontent.com/lompii/NetMeter/main/extras/{name}?t={}", bust()));
    v.push(format!("https://github.com/lompii/NetMeter/raw/main/extras/{name}"));
    v
}

/// Закрыть запущенную программу и открыть заново (после обновления).
pub fn restart(e: &Extra, path: &std::path::Path) {
    use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
    let lower = e.exe().to_lowercase();
    for (pid, _, name) in processes() {
        if name == lower {
            unsafe {
                let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
                if !h.is_null() {
                    TerminateProcess(h, 0);
                    windows_sys::Win32::Foundation::CloseHandle(h);
                }
            }
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(600));
    let _ = std::fs::remove_file(path.with_extension("old.exe"));
    shell_open(&path.display().to_string());
}

/// Скачать и установить (или обновить по пути `replace`) в фоне.
pub fn install(e: &'static Extra, replace: Option<PathBuf>) {
    if dl(e).running {
        return;
    }
    set_dl(e.key, |d| *d = Dl { running: true, update: replace.is_some(), ..Default::default() });
    std::thread::spawn(move || {
        let key = e.key;
        let mut last = String::new();
        // какую версию ждём (если уже знаем) — чтобы не поставить старый файл из кэша
        let want = LATEST.lock().unwrap().as_ref().and_then(|m| m.get(key)).and_then(|l| l.ver);
        let mut data = e.bundled().filter(|(v,_)| Some(*v) >= want).map(|(_,data)| data.to_vec());
        let remote = if data.is_none() { urls(&e.exe()) } else { Vec::new() };
        for u in remote {
            match crate::update::http_get(&u, |p| set_dl(key, |d| d.progress = p)) {
                Ok(b) if b.len() > 50_000 && b.starts_with(b"MZ") => {
                    let tmp = std::env::temp_dir().join(format!("{}-{}.exe", e.name, bust()));
                    let ver = std::fs::write(&tmp, &b).ok().and_then(|_| file_version(&tmp));
                    let _ = std::fs::remove_file(&tmp);
                    if let (Some(w), Some(v)) = (want, ver) {
                        if v < w {
                            last = format!("GitHub ещё отдаёт старую версию {} — попробуй через пару минут", ver_str(v));
                            continue;
                        }
                    }
                    data = Some(b);
                    break;
                }
                Ok(_) => last = "скачался не тот файл".into(),
                Err(er) => last = er,
            }
        }
        let res = data.ok_or(last).and_then(|b| {
            // обновляем на месте только exe; ярлык заменяем установкой в стандартную папку
            let path = match &replace {
                Some(p) if p.extension().map_or(false, |x| x.eq_ignore_ascii_case("exe")) => p.clone(),
                _ => e.install_path(),
            };
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir).map_err(|er| er.to_string())?;
            }
            // запущенный exe нельзя перезаписать, но можно переименовать
            let old = path.with_extension("old.exe");
            let _ = std::fs::remove_file(&old);
            // файл может ненадолго держать антивирус (проверяет свежий exe) — несколько попыток
            let mut moved = false;
            let mut last_err = None;
            for _ in 0..20 {
                if !path.exists() {
                    break;
                }
                match std::fs::rename(&path, &old) {
                    Ok(()) => {
                        moved = true;
                        break;
                    }
                    Err(er) => last_err = Some(er),
                }
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
            if path.exists() && !moved {
                let busy = last_err.as_ref().and_then(|e| e.raw_os_error()) == Some(32);
                return Err(if busy {
                    format!("файл {} занят другой программой. Закрой {} (значок в трее → «Выход»); если она запущена \
                             от имени администратора — закрой её там же. Ещё файл может держать антивирус: \
                             загляни в «Безопасность Windows» → «Журнал защиты».", e.exe(), e.title)
                } else {
                    last_err.map(|e| e.to_string()).unwrap_or_default()
                });
            }
            if let Err(er) = std::fs::write(&path, &b) {
                if moved {
                    let _ = std::fs::rename(&old, &path);
                }
                return Err(er.to_string());
            }
            let _ = std::fs::remove_file(&old);
            // ярлыки — как у NetMeter
            let target = path.display().to_string();
            let wd = path.parent().map(|p| p.display().to_string()).unwrap_or_default();
            if let Some(d) = desktop_dir() {
                make_shortcut(&d.join(format!("{}.lnk", e.title)), &target, "", &wd, Some((&target, 0)), e.title);
            }
            if let Some(s) = start_menu_dir() {
                make_shortcut(&s.join(format!("{}.lnk", e.title)), &target, "", &wd, Some((&target, 0)), e.title);
            }
            refresh_shell();
            Ok(path)
        });
        set_dl(key, |d| {
            d.running = false;
            match res {
                Ok(p) => {
                    d.progress = 1.0;
                    d.done = Some(p);
                }
                Err(er) => d.error = er,
            }
        });
    });
}

/// Удалить установленную программу (папку и ярлыки), если она не запущена.
pub fn uninstall(e: &Extra, path: &std::path::Path) -> Result<(), String> {
    if e.running() {
        return Err(format!("Сначала закрой {} (значок в трее → «Выход»).", e.title));
    }
    let home = e.install_path().parent().and_then(|p| p.parent()).map(|p| p.to_path_buf());
    match &home {
        // наша установка — вся папка программы (с настройками)
        Some(dir) if path.starts_with(dir) => {
            let _ = std::fs::remove_dir_all(dir);
        }
        // скачанная вручную — только сам файл
        _ if path.extension().map_or(false, |x| x.eq_ignore_ascii_case("exe")) => {
            let _ = std::fs::remove_file(path);
        }
        _ => {}
    }
    for d in [desktop_dir(), start_menu_dir()].into_iter().flatten() {
        let _ = std::fs::remove_file(d.join(format!("{}.lnk", e.title)));
    }
    autostart_off(e);
    refresh_shell();
    set_dl(e.key, |d| *d = Dl::default());
    Ok(())
}

fn autostart_off(e: &Extra) {
    reg_delete_value(windows_sys::Win32::System::Registry::HKEY_CURRENT_USER, RUN_KEY, e.name);
}

// ------------------------------------------------------------------ версии

/// Версия exe из его свойств, например (1, 4, 5). Для ярлыка — None.
pub fn file_version(p: &std::path::Path) -> Option<(u32, u32, u32)> {
    use windows_sys::Win32::Storage::FileSystem::*;
    if !p.extension().map_or(false, |e| e.eq_ignore_ascii_case("exe")) {
        return None;
    }
    let wp = w(&p.display().to_string());
    unsafe {
        let n = GetFileVersionInfoSizeW(wp.as_ptr(), std::ptr::null_mut());
        if n == 0 {
            return None;
        }
        let mut buf = vec![0u8; n as usize];
        if GetFileVersionInfoW(wp.as_ptr(), 0, n, buf.as_mut_ptr() as *mut _) == 0 {
            return None;
        }
        let mut info: *mut core::ffi::c_void = std::ptr::null_mut();
        let mut len = 0u32;
        let root = w("\\");
        if VerQueryValueW(buf.as_ptr() as *const _, root.as_ptr(), &mut info, &mut len) == 0 || info.is_null() {
            return None;
        }
        let fi = &*(info as *const VS_FIXEDFILEINFO);
        Some((fi.dwFileVersionMS >> 16, fi.dwFileVersionMS & 0xffff, fi.dwFileVersionLS >> 16))
    }
}

pub fn parse_ver(s: &str) -> Option<(u32, u32, u32)> {
    let mut it = s.trim().trim_start_matches('v').split('.').map(|x| x.trim().parse::<u32>().ok());
    Some((it.next()??, it.next().flatten().unwrap_or(0), it.next().flatten().unwrap_or(0)))
}

pub fn ver_str(v: (u32, u32, u32)) -> String {
    format!("{}.{}.{}", v.0, v.1, v.2)
}

#[derive(Clone, Default)]
struct Latest {
    ver: Option<(u32, u32, u32)>,
    busy: bool,
    at: Option<Instant>,
}

static LATEST: Mutex<Option<HashMap<&'static str, Latest>>> = Mutex::new(None);

/// Версия на GitHub (extras/<Имя>.version); проверяется в фоне не чаще раза в `every` секунд.
pub fn latest(e: &'static Extra, every: u64) -> Option<(u32, u32, u32)> {
    let mut g = LATEST.lock().unwrap();
    let m = g.get_or_insert_with(HashMap::new);
    let l = m.entry(e.key).or_default();
    if !l.busy && l.at.map_or(true, |t| t.elapsed().as_secs() >= every) {
        l.busy = true;
        l.at = Some(Instant::now());
        std::thread::spawn(move || {
            // версия — из последнего коммита (файлы по ссылке на main GitHub кэширует до 5 минут)
            let by_sha = head_sha().and_then(|sha| crate::net::https_get("raw.githubusercontent.com", &format!("/lompii/NetMeter/{sha}/extras/{}.version", e.name)))
                .and_then(|b| parse_ver(&String::from_utf8_lossy(&b)));
            let v = by_sha.or_else(|| crate::net::https_get("raw.githubusercontent.com", &format!("/lompii/NetMeter/main/extras/{}.version?t={}", e.name, bust()))
                .and_then(|b| parse_ver(&String::from_utf8_lossy(&b))));
            let mut g = LATEST.lock().unwrap();
            if let Some(l) = g.as_mut().and_then(|m| m.get_mut(e.key)) {
                if v.is_some() {
                    l.ver = v;
                }
                l.busy = false;
            }
        });
    }
    l.ver.max(e.bundled().map(|(version,_)| version))
}

// ------------------------------------------------------------------ страница в NetMeter

use crate::ui;

/// Общая часть страницы: не установлена — описание и «Установить»; установлена — запуск,
/// версия, обновление, удаление. Возвращает путь, если программа есть.
pub fn page(u: &mut ui::Ui, e: &'static Extra, about: &[&str], saved: &str) -> Option<PathBuf> {
    let d = dl(e);
    let found = e.find(saved);
    if found.is_none() || (d.running && !d.update) {
        u.section(e.title);
        for t in about {
            u.text(&format!("•  {}", crate::i18n::tr(t)), ui::FG);
            u.gap(2.0);
        }
        u.gap(10.0);
        if d.running {
            u.text(&format!("{} {:.0}%", crate::i18n::tr("Устанавливаю…"), d.progress * 100.0), ui::DIM);
            u.gap(4.0);
            u.progress(d.progress);
            return None;
        }
        if !d.error.is_empty() {
            u.text(&format!("{} {}", crate::i18n::tr("Не удалось скачать:"), d.error), ui::BAD);
            u.gap(6.0);
        }
        if let Some((v,_)) = e.bundled() {
            u.text(&format!("Версия {} входит в NetMeter",ver_str(v)),ui::GOOD);
            u.gap(5.);
        }
        if u.button("Установить в один клик", true) {
            install(e, None);
        }
        u.gap(4.0);
        u.text("Программа поставится в свою папку, появятся ярлыки на рабочем столе и в «Пуске».", ui::DIM);
        return None;
    }
    let path = found.unwrap();
    // остаток после обновления запущенной программы
    if !e.running() {
        let old = path.with_extension("old.exe");
        if old.exists() {
            let _ = std::fs::remove_file(old);
        }
    }
    let have = file_version(&path);
    // только что обновили — новая версия уже в файле, даже если GitHub ещё отдаёт старую цифру
    // открыли вкладку заново — сразу спросить GitHub о новой версии; пока вкладка открыта — раз в минуту
    {
        static SEEN: Mutex<Option<HashMap<&'static str, Instant>>> = Mutex::new(None);
        let mut g = SEEN.lock().unwrap();
        let m = g.get_or_insert_with(HashMap::new);
        let fresh = m.get(e.key).map_or(true, |t| t.elapsed().as_secs() > 5);
        m.insert(e.key, Instant::now());
        if fresh {
            if let Some(l) = LATEST.lock().unwrap().as_mut().and_then(|m| m.get_mut(e.key)) {
                if !l.busy {
                    l.at = None;
                }
            }
        }
    }
    let lat = latest(e, 60);
    u.section(e.title);
    let run = e.running();
    u.text(if run { "Запущена" } else { "Установлена, сейчас не запущена" }, if run { ui::GOOD } else { ui::DIM });
    u.gap(4.0);
    if d.done.is_some() && d.update {
        if run && path.with_extension("old.exe").exists() {
            u.text("Обновлено — новая версия включится после перезапуска.", ui::GOOD);
            u.gap(4.0);
            if u.button("Перезапустить сейчас", true) {
                restart(e, &path);
            }
        } else {
            u.text("Обновлено.", ui::GOOD);
        }
        u.gap(4.0);
    }
    if d.running {
        u.text(&format!("{} {:.0}%", crate::i18n::tr("Обновляю…"), d.progress * 100.0), ui::DIM);
        u.gap(4.0);
        u.progress(d.progress);
        u.gap(6.0);
    } else if let (Some(h), Some(l)) = (have, lat) {
        if l > h {
            u.text(&format!("{} {} → {}", crate::i18n::tr("Есть новая версия:"), ver_str(h), ver_str(l)), ui::FG);
            if !d.error.is_empty() {
                u.text(&format!("{} {}", crate::i18n::tr("Не удалось обновить:"), d.error), ui::BAD);
            }
            u.gap(4.0);
            if u.button("Обновить", true) {
                install(e, Some(path.clone()));
            }
            u.gap(8.0);
        }
    }
    u.row(|u| {
        if u.button(if run { "Показать" } else { "Запустить" }, !run) {
            shell_open(&path.display().to_string());
        }
        if u.button("Удалить", false)
            && ui::msg(u.hwnd, &format!("Удалить {}?", e.title), windows_sys::Win32::UI::WindowsAndMessaging::MB_YESNO) == 6
        {
            if let Err(er) = uninstall(e, &path) {
                ui::msg(u.hwnd, &er, 0);
            }
        }
    });
    u.gap(4.0);
    let vtxt = match have {
        Some(v) => format!("{}  ·  {} {}", path.display(), crate::i18n::tr("версия"), ver_str(v)),
        None => path.display().to_string(),
    };
    u.text(&vtxt, ui::DIM);
    Some(path)
}

// ---------------------------------------------------------------- горячие клавиши программ

const MOD_ALT: u64 = 1;
const MOD_CTRL: u64 = 2;
const MOD_SHIFT: u64 = 4;
const MOD_WIN: u64 = 8;

pub fn desk_settings(e:&Extra) -> serde_json::Value {
    std::env::var("LOCALAPPDATA").ok()
        .map(|l| PathBuf::from(l).join(e.name).join("data").join("settings.json"))
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn vk_name(vk: u64) -> String {
    match vk {
        0x70..=0x87 => format!("F{}", vk - 0x6f),
        0x30..=0x39 | 0x41..=0x5a => (vk as u8 as char).to_string(),
        0x60..=0x69 => format!("Num {}", vk - 0x60),
        0x20 => "Пробел".into(),
        0x2c => "PrintScreen".into(),
        0x13 => "Pause".into(),
        0x91 => "ScrollLock".into(),
        0x2d => "Insert".into(),
        0x2e => "Delete".into(),
        0x24 => "Home".into(),
        0x23 => "End".into(),
        0x21 => "PageUp".into(),
        0x22 => "PageDown".into(),
        0x25 => "←".into(),
        0x26 => "↑".into(),
        0x27 => "→".into(),
        0x28 => "↓".into(),
        0xbb => "+".into(),
        0xbd => "-".into(),
        0x6b => "Num +".into(),
        0x6d => "Num -".into(),
        0xc0 => "`".into(),
        _ => format!("#{vk}"),
    }
}

fn hk_name(mods: u64, vk: u64) -> String {
    let mut s = String::new();
    for (m, n) in [(MOD_CTRL, "Ctrl + "), (MOD_ALT, "Alt + "), (MOD_SHIFT, "Shift + "), (MOD_WIN, "Win + ")] {
        if mods & m != 0 {
            s.push_str(n);
        }
    }
    s + &vk_name(vk)
}

/// Горячие клавиши программы — как они сейчас заданы в ней самой, и кнопка «Изменить»:
/// откроет программу сразу на её горячих клавишах (там нажимаешь строку и новое сочетание).
/// `list`: (ключ в настройках программы, клавиша по умолчанию с Ctrl+Alt, что делает).
pub fn hotkeys(u: &mut ui::Ui, e: &Extra, path: &std::path::Path, list: &[(&str, u64, &str)]) {
    let cfg = desk_settings(e);
    u.section("Горячие клавиши");
    let mut open = false;
    for (key, def, what) in list {
        let v = &cfg[*key];
        let name = match (v["m"].as_u64(), v["k"].as_u64()) {
            (Some(m), Some(k)) if k > 0 => hk_name(m, k),
            _ => hk_name(MOD_CTRL | MOD_ALT, *def),
        };
        if u.list_row(&name, what, ui::FG, false) {
            open = true;
        }
    }
    u.gap(6.0);
    if u.button("Изменить клавиши", false) {
        open = true;
    }
    u.gap(2.0);
    u.text("Откроется сама программа на списке клавиш: нажми строку и новое сочетание (Esc — отмена).", ui::DIM);
    if open {
        unsafe {
            windows_sys::Win32::UI::Shell::ShellExecuteW(std::ptr::null_mut(), crate::util::w("open").as_ptr(),
                crate::util::w(&path.display().to_string()).as_ptr(), crate::util::w("--keys").as_ptr(),
                std::ptr::null(), 1);
        }
    }
}
