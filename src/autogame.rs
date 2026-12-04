//! Автопинг: зашёл в игру и началась катка — NetMeter сам находит игровой сервер
//! (по UDP-трафику игры, через события Windows) и показывает пинг до него.
//! Катка кончилась или игра закрыта — пинг снова до выбранного вручную адреса.
//! Нужны права администратора (без них Windows не даёт смотреть сетевые события).

use std::collections::{HashMap, HashSet};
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

pub struct Active {
    pub exe: String,
    pub addr: String,
    pids: Vec<u32>,
    since: Instant,
    ok_seen: bool,
    /// регион Valve, если сервер — релей CS2/Dota (для поправки под пинг в игре)
    pub pop: Option<String>,
    /// маршрут взят из console.log CS2 (точный)
    pub from_log: bool,
    /// участок релей → игровой сервер по сети Valve, мс (из лога CS2)
    pub back: f64,
    /// пинг до релея по замеру Steam в момент подключения — для автокалибровки
    steam_front: Option<f64>,
    calibrated: bool,
}

#[derive(Default)]
pub struct Auto {
    pub active: Option<Active>,
    busy: Arc<AtomicBool>,
    result: Arc<Mutex<Option<(String, Vec<u32>, Result<Vec<Found>, String>)>>>,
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
    if game::GTA_PROCS.contains(&exe) || exe.contains("rage") {
        out.extend(game::game_pids());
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

    /// Подпись цели пинга, если сейчас работает автопинг: «CS2 · 155.133.226.70:27015».
    pub fn auto_label(&self) -> Option<String> {
        self.auto.active.as_ref().map(|a| match a.pop.as_deref().and_then(crate::ping::region_name) {
            Some(r) if a.back >= 1.0 => format!("{} · релей {r} + {:.0} мс до сервера", game_label(&a.exe), a.back),
            Some(r) => format!("{} · {r} (релей {})", game_label(&a.exe), a.addr),
            None => format!("{} · {}", game_label(&a.exe), a.addr),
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
        self.auto.active.as_ref().map(|a| game_label(&a.exe))
    }

    /// Вернуть пинг к адресу, выбранному вручную.
    pub fn auto_restore(&mut self, why: &str) {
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
        if let Some(a) = self.auto.active.take() {
            self.auto.suppressed = Some(a.exe);
            self.auto.note = "выбран адрес вручную — автопинг ждёт следующую игру".into();
        }
    }

    fn auto_activate(&mut self, exe: String, pids: Vec<u32>, f: &Found) {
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
        self.auto.active = Some(Active { exe, addr, pids, since: Instant::now(), ok_seen: false, pop,
                                         from_log: false, back: 0.0, steam_front: None, calibrated: false });
        self.render();
    }

    fn auto_start_capture(&mut self, exe: String, pids: HashMap<u32, String>) {
        self.auto.busy.store(true, Ordering::SeqCst);
        let (busy, res) = (self.auto.busy.clone(), self.auto.result.clone());
        std::thread::spawn(move || {
            let r = game::capture_udp(&pids, 3);
            *res.lock().unwrap() = Some((exe, pids.keys().copied().collect(), r));
            busy.store(false, Ordering::SeqCst);
        });
    }

    /// Маршрут катки из лога CS2: релей, участок до сервера, пинг Steam.
    fn auto_from_log(&mut self, pid: u32, r: crate::cs2log::Route) {
        let addr = format!("{}:{}", r.ip, r.port);
        let same = self.auto.active.as_ref().map_or(false, |a| a.from_log && a.addr == addr);
        if !same {
            let mut p = self.ping.lock().unwrap();
            p.target = addr.clone();
            p.reset();
        }
        log(&format!("CS2 (console.log): релей {} {addr}, Steam {:.0} мс, до сервера +{:.0} мс",
                     r.pop, r.front, r.back));
        self.auto.note = String::new();
        self.auto.suppressed = None;
        self.auto.active = Some(Active {
            exe: "cs2.exe".into(), addr, pids: vec![pid], since: Instant::now(), ok_seen: false,
            pop: Some(r.pop), from_log: true, back: r.back, steam_front: Some(r.front), calibrated: same,
        });
        self.render();
    }

    /// Автокалибровка: в момент подключения Steam написал свой пинг до релея — сравниваем со своим
    /// замером того же релея и запоминаем разницу для этого региона. Дальше пинг совпадает с игрой.
    fn auto_calibrate(&mut self) {
        let Some(a) = self.auto.active.as_mut() else { return };
        if a.calibrated || !a.from_log || a.since.elapsed() < Duration::from_secs(25) {
            return;
        }
        let (Some(front), Some(pop)) = (a.steam_front, a.pop.clone()) else { return };
        // медиана сырых замеров за последние ~20 с — устойчивее, чем текущее значение
        let mut v: Vec<f64> = { let p = self.ping.lock().unwrap(); p.hist.iter().rev().take(20).filter_map(|x| *x).collect() };
        if v.len() < 15 {
            return;
        }
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let raw = v[v.len() / 2];
        a.calibrated = true;
        // в табло CS2 пинг примерно на 1 мс больше пинга Steam до релея
        let mut m = self.cfg.v.get("auto_offsets").and_then(|v| v.as_object()).cloned().unwrap_or_default();
        let fresh = (front + 1.0 - raw).clamp(-5.0, 40.0);
        // усредняем с прошлыми катками в этом регионе, чтобы одна неудачная не сбивала поправку
        let off = match m.get(&pop).and_then(|x| x.as_f64()) {
            Some(old) => (old * 0.6 + fresh * 0.4).round(),
            None => fresh.round(),
        };
        m.insert(pop.clone(), serde_json::json!(off));
        self.cfg.set("auto_offsets", serde_json::Value::Object(m));
        log(&format!("автокалибровка: {pop} — Steam {front:.0} мс, NetMeter {raw:.0} мс → поправка {off:+.0}"));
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
        let cs2 = processes().into_iter().find(|p| p.2 == "cs2.exe").map(|p| p.0);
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
            self.auto_calibrate();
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
                self.auto.note = "для точного пинга в CS2 добавь -condebug в параметры запуска игры".into();
            }
        } else if self.auto.active.as_ref().map_or(false, |a| a.from_log) {
            self.auto_restore("игра закрыта");
            return;
        }
        // результат прослушки
        let got = self.auto.result.lock().unwrap().take();
        if let Some((exe, pids, r)) = got {
            self.auto_result(exe, pids, r);
        }
        // активный сервер: игра ещё жива? пинг вообще отвечает?
        if let Some(a) = self.auto.active.as_mut() {
            let (st, ms) = { let p = self.ping.lock().unwrap(); (p.status, p.ms) };
            if st == Status::Ok && ms.is_some() {
                a.ok_seen = true;
            }
            let alive = { let procs = processes(); a.pids.iter().any(|p| procs.iter().any(|x| x.0 == *p)) };
            if !alive {
                self.auto_restore("игра закрыта");
                self.auto.next = Some(now + Duration::from_secs(3));
                return;
            }
            if !a.ok_seen && a.since.elapsed() > Duration::from_secs(12) && st == Status::Lost {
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
        // идёт катка — раз в 20 секунд проверяем, что сервер тот же
        if let Some(a) = self.auto.active.as_ref() {
            let exe = a.exe.clone();
            let procs = processes();
            let pids: HashMap<u32, String> = a.pids.iter()
                .filter_map(|p| procs.iter().find(|x| x.0 == *p).map(|x| (*p, x.2.clone()))).collect();
            self.auto_start_capture(exe, pids);
            self.auto.next = Some(now + Duration::from_secs(20));
            return;
        }
        self.auto.next = Some(now + Duration::from_secs(4));
        let Some((pid, exe)) = foreground() else { return };
        if let Some(sup) = &self.auto.suppressed {
            if processes().iter().any(|p| &p.2 == sup) {
                return;
            }
            self.auto.suppressed = None;
        }
        let is_game = KNOWN.contains(&exe.as_str())
            || (!NOT_GAMES.contains(&exe.as_str()) && crate::fullscreen_app_active(self.widget));
        if !is_game {
            return;
        }
        let fam = family(pid, &exe);
        self.auto_start_capture(exe, fam);
        self.auto.next = Some(now + Duration::from_secs(10));
    }

    fn auto_result(&mut self, exe: String, pids: Vec<u32>, r: Result<Vec<Found>, String>) {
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
        let best = cands.iter().max_by_key(|f| f.n).copied();
        match self.auto.active.as_ref() {
            Some(a) => {
                let cur = cands.iter().find(|f| format!("{}:{}", f.ip, f.port) == a.addr).map_or(0, |f| f.n);
                if cur < 10 {
                    match best.filter(|b| b.n >= MIN_PACKETS) {
                        Some(b) => {
                            // перекинуло на другой сервер (новая катка)
                            let b = b.clone();
                            self.auto.active = None;
                            self.auto_activate(exe, pids, &b);
                        }
                        None => self.auto_restore("катка закончилась"),
                    }
                }
            }
            None => {
                if let Some(b) = best.filter(|b| b.n >= MIN_PACKETS) {
                    let b = b.clone();
                    self.auto_activate(exe, pids, &b);
                }
            }
        }
    }
}
