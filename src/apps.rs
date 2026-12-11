//! Трафик по программам: кто съел интернет (Steam, браузер, Discord…).
//! Сетевые события Windows (ETW Kernel-Network: TCP и UDP, IPv4 и IPv6) с размером пакета и PID.
//! Байты копятся по программам за каждый день в %APPDATA%\NetMeter\apps.json. Нужны права администратора.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Instant;

use serde_json::{json, Map, Value};
use windows_sys::core::GUID;
use windows_sys::Win32::System::Diagnostics::Etw::*;

use crate::store::{load_json, save_json};
use crate::ui;
use crate::util::*;
use crate::{with_app, App};

const KERNEL_NETWORK: GUID = GUID::from_u128(0x7dd42a49_5329_4832_8dfd_43d979153a88);
const SESSION: &str = "NetMeterApps";

/// pid -> (принято, отправлено) с прошлого сбора
static ACC: Mutex<Option<HashMap<u32, (u64, u64)>>> = Mutex::new(None);
/// (UDP?, локальный порт) -> pid: узнаём по отправке. Windows у многих UDP-пакетов на приёме
/// (игры: GTA 5 / RAGE MP, звонки) пишет вместо программы «систему» — по порту находим настоящую.
static PORTS: Mutex<Option<HashMap<(bool, u16), u32>>> = Mutex::new(None);

unsafe extern "system" fn on_event(rec: *mut EVENT_RECORD) {
    let r = &*rec;
    let id = r.EventHeader.EventDescriptor.Id;
    // 10/11 TCP v4 отправка/приём, 26/27 TCP v6, 42/43 UDP v4, 58/59 UDP v6
    let udp = matches!(id, 42 | 43 | 58 | 59);
    let (recv, v6) = match id {
        10 | 42 => (false, false),
        11 | 43 => (true, false),
        26 | 58 => (false, true),
        27 | 59 => (true, true),
        _ => return,
    };
    let need = if v6 { 40 } else { 16 };
    if r.UserData.is_null() || (r.UserDataLength as usize) < need {
        return;
    }
    let b = std::slice::from_raw_parts(r.UserData as *const u8, r.UserDataLength as usize);
    let mut pid = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    // порты: после двух адресов — порт получателя и порт отправителя
    let po = if v6 { 40 } else { 16 };
    let ports = if b.len() >= po + 4 {
        Some((u16::from_be_bytes([b[po], b[po + 1]]), u16::from_be_bytes([b[po + 2], b[po + 3]])))
    } else {
        None
    };
    let sys = |p: u32| p == 0 || p == 4;
    if !recv {
        // отправка идёт из самой программы — если в данных «система», берём процесс из заголовка
        if sys(pid) && !sys(r.EventHeader.ProcessId) {
            pid = r.EventHeader.ProcessId;
        }
        if let (Some((_, sport)), false) = (ports, sys(pid)) {
            if let Ok(mut g) = PORTS.lock() {
                let m = g.get_or_insert_with(HashMap::new);
                if m.len() > 20000 {
                    m.clear();
                }
                m.insert((udp, sport), pid);
            }
        }
    } else if sys(pid) {
        if let (Some((dport, sport)), Ok(g)) = (ports, PORTS.lock()) {
            if let Some(m) = g.as_ref() {
                if let Some(p) = m.get(&(udp, dport)).or_else(|| m.get(&(udp, sport))) {
                    pid = *p;
                }
            }
        }
    }
    let size = u32::from_le_bytes([b[4], b[5], b[6], b[7]]) as u64;
    // локальный трафик внутри ПК (127.0.0.1, ::1) — не интернет
    let loopback = if v6 {
        b[8..23].iter().all(|x| *x == 0) && b[23] == 1
    } else {
        b[8] == 127
    };
    if loopback || size == 0 {
        return;
    }
    if let Ok(mut g) = ACC.lock() {
        let e = g.get_or_insert_with(HashMap::new).entry(pid).or_insert((0, 0));
        if recv {
            e.0 += size;
        } else {
            e.1 += size;
        }
    }
}

fn trace_props(name: &[u16]) -> Vec<u64> {
    let sz = std::mem::size_of::<EVENT_TRACE_PROPERTIES>() + name.len() * 2 + 64;
    let mut buf = vec![0u64; sz / 8 + 1];
    unsafe {
        let p = &mut *(buf.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES);
        p.Wnode.BufferSize = sz as u32;
        p.Wnode.Flags = 0x0002_0000; // WNODE_FLAG_TRACED_GUID
        p.Wnode.ClientContext = 1;
        p.LogFileMode = 0x0000_0100; // EVENT_TRACE_REAL_TIME_MODE
        p.BufferSize = 64; // КБ — с запасом под быстрые загрузки
        p.MinimumBuffers = 16;
        p.MaximumBuffers = 64;
        p.LoggerNameOffset = std::mem::size_of::<EVENT_TRACE_PROPERTIES>() as u32;
    }
    buf
}

