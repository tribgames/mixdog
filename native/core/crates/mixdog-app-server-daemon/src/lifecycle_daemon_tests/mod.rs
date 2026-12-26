//! Daemon-coupled lifecycle tests (requiring `compose`, `js_runtime`, `AppServer`, or `SessionDirectory`).

#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test fixtures use blocking std")]

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use mixdog_rt::TaskClass;

use crate::lifecycle::testing;
use crate::lifecycle::testing::{ManualTimer, Recorder, fixture};
use crate::lifecycle::*;

mod cut_turn_tests;
mod new_task_cut_flow_tests;
mod real_tests;

#[test]
fn forced_stop_text_is_a_session_process_exit_reason() {
    assert!(mixdog_core_session::session::is_process_exit_reason(FORCED_STOP_TEXT), "the session directory closes the agents for it");
    assert!(mixdog_core_session::session::is_process_exit_reason(OWNER_ENDED_TEXT), "and for the stop its owning app's end takes");
}

/// The `initialize` gate of the daemon's server: what each client version is told by the core it meets.
#[test]
fn the_initialize_gate_orders_a_client_by_precedence_and_refuses_what_it_cannot_read() {
    use mixdog_app_server::VersionOrder;
    let core = mixdog_rt::app_version();
    let gate = crate::server::server_config(Default::default(), Default::default()).version_gate;
    let order = |version: &str| gate(&serde_json::from_value(serde_json::json!({ "name": "t", "version": version, "kind": "cli" })).unwrap());
    assert!(matches!(order(core), VersionOrder::Equal), "the same version");
    assert!(matches!(order(&format!("{core}+another.build")), VersionOrder::Equal), "a build-only difference is not a difference");
    assert!(matches!(order("0.0.1"), VersionOrder::ClientOlder), "an older client is told to update");
    assert!(matches!(order("1.4.5"), VersionOrder::ClientOlder), "a 1.4.5 client meeting this core");
    assert!(matches!(order("999.0.0"), VersionOrder::ClientNewer), "a newer client is told the server is outdated");
    assert!(matches!(order("1.4"), VersionOrder::ClientOlder), "a version that is not semver is treated as outdated");
}

struct NeverFires;

impl mixdog_core_session::session::gateway_usage::Scheduler for NeverFires {
    fn after(&self, _: u64, _: Box<dyn FnOnce() + Send>) -> Box<dyn FnOnce() + Send> {
        Box::new(|| {})
    }
}

struct Unpriced;

impl mixdog_ai::registry::accounting::UsagePricing for Unpriced {
    fn price_usage(&self, _: &mixdog_ai::catalog::UsageArgs) -> mixdog_ai::catalog::PricedUsage {
        mixdog_ai::catalog::PricedUsage { input: 0.0, cost_usd: None, rates: Default::default() }
    }
}

struct WedgeDataHandles {
    inner: Arc<Recorder>,
    hold: Mutex<mpsc::Receiver<()>>,
    flush: Arc<dyn Fn() + Send + Sync>,
}

impl CorePort for WedgeDataHandles {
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
    fn final_barriers(&self) {
        self.inner.final_barriers();
    }
    fn close_connections(&self) {
        self.inner.close_connections();
    }
    fn close_ext_host(&self) {
        self.inner.close_ext_host();
    }
    fn close_data_handles(&self, _drain: &ManagedDrain) {
        let _ = self.hold.lock().unwrap().recv();
    }
    fn flush_log(&self) {
        (self.flush)();
    }
}

