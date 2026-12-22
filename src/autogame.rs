//! Автопинг: зашёл в игру и началась катка — NetMeter сам находит игровой сервер
//! (по UDP-трафику игры, через события Windows) и показывает пинг до него.
//! Катка кончилась или игра закрыта — пинг снова до выбранного вручную адреса.
//! Нужны права администратора (без них Windows не даёт смотреть сетевые события).

use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, SocketAddr, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

use crate::game::{self, Found};
use crate::ping::Status;
use crate::util::*;
use crate::App;

/// Игры, которые узнаём сразу (остальные — если развёрнуты на весь экран).
const KNOWN: &[&str] = &[
    "cs2.exe", "csgo.exe", "dota2.exe", "deadlock.exe", "project8.exe", "gta5.exe", "gta5_enhanced.exe",
    "ragemp_v.exe", "playgtav.exe", "valorant-win64-shipping.exe", "r5apex.exe", "r5apex_dx12.exe",
    "fortniteclient-win64-shipping.exe", "tslgame.exe", "rustclient.exe", "overwatch.exe", "league of legends.exe",
    "marvel-win64-shipping.exe", "escapefromtarkov.exe", "dayz_x64.exe", "arma3_x64.exe", "robloxplayerbeta.exe",
    "aces.exe", "worldoftanks.exe", "wotblitz.exe", "cod.exe", "cod22-cod.exe", "modernwarfare.exe",
    "rainbowsix.exe", "rainbowsix_vulkan.exe", "destiny2.exe", "eldenring.exe", "hunt.exe", "pubg.exe",
    "warframe.x64.exe", "battlebit.exe", "thefinals.exe", "discovery.exe", "standoff2.exe", "minecraft.exe",
    "javaw.exe", "samp.exe", "gta_sa.exe", "fivem.exe", "fivem_gtaprocess.exe", "rocketleague.exe",
];

/// Полноэкранные, но не игры.
const NOT_GAMES: &[&str] = &[
    "explorer.exe", "chrome.exe", "msedge.exe", "firefox.exe", "opera.exe", "browser.exe", "brave.exe",
    "vivaldi.exe", "yandex.exe", "vlc.exe", "mpc-hc64.exe", "mpc-be64.exe", "potplayermini64.exe",
    "potplayer64.exe", "wmplayer.exe", "obs64.exe", "discord.exe", "telegram.exe", "steamwebhelper.exe",
    "steam.exe", "applicationframehost.exe", "netmeter.exe", "searchhost.exe", "shellexperiencehost.exe",
    "startmenuexperiencehost.exe", "lockapp.exe", "mstsc.exe", "moonlight.exe", "code.exe", "devenv.exe",
    "powerpnt.exe", "winword.exe", "excel.exe", "acrobat.exe", "photoshop.exe", "taskmgr.exe",
];

/// Порты, которые точно не игровой сервер: DNS, веб, время, STUN звонков и т.п.
fn ignored_port(p: u16) -> bool {
    matches!(p, 53 | 67 | 68 | 80 | 123 | 137 | 138 | 443 | 1900 | 3478..=3481 | 5353 | 5355 | 19302..=19309)
}

/// Минимум пакетов за 3 секунды, чтобы считать, что идёт катка (меню игры шлёт гораздо меньше).
const MIN_PACKETS: u32 = 45;

fn gta(exe: &str) -> bool {
    matches!(exe, "gta5.exe" | "gta5_enhanced.exe" | "ragemp_v.exe")
}

/// У GTA окно входа и интерфейс RAGE могут принадлежать другому процессу.
/// При Alt+Tab ищем настоящий процесс игры. Сам по себе лаунчер не доказывает подключение.
fn game_to_check(procs: &[(u32, u32, String)], front: Option<(u32, String)>, full: bool) -> Option<(u32, String)> {
    if let Some((pid, exe)) = &front {
        if KNOWN.contains(&exe.as_str()) && !game::GTA_PROCS.contains(&exe.as_str()) {
            return Some((*pid, exe.clone()));
        }
    }
    if let Some((pid, _, exe)) = procs.iter().filter(|p| gta(&p.2))
        .max_by_key(|p| (p.2 != "ragemp_v.exe", front.as_ref().is_some_and(|f| f.0 == p.0))) {
        return Some((*pid, exe.clone()));
    }
    front.filter(|(_, exe)| !game::GTA_PROCS.contains(&exe.as_str())
        && !NOT_GAMES.contains(&exe.as_str()) && full)
}

