use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;

use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::process::CommandSpec;
use mixdog_core_api::domain::process::EnvSpec;
use mixdog_core_api::domain::process::OutputMode;
use mixdog_core_api::domain::process::ProcessManager;
use mixdog_core_api::domain::process::ProcessOwner;
use mixdog_core_api::domain::process::SpawnRequest;
use mixdog_protocol::ProcessHandle;
use mixdog_rt::TaskClass;

use super::invocation::POWERSHELL_BOOTSTRAP;
use super::invocation::ps_quote;

/// Per-session variables that differ between sessions and worktrees by design: they stay out of the
/// reuse signature and are set (or cleared) by the hand-off prelude (`SCRATCH_ENV_KEYS` +
/// `MIXDOG_SESSION_CWD`).
const HAND_OFF_KEYS: [&str; 5] = ["TEMP", "TMP", "TMPDIR", super::SCRATCH_VAR, "MIXDOG_SESSION_CWD"];

/// Keep one warm PowerShell standby for the next sequential shell call (`shell.rs:take`);
/// concurrent bursts beyond one cold-spawn instead of parking idle shells at rest.
const POOL_CAPACITY: usize = 1;

fn disabled() -> bool {
    std::env::var("MIXDOG_SHELL_WARM_STANDBY").as_deref() == Ok("0")
}

/// `STANDBY_TTL_MS`: how long a standby may wait for its command.
/// 45 s covers typical model-turn gaps between consecutive shell calls while releasing the parked
/// shell promptly once a turn finishes.
fn idle_limit() -> Duration {
    let configured = std::env::var("MIXDOG_SHELL_WARM_STANDBY_IDLE_MS").ok().and_then(|ms| ms.trim().parse::<f64>().ok());
    match configured {
        Some(ms) if ms.is_finite() && ms >= 100.0 => Duration::from_millis(ms.floor() as u64),
        _ => Duration::from_secs(45),
    }
}

fn signature(env: &EnvSpec) -> String {
    use sha2::Digest;
    let mut effective: std::collections::BTreeMap<String, String> = if env.inherit {
        std::env::vars_os().map(|(key, value)| (key.to_string_lossy().into_owned(), value.to_string_lossy().into_owned())).collect()
    } else {
        std::collections::BTreeMap::new()
    };
    for key in &env.remove {
        effective.remove(key);
    }
    for (key, value) in &env.set {
        effective.insert(key.clone(), value.clone());
    }
    let entries: Vec<String> =
        effective.iter().filter(|(key, _)| !HAND_OFF_KEYS.contains(&key.as_str())).map(|(key, value)| format!("{key}={value}")).collect();
    sha2::Sha256::digest(entries.join("\n")).iter().map(|b| format!("{b:02x}")).collect()
}

/// The value `key` has in the environment `env` gives a process.
fn value_in(env: &EnvSpec, key: &str) -> Option<String> {
    if let Some((_, value)) = env.set.iter().rev().find(|(k, _)| k == key) {
        return Some(value.clone());
    }
    (env.inherit && !env.remove.iter().any(|k| k == key)).then(|| std::env::var(key).ok()).flatten()
}

/// What is fed ahead of the command's script (`feed`): the command's own per-session variables (set,
/// or cleared when it has none), then its working directory for PowerShell and for .NET. The values
/// travel in the clear, as quoted literals: a script that decodes its own text is what antivirus
/// heuristics take for a hidden payload.
pub fn hand_off_prelude(env: &EnvSpec, cwd: &str) -> String {
    let mut prelude: String = HAND_OFF_KEYS
        .iter()
        .map(|key| match value_in(env, key) {
            Some(value) => format!("$env:{key} = {}; ", ps_quote(&value)),
            None => format!("Remove-Item -LiteralPath 'Env:{key}' -ErrorAction SilentlyContinue; "),
        })
        .collect();
    if !cwd.is_empty() {
        prelude.push_str(&format!(
            "$__mixdogCwd = {}; Set-Location -LiteralPath $__mixdogCwd; [System.Environment]::CurrentDirectory = $__mixdogCwd; ",
            ps_quote(cwd)
        ));
    }
    prelude
}

struct Parked {
    handle: ProcessHandle,
    processes: Arc<dyn ProcessManager>,
    shell: String,
    env: String,
    started: tokio::time::Instant,
    idle: tokio::task::AbortHandle,
}

impl Parked {
    fn alive(&self) -> bool {
        self.processes.list().iter().any(|info| info.handle == self.handle && info.exit.is_none())
    }

    fn end(self) {
        self.idle.abort();
        let _ = self.processes.kill(&self.handle);
    }
}

