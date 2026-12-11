use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=wintab32.def");
    println!("cargo:rerun-if-changed=version.rc");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    let dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let def = dir.join("wintab32.def");
    println!("cargo:rustc-cdylib-link-arg=/DEF:{}", def.display());

    // Compile version.rc into a .res file so System32\wintab32.dll carries Aside's
    // CompanyName/InternalName metadata (used by aside-daemon to distinguish our DLL
    // from third-party drivers like Wacom/Huion/XP-Pen).
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("version.res");
    let rc = find_rc().unwrap_or_else(|| PathBuf::from("rc.exe"));
    let status = Command::new(&rc)
        .args(["/nologo", "/fo"])
        .arg(&out)
        .arg(dir.join("version.rc"))
        .status();
    match status {
        Ok(s) if s.success() => {
            println!("cargo:rustc-cdylib-link-arg={}", out.display());
        }
        other => {
            println!("cargo:warning=rc.exe failed ({other:?}); wintab32.dll will lack VERSIONINFO");
        }
    }
}

fn find_rc() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("PATH") {
        for p in std::env::split_paths(&path) {
            let c = p.join("rc.exe");
            if c.is_file() {
                return Some(c);
            }
        }
    }
    let kits = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut versions: Vec<_> = std::fs::read_dir(&kits).ok()?.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    versions.sort();
    versions.reverse();
    for v in versions {
        let c = v.join("x64").join("rc.exe");
        if c.is_file() {
            return Some(c);
        }
    }
    None
}
