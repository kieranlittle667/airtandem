//! The main window: a source, the speakers, and the selected speaker's volume and delay.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
    sync::{Arc, Mutex, PoisonError, mpsc},
    thread,
    time::{Duration, Instant},
};

use airtandem_airplay::{
    Credentials, Pairing,
    remote::{Remote, RemoteCommand},
};
use airtandem_audio::{
    Adjustments, Hub,
    effects::{BANDS, MAX_GAIN_DB},
    windows::{self as audio, Capture, Direction, MediaCommand, NowPlaying, Silencer, Source},
};
use wx_utils::{menu_label, post_to_ui, window_geometry};
use wxdragon::prelude::*;

use crate::{
    help,
    hotkeys::{self, Hotkey, Hotkeys},
    receiving::{Event as ReceivingEvent, Receiving},
    settings::Settings,
    speakers::{self, ConnectError, Kind, Link, Speaker, State as Power},
    update,
};

const ID_TOGGLE: i32 = 10_001;
const ID_ALL_OFF: i32 = 10_002;
const ID_VOLUME_UP: i32 = 10_003;
const ID_VOLUME_DOWN: i32 = 10_004;
const ID_SEARCH: i32 = 10_005;
const ID_GUIDE: i32 = 10_006;
const ID_FOLDER: i32 = 10_007;
const ID_SOURCE: i32 = 10_008;
const ID_HIDE: i32 = 10_009;
const ID_HOTKEYS: i32 = 10_010;
const ID_SHOW: i32 = 10_011;
const ID_RECONNECT: i32 = 10_012;
const ID_SOUND: i32 = 10_013;
const ID_RECEIVE: i32 = 10_014;
const ID_UPDATE: i32 = 10_015;
const ID_UPDATE_AT_START: i32 = 10_016;
const ID_SILENCE: i32 = 10_017;
const ID_PAUSE: i32 = 10_018;

const TICK_MS: i32 = 250;
/// Where the volume slider starts for an AirPlay speaker whose volume isn't known yet.
const UNKNOWN_AIRPLAY_VOLUME: u8 = 20;
/// Ticks between checks that network speakers are still playing our stream.
const CHECK_TICKS: u32 = 20;
const SEARCH_SECONDS: u64 = 4;
/// Ticks between looks at what the source is playing.
const TRACK_TICKS: u32 = 8;

/// How long the app has to pause before AirTandem closes anyway.
const PAUSE_WAIT: Duration = Duration::from_secs(1);

/// Pauses an app, and waits a moment for the sound it had already sent to play out.
fn pause_app(name: &str) {
    if audio::pause(name) {
        thread::sleep(Duration::from_millis(250));
    } else {
        tracing::debug!(name, "the source couldn't be paused");
    }
}

/// Something kept going until the source app has paused: the capture, so the app stays silent on this
/// computer until then.
struct Pausing<T> {
    held: Arc<Mutex<Option<T>>>,
    done: mpsc::Receiver<()>,
}

impl<T: Send + 'static> Pausing<T> {
    /// Runs `pause` on a thread, then ends `held`. If there's no thread, `held` ends here.
    fn start(held: T, pause: impl FnOnce() + Send + 'static) -> Option<Self> {
        let held = Arc::new(Mutex::new(Some(held)));
        let (finished, done) = mpsc::channel();
        let ending = Arc::clone(&held);
        let started = thread::Builder::new().name("pause".into()).spawn(move || {
            pause();
            end(&ending);
            let _ = finished.send(());
        });
        started.is_ok().then_some(Self { held, done })
    }

    /// Ends what's held now, without waiting for the app to pause. It has ended once this returns.
    fn end(self) {
        end(&self.held);
    }

    /// Gives the app up to `limit` to pause, then ends what's held either way.
    fn wait(self, limit: Duration) {
        let _ = self.done.recv_timeout(limit);
        self.end();
    }
}

/// Drops what's held while it's locked, so anyone else ending it waits until it has gone.
fn end<T>(held: &Mutex<Option<T>>) {
    let mut held = held.lock().unwrap_or_else(PoisonError::into_inner);
    drop(held.take());
}

/// Where to look for what's playing.
#[derive(Clone)]
enum TrackSource {
    App { name: String, pid: u32 },
    System,
    Unknown,
}

impl TrackSource {
    /// Blocks, so it's read on a worker thread.
    fn read(&self, with_artwork: bool) -> NowPlaying {
        match self {
            Self::App { name, pid } => audio::now_playing(name, *pid, with_artwork),
            Self::System => audio::system_now_playing(with_artwork).unwrap_or_default(),
            Self::Unknown => NowPlaying::default(),
        }
    }
}

/// One entry in the source list.
struct SourceEntry {
    /// What is saved in the settings: `system`, `app:<name>` or `input:<device id>`.
    key: String,
    label: String,
    source: Source,
}

/// Only a fresh configuration defaults to all system audio.
fn source_index(entries: &[SourceEntry], saved: &str) -> Option<usize> {
    let key = if saved.is_empty() { "system" } else { saved };
    entries.iter().position(|entry| entry.key == key)
}

/// Restart on loss or return of the source, or when the same app has a new process.
fn source_refresh(previous: &[SourceEntry], entries: &[SourceEntry], saved: &str) -> (Option<usize>, bool) {
    let before = source_index(previous, saved).map(|i| &previous[i].source);
    let chosen = source_index(entries, saved);
    (chosen, before != chosen.map(|i| &entries[i].source))
}

pub struct State {
    pub settings: Settings,
    pub dir: PathBuf,
    hub: Arc<Hub>,
    capture: Option<Capture>,
    /// The last capture, while the app is being paused.
    pausing: Option<Pausing<Capture>>,
    /// Whether any speaker has played since they were last all off.
    played: bool,
    /// Keeps the app being sent silent on this computer, if that's turned on.
    silencer: Option<Silencer>,
    sources: Vec<SourceEntry>,
    speakers: Vec<Speaker>,
    /// How many times a network speaker has been turned on, to tell the attempts apart.
    attempts: u32,
    searching: bool,
    ticks: u32,
    /// What the source is playing, as last read.
    track: NowPlaying,
    /// Whether `track` has been read and shown since the source was chosen.
    track_shown: bool,
    reading_track: bool,
    /// Whether an Apple TV is being paired with.
    pairing: bool,
    /// Takes play, pause and volume requests from AirPlay speakers.
    remote: Option<Remote>,
    /// The `Active-Remote` numbers of AirPlay speakers that are on, so the remote control server
    /// only obeys speakers AirTandem is playing to.
    remotes: Arc<Mutex<HashSet<u32>>>,
    /// AirPlay speakers muted from their own buttons, with the volume to go back to.
    muted: HashMap<String, u8>,
    /// Stopped before the window goes, since a tick for a destroyed window crashes.
    timer: Option<Timer<Frame>>,
    /// Shows the window again once it's hidden. Removed before the window goes, or the app
    /// keeps running.
    tray: Option<TaskBarIcon>,
    hotkeys: Option<Hotkeys>,
    /// Speakers that were on when AirTandem last closed, still to be turned on once found.
    reconnect: HashSet<String>,
    /// Whether the user has been told speakers are waiting for the saved source.
    reconnect_held: bool,
    /// Plays what other computers send, while turned on.
    receiving: Option<Receiving>,
}

pub struct App {
    pub frame: Frame,
    source: Choice,
    list: ListBox,
    now_playing: TextCtrl,
    volume: Slider,
    delay: SpinCtrl,
    live: StaticText,
    pub state: RefCell<State>,
}

thread_local! {
    static APP: RefCell<Option<Rc<App>>> = const { RefCell::new(None) };
}

/// Runs `f` with the window, if there is one.
pub fn with_app(f: impl FnOnce(&Rc<App>)) {
    // Cloned out so that nothing stays borrowed while `f` runs.
    let app = APP.with_borrow(Clone::clone);
    if let Some(app) = app {
        f(&app);
    }
}

fn menu_bar() -> MenuBar {
    let file = Menu::builder().build();
    file.append(ID_HIDE, &menu_label("Hide in the notification area", "Ctrl+H"), "", ItemKind::Normal);
    file.append(ID_HOTKEYS, "Use global hotkeys", "", ItemKind::Check);
    file.append(ID_RECONNECT, "Turn speakers back on at start", "", ItemKind::Check);
    file.append(ID_RECEIVE, "Receive audio from other computers", "", ItemKind::Check);
    if update::available() {
        file.append(ID_UPDATE_AT_START, "Check for updates at start", "", ItemKind::Check);
    }
    file.append(ID_FOLDER, "Open settings folder", "", ItemKind::Normal);
    file.append(ID_EXIT, &menu_label("Exit", "Alt+F4"), "", ItemKind::Normal);
    let source = Menu::builder().build();
    source.append(ID_SOURCE, &menu_label("Choose source", "Ctrl+L"), "", ItemKind::Normal);
    source.append(ID_SOUND, &menu_label("Sound adjustments...", "Ctrl+E"), "", ItemKind::Normal);
    source.append(ID_SILENCE, "Silence the source on this computer", "", ItemKind::Check);
    source.append(ID_PAUSE, "Pause the source when the last speaker goes off", "", ItemKind::Check);
    let speakers = Menu::builder().build();
    speakers.append(ID_TOGGLE, &menu_label("Turn speaker on or off", "Ctrl+T"), "", ItemKind::Normal);
    speakers.append(ID_ALL_OFF, &menu_label("Turn all speakers off", "Ctrl+Shift+T"), "", ItemKind::Normal);
    speakers.append(ID_VOLUME_UP, &menu_label("Volume up", "Ctrl+Up"), "", ItemKind::Normal);
    speakers.append(ID_VOLUME_DOWN, &menu_label("Volume down", "Ctrl+Down"), "", ItemKind::Normal);
    speakers.append(ID_SEARCH, &menu_label("Search for speakers and sources", "F5"), "", ItemKind::Normal);
    let help = Menu::builder().build();
    help.append(ID_GUIDE, &menu_label("User guide", "F1"), "", ItemKind::Normal);
    help.append(ID_UPDATE, &menu_label("Check for updates", "Shift+F1"), "", ItemKind::Normal);
    help.append(ID_ABOUT, "About AirTandem", "", ItemKind::Normal);
    MenuBar::builder()
        .append(file, "&File")
        .append(source, "S&ource")
        .append(speakers, "&Speakers")
        .append(help, "&Help")
        .build()
}

