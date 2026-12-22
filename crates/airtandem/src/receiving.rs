//! Playing audio that another computer sends to this one, on this computer's default device.

use std::{
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use airtandem_audio::{
    Hub,
    format::SAMPLE_RATE,
    windows::{Gain, LocalOutput},
};
use airtandem_upnp::{AudioStream, Receiver, ReceiverCommand, ReceiverHandler, ReceiverStatus};

/// What happened, for the window to say.
pub enum Event {
    Started,
    /// The sender stopped, or the audio couldn't be played: the reason, if it failed.
    Stopped(Option<String>),
    /// The sender changed the volume, from 0 to 100.
    Volume(u8),
}

/// One address being played. It isn't waited for when it's stopped, since it can take a few
/// seconds to notice if its sender has gone quiet.
#[derive(Default)]
struct Playback {
    stop: AtomicBool,
    started: AtomicBool,
}

impl Playback {
    fn stopping(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }
}

#[derive(Default)]
struct Current {
    playback: Option<Arc<Playback>>,
    /// Whether receiving has been turned off, so nothing more may start.
    closed: bool,
}

struct Inner {
    gain: Gain,
    current: Mutex<Current>,
    status: Mutex<Option<ReceiverStatus>>,
    told: Box<dyn Fn(Event) + Send + Sync>,
}

/// The most audio sent ahead when it arrives faster than it plays, well within what the output
/// lets build up before it skips some.
const AHEAD_MS: u64 = 200;

impl Inner {
    fn lock(&self) -> std::sync::MutexGuard<'_, Current> {
        self.current.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Stops what's playing. Returns whether anything was heard from it.
    fn stop(&self) -> bool {
        self.lock().playback.take().is_some_and(|old| {
            old.stop.store(true, Ordering::Release);
            old.started.load(Ordering::Acquire)
        })
    }

    fn play(self: &Arc<Self>, uri: String) {
        self.stop();
        let mut current = self.lock();
        if current.closed {
            return;
        }
        let playback = Arc::new(Playback::default());
        let playing = Arc::clone(&playback);
        let inner = Arc::clone(self);
        let thread = thread::Builder::new().name("receiving".into()).spawn(move || {
            let result = inner.run(&uri, &playing);
            // Whoever stopped it has said so, and may have started another by now.
            if playing.stopping() {
                return;
            }
            playing.started.store(false, Ordering::Release);
            if let Some(status) = inner.status.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
                status.stopped(&uri);
            }
            if let Err(error) = &result {
                tracing::warn!(%error, "couldn't play audio sent to this computer");
            }
            (inner.told)(Event::Stopped(result.err()));
        });
        match thread {
            Ok(_) => current.playback = Some(playback),
            Err(error) => tracing::warn!(%error, "couldn't start receiving"),
        }
    }

    fn run(&self, uri: &str, playback: &Playback) -> Result<(), String> {
        let mut stream = AudioStream::open(uri).map_err(|e| e.to_string())?;
        if playback.stopping() {
            return Ok(());
        }
        let hub = Hub::new();
        let mut output = LocalOutput::start(None, hub.tap(0), self.gain.clone(), 0)?;
        playback.started.store(true, Ordering::Release);
        (self.told)(Event::Started);
        let mut resampler = Resampler::new(stream.rate());
        let mut samples = Vec::new();
        let mut converted = Vec::new();
        while !playback.stopping() {
            if stream.read(&mut samples).map_err(|e| e.to_string())? == 0 {
                break;
            }
            if hub.taps() == 0 {
                // The device went away, so carry on with whichever is the default now.
                output = LocalOutput::start(None, hub.tap(0), self.gain.clone(), 0)?;
            }
            resampler.convert(&samples, &mut converted);
            if stream.is_finite() {
                push_in_step(&hub, &converted, playback);
            } else {
                hub.push(&converted);
            }
        }
        // Let the last of it play.
        let deadline = Instant::now() + Duration::from_millis(500);
        while hub.queued_ms() > 0 && !playback.stopping() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        drop(output);
        Ok(())
    }
}

/// Passes on audio no faster than it plays, for a file that arrives sooner than that.
fn push_in_step(hub: &Hub, samples: &[f32], playback: &Playback) {
    // Twenty milliseconds of stereo.
    for piece in samples.chunks(SAMPLE_RATE as usize / 50 * 2) {
        while hub.queued_ms() > AHEAD_MS {
            if playback.stopping() {
                return;
            }
            thread::sleep(Duration::from_millis(5));
        }
        hub.push(piece);
    }
}

/// Lets other computers on the network play through this one, until dropped.
pub struct Receiving {
    receiver: Receiver,
    inner: Arc<Inner>,
}

