//! Capturing one app, everything but this program, or an input device.
//!
//! Apps are captured with the process loopback API (Windows 10 build 20348 or later), which needs
//! no driver: Windows hands over the sound an app and its child processes make, before it is
//! mixed. The same API, told to leave this program out, captures everything else, so playing to
//! a local speaker never feeds back into the capture.

use std::{
    mem::ManuallyDrop,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
};

use windows::Win32::{
    Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0},
    Media::Audio::{
        AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
        AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
        AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS, ActivateAudioInterfaceAsync, IActivateAudioInterfaceAsyncOperation,
        IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl, IAudioCaptureClient,
        IAudioClient, PROCESS_LOOPBACK_MODE, PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
        PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
    },
    System::{
        Com::{BLOB, CLSCTX_ALL, IAgileObject, IAgileObject_Impl, StructuredStorage::PROPVARIANT},
        Threading::{CreateEventW, SetEvent, WaitForSingleObject},
        Variant::VT_BLOB,
    },
};
use windows_core::{Interface, implement};

use super::{Com, HNS_PER_MS, describe, devices, float_format};
use crate::{format::CHANNELS, hub::Hub};

/// Where the audio comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// One app, and anything it starts.
    App { pid: u32 },
    /// Everything playing on this computer, except this program.
    System,
    /// A microphone or line input, or the default one.
    Input { device: Option<String> },
}

/// Captures a source into a hub until dropped.
pub struct Capture {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

/// An owned event handle.
struct Event(HANDLE);

impl Event {
    fn new() -> windows_core::Result<Self> {
        // SAFETY: an unnamed auto-reset event, closed in Drop.
        unsafe { CreateEventW(None, false, false, None).map(Self) }
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: the handle is ours and still open.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Signals an event when activation finishes. It must be agile, as Windows calls it on a thread
/// of its own.
#[implement(IActivateAudioInterfaceCompletionHandler, IAgileObject)]
struct Activated(isize);

impl IAgileObject_Impl for Activated_Impl {}

impl IActivateAudioInterfaceCompletionHandler_Impl for Activated_Impl {
    fn ActivateCompleted(
        &self,
        _operation: windows_core::Ref<IActivateAudioInterfaceAsyncOperation>,
    ) -> windows_core::Result<()> {
        // SAFETY: the event outlives the wait for it in `process_client`.
        unsafe { SetEvent(HANDLE(self.0 as *mut _)) }
    }
}

/// An audio client for a process loopback stream.
fn process_client(pid: u32, mode: PROCESS_LOOPBACK_MODE) -> windows_core::Result<IAudioClient> {
    let params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: mode,
            },
        },
    };
    // The blob points at `params` on this stack, so it must never be cleared or freed.
    let mut variant = ManuallyDrop::new(PROPVARIANT::default());
    // SAFETY: writing the union fields that VT_BLOB says are in use.
    unsafe {
        let inner = &mut variant.Anonymous.Anonymous;
        inner.vt = VT_BLOB;
        inner.Anonymous.blob = BLOB {
            cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
            pBlobData: (&raw const params).cast_mut().cast(),
        };
    }
    let done = Event::new()?;
    let handler: IActivateAudioInterfaceCompletionHandler = Activated(done.0.0 as isize).into();
    // SAFETY: `params`, `variant` and `done` live until the wait below finishes.
    unsafe {
        let operation = ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&raw const *variant),
            &handler,
        )?;
        if WaitForSingleObject(done.0, 5_000) != WAIT_OBJECT_0 {
            return Err(windows_core::Error::new(windows_core::HRESULT(0x8000_000Au32 as i32), "activation timed out"));
        }
        let mut result = windows_core::HRESULT(0);
        let mut unknown = None;
        operation.GetActivateResult(&mut result, &mut unknown)?;
        result.ok()?;
        unknown.ok_or_else(|| windows_core::Error::from_hresult(windows_core::HRESULT(0x8000_4005u32 as i32)))?.cast()
    }
}

fn open(source: &Source) -> windows_core::Result<(IAudioClient, u32)> {
    let format = float_format();
    let (client, mut flags) = match source {
        Source::App { pid } => {
            (process_client(*pid, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE)?, AUDCLNT_STREAMFLAGS_LOOPBACK)
        }
        Source::System => (
            process_client(std::process::id(), PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE)?,
            AUDCLNT_STREAMFLAGS_LOOPBACK,
        ),
        Source::Input { device } => {
            let device = devices::device(device.as_deref(), devices::Direction::Input)?;
            // SAFETY: a plain COM activation.
            (unsafe { device.Activate::<IAudioClient>(CLSCTX_ALL, None)? }, 0)
        }
    };
    flags |= AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM;
    if !matches!(source, Source::App { .. } | Source::System) {
        flags |= AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
    }
    // SAFETY: the format outlives the call.
    unsafe { client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 200 * HNS_PER_MS, 0, &format, None)? };
    Ok((client, flags))
}

fn run(source: &Source, hub: &Hub, stop: &AtomicBool, started: &mpsc::Sender<Result<(), String>>) {
    let _com = Com::init();
    let setup = || -> windows_core::Result<(IAudioClient, IAudioCaptureClient, Event)> {
        let (client, _) = open(source)?;
        let event = Event::new()?;
        // SAFETY: COM calls on a client initialised above; the event lives as long as the loop.
        unsafe {
            client.SetEventHandle(event.0)?;
            let capture = client.GetService::<IAudioCaptureClient>()?;
            client.Start()?;
            Ok((client, capture, event))
        }
    };
    let (client, capture, event) = match setup() {
        Ok(parts) => {
            let _ = started.send(Ok(()));
            parts
        }
        Err(error) => {
            let _ = started.send(Err(describe(&error)));
            return;
        }
    };
    let mut samples: Vec<f32> = Vec::new();
    while !stop.load(Ordering::Acquire) {
        // SAFETY: waiting on our own event.
        if unsafe { WaitForSingleObject(event.0, 200) } != WAIT_OBJECT_0 {
            continue;
        }
        loop {
            // SAFETY: the buffer from GetBuffer is read for exactly `frames` frames, then released.
            let read = unsafe {
                let Ok(size) = capture.GetNextPacketSize() else { break };
                if size == 0 {
                    break;
                }
                let mut data = std::ptr::null_mut();
                let mut frames = 0;
                let mut flags = 0;
                if capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None).is_err() {
                    break;
                }
                let count = frames as usize * CHANNELS;
                samples.clear();
                if flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data.is_null() {
                    samples.resize(count, 0.0);
                } else {
                    samples.extend_from_slice(std::slice::from_raw_parts(data.cast::<f32>(), count));
                }
                capture.ReleaseBuffer(frames).is_ok()
            };
            hub.push(&samples);
            if !read {
                break;
            }
        }
    }
    // SAFETY: stopping a started client.
    let _ = unsafe { client.Stop() };
}

impl Capture {
    /// Starts capturing, and returns once the capture is running or has failed.
    pub fn start(source: Source, hub: Arc<Hub>) -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let (started, result) = mpsc::channel();
        let stopping = Arc::clone(&stop);
        let thread = thread::Builder::new()
            .name("capture".into())
            .spawn(move || run(&source, &hub, &stopping, &started))
            .map_err(|e| e.to_string())?;
        match result.recv() {
            Ok(Ok(())) => Ok(Self { stop, thread: Some(thread) }),
            Ok(Err(error)) => {
                let _ = thread.join();
                Err(error)
            }
            Err(_) => Err("the capture stopped unexpectedly".into()),
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
