//! Shares one source's audio with every connected speaker.
//!
//! The source pushes samples into the [`Hub`]. Each speaker takes a [`Tap`], which keeps its own
//! short queue, so a slow speaker never holds up the others. A tap that falls too far behind
//! loses its oldest audio rather than growing without limit.

use std::{
    collections::VecDeque,
    sync::{Arc, Condvar, Mutex, PoisonError, Weak},
    time::{Duration, Instant},
};

use crate::{
    effects::{Adjustments, Effects},
    format::{CHANNELS, SAMPLE_RATE},
};

/// The most audio a tap holds before its oldest is dropped.
const MAX_QUEUED_MS: u64 = 2_000;

fn samples_for_ms(ms: u64) -> usize {
    (SAMPLE_RATE as u64 * ms / 1000) as usize * CHANNELS
}

struct Queue {
    samples: VecDeque<f32>,
    /// The longest this tap may hold, including its delay.
    limit: usize,
    closed: bool,
}

struct Shared {
    queue: Mutex<Queue>,
    ready: Condvar,
}

/// The audio from whichever source is chosen, shared out to taps.
#[derive(Default)]
pub struct Hub {
    taps: Mutex<Vec<Weak<Shared>>>,
    /// The equaliser and balance, applied once for every speaker.
    effects: Mutex<Effects>,
}

impl Hub {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Changes the equaliser and balance from the next audio on.
    pub fn set_adjustments(&self, adjustments: Adjustments) {
        self.effects.lock().unwrap_or_else(PoisonError::into_inner).set(adjustments);
    }

    /// Hands interleaved stereo samples to every tap, after the sound adjustments.
    pub fn push(&self, samples: &[f32]) {
        let adjusted;
        let samples = {
            let mut effects = self.effects.lock().unwrap_or_else(PoisonError::into_inner);
            if effects.is_flat() {
                samples
            } else {
                let mut copy = samples.to_vec();
                effects.apply(&mut copy);
                adjusted = copy;
                &adjusted[..]
            }
        };
        let mut taps = self.taps.lock().unwrap_or_else(PoisonError::into_inner);
        taps.retain(|weak| {
            let Some(shared) = weak.upgrade() else {
                return false;
            };
            let mut queue = shared.queue.lock().unwrap_or_else(PoisonError::into_inner);
            queue.samples.extend(samples);
            let excess = queue.samples.len().saturating_sub(queue.limit);
            // Whole frames only, so left and right never swap.
            let excess = excess.next_multiple_of(CHANNELS).min(queue.samples.len());
            queue.samples.drain(..excess);
            drop(queue);
            shared.ready.notify_all();
            true
        });
    }

    /// A new tap that starts with `delay_ms` of silence, which holds that speaker back by as much.
    pub fn tap(&self, delay_ms: u32) -> Tap {
        let delay = samples_for_ms(u64::from(delay_ms));
        let shared = Arc::new(Shared {
            queue: Mutex::new(Queue {
                samples: std::iter::repeat_n(0.0, delay).collect(),
                limit: delay + samples_for_ms(MAX_QUEUED_MS),
                closed: false,
            }),
            ready: Condvar::new(),
        });
        self.taps.lock().unwrap_or_else(PoisonError::into_inner).push(Arc::downgrade(&shared));
        Tap { shared, delay_ms: u64::from(delay_ms), started: None, delivered: 0 }
    }

    /// How many taps are still in use.
    pub fn taps(&self) -> usize {
        let mut taps = self.taps.lock().unwrap_or_else(PoisonError::into_inner);
        taps.retain(|weak| weak.strong_count() > 0);
        taps.len()
    }

    /// How much audio is waiting in the fullest tap, for a source that could run ahead.
    pub fn queued_ms(&self) -> u64 {
        let taps = self.taps.lock().unwrap_or_else(PoisonError::into_inner);
        let queued = |shared: Arc<Shared>| {
            let samples = shared.queue.lock().unwrap_or_else(PoisonError::into_inner).samples.len();
            (samples / CHANNELS) as u64 * 1000 / SAMPLE_RATE as u64
        };
        taps.iter().filter_map(Weak::upgrade).map(queued).max().unwrap_or(0)
    }
}

/// One speaker's share of the audio.
pub struct Tap {
    shared: Arc<Shared>,
    delay_ms: u64,
    /// When paced reading began.
    started: Option<Instant>,
    /// Samples handed out by paced reading.
    delivered: u64,
}

impl Tap {
    /// Takes whatever is queued, up to `out.len()` samples, without waiting. Returns how many.
    pub fn take(&mut self, out: &mut [f32]) -> usize {
        let mut queue = self.shared.queue.lock().unwrap_or_else(PoisonError::into_inner);
        let count = queue.samples.len().min(out.len()) / CHANNELS * CHANNELS;
        for (slot, sample) in out.iter_mut().zip(queue.samples.drain(..count)) {
            *slot = sample;
        }
        count
    }