#[derive(Default)]
struct State {
    parked: Vec<Parked>,
    /// Standbys currently being started: `parked.len() + warming <= POOL_CAPACITY`.
    warming: usize,
    /// Shutdown: nothing is parked any more.
    closed: bool,
}

/// The parked standby pool of one runtime.
#[derive(Default)]
pub struct Standby {
    state: Mutex<State>,
    seq: AtomicU64,
    /// Cancelled on shutdown so in-flight standby warmups abandon promptly.
    cancel: tokio_util::sync::CancellationToken,
    /// Signalled whenever a standby is parked.
    parked_signal: tokio::sync::Notify,
}

impl Drop for Standby {
    fn drop(&mut self) {
        self.end();
    }
}

impl Standby {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `takeWarmShellStandby`: a parked standby's handle when it can run a command of `shell` with
    /// `env`, `None` on any miss. Dead or idle-expired standbys are ended; either way the pool
    /// refills up to [`POOL_CAPACITY`].
    pub fn take(self: &Arc<Self>, processes: &Arc<dyn ProcessManager>, shell: &str, env: &EnvSpec) -> Option<ProcessHandle> {
        if disabled() {
            return None;
        }
        let wanted = signature(env);
        let limit = idle_limit();
        let (taken, stale) = {
            let mut state = self.state();
            let mut stale = Vec::new();
            let mut i = 0;
            while i < state.parked.len() {
                if state.parked[i].started.elapsed() > limit || !state.parked[i].alive() {
                    stale.push(state.parked.remove(i));
                } else {
                    i += 1;
                }
            }
            let taken = match state.parked.iter().position(|parked| parked.shell == shell && parked.env == wanted) {
                Some(pos) => {
                    let parked = state.parked.remove(pos);
                    parked.idle.abort();
                    Some(parked.handle)
                }
                None => {
                    if !state.parked.is_empty() && state.parked.len() + state.warming >= POOL_CAPACITY {
                        stale.push(state.parked.remove(0));
                    }
                    None
                }
            };
            self.refill(&mut state, processes, shell, env, &wanted);
            (taken, stale)
        };
        for parked in stale {
            parked.end();
        }
        taken
    }

    /// `ensureWarmShellStandby`: warms standbys beside the command until `parked + warming` reaches
    /// [`POOL_CAPACITY`].
    fn refill(self: &Arc<Self>, state: &mut State, processes: &Arc<dyn ProcessManager>, shell: &str, env: &EnvSpec, env_sig: &str) {
        if state.closed {
            return;
        }
        let missing = POOL_CAPACITY.saturating_sub(state.parked.len() + state.warming);
        if missing == 0 {
            return;
        }
        // Spawned where the daemon runs, not in the command's folder, which a parked process would hold open.
        let Some(cwd) = std::env::current_dir().ok().and_then(|dir| AbsPath::new(&dir)) else { return };
        for _ in 0..missing {
            state.warming += 1;
            let handle = ProcessHandle(format!("shell-standby-{}", self.seq.fetch_add(1, Ordering::Relaxed) + 1));
            let request = SpawnRequest {
                handle: handle.clone(),
                command: CommandSpec::Shell { script: POWERSHELL_BOOTSTRAP.to_owned(), shell: Some(shell.to_owned()) },
                cwd: cwd.clone(),
                env: env.clone(),
                pty: None,
                stdin_piped: true,
                output: OutputMode::Separate,
                owner: ProcessOwner::Internal,
                time_limit: None,
                no_child_processes: false,
            };
            let (standby, processes, shell, env_sig, cancel) =
                (Arc::clone(self), Arc::clone(processes), shell.to_owned(), env_sig.to_owned(), self.cancel.clone());
            mixdog_rt::spawn("shell-standby", TaskClass::Work, async move {
                let spawned = tokio::select! {
                    biased;
                    () = cancel.cancelled() => false,
                    () = mixdog_rt::time::sleep(Duration::from_secs(30)) => false,
                    res = processes.spawn(request) => res.is_ok(),
                };
                let mut state = standby.state();
                state.warming = state.warming.saturating_sub(1);
                if !spawned {
                    return;
                }
                if state.closed || state.parked.len() >= POOL_CAPACITY {
                    drop(state);
                    let _ = processes.kill(&handle);
                    return;
                }
                let idle = standby.end_when_idle(handle.clone());
                state.parked.push(Parked { handle, processes, shell, env: env_sig, started: tokio::time::Instant::now(), idle });
                drop(state);
                standby.parked_signal.notify_waiters();
            });
        }
    }

