use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicU32;
use std::sync::atomic::Ordering;

use mixdog_app_protocol::limits::Limits;
use mixdog_app_protocol::mgmt::ActivityKind;
use mixdog_app_protocol::v2::host::CoreDrainParams;
use mixdog_app_protocol::v2::host::DrainRunning;
use mixdog_app_server_transport::ConnectionHub;
use mixdog_core_api::StatePublisher;
use mixdog_core_api::state::SectionChange;
use mixdog_protocol::DrainReason;
use mixdog_protocol::SectionName;
use tokio_util::sync::CancellationToken;

use super::*;

#[derive(Default)]
struct Sections(Mutex<Vec<(SectionName, serde_json::Value)>>);

impl StatePublisher for Sections {
    fn publish(&self, section: SectionName, key: Option<String>, change: SectionChange) {
        assert_eq!(key, None);
        let SectionChange::Set(bytes) = change else { panic!("lifecycle sections are inline") };
        self.0.lock().unwrap().push((section, serde_json::from_slice(&bytes).unwrap()));
    }
}

fn work(id: u64) -> Running {
    Running { id, kind: ActivityKind::Turn, thread_id: Some("t1".into()), turn_id: Some("u1".into()), title: "a turn".into() }
}

fn cancelling(token: &CancellationToken) -> Box<dyn Fn() + Send + Sync> {
    let token = token.clone();
    Box::new(move || token.cancel())
}

struct Fixture {
    runtime: tokio::runtime::Runtime,
    sections: Arc<Sections>,
    cancel: Arc<CancelRegistry>,
    barriers: Arc<AtomicU32>,
    data: Arc<AtomicU32>,
    flushes: Arc<AtomicU32>,
    released: Arc<Mutex<Vec<u32>>>,
    ext_host: Arc<mixdog_exthost::ExtHostPool>,
    drains: Arc<Mutex<Vec<CoreDrainParams>>>,
    reasons: Arc<Mutex<Vec<String>>>,
    core: RuntimeCore,
}

