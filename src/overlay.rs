//! Оверлей поверх игр: FPS + пинг. Показ/скрытие — сочетанием клавиш (по умолчанию Ctrl + Alt).
//! FPS считает встроенный PresentMon (Intel, MIT): он читает события Windows (ETW) и ничего
//! не внедряет в игру — для античитов это безопасно. Для эксклюзивного полноэкранного режима —
//! вывод через RTSS (если он установлен).

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde_json::{json, Value};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::JobObjects::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::ping::{region_name, Status};
use crate::ui::{self, Font};
use crate::util::*;
use crate::{with_app, App};

// ---------------------------------------------------------------- клавиши

fn vk_name(k: u32) -> String {
    match k {
        0x10 => "Shift".into(), 0x11 => "Ctrl".into(), 0x12 => "Alt".into(), 0x5B => "Win".into(),
        0x08 => "Backspace".into(), 0x09 => "Tab".into(), 0x0D => "Enter".into(), 0x13 => "Pause".into(),
        0x14 => "CapsLock".into(), 0x1B => "Esc".into(), 0x20 => "Пробел".into(), 0x21 => "PageUp".into(),
        0x22 => "PageDown".into(), 0x23 => "End".into(), 0x24 => "Home".into(), 0x25 => "←".into(),
        0x26 => "↑".into(), 0x27 => "→".into(), 0x28 => "↓".into(), 0x2C => "PrintScreen".into(),
        0x2D => "Insert".into(), 0x2E => "Delete".into(), 0x90 => "NumLock".into(), 0x91 => "ScrollLock".into(),
        0xC0 => "`".into(), 0xBD => "-".into(), 0xBB => "=".into(), 0xDB => "[".into(), 0xDD => "]".into(),
        0xBA => ";".into(), 0xDE => "'".into(), 0xBC => ",".into(), 0xBE => ".".into(), 0xBF => "/".into(),
        0xDC => "\\".into(),
        0x30..=0x39 | 0x41..=0x5A => char::from_u32(k).unwrap_or('?').to_string(),
        0x60..=0x69 => format!("Num{}", k - 0x60),
        0x70..=0x87 => format!("F{}", k - 0x6F),
        _ => format!("0x{k:02X}"),
    }
}

const MOD_ORDER: [u32; 4] = [0x11, 0x10, 0x12, 0x5B];

pub fn keys_name(keys: &[u32]) -> String {
    let mut ks = keys.to_vec();
    ks.sort_by_key(|k| (MOD_ORDER.iter().position(|m| m == k).unwrap_or(9), *k));
    ks.iter().map(|k| vk_name(*k)).collect::<Vec<_>>().join(" + ")
}

fn key_down(vk: u32) -> bool {
    unsafe { GetAsyncKeyState(vk as i32) as u16 & 0x8000 != 0 }
}

/// Левая/правая версии модификаторов.
fn sources(k: u32) -> Vec<u32> {
    match k {
        0x10 => vec![0xA0, 0xA1],
        0x11 => vec![0xA2, 0xA3],
        0x12 => vec![0xA4, 0xA5],
        0x5B => vec![0x5B, 0x5C],
        _ => vec![k],
    }
}

fn any_key_down(keys: &[u32]) -> bool {
    keys.iter().any(|k| sources(*k).into_iter().any(key_down))
}

/// Какие клавиши сейчас зажаты (кроме кнопок мыши), Ctrl/Alt/Shift/Win — без деления на левые/правые.
pub fn pressed_keys() -> HashSet<u32> {
    let mut out = HashSet::new();
    for vk in 0x08..0xFFu32 {
        if (0x10..=0x12).contains(&vk) {
            continue;
        }
        if key_down(vk) {
            out.insert(match vk {
                0xA0 | 0xA1 => 0x10,
                0xA2 | 0xA3 => 0x11,
                0xA4 | 0xA5 => 0x12,
                0x5C => 0x5B,
                v => v,
            });
        }
    }
    out
}

// ---------------------------------------------------------------- счётчик FPS (PresentMon)

const PM_SESSION: &str = "NetMeterPM";

