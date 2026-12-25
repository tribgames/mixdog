//! What the processes of a running command use: CPU time and bytes read and written, by the system's own accounting (a job
//! object on Windows, `/proc` on Linux, `proc_pid_rusage` on macOS). Two readings tell a silent command that works from one
//! that waits.

#![allow(clippy::disallowed_methods, reason = "a reading runs as a lane job (ExecRuntime::read_activity)")]

use std::sync::Arc;

/// The share of one core, in percent, from which a command works: the timers and file watchers of an idle server stay below.
const WORK_CPU_PERCENT: u64 = 2;
/// The bytes a minute from which a command that hardly computes works (a copy, a download).
const WORK_BYTES_PER_MINUTE: u64 = 1024 * 1024;

/// What a command's processes used since it started.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct TreeUse {
    pub cpu_us: u64,
    pub io_bytes: u64,
}

impl TreeUse {
    /// Whether the use since `before`, of which `span_ms` passed, is work and not an idle program's background noise.
    pub fn worked_since(self, before: Self, span_ms: u64) -> bool {
        let cpu_us = self.cpu_us.saturating_sub(before.cpu_us);
        let io_bytes = self.io_bytes.saturating_sub(before.io_bytes);
        span_ms > 0 && (cpu_us >= span_ms * 10 * WORK_CPU_PERCENT || io_bytes >= (span_ms * WORK_BYTES_PER_MINUTE).div_ceil(60_000))
    }
}

/// The reader of one command's process tree.
pub trait TreeActivity: Send + Sync {
    /// Blocking; `None` when the system does not say.
    fn used(&self) -> Option<TreeUse>;
}

/// The reader of the tree of `pid`, a command that just started; `None` where its tree cannot be followed.
pub(super) fn tree_activity(pid: u32) -> Option<Arc<dyn TreeActivity>> {
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    return Some(Arc::new(sys::Tree::of(pid)?));
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = pid;
        None
    }
}

/// One process of the table: its parent and its session.
#[cfg(any(target_os = "linux", target_os = "macos", test))]
#[derive(Clone, Copy)]
struct Row {
    pid: u32,
    ppid: u32,
    session: u32,
}

/// The processes of the command `root` leads a session for: that session, and the descendants that left it.
#[cfg(any(target_os = "linux", target_os = "macos", test))]
fn members(root: u32, rows: &[Row]) -> std::collections::HashSet<u32> {
    let mut found = std::collections::HashSet::new();
    loop {
        let before = found.len();
        found.extend(rows.iter().filter(|row| row.pid == root || row.session == root || found.contains(&row.ppid)).map(|row| row.pid).collect::<Vec<_>>());
        if found.len() == before {
            return found;
        }
    }
}

#[cfg(windows)]
mod sys {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
    use windows_sys::Win32::System::JobObjects::CreateJobObjectW;
    use windows_sys::Win32::System::JobObjects::JOBOBJECT_BASIC_AND_IO_ACCOUNTING_INFORMATION;
    use windows_sys::Win32::System::JobObjects::JobObjectBasicAndIoAccountingInformation;
    use windows_sys::Win32::System::JobObjects::QueryInformationJobObject;
    use windows_sys::Win32::System::Threading::OpenProcess;
    use windows_sys::Win32::System::Threading::PROCESS_SET_QUOTA;
    use windows_sys::Win32::System::Threading::PROCESS_TERMINATE;

    use super::TreeUse;

    struct Owned(HANDLE);

    // SAFETY: a kernel handle may be used from any thread.
    unsafe impl Send for Owned {}
    // SAFETY: as above; every call made with it is thread-safe.
    unsafe impl Sync for Owned {}

    impl Drop for Owned {
        fn drop(&mut self) {
            // SAFETY: the handle is open and owned here.
            unsafe { CloseHandle(self.0) };
        }
    }

    /// A job without limits, nested in the one the process layer ends the command by (which keeps its handle to itself): it
    /// only counts, ended processes included, and its close ends nothing.
    pub(super) struct Tree(Owned);

