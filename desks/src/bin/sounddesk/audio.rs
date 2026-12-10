//! Звук Windows: устройства вывода и микрофоны, громкость каждой программы (WASAPI),
//! смена устройства по умолчанию (как в панели звука Windows).

use desk::util::processes;
use windows::core::{Interface, GUID, PCWSTR};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::BOOL;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;

#[derive(Clone)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub default: bool,
}

#[derive(Clone)]
pub struct AppVol {
    pub exe: String,
    pub vol: f32,
    pub mute: bool,
    pub active: bool,
}

fn en() -> windows::core::Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

unsafe fn dev_id(d: &IMMDevice) -> String {
    match d.GetId() {
        Ok(p) => {
            let s = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0 as *const _));
            s
        }
        Err(_) => String::new(),
    }
}

/// Устройства: вывод (`capture = false`) или микрофоны.
pub fn devices(capture: bool) -> Vec<Device> {
    let flow = if capture { eCapture } else { eRender };
    let mut out = Vec::new();
    unsafe {
        let Ok(en) = en() else { return out };
        let def = en.GetDefaultAudioEndpoint(flow, eConsole).map(|d| dev_id(&d)).unwrap_or_default();
        let Ok(coll) = en.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) else { return out };
        for i in 0..coll.GetCount().unwrap_or(0) {
            let Ok(d) = coll.Item(i) else { continue };
            let id = dev_id(&d);
            let name = d.OpenPropertyStore(STGM_READ).ok()
                .and_then(|s| s.GetValue(&PKEY_Device_FriendlyName).ok())
                .map(|v| v.to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Устройство".into());
            out.push(Device { default: id == def, id, name });
        }
    }
    out
}

fn endpoint(capture: bool) -> Option<IAudioEndpointVolume> {
    unsafe {
        let d = en().ok()?.GetDefaultAudioEndpoint(if capture { eCapture } else { eRender }, eConsole).ok()?;
        d.Activate(CLSCTX_ALL, None).ok()
    }
}

/// Общая громкость устройства по умолчанию (0..1) и выключен ли звук.
pub fn master(capture: bool) -> Option<(f32, bool)> {
    unsafe {
        let e = endpoint(capture)?;
        Some((e.GetMasterVolumeLevelScalar().ok()?, e.GetMute().map(|b| b.as_bool()).unwrap_or(false)))
    }
}

pub fn set_master(capture: bool, v: f32) {
    unsafe {
        if let Some(e) = endpoint(capture) {
            let _ = e.SetMasterVolumeLevelScalar(v.clamp(0.0, 1.0), std::ptr::null());
            if v > 0.0 {
                let _ = e.SetMute(BOOL(0), std::ptr::null());
            }
        }
    }
}

pub fn set_master_mute(capture: bool, m: bool) {
    unsafe {
        if let Some(e) = endpoint(capture) {
            let _ = e.SetMute(BOOL(m as i32), std::ptr::null());
        }
    }
}

/// Все звуковые сессии устройства вывода: (pid, громкость сессии, состояние).
fn sessions() -> Vec<(u32, ISimpleAudioVolume, bool)> {
    let mut out = Vec::new();
    unsafe {
        let Ok(en) = en() else { return out };
        let Ok(d) = en.GetDefaultAudioEndpoint(eRender, eConsole) else { return out };
        let Ok(mgr) = d.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { return out };
        let Ok(e) = mgr.GetSessionEnumerator() else { return out };
        for i in 0..e.GetCount().unwrap_or(0) {
            let Ok(c) = e.GetSession(i) else { continue };
            let Ok(c2) = c.cast::<IAudioSessionControl2>() else { continue };
            if c2.IsSystemSoundsSession().0 == 0 {
                continue; // «Системные звуки»
            }
            let Ok(pid) = c2.GetProcessId() else { continue };
            if pid == 0 {
                continue;
            }
            let active = c.GetState().map_or(false, |s| s == AudioSessionStateActive);
            let Ok(v) = c.cast::<ISimpleAudioVolume>() else { continue };
            out.push((pid, v, active));
        }
    }
    out
}

