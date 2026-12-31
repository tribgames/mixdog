//! Memory start (`runtime/memory/index.mjs` `_initStore` and `openDatabase`): the one
//! Postgres cluster, the `memory` and `session_search` schemas, and the pieces the session
//! layer holds (`LocalMemory` for the close-time ingest, `SessionSearchIngest` for the
//! per-turn search copy, the process's `SensitiveStore`), built once over them.
//!
//! Schema opening never starts the embedding model. A custom model without known
//! dimensions starts with an untyped vector column; its first real vector supplies them.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::time::Duration;

use futures::future::BoxFuture;

use mixdog_core_api::domain::tool::Tool;
use mixdog_js::to_number;
use mixdog_rt::{DurabilityIo, MaintenanceIo, TaskClass};
use mixdog_workspace::watcher::FolderWatcher;
use serde_json::Value;

use crate::bots::delivery::env::RetryTimer;
use crate::memory::conversation::Conversations;
use crate::memory::cycles::embeddings::FlushEmbeddings;
use crate::memory::cycles::requests::wait;
use crate::memory::cycles::rows::{Fetched, row_of};
use crate::memory::cycles::scheduler::SchedulerDeps;
use crate::memory::cycles::stretch::RecapWriter;
use crate::memory::cycles::{Cycle1Llm, CycleConfig, CycleScheduler};
use crate::memory::deleted;
use crate::memory::embed::config::{self, DEFAULT_MODEL_ID};
use crate::memory::embed::provider::EmbeddingProvider;
use crate::memory::error::{MemoryError, OpeningPhase, Result};
use crate::memory::ingest::embed_flush::{RawEmbedFlush, start_root_embed_sweep};
use crate::memory::ingest::{SessionIngest, system_now};
use crate::memory::lifecycle::{Owned, Scope};
use crate::memory::marked;
pub use crate::memory::pg::cluster::StopDispatch;
use crate::memory::pg::cluster::{DEFAULT_PORT, PgCluster, PgRuntime, Start, StopRecord, Writer, read_writer_checked};
use crate::memory::pg::db::{Db, POOL_IDLE, Schema};
use crate::memory::recall::period::Clock;
use crate::memory::recall::{QueryEmbedder, Recall, RecallDeps};
use crate::memory::recaps::{ConversationRecaps, Recaps};
use crate::memory::reindex::Reindex;
use crate::memory::runtime::{MemoryRuntime, RuntimeFlags};
use crate::memory::schema::ensure_memory_schema_with_dims;
use crate::memory::sensitive::SensitiveStore;
use crate::memory::service::{LocalMemory, MemoryModule, MemoryService, SessionSource};
use crate::memory::session_search::db::SessionSearchDb;
use crate::memory::session_search::ingest::{SessionSearchIngest, StoredSessions};
use crate::memory::tool::MemoryCallers;
use crate::memory::transcript::watcher::{TranscriptSink, TranscriptWatcher};
use crate::memory::transcript::{TranscriptIngest, TranscriptIo};
use crate::model_install::{ProgressSink, fsio};
use crate::tidy::process::Processes;
use mixdog_agent::compact::recap::RecapStore;
use tokio_util::sync::CancellationToken;

/// `pg_ctl stop -m fast -t` after a failed opening: `stopPg`'s default (`process.mjs:524`).
const STOP_SECONDS: u64 = 15;

/// `PG_FORCED_STOP_AT_MS` (`daemon-stop-budget.mjs:18`): the launcher's wait for the daemon's exit, `IN_TREE_DAEMON_STOP_GRACE_MS` 5 000 (`:9`), less
/// `PG_STOP_SIGNAL_MARGIN_MS` 800 (`:13`) for the stop's signal. The cutoff: the stop-initiation point, counted from the shutdown's start
/// (`daemon-pg-stop.mjs:36-41`). Graceful progress ends there; nothing after it waits for the postmaster.
const PG_FORCED_STOP_AT: Duration = Duration::from_millis(5_000 - 800);

/// What memory start reads from the host.
pub struct MemoryBoot {
    pub data_dir: PathBuf,
    /// The bundled PostgreSQL runtime (`bin/`, `lib/`, `share/`), or what installs it at the first use.
    pub pg_runtime: PgRuntimeSource,
    /// `None` where onnxruntime ships no binding: recall runs on its text lanes.
    pub embedder: Option<Arc<EmbeddingProvider>>,
    /// The main config's `embedding.provider`; part of the stored model identity.
    pub embedding_provider: Option<String>,
    pub flags: RuntimeFlags,
    pub progress: Option<ProgressSink>,
    /// The process's one sensitive-value store: the search copy and the session turns share it.
    pub sensitive: Arc<SensitiveStore>,
    pub lane: DurabilityIo,
    /// The lane transcripts are read and the active-file scan runs on.
    pub maintenance: MaintenanceIo,
    /// The transcript watcher's change source and clock; `None` runs without a watcher.
    pub transcripts: Option<TranscriptWatch>,
    /// The cycles' host seams; `None` runs without cycles.
    pub cycles: Option<CycleBoot>,
    /// The stored sessions the one-time session-search backfill reads; `None` skips it.
    pub backfill: Option<BackfillBoot>,
    /// The one process manager `initdb` and `pg_ctl` run under.
    pub processes: Processes,
    /// Ends an `initdb` in progress (Node's init `signal`).
    pub cancel: CancellationToken,
}

/// The session-search backfill (`daemon.mjs`): once per run, a minute after start, low priority.
/// `stored` reads the session store (WP-SESSION); `timer` is the daemon's.
pub struct BackfillBoot {
    pub stored: Arc<dyn StoredSessions>,
    pub timer: Arc<dyn RetryTimer>,
}

/// `setTimeout(.., 60_000)` of the daemon's backfill.
const BACKFILL_DELAY: Duration = Duration::from_secs(60);

/// What the cycle scheduler needs from the composition root: the memory configuration section
/// and recap switch, the `cycle1-agent` dispatch, and the timer for the tick and retries. The
/// embedding work comes from the stack's own flusher.
pub struct CycleBoot {
    pub config: Arc<dyn CycleConfig>,
    pub llm: Arc<dyn Cycle1Llm>,
    pub timer: Arc<dyn RetryTimer>,
}

/// What the transcript watcher needs from the composition root (`initTranscriptWatcher`): the
/// projects root (`<home>/projects`), the core's one `FolderWatcher` and the sink it routes this
/// watcher's batches to (built first, see `TranscriptSink`), and the timer for the debounce and
/// the 5 minute safety sweep.
pub struct TranscriptWatch {
    pub projects_root: PathBuf,
    pub folders: Arc<FolderWatcher>,
    pub sink: TranscriptSink,
    pub timer: Arc<dyn RetryTimer>,
}

/// `<data>/embedding-meta.json`: the dimensions measured for one model identity, so a later start
/// opens the vector schema without loading the model.
const EMBEDDING_META: &str = "embedding-meta.json";

/// Awaits `open`; when it fails, runs `release` (what gives back the resource `open` worked over) before the error is returned.
pub(crate) async fn release_on_failure<T, E>(
    open: impl std::future::Future<Output = std::result::Result<T, E>>,
    release: impl std::future::Future<Output = ()>,
) -> std::result::Result<T, E> {
    match open.await {
        Ok(opened) => Ok(opened),
        Err(error) => {
            release.await;
            Err(error)
        }
    }
}

/// Existing installations can provide a saved dimension; no model is consulted.
pub(crate) async fn resolve_dims(data_dir: &Path, lane: DurabilityIo, identity: &Value, model_id: &str) -> Option<usize> {
    let path = data_dir.join(EMBEDDING_META);
    let saved = fsio::read(lane, &path).await.ok().and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
    if let Some(saved) = saved.filter(|saved| ["provider", "model", "dtype"].iter().all(|key| saved[key] == identity[key])) {
        let dims = to_number(&saved["dims"]);
        if dims > 0.0 && dims <= 16_000.0 && dims.fract() == 0.0 {
            return Some(dims as usize);
        }
    }
    config::known_dims(model_id)
}

/// Node's text for a use after the stop ended (`ensurePgInstance`, `supervisor.mjs:648`).
const REFUSED_AFTER_STOP: &str = "[supervisor-pg] process is shutting down; PG start refused";

/// Node's text for a use while the stop runs, and for an opening the stop ended (the lifecycle's refusal and its abort reason,
/// `memory-service-lifecycle.mjs:23,69`).
const STOPPING: &str = "memory service stopping";

/// What runs to bring the PostgreSQL runtime when the database is first opened.
pub type PgInstall = Arc<dyn Fn(CancellationToken) -> BoxFuture<'static, Result<PathBuf>> + Send + Sync>;

/// Where the PostgreSQL runtime comes from: an unpacked directory, or an install that runs when the database is first needed
/// (Node's `ensureRuntime`, `supervisor.mjs:484`, runs inside the memory start, never at daemon boot).
pub enum PgRuntimeSource {
    Dir(PathBuf),
    Install(PgInstall),
}

/// What an opening produced: the running cluster and the two schemas' open handles.
pub(crate) struct Opened {
    cluster: PgCluster,
    memory_db: Db,
    search_db: Db,
}

