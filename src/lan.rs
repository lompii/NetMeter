//! «Кто в моей сети»: устройства домашней сети (телефоны, ТВ, приставки…).
//! Опрашиваем все адреса своей подсети запросом ARP (как это делает сам Windows), имя — из DNS роутера.
//! Устройства запоминаются в %APPDATA%\NetMeter\lan.json; можно дать им имена и отметить «моё».
//! Слежение (по желанию): раз в 5 минут проверка; новое незнакомое устройство — окошко.

use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value};
use windows_sys::Win32::NetworkManagement::IpHelper::*;
use windows_sys::Win32::Networking::WinSock::*;

use crate::store::{load_json, save_json};
use crate::ui::{self, Font};
use crate::util::*;
use crate::{with_app, App};

#[derive(Clone, Debug)]
pub struct Found {
    pub ip: Ipv4Addr,
    pub mac: String,
    /// имя устройства в сети (DNS роутера, NetBIOS, mDNS)
    pub host: String,
    /// имя, которое устройство само о себе сообщает (UPnP: телевизоры, приставки, ПК)
    pub friendly: String,
    /// производитель и модель (UPnP)
    pub model: String,
}

impl Default for Found {
    fn default() -> Self {
        Found { ip: Ipv4Addr::UNSPECIFIED, mac: String::new(), host: String::new(), friendly: String::new(), model: String::new() }
    }
}

#[derive(Default)]
pub struct ScanState {
    pub busy: bool,
    pub progress: (usize, usize),
    pub found: Vec<Found>,
    pub when: Option<Instant>,
    pub error: String,
    pub own_ip: Option<Ipv4Addr>,
    pub gateway: Option<Ipv4Addr>,
}

pub type Scan = Arc<Mutex<ScanState>>;

fn now_s() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Свой адрес, маска и шлюз — по маршруту в интернет.
fn local_net() -> Option<(Ipv4Addr, Ipv4Addr, Option<Ipv4Addr>)> {
    unsafe {
        let mut row: MIB_IPFORWARDROW = std::mem::zeroed();
        let dst = u32::from_le_bytes([8, 8, 8, 8]);
        if GetBestRoute(dst, 0, &mut row) != 0 {
            return None;
        }
        let gw = Ipv4Addr::from(row.dwForwardNextHop.to_le_bytes());
        let idx = row.dwForwardIfIndex;
        let mut size = 0u32;
        GetIpAddrTable(std::ptr::null_mut(), &mut size, 0);
        let mut buf = vec![0u8; size as usize + 256];
        if GetIpAddrTable(buf.as_mut_ptr() as *mut _, &mut size, 0) != 0 {
            return None;
        }
        let t = &*(buf.as_ptr() as *const MIB_IPADDRTABLE);
        let rows = std::slice::from_raw_parts(t.table.as_ptr(), t.dwNumEntries as usize);
        let r = rows.iter().find(|r| r.dwIndex == idx)?;
        let ip = Ipv4Addr::from(r.dwAddr.to_le_bytes());
        let mask = Ipv4Addr::from(r.dwMask.to_le_bytes());
        Some((ip, mask, (!gw.is_unspecified()).then_some(gw)))
    }
}

fn mac_str(b: &[u8]) -> String {
    b[..6].iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":")
}

fn arp(ip: Ipv4Addr) -> Option<String> {
    unsafe {
        let mut mac = [0u8; 8];
        let mut len = 6u32;
        let r = SendARP(u32::from_le_bytes(ip.octets()), 0, mac.as_mut_ptr() as *mut _, &mut len);
        (r == 0 && len == 6 && mac[..6].iter().any(|b| *b != 0)).then(|| mac_str(&mac))
    }
}

