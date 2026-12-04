//! Перенос на другой ПК: настройки и статистика трафика сохраняются в один файл .netmeter
//! и загружаются из него. Плюс системный выбор цвета (для своей темы).

use serde_json::{json, Map, Value};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Controls::Dialogs::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::i18n::tr;
use crate::store::{load_json, save_json};
use crate::ui;
use crate::util::*;

/// Файлы в папке данных, которые переносим.
const FILES: [&str; 3] = ["config.json", "usage.json", "apps.json"];

fn file_dialog(owner: HWND, save: bool) -> Option<std::path::PathBuf> {
    unsafe {
        let mut buf = [0u16; 1024];
        if save {
            let name = w(&format!("NetMeter-{}.netmeter", today().iso()));
            buf[..name.len()].copy_from_slice(&name);
        }
        let filter: Vec<u16> = format!("NetMeter (*.netmeter)\0*.netmeter\0{}\0*.*\0\0", tr("Все файлы"))
            .encode_utf16().collect();
        let mut of: OPENFILENAMEW = std::mem::zeroed();
        of.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
        of.hwndOwner = owner;
        of.lpstrFilter = filter.as_ptr();
        of.lpstrFile = buf.as_mut_ptr();
        of.nMaxFile = buf.len() as u32;
        let ext = w("netmeter");
        of.lpstrDefExt = ext.as_ptr();
        of.Flags = OFN_NOCHANGEDIR | OFN_EXPLORER | if save { OFN_OVERWRITEPROMPT } else { OFN_FILEMUSTEXIST };
        let ok = if save { GetSaveFileNameW(&mut of) } else { GetOpenFileNameW(&mut of) };
        (ok != 0).then(|| std::path::PathBuf::from(from_w(&buf)))
    }
}

pub fn export(owner: HWND) {
    let Some(path) = file_dialog(owner, true) else { return };
    // свежие данные — на диск
    crate::with_app(|a| {
        a.cfg.save();
        a.usage.save();
        a.apps_save();
    });
    let mut files = Map::new();
    for f in FILES {
        let v = load_json(&data_dir().join(f));
        if !v.is_null() {
            files.insert(f.into(), v);
        }
    }
    let doc = json!({ "netmeter_backup": 1, "created": today().iso(), "files": files });
    match std::fs::write(&path, serde_json::to_vec_pretty(&doc).unwrap_or_default()) {
        Ok(_) => { ui::msg(owner, &format!("{}\n{}", tr("Настройки сохранены в файл:"), path.display()), MB_ICONINFORMATION); }
        Err(e) => { ui::msg(owner, &format!("{} {e}", tr("Не удалось сохранить файл:")), MB_ICONERROR); }
    }
}

pub fn import(owner: HWND) {
    let Some(path) = file_dialog(owner, false) else { return };
    let doc: Value = match std::fs::read(&path).map_err(|e| e.to_string())
        .and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string())) {
        Ok(v) => v,
        Err(e) => {
            ui::msg(owner, &format!("{} {e}", tr("Не удалось прочитать файл:")), MB_ICONERROR);
            return;
        }
    };
    let Some(files) = doc.get("netmeter_backup").and(doc.get("files")).and_then(|f| f.as_object()) else {
        ui::msg(owner, "Это не файл настроек NetMeter.", MB_ICONERROR);
        return;
    };
    if ui::msg(owner, "Заменить текущие настройки и статистику данными из файла?", MB_YESNO | MB_ICONQUESTION) != IDYES {
        return;
    }
    for f in FILES {
        if let Some(v) = files.get(f) {
            save_json(&data_dir().join(f), v);
        }
    }
    ui::msg(owner, "Настройки загружены. NetMeter перезапустится.", MB_ICONINFORMATION);
    restart_without_saving();
}

/// Перезапуск без сохранения текущего состояния (иначе загруженные файлы перезапишутся).
pub fn restart_without_saving() {
    let _ = std::process::Command::new(exe_path()).arg("--wait").spawn();
    std::process::exit(0);
}

/// Системный выбор цвета. Цвета — 0xRRGGBB.
pub fn pick_color(owner: HWND, init: u32) -> Option<u32> {
    static mut CUSTOM: [u32; 16] = [0x00ffffff; 16];
    let to_cr = |c: u32| ((c & 0xff) << 16) | (c & 0xff00) | ((c >> 16) & 0xff);
    unsafe {
        let mut cc: CHOOSECOLORW = std::mem::zeroed();
        cc.lStructSize = std::mem::size_of::<CHOOSECOLORW>() as u32;
        cc.hwndOwner = owner;
        cc.rgbResult = to_cr(init);
        cc.lpCustColors = std::ptr::addr_of_mut!(CUSTOM) as *mut u32;
        cc.Flags = CC_FULLOPEN | CC_RGBINIT;
        (ChooseColorW(&mut cc) != 0).then(|| to_cr(cc.rgbResult))
    }
}

/// Системный выбор шрифта. Возвращает имя шрифта.
pub fn pick_font(owner: HWND, cur: &str) -> Option<String> {
    use windows_sys::Win32::Graphics::Gdi::LOGFONTW;
    unsafe {
        let mut lf: LOGFONTW = std::mem::zeroed();
        let face = w(if cur.is_empty() { "Segoe UI" } else { cur });
        let n = face.len().min(31);
        lf.lfFaceName[..n].copy_from_slice(&face[..n]);
        lf.lfHeight = -12;
        let mut cf: CHOOSEFONTW = std::mem::zeroed();
        cf.lStructSize = std::mem::size_of::<CHOOSEFONTW>() as u32;
        cf.hwndOwner = owner;
        cf.lpLogFont = &mut lf;
        cf.Flags = CF_SCREENFONTS | CF_INITTOLOGFONTSTRUCT | CF_NOVERTFONTS | CF_NOSIZESEL | CF_NOSTYLESEL;
        (ChooseFontW(&mut cf) != 0).then(|| from_w(&lf.lfFaceName)).filter(|s| !s.is_empty())
    }
}
