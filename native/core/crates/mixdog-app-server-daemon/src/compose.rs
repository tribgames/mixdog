//! The composition root: builds the [`CoreHandle`] the server serves (protocol.md §2.1).
//!
//! [`compose`] opens the state store, the feeds and the process-level services, hands them to
//! [`crate::compose_flip::real_core`] (the session directory, every domain service and the late cells),
//! and wraps what it returns in [`ComposedCore`]. A method no service claims is a start-up error
//! (`ComposeError::Unclaimed`), and a late cell left unbound is another (`ComposeError::Unbound`,
//! checked before the listener accepts): nothing answers in place of a service.

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use mixdog_core_api::domain::fs::FileService;
use mixdog_core_api::domain::process::ProcessManager;
use mixdog_core_api::feed::ScopedFeeds;
use mixdog_core_base::feed::CoreScopedFeeds;
use mixdog_exthost::DEFAULT_PENDING_CAP;
use mixdog_exthost::ExtHostConfig;
use mixdog_exthost::ExtHostError;
use mixdog_exthost::ExtHostPool;
use mixdog_exthost::RenderBrowserConfig;
use mixdog_exthost::worker_count;
use mixdog_mcp::launcher::SkillRuntime;
use mixdog_services::effort_judge::JudgeTiming;
use mixdog_services::effort_judge::judge::EffortJudgeModel;
use mixdog_services::effort_judge::judge::JudgeOptions;
use mixdog_services::effort_judge::model::{ModelConfig, OrtRuntime};
use mixdog_services::memory::embed::config::EmbedEnv;
use mixdog_services::memory::embed::engine::EmbedConfig;
use mixdog_services::memory::embed::provider::EmbeddingProvider;
use mixdog_services::tidy::process::Processes;
use mixdog_services::tool_state::StateTick;
use mixdog_spawn::LocalProcessManager;
use mixdog_spawn::ProcessConfig;
use mixdog_tools::exec::SkillRuntime as ExecSkillRuntime;
use mixdog_workspace::localfs::LocalFileService;

use crate::catalog::CatalogError;
use crate::catalog::CatalogHost;
use crate::catalog::build_catalog;
use crate::domain_seams::settings_effects::ConfiguredShell;
use crate::exec::Exec;
use crate::exec::build_exec;
use mixdog_core_api::CoreError;
use mixdog_core_api::ops::OpScope;
use mixdog_core_base::ops::CoreOpIndex;
use mixdog_core_base::ops::OpGate;
use mixdog_core_base::ops::StateOpStore;
use mixdog_store::sqlite::DbError;
use mixdog_store::state::CoreState;

use crate::lifecycle::new_instance_id;
use mixdog_app_protocol::limits::Limits;
use mixdog_app_protocol::v2::host::CoreDrainParams;
use mixdog_app_server::HostMedia;
use mixdog_core_api::CoreHandle;
use mixdog_core_api::CoreState as LifecycleState;
use mixdog_core_api::DomainService;
use mixdog_core_api::FeedSource;
use mixdog_core_api::HostMediaSink;
use mixdog_core_api::OpIndex;
use mixdog_core_api::ThreadDirectory;
use mixdog_core_api::ids::FeedEpoch;
use mixdog_core_api::ids::FeedId;
use mixdog_core_base::feed::CoreFeed;
use mixdog_core_base::feed::FeedLimits;
use mixdog_core_base::state::empty_view;
use mixdog_core_domains::domains::DomainsError;
use mixdog_rt::LaneTokens;
use tokio::sync::watch;

/// The feeds' limits (SPEC §3.1): the app feed's 1 MiB ring (a thread feed's is 4 MiB) and `maxSnapshotBytes`.
const FEED_LIMITS: FeedLimits = FeedLimits { ring_bytes: 1 << 20, max_snapshot_bytes: 3 << 20 };
/// Why the core is stopping, as Node words it; written once ([`ComposedCore::set_stop_reason`]).
#[derive(Default)]
pub struct StopReasonCell(std::sync::OnceLock<String>);

impl StopReasonCell {
    /// `None` only before the release (or a `stop`) has said why.
    pub fn get(&self) -> Option<&str> {
        self.0.get().map(String::as_str)
    }
}

type StopStep = std::pin::Pin<Box<dyn Future<Output = ()> + Send>>;

/// The ordered stop steps and the one run of them in progress. A stop that overlaps one in progress awaits that same run (Node's
/// `SessionHost.dispose` hands every caller the one `disposePromise`, `apps/desktop/src/main/session-host.ts:1209-1210`): it never
/// returns before the cleanup has ended, and nothing runs twice. A call after a run has ended runs only the steps registered since.
#[derive(Default)]
pub(crate) struct StopSteps {
    steps: std::sync::Mutex<Vec<(&'static str, StopStep)>>,
    running: std::sync::Mutex<Option<futures::future::Shared<futures::future::BoxFuture<'static, ()>>>>,
    /// A test's wish: each step's start and end on stderr, so of a stop that does not end the last step said to have begun is named.
    #[cfg(test)]
    pub(crate) said: std::sync::atomic::AtomicBool,
}

impl StopSteps {
    pub(crate) fn push(&self, name: &'static str, step: StopStep) {
        self.steps.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push((name, step));
    }

