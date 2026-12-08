#![allow(clippy::disallowed_methods, reason = "lane job bodies are the sanctioned home of blocking file I/O (clippy.toml)")]

use std::collections::HashMap;
use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;

use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::process::CommandSpec;
use mixdog_core_api::domain::process::EnvSpec;
use mixdog_core_api::domain::process::ExitStatus;
use mixdog_core_api::domain::process::OutputMode;
use mixdog_core_api::domain::process::ProcessEvent;
use mixdog_core_api::domain::process::ProcessManager;
use mixdog_core_api::domain::process::ProcessOwner;
use mixdog_core_api::domain::process::SpawnRequest;
use mixdog_protocol::ProcessHandle;
use mixdog_protocol::ThreadId;
use mixdog_protocol::ToolCallId;
use mixdog_rt::LaneToken;
use mixdog_rt::MaintenanceIo;
use mixdog_rt::SpawnIo;
use tokio_util::sync::CancellationToken;

use super::env::is_scrubbed;
use super::invocation::config_file;
use super::invocation::snapshot_has_payload;
use super::invocation::snapshot_script;

const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(10);
/// Snapshots older than this belong to a dead instance.
const SNAPSHOT_STALE_MS: u128 = 60 * 60 * 1000;

#[derive(Clone)]
enum FlightOutcome {
    Ready(Option<PathBuf>),
    Retry,
}

#[derive(Default)]
pub struct Snapshots {
    cache: Mutex<HashMap<String, PathBuf>>,
    /// Shells whose snapshot failed: later calls fall through at once instead of paying another
    /// 10 s timeout each.
    failed: Mutex<HashSet<String>>,
    /// Per-key single-flight registry so concurrent shell calls share one login-shell snapshot.
    in_flight: Mutex<HashMap<String, tokio::sync::watch::Receiver<Option<FlightOutcome>>>>,
    swept: AtomicBool,
    #[cfg(test)]
    waiters: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    wait_entered: tokio::sync::Notify,
}

struct FlightGuard<'a> {
    snapshots: &'a Snapshots,
    key: String,
    tx: Option<tokio::sync::watch::Sender<Option<FlightOutcome>>>,
}

impl FlightGuard<'_> {
    fn finish(mut self, outcome: FlightOutcome) {
        lock(&self.snapshots.in_flight).remove(&self.key);
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Some(outcome));
        }
    }
}

impl Drop for FlightGuard<'_> {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            lock(&self.snapshots.in_flight).remove(&self.key);
            let _ = tx.send(Some(FlightOutcome::Retry));
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What the rc file looks like now; part of the cache key, so editing it mid-session forces a
/// fresh snapshot.
fn rc_state(path: &Path) -> (bool, u128, u64) {
    match std::fs::metadata(path) {
        Ok(meta) => {
            let mtime = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis());
            (true, mtime, meta.len())
        }
        Err(_) => (false, 0, 0),
    }
}

fn sweep_stale(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let now = std::time::SystemTime::now();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("snapshot-") || !name.ends_with(".sh") {
            continue;
        }
        let old =
            entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| now.duration_since(t).ok()).is_some_and(|age| age.as_millis() > SNAPSHOT_STALE_MS);
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// The login shell's environment: loader / secret / host variables scrubbed (it sources the
/// user's rc file, which can exfiltrate whatever it inherits), prompts blank so an interactive
/// sourcing prints no PS1 noise.
fn snapshot_env(shell_path: &str) -> EnvSpec {
    let remove = std::env::vars_os().filter_map(|(k, _)| k.into_string().ok()).filter(|name| is_scrubbed(name)).collect();
    let set = [
        ("SHELL", shell_path),
        ("GIT_EDITOR", "true"),
        ("CLAUDECODE", "1"),
        ("PS1", ""),
        ("PS2", ""),
        ("PS3", ""),
        ("PS4", ""),
        ("PROMPT", ""),
        ("RPROMPT", ""),
    ]
    .iter()
    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
    .collect();
    EnvSpec { inherit: true, set, remove }
}

