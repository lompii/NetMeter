//! Сеть: счётчики адаптеров, пинг (ICMP / UDP / TCP), HTTP-запрос через WinHTTP.

use std::collections::HashMap;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::NetworkManagement::IpHelper::*;
use windows_sys::Win32::Networking::WinHttp::*;

use crate::util::{from_w, w};

/// Слова в названии/описании адаптера, по которым он пропускается: виртуальные адаптеры VPN и т.п.
/// Их трафик и так проходит через сетевую карту — иначе он посчитается дважды.
const SKIP_NIC: &[&str] = &[
    "loopback", "vethernet", "virtualbox", "vmware", "hyper-v", "wsl", "vpn", "radmin", "zerotier",
    "tailscale", "openvpn", "wireguard", "wintun", "tap-", "tap ", "hamachi", "hiddify", "happ",
    "sing-box", "singbox", "clash", "v2ray", "xray", "outline", "warp", "proton", "nord", "tun",
    "npcap", "bluetooth", "teredo", "isatap", "6to4", "filter", "scheduler", "kernel debug",
];

/// Байты (принято, отправлено) по каждому «настоящему» адаптеру, ключ — LUID.
pub fn read_counters() -> HashMap<u64, (u64, u64)> {
    let mut out = HashMap::new();
    physical_interfaces(|r| unsafe {
        out.insert(r.InterfaceLuid.Value, (r.InOctets, r.OutOctets));
    });
    out
}

pub fn physical_guids() -> Vec<windows::core::GUID> {
    let mut ids = Vec::new();
    physical_interfaces(|r| {
        let g = r.InterfaceGuid;
        ids.push(windows::core::GUID::from_values(g.data1, g.data2, g.data3, g.data4));
    });
    ids
}

fn physical_interfaces(mut visit: impl FnMut(&MIB_IF_ROW2)) {
    unsafe {
        let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
        if GetIfTable2(&mut table) != NO_ERROR || table.is_null() {
            return;
        }
        let n = (*table).NumEntries as usize;
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), n);
        for r in rows {
            let flags = r.InterfaceAndOperStatusFlags._bitfield;
            let hardware = flags & 0x01 != 0;
            let filter = flags & 0x02 != 0;
            if !hardware || filter {
                continue; // TUN/TAP VPN, петля, фильтры-дубликаты
            }
            let name = (from_w(&r.Alias) + " " + &from_w(&r.Description)).to_lowercase();
            if SKIP_NIC.iter().any(|s| name.contains(s)) {
                continue;
            }
            visit(r);
        }
        FreeMibTable(table as *const _);
    }
}

/// Сведения об активном адаптере для окна статистики (имя, скорость канала).
pub fn main_adapter() -> Option<(String, u64)> {
    unsafe {
        let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
        if GetIfTable2(&mut table) != NO_ERROR || table.is_null() {
            return None;
        }
        let n = (*table).NumEntries as usize;
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), n);
        let mut best: Option<(String, u64, u64)> = None;
        for r in rows {
            let flags = r.InterfaceAndOperStatusFlags._bitfield;
            if flags & 0x01 == 0 || flags & 0x02 != 0 || r.OperStatus != 1 {
                continue;
            }
            let alias = from_w(&r.Alias);
            let total = r.InOctets + r.OutOctets;
            if best.as_ref().map_or(true, |b| total > b.2) {
                best = Some((alias, r.ReceiveLinkSpeed, total));
            }
        }
        FreeMibTable(table as *const _);
        best.map(|b| (b.0, b.1))
    }
}

// ---------------------------------------------------------------- пинг

pub fn resolve(host: &str) -> Option<std::net::Ipv4Addr> {
    if let Ok(ip) = host.parse() {
        return Some(ip);
    }
    (host, 0).to_socket_addrs().ok()?.find_map(|a| match a {
        SocketAddr::V4(v) => Some(*v.ip()),
        _ => None,
    })
}

