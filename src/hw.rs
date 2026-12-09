//! Датчики для оверлея. Ничего не встраивается в игру и не ставит своих драйверов:
//! - видеокарта NVIDIA — через nvml.dll из драйвера (та же библиотека, что у nvidia-smi);
//! - AMD и Intel — как в Диспетчере задач: температура из драйвера (D3DKMT), загрузка и
//!   занятая видеопамять — из счётчиков Windows (PDH);
//! - температура процессора — Windows её не отдаёт, поэтому берём у HWiNFO (общая память)
//!   или LibreHardwareMonitor (его веб-сервер), если они запущены;
//! - оперативная память — GlobalMemoryStatusEx.

use std::time::Instant;

use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Threading::GetSystemTimes;

use crate::util::w;

#[repr(C)]
#[derive(Default)]
struct Util {
    gpu: u32,
    memory: u32,
}

type FnInit = unsafe extern "C" fn() -> i32;
type FnHandle = unsafe extern "C" fn(u32, *mut *mut core::ffi::c_void) -> i32;
type FnUtil = unsafe extern "C" fn(*mut core::ffi::c_void, *mut Util) -> i32;
type FnTemp = unsafe extern "C" fn(*mut core::ffi::c_void, i32, *mut u32) -> i32;

#[repr(C)]
#[derive(Default)]
struct NvMem {
    total: u64,
    free: u64,
    used: u64,
}
type FnMem = unsafe extern "C" fn(*mut core::ffi::c_void, *mut NvMem) -> i32;

struct Nvml {
    dev: *mut core::ffi::c_void,
    util: FnUtil,
    temp: FnTemp,
    mem: Option<FnMem>,
}

impl Nvml {
    fn load() -> Option<Nvml> {
        unsafe {
            // nvml.dll ставится драйвером NVIDIA в System32 (в старых драйверах — в NVSMI)
            let mut lib = LoadLibraryW(w("nvml.dll").as_ptr());
            if lib.is_null() {
                lib = LoadLibraryW(w("C:\\Program Files\\NVIDIA Corporation\\NVSMI\\nvml.dll").as_ptr());
            }
            if lib.is_null() {
                return None;
            }
            let f = |n: &str| GetProcAddress(lib, format!("{n}\0").as_ptr());
            let init: FnInit = std::mem::transmute(f("nvmlInit_v2")?);
            let handle: FnHandle = std::mem::transmute(f("nvmlDeviceGetHandleByIndex_v2")?);
            let util: FnUtil = std::mem::transmute(f("nvmlDeviceGetUtilizationRates")?);
            let temp: FnTemp = std::mem::transmute(f("nvmlDeviceGetTemperature")?);
            if init() != 0 {
                return None;
            }
            let mut dev = std::ptr::null_mut();
            if handle(0, &mut dev) != 0 || dev.is_null() {
                return None;
            }
            let mem = f("nvmlDeviceGetMemoryInfo").map(|p| std::mem::transmute::<_, FnMem>(p));
            Some(Nvml { dev, util, temp, mem })
        }
    }

    fn read(&self) -> Option<(u32, Option<u32>)> {
        unsafe {
            let mut u = Util::default();
            if (self.util)(self.dev, &mut u) != 0 {
                return None;
            }
            let mut t = 0u32;
            let temp = ((self.temp)(self.dev, 0 /* NVML_TEMPERATURE_GPU */, &mut t) == 0).then_some(t);
            Some((u.gpu, temp))
        }
    }

    /// Видеопамять: (занято, всего), байты.
    fn vram(&self) -> Option<(u64, u64)> {
        let f = self.mem?;
        let mut m = NvMem::default();
        (unsafe { f(self.dev, &mut m) } == 0 && m.total > 0).then_some((m.used, m.total))
    }
}

#[derive(Default)]
pub struct Hw {
    nvml: Option<Nvml>,
    kmt: Option<Kmt>,
    pdh: Option<Pdh>,
    tried: bool,
    cpu_prev: Option<(u64, u64)>,
    last: Option<Instant>,
    /// загрузка видеокарты, % и температура, °C
    pub gpu: Option<(u32, Option<u32>)>,
    /// загрузка процессора, %
    pub cpu: Option<f64>,
    /// температура процессора, °C (от HWiNFO / LibreHardwareMonitor)
    pub cpu_temp: Option<f64>,
    /// видеопамять: занято / всего, байты
    pub vram: Option<(u64, u64)>,
    /// оперативная память: занято / всего, байты
    pub ram: Option<(u64, u64)>,
}

