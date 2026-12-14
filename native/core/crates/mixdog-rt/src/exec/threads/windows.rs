use std::time::Duration;

use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::System::Threading::GetThreadTimes;
use windows_sys::Win32::System::Threading::OpenThread;
use windows_sys::Win32::System::Threading::THREAD_QUERY_LIMITED_INFORMATION;

/// A handle of the thread, open until the last reader lets it go: a handle closed under a reader could name another
/// object by then.
pub(super) struct CpuClock(usize);

pub(super) fn current() -> (Option<u64>, CpuClock) {
    let id = unsafe { GetCurrentThreadId() };
    let handle = unsafe { OpenThread(THREAD_QUERY_LIMITED_INFORMATION, 0, id) };
    (Some(u64::from(id)), CpuClock(handle as usize))
}

impl CpuClock {
    pub(super) fn read(&self) -> Option<Duration> {
        if self.0 == 0 {
            return None;
        }
        let (mut created, mut exited, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
        let ok = unsafe { GetThreadTimes(self.0 as HANDLE, &mut created, &mut exited, &mut kernel, &mut user) };
        let ticks = |time: FILETIME| (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
        (ok != 0).then(|| Duration::from_nanos(ticks(kernel).saturating_add(ticks(user)).saturating_mul(100)))
    }
}

impl Drop for CpuClock {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { CloseHandle(self.0 as HANDLE) };
        }
    }
}