/// Остановить сессию (при выходе и перед новым запуском — сессии Windows переживают процесс).
pub fn stop() {
    let name = w(SESSION);
    let mut props = trace_props(&name);
    unsafe {
        ControlTraceW(CONTROLTRACE_HANDLE { Value: 0 }, name.as_ptr(), props.as_mut_ptr() as *mut _, 1);
    }
}

fn start() -> Result<(), String> {
    stop();
    let mut name = w(SESSION);
    unsafe {
        let mut props = trace_props(&name);
        let mut h = CONTROLTRACE_HANDLE { Value: 0 };
        let e = StartTraceW(&mut h, name.as_ptr(), props.as_mut_ptr() as *mut _);
        if e != 0 {
            return Err(if e == 5 { "нужен запуск от имени администратора".into() } else { format!("ETW {e}") });
        }
        let e = EnableTraceEx2(h, &KERNEL_NETWORK, 1, 5, 0x30 /* IPv4 | IPv6 */, 0, 0, std::ptr::null());
        if e != 0 {
            stop();
            return Err(format!("ETW {e}"));
        }
        let mut lf: EVENT_TRACE_LOGFILEW = std::mem::zeroed();
        lf.LoggerName = name.as_mut_ptr();
        lf.Anonymous1.ProcessTraceMode = 0x0000_0100 | 0x1000_0000; // REAL_TIME | EVENT_RECORD
        lf.Anonymous2.EventRecordCallback = Some(on_event);
        let th = OpenTraceW(&mut lf);
        if th.Value == u64::MAX {
            stop();
            return Err("OpenTrace".into());
        }
        let tv = th.Value;
        std::thread::spawn(move || {
            let th = PROCESSTRACE_HANDLE { Value: tv };
            ProcessTrace(&th, 1, std::ptr::null(), std::ptr::null());
        });
    }
    Ok(())
}

pub struct Apps {
    /// день -> программа -> [принято, отправлено]
    data: Map<String, Value>,
    names: HashMap<u32, String>,
    pub status: String,
    started: bool,
    last_save: Option<Instant>,
}

impl Apps {
    pub fn status_or(&self, d: &str) -> String {
        if self.status.is_empty() { d.to_string() } else { self.status.clone() }
    }
}

