//! Per-thread OS priority, set by the thread itself when it starts.
//!
//! - Windows: `SetThreadPriority` `ABOVE_NORMAL` / `NORMAL` / `BELOW_NORMAL`.
//! - Linux: per-thread `setpriority` with nice 0 for above-normal and normal, +10 for below-normal,
//!   clamped to at least the calling thread's current (inherited) nice value so a worker never asks
//!   to raise its priority above what its process inherited.
//! - macOS: QoS `user-interactive` / `default` / `utility`.

use std::io;

/// The three scheduling levels the executor table uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Priority {
    AboveNormal,
    Normal,
    BelowNormal,
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
compile_error!("mixdog-rt supports Windows, Linux and macOS only");

/// Applies `priority` to the calling thread.
pub(crate) fn set_current_thread(priority: Priority) -> io::Result<()> {
    imp::set_current_thread(priority)
}

#[cfg(windows)]
mod imp {
    use super::Priority;
    use std::io;
    use windows_sys::Win32::System::Threading::GetCurrentThread;
    use windows_sys::Win32::System::Threading::SetThreadPriority;
    use windows_sys::Win32::System::Threading::THREAD_PRIORITY_ABOVE_NORMAL;
    use windows_sys::Win32::System::Threading::THREAD_PRIORITY_BELOW_NORMAL;
    use windows_sys::Win32::System::Threading::THREAD_PRIORITY_NORMAL;

    pub(super) fn set_current_thread(priority: Priority) -> io::Result<()> {
        let level = match priority {
            Priority::AboveNormal => THREAD_PRIORITY_ABOVE_NORMAL,
            Priority::Normal => THREAD_PRIORITY_NORMAL,
            Priority::BelowNormal => THREAD_PRIORITY_BELOW_NORMAL,
        };
        // SAFETY: `GetCurrentThread` returns the calling thread's pseudo handle, valid for
        // this call; `SetThreadPriority` has no other preconditions.
        let ok = unsafe { SetThreadPriority(GetCurrentThread(), level) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::Priority;
    use std::io;

    pub(super) fn current_nice(tid: libc::id_t) -> io::Result<libc::c_int> {
        // SAFETY: `__errno_location` returns the calling thread's errno slot on Linux; clearing
        // it before `getpriority` distinguishes a legitimate nice value of -1 from an error.
        let nice = unsafe {
            *libc::__errno_location() = 0;
            libc::getpriority(libc::PRIO_PROCESS, tid)
        };
        if nice == -1 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() != Some(0) {
                return Err(err);
            }
        }
        Ok(nice)
    }

    pub(super) fn set_current_thread(priority: Priority) -> io::Result<()> {
        let desired = match priority {
            Priority::AboveNormal | Priority::Normal => 0,
            Priority::BelowNormal => 10,
        };
        // SAFETY: `gettid` takes no arguments and cannot fail.
        let tid = unsafe { libc::syscall(libc::SYS_gettid) } as libc::id_t;
        let current = current_nice(tid)?;
        // Higher nice is lower priority; never ask to raise above what this thread inherited.
        let nice = desired.max(current);
        if nice == current {
            return Ok(());
        }
        // SAFETY: plain syscall wrapper; `tid` names the calling thread, so the nice value
        // applies to this thread only (Linux keeps nice per task).
        let rc = unsafe { libc::setpriority(libc::PRIO_PROCESS, tid, nice) };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::Priority;
    use std::io;

    pub(super) fn set_current_thread(priority: Priority) -> io::Result<()> {
        let class = match priority {
            Priority::AboveNormal => libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE,
            Priority::Normal => libc::qos_class_t::QOS_CLASS_DEFAULT,
            Priority::BelowNormal => libc::qos_class_t::QOS_CLASS_UTILITY,
        };
        // SAFETY: applies a QoS class to the calling thread; no pointers are involved.
        let rc = unsafe { libc::pthread_set_qos_class_self_np(class, 0) };
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc));
        }
        Ok(())
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::io;

    use crate::Backend;
    use crate::CancellationToken;
    use crate::LaneToken;
    use crate::TaskClass;
    use crate::exec::RtConfig;

