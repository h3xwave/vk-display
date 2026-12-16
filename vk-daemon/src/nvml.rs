use vk_core::monitor::{NvmlAdapter, Reading};

fn select<'a>(
    cards: &'a [NvmlAdapter],
    complete: bool,
    configured: &str,
) -> Result<&'a NvmlAdapter, &'static str> {
    if !configured.is_empty() {
        let mut matched = cards
            .iter()
            .filter(|c| c.uuid.eq_ignore_ascii_case(configured));
        let card = matched
            .next()
            .ok_or("找不到已指定的 NVIDIA 显卡；未切到其他显卡")?;
        if matched.next().is_some() {
            return Err("检测到重复 NVIDIA 显卡 UUID；已停止采集");
        }
        return Ok(card);
    }
    match cards {
        [only] if complete => Ok(only),
        [] if complete => Err("没有检测到 NVIDIA 显卡"),
        [] => Err("无法确认 NVIDIA 设备身份或驱动访问权限"),
        _ => Err("检测到多张显卡或设备列表不完整；请选择 NVIDIA 显卡"),
    }
}

#[derive(Default)]
struct Sample {
    name: String,
    gpu_pct: Option<u32>,
    temperature: Option<u32>,
    power_mw: Option<u32>,
    clock_mhz: Option<u32>,
    memory: Option<(u64, u64)>, // used, total
}
impl Sample {
    pub fn apply(self, r: &mut Reading) -> bool {
        // Avoid combining metrics from potentially different physical GPUs.
        if !r.gpu_name.is_empty() || self.name.is_empty() {
            return false;
        }
        let usage = self.gpu_pct.filter(|v| *v <= 100).map(|v| v as u8);
        let temp = self.temperature.filter(|v| *v <= 150).map(|v| v as i16);
        let watts = self
            .power_mw
            .filter(|v| *v <= 2_000_000)
            .map(|v| ((v + 500) / 1000) as u16);
        let memory = self.memory.filter(|(u, t)| *t > 0 && u <= t);
        let clock = self.clock_mhz.filter(|v| (1..=20_000).contains(v));
        if usage.is_none() && temp.is_none() && watts.is_none() && memory.is_none() {
            return false;
        }
        for (name, value, unit) in [
            ("使用率", self.gpu_pct.map(u64::from), "%"),
            ("温度", self.temperature.map(u64::from), "°C"),
            ("功耗", self.power_mw.map(u64::from), "mW"),
            ("图形核心频率", self.clock_mhz.map(u64::from), "MHz"),
            ("已用显存", self.memory.map(|(n, _)| n), "B"),
            ("总显存", self.memory.map(|(_, n)| n), "B"),
        ] {
            if let Some(value) = value {
                r.raw("NVML 原始", &self.name, name, value, unit);
            }
        }
        r.gpu_name = self.name;
        r.gpu_pct = usage;
        r.gpu_temp = temp;
        r.gpu_watts = watts;
        r.gpu_mhz = clock;
        if let Some((u, t)) = memory {
            r.vram_used = Some(u);
            r.vram_total = Some(t);
        }
        true
    }
}
#[cfg(windows)]
mod win {
    use super::{NvmlAdapter, Sample};
    use std::{
        ffi::{OsString, c_char, c_int, c_uint, c_void},
        io,
        os::windows::ffi::{OsStrExt, OsStringExt},
        path::PathBuf,
        ptr::null_mut,
    };
    use windows_sys::Win32::{
        Foundation::{FreeLibrary, HMODULE},
        System::{
            LibraryLoader::{
                GetProcAddress, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
                LoadLibraryExW,
            },
            SystemInformation::GetSystemDirectoryW,
        },
        UI::Shell::{CSIDL_PROGRAM_FILES, SHGFP_TYPE_CURRENT, SHGetFolderPathW},
    };
    type Device = *mut c_void;
    type Init = unsafe extern "C" fn() -> c_int;
    type HandleAt = unsafe extern "C" fn(c_uint, *mut Device) -> c_int;
    type Count = unsafe extern "C" fn(*mut c_uint) -> c_int;
    type ByUuid = unsafe extern "C" fn(*const c_char, *mut Device) -> c_int;
    type Name = unsafe extern "C" fn(Device, *mut c_char, c_uint) -> c_int;
    type Gpu = unsafe extern "C" fn(Device, *mut Util) -> c_int;
    type Temp = unsafe extern "C" fn(Device, c_uint, *mut c_uint) -> c_int;
    // nvmlDeviceGetClockInfo uses NVML_CLOCK_GRAPHICS = 0 (current MHz).
    type Clock = unsafe extern "C" fn(Device, c_uint, *mut c_uint) -> c_int;
    type Power = unsafe extern "C" fn(Device, *mut c_uint) -> c_int;
    type Vram = unsafe extern "C" fn(Device, *mut Mem) -> c_int;
    #[repr(C)]
    #[derive(Default)]
    struct Util {
        gpu: c_uint,
        memory: c_uint,
    }
    #[repr(C)]
    #[derive(Default)]
    struct Mem {
        total: u64,
        free: u64,
        used: u64,
    }
    struct Library(HMODULE);
    impl Drop for Library {
        fn drop(&mut self) {
            unsafe {
                FreeLibrary(self.0);
            }
        }
    }
    pub struct Nvml {
        _lib: Library,
        stop: Init,
        at: HandleAt,
        count: Option<Count>,
        uuid: Option<Name>,
        by_uuid: Option<ByUuid>,
        name: Name,
        gpu: Option<Gpu>,
        temp: Option<Temp>,
        power: Option<Power>,
        clock: Option<Clock>,
        vram: Option<Vram>,
    }
    impl Drop for Nvml {
        fn drop(&mut self) {
            unsafe {
                (self.stop)();
            }
        }
    }
    impl Nvml {
        pub fn init() -> io::Result<Self> {
            // Official NVIDIA install locations, never search PATH or the working directory.
            let mut p = [0u16; 1024];
            let len = unsafe { GetSystemDirectoryW(p.as_mut_ptr(), p.len() as u32) } as usize;
            let system = (len > 0 && len < p.len())
                .then(|| PathBuf::from(OsString::from_wide(&p[..len])).join("nvml.dll"));
            let mut p = [0u16; 260];
            let hr = unsafe {
                SHGetFolderPathW(
                    null_mut(),
                    CSIDL_PROGRAM_FILES as i32,
                    null_mut(),
                    SHGFP_TYPE_CURRENT as u32,
                    p.as_mut_ptr(),
                )
            };
            let install = (hr >= 0).then(|| {
                let end = p.iter().position(|x| *x == 0).unwrap_or(p.len());
                PathBuf::from(OsString::from_wide(&p[..end]))
                    .join("NVIDIA Corporation/NVSMI/nvml.dll")
            });
            let mut raw = null_mut();
            for path in [system, install]
                .into_iter()
                .flatten()
                .filter(|p| p.is_absolute())
            {
                let w = path
                    .as_os_str()
                    .encode_wide()
                    .chain([0])
                    .collect::<Vec<_>>();
                raw = unsafe {
                    LoadLibraryExW(
                        w.as_ptr(),
                        null_mut(),
                        LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
                    )
                };
                if !raw.is_null() {
                    break;
                }
            }
            if raw.is_null() {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "no NVIDIA driver NVML library",
                ));
            }
            let lib = Library(raw);
            macro_rules! symbol {
                ($n:expr,$t:ty) => {
                    unsafe {
                        GetProcAddress(raw, $n.as_ptr().cast()).map(|p| {
                            std::mem::transmute::<unsafe extern "system" fn() -> isize, $t>(p)
                        })
                    }
                };
            }
            let missing = || io::Error::other("required NVML export is missing");
            let init = symbol!(c"nvmlInit_v2", Init).ok_or_else(missing)?;
            let stop = symbol!(c"nvmlShutdown", Init).ok_or_else(missing)?;
            let at = symbol!(c"nvmlDeviceGetHandleByIndex_v2", HandleAt).ok_or_else(missing)?;
            let name = symbol!(c"nvmlDeviceGetName", Name).ok_or_else(missing)?;
            if unsafe { init() } != 0 {
                return Err(io::Error::other("NVML init failed"));
            }
            Ok(Self {
                _lib: lib,
                stop,
                at,
                count: symbol!(c"nvmlDeviceGetCount_v2", Count),
                uuid: symbol!(c"nvmlDeviceGetUUID", Name),
                by_uuid: symbol!(c"nvmlDeviceGetHandleByUUID", ByUuid),
                name,
                gpu: symbol!(c"nvmlDeviceGetUtilizationRates", Gpu),
                temp: symbol!(c"nvmlDeviceGetTemperature", Temp),
                power: symbol!(c"nvmlDeviceGetPowerUsage", Power),
                clock: symbol!(c"nvmlDeviceGetClockInfo", Clock),
                vram: symbol!(c"nvmlDeviceGetMemoryInfo", Vram),
            })
        }
        fn device_at(&self, index: u32) -> Option<Device> {
            let mut out = null_mut();
            (unsafe { (self.at)(index, &mut out) } == 0 && !out.is_null()).then_some(out)
        }
        fn device_text(&self, dev: Device, f: Name) -> Option<String> {
            let mut text = [0u8; 96];
            if unsafe { f(dev, text.as_mut_ptr().cast(), text.len() as u32) } != 0 {
                return None;
            }
            let end = text.iter().position(|x| *x == 0)?;
            Some(String::from_utf8_lossy(&text[..end]).into_owned())
        }
        fn device_name(&self, dev: Device) -> String {
            self.device_text(dev, self.name)
                .unwrap_or_default()
                .chars()
                .filter(|c| !c.is_control())
                .collect()
        }
        pub fn enumerate(&self) -> (Vec<NvmlAdapter>, bool) {
            const LIMIT: u32 = 16;
            let (Some(count), Some(uuid), Some(_)) = (self.count, self.uuid, self.by_uuid) else {
                return (Vec::new(), false);
            };
            let mut total = 0;
            if unsafe { count(&mut total) } != 0 {
                return (Vec::new(), false);
            }
            let cards: Vec<_> = (0..total.min(LIMIT))
                .filter_map(|i| {
                    let dev = self.device_at(i)?;
                    let uuid = self.device_text(dev, uuid)?;
                    vk_core::config::nvml_uuid_valid(&uuid).then(|| NvmlAdapter {
                        uuid,
                        name: self.device_name(dev),
                    })
                })
                .collect();
            let complete = cards.len() == total as usize;
            (cards, complete)
        }
        pub(super) fn by_id(&self, uuid: &str) -> Option<Sample> {
            let lookup = self.by_uuid?;
            let id = std::ffi::CString::new(uuid).ok()?;
            let mut dev = null_mut();
            if unsafe { lookup(id.as_ptr(), &mut dev) } != 0 || dev.is_null() {
                return None;
            }
            // Recheck identity on the actual handle, not against enumeration order.
            let actual = self.device_text(dev, self.uuid?)?;
            actual.eq_ignore_ascii_case(uuid).then(|| self.read(dev))
        }
        fn read(&self, dev: Device) -> Sample {
            let name = self.device_name(dev);
            let mut util = Util::default();
            let mut temperature = 0;
            let mut power_mw = 0;
            let mut clock_mhz = 0;
            let mut mem = Mem::default();
            Sample {
                name,
                gpu_pct: self
                    .gpu
                    .filter(|f| unsafe { f(dev, &mut util) } == 0)
                    .map(|_| util.gpu),
                temperature: self
                    .temp
                    .filter(|f| unsafe { f(dev, 0, &mut temperature) } == 0)
                    .map(|_| temperature),
                power_mw: self
                    .power
                    .filter(|f| unsafe { f(dev, &mut power_mw) } == 0)
                    .map(|_| power_mw),
                clock_mhz: self
                    .clock
                    .filter(|f| unsafe { f(dev, 0, &mut clock_mhz) } == 0)
                    .map(|_| clock_mhz),
                memory: self
                    .vram
                    .filter(|f| unsafe { f(dev, &mut mem) } == 0)
                    .map(|_| (mem.used, mem.total)),
            }
        }
    }
}
#[cfg(windows)]
pub use win::Nvml;
#[cfg(windows)]
impl Nvml {
    pub(crate) fn read_selected(
        &self,
        cards: &[NvmlAdapter],
        complete: bool,
        selected: &str,
        r: &mut Reading,
    ) -> String {
        match select(cards, complete, selected) {
            Ok(card) if self.by_id(&card.uuid).is_some_and(|sample| sample.apply(r)) => {
                use vk_core::monitor::{ThermalChannel, ThermalOrigin, ThermalProvider};
                r.gpu_origin = Some(
                    ThermalOrigin::new(ThermalProvider::Nvml, card.uuid.to_ascii_lowercase())
                        .with_channels(
                            r.gpu_temp.is_some().then_some(ThermalChannel::Fixed),
                            r.gpu_watts.is_some().then_some(ThermalChannel::Fixed),
                        ),
                );
                "NVIDIA NVML 正在读取所选显卡".into()
            }
            Ok(_) => "NVIDIA NVML 所选显卡不可用；未切到其他显卡".into(),
            Err(e) => e.into(),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selection_uses_exact_identity_and_refuses_unproven_default() {
        let a = NvmlAdapter {
            uuid: "GPU-00112233-4455-6677-8899-AABBCCDDEEFF".into(),
            name: "same name".into(),
        };
        let b = NvmlAdapter {
            uuid: "GPU-10112233-4455-6677-8899-aabbccddeeff".into(),
            name: "same name".into(),
        };
        assert_eq!(select(std::slice::from_ref(&a), true, ""), Ok(&a));
        assert!(select(std::slice::from_ref(&a), false, "").is_err());
        assert!(select(&[a.clone(), b.clone()], true, "").is_err());
        assert_eq!(
            select(&[b.clone(), a.clone()], false, &a.uuid.to_ascii_lowercase()),
            Ok(&a)
        );
        assert!(select(std::slice::from_ref(&b), true, &a.uuid).is_err());
        assert!(select(&[a.clone(), a.clone()], true, &a.uuid).is_err());
    }
    #[test]
    fn validates_and_converts_individual_metrics() {
        let mut r = Reading::default();
        assert!(
            Sample {
                name: "GPU fixture".into(),
                gpu_pct: Some(134),
                temperature: Some(48),
                power_mw: Some(125_800),
                memory: Some((8, 16)),
                clock_mhz: Some(1750),
            }
            .apply(&mut r)
        );
        assert_eq!(r.gpu_mhz, Some(1750));
        assert!(r.gpu_pct.is_none());
        assert_eq!(
            (r.gpu_temp, r.gpu_watts, r.vram_used, r.vram_total),
            (Some(48), Some(126), Some(8), Some(16))
        );
    }
    #[test]
    fn no_valid_sensor_means_no_selected_gpu() {
        let mut r = Reading::default();
        assert!(
            !Sample {
                name: "clock without qualifying metrics".into(),
                clock_mhz: Some(1700),
                ..Default::default()
            }
            .apply(&mut r)
        );
        assert!(r.gpu_name.is_empty());
        assert_eq!(r.gpu_mhz, None);
    }

    #[test]
    fn never_merges_two_adapters() {
        let mut r = Reading {
            gpu_name: "AMD sample".into(),
            gpu_pct: Some(42),
            ..Default::default()
        };
        assert!(
            !Sample {
                name: "NVIDIA fixture".into(),
                gpu_pct: Some(16),
                ..Default::default()
            }
            .apply(&mut r)
        );
        assert_eq!(r.gpu_pct, Some(42));
        assert!(!Sample::default().apply(&mut Reading::default()));
    }
}
