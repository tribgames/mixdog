//! A run's compaction is answered by the write that carried it and by nothing else: `Ok` once it is stored (or its own write
//! ended unknown), a refusal only when it is not in the log and never will be.

use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering::SeqCst;

use mixdog_core_api::call::CallContext;
use mixdog_core_api::ids::ThreadId;
use tokio::sync::Notify;

use super::super::control::Ctl;
use super::super::run::{Compaction, RunError};
use super::super::testing::{awaiting, lock};
use super::super::tests::settled_idle;
use super::*;

type Outcome = Arc<Mutex<Option<Result<(), RunError>>>>;

fn compaction() -> Compaction {
    let replacement = vec![(ItemId::from("summary"), json!({ "role": "user", "content": "summary" }))];
    Compaction { replacement, at: 1, dropped_count: 1, dropped: None }
}

/// The run's rows (`a`, `r00`…) and compactions the log holds, in order.
fn landed(rig: &Rig, id: &ThreadId) -> Vec<String> {
    let records = rig.store.records(id).into_iter();
    records
        .filter_map(|(_, record)| match record {
            Record::Item(item) if item.role.as_ref().is_some_and(|role| role.as_str() == "assistant") => Some(item.iid.as_str().to_owned()),
            Record::Compacted(_) => Some("compaction".to_owned()),
            _ => None,
        })
        .collect()
}