    const CHILD_ENV: &str = "MIXDOG_RT_BELOW_NORMAL_CHILD";
    const CHILD_SENTINEL: &str = "below-normal-child-ok";
    const TEST_NAME: &str = "exec::priority::tests::below_normal_process_boots_executors_and_runs_bulk_job";

    fn thread_nice() -> libc::c_int {
        // SAFETY: `gettid` takes no arguments and cannot fail.
        let tid = unsafe { libc::syscall(libc::SYS_gettid) } as libc::id_t;
        super::imp::current_nice(tid).expect("getpriority for current thread")
    }

    /// Regression for issue #414: a Linux process launched at nice 10 with RLIMIT_NICE=0
    /// (as `Pipes::start_below_normal` launches `mixdogd embedding-host`) must boot all real
    /// executors without trying to raise worker priority, stay at nice 10, and complete bulk jobs.
    #[test]
    #[allow(
        clippy::disallowed_methods,
        clippy::disallowed_types,
        reason = "test setup: spawns this test binary at nice 10 with RLIMIT_NICE=0 without mutating the parent test process"
    )]
    fn below_normal_process_boots_executors_and_runs_bulk_job() {
        use std::os::unix::process::CommandExt;
        use std::process::Command;

        if std::env::var_os(CHILD_ENV).is_none() {
            let mut command = Command::new(std::env::current_exe().expect("test binary path"));
            command.args([TEST_NAME, "--exact", "--nocapture", "--test-threads=1"]).env(CHILD_ENV, "1");
            // SAFETY: only async-signal-safe syscalls (`setrlimit`, `setpriority`) run between fork and exec.
            unsafe {
                command.pre_exec(|| {
                    let zero = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
                    if libc::setrlimit(libc::RLIMIT_NICE, &zero) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                    if libc::setpriority(libc::PRIO_PROCESS, 0, 10) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
            let output = command.output().expect("spawn below-normal child test");
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "child failed ({}):\nstdout:\n{stdout}\nstderr:\n{stderr}", output.status);
            assert!(stdout.contains(CHILD_SENTINEL), "child test did not run (missing {CHILD_SENTINEL:?}):\nstdout:\n{stdout}\nstderr:\n{stderr}");
            return;
        }

        assert_eq!(thread_nice(), 10, "child process must start at nice 10");
        // Confirm raising priority is denied under RLIMIT_NICE=0 (unless running with CAP_SYS_NICE).
        // SAFETY: `gettid` cannot fail; `setpriority` targets the calling thread.
        let raise_rc = unsafe {
            let tid = libc::syscall(libc::SYS_gettid) as libc::id_t;
            libc::setpriority(libc::PRIO_PROCESS, tid, 9)
        };
        if raise_rc == 0 {
            // SAFETY: restore nice 10 when running privileged (e.g. root with CAP_SYS_NICE).
            let rc = unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, 10) };
            assert_eq!(rc, 0, "restore nice 10: {}", io::Error::last_os_error());
        } else {
            assert_eq!(io::Error::last_os_error().kind(), io::ErrorKind::PermissionDenied);
        }

        let (executors, tokens) = crate::exec::boot(RtConfig::for_cores(2)).expect("executors boot at nice 10");
        let work = executors.handle(TaskClass::Work);
        let bulk = work
            .block_on(tokens.cpu_bulk.submit(&CancellationToken::new(), |_| (42, thread_nice())).expect("submit cpu_bulk"))
            .expect("cpu_bulk job completes");
        assert_eq!(bulk, (42, 10));

        let interactive = work
            .block_on(tokens.cpu_interactive.submit(&CancellationToken::new(), |_| thread_nice()).expect("submit cpu_interactive"))
            .expect("cpu_interactive job completes");
        assert_eq!(interactive, 10);

        let rt_c = work.block_on(crate::spawn("priority-test-rt-c", TaskClass::Control, async { thread_nice() })).expect("RT-C task");
        let rt_w = work.block_on(crate::spawn("priority-test-rt-w", TaskClass::Work, async { thread_nice() })).expect("RT-W task");
        assert_eq!((rt_c, rt_w), (10, 10));
        assert_eq!(executors.diagnostics().priority_failures, 0);
        println!("{CHILD_SENTINEL}");
    }
}