type Saved = HashMap<(Ipv4Addr, u16), (String, String)>;

/// Подпись доверяем только совпадению адреса И порта. DNS выполняется в рабочем потоке.
fn saved_servers(customs: &[(String, String)], hits: &[Found]) -> Saved {
    let mut saved = Saved::new();
    for (name, addr) in customs {
        let Some((host, port)) = addr.rsplit_once(':') else { continue };
        let Ok(port) = port.parse::<u16>() else { continue };
        if !hits.iter().any(|h| h.port == port) { continue; }
        let Ok(ips) = (host, port).to_socket_addrs() else { continue };
        for ip in ips {
            if let SocketAddr::V4(v) = ip {
                saved.entry((*v.ip(), port)).or_insert_with(|| (name.clone(), addr.clone()));
            }
        }
    }
    saved
}

struct Capture {
    exe: String,
    pid: u32,
    result: Result<Vec<Found>, String>,
    saved: Saved,
}

fn best_server<'a>(items: &'a [&Found], saved: &Saved, is_gta: bool) -> Option<&'a Found> {
    let known = |f: &Found| is_gta && saved.contains_key(&(f.ip, f.port));
    items.iter().copied()
        .filter(|f| f.n >= MIN_PACKETS || (known(f) && f.n >= 10))
        .max_by_key(|f| (known(f), f.n))
}

fn keep_after_gap(is_gta: bool, quiet: &mut u8) -> bool {
    *quiet = quiet.saturating_add(1);
    is_gta && *quiet < 2
}

pub struct Active {
    pub exe: String,
    pub addr: String,
    pid: u32,
    saved: Option<(String, String)>,
    quiet: u8,
    since: Instant,
    ok_seen: bool,
    /// регион Valve, если сервер — релей CS2/Dota (для поправки под пинг в игре)
    pub pop: Option<String>,
    /// маршрут взят из console.log CS2 (точный)
    pub from_log: bool,
    /// участок релей → игровой сервер по сети Valve, мс (из лога CS2)
    pub back: f64,
}

#[derive(Default)]
pub struct Auto {
    pub active: Option<Active>,
    busy: Arc<AtomicBool>,
    result: Arc<Mutex<Option<Capture>>>,
    pending: Option<String>,
    next: Option<Instant>,
    blacklist: HashSet<String>,
    /// вручную выбран другой адрес — пока эта игра запущена, автопинг её не трогает
    suppressed: Option<String>,
    pub note: String,
    log: crate::cs2log::Cs2Log,
}

/// Сейчас на переднем плане игра? (известная или развёрнутая на весь экран, но не браузер/плеер)
pub fn game_in_front(own: windows_sys::Win32::Foundation::HWND) -> bool {
    foreground().map_or(false, |(pid, exe)| {
        if exe == "ragemp_game_ui.exe" {
            return processes().iter().any(|p| gta(&p.2));
        }
        if KNOWN.contains(&exe.as_str()) {
            return true;
        }
        if NOT_GAMES.contains(&exe.as_str()) {
            return false;
        }
        // установлена через Steam / Epic / другой игровой лаунчер — тоже игра, даже в окне
        let in_game_dir = crate::util::process_path(pid).map_or(false, |p| {
            let p = p.to_string_lossy().to_lowercase();
            ["\\steamapps\\common\\", "\\epic games\\", "\\riot games\\", "\\gog galaxy\\games\\",
             "\\ubisoft game launcher\\games\\", "\\ea games\\", "\\battle.net\\", "\\games\\"]
                .iter().any(|d| p.contains(d))
        });
        in_game_dir || crate::fullscreen_app_active(own)
    })
}

fn foreground() -> Option<(u32, String)> {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, &mut pid);
        let name = processes().into_iter().find(|p| p.0 == pid)?.2;
        Some((pid, name))
    }
}

