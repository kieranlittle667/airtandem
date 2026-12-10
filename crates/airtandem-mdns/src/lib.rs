//! Finding devices that announce themselves with multicast DNS (Bonjour), which is how Google
//! Cast and AirPlay speakers are found.

use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr},
    time::{Duration, Instant},
};

use mdns_sd::{ServiceDaemon, ServiceEvent};

/// One device offering a service, such as `_googlecast._tcp.local.`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// The instance name, such as `Kitchen._googlecast._tcp.local.` without the service.
    pub instance: String,
    pub host: String,
    pub address: Ipv4Addr,
    pub port: u16,
    pub txt: HashMap<String, String>,
}

impl Found {
    pub fn txt(&self, key: &str) -> Option<&str> {
        self.txt.get(key).map(String::as_str)
    }
}

/// Every device offering `service` that answers within `wait`. Only IPv4 addresses on the local
/// network are kept.
pub fn browse(service: &str, wait: Duration) -> Vec<Found> {
    let Ok(daemon) = ServiceDaemon::new() else {
        tracing::warn!("couldn't start multicast DNS");
        return Vec::new();
    };
    let Ok(events) = daemon.browse(service) else {
        let _ = daemon.shutdown();
        return Vec::new();
    };
    let deadline = Instant::now() + wait;
    let mut found: Vec<Found> = Vec::new();
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        let Ok(event) = events.recv_timeout(left) else { break };
        let ServiceEvent::ServiceResolved(info) = event else { continue };
        let address = info.get_addresses().iter().find_map(|a| match a {
            IpAddr::V4(v4) if v4.is_private() || v4.is_link_local() => Some(*v4),
            _ => None,
        });
        let Some(address) = address else { continue };
        let full = info.get_fullname();
        let instance = full.strip_suffix(&format!(".{service}")).unwrap_or(full).to_owned();
        let txt = info.get_properties().iter().map(|p| (p.key().to_owned(), p.val_str().to_owned())).collect();
        let entry = Found { instance, host: info.get_hostname().to_owned(), address, port: info.get_port(), txt };
        match found.iter_mut().find(|f| f.instance == entry.instance) {
            Some(existing) => *existing = entry,
            None => found.push(entry),
        }
    }
    let _ = daemon.stop_browse(service);
    let _ = daemon.shutdown();
    found
}
