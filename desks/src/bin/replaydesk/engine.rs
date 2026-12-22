//! Буфер повтора: ffmpeg непрерывно пишет экран (и звук из audio.rs) кусками по 2 секунды,
//! старые куски удаляются. «Сохранить» склеивает последние куски в MP4 без перекодирования.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use std::os::windows::process::CommandExt;

use desk::common::{cfg_b, cfg_n, cfg_s};

const NO_WINDOW: u32 = 0x0800_0000;
pub const SEG: f64 = 2.0;
pub const LENGTHS: [[u32; 3]; 2] = [[10, 20, 30], [60, 90, 120]];
pub const LENGTH_KEYS: [&str; 2] = ["short_secs", "long_secs"];

pub fn lengths() -> [u32; 2] {
    std::array::from_fn(|i| {
        let n = cfg_n(LENGTH_KEYS[i], 0.) as u32;
        if LENGTHS[i].contains(&n) { n } else { [30, 60][i] }
    })
}

#[derive(Clone, Default)]
pub struct Status {
    pub running: bool,
    pub since: Option<Instant>,
    pub encoder: String,
    pub error: String,
    pub saving: bool,
    pub saved_secs: u32,
    pub last_clip: Option<PathBuf>,
    pub available: Vec<&'static str>,
    pub probing: bool,
}

pub static STATUS: Mutex<Status> = Mutex::new(Status {
    running: false, since: None, encoder: String::new(), error: String::new(), saving: false, saved_secs: 0, last_clip: None,
    available: Vec::new(), probing: false,
});

struct Rec {
    child: Child,
    run: Arc<AtomicBool>,
    audio: Option<std::thread::JoinHandle<()>>,
}

static REC: Mutex<Option<Rec>> = Mutex::new(None);

/// Обычная запись видео (не повтор): с какого куска буфера началась и когда.
/// Пока идёт запись и склейка, сторож не удаляет куски с номером ≥ этого.
static VIDEO: Mutex<Option<(u64, Instant)>> = Mutex::new(None);
static PROTECT: Mutex<Option<u64>> = Mutex::new(None);
pub static EXPORTING: AtomicBool = AtomicBool::new(false);

/// Идёт ли запись видео и сколько секунд.
pub fn recording() -> Option<f64> {
    VIDEO.lock().unwrap().map(|(_, t)| t.elapsed().as_secs_f64())
}

fn chunk_no(p: &Path) -> u64 {
    p.file_stem().and_then(|n| n.to_str()).and_then(|n| n.strip_prefix("chunk-")).and_then(|n| n.parse().ok()).unwrap_or(0)
}

/// Начать запись видео: буфер уже пишет экран кусками — просто перестаём удалять куски с этого места.
pub fn record_start() {
    if EXPORTING.load(Ordering::Acquire) || VIDEO.lock().unwrap().is_some() {
        return;
    }
    if !status().running {
        start();
        if !status().running {
            return;
        }
    }
    let from = chunks().last().map(|p| chunk_no(p)).unwrap_or(0);
    *PROTECT.lock().unwrap() = Some(from);
    *VIDEO.lock().unwrap() = Some((from, Instant::now()));
    crate::wake(crate::EV_REC_START);
}

/// Остановить запись и склеить её в MP4 (в фоне).
pub fn record_stop() {
    let Some((from, _)) = VIDEO.lock().unwrap().take() else { return };
    EXPORTING.store(true, Ordering::Relaxed);
    std::thread::spawn(move || {
        // ждём, пока допишется текущий кусок (новый кусок начинается каждые 2 с)
        let cur = chunks().last().map(|p| chunk_no(p)).unwrap_or(0);
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(2600) && status().running {
            if chunks().last().map_or(true, |p| chunk_no(p) > cur) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let res = export_video(from, if status().running { cur } else { u64::MAX });
        *PROTECT.lock().unwrap() = None;
        EXPORTING.store(false, Ordering::Relaxed);
        let mut s = STATUS.lock().unwrap();
        match res {
            Ok(p) => {
                s.last_clip = Some(p);
                drop(s);
                crate::wake(crate::EV_VIDEO_SAVED);
            }
            Err(e) => {
                s.error = e;
                drop(s);
                crate::wake(crate::EV_ERROR);
            }
        }
    });
}

fn export_video(from: u64, to: u64) -> Result<PathBuf, String> {
    let ff = find_ffmpeg().ok_or("нет FFmpeg")?;
    let mut parts: Vec<PathBuf> = chunks().into_iter().filter(|p| (from..=to).contains(&chunk_no(p))).collect();
    // буфер уже остановлен: последний кусок мог оборваться на полуслове — без него надёжнее
    if to == u64::MAX && parts.len() > 1 {
        parts.pop();
    }
    if parts.is_empty() {
        return Err("Запись слишком короткая.".into());
    }
    let list = base_dir().join("video-concat.txt");
    let txt: String = parts.iter().map(|p| format!("file '{}'\n", p.display().to_string().replace('\'', "'\\''"))).collect();
    std::fs::write(&list, txt).map_err(|e| e.to_string())?;
    let out = clips_dir().join(format!("Video-{}.mp4", stamp()));
    let part = out.with_extension("partial.mp4");
    let ok = ffmpeg_cmd(&ff)
        .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "concat", "-safe", "0", "-i"])
        .arg(&list)
        .args(["-c", "copy", "-movflags", "+faststart", "-f", "mp4"])
        .arg(&part)
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().map_or(false, |s| s.success());
    let _ = std::fs::remove_file(&list);
    if !ok {
        let _ = std::fs::remove_file(&part);
        return Err("Не удалось сохранить видео.".into());
    }
    std::fs::rename(&part, &out).map_err(|e| e.to_string())?;
    Ok(out)
}

