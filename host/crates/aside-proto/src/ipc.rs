//! Messages between `aside-daemon` and an `aside-session` process.
//! daemon -> session: one JSON line on stdin (`SessionStart`); closing stdin asks the session to end.
//! session -> daemon: JSON lines on stdout (`SessionEvent`). Logs go to stderr.

use std::net::IpAddr;

use serde::{Deserialize, Serialize};

use crate::rtsp::StreamConfig;
use crate::session::LaunchSession;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionStart {
    pub launch: LaunchSession,
    pub stream: StreamConfig,
    /// Address to bind the video (47998) and control (47999) ports on.
    pub bind: IpAddr,
    #[serde(default)]
    pub input: InputOptions,
}

/// Per-connection input behaviour, from the settings and the device entry.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InputOptions {
    /// The device asked to only watch (its own switch; Aside clients only).
    #[serde(default)]
    pub view_only: bool,
    /// Input from the device is blocked on the PC; overrides the device's choice.
    #[serde(default)]
    pub block_input: bool,
    pub trackpad_speed: f32,
    pub pen_cursor: crate::settings::PenCursorSetting,
}

impl InputOptions {
    /// Input is dropped.
    pub fn ignores_input(&self) -> bool {
        self.view_only || self.block_input
    }
}

/// Lines the daemon sends a running session after `SessionStart` (stdin, JSON lines).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum SessionCmd {
    /// New input options; apply now.
    Input(InputOptions),
}

impl Default for InputOptions {
    fn default() -> Self {
        Self { view_only: false, block_input: false, trackpad_speed: 1.0, pen_cursor: Default::default() }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum SessionEvent {
    ControlConnected { peer: String },
    Streaming { description: String },
    Ended { reason: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_json_shape() {
        let s = serde_json::to_string(&SessionEvent::Ended { reason: "client disconnected".into() }).unwrap();
        assert_eq!(s, r#"{"event":"ended","reason":"client disconnected"}"#);
        let back: SessionEvent = serde_json::from_str(&s).unwrap();
        assert!(matches!(back, SessionEvent::Ended { .. }));
    }
}
