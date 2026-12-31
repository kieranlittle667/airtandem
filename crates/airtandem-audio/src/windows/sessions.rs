//! The apps that have opened a sound session, which are the ones that can be captured.

use windows::Win32::{
    Media::Audio::{
        AudioSessionStateActive, AudioSessionStateExpired, DEVICE_STATE_ACTIVE, IAudioSessionControl2,
        IAudioSessionManager2, IMMDeviceEnumerator, eRender,
    },
    System::Com::CLSCTX_ALL,
};
use windows_core::Interface;

use super::{Com, describe, devices::enumerator, processes::app};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioApp {
    /// The process to capture. For sound from a web page component, that's the app showing the page.
    pub pid: u32,
    /// The program's file name without `.exe`, such as `Spotify`.
    pub name: String,
    /// Whether it is making sound right now.
    pub playing: bool,
}

/// Every sound session on any output device.
pub(crate) fn controls(enumerator: &IMMDeviceEnumerator) -> windows_core::Result<Vec<IAudioSessionControl2>> {
    let mut found = Vec::new();
    // SAFETY: COM calls on objects this function holds.
    unsafe {
        let devices = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for index in 0..devices.GetCount()? {
            let Ok(device) = devices.Item(index) else { continue };
            let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { continue };
            let Ok(sessions) = manager.GetSessionEnumerator() else { continue };
            for at in 0..sessions.GetCount().unwrap_or(0) {
                found.extend(sessions.GetSession(at).and_then(|control| control.cast()));
            }
        }
    }
    Ok(found)
}

/// The processes with a sound session on any output device.
pub(super) fn processes() -> windows_core::Result<Vec<u32>> {
    let own = std::process::id();
    let mut found = Vec::new();
    for control in controls(&enumerator()?)? {
        // SAFETY: COM calls on a live session.
        let (pid, state) = unsafe { (control.GetProcessId().unwrap_or(0), control.GetState()?) };
        if pid != 0 && pid != own && state != AudioSessionStateExpired {
            found.push(pid);
        }
    }
    found.sort_unstable();
    found.dedup();
    Ok(found)
}

/// Every app with a sound session on any output device, playing ones first, then by name. Leaves
/// out system sounds and this program.
pub fn apps() -> Result<Vec<AudioApp>, String> {
    let _com = Com::init();
    let own = std::process::id();
    let list = || -> windows_core::Result<Vec<AudioApp>> {
        let mut found: Vec<AudioApp> = Vec::new();
        for control in controls(&enumerator()?)? {
            // SAFETY: COM calls on a live session.
            let (pid, playing) = unsafe {
                let playing = control.GetState().is_ok_and(|s| s == AudioSessionStateActive);
                (control.GetProcessId().unwrap_or(0), playing)
            };
            if pid == 0 || pid == own {
                continue;
            }
            let Some((pid, name)) = app(pid) else { continue };
            match found.iter_mut().find(|a| a.pid == pid) {
                Some(app) => app.playing |= playing,
                None => found.push(AudioApp { pid, name, playing }),
            }
        }
        found.sort_by(|a, b| b.playing.cmp(&a.playing).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        Ok(found)
    };
    list().map_err(|e| describe(&e))
}
