//! The operating system's side of [`crate::tree`]: the process table, signals, exit events and
//! time. Linux reads `/proc` and waits on pidfds; macOS reads libproc. Other Unix platforms have
//! no process table adapter here, so a tree's survivors are not tracked there (see
//! [`TRACKING`]); nothing substitutes a process-group probe for the table.

use std::io;
use std::time::Duration;

#[cfg(target_os = "linux")]
pub(crate) use sys::reads_terminal;

use crate::tree::Clock;
use crate::tree::Identity;
use crate::tree::Reader;
use crate::tree::Row;
use crate::tree::Signal;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use crate::tree::Signalled;
use crate::tree::Signals;
use crate::tree::Table;

/// Whether this platform has a process table adapter, and so tracks survivors.
pub(crate) const TRACKING: bool = cfg!(any(target_os = "linux", target_os = "macos"));

pub(crate) struct TokioClock;

impl Clock for TokioClock {
    async fn sleep(&self, duration: Duration) {
        tokio::time::sleep(duration).await;
    }
}

pub(crate) struct OsSignals;

impl OsSignals {
    fn send(target: libc::pid_t, signal: Signal) -> bool {
        let raw = match signal {
            Signal::Probe => 0,
            Signal::Term => libc::SIGTERM,
            Signal::Kill => libc::SIGKILL,
        };
        let sent = unsafe { libc::kill(target, raw) } == 0;
        // `groupAlive` / `isAlive`: a refusal means something is there, only ESRCH means nothing is.
        sent || (signal == Signal::Probe && io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH))
    }
}

impl Signals for OsSignals {
    fn group(&self, pgid: u32, signal: Signal) -> bool {
        Self::send(-(pgid as libc::pid_t), signal)
    }

    fn process(&self, pid: u32, signal: Signal) -> bool {
        Self::send(pid as libc::pid_t, signal)
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn kill_identified(&self, target: &Identity) -> Signalled {
        sys::signal_identified(target, libc::SIGKILL)
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn term_identified(&self, target: &Identity) -> Signalled {
        sys::signal_identified(target, libc::SIGTERM)
    }

    async fn exited(&self, watched: &[Identity]) -> bool {
        sys::exited(watched).await
    }
}

pub(crate) struct OsReader;

/// What a read of one pid shows: a process the kernel will not let us inspect is there, which is not
/// the same as no process.
fn row_of(pid: u32) -> io::Result<Row> {
    match sys::proc_of(pid) {
        Ok(Some(proc)) => Ok(Row::Readable(proc)),
        Ok(None) => Ok(Row::Absent),
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => Ok(Row::Unreadable),
        Err(error) => Err(error),
    }
}

/// `signal` to `target` where no process handle can carry it: sent only once its row, read right before, shows the
/// process that was seen, as a cancel's kill is revalidated. What is left is the moment between the read and the signal:
/// the process would have to end and its pid go to a new one in it.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn signal_checked(target: &Identity, signal: libc::c_int) -> Signalled {
    if let Err(unseen) = still_seen(target) {
        return unseen;
    }
    if unsafe { libc::kill(target.pid as libc::pid_t, signal) } == 0 { Signalled::Sent } else { undelivered(&io::Error::last_os_error()) }
}

/// Whether `target`'s row, read now, shows the process that was seen; else what a signal to it comes to.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn still_seen(target: &Identity) -> Result<(), Signalled> {
    match row_of(target.pid) {
        Ok(Row::Readable(proc)) if proc.token == target.token => Ok(()),
        Ok(Row::Readable(_) | Row::Absent) => Err(Signalled::Gone),
        Ok(Row::Unreadable) | Err(_) => Err(Signalled::NotNow),
    }
}

/// A signal the kernel did not deliver: to a process that has ended, or that is not ours to signal, nothing is left to
/// send; any other refusal may pass.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn undelivered(error: &io::Error) -> Signalled {
    match error.raw_os_error() {
        Some(libc::ESRCH | libc::EPERM) => Signalled::Gone,
        _ => Signalled::NotNow,
    }
}

/// The file `pid` runs; `None` when the system does not tell.
pub(crate) fn image(pid: u32) -> Option<std::path::PathBuf> {
    sys::image(pid)
}

impl OsReader {
    /// The start token of `pid`, `None` unless a live process with a readable row has it.
    pub(crate) fn identity(pid: u32) -> Option<String> {
        match row_of(pid) {
            Ok(Row::Readable(proc)) => Some(proc.token),
            _ => None,
        }
    }
}

impl Reader for OsReader {
    fn table(&self) -> io::Result<Table> {
        sys::table()
    }

