//! Streaming live audio to AirPlay receivers.
//!
//! Receivers that take unencrypted audio get AirPlay 1: uncompressed ALAC over RTP, controlled over
//! RTSP, with an optional password. Receivers that insist on AirPlay 2, such as Apple TVs and
//! Macs, get transient pairing, which works when they're set to let anyone on the network play. An
//! Apple TV that wants a code is paired with once, and recognises AirTandem after that.
//! The protocol details follow pyatv and RAOP-Player.

mod code;
mod nowplaying;
pub mod pairing;
mod ptp;
pub mod remote;
mod rtsp;
mod stream;

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use airtandem_audio::Tap;
pub use code::{Credentials, Pairing};
use pairing::{HapCipher, derive_key};
use remote::RemoteCommand;
use rtsp::{Response, Rtsp};
use stream::{AudioCipher, Ports, Receiver, Sockets, Streamer};
use tracing::{debug, info, warn};

/// A receiver found on the network.
#[derive(Debug, Clone)]
pub struct AirPlayDevice {
    pub name: String,
    /// The hardware address the receiver advertises, which stays the same across restarts.
    pub id: String,
    pub model: String,
    pub address: Ipv4Addr,
    pub port: u16,
    pub needs_password: bool,
    /// Whether it takes AirPlay 1's unencrypted audio.
    pub plain_audio: bool,
    /// Whether its features say it speaks AirPlay 2.
    pub airplay2: bool,
    /// Whether it only lets in devices signed in to its owner's account, as a Mac does when
    /// AirPlay is allowed for the current user only. Nothing else can pair with it.
    pub owner_only: bool,
    /// The other HomePod, if this is one of a stereo pair. Each plays its own side of the stereo
    /// audio both are sent.
    pub partner: Option<Box<Self>>,
    /// Whether Sonos made it. A volume changed on a Sonos is only a request, which does nothing
    /// until it's sent back. Others have already changed, and sending it back can change it again.
    pub sonos: bool,
}

impl AirPlayDevice {
    /// Apple's own receivers, which are happier with AirPlay 2.
    fn is_apple(&self) -> bool {
        ["AppleTV", "AudioAccessory", "Mac", "iMac"].iter().any(|prefix| self.model.starts_with(prefix))
    }

    /// Whether it's a Mac, whose AirPlay Receiver settings differ from an Apple TV's.
    pub fn is_mac(&self) -> bool {
        ["Mac", "iMac"].iter().any(|prefix| self.model.starts_with(prefix))
    }

    pub fn is_apple_tv(&self) -> bool {
        self.model.starts_with("AppleTV")
    }

    /// Whether it's a HomePod, which passes on touches and what Siri hears.
    fn is_homepod(&self) -> bool {
        self.model.starts_with("AudioAccessory")
    }

    /// Whether it's one of the newer Sonos speakers. They accept AirPlay 1, and AirPlay 2 without
    /// PTP, but have played neither since Sonos updated them.
    fn needs_ptp(&self) -> bool {
        ["Era ", "Move 2", "Roam 2", "Arc Ultra"].iter().any(|prefix| self.model.starts_with(prefix))
    }

