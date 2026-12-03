//! Aside protocol v1 (docs/protocol-v1.md): shared by the host (aside-daemon) and the Android
//! client (aside-client). Discovery over mDNS `_aside._tcp`, one TLS 1.3 control connection with
//! mutual certificates, length-prefixed JSON messages.

pub mod client;
pub mod discovery;
pub mod frame;
pub mod identity;
pub mod media;
pub mod msg;
pub mod pairing;
pub mod server;
pub mod tls;

pub use msg::Msg;

/// Protocol major version. Different majors refuse each other with `protoUnsupported`.
pub const PROTO: u32 = 1;
/// Default control port (TCP); the advertised port wins if this one is taken.
pub const DEFAULT_PORT: u16 = 47150;
pub const SERVICE_TYPE: &str = "_aside._tcp.local.";

/// SHA-256 of a DER certificate, lowercase hex (64 chars).
pub fn fingerprint(cert_der: &[u8]) -> String {
    hex::encode(crate::pairing::sha256(&[cert_der]))
}
