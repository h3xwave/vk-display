//! Event-driven shared loopback of the default render endpoint. The worker
//! publishes only its latest bounded frequency bands, never samples or IDs.
use std::{
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use vk_core::spectrum::{Bands, Spectrum};
use windows::{
    Win32::{
        Foundation::HANDLE,
        Media::Audio::{
            AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY, AUDCLNT_BUFFERFLAGS_SILENT,
            AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
            AUDCLNT_STREAMFLAGS_LOOPBACK, IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator,
            MMDeviceEnumerator, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, eConsole, eRender,
        },
        System::Com::{
            CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
            CoUninitialize,
        },
    },
    core::GUID,
};
use windows_sys::Win32::{
    Foundation::WAIT_OBJECT_0,
    System::Threading::{
        CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
    },
};

const RETRY: Duration = Duration::from_secs(2);
const QUIET: Duration = Duration::from_millis(250);
type Latest = Arc<Mutex<Option<(Instant, Bands)>>>;

#[derive(Default)]
pub(super) struct Source {
    worker: Option<Worker>,
    retry_at: Option<Instant>,
}

impl Source {
    pub(super) fn stop(&mut self) {
        if let Some(worker) = &mut self.worker {
            worker.stop();
            if worker.thread.is_finished() {
                self.worker = None;
            }
        }
        self.retry_at = None;
    }

    pub(super) fn update(&mut self, now: Instant, wanted: bool) -> Option<Bands> {
        if !wanted {
            self.stop();
            return None;
        }
        if self
            .worker
            .as_ref()
            .is_some_and(|worker| worker.thread.is_finished())
        {
            let finished = self.worker.take().expect("finished worker");
            if !finished.stopping {
                self.retry_at = Some(now + RETRY);
            }
        }
        if self.worker.is_none() && self.retry_at.is_none_or(|retry| now >= retry) {
            self.retry_at = Some(now + RETRY);
            self.worker = Worker::start().ok();
        }
        let worker = self.worker.as_ref().filter(|worker| !worker.stopping)?;
        let (at, bands) = (*worker.latest.lock().ok()?)?;
        // WASAPI may deliver no packets when a render endpoint is quiet.
        Some(if now.saturating_duration_since(at) >= QUIET {
            Bands::default()
        } else {
            bands
        })
    }
}

struct Worker {
    cancel: Arc<OwnedHandle>,
    latest: Latest,
    thread: JoinHandle<()>,
    stopping: bool,
}

impl Worker {
    fn start() -> io::Result<Self> {
        let cancel = Arc::new(event(true)?);
        let latest = Latest::default();
        let stop = Arc::clone(&cancel);
        let output = Arc::clone(&latest);
        let thread = thread::Builder::new()
            .name("vk-output-spectrum".into())
            .spawn(move || {
                // Device/format failures only give an unavailable display.
                let _ = capture(&stop, &output);
            })?;
        Ok(Self {
            cancel,
            latest,
            thread,
            stopping: false,
        })
    }

    fn stop(&mut self) {
        if !self.stopping {
            self.stopping = true;
            // The worker owns another reference until after Wait and Stop.
            unsafe { SetEvent(self.cancel.as_raw_handle()) };
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop();
    }
}

fn event(manual_reset: bool) -> io::Result<OwnedHandle> {
    // An unnamed event local to this process; no externally named channel.
    let h = unsafe { CreateEventW(null(), i32::from(manual_reset), 0, null()) };
    if h.is_null() {
        Err(io::Error::last_os_error())
    } else {
        Ok(unsafe { OwnedHandle::from_raw_handle(h) })
    }
}

fn stopped(cancel: &OwnedHandle) -> bool {
    unsafe {
        WaitForSingleObject(cancel.as_raw_handle(), 0)
            != windows_sys::Win32::Foundation::WAIT_TIMEOUT
    }
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        // COM was initialized on this same worker and its interfaces have dropped.
        unsafe { CoUninitialize() };
    }
}

struct Mix(*mut WAVEFORMATEX);
impl Drop for Mix {
    fn drop(&mut self) {
        // GetMixFormat allocated this buffer for the calling COM client.
        unsafe { CoTaskMemFree(Some(self.0.cast())) };
    }
}

struct Running<'a>(&'a IAudioClient);
impl Drop for Running<'_> {
    fn drop(&mut self) {
        let _ = unsafe { self.0.Stop() };
    }
}

#[derive(Clone, Copy)]
enum Encoding {
    Pcm16,
    Float32,
}

#[derive(Clone, Copy)]
struct Format {
    channels: usize,
    stride: usize,
    rate: u32,
    encoding: Encoding,
}

