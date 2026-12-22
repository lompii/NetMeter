//! Снимки расхода Windows за календарный период. Не складываем с пересекающимися событиями ETW.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use windows::Foundation::DateTime;
use windows::Networking::Connectivity::{NetworkInformation, NetworkUsageStates};
use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};

use crate::stats::add_days_pub;
use crate::util::{today, Date};

#[derive(Clone, Default)]
pub struct Report {
    pub rows: Vec<(String, f64, f64)>,
    pub unnamed: (f64, f64),
    pub windows: bool,
}

impl Report {
    pub fn named(&self) -> (f64, f64) {
        self.rows.iter().fold((0., 0.), |(rx, tx), r| (rx + r.1, tx + r.2))
    }

    pub fn from_map(mut m: HashMap<String, (f64, f64)>, windows: bool) -> Self {
        let unnamed = m.remove("").unwrap_or_default();
        let mut rows: Vec<_> = m.into_iter().filter(|(_, (r, t))| r + t > 0.0)
            .map(|(name, (r, t))| (name, r, t)).collect();
        rows.sort_by(|a, b| (b.1 + b.2).total_cmp(&(a.1 + a.2)).then_with(|| a.0.cmp(&b.0)));
        Self { rows, unnamed, windows }
    }
}

fn app_name(id: &str, name: &str) -> String {
    let id = id.trim().rsplit(['\\', '/']).next().unwrap_or("");
    let lower = id.to_lowercase();
    if lower.ends_with(".exe") || lower == "system" {
        return crate::apps::pretty(&lower);
    }
    if !name.trim().is_empty() {
        return name.trim().to_owned();
    }
    // Для пакетов Microsoft Store убираем идентификатор издателя.
    let package = id.split('!').next().unwrap_or(id);
    let pkg = package.rsplit_once('_').map_or(package, |(p, _)| p);
    match pkg.to_ascii_lowercase().as_str() {
        "telegrammessengerllp.telegramdesktop" => "Telegram".into(),
        "openai.codex" => "Codex".into(),
        "openai.chatgpt-desktop" => "ChatGPT".into(),
        _ => pkg.to_owned(),
    }
}

fn midnight(d: Date) -> Option<i64> {
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::System::Time::{SystemTimeToFileTime, TzSpecificLocalTimeToSystemTime};
    unsafe {
        let mut st: SYSTEMTIME = std::mem::zeroed();
        st.wYear = d.y as u16;
        st.wMonth = d.m as u16;
        st.wDay = d.d as u16;
        let mut utc = std::mem::zeroed();
        let mut ft: FILETIME = std::mem::zeroed();
        if TzSpecificLocalTimeToSystemTime(std::ptr::null(), &st, &mut utc) == 0
            || SystemTimeToFileTime(&utc, &mut ft) == 0 { return None; }
        Some(((ft.dwHighDateTime as i64) << 32) | ft.dwLowDateTime as i64)
    }
}

pub fn now() -> i64 {
    116444736000000000 + (SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos() / 100) as i64
}

fn bounds(day: Date, period: usize, reset: i64) -> Option<(DateTime, DateTime)> {
    let start = match period {
        1 => add_days_pub(day, -1),
        2 => add_days_pub(day, -6),
        3 => Date { d: 1, ..day },
        _ => day,
    };
    let from = midnight(start)?.max(reset);
    let until = if period == 1 { midnight(day)? } else { now() };
    (from < until).then_some((DateTime { UniversalTime: from }, DateTime { UniversalTime: until }))
}

// Фабрика NetworkInformation кэшируется в windows-rs. Держим WinRT активным на одном
// рабочем потоке при смене периодов, пока существует счётчик.
struct Runtime;
impl Runtime {
    fn open() -> Option<Self> {
        unsafe { RoInitialize(RO_INIT_MULTITHREADED).ok()?; }
        Some(Self)
    }
}
impl Drop for Runtime { fn drop(&mut self) { unsafe { RoUninitialize(); } } }