    /// The versions to try, best first. `AIRTANDEM_AIRPLAY_VERSION` set to 1, 2 or ptp forces one,
    /// for testing.
    fn versions(&self) -> Vec<Version> {
        match std::env::var("AIRTANDEM_AIRPLAY_VERSION").as_deref() {
            Ok("1") => return vec![Version::One],
            Ok("2") => return vec![Version::Two],
            Ok("ptp") => return vec![Version::TwoPtp],
            _ => {}
        }
        if self.needs_ptp() {
            return vec![Version::TwoPtp];
        }
        // Older ones play either, but only stay in step with the newer ones if they use the same.
        if self.sonos && self.airplay2 {
            return vec![Version::TwoPtp, Version::One];
        }
        match (self.plain_audio, self.airplay2) {
            (true, true) if self.is_apple() => vec![Version::Two, Version::One],
            (true, _) | (false, false) => vec![Version::One],
            (false, true) => vec![Version::Two],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Version {
    One,
    Two,
    /// AirPlay 2, with the speaker following this computer's PTP clock.
    TwoPtp,
}

impl Version {
    fn number(self) -> u8 {
        if self == Self::One { 1 } else { 2 }
    }
}

/// Parses the features field: one hex number, or two separated by a comma, low half first.
fn features(text: &str) -> u64 {
    let parse = |part: &str| {
        let part = part.trim();
        let digits = part.strip_prefix("0x").or_else(|| part.strip_prefix("0X")).unwrap_or(part);
        u64::from_str_radix(digits, 16).unwrap_or(0)
    };
    match text.split_once(',') {
        Some((low, high)) => parse(low) | (parse(high) << 32),
        None => parse(text),
    }
}

/// A hardware address without separators, in capitals, so `BE:D1:E5:BA:76:50` and `BED1E5BA7650`
/// match.
fn plain_id(id: &str) -> String {
    id.chars().filter(char::is_ascii_hexdigit).map(|c| c.to_ascii_uppercase()).collect()
}

/// The receivers whose AirPlay record says only their owner's devices may play. Only the newer
/// `_airplay._tcp` record carries the access setting: `act=2` is a Mac's "Current User".
fn owner_only_ids(found: &[airtandem_mdns::Found]) -> Vec<String> {
    found.iter().filter(|f| f.txt("act") == Some("2")).filter_map(|f| f.txt("deviceid").map(plain_id)).collect()
}

/// Joins the two HomePods of each stereo pair into one receiver, going by their AirPlay records:
/// `tsid` is the same for both, and `gpn` is the pair's name. Which one takes the lead, and so gives
/// the pair its id, mustn't change between searches, so it's the one with the lowest hardware
/// address.
fn join_pairs(mut devices: Vec<AirPlayDevice>, records: &[airtandem_mdns::Found]) -> Vec<AirPlayDevice> {
    let record = |device: &AirPlayDevice| {
        records.iter().find(|r| r.txt("deviceid").is_some_and(|id| plain_id(id) == plain_id(&device.id)))
    };
    let pair_id = |device: &AirPlayDevice| {
        let id = record(device)?.txt("tsid").filter(|id| !id.is_empty())?;
        device.model.starts_with("AudioAccessory").then(|| id.to_owned())
    };
    devices.sort_by_key(|d| plain_id(&d.id));
    let ids: Vec<Option<String>> = devices.iter().map(pair_id).collect();
    let mut joined: Vec<(Option<String>, AirPlayDevice)> = Vec::new();
    for (device, id) in devices.into_iter().zip(&ids) {
        let is_pair = id.is_some() && ids.iter().filter(|other| *other == id).count() == 2;
        match joined.iter_mut().find(|(lead, _)| is_pair && lead == id) {
            Some((_, lead)) => {
                let named = |d: &AirPlayDevice| record(d)?.txt("gpn").filter(|n| !n.is_empty()).map(str::to_owned);
                if let Some(name) = named(lead).or_else(|| named(&device)) {
                    lead.name = name;
                }
                lead.needs_password |= device.needs_password;
                lead.owner_only |= device.owner_only;
                lead.partner = Some(Box::new(device));
            }
            None => joined.push((id.clone(), device)),
        }
    }
    joined.into_iter().map(|(_, device)| device).collect()
}

/// The receivers whose AirPlay record says Sonos made them.
fn sonos_ids(found: &[airtandem_mdns::Found]) -> Vec<String> {
    found
        .iter()
        .filter(|f| f.txt("manufacturer") == Some("Sonos"))
        .filter_map(|f| f.txt("deviceid").map(plain_id))
        .collect()
}

/// Looks for receivers for up to `wait`.
pub fn discover(wait: Duration) -> Vec<AirPlayDevice> {
    let records = thread::spawn(move || airtandem_mdns::browse("_airplay._tcp.local.", wait));
    let mut devices: Vec<AirPlayDevice> = airtandem_mdns::browse("_raop._tcp.local.", wait)
        .into_iter()
        .map(|found| {
            let (id, name) = found.instance.split_once('@').map_or_else(
                || (found.instance.clone(), found.instance.clone()),
                |(id, name)| (id.to_owned(), name.to_owned()),
            );
            let encryption = found.txt("et").unwrap_or("0");
            let feature_bits = features(found.txt("ft").or_else(|| found.txt("sf")).unwrap_or("0"));
            AirPlayDevice {
                name,
                id,
                model: found.txt("am").unwrap_or_default().to_owned(),
                address: found.address,
                port: found.port,
                needs_password: found.txt("pw").is_some_and(|p| p == "true" || p == "1"),
                plain_audio: encryption.split(',').any(|e| e.trim() == "0"),
                airplay2: feature_bits & ((1 << 38) | (1 << 48)) != 0,
                owner_only: false,
                partner: None,
                sonos: false,
            }
        })
        .collect();
    let records = records.join().unwrap_or_default();
    let owner_only = owner_only_ids(&records);
    let sonos = sonos_ids(&records);
    for device in &mut devices {
        device.owner_only = owner_only.contains(&plain_id(&device.id));
        device.sonos = sonos.contains(&plain_id(&device.id));
    }
    let mut devices = join_pairs(devices, &records);
    devices.sort_by_key(|d| d.name.to_lowercase());
    devices
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Metadata {
    pub title: String,
    pub artist: String,
    pub album: String,
    /// The picture's type, such as image/jpeg, and its bytes.
    pub artwork: Option<(String, Vec<u8>)>,
    /// Whether it's playing, if that's known.
    pub playing: Option<bool>,
}

#[derive(Debug)]
pub enum Error {
    /// The receiver wants a password and none was given, or it was wrong.
    PasswordNeeded,
    /// The receiver only allows devices it has paired with, or has forgotten this one. An Apple TV
    /// can be paired with using [`Pairing`].
    PairingNeeded,
    /// The code typed in isn't the one the receiver showed.
    WrongCode,
    /// The receiver only allows devices signed in to its owner's account, which AirTandem can't
    /// be. A Mac does this when AirPlay is allowed for the current user only.
    OwnerOnly,
    Failed(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PasswordNeeded => f.write_str("the speaker needs a password"),
            Self::PairingNeeded => f.write_str("the speaker only accepts devices paired with it"),
            Self::WrongCode => f.write_str("the code was wrong"),
            Self::OwnerOnly => f.write_str("the speaker only accepts devices signed in to its owner's account"),
            Self::Failed(reason) => f.write_str(reason),
        }
    }
}

impl std::error::Error for Error {}

impl From<String> for Error {
    fn from(reason: String) -> Self {
        Self::Failed(reason)
    }
}

impl From<&str> for Error {
    fn from(reason: &str) -> Self {
        Self::Failed(reason.to_owned())
    }
}

type Result<T> = std::result::Result<T, Error>;

/// AirPlay volume in decibels: -30 to 0, or -144 for silence.
fn volume_db(volume: u8) -> f32 {
    if volume == 0 { -144.0 } else { -30.0 + 30.0 * f32::from(volume.min(100)) / 100.0 }
}

/// The volume from 0 to 100 for one in decibels.
fn volume_from_db(db: f32) -> u8 {
    ((db + 30.0) / 30.0 * 100.0).round().clamp(0.0, 100.0) as u8
}

fn check(response: &Response, what: &str) -> Result<()> {
    match response.status {
        200..=299 => Ok(()),
        401 => Err(Error::PasswordNeeded),
        403 | 470 => Err(Error::PairingNeeded),
        status => Err(Error::Failed(format!("the speaker refused {what} ({status})"))),
    }
}

/// DMAP, the tag format track details travel in: a four-letter name, a big-endian length, then
/// the value.
fn dmap(name: &[u8; 4], value: &[u8]) -> Vec<u8> {
    let mut out = name.to_vec();
    out.extend_from_slice(&(value.len() as u32).to_be_bytes());
    out.extend_from_slice(value);
    out
}

fn dmap_listing(metadata: &Metadata) -> Vec<u8> {
    let mut items = Vec::new();
    for (tag, text) in [(b"minm", &metadata.title), (b"asar", &metadata.artist), (b"asal", &metadata.album)] {
        if !text.is_empty() {
            items.extend(dmap(tag, text.as_bytes()));
        }
    }
    dmap(b"mlit", &items)
}

/// What the session thread is asked to do.
enum Command {
    Volume(u8),
    Metadata(Box<Metadata>),
    Playing(bool),
}

/// The control connection to one receiver.
struct Control {
    rtsp: Rtsp,
    version: Version,
    password: Option<String>,
    /// The session's UUID, for a HomePod that's told what's playing.
    now_playing: Option<String>,
}

impl Control {
    fn session_headers(&self) -> Vec<(&'static str, String)> {
        self.rtsp.session.iter().map(|session| ("Session", session.clone())).collect()
    }

    fn set_volume(&mut self, volume: u8) -> Result<()> {
        let body = format!("volume: {:.6}\r\n", volume_db(volume));
        let headers = self.session_headers();
        let password = self.password.clone();
        let response = self.rtsp.request(
            "SET_PARAMETER",
            None,
            &headers,
            Some(("text/parameters", body.as_bytes())),
            password.as_deref(),
        )?;
        check(&response, "the volume")
    }

    /// `rtp_time` is when in the stream the track details apply.
    fn set_metadata(&mut self, metadata: &Metadata, rtp_time: u32) -> Result<()> {
        let mut headers = self.session_headers();
        headers.push(("RTP-Info", format!("rtptime={rtp_time}")));
        let listing = dmap_listing(metadata);
        let password = self.password.clone();
        let response = self.rtsp.request(
            "SET_PARAMETER",
            None,
            &headers,
            Some(("application/x-dmap-tagged", &listing)),
            password.as_deref(),
        )?;
        check(&response, "the track details")?;
        if let Some((kind, picture)) = &metadata.artwork {
            let response =
                self.rtsp.request("SET_PARAMETER", None, &headers, Some((kind, picture)), password.as_deref())?;
            check(&response, "the artwork")?;
        }
        Ok(())
    }

    /// Introduces AirTandem to a HomePod and says which commands it takes.
    fn introduce(&mut self) {
        if let Some(session) = &self.now_playing {
            let messages = nowplaying::introduction(session, &self.rtsp.dacp_id, &uuid());
            self.tell(&messages);
        }
    }

    /// Tells a HomePod what's playing. Other speakers aren't told this way.
    fn tell(&mut self, messages: &[plist::Value]) {
        if self.now_playing.is_none() {
            return;
        }
        for message in messages {
            let sent = plist_body(message).and_then(|body| {
                let body = Some(("application/x-apple-binary-plist", body.as_slice()));
                Ok(self.rtsp.request("POST", Some("/command"), &[], body, None)?)
            });
            match sent {
                Ok(response) if (200..300).contains(&response.status) => {}
                Ok(response) => debug!("the speaker answered what's playing with {}", response.status),
                Err(e) => {
                    debug!("couldn't tell the speaker what's playing: {e}");
                    return;
                }
            }
        }
    }

    /// Checks the speaker is still listening: AirPlay 2 expects feedback, and AirPlay 1 is asked
    /// its options. A speaker that has closed the connection, as many do when another sender takes
    /// over, gives an error. What it answers doesn't matter.
    fn keep_alive(&mut self) -> bool {
        let password = self.password.clone();
        let (method, uri) =
            if self.version != Version::One { ("POST", Some("/feedback")) } else { ("OPTIONS", Some("*")) };
        match self.rtsp.request(method, uri, &[], None, password.as_deref()) {
            Ok(_) => true,
            Err(e) => {
                debug!("the speaker didn't answer {method}: {e}");
                false
            }
        }
    }

    fn teardown(&mut self) {
        let headers = self.session_headers();
        let password = self.password.clone();
        let _ = self.rtsp.request("TEARDOWN", None, &headers, None, password.as_deref());
    }
}

/// Threads that must keep running alongside the audio: timing answers and, for AirPlay 2, the
/// event channel. They stop when this is dropped.
struct Background {
    timing_stop: Arc<AtomicBool>,
    timing_thread: Option<JoinHandle<()>>,
    events: Option<EventChannel>,
    /// Keeps the speaker told the time, if it follows the PTP clock.
    following: Option<ptp::Following>,
}

impl Drop for Background {
    fn drop(&mut self) {
        self.events = None;
        self.timing_stop.store(true, Ordering::Release);
        if let Some(thread) = self.timing_thread.take() {
            let _ = thread.join();
        }
    }
}

/// Everything that's set up before the audio starts.
struct Setup {
    rtsp: Rtsp,
    sockets: Sockets,
    heard: Arc<Mutex<Instant>>,
    ports: Ports,
    cipher: Option<AudioCipher>,
    background: Background,
    /// The session's UUID, for a HomePod.
    now_playing: Option<String>,
}

fn parse_transport(header: &str, name: &str) -> Option<u16> {
    header.split(';').find_map(|part| part.trim().strip_prefix(&format!("{name}="))?.parse().ok())
}

/// Opens the control connection.
fn reach(device: &AirPlayDevice) -> std::io::Result<Rtsp> {
    let mut rtsp = Rtsp::connect(SocketAddr::from((device.address, device.port)))?;
    if device.is_apple_tv() {
        rtsp.call_itself_airplay();
    }
    Ok(rtsp)
}

fn begin(device: &AirPlayDevice) -> Result<(Rtsp, Sockets)> {
    let rtsp = reach(device).map_err(|e| Error::Failed(format!("couldn't reach the speaker: {e}")))?;
    let sockets = Sockets::bind(rtsp.local).map_err(|e| Error::Failed(format!("couldn't open a port: {e}")))?;
    Ok((rtsp, sockets))
}

fn start_timing(sockets: &Sockets) -> Result<(Background, Arc<Mutex<Instant>>)> {
    let socket = sockets.timing.try_clone().map_err(|e| Error::Failed(e.to_string()))?;
    let (timing_stop, heard, thread) = Streamer::answer_timing(socket);
    Ok((Background { timing_stop, timing_thread: Some(thread), events: None, following: None }, heard))
}

fn setup_one(device: &AirPlayDevice, password: Option<&str>) -> Result<Setup> {
    let (mut rtsp, sockets) = begin(device)?;
    let (local, remote) = (rtsp.local, rtsp.remote);
    let response = rtsp.request("OPTIONS", Some("*"), &[], None, password)?;
    // Some receivers only ask for the password at ANNOUNCE, so don't give up on OPTIONS yet.
    if response.status != 401 {
        check(&response, "the connection")?;
    }
    let sdp = format!(
        "v=0\r\no=AirTandem {id} 0 IN IP4 {local}\r\ns=AirTandem\r\nc=IN IP4 {remote}\r\nt=0 0\r\nm=audio 0 RTP/AVP 96\r\n\
         a=rtpmap:96 AppleLossless\r\na=fmtp:96 352 0 16 40 10 14 2 255 0 0 44100\r\n",
        id = rtsp.session_id
    );
    let response = rtsp.request("ANNOUNCE", None, &[], Some(("application/sdp", sdp.as_bytes())), password)?;
    check(&response, "the audio format")?;

    let (background, heard) = start_timing(&sockets)?;
    let transport = format!(
        "RTP/AVP/UDP;unicast;interleaved=0-1;mode=record;control_port={};timing_port={}",
        sockets.control_port(),
        sockets.timing_port()
    );
    let response = rtsp.request("SETUP", None, &[("Transport", transport)], None, password)?;
    check(&response, "the stream")?;
    let reply = response.header("transport").unwrap_or_default().to_owned();
    let audio_port = parse_transport(&reply, "server_port").ok_or("the speaker didn't say where to send audio")?;
    let control_port = parse_transport(&reply, "control_port").unwrap_or(audio_port + 1);
    rtsp.session = response.header("session").map(|s| s.split(';').next().unwrap_or(s).to_owned());
    Ok(Setup {
        rtsp,
        sockets,
        heard,
        ports: Ports {
            audio: SocketAddr::from((device.address, audio_port)),
            control: SocketAddr::from((device.address, control_port)),
        },
        cipher: None,
        background,
        now_playing: None,
    })
}

fn plist_body(value: &plist::Value) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    value.to_writer_binary(&mut body).map_err(|e| Error::Failed(format!("couldn't write the setup request: {e}")))?;
    Ok(body)
}

fn plist_reply(response: &Response) -> Result<plist::Dictionary> {
    plist::from_bytes::<plist::Dictionary>(&response.body)
        .map_err(|e| Error::Failed(format!("the speaker's setup answer made no sense: {e}")))
}

fn integer(dictionary: &plist::Dictionary, key: &str) -> Option<u16> {
    dictionary.get(key)?.as_unsigned_integer().and_then(|n| u16::try_from(n).ok())
}

fn uuid() -> String {
    let mut bytes = [0u8; 16];
    let _ = getrandom::fill(&mut bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02X}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..32])
}