pub fn status() -> Status {
    STATUS.lock().unwrap().clone()
}

fn set_err(e: impl Into<String>) {
    STATUS.lock().unwrap().error = e.into();
}

// ------------------------------------------------------------------ пути

pub fn base_dir() -> PathBuf {
    PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into())).join("ReplayDesk")
}

pub fn buffer_dir() -> PathBuf {
    let p = base_dir().join("buffer");
    let _ = std::fs::create_dir_all(&p);
    p
}

pub fn clips_dir() -> PathBuf {
    let s = cfg_s("folder");
    let p = if s.is_empty() {
        videos_dir().join("Replay Desk")
    } else {
        PathBuf::from(s)
    };
    let _ = std::fs::create_dir_all(&p);
    p
}

fn videos_dir() -> PathBuf {
    use windows_sys::Win32::UI::Shell::{FOLDERID_Videos, SHGetKnownFolderPath};
    unsafe {
        let mut p: windows_sys::core::PWSTR = std::ptr::null_mut();
        if SHGetKnownFolderPath(&FOLDERID_Videos, 0, std::ptr::null_mut(), &mut p) == 0 && !p.is_null() {
            let mut n = 0;
            while *p.add(n) != 0 {
                n += 1;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
            windows_sys::Win32::System::Com::CoTaskMemFree(p as _);
            return PathBuf::from(s);
        }
    }
    PathBuf::from(std::env::var("USERPROFILE").unwrap_or_default()).join("Videos")
}

/// Где взять ffmpeg: рядом с программой, в старой папке Replay Desk, в скачанной, на рабочем столе, в PATH.
pub fn find_ffmpeg() -> Option<PathBuf> {
    let mut c = vec![
        desk::common::app_dir().join("tools").join("ffmpeg.exe"),
        desk::common::app_dir().join("ffmpeg.exe"),
        base_dir().join("App").join("tools").join("ffmpeg.exe"),
        base_dir().join("ffmpeg").join("ffmpeg.exe"),
    ];
    if let Some(d) = desk::util::desktop_dir() {
        c.push(d.join("ffmpeg.exe"));
    }
    if let Ok(path) = std::env::var("PATH") {
        for d in path.split(';') {
            c.push(PathBuf::from(d).join("ffmpeg.exe"));
        }
    }
    c.into_iter().find(|p| p.is_file())
}

fn ffmpeg_cmd(ff: &Path) -> Command {
    let mut c = Command::new(ff);
    // пониже обычного: игре процессор достаётся первой
    c.creation_flags(NO_WINDOW | 0x0000_4000 /* BELOW_NORMAL_PRIORITY_CLASS */);
    c
}

/// FFmpeg живёт ровно столько, сколько Replay Desk: если программу закроют, обновят или она вылетит,
/// Windows сама завершит FFmpeg (раньше он мог остаться и дальше писать экран, отнимая FPS).
fn tie_to_us(child: &std::process::Child) {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::JobObjects::*;
    static JOB: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    unsafe {
        let job = *JOB.get_or_init(|| {
            let j = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if !j.is_null() {
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                SetInformationJobObject(j, JobObjectExtendedLimitInformation, &info as *const _ as *const _,
                                        std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32);
            }
            j as usize
        });
        if job != 0 {
            AssignProcessToJobObject(job as _, child.as_raw_handle() as _);
        }
    }
}

/// Завершить FFmpeg, оставшийся от прошлого запуска (старые версии не привязывали его к программе).
pub fn kill_leftovers() {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::*;
    let ours = [desk::common::app_dir().join("tools"), base_dir()];
    for (pid, _, name) in desk::util::processes() {
        if name != "ffmpeg.exe" {
            continue;
        }
        let Some(p) = desk::util::process_path(pid) else { continue };
        if ours.iter().any(|d| p.starts_with(d)) {
            unsafe {
                let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
                if !h.is_null() {
                    TerminateProcess(h, 0);
                    CloseHandle(h);
                }
            }
        }
    }
}

// ------------------------------------------------------------------ видеокарта

pub const AUTO: &str = "auto";
// Порядок важен для ноутбуков, где экран подключён к Intel, а NVENC доступен отдельно.
const ENCODERS: [&str; 4] = ["h264_nvenc", "h264_amf", "h264_qsv", "libx264"];
static START: Mutex<()> = Mutex::new(());

pub fn encoder_label(e: &str) -> &'static str {
    match e {
        "h264_nvenc" => "NVIDIA NVENC",
        "h264_amf" => "AMD AMF",
        "h264_qsv" => "Intel Quick Sync",
        "libx264" => "Процессор (x264)",
        _ => "Авто",
    }
}

