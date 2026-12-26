//! The helper process: its start, the requests written to it and the replies read back, its revocation, and the
//! `--abort-cleanup` runs that release what it held when it stops.

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::Instant;

use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::common::EventSource;
use mixdog_core_api::domain::computer::ComputerError;
use mixdog_core_api::domain::process::CommandSpec;
use mixdog_core_api::domain::process::EnvSpec;
use mixdog_core_api::domain::process::OutputMode;
use mixdog_core_api::domain::process::OutputStream;
use mixdog_core_api::domain::process::ProcessError;
use mixdog_core_api::domain::process::ProcessEvent;
use mixdog_core_api::domain::process::ProcessManager;
use mixdog_core_api::domain::process::ProcessOwner;
use mixdog_core_api::domain::process::SpawnRequest;
use mixdog_protocol::ProcessHandle;
use mixdog_rt::Scope;
use mixdog_rt::Scoped;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;
use tokio::sync::oneshot;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use super::Authority;
use super::COMMAND_TIMEOUT;
use super::HelperFailure;
use super::Pending;
use super::ProcessComputerBackend;
use super::RESPONSE_MARKER;
use super::Reply;
use super::bridge_unavailable;
use super::computer_env;
use super::is_lifecycle;
use super::locked;
use super::reply::HOST_EXITED_TEXT;
use super::reply::LineSplitter;
use super::reply::Waiter;
use super::reply::envelope;
use super::reply::host_exited;
use super::reply::leading_id;
use super::sweep::RECEIPT_FILE_ENV;
use super::sweep::receipt_path;
use crate::desktop::computer_abort;
use crate::desktop::computer_authority::RevocationReport;
use crate::desktop::computer_budget::LiveProcess;
use crate::desktop::computer_budget::Tally;
use crate::desktop::computer_command::text;
use crate::desktop::computer_env::EnvInputs;
use crate::desktop::computer_feedback;
use crate::desktop::computer_internal_windows;
use crate::desktop::computer_lease;
use crate::desktop::computer_policy;
use crate::desktop::computer_settle;

/// The helper-start failure in Node's words, which ride the bridge reply as is: ENOENT, EACCES, EAGAIN, EMFILE and ENFILE read
/// `computer host failed to start: spawn <path> <CODE>`, a refusal followed by the OS error; any other code reads `spawn <CODE>`.
/// Windows error 193 is libuv's EFTYPE, any other unnamed OS code UNKNOWN. `None` for a refusal that is not an OS spawn failure (a
/// full queue, the process limit).
pub(super) fn node_spawn_message(binary: &Path, error: &ProcessError) -> Option<String> {
    let path = binary.display();
    match error {
        ProcessError::ProgramNotFound { .. } => Some(format!("computer host failed to start: spawn {path} ENOENT")),
        ProcessError::PermissionDenied { os_code, .. } => {
            Some(format!("computer host failed to start: {}", mixdog_scm::exec::spawn_message(&path.to_string(), "EACCES", *os_code)))
        }
        ProcessError::Io { os_code } => {
            let code = if cfg!(windows) && *os_code == Some(193) { "EFTYPE" } else { "UNKNOWN" };
            Some(format!("spawn {code}"))
        }
        _ => None,
    }
}

const MAX_REQUEST_BYTES: usize = 256 * 1024;
const MAX_RESPONSE_BYTES: usize = 32 * 1024 * 1024;

/// Process handles are unique per manager, and one manager can serve several backends.
static NEXT_HANDLE: AtomicU64 = AtomicU64::new(1);

/// The line on a helper's stdin that revokes its scope (read by its input thread, never behind the running command), and the line on its
/// stdout that acknowledges it.
const REVOKE_LINE: &[u8] = b"@@MIXDOG_REVOKE@@\n";
const REVOKED_MARKER: &str = "@@MIXDOG_REVOKED@@";