/// The largest event a receiver may send. The ones that matter are far smaller.
const MAX_EVENT: usize = 1024 * 1024;

/// The connection an AirPlay 2 receiver sends events over, such as a touch on a HomePod. Every
/// event needs a polite answer.
struct EventChannel {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl EventChannel {
    /// Commands are passed on as coming from the session numbered `remote`.
    fn open(address: SocketAddr, shared: &[u8], remote: u32) -> Result<Self> {
        // Some receivers open the port a moment after saying where it is.
        let mut stream = None;
        for _ in 0..5 {
            match TcpStream::connect_timeout(&address, Duration::from_secs(5)) {
                Ok(connected) => {
                    stream = Some(connected);
                    break;
                }
                Err(_) => thread::sleep(Duration::from_secs(1)),
            }
        }
        let stream = stream.ok_or("couldn't open the speaker's event channel")?;
        let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
        // The receiver writes with its write key, which is our read key, and the other way round.
        let cipher = HapCipher::new(
            &derive_key(shared, "Events-Salt", "Events-Read-Encryption-Key"),
            &derive_key(shared, "Events-Salt", "Events-Write-Encryption-Key"),
        );
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let thread =
            thread::spawn(move || answer_events(stream, cipher, &stopping, |command| remote::deliver(command, remote)));
        Ok(Self { stop, thread: Some(thread) })
    }
}

impl Drop for EventChannel {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn header_value<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines()
        .filter_map(|l| l.split_once(':'))
        .find(|(n, _)| n.trim().eq_ignore_ascii_case(name))
        .map(|(_, v)| v.trim())
}

fn answer_events(mut stream: TcpStream, mut cipher: HapCipher, stop: &AtomicBool, act: impl Fn(RemoteCommand)) {
    use std::io::{Read, Write};
    let mut received = Vec::new();
    let mut chunk = [0u8; 4096];
    while !stop.load(Ordering::Acquire) {
        let count = match stream.read(&mut chunk) {
            Ok(0) => return,
            Ok(count) => count,
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => continue,
            Err(_) => return,
        };
        let opened = match cipher.decrypt(&chunk[..count]) {
            Ok(opened) => opened,
            Err(error) => {
                warn!("stopped reading a speaker's events: {error}");
                return;
            }
        };
        received.extend(opened);
        while let Some(end) = received.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&received[..end]).into_owned();
            let length: usize = header_value(&head, "content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
            if length > MAX_EVENT {
                return;
            }
            if received.len() < end + 4 + length {
                break;
            }
            let command = RemoteCommand::from_event(&received[end + 4..end + 4 + length]);
            received.drain(..end + 4 + length);
            let cseq = header_value(&head, "cseq").unwrap_or_default();
            debug!("speaker event: {} ({length} bytes)", head.lines().next().unwrap_or_default());
            let reply = format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\nContent-Length: 0\r\nAudio-Latency: 0\r\n\r\n");
            if stream.write_all(&cipher.encrypt(reply.as_bytes())).is_err() {
                return;
            }
            if let Some(command) = command {
                act(command);
            }
        }
    }
}

