//! Every answer comes within the waits of [`JudgeTiming`]: a model that is not installed or being
//! installed, a load failure, a run error, a busy queue, a missed deadline and a worker that dies all
//! answer a skip, which leaves the turn at its default effort and the step at the effort in force.
//!
//! The model load, its warm-up and every inference run on the judge's own thread ([`JudgeWorker`]),
//! one judgment at a time per model instance, never behind the shared CPU lanes; the model lives in a
//! host process of its own ([`host`](crate::effort_judge::host)). It loads at the first judgment of a
//! turn and is unloaded after [`KEEP_WARM`] without a judgment (never under a request, a load or a
//! turn's lease: [`EffortJudgeModel::hold_warm`]); the first turn after such an unload waits for the
//! reload ([`RELOAD_WAIT`]). A failed load is remembered until the model is installed or repaired.
//!
//! The first judged step of the instance refreshes a model that is not the current release in the
//! background; a failed load verifies the files against the manifest once and fetches only the
//! damaged ones.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use tokio::sync::oneshot;

use async_trait::async_trait;
use mixdog_agent::step_effort::{StepEffortJudge, StepInput, StepResult};
use mixdog_rt::{CpuBulk, Gate, InteractiveIo, JudgeThread, LaneTokens, TaskClass};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::effort_judge::claim::{Files, Unowned};
use crate::effort_judge::error::JudgeError;
use crate::effort_judge::external::ExternalOutcome;
use crate::effort_judge::host::{HostClient, HostLaunch};
use crate::effort_judge::input::{TurnInput, clip_turn};
use crate::effort_judge::install::{self, Manifest};
use crate::effort_judge::ladder::StepLadder;
use crate::effort_judge::model::{JudgeModel, ModelConfig, available, available_on, steps_in};
use crate::effort_judge::worker::{Alarm, JudgeWorker, Seat, Stopper, TickerAlarm, deadline};
use crate::model_install::{InstallError, ProgressSink};
use crate::tool_state::{JudgeStatus, StateTick};

/// The loaded model as the judge's thread runs it: the ONNX model; tests load a scripted stand-in.
pub(crate) trait Resident: Send + Sync {
    fn probs(&self, input: &StepInput) -> Result<Vec<f64>, JudgeError>;
    fn turn_probs(&self, input: &TurnInput) -> Result<Vec<f64>, JudgeError>;
    /// Ends the inference running on the judge's thread, from another thread.
    fn stopper(&self) -> Stopper;
}

impl Resident for JudgeModel {
    fn probs(&self, input: &StepInput) -> Result<Vec<f64>, JudgeError> {
        JudgeModel::probs(self, input)
    }

    fn turn_probs(&self, input: &TurnInput) -> Result<Vec<f64>, JudgeError> {
        JudgeModel::turn_probs(self, input)
    }

    fn stopper(&self) -> Stopper {
        JudgeModel::stopper(self)
    }
}

/// What is judged: `judgeTurn({ request, prev, prevRequest })` or `judgeTurn({ step })`.
enum Ask {
    Turn(TurnInput),
    Step(StepInput),
}

/// `EMBED_KEEP_WARM_MS` (`embedding-idle-lease.mjs`): how long the model stays loaded without a
/// judgment, and how long a turn's lease holds it. Node's was six minutes; five here: the model is 245 MB resident.
pub const KEEP_WARM: Duration = Duration::from_secs(5 * 60);

/// `RELOAD_WAIT_MS` (`judge-client.mjs`): a turn waits this long (at least the cold wait) for a model
/// that has loaded before and was unloaded, so a session with a turn every few minutes is judged.
pub const RELOAD_WAIT: Duration = Duration::from_secs(10);

/// What the idle unload goes by.
#[derive(Default)]
struct Idle {
    /// Bumped by every use: a ring acts only if it holds the latest value (Node's `touchIdle`).
    epoch: AtomicU64,
    /// Leases held ([`EffortJudgeModel::hold_warm`]) that have not run out.
    leases: AtomicUsize,
    /// The newest thread unloaded for being idle: a request that finds it so retries on a fresh load.
    retired: AtomicU64,
    /// The model has loaded in this process (Node's `loadedDirs`): its next load is a reload.
    loaded_before: AtomicBool,
}

/// How an attempt to judge ended without an answer.
enum Stop {
    /// The thread was unloaded for being idle while the request waited for it.
    Retry,
    Fail(JudgeError),
}

impl From<JudgeError> for Stop {
    fn from(error: JudgeError) -> Self {
        Self::Fail(error)
    }
}

/// The model's host process, started and loaded.
fn start_host(config: &ModelConfig, launch: Option<&HostLaunch>, runtime: &tokio::runtime::Handle, alarm: &dyn Alarm) -> Result<Arc<dyn Resident>, JudgeError> {
    let launch = match launch {
        Some(launch) => launch.clone(),
        None => HostLaunch::of(config)?,
    };
    HostClient::start(&launch, runtime, alarm).map(|client| Arc::new(client) as Arc<dyn Resident>)
}

/// The model's load: the generation of the judge thread holding it, or the remembered failure.
type Loaded = Option<Result<u64, JudgeError>>;

/// The model a judge thread holds.
fn resident(seat: &Seat) -> Result<&Arc<dyn Resident>, JudgeError> {
    seat.model.as_ref().ok_or_else(|| JudgeError::Worker("no model on the effort judge thread".to_owned()))
}

fn locked<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A load that tests run on the judge's thread instead of the ONNX model's.
#[cfg(test)]
pub(crate) type Script = Arc<dyn Fn() -> Result<Arc<dyn Resident>, JudgeError> + Send + Sync>;

