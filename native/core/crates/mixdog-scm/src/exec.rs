//! Runs one child to completion through the one `ProcessManager` (DS §6). git and `gh` are
//! spawned here and nowhere else in the crate, so spawn admission, the job object / process
//! group and tree kill are the manager's, not ours.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;

use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::common::EventSource;
use mixdog_core_api::domain::process::CommandSpec;
use mixdog_core_api::domain::process::EnvSpec;
use mixdog_core_api::domain::process::ExitStatus;
use mixdog_core_api::domain::process::KillReason;
use mixdog_core_api::domain::process::OutputMode;
use mixdog_core_api::domain::process::OutputStream;
use mixdog_core_api::domain::process::ProcessError;
use mixdog_core_api::domain::process::ProcessEvent;
use mixdog_core_api::domain::process::ProcessExit;
use mixdog_core_api::domain::process::ProcessManager;
use mixdog_core_api::domain::process::ProcessOwner;
use mixdog_core_api::domain::process::SpawnRequest;
use mixdog_protocol::ProcessHandle;
use tokio_util::sync::CancellationToken;

use crate::error::ScmFailure;

/// Output a child may produce before it is killed (git's own bound for list reads).
pub const DEFAULT_MAX_OUTPUT: u64 = 512 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct ExecSpec {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env_set: Vec<(String, String)>,
    pub env_remove: Vec<String>,
    pub stdin: Option<Vec<u8>>,
    /// A run limit the caller asked for; the child is tree-killed at it.
    pub time_limit: Option<Duration>,
    pub max_output: u64,
}

/// Node's `childEnvironment` (env-scrub.mjs `scrubRuntimeRootVars`): the host's own identity never reaches a child.
pub fn child_env_removed() -> Vec<String> {
    [
        "MIXDOG_ROOT",
        "NODE_ENV",
        "MIXDOG_DAEMON_HOST",
        "MIXDOG_WORKER_MODE",
        "MIXDOG_DAEMON_SPAWNED_FOR",
        "MIXDOG_SUPERVISOR_PID",
        "MIXDOG_SERVER_PID",
        "ELECTRON_RUN_AS_NODE",
    ]
    .map(String::from)
    .to_vec()
}

impl ExecSpec {
    pub fn new(program: impl Into<String>, cwd: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            cwd: cwd.into(),
            env_set: Vec::new(),
            env_remove: child_env_removed(),
            stdin: None,
            time_limit: None,
            max_output: DEFAULT_MAX_OUTPUT,
        }
    }
}

/// `runChildTimed`'s account of one start (run-child.mjs): how long the request waited before the start was asked for, and how
/// long the start took. Node's git runner notes both as the `spawn-queue` and `spawn` phases, on a failed start too.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SpawnTiming {
    pub queue_ms: f64,
    pub spawn_ms: f64,
}

#[derive(Clone, Debug, Default)]
pub struct ExecOutput {
    /// `None` when the child ended by a signal.
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub timing: SpawnTiming,
}

impl ExecOutput {
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }

    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    pub fn stderr_text(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
}

/// Shared across every `Exec` instance in this process so concurrent calls never collide on
/// handles and sequential calls never reuse a handle that may still own background descendants.
static NEXT_HANDLE: AtomicU64 = AtomicU64::new(0);

pub struct Exec {
    processes: Arc<dyn ProcessManager>,
    prefix: String,
    background: bool,
}

impl Exec {
    pub fn new(processes: Arc<dyn ProcessManager>) -> Self {
        crate::seam::start();
        Self { processes, prefix: format!("scm-{}", std::process::id()), background: false }
    }

    /// One whose children, and theirs, run below normal priority: work nobody waits for.
    pub fn in_background(processes: Arc<dyn ProcessManager>) -> Self {
        Self { background: true, ..Self::new(processes) }
    }

    fn handle(&self) -> ProcessHandle {
        ProcessHandle(format!("{}-{}", self.prefix, NEXT_HANDLE.fetch_add(1, Ordering::Relaxed)))
    }

