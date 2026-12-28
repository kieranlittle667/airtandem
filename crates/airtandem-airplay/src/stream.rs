//! The audio itself: RTP packets of 352 frames sent in real time over UDP, sync packets that tie
//! RTP time to the clock, answers to the receiver's clock questions, and resending what it missed.
//!
//! The timing follows RAOP-Player and pyatv: RTP time runs a fixed latency ahead of the frames
//! sent, and every second a sync packet says which RTP time is due now. Receivers that share our
//! clock therefore play in step with each other.

use std::{
    collections::HashMap,
    net::{SocketAddr, UdpSocket},
    sync::{
        Arc, Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, AtomicU16, AtomicU32, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use airtandem_audio::{Tap, format::to_i16};
use chacha20poly1305::{
    ChaCha20Poly1305, KeyInit,
    aead::{AeadInPlace, generic_array::GenericArray},
};

use crate::pairing::nonce;

pub const FRAMES_PER_PACKET: u32 = 352;
pub const SAMPLE_RATE: u32 = 44_100;
/// How far ahead of the clock audio is sent, in frames: one and a half seconds.
pub const LATENCY: u32 = 22_050 + SAMPLE_RATE;
/// Packets kept for resending.
const BACKLOG: usize = 1000;
/// Timing questions answered, for the debug log.
static TIMING_REQUESTS: AtomicU32 = AtomicU32::new(0);
/// Seconds between 1900, where NTP counts from, and 1970.
const NTP_EPOCH_OFFSET: u64 = 0x83AA_7E80;

/// The time since 1970. The system clock is only read once, so correcting it doesn't put the
/// speakers and the audio out of step.
pub fn unix_now() -> Duration {
    static FIRST: OnceLock<(Instant, Duration)> = OnceLock::new();
    let (read, time) =
        FIRST.get_or_init(|| (Instant::now(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default()));
    *time + read.elapsed()
}

/// Now, as a 64-bit NTP time: seconds since 1900 above, fractions of a second below.
pub fn ntp_now() -> u64 {
    let now = unix_now();
    let fraction = (u64::from(now.subsec_micros()) << 32) / 1_000_000;
    ((now.as_secs() + NTP_EPOCH_OFFSET) << 32) | fraction
}

/// An NTP time as a count of frames.
pub fn ntp_to_frames(ntp: u64) -> u64 {
    (((u128::from(ntp) >> 16) * u128::from(SAMPLE_RATE)) >> 16) as u64
}

/// A count of frames as an NTP time.
pub fn frames_to_ntp(frames: u64) -> u64 {
    (((u128::from(frames) << 16) / u128::from(SAMPLE_RATE)) << 16) as u64
}

/// A count of frames as nanoseconds since 1970, which is how the PTP clock counts.
fn frames_to_unix_nanos(frames: u64) -> u64 {
    let nanos = u128::from(frames) * 1_000_000_000 / u128::from(SAMPLE_RATE);
    nanos.saturating_sub(u128::from(NTP_EPOCH_OFFSET) * 1_000_000_000) as u64
}

/// Encrypts AirPlay 2 audio: ChaCha20-Poly1305 over the payload, with the RTP timestamp and SSRC
/// as associated data, followed by the tag and the eight counter bytes of the nonce.
pub struct AudioCipher {
    cipher: ChaCha20Poly1305,
    counter: u64,
}

impl AudioCipher {
    pub fn new(key: &[u8; 32]) -> Self {
        Self { cipher: ChaCha20Poly1305::new(key.into()), counter: 0 }
    }

    fn seal(&mut self, header: &[u8; 12], payload: &mut Vec<u8>) {
        let nonce = nonce(self.counter);
        self.counter += 1;
        match self.cipher.encrypt_in_place_detached(GenericArray::from_slice(&nonce), &header[4..12], payload) {
            Ok(tag) => {
                payload.extend_from_slice(&tag);
                payload.extend_from_slice(&nonce[4..]);
            }
            Err(_) => payload.clear(),
        }
    }
}

/// Writes bits from the most significant end, as ALAC frames are read.
struct Bits {
    bytes: Vec<u8>,
    used: u32,
}

impl Bits {
    fn with_capacity(bytes: usize) -> Self {
        Self { bytes: Vec::with_capacity(bytes), used: 0 }
    }

    fn write(&mut self, value: u32, count: u32) {
        for bit in (0..count).rev() {
            if self.used.is_multiple_of(8) {
                self.bytes.push(0);
            }
            if (value >> bit) & 1 == 1 {
                let last = self.bytes.len() - 1;
                self.bytes[last] |= 0x80 >> (self.used % 8);
            }
            self.used += 1;
        }
    }
}

/// An uncompressed ALAC frame of interleaved stereo samples: a channel pair element marked as
/// not compressed, the samples as 16-bit big-endian values, then the end tag. A frame of other
/// than the agreed 352 frames says how many it has.
pub fn alac_frame(samples: &[i16]) -> Vec<u8> {
    let frames = (samples.len() / 2) as u32;
    let mut bits = Bits::with_capacity(samples.len() * 2 + 8);
    bits.write(1, 3); // a channel pair element
    bits.write(0, 4); // element instance
    bits.write(0, 12); // unused
    let partial = frames != FRAMES_PER_PACKET;
    bits.write(u32::from(partial), 1);
    bits.write(0, 2); // no bytes shifted
    bits.write(1, 1); // not compressed
    if partial {
        bits.write(frames, 32);
    }
    for sample in samples {
        bits.write(u32::from(*sample as u16), 16);
    }
    bits.write(7, 3); // the end tag
    bits.bytes
}

/// Where everything goes, once the receiver has said.
pub struct Ports {
    pub audio: SocketAddr,
    pub control: SocketAddr,
}

struct Shared {
    stop: AtomicBool,
    /// Frames sent since the start, counted from the clock at the start, as RTP sees them.
    head: Mutex<u64>,
    start: u64,
    sequence: AtomicU16,
    ssrc: u32,
    /// The PTP clock the receiver follows, if it does.
    ptp_clock: Option<u64>,
    backlog: Mutex<HashMap<u16, Vec<u8>>>,
    /// When the receiver last sent anything, such as asking the time, which it does while it plays.
    last_heard: Arc<Mutex<Instant>>,
    packets_sent: AtomicU32,
}

impl Shared {
    /// RTP time for the next frame to send.
    fn rtp_time(&self) -> u32 {
        let head = *self.head.lock().unwrap_or_else(PoisonError::into_inner);
        (head.wrapping_sub(self.start).wrapping_add(u64::from(LATENCY))) as u32
    }
}

/// The local sockets the receiver is told about before it answers with its own ports.
pub struct Sockets {
    pub control: UdpSocket,
    pub timing: UdpSocket,
}

impl Sockets {
    pub fn bind(local: std::net::IpAddr) -> std::io::Result<Self> {
        let control = UdpSocket::bind((local, 0))?;
        let timing = UdpSocket::bind((local, 0))?;
        control.set_read_timeout(Some(Duration::from_millis(100)))?;
        timing.set_read_timeout(Some(Duration::from_millis(100)))?;
        Ok(Self { control, timing })
    }

    pub fn control_port(&self) -> u16 {
        self.control.local_addr().map(|a| a.port()).unwrap_or(0)
    }

    pub fn timing_port(&self) -> u16 {
        self.timing.local_addr().map(|a| a.port()).unwrap_or(0)
    }
}

/// The audio on its way to one receiver. Stops when dropped.
pub struct Streamer {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

/// The RTP sequence number and time the stream starts at, which RECORD and FLUSH announce.
pub struct Start {
    pub sequence: u16,
    pub rtp_time: u32,
}

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    let _ = getrandom::fill(&mut bytes);
    bytes
}

impl Streamer {
    /// Starts answering timing questions straight away, as receivers ask during SETUP.
    pub fn prepare(ssrc: u32) -> (Arc<PreparedClock>, Start) {
        let sequence = u16::from_le_bytes(random());
        let prepared = Arc::new(PreparedClock { sequence, ssrc });
        let begin = Start { sequence, rtp_time: LATENCY };
        (prepared, begin)
    }

    /// Answers timing questions on `timing` until the returned flag is set.
    pub fn answer_timing(timing: UdpSocket) -> (Arc<AtomicBool>, Arc<Mutex<Instant>>, JoinHandle<()>) {
        let stop = Arc::new(AtomicBool::new(false));
        let heard = Arc::new(Mutex::new(Instant::now()));
        let (stopping, hearing) = (Arc::clone(&stop), Arc::clone(&heard));
        let thread = thread::spawn(move || {
            let mut packet = [0u8; 128];
            while !stopping.load(Ordering::Acquire) {
                let Ok((count, from)) = timing.recv_from(&mut packet) else { continue };
                // A timing request: type 0x52, with the receiver's send time at bytes 24 to 32.
                if count < 32 || packet[1] & 0x7f != 0x52 {
                    continue;
                }
                *hearing.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
                TIMING_REQUESTS.fetch_add(1, Ordering::Relaxed);
                let now = ntp_now().to_be_bytes();
                let mut reply = [0u8; 32];
                reply[0] = packet[0];
                reply[1] = 0x53 | 0x80;
                reply[2..4].copy_from_slice(&7u16.to_be_bytes());
                // Reference time: when they sent it. Then received and sent: now.
                reply[8..16].copy_from_slice(&packet[24..32]);
                reply[16..24].copy_from_slice(&now);
                reply[24..32].copy_from_slice(&now);
                let _ = timing.send_to(&reply, from);
            }
        });
        (stop, heard, thread)
    }

    /// Starts sending `tap` in real time, with sync packets and resends.
    pub fn start(
        clock: &PreparedClock,
        tap: Tap,
        control: UdpSocket,
        ports: &Ports,
        cipher: Option<AudioCipher>,
        ptp_clock: Option<u64>,
        heard: Arc<Mutex<Instant>>,
    ) -> std::io::Result<Self> {
        let audio = UdpSocket::bind((control.local_addr()?.ip(), 0))?;
        audio.connect(ports.audio)?;
        let start = ntp_to_frames(ntp_now());
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            head: Mutex::new(start),
            start,
            sequence: AtomicU16::new(clock.sequence),
            ssrc: clock.ssrc,
            ptp_clock,
            backlog: Mutex::new(HashMap::new()),
            last_heard: heard,
            packets_sent: AtomicU32::new(0),
        });
        let mut threads = Vec::new();
        {
            let shared = Arc::clone(&shared);
            threads.push(
                thread::Builder::new()
                    .name("airplay-audio".into())
                    .spawn(move || send_audio(&shared, tap, &audio, cipher))?,
            );
        }
        {
            let shared = Arc::clone(&shared);
            let to = ports.control;
            threads.push(
                thread::Builder::new()
                    .name("airplay-control".into())
                    .spawn(move || control_loop(&shared, &control, to))?,
            );
        }
        Ok(Self { shared, threads })
    }

    /// RTP time of the next frame, for metadata that should line up with the audio.
    pub fn rtp_time(&self) -> u32 {
        self.shared.rtp_time()
    }

    pub fn packets_sent(&self) -> u32 {
        self.shared.packets_sent.load(Ordering::Relaxed)
    }

    pub fn last_heard(&self) -> Instant {
        *self.shared.last_heard.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for Streamer {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

/// Where the stream's numbering starts, chosen before the receiver is set up. Its clock starts
/// with the audio, so time spent setting up doesn't eat into the receiver's buffer.
pub struct PreparedClock {
    sequence: u16,
    ssrc: u32,
}

fn trim_backlog(tap: &mut Tap) -> bool {
    let delay_ms = tap.delay_ms();
    if tap.queued_ms() > delay_ms + 400 {
        tap.trim_to(delay_ms + 150);
        return true;
    }
    false
}

/// Frames to leave out when more are owed than the speaker's buffer holds, such as after the
/// computer has been asleep. They're all too late to play, so sending them would only flood it.
fn frames_to_skip(due: u64, sent: u64) -> u64 {
    let packet = u64::from(FRAMES_PER_PACKET);
    let owed = due.saturating_sub(sent);
    if owed > u64::from(LATENCY) { owed / packet * packet } else { 0 }
}

fn send_audio(shared: &Shared, mut tap: Tap, socket: &UdpSocket, mut cipher: Option<AudioCipher>) {
    let samples_per_packet = FRAMES_PER_PACKET as usize * 2;
    let mut samples = vec![0.0f32; samples_per_packet];
    let began = Instant::now();
    let mut frames_sent: u64 = 0;
    let mut first = true;
    // For the debug log: the loudest sample and how many packets the source couldn't fill.
    let (mut peak, mut short, mut packets, mut reported) = (0.0f32, 0u32, 0u32, Instant::now());
    // Also how often audio was dropped to catch up, and the longest wait between packets.
    let (mut trims, mut longest, mut last_sent) = (0u32, Duration::ZERO, Instant::now());
    while !shared.stop.load(Ordering::Acquire) {
        if reported.elapsed() >= Duration::from_secs(5) {
            let timing = TIMING_REQUESTS.swap(0, Ordering::Relaxed);
            let longest_ms = longest.as_millis() as u64;
            tracing::debug!(peak, short, packets, trims, longest_ms, timing, "audio sent in the last 5 seconds");
            (peak, short, packets, reported) = (0.0, 0, 0, Instant::now());
            (trims, longest) = (0, Duration::ZERO);
        }
        let due = began.elapsed().as_micros() as u64 * u64::from(SAMPLE_RATE) / 1_000_000;
        let skipped = frames_to_skip(due, frames_sent);
        if skipped > 0 {
            tracing::debug!(skipped, "too far behind to catch up");
            frames_sent += skipped;
            *shared.head.lock().unwrap_or_else(PoisonError::into_inner) += skipped;
        }
        if frames_sent + u64::from(FRAMES_PER_PACKET) > due {
            thread::sleep(Duration::from_millis(2));
            continue;
        }
        // The source and this clock drift apart a little; don't let audio pile up.
        if trim_backlog(&mut tap) {
            trims += 1;
        }
        let got = tap.take(&mut samples);
        samples[got..].fill(0.0);
        packets += 1;
        if got < samples.len() {
            short += 1;
        }
        peak = samples.iter().fold(peak, |p, s| p.max(s.abs()));

        let sequence = shared.sequence.fetch_add(1, Ordering::Relaxed);
        let rtp_time = shared.rtp_time();
        let mut header = [0u8; 12];
        header[0] = 0x80;
        header[1] = if first { 0xe0 } else { 0x60 };
        header[2..4].copy_from_slice(&sequence.to_be_bytes());
        header[4..8].copy_from_slice(&rtp_time.to_be_bytes());
        header[8..12].copy_from_slice(&shared.ssrc.to_be_bytes());
        // Uncompressed ALAC, which every receiver plays. Some that say they take PCM play nothing.
        let mut payload = alac_frame(&samples.iter().map(|s| to_i16(*s)).collect::<Vec<_>>());
        if let Some(cipher) = &mut cipher {
            cipher.seal(&header, &mut payload);
        }
        let mut packet = header.to_vec();
        packet.extend(payload);
        let _ = socket.send(&packet);
        longest = longest.max(last_sent.elapsed());
        last_sent = Instant::now();
        {
            let mut backlog = shared.backlog.lock().unwrap_or_else(PoisonError::into_inner);
            backlog.insert(sequence, packet);
            if backlog.len() > BACKLOG {
                backlog.remove(&sequence.wrapping_sub(BACKLOG as u16));
            }
        }
        first = false;
        frames_sent += u64::from(FRAMES_PER_PACKET);
        *shared.head.lock().unwrap_or_else(PoisonError::into_inner) += u64::from(FRAMES_PER_PACKET);
        shared.packets_sent.fetch_add(1, Ordering::Relaxed);
    }
}

/// The packet for receivers that follow the PTP clock: the frame due now, the time by that clock,
/// how far ahead audio is sent, and which clock it is.
fn ptp_sync_packet(head: u64, rtp_time: u32, clock: u64, first: bool) -> [u8; 28] {
    let mut packet = [0u8; 28];
    packet[0] = if first { 0x90 } else { 0x80 };
    packet[1] = 0xd7;
    packet[2..4].copy_from_slice(&6u16.to_be_bytes());
    packet[4..8].copy_from_slice(&rtp_time.wrapping_sub(LATENCY).to_be_bytes());
    packet[8..16].copy_from_slice(&frames_to_unix_nanos(head).to_be_bytes());
    // Receivers add a quarter of a second of their own, as they do to the other kind.
    packet[16..20].copy_from_slice(&rtp_time.wrapping_sub(SAMPLE_RATE / 4).to_be_bytes());
    packet[20..28].copy_from_slice(&clock.to_be_bytes());
    packet
}

fn sync_packet(shared: &Shared, first: bool) -> Vec<u8> {
    let head = *shared.head.lock().unwrap_or_else(PoisonError::into_inner);
    let rtp_time = (head.wrapping_sub(shared.start).wrapping_add(u64::from(LATENCY))) as u32;
    if let Some(clock) = shared.ptp_clock {
        return ptp_sync_packet(head, rtp_time, clock, first).to_vec();
    }
    let mut packet = [0u8; 20];
    packet[0] = if first { 0x90 } else { 0x80 };
    packet[1] = 0xd4;
    packet[2..4].copy_from_slice(&7u16.to_be_bytes());
    packet[4..8].copy_from_slice(&rtp_time.wrapping_sub(LATENCY).to_be_bytes());
    packet[8..16].copy_from_slice(&frames_to_ntp(head).to_be_bytes());
    packet[16..20].copy_from_slice(&rtp_time.to_be_bytes());
    packet.to_vec()
}

fn control_loop(shared: &Shared, socket: &UdpSocket, to: SocketAddr) {
    let mut first = true;
    let mut last_sync = Instant::now() - Duration::from_secs(2);
    let mut request = [0u8; 64];
    while !shared.stop.load(Ordering::Acquire) {
        if last_sync.elapsed() >= Duration::from_secs(1) {
            last_sync = Instant::now();
            let _ = socket.send_to(&sync_packet(shared, first), to);
            first = false;
        }
        let Ok((count, from)) = socket.recv_from(&mut request) else { continue };
        *shared.last_heard.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
        // A resend request: type 0x55, then the first lost sequence number and how many.
        if count < 8 || request[1] & 0x7f != 0x55 {
            continue;
        }
        let lost = u16::from_be_bytes([request[4], request[5]]);
        let how_many = u16::from_be_bytes([request[6], request[7]]).min(64);
        tracing::debug!(lost, how_many, "the speaker asked for packets again");
        let backlog = shared.backlog.lock().unwrap_or_else(PoisonError::into_inner);
        for offset in 0..how_many {
            let sequence = lost.wrapping_add(offset);
            if let Some(packet) = backlog.get(&sequence) {
                let mut resend = vec![0x80, 0xd6];
                resend.extend_from_slice(&packet[2..4]);
                resend.extend_from_slice(packet);
                let _ = socket.send_to(&resend, from);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trimming_backlog_preserves_the_speaker_delay() {
        let hub = airtandem_audio::Hub::new();
        for delay in [0, 1000, 5000] {
            let mut tap = hub.tap(delay);
            assert!(!trim_backlog(&mut tap));
            hub.push(&vec![0.5; SAMPLE_RATE as usize]); // Half a second of stereo audio.
            assert!(trim_backlog(&mut tap));
            assert_eq!(tap.queued_ms(), u64::from(delay) + 150);
        }
    }

    #[test]
    fn a_ptp_sync_ties_the_frame_due_now_to_the_clock() {
        // Both kinds of sync packet must give the same moment, so speakers of each kind stay together.
        let now = unix_now();
        let head = ntp_to_frames(ntp_now());
        let nanos = u128::from(frames_to_unix_nanos(head));
        assert!(nanos.abs_diff(now.as_nanos()) < 5_000_000);
        let packet = ptp_sync_packet(head, 100_000, 0x0211_2233_4455_0008, true);
        assert_eq!(packet[..4], [0x90, 0xd7, 0, 6]);
        assert_eq!(packet[4..8], (100_000 - LATENCY).to_be_bytes());
        assert_eq!(packet[16..20], (100_000 - 11_025u32).to_be_bytes());
        assert_eq!(packet[20..], 0x0211_2233_4455_0008u64.to_be_bytes());
    }

    #[test]
    fn a_long_gap_is_skipped_and_a_short_one_caught_up() {
        assert_eq!(frames_to_skip(44_100, 0), 0);
        let hour = 3600 * u64::from(SAMPLE_RATE);
        let skipped = frames_to_skip(hour, 0);
        assert!(hour - skipped < u64::from(FRAMES_PER_PACKET));
        assert_eq!(skipped % u64::from(FRAMES_PER_PACKET), 0);
        assert_eq!(frames_to_skip(10, 20), 0);
    }

    #[test]
    fn ntp_and_frames_convert_both_ways() {
        let frames = 44_100 * 3600;
        let back = ntp_to_frames(frames_to_ntp(frames));
        assert!(back.abs_diff(frames) <= 1, "{back} vs {frames}");
        // One second of NTP time is the sample rate in frames.
        assert_eq!(ntp_to_frames(1 << 32), 44_100);
    }

    #[test]
    fn now_is_after_2020() {
        // 2020-01-01 in NTP seconds.
        assert!(ntp_now() >> 32 > 3_786_825_600);
    }

    #[test]
    fn alac_frames_hold_samples_uncompressed() {
        let samples = vec![0x1234i16; FRAMES_PER_PACKET as usize * 2];
        let frame = alac_frame(&samples);
        // 23 bits of header, 16 bits a sample, 3 bits of end tag, rounded up to whole bytes.
        assert_eq!(frame.len(), (23 + 16 * samples.len() + 3).div_ceil(8));
        // 001 0000 000000000000 0 00 1: a channel pair, full length, not compressed.
        assert_eq!(&frame[..2], &[0x20, 0x00]);
        assert_eq!(frame[2] & 0xfe, 0x02);
        // The first sample starts on the last bit of the third byte.
        assert_eq!(frame[2] & 1, 0);
        assert_eq!(frame[3], 0x24);
        // A short frame says how many frames it has.
        assert!(alac_frame(&[1, 2]).len() > 4 + 4);
    }

    #[test]
    fn audio_encryption_appends_tag_and_nonce() {
        let mut cipher = AudioCipher::new(&[3u8; 32]);
        let header = [0x80, 0x60, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3];
        let mut payload = vec![0u8; 1408];
        cipher.seal(&header, &mut payload);
        assert_eq!(payload.len(), 1408 + 16 + 8);
        assert_eq!(&payload[1424..], &[0u8; 8]);
        let mut second = vec![0u8; 1408];
        cipher.seal(&header, &mut second);
        assert_eq!(&second[1424..], &1u64.to_le_bytes());
    }
}
