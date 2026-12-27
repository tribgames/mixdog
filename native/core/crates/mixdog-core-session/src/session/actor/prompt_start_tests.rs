use std::sync::Arc;
use std::sync::atomic::Ordering::SeqCst;

use mixdog_core_api::RunControl;
use mixdog_core_api::ThreadHandle;
use mixdog_protocol::PromptContent;
use mixdog_protocol::ThreadItem;
use mixdog_rt::LaneKind;
use mixdog_rt::testing::hold_full;
use serde_json::Value;
use serde_json::json;

use crate::eventually_on;
use crate::session::RunOutcome;
use crate::session::SessionDirectory;
use crate::session::SessionHandle;
use crate::session::StartHold;
use crate::session::testing::Rig;
use crate::session::testing::Script;
use crate::session::tests::caught_up;
use crate::session::tests::idle;
use crate::session::tests::start_thread;
use crate::session::tests::turn;

fn prompt_of(input: &mixdog_app_protocol::v2::thread::TurnInput) -> String {
    match &input.prompt {
        PromptContent::Text(text) => text.clone(),
        PromptContent::Parts(_) => String::new(),
    }
}

/// A run of `first` waits for `gate`; a run of `stop` waits for its interrupt; any other ends once its input is durable.
fn script(gate: Arc<tokio::sync::Notify>) -> Script {
    Arc::new(move |run| {
        let gate = gate.clone();
        Box::pin(async move {
            match prompt_of(&run.input).as_str() {
                "stop" => {
                    run.cancel.cancelled().await;
                    return RunOutcome::Interrupted;
                }
                "first" => gate.notified().await,
                _ => {}
            }
            if run.port.input_durable().await.is_err() {
                return RunOutcome::Interrupted;
            }
            RunOutcome::Completed(Default::default())
        })
    })
}

fn is_row(params: &Value, prompt: &str) -> bool {
    params["item"]["type"] == "userMessage" && params["item"]["displayText"] == prompt
}

/// Where the feed, read in order as a client reads it, held `prompt`'s row with the session idle before its turn ran: a
/// publication (`thread/frame`, the phone's) or an idle runtime after the row and before the turn's busy runtime.
fn idle_with_row(rig: &Rig, handle: &SessionHandle, prompt: &str) -> Vec<String> {
    let (mut told, mut waiting) = (false, false);
    let mut out = Vec::new();
    for (seq, method, params) in rig.feeds.frames(handle.id.as_str()) {
        match method.as_str() {
            "item/started" | "item/completed" if !told && is_row(&params, prompt) => (told, waiting) = (true, true),
            "thread/runtime/updated" if waiting && params["value"]["busy"] == true => waiting = false,
            "thread/runtime/updated" if waiting => out.push(format!("{seq}: an idle runtime")),
            "thread/frame" if waiting => out.push(format!("{seq}: a publication")),
            _ => {}
        }
    }
    if waiting {
        out.push("the end of the feed".to_owned());
    }
    out
}

fn told_row(rig: &Rig, handle: &SessionHandle, prompt: &str) -> bool {
    rig.feeds.frames(handle.id.as_str()).iter().any(|(_, method, params)| method.starts_with("item/") && is_row(params, prompt))
}

/// The snapshot (the actor's published view): whether it holds `prompt`'s row, and whether the session is busy.
fn snapshot(handle: &SessionHandle, prompt: &str) -> (bool, bool) {
    let view = handle.cell.view.load_full();
    let row = view.items.iter().any(|item| matches!(item.as_ref(), ThreadItem::UserMessage { display_text, .. } if display_text == prompt));
    (row, view.state.runtime.as_ref().is_some_and(|runtime| runtime.busy))
}

fn queues(rows: &Value, prompt: &str) -> bool {
    rows.as_array().is_some_and(|rows| rows.iter().any(|row| row["text"] == prompt))
}

