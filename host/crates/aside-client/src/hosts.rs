//! Hosts on the network: mDNS discovery + a handshake probe of each one (who it is, whether we
//! are paired). The UI reads a snapshot as JSON.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Mutex;

use aside_proto::v1::client::probe;
use aside_proto::v1::discovery::{browse, Event, Found};
use serde::Serialize;

use crate::Core;

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum Status {
    /// Handshake in progress.
    Probing,
    /// Handshake done; `paired` / `trusted` are valid.
    Ready,
    /// Unreachable, wrong fingerprint, or refused (see `error`).
    Failed,
}

/// What the UI shows for one host.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostView {
    pub id: String,
    pub name: String,
    pub addr: String,
    pub port: u16,
    pub fingerprint: String,
    pub status: Status,
    pub paired: bool,
    pub trusted: bool,
    pub host_version: String,
    /// Protocol major advertised by the host (UI says "update" when it differs).
    pub proto: u32,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct Hosts {
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    /// Keyed by mDNS full name.
    hosts: BTreeMap<String, HostView>,
    /// Addresses already probed per host.
    tried: BTreeMap<String, std::collections::HashSet<std::net::IpAddr>>,
    browser: Option<mdns_sd_handle::Browser>,
}

/// Keeps the browsing daemon alive; dropping it stops discovery.
mod mdns_sd_handle {
    pub struct Browser(pub aside_proto::v1::discovery::Daemon);
}

impl Hosts {
    pub fn start(&self, core: &'static Core) {
        let mut inner = self.inner.lock().unwrap();
        if inner.browser.is_some() {
            return;
        }
        let (daemon, rx) = match browse() {
            Ok(x) => x,
            Err(e) => {
                log::error!("mDNS browse failed: {e:#}");
                return;
            }
        };
        inner.browser = Some(mdns_sd_handle::Browser(daemon));
        log::info!("discovery started");
        std::thread::Builder::new()
            .name("aside-hosts".into())
            .spawn(move || {
                while let Ok(ev) = rx.recv() {
                    match ev {
                        Event::Found(f) => core.hosts.found(core, f),
                        Event::Lost { key } => {
                            log::info!("host gone: {key}");
                            let mut inner = core.hosts.inner.lock().unwrap();
                            inner.hosts.remove(&key);
                            inner.tried.remove(&key);
                        }
                    }
                }
            })
            .ok();
    }

    /// Stops discovery and forgets what was seen (the list is rebuilt on the next start).
    pub fn stop(&self) {
        let mut inner = self.inner.lock().unwrap();
        if let Some(b) = inner.browser.take() {
            let _ = b.0.shutdown();
            log::info!("discovery stopped");
        }
        inner.hosts.clear();
        inner.tried.clear();
    }

    pub fn json(&self) -> String {
        let inner = self.inner.lock().unwrap();
        let list: Vec<&HostView> = inner.hosts.values().collect();
        serde_json::to_string(&list).unwrap_or_else(|_| "[]".into())
    }

    fn found(&self, core: &'static Core, f: Found) {
        log::info!("found {} ({:?}:{}, proto {})", f.name, f.addrs, f.port, f.proto);
        let view = HostView {
            id: f.id.clone(),
            name: f.name.clone(),
            addr: f.addrs.first().map(|a| a.to_string()).unwrap_or_default(),
            port: f.port,
            fingerprint: f.fingerprint.clone(),
            status: Status::Probing,
            paired: false,
            trusted: false,
            host_version: String::new(),
            proto: f.proto,
            error: None,
        };
        // Addresses this announcement adds; only those get probed (a host is often announced first
        // with IPv6 only and moments later with its IPv4 address).
        let new_addrs: Vec<std::net::IpAddr> = {
            let mut inner = self.inner.lock().unwrap();
            inner.tried.entry(f.key.clone()).or_default();
            let same_host = inner.hosts.get(&f.key).is_some_and(|old| old.fingerprint == f.fingerprint && old.port == f.port);
            let seen = inner.tried.get_mut(&f.key).unwrap();
            if !same_host {
                seen.clear();
            }
            let fresh: Vec<_> = f.addrs.iter().copied().filter(|a| !seen.contains(a)).collect();
            seen.extend(fresh.iter().copied());
            let ready = inner.hosts.get(&f.key).is_some_and(|h| h.status == Status::Ready);
            if same_host && (fresh.is_empty() || ready) {
                return;
            }
            if !same_host || inner.hosts.get(&f.key).map(|h| h.status == Status::Failed).unwrap_or(true) {
                inner.hosts.insert(f.key.clone(), view);
            }
            fresh
        };
        if f.proto != aside_proto::v1::PROTO {
            self.update(&f.key, |h| {
                h.status = Status::Failed;
                h.error = Some(format!("protocol {}", f.proto));
            });
            return;
        }
        core.runtime.spawn(async move {
            let mut last_err = None;
            // IPv4 first: the host listens on IPv4, and LAN / USB tethering use it.
            // IPv6 only when the host announced no IPv4 at all (it currently listens on IPv4).
            let mut addrs = new_addrs;
            if f.addrs.iter().any(|a| a.is_ipv4()) {
                addrs.retain(|a| a.is_ipv4());
            }
            if addrs.is_empty() {
                return;
            }
            for ip in &addrs {
                match probe(SocketAddr::new(*ip, f.port), &f.fingerprint, &core.identity, &core.hello).await {
                    Ok(w) => {
                        log::info!("{}: paired {} trusted {} (host {})", w.host_name, w.paired, w.trusted, w.host_version);
                        core.hosts.update(&f.key, |h| {
                            h.status = Status::Ready;
                            h.addr = ip.to_string();
                            h.name = w.host_name.clone();
                            h.paired = w.paired;
                            h.trusted = w.trusted;
                            h.host_version = w.host_version.clone();
                            h.error = None;
                        });
                        return;
                    }
                    Err(e) => {
                        log::warn!("{}: probe via {ip} failed: {e:#}", f.name);
                        last_err = Some(format!("{e:#}"));
                    }
                }
            }
            core.hosts.update(&f.key, |h| {
                // Another address may have succeeded meanwhile.
                if h.status == Status::Ready {
                    return;
                }
                h.status = Status::Failed;
                h.error = last_err.or_else(|| Some("no address".into()));
            });
        });
    }

    fn update(&self, key: &str, f: impl FnOnce(&mut HostView)) {
        if let Some(h) = self.inner.lock().unwrap().hosts.get_mut(key) {
            f(h);
        }
    }
}
