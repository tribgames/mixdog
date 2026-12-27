use std::sync::atomic::Ordering;
use std::time::Duration;

use mixdog_core_api::ThreadHandle;
use mixdog_core_api::ids::ThreadId;
use serde_json::json;

use super::SessionDirectory;
use super::testing::Rig;
use super::tests::idle;
use super::tests::start_thread;
use super::tests::turn;
use crate::eventually_on;

/// How often the actors emitted `signal` (`approval`, `record`) for `thread`.
fn signals(rig: &Rig, signal: &str, thread: &ThreadId) -> usize {
    let want = format!("{signal}:{}", thread.as_str());
    rig.signals.0.lock().unwrap().iter().filter(|seen| **seen == want).count()
}

/// `onSessionApprovalWaitChange`: a turn that starts waiting on an approval signals once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_approval_wait_signals_the_approval_change() {
    use std::sync::Arc;

    use mixdog_core_api::domain::approval::ApprovalAsk;
    use mixdog_core_api::domain::approval::ApprovalGate;
    use mixdog_core_api::domain::approval::ApprovalKind;

    use super::seams::RunOutcome;

    let rig = Rig::new();
    rig.set_script(Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let _ = run
                .port
                .request(ApprovalAsk {
                    kind: ApprovalKind::Tool,
                    call_id: None,
                    tool: Some("shell".into()),
                    action_kind: None,
                    reason: None,
                    payload: json!({ "kind": "shell", "tool": "shell", "request": { "target": "make" } }),
                    remember: Vec::new(),
                    expires_after: None,
                })
                .await;
            run.cancel.cancelled().await;
            RunOutcome::Interrupted
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    assert_eq!(signals(&rig, "approval", &handle.id), 0, "no wait before the turn");
    turn(&handle, "long job", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (!handle.cell.approvals.load().is_empty()).then_some(())).await;
    eventually_on!(&[&rig.signals.1], || (signals(&rig, "approval", &handle.id) == 1).then_some(())).await;
}

/// `idle-clock.mjs`: a deadline that finds the thread's background work running waits its whole
/// delay again; the job ending (the signal) starts the clock over, and the thread unloads one
/// full delay later.
#[tokio::test(start_paused = true)]
async fn a_thread_nobody_watched_stays_while_its_background_work_runs() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "start the job", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    rig.work.0.store(true, Ordering::SeqCst);

    tokio::time::advance(super::actor::IDLE_EVICT + Duration::from_secs(1)).await;
    tokio::time::advance(Duration::from_millis(10)).await;
    assert!(directory.handle(&handle.id).is_some(), "background work keeps the thread");

    rig.work.0.store(false, Ordering::SeqCst);
    directory.agent_activity(handle.id.as_str());
    tokio::time::advance(Duration::from_millis(10)).await;
    tokio::time::advance(super::actor::IDLE_EVICT - Duration::from_secs(1)).await;
    tokio::time::advance(Duration::from_millis(10)).await;
    assert!(directory.handle(&handle.id).is_some(), "the clock started over at the signal");
    tokio::time::advance(Duration::from_secs(2)).await;
    eventually_on!(&[&handle.cell.stepped, directory.left()], || directory.handle(&handle.id).is_none().then_some(())).await;
}
