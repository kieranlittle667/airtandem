//! The clock newer AirPlay 2 receivers follow, using the Precision Time Protocol (IEEE 1588). The
//! receiver is told which clock the audio is timed by, and plays nothing until it's in step with it.
//!
//! This is only as much of PTP as a sender needs: it says it's the best clock there is, sends the
//! time eight times a second, and answers receivers asking how long messages take. What Apple adds
//! to the messages was learnt from libairptp (<https://github.com/owntone/libairptp>, MIT).

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket},
    sync::{
        Arc, Mutex, PoisonError, Weak,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use tracing::debug;

use crate::stream::unix_now;

/// Where messages that need exact timing go, and where the rest do. Receivers only use these.
const EVENT_PORT: u16 = 319;
const GENERAL_PORT: u16 = 320;

const SYNC: u8 = 0x0;
const DELAY_REQUEST: u8 = 0x1;
const FOLLOW_UP: u8 = 0x8;
const DELAY_RESPONSE: u8 = 0x9;
const ANNOUNCE: u8 = 0xb;
const SIGNALING: u8 = 0xc;

/// Sent to one receiver only, on PTP's own timescale.
const FLAGS: u16 = 0x0408;
/// As above, with the exact time in the next message.
const FLAGS_TWO_STEP: u16 = 0x0608;

const HEADER: usize = 34;
const SYNC_INTERVAL: Duration = Duration::from_millis(125);
/// Syncs between announcements, which makes them a second apart.
const SYNCS_PER_ANNOUNCE: u16 = 8;

/// The parts of a message that aren't its contents.
struct Head {
    kind: u8,
    flags: u16,
    sequence: u16,
    control: u8,
    /// How often this kind is sent, as a power of two in seconds.
    interval: i8,
}

fn message(clock: u64, head: &Head, contents: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER + contents.len());
    out.push(0x10 | head.kind);
    out.push(2); // the PTP version
    out.extend(((HEADER + contents.len()) as u16).to_be_bytes());
    out.extend([0, 0]); // the domain, and a reserved byte
    out.extend(head.flags.to_be_bytes());
    out.extend([0; 12]); // no correction, and a reserved field
    out.extend(clock.to_be_bytes());
    out.extend([0x80, 0x05]); // the port number Apple's senders use
    out.extend(head.sequence.to_be_bytes());
    out.push(head.control);
    out.push(head.interval as u8);
    out.extend_from_slice(contents);
    out
}

/// A time as 48 bits of seconds and 32 of nanoseconds.
fn timestamp(time: Duration) -> [u8; 10] {
    let mut out = [0; 10];
    out[..6].copy_from_slice(&time.as_secs().to_be_bytes()[2..]);
    out[6..].copy_from_slice(&time.subsec_nanos().to_be_bytes());
    out
}

/// An extension: who defined it and which it is, then its value, padded to `length` in all.
fn extension(owner: [u8; 3], which: u8, value: &[u8], length: usize) -> Vec<u8> {
    let mut out = vec![0, 3];
    out.extend((length as u16).to_be_bytes());
    out.extend(owner);
    out.extend([0, 0, which]);
    out.extend_from_slice(value);
    out.resize(length + 4, 0);
    out
}

const IEEE: [u8; 3] = [0x00, 0x80, 0xc2];
const APPLE: [u8; 3] = [0x00, 0x0d, 0x93];

fn sync(clock: u64, sequence: u16) -> Vec<u8> {
    let head = Head { kind: SYNC, flags: FLAGS_TWO_STEP, sequence, control: 0, interval: -3 };
    message(clock, &head, &timestamp(Duration::ZERO))
}

/// The exact time the sync with the same number was sent.
fn follow_up(clock: u64, sequence: u16, sent: Duration) -> Vec<u8> {
    let mut contents = timestamp(sent).to_vec();
    contents.extend(extension(IEEE, 1, &[], 28));
    contents.extend(extension(APPLE, 4, &clock.to_be_bytes(), 16));
    message(clock, &Head { kind: FOLLOW_UP, flags: FLAGS, sequence, control: 0, interval: -3 }, &contents)
}

/// Says how good this clock is. Receivers follow the best one they hear, and this claims to be as
/// good as GPS so that it's this one.
fn announce(clock: u64, sequence: u16) -> Vec<u8> {
    let mut contents = timestamp(Duration::ZERO).to_vec();
    contents.extend([0, 0, 0]); // the offset from UTC, and a reserved byte
    contents.push(128); // the first priority
    contents.extend([0x06, 0x21, 0x43, 0x6a]); // class, accuracy and variance
    contents.push(128); // the second priority
    contents.extend(clock.to_be_bytes());
    contents.extend([0, 0]); // no steps from the best clock, as this is it
    contents.push(0x20); // GPS
    contents.extend([0, 8, 0, 8]); // the clocks the time has come through
    contents.extend(clock.to_be_bytes());
    message(clock, &Head { kind: ANNOUNCE, flags: FLAGS, sequence, control: 0, interval: 0 }, &contents)
}