/// Why an opening ended without the database, as every use that waited on it is told: its text, and whether it is a path PostgreSQL cannot be
/// handed, which no later opening of this process changes.
#[derive(Clone, Debug)]
struct Unopened {
    text: String,
    unsupported_path: bool,
}

impl Unopened {
    fn refused(text: impl Into<String>) -> Self {
        Self { text: text.into(), unsupported_path: false }
    }

    fn of(error: &MemoryError) -> Self {
        Self { text: error.message(), unsupported_path: matches!(error, MemoryError::UnsupportedPath(_)) }
    }

    fn error(&self) -> MemoryError {
        if self.unsupported_path { MemoryError::UnsupportedPath(self.text.clone()) } else { MemoryError::Rejected(self.text.clone()) }
    }
}

/// The memory database as [`MemoryStack::readiness`] reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Readiness {
    Open,
    /// An opening is running.
    Opening,
    /// The latest opening ended without the database.
    Failed,
    /// Not opened yet, or lost since it opened: the next use opens it.
    NotRunning,
    /// The stack is stopping or stopped.
    Stopped,
    /// Whether its postmaster is alive could not be told.
    Unknown,
}

/// The outcome of the opening task, which every use that arrives while it runs awaits.
type Flight = futures::future::Shared<BoxFuture<'static, std::result::Result<(), Unopened>>>;

/// What the stop did with PostgreSQL: the dispatch's recorded outcome ([`StopDispatch`]), whether the cutoff ended graceful progress, and whether the
/// postmaster's exit was observed (only ever waited for inside the cutoff; `None` when nothing was waited for). Reported only after local revocation
/// was acknowledged: every owned future and connection driver of the stack was destroyed, so this process submits nothing more.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopReport {
    pub forced: bool,
    pub dispatch: StopDispatch,
    pub postmaster_exited: Option<bool>,
    /// The shutdown's last finalizer flushed the WAL (a commit with `synchronous_commit = on`) before the dispatch. Only a graceful stop flushes:
    /// on the forced path the last commits acknowledged under `synchronous_commit = off` and not yet written by the WAL writer (its delay, at most
    /// a few hundred ms of commits) can be lost if the postmaster is ended before its shutdown checkpoint, a stated limit.
    pub flushed: bool,
    /// The controller's dispatch of a cluster the opening reached after the first dispatch decided (made once the local revocation was
    /// acknowledged, when no further transition can come); `None` when nothing came late.
    pub late_dispatch: Option<StopDispatch>,
}

/// The opening's report to the stop record ([`crate::memory::pg::cluster::Launch`]).
struct StackLaunch<'a> {
    stack: &'a MemoryStack,
    runtime: &'a PgRuntime,
}

impl crate::memory::pg::cluster::Launch for StackLaunch<'_> {
    fn admit(&self) -> bool {
        self.stack.admit_start(self.runtime)
    }

    fn established(&self, cluster: PgCluster) -> PgCluster {
        self.stack.record.reached(self.runtime, None);
        // A test's hold of the opening's poll right after its record: an owned poll still running, so the local acknowledgement cannot complete.
        #[cfg(test)]
        crate::memory::lifecycle::fences::hold("established-recorded");
        cluster
    }

    fn phase(&self, phase: OpeningPhase) {
        self.stack.enter(phase);
    }
}

/// The one stop of a stack, shared by the ordered stop and the forced point.
type StopFlight = futures::future::Shared<BoxFuture<'static, StopReport>>;

/// Whether the stack stopped, and the opening in flight. One lock, so a stop and the opening's publication are ordered: an opening that ends after the
/// stop began does not publish, and releases what it opened itself.
#[derive(Default)]
struct Opening {
    stopped: bool,
    /// From the stop's start until it returns: a refusal in this span is Node's lifecycle's, after it the supervisor's.
    stop_running: bool,
    /// The opening task's outcome, shared by every use that arrived while it runs. A flight that settled (by any way: completed, revoked, refused)
    /// is not joined: the next use starts a new one (Node's `createSharedAbortable` hands one promise to all callers and forgets it whenever it
    /// settles, `supervisor.mjs:659-665`). A use that stops waiting leaves it running: only the stack's stop ends an opening, so one that takes
    /// longer than a use's wait still completes for the uses after it.
    flight: Option<Flight>,
    /// When the latest opening was launched and the step it has reached: what a use whose wait ended first is told.
    progress: Option<(tokio::time::Instant, OpeningPhase)>,
    /// Whether the latest opening ended with the database, set by the opening task itself (no use need poll its flight); `None` while it runs.
    settled: Option<bool>,
}

fn refusal(opening: &Opening) -> &'static str {
    if opening.stop_running { STOPPING } else { REFUSED_AFTER_STOP }
}

/// The rows of the agent trace held for the `trace` store until it opens, then fed to it.
pub(crate) struct PendingTrace {
    state: std::sync::Mutex<PendingState>,
    stack: std::sync::Weak<MemoryStack>,
}

enum PendingState {
    Held(Vec<(serde_json::Map<String, Value>, i64)>),
    Open(crate::memory::trace::TraceStore),
    Closed,
}

/// Rows held before the store opens, as many as its own queue keeps (`QUEUE_MAX_PENDING_EVENTS`).
const TRACE_HELD_MAX: usize = 10_000;

impl PendingTrace {
    /// The store is open: every held row goes in, in order, and later rows go straight to it. A sink already closed hands the store back, to be closed.
    fn open(&self, store: crate::memory::trace::TraceStore) -> Option<crate::memory::trace::TraceStore> {
        let mut state = self.state.lock().expect("trace sink");
        let PendingState::Held(held) = &mut *state else { return Some(store) };
        for (row, now_ms) in std::mem::take(held) {
            mixdog_trace::RowSink::row(&store, &row, now_ms);
        }
        *state = PendingState::Open(store);
        None
    }

    /// Rows go nowhere from here; the store, if it was open, is handed back to be closed.
    fn close(&self) -> Option<crate::memory::trace::TraceStore> {
        match std::mem::replace(&mut *self.state.lock().expect("trace sink"), PendingState::Closed) {
            PendingState::Open(store) => Some(store),
            _ => None,
        }
    }

    #[cfg(test)]
    fn held(&self) -> usize {
        match &*self.state.lock().expect("trace sink") {
            PendingState::Held(held) => held.len(),
            _ => 0,
        }
    }
}

impl mixdog_trace::RowSink for PendingTrace {
    fn row(&self, row: &serde_json::Map<String, Value>, now_ms: i64) {
        let first = {
            let mut state = self.state.lock().expect("trace sink");
            match &mut *state {
                PendingState::Open(store) => {
                    mixdog_trace::RowSink::row(&*store, row, now_ms);
                    return;
                }
                PendingState::Closed => return,
                PendingState::Held(held) => {
                    if held.len() >= TRACE_HELD_MAX {
                        held.remove(0);
                    }
                    held.push((row.clone(), now_ms));
                    held.len() == 1
                }
            }
        };
        // The record that finds the runtime not started starts it (Node's `await init()`); the opening feeds the held rows to the store.
        if first && let Some(stack) = self.stack.upgrade() {
            mixdog_rt::spawn("services.memory.trace-start", TaskClass::Work, async move {
                let _ = stack.opened().await;
            });
        }
    }
}