async fn revoke_process(manager: Arc<dyn ProcessManager>, handle: ProcessHandle, authority: Authority, acknowledged: oneshot::Sender<()>) -> bool {
    let mut acknowledged = Some(acknowledged);
    let subscribed = match manager.subscribe_holding(&handle, Some(0)) {
        Err(ProcessError::ReplayUnavailable { oldest }) => manager.subscribe_holding(&handle, Some(oldest)),
        other => other,
    };
    // A process the manager no longer knows is gone, and nothing confirms what it released.
    let Ok(mut events) = subscribed else {
        helper_ended(&authority, &handle, false);
        return false;
    };
    // The revocation, then the end of the input: an idle helper waits on its next request line, and the end of the input is what ends
    // its loop, so that it releases what it holds and exits.
    if manager.write_stdin_whole(&handle, REVOKE_LINE.to_vec()).await.is_err() || manager.close_stdin(&handle).is_err() {
        let _ = manager.kill(&handle);
    }
    let mut lines = LineSplitter::default();
    while let Some(event) = events.next().await {
        match event {
            ProcessEvent::Output { stream: OutputStream::Stdout, bytes, .. } => {
                for line in lines.push(&bytes).0 {
                    let Some(report) = line.strip_prefix(REVOKED_MARKER) else { continue };
                    authority.record_revocation(&helper_executor(&handle), RevocationReport::from_line(report));
                    if let Some(acknowledged) = acknowledged.take() {
                        let _ = acknowledged.send(());
                    }
                }
            }
            ProcessEvent::Output { .. } => {}
            ProcessEvent::Exited { exit, .. } => {
                let clean = exit.killed.is_none() && matches!(exit.status, mixdog_core_api::domain::process::ExitStatus::Code(0));
                helper_ended(&authority, &handle, clean);
                return clean;
            }
        }
    }
    helper_ended(&authority, &handle, false);
    false
}

/// A helper's final report once it is gone: nothing of it can admit any more (admission closed), and its cleanup is what its last
/// report said only when that was complete and it exited 0; any other end (no report, a pending one, a crash, a kill, a lost
/// process) is unconfirmed. Kept on the scope like its other reports, so a wait for the cleanup to settle wakes on it.
pub(super) fn helper_ended(authority: &Authority, handle: &ProcessHandle, clean: bool) {
    use super::computer_authority::RevocationCleanup;
    let executor = helper_executor(handle);
    let last = authority.revocation_reports().into_iter().find(|(name, _)| *name == executor).map(|(_, report)| report);
    let mut last = last.unwrap_or_else(|| RevocationReport::from_json(&Value::Null));
    last.admission_closed = true;
    if !(clean && last.cleanup == RevocationCleanup::Complete) {
        last.cleanup = RevocationCleanup::Unconfirmed;
    }
    authority.record_revocation(&executor, last);
}

/// Revokes all helper processes created under the revoked `authority` at once. Once every one acknowledged or exited: true when each
/// closed its admission (one that exited without a report has none left), false when one acknowledged without stating it.
/// `cleaning` counts those not yet exited; `released` is told, as each exits, whether it released what it held. No deadline.
pub async fn revoke_launched(
    manager: Arc<dyn ProcessManager>,
    authority: &Authority,
    cleaning: Arc<std::sync::atomic::AtomicUsize>,
    released: Arc<dyn Fn(bool) + Send + Sync>,
) -> bool {
    let mut acknowledgements = Vec::new();
    for handle in authority.launched() {
        let (acknowledged, acknowledgement) = oneshot::channel();
        acknowledgements.push(acknowledgement);
        let (manager, released, tally, authority) = (manager.clone(), released.clone(), Tally::up(&cleaning), authority.clone());
        tokio::spawn(async move {
            let confirmed = revoke_process(manager, handle, authority, acknowledged).await;
            drop(tally);
            released(confirmed);
        });
    }
    // An error is the sender gone: the process exited, which confirms as an acknowledgement does.
    let _ = futures::future::join_all(acknowledgements).await;
    let reports = authority.revocation_reports();
    authority.launched().iter().all(|handle| {
        let executor = helper_executor(handle);
        reports.iter().find(|(name, _)| *name == executor).is_none_or(|(_, report)| report.closure_confirmed())
    })
}

/// The name a helper's revocation report is kept under on its scope.
pub(super) fn helper_executor(handle: &ProcessHandle) -> String {
    format!("helper {handle}")
}

/// How long one `--abort-cleanup` run may take (`ABORT_CLEANUP_TIMEOUT_MS`, `host/lifecycle-abort.ts:21`).
pub(super) const ABORT_CLEANUP_TIME_LIMIT: Duration = Duration::from_millis(7_000);

#[allow(clippy::disallowed_methods, reason = "Only called from the awaited resident InteractiveIo filesystem job")]
fn create_ledger_folder(folder: &Path) {
    let _ = std::fs::create_dir_all(folder);
}

/// Replies in a row reporting `monitor_unresponsive` after which the helper is replaced.
pub(super) const UNRESPONSIVE_LIMIT: u32 = 3;