/// How a sender describes its clock to a receiver.
fn timing_peer(clock: &ptp::Clock, local: IpAddr) -> plist::Dictionary {
    let mut peer = plist::Dictionary::new();
    peer.insert("ID".into(), uuid().into());
    peer.insert("DeviceType".into(), 0u64.into());
    // Property lists only have signed numbers this large.
    peer.insert("ClockID".into(), clock.id.cast_signed().into());
    peer.insert("SupportsClockPortMatchingOverride".into(), false.into());
    peer.insert("Addresses".into(), plist::Value::Array(vec![local.to_string().into()]));
    peer
}

/// Pairs for this connection only, and returns the shared secret that keys it.
fn pair_for_now(rtsp: &mut Rtsp, device: &AirPlayDevice) -> Result<Vec<u8>> {
    let pairing_headers = [("X-Apple-HKP", "4".to_owned()), ("Connection", "keep-alive".to_owned())];
    // Older receivers don't know this, and that's fine. An Apple TV would show a code that nobody is
    // going to be asked for.
    if !device.is_apple_tv() {
        let _ = rtsp.request("POST", Some("/pair-pin-start"), &pairing_headers, None, None);
    }
    let first = pairing::transient_start();
    let response =
        rtsp.request("POST", Some("/pair-setup"), &pairing_headers, Some(("application/octet-stream", &first)), None)?;
    match response.status {
        200..=299 => {}
        401 | 403 | 470 => return Err(Error::PairingNeeded),
        status => return Err(Error::Failed(format!("the speaker refused to pair ({status})"))),
    }
    let (body, shared) = pairing::transient_step(&response.body)
        .map_err(|e| if e.contains("refused") { Error::PairingNeeded } else { Error::Failed(e) })?;
    let response =
        rtsp.request("POST", Some("/pair-setup"), &pairing_headers, Some(("application/octet-stream", &body)), None)?;
    let refused = pairing::tlv::find(&pairing::tlv::read(&response.body), pairing::tlv::ERROR).is_some();
    if !(200..300).contains(&response.status) || refused {
        return Err(Error::PairingNeeded);
    }
    Ok(shared)
}