fn ft(f: &FILETIME) -> u64 {
    ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64
}

impl Hw {
    /// Обновить показания не чаще раза в секунду.
    pub fn update(&mut self, want_gpu: bool, want_cpu: bool, want_mem: bool) {
        if self.last.map_or(false, |t| t.elapsed().as_millis() < 950) {
            return;
        }
        self.last = Some(Instant::now());
        if (want_gpu || want_mem) && !self.tried {
            self.tried = true;
            self.nvml = Nvml::load();
            if self.nvml.is_none() {
                self.kmt = Kmt::load();
            }
            self.pdh = Pdh::open();
        }
        if let Some(p) = self.pdh.as_mut() {
            p.collect();
        }
        if want_gpu {
            self.gpu = match self.nvml.as_ref().and_then(|n| n.read()) {
                Some(g) => Some(g),
                None => {
                    let luid = self.kmt.as_ref().map(|k| k.luid);
                    let load = self.pdh.as_ref().and_then(|p| p.gpu_load(luid));
                    let temp = self.kmt.as_ref().and_then(|k| k.temperature());
                    if load.is_none() && temp.is_none() { None } else { Some((load.unwrap_or(0), temp)) }
                }
            };
        }
        if want_mem {
            self.vram = self.nvml.as_ref().and_then(|n| n.vram()).or_else(|| {
                let k = self.kmt.as_ref()?;
                let used = self.pdh.as_ref()?.vram_used(Some(k.luid))?;
                (k.vram_total > 0).then_some((used, k.vram_total))
            });
            self.ram = ram();
        }
        if want_cpu {
            sensors_wanted();
            self.cpu_temp = *CPU_TEMP.lock().unwrap();
            unsafe {
                let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
                let (mut idle, mut kern, mut user) = (z, z, z);
                if GetSystemTimes(&mut idle, &mut kern, &mut user) != 0 {
                    // время ядра включает простой
                    let (i, total) = (ft(&idle), ft(&kern) + ft(&user));
                    if let Some((pi, pt)) = self.cpu_prev {
                        let (di, dt) = (i.saturating_sub(pi), total.saturating_sub(pt));
                        if dt > 0 {
                            self.cpu = Some(100.0 * (1.0 - di as f64 / dt as f64).clamp(0.0, 1.0));
                        }
                    }
                    self.cpu_prev = Some((i, total));
                }
            }
        }
    }

    /// Видеокарта найдена?
    pub fn has_gpu(&self) -> bool {
        self.gpu.is_some()
    }
}

// ---------------------------------------------------------------- оперативная память

fn ram() -> Option<(u64, u64)> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    unsafe {
        let mut m: MEMORYSTATUSEX = std::mem::zeroed();
        m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        (GlobalMemoryStatusEx(&mut m) != 0).then(|| (m.ullTotalPhys - m.ullAvailPhys, m.ullTotalPhys))
    }
}

// ---------------------------------------------------------------- видеокарта через драйвер (D3DKMT)

