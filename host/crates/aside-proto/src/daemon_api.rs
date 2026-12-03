//! Local API of aside-daemon, used by the settings app.
//! Transport: named pipe `\\.\pipe\aside-daemon`, one JSON object per line each way; every
//! request gets exactly one response. Field names are camelCase (consumed by TypeScript).

use serde::{Deserialize, Serialize};

use crate::settings::Settings;

pub const PIPE_NAME: &str = r"\\.\pipe\aside-daemon";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Request {
    GetState,
    SetSettings { settings: Settings },
    SetTrusted { id: String, trusted: bool },
    SetViewOnly { id: String, view_only: bool },
    Unpair { id: String },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    /// Client certificate (hex).
    pub id: String,
    pub name: String,
    pub trusted: bool,
    pub view_only: bool,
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
        let r: Request = serde_json::from_str(r#"{"op":"setViewOnly","id":"ab","viewOnly":true}"#).unwrap();
        assert!(matches!(r, Request::SetViewOnly { view_only: true, .. }));
        let r: Request = serde_json::from_str(r#"{"op":"setSettings","settings":{"mouseGuard":false}}"#).unwrap();
        assert!(matches!(r, Request::SetSettings { settings } if !settings.mouse_guard && settings.trackpad_speed == 1.0));
        assert_eq!(serde_json::to_string(&Request::GetState).unwrap(), r#"{"op":"getState"}"#);
    }
}