fn pm_log(msg: &str) {
    let path = data_dir().join("presentmon.log");
    if std::fs::metadata(&path).map_or(false, |m| m.len() > 256 * 1024) {
        let _ = std::fs::rename(&path, data_dir().join("presentmon.log.old"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        use std::io::Write;
        let _ = writeln!(f, "[{}] {}", now_string(), msg);
    }
}

type Frames = VecDeque<(Instant, f64, f64)>;

fn record_frame(q: &mut Frames, now: Instant, t: f64, ms: f64) {
    if !ms.is_finite() || ms <= 0.0 {
        return;
    }
    if let Some((_, last, _)) = q.back() {
        if t.is_finite() != last.is_finite() || t < *last {
            q.clear();
        } else if t.is_finite() && t == *last {
            return;
        }
    }
    q.push_back((now, t, ms));
    while q.len() > 16384 || q.front().is_some_and(|(_, first, _)| t - first > 10.0) {
        q.pop_front();
    }
}

/// Один кадр задаёт начало интервала. Время до него не принадлежит окну измерения.
fn frame_rate(q: &Frames, now: Instant) -> Option<(usize, f64)> {
    let &(arrival, last, _) = q.back()?;
    if now.saturating_duration_since(arrival).as_secs_f64() > 1.0 {
        return None;
    }
    if last.is_finite() {
        let mut count = 0;
        let mut span = 0.0;
        for (_, t, _) in q.iter().rev().skip(1) {
            if last - t > 1.0 { break; }
            span = last - t;
            count += 1;
        }
        if span > 0.0 { Some((count, count as f64 / span)) } else { None }
    } else {
        let mut count = 0;
        let mut span = 0.0;
        for (_, _, ms) in q.iter().rev() {
            if span + ms > 1000.0 { break; }
            span += ms;
            count += 1;
        }
        if count >= 2 { Some((count, 1000.0 * count as f64 / span)) } else { None }
    }
}

fn low_fps(q: &Frames) -> Option<f64> {
    let mut times: Vec<_> = q.iter().skip(1).map(|x| x.2).collect();
    if times.len() < 30 { return None; }
    let k = times.len().div_ceil(100);
    times.select_nth_unstable_by(k - 1, |a, b| b.total_cmp(a));
    Some(1000.0 * k as f64 / times[..k].iter().sum::<f64>())
}

pub struct FpsMeter {
    child: Option<Child>,
    job: HANDLE,
    data: Arc<Mutex<HashMap<(u32, u64), Frames>>>, // (когда пришло, время кадра в PresentMon, мс между кадрами)
    pub status: Arc<Mutex<String>>,
    last_try: Option<Instant>,
    /// «1% low» последней найденной цепочки кадров: средний FPS худшего 1% кадров за 10 с
    pub low: std::cell::Cell<Option<f64>>,
}

impl FpsMeter {
    pub fn new() -> Self {
        // «задание» Windows: если NetMeter закроется (даже аварийно), PresentMon закроется вместе с ним
        let job = unsafe {
            let j = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if !j.is_null() {
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                SetInformationJobObject(j, JobObjectExtendedLimitInformation, &info as *const _ as *const _,
                                        std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32);
            }
            j
        };
        FpsMeter {
            child: None,
            job,
            data: Arc::new(Mutex::new(HashMap::new())),
            status: Arc::new(Mutex::new("выключен".into())),
            last_try: None,
            low: std::cell::Cell::new(None),
        }
    }

    pub fn running(&mut self) -> bool {
        match self.child.as_mut() {
            Some(c) => matches!(c.try_wait(), Ok(None)),
            None => false,
        }
    }

    pub fn status(&self) -> String {
        self.status.lock().unwrap().clone()
    }

    pub fn start(&mut self) {
        if self.running() {
            return;
        }
        // У прежнего процесса могут остаться непрочитанные строки в stdout.
        self.data = Arc::new(Mutex::new(HashMap::new()));
        self.status = Arc::new(Mutex::new("запускается".into()));
        self.low.set(None);
        self.last_try = Some(Instant::now());
        let Some(exe) = resource("PresentMon.exe") else {
            *self.status.lock().unwrap() = "нет PresentMon.exe".into();
            return;
        };
        pm_log(&format!("старт, админ={}, exe={}", is_admin(), exe.display()));
        use std::os::windows::process::CommandExt;
        let child = Command::new(&exe)
            .args(["--output_stdout", "--no_console_stats", "--v1_metrics", "--no_track_gpu",
                   "--no_track_input", "--no_track_display", "--session_name", PM_SESSION,
                   "--stop_existing_session"])
            .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped())
            .creation_flags(0x0800_0000 | 0x0000_4000) // без окна, пониженный приоритет
            .spawn();
        let mut child = match child {
            Ok(c) => c,
            Err(e) => {
                *self.status.lock().unwrap() = format!("не запустился: {e}");
                pm_log(&format!("не запустился: {e}"));
                return;
            }
        };
        unsafe {
            use std::os::windows::io::AsRawHandle;
            if !self.job.is_null() {
                AssignProcessToJobObject(self.job, child.as_raw_handle() as HANDLE);
            }
        }
        *self.status.lock().unwrap() = "запускается".into();
        let out = child.stdout.take().unwrap();
        let err = child.stderr.take().unwrap();
        let (data, st) = (self.data.clone(), self.status.clone());
        std::thread::spawn(move || {
            let mut col_pid = None;
            let mut col_ms = None;
            let mut col_t = None;
            let mut col_sc = None;
            let mut seen = HashSet::new();
            for line in BufReader::new(out).lines() {
                let Ok(line) = line else { break };
                let parts: Vec<&str> = line.split(',').collect();
                if parts.first() == Some(&"Application") {
                    let low: Vec<String> = parts.iter().map(|x| x.trim().to_lowercase()).collect();
                    col_pid = low.iter().position(|x| x == "processid");
                    col_ms = low.iter().position(|x| x == "msbetweenpresents");
                    col_t = low.iter().position(|x| x == "timeinseconds");
                    col_sc = low.iter().position(|x| x == "swapchainaddress");
                    *st.lock().unwrap() = "работает".into();
                    pm_log(&format!("заголовок получен, столбцы pid={col_pid:?} ms={col_ms:?}"));
                    continue;
                }
                let (Some(cp), Some(cm)) = (col_pid, col_ms) else { continue };
                let (Some(p), Some(m)) = (parts.get(cp), parts.get(cm)) else { continue };
                let (Ok(pid), Ok(ms)) = (p.parse::<u32>(), m.parse::<f64>()) else { continue };
                if !ms.is_finite() || ms <= 0.0 {
                    continue;
                }
                if seen.insert(pid) {
                    pm_log(&format!("кадры от {} (pid {pid})", parts[0]));
                }
                let mut d = data.lock().unwrap();
                // у игры бывает несколько «цепочек» кадров (основная картинка + побочные окна) — считаем раздельно
                let sc = col_sc.and_then(|c| parts.get(c))
                    .and_then(|x| u64::from_str_radix(x.trim().trim_start_matches("0x").trim_start_matches("0X"), 16).ok())
                    .unwrap_or(0);
                let q = d.entry((pid, sc)).or_default();
                // точное время кадра — PresentMon отдаёт строки пачками, время прихода неточное
                let t = col_t.and_then(|c| parts.get(c)).and_then(|x| x.parse::<f64>().ok()).unwrap_or(f64::NAN);
                record_frame(q, Instant::now(), t, ms);
            }
            pm_log("PresentMon завершился");
            let mut s = st.lock().unwrap();
            if *s == "запускается" || *s == "работает" {
                *s = if is_admin() { "остановился".into() } else { "нужны права администратора".into() };
            }
        });
        let st = self.status.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(err).lines() {
                let Ok(line) = line else { break };
                pm_log(&format!("stderr: {line}"));
                let low = line.to_lowercase();
                if low.contains("elevat") || low.contains("administrator") || low.contains("access") {
                    *st.lock().unwrap() = "нужны права администратора".into();
                }
            }
        });
        self.child = Some(child);
    }

    /// FPS процесса за последнюю секунду (None — процесс ничего не рисует).
    pub fn fps(&self, pid: u32) -> Option<f64> {
        let now = Instant::now();
        let mut d = self.data.lock().unwrap();
        d.retain(|_, q| {
            while q.front().map_or(false, |(t, _, _)| now.duration_since(*t).as_secs_f64() > 10.5) {
                q.pop_front();
            }
            !q.is_empty()
        });
        // Сравниваем только цепочки этого процесса, не смешивая их кадры.
        let best = d.iter().filter(|((p, _), _)| *p == pid)
            .filter_map(|((_, sc), q)| frame_rate(q, now).map(|(n, fps)| (n, *sc, fps, q)))
            .max_by_key(|(n, sc, _, _)| (*n, *sc));
        self.low.set(best.and_then(|(_, _, _, q)| low_fps(q)));
        best.map(|(_, _, fps, _)| fps)
    }

    pub fn stop(&mut self) {
        let was = self.child.take();
        if let Some(mut c) = was {
            let _ = c.kill();
            let _ = c.wait();
            // закрыть ETW-сессию, если осталась
            if let Some(exe) = resource("PresentMon.exe") {
                let exe = exe.display().to_string();
                std::thread::spawn(move || {
                    run_hidden(&exe, &["--terminate_existing_session", "--session_name", PM_SESSION]);
                });
            }
        }
        self.low.set(None);
        self.data = Arc::new(Mutex::new(HashMap::new()));
        *self.status.lock().unwrap() = "выключен".into();
    }
}