fn fresh_snapshot_path(dir: &Path, shell_path: &str) -> PathBuf {
    let lower = shell_path.to_lowercase();
    let tag = if lower.contains("zsh") {
        "zsh"
    } else if lower.contains("bash") {
        "bash"
    } else {
        "sh"
    };
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let suffix = {
        use sha2::Digest;
        static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let digest = sha2::Sha256::digest(format!("{stamp}:{}:{}", std::process::id(), SEQUENCE.fetch_add(1, Ordering::Relaxed)));
        digest.iter().take(3).map(|b| format!("{b:02x}")).collect::<String>()
    };
    dir.join(format!("snapshot-{tag}-{stamp}-{suffix}.sh"))
}

/// Where a snapshot is requested from.
pub struct SnapshotRequest<'a> {
    pub processes: &'a Arc<dyn ProcessManager>,
    /// A call's start: the rc-file probe and the snapshot's files.
    pub lane: SpawnIo,
    pub cancel: &'a CancellationToken,
    pub shell_path: &'a str,
    pub data_dir: &'a Path,
    pub launcher_dir: &'a str,
    pub cwd: AbsPath,
    pub thread: ThreadId,
    pub call: ToolCallId,
}

impl Snapshots {
    /// The snapshot file for the shell, generating it on first use; `None` when generation failed
    /// (the command then runs without the snapshot prelude).
    pub async fn get(&self, request: SnapshotRequest<'_>) -> Option<PathBuf> {
        let home = dirs::home_dir()?.to_string_lossy().into_owned();
        let config = PathBuf::from(config_file(request.shell_path, &home));
        let dir = request.data_dir.join("shell-snapshots");
        let sweep = !self.swept.swap(true, Ordering::AcqRel);
        let (sweep_dir, config_probe) = (dir.clone(), config.clone());
        let probe = request
            .lane
            .submit(request.cancel, move |_| {
                if sweep {
                    sweep_stale(&sweep_dir);
                }
                rc_state(&config_probe)
            })
            .ok()?
            .await
            .ok()?;
        let (config_exists, mtime, size) = probe;
        let key = format!("{}|{mtime}|{size}", request.shell_path);
        loop {
            if request.cancel.is_cancelled() {
                return None;
            }
            enum Action {
                Failed,
                Cached(PathBuf),
                Wait(tokio::sync::watch::Receiver<Option<FlightOutcome>>),
                Lead(tokio::sync::watch::Sender<Option<FlightOutcome>>),
            }
            let action = {
                let mut flights = lock(&self.in_flight);
                if let Some(rx) = flights.get(&key) {
                    Action::Wait(rx.clone())
                } else if lock(&self.failed).contains(&key) {
                    Action::Failed
                } else if let Some(path) = lock(&self.cache).get(&key).cloned() {
                    Action::Cached(path)
                } else {
                    let (tx, rx) = tokio::sync::watch::channel(None);
                    flights.insert(key.clone(), rx);
                    Action::Lead(tx)
                }
            };
            match action {
                Action::Failed => return None,
                Action::Cached(path) => {
                    let probe = path.clone();
                    let present = request.lane.submit(request.cancel, move |_| probe.exists()).ok()?.await.ok()?;
                    if present {
                        return Some(path);
                    }
                    let mut cache = lock(&self.cache);
                    if cache.get(&key) == Some(&path) {
                        cache.remove(&key);
                    }
                }
                Action::Wait(mut rx) => {
                    #[cfg(test)]
                    {
                        self.waiters.fetch_add(1, Ordering::SeqCst);
                        self.wait_entered.notify_waiters();
                    }
                    let outcome = loop {
                        if let Some(outcome) = rx.borrow().clone() {
                            break outcome;
                        }
                        tokio::select! {
                            biased;
                            () = request.cancel.cancelled() => return None,
                            changed = rx.changed() => {
                                if changed.is_err() {
                                    break FlightOutcome::Retry;
                                }
                            }
                        }
                    };
                    match outcome {
                        FlightOutcome::Ready(result) => return result,
                        FlightOutcome::Retry => continue,
                    }
                }
                Action::Lead(tx) => {
                    let guard = FlightGuard { snapshots: self, key: key.clone(), tx: Some(tx) };
                    let path = fresh_snapshot_path(&dir, request.shell_path);
                    let made = path.clone();
                    let make_dir = dir.clone();
                    let _ = request
                        .lane
                        .submit(request.cancel, move |_| {
                            let _ = std::fs::create_dir_all(&make_dir);
                            made
                        })
                        .ok()?
                        .await;
                    let result = self.run(&request, &path, config_exists.then(|| config.to_string_lossy().into_owned())).await;
                    let cancelled = request.cancel.is_cancelled();
                    self.record(key, &result, cancelled);
                    let outcome = if result.is_none() && cancelled { FlightOutcome::Retry } else { FlightOutcome::Ready(result.clone()) };
                    guard.finish(outcome);
                    return result;
                }
            }
        }
    }