pub struct Pinger {
    icmp: HANDLE,
}

unsafe impl Send for Pinger {}

impl Pinger {
    pub fn new() -> Self {
        let icmp = unsafe { IcmpCreateFile() };
        Pinger { icmp }
    }

    /// ICMP-пинг через Windows (без прав администратора). Задержка в мс или None.
    pub fn icmp(&self, ip: std::net::Ipv4Addr, timeout_ms: u32) -> Option<f64> {
        if self.icmp.is_null() || self.icmp == INVALID_HANDLE_VALUE {
            return None;
        }
        let data = b"NetMeter-ping-data-32by";
        let mut buf = [0u8; 256];
        let addr = u32::from_ne_bytes(ip.octets());
        unsafe {
            let n = IcmpSendEcho(self.icmp, addr, data.as_ptr() as *const _, data.len() as u16,
                                 std::ptr::null(), buf.as_mut_ptr() as *mut _, buf.len() as u32,
                                 timeout_ms);
            if n == 0 {
                return None;
            }
        }
        // ICMP_ECHO_REPLY: Address(u32), Status(u32), RoundTripTime(u32), ...
        let status = u32::from_ne_bytes([buf[4], buf[5], buf[6], buf[7]]);
        let rtt = u32::from_ne_bytes([buf[8], buf[9], buf[10], buf[11]]);
        if status == 0 && buf[..4] == ip.octets() { Some(rtt as f64) } else { None }
    }

    /// Время TCP-подключения к порту.
    pub fn tcp(&self, ip: std::net::Ipv4Addr, port: u16, timeout_ms: u64) -> Option<f64> {
        let t = Instant::now();
        TcpStream::connect_timeout(&SocketAddr::from((ip, port)), Duration::from_millis(timeout_ms)).ok()?;
        Some(t.elapsed().as_secs_f64() * 1000.0)
    }

    /// Пинг игрового UDP-порта: RakNet «unconnected ping» (на нём работает RAGE MP).
    pub fn udp(&self, ip: std::net::Ipv4Addr, port: u16, timeout_ms: u64) -> Option<f64> {
        let mut pkt = vec![0x01u8];
        let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as i64;
        pkt.extend_from_slice(&ms.to_be_bytes());
        pkt.extend_from_slice(&[0x00, 0xff, 0xff, 0x00, 0xfe, 0xfe, 0xfe, 0xfe,
                                0xfd, 0xfd, 0xfd, 0xfd, 0x12, 0x34, 0x56, 0x78]);
        pkt.extend_from_slice(&0x4E65744D65746572i64.to_be_bytes());
        let s = UdpSocket::bind("0.0.0.0:0").ok()?;
        s.set_read_timeout(Some(Duration::from_millis(timeout_ms))).ok()?;
        s.connect((ip, port)).ok()?;
        let t = Instant::now();
        s.send(&pkt).ok()?;
        let mut b = [0u8; 2048];
        let n = s.recv(&mut b).ok()?;
        // RakNet Unconnected Pong: время исходного запроса, GUID сервера, сигнатура.
        if n < 33 || b[0] != 0x1c || b[1..9] != pkt[1..9] || b[17..33] != pkt[9..25] {
            return None;
        }
        Some(t.elapsed().as_secs_f64() * 1000.0)
    }
}

impl Drop for Pinger {
    fn drop(&mut self) {
        if !self.icmp.is_null() && self.icmp != INVALID_HANDLE_VALUE {
            unsafe { IcmpCloseHandle(self.icmp) };
        }
    }
}

// ---------------------------------------------------------------- HTTP (WinHTTP)

