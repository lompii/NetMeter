//! Replay Desk — «как ShadowPlay»: держит в буфере последние секунды экрана со звуком,
//! по Ctrl+Alt+F8 / F9 сохраняет 30 / 60 секунд в MP4, может сразу залить клип в LomCloud
//! и скопировать ссылку. Живёт в трее.
#![windows_subsystem = "windows"]

mod audio;
mod cloud;
mod engine;

use std::sync::atomic::{AtomicIsize, Ordering};

use desk::common::*;
use desk::ui;
use desk::util::{fmt_size, shell_open};
use serde_json::json;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const CLASS: &str = "ReplayDeskHost";
const HK_30: i32 = 1;
const HK_60: i32 = 2;
const HK_REC: i32 = 3;
const VK_F10: u16 = 0x79;
pub const EV_HOTKEYS: usize = 8;

/// Действия с горячими клавишами: (id, ключ настроек, по умолчанию, что делает).
const HOTKEYS: [(i32, &str, Hk, &str); 3] = [
    (HK_30, "hk_30", Hk::ctrl_alt(VK_F8), "сохранить 30 секунд"),
    (HK_60, "hk_60", Hk::ctrl_alt(VK_F9), "сохранить 60 секунд"),
    (HK_REC, "hk_rec", Hk::ctrl_alt(VK_F10), "начать / остановить запись видео"),
];

/// Зарегистрировать сочетания из настроек; вернуть занятые другими программами.
fn register_all(h: HWND) -> Vec<String> {
    let mut busy = Vec::new();
    for (id, key, def, _) in HOTKEYS {
        let hk = cfg_hk(key, def);
        if !register(h, id, hk) {
            busy.push(hk.name());
        }
    }
    busy
}

fn hk_name(i: usize) -> String {
    cfg_hk(HOTKEYS[i].1, HOTKEYS[i].2).name()
}

/// Состояние для NetMeter (метка REC на виджете): в заголовке скрытого окна.
fn publish_state() {
    let h = HOST.load(Ordering::Relaxed);
    if h != 0 {
        let st = engine::status();
        let [short, long] = engine::lengths();
        let ready = if st.running { (engine::buffered() as u32).min(long) } else { 0 };
        let t = format!("ReplayDesk:{}:{}:{short}:{long}:{ready}:{}", st.running as u8,
                        engine::recording().is_some() as u8, st.saving as u8);
        unsafe { SetWindowTextW(h as HWND, desk::util::w(&t).as_ptr()) };
    }
}
const VK_F8: u16 = 0x77;
const VK_F9: u16 = 0x78;

pub const EV_SAVED: usize = 1;
pub const EV_ERROR: usize = 2;
pub const EV_UPLOADED: usize = 3;
pub const EV_ERROR_UP: usize = 4;
pub const EV_REDRAW: usize = 5;
pub const EV_REC_START: usize = 6;
pub const EV_VIDEO_SAVED: usize = 7;

static HOST: AtomicIsize = AtomicIsize::new(0);
static WIN: AtomicIsize = AtomicIsize::new(0);

/// Сообщить главному потоку о событии из фонового (сохранён клип, ошибка…).
pub fn wake(ev: usize) {
    let h = HOST.load(Ordering::Relaxed);
    if h != 0 {
        unsafe { PostMessageW(h as HWND, WM_WAKE, ev, 0) };
    }
}

fn redraw() {
    let w = WIN.load(Ordering::Relaxed);
    if w != 0 {
        ui::invalidate(w as HWND);
    }
}

fn main() {
    desk::util::set_app("ReplayDesk");
    if !single_instance(CLASS) {
        return;
    }
    desk::init_look();
    // COM: окно выбора папки, OCR Windows (WinRT)
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
    }
    let autostart = std::env::args().any(|a| a == "--autostart");
    let host = host_window(CLASS, Box::new(host_proc));
    HOST.store(host as isize, Ordering::Relaxed);
    tray_add(host, "Replay Desk");
    publish_state();
    let busy = register_all(host);
    // Сначала завершаем старые процессы. Иначе очистка может прервать первую проверку NVENC.
    engine::kill_leftovers();
    if let Some(ff) = engine::find_ffmpeg() {
        if cfg_b("auto_start_buffer", true) {
            start_buffer();
        } else {
            engine::refresh(ff);
        }
    }
    if !busy.is_empty() {
        notify(host, "Replay Desk", &format!("{} заняты другой программой — смени их в «Настройках».", busy.join(", ")));
    }
    if !autostart {
        open_window(0);
    }
    run_loop();
    engine::stop();
    tray_remove(host);
}

