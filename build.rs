// Иконки и сведения о версии вшиваются в exe (windres из mingw-w64).
// У программы и у установщика — свои ресурсы (своё описание в свойствах файла).
use std::{env, path::PathBuf, process::Command};

/// Версия берётся из Cargo.toml (одно место): подставляется в ресурсы и манифест.
fn generate(name: &str) -> String {
    let ver = env::var("CARGO_PKG_VERSION").unwrap();
    let parts: Vec<&str> = ver.split('.').collect();
    let verc = format!("{},{},{},0", parts[0], parts.get(1).unwrap_or(&"0"), parts.get(2).unwrap_or(&"0"));
    let gen = format!("_gen_{name}");
    for (src, dst) in [(name.to_string(), gen.clone()), ("app.manifest".into(), "_gen_app.manifest".into())] {
        let t = std::fs::read_to_string(format!("res/{src}")).unwrap()
            .replace("@VERC@", &verc).replace("@VER@", &ver).replace("\"app.manifest\"", "\"_gen_app.manifest\"");
        std::fs::write(format!("res/{dst}"), t).unwrap();
    }
    gen
}

fn compile(rc: &str, out: &PathBuf) -> PathBuf {
    let rc = &generate(rc);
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
    for f in ["res/app.rc", "res/setup.rc", "res/app.manifest", "Cargo.toml"] {
        println!("cargo:rerun-if-changed={f}");
    }
    let v = env::var("CARGO_PKG_VERSION").unwrap();
    println!("cargo:rustc-env=NM_VERSION={}", v.strip_suffix(".0").unwrap_or(&v));
    let target = env::var("TARGET").unwrap_or_default();
    if !target.contains("windows") {
        return;
    }
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    println!("cargo:rustc-link-arg-bin=NetMeter={}", compile("app.rc", &out).display());
    println!("cargo:rustc-link-arg-bin=NetMeterSetup={}", compile("setup.rc", &out).display());
}