pub fn preference() -> &'static str {
    let requested = cfg_s("video_encoder");
    ENCODERS.into_iter().find(|&e| e == requested).unwrap_or(AUTO)
}

pub fn select_encoder(available: &[&'static str], wanted: &str) -> Option<&'static str> {
    ENCODERS.into_iter().find(|&e| available.contains(&e) && (wanted == AUTO || wanted == e))
}

fn codec_args(enc: &str, q: u32) -> Vec<String> {
    let mut a = Vec::new();
    let qs = q.to_string();
    match enc {
        "h264_nvenc" => a.extend(["-c:v", "h264_nvenc", "-preset", "p1", "-tune", "ll", "-rc", "vbr", "-cq", &qs, "-b:v", "0"].map(String::from)),
        "h264_amf" => a.extend(["-c:v", "h264_amf", "-quality", "speed", "-rc", "cqp", "-qp_i", &qs, "-qp_p", &qs].map(String::from)),
        "h264_qsv" => a.extend(["-c:v", "h264_qsv", "-preset", "veryfast", "-global_quality", &qs].map(String::from)),
        _ => a.extend(["-c:v", "libx264", "-preset", "ultrafast", "-tune", "zerolatency", "-crf", &qs].map(String::from)),
    }
    a
}

// Только тестовый цвет. Используем те же параметры H.264, что и для буфера.
fn works(ff: &Path, enc: &str, size: &str, fps: i32, quality: u32) -> bool {
    let src = format!("color=size={size}:rate={fps}");
    let Ok(mut child) = ffmpeg_cmd(ff)
        .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", &src, "-frames:v", "5"])
        .args(codec_args(enc, quality)).args(["-bf","0","-f","null","-"])
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else { return false };
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(code)) => return code.success(),
            Ok(None) if start.elapsed() < Duration::from_secs(8) => std::thread::sleep(Duration::from_millis(25)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

fn probe(ff: &Path) -> Vec<&'static str> {
    STATUS.lock().unwrap().probing = true;
    crate::wake(crate::EV_REDRAW);
    let (w, h, fps, quality) = video_settings();
    let size = if w > 0 { format!("{w}x{h}") } else { "1920x1080".to_owned() };
    let available: Vec<_> = ENCODERS.into_iter().filter(|&e| works(ff, e, &size, fps, quality)).collect();
    let mut s = STATUS.lock().unwrap();
    s.available = available.clone();
    s.probing = false;
    drop(s);
    crate::wake(crate::EV_REDRAW);
    available
}

pub fn refresh(ff: PathBuf) {
    std::thread::spawn(move || {
        let _guard = START.lock().unwrap();
        if !status().running { probe(&ff); }
    });
}

fn video_settings() -> (i32, i32, i32, u32) {
    let fps = if cfg_n("fps", 30.0) >= 60.0 { 60 } else { 30 };
    let (w, h) = match cfg_n("res", 1.0) as i32 {
        0 => (1280, 720),
        2 => (0, 0),
        _ => (1920, 1080),
    };
    let q = [30, 25, 20][(cfg_n("quality", 1.0) as usize).min(2)];
    (w, h, fps, q)
}

// ------------------------------------------------------------------ запись

pub fn start() {
    let _guard = START.lock().unwrap();
    if recording().is_some() || status().saving { return; }
    stop();
    // идёт склейка записи (в том числе только что остановленной) — подождать, иначе удалим её куски
    let t = Instant::now();
    while EXPORTING.load(Ordering::Relaxed) || status().saving {
        if t.elapsed() >= Duration::from_secs(300) {
            set_err("Дождись завершения сохранения перед перезапуском буфера.");
            return;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let Some(ff) = find_ffmpeg() else {
        set_err("Нет FFmpeg — скачай его на вкладке «Настройки».");
        return;
    };
    let available = probe(&ff);
    let wanted = preference();
    let Some(enc) = select_encoder(&available, wanted) else {
        let message = if wanted == AUTO {
            "FFmpeg не нашёл доступный кодировщик H.264.".to_owned()
        } else {
            format!("{} недоступен. Выбери другой кодировщик на вкладке «Запись».", encoder_label(wanted))
        };
        set_err(message);
        crate::wake(crate::EV_ERROR);
        return;
    };
    // чистый буфер
    let dir = buffer_dir();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            let _ = std::fs::remove_file(e.path());
        }
    }
    let (w, h, fps, q) = video_settings();
    let sys = cfg_b("sys_audio", true);
    let mic = cfg_b("mic", false);
    let audio = sys || mic;

    let mut a: Vec<String> = vec!["-hide_banner".into(), "-loglevel".into(), "warning".into(), "-nostats".into()];
    match source_args(fps, queue_ok(&ff)) {
        Ok(v) => a.extend(v),
        Err(e) => {
            set_err(e);
            return;
        }
    }
    if audio {
        if queue_ok(&ff) {
            a.extend(["-thread_queue_size", "2048"].map(String::from));
        }
        a.extend(["-f", "f32le", "-ar", "48000", "-ac", "2", "-i", "pipe:0"].map(String::from));
    }
    let mut vf = String::new();
    if w > 0 {
        vf.push_str(&format!("scale={w}:{h}:force_original_aspect_ratio=decrease:flags=bicubic,"));
    }
    vf.push_str("scale=trunc(iw/2)*2:trunc(ih/2)*2,format=yuv420p");
    a.extend(["-map".into(), "0:v:0".into(), "-vf".into(), vf]);
    let g = (fps as f64 * SEG) as i32;
    a.extend(codec_args(enc, q));
    // ключевой кадр ровно раз в кусок — тогда клип режется точно и без перекодирования
    a.extend(["-g".into(), g.to_string(), "-bf".into(), "0".into(), "-force_key_frames".into(), format!("expr:gte(t,n_forced*{SEG})")]);
    if audio {
        a.extend(["-map", "1:a:0", "-c:a", "aac", "-b:a", "160k", "-af", "aresample=async=1000:first_pts=0"].map(String::from));
    } else {
        a.push("-an".into());
    }
    a.extend(["-f", "segment", "-segment_time", "2", "-segment_format", "matroska", "-reset_timestamps", "1"].map(String::from));
    a.push(dir.join("chunk-%08d.mkv").display().to_string());

    let log = std::fs::File::create(base_dir().join("ffmpeg.log")).ok();
    let mut cmd = ffmpeg_cmd(&ff);
    cmd.args(&a).stdin(if audio { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::null());
    cmd.stderr(log.map(Stdio::from).unwrap_or(Stdio::null()));
    let mut child = match cmd.spawn() {
        Ok(c) => {
            tie_to_us(&c);
            c
        }
        Err(e) => {
            set_err(format!("Не запустился FFmpeg: {e}"));
            return;
        }
    };
    let run = Arc::new(AtomicBool::new(true));
    let audio_h = child.stdin.take().map(|p| crate::audio::spawn(p, sys, mic, run.clone()));
    *REC.lock().unwrap() = Some(Rec { child, run: run.clone(), audio: audio_h });
    {
        let mut s = STATUS.lock().unwrap();
        s.encoder = enc.to_owned();
        s.running = true;
        s.since = Some(Instant::now());
        s.error.clear();
    }
    // сторож: удаляет старые куски и замечает, если ffmpeg упал
    let started = Instant::now();
    std::thread::spawn(move || {
        while run.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_secs(2));
            if !run.load(Ordering::Acquire) { break; }
            let keep = (lengths()[1] as f64 / SEG) as usize + 7;
            let mut ch = chunks();
            let protect = *PROTECT.lock().unwrap();
            if ch.len() > keep {
                for p in ch.drain(..ch.len() - keep) {
                    if protect.map_or(true, |f| chunk_no(&p) < f) {
                        let _ = std::fs::remove_file(p);
                    }
                }
            }
            crate::wake(crate::EV_REDRAW);
            let dead = REC.lock().unwrap().as_mut().map_or(false, |r| matches!(r.child.try_wait(), Ok(Some(_))));
            if dead && run.load(Ordering::Relaxed) {
                let log = std::fs::read_to_string(base_dir().join("ffmpeg.log")).unwrap_or_default();
                let _ = std::fs::write(base_dir().join("ffmpeg-error.log"), &log);
                // упал сразу после запуска — скорее всего, не подошёл способ захвата: пробуем другой
                if started.elapsed() < Duration::from_secs(8) && !ALT_CAPTURE.swap(true, Ordering::Relaxed) {
                    // записывать ещё нечего — запись просто начнём заново, без сохранения пустого файла
                    let recording = VIDEO.lock().unwrap().take().is_some();
                    *PROTECT.lock().unwrap() = None;
                    stop();
                    start();
                    if status().running {
                        if recording {
                            record_start();
                        }
                        break;
                    }
                } else {
                    stop();
                }
                ALT_CAPTURE.store(false, Ordering::Relaxed);
                set_err(format!("Запись остановилась: {}", ffmpeg_reason(&log)));
                crate::wake(crate::EV_ERROR);
                break;
            }
        }
    });
}

/// Понятная причина из журнала FFmpeg: первая строка с ошибкой, а не общее «Error opening input files».
fn ffmpeg_reason(log: &str) -> String {
    let lines: Vec<&str> = log.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let generic = |l: &str| l.starts_with("Error opening input file") || l.starts_with("Error opening output file")
        || l.starts_with("Conversion failed");
    let pick = lines.iter().find(|l| !generic(l) && (l.contains("rror") || l.contains("ailed") || l.contains("annot") || l.contains("nvalid")))
        .or_else(|| lines.iter().rev().find(|l| !generic(l)))
        .or(lines.last());
    let mut t = pick.map(|l| l.to_string()).unwrap_or_else(|| "FFmpeg закрылся без объяснений".into());
    if lines.iter().any(|l| l.contains("gdigrab")) && log.contains("nvalid argument") {
        t.push_str(" — захват GDI не сработал, выбери «DXGI» в «Записи»");
    }
    t.push_str(" (подробно: ffmpeg-error.log)");
    t
}

/// Что записывать: 0 — весь экран (все мониторы), 1 — один монитор, 2 — одно окно.
/// Окно через DXGI берётся вырезкой из его монитора — так пишутся и игры, которые
/// обычный захват показывает чёрными.
/// Можно ли задавать очередь входа (-thread_queue_size): в FFmpeg 9 это стало настройкой
/// только для выхода, и с ней FFmpeg 9 вообще не запускается («Invalid argument»).
fn queue_ok(ff: &Path) -> bool {
    static CACHE: Mutex<Option<(PathBuf, bool)>> = Mutex::new(None);
    if let Some((p, ok)) = CACHE.lock().unwrap().as_ref() {
        if p == ff {
            return *ok;
        }
    }
    let out = ffmpeg_cmd(ff).arg("-version").stdin(Stdio::null()).stderr(Stdio::null()).output();
    let first = out.ok().map(|o| String::from_utf8_lossy(&o.stdout).lines().next().unwrap_or("").to_string()).unwrap_or_default();
    // «ffmpeg version 7.1.1-…» / «ffmpeg version n8.0-…»; сборки из git («N-12345-…») — новые
    let ver = first.split_whitespace().nth(2).unwrap_or("");
    let major: Option<u32> = ver.trim_start_matches('n').split(|c: char| !c.is_ascii_digit()).next().and_then(|d| d.parse().ok());
    let ok = matches!(major, Some(m) if m < 9);
    *CACHE.lock().unwrap() = Some((ff.to_path_buf(), ok));
    ok
}

/// Запасной способ захвата: если выбранный (GDI или DXGI) не запустился, пробуем другой.
static ALT_CAPTURE: AtomicBool = AtomicBool::new(false);

fn source_args(fps: i32, queue: bool) -> Result<Vec<String>, String> {
    let dxgi = (cfg_n("capture", 1.0) as i32 == 1) != ALT_CAPTURE.load(Ordering::Relaxed);
    let mons = desk::common::monitors();
    let src = cfg_n("src", 0.0) as i32;
    let even = |v: i32| v & !1;
    let gdi = |extra: Vec<String>, input: String| {
        let mut v: Vec<String> = if queue { vec!["-thread_queue_size".into(), "512".into()] } else { Vec::new() };
        v.extend(["-f", "gdigrab", "-draw_mouse", "1"].map(String::from));
        v.extend(["-framerate".into(), fps.to_string()]);
        v.extend(extra);
        v.extend(["-i".into(), input]);
        v
    };
    let dda = |idx: usize, crop: Option<(i32, i32, i32, i32)>| {
        let mut f = format!("ddagrab=output_idx={idx}:framerate={fps}:draw_mouse=1");
        if let Some((x, y, w, h)) = crop {
            f.push_str(&format!(":offset_x={x}:offset_y={y}:video_size={w}x{h}"));
        }
        f.push_str(",hwdownload,format=bgra");
        vec!["-f".into(), "lavfi".into(), "-i".into(), f]
    };
    match src {
        1 => {
            let i = (cfg_n("src_mon", 0.0) as usize).min(mons.len().saturating_sub(1));
            let r = mons.get(i).ok_or("монитор не найден")?;
            Ok(if dxgi {
                dda(i, None)
            } else {
                gdi(vec!["-offset_x".into(), r.left.to_string(), "-offset_y".into(), r.top.to_string(),
                         "-video_size".into(), format!("{}x{}", even(r.right - r.left), even(r.bottom - r.top))], "desktop".into())
            })
        }
        2 => {
            let title = cfg_s("src_win");
            let h = desk::common::windows_list().into_iter().find(|(t, _)| *t == title).map(|(_, h)| h)
                .ok_or_else(|| format!("Окно «{title}» не найдено — открой его или выбери другое в «Записи»."))?;
            if dxgi {
                let r = desk::common::window_rect(h).ok_or("не удалось узнать размер окна")?;
                let (i, m) = mons.iter().enumerate()
                    .find(|(_, m)| r.left + 8 >= m.left && r.left < m.right && r.top + 8 >= m.top && r.top < m.bottom)
                    .ok_or("окно за пределами мониторов")?;
                let x = (r.left - m.left).max(0);
                let y = (r.top - m.top).max(0);
                let w = even((r.right.min(m.right) - m.left - x).max(16));
                let hh = even((r.bottom.min(m.bottom) - m.top - y).max(16));
                Ok(dda(i, Some((x, y, w, hh))))
            } else {
                Ok(gdi(vec![], format!("title={title}")))
            }
        }
        _ => Ok(if dxgi { dda(0, None) } else { gdi(vec![], "desktop".into()) }),
    }
}

pub fn stop() {
    let was_recording = VIDEO.lock().unwrap().is_some();
    let rec = REC.lock().unwrap().take();
    if let Some(mut r) = rec {
        r.run.store(false, Ordering::Relaxed);
        if let Some(h) = r.audio.take() {
            let _ = h.join(); // закрывает stdin ffmpeg
        }
        // ffmpeg дописывает текущий кусок (после конца звука); если не вышел за 1.5 с — принудительно
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(1500) {
            if matches!(r.child.try_wait(), Ok(Some(_))) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = r.child.kill();
        let _ = r.child.wait();
    }
    {
        let mut s = STATUS.lock().unwrap();
        s.encoder.clear();
        s.running = false;
        s.since = None;
    }
    // буфер остановили во время записи — сохраняем то, что успели записать
    if was_recording {
        record_stop();
    }
}

/// Куски по порядку. Последний ещё записывается.
fn chunks() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(buffer_dir()).map(|rd| {
        rd.flatten().map(|e| e.path())
            .filter(|p| p.file_name().and_then(|n| n.to_str()).map_or(false, |n| n.starts_with("chunk-") && n.ends_with(".mkv")))
            .collect()
    }).unwrap_or_default();
    v.sort();
    v
}

/// Сколько секунд накоплено в буфере.
pub fn buffered() -> f64 {
    (chunks().len().saturating_sub(1)) as f64 * SEG
}

/// Сохранить последние `secs` секунд в MP4 (в фоне). Результат — в STATUS.last_clip.
pub fn save(secs: u32) {
    {
        let mut s = STATUS.lock().unwrap();
        if s.saving || !s.running {
            return;
        }
        s.saving = true;
        s.error.clear();
    }
    std::thread::spawn(move || {
        let res = save_now(secs);
        let mut s = STATUS.lock().unwrap();
        s.saving = false;
        match res {
            Ok((p, actual)) => {
                s.saved_secs = actual;
                s.last_clip = Some(p);
                drop(s);
                crate::wake(crate::EV_SAVED);
            }
            Err(e) => {
                s.error = e;
                drop(s);
                crate::wake(crate::EV_ERROR);
            }
        }
    });
}

// Сохраняем последний момент перед нажатием. Даём FFmpeg завершить текущий
// сегмент и никогда не читаем файл, пока он ещё открыт на запись.
fn save_now(secs: u32) -> Result<(PathBuf, u32), String> {
    let ff = find_ffmpeg().ok_or("Нет FFmpeg")?;
    let mut ch = chunks();
    let limit = ch.last().map(|p| chunk_no(p)).ok_or("Буфер ещё пуст. Подожди пару секунд.")?;
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(2800) && status().running {
        if ch.last().is_some_and(|p| chunk_no(p) > limit) { break; }
        std::thread::sleep(Duration::from_millis(100));
        ch = chunks();
    }
    ch.pop();
    ch.retain(|p| chunk_no(p) <= limit);
    let take = tail(&ch, secs);
    let dest = clips_dir();
    let out = unique_clip(&dest, &stamp());
    export_clip(&ff, take, &base_dir(), &out)?;
    Ok((out, (take.len() as f64 * SEG) as u32))
}

fn tail(parts: &[PathBuf], secs: u32) -> &[PathBuf] {
    let need = (secs as f64 / SEG).ceil() as usize;
    &parts[parts.len().saturating_sub(need)..]
}

fn unique_clip(dir: &Path, time: &str) -> PathBuf {
    for n in 0.. {
        let suffix = if n == 0 { String::new() } else { format!("-{n}") };
        let p = dir.join(format!("Replay-{time}{suffix}.mp4"));
        if !p.exists() && !p.with_extension("partial.mp4").exists() { return p; }
    }
    unreachable!()
}

struct ExportDir(PathBuf);
impl Drop for ExportDir {
    fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
}

fn export_clip(ff: &Path, parts: &[PathBuf], root: &Path, out: &Path) -> Result<(), String> {
    if parts.is_empty() { return Err("Буфер ещё пуст. Подожди пару секунд.".into()); }
    let dir = root.join(format!("export-{}-{}", std::process::id(), stamp()));
    std::fs::create_dir(&dir).map_err(|e| e.to_string())?;
    let tmp = ExportDir(dir);
    let mut list = String::new();
    for (i, p) in parts.iter().enumerate() {
        let dst = tmp.0.join(format!("part-{i:03}.mkv"));
        // Ссылки сохраняют доступ к сегментам после очистки буфера. На FAT — копии.
        if std::fs::hard_link(p, &dst).is_err() {
            std::fs::copy(p, &dst).map_err(|e| format!("Не удалось прочитать фрагмент клипа. {e}"))?;
        }
        list.push_str(&format!("file 'part-{i:03}.mkv'\nduration {SEG}\n"));
    }
    std::fs::write(tmp.0.join("concat.txt"), list).map_err(|e| e.to_string())?;
    let part = out.with_extension("partial.mp4");
    let result = ffmpeg_cmd(ff).current_dir(&tmp.0)
        .args(["-hide_banner", "-loglevel", "error", "-n", "-f", "concat", "-safe", "1", "-i", "concat.txt",
               "-c", "copy", "-movflags", "+faststart", "-f", "mp4"])
        .arg(&part).stdin(Stdio::null()).stdout(Stdio::null()).output().map_err(|e| e.to_string())?;
    if !result.status.success() || part.metadata().map_or(true, |m| m.len() < 128) {
        let detail: String = String::from_utf8_lossy(&result.stderr).lines().next().unwrap_or("").chars().take(160).collect();
        let _ = std::fs::remove_file(&part);
        return Err(format!("Не удалось сохранить клип. {detail}"));
    }
    std::fs::rename(&part, out).map_err(|e| format!("Клип готов в {}. {e}", part.display()))
}

fn stamp() -> String {
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    unsafe {
        let mut t = std::mem::zeroed();
        GetLocalTime(&mut t);
        format!("{:04}-{:02}-{:02}-{:02}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
    }
}

/// Последние клипы в папке: (путь, размер, когда изменён).
pub fn recent(n: usize) -> Vec<(PathBuf, u64, SystemTime)> {
    let mut v: Vec<(PathBuf, u64, SystemTime)> = std::fs::read_dir(clips_dir()).map(|rd| {
        rd.flatten().filter_map(|e| {
            let p = e.path();
            let name = p.file_name()?.to_str()?.to_string();
            if !name.to_lowercase().ends_with(".mp4") || name.ends_with(".partial.mp4") {
                return None;
            }
            let m = e.metadata().ok()?;
            Some((p, m.len(), m.modified().ok()?))
        }).collect()
    }).unwrap_or_default();
    v.sort_by(|a, b| b.2.cmp(&a.2));
    v.truncate(n);
    v
}

// ------------------------------------------------------------------ скачать FFmpeg

#[derive(Clone, Default)]
pub struct Dl {
    pub running: bool,
    pub progress: f64,
    pub stage: String,
    pub error: String,
}

pub static DL: Mutex<Dl> = Mutex::new(Dl { running: false, progress: 0.0, stage: String::new(), error: String::new() });

const FFMPEG_ZIP: &str = "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip";

/// Скачать FFmpeg (сборка BtbN с GitHub) и распаковать в %LOCALAPPDATA%\ReplayDesk\ffmpeg.
pub fn download_ffmpeg() {
    {
        let mut d = DL.lock().unwrap();
        if d.running {
            return;
        }
        *d = Dl { running: true, stage: "Скачиваю FFmpeg…".into(), ..Default::default() };
    }
    std::thread::spawn(|| {
        let r = (|| -> Result<PathBuf, String> {
            let body = get_follow(FFMPEG_ZIP)?;
            DL.lock().unwrap().stage = "Распаковываю…".into();
            let dir = base_dir().join("ffmpeg");
            let tmp = base_dir().join("ffmpeg-dl");
            let _ = std::fs::remove_dir_all(&tmp);
            std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
            let zip = tmp.join("ffmpeg.zip");
            std::fs::write(&zip, body).map_err(|e| e.to_string())?;
            // tar.exe есть в Windows 10 и 11 и умеет zip
            let ok = Command::new("tar").creation_flags(NO_WINDOW).current_dir(&tmp).args(["-xf", "ffmpeg.zip"])
                .status().map_or(false, |s| s.success());
            if !ok {
                return Err("не удалось распаковать архив".into());
            }
            let bin = walk_find(&tmp, "ffmpeg.exe").ok_or("в архиве нет ffmpeg.exe")?;
            let _ = std::fs::create_dir_all(&dir);
            std::fs::copy(&bin, dir.join("ffmpeg.exe")).map_err(|e| e.to_string())?;
            if let Some(probe) = bin.parent().map(|p| p.join("ffprobe.exe")) {
                let _ = std::fs::copy(probe, dir.join("ffprobe.exe"));
            }
            let _ = std::fs::remove_dir_all(&tmp);
            Ok(dir.join("ffmpeg.exe"))
        })();
        let mut d = DL.lock().unwrap();
        d.running = false;
        match r {
            Ok(p) => {
                d.stage = "Готово".into();
                drop(d);
                refresh(p);
            }
            Err(e) => d.error = e,
        }
        drop(STATUS.lock());
        crate::wake(crate::EV_REDRAW);
    });
}

/// GET с переходами по перенаправлениям (GitHub отдаёт файл с другого адреса).
fn get_follow(url: &str) -> Result<Vec<u8>, String> {
    // WinHTTP сам ходит по перенаправлениям — достаточно одного запроса
    let r = desk::common::http("GET", url, &[], &[], |p| DL.lock().unwrap().progress = p)?;
    if r.status != 200 || r.body.len() < 1_000_000 {
        return Err(format!("сервер ответил {}", r.status));
    }
    DL.lock().unwrap().progress = 1.0;
    Ok(r.body)
}

fn walk_find(dir: &Path, name: &str) -> Option<PathBuf> {
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        let p = e.path();
        if p.is_dir() {
            if let Some(f) = walk_find(&p, name) {
                return Some(f);
            }
        } else if p.file_name().map_or(false, |n| n.eq_ignore_ascii_case(name)) {
            return Some(p);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn encoder_selection_on_hybrid_laptop() {
        let both = ["h264_qsv", "libx264", "h264_nvenc"];
        assert_eq!(select_encoder(&both, AUTO), Some("h264_nvenc"));
        assert_eq!(select_encoder(&both, "h264_qsv"), Some("h264_qsv"));
        assert_eq!(select_encoder(&both, "libx264"), Some("libx264"));
        assert_eq!(select_encoder(&both, "h264_amf"), None);
        assert_eq!(select_encoder(&both[..2], AUTO), Some("h264_qsv"));
        assert_eq!(select_encoder(&both[..2], "h264_nvenc"), None);
        assert_eq!(select_encoder(&[], AUTO), None);
        assert_eq!(select_encoder(&["libx264"], AUTO), Some("libx264"));
    }

    #[test]
    #[ignore = "Requires NM_FFMPEG and a working NVENC GPU"]
    fn nvenc_synthetic_frames() {
        let ff = PathBuf::from(std::env::var_os("NM_FFMPEG").unwrap());
        let available: Vec<_> = ENCODERS.into_iter().filter(|&e| works(&ff,e,"1920x1080",60,25)).collect();
        println!("Available H.264 encoders: {available:?}");
        assert_eq!(select_encoder(&available,AUTO), Some("h264_nvenc"));
    }

    #[test]
    fn boundaries_and_short_buffer() {
        let sections: Vec<_>=(0..80).map(|i| PathBuf::from(format!("chunk-{i:08}.mkv"))).collect();
        for secs in LENGTHS.into_iter().flatten() {
            let selected=tail(&sections,secs);
            assert_eq!(selected.len()*2,secs as usize);
            assert_eq!(selected.last(),sections.last());
        }
        assert_eq!(tail(&sections[..3],120), &sections[..3]);
        assert!(tail(&[],30).is_empty());
    }
    #[test]
    #[ignore = "Requires generated MKV test segments in NM_MEDIA_TEST"]
    fn remux_synthetic_clip() {
        let folder=PathBuf::from(std::env::var_os("NM_MEDIA_TEST").unwrap());
        let ff=PathBuf::from(std::env::var_os("NM_FFMPEG").unwrap());
        let segments: Vec<_>=(0..6).map(|i| folder.join(format!("chunk-{i:08}.mkv"))).collect();
        let out=unique_clip(&folder,"demo");
        export_clip(&ff,tail(&segments,10),&folder,&out).unwrap();
        assert!(out.is_file());
        assert_ne!(unique_clip(&folder,"demo"),out);
        assert!(segments.iter().all(|f|f.exists()));
        println!("{}",out.display());
    }
}