impl App {
    pub fn open(settings: Settings, dir: PathBuf) -> Rc<Self> {
        let frame = Frame::builder().with_title("AirTandem").build();
        window_geometry::apply_defaults(&frame, Size::new(640, 420), Size::new(400, 300));
        frame.set_menu_bar(menu_bar());
        frame.create_status_bar(1, 0, -1, "status");
        let panel = Panel::builder(&frame).build();

        let source_label = StaticText::builder(&panel).with_label("Source").build();
        let source = Choice::builder(&panel).build();
        source.set_name("Source");
        let playing_label = StaticText::builder(&panel).with_label("Now playing").build();
        let now_playing = TextCtrl::builder(&panel).with_style(TextCtrlStyle::ReadOnly).build();
        now_playing.set_name("Now playing");
        let list_label = StaticText::builder(&panel).with_label("Speakers").build();
        let list = ListBox::builder(&panel).build();
        list.set_name("Speakers");
        let volume_label = StaticText::builder(&panel).with_label("Volume").build();
        let volume = Slider::builder(&panel)
            .with_value(100)
            .with_size(panel.from_dip(Size::new(180, -1)))
            .with_natural_keys(true)
            .build();
        volume.set_name("Volume");
        let delay_label = StaticText::builder(&panel).with_label("Delay in milliseconds").build();
        let delay = SpinCtrl::builder(&panel).with_range(0, 5000).build();
        delay.set_name("Delay in milliseconds");
        let live = StaticText::builder(&panel).with_label("").build();
        live_region::set_live_region(&live);

        let gap = panel.from_dip_int(6);
        let controls = BoxSizer::builder(Orientation::Horizontal).build();
        controls.add(&volume_label, 0, SizerFlag::AlignCenterVertical | SizerFlag::Right, gap);
        controls.add(&volume, 0, SizerFlag::Right, gap * 2);
        controls.add(&delay_label, 0, SizerFlag::AlignCenterVertical | SizerFlag::Right, gap);
        controls.add(&delay, 0, SizerFlag::Right, gap);
        controls.add(&live, 1, SizerFlag::Expand, 0);
        let all = BoxSizer::builder(Orientation::Vertical).build();
        all.add(&source_label, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Top, gap);
        all.add(&source, 0, SizerFlag::Expand | SizerFlag::All, gap);
        all.add(&playing_label, 0, SizerFlag::Left | SizerFlag::Right, gap);
        all.add(&now_playing, 0, SizerFlag::Expand | SizerFlag::All, gap);
        all.add(&list_label, 0, SizerFlag::Left | SizerFlag::Right, gap);
        all.add(&list, 1, SizerFlag::Expand | SizerFlag::All, gap);
        all.add_sizer(&controls, 0, SizerFlag::Expand | SizerFlag::All, gap);
        panel.set_sizer(all, true);

        let saved = settings.window;
        let maximized = settings.maximized;
        let hotkeys_on = !settings.hotkeys_off;
        let reconnect: HashSet<String> =
            if settings.reconnect_off { HashSet::new() } else { settings.reconnect.iter().cloned().collect() };
        let reconnect_on = !settings.reconnect_off;
        let hub = Hub::new();
        hub.set_adjustments(settings.adjustments());
        let app = Rc::new(Self {
            frame,
            source,
            list,
            now_playing,
            volume,
            delay,
            live,
            state: RefCell::new(State {
                settings,
                dir,
                hub,
                capture: None,
                pausing: None,
                played: false,
                silencer: None,
                sources: Vec::new(),
                speakers: Vec::new(),
                attempts: 0,
                searching: false,
                ticks: 0,
                track: NowPlaying::default(),
                track_shown: false,
                reading_track: false,
                pairing: false,
                remote: None,
                remotes: Arc::default(),
                muted: HashMap::new(),
                timer: None,
                tray: None,
                hotkeys: None,
                reconnect,
                reconnect_held: false,
                receiving: None,
            }),
        });
        APP.with_borrow_mut(|slot| *slot = Some(Rc::clone(&app)));
        app.bind();
        window_geometry::restore(
            &app.frame,
            window_geometry::WindowGeometry { rect: saved.map(|[x, y, w, h]| Rect::new(x, y, w, h)), maximized },
        );
        app.frame.show(true);
        app.start_silencer();
        app.refresh_sources();
        app.start_remote();
        app.start_tray();
        app.use_hotkeys(hotkeys_on, false);
        if let Some(bar) = app.frame.get_menu_bar() {
            bar.check_item(ID_RECONNECT, reconnect_on);
            bar.check_item(ID_SILENCE, app.state.borrow().settings.silence_source);
            bar.check_item(ID_PAUSE, app.state.borrow().settings.pause_source);
            if update::available() {
                bar.check_item(ID_UPDATE_AT_START, !app.state.borrow().settings.updates_off);
            }
        }
        let receiver_on = app.state.borrow().settings.receiver_on;
        if receiver_on {
            app.use_receiver(true, false);
        }
        app.list.set_focus();
        app
    }

    /// Starts what silences apps, which first puts back the volume of any left silent last time.
    fn start_silencer(&self) {
        match Silencer::start() {
            Ok(silencer) => self.state.borrow_mut().silencer = Some(silencer),
            Err(error) => tracing::warn!(%error, "couldn't start what silences the source"),
        }
    }

    /// Starts listening for AirPlay speakers' play, pause and volume buttons.
    fn start_remote(&self) {
        let remotes = Arc::clone(&self.state.borrow().remotes);
        let handler = Arc::new(move |command: RemoteCommand, remote: u32| {
            let known = remotes.lock().unwrap_or_else(PoisonError::into_inner).contains(&remote);
            if known {
                post_to_ui(move || with_app(|app| app.remote_command(command, remote)));
            }
            known
        });
        match Remote::start(handler) {
            Ok(remote) => self.state.borrow_mut().remote = Some(remote),
            Err(error) => tracing::warn!(%error, "couldn't start remote control for AirPlay speakers"),
        }
    }

    /// The notification area icon. Clicking it, or pressing Enter on it, shows the window, and its
    /// menu has the commands that make sense while the window is hidden.
    fn start_tray(&self) {
        let tray = TaskBarIcon::builder().with_tooltip("AirTandem").build();
        let shown = tray_icon().is_some_and(|icon| tray.set_icon(&icon, "AirTandem"));
        if !shown || !tray.is_icon_installed() {
            tracing::warn!("couldn't put AirTandem's icon in the notification area");
        }
        let mut menu = Menu::builder().build();
        menu.append(ID_SHOW, "Show AirTandem", "", ItemKind::Normal);
        menu.append(ID_ALL_OFF, "Turn all speakers off", "", ItemKind::Normal);
        menu.append_separator();
        menu.append(ID_EXIT, "Exit", "", ItemKind::Normal);
        tray.set_popup_menu(&mut menu);
        tray.on_menu(|event| {
            let id = event.get_id();
            with_app(|app| app.command(id));
        });
        tray.on_left_up(|_| with_app(|app| app.show_window()));
        tray.on_left_double_click(|_| with_app(|app| app.show_window()));
        self.state.borrow_mut().tray = Some(tray);
    }

    /// Turns the global hotkeys on or off. `report` says whether to say so.
    fn use_hotkeys(&self, on: bool, report: bool) {
        // Released first, so they can be registered again.
        let old = self.state.borrow_mut().hotkeys.take();
        drop(old);
        let mut taken = Vec::new();
        if on {
            let (keys, refused) = hotkeys::start(|hotkey| post_to_ui(move || with_app(|app| app.hotkey(hotkey))));
            self.state.borrow_mut().hotkeys = Some(keys);
            taken = refused;
        }
        self.state.borrow_mut().settings.hotkeys_off = !on;
        if let Some(bar) = self.frame.get_menu_bar() {
            bar.check_item(ID_HOTKEYS, on);
        }
        if !taken.is_empty() {
            let keys: Vec<&str> = taken.iter().map(|h| h.keys()).collect();
            tracing::warn!(?keys, "another app already uses some of the global hotkeys");
            self.say(&format!("Another app already uses {}, so AirTandem can't.", keys.join(", ")));
        } else if report {
            self.say(if on { "Global hotkeys on." } else { "Global hotkeys off." });
        }
    }

    fn hotkey(&self, hotkey: Hotkey) {
        match hotkey {
            Hotkey::ShowHide => {
                if self.is_foreground() {
                    self.hide_window();
                } else {
                    self.show_window();
                }
            }
            Hotkey::VolumeUp => self.nudge_all(5),
            Hotkey::VolumeDown => self.nudge_all(-5),
            Hotkey::PlayPause => self.control_source(MediaCommand::PlayPause),
            Hotkey::AllOff => self.all_off(),
        }
    }

    /// Whether the window is the one in front, with the keyboard focus.
    fn is_foreground(&self) -> bool {
        if !self.frame.is_shown() || self.frame.is_iconized() {
            return false;
        }
        #[cfg(windows)]
        {
            let front = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
            front.0 == self.frame.get_handle()
        }
        #[cfg(not(windows))]
        true
    }

    fn show_window(&self) {
        self.frame.show(true);
        if self.frame.is_iconized() {
            self.frame.iconize(false);
        }
        // With a dialog open, the window can't be used until it's answered.
        if self.dialog_open() {
            self.raise_dialog();
            return;
        }
        self.frame.raise();
        self.list.set_focus();
    }

    /// Whether a dialog is waiting for an answer, which stops the window being used or closed.
    fn dialog_open(&self) -> bool {
        #[cfg(windows)]
        {
            use windows::Win32::{Foundation::HWND, UI::Input::KeyboardAndMouse::IsWindowEnabled};
            // SAFETY: only asks about our own window.
            !unsafe { IsWindowEnabled(HWND(self.frame.get_handle())) }.as_bool()
        }
        #[cfg(not(windows))]
        false
    }

    /// Brings the open dialog to the front.
    fn raise_dialog(&self) {
        #[cfg(windows)]
        {
            use windows::Win32::{
                Foundation::HWND,
                UI::WindowsAndMessaging::{GetLastActivePopup, SetForegroundWindow},
            };
            // SAFETY: only our own window and its dialogs are used.
            let _ = unsafe { SetForegroundWindow(GetLastActivePopup(HWND(self.frame.get_handle()))) };
        }
    }

