//! Local API of aside-daemon, used by the settings app.
//! Transport: named pipe `\\.\pipe\aside-daemon`, one JSON object per line each way; every
//! request gets exactly one response. Field names are camelCase (consumed by TypeScript).

use serde::{Deserialize, Serialize};

use crate::settings::Settings;

pub const PIPE_NAME: &str = r"\\.\pipe\aside-daemon";
/// Manual-reset Win32 event signalled by `Aside.exe` when shutting down so `aside-settings.exe`
/// closes with it instead of staying open offline.
pub const QUIT_EVENT_NAME: &str = r"Local\AsideDaemonQuit";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Request {
    GetState,
    SetSettings { settings: Settings },
    SetTrusted { id: String, trusted: bool },
    SetBlockInput { id: String, block_input: bool },
    Unpair { id: String },
    /// Opens (or renews) the "add device" window: QR code + 6-digit code.
    StartPairing,
    StopPairing,
    /// Windows HDR on the virtual display (M5.1).
    SetHdr { on: bool },
    /// Installs Aside's wintab32.dll into System32 (refused if another provider is present).
    InstallWintab,
    /// Removes Aside's wintab32.dll from System32 (only if it belongs to Aside).
    UninstallWintab,
    /// Shuts down Aside (disconnects sessions, removes the tray icon, closes settings).
    Quit,
    /// Checks GitHub Releases for a newer version immediately.
    CheckUpdate,
    /// Opens the latest release download/info page in the default browser.
    OpenUpdate,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    /// Client certificate (hex).
    pub id: String,
    pub name: String,
    pub trusted: bool,
    /// Input from this device is ignored (PC-side override of the tablet's own view-only).
    pub block_input: bool,
    /// Unix seconds, if known.
    pub paired_at: Option<u64>,
    pub connected: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Language {
    pub tag: String,
    pub name: String,
}

/// The open "add device" window.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pairing {
    /// `aside://pair?...` (docs/protocol-v1.md §4.1), shown as a QR code.
    pub qr: String,
    /// 6-digit code (§4.2).
    pub code: String,
    /// Unix seconds.
    pub expires_at: u64,
    /// False after too many wrong codes (the QR code still works).
    pub code_usable: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LastPaired {
    pub name: String,
    /// Unix seconds.
    pub at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct State {
    pub settings: Settings,
    pub devices: Vec<Device>,
    /// Language in use after resolving "follow Windows".
    pub language: String,
    pub languages: Vec<Language>,
    /// False when the recall shortcut could not be registered.
    pub recall_hotkey_ok: bool,
    pub version: String,
    #[serde(default)]
    pub pairing: Option<Pairing>,
    #[serde(default)]
    pub last_paired: Option<LastPaired>,
    /// Windows HDR on the virtual display: shown when it supports HDR and a paired tablet
    /// shows HDR10; None hides the switch.
    #[serde(default)]
    pub hdr: Option<HdrSwitch>,
    /// System Wintab provider state (`C:\Windows\System32\wintab32.dll`, M5.4).
    #[serde(default)]
    pub wintab: WintabStatus,
    /// Latest update check state (design §12.3).
    #[serde(default)]
    pub update: UpdateState,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    /// Latest release version without leading 'v', e.g. "0.2.0".
    pub version: String,
    /// GitHub Releases page URL (`html_url`).
    pub page_url: String,
    /// Direct Windows installer asset URL when present on the release.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub download_url: Option<String>,
    /// Release notes summary.
    #[serde(default)]
    pub notes: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateState {
    /// Set when a release newer than this app is available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub available: Option<UpdateInfo>,
    /// Unix seconds of the last completed check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked_at: Option<u64>,
    /// True while a check is currently running.
    #[serde(default)]
    pub checking: bool,
    /// Non-empty when the most recent manual check failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum WintabStatus {
    /// No `wintab32.dll` is installed; Aside can install its own.
    #[default]
    NotInstalled,
    /// Aside's `wintab32.dll` is installed in System32.
    Installed,
    /// Another tablet driver (Wacom, Huion, XP-Pen, …) already provides `wintab32.dll`.
    ThirdParty { provider: String },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HdrSwitch {
    pub on: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Response {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<State>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_json_shape() {
        let r: Request = serde_json::from_str(r#"{"op":"setBlockInput","id":"ab","blockInput":true}"#).unwrap();
        assert!(matches!(r, Request::SetBlockInput { block_input: true, .. }));
        let r: Request = serde_json::from_str(r#"{"op":"setSettings","settings":{"mouseGuard":false}}"#).unwrap();
        assert!(matches!(r, Request::SetSettings { settings } if !settings.mouse_guard && settings.trackpad_speed == 1.0));
        assert_eq!(serde_json::to_string(&Request::GetState).unwrap(), r#"{"op":"getState"}"#);
        assert_eq!(serde_json::to_string(&Request::Quit).unwrap(), r#"{"op":"quit"}"#);
        assert_eq!(serde_json::to_string(&Request::CheckUpdate).unwrap(), r#"{"op":"checkUpdate"}"#);
        assert_eq!(serde_json::to_string(&Request::OpenUpdate).unwrap(), r#"{"op":"openUpdate"}"#);
    }
}