    /// How much of the queue is the speaker's configured delay, in milliseconds.
    pub fn delay_ms(&self) -> u64 {
        self.delay_ms
    }

    /// How much audio is waiting, in milliseconds.
    pub fn queued_ms(&self) -> u64 {
        let queue = self.shared.queue.lock().unwrap_or_else(PoisonError::into_inner);
        (queue.samples.len() / CHANNELS) as u64 * 1000 / u64::from(SAMPLE_RATE)
    }

    /// Drops queued audio beyond `keep_ms`, for a speaker whose clock runs slower than the source.
    pub fn trim_to(&mut self, keep_ms: u64) {
        let keep = samples_for_ms(keep_ms);
        let mut queue = self.shared.queue.lock().unwrap_or_else(PoisonError::into_inner);
        let excess = queue.samples.len().saturating_sub(keep) / CHANNELS * CHANNELS;
        queue.samples.drain(..excess);
    }

    /// Fills `out` in step with the clock, for speakers that read as fast as they're allowed.
    ///
    /// Waits for audio, but when the source has gone quiet and sent nothing (some apps stop
    /// sending when they pause), hands out silence instead, so the speaker doesn't decide the
    /// stream has ended. Returns `None` once the tap is closed.
    pub fn read_paced(&mut self, out: &mut [f32]) -> Option<usize> {
        let started = *self.started.get_or_insert_with(Instant::now);
        let mut queue = self.shared.queue.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if queue.closed {
                return None;
            }
            let available = queue.samples.len().min(out.len()) / CHANNELS * CHANNELS;
            if available > 0 {
                for (slot, sample) in out.iter_mut().zip(queue.samples.drain(..available)) {
                    *slot = sample;
                }
                self.delivered += available as u64;
                return Some(available);
            }
            // How far the clock says the speaker should have got, less a margin for jitter.
            let elapsed = started.elapsed().as_millis() as u64;
            let due = samples_for_ms(elapsed.saturating_sub(250)) as u64;
            if due > self.delivered {
                let silence = ((due - self.delivered) as usize).min(out.len()) / CHANNELS * CHANNELS;
                if silence > 0 {
                    out[..silence].fill(0.0);
                    self.delivered += silence as u64;
                    return Some(silence);
                }
            }
            queue = self
                .shared
                .ready
                .wait_timeout(queue, Duration::from_millis(20))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// Ends any paced reading, now and later, from another thread.
    pub fn closer(&self) -> TapCloser {
        TapCloser(Arc::clone(&self.shared))
    }
}

/// Closes a tap from another thread.
#[derive(Clone)]
pub struct TapCloser(Arc<Shared>);

impl TapCloser {
    pub fn close(&self) {
        self.0.queue.lock().unwrap_or_else(PoisonError::into_inner).closed = true;
        self.0.ready.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tap_gets_the_audio() {
        let hub = Hub::new();
        let mut a = hub.tap(0);
        let mut b = hub.tap(0);
        hub.push(&[0.1, 0.2, 0.3, 0.4]);
        let mut out = [0.0; 8];
        assert_eq!(a.take(&mut out), 4);
        assert_eq!(&out[..4], &[0.1, 0.2, 0.3, 0.4]);
        assert_eq!(b.take(&mut out), 4);
        assert_eq!(a.take(&mut out), 0);
    }

    #[test]
    fn a_delay_starts_with_silence() {
        let hub = Hub::new();
        let tap = hub.tap(100);
        assert_eq!(tap.queued_ms(), 100);
    }

    #[test]
    fn a_dropped_tap_is_forgotten() {
        let hub = Hub::new();
        let tap = hub.tap(0);
        assert_eq!(hub.taps(), 1);
        drop(tap);
        hub.push(&[0.0, 0.0]);
        assert_eq!(hub.taps(), 0);
    }

    #[test]
    fn a_lagging_tap_keeps_only_the_newest_audio() {
        let hub = Hub::new();
        let mut tap = hub.tap(0);
        let block = vec![0.5; samples_for_ms(500)];
        for _ in 0..10 {
            hub.push(&block);
        }
        assert!(tap.queued_ms() <= MAX_QUEUED_MS);
        tap.trim_to(100);
        assert!(tap.queued_ms() <= 100);
    }

    #[test]
    fn paced_reading_fills_quiet_with_silence_and_stops_when_closed() {
        let hub = Hub::new();
        let mut tap = hub.tap(0);
        let closer = tap.closer();
        let mut out = vec![1.0; 2048];
        // Nothing is pushed, so after the margin the clock asks for silence.
        std::thread::sleep(Duration::from_millis(300));
        let got = tap.read_paced(&mut out).unwrap();
        assert!(got > 0 && out[..got].iter().all(|s| *s == 0.0));
        closer.close();
        assert_eq!(tap.read_paced(&mut out), None);
    }
}
