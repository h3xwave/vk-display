//! Default eRender/eConsole endpoint setting notifications, never audio streams.
use super::{
    Level, Update,
    feed::{Feed, Input},
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, SyncSender},
};
use std::thread::{self, JoinHandle};
use windows::{
    Win32::{
        Foundation::PROPERTYKEY,
        Media::Audio::{
            AUDIO_VOLUME_NOTIFICATION_DATA, DEVICE_STATE, EDataFlow, ERole,
            Endpoints::{
                IAudioEndpointVolume, IAudioEndpointVolumeCallback,
                IAudioEndpointVolumeCallback_Impl,
            },
            IMMDeviceEnumerator, IMMNotificationClient, IMMNotificationClient_Impl,
            MMDeviceEnumerator, eConsole, eRender,
        },
        System::Com::{
            CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
        },
    },
    core::{PCWSTR, Result, implement},
};

#[derive(Default)]
pub(super) struct Source {
    worker: Option<Worker>,
    attempted: bool,
}

impl Source {
    pub(super) fn stop(&mut self) {
        self.attempted = false;
        if let Some(worker) = &self.worker {
            worker.stop();
        }
    }

    pub(super) fn update(&mut self, wanted: bool) -> Update {
        if !wanted {
            self.stop();
        }
        if self
            .worker
            .as_ref()
            .is_some_and(|worker| worker.thread.is_finished())
        {
            self.worker = None;
        }
        if !wanted {
            return Update::default();
        }
        if self.worker.is_none() && !self.attempted {
            self.attempted = true;
            self.worker = Worker::start().ok();
        }
        let Some(worker) = self
            .worker
            .as_mut()
            .filter(|worker| !worker.cancelled.load(Ordering::Acquire))
        else {
            return Update::default();
        };
        worker.feed.take(&mut worker.seen)
    }
}

struct Worker {
    cancelled: Arc<AtomicBool>,
    wake: SyncSender<()>,
    feed: Arc<Feed>,
    seen: u64,
    thread: JoinHandle<()>,
}

impl Worker {
    fn start() -> std::io::Result<Self> {
        let cancelled = Arc::new(AtomicBool::new(false));
        let feed = Arc::new(Feed::default());
        let (wake, rx) = mpsc::sync_channel(1);
        let signal = wake.clone();
        let output = Arc::clone(&feed);
        let stop = Arc::clone(&cancelled);
        let thread = thread::Builder::new()
            .name("vk-volume-notify".into())
            .spawn(move || {
                let _ = watch(output, stop, signal, rx);
            })?;
        Ok(Self {
            cancelled,
            wake,
            feed,
            seen: 0,
            thread,
        })
    }