/// The executors a judge uses.
#[derive(Clone, Copy, Debug)]
pub struct JudgeLanes {
    /// Installs, repairs and their hash checks: Node runs these off its judge worker too.
    pub bulk: CpuBulk,
    /// Whether the model is installed and trained on steps: byte-bounded reads a judgment answers
    /// from before it waits for the model (Node reads them inline).
    pub read: InteractiveIo,
    /// The judge's own thread: the model load, its warm-up and every judgment.
    pub thread: JudgeThread,
}

impl JudgeLanes {
    pub fn of(tokens: &LaneTokens) -> Self {
        Self { bulk: tokens.cpu_bulk, read: tokens.interactive_io, thread: tokens.judge_thread }
    }
}

const EXITED: &str = "effort judge exited";
const FAILURE_PREFIX: &str = "effort judge load failed: ";

/// Node's judge-client waits (`judge-client.mjs` at `bb8c5e3b7`), the same for a turn and a step:
///
/// | wait | Node | when it runs out |
/// |---|---|---|
/// | queue: behind the judgment the worker runs | `QUEUE_WAIT_MS` 1 s (`:40`, raced at `:365`) | `busy` (`:371`); the judgment leaves the queue unsent. Any number wait. |
/// | answer: from when the judgment is sent | `WARM_TIMEOUT_MS` 500 ms (`:38`, armed at `:181`) | `timeout`; the judgment keeps the queue until the worker answers |
/// | watchdog: the sent judgment's worker | `STUCK_MS` 10 s (`:43`, armed at `:182`; [`worker::STUCK`](crate::effort_judge::worker::STUCK)) | the worker is ended; its waiters answer `effort judge exited` (`:161`) |
/// | cold: a model still loading | `COLD_WAIT_MS` 3 s (`:49`, waited at `:351`) | `warming`, or `load-error: …` after a failed load (`:352`) |
///
/// Every skip leaves the effort as it was: the turn records `skipped` and applies nothing
/// (`ask-turn-auto-effort.mjs:143-145`; the core's `auto_effort.rs` `JudgeAnswer::Skipped`), and a
/// step stays at the effort in force (`step-auto-effort.mjs:160-162`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JudgeTiming {
    /// `WARM_TIMEOUT_MS`: an answer's deadline, from when it is sent to the model.
    pub warm: Duration,
    /// `QUEUE_WAIT_MS`: how long a turn waits for its place behind earlier judgments.
    pub queue: Duration,
    /// `COLD_WAIT_MS`: how long a turn waits for a model that is still loading.
    pub cold: Duration,
    /// `LOAD_RETRY_MS`: after a failed load the model is not retried for this long.
    pub retry: Duration,
}

impl JudgeTiming {
    /// Node's values, with `MIXDOG_EFFORT_JUDGE_TIMEOUT_MS` and `MIXDOG_EFFORT_JUDGE_COLD_WAIT_MS`
    /// taken when `Number(value) > 0`.
    pub fn from_env(env: &dyn Fn(&str) -> Option<String>) -> Self {
        let positive = |name: &str, default: u64| {
            let n = env(name).map_or(f64::NAN, |v| mixdog_js::string_to_number(&v));
            if n > 0.0 { Duration::try_from_secs_f64(n / 1000.0).unwrap_or(Duration::from_millis(default)) } else { Duration::from_millis(default) }
        };
        Self {
            warm: positive("MIXDOG_EFFORT_JUDGE_TIMEOUT_MS", 500),
            queue: Duration::from_millis(1000),
            cold: positive("MIXDOG_EFFORT_JUDGE_COLD_WAIT_MS", 3000),
            retry: Duration::from_secs(60),
        }
    }
}

impl Default for JudgeTiming {
    /// Node's values with neither variable set.
    fn default() -> Self {
        Self::from_env(&|_| None)
    }
}

/// `judgeTurn`'s answer.
#[derive(Clone, Debug, PartialEq)]
pub enum TurnVerdict {
    Probs { probs: Vec<f64>, ms: u64 },
    Skipped(String),
}

impl TurnVerdict {
    fn skipped(why: impl Into<String>) -> Self {
        Self::Skipped(why.into())
    }
}

fn raw_load_message(error: &str) -> &str {
    error.strip_prefix(FAILURE_PREFIX).unwrap_or(error)
}

/// The `skipped` text for a failure: a load error carries the loader's own message.
fn skip_reason(error: &JudgeError) -> String {
    match error {
        JudgeError::Load(message) => format!("load-error: {message}"),
        JudgeError::NotInstalled(_) => "model-missing".to_owned(),
        JudgeError::Installing => "installing".to_owned(),
        JudgeError::Unsupported => "unsupported".to_owned(),
        JudgeError::Worker(_) | JudgeError::Cancelled => EXITED.to_owned(),
        JudgeError::Busy => "busy".to_owned(),
        JudgeError::Warming => "warming".to_owned(),
        JudgeError::Timeout => "timeout".to_owned(),
        JudgeError::Run(message) => message.clone(),
        JudgeError::StepsUnsupported => "step-unsupported".to_owned(),
    }
}

/// What the host chooses about a judge model.
#[derive(Clone)]
pub struct JudgeOptions {
    /// How long the model stays loaded without a judgment, and how long a turn's lease holds it:
    /// the one setting of the idle unload, [`KEEP_WARM`] unless a host chooses otherwise. It runs on
    /// the judge's clock.
    pub keep_warm: Duration,
    /// Bumped whenever `status()` changes.
    pub tick: StateTick,
    /// The release to install; the bundled manifest when absent.
    pub manifest: Option<Manifest>,
    /// Byte progress of installs the judge starts itself.
    pub progress: Option<ProgressSink>,
    /// The waits of a step's judgment ([`EffortJudgeModel::probs`]); a turn passes its own.
    pub timing: JudgeTiming,
    /// The host process the model loads in, for tests that start a real one.
    #[cfg(test)]
    pub(crate) host: Option<HostLaunch>,
}

