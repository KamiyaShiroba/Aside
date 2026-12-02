//! mDNS advertisement so Moonlight finds the host automatically.

use anyhow::Result;
use mdns_sd::{ServiceDaemon, ServiceInfo};

pub const SERVICE_TYPE: &str = "_nvstream._tcp.local.";

/// Keep the returned daemon alive for as long as the host should be discoverable.
pub fn advertise(instance_name: &str, port: u16) -> Result<ServiceDaemon> {
    let daemon = ServiceDaemon::new()?;
    let host = format!("{}.local.", instance_name.replace(' ', "-"));
    let info = ServiceInfo::new(SERVICE_TYPE, instance_name, &host, "", port, None::<std::collections::HashMap<String, String>>)?
        .enable_addr_auto();
    daemon.register(info)?;
    tracing::info!("mDNS: advertising {instance_name} as {SERVICE_TYPE} on port {port}");
    Ok(daemon)
}
