//! AirTandem: sends audio from any Windows app to speakers on the network and on this computer.

// No console window behind the app.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod help;
mod hotkeys;
mod protect;
mod receiving;
mod settings;
mod speakers;
mod update;

use homeport::Homeport;
use logkeeper::Logkeeper;
use settings::Settings;

fn main() {
    let dir = match Homeport::new("AirTandem").with_config_override("AIRTANDEM_CONFIG_DIR").create_config_dir() {
        Ok(dir) => dir,
        Err(error) => {
            eprintln!("AirTandem can't create its settings folder: {error}");
            std::process::exit(1);
        }
    };
    let settings = Settings::load(&dir);
    let level = std::env::var("AIRTANDEM_LOG").ok().and_then(|l| l.parse().ok()).unwrap_or(logkeeper::Level::Warn);
    let _log = Logkeeper::new(&dir, "airtandem")
        .with_crates([
            "airtandem",
            "airtandem_airplay",
            "airtandem_audio",
            "airtandem_cast",
            "airtandem_mdns",
            "airtandem_upnp",
        ])
        .init(level);

    let started = wxdragon::main(move |_| {
        let window = app::App::open(settings, dir);
        window.start_timer();
        window.search();
        update::at_startup(&window);
    });
    if let Err(error) = started {
        tracing::error!(%error, "couldn't start the interface");
        std::process::exit(1);
    }
}