/// Where the feed, read as a client reads it, held `prompt` (once queued) in neither the queue nor the rows at a publication
/// (`thread/frame`) or at its end.
fn in_neither(rig: &Rig, handle: &SessionHandle, prompt: &str) -> Vec<String> {
    let (mut queued, mut was_queued, mut row) = (false, false, false);
    let mut out = Vec::new();
    for (seq, method, params) in rig.feeds.frames(handle.id.as_str()) {
        match method.as_str() {
            "thread/queue/changed" => {
                queued = queues(&params["queued"], prompt);
                was_queued |= queued;
            }
            "item/started" | "item/completed" if is_row(&params, prompt) => row = true,
            "thread/frame" if was_queued && !queued && !row => out.push(format!("{seq}: a publication")),
            _ => {}
        }
    }
    if was_queued && !queued && !row {
        out.push("the end of the feed".to_owned());
    }
    out
}

/// Whether the snapshot's queue holds `prompt`.
fn queued_in_snapshot(handle: &SessionHandle, prompt: &str) -> bool {
    let view = handle.cell.view.load_full();
    view.state.queued.as_ref().is_some_and(|rows| rows.iter().any(|row| row["text"] == prompt))
}

/// A drain ready to go: `first` ran and ended, `second` waits in the queue, and the core's hold keeps the drain until `.2`
/// opens it.
async fn drain_ready(rig: &Rig) -> (SessionDirectory, Arc<SessionHandle>, tokio::sync::watch::Sender<StartHold>) {
    let gate = Arc::new(tokio::sync::Notify::new());
    rig.set_script(script(gate.clone()));
    let (hold, start_hold) = tokio::sync::watch::channel(StartHold::Open);
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.start_hold = start_hold;
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;
    assert_eq!(turn(&handle, "first", "op-1").await["kind"], "started");
    assert_eq!(turn(&handle, "second", "op-2").await["kind"], "queued");
    hold.send_replace(StartHold::Held);
    gate.notify_one();
    eventually_on!(&[&handle.cell.stepped], || (settled(&handle) && completed(rig, &handle).len() == 1).then_some(())).await;
    assert!(queued_in_snapshot(&handle, "second"));
    (directory, handle, hold)
}

fn settled(handle: &SessionHandle) -> bool {
    idle(handle) && handle.cell.unacked.load(SeqCst) == 0
}

fn completed(rig: &Rig, handle: &SessionHandle) -> Vec<Value> {
    rig.feeds.frames(handle.id.as_str()).into_iter().filter(|(_, method, _)| method == "turn/completed").map(|(_, _, params)| params).collect()
}

/// A start stopped while it is still at the disk: once it lands, the row and the busy session are told together, then the
/// turn's interrupted end; the row stays (a stop that does not restore the prompt keeps it).
#[tokio::test(start_paused = true)]
async fn a_start_stopped_before_it_lands_tells_its_row_with_its_turn_then_the_end() {
    let rig = Rig::new();
    rig.set_script(script(Default::default()));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    eventually_on!(&[&handle.cell.stepped], || settled(&handle).then_some(())).await;
    let disk = hold_full(LaneKind::DurabilityIo);
    let started = {
        let handle = handle.clone();
        tokio::spawn(async move { turn(&handle, "stop", "op-1").await })
    };
    let run = eventually_on!(&[&handle.cell.stepped], || handle.cell.run.load_full()).await;
    disk.met_by_a_submit().await;
    handle.interrupt(&run.turn, None).expect("interrupt");
    caught_up(&handle).await;
    assert!(!told_row(&rig, &handle, "stop"), "nothing of the start is told before it lands");
    assert_eq!(snapshot(&handle, "stop"), (false, false));

    drop(disk);
    assert_eq!(started.await.expect("the start")["kind"], "started");
    eventually_on!(&[&handle.cell.stepped], || (settled(&handle) && completed(&rig, &handle).len() == 1).then_some(())).await;
    assert_eq!(idle_with_row(&rig, &handle, "stop"), Vec::<String>::new());
    let feed = rig.feeds.frames(handle.id.as_str());
    let at = |wanted: &dyn Fn(&str, &Value) -> bool| feed.iter().position(|(_, method, params)| wanted(method, params)).expect("told");
    let (row, start, end) = (
        at(&|method, params| method.starts_with("item/") && is_row(params, "stop")),
        at(&|method, _| method == "turn/started"),
        at(&|method, _| method == "turn/completed"),
    );
    assert!(row < start && start < end, "the row, its start, then its end: {row} {start} {end}");
    assert_eq!(completed(&rig, &handle)[0]["turn"]["status"], "interrupted");
    assert_eq!(snapshot(&handle, "stop"), (true, false), "the stopped turn's row stays, the session idle after its end");
}