    fn row(&self, pid: u32) -> io::Result<Row> {
        row_of(pid)
    }
}

#[cfg(target_os = "linux")]
mod sys {
    use std::io;
    use std::os::fd::AsRawFd;
    use std::os::fd::FromRawFd;
    use std::os::fd::OwnedFd;
    use std::sync::Arc;
    use std::sync::OnceLock;

    use crate::tree::Identity;
    use crate::tree::Proc;
    use crate::tree::Signalled;
    use crate::tree::Table;

    /// `/proc/<pid>/stat` of a live (not zombie) process; `None` once there is no such process.
    pub(super) fn proc_of(pid: u32) -> io::Result<Option<Proc>> {
        let path = format!("/proc/{pid}/stat");
        let stat = match std::fs::read(&path) {
            Ok(stat) => stat,
            Err(error) if error.kind() == io::ErrorKind::NotFound || error.raw_os_error() == Some(libc::ESRCH) => {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let unreadable = || io::Error::new(io::ErrorKind::InvalidData, format!("{path} is not a process stat"));
        // The command name may hold spaces, parentheses and bytes that are not UTF-8 (a process names itself): the fields
        // follow the last ')', and are ASCII.
        let close = stat.iter().rposition(|&byte| byte == b')').ok_or_else(unreadable)?;
        let rest = stat.get(close + 2..).and_then(|rest| std::str::from_utf8(rest).ok()).ok_or_else(unreadable)?;
        let mut fields = rest.split(' ');
        let state = fields.next().ok_or_else(unreadable)?;
        let ppid = fields.next().ok_or_else(unreadable)?.parse().map_err(|_| unreadable())?;
        let pgid = fields.next().ok_or_else(unreadable)?.parse().map_err(|_| unreadable())?;
        // Fields 4..19 (session ... itrealvalue) follow the group; the 20th is the start time.
        let token = fields.nth(16).ok_or_else(unreadable)?.to_owned();
        let name = stat.iter().position(|&byte| byte == b'(').and_then(|open| stat.get(open + 1..close)).unwrap_or_default();
        let name = String::from_utf8_lossy(name).into_owned();
        Ok((state != "Z" && state != "X").then_some(Proc { pid, ppid, pgid, token, name }))
    }

    pub(super) fn image(pid: u32) -> Option<std::path::PathBuf> {
        std::fs::read_link(format!("/proc/{pid}/exe")).ok()
    }

    pub(super) fn table() -> io::Result<Table> {
        let mut pids = Vec::new();
        for entry in std::fs::read_dir("/proc")? {
            if let Some(pid) = entry?.file_name().to_str().and_then(|name| name.parse::<u32>().ok()) {
                pids.push(pid);
            }
        }
        Table::scan(pids, super::row_of)
    }

    /// Whether a process of `group` blocks in a read of a terminal: `/proc/<pid>/syscall` names the call and its descriptor, for
    /// what we may trace.
    pub(crate) fn reads_terminal(group: u32) -> bool {
        let Ok(entries) = std::fs::read_dir("/proc") else { return false };
        let pids = entries.flatten().filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok());
        pids.filter(|&pid| matches!(proc_of(pid), Ok(Some(proc)) if proc.pgid == group)).any(|pid| {
            let call = std::fs::read_to_string(format!("/proc/{pid}/syscall")).unwrap_or_default();
            let mut words = call.split(' ');
            words.next().and_then(|call| call.parse().ok()) == Some(libc::SYS_read)
                && words
                    .next()
                    .and_then(|fd| u32::from_str_radix(fd.trim_start_matches("0x"), 16).ok())
                    .and_then(|fd| std::fs::read_link(format!("/proc/{pid}/fd/{fd}")).ok())
                    .is_some_and(|file| file.starts_with("/dev/pts") || file == std::path::Path::new("/dev/tty"))
        })
    }

    fn pidfd_open(pid: u32) -> Result<OwnedFd, i32> {
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, 0) };
        if fd < 0 {
            return Err(io::Error::last_os_error().raw_os_error().unwrap_or(0));
        }
        Ok(unsafe { OwnedFd::from_raw_fd(fd as i32) })
    }

    pub(super) fn signal_identified(target: &Identity, signal: libc::c_int) -> Signalled {
        match pidfd_supported() {
            Some(true) => {}
            Some(false) => return super::signal_checked(target, signal),
            // A probe that may succeed later proves nothing about the kernel: this one signal is not sent, rather than
            // sent to a bare pid.
            None => return Signalled::NotNow,
        }
        let fd = match pidfd_open(target.pid) {
            Ok(fd) => fd,
            Err(libc::ESRCH) => return Signalled::Gone,
            Err(_) => return Signalled::NotNow,
        };
        if let Err(unseen) = super::still_seen(target) {
            return unseen;
        }
        // A recycled numeric PID cannot redirect this signal after the check.
        if unsafe { libc::syscall(libc::SYS_pidfd_send_signal, fd.as_raw_fd(), signal, std::ptr::null::<libc::siginfo_t>(), 0) } == 0 {
            Signalled::Sent
        } else {
            super::undelivered(&io::Error::last_os_error())
        }
    }

    /// Whether the kernel has pidfds, from a pidfd of this process: kept once the kernel has answered. `None` while the open
    /// fails for a reason that may pass (no descriptor or memory free), which is not kept.
    fn pidfd_supported() -> Option<bool> {
        static SUPPORTED: OnceLock<bool> = OnceLock::new();
        if let Some(&supported) = SUPPORTED.get() {
            return Some(supported);
        }
        let supported = match pidfd_open(std::process::id()) {
            Ok(_) => true,
            // No such call, no anonymous inode file system to make the descriptor in, or a filter that refuses the call.
            Err(libc::ENOSYS | libc::ENODEV | libc::EPERM) => false,
            Err(_) => return None,
        };
        Some(*SUPPORTED.get_or_init(|| supported))
    }

    /// Wakes the blocked waiter when the future that started it is dropped.
    struct Cancel(Arc<OwnedFd>);

    impl Drop for Cancel {
        fn drop(&mut self) {
            let one = 1u64.to_ne_bytes();
            unsafe { libc::write(self.0.as_raw_fd(), one.as_ptr().cast(), one.len()) };
        }
    }

    /// Completes with `true` when one of `watched` has ended; `false` at once when it cannot wait
    /// (no pidfd, no thread, no descriptor): never "ended" for a wait that did not happen.
    pub(super) async fn exited(watched: &[Identity]) -> bool {
        if pidfd_supported() != Some(true) {
            return false;
        }
        let raw = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC) };
        if raw < 0 {
            return false;
        }
        let cancel = Arc::new(unsafe { OwnedFd::from_raw_fd(raw) });
        let (done, finished) = tokio::sync::oneshot::channel();
        let waiter_fd = Arc::clone(&cancel);
        let watched = watched.to_vec();
        let spawned = std::thread::Builder::new().name("exit-wait".to_owned()).spawn(move || {
            let _ = done.send(block_until_exit(&watched, waiter_fd.as_raw_fd()));
        });
        if spawned.is_err() {
            return false;
        }
        let _wake_on_drop = Cancel(cancel);
        finished.await.unwrap_or(false)
    }

    fn block_until_exit(watched: &[Identity], cancel: i32) -> bool {
        let mut fds = vec![libc::pollfd { fd: cancel, events: libc::POLLIN, revents: 0 }];
        let mut open: Vec<OwnedFd> = Vec::new();
        for identity in watched {
            let fd = match pidfd_open(identity.pid) {
                Ok(fd) => fd,
                // Already gone.
                Err(libc::ESRCH) => return true,
                Err(_) => return false,
            };
            // Opened by pid, so it must still be the process that was seen. A row that cannot be read says
            // nothing: no wait, the caller looks again.
            match super::still_seen(identity) {
                Ok(()) => {}
                Err(Signalled::Gone) => return true,
                Err(_) => return false,
            }
            fds.push(libc::pollfd { fd: fd.as_raw_fd(), events: libc::POLLIN, revents: 0 });
            open.push(fd);
        }
        loop {
            let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, -1) };
            if ready < 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return ready > 0 && fds[1..].iter().any(|fd| fd.revents != 0);
        }
    }
}

