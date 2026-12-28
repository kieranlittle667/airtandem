//! Keeping the captured app quiet on this computer while it plays on the speakers.
//!
//! Windows applies an app's volume before the capture, so muting it would silence the speakers
//! too. Instead its volume is turned down until nobody can hear it, and the capture is turned up
//! by as much. The audio is floating point all the way, so nothing is lost on the way.
//!
//! Windows remembers an app's volume, so one left turned down, such as after a crash, would stay
//! silent. No one sets a volume this low by hand, so any found that low is put back.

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

use windows::Win32::{
    Foundation::{CloseHandle, FILETIME, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0},
    Media::Audio::{AudioSessionStateExpired, IAudioSessionControl2, ISimpleAudioVolume},
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
        },
        Threading::{
            CreateMutexW, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, ReleaseMutex,
            WaitForSingleObject,
        },
    },
};
use windows_core::{Interface, w};

use super::{Com, describe, devices, sessions};

/// What the app's own volume is multiplied by: 100 decibels down, below what 16-bit sound can hold.
const QUIET: f32 = 1e-5;
/// A sample louder than this can't have been turned down. The quietest 16-bit sample that hasn't
/// been, 1/32768, is louder too, so ordinary sound isn't mistaken for turned down sound.
const LOUDEST: f32 = 2.0 * QUIET;
/// How often the app is checked for new sounds or a changed volume while it's silenced.
const WATCH: Duration = Duration::from_millis(100);
/// How often volumes left turned down are looked for. Windows only shows an app's volume while the
/// app is open, so one left silent by a crash may not turn up until later.
const TIDY: Duration = Duration::from_secs(5);

/// Whether a program is a screen reader or its speech, which must never be silenced: whoever is
/// using it couldn't hear how to undo it.
pub fn is_screen_reader(name: &str) -> bool {
    let name = name.to_lowercase();
    // JAWS and Fusion, ZoomText, NVDA, Narrator, SuperNova, System Access.
    ["jfw", "fusion", "zt", "zoomtext", "narrator", "snova", "supernova", "serotek"].contains(&name.as_str())
        // Dolphin makes SuperNova, but these are the games console emulator.
        || !["dolphin", "dolphinqt", "dolphinqt2", "dolphinwx"].contains(&name.as_str()) && ["nvda", "fssynth", "dolphin"].iter().any(|start| name.starts_with(start))
}

/// A session's volume, to read on the capture's thread.
struct Volume(ISimpleAudioVolume);

// SAFETY: every thread that uses COM here is in the multithreaded apartment, where Windows' audio
// objects can be called from any thread.
unsafe impl Send for Volume {}

/// Whether the app's sound is turned down, for the capture that turns it back up.
#[derive(Default)]
pub(super) struct Quiet {
    down: AtomicBool,
    /// What each of the app's sessions was turned down to, by its name.
    volumes: Mutex<HashMap<String, (Volume, f32)>>,
}

impl Quiet {
    /// Whether every session's volume is still what it was turned down to. Asked after some sound
    /// is captured, this catches a volume changed before it, however faint the sound is.
    fn is_untouched(&self) -> bool {
        self.volumes.lock().unwrap_or_else(PoisonError::into_inner).values().all(|(volume, expected)| {
            // SAFETY: a COM call on a session this holds.
            unsafe { volume.0.GetMasterVolume() }.is_ok_and(|current| same(current, *expected))
        })
    }

    fn expect(&self, key: &str, volume: &ISimpleAudioVolume, expected: f32) {
        let mut volumes = self.volumes.lock().unwrap_or_else(PoisonError::into_inner);
        volumes.insert(key.to_owned(), (Volume(volume.clone()), expected));
    }

    fn forget(&self, key: &str) {
        self.volumes.lock().unwrap_or_else(PoisonError::into_inner).remove(key);
    }

    /// Turns captured sound back up, but only while the app is known to be turned down.
    pub(super) fn turn_up(&self, samples: &mut [f32]) {
        turn_up(samples, &self.down, || self.is_untouched());
    }
}

