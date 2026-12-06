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
    /// The PC blocks input from this tablet (its "View only" switch is locked on).
    pub input_blocked: bool,
    pub host_version: String,
    /// Protocol major advertised by the host (UI says "update" when it differs).
    pub proto: u32,
    pub error: Option<String>,
    /// Seen on the network now (offline entries come from the paired list).
    pub online: bool,
    /// Paired from this tablet's point of view (stored fingerprint).
    pub known: bool,
    /// `addr` is reached over USB tethering (filled in when the list is read).
    pub usb: bool,
}

#[derive(Default)]
pub struct Hosts {
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    /// Keyed by mDNS full name.
    hosts: BTreeMap<String, HostView>,
    /// Every address announced per host (refresh picks the best one that answers).
    addrs: BTreeMap<String, Vec<std::net::IpAddr>>,
    /// Addresses already probed per host.
    tried: BTreeMap<String, std::collections::HashSet<std::net::IpAddr>>,
    /// Consecutive failed re-probes per host.
    misses: BTreeMap<String, u32>,
    browser: Option<mdns_sd_handle::Browser>,
    /// Bumped on every start/stop so an old refresh loop knows to exit.
    generation: u64,
}

/// How often hosts in the list are re-checked (pairing revoked, PC gone, PC back).
const REFRESH: std::time::Duration = std::time::Duration::from_secs(4);
/// Failed re-checks in a row before a host counts as offline.
const OFFLINE_AFTER: u32 = 2;