impl Mix {
    fn format(&self) -> Option<Format> {
        // WAVEFORMATEX is packed. Only inspect the extension when it is present.
        let base = unsafe { self.0.as_ref()? };
        let channels = usize::from(base.nChannels);
        let stride = usize::from(base.nBlockAlign);
        let rate = base.nSamplesPerSec;
        let bits = base.wBitsPerSample;
        let tag = base.wFormatTag;
        let actual_tag = match tag {
            0xfffe if base.cbSize >= 22 => {
                // Standard KS subtypes are WAVE_FORMAT_* encoded in a GUID.
                const PCM: GUID = GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);
                const FLOAT: GUID = GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);
                let subtype = unsafe { (*self.0.cast::<WAVEFORMATEXTENSIBLE>()).SubFormat };
                if subtype == PCM {
                    1
                } else if subtype == FLOAT {
                    3
                } else {
                    return None;
                }
            }
            other => other,
        };
        let encoding = match (actual_tag, bits) {
            (1, 16) => Encoding::Pcm16,
            (3, 32) => Encoding::Float32,
            _ => return None,
        };
        ((1..=8).contains(&channels) && stride == channels * usize::from(bits / 8)).then_some(
            Format {
                channels,
                stride,
                rate,
                encoding,
            },
        )
    }
}

impl Format {
    fn mono(self, frame: &[u8]) -> f32 {
        let sum: f32 = match self.encoding {
            Encoding::Pcm16 => frame
                .as_chunks::<2>()
                .0
                .iter()
                .map(|sample| f32::from(i16::from_le_bytes(*sample)) / 32768.)
                .sum(),
            Encoding::Float32 => frame
                .as_chunks::<4>()
                .0
                .iter()
                .map(|sample| f32::from_le_bytes(*sample))
                .sum(),
        };
        sum / self.channels as f32
    }
}

/// Open eRender only, never an eCapture endpoint; shared-loopback mode requires
/// no driver and has no file source or destination.
fn capture(cancel: &OwnedHandle, latest: &Latest) -> Option<()> {
    if stopped(cancel) {
        return None;
    }
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
        .ok()
        .ok()?;
    let _apartment = Apartment;
    let devices: IMMDeviceEnumerator =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()? };
    let output = unsafe { devices.GetDefaultAudioEndpoint(eRender, eConsole).ok()? };
    let client: IAudioClient = unsafe { output.Activate(CLSCTX_ALL, None).ok()? };
    let mix = Mix(unsafe { client.GetMixFormat().ok()? });
    let format = mix.format()?;
    let mut spectrum = Spectrum::new(format.rate)?;
    unsafe {
        // Event-driven loopback is supported on Windows 10 1703 and later.
        client
            .Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                0,
                0,
                mix.0,
                None,
            )
            .ok()?;
    }
    let ready = event(false).ok()?;
    unsafe { client.SetEventHandle(HANDLE(ready.as_raw_handle())).ok()? };
    let reader: IAudioCaptureClient = unsafe { client.GetService().ok()? };
    if stopped(cancel) {
        return None;
    }
    unsafe { client.Start().ok()? };
    let _running = Running(&client);
    *latest.lock().ok()? = Some((Instant::now(), Bands::default()));
    let events = [cancel.as_raw_handle(), ready.as_raw_handle()];
    loop {
        let signaled = unsafe { WaitForMultipleObjects(2, events.as_ptr(), 0, INFINITE) };
        if signaled != WAIT_OBJECT_0 + 1 {
            return Some(());
        }
        let mut bands = None;
        while !stopped(cancel) && unsafe { reader.GetNextPacketSize().ok()? } != 0 {
            let mut ptr = null_mut();
            let mut frames = 0;
            let mut flags = 0;
            unsafe {
                reader
                    .GetBuffer(&mut ptr, &mut frames, &mut flags, None, None)
                    .ok()?
            };
            if frames == 0 {
                break;
            }
            if flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32 != 0 {
                spectrum.reset();
            }
            if frames > format.rate / 4 {
                spectrum.reset();
            } else if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 {
                for _ in 0..frames {
                    bands = spectrum.push(0.).or(bands);
                }
            } else if !ptr.is_null() {
                // WASAPI owns the packet until ReleaseBuffer. Its format and
                // frame count were checked and no reference leaves this block.
                let samples =
                    unsafe { std::slice::from_raw_parts(ptr, frames as usize * format.stride) };
                for frame in samples.chunks_exact(format.stride) {
                    bands = spectrum.push(format.mono(frame)).or(bands);
                }
            }
            unsafe { reader.ReleaseBuffer(frames).ok()? };
        }
        if let Some(bands) = bands
            && !stopped(cancel)
        {
            *latest.lock().ok()? = Some((Instant::now(), bands));
        }
    }
}