impl Default for JudgeOptions {
    fn default() -> Self {
        Self {
            keep_warm: KEEP_WARM,
            tick: StateTick::default(),
            manifest: None,
            progress: None,
            timing: JudgeTiming::default(),
            #[cfg(test)]
            host: None,
        }
    }
}

/// The resident model and its serialised access. Shared by every run.
pub struct EffortJudgeModel {
    config: ModelConfig,
    lanes: JudgeLanes,
    worker: JudgeWorker,
    manifest: Manifest,
    progress: Option<ProgressSink>,
    /// One load or judgment at a time, in arrival order (Node's `queueTail`): waiting happens here,
    /// not on a lane thread or in the thread's queue. A judgment holds it until its thread answers or
    /// is let go, whether or not its caller still waits.
    turn: Gate,
    /// Where the model is loaded (or its remembered load failure). Held for a few instructions only,
    /// never across an await; the `turn` gate orders the loads and judgments that change it. A model
    /// on a thread no longer taking jobs is no model. Readable without the turn gate.
    model: std::sync::Mutex<Loaded>,
    /// The waits of a step's judgment.
    timing: JudgeTiming,
    /// The clock of every wait: cold, queue, answer and the watchdog's.
    alarm: Arc<dyn Alarm>,
    /// Who is replacing the files (judgments then answer at once). Every install, refresh and repair owns them
    /// through its claim; the automatic ones only if no install started since they were decided.
    files: Files,
    last_error: std::sync::Mutex<String>,
    /// When the remembered load failure happened (`lastLoadErrorAt`).
    failed_at: std::sync::Mutex<Option<std::time::Instant>>,
    tick: StateTick,
    refresh_checked: AtomicBool,
    repair_started: AtomicBool,
    /// How the last judgment by a judge other than this model went.
    external: ExternalOutcome,
    /// `calibration.json`'s `steps`, read on first ask.
    steps: std::sync::OnceLock<bool>,
    /// Ends the model's loads and waits.
    cancel: CancellationToken,
    /// Ends the installs, refreshes and repairs running now; [`Self::stop_installs`] puts a new one in its place.
    installs: std::sync::Mutex<CancellationToken>,
    idle: Idle,
    /// [`JudgeOptions::keep_warm`].
    keep_warm: Duration,
    #[cfg(test)]
    script: Option<Script>,
    #[cfg(test)]
    host: Option<HostLaunch>,
    #[cfg(test)]
    holds: std::sync::Mutex<std::collections::HashMap<HoldAt, Held>>,
}

/// Where tests hold the judge.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum HoldAt {
    /// A judgment has seen no install in progress and has not yet asked for the refresh.
    RefreshDecided,
    /// The refresh has found the model out of date and has not yet claimed the files.
    Refresh,
    /// The repair after a load failure has started and has not yet looked at the files.
    Repair,
    /// An install has released the files and has not yet returned.
    Released,
}

/// The judge's side of a [`Hold`].
#[cfg(test)]
struct Held {
    reached: oneshot::Sender<()>,
    release: oneshot::Receiver<()>,
    ended: oneshot::Sender<Result<(), InstallError>>,
}

/// The judge held at a [`HoldAt`], for tests: `reached` once it waits, `release` lets it go, `ended` has the outcome
/// of a held refresh or repair.
#[cfg(test)]
pub(crate) struct Hold {
    pub(crate) reached: oneshot::Receiver<()>,
    pub(crate) release: oneshot::Sender<()>,
    pub(crate) ended: oneshot::Receiver<Result<(), InstallError>>,
}

impl EffortJudgeModel {
    pub fn new(config: ModelConfig, lanes: JudgeLanes) -> Result<Arc<Self>, InstallError> {
        Self::with_options(config, lanes, JudgeOptions::default())
    }

    pub fn with_options(config: ModelConfig, lanes: JudgeLanes, options: JudgeOptions) -> Result<Arc<Self>, InstallError> {
        Self::create(config, lanes, options, Arc::new(TickerAlarm)).map(Arc::new)
    }

    /// A judge whose loads run `script` on its thread instead of loading the ONNX model, its steps
    /// given waits no healthy judgment comes near.
    #[cfg(test)]
    pub(crate) fn scripted(config: ModelConfig, lanes: JudgeLanes, script: Script) -> Arc<Self> {
        let patient = Duration::from_secs(60);
        let timing = JudgeTiming { warm: patient, queue: patient, cold: patient, retry: patient };
        Self::scripted_on(config, lanes, script, Arc::new(TickerAlarm), JudgeOptions { timing, ..JudgeOptions::default() })
    }

    /// [`Self::scripted`] with every wait on `alarm`.
    #[cfg(test)]
    pub(crate) fn scripted_on(config: ModelConfig, lanes: JudgeLanes, script: Script, alarm: Arc<dyn Alarm>, options: JudgeOptions) -> Arc<Self> {
        let mut judge = Self::create(config, lanes, options, alarm).expect("the bundled manifest");
        judge.script = Some(script);
        Arc::new(judge)
    }

    /// A judge whose model loads in a real host process started as `launch`.
    #[cfg(test)]
    pub(crate) fn hosted(config: ModelConfig, lanes: JudgeLanes, launch: HostLaunch) -> Arc<Self> {
        Self::hosted_on(config, lanes, launch, Arc::new(TickerAlarm))
    }

    /// [`Self::hosted`] with every wait on `alarm`.
    #[cfg(test)]
    pub(crate) fn hosted_on(config: ModelConfig, lanes: JudgeLanes, launch: HostLaunch, alarm: Arc<dyn Alarm>) -> Arc<Self> {
        Self::hosted_for(config, lanes, launch, alarm, KEEP_WARM, StateTick::default())
    }

