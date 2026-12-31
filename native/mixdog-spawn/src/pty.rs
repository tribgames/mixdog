//! Pseudo-terminals (ConPTY on Windows, `openpty` elsewhere) and the root-process handle both
//! spawn paths share.

use std::ffi::OsString;
use std::io;
use std::io::Read;
use std::io::Write;
use std::path::Path;
#[cfg(unix)]
use std::process::Child;
use std::sync::Arc;

use mixdog_core_api::domain::process::ExitStatus;
use mixdog_core_api::domain::process::PtySize;

use crate::contain::Containment;
use crate::contain::exit_status;
use crate::launch::Launch;
use crate::left::Tap;

/// The process a handle stands for: the root of its tree.
pub(crate) enum Root {
    #[cfg(unix)]
    Child(Child),
    #[cfg(windows)]
    Win(std::sync::Arc<crate::winspawn::WinProcess>),
}

impl Root {
    pub(crate) fn pid(&self) -> u32 {
        match self {
            #[cfg(unix)]
            Root::Child(child) => child.id(),
            #[cfg(windows)]
            Root::Win(process) => process.id(),
        }
    }

    pub(crate) fn wait(&mut self) -> io::Result<ExitStatus> {
        match self {
            #[cfg(unix)]
            Root::Child(child) => child.wait().map(exit_status),
            #[cfg(windows)]
            Root::Win(process) => process.wait().map(exit_status),
        }
    }

    #[cfg(windows)]
    pub(crate) fn win_process(&self) -> std::sync::Arc<crate::winspawn::WinProcess> {
        match self {
            Root::Win(process) => process.clone(),
        }
    }

    /// Caller holds the lifecycle lock and still owns the unreaped PID.
    #[cfg(unix)]
    pub(crate) fn is_running_unreaped(pid: u32) -> bool {
        matches!(Self::unreaped(pid), Some(None))
    }

    /// How the root ended, when it has and its reaper has not reaped it yet. The caller as for [`Self::is_running_unreaped`].
    #[cfg(unix)]
    pub(crate) fn exited_unreaped(pid: u32) -> Option<ExitStatus> {
        Self::unreaped(pid).flatten()
    }

    /// `None` when the system does not tell; `Some(None)` for a root that runs.
    #[cfg(unix)]
    fn unreaped(pid: u32) -> Option<Option<ExitStatus>> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            if libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, libc::WEXITED | libc::WNOHANG | libc::WNOWAIT) != 0 {
                return None;
            }
            #[cfg(target_os = "linux")]
            let (observed, status) = (info.si_pid(), info.si_status());
            #[cfg(target_os = "macos")]
            let (observed, status) = (info.si_pid, info.si_status);
            let ended = || if info.si_code == libc::CLD_EXITED { ExitStatus::Code(status) } else { ExitStatus::Signal(status) };
            Some((observed != 0).then(ended))
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let _ = pid;
            None
        }
    }

    #[cfg(unix)]
    pub(crate) fn wait_without_reaping(&self) -> bool {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        loop {
            let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
            if unsafe { libc::waitid(libc::P_PID, self.pid() as libc::id_t, &mut info, libc::WEXITED | libc::WNOWAIT) } == 0 {
                return true;
            }
            if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                return false;
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        false
    }
}

pub(crate) struct PtyParts {
    pub root: Root,
    pub pty: Pty,
    pub reader: Box<dyn Read + Send>,
    pub tap: Arc<Tap>,
    pub writer: Box<dyn Write + Send>,
}

#[cfg(windows)]
pub(crate) use windows::Pty;
#[cfg(windows)]
pub(crate) use windows::build_number;
#[cfg(windows)]
pub(crate) use windows::spawn;

#[cfg(unix)]
pub(crate) use unix::Pty;
#[cfg(unix)]
pub(crate) use unix::spawn;

#[cfg(windows)]
mod windows {
    use std::fs::File;
    use std::os::windows::io::FromRawHandle;
    use std::os::windows::io::RawHandle;
    use std::sync::Mutex;
    use std::sync::MutexGuard;