fn host_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    match m {
        NET_ACTION => {
            match wp {
                1 | 2 if engine::status().running => engine::save(engine::lengths()[wp - 1]),
                3 => shell_open(&engine::clips_dir().display().to_string()),
                _ => {}
            }
            publish_state();
            redraw();
            Some(0)
        }
        WM_HOTKEY if wp as i32 == HK_REC => {
            toggle_record();
            Some(0)
        }
        WM_HOTKEY => {
            let secs = engine::lengths()[(wp as i32 == HK_60) as usize];
            if engine::status().running {
                engine::save(secs);
            } else {
                notify(h, "Replay Desk", "Буфер выключен — включи его в окне программы.");
            }
            Some(0)
        }
        WM_TRAY => {
            match lp as u32 {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => open_window(0),
                WM_RBUTTONUP => {
                    let run = engine::status().running;
                    let [short, long] = engine::lengths();
                    let quick = format!("Сохранить {short} с");
                    let full = format!("Сохранить {long} с");
                    let id = tray_menu(h, &[
                        (1, "Открыть Replay Desk"),
                        (0, ""),
                        (2, if run { quick.as_str() } else { "Начать буфер" }),
                        (3, if run { full.as_str() } else { "" }),
                        (6, if engine::recording().is_some() { "Остановить запись видео" } else { "Записать видео" }),
                        (4, if run { "Остановить буфер" } else { "" }),
                        (5, "Папка с клипами"),
                        (0, ""),
                        (9, "Выход"),
                    ].into_iter().filter(|(id, t)| *id == 0 || !t.is_empty()).collect::<Vec<_>>());
                    match id {
                        1 => open_window(0),
                        2 if run => engine::save(short),
                        2 => start_buffer(),
                        3 => engine::save(long),
                        4 => {
                            std::thread::spawn(|| {
                                engine::stop();
                                wake(EV_REDRAW);
                            });
                        }
                        5 => shell_open(&engine::clips_dir().display().to_string()),
                        6 => toggle_record(),
                        9 => unsafe {
                            let w = WIN.load(Ordering::Relaxed);
                            if w != 0 {
                                DestroyWindow(w as HWND);
                            }
                            PostQuitMessage(0);
                        },
                        _ => {}
                    }
                    redraw();
                }
                _ => {}
            }
            Some(0)
        }
        WM_WAKE => {
            match wp {
                EV_SAVED => {
                    if let Some(p) = engine::status().last_clip {
                        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        if cfg_b("auto_upload", false) && cloud::logged_in() {
                            cloud::upload(p);
                            notify(h, "Клип сохранён", &format!("{name}\nЗагружаю в облако…"));
                        } else {
                            notify(h, "Клип сохранён", &format!("{} с · {name}", engine::status().saved_secs));
                        }
                    }
                }
                EV_ERROR => notify(h, "Replay Desk", &engine::status().error),
                EV_REC_START => notify(h, "Запись видео", &format!("Идёт запись. Остановить — {}.", hk_name(2))),
                EV_HOTKEYS => {
                    let busy = register_all(h);
                    if !busy.is_empty() {
                        notify(h, "Replay Desk", &format!("{} занято другой программой — выбери другое сочетание.", busy.join(", ")));
                    }
                }
                EV_VIDEO_SAVED => {
                    if let Some(p) = engine::status().last_clip {
                        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        notify(h, "Видео сохранено", &name);
                    }
                }
                EV_UPLOADED => notify(h, "Клип в облаке", "Ссылка скопирована — вставь её куда нужно (Ctrl+V)."),
                EV_ERROR_UP => notify(h, "Не удалось загрузить", &cloud::UP.lock().unwrap().error),
                _ => {}
            }
            publish_state();
            let st = engine::status();
            tray_tip(h, if engine::recording().is_some() { "Replay Desk — идёт запись видео" }
                        else if st.running { "Replay Desk — буфер идёт" } else { "Replay Desk — буфер выключен" });
            redraw();
            Some(0)
        }
        _ => None,
    }
}

fn start_buffer() {
    if engine::find_ffmpeg().is_none() {
        open_window(2);
        return;
    }
    std::thread::spawn(|| {
        engine::start();
        wake(EV_REDRAW);
    });
}