    /// [`Self::hosted_on`] with the idle period `keep_warm`, its state changes told on `tick`.
    #[cfg(test)]
    pub(crate) fn hosted_for(
        config: ModelConfig,
        lanes: JudgeLanes,
        launch: HostLaunch,
        alarm: Arc<dyn Alarm>,
        keep_warm: Duration,
        tick: StateTick,
    ) -> Arc<Self> {
        let options = JudgeOptions { host: Some(launch), keep_warm, tick, ..JudgeOptions::default() };
        Arc::new(Self::create(config, lanes, options, alarm).expect("the bundled manifest"))
    }

    /// The latest use the idle ring goes by, for tests.
    #[cfg(test)]
    pub(crate) fn idle_epoch(&self) -> u64 {
        self.idle.epoch.load(Ordering::Acquire)
    }

    /// Holds the turn gate as a judgment does, for tests.
    #[cfg(test)]
    pub(crate) async fn hold_turn(&self) -> mixdog_rt::GateGuard {
        self.turn.enter(&self.cancel).await.expect("the gate is free to enter")
    }

    /// The judge's threads, for tests.
    #[cfg(test)]
    pub(crate) fn worker(&self) -> &JudgeWorker {
        &self.worker
    }

    /// Holds the judge the next time it comes to `at`, for tests.
    #[cfg(test)]
    pub(crate) fn hold(&self, at: HoldAt) -> Hold {
        let (reached_tx, reached) = oneshot::channel();
        let (release, release_rx) = oneshot::channel();
        let (ended_tx, ended) = oneshot::channel();
        self.holds.lock().expect("the holds").insert(at, Held { reached: reached_tx, release: release_rx, ended: ended_tx });
        Hold { reached, release, ended }
    }

    /// Waits at `at` if a test holds the judge there; answers where the outcome goes.
    #[cfg(test)]
    async fn held(&self, at: HoldAt) -> Option<oneshot::Sender<Result<(), InstallError>>> {
        let held = self.holds.lock().expect("the holds").remove(&at);
        let Held { reached, release, ended } = held?;
        let _ = reached.send(());
        drop(release.await);
        Some(ended)
    }

    fn create(config: ModelConfig, lanes: JudgeLanes, options: JudgeOptions, alarm: Arc<dyn Alarm>) -> Result<Self, InstallError> {
        let manifest = match options.manifest {
            Some(manifest) => manifest,
            None => Manifest::bundled()?,
        };
        Ok(Self {
            config,
            lanes,
            worker: JudgeWorker::new(lanes.thread, options.tick.clone(), alarm.clone()),
            manifest,
            progress: options.progress,
            turn: Gate::new(),
            model: std::sync::Mutex::new(None),
            timing: options.timing,
            alarm,
            files: Files::new(options.tick.clone()),
            last_error: std::sync::Mutex::new(String::new()),
            failed_at: std::sync::Mutex::new(None),
            external: ExternalOutcome::new(options.tick.clone()),
            tick: options.tick,
            refresh_checked: AtomicBool::new(false),
            repair_started: AtomicBool::new(false),
            steps: std::sync::OnceLock::new(),
            cancel: CancellationToken::new(),
            installs: std::sync::Mutex::default(),
            idle: Idle::default(),
            keep_warm: options.keep_warm,
            #[cfg(test)]
            script: None,
            #[cfg(test)]
            host: options.host,
            #[cfg(test)]
            holds: std::sync::Mutex::default(),
        })
    }

    pub fn config(&self) -> &ModelConfig {
        &self.config
    }

    pub fn external(&self) -> &ExternalOutcome {
        &self.external
    }

    /// `effortJudgeInstalling()`.
    pub fn is_installing(&self) -> bool {
        self.files.unowned().is_none()
    }

    /// `effortJudgeAvailable()`: the platform has a binding, the files hold
    /// data and, for a release install, it is stamped.
    pub fn is_available(&self) -> bool {
        self.config.runtime_supported() && available(&self.config)
    }

    /// `effortJudgeReady()`: the model is loaded on the thread taking jobs.
    pub fn is_ready(&self) -> bool {
        matches!(self.loaded(), Some(Ok(_)))
    }

    /// The load as it stands for the thread taking jobs: a model on a thread given up (stuck, shut
    /// down) or stalled is none, as Node's `ready` falls with its worker.
    fn loaded(&self) -> Loaded {
        let state = self.model_state().clone();
        match state {
            Some(Ok(generation)) if self.worker.generation() != Some(generation) => None,
            other => other,
        }
    }

    /// `effortJudgeLastError()`: empty when the model loaded or never failed.
    pub fn last_error(&self) -> String {
        locked(&self.last_error).clone()
    }

    fn set_load_state(&self, error: String) {
        *locked(&self.failed_at) = (!error.is_empty()).then(std::time::Instant::now);
        *locked(&self.last_error) = error;
        self.tick.bump();
    }