/// Процессы игры: сама игра, её дочерние процессы, одноимённые; для GTA — всё семейство (RAGE, лаунчеры).
fn family(pid: u32, exe: &str) -> HashMap<u32, String> {
    let procs = processes();
    let mut out: HashMap<u32, String> = HashMap::new();
    let mut stack = vec![pid];
    while let Some(p) = stack.pop() {
        if let Some(n) = procs.iter().find(|x| x.0 == p) {
            if out.insert(p, n.2.clone()).is_none() {
                stack.extend(procs.iter().filter(|x| x.1 == p && x.0 != p).map(|x| x.0));
            }
        }
    }
    for (p, _, n) in &procs {
        if n == exe {
            out.insert(*p, n.clone());
        }
    }
    if gta(exe) {
        out.extend(procs.iter().filter(|p| game::GTA_PROCS.contains(&p.2.as_str()))
            .map(|p| (p.0, p.2.clone())));
    }
    out
}

fn game_label(exe: &str) -> String {
    let n = exe.trim_end_matches(".exe");
    match n {
        "cs2" => "CS2".into(),
        "gta5" | "gta5_enhanced" | "ragemp_v" | "playgtav" => "GTA 5".into(),
        "dota2" => "Dota 2".into(),
        "r5apex" | "r5apex_dx12" => "Apex".into(),
        "valorant-win64-shipping" => "Valorant".into(),
        "fortniteclient-win64-shipping" => "Fortnite".into(),
        "tslgame" => "PUBG".into(),
        _ => n.to_string(),
    }
}

impl App {
    pub fn auto_on(&self) -> bool {
        self.cfg.v.get("auto_game_ping").and_then(|v| v.as_bool()).unwrap_or(true)
    }

    /// Показываем фактическую цель. В конфиге остаётся адрес для возврата после игры.
    pub fn selected_target(&self, target: &str) -> String {
        self.auto.active.as_ref().filter(|a| a.addr == target)
            .and_then(|a| a.saved.as_ref()).map(|(_, addr)| addr.clone())
            .unwrap_or_else(|| target.to_string())
    }

    pub fn auto_label(&self) -> Option<String> {
        self.auto.active.as_ref().map(|a| {
            if let Some((name, _)) = &a.saved { return name.clone(); }
            match a.pop.as_deref().and_then(crate::ping::region_name) {
                Some(r) if a.back >= 1.0 => format!("{} · релей {r} + {:.0} мс до сервера", game_label(&a.exe), a.back),
                Some(r) => format!("{} · {r} (релей {})", game_label(&a.exe), a.addr),
                None => format!("{} · {}", game_label(&a.exe), a.addr),
            }
        })
    }

    /// Поправка пинга для текущей цели. Если автопинг нашёл релей Valve —
    /// берём поправку его региона (ту, что подогнана под пинг в CS2).
    pub fn target_offset(&self, target: &str, is_region: bool) -> f64 {
        if let Some(a) = self.auto.active.as_ref() {
            if a.addr == target {
                return a.pop.as_deref().map_or(0.0, |p| self.cfg.offset_for(p, true)) + a.back;
            }
        }
        self.cfg.offset_for(target, is_region)
    }

    pub fn auto_game_name(&self) -> Option<String> {
        self.auto.active.as_ref().map(|a| a.saved.as_ref()
            .map_or_else(|| game_label(&a.exe), |(name, _)| name.clone()))
    }

    /// Вернуть пинг к адресу, выбранному вручную.
    pub fn auto_restore(&mut self, why: &str) {
        if !self.auto_on() {
            self.auto.pending = None;
            self.auto.suppressed = None;
            self.auto.next = None;
            self.auto.note.clear();
        }
        if self.auto.active.take().is_some() {
            let t = { let t = self.cfg.s("target"); if t.is_empty() { "sto".to_string() } else { t } };
            let mut p = self.ping.lock().unwrap();
            p.target = t;
            p.reset();
            drop(p);
            self.auto.note = why.into();
            self.render();
        }
    }

