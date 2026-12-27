//! Daemon-coupled lifecycle tests (requiring `compose`, `js_runtime`, `AppServer`, or `SessionDirectory`).

#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test fixtures use blocking std")]

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::lifecycle::testing;
use crate::lifecycle::testing::{ManualTimer, Recorder};
use crate::lifecycle::*;

mod cut_turn_tests;
mod new_task_cut_flow_tests;
mod real_tests;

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