    /// `effortJudgeInfo()`: what the settings card shows. The installed model
    /// names its backbone in `calibration.json`; older packs predate the field.
    #[allow(clippy::disallowed_methods, reason = "a lane-job body: the host's info reader runs `status` as a read-lane job")]
    pub fn info(&self) -> Value {
        let model_bytes = std::fs::metadata(self.config.dir.join("model.onnx")).map_or(0, |m| m.len());
        let backbone = std::fs::read(self.config.dir.join("calibration.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .and_then(|json| json["backbone"].as_str().filter(|s| !s.is_empty()).map(str::to_owned))
            .unwrap_or_else(|| "EmbeddingGemma 2 (18 layers)".to_owned());
        json!({
            "model": backbone,
            "quantization": "4-bit",
            "engine": "ONNX Runtime",
            "device": "CPU",
            "modelBytes": model_bytes,
            "ready": self.is_ready(),
        })
    }

    /// `effortJudgeSupportsSteps()`: whether the installed model was trained on
    /// tool-result steps (`steps: 1` in `calibration.json`). Like Node, it is
    /// read once per instance; a lane refusal is not remembered.
    pub async fn supports_steps(&self) -> bool {
        if let Some(steps) = self.steps.get() {
            return *steps;
        }
        let Ok(steps) = steps_in(self.lanes.read, &self.config.dir).await else { return false };
        *self.steps.get_or_init(|| steps)
    }

    pub fn status(&self) -> JudgeStatus {
        JudgeStatus {
            available: self.is_available(),
            installing: self.is_installing(),
            ready: self.is_ready(),
            last_error: self.last_error(),
            info: self.info(),
        }
    }

    fn model_state(&self) -> std::sync::MutexGuard<'_, Loaded> {
        locked(&self.model)
    }

    /// The thread taking jobs is let go and the model with it. Nothing waits for the thread: its
    /// waiters answer "effort judge exited" now, its running inference is stopped, and it drops its
    /// model on itself once its job returns (the session's drop joins its intra-op threads, which no
    /// async worker may wait for).
    fn let_go(&self) {
        // In this order: a load that answers in between sees the leave and stores nothing.
        self.worker.leave();
        self.model_state().take();
    }

    /// Lets thread `generation` go and forgets its model, if it is still the one taking jobs.
    fn let_go_thread(&self, generation: u64) {
        self.worker.retire(generation);
        let mut state = self.model_state();
        if matches!(*state, Some(Ok(g)) if g == generation) {
            *state = None;
        }
    }

    /// Renews the keep-warm lease for [`KEEP_WARM`]: the turn is about to judge, and the model is
    /// not unloaded under it (Node's `holdEffortJudgeWarm`).
    pub fn hold_warm(self: &Arc<Self>) {
        self.idle.leases.fetch_add(1, Ordering::AcqRel);
        let this = Arc::downgrade(self);
        self.alarm.after(
            self.keep_warm,
            Box::new(move || {
                if let Some(this) = this.upgrade() {
                    this.idle.leases.fetch_sub(1, Ordering::AcqRel);
                }
            }),
        );
    }

    /// Whether a lease still holds the model loaded.
    pub fn is_held_warm(&self) -> bool {
        self.idle.leases.load(Ordering::Acquire) > 0
    }

    /// The model was used: it is looked at again after [`KEEP_WARM`] (Node's `touchIdle`).
    fn touch_idle(self: &Arc<Self>) {
        let epoch = self.idle.epoch.fetch_add(1, Ordering::AcqRel) + 1;
        let this = Arc::downgrade(self);
        self.alarm.after(
            self.keep_warm,
            Box::new(move || {
                if let Some(this) = this.upgrade() {
                    this.idle_rang(epoch);
                }
            }),
        );
    }

    /// The idle ring of use `epoch`. A lease, a load in progress or a request (the turn gate is held
    /// or waited for) keeps the model: it is looked at again later, never unloaded under work.
    pub(crate) fn idle_rang(self: &Arc<Self>, epoch: u64) {
        if self.idle.epoch.load(Ordering::Acquire) != epoch {
            return;
        }
        let Some(generation) = self.worker.generation() else { return };
        if self.is_held_warm() || self.turn.is_busy() {
            self.touch_idle();
            return;
        }
        self.unload_idle(generation);
    }

    /// Unloads thread `generation` for being idle. Noted before the thread goes, so a request that
    /// finds it gone knows why and asks again, on a fresh load.
    pub(crate) fn unload_idle(&self, generation: u64) {
        self.idle.retired.fetch_max(generation, Ordering::AcqRel);
        self.let_go_thread(generation);
        self.tick.bump();
    }

    /// The load job: the host process with the model in it, started and waited for on the judge's
    /// thread, which keeps the client. Answers that thread's generation.
    fn load_job(&self) -> impl FnOnce(&mut Seat) -> Result<u64, JudgeError> + Send + 'static {
        let config = self.config.clone();
        let runtime = tokio::runtime::Handle::current();
        let alarm = self.alarm.clone();
        #[cfg(test)]
        let (script, host) = (self.script.clone(), self.host.clone());
        move |seat| {
            #[cfg(test)]
            let loaded = match script {
                Some(script) => script(),
                None => start_host(&config, host.as_ref(), &runtime, &*alarm),
            };
            #[cfg(not(test))]
            let loaded = start_host(&config, None, &runtime, &*alarm);
            seat.model = Some(loaded?);
            Ok(seat.generation)
        }
    }

    /// Loads the model unless the thread taking jobs has it (or it failed); callers hold the `turn`
    /// gate. Answers the generation of the thread holding it. Only a load failure is remembered;
    /// not-installed and a thread that cannot take the job are not. A load
    /// answered after the judge let its thread go stores nothing.
    async fn ensure_loaded(self: &Arc<Self>) -> Result<u64, JudgeError> {
        if let Some(outcome) = self.loaded() {
            return outcome;
        }
        let left = self.worker.left();
        let outcome = match self.worker.load(self.load_job()).await {
            Ok((_, outcome)) => outcome,
            Err(error @ JudgeError::Load(_)) => Err(error),
            Err(error) => return Err(error),
        };
        // A host that never became ready was killed at its limit: no failure to back off from, the
        // next judgment starts a new one.
        if matches!(outcome, Err(JudgeError::NotInstalled(_) | JudgeError::Worker(_))) {
            return outcome;
        }
        let mut state = self.model_state();
        if self.worker.left() != left {
            return Err(JudgeError::Worker(EXITED.to_owned()));
        }
        match &outcome {
            Ok(_) => self.set_load_state(String::new()),
            Err(error) => self.set_load_state(error.to_string()),
        }
        self.idle.loaded_before.store(outcome.is_ok(), Ordering::Release);
        *state = Some(outcome.clone());
        drop(state);
        if outcome.is_ok() {
            self.touch_idle();
        }
        outcome
    }