/// Ctrl+Alt+F10: начать / остановить запись видео (в фоне — запуск буфера может занять время).
fn toggle_record() {
    if engine::find_ffmpeg().is_none() {
        open_window(2);
        return;
    }
    std::thread::spawn(|| {
        if engine::recording().is_some() {
            engine::record_stop();
        } else {
            engine::record_start();
        }
        wake(EV_REDRAW);
    });
}

fn mmss(s: f64) -> String {
    let s = s.max(0.0) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

fn ago(t: std::time::SystemTime) -> String {
    let s = t.elapsed().map(|d| d.as_secs()).unwrap_or(0);
    match s {
        0..=59 => "только что".into(),
        60..=3599 => format!("{} мин назад", s / 60),
        3600..=86399 => format!("{} ч назад", s / 3600),
        _ => format!("{} дн назад", s / 86400),
    }
}

static TAB: AtomicIsize = AtomicIsize::new(0);

fn open_window(tab: usize) {
    TAB.store(tab as isize, Ordering::Relaxed);
    let w = WIN.load(Ordering::Relaxed);
    if w != 0 && unsafe { IsWindow(w as HWND) } != 0 {
        unsafe {
            ShowWindow(w as HWND, SW_RESTORE);
            SetForegroundWindow(w as HWND);
        }
        ui::invalidate(w as HWND);
        return;
    }
    let mut tab = tab;
    let mut nick = cfg_s("cloud_nick");
    let mut url = cfg_s("cloud_url");
    let mut cloud_msg = String::new();
    let mut capturing: Option<usize> = None;
    let mut wins: Vec<String> = Vec::new();
    let mut settings_page = 0;
    let mut library_page = 0usize;
    let mut copied = None::<std::time::Instant>;
    let mut library = Vec::new();
    let mut refreshed = None::<std::time::Instant>;
    let hwnd = ui::open_ex("Replay Desk", 784.0, 500, false, Box::new(move |u| {
        if take_keys() {
            TAB.store(2, Ordering::Relaxed);
            settings_page = 0;
        }
        let want = TAB.swap(-1, Ordering::Relaxed);
        if want >= 0 {
            tab = want as usize;
        }
        let st = engine::status();
        let [short, long] = engine::lengths();
        tab = u.studio(true,&["Клипы", "Запись", "Настройки", "Облако"],tab);
        u.set_min_h(u.s(510.));
        let rec = engine::recording();
        match tab {
            0 => {
                let ready = if st.running { (engine::buffered() as u32).min(long) } else { 0 };
                let desc = if let Some(t) = rec {
                    format!("{}  ·  {}", mmss(t),engine::encoder_label(&st.encoder))
                } else if st.running {
                    format!("Доступно {ready} из {long} с  ·  Кодировщик — {}",engine::encoder_label(&st.encoder))
                } else if st.probing {
                    "Проверяю кодировщики видео…".to_owned()
                } else {
                    "Включи буфер, чтобы сохранять последние секунды игры.".into()
                };
                if u.buffer_panel(ready,long,st.running,rec.is_some(),&desc) {
                    if st.running {
                        std::thread::spawn(|| { engine::stop(); wake(EV_REDRAW); });
                    } else {start_buffer();}
                }
                let keys=[hk_name(0),hk_name(1),hk_name(2)];
                let quick=format!("Клип {short} с");
                let full=format!("Клип {long} с");
                let hit=u.actions([(3,&quick,&keys[0],false),(3,&full,&keys[1],false),
                    (4, if rec.is_some() {"Стоп"} else {"Записать видео"},&keys[2],rec.is_some())]);
                match hit {
                    Some(i @ 0..=1) if st.running && !st.saving => engine::save([short,long][i]),
                    Some(0 | 1) if !st.running => notify(HOST.load(Ordering::Relaxed) as HWND, "Replay Desk", "Сначала включи буфер."),
                    Some(2) => toggle_record(),
                    _ => {}
                }
                if engine::EXPORTING.load(Ordering::Relaxed) {u.text("Сохраняю видео…",ui::DIM);}
                if st.saving {u.text("Дожидаюсь последнего фрагмента и сохраняю клип…",ui::GOOD);}
                if !st.error.is_empty() {u.text(&st.error,ui::BAD);}
                if refreshed.is_none_or(|t| t.elapsed().as_secs()>=2) {
                    library = engine::recent(96);
                    refreshed=Some(std::time::Instant::now());
                }
                let pages=library.len().div_ceil(4).max(1);
                library_page=library_page.min(pages-1);
                u.row(|u|{
                    if u.button("Папка с клипами", false) {
                        shell_open(&engine::clips_dir().display().to_string());
                    }
                    if library_page>0 && u.button("Назад",false) {library_page-=1;}
                    if library_page+1<pages && u.button("Дальше",false) {library_page+=1;}
                    if copied.is_some_and(|t|t.elapsed().as_secs()<2) {u.text_right("Путь скопирован",ui::GOOD);}
                    else {u.text_right(&format!("Недавние записи   ·   {} из {pages}",library_page+1),ui::DIM);}
                });
                u.gap(9.);
                let up = cloud::UP.lock().unwrap().clone();
                if up.busy {
                    u.text(&format!("Загружаю в облако: {}", up.file), ui::FG);
                    u.gap(4.0);
                    u.progress(up.progress);
                    u.gap(8.0);
                } else if !up.link.is_empty() {
                    u.text("Ссылка на последний загруженный клип скопирована:", ui::GOOD);
                    u.gap(2.0);
                    if u.link(&up.link) {
                        desk::util::copy_text(&up.link);
                    }
                    u.gap(8.0);
                } else if !up.error.is_empty() {
                    u.text(&format!("Не удалось загрузить: {}", up.error), ui::BAD);
                    u.gap(8.0);
                }
                if library.is_empty() {
                    u.gap(20.);
                    u.section("Здесь появятся сохранённые клипы");
                    u.text("Нажми на карточку клипа или используй сочетание клавиш во время игры.",ui::DIM);
                    u.text("Пока буфер заполняется, сохраняется только накопленное время.",ui::DIM);
                }
                for (p,size,t) in library.iter().skip(library_page*4).take(4) {
                    let name=p.file_stem().unwrap_or_default().to_string_lossy();
                    let meta=format!("MP4   ·   {}   ·   {}",fmt_size(*size as f64),ago(*t));
                    match u.clip_row(&name,&meta) {
                        Some(0)=>shell_open(&p.display().to_string()),
                        Some(1)=>{desk::util::copy_text(&p.display().to_string()); copied=Some(std::time::Instant::now());}
                        Some(2)=>if cloud::logged_in(){cloud::upload(p.clone());}else{TAB.store(3,Ordering::Relaxed);},
                        Some(3)=>if ui::msg(u.hwnd,&format!("Удалить {name}?"),MB_YESNO|MB_ICONQUESTION)==IDYES {
                            if let Err(e)=std::fs::remove_file(p){ui::msg(u.hwnd,&format!("Не удалось удалить файл. {e}"),MB_OK|MB_ICONWARNING);}
                            refreshed=None;
                        },
                        _=>{}
                    }
                }
            }
            // ---------- запись
            1 => {
                u.section("Кодировщик видео");
                if st.probing {
                    u.text("Проверяю кодировщики на тестовых кадрах…", ui::DIM);
                } else {
                    let wanted = engine::preference();
                    let mut options = vec![engine::AUTO];
                    options.extend(st.available.iter().copied());
                    if !options.contains(&wanted) { options.push(wanted); }
                    let labels: Vec<_> = options.iter().map(|e| engine::encoder_label(e)).collect();
                    let selected = options.iter().position(|&e| e == wanted);
                    if let Some(i) = u.choice(&labels, selected) {
                        cfg_set("video_encoder", json!(options[i]));
                    }
                    u.gap(6.);
                    let next = engine::select_encoder(&st.available, wanted);
                    if st.running {
                        let active = engine::encoder_label(&st.encoder);
                        u.row(|u| {
                            if rec.is_none() && !st.saving && !engine::EXPORTING.load(Ordering::Acquire)
                                && next.is_some() && u.button("Перезапустить буфер", false) {
                                start_buffer();
                            }
                            u.text(&format!("Сейчас кодирует {active}"), ui::GOOD);
                        });
                    } else if let Some(ff) = engine::find_ffmpeg() {
                        u.row(|u| {
                            if u.button("Проверить снова", false) { engine::refresh(ff); }
                            if let Some(e) = next {
                                u.text(&format!("При запуске — {}", engine::encoder_label(e)), ui::DIM);
                            }
                        });
                    }
                    u.gap(4.);
                    if next.is_none() && wanted != engine::AUTO {
                        u.text("Этот кодировщик недоступен. Выбери другой или включи «Авто».", ui::BAD);
                    } else if rec.is_some() {
                        u.text("Сначала заверши запись видео, затем перезапусти буфер.", ui::DIM);
                    } else if st.running && next != Some(st.encoder.as_str()) {
                        u.text("Перезапусти буфер для смены кодировщика. Несохранённые секунды будут сброшены.", ui::DIM);
                    } else {
                        u.text("«Авто» отдаёт приоритет NVIDIA NVENC. Экран может обслуживать другая видеокарта.", ui::DIM);
                    }
                }
                u.gap(12.);
                u.section("Звук");
                let mut v = cfg_b("sys_audio", true);
                if u.check("Звук компьютера (игра, Discord, музыка)", &mut v) {
                    cfg_set("sys_audio", json!(v));
                }
                if st.running && v {
                    u.progress(audio::LEVEL_SYS.load(Ordering::Relaxed) as f64 / 1000.0);
                }
                u.gap(4.0);
                let mut v = cfg_b("mic", false);
                if u.check("Микрофон", &mut v) {
                    cfg_set("mic", json!(v));
                }
                if st.running && v {
                    u.progress(audio::LEVEL_MIC.load(Ordering::Relaxed) as f64 / 1000.0);
                }
                u.gap(2.0);
                u.text("Наушники и другие устройства подхватываются сами — перезапускать буфер не нужно.", ui::DIM);
                u.gap(12.0);
                u.section("Что записывать");
                let src = cfg_n("src", 0.0) as usize;
                if let Some(i) = u.choice(&["Весь экран", "Один монитор", "Окно игры или программы"], Some(src.min(2))) {
                    cfg_set("src", json!(i));
                    if i == 2 {
                        wins = desk::common::windows_list().into_iter().map(|(t, _)| t).collect();
                    }
                }
                u.gap(4.0);
                match src {
                    1 => {
                        let mons = desk::common::monitors();
                        let names: Vec<String> = mons.iter().enumerate()
                            .map(|(i, r)| format!("{}{} — {}×{}", i + 1, if i == 0 { " (основной)" } else { "" }, r.right - r.left, r.bottom - r.top)).collect();
                        let refs: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
                        if let Some(i) = u.choice(&refs, Some((cfg_n("src_mon", 0.0) as usize).min(names.len().saturating_sub(1)))) {
                            cfg_set("src_mon", json!(i));
                        }
                    }
                    2 => {
                        let cur = cfg_s("src_win");
                        if wins.is_empty() {
                            wins = desk::common::windows_list().into_iter().map(|(t, _)| t).collect();
                        }
                        u.text(if cur.is_empty() { "Выбери окно:".to_string() } else { format!("Записывается: {cur}") }.as_str(),
                               if cur.is_empty() { ui::FG } else { ui::GOOD });
                        u.gap(4.0);
                        for t in wins.iter().filter(|t| !t.starts_with("Replay Desk")).take(10) {
                            let short: String = t.chars().take(60).collect();
                            if u.list_row(&short, "", ui::FG, *t == cur) {
                                cfg_set("src_win", json!(t));
                            }
                        }
                        if u.button("Обновить список окон", false) {
                            wins = desk::common::windows_list().into_iter().map(|(t, _)| t).collect();
                        }
                        u.gap(2.0);
                        u.text("Для игр включи «Быстрый (DXGI)» ниже — так окно игры не будет чёрным. Окно должно быть открыто, когда включается буфер.", ui::DIM);
                    }
                    _ => {}
                }
                u.gap(2.0);
                u.text("Это касается и повторов, и записи видео.", ui::DIM);
                u.gap(12.0);
                u.section("Видео");
                u.text("Размер", ui::FG);
                if let Some(i) = u.choice(&["720p", "1080p", "Как на экране"], Some(cfg_n("res", 1.0) as usize)) {
                    cfg_set("res", json!(i));
                }
                u.gap(6.0);
                u.text("Кадров в секунду", ui::FG);
                if let Some(i) = u.choice(&["30", "60"], Some(if cfg_n("fps", 30.0) >= 60.0 { 1 } else { 0 })) {
                    cfg_set("fps", json!(if i == 1 { 60 } else { 30 }));
                }
                u.gap(6.0);
                u.text("Качество", ui::FG);
                if let Some(i) = u.choice(&["Меньше места", "Обычное", "Лучше"], Some(cfg_n("quality", 1.0) as usize)) {
                    cfg_set("quality", json!(i));
                }
                u.gap(6.0);
                u.text("Захват экрана", ui::FG);
                if let Some(i) = u.choice(&["Обычный", "Быстрый (DXGI, для игр)"], Some(cfg_n("capture", 1.0) as usize)) {
                    cfg_set("capture", json!(i));
                }
                u.gap(4.0);
                u.text("Игры лучше запускать в окне без рамки — полноэкранный режим может не записаться.", ui::DIM);
                if st.running {
                    u.gap(8.0);
                    u.text("Для применения изменений перезапусти буфер вверху вкладки.", ui::DIM);
                }
            }
            // ---------- настройки
            2 => {
                if let Some(i)=u.choice(&["Клипы и клавиши","Хранение и запуск"],Some(settings_page)){settings_page=i;}
                u.gap(12.);
                if settings_page==0 {
                u.section("Длительность клипов");
                for (i, label) in ["Короткий", "Длинный"].iter().enumerate() {
                    u.text(&format!("{label} · {}", hk_name(i)), ui::DIM);
                    let options = engine::LENGTHS[i].map(|v| format!("{v} с"));
                    let selected = engine::LENGTHS[i].iter().position(|&s| s == [short, long][i]);
                    if let Some(n) = u.choice(&options.each_ref().map(String::as_str), selected) {
                        cfg_set(engine::LENGTH_KEYS[i], json!(engine::LENGTHS[i][n]));
                        wake(EV_REDRAW);
                    }
                    u.gap(5.);
                }
                u.text("Длинный клип определяет размер буфера. Больше времени — больше места на диске.", ui::DIM);
                u.gap(10.);
                u.section("Горячие клавиши");
                for (i, (_, key, def, what)) in HOTKEYS.iter().enumerate() {
                    let action = match i {
                        0 => format!("сохранить {short} с"), 1 => format!("сохранить {long} с"), _ => what.to_string(),
                    };
                    if capturing == Some(i) {
                        u.list_row("Нажми сочетание…", "Esc — отмена", ui::GOOD, true);
                        match capture_hotkey() {
                            Some(Some(hk)) => {
                                // то же сочетание у другого действия — не даём
                                let dup = HOTKEYS.iter().enumerate().any(|(j, (_, k, d, _))| j != i && cfg_hk(k, *d) == hk);
                                if !dup {
                                    cfg_set_hk(key, hk);
                                    wake(EV_HOTKEYS);
                                }
                                capturing = None;
                            }
                            Some(None) => capturing = None,
                            None => {}
                        }
                    } else if u.list_row(&cfg_hk(key, *def).name(), &action, ui::FG, false) {
                        capturing = Some(i);
                    }
                }
                u.gap(2.0);
                u.text("Нажми на строку, чтобы задать своё сочетание.", ui::DIM);
                if u.button("Вернуть Ctrl+Alt+F8 / F9 / F10", false) {
                    for (_, key, def, _) in HOTKEYS {
                        cfg_set_hk(key, def);
                    }
                    wake(EV_HOTKEYS);
                }
                u.gap(10.0);
                } else {
                u.section("Папка для клипов");
                u.text(&engine::clips_dir().display().to_string(), ui::DIM);
                u.gap(4.0);
                u.row(|u| {
                    if u.button("Изменить…", false) {
                        if let Some(p) = pick_folder(u.hwnd) {
                            cfg_set("folder", json!(p));
                        }
                    }
                    if u.button("Открыть", false) {
                        shell_open(&engine::clips_dir().display().to_string());
                    }
                });
                u.gap(10.0);
                u.section("Оформление");
                let looks: Vec<&str> = desk::style::STYLES.iter().map(|s| s.label).collect();
                let cur = desk::style::STYLES.iter().position(|s| s.key == desk::style::get().key);
                if let Some(i) = u.choice(&looks, cur) {
                    let key = desk::style::STYLES[i].key;
                    cfg_set("look", json!(key));
                    desk::apply_look(key);
                }
                u.gap(10.0);
                u.section("Запуск");
                let mut v = desk::util::autostart_get();
                if u.check("Запускать вместе с Windows (в трее)", &mut v) {
                    desk::util::autostart_set(v);
                }
                let mut v = cfg_b("auto_start_buffer", true);
                if u.check("Сразу включать буфер", &mut v) {
                    cfg_set("auto_start_buffer", json!(v));
                }
                u.gap(10.0);
                u.section("FFmpeg");
                let dl = engine::DL.lock().unwrap().clone();
                match engine::find_ffmpeg() {
                    Some(p) if !dl.running => {
                        u.text(&format!("Найден: {}", p.display()), ui::DIM);
                    }
                    _ => {
                        if dl.running {
                            u.text(&format!("{} {:.0}%", dl.stage, dl.progress * 100.0), ui::DIM);
                            u.gap(4.0);
                            u.progress(dl.progress);
                        } else {
                            u.text("Для записи нужен FFmpeg (~100 МБ, бесплатный).", ui::FG);
                            if !dl.error.is_empty() {
                                u.text(&format!("Не получилось: {}", dl.error), ui::BAD);
                            }
                            u.gap(4.0);
                            if u.button("Скачать FFmpeg", true) {
                                engine::download_ffmpeg();
                            }
                        }
                    }
                }
                }
            }
            // ---------- облако
            _ => {
                u.section("LomCloud");
                if cloud::logged_in() {
                    u.text(&format!("Вошёл как {} · {}", cfg_s("cloud_nick"), cloud::base()), ui::GOOD);
                    u.gap(6.0);
                    let mut v = cfg_b("auto_upload", false);
                    if u.check("Сразу загружать каждый сохранённый клип и копировать ссылку", &mut v) {
                        cfg_set("auto_upload", json!(v));
                    }
                    u.gap(4.0);
                    u.text("Клипы попадают в папку «Клипы» в облаке и видны всем, у кого есть ссылка.", ui::DIM);
                    u.gap(8.0);
                    if u.button("Выйти", false) {
                        cloud::logout();
                    }
                } else {
                    u.text("Войди своим профилем LomCloud — тогда клип можно залить одной кнопкой и сразу получить ссылку.", ui::DIM);
                    u.gap(8.0);
                    u.text("Адрес облака", ui::FG);
                    url = u.edit(101, &url, 0.0);
                    u.gap(4.0);
                    u.text("Ник", ui::FG);
                    nick = u.edit(102, &nick, 0.0);
                    u.gap(4.0);
                    u.text("Пароль", ui::FG);
                    let pw = u.edit_pw(103, "", 0.0);
                    u.gap(8.0);
                    if !cloud_msg.is_empty() {
                        u.text(&cloud_msg, ui::BAD);
                        u.gap(4.0);
                    }
                    if u.button("Войти", true) {
                        match cloud::login(&url, &nick, &pw) {
                            Ok(()) => cloud_msg.clear(),
                            Err(e) => cloud_msg = e,
                        }
                    }
                    u.gap(4.0);
                    u.text("Пароль не сохраняется — программа помнит только вход.", ui::DIM);
                }
            }
        }
        // часто обновляем, пока что-то происходит (индикаторы звука, загрузка)
        let busy = rec.is_some() || engine::EXPORTING.load(Ordering::Relaxed) || st.running && tab == 1 || st.saving || cloud::UP.lock().unwrap().busy || engine::DL.lock().unwrap().running;
        u.set_tick(if capturing.is_some() { 40 } else if busy { 100 } else { 1000 });
        true
    }));
    WIN.store(hwnd as isize, Ordering::Relaxed);
}

/// Выбор папки (стандартное окно Windows).
fn pick_folder(owner: HWND) -> Option<String> {
    use windows_sys::Win32::UI::Shell::*;
    unsafe {
        let mut name = [0u16; 260];
        let title = desk::util::w("Папка для клипов");
        let bi = BROWSEINFOW {
            hwndOwner: owner,
            pszDisplayName: name.as_mut_ptr(),
            lpszTitle: title.as_ptr(),
            ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
            ..std::mem::zeroed()
        };
        let pidl = SHBrowseForFolderW(&bi);
        if pidl.is_null() {
            return None;
        }
        let mut path = [0u16; 1024];
        let ok = SHGetPathFromIDListW(pidl, path.as_mut_ptr()) != 0;
        windows_sys::Win32::System::Com::CoTaskMemFree(pidl as _);
        ok.then(|| desk::util::from_w(&path))
    }
}