fn setup_two(device: &AirPlayDevice, with_ptp: bool, credentials: Option<&Credentials>) -> Result<Setup> {
    // First, as there's no point in connecting if another program has the clock's ports.
    let clock = with_ptp
        .then(ptp::Clock::get)
        .transpose()
        .map_err(|e| Error::Failed(format!("couldn't start the clock the speaker needs: {e}")))?;
    let (mut rtsp, sockets) = begin(device)?;
    let shared = match credentials {
        Some(credentials) => code::verify(&mut rtsp, credentials)?,
        None => pair_for_now(&mut rtsp, device)?,
    };
    rtsp.encrypt(HapCipher::new(
        &derive_key(&shared, "Control-Salt", "Control-Write-Encryption-Key"),
        &derive_key(&shared, "Control-Salt", "Control-Read-Encryption-Key"),
    ));

    let (mut background, heard) = start_timing(&sockets)?;
    let session = uuid();
    let mut base = plist::Dictionary::new();
    base.insert("sessionUUID".into(), session.as_str().into());
    if let Some(clock) = &clock {
        let peer = timing_peer(clock, rtsp.local);
        base.insert("deviceID".into(), clock.mac.clone().into());
        base.insert("macAddress".into(), clock.mac.clone().into());
        base.insert("timingProtocol".into(), "PTP".into());
        base.insert("timingPeerInfo".into(), peer.clone().into());
        base.insert("timingPeerList".into(), plist::Value::Array(vec![peer.into()]));
        base.insert("groupUUID".into(), uuid().into());
    } else {
        base.insert("deviceID".into(), rtsp.dacp_id.clone().into());
        base.insert("timingPort".into(), u64::from(sockets.timing_port()).into());
        base.insert("timingProtocol".into(), "NTP".into());
    }
    base.insert("isMultiSelectAirPlay".into(), true.into());
    base.insert("groupContainsGroupLeader".into(), false.into());
    base.insert("name".into(), "AirTandem".into());
    // Without this, a HomePod keeps touches and what Siri hears to itself.
    base.insert("senderSupportsRelay".into(), device.is_homepod().into());
    base.insert("statsCollectionEnabled".into(), false.into());
    let body = plist_body(&base.into())?;
    let response = rtsp.request("SETUP", None, &[], Some(("application/x-apple-binary-plist", &body)), None)?;
    check(&response, "the session")?;
    let reply = plist_reply(&response)?;
    let event_port = integer(&reply, "eventPort").ok_or("the speaker didn't give an event port")?;
    debug!("opening the event channel on port {event_port}");
    background.events =
        Some(EventChannel::open(SocketAddr::from((device.address, event_port)), &shared, rtsp.active_remote)?);
    if let Some(clock) = &clock {
        background.following = Some(clock.follow(device.address.into()));
        // With PTP the session starts before the stream is set up, then the speaker is told who
        // else is using the clock.
        check(&rtsp.request("RECORD", None, &[], None, None)?, "playback")?;
        let peers = [device.address.to_string(), rtsp.local.to_string()];
        let body = plist_body(&plist::Value::Array(peers.into_iter().map(Into::into).collect()))?;
        let response = rtsp.request("SETPEERS", None, &[], Some(("/peer-list-changed", &body)), None)?;
        check(&response, "the clock")?;
    }

    let audio_key = derive_key(&shared, "Events-Salt", "Events-Write-Encryption-Key");
    let mut stream = plist::Dictionary::new();
    // ALAC at 44,100 Hz, 16 bits, stereo.
    stream.insert("audioFormat".into(), 0x40000u64.into());
    stream.insert("audioMode".into(), "default".into());
    stream.insert("controlPort".into(), u64::from(sockets.control_port()).into());
    stream.insert("ct".into(), 2u64.into());
    stream.insert("isMedia".into(), true.into());
    stream.insert("latencyMax".into(), 88_200u64.into());
    stream.insert("latencyMin".into(), 11_025u64.into());
    stream.insert("shk".into(), plist::Value::Data(audio_key.to_vec()));
    stream.insert("spf".into(), u64::from(stream::FRAMES_PER_PACKET).into());
    stream.insert("sr".into(), u64::from(stream::SAMPLE_RATE).into());
    stream.insert("type".into(), 0x60u64.into());
    stream.insert("supportsDynamicStreamID".into(), false.into());
    stream.insert("streamConnectionID".into(), u64::from(rtsp.session_id).into());
    let mut request = plist::Dictionary::new();
    request.insert("streams".into(), plist::Value::Array(vec![stream.into()]));
    let body = plist_body(&request.into())?;
    let response = rtsp.request("SETUP", None, &[], Some(("application/x-apple-binary-plist", &body)), None)?;
    check(&response, "the stream")?;
    let reply = plist_reply(&response)?;
    let described = reply
        .get("streams")
        .and_then(plist::Value::as_array)
        .and_then(|s| s.first())
        .and_then(plist::Value::as_dictionary)
        .ok_or("the speaker didn't describe the stream")?;
    let audio_port = integer(described, "dataPort").ok_or("the speaker didn't say where to send audio")?;
    let control_port = integer(described, "controlPort").unwrap_or(audio_port);
    Ok(Setup {
        rtsp,
        sockets,
        heard,
        ports: Ports {
            audio: SocketAddr::from((device.address, audio_port)),
            control: SocketAddr::from((device.address, control_port)),
        },
        cipher: Some(AudioCipher::new(&audio_key)),
        background,
        now_playing: device.is_homepod().then_some(session),
    })
}

/// The versions every one of `devices` can use, in the order the first would try them.
fn shared_versions(devices: &[&AirPlayDevice]) -> Vec<Version> {
    let Some((lead, others)) = devices.split_first() else { return Vec::new() };
    lead.versions().into_iter().filter(|version| others.iter().all(|d| d.versions().contains(version))).collect()
}

/// Sets up every one of `devices` at once with `version`, so none waits long for its audio. If one
/// fails, the rest are let go.
fn set_up_together(
    devices: &[&AirPlayDevice],
    version: Version,
    password: Option<&str>,
    credentials: Option<&Credentials>,
) -> Result<Vec<Setup>> {
    let results: Vec<(&AirPlayDevice, Result<Setup>)> = thread::scope(|scope| {
        let threads: Vec<_> = devices
            .iter()
            .map(|device| {
                let thread = scope.spawn(move || match version {
                    Version::One => setup_one(device, password),
                    Version::Two => setup_two(device, false, credentials),
                    Version::TwoPtp => setup_two(device, true, credentials),
                });
                (*device, thread)
            })
            .collect();
        let failed = |_| Err("the speaker's setup stopped unexpectedly".into());
        threads.into_iter().map(|(device, thread)| (device, thread.join().unwrap_or_else(failed))).collect()
    });
    let mut ready = Vec::new();
    let mut error = None;
    for (device, result) in results {
        match result {
            Ok(setup) => ready.push(setup),
            Err(e) => {
                warn!("AirPlay {} to {} failed: {e}", version.number(), device.name);
                let e = if matches!(e, Error::PairingNeeded) && device.owner_only { Error::OwnerOnly } else { e };
                // Only the password can be asked for, so that matters most.
                if error.is_none() || matches!(e, Error::PasswordNeeded) {
                    error = Some(e);
                }
            }
        }
    }
    let Some(error) = error else { return Ok(ready) };
    for Setup { mut rtsp, .. } in ready {
        let headers: Vec<(&str, String)> = rtsp.session.iter().map(|s| ("Session", s.clone())).collect();
        let _ = rtsp.request("TEARDOWN", None, &headers, None, password);
    }
    Err(error)
}