    pub(crate) async fn run(&self) {
        use futures::FutureExt;
        let run = {
            let mut running = self.running.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            match running.as_ref() {
                Some(run) if run.peek().is_none() => run.clone(),
                _ => {
                    let steps = std::mem::take(&mut *self.steps.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
                    #[cfg(test)]
                    let said = self.said.load(std::sync::atomic::Ordering::SeqCst);
                    let run = async move {
                        for (name, step) in steps {
                            tracing::debug!(step = name, "stopping");
                            #[cfg(test)]
                            let began = std::time::Instant::now();
                            #[cfg(test)]
                            if said {
                                eprintln!("[stop] `{name}` begins");
                            }
                            step.await;
                            #[cfg(test)]
                            if said {
                                eprintln!("[stop] `{name}` ended in {:?}", began.elapsed());
                            }
                        }
                    }
                    .boxed()
                    .shared();
                    *running = Some(run.clone());
                    run
                }
            }
        };
        run.await;
    }
}

/// A test's wish, with [`StopSteps::said`]: the parts of a stop step on stderr ([`stop_part`]).
#[cfg(test)]
pub(crate) static STOP_PARTS_SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// One part of a stop step. For a test that asked, its start and its end go to stderr, so of a step that does not end the part it
/// waits in is named.
pub(crate) async fn stop_part<T>(what: &'static str, part: impl std::future::Future<Output = T>) -> T {
    #[cfg(test)]
    if STOP_PARTS_SAID.load(std::sync::atomic::Ordering::SeqCst) {
        let began = std::time::Instant::now();
        eprintln!("[stop-part] {what}: begins");
        let done = part.await;
        eprintln!("[stop-part] {what}: ended in {:?}", began.elapsed());
        return done;
    }
    #[cfg(not(test))]
    let _ = what;
    part.await
}

#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
pub(crate) async fn create_dir(tokens: &LaneTokens, path: PathBuf) -> std::io::Result<()> {
    use mixdog_rt::LaneToken;
    let job = tokens
        .durability_io
        .submit(&tokio_util::sync::CancellationToken::new(), move |_lane| std::fs::create_dir_all(path))
        .map_err(|_| std::io::Error::other("the durability lane is full"))?;
    job.await.map_err(std::io::Error::other)?
}

/// Node's `process.platform` of this host.
fn node_platform() -> &'static str {
    if cfg!(windows) {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    }
}

/// The local models whose status the tool-modules section reports. One `StateTick` is shared, so
/// a change to either bumps the same counter the section publisher watches.
pub struct Models {
    pub tick: StateTick,
    /// Unbuilt only where onnxruntime ships no binding (`OrtRuntime::NoBinding`), as Node has none there.
    pub embeddings: Option<Arc<EmbeddingProvider>>,
    pub effort_judge: Arc<EffortJudgeModel>,
}

/// Graph sessions the embedder keeps: one, as Node's worker ran. Each holds its own copy of the model's weights and
/// activations, and embedding speed is worth less than the memory.
const EMBED_SESSIONS: usize = 1;

/// One service call in flight in the telemetry's count (`activeCalls`); the settle is activity too.
struct CallCount {
    calls: Arc<std::sync::atomic::AtomicU64>,
    telemetry: Arc<crate::telemetry::Telemetry>,
    /// The call's slow-span record, completed with it.
    _span: crate::lifecycle::SpanGuard,
}

impl CallCount {
    fn start(calls: &Arc<std::sync::atomic::AtomicU64>, telemetry: &Arc<crate::telemetry::Telemetry>, span: crate::lifecycle::SpanGuard) -> Self {
        calls.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        telemetry.note_activity();
        Self { calls: calls.clone(), telemetry: telemetry.clone(), _span: span }
    }
}

impl Drop for CallCount {
    fn drop(&mut self) {
        self.calls.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
        self.telemetry.note_activity();
    }
}

/// The work counts of a composed core, read from what the daemon already counts (the calls in flight, and the lifecycle's running work: a `Turn` is a busy
/// session, a `SubAgent` a memory agent in flight), and the sessions `loaded` counts. `queuedCalls` is the transport's queue, which the server crate does not
/// expose to the daemon: it reads 0 here.
fn work_counts(
    lifecycle: Arc<crate::late_lifecycle::LateLifecycle>,
    calls: Arc<std::sync::atomic::AtomicU64>,
    loaded: Arc<dyn Fn() -> usize + Send + Sync>,
) -> Arc<dyn Fn() -> crate::telemetry::WorkCounts + Send + Sync> {
    Arc::new(move || {
        let (mut busy_sessions, mut busy_memory_agents) = (0, 0);
        if let Some(lifecycle) = lifecycle.get() {
            for running in &lifecycle.status().running {
                match running.kind {
                    crate::lifecycle::ActivityKind::Turn => busy_sessions += 1,
                    crate::lifecycle::ActivityKind::SubAgent => busy_memory_agents += 1,
                    _ => {}
                }
            }
        }
        crate::telemetry::WorkCounts {
            active_calls: calls.load(std::sync::atomic::Ordering::Acquire),
            queued_calls: 0,
            busy_sessions,
            busy_memory_agents,
            loaded_sessions: loaded() as u64,
        }
    })
}

/// Reads directory-scoped live-session residency counts and shallow published-buffer bytes for daemon telemetry.
fn session_residency_reader(directory: Arc<mixdog_core_session::session::SessionDirectory>) -> crate::telemetry::SessionResidency {
    Arc::new(move || {
        let snap = directory.residency_snapshot();
        crate::telemetry::SessionResidencySummary {
            loaded_sessions: snap.loaded_sessions,
            live_actors: snap.live_actors,
            teardown_sessions: snap.teardown_sessions,
            live_cells: snap.live_cells,
            published_buffer_bytes: snap.published_buffer_bytes,
        }
    })
}

/// The telemetry of a composed core: its log is the daemon's, kept lag windows go under `<data dir>/profiles`.
fn build_telemetry(
    data_dir: &Path,
    tokens: &LaneTokens,
    log: &crate::daemon_log::DaemonLog,
    stop: &tokio_util::sync::CancellationToken,
    work: Arc<dyn Fn() -> crate::telemetry::WorkCounts + Send + Sync>,
    session_residency: Option<crate::telemetry::SessionResidency>,
) -> Arc<crate::telemetry::Telemetry> {
    crate::telemetry::Telemetry::with_session_residency(
        crate::telemetry::Seams {
            work,
            memory: Arc::new(crate::telemetry::process_memory),
            log: log.line_log(),
            now_ms: Arc::new(crate::daemon_log::system_now_ms),
            pid: std::process::id(),
        },
        Arc::new(crate::telemetry::DiskProfileStore::new(data_dir.to_path_buf())),
        data_dir.join("profiles"),
        tokens.maintenance_io,
        stop.clone(),
        Arc::new(|| serde_json::Value::Null),
        session_residency,
    )
}

/// `CoreWiring.drain_feed`: the `core/drain` notification as the next frame of the app feed, so
/// every attached client gets it in order with the sections. `app` is the section state built over
/// [`ComposedCore::app_feed_core`], the feed's only producer.
pub fn drain_feed(app: Arc<mixdog_core_base::state::SectionFeedState>) -> Arc<dyn Fn(CoreDrainParams) + Send + Sync> {
    Arc::new(move |params| app.notify("core/drain", &params))
}

/// The bundled script runtime, from the install layout: what runs the scripts of users and plugins (skill scripts and the
/// pptxgenjs authoring script; Node's `process.execPath` and package root).
pub struct JsRuntime {
    pub program: PathBuf,
    /// The package root holding `src/skill-script-entry.mjs` and `src/runtime/office/authoring/pptx-script-entry.mjs`.
    pub package_root: PathBuf,
    /// The program is an Electron binary that needs node mode.
    pub electron: bool,
    /// The core executable of the install: the extension host's worker is this program run as `ext-worker`.
    pub core_program: PathBuf,
    /// The script interpreter version as the install metadata recorded it; the doctor does not use it (it probes the interpreter).
    pub node_version: Option<String>,
    /// Compiled for tests only: the worker (program and arguments) a test starts instead of the core executable's `ext-worker`, so a
    /// test that scripts the worker (a frozen clock) is answered by the scripted one.
    #[cfg(test)]
    pub ext_worker: Option<(PathBuf, Vec<std::ffi::OsString>)>,
}

/// The extension host of this install: the core executable run as `ext-worker`. The core's, and the migration's office
/// extractor (`boot`, `mixdogd migrate`) start the same workers.
pub fn ext_host_config(js: &JsRuntime, data_dir: &Path, tokens: &LaneTokens) -> ExtHostConfig {
    let (program, args) = (js.core_program.clone(), vec!["ext-worker".into()]);
    #[cfg(test)]
    let (program, args) = js.ext_worker.clone().unwrap_or((program, args));
    ExtHostConfig {
        program,
        args,
        workers: worker_count(None, std::thread::available_parallelism().map_or(1, |n| n.get())),
        pending_cap: DEFAULT_PENDING_CAP,
        spawn_io: tokens.spawn_io,
        render_browser: RenderBrowserConfig { command: None, profile_root: data_dir.join("render-browser"), no_sandbox: false },
    }
}

#[cfg(test)]
mod acp_session_storage_tests;
#[cfg(test)]
mod acp_session_tests;
#[cfg(test)]
mod bot_send_tests;
#[cfg(test)]
mod checkpoint_retention_tests;
#[cfg(test)]
mod config_watch_tests;
#[cfg(test)]
mod disk_watch_tests;
#[cfg(test)]
mod limits_tests;
#[cfg(test)]
mod maintenance_schedule_tests;
#[cfg(test)]
mod owed_rows_start_tests;
#[cfg(test)]
mod session_project_flow_tests;
#[cfg(test)]
mod state_set_aside_tests;
#[cfg(test)]
mod storage_stop_tests;
#[cfg(test)]
mod unconverted_delete_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// The config every test composes with: a fresh `Outgoing` (no desktop connected), the mock ownership, the fixture JS runtime, and the data
    /// directory in the test's own `dir` (`compose_test_support::data_in`: the PostgreSQL runtime is installed into it). The test runs in a child
    /// process of its own (`compose_test_support::in_child`).
    pub(super) fn config(dir: &Path, log: crate::daemon_log::DaemonLog, stop: tokio_util::sync::CancellationToken) -> ComposeConfig {
        config_in(&crate::compose_test_support::data_in(dir), dir, log, stop)
    }

    /// [`config`] over a data directory of the caller's own (with the runtime installed in it).
    pub(super) fn config_in(data: &Path, dir: &Path, log: crate::daemon_log::DaemonLog, stop: tokio_util::sync::CancellationToken) -> ComposeConfig {
        ComposeConfig {
            rebuild: Default::default(),
            data_dir: data.to_path_buf(),
            user_data_dir: dir.join("userdata"),
            runtime_root: dir.join("runtime"),
            js_runtime: crate::js_runtime::fixture(dir),
            ort_library: OrtRuntime::NoBinding,
            outgoing: mixdog_app_server::Outgoing::new(),
            ownership: Arc::new(mixdog_core_api::domain::mock::MockOwnership::default()),
            log,
            stop,
            catalog_http: crate::compose_test_support::offline_http(),
            agent_presets: Vec::new(),
            acp_data_dir: None,
            #[cfg(test)]
            pg_install: None,
        }
    }

    /// [`config_in`] for a test that composes without installing PostgreSQL: an install attempt fails with `why`.
    pub(super) fn config_without_postgres(
        data: &Path,
        dir: &Path,
        log: crate::daemon_log::DaemonLog,
        stop: tokio_util::sync::CancellationToken,
        why: &'static str,
    ) -> ComposeConfig {
        // These tests end in seconds; on the macOS runners some ended every stop step and then never ended, a different test each run.
        crate::compose_test_support::report_threads_if_still_running(std::time::Duration::from_secs(60));
        ComposeConfig {
            pg_install: Some(Arc::new(move |_| Box::pin(async move { Err(mixdog_services::memory::error::MemoryError::Runtime(why.into())) }))),
            ..config_in(data, dir, log, stop)
        }
    }