/// A drained prompt whose start is refused (the write of its atomic dequeue + row + start unit fails): the entire
/// unit rolls back so the dequeue is not persisted, the prompt stays durably queued, nothing of the start is told,
/// and the session goes on without losing the prompt.
#[tokio::test(start_paused = true)]
async fn a_drained_prompt_whose_start_is_refused_stays_queued_and_runs_later() {
    use mixdog_store::schema::record::{QueueAction, Record};
    let rig = Rig::new();
    let (_directory, handle, hold) = drain_ready(&rig).await;
    let second = |record: &Record| {
        matches!(record, Record::Item(item)
            if matches!(&item.body, mixdog_store::schema::blob::Slot::Inline(body) if body["content"] == "second"))
    };
    *crate::session::testing::lock(&rig.store.fail_when) = Some((Box::new(second), false));
    hold.send_replace(StartHold::Open);
    eventually_on!(&[&handle.cell.stepped], || (settled(&handle)
        && !handle.cell.busy.load(SeqCst)
        && crate::session::testing::lock(&rig.store.fail_when).is_none())
    .then_some(()))
    .await;
    caught_up(&handle).await;
    assert!(!told_row(&rig, &handle, "second"), "the refused start's row is never told");
    assert_eq!(snapshot(&handle, "second"), (false, false));
    assert_eq!(rig.feeds.frames(handle.id.as_str()).iter().filter(|(_, method, _)| method == "turn/started").count(), 1, "only the first turn started");
    assert!(queued_in_snapshot(&handle, "second"), "the refused start rolls back its dequeue so the prompt stays queued");
    assert!(
        !rig.store.records(&handle.id).iter().any(|(_, r)| matches!(r, Record::Queue(q) if q.action == QueueAction::Dequeue)),
        "no dequeue record landed on disk when the start unit failed"
    );

    assert_eq!(turn(&handle, "third", "op-3").await["kind"], "started", "a later turn starts");
    eventually_on!(&[&handle.cell.stepped], || (settled(&handle) && completed(&rig, &handle).len() == 3).then_some(())).await;
    assert!(!queued_in_snapshot(&handle, "second"), "second drained and ran after third completed");
    assert_eq!(snapshot(&handle, "second"), (true, false));
    assert_eq!(snapshot(&handle, "third"), (true, false));
    assert_eq!(idle_with_row(&rig, &handle, "second"), Vec::<String>::new());
    assert_eq!(idle_with_row(&rig, &handle, "third"), Vec::<String>::new());
    assert_eq!(in_neither(&rig, &handle, "second"), Vec::<String>::new());
}

/// A drained prompt whose start is deferred behind the idle auto-clear's compaction: it stays durably queued while
/// the compaction runs (so a crash during compaction never loses it, and compaction writes are not blocked behind it),
/// and its dequeue, input row, and turn start land atomically once the compaction ends.
#[tokio::test(start_paused = true)]
async fn a_drained_prompt_deferred_behind_the_idle_clear_stays_queued_until_start() {
    use mixdog_store::schema::record::{QueueAction, Record};
    let rig = Rig::new();
    let (_directory, handle, hold) = drain_ready(&rig).await;
    // Armed only now: with a zero window the first turn's own start would be cleared too, and that compaction, held and
    // given up at its bound, would stay parked on the hold and take the release meant for the deferred start's.
    *crate::session::testing::lock(&rig.compaction.route) = mixdog_app_protocol::v2::thread::ThreadRoute {
        auto_clear: Some(json!({ "enabled": true, "idleMs": 0, "minContextPercent": 0 })),
        ..Default::default()
    };
    let compaction = Arc::new(tokio::sync::Notify::new());
    *crate::session::testing::lock(&rig.compaction.hold) = Some(compaction.clone());
    hold.send_replace(StartHold::Open);
    eventually_on!(&[&handle.cell.stepped, &rig.compaction.called], || {
        crate::session::testing::lock(&rig.compaction.calls).iter().any(|call| call.starts_with("compact auto_clear")).then_some(())
    })
    .await;
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;
    caught_up(&handle).await;
    assert!(idle(&handle), "the turn waits for the compaction");
    assert!(!told_row(&rig, &handle, "second"));
    assert_eq!(snapshot(&handle, "second"), (false, false), "nothing of the turn yet while compacting");
    assert!(queued_in_snapshot(&handle, "second"), "the prompt stays queued during compaction so a crash cannot lose it");
    assert!(
        !rig.store.records(&handle.id).iter().any(|(_, r)| matches!(r, Record::Queue(q) if q.action == QueueAction::Dequeue)),
        "no dequeue record lands on disk before the turn starts"
    );

    *crate::session::testing::lock(&rig.compaction.hold) = None;
    compaction.notify_one();
    eventually_on!(&[&handle.cell.stepped], || (settled(&handle) && completed(&rig, &handle).len() == 2).then_some(())).await;
    assert!(!queued_in_snapshot(&handle, "second"));
    assert_eq!(snapshot(&handle, "second"), (true, false));
    assert_eq!(idle_with_row(&rig, &handle, "second"), Vec::<String>::new());
    assert_eq!(in_neither(&rig, &handle, "second"), Vec::<String>::new());
}