    /// Spawns, feeds stdin, collects both streams until the exit event. `cancel` tree-kills
    /// the child and answers [`ScmFailure::Cancelled`]; the run limit answers `TimedOut`.
    pub async fn run(&self, spec: ExecSpec, cancel: &CancellationToken) -> Result<ExecOutput, ScmFailure> {
        let cwd = AbsPath::new(&spec.cwd).ok_or_else(|| ScmFailure::invalid("cwd", "an absolute directory"))?;
        let attempt = crate::seam::attempt_begin(&spec.program, &spec.args, false, &spec.cwd, &spec.env_set, &spec.env_remove);
        let result = self.run_attempt(spec, cwd, cancel, &attempt).await;
        attempt.done(&match &result {
            Ok(out) => crate::seam::Ended::Code(out.code),
            Err(ScmFailure::TimedOut { .. }) => crate::seam::Ended::TimedOut,
            Err(ScmFailure::OutputTooLarge { .. }) => crate::seam::Ended::TooLarge,
            Err(_) => crate::seam::Ended::Cancelled,
        });
        result
    }

    async fn run_attempt(&self, spec: ExecSpec, cwd: AbsPath, cancel: &CancellationToken, attempt: &crate::seam::Attempt) -> Result<ExecOutput, ScmFailure> {
        let asked = std::time::Instant::now();
        let handle = self.handle();
        let stdin_piped = spec.stdin.is_some();
        let (time_limit, deadline) = crate::seam::run_limit(spec.time_limit, attempt);
        let program = spec.program.clone();
        // Node's runners word a deadline or an overflow with the command as `git status -z` (git-runner.ts gitTimeout).
        let command = command_label(&spec.program, &spec.args);
        let request = SpawnRequest {
            handle: handle.clone(),
            command: CommandSpec::Argv { program: spec.program, args: spec.args },
            cwd,
            env: EnvSpec { inherit: true, set: spec.env_set, remove: spec.env_remove },
            pty: None,
            stdin_piped,
            output: OutputMode::Separate,
            owner: ProcessOwner::Internal,
            time_limit,
            no_child_processes: false,
        };
        let starting = std::time::Instant::now();
        let spawned = self.processes.spawn(request).await;
        let timing = SpawnTiming { queue_ms: starting.duration_since(asked).as_secs_f64() * 1000.0, spawn_ms: starting.elapsed().as_secs_f64() * 1000.0 };
        attempt.spawned(spawned.is_ok());
        let child = spawned.map_err(|error| spawn_failure(error, &program, timing))?;
        if self.background {
            lower_priority(child.pid);
        }
        let events = self.processes.subscribe_holding(&handle, Some(0)).map_err(|error| spawn_failure(error, &program, timing))?;
        let feed = async {
            let Some(input) = spec.stdin else { return };
            // A child that exits before reading its input reports through its exit status. Input that did not all
            // arrive is never closed as if it had: the child would run on a part of it.
            let written = tokio::select! {
                written = self.processes.write_stdin_whole(&handle, input) => written.is_ok(),
                () = cancel.cancelled() => false,
            };
            let _ = if written { self.processes.close_stdin(&handle) } else { self.processes.kill(&handle) };
        };
        // Both at once: a child that answers while it reads waits for its output to be taken before it reads on.
        let (drained, ()) = tokio::join!(self.drain(&handle, events, cancel, deadline, spec.max_output, timing), feed);
        let Drained { mut out, exit, cancelled, too_large, limit_reached } = drained;
        if cancelled {
            return Err(ScmFailure::Cancelled);
        }
        if too_large {
            return Err(ScmFailure::OutputTooLarge { command, limit: spec.max_output });
        }
        let exit = exit.ok_or_else(|| ScmFailure::Io { os_code: None, message: "process events ended without an exit".into() })?;
        if limit_reached || exit.killed == Some(KillReason::TimeLimit) {
            return Err(ScmFailure::TimedOut { command, millis: spec.time_limit.map_or(0, |limit| limit.as_millis() as u64) });
        }
        out.code = match exit.status {
            ExitStatus::Code(code) => Some(code),
            ExitStatus::Signal(_) => None,
        };
        Ok(out)
    }

