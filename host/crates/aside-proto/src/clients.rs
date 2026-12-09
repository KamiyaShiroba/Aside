//! Paired-client store (persisted as JSON).

use std::path::PathBuf;
use std::sync::Mutex;

use anyhow::Result;
use serde::{Deserialize, Serialize};

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PairedClient {
    pub name: String,
    pub unique_id: String,
    pub cert_pem: String,
    /// DER of the client certificate, hex (used to match TLS client certs; also the client's id).
    pub cert_der_hex: String,
    pub paired_at: String,
    /// Trusted devices connect without asking (design §11.2). Pairing happens in person
    /// (PIN / QR), so new pairings are trusted; the user can revoke it later.
    #[serde(default = "default_true")]
    pub trusted: bool,
    /// Set on the PC: input from this device is ignored, whatever the device asks for.
    /// (Was `view_only` before the tablet got its own view-only switch.)
    #[serde(default, alias = "view_only")]
    pub block_input: bool,
    /// The tablet said it shows HDR10 when it last connected (M5.1): the settings app then
    /// offers the virtual display's HDR switch.
    #[serde(default)]
    pub hdr: bool,
}

impl PairedClient {
    /// Short stable id for menus and logs.
    pub fn short_id(&self) -> String {
        crate::pairing::sha256(&[self.cert_der_hex.as_bytes()]).iter().take(4).map(|b| format!("{b:02x}")).collect()
    }
}

pub struct ClientStore {
    path: PathBuf,
    clients: Mutex<Vec<PairedClient>>,
}

impl ClientStore {
    pub fn load(path: PathBuf) -> Result<Self> {
        let clients = match std::fs::read_to_string(&path) {
            Ok(s) => serde_json::from_str(&s)?,
            Err(_) => Vec::new(),
        };
        Ok(Self { path, clients: Mutex::new(clients) })
    }

    fn save(&self, v: &[PairedClient]) -> Result<()> {
        std::fs::write(&self.path, serde_json::to_string_pretty(v)?)?;
        Ok(())
    }

    pub fn add(&self, c: PairedClient) -> Result<()> {
        let mut v = self.clients.lock().unwrap();
        v.retain(|x| x.cert_der_hex != c.cert_der_hex);
        v.push(c);
        self.save(&v)
    }

    pub fn is_paired_cert(&self, der: &[u8]) -> Option<PairedClient> {
        let h = hex::encode(der);
        self.clients.lock().unwrap().iter().find(|c| c.cert_der_hex == h).cloned()
    }

    pub fn remove_by_unique_id(&self, unique_id: &str) -> Result<usize> {
        let mut v = self.clients.lock().unwrap();
        let before = v.len();
        v.retain(|c| c.unique_id != unique_id);
        let n = before - v.len();
        self.save(&v)?;
        Ok(n)
    }

    /// Removes a pairing (the device must pair again).
    pub fn unpair(&self, cert_der_hex: &str) -> Result<bool> {
        let mut v = self.clients.lock().unwrap();
        let before = v.len();
        v.retain(|c| c.cert_der_hex != cert_der_hex);
        let removed = v.len() != before;
        self.save(&v)?;
        Ok(removed)
    }

    pub fn set_trusted(&self, cert_der_hex: &str, trusted: bool) -> Result<bool> {
        let mut v = self.clients.lock().unwrap();
        let Some(c) = v.iter_mut().find(|c| c.cert_der_hex == cert_der_hex) else { return Ok(false) };
        c.trusted = trusted;
        self.save(&v)?;
        Ok(true)
    }

    /// Records whether the device shows HDR; writes only when it changed.
    pub fn set_hdr(&self, cert_der_hex: &str, hdr: bool) -> Result<bool> {
        let mut v = self.clients.lock().unwrap();
        let Some(c) = v.iter_mut().find(|c| c.cert_der_hex == cert_der_hex) else { return Ok(false) };
        if c.hdr != hdr {
            c.hdr = hdr;
            self.save(&v)?;
        }
        Ok(true)
    }

    pub fn set_block_input(&self, cert_der_hex: &str, block_input: bool) -> Result<bool> {
        let mut v = self.clients.lock().unwrap();
        let Some(c) = v.iter_mut().find(|c| c.cert_der_hex == cert_der_hex) else { return Ok(false) };
        c.block_input = block_input;
        self.save(&v)?;
        Ok(true)
    }

    pub fn list(&self) -> Vec<PairedClient> {
        self.clients.lock().unwrap().clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_files_default_to_trusted_and_trust_can_change() {
        let dir = std::env::temp_dir().join(format!("aside-clients-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("paired.json");
        // A file written before the `trusted` field existed.
        std::fs::write(&p, r#"[{"name":"roth@1.2.3.4","unique_id":"0123456789ABCDEF","cert_pem":"x","cert_der_hex":"abcd","paired_at":"t"}]"#).unwrap();
        let s = ClientStore::load(p.clone()).unwrap();
        assert!(s.list()[0].trusted);
        assert!(s.set_trusted("abcd", false).unwrap());
        let s2 = ClientStore::load(p.clone()).unwrap();
        assert!(!s2.list()[0].trusted, "persisted");
        assert!(s2.unpair("abcd").unwrap());
        assert!(ClientStore::load(p).unwrap().list().is_empty());
    }
}
