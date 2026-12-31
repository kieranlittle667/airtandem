//! Sends an app, or all system audio, to one AirPlay receiver for a number of seconds.
//!
//! cargo run -p airtandem-airplay --example send -- "Kitchen" 20 [app] [password]

use std::time::{Duration, Instant};

use airtandem_airplay::{Metadata, Session, discover};
use airtandem_audio::{
    Hub,
    windows::{Capture, Source, apps, now_playing},
};

fn main() {
    tracing_subscriber::fmt().with_env_filter("debug").with_writer(std::io::stderr).init();
    let mut args = std::env::args().skip(1);
    let wanted = args.next().expect("give a speaker name");
    let seconds: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(20);
    let app = args.next().filter(|a| !a.is_empty());
    let password = args.next();

    let device = discover(Duration::from_secs(4))
        .into_iter()
        .find(|d| d.name.eq_ignore_ascii_case(&wanted))
        .expect("no AirPlay speaker has that name");
    println!("{} ({}) at {}:{}", device.name, device.model, device.address, device.port);

    let hub = Hub::new();
    let (source, track) = match &app {
        Some(name) => {
            let found =
                apps().unwrap().into_iter().find(|a| a.name.eq_ignore_ascii_case(name)).expect("that app has no sound");
            (Source::App { pid: found.pid }, now_playing(&found.name, found.pid, true))
        }
        None => (Source::System, Default::default()),
    };
    println!("now playing: {}", track.describe());
    let _capture = Capture::start(source, std::sync::Arc::clone(&hub)).expect("couldn't capture");
    let metadata = Metadata {
        title: track.title,
        artist: track.artist,
        album: track.album,
        artwork: track.artwork,
        playing: track.playing,
    };
    let started = Instant::now();
    // The speaker keeps its own volume.
    let session =
        Session::start(&device, hub.tap(0), None, &metadata, password.as_deref(), None).expect("couldn't start");
    println!(
        "AirPlay {} started after {:.1} s, at the speaker's own volume",
        session.version,
        started.elapsed().as_secs_f32()
    );
    while started.elapsed() < Duration::from_secs(seconds) {
        std::thread::sleep(Duration::from_secs(2));
        println!("{:>3} s: {}", started.elapsed().as_secs(), if session.is_playing() { "playing" } else { "stopped" });
        if !session.is_playing() {
            break;
        }
    }
    session.stop();
    println!("stopped");
}
