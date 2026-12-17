//! Shared read-only sampler for preview and soak. Counters are cumulative CPU
//! seconds and instantaneous working set bytes, not process-wide percentages.
use std::io;

#[cfg(target_os = "linux")]
fn linux_fields(stat: &[u8]) -> io::Result<(u64, u64)> {
    // comm may contain non-UTF8 bytes, parentheses and spaces. Field 3 follows
    // the final ')'; utime, stime and RSS are fields 14, 15 and 24.
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid process stat");
    let end = stat.iter().rposition(|b| *b == b')').ok_or_else(invalid)?;
    let fields: Vec<_> = std::str::from_utf8(&stat[end + 1..])
        .map_err(|_| invalid())?
        .split_ascii_whitespace()
        .collect();
    let read = |index: usize| {
        fields
            .get(index)
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or_else(invalid)
    };
    Ok((
        read(11)?.checked_add(read(12)?).ok_or_else(invalid)?,
        read(21)?,
    ))
}

#[cfg(target_os = "linux")]
pub(crate) fn counters(pid: u32) -> io::Result<(f64, u64)> {
    let (ticks, pages) = linux_fields(&std::fs::read(format!("/proc/{pid}/stat"))?)?;
    // SAFETY: these constants are valid read-only sysconf queries.
    let (hz, size) = unsafe {
        (
            libc::sysconf(libc::_SC_CLK_TCK),
            libc::sysconf(libc::_SC_PAGESIZE),
        )
    };
    if hz <= 0 || size <= 0 {
        return Err(io::Error::other("process counter scale unavailable"));
    }
    let bytes = pages
        .checked_mul(size as u64)
        .ok_or_else(|| io::Error::other("invalid page count"))?;
    Ok((ticks as f64 / hz as f64, bytes))
}

#[cfg(windows)]
pub(crate) fn counters(pid: u32) -> io::Result<(f64, u64)> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::FILETIME,
        System::{
            ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
            Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ},
        },
    };
    let stamp =
        |time: FILETIME| (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
    let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    let mut memory = PROCESS_MEMORY_COUNTERS {
        cb: size,
        ..Default::default()
    };
    let [mut born, mut exit, mut kernel, mut user] = [FILETIME::default(); 4];
    // SAFETY: OpenProcess returns a handle owned here. Its lifetime includes
    // both queries, which write only to initialized, correctly sized structs.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, pid);
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let _owned = OwnedHandle::from_raw_handle(handle);
        if GetProcessTimes(handle, &mut born, &mut exit, &mut kernel, &mut user) == 0
            || GetProcessMemoryInfo(handle, &mut memory, size) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok((
        (stamp(kernel) + stamp(user)) as f64 / 10_000_000.0,
        memory.WorkingSetSize as u64,
    ))
}

pub(crate) fn logical_cpus() -> io::Result<u32> {
    #[cfg(target_os = "linux")]
    // SAFETY: system-wide online processors, not this container's CPU quota.
    let count = unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) };
    #[cfg(windows)]
    // SAFETY: ALL_PROCESSOR_GROUPS is the documented aggregate selector.
    let count = unsafe { windows_sys::Win32::System::Threading::GetActiveProcessorCount(u16::MAX) };
    if count > 0 {
        Ok(count as u32)
    } else {
        Err(io::Error::other("logical CPU count unavailable"))
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn release() -> io::Result<String> {
    Ok(std::fs::read_to_string("/proc/sys/kernel/osrelease")?
        .trim()
        .to_owned())
}

#[cfg(windows)]
pub(crate) fn release() -> io::Result<String> {
    use windows_sys::{
        Wdk::System::SystemServices::RtlGetVersion,
        Win32::System::SystemInformation::OSVERSIONINFOW,
    };
    let mut info = OSVERSIONINFOW {
        dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    // SAFETY: the initialized OSVERSIONINFOW advertises its exact size.
    if unsafe { RtlGetVersion(&mut info) } < 0 {
        return Err(io::Error::other("cannot identify Windows version"));
    }
    Ok(format!(
        "{}.{}.{}",
        info.dwMajorVersion, info.dwMinorVersion, info.dwBuildNumber
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_process_has_working_set() {
        let (cpu, memory) = counters(std::process::id()).unwrap();
        assert!(cpu >= 0.0 && memory > 0);
        assert!(logical_cpus().unwrap() > 0);
        assert!(!release().unwrap().is_empty());
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn parse_arbitrary_process_name() {
        let line = b"7 (has ) (spaces\xff) R 1 2 3 4 5 6 7 8 9 10 77 33 0 0 0 0 0 0 0 0 456 0 0";
        assert_eq!(linux_fields(line).unwrap(), (110, 456));
        assert!(linux_fields(b"1 (short) R").is_err());
    }
}
