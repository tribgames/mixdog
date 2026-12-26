//! The real `ComputerBackend`: the `computer` tool served by the resident `mixdog-computer`
//! helper (one process per backend, one JSON request per stdin line, one `@@MIXCU@@`-prefixed
//! reply line per request, the protocol the Node desktop speaks), plus the in-process screen
//! half in `computer_screen`.
//!
//! The action contract is Node's (`computer-bridge/action-schema.mjs`): the same cross-field rules, limits and recovery on a
//! timeout or cancellation (the helper is killed and `--abort-cleanup` releases any input it held). The actions served by the
//! desktop's secret store (`saved_login`) report `Unavailable` here.

mod helper;
mod pipeline;
mod reply;
mod sweep;
#[cfg(test)]
mod tests;

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicI64;
use std::sync::atomic::AtomicU32;
use std::sync::atomic::Ordering;
use std::time::Duration;

use mixdog_core_api::CoreError;
use mixdog_core_api::HostCapability;
use mixdog_core_api::HostChannel;
use mixdog_core_api::HostError;
use mixdog_core_api::domain::computer::ComputerError;
use mixdog_core_api::domain::process::ProcessManager;
use mixdog_core_api::ids::Method;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::computer_abort::RestorePoints;
use super::computer_authority;
pub use super::computer_authority::Authority;
use super::computer_budget::CommandBudget;
use super::computer_budget::InFlight;
use super::computer_budget::LiveProcesses;
use super::computer_delta::DeltaStore;
use super::computer_env;
use super::computer_frames::FrameStore;
use super::computer_history::FailureBundles;
use super::computer_history::RunLog;
use super::computer_image_output::ImageOutput;
use super::computer_io;
use super::computer_lane;
use super::computer_lane::Lane;
use super::computer_linux;
use super::computer_pixels;
use super::computer_pixels::ComputerBlobs;
use super::computer_pointer::PointerHold;
use super::computer_screen::Screen;
use super::computer_settle;
use super::computer_user_control::UserControlState;
use helper::Host;
pub use helper::revoke_launched;
pub use reply::HelperFailure;
pub(super) use reply::Pending;
pub(crate) use reply::REPORTED_CODE;
pub(crate) use reply::RESPONSE_MARKER;
pub(super) use reply::Reply;
pub use reply::bridge_unavailable;
pub(super) use reply::error_text;
use reply::host_error;
pub(super) use reply::parts_of;
pub use reply::semantic_payload;
pub(super) use reply::text_of;

/// Per-command ceiling for one helper round trip (Node `COMMAND_TIMEOUT_MS`).
pub(super) const COMMAND_TIMEOUT: Duration = Duration::from_millis(45_000);

/// Commands the desktop host serves as reads (`computerActionsWith('hostRead')`): withheld while a
/// secret field may be focused.
pub(super) const HOST_READ_ACTIONS: [&str; 14] = [
    "list_windows",
    "snapshot",
    "find",
    "clipboard_read",
    "wait",
    "window_bounds",
    "window_predicates",
    "list_apps",
    "list_history",
    "capture",
    "screenshot",
    "zoom",
    "verify",
    "wait_for_user",
];

/// How the helper is run.
#[derive(Clone, Debug)]
pub struct ComputerConfig {
    /// The `mixdog-computer` executable.
    pub binary: PathBuf,
    /// Names the helper's per-session state (held input, element refs).
    pub session_id: String,
    /// The daemon's data directory, under which the helper keeps its inactive-window ledger; `None` keeps none.
    pub data_dir: Option<PathBuf>,
    /// Pause after a background sequence step, in milliseconds.
    pub sequence_settle_ms: u64,
    /// Longest literal foreground text one call may type.
    pub max_foreground_text: usize,
}

impl ComputerConfig {
    pub fn new(binary: impl Into<PathBuf>, session_id: impl Into<String>) -> Self {
        Self { binary: binary.into(), session_id: session_id.into(), data_dir: None, sequence_settle_ms: 350, max_foreground_text: 4_000 }
    }
}

