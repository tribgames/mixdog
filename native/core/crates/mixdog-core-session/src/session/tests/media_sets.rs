//! Generations one turn started wake their session once, when the last of them has ended.

use std::sync::atomic::Ordering::SeqCst;

use mixdog_core_api::work_provenance::LaunchProvenance;
use mixdog_core_api::work_provenance::WorkKind;
use mixdog_core_api::work_provenance::WorkProvenance;
use mixdog_core_api::work_provenance::WorkState;
use mixdog_protocol::PromptContent;
use mixdog_tools::exec::TaskNotifier;

use super::*;

/// What each turn of the rig was given.
fn turns(rig: &Rig) -> Arc<Mutex<Vec<String>>> {
    let started: Arc<Mutex<Vec<String>>> = Arc::default();
    let seen = started.clone();
    rig.set_script(Arc::new(move |run| {
        let seen = seen.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            if let PromptContent::Text(text) = &run.input.prompt {
                lock(&seen).push(text.clone());
            }
            RunOutcome::Completed(Default::default())
        })
    }));
    started
}

/// The tasks `tasks` are generations of one turn, started in that order.
fn generations(wakes: &mixdog_tools::exec::WakeHub, thread: &ThreadId, tasks: &[&str]) {
    for task in tasks {
        wakes.gather(thread, "turn-made", task, wakes.generation_order());
    }
}

/// The end of `task` reaches the session, and the session has looked at its queue.
async fn ends(directory: &SessionDirectory, handle: &SessionHandle, task: &str, status: &str) {
    assert!(directory.finished(&handle.id, "tool", task, status, format!("{task} {status}")).await);
    caught_up(handle).await;
}

async fn rests_after(handle: &SessionHandle, started: &Mutex<Vec<String>>, count: usize) {
    eventually_on!(&[&handle.cell.stepped], || (lock(started).len() == count && settled_idle(handle) && handle.cell.queue.load().is_empty()).then_some(()))
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_last_generation_to_end_wakes_the_session_once_with_every_result_in_start_order() {
    let rig = Rig::new();
    let started = turns(&rig);
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    generations(&rig.wakes, &handle.id, &["task_call_a", "task_call_b", "task_call_c"]);

    ends(&directory, &handle, "task_call_c", "failed").await;
    ends(&directory, &handle, "task_call_a", "completed").await;
    assert!(lock(&started).is_empty() && idle(&handle), "one of the set still runs");
    assert_eq!(handle.cell.queue.load().len(), 2);

    // The last one ends with nothing to tell, as a silent cancel does.
    rig.wakes.gather_over(&handle.id, "task_call_b");
    rests_after(&handle, &started, 1).await;
    assert_eq!(*lock(&started), ["task_call_a completed\ntask_call_c failed"]);
    directory.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wake_for_another_task_takes_what_has_ended_and_the_set_tells_only_the_rest() {
    let rig = Rig::new();
    let started = turns(&rig);
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    generations(&rig.wakes, &handle.id, &["task_call_a", "task_call_b"]);

    ends(&directory, &handle, "task_call_a", "completed").await;
    assert!(lock(&started).is_empty());
    ends(&directory, &handle, "task_call_other", "completed").await;
    rests_after(&handle, &started, 1).await;
    ends(&directory, &handle, "task_call_b", "cancelled").await;
    rests_after(&handle, &started, 2).await;
    assert_eq!(*lock(&started), ["task_call_a completed\ntask_call_other completed", "task_call_b cancelled"]);
    directory.shutdown().await;
}

/// The next core has no set: what the queue held back for a generation that was still running wakes the session once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restart_mid_set_tells_what_had_ended_once() {
    let rig = Rig::new();
    let started = turns(&rig);
    let id = cut_mid_set(&rig, json!({})).await;

    let (restarted, provenance) = next_core(&rig, running(&id, "task_call_b")).await;
    restarted.tell_cut_calls().await;

    let reopened = restarted.open_handle(&id, &context()).await.expect("the thread");
    rests_after(&reopened, &started, 1).await;
    assert_eq!(*lock(&started), ["task_call_a completed"]);
    settled(&provenance, "task_call_b").await;
    restarted.shutdown().await;
}

/// The owner opens before the cut generations are looked at, as a client or a worker's parent may: they are still told of.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_opened_before_the_cut_generations_are_looked_at_is_still_woken_once() {
    let rig = Rig::new();
    let started = turns(&rig);
    let id = cut_mid_set(&rig, json!({})).await;
    let (restarted, provenance) = next_core(&rig, running(&id, "task_call_b")).await;
    let reopened = restarted.open_handle(&id, &context()).await.expect("the thread");
    eventually_on!(&[&reopened.cell.stepped], || reopened.recovered().then_some(())).await;
    caught_up(&reopened).await;
    restarted.tell_cut_calls().await;

    rests_after(&reopened, &started, 1).await;
    assert_eq!(*lock(&started), ["task_call_a completed"]);
    settled(&provenance, "task_call_b").await;
    restarted.shutdown().await;
}

