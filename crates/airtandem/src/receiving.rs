//! Playing audio that another computer sends to this one, on this computer's default device.

use std::{
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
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

struct Playback {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

struct Inner {
    gain: Gain,
    playback: Mutex<Option<Playback>>,
    status: Mutex<Option<ReceiverStatus>>,
    told: Box<dyn Fn(Event) + Send + Sync>,
}

impl Inner {
    /// Stops what's playing. With `wait`, returns once it has stopped; otherwise it stops by
    /// itself within a few seconds, so the window never waits on a sender that's gone quiet.
    fn stop(&self, wait: bool) {
        let mut playback = self.playback.lock().unwrap_or_else(PoisonError::into_inner);
        Self::end(playback.take(), wait);
    }

    fn end(old: Option<Playback>, wait: bool) {
        if let Some(old) = old {
            old.stop.store(true, Ordering::Release);
            if wait {
                let _ = old.thread.join();
            }
        }
    }

    fn play(self: &Arc<Self>, uri: String) {
        // Held throughout, so two senders starting at once can't leave one playing unseen.
        let mut playback = self.playback.lock().unwrap_or_else(PoisonError::into_inner);
        Self::end(playback.take(), true);
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let inner = Arc::clone(self);
        let thread = thread::Builder::new().name("receiving".into()).spawn(move || {
            let result = inner.run(&uri, &stopping);
            if let Some(status) = inner.status.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
                status.stopped(&uri);
            }
            match result {
                Err(error) => {
                    tracing::warn!(%error, "couldn't play audio sent to this computer");
                    (inner.told)(Event::Stopped(Some(error)));
                }
                // Stopping for a new address isn't worth saying.
                Ok(()) if stopping.load(Ordering::Acquire) => {}
                Ok(()) => (inner.told)(Event::Stopped(None)),
            }
        });
        match thread {
            Ok(thread) => *playback = Some(Playback { stop, thread }),
            Err(error) => tracing::warn!(%error, "couldn't start receiving"),
        }
    }

    fn run(&self, uri: &str, stop: &AtomicBool) -> Result<(), String> {
        let mut stream = AudioStream::open(uri).map_err(|e| e.to_string())?;
        let hub = Hub::new();
        let _output = LocalOutput::start(None, hub.tap(0), self.gain.clone(), 0)?;
        (self.told)(Event::Started);
        let mut resampler = Resampler::new(stream.rate());
        let mut samples = Vec::new();
        let mut converted = Vec::new();
        while !stop.load(Ordering::Acquire) {
            match stream.read(&mut samples) {
                Ok(0) => return Ok(()),
                Ok(_) => {
                    resampler.convert(&samples, &mut converted);
                    hub.push(&converted);
                }
                Err(error) if stop.load(Ordering::Acquire) => {
                    tracing::debug!(%error, "receiving ended");
                    return Ok(());
                }
                Err(error) => return Err(error.to_string()),
            }
        }
        Ok(())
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
            playback: Mutex::new(None),
            status: Mutex::new(None),
            told: Box::new(told),
        });
        let handling = Arc::clone(&inner);
        let handler: ReceiverHandler = Arc::new(move |command| match command {
            ReceiverCommand::Play(uri) => handling.play(uri),
            ReceiverCommand::Stop => handling.stop(true),
            ReceiverCommand::Volume(volume) => {
                handling.gain.set(f32::from(volume) / 100.0);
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
        self.inner.stop(false);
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
