#![allow(clippy::disallowed_methods, reason = "tests read and write their fixture files on the test thread")]

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;

use async_trait::async_trait;
use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::common::EventSource;
use mixdog_core_api::domain::mock::MockApprovalGate;
use mixdog_core_api::domain::mock::MockFileService;
use mixdog_core_api::domain::mock::MockProgress;
use mixdog_core_api::domain::process::*;
use mixdog_core_api::domain::tool::*;
use mixdog_protocol::JsonValue;
use mixdog_protocol::ProcessHandle;
use mixdog_protocol::ThreadId;
use mixdog_protocol::ToolCallId;
use mixdog_protocol::TurnId;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::*;

type Chan = mpsc::UnboundedSender<ProcessEvent>;

/// Scripted by command text: `echo X`, `fail`, `timeout`; anything else keeps running.
#[derive(Default)]
struct FakeProcesses {
    senders: Mutex<HashMap<ProcessHandle, (Chan, u64)>>,
    receivers: Mutex<HashMap<ProcessHandle, mpsc::UnboundedReceiver<ProcessEvent>>>,
    /// Handles whose kill is reported as the run limit expiring.
    limited: Mutex<std::collections::HashSet<ProcessHandle>>,
    /// Every spawn request, in order.
    seen: Mutex<Vec<(CommandSpec, EnvSpec)>>,
    spawn_limits: Mutex<Vec<Option<std::time::Duration>>>,
    promotion_limits: Mutex<Vec<(ProcessHandle, std::time::Duration)>>,
    /// Every script fed on stdin, in order.
    fed: Mutex<Vec<String>>,
    /// The `echo X; Start-Sleep 30` command prints nothing at spawn; the test prints later.
    quiet: std::sync::atomic::AtomicBool,
    /// A kill that cannot be sent (the process manager refuses it).
    refuse_kill: std::sync::atomic::AtomicBool,
    /// Woken by each spawn (one permit is kept), so a test waits for the process it runs.
    spawned: tokio::sync::Notify,
    /// A write to a process's input that fails (its pipe broke).
    refuse_write: std::sync::atomic::AtomicBool,
    /// A spawn request that fails before creating a process.
    fail_spawn: std::sync::atomic::AtomicBool,
    /// Every handle whose input was closed, and every handle killed, in order.
    closed: Mutex<Vec<ProcessHandle>>,
    killed: Mutex<Vec<ProcessHandle>>,
    /// Every process ends at once with status 0 and no output, whatever it was asked to run.
    exit_at_once: std::sync::atomic::AtomicBool,
    /// A filter pipeline's tee file is written but its process keeps running until killed.
    tee_keeps_running: std::sync::atomic::AtomicBool,
    /// The folder of every spawn request, in order.
    cwds: Mutex<Vec<AbsPath>>,
    /// The contents, as they were when the command reached the process manager, of every hoisted script file it names
    /// (the tool removes the file once the process settles).
    hoisted: Mutex<std::collections::HashMap<String, String>>,
}

impl FakeProcesses {
    fn read_hoisted(&self, script: &str) {
        for part in script.split('"').filter(|part| part.contains("mixdog-inline-")) {
            if let Ok(contents) = std::fs::read_to_string(part) {
                self.hoisted.lock().unwrap().insert(part.to_owned(), contents);
            }
        }
    }
}

struct ChanSource(mpsc::UnboundedReceiver<ProcessEvent>);

#[async_trait]
impl EventSource<ProcessEvent> for ChanSource {
    async fn next(&mut self) -> Option<ProcessEvent> {
        self.0.recv().await
    }
}

fn send(chan: &Chan, seq: &mut u64, make: impl FnOnce(u64) -> ProcessEvent) {
    chan.send(make(*seq)).unwrap();
    *seq += 1;
}

/// `bytes` as stdout, in pipe-sized chunks.
fn print_chunked(chan: &Chan, seq: &mut u64, bytes: &[u8]) {
    for chunk in bytes.chunks(64 * 1024) {
        let bytes = chunk.to_vec();
        send(chan, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes });
    }
}

/// `line <i> xxx…` for each `i` of `lines`: what `node -e "…console.log('line '+i+' '+'x'.repeat(50))"` prints.
fn numbered_lines(lines: std::ops::Range<usize>) -> Vec<u8> {
    lines.flat_map(|i| format!("line {i} {}\n", "x".repeat(50)).into_bytes()).collect()
}

#[async_trait]
impl ProcessManager for FakeProcesses {
    async fn spawn(&self, request: SpawnRequest) -> Result<SpawnedProcess, ProcessError> {
        if self.fail_spawn.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(ProcessError::Io { os_code: Some(2) });
        }
        let CommandSpec::Shell { script, .. } = &request.command else { unreachable!() };
        let (tx, rx) = mpsc::unbounded_channel();
        let mut seq = 0;
        self.seen.lock().unwrap().push((request.command.clone(), request.env.clone()));
        self.spawn_limits.lock().unwrap().push(request.time_limit);
        self.cwds.lock().unwrap().push(request.cwd.clone());
        self.read_hoisted(script);
        // A script fed on stdin acts when it arrives.
        if !request.stdin_piped {
            self.act(script, &request.handle, &tx, &mut seq);
        }
        self.senders.lock().unwrap().insert(request.handle.clone(), (tx, seq));
        self.receivers.lock().unwrap().insert(request.handle.clone(), rx);
        self.spawned.notify_one();
        Ok(SpawnedProcess { handle: request.handle, pid: 1 })
    }

    fn subscribe_holding(&self, handle: &ProcessHandle, from_seq: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
        self.subscribe(handle, from_seq)
    }
    fn subscribe(&self, handle: &ProcessHandle, _from_seq: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
        let rx = self.receivers.lock().unwrap().remove(handle).ok_or(ProcessError::UnknownHandle)?;
        Ok(Box::new(ChanSource(rx)))
    }

    async fn write_stdin(&self, handle: &ProcessHandle, bytes: Vec<u8>) -> Result<(), ProcessError> {
        if self.refuse_write.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(ProcessError::Io { os_code: Some(232) });
        }
        let script = String::from_utf8(bytes).unwrap();
        self.fed.lock().unwrap().push(script.clone());
        self.read_hoisted(&script);
        let mut senders = self.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(handle).ok_or(ProcessError::UnknownHandle)?;
        let tx = tx.clone();
        self.act(&script, handle, &tx, seq);
        Ok(())
    }
    fn close_stdin(&self, handle: &ProcessHandle) -> Result<(), ProcessError> {
        self.closed.lock().unwrap().push(handle.clone());
        Ok(())
    }
    fn resize_pty(&self, _: &ProcessHandle, _: PtySize) -> Result<(), ProcessError> {
        Err(ProcessError::NotPty)
    }
    fn kill(&self, handle: &ProcessHandle) -> Result<(), ProcessError> {
        if self.refuse_kill.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(ProcessError::UnknownHandle);
        }
        self.killed.lock().unwrap().push(handle.clone());
        let mut senders = self.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(handle).ok_or(ProcessError::UnknownHandle)?;
        let reason = if self.limited.lock().unwrap().contains(handle) { KillReason::TimeLimit } else { KillReason::Requested };
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Signal(9), killed: Some(reason) } });
        Ok(())
    }
    fn list(&self) -> Vec<ProcessInfo> {
        Vec::new()
    }

    fn arm_time_limit(&self, handle: &ProcessHandle, limit: std::time::Duration) -> Result<(), ProcessError> {
        self.promotion_limits.lock().unwrap().push((handle.clone(), limit));
        Ok(())
    }
}

impl FakeProcesses {
    /// What the process of `script` prints and how it ends.
    fn act(&self, script: &str, handle: &ProcessHandle, tx: &Chan, seq: &mut u64) {
        let exit = |status, killed| ProcessExit { status, killed };
        if self.exit_at_once.load(std::sync::atomic::Ordering::SeqCst) {
            send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: exit(ExitStatus::Code(0), None) });
        } else if script == "run-limited" {
            self.limited.lock().unwrap().insert(handle.clone());
        } else if let Some(tee) = script.split("-FilePath '").nth(1).filter(|_| script.contains("Tee-Object")).and_then(|rest| rest.split('\'').next()) {
            // A filter pipeline whose producer failed: the tee holds what the filters swallowed.
            std::fs::write(tee, "boom\n").unwrap();
            if !self.tee_keeps_running.load(std::sync::atomic::Ordering::SeqCst) {
                send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: exit(ExitStatus::Code(1), None) });
            }
        } else if script == "echo begin; Start-Sleep 30" {
            let bytes = b"begin\n".to_vec();
            send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes });
            send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: exit(ExitStatus::Signal(9), Some(KillReason::TimeLimit)) });
        } else if self.quiet.load(std::sync::atomic::Ordering::SeqCst) && script.ends_with("; Start-Sleep 30") {
        } else if let Some(word) = script.strip_suffix("; Start-Sleep 30").and_then(|s| s.strip_prefix("echo ")) {
            let bytes = format!("{word}\n").into_bytes();
            send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes });
        } else if script == "echo done-out" {
            // Silent until the test prints and ends it, as Node's process had printed nothing when
            // the task was promoted.
        } else if let Some(rest) = script.strip_prefix("echo ") {
            send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: format!("{rest}\n").into_bytes() });
            send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: exit(ExitStatus::Code(0), None) });
        } else if script.starts_with("grep ") {
            send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: exit(ExitStatus::Code(1), None) });
        } else if script == "korean" {
            send(tx, seq, |seq| ProcessEvent::Output {
                seq,
                stream: OutputStream::Stdout,
                bytes: vec![0xC7, 0xD1, 0xB1, 0xDB, 0x20, 0xC3, 0xE2, 0xB7, 0xC2, 0x0A],
            });
            send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: exit(ExitStatus::Code(0), None) });
        } else if script == "repeat" {
            send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: "tick\n".repeat(200).into_bytes() });
            send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: exit(ExitStatus::Code(0), None) });
        } else if script == "big" {
            print_chunked(tx, seq, &numbered_lines(0..200_000));
            send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: exit(ExitStatus::Code(0), None) });
        } else if script == "fail" {
            send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stderr, bytes: b"boom\n".to_vec() });
            send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: exit(ExitStatus::Code(3), None) });
        } else if script == "timeout" {
            send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: exit(ExitStatus::Signal(9), Some(KillReason::TimeLimit)) });
        }
    }
}

/// Stands in for the worker: every `await` body reads as top-level, so it stays inline.
struct AwaitIsTopLevel;
#[async_trait]
impl ScriptSyntax for AwaitIsTopLevel {
    async fn compiles_as_commonjs(&self, _: &ThreadId, _: &str) -> Result<bool, mixdog_core_api::domain::ext::ExtError> {
        Ok(false)
    }
}

/// The strip states the registry publishes: each publication is counted, so a test waits for the change it caused.
struct Strips(tokio::sync::watch::Sender<u64>);
impl mixdog_spawn::tasks::TaskPublisher for Strips {
    fn thread_updated(&self, _: &str, _: &mixdog_spawn::tasks::ShellJobsState) {
        self.0.send_modify(|published| *published += 1);
    }
    fn host_updated(&self, _: &mixdog_spawn::tasks::HostShellJobs) {
        self.0.send_modify(|published| *published += 1);
    }
    fn schedule_expiry(&self, _: u64) {}
}

/// 2026-01-02T03:04:05.678Z, the instant the recorded Node tasks started.
fn golden_ms() -> u64 {
    use chrono::TimeZone;
    chrono::Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap().timestamp_millis() as u64 + 678
}

pub(super) struct Rig {
    shell: ShellTool,
    task: TaskTool,
    pub(super) runtime: Arc<ExecRuntime>,
    dir: tempfile::TempDir,
    processes: Arc<FakeProcesses>,
    /// The registry's publications of the strips, counted.
    strips: tokio::sync::watch::Receiver<u64>,
    /// What the tool sees: the fake, or the real manager of a test that runs real processes.
    manager: Arc<dyn ProcessManager>,
    review: Arc<super::settle::RecordingReview>,
    /// The lanes the runtime and every call context use: the test backend's, or real executors'.
    tokens: mixdog_rt::LaneTokens,
}

struct RefuseElevation;
impl ElevationGate for RefuseElevation {
    fn approved(&self, _: &ToolContext, _: &str) -> bool {
        false
    }
}

pub(super) fn body(outcome: ToolOutcome) -> String {
    match outcome {
        Ok(out) => match &out.parts[0] {
            ToolPart::Text(t) => t.clone(),
            _ => panic!("not text"),
        },
        Err(e) => e.message_for_model,
    }
}

/// Replaces what differs per run: the task id, timestamps and log paths.
fn normalize(text: &str) -> String {
    let id = regex::Regex::new(r"task-[A-Za-z0-9_]+").unwrap().replace_all(text, "JOB").into_owned();
    let ts = regex::Regex::new(r"\d{4}-\d\d-\d\dT[\d:.]+Z").unwrap().replace_all(&id, "TS").into_owned();
    regex::Regex::new(r"logs: .*").unwrap().replace_all(&ts, "logs: LOGS").into_owned()
}

struct FakeSurvivors {
    gone: tokio::sync::Notify,
    kill_works: std::sync::atomic::AtomicBool,
    kills: std::sync::atomic::AtomicUsize,
    /// A kill that has signalled holds here (when set) until the test lets it report its outcome.
    after_kill: Option<Arc<tokio::sync::Notify>>,
}

impl FakeSurvivors {
    fn new(kill_works: bool) -> Arc<Self> {
        Arc::new(Self { gone: tokio::sync::Notify::new(), kill_works: kill_works.into(), kills: 0.into(), after_kill: None })
    }

    fn holding(kill_works: bool, after_kill: Arc<tokio::sync::Notify>) -> Arc<Self> {
        Arc::new(Self { gone: tokio::sync::Notify::new(), kill_works: kill_works.into(), kills: 0.into(), after_kill: Some(after_kill) })
    }
}

#[async_trait]
impl SurvivorWatch for FakeSurvivors {
    fn survivors(&self, _: &ProcessHandle) -> Option<Survivors> {
        Some(Survivors { reachable: true })
    }
    async fn wait_gone(&self, _: &ProcessHandle, _: &CancellationToken) -> bool {
        self.gone.notified().await;
        true
    }
    async fn kill(&self, _: &ProcessHandle) -> bool {
        use std::sync::atomic::Ordering::SeqCst;
        self.kills.fetch_add(1, SeqCst);
        let works = self.kill_works.load(SeqCst);
        if works {
            self.gone.notify_one();
        }
        if let Some(hold) = &self.after_kill {
            hold.notified().await;
        }
        works
    }
}