#[cfg(target_os = "macos")]
mod sys {
    use std::io;

    use crate::tree::Identity;
    use crate::tree::Proc;
    use crate::tree::Signalled;
    use crate::tree::Table;

    /// `SZOMB` of `sys/proc.h`: a process that ended and awaits its reaper.
    const SZOMB: u32 = 5;

    /// `PROC_PIDUNIQIDENTIFIERINFO` of `sys/proc_info_private.h` (libc does not export it).
    const PROC_PIDUNIQIDENTIFIERINFO: libc::c_int = 17;

    /// `struct proc_uniqidentifierinfo` of `sys/proc_info_private.h`; the fields not read are its layout.
    #[repr(C)]
    #[derive(Clone, Copy)]
    #[allow(dead_code)]
    struct UniqueIdInfo {
        uuid: [u8; 16],
        unique_id: u64,
        parent_unique_id: u64,
        id_version: i32,
        orig_ppid_version: i32,
        reserved: [u64; 2],
    }

    /// There is no pidfd: an exit is found by looking again.
    pub(super) async fn exited(_watched: &[Identity]) -> bool {
        false
    }

    /// There is no process handle a signal can be sent through.
    pub(super) fn signal_identified(target: &Identity, signal: libc::c_int) -> Signalled {
        super::signal_checked(target, signal)
    }

