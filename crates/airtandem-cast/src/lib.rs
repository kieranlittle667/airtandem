//! Playing a live stream on Google Cast speakers, displays and groups.
//!
//! A Cast device is found with multicast DNS and controlled over TLS on port 8009, with small
//! protobuf-framed JSON messages. We start Google's Default Media Receiver on it and tell it to
//! load our stream; the device then fetches the audio itself.
//!
//! Everything here blocks, and only talks to addresses on the local network.

mod message;

use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread,
    time::{Duration, Instant},
};

use native_tls::{TlsConnector, TlsStream};
use serde_json::{Value, json};
use tracing::debug;

use crate::message::Message;

const SERVICE: &str = "_googlecast._tcp.local.";
const DEFAULT_MEDIA_RECEIVER: &str = "CC1AD845";
const NS_CONNECTION: &str = "urn:x-cast:com.google.cast.tp.connection";
const NS_HEARTBEAT: &str = "urn:x-cast:com.google.cast.tp.heartbeat";
const NS_RECEIVER: &str = "urn:x-cast:com.google.cast.receiver";
const NS_MEDIA: &str = "urn:x-cast:com.google.cast.media";
const SENDER: &str = "sender-airtandem";
const RECEIVER: &str = "receiver-0";
const TIMEOUT: Duration = Duration::from_secs(10);
/// The largest message we accept.
const MAX_MESSAGE: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CastDevice {
    /// The name the device was given, such as "Kitchen display".
    pub name: String,
    /// Stays the same between searches.
    pub id: String,
    /// Such as "Google Home Mini" or "Google Cast Group".
    pub model: String,
    pub address: Ipv4Addr,
    pub port: u16,
}

/// Finds Cast devices and groups that answer within `wait`.
pub fn discover(wait: Duration) -> Vec<CastDevice> {
    let mut found: Vec<CastDevice> = airtandem_mdns::browse(SERVICE, wait)
        .into_iter()
        .map(|f| CastDevice {
            name: f.txt("fn").filter(|n| !n.is_empty()).unwrap_or(&f.instance).to_owned(),
            id: f.txt("id").unwrap_or(&f.instance).to_owned(),
            model: f.txt("md").unwrap_or_default().to_owned(),
            address: f.address,
            port: f.port,
        })
        .collect();
    found.sort_by_key(|d| d.name.to_lowercase());
    found
}

/// What the device shows while it plays.
#[derive(Debug, Clone, Default)]
pub struct Metadata {
    pub title: String,
    pub artist: String,
    pub album: String,
    /// An address the device can fetch cover art from.
    pub image_url: Option<String>,
}

#[derive(Debug)]
pub enum Error {
    Network(String),
    /// The device answered, but not as hoped.
    Refused(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Network(why) => write!(f, "couldn't reach the device: {why}"),
            Self::Refused(why) => write!(f, "the device refused: {why}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Network(error.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// Describes our stream to the device.
fn media(url: &str, content_type: &str, metadata: &Metadata) -> Value {
    let mut shown = json!({
        "metadataType": 3,
        "title": metadata.title,
        "artist": metadata.artist,
        "albumName": metadata.album,
    });
    if let Some(image) = &metadata.image_url {
        shown["images"] = json!([{ "url": image }]);
    }
    json!({"contentId": url, "contentType": content_type, "streamType": "LIVE", "metadata": shown})
}

/// The number of the queue entry playing, if this is about our stream. A stream loaded by itself
/// is still a queue of one.
fn queue_item(payload: &Value, ours: Option<i64>) -> Option<i64> {
    let status = payload["status"].as_array()?.first()?;
    if status["mediaSessionId"].as_i64() != ours {
        return None;
    }
    status["currentItemId"].as_i64()
}

/// A message for the connection thread to send: where to, which namespace, and the payload.
type Outgoing = (String, &'static str, Value);

/// Writes all of `data` to a non-blocking stream.
fn write_all(stream: &mut TlsStream<TcpStream>, mut data: &[u8]) -> io::Result<()> {
    let deadline = Instant::now() + TIMEOUT;
    while !data.is_empty() {
        match stream.write(data) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => data = &data[n..],
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(5));
            }
            Err(e) => return Err(e),
        }
    }
    loop {
        match stream.flush() {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(5));
            }
            other => return other,
        }
    }
}

