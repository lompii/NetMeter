//! Звук для буфера: системный звук (WASAPI loopback) и микрофон, смешанные в один поток
//! 48 кГц, стерео, float. Поток идёт ровно по часам: когда звука нет (Windows не отдаёт пакеты
//! в тишине), дописываем тишину — иначе звук разъедется с картинкой.
//! Если устройство сменилось (подключили наушники), захват сам переоткрывается.

use std::collections::VecDeque;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;

pub const RATE: u32 = 48_000;

/// Уровни громкости для индикаторов (пик × 1000), обновляются потоком захвата.
pub static LEVEL_SYS: AtomicU32 = AtomicU32::new(0);
pub static LEVEL_MIC: AtomicU32 = AtomicU32::new(0);

struct Cap {
    _client: IAudioClient,
    cap: IAudioCaptureClient,
}

unsafe fn open(loopback: bool) -> windows::core::Result<Cap> {
    let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let dev = en.GetDefaultAudioEndpoint(if loopback { eRender } else { eCapture }, eConsole)?;
    let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
    // просим сразу нужный формат — Windows сама переведёт частоту и число каналов
    let fmt = WAVEFORMATEX {
        wFormatTag: 3, // WAVE_FORMAT_IEEE_FLOAT
        nChannels: 2,
        nSamplesPerSec: RATE,
        nAvgBytesPerSec: RATE * 8,
        nBlockAlign: 8,
        wBitsPerSample: 32,
        cbSize: 0,
    };
    let mut flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
    if loopback {
        flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
    }
    client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 2_000_000, 0, &fmt, None)?;
    let cap: IAudioCaptureClient = client.GetService()?;
    client.Start()?;
    Ok(Cap { _client: client, cap })
}

impl Cap {
    /// Забрать всё накопленное. Err — устройство пропало, надо переоткрыть.
    unsafe fn read(&self, out: &mut VecDeque<f32>) -> windows::core::Result<()> {
        loop {
            let n = self.cap.GetNextPacketSize()?;
            if n == 0 {
                return Ok(());
            }
            let mut data: *mut u8 = std::ptr::null_mut();
            let mut frames = 0u32;
            let mut flags = 0u32;
            self.cap.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
            let len = frames as usize * 2;
            if flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data.is_null() {
                out.extend(std::iter::repeat(0.0).take(len));
            } else {
                out.extend(std::slice::from_raw_parts(data as *const f32, len).iter().copied());
            }
            self.cap.ReleaseBuffer(frames)?;
        }
    }
}

/// Источник с автоматическим переоткрытием.
struct Src {
    loopback: bool,
    cap: Option<Cap>,
    retry: Instant,
    buf: VecDeque<f32>,
}

impl Src {
    fn new(loopback: bool) -> Src {
        Src { loopback, cap: None, retry: Instant::now(), buf: VecDeque::new() }
    }

    fn poll(&mut self) {
        if self.cap.is_none() && Instant::now() >= self.retry {
            self.cap = unsafe { open(self.loopback) }.ok();
            self.buf.clear();
            self.retry = Instant::now() + Duration::from_secs(2);
        }
        if let Some(c) = &self.cap {
            if unsafe { c.read(&mut self.buf) }.is_err() {
                self.cap = None; // устройство сменилось — откроем заново через 2 секунды
            }
        }
    }

    /// Взять ровно n сэмплов (недостающее — тишина). Если накопилось слишком много
    /// (часы устройства спешат), лишнее выбрасываем, чтобы не копить задержку.
    fn take(&mut self, n: usize, out: &mut [f32], gain: f32) -> f32 {
        if self.buf.len() > n + RATE as usize / 5 * 2 {
            let drop = self.buf.len() - n;
            self.buf.drain(..drop);
        }
        let mut peak = 0f32;
        for o in out.iter_mut().take(n) {
            let v = self.buf.pop_front().unwrap_or(0.0) * gain;
            peak = peak.max(v.abs());
            *o += v;
        }
        peak
    }
}

/// Запустить поток звука: пишет смешанный звук в `pipe`, пока `run` = true.
pub fn spawn(mut pipe: std::process::ChildStdin, sys: bool, mic: bool, run: Arc<AtomicBool>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let mut s = sys.then(|| Src::new(true));
        let mut m = mic.then(|| Src::new(false));
        let start = Instant::now();
        let mut written: u64 = 0; // кадров (по 2 сэмпла)
        let mut mix = Vec::<f32>::new();
        let mut bytes = Vec::<u8>::new();
        while run.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(10));
            if let Some(s) = s.as_mut() {
                s.poll();
            }
            if let Some(m) = m.as_mut() {
                m.poll();
            }
            let due = (start.elapsed().as_secs_f64() * RATE as f64) as u64;
            if due <= written {
                continue;
            }
            let frames = (due - written) as usize;
            let n = frames * 2;
            mix.clear();
            mix.resize(n, 0.0);
            let ps = s.as_mut().map_or(0.0, |s| s.take(n, &mut mix, 1.0));
            let pm = m.as_mut().map_or(0.0, |m| m.take(n, &mut mix, 1.0));
            LEVEL_SYS.store((ps.min(1.0) * 1000.0) as u32, Ordering::Relaxed);
            LEVEL_MIC.store((pm.min(1.0) * 1000.0) as u32, Ordering::Relaxed);
            bytes.clear();
            for v in &mix {
                bytes.extend_from_slice(&v.clamp(-1.0, 1.0).to_le_bytes());
            }
            if pipe.write_all(&bytes).is_err() {
                break; // ffmpeg закрылся
            }
            written = due;
        }
        LEVEL_SYS.store(0, Ordering::Relaxed);
        LEVEL_MIC.store(0, Ordering::Relaxed);
        CoUninitialize();
    })
}
