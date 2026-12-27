use std::future::Future;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::mpsc;
use std::time::Duration;

use mixdog_rt::Backend;
use mixdog_rt::CancellationToken;
use mixdog_rt::LaneKind;
use mixdog_rt::LaneToken;
use mixdog_rt::LaneTokens;
use mixdog_rt::TaskClass;
use mixdog_rt::exec::Executors;
use mixdog_rt::exec::LaneSnapshot;
use mixdog_rt::exec::PoolParams;
use mixdog_rt::exec::RtConfig;

const WAIT: Duration = Duration::from_secs(60);

fn rt() -> &'static (Arc<Executors>, LaneTokens) {
    static BOOT: OnceLock<(Arc<Executors>, LaneTokens)> = OnceLock::new();
    BOOT.get_or_init(|| {
        let mut config = RtConfig::for_cores(8);
        config.interactive_io = PoolParams { threads: 2, max_threads: 4, room: 2, queue: 6 };
        config.cpu_interactive = PoolParams::fixed(2, 1, 2);
        mixdog_rt::exec::boot(config).expect("boot")
    })
}

/// The tests fill the shared lanes, so they run one at a time.
fn serial() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|p| p.into_inner())
}

fn block_on<F: Future>(fut: F) -> F::Output {
    rt().0.handle(TaskClass::Work).block_on(fut)
}

fn snapshot(kind: LaneKind) -> LaneSnapshot {
    rt().0.diagnostics().lanes.into_iter().find(|lane| lane.kind == kind).unwrap()
}

#[test]
fn a_cpu_lane_does_not_grow_its_jobs_wait_for_its_threads() {
    let _serial = serial();
    assert_eq!(RtConfig::for_cores(8).cpu_bulk.max_threads, RtConfig::for_cores(8).cpu_bulk.threads);
    assert_eq!(RtConfig::for_cores(8).cpu_interactive.max_threads, RtConfig::for_cores(8).cpu_interactive.threads);
    let tokens = rt().1;
    let (started_tx, started) = mpsc::channel();
    let mut releases = Vec::new();
    let mut handles = Vec::new();
    for n in 0..3 {
        // The first two start before the next is queued: the queue's room counts jobs no thread took yet.
        if n == 2 {
            started.recv_timeout(WAIT).unwrap();
            started.recv_timeout(WAIT).unwrap();
        }
        let (release, held) = mpsc::channel::<()>();
        releases.push(release);
        let started = started_tx.clone();
        handles.push(
            tokens
                .cpu_interactive
                .submit(&CancellationToken::new(), move |_| {
                    started.send(()).unwrap();
                    // A release or its sender dropping both free the thread; only the deadline is a failure.
                    assert_ne!(held.recv_timeout(WAIT), Err(mpsc::RecvTimeoutError::Timeout), "the held job was never released by its test");
                })
                .unwrap(),
        );
    }
    let lane = snapshot(LaneKind::CpuInteractive);
    assert_eq!((lane.threads, lane.grown, lane.queue_depth), (2, 0, 1), "the third job waits for one of the two threads");
    drop(releases);
    started.recv_timeout(WAIT).unwrap();
    for handle in handles {
        assert_eq!(block_on(handle), Ok(()));
    }
}
