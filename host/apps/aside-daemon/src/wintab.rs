//! Detection and elevated install/uninstall of `wintab32.dll` (M5.4).
//!
//! Windows allows only one system-wide `wintab32.dll`. Before installing Aside's provider we
//! inspect `System32\wintab32.dll` and `SysWOW64\wintab32.dll` via PE version resources: if
//! another tablet driver (Wacom, Huion, XP-Pen, …) is already present, installation is refused.

use std::ffi::c_void;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use aside_proto::daemon_api::WintabStatus;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, MAX_PATH};
use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows::Win32::System::SystemInformation::{GetSystemDirectoryW, GetSystemWow64DirectoryW};
use windows::Win32::System::Threading::{WaitForSingleObject, INFINITE};
use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

const ASIDE_COMPANY: &str = "Aside";
const ASIDE_INTERNAL: &str = "aside-wintab";

fn wz(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn system32_dir() -> PathBuf {
    let mut buf = [0u16; MAX_PATH as usize];
    let n = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    if n > 0 && n < buf.len() {
        PathBuf::from(String::from_utf16_lossy(&buf[..n]))
    } else {
        PathBuf::from(r"C:\Windows\System32")
    }
}

fn syswow64_dir() -> Option<PathBuf> {
    let mut buf = [0u16; MAX_PATH as usize];
    let n = unsafe { GetSystemWow64DirectoryW(Some(&mut buf)) } as usize;
    if n > 0 && n < buf.len() {
        Some(PathBuf::from(String::from_utf16_lossy(&buf[..n])))
    } else {
        None
    }
}

pub fn system_dll_path() -> PathBuf {
    system32_dir().join("wintab32.dll")
}

/// Reads a string value from a PE file's `VS_VERSION_INFO` StringFileInfo table.
fn version_string(data: &[u8], lang: u16, cp: u16, key: &str) -> Option<String> {
    let sub = wz(&format!(r"\StringFileInfo\{lang:04x}{cp:04x}\{key}"));
    let mut ptr: *mut c_void = std::ptr::null_mut();
    let mut len = 0u32;
    let ok = unsafe { VerQueryValueW(data.as_ptr().cast(), PCWSTR(sub.as_ptr()), &mut ptr, &mut len) };
    if !ok.as_bool() || ptr.is_null() || len == 0 {
        return None;
    }
    let slice = unsafe { std::slice::from_raw_parts(ptr as *const u16, len as usize) };
    let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    let s = String::from_utf16_lossy(&slice[..end]).trim().to_string();
    (!s.is_empty()).then_some(s)
}

#[derive(Debug, Default)]
struct VersionMeta {
    company: Option<String>,
    product: Option<String>,
    internal: Option<String>,
    description: Option<String>,
}

fn read_version_meta(path: &Path) -> VersionMeta {
    let wide = wz(&path.to_string_lossy());
    let mut handle = 0u32;
    let size = unsafe { GetFileVersionInfoSizeW(PCWSTR(wide.as_ptr()), Some(&mut handle)) };
    if size == 0 {
        return VersionMeta::default();
    }
    let mut buf = vec![0u8; size as usize];
    if unsafe { GetFileVersionInfoW(PCWSTR(wide.as_ptr()), Some(0), size, buf.as_mut_ptr().cast()) }.is_err() {
        return VersionMeta::default();
    }
    // Find the first translation (lang, codepage) pair; fall back to US English Unicode (0409/04b0).
    let mut trans_ptr: *mut c_void = std::ptr::null_mut();
    let mut trans_len = 0u32;
    let (lang, cp) = if unsafe {
        VerQueryValueW(buf.as_ptr().cast(), w!(r"\VarFileInfo\Translation"), &mut trans_ptr, &mut trans_len)
    }
    .as_bool()
        && !trans_ptr.is_null()
        && trans_len >= 4
    {
        let pair = unsafe { std::slice::from_raw_parts(trans_ptr as *const u16, 2) };
        (pair[0], pair[1])
    } else {
        (0x0409, 0x04b0)
    };
    VersionMeta {
        company: version_string(&buf, lang, cp, "CompanyName"),
        product: version_string(&buf, lang, cp, "ProductName"),
        internal: version_string(&buf, lang, cp, "InternalName"),
        description: version_string(&buf, lang, cp, "FileDescription"),
    }
}

/// Classifies a single `wintab32.dll` path (public for tests).
pub fn inspect_dll(path: &Path) -> WintabStatus {
    if !path.is_file() {
        return WintabStatus::NotInstalled;
    }
    let m = read_version_meta(path);
    if m.company.as_deref() == Some(ASIDE_COMPANY) && m.internal.as_deref() == Some(ASIDE_INTERNAL) {
        return WintabStatus::Installed;
    }
    let provider = m.company.or(m.product).or(m.description).unwrap_or_default();
    WintabStatus::ThirdParty { provider }
}

/// Checks whether Aside's or another vendor's `wintab32.dll` is installed on this PC.
pub fn detect() -> WintabStatus {
    let sys32 = inspect_dll(&system_dll_path());
    if sys32 != WintabStatus::NotInstalled {
        return sys32;
    }
    if let Some(wow) = syswow64_dir() {
        let wow_status = inspect_dll(&wow.join("wintab32.dll"));
        if matches!(wow_status, WintabStatus::ThirdParty { .. }) {
            return wow_status;
        }
    }
    WintabStatus::NotInstalled
}

/// Locates Aside's bundled `wintab32.dll` next to `aside-daemon.exe`.
fn bundled_dll() -> Result<PathBuf> {
    let exe = std::env::current_exe().context("finding aside-daemon.exe")?;
    let dir = exe.parent().context("finding aside-daemon directory")?;
    let dll = dir.join("wintab32.dll");
    if !dll.is_file() {
        bail!("wintab32.dll not found next to aside-daemon.exe ({})", dll.display());
    }
    if inspect_dll(&dll) != WintabStatus::Installed {
        bail!("{} is not Aside's wintab32.dll", dll.display());
    }
    Ok(dll)
}

fn run_elevated_cmd(cmd_args: &str) -> Result<()> {
    let args = wz(cmd_args);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: w!("runas"),
        lpFile: w!("cmd.exe"),
        lpParameters: PCWSTR(args.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    unsafe {
        ShellExecuteExW(&mut info).context("administrator approval was declined or failed")?;
        if !info.hProcess.is_invalid() {
            let _ = WaitForSingleObject(info.hProcess, INFINITE);
            let _ = CloseHandle(info.hProcess);
        }
    }
    Ok(())
}

/// Copies Aside's `wintab32.dll` into System32 (elevated). Refuses if a third-party driver exists.
pub fn install() -> Result<()> {
    match detect() {
        WintabStatus::Installed => return Ok(()),
        WintabStatus::ThirdParty { provider } => {
            let who = if provider.is_empty() { "another driver" } else { &provider };
            bail!("another Wintab provider ({who}) is already installed");
        }
        WintabStatus::NotInstalled => {}
    }
    let src = bundled_dll()?;
    let dst = system_dll_path();
    run_elevated_cmd(&format!(r#"/c copy /Y "{}" "{}""#, src.display(), dst.display()))?;
    if detect() != WintabStatus::Installed {
        bail!("wintab32.dll was not installed");
    }
    tracing::info!("installed Aside wintab32.dll to {}", dst.display());
    Ok(())
}

/// Removes Aside's `wintab32.dll` from System32 (elevated). Never touches third-party files.
pub fn uninstall() -> Result<()> {
    if detect() != WintabStatus::Installed {
        bail!("Aside's wintab32.dll is not installed");
    }
    let dst = system_dll_path();
    run_elevated_cmd(&format!(r#"/c del /F "{}""#, dst.display()))?;
    if detect() == WintabStatus::Installed {
        bail!("wintab32.dll could not be removed (an app may still have it loaded)");
    }
    tracing::info!("removed Aside wintab32.dll from {}", dst.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_is_not_installed() {
        assert_eq!(inspect_dll(Path::new(r"C:\__aside_missing__\wintab32.dll")), WintabStatus::NotInstalled);
    }

    #[test]
    fn recognizes_our_built_dll_if_present() {
        // When `cargo build -p aside-wintab` has run, inspect_dll must identify it as Installed.
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let debug_dll = manifest.join(r"..\..\target\debug\wintab32.dll");
        if debug_dll.is_file() {
            assert_eq!(inspect_dll(&debug_dll), WintabStatus::Installed);
        }
        // System32 DLL (if present on this machine) must be classified consistently.
        let sys = system_dll_path();
        if sys.is_file() {
            let status = inspect_dll(&sys);
            assert_ne!(status, WintabStatus::NotInstalled);
        }
    }
}