// ---------------------------------------------------------------- RTSS (общая память RTSSSharedMemoryV2)

const RTSS_OWNER: &[u8] = b"NetMeter";

pub fn rtss_exe() -> Option<String> {
    [r"C:\Program Files (x86)\RivaTuner Statistics Server\RTSS.exe",
     r"C:\Program Files\RivaTuner Statistics Server\RTSS.exe"]
        .iter().find(|p| std::path::Path::new(p).exists()).map(|p| p.to_string())
}

/// Открыть общую память RTSS и выполнить f(база, версия, размер записи, смещение, число записей).
fn rtss_with(f: impl FnOnce(*mut u8, u32, usize, usize, usize) -> bool) -> bool {
    unsafe {
        let h = OpenFileMappingW(0xF001F, 0, w("RTSSSharedMemoryV2").as_ptr());
        if h.is_null() {
            return false;
        }
        let view = MapViewOfFile(h, FILE_MAP_ALL_ACCESS, 0, 0, 0);
        let base = view.Value as *mut u8;
        let mut ok = false;
        if !base.is_null() {
            let rd = |off: usize| (base.add(off) as *const u32).read_unaligned();
            let (sig, ver) = (rd(0), rd(4));
            if sig == 0x5254_5353 && ver >= 0x0002_0000 {
                ok = f(base, ver, rd(20) as usize, rd(24) as usize, rd(28) as usize);
            }
            UnmapViewOfFile(view);
        }
        CloseHandle(h);
        ok
    }
}

unsafe fn rtss_slot(base: *mut u8, esz: usize, eoff: usize, ecnt: usize, claim: bool) -> Option<*mut u8> {
    let owner_of = |e: *mut u8| {
        let s = std::slice::from_raw_parts(e.add(256), 256);
        &s[..s.iter().position(|b| *b == 0).unwrap_or(256)]
    };
    for e in (1..ecnt).map(|i| base.add(eoff + i * esz)) {
        if owner_of(e) == RTSS_OWNER {
            return Some(e);
        }
    }
    if claim {
        for e in (1..ecnt).map(|i| base.add(eoff + i * esz)) {
            if owner_of(e).is_empty() {
                std::ptr::copy_nonoverlapping(RTSS_OWNER.as_ptr(), e.add(256), RTSS_OWNER.len());
                *e.add(256 + RTSS_OWNER.len()) = 0;
                return Some(e);
            }
        }
    }
    None
}

unsafe fn rtss_bump(base: *mut u8) {
    let p = base.add(32) as *mut u32;
    p.write_unaligned(p.read_unaligned().wrapping_add(1)); // dwOSDFrame++ — RTSS перерисует оверлей
}

fn rtss_update(text: &str) -> bool {
    let data: Vec<u8> = text.chars().map(|c| if c.is_ascii() { c as u8 } else { b'?' }).collect();
    rtss_with(|base, ver, esz, eoff, ecnt| unsafe {
        let Some(e) = rtss_slot(base, esz, eoff, ecnt, true) else { return false };
        let (off, max) = if ver >= 0x0002_0007 { (512, 4095) } else { (0, 255) };
        let n = data.len().min(max);
        std::ptr::copy_nonoverlapping(data.as_ptr(), e.add(off), n);
        *e.add(off + n) = 0;
        rtss_bump(base);
        true
    })
}

fn rtss_release() {
    rtss_with(|base, ver, esz, eoff, ecnt| unsafe {
        if let Some(e) = rtss_slot(base, esz, eoff, ecnt, false) {
            *e = 0;
            if ver >= 0x0002_0007 {
                *e.add(512) = 0;
            }
            *e.add(256) = 0;
            rtss_bump(base);
        }
        true
    });
}

// ---------------------------------------------------------------- состояние оверлея

pub struct Overlay {
    hwnd: HWND,
    pub visible: bool,
    moving: Option<(i32, i32)>, // смещение курсора при перетаскивании
    in_move_mode: bool,
    pub fps: FpsMeter,
    rtss_on: bool,
    hk_armed: bool,
    hk_spoiled: bool,
    pub recording: bool,
    rec_hwnd: HWND,
    pos: (i32, i32),
    size: (i32, i32),
    prepared: bool,
    /// история для графика в оверлее (4 точки в секунду, ~20 с)
    pub graph: VecDeque<f64>,
    pub hw: crate::hw::Hw,
}

impl Overlay {
    pub fn new(visible: bool) -> Self {
        Overlay {
            hwnd: std::ptr::null_mut(), visible, moving: None, in_move_mode: false, fps: FpsMeter::new(),
            rtss_on: false, hk_armed: false, hk_spoiled: false, recording: false, rec_hwnd: std::ptr::null_mut(),
            pos: (0, 0), size: (0, 0), prepared: false,
            graph: VecDeque::new(), hw: crate::hw::Hw::default(),
        }
    }
}

/// Частота обновления монитора, на котором активное окно.
fn refresh_rate() -> Option<u32> {
    unsafe {
        let fg = GetForegroundWindow();
        let mon = MonitorFromWindow(if fg.is_null() { GetDesktopWindow() } else { fg }, MONITOR_DEFAULTTOPRIMARY);
        let mut mi: MONITORINFOEXW = std::mem::zeroed();
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(mon, &mut mi as *mut _ as *mut MONITORINFO) == 0 {
            return None;
        }
        let mut dm: DEVMODEW = std::mem::zeroed();
        dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
        if EnumDisplaySettingsW(mi.szDevice.as_ptr(), ENUM_CURRENT_SETTINGS, &mut dm) == 0 {
            return None;
        }
        let hz = dm.dmDisplayFrequency;
        (hz > 1).then_some(hz)
    }
}

fn fps_color(f: f64) -> u32 {
    if f >= 100.0 { 0x81c784 } else if f >= 50.0 { 0xfff176 } else { 0xe57373 }
}