/// Marks the host gone and fails every request still waiting on it.
fn fail_waiters(pending: &Pending, alive: &AtomicBool) {
    alive.store(false, Ordering::SeqCst);
    let orphans: Vec<Waiter> = locked(pending).drain().map(|(_, waiter)| waiter).collect();
    for waiter in orphans {
        waiter(Err(HelperFailure { text: HOST_EXITED_TEXT.into(), result: None }));
    }
}

/// Runs a process to its exit; true when it exited with code 0 (the cleanup's confirmation).
pub(super) async fn run_to_exit(manager: &dyn ProcessManager, request: SpawnRequest) -> bool {
    let handle = request.handle.clone();
    if manager.spawn(request).await.is_err() {
        return false;
    }
    let Ok(mut events) = manager.subscribe(&handle, Some(0)) else { return false };
    while let Some(event) = events.next().await {
        if let ProcessEvent::Exited { exit, .. } = event {
            return matches!(exit.status, mixdog_core_api::domain::process::ExitStatus::Code(0));
        }
    }
    false
}

pub(super) struct Host {
    handle: ProcessHandle,
    /// The helper's operating-system process id (what the spawn answered).
    pub(super) pid: u32,
    pub(super) pending: Pending,
    pub(super) alive: Arc<AtomicBool>,
    /// Turns true once the process has exited and `pump` has failed its waiters.
    exited: watch::Receiver<bool>,
}

impl Host {
    /// Kills the helper and waits for its exit, so a cleanup run that follows starts after it.
    async fn stop(mut self, manager: &dyn ProcessManager) {
        let _ = manager.kill(&self.handle);
        let _ = self.exited.wait_for(|exited| *exited).await.is_ok();
    }
}

/// Where the helper's output lines go: replies to the requests they answer, foreground-lease asks to the relay (which
/// answers on stdin outside the turn gate), pointer progress to the desktop's overlay.
pub(super) struct Readers {
    pub(super) pending: Pending,
    pub(super) relay: computer_lease::Relay,
    pub(super) pointer: computer_feedback::Pointer,
    /// Told once the helper's output has ended and its waiters are failed (`ProcessComputerBackend::watch_for_death`).
    pub(super) gone: Arc<tokio::sync::Notify>,
    /// The helper counts as a live process until its output has ended.
    pub(super) live: Option<LiveProcess>,
}

/// Hands one output line to its reader; any other line is the helper's own noise.
fn deliver(readers: &Readers, line: &str) {
    if let Some(body) = line.strip_prefix(computer_lease::LINE_MARKER) {
        readers.relay.on_line(body);
        return;
    }
    if let Some(body) = line.strip_prefix(computer_feedback::LINE_MARKER) {
        readers.pointer.on_line(body);
        return;
    }
    let Some(body) = line.strip_prefix(RESPONSE_MARKER) else { return };
    let (id, outcome) = if body.len() > MAX_RESPONSE_BYTES {
        // Too large to trust or parse; the id is still the number after `"id":`.
        let text = "computer_response_too_large: worker output exceeded byte limit".to_owned();
        (leading_id(body), Err(HelperFailure { text, result: None }))
    } else {
        match serde_json::from_str::<Value>(body) {
            Ok(value) => (value.get("id").and_then(Value::as_i64), envelope(value)),
            Err(_) => return,
        }
    };
    let waiter = id.and_then(|id| locked(&readers.pending).remove(&id));
    // What the desktop's lease owner did for the action joins the helper's own account (`worker-pool.ts`); a failed reply
    // drops them.
    let facts = id.and_then(|id| readers.relay.take_facts(id));
    let outcome = match (outcome, facts) {
        (Ok(mut result), Some(facts)) => {
            let mut lock = result.get("foreground_lock").and_then(Value::as_object).cloned().unwrap_or_default();
            lock.insert("host".into(), facts);
            result.insert("foreground_lock".into(), Value::Object(lock));
            Ok(result)
        }
        (outcome, _) => outcome,
    };
    if let Some(waiter) = waiter {
        waiter(outcome);
    }
}

