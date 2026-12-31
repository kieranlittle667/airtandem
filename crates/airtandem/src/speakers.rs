//! Speakers: what they are, and connecting audio to them.
//!
//! Everything that talks to the network runs on a worker thread; these functions block.

use std::{
    collections::HashSet,
    net::IpAddr,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use airtandem_airplay::{AirPlayDevice, Credentials};
use airtandem_audio::{
    Delay, Hub, TapCloser, WavStream,
    windows::{Device, Gain, LocalOutput, NowPlaying},
};
use airtandem_cast::CastDevice;
use airtandem_upnp::{Body, Metadata, Open, Relay, Renderer, TransportState};

use crate::settings::SpeakerSettings;

#[derive(Clone)]
pub enum Kind {
    /// A UPnP or DLNA player, which includes Sonos.
    Upnp(Box<Renderer>),
    /// An AirPlay receiver. Many also speak UPnP, which is tried if AirPlay fails.
    AirPlay { device: Box<AirPlayDevice>, fallback: Option<Box<Renderer>> },
    /// A Google Cast device, such as a Chromecast or a Nest speaker.
    Cast(Box<CastDevice>),
    /// A sound device on this computer, including Bluetooth ones Windows has connected.
    Local(Device),
}

impl Kind {
    /// Whether it may show cover art.
    pub fn shows_artwork(&self) -> bool {
        !matches!(self, Self::Local(_))
    }

    /// What the speaker list calls it.
    fn describe(&self) -> &'static str {
        match self {
            Self::Upnp(_) => "UPnP",
            Self::AirPlay { device, .. } if device.partner.is_some() => "AirPlay stereo pair",
            Self::AirPlay { .. } => "AirPlay",
            Self::Cast(_) => "Google Cast",
            Self::Local(_) => "this computer",
        }
    }

    /// Whether AirTandem sets the level itself, rather than the speaker.
    pub fn keeps_volume(&self) -> bool {
        matches!(self, Self::Local(_))
    }

    pub fn is_local(&self) -> bool {
        matches!(self, Self::Local(_))
    }
}

pub enum State {
    Off,
    /// Which attempt this is, so the result of one that was given up isn't taken for it.
    Connecting(u32),
    On(Link),
}

/// How long after a volume is set here the speaker may still report the old one.
const VOLUME_SETTLES: Duration = Duration::from_secs(3);

/// How far from the volume set here an AirPlay speaker's own report can be and still mean the same.
/// A Denon given 17 reports 14.
const REPORT_SLACK: u8 = 3;

pub struct Speaker {
    /// Stays the same between runs, so settings can be kept for it.
    pub id: String,
    pub name: String,
    pub kind: Kind,
    pub state: State,
    /// A UPnP or Cast speaker's own volume, once read, or one an AirPlay speaker reported that isn't
    /// what was set here.
    pub volume: Option<u8>,
    /// A volume waiting to be sent to a UPnP speaker.
    pub pending_volume: Option<u8>,
    /// Whether a volume is on its way to the speaker now.
    pub sending_volume: bool,
    /// When its volume was last set here.
    pub volume_set: Option<Instant>,
    /// How far it's held back, which can change while it plays.
    pub delay: Delay,
}

impl Speaker {
    pub fn new(kind: Kind) -> Self {
        let (id, name) = match &kind {
            Kind::Upnp(renderer) => (format!("upnp:{}", renderer.id), renderer.name.clone()),
            Kind::AirPlay { device, .. } => (airplay_id(device), device.name.clone()),
            Kind::Cast(device) => (format!("cast:{}", device.id), device.name.clone()),
            Kind::Local(device) => (format!("local:{}", device.id), device.name.clone()),
        };
        Self {
            id,
            name,
            kind,
            state: State::Off,
            volume: None,
            pending_volume: None,
            sending_volume: false,
            volume_set: None,
            delay: Delay::default(),
        }
    }