    /// Calibrated probabilities over the four levels for one step: Node's `judgeTurn({ step })`,
    /// with this judge's waits.
    pub async fn probs(self: &Arc<Self>, input: StepInput) -> Result<Vec<f64>, JudgeError> {
        self.ask(Ask::Step(input), self.timing).await.map(|(probs, _)| probs)
    }

    /// `judgeTurn`: the turn's calibrated probabilities, or why the judge cannot answer in time.
    pub async fn judge_turn(self: &Arc<Self>, input: TurnInput, timing: JudgeTiming) -> TurnVerdict {
        match self.ask(Ask::Turn(input), timing).await {
            Ok((probs, ms)) => TurnVerdict::Probs { probs, ms },
            Err(error) => TurnVerdict::skipped(skip_reason(&error)),
        }
    }

    /// The probabilities and the milliseconds from sending, or why the judge cannot answer in time.
    /// A request that finds its thread unloaded for being idle is asked again from the start, and so
    /// answered by a fresh load.
    async fn ask(self: &Arc<Self>, ask: Ask, timing: JudgeTiming) -> Result<(Vec<f64>, u64), JudgeError> {
        let ask = Arc::new(ask);
        loop {
            match self.ask_once(&ask, timing).await {
                Ok(answer) => return Ok(answer),
                Err(Stop::Fail(error)) => return Err(error),
                Err(Stop::Retry) => {}
            }
        }
    }

    async fn ask_once(self: &Arc<Self>, ask: &Arc<Ask>, timing: JudgeTiming) -> Result<(Vec<f64>, u64), Stop> {
        self.admit().await?;
        let unloaded_before = self.idle.retired.load(Ordering::Acquire);
        self.await_ready(timing).await?;
        self.judge_resident(ask, timing, unloaded_before).await
    }

    async fn admit(self: &Arc<Self>) -> Result<(), Stop> {
        if !self.config.runtime_supported() {
            return Err(JudgeError::Unsupported.into());
        }
        // One read: it refuses the judgment during an install, and the refresh asked for below owns the files only if
        // no install starts after it.
        let Some(decided) = self.files.unowned() else { return Err(JudgeError::Installing.into()) };
        #[cfg(test)]
        drop(self.held(HoldAt::RefreshDecided).await);
        self.refresh_once(decided);
        match available_on(self.lanes.read, &self.config).await {
            Ok(true) => {}
            Ok(false) => return Err(JudgeError::NotInstalled(self.config.dir.display().to_string()).into()),
            Err(error) => return Err(JudgeError::Run(error.to_string()).into()),
        }
        Ok(())
    }

    async fn await_ready(self: &Arc<Self>, timing: JudgeTiming) -> Result<(), Stop> {
        if !self.is_ready() {
            if let Some(why) = self.recent_load_failure(timing.retry) {
                return Err(JudgeError::Load(why).into());
            }
            // A model that has loaded before and was unloaded for being idle is waited for longer.
            let wait = if self.idle.loaded_before.load(Ordering::Acquire) { timing.cold.max(RELOAD_WAIT) } else { timing.cold };
            self.touch_idle();
            let cold = deadline(&*self.alarm, wait);
            let (done_tx, done_rx) = oneshot::channel();
            let this = self.clone();
            // A load outlives the cold wait that gave up on it (a big model takes longer than that);
            // only the judge's own shutdown ends it.
            let load_cancel = self.cancel.clone();
            mixdog_rt::spawn("services.effort-judge.turn-load", TaskClass::Work, async move {
                drop(done_tx.send(this.load_for_turn(timing.retry, &load_cancel).await));
            });
            let loaded = tokio::select! {
                biased;
                loaded = done_rx => Some(loaded),
                () = cold => None,
            };
            match loaded {
                Some(Ok(Ok(()))) => {}
                Some(Ok(Err(error @ (JudgeError::NotInstalled(_) | JudgeError::Installing | JudgeError::Unsupported)))) => return Err(error.into()),
                // The wait ran out, the load failed or the worker was ended.
                _ => {
                    let why = self.last_error();
                    return Err(if why.is_empty() { JudgeError::Warming } else { JudgeError::Load(raw_load_message(&why).to_owned()) }.into());
                }
            }
        } else {
            self.touch_idle();
        }
        Ok(())
    }