    use super::*;
    use crate::winspawn;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::Console::COORD;
    use windows_sys::Win32::System::Console::ClosePseudoConsole;
    use windows_sys::Win32::System::Console::CreatePseudoConsole;
    use windows_sys::Win32::System::Console::HPCON;
    use windows_sys::Win32::System::Console::ResizePseudoConsole;
    use windows_sys::Win32::System::Pipes::CreatePipe;

    /// The Windows build whose pseudo-console runs the terminals.
    pub(crate) fn build_number() -> Option<u32> {
        use windows_sys::Wdk::System::SystemServices::RtlGetVersion;
        use windows_sys::Win32::System::SystemInformation::OSVERSIONINFOW;
        // SAFETY: `OSVERSIONINFOW` is plain integers and an array, valid all-zero.
        let mut info: OSVERSIONINFOW = unsafe { std::mem::zeroed() };
        info.dwOSVersionInfoSize = std::mem::size_of::<OSVERSIONINFOW>() as u32;
        // SAFETY: `info` is a valid out-pointer with its size field set.
        (unsafe { RtlGetVersion(&mut info) } == 0).then_some(info.dwBuildNumber)
    }

    /// The pseudo-console. Closing it ends the output stream once the host has flushed.
    pub(crate) struct Pty {
        console: Mutex<Option<HPCON>>,
    }

    unsafe impl Send for Pty {}
    unsafe impl Sync for Pty {}

    impl Pty {
        fn console(&self) -> MutexGuard<'_, Option<HPCON>> {
            self.console.lock().unwrap_or_else(|e| e.into_inner())
        }

        pub(crate) fn resize(&self, size: PtySize) -> io::Result<()> {
            let Some(console) = *self.console() else {
                return Ok(());
            };
            let hr = unsafe { ResizePseudoConsole(console, coord(size)) };
            if hr < 0 {
                return Err(io::Error::from_raw_os_error(hr & 0xffff));
            }
            Ok(())
        }

        /// Called once the root has exited.
        pub(crate) fn close(&self) {
            // The handle leaves the mutex before the close: `ClosePseudoConsole` can wait for its
            // output to be read, and a `resize` must not wait behind it.
            let console = self.console().take();
            if let Some(console) = console {
                unsafe { ClosePseudoConsole(console) };
            }
        }
    }

    impl Drop for Pty {
        fn drop(&mut self) {
            self.close();
        }
    }

    fn coord(size: PtySize) -> COORD {
        COORD { X: size.cols as i16, Y: size.rows as i16 }
    }

    fn pipe() -> io::Result<(HANDLE, HANDLE)> {
        let (mut read, mut write): (HANDLE, HANDLE) = (std::ptr::null_mut(), std::ptr::null_mut());
        // node-pty's pipes hold 128 KiB each way (`conpty.cc` `createDataServerPipe`); the default is one page.
        if unsafe { CreatePipe(&mut read, &mut write, std::ptr::null(), 128 * 1024) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((read, write))
    }

    pub(crate) fn spawn(
        launch: &Launch,
        cwd: &Path,
        env: &[(OsString, OsString)],
        size: PtySize,
        containment: &Containment,
        abandoned: &(dyn Fn() -> bool + Sync),
    ) -> io::Result<PtyParts> {
        unsafe {
            let (in_read, in_write) = pipe()?;
            let (out_read, out_write) = match pipe() {
                Ok(pair) => pair,
                Err(error) => {
                    CloseHandle(in_read);
                    CloseHandle(in_write);
                    return Err(error);
                }
            };
            let mut console: HPCON = 0 as HPCON;
            let hr = CreatePseudoConsole(coord(size), in_read, out_write, 0, &mut console);
            // The console host holds its own duplicates of these two ends.
            CloseHandle(in_read);
            CloseHandle(out_write);
            if hr < 0 {
                CloseHandle(in_write);
                CloseHandle(out_read);
                return Err(io::Error::from_raw_os_error(hr & 0xffff));
            }
            let pty = Pty { console: Mutex::new(Some(console)) };
            let reader = File::from_raw_handle(out_read as RawHandle);
            let writer = File::from_raw_handle(in_write as RawHandle);

            #[cfg(feature = "core-test")]
            let observe = crate::testing::spawn_window;
            #[cfg(not(feature = "core-test"))]
            let observe = |_: winspawn::Stage| {};
            let process = winspawn::spawn_observed_until(
                containment.job(),
                winspawn::Join::AtCreationOrBeforeRun,
                &winspawn::Spawn {
                    program: launch.program(),
                    command_line: &launch.command_line(),
                    cwd: Some(cwd),
                    env: Some(env),
                    stdio: winspawn::Stdio::Console(console),
                },
                observe,
                abandoned,
            )?;
            let (reader, tap) = Tap::on(reader);
            Ok(PtyParts { root: Root::Win(std::sync::Arc::new(process)), pty, reader, tap, writer: Box::new(writer) })
        }
    }
}

