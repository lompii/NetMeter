//! Трафик по программам: кто съел интернет (Steam, браузер, Discord…).
//! Сетевые события Windows (ETW Kernel-Network: TCP и UDP, IPv4 и IPv6) с размером пакета и PID.
//! Байты копятся по программам за каждый день в %APPDATA%\NetMeter\apps.json. Нужны права администратора.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Mutex;
use std::thread::JoinHandle;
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
// Не путать одноимённые порты разных узлов, старые соединения и разные протоколы.
type Flow = (bool, SocketAddr, SocketAddr);
type Owners = HashMap<Flow, (u32, Instant)>;
static PORTS: Mutex<Option<Owners>> = Mutex::new(None);

fn owner(owners: &mut Owners, flow: Flow, recv: bool, pid: u32, now: Instant) -> u32 {
    let system = matches!(pid, 0 | 4 | u32::MAX);
    if recv && system {
        if let Some(&(p, seen)) = owners.get(&flow) {
            if now.duration_since(seen).as_secs() < 60 {
                return p;
            }
        }
    } else if !system {
        if owners.len() >= 20000 {
            owners.retain(|_, (_, seen)| now.duration_since(*seen).as_secs() < 60);
            if owners.len() >= 20000 {
                owners.clear();
            }
        }
        owners.insert(flow, (pid, now));
    }
    if system { 4 } else { pid }
}

fn endpoint(b: &[u8], port: &[u8]) -> SocketAddr {
    let ip = if b.len() == 16 {
        let v6 = std::net::Ipv6Addr::from(<[u8; 16]>::try_from(b).unwrap());
        v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(IpAddr::V6(v6))
    } else {
        IpAddr::from([b[0], b[1], b[2], b[3]])
    };
    SocketAddr::new(ip, u16::from_be_bytes([port[0], port[1]]))
}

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
    let po = if v6 { 40 } else { 16 };
    if r.UserData.is_null() || (r.UserDataLength as usize) < po + 4 {
        return;
    }
    let b = std::slice::from_raw_parts(r.UserData as *const u8, r.UserDataLength as usize);
    let mut pid = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let size = u32::from_le_bytes([b[4], b[5], b[6], b[7]]) as u64;
    let mid = (8 + po) / 2;
    let dst = endpoint(&b[8..mid], &b[po..]);
    let src = endpoint(&b[mid..po], &b[po + 2..]);
    if size == 0 || src.ip().is_loopback() || dst.ip().is_loopback() || src.ip() == dst.ip() {
        return;
    }
    if !recv && matches!(pid, 0 | 4 | u32::MAX) {
        pid = r.EventHeader.ProcessId;
    }
    let flow = if recv { (udp, dst, src) } else { (udp, src, dst) };
    if let Ok(mut g) = PORTS.lock() {
        pid = owner(g.get_or_insert_with(HashMap::new), flow, recv, pid, Instant::now());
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

fn start() -> Result<JoinHandle<()>, String> {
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
        Ok(std::thread::spawn(move || {
            let th = PROCESSTRACE_HANDLE { Value: tv };
            let code = ProcessTrace(&th, 1, std::ptr::null(), std::ptr::null());
            CloseTrace(th);
            if code != 0 {
                log(&format!("ProcessTrace завершён, код {code}"));
            }
        }))
    }
}