fn node_view(text: &str, id: &str) -> String {
    text.replace(id, "<TASK>")
        .lines()
        .map(|line| match line.split_once(": ") {
            Some((key @ ("started" | "finished"), _)) => format!("{key}: <TIME>"),
            _ => line.to_owned(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The owner's default delivery: what reached `TaskNotifier::finished`.
#[derive(Default)]
struct OwnerNotices(std::sync::Mutex<Vec<(String, String)>>);

#[async_trait]
impl TaskNotifier for OwnerNotices {
    async fn finished(&self, owner: &ThreadId, surface: &str, task_id: &str, status: &str, _: String) -> bool {
        self.0.lock().unwrap().push((owner.as_str().to_owned(), format!("{surface}/{task_id}/{status}")));
        true
    }
}

// ---- invocation plan ----

fn skill_runtime() -> SkillRuntime {
    SkillRuntime { platform: "win32".into(), interpreter: "C:\\Mixdog\\Mixdog.exe".into(), entry: "C:\\Mixdog\\entry.mjs".into(), electron: true }
}

/// The bootstrap runs a script only when all of it arrived: an input that ends after half of the script (a pipe that broke
/// part way) runs nothing of it, not even the statement the half carries whole, and exits 1; the whole script runs.
#[cfg(windows)]
#[test]
fn the_bootstrap_runs_nothing_of_a_script_that_arrived_in_part() {
    use std::io::Write;
    use std::process::Stdio;
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("first-half-ran");
    let script = format!("New-Item -ItemType File -Path '{}' | Out-Null\n# {}\nWrite-Output whole", marker.display(), "x".repeat(400));
    let framed = super::invocation::frame_powershell_script(&script);
    let run = |input: &str| {
        let mut child = std::process::Command::new("powershell.exe")
            .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", super::invocation::POWERSHELL_BOOTSTRAP])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        child.wait_with_output().unwrap()
    };
    let half = &framed[..framed.len() / 2];
    assert!(half.contains("Out-Null\n# x"), "the half carries the first statement whole");
    let cut = run(half);
    assert!(!marker.exists(), "the first half of a script that arrived in part ran");
    assert_eq!(cut.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&cut.stderr).trim(), "the command arrived incomplete and was not run");
    assert_eq!(String::from_utf8_lossy(&cut.stdout), "");
    let whole = run(&framed);
    assert!(marker.exists(), "the whole script ran");
    assert_eq!((whole.status.code(), String::from_utf8_lossy(&whole.stdout).trim()), (Some(0), "whole"));
}

/// The hand-off prelude gives PowerShell the scratch directory and the working directory as they are, whatever quotes
/// and scripts their names hold, and carries them in the clear.
#[cfg(windows)]
#[test]
fn the_hand_off_prelude_sets_paths_with_quotes_of_every_kind_in_the_clear() {
    use std::io::Write;
    use std::process::Stdio;
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().join("it's \u{2018}a\u{2019} \u{201a}b\u{201b} 한글 $x `y");
    std::fs::create_dir(&cwd).unwrap();
    let cwd = cwd.to_string_lossy().into_owned();
    let env = mixdog_core_api::domain::process::EnvSpec {
        inherit: true,
        set: vec![("TEMP".to_owned(), cwd.clone())],
        remove: vec!["TMP".to_owned(), "TMPDIR".to_owned()],
    };
    let prelude = super::standby::hand_off_prelude(&env, &cwd);
    assert!(prelude.contains("한글"), "{prelude}");
    let script = format!(
        "{prelude}[Console]::Out.Write($env:TEMP + \"`n\" + (Get-Location).Path + \"`n\" + [System.Environment]::CurrentDirectory + \"`n\" + [string]$env:TMP)"
    );
    let mut child = std::process::Command::new("powershell.exe")
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", super::invocation::POWERSHELL_BOOTSTRAP])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(super::invocation::frame_powershell_script(&script).as_bytes()).unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
    // `TEMP` is read back as set; the location and process directory are the long form of a name a runner holds in 8.3 form.
    let long = mixdog_workspace::pathguard::canonical(std::path::Path::new(&cwd)).unwrap().to_string_lossy().into_owned();
    assert_eq!(String::from_utf8_lossy(&output.stdout), format!("{cwd}\n{long}\n{long}\n"));
}

/// A shell source like the daemon's: the default is probed when first needed, kept, and dropped by
/// a setting change (`setConfiguredShell`). Each probe finds the next installation in `installs`.
#[derive(Default)]
struct ChangingShell {
    state: std::sync::Mutex<(String, Option<String>)>,
    probes: std::sync::atomic::AtomicUsize,
}

impl ChangingShell {
    fn set(&self, value: &str) {
        let mut state = self.state.lock().unwrap();
        if state.0 != value {
            *state = (value.to_owned(), None);
        }
    }
}

impl ShellSource for ChangingShell {
    fn configured(&self) -> String {
        self.state.lock().unwrap().0.clone()
    }
    fn kept_default(&self) -> Option<String> {
        self.state.lock().unwrap().1.clone()
    }
    fn resolve_default(&self) -> String {
        let n = self.probes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        format!("C:\\Host\\pwsh{n}.exe")
    }
    fn keep_default(&self, configured: &str, program: String) {
        let mut state = self.state.lock().unwrap();
        if state.0 == configured {
            state.1 = Some(program);
        }
    }
}

const LONG_SLEEP: &str = if cfg!(windows) { "Start-Sleep 30" } else { "sleep 30" };

struct ExitSignal {
    inner: mixdog_spawn::LocalProcessManager,
    exited: Mutex<Option<std::sync::mpsc::Sender<()>>>,
    hold_caller: bool,
}

#[async_trait]
impl ProcessManager for ExitSignal {
    async fn spawn(&self, request: SpawnRequest) -> Result<SpawnedProcess, ProcessError> {
        let (options, ended) = self.options();
        let spawned = self.inner.spawn_with(request, options).await?;
        self.hold(&spawned.handle, ended).await;
        Ok(spawned)
    }
    async fn spawn_subscribed(&self, request: SpawnRequest) -> Result<(SpawnedProcess, Box<dyn EventSource<ProcessEvent>>), ProcessError> {
        let (options, ended) = self.options();
        let spawned = self.inner.spawn_subscribed_with(request, options).await?;
        self.hold(&spawned.0.handle, ended).await;
        Ok(spawned)
    }
    fn subscribe_holding(&self, handle: &ProcessHandle, from_seq: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
        self.inner.subscribe_holding(handle, from_seq)
    }
    fn subscribe(&self, handle: &ProcessHandle, from_seq: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
        self.inner.subscribe(handle, from_seq)
    }
    async fn write_stdin(&self, handle: &ProcessHandle, bytes: Vec<u8>) -> Result<(), ProcessError> {
        self.inner.write_stdin(handle, bytes).await
    }
    fn close_stdin(&self, handle: &ProcessHandle) -> Result<(), ProcessError> {
        self.inner.close_stdin(handle)
    }
    fn resize_pty(&self, handle: &ProcessHandle, size: PtySize) -> Result<(), ProcessError> {
        self.inner.resize_pty(handle, size)
    }
    fn kill(&self, handle: &ProcessHandle) -> Result<(), ProcessError> {
        self.inner.kill(handle)
    }
    fn list(&self) -> Vec<ProcessInfo> {
        self.inner.list()
    }
}
// ---- the shell's refusal of a command the built-in tools cover: recorded from Node ----

/// Every completion the owner's default delivery took, with its text.
#[derive(Default)]
struct Told(std::sync::Mutex<Vec<(String, String, String)>>);

#[async_trait]
impl TaskNotifier for Told {
    async fn finished(&self, owner: &ThreadId, surface: &str, task_id: &str, status: &str, notification: String) -> bool {
        self.0.lock().unwrap().push((owner.as_str().to_owned(), format!("{surface}/{task_id}/{status}"), notification));
        true
    }
}

mod unconfirmed_foreground;

/// `guardShell` (`arg-guard.mjs`): the texts Node refuses a malformed shell call with, and the over-long `wait_ms`
/// it cuts to the maximum instead of refusing.
#[test]
fn the_shell_argument_guard_answers_with_the_texts_of_the_argument_guard() {
    let refusal = |args: JsonValue| shell::guard_shell_args(args).unwrap_err();
    assert_eq!(
        refusal(serde_json::json!({"command": "ls", "shell": "bash"})),
        "Error: shell arg \"shell\" is unsupported; use only command, cwd, timeout_ms, wait_ms, and background"
    );
    assert_eq!(refusal(serde_json::json!({"command": "ls", "cwd": " "})), "Error: shell arg \"cwd\" must be a non-empty string (got string)");
    assert_eq!(refusal(serde_json::json!({"command": "ls", "background": "yes"})), "Error: shell arg \"background\" must be a boolean (got string)");
    assert_eq!(
        refusal(serde_json::json!({"command": "ls", "wait_ms": 999})),
        "Error: shell arg \"wait_ms\" must be an integer from 1000 to 600000, e.g. wait_ms:120000 (got 999)"
    );
    assert_eq!(
        refusal(serde_json::json!({"command": "ls", "wait_ms": 1500.5})),
        "Error: shell arg \"wait_ms\" must be an integer from 1000 to 600000, e.g. wait_ms:120000 (got 1500.5)"
    );
    assert!(refusal(serde_json::json!({"command": "ls", "wait_ms": 0})).contains("must be an integer from 1000"));
    assert_eq!(refusal(serde_json::json!({})), "Error: shell requires \"command\"");
    assert_eq!(refusal(serde_json::json!({"command": 3})), "Error: shell arg \"command\" must be a string (got number)");
    assert_eq!(refusal(serde_json::json!({"command": ""})), "Error: shell arg \"command\" must be a non-empty string");
    assert_eq!(refusal(serde_json::json!({"command": "ls", "timeout_ms": -1})), "Error: shell arg \"timeout_ms\" must be a non-negative integer (got number)");
    assert_eq!(refusal(serde_json::json!([1])), "Error: shell arguments must be an object (got array)");
    assert_eq!(refusal(JsonValue::Null), "Error: shell requires arguments object (got null)");

    // An empty list is left as sent (`normalizeStringListArgs` keeps it) and so is refused as an unknown key.
    assert_eq!(
        refusal(serde_json::json!({"command": "ls", "path": []})),
        "Error: shell arg \"path\" is unsupported; use only command, cwd, timeout_ms, wait_ms, and background"
    );
    // Nulls mean "not sent", a list of blanks is dropped before the key is checked, and a long wait is clamped.
    let ok = shell::guard_shell_args(serde_json::json!({"command": "ls", "cwd": null, "path": ["", null], "wait_ms": 9_999_999, "timeout_ms": 5000})).unwrap();
    assert_eq!(ok, serde_json::json!({"command": "ls", "wait_ms": 600000, "timeout_ms": 5000}));
}

/// The agent tool's one task as the `task` tool reaches it.
struct FakeAgentTasks {
    status: std::sync::Mutex<String>,
    changed: tokio::sync::Notify,
    cancelled: std::sync::Mutex<Vec<String>>,
    acknowledged: std::sync::Mutex<Vec<String>>,
}

impl FakeAgentTasks {
    fn running() -> Arc<Self> {
        Arc::new(Self {
            status: std::sync::Mutex::new("running".into()),
            changed: tokio::sync::Notify::new(),
            cancelled: Default::default(),
            acknowledged: Default::default(),
        })
    }

    fn end(&self, status: &str) {
        *self.status.lock().unwrap() = status.into();
        self.changed.notify_waiters();
    }

    fn status(&self) -> String {
        self.status.lock().unwrap().clone()
    }
}

fn rig() -> Rig {
    rig_with(Arc::new(OsPromptElevation))
}
fn rig_with(elevation: Arc<dyn ElevationGate>) -> Rig {
    rig_full(elevation, None)
}
fn rig_full(elevation: Arc<dyn ElevationGate>, notifier: Option<Arc<dyn TaskNotifier>>) -> Rig {
    rig_on(mixdog_rt::testing::tokens(), elevation, notifier)
}
fn rig_on(tokens: mixdog_rt::LaneTokens, elevation: Arc<dyn ElevationGate>, notifier: Option<Arc<dyn TaskNotifier>>) -> Rig {
    rig_shell(tokens, elevation, notifier, false)
}
/// The rig of a session whose shell is PowerShell (`powershell`) or a POSIX one.
fn rig_shell(tokens: mixdog_rt::LaneTokens, elevation: Arc<dyn ElevationGate>, notifier: Option<Arc<dyn TaskNotifier>>, powershell: bool) -> Rig {
    let review = Arc::new(super::settle::RecordingReview::default());
    let dir = tempfile::tempdir().unwrap();
    let (published, strips) = tokio::sync::watch::channel(0u64);
    let runtime = ExecRuntime::new(ExecConfig {
        tasks: Arc::new(mixdog_spawn::tasks::TaskRegistry::new(Arc::new(Strips(published)), golden_ms)),
        lanes: IoLanes {
            interactive: tokens.interactive_io,
            durability: tokens.durability_io,
            maintenance: tokens.maintenance_io,
            spawn: tokens.spawn_io,
            pty: tokens.pty_io,
        },
        spill_dir: dir.path().join("l"),
        data_dir: Some(dir.path().join("data")),
        skill_launcher_dir: None,
        notifier,
        survivors: None,
        wake: WakeHub::new(),
        policy: Arc::new(crate::policy::exec::NodeCommandPolicy),
        elevation,
        oem: None,
        skill_runtime: None,
        shell: Arc::new(FixedShell("/bin/sh".into())),
        script_syntax: Arc::new(AwaitIsTopLevel),
        windows: false,
        powershell,
        warm_standby: false,
        now_ms: Arc::new(golden_ms),
    });
    let processes = Arc::new(FakeProcesses::default());
    Rig {
        shell: ShellTool::new(runtime.clone()),
        task: TaskTool::new(runtime.clone()),
        runtime,
        dir,
        manager: processes.clone(),
        processes,
        strips,
        review,
        tokens,
    }
}
pub(super) fn ctx(rig: &Rig, call: &str) -> ToolContext {
    let tokens = rig.tokens;
    ToolContext {
        call_id: ToolCallId::from(call),
        thread_id: ThreadId::from("t"),
        turn_id: TurnId::from("r"),
        tool: "shell".into(),
        cwd: AbsPath::new(rig.dir.path()).unwrap(),
        surface: SurfaceKind::Lead,
        cancel: CancellationToken::new(),
        deadline: None,
        progress: Arc::new(MockProgress::default()),
        io: ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
        approvals: Arc::new(MockApprovalGate::default()),
        files: Arc::new(MockFileService::default()),
        processes: rig.manager.clone(),
        options: Default::default(),
        review: Some(rig.review.clone()),
    }
}
#[tokio::test]
async fn foreign_shells_reject_workdir_before_spawn_and_honor_cwd() {
    let rig = rig();
    let tools = ForeignShellTool::of(&Arc::new(ShellTool::new(rig.runtime.clone())));
    for tool in &tools {
        let args = serde_json::json!({"command": "echo hi", "workdir": "sub"});
        let err = tool.call(&ctx(&rig, "wrong-dir"), args).await.unwrap_err();
        assert!(matches!(err.code, ToolErrorCode::InvalidArgs { .. }));
        assert!(err.message_for_model.contains("workdir") && err.message_for_model.contains("cwd"));
    }
    assert!(rig.processes.seen.lock().unwrap().is_empty());

    let sub = rig.dir.path().join("sub");
    std::fs::create_dir(&sub).unwrap();
    for tool in &tools {
        let args = serde_json::json!({"command": "echo hi", "cwd": "sub", "description": "greet"});
        let mut call = ctx(&rig, &tool.spec().name);
        call.files = Arc::new(mixdog_workspace::localfs::LocalFileService::new());
        tool.call(&call, args).await.unwrap();
        assert_eq!(rig.processes.cwds.lock().unwrap().last().unwrap().as_path(), sub);
    }
}

/// The shell and its foreign names (`bash`, `run`) classify a GitHub write the command runs with `gh` for the outbound gate of
/// bots and runs alone (never for every session), and no other command: a read, a mention as data, a call without a command.
#[tokio::test]
async fn the_shell_and_its_foreign_names_classify_a_gh_write_for_the_outbound_gate() {
    use mixdog_core_api::domain::approval::ActionKind;
    let rig = rig();
    let shell = Arc::new(ShellTool::new(rig.runtime.clone()));
    let tools: Vec<Arc<dyn Tool>> = std::iter::once(shell.clone() as Arc<dyn Tool>).chain(ForeignShellTool::of(&shell)).collect();
    for tool in &tools {
        let name = tool.spec().name.clone();
        let kind = |command: &str| tool.bot_outbound_kind(&serde_json::json!({ "command": command, "cwd": "repo" }));
        assert_eq!(tool.outbound_kind(&serde_json::json!({ "command": "gh pr merge 7" })), None, "{name}: no classification for every session");
        assert_eq!(kind("gh issue comment 3 -b thanks"), Some(ActionKind::Comment), "{name}");
        assert_eq!(kind("gh pr review 7 --approve"), Some(ActionKind::Review), "{name}");
        assert_eq!(kind("gh pr merge 7 --squash"), Some(ActionKind::Delete), "{name}");
        assert_eq!(kind("gh api -X DELETE repos/o/r/releases/5"), Some(ActionKind::Delete), "{name}");
        for other in ["gh pr view 7", "gh run list", "git status", "npm test", "echo 'gh pr merge 7'"] {
            assert_eq!(kind(other), None, "{name}: {other}");
        }
        assert_eq!(tool.bot_outbound_kind(&serde_json::json!({})), None, "{name}");
    }
}
/// A job's logs are created after their ownership record, which shows the job running until it is marked ended.
#[tokio::test]
async fn a_jobs_log_record_shows_it_running_until_it_ends() {
    let rig = rig();
    let (out, err) = (rig.dir.path().join("task-r.stdout.log"), rig.dir.path().join("task-r.stderr.log"));
    let writer = super::spill::LogWriter::new(rig.runtime.config.lanes.pty, &out, &err);
    writer.open().await;
    writer.close(super::spill::LOG_STALL).await;
    let record = || std::fs::read_to_string(rig.dir.path().join("task-r.owner.json")).unwrap();
    assert!(out.exists() && err.exists() && record().contains(r#""state":"running""#), "{}", record());
    // The writer is `clientHostPid`; `pid` is the job's own process, which the job describes when it moves to the background.
    let written: serde_json::Value = serde_json::from_str(&record()).unwrap();
    assert_eq!(written["clientHostPid"], std::process::id());
    assert!(written.get("pid").is_none(), "{written}");
    writer.describe(serde_json::json!({"pid": 4242}).as_object().cloned().unwrap());
    writer.mark_finished(super::spill::LOG_STALL, serde_json::Map::new()).await;
    let written: serde_json::Value = serde_json::from_str(&record()).unwrap();
    assert_eq!((written["pid"].clone(), written["clientHostPid"].clone()), (serde_json::json!(4242), serde_json::json!(std::process::id())));
    assert!(record().contains(r#""state":"finished""#), "{}", record());
}
/// A job's first drain is held before it creates the logs (a stalled disk) while the job ends: the close gives the
/// writer up and the end is marked with no record to mark yet. The held creation, when it runs, records the job as
/// ended: a record left saying running after the job's end would keep its logs from every sweep. Real io-pty threads.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_log_creation_held_past_the_jobs_end_records_the_job_as_ended() {
    let minute = std::time::Duration::from_secs(60);
    let (_executors, tokens) = mixdog_rt::exec::boot(mixdog_rt::exec::RtConfig::for_cores(4)).expect("the executors");
    let dir = tempfile::tempdir().unwrap();
    let logs = [dir.path().join("d.stdout.log"), dir.path().join("d.stderr.log")];
    let owner = dir.path().join("d.owner.json");
    let gate = super::spill::write_gate::arm(dir.path());
    let writer = super::spill::LogWriter::new(tokens.pty_io, &logs[0], &logs[1]);
    mixdog_rt::time::timeout(minute, writer.open()).await.expect("the drain starts");
    let reached = gate.clone();
    tokio::task::spawn_blocking(move || reached.wait_reached(1)).await.unwrap();
    mixdog_rt::time::timeout(minute, writer.close(std::time::Duration::ZERO)).await.expect("closing returns while the creation is held");
    mixdog_rt::time::timeout(minute, writer.mark_finished(minute, serde_json::Map::new())).await.expect("the mark ends while the creation is held");
    assert!(!owner.exists(), "the held creation has written no record, and the mark creates none");
    gate.open();
    mixdog_rt::time::timeout(minute, writer.idle()).await.expect("the held creation ends");
    let record = std::fs::read_to_string(&owner).unwrap();
    assert!(record.contains(r#""state":"finished""#), "{record}");
}
/// The end of a job is marked on its logs' own lane and within a deadline: with the only io-pty thread held, the mark
/// waits in io-pty's queue, the marking returns at its deadline with the record unchanged, and the mark is written
/// once a thread is free.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn marking_a_jobs_end_waits_on_the_logs_lane_and_returns_at_its_deadline() {
    use mixdog_rt::LaneToken;
    let minute = std::time::Duration::from_secs(60);
    let mut config = mixdog_rt::exec::RtConfig::for_cores(4);
    config.pty_max_live = 1;
    let (executors, tokens) = mixdog_rt::exec::boot(config).expect("the executors");
    let dir = tempfile::tempdir().unwrap();
    let logs = [dir.path().join("m.stdout.log"), dir.path().join("m.stderr.log")];
    let record = || std::fs::read_to_string(dir.path().join("m.owner.json")).unwrap();
    let writer = super::spill::LogWriter::new(tokens.pty_io, &logs[0], &logs[1]);
    mixdog_rt::time::timeout(minute, writer.open()).await.expect("the drain starts");
    let closed = mixdog_rt::time::timeout(minute, writer.close(minute)).await.expect("the logs are created");
    assert_eq!(closed, super::spill::LogsClosed::Complete);
    let (started, held_started) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel::<()>();
    let holder = tokens
        .pty_io
        .submit(&CancellationToken::new(), move |_| {
            started.send(()).unwrap();
            let _ = held.recv_timeout(std::time::Duration::from_secs(60));
        })
        .expect("io-pty takes the holder");
    held_started.recv_timeout(minute).expect("the only io-pty thread is held");
    let pty_queue = || executors.diagnostics().lanes.into_iter().find(|l| l.kind == mixdog_rt::LaneKind::PtyIo).unwrap().queue_depth;
    mixdog_rt::time::timeout(minute, writer.mark_finished(std::time::Duration::ZERO, serde_json::Map::new())).await.expect("marking returns at its deadline");
    assert_eq!(pty_queue(), 1, "the mark waits in io-pty's queue");
    assert!(record().contains(r#""state":"running""#), "{}", record());
    drop(release);
    mixdog_rt::time::timeout(minute, holder).await.expect("the holder ends").unwrap();
    // A second mark queues behind the first: when it has run, so has the first.
    mixdog_rt::time::timeout(minute, writer.mark_finished(minute, serde_json::Map::new())).await.expect("the marks run once a thread is free");
    assert!(record().contains(r#""state":"finished""#), "{}", record());
}
/// A running job whose log another process's sweep removed keeps spilling: its next append recreates the log.
#[tokio::test]
async fn an_append_recreates_a_log_another_sweep_removed() {
    let rig = rig();
    let log = rig.dir.path().join("task-live.stdout.log");
    let writer = super::spill::LogWriter::new(rig.runtime.config.lanes.pty, &log, &rig.dir.path().join("task-live.stderr.log"));
    writer.push(0, b"first\n".to_vec()).await;
    assert_eq!(writer.close(super::spill::LOG_STALL).await, super::spill::LogsClosed::Complete);
    std::fs::remove_file(&log).unwrap();
    writer.push(0, b"later\n".to_vec()).await;
    assert_eq!(writer.close(super::spill::LOG_STALL).await, super::spill::LogsClosed::Complete, "the stream still spills");
    assert_eq!(std::fs::read_to_string(&log).unwrap(), "later\n");
}
/// A hoisted script stays while its command runs; one whose tree never settled is removed when
/// the runtime shuts down (Node's exit hook, `foreground-artifact-lifecycle.test.mjs:66`).
#[tokio::test]
async fn a_hoisted_script_of_a_tree_that_never_settled_is_removed_at_shutdown() {
    let rig = rig();
    let started = body(rig.shell.call(&ctx(&rig, "c1"), serde_json::json!({"command": "node -e \"console.log(1)\"", "background": true})).await);
    assert!(started.starts_with("background task\n"), "{started}");
    let (spec, _) = rig.processes.seen.lock().unwrap().last().cloned().unwrap();
    let CommandSpec::Shell { script, .. } = spec else { unreachable!() };
    let path = script.rsplit('"').nth(1).map(std::path::PathBuf::from).expect("the command runs a hoisted file");
    assert!(path.exists(), "the running command still uses {}", path.display());
    rig.runtime.drain_snapshots(&CancellationToken::new()).await;
    assert!(!path.exists(), "the shutdown removed {}", path.display());
}
#[tokio::test]
async fn output_past_what_memory_holds_reads_as_its_log_does_in_node() {
    let rig = rig();
    let owner = ThreadId::from("t");
    let omitted = |lines: &str, kb: &str| format!("[… {lines} lines, {kb} KB omitted");
    let shown = body(rig.shell.call(&ctx(&rig, "f1"), serde_json::json!({"command": "big"})).await);
    assert!(shown.starts_with("[exit code: 0]\n\nline 0 x") && shown.contains(&omitted("199959", "12193.7")), "{shown:.600}");
    // `echo done-out` in the background prints what the test sends it.
    let print = |job: &Job, bytes: &[u8], exit: bool| {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&job.handle).unwrap();
        print_chunked(tx, seq, bytes);
        if exit {
            send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
        }
    };
    let background = serde_json::json!({"command": "echo done-out", "background": true});

    rig.shell.call(&ctx(&rig, "b1"), background.clone()).await.unwrap();
    let job = rig.runtime.get(&owner, "task-b1").unwrap();
    let printed = numbered_lines(0..200_000);
    print(&job, &printed, true);
    job.settled().await;
    let waited = body(rig.task.call(&ctx(&rig, "b2"), serde_json::json!({"action": "wait", "task_id": "task-b1"})).await);
    assert!(waited.contains("[stdout]\nline 0 x") && waited.contains(&omitted("199959", "12193.7")), "{waited:.600}");
    let tail = body(rig.task.call(&ctx(&rig, "b3"), serde_json::json!({"action": "read", "task_id": "task-b1", "output": "tail"})).await);
    // The replay's inner cut shares a budget with the header, whose outer marker names the log path, so its counts depend on
    // that path's length: the inner marker counts what of the replayed range (from the shown head to the end of what was
    // printed) the shown head and tail leave out.
    let (_, replayed) = tail.split_once(&omitted("198959", "12132.2")).unwrap_or_else(|| panic!("{tail:.600}"));
    let replayed = replayed.split_once('\n').unwrap().1;
    let (head, rest) = replayed.split_once("[… ").unwrap_or_else(|| panic!("no inner omission: {tail:.600}"));
    let (marker, tail_rows) = rest.split_once('\n').unwrap();
    assert!(printed.ends_with(tail_rows.as_bytes()), "the tail is the end of the output: {tail_rows:.200}");
    let start = printed.windows(head.len()).rposition(|window| window == head.as_bytes()).expect("the head is printed output");
    let range = &printed[start..];
    assert_eq!(range.iter().filter(|&&b| b == b'\n').count(), 200_000 - 198_959, "the replay starts where its outer marker ends");
    let lines = range.iter().filter(|&&b| b == b'\n').count() - head.matches('\n').count() - tail_rows.matches('\n').count();
    let bytes = range.len() - head.len() - tail_rows.len();
    assert!(marker.starts_with(&format!("{lines} lines, {} omitted", super::text::format_kb(bytes as u64))), "{marker}");

    rig.shell.call(&ctx(&rig, "r1"), background).await.unwrap();
    let job = rig.runtime.get(&owner, "task-r1").unwrap();
    let first = numbered_lines(0..1000);
    print(&job, &first, false);
    while job.captured().0.len() < first.len() {
        tokio::task::yield_now().await;
    }
    rig.task.call(&ctx(&rig, "r2"), serde_json::json!({"action": "read", "task_id": "task-r1"})).await.unwrap();
    print(&job, &numbered_lines(1000..200_000), true);
    job.settled().await;
    let resumed = body(rig.task.call(&ctx(&rig, "r3"), serde_json::json!({"action": "read", "task_id": "task-r1"})).await);
    assert!(resumed.contains("[stdout]\nline 1000 x") && resumed.contains(&omitted("198959", "12135.2")), "{resumed:.600}");
}
/// A runtime whose job clock and task registry share one movable clock, with a finished background job `task-x1` of owner `t`.
async fn finished_background_job() -> (Rig, Arc<ExecRuntime>, Arc<std::sync::atomic::AtomicU64>, Arc<Job>) {
    let rig = rig();
    let now = Arc::new(std::sync::atomic::AtomicU64::new(golden_ms()));
    let mut config = rig.runtime.config.clone_for_test();
    let clock = now.clone();
    config.now_ms = Arc::new({
        let clock = clock.clone();
        move || clock.load(std::sync::atomic::Ordering::SeqCst)
    });
    config.tasks = Arc::new(mixdog_spawn::tasks::TaskRegistry::new(Arc::new(Strips(tokio::sync::watch::channel(0u64).0)), move || {
        clock.load(std::sync::atomic::Ordering::SeqCst)
    }));
    let runtime = ExecRuntime::new(config);
    let shell = ShellTool::new(runtime.clone());
    shell.call(&ctx(&rig, "x1"), serde_json::json!({"command": "echo done-out", "background": true})).await.unwrap();
    let job = runtime.get(&ThreadId::from("t"), "task-x1").unwrap();
    {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&job.handle).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }
    job.settled().await;
    (rig, runtime, now, job)
}
/// A finished background job that left the runtime after its retention takes its row in the task registry with it: nothing else
/// would ever release it.
#[tokio::test]
async fn an_expired_job_takes_its_registry_row_with_it() {
    let (_rig, runtime, now, _job) = finished_background_job().await;
    let owner = ThreadId::from("t");
    assert_eq!(runtime.config.tasks.list().len(), 1);
    now.store(golden_ms() + 31 * 60 * 1000, std::sync::atomic::Ordering::SeqCst);
    assert!(runtime.get(&owner, "task-x1").is_none());
    assert!(runtime.config.tasks.list().is_empty());
}
/// A cancelled job whose descendants survive is held with its termination unconfirmed: its job and row stay past the retention, so it
/// can still be listed and stopped.
#[tokio::test]
async fn a_job_with_unconfirmed_termination_outlives_its_retention() {
    let (_rig, runtime, now, _job) = finished_background_job().await;
    let owner = ThreadId::from("t");
    runtime.config.tasks.set_termination_unconfirmed("task-x1", true).unwrap();
    now.store(golden_ms() + 31 * 60 * 1000, std::sync::atomic::Ordering::SeqCst);
    assert!(runtime.get(&owner, "task-x1").is_some());
    assert!(runtime.config.tasks.get("task-x1").is_some());
}
/// The row goes when the strip stops listing it (its own deadline, one millisecond past the retention), not a millisecond before.
#[tokio::test]
async fn a_row_the_strip_still_lists_is_not_released() {
    let (_rig, runtime, now, _job) = finished_background_job().await;
    let owner = ThreadId::from("t");
    let finished = runtime.config.tasks.get("task-x1").unwrap().finished_at_ms.unwrap();
    now.store(finished + mixdog_spawn::tasks::FINISHED_RETENTION_MS, std::sync::atomic::Ordering::SeqCst);
    assert!(runtime.get(&owner, "task-x1").is_some());
    assert!(runtime.config.tasks.get("task-x1").is_some());
    now.store(finished + mixdog_spawn::tasks::FINISHED_RETENTION_MS + 1, std::sync::atomic::Ordering::SeqCst);
    assert!(runtime.get(&owner, "task-x1").is_none());
    assert!(runtime.config.tasks.get("task-x1").is_none());
}
/// A tail replay leaves a task's read cursor where the last read stopped (`readShellTaskOutput`: an explicit tail read never
/// changes the incremental cursor), so the next `new` read still shows what no earlier one delivered.
#[tokio::test]
async fn a_tail_replay_leaves_the_next_read_where_the_last_one_stopped() {
    let rig = rig();
    rig.shell.call(&ctx(&rig, "a"), serde_json::json!({"command": "echo done-out", "background": true})).await.unwrap();
    let job = rig.runtime.get(&ThreadId::from("t"), "task-a").unwrap();
    // `echo done-out` in the background prints what the test sends it.
    let print = |bytes: &[u8]| {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&job.handle).unwrap();
        print_chunked(tx, seq, bytes);
    };
    let read = |output: &str| serde_json::json!({"action": "read", "task_id": "task-a", "output": output});

    print(b"alpha-out\n".as_slice());
    while job.captured().0.len() < "alpha-out\n".len() {
        tokio::task::yield_now().await;
    }
    let first = body(rig.task.call(&ctx(&rig, "r1"), read("new")).await);
    assert!(first.contains("[stdout]\nalpha-out"), "{first}");
    print(b"beta-out\n".as_slice());
    while job.captured().0.len() < "alpha-out\nbeta-out\n".len() {
        tokio::task::yield_now().await;
    }
    let tail = body(rig.task.call(&ctx(&rig, "r2"), read("tail")).await);
    assert!(tail.contains("[stdout]\nalpha-out\nbeta-out"), "{tail}");
    let next = body(rig.task.call(&ctx(&rig, "r3"), read("new")).await);
    assert!(next.contains("[stdout]\nbeta-out") && !next.contains("alpha-out"), "{next}");
}
/// Every finished shell call — failed or refused included — tells the turn review the folder it
/// ran in (Node `noteCommandToolSettled(effectiveToolCwd(...))` → `noteTurnWorktreeChange([cwd])`),
/// and the end of a background task does too (`completeBackgroundTask`).
#[tokio::test]
async fn a_settled_shell_command_notes_its_folder_for_the_turn_review() {
    let rig = rig();
    let session = rig.dir.path().to_string_lossy().into_owned();
    let notes = || rig.review.notes.lock().unwrap().clone();
    rig.shell.call(&ctx(&rig, "n1"), serde_json::json!({"command": "echo hi"})).await.unwrap();
    // A folder that does not exist fails the call, and the folder is still noted, resolved.
    rig.shell.call(&ctx(&rig, "n2"), serde_json::json!({"command": "echo hi", "cwd": "sub/../gone"})).await.unwrap_err();
    // So does a refused command and an invalid call.
    rig.shell.call(&ctx(&rig, "n3"), serde_json::json!({"command": "shutdown now"})).await.unwrap_err();
    rig.shell.call(&ctx(&rig, "n4"), serde_json::json!({"nope": 1})).await.unwrap_err();
    let gone = rig.dir.path().join("gone").to_string_lossy().into_owned();
    assert_eq!(notes(), vec![Some(vec![session.clone()]), Some(vec![gone]), Some(vec![session.clone()]), Some(vec![session.clone()])]);

    rig.shell.call(&ctx(&rig, "a"), serde_json::json!({"command": "echo done-out", "background": true})).await.unwrap();
    assert_eq!(notes().len(), 5);
    {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.values_mut().find(|(tx, _)| !tx.is_closed()).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }
    rig.runtime.get(&ThreadId::from("t"), "task-a").unwrap().settled().await;
    assert_eq!(notes().len(), 6);
    assert_eq!(notes()[5], Some(vec![session]));
}
/// A promoted command that hits its run limit says how much of the limit was left at promotion
/// (Node: `error: timed out after 985 ms`, counted from the process start). On the paused clock a busy machine adds
/// nothing to the hold of `wait_ms`.
#[tokio::test(start_paused = true)]
async fn a_promoted_command_that_hits_its_limit_reports_the_remainder() {
    let mut rig = rig();
    let begun = tokio::time::Instant::now();
    let mut config = rig.runtime.config.clone_for_test();
    config.now_ms = Arc::new(move || golden_ms() + begun.elapsed().as_millis() as u64);
    rig.runtime = ExecRuntime::new(config);
    rig.shell = ShellTool::new(rig.runtime.clone());
    rig.task = TaskTool::new(rig.runtime.clone());
    rig.shell.call(&ctx(&rig, "l1"), serde_json::json!({"command": "run-limited", "timeout_ms": 4000, "wait_ms": 1000})).await.unwrap();
    let c = ctx(&rig, "l2");
    rig.task.call(&c, serde_json::json!({"action": "cancel", "task_id": "task-l1"})).await.unwrap();
    let read = body(rig.task.call(&c, serde_json::json!({"action": "read", "task_id": "task-l1"})).await);
    assert!(read.contains("status: failed\nexit_code: 124\ntimed_out: true\n"), "{read}");
    let left = regex::Regex::new(r"error: timed out after (\d+) ms").unwrap().captures(&read).unwrap()[1].parse::<u64>().unwrap();
    assert!((2900..=3000).contains(&left), "{left}: {read}");
}
/// A running task quiet past the threshold says so on read, in the digest and in the list; any
/// output resets the clock. Derived from the last output on read — no timer.
#[tokio::test]
async fn a_quiet_running_task_carries_the_silence_warning() {
    let rig = rig();
    let now = Arc::new(std::sync::atomic::AtomicU64::new(golden_ms()));
    let mut config = rig.runtime.config.clone_for_test();
    let clock = now.clone();
    config.now_ms = Arc::new(move || clock.load(std::sync::atomic::Ordering::SeqCst));
    let runtime = ExecRuntime::new(config);
    let (shell, task) = (ShellTool::new(runtime.clone()), TaskTool::new(runtime));
    shell.call(&ctx(&rig, "q1"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    let c = ctx(&rig, "q2");
    let fresh = body(task.call(&c, serde_json::json!({"action": "read", "task_id": "task-q1"})).await);
    assert!(!fresh.contains("output_silence"), "{fresh}");
    now.store(golden_ms() + 601_000, std::sync::atomic::Ordering::SeqCst);
    let read = body(task.call(&c, serde_json::json!({"action": "read", "task_id": "task-q1"})).await);
    assert!(read.contains("\noutput_silence: no output for 10m — may be hung; inspect or cancel\nlogs: "), "{read}");
    let listed = body(task.call(&c, serde_json::json!({"action": "list"})).await);
    assert!(listed.ends_with("[output silence]\n- task-q1 no output for 10m — may be hung; inspect or cancel"), "{listed}");
}
#[tokio::test]
async fn non_zero_exit_keeps_output_and_code() {
    let rig = rig();
    let text = body(rig.shell.call(&ctx(&rig, "c1"), serde_json::json!({"command": "fail"})).await);
    assert_eq!(text, "[exit code: 3]\n\nboom\n");
}
#[tokio::test]
async fn time_limit_is_a_deadline_error_with_node_status_text() {
    let rig = rig();
    let err = rig.shell.call(&ctx(&rig, "c1"), serde_json::json!({"command": "timeout", "timeout_ms": 5})).await.unwrap_err();
    assert!(matches!(err.code, ToolErrorCode::DeadlineExceeded { partial: true }));
    assert_eq!(
        err.message_for_model,
        "Error: [shell-run-failed] [timeout: 5ms signal: SIGKILL cause: timeout] — command killed; partial effects may remain\n\n(no output)"
    );
}
#[tokio::test]
async fn wmic_is_rewritten_for_powershell_with_a_hard_30s_cap_and_refused_without_get() {
    let rig = rig();
    let mut config = rig.runtime.config.clone_for_test();
    config.powershell = true;
    let runtime = ExecRuntime::new(config);
    let (shell, task) = (ShellTool::new(runtime.clone()), TaskTool::new(runtime));
    let err = shell.call(&ctx(&rig, "w1"), serde_json::json!({"command": "wmic process"})).await.unwrap_err();
    assert_eq!(
        err.message_for_model,
        "Error: [shell-tool-failed] wmic process commands are disabled because WMIC can stall for minutes; use PowerShell Get-CimInstance/Get-Process instead."
    );
    shell.call(&ctx(&rig, "w2"), serde_json::json!({"command": "wmic process get name", "background": true})).await.unwrap();
    let listed = body(task.call(&ctx(&rig, "w3"), serde_json::json!({"action": "list"})).await);
    assert!(listed.contains("shell/shell running label=powershell.exe -NoProfile -EncodedCommand "), "{listed}");
}
/// A command that finished but left processes running hands them over as a tracked task.
#[tokio::test]
async fn surviving_descendants_become_a_tracked_task_that_cancels_and_completes() {
    let rig = rig();
    let watch = FakeSurvivors::new(true);
    let mut config = rig.runtime.config.clone_for_test();
    config.survivors = Some(watch.clone());
    let runtime = ExecRuntime::new(config);
    let (shell, task) = (ShellTool::new(runtime.clone()), TaskTool::new(runtime));
    let text = body(shell.call(&ctx(&rig, "s1"), serde_json::json!({"command": "echo hi"})).await);
    assert_eq!(
        text,
        "[exit code: 0]\n⚠️ the command finished but left descendants running: they are tracked as the task below, and `task cancel` terminates them.\nbackground task\ntask_id: task-s1\nlabel: echo hi\nstatus: running\nstarted: 2026-01-02T03:04:05.678Z\n\nhi\n"
    );
    let c = ctx(&rig, "s2");
    let listed = body(task.call(&c, serde_json::json!({"action": "list"})).await);
    assert_eq!(listed, "background tasks: 1\n- task-s1 shell/shell running label=echo hi");
    let cancelled = body(task.call(&c, serde_json::json!({"action": "cancel", "task_id": "task-s1"})).await);
    assert_eq!(cancelled, "status: completed\ntask_id: task-s1\ncancelled: shell/shell");
    let read = body(task.call(&c, serde_json::json!({"action": "read", "task_id": "task-s1"})).await);
    assert!(read.contains("status: cancelled") && read.ends_with("error: cancelled by task control"), "{read}");
}
/// `renderBackgroundTaskList`: a failed shell job's list row carries its cause as ` error=…`.
#[tokio::test]
async fn task_list_names_the_error_of_a_failed_shell_job() {
    let rig = rig();
    rig.shell.call(&ctx(&rig, "f1"), serde_json::json!({"command": "run-limited", "timeout_ms": 4000, "wait_ms": 1000})).await.unwrap();
    let c = ctx(&rig, "f2");
    // The kill reaches a process with a run limit, which ends it as a time-limit failure.
    rig.task.call(&c, serde_json::json!({"action": "cancel", "task_id": "task-f1"})).await.unwrap();
    let listed = body(rig.task.call(&c, serde_json::json!({"action": "list"})).await);
    assert!(listed.contains("shell/shell failed label=run-limited error=timed out"), "{listed}");
}
#[tokio::test]
async fn survivors_that_resist_the_kill_keep_the_task_pending() {
    let rig = rig();
    let watch = FakeSurvivors::new(false);
    let mut config = rig.runtime.config.clone_for_test();
    config.survivors = Some(watch);
    let runtime = ExecRuntime::new(config);
    let (shell, task) = (ShellTool::new(runtime.clone()), TaskTool::new(runtime));
    shell.call(&ctx(&rig, "s1"), serde_json::json!({"command": "echo hi"})).await.unwrap();
    let out = body(task.call(&ctx(&rig, "s2"), serde_json::json!({"action": "cancel", "task_id": "task-s1"})).await);
    assert_eq!(
        out,
        "status: cancel-pending\ntask_id: task-s1\nthe kill was sent and the command itself exited, but processes it started are still alive. They keep being terminated and stay tracked (the folder stays held) until they are gone; re-run task cancel or task read to check again."
    );
}
/// A runtime over `watch` and the survivors task `task-s1` an `echo hi` left behind.
async fn survivors_rig(rig: &Rig, watch: Arc<FakeSurvivors>) -> (ShellTool, TaskTool, Arc<ExecRuntime>, Arc<Job>) {
    let mut config = rig.runtime.config.clone_for_test();
    config.survivors = Some(watch);
    let runtime = ExecRuntime::new(config);
    let (shell, task) = (ShellTool::new(runtime.clone()), TaskTool::new(runtime.clone()));
    shell.call(&ctx(rig, "s1"), serde_json::json!({"command": "echo hi"})).await.unwrap();
    let tracked = runtime.get(&ThreadId::from("t"), "task-s1").unwrap();
    (shell, task, runtime, tracked)
}
async fn view(task: &TaskTool, rig: &Rig, call: &str, args: JsonValue) -> String {
    node_view(&body(task.call(&ctx(rig, call), args).await), "task-s1")
}
/// A cancel whose kill could not confirm the survivors gone holds the row and keeps terminating on every observation pass,
/// until a re-observation finds none: then the hold ends.
#[tokio::test]
async fn an_unconfirmed_cancel_keeps_terminating_on_every_pass_until_the_survivors_are_gone() {
    let rig = rig();
    let watch = FakeSurvivors::new(false);
    let (_, task, runtime, tracked) = survivors_rig(&rig, watch.clone()).await;
    let pending = body(task.call(&ctx(&rig, "c1"), serde_json::json!({"action": "cancel", "task_id": "task-s1"})).await);
    assert!(pending.starts_with("status: cancel-pending\n"), "{pending}");
    let held = |runtime: &ExecRuntime| runtime.config.tasks.get("task-s1").unwrap();
    assert!(held(&runtime).termination_unconfirmed, "the row is held while the processes are not confirmed gone");
    assert_eq!(held(&runtime).status, mixdog_spawn::tasks::TaskStatus::Cancelled, "the registry state is terminal at the cancel");
    assert_eq!(watch.kills.load(std::sync::atomic::Ordering::SeqCst), 1);
    // The next pass of the observation (Node's TERMINATION_RECHECK_MS) terminates them again; this time it works.
    watch.kill_works.store(true, std::sync::atomic::Ordering::SeqCst);
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_millis(5_000)).await;
    tracked.settled().await;
    assert_eq!(watch.kills.load(std::sync::atomic::Ordering::SeqCst), 2);
    assert!(!held(&runtime).termination_unconfirmed, "confirmed gone ends the hold");
}
/// A survivors task cancelled through `task` ends without a notice to its owner (Node's `cancelBackgroundTask` of a task
/// registered without `notifyOnCancel`); one whose processes end on their own tells its owner that it completed.
#[tokio::test]
async fn only_a_survivors_task_that_ends_on_its_own_notifies_its_owner() {
    for cancel in [true, false] {
        let owner = Arc::new(OwnerNotices::default());
        let rig = rig_full(Arc::new(OsPromptElevation), Some(owner.clone()));
        let watch = FakeSurvivors::new(true);
        let (_, task, _, tracked) = survivors_rig(&rig, watch.clone()).await;
        if cancel {
            task.call(&ctx(&rig, "c1"), serde_json::json!({"action": "cancel", "task_id": "task-s1"})).await.unwrap();
        } else {
            watch.gone.notify_one();
        }
        tracked.settled().await;
        let want = if cancel { Vec::new() } else { vec![("t".to_owned(), "shell/task-s1/completed".to_owned())] };
        assert_eq!(*owner.0.lock().unwrap(), want, "cancelled: {cancel}");
    }
}
/// The tracked task started with the command, not when its survivors were observed (`trackSurvivingDescendants` passes
/// the command's `startedAtMs`): a clock that moves a second per reading shows the first reading, not a later one.
#[tokio::test]
async fn a_survivors_task_starts_when_its_command_started() {
    let rig = rig();
    let mut config = rig.runtime.config.clone_for_test();
    config.survivors = Some(FakeSurvivors::new(true));
    let clock = Arc::new(std::sync::atomic::AtomicU64::new(golden_ms()));
    config.now_ms = Arc::new({
        let clock = clock.clone();
        move || clock.fetch_add(1000, std::sync::atomic::Ordering::SeqCst)
    });
    let runtime = ExecRuntime::new(config);
    let started = body(ShellTool::new(runtime).call(&ctx(&rig, "s1"), serde_json::json!({"command": "echo hi"})).await);
    assert!(started.contains("\nstarted: 2026-01-02T03:04:05.678Z\n"), "{started}");
    assert!(clock.load(std::sync::atomic::Ordering::SeqCst) > golden_ms() + 1000, "the clock moved on before the survivors were observed");
}
/// Regression (item 2): after a restart, a terminal `.owner.json` record is never treated as
/// process-tree-gone unless a survivor observer confirmed no descendants remain.
#[tokio::test]
async fn kept_status_requires_process_tree_gone_after_survivor_check() {
    let cancel = CancellationToken::new();
    let owner = ThreadId::from("t");

    // 1. Without a survivor observer, finishing writes `processTreeGone: false` -> `kept_status` is `Some(None)`.
    let rig_no_watch = rig();
    let shell_no_watch = ShellTool::with_background(rig_no_watch.runtime.clone(), true);
    let out_nw = shell_no_watch.call(&ctx(&rig_no_watch, "nw1"), serde_json::json!({"command": "node fixture.js", "background": true})).await;
    let out_nw_text = body(out_nw);
    let job_nw = rig_no_watch.runtime.get_by_id("task-nw1").unwrap_or_else(|| panic!("job missing; call returned: {out_nw_text}"));
    rig_no_watch.processes.kill(&job_nw.handle).unwrap();
    job_nw.settled().await;
    assert_eq!(rig_no_watch.runtime.kept_status(&owner, "task-nw1", &cancel).await, Some(None));

    // 2. With a survivor observer and live survivors on a detached background job, `kept_status`
    //    stays `Some(None)` while survivors live, and becomes `Some(Some(Completed))` only after
    //    `finish_survivors` confirms them gone.
    let rig_watch = rig();
    let watch = FakeSurvivors::new(true);
    let mut config = rig_watch.runtime.config.clone_for_test();
    config.survivors = Some(watch.clone());
    let runtime = ExecRuntime::new(config);
    let shell = ShellTool::with_background(runtime.clone(), true);
    let _ = shell.call(&ctx(&rig_watch, "s1"), serde_json::json!({"command": "node fixture.js", "background": true})).await.unwrap();
    let job_s1 = runtime.get_by_id("task-s1").expect("job");
    {
        let mut senders = rig_watch.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&job_s1.handle).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }
    job_s1.settled().await;
    let tracked = runtime.get(&owner, "task-s1").expect("tracked survivors job");
    assert!(tracked.survivors);
    assert_eq!(runtime.kept_status(&owner, "task-s1", &cancel).await, Some(None));
    watch.gone.notify_one();
    tracked.settled().await;
    assert_eq!(runtime.kept_status(&owner, "task-s1", &cancel).await, Some(Some(JobStatus::Completed)));
}
/// Legacy programs write in the OEM code page; on a CP949 host the bytes are decoded, not garbled.
#[tokio::test]
async fn cp949_output_is_decoded_with_the_oem_page() {
    let rig = rig();
    let mut config = rig.runtime.config.clone_for_test();
    config.oem = Some("euc-kr");
    let shell = ShellTool::new(ExecRuntime::new(config));
    let text = body(shell.call(&ctx(&rig, "k1"), serde_json::json!({"command": "korean"})).await);
    assert_eq!(text, "[exit code: 0]\n\n한글 출력\n");
    // The default host decodes UTF-8 (the invalid bytes become U+FFFD).
    let text = body(rig.shell.call(&ctx(&rig, "k2"), serde_json::json!({"command": "korean"})).await);
    assert!(text.contains('\u{FFFD}'), "{text}");
}
#[tokio::test]
async fn a_search_that_found_nothing_is_marked_no_match() {
    let rig = rig();
    let text = body(rig.shell.call(&ctx(&rig, "c1"), serde_json::json!({"command": "grep x f"})).await);
    // The guard adds no pointer to the grep tool: this session offers no tool information, so nothing is proven covered.
    assert_eq!(text, "[exit code: 1]\n[outcome: no-match]\n\n(no output)");
}
#[tokio::test]
async fn repeated_output_is_compacted_and_the_full_capture_is_archived() {
    let rig = rig();
    let text = body(rig.shell.call(&ctx(&rig, "c1"), serde_json::json!({"command": "repeat"})).await);
    assert!(text.starts_with("[exit code: 0]\n\ntick\n... [previous line repeated 199 more times]\n\n\n[lossless compact: consecutive-duplicates; full captured output preserved]\n[full stdout: "), "{text}");
    assert!(text.ends_with(" (1000 bytes) — use read to recover]"), "{text}");
    let archived = std::fs::read_dir(rig.dir.path().join("data/tool-results/t")).unwrap().next().unwrap().unwrap();
    assert_eq!(std::fs::read_to_string(archived.path()).unwrap(), "tick\n".repeat(200));
}
#[tokio::test]
async fn a_destructive_command_gets_its_warning_after_the_status_line() {
    let rig = rig();
    let text = body(rig.shell.call(&ctx(&rig, "c1"), serde_json::json!({"command": "echo hi; git reset --hard"})).await);
    assert_eq!(text, "[exit code: 0]\n⚠️ may discard uncommitted changes\n\nhi; git reset --hard\n");
}
#[tokio::test]
async fn the_exec_policy_refuses_before_anything_is_spawned() {
    let rig = rig();
    let err = rig.shell.call(&ctx(&rig, "c1"), serde_json::json!({"command": "shutdown now"})).await.unwrap_err();
    assert_eq!(
        err.message_for_model,
        "Error: [shell-tool-failed] command blocked by exec policy — destructive or system-destabilising pattern (hard block) [rule hard-block]"
    );
    assert!(rig.processes.senders.lock().unwrap().is_empty());
}
#[tokio::test]
async fn promotion_arms_the_background_limit_without_setting_a_foreground_deadline() {
    let rig = rig();
    let shell = ShellTool::with_background(rig.runtime.clone(), true);
    let env = |key: &str| (key == "MIXDOG_SHELL_BACKGROUND_MAX_MS").then(|| "5000".to_owned());
    let out = shell.run(&ctx(&rig, "promo"), serde_json::json!({"command": "node fixture.js", "background": true}), false, &env).await;
    assert!(body(out).contains("task_id: task-promo"));
    assert_eq!(*rig.processes.spawn_limits.lock().unwrap(), [None]);
    let limits = rig.processes.promotion_limits.lock().unwrap();
    assert!(matches!(&limits[..], [(handle, limit)] if handle.0 == "task-promo" && !limit.is_zero() && limit.as_millis() <= 5000));
}

#[tokio::test]
async fn a_foreground_only_shell_rejects_background_options_before_starting() {
    let rig = rig();
    let shell = ShellTool::with_background(rig.runtime.clone(), false);
    for (field, value) in [("background", serde_json::json!(true)), ("wait_ms", serde_json::json!(1000))] {
        let mut args = serde_json::json!({"command": "echo hi"});
        args[field] = value;
        let error = shell.call(&ctx(&rig, "foreground"), args).await.unwrap_err();
        assert!(matches!(error.code, ToolErrorCode::InvalidArgs { field: actual, .. } if actual == field));
        assert!(shell.spec().input_schema["properties"].get(field).is_none());
    }
    assert!(rig.processes.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn held_command_moves_to_background_and_task_cancels_it() {
    let rig = rig();
    let text = body(rig.shell.call(&ctx(&rig, "c1"), serde_json::json!({"command": "sleep 100", "background": true})).await);
    assert!(text.ends_with("\nstarted in the background; still running. Its result is delivered automatically when it finishes."), "{text}");
    assert!(!text.contains("since you last saw it"), "{text}");
    let c = ctx(&rig, "c2");
    let cancelled = body(rig.task.call(&c, serde_json::json!({"action": "cancel", "task_id": "task-c1"})).await);
    assert_eq!(cancelled, "status: completed\ntask_id: task-c1\ncancelled: shell/shell");
    let read = body(rig.task.call(&c, serde_json::json!({"action": "read", "task_id": "task-c1"})).await);
    assert!(read.contains("status: cancelled\nexit_code: 137\n"), "{read}");
    assert!(read.ends_with("\n\n(no new output)"), "{read}");
}
/// A command moved to the background is work its owner waits on until it ends; another owner's, and an ended one, are not.
#[tokio::test]
async fn a_background_command_is_work_its_owner_waits_on_until_it_ends() {
    let rig = rig();
    let owner = ThreadId::from("t");
    assert!(!rig.runtime.has_active(&owner, false), "nothing is running yet");
    rig.shell.call(&ctx(&rig, "c1"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    assert!(rig.runtime.has_active(&owner, true));
    assert!(rig.runtime.has_active(&owner, false));
    assert!(!rig.runtime.has_active(&ThreadId::from("other"), false));
    assert_eq!(rig.runtime.active(&owner, true), [("task-c1".to_owned(), "sleep 100".to_owned())], "named by its id and what it runs");
    assert!(rig.runtime.active(&ThreadId::from("other"), true).is_empty());
    rig.task.call(&ctx(&rig, "c2"), serde_json::json!({"action": "cancel", "task_id": "task-c1"})).await.unwrap();
    assert!(!rig.runtime.has_active(&owner, false), "an ended task is not work");
    assert!(rig.runtime.active(&owner, false).is_empty());
}
/// Starts a background command with `notify` in its call options and cancels it through `task`,
/// the end the detached job reports.
async fn background_end(notify: Option<ToolNotify>, owner: &Arc<OwnerNotices>) {
    let rig = rig_full(Arc::new(OsPromptElevation), Some(owner.clone()));
    let mut start = ctx(&rig, "c1");
    start.options.notify = notify;
    rig.shell.call(&start, serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    rig.task.call(&ctx(&rig, "c2"), serde_json::json!({"action": "cancel", "task_id": "task-c1"})).await.unwrap();
    for _ in 0..200 {
        if rig.runtime.get(&ThreadId::from("t"), "task-c1").is_some_and(|j| j.status() != JobStatus::Running) {
            break;
        }
        tokio::task::yield_now().await;
    }
    mixdog_rt::time::sleep(std::time::Duration::from_millis(50)).await;
}
/// A hook that declines (`false`) falls through to the owner, as Node's `enqueueFallback` does; a
/// call without a hook goes straight to the owner.
#[tokio::test(start_paused = true)]
async fn a_declined_or_missing_hook_falls_back_to_the_owner() {
    let owner = Arc::new(OwnerNotices::default());
    let declined = ToolNotify(Arc::new(|_: &str, _: &JsonValue| false));
    background_end(Some(declined), &owner).await;
    background_end(None, &owner).await;
    assert_eq!(*owner.0.lock().unwrap(), vec![("t".to_owned(), "shell/task-c1/cancelled".to_owned()); 2]);
}
#[tokio::test]
async fn a_wait_ends_the_moment_the_session_reports_user_input() {
    let rig = rig();
    rig.shell.call(&ctx(&rig, "c1"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    let c = ctx(&rig, "c2");
    let hub = rig.runtime.config.wake.clone();
    let waiter = rig.task.call(&c, serde_json::json!({"action": "wait", "task_id": "task-c1", "timeout_ms": 3_600_000}));
    let wake = async {
        while hub.active_waits(&ThreadId::from("t")) == 0 {
            tokio::task::yield_now().await;
        }
        hub.user_input(&ThreadId::from("t"));
    };
    let (waited, ()) = tokio::join!(waiter, wake);
    assert!(body(waited).ends_with("\n\nWait ended by new user input; task still running in the background. Answer the message before any further wait."));
}
/// A wait does not start while a user message waits undelivered; once the session reports it delivered, a wait
/// starts and runs to its ceiling.
#[tokio::test(start_paused = true)]
async fn a_wait_refuses_only_while_a_user_message_is_undelivered() {
    let rig = rig();
    rig.shell.call(&ctx(&rig, "c1"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    let hub = rig.runtime.config.wake.clone();
    let t = ThreadId::from("t");
    let wait = |id: &'static str| async {
        let c = ctx(&rig, id);
        rig.task.call(&c, serde_json::json!({"action": "wait", "task_id": "task-c1", "timeout_ms": 10_000})).await
    };
    hub.user_input(&t);
    assert!(body(wait("w1").await).starts_with("Not waiting: a user message is waiting"));
    hub.sync_pending(&t, false);
    let waited = body(wait("w2").await);
    assert!(waited.contains("status: running") && waited.contains("Wait ceiling reached"), "{waited}");
}
#[tokio::test]
async fn cwd_must_be_an_existing_directory() {
    let rig = rig();
    let err = rig.shell.call(&ctx(&rig, "c1"), serde_json::json!({"command": "echo x", "cwd": "missing-dir"})).await.unwrap_err();
    assert!(matches!(err.code, ToolErrorCode::NotFound { .. }));
    assert!(err.message_for_model.starts_with("Error: [shell-tool-failed] shell cwd \""));
    assert!(err.message_for_model.ends_with("missing-dir\" does not exist"));
}
/// Node resolves the `cwd` argument (`resolve(sessionCwd, cwd)`), so `.` and `..` fold: the folder the
/// command runs in, the one a job is recorded under and the one the error names are one spelling.
#[tokio::test]
async fn cwd_is_folded_like_a_resolved_path() {
    let rig = rig();
    let err = rig.shell.call(&ctx(&rig, "c2"), serde_json::json!({"command": "echo x", "cwd": "a/../b/./missing-dir"})).await.unwrap_err();
    let named = err.message_for_model.rsplit_once("shell cwd \"").expect("names the folder").1;
    assert!(!named.contains("..") && !named.contains("/./") && !named.contains("\\.\\"), "{named}");
    assert!(named.ends_with(&format!("b{}missing-dir\" does not exist", std::path::MAIN_SEPARATOR)), "{named}");
}
/// A rig on a Windows PowerShell host: the run goes with the UTF-8 console preamble and the
/// `mixdog-skill-node` function, and the skill launchers are written for the installation.
fn windows_powershell_rig() -> (Rig, ShellTool) {
    let rig = rig();
    let mut config = rig.runtime.config.clone_for_test();
    config.windows = true;
    config.powershell = true;
    config.shell = Arc::new(FixedShell("powershell.exe".into()));
    config.skill_runtime = Some(skill_runtime());
    let shell = ShellTool::new(ExecRuntime::new(config));
    (rig, shell)
}
/// A script whose write to PowerShell's input fails is never run in part: its input is left open (the bootstrap reads
/// to the end before it compiles, so it runs nothing), the tree is ended, and the call fails.
#[tokio::test]
async fn a_script_that_could_not_be_written_whole_is_ended_unrun_and_the_call_fails() {
    let (rig, shell) = windows_powershell_rig();
    rig.processes.refuse_write.store(true, std::sync::atomic::Ordering::SeqCst);
    let error = shell.call(&ctx(&rig, "w1"), serde_json::json!({"command": "echo hi"})).await.unwrap_err();
    assert_eq!(
        error.message_for_model,
        "Error: [shell-tool-failed] [stdin write failed]\n\nthe command could not be passed whole to the shell, so it was not run"
    );
    let handle = ProcessHandle::from("task-w1");
    assert!(rig.processes.closed.lock().unwrap().is_empty(), "the input of a part-written script is never closed");
    assert_eq!(*rig.processes.killed.lock().unwrap(), [handle]);
}
#[tokio::test]
async fn a_powershell_command_gets_the_utf8_preamble_and_the_skill_function() {
    let (rig, shell) = windows_powershell_rig();
    shell.call(&ctx(&rig, "p1"), serde_json::json!({"command": "echo hi", "background": true})).await.unwrap();
    let (spec, _) = rig.processes.seen.lock().unwrap()[0].clone();
    let CommandSpec::Shell { script, shell: Some(program) } = spec else { panic!("{spec:?}") };
    assert_eq!(program, "powershell.exe");
    assert_eq!(script, super::invocation::POWERSHELL_BOOTSTRAP);
    assert!(script.contains("[Console]::OutputEncoding=[System.Text.UTF8Encoding]::new($false)"));
    assert!(script.contains("$OutputEncoding=[System.Text.UTF8Encoding]::new($false)"));
    assert_eq!(
        rig.processes.fed.lock().unwrap()[0],
        super::invocation::frame_powershell_with_setup(&super::invocation::render_powershell_skill_function(&skill_runtime()), "echo hi")
    );
    // The launcher files exist for this installation and their directory leads PATH.
    let installed = std::path::PathBuf::from(super::invocation::skill_launcher_dir(&skill_runtime(), &rig.dir.path().join("data").to_string_lossy()));
    assert!(installed.join("mixdog-skill-node.cmd").is_file());
    let (_, env) = rig.processes.seen.lock().unwrap()[0].clone();
    let path = env.set.iter().find(|(k, _)| k == "PATH" || k.eq_ignore_ascii_case("path")).unwrap();
    assert!(path.1.starts_with(&format!("{};", installed.display())), "{}", path.1);
}
/// The default program is probed once and kept; a setting change drops it, so the next spawn
/// probes again (Node's `setConfiguredShell` clearing `_resolvedShell`); an unchanged value keeps it.
#[tokio::test]
async fn a_setting_change_makes_the_next_spawn_resolve_the_default_again() {
    let rig = rig();
    let source = Arc::new(ChangingShell::default());
    let mut config = rig.runtime.config.clone_for_test();
    config.windows = true;
    config.powershell = true;
    config.shell = source.clone();
    let shell = ShellTool::new(ExecRuntime::new(config));
    // (setting before the spawn, program the spawn runs)
    for (n, (value, expected)) in [
        ("", "C:\\Host\\pwsh0.exe"),
        ("", "C:\\Host\\pwsh0.exe"),
        ("bash", "C:\\Host\\pwsh1.exe"),
        ("bash", "C:\\Host\\pwsh1.exe"),
        ("", "C:\\Host\\pwsh2.exe"),
    ]
    .into_iter()
    .enumerate()
    {
        source.set(value);
        shell.call(&ctx(&rig, &format!("r{n}")), serde_json::json!({"command": "echo hi", "background": true})).await.unwrap();
        let (spec, _) = rig.processes.seen.lock().unwrap()[n].clone();
        let CommandSpec::Shell { shell: Some(program), .. } = spec else { panic!("{spec:?}") };
        assert_eq!(program, expected, "spawn {n}");
    }
}
/// The "system shell" setting is read on every spawn: a change reaches the next command, and a
/// POSIX shell named on Windows leaves the default PowerShell (Node's `resolveShell`; the recorded
/// choices themselves are checked in `shell_choice`).
#[tokio::test]
async fn a_changed_system_shell_setting_reaches_the_next_spawn() {
    let rig = rig();
    let setting = Arc::new(ChangingShell::default());
    let mut config = rig.runtime.config.clone_for_test();
    config.windows = true;
    config.powershell = true;
    config.shell = setting.clone();
    let shell = ShellTool::new(ExecRuntime::new(config));
    // `MIXDOG_SHELL` only matters while the setting is empty, which no step here is.
    for (n, (value, expected)) in [
        ("pwsh", "pwsh"),
        ("D:\\Tools\\PowerShell\\pwsh.exe", "D:\\Tools\\PowerShell\\pwsh.exe"),
        ("bash", "C:\\Host\\pwsh2.exe"),
        ("powershell.exe", "powershell.exe"),
    ]
    .into_iter()
    .enumerate()
    {
        setting.set(value);
        shell.call(&ctx(&rig, &format!("s{n}")), serde_json::json!({"command": "echo hi", "background": true})).await.unwrap();
        let (spec, _) = rig.processes.seen.lock().unwrap()[n].clone();
        let CommandSpec::Shell { shell: Some(program), .. } = spec else { panic!("{spec:?}") };
        assert_eq!(program, expected, "setting {value:?}");
    }
}
/// The producer failed and the trailing filter matched nothing: the visible output is empty, so
/// the unfiltered tail from the tee is attached in the same call.
#[tokio::test]
async fn a_swallowing_filter_pipeline_gets_the_rescue_tail_and_its_tee_is_consumed() {
    let (rig, shell) = windows_powershell_rig();
    let text = body(shell.call(&ctx(&rig, "t1"), serde_json::json!({"command": "npm test 2>&1 | Select-Object -First 3"})).await);
    assert_eq!(
        text,
        "[exit code: 1]\n\n(no output)\n\n[filter-swallowed output rescue] the command failed but its trailing filter(s) matched nothing, so the visible output was empty. Unfiltered pipeline output (tail):\nboom\n"
    );
    assert!(!std::path::Path::new(&fed_tee(&rig)).exists(), "the tee file is deleted");
}

fn fed_tee(rig: &Rig) -> String {
    let script = rig.processes.fed.lock().unwrap()[0].clone();
    script.split("-FilePath '").nth(1).and_then(|r| r.split('\'').next()).unwrap().to_owned()
}

/// Runs the pipeline command and cancels its turn once the script has been fed to the process.
async fn run_cancelled_pipeline(rig: &Rig, shell: &ShellTool, id: &str) {
    let c = ctx(rig, id);
    let cancel = c.cancel.clone();
    let call = shell.call(&c, serde_json::json!({"command": "npm test 2>&1 | Select-Object -First 3"}));
    let abort = async {
        while rig.processes.fed.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
        cancel.cancel();
    };
    let (outcome, ()) = tokio::join!(call, abort);
    drop(outcome);
}

/// The turn is cancelled while the pipeline runs: the kill ends it and its tee file goes with it.
#[tokio::test]
async fn a_cancelled_commands_tee_file_is_removed() {
    let (rig, shell) = windows_powershell_rig();
    rig.processes.tee_keeps_running.store(true, std::sync::atomic::Ordering::SeqCst);
    run_cancelled_pipeline(&rig, &shell, "u0").await;
    assert!(!std::path::Path::new(&fed_tee(&rig)).exists(), "the tee file is deleted");
}
/// A kill that is not confirmed leaves the process possibly holding its tee file: the file stays
/// until the process is over, and then goes.
#[tokio::test(start_paused = true)]
async fn an_unconfirmed_kills_tee_file_is_removed_when_the_command_ends() {
    let rig = rig();
    let mut config = rig.runtime.config.clone_for_test();
    config.windows = true;
    config.powershell = true;
    config.shell = Arc::new(FixedShell("powershell.exe".into()));
    config.skill_runtime = Some(skill_runtime());
    let runtime = ExecRuntime::new(config);
    let shell = ShellTool::new(runtime.clone());
    rig.processes.tee_keeps_running.store(true, std::sync::atomic::Ordering::SeqCst);
    rig.processes.refuse_kill.store(true, std::sync::atomic::Ordering::SeqCst);
    run_cancelled_pipeline(&rig, &shell, "u1").await;
    let tee = fed_tee(&rig);
    assert!(std::path::Path::new(&tee).exists(), "the command may still hold the file");
    {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-u1".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Signal(9), killed: Some(KillReason::Requested) } });
    }
    runtime.cleanups_done().await;
    assert!(!std::path::Path::new(&tee).exists(), "the tee file outlived its command");
}
/// A POSIX bash command travels through the environment, not argv.
#[tokio::test]
async fn a_bash_command_is_delivered_through_the_environment() {
    let rig = rig();
    let mut config = rig.runtime.config.clone_for_test();
    config.shell = Arc::new(FixedShell("/bin/bash".into()));
    let shell = ShellTool::new(ExecRuntime::new(config));
    shell.call(&ctx(&rig, "b1"), serde_json::json!({"command": "echo hi", "background": true})).await.unwrap();
    let (spec, env) = rig.processes.seen.lock().unwrap()[0].clone();
    let CommandSpec::Shell { script, shell: Some(path) } = spec else { panic!("{spec:?}") };
    assert_eq!(path, "/bin/bash");
    assert_eq!(script, "eval \"${MIXDOG_SHELL_SCRIPT?mixdog: shell script was not delivered to the child}\"");
    assert!(env.set.contains(&("MIXDOG_SHELL_SCRIPT".to_owned(), "echo hi".to_owned())));
}
// ---- real processes through `mixdog_spawn::LocalProcessManager` ----

pub(super) fn real_rig() -> Rig {
    let mut rig = rig();
    rig.manager = Arc::new(mixdog_spawn::LocalProcessManager::new(rig.tokens.spawn_io, mixdog_spawn::ProcessConfig::default()));
    rig
}
/// The lanes are installed process-wide: this test needs a process of its own (nextest).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn thirty_shell_calls_start_and_record_while_io_maintenance_is_held() {
    use mixdog_rt::LaneToken;
    let (_executors, tokens) = mixdog_rt::exec::boot(mixdog_rt::exec::RtConfig::for_cores(4)).expect("the executors");
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let mut releases = Vec::new();
    for _ in 0..2 {
        let (release, held) = std::sync::mpsc::channel::<()>();
        let started = started_tx.clone();
        tokens
            .maintenance_io
            .submit(&CancellationToken::new(), move |_| {
                started.send(()).unwrap();
                let _ = held.recv_timeout(std::time::Duration::from_secs(120));
            })
            .expect("io-maintenance takes the holder");
        releases.push(release);
    }
    for _ in 0..2 {
        started_rx.recv_timeout(std::time::Duration::from_secs(60)).expect("both io-maintenance threads are held");
    }
    let rig = rig_on(tokens, Arc::new(OsPromptElevation), None);
    let calls = (0..30).map(|i| {
        let rig = &rig;
        async move { body(rig.shell.call(&ctx(rig, &format!("m{i}")), serde_json::json!({"command": format!("echo out{i}")})).await) }
    });
    let texts = mixdog_rt::time::timeout(std::time::Duration::from_secs(60), futures::future::join_all(calls))
        .await
        .expect("30 shell calls finish while io-maintenance is held");
    for (i, text) in texts.iter().enumerate() {
        assert_eq!(text, &format!("[exit code: 0]\n\nout{i}\n"));
        let log = rig.dir.path().join("l").join(format!("task-m{i}.stdout.log"));
        assert_eq!(std::fs::read_to_string(log).unwrap(), format!("out{i}\n"), "the log of call {i}");
    }
    drop(releases);
}
/// The executors are process-wide: this test needs a process of its own (nextest).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_held_log_writer_keeps_within_its_cap_and_loses_or_reorders_nothing() {
    use super::spill::LOG_PENDING_CAP;
    use futures::FutureExt;
    const CHUNK: usize = 16 * 1024;
    let (_executors, tokens) = mixdog_rt::exec::boot(mixdog_rt::exec::RtConfig::for_cores(4)).expect("the executors");
    let dir = tempfile::tempdir().unwrap();
    let logs = [dir.path().join("j.stdout.log"), dir.path().join("j.stderr.log")];
    for log in &logs {
        std::fs::write(log, b"").unwrap();
    }
    let gate = super::spill::write_gate::arm(dir.path());
    let writer = super::spill::LogWriter::new(tokens.pty_io, &logs[0], &logs[1]);
    // Two stdout chunks, then one stderr chunk, each tagged with its number.
    let chunk = |n: usize| {
        let tag = format!("[{n:05}]");
        let bytes: Vec<u8> = tag.bytes().cycle().take(CHUNK).collect();
        (usize::from(n % 3 == 2), bytes)
    };
    let mut expected = [Vec::new(), Vec::new()];

    let (stream, bytes) = chunk(0);
    expected[stream].extend_from_slice(&bytes);
    mixdog_rt::time::timeout(std::time::Duration::from_secs(60), writer.push(stream, bytes)).await.expect("the drain starts");
    gate.wait_reached(1);
    let mut accepted = 1;
    let blocked = loop {
        let (stream, bytes) = chunk(accepted);
        if writer.push(stream, bytes.clone()).now_or_never().is_none() {
            break accepted;
        }
        expected[stream].extend_from_slice(&bytes);
        assert!(writer.unwritten() <= LOG_PENDING_CAP);
        accepted += 1;
    };
    assert_eq!(blocked, LOG_PENDING_CAP / CHUNK, "chunks taken while the writes are held");
    assert_eq!(writer.unwritten(), LOG_PENDING_CAP);

    let total = 3 * blocked;
    let producer = async {
        for n in blocked..total {
            let (stream, bytes) = chunk(n);
            expected[stream].extend_from_slice(&bytes);
            writer.push(stream, bytes).await;
            assert!(writer.unwritten() <= LOG_PENDING_CAP);
        }
        assert_eq!(writer.close(super::spill::LOG_STALL).await, super::spill::LogsClosed::Complete);
    };
    gate.open();
    mixdog_rt::time::timeout(std::time::Duration::from_secs(60), producer).await.expect("the writer takes and writes every chunk");
    assert_eq!(writer.unwritten(), 0);
    for (stream, log) in logs.iter().enumerate() {
        assert!(std::fs::read(log).unwrap() == expected[stream], "log {stream} holds every chunk in order");
    }
}
/// The launchers are written by the first call and their stamps kept; a launcher removed or
/// rewritten since is written again by the next call.
#[tokio::test]
async fn a_launcher_changed_on_disk_is_written_again_by_the_next_call() {
    let rig = rig();
    let rt = SkillRuntime { platform: "linux".into(), interpreter: "/opt/mixdog/mixdogd".into(), entry: "/opt/mixdog/skill.js".into(), electron: false };
    let mut config = rig.runtime.config.clone_for_test();
    config.skill_runtime = Some(rt.clone());
    let shell = ShellTool::new(ExecRuntime::new(config));
    let data = rig.dir.path().join("data");
    let file = std::path::PathBuf::from(super::invocation::skill_launcher_dir(&rt, &data.to_string_lossy())).join("mixdog-skill-node");
    shell.call(&ctx(&rig, "k1"), serde_json::json!({"command": "echo one"})).await.unwrap();
    let written = std::fs::read_to_string(&file).unwrap();
    assert!(written.contains("/opt/mixdog/skill.js"), "{written}");

    std::fs::write(&file, "tampered").unwrap();
    shell.call(&ctx(&rig, "k2"), serde_json::json!({"command": "echo two"})).await.unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), written, "a rewritten launcher is restored");

    std::fs::remove_file(&file).unwrap();
    shell.call(&ctx(&rig, "k3"), serde_json::json!({"command": "echo three"})).await.unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), written, "a removed launcher is written again");
}
/// A launcher replaced by one of the same length, its modification time put back, is still found
/// out and written again: the next call runs the installation's launcher, not the replacement.
#[tokio::test]
async fn a_launcher_replaced_with_the_same_length_and_time_is_written_again() {
    let rig = rig();
    let rt = SkillRuntime { platform: "linux".into(), interpreter: "/opt/mixdog/mixdogd".into(), entry: "/opt/mixdog/skill.js".into(), electron: false };
    let mut config = rig.runtime.config.clone_for_test();
    config.skill_runtime = Some(rt.clone());
    let shell = ShellTool::new(ExecRuntime::new(config));
    let data = rig.dir.path().join("data");
    let file = std::path::PathBuf::from(super::invocation::skill_launcher_dir(&rt, &data.to_string_lossy())).join("mixdog-skill-node");
    shell.call(&ctx(&rig, "s1"), serde_json::json!({"command": "echo one"})).await.unwrap();
    let written = std::fs::read_to_string(&file).unwrap();
    let modified = std::fs::metadata(&file).unwrap().modified().unwrap();
    std::fs::write(&file, "#".repeat(written.len())).unwrap();
    std::fs::File::options().write(true).open(&file).unwrap().set_modified(modified).unwrap();
    assert_eq!(std::fs::metadata(&file).unwrap().modified().unwrap(), modified);

    shell.call(&ctx(&rig, "s2"), serde_json::json!({"command": "echo two"})).await.unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), written, "the replacement is overwritten");
}
/// The log drain panics: the writer still ends, so closing it (the job's end) returns and later
/// output does not hang either. The drain runs on a real io-pty thread (process-wide executors:
/// nextest).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_log_drain_that_panics_leaves_the_writer_ended_not_hung() {
    let (_executors, tokens) = mixdog_rt::exec::boot(mixdog_rt::exec::RtConfig::for_cores(4)).expect("the executors");
    let dir = tempfile::tempdir().unwrap();
    let logs = [dir.path().join("p.stdout.log"), dir.path().join("p.stderr.log")];
    let _gate = super::spill::write_gate::arm_panicking(dir.path());
    let writer = super::spill::LogWriter::new(tokens.pty_io, &logs[0], &logs[1]);
    let run = async {
        writer.push(0, b"first\n".to_vec()).await;
        writer.close(super::spill::LOG_STALL).await;
        writer.push(1, b"late\n".to_vec()).await;
        writer.close(super::spill::LOG_STALL).await
    };
    let closed = mixdog_rt::time::timeout(std::time::Duration::from_secs(60), run).await.expect("the writer ends after its drain panicked");
    assert_eq!(writer.unwritten(), 0);
    // Nothing reached either log: both say so from their first byte.
    assert_eq!(closed, super::spill::LogsClosed::Incomplete);
    assert_eq!(writer.gaps(), [Some(0), Some(0)]);
}
/// The lane refuses the log drain (the test backend refuses this thread's jobs): the writer ends
/// and closing it returns.
#[tokio::test]
async fn a_refused_log_drain_leaves_the_writer_ended_not_hung() {
    let tokens = mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let logs = [dir.path().join("r.stdout.log"), dir.path().join("r.stderr.log")];
    let writer = super::spill::LogWriter::new(tokens.pty_io, &logs[0], &logs[1]);
    let _refused = mixdog_rt::testing::refuse_jobs_on_this_thread();
    let run = async {
        writer.push(0, b"refused\n".to_vec()).await;
        writer.close(super::spill::LOG_STALL).await;
    };
    mixdog_rt::time::timeout(std::time::Duration::from_secs(60), run).await.expect("the writer ends after its drain was refused");
    assert_eq!(writer.unwritten(), 0);
    assert_eq!(writer.close(super::spill::LOG_STALL).await, super::spill::LogsClosed::Incomplete);
    assert_eq!(writer.gaps(), [Some(0), None], "the refused output is recorded as missing from byte 0");
}
/// The io-pty lane stays saturated (a one-job cap, held for good): admission has a deadline, so
/// the collector's `open` and `push` return, and the job's close reports the output incomplete.
#[tokio::test(start_paused = true)]
async fn a_log_drain_the_saturated_lane_never_admits_ends_with_the_output_incomplete() {
    let mut config = mixdog_rt::exec::RtConfig::for_cores(4);
    config.pty_max_live = 1;
    let (_executors, tokens) = mixdog_rt::exec::boot(config).expect("the executors");
    let (started, held_started) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel::<()>();
    {
        use mixdog_rt::LaneToken;
        tokens
            .pty_io
            .submit(&CancellationToken::new(), move |_| {
                started.send(()).unwrap();
                let _ = held.recv_timeout(std::time::Duration::from_secs(60));
            })
            .expect("io-pty takes the holder");
    }
    held_started.recv_timeout(std::time::Duration::from_secs(60)).expect("the only io-pty thread is held");
    let dir = tempfile::tempdir().unwrap();
    let logs = [dir.path().join("w.stdout.log"), dir.path().join("w.stderr.log")];
    let writer = super::spill::LogWriter::new(tokens.pty_io, &logs[0], &logs[1]);
    let mut run = Box::pin(async {
        writer.open().await;
        writer.push(0, b"never admitted\n".to_vec()).await;
        writer.close(super::spill::LOG_STALL).await
    });
    assert!(futures::FutureExt::now_or_never(&mut run).is_none(), "the writer waits for an io-pty thread");
    // The clock moves only here, past the admission's deadline (a timer is a millisecond coarse).
    tokio::time::advance(super::spill::LOG_STALL + std::time::Duration::from_millis(1)).await;
    let closed = futures::FutureExt::now_or_never(&mut run).expect("the writer gives the drain up at its deadline instead of waiting for ever");
    drop(release);
    assert_eq!(closed, super::spill::LogsClosed::Incomplete);
    assert_eq!(writer.gaps(), [Some(0), None]);
    assert_eq!(writer.unwritten(), 0);
}
/// Every io-pty thread is taken (a one-job cap, held): the writer waits for a thread instead of
/// dropping the output, and the log holds it once the thread frees.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_saturated_io_pty_lane_delays_the_log_and_drops_nothing() {
    use mixdog_rt::LaneToken;
    let mut config = mixdog_rt::exec::RtConfig::for_cores(4);
    config.pty_max_live = 1;
    let (_executors, tokens) = mixdog_rt::exec::boot(config).expect("the executors");
    let (started, held_started) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel::<()>();
    tokens
        .pty_io
        .submit(&CancellationToken::new(), move |_| {
            started.send(()).unwrap();
            let _ = held.recv_timeout(std::time::Duration::from_secs(60));
        })
        .expect("io-pty takes the holder");
    held_started.recv_timeout(std::time::Duration::from_secs(60)).expect("the only io-pty thread is held");
    let dir = tempfile::tempdir().unwrap();
    let logs = [dir.path().join("s.stdout.log"), dir.path().join("s.stderr.log")];
    for log in &logs {
        std::fs::write(log, b"").unwrap();
    }
    let writer = super::spill::LogWriter::new(tokens.pty_io, &logs[0], &logs[1]);
    let mut run = Box::pin(async {
        writer.push(0, b"kept\n".to_vec()).await;
        assert_eq!(writer.close(super::spill::LOG_STALL).await, super::spill::LogsClosed::Complete);
    });
    assert!(futures::FutureExt::now_or_never(&mut run).is_none(), "the writer waits for an io-pty thread");
    drop(release);
    mixdog_rt::time::timeout(std::time::Duration::from_secs(60), run).await.expect("the log is written once the thread frees");
    assert_eq!(std::fs::read_to_string(&logs[0]).unwrap(), "kept\n");
}
impl ExitSignal {
    fn options(&self) -> (mixdog_spawn::SpawnOptions, tokio::sync::oneshot::Receiver<()>) {
        let (ended, ended_rx) = tokio::sync::oneshot::channel();
        let exited = self.exited.lock().unwrap().take();
        let mut options = mixdog_spawn::SpawnOptions::default();
        options.on_exit = Some(Box::new(move |_: &ProcessExit| {
            if let Some(exited) = exited {
                let _ = exited.send(());
            }
            let _ = ended.send(());
            Vec::new()
        }));
        (options, ended_rx)
    }

    async fn hold(&self, handle: &ProcessHandle, ended: tokio::sync::oneshot::Receiver<()>) {
        if !self.hold_caller {
            return;
        }
        let filled = self.inner.output_blocked(handle);
        mixdog_rt::time::timeout(std::time::Duration::from_secs(60), futures::future::select(Box::pin(filled), ended))
            .await
            .expect("the child fills its replay ring or exits while the caller is held");
    }
}
/// Real executors and processes: this test needs a process of its own (nextest).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn output_written_while_the_log_creation_is_held_is_not_lost() {
    const BYTES: usize = 192 * 1024;
    let (_executors, tokens) = mixdog_rt::exec::boot(mixdog_rt::exec::RtConfig::for_cores(4)).expect("the executors");
    let mut rig = rig_on(tokens, Arc::new(OsPromptElevation), None);
    let (exited, exit_seen) = std::sync::mpsc::channel();
    let config = mixdog_spawn::ProcessConfig { ring_bytes: 16 * 1024, ..mixdog_spawn::ProcessConfig::default() };
    rig.manager =
        Arc::new(ExitSignal { inner: mixdog_spawn::LocalProcessManager::new(tokens.spawn_io, config), exited: Mutex::new(Some(exited)), hold_caller: false });
    let gate = super::spill::write_gate::arm(&rig.dir.path().join("l"));
    let (command, expected) =
        if cfg!(windows) { (format!("[Console]::Out.Write('x' * {BYTES})"), "x".repeat(BYTES)) } else { (format!("printf '%0{BYTES}d' 0"), "0".repeat(BYTES)) };
    // The creation is held until the child has exited; the waiting is on a thread of its own.
    let opener = std::thread::spawn(move || {
        gate.wait_reached(1);
        exit_seen.recv_timeout(std::time::Duration::from_secs(60)).expect("the child wrote everything and exited");
        gate.open();
    });
    let outcome = mixdog_rt::time::timeout(std::time::Duration::from_secs(120), rig.shell.call(&ctx(&rig, "ring"), serde_json::json!({ "command": command })))
        .await
        .expect("the call ends");
    opener.join().unwrap();
    let text = body(outcome);
    assert!(text.starts_with("[exit code: 0]"), "{}", &text[..text.len().min(300)]);
    let log = std::fs::read_to_string(rig.dir.path().join("l").join("task-ring.stdout.log")).unwrap();
    assert!(log == expected, "the log holds all {BYTES} bytes in order ({} read)", log.len());
}
/// The job's task is held after the spawn until the child has written more than its replay ring
/// holds (or exited): no schedule loses the start of the output, because the job's subscription
/// exists before the child's first byte. Real executors and processes (nextest).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn output_written_before_the_job_is_scheduled_is_not_lost() {
    const BYTES: usize = 192 * 1024;
    let (_executors, tokens) = mixdog_rt::exec::boot(mixdog_rt::exec::RtConfig::for_cores(4)).expect("the executors");
    let mut rig = rig_on(tokens, Arc::new(OsPromptElevation), None);
    let config = mixdog_spawn::ProcessConfig { ring_bytes: 16 * 1024, ..mixdog_spawn::ProcessConfig::default() };
    rig.manager = Arc::new(ExitSignal { inner: mixdog_spawn::LocalProcessManager::new(tokens.spawn_io, config), exited: Mutex::new(None), hold_caller: true });
    let (command, expected) =
        if cfg!(windows) { (format!("[Console]::Out.Write('x' * {BYTES})"), "x".repeat(BYTES)) } else { (format!("printf '%0{BYTES}d' 0"), "0".repeat(BYTES)) };
    let outcome = mixdog_rt::time::timeout(std::time::Duration::from_secs(120), rig.shell.call(&ctx(&rig, "late"), serde_json::json!({ "command": command })))
        .await
        .expect("the call ends");
    let text = body(outcome);
    assert!(text.starts_with("[exit code: 0]"), "{}", &text[..text.len().min(300)]);
    let log = std::fs::read_to_string(rig.dir.path().join("l").join("task-late.stdout.log")).unwrap();
    assert!(log == expected, "the log holds all {BYTES} bytes in order ({} read)", log.len());
}
/// A log drain is held inside a write (a stalled disk) when the job ends: closing the writer
/// returns at its deadline instead of waiting for the write, names the outcome, and records that
/// the stdout log lacks the output from its first byte. Real io-pty thread (nextest).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_a_stalled_log_writer_returns_at_its_deadline_and_names_the_missing_bytes() {
    let (_executors, tokens) = mixdog_rt::exec::boot(mixdog_rt::exec::RtConfig::for_cores(4)).expect("the executors");
    let dir = tempfile::tempdir().unwrap();
    let logs = [dir.path().join("c.stdout.log"), dir.path().join("c.stderr.log")];
    let gate = super::spill::write_gate::arm(dir.path());
    let writer = super::spill::LogWriter::new(tokens.pty_io, &logs[0], &logs[1]);
    mixdog_rt::time::timeout(std::time::Duration::from_secs(60), writer.push(0, b"held\n".to_vec())).await.expect("the drain starts");
    let reached = gate.clone();
    tokio::task::spawn_blocking(move || reached.wait_reached(1)).await.unwrap();
    let closed = mixdog_rt::time::timeout(std::time::Duration::from_secs(60), writer.close(std::time::Duration::ZERO))
        .await
        .expect("closing returns while the write is held");
    assert_eq!(closed, super::spill::LogsClosed::Incomplete);
    assert_eq!(writer.gaps(), [Some(0), None]);
    gate.open();
}
/// Every io-pty thread is taken, so the job's drain waits in the lane's queue; the job is then
/// given up (its close passes the deadline): the waiting drain leaves the queue unrun, the close
/// returns, and nothing is written to the log afterwards.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_log_drain_waiting_for_a_thread_leaves_the_queue_when_the_writer_is_given_up() {
    use mixdog_rt::LaneToken;
    let mut config = mixdog_rt::exec::RtConfig::for_cores(4);
    config.pty_max_live = 1;
    let (executors, tokens) = mixdog_rt::exec::boot(config).expect("the executors");
    let (started, held_started) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel::<()>();
    let holder = tokens
        .pty_io
        .submit(&CancellationToken::new(), move |_| {
            started.send(()).unwrap();
            let _ = held.recv_timeout(std::time::Duration::from_secs(60));
        })
        .expect("io-pty takes the holder");
    held_started.recv_timeout(std::time::Duration::from_secs(60)).expect("the only io-pty thread is held");
    let dir = tempfile::tempdir().unwrap();
    let logs = [dir.path().join("w.stdout.log"), dir.path().join("w.stderr.log")];
    for log in &logs {
        std::fs::write(log, b"").unwrap();
    }
    let writer = super::spill::LogWriter::new(tokens.pty_io, &logs[0], &logs[1]);
    let pty_queue = || executors.diagnostics().lanes.into_iter().find(|l| l.kind == mixdog_rt::LaneKind::PtyIo).unwrap().queue_depth;
    let mut push = Box::pin(writer.push(0, b"never\n".to_vec()));
    assert!(futures::FutureExt::now_or_never(&mut push).is_none(), "the drain waits for an io-pty thread");
    assert_eq!(pty_queue(), 1);
    let closed = mixdog_rt::time::timeout(std::time::Duration::from_secs(60), writer.close(std::time::Duration::ZERO))
        .await
        .expect("closing returns while the drain waits");
    assert_eq!(closed, super::spill::LogsClosed::Incomplete);
    mixdog_rt::time::timeout(std::time::Duration::from_secs(60), push).await.expect("the waiting drain is withdrawn");
    assert_eq!(pty_queue(), 0, "the drain left the lane's queue");
    assert_eq!(writer.gaps(), [Some(0), None]);
    drop(release);
    mixdog_rt::time::timeout(std::time::Duration::from_secs(60), holder).await.expect("the holder ends").unwrap();
    assert_eq!(std::fs::read_to_string(&logs[0]).unwrap(), "", "nothing is written after the writer was given up");
}
#[tokio::test]
async fn a_real_non_zero_exit_keeps_its_code() {
    let rig = real_rig();
    let text = body(rig.shell.call(&ctx(&rig, "r2"), serde_json::json!({"command": "exit 3"})).await);
    assert_eq!(text, "[exit code: 3]\n\n(no output)");
}
#[tokio::test]
async fn a_real_command_over_its_time_limit_is_killed_with_nodes_text() {
    let rig = real_rig();
    let err = rig.shell.call(&ctx(&rig, "r3"), serde_json::json!({"command": format!("echo begin; {LONG_SLEEP}"), "timeout_ms": 5000})).await.unwrap_err();
    assert!(matches!(err.code, ToolErrorCode::DeadlineExceeded { partial: true }));
    // How much output a slow shell start got in before the kill varies; the status text does not.
    assert!(
        err.message_for_model
            .starts_with("Error: [shell-run-failed] [timeout: 5000ms signal: SIGKILL cause: timeout] — command killed; partial effects may remain\n\n"),
        "{}",
        err.message_for_model
    );
}
#[tokio::test]
async fn a_real_background_command_is_cancelled_through_the_task_tool() {
    let rig = real_rig();
    let started = body(rig.shell.call(&ctx(&rig, "r4"), serde_json::json!({"command": LONG_SLEEP, "background": true})).await);
    assert!(started.contains("\nstarted in the background; still running. "), "{started}");
    let c = ctx(&rig, "r5");
    let cancelled = body(rig.task.call(&c, serde_json::json!({"action": "cancel", "task_id": "task-r4"})).await);
    assert_eq!(cancelled, "status: completed\ntask_id: task-r4\ncancelled: shell/shell");
    let read = body(rig.task.call(&c, serde_json::json!({"action": "read", "task_id": "task-r4"})).await);
    assert!(read.contains("status: cancelled\nexit_code: 137\n"), "{read}");
}
/// Starts a background `command` of `thread` under the task id `task-<call>`.
async fn background_of(rig: &Rig, call: &str, thread: &str, command: &str) {
    let mut c = ctx(rig, call);
    c.thread_id = ThreadId::from(thread);
    rig.shell.call(&c, serde_json::json!({"command": command, "background": true})).await.unwrap();
}
/// `task-tool-stop-all-shells.test.mjs` and `task-tool-stop-shell-job.test.mjs`: a session lists
/// and stops its own background shells only; the answers are the structured ones the surfaces read.
#[tokio::test]
async fn a_session_stops_only_its_own_background_shells_with_the_structured_answers() {
    let rig = rig();
    let control = ShellControl::new(rig.runtime.clone(), rig.manager.clone());
    let (owner, other) = (ThreadId::from("sess_stopall_owner"), ThreadId::from("sess_stopall_other"));
    assert!(control.list_stoppable(&owner).is_empty());
    assert_eq!(control.stop_jobs(&owner).await, serde_json::json!({ "stopped": 0, "stopping": 0 }));

    background_of(&rig, "a", owner.as_str(), "npm run dev").await;
    background_of(&rig, "b", owner.as_str(), "tail -f log").await;
    background_of(&rig, "f", other.as_str(), "sleep 999").await;
    let listed = control.list_stoppable(&owner);
    assert_eq!(listed.iter().map(|job| job.task_id.as_str()).collect::<Vec<_>>(), ["task-a", "task-b"]);
    assert_eq!(listed[0], StoppableJob { task_id: "task-a".into(), command: "npm run dev".into() });
    assert_eq!(control.list_stoppable(&other).len(), 1);

    assert_eq!(control.stop_job(&owner, "  ").await, serde_json::json!({ "stopped": false, "error": "task_id is required" }));
    // Another session's job reads as unknown and keeps running.
    assert_eq!(control.stop_job(&other, "task-a").await, serde_json::json!({ "stopped": false, "error": "task not found: task-a" }));
    assert!(rig.runtime.get(&owner, "task-a").unwrap().is_running());
    assert_eq!(control.stop_job(&owner, " task-a ").await, serde_json::json!({ "stopped": true }));
    // An ended task is not a failed stop: it says how it ended.
    assert_eq!(control.stop_job(&owner, "task-a").await, serde_json::json!({ "stopped": false, "finished": true, "error": "task already cancelled: task-a" }));

    assert_eq!(control.stop_jobs(&owner).await, serde_json::json!({ "stopped": 1, "stopping": 0 }));
    assert!(rig.runtime.get(&other, "task-f").unwrap().is_running(), "another session keeps its job");
    assert!(control.list_stoppable(&owner).is_empty());
}
/// `cancelOwnedShellTrees` + `noteShellOwnerSessionClosed` (`session-close.mjs:184`): a closing
/// session's shells are killed, another session's are not, and what remains is flagged as
/// closed-owner work.
#[tokio::test]
async fn a_closing_session_kills_its_shells_and_flags_the_owner_closed() {
    let rig = rig();
    let control = ShellControl::new(rig.runtime.clone(), rig.manager.clone());
    let (owner, other) = (ThreadId::from("sess_closing"), ThreadId::from("sess_bystander"));
    background_of(&rig, "x", owner.as_str(), "sleep 100").await;
    background_of(&rig, "y", other.as_str(), "sleep 100").await;
    control.cancel_owned(&owner);
    let gone = rig.runtime.get(&owner, "task-x").unwrap();
    gone.settled().await;
    assert_eq!(gone.status(), JobStatus::Cancelled);
    assert!(rig.runtime.get(&other, "task-y").unwrap().is_running());
    assert!(control.tasks().get("task-x").unwrap().owner_closed);
    assert!(!control.tasks().get("task-y").unwrap().owner_closed);
}
/// `otherSessionShellHolders` (`task-tool.mjs`): a task list names, by count only, the shell work other sessions of the
/// runtime hold, and nothing when there is none.
#[tokio::test]
async fn a_task_list_counts_the_shell_work_other_sessions_hold() {
    let rig = rig();
    let list = body(rig.task.call(&ctx(&rig, "l0"), serde_json::json!({"action": "list"})).await);
    assert!(!list.contains("[other sessions in this runtime]"));
    background_of(&rig, "o1", "sess_elsewhere", "sleep 100").await;
    background_of(&rig, "o2", "sess_elsewhere", "sleep 100").await;
    let listed = body(rig.task.call(&ctx(&rig, "l1"), serde_json::json!({"action": "list"})).await);
    assert!(listed.contains(
        "[other sessions in this runtime] 0 foreground shell lease(s), 2 background shell job(s) — read-only; only their owner sessions can cancel them."
    ));
    assert!(!listed.contains("sleep 100"));
    assert_eq!(rig.runtime.other_owner_shell_work(&ThreadId::from("sess_elsewhere")), (0, 0));
}
/// A stop that cannot confirm the processes gone answers `unconfirmed` and records it: the row is
/// held (`terminationUnconfirmed`), `/release` finds it, and a closed owner's hold is found by the
/// sessions that see its folder. The hold ends with the job (confirmed gone) or with the release.
#[tokio::test]
async fn an_unconfirmed_stop_holds_the_row_until_the_job_ends_or_is_released() {
    let rig = rig();
    let watch = FakeSurvivors::new(false);
    let mut config = rig.runtime.config.clone_for_test();
    config.survivors = Some(watch.clone());
    let runtime = ExecRuntime::new(config);
    let shell = ShellTool::new(runtime.clone());
    let control = ShellControl::new(runtime.clone(), rig.manager.clone());
    let owner = ThreadId::from("t");
    shell.call(&ctx(&rig, "s1"), serde_json::json!({"command": "echo hi"})).await.unwrap();
    assert!(control.hold("task-s1").is_none(), "nothing is held before a stop");

    let unconfirmed = serde_json::json!({ "stopped": false, "unconfirmed": true, "error": "cancellation not confirmed: task-s1" });
    assert_eq!(control.stop_job(&owner, "task-s1").await, unconfirmed);
    assert!(control.hold("task-s1").is_some(), "the unconfirmed stop is recorded");
    assert_eq!(control.list_stoppable(&owner).len(), 1, "a held job stays listed");
    control.tasks().owner_closed(owner.as_str());
    let orphaned = |control: &ShellControl| -> Vec<String> { control.tasks().host_state().orphaned.into_iter().map(|row| row.task_id).collect() };
    assert_eq!(orphaned(&control), ["task-s1"], "a closed owner's hold is found");

    // The survivors exit by themselves: confirmed gone, so the hold ends with the job.
    let ended = runtime.get(&owner, "task-s1").unwrap();
    watch.gone.notify_one();
    ended.settled().await;
    assert!(control.hold("task-s1").is_none());
    assert!(!control.tasks().get("task-s1").unwrap().termination_unconfirmed);
    assert!(orphaned(&control).is_empty());

    // An explicit release drops the row of a held one.
    shell.call(&ctx(&rig, "s2"), serde_json::json!({"command": "echo hi"})).await.unwrap();
    assert_eq!(control.stop_job(&owner, "task-s2").await["unconfirmed"], true);
    assert!(control.hold("task-s2").is_some());
    control.release("task-s2");
    assert!(control.hold("task-s2").is_none() && control.tasks().get("task-s2").is_none());
}
/// A kill the process manager refuses is the same unconfirmed stop; a later stop that lands ends
/// the job and with it the hold. A closing session whose kill cannot be sent leaves the same hold.
#[tokio::test]
async fn a_kill_that_cannot_be_sent_holds_the_row_and_a_later_kill_clears_it() {
    let rig = rig();
    let control = ShellControl::new(rig.runtime.clone(), rig.manager.clone());
    let owner = ThreadId::from("sess_unkillable");
    background_of(&rig, "x", owner.as_str(), "sleep 100").await;
    background_of(&rig, "y", owner.as_str(), "sleep 100").await;
    rig.processes.refuse_kill.store(true, std::sync::atomic::Ordering::SeqCst);

    let refused = serde_json::json!({ "stopped": false, "unconfirmed": true, "error": "cancellation not confirmed: task-x" });
    assert_eq!(control.stop_job(&owner, "task-x").await, refused);
    assert!(control.hold("task-x").is_some());
    assert!(rig.runtime.get(&owner, "task-x").unwrap().is_running(), "the job was not ended");

    control.cancel_owned(&owner);
    assert!(control.hold("task-y").is_some(), "the close holds what it could not kill");
    let orphaned: Vec<String> = control.tasks().host_state().orphaned.into_iter().map(|row| row.task_id).collect();
    assert_eq!(orphaned, ["task-x", "task-y"]);

    rig.processes.refuse_kill.store(false, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(control.stop_job(&owner, "task-x").await, serde_json::json!({ "stopped": true }));
    let row = control.tasks().get("task-x").unwrap();
    assert!(!row.termination_unconfirmed && row.status == mixdog_spawn::tasks::TaskStatus::Cancelled, "{row:?}");
    assert!(control.hold("task-x").is_none());
    assert!(control.hold("task-y").is_some(), "the other job is still held");
}
/// The ownership record and logs of a job another runtime ran, as it left them in `rig`'s log folder.
fn kept_job(rig: &Rig, id: &str, record: serde_json::Value, stdout: &str) {
    let jobs = rig.dir.path().join("l");
    std::fs::create_dir_all(&jobs).unwrap();
    std::fs::write(jobs.join(format!("{id}.owner.json")), record.to_string()).unwrap();
    std::fs::write(jobs.join(format!("{id}.stdout.log")), stdout).unwrap();
    std::fs::write(jobs.join(format!("{id}.stderr.log")), "").unwrap();
}
fn rig_with_kept_jobs() -> Rig {
    let rig = rig();
    let gone = std::process::id().wrapping_add(1);
    let (started, finished) = (golden_ms(), golden_ms() + 2000);
    kept_job(
        &rig,
        "task-done",
        serde_json::json!({"pid": gone, "state": "finished", "background": true, "ownerSessionId": "t", "command": "echo DONE", "cwd": "/w",
            "startedAtMs": started, "status": "completed", "exitCode": 0, "timedOut": false, "signal": null, "error": null, "finishedAtMs": finished}),
        "DONE\n",
    );
    kept_job(
        &rig,
        "task-live",
        serde_json::json!({"pid": gone, "state": "running", "background": true, "ownerSessionId": "t", "command": "sleep 9", "cwd": "/w", "startedAtMs": started}),
        "",
    );
    kept_job(&rig, "task-fg", serde_json::json!({"pid": gone, "state": "finished"}), "FG\n");
    rig
}

#[tokio::test]
async fn an_ended_job_another_runtime_ran_reads_as_recovered_and_cannot_be_cancelled() {
    let rig = rig_with_kept_jobs();
    let c = ctx(&rig, "c1");
    let read = body(rig.task.call(&c, serde_json::json!({"action": "read", "task_id": "task-done"})).await);
    assert!(
        read.starts_with("background task\ntask_id: task-done\nsurface: shell\nstatus: completed\nexit_code: 0\nstarted: 2026-01-02T03:04:05.678Z\nfinished: 2026-01-02T03:04:07.678Z\nrecovered: true\nlogs: "),
        "{read}"
    );
    assert!(read.contains("task-done.{stdout,stderr}.log\n\n[stdout]\nDONE"), "{read}");
    assert_eq!(body(rig.task.call(&c, serde_json::json!({"action": "cancel", "task_id": "task-done"})).await), "Error: task already completed: task-done");
}

#[tokio::test]
async fn a_job_another_runtime_left_running_can_be_neither_read_nor_controlled() {
    let rig = rig_with_kept_jobs();
    let c = ctx(&rig, "c1");
    for action in ["read", "wait"] {
        assert_eq!(
            body(rig.task.call(&c, serde_json::json!({"action": action, "task_id": "task-live"})).await),
            "Error: task state is unavailable after restart: task-live"
        );
    }
    assert_eq!(
        body(rig.task.call(&c, serde_json::json!({"action": "cancel", "task_id": "task-live"})).await),
        "Error: task process control is unavailable after restart: task-live"
    );
    let control = ShellControl::new(rig.runtime.clone(), rig.manager.clone());
    assert_eq!(
        control.stop_job(&ThreadId::from("t"), "task-live").await,
        serde_json::json!({ "stopped": false, "error": "task process control is unavailable after restart: task-live" })
    );
}

#[tokio::test]
async fn a_foreground_record_and_another_threads_job_are_unknown() {
    let rig = rig_with_kept_jobs();
    let c = ctx(&rig, "c1");
    assert_eq!(body(rig.task.call(&c, serde_json::json!({"action": "read", "task_id": "task-fg"})).await), "Error: task not found: task-fg");
    let mut other = ctx(&rig, "c2");
    other.thread_id = ThreadId::from("other");
    assert_eq!(body(rig.task.call(&other, serde_json::json!({"action": "read", "task_id": "task-done"})).await), "Error: task not found: task-done");
}

#[tokio::test]
async fn the_list_shows_the_threads_recovered_jobs() {
    let rig = rig_with_kept_jobs();
    let c = ctx(&rig, "c1");
    assert_eq!(
        body(rig.task.call(&c, serde_json::json!({"action": "list"})).await),
        "background tasks: 0\n[recovered shell tasks]\n- task-done shell completed recovered=true command=\"echo DONE\"\n- task-live shell state-unavailable recovered=true command=\"sleep 9\""
    );
}

#[tokio::test]
async fn stopping_an_ended_job_another_runtime_ran_answers_finished() {
    let rig = rig_with_kept_jobs();
    let control = ShellControl::new(rig.runtime.clone(), rig.manager.clone());
    assert_eq!(
        control.stop_job(&ThreadId::from("t"), "task-done").await,
        serde_json::json!({ "stopped": false, "finished": true, "error": "task already completed: task-done" })
    );
}
#[tokio::test]
async fn a_background_job_a_gone_runtime_left_running_ends_as_failed_and_its_owner_is_told() {
    let told = Arc::new(Told::default());
    let rig = rig_full(Arc::new(OsPromptElevation), Some(told.clone()));
    let (gone, live) = (std::process::id().wrapping_add(1), std::process::id().wrapping_add(2));
    let running = |pid: u32, command: &str| serde_json::json!({"pid": pid, "state": "running", "background": true, "ownerSessionId": "t", "command": command, "cwd": "/w", "startedAtMs": golden_ms()});
    kept_job(&rig, "task-lost", running(gone, "ping -n 300 host"), "Reply from host\n");
    kept_job(&rig, "task-elsewhere", running(live, "sleep 9"), "");
    kept_job(&rig, "task-fg", serde_json::json!({"pid": gone, "state": "running"}), "");
    let alive: Arc<dyn Fn(u32) -> bool + Send + Sync> = Arc::new(move |pid: u32| pid == live);

    rig.runtime.reconcile_lost_jobs(alive.clone()).await;
    let notices = told.0.lock().unwrap().clone();
    assert_eq!(notices.len(), 1, "{notices:?}");
    let (owner, what, text) = &notices[0];
    assert_eq!((owner.as_str(), what.as_str()), ("t", "shell/task-lost/failed"));
    assert!(
        text.starts_with(
            "<task-notification>\n<task-id>task-lost</task-id>\n<status>failed</status>\n<summary>Shell task failed (exit n/a): ping -n 300 host</summary>"
        ),
        "{text}"
    );
    assert!(text.contains("[stdout]\nReply from host"), "{text}");
    assert!(
        text.ends_with("<error>daemon restarted while this shell task was running; its outcome was lost. Re-run the command if the result is still needed.</error>\n</task-notification>"),
        "{text}"
    );
    let read = body(rig.task.call(&ctx(&rig, "c1"), serde_json::json!({"action": "read", "task_id": "task-lost"})).await);
    assert!(
        read.contains("\nstatus: failed\n")
            && read.contains("\nerror: daemon restarted while this shell task was running;")
            && read.contains("\nrecovered: true\n"),
        "{read}"
    );
    assert_eq!(
        body(rig.task.call(&ctx(&rig, "c2"), serde_json::json!({"action": "read", "task_id": "task-elsewhere"})).await),
        "Error: task state is unavailable after restart: task-elsewhere"
    );

    rig.runtime.reconcile_lost_jobs(alive).await;
    assert_eq!(told.0.lock().unwrap().len(), 1, "an ended job is told once");
}

/// Every shell job an earlier runtime left holds its launcher's turn loop until the restart's reconcile has decided it: a lost
/// one is told and let go, and one that waited for capacity and never started (no record of a process) is let go too. One still
/// alive holds on until a later probe finds its process gone.
#[tokio::test]
async fn the_restart_reconcile_holds_a_shell_job_an_earlier_runtime_left_while_its_process_lives() {
    use mixdog_core_api::work_provenance::WorkProvenance;

    let told = Arc::new(Told::default());
    let rig = rig_full(Arc::new(OsPromptElevation), Some(told.clone()));
    let durability = mixdog_rt::testing::tokens().durability_io;
    let path = rig.dir.path().join("work-provenance.json");
    let shell = |task: &str, operation: &str| mixdog_core_api::work_provenance::LaunchProvenance {
        task_id: task.into(),
        kind: mixdog_core_api::work_provenance::WorkKind::ShellJob,
        origin_thread: "t".into(),
        turn_id: Some("turn-1".into()),
        tool_call_id: None,
        parent_task_id: None,
        operation: Some(operation.into()),
        label: None,
        worker_session_id: None,
        worker_turn_id: None,
        queued_id: None,
        owns_worker_session: false,
        promoted: false,
        has_survivors: false,
        host_pid: 0,
        runtime_id: String::new(),
        state: mixdog_core_api::work_provenance::WorkState::Admitted,
        admitted_at_ms: 1_000,
        settled_at_ms: None,
        completion_qid: None,
    };
    let earlier = mixdog_store::work_provenance::WorkProvenanceStore::open(path.clone(), durability).await.unwrap();
    for (task, operation) in [("task-lost", "shell"), ("task-elsewhere", "shell"), ("task-waiting", "shell-queued")] {
        drop(earlier.admit(shell(task, operation)).await.unwrap());
    }
    drop(earlier);
    let provenance = mixdog_store::work_provenance::WorkProvenanceStore::open(path, durability).await.unwrap();
    rig.runtime.set_provenance(provenance.clone());
    let holding = || provenance.holding("t").into_iter().map(|held| held.work.task_id).collect::<Vec<_>>();
    assert_eq!(holding(), ["task-lost", "task-elsewhere", "task-waiting"]);

    let (gone, live) = (std::process::id().wrapping_add(1), std::process::id().wrapping_add(2));
    let running = |pid: u32| serde_json::json!({"pid": pid, "state": "running", "background": true, "ownerSessionId": "t", "command": "sleep 9", "cwd": "/w", "startedAtMs": golden_ms()});
    kept_job(&rig, "task-lost", running(gone), "");
    kept_job(&rig, "task-elsewhere", running(live), "");
    let elsewhere = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let probe = elsewhere.clone();
    let released = Arc::new(tokio::sync::Notify::new());
    let tell = released.clone();
    provenance.on_release(Arc::new(move |_: &[String], _: u64| tell.notify_one()));
    rig.runtime.reconcile_lost_jobs(Arc::new(move |pid: u32| pid == live && probe.load(std::sync::atomic::Ordering::SeqCst))).await;
    assert_eq!(told.0.lock().unwrap().len(), 1, "the lost one is told");
    assert_eq!(holding(), ["task-elsewhere"], "the one still alive holds on");

    elsewhere.store(false, std::sync::atomic::Ordering::SeqCst);
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_millis(5_000)).await;
    while !holding().is_empty() {
        released.notified().await;
    }
    assert_eq!(provenance.released_at("task-elsewhere"), Some(golden_ms()), "let go of when a probe found its process gone");
}

/// A session lets go of a completion's receipt once no producer holds the execution, and the shell runtime lists what it
/// holds only when no record an earlier runtime left can still be told: a record that could not be read may be of a
/// running job, and the next start tells its owner. Listed regardless, the owner dropped the receipt of a completion
/// that start delivers again.
#[tokio::test]
async fn the_jobs_held_are_not_listed_while_a_record_an_earlier_runtime_left_could_not_be_read() {
    let rig = rig_full(Arc::new(OsPromptElevation), Some(Arc::new(Told::default())));
    let owner = ThreadId::from("t");
    let asked = {
        let (runtime, owner) = (rig.runtime.clone(), owner.clone());
        tokio::spawn(async move { runtime.held_by(&owner).await })
    };
    tokio::task::yield_now().await;
    assert!(!asked.is_finished(), "asked before the start's pass ended, the answer waits for it");
    // A record that is there and cannot be read as a file; and one a kill cut short, which is read and is no record.
    let unreadable = rig.dir.path().join("l").join("task-unreadable.owner.json");
    std::fs::create_dir_all(&unreadable).unwrap();
    std::fs::write(rig.dir.path().join("l").join("task-cut.owner.json"), r#"{"pid": 7, "state": "runn"#).unwrap();
    let alive: Arc<dyn Fn(u32) -> bool + Send + Sync> = Arc::new(|_: u32| false);
    rig.runtime.reconcile_lost_jobs(alive.clone()).await;
    assert_eq!(asked.await.unwrap(), None, "a record was not read: this runtime does not list what it holds");
    assert_eq!(rig.runtime.held_by(&owner).await, None, "and answers so at once from then on");

    std::fs::remove_dir(&unreadable).unwrap();
    rig.runtime.reconcile_lost_jobs(alive).await;
    assert_eq!(rig.runtime.held_by(&owner).await, Some(Vec::new()), "every record read and settled; the cut one is none");
}
#[async_trait::async_trait]
impl crate::exec::AgentTasks for FakeAgentTasks {
    fn list(&self, owner: &ThreadId) -> Vec<crate::exec::AgentTaskRow> {
        if owner.as_str() != "t" {
            return Vec::new();
        }
        vec![crate::exec::AgentTaskRow {
            task_id: "task_agent_1".into(),
            operation: "spawn".into(),
            label: Some("w1".into()),
            status: self.status(),
            error: None,
        }]
    }

    fn view(&self, owner: &ThreadId, task_id: &str) -> Option<crate::exec::AgentTaskView> {
        (owner.as_str() == "t" && task_id == "task_agent_1").then(|| crate::exec::AgentTaskView {
            operation: "spawn".into(),
            status: self.status(),
            text: format!("background task\ntask_id: task_agent_1\nstatus: {}", self.status()),
            images: Vec::new(),
        })
    }

    async fn settled(&self, _: &str) {
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if self.status() != "running" {
                return;
            }
            changed.await;
        }
    }

    fn cancel(&self, owner: &ThreadId, task_id: &str, reason: &str) -> Option<AgentTaskCancellation> {
        let view = self.view(owner, task_id)?;
        if view.status != "running" {
            return Some(AgentTaskCancellation::AlreadySettled { status: view.status });
        }
        self.cancelled.lock().unwrap().push(reason.into());
        self.end("cancelled");
        Some(AgentTaskCancellation::Cancelled { operation: view.operation })
    }

    fn acknowledge(&self, task_id: &str) {
        self.acknowledged.lock().unwrap().push(task_id.into());
    }
}
/// `task-tool.mjs:113-116`, `:466-514`: `task` lists the agent tasks beside the shell jobs and reads, waits for and cancels
/// one by the id `agent` returned; an id nothing holds is still not found.
#[tokio::test]
async fn task_lists_reads_waits_for_and_cancels_agent_tasks() {
    let rig = rig();
    let agents = FakeAgentTasks::running();
    let task = TaskTool::new(rig.runtime.clone()).with_agent_tasks(agents.clone());
    rig.shell.call(&ctx(&rig, "l1"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    let c = ctx(&rig, "t1");

    let listed = body(task.call(&c, serde_json::json!({"action": "list"})).await);
    assert!(listed.starts_with("background tasks: 2\n- task-l1 shell/shell running"), "{listed}");
    assert!(listed.contains("\n- task_agent_1 agent/spawn running label=w1"), "{listed}");

    // Node's handler lowercases the action without trimming: a padded one is refused for an agent task too.
    let padded = body(task.call(&c, serde_json::json!({"action": " READ ", "task_id": "task_agent_1"})).await);
    assert_eq!(padded, "Error: task action must be one of list|read|wait|cancel (got \" READ \")");
    let read = body(task.call(&c, serde_json::json!({"action": "READ", "task_id": "\u{feff}task_agent_1 "})).await);
    assert_eq!(read, "background task\ntask_id: task_agent_1\nstatus: running");
    assert!(agents.acknowledged.lock().unwrap().is_empty(), "a running task is not acknowledged");

    // A wait ends when the task does, and the finished read is acknowledged.
    let ending = agents.clone();
    let end = tokio::spawn(async move {
        tokio::task::yield_now().await;
        ending.end("completed");
    });
    let waited = body(task.call(&c, serde_json::json!({"action": "wait", "task_id": "task_agent_1", "timeout_ms": 10_000})).await);
    end.await.unwrap();
    assert_eq!(waited, "background task\ntask_id: task_agent_1\nstatus: completed");
    assert_eq!(*agents.acknowledged.lock().unwrap(), ["task_agent_1"]);
    let late_cancel = task.call(&c, serde_json::json!({"action": "cancel", "task_id": "task_agent_1"})).await.unwrap_err();
    assert_eq!(late_cancel.message_for_model, "Error: task already completed: task_agent_1");
    assert!(agents.cancelled.lock().unwrap().is_empty());

    let other = FakeAgentTasks::running();
    let task = TaskTool::new(rig.runtime.clone()).with_agent_tasks(other.clone());
    let cancelled = body(task.call(&c, serde_json::json!({"action": "cancel", "task_id": "task_agent_1"})).await);
    assert_eq!(cancelled, "status: completed\ntask_id: task_agent_1\ncancelled: agent/spawn");
    assert_eq!(*other.cancelled.lock().unwrap(), ["cancelled by task control"]);

    let unknown = body(task.call(&c, serde_json::json!({"action": "read", "task_id": "task_nope"})).await);
    assert_eq!(unknown, "Error: task not found: task_nope");
}

#[tokio::test]
async fn task_cancel_refuses_protected_agent_task_without_cancelling_it() {
    struct ProtectedAgentTasks {
        status: std::sync::Mutex<String>,
    }

    #[async_trait::async_trait]
    impl AgentTasks for ProtectedAgentTasks {
        fn surface(&self) -> &'static str {
            "tool"
        }

        fn list(&self, _: &ThreadId) -> Vec<AgentTaskRow> {
            vec![AgentTaskRow {
                task_id: "task_tool_1".into(),
                operation: "ask_user".into(),
                label: None,
                status: self.status.lock().unwrap().clone(),
                error: None,
            }]
        }

        fn view(&self, _: &ThreadId, task_id: &str) -> Option<AgentTaskView> {
            (task_id == "task_tool_1").then(|| AgentTaskView {
                operation: "ask_user".into(),
                status: self.status.lock().unwrap().clone(),
                text: format!("background task\ntask_id: {task_id}\nstatus: running"),
                images: Vec::new(),
            })
        }

        async fn settled(&self, _: &str) {}

        fn cancel(&self, owner: &ThreadId, task_id: &str, _: &str) -> Option<AgentTaskCancellation> {
            let _ = self.view(owner, task_id)?;
            Some(AgentTaskCancellation::Refused {
                reason: format!("Error: task {task_id} is waiting for user input and cannot be cancelled with `task cancel`."),
            })
        }

        fn acknowledge(&self, _: &str) {}
    }

    let rig = rig();
    let protected = Arc::new(ProtectedAgentTasks { status: std::sync::Mutex::new("running".into()) });
    let task = TaskTool::new(rig.runtime.clone()).with_agent_tasks(protected.clone());
    let c = ctx(&rig, "t1");
    let err = task.call(&c, serde_json::json!({"action": "cancel", "task_id": "task_tool_1"})).await.unwrap_err();
    assert!(err.message_for_model.contains("waiting for user input"), "{err:?}");
    assert_eq!(*protected.status.lock().unwrap(), "running");
}

#[tokio::test]
async fn a_finished_command_answers_its_exit_code_and_its_output() {
    let rig = rig();
    let text = body(rig.shell.call(&ctx(&rig, "c1"), serde_json::json!({"command": "echo golden-out"})).await);
    assert_eq!(text, "[exit code: 0]\n\ngolden-out\n");
}
#[tokio::test]
async fn the_first_job_sweeps_the_ended_jobs_logs_older_than_a_week_once_beside_the_command() {
    let rig = rig();
    let logs = rig.dir.path().join("l");
    std::fs::create_dir_all(&logs).unwrap();
    let day = std::time::Duration::from_secs(24 * 60 * 60);
    let now = std::time::SystemTime::now();
    let aged_with = |name: &str, body: &str, age: std::time::Duration| {
        let path = logs.join(name);
        std::fs::write(&path, body).unwrap();
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(now - age).unwrap();
        path
    };
    let aged = |name: &str, age| aged_with(name, "", age);
    let job = |id: &str, state: &str, age| {
        [
            aged(&format!("{id}.stdout.log"), age),
            aged(&format!("{id}.stderr.log"), age),
            aged_with(&format!("{id}.owner.json"), &format!(r#"{{"pid":1,"state":"{state}"}}"#), age),
        ]
    };
    let expired = job("task-old", "finished", day * 8);
    let recent = job("task-recent", "finished", day * 6);
    let live = job("task-live-elsewhere", "running", day * 8);
    let users = aged("task-my-personal-notes.stdout.log", day * 8);
    let foreign = aged("notes.txt", day * 8);
    let gate = super::spill::sweep_gate::hold(&logs);
    let echo = serde_json::json!({"command": "echo golden-out"});
    mixdog_rt::time::timeout(std::time::Duration::from_secs(60), rig.shell.call(&ctx(&rig, "c1"), echo.clone()))
        .await
        .expect("the command completes while the log sweep is held")
        .unwrap();
    assert!(expired.iter().all(|p| p.exists()), "the held sweep has removed nothing yet");
    gate.notify_one();
    rig.runtime.drain_snapshots(&CancellationToken::new()).await;
    assert!(expired.iter().all(|p| !p.exists()), "the ended job's week-old logs and record went");
    assert!(recent.iter().all(|p| p.exists()), "the newer ones stayed");
    assert!(live.iter().all(|p| p.exists()), "a running job's silent logs stay");
    assert!(users.exists() && foreign.exists(), "files with no ownership record stay");
    let later = job("task-later", "finished", day * 8);
    rig.shell.call(&ctx(&rig, "c2"), echo).await.unwrap();
    rig.runtime.drain_snapshots(&CancellationToken::new()).await;
    assert!(later.iter().all(|p| p.exists()), "the sweep runs once per runtime");
}
/// What the task tool answers for an empty list, a call with no or a wrong action, a missing id and an id of no task.
#[tokio::test]
async fn the_task_tool_answers_a_bad_call_with_the_rule_it_broke() {
    let rig = rig();
    let c = ctx(&rig, "c0");
    for (input, text) in [
        (serde_json::json!({"action": "list"}), "background tasks: 0"),
        (serde_json::json!({}), "Error: task action is required"),
        (serde_json::json!({"action": "read"}), "Error: task_id is required"),
        (
            serde_json::json!({"action": "read", "task_id": "sess_abc"}),
            "Error: \"sess_abc\" is an agent/session id, not a background task_id. Agent tasks deliver completion notifications; use agent list/read only for manual recovery.",
        ),
        (serde_json::json!({"action": "poke", "task_id": "x"}), "Error: task action must be one of list|read|wait|cancel (got \"poke\")"),
        (serde_json::json!({"action": "read", "task_id": "task-missing"}), "Error: task not found: task-missing"),
        (serde_json::json!({"action": "wait", "task_id": "task-missing"}), "Error: task not found: task-missing"),
        (serde_json::json!({"action": "cancel", "task_id": "task-missing"}), "Error: task not found: task-missing"),
    ] {
        assert_eq!(body(rig.task.execute(&c, input.clone()).await), text, "{input}");
    }
}
/// A running background shell is listed and read as a bare header with its log paths.
#[tokio::test]
async fn a_running_background_shell_is_listed_and_read_as_its_header() {
    let rig = rig();
    let c = ctx(&rig, "c0");
    // A running shell `sleep 100`, id task-gold.
    let started = body(rig.shell.call(&ctx(&rig, "gold"), serde_json::json!({"command": "sleep 100", "background": true})).await);
    assert!(started.starts_with("background task\ntask_id: task-gold\nlabel: sleep 100\nstatus: running\nstarted: 2026-01-02T03:04:05.678Z\n"), "{started}");
    assert_eq!(body(rig.task.call(&c, serde_json::json!({"action": "list"})).await), "background tasks: 1\n- task-gold shell/shell running label=sleep 100");
    // `task read` of a running task that holds no result renders the bare header.
    let job = rig.runtime.get(&ThreadId::from("t"), "task-gold").unwrap();
    let shown = job.render(false, Some("")).replace(&super::jobs::shown_path(&rig.dir.path().join("l")), "/l");
    assert_eq!(
        shown,
        "background task\ntask_id: task-gold\nsurface: shell\nstatus: running\nstarted: 2026-01-02T03:04:05.678Z\nlogs: /l/task-gold.{stdout,stderr}.log"
    );
}
/// What the model reads for a timeout, a cancelled foreground command, a hold that ran out, an explicit background start
/// and the cancel of a running and an ended task.
#[tokio::test(start_paused = true)]
async fn a_timeout_a_cancel_a_hold_and_a_background_start_each_answer_with_their_own_text() {
    let mut rig = rig();
    // A clock that moves, as the hold text counts real seconds.
    let begun = tokio::time::Instant::now();
    let mut config = rig.runtime.config.clone_for_test();
    config.now_ms = Arc::new(move || golden_ms() + begun.elapsed().as_millis() as u64);
    rig.runtime = ExecRuntime::new(config);
    rig.shell = ShellTool::new(rig.runtime.clone());
    rig.task = TaskTool::new(rig.runtime.clone());
    let err = rig.shell.call(&ctx(&rig, "g1"), serde_json::json!({"command": "echo begin; Start-Sleep 30", "timeout_ms": 1500})).await.unwrap_err();
    assert_eq!(
        normalize(&err.message_for_model),
        "Error: [shell-run-failed] [timeout: 1500ms signal: SIGKILL cause: timeout] — command killed; partial effects may remain\n\nbegin\n"
    );

    // Aborted once the command is running: the kill arrives, the text names the cancellation.
    let c = ctx(&rig, "g2");
    let cancel = c.cancel.clone();
    let call = rig.shell.call(&c, serde_json::json!({"command": "echo started; Start-Sleep 30"}));
    let abort = async {
        while rig.processes.senders.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
        cancel.cancel();
    };
    let (outcome, ()) = tokio::join!(call, abort);
    assert_eq!(normalize(&body(outcome)), "Error: [shell-run-failed] [signal: SIGKILL cause: cancellation]\n\nstarted\n");

    let held = body(rig.shell.call(&ctx(&rig, "g3"), serde_json::json!({"command": "echo tick; Start-Sleep 30", "wait_ms": 1000})).await);
    assert_eq!(
        normalize(&held),
        "background task\ntask_id: JOB\nlabel: echo tick; Start-Sleep 30\nstatus: running\nstarted: TS\nlogs: LOGS\nmoved to background after the 1s hold; still running. Its result is delivered automatically when it finishes.\n\n[progress] 0.0 KB, 1 lines so far · last line: \"tick\" — still running, not an error\n\n[stdout]\ntick\n"
    );

    let started = body(rig.shell.call(&ctx(&rig, "g4"), serde_json::json!({"command": "echo tick; Start-Sleep 30", "background": true})).await);
    assert_eq!(
        normalize(&started),
        "background task\ntask_id: JOB\nlabel: echo tick; Start-Sleep 30\nstatus: running\nstarted: TS\nlogs: LOGS\nstarted in the background; still running. Its result is delivered automatically when it finishes.\n\n[progress] 0.0 KB, 1 lines so far · last line: \"tick\" — still running, not an error\n\n[stdout]\ntick\n"
    );

    let c = ctx(&rig, "g5");
    // Cancelling a task twice answers the same: it is completed and was cancelled.
    for _ in 0..2 {
        let input = serde_json::json!({"action": "cancel", "task_id": "task-g4"});
        assert_eq!(normalize(&body(rig.task.call(&c, input).await)), "status: completed\ntask_id: JOB\ncancelled: shell/shell");
    }
}
/// A caller that must have its answer before a hold would end (an agent that gives a call up after a deadline) gets it
/// then, as the end of the hold gives it: a command held for its long `wait_ms` moves to the background, and a `task`
/// wait of a long `timeout_ms` answers the task still running, each at the time the caller set and as it answers at
/// its own limit.
#[tokio::test(start_paused = true)]
async fn a_caller_that_must_have_the_answer_sooner_ends_the_shell_hold_and_the_task_wait_then() {
    let mut rig = rig();
    let begun = tokio::time::Instant::now();
    let mut config = rig.runtime.config.clone_for_test();
    config.now_ms = Arc::new(move || golden_ms() + begun.elapsed().as_millis() as u64);
    rig.runtime = ExecRuntime::new(config);
    rig.shell = ShellTool::new(rig.runtime.clone());
    rig.task = TaskTool::new(rig.runtime.clone());
    let within_a_second = |call: &str| {
        let mut c = ctx(&rig, call);
        c.options.answer_by = Some(std::time::Instant::now() + std::time::Duration::from_secs(1));
        c
    };

    let asked = tokio::time::Instant::now();
    let held = body(rig.shell.call(&within_a_second("d1"), serde_json::json!({"command": "echo tick; Start-Sleep 30", "wait_ms": 600000})).await);
    assert!(asked.elapsed() < std::time::Duration::from_secs(10), "the hold ran past the caller's time: {held}");
    assert!(held.starts_with("background task\ntask_id: task-d1\n"), "{held}");
    assert!(regex::Regex::new(r"\nmoved to background after the [01]s hold; still running\. ").unwrap().is_match(&held), "{held}");

    let asked = tokio::time::Instant::now();
    let input = serde_json::json!({"action": "wait", "task_id": "task-d1", "timeout_ms": 3_600_000});
    let output = rig.task.call(&within_a_second("d2"), input).await.unwrap();
    assert!(asked.elapsed() < std::time::Duration::from_secs(10), "the wait ran past the caller's time");
    assert!(output.meta.is_none(), "the task is still running");
    let waited = body(Ok(output));
    assert!(waited.starts_with("background task\ntask_id: task-d1\nsurface: shell\nstatus: running\n"), "{waited}");
    assert!(waited.ends_with("\n\nWait ceiling reached; task still running. Give any requested progress update. Continue independent work or wait again if the result is required."), "{waited}");
}
/// `task read`/`wait` of a finished task, `wait` that reaches its ceiling and `list` of both.
#[tokio::test(start_paused = true)]
async fn task_read_wait_and_list_report_a_finished_and_a_running_task() {
    let rig = rig();
    rig.shell.call(&ctx(&rig, "a"), serde_json::json!({"command": "echo done-out", "background": true})).await.unwrap();
    {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.values_mut().next().unwrap();
        send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: b"done-out\n".to_vec() });
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }
    let owner = ThreadId::from("t");
    rig.runtime.get(&owner, "task-a").unwrap().settled().await;
    let c = ctx(&rig, "x");
    for (action, tail) in [("read", "[stdout]\ndone-out\n"), ("wait", "(no new output)")] {
        let output = rig.task.call(&c, serde_json::json!({"action": action, "task_id": "task-a"})).await.unwrap();
        assert_eq!(
            output.meta,
            Some(serde_json::json!({
                "code": "task-completion", "executionId": "task-a", "status": "completed"
            }))
        );
        assert_eq!(
            normalize(&body(Ok(output))),
            format!("background task\ntask_id: JOB\nsurface: shell\nstatus: completed\nexit_code: 0\nstarted: TS\nfinished: TS\nlogs: LOGS\n\n{tail}"),
            "{action}"
        );
    }
    rig.processes.quiet.store(true, std::sync::atomic::Ordering::SeqCst);
    rig.shell.call(&ctx(&rig, "b"), serde_json::json!({"command": "echo tick; Start-Sleep 30", "background": true})).await.unwrap();
    {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.values_mut().find(|(tx, _)| !tx.is_closed()).unwrap();
        send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: b"tick\n".to_vec() });
    }
    let output = rig.task.call(&c, serde_json::json!({"action": "wait", "task_id": "task-b", "timeout_ms": 1000})).await.unwrap();
    assert!(output.meta.is_none(), "a running read cannot consume a future completion");
    assert_eq!(
        normalize(&body(Ok(output))),
        "background task\ntask_id: JOB\nsurface: shell\nstatus: running\nstarted: TS\nlogs: LOGS\n\n[progress] +0.0 KB, +1 lines since you last saw it · last line: \"tick\" — still running, not an error\n\n[stdout]\ntick\n\n\nWait ceiling reached; task still running. Give any requested progress update. Continue independent work or wait again if the result is required."
    );
    assert_eq!(
        normalize(&body(rig.task.call(&c, serde_json::json!({"action": "list"})).await)),
        "background tasks: 2\n- JOB shell/shell completed label=echo done-out\n- JOB shell/shell running label=echo tick; Start-Sleep 30"
    );
}
/// A call dropped mid-run (cancelled) still notes its folder.
#[tokio::test]
async fn a_cancelled_shell_call_still_notes_its_folder() {
    let rig = rig();
    let context = ctx(&rig, "x1");
    let call = rig.shell.call(&context, serde_json::json!({"command": "echo started; Start-Sleep 30"}));
    let running = async {
        while rig.processes.senders.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
    };
    // The command is running when the future is dropped.
    tokio::select! {
        _ = call => panic!("the call finished"),
        () = running => {}
    }
    assert_eq!(rig.review.notes.lock().unwrap().len(), 1);
    assert_eq!(*rig.review.notes.lock().unwrap(), vec![Some(vec![rig.dir.path().to_string_lossy().into_owned()])]);
}
/// The header a survivors task reads under, with its task id and timestamps as placeholders.
fn survivors_header(status: &str, finished: bool) -> String {
    let finished = if finished { "\nfinished: <TIME>" } else { "" };
    format!("background task\ntask_id: <TASK>\nsurface: shell\nstatus: {status}\nstarted: <TIME>{finished}")
}
/// A survivors task that ends on its own reads at every step: running without a body, completed with the
/// result's `(no new output)` (`(no output)` for an explicit tail), and nothing left to cancel afterwards.
#[tokio::test]
async fn a_survivors_task_that_ends_on_its_own_reads_as_running_then_completed() {
    let rig = rig();
    let watch = FakeSurvivors::new(true);
    let (_, task, _, tracked) = survivors_rig(&rig, watch.clone()).await;
    let read = |call: &'static str| view(&task, &rig, call, serde_json::json!({"action": "read", "task_id": "task-s1"}));
    assert_eq!(read("r1").await, survivors_header("running", false));
    watch.gone.notify_one();
    tracked.settled().await;
    let completed = format!("{}\n\n(no new output)", survivors_header("completed", true));
    assert_eq!(view(&task, &rig, "w", serde_json::json!({"action": "wait", "task_id": "task-s1", "timeout_ms": 1000})).await, completed);
    assert_eq!(read("r2").await, completed);
    assert_eq!(
        view(&task, &rig, "t", serde_json::json!({"action": "read", "task_id": "task-s1", "output": "tail"})).await,
        format!("{}\n\n(no output)", survivors_header("completed", true))
    );
    assert_eq!(view(&task, &rig, "c", serde_json::json!({"action": "cancel", "task_id": "task-s1"})).await, "Error: task not found: <TASK>");
}
/// A cancel ends the task as cancelled with no body, a second cancel finds no task, and the observer's own exit event
/// arriving while the kill is still reporting cannot make it completed (the cancel is latched before anything is signalled).
#[tokio::test]
async fn a_cancelled_survivors_task_stays_cancelled_whichever_exit_event_comes_first() {
    let rig = rig();
    let hold = Arc::new(tokio::sync::Notify::new());
    let watch = FakeSurvivors::holding(true, hold.clone());
    let (_, task, _, tracked) = survivors_rig(&rig, watch).await;
    let cancel = view(&task, &rig, "c1", serde_json::json!({"action": "cancel", "task_id": "task-s1"}));
    // The kill has signalled; the observer sees the survivors go and finishes before the kill reports.
    let observer_first = async {
        tracked.settled().await;
        hold.notify_one();
    };
    let (cancelled, ()) = tokio::join!(cancel, observer_first);
    assert_eq!(cancelled, "status: completed\ntask_id: <TASK>\ncancelled: shell/shell");
    let got = |call: &'static str, extra: JsonValue| {
        let mut args = serde_json::json!({"action": "read", "task_id": "task-s1"});
        args.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        view(&task, &rig, call, args)
    };
    let cancelled_read = format!("{}\nerror: cancelled by task control", survivors_header("cancelled", true));
    assert_eq!(got("r1", serde_json::json!({})).await, cancelled_read);
    assert_eq!(got("r2", serde_json::json!({"output": "tail"})).await, cancelled_read);
    assert_eq!(view(&task, &rig, "c2", serde_json::json!({"action": "cancel", "task_id": "task-s1"})).await, "Error: task not found: <TASK>");
}
/// The shell text a session is sent follows the platform's shell family, whatever shell the setting names.
#[test]
fn the_shell_text_follows_the_platform_and_not_the_setting() {
    let windows = super::shell::shell_spec(super::shell::ShellKind::of(true), true).definition();
    let posix = super::shell::shell_spec(super::shell::ShellKind::of(false), true).definition();
    assert_ne!(windows, posix);
    assert_eq!(windows, super::shell::shell_spec(super::shell::ShellKind::of(true), true).definition());
    for (windows, background) in [(true, true), (false, true), (true, false), (false, false)] {
        let desc = super::shell::shell_spec(super::shell::ShellKind::of(windows), background).description;
        assert!(desc.contains("read-type call placed after shell"), "{windows}/{background}: {desc}");
    }
}
/// Node `notifyToolCompletion`: the launching call's `notifyFn` takes the completion first, with
/// the meta that files it; the owner's default delivery is not used when it accepts.
#[tokio::test(start_paused = true)]
async fn a_background_end_goes_to_the_calls_notify_hook_first() {
    let owner = Arc::new(OwnerNotices::default());
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let hook = {
        let seen = seen.clone();
        ToolNotify(Arc::new(move |text: &str, meta: &JsonValue| {
            seen.lock().unwrap().push((text.to_owned(), meta.clone()));
            true
        }))
    };
    background_end(Some(hook), &owner).await;
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert!(seen[0].0.contains("task-c1"), "{}", seen[0].0);
    assert_eq!(seen[0].1["execution_surface"], "shell");
    assert_eq!(seen[0].1["execution_id"], "task-c1");
    assert_eq!(seen[0].1["status"], "cancelled");
    assert_eq!(seen[0].1["type"], "shell_task_result");
    assert!(owner.0.lock().unwrap().is_empty());
    // The whole meta of a cancelled job.
    assert_eq!(
        seen[0].1,
        serde_json::json!({
            "caller_session_id": "t", "execution_id": "task-c1", "execution_surface": "shell",
            "instruction": "Shell task was cancelled (exit 137)", "status": "cancelled", "type": "shell_task_result"
        })
    );
}
/// The instruction a completion notice carries for each kind of end: completed, a non-zero exit that stays completed,
/// cancelled, timed out, a signal death and no exit status.
#[test]
fn the_completion_instruction_names_how_the_task_ended() {
    for (status, code, want) in [
        ("completed", Some(0), "Shell task completed (exit 0)"),
        ("completed", Some(3), "Shell task completed (exit 3)"),
        ("cancelled", Some(137), "Shell task was cancelled (exit 137)"),
        ("failed", Some(124), "Shell task failed (exit 124)"),
        ("failed", None, "Shell task failed (exit n/a)"),
    ] {
        assert_eq!(super::jobs::completion_instruction(status, code), want, "{status} {code:?}");
    }
}
fn elevation_commands() -> Vec<(String, String)> {
    let message = |rule: &str| {
        format!(
            "Error: command requires user approval for elevation — Command requests elevated privileges [rule elevation: \"{rule}\"]; no approval was granted for this call"
        )
    };
    [
        ("Start-Process powershell -Verb RunAs", "Start-Process powershell -Verb RunAs"),
        ("start-process notepad -verb runas", "start-process notepad -verb runas"),
        ("Start-Process notepad -Verb:RunAs", "Start-Process notepad -Verb:RunAs"),
        ("Start-Process notepad -Verb:'RunAs'", "Start-Process notepad -Verb:RunAs"),
        ("Start-Process notepad -Verb:\"RunAs\"", "Start-Process notepad -Verb:RunAs"),
        ("Start-Process notepad -Verb 'RunAs'", "Start-Process notepad -Verb RunAs"),
    ]
    .into_iter()
    .map(|(command, matched)| (command.to_owned(), message(matched)))
    .collect()
}
/// An elevation request is refused with its rule when the runtime does not approve the call, and runs when it does
/// (the default: the OS prompt).
#[tokio::test]
async fn an_unapproved_elevation_is_refused_with_its_rule_and_never_spawned() {
    let commands = elevation_commands();
    assert_eq!(commands.len(), 6);
    let rig = rig_with(Arc::new(RefuseElevation));
    for (i, (command, message)) in commands.iter().enumerate() {
        let err = rig.shell.call(&ctx(&rig, &format!("e{i}")), serde_json::json!({"command": command, "background": true})).await.unwrap_err();
        assert_eq!(err.message_for_model, message.replacen("Error: ", "Error: [shell-tool-failed] ", 1), "{command:?}");
    }
    assert!(rig.processes.senders.lock().unwrap().is_empty());

    let rig = rig_with(Arc::new(OsPromptElevation));
    for (i, (command, _)) in commands.iter().enumerate() {
        let out = body(rig.shell.call(&ctx(&rig, &format!("e{i}")), serde_json::json!({"command": command, "background": true})).await);
        assert!(!out.contains("requires user approval"), "{command:?}: {out}");
        assert!(out.contains("still running") || out.starts_with("[exit code: 0]"), "{command:?}: {out}");
    }
}
#[tokio::test]
async fn a_real_echo_answers_its_exit_code_and_its_output() {
    let rig = real_rig();
    let text = body(rig.shell.call(&ctx(&rig, "r1"), serde_json::json!({"command": "echo golden-out"})).await);
    assert_eq!(text, "[exit code: 0]\n\ngolden-out\n");
}
/// A shell that has completed leaves the stoppable list, and stopping it answers how it ended and
/// cancels nothing.
#[tokio::test]
async fn a_completed_shell_leaves_the_stoppable_list_and_its_stop_says_how_it_ended() {
    let rig = rig();
    let control = ShellControl::new(rig.runtime.clone(), rig.manager.clone());
    let owner = ThreadId::from("sess_b");
    background_of(&rig, "b", owner.as_str(), "sleep 100").await;
    rig.shell
        .call(
            &{
                let mut c = ctx(&rig, "d");
                c.thread_id = owner.clone();
                c
            },
            serde_json::json!({"command": "echo done-out", "background": true}),
        )
        .await
        .unwrap();
    let ids = |control: &ShellControl| control.list_stoppable(&owner).into_iter().map(|job| job.task_id).collect::<Vec<_>>();
    // Listed in the order they started.
    assert_eq!(ids(&control), ["task-b", "task-d"]);
    let handle = rig.runtime.get(&owner, "task-d").unwrap().handle.clone();
    {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&handle).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }
    rig.runtime.get(&owner, "task-d").unwrap().settled().await;
    assert_eq!(ids(&control), ["task-b"]);
    let answer = control.stop_job(&owner, "task-d").await;
    assert_eq!(answer, serde_json::json!({"error": "task already completed: task-d", "finished": true, "stopped": false}));
}
/// The watchdog's stop of a turn ends the shells the turn started (at or after its ask, its own session's only)
/// without waiting, and the handoff splits them into confirmed gone and still stopping. A kill that cannot be sent is an
/// unconfirmed kill.
#[tokio::test]
async fn a_stalled_turns_reap_stops_and_splits_the_shells_of_the_turn() {
    use std::sync::atomic::Ordering::SeqCst;
    let names =
        |value: &JsonValue| -> std::collections::BTreeSet<String> { value.as_array().unwrap().iter().map(|id| id.as_str().unwrap().to_owned()).collect() };
    // Four jobs of the turn's session started 20 s, 3 s, 1 s and 0 s before the clock's reading, and one of another session.
    let jobs = serde_json::json!([
        {"id": "old", "startedOffset": -20000}, {"id": "mine-a", "startedOffset": -3000}, {"id": "mine-b", "startedOffset": -1000},
        {"id": "mine-c", "startedOffset": 0}, {"id": "theirs", "startedOffset": -1000, "session": "sess_other"}
    ]);
    let cases = serde_json::json!([
        {"name": "a confirmed kill is stopped", "kill": "confirmed", "askOffset": -5000, "stopped": ["mine-a", "mine-b", "mine-c"], "stopping": [], "cancelled": ["mine-a", "mine-b", "mine-c"]},
        {"name": "an unconfirmed kill is still stopping", "kill": "unconfirmed", "askOffset": -5000, "stopped": [], "stopping": ["mine-a", "mine-b", "mine-c"], "cancelled": ["mine-a", "mine-b", "mine-c"]},
        {"name": "a job without a kill outcome is stopped once gone", "kill": "none", "askOffset": -5000, "stopped": ["mine-a", "mine-b", "mine-c"], "stopping": [], "cancelled": ["mine-a", "mine-b", "mine-c"]},
        {"name": "a turn that started after every job stops none", "kill": "confirmed", "askOffset": 1000, "stopped": [], "stopping": [], "cancelled": []},
        {"name": "a turn that started before every job stops all of its session", "kill": "confirmed", "askOffset": -100000, "stopped": ["old", "mine-a", "mine-b", "mine-c"], "stopping": [], "cancelled": ["old", "mine-a", "mine-b", "mine-c"]},
    ]);
    for case in cases.as_array().unwrap() {
        let case = &{
            let mut case = case.clone();
            case["session"] = "sess_turn".into();
            case["jobs"] = jobs.clone();
            case
        };
        let name = case["name"].as_str().unwrap();
        let rig = rig();
        let clock = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let mut config = rig.runtime.config.clone_for_test();
        config.now_ms = {
            let clock = clock.clone();
            Arc::new(move || clock.load(SeqCst))
        };
        let runtime = ExecRuntime::new(config);
        let shell = ShellTool::new(runtime.clone());
        let control = ShellControl::new(runtime.clone(), rig.manager.clone());
        let owner = ThreadId::from(case["session"].as_str().unwrap());
        let now = 1_000_000_i64;
        for job in case["jobs"].as_array().unwrap() {
            clock.store((now + job["startedOffset"].as_i64().unwrap()) as u64, SeqCst);
            let mut call = ctx(&rig, job["id"].as_str().unwrap());
            call.thread_id = ThreadId::from(job["session"].as_str().unwrap_or(owner.as_str()));
            shell.call(&call, serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
        }
        rig.processes.refuse_kill.store(case["kill"] == "unconfirmed", SeqCst);
        control.reap_since(&owner, (now + case["askOffset"].as_i64().unwrap()) as u64);
        let reaped = names(&case["cancelled"]);
        if case["kill"] != "unconfirmed" {
            for id in &reaped {
                let job = runtime.get(&owner, &format!("task-{id}")).unwrap();
                job.settled().await;
            }
        }
        for job in case["jobs"].as_array().unwrap() {
            let id = job["id"].as_str().unwrap();
            let session = ThreadId::from(job["session"].as_str().unwrap_or(owner.as_str()));
            let running = runtime.get(&session, &format!("task-{id}")).unwrap().is_running();
            let held = control.tasks().get(&format!("task-{id}")).unwrap().termination_unconfirmed;
            assert_eq!(!(running && !held), reaped.contains(id), "{name}: {id} stopped or held");
        }
        let (stopped, stopping) = control.take_reaped(&owner);
        let strip = |ids: Vec<String>| ids.into_iter().map(|id| id.trim_start_matches("task-").to_owned()).collect::<std::collections::BTreeSet<_>>();
        assert_eq!(strip(stopped), names(&case["stopped"]), "{name}: stopped");
        assert_eq!(strip(stopping), names(&case["stopping"]), "{name}: stopping");
        assert!(control.take_reaped(&owner).0.is_empty(), "{name}: the list is handed out once");
    }
}

#[tokio::test]
async fn reaped_metadata_releases_on_owner_end_and_expiry() {
    use std::sync::atomic::AtomicU64;
    use std::sync::atomic::Ordering::SeqCst;

    let empty: (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    let wait = std::time::Duration::from_secs(5);

    let base = rig();
    let now = Arc::new(AtomicU64::new(golden_ms()));
    let mut config = base.runtime.config.clone_for_test();
    let task_clock = now.clone();
    config.tasks = Arc::new(mixdog_spawn::tasks::TaskRegistry::new(Arc::new(Strips(tokio::sync::watch::channel(0u64).0)), move || task_clock.load(SeqCst)));
    let rt_clock = now.clone();
    config.now_ms = Arc::new(move || rt_clock.load(SeqCst));
    let runtime = ExecRuntime::new(config);
    let shell = ShellTool::new(runtime.clone());
    let control = ShellControl::new(runtime.clone(), base.manager.clone());

    let closed_owner = ThreadId::from("sess_reaped_closed");
    let active_worker = ThreadId::from("sess_reaped_worker");
    let idle_owner = ThreadId::from("sess_reaped_idle");
    let held_owner = ThreadId::from("sess_reaped_held");
    let race_close = ThreadId::from("sess_reaped_race_close");
    let race_exp = ThreadId::from("sess_reaped_race_exp");
    let ask_ms = golden_ms();

    for (call_id, owner) in
        [("rc", &closed_owner), ("rw", &active_worker), ("ri", &idle_owner), ("rh", &held_owner), ("rclose", &race_close), ("rexp", &race_exp)]
    {
        let mut call = ctx(&base, call_id);
        call.thread_id = owner.clone();
        shell.call(&call, serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    }

    control.reap_since(&closed_owner, ask_ms);
    control.reap_since(&active_worker, ask_ms);
    control.reap_since(&idle_owner, ask_ms);
    for (owner, id) in [(&closed_owner, "task-rc"), (&active_worker, "task-rw"), (&idle_owner, "task-ri")] {
        let job = runtime.get(owner, id).unwrap();
        mixdog_rt::time::timeout(wait, job.settled()).await.expect("reaped job settles");
    }

    base.processes.refuse_kill.store(true, SeqCst);
    control.reap_since(&held_owner, ask_ms);
    control.reap_since(&held_owner, ask_ms);
    base.processes.refuse_kill.store(false, SeqCst);
    assert!(control.hold("task-rh").is_some(), "unconfirmed reap holds the job");

    // 1. Owner close clears stale reaped metadata while preserving another owner's handoff.
    control.cancel_owned(&closed_owner);
    assert!(control.tasks().get("task-rc").unwrap().owner_closed);
    assert_eq!(control.take_reaped(&closed_owner), empty, "closing an owner must release stale reaped metadata");
    assert_eq!(control.take_reaped(&active_worker), (vec!["task-rw".to_owned()], Vec::<String>::new()));
    assert_eq!(control.take_reaped(&active_worker), empty);

    // 2. Concurrent close during an in-flight reap cannot strand a newly noted ID.
    let inflight_close = runtime.begin_reap(&race_close);
    let race_close_job = runtime.get(&race_close, "task-rclose").unwrap();
    control.cancel_owned(&race_close);
    mixdog_rt::time::timeout(wait, race_close_job.settled()).await.expect("closed race job settles");
    inflight_close.finish(vec!["task-rclose".to_owned()]);
    assert_eq!(control.take_reaped(&race_close), empty, "in-flight reap finishing after owner close must not strand ID");

    // 3. Retention expiry prunes unclosed-owner stale IDs and refuses late notes for expired jobs,
    //    while keeping unconfirmed holds reportable.
    let inflight_exp = runtime.begin_reap(&race_exp);
    let race_exp_job = runtime.get(&race_exp, "task-rexp").unwrap();
    assert_eq!(control.stop_job(&race_exp, "task-rexp").await, serde_json::json!({ "stopped": true }));
    mixdog_rt::time::timeout(wait, race_exp_job.settled()).await.expect("stopped race job settles");

    let finished = control.tasks().get("task-ri").unwrap().finished_at_ms.unwrap().max(control.tasks().get("task-rexp").unwrap().finished_at_ms.unwrap());
    now.store(finished + mixdog_spawn::tasks::FINISHED_RETENTION_MS + 1, SeqCst);
    assert!(runtime.get(&idle_owner, "task-ri").is_none());
    assert!(runtime.get(&race_exp, "task-rexp").is_none());
    assert_eq!(control.take_reaped(&idle_owner), empty, "expiring an unclosed owner's reaped job must prune stale metadata");
    inflight_exp.finish(vec!["task-rexp".to_owned()]);
    assert_eq!(control.take_reaped(&race_exp), empty, "in-flight reap finishing after expiry must not strand ID");

    assert!(control.hold("task-rh").is_some(), "unconfirmed hold outlives retention");
    assert_eq!(control.take_reaped(&held_owner), (Vec::<String>::new(), vec!["task-rh".to_owned(), "task-rh".to_owned()]));

    // 4. Closing an owner with an unconfirmed hold releases stale reaped metadata and blocks late re-noting,
    //    while keeping the orphaned hold intact until terminated.
    base.processes.refuse_kill.store(true, SeqCst);
    control.reap_since(&held_owner, ask_ms);
    control.cancel_owned(&held_owner);
    assert_eq!(control.take_reaped(&held_owner), empty, "closing an owner with an unconfirmed hold releases stale reaped metadata");
    assert!(control.hold("task-rh").is_some(), "unconfirmed hold survives owner close");
    assert!(control.tasks().get("task-rh").unwrap().owner_closed);
    control.reap_since(&held_owner, ask_ms);
    assert_eq!(control.take_reaped(&held_owner), empty, "late reap after owner close must not re-note closed-owner job");

    base.processes.refuse_kill.store(false, SeqCst);
    let held_job = runtime.get(&held_owner, "task-rh").unwrap();
    control.cancel_owned(&held_owner);
    mixdog_rt::time::timeout(wait, held_job.settled()).await.expect("held job settles on retry close");
}

#[tokio::test]
async fn covered_shell_commands_run_and_return_output_with_advisory_note() {
    let rig = rig();
    std::fs::write(rig.dir.path().join("notes.txt"), "alpha\nfoo bar\nomega\n").unwrap();
    std::fs::create_dir_all(rig.dir.path().join("sub")).unwrap();
    std::fs::write(rig.dir.path().join("sub/item.txt"), "hi\n").unwrap();

    let offered = Some(Arc::new(vec!["read".to_owned(), "grep".to_owned(), "list".to_owned()]));
    let make_ctx = |rig: &Rig, id: &str| {
        let mut c = ctx(rig, id);
        c.files = Arc::new(mixdog_workspace::localfs::LocalFileService::new());
        c.options.offered_tools = offered.clone();
        c
    };

    // POSIX covered commands run and return output + advisory note (never refused).
    for (id, command, out) in [
        ("c-cat", "cat notes.txt", "alpha\n"),
        ("c-head", "head -n 1 notes.txt", "alpha\n"),
        ("c-tail", "tail -n 1 notes.txt", "omega\n"),
        ("c-ls", "ls sub", "item.txt\n"),
    ] {
        let c = make_ctx(&rig, id);
        let shell = ShellTool::new(rig.runtime.clone());
        let procs = rig.processes.clone();
        let handle = ProcessHandle(format!("task-{id}"));
        let run = tokio::spawn(async move { shell.call(&c, serde_json::json!({"command": command})).await });
        procs.spawned.notified().await;
        {
            let mut senders = procs.senders.lock().unwrap();
            let (tx, seq) = senders.get_mut(&handle).unwrap();
            send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: out.as_bytes().to_vec() });
            send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
        }
        let text = body(run.await.unwrap());
        assert!(text.contains(out), "{command}: missing output in {text}");
        assert!(text.contains(SHELL_FILE_READ_NOTE), "{command}: missing advisory note in {text}");
        assert!(!text.contains("Blocked: the built-in tools cover"), "{command}: unexpected refusal in {text}");
    }

    // grep also runs with the advisory note when offered.
    let grep_text = body(rig.shell.call(&make_ctx(&rig, "c-grep"), serde_json::json!({"command": "grep foo notes.txt"})).await);
    assert!(grep_text.contains(SHELL_FILE_READ_NOTE), "grep: missing advisory note in {grep_text}");
    assert!(!grep_text.contains("Blocked: the built-in tools cover"), "grep: unexpected refusal in {grep_text}");

    // PowerShell covered commands run with the advisory note.
    let ps_rig = rig_shell(mixdog_rt::testing::tokens(), Arc::new(OsPromptElevation), None, true);
    std::fs::write(ps_rig.dir.path().join("notes.txt"), "alpha\nfoo bar\n").unwrap();
    for (id, command, out) in [("ps-gc", "Get-Content notes.txt", "alpha\n"), ("ps-sls", "Select-String foo notes.txt", "notes.txt:2:foo bar\n")] {
        let c = make_ctx(&ps_rig, id);
        let shell = ShellTool::new(ps_rig.runtime.clone());
        let procs = ps_rig.processes.clone();
        let handle = ProcessHandle(format!("task-{id}"));
        let run = tokio::spawn(async move { shell.call(&c, serde_json::json!({"command": command})).await });
        procs.spawned.notified().await;
        {
            let mut senders = procs.senders.lock().unwrap();
            let (tx, seq) = senders.get_mut(&handle).unwrap();
            send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: out.as_bytes().to_vec() });
            send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
        }
        let text = body(run.await.unwrap());
        assert!(text.contains(out), "{command}: missing output in {text}");
        assert!(text.contains(SHELL_FILE_READ_NOTE), "{command}: missing advisory note in {text}");
    }

    // A leading `cd` moves into cwd with its note and runs there.
    let cd_text = body(rig.shell.call(&make_ctx(&rig, "c-cd"), serde_json::json!({"command": "cd sub && echo hi"})).await);
    assert!(cd_text.contains("hi\n"), "{cd_text}");
    assert!(cd_text.contains("Moved `cd sub` into cwd."), "{cd_text}");
    assert_eq!(rig.processes.cwds.lock().unwrap().last().unwrap().as_path(), rig.dir.path().join("sub").as_path());
}