    /// Takes in the speaker's own volume, asked for at `asked`, in case it was changed somewhere
    /// else. One set here since then, or just before, is newer. Returns whether it changed.
    pub fn volume_reported(&mut self, volume: u8, asked: Instant) -> bool {
        let newer = self.pending_volume.is_some()
            || self.sending_volume
            || self.volume_set.is_some_and(|set| set + VOLUME_SETTLES > asked);
        if newer || self.volume == Some(volume) {
            return false;
        }
        self.volume = Some(volume);
        true
    }

    pub fn is_on(&self) -> bool {
        !matches!(self.state, State::Off)
    }

    /// The id the second HomePod of a stereo pair has when it's listed by itself.
    pub fn partner_id(&self) -> Option<String> {
        match &self.kind {
            Kind::AirPlay { device, .. } => device.partner.as_ref().map(|partner| airplay_id(partner)),
            _ => None,
        }
    }

    /// Whether what's playing includes cover art worth reading for this speaker.
    pub fn shows_artwork(&self) -> bool {
        match self.state {
            State::Off => false,
            State::Connecting(_) => self.kind.shows_artwork(),
            // A Cast device only shows what it was given when it started.
            State::On(ref link) => matches!(link, Link::AirPlay(_)),
        }
    }

    /// Whether this is an AirPlay speaker playing over AirPlay, or ready to.
    pub fn uses_airplay(&self) -> bool {
        matches!(self.kind, Kind::AirPlay { .. }) && !matches!(self.state, State::On(Link::Upnp(_)))
    }

    /// The volume to show, if it's known: AirTandem's own for this computer's speakers, the one
    /// set in AirTandem for AirPlay speakers unless they've reported another, otherwise the speaker's
    /// own.
    pub fn shown_volume(&self, saved: &SpeakerSettings) -> Option<u8> {
        if self.kind.keeps_volume() {
            Some(saved.volume)
        } else if self.uses_airplay() {
            self.volume.or(saved.airplay_volume)
        } else {
            self.volume
        }
    }

    /// An AirPlay speaker says it has changed to `volume`. It's only shown, never saved or sent
    /// back, as the speaker may not use quite the same scale.
    pub fn airplay_volume_reported(&mut self, volume: u8, saved: &SpeakerSettings) {
        let same = saved.airplay_volume.is_some_and(|set| set.abs_diff(volume) <= REPORT_SLACK);
        self.volume = (!same).then_some(volume);
    }

    /// The row the speaker list shows. `has_password` is whether a password is saved for it.
    pub fn row(&self, saved: &SpeakerSettings, has_password: bool) -> String {
        let place = match (&self.kind, &self.state) {
            // Say so when AirPlay didn't work and UPnP did instead.
            (Kind::AirPlay { .. }, State::On(Link::Upnp(_))) => "UPnP",
            (kind, _) => kind.describe(),
        };
        match (&self.state, self.shown_volume(saved)) {
            (State::Off, _) => {
                let limit = match &self.kind {
                    Kind::AirPlay { device, .. } => limit(device.owner_only, device.needs_password, has_password),
                    _ => "",
                };
                format!("{}, {place}, off{limit}", self.name)
            }
            (State::Connecting(_), _) => format!("{}, {place}, connecting", self.name),
            (State::On(_), Some(volume)) => format!("{}, {place}, on, volume {volume}", self.name),
            // It hasn't said how loud it is, and many never do, so one has to be set here.
            (State::On(_), None) if self.uses_airplay() => format!("{}, {place}, on, volume not set", self.name),
            (State::On(_), None) => format!("{}, {place}, on, volume unknown", self.name),
        }
    }
}

/// What the row of an AirPlay speaker that's off says about who can play to it.
fn limit(owner_only: bool, needs_password: bool, has_password: bool) -> &'static str {
    match (owner_only, has_password, needs_password) {
        // A password doesn't help with this.
        (true, ..) => ", same Apple Account only",
        (_, true, _) => ", password saved",
        (_, _, true) => ", password protected",
        _ => "",
    }
}