/// Node writes the last gateway usage batch in `process.on('exit', flushGatewayUsageEventsSync)`
/// (`route-meta.mjs:416`), and `process.exit` runs it on every path the process can end on
/// (`cli.mjs:88`, `process-shutdown.mjs:79,141`): after a stop step over its budget as well. The release
/// procedure's own exit flush (`compose::flush_at_exit`) must do the same: with `closeDataHandles` wedged
/// (the stop steps skipped), the batch recorded before the release is on disk when the process exits.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pending_gateway_usage_batch_is_written_when_a_stop_step_wedged() {
    let data = tempfile::tempdir().unwrap();
    let usage = mixdog_core_session::session::gateway_usage::GatewayUsage::new(
        data.path(),
        mixdog_rt::testing::tokens().durability_io,
        Arc::new(mixdog_core_session::session::SystemClock),
        Arc::new(Unpriced),
        Arc::new(NeverFires),
    );
    let header = serde_json::json!({ "id": "s", "provider": "p", "model": "m" });
    usage.record_ask(&mixdog_core_session::session::gateway_usage::Ask {
        header: header.as_object().unwrap(),
        usage: &mixdog_core_api::domain::provider::Usage { input_tokens: 5, output_tokens: 1, ..Default::default() },
        response_model: "m",
        tool_calls_total: 0,
        message_count: 1,
        estimated_tokens: 0.0,
        turn_effort: None,
        duration_ms: 0.0,
        transport_timing: None,
    });
    let store = data.path().join(mixdog_core_session::session::gateway_usage::STORE_FILE);
    assert!(!store.exists(), "the event is only pending: nothing flushed it yet");
    let log =
        crate::daemon_log::DaemonLog::new(data.path().join("daemon.log"), mixdog_rt::testing::tokens().maintenance_io, mixdog_rt::CancellationToken::new());
    let runtime = tokio::runtime::Handle::current();
    let flushes = Arc::new(AtomicU32::new(0));
    let counted = flushes.clone();
    let flush: Arc<dyn Fn() + Send + Sync> = {
        let usage = usage.clone();
        Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
            runtime.block_on(crate::compose::flush_at_exit(&log, &usage));
        })
    };
    let recorder = Arc::new(Recorder::default());
    let root = tempfile::tempdir().unwrap();
    let (_unwedge, hold) = mpsc::channel();
    let ample = Duration::from_secs(3600);
    let budgets = ReleaseBudgets {
        final_barriers: ample,
        close_connections: ample,
        close_ext_host: ample,
        record_exit: ample,
        withdraw_discovery: ample,
        close_data_handles: Duration::ZERO,
    };
    let lifecycle = Lifecycle::with_grace(
        LifecycleConfig { instance_id: "instance-1".into(), version: "1.4.6".into(), runtime_root: root.path().to_owned() },
        Ports {
            core: Arc::new(WedgeDataHandles { inner: recorder.clone(), hold: Mutex::new(hold), flush }),
            discovery: recorder.clone(),
            exiter: recorder.clone(),
        },
        budgets,
        ClientGrace::immediate(),
        ManualTimer::new(),
    );
    lifecycle.set_serving().unwrap();
    drop(lifecycle.connection(ClientKind::Session));
    let root_path = root.path().to_owned();
    tokio::task::spawn_blocking(move || {
        recorder.wait_exit();
        let exit: serde_json::Value = serde_json::from_slice(&std::fs::read(root_path.join(LAST_EXIT_FILE)).unwrap()).unwrap();
        assert_eq!(exit["stuckStep"], "closeDataHandles");
    })
    .await
    .unwrap();
    let text = std::fs::read_to_string(&store).unwrap();
    let lines: Vec<&str> = text.lines().filter(|line| !line.is_empty()).collect();
    assert_eq!(lines.len(), 1, "{text}");
    assert!(lines[0].contains("\"provider\":\"p\"") && lines[0].contains("\"inputTokens\":5"), "{text}");
}

