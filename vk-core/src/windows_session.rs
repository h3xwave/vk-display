//! Read-only Windows session facts. Each action still owns its eligibility.
use std::{
    mem::size_of,
    ptr::{addr_of, null_mut},
};
use windows_sys::Win32::System::{
    RemoteDesktop::{
        ProcessIdToSessionId, WTS_CONNECTSTATE_CLASS, WTS_CURRENT_SERVER_HANDLE, WTSFreeMemory,
        WTSINFOEXW, WTSQuerySessionInformationW, WTSSessionInfoEx,
    },
    Threading::GetCurrentProcessId,
};

pub fn process_session() -> Option<u32> {
    let mut session = 0;
    (unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) } != 0).then_some(session)
}

/// Activity and lock flags only; never copies user or domain names.
pub fn query(session: u32) -> Option<(WTS_CONNECTSTATE_CLASS, i32)> {
    let mut buf = null_mut();
    let mut bytes = 0;
    let ok = unsafe {
        WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            session,
            WTSSessionInfoEx,
            &mut buf,
            &mut bytes,
        )
    };
    if ok == 0 || buf.is_null() {
        return None;
    }
    let info = buf.cast::<WTSINFOEXW>();
    let result = (bytes as usize >= size_of::<WTSINFOEXW>()
        && unsafe { addr_of!((*info).Level).read_unaligned() } == 1
        && unsafe { addr_of!((*info).Data.WTSInfoExLevel1.SessionId).read_unaligned() } == session)
        .then(|| unsafe {
            (
                addr_of!((*info).Data.WTSInfoExLevel1.SessionState).read_unaligned(),
                addr_of!((*info).Data.WTSInfoExLevel1.SessionFlags).read_unaligned(),
            )
        });
    unsafe { WTSFreeMemory(buf.cast()) };
    result
}