    /// Ends the standby `handle` once it has waited its time, if it is still parked.
    fn end_when_idle(self: &Arc<Self>, handle: ProcessHandle) -> tokio::task::AbortHandle {
        let standby = Arc::downgrade(self);
        mixdog_rt::spawn("shell-standby-idle", TaskClass::Work, async move {
            mixdog_rt::time::sleep(idle_limit()).await;
            let Some(standby) = standby.upgrade() else { return };
            let parked = {
                let mut state = standby.state();
                state.parked.iter().position(|parked| parked.handle == handle).map(|pos| state.parked.remove(pos))
            };
            if let Some(parked) = parked {
                parked.processes.kill(&parked.handle).ok();
            }
        })
        .abort_handle()
    }

    /// Shutdown: every parked standby is ended and none is parked after it.
    pub fn end(&self) {
        self.cancel.cancel();
        let parked = {
            let mut state = self.state();
            state.closed = true;
            std::mem::take(&mut state.parked)
        };
        for entry in parked {
            entry.end();
        }
    }

    /// A parked standby's handle, for tests.
    #[cfg(test)]
    pub fn parked(&self) -> Option<ProcessHandle> {
        self.state().parked.first().map(|parked| parked.handle.clone())
    }

    /// A parked standby's handle once one is parked, for tests; the caller bounds the wait.
    #[cfg(test)]
    pub async fn wait_parked(&self) -> ProcessHandle {
        loop {
            let mut signal = std::pin::pin!(self.parked_signal.notified());
            // Registered before the state is read, so a standby parked in between is not missed.
            signal.as_mut().enable();
            if let Some(handle) = self.parked() {
                return handle;
            }
            signal.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use async_trait::async_trait;
    use mixdog_core_api::domain::common::EventSource;
    use mixdog_core_api::domain::process::ProcessError;
    use mixdog_core_api::domain::process::ProcessEvent;
    use mixdog_core_api::domain::process::ProcessInfo;
    use mixdog_core_api::domain::process::PtySize;
    use mixdog_core_api::domain::process::SpawnedProcess;

    use super::*;

    #[derive(Default)]
    struct MockStandbyProcesses {
        alive: Mutex<Vec<ProcessHandle>>,
        spawned: Mutex<Vec<ProcessHandle>>,
        killed: Mutex<Vec<ProcessHandle>>,
    }

    #[async_trait]
    impl ProcessManager for MockStandbyProcesses {
        async fn spawn(&self, request: SpawnRequest) -> Result<SpawnedProcess, ProcessError> {
            self.alive.lock().unwrap().push(request.handle.clone());
            self.spawned.lock().unwrap().push(request.handle.clone());
            Ok(SpawnedProcess { handle: request.handle, pid: 1 })
        }

        fn subscribe(&self, _handle: &ProcessHandle, _from_seq: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
            Err(ProcessError::UnknownHandle)
        }

        fn subscribe_holding(&self, _handle: &ProcessHandle, _from_seq: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
            Err(ProcessError::UnknownHandle)
        }

        async fn write_stdin(&self, _handle: &ProcessHandle, _bytes: Vec<u8>) -> Result<(), ProcessError> {
            Ok(())
        }

        fn close_stdin(&self, _handle: &ProcessHandle) -> Result<(), ProcessError> {
            Ok(())
        }

        fn resize_pty(&self, _handle: &ProcessHandle, _size: PtySize) -> Result<(), ProcessError> {
            Ok(())
        }

        fn kill(&self, handle: &ProcessHandle) -> Result<(), ProcessError> {
            self.alive.lock().unwrap().retain(|h| h != handle);
            self.killed.lock().unwrap().push(handle.clone());
            Ok(())
        }

        fn list(&self) -> Vec<ProcessInfo> {
            self.alive
                .lock()
                .unwrap()
                .iter()
                .map(|handle| ProcessInfo { handle: handle.clone(), pid: 1, owner: ProcessOwner::Internal, pty: None, exit: None })
                .collect()
        }
    }

    fn env_with_cwd(cwd: Option<&str>) -> EnvSpec {
        let mut set = vec![("LANG".to_owned(), "C.UTF-8".to_owned()), ("TEMP".to_owned(), "C:\\scratch\\a".to_owned())];
        let mut remove = Vec::new();
        match cwd {
            Some(dir) => set.push(("MIXDOG_SESSION_CWD".to_owned(), dir.to_owned())),
            None => remove.push("MIXDOG_SESSION_CWD".to_owned()),
        }
        EnvSpec { inherit: false, set, remove }
    }

    #[tokio::test]
    async fn standby_hits_warm_pool_across_session_cwd_and_updates_prelude() {
        let _tokens = mixdog_rt::testing::tokens();
        let mock = Arc::new(MockStandbyProcesses::default());
        let processes: Arc<dyn ProcessManager> = mock.clone();
        let standby = Arc::new(Standby::default());
        let env_alpha = env_with_cwd(Some("C:\\work\\alpha"));
        let env_beta = env_with_cwd(Some("C:\\work\\beta"));
        let env_quote = env_with_cwd(Some("C:\\work\\it's worktree"));
        let env_cleared = env_with_cwd(None);

        assert_eq!(signature(&env_alpha), signature(&env_beta));
        assert_eq!(signature(&env_alpha), signature(&env_quote));
        assert_eq!(signature(&env_alpha), signature(&env_cleared));

        // First cold take warms a single standby up to POOL_CAPACITY (1).
        assert!(standby.take(&processes, "pwsh.exe", &env_alpha).is_none());
        let first_parked = mixdog_rt::time::timeout(mixdog_testkit::HANG_LIMIT, standby.wait_parked()).await.expect("standby warmed");
        assert_eq!(mock.spawned.lock().unwrap().len(), 1, "only one standby is parked at rest");

        // Sequential callers across different MIXDOG_SESSION_CWD values each get a warm hit once
        // the single slot refills, without evicting any parked shell.
        let mut handles = HashSet::new();
        let hit_alpha = standby.take(&processes, "pwsh.exe", &env_alpha).expect("warm hit for alpha");
        assert_eq!(hit_alpha, first_parked);
        assert!(handles.insert(hit_alpha));
        // A second immediate take while the refill has not landed yet cold-misses rather than
        // pulling from extra parked processes.
        assert!(standby.take(&processes, "pwsh.exe", &env_beta).is_none());

        for env in [&env_beta, &env_quote] {
            let _ = mixdog_rt::time::timeout(mixdog_testkit::HANG_LIMIT, standby.wait_parked()).await.expect("standby refilled");
            let hit = standby.take(&processes, "pwsh.exe", env).expect("warm hit after refill");
            assert!(handles.insert(hit), "each pooled standby handle is distinct");
        }
        assert!(mock.killed.lock().unwrap().is_empty(), "warm hits across cwds must not evict parked shells");

        // Prelude updates and escapes MIXDOG_SESSION_CWD when present and clears it when absent.
        let prelude_quote = hand_off_prelude(&env_quote, "C:\\work\\it's worktree");
        assert!(prelude_quote.contains("$env:MIXDOG_SESSION_CWD = 'C:\\work\\it''s worktree'; "), "{prelude_quote}");
        let prelude_cleared = hand_off_prelude(&env_cleared, "C:\\work\\beta");
        assert!(prelude_cleared.contains("Remove-Item -LiteralPath 'Env:MIXDOG_SESSION_CWD' -ErrorAction SilentlyContinue; "), "{prelude_cleared}");
        assert!(prelude_cleared.contains("Remove-Item -LiteralPath 'Env:MIXDOG_SCRATCH'"), "{prelude_cleared}");

        // Wait for the refilled standby and verify end() kills it.
        let _ = mixdog_rt::time::timeout(mixdog_testkit::HANG_LIMIT, standby.wait_parked()).await.expect("pool refilled");
        standby.end();
        assert!(standby.parked().is_none());
        assert!(!mock.killed.lock().unwrap().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn standby_ends_parked_shell_after_idle_limit() {
        let _tokens = mixdog_rt::testing::tokens();
        let mock = Arc::new(MockStandbyProcesses::default());
        let processes: Arc<dyn ProcessManager> = mock.clone();
        let standby = Arc::new(Standby::default());
        let env = env_with_cwd(Some("C:\\work\\idle"));

        assert!(standby.take(&processes, "pwsh.exe", &env).is_none());
        let handle = mixdog_rt::time::timeout(Duration::from_secs(5), standby.wait_parked()).await.expect("standby warmed");

        // Still warm just before the idle limit elapses.
        let limit = idle_limit();
        tokio::time::advance(limit.saturating_sub(Duration::from_secs(1))).await;
        tokio::task::yield_now().await;
        assert_eq!(standby.parked().as_ref(), Some(&handle));
        assert!(mock.killed.lock().unwrap().is_empty());

        // Killed automatically once the idle limit passes without another shell call.
        tokio::time::advance(Duration::from_secs(2)).await;
        for _ in 0..8 {
            tokio::task::yield_now().await;
            if standby.parked().is_none() {
                break;
            }
        }
        assert!(standby.parked().is_none(), "idle standby should be evicted");
        assert_eq!(mock.killed.lock().unwrap().as_slice(), &[handle]);
    }
}
