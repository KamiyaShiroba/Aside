//! Start-with-Windows registration (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`).
//! Writes the current `Aside.exe` path with `--silent` so sign-in launches go straight to the tray.

use std::path::Path;

use anyhow::{Context, Result};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
};

const RUN_KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const VALUE_NAME: PCWSTR = w!("Aside");

pub fn command_line(exe: &Path) -> String {
    format!("\"{}\" --silent", exe.display())
}

pub fn set_enabled(on: bool) -> Result<()> {
    if on {
        let exe = std::env::current_exe().context("finding Aside.exe path")?;
        let cmd = command_line(&exe);
        let wide: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = unsafe { std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2) };
        let mut hkey = HKEY::default();
        unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                RUN_KEY,
                None,
                None,
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut hkey,
                None,
            )
            .ok()
            .context("opening HKCU Run key")?;
            let r = RegSetValueExW(hkey, VALUE_NAME, None, REG_SZ, Some(bytes));
            let _ = RegCloseKey(hkey);
            r.ok().context("writing Aside Run entry")?;
        }
        tracing::info!("auto-start enabled: {cmd}");
    } else {
        let mut hkey = HKEY::default();
        let opened = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY, None, KEY_SET_VALUE, &mut hkey) };
        if opened.is_ok() {
            let del = unsafe { RegDeleteValueW(hkey, VALUE_NAME) };
            unsafe {
                let _ = RegCloseKey(hkey);
            }
            if del.is_err() && del != ERROR_FILE_NOT_FOUND {
                del.ok().context("removing Aside Run entry")?;
            }
        }
        tracing::info!("auto-start disabled");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_path_and_passes_silent() {
        let cmd = command_line(Path::new(r"C:\Program Files\Aside\Aside.exe"));
        assert_eq!(cmd, r#""C:\Program Files\Aside\Aside.exe" --silent"#);
    }
}
