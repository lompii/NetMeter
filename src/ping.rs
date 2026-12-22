//! Пинг в фоне: основная цель (регион CS2 / свой адрес) и все регионы CS2 для меню.

use std::collections::{HashMap, VecDeque};
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::net::{https_get, resolve, Pinger};
use crate::store::{load_json, save_json};
use crate::util::{data_dir, log};

pub const CS2_REGIONS: &[(&str, &str)] = &[
    ("sto", "Стокгольм"), ("sto2", "Стокгольм 2"), ("hel", "Хельсинки"), ("waw", "Варшава"),
    ("fra", "Франкфурт"), ("vie", "Вена"), ("ams", "Амстердам"), ("lhr", "Лондон"), ("par", "Париж"),
    ("mad", "Мадрид"), ("dxb", "Дубай"), ("ist", "Стамбул"),
];
pub const STAT_REGIONS: &[&str] = &["sto", "sto2", "hel", "waw", "ams", "fra", "vie", "par"];
/// Регионы без своих релеев Valve (серверы у Hetzner) — пингуем сам дата-центр.
pub const RELAYLESS: &[(&str, &str)] = &[("hel", "hel1-speed.hetzner.com"), ("fsn", "fsn1-speed.hetzner.com")];

/// Префикс отмечает поправку пользователя или участок маршрута по данным Steam.
pub fn reading(ms: f64, offset: f64) -> String {
    let prefix = if offset != 0.0 { "≈" } else { "" };
    if ms < 1.0 { format!("{prefix}<1") } else { format!("{prefix}{ms:.0}") }
}

pub fn region_name(code: &str) -> Option<&'static str> {
    CS2_REGIONS.iter().find(|(c, _)| *c == code).map(|(_, n)| *n)
}

#[derive(Clone, Copy, PartialEq)]
pub enum Status {
    Wait,
    Ok,
    Lost,
}

pub struct PingState {
    pub target: String,
    pub pops: Value,
    pub ms: Option<f64>,
    /// До 300 последних замеров. None означает отсутствие ответа.
    pub graph: VecDeque<Option<f64>>,
    pub loss: f64,
    pub fails: u32,
    pub status: Status,
    pub method: String,
    pub regions: HashMap<String, Option<f64>>,
}

pub type Shared = Arc<Mutex<PingState>>;

impl PingState {
    pub fn is_region(&self, code: &str) -> bool {
        region_name(code).is_some() || self.pops.get(code).is_some()
    }
    fn record(&mut self, response: Option<(f64, String)>) {
        self.ms = response.as_ref().map(|r| r.0);
        self.graph.push_back(self.ms);
        if self.graph.len() > 300 { self.graph.pop_front(); }
        let lost = self.graph.iter().rev().take(30).filter(|r| r.is_none()).count();
        self.loss = 100.0 * lost as f64 / self.graph.len().min(30) as f64;
        if let Some((_, method)) = response {
            self.method = method;
            self.fails = 0;
            self.status = Status::Ok;
        } else {
            self.method = "нет ответа".into();
            self.fails += 1;
            self.status = if self.fails >= 3 { Status::Lost } else { Status::Wait };
        }
    }

    pub fn reset(&mut self) {
        self.ms = None;
        self.graph.clear();
        self.loss = 0.0;
        self.fails = 0;
        self.status = Status::Wait;
        self.method.clear();
    }
}

fn now_secs() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// Список релеев Valve для CS2 (кэш на сутки).
pub fn load_sdr(force: bool) -> Value {
    let path = data_dir().join("sdr_cs2.json");
    let cache = load_json(&path);
    let fetched = cache.get("_fetched").and_then(|x| x.as_f64()).unwrap_or(0.0);
    let pops = cache.get("pops").cloned().unwrap_or(Value::Null);
    if !force && pops.is_object() && now_secs() - fetched < 86400.0 {
        return pops;
    }
    if let Some(body) = https_get("api.steampowered.com", "/ISteamApps/GetSDRConfig/v1/?appid=730") {
        if let Ok(v) = serde_json::from_slice::<Value>(&body) {
            if let Some(p) = v.get("pops").filter(|p| p.is_object()) {
                save_json(&path, &json!({"pops": p, "_fetched": now_secs()}));
                return p.clone();
            }
        }
    }
    pops
}

fn split_addr(addr: &str) -> (String, Option<u16>) {
    if let Some((h, p)) = addr.rsplit_once(':') {
        if let Ok(port) = p.parse() {
            return (h.to_string(), Some(port));
        }
    }
    (addr.to_string(), None)
}

fn targets(pops: &Value, t: &str) -> Vec<Ipv4Addr> {
    if let Some(relays) = pops.get(t).and_then(|p| p.get("relays")).and_then(|r| r.as_array()) {
        let ips: Vec<Ipv4Addr> = relays.iter()
            .filter_map(|r| r.get("ipv4")?.as_str()?.parse().ok()).collect();
        if !ips.is_empty() {
            return ips;
        }
    }
    if let Some((_, host)) = RELAYLESS.iter().find(|(c, _)| *c == t) {
        return resolve(host).into_iter().collect();
    }
    if t.len() <= 5 && !t.contains('.') {
        return vec![]; // код региона, а список ещё не загружен
    }
    resolve(&split_addr(t).0).into_iter().collect()
}

