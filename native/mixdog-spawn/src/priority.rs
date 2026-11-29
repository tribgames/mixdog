//! Below-normal priority demotion for promoted background shell jobs
//! (`src/runtime/agent/orchestrator/tools/builtin/shell-jobs.mjs:122-128`).
//!
//! Mirrors Node's `os.setPriority(pid, os.constants.priority.PRIORITY_BELOW_NORMAL)`:
//! - Windows: `SetPriorityClass(handle, BELOW_NORMAL_PRIORITY_CLASS)` on the manager-owned root
//!   handle only (never a bare PID).
//! - Unix (Linux, macOS, other Unix): `setpriority(PRIO_PROCESS, pid, 10)` while the manager's
//!   lifecycle lock pins the unreaped root PID.
//! - Opt-out: `MIXDOG_BG_PRIORITY=0`.
//! - Best-effort: never raises a process that already runs at or below below-normal priority, and
//!   never fails the job when the process has exited or refuses the change.

/// Environment variable that disables below-normal demotion when set to `"0"`.
pub const BG_PRIORITY_ENV: &str = "MIXDOG_BG_PRIORITY";

#[cfg(windows)]
pub(crate) fn demote_windows_handle(handle: std::os::windows::io::RawHandle) {
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::Threading::BELOW_NORMAL_PRIORITY_CLASS;
    use windows_sys::Win32::System::Threading::GetPriorityClass;
    use windows_sys::Win32::System::Threading::IDLE_PRIORITY_CLASS;
    use windows_sys::Win32::System::Threading::SetPriorityClass;

    if handle.is_null() {
        return;
    }
    // SAFETY: caller owns a live `WinProcess` handle; `GetPriorityClass` returns 0 on failure
    // (treated as do nothing), and `SetPriorityClass` only lowers priority above below-normal.
    unsafe {
        let h = handle as HANDLE;
        let current = GetPriorityClass(h);
        if current == 0 || current == IDLE_PRIORITY_CLASS || current == BELOW_NORMAL_PRIORITY_CLASS {
            return;
        }
        let _ = SetPriorityClass(h, BELOW_NORMAL_PRIORITY_CLASS);
    }
}

#[cfg(unix)]
pub(crate) fn demote_unix_pid(pid: u32) {
    if pid == 0 {
        return;
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        match unix_imp::current_nice(pid) {
            // Higher nice is lower priority; an unprivileged process may lower but not raise.
            Ok(current) if current >= unix_imp::BELOW_NORMAL_NICE => return,
            Ok(_) => {}
            Err(_) => return,
        }
    }
    // SAFETY: caller holds the manager's lifecycle lock with `group_pinned`, excluding reaping
    // of `pid` so the PID cannot be reused during the syscall.
    let _ = unsafe { libc::setpriority(libc::PRIO_PROCESS, pid as libc::id_t, unix_imp::BELOW_NORMAL_NICE) };
}

#[cfg(unix)]
mod unix_imp {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    use std::io;

    /// Node's `os.constants.priority.PRIORITY_BELOW_NORMAL` (`uv_os_setpriority` nice value).
    pub(super) const BELOW_NORMAL_NICE: libc::c_int = 10;

    #[cfg(target_os = "linux")]
    fn clear_errno() {
        // SAFETY: Linux thread-local errno slot.
        unsafe { *libc::__errno_location() = 0 };
    }

    #[cfg(target_os = "macos")]
    fn clear_errno() {
        // SAFETY: macOS thread-local errno slot.
        unsafe { *libc::__error() = 0 };
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(super) fn current_nice(pid: u32) -> io::Result<libc::c_int> {
        clear_errno();
        // SAFETY: `PRIO_PROCESS` with a non-zero `pid` queries that process's nice value; clearing
        // errno first distinguishes a legitimate nice value of -1 from an error.
        let nice = unsafe { libc::getpriority(libc::PRIO_PROCESS, pid as libc::id_t) };
        if nice == -1 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() != Some(0) {
                return Err(err);
            }
        }
        Ok(nice)
    }
}

