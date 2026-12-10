//! Lists Cast and AirPlay devices and what they announce. Only listens.
fn main() {
    for service in ["_googlecast._tcp.local.", "_raop._tcp.local.", "_airplay._tcp.local."] {
        println!("== {service}");
        for f in airtandem_mdns::browse(service, std::time::Duration::from_secs(4)) {
            let mut txt: Vec<_> = f.txt.iter().map(|(k, v)| format!("{k}={v}")).collect();
            txt.sort();
            println!("{} @ {}:{}\n    {}", f.instance, f.address, f.port, txt.join(" "));
        }
    }
}