/// Кого Windows уже знает (таблица ARP) — показываем сразу, ещё до опроса.
fn arp_cache(net: u32, mask: u32) -> Vec<(Ipv4Addr, String)> {
    unsafe {
        let mut size = 0u32;
        GetIpNetTable(std::ptr::null_mut(), &mut size, 0);
        if size == 0 {
            return Vec::new();
        }
        let mut buf = vec![0u8; size as usize + 256];
        if GetIpNetTable(buf.as_mut_ptr() as *mut _, &mut size, 0) != 0 {
            return Vec::new();
        }
        let t = &*(buf.as_ptr() as *const MIB_IPNETTABLE);
        let rows = std::slice::from_raw_parts(t.table.as_ptr(), t.dwNumEntries as usize);
        rows.iter().filter_map(|r| {
            let ip = Ipv4Addr::from(r.dwAddr.to_le_bytes());
            let kind = r.Anonymous.dwType; // 3 — динамическая, 4 — статическая
            let o = ip.octets();
            let ok = (kind == 3 || kind == 4) && r.dwPhysAddrLen == 6 && u32::from(ip) & mask == net
                && o[3] != 255 && r.bPhysAddr[..6].iter().any(|b| *b != 0) && r.bPhysAddr[0] & 1 == 0;
            ok.then(|| (ip, mac_str(&r.bPhysAddr)))
        }).collect()
    }
}

fn host_name(ip: Ipv4Addr) -> String {
    unsafe {
        let mut sa: SOCKADDR_IN = std::mem::zeroed();
        sa.sin_family = AF_INET;
        sa.sin_addr.S_un.S_addr = u32::from_le_bytes(ip.octets());
        let mut host = [0u16; 256];
        let r = GetNameInfoW(&sa as *const _ as *const SOCKADDR, std::mem::size_of::<SOCKADDR_IN>() as i32,
                             host.as_mut_ptr(), host.len() as u32, std::ptr::null_mut(), 0, NI_NAMEREQD as i32);
        if r != 0 {
            return String::new();
        }
        clean_host(&from_w(&host))
    }
}

/// «телефон.lan» / «iPhone-Ivan.local.» → «iPhone-Ivan»; адреса и мусор — пусто.
fn clean_host(h: &str) -> String {
    let h = h.trim().trim_end_matches('.').split('.').next().unwrap_or("").trim().to_string();
    if h.is_empty() || h.parse::<Ipv4Addr>().is_ok() || h.chars().all(|c| c.is_ascii_digit() || c == '-') {
        String::new()
    } else {
        h
    }
}

/// Имя Windows-компьютера по NetBIOS (как в «Сети» Проводника).
fn netbios_name(ip: Ipv4Addr) -> String {
    let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0") else { return String::new() };
    let _ = sock.set_read_timeout(Some(Duration::from_millis(700)));
    let mut q = vec![0x4e, 0x42, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0x20, b'C', b'K'];
    q.extend(std::iter::repeat(b'A').take(30));
    q.extend([0, 0, 0x21, 0, 1]);
    if sock.send_to(&q, (ip, 137)).is_err() {
        return String::new();
    }
    let mut buf = [0u8; 1024];
    let Ok((n, _)) = sock.recv_from(&mut buf) else { return String::new() };
    if n < 57 {
        return String::new();
    }
    let count = buf[56] as usize;
    for i in 0..count {
        let e = 57 + i * 18;
        if e + 18 > n {
            break;
        }
        let (suffix, flags) = (buf[e + 15], u16::from_be_bytes([buf[e + 16], buf[e + 17]]));
        if suffix == 0 && flags & 0x8000 == 0 {
            return clean_host(&String::from_utf8_lossy(&buf[e..e + 15]));
        }
    }
    String::new()
}

/// Прочитать имя из ответа DNS (со сжатием).
fn dns_name(buf: &[u8], mut pos: usize) -> Option<(String, usize)> {
    let mut parts = Vec::new();
    let mut end = None;
    for _ in 0..64 {
        let len = *buf.get(pos)? as usize;
        if len == 0 {
            return Some((parts.join("."), end.unwrap_or(pos + 1)));
        }
        if len & 0xc0 == 0xc0 {
            let p = ((len & 0x3f) << 8) | *buf.get(pos + 1)? as usize;
            end.get_or_insert(pos + 2);
            pos = p;
            continue;
        }
        parts.push(String::from_utf8_lossy(buf.get(pos + 1..pos + 1 + len)?).to_string());
        pos += 1 + len;
    }
    None
}

