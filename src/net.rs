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
    unsafe {
        let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
        if GetIfTable2(&mut table) != NO_ERROR || table.is_null() {
            return out;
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
            out.insert(r.InterfaceLuid.Value, (r.InOctets, r.OutOctets));
        }
        FreeMibTable(table as *const _);
    }
    out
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
        if status == 0 { Some(rtt as f64) } else { None }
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
        let t = Instant::now();
        s.send_to(&pkt, (ip, port)).ok()?;
        let mut b = [0u8; 2048];
        s.recv_from(&mut b).ok()?;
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
    fn request(&self, verb: &str, path: &str, body: &[u8], mut on_chunk: impl FnMut(usize) -> bool) -> bool {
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
                let mut chunk = vec![0u8; 65536];
                loop {
                    let mut got = 0u32;
                    if WinHttpReadData(r, chunk.as_mut_ptr() as *mut _, chunk.len() as u32, &mut got) == 0 {
                        ok = false;
                        break;
                    }
                    if got == 0 || !on_chunk(got as usize) {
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
    pub err: String,
}

pub type SpeedShared = std::sync::Arc<std::sync::Mutex<SpeedTest>>;

/// Тест скорости через speed.cloudflare.com: пинг, 8 с загрузки в 4 потока, 7 с отдачи в 3 потока.
pub fn speedtest(st: SpeedShared) {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;
    const HOST: &str = "speed.cloudflare.com";
    {
        let mut g = st.lock().unwrap();
        *g = SpeedTest { running: true, phase: "Пинг…".into(), ..Default::default() };
    }
    let p = Pinger::new();
    let ping = resolve(HOST).and_then(|ip| {
        (0..4).filter_map(|_| p.icmp(ip, 1000)).fold(None, |a: Option<f64>, v| Some(a.map_or(v, |a| a.min(v))))
    });
    st.lock().unwrap().ping = ping;

    // --- загрузка ---
    st.lock().unwrap().phase = "Загрузка…".into();
    let total = Arc::new(AtomicU64::new(0));
    let stop = Instant::now() + Duration::from_secs(8);
    let t0 = Instant::now();
    let hs: Vec<_> = (0..4).map(|_| {
        let total = total.clone();
        std::thread::spawn(move || {
            while Instant::now() < stop {
                let ok = Http::new(HOST).map_or(false, |h| h.request("GET", "/__down?bytes=50000000", &[], |n| {
                    total.fetch_add(n as u64, Ordering::Relaxed);
                    Instant::now() < stop
                }));
                if !ok {
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
        })
    }).collect();
    while hs.iter().any(|h| !h.is_finished()) {
        std::thread::sleep(Duration::from_millis(250));
        let v = total.load(Ordering::Relaxed) as f64 * 8.0 / t0.elapsed().as_secs_f64().max(0.01) / 1e6;
        st.lock().unwrap().down = Some(v);
    }
    let got = total.load(Ordering::Relaxed);
    st.lock().unwrap().down = Some(got as f64 * 8.0 / t0.elapsed().as_secs_f64().max(0.01) / 1e6);
    if got == 0 {
        let mut g = st.lock().unwrap();
        g.phase = "Ошибка".into();
        g.err = "сервер теста недоступен".into();
        g.running = false;
        return;
    }

    // --- отдача ---
    st.lock().unwrap().phase = "Отдача…".into();
    let payload: Arc<Vec<u8>> = Arc::new({
        // «случайные» данные, чтобы их не сжали по дороге
        let mut x: u64 = 0x9E3779B97F4A7C15 ^ t0.elapsed().as_nanos() as u64;
        (0..2_000_000).map(|_| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x as u8 }).collect()
    });
    let sent = Arc::new(AtomicU64::new(0));
    let stop = Instant::now() + Duration::from_secs(7);
    let t0 = Instant::now();
    let hs: Vec<_> = (0..3).map(|_| {
        let (sent, payload) = (sent.clone(), payload.clone());
        std::thread::spawn(move || {
            while Instant::now() < stop {
                if Http::new(HOST).map_or(false, |h| h.request("POST", "/__up", &payload, |_| true)) {
                    sent.fetch_add(payload.len() as u64, Ordering::Relaxed);
                } else {
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
        })
    }).collect();
    while hs.iter().any(|h| !h.is_finished()) {
        std::thread::sleep(Duration::from_millis(250));
        let v = sent.load(Ordering::Relaxed) as f64 * 8.0 / t0.elapsed().as_secs_f64().max(0.01) / 1e6;
        st.lock().unwrap().up = Some(v);
    }
    let mut g = st.lock().unwrap();
    g.up = Some(sent.load(Ordering::Relaxed) as f64 * 8.0 / t0.elapsed().as_secs_f64().max(0.01) / 1e6);
    g.phase = "Готово".into();
    g.running = false;
}
