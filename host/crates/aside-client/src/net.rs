//! The tablet's own network interfaces: which addresses sit on USB tethering (design §6).
//!
//! With USB tethering on, Android brings up `rndis0` (RNDIS), `ncm0` (NCM) or `usb0` and acts as
//! the router of a small subnet; the PC gets an address in it. A host address in that subnet is
//! reached over the cable.

use std::net::{IpAddr, Ipv4Addr};

/// Interface names Android uses for USB tethering.
pub fn is_usb_iface(name: &str) -> bool {
    ["rndis", "ncm", "usb"].iter().any(|p| name.starts_with(p))
}

/// (interface, address, netmask) of every IPv4 interface that is up.
fn v4_ifaces() -> Vec<(String, Ipv4Addr, Ipv4Addr)> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|i| match i.addr {
            if_addrs::IfAddr::V4(a) if !a.ip.is_loopback() => Some((i.name, a.ip, a.netmask)),
            _ => None,
        })
        .collect()
}

fn same_net(a: Ipv4Addr, b: Ipv4Addr, mask: Ipv4Addr) -> bool {
    u32::from(a) & u32::from(mask) == u32::from(b) & u32::from(mask)
}

/// The host address `ip` is reached through USB tethering.
pub fn on_usb(ip: IpAddr) -> bool {
    let IpAddr::V4(ip) = ip else { return false };
    v4_ifaces().iter().any(|(name, local, mask)| is_usb_iface(name) && same_net(*local, ip, *mask))
}

/// USB tethering is up (an interface with an address).
pub fn usb_up() -> bool {
    v4_ifaces().iter().any(|(name, ..)| is_usb_iface(name))
}

/// Name of the interface that owns the local address `ip`.
pub fn iface_of(ip: IpAddr) -> Option<String> {
    if_addrs::get_if_addrs().ok()?.into_iter().find(|i| i.ip() == ip).map(|i| i.name)
}

/// Candidates to reach a host, best first: USB tethering, then the address that worked last,
/// then the rest. IPv4 only when there is any (the host listens on IPv4).
pub fn order(addrs: &[IpAddr], current: Option<IpAddr>) -> Vec<IpAddr> {
    let mut v: Vec<IpAddr> = addrs.to_vec();
    if v.iter().any(|a| a.is_ipv4()) {
        v.retain(|a| a.is_ipv4());
    }
    if let Some(c) = current {
        if !v.contains(&c) {
            v.push(c);
        }
    }
    v.sort_by_key(|a| (!on_usb(*a), Some(*a) != current));
    v.dedup();
    v
}