impl Default for Apps {
    fn default() -> Self {
        let data = match load_json(&data_dir().join("apps.json")) {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        Apps { data, names: HashMap::new(), status: String::new(), started: false, last_save: None }
    }
}

/// Красивое имя программы: steam.exe → Steam, известные — по-человечески.
pub fn pretty(exe: &str) -> String {
    let known = [("?", "Закрытые программы"), ("java.exe", "Java (Minecraft и др.)"), ("javaw.exe", "Java (Minecraft и др.)"),
                 ("claude.exe", "Claude"), ("tailscaled.exe", "Tailscale"), ("tailscale-ipn.exe", "Tailscale"),
                 ("sunshine.exe", "Sunshine (стрим ПК)"), ("msedgewebview2.exe", "Встроенный браузер Windows (WebView)"),
                 ("gamingservices.exe", "Xbox — игровые службы"), ("onedrive.sync.service.exe", "OneDrive"),
                 ("nvcontainer.exe", "NVIDIA"), ("nvidia overlay.exe", "NVIDIA Overlay"), ("netmeter.exe", "NetMeter"),
                 ("zapretdesk.exe", "Zapret Desk"), ("replaydesk.exe", "Replay Desk"), ("translatedesk.exe", "Translate Desk"),
                 ("boostdesk.exe", "Boost Desk"), ("sounddesk.exe", "Sound Desk"), ("rvcontrolsvc.exe", "Radmin VPN"),
                 ("winws.exe", "Zapret (обход)"), ("winws2.exe", "Zapret 2 (обход)"), ("searchhost.exe", "Поиск Windows"),
                 ("wuauclt.exe", "Обновления Windows"), ("mobsync.exe", "Синхронизация Windows"),
                 ("lghub_updater.exe", "Logitech G HUB"), ("epicwebhelper.exe", "Epic Games (браузер)"),
                 ("rockstarservice.exe", "Rockstar"), ("launcher.exe", "Лаунчер"), ("socialclubhelper.exe", "Rockstar Social Club"),
                 ("playgtav.exe", "GTA 5"), ("ragemp_v.exe", "RAGE MP"), ("ragemp_game_ui.exe", "RAGE MP"),
                 ("steam.exe", "Steam"), ("steamwebhelper.exe", "Steam (браузер)"), ("chrome.exe", "Google Chrome"),
                 ("msedge.exe", "Microsoft Edge"), ("firefox.exe", "Firefox"), ("browser.exe", "Яндекс Браузер"),
                 ("opera.exe", "Opera"), ("discord.exe", "Discord"), ("telegram.exe", "Telegram"),
                 ("cs2.exe", "Counter-Strike 2"), ("gta5.exe", "GTA 5"), ("gta5_enhanced.exe", "GTA 5 Enhanced"),
                 ("ragemp_v.exe", "RAGE MP"), ("svchost.exe", "Службы Windows"), ("system", "Windows (система)"),
                 ("epicgameslauncher.exe", "Epic Games"), ("battle.net.exe", "Battle.net"),
                 ("qbittorrent.exe", "qBittorrent"), ("utorrent.exe", "uTorrent"), ("obs64.exe", "OBS"),
                 ("spotify.exe", "Spotify"), ("onedrive.exe", "OneDrive"), ("msmpeng.exe", "Защитник Windows")];
    if let Some((_, n)) = known.iter().find(|(e, _)| *e == exe) {
        return n.to_string();
    }
    let base = exe.trim_end_matches(".exe");
    let mut c = base.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

impl App {
    /// Раз в секунду: запустить подсчёт (если можно) и разнести накопленные байты по программам.
    pub fn apps_tick(&mut self) {
        if !self.apps.started {
            self.apps.started = true;
            self.apps.status = if !is_admin() {
                "Для подсчёта по программам нужен запуск от имени администратора.".into()
            } else {
                match start() {
                    Ok(()) => String::new(),
                    Err(e) => {
                        log(&format!("трафик по программам: {e}"));
                        e
                    }
                }
            };
        }
        let Some(acc) = ACC.lock().ok().and_then(|mut g| g.take()) else { return };
        if acc.is_empty() {
            return;
        }
        if acc.keys().any(|p| !self.apps.names.contains_key(p)) {
            self.apps.names = processes().into_iter().map(|(pid, _, n)| (pid, n)).collect();
            self.apps.names.insert(4, "system".into());
        }
        let day = today().iso();
        let dm = self.apps.data.entry(day).or_insert_with(|| json!({})).as_object_mut().cloned().unwrap_or_default();
        let mut dm = dm;
        for (pid, (rx, tx)) in acc {
            let name = self.apps.names.get(&pid).cloned().unwrap_or_else(|| if pid == 0 { "system".into() } else { "?".into() });
            let cur = dm.get(&name).and_then(|v| v.as_array()).map(|a| {
                (a.first().and_then(|x| x.as_f64()).unwrap_or(0.0), a.get(1).and_then(|x| x.as_f64()).unwrap_or(0.0))
            }).unwrap_or((0.0, 0.0));
            dm.insert(name, json!([cur.0 + rx as f64, cur.1 + tx as f64]));
        }
        self.apps.data.insert(today().iso(), Value::Object(dm));
        if self.apps.last_save.map_or(true, |t| t.elapsed().as_secs() >= 30) {
            self.apps_save();
        }
    }

    pub fn apps_save(&mut self) {
        // храним 62 дня
        let mut days: Vec<String> = self.apps.data.keys().cloned().collect();
        days.sort();
        while days.len() > 62 {
            self.apps.data.remove(&days.remove(0));
        }
        save_json(&data_dir().join("apps.json"), &Value::Object(self.apps.data.clone()));
        self.apps.last_save = Some(Instant::now());
    }

    /// Сумма по программам за дни, подходящие под `pred`, по убыванию.
    pub(crate) fn apps_sum(&self, pred: impl Fn(&str) -> bool) -> Vec<(String, f64, f64)> {
        let mut m: HashMap<String, (f64, f64)> = HashMap::new();
        for (day, v) in &self.apps.data {
            if !pred(day) {
                continue;
            }
            for (name, a) in v.as_object().into_iter().flatten() {
                let a = a.as_array();
                let e = m.entry(name.clone()).or_insert((0.0, 0.0));
                e.0 += a.and_then(|a| a.first()).and_then(|x| x.as_f64()).unwrap_or(0.0);
                e.1 += a.and_then(|a| a.get(1)).and_then(|x| x.as_f64()).unwrap_or(0.0);
            }
        }
        let mut v: Vec<(String, f64, f64)> = m.into_iter().map(|(k, (a, b))| (k, a, b)).collect();
        v.sort_by(|a, b| (b.1 + b.2).partial_cmp(&(a.1 + a.2)).unwrap());
        v
    }
}

/// Окно «Трафик по программам».
pub fn open_window() {
    if !crate::style::is_old() {
        crate::mainwin::open(crate::mainwin::P_APPS);
        return;
    }
    let mut period = 0usize;
    ui::open("Трафик по программам", 520.0, 1000, Box::new(move |u| {
        if !page(u, &mut period) {
            return true;
        }
        u.gap(14.0);
        let mut keep = true;
        u.row(|u| {
            if u.button("Закрыть", true) {
                keep = false;
            }
        });
        keep
    }));
}

/// Содержимое «Трафик по программам». false — данных сейчас нет (кадр пропущен).
const UNKNOWN: &str = "Не определено";

/// Больше → меньше (false) или меньше → больше (true). Запоминается, пока NetMeter открыт.
static LEAST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn page(u: &mut ui::Ui, period: &mut usize) -> bool {
    use std::sync::atomic::Ordering::Relaxed;
    let period_v = *period;
    let Some((mut rows, status, (all_rx, all_tx))) = with_app(|a| {
        let d = today();
        let (day, yest, ym) = (d.iso(), crate::stats::add_days_pub(d, -1).iso(), d.ym());
        let week: Vec<String> = (0..7).map(|i| crate::stats::add_days_pub(d, -i).iso()).collect();
        let pred = |k: &str| match period_v {
            0 => k == day,
            1 => k == yest,
            2 => week.iter().any(|w| w == k),
            _ => k.starts_with(&ym),
        };
        // весь трафик через сетевую карту за период: (скачано, отдано)
        let mut all = (0.0, 0.0);
        for (k, d) in a.usage.v["days"].as_object().into_iter().flatten() {
            if pred(k) {
                all.0 += d.get(0).and_then(|x| x.as_f64()).unwrap_or(0.0);
                all.1 += d.get(1).and_then(|x| x.as_f64()).unwrap_or(0.0);
            }
        }
        (a.apps_sum(&pred), a.apps.status.clone(), all)
    }) else { u.skip(); return false };
    if let Some(i) = u.choice(&["Сегодня", "Вчера", "7 дней", "Этот месяц"], Some(period_v)) {
        *period = i;
    }
    u.gap(6.0);
    let least = LEAST.load(Relaxed);
    if let Some(i) = u.choice(&["Больше всего", "Меньше всего"], Some(least as usize)) {
        LEAST.store(i == 1, Relaxed);
    }
    u.gap(10.0);
    if !status.is_empty() {
        u.text(&status, ui::BAD);
        u.gap(6.0);
    }
    // одна цифра на программу: сколько всего (скачала + отдала); несколько exe одной программы — вместе;
    // мелочь до 100 КБ не показываем
    let mut merged: Vec<(String, f64, f64)> = Vec::new();
    for (n, rx, tx) in rows.drain(..) {
        let p = pretty(&n);
        match merged.iter_mut().find(|m| m.0 == p) {
            Some(m) => { m.1 += rx; m.2 += tx; }
            None => merged.push((p, rx, tx)),
        }
    }
    rows = merged;
    rows.retain(|r| r.1 + r.2 >= 100.0 * 1024.0);
    // то, что Windows не привязала к программе, — тоже строкой, чтобы всё сходилось с «Всего»
    let known: f64 = rows.iter().map(|r| r.1 + r.2).sum();
    let unknown = (all_rx + all_tx) - known;
    if unknown >= 1048576.0 {
        rows.push((UNKNOWN.to_string(), unknown, 0.0));
    }
    rows.sort_by(|a, b| (b.1 + b.2).partial_cmp(&(a.1 + a.2)).unwrap());
    let sum: f64 = rows.iter().map(|r| r.1 + r.2).sum();
    let top = rows.iter().map(|r| r.1 + r.2).fold(0.0, f64::max);
    if LEAST.load(Relaxed) {
        rows.reverse();
    }
    // сверху — сколько всего съел интернет за период (по сетевой карте, как в лимите трафика)
    let all = (all_rx + all_tx).max(sum);
    let per = ["за сегодня", "за вчера", "за 7 дней", "за этот месяц"][period_v.min(3)];
    u.text_f(&format!("Всего {per}: {}", fmt_size(all)), ui::FG, ui::Font::Big);
    u.gap(2.0);
    u.text("всё вместе — и что скачал, и что отправил", ui::DIM);
    u.gap(10.0);
    if rows.is_empty() {
        u.text("По программам пока нет данных — NetMeter считает их с момента запуска.", ui::DIM);
        return true;
    }
    u.text("Кто сколько съел (полоска — по сравнению с самой «прожорливой», проценты — доля от всего):", ui::DIM);
    u.gap(6.0);
    for (name, rx, tx) in &rows {
        let t = rx + tx;
        let pct = 100.0 * t / all.max(1.0);
        let p = if pct >= 1.0 { format!("{pct:.0}%") } else { "<1%".to_string() };
        u.bar_row(name, &fmt_size(t), &p, t / top.max(1.0));
    }
    if rows.iter().any(|r| r.0 == UNKNOWN) {
        u.gap(6.0);
        u.text(&format!("«{UNKNOWN}» — Windows не сказала, чей это трафик, или NetMeter в это время был закрыт."), ui::DIM);
    }
    true
}