#[repr(C)]
#[derive(Clone, Copy)]
struct Luid {
    low: u32,
    high: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AdapterInfo {
    h: u32,
    luid: Luid,
    sources: u32,
    precise: i32,
}

#[repr(C)]
struct EnumAdapters2 {
    num: u32,
    adapters: *mut AdapterInfo,
}

#[repr(C)]
struct QueryInfo {
    h: u32,
    kind: u32,
    data: *mut core::ffi::c_void,
    size: u32,
}

#[repr(C)]
#[derive(Default)]
struct SegmentSize {
    dedicated_video: u64,
    dedicated_system: u64,
    shared_system: u64,
}

#[repr(C)]
#[derive(Default)]
struct AdapterPerf {
    physical_index: u32,
    memory_frequency: u64,
    max_memory_frequency: u64,
    max_memory_frequency_oc: u64,
    memory_bandwidth: u64,
    pcie_bandwidth: u64,
    fan_rpm: u32,
    power: u32,
    /// десятые доли градуса
    temperature: u32,
    power_state_override: u8,
}

const KMTQAITYPE_GETSEGMENTSIZE: u32 = 3;
const KMTQAITYPE_ADAPTERPERFDATA: u32 = 62;

type FnEnum2 = unsafe extern "system" fn(*mut EnumAdapters2) -> i32;
type FnQuery = unsafe extern "system" fn(*const QueryInfo) -> i32;

struct Kmt {
    query: FnQuery,
    h: u32,
    luid: (u32, i32),
    vram_total: u64,
}

impl Kmt {
    /// Видеокарта с самой большой собственной памятью (дискретная, если есть).
    fn load() -> Option<Kmt> {
        unsafe {
            let lib = LoadLibraryW(w("gdi32.dll").as_ptr());
            if lib.is_null() {
                return None;
            }
            let f = |n: &str| GetProcAddress(lib, format!("{n}\0").as_ptr());
            let en: FnEnum2 = std::mem::transmute(f("D3DKMTEnumAdapters2")?);
            let query: FnQuery = std::mem::transmute(f("D3DKMTQueryAdapterInfo")?);
            let mut e = EnumAdapters2 { num: 0, adapters: std::ptr::null_mut() };
            if en(&mut e) != 0 || e.num == 0 {
                return None;
            }
            let mut list = vec![AdapterInfo { h: 0, luid: Luid { low: 0, high: 0 }, sources: 0, precise: 0 }; e.num as usize];
            e.adapters = list.as_mut_ptr();
            if en(&mut e) != 0 {
                return None;
            }
            let mut best: Option<Kmt> = None;
            for a in list.iter().take(e.num as usize) {
                let mut seg = SegmentSize::default();
                let q = QueryInfo { h: a.h, kind: KMTQAITYPE_GETSEGMENTSIZE, data: &mut seg as *mut _ as *mut _,
                                    size: std::mem::size_of::<SegmentSize>() as u32 };
                let total = if query(&q) == 0 { seg.dedicated_video } else { 0 };
                if best.as_ref().map_or(true, |b| total > b.vram_total) {
                    best = Some(Kmt { query, h: a.h, luid: (a.luid.low, a.luid.high), vram_total: total });
                }
            }
            best
        }
    }

    fn temperature(&self) -> Option<u32> {
        let mut p = AdapterPerf::default();
        let q = QueryInfo { h: self.h, kind: KMTQAITYPE_ADAPTERPERFDATA, data: &mut p as *mut _ as *mut _,
                            size: std::mem::size_of::<AdapterPerf>() as u32 };
        let ok = unsafe { (self.query)(&q) } == 0;
        // 0 — драйвер температуру не сообщает; больше 150 °C — мусор
        (ok && p.temperature > 0 && p.temperature < 1500).then(|| (p.temperature + 5) / 10)
    }
}

// ---------------------------------------------------------------- счётчики Windows (PDH)

#[repr(C)]
struct PdhItem {
    name: *const u16,
    status: u32,
    value: f64, // PDH_FMT_DOUBLE (объединение выровнено по 8 байт)
}

type FnOpen = unsafe extern "system" fn(*const u16, usize, *mut isize) -> u32;
type FnAdd = unsafe extern "system" fn(isize, *const u16, usize, *mut isize) -> u32;
type FnCollect = unsafe extern "system" fn(isize) -> u32;
type FnArray = unsafe extern "system" fn(isize, u32, *mut u32, *mut u32, *mut PdhItem) -> u32;

const PDH_FMT_DOUBLE: u32 = 0x200;
const PDH_FMT_NOCAP100: u32 = 0x8000;
const PDH_MORE_DATA: u32 = 0x800007D2;

struct Pdh {
    collect_fn: FnCollect,
    array: FnArray,
    q: isize,
    engine: isize,
    memory: isize,
}

impl Pdh {
    fn open() -> Option<Pdh> {
        unsafe {
            let lib = LoadLibraryW(w("pdh.dll").as_ptr());
            if lib.is_null() {
                return None;
            }
            let f = |n: &str| GetProcAddress(lib, format!("{n}\0").as_ptr());
            let open: FnOpen = std::mem::transmute(f("PdhOpenQueryW")?);
            let add: FnAdd = std::mem::transmute(f("PdhAddEnglishCounterW")?);
            let collect_fn: FnCollect = std::mem::transmute(f("PdhCollectQueryData")?);
            let array: FnArray = std::mem::transmute(f("PdhGetFormattedCounterArrayW")?);
            let mut q = 0isize;
            if open(std::ptr::null(), 0, &mut q) != 0 {
                return None;
            }
            let (mut engine, mut memory) = (0isize, 0isize);
            add(q, w("\\GPU Engine(*engtype_3D)\\Utilization Percentage").as_ptr(), 0, &mut engine);
            add(q, w("\\GPU Adapter Memory(*)\\Dedicated Usage").as_ptr(), 0, &mut memory);
            collect_fn(q);
            Some(Pdh { collect_fn, array, q, engine, memory })
        }
    }