    /// One `proc_pidinfo` flavor of `pid` into `T`, a plain C struct of that flavor's size; `None` once there is no such process.
    fn pid_info<T: Copy>(pid: u32, flavor: libc::c_int) -> io::Result<Option<T>> {
        // SAFETY: `T` is a C struct of integers, for which all-zero bytes are a valid value.
        let mut info: T = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<T>() as libc::c_int;
        let got = unsafe { libc::proc_pidinfo(pid as libc::c_int, flavor, 0, (&mut info as *mut T).cast(), size) };
        if got <= 0 {
            let error = io::Error::last_os_error();
            return match error.raw_os_error() {
                Some(libc::ESRCH) => Ok(None),
                _ => Err(error),
            };
        }
        if got != size {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "a short process info"));
        }
        Ok(Some(info))
    }

    /// libproc's view of a live (not zombie) process; `None` once there is no such process. A
    /// process the kernel does not let us inspect exists: that is a `PermissionDenied` error, never `None`.
    ///
    /// Both flavors read here are open to every user (xnu's `proc_pidinfo` reads them with `NO_CHECK_SAME_USER`). The full BSD info
    /// (`PROC_PIDTBSDINFO`) is refused for another user's process, so every process of root or a system account was unreadable to a
    /// user's core, every table was incomplete, and no tree was ever seen gone. The token is the kernel's unique id of the process,
    /// never reused within a boot; it is read before and after the row, so a pid taken over between the reads is read again.
    pub(super) fn proc_of(pid: u32) -> io::Result<Option<Proc>> {
        loop {
            let Some(before) = pid_info::<UniqueIdInfo>(pid, PROC_PIDUNIQIDENTIFIERINFO)? else {
                return Ok(None);
            };
            let Some(info) = pid_info::<libc::proc_bsdshortinfo>(pid, libc::PROC_PIDT_SHORTBSDINFO)? else {
                return Ok(None);
            };
            if info.pbsi_status == SZOMB {
                return Ok(None);
            }
            let Some(after) = pid_info::<UniqueIdInfo>(pid, PROC_PIDUNIQIDENTIFIERINFO)? else {
                return Ok(None);
            };
            if after.unique_id == before.unique_id {
                let name: Vec<u8> = info.pbsi_comm.iter().map(|&byte| byte as u8).take_while(|&byte| byte != 0).collect();
                let name = String::from_utf8_lossy(&name).into_owned();
                return Ok(Some(Proc { pid, ppid: info.pbsi_ppid, pgid: info.pbsi_pgid, token: before.unique_id.to_string(), name }));
            }
        }
    }

    pub(super) fn image(pid: u32) -> Option<std::path::PathBuf> {
        let mut path = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        // SAFETY: the call writes at most the buffer's length and answers how much it wrote.
        let len = unsafe { libc::proc_pidpath(pid as libc::c_int, path.as_mut_ptr().cast(), path.len() as u32) };
        let path = path.get(..usize::try_from(len).ok().filter(|len| *len > 0)?)?;
        Some(std::path::PathBuf::from(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(path)))
    }

    pub(super) fn table() -> io::Result<Table> {
        let wanted = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
        if wanted <= 0 {
            return Err(io::Error::last_os_error());
        }
        // Room for processes that started since the count.
        let mut pids = vec![0 as libc::pid_t; wanted as usize + 64];
        let bytes = (pids.len() * std::mem::size_of::<libc::pid_t>()) as libc::c_int;
        let got = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
        if got <= 0 {
            return Err(io::Error::last_os_error());
        }
        if got as usize >= pids.len() {
            return Err(io::Error::other("process listing reached its capacity"));
        }
        pids.truncate(got as usize);
        Table::scan(pids.into_iter().filter(|&pid| pid > 0).map(|pid| pid as u32), super::row_of)
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod sys {
    use std::io;

    use crate::tree::Identity;
    use crate::tree::Proc;
    use crate::tree::Table;

    pub(super) fn proc_of(_pid: u32) -> io::Result<Option<Proc>> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "no process table adapter on this platform"))
    }

    pub(super) fn image(_pid: u32) -> Option<std::path::PathBuf> {
        None
    }

    pub(super) fn table() -> io::Result<Table> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "no process table adapter on this platform"))
    }

    pub(super) async fn exited(_watched: &[Identity]) -> bool {
        false
    }
}
