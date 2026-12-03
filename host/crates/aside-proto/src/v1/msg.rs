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
        #[serde(default)]
        caps: Vec<String>,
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