    fn collect(&mut self) {
        unsafe { (self.collect_fn)(self.q) };
    }

    /// Значения счётчика по экземплярам: (имя, значение).
    fn values(&self, c: isize) -> Vec<(String, f64)> {
        if c == 0 {
            return Vec::new();
        }
        unsafe {
            let (mut size, mut count) = (0u32, 0u32);
            let fmt = PDH_FMT_DOUBLE | PDH_FMT_NOCAP100;
            if (self.array)(c, fmt, &mut size, &mut count, std::ptr::null_mut()) != PDH_MORE_DATA || size == 0 {
                return Vec::new();
            }
            // буфер с запасом: элементы + строки имён
            let mut buf = vec![0u64; (size as usize + 7) / 8 + 1];
            if (self.array)(c, fmt, &mut size, &mut count, buf.as_mut_ptr() as *mut PdhItem) != 0 {
                return Vec::new();
            }
            let items = std::slice::from_raw_parts(buf.as_ptr() as *const PdhItem, count as usize);
            items.iter().filter(|i| i.status <= 1 && !i.name.is_null()).map(|i| {
                let mut n = 0;
                while *i.name.add(n) != 0 {
                    n += 1;
                }
                (String::from_utf16_lossy(std::slice::from_raw_parts(i.name, n)).to_ascii_lowercase(), i.value)
            }).collect()
        }
    }

    /// Имя экземпляра относится к видеокарте с этим LUID (или к любой, если LUID неизвестен).
    fn is_luid(name: &str, luid: Option<(u32, i32)>) -> bool {
        match luid {
            Some((lo, hi)) => name.contains(&format!("luid_0x{:08x}_0x{:08x}", hi as u32, lo)),
            None => true,
        }
    }

    /// Загрузка 3D-движка, % (сумма по всем процессам).
    fn gpu_load(&self, luid: Option<(u32, i32)>) -> Option<u32> {
        let v = self.values(self.engine);
        if v.is_empty() {
            return None;
        }
        let sum: f64 = v.iter().filter(|(n, _)| Self::is_luid(n, luid)).map(|(_, x)| *x).sum();
        Some(sum.round().clamp(0.0, 100.0) as u32)
    }

    /// Занятая видеопамять, байты.
    fn vram_used(&self, luid: Option<(u32, i32)>) -> Option<u64> {
        let v = self.values(self.memory);
        v.iter().filter(|(n, _)| Self::is_luid(n, luid)).map(|(_, x)| *x as u64).max()
    }
}

// ---------------------------------------------------------------- температура процессора

/// Последняя температура процессора от HWiNFO / LibreHardwareMonitor.
static CPU_TEMP: std::sync::Mutex<Option<f64>> = std::sync::Mutex::new(None);
static SENSORS_WANTED: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);

/// Опрос запускается в фоне, пока показатели процессора нужны (и сам засыпает, когда нет).
fn sensors_wanted() {
    let mut w = SENSORS_WANTED.lock().unwrap();
    let start = w.is_none();
    *w = Some(Instant::now());
    drop(w);
    if start {
        std::thread::spawn(|| loop {
            let t = hwinfo_cpu_temp().or_else(lhm_cpu_temp);
            *CPU_TEMP.lock().unwrap() = t;
            std::thread::sleep(std::time::Duration::from_secs(2));
            let mut w = SENSORS_WANTED.lock().unwrap();
            if w.map_or(true, |t| t.elapsed().as_secs() > 10) {
                *w = None;
                *CPU_TEMP.lock().unwrap() = None;
                return;
            }
        });
    }
}

/// Имена датчиков температуры процессора — от лучшего к худшему.
const CPU_NAMES: [&str; 8] = ["CPU Package", "CPU (Tctl/Tdie)", "Core (Tctl/Tdie)", "CPU Die (average)", "Core (Tdie)",
                              "Core Max", "CPU Core", "CPU"];

