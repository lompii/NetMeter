// Иконки и сведения о версии вшиваются в exe (windres из mingw-w64).
// У программы и у установщика — свои ресурсы (своё описание в свойствах файла).
use std::{env, path::PathBuf, process::Command};

fn compile(rc: &str, out: &PathBuf) -> PathBuf {
    let obj = out.join(rc.replace(".rc", "_res.o"));
    let windres = env::var("WINDRES").unwrap_or_else(|_| "x86_64-w64-mingw32-windres".into());
    let st = Command::new(&windres)
        .args(["-c", "65001", "-i", &format!("res/{rc}"), "-O", "coff", "-o"])
        .arg(&obj)
        .status()
        .expect("windres not found");
    assert!(st.success(), "windres failed");
    obj
}

fn main() {
    println!("cargo:rerun-if-changed=res");
    let target = env::var("TARGET").unwrap_or_default();
    if !target.contains("windows") {
        return;
    }
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    println!("cargo:rustc-link-arg-bin=NetMeter={}", compile("app.rc", &out).display());
    println!("cargo:rustc-link-arg-bin=NetMeterSetup={}", compile("setup.rc", &out).display());
}