/// Builds the list of network speakers from what each search found. A speaker that offers both
/// AirPlay and UPnP is listed once, as AirPlay, with UPnP to fall back on. `own` is the identity
/// of this computer's own receiver, which isn't somewhere to send to.
pub fn merge(renderers: Vec<Renderer>, airplay: Vec<AirPlayDevice>, cast: Vec<CastDevice>, own: &str) -> Vec<Kind> {
    let mut renderers: Vec<Option<Renderer>> = renderers.into_iter().filter(|r| r.id != own).map(Some).collect();
    let mut kinds = Vec::new();
    for device in airplay {
        let fallback = renderers
            .iter_mut()
            .find(|r| r.as_ref().is_some_and(|r| r.address == IpAddr::V4(device.address)))
            .and_then(Option::take)
            .map(Box::new);
        kinds.push(Kind::AirPlay { device: Box::new(device), fallback });
    }
    kinds.extend(renderers.into_iter().flatten().map(|r| Kind::Upnp(Box::new(r))));
    kinds.extend(cast.into_iter().map(|d| Kind::Cast(Box::new(d))));
    kinds
}

fn airplay_id(device: &AirPlayDevice) -> String {
    format!("airplay:{}", device.id)
}

/// Adds the speakers a search found to those kept from before. A search can miss that two HomePods
/// are a pair, so one kept by itself gives way to its pair, and one that's half of a pair that's
/// kept isn't listed again. Returns the speakers that gave way, each with its pair's id.
pub fn add_found(kept: &mut Vec<Speaker>, found: Vec<Speaker>) -> Vec<(String, Speaker)> {
    let mut replaced = Vec::new();
    for speaker in found {
        if let Some(partner) = speaker.partner_id() {
            let is_half = |k: &mut Speaker| k.partner_id().is_none() && (k.id == speaker.id || k.id == partner);
            replaced.extend(kept.extract_if(.., is_half).map(|half| (speaker.id.clone(), half)));
        }
        if !kept.iter().any(|k| k.id == speaker.id || k.partner_id().as_ref() == Some(&speaker.id)) {
            kept.push(speaker);
        }
    }
    replaced
}

/// Where the speaker with this id is listed. The second HomePod of a pair is found as the pair.
pub fn position(speakers: &[Speaker], id: &str) -> Option<usize> {
    let itself = speakers.iter().position(|s| s.id == id);
    itself.or_else(|| speakers.iter().position(|s| s.partner_id().as_deref() == Some(id)))
}

/// Moves the second HomePod of each pair in `reconnect`, the speakers to turn back on, to the pair.
/// It isn't listed by itself any more, so it would otherwise wait there for good.
pub fn reconnect_as_pairs(speakers: &[Speaker], reconnect: &mut HashSet<String>) {
    for speaker in speakers {
        if speaker.partner_id().is_some_and(|partner| reconnect.remove(&partner)) && !speaker.is_on() {
            reconnect.insert(speaker.id.clone());
        }
    }
}

pub enum Link {
    Upnp(Box<NetworkLink>),
    AirPlay(Box<airtandem_airplay::Session>),
    Cast(Box<CastLink>),
    Local { output: LocalOutput, gain: Gain },
}

impl Link {
    /// Stops the speaker. Blocks while it's told, so run it off the UI thread.
    pub fn stop(self) {
        match self {
            Self::Upnp(link) => link.stop(),
            Self::AirPlay(session) => session.stop(),
            Self::Cast(link) => link.session.stop(),
            Self::Local { .. } => {}
        }
    }

    /// Passes on what's playing, to speakers that can show it while they play.
    pub fn set_track(&self, track: &NowPlaying) {
        if let Self::AirPlay(session) = self {
            session.set_metadata(airplay_metadata(track));
        }
    }

    /// Passes on that the track was paused or resumed, to speakers with a use for it.
    pub fn set_playing(&self, playing: bool) {
        if let Self::AirPlay(session) = self {
            session.set_playing(playing);
        }
    }
}

/// Stops a speaker on a thread of its own, so the window doesn't wait for the network.
pub fn stop_in_background(link: Link) {
    if matches!(link, Link::Local { .. }) {
        return;
    }
    let _ = std::thread::Builder::new().name("stop".into()).spawn(move || link.stop());
}