/// A memory runtime. Like Node's (`registerMemoryRuntimeLazy`, `daemon.mjs:202`) it costs nothing at construction:
/// the runtime download, `initdb`, the postmaster, the schemas and the background work (transcript watcher, cycles,
/// reindex, backfill) start at the first use of the database, or when [`MemoryStack::open_in_background`] finds a cluster already on disk.
pub struct MemoryStack {
    me: std::sync::Weak<MemoryStack>,
    data_dir: PathBuf,
    source: PgRuntimeSource,
    identity: Value,
    model_id: String,
    embedder: Option<Arc<EmbeddingProvider>>,
    lane: DurabilityIo,
    processes: Processes,
    /// Ends the opening in progress; cancelled by `stop`, and a child of the host's token.
    cancel: CancellationToken,
    /// What a cluster start asks and waits on (Node's in a release build).
    start: Start,
    /// Set once by the opening task, unless a stop came first.
    opened: std::sync::OnceLock<Opened>,
    /// What an opening that ended after the stop began opened: never served, only handed to the stop, which closes its pools and stops its cluster.
    late: std::sync::OnceLock<Opened>,
    opening: std::sync::Mutex<Opening>,
    scope: Scope,
    /// What follows the opening (`run_background`), as work of [`Self::scope`].
    background: std::sync::Mutex<Option<Owned<()>>>,
    /// The opt-in `trace` store's sink (`openTraceDatabase`), present from the start only when tracing is on: rows wait in it until the store opens.
    trace: std::sync::OnceLock<Arc<PendingTrace>>,
    /// Told when an opening ends, however it ends: the first-start notice of the database goes then, once `initdb` and the postmaster are behind it.
    opening_ended: std::sync::OnceLock<Arc<dyn Fn() + Send + Sync>>,
    flags: RuntimeFlags,
    memory_db: Db,
    memory: Arc<LocalMemory>,
    search: Arc<SessionSearchIngest>,
    sensitive: Arc<SensitiveStore>,
    runtime: Option<Arc<MemoryRuntime>>,
    embed_flush: Arc<RawEmbedFlush>,
    reindex: Arc<Reindex>,
    transcripts: Arc<TranscriptIngest>,
    sessions: SessionIngest,
    /// `None` without cycles: nobody makes recaps then.
    recaps: Option<Arc<Recaps>>,
    conversations: Arc<Conversations>,
    maintenance: MaintenanceIo,
    /// One pass over the deleted conversations at a time.
    forgetting: tokio::sync::Semaphore,
    /// The transcripts' project folders; `None` without a watcher.
    projects_root: Option<PathBuf>,
    watch: std::sync::Mutex<Option<TranscriptWatch>>,
    /// The running watcher, published before any of its tasks starts ([`MemoryStack::run_background`]).
    watcher: std::sync::Mutex<Option<Arc<TranscriptWatcher>>>,
    cycles: Option<CycleScheduler>,
    backfill_boot: std::sync::Mutex<Option<BackfillBoot>>,
    backfill: std::sync::Mutex<Option<Owned<()>>>,
    backfill_cancel: CancellationToken,
    /// When the core's shutdown began ([`MemoryStack::arm_forced_stop`]); [`PG_FORCED_STOP_AT`] counts from it, as Node's does.
    shutdown_began: std::sync::OnceLock<tokio::time::Instant>,
    /// The one stop-target record ([`StopRecord`]).
    record: Arc<StopRecord>,
    /// The shutdown's WAL flush completed ([`StopReport::flushed`]).
    flushed: std::sync::atomic::AtomicBool,
    /// The one stop controller: the stop's flight, started by the ordered stop or by the forced point, whichever comes first, with one recorded
    /// outcome.
    stop: std::sync::Mutex<Option<StopFlight>>,
    /// Raised by the forced point: the stop in flight ends graceful progress now.
    forced: tokio::sync::watch::Sender<bool>,
    #[cfg(any(test, feature = "test-support"))]
    stop_seam: StopSeam,
}

/// A development-only seam on the stop's two failing steps, inert until a test acts: it makes the background-work stop or the storage release fail with a
/// given text, and records each step as it ends, in order.
#[cfg(any(test, feature = "test-support"))]
#[derive(Default)]
pub struct StopSeam {
    state: std::sync::Mutex<StopSeamState>,
}

#[cfg(any(test, feature = "test-support"))]
#[derive(Default)]
struct StopSeamState {
    fail_background: Option<String>,
    fail_storage: Option<String>,
    steps: Vec<&'static str>,
    trail: Vec<&'static str>,
}

#[cfg(any(test, feature = "test-support"))]
impl StopSeam {
    pub fn fail_background(&self, text: &str) {
        self.state.lock().expect("seam").fail_background = Some(text.to_owned());
    }

    pub fn fail_storage(&self, text: &str) {
        self.state.lock().expect("seam").fail_storage = Some(text.to_owned());
    }

    /// The stop steps that ended so far (`background-stopped`, `storage-released`), in order.
    pub fn steps(&self) -> Vec<&'static str> {
        self.state.lock().expect("seam").steps.clone()
    }

    /// Records a point of the stop that cannot fail (`revoked`, `release-begun`), or a test's own marker, in [`Self::trail`].
    pub fn note(&self, point: &'static str) {
        self.state.lock().expect("seam").trail.push(point);
    }

    /// The points [`Self::note`] recorded so far, in order.
    pub fn trail(&self) -> Vec<&'static str> {
        self.state.lock().expect("seam").trail.clone()
    }

    fn step(&self, step: &'static str, outcome: Result<()>) -> Result<()> {
        let mut state = self.state.lock().expect("seam");
        state.steps.push(step);
        let injected = match step {
            "background-stopped" => state.fail_background.clone(),
            _ => state.fail_storage.clone(),
        };
        match injected {
            Some(text) => Err(MemoryError::Rejected(text)),
            None => outcome,
        }
    }
}

#[cfg(test)]
mod trace_sink_tests {
    use super::*;

    /// A row that arrives before the store opens is held, not dropped; once the sink is closed nothing is held any more.
    #[tokio::test]
    async fn rows_before_the_store_opens_are_held_until_it_does() {
        let sink = PendingTrace { state: std::sync::Mutex::new(PendingState::Held(Vec::new())), stack: std::sync::Weak::new() };
        let row = serde_json::Map::new();
        mixdog_trace::RowSink::row(&sink, &row, 1);
        mixdog_trace::RowSink::row(&sink, &row, 2);
        assert_eq!(sink.held(), 2);
        assert!(sink.close().is_none());
        mixdog_trace::RowSink::row(&sink, &row, 3);
        assert_eq!(sink.held(), 0);
    }
}

impl MemoryStack {
    /// Builds the stack over deferred database handles; nothing here touches PostgreSQL or the network.
    pub async fn start(boot: MemoryBoot) -> Result<Arc<Self>> {
        Self::start_with(boot, Start::node()).await
    }

    /// [`MemoryStack::start`] whose cluster start asks and waits on `start` (a test holds the probe and the waits).
    pub(crate) async fn start_with(boot: MemoryBoot, start: Start) -> Result<Arc<Self>> {
        let MemoryBoot {
            data_dir,
            pg_runtime,
            embedder,
            embedding_provider,
            flags,
            progress,
            sensitive,
            lane,
            maintenance,
            transcripts: watch,
            cycles,
            backfill,
            processes,
            cancel,
        } = boot;
        let (model_id, dtype) = match &embedder {
            Some(provider) => (provider.model_id().to_owned(), provider.dtype().map(str::to_owned)),
            None => (DEFAULT_MODEL_ID.to_owned(), None),
        };
        let identity = config::identity(embedding_provider.as_deref(), &model_id, dtype.as_deref());
        let runtime = embedder.clone().map(|provider| MemoryRuntime::new(provider, flags, progress));
        let scope = Scope::new();
        let built = Arc::new_cyclic(|me: &std::sync::Weak<MemoryStack>| {
            let deferred = |schema: Schema| {
                let me = me.clone();
                let opening = me.clone();
                let recovery = me.clone();
                let progress: crate::memory::pg::db::OpeningProgress = Arc::new(move || opening.upgrade().and_then(|stack| stack.progress()));
                Db::deferred(
                    schema,
                    Arc::new(move || {
                        let me = me.clone();
                        Box::pin(async move {
                            let stack = me.upgrade().ok_or_else(|| MemoryError::Runtime("the memory runtime is gone".to_owned()))?;
                            let opened = stack.opened().await?;
                            Ok(match schema {
                                Schema::Memory => opened.memory_db.opened_pool(),
                                Schema::SessionSearch => opened.search_db.opened_pool(),
                            })
                        })
                    }),
                    progress,
                )
                .with_recovery(Arc::new(move |pool| {
                    let stack = recovery.upgrade();
                    Box::pin(async move {
                        let Some(stack) = stack else { return false };
                        stack.retire_if_exited(pool).await
                    })
                }))
                .with_scope(scope.clone())
            };
            let (memory_db, search_db) = (deferred(Schema::Memory), deferred(Schema::SessionSearch));
            let search = SessionSearchIngest::new(SessionSearchDb::over(search_db.clone()), sensitive.clone());
            // One flusher per database, as Node keeps one cache state, prune clock and in-flight flush
            // per db handle: session ingest, the recall, the reindex and the memory cycles share it.
            let embed_flush = Arc::new(RawEmbedFlush::new(memory_db.clone(), embedder.clone()));
            let query: Option<Arc<dyn QueryEmbedder>> = embedder.clone().map(|provider| {
                let embedder = crate::memory::recall::readiness::RecallEmbedder::new(provider, flags.secondary);
                Arc::new(embedder.with_schema(memory_db.clone()).with_rows(embed_flush.clone())) as Arc<dyn QueryEmbedder>
            });
            let recall = Recall::new(RecallDeps {
                db: memory_db.clone(),
                clock: Arc::new(|| Clock { now_ms: chrono::Utc::now().timestamp_millis(), zone: mixdog_js::time::local_zone() }),
                embedder: query,
                session_cwd: None,
                lane,
                estimate_tokens: Arc::new(mixdog_js::token_estimate::estimate_tokens),
                trace: None,
            });
            let ingest = SessionIngest::new(memory_db.clone(), embed_flush.clone(), None, system_now(), lane);
            let memory = Arc::new(LocalMemory::new(memory_db.clone(), data_dir.clone(), recall, ingest.clone(), lane));
            let transcripts = TranscriptIngest::new(memory_db.clone(), TranscriptIo { maintenance, durability: lane }, system_now());
            transcripts.attach_sessions(ingest.clone());
            // The 60 s cycle tick starts unless this is a secondary process or the host left the
            // cycles out (`MIXDOG_MEMORY_DISABLE_CYCLES`); the tick itself re-reads `cycles_enabled`
            // (the recap switch), so recap can be turned on later.
            let cycle_config = cycles.as_ref().map(|cycles| cycles.config.clone());
            let conversations = Arc::new(Conversations::new(backfill.as_ref().map(|backfill| backfill.stored.clone()), sensitive.clone()));
            let projects_root = watch.as_ref().map(|watch| watch.projects_root.clone());
            let cycles = match cycles {
                Some(cycles) if !flags.secondary => Some(CycleScheduler::new(SchedulerDeps {
                    db: memory_db.clone(),
                    llm: cycles.llm,
                    embeddings: Arc::new(FlushEmbeddings(embed_flush.clone())),
                    config: cycles.config,
                    conversations: conversations.clone(),
                    state_file: data_dir.join("memory-cycle-state.json"),
                    lane: maintenance,
                    now: system_now(),
                    timer: cycles.timer,
                })),
                _ => None,
            };
            let recaps = cycle_config.clone().map(|config| {
                let embeddings = Arc::new(FlushEmbeddings(embed_flush.clone()));
                let writer = RecapWriter { db: memory_db.clone(), embeddings, conversations: conversations.clone(), now: system_now() };
                Arc::new(Recaps { writer, ingest: ingest.clone(), config })
            });
            memory.attach_maintenance(crate::memory::service::maintenance::Maintenance::new(
                cycles.clone().zip(cycle_config),
                embed_flush.clone(),
                transcripts.clone(),
                projects_root.clone(),
                maintenance,
                lane,
            ));
            let record = StopRecord::new(data_dir.join("pgdata"), lane, processes.clone(), !flags.secondary);
            Self {
                me: me.clone(),
                data_dir,
                source: pg_runtime,
                identity,
                model_id,
                embedder,
                lane,
                processes,
                cancel: cancel.child_token(),
                start,
                opened: std::sync::OnceLock::new(),
                late: std::sync::OnceLock::new(),
                opening: std::sync::Mutex::new(Opening::default()),
                scope: scope.clone(),
                background: std::sync::Mutex::new(None),
                trace: std::sync::OnceLock::new(),
                opening_ended: std::sync::OnceLock::new(),
                flags,
                memory_db,
                memory,
                search,
                sensitive,
                runtime,
                embed_flush,
                reindex: Reindex::new(),
                transcripts,
                sessions: ingest,
                recaps,
                conversations,
                maintenance,
                forgetting: tokio::sync::Semaphore::new(1),
                projects_root,
                watch: std::sync::Mutex::new(watch),
                watcher: std::sync::Mutex::new(None),
                cycles,
                backfill_boot: std::sync::Mutex::new(backfill),
                backfill: std::sync::Mutex::new(None),
                backfill_cancel: CancellationToken::new(),
                shutdown_began: std::sync::OnceLock::new(),
                stop: std::sync::Mutex::new(None),
                record,
                flushed: std::sync::atomic::AtomicBool::new(false),
                forced: tokio::sync::watch::channel(false).0,
                #[cfg(any(test, feature = "test-support"))]
                stop_seam: StopSeam::default(),
            }
        });
        let marking = Arc::downgrade(&built);
        built.sensitive.on_gained(move |session| {
            if let Some(stack) = marking.upgrade() {
                stack.mask_conversation(session);
            }
        });
        // Node's `recordTraceEvents` awaited the memory runtime's start, so no record was lost to it: with tracing on, the sink is in place from the start and
        // holds rows until the store opens (the first one starts the opening).
        if built.trace_enabled().await {
            let sink = Arc::new(PendingTrace { state: std::sync::Mutex::new(PendingState::Held(Vec::new())), stack: Arc::downgrade(&built) });
            let _ = built.trace.set(sink.clone());
            mixdog_trace::install_process_sink(Some(sink));
        }
        Ok(built)
    }

