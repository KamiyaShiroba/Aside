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
    /// Either side; the sender closes the connection afterwards.
    Error { code: ErrorCode, message: String },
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
    }
}
