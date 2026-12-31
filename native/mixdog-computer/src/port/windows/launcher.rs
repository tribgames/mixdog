//! The one-shot that hands a target to the shell, `mixdog-computer --shell-launch`. What the shell starts joins the caller's
//! jobs and hangs off its process id, and both end with Mixdog; the one-shot is outside the jobs and gone before the helper
//! answers, so nothing ties the opened program to Mixdog.
//!
//! Its protocol: it says `ready` on stdout, reads the target as one JSON line, and answers `started <pid>` or
//! `failed <hresult>`. The end of its stdin is the end of the helper, and ends it.

use super::real::shell_execute;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use windows::Win32::Foundation::{HANDLE, HANDLE_FLAG_INHERIT, HANDLE_FLAGS, SetHandleInformation};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx};
use windows::Win32::System::Pipes::PeekNamedPipe;
use windows::Win32::System::Threading::{CREATE_BREAKAWAY_FROM_JOB, CREATE_NO_WINDOW, GetCurrentProcess, TerminateProcess};
use windows::core::{Error, HRESULT};

pub(crate) const MODE: &str = "--shell-launch";

const UNAVAILABLE: &str = "computer_launch_unavailable: a program could not be started outside Mixdog, which would end it later; nothing was launched";
const UNCONFIRMED: &str = "computer_launch_unconfirmed: the launch gave no answer; the target may have opened, so look for it before launching it again";

/// A one-shot that is ready for its target. Dropped, it is gone: without a target it opened nothing.
pub(crate) struct Launcher {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Drop for Launcher {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Launcher {
    pub(super) fn start() -> Result<Launcher, String> {
        let program = std::env::current_exe().map_err(|error| format!("{UNAVAILABLE} ({error})"))?;
        let mut command = Command::new(program);
        command.arg(MODE).creation_flags(CREATE_NO_WINDOW.0 | CREATE_BREAKAWAY_FROM_JOB.0);
        Launcher::start_with(command)
    }

    fn start_with(mut command: Command) -> Result<Launcher, String> {
        for name in crate::config::HOST_VARIABLES {
            command.env_remove(name);
        }
        keep_streams();
        let mut child =
            command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|error| format!("{UNAVAILABLE} ({error})"))?;
        let stdin = child.stdin.take().expect("piped input");
        let stdout = BufReader::new(child.stdout.take().expect("piped output"));
        let mut launcher = Launcher { child, stdin, stdout };
        if launcher.line() == "ready" { Ok(launcher) } else { Err(format!("{UNAVAILABLE} (the launcher ended)")) }
    }

    /// The next line; empty once the one-shot is gone.
    fn line(&mut self) -> String {
        let mut line = String::new();
        let _ = self.stdout.read_line(&mut line);
        line.trim_end().to_string()
    }

    /// Hands the target over, once: a lost answer is an error, never another try.
    pub(super) fn execute(mut self, target: &str) -> Result<windows::core::Result<u32>, String> {
        let line = format!("{}\n", serde_json::Value::from(target));
        self.stdin.write_all(line.as_bytes()).map_err(|_| UNCONFIRMED)?;
        let answer = self.line();
        let (kind, value) = answer.split_once(' ').unwrap_or_default();
        match kind {
            "started" => value.parse().map(Ok).map_err(|_| UNCONFIRMED.into()),
            "failed" => value.parse().map(|code| Err(Error::from_hresult(HRESULT(code)))).map_err(|_| UNCONFIRMED.into()),
            _ => Err(UNCONFIRMED.into()),
        }
    }
}

/// The core hands the helper its streams inheritable, so a child would keep them open past the helper's end.
fn keep_streams() {
    for stream in [std::io::stdin().as_raw_handle(), std::io::stdout().as_raw_handle(), std::io::stderr().as_raw_handle()] {
        // SAFETY: a flag of this process's own handle; one that is absent is refused.
        let _ = unsafe { SetHandleInformation(HANDLE(stream), HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0)) };
    }
}

/// Ends this process without running the exit code of whatever the shell loaded into it.
fn end() -> ! {
    // SAFETY: this process's own pseudo handle.
    let _ = unsafe { TerminateProcess(GetCurrentProcess(), 0) };
    std::process::exit(0)
}

fn say(line: &str) {
    let mut out = std::io::stdout();
    let _ = writeln!(out, "{line}").and_then(|()| out.flush());
}

/// The one-shot's side of the protocol.
pub(crate) fn run() -> ! {
    keep_streams();
    // SAFETY: this thread's own apartment, of the kind the shell's handlers expect.
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
    say("ready");
    let mut line = String::new();
    let _ = std::io::stdin().read_line(&mut line);
    let Ok(target) = serde_json::from_str::<String>(&line) else { end() };
    // SAFETY: this process's own stdin; nothing is read.
    if unsafe { PeekNamedPipe(HANDLE(std::io::stdin().as_raw_handle()), None, 0, None, None, None) }.is_err() {
        end();
    }
    // A helper ended during the call (a consent prompt can hold it for long) takes the launch with it.
    std::thread::spawn(|| {
        let _ = std::io::stdin().read(&mut [0]);
        end()
    });
    match shell_execute(&target) {
        Ok(pid) => say(&format!("started {pid}")),
        Err(error) => say(&format!("failed {}", error.code().0)),
    }
    end()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A one-shot that took the target and ended without an answer.
    #[test]
    fn a_lost_answer_is_unconfirmed() {
        let mut command = Command::new("cmd.exe");
        command.args(["/d", "/c", "echo ready& set /p target="]).creation_flags(CREATE_NO_WINDOW.0);
        let answer = Launcher::start_with(command).unwrap().execute("x");
        assert_eq!(answer.map(|_| ()), Err(UNCONFIRMED.to_string()));
    }
}