#[tokio::test]
async fn shell_waits_for_slot_when_concurrent_limit_is_reached() {
    let rig = rig();
    let pool = Arc::new(LocalShellAdmission::new(2, 16));
    rig.runtime.set_admission(pool.clone());

    let finish = |procs: &FakeProcesses, id: &str| {
        let mut senders = procs.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle(format!("task-{id}"))).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    };

    let (s1, c1) = (ShellTool::new(rig.runtime.clone()), ctx(&rig, "fg1"));
    let (s2, c2) = (ShellTool::new(rig.runtime.clone()), ctx(&rig, "fg2"));
    let h1 = tokio::spawn(async move { s1.call(&c1, serde_json::json!({"command": "npm run dev"})).await });
    rig.processes.spawned.notified().await;
    let h2 = tokio::spawn(async move { s2.call(&c2, serde_json::json!({"command": "npm run dev"})).await });
    rig.processes.spawned.notified().await;
    assert_eq!(pool.active(), 2);

    // A 3rd shell waits for a slot instead of failing with "too many running processes".
    let (s3, c3) = (ShellTool::new(rig.runtime.clone()), ctx(&rig, "fg3"));
    let h3 = tokio::spawn(async move {
        let env = |k: &str| (k == "MIXDOG_SHELL_ADMISSION_WAIT_MS").then(|| "5000".to_owned());
        s3.run(&c3, serde_json::json!({"command": "echo waited-ok"}), false, &env).await
    });
    mixdog_rt::time::timeout(std::time::Duration::from_secs(5), pool.wait_counts(2, 1)).await.expect("3rd shell queues");

    // Releasing one foreground slot lets the 3rd call run and return its output.
    finish(&rig.processes, "fg1");
    let _ = h1.await.unwrap().unwrap();
    let out3 = body(h3.await.unwrap());
    assert_eq!(out3, "[exit code: 0]\n\nwaited-ok\n");

    finish(&rig.processes, "fg2");
    let _ = h2.await.unwrap().unwrap();
    mixdog_rt::time::timeout(std::time::Duration::from_secs(5), pool.wait_counts(0, 0)).await.expect("all foreground slots released");
}