/// График под строкой оверлея: линия по точкам и полупрозрачная заливка под ней.
/// `po` — премультиплицированные пиксели ARGB, график рисуется поверх (в полосе text_h..text_h+gh).
fn draw_graph(po: &mut [u32], ww: i32, hh: i32, top: i32, gh: i32, vals: &[f64], ping: bool, sc: f64) {
    let ok: Vec<f64> = vals.iter().copied().filter(|v| v.is_finite()).collect();
    if ok.is_empty() {
        return;
    }
    let max = ok.iter().cloned().fold(0.0, f64::max);
    let min = ok.iter().cloned().fold(f64::MAX, f64::min);
    // шкала: немного места сверху и снизу, у пинга — от нуля
    let (lo, hi) = if ping { (0.0, (max * 1.2).max(20.0)) } else { ((min * 0.8).max(0.0), (max * 1.1).max(min + 10.0)) };
    let m = (4.0 * sc) as i32;
    let (x0, x1) = (m, ww - m);
    let (y0, y1) = (top + 2, (top + gh).min(hh - 2));
    let n = vals.len();
    let px = |i: usize| x0 as f64 + (x1 - x0) as f64 * i as f64 / (n.max(2) - 1) as f64;
    let py = |v: f64| y1 as f64 - (y1 - y0) as f64 * ((v - lo) / (hi - lo)).clamp(0.0, 1.0);
    let mut blend = |x: i32, y: i32, col: u32, a: u32| {
        if x < 0 || y < 0 || x >= ww || y >= hh || a == 0 {
            return;
        }
        let i = (y * ww + x) as usize;
        let d = po[i];
        let inv = 255 - a;
        let ch = |sh: u32| (((col >> sh) & 0xff) * a / 255 + ((d >> sh) & 0xff) * inv / 255).min(255);
        let da = (d >> 24) & 0xff;
        po[i] = ((a + da * inv / 255).min(255) << 24) | (ch(16) << 16) | (ch(8) << 8) | ch(0);
    };
    let last = ok.last().copied().unwrap_or(0.0);
    let col = if ping { ping_color(last) } else { fps_color(last) };
    let lw = (1.5 * sc).max(1.0);
    for i in 1..n {
        let (a, b) = (vals[i - 1], vals[i]);
        if !a.is_finite() || !b.is_finite() {
            continue;
        }
        let (xa, xb) = (px(i - 1), px(i));
        let (ya, yb) = (py(a), py(b));
        let steps = ((xb - xa).abs().max((yb - ya).abs()) * 2.0).ceil().max(1.0) as i32;
        for s in 0..=steps {
            let t = s as f64 / steps as f64;
            let (x, y) = (xa + (xb - xa) * t, ya + (yb - ya) * t);
            // заливка под линией
            if s % 2 == 0 {
                for yy in (y as i32 + 1)..y1 {
                    blend(x as i32, yy, col, 38);
                }
            }
            let r = lw.ceil() as i32;
            for dy in -r..=r {
                for dx in -r..=r {
                    let d = ((dx * dx + dy * dy) as f64).sqrt();
                    if d <= lw {
                        blend(x as i32 + dx, y as i32 + dy, col, (255.0 * (1.0 - (d / (lw + 0.5)).powi(2))) as u32);
                    }
                }
            }
        }
    }
}

fn temp_color(t: u32) -> u32 {
    if t < 70 { 0x81c784 } else if t < 82 { 0xfff176 } else { 0xe57373 }
}

fn load_color(p: f64) -> u32 {
    if p < 80.0 { 0xe0e0e0 } else if p < 95.0 { 0xfff176 } else { 0xff8a65 }
}

fn ping_color(ms: f64) -> u32 {
    if ms < 60.0 { 0x81c784 } else if ms < 120.0 { 0xfff176 } else { 0xe57373 }
}

fn en_name(ru: &str) -> &str {
    match ru {
        "Стокгольм" => "Stockholm", "Стокгольм 2" => "Stockholm 2", "Хельсинки" => "Helsinki",
        "Варшава" => "Warsaw", "Франкфурт" => "Frankfurt", "Вена" => "Vienna", "Амстердам" => "Amsterdam",
        "Париж" => "Paris", "Лондон" => "London", "Мадрид" => "Madrid", "Дубай" => "Dubai", "Стамбул" => "Istanbul",
        _ => ru,
    }
}