#[cfg(unix)]
mod unix {
    use std::fs::File;
    use std::os::fd::AsRawFd;
    use std::os::fd::FromRawFd;
    use std::os::fd::OwnedFd;
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;

    use mixdog_core_api::domain::process::PtyInput;

    use super::*;

    /// The master side of a pseudo-terminal.
    pub(crate) struct Pty {
        master: OwnedFd,
    }

    impl Pty {
        pub(crate) fn resize(&self, size: PtySize) -> io::Result<()> {
            let ws = winsize(size);
            if unsafe { libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ, &ws) } != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        /// The master answers for the terminal's own settings.
        pub(crate) fn input(&self) -> Option<PtyInput> {
            let mut set = std::mem::MaybeUninit::<libc::termios>::uninit();
            // SAFETY: `set` is written in full when the call succeeds, and read only then.
            let set = unsafe {
                if libc::tcgetattr(self.master.as_raw_fd(), set.as_mut_ptr()) != 0 {
                    return None;
                }
                set.assume_init()
            };
            let lines = set.c_lflag & libc::ICANON != 0;
            Some(PtyInput { hidden: lines && set.c_lflag & libc::ECHO == 0, single_keys: !lines && set.c_iflag & libc::ICRNL != 0 })
        }

        /// A program of the terminal's foreground group blocks reading it.
        #[cfg(target_os = "linux")]
        pub(crate) fn is_read(&self) -> bool {
            let group = unsafe { libc::tcgetpgrp(self.master.as_raw_fd()) };
            u32::try_from(group).is_ok_and(crate::osproc::reads_terminal)
        }

        /// The kernel ends the stream when the session leader exits.
        pub(crate) fn close(&self) {}
    }

    fn winsize(size: PtySize) -> libc::winsize {
        libc::winsize { ws_row: size.rows, ws_col: size.cols, ws_xpixel: 0, ws_ypixel: 0 }
    }

    pub(crate) fn spawn(
        launch: &Launch,
        cwd: &Path,
        env: &[(OsString, OsString)],
        size: PtySize,
        containment: &Containment,
        _abandoned: &(dyn Fn() -> bool + Sync),
    ) -> io::Result<PtyParts> {
        let (mut master, mut slave) = (-1, -1);
        // Apple's openpty takes `*mut` for termios and winsize, Linux's `*const`; `*mut` coerces to both.
        let mut ws = winsize(size);
        if unsafe { libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null_mut(), &mut ws) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let master = unsafe { OwnedFd::from_raw_fd(master) };
        let slave = unsafe { OwnedFd::from_raw_fd(slave) };
        unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };
        let mut cmd = launch.command(cwd, env);
        cmd.stdin(Stdio::from(slave.try_clone()?));
        cmd.stdout(Stdio::from(slave.try_clone()?));
        cmd.stderr(Stdio::from(slave));
        // SAFETY: only async-signal-safe calls between fork and exec.
        unsafe {
            cmd.pre_exec(|| {
                // A session of its own, which the warden ends with the core.
                crate::warden::enter_session()?;
                if libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = cmd.spawn()?;
        // The slave ends held by `cmd` close here, so the master sees the end of the session.
        drop(cmd);
        containment.adopt(child.id());
        let (reader, tap) = Tap::on(File::from(master.try_clone()?));
        let writer = File::from(master.try_clone()?);
        Ok(PtyParts { root: Root::Child(child), pty: Pty { master }, reader, tap, writer: Box::new(writer) })
    }
}