    /// A cell left unbound fails startup, naming it; once every cell is bound the check passes.
    #[test]
    fn startup_fails_when_a_late_cell_is_left_unbound() {
        use mixdog_core::run_host::late::Bound;
        struct Cell(&'static str, bool);
        impl Bound for Cell {
            fn cell(&self) -> &'static str {
                self.0
            }
            fn is_bound(&self) -> bool {
                self.1
            }
        }
        let bound = Cell("setup ui surface", true);
        let left = Cell("local dialer", false);
        let error = verify_bound(&[&bound, &left]).unwrap_err();
        assert!(matches!(error, ComposeError::Unbound { cell: "local dialer" }));
        assert_eq!(verify_bound(&[&bound, &left]).unwrap_err().to_string(), "the local dialer was not bound before the server accepted connections");
        assert!(verify_bound(&[&bound, &Cell("local dialer", true)]).is_ok());
    }
    /// The release procedure runs the final barriers in registration order, then (after the
    /// extension host has closed) the stop steps; neither runs twice.
    #[test]
    #[ignore = "integration: composes the real core, which needs a bundled Postgres runtime (MIXDOG_PG_RUNTIME); no network"]
    fn release_runs_the_barriers_then_the_stop_steps_once() {
        crate::compose_test_support::in_child(
            module_path!(),
            "release_runs_the_barriers_then_the_stop_steps_once",
            tokio::runtime::Builder::new_multi_thread(),
            |dir| async move {
                let log =
                    crate::daemon_log::DaemonLog::new(dir.join("daemon.log"), mixdog_rt::testing::tokens().maintenance_io, mixdog_rt::CancellationToken::new());
                let core = compose(&mixdog_rt::testing::tokens(), config(&dir, log, mixdog_rt::CancellationToken::new())).await.unwrap();
                let order = Arc::new(std::sync::Mutex::new(Vec::<&'static str>::new()));
                for name in ["first", "second"] {
                    let order = order.clone();
                    core.on_final_barrier(name, Arc::new(move || order.lock().unwrap().push(name)));
                }
                let steps = order.clone();
                core.on_stop("step", async move { steps.lock().unwrap().push("step") });
                // The release states the reason before its first step (`release_started`); the directory's and the channels' steps read it.
                core.set_stop_reason("test");
                crate::compose_test_support::on_current_thread(async move {
                    core.run_final_barriers();
                    core.run_stop_steps().await;
                    core.run_final_barriers();
                    core.run_stop_steps().await;
                })
                .await;
                assert_eq!(*order.lock().unwrap(), ["first", "second", "step"]);
            },
        );
    }

    /// Closing is requested when the release begins, before any budgeted step: whether a later step runs over its budget (and so skips
    /// the stop steps, with the late session-directory step) cannot matter to the warm-ups waiting on the close.
    #[test]
    #[ignore = "integration: composes the real core, which needs a bundled Postgres runtime (MIXDOG_PG_RUNTIME); no network"]
    #[allow(
        clippy::disallowed_methods,
        reason = "Test-only exit recorder waits on a blocking fixture signal while the independent lifecycle release completes"
    )]
    fn the_release_has_requested_closing_before_its_first_budgeted_step() {
        crate::compose_test_support::in_child(
            module_path!(),
            "the_release_has_requested_closing_before_its_first_budgeted_step",
            tokio::runtime::Builder::new_multi_thread(),
            |dir| async move {
                use crate::lifecycle::testing::Recorder;
                use crate::lifecycle::{CorePort, DrainNotice, Lifecycle, LifecycleConfig, Ports, ReleaseBudgets, Running};
                use std::sync::atomic::{AtomicBool, Ordering};
                use std::time::Duration;

                /// The recorder, except that the release states its reason to the real core (as `serving.rs` wires `release_started`), and
                /// the first budgeted step (`finalBarriers`) notes whether closing was already requested when it started.
                struct Entry {
                    core: Arc<ComposedCore>,
                    inner: Arc<Recorder>,
                    requested_at_first_step: Arc<AtomicBool>,
                }
                impl CorePort for Entry {
                    fn drain_notice(&self, notice: &DrainNotice) {
                        self.inner.drain_notice(notice);
                    }
                    fn health(&self, stalled_ms: u64) {
                        self.inner.health(stalled_ms);
                    }
                    fn cancel_running(&self, running: &[Running]) {
                        self.inner.cancel_running(running);
                    }
                    fn cut_new_tasks(&self) {
                        self.inner.cut_new_tasks();
                    }
                    fn release_decision(&self, pid: u32) {
                        self.inner.release_decision(pid);
                    }
                    fn release_started(&self, reason: &str) {
                        self.core.set_stop_reason(reason);
                    }
                    fn final_barriers(&self) {
                        self.requested_at_first_step.store(self.core.real.close_requested.is_cancelled(), Ordering::SeqCst);
                        self.inner.final_barriers();
                    }
                    fn close_connections(&self) {
                        self.inner.close_connections();
                    }
                    fn close_ext_host(&self) {
                        self.inner.close_ext_host();
                    }
                    fn close_data_handles(&self, drain: &crate::lifecycle::ManagedDrain) {
                        self.inner.close_data_handles(drain);
                    }
                    fn flush_log(&self) {
                        self.inner.flush_log();
                    }
                }

                let log =
                    crate::daemon_log::DaemonLog::new(dir.join("daemon.log"), mixdog_rt::testing::tokens().maintenance_io, mixdog_rt::CancellationToken::new());
                let core = Arc::new(compose(&mixdog_rt::testing::tokens(), config(&dir, log, mixdog_rt::CancellationToken::new())).await.unwrap());
                assert!(!core.real.close_requested.is_cancelled());
                let requested_at_first_step = Arc::new(AtomicBool::new(false));
                let recorder = Arc::new(Recorder::default());
                let ample = Duration::from_secs(3600);
                let budgets = ReleaseBudgets {
                    final_barriers: ample,
                    close_connections: ample,
                    close_ext_host: ample,
                    record_exit: ample,
                    withdraw_discovery: ample,
                    close_data_handles: ample,
                };
                let lifecycle = Lifecycle::with_grace(
                    LifecycleConfig { instance_id: "instance-1".into(), version: "1.4.6".into(), runtime_root: dir.clone() },
                    Ports {
                        core: Arc::new(Entry { core: core.clone(), inner: recorder.clone(), requested_at_first_step: requested_at_first_step.clone() }),
                        discovery: recorder.clone(),
                        exiter: recorder.clone(),
                    },
                    budgets,
                    crate::lifecycle::ClientGrace::immediate(),
                    crate::lifecycle::testing::ManualTimer::new(),
                );
                lifecycle.set_serving().unwrap();
                drop(lifecycle.connection(crate::lifecycle::ClientKind::Session));
                // wait_exit blocks the thread; the release runs on its own.
                tokio::task::spawn_blocking({
                    let recorder = recorder.clone();
                    move || recorder.wait_exit()
                })
                .await
                .unwrap();
                assert!(requested_at_first_step.load(Ordering::SeqCst), "closing was already requested when the first budgeted step started");
            },
        );
    }

    /// A core composed for `mixdog exec` binds its in-process lifecycle before its first request: the request is counted and the daemon log
    /// has no "admitted before the lifecycle was bound" line (Node's exec writes nothing of the kind). Unbound, the line is written.
    #[test]
    #[ignore = "integration: composes the real core, which needs a bundled Postgres runtime (MIXDOG_PG_RUNTIME); no network"]
    #[allow(clippy::disallowed_methods, reason = "reads the log file the test just had written")]
    fn an_exec_core_counts_its_requests_and_logs_no_unbound_lifecycle() {
        crate::compose_test_support::in_child(
            module_path!(),
            "an_exec_core_counts_its_requests_and_logs_no_unbound_lifecycle",
            tokio::runtime::Builder::new_multi_thread(),
            |dir| async move {
                let stop = tokio_util::sync::CancellationToken::new();
                let log = crate::daemon_log::DaemonLog::new(dir.join("daemon.log"), mixdog_rt::testing::tokens().maintenance_io, stop.clone());
                log.enable_file_logging();
                let core = compose(&mixdog_rt::testing::tokens(), config(&dir, log, stop)).await.unwrap();
                core.late_lifecycle().bind_in_process().unwrap();
                let before = core.late_lifecycle().get().unwrap().status().seq_of_snapshot;
                let guard = core.request_started("thread/list", &serde_json::json!({}));
                assert!(core.late_lifecycle().get().unwrap().status().seq_of_snapshot > before, "the request is counted by the lifecycle");
                drop(guard);
                core.flush_log().await;
                // A log with no line in it was never created.
                let text = std::fs::read_to_string(dir.join("daemon.log")).unwrap_or_default();
                assert!(!text.contains("admitted before the lifecycle was bound"), "{text}");
            },
        );
    }

    /// The stop procedure writes the log out before the run token ends: a line a step logs is on disk when it returns.
    #[test]
    #[ignore = "integration: composes the real core, which needs a bundled Postgres runtime (MIXDOG_PG_RUNTIME); no network"]
    #[allow(clippy::disallowed_methods, reason = "reads the log file the test just had written")]
    fn the_stop_steps_flush_the_daemon_log_and_then_end_the_run_token() {
        crate::compose_test_support::in_child(
            module_path!(),
            "the_stop_steps_flush_the_daemon_log_and_then_end_the_run_token",
            tokio::runtime::Builder::new_multi_thread(),
            |dir| async move {
                let stop = tokio_util::sync::CancellationToken::new();
                let log = crate::daemon_log::DaemonLog::new(dir.join("daemon.log"), mixdog_rt::testing::tokens().maintenance_io, stop.clone());
                log.enable_file_logging();
                let core = compose(&mixdog_rt::testing::tokens(), config(&dir, log.clone(), stop.clone())).await.unwrap();
                let writer = log.clone();
                core.on_stop("log a line", async move { writer.log("closing") });
                assert!(!stop.is_cancelled());
                core.set_stop_reason("test");
                crate::compose_test_support::on_current_thread(async move { core.run_stop_steps().await }).await;
                assert!(stop.is_cancelled());
                let text = std::fs::read_to_string(dir.join("daemon.log")).unwrap();
                assert!(text.contains("[daemon] closing"), "{text}");
            },
        );
    }
}

#[cfg(test)]
mod telemetry_work_tests {
    use std::sync::atomic::AtomicU64;
    use std::sync::atomic::Ordering;

    use mixdog_core_api::ids::ThreadId;
    use mixdog_core_session::session::CoreWork;

    use super::*;
    use crate::lifecycle::ActivityInfo;
    use crate::lifecycle::ActivityKind;
    use crate::lifecycle::MEMORY_AGENT_ACTIVITY_CHANGED;
    use crate::lifecycle::testing::fixture;
    use crate::telemetry::WorkCounts;

    #[test]
    fn the_work_counts_read_the_calls_and_the_lifecycles_running_work() {
        let fx = fixture();
        fx.lifecycle.set_serving().unwrap();
        let late = Arc::new(crate::late_lifecycle::LateLifecycle::default());
        let calls = Arc::new(AtomicU64::new(0));
        let loaded = Arc::new(AtomicU64::new(0));
        let work = work_counts(late.clone(), calls.clone(), {
            let loaded = loaded.clone();
            Arc::new(move || loaded.load(Ordering::Acquire) as usize)
        });
        assert_eq!(work(), WorkCounts::default(), "nothing is counted before the bind");
        late.bind(fx.lifecycle.clone()).unwrap();
        calls.store(2, Ordering::Release);
        loaded.store(3, Ordering::Release);
        let turn = late.busy(&ThreadId::from("thread-1"), "a turn");
        let memory = late.begin_work(
            ActivityInfo { kind: ActivityKind::SubAgent, thread_id: None, turn_id: None, title: "memory agent".into() },
            MEMORY_AGENT_ACTIVITY_CHANGED,
        );
        assert_eq!(work(), WorkCounts { active_calls: 2, queued_calls: 0, busy_sessions: 1, busy_memory_agents: 1, loaded_sessions: 3 });
        drop(turn);
        drop(memory);
        calls.store(0, Ordering::Release);
        loaded.store(0, Ordering::Release);
        assert_eq!(work(), WorkCounts::default());
    }

