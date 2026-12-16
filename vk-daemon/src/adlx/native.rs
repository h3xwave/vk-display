// Minimal bindings adapted from AMD's separate MIT Rust bindings
// (Samples/rust/amd-adlx, 32b5a740d42295c5dfe9026b9f52683da0f3af91).
// Copyright (c) 2021-2025 Advanced Micro Devices, Inc.
// See THIRD_PARTY/amd-adlx-rust-MIT.txt. Slots are checked by evidence/adlx_abi.c.

use super::{Sample, select};
use std::{
    ffi::{CStr, c_char, c_void},
    ptr::{NonNull, null_mut},
};
#[cfg(windows)]
use vk_core::monitor::{Reading, ThermalChannel, ThermalOrigin, ThermalProvider};
#[cfg(windows)]
use windows_sys::Win32::{
    Foundation::{FreeLibrary, HMODULE},
    System::{
        LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
        SystemInformation::GetSystemDirectoryW,
    },
};

#[repr(C)]
struct Interface {
    vtable: *const *const c_void,
}
type Ptr = *mut Interface;
type ResultCode = i32;
type Release = unsafe extern "system" fn(Ptr) -> i32;
type Out<T> = unsafe extern "system" fn(Ptr, *mut T) -> ResultCode;
type GpuOut = unsafe extern "system" fn(Ptr, Ptr, *mut Ptr) -> ResultCode;
type ListBound = unsafe extern "system" fn(Ptr) -> u32;
type ListAt = unsafe extern "system" fn(Ptr, u32, *mut Ptr) -> ResultCode;
#[cfg(windows)]
type Terminate = unsafe extern "C" fn() -> ResultCode;
#[cfg(windows)]
type Query = unsafe extern "C" fn(*mut u64) -> ResultCode;
#[cfg(windows)]
type Initialize = unsafe extern "C" fn(u64, *mut Ptr) -> ResultCode;
#[cfg(windows)]
type Initialize2 = unsafe extern "C" fn(u64, *mut Ptr, *mut *mut c_void) -> ResultCode;

// Version of the independent Rust binding, not the 2.0 version of the header checkout.
#[cfg(windows)]
const BINDING_VERSION: u64 = (1 << 48) | (5 << 32) | 124;
#[cfg(windows)]
const V1: u64 = 1 << 48;

const RELEASE: usize = 1;
const SYSTEM_GPUS: usize = 1;
const SYSTEM_PERF: usize = 9;
const LIST_SIZE: usize = 3;
const LIST_BEGIN: usize = 5;
const LIST_END: usize = 6;
const LIST_AT_GPU: usize = 11;
const GPU_NAME: usize = 7;
const GPU_VRAM_TOTAL: usize = 11;
const GPU_UNIQUE_ID: usize = 18;
const PERF_CURRENT: usize = 18;
const PERF_SUPPORT: usize = 21;
const SUPPORT_USAGE: usize = 3;
const SUPPORT_TEMP: usize = 6;
const SUPPORT_POWER: usize = 8;
const SUPPORT_BOARD: usize = 9;
const SUPPORT_VRAM: usize = 11;
const METRIC_USAGE: usize = 4;
const METRIC_TEMP: usize = 7;
const METRIC_POWER: usize = 9;
const METRIC_BOARD: usize = 10;
const METRIC_VRAM: usize = 12;

fn success(code: ResultCode) -> bool {
    matches!(code, 0..=2)
}

