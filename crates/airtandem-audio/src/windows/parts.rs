//! The rest of an app's sound.
//!
//! Capturing a process also takes in the processes it started, but not the ones those started in
//! turn. An app showing a web page has its sound that far down: the app starts the browser, which
//! starts a process for the sound. Each of those is captured by itself and added to the app's own.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use super::{
    Com,
    capture::{self, Source},
    describe,
    processes::{left_out, parents, started},
    sessions,
    silence::Quiet,
};
use crate::hub::{Hub, Tap};

/// How often to look for new processes playing sound.
const LOOK: Duration = Duration::from_millis(200);
/// How far a part is held back, so it's there in time to be added even when the computer is busy.
const CUSHION_MS: u32 = 60;
/// The most a part may fall behind before it catches up.
const LATEST_MS: u64 = 200;

/// One process being captured by itself.
struct Part {
    tap: Tap,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Part {
    fn start(pid: u32, quiet: Option<Arc<Quiet>>) -> Result<Self, String> {
        let hub = Hub::new();
        let tap = hub.tap(CUSHION_MS);
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let (started, result) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("capture part".into())
            .spawn(move || {
                // Whether the source is silent is judged by its whole sound, not by each part.
                let heard = Mutex::new(Instant::now());
                capture::run(&Source::App { pid }, &hub, quiet.as_deref(), None, &stopping, &heard, &started);
            })
            .map_err(|e| e.to_string())?;
        // Dropping this also ends the thread.
        let part = Self { tap, stop, thread: Some(thread) };
        result.recv().unwrap_or_else(|_| Err("the capture stopped unexpectedly".into())).map(|()| part)
    }

    fn is_running(&self) -> bool {
        self.thread.as_ref().is_some_and(|thread| !thread.is_finished())
    }
}

impl Drop for Part {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

type Playing = Mutex<HashMap<u32, Part>>;

/// The parts of an app that have to be captured by themselves, kept up to date until dropped.
pub(super) struct Parts {
    playing: Arc<Playing>,
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Parts {
    pub(super) fn watch(root: u32, quiet: Option<Arc<Quiet>>) -> Option<Self> {
        let playing = Arc::new(Playing::default());
        let watched = Arc::clone(&playing);
        let (stop, stopped) = mpsc::channel::<()>();
        let thread = thread::Builder::new()
            .name("capture parts".into())
            .spawn(move || {
                let _com = Com::init();
                let mut seen = Vec::new();
                loop {
                    look(root, quiet.as_ref(), &watched, &mut seen);
                    if stopped.recv_timeout(LOOK) != Err(RecvTimeoutError::Timeout) {
                        break;
                    }
                }
            })
            .inspect_err(|error| tracing::warn!(%error, "only the app's own sound can be captured"))
            .ok()?;
        Some(Self { playing, stop: Some(stop), thread: Some(thread) })
    }

    /// Adds the parts' sound to the app's own.
    pub(super) fn add_to(&self, samples: &mut [f32]) {
        let mut playing = self.playing.lock().unwrap_or_else(PoisonError::into_inner);
        let mut heard = Vec::new();
        for part in playing.values_mut() {
            if part.tap.queued_ms() > LATEST_MS {
                part.tap.trim_to(u64::from(CUSHION_MS));
            }
            heard.resize(samples.len(), 0.0);
            let count = part.tap.take(&mut heard);
            for (sample, more) in samples.iter_mut().zip(&heard[..count]) {
                *sample += more;
            }
        }
    }
}

impl Drop for Parts {
    fn drop(&mut self) {
        self.stop = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Starts capturing the parts that have begun playing, and stops with those that have gone. `seen`
/// is what was playing last time, as working out what belongs to the app takes longer.
fn look(root: u32, quiet: Option<&Arc<Quiet>>, playing: &Playing, seen: &mut Vec<u32>) {
    let now = match sessions::processes() {
        Ok(now) => now,
        Err(error) => {
            tracing::debug!(error = %describe(&error), "couldn't look for more of the source's sound");
            return;
        }
    };
    let lock = || playing.lock().unwrap_or_else(PoisonError::into_inner);
    if now == *seen && lock().values().all(Part::is_running) {
        return;
    }
    let wanted = left_out(&now, root, &parents(), started);
    // Ended without holding the lock, as that waits for their threads.
    let gone: Vec<Part> = {
        let mut playing = lock();
        let ended: Vec<u32> = playing
            .iter()
            .filter(|(pid, part)| !wanted.contains(pid) || !part.is_running())
            .map(|(pid, _)| *pid)
            .collect();
        ended.iter().filter_map(|pid| playing.remove(pid)).collect()
    };
    drop(gone);
    let mut complete = true;
    for pid in wanted {
        if lock().contains_key(&pid) {
            continue;
        }
        match Part::start(pid, quiet.cloned()) {
            Ok(part) => {
                tracing::debug!(pid, "capturing more of the source's sound");
                lock().insert(pid, part);
            }
            Err(error) => {
                complete = false;
                tracing::debug!(%error, pid, "couldn't capture some of the source's sound");
            }
        }
    }
    // Tried again next time if any failed.
    *seen = if complete { now } else { Vec::new() };
}
