//! Control-connection messages. JSON with a `"t"` type tag, camelCase fields.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Msg {
    /// Client -> host, first message.
    Hello {
        proto: u32,
        /// Client app version.
        app: String,
        /// Stable client id (hash of ANDROID_ID).
        device_id: String,
        device_name: String,
        #[serde(default)]
        caps: Vec<String>,
    },
    /// Host -> client, reply to `hello`.
    Welcome {
        proto: u32,
        /// Host version.
        host: String,
        host_id: String,
        host_name: String,
        /// This client (by certificate) is paired / trusted.
        paired: bool,
        trusted: bool,
        /// The PC blocks input from this client ("Block input"); the client's own view-only
        /// switch is then locked on.
        #[serde(default)]
        input_blocked: bool,
        /// This connection reaches the PC through USB tethering (design §7.2).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usb: Option<UsbInfo>,
        /// The PC itself is on Wi-Fi for this connection (M4.4: the tablet suggests a cable for
        /// the PC).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        host_wifi: bool,
        #[serde(default)]
        caps: Vec<String>,
    },
    /// Client -> host: pair with the QR secret (docs/protocol-v1.md §4.1).
    PairQr { proof: String },
    /// Client -> host: SPAKE2 message A (base64), pairing with the 6-digit code (§4.2).
    PakeStart { msg: String },
    /// Host -> client: SPAKE2 message B (base64).
    PakeReply { msg: String },
    /// Client -> host: key confirmation (hex).
    PakeConfirm { mac: String },
    /// Host -> client: pairing done. `mac` is the host's key confirmation (code pairing only).
    Paired {
        trusted: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mac: Option<String>,
    },
    /// Client -> host: start streaming (§5.1).
    Start(StartRequest),
    /// Host -> client: the session is running.
    Started(StreamInfo),
    /// Client -> host (after `welcome`, instead of `start`): take over the running session
    /// whose `started` carried this token, over this new connection (network path changed;
    /// design §6.1). The host answers `resumed`, or `error: sessionGone`.
    Resume { token: String },
    /// Host -> client: the session continues on this connection; same key and epoch.
    Resumed(StreamInfo),
    /// Host -> client: the PC's addresses (sent at start and when they change), so the tablet
    /// can move the session to a better path without waiting for discovery.
    HostAddrs { addrs: Vec<String> },
    /// Client -> host: change stream parameters mid-session (§5.4); missing fields stay.
    Stream(StreamChange),
    /// Host -> client: this device isn't trusted; the PC is asking its user to allow the
    /// connection (`started` or `error: denied` follows).
    AwaitingApproval,
    /// Host -> client: new parameters in effect; video with `epoch` starts at a keyframe.
    StreamChanged(StreamInfo),
    /// Either side: input options changed (§5.4).
    Options {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        view_only: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input_blocked: Option<bool>,
        /// Client -> host: the tablet draws the cursor itself; keep it out of the picture.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hide_cursor: Option<bool>,
        /// Client -> host: save the PC mouse position before touch/pen input and restore it on
        /// the next physical mouse movement.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detach_touch: Option<bool>,
    },
    /// Host -> client: the PC's cursor changed (shape, or shown / hidden). Sent while the
    /// tablet draws the cursor itself (`hideCursor`), so it can draw the PC's own.
    Cursor(CursorShape),
    /// Client -> host: the keyboard panel's input-method page is open (design §9.10); the
    /// host watches focus and the text caret only while it is.
    ImeActive { active: bool },
    /// Host -> client: the PC's text caret, and whether the tablet must reset its mirror
    /// buffer (focus changed, or the caret moved for another reason than Aside's typing).
    Ime(ImeState),
    /// Client -> host (after `welcome`): the user removed this PC on the tablet; forget the
    /// tablet here too. The host answers `unpaired` and closes the connection.
    Unpair,
    /// Host -> client: the pairing is gone on the PC.
    Unpaired,
    /// Client -> host: end the session.
    Stop,
    /// Host -> client: the session ended (the connection closes afterwards).
    Ended { reason: String },
    /// Either side; the sender closes the connection afterwards.
    Error { code: ErrorCode, message: String },
}

/// A connection over USB tethering, as the PC sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsbInfo {
    /// Speed the tablet's USB device runs at (480 = USB 2.0, 5000 / 10000 = USB 3.x); 0 unknown.
    pub mbps: u32,
    /// Fastest speed the device supports (faster than `mbps`: the cable or PC port holds it back).
    pub capable_mbps: u32,
}

/// The PC's cursor image (protocol §5.4 `cursor`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CursorShape {
    /// False while Windows hides the cursor (e.g. typing, games).
    pub visible: bool,
    /// Image size in PC pixels; hotspot inside it.
    pub width: u32,
    pub height: u32,
    pub hot_x: u32,
    pub hot_y: u32,
    /// Premultiplied RGBA, row by row, base64. Empty: same image as before.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub rgba: String,
}