    fn hide_window(&self) {
        self.frame.show(false);
    }

    /// Steps the volume of every speaker that's on and whose volume is known. A speaker whose
    /// volume isn't known is left alone, since a guess could be far louder than now.
    fn nudge_all(&self, step: i16) {
        let targets: Vec<(usize, u8)> = {
            let state = self.state.borrow();
            state
                .speakers
                .iter()
                .enumerate()
                .filter(|(_, s)| s.is_on())
                .filter_map(|(i, s)| s.shown_volume(&state.settings.speaker(&s.id)).map(|v| (i, v)))
                .collect()
        };
        if targets.is_empty() {
            self.say("No speakers with a known volume are on.");
            return;
        }
        let mut last = 0;
        for (index, volume) in &targets {
            let new = (i16::from(*volume) + step).clamp(0, 100) as u8;
            self.set_speaker_volume(*index, new);
            last = new;
        }
        self.show_selected();
        if targets.len() == 1 {
            self.say(&format!("Volume {last}"));
        } else {
            self.say(&format!("Volume {} on {} speakers", if step > 0 { "up" } else { "down" }, targets.len()));
        }
    }

    /// Sends play, pause and so on to the source app, or as a media key for the whole system.
    fn control_source(&self, media: MediaCommand) {
        let app = match self.track_source() {
            TrackSource::App { name, .. } => Some(name),
            TrackSource::System => None,
            // An input has no app to control.
            TrackSource::Unknown => return,
        };
        let _ = thread::Builder::new().name("control".into()).spawn(move || {
            if !audio::control(app.as_deref(), media) {
                tracing::debug!(?media, "the source didn't take a command");
            }
        });
    }

    /// A button pressed on an AirPlay speaker.
    fn remote_command(&self, command: RemoteCommand, remote: u32) {
        let index = self.state.borrow().speakers.iter().position(
            |s| matches!(&s.state, Power::On(Link::AirPlay(session)) if session.active_remotes.contains(&remote)),
        );
        let Some(index) = index else { return };
        let media = match command {
            RemoteCommand::PlayPause => MediaCommand::PlayPause,
            RemoteCommand::Play => MediaCommand::Play,
            RemoteCommand::Pause => MediaCommand::Pause,
            RemoteCommand::Stop => MediaCommand::Stop,
            RemoteCommand::Next => MediaCommand::Next,
            RemoteCommand::Previous => MediaCommand::Previous,
            RemoteCommand::VolumeUp | RemoteCommand::VolumeDown | RemoteCommand::Volume(_) | RemoteCommand::Mute => {
                let (id, current, asks) = {
                    let state = self.state.borrow();
                    let speaker = &state.speakers[index];
                    let current = speaker.shown_volume(&state.settings.speaker(&speaker.id));
                    let asks = matches!(&speaker.kind, Kind::AirPlay { device, .. } if device.sonos);
                    (speaker.id.clone(), current, asks)
                };
                if let RemoteCommand::Volume(volume) = command
                    && !asks
                {
                    self.airplay_volume_reported(index, volume);
                    return;
                }
                let unmute = self.state.borrow().muted.get(&id).copied();
                let volume = match (command, current) {
                    // The speaker's mute button turns it off and on again.
                    (RemoteCommand::Mute, _) if unmute.is_some() => unmute.unwrap_or(0),
                    (RemoteCommand::Mute, Some(current)) if current > 0 => 0,
                    // Already here, such as when the speaker repeats what it was just sent.
                    (RemoteCommand::Volume(volume), Some(current)) if volume == current => return,
                    (RemoteCommand::Volume(volume), _) => volume,
                    (RemoteCommand::VolumeUp, Some(current)) => current.saturating_add(5).min(100),
                    (RemoteCommand::VolumeDown, Some(current)) => current.saturating_sub(5),
                    // Without a volume to step from, a guess could be far louder than now.
                    _ => {
                        tracing::debug!("ignoring a volume button, as this speaker's volume isn't known");
                        return;
                    }
                };
                self.set_speaker_volume(index, volume);
                if command == RemoteCommand::Mute && unmute.is_none() {
                    self.state.borrow_mut().muted.insert(id.clone(), current.unwrap_or(0));
                }
                if self.selected_id().as_deref() == Some(id.as_str()) {
                    self.volume.set_value(i32::from(volume));
                }
                return;
            }
        };
        self.control_source(media);
    }

    /// An AirPlay speaker's volume has changed. Sending it back could change it again, so it's only
    /// shown.
    fn airplay_volume_reported(&self, index: usize, volume: u8) {
        {
            let mut guard = self.state.borrow_mut();
            let state = &mut *guard;
            let speaker = &mut state.speakers[index];
            tracing::debug!(speaker = %speaker.name, volume, "a speaker reported its volume");
            speaker.airplay_volume_reported(volume, &state.settings.speaker(&speaker.id));
        }
        self.refresh_row(index);
        self.show_volume(index);
    }

    fn bind(&self) {
        self.frame.on_menu_selected(|event| {
            let id = event.get_id();
            with_app(|app| app.command(id));
        });
        self.frame.bind_internal(EventType::CLOSE_WINDOW, |event| {
            with_app(|app| {
                // The window can't go while a dialog is open, so nothing may be stopped yet either.
                // An update closes it regardless.
                if event.can_veto() && app.dialog_open() {
                    event.veto();
                    app.show_window();
                } else {
                    app.closing();
                }
            });
            event.skip(!event.is_vetoed());
        });
        self.source.on_selection_changed(|_| with_app(|app| app.source_chosen()));
        self.list.on_selection_changed(|_| with_app(|app| app.show_selected()));
        self.list.on_item_double_clicked(|_| with_app(|app| app.toggle_selected()));
        self.list.bind_internal(EventType::KEY_DOWN, |event| {
            let data = WindowEventData::new(event);
            let WindowEventData::Keyboard(key) = &data else {
                return;
            };
            let code = key.get_key_code().unwrap_or(0);
            let plain = !key.control_down() && !key.alt_down() && !key.shift_down();
            let toggle = plain && (code == WXK_SPACE || code == WXK_RETURN || code == WXK_NUMPAD_ENTER);
            if toggle {
                with_app(|app| app.toggle_selected());
            }
            data.skip(!toggle);
        });
        self.volume.on_slider(|_| {
            with_app(|app| {
                // The screen reader reads the slider, so nothing more is said.
                let value = u8::try_from(app.volume.value().clamp(0, 100)).unwrap_or(0);
                app.set_volume(value);
            });
        });
        self.delay.on_value_changed(|_| with_app(|app| app.delay_changed()));
    }

    /// Starts the timer that sends volumes and checks on speakers. Closing the window stops it.
    pub fn start_timer(&self) {
        let timer = Timer::new(&self.frame);
        timer.on_tick(|_| with_app(|app| app.tick()));
        timer.start(TICK_MS, false);
        self.state.borrow_mut().timer = Some(timer);
    }

    fn command(&self, id: i32) {
        self.keep_typed_delay();
        match id {
            ID_EXIT => {
                self.frame.close(false);
            }
            ID_ABOUT => help::about(self),
            ID_GUIDE => help::show_guide(self),
            ID_UPDATE => with_app(update::check_now),
            ID_UPDATE_AT_START => {
                let on = {
                    let mut state = self.state.borrow_mut();
                    state.settings.updates_off = !state.settings.updates_off;
                    !state.settings.updates_off
                };
                if let Some(bar) = self.frame.get_menu_bar() {
                    bar.check_item(ID_UPDATE_AT_START, on);
                }
                self.save_settings();
                self.say(if on {
                    "AirTandem will check for updates when it starts."
                } else {
                    "AirTandem won't check for updates when it starts."
                });
            }
            ID_FOLDER => help::open_folder(self),
            ID_HIDE => self.hide_window(),
            ID_SHOW => self.show_window(),
            ID_HOTKEYS => {
                let on = self.state.borrow().hotkeys.is_none();
                self.use_hotkeys(on, true);
                self.save_settings();
            }
            ID_RECONNECT => {
                let on = {
                    let mut state = self.state.borrow_mut();
                    state.settings.reconnect_off = !state.settings.reconnect_off;
                    if state.settings.reconnect_off {
                        state.reconnect.clear();
                    }
                    !state.settings.reconnect_off
                };
                if let Some(bar) = self.frame.get_menu_bar() {
                    bar.check_item(ID_RECONNECT, on);
                }
                self.save_settings();
                self.say(if on {
                    "Speakers that are on when AirTandem closes will be turned back on at the start."
                } else {
                    "Speakers will stay off at the start."
                });
            }
            ID_RECEIVE => {
                let on = self.state.borrow().receiving.is_none();
                self.use_receiver(on, true);
            }
            ID_SOURCE => self.source.set_focus(),
            ID_SOUND => self.sound_dialog(),
            ID_SILENCE => self.toggle_silence(),
            ID_PAUSE => self.toggle_pause(),
            ID_TOGGLE => self.toggle_selected(),
            ID_ALL_OFF => self.all_off(),
            ID_VOLUME_UP => self.nudge_volume(5),
            ID_VOLUME_DOWN => self.nudge_volume(-5),
            ID_SEARCH => {
                self.refresh_sources();
                self.search();
            }
            _ => {}
        }
    }

    /// Speaks a message and leaves it in the status bar.
    pub fn say(&self, message: &str) {
        self.frame.set_status_text(message, 0);
        live_region::announce(self.live, message);
    }

    /// An error the user must see.
    pub fn alert(&self, message: &str) {
        self.frame.set_status_text(message, 0);
        MessageDialog::builder(&self.frame, message, "AirTandem")
            .with_style(MessageDialogStyle::OK | MessageDialogStyle::IconError)
            .build()
            .show_modal();
    }

