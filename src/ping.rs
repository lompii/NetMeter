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
    pub hist: VecDeque<Option<f64>>,
    /// для графика в окне статистики: 150 замеров × 2 с = 5 минут
    pub graph: VecDeque<Option<f64>>,
    /// (отправлено, потеряно) пакетов за каждый замер — для честного % потерь
    pub probes: VecDeque<(u32, u32)>,
    /// плавное среднее (как сглаживает табло CS2)
    pub ema: Option<f64>,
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
    pub fn reset(&mut self) {
        self.ms = None;
        self.hist.clear();
        self.graph.clear();
        self.probes.clear();
        self.ema = None;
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

pub fn start(target: String) -> Shared {
    let st = Arc::new(Mutex::new(PingState {
        target, pops: load_sdr(false), ms: None, hist: VecDeque::new(), graph: VecDeque::new(), probes: VecDeque::new(), ema: None, loss: 0.0, fails: 0,
        status: Status::Wait, method: String::new(), regions: HashMap::new(),
    }));

    // --- основной пинг: раз в секунду по 3 пакета, берём самый быстрый ---
    let s1 = st.clone();
    std::thread::spawn(move || {
        let pinger = Pinger::new();
        let mut refreshed = false;
        // релеи, которые отвечают на пинг: потери считаем только по ним (часть релеев Valve
        // на ICMP не отвечает вовсе — это не потери). Значение — сколько раз подряд молчал.
        let mut alive: std::collections::HashMap<Ipv4Addr, u32> = std::collections::HashMap::new();
        let mut alive_for = String::new();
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
            if alive_for != t {
                alive.clear();
                alive_for = t.clone();
            }
            let port = split_addr(&t).1;
            let mut best: Option<f64> = None;
            let mut method = String::from("ICMP");
            let (mut sent, mut lost) = (0u32, 0u32);
            for ip in &ips {
                // 3 пакета подряд: случайная задержка в сети (Wi-Fi, загрузка) попадает в один,
                // а самый быстрый показывает настоящий пинг
                let mut ms: Option<f64> = None;
                for k in 0..3 {
                    let r = pinger.icmp(*ip, if k == 0 { 1000 } else { 600 });
                    // в потери идёт только первый пакет серии и только у релея, который отвечает:
                    // 2-й и 3-й пакеты подряд сервер может отбросить сам (защита от частых пингов)
                    if k == 0 {
                        match (r.is_some(), alive.get_mut(ip)) {
                            (true, _) => {
                                alive.insert(*ip, 0);
                                sent += 1;
                            }
                            (false, Some(miss)) => {
                                *miss += 1;
                                sent += 1;
                                lost += 1;
                                if *miss >= 10 {
                                    alive.remove(ip); // релей перестал отвечать совсем — не считаем
                                }
                            }
                            (false, None) => {}
                        }
                    }
                    if let Some(v) = r {
                        ms = Some(ms.map_or(v, |m: f64| m.min(v)));
                    }
                    if k == 0 && r.is_none() {
                        break; // на ICMP не отвечает — дальше пробуем порт игры
                    }
                }
                if ms.is_none() {
                    if let Some(p) = port {
                        // игровые серверы часто не отвечают на обычный пинг
                        for (how, r) in [(format!("UDP {p}"), pinger.udp(*ip, p, 1000)),
                                         (format!("TCP {p}"), pinger.tcp(*ip, p, 1000)),
                                         (format!("TCP {}", p + 1), pinger.tcp(*ip, p.wrapping_add(1), 1000))] {
                            if r.is_some() {
                                ms = r;
                                method = how;
                                break;
                            }
                        }
                    }
                }
                if let Some(v) = ms {
                    best = Some(best.map_or(v, |b: f64| b.min(v)));
                }
            }
            {
                let mut g = s1.lock().unwrap();
                if g.target != t {
                    continue; // цель сменили, пока пинговали
                }
                if !ips.is_empty() {
                    g.hist.push_back(best);
                    while g.hist.len() > 30 {
                        g.hist.pop_front();
                    }
                    g.graph.push_back(best);
                    while g.graph.len() > 300 {
                        g.graph.pop_front();
                    }
                    // не ответил никто — замер потерян целиком; иначе — потери по отвечающим релеям
                    let (sent, lost) = if best.is_some() { (sent, lost) } else { (sent.max(1), sent.max(1)) };
                    if sent > 0 {
                        g.probes.push_back((sent, lost.min(sent)));
                    }
                    while g.probes.len() > 30 {
                        g.probes.pop_front();
                    }
                    let (s_all, l_all) = g.probes.iter().fold((0u32, 0u32), |a, p| (a.0 + p.0, a.1 + p.1));
                    g.loss = 100.0 * l_all as f64 / s_all.max(1) as f64;
                }
                match best {
                    Some(_) => {
                        g.fails = 0;
                        // 1) медиана последних 9 замеров убирает одиночные скачки,
                        // 2) плавное среднее (~10 с) — как сглаживает табло в игре,
                        // 3) цифра меняется, только если пинг сдвинулся больше чем на 1 мс — не дёргается ±1
                        let mut ok: Vec<f64> = g.hist.iter().rev().take(9).filter_map(|x| *x).collect();
                        ok.sort_by(|a, b| a.partial_cmp(b).unwrap());
                        if let Some(med) = ok.get(ok.len() / 2).copied() {
                            let e = match g.ema {
                                // большой скачок (сменился сервер, реальные лаги) — догоняем быстрее
                                Some(e) if (med - e).abs() > 25.0 => e + (med - e) * 0.5,
                                Some(e) => e + (med - e) * 0.07,
                                None => med,
                            };
                            g.ema = Some(e);
                            let shown = g.ms.unwrap_or(e);
                            if g.ms.is_none() || (e - shown).abs() >= 1.5 {
                                g.ms = Some(e.round());
                            }
                        }
                        g.method = method;
                    }
                    None => {
                        g.fails += 1;
                        g.method = "нет ответа".into();
                    }
                }
                g.status = if ips.is_empty() {
                    Status::Wait
                } else if g.fails >= 5 {
                    Status::Lost
                } else if g.ms.is_some() {
                    Status::Ok
                } else {
                    Status::Wait
                };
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
                    s2.lock().unwrap().regions.insert(code, best);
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
