//! Поиск сервера GTA 5 / RAGE MP, к которому подключена игра, и окна настроек пинга:
//! «Свой адрес», «Подогнать под пинг в CS2», «Свой лимит трафика».
//! TCP-подключения берём из таблицы Windows, UDP — из сетевых событий Windows (ETW Kernel-Network)
//! прямо в программе, без logman/PowerShell. Для UDP нужны права администратора.

use std::collections::{HashMap, HashSet};
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Map, Value};
use windows_sys::core::GUID;
use windows_sys::Win32::NetworkManagement::IpHelper::*;
use windows_sys::Win32::System::Diagnostics::Etw::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::net::Pinger;
use crate::ping::{region_name, RELAYLESS, STAT_REGIONS};
use crate::ui::{self, Font};
use crate::util::*;
use crate::{with_app, App};

const GAME_PROCS: &[&str] = &["gta5.exe", "gta5_enhanced.exe", "ragemp_v.exe", "ragemp_game_ui.exe",
                              "playgtav.exe", "gtavlauncher.exe"];

const CLOUDFLARE: &[(&str, u8)] = &[
    ("104.16.0.0", 13), ("172.64.0.0", 13), ("162.158.0.0", 15), ("188.114.96.0", 20), ("141.101.64.0", 18),
    ("108.162.192.0", 18), ("190.93.240.0", 20), ("197.234.240.0", 22), ("198.41.128.0", 17),
    ("173.245.48.0", 20), ("103.21.244.0", 22), ("103.22.200.0", 22), ("103.31.4.0", 22), ("131.0.72.0", 22),
];

pub fn is_cloudflare(ip: Ipv4Addr) -> bool {
    let v = u32::from(ip);
    CLOUDFLARE.iter().any(|(net, bits)| {
        let n = u32::from(net.parse::<Ipv4Addr>().unwrap());
        let mask = if *bits == 0 { 0 } else { u32::MAX << (32 - bits) };
        v & mask == n & mask
    })
}

fn is_public(ip: Ipv4Addr) -> bool {
    !(ip.is_private() || ip.is_loopback() || ip.is_link_local() || ip.is_multicast() || ip.is_unspecified()
        || ip.is_broadcast() || ip.octets()[0] == 0)
}

#[derive(Clone)]
pub struct Found {
    pub ip: Ipv4Addr,
    pub port: u16,
    pub proc_: String,
    pub n: u32,
    pub udp: bool,
    pub cf: bool,
    pub ms: String,
}

pub const GTA_PROCS: &[&str] = GAME_PROCS;

pub fn game_pids() -> HashMap<u32, String> {
    processes().into_iter()
        .filter(|(_, _, n)| GAME_PROCS.contains(&n.as_str()) || n.contains("rage") || n.contains("nova"))
        .map(|(p, _, n)| (p, n)).collect()
}

/// TCP-подключения процессов игры (таблица Windows, прав администратора не нужно).
fn tcp_conns(pids: &HashMap<u32, String>) -> Vec<Found> {
    let mut found: HashMap<(Ipv4Addr, u16), Found> = HashMap::new();
    unsafe {
        let mut size = 0u32;
        GetExtendedTcpTable(std::ptr::null_mut(), &mut size, 0, 2, TCP_TABLE_OWNER_PID_ALL, 0);
        let mut buf = vec![0u8; size as usize + 4096];
        size = buf.len() as u32;
        if GetExtendedTcpTable(buf.as_mut_ptr() as *mut _, &mut size, 0, 2, TCP_TABLE_OWNER_PID_ALL, 0) != 0 {
            return Vec::new();
        }
        let t = &*(buf.as_ptr() as *const MIB_TCPTABLE_OWNER_PID);
        let rows = std::slice::from_raw_parts(t.table.as_ptr(), t.dwNumEntries as usize);
        for r in rows {
            let Some(name) = pids.get(&r.dwOwningPid) else { continue };
            let ip = Ipv4Addr::from(r.dwRemoteAddr.to_le_bytes());
            let port = u16::from_be((r.dwRemotePort & 0xffff) as u16);
            if !is_public(ip) || port == 0 {
                continue;
            }
            found.entry((ip, port)).or_insert_with(|| Found {
                ip, port, proc_: name.clone(), n: 0, udp: false, cf: false, ms: "…".into(),
            }).n += 1;
        }
    }
    found.into_values().collect()
}

// ---------------------------------------------------------------- UDP через ETW

