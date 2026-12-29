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
    /// Nothing the process prints reaches the terminal's filter.
    async fn spawn_subscribed_filtered(
        &self,
        request: SpawnRequest,
        _: Box<dyn mixdog_core_api::domain::process::OutputFilter>,
    ) -> Result<(SpawnedProcess, Box<dyn EventSource<ProcessEvent>>), ProcessError> {
        self.spawn_subscribed(request).await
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
    /// How often the processes were looked at.
    looks: std::sync::atomic::AtomicUsize,
    /// The thread of the last look.
    looked_on: std::sync::Mutex<String>,
    /// It is known without a look that nothing was left.
    nothing_left: std::sync::atomic::AtomicBool,
    /// A kill that has signalled holds here (when set) until the test lets it report its outcome.
    after_kill: Option<Arc<tokio::sync::Notify>>,
}

impl FakeSurvivors {
    fn new(kill_works: bool) -> Arc<Self> {
        Arc::new(Self {
            gone: tokio::sync::Notify::new(),
            kill_works: kill_works.into(),
            kills: 0.into(),
            looks: 0.into(),
            looked_on: Default::default(),
            nothing_left: false.into(),
            after_kill: None,
        })
    }

    fn holding(kill_works: bool, after_kill: Arc<tokio::sync::Notify>) -> Arc<Self> {
        Arc::new(Self {
            gone: tokio::sync::Notify::new(),
            kill_works: kill_works.into(),
            kills: 0.into(),
            looks: 0.into(),
            looked_on: Default::default(),
            nothing_left: false.into(),
            after_kill: Some(after_kill),
        })
    }
}

#[async_trait]
impl SurvivorWatch for FakeSurvivors {
    fn survivors(&self, _: &ProcessHandle) -> Option<Survivors> {
        self.looks.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Some(Survivors { reachable: true })
    }
    fn may_have_left(&self, _: &ProcessHandle) -> bool {
        !self.nothing_left.load(std::sync::atomic::Ordering::SeqCst)
    }
    fn left(&self, handles: &[ProcessHandle]) -> Vec<Option<super::jobs::LeftBehind>> {
        *self.looked_on.lock().unwrap() = std::thread::current().name().unwrap_or_default().to_owned();
        self.looks.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        vec![Some(super::jobs::LeftBehind { survivors: Survivors { reachable: true }, processes: vec![(4711, "java.exe".to_owned())] }); handles.len()]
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

/// What PowerShell prints for `input` fed to its bootstrap, as the shell tool feeds a script.
#[cfg(windows)]
fn bootstrapped_powershell(input: &str) -> std::process::Output {
    use std::io::Write as _;
    let mut child = std::process::Command::new("powershell.exe")
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", super::invocation::POWERSHELL_BOOTSTRAP])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    child.wait_with_output().unwrap()
}

mod unconfirmed_foreground;

/// The agent tool's one task as the `task` tool reaches it.
struct FakeAgentTasks {
    status: std::sync::Mutex<String>,
    cancelled: std::sync::Mutex<Vec<String>>,
    acknowledged: std::sync::Mutex<Vec<String>>,
}

impl FakeAgentTasks {
    fn running() -> Arc<Self> {
        Arc::new(Self { status: std::sync::Mutex::new("running".into()), cancelled: Default::default(), acknowledged: Default::default() })
    }

    fn end(&self, status: &str) {
        *self.status.lock().unwrap() = status.into();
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

// ---- real processes through `mixdog_spawn::LocalProcessManager` ----

pub(super) fn real_rig() -> Rig {
    let mut rig = rig();
    rig.manager = Arc::new(mixdog_spawn::LocalProcessManager::new(rig.tokens.spawn_io, mixdog_spawn::ProcessConfig::default()));
    rig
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
/// Starts a background `command` of `thread` under the task id `task-<call>`.
async fn background_of(rig: &Rig, call: &str, thread: &str, command: &str) {
    let mut c = ctx(rig, call);
    c.thread_id = ThreadId::from(thread);
    rig.shell.call(&c, serde_json::json!({"command": command, "background": true})).await.unwrap();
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
            head: "head".into(),
            images: Vec::new(),
        })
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

mod admission;
mod check_ins;
mod holds_and_notifications;
mod interactive;
#[cfg(unix)]
mod interactive_unix;
mod job_lifecycle;
mod job_logs;
mod log_folder;
mod output_and_policy;
mod powershell_and_spawn_setup;
mod real_io_lanes;
mod recovered_jobs;
mod results_and_survivors;
mod scripts_and_guards;
mod session_shells;
mod shell_control_output;
mod spawn_failures;
mod stops_and_reaps;
mod task_tool;
mod temp_folder;
mod undo_provenance_tests;