    /// Вручную выбрали цель — автопинг не мешает, пока эта игра запущена.
    pub fn auto_manual_override(&mut self) {
        let active = self.auto.active.take().map(|a| a.exe);
        let pending = self.auto.pending.take();
        if let Some(exe) = active.or(pending) {
            self.auto.suppressed = Some(exe);
            self.auto.note = "выбран адрес вручную — автопинг ждёт следующую игру".into();
        }
    }

    fn auto_activate(&mut self, exe: String, pid: u32, f: &Found, saved: Option<(String, String)>) {
        let addr = format!("{}:{}", f.ip, f.port);
        // это релей Valve? — тогда знаем регион
        let ip = f.ip.to_string();
        let pop = {
            let p = self.ping.lock().unwrap();
            p.pops.as_object().and_then(|m| m.iter().find(|(_, v)| {
                v.get("relays").and_then(|r| r.as_array()).map_or(false, |rs| {
                    rs.iter().any(|r| r.get("ipv4").and_then(|x| x.as_str()) == Some(ip.as_str()))
                })
            }).map(|(k, _)| k.clone()))
        };
        {
            let mut p = self.ping.lock().unwrap();
            p.target = addr.clone();
            p.reset();
        }
        log(&format!("автопинг: {exe} → {addr} ({} пакетов за 3 с){}", f.n,
                     pop.as_deref().map(|p| format!(", регион Valve {p}")).unwrap_or_default()));
        self.auto.note = String::new();
        self.auto.active = Some(Active { exe, addr, pid, saved, quiet: 0, since: Instant::now(), ok_seen: false, pop,
                                         from_log: false, back: 0.0 });
        self.render();
    }

    fn auto_start_capture(&mut self, exe: String, pid: u32) {
        let pids = family(pid, &exe);
        let customs = self.cfg.custom_targets();
        self.auto.pending = Some(exe.clone());
        self.auto.busy.store(true, Ordering::SeqCst);
        let (busy, res) = (self.auto.busy.clone(), self.auto.result.clone());
        std::thread::spawn(move || {
            let result = game::capture_udp(&pids, 3);
            let saved = result.as_ref().map(|rows| saved_servers(&customs, rows)).unwrap_or_default();
            *res.lock().unwrap() = Some(Capture { exe, pid, result, saved });
            busy.store(false, Ordering::SeqCst);
        });
    }

    /// Маршрут катки из лога CS2: релей, участок до сервера, пинг Steam.
    fn auto_from_log(&mut self, pid: u32, r: crate::cs2log::Route) {
        let addr = format!("{}:{}", r.ip, r.port);
        let same = self.auto.active.as_ref().map_or(false, |a| a.from_log && a.addr == addr);
        if !same || self.auto.active.as_ref().is_some_and(|a| a.back != r.back) {
            let mut p = self.ping.lock().unwrap();
            p.target = addr.clone();
            p.reset();
        }
        log(&format!("CS2 (console.log): релей {} {addr}, Steam {:.0} мс, до сервера +{:.0} мс",
                     r.pop, r.front, r.back));
        self.auto.note = format!("Steam при выборе маршрута · {:.0} мс. В оверлее — текущая оценка по релею.", r.front + r.back);
        self.auto.suppressed = None;
        self.auto.active = Some(Active {
            exe: "cs2.exe".into(), addr, pid, saved: None, quiet: 0, since: Instant::now(), ok_seen: false,
            pop: Some(r.pop), from_log: true, back: r.back,
        });
        self.render();
    }

