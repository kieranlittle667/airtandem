//! Shares one source's audio with every connected speaker.
//!
//! The source pushes samples into the [`Hub`]. Each speaker takes a [`Tap`], which keeps its own
//! short queue, so a slow speaker never holds up the others. A tap that falls too far behind
//! loses its oldest audio rather than growing without limit.

use std::{
    collections::VecDeque,
    sync::{
        Arc, Condvar, Mutex, PoisonError, Weak,
        atomic::{AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use crate::{
    effects::{Adjustments, Effects},
    format::{CHANNELS, SAMPLE_RATE},
};

/// The most audio a tap holds before its oldest is dropped.
const MAX_QUEUED_MS: u64 = 2_000;
/// A longer wait than this between pushes means the source paused, not that it was a little late.
const PAUSE: Duration = Duration::from_millis(100);

fn samples_for_ms(ms: u64) -> usize {
    (SAMPLE_RATE as u64 * ms / 1000) as usize * CHANNELS
}

/// How far a speaker is held back, in milliseconds. It can be changed while the speaker plays.
#[derive(Clone, Default)]
pub struct Delay(Arc<AtomicU32>);

impl Delay {
    pub fn new(ms: u32) -> Self {
        Self(Arc::new(AtomicU32::new(ms)))
    }

    pub fn set(&self, ms: u32) {
        self.0.store(ms, Ordering::Relaxed);
    }

    pub fn get(&self) -> u32 {
        self.0.load(Ordering::Relaxed)
    }
}

struct Queue {
    samples: VecDeque<f32>,
    delay_ms: u64,
    /// How much of the queue holds the speaker back.
    delay: usize,
    /// The longest this tap may hold, including its delay.
    limit: usize,
    closed: bool,
    pushed: Instant,
}

impl Queue {
    /// Holds the speaker back by a new amount: a longer delay plays silence next, and a shorter
    /// one skips what would have played.
    fn set_delay(&mut self, delay_ms: u64) {
        if delay_ms == self.delay_ms {
            return;
        }
        let delay = samples_for_ms(delay_ms);
        if delay > self.delay {
            for _ in self.delay..delay {
                self.samples.push_front(0.0);
            }
        } else {
            let skip = (self.delay - delay).min(self.samples.len()) / CHANNELS * CHANNELS;
            self.samples.drain(..skip);
        }
        self.delay = delay;
        self.delay_ms = delay_ms;
        self.limit = delay + samples_for_ms(MAX_QUEUED_MS);
    }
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
            // The speaker plays on through its delay while the source is paused, so put it back.
            if queue.pushed.elapsed() > PAUSE && queue.samples.len() < queue.delay {
                let delay = queue.delay;
                queue.samples.resize(delay, 0.0);
            }
            queue.pushed = Instant::now();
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
        self.tap_with(Delay::new(delay_ms))
    }

    /// A new tap whose delay follows `delay` as it changes.
    pub fn tap_with(&self, delay: Delay) -> Tap {
        let wanted = delay;
        let delay_ms = u64::from(wanted.get());
        let delay = samples_for_ms(delay_ms);
        let shared = Arc::new(Shared {
            queue: Mutex::new(Queue {
                samples: std::iter::repeat_n(0.0, delay).collect(),
                delay_ms,
                delay,
                limit: delay + samples_for_ms(MAX_QUEUED_MS),
                closed: false,
                pushed: Instant::now(),
            }),
            ready: Condvar::new(),
        });
        self.taps.lock().unwrap_or_else(PoisonError::into_inner).push(Arc::downgrade(&shared));
        Tap { shared, delay: wanted, started: None, delivered: 0 }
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
    /// The delay wanted now. The queue catches up with it as the speaker reads.
    delay: Delay,
    /// When paced reading began.
    started: Option<Instant>,
    /// Samples handed out by paced reading.
    delivered: u64,
}

impl Tap {
    /// Takes whatever is queued, up to `out.len()` samples, without waiting. Returns how many.
    pub fn take(&mut self, out: &mut [f32]) -> usize {
        let mut queue = self.shared.queue.lock().unwrap_or_else(PoisonError::into_inner);
        queue.set_delay(u64::from(self.delay.get()));
        let count = queue.samples.len().min(out.len()) / CHANNELS * CHANNELS;
        for (slot, sample) in out.iter_mut().zip(queue.samples.drain(..count)) {
            *slot = sample;
        }
        count
    }

    /// How much of the queue is the speaker's configured delay, in milliseconds.
    pub fn delay_ms(&self) -> u64 {
        self.shared.queue.lock().unwrap_or_else(PoisonError::into_inner).delay_ms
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
    /// These speakers fill a buffer before they start, so the delay stays in the queue rather than
    /// being handed over at once, which would only fill that buffer sooner.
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
            queue.set_delay(u64::from(self.delay.get()));
            let available = queue.samples.len().saturating_sub(queue.delay).min(out.len()) / CHANNELS * CHANNELS;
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
                    // Anything still in the delay goes out first.
                    let length = queue.samples.len() + silence;
                    queue.samples.resize(length, 0.0);
                    for (slot, sample) in out.iter_mut().zip(queue.samples.drain(..silence)) {
                        *slot = sample;
                    }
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
        TapCloser(Arc::downgrade(&self.shared))
    }
}

/// Closes a tap from another thread. Holding one doesn't keep the tap in use.
#[derive(Clone)]
pub struct TapCloser(Weak<Shared>);

impl TapCloser {
    pub fn close(&self) {
        if let Some(shared) = self.0.upgrade() {
            shared.queue.lock().unwrap_or_else(PoisonError::into_inner).closed = true;
            shared.ready.notify_all();
        }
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
    fn a_pause_in_the_source_leaves_the_delay_as_it_was() {
        let hub = Hub::new();
        let mut tap = hub.tap(200);
        let mut out = vec![1.0; samples_for_ms(300)];
        // The speaker plays through its delay while nothing arrives.
        tap.take(&mut out);
        assert_eq!(tap.queued_ms(), 0);
        std::thread::sleep(PAUSE * 2);
        hub.push(&vec![0.5; samples_for_ms(10)]);
        assert_eq!(tap.queued_ms(), 210);
        let got = tap.take(&mut out);
        let silent = out[..got].iter().take_while(|s| **s == 0.0).count();
        assert_eq!(silent, samples_for_ms(200));
    }

    #[test]
    fn paced_reading_keeps_the_delay_back() {
        let hub = Hub::new();
        let mut tap = hub.tap(1000);
        let mut out = vec![1.0; samples_for_ms(100)];
        hub.push(&vec![0.5; samples_for_ms(50)]);
        // Only as much as the source has sent, not the second of silence as well.
        assert_eq!(tap.read_paced(&mut out), Some(samples_for_ms(50)));
        assert_eq!(tap.queued_ms(), 1000);
        // With the source quiet, time passes at the usual rate and the delay stays.
        let started = Instant::now();
        let mut got = 0;
        while got < samples_for_ms(100) {
            got += tap.read_paced(&mut out).unwrap();
        }
        assert!(started.elapsed() >= Duration::from_millis(100), "{:?}", started.elapsed());
        assert_eq!(tap.queued_ms(), 1000);
    }

    #[test]
    fn a_delay_can_change_while_playing() {
        let hub = Hub::new();
        let delay = Delay::new(100);
        let mut tap = hub.tap_with(delay.clone());
        let mut out = vec![1.0; samples_for_ms(100)];
        hub.push(&vec![0.5; samples_for_ms(300)]);
        assert_eq!(tap.take(&mut out), samples_for_ms(100));
        assert!(out.iter().all(|s| *s == 0.0));
        // Longer: the extra is silence, then it carries on where it was.
        delay.set(200);
        tap.take(&mut out);
        assert!(out.iter().all(|s| *s == 0.0));
        assert_eq!((tap.delay_ms(), tap.queued_ms()), (200, 300));
        tap.take(&mut out);
        assert!(out.iter().all(|s| *s == 0.5));
        // Shorter: what would have played is skipped.
        delay.set(50);
        tap.take(&mut out[..samples_for_ms(10)]);
        assert_eq!((tap.delay_ms(), tap.queued_ms()), (50, 40));
        // More than is queued, such as while the source is paused.
        delay.set(0);
        assert_eq!(tap.take(&mut out), 0);
    }

    #[test]
    fn paced_reading_follows_a_changed_delay() {
        let hub = Hub::new();
        let delay = Delay::new(0);
        let mut tap = hub.tap_with(delay.clone());
        let mut out = vec![1.0; samples_for_ms(100)];
        hub.push(&vec![0.5; samples_for_ms(50)]);
        delay.set(1000);
        // As much as before is handed over, so the speaker's own buffer stays as full.
        assert_eq!(tap.read_paced(&mut out), Some(samples_for_ms(50)));
        assert!(out[..samples_for_ms(50)].iter().all(|s| *s == 0.0));
        assert_eq!(tap.queued_ms(), 1000);
    }

    #[test]
    fn a_dropped_tap_is_forgotten() {
        let hub = Hub::new();
        let tap = hub.tap(0);
        // Whoever may close a tap keeps this long after the speaker has gone.
        let closer = tap.closer();
        assert_eq!(hub.taps(), 1);
        drop(tap);
        hub.push(&[0.0, 0.0]);
        assert_eq!(hub.taps(), 0);
        closer.close();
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