    async fn judge_resident(self: &Arc<Self>, ask: &Arc<Ask>, timing: JudgeTiming, unloaded_before: u64) -> Result<(Vec<f64>, u64), Stop> {
        let exited = || {
            if self.idle.retired.load(Ordering::Acquire) > unloaded_before { Stop::Retry } else { Stop::Fail(JudgeError::Worker(EXITED.to_owned())) }
        };
        let Some(Ok(target)) = self.loaded() else { return Err(exited()) };
        let queue = deadline(&*self.alarm, timing.queue);
        // The place in the queue is taken on the first poll, in arrival order; a judgment that is
        // still waiting when the queue wait runs out leaves the queue unsent.
        let entered = tokio::select! {
            biased;
            entered = self.turn.enter(&self.cancel) => entered,
            () = queue => return Err(JudgeError::Busy.into()),
        };
        let Ok(turn) = entered else { return Err(JudgeError::Worker(EXITED.to_owned()).into()) };
        // A thread let go while the judgment waited.
        if !matches!(self.loaded(), Some(Ok(generation)) if generation == target) {
            return Err(exited());
        }
        let warm = deadline(&*self.alarm, timing.warm);
        let began = std::time::Instant::now();
        let (result_tx, result_rx) = oneshot::channel();
        let this = self.clone();
        let asked = ask.clone();
        let job = move |seat: &mut Seat| match &*asked {
            Ask::Turn(input) => resident(seat)?.turn_probs(&clip_turn(input)),
            Ask::Step(input) => resident(seat)?.probs(input),
        };
        // Sent, the judgment holds the queue until its thread answers or is let go, whether or not
        // its caller still waits.
        mixdog_rt::spawn("services.effort-judge.judgment", TaskClass::Work, async move {
            let answer = this.worker.judge(target, job).await.and_then(|probs| probs);
            // A host that died under the request is gone: the next request starts a fresh one, now,
            // not when its exit is noticed.
            if matches!(answer, Err(JudgeError::Worker(_))) {
                this.let_go_thread(target);
            }
            // The queue is free before the caller has its answer: whoever sees the answer sees a judge
            // with nothing in flight (the idle period reads the queue).
            drop(turn);
            drop(result_tx.send(answer));
        });
        let answer = tokio::select! {
            biased;
            answer = result_rx => answer,
            () = warm => return Err(JudgeError::Timeout.into()),
        };
        match answer.map_err(|_| JudgeError::Worker(EXITED.to_owned())).and_then(|answer| answer) {
            Ok(probs) => Ok((probs, u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX))),
            Err(JudgeError::Worker(_)) => Err(exited()),
            Err(error) => Err(error.into()),
        }
    }

    /// A load that failed less than `retry` ago and has not been replaced: Node does not start a
    /// worker (and turns do not wait on one) inside this back-off.
    fn recent_load_failure(&self, retry: Duration) -> Option<String> {
        let why = self.last_error();
        let failed = *locked(&self.failed_at);
        (!self.is_ready() && !why.is_empty() && failed.is_some_and(|at| at.elapsed() < retry)).then(|| raw_load_message(&why).to_owned())
    }

    /// Loads the model for a turn that found none resident. A failure older than the back-off is
    /// forgotten first, as Node starts a fresh worker then.
    async fn load_for_turn(self: &Arc<Self>, retry: Duration, cancel: &CancellationToken) -> Result<(), JudgeError> {
        let mut load_failure = None;
        let loaded = self
            .turn
            .run(cancel, async {
                // The repair of a failed load is decided here, with the load.
                let Some(decided) = self.files.unowned() else { return Err(JudgeError::Installing) };
                let failed = *locked(&self.failed_at);
                {
                    let mut state = self.model_state();
                    if matches!(*state, Some(Err(_))) && failed.is_none_or(|at| at.elapsed() >= retry) {
                        *state = None;
                    }
                }
                match self.ensure_loaded().await {
                    Ok(_) => Ok(()),
                    Err(error) => {
                        load_failure = Some((error.clone(), decided));
                        Err(error)
                    }
                }
            })
            .await
            .map_err(|_| JudgeError::Cancelled)?;
        if let Some((error, decided)) = &load_failure {
            self.repair_after_load_failure(error, *decided);
        }
        loaded
    }

    /// The first judged step of this instance: a model that is not the current
    /// release is fetched in the background. The step does not wait for it; a
    /// failed refresh only leaves an older complete install in use. An install
    /// that starts after `decided` installs the current release itself, or was
    /// cancelled by its caller: the refresh does not act after it.
    fn refresh_once(self: &Arc<Self>, decided: Unowned) {
        if self.refresh_checked.swap(true, Ordering::AcqRel) {
            return;
        }
        if self.config.explicit {
            return;
        }
        let this = self.clone();
        let stop = locked(&self.installs).clone();
        mixdog_rt::spawn("services.effort-judge.refresh", TaskClass::Work, async move {
            // Read on the lane, off the step's path.
            let current = async {
                Ok::<_, InstallError>(
                    available_on(this.lanes.bulk, &this.config).await?
                        && install::install_current_on(this.lanes.bulk, &this.config.dir, &this.manifest).await?,
                )
            };
            match current.await {
                Ok(true) => return,
                Ok(false) => {}
                Err(error) => {
                    tracing::warn!(%error, "effort judge: model state could not be read");
                    return;
                }
            }
            #[cfg(test)]
            let held = this.held(HoldAt::Refresh).await;
            let installed = this
                .replacing_files(Some(decided), &stop, install::ensure_installed(&this.config, &this.manifest, this.lanes.bulk, this.progress.as_ref(), &stop))
                .await;
            if let Err(error) = &installed {
                tracing::warn!(%error, "effort judge: model update failed");
            }
            #[cfg(test)]
            if let Some(ended) = held {
                drop(ended.send(installed));
            }
        });
    }

    /// A model that fails to load may be damaged on disk (a crash can leave a
    /// stamped file with a zeroed tail). The files are verified once per failure,
    /// off the step's path; only damaged ones are fetched again, and only if no
    /// install has started since `decided`, when the failed load began.
    fn repair_after_load_failure(self: &Arc<Self>, error: &JudgeError, decided: Unowned) {
        if !matches!(error, JudgeError::Load(_)) || self.config.explicit || self.repair_started.swap(true, Ordering::AcqRel) {
            return;
        }
        let this = self.clone();
        let stop = locked(&self.installs).clone();
        mixdog_rt::spawn("services.effort-judge.repair", TaskClass::Work, async move {
            #[cfg(test)]
            let held = this.held(HoldAt::Repair).await;
            let repaired = this.repair_damaged(Some(decided), &this.manifest, this.progress.as_ref(), &stop).await;
            match &repaired {
                Ok(bad) if !bad.is_empty() => {
                    tracing::warn!(files = ?bad, "effort judge: reinstalled damaged model files");
                    // The files are replaced: the next failure may be repaired again.
                    this.repair_started.store(false, Ordering::Release);
                }
                Ok(_) => {}
                Err(error) => tracing::warn!(%error, "effort judge: model repair failed"),
            }
            #[cfg(test)]
            if let Some(ended) = held {
                drop(ended.send(repaired.map(drop)));
            }
        });
    }

    /// `shutdownEffortJudge()`: unloads the model; the next judgment loads it again.
    pub async fn shutdown(&self) {
        // Not behind the gate, and nothing waits for the thread: a running judgment or load must
        // not hold the exit. The running judgment answers "effort judge exited" as Node's terminated
        // worker's does; judgments queued behind it find no target and answer the same.
        self.let_go();
        self.tick.bump();
    }

    /// Another judge was chosen: the model's download, refresh or repair ends as a cancelled install does, and the first
    /// judgment after switching back looks at the files again.
    pub fn stop_installs(&self) {
        std::mem::take(&mut *locked(&self.installs)).cancel();
        self.refresh_checked.store(false, Ordering::Release);
        self.repair_started.store(false, Ordering::Release);
    }

    /// Runs `work` with no model loaded and judgments answering `Installing`,
    /// then lets the next judgment load whatever the files now hold. `work` is the only code that changes the files,
    /// and runs only under the claim taken here: `Busy` when another holds it or, for an automatic action, when an
    /// install has started since it was `decided`. Nothing else releases the claim.
    async fn replacing_files<T, F>(&self, decided: Option<Unowned>, cancel: &CancellationToken, work: F) -> Result<T, InstallError>
    where
        F: std::future::Future<Output = Result<T, InstallError>>,
    {
        let claim = self.files.claim(decided).ok_or(InstallError::Busy)?;
        // The loaded session maps the file the install is about to replace: wait out the judgment
        // that uses it (judgments now answer `Installing`), but only as long as `cancel` allows.
        {
            let _idle = self.turn.enter(cancel).await.map_err(|_| InstallError::Cancelled)?;
            // Node's `runInstall` shuts the worker down (`if (worker) await shutdownEffortJudge()`).
            self.let_go();
        }
        self.tick.bump();
        let outcome = work.await;
        if outcome.is_ok() {
            // The files were replaced: an earlier load failure no longer describes them.
            locked(&self.last_error).clear();
        }
        drop(claim);
        #[cfg(test)]
        drop(self.held(HoldAt::Released).await);
        outcome
    }

    /// Installs or updates the model unless it is already the current release.
    pub async fn install(&self, manifest: &Manifest, progress: Option<&ProgressSink>, cancel: &CancellationToken) -> Result<(), InstallError> {
        let (stop, stopped) = (cancel.child_token(), locked(&self.installs).clone());
        let work = self.replacing_files(None, &stop, install::ensure_installed(&self.config, manifest, self.lanes.bulk, progress, &stop));
        tokio::pin!(work);
        tokio::select! {
            biased;
            outcome = &mut work => return outcome,
            () = stopped.cancelled() => stop.cancel(),
        }
        work.await
    }

    /// Re-verifies the files against the manifest and fetches only the damaged
    /// ones. Returns their names; nothing is unloaded when none is damaged.
    pub async fn repair(&self, manifest: &Manifest, progress: Option<&ProgressSink>, cancel: &CancellationToken) -> Result<Vec<String>, InstallError> {
        self.repair_damaged(None, manifest, progress, cancel).await
    }

    /// [`Self::repair`]; with `decided`, the automatic one. The files are only read before the claim: the stamp of a
    /// damaged install is removed under it.
    async fn repair_damaged(
        &self,
        decided: Option<Unowned>,
        manifest: &Manifest,
        progress: Option<&ProgressSink>,
        cancel: &CancellationToken,
    ) -> Result<Vec<String>, InstallError> {
        if self.config.explicit {
            return Ok(Vec::new());
        }
        let bad = install::damaged(&self.config.dir, manifest, self.lanes.bulk).await?;
        if !bad.is_empty() {
            self.replacing_files(decided, cancel, install::reinstall(&self.config.dir, manifest, self.lanes.bulk, progress, cancel)).await?;
        }
        Ok(bad)
    }
}

