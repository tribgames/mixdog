//! Commands that go on after this process: `mixdog exec` ends with its answer, and a server its model left running answers on.
//!
//! Two things tie a command to the process that started it: it is ended with it (its Windows job, or the warden), and it
//! writes to pipes only that process reads, so its next line of output would fail once they closed.
//! [`SetAside::hand_over`] gives each pipe to a program of the system that reads it to nowhere and ends with the last process
//! that can write to it, then unties the command in one step, before which everything still ends with this process.
//!
//! A daemon lets go of less: what a command that ended left running ([`crate::LocalProcessManager::keep_leftovers`]). Its
//! shutdown gives the pipes of that to the same programs ([`drain_left`]). A daemon that is killed or crashes gives them to
//! nobody: what it left runs on, and fails at its next line to such a pipe.

use std::io;
use std::io::Read;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;

use crate::contain::Containment;
use crate::contain::Seen;

#[cfg(unix)]
use std::os::fd::AsRawFd as AsRaw;
#[cfg(unix)]
use std::os::fd::OwnedFd as Owned;
#[cfg(windows)]
use std::os::windows::io::AsRawHandle as AsRaw;
#[cfg(windows)]
use std::os::windows::io::OwnedHandle as Owned;

/// The folders this program's installation and its runtimes run from. What runs from them never outlives this process: it would
/// block the next update of the files it runs from.
#[derive(Debug)]
pub(crate) struct OwnFolders(pub(crate) Vec<PathBuf>);

impl OwnFolders {
    /// Compared as the system resolves both now: a runtime's folder may be made after this list, and either may be named
    /// through a link or in another case.
    #[allow(clippy::disallowed_methods, reason = "runs on a process's waiter thread or on a blocking thread of the shutdown")]
    pub(crate) fn hold(&self, image: &Path) -> bool {
        let resolved = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let image = resolved(image);
        self.0.iter().any(|folder| image.starts_with(resolved(folder)))
    }
}

/// The output a reader thread reads, for as long as it reads it.
pub(crate) struct Tap(Mutex<Option<usize>>);

struct Tapped<R> {
    tap: Arc<Tap>,
    reader: R,
}

impl<R: Read> Read for Tapped<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.reader.read(buf)
    }
}

impl<R> Drop for Tapped<R> {
    /// Runs before `reader` closes, so [`Tap::take`] never copies a descriptor that names something else by then.
    fn drop(&mut self) {
        *self.tap.0.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

impl Tap {
    /// `reader` as a reader thread takes it, and its tap.
    pub(crate) fn on<R: Read + AsRaw + Send + 'static>(reader: R) -> (Box<dyn Read + Send>, Arc<Self>) {
        #[cfg(unix)]
        let raw = reader.as_raw_fd() as usize;
        #[cfg(windows)]
        let raw = reader.as_raw_handle() as usize;
        let tap = Arc::new(Self(Mutex::new(Some(raw))));
        (Box::new(Tapped { tap: Arc::clone(&tap), reader }), tap)
    }

    /// Whether its reader is not done with it and nobody was given it: something may still write to it.
    pub(crate) fn is_open(&self) -> bool {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).is_some()
    }

    /// The output once more, to one caller; `None` from then on, and once its reader is done with it.
    fn take(&self) -> io::Result<Option<Owned>> {
        let mut open = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(raw) = *open else { return Ok(None) };
        // SAFETY: the reader clears the tap, under this lock, before it closes what `raw` names.
        #[cfg(unix)]
        let borrowed = unsafe { std::os::fd::BorrowedFd::borrow_raw(raw as i32) };
        // SAFETY: as above.
        #[cfg(windows)]
        let borrowed = unsafe { std::os::windows::io::BorrowedHandle::borrow_raw(raw as std::os::windows::io::RawHandle) };
        let copy = borrowed.try_clone_to_owned()?;
        *open = None;
        Ok(Some(copy))
    }
}

/// Why a command cannot be set aside.
#[derive(Debug, PartialEq, Eq)]
pub enum Tied {
    /// It ended, or is being ended.
    Ending,
    /// It runs in a Windows pseudo-console, whose host ends its programs with this process.
    Console,
}

/// A command its manager let go of ([`crate::LocalProcessManager::set_aside`]). It ends with this process unless
/// [`Self::hand_over`] lets it go on.
pub struct SetAside {
    pub(crate) root: u32,
    pub(crate) containment: Arc<Containment>,
    pub(crate) taps: Vec<Arc<Tap>>,
}