    /// Lets other computers find this one and play through it, or stops them.
    fn use_receiver(&self, on: bool, report: bool) {
        let old = self.state.borrow_mut().receiving.take();
        drop(old);
        let mut started = false;
        if on {
            let (udn, volume) = {
                let mut state = self.state.borrow_mut();
                if state.settings.receiver_id.is_empty() {
                    state.settings.receiver_id = new_udn();
                }
                (state.settings.receiver_id.clone(), state.settings.receiver_volume.unwrap_or(100))
            };
            let name = receiver_name();
            let told = |event| post_to_ui(move || with_app(|app| app.receiving_event(event)));
            match Receiving::start(&name, &udn, volume, told) {
                Ok(receiving) => {
                    self.state.borrow_mut().receiving = Some(receiving);
                    started = true;
                    if report {
                        self.say(&format!("Receiving on. Other computers can play to {name}."));
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "couldn't start the receiver");
                    self.alert(&format!("Couldn't let other computers play here: {error}"));
                }
            }
        } else if report {
            self.say("Receiving off.");
        }
        // A failure when AirTandem starts, perhaps before the network is ready, doesn't turn it off
        // for good.
        if report {
            self.state.borrow_mut().settings.receiver_on = started;
        }
        if let Some(bar) = self.frame.get_menu_bar() {
            bar.check_item(ID_RECEIVE, started);
        }
        self.save_settings();
    }

    fn receiving_event(&self, event: ReceivingEvent) {
        match event {
            ReceivingEvent::Started => self.say("Another computer is playing here."),
            ReceivingEvent::Stopped(None) => self.say("Another computer stopped playing here."),
            ReceivingEvent::Stopped(Some(error)) => {
                self.say(&format!("Couldn't play what another computer sent: {error}"))
            }
            ReceivingEvent::Volume(volume) => {
                self.state.borrow_mut().settings.receiver_volume = Some(volume);
                self.save_settings();
            }
        }
    }

    /// The equaliser and balance. Changes are heard at once and kept when the dialog closes.
    fn sound_dialog(&self) {
        let before = self.state.borrow().settings.adjustments();
        let dialog = Dialog::builder(&self.frame, "Sound adjustments").build();
        let gap = dialog.from_dip_int(6);
        let width = dialog.from_dip(Size::new(220, -1));
        let grid = FlexGridSizer::builder(0, 2).with_gap(Size::new(gap * 2, gap)).build();
        let slider = |label: &str, min: i32, max: i32, value: i32| {
            let text = StaticText::builder(&dialog).with_label(label).build();
            let control = Slider::builder(&dialog)
                .with_min_value(min)
                .with_max_value(max)
                .with_value(value)
                .with_size(width)
                .with_natural_keys(true)
                .build();
            control.set_name(label);
            grid.add(&text, 0, SizerFlag::AlignCenterVertical, 0);
            grid.add(&control, 0, SizerFlag::Expand, 0);
            control
        };
        let max = i32::from(MAX_GAIN_DB);
        let bands: Vec<Slider> = BANDS
            .iter()
            .zip(before.gains)
            .map(|(hz, gain)| {
                // The unit is in the name, since a screen reader only reads the slider's number.
                let label = if *hz >= 1000 { format!("{} kHz, dB", hz / 1000) } else { format!("{hz} Hz, dB") };
                slider(&label, -max, max, i32::from(gain))
            })
            .collect();
        let balance = slider("Balance", -100, 100, i32::from(before.balance));
        let read = {
            let bands = bands.clone();
            move || {
                let mut gains = [0i8; 10];
                for (gain, band) in gains.iter_mut().zip(&bands) {
                    *gain = i8::try_from(band.value().clamp(-max, max)).unwrap_or(0);
                }
                Adjustments { gains, balance: i8::try_from(balance.value().clamp(-100, 100)).unwrap_or(0) }
            }
        };
        for control in bands.iter().chain([&balance]) {
            let read = read.clone();
            control.on_slider(move |_| {
                let adjustments = read();
                with_app(|app| app.set_adjustments(adjustments));
            });
        }
        let reset = Button::builder(&dialog).with_label("&Reset").build();
        {
            let bands = bands.clone();
            reset.on_click(move |_| {
                for band in &bands {
                    band.set_value(0);
                }
                balance.set_value(0);
                with_app(|app| {
                    app.set_adjustments(Adjustments::default());
                    app.say("Sound adjustments reset.");
                });
            });
        }
        let close = Button::builder(&dialog).with_id(ID_CANCEL).with_label("Close").build();
        dialog.set_escape_id(ID_CANCEL);
        let buttons = BoxSizer::builder(Orientation::Horizontal).build();
        buttons.add(&reset, 0, SizerFlag::Right, gap);
        buttons.add(&close, 0, SizerFlag::empty(), 0);
        let all = BoxSizer::builder(Orientation::Vertical).build();
        all.add_sizer(&grid, 0, SizerFlag::All, gap * 2);
        all.add_sizer(&buttons, 0, SizerFlag::AlignRight | SizerFlag::All, gap * 2);
        dialog.set_sizer_and_fit(all, true);
        dialog.centre();
        if let Some(first) = bands.first() {
            first.set_focus();
        }
        dialog.show_modal();
        dialog.destroy();
        self.save_settings();
    }

    /// Applies the equaliser and balance to every speaker, and remembers them.
    fn set_adjustments(&self, adjustments: Adjustments) {
        let mut state = self.state.borrow_mut();
        state.hub.set_adjustments(adjustments);
        state.settings.equaliser = adjustments.gains;
        state.settings.balance = adjustments.balance;
    }

    // Sources.

    /// Turns silencing the source on this computer on or off.
    fn toggle_silence(&self) {
        let on = {
            let mut state = self.state.borrow_mut();
            state.settings.silence_source = !state.settings.silence_source;
            state.settings.silence_source
        };
        if let Some(bar) = self.frame.get_menu_bar() {
            bar.check_item(ID_SILENCE, on);
        }
        self.save_settings();
        self.restart_capture();
        let is_app = matches!(self.track_source(), TrackSource::App { name, .. } if !audio::is_screen_reader(&name));
        self.say(match (on, is_app) {
            (false, _) => "The source will be heard on this computer.",
            (true, true) => "The source will be silent on this computer while a speaker is on.",
            (true, false) => {
                "This source can't be silenced on this computer. Choose an app other than a screen reader."
            }
        });
    }

    /// Turns pausing the source when the last speaker goes off on or off.
    fn toggle_pause(&self) {
        let on = {
            let mut state = self.state.borrow_mut();
            state.settings.pause_source = !state.settings.pause_source;
            state.settings.pause_source
        };
        if let Some(bar) = self.frame.get_menu_bar() {
            bar.check_item(ID_PAUSE, on);
        }
        self.save_settings();
        if !on {
            self.say("The source app will keep playing when the last speaker goes off.");
            return;
        }
        let TrackSource::App { name, .. } = self.track_source() else {
            self.say("Pausing is on, but only apps can be paused. Choose an app as the source.");
            return;
        };
        // Asking Windows can take a moment, so it's done on a worker thread.
        let source = self.state.borrow().settings.source.clone();
        let _ = thread::Builder::new().name("can pause".into()).spawn(move || {
            let can_pause = audio::can_pause(&name);
            post_to_ui(move || with_app(|app| app.pause_checked(&source, can_pause)));
        });
    }

    /// Says whether the source can be paused, unless the source or the setting has changed since.
    fn pause_checked(&self, source: &str, can_pause: bool) {
        let current = {
            let state = self.state.borrow();
            state.settings.pause_source && state.settings.source == source
        };
        if current {
            self.say(if can_pause {
                "The source app will be paused when the last speaker goes off."
            } else {
                "Pausing is on, but this app isn't in the Windows media controls. It may be once it plays."
            });
        }
    }

    /// The app to pause once no speaker is on, if that's turned on.
    fn app_to_pause(&self) -> Option<String> {
        if !self.state.borrow().settings.pause_source {
            return None;
        }
        match self.track_source() {
            TrackSource::App { name, .. } => Some(name),
            _ => None,
        }
    }

    fn refresh_sources(&self) {
        // An app opened since may still have its volume turned down from before.
        if let Some(silencer) = &self.state.borrow().silencer {
            silencer.tidy();
        }
        let mut entries =
            vec![SourceEntry { key: "system".into(), label: "All system audio".into(), source: Source::System }];
        match audio::apps() {
            Ok(apps) => {
                for app in apps {
                    let label = if app.playing { format!("{}, playing", app.name) } else { app.name.clone() };
                    // An app that runs several processes is listed once, for its playing one.
                    let key = format!("app:{}", app.name);
                    if entries.iter().any(|e| e.key == key) {
                        continue;
                    }
                    entries.push(SourceEntry { key, label, source: Source::App { pid: app.pid } });
                }
            }
            Err(error) => tracing::warn!(%error, "couldn't list apps"),
        }
        for device in audio::devices(Direction::Input).unwrap_or_default() {
            entries.push(SourceEntry {
                key: format!("input:{}", device.id),
                label: format!("Input: {}", device.name),
                source: Source::Input { device: Some(device.id) },
            });
        }
        let (chosen, changed) = {
            let mut state = self.state.borrow_mut();
            let result = source_refresh(&state.sources, &entries, &state.settings.source);
            state.sources = entries;
            result
        };
        self.show_sources(chosen);
        // Also tries again if the last capture failed or ended, or has gone silent.
        let stuck = self.state.borrow().capture.as_ref().is_none_or(Capture::is_silent);
        if changed || stuck {
            self.restart_capture();
        }
    }

    fn show_sources(&self, chosen: Option<usize>) {
        let state = self.state.borrow();
        self.source.clear();
        for entry in &state.sources {
            self.source.append(&entry.label);
        }
        // Keep the placeholder outside the capture list so it can never start a stream.
        let index = chosen.unwrap_or_else(|| {
            self.source.append("Source unavailable");
            state.sources.len()
        });
        self.source.set_selection(index as u32);
    }

    fn chosen_source(&self) -> Option<(String, Source)> {
        let state = self.state.borrow();
        let index = source_index(&state.sources, &state.settings.source)?;
        let entry = &state.sources[index];
        Some((entry.label.clone(), entry.source.clone()))
    }

    fn source_chosen(&self) {
        let Some(index) = self.source.get_selection() else { return };
        let was_missing = {
            let mut state = self.state.borrow_mut();
            let Some(key) = state.sources.get(index as usize).map(|e| e.key.clone()) else { return };
            let missing = source_index(&state.sources, &state.settings.source).is_none();
            state.settings.source = key;
            state.track = NowPlaying::default();
            state.track_shown = false;
            missing
        };
        if was_missing {
            self.show_sources(Some(index as usize));
        }
        self.save_settings();
        self.restart_capture();
        self.read_track();
        // Speakers held back for a missing source wait for this choice.
        self.reconnect_found();
    }