/// Test-only observation and setup of OS process priority (Windows priority class, Unix nice).
#[cfg(any(test, feature = "core-test"))]
pub mod inspect {
    #[cfg(windows)]
    use windows_sys::Win32::Foundation::CloseHandle;
    #[cfg(windows)]
    use windows_sys::Win32::System::Threading::BELOW_NORMAL_PRIORITY_CLASS;
    #[cfg(windows)]
    use windows_sys::Win32::System::Threading::GetPriorityClass;
    #[cfg(windows)]
    use windows_sys::Win32::System::Threading::IDLE_PRIORITY_CLASS;
    #[cfg(windows)]
    use windows_sys::Win32::System::Threading::NORMAL_PRIORITY_CLASS;
    #[cfg(windows)]
    use windows_sys::Win32::System::Threading::OpenProcess;
    #[cfg(windows)]
    use windows_sys::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION;
    #[cfg(windows)]
    use windows_sys::Win32::System::Threading::PROCESS_SET_INFORMATION;
    #[cfg(windows)]
    use windows_sys::Win32::System::Threading::SetPriorityClass;

    /// Whether `pid` currently runs at normal priority (`NORMAL_PRIORITY_CLASS` on Windows, nice 0
    /// on Unix).
    pub fn is_normal(pid: u32) -> bool {
        #[cfg(windows)]
        {
            priority_raw(pid) == Some(NORMAL_PRIORITY_CLASS)
        }
        #[cfg(unix)]
        {
            priority_raw(pid) == Some(0)
        }
    }

    /// Whether `pid` currently runs at below-normal priority (`BELOW_NORMAL_PRIORITY_CLASS` on
    /// Windows, nice 10 on Unix).
    pub fn is_below_normal(pid: u32) -> bool {
        #[cfg(windows)]
        {
            priority_raw(pid) == Some(BELOW_NORMAL_PRIORITY_CLASS)
        }
        #[cfg(unix)]
        {
            priority_raw(pid) == Some(super::unix_imp::BELOW_NORMAL_NICE)
        }
    }

    /// Whether `pid` currently runs strictly below below-normal priority (`IDLE_PRIORITY_CLASS` on
    /// Windows, nice > 10 on Unix).
    pub fn is_lower_than_below_normal(pid: u32) -> bool {
        #[cfg(windows)]
        {
            priority_raw(pid) == Some(IDLE_PRIORITY_CLASS)
        }
        #[cfg(unix)]
        {
            priority_raw(pid).is_some_and(|nice| nice > super::unix_imp::BELOW_NORMAL_NICE)
        }
    }

    /// Raw OS priority value (`GetPriorityClass` on Windows, `getpriority` nice on Unix).
    #[cfg(windows)]
    pub fn priority_raw(pid: u32) -> Option<u32> {
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return None;
            }
            let class = GetPriorityClass(handle);
            CloseHandle(handle);
            (class != 0).then_some(class)
        }
    }

    #[cfg(unix)]
    pub fn priority_raw(pid: u32) -> Option<i32> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            super::unix_imp::current_nice(pid).ok()
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            Some(unsafe { libc::getpriority(libc::PRIO_PROCESS, pid as libc::id_t) })
        }
    }

    /// Sets `pid` to normal priority (`NORMAL_PRIORITY_CLASS` on Windows, nice 0 on Unix) so tests
    /// do not depend on the test runner's own priority.
    pub fn set_normal(pid: u32) -> bool {
        #[cfg(windows)]
        unsafe {
            let handle = OpenProcess(PROCESS_SET_INFORMATION, 0, pid);
            if handle.is_null() {
                return false;
            }
            let ok = SetPriorityClass(handle, NORMAL_PRIORITY_CLASS) != 0;
            CloseHandle(handle);
            ok
        }
        #[cfg(unix)]
        {
            if priority_raw(pid) == Some(0) {
                return true;
            }
            unsafe { libc::setpriority(libc::PRIO_PROCESS, pid as libc::id_t, 0) == 0 }
        }
    }

    /// Lowers `pid` below `BELOW_NORMAL` (`IDLE_PRIORITY_CLASS` on Windows, nice 15 on Unix) so
    /// tests can verify demotion never raises an already-lower process.
    pub fn lower_to_idle(pid: u32) -> bool {
        #[cfg(windows)]
        unsafe {
            let handle = OpenProcess(PROCESS_SET_INFORMATION, 0, pid);
            if handle.is_null() {
                return false;
            }
            let ok = SetPriorityClass(handle, IDLE_PRIORITY_CLASS) != 0;
            CloseHandle(handle);
            ok
        }
        #[cfg(unix)]
        unsafe {
            libc::setpriority(libc::PRIO_PROCESS, pid as libc::id_t, 15) == 0
        }
    }
}