#[tokio::test]
async fn saturated_shell_queues_as_background_task_and_runs_when_slot_frees() {
    let told = Arc::new(Told::default());
    let rig = rig_full(Arc::new(OsPromptElevation), Some(told.clone()));
    let pool = Arc::new(LocalShellAdmission::new(1, 16));
    rig.runtime.set_admission(pool.clone());

    let (s1, c1) = (ShellTool::new(rig.runtime.clone()), ctx(&rig, "hold1"));
    let h1 = tokio::spawn(async move { s1.call(&c1, serde_json::json!({"command": "npm run dev"})).await });
    rig.processes.spawned.notified().await;
    assert_eq!(pool.active(), 1);

    // When admission wait expires, the call queues as a background task instead of failing.
    let short_wait = |k: &str| (k == "MIXDOG_SHELL_ADMISSION_WAIT_MS").then(|| "20".to_owned());
    let queued_text = body(rig.shell.run(&ctx(&rig, "q1"), serde_json::json!({"command": "echo queued-ok"}), false, &short_wait).await);
    assert!(queued_text.contains("task_id: task-q1"), "{queued_text}");
    assert!(queued_text.contains("queued as background task [task_id: task-q1] that starts when an execution slot frees"), "{queued_text}");
    assert!(!queued_text.contains("logs:"), "unstarted queued task has no log files yet: {queued_text}");

    let queued2_text = body(rig.shell.run(&ctx(&rig, "q2"), serde_json::json!({"command": "echo never-runs"}), false, &short_wait).await);
    assert!(queued2_text.contains("task_id: task-q2"), "{queued2_text}");
    mixdog_rt::time::timeout(std::time::Duration::from_secs(5), pool.wait_counts(1, 2)).await.expect("both queued tasks wait on pool");
    assert_eq!(rig.processes.seen.lock().unwrap().len(), 1, "queued tasks wait before spawning");

    // Cancelling a queued task settles it cleanly without ever spawning it and without naming an uncreated output file.
    let cancelled = body(rig.task.call(&ctx(&rig, "cancel-q2"), serde_json::json!({"action": "cancel", "task_id": "task-q2"})).await);
    assert_eq!(cancelled, "status: completed\ntask_id: task-q2\ncancelled: shell/shell");
    let q2 = rig.runtime.get(&ThreadId::from("t"), "task-q2").unwrap();
    q2.settled().await;
    assert_eq!(q2.status(), JobStatus::Cancelled);
    {
        let notices = told.0.lock().unwrap();
        let (_, key, notice) = notices.iter().find(|(_, k, _)| k == "shell/task-q2/cancelled").expect("cancelled notification");
        assert_eq!(key, "shell/task-q2/cancelled");
        assert!(!notice.contains("<output-file>"), "unstarted task notification must not name an uncreated output file: {notice}");
    }

    // Finishing the foreground holder lets `task-q1` acquire the slot, run, and finish.
    {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-hold1".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }
    let _ = h1.await.unwrap().unwrap();
    let q1 = rig.runtime.get(&ThreadId::from("t"), "task-q1").unwrap();
    q1.settled().await;
    assert_eq!(q1.status(), JobStatus::Completed);
    let waited = body(rig.task.call(&ctx(&rig, "read-q1"), serde_json::json!({"action": "read", "task_id": "task-q1"})).await);
    assert!(waited.contains("queued-ok"), "{waited}");
    assert_eq!(rig.processes.seen.lock().unwrap().len(), 2, "only hold1 and q1 spawned");
    // Observe the queued task's lease release instead of assuming it already ran before q1.settled() returned here.
    mixdog_rt::time::timeout(std::time::Duration::from_secs(5), pool.wait_counts(0, 0)).await.expect("queued task releases slot after settling");
}

#[tokio::test]
async fn queued_powershell_stdin_write_failure_reports_input_failure_not_cancelled() {
    let told = Arc::new(Told::default());
    let rig = rig_shell(mixdog_rt::testing::tokens(), Arc::new(OsPromptElevation), Some(told.clone()), true);
    let pool = Arc::new(LocalShellAdmission::new(1, 16));
    rig.runtime.set_admission(pool.clone());

    let (s1, c1) = (ShellTool::new(rig.runtime.clone()), ctx(&rig, "ps-hold"));
    let h1 = tokio::spawn(async move { s1.call(&c1, serde_json::json!({"command": "npm run dev"})).await });
    rig.processes.spawned.notified().await;
    assert_eq!(pool.active(), 1);

    let short_wait = |k: &str| (k == "MIXDOG_SHELL_ADMISSION_WAIT_MS").then(|| "20".to_owned());
    let queued = body(rig.shell.run(&ctx(&rig, "ps-q1"), serde_json::json!({"command": "echo hi"}), false, &short_wait).await);
    assert!(queued.contains("task_id: task-ps-q1"), "{queued}");
    mixdog_rt::time::timeout(std::time::Duration::from_secs(5), pool.wait_counts(1, 1)).await.expect("queued powershell task waits");

    // Break stdin writes before releasing the slot so the queued PowerShell job fails to receive its script.
    rig.processes.refuse_write.store(true, std::sync::atomic::Ordering::SeqCst);
    {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-ps-hold".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }
    let _ = h1.await.unwrap().unwrap();

    let q1 = rig.runtime.get(&ThreadId::from("t"), "task-ps-q1").unwrap();
    q1.settled().await;
    assert_eq!(q1.status(), JobStatus::Failed);
    let read = body(rig.task.call(&ctx(&rig, "read-ps-q1"), serde_json::json!({"action": "read", "task_id": "task-ps-q1"})).await);
    assert!(read.contains("status: failed"), "{read}");
    assert!(read.contains("[stdin write failed]"), "{read}");
    assert!(!read.contains("was cancelled"), "{read}");
    {
        let notices = told.0.lock().unwrap();
        let (_, _, notice) = notices.iter().find(|(_, k, _)| k == "shell/task-ps-q1/failed").expect("failed notification");
        assert!(notice.contains("[stdin write failed]"), "{notice}");
        assert!(!notice.contains("was cancelled"), "{notice}");
    }
    mixdog_rt::time::timeout(std::time::Duration::from_secs(5), pool.wait_counts(0, 0)).await.expect("slot released after stdin failure");
}

#[tokio::test]
async fn running_background_jobs_do_not_count_toward_shell_limit() {
    let rig = rig();
    let pool = Arc::new(LocalShellAdmission::new(2, 16));
    rig.runtime.set_admission(pool.clone());

    // Start 3 running background jobs when max_shells is 2: none hold a foreground shell slot.
    for id in ["bg1", "bg2", "bg3"] {
        let out = body(rig.shell.call(&ctx(&rig, id), serde_json::json!({"command": "sleep 100", "background": true})).await);
        assert!(out.contains(&format!("task_id: task-{id}")), "{out}");
    }
    assert_eq!(pool.active(), 0, "background jobs release their shell slot on promotion");
    assert_eq!(rig.runtime.list(&ThreadId::from("t")).len(), 3);

    // 2 foreground shells still run concurrently while all 3 background jobs keep running.
    let (s1, c1) = (ShellTool::new(rig.runtime.clone()), ctx(&rig, "fg1"));
    let (s2, c2) = (ShellTool::new(rig.runtime.clone()), ctx(&rig, "fg2"));
    let h1 = tokio::spawn(async move { s1.call(&c1, serde_json::json!({"command": "npm run dev"})).await });
    rig.processes.spawned.notified().await;
    let h2 = tokio::spawn(async move { s2.call(&c2, serde_json::json!({"command": "npm run dev"})).await });
    rig.processes.spawned.notified().await;
    assert_eq!(pool.active(), 2);

    // Promoting a foreground shell via hold expiry (answer_by) also releases its slot immediately.
    let mut c3 = ctx(&rig, "promo1");
    c3.options.answer_by = Some(std::time::Instant::now() + std::time::Duration::from_millis(15));
    {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-fg1".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }
    let _ = h1.await.unwrap().unwrap();
    assert_eq!(pool.active(), 1);
    let promoted = body(rig.shell.call(&c3, serde_json::json!({"command": "npm run dev"})).await);
    assert!(promoted.contains("task_id: task-promo1"), "{promoted}");
    assert_eq!(pool.active(), 1, "only fg2 still holds a foreground slot");

    {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-fg2".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }
    let _ = h2.await.unwrap().unwrap();
    assert_eq!(pool.active(), 0);

    for id in ["task-bg1", "task-bg2", "task-bg3", "task-promo1"] {
        rig.task.call(&ctx(&rig, &format!("c-{id}")), serde_json::json!({"action": "cancel", "task_id": id})).await.unwrap();
    }
}

#[test]
fn local_shell_admission_reads_max_concurrent_shells_from_env() {
    let default_pool = LocalShellAdmission::from_env(&|_| None);
    assert_eq!(default_pool.max_shells(), 64);
    let custom = LocalShellAdmission::from_env(&|k| match k {
        "MIXDOG_MAX_CONCURRENT_SHELLS" => Some("3.9".to_owned()),
        "MIXDOG_RESOURCE_MAX_QUEUE" => Some("0".to_owned()),
        _ => None,
    });
    assert_eq!(custom.max_shells(), 3);
    let invalid = LocalShellAdmission::from_env(&|k| (k == "MIXDOG_MAX_CONCURRENT_SHELLS").then(|| "0".to_owned()));
    assert_eq!(invalid.max_shells(), 64);
}

#[cfg(windows)]
type PriorityRaw = Option<u32>;
#[cfg(unix)]
type PriorityRaw = Option<i32>;

/// A child's priority as the shell tool got it, before promotion.
#[derive(Clone, Copy)]
struct Launched {
    raw: PriorityRaw,
    /// At or below below-normal already, which a demotion leaves as it is.
    low: bool,
}

/// Wraps a real `LocalProcessManager`: every spawned child is moved to normal scheduling priority where the OS allows it, its launch
/// priority is kept for the assertions, and an optional hook runs right after spawn (before promotion) to test live opt-out evaluation.
struct NormalPriorityProcesses {
    inner: Arc<mixdog_spawn::LocalProcessManager>,
    wait_for_output: bool,
    launched: Mutex<HashMap<u32, Launched>>,
    on_spawn: Mutex<Option<Box<dyn FnMut(u32) + Send>>>,
    /// Every job the shell tool asked to demote.
    demoted: Mutex<Vec<ProcessHandle>>,
}

impl NormalPriorityProcesses {
    fn new(inner: Arc<mixdog_spawn::LocalProcessManager>, wait_for_output: bool) -> Self {
        Self { inner, wait_for_output, launched: Mutex::new(HashMap::new()), on_spawn: Mutex::new(None), demoted: Mutex::new(Vec::new()) }
    }

    async fn wait_until_running(&self, handle: &ProcessHandle) {
        if !self.wait_for_output {
            return;
        }
        let mut sub = self.inner.subscribe(handle, Some(0)).expect("ready subscription attaches");
        let got_output = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while let Some(event) = sub.next().await {
                if matches!(event, ProcessEvent::Output { .. }) {
                    return true;
                }
            }
            false
        })
        .await
        .expect("child emitted ready output before promotion");
        assert!(got_output, "child exited before emitting ready output");
    }

    fn prepare_spawned(&self, pid: u32) {
        use mixdog_spawn::priority::inspect;
        // An unprivileged Unix child cannot be raised above the positive nice it inherits from the runner.
        let _ = inspect::set_normal(pid);
        let launched = Launched { raw: inspect::priority_raw(pid), low: inspect::is_below_normal(pid) || inspect::is_lower_than_below_normal(pid) };
        self.launched.lock().unwrap().insert(pid, launched);
        if let Some(hook) = self.on_spawn.lock().unwrap().as_mut() {
            hook(pid);
        }
    }

    fn asked_to_demote(&self, handle: &ProcessHandle) -> bool {
        self.demoted.lock().unwrap().contains(handle)
    }

    fn launched(&self, pid: u32) -> Launched {
        *self.launched.lock().unwrap().get(&pid).expect("the job's child was spawned through this manager")
    }
}

#[async_trait]
impl ProcessManager for NormalPriorityProcesses {
    async fn spawn(&self, request: SpawnRequest) -> Result<SpawnedProcess, ProcessError> {
        let spawned = self.inner.spawn(request).await?;
        self.wait_until_running(&spawned.handle).await;
        self.prepare_spawned(spawned.pid);
        Ok(spawned)
    }

    async fn spawn_subscribed(&self, request: SpawnRequest) -> Result<(SpawnedProcess, Box<dyn EventSource<ProcessEvent>>), ProcessError> {
        let (spawned, events) = self.inner.spawn_subscribed(request).await?;
        self.wait_until_running(&spawned.handle).await;
        self.prepare_spawned(spawned.pid);
        Ok((spawned, events))
    }

    async fn spawn_subscribed_cancellable(
        &self,
        request: SpawnRequest,
        cancel: CancellationToken,
    ) -> Result<(SpawnedProcess, Box<dyn EventSource<ProcessEvent>>), ProcessError> {
        let (spawned, events) = self.inner.spawn_subscribed_cancellable(request, cancel).await?;
        self.wait_until_running(&spawned.handle).await;
        self.prepare_spawned(spawned.pid);
        Ok((spawned, events))
    }

    fn subscribe(&self, handle: &ProcessHandle, from_seq: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
        self.inner.subscribe(handle, from_seq)
    }

    fn subscribe_holding(&self, handle: &ProcessHandle, from_seq: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
        self.inner.subscribe_holding(handle, from_seq)
    }

    async fn write_stdin(&self, handle: &ProcessHandle, bytes: Vec<u8>) -> Result<(), ProcessError> {
        self.inner.write_stdin(handle, bytes).await
    }

    async fn write_stdin_whole(&self, handle: &ProcessHandle, bytes: Vec<u8>) -> Result<(), ProcessError> {
        self.inner.write_stdin_whole(handle, bytes).await
    }

    fn close_stdin(&self, handle: &ProcessHandle) -> Result<(), ProcessError> {
        self.inner.close_stdin(handle)
    }

    fn resize_pty(&self, handle: &ProcessHandle, size: PtySize) -> Result<(), ProcessError> {
        self.inner.resize_pty(handle, size)
    }

    fn kill(&self, handle: &ProcessHandle) -> Result<(), ProcessError> {
        self.inner.kill(handle)
    }

    fn terminate(&self, handle: &ProcessHandle) -> Result<(), ProcessError> {
        self.inner.terminate(handle)
    }

    fn list(&self) -> Vec<ProcessInfo> {
        self.inner.list()
    }

    fn claim(&self, handle: &ProcessHandle, owner: ProcessOwner, time_limit: Option<std::time::Duration>) -> Result<(), ProcessError> {
        self.inner.claim(handle, owner, time_limit)
    }

    fn arm_time_limit(&self, handle: &ProcessHandle, limit: std::time::Duration) -> Result<(), ProcessError> {
        self.inner.arm_time_limit(handle, limit)
    }

    fn lower_priority(&self, handle: &ProcessHandle) -> Result<(), ProcessError> {
        self.demoted.lock().unwrap().push(handle.clone());
        self.inner.lower_priority(handle)
    }
}

/// Promoted background shell jobs run below normal priority (`shell-jobs.mjs:122-128`, `:626`)
/// via the process manager's owned root, honour `MIXDOG_BG_PRIORITY=0` evaluated live at promotion,
/// never raise a process already below normal, and ignore exited processes safely. Each expectation
/// follows the priority the job launched at, which on Unix is at least the runner's nice.
#[tokio::test]
async fn promoted_background_shell_runs_below_normal_priority_unless_opted_out() {
    use std::sync::atomic::AtomicBool;
    use std::sync::atomic::Ordering;

    use mixdog_spawn::priority;

    // On Unix, emit a ready line before sleeping and keep a trailing command so `/bin/sh` finishes
    // `execve` (and XNU's shadow-proc switch) before promotion and never tail-calls `execve` for `sleep`.
    const BG_PRIORITY_SLEEP: &str = if cfg!(windows) { LONG_SLEEP } else { "echo ready; sleep 30; :" };

    let mut rig = rig();
    let local_pm = Arc::new(mixdog_spawn::LocalProcessManager::new(rig.tokens.spawn_io, mixdog_spawn::ProcessConfig::default()));
    let normal_pm = Arc::new(NormalPriorityProcesses::new(local_pm, cfg!(unix)));
    rig.manager = normal_pm.clone();
    let owner = ThreadId::from("t");

    // 1. A job launched above below-normal is below normal after promotion; one launched at or below it is not raised.
    let started =
        body(rig.shell.run(&ctx(&rig, "bg-prio-default"), serde_json::json!({"command": BG_PRIORITY_SLEEP, "background": true}), false, &|_| None).await);
    assert!(started.starts_with("background task\n"), "{started}");
    let job = rig.runtime.get(&owner, "task-bg-prio-default").expect("promoted job exists");
    assert!(job.pid > 0, "real child has a pid");
    assert!(normal_pm.asked_to_demote(&job.handle), "promoted job must request demotion");
    let launched = normal_pm.launched(job.pid);
    if launched.low {
        assert_eq!(priority::inspect::priority_raw(job.pid), launched.raw, "a job launched at or below below-normal keeps its priority");
    } else {
        assert!(
            priority::inspect::is_below_normal(job.pid),
            "promoted job pid {} launched at {:?} should be below normal (raw={:?})",
            job.pid,
            launched.raw,
            priority::inspect::priority_raw(job.pid),
        );
    }

    // 2. Lowering a process already strictly below below-normal through the manager must never raise it.
    if !priority::inspect::is_lower_than_below_normal(job.pid) {
        assert!(priority::inspect::lower_to_idle(job.pid), "test process can lower its child below below-normal");
    }
    assert!(priority::inspect::is_lower_than_below_normal(job.pid));
    let lowered = priority::inspect::priority_raw(job.pid);
    rig.manager.lower_priority(&job.handle).expect("lowering live handle succeeds");
    assert_eq!(priority::inspect::priority_raw(job.pid), lowered, "demotion must never raise an already-lower process");

    // 3. After exit, lowering through the manager refuses with AlreadyExited instead of touching a reused PID.
    rig.task.call(&ctx(&rig, "cancel-bg-prio-default"), serde_json::json!({"action": "cancel", "task_id": "task-bg-prio-default"})).await.unwrap();
    job.settled().await;
    assert!(matches!(rig.manager.lower_priority(&job.handle), Err(ProcessError::AlreadyExited | ProcessError::UnknownHandle)));

    // 4. MIXDOG_BG_PRIORITY=0 leaves a job at the priority it launched at.
    let opt_out = |key: &str| (key == priority::BG_PRIORITY_ENV).then(|| "0".to_owned());
    let started =
        body(rig.shell.run(&ctx(&rig, "bg-prio-optout"), serde_json::json!({"command": BG_PRIORITY_SLEEP, "background": true}), false, &opt_out).await);
    assert!(started.starts_with("background task\n"), "{started}");
    let optout_job = rig.runtime.get(&owner, "task-bg-prio-optout").expect("opt-out job exists");
    // What the tool asked for, not the nice the OS reports: a hosted runner has changed a job's nice from outside the test.
    assert!(!normal_pm.asked_to_demote(&optout_job.handle), "MIXDOG_BG_PRIORITY=0 must leave the promoted job at its launch priority");
    rig.task.call(&ctx(&rig, "cancel-bg-prio-optout"), serde_json::json!({"action": "cancel", "task_id": "task-bg-prio-optout"})).await.unwrap();
    optout_job.settled().await;

    // 5. Opt-out is read live at promotion (not snapshotted when ShellTool::run begins):
    // flipping the env to MIXDOG_BG_PRIORITY=0 after spawn but before promotion prevents demotion.
    let live_opt_out = Arc::new(AtomicBool::new(false));
    let flip = live_opt_out.clone();
    *normal_pm.on_spawn.lock().unwrap() = Some(Box::new(move |_| {
        flip.store(true, Ordering::SeqCst);
    }));
    let live_env = |key: &str| (key == priority::BG_PRIORITY_ENV && live_opt_out.load(Ordering::SeqCst)).then(|| "0".to_owned());
    let started =
        body(rig.shell.run(&ctx(&rig, "bg-prio-live-optout"), serde_json::json!({"command": BG_PRIORITY_SLEEP, "background": true}), false, &live_env).await);
    *normal_pm.on_spawn.lock().unwrap() = None;
    assert!(started.starts_with("background task\n"), "{started}");
    let live_job = rig.runtime.get(&owner, "task-bg-prio-live-optout").expect("live opt-out job exists");
    assert!(!normal_pm.asked_to_demote(&live_job.handle), "MIXDOG_BG_PRIORITY=0 set before promotion must take effect live");
    rig.task.call(&ctx(&rig, "cancel-bg-prio-live-optout"), serde_json::json!({"action": "cancel", "task_id": "task-bg-prio-live-optout"})).await.unwrap();
    live_job.settled().await;
}

/// Regression for #428: a shell spawn stalled before the child runs (`Stage::Joined` before
/// `ResumeThread` on Windows; pre-`cmd.spawn()` `launch_window` on Unix — Unix `cmd.spawn()`
/// itself cannot be abandoned mid-call) must honour `timeout_ms`, name the chosen shell and the
/// Settings option in the error, release its foreground admission slot, and leave no process
/// behind when the stall unblocks.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stalled_spawn_honours_timeout_before_child_runs() {
    struct ReleaseWindow(fn());
    impl Drop for ReleaseWindow {
        fn drop(&mut self) {
            (self.0)();
        }
    }

    let (_executors, tokens) = mixdog_rt::exec::boot(mixdog_rt::exec::RtConfig::for_cores(4)).expect("the executors");
    let mut rig = rig_on(tokens, Arc::new(OsPromptElevation), None);
    let local_pm = Arc::new(mixdog_spawn::LocalProcessManager::new(rig.tokens.spawn_io, mixdog_spawn::ProcessConfig::default()));
    rig.manager = local_pm.clone();
    let pool = Arc::new(LocalShellAdmission::new(2, 16));
    rig.runtime.set_admission(pool.clone());

    let marker = rig.dir.path().join("late-child-ran.txt");
    let command = if cfg!(windows) { format!("echo ran > \"{}\"", marker.display()) } else { format!("echo ran > '{}'", marker.display()) };

    #[cfg(windows)]
    let (arm, wait_entered, release): (fn(), fn(), fn()) =
        (mixdog_spawn::testing::arm_joined_window, mixdog_spawn::testing::wait_joined_window_entered, mixdog_spawn::testing::release_joined_window);
    #[cfg(not(windows))]
    let (arm, wait_entered, release): (fn(), fn(), fn()) =
        (mixdog_spawn::testing::arm_launch_window, mixdog_spawn::testing::wait_launch_window_entered, mixdog_spawn::testing::release_launch_window);

    arm();
    let guard = ReleaseWindow(release);
    let c = ctx(&rig, "hang-timeout");
    let shell = ShellTool::new(rig.runtime.clone());
    let call = tokio::spawn(async move { shell.call(&c, serde_json::json!({"command": command, "timeout_ms": 200})).await });

    tokio::task::spawn_blocking(wait_entered).await.unwrap();
    let err = tokio::time::timeout(std::time::Duration::from_secs(3), call)
        .await
        .expect("hanging spawn must honour timeout_ms instead of blocking indefinitely")
        .expect("shell task joined")
        .expect_err("timed-out spawn must return an error");
    assert!(matches!(err.code, ToolErrorCode::DeadlineExceeded { partial: false }), "unexpected error code: {:?}", err.code);
    assert!(err.message_for_model.contains("[spawn failed]"), "{}", err.message_for_model);
    assert!(err.message_for_model.contains("/bin/sh"), "{}", err.message_for_model);
    assert!(err.message_for_model.contains("200ms"), "{}", err.message_for_model);
    assert!(!err.message_for_model.contains("system shell in Settings"), "the setting does not choose /bin/sh: {}", err.message_for_model);
    assert_eq!(pool.active(), 0, "foreground shell slot must be released on spawn timeout");

    // Simulate the stalled start finally unblocking after the caller already timed out.
    drop(guard);
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while local_pm.live() > 0 {
        assert!(tokio::time::Instant::now() < deadline, "late-returning child was left alive after spawn timeout");
        mixdog_rt::time::sleep(std::time::Duration::from_millis(15)).await;
    }
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(5), local_pm.shutdown()).await.expect("shutdown settled");
    if cfg!(windows) {
        assert_eq!(outcome, mixdog_spawn::ShutdownOutcome::Clean);
    }
    assert!(!marker.exists(), "an abandoned child must not run after its spawn timed out");
}

