//! Default eRender/eConsole endpoint setting notifications, never audio streams.
use super::{
    Level, Notices, RouteIdentity, Update,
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
            IMMDevice, IMMDeviceEnumerator, IMMNotificationClient, IMMNotificationClient_Impl,
            MMDeviceEnumerator, eConsole, eRender,
        },
        System::Com::{
            CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
            CoUninitialize,
        },
    },
    core::{PCWSTR, Result, implement},
};

#[derive(Default)]
pub(super) struct Source {
    worker: Option<Worker>,
    attempted: bool,
    wanted: Notices,
}

impl Source {
    pub(super) fn stop(&mut self) {
        self.attempted = false;
        if let Some(worker) = &self.worker {
            worker.stop();
        }
    }

    pub(super) fn configure(&mut self, wanted: Notices) {
        if self.wanted != wanted {
            self.stop();
            self.wanted = wanted;
        }
    }

    pub(super) fn update(&mut self, wanted: Notices) -> Update {
        self.configure(wanted);
        if self
            .worker
            .as_ref()
            .is_some_and(|worker| worker.thread.is_finished())
        {
            self.worker = None;
        }
        if !wanted.route && !wanted.volume {
            return Update::default();
        }
        if self.worker.is_none() && !self.attempted {
            self.attempted = true;
            self.worker = Worker::start(wanted).ok();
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
    fn start(wanted: Notices) -> std::io::Result<Self> {
        let cancelled = Arc::new(AtomicBool::new(false));
        let feed = Arc::new(Feed::default());
        let (wake, rx) = mpsc::sync_channel(1);
        let signal = wake.clone();
        let output = Arc::clone(&feed);
        let stop = Arc::clone(&cancelled);
        let thread = thread::Builder::new()
            .name("vk-volume-notify".into())
            .spawn(move || {
                let _ = watch(output, stop, signal, rx, wanted);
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
    observe_route: bool,
}

#[allow(non_snake_case)]
impl IMMNotificationClient_Impl for DefaultOutput_Impl {
    fn OnDefaultDeviceChanged(
        &self,
        flow: EDataFlow,
        role: ERole,
        endpoint: &PCWSTR,
    ) -> Result<()> {
        if flow == eRender && role == eConsole {
            self.output
                .replace_endpoint(self.observe_route && endpoint.is_null());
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
    fn open(device: &IMMDevice, feed: &Arc<Feed>, era: u64) -> Option<Self> {
        let endpoint: IAudioEndpointVolume = unsafe { device.Activate(CLSCTX_ALL, None).ok()? };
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

// An opaque, worker-local equality key, never decoded or sent out as data.
fn identity(device: &IMMDevice) -> Option<Vec<u16>> {
    let key = unsafe { device.GetId().ok()? };
    if key.is_null() {
        return None;
    }
    let copy = unsafe { key.as_wide().to_vec() };
    unsafe { CoTaskMemFree(Some(key.0.cast())) };
    (!copy.is_empty()).then_some(copy)
}

fn watch(
    feed: Arc<Feed>,
    stop: Arc<AtomicBool>,
    wake: SyncSender<()>,
    rx: mpsc::Receiver<()>,
    wanted: Notices,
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
        observe_route: wanted.route,
    }
    .into();
    unsafe { devices.RegisterEndpointNotificationCallback(&callback)? };
    let watch = DeviceWatch { devices, callback };
    let mut seen = None;
    let mut binding = None;
    let mut route = RouteIdentity::default();
    while !stop.load(Ordering::Acquire) {
        let era = feed.era();
        if seen != Some(era) {
            // Unsubscribe outside the COM callback before binding the new endpoint.
            drop(binding.take());
            let current = unsafe {
                watch
                    .devices
                    .GetDefaultAudioEndpoint(eRender, eConsole)
                    .ok()
            };
            if wanted.route {
                let key = current.as_ref().and_then(identity);
                feed.observe_route(era, &mut route, key);
            }
            if wanted.volume {
                binding = current
                    .as_ref()
                    .and_then(|device| VolumeBinding::open(device, &feed, era));
            }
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
    fn route_event_callback_uses_only_the_default_render_console_and_null_means_loss() {
        let feed = Arc::new(Feed::default());
        let mut seen = 0;
        let mut route = RouteIdentity::default();
        let (wake, _rx) = mpsc::sync_channel(1);
        let device: IMMNotificationClient = DefaultOutput {
            output: Arc::clone(&feed),
            wake,
            observe_route: true,
        }
        .into();
        let present = windows::core::w!("ordinary mock endpoint");
        feed.observe_route(feed.era(), &mut route, Some(vec![1]));
        unsafe {
            device
                .OnDefaultDeviceChanged(eCapture, eConsole, present)
                .unwrap();
            device
                .OnDefaultDeviceChanged(eRender, eCommunications, present)
                .unwrap();
        }
        assert!(!feed.take(&mut seen).new_endpoint);
        unsafe { device.OnDefaultDeviceChanged(eRender, eConsole, present) }.unwrap();
        feed.observe_route(feed.era(), &mut route, Some(vec![2]));
        assert!(feed.take(&mut seen).route_changed);
        unsafe { device.OnDefaultDeviceChanged(eRender, eConsole, PCWSTR::null()) }.unwrap();
        unsafe { device.OnDefaultDeviceChanged(eRender, eConsole, present) }.unwrap();
        feed.observe_route(feed.era(), &mut route, Some(vec![3]));
        assert!(!feed.take(&mut seen).route_changed);
    }

    #[test]
    fn ordinary_callback_payload_reads_only_master_and_filters_the_default_role() {
        let feed = Arc::new(Feed::default());
        let mut seen = 0;
        let (wake, _rx) = mpsc::sync_channel(1);
        let device: IMMNotificationClient = DefaultOutput {
            output: Arc::clone(&feed),
            wake,
            observe_route: false,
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
