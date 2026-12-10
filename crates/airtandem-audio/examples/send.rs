//! Sends an app, or all system audio, to one network speaker for a while, as the app does.
//! `cargo run -p airtandem-audio --example send -- "<speaker name>" <seconds> [app name]`

#[cfg(windows)]
fn main() {
    use std::{
        sync::{Arc, Mutex},
        time::{Duration, Instant},
    };

    use airtandem_audio::{Hub, WavStream, windows};
    use airtandem_upnp::{Body, Metadata, Open, Relay};

    let mut args = std::env::args().skip(1);
    let speaker = args.next().expect("a speaker name");
    let seconds: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(20);
    let source = match args.next() {
        Some(name) => {
            let apps = windows::apps().unwrap();
            let app = apps.iter().find(|a| a.name.eq_ignore_ascii_case(&name)).expect("that app isn't playing");
            println!("capturing {} (pid {}, playing: {})", app.name, app.pid, app.playing);
            windows::Source::App { pid: app.pid }
        }
        None => windows::Source::System,
    };
    let renderers = airtandem_upnp::discover(Duration::from_secs(4));
    let renderer = renderers.into_iter().find(|r| r.name == speaker).expect("speaker not found");
    println!("found {} at {}", renderer.name, renderer.address);

    let hub = Hub::new();
    let capture = windows::Capture::start(source, hub.clone()).unwrap();
    let relay = Relay::start(renderer.address).unwrap();
    let peak = Arc::new(Mutex::new(0.0f32));
    let open_hub = hub.clone();
    let open: Open = Arc::new(move || {
        println!("the speaker asked for the stream");
        Ok(Body { reader: Box::new(WavStream::new(open_hub.tap(0))), length: None })
    });
    let url = relay.publish("audio/wav", "wav", open).unwrap();
    let meta = Metadata {
        title: "AirTandem test".into(),
        artist: "AirTandem".into(),
        content_type: "audio/wav".into(),
        ..Metadata::default()
    };
    renderer.set_uri(&url, &meta.didl(&url)).expect("set_uri");
    renderer.play().expect("play");
    println!("playing; volume {:?}", renderer.volume());
    // A tap of our own, to report how loud the source was.
    let mut level = hub.tap(0);
    let started = Instant::now();
    let mut buffer = vec![0.0; 44_100];
    while started.elapsed() < Duration::from_secs(seconds) {
        std::thread::sleep(Duration::from_secs(2));
        let got = level.take(&mut buffer);
        let p = buffer[..got].iter().fold(0.0f32, |p, s| p.max(s.abs()));
        *peak.lock().unwrap() = p;
        println!(
            "{:>2}s: state {:?}, asked {}, source peak {p:.3}",
            started.elapsed().as_secs(),
            renderer.state(),
            relay.asked(&url)
        );
    }
    let _ = renderer.stop();
    drop(capture);
    println!("stopped");
}

#[cfg(not(windows))]
fn main() {}
