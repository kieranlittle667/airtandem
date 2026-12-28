//! Remote control from AirPlay receivers. A receiver's play, pause and skip buttons, and its
//! volume buttons, send requests to the sender over DACP: plain HTTP to a server the sender
//! announces as `iTunes_Ctrl_<id>._dacp._tcp`, naming the session in an `Active-Remote` header.
//! An AirPlay 2 receiver, such as a HomePod, sends them over its event channel instead.

use std::{
    io::{Read, Write},
    net::{IpAddr, TcpListener, TcpStream},
    sync::{
        Arc, Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use airtandem_mdns::Registration;
use tracing::debug;

use crate::volume_from_db;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteCommand {
    PlayPause,
    Play,
    Pause,
    Stop,
    Next,
    Previous,
    VolumeUp,
    VolumeDown,
    /// The volume the speaker was set to, from 0 to 100.
    Volume(u8),
    Mute,
}

impl RemoteCommand {
    fn parse(path: &str) -> Option<Self> {
        let request = path.strip_prefix("/ctrl-int/1/")?;
        if let Some(db) = request.strip_prefix("setproperty?dmcp.device-volume=") {
            return db.parse().ok().filter(|db: &f32| db.is_finite()).map(|db| Self::Volume(volume_from_db(db)));
        }
        let name = request.split(['?', '/']).next()?;
        Some(match name {
            // Sonos speakers using AirPlay 2 send the second for a tap. They aren't told when the
            // source is paused somewhere else, so it may need to resume it instead.
            "playpause" | "discrete-pause" => Self::PlayPause,
            "play" | "playresume" => Self::Play,
            "pause" => Self::Pause,
            "stop" => Self::Stop,
            "nextitem" => Self::Next,
            "previtem" => Self::Previous,
            "volumeup" => Self::VolumeUp,
            "volumedown" => Self::VolumeDown,
            "mutetoggle" => Self::Mute,
            _ => return None,
        })
    }

    /// The command in the body of an AirPlay 2 event, if it holds one: a four letter code, a
    /// MediaRemote number, or both.
    pub(crate) fn from_event(body: &[u8]) -> Option<Self> {
        let event: plist::Dictionary = plist::from_bytes(body).ok()?;
        if event.get("type")?.as_string()? != "sendMediaRemoteCommand" {
            return None;
        }
        let code = event.get("value").and_then(plist::Value::as_string);
        let number = event
            .get("modernMediaRemoteCommand")
            .and_then(|n| n.as_unsigned_integer().or_else(|| n.as_string()?.parse().ok()));
        debug!(?code, ?number, "command from a speaker");
        Some(match (code, number) {
            (Some("plps"), _) | (None, Some(2)) => Self::PlayPause,
            (Some("play" | "plrs"), _) | (None, Some(0)) => Self::Play,
            (Some("paus" | "dpua"), _) | (None, Some(1)) => Self::Pause,
            (Some("stop"), _) | (None, Some(3)) => Self::Stop,
            (Some("nitm"), _) | (None, Some(4)) => Self::Next,
            (Some("pitm"), _) | (None, Some(5)) => Self::Previous,
            _ => return None,
        })
    }
}

/// The DACP id this run of AirTandem gives every receiver, as 16 hex digits.
pub fn dacp_id() -> &'static str {
    static ID: OnceLock<String> = OnceLock::new();
    ID.get_or_init(|| {
        let mut bytes = [0u8; 8];
        let _ = getrandom::fill(&mut bytes);
        bytes.iter().map(|b| format!("{b:02X}")).collect()
    })
}

/// Takes a command and the session's `Active-Remote` number. Returns whether it was a session
/// it knows.
pub type Handler = Arc<dyn Fn(RemoteCommand, u32) -> bool + Send + Sync>;

/// What takes commands while a [`Remote`] is running.
static HANDLER: Mutex<Option<Handler>> = Mutex::new(None);

/// Passes on a command that came over a session's own connection.
pub(crate) fn deliver(command: RemoteCommand, remote: u32) {
    let handler = HANDLER.lock().unwrap_or_else(PoisonError::into_inner).clone();
    if let Some(handler) = handler {
        handler(command, remote);
    }
}

/// The server receivers send commands to. Stops when dropped.
pub struct Remote {
    _registration: Option<Registration>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Remote {
    pub fn start(handler: Handler) -> std::io::Result<Self> {
        let listener = TcpListener::bind(("0.0.0.0", 0))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let registration = airtandem_mdns::register(
            "_dacp._tcp.local.",
            &format!("iTunes_Ctrl_{}", dacp_id()),
            port,
            &[("txtvers", "1"), ("Ver", "131073"), ("DbId", dacp_id()), ("OSsi", "0x1F5")],
        );
        *HANDLER.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&handler));
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let thread = thread::Builder::new().name("airplay-remote".into()).spawn(move || {
            while !stopping.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, from)) => answer(stream, from.ip(), &handler),
                    Err(_) => thread::sleep(Duration::from_millis(100)),
                }
            }
        })?;
        Ok(Self { _registration: registration, stop, thread: Some(thread) })
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        *HANDLER.lock().unwrap_or_else(PoisonError::into_inner) = None;
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Only speakers on the local network may send commands.
fn is_local(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(v4) => v4.is_private() || v4.is_link_local() || v4.is_loopback(),
        IpAddr::V6(v6) => v6.is_loopback() || (v6.segments()[0] & 0xffc0) == 0xfe80,
    }
}