impl SetAside {
    /// The command's own process, or those it left when it ended; none once nothing of it runs. Reads the process table on Unix.
    pub fn pids(&self) -> Vec<u32> {
        let left = Containment::left(&[Some(Arc::clone(&self.containment))]);
        let gone = left.iter().all(|(seen, _)| *seen == Seen::Gone);
        let pids: Vec<u32> = left.into_iter().flat_map(|(_, named)| named).map(|(pid, _)| pid).collect();
        if !gone && (pids.is_empty() || pids.contains(&self.root)) { vec![self.root] } else { pids }
    }

    /// Lets the command go on after this process. `record` is given its processes, as [`still_run`] takes them, while it is still
    /// tied. After an error it is as it was, to be ended ([`Self::end`]).
    pub fn hand_over(&self, record: impl FnOnce(&str) -> io::Result<()>) -> io::Result<()> {
        let mut drains = Vec::new();
        for tap in &self.taps {
            drains.extend(drain(&self.containment, tap)?);
        }
        record(&sys::processes(self, &drains))?;
        sys::untie(self)
    }

    /// Ends the command and what it started; `true` when nothing is left.
    pub async fn end(&self) -> bool {
        self.containment.cancel().await
    }
}

/// Starts the program that reads `tap`'s output on after this process; `None` when nothing writes to it any more.
fn drain(containment: &Containment, tap: &Tap) -> io::Result<Option<u32>> {
    tap.take()?.map_or(Ok(None), |output| sys::drain(containment, output))
}

/// [`SetAside::hand_over`]'s first step for what a finished command left. One that fails leaves that output to end with this
/// process, as what writes to it goes on either way.
pub(crate) fn drain_left(containment: &Containment, taps: &[Arc<Tap>]) {
    for error in taps.iter().filter_map(|tap| drain(containment, tap).err()) {
        let _ = writeln!(io::stderr(), "[mixdog-spawn] the output of what a command left running ends with this process: {error}");
    }
}

/// This process, as [`still_run`] takes it; empty when its start token cannot be read.
pub fn this_process() -> String {
    let own = std::process::id();
    if sys::token(own).is_some() { line(own) } else { String::new() }
}

/// The user this process runs as.
#[cfg(unix)]
pub fn user() -> u32 {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() }
}

/// Whether any process of `recorded` still runs, or on Unix anything of the session it leads. Each is a line of its pid and its
/// start token, which tells it from a later process of that pid. `true` too for a record that is empty or not whole lines.
pub fn still_run(recorded: &str) -> bool {
    let process = |line: &'_ str| line.split_once(' ').and_then(|(pid, token)| Some((pid.parse().ok()?, token.to_owned())));
    let processes: Option<Vec<(u32, String)>> = recorded.strip_suffix('\n').and_then(|lines| lines.split('\n').map(process).collect());
    processes.is_none_or(|processes| sys::still_run(processes.iter().map(|(pid, token)| (*pid, token.as_str()))))
}

fn line(pid: u32) -> String {
    format!("{pid} {}\n", sys::token(pid).unwrap_or_default())
}

/// Keeps what this process inherited beyond its standard streams from every process it starts. A command that goes on after
/// this process would hold, for as long as it runs, a pipe the caller waits on. The other systems' starts pass nothing on.
#[cfg(target_os = "linux")]
pub fn keep_inherited_descriptors() {
    const CLOSE_RANGE_CLOEXEC: libc::c_uint = 1 << 2;
    // SAFETY: marks descriptors of this process; no memory is involved.
    if unsafe { libc::syscall(libc::SYS_close_range, 3 as libc::c_uint, libc::c_uint::MAX, CLOSE_RANGE_CLOEXEC) } == 0 {
        return;
    }
    // Before Linux 5.11.
    let Ok(open) = std::fs::read_dir("/proc/self/fd") else { return };
    for fd in open.filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<i32>().ok()).filter(|fd| *fd > 2) {
        // SAFETY: as above; one closed meanwhile answers an error.
        unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod sys {
    use std::os::unix::process::CommandExt;
    use std::process::Command;
    use std::process::Stdio;

    use super::*;
    use crate::osproc::OsReader;
    use crate::warden;

    /// `cat` in a session of its own, not named to the warden: it ends when the command it reads does.
    pub(super) fn drain(_: &Containment, output: Owned) -> io::Result<Option<u32>> {
        let mut drain = Command::new("cat");
        drain.env_clear().current_dir("/").stdin(output).stdout(Stdio::null()).stderr(Stdio::null());
        // SAFETY: only async-signal-safe calls between fork and exec, nothing allocated.
        unsafe {
            drain.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(io::Error::last_os_error());
                }
                #[cfg(target_os = "macos")]
                warden::mark_extra_fds_cloexec();
                Ok(())
            });
        }
        drain.spawn().map(|drain| Some(drain.id()))
    }

    /// The command and each drain lead a session of their own.
    pub(super) fn processes(command: &SetAside, drains: &[u32]) -> String {
        std::iter::once(&command.root).chain(drains).map(|pid| line(*pid)).collect()
    }

    pub(super) fn untie(command: &SetAside) -> io::Result<()> {
        warden::untie(command.root, None)
    }

    pub(super) fn token(pid: u32) -> Option<String> {
        OsReader::identity(pid)
    }

    pub(super) fn still_run<'a>(recorded: impl Iterator<Item = (u32, &'a str)>) -> bool {
        warden::Followed::of(recorded.map(|(pid, token)| (pid, Some(token.to_owned()).filter(|token| !token.is_empty())))).any_left()
    }
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
mod sys {
    use super::*;