    async fn retire_if_exited(&self, failed: deadpool_postgres::Pool) -> bool {
        let Some(opened) = self.opened.get() else { return false };
        if self.flags.secondary {
            return false;
        }
        let data = opened.cluster.data_dir();
        let gone = matches!(read_writer_checked(self.lane, data).await, Ok(Writer::None | Writer::Gone(_)));
        let opening = self.opening.lock().expect("opening");
        if opening.stopped {
            return false;
        }
        // A concurrent checkout may already have retired both pools and published their replacements.
        if failed.is_closed() {
            return true;
        }
        if !gone {
            return false;
        }
        opened.memory_db.close();
        opened.search_db.close();
        true
    }

    /// The opened database, opening it first when nobody has: the first use pays for the runtime install, `initdb`
    /// and the postmaster. A failed opening is retried by the next use (Node's lazy singleton).
    pub(crate) async fn opened(&self) -> Result<&Opened> {
        use futures::FutureExt as _;
        let (flight, launch) = {
            let mut opening = self.opening.lock().expect("opening");
            // Node refuses before its fast path and before joining the shared ensure (`ensurePgInstance`, `supervisor.mjs:647-665`).
            if opening.stopped {
                return Err(MemoryError::Rejected(refusal(&opening).to_owned()));
            }
            if let Some(opened) = self.opened.get()
                && !opened.memory_db.opened_pool().is_closed()
            {
                return Ok(opened);
            }
            // A path PostgreSQL cannot be handed stays so for this process's life: the use is told why, and no opening tries it again.
            if let Some(Err(unopened)) = opening.flight.as_ref().and_then(|flight| flight.peek())
                && unopened.unsupported_path
            {
                return Err(unopened.error());
            }
            match opening.flight.clone().filter(|flight| flight.peek().is_none()) {
                Some(flight) => (flight, None),
                None => {
                    // The opening is the owner's work from here: an inert slot reserved under this lock (which a stop takes to set `stopped` before it
                    // drains), installed after the lock is released, so a refusal destroys nothing under it.
                    let reservation = self.scope.reserve().ok_or_else(|| MemoryError::Rejected(refusal(&opening).to_owned()))?;
                    let (done, outcome) = tokio::sync::oneshot::channel();
                    let flight: Flight = async move { outcome.await.unwrap_or_else(|_| Err(Unopened::refused(STOPPING))) }.boxed().shared();
                    opening.progress = Some((tokio::time::Instant::now(), OpeningPhase::Starting));
                    opening.settled = None;
                    opening.flight = Some(flight.clone());
                    (flight, Some((reservation, done)))
                }
            }
        };
        if let Some((reservation, done)) = launch {
            self.launch(reservation, self.cancel.child_token(), done);
        }
        // A failed opening's text is every waiting use's error.
        flight.await.map_err(|unopened| unopened.error())?;
        self.opened.get().ok_or_else(|| MemoryError::Rejected(self.refusal().to_owned()))
    }

