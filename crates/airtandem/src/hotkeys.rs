//! System-wide shortcuts, which work while another app has the focus.

use std::{sync::mpsc, thread::JoinHandle};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hotkey {
    ShowHide,
    VolumeUp,
    VolumeDown,
    PlayPause,
    AllOff,
}

impl Hotkey {
    pub const ALL: [Self; 5] = [Self::ShowHide, Self::VolumeUp, Self::VolumeDown, Self::PlayPause, Self::AllOff];

    /// The keys, as the guide names them.
    pub fn keys(self) -> &'static str {
        match self {
            Self::ShowHide => "Ctrl+Alt+Shift+A",
            Self::VolumeUp => "Ctrl+Alt+Shift+Up",
            Self::VolumeDown => "Ctrl+Alt+Shift+Down",
            Self::PlayPause => "Ctrl+Alt+Shift+P",
            Self::AllOff => "Ctrl+Alt+Shift+O",
        }
    }

    /// The virtual key, pressed with Ctrl, Alt and Shift.
    #[cfg(windows)]
    fn key(self) -> u32 {
        match self {
            Self::ShowHide => u32::from(b'A'),
            Self::VolumeUp => 0x26,
            Self::VolumeDown => 0x28,
            Self::PlayPause => u32::from(b'P'),
            Self::AllOff => u32::from(b'O'),
        }
    }
}

/// The registered hotkeys. They're released when this is dropped.
pub struct Hotkeys {
    #[cfg(windows)]
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
}

/// Registers every hotkey, calling `pressed` on a background thread when one is pressed.
/// Returns the hotkeys that another app had already taken.
#[cfg(windows)]
pub fn start(pressed: impl Fn(Hotkey) + Send + 'static) -> (Hotkeys, Vec<Hotkey>) {
    use windows::Win32::{
        System::Threading::GetCurrentThreadId,
        UI::{
            Input::KeyboardAndMouse::{
                MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey, UnregisterHotKey,
            },
            WindowsAndMessaging::{GetMessageW, MSG, PM_NOREMOVE, PeekMessageW, WM_HOTKEY, WM_USER},
        },
    };

    let (ready, started) = mpsc::channel();
    let thread = std::thread::Builder::new().name("hotkeys".into()).spawn(move || {
        let mut message = MSG::default();
        // Makes the thread's message queue, so it can be told to stop straight away.
        unsafe {
            let _ = PeekMessageW(&mut message, None, WM_USER, WM_USER, PM_NOREMOVE);
        }
        let modifiers = MOD_CONTROL | MOD_ALT | MOD_SHIFT | MOD_NOREPEAT;
        let mut taken = Vec::new();
        for (index, hotkey) in Hotkey::ALL.iter().enumerate() {
            if unsafe { RegisterHotKey(None, index as i32 + 1, modifiers, hotkey.key()) }.is_err() {
                taken.push(*hotkey);
            }
        }
        let _ = ready.send((unsafe { GetCurrentThreadId() }, taken));
        // Ends when the thread is sent WM_QUIT.
        while unsafe { GetMessageW(&mut message, None, 0, 0) }.as_bool() {
            if message.message == WM_HOTKEY
                && let Some(hotkey) = message.wParam.0.checked_sub(1).and_then(|i| Hotkey::ALL.get(i))
            {
                pressed(*hotkey);
            }
        }
        for index in 0..Hotkey::ALL.len() {
            unsafe {
                let _ = UnregisterHotKey(None, index as i32 + 1);
            }
        }
    });
    let Ok(thread) = thread else {
        return (Hotkeys { thread_id: 0, thread: None }, Hotkey::ALL.to_vec());
    };
    let (thread_id, taken) = started.recv().unwrap_or((0, Hotkey::ALL.to_vec()));
    (Hotkeys { thread_id, thread: Some(thread) }, taken)
}

#[cfg(not(windows))]
pub fn start(_pressed: impl Fn(Hotkey) + Send + 'static) -> (Hotkeys, Vec<Hotkey>) {
    (Hotkeys { thread: None }, Hotkey::ALL.to_vec())
}

impl Drop for Hotkeys {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            use windows::Win32::{
                Foundation::{LPARAM, WPARAM},
                UI::WindowsAndMessaging::{PostThreadMessageW, WM_QUIT},
            };
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