#[cfg(windows)]
struct Dll(HMODULE);
#[cfg(windows)]
impl Dll {
    fn open() -> Option<Self> {
        let dll_name = if cfg!(target_pointer_width = "64") {
            "amdadlx64.dll"
        } else {
            "amdadlx32.dll"
        };
        let mut system_dir = [0u16; 1024];
        let len = unsafe { GetSystemDirectoryW(system_dir.as_mut_ptr(), system_dir.len() as u32) }
            as usize;
        if len == 0 || len >= system_dir.len() {
            return None;
        }
        let name: Vec<u16> = system_dir[..len]
            .iter()
            .copied()
            .chain([b'\\' as u16])
            .chain(dll_name.encode_utf16())
            .chain([0])
            .collect();
        // Never use PATH, the current directory or the portable app directory.
        let handle =
            unsafe { LoadLibraryExW(name.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
        (!handle.is_null()).then(|| Self(handle))
    }
    // The caller supplies the exact published prototype for this export.
    unsafe fn export<T: Copy>(&self, name: &CStr) -> Option<T> {
        let proc = unsafe { GetProcAddress(self.0, name.as_ptr().cast()) }?;
        assert_eq!(std::mem::size_of::<T>(), std::mem::size_of_val(&proc));
        Some(unsafe { std::mem::transmute_copy(&proc) })
    }
}
#[cfg(windows)]
impl Drop for Dll {
    fn drop(&mut self) {
        unsafe {
            FreeLibrary(self.0);
        }
    }
}

// slot must be in the checked C interface and T must match its prototype.
unsafe fn slot<T: Copy>(ptr: NonNull<Interface>, index: usize) -> Option<T> {
    let table = unsafe { ptr.as_ref().vtable };
    if table.is_null() {
        return None;
    }
    let entry = unsafe { *table.add(index) };
    if entry.is_null() {
        return None;
    }
    assert_eq!(std::mem::size_of::<T>(), std::mem::size_of_val(&entry));
    Some(unsafe { std::mem::transmute_copy(&entry) })
}

unsafe fn value<T: Default>(ptr: NonNull<Interface>, index: usize) -> Option<T> {
    let f = unsafe { slot::<Out<T>>(ptr, index) }?;
    let mut out = T::default();
    success(unsafe { f(ptr.as_ptr(), &mut out) }).then_some(out)
}

struct Ref(NonNull<Interface>);
impl Ref {
    fn from_result(code: ResultCode, ptr: Ptr) -> Option<Self> {
        if success(code) {
            NonNull::new(ptr).map(Self)
        } else {
            None
        }
    }
}
impl Drop for Ref {
    fn drop(&mut self) {
        if let Some(release) = unsafe { slot::<Release>(self.0, RELEASE) } {
            unsafe {
                release(self.0.as_ptr());
            }
        }
    }
}

unsafe fn gpu_output(perf: NonNull<Interface>, index: usize, gpu: &Ref) -> Option<Ref> {
    let f = unsafe { slot::<GpuOut>(perf, index) }?;
    let mut result = null_mut();
    Ref::from_result(
        unsafe { f(perf.as_ptr(), gpu.0.as_ptr(), &mut result) },
        result,
    )
}

#[cfg(windows)]
struct Cache {
    target: Option<i32>,
    at: std::time::Instant,
    name: String,
    sample: Option<Sample>,
    device_id: Option<i32>,
    status: String,
}

#[cfg(windows)]
pub struct Adlx {
    _dll: Dll,
    system: NonNull<Interface>,
    terminate: Terminate,
    cache: Option<Cache>,
}

#[cfg(windows)]
impl Adlx {
    pub fn open() -> Result<Self, String> {
        let dll = Dll::open().ok_or("系统目录没有可加载的 AMD ADLX 驱动库")?;
        let query =
            unsafe { dll.export::<Query>(c"ADLXQueryFullVersion") }.ok_or("ADLX 版本入口缺失")?;
        let terminate =
            unsafe { dll.export::<Terminate>(c"ADLXTerminate") }.ok_or("ADLX 终止入口缺失")?;
        let mut version = 0;
        if !success(unsafe { query(&mut version) }) || version < V1 {
            return Err("ADLX 驱动版本不可用".into());
        }
        let mut system = null_mut();
        let requested = version.min(BINDING_VERSION);
        let code = if let Some(init) = unsafe { dll.export::<Initialize2>(c"ADLXInitialize2") } {
            let mut mapping = null_mut();
            unsafe { init(requested, &mut system, &mut mapping) }
        } else {
            let init = unsafe { dll.export::<Initialize>(c"ADLXInitialize") }
                .ok_or("ADLX 初始化入口缺失")?;
            unsafe { init(requested, &mut system) }
        };
        if !success(code) {
            return Err(format!("AMD ADLX 初始化失败，代码 {code}"));
        }
        let Some(system) = NonNull::new(system) else {
            unsafe {
                terminate();
            }
            return Err("ADLX 未返回系统接口".into());
        };
        Ok(Self {
            _dll: dll,
            system,
            terminate,
            cache: None,
        })
    }

    pub fn read_into(&mut self, target: Option<i32>, reading: &mut Reading) -> String {
        use std::time::{Duration, Instant};
        if self
            .cache
            .as_ref()
            .is_none_or(|c| target != c.target || c.at.elapsed() >= Duration::from_secs(2))
        {
            self.cache = Some(match unsafe { sample_system(self.system, target) } {
                Ok((name, sample, id)) => Cache {
                    target,
                    at: Instant::now(),
                    name,
                    sample: Some(sample),
                    device_id: Some(id),
                    status: format!("AMD ADLX GPU ID：{id}"),
                },
                Err(status) => Cache {
                    target,
                    at: Instant::now(),
                    name: String::new(),
                    sample: None,
                    device_id: None,
                    status,
                },
            });
        }
        let c = self.cache.as_ref().expect("refreshed");
        if let Some(sample) = &c.sample
            && !sample.apply(&c.name, reading)
        {
            return "该 AMD 显卡暂未提供有效读数".into();
        }
        reading.gpu_origin = c.device_id.zip(c.sample.as_ref()).map(|(id, sample)| {
            ThermalOrigin::new(ThermalProvider::Adlx, id.to_string()).with_channels(
                reading.gpu_temp.is_some().then_some(ThermalChannel::Fixed),
                sample.selected_power().map(|(_, channel)| channel),
            )
        });
        c.status.clone()
    }
}

// system must be the borrowed IADLXSystem of an initialized, live session.
unsafe fn sample_system(
    system: NonNull<Interface>,
    target: Option<i32>,
) -> Result<(String, Sample, i32), String> {
    // System is owned by initialized ADLX; every returned list/device/metrics interface
    // is independently ref-counted and drops before the session is terminated.
    let list = unsafe { system_ref(system, SYSTEM_GPUS) }.ok_or("无法读取 ADLX 显卡列表")?;
    let (begin, end, size, at) = unsafe {
        let get = |index| slot::<ListBound>(list.0, index);
        let args = (
            get(LIST_BEGIN),
            get(LIST_END),
            get(LIST_SIZE),
            slot::<ListAt>(list.0, LIST_AT_GPU),
        );
        match args {
            (Some(b), Some(e), Some(s), Some(a)) => (
                b(list.0.as_ptr()),
                e(list.0.as_ptr()),
                s(list.0.as_ptr()),
                a,
            ),
            _ => return Err("ADLX 列表接口不完整".into()),
        }
    };
    if end.checked_sub(begin) != Some(size) || size > 32 {
        return Err("ADLX 显卡列表不完整或超出范围".into());
    }
    let mut ids = Vec::with_capacity(size as usize);
    let mut gpus = Vec::with_capacity(size as usize);
    for location in begin..end {
        let mut gpu = null_mut();
        let call = unsafe { at(list.0.as_ptr(), location, &mut gpu) };
        let gpu = Ref::from_result(call, gpu).ok_or("无法读取 ADLX 显卡接口")?;
        let id = unsafe { value::<i32>(gpu.0, GPU_UNIQUE_ID) }.ok_or("ADLX 显卡 ID 不可用")?;
        ids.push(id);
        gpus.push(gpu);
    }
    let index = select(&ids, target)?;
    let gpu = &gpus[index];
    let id = ids[index];
    let raw = unsafe { value::<*const c_char>(gpu.0, GPU_NAME) }.filter(|p| !p.is_null());
    let name = raw
        .map(|p| {
            unsafe { CStr::from_ptr(p) }
                .to_string_lossy()
                .chars()
                .filter(|c| !c.is_control())
                .take(100)
                .collect::<String>()
        })
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("AMD GPU {id}"));
    let total_mib = unsafe { value::<u32>(gpu.0, GPU_VRAM_TOTAL) };
    let perf = unsafe { system_ref(system, SYSTEM_PERF) }.ok_or("ADLX 性能监控接口不可用")?;
    let support =
        unsafe { gpu_output(perf.0, PERF_SUPPORT, gpu) }.ok_or("无法核对 AMD 指标支持")?;
    let metrics =
        unsafe { gpu_output(perf.0, PERF_CURRENT, gpu) }.ok_or("AMD 当前性能读数不可用")?;
    let supports = |index| unsafe { value::<u8>(support.0, index) }.is_some_and(|v| v == 1);
    let metric = |cap, index| {
        supports(cap)
            .then(|| unsafe { value::<f64>(metrics.0, index) })
            .flatten()
    };
    let board_power = metric(SUPPORT_BOARD, METRIC_BOARD);
    let gpu_power = if board_power.is_some_and(|p| (0.0..=3000.0).contains(&p)) {
        None
    } else {
        metric(SUPPORT_POWER, METRIC_POWER)
    };
    Ok((
        name,
        Sample {
            load: metric(SUPPORT_USAGE, METRIC_USAGE),
            temperature: metric(SUPPORT_TEMP, METRIC_TEMP),
            board_power,
            gpu_power,
            used_mib: supports(SUPPORT_VRAM)
                .then(|| unsafe { value::<i32>(metrics.0, METRIC_VRAM) })
                .flatten(),
            total_mib,
        },
        id,
    ))
}

unsafe fn system_ref(system: NonNull<Interface>, index: usize) -> Option<Ref> {
    let call = unsafe { slot::<Out<Ptr>>(system, index) }?;
    let mut out = null_mut();
    Ref::from_result(unsafe { call(system.as_ptr(), &mut out) }, out)
}

#[cfg(windows)]
impl Drop for Adlx {
    fn drop(&mut self) {
        unsafe {
            (self.terminate)();
        }
        // _dll is dropped after termination.
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use std::cell::Cell;
    use vk_core::monitor::Reading;

    #[repr(C)]
    struct Fake {
        base: Interface,
        first: Cell<Ptr>,
        second: Cell<Ptr>,
        argument_seen: Cell<Ptr>,
        releases: Cell<u32>,
        id: i32,
    }

    impl Fake {
        fn new(vtable: &[*const c_void], id: i32) -> Self {
            Self {
                base: Interface {
                    vtable: vtable.as_ptr(),
                },
                first: Cell::new(null_mut()),
                second: Cell::new(null_mut()),
                argument_seen: Cell::new(null_mut()),
                releases: Cell::new(0),
                id,
            }
        }
        fn ptr(&mut self) -> Ptr {
            (self as *mut Self).cast()
        }
    }

    unsafe fn fake<'a>(p: Ptr) -> &'a Fake {
        unsafe { &*p.cast::<Fake>() }
    }
    unsafe extern "system" fn release(p: Ptr) -> i32 {
        let c = &unsafe { fake(p) }.releases;
        c.set(c.get() + 1);
        0
    }
    unsafe extern "system" fn first(p: Ptr, out: *mut Ptr) -> i32 {
        unsafe { out.write(fake(p).first.get()) };
        0
    }
    unsafe extern "system" fn second(p: Ptr, out: *mut Ptr) -> i32 {
        unsafe { out.write(fake(p).second.get()) };
        0
    }
    unsafe extern "system" fn at(p: Ptr, index: u32, out: *mut Ptr) -> i32 {
        match index {
            0 => unsafe { first(p, out) },
            1 => unsafe { second(p, out) },
            _ => 3,
        }
    }
    unsafe extern "system" fn perf_current(p: Ptr, gpu: Ptr, out: *mut Ptr) -> i32 {
        unsafe {
            assert_eq!(gpu, fake(p).argument_seen.get());
            first(p, out)
        }
    }
    unsafe extern "system" fn perf_support(p: Ptr, gpu: Ptr, out: *mut Ptr) -> i32 {
        unsafe {
            fake(p).argument_seen.set(gpu);
            second(p, out)
        }
    }
    unsafe extern "system" fn zero(_: Ptr) -> u32 {
        0
    }
    unsafe extern "system" fn two(_: Ptr) -> u32 {
        2
    }
    unsafe extern "system" fn id(p: Ptr, out: *mut i32) -> i32 {
        unsafe { out.write(fake(p).id) };
        0
    }
    unsafe extern "system" fn name(_: Ptr, out: *mut *const c_char) -> i32 {
        unsafe { out.write(c"Radeon test".as_ptr()) };
        0
    }
    unsafe extern "system" fn capacity(_: Ptr, out: *mut u32) -> i32 {
        unsafe { out.write(8192) };
        0
    }
    unsafe extern "system" fn used(_: Ptr, out: *mut i32) -> i32 {
        unsafe { out.write(1024) };
        0
    }
    unsafe extern "system" fn yes(_: Ptr, out: *mut u8) -> i32 {
        unsafe { out.write(1) };
        0
    }
    unsafe extern "system" fn load(_: Ptr, out: *mut f64) -> i32 {
        unsafe { out.write(57.) };
        0
    }

    #[test]
    fn fake_vtables_select_one_gpu_and_release_every_acquired_interface() {
        let mut system_v = [std::ptr::null(); 10];
        system_v[SYSTEM_GPUS] = first as *const c_void;
        system_v[SYSTEM_PERF] = second as *const c_void;
        let mut list_v = [std::ptr::null(); 12];
        list_v[RELEASE] = release as *const c_void;
        list_v[LIST_BEGIN] = zero as *const c_void;
        list_v[LIST_END] = two as *const c_void;
        list_v[LIST_SIZE] = two as *const c_void;
        list_v[LIST_AT_GPU] = at as *const c_void;
        let mut gpu_v = [std::ptr::null(); 19];
        gpu_v[RELEASE] = release as *const c_void;
        gpu_v[GPU_UNIQUE_ID] = id as *const c_void;
        gpu_v[GPU_NAME] = name as *const c_void;
        gpu_v[GPU_VRAM_TOTAL] = capacity as *const c_void;
        let mut perf_v = [std::ptr::null(); 22];
        perf_v[RELEASE] = release as *const c_void;
        perf_v[PERF_CURRENT] = perf_current as *const c_void;
        perf_v[PERF_SUPPORT] = perf_support as *const c_void;
        let mut support_v = [std::ptr::null(); 12];
        support_v[RELEASE] = release as *const c_void;
        support_v[SUPPORT_USAGE] = yes as *const c_void;
        support_v[SUPPORT_VRAM] = yes as *const c_void;
        let mut metric_v = [std::ptr::null(); 13];
        metric_v[RELEASE] = release as *const c_void;
        metric_v[METRIC_USAGE] = load as *const c_void;
        metric_v[METRIC_VRAM] = used as *const c_void;
        let mut system = Fake::new(&system_v, 0);
        let mut list = Fake::new(&list_v, 0);
        let mut gpu1 = Fake::new(&gpu_v, 17);
        let mut gpu2 = Fake::new(&gpu_v, 35);
        let mut perf = Fake::new(&perf_v, 0);
        let mut metrics = Fake::new(&metric_v, 0);
        let mut support = Fake::new(&support_v, 0);
        system.first.set(list.ptr());
        system.second.set(perf.ptr());
        list.first.set(gpu1.ptr());
        list.second.set(gpu2.ptr());
        perf.first.set(metrics.ptr());
        perf.second.set(support.ptr());
        let p = NonNull::new(system.ptr()).unwrap();
        assert!(unsafe { sample_system(p, None) }.is_err());
        assert!(perf.argument_seen.get().is_null());
        let (name, sample, id) = unsafe { sample_system(p, Some(35)) }.unwrap();
        assert_eq!(id, 35);
        assert_eq!(name, "Radeon test");
        assert_eq!(perf.argument_seen.get(), gpu2.ptr());
        let mut r = Reading::default();
        assert!(sample.apply(&name, &mut r));
        assert_eq!(
            (r.gpu_pct, r.gpu_temp, r.vram_used, r.vram_total),
            (Some(57), None, Some(1 << 30), Some(8 << 30))
        );
        assert_eq!(
            [
                list.releases.get(),
                gpu1.releases.get(),
                gpu2.releases.get()
            ],
            [2, 2, 2]
        );
        assert_eq!(
            [
                perf.releases.get(),
                support.releases.get(),
                metrics.releases.get()
            ],
            [1, 1, 1]
        );
        assert_eq!(system.releases.get(), 0);
    }
}