#[test]
fn shell_spawn_errors_name_program_and_settings_option() {
    let alias = r"C:\Users\me\AppData\Local\Microsoft\WindowsApps\pwsh.EXE";
    let timed_out =
        super::shell::start_failure(super::jobs::StartError::TimedOut { timeout_ms: 5_000, program: Some(alias.to_owned()), is_shell: true }, alias);
    assert!(timed_out.message_for_model.contains(alias), "{}", timed_out.message_for_model);
    assert!(timed_out.message_for_model.contains("5000ms"), "{}", timed_out.message_for_model);
    // The setting chooses the PowerShell program on Windows only.
    let hinted = |message: &str| message.contains("system shell in Settings") == cfg!(windows);
    assert!(hinted(&timed_out.message_for_model), "{}", timed_out.message_for_model);

    let refused = super::shell::start_failure(
        super::jobs::StartError::Spawn {
            error: ProcessError::PermissionDenied { program: alias.to_owned(), os_code: Some(5) },
            program: Some(alias.to_owned()),
            is_shell: true,
        },
        alias,
    );
    assert!(refused.message_for_model.contains(alias), "{}", refused.message_for_model);
    assert!(hinted(&refused.message_for_model), "{}", refused.message_for_model);

    let io_failed = super::shell::start_failure(
        super::jobs::StartError::Spawn { error: ProcessError::Io { os_code: Some(1920) }, program: Some(alias.to_owned()), is_shell: true },
        alias,
    );
    assert!(io_failed.message_for_model.contains(alias), "{}", io_failed.message_for_model);
    assert!(hinted(&io_failed.message_for_model), "{}", io_failed.message_for_model);
}