/// Apple's senders send this with each announcement. What it means isn't known.
fn signaling(clock: u64, sequence: u16) -> Vec<u8> {
    let mut contents = vec![0; 10]; // to any port
    contents.extend(extension(APPLE, 1, &[0, 0, 3, 1], 22));
    contents.extend(extension(APPLE, 5, &[0, 0, 3, 1], 32));
    message(clock, &Head { kind: SIGNALING, flags: FLAGS, sequence, control: 5, interval: -128 }, &contents)
}

/// Answers a receiver that wants to know how long messages take, if `request` is from one.
fn delay_response(clock: u64, request: &[u8], received: Duration) -> Option<Vec<u8>> {
    if request.len() < HEADER + 10 || request[0] & 0x0f != DELAY_REQUEST {
        return None;
    }
    let mut contents = timestamp(received).to_vec();
    contents.extend_from_slice(&request[20..30]); // who asked
    let sequence = u16::from_be_bytes([request[30], request[31]]);
    let head = Head { kind: DELAY_RESPONSE, flags: FLAGS_TWO_STEP, sequence, control: 0, interval: -3 };
    Some(message(clock, &head, &contents))
}

struct Peer {
    address: IpAddr,
    /// Sessions using it.
    sessions: usize,
    /// Times it's asked how long messages take, for the debug log.
    asked: Arc<AtomicU32>,
}

/// This computer's clock, which runs while any session needs it.
pub struct Clock {
    /// Names the clock, in the messages and to the receiver.
    pub id: u64,
    /// The hardware address the name is made from, which isn't a real one.
    pub mac: String,
    peers: Arc<Mutex<Vec<Peer>>>,
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

fn random_mac() -> [u8; 6] {
    let mut mac = [0; 6];
    let _ = getrandom::fill(&mut mac);
    // One that was made up here, for a single device.
    mac[0] = (mac[0] | 0x02) & 0xfe;
    mac
}

impl Clock {
    /// The clock that's running, or a new one. Only one program on a computer can have one.
    pub fn get() -> std::io::Result<Arc<Self>> {
        static RUNNING: Mutex<Weak<Clock>> = Mutex::new(Weak::new());
        let mut running = RUNNING.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(clock) = running.upgrade() {
            return Ok(clock);
        }
        let clock = Arc::new(Self::start(EVENT_PORT, GENERAL_PORT)?);
        *running = Arc::downgrade(&clock);
        Ok(clock)
    }

    fn start(event_port: u16, general_port: u16) -> std::io::Result<Self> {
        let open = |port| -> std::io::Result<UdpSocket> {
            let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port))?;
            socket.set_read_timeout(Some(Duration::from_millis(100)))?;
            Ok(socket)
        };
        let (event, general) = (open(event_port)?, open(general_port)?);
        let mac = random_mac();
        let id = u64::from_be_bytes([mac[0], mac[1], mac[2], mac[3], mac[4], mac[5], 0, 8]);
        let peers = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let mut clock = Self {
            id,
            mac: mac.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":"),
            peers: Arc::clone(&peers),
            stop: Arc::clone(&stop),
            threads: Vec::new(),
        };
        let (events, answers) = (event.try_clone()?, general.try_clone()?);
        let (answering, asking) = (Arc::clone(&stop), Arc::clone(&peers));
        clock.threads.push(
            thread::Builder::new()
                .name("ptp-answers".into())
                .spawn(move || answer(&events, &answers, id, &asking, &answering))?,
        );
        clock.threads.push(
            thread::Builder::new().name("ptp-clock".into()).spawn(move || tell(&event, &general, id, &peers, &stop))?,
        );
        debug!(clock = format!("{id:016x}"), "PTP clock started");
        Ok(clock)
    }

    /// Starts telling a receiver the time, until what's returned is dropped.
    pub fn follow(self: &Arc<Self>, address: IpAddr) -> Following {
        let mut peers = self.peers.lock().unwrap_or_else(PoisonError::into_inner);
        let asked = match peers.iter_mut().find(|p| p.address == address) {
            Some(peer) => {
                peer.sessions += 1;
                Arc::clone(&peer.asked)
            }
            None => {
                let asked = Arc::new(AtomicU32::new(0));
                peers.push(Peer { address, sessions: 1, asked: Arc::clone(&asked) });
                asked
            }
        };
        Following { clock: Arc::clone(self), address, asked }
    }
}

