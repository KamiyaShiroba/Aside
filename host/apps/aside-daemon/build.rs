//! Embeds aside-daemon.manifest (Common Controls 6) and the application icon into the executable.

use std::path::PathBuf;
use std::process::Command;

fn main() {
    let dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let manifest = dir.join("aside-daemon.manifest");
    let rc_file = dir.join("aside-daemon.rc");
    let ico_file = dir.join("../aside-settings/icons/icon.ico");
    println!("cargo:rerun-if-changed={}", manifest.display());
    println!("cargo:rerun-if-changed={}", rc_file.display());
    println!("cargo:rerun-if-changed={}", ico_file.display());
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
    println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}", manifest.display());

    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("aside-daemon.res");
    let rc = find_rc().unwrap_or_else(|| PathBuf::from("rc.exe"));
    match Command::new(&rc).args(["/nologo", "/fo"]).arg(&out).arg(&rc_file).status() {
        Ok(s) if s.success() => println!("cargo:rustc-link-arg-bins={}", out.display()),
        other => println!("cargo:warning=rc.exe failed ({other:?}); aside-daemon.exe will lack embedded icon"),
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