    #[tokio::test]
    async fn a_call_counts_from_its_start_to_its_settle_and_is_activity_at_both() {
        let dir = tempfile::tempdir().unwrap();
        let tokens = mixdog_rt::testing::tokens();
        let stop = tokio_util::sync::CancellationToken::new();
        let log = crate::daemon_log::DaemonLog::new(dir.path().join("daemon.log"), tokens.maintenance_io, stop.clone());
        let calls = Arc::new(AtomicU64::new(0));
        let lines = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let sink = lines.clone();
        let work = {
            let calls = calls.clone();
            Arc::new(move || WorkCounts { active_calls: calls.load(Ordering::Acquire), ..WorkCounts::default() }) as Arc<dyn Fn() -> WorkCounts + Send + Sync>
        };
        let telemetry = crate::telemetry::Telemetry::new(
            crate::telemetry::Seams {
                work,
                memory: Arc::new(|| crate::telemetry::MemoryUsage { rss_bytes: Some(1), heap_bytes: None }),
                log: Arc::new(move |line| sink.lock().unwrap().push(line.to_owned())),
                now_ms: Arc::new(|| 0),
                pid: 1,
            },
            Arc::new(crate::telemetry::DiskProfileStore::new(dir.path().to_path_buf())),
            dir.path().join("profiles"),
            tokens.maintenance_io,
            stop,
            Arc::new(|| serde_json::Value::Null),
        );
        let spans = crate::lifecycle::SlowSpans::new(log.line_log());
        let call = CallCount::start(&calls, &telemetry, spans.begin("thread/list".into()));
        assert_eq!(calls.load(Ordering::Acquire), 1);
        telemetry.tick(crate::telemetry::LagWindow::default());
        assert!(lines.lock().unwrap().last().unwrap().contains("activeCalls=1"), "the start is activity of the window");
        drop(call);
        assert_eq!(calls.load(Ordering::Acquire), 0);
        telemetry.tick(crate::telemetry::LagWindow::default());
        assert!(lines.lock().unwrap().last().unwrap().contains("activeCalls=0"), "the settle is activity of the next window");
    }

    #[tokio::test(start_paused = true)]
    async fn session_residency_reader_tracks_loaded_actor_and_cell_counts() {
        let rig = mixdog_core_session::session::testing::Rig::new();
        let directory = Arc::new(mixdog_core_session::session::SessionDirectory::new(rig.deps()));
        let read = session_residency_reader(directory.clone());
        assert_eq!(read(), crate::telemetry::SessionResidencySummary::default());

        let handle = mixdog_core_session::session::tests::start_thread(&directory).await;
        assert_eq!(directory.loaded_count(), 1);
        let live = read();
        assert_eq!((live.loaded_sessions, live.live_actors, live.teardown_sessions, live.live_cells), (1, 1, 0, 1));

        drop(handle);
        directory.shutdown().await;
        assert_eq!(read(), crate::telemetry::SessionResidencySummary::default());
    }

    #[tokio::test(start_paused = true)]
    async fn composed_telemetry_populates_loaded_sessions_from_session_residency_reader() {
        let dir = tempfile::tempdir().unwrap();
        let tokens = mixdog_rt::testing::tokens();
        let stop = tokio_util::sync::CancellationToken::new();
        let late = Arc::new(crate::late_lifecycle::LateLifecycle::default());
        let calls = Arc::new(AtomicU64::new(0));
        let rig = mixdog_core_session::session::testing::Rig::new();
        let directory = Arc::new(mixdog_core_session::session::SessionDirectory::new(rig.deps()));
        let work = work_counts(late, calls, Arc::new(|| 0));
        let lines = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let sink = lines.clone();
        let telemetry = crate::telemetry::Telemetry::with_session_residency(
            crate::telemetry::Seams {
                work: work.clone(),
                memory: Arc::new(|| crate::telemetry::MemoryUsage { rss_bytes: Some(1), heap_bytes: None }),
                log: Arc::new(move |line| sink.lock().unwrap().push(line.to_owned())),
                now_ms: Arc::new(|| 0),
                pid: 1,
            },
            Arc::new(crate::telemetry::DiskProfileStore::new(dir.path().to_path_buf())),
            dir.path().join("profiles"),
            tokens.maintenance_io,
            stop,
            Arc::new(|| serde_json::Value::Null),
            Some(session_residency_reader(directory.clone())),
        );

        let handle = mixdog_core_session::session::tests::start_thread(&directory).await;
        assert_eq!(work().loaded_sessions, 0, "work_counts does not scan SessionDirectory");
        telemetry.note_activity();
        telemetry.tick(crate::telemetry::LagWindow::default());
        let line = lines.lock().unwrap().last().cloned().expect("active telemetry line");
        assert!(line.contains("loadedSessions=1 liveActors=1 teardownSessions=0 liveCells=1 sessionPublishedBufBytes="), "unexpected line: {line}");

        drop(handle);
        directory.shutdown().await;
        telemetry.note_activity();
        telemetry.tick(crate::telemetry::LagWindow::default());
        let after = lines.lock().unwrap().last().cloned().expect("post-shutdown telemetry line");
        assert!(after.contains("loadedSessions=0 liveActors=0 teardownSessions=0 liveCells=0 sessionPublishedBufBytes=0"), "unexpected line: {after}");
    }
}

/// The non-thread op scopes (protocol §9.2); each has a gate over its rows in state/core.sqlite.
pub(crate) const OP_SCOPES: [&str; 24] = [
    "config",
    "account",
    "agent",
    "project",
    "media",
    "channel",
    "mcp",
    "skills",
    "plugins",
    "localProvider",
    "terminal",
    "git",
    "remoteAccess",
    "core",
    "workflow",
    "notify",
    "room",
    "thread",
    "update",
    "diagnostics",
    "feedback",
    "instructions",
    "storage",
    "stats",
];
pub struct ComposeConfig {
    /// This boot's index rebuild reporter (`DiscoveryPublication::rebuild_progress`): the catalog index open advances it, and the discovery document names it.
    pub rebuild: Arc<mixdog_store::sqlite::RebuildProgress>,
    pub data_dir: PathBuf,
    /// The desktop profile folder (editor backups, `User/settings.json`).
    pub user_data_dir: PathBuf,
    /// The runtime root (`discovery::runtime_root`): the channel remote intent lives there, as in Node.
    pub runtime_root: PathBuf,
    pub js_runtime: JsRuntime,
    /// The ONNX Runtime shared library (install layout), or that the platform has no binding.
    pub ort_library: OrtRuntime,
    /// The server's connection table (`Outgoing`), built before the core. It is the host channel the browser, visualize and model-proxy services forward through, the
    /// claimed channel and desktop presence the secret fill and the terminal tool ask, the notifier of `modelProxy/run/event`, the sink of server requests.
    pub outgoing: Arc<mixdog_app_server::Outgoing>,
    /// The data-directory lock (`startup::Started.ownership`): every log writer revalidates it before it writes, and a failed check fences the core.
    pub ownership: Arc<dyn mixdog_core_api::domain::ownership::Ownership>,
    /// The one daemon log, built where the daemon starts (`serve`): the real core hands it to every writer (the quota resume timer, ...).
    pub log: crate::daemon_log::DaemonLog,
    /// The daemon's run token, the one `log` holds. The stop procedure cancels it after the last stop step.
    pub stop: tokio_util::sync::CancellationToken,
    /// The catalog's HTTP client (models.dev and LiteLLM fetches): the real one in the daemon (catalog::production_http), a client that cannot connect in tests.
    pub catalog_http: Arc<dyn mixdog_ai::transport::http::HttpSend>,
    /// The ACP agents a session's route can name (the `acpAgents` feature): the shipped ones (`acp_tools::builtin_presets`) in the daemon,
    /// a fake agent's in a test.
    pub agent_presets: Vec<mixdog_acp::preset::AgentPreset>,
    /// The ACP agents' own folder where it is not this data folder's (`acp_tools::acp_data_dir`): a run's core (`mixdog exec`)
    /// uses the host's, which holds the builds the app installed and the sign-ins it keeps.
    pub acp_data_dir: Option<PathBuf>,
    /// Compiled for tests only (the daemon always runs the bundled runtime's download). What runs when the memory database is first used to bring the PostgreSQL runtime: None in the daemon (the bundled runtime's download, nsureRuntime), a held or failing install in a test.
    #[cfg(test)]
    pub pg_install: Option<mixdog_services::memory::boot::PgInstall>,
}

pub struct ComposedCore {
    /// What the real composition built: the session directory, the domain services, the late cells and what the stop procedure holds.
    real: crate::compose_flip::Real,
    /// The core's state as the lifecycle publishes it (`serving::start` follows the lifecycle into it); the admission of a request reads it.
    state: watch::Sender<LifecycleState>,
    /// The wire limits this core was composed with: what its services were built from and what the server advertises.
    limits: Limits,
    /// The real [HostMediaSink]; the browser view binds its stream targets here.
    host_media: Arc<HostMedia>,
    app_feed: Arc<CoreFeed>,
    /// The app feed's one section state, built here: `serving::start` takes it (a second one over the same feed would split the lifecycle's sections
    /// from the session deletion's notifications), and the real core's `SessionDeletion` holds it.
    sections: Arc<mixdog_core_base::state::SectionFeedState>,
    /// Every scoped feed a service created, found by id for `feed/subscribe`.
    feed_index: Arc<CoreScopedFeeds>,
    ops: CoreOpIndex,
    exec: Exec,
    ext_host: Arc<ExtHostPool>,
    file_service: Arc<dyn FileService>,
    catalog: CatalogHost,
    tidy_processes: Processes,
    /// The concrete manager behind `processes`/`tidy_processes` (it is `Clone`): the process and terminal services take it by value.
    local_processes: LocalProcessManager,
    /// The one shell registry and kill route of the process (exec.runtime).
    shell_control: Arc<mixdog_tools::exec::ShellControl>,
    stop_steps: StopSteps,
    final_barriers: std::sync::Mutex<Vec<(&'static str, crate::lifecycle::Hook)>>,
    /// The daemon log and the run token it holds: the stop procedure flushes the one, then cancels the other.
    log: crate::daemon_log::DaemonLog,
    stop: tokio_util::sync::CancellationToken,
    /// Node's text of why the core is stopping (`daemon.mjs:272` `shutdown(reason)`), set once by the release before its first step; the stop steps read it.
    stop_reason: Arc<StopReasonCell>,
    /// The memory and work line of the log and the lag sampler ([`Self::start_telemetry`]), and the service calls in flight it counts.
    telemetry: Arc<crate::telemetry::Telemetry>,
    calls_in_flight: Arc<std::sync::atomic::AtomicU64>,
    /// The slow calls and the work counts a stall line names ([`Self::stall_description`]).
    stall_description: crate::lifecycle::StallDescription,
    telemetry_started: std::sync::atomic::AtomicBool,
    /// Replay-only: the service of `replay/storesSettled`.
    #[cfg(feature = "replay-controls")]
    stores_settled: crate::replay_stores_settled::StoresSettled,
}
impl CoreHandle for ComposedCore {
    fn threads(&self) -> &dyn ThreadDirectory {
        self.real.directory.as_ref()
    }