impl App {
    pub fn ov_keys(&self) -> Vec<u32> {
        self.cfg.v.get("overlay_keys").and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_u64().map(|v| v as u32)).collect::<Vec<_>>())
            .filter(|v| !v.is_empty()).unwrap_or_else(|| vec![0x11, 0x12])
    }

    /// Показывать ли пинг в оверлее (по умолчанию — да).
    pub fn ov_ping_on(&self) -> bool {
        self.cfg.v.get("overlay_ping").and_then(|v| v.as_bool()).unwrap_or(true)
    }

    /// Что в оверлее: 0 — только FPS, 1 — только пинг, 2 — FPS и пинг.
    pub fn ov_mode(&self) -> usize {
        match (self.cfg.b("overlay_fps"), self.ov_ping_on()) {
            (true, false) => 0,
            (false, true) => 1,
            _ => 2,
        }
    }

    pub fn set_ov_mode(&mut self, mode: usize) {
        self.cfg.set("overlay_fps", json!(mode != 1));
        self.cfg.set("overlay_ping", json!(mode != 0));
        self.overlay_settings_changed(true);
    }

    fn ov_scale(&self) -> f64 {
        self.cfg.f("ov_scale").filter(|v| *v > 0.2).unwrap_or(1.0)
    }

    fn use_rtss(&self) -> bool {
        self.cfg.b("overlay_rtss") && rtss_exe().is_some()
    }

    /// Включение/выключение оверлея и FPS из меню.
    pub fn overlay_settings_changed(&mut self, was_on: bool) {
        self.overlay_hide();
        let on = self.cfg.b("overlay");
        if !on || !self.cfg.b("overlay_fps") {
            self.ov.fps.stop();
        }
        if !on {
            self.ov.visible = false;
            return;
        }
        if self.cfg.b("overlay_rtss") && rtss_exe().is_none() {
            ui::msg(self.hwnd, "RTSS не установлен — оверлей будет встроенный.\n\nЕсли скачал установщик RTSS \
                     (RTSSSetup…exe) — запусти его один раз, дальше NetMeter сам будет им пользоваться.",
                    MB_ICONINFORMATION);
        }
        self.ov.visible = true;
        self.ov.prepared = false;
        if !was_on {
            let mut txt = format!("Оверлей включён — поверх игр.\n\nПоказать / скрыть: {}\n\
                                   Сменить сочетание: ПКМ → Оверлей → «Сочетание клавиш…»", keys_name(&self.ov_keys()));
            if !is_admin() {
                txt += "\n\nДля счётчика FPS (и для клавиш в играх, запущенных от администратора) NetMeter нужно \
                        запускать от имени администратора. Перезапустить сейчас?";
                if ui::msg(self.hwnd, &txt, MB_YESNO | MB_ICONQUESTION) == IDYES {
                    self.cfg.set("admin", json!(true));
                    if relaunch_as_admin() {
                        unsafe { PostMessageW(self.hwnd, WM_CLOSE, 0, 0) };
                    }
                }
            } else {
                ui::msg(self.hwnd, &txt, MB_ICONINFORMATION);
            }
        }
        self.overlay_update();
    }

    fn overlay_prepare(&mut self) {
        if self.cfg.b("overlay_fps") && !self.ov.fps.running() {
            self.ov.fps.start();
        }
        if self.use_rtss() && !process_running("rtss.exe") {
            if let Some(p) = rtss_exe() {
                shell_open(&p);
            }
        }
        self.ov.prepared = true;
    }

    pub fn overlay_hide(&mut self) {
        if !self.ov.hwnd.is_null() {
            unsafe { DestroyWindow(self.ov.hwnd) };
            self.ov.hwnd = std::ptr::null_mut();
        }
        if self.ov.rtss_on {
            rtss_release();
            self.ov.rtss_on = false;
        }
    }

    fn toggle_overlay(&mut self) {
        self.ov.visible = !self.ov.visible;
        if self.ov.visible {
            self.ov.prepared = false;
            self.overlay_update();
        } else {
            self.overlay_hide();
            self.ov.fps.stop();
        }
    }

    /// Привязка только к процессу активного окна.
    fn fps_for_foreground(&mut self) -> Option<f64> {
        let pid = unsafe {
            let fg = GetForegroundWindow();
            let mut pid = 0u32;
            if !fg.is_null() {
                GetWindowThreadProcessId(fg, &mut pid);
            }
            pid
        };
        if pid == 0 { None } else { self.ov.fps.fps(pid) }
    }

    fn fps_now(&mut self) -> (Option<f64>, String) {
        self.ov.fps.low.set(None);
        if !self.cfg.b("overlay_fps") {
            return (None, String::new());
        }
        let st = self.ov.fps.status();
        if !self.ov.fps.running() && st != "нужны права администратора"
            && self.ov.fps.last_try.map_or(true, |t| t.elapsed().as_secs() > 10) {
            self.ov.fps.start();
        }
        let st = self.ov.fps.status();
        if st == "нужны права администратора" {
            return (None, "админ".into());
        }
        if st == "нет PresentMon.exe" || st.starts_with("не запустился") {
            return (None, st);
        }
        (self.fps_for_foreground(), String::new())
    }

    /// Пинг для оверлея: (текст, цвет).
    fn ov_ping(&self) -> (String, u32, Option<f64>, f64, String) {
        let p = self.ping.lock().unwrap();
        let off = self.target_offset(&p.target, p.is_region(&p.target));
        let name = self.auto_game_name().or_else(|| region_name(&p.target).map(|s| en_name(s).to_string())).or_else(|| {
            self.cfg.custom_targets().into_iter().find(|(_, a)| *a == p.target).map(|(n, _)| n)
        }).unwrap_or_else(|| p.target.clone());
        match p.status {
            Status::Ok if p.ms.is_some() => {
                let ms = (p.ms.unwrap() + off).max(0.0);
                (format!("{} мс", crate::ping::reading(ms, off)), ping_color(ms), Some(ms), p.loss, name)
            }
            Status::Lost => ("нет пинга".into(), 0xe57373, None, p.loss, name),
            _ => ("… мс".into(), 0xbdbdbd, None, p.loss, name),
        }
    }

    /// Раз в полсекунды: обновить оверлей.
    pub fn overlay_update(&mut self) {
        if !self.cfg.b("overlay") || !self.ov.visible {
            return;
        }
        if !self.ov.prepared {
            self.overlay_prepare();
        }
        // оверлей только в играх: на рабочем столе и в обычных программах прячем
        if !self.ov.in_move_mode && !crate::autogame::game_in_front(self.widget) {
            if self.ov.rtss_on {
                rtss_update("");
            }
            if !self.ov.hwnd.is_null() {
                unsafe { ShowWindow(self.ov.hwnd, SW_HIDE) };
            }
            return;
        }
        if !self.ov.hwnd.is_null() && unsafe { IsWindowVisible(self.ov.hwnd) } == 0 {
            unsafe { ShowWindow(self.ov.hwnd, SW_SHOWNOACTIVATE) };
        }
        let (fps, note) = self.fps_now();
        let (ping_t, ping_c, ping_ms, loss, name) = self.ov_ping();

        if self.use_rtss() && process_running("rtss.exe") && !self.ov.in_move_mode {
            if !self.ov.hwnd.is_null() {
                unsafe { DestroyWindow(self.ov.hwnd) };
                self.ov.hwnd = std::ptr::null_mut();
            }
            let mut parts = Vec::new();
            if self.cfg.b("overlay_fps") {
                parts.push("<C=4FC3F7>FPS<C> <FR>".to_string());
            }
            if self.ov_ping_on() {
                match ping_ms {
                    Some(ms) => {
                        let prefix = if ping_t.starts_with('≈') { "~" } else { "" };
                        parts.push(format!("<C=9E9E9E>Ping<C> <C={:06X}>{prefix}{ms:.0} ms<C>", ping_color(ms)));
                    }
                    None if ping_t == "нет пинга" => parts.push("<C=9E9E9E>Ping<C> <C=E57373>LOST<C>".into()),
                    None => parts.push("<C=9E9E9E>Ping<C> ...".into()),
                }
                if loss >= 5.0 {
                    parts.push(format!("<C=FF8A65>loss {loss:.0}%<C>"));
                }
            }
            for (t, _) in self.ov_extra() {
                parts.push(format!("<C=BDBDBD>{t}<C>").replace('°', "C"));
            }
            let mut line = parts.join("  ");
            if self.ov_ping_on() && name.is_ascii() && !name.is_empty() {
                line += &format!(" <C=757575>({name})<C>");
            }
            self.ov.rtss_on = rtss_update(&line);
            return;
        }

        let mut items: Vec<(String, u32)> = Vec::new();
        if self.cfg.b("overlay_fps") {
            items.push(match fps {
                Some(f) => (format!("{f:.0} FPS"), fps_color(f)),
                None if note == "админ" => ("FPS: нужен админ".into(), 0xbdbdbd),
                None => ("FPS —".into(), 0xbdbdbd),
            });
        }
        if self.ov_ping_on() {
            if self.auto.active.as_ref().is_some_and(|a| crate::game::GTA_PROCS.contains(&a.exe.as_str())) {
                items.push((name.chars().take(32).collect(), 0xbdbdbd));
            }
            items.push((ping_t, ping_c));
        }
        items.extend(self.ov_extra());
        // график: FPS или пинг за последние ~20 секунд
        let gmode = self.cfg.s("ov_graph");
        let gval = match gmode.as_str() {
            "fps" => fps,
            "ping" => ping_ms,
            _ => None,
        };
        if gmode == "fps" || gmode == "ping" {
            self.ov.graph.push_back(gval.unwrap_or(f64::NAN));
            while self.ov.graph.len() > 80 {
                self.ov.graph.pop_front();
            }
        } else {
            self.ov.graph.clear();
        }
        self.ov_render(&items);
    }

    /// Доп. показатели: 1% low, видеокарта, процессор (что включено в настройках).
    fn ov_extra(&mut self) -> Vec<(String, u32)> {
        let (want_gpu, want_cpu, want_mem) = (self.cfg.b("ov_gpu"), self.cfg.b("ov_cpu"), self.cfg.b("ov_mem"));
        self.ov.hw.update(want_gpu, want_cpu, want_mem);
        let mut v = Vec::new();
        if self.cfg.b("ov_low") && self.cfg.b("overlay_fps") {
            if let Some(l) = self.ov.fps.low.get() {
                v.push((format!("1% {l:.0}"), fps_color(l)));
            }
        }
        if want_gpu {
            if let Some((load, temp)) = self.ov.hw.gpu {
                let t = temp.map(|t| format!(" {t}°")).unwrap_or_default();
                v.push((format!("GPU {load}%{t}"), temp.map_or(load_color(load as f64), temp_color)));
            }
        }
        if want_cpu {
            if let Some(c) = self.ov.hw.cpu {
                let t = self.ov.hw.cpu_temp;
                let ts = t.map(|t| format!(" {t:.0}°")).unwrap_or_default();
                v.push((format!("CPU {c:.0}%{ts}"), t.map_or(load_color(c), |t| temp_color(t.round() as u32))));
            }
        }
        if want_mem {
            let gb = |b: u64| b as f64 / 1024f64.powi(3);
            if let Some((used, total)) = self.ov.hw.vram {
                v.push((format!("VRAM {:.1}/{:.0}", gb(used), gb(total)), load_color(100.0 * used as f64 / total as f64)));
            }
            if let Some((used, total)) = self.ov.hw.ram {
                v.push((format!("RAM {:.1}/{:.0}", gb(used), gb(total)), load_color(100.0 * used as f64 / total as f64)));
            }
        }
        v
    }

    fn ov_ensure_window(&mut self) {
        if !self.ov.hwnd.is_null() && unsafe { IsWindow(self.ov.hwnd) } != 0 {
            return;
        }
        unsafe {
            let inst = GetModuleHandleW(std::ptr::null());
            let class = w("NetMeterOverlay");
            let wc = WNDCLASSW {
                style: 0, lpfnWndProc: Some(ov_proc), cbClsExtra: 0, cbWndExtra: 0, hInstance: inst,
                hIcon: std::ptr::null_mut(), hCursor: LoadCursorW(std::ptr::null_mut(), IDC_SIZEALL),
                hbrBackground: std::ptr::null_mut(), lpszMenuName: std::ptr::null(), lpszClassName: class.as_ptr(),
            };
            RegisterClassW(&wc);
            // клики насквозь (TRANSPARENT), без фокуса, не в панели задач
            let ex = WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT;
            self.ov.hwnd = CreateWindowExW(ex, class.as_ptr(), w("NetMeter overlay").as_ptr(), WS_POPUP,
                                           0, 0, 10, 10, std::ptr::null_mut(), std::ptr::null_mut(), inst,
                                           std::ptr::null());
            ShowWindow(self.ov.hwnd, SW_SHOWNOACTIVATE);
        }
    }

    fn ov_clickthrough(&self, on: bool) {
        unsafe {
            let ex = GetWindowLongW(self.ov.hwnd, GWL_EXSTYLE) as u32;
            let ex = if on { ex | WS_EX_TRANSPARENT } else { ex & !WS_EX_TRANSPARENT };
            SetWindowLongW(self.ov.hwnd, GWL_EXSTYLE, ex as i32);
        }
    }

    /// Нарисовать оверлей: цветной текст с чёрной обводкой (читается на любом фоне игры).
    fn ov_render(&mut self, items: &[(String, u32)]) {
        self.ov_ensure_window();
        let k = self.ov_scale();
        let sc = self.scale * k;
        let o = (1.5 * sc).round().max(1.0) as i32;
        unsafe {
            let px = -((15.0 * sc * 96.0 / 72.0).round() as i32);
            let font = CreateFontW(px, 0, 0, 0, 600, 0, 0, 0, 1, 0, 0, 4, 0, w("Segoe UI Semibold").as_ptr());
            let screen = GetDC(std::ptr::null_mut());
            let dc = CreateCompatibleDC(screen);
            SelectObject(dc, font);
            // размеры
            let gap = (16.0 * sc) as i32;
            let mut x = (4.0 * sc) as i32;
            let mut runs = Vec::new();
            let mut th = 0;
            for (t, c) in items {
                let t = crate::i18n::tr(t);
                let wt: Vec<u16> = t.encode_utf16().chain(std::iter::once(0)).collect();
                let mut sz = SIZE { cx: 0, cy: 0 };
                GetTextExtentPoint32W(dc, wt.as_ptr(), (wt.len() - 1) as i32, &mut sz);
                runs.push((x, wt, sz.cx, *c));
                th = th.max(sz.cy);
                x += sz.cx + gap;
            }
            let style = self.cfg.s("ov_style"); // "" — обводка, "panel" — плашка, "shadow" — тень
            let panel = style == "panel";
            let pad_x = if panel { (6.0 * sc) as i32 } else { 0 };
            let graph: Vec<f64> = self.ov.graph.iter().copied().collect();
            let gh = if graph.len() >= 2 { (34.0 * sc) as i32 } else { 0 };
            let ww = (x - gap + (6.0 * sc) as i32 + o + 2 * pad_x).max(if gh > 0 { (170.0 * sc) as i32 } else { 0 });
            let text_h = th + (4.0 * sc) as i32 + 2 * o;
            let hh = text_h + if gh > 0 { gh + (4.0 * sc) as i32 } else { 0 };
            let ty = (2.0 * sc) as i32 + o;

            // две маски: обводка и сам текст
            let mk = |w_: i32, h_: i32| {
                let mut bmi: BITMAPINFO = std::mem::zeroed();
                bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
                bmi.bmiHeader.biWidth = w_;
                bmi.bmiHeader.biHeight = -h_;
                bmi.bmiHeader.biPlanes = 1;
                bmi.bmiHeader.biBitCount = 32;
                let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
                let b = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
                (b, bits as *mut u32)
            };
            let (b_out, p_out) = mk(ww, hh);
            let (b_txt, p_txt) = mk(ww, hh);
            if b_out.is_null() || b_txt.is_null() {
                DeleteDC(dc);
                ReleaseDC(std::ptr::null_mut(), screen);
                DeleteObject(font);
                return;
            }
            SetBkMode(dc, TRANSPARENT as i32);
            SetTextColor(dc, 0xFFFFFF);
            let old = SelectObject(dc, b_out);
            for (rx, wt, _, _) in &runs {
                let rx = rx + pad_x;
                if style == "shadow" {
                    // мягкая тень вниз-вправо
                    TextOutW(dc, rx + o + o, ty + o + o, wt.as_ptr(), (wt.len() - 1) as i32);
                } else if !panel {
                    for dx in [-o, 0, o] {
                        for dy in [-o, 0, o] {
                            if dx != 0 || dy != 0 {
                                TextOutW(dc, rx + dx + o, ty + dy, wt.as_ptr(), (wt.len() - 1) as i32);
                            }
                        }
                    }
                }
            }
            SelectObject(dc, b_txt);
            for (rx, wt, _, _) in &runs {
                TextOutW(dc, rx + pad_x + o, ty, wt.as_ptr(), (wt.len() - 1) as i32);
            }
            GdiFlush();
            let n = (ww * hh) as usize;
            let po = std::slice::from_raw_parts_mut(p_out, n);
            let pt = std::slice::from_raw_parts(p_txt, n);
            let moving = self.ov.in_move_mode;
            for yy in 0..hh {
                for xx in 0..ww {
                    let i = (yy * ww + xx) as usize;
                    let cov = |p: u32| ((p >> 16) & 0xff).max((p >> 8) & 0xff).max(p & 0xff);
                    let (fo, ft) = (cov(po[i]), cov(pt[i]));
                    let col = runs.iter().find(|(rx, _, w_, _)| xx >= rx + pad_x + o - 1 && xx <= rx + pad_x + o + w_ + 1)
                        .map(|r| r.3).unwrap_or(0xffffff);
                    let (r, g, b) = ((col >> 16) & 0xff, (col >> 8) & 0xff, col & 0xff);
                    let fo = if style == "shadow" { fo * 3 / 4 } else { fo };
                    let mut a = fo.max(ft);
                    let (mut pr, mut pg, mut pb) = (r * ft / 255, g * ft / 255, b * ft / 255);
                    // плашка (и подложка под графиком): полупрозрачный тёмный фон под текстом
                    let under = panel || (gh > 0 && yy >= text_h);
                    if under && !moving {
                        let bg_a = 165u32;
                        let rest = 255 - a;
                        let add = bg_a * rest / 255;
                        pr += 0x10 * add / 255;
                        pg += 0x14 * add / 255;
                        pb += 0x1a * add / 255;
                        a += add;
                    }
                    if moving {
                        // в режиме перетаскивания — видимая плашка
                        let bg_a = 200u32;
                        let rest = 255 - a;
                        let add = bg_a * rest / 255;
                        pr += 0x26 * add / 255;
                        pg += 0x32 * add / 255;
                        pb += 0x38 * add / 255;
                        a += add;
                    }
                    po[i] = (a << 24) | (pr << 16) | (pg << 8) | pb;
                }
            }
            if gh > 0 {
                draw_graph(po, ww, hh, text_h, gh, &graph, self.cfg.s("ov_graph") == "ping", sc);
            }
            SelectObject(dc, b_out);
            let (x, y) = self.ov_place(ww, hh);
            let pt_ = POINT { x, y };
            let size = SIZE { cx: ww, cy: hh };
            let src = POINT { x: 0, y: 0 };
            let opacity = self.cfg.f("ov_opacity").unwrap_or(1.0).clamp(0.2, 1.0);
            let alpha = if moving { 255 } else { (255.0 * opacity) as u8 };
            let blend = BLENDFUNCTION { BlendOp: 0, BlendFlags: 0, SourceConstantAlpha: alpha, AlphaFormat: 1 };
            UpdateLayeredWindow(self.ov.hwnd, screen, &pt_, &size, dc, &src, 0, &blend, ULW_ALPHA);
            SetWindowPos(self.ov.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            SelectObject(dc, old);
            DeleteObject(b_out);
            DeleteObject(b_txt);
            DeleteDC(dc);
            ReleaseDC(std::ptr::null_mut(), screen);
            DeleteObject(font);
            self.ov.pos = (x, y);
            self.ov.size = (ww, hh);
        }
    }

    /// Где стоит оверлей: на мониторе активного окна (игра может быть на втором мониторе).
    fn ov_place(&self, w_: i32, h_: i32) -> (i32, i32) {
        if self.ov.moving.is_some() {
            return self.ov.pos;
        }
        unsafe {
            let fg = GetForegroundWindow();
            let own = fg == self.hwnd || fg == self.ov.hwnd;
            let mon = MonitorFromWindow(if fg.is_null() || own { GetDesktopWindow() } else { fg }, MONITOR_DEFAULTTOPRIMARY);
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            GetMonitorInfoW(mon, &mut mi);
            let (m, wa) = (mi.rcMonitor, mi.rcWork);
            let pad = self.s(8.0);
            let full = crate::fullscreen_app_active(self.hwnd);
            let bottom = if full { m.bottom } else { wa.bottom } - pad;
            let pos = self.cfg.s("ov_pos");
            if pos == "custom" {
                if let Some(xy) = self.cfg.v.get("ov_xy").and_then(|v| v.as_array()) {
                    let x = xy.first().and_then(|v| v.as_f64()).unwrap_or(0.0) as i32;
                    let y = xy.get(1).and_then(|v| v.as_f64()).unwrap_or(0.0) as i32;
                    let (vx, vy) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
                    let (vw, vh) = (GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN));
                    return (x.clamp(vx, (vx + vw - w_).max(vx)), y.clamp(vy, (vy + vh - h_).max(vy)));
                }
            }
            let x = match pos.as_str() {
                "tr" | "br" => m.right - w_ - pad,
                "tc" => m.left + (m.right - m.left - w_) / 2,
                _ => m.left + pad,
            };
            let y = if pos == "bl" || pos == "br" { bottom - h_ } else { m.top + pad };
            (x, y)
        }
    }

    /// Режим перетаскивания: оверлей становится видимой плашкой, тащим мышкой.
    pub fn ov_move_mode(&mut self) {
        if !self.cfg.b("overlay") {
            self.cfg.set("overlay", json!(true));
            self.overlay_settings_changed(true);
        }
        self.ov.visible = true;
        self.ov.in_move_mode = true;
        self.overlay_hide();
        self.overlay_update();
        self.ov_clickthrough(false);
        ui::msg(self.hwnd, "Перетащи оверлей мышкой в нужное место и отпусти — положение сохранится.",
                MB_ICONINFORMATION);
    }

    fn ov_mouse(&mut self, msg: u32) {
        if !self.ov.in_move_mode {
            return;
        }
        let mut pt = POINT { x: 0, y: 0 };
        unsafe { GetCursorPos(&mut pt) };
        match msg {
            WM_LBUTTONDOWN => {
                self.ov.moving = Some((pt.x - self.ov.pos.0, pt.y - self.ov.pos.1));
                unsafe { SetCapture(self.ov.hwnd) };
            }
            WM_MOUSEMOVE => {
                if let Some((dx, dy)) = self.ov.moving {
                    self.ov.pos = (pt.x - dx, pt.y - dy);
                    unsafe {
                        SetWindowPos(self.ov.hwnd, HWND_TOPMOST, self.ov.pos.0, self.ov.pos.1, 0, 0,
                                     SWP_NOSIZE | SWP_NOACTIVATE);
                    }
                }
            }
            WM_LBUTTONUP => {
                unsafe { ReleaseCapture() };
                if self.ov.moving.take().is_some() {
                    self.cfg.v.insert("ov_xy".into(), json!([self.ov.pos.0, self.ov.pos.1]));
                    self.cfg.set("ov_pos", json!("custom"));
                    self.ov.in_move_mode = false;
                    self.ov_clickthrough(true);
                    self.overlay_update();
                }
            }
            _ => {}
        }
    }

    /// Каждые 40 мс: сочетание срабатывает, когда его зажали и отпустили без других клавиш
    /// (так Ctrl+Alt не мешает другим сочетаниям вроде Ctrl+Alt+Del).
    pub fn hotkey_poll(&mut self) {
        if self.ov.recording && unsafe { IsWindow(self.ov.rec_hwnd) } == 0 {
            self.ov.recording = false; // окно записи закрыли крестиком
        }
        if !self.cfg.b("overlay") || self.ov.recording {
            return;
        }
        let combo = self.ov_keys();
        if !self.ov.hk_armed && !self.ov.hk_spoiled && !any_key_down(&combo) {
            return; // быстрый путь: опрашиваем только клавиши сочетания
        }
        let now = pressed_keys();
        if now.is_empty() {
            if self.ov.hk_armed && !self.ov.hk_spoiled {
                self.toggle_overlay();
            }
            self.ov.hk_armed = false;
            self.ov.hk_spoiled = false;
        } else {
            if now.iter().any(|k| !combo.contains(k)) {
                self.ov.hk_spoiled = true; // зажата лишняя клавиша — это другое сочетание
            }
            if combo.iter().all(|k| now.contains(k)) {
                self.ov.hk_armed = true;
            }
        }
    }

    pub fn record_hotkey(&mut self) {
        self.ov.recording = true;
        let cur = self.ov_keys();
        let mut best: HashSet<u32> = HashSet::new();
        let mut keys: Vec<u32> = cur;
        let mut warned = false;
        self.ov.rec_hwnd = ui::open("Сочетание для оверлея", 360.0, 30, Box::new(move |u| {
            let now = pressed_keys();
            if !now.is_empty() {
                if now.len() >= best.len() {
                    best = now.clone();
                }
            } else if !best.is_empty() {
                keys = best.iter().cloned().collect();
                best.clear();
            }
            u.text("Зажми новое сочетание клавиш и отпусти.\nНапример Ctrl + Alt или Alt + F1.", ui::FG);
            u.gap(10.0);
            let shown = if !best.is_empty() { best.iter().cloned().collect::<Vec<_>>() } else { keys.clone() };
            u.text_f(&keys_name(&shown), ui::ACCENT, Font::Big);
            if warned {
                u.gap(4.0);
                u.text("Одной клавиши Ctrl/Shift/Alt мало — добавь ещё одну.", ui::BAD);
            }
            u.gap(12.0);
            let mut keep = true;
            u.row(|u| {
                if u.button("Сохранить", true) {
                    if keys.len() == 1 && [0x10, 0x11, 0x12].contains(&keys[0]) {
                        warned = true;
                    } else if !keys.is_empty() {
                        let k = keys.clone();
                        with_app(|a| {
                            a.cfg.set("overlay_keys", Value::from(k));
                            a.ov.recording = false;
                        });
                        keep = false;
                    }
                }
                if u.button("Отмена", false) {
                    with_app(|a| a.ov.recording = false);
                    keep = false;
                }
            });
            keep
        }));
    }
}