    /// A snapshot a stopped call never finished says nothing about the shell: only an uncancelled
    /// failure is remembered.
    fn record(&self, key: String, result: &Option<PathBuf>, cancelled: bool) {
        match result {
            Some(path) => {
                lock(&self.cache).insert(key, path.clone());
            }
            None if !cancelled => {
                lock(&self.failed).insert(key);
            }
            None => {}
        }
    }

    /// Runs the dump script in a login shell (`-c -l`: login mode runs the profile without
    /// bash-completion's `find` subshells, which leak on a timeout kill).
    async fn run(&self, request: &SnapshotRequest<'_>, path: &Path, config: Option<String>) -> Option<PathBuf> {
        let script = snapshot_script(request.shell_path, &path.to_string_lossy(), config.as_deref(), request.launcher_dir);
        let handle = ProcessHandle(format!("snapshot-{}", request.call));
        let spawn = SpawnRequest {
            handle: handle.clone(),
            command: CommandSpec::Argv { program: request.shell_path.to_owned(), args: vec!["-c".into(), "-l".into(), script] },
            cwd: request.cwd.clone(),
            env: snapshot_env(request.shell_path),
            pty: None,
            stdin_piped: false,
            output: OutputMode::Separate,
            owner: ProcessOwner::Tool { thread_id: request.thread.clone(), tool_call_id: request.call.clone() },
            time_limit: Some(SNAPSHOT_TIMEOUT),
            no_child_processes: false,
        };
        let mut finished_ok = false;
        let spawned = tokio::select! {
            biased;
            () = request.cancel.cancelled() => false,
            () = mixdog_rt::time::sleep(SNAPSHOT_TIMEOUT) => false,
            res = request.processes.spawn(spawn) => res.is_ok(),
        };
        if spawned && let Ok(mut source) = request.processes.subscribe(&handle, Some(0)) {
            let mut stopped = false;
            loop {
                let event = tokio::select! {
                    event = source.next() => event,
                    () = request.cancel.cancelled(), if !stopped => {
                        stopped = true;
                        let _ = request.processes.kill(&handle);
                        continue;
                    }
                };
                let Some(event) = event else { break };
                if let ProcessEvent::Exited { exit, .. } = event {
                    finished_ok = !stopped && exit.killed.is_none() && exit.status == ExitStatus::Code(0);
                    break;
                }
            }
        }
        let target = path.to_owned();
        // The file's check runs whether or not the call was stopped: a stopped call's partial file goes too.
        request
            .lane
            .submit(&CancellationToken::new(), move |_| {
                let keep = finished_ok && std::fs::read_to_string(&target).is_ok_and(|content| snapshot_has_payload(&content));
                if keep {
                    Some(target)
                } else {
                    // A failure may leave a partly written file behind; an empty snapshot is rejected.
                    let _ = std::fs::remove_file(&target);
                    None
                }
            })
            .ok()?
            .await
            .ok()?
    }

