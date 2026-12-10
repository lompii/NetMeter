//! Игры: какие узнаём, как красиво назвать программу, какая игра сейчас запущена.

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::util::{from_w, process_path, processes};

/// Игры, которые узнаём сразу (остальные — если развёрнуты на весь экран или стоят в папке игр).
pub const KNOWN: &[&str] = &[
    "cs2.exe", "csgo.exe", "dota2.exe", "deadlock.exe", "project8.exe", "gta5.exe", "gta5_enhanced.exe",
    "ragemp_v.exe", "playgtav.exe", "valorant-win64-shipping.exe", "r5apex.exe", "r5apex_dx12.exe",
    "fortniteclient-win64-shipping.exe", "tslgame.exe", "rustclient.exe", "overwatch.exe", "league of legends.exe",
    "marvel-win64-shipping.exe", "escapefromtarkov.exe", "dayz_x64.exe", "arma3_x64.exe", "robloxplayerbeta.exe",
    "aces.exe", "worldoftanks.exe", "wotblitz.exe", "cod.exe", "cod22-cod.exe", "modernwarfare.exe",
    "rainbowsix.exe", "rainbowsix_vulkan.exe", "destiny2.exe", "eldenring.exe", "hunt.exe", "pubg.exe",
    "warframe.x64.exe", "battlebit.exe", "thefinals.exe", "discovery.exe", "standoff2.exe", "minecraft.exe",
    "samp.exe", "gta_sa.exe", "fivem.exe", "fivem_gtaprocess.exe", "rocketleague.exe", "rdr2.exe",
    "cyberpunk2077.exe", "witcher3.exe", "bg3.exe", "bg3_dx11.exe", "cs2_launcher.exe",
];

/// Полноэкранные, но не игры.
const NOT_GAMES: &[&str] = &[
    "explorer.exe", "chrome.exe", "msedge.exe", "firefox.exe", "opera.exe", "browser.exe", "brave.exe",
    "vivaldi.exe", "yandex.exe", "vlc.exe", "mpc-hc64.exe", "mpc-be64.exe", "potplayermini64.exe",
    "potplayer64.exe", "wmplayer.exe", "obs64.exe", "discord.exe", "telegram.exe", "steamwebhelper.exe",
    "steam.exe", "applicationframehost.exe", "netmeter.exe", "searchhost.exe", "shellexperiencehost.exe",
    "startmenuexperiencehost.exe", "lockapp.exe", "mstsc.exe", "moonlight.exe", "code.exe", "devenv.exe",
    "powerpnt.exe", "winword.exe", "excel.exe", "acrobat.exe", "photoshop.exe", "taskmgr.exe",
    "boostdesk.exe", "sounddesk.exe", "zapretdesk.exe", "replaydesk.exe", "translatedesk.exe",
];

pub fn is_known(exe: &str) -> bool {
    KNOWN.contains(&exe)
}

/// Красивое имя: steam.exe → Steam, известные — по-человечески.
pub fn pretty(exe: &str) -> String {
    let known = [("steam.exe", "Steam"), ("steamwebhelper.exe", "Steam (браузер)"), ("chrome.exe", "Google Chrome"),
                 ("msedge.exe", "Microsoft Edge"), ("firefox.exe", "Firefox"), ("browser.exe", "Яндекс Браузер"),
                 ("opera.exe", "Opera"), ("discord.exe", "Discord"), ("telegram.exe", "Telegram"),
                 ("cs2.exe", "Counter-Strike 2"), ("gta5.exe", "GTA 5"), ("gta5_enhanced.exe", "GTA 5 Enhanced"),
                 ("ragemp_v.exe", "RAGE MP"), ("epicgameslauncher.exe", "Epic Games"), ("battle.net.exe", "Battle.net"),
                 ("qbittorrent.exe", "qBittorrent"), ("utorrent.exe", "uTorrent"), ("obs64.exe", "OBS"),
                 ("spotify.exe", "Spotify"), ("onedrive.exe", "OneDrive"), ("dota2.exe", "Dota 2"),
                 ("valorant-win64-shipping.exe", "Valorant"), ("r5apex.exe", "Apex Legends"),
                 ("fortniteclient-win64-shipping.exe", "Fortnite"), ("tslgame.exe", "PUBG"),
                 ("robloxplayerbeta.exe", "Roblox"), ("javaw.exe", "Minecraft (Java)"), ("vlc.exe", "VLC"),
                 ("msteams.exe", "Teams"), ("ms-teams.exe", "Teams"), ("skype.exe", "Skype"), ("zoom.exe", "Zoom"),
                 ("yandexmusic.exe", "Яндекс Музыка"), ("wallpaper64.exe", "Wallpaper Engine"),
                 ("lghub.exe", "Logitech G HUB"), ("razer synapse 3.exe", "Razer Synapse")];
    if let Some((_, n)) = known.iter().find(|(e, _)| *e == exe) {
        return n.to_string();
    }
    let base = exe.trim_end_matches(".exe");
    let mut c = base.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// Окно на весь экран (как у игры)?
pub fn fullscreen(fg: HWND) -> bool {
    unsafe {
        if fg.is_null() {
            return false;
        }
        let mut cls = [0u16; 64];
        GetClassNameW(fg, cls.as_mut_ptr(), 64);
        let c = from_w(&cls);
        if ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"].contains(&c.as_str()) {
            return false;
        }
        let mut r: RECT = std::mem::zeroed();
        GetWindowRect(fg, &mut r);
        let mon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(mon, &mut mi) == 0 {
            return false;
        }
        let m = mi.rcMonitor;
        r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom
    }
}

/// Активное окно: (pid, имя exe).
pub fn foreground() -> Option<(u32, String)> {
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

/// Какая игра сейчас запущена: известная (где угодно) или активное окно на весь экран / из папки игр.
pub fn running_game() -> Option<(u32, String)> {
    let procs = processes();
    if let Some(p) = procs.iter().find(|p| KNOWN.contains(&p.2.as_str()) && p.2 != "javaw.exe") {
        return Some((p.0, p.2.clone()));
    }
    let (pid, exe) = foreground()?;
    if NOT_GAMES.contains(&exe.as_str()) {
        return None;
    }
    let in_game_dir = process_path(pid).map_or(false, |p| {
        let p = p.to_string_lossy().to_lowercase();
        ["\\steamapps\\common\\", "\\epic games\\", "\\riot games\\", "\\gog galaxy\\games\\",
         "\\ubisoft game launcher\\games\\", "\\ea games\\"].iter().any(|d| p.contains(d))
    });
    let full = unsafe { fullscreen(GetForegroundWindow()) };
    (in_game_dir || full).then_some((pid, exe))
}

/// Процесс ещё жив?
pub fn alive(pid: u32) -> bool {
    processes().iter().any(|p| p.0 == pid)
}