    fn app_feed(&self) -> Arc<dyn FeedSource> {
        self.app_feed.clone()
    }

    fn scoped_feed(&self, id: &FeedId) -> Option<Arc<dyn FeedSource>> {
        self.feed_index.find(id)
    }

    fn ops(&self) -> &dyn OpIndex {
        &self.ops
    }

    fn domain_for(&self, method: &str) -> Option<&dyn DomainService> {
        #[cfg(feature = "replay-controls")]
        if method == mixdog_app_server::REPLAY_STORES_SETTLED {
            return Some(&self.stores_settled);
        }
        self.real.domains.get(method)
    }

    fn host_media(&self) -> &dyn HostMediaSink {
        self.host_media.as_ref()
    }

    fn lifecycle(&self) -> watch::Receiver<LifecycleState> {
        self.state.subscribe()
    }

    fn connection_closed(&self, connection: mixdog_core_api::ids::ConnectionId) {
        self.real.connection_owners.connection_closed(connection, &self.log);
        self.real.late_lifecycle.client_closed(connection);
    }

    fn connection_opened(
        &self,
        connection: mixdog_core_api::ids::ConnectionId,
        origin: mixdog_protocol::Origin,
        device: &str,
        kind: mixdog_protocol::ConnectionKind,
    ) -> String {
        let stamped = crate::domain_seams::remote::register_local(&self.real.remote.registry, connection, origin, device, kind);
        if let Err(said) = self.real.late_lifecycle.client_opened(connection, origin, kind) {
            self.log.log(said);
        }
        stamped
    }

