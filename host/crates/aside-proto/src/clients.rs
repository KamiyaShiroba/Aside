//! Paired-client store (persisted as JSON).

use std::path::PathBuf;
use std::sync::Mutex;

use anyhow::Result;
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
pub struct PairedClient {
    pub name: String,
    pub unique_id: String,
    pub cert_pem: String,
    /// DER of the client certificate, hex (used to match TLS client certs).
    pub cert_der_hex: String,
    pub paired_at: String,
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

    pub fn list(&self) -> Vec<PairedClient> {
        self.clients.lock().unwrap().clone()
    }
}
