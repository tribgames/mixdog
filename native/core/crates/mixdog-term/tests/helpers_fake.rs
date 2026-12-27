//! The clipboard, paste and OS helpers against fake helper programs.
//!
//! A [`FakeRunner`] stands in for the system's programs on every platform: it records each command (argv, environment,
//! stdin bytes, timeout) and answers what the test scripted, so the chosen helper and its input are asserted per
//! platform without that platform. On Unix a second set of tests puts fake `pbcopy`, `xclip`, `wl-paste` and the like in a
//! temporary folder and runs them through the real [`SystemRunner`], so the spawn, the stdin hand-over, the capture, the
//! exit code and the timeout are those of a real child.

use std::collections::VecDeque;
use std::io;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use mixdog_term::clipboard::{ClipboardError, CopyOutcome, OSC52_MAX_BYTES, copy_to_clipboard_with};
use mixdog_term::os::{HelperCommand, Outcome, Platform, Runner};

/// Answers scripted outcomes in order and records every command; a hook may act on a command first (to write the file a
/// real helper would write).
struct FakeRunner {
    outcomes: Mutex<VecDeque<Outcome>>,
    commands: Mutex<Vec<HelperCommand>>,
    sent: Mutex<Sender<HelperCommand>>,
    hook: Box<dyn Fn(&HelperCommand) + Send + Sync>,
}

impl FakeRunner {
    fn new(outcomes: Vec<Outcome>) -> (Arc<FakeRunner>, Receiver<HelperCommand>) {
        FakeRunner::with_hook(outcomes, |_| {})
    }

    fn with_hook(outcomes: Vec<Outcome>, hook: impl Fn(&HelperCommand) + Send + Sync + 'static) -> (Arc<FakeRunner>, Receiver<HelperCommand>) {
        let (sender, receiver) = mpsc::channel();
        let runner = FakeRunner { outcomes: Mutex::new(outcomes.into()), commands: Mutex::new(Vec::new()), sent: Mutex::new(sender), hook: Box::new(hook) };
        (Arc::new(runner), receiver)
    }

    fn commands(&self) -> Vec<HelperCommand> {
        self.commands.lock().unwrap().clone()
    }
}

impl Runner for FakeRunner {
    fn run(&self, command: &HelperCommand) -> Outcome {
        (self.hook)(command);
        self.commands.lock().unwrap().push(command.clone());
        let _ = self.sent.lock().unwrap().send(command.clone());
        self.outcomes.lock().unwrap().pop_front().unwrap_or(Outcome::NotFound)
    }

    fn spawn_detached(&self, _program: &str, _args: &[String]) -> io::Result<()> {
        Ok(())
    }
}

fn exited(code: i32, stdout: &[u8]) -> Outcome {
    Outcome::Exited { code: Some(code), stdout: stdout.to_vec() }
}

fn env_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + use<> {
    let map: Vec<(String, String)> = pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    move |name| map.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone())
}

// ---- copying --------------------------------------------------------------------------------------------------------------

#[test]
fn windows_without_a_remote_session_copies_through_clip_exe_only() {
    let (runner, _) = FakeRunner::new(vec![exited(0, b"")]);
    let mut out = Vec::new();
    let result = copy_to_clipboard_with(&mut out, "h\u{e9}llo", false, Platform::Windows, &env_of(&[]), runner.clone());
    assert_eq!(result, Ok(CopyOutcome::Copied));
    assert!(out.is_empty(), "no OSC 52 on native Windows");
    let commands = runner.commands();
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0].program, "clip.exe");
    assert_eq!(commands[0].stdin, Some("h\u{e9}llo".encode_utf16().flat_map(u16::to_le_bytes).collect()));
    assert_eq!(commands[0].timeout, None);
}

#[test]
fn a_confirmed_copy_waits_for_the_helper_even_after_osc52() {
    let (runner, _) = FakeRunner::new(vec![exited(0, b"")]);
    let mut out = Vec::new();
    let result = copy_to_clipboard_with(&mut out, "x", true, Platform::Macos, &env_of(&[]), runner.clone());
    assert_eq!(result, Ok(CopyOutcome::Copied));
    assert!(!out.is_empty());
    assert_eq!(runner.commands()[0].program, "pbcopy");
    // A helper failure does not matter when OSC 52 covered the copy.
    let (runner, _) = FakeRunner::new(vec![exited(1, b"")]);
    let result = copy_to_clipboard_with(&mut Vec::new(), "x", true, Platform::Macos, &env_of(&[]), runner);
    assert_eq!(result, Ok(CopyOutcome::Terminal));
}

#[test]
fn a_helper_failure_is_an_error_when_osc52_was_left_out() {
    let big = "x".repeat(OSC52_MAX_BYTES + 1);
    let run = |platform: Platform, outcome: Outcome| {
        let (runner, _) = FakeRunner::new(vec![outcome]);
        copy_to_clipboard_with(&mut Vec::new(), &big, false, platform, &env_of(&[]), runner)
    };
    assert_eq!(
        run(Platform::Linux, Outcome::NotFound),
        Err(ClipboardError(
            "xclip is not installed; install wl-clipboard (Wayland) or xclip (X11), for example `sudo apt install wl-clipboard xclip`".to_owned()
        ))
    );
    assert_eq!(run(Platform::Macos, Outcome::NotFound), Err(ClipboardError("spawn pbcopy ENOENT".to_owned())));
    assert_eq!(run(Platform::Linux, exited(3, b"")), Err(ClipboardError("xclip exited with code 3".to_owned())));
    assert_eq!(run(Platform::Linux, Outcome::Exited { code: None, stdout: Vec::new() }), Err(ClipboardError("xclip exited with code null".to_owned())));
    assert_eq!(run(Platform::Linux, exited(0, b"")), Ok(CopyOutcome::Copied));
}

// ---- reading the clipboard ----------------------------------------------------------------------------------------------

// ---- attachments ------------------------------------------------------------------------------------------------------

// ---- real child processes (Unix) ------------------------------------------------------------------------------------

#[cfg(unix)]
mod real_children {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::time::Duration;

    use mixdog_fsio::Unlaned;
    use mixdog_term::os::SystemRunner;

    use super::*;

    fn temp_folder() -> tempfile::TempDir {
        tempfile::tempdir().expect("a temporary folder")
    }

    /// Writes an executable shell script named `name` into `dir`.
    fn fake(dir: &Path, name: &str, body: &str) {
        let path = dir.join(name);
        mixdog_fsio::write(&Unlaned, &path, format!("#!/bin/sh\n{body}\n")).unwrap();
        mixdog_fsio::set_permissions(&Unlaned, &path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn a_helper_that_is_missing_is_not_found_and_a_slow_one_times_out() {
        let missing = SystemRunner.run(&HelperCommand::new("/nonexistent-dir/none", &[]));
        assert_eq!(missing, Outcome::NotFound);
        let dir = temp_folder();
        fake(dir.path(), "slow", "exec sleep 30");
        let slow = HelperCommand { timeout: Some(Duration::from_millis(150)), ..HelperCommand::new(&dir.path().join("slow").to_string_lossy(), &[]) };
        assert_eq!(SystemRunner.run(&slow), Outcome::TimedOut);
    }
}