/// Connects to a receiver, or to both halves of a stereo pair. Tries AirPlay 2 or 1 as they suit,
/// then the other if the first fails. A pair always uses the same version for both, as one half
/// falling back alone could put them out of step.
fn connect(
    devices: &[&AirPlayDevice],
    password: Option<&str>,
    credentials: Option<&Credentials>,
) -> Result<(Vec<Setup>, Version)> {
    let mut last = Error::Failed("the speaker couldn't be set up".into());
    let mut refused = None;
    for version in shared_versions(devices) {
        match set_up_together(devices, version, password, credentials) {
            Ok(ready) => return Ok((ready, version)),
            // A password problem won't go away with the other version.
            Err(Error::PasswordNeeded) => return Err(Error::PasswordNeeded),
            Err(e @ (Error::PairingNeeded | Error::OwnerOnly)) => refused = Some(e),
            Err(e) => last = e,
        }
    }
    // Being refused says more than why the other version failed. Whether only the owner may play is
    // read when speakers are found, so it may have changed since; that's why it's tried anyway.
    Err(refused.unwrap_or(last))
}

/// Audio streaming to one receiver, or to a stereo pair. Ends when stopped or dropped.
pub struct Session {
    commands: Arc<Mutex<Vec<Command>>>,
    stop: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    /// 1 or 2.
    pub version: u8,
    /// The numbers the remote control requests carry, one for each receiver.
    pub active_remotes: Vec<u32>,
}

impl Session {
    /// Connects and starts the audio from `tap`. A volume (0 to 100) is only sent if one is given;
    /// otherwise the receiver keeps its own. A stereo pair only starts if both halves can.
    /// `credentials` are for a receiver that's been paired with using a code.
    pub fn start(
        device: &AirPlayDevice,
        tap: Tap,
        volume: Option<u8>,
        metadata: &Metadata,
        password: Option<&str>,
        credentials: Option<&Credentials>,
    ) -> Result<Self> {
        let devices: Vec<&AirPlayDevice> = std::iter::once(device).chain(device.partner.as_deref()).collect();
        let (ready, version) = connect(&devices, password, credentials)?;
        Self::run(ready, version, tap, volume, metadata, password)
    }

    fn run(
        ready: Vec<Setup>,
        version: Version,
        tap: Tap,
        volume: Option<u8>,
        metadata: &Metadata,
        password: Option<&str>,
    ) -> Result<Self> {
        let mut controls = Vec::new();
        let mut receivers = Vec::new();
        // The threads and sockets that must outlive the session.
        let mut kept = Vec::new();
        for setup in ready {
            let Setup { mut rtsp, sockets, heard, ports, cipher, background, now_playing } = setup;
            // As pyatv does: the receiver is told to record and where the stream begins, and only
            // then do the clock and the audio start. Audio sent before RECORD is dropped, and a
            // receiver still waiting for the first packet it was promised plays nothing.
            let (clock, start) = Streamer::prepare(rtsp.session_id);
            let mut headers: Vec<(&str, String)> = rtsp.session.iter().map(|s| ("Session", s.clone())).collect();
            headers.push(("Range", "npt=0-".to_owned()));
            headers.push(("RTP-Info", format!("seq={};rtptime={}", start.sequence, start.rtp_time)));
            let ptp_clock = background.following.as_ref().map(|f| f.clock.id);
            // With PTP, it's already been told to.
            if ptp_clock.is_none() {
                let response = rtsp.request("RECORD", None, &headers, None, password)?;
                check(&response, "playback")?;
            }
            match rtsp.request("FLUSH", None, &headers, None, password) {
                Ok(response) if !(200..300).contains(&response.status) => {
                    debug!("the speaker answered FLUSH with {}", response.status);
                }
                Ok(_) => {}
                Err(e) => debug!("FLUSH failed: {e}"),
            }
            let control = sockets.control.try_clone().map_err(|e| Error::Failed(e.to_string()))?;
            receivers.push(Receiver { clock, control, ports, cipher, ptp_clock, heard });
            controls.push(Control { rtsp, version, password: password.map(str::to_owned), now_playing });
            kept.push((background, sockets));
        }
        let streamer =
            Streamer::start(tap, receivers).map_err(|e| Error::Failed(format!("couldn't start the audio: {e}")))?;
        let active_remotes = controls.iter().map(|control| control.rtsp.active_remote).collect();
        for control in &mut controls {
            if let Some(volume) = volume
                && let Err(e) = control.set_volume(volume)
            {
                warn!("couldn't set the volume: {e}");
            }
            control.introduce();
            control.tell(&nowplaying::track(metadata));
            if *metadata != Metadata::default()
                && let Err(e) = control.set_metadata(metadata, streamer.rtp_time())
            {
                debug!("the speaker didn't take the track details: {e}");
            }
        }
        info!(ptp = version == Version::TwoPtp, "streaming over AirPlay {}", version.number());

        let commands = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let alive = Arc::new(AtomicBool::new(true));
        let thread = {
            let (commands, stop, alive) = (Arc::clone(&commands), Arc::clone(&stop), Arc::clone(&alive));
            thread::Builder::new()
                .name("airplay-session".into())
                .spawn(move || {
                    let following: Vec<_> =
                        kept.iter().filter_map(|(b, _): &(Background, Sockets)| b.following.as_ref()).collect();
                    session_loop(controls, streamer, &following, &commands, &stop, &alive);
                    // Timing answers and events stop only once the session has been torn down.
                    drop(kept);
                })
                .map_err(|e| Error::Failed(e.to_string()))?
        };
        Ok(Self { commands, stop, alive, thread: Some(thread), version: version.number(), active_remotes })
    }