/// Row `a` is in the store's hands when a compaction is accepted behind it, and its write ends `unknown` times with its outcome
/// unknown. The compaction is still encoding at the first; a second finds it handed on behind the row, in no write yet.
async fn behind_a_write_of_unknown_outcome(unknown: usize) -> (Outcome, Vec<String>) {
    let rig = Rig::new();
    let (go_tx, go_rx) = std::sync::mpsc::channel();
    *lock(&super::super::durability::FAILURE_SENT) = Some(go_tx);
    let arrived = Arc::new(Notify::new());
    let mut deps = rig.deps_parts(rig.store.clone());
    let holds = |record: &Record| matches!(record, Record::Compacted(_));
    deps.codec = Arc::new(HeldEncode { holds, arrived: arrived.clone(), go: Mutex::new(go_rx) });
    let (commit_tx, commit_rx) = std::sync::mpsc::channel();
    let commit_arrived = Arc::new(Notify::new());
    let gate = Mutex::new(Some((commit_arrived.clone(), commit_rx)));
    let (store, compact, outcome) = (rig.store.clone(), Arc::new(Notify::new()), Outcome::default());
    let (compacts, told) = (compact.clone(), outcome.clone());
    rig.set_script(Arc::new(move |run| {
        let (store, gate) = (store.clone(), lock(&gate).take());
        let (compacts, told) = (compacts.clone(), told.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            *lock(&store.commit_gate) = gate;
            *lock(&store.indeterminate_when) = Some(Box::new(|record| matches!(record, Record::Item(item) if item.iid.as_str() == "a")));
            store.indeterminate_next.store(unknown == 2, SeqCst);
            let (a, compacted) = tokio::join!(run.port.commit_item(row("a")), async {
                compacts.notified().await;
                run.port.compacted(compaction()).await
            });
            a.expect("the row is kept");
            *lock(&told) = Some(compacted);
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;
    turn(&handle, "first task", "op-1").await;
    awaiting(|| "the row's write".to_owned(), commit_arrived.notified()).await;
    compact.notify_one();
    awaiting(|| "the compaction to be encoding".to_owned(), arrived.notified()).await;
    commit_tx.send(()).expect("the write waits");
    // The held row goes with the turn's end records, which a run that is over may still be writing.
    crate::eventually_on!(&[&handle.cell.stepped], || (lock(&outcome).is_some() && settled_idle(&handle)).then_some(())).await;
    (outcome, landed(&rig, &handle.id))
}

/// The compaction was in no write: it is written next, behind the held row, and the run goes on from it.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn one_still_encoding_when_the_outcome_ahead_of_it_is_unknown_is_written_behind_it() {
    let (outcome, landed) = behind_a_write_of_unknown_outcome(1).await;
    assert!(matches!(*lock(&outcome), Some(Ok(()))), "{:?}", lock(&outcome));
    assert_eq!(landed, ["a", "compaction"]);
}

/// A second unknown outcome ahead of it finds it handed on and in no write still: it is refused, and never written.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn one_handed_behind_a_second_unknown_outcome_is_not_told_stored() {
    let (outcome, landed) = behind_a_write_of_unknown_outcome(2).await;
    assert!(matches!(*lock(&outcome), Some(Err(RunError::NotApplied))), "{:?}, in the log: {landed:?}", lock(&outcome));
    assert_eq!(landed, ["a"]);
}

/// More rows than the ten units the small lane of [`small_lane`] takes at once.
const HELD: usize = 24;

fn small_lane(rig: &Rig) -> Arc<super::super::SessionDeps> {
    let mut deps = rig.deps_parts(rig.store.clone());
    (deps.limits.window_records, deps.limits.reserve_records, deps.limits.control_lane) = (4, 1, 4);
    Arc::new(deps)
}

/// A run keeps more rows through a disk that refuses them than the durability lane takes at once; the disk takes writes again and
/// the run compacts. All of it is written in order and the run is answered, whatever ends the thread meanwhile.
async fn behind_more_held_rows_than_the_lane_takes(end: &'static str) {
    let rig = Rig::new();
    let (commit_tx, commit_rx) = std::sync::mpsc::channel();
    let commit_arrived = Arc::new(Notify::new());
    let gate = Mutex::new(Some((commit_arrived.clone(), commit_rx)));
    let (store, outcome, answered) = (rig.store.clone(), Outcome::default(), Arc::new(Notify::new()));
    let (told, answers) = (outcome.clone(), answered.clone());
    rig.set_script(Arc::new(move |run| {
        let (store, gate, told, answers) = (store.clone(), lock(&gate).take(), told.clone(), answers.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            *lock(&store.failing) = Some("EIO: injected".into());
            for n in 0..HELD {
                run.port.commit_item(row(&format!("r{n:02}"))).await.expect("the row is kept");
            }
            *lock(&store.failing) = None;
            *lock(&store.commit_gate) = gate;
            let compacted = run.port.compacted(compaction()).await;
            *lock(&told) = Some(compacted);
            answers.notify_one();
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = Arc::new(SessionDirectory::new(small_lane(&rig)));
    let handle = start_thread(&directory).await;
    turn(&handle, "first task", "op-1").await;
    awaiting(|| format!("{end}: the write of what was kept"), commit_arrived.notified()).await;
    let ending = tokio::spawn({
        let (directory, handle) = (directory.clone(), handle.clone());
        async move {
            match end {
                "stop" => {
                    let stop = mixdog_core_api::thread::Stop { turn: None, restore_prompt: None, submission_id: None, ctx: CallContext::internal("test") };
                    handle.stop(stop).await.expect("stopped");
                }
                "close" => {
                    let (taken, left) = tokio::sync::oneshot::channel();
                    handle.cell.ctl_tx.send(Ctl::Closed(taken)).await.unwrap_or_else(|_| panic!("the thread is loaded"));
                    left.await.expect("closed");
                }
                "delete" => {
                    let delete = request("thread/delete", json!({ "threadId": handle.id, "opId": "op-delete" }), "op-delete");
                    handle.request(delete).await.expect("deleted");
                }
                "shutdown" => directory.shutdown().await,
                _ => {}
            }
        }
    });
    commit_tx.send(()).expect("the write waits");
    awaiting(|| format!("{end}: the run's answer"), answered.notified()).await;
    awaiting(|| format!("{end}: its own answer"), ending).await.expect("it ended");
    assert!(matches!(*lock(&outcome), Some(Ok(()))), "{end}: {:?}", lock(&outcome));
    let expected: Vec<String> = (0..HELD).map(|n| format!("r{n:02}")).chain(["compaction".to_owned()]).collect();
    assert_eq!(landed(&rig, &handle.id), expected, "{end}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn one_behind_more_held_rows_than_the_lane_takes_is_written_and_answered() {
    behind_more_held_rows_than_the_lane_takes("the turn's own").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn one_behind_more_held_rows_than_the_lane_takes_is_written_though_the_turn_is_stopped() {
    behind_more_held_rows_than_the_lane_takes("stop").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn one_behind_more_held_rows_than_the_lane_takes_is_written_though_the_thread_is_closed() {
    behind_more_held_rows_than_the_lane_takes("close").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn one_behind_more_held_rows_than_the_lane_takes_is_written_though_the_thread_is_deleted() {
    behind_more_held_rows_than_the_lane_takes("delete").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn one_behind_more_held_rows_than_the_lane_takes_is_written_though_the_core_stops() {
    behind_more_held_rows_than_the_lane_takes("shutdown").await;
}

/// While no write's outcome can be told, more rows than the lane takes at once are kept all the same, the compaction behind them
/// is refused, and the log is not tried over and over.
#[tokio::test(start_paused = true)]
async fn one_behind_more_rows_than_the_lane_takes_is_refused_once_nothing_can_be_told() {
    let rig = Rig::new();
    let (store, outcome, tried) = (rig.store.clone(), Outcome::default(), Arc::new(AtomicUsize::new(0)));
    let (told, tries) = (outcome.clone(), tried.clone());
    rig.set_script(Arc::new(move |run| {
        let (store, told, tries) = (store.clone(), told.clone(), tries.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let unknown = store.indeterminate_next.clone();
            *lock(&store.indeterminate_when) = Some(Box::new(move |_| {
                tries.fetch_add(1, SeqCst);
                unknown.store(true, SeqCst);
                false
            }));
            for n in 0..HELD {
                run.port.commit_item(row(&format!("r{n:02}"))).await.expect("the row is kept");
            }
            *lock(&told) = Some(run.port.compacted(compaction()).await);
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(small_lane(&rig));
    let handle = start_thread(&directory).await;
    turn(&handle, "first task", "op-1").await;
    crate::eventually_on!(&[&handle.cell.stepped], || (lock(&outcome).is_some() && !handle.turn_busy()).then_some(())).await;
    assert!(matches!(*lock(&outcome), Some(Err(RunError::NotApplied))), "{:?}", lock(&outcome));
    // The idle unload asks for what is held again, on its own delay; a write tried on and on would be thousands.
    mixdog_rt::time::sleep(std::time::Duration::from_secs(60)).await;
    assert!(tried.load(SeqCst) < 2 * HELD, "{} records tried", tried.load(SeqCst));
    assert!(landed(&rig, &handle.id).is_empty());
}

/// The compaction is stored and its answer waits behind a read of the transcript when a later write fails, with the thread open or
/// at its exit: the run is told that it is stored.
async fn stored_and_waiting_to_be_told(exits: bool) {
    let rig = Rig::new();
    let (reading, read) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    *lock(&rig.store.page_gate) = Some((reading.clone(), read.clone()));
    let (later, outcome) = (Arc::new(Notify::new()), Outcome::default());
    let answered = Arc::new(Notify::new());
    let (writes, told, answers) = (later.clone(), outcome.clone(), answered.clone());
    rig.set_script(Arc::new(move |run| {
        let (writes, told, answers) = (writes.clone(), told.clone(), answers.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let compacts = async {
                let compacted = run.port.compacted(compaction()).await;
                *lock(&told) = Some(compacted);
                answers.notify_one();
            };
            let writes = async {
                writes.notified().await;
                let _ = run.port.commit_item(row("later")).await;
            };
            tokio::join!(compacts, writes);
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = Arc::new(SessionDirectory::new(rig.deps()));
    let handle = start_thread(&directory).await;
    awaiting(|| "the read of the transcript".to_owned(), reading.notified()).await;
    turn(&handle, "first task", "op-1").await;
    let stored = || landed(&rig, &handle.id) == ["compaction"] && handle.cell.unacked.load(SeqCst) == 0;
    crate::eventually_on!(&[&handle.cell.stepped, &rig.store.committed], || stored().then_some(())).await;
    assert!(lock(&outcome).is_none(), "its answer waits for the read");
    *lock(&rig.store.failing) = Some("EIO: injected".into());
    let (commit_tx, commit_rx) = std::sync::mpsc::channel();
    let commit_arrived = Arc::new(Notify::new());
    *lock(&rig.store.commit_gate) = Some((commit_arrived.clone(), commit_rx));
    later.notify_one();
    awaiting(|| "the later write".to_owned(), commit_arrived.notified()).await;
    let exiting = exits.then(|| tokio::spawn(async move { directory.shutdown().await }));
    if exits {
        crate::eventually_on!(&[&handle.cell.stepped], || handle.cell.closed.load(SeqCst).then_some(())).await;
    }
    commit_tx.send(()).expect("the write waits");
    if !exits {
        crate::eventually_on!(&[&rig.notices.1], || lock(&rig.notices.0).iter().any(|notice| notice == "save-failed").then_some(())).await;
        read.notify_one();
    }
    awaiting(|| format!("the answer, exits={exits}"), answered.notified()).await;
    assert!(matches!(*lock(&outcome), Some(Ok(()))), "exits={exits}: {:?}", lock(&outcome));
    assert_eq!(landed(&rig, &handle.id), ["compaction"], "exits={exits}");
    read.notify_one();
    if let Some(exiting) = exiting {
        awaiting(|| "the exit".to_owned(), exiting).await.expect("it ended");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_stored_and_waiting_to_be_told_is_not_failed_by_a_later_write() {
    stored_and_waiting_to_be_told(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_stored_and_waiting_to_be_told_is_not_failed_by_an_exit() {
    stored_and_waiting_to_be_told(true).await;
}