/// The same for any other background call, which the core's end cut.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_opened_before_its_cut_call_is_looked_at_is_still_told_once() {
    let rig = Rig::new();
    let started = turns(&rig);
    let directory = SessionDirectory::new(rig.deps());
    let id = start_thread(&directory).await.id.clone();
    directory.shutdown().await;

    let cut = LaunchProvenance { operation: Some("web_fetch".into()), ..running(&id, "task_call_b") };
    let (restarted, provenance) = next_core(&rig, cut).await;
    let reopened = restarted.open_handle(&id, &context()).await.expect("the thread");
    eventually_on!(&[&reopened.cell.stepped], || reopened.recovered().then_some(())).await;
    caught_up(&reopened).await;
    restarted.tell_cut_calls().await;

    rests_after(&reopened, &started, 1).await;
    assert!(lock(&started)[0].contains("restarted while this tool call was running"), "{:?}", lock(&started));
    assert_eq!(provenance.get("task_call_b").expect("the record").state, WorkState::Failed);
    restarted.shutdown().await;
}

/// A wake the thread has not taken keeps the record open: the next start tries again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cut_generation_stays_open_until_its_owners_wake_is_taken() {
    let rig = Rig::new();
    let started = turns(&rig);
    let id = cut_mid_set(&rig, json!({ "autoWakeCompletions": false })).await;
    let (restarted, provenance) = next_core(&rig, running(&id, "task_call_b")).await;
    restarted.tell_cut_calls().await;
    let reopened = restarted.open_handle(&id, &context()).await.expect("the thread");
    caught_up(&reopened).await;
    tokio::time::sleep(Duration::from_millis(200)).await;

    assert!(lock(&started).is_empty());
    assert_eq!(provenance.get("task_call_b").expect("the record").state, WorkState::Running);
    restarted.shutdown().await;
}

/// A generation's end that waits for its set keeps holding the turn loop, as one that wakes at once does until its turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_held_generations_report_keeps_its_hold() {
    let rig = Rig::new();
    let _started = turns(&rig);
    let directory = SessionDirectory::new(rig.deps());
    let provenance = mixdog_store::work_provenance::WorkProvenanceStore::in_memory();
    directory.set_provenance(provenance.clone());
    let handle = start_thread(&directory).await;
    generations(&rig.wakes, &handle.id, &["task_call_a", "task_call_b"]);
    let lease = provenance.admit(running(&handle.id, "task_call_a")).await.expect("admitted");

    ends(&directory, &handle, "task_call_a", "completed").await;
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;
    caught_up(&handle).await;
    drop(lease);

    let holding = provenance.holding(handle.id.as_str());
    assert!(holding.iter().any(|held| held.work.task_id == "task_call_a" && held.reporting), "the queued report holds: {}", holding.len());
    directory.shutdown().await;
}

fn context() -> mixdog_core_api::call::CallContext {
    mixdog_core_api::call::CallContext::internal("test")
}

fn running(thread: &ThreadId, task: &str) -> LaunchProvenance {
    LaunchProvenance {
        task_id: task.into(),
        kind: WorkKind::AgentTask,
        origin_thread: thread.as_str().to_owned(),
        turn_id: Some("turn-made".into()),
        tool_call_id: None,
        parent_task_id: None,
        operation: Some("media".into()),
        label: None,
        worker_session_id: None,
        worker_turn_id: None,
        queued_id: None,
        owns_worker_session: false,
        promoted: false,
        has_survivors: false,
        awaited: false,
        host_pid: 1,
        runtime_id: String::new(),
        state: WorkState::Running,
        admitted_at_ms: 1,
        settled_at_ms: None,
        completion_qid: None,
    }
}

/// A core that ends with one generation of two ended and queued; the thread's id.
async fn cut_mid_set(rig: &Rig, session: Value) -> ThreadId {
    let directory = SessionDirectory::new(rig.deps());
    let handle = super::start_with_session(&directory, session).await;
    let id = handle.id.clone();
    generations(&rig.wakes, &id, &["task_call_a", "task_call_b"]);
    ends(&directory, &handle, "task_call_a", "completed").await;
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;
    directory.shutdown().await;
    id
}

/// The next core over the same store, its provenance read back from a file that holds `cut`.
async fn next_core(rig: &Rig, cut: LaunchProvenance) -> (SessionDirectory, Arc<mixdog_store::work_provenance::WorkProvenanceStore>) {
    let dir = tempfile::tempdir().expect("provenance dir");
    let (path, io) = (dir.path().join("work-provenance.json"), mixdog_rt::testing::tokens().durability_io);
    let before = mixdog_store::work_provenance::WorkProvenanceStore::open(path.clone(), io).await.expect("opened");
    drop(before.admit(cut).await.expect("admitted"));
    drop(before);
    let provenance = mixdog_store::work_provenance::WorkProvenanceStore::open(path, io).await.expect("reopened");
    let mut parts = rig.deps_parts(rig.store.clone());
    parts.wakes = mixdog_tools::exec::WakeHub::new();
    let restarted = SessionDirectory::new(Arc::new(parts));
    restarted.set_provenance(provenance.clone());
    (restarted, provenance)
}

async fn settled(provenance: &mixdog_store::work_provenance::WorkProvenanceStore, task: &str) {
    let done = async {
        while provenance.get(task).expect("the record").state != WorkState::Failed {
            mixdog_rt::time::sleep(Duration::from_millis(10)).await;
        }
    };
    mixdog_rt::time::timeout(Duration::from_secs(10), done).await.expect("the record is settled");
}
