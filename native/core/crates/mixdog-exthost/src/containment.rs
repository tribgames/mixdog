//! Process containment: a Windows job object (kill-on-close) or a Unix process group around one
//! child, so ending a worker or the render browser ends everything it started (LibreOffice,
//! browser helpers). On Unix the child also leads a session of its own, which the core's warden
//! ends with the core. Termination is the OS exit; nothing here waits.
//! A child that asks to break away (an Office COM host) leaves the job and survives its worker.

use std::process::ExitStatus;

use mixdog_core_api::domain::ext::ExtExit;

/// Only the child's owner (`owner::Owner`) calls [`kill_group`](Self::kill_group), and on Unix
/// always before the leader is reaped; nothing here signals on its own, not even on drop.
pub struct Containment {
    os: os::Handle,
}

#[cfg(test)]
thread_local! {
    /// Makes the next `attach` on this thread fail, as a job that refuses the process would.
    pub(crate) static FAIL_NEXT_ATTACH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

impl Containment {
    /// Puts `child` (just spawned, from [`spawn_command`](crate::process::spawn_command)) under
    /// containment. On Windows the child was created suspended: it joins its job before it runs a
    /// single instruction and is resumed here, so nothing it starts is outside the job.
    pub fn attach(child: &tokio::process::Child) -> std::io::Result<Self> {
        #[cfg(test)]
        if FAIL_NEXT_ATTACH.with(std::cell::Cell::take) {
            return Err(std::io::Error::other("attach failed (injected by the test)"));
        }
        Ok(Self { os: os::attach(child)? })
    }

    /// Kills the child and everything in its job or group. The caller (the owner) guarantees the
    /// leader is not yet reaped, so on Unix the group id cannot belong to anyone else.
    pub(crate) fn kill_group(&self) {
        os::terminate(&self.os);
    }

    /// Windows: whether every process of the job has exited (the job's own count; `false` when it cannot be read).
    #[cfg(windows)]
    pub fn emptied(&self) -> bool {
        os::emptied(&self.os)
    }

    /// Unix: whether the leader has exited and is still unreaped (a zombie).
    #[cfg(unix)]
    pub(crate) fn exited_unreaped(&self) -> bool {
        os::exited_unreaped(&self.os)
    }
}

/// Releasing the handle signals nothing on Unix. On Windows the job is kill-on-close, an
/// OS-enforced bound by handle rather than by pid, so it carries no reuse hazard.
impl Drop for Containment {
    fn drop(&mut self) {
        os::release(&self.os);
    }
}

pub(crate) fn exit_of(status: ExitStatus) -> ExtExit {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return ExtExit::Signal(signal);
        }
    }
    ExtExit::Code(status.code().unwrap_or(-1))
}

#[cfg(windows)]
mod os {
    use std::ffi::c_void;

    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
    use windows_sys::Win32::System::JobObjects::CreateJobObjectW;
    use windows_sys::Win32::System::JobObjects::JOB_OBJECT_LIMIT_BREAKAWAY_OK;
    use windows_sys::Win32::System::JobObjects::JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    use windows_sys::Win32::System::JobObjects::JOBOBJECT_BASIC_ACCOUNTING_INFORMATION;
    use windows_sys::Win32::System::JobObjects::JOBOBJECT_EXTENDED_LIMIT_INFORMATION;
    use windows_sys::Win32::System::JobObjects::JobObjectBasicAccountingInformation;
    use windows_sys::Win32::System::JobObjects::JobObjectExtendedLimitInformation;
    use windows_sys::Win32::System::JobObjects::QueryInformationJobObject;
    use windows_sys::Win32::System::JobObjects::SetInformationJobObject;
    use windows_sys::Win32::System::JobObjects::TerminateJobObject;

    #[link(name = "ntdll")]
    unsafe extern "system" {
        /// Resumes every thread of a process created suspended (the same export mixdog-spawn resumes its children with).
        fn NtResumeProcess(process: HANDLE) -> i32;
    }

    /// The job handle as an integer so the owner is `Send + Sync`.
    pub(super) struct Handle(usize);

    pub(super) fn attach(child: &tokio::process::Child) -> std::io::Result<Handle> {
        let process = child.raw_handle().ok_or_else(|| std::io::Error::other("child already exited"))?;
        // SAFETY: plain Win32 calls on handles created here and on the live child's handle.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            // BREAKAWAY_OK: a process the worker starts with CREATE_BREAKAWAY_FROM_JOB (the Office COM hosts) is not in the job, so
            // a crash of the worker does not kill it before its EOF cleanup. Nothing else starts with that flag.
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK;
            let set = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&info).cast::<c_void>(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if set == 0 || AssignProcessToJobObject(job, process as HANDLE) == 0 {
                let error = std::io::Error::last_os_error();
                CloseHandle(job);
                return Err(error);
            }
            let status = NtResumeProcess(process as HANDLE);
            if status < 0 {
                CloseHandle(job);
                return Err(std::io::Error::other(format!("the suspended process could not be resumed (NTSTATUS 0x{status:08x})")));
            }
            Ok(Handle(job as usize))
        }
    }

    pub(super) fn terminate(handle: &Handle) {
        // SAFETY: the job handle is open until `release`.
        unsafe {
            TerminateJobObject(handle.0 as HANDLE, 1);
        }
    }

    pub(super) fn emptied(handle: &Handle) -> bool {
        // SAFETY: the job handle is open until `release`; the structure is plain data the call fills.
        unsafe {
            let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = std::mem::zeroed();
            let read = QueryInformationJobObject(
                handle.0 as HANDLE,
                JobObjectBasicAccountingInformation,
                std::ptr::from_mut(&mut info).cast::<c_void>(),
                std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                std::ptr::null_mut(),
            );
            read != 0 && info.ActiveProcesses == 0
        }
    }

    pub(super) fn release(handle: &Handle) {
        // SAFETY: called once, from `Drop`; kill-on-close ends anything left in the job.
        unsafe {
            CloseHandle(handle.0 as HANDLE);
        }
    }
}

#[cfg(unix)]
mod os {
    /// The child's process-group id (the child is its own group leader).
    pub(super) struct Handle(i32);

    pub(super) fn attach(child: &tokio::process::Child) -> std::io::Result<Handle> {
        child.id().map(|pid| Handle(pid as i32)).ok_or_else(|| std::io::Error::other("child already exited"))
    }

    pub(super) fn terminate(handle: &Handle) {
        // SAFETY: signalling the group this process created. The owner calls this only while the
        // leader is unreaped, so its pid, and the group id, cannot have been reused.
        unsafe {
            libc::killpg(handle.0, libc::SIGKILL);
        }
    }

    /// The group leader has exited and is still a zombie (`WNOWAIT` leaves it for the reap).
    pub(super) fn exited_unreaped(handle: &Handle) -> bool {
        // SAFETY: `siginfo_t` is plain data that `waitid` fills; `WNOWAIT | WNOHANG` neither
        // reaps nor blocks, and `handle.0` is our own child's pid.
        unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            let status = libc::waitid(libc::P_PID, handle.0 as libc::id_t, &mut info, libc::WEXITED | libc::WNOHANG | libc::WNOWAIT);
            #[cfg(any(target_os = "linux", target_os = "android"))]
            let pid = info.si_pid();
            #[cfg(not(any(target_os = "linux", target_os = "android")))]
            let pid = info.si_pid;
            status == 0 && pid != 0
        }
    }

    pub(super) fn release(_handle: &Handle) {}
}
