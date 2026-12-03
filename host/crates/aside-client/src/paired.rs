//! Hosts this tablet has paired with (`paired-hosts.json` in the app's data directory). The
//! fingerprint recorded at pairing is the only certificate accepted from that host afterwards.

use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PairedHost {
    pub id: String,
    pub name: String,
    pub fingerprint: String,
    /// Last known addresses (for connecting without mDNS, e.g. USB tethering).
    pub addrs: Vec<String>,
    pub port: u16,
    pub trusted: bool,
    /// Unix seconds.
    pub paired_at: u64,
}

pub struct PairedStore {
    path: PathBuf,
    hosts: Mutex<Vec<PairedHost>>,
}

impl PairedStore {
    pub fn load(path: PathBuf) -> Self {
        let hosts = std::fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        Self { path, hosts: Mutex::new(hosts) }
    }

    fn save(&self, v: &[PairedHost]) {
        match serde_json::to_string_pretty(v) {
            Ok(s) => {
                if let Err(e) = std::fs::write(&self.path, s) {
                    log::error!("saving paired hosts: {e}");
                }
            }
            Err(e) => log::error!("saving paired hosts: {e}"),
        }
    }

    pub fn list(&self) -> Vec<PairedHost> {
        self.hosts.lock().unwrap().clone()
    }

    pub fn get(&self, id: &str) -> Option<PairedHost> {
        self.hosts.lock().unwrap().iter().find(|h| h.id == id).cloned()
    }

    /// Adds or replaces (by host id).
    pub fn put(&self, h: PairedHost) {
        let mut v = self.hosts.lock().unwrap();
        v.retain(|x| x.id != h.id);
        v.push(h);
        self.save(&v);
    }

    /// Refreshes name/address after a successful connection (no-op if unchanged).
    pub fn seen(&self, id: &str, name: &str, addr: &str, port: u16) {
        let mut v = self.hosts.lock().unwrap();
        let Some(h) = v.iter_mut().find(|h| h.id == id) else { return };
        if h.name == name && h.port == port && h.addrs.first().map(String::as_str) == Some(addr) {
            return;
        }
        h.name = name.to_string();
        h.port = port;
        h.addrs.retain(|a| a != addr);
        h.addrs.insert(0, addr.to_string());
        h.addrs.truncate(4);
        self.save(&v);
    }

    pub fn remove(&self, id: &str) -> bool {
        let mut v = self.hosts.lock().unwrap();
        let before = v.len();
        v.retain(|h| h.id != id);
        let removed = v.len() != before;
        if removed {
            self.save(&v);
        }
        removed
    }
}
