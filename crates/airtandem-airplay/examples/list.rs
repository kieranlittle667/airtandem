//! Lists AirPlay receivers on the network and how AirTandem would talk to them.

use std::time::Duration;

fn main() {
    for device in airtandem_airplay::discover(Duration::from_secs(4)) {
        println!(
            "{} ({}) at {}:{}: {}{}{}{}{}",
            device.name,
            device.model,
            device.address,
            device.port,
            if device.plain_audio { "AirPlay 1" } else { "no plain audio" },
            if device.airplay2 { ", AirPlay 2" } else { "" },
            if device.needs_password { ", password" } else { "" },
            if device.owner_only { ", owner only" } else { "" },
            device.partner.map(|p| format!(", stereo pair with {}", p.address)).unwrap_or_default(),
        );
    }
}
