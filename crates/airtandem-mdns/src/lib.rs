//! Finding devices that announce themselves with multicast DNS (Bonjour), which is how Google
//! Cast and AirPlay speakers are found.

use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr},
    time::{Duration, Instant},
};

use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};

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

/// The IPv4 networks this computer is on: its address and mask on each.
fn own_networks() -> Vec<(Ipv4Addr, Ipv4Addr)> {
    let interfaces = if_addrs::get_if_addrs().unwrap_or_default();
    interfaces
        .into_iter()
        .filter_map(|interface| match interface.addr {
            if_addrs::IfAddr::V4(v4) if !v4.ip.is_loopback() => Some((v4.ip, v4.netmask)),
            _ => None,
        })
        .collect()
}

/// The address to use for a device that gives several, such as one for each of its networks. One
/// on a network this computer shares comes first, and a link-local one last.
fn best_address<'a>(
    addresses: impl IntoIterator<Item = &'a IpAddr>,
    networks: &[(Ipv4Addr, Ipv4Addr)],
) -> Option<Ipv4Addr> {
    let shared = |a: &Ipv4Addr| {
        networks.iter().any(|(own, mask)| own.to_bits() & mask.to_bits() == a.to_bits() & mask.to_bits())
    };
    addresses
        .into_iter()
        .filter_map(|a| match a {
            IpAddr::V4(v4) if v4.is_private() || v4.is_link_local() => Some(*v4),
            _ => None,
        })
        .min_by_key(|a| (a.is_link_local(), !shared(a), *a))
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
    let networks = own_networks();
    let deadline = Instant::now() + wait;
    let mut found: Vec<Found> = Vec::new();
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        let Ok(event) = events.recv_timeout(left) else { break };
        let ServiceEvent::ServiceResolved(info) = event else { continue };
        let Some(address) = best_address(info.get_addresses(), &networks) else { continue };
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

/// A service this computer announces, for as long as this is kept.
pub struct Registration {
    daemon: ServiceDaemon,
    fullname: String,
}

impl Drop for Registration {
    fn drop(&mut self) {
        if let Ok(done) = self.daemon.unregister(&self.fullname) {
            let _ = done.recv_timeout(Duration::from_secs(1));
        }
        let _ = self.daemon.shutdown();
    }
}

/// Announces `instance` as a `service` on `port` of this computer, with the given TXT entries.
pub fn register(service: &str, instance: &str, port: u16, txt: &[(&str, &str)]) -> Option<Registration> {
    let daemon = ServiceDaemon::new().ok()?;
    let host = format!("{}.local.", instance.to_lowercase().replace(|c: char| !c.is_ascii_alphanumeric(), "-"));
    let info = ServiceInfo::new(service, instance, &host, "", port, txt).ok()?.enable_addr_auto();
    let fullname = info.get_fullname().to_owned();
    if let Err(error) = daemon.register(info) {
        tracing::warn!(%error, "couldn't announce {service}");
        let _ = daemon.shutdown();
        return None;
    }
    Some(Registration { daemon, fullname })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_with_several_addresses_is_reached_on_a_shared_network() {
        let networks = [(Ipv4Addr::new(192, 168, 1, 5), Ipv4Addr::new(255, 255, 255, 0))];
        let addresses = |all: &[&str]| all.iter().map(|a| a.parse().unwrap()).collect::<Vec<IpAddr>>();
        let best = |all: &[&str]| best_address(&addresses(all), &networks).map(|a| a.to_string());
        assert_eq!(best(&["169.254.3.4", "172.17.0.1", "fe80::1", "192.168.1.20"]).unwrap(), "192.168.1.20");
        assert_eq!(best(&["169.254.3.4", "10.0.0.9"]).unwrap(), "10.0.0.9");
        assert_eq!(best(&["169.254.3.4"]).unwrap(), "169.254.3.4");
        assert_eq!(best(&["8.8.8.8", "fe80::1"]), None);
    }
}