#[derive(Copy, Clone)]
enum Probe { Icmp, Udp(u16), Tcp(u16) }

impl Probe {
    fn measure(self, p: &Pinger, ip: Ipv4Addr) -> Option<(f64, String)> {
        match self {
            Self::Icmp => p.icmp(ip, 1000).map(|ms| (ms, "ICMP".into())),
            Self::Udp(port) => p.udp(ip, port, 1000).map(|ms| (ms, format!("UDP {port}"))),
            Self::Tcp(port) => p.tcp(ip, port, 1000).map(|ms| (ms, format!("TCP {port}"))),
        }
    }
}

fn initial_state(target: String, pops: Value) -> PingState {
    PingState {
        target, pops, ms: None, graph: VecDeque::new(), loss: 0.0, fails: 0,
        status: Status::Wait, method: String::new(), regions: HashMap::new(),
    }
}

pub fn start(target: String) -> Shared {
    let st = Arc::new(Mutex::new(initial_state(target, load_sdr(false))));

    // Последовательные замеры на одном узле одним методом, без отбора минимума.
    let s1 = st.clone();
    std::thread::spawn(move || {
        let pinger = Pinger::new();
        let mut refreshed = false;
        let mut current = String::new();
        let mut index = 0;
        let mut active: Option<(Ipv4Addr, Probe)> = None;
        loop {
            let round = std::time::Instant::now();
            let (t, pops) = {
                let g = s1.lock().unwrap();
                (g.target.clone(), g.pops.clone())
            };
            if !pops.is_object() && !refreshed {
                refreshed = true;
                let p = load_sdr(true);
                s1.lock().unwrap().pops = p;
                continue;
            }
            let ips = targets(&pops, &t);
            if current != t {
                current = t.clone();
                active = None;
                index = 0;
            }
            let mut result = None;
            if !ips.is_empty() {
                index %= ips.len();
                let ip = ips[index];
                if let Some((_, probe)) = active.filter(|(addr, _)| *addr == ip) {
                    result = probe.measure(&pinger, ip);
                } else {
                    active = None;
                    let port = split_addr(&t).1.filter(|p| *p != 0);
                    for probe in [Some(Probe::Icmp), port.map(Probe::Udp), port.map(Probe::Tcp)].into_iter().flatten() {
                        if let Some(reply) = probe.measure(&pinger, ip) {
                            active = Some((ip, probe));
                            result = Some(reply);
                            break;
                        }
                    }
                }
            }
            {
                let mut g = s1.lock().unwrap();
                if g.target != t { continue; }
                if ips.is_empty() {
                    g.ms = None;
                    g.method.clear();
                    g.status = Status::Wait;
                } else {
                    g.record(result);
                    if g.is_region(&t) {
                        let ms = g.ms;
                        g.regions.insert(t.clone(), ms);
                    }
                    if g.fails >= 3 || active.is_none() {
                        active = None;
                        index += 1;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(1000).saturating_sub(round.elapsed()).max(Duration::from_millis(200)));
        }
    });

    // --- все регионы CS2 (для меню) — раз в 30 секунд ---
    let s2 = st.clone();
    std::thread::spawn(move || loop {
        let pops = s2.lock().unwrap().pops.clone();
        if pops.is_object() {
            let handles: Vec<_> = STAT_REGIONS.iter().filter(|c| pops.get(**c).is_some()).map(|code| {
                let code = code.to_string();
                let ips = targets(&pops, &code);
                std::thread::spawn(move || {
                    let p = Pinger::new();
                    let best = ips.iter().filter_map(|ip| p.icmp(*ip, 800)).fold(None, |b: Option<f64>, v| {
                        Some(b.map_or(v, |b| b.min(v)))
                    });
                    (code, best)
                })
            }).collect();
            for h in handles {
                if let Ok((code, best)) = h.join() {
                    let mut g = s2.lock().unwrap();
                    if g.target != code {
                        g.regions.insert(code, best);
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_secs(30));
    });

    // раз в сутки обновляем список релеев
    let s3 = st.clone();
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(6 * 3600));
        let p = load_sdr(false);
        if p.is_object() {
            s3.lock().unwrap().pops = p;
        } else {
            log("SDR: не удалось обновить список серверов Valve");
        }
    });
    st
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spike_timeout_and_recovery() {
        let mut s = initial_state("sto".into(), Value::Null);
        for _ in 0..20 { s.record(Some((15.0, "ICMP".into()))); }
        s.record(Some((123.0, "ICMP".into())));
        assert_eq!(s.ms, Some(123.0));
        s.record(None);
        assert_eq!(s.ms, None);
        assert!(s.status == Status::Wait);
        s.record(None);
        s.record(None);
        assert!(s.status == Status::Lost);
        assert_eq!(s.loss, 12.5);
        for _ in 0..30 { s.record(Some((25.0, "UDP 1234".into()))); }
        assert_eq!(s.loss, 0.0);
        assert_eq!(s.ms, Some(25.0));
        assert!(s.status == Status::Ok);
        s.reset();
        assert!(s.graph.is_empty() && s.ms.is_none());
    }

    #[test]
    fn estimates_and_short_replies_are_labelled() {
        assert_eq!(reading(0.0, 0.0), "<1");
        assert_eq!(reading(14.6, 0.0), "15");
        assert_eq!(reading(50.0, 12.0), "≈50");
    }
}