    /// Removes every snapshot this runtime made; the host calls it at graceful shutdown
    /// (`drainShellSnapshots`, Node's process-exit hook).
    pub async fn drain(&self, lane: MaintenanceIo, cancel: &CancellationToken) {
        let files: Vec<PathBuf> = std::mem::take(&mut *lock(&self.cache)).into_values().collect();
        if let Ok(job) = lane.submit(cancel, move |_| {
            for file in files {
                let _ = std::fs::remove_file(file);
            }
        }) {
            let _ = job.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stopped_call_does_not_disable_the_shell_snapshot() {
        let snapshots = Snapshots::default();
        snapshots.record("bash|1|1".into(), &None, true);
        assert!(lock(&snapshots.failed).is_empty());
        snapshots.record("bash|1|1".into(), &None, false);
        assert!(lock(&snapshots.failed).contains("bash|1|1"));
    }

    /// A snapshot that would run for its whole 10 s limit ends when the call is stopped: the
    /// process is killed and its half-made file is gone.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_stopped_call_ends_its_snapshot_process_at_once() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let shell = dir.path().join("slowbash");
        std::fs::write(&shell, "#!/bin/sh\nexec sleep 30\n").unwrap();
        std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();
        let tokens = mixdog_rt::testing::tokens();
        let processes: Arc<dyn ProcessManager> = Arc::new(mixdog_spawn::LocalProcessManager::new(tokens.spawn_io, mixdog_spawn::ProcessConfig::default()));
        let cancel = CancellationToken::new();
        cancel.cancel();
        let shell_path = shell.to_string_lossy().into_owned();
        let request = SnapshotRequest {
            processes: &processes,
            lane: tokens.spawn_io,
            cancel: &cancel,
            shell_path: &shell_path,
            data_dir: dir.path(),
            launcher_dir: "",
            cwd: AbsPath::new(dir.path()).unwrap(),
            thread: ThreadId::from("t"),
            call: ToolCallId::from("c"),
        };
        let target = dir.path().join("snapshot-sh-1-abc.sh");
        std::fs::write(&target, "partial").unwrap();
        let started = std::time::Instant::now();
        let made = Snapshots::default().run(&request, &target, None).await;
        assert!(made.is_none() && !target.exists());
        assert!(started.elapsed() < SNAPSHOT_TIMEOUT / 2, "the wait ended with the call, not at the snapshot's limit: {:?}", started.elapsed());
    }

    #[test]
    fn snapshot_paths_made_in_one_millisecond_differ() {
        let dir = Path::new("/tmp");
        let paths: HashSet<PathBuf> = (0..50).map(|_| fresh_snapshot_path(dir, "/bin/bash")).collect();
        assert_eq!(paths.len(), 50);
    }

    #[tokio::test]
    async fn drain_removes_every_snapshot_file_the_runtime_made() {
        let dir = tempfile::tempdir().unwrap();
        let snapshots = Snapshots::default();
        let file = dir.path().join("snapshot-bash-1-abc.sh");
        std::fs::write(&file, "alias ll='ls -l'").unwrap();
        lock(&snapshots.cache).insert("bash|1|1".into(), file.clone());
        snapshots.drain(mixdog_rt::testing::tokens().maintenance_io, &CancellationToken::new()).await;
        assert!(!file.exists());
        assert!(lock(&snapshots.cache).is_empty());
    }

    struct ChannelEvents(tokio::sync::mpsc::UnboundedReceiver<ProcessEvent>);

    #[async_trait::async_trait]
    impl mixdog_core_api::domain::common::EventSource<ProcessEvent> for ChannelEvents {
        async fn next(&mut self) -> Option<ProcessEvent> {
            self.0.recv().await
        }
    }

    struct SingleFlightProcesses {
        spawns: std::sync::atomic::AtomicUsize,
        spawn_tx: tokio::sync::watch::Sender<usize>,
        release_rx: tokio::sync::watch::Receiver<bool>,
        senders: Mutex<HashMap<ProcessHandle, tokio::sync::mpsc::UnboundedSender<ProcessEvent>>>,
        receivers: Mutex<HashMap<ProcessHandle, tokio::sync::mpsc::UnboundedReceiver<ProcessEvent>>>,
    }

    impl SingleFlightProcesses {
        fn new() -> (Arc<Self>, tokio::sync::watch::Receiver<usize>, tokio::sync::watch::Sender<bool>) {
            let (spawn_tx, spawn_rx) = tokio::sync::watch::channel(0usize);
            let (release_tx, release_rx) = tokio::sync::watch::channel(false);
            let this = Arc::new(Self {
                spawns: std::sync::atomic::AtomicUsize::new(0),
                spawn_tx,
                release_rx,
                senders: Mutex::default(),
                receivers: Mutex::default(),
            });
            (this, spawn_rx, release_tx)
        }
    }

    #[async_trait::async_trait]
    impl ProcessManager for SingleFlightProcesses {
        async fn spawn(&self, request: SpawnRequest) -> Result<mixdog_core_api::domain::process::SpawnedProcess, mixdog_core_api::domain::process::ProcessError> {
            let CommandSpec::Argv { args, .. } = &request.command else { panic!("expected argv") };
            let script = args.get(2).expect("snapshot script");
            let path = script
                .strip_prefix("SNAPSHOT_FILE='")
                .and_then(|rest| rest.split_once("'\n"))
                .map(|(p, _)| p.replace("'\\''", "'"))
                .expect("SNAPSHOT_FILE header");
            std::fs::write(&path, "alias -- ll='ls -la'\n").unwrap();
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            lock(&self.senders).insert(request.handle.clone(), tx.clone());
            lock(&self.receivers).insert(request.handle.clone(), rx);
            let n = self.spawns.fetch_add(1, Ordering::SeqCst) + 1;
            let _ = self.spawn_tx.send(n);
            let mut release = self.release_rx.clone();
            tokio::spawn(async move {
                let _ = release.wait_for(|ready| *ready).await;
                let _ = tx.send(ProcessEvent::Exited {
                    seq: 0,
                    exit: mixdog_core_api::domain::process::ProcessExit { status: ExitStatus::Code(0), killed: None },
                });
            });
            Ok(mixdog_core_api::domain::process::SpawnedProcess { handle: request.handle, pid: n as u32 })
        }

        fn subscribe(
            &self,
            handle: &ProcessHandle,
            _from_seq: Option<u64>,
        ) -> Result<Box<dyn mixdog_core_api::domain::common::EventSource<ProcessEvent>>, mixdog_core_api::domain::process::ProcessError> {
            let rx = lock(&self.receivers).remove(handle).ok_or(mixdog_core_api::domain::process::ProcessError::UnknownHandle)?;
            Ok(Box::new(ChannelEvents(rx)))
        }

        fn subscribe_holding(
            &self,
            handle: &ProcessHandle,
            from_seq: Option<u64>,
        ) -> Result<Box<dyn mixdog_core_api::domain::common::EventSource<ProcessEvent>>, mixdog_core_api::domain::process::ProcessError> {
            self.subscribe(handle, from_seq)
        }

        async fn write_stdin(&self, _handle: &ProcessHandle, _bytes: Vec<u8>) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
            Ok(())
        }

        fn close_stdin(&self, _handle: &ProcessHandle) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
            Ok(())
        }

