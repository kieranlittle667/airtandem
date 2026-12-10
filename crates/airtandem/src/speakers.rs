//! Speakers: what they are, and connecting audio to them.
//!
//! Everything that talks to the network runs on a worker thread; these functions block.

use std::sync::{Arc, Mutex, PoisonError};

use airtandem_audio::{
    Hub, TapCloser, WavStream,
    windows::{Device, Gain, LocalOutput},
};
use airtandem_upnp::{Body, Metadata, Open, Relay, Renderer, TransportState};

#[derive(Clone)]
pub enum Kind {
    /// A UPnP or DLNA player, which includes Sonos.
    Network(Box<Renderer>),
    /// A sound device on this computer, including Bluetooth ones Windows has connected.
    Local(Device),
}

pub enum State {
    Off,
    Connecting,
    On(Link),
}

pub struct Speaker {
    /// Stays the same between runs, so settings can be kept for it.
    pub id: String,
    pub name: String,
    pub kind: Kind,
    pub state: State,
    /// A network speaker's own volume, once read.
    pub volume: Option<u8>,
    /// A volume waiting to be sent to a network speaker.
    pub pending_volume: Option<u8>,
    /// Whether a volume is on its way to the speaker now.
    pub sending_volume: bool,
}

impl Speaker {
    pub fn network(renderer: Renderer) -> Self {
        Self::new(format!("upnp:{}", renderer.id), renderer.name.clone(), Kind::Network(Box::new(renderer)))
    }

    pub fn local(device: Device) -> Self {
        Self::new(format!("local:{}", device.id), device.name.clone(), Kind::Local(device))
    }

    fn new(id: String, name: String, kind: Kind) -> Self {
        Self { id, name, kind, state: State::Off, volume: None, pending_volume: None, sending_volume: false }
    }

    pub fn is_on(&self) -> bool {
        !matches!(self.state, State::Off)
    }

    /// The row the speaker list shows.
    pub fn row(&self, local_volume: u8) -> String {
        let place = match self.kind {
            Kind::Network(_) => "network",
            Kind::Local(_) => "this computer",
        };
        let volume = match self.kind {
            Kind::Network(_) => self.volume,
            Kind::Local(_) => Some(local_volume),
        };
        match (&self.state, volume) {
            (State::Off, _) => format!("{}, {place}, off", self.name),
            (State::Connecting, _) => format!("{}, {place}, connecting", self.name),
            (State::On(_), Some(volume)) => format!("{}, {place}, on, volume {volume}", self.name),
            (State::On(_), None) => format!("{}, {place}, on", self.name),
        }
    }
}

pub enum Link {
    Network(Box<NetworkLink>),
    Local { _output: LocalOutput, gain: Gain },
}

/// A network speaker playing our stream.
pub struct NetworkLink {
    pub renderer: Renderer,
    pub url: String,
    relay: Relay,
    closers: Arc<Mutex<Vec<TapCloser>>>,
}

impl NetworkLink {
    /// Tells the speaker to stop, then stops serving it. A speaker that has moved on to
    /// something else, such as AirPlay or its own app, is left alone.
    pub fn stop(self) {
        if !is_ours(&self.renderer, &self.url) {
            tracing::debug!(speaker = %self.renderer.name, "not stopping a speaker playing something else");
            return;
        }
        if let Err(error) = self.renderer.stop() {
            tracing::debug!(%error, "couldn't stop a speaker");
        }
    }
}

impl Drop for NetworkLink {
    fn drop(&mut self) {
        self.relay.withdraw(&self.url);
        for closer in self.closers.lock().unwrap_or_else(PoisonError::into_inner).drain(..) {
            closer.close();
        }
    }
}

/// Whether the speaker's current track is our stream. If it can't say, it's assumed to be, since
/// a speaker that is unsure is better stopped than left playing our silence.
fn is_ours(renderer: &Renderer, url: &str) -> bool {
    renderer.position().map_or(true, |p| p.uri.is_empty() || p.uri == url)
}

/// Whether a speaker is still playing the stream at `url`, rather than having stopped or been
/// given something else by someone. `None` if it couldn't be asked.
pub fn still_ours(renderer: &Renderer, url: &str) -> Option<bool> {
    let position = renderer.position().ok()?;
    if !position.uri.is_empty() && position.uri != url {
        return Some(false);
    }
    Some(renderer.state().ok()? != TransportState::Stopped)
}

/// Waits up to eight seconds for a speaker to load our stream.
fn took_over(renderer: &Renderer, url: &str) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    while std::time::Instant::now() < deadline {
        if renderer.position().is_ok_and(|p| p.uri == url)
            && renderer.state().is_ok_and(|s| s != TransportState::Stopped)
        {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    false
}

/// Starts a network speaker playing the hub, as a never-ending WAV stream. Returns the link and
/// the speaker's volume.
pub fn connect_network(
    renderer: Renderer,
    hub: Arc<Hub>,
    delay_ms: u32,
    title: &str,
) -> Result<(NetworkLink, Option<u8>), String> {
    let relay = Relay::start(renderer.address).map_err(|e| format!("couldn't start serving audio: {e}"))?;
    let closers: Arc<Mutex<Vec<TapCloser>>> = Arc::default();
    let opened = Arc::clone(&closers);
    let open: Open = Arc::new(move || {
        let tap = hub.tap(delay_ms);
        opened.lock().unwrap_or_else(PoisonError::into_inner).push(tap.closer());
        Ok(Body { reader: Box::new(WavStream::new(tap)), length: None })
    });
    let url = relay.publish("audio/wav", "wav", open).map_err(|e| e.to_string())?;
    let link = NetworkLink { renderer, url, relay, closers };
    let metadata = Metadata {
        title: title.to_owned(),
        artist: "AirTandem".into(),
        content_type: "audio/wav".into(),
        ..Metadata::default()
    };
    let didl = metadata.didl(&link.url);
    // A speaker busy with another source, such as AirPlay, sometimes ignores the first request
    // or refuses it while it lets go, so a second try follows.
    let mut tries = 0;
    loop {
        tries += 1;
        let started = link.renderer.set_uri(&link.url, &didl).and_then(|()| link.renderer.play());
        match started {
            Ok(()) if took_over(&link.renderer, &link.url) => break,
            Ok(()) if tries >= 2 => return Err("it didn't start playing".into()),
            Err(error) if tries >= 2 => return Err(error.to_string()),
            _ => std::thread::sleep(std::time::Duration::from_secs(2)),
        }
    }
    let volume = link.renderer.volume();
    Ok((link, volume))
}

/// Starts a sound device on this computer playing the hub.
pub fn connect_local(device: &Device, hub: &Hub, volume: u8, delay_ms: u32) -> Result<Link, String> {
    let gain = Gain::new(f32::from(volume) / 100.0);
    let output = LocalOutput::start(Some(device.id.clone()), hub.tap(delay_ms), gain.clone(), delay_ms)?;
    Ok(Link::Local { _output: output, gain })
}
