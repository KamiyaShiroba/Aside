//! mDNS: the host advertises `_aside._tcp`; the client browses it.

use std::collections::HashMap;
use std::net::IpAddr;

use anyhow::Result;
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};

/// The mDNS daemon handle (keep it alive while advertising/browsing; `shutdown()` to stop).
pub type Daemon = ServiceDaemon;

use super::SERVICE_TYPE;

/// An active advertisement. Dropping it sends an mDNS goodbye so clients see the host go away
/// at once instead of when the record times out.
pub struct Advertisement {
    daemon: ServiceDaemon,
    fullname: String,
}

impl Drop for Advertisement {
    fn drop(&mut self) {
        if let Ok(rx) = self.daemon.unregister(&self.fullname) {
            let _ = rx.recv_timeout(std::time::Duration::from_millis(800));
        }
        let _ = self.daemon.shutdown();
    }
}

/// Keep the returned advertisement alive while the host should be discoverable.
pub fn advertise(name: &str, host_id: &str, fingerprint: &str, port: u16) -> Result<Advertisement> {
    let daemon = ServiceDaemon::new()?;
    let txt: HashMap<String, String> = [("v", super::PROTO.to_string()), ("id", host_id.to_string()), ("name", name.to_string()), ("fp", fingerprint.to_string())]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
    let host = format!("{}.local.", name.replace(' ', "-"));
    let info = ServiceInfo::new(SERVICE_TYPE, name, &host, "", port, Some(txt))?.enable_addr_auto();
    let fullname = info.get_fullname().to_string();
    // Announce on a new network (USB tethering coming up) within a second, not five.
    let _ = daemon.set_ip_check_interval(1);
    daemon.register(info)?;
    tracing::info!("mDNS: advertising {name} as {SERVICE_TYPE} on port {port}");
    Ok(Advertisement { daemon, fullname })
}

/// A host seen on the network (unauthenticated until the TLS fingerprint check).
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    /// mDNS full name; key for "lost" events.
    pub key: String,
    pub id: String,
    pub name: String,
    pub fingerprint: String,
    pub proto: u32,
    pub addrs: Vec<IpAddr>,
    pub port: u16,
}

#[derive(Clone, Debug)]
pub enum Event {
    Found(Found),
    Lost { key: String },
}

/// An active browse. Events arrive on the receiver `browse` returned until `shutdown`.
pub struct Browser {
    daemon: ServiceDaemon,
    tx: std::sync::mpsc::Sender<Event>,
}

impl Browser {
    /// Asks the network again now (a new interface came up, or periodically): the daemon's own
    /// retries back off to an hour, and it doesn't query when an interface appears.
    pub fn requery(&self) -> Result<()> {
        // Stop first so the old listener (and its forwarding thread) goes away.
        let _ = self.daemon.stop_browse(SERVICE_TYPE);
        let rx = self.daemon.browse(SERVICE_TYPE)?;
        forward(rx, self.tx.clone())
    }

    pub fn shutdown(&self) {
        let _ = self.daemon.shutdown();
    }
}

/// Starts browsing; events arrive on the returned receiver until the browser is shut down.
pub fn browse() -> Result<(Browser, std::sync::mpsc::Receiver<Event>)> {
    let daemon = ServiceDaemon::new()?;
    // Notice a new network (USB tethering coming up) within a second.
    let _ = daemon.set_ip_check_interval(1);
    let rx = daemon.browse(SERVICE_TYPE)?;
    let (tx, out) = std::sync::mpsc::channel();
    forward(rx, tx.clone())?;
    Ok((Browser { daemon, tx }, out))
}

fn forward(rx: mdns_sd::Receiver<ServiceEvent>, tx: std::sync::mpsc::Sender<Event>) -> Result<()> {
    std::thread::Builder::new().name("aside-mdns".into()).spawn(move || {
        while let Ok(ev) = rx.recv() {
            let ev = match ev {
                ServiceEvent::ServiceResolved(info) => {
                    let prop = |k: &str| info.get_property_val_str(k).unwrap_or_default().to_string();
                    let mut addrs: Vec<IpAddr> = info.get_addresses().iter().copied().collect();
                    // IPv4 first: what a LAN/USB-tethering link will actually use.
                    addrs.sort_by_key(|a| !a.is_ipv4());
                    Event::Found(Found {
                        key: info.get_fullname().to_string(),
                        id: prop("id"),
                        name: Some(prop("name")).filter(|n| !n.is_empty()).unwrap_or_else(|| info.get_fullname().split('.').next().unwrap_or("").to_string()),
                        fingerprint: prop("fp"),
                        proto: prop("v").parse().unwrap_or(0),
                        addrs,
                        port: info.get_port(),
                    })
                }
                ServiceEvent::ServiceRemoved(_, fullname) => Event::Lost { key: fullname },
                ServiceEvent::SearchStopped(_) => break,
                _ => continue,
            };
            if tx.send(ev).is_err() {
                break;
            }
        }
    })?;
    Ok(())
}
