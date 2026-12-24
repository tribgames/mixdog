//! macOS: this program runs without the system allocator's zone for small blocks. That zone (`nanov2`, seen on macOS 15.6) can
//! give one block to two owners: its free list's reuse counter has 10 bits, so a thread paused inside `malloc` accepts a stale
//! list after 1,024 operations of others. The allocator reads `MallocNanoZone` once, as a process starts, so the program starts
//! itself once more in the same process (pid, start time, pipes and arguments stay), however it was started. What it starts in
//! turn never sees the variable from here. Any value the user gave the variable is their choice, for this program too.

use std::convert::Infallible;
use std::ffi::CString;
use std::ffi::OsString;
use std::io;
use std::io::Write;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;

const ZONE: &str = "MallocNanoZone";
/// Marks the second start, which takes both variables out again.
const RESTARTED: &str = "MIXDOG_NANO_ZONE_LEFT";

/// Called once, while this thread is the process's only one.
pub fn leave() {
    if std::env::var_os(RESTARTED).is_some() {
        // SAFETY: the caller's contract: no other thread reads the environment.
        #[allow(unsafe_code, reason = "the environment changes before the first thread starts")]
        unsafe {
            std::env::remove_var(ZONE);
            std::env::remove_var(RESTARTED);
        }
        return;
    }
    if std::env::var_os(ZONE).is_some() {
        return;
    }
    let Err(error) = std::env::current_exe().and_then(start_again);
    let _ = writeln!(io::stderr(), "mixdogd: could not start again without the system's nano zone, runs with it: {error}");
}

/// Replaces this process by `program` with the same arguments; returns only when that failed, with nothing of the process
/// changed. `CommandExt::exec` would leave SIGPIPE at its default and the signal mask empty then.
fn start_again(program: PathBuf) -> io::Result<Infallible> {
    let program = CString::new(program.into_os_string().into_vec())?;
    let words = std::env::args_os().map(|word| CString::new(word.into_vec())).collect::<Result<Vec<_>, _>>()?;
    let environment = std::env::vars_os()
        .chain([(ZONE.into(), "0".into()), (RESTARTED.into(), "1".into())])
        .map(|(mut entry, value): (OsString, OsString)| {
            entry.push("=");
            entry.push(value);
            CString::new(entry.into_vec())
        })
        .collect::<Result<Vec<_>, _>>()?;
    let pointers = |strings: &[CString]| strings.iter().map(|string| string.as_ptr()).chain([std::ptr::null()]).collect::<Vec<_>>();
    let (words, environment) = (pointers(&words), pointers(&environment));
    // SAFETY: NUL-terminated strings in null-terminated lists, all alive across the call.
    #[allow(unsafe_code, reason = "one system call that replaces this process")]
    unsafe {
        libc::execve(program.as_ptr(), words.as_ptr(), environment.as_ptr());
    }
    Err(io::Error::last_os_error())
}

#[cfg(test)]
mod tests {
    /// The restart itself is tested on the program (`tests/nano_zone.rs`).
    #[test]
    #[allow(unsafe_code, reason = "reads a signal's disposition")]
    fn a_failed_start_leaves_a_closed_pipe_an_error() {
        let on_closed_pipe = || {
            // SAFETY: a zeroed `sigaction` is a valid out-buffer; without a new action the call only reads.
            unsafe {
                let mut now: libc::sigaction = std::mem::zeroed();
                assert_eq!(libc::sigaction(libc::SIGPIPE, std::ptr::null(), &mut now), 0);
                now.sa_sigaction
            }
        };
        assert_eq!(on_closed_pipe(), libc::SIG_IGN);
        let Err(error) = super::start_again("/nonexistent/mixdogd".into());
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        assert_eq!(on_closed_pipe(), libc::SIG_IGN);
    }
}
