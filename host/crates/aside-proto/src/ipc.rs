//! Messages between `aside-daemon` and an `aside-session` process.
//! daemon -> session: one JSON line on stdin (`SessionSpec`), then `SessionCmd` lines; closing
//! stdin asks the session to end.
//! session -> daemon: JSON lines on stdout (`SessionEvent`). Logs go to stderr.

use std::net::{IpAddr, SocketAddr};

use serde::{Deserialize, Serialize};

use crate::rtsp::StreamConfig;
use crate::session::LaunchSession;

/// First stdin line: which kind of session to run.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum SessionSpec {
    /// Moonlight-compatible session (dev only): RTSP-negotiated, ENet control.
    Gamestream(SessionStart),
    /// Aside protocol v1 session (docs/protocol-v1.md §5).
    Aside(AsideStart),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AsideStart {
    /// The tablet's IP (from the control connection) and its video port.
    pub client: SocketAddr,
    /// Address to bind the session's UDP port on.
    pub bind: IpAddr,
    pub request: crate::v1::msg::StartRequest,
    /// AES-128 session key, base64.
    pub key: String,
    #[serde(default)]
    pub input: InputOptions,
    /// Stream epoch this process sends (1 for a new session; a stream change starts a new
    /// process with the next one).
    #[serde(default = "first_epoch")]
    pub epoch: u16,
}

fn first_epoch() -> u16 {
    1
}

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
    /// The tablet draws the cursor itself (trackpad / virtual mouse mode): leave it out of the
    /// picture so it isn't shown twice.
    #[serde(default)]
    pub hide_cursor: bool,
    /// Save the PC cursor position before tablet touch/pen input and restore it on the next
    /// physical mouse movement.
    #[serde(default)]
    pub detach_touch: bool,
    /// The tablet's input-method page is open: watch focus and the caret (design §9.10).
    #[serde(default)]
    pub ime: bool,
    pub trackpad_speed: f32,
    pub pen_cursor: crate::settings::PenCursorSetting,
    #[serde(default)]
    pub pen_input: crate::settings::PenInputSetting,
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
    /// Aside session: new stream parameters (missing fields stay).
    Stream(crate::v1::msg::StreamChange),
}

impl Default for InputOptions {
    fn default() -> Self {
        Self {
            view_only: false,
            block_input: false,
            hide_cursor: false,
            detach_touch: false,
            ime: false,
            trackpad_speed: 1.0,
            pen_cursor: Default::default(),
            pen_input: Default::default(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum SessionEvent {
    ControlConnected { peer: String },
    Streaming { description: String },
    /// Aside session running with these parameters (forwarded to the tablet as `started`).
    AsideStarted(crate::v1::msg::StreamInfo),
    /// Aside session parameters changed (forwarded as `streamChanged`).
    AsideStreamChanged(crate::v1::msg::StreamInfo),
    /// The running encoder took a new bitrate (not forwarded; the tablet asked for it).
    AsideBitrate { kbps: u32 },
    /// The PC's cursor changed (only while the tablet draws the cursor itself).
    Cursor(crate::v1::msg::CursorShape),
    /// Text caret / reset for the tablet's input method (only while its page is open).
    Ime(crate::v1::msg::ImeState),
    /// The session needs a fresh process (e.g. the virtual display changed mode); it exits
    /// after sending this and the daemon starts the next epoch.
    AsideRestart { reason: String },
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