/// Serves the hub as an endless WAV file at a private address that only `player` can fetch.
struct Served {
    url: String,
    relay: Relay,
    /// Ends each stream being served. `None` once nothing more may be.
    closers: Arc<Mutex<Option<Vec<TapCloser>>>>,
}

impl Served {
    fn start(player: IpAddr, hub: Arc<Hub>, delay: Delay) -> Result<Self, String> {
        let relay = Relay::start(player).map_err(|e| format!("couldn't start serving audio: {e}"))?;
        let closers = Arc::new(Mutex::new(Some(Vec::new())));
        let opened = Arc::clone(&closers);
        let open: Open = Arc::new(move || {
            let tap = hub.tap_with(delay.clone());
            match opened.lock().unwrap_or_else(PoisonError::into_inner).as_mut() {
                Some(closers) => closers.push(tap.closer()),
                // A request that arrived just as the speaker was turned off.
                None => tap.closer().close(),
            }
            Ok(Body { reader: Box::new(WavStream::new(tap)), length: None })
        });
        let url = relay.publish("audio/wav", "wav", open).map_err(|e| e.to_string())?;
        Ok(Self { url, relay, closers })
    }

    /// Serves the track's cover art, if it has any, and returns where.
    fn publish_artwork(&self, track: &NowPlaying) -> Option<String> {
        let (kind, picture) = track.artwork.clone()?;
        let extension = kind.strip_prefix("image/").unwrap_or_default().to_owned();
        let picture: Arc<[u8]> = picture.into();
        let open: Open = Arc::new(move || {
            tracing::debug!(bytes = picture.len(), "sending the cover art");
            let length = Some(picture.len() as u64);
            Ok(Body { reader: Box::new(std::io::Cursor::new(Arc::clone(&picture))), length })
        });
        self.relay.publish(&kind, &extension, open).ok()
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        self.relay.withdraw(&self.url);
        for closer in self.closers.lock().unwrap_or_else(PoisonError::into_inner).take().into_iter().flatten() {
            closer.close();
        }
    }
}

/// A UPnP speaker playing our stream.
pub struct NetworkLink {
    pub renderer: Renderer,
    served: Served,
}

impl NetworkLink {
    pub fn url(&self) -> &str {
        &self.served.url
    }

    /// Tells the speaker to stop, then stops serving it. A speaker that has moved on to
    /// something else, such as AirPlay or its own app, is left alone.
    pub fn stop(self) {
        if !is_ours(&self.renderer, self.url()) {
            tracing::debug!(speaker = %self.renderer.name, "not stopping a speaker playing something else");
            return;
        }
        if let Err(error) = self.renderer.stop() {
            tracing::debug!(%error, "couldn't stop a speaker");
        }
    }
}

