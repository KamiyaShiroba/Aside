//! USB link detection (design §7.2): is a tablet reaching us over USB tethering (an RNDIS / NCM
//! network adapter on a USB device), and at which USB speed does that device run?
//!
//! Peer address -> the adapter whose on-link prefix contains it (GetAdaptersAddresses) -> its
//! PnP instance (registry, by adapter GUID) -> up the device tree to the USB device plugged into
//! a hub port -> the hub's IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX(_V2) for that port.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::{GUID, PCWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Get_DevNode_Registry_PropertyW, CM_Get_Device_IDW, CM_Get_Device_Interface_ListW, CM_Get_Device_Interface_List_SizeW, CM_Get_Parent, CM_Locate_DevNodeW, CM_DRP_ADDRESS, CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_LOCATE_DEVNODE_NORMAL, CR_SUCCESS,
};
use windows::Win32::Devices::Usb::{GUID_DEVINTERFACE_USB_HUB, IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX, IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX_V2, USB_NODE_CONNECTION_INFORMATION_EX, USB_NODE_CONNECTION_INFORMATION_EX_V2};
use windows::Win32::Foundation::{CloseHandle, GENERIC_WRITE};
use windows::Win32::NetworkManagement::IpHelper::{GetAdaptersAddresses, GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, IP_ADAPTER_ADDRESSES_LH};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR_IN, SOCKADDR_IN6};
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_WRITE, OPEN_EXISTING};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
use windows::Win32::System::IO::DeviceIoControl;

/// A tablet connected over USB tethering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsbLink {
    /// Speed the device runs at now (12 / 480 / 5000 / 10000 Mbps); 0 = unknown.
    pub mbps: u32,
    /// Fastest speed the device says it supports (a SuperSpeed tablet on 480 Mbps: cable or port).
    pub capable_mbps: u32,
}

/// The tablet probes every few seconds; the answer only changes on replug.
static CACHE: Mutex<Option<HashMap<IpAddr, (Instant, Option<UsbLink>)>>> = Mutex::new(None);
const CACHE_FOR: Duration = Duration::from_secs(20);

/// USB link for a peer address; None when it is not on a USB network adapter.
pub fn for_peer(ip: IpAddr) -> Option<UsbLink> {
    let ip = match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(ip),
        v4 => v4,
    };
    let mut cache = CACHE.lock().unwrap();
    let map = cache.get_or_insert_with(HashMap::new);
    if let Some((at, v)) = map.get(&ip) {
        if at.elapsed() < CACHE_FOR {
            return *v;
        }
    }
    let v = detect(ip);
    map.insert(ip, (Instant::now(), v));
    v
}

fn detect(ip: IpAddr) -> Option<UsbLink> {
    let guid = adapter_for(ip)?;
    let instance = reg_string(&format!(r"SYSTEM\CurrentControlSet\Control\Network\{{4D36E972-E325-11CE-BFC1-08002BE10318}}\{guid}\Connection"), "PnPInstanceId")?;
    let link = usb_speed(&instance);
    tracing::debug!("{ip} is on adapter {instance}: {link:?}");
    if link.is_some() {
        let mut tether = TETHER.lock().unwrap();
        if !tether.contains(&guid) {
            tether.push(guid.clone());
        }
    }
    link
}

/// One network adapter, as far as this module cares.
struct Adapter {
    /// "{GUID}" (registry key under the network class).
    guid: String,
    if_index: u32,
    /// IPv4 interface metric.
    metric: u32,
    up: bool,
    has_gateway: bool,
    /// IF_TYPE_IEEE80211.
    wireless: bool,
    /// Unicast addresses with their on-link prefix length.
    addrs: Vec<(IpAddr, u8)>,
}

