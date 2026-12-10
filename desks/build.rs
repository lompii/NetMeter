// Иконка, манифест (DPI, общие элементы управления) и сведения о версии — свои у каждой программы.
use std::{env, path::PathBuf, process::Command};

fn compile(name: &str, desc: &str, out: &PathBuf) -> PathBuf {
    let ver = env::var("CARGO_PKG_VERSION").unwrap();
    let p: Vec<&str> = ver.split('.').collect();
    let verc = format!("{},{},{},0", p[0], p[1], p[2]);
    let rc = format!(r#"1 24 "app.manifest"
1 ICON "{name}.ico"
1 VERSIONINFO
FILEVERSION {verc}
PRODUCTVERSION {verc}
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "041904B0"
    BEGIN
      VALUE "CompanyName", "lompii"
      VALUE "FileDescription", "{desc}"
      VALUE "FileVersion", "{ver}"
      VALUE "InternalName", "{name}"
      VALUE "OriginalFilename", "{name}.exe"
      VALUE "ProductName", "{desc}"
      VALUE "ProductVersion", "{ver}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x419, 1200
  END
END
"#);
    let src = format!("res/_gen_{name}.rc");
    std::fs::write(&src, rc).unwrap();
    let obj = out.join(format!("{name}_res.o"));
    let windres = env::var("WINDRES").unwrap_or_else(|_| "x86_64-w64-mingw32-windres".into());
    let st = Command::new(windres).args(["-c", "65001", "-i", &src, "-O", "coff", "-o"]).arg(&obj).status().expect("windres");
    assert!(st.success());
    obj
}

fn main() {
    println!("cargo:rerun-if-changed=res");
    println!("cargo:rerun-if-changed=Cargo.toml");
    if !env::var("TARGET").unwrap_or_default().contains("windows") {
        return;
    }
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    println!("cargo:rustc-link-arg-bin=ReplayDesk={}", compile("ReplayDesk", "Replay Desk", &out).display());
    println!("cargo:rustc-link-arg-bin=TranslateDesk={}", compile("TranslateDesk", "Translate Desk", &out).display());
    println!("cargo:rustc-link-arg-bin=BoostDesk={}", compile("BoostDesk", "Boost Desk", &out).display());
    println!("cargo:rustc-link-arg-bin=SoundDesk={}", compile("SoundDesk", "Sound Desk", &out).display());
}