    /// Captures the chosen source while any speaker is on, and nothing otherwise.
    fn restart_capture(&self) {
        let any_on = self.state.borrow().speakers.iter().any(Speaker::is_on);
        let old = self.state.borrow_mut().capture.take();
        drop(old);
        if any_on {
            self.ensure_capture();
        }
    }

    /// Starts capturing if nothing is. Returns whether a capture is running.
    fn ensure_capture(&self) -> bool {
        if self.state.borrow().capture.is_some() {
            return true;
        }
        let Some((label, source)) = self.chosen_source() else {
            self.say("Source unavailable. Streaming paused. Press F5 to try again or Ctrl+L to choose a source.");
            return false;
        };
        let hub = Arc::clone(&self.state.borrow().hub);
        let silenced = match self.track_source() {
            TrackSource::App { name, pid } if !audio::is_screen_reader(&name) => {
                let state = self.state.borrow();
                state.silencer.as_ref().filter(|_| state.settings.silence_source).map(|s| s.silence(pid))
            }
            _ => None,
        };
        // The last capture may still be waiting for the app to pause, and two would both fill the hub.
        // It ends after the app is silenced again, so the app isn't heard in between.
        let pausing = self.state.borrow_mut().pausing.take();
        if let Some(pausing) = pausing {
            pausing.end();
        }
        match Capture::start_silenced(source, hub, silenced) {
            Ok(capture) => {
                self.state.borrow_mut().capture = Some(capture);
                true
            }
            Err(error) => {
                self.alert(&format!("Couldn't capture {label}: {error}"));
                false
            }
        }
    }

    /// Notices a source that stopped giving audio, such as an input that was unplugged.
    fn check_capture(&self) {
        let ended = {
            let mut state = self.state.borrow_mut();
            state.capture.take_if(|capture| !capture.is_running())
        };
        if ended.is_some() {
            self.say("The source stopped. Streaming paused. Press F5 to try again or Ctrl+L to choose a source.");
        }
    }

    /// Stops capturing if a speaker that couldn't start was the last one. The app is only paused if
    /// another speaker had been playing it, and went off while this one was connecting.
    fn stop_capture_if_idle(&self) {
        if self.state.borrow().speakers.iter().any(Speaker::is_on) {
            return;
        }
        if self.state.borrow().played {
            self.speakers_ended();
        } else {
            let capture = self.state.borrow_mut().capture.take();
            drop(capture);
        }
    }

    /// Stops capturing if a speaker that was on was the last one, pausing the app first if that's
    /// turned on. The app stays silent on this computer until it has paused.
    fn speakers_ended(&self) {
        if self.state.borrow().speakers.iter().any(Speaker::is_on) {
            return;
        }
        self.state.borrow_mut().played = false;
        self.pause_and_stop();
    }

    /// Stops capturing, once the app has paused if that's turned on.
    fn pause_and_stop(&self) {
        let Some(capture) = self.state.borrow_mut().capture.take() else { return };
        if let Some(app) = self.app_to_pause() {
            let pausing = Pausing::start(capture, move || pause_app(&app));
            self.state.borrow_mut().pausing = pausing;
        }
    }

    // Speakers.

    pub fn search(&self) {
        let own = {
            let mut state = self.state.borrow_mut();
            if state.searching {
                return;
            }
            state.searching = true;
            state.settings.receiver_id.clone()
        };
        self.frame.set_status_text("Searching for speakers", 0);
        let started = thread::Builder::new().name("search".into()).spawn(move || {
            // This computer's devices are listed at once; network speakers can take a while.
            let local = audio::devices(Direction::Output).unwrap_or_default();
            post_to_ui(move || with_app(|app| app.found(None, local)));
            let wait = Duration::from_secs(SEARCH_SECONDS);
            let upnp = thread::spawn(move || airtandem_upnp::discover(wait));
            let airplay = thread::spawn(move || airtandem_airplay::discover(wait));
            let cast = thread::spawn(move || airtandem_cast::discover(wait));
            let network = speakers::merge(
                upnp.join().unwrap_or_default(),
                airplay.join().unwrap_or_default(),
                cast.join().unwrap_or_default(),
                &own,
            );
            post_to_ui(move || with_app(|app| app.found(Some(network), Vec::new())));
        });
        if started.is_err() {
            self.state.borrow_mut().searching = false;
        }
    }