    async fn drain(
        &self,
        handle: &ProcessHandle,
        mut events: Box<dyn EventSource<ProcessEvent>>,
        cancel: &CancellationToken,
        mut deadline: crate::seam::Deadline,
        max_output: u64,
        timing: SpawnTiming,
    ) -> Drained {
        let mut drained = Drained { out: ExecOutput { timing, ..ExecOutput::default() }, exit: None, cancelled: false, too_large: false, limit_reached: false };
        let mut killed = false;
        loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled(), if !drained.cancelled => {
                    drained.cancelled = true;
                    let _ = self.processes.kill(handle);
                }
                () = deadline.fired(), if !drained.limit_reached => {
                    drained.limit_reached = true;
                    let _ = self.processes.kill(handle);
                }
                event = events.next() => match event {
                    Some(ProcessEvent::Output { stream, bytes, .. }) => {
                        let out = &mut drained.out;
                        match stream {
                            OutputStream::Stderr => out.stderr.extend_from_slice(&bytes),
                            OutputStream::Stdout | OutputStream::Pty => out.stdout.extend_from_slice(&bytes),
                        }
                        if !killed && (out.stdout.len() + out.stderr.len()) as u64 > max_output {
                            drained.too_large = true;
                            killed = true;
                            let _ = self.processes.kill(handle);
                        }
                    }
                    Some(ProcessEvent::Exited { exit, .. }) => {
                        drained.exit = Some(exit);
                        break;
                    }
                    None => break,
                },
            }
        }
        drained
    }
}

/// Best effort: a refusal leaves the default priority.
fn lower_priority(pid: u32) {
    #[cfg(unix)]
    {
        // SAFETY: setpriority on the pid of a child just started; failure is ignored.
        unsafe { libc::setpriority(libc::PRIO_PROCESS, pid as _, 10) };
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{BELOW_NORMAL_PRIORITY_CLASS, OpenProcess, PROCESS_SET_INFORMATION, SetPriorityClass};
        // SAFETY: the handle is opened, used and closed here.
        unsafe {
            let handle = OpenProcess(PROCESS_SET_INFORMATION, 0, pid);
            if !handle.is_null() {
                SetPriorityClass(handle, BELOW_NORMAL_PRIORITY_CLASS);
                CloseHandle(handle);
            }
        }
    }
}

struct Drained {
    out: ExecOutput,
    exit: Option<ProcessExit>,
    cancelled: bool,
    too_large: bool,
    limit_reached: bool,
}

/// The program as the child was started with it (the resolved path of git, as `gitCommand()` gives it), then its arguments:
/// the words of run-child.mjs, `${command} ${args.join(' ')}`.
pub(crate) fn command_label(program: &str, args: &[String]) -> String {
    std::iter::once(program).chain(args.iter().map(String::as_str)).collect::<Vec<_>>().join(" ")
}

/// The message Node's `child_process` gives a start the system refused, `spawn <file> <code>` with the file as it was given,
/// then the system's own words for its error when it has one (`: Access is denied. (os error 5)`).
pub fn spawn_message(program: &str, code: &str, os_code: Option<i32>) -> String {
    match os_code {
        Some(os_code) => format!("spawn {program} {code}: {}", std::io::Error::from_raw_os_error(os_code)),
        None => format!("spawn {program} {code}"),
    }
}

