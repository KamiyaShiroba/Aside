//! Pairing (docs/protocol-v1.md §4): one-time QR secret or 6-digit code with SPAKE2.
//! Pure helpers shared by host and client; the host keeps one [`PairingWindow`] open at a time.

use std::time::{Duration, Instant};

use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use hmac::{Hmac, Mac};
use rand::{Rng, RngCore};
use sha2::Sha256;
use spake2::{Ed25519Group, Identity, Password, Spake2};

type HmacSha256 = Hmac<Sha256>;

/// How long a QR code / pairing code stays valid.
pub const WINDOW_LIFETIME: Duration = Duration::from_secs(5 * 60);
/// Wrong codes allowed before the code is void.
pub const MAX_CODE_ATTEMPTS: u8 = 5;

const QR_LABEL: &[u8] = b"aside-pair-qr-v1";
const PAKE_LABEL: &[u8] = b"aside-pake-v1";
const ID_CLIENT: &[u8] = b"aside-client";
const ID_HOST: &[u8] = b"aside-host";

fn hmac(key: &[u8], parts: &[&[u8]]) -> Vec<u8> {
    let mut m = HmacSha256::new_from_slice(key).expect("hmac accepts any key length");
    for p in parts {
        m.update(p);
    }
    m.finalize().into_bytes().to_vec()
}