/// The queued-start loss window is closed:
/// (1) A crash while a drained prompt is reading facts (before its start unit commits) leaves it durably queued on disk,
///     and recovery runs it once without loss.
/// (2) On a healthy drain, `Queue(Dequeue)`, `Item(user)`, and `Run(Started)` commit in one single atomic store batch.
/// (3) A crash immediately after that batch commits recovers the started turn once and never re-runs the prompt from the queue.
#[tokio::test(start_paused = true)]
async fn a_drained_prompt_commits_dequeue_and_start_atomically_and_recovers_without_loss_or_duplicate() {
    use mixdog_core_api::call::CallContext;
    use mixdog_store::schema::blob::Slot;
    use mixdog_store::schema::record::{QueueAction, Record, RunPhase};

    // Case 1: Crash before the drained prompt's start commits -> still queued on disk, runs once on recovery.
    {
        let rig = Rig::new();
        let (directory, handle, hold) = drain_ready(&rig).await;
        let io = hold_full(LaneKind::InteractiveIo);
        hold.send_replace(StartHold::Open);
        io.met_by_a_submit().await;
        caught_up(&handle).await;

        let on_disk = rig.store.records(&handle.id);
        assert!(
            !on_disk.iter().any(|(_, r)| matches!(r, Record::Queue(q) if q.action == QueueAction::Dequeue)),
            "dequeue must not be persisted before the turn's start commits"
        );
        let thread_id = handle.id.clone();
        drop(io);
        drop(directory);

        let replay = Rig::new();
        let ran: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
        let ran_seen = ran.clone();
        replay.set_script(Arc::new(move |run| {
            let ran_seen = ran_seen.clone();
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                crate::session::testing::lock(&ran_seen).push(prompt_of(&run.input));
                RunOutcome::Completed(Default::default())
            })
        }));
        for (_, record) in on_disk {
            replay.store.append_record(&thread_id, record);
        }
        let restarted = SessionDirectory::new(replay.deps());
        let reopened = restarted.open_handle(&thread_id, &CallContext::internal("test")).await.expect("reopen");
        eventually_on!(&[&reopened.cell.stepped], || reopened.recovered().then_some(())).await;
        assert!(queued_in_snapshot(&reopened, "second"), "prompt survived the crash in the queue");
        assert_eq!(snapshot(&reopened, "second"), (false, false));

        reopened.cell.deliver(crate::session::control::Ctl::Resumed);
        eventually_on!(&[&reopened.cell.stepped], || (settled(&reopened) && !queued_in_snapshot(&reopened, "second")).then_some(())).await;
        assert_eq!(*crate::session::testing::lock(&ran), vec!["second".to_owned()], "recovered prompt runs exactly once");
        assert_eq!(snapshot(&reopened, "second"), (true, false));
        restarted.shutdown().await;
    }

    // Case 2 & 3: Dequeue + user item + Run(Started) land in one single store batch; crash after commit causes no duplicate run.
    {
        let rig = Rig::new();
        let gate1 = Arc::new(tokio::sync::Notify::new());
        let gate2 = Arc::new(tokio::sync::Notify::new());
        let started_prompts: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
        let (g1, g2, sp) = (gate1.clone(), gate2.clone(), started_prompts.clone());
        rig.set_script(Arc::new(move |run| {
            let (g1, g2, sp) = (g1.clone(), g2.clone(), sp.clone());
            Box::pin(async move {
                if run.port.input_durable().await.is_err() {
                    return RunOutcome::Interrupted;
                }
                let text = prompt_of(&run.input);
                crate::session::testing::lock(&sp).push(text.clone());
                match text.as_str() {
                    "first" => g1.notified().await,
                    "second" => g2.notified().await,
                    _ => {}
                }
                RunOutcome::Completed(Default::default())
            })
        }));
        let (hold, start_hold) = tokio::sync::watch::channel(StartHold::Open);
        let mut deps = rig.deps_parts(rig.store.clone());
        deps.start_hold = start_hold;
        let directory = SessionDirectory::new(Arc::new(deps));
        let handle = start_thread(&directory).await;
        assert_eq!(turn(&handle, "first", "op-1").await["kind"], "started");
        assert_eq!(turn(&handle, "second", "op-2").await["kind"], "queued");
        hold.send_replace(StartHold::Held);
        gate1.notify_one();
        eventually_on!(&[&handle.cell.stepped], || (settled(&handle) && completed(&rig, &handle).len() == 1).then_some(())).await;

        let batches_before = rig.store.batches_of(&handle.id).len();
        let records_before = rig.store.records(&handle.id).len();
        hold.send_replace(StartHold::Open);
        eventually_on!(&[&handle.cell.stepped], || (crate::session::testing::lock(&started_prompts).len() == 2).then_some(())).await;

        let new_batches = rig.store.batches_of(&handle.id)[batches_before..].to_vec();
        let new_records = rig.store.records(&handle.id)[records_before..].to_vec();
        let mut offset = 0;
        let mut start_batch = None;
        for len in &new_batches {
            let slice = &new_records[offset..offset + *len];
            offset += *len;
            if slice.iter().any(|(_, r)| matches!(r, Record::Run(run) if run.phase == RunPhase::Started)) {
                start_batch = Some(slice);
                break;
            }
        }
        let batch = start_batch.expect("start batch committed");
        let has_dequeue = batch.iter().any(|(_, r)| matches!(r, Record::Queue(q) if q.action == QueueAction::Dequeue));
        let has_item = batch.iter().any(|(_, r)| matches!(r, Record::Item(item) if matches!(&item.body, Slot::Inline(body) if body["content"] == "second")));
        let has_started = batch.iter().any(|(_, r)| matches!(r, Record::Run(run) if run.phase == RunPhase::Started));
        assert!(has_dequeue && has_item && has_started, "dequeue, user row, and Run(Started) must commit in one atomic batch: {batch:?}");

        // Crash while `second`'s turn is in flight: reopen on a snapshot of the log.
        let on_disk = rig.store.records(&handle.id);
        let thread_id = handle.id.clone();
        gate2.notify_one();
        drop(directory);

        let replay = Rig::new();
        let reopened_runs: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
        let rr = reopened_runs.clone();
        replay.set_script(Arc::new(move |run| {
            let rr = rr.clone();
            Box::pin(async move {
                crate::session::testing::lock(&rr).push(prompt_of(&run.input));
                RunOutcome::Completed(Default::default())
            })
        }));
        for (_, record) in on_disk {
            replay.store.append_record(&thread_id, record);
        }
        let restarted = SessionDirectory::new(replay.deps());
        let reopened = restarted.open_handle(&thread_id, &CallContext::internal("test")).await.expect("reopen");
        eventually_on!(&[&reopened.cell.stepped], || reopened.recovered().then_some(())).await;
        assert!(reopened.cell.queue.load().is_empty(), "atomically dequeued prompt must not reappear in queue on recovery");
        assert!(snapshot(&reopened, "second").0, "started turn's prompt row is in the transcript");

        let passes = reopened.cell.drain_passes.load(SeqCst);
        reopened.cell.deliver(crate::session::control::Ctl::Resumed);
        eventually_on!(&[&reopened.cell.stepped], || (settled(&reopened) && reopened.cell.drain_passes.load(SeqCst) >= passes).then_some(())).await;
        caught_up(&reopened).await;
        assert!(crate::session::testing::lock(&reopened_runs).is_empty(), "no duplicate run of `second` after crash recovery");
        restarted.shutdown().await;
    }
}