/// The model's calibrated distribution for one step (`judgeTurn` with `step`): the inference the judge resolves
/// through its ladder. Public only to tests (feature `test-support`), which feed a recorded distribution; a shipped
/// judge always asks the model.
#[cfg(feature = "test-support")]
#[async_trait]
pub trait StepProbs: Send + Sync {
    async fn probs(&self, input: StepInput) -> Result<Vec<f64>, JudgeError>;
}

#[cfg(not(feature = "test-support"))]
#[async_trait]
pub(crate) trait StepProbs: Send + Sync {
    async fn probs(&self, input: StepInput) -> Result<Vec<f64>, JudgeError>;
}

#[async_trait]
impl StepProbs for Arc<EffortJudgeModel> {
    async fn probs(&self, input: StepInput) -> Result<Vec<f64>, JudgeError> {
        EffortJudgeModel::probs(self, input).await
    }
}

/// A run's judge: the shared model plus the ladder of the turn.
pub struct EffortJudge {
    model: Arc<dyn StepProbs>,
    ladder: Arc<dyn StepLadder>,
}

impl EffortJudge {
    pub fn new(model: Arc<EffortJudgeModel>, ladder: Arc<dyn StepLadder>) -> Self {
        Self { model: Arc::new(model), ladder }
    }

    /// The judge over a recorded step distribution (tests only).
    #[cfg(feature = "test-support")]
    pub fn over(model: Arc<dyn StepProbs>, ladder: Arc<dyn StepLadder>) -> Self {
        Self { model, ladder }
    }
}

#[async_trait]
impl StepEffortJudge for EffortJudge {
    async fn judge(&self, input: StepInput) -> Option<StepResult> {
        match self.model.probs(input).await {
            Ok(probs) => self.ladder.resolve(&probs),
            Err(error) => {
                tracing::debug!(%error, "effort judge: step left at the effort in force");
                None
            }
        }
    }
}