/// Owns the connection: sends what it's given, answers pings, and passes everything else on.
fn run_connection(
    mut stream: TlsStream<TcpStream>,
    outgoing: &Receiver<Outgoing>,
    incoming: &Sender<(String, Value)>,
    alive: &AtomicBool,
    volume: &Mutex<Option<u8>>,
) {
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut last_ping = Instant::now();
    let send = |stream: &mut TlsStream<TcpStream>, destination: &str, namespace: &str, payload: &Value| {
        let frame = Message {
            source: SENDER.into(),
            destination: destination.into(),
            namespace: namespace.into(),
            payload: payload.to_string(),
        }
        .encode();
        write_all(stream, &frame)
    };
    'running: while alive.load(Ordering::Acquire) {
        let mut busy = false;
        while let Ok((destination, namespace, payload)) = outgoing.try_recv() {
            busy = true;
            if send(&mut stream, &destination, namespace, &payload).is_err() {
                break 'running;
            }
        }
        if last_ping.elapsed() > Duration::from_secs(5) {
            last_ping = Instant::now();
            if send(&mut stream, RECEIVER, NS_HEARTBEAT, &json!({"type": "PING"})).is_err() {
                break;
            }
        }
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                busy = true;
                buffer.extend_from_slice(&chunk[..n]);
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(_) => break,
        }
        // Every whole message in the buffer.
        while buffer.len() >= 4 {
            let length = u32::from_be_bytes([buffer[0], buffer[1], buffer[2], buffer[3]]) as usize;
            if length > MAX_MESSAGE {
                break 'running;
            }
            if buffer.len() < 4 + length {
                break;
            }
            let message = Message::decode(&buffer[4..4 + length]);
            buffer.drain(..4 + length);
            let Some(message) = message else { continue };
            let Ok(payload) = serde_json::from_str::<Value>(&message.payload) else { continue };
            let kind = payload["type"].as_str().unwrap_or_default().to_owned();
            match kind.as_str() {
                "PING" => {
                    if send(&mut stream, &message.source, NS_HEARTBEAT, &json!({"type": "PONG"})).is_err() {
                        break 'running;
                    }
                }
                "PONG" => {}
                "CLOSE" if message.source == RECEIVER => break 'running,
                _ => {
                    if kind == "RECEIVER_STATUS"
                        && let Some(level) = payload["status"]["volume"]["level"].as_f64()
                    {
                        let percent = (level * 100.0).round().clamp(0.0, 100.0) as u8;
                        *volume.lock().unwrap_or_else(PoisonError::into_inner) = Some(percent);
                    }
                    let _ = incoming.send((kind, payload));
                }
            }
        }
        if !busy {
            thread::sleep(Duration::from_millis(20));
        }
    }
    alive.store(false, Ordering::Release);
    // Say goodbye if the connection still works; it doesn't matter if it doesn't.
    let _ = send(&mut stream, RECEIVER, NS_CONNECTION, &json!({"type": "CLOSE"}));
    let _ = stream.get_ref().shutdown(std::net::Shutdown::Both);
}

/// Whether a media status is about our stream, rather than what the device was playing before, and
/// if so whether it's loading. `None` if it's about something else.
fn load_answer(payload: &Value, request: u32, url: &str) -> Option<Result<Option<i64>>> {
    let status = payload["status"].as_array()?.first()?;
    if payload["requestId"].as_u64() != Some(u64::from(request)) && status["media"]["contentId"] != url {
        return None;
    }
    if status["playerState"] == "IDLE" && status["idleReason"] == "ERROR" {
        return Some(Err(Error::Refused("it couldn't play the stream".into())));
    }
    Some(Ok(status["mediaSessionId"].as_i64()))
}

