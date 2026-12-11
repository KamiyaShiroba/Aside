//! Native Windows 10/11 Toast notifications for unpackaged Win32 (`Aside.exe`).
//!
//! Registers `HKCU\Software\Classes\AppUserModelId\Aside.App` with our display name and
//! transparent A1 icon (no administrator rights needed), then sends toasts via WinRT
//! `ToastNotificationManager`. Callers fall back to `Shell_NotifyIconW(NIF_INFO)` if WinRT fails.

use std::path::PathBuf;

use anyhow::{Context, Result};
use aside_proto::identity::data_dir;
use windows::core::{w, HSTRING, PCWSTR};
use windows::Data::Xml::Dom::XmlDocument;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE,
    REG_OPTION_NON_VOLATILE, REG_SZ,
};
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};
use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;

pub const AUMID: &str = "Aside.App";
const ICON_PNG: &[u8] = include_bytes!("../../aside-settings/icons/icon.png");

fn set_reg_sz(hkey: HKEY, name: PCWSTR, value: &str) {
    let wide: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = unsafe { std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2) };
    unsafe {
        let _ = RegSetValueExW(hkey, name, None, REG_SZ, Some(bytes));
    }
}

fn ensure_icon_file() -> Option<PathBuf> {
    let path = data_dir("").join("aside-icon.png");
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if std::fs::read(&path).ok().as_deref() != Some(ICON_PNG) {
        if let Err(e) = std::fs::write(&path, ICON_PNG) {
            tracing::warn!("could not write toast icon {}: {e}", path.display());
            return None;
        }
    }
    Some(path)
}

/// Sets the process AUMID and registers `Aside.App` under HKCU so Windows shows "Aside" and
/// our A1 icon on notifications. Safe to call once at startup.
pub fn init() {
    unsafe {
        let _ = SetCurrentProcessExplicitAppUserModelID(w!("Aside.App"));
    }
    let icon = ensure_icon_file();
    let mut hkey = HKEY::default();
    let opened = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            w!(r"Software\Classes\AppUserModelId\Aside.App"),
            None,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut hkey,
            None,
        )
    };
    if opened.is_ok() {
        set_reg_sz(hkey, w!("DisplayName"), "Aside");
        set_reg_sz(hkey, w!("IconBackgroundColor"), "0");
        if let Some(p) = &icon {
            set_reg_sz(hkey, w!("IconUri"), &p.to_string_lossy());
        }
        unsafe {
            let _ = RegCloseKey(hkey);
        }
    } else {
        tracing::warn!("could not register AppUserModelId for notifications");
    }
}

fn escape_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

/// Shows a Windows 10/11 Toast notification.
pub fn show(title: &str, body: &str) -> Result<()> {
    unsafe {
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    }
    let xml = format!(
        "<toast><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text></binding></visual></toast>",
        escape_xml(title),
        escape_xml(body)
    );
    let doc = XmlDocument::new().context("XmlDocument::new")?;
    doc.LoadXml(&HSTRING::from(xml)).context("XmlDocument::LoadXml")?;
    let toast = ToastNotification::CreateToastNotification(&doc).context("CreateToastNotification")?;
    let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(AUMID))
        .context("CreateToastNotifierWithId")?;
    notifier.Show(&toast).context("ToastNotifier::Show")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_escapes_special_chars() {
        assert_eq!(escape_xml(r#"A & B <"C">'D'"#), "A &amp; B &lt;&quot;C&quot;&gt;&apos;D&apos;");
    }
}