    fn request_started(&self, method: &str, params: &serde_json::Value) -> mixdog_core_api::handle::RequestGuard {
        // Node's `reportingIdleActivity`: the start and the settle of every call are activity of the telemetry window.
        let counted = CallCount::start(&self.calls_in_flight, &self.telemetry, self.stall_description.spans.begin(method.to_owned()));
        let held: mixdog_core_api::handle::RequestGuard = match self.real.late_lifecycle.get() {
            // A new task is host logic in Node: a stop request cuts it instead of waiting for it (`Lifecycle::begin_new_task`).
            Some(lifecycle) if method == "thread/start" && mixdog_core_session::session::new_task::starts_new_task(params) => {
                Box::new(lifecycle.begin_new_task())
            }
            Some(lifecycle) => Box::new(lifecycle.begin_call()),
            // A startup bug (the listener accepts only after the bind): said, not silently left out of the count.
            None => {
                self.log.log("a request was admitted before the lifecycle was bound; it is not counted");
                Box::new(())
            }
        };
        Box::new((held, counted))
    }
}
/// `process.env` as the services read it.
fn process_env() -> mixdog_core::run_host::run_seams::EnvReader {
    Arc::new(|name: &str| std::env::var(name).ok())
}

#[derive(Debug, thiserror::Error)]
pub enum ComposeError {
    #[error("opening the session catalog index: {0}")]
    CatalogIndex(String),
    #[error("resolving the OpenAI OAuth credential file: {0}")]
    AccountFile(String),
    #[error("starting the core folder watcher: {0}")]
    Watcher(String),
    #[error("starting the memory stack: {0}")]
    MemoryRuntime(String),
    #[error("starting the provider catalog: {0}")]
    Catalog(CatalogError),
    #[error("writing the skill launchers: {0}")]
    Launcher(std::io::Error),
    #[error("resolving the default shell: {0}")]
    Shell(std::io::Error),
    #[error("preparing the effort judge model: {0}")]
    EffortJudge(mixdog_services::model_install::InstallError),
    #[error("starting the extension host: {0}")]
    ExtHost(ExtHostError),
    /// Table methods no composed service claims: the core serves nothing in their place (no mock stands in for them).
    #[error("table methods no service claims: {methods:?}")]
    Unclaimed { methods: Vec<&'static str> },
    /// Opening the rooms at start (the interrupted-exchange recover).
    #[error("starting the rooms: {0}")]
    Rooms(String),
    #[error("classifying bots before home history migration: {0}")]
    BotCutover(String),
    #[error("{0}")]
    Config(String),
    #[error("no home directory")]
    NoHome,
    #[error("reading the voice runtime manifest: {0}")]
    VoiceManifest(String),
    #[error("the {0} was bound twice")]
    AlreadyBound(&'static str),
    #[error("composing the domain services: {0}")]
    ComposeDomains(crate::compose_domains::ComposeDomainsError),
    #[error("starting the process services: {0}")]
    Process(std::io::Error),
    #[error("starting remote access: {0}")]
    Remote(String),
    #[error("reading the channels' webhook configuration: {0}")]
    Channels(String),
    #[error("settling the stale agent workers: {0}")]
    AgentRecover(String),
    #[error("loading the providers of the config: {0}")]
    Providers(String),
    #[error("opening the quota resume store: {0}")]
    QuotaResume(mixdog_core_base::quota_resume::QuotaError),
    #[error("opening the prompt-cache warm store: {0}")]
    WarmStore(std::io::Error),
    #[error("{0}")]
    SurfaceVariant(mixdog_core::run_host::agent_variants::VariantError),
    #[error("building the session directory: {0}")]
    TurnPath(mixdog_core::run_host::turn_path::TurnPathError),
    #[error("starting the workspace service: {0:?}")]
    Workspace(mixdog_workspace::error::WsError),
    #[error(transparent)]
    Domains(#[from] DomainsError),
    #[error("the {cell} was not bound before the server accepted connections")]
    Unbound { cell: &'static str },
    #[error("creating the state directory: {0}")]
    StateDir(std::io::Error),
    #[error("opening state/core.sqlite: {0:?}")]
    State(DbError),
    #[error("opening the op gate of `{scope}`: {error:?}")]
    OpGate { scope: &'static str, error: CoreError },
}
/// Startup check of the late cells: every one bound, or `ComposeError::Unbound` naming the first that
/// is not. Compose runs it once the directory and the seams that wait for it are bound;
/// `serving::start` runs it for the local dialer before the listener accepts.
pub fn verify_bound(cells: &[&dyn mixdog_core::run_host::late::Bound]) -> Result<(), ComposeError> {
    mixdog_core::run_host::late::require(cells).map_err(|unbound| ComposeError::Unbound { cell: unbound.cell })
}
pub(crate) fn build_models(tokens: &LaneTokens, data_dir: &Path, ort_library: OrtRuntime, processes: &Processes) -> Result<Models, ComposeError> {
    let tick = StateTick::default();
    let embed_env = EmbedEnv::from_process();
    let embeddings = match &ort_library {
        OrtRuntime::Library(library) => Some(Arc::new(
            EmbeddingProvider::with_tick(
                EmbedConfig {
                    model_id: embed_env.model_id(),
                    // Node's model cache (`MODEL_CACHE_DIR = join(resolvePluginData(), 'memory-models')`, embedding-worker.mjs:80), where 1.4.5
                    // left the installed model. `models` is the effort judge's folder: looked for there, the embedding model read as not
                    // installed and no memory was embedded since the core took over.
                    cache_dir: data_dir.join("memory-models"),
                    ort_library: library.clone(),
                    dtype: embed_env.dtype.clone(),
                    sessions: EMBED_SESSIONS,
                    lane: tokens.cpu_bulk,
                },
                tick.clone(),
            )
            .with_compaction(mixdog_services::memory::embed::compress::compact_with(processes.clone())),
        )),
        OrtRuntime::NoBinding => None,
    };
    let effort_judge = EffortJudgeModel::with_options(
        ModelConfig::for_core(data_dir, ort_library),
        mixdog_services::effort_judge::JudgeLanes::of(tokens),
        // A step's judgment waits as a turn's: Node's step path calls `judgeTurn` too.
        JudgeOptions { tick: tick.clone(), timing: JudgeTiming::from_env(&|name| std::env::var(name).ok()), ..JudgeOptions::default() },
    )
    .map_err(ComposeError::EffortJudge)?;
    Ok(Models { tick, embeddings, effort_judge })
}
pub async fn compose(tokens: &LaneTokens, config: ComposeConfig) -> Result<ComposedCore, ComposeError> {
    compose_interruptible(tokens, config, tokio_util::sync::CancellationToken::new()).await
}
/// [`compose`], whose slow waits (the PostgreSQL install and start) end when `interrupt` is cancelled: `serve` cancels it when a stop arrives meanwhile. A composition that
/// fails, interrupted or not, gives back what it had acquired before it returns the error (`Acquired`), so no PostgreSQL is left running.
pub async fn compose_interruptible(
    tokens: &LaneTokens,
    config: ComposeConfig,
    interrupt: tokio_util::sync::CancellationToken,
) -> Result<ComposedCore, ComposeError> {
    // The core's wire limits are constructed here, once: the composed services read them from it (`Built.limits`) and the server
    // that serves the core advertises the same value (`Running::build` reads `ComposedCore::limits`).
    compose_with_limits(tokens, config, interrupt, Limits::default()).await
}
/// [`compose_interruptible`] for the wire limits `limits`: the one value the services and the advertisement both take.
pub async fn compose_with_limits(
    tokens: &LaneTokens,
    config: ComposeConfig,
    interrupt: tokio_util::sync::CancellationToken,
    limits: Limits,
) -> Result<ComposedCore, ComposeError> {
    compose_inner(tokens, config, interrupt, limits, None).await
}

pub(crate) struct Cutover {
    pub legacy_homes: Arc<LegacyHomes>,
    /// Signals that migrated-session arrival has been installed on the directory.
    pub sessions_bound: tokio_util::sync::CancellationToken,
}

pub(crate) type LegacyHomes = std::collections::BTreeMap<String, mixdog_core_session::session::agent_evidence::HomeEvidence>;

pub(crate) async fn compose_for_cutover(
    tokens: &LaneTokens,
    config: ComposeConfig,
    interrupt: tokio_util::sync::CancellationToken,
    cutover: Option<Cutover>,
) -> Result<ComposedCore, ComposeError> {
    compose_inner(tokens, config, interrupt, Limits::default(), cutover).await
}

async fn compose_inner(
    tokens: &LaneTokens,
    config: ComposeConfig,
    interrupt: tokio_util::sync::CancellationToken,
    limits: Limits,
    cutover: Option<Cutover>,
) -> Result<ComposedCore, ComposeError> {
    let ComposeConfig {
        rebuild,
        data_dir,
        user_data_dir,
        runtime_root,
        js_runtime,
        ort_library,
        outgoing,
        ownership,
        log,
        stop,
        catalog_http,
        agent_presets,
        acp_data_dir,
        #[cfg(test)]
        pg_install,
    } = config;
    let data_dir = data_dir.as_path();
    log.boot_mark("compose-start");
    let (state, set_aside) = open_core_state(tokens, data_dir, &log).await?;
    let feed_index = Arc::new(CoreScopedFeeds::new(FEED_LIMITS, tokens.cpu_interactive));
    let scoped_feeds: Arc<dyn ScopedFeeds> = feed_index.clone();
    let js = &js_runtime;
    // The `mixdog-skill-node` launchers start the core executable as `skill-run`: it runs a shipped script itself and hands any
    // other script to the install's script interpreter.
    let core_program = js.core_program.to_string_lossy().into_owned();
    let skill_runtime =
        ExecSkillRuntime { platform: node_platform().to_owned(), interpreter: core_program.clone(), entry: "skill-run".to_owned(), electron: false };
    let skills = SkillRuntime::new(core_program, "skill-run", false);
    let skill_launcher_dir = skills.ensure_dir(tokens.durability_io, data_dir).await.map_err(ComposeError::Launcher)?;
    let ext_host = Arc::new(ExtHostPool::new(ext_host_config(js, data_dir, tokens)).map_err(ComposeError::ExtHost)?);
    let local_processes = LocalProcessManager::new(tokens.spawn_io, ProcessConfig::default());
    let process_manager: Arc<dyn ProcessManager> = Arc::new(local_processes.clone());
    let tidy_processes = Processes::new(process_manager.clone(), tokens.durability_io);
    // The search helper (this executable run as `search-worker`) runs every walk and text search of the file service, so what a broad
    // search holds is never the core's. Nothing but a search starts it; the last stop step closes it.
    let (search_host, search_driver) = mixdog_search_host::SearchHost::new(mixdog_search_host::HostConfig::new(
        mixdog_search_host::OwnedCommand::new(js.core_program.clone()).arg("search-worker"),
        search_exit_limit(),
    ));
    drop(mixdog_rt::spawn("search-host", mixdog_rt::TaskClass::Work, search_driver));
    let search_host = Arc::new(search_host);
    let file_service: Arc<dyn FileService> = Arc::new(LocalFileService::with_searches(search_host.clone()));
    log.boot_mark("ext-host-ready");
    let models = build_models(tokens, data_dir, ort_library, &tidy_processes)?;
    log.boot_mark("models-built");
    // The listing sources are built from the full provider config; the config domain supplies it
    // when it lands, until then only the models.dev metadata is refreshed.
    let catalog = build_catalog(tokens, data_dir, Vec::new(), catalog_http).await.map_err(ComposeError::Catalog)?;
    catalog.service().bind_shared_quotas(crate::acp_tools::shared_quotas(&agent_presets));
    log.boot_mark("catalog-built");
    let shell_path = crate::shell_name::resolve_program_current_on(tokens.interactive_io).await.map_err(ComposeError::Shell)?;
    // The one `ConfiguredShell`: every spawn reads it, and the flip hands `exec.configured_shell` to
    // `DaemonSettingsEffects::new`, which sets the boot value from `config.shell` on it and follows every later adoption of the document (`ShellFollow`).
    let (exec, exec_events) = build_exec(
        tokens,
        data_dir,
        skill_launcher_dir,
        shell_path,
        Arc::new(ConfiguredShell::default()),
        skill_runtime,
        crate::exec::ExecHosts { ext_pool: ext_host.clone(), processes: local_processes.clone() },
    );
    let shell_control = Arc::new(mixdog_tools::exec::ShellControl::new(exec.runtime.clone(), process_manager.clone()));
    let id = FeedId::from("app");
    let epoch = FeedEpoch::from(new_instance_id());
    // The app feed is of the ordered class (`SectionFeed::ordered`).
    let app_feed = Arc::new(CoreFeed::new_ordered(id.clone(), epoch.clone(), empty_view(&id, &epoch), FEED_LIMITS, tokens.cpu_interactive));
    let mut gates = Vec::with_capacity(OP_SCOPES.len());
    for scope in OP_SCOPES {
        let store = Arc::new(StateOpStore::new(state.clone(), scope.into()));
        gates.push(OpGate::domain(OpScope::Domain(scope.into()), store).await.map_err(|error| ComposeError::OpGate { scope, error })?);
    }
    log.boot_mark("op-gates-open");
    let thread_gates = Arc::new(crate::late_seams::LateThreadGates::default());
    let sections = Arc::new(mixdog_core_base::state::SectionFeedState::new(app_feed.clone()));
    let rebuild_into = set_aside.file.is_some().then(|| state.clone());
    let stop_reason: Arc<StopReasonCell> = Arc::default();
    let acquired = crate::acquired::Acquired::new(interrupt);
    let host_media = HostMedia::new(limits.max_media_frame_bytes);
    let built = crate::compose_flip::Built {
        rebuild,
        cutover,
        limits: limits.clone(),
        host_media: host_media.clone(),
        acquired: acquired.clone(),
        tokens: *tokens,
        data_dir: data_dir.to_path_buf(),
        user_data_dir,
        runtime_root,
        package_root: js_runtime.package_root.clone(),
        js_runtime,
        agent_presets,
        acp_data_dir,
        #[cfg(test)]
        pg_install,
        env: process_env(),
        app_feed: app_feed.clone(),
        scoped_feeds,
        host: outgoing.clone(),
        outgoing: outgoing.clone(),
        claimed_host: outgoing.clone(),
        presence: outgoing.clone(),
        approval_presence: outgoing.clone(),
        client_epoch: outgoing.clone(),
        notifier: outgoing.clone(),
        server_requests: outgoing.clone(),
        ext_host: ext_host.clone(),
        process_manager,
        local_processes: local_processes.clone(),
        tidy_processes: tidy_processes.clone(),
        models,
        catalog: catalog.service().clone(),
        catalog_warmup: catalog.warmup().clone(),
        exec: exec.runtime.clone(),
        shell_control: shell_control.clone(),
        files: file_service.clone(),
        gates: OP_SCOPES.iter().copied().zip(gates.iter().cloned()).collect(),
        cancel: stop.clone(),
        log: log.clone(),
        wakes: exec.wakes.clone(),
        configured_shell: exec.configured_shell.clone(),
        core_state: state,
        ownership,
        thread_gates: thread_gates.clone(),
        sections: sections.clone(),
    };
    // Every late cell the composition owns is bound, or this fails (`ComposeError::Unbound`); a method no service claims fails it too (`Unclaimed`).
    let real = match crate::compose_flip::real_core(built).await {
        Ok(real) => real,
        Err(error) => {
            acquired.release().await;
            return Err(error);
        }
    };
    // A new database after a set-aside gets back what the session catalog still records (Projects, rooms), before any client connects.
    // The rebuild is best effort: the daemon runs without it, as Node runs with an empty registry.
    if let Some(state) = rebuild_into {
        rebuild_state_rows(&state, &real.catalog_index, &log).await;
    }
    // The stop procedure's first steps, in this order: the quota resume timer ends before the directory it resumes sessions on shuts down, then the directory.
    let resume_timer = real.resume_timer.clone();
    // Node's boot coordinator (`daemon.mjs:1129`): Goal recovery, then `startQuotaResume`, once a client is ready.
    let coordinator = crate::boot_coordinator::BootCoordinator::new(
        Arc::new(crate::boot_coordinator::SessionBootSteps { recovery: real.goal_recovery.clone(), timer: resume_timer.clone() }),
        log.line_log(),
    );
    if outgoing.set_client_hook(Arc::new(crate::boot_coordinator::BootHook(coordinator))).is_err() {
        acquired.release().await;
        return Err(ComposeError::AlreadyBound("client hook"));
    }
    let shutdown = real.session_shutdown_step(stop_reason.clone());
    let later = real.runtime_stop_steps(stop_reason.clone());
    // The shell runtime's completions and strip changes (Node's `shellJobsPoller` and `notifySessionCompletion`) reach the directory and the sections;
    // its running background shells, the lifecycle.
    crate::exec_events::consume(
        exec_events,
        crate::exec_events::Targets {
            directory: real.directory.clone(),
            threads: Arc::new(mixdog_core_session::session::thread_state::SessionThreads::new(real.directory.clone())),
            publisher: real.publisher.clone(),
            lifecycle: real.late_lifecycle.clone(),
            shells: shell_control.clone(),
            notifier: real.notifier_input.clone(),
        },
        stop.clone(),
    );
    let calls_in_flight = Arc::new(std::sync::atomic::AtomicU64::new(0));
    // Telemetry derives loadedSessions from its single per-window session residency snapshot,
    // and StallDescription never reports loaded_sessions: keep SessionDirectory shard locks out of work_counts.
    let work = work_counts(real.late_lifecycle.clone(), calls_in_flight.clone(), Arc::new(|| 0));
    let session_residency = session_residency_reader(real.directory.clone());
    let telemetry = build_telemetry(data_dir, tokens, &log, &stop, work.clone(), Some(session_residency));
    mixdog_core_session::session::read_trace::log_to(log.line_log());
    let stall_description = crate::lifecycle::StallDescription {
        work,
        spans: crate::lifecycle::SlowSpans::new(log.line_log()),
        reads: Arc::new(mixdog_core_session::session::read_trace::running),
    };
    let core = ComposedCore {
        state: watch::Sender::new(LifecycleState::Serving),
        limits,
        host_media,
        sections,
        app_feed,
        feed_index,
        ops: CoreOpIndex::new(gates, thread_gates),
        exec,
        ext_host,
        file_service,
        catalog,
        tidy_processes,
        local_processes,
        shell_control,
        stop_steps: StopSteps::default(),
        final_barriers: std::sync::Mutex::new(Vec::new()),
        #[cfg(feature = "replay-controls")]
        stores_settled: crate::replay_stores_settled::StoresSettled::new(
            real.directory.clone(),
            real.replay_writers.clone(),
            real.gateway_usage.clone(),
            real.ledgers.clone(),
        ),
        real,
        log,
        stop,
        stop_reason,
        telemetry,
        calls_in_flight,
        stall_description,
        telemetry_started: std::sync::atomic::AtomicBool::new(false),
    };
    register_stop_steps(&core, resume_timer, shutdown);
    for (name, step) in later {
        core.on_stop(name, step);
    }
    // After every session and runtime has stopped searching.
    core.on_stop("the search helper's close", async move {
        if search_host.close(search_exit_limit()).await == mixdog_search_host::CloseOutcome::Killed {
            tracing::warn!("[search] the helper did not exit at stop and was killed");
        }
    });
    Ok(core)
}

/// How long the search helper may take to exit once its input is closed, when it retires idle and at the stop: the budget the
/// stop steps run under, as the code graph helper's drain.
fn search_exit_limit() -> std::time::Duration {
    crate::lifecycle::ReleaseBudgets::default().close_data_handles
}

async fn open_core_state(
    tokens: &LaneTokens,
    data_dir: &Path,
    log: &crate::daemon_log::DaemonLog,
) -> Result<(CoreState, mixdog_store::state::SetAside), ComposeError> {
    let state_dir = data_dir.join("state");
    create_dir(tokens, state_dir.clone()).await.map_err(ComposeError::StateDir)?;
    let (state, _, set_aside) =
        CoreState::open_or_set_aside(tokens.sqlite_writer_thread, tokens.interactive_io, &state_dir.join("core.sqlite")).map_err(ComposeError::State)?;
    log.boot_mark("core-state-open");
    // Node carries on with a state file it finds corrupt; so does the daemon, and says once what it kept.
    if let Some((kept, why)) = &set_aside.file {
        log.log(&format!("state/core.sqlite is not a usable database ({why}); kept as {}; started a new one", kept.display()));
        // The sessions' archive entries went with it: retention never acts on a state only a header still says.
        mixdog_store::archive_state::ArchiveStates::mark_lost(&state).await.map_err(ComposeError::State)?;
    }
    if set_aside.project_rows > 0 {
        log.log(&format!("{} unreadable project row(s) of state/core.sqlite kept in its meta table (corrupt:projects:<path>)", set_aside.project_rows));
    }
    Ok((state, set_aside))
}

async fn rebuild_state_rows(state: &CoreState, catalog_index: &mixdog_store::sqlite::SqliteStore, log: &crate::daemon_log::DaemonLog) {
    match mixdog_store::state_rebuild::rebuild_projects(state, catalog_index).await {
        Ok(count) => log.log(&format!("rebuilt {count} project row(s) from the sessions' recorded folders")),
        Err(error) => log.log(&format!("rebuilding the project rows failed: {error}")),
    }
    match mixdog_core_rooms::rooms::rebuild::rebuild_rooms(state, catalog_index).await {
        Ok(done) => log.log(&format!("rebuilt {} room(s) from their logs and member sessions; {} room log(s) had too little left", done.rooms, done.skipped)),
        Err(error) => log.log(&format!("rebuilding the room rows failed: {error}")),
    }
}

fn register_stop_steps(
    core: &ComposedCore,
    resume_timer: Arc<mixdog_core_session::session::quota_resume_scheduler::QuotaResumeScheduler>,
    shutdown: impl Future<Output = ()> + Send + 'static,
) {
    let (name, ended) = core.real.storage_end_step();
    core.on_stop(name, ended);
    // Node's first step after the heartbeat (`daemon.mjs:302`): the relayed model calls are aborted and settle before anything they depend on stops.
    let (name, halt) = core.real.heartbeat_halt_step(); // stopHeartbeat?.(), the first act of Node's shutdown after its flags (daemon.mjs:285)
    core.on_stop(name, halt);
    let (name, close) = core.real.close_step();
    core.on_stop(name, close);
    let (name, ended) = core.real.heartbeat_ended_step(); // await heartbeatEnded right after the model proxy closed, before the session service stops (daemon.mjs:312)
    core.on_stop(name, ended);
    core.on_stop("quota resume timer", async move { resume_timer.stop().await });
    // The retention cycle reads and deletes sessions through the directory: it has ended before the directory shuts down.
    let (name, retention) = core.real.sub_agent_retention_step();
    core.on_stop(name, retention);
    core.on_stop("session directory shutdown", shutdown);
    // The 1.4.5 mirror of the archive authority ends with the store: what it still owes is written once more.
    let archive_trees = core.real.archive_trees.clone();
    core.on_stop("session archive mirror", async move { archive_trees.archive_states().close_mirror().await });
    // The background projection of the archive entries (started once the core serves) is cancelled and joined before the store closes.
    let archive_trees = core.real.archive_trees.clone();
    core.on_stop("session archive projection", async move { archive_trees.archive_states().close_projection().await });
}

/// Every scope the composition asks an op gate for must be in `OP_SCOPES`, or `compose` fails at startup with "the op gate of `<scope>` was not passed".
#[cfg(test)]
mod op_scope_tests {
    use super::OP_SCOPES;

    fn asked(source: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut rest = source;
        while let Some(at) = rest.find(".scopes(\"") {
            rest = &rest[at + ".scopes(\"".len()..];
            if let Some(end) = rest.find('"') {
                out.push(rest[..end].to_owned());
            }
        }
        out
    }

    #[test]
    fn every_scope_the_composition_asks_for_has_a_gate() {
        let sources = [
            mixdog_testkit::fixture!("src/compose_flip.rs"),
            include_str!("compose_domains.rs"),
            include_str!("compose_domains/rows.rs"),
            include_str!("compose_domains/local.rs"),
        ];
        let mut missing: Vec<String> = sources.iter().flat_map(|s| asked(s)).filter(|scope| !OP_SCOPES.contains(&scope.as_str())).collect();
        missing.sort();
        missing.dedup();
        assert!(missing.is_empty(), "scopes asked of an op gate but absent from OP_SCOPES: {missing:?}");
        for scope in crate::compose_domains::OP_SCOPES {
            assert!(OP_SCOPES.contains(&scope), "compose_domains::OP_SCOPES lists `{scope}`, absent from compose OP_SCOPES");
        }
    }
}
/// What Node's process `exit` hooks write before the process ends (`flushGatewayUsageEventsSync` in `route-meta.mjs`, `flushDaemonLogsSync`
/// in `daemon.mjs`): the last gateway usage batch, then the queued log tail. The release procedure calls it on every path, a stuck step included.
pub(crate) async fn flush_at_exit(log: &crate::daemon_log::DaemonLog, usage: &mixdog_core_session::session::gateway_usage::GatewayUsage) {
    // `agent-trace-io.mjs` registers its `exit` hook (`_flushToolFailuresSync`) when it is first imported, ahead of the others.
    mixdog_core_run::run_host::failure_log::flush_all().await;
    usage.flush_final().await;
    log.flush().await;
}
impl ComposedCore {
    /// The wire limits this core was composed with.
    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    /// The daemon log as a line sink, for the connection open/close lines.
    pub(crate) fn log_line_sink(&self) -> Arc<dyn Fn(&str) + Send + Sync> {
        self.log.line_log()
    }

    /// How this start's desktop defaults separation ended (the `initialize` reply's `defaultsSeparation`).
    pub fn defaults_separation(&self) -> mixdog_app_protocol::v1::DefaultsSeparation {
        self.real.defaults_separation.clone()
    }

    /// Whether the relay this core's leg is on delivers native pushes now: Node offered `nativePush` to a phone connection
    /// only then (`remote-relay.ts:525` `caps.relayNativePlatforms().length > 0`, `remote-relay-client-lifecycle.ts:150`).
    pub fn native_push_offered(&self) -> std::sync::Arc<dyn Fn() -> bool + Send + Sync> {
        let runtime = self.real.remote.runtime.clone();
        std::sync::Arc::new(move || !runtime.native_platforms().is_empty())
    }

    /// The shell/task runtime; Exec::wakes is the hub SessionDeps::wakes shares.
    pub fn exec(&self) -> &Exec {
        &self.exec
    }

    /// The one file service the tools and `WriteHost` share.
    pub fn file_service(&self) -> &Arc<dyn FileService> {
        &self.file_service
    }

    /// The provider catalog;`catalog().service().catalog()` is what `CatalogTraits::new` takes
    /// (one `CatalogTraits` per provider, built where the provider adapters are).
    pub fn catalog(&self) -> &CatalogHost {
        &self.catalog
    }

    /// The core's stop step for the extension host: closes it and returns once every worker
    /// process has exited. Await it before the runtime drops.
    pub async fn close_ext_host(&self) {
        self.catalog.stop();
        self.ext_host.close().await;
    }

    /// Registers a step of the ordered stop (trace and session-log flush, usage ledger, session
    /// directory shutdown, the code graph helper's close, ...). Steps run in registration order, after the
    /// extension host has closed.
    pub fn on_stop(&self, name: &'static str, step: impl Future<Output = ()> + Send + 'static) {
        self.stop_steps.push(name, Box::pin(step));
    }

    /// Starts the background projection of the archive entries into the catalog index; the daemon calls it once the core serves, so
    /// the projection never queues ahead of the writes serving waits for. The stop sequence ends it.
    pub fn start_archive_projection(&self) {
        self.real.archive_trees.archive_states().start_projection();
    }

    /// Registers a barrier the release procedure runs before it closes connections: a session
    /// actor Clean or reported storage_indeterminate (LR §5.3 step 1). Runs in registration order.
    pub fn on_final_barrier(&self, name: &'static str, barrier: crate::lifecycle::Hook) {
        self.final_barriers.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push((name, barrier));
    }

    /// Runs every registered final barrier. Blocks: call it from the release thread only.
    pub fn run_final_barriers(&self) {
        let barriers = std::mem::take(&mut *self.final_barriers.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        for (name, barrier) in barriers {
            tracing::debug!(barrier = name, "final barrier");
            barrier();
        }
    }

    /// The extension host pool, for the lifecycle's release procedure.
    pub fn ext_host(&self) -> &Arc<ExtHostPool> {
        &self.ext_host
    }

    /// The one stop procedure of the core, in the order of the daemon's release (final barriers, the extension host, the stop steps): runs the
    /// registered final barriers, closes the extension host, then runs each registered step in order. Returns once all of it is
    /// done; a second call finds nothing left to run. (The release procedure runs the same three on its own threads under budgets, with the
    /// connections closed between the first two.)
    pub async fn stop(&self, reason: &str) {
        self.set_stop_reason(reason);
        self.run_final_barriers();
        self.close_ext_host().await;
        self.run_stop_steps().await;
    }

    /// The stop is confirmed: no session starts work any more (`SessionDirectory::stop_starts`).
    pub fn stop_starts(&self) {
        self.real.directory.stop_starts();
    }

    /// A stop was requested: the new-task attempts in flight end now (`SessionDirectory::cut_new_tasks`), before the drain.
    pub fn cut_new_tasks(&self) {
        self.real.directory.cut_new_tasks();
    }

    /// The drain of the stop request that cut them was cancelled: the new-task attempts start again (`SessionDirectory::reopen_new_tasks`).
    pub fn reopen_new_tasks(&self) {
        self.real.directory.reopen_new_tasks();
    }

    /// Records Node's text of this stop (`daemon.mjs:272` `shutdown(reason)`) for the stop steps; the first one wins, so the release and a
    /// later `stop` agree on one reason.
    pub fn set_stop_reason(&self, reason: &str) {
        let _ = self.stop_reason.0.set(reason.to_owned());
        // The stop's entry is also where closing is requested (Node's `closeRequested` flag, set before its first step): the warm-ups
        // waiting on it end now, not in the late session-directory step, which a step over its budget would skip.
        self.real.close_requested.cancel();
    }

    /// Node's `createDaemonPgStop` armed at the start of `shutdown()` (`daemon.mjs:299`): PostgreSQL is stopped at its fixed point into the
    /// shutdown whatever teardown still runs, by a timer independent of the stop steps (see [`MemoryStack::arm_forced_stop`]). Called by the
    /// release with the stop's reason, before its first step.
    pub fn arm_forced_database_stop(&self, runtime: &tokio::runtime::Handle) {
        self.real.memory.arm_forced_stop(runtime);
    }

    /// The cell the stop steps read (`Real::session_shutdown_step`): it is filled by the time any step runs.
    pub fn stop_reason(&self) -> Arc<StopReasonCell> {
        self.stop_reason.clone()
    }

    /// The daemon log written out: the release procedure runs it right before the process ends, on every path, because a stuck step skips
    /// `run_stop_steps` and the lines queued by then would be lost.
    pub async fn flush_log(&self) {
        flush_at_exit(&self.log, &self.real.gateway_usage).await;
    }

    /// Run the registered stop steps and drain the managed children before the final flush.
    pub async fn run_stop_steps(&self) {
        self.run_stop_steps_reporting(&crate::lifecycle::ManagedDrain::new()).await;
    }

    pub(crate) async fn run_stop_steps_reporting(&self, drain: &crate::lifecycle::ManagedDrain) {
        self.stop_steps.run().await;
        // Stop producers first: their teardown can still use the process manager.
        let outcome = self.local_processes.shutdown().await;
        // Publish before any further work: the release can time out while flushing.
        let outcome = drain.get_or_init(|| outcome);
        match outcome {
            mixdog_spawn::ShutdownOutcome::Clean => {}
            mixdog_spawn::ShutdownOutcome::ConfirmedFailure => tracing::warn!("managed process drain failed"),
            mixdog_spawn::ShutdownOutcome::Unverified => tracing::warn!("managed process drain coverage was unverified"),
        }
        // Flushed after every other stop step, as Node does (daemon.mjs:411 awaits flushDaemonLogs after the discovery withdrawal and the
        // singleton release, just before the exit): Node flushes, it never closes a stream. Then the run token ends (the log's lane jobs hang
        // on it; Rust-only). A second call finds nothing to run and both are idempotent.
        flush_at_exit(&self.log, &self.real.gateway_usage).await;
        self.stop.cancel();
    }

    /// The one process manager and durability lane of Tidy, for `TidyTool::new` and
    /// `tool_modules::host::Parts.processes`.
    pub fn tidy_processes(&self) -> &Processes {
        &self.tidy_processes
    }

    /// The session directory, as the migration's retention purges through it.
    pub fn session_directory(&self) -> Arc<mixdog_core_session::session::SessionDirectory> {
        self.real.directory.clone()
    }

    /// Mixy's heartbeat on its timers; `serve` calls it once startup has finished.
    pub fn start_sub_agent_retention(&self) {
        self.real.start_sub_agent_retention();
    }

    /// What the stall monitor's lines say about the core: the calls that overlapped the stall and the work in flight.
    pub fn stall_description(&self) -> crate::lifecycle::StallDescription {
        self.stall_description.clone()
    }

    /// Node's `emit('boot')` then `start()` of the daemon telemetry, once the daemon is ready: the boot line is written and the loop (the
    /// 30 s memory and work line, the event-loop lag, the lag sampler) runs until the run token ends. A second call starts nothing.
    pub fn start_telemetry(&self) {
        if self.telemetry_started.swap(true, std::sync::atomic::Ordering::AcqRel) {
            return;
        }
        self.telemetry.boot();
        mixdog_rt::spawn("daemon-telemetry", mixdog_rt::TaskClass::Work, self.telemetry.clone().run(self.stop.clone()));
    }

    pub fn start_heartbeat(&self) {
        self.real.start_heartbeat();
    }

    pub fn open_memory_in_background(&self) {
        self.real.open_memory_in_background();
    }

    pub fn restore_remote_intent(&self) {
        self.real.restore_remote_intent();
    }

    /// After the stop: closes the core's SQLite files, for a process that removes the data directory and lives on (`mixdogd exec`).
    /// The daemon never calls it; its process exit closes them.
    pub fn close_data_files(&self) {
        self.real.close_data_files();
    }

    /// The idle sweep's store (`Real::sweep_store`).
    pub fn sweep_store(&self, data_dir: &std::path::Path, stop: tokio_util::sync::CancellationToken) -> Arc<crate::sweep_store::DirectorySweepStore> {
        self.real.sweep_store(data_dir, stop)
    }

    /// The sweeps of the sessions' temporary files (`Real::temp_sweeper`).
    pub fn temp_sweeper(
        &self,
        data_dir: &std::path::Path,
        ownership: Arc<dyn mixdog_core_api::domain::ownership::Ownership>,
        migration_ready: Arc<std::sync::atomic::AtomicBool>,
    ) -> Arc<crate::temp_sweep::TempSweeper> {
        self.real.temp_sweeper(data_dir, ownership, migration_ready)
    }

    /// The storage page over the running core (`Real::open_storage`).
    pub async fn open_storage(
        &self,
        temps: Arc<crate::temp_sweep::TempSweeper>,
        ownership: Arc<dyn mixdog_core_api::domain::ownership::Ownership>,
        migration_ready: Arc<std::sync::atomic::AtomicBool>,
    ) {
        self.real.open_storage(temps, ownership, migration_ready).await;
    }

    /// What deletes stored data on its own time runs in it: the stop ends it before anything it asks.
    pub fn storage_work(&self) -> &Arc<crate::storage::Work> {
        &self.real.storage.work
    }

    /// The one catalog index: the migration that converts the sessions behind the serving core takes each one in through it.
    pub fn catalog_index(&self) -> Arc<mixdog_store::sqlite::SqliteStore> {
        self.real.catalog_index.clone()
    }

    /// Binds the sessions that are listed before they are there: an open of one waits for its conversion, which that open asks for first.
    pub fn set_arriving(&self, arriving: Arc<dyn mixdog_core_session::session::ArrivingThreads>) -> Result<(), &'static str> {
        self.real.directory.set_arriving(arriving)
    }

    /// The webhook event pipeline, which `serve` runs once startup has finished.
    pub fn event_pipeline(&self) -> &Arc<crate::event_pipeline::EventPipeline> {
        &self.real.event_pipeline
    }

    /// The cell `serving::start` binds the built `Lifecycle` into. Not `lifecycle()`: that is `CoreHandle::lifecycle` (the state watch), which a call through the `Arc` would pick.
    pub fn late_lifecycle(&self) -> &Arc<crate::late_lifecycle::LateLifecycle> {
        &self.real.late_lifecycle
    }

    /// Bind the terminal, screen, workspace, system and device owners once; a close before that is written to the daemon log.
    pub fn connection_owners(&self) -> &crate::connection_close::ConnectionOwnersCell {
        &self.real.connection_owners
    }

    /// The concrete `LocalProcessManager` (`ProcessFeeds`, `ProcessService`, `TerminalService`).
    pub fn local_processes(&self) -> &LocalProcessManager {
        &self.local_processes
    }

    /// The shell control: ShellJobsService::new takes it.
    pub fn shell_control(&self) -> &Arc<mixdog_tools::exec::ShellControl> {
        &self.shell_control
    }

    /// The app feed's one section state (see the field).
    pub fn sections(&self) -> &Arc<mixdog_core_base::state::SectionFeedState> {
        &self.sections
    }

    /// The app feed, for the state publisher (`SectionFeedState::new`).
    pub fn app_feed_core(&self) -> &Arc<CoreFeed> {
        &self.app_feed
    }

    pub fn set_state(&self, state: LifecycleState) {
        self.state.send_replace(state);
    }

    /// The dialer for a phone served by this core: `serving::start` binds it once the connection hub exists and verifies it before the listener accepts.
    pub fn local_dialer(&self) -> &Arc<crate::domain_seams::remote::LateDialer> {
        &self.real.local_dialer
    }

    /// The remote access runtime and the one device registry, for `serving::attach` (opens the relay) and the connection hooks.
    pub fn remote(&self) -> &crate::domain_seams::remote::BuiltRemote {
        &self.real.remote
    }

    /// The core's one state publisher, for what the serving stage publishes itself (`hostState.remoteViewing`).
    pub fn state_publisher(&self) -> &Arc<dyn mixdog_core_api::state::StatePublisher> {
        &self.real.publisher
    }
}