/// GET https://host/path — тело ответа. Через WinHTTP: системные прокси и сертификаты.
pub fn https_get(host: &str, path: &str) -> Option<Vec<u8>> {
    unsafe {
        let s = WinHttpOpen(w("NetMeter/2.0").as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                            std::ptr::null(), std::ptr::null(), 0);
        if s.is_null() {
            return None;
        }
        WinHttpSetTimeouts(s, 8000, 8000, 10000, 15000);
        let c = WinHttpConnect(s, w(host).as_ptr(), 443, 0);
        let mut result = None;
        if !c.is_null() {
            let r = WinHttpOpenRequest(c, w("GET").as_ptr(), w(path).as_ptr(), std::ptr::null(),
                                       std::ptr::null(), std::ptr::null(), WINHTTP_FLAG_SECURE);
            if !r.is_null() {
                if WinHttpSendRequest(r, std::ptr::null(), 0, std::ptr::null(), 0, 0, 0) != 0
                    && WinHttpReceiveResponse(r, std::ptr::null_mut()) != 0
                {
                    let mut body = Vec::new();
                    let mut chunk = vec![0u8; 16384];
                    loop {
                        let mut got = 0u32;
                        if WinHttpReadData(r, chunk.as_mut_ptr() as *mut _, chunk.len() as u32, &mut got) == 0
                            || got == 0
                        {
                            break;
                        }
                        body.extend_from_slice(&chunk[..got as usize]);
                        if body.len() > 8 * 1024 * 1024 {
                            break;
                        }
                    }
                    result = Some(body);
                }
                WinHttpCloseHandle(r);
            }
            WinHttpCloseHandle(c);
        }
        WinHttpCloseHandle(s);
        result
    }
}


/// Локальный IP: через какой адрес система пойдёт в интернет (пакеты при этом не отправляются).
pub fn local_ip() -> Option<String> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("8.8.8.8:53").ok()?;
    let ip = s.local_addr().ok()?.ip().to_string();
    if ip.starts_with("0.") || ip.starts_with("169.254") { None } else { Some(ip) }
}

// ---------------------------------------------------------------- тест скорости (Cloudflare)

struct Http {
    s: *mut core::ffi::c_void,
    c: *mut core::ffi::c_void,
}

impl Http {
    fn new(host: &str) -> Option<Http> {
        unsafe {
            let s = WinHttpOpen(w("Mozilla/5.0 NetMeter").as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                                std::ptr::null(), std::ptr::null(), 0);
            if s.is_null() {
                return None;
            }
            WinHttpSetTimeouts(s, 8000, 8000, 15000, 15000);
            let c = WinHttpConnect(s, w(host).as_ptr(), 443, 0);
            if c.is_null() {
                WinHttpCloseHandle(s);
                return None;
            }
            Some(Http { s, c })
        }
    }

    /// Запрос; `on_chunk` получает число прочитанных байт и может вернуть false, чтобы остановиться.
    fn request(&self, verb: &str, path: &str, body: &[u8], mut on_chunk: impl FnMut(&[u8]) -> bool) -> bool {
        unsafe {
            let r = WinHttpOpenRequest(self.c, w(verb).as_ptr(), w(path).as_ptr(), std::ptr::null(),
                                       std::ptr::null(), std::ptr::null(), WINHTTP_FLAG_SECURE);
            if r.is_null() {
                return false;
            }
            let hdr = w("Content-Type: application/octet-stream");
            let (hp, hl) = if body.is_empty() { (std::ptr::null(), 0) } else { (hdr.as_ptr(), u32::MAX) };
            let mut ok = WinHttpSendRequest(r, hp, hl, body.as_ptr() as *const _, body.len() as u32,
                                            body.len() as u32, 0) != 0
                && WinHttpReceiveResponse(r, std::ptr::null_mut()) != 0;
            if ok {
                // сервер ответил ошибкой (лимит, блокировка) — это не данные для замера
                let mut code = 0u32;
                let mut len = 4u32;
                WinHttpQueryHeaders(r, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, std::ptr::null(),
                                    &mut code as *mut u32 as *mut _, &mut len, std::ptr::null_mut());
                ok = (200..300).contains(&code);
            }
            if ok {
                let mut chunk = vec![0u8; 65536];
                loop {
                    let mut got = 0u32;
                    if WinHttpReadData(r, chunk.as_mut_ptr() as *mut _, chunk.len() as u32, &mut got) == 0 {
                        ok = false;
                        break;
                    }
                    if got == 0 || !on_chunk(&chunk[..got as usize]) {
                        break;
                    }
                }
            }
            WinHttpCloseHandle(r);
            ok
        }
    }
}

