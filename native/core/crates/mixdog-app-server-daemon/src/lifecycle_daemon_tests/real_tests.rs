use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicU32;
use std::sync::atomic::Ordering;

use mixdog_app_protocol::limits::Limits;
use mixdog_app_protocol::mgmt::ActivityKind;
use mixdog_app_server_transport::ConnectionHub;
use mixdog_core_api::StatePublisher;
use mixdog_core_api::state::SectionChange;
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
    data: Arc<AtomicU32>,
    released: Arc<Mutex<Vec<u32>>>,
    ext_host: Arc<mixdog_exthost::ExtHostPool>,
    core: RuntimeCore,
}

fn fixture() -> Fixture {
    // A worker thread drives the spawned pool tasks while the test thread blocks on the handle, as
    // the release thread does in production.
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let sections = Arc::new(Sections::default());
    let cancel = Arc::new(CancelRegistry::default());
    let data = Arc::new(AtomicU32::new(0));
    let released = Arc::new(Mutex::new(Vec::new()));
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
        final_barriers: Arc::new(|| {}),
        release_decision: {
            let released = Arc::clone(&released);
            Arc::new(move |pid| released.lock().unwrap().push(pid))
        },
        close_data_handles: {
            let count = counter(&data);
            Arc::new(move |_| count())
        },
        release_started: Arc::new(|_| {}),
        flush_log: Arc::new(|| {}),
        drain_feed: Arc::new(|_| {}),
    });
    Fixture { runtime, sections, cancel, data, released, ext_host, core }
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
#[test]
fn work_that_registers_after_an_abort_began_is_cancelled_at_once() {
    let f = fixture();
    // The abort listed activity 5 before its owner got to `track`.
    f.core.cancel_running(&[work(5)]);
    let late = CancellationToken::new();
    let _tracked = f.cancel.track(5, cancelling(&late));
    assert!(late.is_cancelled());
}
