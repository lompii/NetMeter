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
    pub host: String,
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

fn arp(ip: Ipv4Addr) -> Option<String> {
    unsafe {
        let mut mac = [0u8; 8];
        let mut len = 6u32;
        let r = SendARP(u32::from_le_bytes(ip.octets()), 0, mac.as_mut_ptr() as *mut _, &mut len);
        (r == 0 && len == 6 && mac[..6].iter().any(|b| *b != 0)).then(|| {
            mac[..6].iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":")
        })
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
        let h = from_w(&host);
        // «телефон.lan» / «tv.local» → без домашнего домена
        let h = h.split('.').next().unwrap_or("").to_string();
        if h.parse::<Ipv4Addr>().is_ok() { String::new() } else { h }
    }
}

/// Скрытый (случайный) MAC — так делают современные телефоны и планшеты.
pub fn random_mac(mac: &str) -> bool {
    u8::from_str_radix(mac.get(0..2).unwrap_or("00"), 16).map_or(false, |b| b & 0x02 != 0)
}

/// Опросить подсеть (до 254 адресов, 32 потока). Результат — в `st`.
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
        {
            let mut g = st.lock().unwrap();
            g.progress = (0, hosts.len());
            g.own_ip = Some(ip);
            g.gateway = gw;
        }
        let hosts = Arc::new(hosts);
        let next = Arc::new(AtomicUsize::new(0));
        let out: Arc<Mutex<Vec<Found>>> = Arc::new(Mutex::new(Vec::new()));
        let workers: Vec<_> = (0..32).map(|_| {
            let (hosts, next, out, st) = (hosts.clone(), next.clone(), out.clone(), st.clone());
            std::thread::spawn(move || loop {
                let i = next.fetch_add(1, Ordering::SeqCst);
                let Some(a) = hosts.get(i).copied() else { break };
                if let Some(mac) = arp(a) {
                    let host = host_name(a);
                    out.lock().unwrap().push(Found { ip: a, mac, host });
                }
                st.lock().unwrap().progress.0 += 1;
            })
        }).collect();
        for w in workers {
            let _ = w.join();
        }
        let mut found = out.lock().unwrap().clone();
        found.sort_by_key(|f| u32::from(f.ip));
        let mut g = st.lock().unwrap();
        g.found = found;
        g.when = Some(Instant::now());
        g.busy = false;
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
}

impl Default for Lan {
    fn default() -> Self {
        let known = match load_json(&data_dir().join("lan.json")) {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        Lan { baseline: known.is_empty(), known, scan: Default::default(), next_auto: None, seen_when: None }
    }
}

impl Lan {
    fn save(&self) {
        save_json(&data_dir().join("lan.json"), &Value::Object(self.known.clone()));
    }

    /// Учесть результат опроса; вернуть новые незнакомые устройства.
    fn absorb(&mut self) -> Vec<Found> {
        let (when, found) = {
            let g = self.scan.lock().unwrap();
            (g.when, g.found.clone())
        };
        if when.is_none() || when == self.seen_when {
            return Vec::new();
        }
        self.seen_when = when;
        let t = now_s();
        let mut new = Vec::new();
        for f in found {
            let e = self.known.entry(f.mac.clone()).or_insert_with(|| {
                new.push(f.clone());
                json!({ "first": t, "trusted": false, "name": "" })
            });
            if let Some(o) = e.as_object_mut() {
                o.insert("last".into(), json!(t));
                o.insert("ip".into(), json!(f.ip.to_string()));
                if !f.host.is_empty() {
                    o.insert("host".into(), json!(f.host));
                }
            }
        }
        self.save();
        if self.baseline {
            self.baseline = false;
            return Vec::new();
        }
        new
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
    let name = v.get("name").and_then(|x| x.as_str()).unwrap_or("");
    let host = v.get("host").and_then(|x| x.as_str()).unwrap_or("");
    if !name.is_empty() {
        return name.into();
    }
    if gw {
        return "Роутер".into();
    }
    if own {
        return "Этот ПК".into();
    }
    if !host.is_empty() {
        return host.into();
    }
    if random_mac(mac) {
        "Телефон или планшет (скрытый MAC)".into()
    } else {
        "Неизвестное устройство".into()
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
        let name = if !f.host.is_empty() { f.host.clone() } else if random_mac(&f.mac) {
            "Телефон или планшет (скрытый MAC)".into() } else { "Неизвестное устройство".into() };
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