/// Имя по mDNS (Bonjour): так представляются iPhone, Mac, многие Android, принтеры и колонки.
fn mdns_name(ip: Ipv4Addr) -> String {
    let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0") else { return String::new() };
    let _ = sock.set_read_timeout(Some(Duration::from_millis(700)));
    let o = ip.octets();
    let name = format!("{}.{}.{}.{}.in-addr.arpa", o[3], o[2], o[1], o[0]);
    let mut q = vec![0x12, 0x34, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for l in name.split('.') {
        q.push(l.len() as u8);
        q.extend(l.as_bytes());
    }
    q.extend([0, 0, 12, 0x80, 1]); // PTR, класс IN с флагом «ответ лично мне»
    if sock.send_to(&q, (ip, 5353)).is_err() {
        return String::new();
    }
    let mut buf = [0u8; 1500];
    let Ok((n, _)) = sock.recv_from(&mut buf) else { return String::new() };
    let buf = &buf[..n];
    if n < 12 {
        return String::new();
    }
    let (qd, an) = (u16::from_be_bytes([buf[4], buf[5]]) as usize, u16::from_be_bytes([buf[6], buf[7]]) as usize);
    let mut pos = 12;
    for _ in 0..qd {
        let Some((_, p)) = dns_name(buf, pos) else { return String::new() };
        pos = p + 4;
    }
    for _ in 0..an {
        let Some((_, p)) = dns_name(buf, pos) else { break };
        if p + 10 > n {
            break;
        }
        let kind = u16::from_be_bytes([buf[p], buf[p + 1]]);
        let len = u16::from_be_bytes([buf[p + 8], buf[p + 9]]) as usize;
        if kind == 12 {
            if let Some((h, _)) = dns_name(buf, p + 10) {
                return clean_host(&h);
            }
        }
        pos = p + 10 + len;
    }
    String::new()
}

/// UPnP (SSDP): телевизоры, приставки, роутеры, ПК сами сообщают имя и модель.
/// Возвращает адрес → ссылка на описание устройства.
fn ssdp_locations() -> Vec<(Ipv4Addr, String)> {
    let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0") else { return Vec::new() };
    let _ = sock.set_read_timeout(Some(Duration::from_millis(300)));
    for st in ["upnp:rootdevice", "ssdp:all"] {
        let msg = format!("M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 1\r\nST: {st}\r\n\r\n");
        let _ = sock.send_to(msg.as_bytes(), ("239.255.255.250", 1900));
    }
    let mut out: Vec<(Ipv4Addr, String)> = Vec::new();
    let until = Instant::now() + Duration::from_millis(2200);
    let mut buf = [0u8; 2048];
    while Instant::now() < until {
        let Ok((n, from)) = sock.recv_from(&mut buf) else { continue };
        let std::net::SocketAddr::V4(a) = from else { continue };
        let text = String::from_utf8_lossy(&buf[..n]);
        let loc = text.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim().eq_ignore_ascii_case("location").then(|| v.trim().to_string())
        });
        if let Some(loc) = loc {
            if !out.iter().any(|(ip, _)| ip == a.ip()) {
                out.push((*a.ip(), loc));
            }
        }
    }
    out
}

