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

pub struct FpsMeter {
    child: Option<Child>,
    job: HANDLE,
    data: Arc<Mutex<HashMap<(u32, u64), VecDeque<(Instant, f64, f64)>>>>, // (когда пришло, время кадра в PresentMon, мс между кадрами)
    pub status: Arc<Mutex<String>>,
    last_try: Option<Instant>,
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
                if ms <= 0.0 {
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
                q.push_back((Instant::now(), t, ms));
                if q.len() > 2000 {
                    q.pop_front();
                }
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
            while q.front().map_or(false, |(t, _, _)| now.duration_since(*t).as_secs_f64() > 3.0) {
                q.pop_front();
            }
            !q.is_empty()
        });
        // основная цепочка кадров игры — та, где кадров больше всего
        let mut best: Option<(usize, f64)> = None;
        for ((p, _), q) in d.iter() {
            if *p != pid {
                continue;
            }
            // цепочка перестала рисовать (свернули) — пропускаем
            if q.back().map_or(true, |(t, _, _)| now.duration_since(*t).as_secs_f64() > 1.5) {
                continue;
            }
            // ровно последняя секунда по часам самого PresentMon: кадров за секунду = FPS
            let last = q.back().map(|x| x.1).unwrap_or(f64::NAN);
            let vals: Vec<f64> = if last.is_finite() {
                q.iter().filter(|(_, t, _)| t.is_finite() && *t > last - 1.0).map(|x| x.2).collect()
            } else {
                q.iter().filter(|(t, _, _)| now.duration_since(*t).as_secs_f64() <= 1.0).map(|x| x.2).collect()
            };
            if vals.len() < 2 {
                continue;
            }
            let span: f64 = vals.iter().sum();
            let f = vals.len() as f64 * 1000.0 / span.max(1.0);
            if best.map_or(true, |(n, _)| vals.len() > n) {
                best = Some((vals.len(), f));
            }
        }
        best.map(|b| b.1)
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
        self.data.lock().unwrap().clear();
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
    kids: (u32, Option<Instant>, Vec<u32>, Vec<u32>),
    pos: (i32, i32),
    size: (i32, i32),
    prepared: bool,
}

impl Overlay {
    pub fn new(visible: bool) -> Self {
        Overlay {
            hwnd: std::ptr::null_mut(), visible, moving: None, in_move_mode: false, fps: FpsMeter::new(),
            rtss_on: false, hk_armed: false, hk_spoiled: false, recording: false, rec_hwnd: std::ptr::null_mut(),
            kids: (0, None, Vec::new(), Vec::new()), pos: (0, 0), size: (0, 0), prepared: false,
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

    /// FPS активной программы. Если сама не рисует (браузер, Discord) — её дочерний процесс;
    /// на рабочем столе — FPS Windows (dwm.exe).
    fn fps_for_foreground(&mut self) -> Option<f64> {
        let pid = unsafe {
            let fg = GetForegroundWindow();
            let mut pid = 0u32;
            if !fg.is_null() {
                GetWindowThreadProcessId(fg, &mut pid);
            }
            pid
        };
        if pid != 0 {
            if let Some(f) = self.ov.fps.fps(pid) {
                return Some(f);
            }
        }
        if self.ov.kids.0 != pid || self.ov.kids.1.map_or(true, |t| t.elapsed().as_secs() >= 3) {
            let procs = processes();
            let mut kids = Vec::new();
            let mut stack = vec![pid];
            while let Some(p) = stack.pop() {
                for (c, pp, _) in &procs {
                    if *pp == p && *c != p && !kids.contains(c) && pid != 0 {
                        kids.push(*c);
                        stack.push(*c);
                    }
                }
            }
            let dwm = procs.iter().filter(|p| p.2 == "dwm.exe").map(|p| p.0).collect();
            self.ov.kids = (pid, Some(Instant::now()), kids, dwm);
        }
        let best = self.ov.kids.2.iter().filter_map(|k| self.ov.fps.fps(*k)).fold(None, |a: Option<f64>, v| Some(a.map_or(v, |a| a.max(v))));
        if best.is_some() {
            return best;
        }
        self.ov.kids.3.iter().find_map(|d| self.ov.fps.fps(*d))
    }

    fn fps_now(&mut self) -> (Option<f64>, String) {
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
                let ms = p.ms.unwrap() + off;
                (format!("{ms:.0} мс"), ping_color(ms), Some(ms), p.loss, name)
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
                    Some(ms) => parts.push(format!("<C=9E9E9E>Ping<C> <C={:06X}>{ms:.0} ms<C>", ping_color(ms))),
                    None if ping_t == "нет пинга" => parts.push("<C=9E9E9E>Ping<C> <C=E57373>LOST<C>".into()),
                    None => parts.push("<C=9E9E9E>Ping<C> ...".into()),
                }
                if loss >= 5.0 {
                    parts.push(format!("<C=FF8A65>loss {loss:.0}%<C>"));
                }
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
            items.push((ping_t, ping_c));
        }
        self.ov_render(&items);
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
            let ww = x - gap + (6.0 * sc) as i32 + o;
            let hh = th + (4.0 * sc) as i32 + 2 * o;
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
                for dx in [-o, 0, o] {
                    for dy in [-o, 0, o] {
                        if dx != 0 || dy != 0 {
                            TextOutW(dc, rx + dx + o, ty + dy, wt.as_ptr(), (wt.len() - 1) as i32);
                        }
                    }
                }
            }
            SelectObject(dc, b_txt);
            for (rx, wt, _, _) in &runs {
                TextOutW(dc, rx + o, ty, wt.as_ptr(), (wt.len() - 1) as i32);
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
                    let col = runs.iter().find(|(rx, _, w_, _)| xx >= rx + o - 1 && xx <= rx + o + w_ + 1)
                        .map(|r| r.3).unwrap_or(0xffffff);
                    let (r, g, b) = ((col >> 16) & 0xff, (col >> 8) & 0xff, col & 0xff);
                    let mut a = fo.max(ft);
                    let (mut pr, mut pg, mut pb) = (r * ft / 255, g * ft / 255, b * ft / 255);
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
            SelectObject(dc, b_out);
            let (x, y) = self.ov_place(ww, hh);
            let pt_ = POINT { x, y };
            let size = SIZE { cx: ww, cy: hh };
            let src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION { BlendOp: 0, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: 1 };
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