/// Regression for #428: a user stop (`ctx.cancel`) must end a shell spawn that does not return
/// and kill the child if it already started on the spawn worker.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hanging_spawn_honours_user_cancel_and_leaves_no_process_behind() {
    struct ReleaseWindow(fn());
    impl Drop for ReleaseWindow {
        fn drop(&mut self) {
            (self.0)();
        }
    }

    let (_executors, tokens) = mixdog_rt::exec::boot(mixdog_rt::exec::RtConfig::for_cores(4)).expect("the executors");
    let mut rig = rig_on(tokens, Arc::new(OsPromptElevation), None);
    let local_pm = Arc::new(mixdog_spawn::LocalProcessManager::new(rig.tokens.spawn_io, mixdog_spawn::ProcessConfig::default()));
    rig.manager = local_pm.clone();
    let pool = Arc::new(LocalShellAdmission::new(2, 16));
    rig.runtime.set_admission(pool.clone());

    mixdog_spawn::testing::arm_answer_window();
    let guard = ReleaseWindow(mixdog_spawn::testing::release_answer_window);
    let c = ctx(&rig, "hang-cancel");
    let cancel = c.cancel.clone();
    let shell = ShellTool::new(rig.runtime.clone());
    // Not a leading sleep, which the call guard refuses before any spawn.
    let mut call = tokio::spawn(async move { shell.call(&c, serde_json::json!({"command": format!("echo begin; {LONG_SLEEP}")})).await });

    let (entered, mut parked) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        mixdog_spawn::testing::wait_answer_window_entered();
        let _ = entered.send(());
    });
    tokio::select! {
        _ = &mut parked => {}
        ended = &mut call => panic!("the call ended before its spawn was answered: {:?}", ended.map(|result| result.map(|_| ()).map_err(|error| error.message_for_model))),
    }
    cancel.cancel();

    let err = tokio::time::timeout(std::time::Duration::from_secs(3), call)
        .await
        .expect("hanging spawn must honour user cancellation instead of blocking indefinitely")
        .expect("shell task joined")
        .expect_err("cancelled spawn must return an error");
    assert_eq!(err.code, ToolErrorCode::Cancelled);
    assert_eq!(pool.active(), 0, "foreground shell slot must be released on spawn cancel");

    // Release the spawn worker; the already-started child must be killed and reaped.
    drop(guard);
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while local_pm.live() > 0 {
        assert!(tokio::time::Instant::now() < deadline, "started child was left alive after spawn cancellation");
        mixdog_rt::time::sleep(std::time::Duration::from_millis(15)).await;
    }
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(5), local_pm.shutdown()).await.expect("shutdown settled");
    if cfg!(windows) {
        assert_eq!(outcome, mixdog_spawn::ShutdownOutcome::Clean);
    }
}