/// The command and session number in a request's head, if it's one.
fn parse_request(head: &str) -> Option<(RemoteCommand, u32)> {
    let path = head.lines().next()?.split_whitespace().nth(1)?;
    let command = RemoteCommand::parse(path)?;
    let remote = head
        .lines()
        .filter_map(|l| l.split_once(':'))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("active-remote"))
        .and_then(|(_, value)| value.trim().parse().ok())?;
    Some((command, remote))
}

fn answer(mut stream: TcpStream, from: IpAddr, handler: &Handler) {
    // A socket accepted from a non-blocking listener can start out non-blocking on Windows, so
    // reads that find nothing yet are retried until a deadline.
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    let mut head = Vec::new();
    let mut chunk = [0u8; 512];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") && head.len() < 8192 && std::time::Instant::now() < deadline {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => head.extend_from_slice(&chunk[..count]),
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(_) => break,
        }
    }
    let text = String::from_utf8_lossy(&head);
    let status = match parse_request(&text) {
        Some((command, remote)) if is_local(from) && handler(command, remote) => {
            debug!(?command, %from, "remote control from a speaker");
            "204 No Content"
        }
        Some(_) => "403 Forbidden",
        None => {
            debug!(request = text.lines().next(), %from, "a speaker asked for something unknown");
            "400 Bad Request"
        }
    };
    let _ = stream
        .write_all(format!("HTTP/1.1 {status}\r\nDAAP-Server: AirTandem\r\nContent-Length: 0\r\n\r\n").as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_read() {
        let head = "GET /ctrl-int/1/nextitem HTTP/1.1\r\nHost: x\r\nActive-Remote: 1986535575\r\n\r\n";
        assert_eq!(parse_request(head), Some((RemoteCommand::Next, 1_986_535_575)));
        let tap = "GET /ctrl-int/1/discrete-pause HTTP/1.1\r\nActive-Remote: 1\r\n\r\n";
        assert_eq!(parse_request(tap), Some((RemoteCommand::PlayPause, 1)));
        let volume = |db: &str| {
            parse_request(&format!(
                "GET /ctrl-int/1/setproperty?dmcp.device-volume={db} HTTP/1.1\r\nActive-Remote: 1\r\n\r\n"
            ))
        };
        assert_eq!(volume("-22.500000"), Some((RemoteCommand::Volume(25), 1)));
        assert_eq!(volume("-144.0"), Some((RemoteCommand::Volume(0), 1)));
        assert_eq!(volume("NaN"), None);
        let unknown = "GET /ctrl-int/1/shuffle_songs HTTP/1.1\r\nActive-Remote: 1\r\n\r\n";
        assert_eq!(parse_request(unknown), None);
        let anonymous = "GET /ctrl-int/1/play HTTP/1.1\r\n\r\n";
        assert_eq!(parse_request(anonymous), None);
    }

    #[test]
    fn only_local_addresses_may_control() {
        assert!(is_local("192.168.1.20".parse().unwrap()));
        assert!(!is_local("8.8.8.8".parse().unwrap()));
    }
}