/// Wedging RT-C workers inside `AppServer` request handlers (both inline `Dispatch::Ready` on
/// the reader turn and `Dispatch::Later(TaskClass::Control)` on a spawned request task) records
/// the JSON-RPC method names in `stall.jsonl` and `daemon.log`.
#[test]
fn wedging_control_workers_inside_request_handlers_records_methods() {
    use async_trait::async_trait;
    use mixdog_core_api::CallContext;
    use mixdog_core_api::CoreError;
    use mixdog_core_api::CoreHandle;
    use mixdog_core_api::CoreRequest;
    use mixdog_core_api::CoreState;
    use mixdog_core_api::Reply;
    use mixdog_core_api::feed::AttachDecision;
    use mixdog_core_api::feed::AttachMode;
    use mixdog_core_api::feed::AttachRequest;
    use mixdog_core_api::feed::FeedPosition;
    use mixdog_core_api::feed::FeedSource;
    use mixdog_core_api::feed::ResumeFrom;
    use mixdog_core_api::feed::Window;
    use mixdog_core_api::handle::RequestGuard;
    use mixdog_core_api::host::HostMediaSink;
    use mixdog_core_api::ids::ConnectionId;
    use mixdog_core_api::ids::FeedEpoch;
    use mixdog_core_api::ids::FeedId;
    use mixdog_core_api::ids::OpId;
    use mixdog_core_api::ids::SubscriptionId;
    use mixdog_core_api::ids::ThreadId;
    use mixdog_core_api::ids::TurnId;
    use mixdog_core_api::mock::MockConnection;
    use mixdog_core_api::mock::MockHostMedia;
    use mixdog_core_api::mock::MockLimits;
    use mixdog_core_api::mock::MockOpIndex;
    use mixdog_core_api::ops::OpIndex;
    use mixdog_core_api::service::DomainService;
    use mixdog_core_api::thread::Decision;
    use mixdog_core_api::thread::RunControl;
    use mixdog_core_api::thread::ThreadDirectory;
    use mixdog_core_api::thread::ThreadHandle;

    struct StubFeed(FeedId);

    impl FeedSource for StubFeed {
        fn feed_id(&self) -> FeedId {
            self.0.clone()
        }
        fn position(&self) -> FeedPosition {
            FeedPosition { epoch: FeedEpoch::from("e1"), seq: 0 }
        }
        fn attach(&self, _req: AttachRequest) -> Result<AttachDecision, CoreError> {
            Ok(AttachDecision { mode: AttachMode::Snapshot, epoch: FeedEpoch::from("e1"), start_seq: 1, live_seq: 1, replay_tail: None })
        }
        fn carries(&self, _sub: &SubscriptionId, _window: &Window, _resume: &ResumeFrom) -> Option<AttachDecision> {
            None
        }
        fn detach(&self, _sub: SubscriptionId) {}
    }

    struct BlockingThread {
        id: ThreadId,
        block_request: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
    }

    impl FeedSource for BlockingThread {
        fn feed_id(&self) -> FeedId {
            FeedId::from(self.id.as_str())
        }
        fn position(&self) -> FeedPosition {
            FeedPosition { epoch: FeedEpoch::from("e1"), seq: 0 }
        }
        fn attach(&self, _req: AttachRequest) -> Result<AttachDecision, CoreError> {
            Ok(AttachDecision { mode: AttachMode::Snapshot, epoch: FeedEpoch::from("e1"), start_seq: 1, live_seq: 1, replay_tail: None })
        }
        fn carries(&self, _sub: &SubscriptionId, _window: &Window, _resume: &ResumeFrom) -> Option<AttachDecision> {
            None
        }
        fn detach(&self, _sub: SubscriptionId) {}
    }

    impl RunControl for BlockingThread {
        fn interrupt(&self, _turn: &TurnId, _: Option<bool>) -> Result<serde_json::Value, CoreError> {
            Ok(serde_json::json!({}))
        }
        fn steer(&self, _expected_turn: Option<&TurnId>, _input: serde_json::Value, _op: OpId) -> Result<serde_json::Value, CoreError> {
            Ok(serde_json::json!({}))
        }
        fn active_turn(&self) -> Option<TurnId> {
            None
        }
        fn decide(&self, _decision: Decision) -> Result<(), CoreError> {
            Ok(())
        }
    }

    #[async_trait]
    impl ThreadHandle for BlockingThread {
        fn id(&self) -> &ThreadId {
            &self.id
        }
        async fn request(&self, _req: CoreRequest) -> Result<Reply, CoreError> {
            if let Some((entered, unblock)) = self.block_request.lock().unwrap().take() {
                let _ = entered.send(());
                let _ = unblock.recv();
            }
            Ok(Reply::Value(serde_json::json!({})))
        }
    }

    struct BlockingDirectory {
        thread: Arc<BlockingThread>,
    }

    #[async_trait]
    impl ThreadDirectory for BlockingDirectory {
        fn get(&self, id: &ThreadId) -> Option<Arc<dyn ThreadHandle>> {
            (id == &self.thread.id).then(|| self.thread.clone() as Arc<dyn ThreadHandle>)
        }
        async fn open(&self, id: &ThreadId, _ctx: &CallContext) -> Result<Arc<dyn ThreadHandle>, CoreError> {
            self.get(id).ok_or_else(|| CoreError::ThreadNotFound { thread_id: id.clone() })
        }
        async fn request(&self, _req: CoreRequest) -> Result<Reply, CoreError> {
            Ok(Reply::Value(serde_json::json!({})))
        }
    }

    struct BlockingCore {
        threads: BlockingDirectory,
        ops: MockOpIndex,
        media: MockHostMedia,
        lifecycle: tokio::sync::watch::Sender<CoreState>,
        block_app_feed: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
    }

    impl CoreHandle for BlockingCore {
        fn threads(&self) -> &dyn ThreadDirectory {
            &self.threads
        }
        fn app_feed(&self) -> Arc<dyn FeedSource> {
            if let Some((entered, unblock)) = self.block_app_feed.lock().unwrap().take() {
                let _ = entered.send(());
                let _ = unblock.recv();
            }
            Arc::new(StubFeed(FeedId::from(mixdog_app_protocol::v2::feed::APP_FEED_ID)))
        }
        fn scoped_feed(&self, _id: &FeedId) -> Option<Arc<dyn FeedSource>> {
            None
        }
        fn ops(&self) -> &dyn OpIndex {
            &self.ops
        }
        fn domain_for(&self, _method: &str) -> Option<&dyn DomainService> {
            None
        }
        fn host_media(&self) -> &dyn HostMediaSink {
            &self.media
        }
        fn lifecycle(&self) -> tokio::sync::watch::Receiver<CoreState> {
            self.lifecycle.subscribe()
        }
        fn connection_closed(&self, _connection: ConnectionId) {}
        fn connection_opened(
            &self,
            _connection: ConnectionId,
            _origin: mixdog_protocol::Origin,
            device: &str,
            _kind: mixdog_protocol::ConnectionKind,
        ) -> String {
            device.to_owned()
        }
        fn request_started(&self, _method: &str, _params: &serde_json::Value) -> RequestGuard {
            Box::new(())
        }
    }

    let (executors, _tokens) = mixdog_rt::exec::boot(mixdog_rt::exec::RtConfig::for_cores(2)).expect("boot executors");
    let fx = fixture();
    let path = fx.runtime_root.path().join("stall.jsonl");
    let log_lines: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&log_lines);

    let (entered_resume_tx, entered_resume_rx) = mpsc::channel::<()>();
    let (unblock_resume_tx, unblock_resume_rx) = mpsc::channel::<()>();
    let (entered_subscribe_tx, entered_subscribe_rx) = mpsc::channel::<()>();
    let (unblock_subscribe_tx, unblock_subscribe_rx) = mpsc::channel::<()>();

    let thread = Arc::new(BlockingThread { id: ThreadId::from("t1"), block_request: Mutex::new(Some((entered_resume_tx, unblock_resume_rx))) });
    let core = Arc::new(BlockingCore {
        threads: BlockingDirectory { thread },
        ops: MockOpIndex::default(),
        media: MockHostMedia::default(),
        lifecycle: tokio::sync::watch::Sender::new(CoreState::Serving),
        block_app_feed: Mutex::new(Some((entered_subscribe_tx, unblock_subscribe_rx))),
    });

    let server = mixdog_app_server::AppServer::new(
        core,
        mixdog_app_server::Outgoing::new(),
        Arc::new(|_| Some(mixdog_protocol::Origin::Local)),
        crate::server::server_config(mixdog_app_protocol::limits::Limits::default(), Default::default()),
    )
    .expect("valid default limits");
    let wire = Arc::new(MockConnection::new(ConnectionId(1), MockLimits::default()));
    let conn = server.open(ConnectionId(1), wire);

    let init: mixdog_app_protocol::JsonRpcMessage = serde_json::from_value(serde_json::json!({
        "id": 0,
        "method": "initialize",
        "params": {
            "clientInfo": { "name": "test", "version": mixdog_rt::app_version(), "kind": "desktop" },
            "capabilities": {},
        },
    }))
    .expect("initialize request");
    let _ = conn.on_message(init);

    // Worker 1: `Dispatch::Later(TaskClass::Control)` spawns `"request"` for `"thread/resume"`.
    let resume: mixdog_app_protocol::JsonRpcMessage = serde_json::from_value(serde_json::json!({
        "id": 1,
        "method": "thread/resume",
        "params": { "threadId": "t1", "window": { "lastItems": 10 } },
    }))
    .expect("thread/resume request");
    let _ = conn.on_message(resume);
    entered_resume_rx.recv_timeout(Duration::from_secs(10)).expect("thread/resume wedged worker 1");

    // Worker 2: inline `Dispatch::Ready` on the connection reader turn for `"app/subscribe"`.
    let subscribe: mixdog_app_protocol::JsonRpcMessage = serde_json::from_value(serde_json::json!({
        "id": 2,
        "method": "app/subscribe",
        "params": {},
    }))
    .expect("app/subscribe request");
    let _worker = mixdog_rt::spawn("server.connection", TaskClass::Control, async move {
        let _ = conn.on_message(subscribe);
    });
    entered_subscribe_rx.recv_timeout(Duration::from_secs(10)).expect("app/subscribe wedged worker 2");

    let work_handle = mixdog_rt::Backend::handle(executors.as_ref(), TaskClass::Work);
    let control_handle = mixdog_rt::Backend::handle(executors.as_ref(), TaskClass::Control);
    let reporter = StallReporter::new(fx.recorder.clone(), path.clone())
        .watching_lanes(Arc::clone(&executors))
        .logging_to(Arc::new(move |line| sink.lock().unwrap().push(line.to_owned())))
        .ending_after(None);
    let _monitor = StallMonitor::spawn_with_control(
        StallConfig { interval: Duration::from_millis(15), report_after: Duration::from_millis(40), ..StallConfig::default() },
        tokio_post(work_handle),
        Some(tokio_post(control_handle)),
        Arc::clone(&fx.lifecycle),
        reporter,
    );

    // On a busy machine RT-W may answer late and add lines of its own.
    let control_lines = || -> Vec<String> { log_lines.lock().unwrap().iter().filter(|line| line.contains("runtime=RT-C")).cloned().collect() };
    let deadline = Instant::now() + Duration::from_secs(10);
    while control_lines().is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(fx.lifecycle.control_stalled_ms() >= 40, "RT-C stall is reported");

    let records: Vec<serde_json::Value> = std::fs::read_to_string(&path).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    let control_stalls: Vec<&serde_json::Value> = records.iter().filter(|row| row["event"] == "stalled" && row["runtime"] == "control").collect();
    assert_eq!(control_stalls.len(), 1, "{records:?}");
    let workers = control_stalls[0]["workers"].as_array().expect("workers array");
    let mut pairs: Vec<(&str, Option<&str>)> = workers.iter().filter_map(|w| Some((w["task"].as_str()?, w["label"].as_str()))).collect();
    pairs.sort_unstable();
    assert_eq!(pairs, [("request", Some("thread/resume")), ("server.connection", Some("app/subscribe"))], "{workers:?}");
    assert!(workers.iter().all(|w| w["elapsedMs"].as_u64().unwrap_or(0) > 0), "{workers:?}");

    let daemon_lines = control_lines();
    assert_eq!(daemon_lines.len(), 1, "{daemon_lines:?}");
    assert!(daemon_lines[0].contains("server.connection[app/subscribe]") && daemon_lines[0].contains("request[thread/resume]"), "{daemon_lines:?}");

    drop(unblock_resume_tx);
    drop(unblock_subscribe_tx);
}