/// HWiNFO: общая память «Global\HWiNFO_SENS_SM2» (в HWiNFO включается «Shared Memory Support»).
fn hwinfo_cpu_temp() -> Option<f64> {
    use windows_sys::Win32::System::Memory::{MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS};
    use windows_sys::Win32::Foundation::CloseHandle;
    unsafe {
        let h = OpenFileMappingW(FILE_MAP_READ, 0, w("Global\\HWiNFO_SENS_SM2").as_ptr());
        if h.is_null() {
            return None;
        }
        let view = MapViewOfFile(h, FILE_MAP_READ, 0, 0, 0);
        let base = view.Value as *const u8;
        let res = (|| {
            if base.is_null() {
                return None;
            }
            let rd = |off: usize| std::ptr::read_unaligned(base.add(off) as *const u32) as usize;
            // подпись «HWiS» — данные живые; «DEAD» — HWiNFO закрыт
            if std::slice::from_raw_parts(base, 4) != b"HWiS" {
                return None;
            }
            // заголовок (упакован): подпись, версия, ревизия, время (8), смещение датчиков, размер, число,
            // смещение показаний, размер показания, число показаний
            let (off, size, count) = (rd(32), rd(36), rd(40));
            if size < 316 || count == 0 || count > 10000 {
                return None;
            }
            let mut found: Vec<(usize, f64)> = Vec::new();
            for i in 0..count {
                let r = base.add(off + i * size);
                if std::ptr::read_unaligned(r as *const u32) != 1 {
                    continue; // не температура
                }
                let label = std::ffi::CStr::from_ptr(r.add(12) as *const i8).to_string_lossy().to_string();
                let value = std::ptr::read_unaligned(r.add(12 + 128 + 128 + 16) as *const f64);
                if let Some(p) = CPU_NAMES.iter().position(|n| label.eq_ignore_ascii_case(n)) {
                    found.push((p, value));
                }
            }
            found.into_iter().filter(|(_, v)| *v > 0.0 && *v < 130.0).min_by_key(|(p, _)| *p).map(|(_, v)| v)
        })();
        if !base.is_null() {
            UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: view.Value });
        }
        CloseHandle(h);
        res
    }
}

/// LibreHardwareMonitor: его веб-сервер (Options → Remote Web Server → Run, порт 8085).
fn lhm_cpu_temp() -> Option<f64> {
    use std::io::{Read, Write};
    use std::time::Duration;
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], 8085));
    let mut s = std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(150)).ok()?;
    s.set_read_timeout(Some(Duration::from_millis(800))).ok()?;
    s.write_all(b"GET /data.json HTTP/1.0\r\nHost: localhost\r\n\r\n").ok()?;
    let mut body = Vec::new();
    let _ = s.take(4 << 20).read_to_end(&mut body);
    let text = String::from_utf8_lossy(&body);
    let json = &text[text.find("\r\n\r\n")? + 4..];
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    // ищем узел процессора, а в нём — датчик температуры с лучшим именем
    fn walk(v: &serde_json::Value, in_cpu: bool, out: &mut Vec<(usize, f64)>) {
        let text = v["Text"].as_str().unwrap_or("");
        let img = v["ImageURL"].as_str().unwrap_or("");
        let cpu = in_cpu || img.contains("cpu");
        if cpu {
            if let (Some(p), Some(val)) = (CPU_NAMES.iter().position(|n| text.eq_ignore_ascii_case(n)), v["Value"].as_str()) {
                if val.contains('°') {
                    let num: String = val.chars().take_while(|c| c.is_ascii_digit() || *c == '.' || *c == ',').collect();
                    if let Ok(x) = num.replace(',', ".").parse::<f64>() {
                        out.push((p, x));
                    }
                }
            }
        }
        if let Some(kids) = v["Children"].as_array() {
            for k in kids {
                walk(k, cpu, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(&v, false, &mut out);
    out.into_iter().filter(|(_, x)| *x > 0.0 && *x < 130.0).min_by_key(|(p, _)| *p).map(|(_, x)| x)
}

unsafe impl Send for Nvml {}
unsafe impl Send for Kmt {}
unsafe impl Send for Pdh {}