impl Drop for Http {
    fn drop(&mut self) {
        unsafe {
            WinHttpCloseHandle(self.c);
            WinHttpCloseHandle(self.s);
        }
    }
}

#[derive(Default, Clone)]
pub struct SpeedTest {
    pub running: bool,
    pub phase: String,
    pub down: Option<f64>, // Мбит/с
    pub up: Option<f64>,
    pub ping: Option<f64>,
    /// разброс пинга (джиттер), мс
    pub jitter: Option<f64>,
    /// пинг во время загрузки — насколько сеть «тормозит» под нагрузкой
    pub loaded: Option<f64>,
    /// город сервера Cloudflare (код аэропорта, напр. ARN)
    pub colo: String,
    /// 0..1 — сколько теста пройдено
    pub frac: f64,
    /// скорость по ходу теста, Мбит/с: загрузка, потом отдача
    pub live_down: Vec<f64>,
    pub live_up: Vec<f64>,
    pub err: String,
}

pub type SpeedShared = std::sync::Arc<std::sync::Mutex<SpeedTest>>;

const SPEED_HOST: &str = "speed.cloudflare.com";

/// Время TCP-подключения к серверу теста, мс (ICMP Cloudflare часто режет — так точнее).
fn tcp_ping(ip: std::net::Ipv4Addr) -> Option<f64> {
    let t = Instant::now();
    let s = TcpStream::connect_timeout(&SocketAddr::from((ip, 443)), Duration::from_millis(1500)).ok()?;
    let ms = t.elapsed().as_secs_f64() * 1000.0;
    drop(s);
    Some(ms)
}

fn median(v: &mut Vec<f64>) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    Some(v[v.len() / 2])
}