pub struct Apps {
    /// день -> программа -> [принято, отправлено]
    data: Map<String, Value>,
    names: HashMap<u32, String>,
    pub status: String,
    worker: Option<JoinHandle<()>>,
    last_try: Option<Instant>,
    last_names: Option<Instant>,
    last_save: Option<Instant>,
    history: crate::history::History,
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
        Apps { data, names: HashMap::new(), status: String::new(), worker: None, last_try: None, last_names: None, last_save: None, history: Default::default() }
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
                 ("sounddesk.exe", "Sound Desk"), ("rvcontrolsvc.exe", "Radmin VPN"),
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
        if self.apps.last_try.is_none() {
            let reset = self.usage.v["reset_time"].as_i64().unwrap_or(0);
            self.apps.history.lookup(0, reset);
        }
        if self.apps.worker.as_ref().is_some_and(|w| w.is_finished()) {
            self.apps.worker = None;
            self.apps.status = "Сбор прерван. Повторный запуск через несколько секунд.".into();
        }
        if self.apps.worker.is_none() && self.apps.last_try.map_or(true, |t| t.elapsed().as_secs() >= 10) {
            self.apps.last_try = Some(Instant::now());
            self.apps.status = if !is_admin() {
                "Для учёта NetMeter в реальном времени нужны права администратора.".into()
            } else {
                if let Ok(mut g) = PORTS.lock() { *g = None; }
                match start() {
                    Ok(worker) => {
                        self.apps.worker = Some(worker);
                        String::new()
                    }
                    Err(e) => {
                        log(&format!("трафик по программам: {e}"));
                        e
                    }
                }
            };
        }
        if self.apps_collect() && self.apps.last_save.map_or(true, |t| t.elapsed().as_secs() >= 5) {
            self.apps_save();
        }
    }

    /// Собрать уже доставленные события, включая последний буфер перед выходом.
    pub fn apps_collect(&mut self) -> bool {
        let Some(acc) = ACC.lock().ok().and_then(|mut g| g.take()) else { return false };
        if acc.is_empty() {
            return false;
        }
        if self.apps.last_names.map_or(true, |t| t.elapsed().as_secs() >= 5)
            || acc.keys().any(|p| !self.apps.names.contains_key(p)) {
            self.apps.last_names = Some(Instant::now());
            self.apps.names = processes().into_iter().map(|(pid, _, n)| (pid, n)).collect();
            self.apps.names.insert(4, "system".into());
        }
        let day = today().iso();
        let bucket = self.apps.data.entry(day).or_insert_with(|| json!({}));
        if !bucket.is_object() { *bucket = json!({}); }
        let dm = bucket.as_object_mut().unwrap();
        for (pid, (rx, tx)) in acc {
            let name = self.apps.names.get(&pid).cloned().unwrap_or_else(|| if pid == 0 { "system".into() } else { "?".into() });
            let cur = dm.get(&name).and_then(|v| v.as_array()).map(|a| {
                (a.first().and_then(|x| x.as_f64()).unwrap_or(0.0), a.get(1).and_then(|x| x.as_f64()).unwrap_or(0.0))
            }).unwrap_or((0.0, 0.0));
            dm.insert(name, json!([cur.0 + rx as f64, cur.1 + tx as f64]));
        }
        true
    }

    pub fn apps_finish(&mut self) {
        if let Some(worker) = self.apps.worker.take() {
            stop();
            for _ in 0..25 {
                if worker.is_finished() { break; }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        self.apps_collect();
        self.apps_save();
    }

    pub fn reset_apps(&mut self) {
        if let Ok(mut g) = ACC.lock() { *g = None; }
        self.apps.data.clear();
        self.apps_save();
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

    /// Один источник на весь период. Записи Windows уже содержат часть событий NetMeter.
    pub(crate) fn app_report(&self, period: usize, prefer_windows: bool, pred: impl Fn(&str) -> bool) -> crate::history::Report {
        if prefer_windows {
            let reset = self.usage.v["reset_time"].as_i64().unwrap_or(0);
            if let Some(report) = self.apps.history.lookup(period, reset) {
                return report;
            }
        }
        let mut m: HashMap<String, (f64, f64)> = HashMap::new();
        for (day, v) in &self.apps.data {
            if !pred(day) {
                continue;
            }
            for (name, a) in v.as_object().into_iter().flatten() {
                let a = a.as_array();
                let e = m.entry(if name == "?" { String::new() } else { pretty(name) }).or_default();
                e.0 += a.and_then(|a| a.first()).and_then(|x| x.as_f64()).unwrap_or(0.0);
                e.1 += a.and_then(|a| a.get(1)).and_then(|x| x.as_f64()).unwrap_or(0.0);
            }
        }
        crate::history::Report::from_map(m, false)
    }
}

/// Окно «Трафик по программам».
pub fn open_window() {
    crate::mainwin::open(crate::mainwin::P_APPS);
}

fn volume(rx: f64, tx: f64, direction: usize) -> f64 {
    match direction { 1 => rx, 2 => tx, _ => rx + tx }
}

pub(crate) fn share(bytes: f64, total: f64) -> String {
    let pct = 100.0 * bytes / total.max(1.0);
    if pct < 1.0 { "<1%".into() } else { format!("{pct:.0}%") }
}

/// Больше → меньше (false) или меньше → больше (true). Запоминается, пока NetMeter открыт.
static LEAST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

static DIRECTION: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static LIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn page(u: &mut ui::Ui, period: &mut usize) -> bool {
    use std::sync::atomic::Ordering::Relaxed;
    if let Some(i) = u.choice(&["Сегодня", "Вчера", "7 дней", "Этот месяц"], Some(*period)) {
        *period = i;
    }
    let period_v = *period;
    u.gap(6.0);
    if let Some(i) = u.choice(&["Журнал Windows", "Учёт NetMeter"], Some(LIVE.load(Relaxed) as usize)) {
        LIVE.store(i == 1, Relaxed);
    }
    let live = LIVE.load(Relaxed);
    u.gap(6.0);
    if let Some(i) = u.choice(&["Всего", "Получено", "Отправлено"], Some(DIRECTION.load(Relaxed))) {
        DIRECTION.store(i, Relaxed);
    }
    let dir = DIRECTION.load(Relaxed);
    let Some((report, status, (all_rx, all_tx))) = with_app(|a| {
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
        (a.app_report(period_v, !live, &pred), a.apps.status.clone(), all)
    }) else { u.skip(); return false };
    u.gap(6.0);
    let least = LEAST.load(Relaxed);
    if let Some(i) = u.choice(&["Больше всего", "Меньше всего"], Some(least as usize)) {
        LEAST.store(i == 1, Relaxed);
    }
    u.gap(10.0);
    if !report.windows && !status.is_empty() {
        u.text(&status, ui::BAD);
        if !is_admin() {
            u.row(|u| {
                if u.button("Запустить от администратора", true) {
                    crate::settings::ask_admin(u.hwnd, "Для сбора трафика в реальном времени нужны права администратора.");
                }
            });
        }
        u.gap(6.0);
    }
    let (rx, tx) = report.named();
    let total = volume(rx, tx, dir);
    let unnamed = volume(report.unnamed.0, report.unnamed.1, dir);
    let mut rows = report.rows;
    rows.retain(|r| volume(r.1, r.2, dir) > 0.);
    rows.sort_by(|a, b| volume(b.1, b.2, dir).total_cmp(&volume(a.1, a.2, dir)));
    let top = rows.first().map_or(1., |r| volume(r.1, r.2, dir));
    if LEAST.load(Relaxed) { rows.reverse(); }
    let per = ["за сегодня", "за вчера", "за 7 дней", "за этот месяц"][period_v.min(3)];
    let label = ["Программы", "Получено программами", "Отправлено программами"][dir];
    u.text_f(&format!("{label} {per} · {}", fmt_size(total)), ui::FG, ui::Font::Big);
    u.gap(2.0);
    if !report.windows && !live {
        u.text("Журнал Windows пока недоступен. Показаны замеры NetMeter.", ui::DIM);
    }
    u.text(&format!("Сетевая карта · получено {} · отправлено {}", fmt_size(all_rx), fmt_size(all_tx)), ui::DIM);
    if unnamed > 0.0 {
        u.text(&format!("Осталось без подписи программы · {}. В доли не входит.", fmt_size(unnamed)), ui::DIM);
    }
    if rows.is_empty() {
        u.text("За этот период нет записей с именами программ.", ui::DIM);
        return true;
    }
    u.text(if report.windows {
        "Доли среди программ по данным Windows. Журнал обновляется с задержкой."
    } else {
        "Доли среди программ за время работы счётчика NetMeter."
    }, ui::DIM);
    u.gap(6.0);
    for (name, rx, tx) in &rows {
        let t = volume(*rx, *tx, dir);
        u.bar_row(name, &fmt_size(t), &share(t, total), t / top);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies_require_matching_peer_and_recent_port_owner() {
        let mut m = Owners::new();
        let t = Instant::now();
        let local = "192.0.2.1:50000".parse().unwrap();
        let peer = "198.51.100.1:443".parse().unwrap();
        let other = "198.51.100.2:443".parse().unwrap();
        let f = (true, local, peer);
        assert_eq!(owner(&mut m, f, false, 111, t), 111);
        assert_eq!(owner(&mut m, f, true, 4, t), 111);
        assert_eq!(owner(&mut m, (false, local, peer), true, 4, t), 4);
        assert_eq!(owner(&mut m, (true, local, other), true, 4, t), 4);
        assert_eq!(owner(&mut m, (true, peer, local), true, 4, t), 4);
        assert_eq!(owner(&mut m, f, true, 4, t + std::time::Duration::from_secs(61)), 4);
        assert_eq!(owner(&mut m, f, false, 222, t), 222);
        assert_eq!(owner(&mut m, f, true, 0, t), 222);
    }

    #[test]
    fn synthetic_network_events_exclude_loopback() {
        let mut record: EVENT_RECORD = unsafe { std::mem::zeroed() };
        let mut buf = [0u8; 20];
        buf[..4].copy_from_slice(&321u32.to_le_bytes());
        buf[4..8].copy_from_slice(&128u32.to_le_bytes());
        buf[8..12].copy_from_slice(&[198, 51, 100, 1]);
        buf[12..16].copy_from_slice(&[192, 0, 2, 1]);
        buf[16..20].copy_from_slice(&[1, 187, 195, 80]);
        record.UserData = buf.as_mut_ptr().cast();
        record.UserDataLength = buf.len() as u16;
        record.EventHeader.EventDescriptor.Id = 42;
        unsafe { on_event(&mut record); }
        record.EventHeader.EventDescriptor.Id = 43;
        buf[..4].copy_from_slice(&4u32.to_le_bytes());
        buf[8..16].rotate_left(4);
        buf[16..].rotate_left(2);
        unsafe { on_event(&mut record); }
        buf[12] = 127;
        record.UserData = buf.as_mut_ptr().cast();
        unsafe { on_event(&mut record); }
        let acc = ACC.lock().unwrap().take().unwrap();
        assert_eq!(acc, HashMap::from([(321, (128, 128))]));
        let mapped = std::net::Ipv4Addr::LOCALHOST.to_ipv6_mapped();
        assert!(endpoint(&mapped.octets(), &[0, 1]).ip().is_loopback());
    }

    #[test]
    fn small_flows_and_direction() {
        assert_eq!(volume(15., 12., 0), 27.);
        assert_eq!(volume(15., 12., 1), 15.);
        assert_eq!(volume(15., 12., 2), 12.);
        assert_eq!(share(1., 1000.), "<1%");
        assert_eq!(share(15., 60.), "25%");
    }
}