/// Программы со звуком (несколько сессий одной программы — одной строкой).
pub fn apps() -> Vec<AppVol> {
    let names: std::collections::HashMap<u32, String> = processes().into_iter().map(|p| (p.0, p.2)).collect();
    let mut out: Vec<AppVol> = Vec::new();
    for (pid, v, active) in sessions() {
        let Some(exe) = names.get(&pid).cloned() else { continue };
        let (vol, mute) = unsafe { (v.GetMasterVolume().unwrap_or(1.0), v.GetMute().map(|b| b.as_bool()).unwrap_or(false)) };
        if let Some(a) = out.iter_mut().find(|a| a.exe == exe) {
            a.active |= active;
            if active {
                a.vol = vol;
                a.mute = mute;
            }
        } else {
            out.push(AppVol { exe, vol, mute, active });
        }
    }
    out.sort_by_key(|a| desk::games::pretty(&a.exe).to_lowercase());
    out
}

/// Громкость программы по имени exe (все её сессии). None — у программы сейчас нет звука.
pub fn app_vol(exe: &str) -> Option<(f32, bool)> {
    apps().into_iter().find(|a| a.exe == exe).map(|a| (a.vol, a.mute))
}

/// Изменить громкость всех сессий программы. Возвращает false, если сессий нет.
pub fn set_app(exe: &str, vol: Option<f32>, mute: Option<bool>) -> bool {
    let names: std::collections::HashMap<u32, String> = processes().into_iter().map(|p| (p.0, p.2)).collect();
    let mut any = false;
    for (pid, v, _) in sessions() {
        if names.get(&pid).map(|n| n.as_str()) != Some(exe) {
            continue;
        }
        any = true;
        unsafe {
            if let Some(x) = vol {
                let _ = v.SetMasterVolume(x.clamp(0.0, 1.0), std::ptr::null());
                if x > 0.0 && mute.is_none() {
                    let _ = v.SetMute(BOOL(0), std::ptr::null());
                }
            }
            if let Some(m) = mute {
                let _ = v.SetMute(BOOL(m as i32), std::ptr::null());
            }
        }
    }
    any
}

/// Программа, чей звук относится к процессу `pid` (сам процесс, его родитель или дети —
/// у игр звук часто идёт из соседнего процесса, например у GTA 5 / RAGE MP).
pub fn app_for_pid(pid: u32) -> Option<String> {
    let procs = processes();
    let with_sound: Vec<u32> = sessions().into_iter().map(|s| s.0).collect();
    let name = |p: u32| procs.iter().find(|x| x.0 == p).map(|x| x.2.clone());
    if with_sound.contains(&pid) {
        return name(pid);
    }
    let parent = procs.iter().find(|x| x.0 == pid).map(|x| x.1).unwrap_or(0);
    let me = name(pid).unwrap_or_default();
    with_sound.iter().find(|s| {
        **s == parent
            || procs.iter().any(|x| x.0 == **s && (x.1 == pid || (!me.is_empty() && x.2 == me)))
    }).and_then(|s| name(*s))
}

// ------------------------------------------------------------------ устройство по умолчанию

const CLSID_POLICY: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
const IID_POLICY: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);

/// Сделать устройство основным (для игр, музыки и звонков) — недокументированный, но стандартный
/// для таких программ способ Windows (IPolicyConfig::SetDefaultEndpoint).
pub fn set_default(id: &str) -> bool {
    unsafe {
        let Ok(unk) = CoCreateInstance::<_, windows::core::IUnknown>(&CLSID_POLICY, None, CLSCTX_ALL) else { return false };
        let mut p: *mut core::ffi::c_void = std::ptr::null_mut();
        if unk.query(&IID_POLICY, &mut p).is_err() || p.is_null() {
            return false;
        }
        // vtable: IUnknown (3) + 10 методов, затем SetDefaultEndpoint(id, role)
        type SetDef = unsafe extern "system" fn(*mut core::ffi::c_void, PCWSTR, ERole) -> windows::core::HRESULT;
        type Release = unsafe extern "system" fn(*mut core::ffi::c_void) -> u32;
        let vt = *(p as *const *const usize);
        let set: SetDef = std::mem::transmute(*vt.add(13));
        let release: Release = std::mem::transmute(*vt.add(2));
        let wid: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
        let mut ok = true;
        for role in [eConsole, eMultimedia, eCommunications] {
            ok &= set(p, PCWSTR(wid.as_ptr()), role).is_ok();
        }
        release(p);
        ok
    }
}