/// Finding 1: PowerShell bootstrap and filter-tee rewrite preserve formatted output and native exit codes.
#[cfg(windows)]
#[test]
fn powershell_bootstrap_preserves_formatted_output_and_native_exit_code() {
    use std::io::Write;
    use std::process::Stdio;
    let run = |setup: &str, body: &str| {
        let mut child = std::process::Command::new("powershell.exe")
            .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", super::invocation::POWERSHELL_BOOTSTRAP])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(super::invocation::frame_powershell_with_setup(setup, body).as_bytes()).unwrap();
        child.wait_with_output().unwrap()
    };

    let out = run("", r"Get-Item C:\Windows | Select-Object Name; cmd /c exit 4");
    assert_eq!(out.status.code(), Some(4), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stdout).contains("Windows"), "stdout: {}", String::from_utf8_lossy(&out.stdout));

    let guided = run("", r#"Get-Item C:\Windows | Select-Object Name; cmd /c exit 4; if ($LASTEXITCODE) { return }; "after""#);
    assert_eq!(guided.status.code(), Some(4), "stderr: {}", String::from_utf8_lossy(&guided.stderr));
    let guided_out = String::from_utf8_lossy(&guided.stdout);
    assert!(guided_out.contains("Windows") && !guided_out.contains("after"), "stdout: {guided_out}");

    let dir = tempfile::tempdir().unwrap();
    let tmp = dir.path().to_string_lossy().into_owned();
    let ok_plan =
        super::invocation::build_powershell_filter_tee_plan(r"Get-ChildItem C:\Windows -Directory | Select-Object -First 2 Name", "11223344", &tmp, '\\')
            .expect("recognised filter pipeline");
    let tee_ok = run("", &ok_plan.command);
    assert_eq!(tee_ok.status.code(), Some(0), "stderr: {}", String::from_utf8_lossy(&tee_ok.stderr));
    assert!(String::from_utf8_lossy(&tee_ok.stdout).contains("Name"), "stdout: {}", String::from_utf8_lossy(&tee_ok.stdout));

    let fail_plan = super::invocation::build_powershell_filter_tee_plan(r#"cmd /c "echo boom & exit 4" | Select-String nope"#, "55667788", &tmp, '\\')
        .expect("recognised failing pipeline");
    let tee_fail = run("", &fail_plan.command);
    assert_eq!(tee_fail.status.code(), Some(4), "stderr: {}", String::from_utf8_lossy(&tee_fail.stderr));
    let raw_tee = std::fs::read(&fail_plan.tee_path).unwrap();
    let utf16 = raw_tee.starts_with(&[0xff, 0xfe]);
    let decoded = super::invocation::decode_tee_capture(if utf16 { &raw_tee[2..] } else { &raw_tee }, utf16).unwrap_or_default();
    assert!(decoded.contains("boom"), "tee: {decoded}");
}

/// Finding 9: setup code runs in its own scriptblock so errors in a one-line user command report line 1.
#[cfg(windows)]
#[test]
fn powershell_error_in_one_line_command_reports_line_one() {
    use std::io::Write;
    use std::process::Stdio;
    let setup = super::invocation::render_powershell_skill_function(&skill_runtime());
    let mut child = std::process::Command::new("powershell.exe")
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", super::invocation::POWERSHELL_BOOTSTRAP])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(super::invocation::frame_powershell_with_setup(&setup, "1 / 0").as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("At line:1"), "expected line 1 in stderr: {stderr}");
}

/// Another background task ending during a foreground shell hold or a `task wait` ends neither: only the waited
/// command or task, or new user input, does.
#[tokio::test]
async fn another_tasks_end_does_not_cut_a_shell_hold_or_a_task_wait() {
    let rig = rig();
    let hub = rig.runtime.config.wake.clone();
    let t = ThreadId::from("t");
    let exit = |id: &str| {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle(id.into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    };

    rig.shell.call(&ctx(&rig, "peer1"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    let fg1 = ctx(&rig, "fg1");
    let shell_call = rig.shell.call(&fg1, serde_json::json!({"command": "npm run dev", "wait_ms": 5000}));
    let drive_shell = async {
        while hub.active_waits(&t) == 0 {
            tokio::task::yield_now().await;
        }
        exit("task-peer1");
        tokio::task::yield_now().await;
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-fg1".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: b"done\n".to_vec() });
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    };
    let (shell_res, ()) = tokio::join!(shell_call, drive_shell);
    assert_eq!(body(shell_res), "[exit code: 0]\n\ndone\n");

    rig.shell.call(&ctx(&rig, "peer2"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    rig.shell.call(&ctx(&rig, "bg1"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    let w1 = ctx(&rig, "w1");
    let wait_call = rig.task.call(&w1, serde_json::json!({"action": "wait", "task_id": "task-bg1", "timeout_ms": 60_000}));
    let drive_wait = async {
        while hub.active_waits(&t) == 0 {
            tokio::task::yield_now().await;
        }
        exit("task-peer2");
        tokio::task::yield_now().await;
        exit("task-bg1");
    };
    let (wait_res, ()) = tokio::join!(wait_call, drive_wait);
    let waited = body(wait_res);
    assert!(waited.contains("task_id: task-bg1") && waited.contains("status: completed"), "{waited}");
}

/// Finding 4: `background: true` skips wake checks and always reports "started in the background".
#[tokio::test]
async fn background_start_reports_started_in_the_background_even_with_pending_wakes() {
    let rig = rig();
    let hub = rig.runtime.config.wake.clone();
    let t = ThreadId::from("t");
    hub.user_input(&t);
    let out = body(rig.shell.call(&ctx(&rig, "bg1"), serde_json::json!({"command": "sleep 100", "background": true})).await);
    assert!(out.contains("started in the background; still running."), "{out}");
    assert!(!out.contains("on new user input"), "{out}");
}

/// Finding 7: a waited task whose own completion ends the wait leaves nothing that refuses the next wait.
#[tokio::test]
async fn waited_task_whose_completion_ends_the_wait_does_not_refuse_next_wait() {
    let rig = rig();
    let hub = rig.runtime.config.wake.clone();
    let t = ThreadId::from("t");
    rig.shell.call(&ctx(&rig, "b1"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    rig.shell.call(&ctx(&rig, "b2"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    let w1 = ctx(&rig, "w1");
    let wait_call = rig.task.call(&w1, serde_json::json!({"action": "wait", "task_id": "task-b1", "timeout_ms": 60_000}));
    let settle = async {
        while hub.active_waits(&t) == 0 {
            tokio::task::yield_now().await;
        }
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-b1".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    };
    let (res, ()) = tokio::join!(wait_call, settle);
    assert!(body(res).contains("status: completed"));
    let mut c2 = ctx(&rig, "w2");
    c2.options.answer_by = Some(std::time::Instant::now() + std::time::Duration::from_millis(20));
    let next = body(rig.task.call(&c2, serde_json::json!({"action": "wait", "task_id": "task-b2", "timeout_ms": 60_000})).await);
    assert!(!next.starts_with("Not waiting:"), "{next}");
}

/// Findings 5, 10, 11: shell and task schemas remain valid and expose their action, output, and timeout contracts.
#[test]
fn shell_and_task_specs_match_exit_hold_and_budget_contracts() {
    for raw in [include_str!("specs/task.json"), include_str!("specs/task.agent.json")] {
        let spec: JsonValue = serde_json::from_str(raw).unwrap();
        let desc = spec["description"].as_str().unwrap();
        assert!(desc.contains("new user input (if mid-turn steering is supported) or a deliverable task notification arrives"), "{desc}");
        let props = &spec["inputSchema"]["properties"];
        assert_eq!(props["action"]["enum"], serde_json::json!(["list", "read", "wait", "cancel"]));
        assert_eq!(props["output"]["enum"], serde_json::json!(["new", "tail"]));
        assert!(props.get("timeout_ms").is_some());
    }
    for raw in [include_str!("specs/shell.powershell.json"), include_str!("specs/shell.posix.json")] {
        let spec: JsonValue = serde_json::from_str(raw).unwrap();
        let desc = spec["description"].as_str().unwrap();
        assert!(desc.contains("on new user input (if mid-turn steering is supported) or a deliverable task notification, backgrounds"), "{desc}");
        let props = &spec["inputSchema"]["properties"];
        for key in ["command", "cwd", "background", "wait_ms", "timeout_ms"] {
            assert!(props.get(key).is_some(), "missing {key}");
        }
    }
    for raw in [include_str!("specs/shell.powershell.foreground.json"), include_str!("specs/shell.posix.foreground.json")] {
        let spec: JsonValue = serde_json::from_str(raw).unwrap();
        let props = &spec["inputSchema"]["properties"];
        assert!(props.get("command").is_some());
        assert!(props.get("timeout_ms").is_some());
        assert!(props.get("background").is_none());
        assert!(props.get("wait_ms").is_none());
    }
}

/// A queued notification ends a foreground shell hold with the notification reason while keeping the process running;
/// an explicit `background: true` start still reports "started in the background".
#[tokio::test]
async fn shell_hold_ends_on_notification_with_reason_and_keeps_process_running() {
    let rig = rig();
    let hub = rig.runtime.config.wake.clone();
    let t = ThreadId::from("t");

    // Mid-hold notification wakes the foreground hold and backgrounds the process without killing it.
    let fg1 = ctx(&rig, "fg1");
    let call_done = std::sync::atomic::AtomicBool::new(false);
    let shell_call = async {
        let res = rig.shell.call(&fg1, serde_json::json!({"command": "npm run dev", "wait_ms": 60_000})).await;
        call_done.store(true, std::sync::atomic::Ordering::SeqCst);
        res
    };
    let notify = async {
        while hub.active_waits(&t) == 0 {
            assert!(!call_done.load(std::sync::atomic::Ordering::SeqCst), "shell call returned before entering foreground hold");
            tokio::task::yield_now().await;
        }
        assert_eq!(hub.notification(&t, Some("task-agent-9")), 1);
    };
    let (res, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async { tokio::join!(shell_call, notify) })
        .await
        .expect("notification must end foreground shell hold immediately");
    let out = body(res);
    assert!(out.contains("because a notification arrived (delivered to you now); still running."), "{out}");
    assert!(!out.contains("on new user input"), "{out}");
    assert!(rig.processes.killed.lock().unwrap().is_empty(), "notification must background, never kill");
    assert_eq!(rig.runtime.get(&t, "task-fg1").unwrap().status(), JobStatus::Running);

    // Pre-queued notification from the session source releases the next foreground hold once at entry, then never repeats.
    struct OneShotWake(Mutex<Option<Option<String>>>);
    impl super::wake::QueuedWake for OneShotWake {
        fn take_queued(&self, _: &ThreadId, waited_task_id: Option<&str>) -> Option<super::WakeReason> {
            let mut slot = self.0.lock().unwrap();
            let id = slot.as_ref()?;
            if waited_task_id.is_some() && id.as_deref() == waited_task_id {
                return None;
            }
            Some(super::WakeReason::Notification(slot.take().flatten()))
        }
    }
    let queued_wake = Arc::new(OneShotWake(Mutex::new(Some(Some("task-agent-10".into())))));
    hub.register_queued(queued_wake.clone());
    let out2 = body(
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            rig.shell.call(&ctx(&rig, "fg2"), serde_json::json!({"command": "npm run dev", "wait_ms": 60_000})),
        )
        .await
        .expect("pre-queued notification must release foreground hold at entry"),
    );
    assert!(out2.contains("because a notification arrived (delivered to you now); still running."), "{out2}");
    let mut fg3 = ctx(&rig, "fg3");
    fg3.options.answer_by = Some(std::time::Instant::now() + std::time::Duration::from_millis(20));
    let out3 = body(rig.shell.call(&fg3, serde_json::json!({"command": "npm run dev", "wait_ms": 60_000})).await);
    assert!(!out3.contains("because a notification arrived"), "consumed notification must not repeat: {out3}");

    // Explicit background: true ignores pending notification wakes.
    *queued_wake.0.lock().unwrap() = Some(Some("task-agent-11".into()));
    let bg = body(rig.shell.call(&ctx(&rig, "bg1"), serde_json::json!({"command": "sleep 100", "background": true})).await);
    assert!(bg.contains("started in the background; still running."), "{bg}");
    assert!(!bg.contains("because a notification arrived"), "{bg}");
}

/// Shell `task wait` ends on another task's notification with its exact reason text, ignores a notification for itself
/// so it returns its own completion, and never repeats once consumed.
#[tokio::test]
async fn shell_task_wait_ends_on_notification_and_returns_own_completion() {
    let rig = rig();
    let hub = rig.runtime.config.wake.clone();
    let t = ThreadId::from("t");
    rig.shell.call(&ctx(&rig, "c1"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();

    let w1 = ctx(&rig, "w1");
    let wait_done = std::sync::atomic::AtomicBool::new(false);
    let wait_call = async {
        let res = rig.task.call(&w1, serde_json::json!({"action": "wait", "task_id": "task-c1", "timeout_ms": 3_600_000})).await;
        wait_done.store(true, std::sync::atomic::Ordering::SeqCst);
        res
    };
    let notify = async {
        while hub.active_waits(&t) == 0 {
            assert!(!wait_done.load(std::sync::atomic::Ordering::SeqCst), "task wait returned before registering waiter");
            tokio::task::yield_now().await;
        }
        assert_eq!(hub.notification(&t, Some("task-peer")), 1);
    };
    let (res, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async { tokio::join!(wait_call, notify) })
        .await
        .expect("notification must end shell task wait immediately");
    let text = body(res);
    assert!(
        text.ends_with("\n\nWait ended because a notification arrived (task_id: task-peer); it is delivered to you now. This task (task-c1) is still running in the background."),
        "{text}"
    );
    assert_eq!(rig.runtime.get(&t, "task-c1").unwrap().status(), JobStatus::Running);

    // A pre-queued notification without a task_id omits the parenthesized id.
    struct OneShotNoId(Mutex<bool>);
    impl super::wake::QueuedWake for OneShotNoId {
        fn take_queued(&self, _: &ThreadId, _: Option<&str>) -> Option<super::WakeReason> {
            let mut ready = self.0.lock().unwrap();
            if !*ready {
                return None;
            }
            *ready = false;
            Some(super::WakeReason::Notification(None))
        }
    }
    hub.register_queued(Arc::new(OneShotNoId(Mutex::new(true))));
    let text_no_id = body(
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            rig.task.call(&ctx(&rig, "w2"), serde_json::json!({"action": "wait", "task_id": "task-c1", "timeout_ms": 3_600_000})),
        )
        .await
        .expect("pre-queued notification must release shell task wait at entry"),
    );
    assert!(
        text_no_id
            .ends_with("\n\nWait ended because a notification arrived; it is delivered to you now. This task (task-c1) is still running in the background."),
        "{text_no_id}"
    );

    // A notification for the waited task itself does not return a "still running" note; its own completion wins.
    let w3 = ctx(&rig, "w3");
    let self_done = std::sync::atomic::AtomicBool::new(false);
    let wait_self = async {
        let res = rig.task.call(&w3, serde_json::json!({"action": "wait", "task_id": "task-c1", "timeout_ms": 3_600_000})).await;
        self_done.store(true, std::sync::atomic::Ordering::SeqCst);
        res
    };
    let finish_self = async {
        while hub.active_waits(&t) == 0 {
            assert!(!self_done.load(std::sync::atomic::Ordering::SeqCst), "self wait returned before registering waiter");
            tokio::task::yield_now().await;
        }
        assert_eq!(hub.notification(&t, Some("task-c1")), 0);
        tokio::task::yield_now().await;
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-c1".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    };
    let (self_res, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async { tokio::join!(wait_self, finish_self) })
        .await
        .expect("waited shell task completion must end wait");
    let self_text = body(self_res);
    assert!(self_text.contains("status: completed"), "{self_text}");
    assert!(!self_text.contains("still running"), "{self_text}");
}

/// While `finish_job` has marked a background job finished and is still delivering its
/// notification (before `settled` flips to true), `task wait` taking the non-Running fast path still observes
/// the final output atomically and never loses it to `(no new output)`.
#[tokio::test]
async fn shell_task_wait_during_finish_job_notification_keeps_final_output() {
    struct GatedNotifier {
        entered: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
    }
    #[async_trait]
    impl TaskNotifier for GatedNotifier {
        async fn finished(&self, _: &ThreadId, _: &str, _: &str, _: &str, _: String) -> bool {
            self.entered.notify_waiters();
            self.release.notified().await;
            true
        }
    }

    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let r = rig_full(Arc::new(OsPromptElevation), Some(Arc::new(GatedNotifier { entered: entered.clone(), release: release.clone() })));

    let t = ThreadId::from("t");
    r.shell.call(&ctx(&r, "fin1"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    let job = r.runtime.get(&t, "task-fin1").unwrap();

    {
        let mut senders = r.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-fin1".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: b"FINAL_LINE_42\n".to_vec() });
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }

    tokio::time::timeout(std::time::Duration::from_secs(5), entered.notified()).await.expect("finish_job must reach notifier");
    assert_eq!(job.status(), JobStatus::Completed);
    assert!(!job.is_settled(), "job is in the post-finished, pre-settled window");

    let waited = body(
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            r.task.call(&ctx(&r, "w1"), serde_json::json!({"action": "wait", "task_id": "task-fin1", "timeout_ms": 60_000})),
        )
        .await
        .expect("wait on finished job must return immediately"),
    );
    assert!(waited.contains("status: completed"), "{waited}");
    assert!(waited.contains("FINAL_LINE_42"), "final output must never be lost in the finish_job window: {waited}");
    assert!(!waited.contains("(no new output)"), "{waited}");

    release.notify_waiters();
    tokio::time::timeout(std::time::Duration::from_secs(5), job.settled()).await.expect("job must finish settling after notifier releases");
}

/// Agent `task wait` ends on another task's notification with its exact reason text, and returns its own completion
/// when the notification is for the waited agent task itself.
#[tokio::test]
async fn agent_task_wait_ends_on_notification_and_returns_own_completion() {
    let rig = rig();
    let hub = rig.runtime.config.wake.clone();
    let t = ThreadId::from("t");
    let agents = FakeAgentTasks::running();
    let task = TaskTool::new(rig.runtime.clone()).with_agent_tasks(agents.clone());

    let w1 = ctx(&rig, "a1");
    let wait_done = std::sync::atomic::AtomicBool::new(false);
    let wait_call = async {
        let res = task.call(&w1, serde_json::json!({"action": "wait", "task_id": "task_agent_1", "timeout_ms": 3_600_000})).await;
        wait_done.store(true, std::sync::atomic::Ordering::SeqCst);
        res
    };
    let notify = async {
        while hub.active_waits(&t) == 0 {
            assert!(!wait_done.load(std::sync::atomic::Ordering::SeqCst), "agent task wait returned before registering waiter");
            tokio::task::yield_now().await;
        }
        assert_eq!(hub.notification(&t, Some("task-shell-2")), 1);
    };
    let (res, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async { tokio::join!(wait_call, notify) })
        .await
        .expect("notification must end agent task wait immediately");
    let text = body(res);
    assert!(
        text.ends_with("\n\nWait ended because a notification arrived (task_id: task-shell-2); it is delivered to you now. This task (task_agent_1) is still running in the background."),
        "{text}"
    );
    assert_eq!(agents.status(), "running");

    // Notification for the waited agent task itself does not wake as "still running"; it returns the completion.
    let w2 = ctx(&rig, "a2");
    let self_done = std::sync::atomic::AtomicBool::new(false);
    let wait_self = async {
        let res = task.call(&w2, serde_json::json!({"action": "wait", "task_id": "task_agent_1", "timeout_ms": 3_600_000})).await;
        self_done.store(true, std::sync::atomic::Ordering::SeqCst);
        res
    };
    let finish_self = async {
        while hub.active_waits(&t) == 0 {
            assert!(!self_done.load(std::sync::atomic::Ordering::SeqCst), "agent self wait returned before registering waiter");
            tokio::task::yield_now().await;
        }
        assert_eq!(hub.notification(&t, Some("task_agent_1")), 0);
        tokio::task::yield_now().await;
        agents.end("completed");
    };
    let (self_res, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async { tokio::join!(wait_self, finish_self) })
        .await
        .expect("waited agent task completion must end wait");
    let self_text = body(self_res);
    assert!(self_text.contains("status: completed"), "{self_text}");
    assert!(!self_text.contains("still running"), "{self_text}");
}

#[tokio::test]
async fn finished_shell_job_reports_delivered_on_notice_and_ack() {
    struct GatedNotifier {
        entered: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
        accept: bool,
    }
    #[async_trait]
    impl TaskNotifier for GatedNotifier {
        async fn finished(&self, _: &ThreadId, _: &str, _: &str, _: &str, _: String) -> bool {
            self.entered.notify_waiters();
            self.release.notified().await;
            self.accept
        }
    }

    // 1. Notice accepted: finished before notifier confirms arrival is undelivered, delivered once accepted.
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let r = rig_full(Arc::new(OsPromptElevation), Some(Arc::new(GatedNotifier { entered: entered.clone(), release: release.clone(), accept: true })));
    let control = ShellControl::new(r.runtime.clone(), r.processes.clone());
    let mut updates = control.delivered_updates();

    r.shell.call(&ctx(&r, "del1"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    let job = r.runtime.get(&ThreadId::from("t"), "task-del1").unwrap();
    {
        let mut senders = r.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-del1".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }
    tokio::time::timeout(std::time::Duration::from_secs(5), entered.notified()).await.expect("finish_job reaches notifier");
    assert_eq!(job.status(), JobStatus::Completed);
    assert!(!control.is_delivered("task-del1"), "finished job before notice completes is undelivered");

    release.notify_waiters();
    tokio::time::timeout(std::time::Duration::from_secs(5), updates.changed()).await.expect("notice delivery signals strip update").unwrap();
    assert!(control.is_delivered("task-del1"), "finished job after notice is delivered");
    tokio::time::timeout(std::time::Duration::from_secs(5), job.settled()).await.expect("job settles");

    // 2. Notice refused (returns false): stays undelivered until acknowledged by `task read`.
    let entered_ref = Arc::new(tokio::sync::Notify::new());
    let release_ref = Arc::new(tokio::sync::Notify::new());
    let r2 = rig_full(Arc::new(OsPromptElevation), Some(Arc::new(GatedNotifier { entered: entered_ref.clone(), release: release_ref.clone(), accept: false })));
    let control2 = ShellControl::new(r2.runtime.clone(), r2.processes.clone());
    let mut updates2 = control2.delivered_updates();
    r2.shell.call(&ctx(&r2, "del2"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    let job2 = r2.runtime.get(&ThreadId::from("t"), "task-del2").unwrap();
    {
        let mut senders = r2.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-del2".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }
    tokio::time::timeout(std::time::Duration::from_secs(5), entered_ref.notified()).await.expect("finish_job reaches refusing notifier");
    release_ref.notify_waiters();
    tokio::time::timeout(std::time::Duration::from_secs(5), job2.settled()).await.expect("job2 settles");
    assert!(!control2.is_delivered("task-del2"), "refused notice leaves finished job undelivered");

    r2.task.call(&ctx(&r2, "rd2"), serde_json::json!({"action": "read", "task_id": "task-del2"})).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), updates2.changed()).await.expect("ack signals strip update").unwrap();
    assert!(control2.is_delivered("task-del2"), "finished job after ack is delivered");
}

#[tokio::test]
async fn finished_shell_job_without_hook_or_notifier_is_undeliverable() {
    let r = rig_full(Arc::new(OsPromptElevation), None);
    let control = ShellControl::new(r.runtime.clone(), r.processes.clone());
    let mut updates = control.delivered_updates();

    r.shell.call(&ctx(&r, "no_not"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    let job = r.runtime.get(&ThreadId::from("t"), "task-no_not").unwrap();
    assert!(!control.is_delivered("task-no_not"));
    assert!(!control.is_undeliverable("task-no_not"), "running job is not undeliverable");

    {
        let mut senders = r.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-no_not".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }
    tokio::time::timeout(std::time::Duration::from_secs(5), updates.changed()).await.expect("undeliverable signals strip update").unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), job.settled()).await.expect("job settles");
    assert!(!control.is_delivered("task-no_not"), "job with no hook or notifier is not delivered");
    assert!(control.is_undeliverable("task-no_not"), "job with no hook or notifier is undeliverable");

    r.task.call(&ctx(&r, "rd_no_not"), serde_json::json!({"action": "read", "task_id": "task-no_not"})).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), updates.changed()).await.expect("ack signals strip update").unwrap();
    assert!(control.is_delivered("task-no_not"));
    assert!(!control.is_undeliverable("task-no_not"));
}

#[tokio::test]
async fn shell_control_read_output_streams_chunks_and_reports_failed_exit() {
    let r = rig();
    let control = Arc::new(ShellControl::new(r.runtime.clone(), r.processes.clone()));
    let cancel = CancellationToken::new();
    let owner = ThreadId::from("t");

    r.shell.call(&ctx(&r, "out1"), serde_json::json!({"command": "npm test", "background": true})).await.unwrap();
    let job = r.runtime.get(&owner, "task-out1").unwrap();

    // Immediate read of empty running job returns offset 0.
    let first = control.read_output(&owner, "task-out1", 0, 0, &cancel).await;
    assert!(first.found && first.running && first.text.is_empty() && first.next_offset == 0);

    // Long-poll wakes as soon as stdout/stderr arrive.
    let reader = {
        let control = control.clone();
        let owner = owner.clone();
        let cancel = cancel.clone();
        tokio::spawn(async move { control.read_output(&owner, "task-out1", 0, 2_000, &cancel).await })
    };
    tokio::task::yield_now().await;
    {
        let mut senders = r.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-out1".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: b"\x1b[32mPASS\x1b[0m a.test\n".to_vec() });
        send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stderr, bytes: b"FAIL b.test\n".to_vec() });
    }
    let chunk = tokio::time::timeout(std::time::Duration::from_secs(5), reader).await.expect("long-poll wakes on output").unwrap();
    assert!(chunk.found && chunk.running);
    assert_eq!(chunk.offset, 0);
    assert_eq!(chunk.text, "PASS a.test\nFAIL b.test\n");
    assert_eq!(chunk.next_offset, chunk.text.len() as u64);

    // Long-poll at the current offset wakes on exit with completed status and non-zero exit code.
    let end_reader = {
        let control = control.clone();
        let owner = owner.clone();
        let cancel = cancel.clone();
        let next = chunk.next_offset;
        tokio::spawn(async move { control.read_output(&owner, "task-out1", next, 2_000, &cancel).await })
    };
    tokio::task::yield_now().await;
    {
        let mut senders = r.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-out1".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(1), killed: None } });
    }
    let ended = tokio::time::timeout(std::time::Duration::from_secs(5), end_reader).await.expect("long-poll wakes on exit").unwrap();
    assert!(ended.found && !ended.running);
    assert_eq!(ended.status, "completed");
    assert_eq!(ended.exit_code, Some(1));
    assert!(ended.text.is_empty());
    tokio::time::timeout(std::time::Duration::from_secs(5), job.settled()).await.expect("job settles");

    // Re-reading from 0 after completion still returns the full visible log and exit metadata.
    let replay = control.read_output(&owner, "task-out1", 0, 0, &cancel).await;
    assert!(replay.found && !replay.running && replay.status == "completed" && replay.exit_code == Some(1));
    assert_eq!(replay.text, "PASS a.test\nFAIL b.test\n");

    // Another thread cannot read this job's output.
    let other = control.read_output(&ThreadId::from("other"), "task-out1", 0, 0, &cancel).await;
    assert!(!other.found);
}

#[tokio::test]
async fn running_foreground_shell_emits_live_output_tail_progress() {
    use mixdog_core_api::domain::tool::ProgressSink;
    use mixdog_core_api::domain::tool::ToolProgress;

    struct CaptureProgress {
        tails: std::sync::Mutex<Vec<String>>,
        notify: tokio::sync::Notify,
    }
    impl ProgressSink for CaptureProgress {
        fn progress(&self, progress: ToolProgress) {
            if let ToolProgress::Output(bytes) = progress {
                self.tails.lock().unwrap().push(String::from_utf8_lossy(&bytes).into_owned());
                self.notify.notify_waiters();
            }
        }
    }

    let r = rig();
    let capture = Arc::new(CaptureProgress { tails: std::sync::Mutex::new(Vec::new()), notify: tokio::sync::Notify::new() });
    let mut c = ctx(&r, "live1");
    c.progress = capture.clone();

    let shell = r.shell;
    let processes = r.processes;
    let handle = tokio::spawn(async move { shell.call(&c, serde_json::json!({"command": "npm test"})).await });

    // Wait for the fake process to be spawned.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if processes.senders.lock().unwrap().contains_key(&ProcessHandle("task-live1".into())) {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "process never spawned");
        tokio::task::yield_now().await;
    }

    {
        let mut senders = processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-live1".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: b"l1\nl2\nl3\nl4\nl5\nl6\nl7\n".to_vec() });
    }

    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let notified = capture.notify.notified();
            if capture.tails.lock().unwrap().iter().any(|t| t == "l3\nl4\nl5\nl6\nl7") {
                return;
            }
            notified.await;
        }
    })
    .await
    .expect("live tail progress must emit the last 5 lines");

    {
        let mut senders = processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-live1".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }
    handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn shell_control_read_output_paces_chatty_job_and_wakes_immediately_on_exit() {
    let r = rig();
    let control = Arc::new(ShellControl::new(r.runtime.clone(), r.processes.clone()));
    let cancel = CancellationToken::new();
    let owner = ThreadId::from("t");

    r.shell.call(&ctx(&r, "pace1"), serde_json::json!({"command": "npm run dev", "background": true})).await.unwrap();
    let job = r.runtime.get(&owner, "task-pace1").unwrap();

    // First chunk delivered immediately on open (`wait_ms = 0`).
    {
        let mut senders = r.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-pace1".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: b"burst-0\n".to_vec() });
    }
    let mut updates = job.output_updates();
    while job.read_viewer_output(0).text.is_empty() {
        updates.changed().await.unwrap();
    }
    let first = control.read_output(&owner, "task-pace1", 0, 0, &cancel).await;
    assert_eq!(first.text, "burst-0\n");

    // Emit two rapid follow-up chunks right after the first delivery: a paced read must coalesce them
    // over the 80 ms pace window rather than returning back-to-back at round-trip rate.
    {
        let mut senders = r.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-pace1".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: b"burst-1\n".to_vec() });
        send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: b"burst-2\n".to_vec() });
    }
    let start = tokio::time::Instant::now();
    let second = control.read_output(&owner, "task-pace1", first.next_offset, 2_000, &cancel).await;
    let elapsed = start.elapsed();
    assert_eq!(second.text, "burst-1\nburst-2\n");
    assert!(
        elapsed >= std::time::Duration::from_millis(super::jobs::VIEWER_OUTPUT_PACE_MS / 2),
        "paced read returned too quickly ({elapsed:?}) for chatty job"
    );

    // Job exit during the pace window must wake immediately without waiting out the pace interval.
    let exit_reader = {
        let control = control.clone();
        let owner = owner.clone();
        let cancel = cancel.clone();
        let next = second.next_offset;
        tokio::spawn(async move { control.read_output(&owner, "task-pace1", next, 2_000, &cancel).await })
    };
    tokio::task::yield_now().await;
    {
        let mut senders = r.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-pace1".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: b"final\n".to_vec() });
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }
    let ended = tokio::time::timeout(std::time::Duration::from_secs(5), exit_reader).await.expect("exit wakes paced read").unwrap();
    assert!(!ended.running);
    assert_eq!(ended.text, "final\n");
    assert_eq!(ended.exit_code, Some(0));
}

#[tokio::test]
async fn detached_shell_with_survivors_preserves_viewer_output_and_running_state() {
    struct GatedNotifier {
        gated: std::sync::atomic::AtomicBool,
        entered: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
    }
    #[async_trait]
    impl TaskNotifier for GatedNotifier {
        async fn finished(&self, _: &ThreadId, _: &str, _: &str, _: &str, _: String) -> bool {
            if !self.gated.swap(true, std::sync::atomic::Ordering::SeqCst) {
                self.entered.notify_waiters();
                self.release.notified().await;
            }
            true
        }
    }

    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let base = rig_full(
        Arc::new(OsPromptElevation),
        Some(Arc::new(GatedNotifier { gated: std::sync::atomic::AtomicBool::new(false), entered: entered.clone(), release: release.clone() })),
    );
    let watch = FakeSurvivors::new(true);
    let mut config = base.runtime.config.clone_for_test();
    config.survivors = Some(watch.clone());
    let runtime = ExecRuntime::new(config);
    let shell = ShellTool::new(runtime.clone());
    let control = ShellControl::new(runtime.clone(), base.processes.clone());
    let owner = ThreadId::from("t");
    let cancel = CancellationToken::new();

    shell.call(&ctx(&base, "survout"), serde_json::json!({"command": "spawn-bg", "background": true})).await.unwrap();
    let initial_job = runtime.get(&owner, "task-survout").unwrap();

    {
        let mut senders = base.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-survout".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: b"line-1\n".to_vec() });
    }
    let mut updates = initial_job.output_updates();
    while initial_job.read_viewer_output(0).text.is_empty() {
        updates.changed().await.unwrap();
    }
    let first = control.read_output(&owner, "task-survout", 0, 0, &cancel).await;
    assert!(first.found && first.running);
    assert_eq!(first.text, "line-1\n");
    let after_first = first.next_offset;
    assert_eq!(after_first, 7);

    // Emit final command output and exit while surviving children stay alive.
    {
        let mut senders = base.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-survout".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: b"line-2\n".to_vec() });
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }

    tokio::time::timeout(std::time::Duration::from_secs(5), entered.notified()).await.expect("finish_job must reach notifier");

    // During report_finished (before track_survivors replaces the job), readers must keep seeing running:true.
    let during_notify = control.read_output(&owner, "task-survout", after_first, 0, &cancel).await;
    assert!(during_notify.found && during_notify.running, "must not report transient finished while continuing as survivors: {during_notify:?}");
    assert_eq!(during_notify.status, "running");
    assert_eq!(during_notify.exit_code, None);
    assert_eq!(during_notify.text, "line-2\n");
    assert_eq!((during_notify.offset, during_notify.next_offset, during_notify.truncated), (after_first, 14, false));

    let during_notify_caught_up = control.read_output(&owner, "task-survout", during_notify.next_offset, 0, &cancel).await;
    assert!(during_notify_caught_up.found && during_notify_caught_up.running);
    assert_eq!(
        (during_notify_caught_up.text.as_str(), during_notify_caught_up.offset, during_notify_caught_up.next_offset, during_notify_caught_up.truncated),
        ("", 14, 14, false)
    );

    release.notify_waiters();
    tokio::time::timeout(std::time::Duration::from_secs(5), initial_job.settled()).await.expect("initial job settles after notifier releases");

    let tracked = runtime.get(&owner, "task-survout").expect("tracked survivor job must replace exited job under same id");
    assert!(tracked.survivors);

    // After handoff to tracked survivors: caught-up poll keeps offset 14 (never resets to 0) and fresh poll sees full output.
    let after_handoff_poll = control.read_output(&owner, "task-survout", 14, 0, &cancel).await;
    assert!(after_handoff_poll.found && after_handoff_poll.running);
    assert_eq!(after_handoff_poll.status, "running");
    assert_eq!(
        (after_handoff_poll.text.as_str(), after_handoff_poll.offset, after_handoff_poll.next_offset, after_handoff_poll.truncated),
        ("", 14, 14, false)
    );

    let after_handoff_full = control.read_output(&owner, "task-survout", 0, 0, &cancel).await;
    assert!(after_handoff_full.found && after_handoff_full.running);
    assert_eq!(
        (after_handoff_full.text.as_str(), after_handoff_full.offset, after_handoff_full.next_offset, after_handoff_full.truncated),
        ("line-1\nline-2\n", 0, 14, false)
    );

    // Once survivors exit, output stays intact for retention and running transitions to false once.
    watch.gone.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(5), tracked.settled()).await.expect("tracked survivor job settles when children exit");

    let after_exit_poll = control.read_output(&owner, "task-survout", 14, 0, &cancel).await;
    assert!(after_exit_poll.found && !after_exit_poll.running);
    assert_eq!(after_exit_poll.status, "completed");
    assert_eq!((after_exit_poll.text.as_str(), after_exit_poll.offset, after_exit_poll.next_offset, after_exit_poll.truncated), ("", 14, 14, false));

    let after_exit_full = control.read_output(&owner, "task-survout", 0, 0, &cancel).await;
    assert!(after_exit_full.found && !after_exit_full.running);
    assert_eq!(after_exit_full.status, "completed");
    assert_eq!(
        (after_exit_full.text.as_str(), after_exit_full.offset, after_exit_full.next_offset, after_exit_full.truncated),
        ("line-1\nline-2\n", 0, 14, false)
    );
}

mod undo_provenance_tests {
    use std::collections::{HashMap, HashSet};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    use async_trait::async_trait;
    use mixdog_core_api::work_provenance::{
        AdmissionFenceGuard, AdmitError, LaunchProvenance, StopOutcome, SuppressedCompletion, SuppressionTarget, WorkKind, WorkLease, WorkProvenance, WorkState,
    };
    use tokio::sync::Notify;

    use super::*;

    struct TestFence;
    impl AdmissionFenceGuard for TestFence {
        fn extend_tasks(&self, _task_ids: &[String]) {}
    }

    #[derive(Default)]
    struct TestProvenanceState {
        records: HashMap<String, LaunchProvenance>,
        suppressed: HashSet<String>,
        fenced_turns: HashSet<(String, String)>,
    }

    struct TestProvenance {
        runtime_id: String,
        state: Mutex<TestProvenanceState>,
        admitted: Notify,
    }

    impl TestProvenance {
        fn new(runtime_id: &str) -> Arc<Self> {
            Arc::new(Self { runtime_id: runtime_id.to_owned(), state: Mutex::default(), admitted: Notify::new() })
        }
    }

    #[async_trait]
    impl WorkProvenance for TestProvenance {
        fn runtime_id(&self) -> &str {
            &self.runtime_id
        }

        fn check_admission(&self, origin_thread: &str, turn_id: Option<&str>, _parent_task_id: Option<&str>) -> Result<(), AdmitError> {
            let st = self.state.lock().unwrap();
            if let Some(turn) = turn_id
                && st.fenced_turns.contains(&(origin_thread.to_owned(), turn.to_owned()))
            {
                return Err(AdmitError::Fenced { reason: "fenced".into() });
            }
            Ok(())
        }

        async fn admit(&self, mut record: LaunchProvenance) -> Result<WorkLease, AdmitError> {
            let task_id = record.task_id.clone();
            {
                let mut st = self.state.lock().unwrap();
                if let Some(turn) = record.turn_id.as_deref()
                    && st.fenced_turns.contains(&(record.origin_thread.clone(), turn.to_owned()))
                {
                    return Err(AdmitError::Fenced { reason: "fenced".into() });
                }
                if record.runtime_id.is_empty() {
                    record.runtime_id = self.runtime_id.clone();
                }
                st.records.insert(record.task_id.clone(), record);
            }
            self.admitted.notify_waiters();
            Ok(WorkLease::unheld(task_id))
        }

        async fn admit_or_promote_shell(&self, mut record: LaunchProvenance) -> Result<WorkLease, AdmitError> {
            record.promoted = true;
            self.admit(record).await
        }

        async fn mark_shell_survivors(&self, task_id: &str) -> Result<(), AdmitError> {
            let mut st = self.state.lock().unwrap();
            if let Some(rec) = st.records.get_mut(task_id) {
                rec.has_survivors = true;
                rec.state = WorkState::Running;
            }
            Ok(())
        }

        async fn bind_worker_session(&self, _task_id: &str, _worker_session_id: &str, _owns_worker_session: bool) {}
        async fn bind_worker_turn(&self, _task_id: &str, _worker_session_id: &str, _worker_turn_id: &str) {}
        fn bind_live_turn(&self, _worker_session_id: &str, _worker_turn_id: &str, _parent_task_id: &str) {}
        fn unbind_live_turn(&self, _worker_session_id: &str, _worker_turn_id: &str, _parent_task_id: &str) {}
        fn parent_task_for_turn(&self, _thread_id: &str, _turn_id: &str) -> Option<String> {
            None
        }
        async fn link_queued_task(&self, _queued_task_id: &str, _board_task_id: &str) {}
        async fn set_queued_id(&self, _task_id: &str, _queued_id: &str) {}

        async fn mark_settled(&self, task_id: &str, state: WorkState, settled_at_ms: u64) {
            let mut st = self.state.lock().unwrap();
            if let Some(rec) = st.records.get_mut(task_id) {
                rec.state = state;
                rec.settled_at_ms = Some(settled_at_ms);
                if state.is_terminal() {
                    rec.has_survivors = false;
                }
            }
        }

        fn get(&self, task_id: &str) -> Option<LaunchProvenance> {
            self.state.lock().unwrap().records.get(task_id).cloned()
        }

        fn list_for_thread(&self, origin_thread: &str) -> Vec<LaunchProvenance> {
            self.state.lock().unwrap().records.values().filter(|r| r.origin_thread == origin_thread).cloned().collect()
        }

        fn query_affected(&self, origin_thread: &str, turns: &[String]) -> Vec<LaunchProvenance> {
            let set: HashSet<&str> = turns.iter().map(String::as_str).collect();
            self.state
                .lock()
                .unwrap()
                .records
                .values()
                .filter(|r| r.origin_thread == origin_thread && r.turn_id.as_deref().is_some_and(|t| set.contains(t)))
                .cloned()
                .collect()
        }

        fn acquire_fence(&self, origin_thread: &str, turns: &[String]) -> (Box<dyn AdmissionFenceGuard>, Vec<LaunchProvenance>) {
            let mut st = self.state.lock().unwrap();
            for turn in turns {
                st.fenced_turns.insert((origin_thread.to_owned(), turn.clone()));
            }
            drop(st);
            (Box::new(TestFence), self.query_affected(origin_thread, turns))
        }

        async fn suppress_completions(&self, stop_id: &str, targets: &[SuppressionTarget], now_ms: u64) -> Result<Vec<SuppressedCompletion>, AdmitError> {
            let mut st = self.state.lock().unwrap();
            let mut out = Vec::new();
            for target in targets {
                st.suppressed.insert(target.task_id.clone());
                out.push(SuppressedCompletion {
                    task_id: target.task_id.clone(),
                    owner_thread: target.owner_thread.clone(),
                    stop_id: stop_id.to_owned(),
                    completion_qid: format!("completion_{}", target.task_id),
                    suppressed_at_ms: now_ms,
                });
            }
            Ok(out)
        }

        fn is_task_suppressed(&self, task_id: &str) -> bool {
            self.state.lock().unwrap().suppressed.contains(task_id)
        }

        fn is_completion_suppressed(&self, _owner_thread: &str, task_id: Option<&str>, _qid: Option<&str>) -> bool {
            let st = self.state.lock().unwrap();
            task_id.is_some_and(|id| st.suppressed.contains(id))
        }

        fn suppressed_for_owner(&self, _owner_thread: &str) -> Vec<SuppressedCompletion> {
            Vec::new()
        }
    }

    struct ControlledSurvivors {
        alive: AtomicBool,
        kill_succeeds: AtomicBool,
        gone: Notify,
    }

    impl ControlledSurvivors {
        fn new(kill_succeeds: bool) -> Arc<Self> {
            Arc::new(Self { alive: AtomicBool::new(true), kill_succeeds: AtomicBool::new(kill_succeeds), gone: Notify::new() })
        }
    }

    #[async_trait]
    impl SurvivorWatch for ControlledSurvivors {
        fn survivors(&self, _handle: &ProcessHandle) -> Option<Survivors> {
            self.alive.load(Ordering::SeqCst).then_some(Survivors { reachable: true })
        }

        async fn wait_gone(&self, _handle: &ProcessHandle, abort: &CancellationToken) -> bool {
            loop {
                let notified = self.gone.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if !self.alive.load(Ordering::SeqCst) {
                    return true;
                }
                tokio::select! {
                    biased;
                    () = abort.cancelled() => return false,
                    () = notified => {}
                }
            }
        }

        async fn kill(&self, _handle: &ProcessHandle) -> bool {
            if self.kill_succeeds.load(Ordering::SeqCst) {
                self.alive.store(false, Ordering::SeqCst);
                self.gone.notify_waiters();
                true
            } else {
                false
            }
        }
    }

    struct RecordingNotifier {
        delivered: Mutex<Vec<String>>,
        notified: Notify,
    }

    impl RecordingNotifier {
        fn new() -> Arc<Self> {
            Arc::new(Self { delivered: Mutex::default(), notified: Notify::new() })
        }
    }

    #[async_trait]
    impl TaskNotifier for RecordingNotifier {
        async fn finished(&self, _owner: &ThreadId, _surface: &str, task_id: &str, _status: &str, _notification: String) -> bool {
            self.delivered.lock().unwrap().push(task_id.to_owned());
            self.notified.notify_waiters();
            true
        }
    }

    /// Foreground shell command promoted to background carries durable provenance (`promoted: true`)
    /// and stops with confirmed exit under `ShellControl::stop_task_scoped`.
    #[tokio::test]
    async fn undo_promoted_shell_job_carries_provenance_and_stops_cleanly() {
        let r = rig();
        let prov = TestProvenance::new("rt-1");
        r.runtime.set_provenance(prov.clone());
        let control = ShellControl::new(r.runtime.clone(), r.processes.clone());

        let mut call_ctx = ctx(&r, "prom1");
        call_ctx.thread_id = ThreadId::from("lead");
        call_ctx.turn_id = TurnId::from("turn-2");

        let shell = ShellTool::new(r.runtime.clone());
        let wake = r.runtime.config.wake.clone();
        let processes = r.processes.clone();
        let run = mixdog_rt::spawn("test-promoted-shell", mixdog_rt::TaskClass::Work, async move {
            shell.call(&call_ctx, serde_json::json!({ "command": "long-running-server" })).await
        });

        // Wait on process start event, then trigger foreground-to-background promotion via user input wake.
        mixdog_rt::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if processes.senders.lock().unwrap().contains_key(&ProcessHandle("task-prom1".into())) {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("foreground process started");
        wake.user_input(&ThreadId::from("lead"));

        let out = mixdog_rt::time::timeout(std::time::Duration::from_secs(5), run).await.expect("promoted call finished").unwrap().unwrap();
        assert!(out.parts.iter().any(|p| matches!(p, ToolPart::Text(t) if t.contains("task-prom1"))));

        let rec = prov.get("task-prom1").expect("promoted provenance persisted");
        assert_eq!(rec.kind, WorkKind::ShellJob);
        assert_eq!(rec.origin_thread, "lead");
        assert_eq!(rec.turn_id.as_deref(), Some("turn-2"));
        assert_eq!(rec.tool_call_id.as_deref(), Some("prom1"));
        assert!(rec.promoted, "promoted flag carried through promotion");

        let outcome = control.stop_task_scoped("task-prom1", &ThreadId::from("lead"), false).await;
        assert_eq!(outcome, StopOutcome::ConfirmedStopped);
        assert_eq!(prov.get("task-prom1").unwrap().state, WorkState::Cancelled);
    }

    /// Exited shell that leaves surviving descendants reports `Unconfirmed` while survivors resist
    /// termination, and `ConfirmedStopped` once process-tree termination is confirmed.
    #[tokio::test]
    async fn undo_shell_survivors_blocks_until_process_tree_confirmed_terminated() {
        let tokens = mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let (published, _strips) = tokio::sync::watch::channel(0u64);
        let survivors = ControlledSurvivors::new(false);
        let runtime = ExecRuntime::new(ExecConfig {
            tasks: Arc::new(mixdog_spawn::tasks::TaskRegistry::new(Arc::new(Strips(published)), golden_ms)),
            lanes: IoLanes {
                interactive: tokens.interactive_io,
                durability: tokens.durability_io,
                maintenance: tokens.maintenance_io,
                spawn: tokens.spawn_io,
                pty: tokens.pty_io,
            },
            spill_dir: dir.path().join("l"),
            data_dir: Some(dir.path().join("data")),
            skill_launcher_dir: None,
            notifier: None,
            survivors: Some(survivors.clone()),
            wake: WakeHub::new(),
            policy: Arc::new(crate::policy::exec::NodeCommandPolicy),
            elevation: Arc::new(OsPromptElevation),
            oem: None,
            skill_runtime: None,
            shell: Arc::new(FixedShell("/bin/sh".into())),
            script_syntax: Arc::new(AwaitIsTopLevel),
            windows: false,
            powershell: false,
            warm_standby: false,
            now_ms: Arc::new(golden_ms),
        });
        let prov = TestProvenance::new("rt-surv");
        runtime.set_provenance(prov.clone());
        let processes = Arc::new(FakeProcesses::default());
        let shell = ShellTool::new(runtime.clone());
        let control = ShellControl::new(runtime.clone(), processes.clone());

        let call_ctx = ToolContext {
            call_id: ToolCallId::from("surv1"),
            thread_id: ThreadId::from("lead"),
            turn_id: TurnId::from("turn-2"),
            tool: "shell".into(),
            cwd: AbsPath::new(dir.path()).unwrap(),
            surface: SurfaceKind::Lead,
            cancel: CancellationToken::new(),
            deadline: None,
            progress: Arc::new(MockProgress::default()),
            io: ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
            approvals: Arc::new(MockApprovalGate::default()),
            files: Arc::new(MockFileService::default()),
            processes: processes.clone(),
            options: Default::default(),
            review: None,
        };

        shell.call(&call_ctx, serde_json::json!({ "command": "spawn-daemon", "background": true })).await.unwrap();
        let initial_job = runtime.get(&ThreadId::from("lead"), "task-surv1").unwrap();

        // Main shell exits while descendants remain alive.
        {
            let mut senders = processes.senders.lock().unwrap();
            let (tx, seq) = senders.get_mut(&ProcessHandle("task-surv1".into())).unwrap();
            send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
        }
        initial_job.settled().await;
        // Wait until survivor tracking job replaces the exited shell job under the same task id.
        mixdog_rt::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if runtime.get_by_id("task-surv1").is_some_and(|j| j.survivors) {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("survivor tracking active");

        // Kill fails first -> must report Unconfirmed blocker.
        let unconfirmed = control.stop_task_scoped("task-surv1", &ThreadId::from("lead"), false).await;
        assert!(matches!(unconfirmed, StopOutcome::Unconfirmed { .. }), "expected Unconfirmed, got {unconfirmed:?}");

        // Now allow process-tree kill to succeed -> ConfirmedStopped.
        survivors.kill_succeeds.store(true, Ordering::SeqCst);
        let confirmed = control.stop_task_scoped("task-surv1", &ThreadId::from("lead"), false).await;
        assert_eq!(confirmed, StopOutcome::ConfirmedStopped);
        assert!(!survivors.alive.load(Ordering::SeqCst));
    }

    /// A detached shell whose own process exits while processes it started live on reports its end, and those processes go on
    /// holding the launcher's turn loop under the same id, as running work, until they are gone: the report never lets go of
    /// work that still runs.
    #[tokio::test]
    async fn shell_survivors_hold_the_launchers_loop_past_the_shells_report_until_they_are_gone() {
        let tokens = mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let (published, _strips) = tokio::sync::watch::channel(0u64);
        let survivors = ControlledSurvivors::new(false);
        let runtime = ExecRuntime::new(ExecConfig {
            tasks: Arc::new(mixdog_spawn::tasks::TaskRegistry::new(Arc::new(Strips(published)), golden_ms)),
            lanes: IoLanes {
                interactive: tokens.interactive_io,
                durability: tokens.durability_io,
                maintenance: tokens.maintenance_io,
                spawn: tokens.spawn_io,
                pty: tokens.pty_io,
            },
            spill_dir: dir.path().join("l"),
            data_dir: Some(dir.path().join("data")),
            skill_launcher_dir: None,
            notifier: Some(RecordingNotifier::new() as Arc<dyn TaskNotifier>),
            survivors: Some(survivors.clone()),
            wake: WakeHub::new(),
            policy: Arc::new(crate::policy::exec::NodeCommandPolicy),
            elevation: Arc::new(OsPromptElevation),
            oem: None,
            skill_runtime: None,
            shell: Arc::new(FixedShell("/bin/sh".into())),
            script_syntax: Arc::new(AwaitIsTopLevel),
            windows: false,
            powershell: false,
            warm_standby: false,
            now_ms: Arc::new(golden_ms),
        });
        let prov = mixdog_store::work_provenance::WorkProvenanceStore::in_memory();
        runtime.set_provenance(prov.clone());
        let processes = Arc::new(FakeProcesses::default());
        let shell = ShellTool::new(runtime.clone());
        let control = ShellControl::new(runtime.clone(), processes.clone());
        let call_ctx = ToolContext {
            call_id: ToolCallId::from("surv2"),
            thread_id: ThreadId::from("lead"),
            turn_id: TurnId::from("turn-2"),
            tool: "shell".into(),
            cwd: AbsPath::new(dir.path()).unwrap(),
            surface: SurfaceKind::Lead,
            cancel: CancellationToken::new(),
            deadline: None,
            progress: Arc::new(MockProgress::default()),
            io: ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
            approvals: Arc::new(MockApprovalGate::default()),
            files: Arc::new(MockFileService::default()),
            processes: processes.clone(),
            options: Default::default(),
            review: None,
        };
        let held = || prov.holding("lead").into_iter().map(|held| (held.work.task_id, held.running)).collect::<Vec<_>>();

        shell.call(&call_ctx, serde_json::json!({ "command": "spawn-daemon", "background": true })).await.unwrap();
        let initial_job = runtime.get(&ThreadId::from("lead"), "task-surv2").unwrap();
        assert_eq!(held(), [("task-surv2".to_owned(), true)]);
        {
            let mut senders = processes.senders.lock().unwrap();
            let (tx, seq) = senders.get_mut(&ProcessHandle("task-surv2".into())).unwrap();
            send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
        }
        initial_job.settled().await;
        mixdog_rt::time::timeout(std::time::Duration::from_secs(5), async {
            while !runtime.get_by_id("task-surv2").is_some_and(|j| j.survivors) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("survivor tracking active");
        assert_eq!(held(), [("task-surv2".to_owned(), true)], "the shell reported; the processes it left still run on its lease");

        survivors.kill_succeeds.store(true, Ordering::SeqCst);
        assert_eq!(control.stop_task_scoped("task-surv2", &ThreadId::from("lead"), false).await, StopOutcome::ConfirmedStopped);
        mixdog_rt::time::timeout(std::time::Duration::from_secs(5), async {
            while !held().is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the survivors are gone: nothing holds the loop");
    }

    /// Late shell completion after durable suppression is dropped while an unrelated turn's shell
    /// on the same thread delivers its completion normally.
    #[tokio::test]
    async fn undo_shell_late_completion_suppressed_while_unrelated_shell_notifies() {
        let notifier = RecordingNotifier::new();
        let r = rig_full(Arc::new(OsPromptElevation), Some(notifier.clone()));
        let prov = TestProvenance::new("rt-late");
        r.runtime.set_provenance(prov.clone());

        let mut keep_ctx = ctx(&r, "keep1");
        keep_ctx.thread_id = ThreadId::from("lead");
        keep_ctx.turn_id = TurnId::from("turn-1");
        r.shell.call(&keep_ctx, serde_json::json!({ "command": "keep-bg", "background": true })).await.unwrap();

        let mut cut_ctx = ctx(&r, "cut1");
        cut_ctx.thread_id = ThreadId::from("lead");
        cut_ctx.turn_id = TurnId::from("turn-2");
        r.shell.call(&cut_ctx, serde_json::json!({ "command": "cut-bg", "background": true })).await.unwrap();

        prov.suppress_completions("undo-1", &[SuppressionTarget { task_id: "task-cut1".to_owned(), owner_thread: "lead".to_owned() }], 1000).await.unwrap();

        let cut_job = r.runtime.get(&ThreadId::from("lead"), "task-cut1").unwrap();
        let keep_job = r.runtime.get(&ThreadId::from("lead"), "task-keep1").unwrap();
        {
            let mut senders = r.processes.senders.lock().unwrap();
            for handle in ["task-cut1", "task-keep1"] {
                let (tx, seq) = senders.get_mut(&ProcessHandle(handle.into())).unwrap();
                send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
            }
        }
        cut_job.settled().await;
        keep_job.settled().await;

        mixdog_rt::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let n = notifier.notified.notified();
                tokio::pin!(n);
                n.as_mut().enable();
                if notifier.delivered.lock().unwrap().iter().any(|id| id == "task-keep1") {
                    break;
                }
                n.await;
            }
        })
        .await
        .expect("unrelated completion delivered");

        let delivered = notifier.delivered.lock().unwrap().clone();
        assert_eq!(delivered, vec!["task-keep1".to_owned()]);
        assert!(r.runtime.is_undeliverable("task-cut1"), "suppressed shell marked undeliverable");
    }

    /// Regression test: if a detached shell's surviving children exit between `finish_job`'s
    /// initial `has_live_survivors` check and `track_survivors`, provenance must still be marked
    /// settled so turn-scoped undo does not wait forever for a dead job.
    #[tokio::test]
    async fn finish_job_marks_provenance_settled_when_survivors_exit_before_tracking() {
        struct GatedNotifier {
            gated: AtomicBool,
            entered: Arc<tokio::sync::Notify>,
            release: Arc<tokio::sync::Notify>,
        }
        #[async_trait]
        impl TaskNotifier for GatedNotifier {
            async fn finished(&self, _: &ThreadId, _: &str, _: &str, _: &str, _: String) -> bool {
                if !self.gated.swap(true, Ordering::SeqCst) {
                    self.entered.notify_waiters();
                    self.release.notified().await;
                }
                true
            }
        }
        struct ToggleSurvivors {
            alive: AtomicBool,
        }
        #[async_trait]
        impl SurvivorWatch for ToggleSurvivors {
            fn survivors(&self, _: &ProcessHandle) -> Option<Survivors> {
                self.alive.load(Ordering::SeqCst).then_some(Survivors { reachable: true })
            }
            async fn wait_gone(&self, _: &ProcessHandle, _: &CancellationToken) -> bool {
                !self.alive.load(Ordering::SeqCst)
            }
            async fn kill(&self, _: &ProcessHandle) -> bool {
                self.alive.store(false, Ordering::SeqCst);
                true
            }
        }

        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let notifier = Arc::new(GatedNotifier { gated: AtomicBool::new(false), entered: entered.clone(), release: release.clone() });
        let base = rig_full(Arc::new(OsPromptElevation), Some(notifier));
        let survivors = Arc::new(ToggleSurvivors { alive: AtomicBool::new(true) });
        let mut config = base.runtime.config.clone_for_test();
        config.survivors = Some(survivors.clone());
        let runtime = ExecRuntime::new(config);
        let prov = TestProvenance::new("rt-surv-race");
        runtime.set_provenance(prov.clone());
        let shell = ShellTool::new(runtime.clone());
        let owner = ThreadId::from("t");

        let mut call_ctx = ctx(&base, "survrace");
        call_ctx.turn_id = TurnId::from("turn-2");
        shell.call(&call_ctx, serde_json::json!({ "command": "spawn-short-child", "background": true })).await.unwrap();
        let initial_job = runtime.get(&owner, "task-survrace").unwrap();

        {
            let mut senders = base.processes.senders.lock().unwrap();
            let (tx, seq) = senders.get_mut(&ProcessHandle("task-survrace".into())).unwrap();
            send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
        }

        // Wait until `finish_job` has checked `has_live_survivors == true` and paused in `report_finished`.
        mixdog_rt::time::timeout(std::time::Duration::from_secs(5), entered.notified()).await.expect("finish_job reached notifier");
        // Surviving children exit before `track_survivors` runs.
        survivors.alive.store(false, Ordering::SeqCst);
        release.notify_waiters();

        mixdog_rt::time::timeout(std::time::Duration::from_secs(5), initial_job.settled()).await.expect("job settles");
        let rec = prov.get("task-survrace").expect("provenance record");
        assert!(rec.state.is_terminal(), "provenance must be marked settled even if survivors exit before track_survivors: {rec:?}");
        assert!(rec.settled_at_ms.is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn shell_and_task_wait_ignore_user_input_wake_when_configured_but_honor_notifications_and_cancel() {
        let rig = rig();
        let hub = rig.runtime.config.wake.clone();
        let thread = ThreadId::from("t");

        // 1. Default (`ignore_user_input_wake == false`) still backgrounds shell immediately on pending user input.
        hub.user_input(&thread);
        let default_out = body(rig.shell.call(&ctx(&rig, "s-default"), serde_json::json!({"command": "long-running-cmd", "wait_ms": 5_000})).await);
        assert!(default_out.contains("moved to background on new user input"), "default shell must background on user input: {default_out}");

        let foreground = async |id: &str, on_wait: &dyn Fn(&ToolContext)| {
            let mut call = ctx(&rig, id);
            call.options.ignore_user_input_wake = true;
            let run = rig.shell.call(&call, serde_json::json!({"command": "long-running-cmd", "wait_ms": 60_000}));
            tokio::pin!(run);
            tokio::select! {
                outcome = &mut run => panic!("shell returned before registering its wait: {}", body(outcome)),
                () = async {
                    while hub.active_waits(&thread) == 0 {
                        tokio::task::yield_now().await;
                    }
                } => on_wait(&call),
            }
            run.await
        };

        // 2. With `ignore_user_input_wake == true`, pending user input must NOT background shell early; it waits for the
        //    foreground command to finish (or hit its own hold/notification/cancel).
        let done_out = foreground("s-nosteer", &|_| {
            // Extra user_input while waiting must still be ignored.
            assert_eq!(hub.user_input(&thread), 0);
            // Exiting the process completes the foreground shell normally.
            let mut senders = rig.processes.senders.lock().unwrap();
            let (tx, seq) = senders.get_mut(&ProcessHandle("task-s-nosteer".into())).unwrap();
            send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
        })
        .await;
        let done_text = body(Ok(done_out.expect("foreground success")));
        assert!(!done_text.contains("moved to background"), "non-steerable shell must finish in foreground: {done_text}");

        // 3. Deliverable task notifications STILL wake a foreground shell even while `user_pending` is true.
        let notif_out = foreground("s-notif", &|_| assert_eq!(hub.notification(&thread, Some("task-other")), 1)).await;
        let notif_text = body(notif_out);
        assert!(
            notif_text.contains("moved to background") && !notif_text.contains("new user input"),
            "notification must still background non-steerable shell: {notif_text}"
        );

        // 4. `task wait` with `ignore_user_input_wake == true` does not refuse on `user_pending` and runs to ceiling.
        let mut wait_ctx = ctx(&rig, "w-nosteer");
        wait_ctx.options.ignore_user_input_wake = true;
        let waited = body(rig.task.call(&wait_ctx, serde_json::json!({"action": "wait", "task_id": "task-s-default", "timeout_ms": 10_000})).await);
        assert!(waited.contains("Wait ceiling reached"), "non-steerable task wait must not refuse on user_pending: {waited}");

        // 5. Explicit cancellation still cancels a foreground shell immediately even while `ignore_user_input_wake == true`.
        let cancelled = foreground("s-cancel", &|call| call.cancel.cancel()).await.unwrap_err();
        assert_eq!(cancelled.code, ToolErrorCode::Cancelled);
    }
}