    pub(super) fn drain(_: &Containment, _: Owned) -> io::Result<Option<u32>> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub(super) fn processes(_: &SetAside, _: &[u32]) -> String {
        String::new()
    }

    pub(super) fn untie(_: &SetAside) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub(super) fn token(_: u32) -> Option<String> {
        None
    }

    pub(super) fn still_run<'a>(_: impl Iterator<Item = (u32, &'a str)>) -> bool {
        true
    }
}

#[cfg(windows)]
mod sys {
    use std::os::windows::io::AsHandle;
    use std::os::windows::io::FromRawHandle;

    use windows_sys::Win32::Foundation::ERROR_INVALID_PARAMETER;
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::Threading::GetProcessTimes;
    use windows_sys::Win32::System::Threading::OpenProcess;
    use windows_sys::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION;
    use windows_sys::Win32::System::Threading::PROCESS_SYNCHRONIZE;
    use windows_sys::Win32::System::Threading::WaitForSingleObject;

    use super::*;
    use crate::winspawn;

    /// `findstr`, which reads its input to the end in constant memory whatever it holds, with no line or a very long one too. It
    /// is started in the command's own job, so both are untied in one step; nothing when the command has ended.
    pub(super) fn drain(containment: &Containment, output: Owned) -> io::Result<Option<u32>> {
        let system = winspawn::system_folder().ok_or_else(io::Error::last_os_error)?;
        let program = system.join("findstr.exe").into_os_string().into_string().map_err(|_| io::Error::from(io::ErrorKind::InvalidFilename))?;
        let stdio = winspawn::Stdio::Handles { stdin: Some(output.as_handle()), stdout: None, stderr: None };
        let spawn = winspawn::Spawn { program: &program, command_line: "findstr x", cwd: Some(&system), env: Some(&[]), stdio };
        containment.lend(|job| winspawn::spawn(job, winspawn::Join::AtCreation, &spawn)).transpose().map(|drain| drain.map(|drain| drain.id()))
    }

    /// What runs in the command's job, its drains among it.
    pub(super) fn processes(command: &SetAside, _: &[u32]) -> String {
        let left = Containment::left(&[Some(Arc::clone(&command.containment))]);
        left.into_iter().flat_map(|(_, named)| named).map(|(pid, _)| line(pid)).collect()
    }

    pub(super) fn untie(command: &SetAside) -> io::Result<()> {
        command.containment.outlive_handles()
    }

    /// When `pid` was created; `Ok(None)` once it has ended.
    fn created(pid: u32) -> io::Result<Option<u64>> {
        // SAFETY: the handle, when there is one, is owned from here; the out structs live across the call.
        unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, 0, pid);
            if process.is_null() {
                let error = io::Error::last_os_error();
                return if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) { Ok(None) } else { Err(error) };
            }
            let _open = Owned::from_raw_handle(process.cast());
            if WaitForSingleObject(process, 0) == WAIT_OBJECT_0 {
                return Ok(None);
            }
            let [mut created, mut exited, mut kernel, mut user] = [FILETIME::default(); 4];
            if GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user) == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Some(u64::from(created.dwHighDateTime) << 32 | u64::from(created.dwLowDateTime)))
        }
    }

    pub(super) fn token(pid: u32) -> Option<String> {
        created(pid).ok().flatten().map(|created| created.to_string())
    }

    /// One that cannot be asked, or was recorded without its token, is taken to run.
    pub(super) fn still_run<'a>(mut recorded: impl Iterator<Item = (u32, &'a str)>) -> bool {
        recorded.any(|(pid, token)| created(pid).map_or(true, |created| created.is_some_and(|created| token.is_empty() || created.to_string() == token)))
    }
}
