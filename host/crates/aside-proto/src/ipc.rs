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
