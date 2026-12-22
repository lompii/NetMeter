//! Маршрут CS2 и замер Steam при выборе релея: читаем console.log игры (CS2 пишет его, если в параметрах запуска есть -condebug).
//! При подключении к катке CS2 сам пишет маршрут:
//!   Selecting waw#290 (155.133.230.102:27052) as primary.  (Ping = 105 = 105+0+0 (front+interior+remote)
//! — релей, его адрес, пинг до релея по замеру Steam (front) и участок релей → сервер (interior+remote).
//! Это обычное чтение файла на диске: в игру ничего не внедряется, память игры не читается.

use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;

use crate::util::process_path;

#[derive(Clone, Debug)]
pub struct Route {
    pub pop: String,
    pub ip: String,
    pub port: u16,
    /// пинг до релея по замеру Steam
    pub front: f64,
    /// релей → сервер по сети Valve
    pub back: f64,
}

pub enum Event {
    Connected(Route),
    Disconnected,
}

#[derive(Default)]
pub struct Cs2Log {
    pid: u32,
    path: Option<PathBuf>,
    pos: u64,
    tail: String,
}

fn parse_primary(l: &str) -> Option<Route> {
    if !l.contains("as primary") {
        return None;
    }
    let s = l.split("Selecting ").nth(1)?;
    let (relay, rest) = s.split_once(" (")?;
    let pop = relay.split('#').next()?.trim().to_string();
    let (addr, rest) = rest.split_once(')')?;
    let (ip, port) = addr.rsplit_once(':')?;
    let p = rest.split("Ping = ").nth(1)?;
    let sum = p.split(" = ").nth(1)?.split_whitespace().next()?;
    let nums: Vec<f64> = sum.split('+').map(|x| x.trim().parse().ok()).collect::<Option<_>>()?;
    if nums.len() != 3 || nums.iter().any(|v| !v.is_finite() || *v < 0.0) { return None; }
    let front = nums[0];
    let back = nums[1] + nums[2];
    Some(Route { pop, ip: ip.trim().to_string(), port: port.trim().parse().ok()?, front, back })
}

impl Cs2Log {
    /// Есть ли файл лога (то есть CS2 запущен с -condebug).
    pub fn found(&self) -> bool {
        self.path.as_ref().map_or(false, |p| p.exists())
    }

    /// Прочитать новое из console.log запущенной CS2 (pid). Возвращает события по порядку.
    pub fn poll(&mut self, pid: u32) -> Vec<Event> {
        if pid != self.pid {
            // новая копия игры — ищем лог рядом с её exe: ...\game\bin\win64\cs2.exe → ...\game\csgo\console.log
            self.pid = pid;
            self.path = process_path(pid).and_then(|exe| {
                Some(exe.parent()?.parent()?.parent()?.join("csgo").join("console.log"))
            });
            // начинаем с последних 256 КБ — если NetMeter запустили посреди катки, маршрут найдётся
            self.pos = self.path.as_ref().and_then(|p| std::fs::metadata(p).ok())
                .map_or(0, |m| m.len().saturating_sub(256 * 1024));
            self.tail.clear();
        }
        let Some(path) = self.path.clone() else { return Vec::new() };
        let Ok(mut f) = std::fs::File::open(&path) else { return Vec::new() };
        let len = f.metadata().map_or(0, |m| m.len());
        if len < self.pos {
            self.pos = 0; // лог очистили (-conclearlog) — читаем заново
            self.tail.clear();
        }
        if len == self.pos {
            return Vec::new();
        }
        let _ = f.seek(SeekFrom::Start(self.pos));
        let mut buf = Vec::new();
        let _ = f.take(4 * 1024 * 1024).read_to_end(&mut buf);
        self.pos += buf.len() as u64;
        let text = format!("{}{}", self.tail, String::from_utf8_lossy(&buf));
        // последняя строка может быть недописана — оставим её на следующий раз
        let (done, rest) = match text.rfind('\n') {
            Some(i) => (text[..i].to_string(), text[i + 1..].to_string()),
            None => (String::new(), text.clone()),
        };
        self.tail = rest;
        let mut out = Vec::new();
        for l in done.lines() {
            if let Some(r) = parse_primary(l) {
                out.push(Event::Connected(r));
            } else if l.contains("Disconnected from server") {
                out.push(Event::Disconnected);
            }
        }
        out
    }
}

#[test]
fn steam_route_sample_includes_both_segments() {
    let line = "Selecting waw#290 (192.0.2.1:27052) as primary. (Ping = 83 = 61+20+2 (front+interior+remote)";
    let route = parse_primary(line).unwrap();
    assert_eq!((route.front, route.back), (61.0, 22.0));
    assert!(parse_primary(&line.replace("61+20+2", "61+broken+2")).is_none());
}