        fn resize_pty(
            &self,
            _handle: &ProcessHandle,
            _size: mixdog_core_api::domain::process::PtySize,
        ) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
            Ok(())
        }

        fn kill(&self, handle: &ProcessHandle) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
            if let Some(tx) = lock(&self.senders).remove(handle) {
                let _ = tx.send(ProcessEvent::Exited {
                    seq: 0,
                    exit: mixdog_core_api::domain::process::ProcessExit {
                        status: ExitStatus::Code(1),
                        killed: Some(mixdog_core_api::domain::process::KillReason::Requested),
                    },
                });
            }
            Ok(())
        }

        fn list(&self) -> Vec<mixdog_core_api::domain::process::ProcessInfo> {
            Vec::new()
        }
    }

    #[tokio::test]
    async fn concurrent_snapshot_requests_for_same_key_deduplicate_into_one_spawn() {
        let dir = tempfile::tempdir().unwrap();
        let tokens = mixdog_rt::testing::tokens();
        let (mock, mut spawn_rx, release_tx) = SingleFlightProcesses::new();
        let processes: Arc<dyn ProcessManager> = mock.clone();
        let snapshots = Arc::new(Snapshots::default());
        let shell_path = dir.path().join("fakebash").to_string_lossy().into_owned();
        let cwd = AbsPath::new(dir.path()).unwrap();

        let launch = |id: &str, cancel: CancellationToken| {
            let snapshots = Arc::clone(&snapshots);
            let processes = Arc::clone(&processes);
            let shell_path = shell_path.clone();
            let data_dir = dir.path().to_path_buf();
            let cwd = cwd.clone();
            let call = ToolCallId::from(id);
            tokio::spawn(async move {
                snapshots
                    .get(SnapshotRequest {
                        processes: &processes,
                        lane: tokens.spawn_io,
                        cancel: &cancel,
                        shell_path: &shell_path,
                        data_dir: &data_dir,
                        launcher_dir: "",
                        cwd,
                        thread: ThreadId::from("t"),
                        call,
                    })
                    .await
            })
        };

        let leader = launch("c0", CancellationToken::new());
        mixdog_rt::time::timeout(Duration::from_secs(5), spawn_rx.wait_for(|&n| n >= 1)).await.expect("leader spawned").unwrap();

        let followers = [launch("c1", CancellationToken::new()), launch("c2", CancellationToken::new()), launch("c3", CancellationToken::new())];
        mixdog_rt::time::timeout(Duration::from_secs(5), async {
            loop {
                let mut entered = std::pin::pin!(snapshots.wait_entered.notified());
                entered.as_mut().enable();
                if snapshots.waiters.load(Ordering::SeqCst) >= 3 {
                    break;
                }
                entered.await;
            }
        })
        .await
        .expect("followers joined single-flight");

        release_tx.send(true).unwrap();
        let first = leader.await.unwrap().expect("leader snapshot path");
        for follower in followers {
            let got = follower.await.unwrap().expect("follower snapshot path");
            assert_eq!(got, first);
        }
        assert_eq!(mock.spawns.load(Ordering::SeqCst), 1, "concurrent callers must share one login-shell spawn");
    }

    #[tokio::test]
    async fn cancelling_snapshot_leader_lets_waiting_caller_retry_and_succeed() {
        let dir = tempfile::tempdir().unwrap();
        let tokens = mixdog_rt::testing::tokens();
        let (mock, mut spawn_rx, release_tx) = SingleFlightProcesses::new();
        let processes: Arc<dyn ProcessManager> = mock.clone();
        let snapshots = Arc::new(Snapshots::default());
        let shell_path = dir.path().join("fakezsh").to_string_lossy().into_owned();
        let cwd = AbsPath::new(dir.path()).unwrap();

        let launch = |id: &str, cancel: CancellationToken| {
            let snapshots = Arc::clone(&snapshots);
            let processes = Arc::clone(&processes);
            let shell_path = shell_path.clone();
            let data_dir = dir.path().to_path_buf();
            let cwd = cwd.clone();
            let call = ToolCallId::from(id);
            tokio::spawn(async move {
                snapshots
                    .get(SnapshotRequest {
                        processes: &processes,
                        lane: tokens.spawn_io,
                        cancel: &cancel,
                        shell_path: &shell_path,
                        data_dir: &data_dir,
                        launcher_dir: "",
                        cwd,
                        thread: ThreadId::from("t"),
                        call,
                    })
                    .await
            })
        };

        let leader_cancel = CancellationToken::new();
        let leader = launch("lead", leader_cancel.clone());
        mixdog_rt::time::timeout(Duration::from_secs(5), spawn_rx.wait_for(|&n| n >= 1)).await.expect("leader spawned").unwrap();

        let follower = launch("waiter", CancellationToken::new());
        mixdog_rt::time::timeout(Duration::from_secs(5), async {
            loop {
                let mut entered = std::pin::pin!(snapshots.wait_entered.notified());
                entered.as_mut().enable();
                if snapshots.waiters.load(Ordering::SeqCst) >= 1 {
                    break;
                }
                entered.await;
            }
        })
        .await
        .expect("follower joined single-flight");

        leader_cancel.cancel();
        assert!(leader.await.unwrap().is_none(), "cancelled leader returns None");
        mixdog_rt::time::timeout(Duration::from_secs(5), spawn_rx.wait_for(|&n| n >= 2)).await.expect("follower retried as new leader").unwrap();
        release_tx.send(true).unwrap();
        assert!(follower.await.unwrap().is_some(), "follower must retry and succeed after leader cancellation");
        assert_eq!(mock.spawns.load(Ordering::SeqCst), 2);
    }
}