    /// Takes in the speakers a search found: this computer's devices, or the network's.
    fn found(&self, network: Option<Vec<Kind>>, local: Vec<audio::Device>) {
        let finished = network.is_some();
        // Read before the speakers change, as the list only knows which row is selected.
        let selected = self.selected_id();
        let (count, replaced) = {
            let mut guard = self.state.borrow_mut();
            let state = &mut *guard;
            let is_local = |s: &Speaker| s.kind.is_local();
            let fresh: Vec<Speaker> = match network {
                Some(network) => network.into_iter().map(Speaker::new).collect(),
                None => local.into_iter().map(|device| Speaker::new(Kind::Local(device))).collect(),
            };
            // Speakers of the other kind are left alone, and ones in use stay even if they didn't
            // answer this time.
            let mut kept: Vec<Speaker> = std::mem::take(&mut state.speakers)
                .into_iter()
                .filter(|s| s.is_on() || is_local(s) == finished)
                .collect();
            let replaced = speakers::add_found(&mut kept, fresh);
            for (_, half) in &replaced {
                if let Some(volume) = state.muted.remove(&half.id) {
                    state.settings.speaker_mut(&half.id).airplay_volume = Some(volume);
                }
            }
            speakers::reconnect_as_pairs(&kept, &mut state.reconnect);
            kept.sort_by(|a, b| is_local(b).cmp(&is_local(a)).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
            state.speakers = kept;
            if finished {
                state.searching = false;
            }
            (state.speakers.len(), replaced)
        };
        self.refresh_rows(selected.as_deref());
        self.restart_as_pairs(replaced);
        self.reconnect_found();
        if finished {
            let noun = if count == 1 { "speaker" } else { "speakers" };
            self.say(&format!("Found {count} {noun}."));
        } else {
            self.frame.set_status_text("Searching for network speakers", 0);
        }
    }

    /// Turns on the pair of each HomePod that was on by itself, once that one has stopped.
    fn restart_as_pairs(&self, replaced: Vec<(String, Speaker)>) {
        let mut pairs: HashMap<String, Vec<Link>> = HashMap::new();
        for (pair, half) in replaced {
            let links = pairs.entry(pair).or_default();
            if let Power::On(link) = half.state {
                links.push(link);
            }
        }
        for (pair, links) in pairs {
            let _ = thread::Builder::new().name("pair".into()).spawn(move || {
                links.into_iter().for_each(Link::stop);
                post_to_ui(move || {
                    with_app(|app| {
                        let index = app.index_of(&pair).filter(|i| !app.state.borrow().speakers[*i].is_on());
                        if let Some(index) = index {
                            app.turn_on(index);
                        }
                    });
                });
            });
        }
    }

    /// Turns back on the speakers that were on when AirTandem last closed, as each is found.
    /// Only once the saved source is found or another is chosen: playing everything on this
    /// computer to speakers around the house in its place could share far more than intended.
    fn reconnect_found(&self) {
        if self.state.borrow().reconnect.is_empty() {
            return;
        }
        if self.chosen_source().is_none() {
            let (tell, source) = {
                let mut state = self.state.borrow_mut();
                let waiting = state.speakers.iter().any(|s| state.reconnect.contains(&s.id));
                let tell = waiting && !state.reconnect_held;
                state.reconnect_held |= tell;
                let source = match state.settings.source.strip_prefix("app:") {
                    Some(app) => app.to_owned(),
                    None => "the saved source".to_owned(),
                };
                (tell, source)
            };
            if tell {
                self.say(&format!(
                    "Speakers weren't turned back on, because {source} wasn't found. Choose a source to turn them on."
                ));
            }
            return;
        }
        let due: Vec<String> = {
            let mut state = self.state.borrow_mut();
            let found: Vec<String> = state
                .speakers
                .iter()
                .filter(|s| state.reconnect.contains(&s.id) && matches!(s.state, Power::Off))
                .map(|s| s.id.clone())
                .collect();
            for id in &found {
                state.reconnect.remove(id);
            }
            found
        };
        for id in due {
            if let Some(index) = self.index_of(&id) {
                tracing::info!(%id, "turning a speaker back on");
                self.turn_on(index);
            }
        }
    }

    fn row(&self, index: usize) -> Option<String> {
        let state = self.state.borrow();
        let speaker = state.speakers.get(index)?;
        let has_password = state.settings.passwords.contains_key(&speaker.id);
        Some(speaker.row(&state.settings.speaker(&speaker.id), has_password))
    }

    /// Rewrites the whole list, then selects the speaker that was selected before, if it's still there.
    fn refresh_rows(&self, selected: Option<&str>) {
        let rows: Vec<String> = (0..self.state.borrow().speakers.len()).filter_map(|i| self.row(i)).collect();
        let refs: Vec<&str> = rows.iter().map(String::as_str).collect();
        self.list.set_items(&refs);
        let index = selected.and_then(|id| speakers::position(&self.state.borrow().speakers, id)).unwrap_or(0);
        if !rows.is_empty() {
            self.list.set_selection(index as u32, true);
        }
        self.show_selected();
    }

    /// Rewrites one row in place, which a screen reader doesn't announce as a new list.
    fn refresh_row(&self, index: usize) {
        if let Some(row) = self.row(index) {
            self.list.set_string(index as u32, &row);
        }
    }

    fn selected(&self) -> Option<usize> {
        let index = self.list.get_selection()? as usize;
        (index < self.state.borrow().speakers.len()).then_some(index)
    }

    fn selected_id(&self) -> Option<String> {
        let index = self.selected()?;
        self.state.borrow().speakers.get(index).map(|s| s.id.clone())
    }

    fn index_of(&self, id: &str) -> Option<usize> {
        self.state.borrow().speakers.iter().position(|s| s.id == id)
    }

    /// Shows the selected speaker's volume and delay.
    fn show_selected(&self) {
        let Some(index) = self.selected() else { return };
        self.show_volume(index);
        let state = self.state.borrow();
        let saved = state.settings.speaker(&state.speakers[index].id);
        self.delay.set_value(i32::try_from(saved.delay_ms).unwrap_or(0));
    }

    /// Shows a speaker's volume, if it's the selected one. The delay is left alone, as someone may
    /// be typing one.
    fn show_volume(&self, index: usize) {
        if self.selected() != Some(index) {
            return;
        }
        let state = self.state.borrow();
        let speaker = &state.speakers[index];
        let volume = speaker.shown_volume(&state.settings.speaker(&speaker.id));
        // An AirPlay speaker's volume can be set before it's known. The slider starts low, and
        // nothing is sent until it's moved.
        self.volume.enable(volume.is_some() || speaker.uses_airplay());
        self.volume.set_value(i32::from(volume.unwrap_or(UNKNOWN_AIRPLAY_VOLUME)));
    }

    fn toggle_selected(&self) {
        let Some(index) = self.selected() else {
            self.say("No speaker is selected.");
            return;
        };
        if self.state.borrow().speakers[index].is_on() {
            self.turn_off(index);
        } else {
            self.turn_on(index);
        }
    }

    fn turn_on(&self, index: usize) {
        if !self.ensure_capture() {
            return;
        }
        let (id, name, kind, saved, delay) = {
            let state = self.state.borrow();
            let speaker = &state.speakers[index];
            let saved = state.settings.speaker(&speaker.id);
            speaker.delay.set(saved.delay_ms);
            (speaker.id.clone(), speaker.name.clone(), speaker.kind.clone(), saved, speaker.delay.clone())
        };
        let hub = Arc::clone(&self.state.borrow().hub);
        match kind {
            Kind::Local(device) => match speakers::connect_local(&device, &hub, saved.volume, delay) {
                Ok(link) => {
                    {
                        let mut state = self.state.borrow_mut();
                        state.speakers[index].state = Power::On(link);
                        state.played = true;
                    }
                    self.refresh_row(index);
                    self.say(&format!("{name} on."));
                }
                Err(error) => {
                    self.stop_capture_if_idle();
                    self.alert(&format!("Couldn't play to {name}: {error}"));
                }
            },
            kind => {
                let attempt = {
                    let mut state = self.state.borrow_mut();
                    state.attempts = state.attempts.wrapping_add(1);
                    let attempt = state.attempts;
                    state.speakers[index].state = Power::Connecting(attempt);
                    attempt
                };
                self.refresh_row(index);
                self.say(&format!("Connecting to {name}."));
                let (password, credentials, known) = {
                    let state = self.state.borrow();
                    let credentials = state.settings.pairings.get(&id).and_then(|saved| saved.parse().ok());
                    (state.settings.passwords.get(&id).cloned(), credentials, state.track.clone())
                };
                let source = self.track_source();
                let started = thread::Builder::new().name("connect".into()).spawn(move || {
                    // What's playing goes to the speaker as it starts, so read it if it isn't known.
                    // Cover art is only read while a speaker that shows it is on, so it may be missing.
                    let artwork = kind.shows_artwork();
                    let known_enough = known != NowPlaying::default() && (known.artwork.is_some() || !artwork);
                    let track = if known_enough { known } else { source.read(true) };
                    let result =
                        speakers::connect(kind, hub, delay, saved.airplay_volume, password, credentials, &track);
                    post_to_ui(move || with_app(|app| app.connected(&id, attempt, result, &track)));
                });
                if started.is_err() {
                    self.state.borrow_mut().speakers[index].state = Power::Off;
                    self.refresh_row(index);
                }
            }
        }
    }

    /// A speaker has started, or couldn't. `sent` is what it was told is playing.
    fn connected(&self, id: &str, attempt: u32, result: Result<(Link, Option<u8>), ConnectError>, sent: &NowPlaying) {
        let wanted = self.index_of(id).filter(
            |i| matches!(self.state.borrow().speakers[*i].state, Power::Connecting(current) if current == attempt),
        );
        // It may have been turned off since, and even on again.
        let Some(index) = wanted else {
            if let Ok((link, _)) = result {
                speakers::stop_in_background(link);
            }
            return;
        };
        let name = self.state.borrow().speakers[index].name.clone();
        match result {
            Ok((link, volume)) => {
                {
                    let mut state = self.state.borrow_mut();
                    // The track may have changed while it was connecting.
                    if state.track != NowPlaying::default() && !state.track.same_track(sent) {
                        link.set_track(&state.track);
                    } else if let Some(playing) = state.track.playing.filter(|p| sent.playing != Some(*p)) {
                        link.set_playing(playing);
                    }
                    let speaker = &mut state.speakers[index];
                    speaker.state = Power::On(link);
                    speaker.volume = volume;
                    speaker.pending_volume = None;
                    state.played = true;
                }
                self.refresh_row(index);
                self.show_volume(index);
                self.say(&format!("{name} on."));
            }
            Err(error) => {
                self.power_off(index);
                self.stop_capture_if_idle();
                match error {
                    ConnectError::Password => self.ask_password(index, &name),
                    ConnectError::Refused { apple_tv: true, owner_only: false, .. } => self.pair(id, &name, false),
                    ConnectError::Refused { mac, owner_only, .. } => {
                        self.alert(&refused_message(&name, mac, owner_only));
                    }
                    ConnectError::Failed(error) => self.say(&format!("Couldn't connect to {name}: {error}")),
                }
            }
        }
    }

    /// Asks for an AirPlay speaker's password, then tries again with it.
    fn ask_password(&self, index: usize, name: &str) {
        let id = self.state.borrow().speakers[index].id.clone();
        let had_one = self.state.borrow().settings.passwords.contains_key(&id);
        let message = if had_one {
            format!("{name} didn't accept the saved password. Enter its AirPlay password.")
        } else {
            format!("{name} needs a password. Enter its AirPlay password.")
        };
        let dialog = TextEntryDialog::builder(&self.frame, &message, "AirPlay password").password().build();
        let answer = if dialog.show_modal() == ID_OK { dialog.get_value().filter(|v| !v.is_empty()) } else { None };
        let Some(password) = answer else {
            self.say(&format!("{name} off."));
            return;
        };
        self.state.borrow_mut().settings.passwords.insert(id.clone(), password);
        self.save_settings();
        // The list may have changed while the dialog was open.
        if let Some(index) = self.index_of(&id) {
            self.turn_on(index);
        }
    }

    /// Has an Apple TV show a code, to pair with it. `again` is whether the last code was wrong.
    fn pair(&self, id: &str, name: &str, again: bool) {
        let device = self.index_of(id).and_then(|index| match &self.state.borrow().speakers[index].kind {
            Kind::AirPlay { device, .. } => Some(device.clone()),
            _ => None,
        });
        let Some(device) = device else { return };
        // One at a time, as each needs an answer.
        if std::mem::replace(&mut self.state.borrow_mut().pairing, true) {
            self.say(&format!("{name} needs a code. Turn it on again to pair with it."));
            return;
        }
        self.say(&format!("Asking {name} for a code."));
        let (id, name) = (id.to_owned(), name.to_owned());
        let started = thread::Builder::new().name("pair".into()).spawn(move || {
            let result = Pairing::start(&device);
            post_to_ui(move || with_app(|app| app.ask_code(id, name, again, result)));
        });
        if started.is_err() {
            self.state.borrow_mut().pairing = false;
        }
    }

    /// Asks for the code an Apple TV is showing, then pairs with it.
    fn ask_code(&self, id: String, name: String, again: bool, result: Result<Pairing, airtandem_airplay::Error>) {
        let pairing = match result {
            Ok(pairing) => pairing,
            Err(error) => return self.paired(&id, &name, Err(error)),
        };
        let message = code_message(&name, again);
        let dialog = TextEntryDialog::builder(&self.frame, &message, "Pair with Apple TV").build();
        let answer = if dialog.show_modal() == ID_OK { dialog.get_value() } else { None };
        let code: String = answer.unwrap_or_default().split_whitespace().collect();
        if code.is_empty() {
            self.state.borrow_mut().pairing = false;
            self.say(&format!("{name} off."));
            return;
        }
        self.say(&format!("Pairing with {name}."));
        let started = thread::Builder::new().name("pair".into()).spawn(move || {
            let result = pairing.finish(&code);
            post_to_ui(move || with_app(|app| app.paired(&id, &name, result)));
        });
        if started.is_err() {
            self.state.borrow_mut().pairing = false;
        }
    }

    /// Remembers an Apple TV that's been paired with and turns it on, or says what went wrong.
    fn paired(&self, id: &str, name: &str, result: Result<Credentials, airtandem_airplay::Error>) {
        self.state.borrow_mut().pairing = false;
        tracing::debug!(name, error = ?result.as_ref().err(), "pairing ended");
        match result {
            Ok(credentials) => {
                self.state.borrow_mut().settings.pairings.insert(id.to_owned(), credentials.to_string());
                self.save_settings();
                // It may have been turned on some other way in the meantime.
                if let Some(index) = self.index_of(id).filter(|i| !self.state.borrow().speakers[*i].is_on()) {
                    self.turn_on(index);
                }
            }
            Err(airtandem_airplay::Error::WrongCode) => self.pair(id, name, true),
            Err(error) => self.alert(&format!("Couldn't pair with {name}: {error}.")),
        }
    }

    /// Marks a speaker as off and returns what it was doing. Its own volume is forgotten, as it can
    /// change before it's next on, and one muted from its buttons goes back to how loud it was.
    fn power_off(&self, index: usize) -> Power {
        let old = {
            let mut guard = self.state.borrow_mut();
            let state = &mut *guard;
            let speaker = &mut state.speakers[index];
            speaker.volume = None;
            speaker.pending_volume = None;
            if let Some(volume) = state.muted.remove(&speaker.id) {
                state.settings.speaker_mut(&speaker.id).airplay_volume = Some(volume);
            }
            std::mem::replace(&mut speaker.state, Power::Off)
        };
        self.refresh_row(index);
        self.show_volume(index);
        old
    }

    fn turn_off(&self, index: usize) {
        let name = self.state.borrow().speakers[index].name.clone();
        if let Power::On(link) = self.power_off(index) {
            speakers::stop_in_background(link);
        }
        self.speakers_ended();
        self.say(&format!("{name} off."));
    }

    fn all_off(&self) {
        // Nor should any still being looked for come on.
        self.state.borrow_mut().reconnect.clear();
        let on: Vec<usize> =
            self.state.borrow().speakers.iter().enumerate().filter(|(_, s)| s.is_on()).map(|(i, _)| i).collect();
        if on.is_empty() {
            self.say("No speakers are on.");
            return;
        }
        for index in on {
            if let Power::On(link) = self.power_off(index) {
                speakers::stop_in_background(link);
            }
        }
        self.speakers_ended();
        self.say("All speakers off.");
    }

    fn set_volume(&self, volume: u8) {
        let Some(index) = self.selected() else { return };
        self.set_speaker_volume(index, volume);
    }

    fn set_speaker_volume(&self, index: usize, volume: u8) {
        {
            let mut guard = self.state.borrow_mut();
            let state = &mut *guard;
            let speaker = &mut state.speakers[index];
            // Any new volume ends a mute.
            state.muted.remove(&speaker.id);
            if speaker.kind.keeps_volume() {
                state.settings.speaker_mut(&speaker.id).volume = volume;
                if let Power::On(Link::Local { gain, .. }) = &speaker.state {
                    gain.set(f32::from(volume) / 100.0);
                }
            } else if speaker.uses_airplay() {
                state.settings.speaker_mut(&speaker.id).airplay_volume = Some(volume);
                // What it reported before no longer counts.
                speaker.volume = None;
                tracing::debug!(speaker = %speaker.name, volume, "setting an AirPlay speaker's volume");
                if let Power::On(Link::AirPlay(session)) = &speaker.state {
                    session.set_volume(volume);
                }
            } else {
                speaker.volume = Some(volume);
                speaker.volume_set = Some(Instant::now());
                match &speaker.state {
                    Power::On(Link::Cast(link)) => {
                        if let Err(error) = link.session.set_volume(volume) {
                            tracing::debug!(%error, "couldn't set a Cast device's volume");
                        }
                    }
                    _ => speaker.pending_volume = Some(volume),
                }
            }
        }
        self.refresh_row(index);
    }

    fn nudge_volume(&self, step: i32) {
        if self.selected().is_none() {
            self.say("No speaker is selected.");
            return;
        }
        if !self.volume.is_enabled() {
            self.say("This speaker's volume isn't known yet.");
            return;
        }
        let value = (self.volume.value() + step).clamp(0, 100);
        self.volume.set_value(value);
        self.set_volume(u8::try_from(value).unwrap_or(0));
        self.say(&format!("Volume {value}"));
    }

    /// Saves a delay that's been typed but not left yet, which is when the control reports it.
    fn keep_typed_delay(&self) {
        let Some(index) = self.selected() else { return };
        let saved = {
            let state = self.state.borrow();
            state.settings.speaker(&state.speakers[index].id).delay_ms
        };
        if u32::try_from(self.delay.value()) != Ok(saved) {
            self.delay_changed();
        }
    }

    fn delay_changed(&self) {
        let Some(index) = self.selected() else { return };
        let delay = u32::try_from(self.delay.value().max(0)).unwrap_or(0);
        {
            let mut state = self.state.borrow_mut();
            let id = state.speakers[index].id.clone();
            state.settings.speaker_mut(&id).delay_ms = delay;
            state.speakers[index].delay.set(delay);
        }
        self.save_settings();
    }

    fn tick(&self) {
        self.check_capture();
        self.send_volumes();
        {
            let state = self.state.borrow();
            let on: HashSet<u32> = state
                .speakers
                .iter()
                .filter_map(|s| match &s.state {
                    Power::On(Link::AirPlay(session)) => Some(&session.active_remotes),
                    _ => None,
                })
                .flatten()
                .copied()
                .collect();
            *state.remotes.lock().unwrap_or_else(PoisonError::into_inner) = on;
        }
        let (check, track) = {
            let mut state = self.state.borrow_mut();
            state.ticks = state.ticks.wrapping_add(1);
            (state.ticks.is_multiple_of(CHECK_TICKS), state.ticks.is_multiple_of(TRACK_TICKS))
        };
        self.read_cast_volumes();
        if check {
            self.check_speakers();
        }
        if track {
            self.read_track();
        }
    }

    /// Sends the latest volume to each network speaker, one request at a time.
    fn send_volumes(&self) {
        let mut state = self.state.borrow_mut();
        for speaker in &mut state.speakers {
            if speaker.sending_volume {
                continue;
            }
            let (Some(volume), Power::On(Link::Upnp(link))) = (speaker.pending_volume, &speaker.state) else {
                continue;
            };
            speaker.pending_volume = None;
            speaker.sending_volume = true;
            let renderer = link.renderer.clone();
            let id = speaker.id.clone();
            let _ = thread::Builder::new().name("volume".into()).spawn(move || {
                if let Err(error) = renderer.set_volume(volume) {
                    tracing::debug!(%error, "couldn't set a speaker's volume");
                }
                post_to_ui(move || {
                    with_app(|app| {
                        if let Some(index) = app.index_of(&id) {
                            app.state.borrow_mut().speakers[index].sending_volume = false;
                        }
                    });
                });
            });
        }
    }

    /// Shows a speaker's own volume after it was changed somewhere else.
    fn volume_read(&self, index: usize, volume: u8, asked: Instant) {
        if self.state.borrow_mut().speakers[index].volume_reported(volume, asked) {
            self.refresh_row(index);
            self.show_volume(index);
        }
    }

    /// Cast devices say when their volume changes, so there's nothing to ask for.
    fn read_cast_volumes(&self) {
        let volumes: Vec<(usize, u8)> = self
            .state
            .borrow()
            .speakers
            .iter()
            .enumerate()
            .filter_map(|(i, s)| match &s.state {
                Power::On(Link::Cast(link)) => link.session.volume().map(|volume| (i, volume)),
                _ => None,
            })
            .collect();
        for (index, volume) in volumes {
            self.volume_read(index, volume, Instant::now());
        }
    }

    /// Notices network speakers that stopped, or that someone gave something else to play, and
    /// reads the volume of the rest.
    fn check_speakers(&self) {
        let mut gone = Vec::new();
        {
            let state = self.state.borrow();
            for speaker in &state.speakers {
                match &speaker.state {
                    Power::On(Link::Upnp(link)) => {
                        let (renderer, url, id) = (link.renderer.clone(), link.url().to_owned(), speaker.id.clone());
                        let _ = thread::Builder::new().name("check".into()).spawn(move || {
                            if speakers::still_ours(&renderer, &url) == Some(false) {
                                post_to_ui(move || with_app(|app| app.lost(&id, Some(&url))));
                                return;
                            }
                            let asked = Instant::now();
                            let Some(volume) = renderer.volume() else { return };
                            post_to_ui(move || {
                                with_app(|app| {
                                    if let Some(index) = app.index_of(&id).filter(|i| app.plays(*i, &url)) {
                                        app.volume_read(index, volume, asked);
                                    }
                                });
                            });
                        });
                    }
                    Power::On(Link::AirPlay(session)) if !session.is_playing() => gone.push(speaker.id.clone()),
                    Power::On(Link::Cast(link)) if !link.session.is_playing() => gone.push(speaker.id.clone()),
                    Power::On(Link::Local { output, .. }) if !output.is_playing() => gone.push(speaker.id.clone()),
                    _ => {}
                }
            }
        }
        for id in gone {
            self.lost(&id, None);
        }
    }

    /// Whether a UPnP speaker is on and was given the stream at `url`.
    fn plays(&self, index: usize, url: &str) -> bool {
        matches!(&self.state.borrow().speakers[index].state, Power::On(Link::Upnp(link)) if link.url() == url)
    }

    /// A speaker stopped playing our audio. For UPnP, `url` says which stream it was checked on.
    fn lost(&self, id: &str, url: Option<&str>) {
        let Some(index) = self.index_of(id) else { return };
        let ours = match url {
            Some(url) => self.plays(index, url),
            None => matches!(self.state.borrow().speakers[index].state, Power::On(_)),
        };
        if !ours {
            return;
        }
        let name = self.state.borrow().speakers[index].name.clone();
        // A UPnP speaker has moved on, so it isn't told to stop. Others are tidied up.
        match self.power_off(index) {
            Power::On(link @ (Link::AirPlay(_) | Link::Cast(_))) => speakers::stop_in_background(link),
            other => drop(other),
        }
        self.speakers_ended();
        self.say(&format!("{name} stopped playing, so it's off."));
    }

    // What's playing.

    fn track_source(&self) -> TrackSource {
        let state = self.state.borrow();
        let Some(index) = source_index(&state.sources, &state.settings.source) else { return TrackSource::Unknown };
        let entry = &state.sources[index];
        match (&entry.source, entry.key.strip_prefix("app:")) {
            (Source::App { pid }, Some(name)) => TrackSource::App { name: name.to_owned(), pid: *pid },
            (Source::System, _) => TrackSource::System,
            _ => TrackSource::Unknown,
        }
    }

    /// Looks at what the source is playing, on a worker thread.
    fn read_track(&self) {
        let (last, artwork) = {
            let mut state = self.state.borrow_mut();
            if state.reading_track {
                return;
            }
            state.reading_track = true;
            let artwork = state.speakers.iter().any(Speaker::shows_artwork);
            (state.track.clone(), artwork)
        };
        let source = self.track_source();
        let started = thread::Builder::new().name("track".into()).spawn(move || {
            let mut track = source.read(false);
            // Cover art is only fetched when the track changes, and only for speakers that show it.
            if !track.same_track(&last) && artwork {
                track = source.read(true);
            }
            post_to_ui(move || with_app(|app| app.tracked(track)));
        });
        if started.is_err() {
            self.state.borrow_mut().reading_track = false;
        }
    }

    fn tracked(&self, track: NowPlaying) {
        let changed = {
            let mut state = self.state.borrow_mut();
            state.reading_track = false;
            let changed = !track.same_track(&state.track) || !state.track_shown;
            if !changed && track.playing != state.track.playing {
                state.track.playing = track.playing;
                for speaker in &state.speakers {
                    if let (Power::On(link), Some(playing)) = (&speaker.state, track.playing) {
                        link.set_playing(playing);
                    }
                }
            }
            if changed {
                state.track = track.clone();
                state.track_shown = true;
            }
            changed
        };
        if !changed {
            return;
        }
        let described = track.describe();
        self.now_playing.set_value(if described.is_empty() { "Unknown" } else { &described });
        for speaker in &self.state.borrow().speakers {
            if let Power::On(link) = &speaker.state {
                link.set_track(&track);
            }
        }
    }

    pub fn save_settings(&self) {
        let state = self.state.borrow();
        if let Err(error) = state.settings.save(&state.dir) {
            tracing::warn!(%error, "couldn't save the settings");
        }
    }

    fn closing(&self) {
        self.keep_typed_delay();
        // Nothing queued for the UI thread may touch the window from here on.
        let timer = self.state.borrow_mut().timer.take();
        drop(timer);
        APP.with_borrow_mut(|slot| *slot = None);
        let remote = self.state.borrow_mut().remote.take();
        drop(remote);
        let hotkeys = self.state.borrow_mut().hotkeys.take();
        drop(hotkeys);
        let receiving = self.state.borrow_mut().receiving.take();
        drop(receiving);
        if let Some(tray) = self.state.borrow_mut().tray.take() {
            tray.remove_icon();
            tray.destroy();
        }
        self.pause_and_stop();
        // The last speaker may also have gone off just before, with the app still being paused.
        let pausing = self.state.borrow_mut().pausing.take();
        if let Some(pausing) = pausing {
            pausing.wait(PAUSE_WAIT);
        }
        let geometry = window_geometry::capture(&self.frame);
        let links: Vec<Link> = {
            let mut state = self.state.borrow_mut();
            // Not known while it's maximised or minimised, so the last place is kept for next time.
            if let Some(r) = geometry.rect {
                state.settings.window = Some([r.x, r.y, r.width, r.height]);
            }
            state.settings.maximized = geometry.maximized;
            for (id, volume) in std::mem::take(&mut state.muted) {
                state.settings.speaker_mut(&id).airplay_volume = Some(volume);
            }
            // Speakers still waiting to be found are remembered too, so a slow search doesn't
            // forget them.
            let mut on: Vec<String> = state.speakers.iter().filter(|s| s.is_on()).map(|s| s.id.clone()).collect();
            on.extend(state.reconnect.iter().cloned());
            on.sort();
            on.dedup();
            state.settings.reconnect = on;
            state.capture = None;
            // Waits until every volume is put back.
            state.silencer = None;
            std::mem::take(&mut state.speakers)
                .into_iter()
                .filter_map(|s| match s.state {
                    Power::On(link) if !matches!(link, Link::Local { .. }) => Some(link),
                    _ => None,
                })
                .collect()
        };
        self.save_settings();
        // Tell network speakers to stop, but never hold up closing for long.
        if !links.is_empty() {
            let (done, wait) = mpsc::channel();
            let started = thread::Builder::new().name("stop".into()).spawn(move || {
                let stops: Vec<_> = links.into_iter().map(|link| thread::spawn(move || link.stop())).collect();
                for stop in stops {
                    let _ = stop.join();
                }
                let _ = done.send(());
            });
            if started.is_ok() {
                let _ = wait.recv_timeout(Duration::from_secs(3));
            }
        }
    }
}

/// What other computers see this one as.
fn receiver_name() -> String {
    match std::env::var("COMPUTERNAME") {
        Ok(name) if !name.is_empty() => format!("AirTandem on {name}"),
        _ => "AirTandem".into(),
    }
}

/// A new UPnP identity: `uuid:` and a random version 4 UUID.
fn new_udn() -> String {
    let mut bytes = [0u8; 16];
    if getrandom::fill(&mut bytes).is_err() {
        // Not secret, only unique, so the time will do.
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        bytes = now.as_nanos().to_le_bytes();
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("uuid:{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

/// A small picture for the notification area: two overlapping rings, for two speakers in tandem.
fn tray_icon() -> Option<Bitmap> {
    const SIZE: u32 = 32;
    let mut pixels = vec![0u8; (SIZE * SIZE * 4) as usize];
    let rings = [(11.5f32, 16.0f32, [0x1e, 0x6f, 0xd9]), (20.5, 16.0, [0x10, 0xa3, 0x7f])];
    for y in 0..SIZE {
        for x in 0..SIZE {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            for (cx, cy, colour) in rings {
                let distance = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt();
                // A ring 3 pixels wide, softened at its edges.
                let cover = (1.5 - (distance - 8.5).abs()).clamp(0.0, 1.0);
                if cover > 0.0 {
                    let at = ((y * SIZE + x) * 4) as usize;
                    pixels[at..at + 3].copy_from_slice(&colour);
                    pixels[at + 3] = pixels[at + 3].max((cover * 255.0) as u8);
                }
            }
        }
    }
    Bitmap::from_rgba(&pixels, SIZE, SIZE)
}

/// What to ask someone whose Apple TV is showing a code.
fn code_message(name: &str, again: bool) -> String {
    if again {
        format!("That code wasn't right, so {name} is showing a new one. Enter the new code.")
    } else {
        format!("{name} only accepts devices it has paired with. Enter the code shown on the TV.")
    }
}

/// What to tell someone whose AirPlay speaker won't let AirTandem play, and which setting to
/// change.
fn refused_message(name: &str, mac: bool, owner_only: bool) -> String {
    let why = if owner_only {
        format!(
            "{name} only accepts AirPlay from devices signed in to the same Apple Account, so AirTandem can't play to it."
        )
    } else {
        format!("{name} only accepts AirPlay from devices it has paired with, which AirTandem can't do.")
    };
    let fix = if mac {
        "On the Mac, open System Settings, choose General, then AirDrop & Handoff, and set \"Allow AirPlay for\" \
         to \"Anyone on the Same Network\" or \"Everyone\"."
    } else {
        "In the speaker's AirPlay settings, allow anyone on the same network to play."
    };
    format!("{why}\n\n{fix} Then turn {name} on again.")
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
        thread,
        time::{Duration, Instant},
    };

    use super::{Kind, Pausing, Source, SourceEntry, Speaker, audio, refused_message, source_index, source_refresh};

    #[test]
    fn a_speaker_that_refuses_is_explained() {
        assert!(refused_message("Studio", true, true).contains("Allow AirPlay for"));
        assert!(refused_message("Kitchen", false, false).ends_with("Then turn Kitchen on again."));
    }

    /// Stands in for a capture, which takes a moment to end.
    struct Slow(Arc<AtomicBool>);

    impl Drop for Slow {
        fn drop(&mut self) {
            thread::sleep(Duration::from_millis(50));
            self.0.store(true, Ordering::Release);
        }
    }

    #[test]
    fn a_capture_kept_for_a_pause_can_be_ended_early() {
        let ended = Arc::new(AtomicBool::new(false));
        let (release, pause) = mpsc::channel::<()>();
        let pausing = Pausing::start(Slow(Arc::clone(&ended)), move || {
            let _ = pause.recv();
        })
        .unwrap();
        assert!(!ended.load(Ordering::Acquire));
        // The app is still being paused, but the capture has gone by the time this returns.
        pausing.end();
        assert!(ended.load(Ordering::Acquire));
        drop(release);
    }

    #[test]
    fn a_capture_already_ending_is_waited_for() {
        let ended = Arc::new(AtomicBool::new(false));
        let (paused, wait) = mpsc::channel();
        let pausing = Pausing::start(Slow(Arc::clone(&ended)), move || {
            let _ = paused.send(());
        })
        .unwrap();
        wait.recv().unwrap();
        pausing.end();
        assert!(ended.load(Ordering::Acquire));
    }

    #[test]
    fn a_capture_is_kept_until_the_app_has_paused() {
        let ended = Arc::new(AtomicBool::new(false));
        let seen = Arc::clone(&ended);
        let (report, early) = mpsc::channel();
        let pausing = Pausing::start(Slow(Arc::clone(&ended)), move || {
            let _ = report.send(seen.load(Ordering::Acquire));
        })
        .unwrap();
        pausing.wait(Duration::from_secs(5));
        assert!(!early.recv().unwrap());
        assert!(ended.load(Ordering::Acquire));
    }

    fn entry(key: &str, source: Source) -> SourceEntry {
        SourceEntry { key: key.into(), label: key.into(), source }
    }

    #[test]
    fn a_volume_set_here_outlasts_an_older_report() {
        let device = audio::Device { id: "id".into(), name: "Name".into() };
        let mut speaker = Speaker::new(Kind::Local(device));
        let start = Instant::now();
        assert!(speaker.volume_reported(30, start));
        assert!(!speaker.volume_reported(30, start));
        speaker.volume = Some(50);
        speaker.volume_set = Some(start);
        // Asked too soon for the speaker to have taken it in.
        assert!(!speaker.volume_reported(30, start + Duration::from_secs(1)));
        assert_eq!(speaker.volume, Some(50));
        assert!(speaker.volume_reported(35, start + Duration::from_secs(5)));
        speaker.pending_volume = Some(60);
        assert!(!speaker.volume_reported(35, start + Duration::from_secs(9)));
    }

    #[test]
    fn missing_app_or_input_never_selects_system_audio() {
        let entries = [entry("system", Source::System), entry("app:Other", Source::App { pid: 42 })];
        assert_eq!(source_index(&entries, "app:Player"), None);
        assert_eq!(source_index(&entries, "input:mic"), None);
        assert_eq!(source_index(&entries, "system"), Some(0));
        assert_eq!(source_index(&entries, ""), Some(0));
    }

    #[test]
    fn refresh_follows_the_saved_app_across_a_failed_scan_and_new_pid() {
        let saved = "app:Player";
        let first = [entry("system", Source::System), entry(saved, Source::App { pid: 1 })];
        let missing = &first[..1];
        let back = [entry("system", Source::System), entry(saved, Source::App { pid: 3 })];
        assert_eq!(source_refresh(&first, missing, saved), (None, true));
        assert_eq!(source_refresh(missing, missing, saved), (None, false));
        assert_eq!(source_refresh(missing, &back, saved), (Some(1), true));
        assert_eq!(source_refresh(&first, &back, saved), (Some(1), true));
        assert_eq!(source_refresh(&back, &back, saved), (Some(1), false));
    }
}
