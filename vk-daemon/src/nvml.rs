use vk_core::monitor::Reading;

#[derive(Default)]
struct Sample {
    name: String,
    gpu_pct: Option<u32>,
    temperature: Option<u32>,
    power_mw: Option<u32>,
    memory: Option<(u64, u64)>, // used, total
}
impl Sample {
    pub fn apply(self, r: &mut Reading) -> bool {
        // Avoid combining metrics from potentially different physical GPUs.
        if !r.gpu_name.is_empty() || self.name.is_empty() {
            return false;
        }
        r.gpu_name = self.name;
        r.gpu_pct = self.gpu_pct.filter(|v| *v <= 100).map(|v| v as u8);
        r.gpu_temp = self.temperature.filter(|v| *v <= 150).map(|v| v as i16);
        r.gpu_watts = self
            .power_mw
            .filter(|v| *v <= 2_000_000)
            .map(|v| ((v + 500) / 1000) as u16);
        if let Some((u, t)) = self.memory.filter(|(u, t)| *t > 0 && u <= t) {
            r.vram_used = Some(u);
            r.vram_total = Some(t);
        }
        true
    }
}
#[cfg(windows)]
mod win {
    use super::Sample;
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
    type Name = unsafe extern "C" fn(Device, *mut c_char, c_uint) -> c_int;
    type Gpu = unsafe extern "C" fn(Device, *mut Util) -> c_int;
    type Temp = unsafe extern "C" fn(Device, c_uint, *mut c_uint) -> c_int;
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
        dev: Device,
        name: Name,
        gpu: Option<Gpu>,
        temp: Option<Temp>,
        power: Option<Power>,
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
            let mut dev = null_mut();
            if unsafe { at(0, &mut dev) } != 0 || dev.is_null() {
                unsafe {
                    stop();
                }
                return Err(io::Error::other("no visible NVIDIA GPU"));
            }
            Ok(Self {
                _lib: lib,
                stop,
                dev,
                name,
                gpu: symbol!(c"nvmlDeviceGetUtilizationRates", Gpu),
                temp: symbol!(c"nvmlDeviceGetTemperature", Temp),
                power: symbol!(c"nvmlDeviceGetPowerUsage", Power),
                vram: symbol!(c"nvmlDeviceGetMemoryInfo", Vram),
            })
        }
        pub(super) fn read(&self) -> Sample {
            let dev = self.dev;
            let mut name = [0u8; 96];
            let name =
                if unsafe { (self.name)(dev, name.as_mut_ptr().cast(), name.len() as u32) } == 0 {
                    let n = name.iter().position(|x| *x == 0).unwrap_or(name.len());
                    String::from_utf8_lossy(&name[..n])
                        .chars()
                        .filter(|c| !c.is_control())
                        .collect()
                } else {
                    String::new()
                };
            let mut util = Util::default();
            let mut temperature = 0;
            let mut power_mw = 0;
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
    pub(crate) fn apply(&self, r: &mut Reading) -> bool {
        self.read().apply(r)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_and_converts_individual_metrics() {
        let mut r = Reading::default();
        assert!(
            Sample {
                name: "GPU fixture".into(),
                gpu_pct: Some(134),
                temperature: Some(48),
                power_mw: Some(125_800),
                memory: Some((8, 16))
            }
            .apply(&mut r)
        );
        assert!(r.gpu_pct.is_none());
        assert_eq!(
            (r.gpu_temp, r.gpu_watts, r.vram_used, r.vram_total),
            (Some(48), Some(126), Some(8), Some(16))
        );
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