unsafe extern "system" fn ov_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_LBUTTONDOWN | WM_MOUSEMOVE | WM_LBUTTONUP => {
            with_app(|a| a.ov_mouse(msg));
            0
        }
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batched_high_fps_and_stale_frames() {
        let now = Instant::now();
        let mut q = Frames::new();
        for i in 0..=3960 {
            record_frame(&mut q, now, i as f64 / 360.0, 1000.0 / 360.0);
        }
        assert_eq!(q.len(), 3601);
        assert!((frame_rate(&q, now).unwrap().1 - 360.0).abs() < 0.01);
        assert!((low_fps(&q).unwrap() - 360.0).abs() < 0.01);
        assert!(frame_rate(&q, now + std::time::Duration::from_secs(2)).is_none());
    }

    #[test]
    fn pause_outside_window_and_invalid_samples() {
        let now = Instant::now();
        let mut q = Frames::new();
        record_frame(&mut q, now, 0.0, 10.0);
        record_frame(&mut q, now, 20.0, 20000.0);
        for i in 1..=60 {
            record_frame(&mut q, now, 20.0 + i as f64 / 60.0, 1000.0 / 60.0);
        }
        record_frame(&mut q, now, 21.0, 1.0);
        record_frame(&mut q, now, 22.0, f64::NAN);
        assert_eq!(frame_rate(&q, now).unwrap().1, 60.0);
        assert!((low_fps(&q).unwrap() - 60.0).abs() < 0.01);
        record_frame(&mut q, now, 1.0, 10.0);
        assert!(frame_rate(&q, now).is_none());
    }

    #[test]
    fn only_the_requested_process_and_one_swap_chain() {
        let meter = FpsMeter::new();
        let now = Instant::now();
        for (pid, sc, fps) in [(10, 1, 90), (10, 2, 30), (20, 1, 144)] {
            let mut d = meter.data.lock().unwrap();
            for i in 0..=fps {
                record_frame(d.entry((pid, sc)).or_default(), now, i as f64 / fps as f64, 1000.0 / fps as f64);
            }
        }
        assert_eq!(meter.fps(10), Some(90.0));
        assert_eq!(meter.fps(30), None);
        assert_eq!(meter.low.get(), None);
    }
}