/// Sound that isn't turned down goes through as it is, since turning that up would be painfully
/// loud.
fn turn_up(samples: &mut [f32], down: &AtomicBool, is_untouched: impl FnOnce() -> bool) {
    if !down.load(Ordering::Acquire) {
        return;
    }
    let untouched = is_untouched();
    // Asked again, as the volume may have been changed and turned down again just before it was
    // read. This is cleared before that, so one or the other shows it.
    if !down.load(Ordering::Acquire) {
        return;
    }
    if !untouched || samples.iter().any(|s| s.abs() > LOUDEST) {
        down.store(false, Ordering::Release);
        tracing::debug!("the source isn't turned down, so it isn't turned up");
        return;
    }
    for sample in samples {
        *sample /= QUIET;
    }
}

/// The volume someone chose, given the one Windows reports, which may be one left turned down.
fn chosen_volume(current: f32) -> f32 {
    if is_left_quiet(current) { (current / QUIET).min(1.0) } else { current }
}

fn is_left_quiet(volume: f32) -> bool {
    volume > 0.0 && volume <= QUIET * 1.01
}

fn same(a: f32, b: f32) -> bool {
    (a - b).abs() <= b * 0.01
}

/// Whether `pid` is `root` or was started by it, however indirectly. `started` gives when a
/// process began: a parent that began after its child is a different process with a reused number.
fn descends(mut pid: u32, root: u32, parents: &HashMap<u32, u32>, started: impl Fn(u32) -> Option<u64>) -> bool {
    for _ in 0..32 {
        if pid == root {
            return true;
        }
        let Some(parent) = parents.get(&pid).copied().filter(|p| *p != 0) else { return false };
        match (started(parent), started(pid)) {
            (Some(before), Some(after)) if before <= after => pid = parent,
            _ => return false,
        }
    }
    false
}

/// Every process's parent.
fn parents() -> HashMap<u32, u32> {
    let mut found = HashMap::new();
    // SAFETY: the entry's size is set as the API asks, and the snapshot is closed.
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return found };
        let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more {
            found.insert(entry.th32ProcessID, entry.th32ParentProcessID);
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
    }
    found
}