    /// Whether the receiver is still taking the audio.
    pub fn is_playing(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    pub fn set_volume(&self, volume: u8) {
        self.commands.lock().unwrap_or_else(PoisonError::into_inner).push(Command::Volume(volume));
    }

    pub fn set_metadata(&self, metadata: Metadata) {
        self.commands.lock().unwrap_or_else(PoisonError::into_inner).push(Command::Metadata(Box::new(metadata)));
    }

    /// Says that the same track has been paused or resumed.
    pub fn set_playing(&self, playing: bool) {
        self.commands.lock().unwrap_or_else(PoisonError::into_inner).push(Command::Playing(playing));
    }

    pub fn stop(mut self) {
        self.finish();
    }

    fn finish(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.finish();
    }
}

fn session_loop(
    mut controls: Vec<Control>,
    streamer: Streamer,
    following: &[&ptp::Following],
    commands: &Mutex<Vec<Command>>,
    stop: &AtomicBool,
    alive: &AtomicBool,
) {
    let is_one = controls.first().is_some_and(|control| control.version == Version::One);
    let interval = if is_one { Duration::from_secs(5) } else { Duration::from_secs(2) };
    let mut last_feedback = Instant::now();
    // How many times in a row each receiver hasn't answered.
    let mut unanswered = vec![0; controls.len()];
    while !stop.load(Ordering::Acquire) {
        let pending: Vec<Command> = std::mem::take(&mut *commands.lock().unwrap_or_else(PoisonError::into_inner));
        // Only the latest volume matters.
        let mut volume = None;
        for command in pending {
            match command {
                Command::Volume(v) => volume = Some(v),
                Command::Metadata(metadata) => {
                    for control in &mut controls {
                        control.tell(&nowplaying::track(&metadata));
                        if let Err(e) = control.set_metadata(&metadata, streamer.rtp_time()) {
                            debug!("the speaker didn't take the track details: {e}");
                        }
                    }
                }
                Command::Playing(playing) => {
                    for control in &mut controls {
                        control.tell(&nowplaying::playing(playing));
                    }
                }
            }
        }
        if let Some(volume) = volume {
            for control in &mut controls {
                if let Err(e) = control.set_volume(volume) {
                    warn!("couldn't set the volume: {e}");
                }
            }
        }
        if last_feedback.elapsed() >= interval {
            last_feedback = Instant::now();
            for (control, unanswered) in controls.iter_mut().zip(&mut unanswered) {
                *unanswered = if control.keep_alive() { 0 } else { *unanswered + 1 };
            }
            // One half of a pair alone would play only one side of the music, so both stop.
            if unanswered.iter().any(|count| *count >= 2) {
                warn!("the speaker closed the connection, so another sender has probably taken over");
                break;
            }
        }
        // Receivers ask the time every few seconds while they play. One that's stopped asking
        // for 10 seconds has gone, or been taken over. One following the PTP clock doesn't ask here.
        if following.is_empty() && streamer.last_heard().elapsed() > Duration::from_secs(10) {
            warn!("the speaker stopped asking the time, so it's gone or been taken over");
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    debug!("{} packets sent", streamer.packets_sent());
    for following in following {
        debug!("the speaker checked its clock {} times", following.times_asked());
    }
    for control in &mut controls {
        control.teardown();
    }
    alive.store(false, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn features_read_both_halves() {
        assert_eq!(features("0x5A7FFFF7,0x1E"), 0x1E_5A7F_FFF7);
        assert_eq!(features("0x445F8A00"), 0x445F_8A00);
        assert_eq!(features(""), 0);
    }

    #[test]
    fn volume_follows_airplay_decibels() {
        assert_eq!(volume_db(0), -144.0);
        assert_eq!(volume_db(100), 0.0);
        assert_eq!(volume_db(50), -15.0);
        assert!((0..=100).all(|volume| volume_from_db(volume_db(volume)) == volume));
    }

    #[test]
    fn transport_ports_are_read() {
        let header = "RTP/AVP/UDP;unicast;mode=record;server_port=6000;control_port=6001;timing_port=6002";
        assert_eq!(parse_transport(header, "server_port"), Some(6000));
        assert_eq!(parse_transport(header, "control_port"), Some(6001));
        assert_eq!(parse_transport(header, "event_port"), None);
    }

    #[test]
    fn track_details_are_tagged() {
        let metadata = Metadata { title: "Song".into(), artist: "Band".into(), ..Metadata::default() };
        let listing = dmap_listing(&metadata);
        assert_eq!(&listing[..4], b"mlit");
        assert_eq!(u32::from_be_bytes([listing[4], listing[5], listing[6], listing[7]]) as usize, listing.len() - 8);
        assert_eq!(&listing[8..12], b"minm");
        assert!(!listing.windows(4).any(|w| w == b"asal"));
    }

    #[test]
    fn owner_only_receivers_are_found_by_hardware_address() {
        let record = |act: &str| airtandem_mdns::Found {
            instance: "Mac".into(),
            host: "mac.local.".into(),
            address: Ipv4Addr::LOCALHOST,
            port: 7000,
            txt: [("act".to_owned(), act.to_owned()), ("deviceid".to_owned(), "be:d1:e5:ba:76:50".to_owned())]
                .into_iter()
                .collect(),
        };
        assert_eq!(owner_only_ids(&[record("2")]), vec!["BED1E5BA7650".to_owned()]);
        assert!(owner_only_ids(&[record("0")]).is_empty());
        assert_eq!(plain_id("BED1E5BA7650"), "BED1E5BA7650");
    }

    #[test]
    fn a_stereo_pair_is_one_receiver() {
        let device = |name: &str, id: &str, model: &str| AirPlayDevice {
            name: name.into(),
            id: id.into(),
            model: model.into(),
            address: Ipv4Addr::LOCALHOST,
            port: 7000,
            needs_password: false,
            plain_audio: true,
            airplay2: true,
            owner_only: false,
            partner: None,
            sonos: false,
        };
        let record = |id: &str, tsid: &str, gpn: &str| airtandem_mdns::Found {
            instance: "HomePod".into(),
            host: "homepod.local.".into(),
            address: Ipv4Addr::LOCALHOST,
            port: 7000,
            txt: [("deviceid", id), ("tsid", tsid), ("gpn", gpn)].map(|(k, v)| (k.to_owned(), v.to_owned())).into(),
        };
        let mini = "AudioAccessory5,1";
        let devices = vec![
            device("Office (2)", "B60000000002", mini),
            device("Office", "020000000001", mini),
            device("Kitchen", "030000000003", mini),
            device("Television", "040000000004", "AppleTV14,1"),
        ];
        let records = [
            record("B6:00:00:00:00:02", "pair", "Office"),
            record("02:00:00:00:00:01", "pair", "Office"),
            record("03:00:00:00:00:03", "alone", ""),
        ];
        let found = join_pairs(devices.clone(), &records);
        let names: Vec<&str> = found.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["Office", "Kitchen", "Television"]);
        assert_eq!(found[0].id, "020000000001");
        assert_eq!(found[0].partner.as_ref().map(|p| p.id.as_str()), Some("B60000000002"));
        assert!(found[1].partner.is_none() && found[2].partner.is_none());
        // Without their records, or the other half, they're speakers of their own.
        assert_eq!(join_pairs(devices.clone(), &[]).len(), 4);
        assert!(join_pairs(devices[..1].to_vec(), &records)[0].partner.is_none());
    }

    #[test]
    fn apple_tvs_try_airplay_2_first() {
        let device = AirPlayDevice {
            name: "Living Room".into(),
            id: "AA".into(),
            model: "AppleTV14,1".into(),
            address: Ipv4Addr::LOCALHOST,
            port: 7000,
            needs_password: false,
            plain_audio: true,
            airplay2: true,
            owner_only: false,
            partner: None,
            sonos: false,
        };
        assert_eq!(device.versions(), vec![Version::Two, Version::One]);
        let denon = AirPlayDevice { model: "CEOL".into(), ..device };
        assert_eq!(denon.versions(), vec![Version::One]);
        // Every Sonos follows the same clock, so they stay in step.
        let sonos = AirPlayDevice { model: "One".into(), sonos: true, ..denon };
        assert_eq!(sonos.versions(), vec![Version::TwoPtp, Version::One]);
        let era = AirPlayDevice { model: "Era 100".into(), ..sonos };
        assert_eq!(era.versions(), vec![Version::TwoPtp]);
    }

    /// Answers one connection after another, accepting AirPlay 1 as far as its stream and refusing
    /// to pair for AirPlay 2 if told to, and notes each request's method and address.
    fn receiver(refuses_two: bool) -> (u16, Arc<Mutex<Vec<String>>>) {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let noted = Arc::clone(&asked);
        thread::spawn(move || {
            for stream in listener.incoming().map_while(std::result::Result::ok) {
                let mut reader = BufReader::new(stream);
                loop {
                    let (mut head, mut line) = (Vec::new(), String::new());
                    while reader.read_line(&mut line).is_ok_and(|n| n > 2) {
                        head.push(std::mem::take(&mut line));
                    }
                    let Some(first) = head.first() else { break };
                    let text = head.concat();
                    let length = header_value(&text, "content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
                    let _ = reader.read_exact(&mut vec![0; length]);
                    noted.lock().unwrap().push(first.trim().to_owned());
                    let status = if refuses_two && first.contains("/pair-setup") { "470 Refused" } else { "200 OK" };
                    let cseq = header_value(&text, "cseq").unwrap_or_default();
                    let reply = format!(
                        "RTSP/1.0 {status}\r\nCSeq: {cseq}\r\nSession: 1\r\nTransport: server_port=6000;control_port=6001\r\n\
                         Content-Length: 0\r\n\r\n"
                    );
                    if reader.get_mut().write_all(reply.as_bytes()).is_err() {
                        break;
                    }
                }
            }
        });
        (port, asked)
    }

    #[test]
    fn both_halves_of_a_pair_use_the_same_version() {
        let device = |port, model: &str, plain_audio| AirPlayDevice {
            name: "Office".into(),
            id: port_id(port),
            model: model.into(),
            address: Ipv4Addr::LOCALHOST,
            port,
            needs_password: false,
            plain_audio,
            airplay2: true,
            owner_only: false,
            partner: None,
            sonos: false,
        };
        let mini = "AudioAccessory5,1";
        assert_eq!(shared_versions(&[&device(1, mini, true)]), [Version::Two, Version::One]);
        assert_eq!(shared_versions(&[&device(1, mini, true), &device(2, mini, false)]), [Version::Two]);

        // Neither can finish AirPlay 2 here, so both are asked again for AirPlay 1, together.
        let (first, second) = (receiver(true), receiver(false));
        let (lead, partner) = (device(first.0, mini, true), device(second.0, mini, true));
        let (ready, version) = connect(&[&lead, &partner], None, None).unwrap();
        assert_eq!((ready.len(), version), (2, Version::One));
        for (_, asked) in [&first, &second] {
            let asked = asked.lock().unwrap();
            let position = |what: &str| asked.iter().position(|line| line.contains(what)).expect("not asked");
            assert!(position("/pair-setup") < position("ANNOUNCE"), "{asked:?}");
        }
        // If one can't do AirPlay 1 either, the pair fails, and the one that was ready is let go.
        drop(ready);
        let gone = device(1, mini, true);
        assert!(set_up_together(&[&lead, &gone], Version::One, None, None).is_err());
        assert!(first.1.lock().unwrap().iter().any(|line| line.starts_with("TEARDOWN")));
    }

    #[test]
    fn a_touch_on_the_speaker_arrives_as_a_command() {
        use std::io::{Read, Write};
        let event = |kind: &str, code: Option<&str>, number: Option<&str>| {
            let mut event = plist::Dictionary::new();
            event.insert("type".into(), kind.into());
            if let Some(code) = code {
                event.insert("value".into(), code.into());
            }
            if let Some(number) = number {
                event.insert("modernMediaRemoteCommand".into(), number.into());
            }
            // Real ones are long enough to need more than one encrypted frame.
            event.insert("params".into(), "x".repeat(1200).into());
            let body = plist_body(&event.into()).unwrap();
            let head = format!("POST /command RTSP/1.0\r\nCSeq: 7\r\nContent-Length: {}\r\n\r\n", body.len());
            [head.into_bytes(), body].concat()
        };
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let ours = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut speaker, _) = listener.accept().unwrap();
        let mut cipher = HapCipher::new(&[1; 32], &[2; 32]);
        let commands = Mutex::new(Vec::new());
        let stop = AtomicBool::new(false);
        thread::scope(|scope| {
            let (commands, stop) = (&commands, &stop);
            let reading = scope.spawn(move || {
                let cipher = HapCipher::new(&[2; 32], &[1; 32]);
                answer_events(ours, cipher, stop, |command| commands.lock().unwrap().push(command));
            });
            let events = [
                event("sendMediaRemoteCommand", Some("plps"), Some("2")),
                event("updateInfo", None, None),
                event("sendMediaRemoteCommand", Some("dvlc"), None),
                event("sendMediaRemoteCommand", None, Some("1")),
                event("sendMediaRemoteCommand", Some("nitm"), None),
            ];
            for event in events {
                for piece in cipher.encrypt(&event).chunks(700) {
                    speaker.write_all(piece).unwrap();
                }
                let mut reply = Vec::new();
                let mut chunk = [0; 512];
                while !reply.ends_with(b"\r\n\r\n") {
                    let count = speaker.read(&mut chunk).unwrap();
                    assert!(count > 0, "hung up");
                    reply.extend(cipher.decrypt(&chunk[..count]).unwrap());
                }
                assert!(reply.starts_with(b"RTSP/1.0 200 OK\r\nCSeq: 7"));
            }
            drop(speaker);
            reading.join().unwrap();
        });
        let expected = [RemoteCommand::PlayPause, RemoteCommand::Pause, RemoteCommand::Next];
        assert_eq!(*commands.lock().unwrap(), expected);
    }

    fn port_id(port: u16) -> String {
        format!("{port:012X}")
    }
}