/// Тест скорости через speed.cloudflare.com: пинг и джиттер, 10 с загрузки в 6 потоков (с пингом под нагрузкой),
/// 8 с отдачи в 4 потока. Первые 1,5 с каждой части — разгон, в итог не идут. Результат — в историю.
pub fn speedtest(st: SpeedShared) {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::Arc;
    const DOWN_S: f64 = 10.0;
    const UP_S: f64 = 8.0;
    const WARM: f64 = 1.5;
    const TOTAL: f64 = 2.0 + DOWN_S + UP_S;
    {
        let mut g = st.lock().unwrap();
        *g = SpeedTest { running: true, phase: "Пинг…".into(), ..Default::default() };
    }
    let fail = |why: &str| {
        let mut g = st.lock().unwrap();
        g.phase = "Ошибка".into();
        g.err = why.into();
        g.running = false;
    };
    let Some(ip) = resolve(SPEED_HOST) else { return fail("нет интернета или DNS не отвечает") };

    // --- пинг и джиттер, заодно город сервера ---
    let colo = https_get(SPEED_HOST, "/cdn-cgi/trace")
        .map(|b| String::from_utf8_lossy(&b).to_string())
        .and_then(|t| t.lines().find_map(|l| l.strip_prefix("colo=").map(|c| c.trim().to_string())))
        .unwrap_or_default();
    let mut pings = Vec::new();
    for i in 0..10 {
        if let Some(v) = tcp_ping(ip) {
            pings.push(v);
        }
        st.lock().unwrap().frac = (i + 1) as f64 / 10.0 * 2.0 / TOTAL;
        std::thread::sleep(Duration::from_millis(60));
    }
    if pings.is_empty() {
        return fail("сервер теста недоступен");
    }
    let jitter = if pings.len() > 1 {
        pings.windows(2).map(|w| (w[1] - w[0]).abs()).sum::<f64>() / (pings.len() - 1) as f64
    } else {
        0.0
    };
    let ping = pings.iter().cloned().fold(f64::MAX, f64::min);
    {
        let mut g = st.lock().unwrap();
        g.ping = Some(ping);
        g.jitter = Some(jitter);
        g.colo = colo.clone();
        g.phase = "Загрузка…".into();
    }

    // общий счётчик + замер скорости по ходу (каждые 250 мс) и итог без разгона
    let run = |threads: usize, secs: f64, up: bool, payload: Arc<Vec<u8>>| -> f64 {
        let total = Arc::new(AtomicU64::new(0));
        let t0 = Instant::now();
        let stop = t0 + Duration::from_secs_f64(secs);
        let hs: Vec<_> = (0..threads).map(|_| {
            let (total, payload) = (total.clone(), payload.clone());
            std::thread::spawn(move || {
                // одно соединение на поток — без нового TLS-рукопожатия на каждый запрос
                let Some(h) = Http::new(SPEED_HOST) else { return };
                while Instant::now() < stop {
                    let ok = if up {
                        let ok = h.request("POST", "/__up", &payload, |_| true);
                        if ok {
                            total.fetch_add(payload.len() as u64, Ordering::Relaxed);
                        }
                        ok
                    } else {
                        h.request("GET", "/__down?bytes=25000000", &[], |c| {
                            total.fetch_add(c.len() as u64, Ordering::Relaxed);
                            Instant::now() < stop
                        })
                    };
                    if !ok {
                        std::thread::sleep(Duration::from_millis(200));
                    }
                }
            })
        }).collect();
        let (mut warm_b, mut warm_t) = (None::<u64>, 0.0);
        let mut last = (0u64, 0.0f64);
        while hs.iter().any(|h| !h.is_finished()) {
            std::thread::sleep(Duration::from_millis(250));
            let (b, t) = (total.load(Ordering::Relaxed), t0.elapsed().as_secs_f64());
            if warm_b.is_none() && t >= WARM {
                warm_b = Some(b);
                warm_t = t;
            }
            let v = (b - last.0) as f64 * 8.0 / (t - last.1).max(0.01) / 1e6;
            last = (b, t);
            let avg = match warm_b {
                Some(wb) if t > warm_t + 0.5 => (b - wb) as f64 * 8.0 / (t - warm_t) / 1e6,
                _ => b as f64 * 8.0 / t.max(0.01) / 1e6,
            };
            let mut g = st.lock().unwrap();
            if up {
                g.live_up.push(v);
                g.up = Some(avg);
                g.frac = ((2.0 + DOWN_S + t.min(UP_S)) / TOTAL).min(1.0);
            } else {
                g.live_down.push(v);
                g.down = Some(avg);
                g.frac = (2.0 + t.min(DOWN_S)) / TOTAL;
            }
        }
        let (b, t) = (total.load(Ordering::Relaxed), t0.elapsed().as_secs_f64());
        match warm_b {
            Some(wb) if t > warm_t + 0.5 && b > wb => (b - wb) as f64 * 8.0 / (t - warm_t) / 1e6,
            _ => b as f64 * 8.0 / t.max(0.01) / 1e6,
        }
    };

    // --- загрузка + пинг под нагрузкой ---
    let busy = Arc::new(AtomicBool::new(true));
    let lp = {
        let busy = busy.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs_f64(WARM));
            let mut v = Vec::new();
            while busy.load(Ordering::Relaxed) {
                if let Some(p) = tcp_ping(ip) {
                    v.push(p);
                }
                std::thread::sleep(Duration::from_millis(400));
            }
            median(&mut v)
        })
    };
    let down = run(6, DOWN_S, false, Arc::new(Vec::new()));
    busy.store(false, Ordering::Relaxed);
    let loaded = lp.join().ok().flatten();
    {
        let mut g = st.lock().unwrap();
        g.down = Some(down);
        g.loaded = loaded;
        if down <= 0.0 {
            drop(g);
            return fail("сервер теста недоступен");
        }
        g.phase = "Отдача…".into();
    }

    // --- отдача ---
    let payload: Arc<Vec<u8>> = Arc::new({
        // «случайные» данные, чтобы их не сжали по дороге
        let mut x: u64 = 0x9E3779B97F4A7C15 ^ Instant::now().elapsed().as_nanos() as u64 ^ down.to_bits();
        (0..2_000_000).map(|_| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x as u8 }).collect()
    });
    let up = run(4, UP_S, true, payload);
    let res = {
        let mut g = st.lock().unwrap();
        g.up = Some(up);
        g.frac = 1.0;
        g.phase = "Готово".into();
        g.running = false;
        g.clone()
    };
    history_add(&res);
}