/// Reads the helper's output events until it exits.
pub(super) async fn pump(mut events: Box<dyn EventSource<ProcessEvent>>, mut readers: Readers, alive: Arc<AtomicBool>, exited: watch::Sender<bool>) {
    let mut lines = LineSplitter::default();
    let mut reading = true;
    while let Some(event) = events.next().await {
        match event {
            ProcessEvent::Output { stream: OutputStream::Stdout, bytes, .. } if reading => {
                let (complete, broken) = lines.push(&bytes);
                for line in complete {
                    deliver(&readers, &line);
                }
                if broken {
                    // Past a line that is not text the output is not trusted; keep draining the
                    // pipe until the process is gone.
                    reading = false;
                    fail_waiters(&readers.pending, &alive);
                }
            }
            ProcessEvent::Output { .. } => {}
            ProcessEvent::Exited { .. } => {
                if let Some(line) = reading.then(|| lines.finish()).flatten() {
                    deliver(&readers, &line);
                }
                break;
            }
        }
    }
    fail_waiters(&readers.pending, &alive);
    // Gone before anything that waited for the exit looks at the count.
    drop(readers.live.take());
    let _ = exited.send(true);
    readers.gone.notify_one();
}

impl ProcessComputerBackend {
    /// Cleans up after a helper that exits by itself as soon as that is seen. Runs under the turn and only takes a helper still
    /// marked dead, so a newer live helper is left alone. Ends with the backend.
    pub fn watch_for_death(self: &Arc<Self>) {
        // Outside a runtime nothing could run the cleanup; the next command or the end of the execution does it.
        let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
        let backend = Arc::downgrade(self);
        let gone = self.gone.clone();
        runtime.spawn(async move {
            loop {
                gone.notified().await;
                let Some(backend) = backend.upgrade() else { break };
                let confirmed = backend.recover_dead_host().await;
                backend.pause_unless(confirmed);
            }
        });
        // The short watch for the windows that open after an action runs between its commands (`windowArrivals.watch`); ends with the backend.
        let backend = Arc::downgrade(self);
        let wake = self.arrivals.wake.clone();
        runtime.spawn(async move {
            loop {
                wake.notified().await;
                let Some(backend) = backend.upgrade() else { break };
                computer_settle::watch_once(&backend).await;
            }
        });
    }

    /// A run of the helper with `args`; it reads requests from stdin when `stdin_piped`. `abort` is the recovery env of an
    /// `--abort-cleanup` run.
    pub(super) fn request(&self, args: Vec<String>, stdin_piped: bool, abort: Vec<(String, String)>) -> Result<SpawnRequest, ComputerError> {
        let ledger = self.config.data_dir.as_deref().map(|dir| computer_env::ledger_path(dir, &self.config.session_id, self.marker));
        self.request_for(args, stdin_piped, abort, self.marker, ledger)
    }

    /// `request` for a run with its own input `marker` and `ledger` (a sweep of the ledgers a dead core left).
    pub(super) fn request_for(
        &self,
        args: Vec<String>,
        stdin_piped: bool,
        abort: Vec<(String, String)>,
        marker: u32,
        ledger_path: Option<PathBuf>,
    ) -> Result<SpawnRequest, ComputerError> {
        let cwd = std::env::current_dir()
            .ok()
            .and_then(AbsPath::new)
            .ok_or_else(|| ComputerError::Unavailable { reason: "computer_backend_unavailable: the working directory is unreadable".into() })?;
        let receipt = ledger_path.as_deref().map(receipt_path);
        let mut set = computer_env::helper_env(&EnvInputs {
            sequence_settle_ms: self.config.sequence_settle_ms,
            max_foreground_text: self.config.max_foreground_text,
            marker,
            ledger_path,
            host_lock_offered: computer_lease::owner_available(self.desktop.as_ref()),
            abort,
        });
        if let Some(receipt) = receipt {
            set.push((RECEIPT_FILE_ENV.to_owned(), receipt.to_string_lossy().into_owned()));
        }
        Ok(SpawnRequest {
            handle: ProcessHandle(format!("computer-{}-{}", std::process::id(), NEXT_HANDLE.fetch_add(1, Ordering::SeqCst))),
            command: CommandSpec::Argv { program: self.config.binary.to_string_lossy().into_owned(), args },
            cwd,
            env: EnvSpec { inherit: true, set, remove: Vec::new() },
            pty: None,
            stdin_piped,
            output: OutputMode::Separate,
            // Created only while this backend's scope holds, and found by its revocation (the manager's launch commit).
            owner: ProcessOwner::ComputerHelper { scope: Some(self.authority.launch_scope()) },
            // A cleanup run is bounded as Node's (`lifecycle-abort.ts` `ABORT_CLEANUP_TIMEOUT_MS`): a hung one is killed and
            // reads as unconfirmed, and never holds the turn or a sweep.
            time_limit: (!stdin_piped).then_some(ABORT_CLEANUP_TIME_LIMIT),
            no_child_processes: false,
        })
    }