/// Описание UPnP-устройства: (имя, производитель и модель).
fn upnp_describe(url: &str) -> Option<(String, String)> {
    use std::io::{Read, Write};
    let rest = url.strip_prefix("http://")?;
    let (hostport, path) = rest.split_once('/').map(|(h, p)| (h, format!("/{p}"))).unwrap_or((rest, "/".into()));
    let addr: std::net::SocketAddr = if hostport.contains(':') { hostport.parse().ok()? } else { format!("{hostport}:80").parse().ok()? };
    let mut s = std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(800)).ok()?;
    let _ = s.set_read_timeout(Some(Duration::from_millis(1500)));
    s.write_all(format!("GET {path} HTTP/1.0\r\nHost: {hostport}\r\n\r\n").as_bytes()).ok()?;
    let mut body = Vec::new();
    let _ = s.take(256 * 1024).read_to_end(&mut body);
    let x = String::from_utf8_lossy(&body);
    let tag = |t: &str| -> String {
        let open = format!("<{t}>");
        x.find(&open).and_then(|i| {
            let rest = &x[i + open.len()..];
            rest.find("</").map(|j| rest[..j].trim().replace("&amp;", "&").replace("&apos;", "'").replace("&quot;", "\""))
        }).unwrap_or_default()
    };
    let friendly = tag("friendlyName");
    let (maker, model) = (tag("manufacturer"), tag("modelName"));
    let model = if model.to_lowercase().contains(&maker.to_lowercase()) || maker.is_empty() { model } else { format!("{maker} {model}") };
    (!friendly.is_empty() || !model.is_empty()).then_some((friendly, model.trim().to_string()))
}

/// Скрытый (случайный) MAC — так делают современные телефоны и планшеты.
pub fn random_mac(mac: &str) -> bool {
    u8::from_str_radix(mac.get(0..2).unwrap_or("00"), 16).map_or(false, |b| b & 0x02 != 0)
}

/// Производитель по MAC: (название, тип).
pub fn vendor(mac: &str) -> Option<(&'static str, u8)> {
    let hex: String = mac.chars().filter(|c| c.is_ascii_hexdigit()).take(6).collect();
    let key = u32::from_str_radix(&hex, 16).ok()?;
    let i = crate::oui::OUI.binary_search_by_key(&key, |e| e.0).ok()?;
    Some(crate::oui::BRANDS[crate::oui::OUI[i].1 as usize])
}

/// Что это за устройство — по имени, модели и производителю.
pub fn kind(mac: &str, host: &str, friendly: &str, model: &str) -> &'static str {
    let t = format!("{host} {friendly} {model}").to_lowercase();
    let has = |k: &[&str]| k.iter().any(|w| t.contains(w));
    if has(&["ipad", "tablet", "galaxy-tab", "galaxy tab", "matepad", "redmi pad", "mi pad", "xiaomi pad"]) {
        return "Планшет";
    }
    if has(&["iphone", "android", "galaxy", "redmi", "poco", "pixel", "honor", "realme", "oneplus", "phone", "huawei-p", "mi-"]) {
        return "Телефон";
    }
    if has(&["macbook", "laptop", "notebook", "ноутбук"]) {
        return "Ноутбук";
    }
    if has(&["desktop-", "imac", "mac-mini", "macmini", "-pc", "pc-"]) {
        return "Компьютер";
    }
    if has(&["playstation", "ps5", "ps4", "xbox", "nintendo", "switch", "steamdeck", "steam deck"]) {
        return "Игровая приставка";
    }
    if has(&["tv", "bravia", "webos", "tizen", "android tv", "chromecast", "fire tv", "kinopoisk", "smart tv", "телевизор"]) {
        return "Телевизор";
    }
    if has(&["printer", "laserjet", "deskjet", "officejet", "pixma", "ecotank", "mfp"]) {
        return "Принтер";
    }
    if has(&["station", "alice", "алиса", "echo", "homepod", "nest", "speaker", "колонка"]) {
        return "Умная колонка";
    }
    if has(&["router", "keenetic", "archer", "mikrotik", "gateway", "repeater", "mesh"]) {
        return "Роутер";
    }
    match vendor(mac).map(|v| v.1) {
        Some(1) => "Телефон",
        Some(2) => "Компьютер или ноутбук",
        Some(3) => "Телевизор",
        Some(4) => "Игровая приставка",
        Some(5) => "Сетевое устройство",
        Some(6) => "Умное устройство",
        Some(7) => "Принтер",
        _ if random_mac(mac) => "Телефон или планшет",
        _ => "",
    }
}