fn read(_runtime: &Runtime, day: Date, period: usize, reset: i64) -> Option<Report> {
    let (from, until) = bounds(day, period, reset)?;
    let physical = crate::net::physical_guids();
    let profiles = NetworkInformation::GetConnectionProfiles().ok()?;
    let mut queries = Vec::new();
    for i in 0..profiles.Size().ok()? {
        let profile = profiles.GetAt(i).ok()?;
        let Ok(adapter) = profile.NetworkAdapter() else { continue };
        let Ok(id) = adapter.NetworkAdapterId() else { continue };
        if !physical.contains(&id) { continue; }
        queries.push(profile.GetAttributedNetworkUsageAsync(from, until, NetworkUsageStates::default()).ok()?);
    }
    let mut map = HashMap::<String, (f64, f64)>::new();
    for query in queries {
        let rows = query.get().ok()?;
        for j in 0..rows.Size().ok()? {
            let v = rows.GetAt(j).ok()?;
            let key = app_name(&v.AttributionId().unwrap_or_default().to_string_lossy(),
                               &v.AttributionName().unwrap_or_default().to_string_lossy());
            let e = map.entry(key).or_default();
            e.0 += v.BytesReceived().ok()? as f64;
            e.1 += v.BytesSent().ok()? as f64;
        }
    }
    let report = Report::from_map(map, true);
    (!report.rows.is_empty()).then_some(report)
}

#[derive(Default)]
struct Entry {
    stamp: Option<(Date, i64, Instant)>,
    pending: bool,
    report: Option<Report>,
}

pub struct History {
    entries: [Arc<Mutex<Entry>>; 4],
    requests: std::sync::mpsc::Sender<(Date, usize, i64)>,
}

impl Default for History {
    fn default() -> Self {
        let entries: [Arc<Mutex<Entry>>; 4] = Default::default();
        let slots = entries.clone();
        let (requests, queue) = std::sync::mpsc::channel::<(Date, usize, i64)>();
        std::thread::spawn(move || {
            let runtime = Runtime::open();
            for (day, period, reset) in queue {
                let report = runtime.as_ref().and_then(|rt| read(rt, day, period, reset));
                if let Ok(mut e) = slots[period].lock() {
                    e.report = report;
                    e.stamp = Some((day, reset, Instant::now()));
                    e.pending = false;
                }
            }
        });
        Self { entries, requests }
    }
}

impl History {
    /// Читаем только запрошенный период, вне потока отрисовки. Устаревший снимок другого дня не показываем.
    pub fn lookup(&self, period: usize, reset: i64) -> Option<Report> {
        let day = today();
        let slot = self.entries.get(period)?;
        let mut e = slot.lock().ok()?;
        let stamp = e.stamp.filter(|s| (s.0, s.1) == (day, reset));
        if !e.pending && stamp.map_or(true, |s| s.2.elapsed().as_secs() >= 60) {
            e.pending = self.requests.send((day, period, reset)).is_ok();
        }
        stamp.and_then(|_| e.report.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_and_totals() {
        assert_eq!(app_name(r"\Device\HarddiskVolume4\Chrome.EXE", ""), "Google Chrome");
        assert_eq!(app_name("OpenAI.Codex_2p2nqsd0c76g0", ""), "Codex");
        assert_eq!(app_name("", ""), "");
        let report = Report::from_map(HashMap::from([
            (String::new(), (500., 80.)), ("App".into(), (50., 7.)), ("App2".into(), (25., 8.)),
        ]), true);
        assert_eq!(report.rows.len(), 2);
        assert_eq!(report.named(), (75., 15.));
        assert_eq!(report.unnamed, (500., 80.));
    }

    #[test]
    fn local_dates_and_reset() {
        let d = Date { y: 2024, m: 3, d: 1 };
        let (yesterday, end) = bounds(d, 1, 0).unwrap();
        assert_eq!(yesterday.UniversalTime, midnight(Date { y: 2024, m: 2, d: 29 }).unwrap());
        assert_eq!(end.UniversalTime, midnight(d).unwrap());
        assert!(bounds(d, 1, end.UniversalTime).is_none());
        assert_eq!(bounds(d, 2, yesterday.UniversalTime).unwrap().0.UniversalTime, yesterday.UniversalTime);
    }

    #[test]
    #[ignore = "Requires Windows with recorded adapter usage"]
    fn windows_history() {
        let history = History::default();
        for period in [0, 1, 2, 3] {
            let start = Instant::now();
            let r = loop {
                if let Some(r) = history.lookup(period, 0) { break r; }
                assert!(start.elapsed().as_secs() < 45, "Failed to load period {period}");
                std::thread::sleep(std::time::Duration::from_millis(50));
            };
            let (rx, tx) = r.named();
            println!("period {period}, {} programs, named {rx}/{tx}, unnamed {:?}", r.rows.len(), r.unnamed);
            println!("total {}/{}", rx + r.unnamed.0, tx + r.unnamed.1);
            for (name, rx, tx) in r.rows.iter().take(5) { println!("{name} {rx}/{tx}"); }
            assert!(rx + tx > 0.);
        }
    }
}