    /// The resident helper, which reads requests from stdin. The ledger's folder is made first (`newPath` in
    /// `worker-ledgers.ts`): the helper opens the ledger without creating folders, and holds nothing it cannot record.
    async fn resident(&self, bounds: Option<(String, String)>) -> Result<SpawnRequest, ComputerError> {
        if let Some(folder) = self.config.data_dir.as_deref().map(computer_env::ledger_folder) {
            let _ = super::computer_io::run(self.io, move || create_ledger_folder(&folder)).await;
        }
        self.request(Vec::new(), true, bounds.into_iter().collect())
    }

    /// `desktopBoundsEnvironment`: where a Linux compositor cannot report its outputs the helper's input device spans the displays
    /// the desktop reports. None elsewhere, and where the desktop does not answer.
    async fn desktop_bounds(&self) -> Option<(String, String)> {
        self.linux.as_ref()?;
        let desktop = self.desktop().ok()?;
        let displays = super::computer_pixels::read_displays(desktop.as_ref(), &CancellationToken::new()).await.ok()?;
        computer_env::desktop_bounds_env(&displays)
    }

    /// `--abort-cleanup`: a fresh process that releases what the helper held and restores the session's restore points.
    fn cleanup(&self) -> Result<SpawnRequest, ComputerError> {
        let abort = computer_abort::env(&locked(&self.restore_points));
        self.request(vec!["--abort-cleanup".to_owned()], false, abort)
    }

    async fn spawn(&self) -> Result<Host, ComputerError> {
        // The first look, before the preparation (the ledger sweep, the desktop's bounds) is awaited. It does not bind: the binding check
        // is the process manager's launch commit, taken at the creation itself, so a revocation during the preparation, or while the
        // launch waits in the manager's queue, starts nothing.
        self.authority.check()?;
        let unavailable = |error: String| ComputerError::Unavailable {
            reason: format!("computer_backend_unavailable: cannot start {}: {error}", self.config.binary.display()),
        };
        self.sweep_leftover_ledgers().await;
        // A new process is refused while the cap of live ones is reached (`assertComputerWorkerCapacity`, `worker-pool.ts:182`).
        self.shared.live.assert_room()?;
        let request = self.resident(self.desktop_bounds().await).await?;
        let handle = request.handle.clone();
        let live = self.shared.live.hold();
        let spawned = self.manager.spawn(request).await.map_err(|error| match (&error, node_spawn_message(&self.config.binary, &error)) {
            (ProcessError::Revoked, _) => bridge_unavailable(),
            (_, Some(text)) => ComputerError::Unavailable { reason: text },
            (_, None) => unavailable(format!("{error:?}")),
        })?;
        let events = match self.manager.subscribe_holding(&handle, Some(0)) {
            Ok(events) => events,
            Err(error) => {
                let _ = self.manager.kill(&handle);
                return Err(unavailable(format!("{error:?}")));
            }
        };
        let pending: Pending = Arc::default();
        let alive = Arc::new(AtomicBool::new(true));
        let (done, exited) = watch::channel(false);
        let readers = Readers {
            pending: pending.clone(),
            relay: computer_lease::Relay::new(self.manager.clone(), handle.clone(), pending.clone(), self.desktop.clone()),
            pointer: computer_feedback::Pointer::new(self.desktop.clone(), &self.config.session_id),
            gone: self.gone.clone(),
            live: Some(live),
        };
        tokio::spawn(pump(events, readers, alive.clone(), done));
        Ok(Host { handle, pid: spawned.pid, pending, alive, exited })
    }