/// Узнать имя и модель устройства — всеми способами сразу, каждый со своим тайм-аутом.
fn identify(f: &mut Found, upnp: Option<&String>) {
    let ip = f.ip;
    let dns = std::thread::spawn(move || host_name(ip));
    let nb = std::thread::spawn(move || netbios_name(ip));
    let md = std::thread::spawn(move || mdns_name(ip));
    let up = upnp.cloned().map(|u| std::thread::spawn(move || upnp_describe(&u)));
    let (dns, nb, md) = (dns.join().unwrap_or_default(), nb.join().unwrap_or_default(), md.join().unwrap_or_default());
    // mDNS обычно даёт самое человеческое имя («iPhone-Ivan»), потом NetBIOS, потом роутер
    f.host = [md, nb, dns].into_iter().find(|h| !h.is_empty()).unwrap_or_default();
    if let Some(Some((friendly, model))) = up.map(|h| h.join().ok().flatten()) {
        f.friendly = friendly;
        f.model = model;
    }
}

/// Опросить подсеть: сначала то, что Windows уже знает, потом ARP по всем адресам (128 потоков),
/// имена — параллельно. Найденные появляются в списке сразу, не дожидаясь конца.
pub fn scan(st: Scan) {
    {
        let mut g = st.lock().unwrap();
        if g.busy {
            return;
        }
        g.busy = true;
        g.error.clear();
    }
    std::thread::spawn(move || {
        unsafe {
            let mut wsa: WSADATA = std::mem::zeroed();
            WSAStartup(0x0202, &mut wsa);
        }
        let Some((ip, mask, gw)) = local_net() else {
            let mut g = st.lock().unwrap();
            g.busy = false;
            g.error = "нет подключения к сети".into();
            return;
        };
        // подсеть шире /24 — опрашиваем свою /24 (дома почти всегда так и есть)
        let m = u32::from(mask).max(0xffff_ff00);
        let base = u32::from(ip) & m;
        let hosts: Vec<Ipv4Addr> = (1..(!m)).map(|h| Ipv4Addr::from(base | h)).filter(|a| *a != ip).collect();
        // UPnP-опрос идёт параллельно с ARP
        let ssdp = std::thread::spawn(ssdp_locations);
        let out: Arc<Mutex<Vec<Found>>> = Arc::new(Mutex::new(Vec::new()));
        let publish = |st: &Scan, out: &Arc<Mutex<Vec<Found>>>| {
            let mut found = out.lock().unwrap().clone();
            found.sort_by_key(|f| u32::from(f.ip));
            let mut g = st.lock().unwrap();
            g.found = found;
            g.when = Some(Instant::now());
        };
        {
            let mut g = st.lock().unwrap();
            g.progress = (0, hosts.len());
            g.own_ip = Some(ip);
            g.gateway = gw;
        }
        for (a, mac) in arp_cache(base, m) {
            if a != ip {
                out.lock().unwrap().push(Found { ip: a, mac, ..Default::default() });
            }
        }
        publish(&st, &out);
        let hosts = Arc::new(hosts);
        let next = Arc::new(AtomicUsize::new(0));
        let workers: Vec<_> = (0..128).map(|_| {
            let (hosts, next, out, st) = (hosts.clone(), next.clone(), out.clone(), st.clone());
            std::thread::spawn(move || loop {
                let i = next.fetch_add(1, Ordering::SeqCst);
                let Some(a) = hosts.get(i).copied() else { break };
                if let Some(mac) = arp(a) {
                    let mut o = out.lock().unwrap();
                    match o.iter_mut().find(|f| f.ip == a) {
                        Some(f) => f.mac = mac,
                        None => o.push(Found { ip: a, mac, ..Default::default() }),
                    }
                }
                st.lock().unwrap().progress.0 += 1;
            })
        }).collect();
        for w in workers {
            let _ = w.join();
        }
        publish(&st, &out);
        // имена — все устройства одновременно
        let locs = ssdp.join().unwrap_or_default();
        let list = out.lock().unwrap().clone();
        let namers: Vec<_> = list.into_iter().map(|mut f| {
            let loc = locs.iter().find(|(a, _)| *a == f.ip).map(|(_, l)| l.clone());
            let (out, st) = (out.clone(), st.clone());
            std::thread::spawn(move || {
                identify(&mut f, loc.as_ref());
                if let Some(x) = out.lock().unwrap().iter_mut().find(|x| x.ip == f.ip) {
                    *x = f;
                }
                let _ = st;
            })
        }).collect();
        for n in namers {
            let _ = n.join();
        }
        publish(&st, &out);
        st.lock().unwrap().busy = false;
    });
}

