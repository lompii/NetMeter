//! Датчики для оверлея: загрузка и температура видеокарты NVIDIA (через nvml.dll из драйвера —
//! та же библиотека, что у nvidia-smi; в игру ничего не встраивается) и загрузка процессора.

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

struct Nvml {
    dev: *mut core::ffi::c_void,
    util: FnUtil,
    temp: FnTemp,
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
            Some(Nvml { dev, util, temp })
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
}

#[derive(Default)]
pub struct Hw {
    nvml: Option<Nvml>,
    tried: bool,
    cpu_prev: Option<(u64, u64)>,
    last: Option<Instant>,
    /// загрузка видеокарты, % и температура, °C
    pub gpu: Option<(u32, Option<u32>)>,
    /// загрузка процессора, %
    pub cpu: Option<f64>,
}

fn ft(f: &FILETIME) -> u64 {
    ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64
}

impl Hw {
    /// Обновить показания не чаще раза в секунду.
    pub fn update(&mut self, want_gpu: bool, want_cpu: bool) {
        if self.last.map_or(false, |t| t.elapsed().as_millis() < 950) {
            return;
        }
        self.last = Some(Instant::now());
        if want_gpu {
            if !self.tried {
                self.tried = true;
                self.nvml = Nvml::load();
            }
            self.gpu = self.nvml.as_ref().and_then(|n| n.read());
        }
        if want_cpu {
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

    /// Видеокарта NVIDIA найдена?
    pub fn has_gpu(&self) -> bool {
        self.gpu.is_some()
    }
}

unsafe impl Send for Nvml {}