impl Drop for Clock {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

/// A receiver being told the time.
pub struct Following {
    pub clock: Arc<Clock>,
    address: IpAddr,
    asked: Arc<AtomicU32>,
}

impl Following {
    /// How many times the receiver has asked how long messages take. One that never has can't
    /// reach this computer, or doesn't need to know.
    pub fn times_asked(&self) -> u32 {
        self.asked.load(Ordering::Relaxed)
    }
}

impl Drop for Following {
    fn drop(&mut self) {
        let mut peers = self.clock.peers.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(at) = peers.iter().position(|p| p.address == self.address) {
            peers[at].sessions -= 1;
            if peers[at].sessions == 0 {
                peers.remove(at);
            }
        }
    }
}

fn answer(events: &UdpSocket, answers: &UdpSocket, id: u64, peers: &Mutex<Vec<Peer>>, stop: &AtomicBool) {
    let mut packet = [0u8; 256];
    while !stop.load(Ordering::Acquire) {
        let Ok((count, from)) = events.recv_from(&mut packet) else { continue };
        let received = unix_now();
        let known = {
            let peers = peers.lock().unwrap_or_else(PoisonError::into_inner);
            peers.iter().find(|p| p.address == from.ip()).map(|p| Arc::clone(&p.asked))
        };
        let Some(asked) = known else { continue };
        if let Some(response) = delay_response(id, &packet[..count], received) {
            let _ = answers.send_to(&response, SocketAddr::new(from.ip(), GENERAL_PORT));
            asked.fetch_add(1, Ordering::Relaxed);
        }
    }
}

fn tell(event: &UdpSocket, general: &UdpSocket, id: u64, peers: &Mutex<Vec<Peer>>, stop: &AtomicBool) {
    let mut sequence = 0u16;
    let mut announced = 0u16;
    let mut told: Vec<IpAddr> = Vec::new();
    let mut due = Instant::now();
    while !stop.load(Ordering::Acquire) {
        let now: Vec<IpAddr> = peers.lock().unwrap_or_else(PoisonError::into_inner).iter().map(|p| p.address).collect();
        // A new receiver is told about the clock straight away, before its first sync.
        let announcing = sequence.is_multiple_of(SYNCS_PER_ANNOUNCE) || now.iter().any(|a| !told.contains(a));
        for address in &now {
            let (event_port, general_port) =
                (SocketAddr::new(*address, EVENT_PORT), SocketAddr::new(*address, GENERAL_PORT));
            if announcing {
                let _ = general.send_to(&announce(id, announced), general_port);
                let _ = general.send_to(&signaling(id, announced), general_port);
            }
            let sync = sync(id, sequence);
            let sent = unix_now();
            let _ = event.send_to(&sync, event_port);
            let _ = general.send_to(&follow_up(id, sequence, sent), general_port);
        }
        if announcing {
            announced = announced.wrapping_add(1);
        }
        told = now;
        sequence = sequence.wrapping_add(1);
        due += SYNC_INTERVAL;
        match due.checked_duration_since(Instant::now()) {
            Some(wait) => thread::sleep(wait),
            // Behind, such as after the computer's been asleep. Don't send them all at once.
            None => due = Instant::now(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: u64 = 0x0211_2233_4455_0008;

    #[test]
    fn messages_say_how_long_they_are() {
        // The lengths other senders use.
        for (message, length) in
            [(sync(ID, 1), 44), (follow_up(ID, 1, Duration::ZERO), 96), (announce(ID, 1), 76), (signaling(ID, 1), 106)]
        {
            assert_eq!(message.len(), length);
            assert_eq!(u16::from_be_bytes([message[2], message[3]]) as usize, length);
            assert_eq!(message[20..28], ID.to_be_bytes());
        }
    }

    #[test]
    fn the_time_is_seconds_then_nanoseconds() {
        let message = follow_up(ID, 7, Duration::new(0x1_0000_0002, 5));
        assert_eq!(message[30..32], [0, 7]);
        assert_eq!(message[34..44], [0, 1, 0, 0, 0, 2, 0, 0, 0, 5]);
    }

    #[test]
    fn only_delay_requests_are_answered() {
        let mut request = sync(0xaabb, 513);
        assert_eq!(delay_response(ID, &request, Duration::ZERO), None);
        request[0] = 0x10 | DELAY_REQUEST;
        let answer = delay_response(ID, &request, Duration::new(3, 4)).unwrap();
        assert_eq!(answer.len(), 54);
        assert_eq!(answer[0] & 0x0f, DELAY_RESPONSE);
        assert_eq!(answer[30..32], [2, 1]);
        assert_eq!(answer[34..44], [0, 0, 0, 0, 0, 3, 0, 0, 0, 4]);
        assert_eq!(answer[44..54], request[20..30]);
        assert_eq!(delay_response(ID, &request[..40], Duration::ZERO), None);
    }

    #[test]
    fn a_receiver_is_told_the_time_until_its_last_session_ends() {
        let clock = Arc::new(Clock::start(0, 0).unwrap());
        let address = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let first = clock.follow(address);
        let second = clock.follow(address);
        drop(first);
        assert_eq!(clock.peers.lock().unwrap().len(), 1);
        drop(second);
        assert!(clock.peers.lock().unwrap().is_empty());
    }
}