/// Whether a media status means our stream has ended or something else has replaced it. `ours` is
/// the number the device gave our stream. It counts up, so a lower one is what played before.
fn has_ended(payload: &Value, ours: Option<i64>, url: &str) -> bool {
    let Some(status) = payload["status"].as_array().and_then(|s| s.first()) else { return false };
    let idle = status["playerState"] == "IDLE" && status["idleReason"].is_string();
    let other = status["media"]["contentId"].as_str().is_some_and(|content| content != url);
    match (status["mediaSessionId"].as_i64(), ours) {
        (Some(session), Some(ours)) if session < ours => false,
        (Some(session), Some(ours)) if session > ours && other => true,
        (Some(session), Some(ours)) if session == ours => idle,
        _ => idle && !other,
    }
}

/// A stream playing on one Cast device.
pub struct Session {
    url: String,
    content_type: String,
    /// The number the device gave our stream.
    media: Option<i64>,
    /// Its number in the device's queue.
    item: Mutex<Option<i64>>,
    outgoing: Sender<Outgoing>,
    transport: String,
    session_id: String,
    statuses: Mutex<Receiver<(String, Value)>>,
    alive: Arc<AtomicBool>,
    request: AtomicU32,
    /// The device's volume from 0 to 100, as last reported.
    volume: Arc<Mutex<Option<u8>>>,
}

impl Session {
    fn next_request(&self) -> u32 {
        self.request.fetch_add(1, Ordering::Relaxed) + 1
    }

    fn send(&self, destination: &str, namespace: &'static str, payload: Value) -> Result<()> {
        if !self.alive.load(Ordering::Acquire) {
            return Err(Error::Network("the connection closed".into()));
        }
        self.outgoing
            .send((destination.to_owned(), namespace, payload))
            .map_err(|_| Error::Network("the connection closed".into()))
    }

    /// Connects, starts the Default Media Receiver and has it play `url` as a live stream.
    pub fn start(device: &CastDevice, url: &str, content_type: &str, metadata: &Metadata) -> Result<Self> {
        let address = SocketAddr::from((device.address, device.port));
        let tcp = TcpStream::connect_timeout(&address, TIMEOUT)?;
        tcp.set_nodelay(true)?;
        tcp.set_read_timeout(Some(TIMEOUT))?;
        tcp.set_write_timeout(Some(TIMEOUT))?;
        // Cast devices use certificates of their own, which no authority signs.
        let connector = TlsConnector::builder()
            .danger_accept_invalid_certs(true)
            .danger_accept_invalid_hostnames(true)
            .build()
            .map_err(|e| Error::Network(e.to_string()))?;
        let tls = connector.connect(&device.address.to_string(), tcp).map_err(|e| Error::Network(e.to_string()))?;
        // From here the connection thread reads and writes without waiting.
        tls.get_ref().set_nonblocking(true)?;

        let (outgoing, to_send) = mpsc::channel();
        let (received, statuses) = mpsc::channel();
        let alive = Arc::new(AtomicBool::new(true));
        let volume = Arc::new(Mutex::new(None));
        {
            let (alive, volume) = (Arc::clone(&alive), Arc::clone(&volume));
            thread::Builder::new()
                .name("cast".into())
                .spawn(move || run_connection(tls, &to_send, &received, &alive, &volume))?;
        }
        let mut session = Self {
            url: url.to_owned(),
            content_type: content_type.to_owned(),
            media: None,
            item: Mutex::new(None),
            outgoing,
            transport: String::new(),
            session_id: String::new(),
            statuses: Mutex::new(statuses),
            alive,
            request: AtomicU32::new(0),
            volume,
        };
        session.send(RECEIVER, NS_CONNECTION, json!({"type": "CONNECT"}))?;
        let request = session.next_request();
        session.send(
            RECEIVER,
            NS_RECEIVER,
            json!({"type": "LAUNCH", "appId": DEFAULT_MEDIA_RECEIVER, "requestId": request}),
        )?;
        let app = session.wait_for(|kind, payload| {
            if kind == "LAUNCH_ERROR" {
                return Some(Err(Error::Refused(payload["reason"].as_str().unwrap_or("it couldn't start").into())));
            }
            let app = payload["status"]["applications"]
                .as_array()?
                .iter()
                .find(|a| a["appId"] == DEFAULT_MEDIA_RECEIVER && a["transportId"].is_string())?;
            Some(Ok(app.clone()))
        })??;
        session.transport = app["transportId"].as_str().unwrap_or_default().to_owned();
        session.session_id = app["sessionId"].as_str().unwrap_or_default().to_owned();
        session.send(&session.transport, NS_CONNECTION, json!({"type": "CONNECT"}))?;

        let request = session.next_request();
        session.send(
            &session.transport,
            NS_MEDIA,
            json!({
                "type": "LOAD",
                "requestId": request,
                "autoplay": true,
                "media": media(url, content_type, metadata),
            }),
        )?;
        let mut answer = Value::Null;
        session.media = session.wait_for(|kind, payload| match kind {
            "LOAD_FAILED" | "LOAD_CANCELLED" | "INVALID_REQUEST" => {
                Some(Err(Error::Refused(format!("it couldn't load the stream ({kind})"))))
            }
            "MEDIA_STATUS" => load_answer(payload, request, url).inspect(|_| answer = payload.clone()),
            _ => None,
        })??;
        session.item = Mutex::new(queue_item(&answer, session.media));
        Ok(session)
    }