    /// The text a use refused by a stop gets: the lifecycle's while the stop runs, the supervisor's after it.
    fn refusal(&self) -> &'static str {
        refusal(&self.opening.lock().expect("opening"))
    }

    /// When the opening in flight was launched and the step it has reached; `None` when none runs.
    fn progress(&self) -> Option<(tokio::time::Instant, OpeningPhase)> {
        let opening = self.opening.lock().expect("opening");
        opening.flight.as_ref().filter(|flight| flight.peek().is_none()).and(opening.progress)
    }

    /// The opening in flight has reached `phase`.
    fn enter(&self, phase: OpeningPhase) {
        if let Some((_, reached)) = &mut self.opening.lock().expect("opening").progress {
            *reached = phase;
        }
    }

    /// Binds who is told when an opening (runtime install, `initdb`, postmaster start, schemas) ends; the first binding stands.
    pub fn on_opening_end(&self, ended: Arc<dyn Fn() + Send + Sync>) {
        let _ = self.opening_ended.set(ended);
    }

    /// The stop's failure seam (development builds only).
    #[cfg(any(test, feature = "test-support"))]
    pub fn stop_seam(&self) -> &StopSeam {
        &self.stop_seam
    }

    /// Installs the opening in its reserved slot: it runs to its end whatever its callers do (Node's shared promise does), as the owner's work, which
    /// the stop's drain waits for and the cutoff revokes. A refused activation (the cut won) runs nothing; its flight answers [`STOPPING`].
    fn launch(
        &self,
        reservation: crate::memory::lifecycle::Reservation,
        cancel: CancellationToken,
        done: tokio::sync::oneshot::Sender<std::result::Result<(), Unopened>>,
    ) {
        let Some(me) = self.me.upgrade() else { return };
        let _opening = reservation.activate("services.memory.open", async move {
            let outcome = me.clone().run_opening(&cancel).await;
            me.opening.lock().expect("opening").settled = Some(outcome.is_ok());
            if let Some(ended) = me.opening_ended.get() {
                ended();
            }
            let _ = done.send(outcome);
        });
    }

    /// The last check before a postmaster starts, made under the lock a stop takes, in the same poll as the spawn: no start begins once a stop has
    /// begun, and an admitted one is recorded as handed to the OS before it is spawned.
    fn admit_start(&self, runtime: &PgRuntime) -> bool {
        let opening = self.opening.lock().expect("opening");
        if opening.stopped {
            return false;
        }
        // Recorded under the record's lock (taken inside the opening lock a stop takes) before the spawn.
        self.record.handed(runtime);
        true
    }

    /// The opening task: opens, then publishes the result and starts the background work, unless a stop began meanwhile; then it releases what it opened
    /// itself, so a cluster an abandoned opening started is never left without an owner.
    async fn run_opening(self: Arc<Self>, cancel: &CancellationToken) -> std::result::Result<(), Unopened> {
        let outcome = self.open(cancel).await;
        let opening = self.opening.lock().expect("opening");
        // Publication does not move the stop target: the record already names the cluster from its attach or start (`open`).
        match outcome {
            Err(error) => {
                mixdog_rt::memory_stderr!("[memory] the memory database did not open: {}", error.message());
                Err(Unopened::of(&error))
            }
            // Node's acquisition resolved after the abort: `signal.throwIfAborted()` throws the abort reason (`memory-service-lifecycle.mjs:33`). The
            // stop releases what it opened (its pools close and its cluster is signalled with the stop's own dispatch).
            Ok(opened) if opening.stopped => {
                let refused = Unopened::refused(refusal(&opening));
                let _ = self.late.set(opened);
                Err(refused)
            }
            Ok(opened) => {
                if let Some(current) = self.opened.get() {
                    current.memory_db.replace_pool(&opened.memory_db);
                    current.search_db.replace_pool(&opened.search_db);
                    return Ok(());
                }
                let _ = self.opened.set(opened);
                // A child of the opening (admitted while the opening is polled), reserved under the lock a stop takes and installed after it.
                let reservation = self.scope.reserve();
                drop(opening);
                let me = self.clone();
                let background = reservation.and_then(|reservation| {
                    reservation.activate("services.memory.runtime-start", async move {
                        let cancel = me.cancel.clone();
                        tokio::select! {
                            biased;
                            () = cancel.cancelled() => {}
                            () = me.run_background() => {}
                        }
                    })
                });
                *self.background.lock().expect("background") = background;
                Ok(())
            }
        }
    }

    /// The stack as an opening that published `cluster` with handles that never connect leaves it: what the stop's teardown and release act on, without
    /// a postmaster.
    #[cfg(test)]
    pub(crate) fn opened_over(&self, cluster: PgCluster) {
        let (memory_db, search_db) = (
            Db::unconnected(&cluster.served(), Schema::Memory, self.scope.clone()),
            Db::unconnected(&cluster.served(), Schema::SessionSearch, self.scope.clone()),
        );
        self.record.reached(cluster.runtime(), None);
        assert!(self.opened.set(Opened { cluster, memory_db, search_db }).is_ok(), "one opening");
    }

    async fn open(&self, cancel: &CancellationToken) -> Result<Opened> {
        // A stop in the same turn as the use cancels the acquisition before it starts (Node's queued `initialize` sees the aborted signal first,
        // `memory-service-lifecycle.mjs:30`).
        if cancel.is_cancelled() {
            return Err(MemoryError::Rejected(self.refusal().to_owned()));
        }
        if let Some(previous) = self.opened.get()
            && !fsio::exists_confirmed(self.lane, &previous.cluster.data_dir().join("PG_VERSION")).await?
        {
            return Err(MemoryError::Runtime("the memory database directory disappeared; refusing to initialize a replacement".to_owned()));
        }
        let runtime_dir = match &self.source {
            PgRuntimeSource::Dir(dir) => dir.clone(),
            PgRuntimeSource::Install(install) => {
                self.enter(OpeningPhase::Installing);
                let dir = install(cancel.clone()).await?;
                self.enter(OpeningPhase::Starting);
                dir
            }
        };
        // An install that finished after the stop began starts nothing: Node's acquisition throws the abort reason once it resolves
        // (`signal.throwIfAborted()`, `memory-service-lifecycle.mjs:33`).
        if cancel.is_cancelled() {
            return Err(MemoryError::Rejected(self.refusal().to_owned()));
        }
        let runtime = PgRuntime::new(runtime_dir);
        // The start reports to the stop record synchronously where each fact becomes true: its admission before the spawn, the attach or the
        // readiness before `ensure` returns (`StackLaunch`). No await separates an established cluster from its record.
        let ensured = PgCluster::ensure(
            runtime.clone(),
            &self.data_dir,
            DEFAULT_PORT,
            self.lane,
            self.processes.clone(),
            cancel,
            &self.start,
            &StackLaunch { stack: self, runtime: &runtime },
        )
        .await;
        let cluster = match ensured {
            Ok(cluster) => {
                // A test's fence between the recorded attach (or start) and the pid read, which the stop's cancel does not end: only the cutoff's
                // revocation does, and the stop must still reach the cluster without its pid.
                #[cfg(test)]
                crate::memory::lifecycle::fences::pass("cluster-recorded").await;
                // The postmaster the stop signals (its pid and the start that proves it), added to the record so the stop does not depend on a
                // file read; until then a dispatch reads it itself.
                if let Ok(Some(postmaster)) = crate::memory::pg::cluster::recorded_postmaster(self.lane, cluster.data_dir()).await {
                    self.record.known_postmaster(postmaster);
                }
                self.enter(OpeningPhase::Preparing);
                cluster
            }
            Err(error) => {
                // Cleared only on evidence that no postmaster is left (a start whose cleanup stop failed keeps its target).
                self.record.failed_start().await;
                return Err(error);
            }
        };
        // The postmaster is up: a failure from here to the end of the opening stops it (Node's boot error goes through `shutdown`, whose memory stop ends
        // PostgreSQL, `daemon.mjs:1347,377,383`), as `stop` does: a secondary process leaves the shared one running.
        let (memory_db, search_db) = release_on_failure(
            self.until_cancelled(cancel, async {
                // The bootstrap connections and the pools' drivers are the stack's transport from before they connect. The saved dimension needs no
                // database, so it is read while the database opens.
                let (memory_db, dims) = tokio::join!(
                    async {
                        #[cfg(test)]
                        crate::memory::lifecycle::fences::pass("memory-db-open").await;
                        Db::open(&cluster, Schema::Memory, self.scope.clone()).await
                    },
                    async {
                        let dims = resolve_dims(&self.data_dir, self.lane, &self.identity, &self.model_id).await;
                        #[cfg(test)]
                        crate::memory::lifecycle::fences::pass("dims-resolved").await;
                        dims
                    }
                );
                let memory_db = memory_db?;
                ensure_memory_schema_with_dims(&memory_db, dims, &self.identity).await?;
                // Root vectors made under the older root text are replaced by the paced sweep;
                // an existing sweep keeps its progress.
                start_root_embed_sweep(&memory_db).await?;
                let search_db = Db::open(&cluster, Schema::SessionSearch, self.scope.clone()).await?;
                SessionSearchDb::open(search_db.clone()).await?;
                Ok::<_, MemoryError>((memory_db, search_db))
            }),
            async {
                if !self.flags.secondary {
                    match cluster.stop(Duration::from_secs(STOP_SECONDS)).await {
                        // Stopped: nothing is left for the stop to reach.
                        Ok(()) => self.record.cleared(),
                        Err(error) => tracing::warn!(error = %error.message(), "[pg-process] stopping PostgreSQL after a failed memory start"),
                    }
                }
            },
        )
        .await?;
        Ok(Opened { cluster, memory_db, search_db })
    }

    /// `work` unless its opening is cancelled first (a stop): the schema steps and the dimension lookup have no time limit of their own, so a stop
    /// must be able to end them.
    async fn until_cancelled<T>(&self, cancel: &CancellationToken, work: impl std::future::Future<Output = Result<T>>) -> Result<T> {
        tokio::select! {
            biased;
            () = cancel.cancelled() => Err(MemoryError::Rejected(self.refusal().to_owned())),
            done = work => done,
        }
    }

    /// What follows an opening (`_initStore`, `_initRuntime`): the snapshot refresh, the persisted transcript
    /// positions, the transcript watcher (not in secondary mode: the primary ingests), the cycles, the backfill, the reindex.
    async fn run_background(self: Arc<Self>) {
        // First boot migrates existing core data; later boots reconcile a crash between a committed mutation and its file refresh. A child of this
        // work in the stack's scope: the stop waits for it or revokes it.
        let refresh = self.memory.clone();
        let _refreshing = self.scope.spawn("services.memory.snapshot-boot", async move {
            refresh.refresh_snapshot("boot-migration").await;
        });
        // The pools keep no connection nobody used for `POOL_IDLE`: the start's queries opened every one of them, and an idle core needs none.
        let (me, stop) = (self.me.clone(), self.cancel.clone());
        let _idle = self.scope.spawn("services.memory.pg-idle", async move {
            loop {
                tokio::select! {
                    () = stop.cancelled() => return,
                    () = mixdog_rt::time::sleep(POOL_IDLE / 4) => {}
                }
                let Some(stack) = me.upgrade() else { return };
                if let Some(opened) = stack.opened.get() {
                    opened.memory_db.close_idle(POOL_IDLE);
                    opened.search_db.close_idle(POOL_IDLE);
                }
            }
        });
        self.start_trace().await;
        self.transcripts.load_transcript_offsets().await;
        if !self.flags.secondary {
            self.forget_deleted_conversations().await;
            self.mask_marked_conversations().await;
        }
        let watch = self.watch.lock().expect("watch").take();
        if let Some(watch) = watch.filter(|_| !self.flags.secondary) {
            // The handle is published before any task of it starts, and only while no stop has begun: the stop, which ends this work before it takes
            // the slot, always finds a watcher whose tasks run.
            let watcher = {
                let mut slot = self.watcher.lock().expect("watcher");
                if self.opening.lock().expect("opening").stopped {
                    return;
                }
                let watcher = Arc::new(TranscriptWatcher::new(watch.projects_root, self.transcripts.clone(), watch.folders, watch.timer));
                *slot = Some(watcher.clone());
                watcher
            };
            watcher.start(&watch.sink).await;
        }
        if let Some(cycles) = &self.cycles {
            cycles.start_cycles().await;
        }
        let backfill = self.backfill_boot.lock().expect("backfill").take();
        if let Some(backfill) = backfill {
            let (search, stop) = (self.search.clone(), self.backfill_cancel.clone());
            *self.backfill.lock().expect("backfill") = self.scope.spawn("services.memory.session-search-backfill", async move {
                tokio::select! {
                    () = stop.cancelled() => return,
                    () = wait(backfill.timer.as_ref(), BACKFILL_DELAY) => {}
                }
                // Derived rows: the stop cancels the backfill, and the next run's restores whatever this one did not reach.
                tokio::select! {
                    () = stop.cancelled() => {}
                    outcome = search.backfill(backfill.stored.as_ref()) => {
                        if let Err(error) = outcome {
                            tracing::warn!("session-search backfill failed: {}", error.message());
                        }
                    }
                }
            });
        }
        if self.embedder.is_some() {
            self.reindex.start(self.embed_flush.clone(), self.flags.secondary);
        }
    }

    /// `openTraceDatabase`: with tracing on, the `trace` store opens and the rows held for it (and every later one) reach it; with it off, a leftover `trace`
    /// schema is dropped.
    async fn start_trace(&self) {
        let Some(opened) = self.opened.get() else { return };
        let enabled = self.trace_enabled().await;
        let days = crate::memory::trace::retention_days(std::env::var("MIXDOG_TRACE_RETENTION_DAYS").ok().as_deref());
        match crate::memory::trace::TraceStore::open(Arc::new(opened.memory_db.clone()), enabled, days, chrono::Utc::now().timestamp_millis()).await {
            Ok(Some(store)) => {
                let unused = match self.trace.get() {
                    Some(sink) => sink.open(store),
                    None => Some(store),
                };
                if let Some(store) = unused {
                    store.close(chrono::Utc::now().timestamp_millis()).await;
                }
            }
            Ok(None) => {
                if let Some(sink) = self.trace.get() {
                    drop(sink.close());
                }
            }
            Err(error) => tracing::warn!(error = %error.message(), "[trace-store] open failed"),
        }
    }

    async fn trace_enabled(&self) -> bool {
        let marker = matches!(fsio::exists(self.lane, &crate::memory::trace::trace_marker_path(&self.data_dir)).await, Ok(true));
        crate::memory::trace::trace_enabled(std::env::var("MIXDOG_TRACE").ok().as_deref(), marker)
    }

    /// After the daemon is ready (`startPostgresInBackground`, `daemon.mjs:881`): a data directory that already holds a
    /// cluster opens it off the request path; one with none starts nothing, so a fresh profile downloads and initialises nothing at boot.
    /// The returned handle ends when that decision and the opening it led to are over; a failed opening has written its cause to the memory log.
    pub fn open_in_background(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let stack = self.clone();
        mixdog_rt::spawn("services.memory.open-existing", TaskClass::Work, async move {
            if matches!(fsio::exists(stack.lane, &stack.data_dir.join("pgdata").join("PG_VERSION")).await, Ok(true)) {
                let _ = stack.opened().await;
            }
        })
    }

    /// The cycle scheduler (`awaitCycle1Run`, `startCycle1Run`, the health ledger); `None` in a
    /// secondary process or when the host runs without cycles.
    pub fn cycles(&self) -> Option<CycleScheduler> {
        self.cycles.clone()
    }

    /// Transcript ingest and its persisted offsets (`forgetTranscripts` for a deleted session).
    pub fn transcripts(&self) -> Arc<TranscriptIngest> {
        self.transcripts.clone()
    }

    /// The database's one embedding flusher: roots, raw rows and the root-text sweep.
    pub fn embed_flush(&self) -> Arc<RawEmbedFlush> {
        self.embed_flush.clone()
    }

    /// `SessionDeps.memory`: the module the close-time ingest and the tool route call.
    pub fn module(&self) -> Arc<dyn MemoryModule> {
        self.memory.clone()
    }

    /// The `memory` and `recall` tools, in that order (`TOOL_DEFS` of the memory runtime).
    pub fn tools(&self, callers: Arc<dyn MemoryCallers>) -> Vec<Arc<dyn Tool>> {
        crate::memory::tool::tools(self.memory.clone(), callers)
    }

    /// The memory domain's `memory/*` routes over the session layer.
    pub fn service(&self, sessions: Arc<dyn SessionSource>) -> MemoryService {
        MemoryService::new(self.memory.clone(), sessions)
    }

    /// `SessionDeps.search`: the per-turn search copy's writer (also `forgetSessionSearch`'s).
    pub fn search(&self) -> Arc<SessionSearchIngest> {
        self.search.clone()
    }

    /// `session`'s search copy dropped, once it is confirmed gone: `Ok(false)` when the cluster is confirmed absent (nothing
    /// is opened or installed for it, and nothing is to be indexed again), `Ok(true)` when its rows were deleted. A cluster
    /// whose presence cannot be told is an error.
    pub async fn invalidate_search_copy(&self, session: &str) -> Result<bool, String> {
        match fsio::exists_confirmed(self.lane, &self.data_dir.join("pgdata").join("PG_VERSION")).await {
            Ok(false) => Ok(false),
            Ok(true) => self.search.invalidate_session(session).await.map(|()| true).map_err(|error| error.to_string()),
            Err(error) => Err(error.to_string()),
        }
    }

    /// Every conversation recorded as deleted ([`deleted::record`]): the transcripts its delete could not remove, their read
    /// positions and its recall entries go, then the record. One that fails keeps its record for the next call. A confirmed
    /// absent cluster holds no entries, and nothing is opened or installed for it.
    pub async fn forget_deleted_conversations(&self) {
        let _turn = self.forgetting.acquire().await.expect("semaphore is never closed");
        let data_dir = self.data_dir.clone();
        let records = match crate::lane::io_in_lane(self.maintenance, move |lane| deleted::outstanding(lane, &data_dir)).await {
            Ok(records) => records,
            Err(error) => return tracing::warn!(%error, "the records of deleted conversations could not be read"),
        };
        for record in records {
            if let Err(error) = self.forget_conversation(&record).await {
                tracing::warn!(session = %record.id, error = %error.message(), "a deleted conversation's entries stay for the next attempt");
            }
        }
    }

    /// Every conversation a value was marked in whose entries may still say it: those on record ([`marked`]) and those whose
    /// marks the start restored. One that fails keeps its record for the next start.
    pub(crate) async fn mask_marked_conversations(&self) {
        let data_dir = self.data_dir.clone();
        let mut sessions = crate::lane::io_in_lane(self.maintenance, move |lane| marked::outstanding(lane, &data_dir)).await.unwrap_or_else(|error| {
            tracing::warn!(%error, "the records of marked conversations could not be read");
            Vec::new()
        });
        sessions.extend(self.sensitive.marked_sessions());
        sessions.sort();
        sessions.dedup();
        for session in sessions {
            let masked = async {
                let sql = "SELECT id, ts, role, content, session_id, project_id, item_id FROM entries WHERE session_id = $1 ORDER BY ts, id";
                let mut rows: Vec<Fetched> = self
                    .memory_db
                    .query(sql, &[&session])
                    .await?
                    .iter()
                    .map(|row| Fetched { row: row_of(row), item: row.get("item_id"), due: false })
                    .collect();
                self.conversations.mask(&self.memory_db, &session, &mut rows).await
            };
            self.settle_marked(&session, masked.await).await;
        }
    }

    /// A value was marked in `session`: its entries are masked, once that is on record.
    fn mask_conversation(self: &Arc<Self>, session: &str) {
        let (stack, session) = (self.clone(), session.to_owned());
        let _masking = self.scope.spawn("services.memory.mask-marked", async move {
            let (data_dir, id) = (stack.data_dir.clone(), session.clone());
            if let Err(error) = crate::lane::io_in_lane(stack.maintenance, move |lane| marked::record(lane, &data_dir, &id)).await {
                tracing::warn!(%session, %error, "a marked conversation could not be put on record");
            }
            let masked = async {
                // A confirmed absent cluster holds no entries, and nothing is opened or installed for it.
                if !fsio::exists_confirmed(stack.lane, &stack.data_dir.join("pgdata").join("PG_VERSION")).await? {
                    return Ok(());
                }
                marked::mask_entries(&stack.memory_db, &session, &stack.sensitive.spellings(&session), &[]).await
            };
            stack.settle_marked(&session, masked.await).await;
        });
    }

    async fn settle_marked(&self, session: &str, masked: Result<()>) {
        let settled = match masked {
            Ok(()) => {
                let (data_dir, id) = (self.data_dir.clone(), session.to_owned());
                crate::lane::io_in_lane(self.maintenance, move |lane| marked::settled(lane, &data_dir, &id)).await.map_err(MemoryError::from)
            }
            Err(error) => Err(error),
        };
        if let Err(error) = settled {
            tracing::warn!(%session, error = %error.message(), "a marked conversation's entries stay for the next start");
        }
    }

    async fn forget_conversation(&self, record: &deleted::Deleted) -> Result<()> {
        self.sessions.mark_deleted(&record.id);
        let transcripts = match (&record.transcripts, &self.projects_root) {
            (Some(listed), _) => listed.clone(),
            (None, None) => Vec::new(),
            (None, Some(projects)) => {
                let (projects, id) = (projects.clone(), record.id.clone());
                crate::lane::io_in_lane(self.maintenance, move |lane| deleted::transcripts_in(lane, &projects, &id)).await?
            }
        };
        self.transcripts.forget_transcripts(&transcripts).await;
        if fsio::exists_confirmed(self.lane, &self.data_dir.join("pgdata").join("PG_VERSION")).await? {
            self.sessions.delete_session(&record.id).await?;
        }
        crate::lane::io_in_lane(self.maintenance, move |lane| {
            for path in transcripts {
                let mut rotated = path.clone().into_os_string();
                rotated.push(".1");
                deleted::removed(lane, &path)?;
                deleted::removed(lane, Path::new(&rotated))?;
            }
            Ok(())
        })
        .await?;
        let (data_dir, id) = (self.data_dir.clone(), record.id.clone());
        Ok(crate::lane::io_in_lane(self.maintenance, move |lane| deleted::settled(lane, &data_dir, &id)).await?)
    }

    pub fn sensitive(&self) -> Arc<SensitiveStore> {
        self.sensitive.clone()
    }

    /// The recaps of the conversation `session`, which runs in `cwd`, for its compactions.
    pub fn recap_store(&self, session: &str, cwd: &str) -> Option<Arc<dyn RecapStore>> {
        let shared = self.recaps.clone()?;
        Some(Arc::new(ConversationRecaps { shared, session: session.to_owned(), cwd: cwd.to_owned() }))
    }

    /// Embedding warm-up and install triggers; `None` without an embedder.
    pub fn runtime(&self) -> Option<Arc<MemoryRuntime>> {
        self.runtime.clone()
    }

    /// The host's memory-control operation: every list/delete runs as work of the stack's owner.
    pub fn memory_control(&self) -> crate::memory::core::action::ControlScope {
        crate::memory::core::action::ControlScope::new(self.memory_db.clone(), self.data_dir(), self.snapshot_revision(), self.lane)
    }

    /// Whether the stop has read its record for the first dispatch.
    #[cfg(test)]
    pub(crate) fn stop_decided(&self) -> bool {
        self.record.decided()
    }

    /// Whether the background after the opening published its watcher and opened the trace store.
    #[cfg(test)]
    pub(crate) fn background_ready(&self) -> bool {
        let traced = self.trace.get().is_some_and(|sink| matches!(*sink.state.lock().expect("trace sink"), PendingState::Open(_)));
        self.watcher.lock().expect("watcher").is_some() && traced
    }

    /// The trace sink (a test records rows through it).
    #[cfg(test)]
    pub(crate) fn trace_sink(&self) -> Option<Arc<PendingTrace>> {
        self.trace.get().cloned()
    }

    /// Scoped operations over the `memory` schema (the legacy migration, the readiness wait).
    pub fn memory_access(&self) -> crate::memory::access::MemoryAccess {
        crate::memory::access::MemoryAccess::over(self.memory_db.clone())
    }

    /// Scoped operations over the session-search schema (`thread/search`).
    pub fn search_access(&self) -> crate::memory::access::MemoryAccess {
        crate::memory::access::MemoryAccess::over(self.search.db().db().clone())
    }

    /// The `memory` schema's raw handle, for tests only: product code reaches the database through scoped operations ([`Self::memory_access`],
    /// [`Self::memory_control`]).
    #[cfg(any(test, feature = "test-support"))]
    pub fn db(&self) -> Arc<Db> {
        Arc::new(self.memory_db.clone())
    }

    /// The process's one snapshot revision counter, shared with the rooms' memory control.
    pub fn snapshot_revision(&self) -> Arc<AtomicU64> {
        self.memory.snapshot_revision()
    }

    pub fn data_dir(&self) -> PathBuf {
        self.memory.data_dir().to_owned()
    }

    /// The database's state now, read without opening or starting it: an open pool is only open while its postmaster is alive, as
    /// `postmaster.pid` and the process it names say (a pool stays open after PostgreSQL exits until a checkout fails).
    pub async fn readiness(&self) -> Readiness {
        let data_dir = {
            let opening = self.opening.lock().expect("opening");
            if opening.stopped {
                return Readiness::Stopped;
            }
            match self.opened.get().filter(|opened| !opened.memory_db.opened_pool().is_closed()) {
                Some(opened) => opened.cluster.data_dir().to_owned(),
                None => {
                    return match (opening.flight.is_some(), opening.settled) {
                        (_, Some(false)) => Readiness::Failed,
                        (true, None) => Readiness::Opening,
                        // Never opened yet, or opened and lost since: the next use opens it.
                        _ => Readiness::NotRunning,
                    };
                }
            }
        };
        match read_writer_checked(self.lane, &data_dir).await {
            Ok(Writer::Alive(_)) => Readiness::Open,
            Ok(Writer::None | Writer::Gone(_)) => Readiness::NotRunning,
            Ok(Writer::Unproven(_)) | Err(_) => Readiness::Unknown,
        }
    }

    /// Whether an opening has completed and no stop has ended since (Node's `initialized`, cleared when its stop settles,
    /// `memory-service-lifecycle.mjs:99`).
    pub fn is_open(&self) -> bool {
        let opening = self.opening.lock().expect("opening");
        self.opened.get().is_some_and(|opened| !opened.memory_db.opened_pool().is_closed()) && (!opening.stopped || opening.stop_running)
    }

    /// The host's stop at quit (and at a failed composition); a failed stop is written to the memory worker's stderr as Node's memory process
    /// wrote it (`memory-daemon-lifecycle.mjs:66-71`), which the spawner mirrors into `memory-runtime-proxy.log`.
    pub async fn stop_for_quit(&self) {
        if let Err(error) = self.stop().await {
            mixdog_rt::memory_stderr!("[memory-service] daemon client-grace shutdown failed: {}", error.message());
        }
    }

    /// The core's shutdown began now (the first call counts), as Node's `createDaemonPgStop` is armed at the start of `shutdown()`
    /// (`daemon.mjs:299`, `daemon-pg-stop.mjs:21`): the cutoff ([`PG_FORCED_STOP_AT`]) is counted from here, not from this stack's own stop, which
    /// comes after the sessions and the steps before it. At the cutoff a timer independent of those steps addresses the one stop controller: it
    /// starts the stop if none has begun, and ends graceful progress of the one in flight ([`Self::stop`]). Both callers get the one recorded outcome.
    pub fn arm_forced_stop(&self, runtime: &tokio::runtime::Handle) {
        let began = tokio::time::Instant::now();
        if self.shutdown_began.set(began).is_err() {
            return;
        }
        let Some(stack) = self.me.upgrade() else { return };
        // The task ends with the process; the daemon's exit does not wait for it.
        drop(runtime.spawn(async move {
            // Counted from the shutdown's start, not from the task's first poll: a task that first runs late must not push the point back.
            mixdog_rt::time::sleep_until(began + PG_FORCED_STOP_AT).await;
            let _ = stack.forced.send_replace(true);
            let report = stack.stop_flight().await;
            if let Err(error) = stack.reported(&report) {
                mixdog_rt::memory_stderr!("[memory-service] daemon client-grace shutdown failed: {}", error.message());
            }
        }));
    }

    /// Releases the trace sink: rows go nowhere from here, and an open store is handed back to be closed.
    fn uninstall_trace(&self) -> Option<crate::memory::trace::TraceStore> {
        let sink = self.trace.get()?;
        mixdog_trace::install_process_sink(None);
        sink.close()
    }

    /// `_stopRuntime`: background installs end, the work drains, the pools close and the connection drivers retire, then the postmaster is signalled
    /// (a secondary process leaves the shared one running). One stop runs for the ordered stop and the forced point together, as Node's
    /// `createDaemonPgStop` runs the one stop for whichever of its two callers comes first; every caller gets its one recorded outcome.
    pub async fn stop(&self) -> Result<()> {
        let report = self.stop_flight().await;
        self.reported(&report)
    }

    /// The stop's recorded outcome, once it has been reported (a caller that needs more than success or failure).
    pub async fn stop_report(&self) -> StopReport {
        self.stop_flight().await
    }

    /// The stop's outcome as the host's result: a dispatch that failed, or a start handed to the OS that the stop could not reach, is a failure.
    fn reported(&self, report: &StopReport) -> Result<()> {
        let background: Result<()> = Ok(());
        #[cfg(any(test, feature = "test-support"))]
        let background = self.stop_seam.step("background-stopped", background);
        // A cluster reached after the first dispatch was dispatched again by the controller: that later outcome is the one that counts.
        let storage = match report.late_dispatch.as_ref().unwrap_or(&report.dispatch) {
            StopDispatch::Failed(text) => Err(MemoryError::Runtime(format!("stopping PostgreSQL failed: {text}"))),
            StopDispatch::ExternalStartUnresolved => Err(MemoryError::Runtime(
                "stopping PostgreSQL: a start handed to the OS before the stop could not be reached (external-start-unresolved)".to_owned(),
            )),
            _ => Ok(()),
        };
        #[cfg(any(test, feature = "test-support"))]
        let storage = self.stop_seam.step("storage-released", storage);
        let mut failures: Vec<MemoryError> = [background, storage].into_iter().filter_map(Result::err).collect();
        match failures.len() {
            0 => Ok(()),
            1 => Err(failures.remove(0)),
            _ => Err(MemoryError::Shutdown(failures)),
        }
    }

    /// The one stop's flight, started on the first call. The controller runs no SQL; its outcome is shared by every caller.
    fn stop_flight(&self) -> StopFlight {
        use futures::FutureExt as _;
        let mut stop = self.stop.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(flight) = stop.as_ref() {
            return flight.clone();
        }
        let flight: StopFlight = match self.me.upgrade() {
            Some(me) => {
                // The stop begins in the caller's turn: from here no opening, start or watcher publication begins, and the owner is draining with the
                // shutdown work registered in the same step.
                let began = tokio::time::Instant::now();
                {
                    let mut opening = self.opening.lock().expect("opening");
                    opening.stopped = true;
                    opening.stop_running = true;
                }
                self.cancel.cancel();
                let worker = me.clone();
                let shutdown = self.scope.begin_drain("services.memory.shutdown", async move { worker.shutdown_work().await });
                // Driven by its callers (the ordered stop and the forced point's timer), never by a task of its own: a stop step that runs on an
                // executor the host is already winding down still drives it to its end.
                async move { me.run_stop(began, shutdown).await }.boxed().shared()
            }
            None => async { StopReport { forced: false, dispatch: StopDispatch::NothingOpened, postmaster_exited: None, flushed: false, late_dispatch: None } }
                .boxed()
                .shared(),
        };
        *stop = Some(flight.clone());
        flight
    }

    async fn run_stop(self: Arc<Self>, began: tokio::time::Instant, shutdown: Option<Owned<()>>) -> StopReport {
        let cutoff = self.shutdown_began.get().copied().unwrap_or(began) + PG_FORCED_STOP_AT;
        let mut forced_rx = self.forced.subscribe();
        let graceful = async {
            if let Some(shutdown) = shutdown {
                shutdown.await;
            }
            self.close_pools();
            let transport = self.scope.transport();
            transport.seal();
            transport.idle().await;
        };
        let forced = tokio::select! {
            biased;
            _ = forced_rx.wait_for(|forced| *forced) => true,
            () = mixdog_rt::time::sleep_until(cutoff) => true,
            () = graceful => false,
        };
        if forced {
            // Node's fallback log line (`daemon-pg-stop.mjs:38`): what the teardown had not finished is cut, and PostgreSQL is asked to stop anyway.
            tracing::warn!("teardown still running {}ms into shutdown; stopping postgres before the launcher's kill", PG_FORCED_STOP_AT.as_millis());
        }
        // Revocation requested: admission ends for everything, every slot is marked and its pump woken.
        self.scope.request_revoke();
        drop(self.uninstall_trace());
        self.close_pools();
        #[cfg(any(test, feature = "test-support"))]
        self.stop_seam.note("revoked");
        #[cfg(any(test, feature = "test-support"))]
        self.stop_seam.note("release-begun");
        // A test's fence right before the delivery (it suspends the postmaster's main thread there, so the shutdown cannot proceed).
        #[cfg(test)]
        crate::memory::lifecycle::fences::pass("dispatching").await;
        let dispatch = self.record.dispatch().await;
        // Local revocation acknowledged: every owned future and driver was destroyed and published done.
        self.scope.revoked().await;
        // Every transition of the stop record is made by the opening, the owner's work: after the acknowledgement none can follow. A cluster reached
        // after the first dispatch decided already started its own delivery in that transition (`StopRecord::reached`); here its outcome is
        // collected, bounded, and recorded.
        let late_dispatch = self.record.late_dispatch().await;
        let postmaster_exited = match (&dispatch, forced) {
            (StopDispatch::Dispatched { pid }, false) => Some(crate::memory::pg::cluster::await_exit(*pid, cutoff).await),
            _ => None,
        };
        let flushed = !forced && self.flushed.load(std::sync::atomic::Ordering::SeqCst);
        if let Some(cycles) = &self.cycles {
            cycles.reset_in_flight();
        }
        self.opening.lock().expect("opening").stop_running = false;
        StopReport { forced, dispatch, postmaster_exited, flushed, late_dispatch }
    }

    /// The pools of what was opened close: idle connections end and their drivers retire; a connection still checked out is discarded when its
    /// holder returns or is revoked.
    fn close_pools(&self) {
        for opened in [self.opened.get(), self.late.get()].into_iter().flatten() {
            opened.memory_db.close();
            opened.search_db.close();
        }
    }

    /// The trace store's close: its admission is sealed and its accepted work finished, then its queue drained (`closeTraceDatabase`).
    async fn close_trace(&self) {
        if let Some(store) = self.uninstall_trace() {
            store.close(chrono::Utc::now().timestamp_millis()).await;
        }
    }

    /// The shutdown's own work, registered as the owner's work at the transition to draining. It waits for the groups it depends on, never for an
    /// idle that includes itself. Node's order (`shutdownOwnedPg`, `adapter.mjs:603-627`): the work that writes through the database ends first.
    async fn shutdown_work(self: Arc<Self>) {
        // The work that publishes the watcher, the cycles and the backfill ends first (cancelled by the stop), so nothing is published after the
        // slots below are taken.
        let background = self.background.lock().expect("background").take();
        if let Some(background) = background {
            background.await;
        }
        // `_stopBackgroundWork`: the watcher stops arming, the reindex ends, then the ingests still running finish and the offsets are written before
        // the pools drain. The backfill is a low-priority one-shot: it is cancelled with the stack.
        self.backfill_cancel.cancel();
        let backfill = self.backfill.lock().expect("backfill").take();
        if let Some(backfill) = backfill {
            backfill.await;
        }
        if let Some(cycles) = &self.cycles {
            cycles.shutdown().await;
        }
        let watcher = self.watcher.lock().expect("watcher").take();
        if let Some(watcher) = &watcher {
            watcher.stop();
        }
        self.reindex.stop().await;
        if let Some(watcher) = &watcher {
            if let Err(error) = watcher.finished().await {
                tracing::warn!(%error, "[transcript-watch] shutdown");
            }
            // Node writes the offsets through the pool it opened with (`memory.mjs:414`) and refuses only new starts until PostgreSQL's own stop
            // begins (`supervisor.mjs:794`), so this write goes through the open pool itself, as the shutdown's own work.
            if let Some(opened) = self.opened.get() {
                self.transcripts.persist_transcript_offsets_over(&opened.memory_db).await;
            }
        }
        // The trace store finishes what it accepted (feed batches already taken included) and drains its queue before its pool is released.
        self.close_trace().await;
        // Every other piece of accepted work and its descendants (session ingests, their embedding and queued flushes, actions, recalls, the
        // snapshot refresh, search writes, an opening cancelled by the stop) ends.
        self.scope.idle().await;
        if let Some(opened) = self.opened.get() {
            match flush_wal(&opened.memory_db).await {
                Ok(covered) => self.flushed.store(covered, std::sync::atomic::Ordering::SeqCst),
                Err(error) => tracing::warn!(error = %error.message(), "[memory] the shutdown's WAL flush failed"),
            }
        }
    }
}