    impl Tree {
        pub(super) fn of(pid: u32) -> Option<Self> {
            // SAFETY: null arguments are the documented ones for an unnamed job with default security.
            let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if job.is_null() {
                return None;
            }
            let job = Owned(job);
            // SAFETY: takes no pointers; a null result is checked.
            let process = unsafe { OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid) };
            if process.is_null() {
                return None;
            }
            let process = Owned(process);
            // SAFETY: both handles are open.
            (unsafe { AssignProcessToJobObject(job.0, process.0) } != 0).then_some(Self(job))
        }
    }

    impl super::TreeActivity for Tree {
        fn used(&self) -> Option<TreeUse> {
            let mut info = JOBOBJECT_BASIC_AND_IO_ACCOUNTING_INFORMATION::default();
            // SAFETY: `info` is the structure this class fills, passed with its size.
            let read = unsafe {
                QueryInformationJobObject(
                    self.0.0,
                    JobObjectBasicAndIoAccountingInformation,
                    std::ptr::addr_of_mut!(info).cast(),
                    std::mem::size_of::<JOBOBJECT_BASIC_AND_IO_ACCOUNTING_INFORMATION>() as u32,
                    std::ptr::null_mut(),
                )
            };
            // Times are in 100 ns.
            (read != 0).then(|| TreeUse {
                cpu_us: (info.BasicInfo.TotalUserTime + info.BasicInfo.TotalKernelTime).unsigned_abs() / 10,
                io_bytes: info.IoInfo.ReadTransferCount.saturating_add(info.IoInfo.WriteTransferCount),
            })
        }
    }
}

#[cfg(target_os = "linux")]
mod sys {
    use super::Row;
    use super::TreeUse;

    pub(super) struct Tree(u32);

    impl Tree {
        #[allow(clippy::unnecessary_wraps, reason = "one signature on every system")]
        pub(super) fn of(pid: u32) -> Option<Self> {
            Some(Self(pid))
        }
    }

    /// `/proc/<pid>/stat`: the process's row, and the clock ticks it and the children it waited for used.
    fn stat(pid: u32) -> Option<(Row, u64)> {
        let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
        // The command name may hold spaces and parentheses; the fields follow the last ')', from the third (state) on.
        let close = stat.iter().rposition(|&byte| byte == b')')?;
        let fields: Vec<&str> = std::str::from_utf8(stat.get(close + 2..)?).ok()?.split(' ').collect();
        let field = |number: usize| fields.get(number - 3)?.parse::<u64>().ok();
        let ticks = field(14)? + field(15)? + field(16)? + field(17)?;
        Some((Row { pid, ppid: u32::try_from(field(4)?).ok()?, session: u32::try_from(field(6)?).ok()? }, ticks))
    }

    /// The bytes `/proc/<pid>/io` says reached storage.
    fn io_bytes(pid: u32) -> u64 {
        let io = std::fs::read_to_string(format!("/proc/{pid}/io")).unwrap_or_default();
        io.lines().filter_map(|line| line.strip_prefix("read_bytes: ").or_else(|| line.strip_prefix("write_bytes: "))?.parse::<u64>().ok()).sum()
    }

    impl super::TreeActivity for Tree {
        fn used(&self) -> Option<TreeUse> {
            let pids = std::fs::read_dir("/proc").ok()?.flatten().filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok());
            let table: Vec<(Row, u64)> = pids.filter_map(stat).collect();
            let members = super::members(self.0, &table.iter().map(|(row, _)| *row).collect::<Vec<_>>());
            if members.is_empty() {
                return None;
            }
            // SAFETY: takes no pointers.
            let per_second = u64::try_from(unsafe { libc::sysconf(libc::_SC_CLK_TCK) }).ok().filter(|ticks| *ticks > 0)?;
            let ticks: u64 = table.iter().filter(|(row, _)| members.contains(&row.pid)).map(|(_, ticks)| ticks).sum();
            Some(TreeUse { cpu_us: ticks * 1_000_000 / per_second, io_bytes: members.iter().map(|pid| io_bytes(*pid)).sum() })
        }
    }
}

#[cfg(target_os = "macos")]
mod sys {
    use super::Row;
    use super::TreeUse;

    pub(super) struct Tree(u32);

    impl Tree {
        #[allow(clippy::unnecessary_wraps, reason = "one signature on every system")]
        pub(super) fn of(pid: u32) -> Option<Self> {
            Some(Self(pid))
        }
    }