fn eq_ct(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Proof that the client saw the QR code, bound to both certificates (fingerprints as hex).
pub fn qr_proof(secret: &[u8], client_fp: &str, host_fp: &str) -> String {
    hex::encode(hmac(secret, &[QR_LABEL, client_fp.as_bytes(), host_fp.as_bytes()]))
}

/// The credentials a host shows while its "add device" window is open.
pub struct PairingWindow {
    pub secret: [u8; 16],
    pub code: String,
    pub expires: Instant,
    attempts_left: u8,
}

impl PairingWindow {
    pub fn new() -> Self {
        let mut rng = rand::thread_rng();
        let mut secret = [0u8; 16];
        rng.fill_bytes(&mut secret);
        Self { secret, code: format!("{:06}", rng.gen_range(0..1_000_000u32)), expires: Instant::now() + WINDOW_LIFETIME, attempts_left: MAX_CODE_ATTEMPTS }
    }

    pub fn expired(&self) -> bool {
        Instant::now() >= self.expires
    }

    /// The code is void after too many wrong guesses (the QR secret stays usable).
    pub fn code_usable(&self) -> bool {
        self.attempts_left > 0 && !self.expired()
    }

    /// Records a wrong code; returns the attempts left.
    pub fn code_failed(&mut self) -> u8 {
        self.attempts_left = self.attempts_left.saturating_sub(1);
        self.attempts_left
    }

    pub fn check_qr(&self, proof: &str, client_fp: &str, host_fp: &str) -> bool {
        !self.expired() && eq_ct(qr_proof(&self.secret, client_fp, host_fp).as_bytes(), proof.as_bytes())
    }
}

impl Default for PairingWindow {
    fn default() -> Self {
        Self::new()
    }
}

/// Contents of the pairing QR code.
#[derive(Clone, Debug, PartialEq)]
pub struct QrPayload {
    pub host_id: String,
    pub name: String,
    pub addrs: Vec<std::net::IpAddr>,
    pub port: u16,
    pub fingerprint: String,
    pub secret: Vec<u8>,
}

impl QrPayload {
    pub fn to_uri(&self) -> String {
        let addrs = self.addrs.iter().map(|a| a.to_string()).collect::<Vec<_>>().join(",");
        format!(
            "aside://pair?v=1&id={}&n={}&a={}&p={}&fp={}&k={}",
            url::form_urlencoded::byte_serialize(self.host_id.as_bytes()).collect::<String>(),
            url::form_urlencoded::byte_serialize(self.name.as_bytes()).collect::<String>(),
            addrs,
            self.port,
            self.fingerprint,
            URL_SAFE_NO_PAD.encode(&self.secret)
        )
    }

    pub fn parse(uri: &str) -> Option<Self> {
        let u = url::Url::parse(uri).ok()?;
        if u.scheme() != "aside" || u.host_str() != Some("pair") {
            return None;
        }
        let q: std::collections::HashMap<String, String> = u.query_pairs().into_owned().collect();
        if q.get("v").map(String::as_str) != Some("1") {
            return None;
        }
        let fingerprint = q.get("fp")?.to_ascii_lowercase();
        if fingerprint.len() != 64 || !fingerprint.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        Some(Self {
            host_id: q.get("id").cloned().unwrap_or_default(),
            name: q.get("n").cloned().unwrap_or_default(),
            addrs: q.get("a")?.split(',').filter_map(|a| a.parse().ok()).collect(),
            port: q.get("p")?.parse().ok()?,
            fingerprint,
            secret: URL_SAFE_NO_PAD.decode(q.get("k")?).ok().filter(|k| k.len() >= 16)?,
        })
    }
}

/// One side of a code pairing. Messages are base64 on the wire.
pub struct Pake {
    state: Option<Spake2<Ed25519Group>>,
    pub outbound: Vec<u8>,
}

impl Pake {
    pub fn client(code: &str) -> Self {
        let (state, outbound) = Spake2::<Ed25519Group>::start_a(&Password::new(code.as_bytes()), &Identity::new(ID_CLIENT), &Identity::new(ID_HOST));
        Self { state: Some(state), outbound }
    }

    pub fn host(code: &str) -> Self {
        let (state, outbound) = Spake2::<Ed25519Group>::start_b(&Password::new(code.as_bytes()), &Identity::new(ID_CLIENT), &Identity::new(ID_HOST));
        Self { state: Some(state), outbound }
    }

    pub fn outbound_b64(&self) -> String {
        STANDARD.encode(&self.outbound)
    }

    /// Shared key from the peer's message.
    pub fn finish(&mut self, inbound_b64: &str) -> Option<Vec<u8>> {
        let inbound = STANDARD.decode(inbound_b64).ok()?;
        self.state.take()?.finish(&inbound).ok()
    }
}

/// Key confirmation MACs (hex) for a code pairing; `msg_a`/`msg_b` are the base64 messages.
pub struct Confirm {
    pub client: String,
    pub host: String,
}

pub fn confirm(key: &[u8], client_fp: &str, host_fp: &str, msg_a: &str, msg_b: &str) -> Confirm {
    let t: [&[u8]; 5] = [PAKE_LABEL, client_fp.as_bytes(), host_fp.as_bytes(), msg_a.as_bytes(), msg_b.as_bytes()];
    let with = |role: &[u8]| {
        let mut parts = vec![role];
        parts.extend_from_slice(&t);
        hex::encode(hmac(key, &parts))
    };
    Confirm { client: with(b"client"), host: with(b"host") }
}

pub fn macs_equal(a: &str, b: &str) -> bool {
    eq_ct(a.as_bytes(), b.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_roundtrip_and_proof() {
        let w = PairingWindow::new();
        assert_eq!(w.code.len(), 6);
        let p = QrPayload { host_id: "H-1".into(), name: "OMEN 10".into(), addrs: vec!["192.168.5.31".parse().unwrap()], port: 47150, fingerprint: "ab".repeat(32), secret: w.secret.to_vec() };
        let uri = p.to_uri();
        assert!(uri.starts_with("aside://pair?v=1&"), "{uri}");
        assert_eq!(QrPayload::parse(&uri).unwrap(), p);
        assert!(QrPayload::parse("https://example.com").is_none());
        let proof = qr_proof(&w.secret, "c", &p.fingerprint);
        assert!(w.check_qr(&proof, "c", &p.fingerprint));
        assert!(!w.check_qr(&proof, "other-client", &p.fingerprint), "bound to the client certificate");
    }

    #[test]
    fn pake_agrees_only_with_the_same_code() {
        let (mut a, mut b) = (Pake::client("123456"), Pake::host("123456"));
        let (ma, mb) = (a.outbound_b64(), b.outbound_b64());
        let (ka, kb) = (a.finish(&mb).unwrap(), b.finish(&ma).unwrap());
        assert_eq!(ka, kb);
        let (ca, cb) = (confirm(&ka, "c", "h", &ma, &mb), confirm(&kb, "c", "h", &ma, &mb));
        assert!(macs_equal(&ca.client, &cb.client) && macs_equal(&ca.host, &cb.host));

        let (mut a, mut b) = (Pake::client("123456"), Pake::host("654321"));
        let (ma, mb) = (a.outbound_b64(), b.outbound_b64());
        let (ka, kb) = (a.finish(&mb).unwrap(), b.finish(&ma).unwrap());
        assert!(!macs_equal(&confirm(&ka, "c", "h", &ma, &mb).client, &confirm(&kb, "c", "h", &ma, &mb).client));
    }

    #[test]
    fn code_attempts_run_out() {
        let mut w = PairingWindow::new();
        for left in (0..MAX_CODE_ATTEMPTS).rev() {
            assert!(w.code_usable());
            assert_eq!(w.code_failed(), left);
        }
        assert!(!w.code_usable());
    }
}