/// A Cast device playing our stream.
pub struct CastLink {
    pub session: airtandem_cast::Session,
    _served: Served,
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

/// Waits up to eight seconds for a speaker to load our stream. Some never say what they're
/// playing, so for those it's enough that they've asked for it.
fn took_over(link: &NetworkLink) -> bool {
    let (renderer, url) = (&link.renderer, link.url());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    while std::time::Instant::now() < deadline {
        if renderer.position().is_ok_and(|p| p.uri == url || (p.uri.is_empty() && link.served.relay.asked(url)))
            && renderer.state().is_ok_and(|s| s != TransportState::Stopped)
        {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    false
}

fn or_default(text: &str) -> String {
    if text.is_empty() { "AirTandem".to_owned() } else { text.to_owned() }
}

fn airplay_metadata(track: &NowPlaying) -> airtandem_airplay::Metadata {
    airtandem_airplay::Metadata {
        title: track.title.clone(),
        artist: track.artist.clone(),
        album: track.album.clone(),
        artwork: track.artwork.clone(),
        playing: track.playing,
    }
}

/// Starts a UPnP speaker playing the hub. Returns the link and the speaker's volume.
fn connect_upnp(
    renderer: Renderer,
    hub: Arc<Hub>,
    delay: Delay,
    track: &NowPlaying,
) -> Result<(Link, Option<u8>), String> {
    let served = Served::start(renderer.address, hub, delay)?;
    let link = NetworkLink { renderer, served };
    let metadata = Metadata {
        title: or_default(&track.title),
        artist: or_default(&track.artist),
        album: track.album.clone(),
        artwork: link.served.publish_artwork(track),
        content_type: "audio/wav".into(),
        ..Metadata::default()
    };
    let didl = metadata.didl(link.url());
    // A speaker busy with another source, such as AirPlay, sometimes ignores the first request
    // or refuses it while it lets go, so a second try follows.
    let mut tries = 0;
    loop {
        tries += 1;
        let started = link.renderer.set_uri(link.url(), &didl).and_then(|()| link.renderer.play());
        match started {
            Ok(()) if took_over(&link) => break,
            Ok(()) if tries >= 2 => return Err("it didn't start playing".into()),
            Err(error) if tries >= 2 => return Err(error.to_string()),
            _ => std::thread::sleep(std::time::Duration::from_secs(2)),
        }
    }
    let volume = link.renderer.volume();
    Ok((Link::Upnp(Box::new(link)), volume))
}

fn connect_cast(
    device: &CastDevice,
    hub: Arc<Hub>,
    delay: Delay,
    track: &NowPlaying,
) -> Result<(Link, Option<u8>), String> {
    let served = Served::start(IpAddr::V4(device.address), hub, delay)?;
    let metadata = airtandem_cast::Metadata {
        title: or_default(&track.title),
        artist: track.artist.clone(),
        album: track.album.clone(),
        image_url: served.publish_artwork(track),
    };
    let session =
        airtandem_cast::Session::start(device, &served.url, "audio/wav", &metadata).map_err(|e| e.to_string())?;
    let volume = session.volume();
    Ok((Link::Cast(Box::new(CastLink { session, _served: served })), volume))
}

pub enum ConnectError {
    /// The AirPlay speaker wants a password, or a different one.
    Password,
    /// The AirPlay speaker won't take audio from devices it hasn't paired with. `owner_only` means
    /// it only takes it from devices signed in to its owner's account.
    Refused {
        mac: bool,
        apple_tv: bool,
        owner_only: bool,
    },
    Failed(String),
}

/// Starts a network speaker playing the hub. Returns the link and, for speakers that keep their
/// own, the speaker's volume.
pub fn connect(
    kind: Kind,
    hub: Arc<Hub>,
    delay: Delay,
    airplay_volume: Option<u8>,
    password: Option<String>,
    credentials: Option<Credentials>,
    track: &NowPlaying,
) -> Result<(Link, Option<u8>), ConnectError> {
    match kind {
        Kind::Upnp(renderer) => connect_upnp(*renderer, hub, delay, track).map_err(ConnectError::Failed),
        Kind::Cast(device) => connect_cast(&device, hub, delay, track).map_err(ConnectError::Failed),
        Kind::AirPlay { device, fallback } => {
            let tap = hub.tap_with(delay.clone());
            let closer = tap.closer();
            let metadata = airplay_metadata(track);
            let started = airtandem_airplay::Session::start(
                &device,
                tap,
                airplay_volume,
                &metadata,
                password.as_deref(),
                credentials.as_ref(),
            );
            match started {
                Ok(session) => {
                    // A Sonos doesn't send its volume when it starts, but it can be asked over UPnP,
                    // where the scale is the same.
                    let ask = device.sonos && airplay_volume.is_none();
                    let volume = fallback.filter(|_| ask).and_then(|renderer| renderer.volume());
                    tracing::debug!(speaker = %device.name, ask, ?volume, "volume when it was turned on");
                    Ok((Link::AirPlay(Box::new(session)), volume))
                }
                Err(airtandem_airplay::Error::PasswordNeeded) => Err(ConnectError::Password),
                Err(error) => {
                    closer.close();
                    let refused = match error {
                        airtandem_airplay::Error::PairingNeeded => Some(false),
                        airtandem_airplay::Error::OwnerOnly => Some(true),
                        _ => None,
                    }
                    .map(|owner_only| ConnectError::Refused {
                        mac: device.is_mac(),
                        apple_tv: device.is_apple_tv(),
                        owner_only,
                    });
                    let failed = |reason: String| refused.unwrap_or(ConnectError::Failed(reason));
                    let Some(renderer) = fallback else { return Err(failed(error.to_string())) };
                    tracing::info!(%error, speaker = %device.name, "AirPlay failed, so trying UPnP");
                    connect_upnp(*renderer, hub, delay, track)
                        .map_err(|upnp| failed(format!("{error}, and over UPnP {upnp}")))
                }
            }
        }
        Kind::Local(_) => Err(ConnectError::Failed("this computer's speakers don't connect over the network".into())),
    }
}

/// Starts a sound device on this computer playing the hub.
pub fn connect_local(device: &Device, hub: &Hub, volume: u8, delay: Delay) -> Result<Link, String> {
    let gain = Gain::new(f32::from(volume) / 100.0);
    let output = LocalOutput::start(Some(device.id.clone()), hub.tap_with(delay), gain.clone())?;
    Ok(Link::Local { output, gain })
}

#[cfg(test)]
mod tests {
    use airtandem_upnp::Receiver;

    use super::*;

    /// A HomePod by itself, or with its partner.
    fn homepod(id: &str, partner: Option<&str>) -> Speaker {
        let device = |id: &str, partner| AirPlayDevice {
            name: "Office".into(),
            id: id.into(),
            model: "AudioAccessory5,1".into(),
            address: std::net::Ipv4Addr::LOCALHOST,
            port: 7000,
            needs_password: false,
            plain_audio: true,
            airplay2: true,
            owner_only: false,
            sonos: false,
            partner,
        };
        let partner = partner.map(|id| Box::new(device(id, None)));
        Speaker::new(Kind::AirPlay { device: Box::new(device(id, partner)), fallback: None })
    }

    fn on(mut speaker: Speaker) -> Speaker {
        speaker.state = State::Connecting(1);
        speaker
    }

    fn ids(speakers: &[Speaker]) -> Vec<(&str, bool)> {
        speakers.iter().map(|s| (s.id.as_str(), s.partner_id().is_some())).collect()
    }

    #[test]
    fn a_homepod_on_by_itself_gives_way_to_its_pair() {
        // Either half may have been the only one found before, or both by themselves.
        for halves in [vec!["A"], vec!["B"], vec!["A", "B"]] {
            let mut kept: Vec<Speaker> = halves.iter().map(|id| on(homepod(id, None))).collect();
            kept.push(on(homepod("C", None)));
            let replaced = add_found(&mut kept, vec![homepod("A", Some("B")), homepod("C", None)]);
            assert_eq!(ids(&kept), [("airplay:C", false), ("airplay:A", true)]);
            let replaced: Vec<_> = replaced.iter().map(|(pair, half)| (pair.as_str(), half.id.as_str())).collect();
            let expected: Vec<String> = halves.iter().map(|id| format!("airplay:{id}")).collect();
            assert_eq!(replaced, expected.iter().map(|id| ("airplay:A", id.as_str())).collect::<Vec<_>>());
        }
    }

    #[test]
    fn a_pair_thats_on_stays_when_a_search_misses_that_its_one() {
        let mut kept = vec![on(homepod("A", Some("B")))];
        let replaced = add_found(&mut kept, vec![homepod("A", None), homepod("B", None), homepod("C", None)]);
        assert!(replaced.is_empty());
        assert_eq!(ids(&kept), [("airplay:A", true), ("airplay:C", false)]);
        // Found again as it is, it isn't restarted.
        assert!(add_found(&mut kept, vec![homepod("A", Some("B"))]).is_empty());
        assert_eq!(kept.len(), 2);
    }

    #[test]
    fn a_speaker_is_found_again_when_the_list_changes() {
        let listed = [homepod("C", None), homepod("A", Some("B"))];
        assert_eq!(position(&listed, "airplay:C"), Some(0));
        assert_eq!(position(&listed, "airplay:A"), Some(1));
        // Joined to its pair since.
        assert_eq!(position(&listed, "airplay:B"), Some(1));
        assert_eq!(position(&listed, "airplay:D"), None);
        // Listed by itself, that's the one meant.
        assert_eq!(position(&[homepod("A", Some("B")), homepod("B", None)], "airplay:B"), Some(1));
    }

    #[test]
    fn the_second_homepod_isnt_left_waiting_to_be_turned_on() {
        let saved = |ids: &[&str]| ids.iter().map(|id| format!("airplay:{id}")).collect::<HashSet<_>>();
        for before in [saved(&["A", "B", "D"]), saved(&["B", "D"])] {
            let mut reconnect = before;
            reconnect_as_pairs(&[homepod("A", Some("B"))], &mut reconnect);
            assert_eq!(reconnect, saved(&["A", "D"]));
        }
        // Already on, so there's nothing to turn on.
        let mut reconnect = saved(&["B", "D"]);
        reconnect_as_pairs(&[on(homepod("A", Some("B")))], &mut reconnect);
        assert_eq!(reconnect, saved(&["D"]));
        // Not a pair, so both are turned on as before.
        let mut reconnect = saved(&["A", "B"]);
        reconnect_as_pairs(&[homepod("A", None), homepod("B", None)], &mut reconnect);
        assert_eq!(reconnect, saved(&["A", "B"]));
    }

    #[test]
    fn a_speaker_that_is_off_says_who_can_play_to_it() {
        assert_eq!(limit(false, false, false), "");
        assert_eq!(limit(false, true, false), ", password protected");
        assert_eq!(limit(false, true, true), ", password saved");
        // Some only ask for one when they're turned on.
        assert_eq!(limit(false, false, true), ", password saved");
        assert_eq!(limit(true, true, true), ", same Apple Account only");
    }

    #[test]
    fn only_airplay_rows_mention_a_password() {
        let speaker = Speaker::new(Kind::Local(Device { id: "id".into(), name: "Headphones".into() }));
        assert_eq!(speaker.row(&SpeakerSettings::default(), true), "Headphones, this computer, off");
    }

    #[test]
    fn this_computers_own_receiver_is_left_out() {
        let own = format!("uuid:own-{}", std::process::id());
        let receiver = Receiver::start("Own receiver", &own, 0, Arc::new(|_| {})).unwrap();
        let location = format!("http://127.0.0.1:{}/description.xml", receiver.port());
        let renderer = Renderer::from_location(&location.parse().unwrap()).unwrap();
        assert!(merge(vec![renderer.clone()], Vec::new(), Vec::new(), &own).is_empty());
        assert_eq!(merge(vec![renderer], Vec::new(), Vec::new(), "").len(), 1);
    }

    #[test]
    fn a_reported_airplay_volume_is_shown_unless_its_the_one_set_here() {
        let device = AirPlayDevice {
            name: "Denon".into(),
            id: "AA".into(),
            model: "Denon CEOL".into(),
            address: std::net::Ipv4Addr::LOCALHOST,
            port: 7000,
            needs_password: false,
            plain_audio: true,
            airplay2: true,
            owner_only: false,
            partner: None,
            sonos: false,
        };
        let mut speaker = Speaker::new(Kind::AirPlay { device: Box::new(device), fallback: None });
        let mut saved = SpeakerSettings::default();
        speaker.airplay_volume_reported(15, &saved);
        assert_eq!(speaker.shown_volume(&saved), Some(15));
        saved.airplay_volume = Some(17);
        // What a Denon given 17 says, over and over.
        speaker.airplay_volume_reported(14, &saved);
        assert_eq!(speaker.shown_volume(&saved), Some(17));
        speaker.airplay_volume_reported(25, &saved);
        assert_eq!(speaker.shown_volume(&saved), Some(25));
        assert_eq!(saved.airplay_volume, Some(17));
    }
}