impl Receiving {
    pub fn start(
        name: &str,
        udn: &str,
        volume: u8,
        told: impl Fn(Event) + Send + Sync + 'static,
    ) -> Result<Self, String> {
        let inner = Arc::new(Inner {
            gain: Gain::new(f32::from(volume) / 100.0),
            current: Mutex::default(),
            status: Mutex::new(None),
            told: Box::new(told),
        });
        let handling = Arc::clone(&inner);
        let handler: ReceiverHandler = Arc::new(move |command| match command {
            ReceiverCommand::Play(uri) => handling.play(uri),
            ReceiverCommand::Stop => {
                if handling.stop() {
                    (handling.told)(Event::Stopped(None));
                }
            }
            ReceiverCommand::Volume(volume, muted) => {
                handling.gain.set(if muted { 0.0 } else { f32::from(volume) / 100.0 });
                (handling.told)(Event::Volume(volume));
            }
        });
        let receiver = Receiver::start(name, udn, volume, handler).map_err(|e| e.to_string())?;
        *inner.status.lock().unwrap_or_else(PoisonError::into_inner) = Some(receiver.status());
        Ok(Self { receiver, inner })
    }
}

impl Drop for Receiving {
    fn drop(&mut self) {
        tracing::debug!(port = self.receiver.port(), "stopping the receiver");
        self.inner.lock().closed = true;
        self.inner.stop();
    }
}

/// Converts stereo audio to [`SAMPLE_RATE`] by straight-line steps between samples, which is
/// plenty for the rare sender that uses another rate.
struct Resampler {
    /// Input frames per output frame.
    step: f64,
    /// Where the next output frame falls, in input frames from the start of the next block.
    position: f64,
    last: [f32; 2],
}

impl Resampler {
    fn new(rate: u32) -> Self {
        Self { step: f64::from(rate) / f64::from(SAMPLE_RATE), position: 0.0, last: [0.0; 2] }
    }

    fn convert(&mut self, input: &[f32], out: &mut Vec<f32>) {
        out.clear();
        if self.step == 1.0 {
            out.extend_from_slice(input);
            return;
        }
        let frames = input.len() / 2;
        let frame = |i: isize| -> [f32; 2] {
            if i < 0 { self.last } else { [input[i as usize * 2], input[i as usize * 2 + 1]] }
        };
        // Positions count from the previous block's last frame, so an output frame always has a
        // frame on each side of it.
        while self.position < frames as f64 {
            let at = self.position.floor();
            let fraction = (self.position - at) as f32;
            let (a, b) = (frame(at as isize - 1), frame(at as isize));
            out.push(a[0] + (b[0] - a[0]) * fraction);
            out.push(a[1] + (b[1] - a[1]) * fraction);
            self.position += self.step;
        }
        if frames > 0 {
            self.position -= frames as f64;
            self.last = frame(frames as isize - 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_passed_on_no_faster_than_it_plays() {
        let hub = Hub::new();
        let mut tap = hub.tap(0);
        let playback = Playback::default();
        let second = vec![0.25; SAMPLE_RATE as usize * 2];
        thread::scope(|scope| {
            let sending = scope.spawn(|| push_in_step(&hub, &second, &playback));
            let mut out = vec![0.0; 1764];
            let mut got = 0;
            while got < second.len() {
                assert!(tap.queued_ms() <= AHEAD_MS + 20);
                got += tap.take(&mut out);
                thread::sleep(Duration::from_millis(1));
            }
            sending.join().unwrap();
            assert_eq!(got, second.len());
        });
    }

    #[test]
    fn nothing_starts_once_receiving_is_off() {
        let inner = Arc::new(Inner {
            gain: Gain::new(0.0),
            current: Mutex::new(Current { playback: None, closed: true }),
            status: Mutex::new(None),
            told: Box::new(|_| {}),
        });
        inner.play("http://127.0.0.1:9/a.wav".into());
        assert!(inner.lock().playback.is_none());
    }

    #[test]
    fn audio_at_the_usual_rate_passes_straight_through() {
        let mut resampler = Resampler::new(SAMPLE_RATE);
        let mut out = Vec::new();
        resampler.convert(&[0.1, 0.2, 0.3, 0.4], &mut out);
        assert_eq!(out, vec![0.1, 0.2, 0.3, 0.4]);
    }

    #[test]
    fn other_rates_come_out_at_the_usual_rate() {
        let mut resampler = Resampler::new(48_000);
        let mut out = Vec::new();
        let mut total = 0;
        let block: Vec<f32> = (0..9600).map(|i| (i / 2) as f32).collect();
        for _ in 0..10 {
            resampler.convert(&block, &mut out);
            total += out.len() / 2;
        }
        // A second at 48 kHz is a second at 44.1 kHz, give or take a frame.
        assert!((total as i64 - i64::from(SAMPLE_RATE)).abs() <= 2, "{total}");
    }
}