// ---------------------------------------------------------------- история замеров

fn history_path() -> std::path::PathBuf {
    crate::util::data_dir().join("speedtests.json")
}

/// Замер из истории: (когда, загрузка, отдача, пинг, джиттер, пинг под нагрузкой, город)
#[derive(Clone)]
pub struct SpeedRecord {
    pub when: String,
    pub down: f64,
    pub up: f64,
    pub ping: f64,
    pub jitter: f64,
    pub loaded: Option<f64>,
    pub colo: String,
}

pub fn history() -> Vec<SpeedRecord> {
    let v = crate::store::load_json(&history_path());
    v.as_array().into_iter().flatten().filter_map(|r| Some(SpeedRecord {
        when: r["when"].as_str()?.to_string(),
        down: r["down"].as_f64()?,
        up: r["up"].as_f64().unwrap_or(0.0),
        ping: r["ping"].as_f64().unwrap_or(0.0),
        jitter: r["jitter"].as_f64().unwrap_or(0.0),
        loaded: r["loaded"].as_f64(),
        colo: r["colo"].as_str().unwrap_or("").to_string(),
    })).collect()
}

fn history_add(t: &SpeedTest) {
    let mut v = match crate::store::load_json(&history_path()) {
        serde_json::Value::Array(a) => a,
        _ => Vec::new(),
    };
    v.push(serde_json::json!({
        "when": crate::util::now_string(), "down": t.down.unwrap_or(0.0), "up": t.up.unwrap_or(0.0),
        "ping": t.ping.unwrap_or(0.0), "jitter": t.jitter.unwrap_or(0.0), "loaded": t.loaded, "colo": t.colo,
    }));
    let n = v.len();
    if n > 100 {
        v.drain(..n - 100);
    }
    crate::store::save_json(&history_path(), &serde_json::Value::Array(v));
}

pub fn history_clear() {
    let _ = std::fs::remove_file(history_path());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn windows_loopback_echo() {
        let ping = Pinger::new().icmp(Ipv4Addr::LOCALHOST, 1000);
        assert!(ping.is_some());
    }

    #[test]
    fn raknet_accepts_only_matching_pong() {
        let p = Pinger::new();
        for valid in [true, false] {
            let server = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let port = server.local_addr().unwrap().port();
            server.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let h = std::thread::spawn(move || {
                let mut req = [0u8; 64];
                let (_, addr) = server.recv_from(&mut req).unwrap();
                let mut res = [0u8; 33];
                res[0] = 0x1c;
                res[1..9].copy_from_slice(&req[1..9]);
                res[17..].copy_from_slice(&req[9..25]);
                if !valid { res[2] ^= 1; }
                server.send_to(&res, addr).unwrap();
            });
            let result = p.udp(Ipv4Addr::LOCALHOST, port, 1000);
            h.join().unwrap();
            assert_eq!(result.is_some(), valid);
        }
    }
}