    fn row(pid: libc::pid_t) -> Option<Row> {
        // SAFETY: a C struct of integers, for which all-zero bytes are a valid value.
        let mut info: libc::proc_bsdshortinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::proc_bsdshortinfo>() as libc::c_int;
        // SAFETY: `info` is the structure this flavor fills, passed with its size.
        let got = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDT_SHORTBSDINFO, 0, (&raw mut info).cast(), size) };
        // SAFETY: takes no pointers; a refusal is -1, which no session has.
        let session = unsafe { libc::getsid(pid) };
        (got == size).then(|| Row { pid: pid as u32, ppid: info.pbsi_ppid, session: u32::try_from(session).unwrap_or(0) })
    }

    /// Nanoseconds a unit of the machine's clock, as a fraction.
    #[allow(deprecated, reason = "the one binding of it the workspace has")]
    fn clock_units() -> Option<(u32, u32)> {
        let mut clock = libc::mach_timebase_info { numer: 0, denom: 0 };
        // SAFETY: `clock` is the structure the call fills.
        let read = unsafe { libc::mach_timebase_info(&raw mut clock) };
        (read == 0 && clock.denom != 0).then_some((clock.numer, clock.denom))
    }

    /// `pid`'s use and that of the children it waited for: CPU time in the units of the machine's clock, and disk bytes.
    fn usage(pid: u32) -> Option<(u64, u64)> {
        // SAFETY: a C struct of integers, for which all-zero bytes are a valid value.
        let mut info: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
        // SAFETY: `info` is the structure this flavor fills.
        let read = unsafe { libc::proc_pid_rusage(pid as libc::c_int, libc::RUSAGE_INFO_V2, (&raw mut info).cast()) };
        (read == 0).then(|| {
            (
                info.ri_user_time + info.ri_system_time + info.ri_child_user_time + info.ri_child_system_time,
                info.ri_diskio_bytesread + info.ri_diskio_byteswritten,
            )
        })
    }

    impl super::TreeActivity for Tree {
        fn used(&self) -> Option<TreeUse> {
            // SAFETY: a null buffer asks for the count.
            let wanted = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
            // Room for processes that started since the count.
            let mut pids: Vec<libc::pid_t> = vec![0; usize::try_from(wanted).ok()? + 64];
            // SAFETY: the buffer is passed with its size in bytes.
            let got = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), std::mem::size_of_val(pids.as_slice()) as libc::c_int) };
            pids.truncate(usize::try_from(got).ok()?);
            let rows: Vec<Row> = pids.into_iter().filter(|pid| *pid > 0).filter_map(row).collect();
            let used: Vec<(u64, u64)> = super::members(self.0, &rows).into_iter().filter_map(usage).collect();
            if used.is_empty() {
                return None;
            }
            let (numer, denom) = clock_units()?;
            let units: u64 = used.iter().map(|(cpu, _)| cpu).sum();
            Some(TreeUse {
                cpu_us: (u128::from(units) * u128::from(numer) / u128::from(denom) / 1_000) as u64,
                io_bytes: used.iter().map(|(_, bytes)| bytes).sum(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_is_a_share_of_a_core_or_a_stream_of_bytes() {
        let used = |cpu_ms: u64, io_bytes: u64| TreeUse { cpu_us: cpu_ms * 1_000, io_bytes };
        let before = used(5_000, 1_000);
        let after = |cpu_ms: u64, io: u64| used(5_000 + cpu_ms, 1_000 + io).worked_since(before, 600_000);
        assert!(after(12_000, 0) && !after(11_999, 0), "2% of ten minutes");
        assert!(after(0, 10 << 20) && !after(0, (10 << 20) - 1), "1 MiB a minute");
        assert!(!before.worked_since(before, 0) && !used(0, 0).worked_since(before, 1), "no time passed, or a process that ended took its share along");
    }

    #[test]
    fn a_tree_is_its_session_and_the_descendants_that_left_it() {
        let row = |pid, ppid, session| Row { pid, ppid, session };
        // 13 left the session, 14 is its child; 15's parent ended; 20 and 21 are someone else's.
        let rows = [row(14, 13, 13), row(13, 11, 13), row(10, 1, 10), row(11, 10, 10), row(15, 1, 10), row(20, 1, 20), row(21, 20, 20)];
        let mut found: Vec<u32> = members(10, &rows).into_iter().collect();
        found.sort_unstable();
        assert_eq!(found, [10, 11, 13, 14, 15]);
        assert!(members(99, &rows).is_empty());
    }
}
