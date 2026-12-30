//! Tries a receiver with silence and no volume, and prints why it refused, if it did.
//! `cargo run -p airtandem-airplay --example refused -- "Receiver name"`

use std::time::Duration;

fn main() {
    let name = std::env::args().nth(1).expect("give a receiver's name");
    let device = airtandem_airplay::discover(Duration::from_secs(4))
        .into_iter()
        .find(|d| d.name == name)
        .expect("receiver not found");
    let hub = airtandem_audio::Hub::new();
    match airtandem_airplay::Session::start(
        &device,
        hub.tap(0),
        None,
        &airtandem_airplay::Metadata::default(),
        None,
        None,
    ) {
        Ok(session) => {
            println!("accepted over AirPlay {}; stopping", session.version);
            session.stop();
        }
        Err(e) => println!("refused: {e:?} ({e})"),
    }
}