/// The cluster commits asynchronously (`synchronous_commit = off`). PostgreSQL 17 flushes synchronously only for a transaction with an XID that wrote
/// WAL under `synchronous_commit > off`, and a flush to an LSN writes out every earlier WAL record. One such transaction therefore flushes every earlier
/// asynchronous commit; the result is whether the flush position after the commit covers the insert position read after the write.
async fn flush_wal(db: &Db) -> Result<bool> {
    let lease = crate::memory::pg::db::Lease::take(db).await?;
    lease.begin().await?;
    lease.batch_execute("SET LOCAL synchronous_commit = on").await?;
    lease
        .execute(
            "INSERT INTO meta(key, value) VALUES ('state.shutdown_wal_flush', to_jsonb(now()::text))
             ON CONFLICT(key) DO UPDATE SET value = EXCLUDED.value",
            &[],
        )
        .await?;
    #[cfg(test)]
    crate::memory::lifecycle::fences::pass("wal-flush").await;
    let written: String = lease.query_one("SELECT pg_current_wal_insert_lsn()::text", &[]).await?.get(0);
    lease.commit().await?;
    let covered: bool = lease.query_one("SELECT pg_current_wal_flush_lsn() >= $1::text::pg_lsn", &[&written]).await?.get(0);
    lease.release(None).await;
    Ok(covered)
}