fn spawn_failure(error: ProcessError, program: &str, timing: SpawnTiming) -> ScmFailure {
    match error {
        ProcessError::ProgramNotFound { .. } => ScmFailure::Unavailable { capability: program.to_owned() },
        // Node rejects a start the operating system refused with `spawn <code>`, the code libuv names the OS error with: a file
        // the loader cannot run is EFTYPE (ERROR_BAD_EXE_FORMAT) or UNKNOWN (ERROR_EXE_MACHINE_TYPE_MISMATCH), an executable that
        // needs elevation EACCES. Each caller words it as its Node counterpart does, with the program and the OS error.
        ProcessError::Io { os_code: Some(code) } => {
            ScmFailure::Spawn { program: program.to_owned(), code: mixdog_js::uv_error::os_name(code), os_code: Some(code), timing }
        }
        // Without its OS error, a refusal is libuv's access-denied name: EPERM on Windows, EACCES elsewhere.
        ProcessError::PermissionDenied { os_code, .. } => ScmFailure::Spawn {
            program: program.to_owned(),
            code: os_code.map_or(if cfg!(windows) { "EPERM" } else { "EACCES" }, mixdog_js::uv_error::os_name),
            os_code,
            timing,
        },
        ProcessError::HandleInUse => {
            ScmFailure::Io { os_code: None, message: "internal process start conflict (handle already in use); nothing ran".to_owned() }
        }
        ProcessError::LimitReached { limit } => ScmFailure::Io { os_code: None, message: format!("process limit reached ({limit}); nothing ran") },
        ProcessError::Overloaded { .. } => ScmFailure::Io { os_code: None, message: "process manager is overloaded; nothing ran".to_owned() },
        ProcessError::Revoked => ScmFailure::Io { os_code: None, message: "process start revoked; nothing ran".to_owned() },
        ProcessError::Io { os_code: None } => ScmFailure::Io { os_code: None, message: format!("could not start {program}; nothing ran") },
        other => ScmFailure::Io { os_code: None, message: format!("internal process start error ({other:?}); nothing ran") },
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::Mutex;

    use mixdog_core_api::domain::process::ProcessInfo;
    use mixdog_core_api::domain::process::PtySize;
    use mixdog_core_api::domain::process::SpawnedProcess;
    use tokio::sync::Barrier;

    use super::*;

    struct GatedExit {
        barrier: Option<Arc<Barrier>>,
        exited: bool,
    }

    #[async_trait::async_trait]
    impl EventSource<ProcessEvent> for GatedExit {
        async fn next(&mut self) -> Option<ProcessEvent> {
            if self.exited {
                return None;
            }
            if let Some(barrier) = self.barrier.take() {
                barrier.wait().await;
            }
            self.exited = true;
            Some(ProcessEvent::Exited { seq: 0, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } })
        }
    }

    /// Models `LocalProcessManager`: rejects duplicate live handles with `HandleInUse`, and tracks
    /// previously seen handles as still-owning background jobs so any reuse is recorded as a kill.
    struct TrackingManager {
        live: Mutex<HashSet<ProcessHandle>>,
        owned: Mutex<HashSet<ProcessHandle>>,
        reused_kills: Mutex<Vec<ProcessHandle>>,
        barrier: Option<Arc<Barrier>>,
    }

    impl TrackingManager {
        fn new(barrier: Option<Arc<Barrier>>) -> Arc<Self> {
            Arc::new(Self { live: Mutex::default(), owned: Mutex::default(), reused_kills: Mutex::default(), barrier })
        }
    }

    #[async_trait::async_trait]
    impl ProcessManager for TrackingManager {
        async fn spawn(&self, request: SpawnRequest) -> Result<SpawnedProcess, ProcessError> {
            let mut live = self.live.lock().unwrap();
            if live.contains(&request.handle) {
                return Err(ProcessError::HandleInUse);
            }
            let mut owned = self.owned.lock().unwrap();
            if owned.contains(&request.handle) {
                self.reused_kills.lock().unwrap().push(request.handle.clone());
            }
            owned.insert(request.handle.clone());
            live.insert(request.handle.clone());
            Ok(SpawnedProcess { handle: request.handle, pid: 1 })
        }

        fn subscribe_holding(&self, handle: &ProcessHandle, from_seq: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
            self.subscribe(handle, from_seq)
        }

        fn subscribe(&self, _handle: &ProcessHandle, _from_seq: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
            Ok(Box::new(GatedExit { barrier: self.barrier.clone(), exited: false }))
        }

        async fn write_stdin(&self, _handle: &ProcessHandle, _bytes: Vec<u8>) -> Result<(), ProcessError> {
            Ok(())
        }

        fn close_stdin(&self, _handle: &ProcessHandle) -> Result<(), ProcessError> {
            Ok(())
        }

        fn resize_pty(&self, _handle: &ProcessHandle, _size: PtySize) -> Result<(), ProcessError> {
            Err(ProcessError::NotPty)
        }

        fn kill(&self, _handle: &ProcessHandle) -> Result<(), ProcessError> {
            Ok(())
        }

        fn list(&self) -> Vec<ProcessInfo> {
            Vec::new()
        }
    }

    #[tokio::test]
    async fn concurrent_exec_instances_use_distinct_handles_without_collision() {
        let manager = TrackingManager::new(Some(Arc::new(Barrier::new(2))));
        let a = Exec::new(Arc::clone(&manager) as Arc<dyn ProcessManager>);
        let b = Exec::new(Arc::clone(&manager) as Arc<dyn ProcessManager>);
        let cancel = CancellationToken::new();
        let cwd = std::env::temp_dir();
        let (ra, rb) = tokio::join!(a.run(ExecSpec::new("git", &cwd), &cancel), b.run(ExecSpec::new("git", &cwd), &cancel));
        assert!(ra.expect("first concurrent Exec starts").success());
        assert!(rb.expect("second concurrent Exec starts").success());
        assert_eq!(manager.owned.lock().unwrap().len(), 2);
        assert!(manager.reused_kills.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn sequential_exec_instances_never_reuse_handles_of_earlier_jobs() {
        let manager = TrackingManager::new(None);
        let cancel = CancellationToken::new();
        let cwd = std::env::temp_dir();
        let first = Exec::new(Arc::clone(&manager) as Arc<dyn ProcessManager>);
        assert!(first.run(ExecSpec::new("git", &cwd), &cancel).await.unwrap().success());
        manager.live.lock().unwrap().clear();
        // `owned` still holds the first call's handle, as when a background descendant outlives git.
        let second = Exec::new(Arc::clone(&manager) as Arc<dyn ProcessManager>);
        assert!(second.run(ExecSpec::new("git", &cwd), &cancel).await.unwrap().success());
        assert_eq!(manager.owned.lock().unwrap().len(), 2);
        assert!(manager.reused_kills.lock().unwrap().is_empty(), "later Exec must not reuse an earlier handle and kill its job");
    }

    #[test]
    fn handle_in_use_reports_internal_start_conflict_without_debug_text() {
        let failure = spawn_failure(ProcessError::HandleInUse, r"C:\Program Files\Git\mingw64\bin\git.exe", SpawnTiming::default());
        let text = failure.to_string();
        assert!(text.contains("internal process start conflict"), "{text}");
        assert!(text.contains("nothing ran"), "{text}");
        assert!(!text.contains("io error None"), "{text}");
        assert!(!text.contains("HandleInUse"), "{text}");
        assert!(!text.contains("git.exe"), "{text}");
    }

    #[test]
    fn a_child_of_the_background_runs_below_normal_priority() {
        let (program, args) = if cfg!(windows) { ("cmd.exe", ["/d", "/q"].as_slice()) } else { ("cat", [].as_slice()) };
        let pipe = std::process::Stdio::piped;
        let mut child = std::process::Command::new(program).args(args).stdin(pipe()).stdout(pipe()).spawn().unwrap();
        lower_priority(child.id());
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::System::Threading::{BELOW_NORMAL_PRIORITY_CLASS, GetPriorityClass};
            // SAFETY: the child's own open handle.
            assert_eq!(unsafe { GetPriorityClass(child.as_raw_handle() as _) }, BELOW_NORMAL_PRIORITY_CLASS);
        }
        #[cfg(unix)]
        // SAFETY: getpriority on a live child.
        assert_eq!(unsafe { libc::getpriority(libc::PRIO_PROCESS, child.id() as _) }, 10);
        child.kill().unwrap();
        child.wait().unwrap();
    }
}