    /// Раз в секунду.
    pub fn auto_tick(&mut self) {
        if !self.auto_on() {
            self.auto_restore("");
            return;
        }
        let now = Instant::now();
        // CS2 с -condebug: маршрут катки берём прямо из её лога (точно и без прав администратора)
        let procs = processes();
        if procs.is_empty() { return; }
        let cs2 = procs.iter().find(|p| p.2 == "cs2.exe").map(|p| p.0);
        if let Some(pid) = cs2 {
            for ev in self.auto.log.poll(pid) {
                match ev {
                    crate::cs2log::Event::Connected(r) => self.auto_from_log(pid, r),
                    crate::cs2log::Event::Disconnected => {
                        if self.auto.active.as_ref().map_or(false, |a| a.from_log) {
                            self.auto_restore("катка закончилась");
                        }
                    }
                }
            }
            if self.auto.active.as_ref().map_or(false, |a| a.from_log) {
                let (st, ms) = { let p = self.ping.lock().unwrap(); (p.status, p.ms) };
                if let Some(a) = self.auto.active.as_mut() {
                    if st == Status::Ok && ms.is_some() {
                        a.ok_seen = true;
                    }
                }
                return; // маршрут известен точно — слушать трафик не нужно
            }
            if !self.auto.log.found() && self.auto.active.is_none() && self.auto.note.is_empty() {
                self.auto.note = "Для CS2 доступен сетевой замер. Данных о маршруте Steam пока нет.".into();
            }
        } else if self.auto.active.as_ref().map_or(false, |a| a.from_log) {
            self.auto_restore("игра закрыта");
            return;
        }
        // Не применять результат, если за время замера игрок сменил цель или закрыл игру.
        let got = self.auto.result.lock().unwrap().take();
        if let Some(sample) = got {
            if self.auto.pending.take().as_ref() == Some(&sample.exe)
                && self.auto.suppressed.as_ref() != Some(&sample.exe)
                && procs.iter().any(|p| p.0 == sample.pid && p.2 == sample.exe) {
                self.auto_result(sample);
            }
        }
        // активный сервер: игра ещё жива? пинг вообще отвечает?
        if let Some(a) = self.auto.active.as_mut() {
            let (st, ms) = { let p = self.ping.lock().unwrap(); (p.status, p.ms) };
            if st == Status::Ok && ms.is_some() {
                a.ok_seen = true;
            }
            let alive = procs.iter().any(|p| p.0 == a.pid && p.2 == a.exe);
            if !alive {
                self.auto_restore("игра закрыта");
                self.auto.next = Some(now + Duration::from_secs(3));
                return;
            }
            // У GTA соединение может продолжаться, даже когда сервер не отвечает на ICMP.
            if !gta(&a.exe) && !a.ok_seen && a.since.elapsed() > Duration::from_secs(12) && st == Status::Lost {
                let addr = a.addr.clone();
                self.auto.blacklist.insert(addr.clone());
                self.auto_restore(&format!("сервер {addr} не отвечает на пинг"));
                return;
            }
        }
        if self.auto.busy.load(Ordering::SeqCst) || self.auto.next.map_or(false, |t| now < t) {
            return;
        }
        if !is_admin() {
            self.auto.note = "нужен запуск от имени администратора".into();
            self.auto.next = Some(now + Duration::from_secs(10));
            return;
        }
        if let Some(a) = self.auto.active.as_ref() {
            let interval = if gta(&a.exe) { 10 } else { 20 };
            self.auto_start_capture(a.exe.clone(), a.pid);
            self.auto.next = Some(now + Duration::from_secs(interval));
            return;
        }
        self.auto.next = Some(now + Duration::from_secs(3));
        if let Some(sup) = &self.auto.suppressed {
            if procs.iter().any(|p| &p.2 == sup) { return; }
            self.auto.suppressed = None;
        }
        let Some((pid, exe)) = game_to_check(&procs, foreground(), crate::fullscreen_app_active(self.widget)) else {
            return;
        };
        if gta(&exe) { self.auto.note = "Ищу сервер GTA 5 по трафику игры…".into(); }
        self.auto_start_capture(exe, pid);
        self.auto.next = Some(now + Duration::from_secs(8));
    }