    /// Waits for a status that `pick` recognises.
    fn wait_for<T>(&self, mut pick: impl FnMut(&str, &Value) -> Option<T>) -> Result<T> {
        let statuses = self.statuses.lock().unwrap_or_else(PoisonError::into_inner);
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let left = deadline.checked_duration_since(Instant::now()).unwrap_or_default();
            match statuses.recv_timeout(left) {
                Ok((kind, payload)) => {
                    if let Some(found) = pick(&kind, &payload) {
                        return Ok(found);
                    }
                }
                Err(RecvTimeoutError::Timeout) => return Err(Error::Network("it didn't answer in time".into())),
                Err(RecvTimeoutError::Disconnected) => return Err(Error::Network("the connection closed".into())),
            }
        }
    }

    /// Whether the device is still playing our stream. False once the connection has gone, or
    /// another app or another sender has taken the device over.
    pub fn is_playing(&self) -> bool {
        let statuses = self.statuses.lock().unwrap_or_else(PoisonError::into_inner);
        while let Ok((kind, payload)) = statuses.try_recv() {
            let finished = match kind.as_str() {
                "RECEIVER_STATUS" => !payload["status"]["applications"]
                    .as_array()
                    .is_some_and(|apps| apps.iter().any(|a| a["sessionId"].as_str() == Some(self.session_id.as_str()))),
                "MEDIA_STATUS" => {
                    if let Some(item) = queue_item(&payload, self.media) {
                        *self.item.lock().unwrap_or_else(PoisonError::into_inner) = Some(item);
                    }
                    let status = &payload["status"][0];
                    if let Some(title) = status["media"]["metadata"]["title"].as_str() {
                        debug!(title, state = status["playerState"].as_str(), "the device says what it's showing");
                    }
                    has_ended(&payload, self.media, &self.url)
                }
                "INVALID_REQUEST" | "INVALID_PLAYER_STATE" | "ERROR" => {
                    debug!(kind, reason = payload["reason"].as_str(), "the device turned down a request");
                    false
                }
                _ => false,
            };
            if finished {
                self.alive.store(false, Ordering::Release);
            }
        }
        self.alive.load(Ordering::Acquire)
    }

    /// Changes what the device shows, leaving the stream playing.
    pub fn set_metadata(&self, metadata: &Metadata) -> Result<()> {
        // Reads any statuses that are waiting, which say what to change.
        if !self.is_playing() {
            return Ok(());
        }
        let item = *self.item.lock().unwrap_or_else(PoisonError::into_inner);
        let (Some(session), Some(item)) = (self.media, item) else {
            debug!("the device hasn't said which entry is playing, so what it shows can't be changed");
            return Ok(());
        };
        let request = self.next_request();
        self.send(
            &self.transport,
            NS_MEDIA,
            json!({
                "type": "QUEUE_UPDATE",
                "requestId": request,
                "mediaSessionId": session,
                "items": [{"itemId": item, "media": media(&self.url, &self.content_type, metadata)}],
            }),
        )
    }

    /// The device's volume from 0 to 100, once it has said.
    pub fn volume(&self) -> Option<u8> {
        *self.volume.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set_volume(&self, volume: u8) -> Result<()> {
        let level = f64::from(volume.min(100)) / 100.0;
        let request = self.next_request();
        self.send(
            RECEIVER,
            NS_RECEIVER,
            json!({"type": "SET_VOLUME", "requestId": request, "volume": {"level": level}}),
        )
    }

    /// Stops the stream and closes the receiver app, if it's still ours.
    pub fn stop(self) {
        if self.is_playing() {
            let request = self.next_request();
            let _ = self.send(
                RECEIVER,
                NS_RECEIVER,
                json!({"type": "STOP", "requestId": request, "sessionId": self.session_id}),
            );
            // Give the connection thread a moment to send it before it's told to close.
            thread::sleep(Duration::from_millis(300));
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const URL: &str = "http://192.168.1.2:9000/ours.wav";

    fn status(request: u32, session: i64, state: &str, reason: Option<&str>, content: Option<&str>) -> Value {
        let mut status = json!({"mediaSessionId": session, "playerState": state});
        if let Some(reason) = reason {
            status["idleReason"] = json!(reason);
        }
        if let Some(content) = content {
            status["media"] = json!({"contentId": content});
        }
        json!({"type": "MEDIA_STATUS", "requestId": request, "status": [status]})
    }

    #[test]
    fn only_a_status_about_our_stream_answers_the_load() {
        let before = status(0, 4, "PLAYING", None, Some("http://example.com/song.mp3"));
        assert!(load_answer(&before, 2, URL).is_none());
        let interrupted = status(0, 4, "IDLE", Some("INTERRUPTED"), None);
        assert!(load_answer(&interrupted, 2, URL).is_none());
        let ours = status(2, 5, "BUFFERING", None, None);
        assert_eq!(load_answer(&ours, 2, URL).unwrap().unwrap(), Some(5));
        let told_all = status(0, 5, "BUFFERING", None, Some(URL));
        assert_eq!(load_answer(&told_all, 2, URL).unwrap().unwrap(), Some(5));
        let failed = status(2, 5, "IDLE", Some("ERROR"), None);
        assert!(load_answer(&failed, 2, URL).unwrap().is_err());
    }

    #[test]
    fn only_our_stream_says_which_entry_is_playing() {
        let mut payload = status(0, 5, "PLAYING", None, Some(URL));
        assert_eq!(queue_item(&payload, Some(5)), None);
        payload["status"][0]["currentItemId"] = json!(3);
        assert_eq!(queue_item(&payload, Some(5)), Some(3));
        assert_eq!(queue_item(&payload, Some(6)), None);
        assert_eq!(queue_item(&json!({"status": []}), Some(5)), None);
    }

    #[test]
    fn cover_art_is_only_mentioned_when_there_is_some() {
        let mut metadata = Metadata { title: "Song".into(), ..Metadata::default() };
        assert!(media(URL, "audio/wav", &metadata)["metadata"].get("images").is_none());
        metadata.image_url = Some("http://192.168.1.2:9000/cover.jpg".into());
        assert_eq!(
            media(URL, "audio/wav", &metadata)["metadata"]["images"][0]["url"],
            "http://192.168.1.2:9000/cover.jpg"
        );
    }

    #[test]
    fn a_stream_ends_when_it_stops_or_is_replaced() {
        // What played before ours was interrupted by it, which can be reported late.
        assert!(!has_ended(&status(0, 4, "IDLE", Some("INTERRUPTED"), None), Some(5), URL));
        assert!(!has_ended(&status(0, 5, "PLAYING", None, Some(URL)), Some(5), URL));
        assert!(!has_ended(&status(0, 5, "IDLE", None, Some(URL)), Some(5), URL));
        assert!(has_ended(&status(0, 5, "IDLE", Some("CANCELLED"), None), Some(5), URL));
        // Another sender gave it something else.
        assert!(has_ended(&status(0, 6, "PLAYING", None, Some("http://example.com/song.mp3")), Some(5), URL));
        assert!(!has_ended(&json!({"status": []}), Some(5), URL));
    }
}