/// Whether observation-only mode is on (`desktop.computerObserveOnly`), read afresh on every call.
pub type ObserveOnly = Arc<dyn Fn() -> bool + Send + Sync>;

/// The secrets a session's replies hide, the longest first, each with the marker shown for it: every backend hides them before it cuts
/// a text, where a part of one could no longer be known.
pub type SecretsOf = Arc<dyn Fn(&str) -> Vec<(String, &'static str)> + Send + Sync>;

/// Names the `secrets` of `session` in `command`, for whoever serves it to hide.
pub(super) fn name_secrets(command: &mut Map<String, Value>, secrets: &SecretsOf, session: &str) {
    let secrets = secrets(session);
    if !secrets.is_empty() {
        command.insert("secrets".into(), json!(secrets));
    }
}

/// What the backends of one pool share: the desktop's one keyboard and pointer, the person's control of it, the live
/// observation-only setting and the pending-command budget.
#[derive(Clone)]
pub struct ComputerShared {
    pub lane: Arc<Lane>,
    pub user_control: Arc<UserControlState>,
    pub observe_only: ObserveOnly,
    pub secrets: SecretsOf,
    /// The commands pending across the sessions (4 each, 32 in all).
    pub budget: Arc<CommandBudget>,
    /// The helper processes alive across the sessions (8 at most).
    pub live: Arc<LiveProcesses>,
    /// The helper requests in flight across the sessions (32 at most).
    pub in_flight: Arc<InFlight>,
    /// The observation lists the sessions hold and the baselines their captures are compared with (`observationDeltaBySession`,
    /// `lastCaptureBySession`).
    pub delta: Arc<DeltaStore>,
    /// The pointer holds of the sessions' foreground commands; `None` where no overlay shows the agent's arrow.
    pub pointer_hold: Option<Arc<PointerHold>>,
    /// The core's blob store, which the pixels of a display are read from; `None` where none is attached, and a capture of a screen
    /// answers that it is unavailable.
    pub blobs: Option<Arc<dyn ComputerBlobs>>,
}

impl Default for ComputerShared {
    /// A lane, a control and a budget of its own, observation only off.
    fn default() -> Self {
        Self {
            lane: Arc::default(),
            user_control: Arc::default(),
            observe_only: Arc::new(|| false),
            secrets: Arc::new(|_: &str| Vec::new()),
            budget: Arc::default(),
            live: Arc::default(),
            in_flight: Arc::default(),
            delta: Arc::default(),
            pointer_hold: None,
            blobs: None,
        }
    }
}

/// The session-level commands that end work (`execution_end`, `session_release`, `session_abort`, `turn_settle`): they pass an
/// [`Authority`] that Computer Use switched off has not yet revoked, to a helper or host that is already there (they release what it
/// holds), and never start one. A revoked scope sends none of them: its cleanup is `revoke_and_stop`'s.
pub(super) fn is_lifecycle(action: &str) -> bool {
    matches!(action, "execution_end" | "session_release" | "session_abort" | "turn_settle")
}

fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// What a backend keeps of its commands under the data directory: the run history, the failure bundles and the frames
/// `image_output: "file"` moves out of the conversation.
pub(super) struct DataFiles {
    runs: RunLog,
    failures: FailureBundles,
    pub(super) images: ImageOutput,
}

impl DataFiles {
    fn under(data_dir: &Path) -> Self {
        Self { runs: RunLog::new(data_dir), failures: FailureBundles::new(data_dir), images: ImageOutput::new(data_dir) }
    }

    /// One diagnostic row of the session's failure bundle (`recordDiagnostic`).
    pub(super) fn diagnose(&self, session: &str, row: &Map<String, Value>) {
        self.failures.record(session, row);
    }

    /// A finished command's line in the run history and its row, marked with `stage`, in the failure bundle.
    fn keep(&self, session: &str, record: Map<String, Value>, stage: &str) {
        self.runs.append(session, record.clone());
        let mut row = record;
        row.insert("stage".into(), json!(stage));
        self.diagnose(session, &row);
    }
}

/// Told when this session's visible execution opens and closes: the edges of `executing`, which the
/// computer-use pill follows (`beginCommand` / `endExecution` of Node's coordinator).
pub trait ExecutionObserver: Send + Sync {
    /// An action ran with no execution open. `observe_only` is the setting that action read.
    fn began(&self, observe_only: bool);
    /// The open execution ended: `execution_end`, an abort, a release or a cancelled call.
    fn ended(&self);
    /// A helper cleanup started or finished, which the section's `cleanupState` shows.
    fn cleanup_changed(&self) {}
}

pub struct ProcessComputerBackend {
    pub(super) config: ComputerConfig,
    pub(super) manager: Arc<dyn ProcessManager>,
    host: Mutex<Option<Host>>,
    /// One request starts the helper and is written at a time; the wait leaves on the request's cancel.
    turn: mixdog_rt::Gate,
    next_id: AtomicI64,
    screen: Screen,
    desktop: Option<Arc<dyn HostChannel>>,
    /// The Linux session the preflight reads; `None` where the platform is not Linux and nothing is probed.
    pub(super) linux: Option<LinuxSession>,
    /// A typed secret's field may still hold focus: reads are refused until the next action.
    secret_focus: AtomicBool,
    /// A visible execution is open: some action ran since the last `execution_end`, abort or
    /// release (`activeComputerExecutions`, `computer-bridge/client.mjs:368`).
    executing: AtomicBool,
    /// The session reached the helper and has not been aborted or released
    /// (`hostBoundComputerSessions`, `client.mjs:367`).
    bound: AtomicBool,
    observer: Option<Arc<dyn ExecutionObserver>>,
    /// Tags the input this backend's helpers inject, so their observer tells it from the person's: one value for the resident
    /// helper, each respawn of it and its `--abort-cleanup` run (`MIXDOG_COMPUTER_INPUT_MARKER`).
    marker: u32,
    /// What the sessions share (the lane, the pause, the budget, the observation lists, the pointer holds, the blob store).
    pub(super) shared: ComputerShared,
    /// The frames this backend's captures issued, which frame-bound coordinates are mapped through.
    pub(super) frames: FrameStore,
    /// What an `--abort-cleanup` run restores the pointer and focus to.
    restore_points: Mutex<RestorePoints>,
    /// Wakes `watch_for_death`: a helper's output ended, or the backend is dropped.
    gone: Arc<tokio::sync::Notify>,
    /// Consecutive helper replies that said the input observer does not answer (`monitor_unresponsive`).
    unresponsive: AtomicU32,
    /// The `--abort-cleanup` runs this backend has going (`cleanupJobs.has(sessionId)`): the pool reclaims no session that has one.
    cleaning: Arc<std::sync::atomic::AtomicUsize>,
    /// The windows this session has been told about, which the next command names the newcomers to.
    pub(super) arrivals: computer_settle::Arrivals,
    /// The run history, failure bundles and frame files under the data directory; `None` without one.
    pub(super) files: Option<Arc<DataFiles>>,
    pub(super) io: Option<mixdog_rt::InteractiveIo>,
    /// The `capture_attempts` a failed capture's helper reply carried, kept for the run record of the command that failed
    /// (`attachCaptureAttempts`, `captureAttemptsFromError`); taken by `keep_record`.
    failed_capture_attempts: Mutex<Option<Value>>,
    /// The scope this backend acts under: checked where a command is handed to the helper or the desktop, committed by the process
    /// manager where a helper is created, named in every desktop request.
    authority: Authority,
    /// `revoke_and_stop`, run once: every caller after the first waits for the same acknowledgement.
    revocation: tokio::sync::OnceCell<bool>,
    /// Runs when the backend ends, for what tracks it elsewhere.
    on_end: Option<Box<dyn Fn() + Send + Sync>>,
}

/// The environment the Linux preflight reads, taken afresh for each action.
pub(super) struct LinuxSession {
    pub(super) env: Box<dyn Fn() -> computer_linux::Env + Send + Sync>,
    /// A readiness given in place of the probe's (a test's stand-in session), so no probe process is spawned.
    pub(super) fixed: Option<computer_linux::Readiness>,
}

impl LinuxSession {
    /// The machine this process runs on; no session on any other platform.
    #[cfg(not(test))]
    fn of_host() -> Option<Self> {
        cfg!(target_os = "linux").then(|| Self { env: Box::new(|| std::env::vars().collect()), fixed: None })
    }

    /// A test names its platform through `with_linux_session`: the host's own would silently decide whether it runs.
    #[cfg(test)]
    fn of_host() -> Option<Self> {
        None
    }
}

impl ProcessComputerBackend {
    /// Reports the execution's edges to `observer`.
    pub fn with_observer(mut self, observer: Arc<dyn ExecutionObserver>) -> Self {
        self.observer = Some(observer);
        self
    }

    /// Runs under the lane, the person's control and the observation-only setting the pool's other sessions share.
    pub fn with_shared(mut self, shared: ComputerShared) -> Self {
        self.shared = shared;
        self
    }

    /// Runs the Linux preflight against `env` whatever the platform this test runs on is. Development only (`test-support`): another
    /// crate's tests that drive a stand-in helper name their session here, where the host's own would decide whether they run.
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_linux_session(mut self, env: computer_linux::Env) -> Self {
        self.linux = Some(LinuxSession { env: Box::new(move || env.clone()), fixed: None });
        self
    }

    /// An X11 desktop with every capability ready, taken as probed: the Linux preflight runs and refuses nothing, and no probe process
    /// is started. Development only (`test-support`).
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_ready_linux_desktop(mut self) -> Self {
        let (env, ready) = computer_linux::ready_x11_desktop();
        self.linux = Some(LinuxSession { env: Box::new(move || env.clone()), fixed: Some(ready) });
        self
    }

    /// The desktop whose computer host takes the screen captures and reports the displays (`host/computer/*`). Without one a
    /// capture of a screen is refused as Node's client refuses with no bridge.
    pub fn with_desktop(mut self, desktop: Arc<dyn HostChannel>) -> Self {
        self.desktop = Some(desktop);
        self
    }

    fn close_execution(&self) -> bool {
        let was_open = self.executing.swap(false, Ordering::SeqCst);
        if was_open && let Some(observer) = &self.observer {
            observer.ended();
        }
        was_open
    }

    /// The helper runs under `manager`; it starts on the first action and restarts after a
    /// timeout or cancellation.
    #[cfg(not(test))]
    pub fn new(config: ComputerConfig, manager: Arc<dyn ProcessManager>, io: mixdog_rt::InteractiveIo) -> Self {
        Self::create(config, manager, Some(io))
    }

    #[cfg(test)]
    pub fn new(config: ComputerConfig, manager: Arc<dyn ProcessManager>) -> Self {
        Self::create(config, manager, None)
    }

    fn create(config: ComputerConfig, manager: Arc<dyn ProcessManager>, io: Option<mixdog_rt::InteractiveIo>) -> Self {
        Self {
            observer: None,
            files: config.data_dir.as_deref().map(|dir| Arc::new(DataFiles::under(dir))),
            io,
            config,
            manager,
            host: Mutex::new(None),
            turn: mixdog_rt::Gate::new(),
            next_id: AtomicI64::new(1),
            screen: Default::default(),
            desktop: None,
            linux: LinuxSession::of_host(),
            secret_focus: AtomicBool::new(false),
            executing: AtomicBool::new(false),
            bound: AtomicBool::new(false),
            marker: computer_env::new_marker(),
            shared: ComputerShared::default(),
            frames: FrameStore::default(),
            restore_points: Mutex::default(),
            gone: Arc::default(),
            unresponsive: AtomicU32::new(0),
            cleaning: Arc::default(),
            arrivals: computer_settle::Arrivals::default(),
            failed_capture_attempts: Mutex::new(None),
            authority: Authority::default(),
            revocation: tokio::sync::OnceCell::new(),
            on_end: None,
        }
    }

    /// `end` runs once the backend has ended and is dropped.
    pub fn with_end_hook(mut self, end: impl Fn() + Send + Sync + 'static) -> Self {
        self.on_end = Some(Box::new(end));
        self
    }

    /// Acts, and starts helpers, only under `authority` (one scope per backend, made by the pool).
    pub fn with_authority(mut self, authority: Authority) -> Self {
        self.authority = authority;
        self
    }

    /// The scope this backend acts under.
    pub fn authority(&self) -> &Authority {
        &self.authority
    }

    /// Keeps the attempts a failed capture reported for the run record of the command that fails with it.
    pub(super) fn note_failed_capture(&self, failure: &HelperFailure) {
        if let Some(attempts) = failure.result.as_ref().and_then(|result| result.get("capture_attempts")) {
            *locked(&self.failed_capture_attempts) = Some(attempts.clone());
        }
    }

    /// Whether the session reached the helper and still owns state there.
    pub fn is_bound(&self) -> bool {
        self.bound.load(Ordering::SeqCst)
    }

    /// Whether a visible execution is open (a turn's commands have run and it has not settled).
    pub fn is_executing(&self) -> bool {
        self.executing.load(Ordering::SeqCst)
    }

    /// Whether a cleanup of this session is running now.
    pub fn is_cleaning(&self) -> bool {
        self.cleaning.load(Ordering::SeqCst) > 0
    }

    /// Whether observation-only mode is on now.
    pub(super) fn observe_only(&self) -> bool {
        (self.shared.observe_only)()
    }

    /// Whether a resident helper is running now (nothing is started to tell).
    pub fn has_live_host(&self) -> bool {
        locked(&self.host).as_ref().is_some_and(|host| host.alive.load(Ordering::SeqCst))
    }

    /// `listAuthorizationWindows`: every window of the desktop with the process that owns it, read by the host for the authorization a
    /// harness or an embedding host sets (it names a window by this id and process). It is the host's read, not a session's: neither
    /// the launch policy nor the narrowing in force admits or filters it.
    pub async fn authorization_windows(&self) -> Result<Vec<Value>, ComputerError> {
        let mut command = Map::new();
        command.insert("action".into(), json!("list_windows"));
        let result = self.exchange_as(command, COMMAND_TIMEOUT, false, &CancellationToken::new()).await?.map_err(HelperFailure::into_error)?;
        let rows = result.get("windows").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
        Ok(rows
            .iter()
            .filter(|row| row.get("id").and_then(Value::as_str).is_some_and(|id| !id.is_empty()) && row.get("pid").is_some_and(Value::is_u64))
            .map(|row| json!({ "id": row["id"], "pid": row["pid"], "title": row.get("title").cloned().unwrap_or(Value::Null) }))
            .collect())
    }

    /// The resident helper's process id, while it is running: what the live harness checks the helper's own process by.
    pub fn helper_pid(&self) -> Option<u32> {
        locked(&self.host).as_ref().filter(|host| host.alive.load(Ordering::SeqCst)).map(|host| host.pid)
    }

    /// Stops the helper; a fresh `--abort-cleanup` process releases the input it held. True once the cleanup confirmed (exit 0),
    /// after which the session owns no state in the helper.
    pub async fn abort_session(&self) -> bool {
        self.close_execution();
        self.shared.lane.forget(&self.config.session_id);
        self.arrivals.forget();
        self.frames.forget_delivered();
        self.shared.delta.forget_session(&self.config.session_id);
        self.recover_cleanup().await
    }

    /// A cleanup the helper could not confirm hands the desktop to the user (`lifecycle-abort.ts:unconfirmedCleanup`); returns
    /// `confirmed`.
    pub(super) fn pause_unless(&self, confirmed: bool) -> bool {
        if !confirmed {
            self.shared.user_control.cleanup_unconfirmed(&self.config.session_id);
            // The user's hold of the desktop began: the pointer holds end without a release, the helpers restore the cursor.
            if let Some(hold) = &self.shared.pointer_hold {
                hold.paused();
            }
        }
        confirmed
    }

    /// `recoverLatchedCleanup` for this session: the helper is stopped and the cleanup run again; true when it confirmed.
    pub(super) async fn recover_cleanup(&self) -> bool {
        let confirmed = self.retire().await;
        if confirmed {
            self.bound.store(false, Ordering::SeqCst);
            self.shared.user_control.cleanup_confirmed(&self.config.session_id);
        }
        self.pause_unless(confirmed)
    }

    /// Ends the open execution at a turn's settlement: held keys and buttons go up while the helper and its element refs stay warm.
    /// A release the helper cannot confirm ends the session instead. False when no execution was open or the fallback abort did not
    /// confirm.
    pub async fn end_execution(&self) -> bool {
        if !self.close_execution() {
            return false;
        }
        if !self.has_live_host() {
            // A helper that died on its own may have held input: its session is cleaned up from a fresh process, and one
            // that does not confirm ends the session as on a live helper (`session-lifecycle.ts` `confirmed === false`).
            return if self.recover_dead_host().await { true } else { self.abort_session().await };
        }
        let _lane = self.shared.lane.enter(computer_lane::Kind::Release, &CancellationToken::new()).await.ok();
        let mut command = Map::new();
        command.insert("action".into(), json!("release_held_input"));
        let released = self.call(command, &CancellationToken::new()).await;
        // The turn is over: a held pointer is the user's again at once.
        if let Some(hold) = &self.shared.pointer_hold {
            hold.turn_ended(&self.config.session_id).await;
        }
        match released {
            Ok(_) => true,
            Err(_) => self.abort_session().await,
        }
    }

    /// `session_release` (`releaseComputerSession`, `lifecycle-abort.ts:releaseComputerSession`):
    /// a live helper first drops the session's refs, restores its focus and lets go of held input
    /// (`release_session`), then the session is aborted whatever that answered.
    pub async fn release_session(&self) -> bool {
        let _lane = self.shared.lane.enter(computer_lane::Kind::Release, &CancellationToken::new()).await.ok();
        let mut released = true;
        // Only the last session using the desktop restores its focus, from the windows the earlier ones held
        // (`restoreSessionDesktop`); an earlier one hands the windows it held on.
        let leaving = self.shared.lane.leave(&self.config.session_id);
        if self.has_live_host() {
            let mut command = Map::new();
            command.insert("action".into(), json!("release_session"));
            command.insert("restore_focus".into(), json!(leaving.last));
            command.insert("handed_window_ids".into(), json!(leaving.handed));
            let reply = self.call(command, &CancellationToken::new()).await;
            released = reply.is_ok();
            if let (false, Ok(reply)) = (leaving.last, &reply) {
                let held = reply.get("held_window_ids").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str);
                self.shared.lane.hand_over(held.map(str::to_owned));
            }
        }
        self.abort_session().await && released
    }

    /// The desktop that serves the computer host's reads, or Node's refusal when none does (`client.mjs` `BRIDGE_UNAVAILABLE_MESSAGE`).
    /// The channel is the pool's scoped one (`ScopedDesktop`): every request of capture, zoom, lease and feedback names this backend's
    /// scope, and none is sent or answered once it is revoked.
    pub(super) fn desktop(&self) -> Result<&Arc<dyn HostChannel>, ComputerError> {
        self.authority.check()?;
        match &self.desktop {
            Some(desktop) if desktop.serves(HostCapability::Computer) => Ok(desktop),
            _ => Err(bridge_unavailable()),
        }
    }

    /// One `host/computer/*` request to the desktop's computer host. The host's refusal is the text Node's client gives for a bridge
    /// reply of `{ ok: false, error }`; a request that outlives the client's timeout is `computer bridge timed out`.
    pub(super) async fn ask_desktop(&self, method: &'static str, params: Value, cancel: &CancellationToken) -> Result<Value, ComputerError> {
        let desktop = self.desktop()?;
        match desktop.request_scoped(HostCapability::Computer, Method(method), params, cancel).await {
            Ok(value) => Ok(value),
            Err(_) if cancel.is_cancelled() => Err(ComputerError::Cancelled),
            Err(HostError::Rpc { message, .. }) => Err(host_error(&message)),
            Err(HostError::Core(CoreError::CapabilityUnavailable { detail, .. })) if &*detail == "timedOut" => {
                Err(ComputerError::Failed { code: REPORTED_CODE.into(), message: "Error: computer bridge timed out".into() })
            }
            Err(HostError::Core(_)) => Err(bridge_unavailable()),
        }
    }
}