fn started(pid: u32) -> Option<u64> {
    let (mut created, mut other) = (FILETIME::default(), [FILETIME::default(); 3]);
    let [exited, kernel, user] = &mut other;
    // SAFETY: the handle is checked and closed; the times outlive the call.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let read = GetProcessTimes(process, &mut created, exited, kernel, user);
        let _ = CloseHandle(process);
        read.ok()?;
    }
    Some((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

/// One of the app's sound sessions, turned down.
struct Held {
    control: IAudioSessionControl2,
    volume: ISimpleAudioVolume,
    /// The volume to go back to.
    chosen: f32,
}

impl Held {
    /// Turns the session down if it isn't already. A volume changed since, such as in Windows'
    /// volume mixer, becomes the one to go back to. Returns whether it had to be turned down.
    fn turn_down(&mut self, key: &str, quiet: &Quiet) -> windows_core::Result<bool> {
        // SAFETY: COM calls on a session this holds.
        unsafe {
            let current = self.volume.GetMasterVolume()?;
            if same(current, self.chosen * QUIET) {
                return Ok(false);
            }
            // First, so sound from before isn't taken for sound that's turned down.
            quiet.down.store(false, Ordering::Release);
            self.chosen = chosen_volume(current);
            self.volume.SetMasterVolume(self.chosen * QUIET, std::ptr::null())?;
            quiet.expect(key, &self.volume, self.chosen * QUIET);
        }
        Ok(true)
    }

    /// Puts the volume back, unless someone has changed it since. This works even after the app
    /// has closed, and is what it starts with next time.
    fn put_back(&self) {
        // SAFETY: COM calls on a session this holds.
        let result = unsafe {
            self.volume.GetMasterVolume().and_then(|current| {
                if is_left_quiet(current) { self.volume.SetMasterVolume(self.chosen, std::ptr::null()) } else { Ok(()) }
            })
        };
        if let Err(error) = result {
            tracing::warn!(error = %describe(&error), "couldn't put an app's volume back");
        }
    }

    fn has_ended(&self) -> bool {
        // SAFETY: a COM call on a session this holds.
        !unsafe { self.control.GetState() }.is_ok_and(|state| state != AudioSessionStateExpired)
    }
}

/// The app being silenced.
struct Target {
    pid: u32,
    quiet: Arc<Quiet>,
    /// By the session's own name.
    held: HashMap<String, Held>,
    /// Whether each process seen belongs to the app.
    belongs: HashMap<u32, bool>,
}

fn session_key(control: &IAudioSessionControl2) -> windows_core::Result<String> {
    // SAFETY: a COM call on a live session, which gives a string that's ours to free.
    Ok(devices::take_string(unsafe { control.GetSessionInstanceIdentifier()? }))
}

impl Target {
    fn belongs(&mut self, pid: u32) -> bool {
        let root = self.pid;
        *self.belongs.entry(pid).or_insert_with(|| {
            descends(pid, root, &parents(), started)
                && sessions::process_name(pid).is_some_and(|name| !is_screen_reader(&name))
        })
    }

    /// Turns down everything the app plays now. Returns whether anything had to be.
    fn turn_down(&mut self) -> windows_core::Result<bool> {
        let mut changed = false;
        self.held.retain(|key, held| {
            let ended = held.has_ended();
            if ended {
                self.quiet.forget(key);
                held.put_back();
            }
            !ended
        });
        for control in sessions::controls(&devices::enumerator()?)? {
            // SAFETY: COM calls on a live session.
            let (pid, state) = unsafe { (control.GetProcessId().unwrap_or(0), control.GetState()?) };
            if pid == 0 || state == AudioSessionStateExpired || !self.belongs(pid) {
                continue;
            }
            let key = session_key(&control)?;
            if !self.held.contains_key(&key) {
                let volume: ISimpleAudioVolume = control.cast()?;
                // SAFETY: a COM call on a live session.
                let chosen = chosen_volume(unsafe { volume.GetMasterVolume()? });
                self.quiet.expect(&key, &volume, chosen * QUIET);
                self.held.insert(key.clone(), Held { control, volume, chosen });
            }
            if let Some(held) = self.held.get_mut(&key) {
                changed |= held.turn_down(&key, &self.quiet)?;
            }
        }
        Ok(changed)
    }

    fn watch(&mut self) {
        let done = self.turn_down();
        if let Err(error) = &done {
            tracing::debug!(error = %describe(error), "couldn't silence the source");
        }
        // After a change, sound from before it may still be on its way, so the next look decides.
        self.quiet.down.store(done.is_ok_and(|changed| !changed) && !self.held.is_empty(), Ordering::Release);
    }
}

impl Drop for Target {
    fn drop(&mut self) {
        self.quiet.down.store(false, Ordering::Release);
        for (key, held) in &self.held {
            self.quiet.forget(key);
            held.put_back();
        }
    }
}

/// Puts back every volume left turned down, other than those of `target`.
fn tidy(target: Option<&Target>) -> windows_core::Result<()> {
    for control in sessions::controls(&devices::enumerator()?)? {
        let Ok(volume) = control.cast::<ISimpleAudioVolume>() else { continue };
        // SAFETY: COM calls on a live session.
        let Ok(current) = (unsafe { volume.GetMasterVolume() }) else { continue };
        if !is_left_quiet(current)
            || target.is_some_and(|t| session_key(&control).is_ok_and(|k| t.held.contains_key(&k)))
        {
            continue;
        }
        tracing::info!("putting back the volume of an app that was left silenced");
        // SAFETY: as above.
        unsafe { volume.SetMasterVolume(chosen_volume(current), std::ptr::null())? };
    }
    Ok(())
}

/// Lets only one copy of AirTandem change volumes at a time, or each would undo the other's.
struct Turn {
    mutex: HANDLE,
    ours: bool,
}

impl Turn {
    fn new() -> windows_core::Result<Self> {
        // SAFETY: the name is a constant, and the handle is closed in Drop.
        unsafe { CreateMutexW(None, false, w!("Local\\AirTandemSilence")).map(|mutex| Self { mutex, ours: false }) }
    }

    fn take(&mut self) -> bool {
        // SAFETY: asks for our own mutex without waiting, on the thread that releases it.
        self.ours =
            self.ours || matches!(unsafe { WaitForSingleObject(self.mutex, 0) }, WAIT_OBJECT_0 | WAIT_ABANDONED);
        self.ours
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        // SAFETY: the mutex is open, and only released if this thread has it.
        unsafe {
            if self.ours {
                let _ = ReleaseMutex(self.mutex);
            }
            let _ = CloseHandle(self.mutex);
        }
    }
}

enum Request {
    Silence {
        pid: u32,
        quiet: Arc<Quiet>,
    },
    /// Names the app by its flag, as another may have been silenced since.
    Release {
        quiet: Arc<Quiet>,
    },
    Tidy,
    Stop,
}

fn run(requests: &mpsc::Receiver<Request>) {
    let _com = Com::init();
    let mut turn = match Turn::new() {
        Ok(turn) => turn,
        Err(error) => {
            tracing::warn!(error = %describe(&error), "apps can't be silenced");
            return;
        }
    };
    // Released before `turn`, as it's declared later.
    let mut target: Option<Target> = None;
    let mut tidied = Instant::now();
    let mut next = Ok(Request::Tidy);
    loop {
        let mut tidy_now = false;
        match next {
            Ok(Request::Silence { pid, quiet }) => {
                // The last app's volume is put back before this one's is read.
                drop(target.take());
                target = Some(Target { pid, quiet, held: HashMap::new(), belongs: HashMap::new() });
            }
            Ok(Request::Release { quiet }) => {
                target = target.filter(|target| !Arc::ptr_eq(&target.quiet, &quiet));
            }
            Ok(Request::Tidy) => tidy_now = true,
            Err(RecvTimeoutError::Timeout) => tidy_now = tidied.elapsed() >= TIDY,
            Ok(Request::Stop) | Err(RecvTimeoutError::Disconnected) => break,
        }
        if turn.take() {
            // First, so that what the target has just started isn't taken for something left over.
            if let Some(target) = &mut target {
                target.watch();
            }
            if tidy_now {
                tidied = Instant::now();
                if let Err(error) = tidy(target.as_ref()) {
                    tracing::debug!(error = %describe(&error), "couldn't look for silenced apps");
                }
            }
        }
        next = requests.recv_timeout(if target.is_some() { WATCH } else { TIDY });
    }
}

/// Silences apps on this computer. Everything is put back when it's dropped.
pub struct Silencer {
    requests: mpsc::Sender<Request>,
    thread: Option<JoinHandle<()>>,
}

impl Silencer {
    /// Starts by putting back any volume left turned down last time.
    pub fn start() -> Result<Self, String> {
        let (requests, received) = mpsc::channel();
        let thread =
            thread::Builder::new().name("silence".into()).spawn(move || run(&received)).map_err(|e| e.to_string())?;
        Ok(Self { requests, thread: Some(thread) })
    }

    /// Silences an app, and anything it starts, until what this returns is dropped. One at a
    /// time: silencing another lets the last one be heard.
    pub fn silence(&self, pid: u32) -> Silenced {
        let quiet = Arc::new(Quiet::default());
        let _ = self.requests.send(Request::Silence { pid, quiet: Arc::clone(&quiet) });
        Silenced { quiet, requests: self.requests.clone() }
    }

    /// Looks now for volumes left turned down, rather than in a few seconds.
    pub fn tidy(&self) {
        let _ = self.requests.send(Request::Tidy);
    }
}

impl Drop for Silencer {
    fn drop(&mut self) {
        // Asked to stop, as an app still being silenced can send requests too.
        let _ = self.requests.send(Request::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// An app kept silent on this computer until this is dropped. Give it to the app's capture, which
/// turns the sound back up.
pub struct Silenced {
    quiet: Arc<Quiet>,
    requests: mpsc::Sender<Request>,
}

impl Silenced {
    pub(super) fn quiet(&self) -> Arc<Quiet> {
        Arc::clone(&self.quiet)
    }
}

impl Drop for Silenced {
    fn drop(&mut self) {
        let _ = self.requests.send(Request::Release { quiet: Arc::clone(&self.quiet) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_sound_that_was_turned_down_is_turned_up() {
        let quiet = AtomicBool::new(true);
        let turn_up = |samples: &mut [f32], quiet: &AtomicBool| turn_up(samples, quiet, || true);
        let mut samples = [0.5 * QUIET, -QUIET, 0.0];
        turn_up(&mut samples, &quiet);
        assert!(same(samples[0], 0.5) && (samples[1] + 1.0).abs() < 0.001 && samples[2] == 0.0);
        // Someone turned the app back up. Even its faintest 16-bit sample is left alone.
        let mut samples = [0.0, 1.0 / 32768.0];
        turn_up(&mut samples, &quiet);
        assert_eq!(samples, [0.0, 1.0 / 32768.0]);
        // And so is everything after, until it's turned down again.
        let mut samples = [QUIET];
        turn_up(&mut samples, &quiet);
        assert_eq!(samples, [QUIET]);
    }

    #[test]
    fn faint_sound_isnt_turned_up_once_the_volume_has_changed() {
        // Too faint to tell from sound that's turned down.
        let faint = [0.3 * QUIET];
        let quiet = AtomicBool::new(true);
        let mut samples = faint;
        turn_up(&mut samples, &quiet, || false);
        assert_eq!(samples, faint);
        assert!(!quiet.load(Ordering::Acquire));
        // Changed and turned down again just before the volume was read.
        let quiet = AtomicBool::new(true);
        turn_up(&mut samples, &quiet, || {
            quiet.store(false, Ordering::Release);
            true
        });
        assert_eq!(samples, faint);
    }

    #[test]
    fn a_volume_left_turned_down_gives_back_the_one_chosen() {
        for volume in [1.0, 0.5, 0.01] {
            assert!(same(chosen_volume(volume * QUIET), volume));
            assert_eq!(chosen_volume(volume), volume);
        }
        assert_eq!(chosen_volume(0.0), 0.0);
    }

    #[test]
    fn stopping_while_an_app_is_silenced_ends() {
        let silencer = Silencer::start().unwrap();
        // This process plays nothing, so no volume is changed.
        let silenced = silencer.silence(std::process::id());
        let (done, wait) = mpsc::channel();
        thread::spawn(move || {
            drop(silencer);
            let _ = done.send(());
        });
        assert!(wait.recv_timeout(Duration::from_secs(10)).is_ok());
        drop(silenced);
    }

    #[test]
    fn screen_readers_are_known() {
        for name in ["jfw", "fsSynth32", "nvda", "nvda_synthDriverHost", "Narrator", "DolphinSupernova"] {
            assert!(is_screen_reader(name), "{name}");
        }
        for name in ["Spotify", "chrome", "AppleMusic", "foobar2000", "Dolphin", "DolphinQt2"] {
            assert!(!is_screen_reader(name), "{name}");
        }
    }

    #[test]
    fn only_processes_the_app_started_belong_to_it() {
        // 1 started 2, which started 3. 5 says 1 started it, but began before 1 did.
        let parents = HashMap::from([(1, 0), (2, 1), (3, 2), (4, 0), (5, 1)]);
        let started = |pid: u32| Some(if pid == 5 { 0 } else { u64::from(pid) });
        for (pid, ours) in [(1, true), (2, true), (3, true), (4, false), (5, false), (6, false)] {
            assert_eq!(descends(pid, 1, &parents, started), ours, "{pid}");
        }
    }
}