/// Запомненные устройства: MAC → {name, trusted, first, last, ip, host}.
pub struct Lan {
    pub known: Map<String, Value>,
    pub scan: Scan,
    next_auto: Option<Instant>,
    /// уже обработанный результат опроса
    seen_when: Option<Instant>,
    /// первый опрос после включения слежения — только запоминаем, без оповещений
    baseline: bool,
    /// новые устройства этого опроса: оповещаем, когда опрос закончен и имена уже известны
    pending: Vec<Found>,
}

impl Default for Lan {
    fn default() -> Self {
        let known = match load_json(&data_dir().join("lan.json")) {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        Lan { baseline: known.is_empty(), known, scan: Default::default(), next_auto: None, seen_when: None, pending: Vec::new() }
    }
}

impl Lan {
    fn save(&self) {
        save_json(&data_dir().join("lan.json"), &Value::Object(self.known.clone()));
    }

    /// Учесть результат опроса; вернуть новые незнакомые устройства.
    fn absorb(&mut self) -> Vec<Found> {
        let (when, found, busy) = {
            let g = self.scan.lock().unwrap();
            (g.when, g.found.clone(), g.busy)
        };
        if when.is_none() || when == self.seen_when {
            return if busy { Vec::new() } else { std::mem::take(&mut self.pending) };
        }
        self.seen_when = when;
        let t = now_s();
        let mut new = Vec::new();
        for f in found.clone() {
            let e = self.known.entry(f.mac.clone()).or_insert_with(|| {
                new.push(f.clone());
                json!({ "first": t, "trusted": false, "name": "" })
            });
            if let Some(o) = e.as_object_mut() {
                o.insert("last".into(), json!(t));
                o.insert("ip".into(), json!(f.ip.to_string()));
                for (k, v) in [("host", &f.host), ("friendly", &f.friendly), ("model", &f.model)] {
                    if !v.is_empty() {
                        o.insert(k.into(), json!(v));
                    }
                }
            }
        }
        self.save();
        // имена дописываются по ходу опроса — к оповещению берём самые свежие
        for f in self.pending.iter_mut() {
            if let Some(x) = found.iter().find(|x| x.mac == f.mac) {
                *f = x.clone();
            }
        }
        self.pending.extend(new);
        if busy {
            return Vec::new();
        }
        if self.baseline {
            self.baseline = false;
            self.pending.clear();
            return Vec::new();
        }
        std::mem::take(&mut self.pending)
    }

    pub fn set(&mut self, mac: &str, name: Option<&str>, trusted: Option<bool>) {
        if let Some(o) = self.known.get_mut(mac).and_then(|v| v.as_object_mut()) {
            if let Some(n) = name {
                o.insert("name".into(), json!(n));
            }
            if let Some(t) = trusted {
                o.insert("trusted".into(), json!(t));
            }
        }
        self.save();
    }

    pub fn forget(&mut self, mac: &str) {
        self.known.remove(mac);
        self.save();
    }
}

impl App {
    pub fn lan_watch(&self) -> bool {
        self.cfg.b("lan_watch")
    }

