//! The current streaming session created by /launch (or refreshed by /resume).

use std::net::IpAddr;
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct LaunchSession {
    pub app_id: u32,
    /// AES key from `rikey` (control stream / input encryption).
    pub gcm_key: [u8; 16],
    /// `rikeyid` as given.
    pub rikeyid: u32,
    /// 16-byte IV: rikeyid big-endian in the first 4 bytes, rest zero.
    pub iv: [u8; 16],
    /// From `mode=WxHxFPS` (0 if absent).
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub corever: u32,
    pub client_cert_der: Option<Vec<u8>>,
    pub client_ip: IpAddr,
    pub host_ip: IpAddr,
    /// 16 uppercase hex chars, sent as X-SS-Ping-Payload; the client echoes it in UDP pings.
    pub ping_payload: String,
    /// Sent as X-SS-Connect-Data; the client uses it as the ENet connect data.
    pub connect_data: u32,
}

pub fn new_ping_payload() -> String {
    hex::encode_upper(rand::random::<[u8; 8]>())
}

pub type SharedSession = Arc<Mutex<Option<LaunchSession>>>;

pub fn iv_from_rikeyid(id: u32) -> [u8; 16] {
    let mut iv = [0u8; 16];
    iv[..4].copy_from_slice(&id.to_be_bytes());
    iv
}

/// "1920x1080x60" -> (1920, 1080, 60)
pub fn parse_mode(s: &str) -> (u32, u32, u32) {
    let v: Vec<u32> = s.split('x').map(|p| p.parse().unwrap_or(0)).collect();
    (v.first().copied().unwrap_or(0), v.get(1).copied().unwrap_or(0), v.get(2).copied().unwrap_or(0))
}