fn adapters() -> Vec<Adapter> {
    let mut out = Vec::new();
    unsafe {
        let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER | GAA_FLAG_INCLUDE_GATEWAYS;
        let mut len = 16 * 1024u32;
        let mut buf: Vec<u64> = Vec::new();
        let mut ok = false;
        for _ in 0..3 {
            buf = vec![0u64; (len as usize).div_ceil(8)];
            match GetAdaptersAddresses(AF_UNSPEC.0 as u32, flags, None, Some(buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH), &mut len) {
                0 => {
                    ok = true;
                    break;
                }
                111 => continue, // ERROR_BUFFER_OVERFLOW: `len` is now big enough
                _ => break,
            }
        }
        if !ok {
            return out;
        }
        let mut a = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while !a.is_null() {
            let ad = &*a;
            let mut addrs = Vec::new();
            let mut u = ad.FirstUnicastAddress;
            while !u.is_null() {
                let ua = &*u;
                let sa = ua.Address.lpSockaddr;
                if !sa.is_null() {
                    let local: Option<IpAddr> = match (*sa).sa_family {
                        f if f == AF_INET => Some(IpAddr::from((*(sa as *const SOCKADDR_IN)).sin_addr.S_un.S_addr.to_ne_bytes())),
                        f if f == AF_INET6 => Some(IpAddr::from((*(sa as *const SOCKADDR_IN6)).sin6_addr.u.Byte)),
                        _ => None,
                    };
                    if let Some(local) = local {
                        addrs.push((local, ua.OnLinkPrefixLength));
                    }
                }
                u = ua.Next;
            }
            out.push(Adapter {
                guid: ad.AdapterName.to_string().unwrap_or_default(),
                if_index: ad.Anonymous1.Anonymous.IfIndex,
                metric: ad.Ipv4Metric,
                up: ad.OperStatus == IfOperStatusUp,
                has_gateway: !ad.FirstGatewayAddress.is_null(),
                wireless: ad.IfType == 71,
                addrs,
            });
            a = ad.Next;
        }
    }
    out
}

/// The adapter that reaches `ip` is Wi-Fi (M4.4: the PC is on Wi-Fi too). Only on-link peers
/// count; a tablet behind a router is not judged.
pub fn wifi_for_peer(ip: IpAddr) -> bool {
    let ip = match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(ip),
        v4 => v4,
    };
    adapters().into_iter().find(|a| a.addrs.iter().any(|(local, len)| same_prefix(*local, ip, *len))).is_some_and(|a| a.wireless)
}

/// GUID name ("{...}") of the adapter whose on-link prefix contains `ip`.
fn adapter_for(ip: IpAddr) -> Option<String> {
    adapters().into_iter().find(|a| a.addrs.iter().any(|(local, len)| same_prefix(*local, ip, *len))).map(|a| a.guid)
}

/// Adapters a tablet was seen on (USB tethering), by GUID.
static TETHER: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// A tablet's tethering adapter carries a default route that does not rank below every one of
/// the PC's own connections: some of the PC's internet traffic may go to the tablet. Returns its
/// interface index. Fixing it needs an administrator (interface metric).
pub fn route_issue() -> Option<u32> {
    let tether = TETHER.lock().unwrap().clone();
    if tether.is_empty() {
        return None;
    }
    let list = adapters();
    let routed = |a: &&Adapter| a.up && a.has_gateway;
    let ours = list.iter().filter(routed).filter(|a| tether.contains(&a.guid)).min_by_key(|a| a.metric)?;
    // Below *every* other connection: a VPN / proxy adapter (e.g. a TUN with metric 0) may win
    // the default route, but its own outbound traffic still picks among the rest.
    let worst_other = list.iter().filter(routed).filter(|a| !tether.contains(&a.guid)).map(|a| a.metric).max()?;
    (ours.metric <= worst_other).then_some(ours.if_index)
}

fn same_prefix(a: IpAddr, b: IpAddr, len: u8) -> bool {
    match (a, b) {
        (IpAddr::V4(a), IpAddr::V4(b)) if len <= 32 && len > 0 => {
            let m = u32::MAX << (32 - len as u32);
            u32::from(a) & m == u32::from(b) & m
        }
        (IpAddr::V6(a), IpAddr::V6(b)) if len <= 128 && len > 0 => {
            let m = u128::MAX << (128 - len as u32);
            u128::from(a) & m == u128::from(b) & m
        }
        _ => false,
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn from_wide(b: &[u16]) -> String {
    String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())])
}

fn reg_string(key: &str, value: &str) -> Option<String> {
    let (k, v) = (wide(key), wide(value));
    let mut buf = vec![0u16; 512];
    let mut len = (buf.len() * 2) as u32;
    let r = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, PCWSTR(k.as_ptr()), PCWSTR(v.as_ptr()), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as _), Some(&mut len)) };
    r.is_ok().then(|| from_wide(&buf))
}

fn device_id(node: u32) -> String {
    let mut buf = [0u16; 512];
    unsafe { CM_Get_Device_IDW(node, &mut buf, 0) };
    from_wide(&buf)
}