/// Text caret on the PC (protocol §5.5 `ime`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImeState {
    /// The tablet drops its mirror buffer and any composition.
    #[serde(default)]
    pub reset: bool,
    /// Caret rectangle normalised to the video frame (x, y, width, height, 0..1); None when
    /// there is no caret or it is not on the streamed display.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caret: Option<[f32; 4]>,
    /// The focused control is a password box: the tablet's keyboard should not learn it.
    #[serde(default)]
    pub password: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ErrorCode {
    ProtoUnsupported,
    NotPaired,
    BadRequest,
    Busy,
    BadSecret,
    BadCode,
    PairingClosed,
    /// The user refused the connection on the PC.
    Denied,
    UnsupportedCodec,
    /// `resume`: no session with that token (ended, or the PC restarted).
    SessionGone,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartRequest {
    /// Receive cap (normally the tablet's native resolution).
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    /// Hardware decoders, preferred first: "hevc", "h264", "av1".
    pub codecs: Vec<String>,
    /// Client's local UDP port for video.
    pub udp_port: u16,
    #[serde(default)]
    pub view_only: bool,
    /// The tablet decodes HEVC Main10 and wants it (fewer colour bands).
    #[serde(default)]
    pub ten_bit: bool,
    /// Rotate the virtual display to this orientation first (0 / 90 / 180 / 270, Windows'
    /// display orientation); None = leave it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orientation: Option<u32>,
    /// Probe the path first (M4.3): before the video, the session sends a 0.4 s burst at this
    /// rate (kbps); the tablet measures what arrives and picks a starting bitrate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe_kbps: Option<u32>,
    /// The tablet can show HDR10 (M5.1): its screen does and its HEVC decoder has Main10 HDR10.
    /// The PC streams HDR10 while Windows HDR is on for the virtual display.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hdr: Option<HdrCaps>,
}

/// The tablet screen's HDR luminance (Android `Display.HdrCapabilities`), nits.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HdrCaps {
    pub max_nits: f32,
    #[serde(default)]
    pub max_avg_nits: f32,
    #[serde(default)]
    pub min_nits: f32,
}

/// HDR10 stream metadata (M5.1): the luminance Windows renders the virtual display for, also in
/// the bitstream's SEI. The tablet hands it to its decoder (`hdr-static-info`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HdrInfo {
    /// Mastering display peak and black, nits.
    pub max_nits: u32,
    pub min_nits: f32,
    /// Content light level: brightest pixel and brightest frame average, nits.
    pub max_cll: u32,
    pub max_fall: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamInfo {
    /// Encoded size.
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub codec: String,
    /// Host session's UDP port (feedback goes there).
    pub udp_port: u16,
    /// Host session's UDP port for input (its own socket, like Moonlight's separate control
    /// channel: input sharing the video socket disturbed the video). 0 = use `udp_port`.
    #[serde(default)]
    pub input_port: u16,
    /// AES-128-GCM session key, base64.
    pub key: String,
    pub epoch: u16,
    /// 8 or 10 (HEVC Main10). Colour is BT.709 SDR unless `hdr`; `fullRange` false = limited (16-235).
    #[serde(default = "eight")]
    pub bit_depth: u8,
    #[serde(default)]
    pub full_range: bool,
    /// Set: the stream is HDR10 (BT.2020, PQ, 10-bit, limited range).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hdr: Option<HdrInfo>,
    /// Resume token (only in `started`; send it in `resume` to take the session over from
    /// another connection). Secret: travels over TLS only.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub resume: String,
}

fn eight() -> u8 {
    8
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamChange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fps: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate_kbps: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ten_bit: Option<bool>,
    /// Rotate the virtual display (0 / 90 / 180 / 270); comes with the matching cap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orientation: Option<u32>,
    /// Set when the tablet's adaptation lowered the bitrate (M4.3): `loss` or `delay`. The PC
    /// shows a notice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// What the tablet received at the time, kbps (with `reason`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured_kbps: Option<u32>,
    /// Alone: send a probe burst at this rate now, alongside the video (M4.3 recovery: is there
    /// room to go back up?).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe_kbps: Option<u32>,
    /// With `probe_kbps`: how long the burst lasts, ms (default 400).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe_ms: Option<u32>,
}

impl StreamChange {
    /// Only the bitrate changes: the running encoder takes it, no new session process.
    pub fn bitrate_only(&self) -> bool {
        self.bitrate_kbps.is_some() && self.width.is_none() && self.height.is_none() && self.fps.is_none() && self.ten_bit.is_none() && self.orientation.is_none()
    }

    /// Only a probe request: the running session sends the burst.
    pub fn probe_only(&self) -> bool {
        self.probe_kbps.is_some() && self.bitrate_kbps.is_none() && self.width.is_none() && self.height.is_none() && self.fps.is_none() && self.ten_bit.is_none() && self.orientation.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_shape() {
        let m = Msg::Hello { proto: 1, app: "0.1.0".into(), device_id: "d".into(), device_name: "Pad".into(), caps: vec![] };
        let s = serde_json::to_string(&m).unwrap();
        assert_eq!(s, r#"{"t":"hello","proto":1,"app":"0.1.0","deviceId":"d","deviceName":"Pad","caps":[]}"#);
        let e: Msg = serde_json::from_str(r#"{"t":"error","code":"protoUnsupported","message":"x"}"#).unwrap();
        assert_eq!(e, Msg::Error { code: ErrorCode::ProtoUnsupported, message: "x".into() });
        let st = Msg::Start(StartRequest { width: 3200, height: 2136, fps: 120, bitrate_kbps: 60000, codecs: vec!["hevc".into()], udp_port: 5000, view_only: false, ten_bit: false, orientation: None, probe_kbps: None, hdr: None });
        let s = serde_json::to_string(&st).unwrap();
        assert!(s.starts_with(r#"{"t":"start","width":3200"#), "{s}");
        assert_eq!(serde_json::from_str::<Msg>(&s).unwrap(), st);
        assert_eq!(serde_json::to_string(&Msg::Stop).unwrap(), r#"{"t":"stop"}"#);
        let c: Msg = serde_json::from_str(r#"{"t":"stream","fps":60}"#).unwrap();
        assert_eq!(c, Msg::Stream(StreamChange { fps: Some(60), ..Default::default() }));
    }
}