    fn stop(&self) {
        if !self.cancelled.swap(true, Ordering::AcqRel) {
            let _ = self.wake.try_send(());
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        // All interfaces and callback registrations have been dropped here.
        unsafe { CoUninitialize() };
    }
}

#[implement(IMMNotificationClient)]
struct DefaultOutput {
    output: Arc<Feed>,
    wake: SyncSender<()>,
}

#[allow(non_snake_case)]
impl IMMNotificationClient_Impl for DefaultOutput_Impl {
    fn OnDefaultDeviceChanged(&self, flow: EDataFlow, role: ERole, _: &PCWSTR) -> Result<()> {
        if flow == eRender && role == eConsole {
            self.output.replace_endpoint();
            let _ = self.wake.try_send(());
        }
        Ok(())
    }
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> Result<()> {
        Ok(())
    }
    fn OnDeviceAdded(&self, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn OnDeviceRemoved(&self, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &PROPERTYKEY) -> Result<()> {
        Ok(())
    }
}

#[implement(IAudioEndpointVolumeCallback)]
struct MasterVolume(Input);

#[allow(non_snake_case)]
impl IAudioEndpointVolumeCallback_Impl for MasterVolume_Impl {
    fn OnNotify(&self, note: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> Result<()> {
        if !note.is_null() {
            // Core Audio supplies this pointer only for the call. Read
            // the two master fields; never copy the trailing channel array.
            let level = unsafe {
                Level::from_scalar(
                    std::ptr::addr_of!((*note).fMasterVolume).read(),
                    std::ptr::addr_of!((*note).bMuted).read().as_bool(),
                )
            };
            if let Some(level) = level {
                self.0.notify(level);
            }
        }
        Ok(())
    }
}

struct DeviceWatch {
    devices: IMMDeviceEnumerator,
    callback: IMMNotificationClient,
}

impl Drop for DeviceWatch {
    fn drop(&mut self) {
        let _ = unsafe {
            self.devices
                .UnregisterEndpointNotificationCallback(&self.callback)
        };
    }
}

struct VolumeBinding {
    endpoint: IAudioEndpointVolume,
    callback: IAudioEndpointVolumeCallback,
}

impl VolumeBinding {
    fn open(devices: &IMMDeviceEnumerator, feed: &Arc<Feed>, era: u64) -> Option<Self> {
        let endpoint: IAudioEndpointVolume = unsafe {
            devices
                .GetDefaultAudioEndpoint(eRender, eConsole)
                .ok()?
                .Activate(CLSCTX_ALL, None)
                .ok()?
        };
        // The first reading is a silent baseline for this endpoint/visibility run.
        let level = unsafe {
            Level::from_scalar(
                endpoint.GetMasterVolumeLevelScalar().ok()?,
                endpoint.GetMute().ok()?.as_bool(),
            )?
        };
        let callback: IAudioEndpointVolumeCallback = MasterVolume(feed.bind(era, level)?).into();
        unsafe { endpoint.RegisterControlChangeNotify(&callback) }.ok()?;
        Some(Self { endpoint, callback })
    }
}

impl Drop for VolumeBinding {
    fn drop(&mut self) {
        let _ = unsafe { self.endpoint.UnregisterControlChangeNotify(&self.callback) };
    }
}

fn watch(
    feed: Arc<Feed>,
    stop: Arc<AtomicBool>,
    wake: SyncSender<()>,
    rx: mpsc::Receiver<()>,
) -> Result<()> {
    if stop.load(Ordering::Acquire) {
        return Ok(());
    }
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok()?;
    let _com = Apartment;
    let devices: IMMDeviceEnumerator =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
    let callback: IMMNotificationClient = DefaultOutput {
        output: Arc::clone(&feed),
        wake,
    }
    .into();
    unsafe { devices.RegisterEndpointNotificationCallback(&callback)? };
    let watch = DeviceWatch { devices, callback };
    let mut seen = None;
    let mut binding = None;
    while !stop.load(Ordering::Acquire) {
        let era = feed.era();
        if seen != Some(era) {
            // Unsubscribe outside the COM callback before binding the new endpoint.
            drop(binding.take());
            binding = VolumeBinding::open(&watch.devices, &feed, era);
            seen = Some(era);
        }
        if rx.recv().is_err() {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Media::Audio::{eCapture, eCommunications};

    #[test]
    fn ordinary_callback_payload_reads_only_master_and_filters_the_default_role() {
        let feed = Arc::new(Feed::default());
        let mut seen = 0;
        let (wake, _rx) = mpsc::sync_channel(1);
        let device: IMMNotificationClient = DefaultOutput {
            output: Arc::clone(&feed),
            wake,
        }
        .into();
        let volume: IAudioEndpointVolumeCallback = MasterVolume(
            feed.bind(feed.era(), Level::from_scalar(0.40, false).unwrap())
                .unwrap(),
        )
        .into();
        // These are ordinary local COM test objects, not registered with
        // Windows. There is no default device, stream, write, or system event.
        unsafe {
            device
                .OnDefaultDeviceChanged(eCapture, eConsole, PCWSTR::null())
                .unwrap();
            device
                .OnDefaultDeviceChanged(eRender, eCommunications, PCWSTR::null())
                .unwrap();
        }
        assert!(!feed.take(&mut seen).new_endpoint);
        let mut sample = AUDIO_VOLUME_NOTIFICATION_DATA {
            fMasterVolume: 0.36,
            bMuted: windows::core::BOOL(1),
            nChannels: 1,
            afChannelVolumes: [0.72],
            ..Default::default()
        };
        unsafe { volume.OnNotify(&mut sample) }.unwrap();
        assert_eq!(feed.take(&mut seen).level, Level::from_scalar(0.36, true));
        unsafe { device.OnDefaultDeviceChanged(eRender, eConsole, PCWSTR::null()) }.unwrap();
        sample.fMasterVolume = 0.90;
        unsafe { volume.OnNotify(&mut sample) }.unwrap();
        let update = feed.take(&mut seen);
        assert!(update.new_endpoint);
        assert!(update.level.is_none());
    }
}