/// First device-interface path of `class` on the device `instance`.
fn interface_path(class: &GUID, instance: &str) -> Option<Vec<u16>> {
    let id = wide(instance);
    let mut len = 0u32;
    unsafe {
        if CM_Get_Device_Interface_List_SizeW(&mut len, class, PCWSTR(id.as_ptr()), CM_GET_DEVICE_INTERFACE_LIST_PRESENT) != CR_SUCCESS || len <= 1 {
            return None;
        }
        let mut buf = vec![0u16; len as usize];
        if CM_Get_Device_Interface_ListW(class, PCWSTR(id.as_ptr()), &mut buf, CM_GET_DEVICE_INTERFACE_LIST_PRESENT) != CR_SUCCESS {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0)?;
        (end > 0).then(|| {
            buf.truncate(end + 1);
            buf
        })
    }
}

/// None when the adapter is not a USB device (Ethernet, Wi-Fi, virtual).
fn usb_speed(instance: &str) -> Option<UsbLink> {
    if !instance.to_ascii_uppercase().starts_with("USB\\") {
        return None;
    }
    let id = wide(instance);
    let mut node = 0u32;
    unsafe {
        if CM_Locate_DevNodeW(&mut node, PCWSTR(id.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) != CR_SUCCESS {
            return Some(UsbLink { mbps: 0, capable_mbps: 0 });
        }
        // Climb until the parent is a hub: `node` is then the device on the hub's port (for a
        // composite device, the adapter is one of its interfaces, a level below).
        for _ in 0..8 {
            let mut parent = 0u32;
            if CM_Get_Parent(&mut parent, node, 0) != CR_SUCCESS {
                break;
            }
            if let Some(hub) = interface_path(&GUID_DEVINTERFACE_USB_HUB, &device_id(parent)) {
                let mut port = 0u32;
                let mut len = 4u32;
                if CM_Get_DevNode_Registry_PropertyW(node, CM_DRP_ADDRESS, None, Some(&mut port as *mut u32 as _), &mut len, 0) != CR_SUCCESS {
                    break;
                }
                return Some(port_speed(&hub, port).unwrap_or(UsbLink { mbps: 0, capable_mbps: 0 }));
            }
            node = parent;
        }
    }
    Some(UsbLink { mbps: 0, capable_mbps: 0 })
}

fn port_speed(hub: &[u16], port: u32) -> Option<UsbLink> {
    unsafe {
        let h = CreateFileW(PCWSTR(hub.as_ptr()), GENERIC_WRITE.0, FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None).ok()?;
        let mut info = USB_NODE_CONNECTION_INFORMATION_EX { ConnectionIndex: port, ..Default::default() };
        let size = std::mem::size_of::<USB_NODE_CONNECTION_INFORMATION_EX>() as u32;
        let mut got = 0u32;
        let ok = DeviceIoControl(h, IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX, Some(&info as *const _ as _), size, Some(&mut info as *mut _ as _), size, Some(&mut got), None).is_ok();
        // USB_DEVICE_SPEED: low, full, high, super.
        let mut mbps = if ok { [1, 12, 480, 5000].get(info.Speed as usize).copied().unwrap_or(0) } else { 0 };
        let mut capable = mbps;
        let mut v2 = USB_NODE_CONNECTION_INFORMATION_EX_V2 { ConnectionIndex: port, Length: std::mem::size_of::<USB_NODE_CONNECTION_INFORMATION_EX_V2>() as u32, ..Default::default() };
        v2.SupportedUsbProtocols.ul = 0b111; // USB 1.1, 2.0, 3.x
        let size = v2.Length;
        if DeviceIoControl(h, IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX_V2, Some(&v2 as *const _ as _), size, Some(&mut v2 as *mut _ as _), size, Some(&mut got), None).is_ok() {
            // Bits: operating at SuperSpeed or higher, capable of SuperSpeed or higher, operating at
            // SuperSpeedPlus (10 Gbps+), capable of SuperSpeedPlus.
            let f = v2.Flags.ul;
            if f & 0b0100 != 0 {
                mbps = 10000;
            } else if f & 0b0001 != 0 {
                mbps = mbps.max(5000);
            }
            capable = if f & 0b1000 != 0 { 10000 } else if f & 0b0010 != 0 { 5000 } else { mbps.max(capable) };
        }
        let _ = CloseHandle(h);
        Some(UsbLink { mbps, capable_mbps: capable.max(mbps) })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore]
    fn print_adapters() {
        for a in super::adapters() {
            println!("{} if {} metric {} up {} gw {} {:?}", a.guid, a.if_index, a.metric, a.up, a.has_gateway, a.addrs);
        }
    }
}