fn fixture() -> Fixture {
    // A worker thread drives the spawned pool tasks while the test thread blocks on the handle, as
    // the release thread does in production.
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let sections = Arc::new(Sections::default());
    let cancel = Arc::new(CancelRegistry::default());
    let barriers = Arc::new(AtomicU32::new(0));
    let data = Arc::new(AtomicU32::new(0));
    let flushes = Arc::new(AtomicU32::new(0));
    let released = Arc::new(Mutex::new(Vec::new()));
    let drains = Arc::new(Mutex::new(Vec::new()));
    let reasons = Arc::new(Mutex::new(Vec::new()));
    let counter = |count: &Arc<AtomicU32>| -> Hook {
        let count = Arc::clone(count);
        Arc::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
        })
    };
    let install = tempfile::tempdir().unwrap();
    let js = crate::js_runtime::fixture(install.path());
    let ext_host = {
        let _enter = runtime.enter();
        Arc::new(
            mixdog_exthost::ExtHostPool::new(mixdog_exthost::ExtHostConfig {
                workers: 1,
                ..crate::compose::ext_host_config(&js, install.path(), &mixdog_rt::testing::tokens())
            })
            .unwrap(),
        )
    };
    let core = RuntimeCore::new(CoreWiring {
        state: sections.clone(),
        connections: Arc::new(ConnectionHub::new(Limits::default()).unwrap()),
        ext_host: ext_host.clone(),
        runtime: runtime.handle().clone(),
        cancel: cancel.clone(),
        stop_starts: Arc::new(|| {}),
        cut_new_tasks: Arc::new(|| {}),
        reopen_new_tasks: Arc::new(|| {}),
        final_barriers: counter(&barriers),
        release_decision: {
            let released = Arc::clone(&released);
            Arc::new(move |pid| released.lock().unwrap().push(pid))
        },
        close_data_handles: {
            let count = counter(&data);
            Arc::new(move |_| count())
        },
        release_started: {
            let reasons = Arc::clone(&reasons);
            Arc::new(move |reason| reasons.lock().unwrap().push(reason.to_owned()))
        },
        flush_log: counter(&flushes),
        drain_feed: {
            let drains = Arc::clone(&drains);
            Arc::new(move |params| drains.lock().unwrap().push(params))
        },
    });
    Fixture { runtime, sections, cancel, barriers, data, flushes, released, ext_host, drains, reasons, core }
}
#[test]
fn the_release_hands_the_core_the_reason_node_would_carry() {
    use crate::lifecycle::CorePort;
    let f = fixture();
    f.core.release_started("SIGTERM");
    f.core.release_started("no live session clients");
    assert_eq!(*f.reasons.lock().unwrap(), ["SIGTERM", "no live session clients"]);
}
#[test]
fn health_and_the_drain_reach_the_app_feed_sections() {
    let f = fixture();
    f.core.health(2500);
    f.core.health(0);
    f.core.drain_notice(&DrainNotice { drain_id: "d1".into(), reason: DrainReason::Update, running: vec![work(7)], confirm_token: "tok".into() });
    let sections = f.sections.0.lock().unwrap();
    assert_eq!(sections[0], (SectionName::CoreHealth, serde_json::json!({ "stalledMs": 2500 })));
    assert_eq!(sections[1], (SectionName::CoreHealth, serde_json::json!({ "stalledMs": 0 })));
    let (section, drain) = &sections[2];
    assert_eq!(*section, SectionName::Core);
    let state: mixdog_app_protocol::v1::CoreState = serde_json::from_value(drain.clone()).unwrap();
    assert_eq!(state, mixdog_app_protocol::v1::CoreState::Draining { reason: DrainReason::Update });

    let drains = f.drains.lock().unwrap();
    assert_eq!(
        *drains,
        [CoreDrainParams {
            drain_id: "d1".into(),
            running: vec![DrainRunning { thread_id: Some("t1".into()), turn_id: Some("u1".into()), kind: ActivityKind::Turn, title: "a turn".into() }],
            confirm_token: "tok".into(),
        }]
    );
}
#[test]
fn serving_replaces_a_draining_core_section_with_the_serving_state() {
    use crate::lifecycle::CorePort;
    let f = fixture();
    f.core.drain_notice(&DrainNotice { drain_id: "d1".into(), reason: DrainReason::Quit, running: Vec::new(), confirm_token: "tok".into() });
    f.core.serving();
    let sections = f.sections.0.lock().unwrap();
    let states: Vec<mixdog_app_protocol::v1::CoreState> = sections
        .iter()
        .map(|(section, value)| {
            assert_eq!(*section, SectionName::Core);
            serde_json::from_value(value.clone()).unwrap()
        })
        .collect();
    assert_eq!(states, [mixdog_app_protocol::v1::CoreState::Draining { reason: DrainReason::Quit }, mixdog_app_protocol::v1::CoreState::Serving]);
}
#[test]
fn work_without_a_thread_is_listed_with_null_ids() {
    let f = fixture();
    let mut shell = work(9);
    shell.kind = ActivityKind::BackgroundShell;
    shell.thread_id = None;
    shell.turn_id = None;
    f.core.drain_notice(&DrainNotice { drain_id: "d2".into(), reason: DrainReason::Quit, running: vec![shell], confirm_token: "t".into() });
    let wire = serde_json::to_value(&f.drains.lock().unwrap()[0]).unwrap();
    assert!(wire["running"][0]["threadId"].is_null());
    assert!(wire["running"][0]["turnId"].is_null());
}
#[test]
fn cancel_running_cancels_only_the_named_work_and_a_finished_one_is_forgotten() {
    let f = fixture();
    let (a, b, c) = (CancellationToken::new(), CancellationToken::new(), CancellationToken::new());
    let _ta = f.cancel.track(1, cancelling(&a));
    let _tb = f.cancel.track(2, cancelling(&b));
    let tc = f.cancel.track(3, cancelling(&c));
    drop(tc);
    assert!(!f.cancel.is_aborting());
    f.core.cancel_running(&[work(1), work(3)]);
    assert!(f.cancel.is_aborting(), "work that learns of its cancel must learn that the core ends");
    assert!(a.is_cancelled());
    assert!(!b.is_cancelled());
    assert!(!c.is_cancelled(), "a unit of work that finished is no longer tracked");
}
/// A busy session's turn and the manual compaction beside it are one activity: the one that ends first leaves the other tracked.
#[test]
fn work_tracked_under_one_activity_leaves_on_its_own() {
    let f = fixture();
    let (turn, compaction) = (CancellationToken::new(), CancellationToken::new());
    let _turn = f.cancel.track(1, cancelling(&turn));
    drop(f.cancel.track(1, cancelling(&compaction)));
    f.core.cancel_running(&[work(1)]);
    assert!(turn.is_cancelled(), "the turn is still tracked after the compaction ended");
    assert!(!compaction.is_cancelled());
}
#[test]
fn the_release_steps_reach_what_the_composition_supplied() {
    let f = fixture();
    f.core.final_barriers();
    f.core.close_connections();
    f.core.close_ext_host();
    f.core.close_data_handles(&ManagedDrain::new());
    f.core.flush_log();
    f.core.release_decision(4242);
    assert_eq!(f.barriers.load(Ordering::SeqCst), 1);
    assert_eq!(f.data.load(Ordering::SeqCst), 1);
    assert_eq!(f.flushes.load(Ordering::SeqCst), 1);
    assert_eq!(*f.released.lock().unwrap(), vec![4242]);
    drop(f.runtime);
}
#[test]
fn close_ext_host_closes_the_fixture_pool_and_returns() {
    let f = fixture();
    // Release steps run off the runtime; the test thread stands in for the release thread.
    f.core.close_ext_host();
    // A closed host refuses later work: the shared render browser stops answering.
    let endpoint = f.runtime.block_on(f.ext_host.render_browser().endpoint());
    assert!(endpoint.is_err(), "the pool was closed: {endpoint:?}");
}
#[test]
fn work_that_registers_after_an_abort_began_is_cancelled_at_once() {
    let f = fixture();
    // The abort listed activity 5 before its owner got to `track`.
    f.core.cancel_running(&[work(5)]);
    let late = CancellationToken::new();
    let _tracked = f.cancel.track(5, cancelling(&late));
    assert!(late.is_cancelled());
}