    fn auto_result(&mut self, sample: Capture) {
        let Capture { exe, pid, result: r, saved } = sample;
        let items = match r {
            Ok(v) => v,
            Err(e) => {
                self.auto.note = format!("не удалось послушать трафик: {e}");
                return;
            }
        };
        let cands: Vec<&Found> = items.iter()
            .filter(|f| !ignored_port(f.port) && !game::is_cloudflare(f.ip)
                && !self.auto.blacklist.contains(&format!("{}:{}", f.ip, f.port)))
            .collect();
        let is_gta = gta(&exe);
        let best = best_server(&cands, &saved, is_gta);
        if let Some(a) = self.auto.active.as_mut() {
            let cur = cands.iter().find(|f| format!("{}:{}", f.ip, f.port) == a.addr);
            if let Some(f) = cur.filter(|f| f.n >= 10) {
                a.quiet = 0;
                if let Some(alias) = saved.get(&(f.ip, f.port)) { a.saved = Some(alias.clone()); }
                let switch = is_gta && a.saved.is_none()
                    && best.is_some_and(|b| saved.contains_key(&(b.ip, b.port)));
                if !switch { return; }
            } else if best.is_none() {
                if !keep_after_gap(is_gta, &mut a.quiet) {
                    self.auto_restore("игровой трафик прекратился");
                }
                return;
            }
        }
        if let Some(b) = best {
            self.auto_activate(exe, pid, b, saved.get(&(b.ip, b.port)).cloned());
        } else if is_gta {
            self.auto.note = "GTA 5 запущена. Жду подключения к игровому серверу.".into();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet_count(ip: Ipv4Addr, port: u16, n: u32) -> Found {
        Found { ip, port, proc_: "gta5_enhanced.exe".into(), n, udp: true, cf: false, ms: String::new() }
    }

    #[test]
    fn gta_in_background_or_rage_ui_uses_game_process() {
        let procs = vec![(10, 0, "gta5_enhanced.exe".into()), (11, 10, "ragemp_game_ui.exe".into())];
        for front in [None, Some((11, "ragemp_game_ui.exe".into())), Some((12, "netmeter.exe".into())),
                      Some((15, "chrome.exe".into()))] {
            assert_eq!(game_to_check(&procs, front, false), Some((10, "gta5_enhanced.exe".into())));
        }
        assert_eq!(game_to_check(&procs, Some((17, "cs2.exe".into())), false), Some((17, "cs2.exe".into())));
        assert!(game_to_check(&procs[1..], Some((11, "ragemp_game_ui.exe".into())), true).is_none());
    }

    #[test]
    fn require_both_address_and_port_and_actual_traffic() {
        let ip = Ipv4Addr::new(192, 0, 2, 1);
        let servers = vec![("Example RP".into(), "192.0.2.1:22005".into())];
        let hits = [packet_count(ip, 22005, 15), packet_count(ip, 22006, 100),
                    packet_count(Ipv4Addr::new(192, 0, 2, 2), 22005, 90)];
        let saved = saved_servers(&servers, &hits);
        assert!(saved.contains_key(&(ip, 22005)));
        assert!(!saved.contains_key(&(ip, 22006)));
        assert!(!saved.contains_key(&(hits[2].ip, 22005)));
        assert_eq!(best_server(&hits.iter().collect::<Vec<_>>(), &saved, true).unwrap().port, 22005);
        assert!(best_server(&[&packet_count(ip, 22005, 2)], &saved, true).is_none());
        assert!(best_server(&[], &saved, true).is_none());
    }

    #[test]
    fn brief_gap_keeps_game_target() {
        let mut quiet = 0;
        assert!(keep_after_gap(true, &mut quiet));
        assert!(!keep_after_gap(true, &mut quiet));
        assert!(!keep_after_gap(false, &mut 0));
    }

    #[test]
    #[ignore = "Read-only replay of a local NetMeter detection, requires a running GTA client"]
    fn replay_current_gta_session() {
        let get = |key| std::env::var(key).unwrap();
        let (pid, exe) = game_to_check(&processes(), Some((0, "netmeter.exe".into())), false).unwrap();
        assert!(gta(&exe));
        let dest = get("NM_TEST_ENDPOINT").parse::<std::net::SocketAddrV4>().unwrap();
        let captured = packet_count(*dest.ip(), dest.port(), get("NM_TEST_COUNT").parse().unwrap());
        let customs = vec![(get("NM_TEST_NAME"), get("NM_TEST_ADDR"))];
        let saved = saved_servers(&customs, std::slice::from_ref(&captured));
        let candidates = [&captured];
        let hit = best_server(&candidates, &saved, true).unwrap();
        let selected = saved.get(&(hit.ip, hit.port)).unwrap();
        assert_eq!(selected, &customs[0]);
        println!("Foreground NetMeter, game {exe} ({pid}), {} packets, selected {}", hit.n, selected.0);
    }
}