    /// Writes one request and returns the channel its reply arrives on.
    pub(super) async fn send(&self, mut command: Map<String, Value>, cancel: &CancellationToken) -> Result<oneshot::Receiver<Reply>, ComputerError> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        command.insert("id".into(), json!(id));
        command.entry("session_id").or_insert_with(|| json!(self.config.session_id));
        // The elevation field belongs to the Windows helper alone; the Linux and macOS requests carry what Node sent, which always
        // names pointer_feedback (false on a read).
        let windows_helper = self.linux.is_none() && !cfg!(target_os = "macos");
        computer_policy::decorate(&mut command, self.observe_only(), windows_helper);
        if windows_helper {
            computer_feedback::decorate(&mut command, self.desktop.as_ref());
        } else {
            computer_feedback::mark(&mut command, self.desktop.as_ref());
        }
        let lifecycle = is_lifecycle(text(&command, "action"));
        let secrets = (self.shared.secrets)(&self.config.session_id);
        if !secrets.is_empty() {
            command.insert("secrets".into(), json!(secrets));
        }
        let line = Value::Object(command).to_string();
        if line.len() > MAX_REQUEST_BYTES {
            return Err(ComputerError::InvalidInput { reason: "computer request exceeds byte limit; no input was dispatched".into() });
        }
        let (reply, receive) = oneshot::channel();
        let _turn = self.turn.enter(cancel).await.map_err(|_| ComputerError::Cancelled)?;
        // The switch may have gone off, or this backend been revoked, while the request waited for the lane or the turn.
        self.admitted(lifecycle)?;
        // The pool's in-flight cap counts dispatched requests, not ones still waiting for the turn, and refuses before a helper
        // is even started (`worker-pool.ts:270`).
        let slot = self.shared.in_flight.begin()?;
        let live = locked(&self.host).as_ref().filter(|host| host.alive.load(Ordering::SeqCst)).map(|host| (host.handle.clone(), host.pending.clone()));
        let (handle, pending) = match live {
            Some(live) => live,
            None => {
                let dead = locked(&self.host).take();
                if let Some(dead) = dead {
                    dead.stop(&*self.manager).await;
                    // It exited on its own, maybe holding input: released before a new helper starts.
                    self.run_cleanup().await;
                }
                let host = self.spawn().await?;
                let live = (host.handle.clone(), host.pending.clone());
                *locked(&self.host) = Some(host);
                live
            }
        };
        // Last look before the request leaves: a start that took time may have outlived the switch. The helper enforces the
        // revocation itself at each primitive, so a request that leaves just before it commits nothing after it.
        self.admitted(lifecycle)?;
        locked(&pending).insert(
            id,
            Box::new(move |outcome| {
                drop(slot);
                drop(reply.send(outcome));
            }),
        );
        let mut bytes = line.into_bytes();
        bytes.push(b'\n');
        if let Err(error) = self.manager.write_stdin(&handle, bytes).await {
            locked(&pending).remove(&id);
            let broken = locked(&self.host).take();
            if let Some(broken) = broken {
                broken.stop(&*self.manager).await;
                self.run_cleanup().await;
            }
            return Err(ComputerError::Failed {
                code: "computer_host_write_failed".into(),
                message: format!("the computer host did not take the request: {error:?}"),
            });
        }
        Ok(receive)
    }

    /// Whether a command may still be handed over: a lifecycle command while the scope is not revoked (it releases what a live helper
    /// holds, Computer Use switched off or not), any other while the scope is open.
    fn admitted(&self, lifecycle: bool) -> Result<(), ComputerError> {
        if lifecycle { if self.authority.is_revoked() { Err(bridge_unavailable()) } else { Ok(()) } } else { self.authority.check() }
    }

    /// Revokes the scope and every helper process created under it; each lets go of the input it holds and exits, and nothing is
    /// started, no cleanup process included. True once every process acknowledged or exited; one that does not answer keeps this
    /// waiting. A teardown a process did not confirm is recorded as an unconfirmed cleanup.
    pub async fn revoke_and_stop(&self) -> bool {
        *self.revocation.get_or_init(|| self.stop_revoked()).await
    }

    async fn stop_revoked(&self) -> bool {
        self.authority.revoke();
        self.close_execution();
        self.bound.store(false, Ordering::SeqCst);
        let (control, session) = (self.shared.user_control.clone(), self.config.session_id.clone());
        let (hold, observer) = (self.shared.pointer_hold.clone(), self.observer.clone());
        self.cleanup_changed();
        // What a helper did not release stays recorded as the session's unconfirmed cleanup.
        revoke_launched(
            self.manager.clone(),
            &self.authority,
            self.cleaning.clone(),
            Arc::new(move |released: bool| {
                if !released {
                    control.cleanup_unconfirmed(&session);
                    if let Some(hold) = &hold {
                        hold.paused();
                    }
                }
                if let Some(observer) = &observer {
                    observer.cleanup_changed();
                }
            }),
        )
        .await
    }

    /// Stops the helper and releases whatever input it held, from a fresh process. True when that
    /// cleanup confirmed. A revoked scope starts no cleanup process: its helpers are stopped by `revoke_and_stop`.
    pub(in crate::desktop) async fn retire(&self) -> bool {
        if self.authority.is_revoked() {
            return self.revoke_and_stop().await;
        }
        // Under the turn: a request that found no helper cannot start a new one under this marker and ledger while the
        // cleanup still runs.
        let _turn = self.turn.enter(&CancellationToken::new()).await;
        if self.authority.is_revoked() {
            return self.revoke_and_stop().await;
        }
        let host = locked(&self.host).take();
        if let Some(host) = host {
            host.stop(&*self.manager).await;
        }
        self.run_cleanup().await
    }

    /// One `--abort-cleanup` run with this session's restore points and ledger; true when it exited 0.
    async fn run_cleanup(&self) -> bool {
        if self.authority.is_revoked() {
            return self.revoke_and_stop().await;
        }
        let confirmed = {
            let (_job, _live) = (Tally::up(&self.cleaning), self.shared.live.hold());
            self.cleanup_changed();
            match self.cleanup() {
                Ok(request) => run_to_exit(&*self.manager, request).await,
                Err(_) => false,
            }
        };
        self.cleanup_changed();
        // Revoked while it was being started or ran: the run was refused or stopped, and the revocation's own stop answers instead.
        if !confirmed && self.authority.is_revoked() {
            return self.revoke_and_stop().await;
        }
        confirmed
    }

    /// Tells the observer that the cleanup state moved, between two command events.
    fn cleanup_changed(&self) {
        if let Some(observer) = &self.observer {
            observer.cleanup_changed();
        }
    }

    /// A helper that exited by itself is stopped and cleaned up as a timeout's is. True when there was none or the cleanup
    /// confirmed. A live helper (a newer one) is left alone.
    pub(super) async fn recover_dead_host(&self) -> bool {
        let _turn = self.turn.enter(&CancellationToken::new()).await;
        let dead = {
            let mut slot = locked(&self.host);
            if slot.as_ref().is_some_and(|host| !host.alive.load(Ordering::SeqCst)) { slot.take() } else { None }
        };
        let Some(dead) = dead else { return true };
        dead.stop(&*self.manager).await;
        self.run_cleanup().await
    }

    /// Counts the replies that report the input observer unresponsive; true at the `UNRESPONSIVE_LIMIT`th in a row. A reply that
    /// reports it ready starts the count again, one that says nothing of it leaves it.
    pub(super) fn observer_stuck(&self, reply: &Reply) -> bool {
        let named = |result: &Map<String, Value>| {
            if result.get("observer_ready") == Some(&Value::Bool(true)) {
                Some(false)
            } else {
                (result.get("observer_reason").and_then(Value::as_str) == Some("monitor_unresponsive")).then_some(true)
            }
        };
        let state = match reply {
            Ok(result) => named(result),
            // Only the text of an observation lost to the monitor: "original observation is unavailable (monitor_unresponsive)"
            // is also what a healthy helper says of a frame from before a respawn (another generation's observer).
            Err(failure) => {
                failure.result.as_ref().and_then(named).or_else(|| failure.text.contains("input observation lost (monitor_unresponsive)").then_some(true))
            }
        };
        match state {
            Some(true) => {
                if self.unresponsive.fetch_add(1, Ordering::SeqCst) + 1 >= UNRESPONSIVE_LIMIT {
                    self.unresponsive.store(0, Ordering::SeqCst);
                    return true;
                }
                false
            }
            Some(false) => {
                self.unresponsive.store(0, Ordering::SeqCst);
                false
            }
            None => false,
        }
    }

    /// One helper round trip within `COMMAND_TIMEOUT`.
    pub(in crate::desktop) async fn call(&self, command: Map<String, Value>, cancel: &CancellationToken) -> Result<Map<String, Value>, ComputerError> {
        self.call_with(command, COMMAND_TIMEOUT, cancel).await
    }

    /// One helper round trip within `timeout`; the helper's own failure is the tool's error.
    pub(in crate::desktop) async fn call_with(
        &self,
        command: Map<String, Value>,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<Map<String, Value>, ComputerError> {
        self.exchange(command, timeout, cancel).await?.map_err(HelperFailure::into_error)
    }

    /// One helper round trip within `timeout`: its result, or its failure with the result it carried. Every reply passes the
    /// restore points, and a window list comes back without Mixdog's own windows.
    pub(in crate::desktop) async fn exchange(
        &self,
        command: Map<String, Value>,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<Reply, ComputerError> {
        self.exchange_as(command, timeout, true, cancel).await
    }

    /// `exchange`; `narrowed` says whether a window list comes back as only the windows a restricted session may see (the host's own
    /// read of the windows, for the authorization, is not a session's).
    pub(super) async fn exchange_as(
        &self,
        command: Map<String, Value>,
        timeout: Duration,
        narrowed: bool,
        cancel: &CancellationToken,
    ) -> Result<Reply, ComputerError> {
        if cancel.is_cancelled() {
            return Err(ComputerError::Cancelled);
        }
        let lists_windows = matches!(text(&command, "action"), "list_windows" | "window_snapshot");
        let list_limit =
            (text(&command, "action") == "list_windows").then(|| command.get("limit").and_then(Value::as_u64).filter(|&n| n > 0).map(|n| n as usize)).flatten();
        let receive = self.send(command, cancel).await?;
        let mut reply = self.wait_reply(receive, timeout, cancel).await?;
        let carried = match &reply {
            Ok(result) => Some(result),
            Err(failure) => failure.result.as_ref(),
        };
        if let Some(result) = carried {
            locked(&self.restore_points).observe(result);
        }
        // The observer's hook thread is not restarted by the helper: one that keeps not answering is replaced.
        if self.observer_stuck(&reply) {
            let confirmed = self.retire().await;
            self.pause_unless(confirmed);
        }
        if lists_windows && let Ok(result) = &mut reply {
            computer_internal_windows::filter(self, result, cancel).await;
            if narrowed {
                computer_policy::narrow_window_list(&self.config.session_id, result);
            }
            if let Some(limit) = list_limit {
                apply_window_list_limit(result, limit);
            }
        }
        Ok(reply)
    }

    /// The reply of a sent command, within `timeout` and the request's cancel. Either one ending the wait retires the helper:
    /// a command it may still be running holds input.
    pub(super) async fn wait_reply(&self, receive: oneshot::Receiver<Reply>, timeout: Duration, cancel: &CancellationToken) -> Result<Reply, ComputerError> {
        let scope = Scope::new().cancel(cancel).deadline(Some(Instant::now() + timeout));
        match scope.run(receive).await {
            Scoped::Cancelled => {
                // Node aborts the session when a call is cancelled (`client.mjs:113,407`).
                self.abort_session().await;
                Err(ComputerError::Cancelled)
            }
            // The command keeps its own error, as the worker's retire rejects it in Node (`worker-requests.ts:157`); the hold an
            // unconfirmed cleanup leaves refuses the next command.
            Scoped::DeadlineExceeded => {
                let confirmed = self.retire().await;
                self.pause_unless(confirmed);
                Err(ComputerError::Failed {
                    code: "computer_command_timeout".into(),
                    message: format!("computer_command_timeout: command exceeded {}ms; the input host was restarted", timeout.as_millis()),
                })
            }
            Scoped::Done(Err(_)) => {
                let confirmed = self.recover_dead_host().await;
                self.pause_unless(confirmed);
                Err(host_exited())
            }
            Scoped::Done(Ok(reply)) => {
                if matches!(&reply, Err(failure) if failure.result.is_none() && failure.text == HOST_EXITED_TEXT) {
                    let confirmed = self.recover_dead_host().await;
                    self.pause_unless(confirmed);
                }
                Ok(reply)
            }
        }
    }
}

impl Drop for ProcessComputerBackend {
    fn drop(&mut self) {
        if let Some(end) = &self.on_end {
            end();
        }
        // Ends watch_for_death's tasks.
        self.gone.notify_one();
        self.arrivals.wake.notify_one();
        // A revoked scope's helpers are stopped by its revocation, which lets them release their input; nothing is started here.
        if self.authority.is_revoked() {
            return;
        }
        let held = locked(&self.host).take();
        let Some(host) = held else { return };
        let manager = self.manager.clone();
        let cleanup = self.cleanup().ok();
        // A drop cannot await: the stop and the cleanup run on the runtime, if there is one.
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => {
                runtime.spawn(async move {
                    host.stop(&*manager).await;
                    if let Some(request) = cleanup {
                        run_to_exit(&*manager, request).await;
                    }
                });
            }
            Err(_) => {
                let _ = manager.kill(&host.handle);
            }
        }
    }
}

fn apply_window_list_limit(result: &mut Map<String, Value>, limit: usize) {
    let Some(Value::Array(windows)) = result.get_mut("windows") else { return };
    if windows.len() <= limit {
        return;
    }
    windows.truncate(limit);
    let visible: std::collections::HashSet<String> = windows
        .iter()
        .filter_map(|window| window.get("id").and_then(Value::as_str))
        .map(computer_internal_windows::normalized)
        .filter(|id| !id.is_empty())
        .collect();
    if let Some(Value::String(listed)) = result.get_mut("text") {
        *listed = computer_internal_windows::list_text(listed, &visible);
    }
}