    /// Раз в секунду: при включённом слежении — опрос раз в 5 минут и оповещение о новых.
    pub fn lan_tick(&mut self) {
        if self.lan_watch() {
            let due = self.lan.next_auto.map_or(true, |t| Instant::now() >= t);
            if due {
                self.lan.next_auto = Some(Instant::now() + Duration::from_secs(300));
                scan(self.lan.scan.clone());
            }
        } else {
            self.lan.next_auto = None;
        }
        let new = self.lan.absorb();
        if self.lan_watch() {
            for f in new.into_iter().take(3) {
                log(&format!("в сети новое устройство: {} {} {}", f.ip, f.mac, f.host));
                alert_new(f);
            }
        }
    }
}

fn label(mac: &str, v: &Value, own: bool, gw: bool) -> String {
    let get = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let (name, host, friendly, model) = (get("name"), get("host"), get("friendly"), get("model"));
    let main = if !name.is_empty() {
        name
    } else if gw {
        "Роутер".into()
    } else if own {
        "Этот ПК".into()
    } else if !friendly.is_empty() {
        friendly.clone()
    } else if !host.is_empty() {
        host.clone()
    } else {
        String::new()
    };
    // что это и чьё: «Телефон · Samsung», «Телевизор · LG OLED55C3»
    let kind = if gw { "" } else { kind(mac, &host, &friendly, &model) };
    let maker = if !model.is_empty() { model.clone() } else { vendor(mac).map(|v| v.0.to_string()).unwrap_or_default() };
    let detail = [kind.to_string(), maker].into_iter().filter(|x| !x.is_empty() && !main.contains(x.as_str())).collect::<Vec<_>>().join(" · ");
    match (main.is_empty(), detail.is_empty()) {
        (false, false) => format!("{main} — {detail}"),
        (false, true) => main,
        (true, false) => detail,
        (true, true) => "Неизвестное устройство".into(),
    }
}

fn ago(t: u64) -> String {
    let d = now_s().saturating_sub(t);
    match d {
        0..=600 => "в сети".into(),
        601..=5400 => format!("был {} мин назад", d / 60),
        5401..=172_800 => format!("был {} ч назад", d / 3600),
        _ => format!("был {} дн назад", d / 86400),
    }
}

/// Окошко «В сети новое устройство».
fn alert_new(f: Found) {
    let mac = f.mac.clone();
    ui::open("Новое устройство в сети", 440.0, 1000, Box::new(move |u| {
        u.text_f("В сети новое устройство", ui::BAD, Font::Bold);
        u.gap(6.0);
        let name = label(&f.mac, &json!({ "host": f.host, "friendly": f.friendly, "model": f.model }), false, false);
        u.text(&name, ui::FG);
        u.text(&format!("{}   ·   {}", f.ip, f.mac), ui::DIM);
        u.gap(6.0);
        u.text("Если это не твоё устройство — смени пароль Wi-Fi в настройках роутера.", ui::DIM);
        u.gap(12.0);
        let mut keep = true;
        u.row(|u| {
            if u.button("Это моё", true) {
                with_app(|a| a.lan.set(&mac, None, Some(true)));
                keep = false;
            }
            if u.button("Открыть список", false) {
                open_window();
                keep = false;
            }
            if u.button("Закрыть", false) {
                keep = false;
            }
        });
        keep
    }));
}

/// Состояние страницы «Кто в моей сети».
pub struct LanPage {
    edit: Option<String>,
    first: bool,
    fresh_edit: bool,
}

impl Default for LanPage {
    fn default() -> Self {
        LanPage { edit: None, first: true, fresh_edit: false }
    }
}

/// Окно «Кто в моей сети».
pub fn open_window() {
    if !crate::style::is_old() {
        crate::mainwin::open(crate::mainwin::P_LAN);
        return;
    }
    let mut st = LanPage::default();
    ui::open("Кто в моей сети", 560.0, 500, Box::new(move |u| page(u, &mut st, true)));
}

/// Содержимое «Кто в моей сети». Возвращает false, если нажали «Закрыть».
pub fn page(u: &mut ui::Ui, st: &mut LanPage, closable: bool) -> bool {
    let Some((busy, prog, when, err, own, gw, known, watch)) = with_app(|a| {
        if st.first {
            st.first = false;
            scan(a.lan.scan.clone());
        }
        let _ = a.lan.absorb();
        let g = a.lan.scan.lock().unwrap();
        (g.busy, g.progress, g.when, g.error.clone(), g.own_ip, g.gateway, a.lan.known.clone(), a.lan_watch())
    }) else { u.skip(); return true };
    let mut keep = true;

    if let Some(mac) = st.edit.clone() {
        // ---- переименование устройства
        let v = known.get(&mac).cloned().unwrap_or(Value::Null);
        u.text_f("Имя устройства", ui::FG, Font::Bold);
        u.text(&mac, ui::DIM);
        u.gap(6.0);
        let cur = v.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let mut name = u.edit(1, &cur, 360.0);
        if st.fresh_edit {
            st.fresh_edit = false;
            u.set_edit(1, &cur);
            name = cur.clone();
        }
        u.gap(8.0);
        let mut trusted = v.get("trusted").and_then(|x| x.as_bool()).unwrap_or(false);
        if u.check("Это моё устройство (не оповещать)", &mut trusted) {
            with_app(|a| a.lan.set(&mac, None, Some(trusted)));
        }
        u.gap(12.0);
        u.row(|u| {
            if u.button("Сохранить", true) {
                with_app(|a| a.lan.set(&mac, Some(name.trim()), None));
                st.edit = None;
            }
            if u.button("Забыть устройство", false) {
                with_app(|a| a.lan.forget(&mac));
                st.edit = None;
            }
            if u.button("Отмена", false) {
                st.edit = None;
            }
        });
        return true;
    }

    // ---- список
    let mut w = watch;
    if u.check("Следить за сетью и сообщать о новых устройствах", &mut w) {
        with_app(|a| a.cfg.set("lan_watch", json!(w)));
    }
    u.gap(6.0);
    if busy {
        u.text(&format!("{} {}/{}", crate::i18n::tr("Ищу устройства…"), prog.0, prog.1), ui::DIM);
        u.progress(if prog.1 > 0 { prog.0 as f64 / prog.1 as f64 } else { 0.0 });
    } else if !err.is_empty() {
        u.text(&err, ui::BAD);
    } else if let Some(t) = when {
        u.text(&format!("{} {} {}", crate::i18n::tr("Проверено"), t.elapsed().as_secs() / 60,
                        crate::i18n::tr("мин назад · нажми на устройство, чтобы дать имя")), ui::DIM);
    }
    u.gap(6.0);
    // сначала те, кто в сети сейчас, потом остальные
    let mut rows: Vec<(String, Value)> = known.into_iter().collect();
    rows.sort_by_key(|(_, v)| std::cmp::Reverse(v.get("last").and_then(|x| x.as_u64()).unwrap_or(0)));
    let mut online = 0;
    for (mac, v) in rows.iter().take(40) {
        let ip = v.get("ip").and_then(|x| x.as_str()).unwrap_or("");
        let ipa = ip.parse::<Ipv4Addr>().ok();
        let is_gw = ipa.is_some() && ipa == gw;
        let is_own = ipa.is_some() && ipa == own;
        let last = v.get("last").and_then(|x| x.as_u64()).unwrap_or(0);
        let on = now_s().saturating_sub(last) <= 600;
        online += on as usize;
        let trusted = v.get("trusted").and_then(|x| x.as_bool()).unwrap_or(false) || is_gw || is_own;
        let left = format!("{}{}", if trusted { "✓ " } else { "• " }, label(mac, v, is_own, is_gw));
        let right = format!("{ip}   {}", ago(last));
        let col = if !on { ui::DIM } else if trusted { ui::GOOD } else { ui::FG };
        if u.list_row(&left, &right, col, false) {
            st.edit = Some(mac.clone());
            st.fresh_edit = true;
        }
    }
    if rows.is_empty() && !busy {
        u.text("Устройства не найдены.", ui::DIM);
    }
    u.gap(4.0);
    u.text(&format!("{} {online}   ·   ✓ — {}", crate::i18n::tr("Сейчас в сети:"), crate::i18n::tr("моё")), ui::DIM);
    u.gap(12.0);
    u.row(|u| {
        if u.button("Обновить", false) {
            with_app(|a| scan(a.lan.scan.clone()));
        }
        if closable && u.button("Закрыть", true) {
            keep = false;
        }
    });
    keep
}