/// Keeps the browsing daemon alive; dropping it stops discovery.
mod mdns_sd_handle {
    pub struct Browser(pub std::sync::Arc<aside_proto::v1::discovery::Browser>);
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
        let daemon = std::sync::Arc::new(daemon);
        inner.browser = Some(mdns_sd_handle::Browser(daemon.clone()));
        inner.generation += 1;
        let generation = inner.generation;
        log::info!("discovery started");
        core.runtime.spawn(refresh_loop(core, generation));
        core.runtime.spawn(requery_loop(core, generation, daemon));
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
                            inner.addrs.remove(&key);
                            inner.tried.remove(&key);
                            inner.misses.remove(&key);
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
            b.0.shutdown();
            log::info!("discovery stopped");
        }
        inner.hosts.clear();
        inner.addrs.clear();
        inner.tried.clear();
        inner.misses.clear();
        inner.generation += 1;
    }

    /// Online hosts, then paired hosts that are not on the network right now.
    pub fn json(&self, paired: &crate::paired::PairedStore) -> String {
        let inner = self.inner.lock().unwrap();
        // Unpaired hosts that stopped answering just disappear; paired ones show as offline.
        let mut list: Vec<HostView> = Vec::new();
        for h in inner.hosts.values().filter(|h| h.online || h.known) {
            let mut h = h.clone();
            h.usb = h.online && h.addr.parse().is_ok_and(crate::net::on_usb);
            let h = &h;
            // Same PC under two keys (shouldn't happen, but never show it twice): keep the online one.
            match list.iter_mut().find(|x| x.id == h.id) {
                Some(x) if !x.online && h.online => *x = h.clone(),
                Some(_) => {}
                None => list.push(h.clone()),
            }
        }
        for p in paired.list() {
            if list.iter().any(|h| h.id == p.id) {
                continue;
            }
            list.push(HostView {
                id: p.id,
                name: p.name,
                addr: p.addrs.first().cloned().unwrap_or_default(),
                port: p.port,
                fingerprint: p.fingerprint,
                status: Status::Failed,
                paired: true,
                trusted: p.trusted,
                input_blocked: false,
                host_version: String::new(),
                proto: aside_proto::v1::PROTO,
                error: None,
                online: false,
                known: true,
                usb: false,
            });
        }
        serde_json::to_string(&list).unwrap_or_else(|_| "[]".into())
    }

    /// The online host with this id: (address, port, advertised fingerprint).
    pub fn online(&self, id: &str) -> Option<(SocketAddr, String, String)> {
        let inner = self.inner.lock().unwrap();
        let h = inner.hosts.values().find(|h| h.id == id)?;
        Some((SocketAddr::new(h.addr.parse().ok()?, h.port), h.fingerprint.clone(), h.name.clone()))
    }

    /// After "Remove" on the tablet: no longer paired here (whatever the PC said last).
    pub fn forget(&self, id: &str) {
        let mut inner = self.inner.lock().unwrap();
        for h in inner.hosts.values_mut().filter(|h| h.id == id) {
            h.paired = false;
            h.known = false;
            h.trusted = false;
            h.error = None;
        }
    }

    /// After pairing: show the host as paired without waiting for a new probe.
    pub fn mark_paired(&self, id: &str, trusted: bool) {
        let mut inner = self.inner.lock().unwrap();
        for h in inner.hosts.values_mut().filter(|h| h.id == id) {
            h.paired = true;
            h.known = true;
            h.trusted = trusted;
            h.status = Status::Ready;
            h.error = None;
        }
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
            input_blocked: false,
            host_version: String::new(),
            proto: f.proto,
            error: None,
            online: true,
            known: core.paired.get(&f.id).is_some(),
            usb: false,
        };
        // Paired hosts must present the certificate recorded at pairing, whatever mDNS says.
        let pinned = core.paired.get(&f.id).map(|p| p.fingerprint);
        // Addresses this announcement adds; only those get probed (a host is often announced first
        // with IPv6 only and moments later with its IPv4 address).
        let new_addrs: Vec<std::net::IpAddr> = {
            let mut inner = self.inner.lock().unwrap();
            // One entry per host: drop any other key for the same PC (an entry made from the saved
            // address by pull-to-refresh, or an older mDNS instance name).
            inner.hosts.retain(|k, h| *k == f.key || h.id != f.id);
            inner.tried.entry(f.key.clone()).or_default();
            let same_host = inner.hosts.get(&f.key).is_some_and(|old| old.fingerprint == f.fingerprint && old.port == f.port);
            let seen = inner.tried.get_mut(&f.key).unwrap();
            if !same_host {
                seen.clear();
            }
            let fresh: Vec<_> = f.addrs.iter().copied().filter(|a| !seen.contains(a)).collect();
            seen.extend(fresh.iter().copied());
            let all = inner.addrs.entry(f.key.clone()).or_default();
            if !same_host {
                all.clear();
            }
            for a in &fresh {
                if !all.contains(a) {
                    all.push(*a);
                }
            }
            let ready = inner.hosts.get(&f.key).is_some_and(|h| h.status == Status::Ready);
            // Already reachable: only a new USB-tethering address is worth a probe (switch to the
            // cable once tethering comes up).
            if same_host && (fresh.is_empty() || (ready && !fresh.iter().any(|a| crate::net::on_usb(*a)))) {
                return;
            }
            if !same_host || inner.hosts.get(&f.key).map(|h| h.status == Status::Failed).unwrap_or(true) {
                inner.hosts.insert(f.key.clone(), view);
            }
            fresh
        };
        if let Some(fp) = &pinned {
            if *fp != f.fingerprint {
                log::warn!("{}: advertised certificate differs from the one paired with", f.name);
                self.update(&f.key, |h| {
                    h.status = Status::Failed;
                    h.error = Some("certificateChanged".into());
                });
                return;
            }
        }
        if f.proto != aside_proto::v1::PROTO {
            self.update(&f.key, |h| {
                h.status = Status::Failed;
                h.error = Some(format!("protocol {}", f.proto));
            });
            return;
        }
        core.runtime.spawn(async move {
            let mut last_err = None;
            // USB tethering first, then IPv4 (the host listens on IPv4). IPv6 only when the host
            // announced no IPv4 at all.
            let mut addrs = crate::net::order(&new_addrs, None);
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
                        if pinned.is_some() {
                            core.paired.seen(&w.host_id, &w.host_name, &ip.to_string(), f.port);
                        }
                        core.hosts.update(&f.key, |h| {
                            // A Wi-Fi probe finishing after the USB one: keep the cable.
                            if h.status == Status::Ready && h.addr.parse().is_ok_and(crate::net::on_usb) && !crate::net::on_usb(*ip) {
                                return;
                            }
                            h.status = Status::Ready;
                            h.addr = ip.to_string();
                            h.name = w.host_name.clone();
                            // Paired only if both sides still are ("Remove" on the tablet
                            // drops it here even when the PC couldn't be told).
                            h.known = core.paired.get(&h.id).is_some();
                            h.paired = w.paired && h.known;
                            h.trusted = w.trusted;
                            h.input_blocked = w.input_blocked;
                            h.host_version = w.host_version.clone();
                            // Known here but not on the PC any more: unpaired over there.
                            h.error = if h.known && !w.paired { Some("unpairedByHost".into()) } else { None };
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

/// How often the network is asked again for PCs when nothing changed.
const REQUERY: std::time::Duration = std::time::Duration::from_secs(10);

/// Asks the network for PCs again when our addresses change (Wi-Fi joined, USB tethering on)
/// and every REQUERY, so a PC shows up on a new path within about a second.
async fn requery_loop(core: &'static Core, generation: u64, browser: std::sync::Arc<aside_proto::v1::discovery::Browser>) {
    let mut last = local_ips();
    let mut last_query = std::time::Instant::now();
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        if core.hosts.inner.lock().unwrap().generation != generation {
            return;
        }
        let now = local_ips();
        let changed = now != last;
        if changed || last_query.elapsed() >= REQUERY {
            if changed {
                log::info!("local addresses changed, asking for PCs again");
                // The new interface may need a moment before multicast goes out on it.
                let b = browser.clone();
                core.runtime.spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
                    let _ = b.requery();
                });
            }
            if let Err(e) = browser.requery() {
                log::warn!("mDNS requery failed: {e:#}");
            }
            last = now;
            last_query = std::time::Instant::now();
        }
    }
}

fn local_ips() -> Vec<std::net::IpAddr> {
    let mut v: Vec<std::net::IpAddr> = if_addrs::get_if_addrs().unwrap_or_default().into_iter().filter(|i| !i.is_loopback()).map(|i| i.ip()).collect();
    v.sort();
    v
}

/// Re-probes every listed host so the list follows reality: pairing revoked on the PC, PC quit
/// (also covered by the mDNS goodbye), PC back. Runs until discovery stops.
async fn refresh_loop(core: &'static Core, generation: u64) {
    loop {
        tokio::time::sleep(REFRESH).await;
        if !refresh_once(core, generation, false).await {
            return;
        }
    }
}

/// Pull-to-refresh: re-checks every host now, including paired PCs not seen on the network
/// (at their last known address). Blocking; call off the UI thread.
pub fn refresh_now(core: &'static Core) {
    let generation = core.hosts.inner.lock().unwrap().generation;
    core.runtime.block_on(refresh_once(core, generation, true));
}

/// One pass over the hosts. Returns false once discovery has stopped or restarted.
async fn refresh_once(core: &'static Core, generation: u64, offline_too: bool) -> bool {
    let targets: Vec<(String, Vec<SocketAddr>, String, String)> = {
        let inner = core.hosts.inner.lock().unwrap();
        if inner.generation != generation {
            return false;
        }
        let mut t: Vec<_> = inner
            .hosts
            .iter()
            .filter(|(_, h)| h.status != Status::Probing && h.error.as_deref() != Some("certificateChanged") && h.proto == aside_proto::v1::PROTO)
            .filter_map(|(k, h)| {
                // The cable when tethering is up, else the address that worked, else the others.
                let current: Option<std::net::IpAddr> = h.addr.parse().ok();
                let known = inner.addrs.get(k).cloned().unwrap_or_default();
                let addrs: Vec<SocketAddr> = crate::net::order(&known, current).into_iter().map(|ip| SocketAddr::new(ip, h.port)).collect();
                if addrs.is_empty() {
                    return None;
                }
                let fp = core.paired.get(&h.id).map(|p| p.fingerprint).unwrap_or_else(|| h.fingerprint.clone());
                Some((k.clone(), addrs, fp, h.id.clone()))
            })
            .collect();
        if offline_too {
            // Paired PCs mDNS hasn't found (multicast blocked, USB tethering…): last known address.
            for p in core.paired.list() {
                if inner.hosts.values().any(|h| h.id == p.id) {
                    continue;
                }
                if let Some(addr) = p.addrs.iter().find_map(|a| a.parse().ok()) {
                    t.push((format!("paired:{}", p.id), vec![SocketAddr::new(addr, p.port)], p.fingerprint.clone(), p.id.clone()));
                }
            }
        }
        t
    };
    let mut probes = tokio::task::JoinSet::new();
    for (key, addrs, fp, id) in targets {
        probes.spawn(async move {
            let mut last = None;
            for addr in addrs {
                match probe(addr, &fp, &core.identity, &core.hello).await {
                    Ok(w) => return (key, addr, fp, id, Ok(w)),
                    Err(e) => last = Some((addr, e)),
                }
            }
            let (addr, e) = last.expect("at least one address");
            (key, addr, fp, id, Err(e))
        });
    }
    while let Some(Ok((key, addr, fp, id, r))) = probes.join_next().await {
        let mut inner = core.hosts.inner.lock().unwrap();
        if inner.generation != generation {
            return false;
        }
        match r {
            Ok(w) => {
                inner.misses.remove(&key);
                let known = core.paired.get(&id).is_some();
                if known {
                    core.paired.seen(&w.host_id, &w.host_name, &addr.ip().to_string(), addr.port());
                }
                // A saved-address probe that finished after mDNS found the PC: keep mDNS's entry.
                if !inner.hosts.contains_key(&key) && inner.hosts.values().any(|h| h.id == id) {
                    continue;
                }
                let h = inner.hosts.entry(key.clone()).or_insert_with(|| HostView {
                    id: id.clone(),
                    name: w.host_name.clone(),
                    addr: addr.ip().to_string(),
                    port: addr.port(),
                    fingerprint: fp.clone(),
                    status: Status::Ready,
                    paired: false,
                    trusted: false,
                    input_blocked: false,
                    host_version: String::new(),
                    proto: aside_proto::v1::PROTO,
                    error: None,
                    online: false,
                    known,
                    usb: false,
                });
                if !h.online || h.paired != w.paired {
                    log::info!("{}: online, paired {}", w.host_name, w.paired);
                }
                if h.addr != addr.ip().to_string() {
                    log::info!("{}: now via {} ({})", w.host_name, addr.ip(), if crate::net::on_usb(addr.ip()) { "USB" } else { "network" });
                    h.addr = addr.ip().to_string();
                }
                h.online = true;
                h.status = Status::Ready;
                h.name = w.host_name;
                h.paired = w.paired && known;
                h.trusted = w.trusted;
                h.input_blocked = w.input_blocked;
                h.host_version = w.host_version;
                h.known = known;
                h.error = if known && !w.paired { Some("unpairedByHost".into()) } else { None };
            }
            Err(e) => {
                let n = {
                    let m = inner.misses.entry(key.clone()).or_default();
                    *m += 1;
                    *m
                };
                if let Some(h) = inner.hosts.get_mut(&key) {
                    if n >= OFFLINE_AFTER && h.online {
                        log::info!("{}: offline ({e:#})", h.name);
                        h.online = false;
                        h.status = Status::Failed;
                    }
                }
            }
        }
    }
    true
}