/// Провайдер Microsoft-Windows-Kernel-Network.
const KERNEL_NETWORK: GUID = GUID::from_u128(0x7dd42a49_5329_4832_8dfd_43d979153a88);

struct Collect {
    pids: HashSet<u32>,
    hits: HashMap<(Ipv4Addr, u16), (u32, u32)>, // (адрес, порт) -> (pid, пакетов)
}

static COLLECT: Mutex<Option<Collect>> = Mutex::new(None);

unsafe extern "system" fn on_event(rec: *mut EVENT_RECORD) {
    let r = &*rec;
    let id = r.EventHeader.EventDescriptor.Id;
    // 42 — отправка UDP (IPv4), 43 — приём
    if (id != 42 && id != 43) || r.UserData.is_null() || r.UserDataLength < 20 {
        return;
    }
    let b = std::slice::from_raw_parts(r.UserData as *const u8, r.UserDataLength as usize);
    let pid = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let mut g = COLLECT.lock().unwrap();
    let Some(c) = g.as_mut() else { return };
    let pid = if c.pids.contains(&pid) { pid } else if c.pids.contains(&r.EventHeader.ProcessId) { r.EventHeader.ProcessId } else { return };
    for (ip, port) in [(Ipv4Addr::new(b[8], b[9], b[10], b[11]), u16::from_be_bytes([b[16], b[17]])),
                       (Ipv4Addr::new(b[12], b[13], b[14], b[15]), u16::from_be_bytes([b[18], b[19]]))] {
        if is_public(ip) && port != 0 {
            c.hits.entry((ip, port)).or_insert((pid, 0)).1 += 1;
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
        p.LoggerNameOffset = std::mem::size_of::<EVENT_TRACE_PROPERTIES>() as u32;
    }
    buf
}

/// Слушаем сетевые события Windows `secs` секунд: куда процессы игры шлют UDP-пакеты.
pub fn capture_udp(pids: &HashMap<u32, String>, secs: u64) -> Result<Vec<Found>, String> {
    // одна сессия ETW за раз (окно поиска и автопинг не мешают друг другу)
    static ONE: Mutex<()> = Mutex::new(());
    let _guard = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let mut name = w("NetMeterNet");
    unsafe {
        let mut props = trace_props(&name);
        ControlTraceW(CONTROLTRACE_HANDLE { Value: 0 }, name.as_ptr(), props.as_mut_ptr() as *mut _, 1); // старую — стоп
        let mut props = trace_props(&name);
        let mut h = CONTROLTRACE_HANDLE { Value: 0 };
        let e = StartTraceW(&mut h, name.as_ptr(), props.as_mut_ptr() as *mut _);
        if e != 0 {
            return Err(if e == 5 { "нужны права администратора".into() } else { format!("ошибка ETW {e}") });
        }
        let e = EnableTraceEx2(h, &KERNEL_NETWORK, 1, 5, 0x10 /* IPv4 */, 0, 0, std::ptr::null());
        if e != 0 {
            ControlTraceW(h, name.as_ptr(), props.as_mut_ptr() as *mut _, 1);
            return Err(format!("ошибка ETW {e}"));
        }
        *COLLECT.lock().unwrap() = Some(Collect { pids: pids.keys().copied().collect(), hits: HashMap::new() });
        let mut lf: EVENT_TRACE_LOGFILEW = std::mem::zeroed();
        lf.LoggerName = name.as_mut_ptr();
        lf.Anonymous1.ProcessTraceMode = 0x0000_0100 | 0x1000_0000; // REAL_TIME | EVENT_RECORD
        lf.Anonymous2.EventRecordCallback = Some(on_event);
        let th = OpenTraceW(&mut lf);
        if th.Value == u64::MAX {
            ControlTraceW(h, name.as_ptr(), props.as_mut_ptr() as *mut _, 1);
            return Err("не удалось открыть сессию ETW".into());
        }
        let tv = th.Value;
        let worker = std::thread::spawn(move || {
            let th = PROCESSTRACE_HANDLE { Value: tv };
            ProcessTrace(&th, 1, std::ptr::null(), std::ptr::null());
        });
        std::thread::sleep(Duration::from_secs(secs));
        ControlTraceW(h, name.as_ptr(), props.as_mut_ptr() as *mut _, 1);
        CloseTrace(PROCESSTRACE_HANDLE { Value: tv });
        let _ = worker.join();
    }
    let c = COLLECT.lock().unwrap().take();
    let mut out: Vec<Found> = c.map(|c| c.hits.into_iter().map(|((ip, port), (pid, n))| Found {
        ip, port, proc_: pids.get(&pid).cloned().unwrap_or_default(), n, udp: true, cf: false, ms: "…".into(),
    }).collect()).unwrap_or_default();
    out.sort_by(|a, b| b.n.cmp(&a.n));
    Ok(out)
}

// ---------------------------------------------------------------- окно поиска

#[derive(Default)]
struct FindState {
    busy: bool,
    done: bool,
    items: Vec<Found>,
    status: String,
}

fn search(st: Arc<Mutex<FindState>>) {
    {
        let mut g = st.lock().unwrap();
        g.busy = true;
        g.status = if is_admin() {
            "Слушаю сетевой трафик игры 6 секунд… Не выходи с сервера.".into()
        } else {
            "Для поиска UDP-сервера нужны права администратора: ПКМ → Настройки → «Запускать от имени \
             администратора». Пока ищу только TCP…".into()
        };
    }
    std::thread::spawn(move || {
        let pids = game_pids();
        let mut items = Vec::new();
        let mut note = String::new();
        if is_admin() && !pids.is_empty() {
            match capture_udp(&pids, 6) {
                Ok(v) => items = v,
                Err(e) => note = e,
            }
        }
        let mut tcp = tcp_conns(&pids);
        tcp.sort_by_key(|d| (!(d.port == 22005 || d.port == 22006), std::cmp::Reverse(d.n)));
        items.extend(tcp);
        for d in items.iter_mut() {
            d.cf = is_cloudflare(d.ip) || d.port == 80 || d.port == 443;
        }
        items.sort_by_key(|d| (d.cf, !d.udp, std::cmp::Reverse(d.n)));
        items.truncate(12);
        let p = Pinger::new();
        for d in items.iter_mut() {
            let mut ms = p.icmp(d.ip, 800);
            if ms.is_none() {
                ms = if d.udp { p.tcp(d.ip, d.port.wrapping_add(1), 800) } else { p.tcp(d.ip, d.port, 800) };
            }
            d.ms = ms.map_or("пинг закрыт".into(), |v| format!("{v:.0} мс"));
        }
        let mut g = st.lock().unwrap();
        g.status = if pids.is_empty() {
            "Игра не запущена: не нашёл GTA5.exe / RAGE MP. Зайди на сервер и нажми «Искать».".into()
        } else if items.is_empty() {
            "Подключений игры не найдено. Убедись, что ты на сервере, и нажми «Искать» ещё раз. Если всё равно \
             пусто — открой «Монитор ресурсов» → Сеть → Сетевая активность, найди GTA5.exe, посмотри адрес и \
             впиши его через «Свой адрес…».".into()
        } else if items.iter().any(|d| d.udp && !d.cf) {
            "Сервер игры — строка UDP с наибольшим числом пакетов (отмечена ★). Адреса Cloudflare и порт 443 — \
             это сайты/меню, не сервер. Нажми на нужную строку.".into()
        } else {
            "UDP-трафик игры не найден. Убедись, что ты стоишь на сервере (не в меню), и нажми «Искать» ещё раз. \
             Адреса Cloudflare и порт 443 — это не сервер.".into()
        };
        if !note.is_empty() {
            g.status += &format!("\n(UDP: {note})");
        }
        g.items = items;
        g.busy = false;
        g.done = true;
    });
}

impl App {
    pub fn save_custom(&mut self, name: &str, addr: &str) {
        let mut list: Vec<Value> = self.cfg.v.get("custom_targets").and_then(|v| v.as_array()).cloned()
            .unwrap_or_default().into_iter()
            .filter(|c| c.get("addr").and_then(|a| a.as_str()) != Some(addr)).collect();
        list.insert(0, json!({"name": if name.is_empty() { addr } else { name }, "addr": addr}));
        list.truncate(8);
        self.cfg.set("custom_targets", Value::Array(list));
        self.set_target(addr);
    }

    pub fn clear_custom(&mut self) {
        if ui::msg(self.hwnd, "Удалить все свои адреса из списка?", MB_YESNO | MB_ICONQUESTION) != IDYES {
            return;
        }
        let target = self.ping.lock().unwrap().target.clone();
        if self.cfg.custom_targets().iter().any(|(_, a)| *a == target) {
            self.set_target("sto");
        }
        self.cfg.set("custom_targets", json!([]));
    }

    pub fn clear_offsets(&mut self) {
        self.cfg.set("ping_offsets", json!({}));
        self.cfg.set("ping_offset", json!(0));
        self.render();
    }
}

pub fn open_find_game() {
    let st = Arc::new(Mutex::new(FindState::default()));
    search(st.clone());
    ui::open("Сервер игры — GTA 5 / RAGE MP", 520.0, 300, Box::new(move |u| {
        let g = st.lock().unwrap();
        u.text("Зайди в игру на сервер (например NOVA RP) и нажми «Искать». Программа покажет, к каким адресам \
                подключена игра. Нажми на нужный — пинг будет считаться до него.", ui::FG);
        u.gap(10.0);
        let star_ip = g.items.iter().find(|d| d.udp && !d.cf).map(|d| (d.ip, d.port));
        let mut picked: Option<String> = None;
        for d in &g.items {
            let star = if star_ip == Some((d.ip, d.port)) { "★ " } else { "" };
            let tag = if d.cf { "  · Cloudflare / сайт" } else { "" };
            let left = format!("{star}{}:{}   {}{tag}", d.ip, d.port, if d.udp { "UDP" } else { "TCP" });
            let right = format!("{}   {}   пакетов {}", d.proc_, d.ms, d.n);
            if u.list_row(&left, &right, if d.cf { ui::DIM } else { ui::FG }, star_ip == Some((d.ip, d.port))) {
                picked = Some(format!("{}:{}", d.ip, d.port));
            }
        }
        u.gap(6.0);
        u.text(&g.status, ui::DIM);
        let busy = g.busy;
        drop(g);
        u.gap(10.0);
        let mut name = String::new();
        u.row(|u| {
            u.cell("Название:", ui::DIM, 80.0);
            name = u.edit(1, "NOVA RP", 220.0);
        });
        u.gap(12.0);
        let mut keep = true;
        u.row(|u| {
            if u.button(if busy { "Ищу…" } else { "Искать" }, true) && !busy {
                search(st.clone());
            }
            if u.button("Монитор ресурсов", false) {
                shell_open("resmon.exe");
            }
            if u.button("Свой адрес…", false) {
                open_custom_address();
                keep = false;
            }
        });
        if let Some(addr) = picked {
            let nm = if name.trim().is_empty() { "Сервер игры".to_string() } else { name.trim().to_string() };
            with_app(|a| a.save_custom(&nm, &addr));
            ui::msg(u.hwnd, &format!("Теперь пинг считается до {addr}."), MB_ICONINFORMATION);
            keep = false;
        }
        keep
    }));
}

pub fn open_custom_address() {
    let mut err = String::new();
    ui::open("Свой адрес", 420.0, 0, Box::new(move |u| {
        u.text("Адрес сервера — IP или сайт, можно с портом (например 185.71.66.10:22005 или mirage.novarp.ru:22005):", ui::FG);
        u.gap(6.0);
        let addr = u.edit(1, "", 0.0);
        u.gap(10.0);
        u.text("Как назвать (например NOVA RP):", ui::FG);
        u.gap(6.0);
        let name = u.edit(2, "", 0.0);
        if !err.is_empty() {
            u.gap(6.0);
            u.text(&err, ui::BAD);
        }
        u.gap(12.0);
        let mut keep = true;
        u.row(|u| {
            if u.button("Сохранить", true) {
                let a = addr.trim().trim_start_matches("http://").trim_start_matches("https://").trim_end_matches('/').to_string();
                if a.is_empty() || a.contains(' ') {
                    err = "Впиши адрес.".into();
                } else {
                    let n = if name.trim().is_empty() { a.clone() } else { name.trim().to_string() };
                    with_app(|app| app.save_custom(&n, &a));
                    keep = false;
                }
            }
            if u.button("Отмена", false) {
                keep = false;
            }
        });
        keep
    }));
}

/// Вписать пинг из CS2 по регионам — программа запомнит разницу (поправку) для каждого.
pub fn open_calibrate() {
    let mut info = String::new();
    ui::open("Подогнать пинг под CS2", 440.0, 1000, Box::new(move |u| {
        let Some((regions, pops, offs)) = with_app(|a| {
            let p = a.ping.lock().unwrap();
            (p.regions.clone(), p.pops.clone(),
             a.cfg.v.get("ping_offsets").and_then(|v| v.as_object()).cloned().unwrap_or_default())
        }) else { u.skip(); return true };
        u.text("В CS2 открой Настройки → Игра → «Максимальный допустимый пинг в подбираемом матче». Там список \
                регионов с пингом. Впиши эти числа в правый столбец (можно не все) и нажми «Сохранить». Программа \
                запомнит разницу для каждого региона.", ui::FG);
        u.gap(10.0);
        u.row(|u| {
            u.cell("Регион", ui::DIM, 130.0);
            u.cell("Замер NetMeter", ui::DIM, 140.0);
            u.cell("Пинг в CS2", ui::DIM, 80.0);
        });
        u.gap(4.0);
        let codes: Vec<&str> = STAT_REGIONS.iter().copied().filter(|c| !pops.is_object() || pops.get(*c).is_some()).collect();
        let mut vals: Vec<(String, String)> = Vec::new();
        for (i, code) in codes.iter().enumerate() {
            let approx = if RELAYLESS.iter().any(|(c, _)| c == code) { " ≈" } else { "" };
            let meas = regions.get(*code).copied().flatten();
            let o = offs.get(*code).and_then(|v| v.as_f64()).unwrap_or(0.0);
            let mut txt = meas.map_or("…".to_string(), |v| format!("{v:.0} мс"));
            if meas.is_some() && o != 0.0 {
                txt += &format!("  ({o:+.0})");
            }
            let mut val = String::new();
            u.row(|u| {
                u.cell(&format!("{}{approx}", region_name(code).unwrap_or(code)), ui::FG, 130.0);
                u.cell(&format!("сейчас {txt}"), ui::DIM, 140.0);
                val = u.edit(10 + i as u32, "", 80.0);
            });
            u.gap(3.0);
            vals.push((code.to_string(), val));
        }
        if !info.is_empty() {
            u.gap(6.0);
            u.text(&info, ui::GOOD);
        }
        u.gap(12.0);
        let mut keep = true;
        u.row(|u| {
            if u.button("Сохранить", true) {
                let mut new: Map<String, Value> = offs.clone();
                let (mut done, mut skipped) = (Vec::new(), Vec::new());
                for (code, s) in &vals {
                    let s = s.trim().replace(',', ".");
                    if s.is_empty() {
                        continue;
                    }
                    let nm = region_name(code).unwrap_or(code);
                    match (s.parse::<f64>(), regions.get(code).copied().flatten()) {
                        (Ok(game), Some(meas)) => {
                            let o = (game.round() - meas.round()).clamp(-60.0, 150.0) as i64;
                            new.insert(code.clone(), json!(o));
                            done.push(format!("{nm}: {o:+} мс"));
                        }
                        _ => skipped.push(nm.to_string()),
                    }
                }
                with_app(|a| {
                    a.cfg.set("ping_offsets", Value::Object(new));
                    a.cfg.set("ping_offset", json!(0));
                    a.render();
                });
                let mut m = if done.is_empty() { "Ничего не изменено.".to_string() } else { format!("Поправки сохранены:\n{}", done.join("\n")) };
                if !skipped.is_empty() {
                    m += &format!("\n\nПропущено (нет замера или не число): {}", skipped.join(", "));
                }
                ui::msg(u.hwnd, &m, MB_ICONINFORMATION);
                keep = false;
            }
            if u.button("Сбросить поправки", false) {
                with_app(|a| a.clear_offsets());
                for i in 0..vals.len() {
                    u.set_edit(10 + i as u32, "");
                }
                info = "Поправки сброшены — снова стандартные (+12 мс к пингу до релея).".into();
            }
        });
        keep
    }));
}

pub fn open_custom_limit() {
    let cur = with_app(|a| a.cfg.f("month_limit_gb").unwrap_or(0.0)).unwrap_or(0.0);
    let mut err = String::new();
    ui::open("Лимит трафика", 340.0, 0, Box::new(move |u| {
        u.text("Лимит трафика в месяц, ГБ (0 — без лимита):", ui::FG);
        u.gap(6.0);
        let v = u.edit(1, &if cur > 0.0 { format!("{cur}") } else { "0".into() }, 120.0);
        if !err.is_empty() {
            u.gap(6.0);
            u.text_f(&err, ui::BAD, Font::Norm);
        }
        u.gap(12.0);
        let mut keep = true;
        u.row(|u| {
            if u.button("Сохранить", true) {
                match v.trim().replace(',', ".").parse::<f64>() {
                    Ok(x) if x >= 0.0 => {
                        with_app(|a| {
                            a.cfg.set("month_limit_gb", json!(x));
                            a.render();
                        });
                        keep = false;
                    }
                    _ => err = "Нужно число, например 100 или 0.5".into(),
                }
            }
            if u.button("Отмена", false) {
                keep = false;
            }
        });
        keep
    }));
}
