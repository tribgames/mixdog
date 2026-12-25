//! Turn loops over the rig, with the launch provenance attached: each stored turn end names its loop's start, the row that
//! closes a loop names its settlement, and the header and the runtime section carry the open loop. No job board lists the work
//! here (a pruned row or none at all): only the leases of its provenance hold a loop, held here as the jobs that run the work
//! and the hops that carry its reports hold them.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::Ordering::SeqCst;

use mixdog_agent::agent_tool::flow::seams::TurnResult;
use mixdog_core_api::Reply;
use mixdog_core_api::ThreadHandle;
use mixdog_core_api::call::CallContext;
use mixdog_core_api::call::CoreRequest;
use mixdog_core_api::ids::ItemId;
use mixdog_core_api::ids::Method;
use mixdog_core_api::ids::QueuedId;
use mixdog_core_api::thread::Stop;
use mixdog_core_api::work_provenance::LaunchProvenance;
use mixdog_core_api::work_provenance::WorkKind;
use mixdog_core_api::work_provenance::WorkLease;
use mixdog_core_api::work_provenance::WorkProvenance;
use mixdog_core_api::work_provenance::WorkState;
use mixdog_protocol::PromptContent;
use mixdog_protocol::ThreadId;
use mixdog_protocol::ThreadItem;
use mixdog_store::schema::record::Record;
use mixdog_store::schema::record::RunPhase;
use mixdog_store::work_provenance::WorkProvenanceStore;
use mixdog_tools::exec::TaskNotifier;
use serde_json::Value;
use serde_json::json;
use tokio::sync::Notify;

use super::ItemCommit;
use super::SessionDirectory;
use super::SessionHandle;
use super::seams::RunOutcome;
use super::testing::Rig;
use super::testing::lock;
use super::tests::attached_runtime;
use super::tests::connection;
use super::tests::idle;
use super::tests::request;
use super::tests::settled_idle;
use super::tests::start_thread;
use super::tests::start_with_session;
use super::tests::turn;
use super::turn_loop::HEADER_KEY;
use super::turn_loop::LOOP_DONE;
use super::turn_loop::LOOP_SETTLED_AT;
use super::turn_loop::LOOP_STARTED_AT;
use crate::eventually_on;

fn answer() -> RunOutcome {
    RunOutcome::Completed(Box::new(TurnResult { content: "done".into(), iterations: 1, ..Default::default() }))
}

fn record(task: &str, kind: WorkKind, origin: &str, turn: Option<&str>, parent: Option<&str>) -> LaunchProvenance {
    LaunchProvenance {
        task_id: task.to_owned(),
        kind,
        origin_thread: origin.to_owned(),
        turn_id: turn.map(str::to_owned),
        tool_call_id: None,
        parent_task_id: parent.map(str::to_owned),
        operation: Some(if kind == WorkKind::ShellJob { "shell" } else { "spawn" }.to_owned()),
        label: None,
        worker_session_id: None,
        worker_turn_id: None,
        queued_id: None,
        owns_worker_session: false,
        promoted: false,
        has_survivors: false,
        host_pid: 0,
        runtime_id: String::new(),
        state: WorkState::Admitted,
        admitted_at_ms: 0,
        settled_at_ms: None,
        completion_qid: None,
    }
}

/// What the next turn does before it answers, and the leases of the work the turns launched.
#[derive(Default)]
struct Next {
    /// The work it launches as its own: `(task id, kind, fast)`, a fast one ended with its report on its way before the turn ends.
    launch: Vec<(&'static str, WorkKind, bool)>,
    /// Told once it launched its work.
    launched: Option<Arc<Notify>>,
    /// A gate it waits for then (one never opened: the process dies in the turn).
    gate: Option<Arc<Notify>>,
    /// The execution leases of the work that runs, as the jobs running it hold them.
    runs: HashMap<String, WorkLease>,
    /// The leases of the reports on their way, as the hops carrying them hold them.
    reports: HashMap<String, WorkLease>,
}

type Plan = Arc<Mutex<Next>>;

/// Every turn answers, first doing what the plan holds for it then.
fn launching(rig: &Rig, provenance: &Arc<WorkProvenanceStore>) -> Plan {
    let plan = Plan::default();
    let (next, provenance, clock) = (plan.clone(), provenance.clone(), rig.clock.clone());
    rig.set_script(Arc::new(move |run| {
        let (provenance, clock, held) = (provenance.clone(), clock.clone(), next.clone());
        let (launch, launched, gate) = {
            let mut next = lock(&next);
            (std::mem::take(&mut next.launch), next.launched.take(), next.gate.take())
        };
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            for (task, kind, fast) in launch {
                let lease = provenance.admit(record(task, kind, run.thread.as_str(), Some(run.turn.as_str()), None)).await.expect("admitted");
                if fast {
                    let now = clock.0.load(SeqCst);
                    let report = provenance.hold(task).expect("a report's lease");
                    lease.end_at(now);
                    provenance.mark_settled(task, WorkState::Completed, now).await;
                    lock(&held).reports.insert(task.to_owned(), report);
                } else {
                    lock(&held).runs.insert(task.to_owned(), lease);
                }
            }
            if let Some(launched) = launched {
                launched.notify_one();
            }
            if let Some(gate) = gate {
                gate.notified().await;
            }
            answer()
        })
    }));
    plan
}

fn plan(plan: &Plan, launch: &[(&'static str, WorkKind, bool)]) {
    lock(plan).launch = launch.to_vec();
}

const AGENT: WorkKind = WorkKind::AgentTask;
const SHELL: WorkKind = WorkKind::ShellJob;

/// The rig's sessions over an in-memory launch provenance.
fn rigged() -> (Rig, SessionDirectory, Arc<WorkProvenanceStore>) {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let provenance = WorkProvenanceStore::in_memory();
    directory.set_provenance(provenance.clone());
    (rig, directory, provenance)
}

fn at(rig: &Rig, ms: u64) {
    rig.clock.0.store(ms, SeqCst);
}

/// A row that says where a loop stands.
#[derive(Debug, PartialEq, Eq)]
enum Row {
    /// A turn end: its loop's start, and the loop's settlement when the end closed it.
    End(Option<i64>, Option<i64>),
    /// The row that closed a loop between turns: its start and its settlement.
    Done(Option<i64>, Option<i64>),
}

fn end(started: i64, settled: Option<i64>) -> Row {
    Row::End(Some(started), settled)
}

fn done(started: i64, settled: i64) -> Row {
    Row::Done(Some(started), Some(settled))
}

fn rows(handle: &SessionHandle) -> Vec<Row> {
    let view = handle.cell.view.load_full();
    view.items
        .iter()
        .filter_map(|item| match item.as_ref() {
            ThreadItem::TurnEnd { meta, .. } => {
                Some(Row::End(meta.ext.get(LOOP_STARTED_AT).and_then(Value::as_i64), meta.ext.get(LOOP_SETTLED_AT).and_then(Value::as_i64)))
            }
            ThreadItem::StatusRow { kind, meta, .. } if kind == LOOP_DONE => {
                Some(Row::Done(meta.ext.get(LOOP_STARTED_AT).and_then(Value::as_i64), meta.ext.get(LOOP_SETTLED_AT).and_then(Value::as_i64)))
            }
            _ => None,
        })
        .collect()
}

/// The rows once `count` are shown and the session settled.
async fn shown(handle: &SessionHandle, count: usize) -> Vec<Row> {
    eventually_on!(&[&handle.cell.stepped], || (rows(handle).len() == count && settled_idle(handle)).then(|| rows(handle))).await
}

/// The runtime section's open loop, as the view holds it.
fn shown_loop(handle: &SessionHandle) -> Option<Value> {
    handle.cell.view.load_full().state.runtime.as_ref().and_then(|runtime| runtime.turn_loop.clone())
}

/// The open loop's start as the header keeps it and as the runtime section shows it.
fn open_loop(handle: &SessionHandle) -> (Option<i64>, Option<i64>) {
    let header = handle.cell.header.load().get(HEADER_KEY).and_then(|open| open["startedAt"].as_i64());
    (header, shown_loop(handle).and_then(|open| open["startedAt"].as_i64()))
}

/// The run of `task` exits at `at` with no report.
async fn ended(next: &Plan, provenance: &WorkProvenanceStore, task: &str, state: WorkState, at: u64) {
    provenance.mark_settled(task, state, at).await;
    let lease = lock(next).runs.remove(task).expect("its run's lease");
    lease.end_at(at);
}

/// The run of `task` exits at `at` and its report goes to `owner`, as the job board and the shell jobs do it: the report takes
/// its lease while the run's still lives.
async fn reported(directory: &SessionDirectory, provenance: &WorkProvenanceStore, next: &Plan, owner: &ThreadId, task: &str, state: WorkState, at: u64) {
    let report = provenance.hold(task).expect("a report's lease");
    ended(next, provenance, task, state, at).await;
    lock(next).reports.insert(task.to_owned(), report);
    delivered(directory, next, owner, task).await;
}

/// The report of `task` reaches `owner`, which takes it with a lease of its own, then the hop that carried it lets go of its.
async fn delivered(directory: &SessionDirectory, next: &Plan, owner: &ThreadId, task: &str) {
    directory.finished(owner, "agent", task, "completed", format!("{task} finished.")).await;
    let carried = lock(next).reports.remove(task);
    drop(carried);
}

#[tokio::test(start_paused = true)]
async fn a_turn_that_leaves_nothing_behind_is_a_loop_of_its_own() {
    let (rig, directory, provenance) = rigged();
    launching(&rig, &provenance);
    let handle = start_thread(&directory).await;
    at(&rig, 1_000);
    turn(&handle, "one", "op-1").await;
    assert_eq!(shown(&handle, 1).await, [end(1_000, Some(1_000))], "its end closes the loop");
    assert_eq!(open_loop(&handle), (None, None), "neither the header nor the runtime section keeps a loop");
}

/// The work a turn launched holds its loop, which the header and the runtime section carry alike (a client attaching while it
/// waits reads it too); the turn its report starts joins the loop, and closes it.
#[tokio::test(start_paused = true)]
async fn work_the_loop_launched_holds_it_and_the_turn_of_its_report_closes_it() {
    let (rig, directory, provenance) = rigged();
    let next = launching(&rig, &provenance);
    let handle = start_thread(&directory).await;
    let (launched, gate) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    {
        let mut next = lock(&next);
        next.launch = vec![("a1", AGENT, false)];
        (next.launched, next.gate) = (Some(launched.clone()), Some(gate.clone()));
    }
    at(&rig, 1_000);
    turn(&handle, "start an agent", "op-1").await;
    launched.notified().await;
    // Its job starts its worker before the turn ends: the agent is at work, not waiting to start.
    provenance.bind_worker_session("a1", "worker-a1", true).await;
    gate.notify_one();
    assert_eq!(shown(&handle, 1).await, [end(1_000, None)]);
    assert_eq!(open_loop(&handle), (Some(1_000), Some(1_000)));
    let attached = attached_runtime(&handle, 7).await;
    let header = handle.cell.header.load().get(HEADER_KEY).cloned().expect("kept");
    assert_eq!(attached["turnLoop"]["turnId"], header["turnId"], "the snapshot and the header name the same loop");
    assert_eq!(
        [&attached["turnLoop"]["startedAt"], &attached["turnLoop"]["running"], &attached["turnLoop"]["queued"], &attached["turnLoop"]["shells"]],
        [&json!(1_000), &json!(1), &json!(0), &json!(0)]
    );

    at(&rig, 5_000);
    reported(&directory, &provenance, &next, &handle.id, "a1", WorkState::Completed, 4_000).await;
    assert_eq!(shown(&handle, 2).await[1], end(1_000, Some(5_000)), "the report's turn is of the loop and closes it");
    assert_eq!(open_loop(&handle), (None, None));

    at(&rig, 9_000);
    turn(&handle, "next", "op-2").await;
    assert_eq!(shown(&handle, 3).await[2], end(9_000, Some(9_000)), "after the loop closed: a loop of its own");
}

/// An agent and a shell job that finished before the turn that launched them ended report after that end: their reports on
/// their way hold the loop, and each report's turn joins it.
#[tokio::test(start_paused = true)]
async fn reports_of_fast_agents_and_shell_jobs_continue_the_loop_that_launched_them() {
    let (rig, directory, provenance) = rigged();
    let next = launching(&rig, &provenance);
    let handle = start_thread(&directory).await;
    plan(&next, &[("a1", AGENT, true), ("s1", SHELL, true)]);
    at(&rig, 1_000);
    turn(&handle, "start fast work", "op-1").await;
    assert_eq!(shown(&handle, 1).await, [end(1_000, None)], "both settled before the end, their reports on their way");
    assert_eq!(shown_loop(&handle).expect("open")["reports"], json!(2));

    at(&rig, 3_000);
    delivered(&directory, &next, &handle.id, "a1").await;
    assert_eq!(shown(&handle, 2).await[1], end(1_000, None), "the shell job's report is still on its way");
    at(&rig, 4_000);
    delivered(&directory, &next, &handle.id, "s1").await;
    assert_eq!(shown(&handle, 3).await[2], end(1_000, Some(4_000)));
}

/// The user's message while the loop's work runs joins the loop; once that work settles with no report, the loop closes as of
/// that settlement, however much later the session hears of it: the row says the work was complete 3s after the loop began.
#[tokio::test(start_paused = true)]
async fn a_message_meanwhile_joins_the_loop_which_settles_as_of_its_last_work() {
    let (rig, directory, provenance) = rigged();
    let next = launching(&rig, &provenance);
    let handle = start_thread(&directory).await;
    plan(&next, &[("a1", AGENT, false)]);
    at(&rig, 1_000);
    turn(&handle, "start an agent", "op-1").await;
    shown(&handle, 1).await;
    at(&rig, 3_000);
    turn(&handle, "meanwhile", "op-2").await;
    assert_eq!(shown(&handle, 2).await[1], end(1_000, None), "the user's message is of the loop");

    at(&rig, 7_000);
    ended(&next, &provenance, "a1", WorkState::Cancelled, 4_000).await;
    assert_eq!(shown(&handle, 3).await[2], done(1_000, 4_000));
    assert_eq!(open_loop(&handle), (None, None));
}

/// A cancel that reports continues the loop through its report's turn; one told to nobody lets the loop go at its settlement.
#[tokio::test(start_paused = true)]
async fn a_reporting_cancel_continues_the_loop_and_a_silent_one_closes_it() {
    let (rig, directory, provenance) = rigged();
    let next = launching(&rig, &provenance);
    let handle = start_thread(&directory).await;
    plan(&next, &[("a1", AGENT, false), ("a2", AGENT, false)]);
    at(&rig, 1_000);
    turn(&handle, "start two agents", "op-1").await;
    shown(&handle, 1).await;

    at(&rig, 3_000);
    reported(&directory, &provenance, &next, &handle.id, "a1", WorkState::Cancelled, 2_000).await;
    assert_eq!(shown(&handle, 2).await[1], end(1_000, None), "the reported cancel's turn joins; the other agent still runs");
    at(&rig, 6_000);
    ended(&next, &provenance, "a2", WorkState::Cancelled, 5_000).await;
    assert_eq!(shown(&handle, 3).await[2], done(1_000, 5_000));
}

/// The turn a report starts launches work of its own: that work holds the loop the turn joined.
#[tokio::test(start_paused = true)]
async fn work_a_report_turn_launches_holds_the_loop() {
    let (rig, directory, provenance) = rigged();
    let next = launching(&rig, &provenance);
    let handle = start_thread(&directory).await;
    plan(&next, &[("a1", AGENT, false)]);
    at(&rig, 1_000);
    turn(&handle, "start an agent", "op-1").await;
    shown(&handle, 1).await;

    plan(&next, &[("a2", AGENT, false)]);
    at(&rig, 3_000);
    reported(&directory, &provenance, &next, &handle.id, "a1", WorkState::Completed, 2_000).await;
    assert_eq!(shown(&handle, 2).await[1], end(1_000, None), "the report's turn launched another agent");
    at(&rig, 5_000);
    reported(&directory, &provenance, &next, &handle.id, "a2", WorkState::Completed, 4_500).await;
    assert_eq!(shown(&handle, 3).await[2], end(1_000, Some(5_000)));
}

/// A pooled worker's calls on the session's assignment hold the session's loop past the assignment's own report.
#[tokio::test(start_paused = true)]
async fn a_pooled_workers_calls_on_the_assignment_hold_the_loop() {
    let (rig, directory, provenance) = rigged();
    let next = launching(&rig, &provenance);
    let handle = start_thread(&directory).await;
    plan(&next, &[("a1", AGENT, false)]);
    at(&rig, 1_000);
    turn(&handle, "start an agent", "op-1").await;
    shown(&handle, 1).await;
    let w1 = provenance.admit(record("w1", SHELL, "sess_worker", Some("turn_w"), Some("a1"))).await.expect("admitted");

    at(&rig, 3_000);
    reported(&directory, &provenance, &next, &handle.id, "a1", WorkState::Completed, 2_000).await;
    assert_eq!(shown(&handle, 2).await[1], end(1_000, None), "the worker's shell job on the assignment still runs");
    assert_eq!(shown_loop(&handle).expect("open")["shells"], json!(1));
    at(&rig, 7_000);
    provenance.mark_settled("w1", WorkState::Completed, 6_000).await;
    w1.end_at(6_000);
    assert_eq!(shown(&handle, 3).await[2], done(1_000, 6_000));
}

/// Agents waiting to start or for execution capacity are work of the loop, with none at work: the waiting row's label says
/// they are queued.
#[tokio::test(start_paused = true)]
async fn agents_waiting_for_capacity_hold_the_loop_with_none_at_work() {
    let (rig, directory, provenance) = rigged();
    let next = launching(&rig, &provenance);
    let handle = start_thread(&directory).await;
    let worker = start_thread(&directory).await;
    plan(&next, &[("a1", AGENT, false), ("a2", AGENT, false)]);
    at(&rig, 1_000);
    turn(&handle, "start two agents", "op-1").await;
    shown(&handle, 1).await;
    worker.cell.progress.send_modify(|progress| progress.stage_change("resource_wait", 0));
    provenance.bind_worker_session("a2", worker.id.as_str(), true).await;

    at(&rig, 2_000);
    turn(&handle, "meanwhile", "op-2").await;
    assert_eq!(shown(&handle, 2).await[1], end(1_000, None));
    let open = shown_loop(&handle).expect("open");
    assert_eq!([&open["running"], &open["queued"]], [&json!(0), &json!(2)], "one not started, one waiting for capacity");

    at(&rig, 4_000);
    ended(&next, &provenance, "a1", WorkState::Cancelled, 3_000).await;
    reported(&directory, &provenance, &next, &handle.id, "a2", WorkState::Completed, 3_500).await;
    assert_eq!(shown(&handle, 3).await[2], end(1_000, Some(4_000)));
}

/// Reports that arrive while a turn runs wait in the queue and wake one turn of the loop together; the same report again starts
/// nothing; a report of work whose loop already let it go is a loop of its own.
#[tokio::test(start_paused = true)]
async fn batched_duplicate_and_stale_reports() {
    let (rig, directory, provenance) = rigged();
    let next = launching(&rig, &provenance);
    let handle = start_thread(&directory).await;
    let (launched, gate) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    {
        let mut next = lock(&next);
        next.launch = vec![("a1", AGENT, true), ("a2", AGENT, true), ("a3", AGENT, false)];
        (next.launched, next.gate) = (Some(launched.clone()), Some(gate.clone()));
    }
    at(&rig, 1_000);
    turn(&handle, "start three agents", "op-1").await;
    launched.notified().await;
    at(&rig, 2_000);
    delivered(&directory, &next, &handle.id, "a1").await;
    delivered(&directory, &next, &handle.id, "a2").await;
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.queue.load().len() == 2).then_some(())).await;
    gate.notify_one();
    assert_eq!(shown(&handle, 2).await, [end(1_000, None), end(1_000, None)], "one turn takes both reports; the third agent runs");

    directory.queue_completion_durably(&handle.id, "agent", "a1", "completed", "a1 finished.".into()).await.expect("taken");
    eventually_on!(&[&handle.cell.stepped], || settled_idle(&handle).then_some(())).await;
    assert_eq!(rows(&handle).len(), 2, "the same report again starts no turn");

    at(&rig, 6_000);
    ended(&next, &provenance, "a3", WorkState::Cancelled, 5_000).await;
    assert_eq!(shown(&handle, 3).await[2], done(1_000, 5_000));
    at(&rig, 8_000);
    delivered(&directory, &next, &handle.id, "a3").await;
    assert_eq!(shown(&handle, 4).await[3], end(8_000, Some(8_000)), "a report the loop no longer waited for opens a loop of its own");
}

/// With completions not waking the session, a report holds no loop: the loop closes as of the work's settlement. Waking them
/// again opens nothing of that loop: what runs next is a loop of its own.
#[tokio::test(start_paused = true)]
async fn with_auto_wake_off_a_report_holds_no_loop_and_turning_it_on_opens_a_new_one() {
    let (rig, directory, provenance) = rigged();
    let next = launching(&rig, &provenance);
    let handle = start_with_session(&directory, json!({ "autoWakeCompletions": false })).await;
    plan(&next, &[("a1", AGENT, false)]);
    at(&rig, 1_000);
    turn(&handle, "start an agent", "op-1").await;
    shown(&handle, 1).await;

    at(&rig, 5_000);
    reported(&directory, &provenance, &next, &handle.id, "a1", WorkState::Completed, 4_000).await;
    assert_eq!(shown(&handle, 2).await[1], done(1_000, 4_000), "the held report is no continuation");
    assert_eq!(handle.cell.queue.load().len(), 1, "the report waits for a wake");

    at(&rig, 9_000);
    let on = json!({ "threadId": handle.id, "set": { "autoWakeCompletions": true }, "unset": [] });
    handle.request(CoreRequest { method: Method("thread/header/patch"), params: on, op: None, ctx: CallContext::internal("test") }).await.expect("patched");
    turn(&handle, "next", "op-2").await;
    let after = eventually_on!(&[&handle.cell.stepped], || {
        let shown = rows(&handle);
        (shown.len() > 2 && settled_idle(&handle) && handle.cell.queue.load().is_empty()).then_some(shown)
    })
    .await;
    assert!(after[2..].iter().all(|row| matches!(row, Row::End(Some(9_000), _))), "a loop of its own: {after:?}");
}

/// A prompt a user Stop held waits for the user's decision, not for the loop: promoted once the session was idle, it starts a
/// loop of its own. A message queued behind a turn runs unasked, and its turn joins the loop (see the spinner's test).
#[tokio::test(start_paused = true)]
async fn a_prompt_a_stop_held_starts_a_loop_of_its_own_when_promoted() {
    let (rig, directory, _provenance) = rigged();
    rig.set_script(Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            if matches!(&run.input.prompt, PromptContent::Text(text) if text == "work") {
                run.cancel.cancelled().await;
                return RunOutcome::Interrupted;
            }
            answer()
        })
    }));
    let handle = start_thread(&directory).await;
    at(&rig, 1_000);
    turn(&handle, "work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;
    let later = json!({ "threadId": handle.id, "opId": "op-2", "input": { "prompt": "after the task", "options": { "priority": "later" } } });
    let Reply::Value(queued) = handle.request(request("turn/start", later, "op-2")).await.expect("queued") else {
        panic!("turn/start answers a value");
    };
    let qid = queued["queuedId"].as_str().expect("queuedId").to_owned();
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.queue.load().len() == 1).then_some(())).await;
    handle.stop(Stop { turn: None, restore_prompt: None, submission_id: None, ctx: connection() }).await.expect("stop");
    let held = || handle.cell.queue.load().iter().any(|q| q.qid == qid && super::control::is_held_by_stop(&q.entry));
    eventually_on!(&[&handle.cell.stepped], || (settled_idle(&handle) && held()).then_some(())).await;
    assert_eq!(open_loop(&handle), (None, None), "the held prompt holds no loop");

    let before = rows(&handle).len();
    at(&rig, 9_000);
    handle.cell.steer(None, QueuedId::from(qid.as_str())).expect("promoted");
    assert_eq!(shown(&handle, before + 1).await[before], end(9_000, Some(9_000)), "the user's decision, after the session was idle");
}

/// A loop is a state, not a time: two loops may start and settle in the same millisecond, and a clock set back neither lets a
/// loop settle before it began nor joins a later turn to it.
#[tokio::test(start_paused = true)]
async fn equal_times_and_a_clock_set_back_leave_loops_as_they_are() {
    let (rig, directory, provenance) = rigged();
    let next = launching(&rig, &provenance);
    let handle = start_thread(&directory).await;
    at(&rig, 5_000);
    turn(&handle, "one", "op-1").await;
    shown(&handle, 1).await;
    turn(&handle, "two", "op-2").await;
    assert_eq!(shown(&handle, 2).await, [end(5_000, Some(5_000)), end(5_000, Some(5_000))], "two loops, each closed by its end");

    plan(&next, &[("a1", AGENT, false)]);
    at(&rig, 10_000);
    turn(&handle, "start an agent", "op-3").await;
    shown(&handle, 3).await;
    at(&rig, 4_000);
    reported(&directory, &provenance, &next, &handle.id, "a1", WorkState::Completed, 4_000).await;
    assert_eq!(shown(&handle, 4).await[3], end(10_000, Some(10_000)), "a loop never settles before it began");
    at(&rig, 4_500);
    turn(&handle, "after", "op-4").await;
    assert_eq!(shown(&handle, 5).await[4], end(4_500, Some(4_500)), "the session was idle: a loop of its own, at an earlier time");
}

/// A fork is a conversation of its own: no loop of its source, and none of its source's work holds a loop of its.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fork_starts_with_no_open_loop_and_no_work_of_its_source() {
    let (rig, directory, provenance) = rigged();
    let next = launching(&rig, &provenance);
    let handle = start_thread(&directory).await;
    plan(&next, &[("a1", AGENT, false)]);
    at(&rig, 1_000);
    turn(&handle, "start an agent", "op-1").await;
    shown(&handle, 1).await;
    assert!(rig.store.stored_header(&handle.id).expect("the source's header").contains_key(HEADER_KEY), "the source keeps its loop open");

    let Reply::Value(fork) = handle.request(request("thread/fork", json!({ "threadId": handle.id, "opId": "op-fork" }), "op-fork")).await.expect("fork") else {
        panic!("fork returns a value");
    };
    let heir_id = ThreadId::from(fork["thread"]["id"].as_str().expect("heir id"));
    assert!(!rig.store.stored_header(&heir_id).expect("the heir's header").contains_key(HEADER_KEY));
    let heir = directory.open_handle(&heir_id, &CallContext::internal("test")).await.expect("open heir");
    let before = rows(&heir).len();
    at(&rig, 9_000);
    turn(&heir, "in the fork", "op-2").await;
    assert_eq!(shown(&heir, before + 1).await[before], end(9_000, Some(9_000)), "the source's agent is no work of the fork's loop");
}

/// A compaction keeps the open loop: the turn of a report after it still joins the loop.
#[tokio::test(start_paused = true)]
async fn a_compaction_keeps_the_open_loop() {
    let (rig, directory, provenance) = rigged();
    let next = launching(&rig, &provenance);
    let handle = start_thread(&directory).await;
    plan(&next, &[("a1", AGENT, false)]);
    at(&rig, 1_000);
    turn(&handle, "start an agent", "op-1").await;
    shown(&handle, 1).await;
    *lock(&rig.compaction.result) = Some(json!({ "changed": true }));
    let compact = json!({ "threadId": handle.id, "opId": "k-1", "options": {} });
    let Reply::Value(compacted) = handle.request(request("thread/compact/start", compact, "k-1")).await.expect("compacted") else {
        panic!("a value");
    };
    assert_eq!(compacted, json!({ "changed": true }));
    eventually_on!(&[&handle.cell.stepped], || settled_idle(&handle).then_some(())).await;
    assert_eq!(open_loop(&handle), (Some(1_000), Some(1_000)));

    at(&rig, 5_000);
    reported(&directory, &provenance, &next, &handle.id, "a1", WorkState::Completed, 4_000).await;
    assert_eq!(shown(&handle, 2).await[1], end(1_000, Some(5_000)));
}

/// The running turn's spinner names the loop start its end will be stamped with, in the view and in the snapshot a client
/// attaching mid-turn (a reloaded window) reads: here a message queued behind a turn, which runs unasked and joins the loop.
#[tokio::test(start_paused = true)]
async fn a_running_turns_spinner_carries_its_loop_start() {
    let (rig, directory, _provenance) = rigged();
    let gate = Arc::new(Notify::new());
    let open = gate.clone();
    rig.set_script(Arc::new(move |run| {
        let open = open.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            open.notified().await;
            answer()
        })
    }));
    let handle = start_thread(&directory).await;
    at(&rig, 1_000);
    turn(&handle, "work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;
    at(&rig, 2_000);
    turn(&handle, "follow up", "op-2").await;
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.queued.load().len() == 1).then_some(())).await;

    at(&rig, 3_000);
    gate.notify_one();
    let spinner_of = || handle.cell.view.load_full().state.runtime.as_ref().and_then(|runtime| runtime.spinner.clone());
    let live = eventually_on!(&[&handle.cell.stepped], || spinner_of()
        .filter(|spinner| spinner["startedAt"] == json!(3_000) && spinner.get(LOOP_STARTED_AT).is_some()))
    .await;
    assert_eq!(live[LOOP_STARTED_AT], json!(1_000), "the queued message's turn is of the first turn's loop");
    assert_eq!(super::tests::attached_spinner(&handle, 7).await[LOOP_STARTED_AT], json!(1_000), "a client attaching mid-turn reads it too");

    gate.notify_one();
    assert_eq!(shown(&handle, 2).await, [end(1_000, None), end(1_000, Some(3_000))], "the queued message held the loop open");
}

/// A turn's wait on the person stops its clock: 10 s of work, a minute's approval, 5 s more read 15 s on its end, and the spinner
/// names the open wait's start while it lasts, so a band mounted mid-wait reads the paused figure.
#[tokio::test(start_paused = true)]
async fn a_wait_on_the_person_is_left_out_of_the_turns_time() {
    use mixdog_core_api::RunControl;
    use mixdog_core_api::domain::approval::ApprovalAsk;
    use mixdog_core_api::domain::approval::ApprovalGate;
    use mixdog_core_api::domain::approval::ApprovalKind;
    use mixdog_core_api::ids::ConnectionId;
    use mixdog_core_api::mock::ServerRequestEvent;
    use mixdog_core_api::thread::Decision;
    use mixdog_protocol::ConnectionKind;

    use super::spinner::PAUSED_MS;
    use super::spinner::PAUSED_SINCE;

    let (rig, directory, _provenance) = rigged();
    let clock = rig.clock.clone();
    rig.set_script(Arc::new(move |run| {
        let clock = clock.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            clock.0.store(11_000, SeqCst);
            let ask = ApprovalAsk {
                kind: ApprovalKind::Tool,
                call_id: None,
                tool: Some("shell".into()),
                action_kind: None,
                reason: None,
                payload: json!({ "kind": "shell", "tool": "shell", "request": { "target": "make" } }),
                remember: Vec::new(),
                expires_after: None,
            };
            run.port.request(ask).await;
            clock.0.store(76_000, SeqCst);
            answer()
        })
    }));
    let handle = start_thread(&directory).await;
    at(&rig, 1_000);
    turn(&handle, "build it", "op-1").await;
    let published = eventually_on!(&[&handle.cell.stepped], || {
        rig.sink.events().into_iter().find_map(|event| match event {
            ServerRequestEvent::Published(request) => Some(request),
            _ => None,
        })
    })
    .await;
    let spinner_of = || handle.cell.view.load_full().state.runtime.as_ref().and_then(|runtime| runtime.spinner.clone());
    let waiting = eventually_on!(&[&handle.cell.stepped], || spinner_of().filter(|spinner| spinner.get(PAUSED_SINCE).is_some())).await;
    assert_eq!((waiting[PAUSED_SINCE].clone(), waiting[PAUSED_MS].clone()), (json!(11_000), json!(0)), "the open wait's start");
    assert_eq!(super::tests::attached_spinner(&handle, 7).await[PAUSED_SINCE], json!(11_000), "a client attaching mid-wait reads it too");

    at(&rig, 71_000);
    let decision = Decision {
        request: published.id.clone(),
        connection: ConnectionId(7),
        device: "desktop-7".into(),
        connection_kind: ConnectionKind::Desktop,
        origin: mixdog_protocol::Origin::Local,
        result: json!({ "approved": true }),
    };
    handle.decide(decision).expect("routed");
    assert_eq!(shown(&handle, 1).await, [end(1_000, Some(76_000))]);
    let elapsed = handle.cell.view.load_full().items.iter().find_map(|item| match item.as_ref() {
        ThreadItem::TurnEnd { elapsed_ms, .. } => Some(*elapsed_ms),
        _ => None,
    });
    assert_eq!(elapsed, Some(15_000), "the turn's time leaves the minute's wait out");
}

/// A request of a call an earlier run let go of, still open past that run, blocks no later run: the next turn's 25 s read 25 s.
#[tokio::test(start_paused = true)]
async fn a_request_left_open_by_an_earlier_runs_call_pauses_no_later_turn() {
    use mixdog_core_api::domain::approval::ApprovalAsk;
    use mixdog_core_api::domain::approval::ApprovalKind;
    use mixdog_core_api::mock::ServerRequestEvent;
    use mixdog_protocol::ApprovalResolution;

    use crate::session::control::Ctl;

    let (rig, directory, _provenance) = rigged();
    let (clock, runs) = (rig.clock.clone(), Arc::new(std::sync::atomic::AtomicUsize::new(0)));
    let waiters: Arc<Mutex<Vec<tokio::sync::oneshot::Receiver<ApprovalResolution>>>> = Arc::default();
    let kept = waiters.clone();
    rig.set_script(Arc::new(move |run| {
        let (clock, runs, kept) = (clock.clone(), runs.clone(), kept.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            if runs.fetch_add(1, SeqCst) == 0 {
                run.port.ctl.send(Ctl::Detach { call_id: "bg-1".into() }).await.expect("detached");
                let ask = ApprovalAsk {
                    kind: ApprovalKind::Tool,
                    call_id: Some("bg-1".into()),
                    tool: Some("shell".into()),
                    action_kind: None,
                    reason: None,
                    payload: json!({ "kind": "shell", "tool": "shell", "request": { "target": "make" } }),
                    remember: Vec::new(),
                    expires_after: None,
                };
                let (reply, waiter) = tokio::sync::oneshot::channel();
                lock(&kept).push(waiter);
                run.port.ctl.send(Ctl::Approval { turn: run.turn.clone(), ask, reply }).await.expect("asked");
            } else {
                clock.0.store(125_000, SeqCst);
            }
            answer()
        })
    }));
    let handle = start_thread(&directory).await;
    let ends = || -> Vec<u64> {
        handle
            .cell
            .view
            .load_full()
            .items
            .iter()
            .filter_map(|item| match item.as_ref() {
                ThreadItem::TurnEnd { elapsed_ms, .. } => Some(*elapsed_ms),
                _ => None,
            })
            .collect()
    };
    at(&rig, 1_000);
    turn(&handle, "start it in the background", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || { rig.sink.events().iter().any(|event| matches!(event, ServerRequestEvent::Published(_))).then_some(()) }).await;
    eventually_on!(&[&handle.cell.stepped], || (ends().len() == 1).then_some(())).await;

    at(&rig, 100_000);
    turn(&handle, "go on", "op-2").await;
    let ends = eventually_on!(&[&handle.cell.stepped], || (ends().len() == 2).then(|| ends())).await;
    assert_eq!(ends[1], 25_000, "the earlier call's open request paused nothing");
    assert_eq!(lock(&waiters).len(), 1, "the request stays open past its run");
}

/// Durable provenance at a path, and the sessions of a process over it.
async fn process(rig: &Rig, path: &std::path::Path) -> (SessionDirectory, Arc<WorkProvenanceStore>, Plan) {
    let provenance = WorkProvenanceStore::open(path.to_owned(), mixdog_rt::testing::tokens().durability_io).await.expect("provenance");
    let directory = SessionDirectory::new(rig.deps());
    directory.set_provenance(provenance.clone());
    let next = launching(rig, &provenance);
    (directory, provenance, next)
}

/// A shell job outlives the process, and so does a report its owner took in before the process stopped: after the restart the
/// loop goes on, and the turn of each report joins it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shell_job_and_a_taken_report_carry_their_loops_across_a_restart() {
    let rig = Rig::new();
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("work-provenance.json");
    let (first, _provenance, next) = process(&rig, &path).await;
    let shell = start_thread(&first).await;
    plan(&next, &[("s1", SHELL, false)]);
    at(&rig, 1_000);
    turn(&shell, "start a shell job", "op-1").await;
    shown(&shell, 1).await;
    let quiet = start_thread(&first).await;
    plan(&next, &[("a2", AGENT, true)]);
    at(&rig, 2_000);
    turn(&quiet, "start a fast agent", "op-1").await;
    shown(&quiet, 1).await;
    // Taken in by a thread opened for it, which it never wakes.
    quiet
        .inbox
        .send(super::actor::Inbox::TaskNotification {
            surface: "agent".into(),
            task_id: "a2".into(),
            status: "completed".into(),
            text: "a2 finished.".into(),
            card: None,
            origin: None,
            hop: 0,
            live: false,
            durable: None,
            hold: lock(&next).reports.remove("a2"),
        })
        .await
        .expect("the actor runs");
    eventually_on!(&[&quiet.cell.stepped], || (quiet.cell.queue.load().len() == 1 && settled_idle(&quiet)).then_some(())).await;
    let (shell_id, quiet_id) = (shell.id.clone(), quiet.id.clone());
    drop((shell, quiet));
    first.shutdown().await;

    let (second, provenance, next) = process(&rig, &path).await;
    let shell = second.open_handle(&shell_id, &CallContext::internal("test")).await.expect("open");
    // The restart's reconcile of the shell jobs adopts it.
    for lease in provenance.adopt(&|record| record.kind == SHELL) {
        lock(&next).runs.insert(lease.task_id().to_owned(), lease);
    }
    at(&rig, 5_000);
    reported(&second, &provenance, &next, &shell_id, "s1", WorkState::Completed, 4_000).await;
    assert_eq!(shown(&shell, 2).await, [end(1_000, None), end(1_000, Some(5_000))]);

    let quiet = second.open_handle(&quiet_id, &CallContext::internal("test")).await.expect("open");
    at(&rig, 6_000);
    attached_runtime(&quiet, 7).await;
    assert_eq!(shown(&quiet, 2).await, [end(2_000, None), end(2_000, Some(6_000))], "the first resume drains the report it took in");
}

/// What died with the process holds no loop after the restart: an agent at work, and a report on its way that its owner never
/// took in. Each loop closes with the row that says so once its session opens.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn work_and_reports_that_died_with_the_process_hold_no_loop() {
    let rig = Rig::new();
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("work-provenance.json");
    let (first, _provenance, next) = process(&rig, &path).await;
    let running = start_thread(&first).await;
    plan(&next, &[("a1", AGENT, false)]);
    at(&rig, 1_000);
    turn(&running, "start an agent", "op-1").await;
    shown(&running, 1).await;
    let reporting = start_thread(&first).await;
    plan(&next, &[("a2", AGENT, true)]);
    at(&rig, 2_000);
    turn(&reporting, "start a fast agent", "op-1").await;
    shown(&reporting, 1).await;
    let (running_id, reporting_id) = (running.id.clone(), reporting.id.clone());
    drop((running, reporting));
    first.shutdown().await;

    let (second, _provenance, _next) = process(&rig, &path).await;
    at(&rig, 3_000);
    let running = second.open_handle(&running_id, &CallContext::internal("test")).await.expect("open");
    let closed = shown(&running, 2).await;
    assert!(matches!(closed[1], Row::Done(Some(1_000), Some(_))), "the agent died: {closed:?}");
    assert!(!running.cell.header.load().contains_key(HEADER_KEY));
    let reporting = second.open_handle(&reporting_id, &CallContext::internal("test")).await.expect("open");
    assert_eq!(shown(&reporting, 2).await, [end(2_000, None), done(2_000, 2_000)], "the report on its way died too, as of its settlement");
}

/// A turn the process died in, its reply begun, is closed by recovery with the loop its draft named; the agent its loop waited
/// on died too, so that end closes it. (A turn cut before its reply began keeps only its prompt and has no end.)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_recovered_end_keeps_the_loop_of_the_turn_it_closes() {
    let rig = Rig::new();
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("work-provenance.json");
    let (first, _provenance, next) = process(&rig, &path).await;
    let handle = start_thread(&first).await;
    let id = handle.id.clone();
    plan(&next, &[("a1", AGENT, false)]);
    at(&rig, 1_000);
    turn(&handle, "start an agent", "op-1").await;
    shown(&handle, 1).await;
    // The process dies in the next turn once its reply began: its run never ends.
    let replied = Arc::new(Notify::new());
    let told = replied.clone();
    rig.set_script(Arc::new(move |run| {
        let told = told.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let body = json!({ "role": "assistant", "content": "Looking." });
            let reply = ItemCommit { iid: ItemId::from("itm_reply"), role: Some("assistant".into()), model: true, visible: true, body, prompt: None };
            run.port.commit_item(reply).await.expect("the reply begun is stored");
            told.notify_one();
            std::future::pending::<RunOutcome>().await
        })
    }));
    at(&rig, 3_000);
    turn(&handle, "meanwhile", "op-2").await;
    replied.notified().await;
    let drafted = || {
        let rid = rig.store.records(&id).into_iter().rev().find_map(|(_, record)| match record {
            Record::Run(run) if run.phase == RunPhase::Started => Some(run.rid.as_str().to_owned()),
            _ => None,
        })?;
        (rig.store.records(&id).iter().filter(|(_, record)| matches!(record, Record::Run(run) if run.phase == RunPhase::Started)).count() == 2
            && rig.store.draft_files(&id).iter().any(|(file, _)| *file == rid))
        .then_some(())
    };
    eventually_on!(&[&handle.cell.stepped], drafted).await;

    at(&rig, 6_000);
    let (second, _provenance, _next) = process(&rig, &path).await;
    let reopened = second.open_handle(&id, &CallContext::internal("test")).await.expect("open");
    let shown = eventually_on!(&[&reopened.cell.stepped], || (reopened.recovered() && rows(&reopened).len() == 2).then(|| rows(&reopened))).await;
    assert!(matches!(shown[1], Row::End(Some(1_000), Some(_))), "the crashed turn was of the first turn's loop, and closed it: {shown:?}");
}

/// A worker's call on the session's assignment reports to the worker: its report holds the session's loop while it waits in
/// the worker's queue and through the worker's turn that takes it, and the job that wakes the worker for it is the session's
/// work before that, so the session's loop never closes in between.
#[tokio::test(start_paused = true)]
async fn a_descendants_report_holds_the_loop_until_the_work_that_takes_it_holds_it() {
    let (rig, directory, provenance) = rigged();
    let next = launching(&rig, &provenance);
    let handle = start_thread(&directory).await;
    let worker = start_thread(&directory).await;
    plan(&next, &[("a1", AGENT, false)]);
    at(&rig, 1_000);
    turn(&handle, "start an agent", "op-1").await;
    shown(&handle, 1).await;
    let call = provenance.admit(record("c1", AGENT, worker.id.as_str(), Some("turn_w"), Some("a1"))).await.expect("admitted");
    at(&rig, 2_000);
    reported(&directory, &provenance, &next, &handle.id, "a1", WorkState::Completed, 2_000).await;
    assert_eq!(shown(&handle, 2).await[1], end(1_000, None), "the worker's call on the assignment still runs");

    // The worker is at work when its call's report reaches it: the report waits in its queue.
    let gate = Arc::new(Notify::new());
    lock(&next).gate = Some(gate.clone());
    turn(&worker, "keep at work", "op-w1").await;
    eventually_on!(&[&worker.cell.stepped], || (!idle(&worker)).then_some(())).await;
    at(&rig, 4_000);
    let report = provenance.hold("c1").expect("a report's lease");
    call.end_at(4_000);
    delivered(&directory, &next, &worker.id, "c1").await;
    drop(report);
    eventually_on!(&[&worker.cell.stepped], || (worker.cell.queue.load().len() == 1).then_some(())).await;
    attached_runtime(&handle, 7).await;
    assert_eq!(open_loop(&handle), (Some(1_000), Some(1_000)), "the report in the worker's queue holds the session's loop");

    // The job that wakes the worker for it is the session's, admitted before the worker takes the report.
    let wake = provenance.admit(record("a2", AGENT, handle.id.as_str(), None, None)).await.expect("admitted");
    gate.notify_one();
    eventually_on!(&[&worker.cell.stepped], || (worker.cell.queue.load().is_empty() && settled_idle(&worker)).then_some(())).await;
    attached_runtime(&handle, 7).await;
    assert_eq!(open_loop(&handle), (Some(1_000), Some(1_000)), "the wake's job holds it once the worker took the report");
    at(&rig, 7_000);
    wake.end_at(6_000);
    assert_eq!(shown(&handle, 3).await[2], done(1_000, 6_000));
}

/// A cancel's report can reach the session before the agent's run has exited: the report's turn joins the loop, and the run
/// still holds the loop until it exits.
#[tokio::test(start_paused = true)]
async fn a_cancel_reported_before_its_run_exits_leaves_the_run_holding_the_loop() {
    let (rig, directory, provenance) = rigged();
    let next = launching(&rig, &provenance);
    let handle = start_thread(&directory).await;
    plan(&next, &[("a1", AGENT, false)]);
    at(&rig, 1_000);
    turn(&handle, "start an agent", "op-1").await;
    shown(&handle, 1).await;

    at(&rig, 3_000);
    provenance.mark_settled("a1", WorkState::Cancelled, 2_000).await;
    let notice = provenance.hold("a1").expect("the notice's lease");
    directory.finished(&handle.id, "agent", "a1", "cancelled", "a1 cancelled.".into()).await;
    drop(notice);
    assert_eq!(shown(&handle, 2).await[1], end(1_000, None), "the notice's turn joins; the run has not exited");
    at(&rig, 6_000);
    let run = lock(&next).runs.remove("a1").expect("its run's lease");
    run.end_at(5_000);
    assert_eq!(shown(&handle, 3).await[2], done(1_000, 5_000));
}

/// The row that closes a loop between turns and the header's letting go of it are one write: while that write is held, the
/// stored header still keeps the loop, so a crash before it lands leaves the loop for the next start to close.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_row_that_closes_a_loop_lands_with_the_headers_letting_go_of_it() {
    use mixdog_store::schema::blob::Slot;

    let (rig, directory, provenance) = rigged();
    let next = launching(&rig, &provenance);
    let handle = start_thread(&directory).await;
    plan(&next, &[("a1", AGENT, false)]);
    at(&rig, 1_000);
    turn(&handle, "start an agent", "op-1").await;
    shown(&handle, 1).await;
    let (arrived, go) =
        rig.store.hold_record(|record| matches!(record, Record::Item(item) if matches!(&item.body, Slot::Inline(body) if body["kind"] == LOOP_DONE)));
    at(&rig, 5_000);
    ended(&next, &provenance, "a1", WorkState::Completed, 4_000).await;
    arrived.notified().await;
    assert!(
        rig.store.stored_header(&handle.id).expect("the header").contains_key(HEADER_KEY),
        "the header keeps the loop until the row that closes it is stored"
    );
    go.send(()).expect("released");
    assert_eq!(shown(&handle, 2).await[1], done(1_000, 4_000));
    eventually_on!(&[&*rig.store.committed], || (!rig.store.stored_header(&handle.id)?.contains_key(HEADER_KEY)).then_some(())).await;
}

/// The rows that say a loop settled: an end that closed its loop, or the row that closed it between turns.
fn settlements(handle: &SessionHandle) -> Vec<Row> {
    rows(handle).into_iter().filter(|row| matches!(row, Row::End(_, Some(_)) | Row::Done(..))).collect()
}

/// The process is killed at any write of the normal close of a loop's last turn (a report's turn, not the loop's opener): the
/// store keeps any prefix of the records written, a batch a kill cut included, the end that settles the loop stored ahead of the
/// header's letting go of it. The next open of each such log shows the loop settled once and keeps no loop open; once that end
/// is stored, its settlement is the one shown, not one as of the reopen.
#[tokio::test(start_paused = true)]
async fn a_kill_at_any_write_of_a_loops_last_turn_close_leaves_it_settled_once() {
    use mixdog_store::schema::blob::Slot;

    let (rig, directory, provenance) = rigged();
    let next = launching(&rig, &provenance);
    let handle = start_thread(&directory).await;
    let id = handle.id.clone();
    plan(&next, &[("a1", AGENT, false)]);
    at(&rig, 1_000);
    turn(&handle, "start an agent", "op-1").await;
    shown(&handle, 1).await;
    // The report's turn runs, its draft written, when the process may die.
    let (launched, gate) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    {
        let mut next = lock(&next);
        (next.launched, next.gate) = (Some(launched.clone()), Some(gate.clone()));
    }
    at(&rig, 5_000);
    reported(&directory, &provenance, &next, &id, "a1", WorkState::Completed, 4_000).await;
    launched.notified().await;
    let started = || rig.store.records(&id).iter().filter(|(_, record)| matches!(record, Record::Run(run) if run.phase == RunPhase::Started)).count();
    eventually_on!(&[&handle.cell.stepped], || (started() == 2 && rig.store.draft_files(&id).len() == 1).then_some(())).await;
    let running: Vec<Record> = rig.store.records(&id).into_iter().map(|(_, record)| record).collect();
    let drafts = lock(&rig.store.drafts).clone();
    gate.notify_one();
    assert_eq!(shown(&handle, 2).await[1], end(1_000, Some(5_000)), "the report's turn closes the loop");
    let keeps_loop = |rig: &Rig| rig.store.stored_header(&id).is_some_and(|header| header.contains_key(HEADER_KEY));
    eventually_on!(&[&*rig.store.committed], || (!keeps_loop(&rig)).then_some(())).await;

    let written: Vec<Record> = rig.store.records(&id).into_iter().skip(running.len()).map(|(_, record)| record).collect();
    let settled = written
        .iter()
        .position(|record| matches!(record, Record::Item(item) if matches!(&item.body, Slot::Inline(body) if body.get(LOOP_SETTLED_AT).is_some())))
        .expect("the end that settles the loop");
    let let_go = written
        .iter()
        .position(
            |record| matches!(record, Record::Meta(meta) if matches!(&meta.change, Slot::Inline(change) if change.unset.iter().any(|key| key == HEADER_KEY))),
        )
        .expect("the header lets go of the loop");
    assert!(settled < let_go, "the end is stored ahead of the header's letting go of the loop: {written:?}");

    for cut in 0..=written.len() {
        let killed = Rig::new();
        killed.store.seed(&id, running.iter().chain(&written[..cut]).cloned().collect());
        *lock(&killed.store.drafts) = drafts.clone();
        at(&killed, 60_000);
        let reopened = SessionDirectory::new(killed.deps());
        let opened = reopened.open_handle(&id, &CallContext::internal("test")).await.expect("open");
        eventually_on!(&[&opened.cell.stepped, &killed.store.committed], || {
            (opened.recovered() && settled_idle(&opened) && opened.cell.handed.load(SeqCst) == 0 && !keeps_loop(&killed)).then_some(())
        })
        .await;
        let shown = settlements(&opened);
        assert_eq!(shown.len(), 1, "killed after {cut} of {} records: the loop settles once: {shown:?}", written.len());
        if cut > settled {
            assert_eq!(shown, [end(1_000, Some(5_000))], "killed after {cut} of {} records: the stored settlement stands", written.len());
        }
        reopened.shutdown().await;
        let again = SessionDirectory::new(killed.deps());
        let stored = again.open_handle(&id, &CallContext::internal("test")).await.expect("open");
        assert_eq!(settlements(&stored), shown, "killed after {cut} of {} records: the settlement shown is the one stored", written.len());
        again.shutdown().await;
    }
}

/// Work that let go of a session's loop while the session was not loaded (here the restart's reconcile let a shell job go
/// before anything opened the session) is seen once the session opens: its loop closes as of that work's end.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn work_let_go_of_while_the_session_was_not_loaded_closes_its_loop_when_it_opens() {
    let rig = Rig::new();
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("work-provenance.json");
    let (first, _provenance, next) = process(&rig, &path).await;
    let handle = start_thread(&first).await;
    plan(&next, &[("s1", SHELL, false)]);
    at(&rig, 1_000);
    turn(&handle, "start a shell job", "op-1").await;
    shown(&handle, 1).await;
    let id = handle.id.clone();
    drop(handle);
    first.shutdown().await;

    let (second, provenance, _next) = process(&rig, &path).await;
    for lease in provenance.adopt(&|record| record.kind == SHELL) {
        lease.end_at(4_000);
    }
    at(&rig, 6_000);
    let handle = second.open_handle(&id, &CallContext::internal("test")).await.expect("open");
    assert_eq!(shown(&handle, 2).await, [end(1_000, None), done(1_000, 4_000)]);
    assert!(!handle.cell.header.load().contains_key(HEADER_KEY));
}

/// A Lead's follow-up waits in a running worker's queue, the Lead's loop waiting for it, when the process dies. After the restart a
/// header write opens the worker cold and lets go of it: it unloads, its queue still owing the follow-up. The follow-up holds the
/// Lead's loop through that unload and the worker's next load, runs once, and the loop closes after it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_follow_up_queued_on_a_worker_holds_its_loop_across_a_restart_and_the_workers_unload() {
    use mixdog_core_ports::ports::threads::ThreadState;
    use mixdog_store::schema::blob::Slot;

    let rig = Rig::new();
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("work-provenance.json");
    let (first, provenance, next) = process(&rig, &path).await;
    let lead = start_thread(&first).await;
    let worker = start_thread(&first).await;
    // The worker is at work when the follow-up reaches it, and still is when the process dies.
    let (working, gate) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    {
        let mut next = lock(&next);
        (next.launched, next.gate) = (Some(working.clone()), Some(gate.clone()));
    }
    at(&rig, 500);
    turn(&worker, "keep at work", "op-w1").await;
    working.notified().await;
    let follow_up = request("turn/start", json!({ "threadId": worker.id, "opId": "op-w2", "input": { "prompt": "follow up" } }), "op-w2");
    let Reply::Value(queued) = worker.request(follow_up).await.expect("queued") else { panic!("a value") };
    let qid = queued["queuedId"].as_str().expect("queued on the busy worker").to_owned();
    let mut send = record("queued-send-1", AGENT, lead.id.as_str(), None, None);
    (send.operation, send.worker_session_id, send.queued_id) = (Some("queued-send".into()), Some(worker.id.as_str().to_owned()), Some(qid));
    let _sent = provenance.admit(send).await.expect("admitted");
    at(&rig, 1_000);
    turn(&lead, "send a follow-up", "op-1").await;
    assert_eq!(shown(&lead, 1).await, [end(1_000, None)], "the follow-up holds the Lead's loop");
    let waits = |rig: &Rig| rig.store.stored_header(&lead.id)?.get(HEADER_KEY)?["work"].as_array()?.iter().any(|work| work == "queued-send-1").then_some(());
    eventually_on!(&[&*rig.store.committed], || waits(&rig)).await;
    eventually_on!(&[&worker.cell.stepped], || (worker.cell.queue.load().len() == 1 && rig.store.draft_files(&worker.id).len() == 1).then_some(())).await;

    // The process dies here: its logs, its drafts and its provenance as they stand.
    let (lead_id, worker_id) = (lead.id.clone(), worker.id.clone());
    let killed = Rig::new();
    for id in [&lead_id, &worker_id] {
        killed.store.seed(id, rig.store.records(id).into_iter().map(|(_, record)| record).collect());
    }
    *lock(&killed.store.drafts) = lock(&rig.store.drafts).clone();
    let restarted = dir.path().join("restarted.json");
    std::fs::copy(&path, &restarted).expect("the provenance on disk");
    at(&killed, 60_000);
    let provenance = WorkProvenanceStore::open(restarted, mixdog_rt::testing::tokens().durability_io).await.expect("provenance");
    let second = Arc::new(SessionDirectory::new(killed.deps()));
    second.set_provenance(provenance.clone());
    launching(&killed, &provenance);
    let lead = second.open_handle(&lead_id, &CallContext::internal("test")).await.expect("open");

    // A write to the stale worker's header opens it cold and lets go of it: it unloads, the follow-up still queued.
    let threads = super::thread_state::SessionThreads::new(second.clone());
    threads.patch_header(&worker_id, serde_json::Map::from_iter([("title".to_owned(), json!("worker"))]), Vec::new()).await.expect("patched");
    eventually_on!(&[second.left()], || second.handle(&worker_id).is_none().then_some(())).await;
    // Its next load waits for the unloaded actor to be gone.
    let worker = second.open_handle(&worker_id, &CallContext::internal("test")).await.expect("open");
    let holds = |thread: &ThreadId| provenance.holding(thread.as_str()).into_iter().map(|held| held.work.task_id).collect::<Vec<_>>();
    assert_eq!(holds(&lead_id), ["queued-send-1"], "the follow-up holds the Lead's loop through the worker's unload and its next load");
    assert!(lead.cell.header.load().contains_key(HEADER_KEY), "the Lead's loop is open");

    attached_runtime(&worker, 7).await;
    eventually_on!(&[&worker.cell.stepped], || (worker.cell.queue.load().is_empty() && settled_idle(&worker)).then_some(())).await;
    let ran = |record: &Record| matches!(record, Record::Item(item) if matches!(&item.body, Slot::Inline(body) if body["role"] == "user" && body.to_string().contains("follow up")));
    assert_eq!(killed.store.records(&worker_id).iter().filter(|(_, record)| ran(record)).count(), 1, "the follow-up runs once");
    let closed = shown(&lead, 2).await;
    assert!(matches!(closed[1], Row::Done(Some(1_000), Some(_))), "the Lead's loop closes once its follow-up ran: {closed:?}");
    assert!(holds(&lead_id).is_empty());
}

/// The launch record of a send `lead` queued on `worker` as the entry `qid`.
fn sent(task: &str, lead: &ThreadId, worker: &str, qid: Option<&str>) -> LaunchProvenance {
    let mut send = record(task, AGENT, lead.as_str(), None, None);
    (send.operation, send.worker_session_id, send.queued_id) = (Some("queued-send".into()), Some(worker.to_owned()), qid.map(str::to_owned));
    send
}

/// The work that holds `lead`'s loop, and whether it runs.
fn held(provenance: &WorkProvenanceStore, lead: &ThreadId) -> Vec<(String, bool)> {
    provenance.holding(lead.as_str()).into_iter().map(|held| (held.work.task_id, held.running)).collect()
}

/// A process ended while its Lead's loop waited for three sends, of which only `waits` was still in its worker's queue: the process
/// after it, its provenance, the Lead it opened, and that worker.
async fn restarted(rig: &Rig, path: &std::path::Path) -> (Arc<SessionDirectory>, Arc<WorkProvenanceStore>, Arc<SessionHandle>, ThreadId) {
    use mixdog_store::schema::blob::Slot;
    use mixdog_store::schema::bounded::Text;
    use mixdog_store::schema::record::QueueAction;
    use mixdog_store::schema::record::QueueRecord;

    let (first, provenance, _next) = process(rig, path).await;
    let [lead, waiting, finished] = [start_thread(&first).await, start_thread(&first).await, start_thread(&first).await];
    let mut leases = Vec::new();
    for send in [
        sent("waits", &lead.id, waiting.id.as_str(), Some("q1")),
        sent("left-the-queue", &lead.id, finished.id.as_str(), Some("q2")),
        sent("worker-gone", &lead.id, "sess_gone", Some("q3")),
    ] {
        leases.push(provenance.admit(send).await.expect("admitted"));
    }
    at(rig, 1_000);
    turn(&lead, "send follow-ups", "op-1").await;
    assert_eq!(shown(&lead, 1).await, [end(1_000, None)]);
    let (lead, waiting) = (lead.id.clone(), waiting.id.clone());
    first.shutdown().await;
    let entry = json!({ "message": "follow up", "options": {}, "enqueuedAt": 1, "priority": "next" });
    rig.store.append_record(
        &waiting,
        Record::Queue(QueueRecord {
            qid: Text::try_from("q1").expect("an id"),
            action: QueueAction::Enqueue,
            reason: None,
            op: None,
            entry: Some(Slot::Inline(entry)),
        }),
    );

    let (second, provenance, _next) = process(rig, path).await;
    let lead = second.open_handle(&lead, &CallContext::internal("test")).await.expect("open");
    (Arc::new(second), provenance, lead, waiting)
}

/// After a restart the Lead's loop waits only for the send its worker's stored queue still holds, with no worker loaded to tell; every
/// send's record stays as it was.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn after_a_restart_a_loop_waits_only_for_the_sends_still_queued() {
    let rig = Rig::new();
    let dir = tempfile::tempdir().expect("temp dir");
    let (directory, provenance, lead, _waiting) = restarted(&rig, &dir.path().join("work-provenance.json")).await;
    eventually_on!(&[&lead.cell.stepped], || (held(&provenance, &lead.id) == [("waits".to_owned(), true)]).then_some(())).await;
    assert!(lead.cell.header.load().contains_key(HEADER_KEY), "the loop goes on");
    for task in ["waits", "left-the-queue", "worker-gone"] {
        assert_eq!(provenance.get(task).map(|send| (send.state, send.settled_at_ms)), Some((WorkState::Admitted, None)), "{task}");
    }
    assert_eq!(directory.loaded_ids(), [lead.id.clone()]);
}

/// The close of a worker that is not loaded lets go of the send that waits in its stored queue: the Lead's loop closes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_a_worker_that_is_not_loaded_lets_go_of_the_send_in_its_stored_queue() {
    let rig = Rig::new();
    let dir = tempfile::tempdir().expect("temp dir");
    let (directory, provenance, lead, waiting) = restarted(&rig, &dir.path().join("work-provenance.json")).await;
    let providers = Arc::new(mixdog_ai::registry::providers::ProviderRegistry::new(Arc::new(super::testing::NoProviders)));
    let read_state = Arc::new(mixdog_tools::fs::ReadState::new(None));
    let close = super::close::SessionClose::new(directory, providers, Arc::new(super::testing::NoShells), read_state);
    assert!(close.detach(waiting.as_str(), "no live session clients", false).await);
    let closed = shown(&lead, 2).await;
    assert!(matches!(closed[1], Row::Done(Some(1_000), Some(_))), "{closed:?}");
    assert!(held(&provenance, &lead.id).is_empty());
}

/// The next turn waits at the gate, and tells once it runs.
fn gated(next: &Plan) -> (Arc<Notify>, Arc<Notify>) {
    let (running, gate) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let mut next = lock(next);
    (next.launched, next.gate) = (Some(running.clone()), Some(gate.clone()));
    (running, gate)
}

/// The entry the busy `worker` queues `input` as.
async fn queued(worker: &SessionHandle, input: Value, op: &str) -> String {
    let send = request("turn/start", json!({ "threadId": worker.id, "opId": op, "input": input }), op);
    let Reply::Value(queued) = worker.request(send).await.expect("queued") else { panic!("a value") };
    queued["queuedId"].as_str().expect("queued on the busy worker").to_owned()
}

/// A follow-up taken back out of a busy worker's queue lets go of the Lead's loop at once, before its record names its entry.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_follow_up_taken_back_out_of_the_queue_lets_go_at_once() {
    use mixdog_agent::agent_tool::board::JobBoard;
    use mixdog_agent::agent_tool::board::JobMeta;
    use mixdog_agent::agent_tool::board::JobOwner;
    use mixdog_agent::agent_tool::flow::seams::RowUpdate;
    use mixdog_agent::agent_tool::flow::seams::SessionNames;
    use mixdog_agent::agent_tool::flow::seams::WorkerRows;
    use mixdog_agent::agent_tool::flow::worker_turns::QueuedFollowup;
    use mixdog_agent::agent_tool::flow::worker_turns::WorkerTurns;

    struct Quiet;
    impl WorkerRows for Quiet {
        fn upsert(&self, _: &str, _: Option<&str>, _: RowUpdate) {}
    }
    impl SessionNames for Quiet {
        fn tag_for_session(&self, _: &str) -> Option<String> {
            None
        }
        fn agent(&self, _: &str) -> Option<String> {
            None
        }
    }
    impl mixdog_agent::env::Clock for Quiet {
        fn now_ms(&self) -> i64 {
            1
        }
    }

    let (rig, directory, provenance) = rigged();
    let next = launching(&rig, &provenance);
    let directory = Arc::new(directory);
    let [lead, worker] = [start_thread(&directory).await, start_thread(&directory).await];
    let (working, _gate) = gated(&next);
    turn(&worker, "keep at work", "op-w1").await;
    working.notified().await;
    let turns = WorkerTurns::new(directory, Arc::new(Quiet), Arc::new(Quiet), Arc::new(Quiet), Arc::new(|| {}));
    let lease = provenance.admit(sent("taken-back", &lead.id, worker.id.as_str(), None)).await.expect("admitted");
    let follow_up = QueuedFollowup {
        board: JobBoard::new(Arc::new(Quiet), None, None),
        owner: JobOwner::default(),
        hop: 0,
        meta: JobMeta::default(),
        identity: serde_json::Map::new(),
        canonical: true,
        agent: String::new(),
        queued_task_id: Some("taken-back".into()),
        lease: Some(Arc::new(lease)),
        submission: Some("sub-1".into()),
    };
    let watch = turns.watch_queued(worker.id.as_str(), follow_up);
    let qid = queued(&worker, json!({ "prompt": "follow up", "options": { "clientSubmissionId": "sub-1" } }), "op-w2").await;
    watch.commit();
    assert_eq!(held(&provenance, &lead.id), [("taken-back".to_owned(), true)]);
    let back = json!({ "threadId": worker.id, "opId": "op-w3", "queuedId": qid, "restore": false });
    worker.request(request("thread/queue/delete", back, "op-w3")).await.expect("taken back");
    eventually_on!(&[&worker.cell.stepped], || held(&provenance, &lead.id).is_empty().then_some(())).await;
}

/// A follow-up that had let go of the Lead's loop, as one held for a decision does, holds it again while a later turn runs it, and
/// lets go as that turn ends; its record stays as it was.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_held_follow_up_holds_its_loop_again_while_a_turn_runs_it() {
    let (rig, directory, provenance) = rigged();
    let next = launching(&rig, &provenance);
    let [lead, worker] = [start_thread(&directory).await, start_thread(&directory).await];
    let (working, gate) = gated(&next);
    turn(&worker, "keep at work", "op-w1").await;
    working.notified().await;
    let qid = queued(&worker, json!({ "prompt": "follow up" }), "op-w2").await;
    drop(provenance.admit(sent("held", &lead.id, worker.id.as_str(), Some(&qid))).await.expect("admitted"));
    assert!(held(&provenance, &lead.id).is_empty());

    let (running, done) = gated(&next);
    gate.notify_one();
    running.notified().await;
    assert_eq!(held(&provenance, &lead.id), [("held".to_owned(), true)]);
    done.notify_one();
    eventually_on!(&[&worker.cell.stepped], || held(&provenance, &lead.id).is_empty().then_some(())).await;
    assert_eq!(provenance.get("held").map(|send| (send.state, send.settled_at_ms)), Some((WorkState::Admitted, None)));
}

/// What a history change takes from the conversation.
#[derive(Clone, Copy)]
enum Removal {
    Clear,
    Rewind,
}

/// The request that removes the first turn in view (with a clear, every turn), as a person's.
fn removal_request(handle: &SessionHandle, removal: Removal) -> CoreRequest {
    match removal {
        Removal::Clear => request("thread/clear", json!({ "threadId": handle.id, "opId": "op-r" }), "op-r"),
        Removal::Rewind => {
            let first = handle.view_items()[0].id().clone();
            request("thread/rewind", json!({ "threadId": handle.id, "opId": "op-r", "itemId": first }), "op-r")
        }
    }
}

/// The rows once a turn's end is shown and the session settled.
async fn after(handle: &SessionHandle) -> Vec<Row> {
    eventually_on!(&[&handle.cell.stepped], || (settled_idle(handle) && rows(handle).iter().any(|row| matches!(row, Row::End(..)))).then(|| rows(handle))).await
}

/// A turn starts a shell job and ends, its loop held open by the job; then the conversation loses that turn. The loop goes with it,
/// unsettled, and no later turn joins it. The job runs on: neither a clear nor a rewind stops background work, and it is still this
/// thread's work, so it holds the loop a later turn opens while it runs; its end shows no closing of the removed turn's loop.
async fn a_removed_turns_loop_goes_with_it(removal: Removal) {
    let (rig, directory, provenance) = rigged();
    let next = launching(&rig, &provenance);
    let handle = start_thread(&directory).await;
    plan(&next, &[("s1", SHELL, false)]);
    at(&rig, 1_000);
    turn(&handle, "start a shell job", "op-1").await;
    assert_eq!(shown(&handle, 1).await, [end(1_000, None)]);
    at(&rig, 2_000);
    handle.request(removal_request(&handle, removal)).await.expect("the turn is removed");
    eventually_on!(&[&handle.cell.stepped], || (rows(&handle).is_empty() && settled_idle(&handle)).then_some(())).await;
    assert_eq!(open_loop(&handle), (None, None), "neither the header nor the runtime section keeps the removed turn's loop");
    match removal {
        Removal::Clear => {
            at(&rig, 4_000);
            ended(&next, &provenance, "s1", WorkState::Completed, 3_000).await;
            at(&rig, 5_000);
            turn(&handle, "next", "op-2").await;
            assert_eq!(after(&handle).await, [end(5_000, Some(5_000))], "the job's end closed nothing; the next turn is a loop of its own");
        }
        Removal::Rewind => {
            at(&rig, 5_000);
            turn(&handle, "next", "op-2").await;
            assert_eq!(after(&handle).await, [end(5_000, None)], "a loop of its own, which the job still running holds");
            at(&rig, 8_000);
            ended(&next, &provenance, "s1", WorkState::Completed, 7_000).await;
            assert_eq!(shown(&handle, 2).await, [end(5_000, None), done(5_000, 7_000)]);
        }
    }
    assert!(!rig.store.stored_header(&handle.id).expect("the header").contains_key(HEADER_KEY));
}

#[tokio::test(start_paused = true)]
async fn a_clear_takes_the_loop_its_turns_opened() {
    a_removed_turns_loop_goes_with_it(Removal::Clear).await;
}

#[tokio::test(start_paused = true)]
async fn a_rewind_takes_the_loop_a_turn_it_removed_opened() {
    a_removed_turns_loop_goes_with_it(Removal::Rewind).await;
}

/// The turn that opened the loop is older than the rows in view (a view of two rows, three turns after it) when a rewind to its
/// prompt, named from the stored history, removes it: the loop goes with it, and the next turn opens a loop of its own, which the
/// job still running holds.
#[tokio::test(start_paused = true)]
async fn a_rewind_takes_the_loop_of_a_turn_older_than_the_rows_in_view() {
    use mixdog_store::schema::blob::Slot;

    let rig = Rig::new();
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.limits.view_items = 2;
    let directory = SessionDirectory::new(Arc::new(deps));
    let provenance = WorkProvenanceStore::in_memory();
    directory.set_provenance(provenance.clone());
    let next = launching(&rig, &provenance);
    let handle = start_thread(&directory).await;
    let id = handle.id.clone();
    let kind = |record: &Record, kind: &str| matches!(record, Record::Item(item) if matches!(&item.body, Slot::Inline(body) if body["kind"] == kind));
    let ends = || rig.store.records(&id).iter().filter(|(_, record)| kind(record, "turndone")).count();
    plan(&next, &[("s1", SHELL, false)]);
    for (n, op) in ["op-1", "op-2", "op-3", "op-4"].into_iter().enumerate() {
        at(&rig, 1_000 * (n as u64 + 1));
        turn(&handle, "work", op).await;
        eventually_on!(&[&handle.cell.stepped, &rig.store.committed], || (settled_idle(&handle) && ends() == n + 1).then_some(())).await;
    }
    let (opener, prompt) = rig
        .store
        .records(&id)
        .into_iter()
        .find_map(|(_, record)| match record {
            Record::Item(item) if matches!(&item.body, Slot::Inline(body) if body["role"] == "user") => {
                Some((item.turn.as_ref().expect("a turn's prompt").as_str().to_owned(), item.iid.as_str().to_owned()))
            }
            _ => None,
        })
        .expect("the first prompt");
    let opener_rows = rig
        .store
        .records(&id)
        .iter()
        .filter(|(_, record)| matches!(record, Record::Item(item) if item.turn.as_ref().is_some_and(|turn| turn.as_str() == opener)))
        .count();
    assert!(handle.view_items().len() <= 2 && opener_rows > 0, "the view holds two rows of the three turns after the one that opened the loop");
    assert_eq!(open_loop(&handle), (Some(1_000), Some(1_000)));

    handle.request(request("thread/rewind", json!({ "threadId": id, "opId": "op-r", "itemId": prompt }), "op-r")).await.expect("rewind");
    eventually_on!(&[&handle.cell.stepped], || (rows(&handle).is_empty() && settled_idle(&handle)).then_some(())).await;
    assert_eq!(open_loop(&handle), (None, None), "the loop goes with the turn that opened it");
    at(&rig, 9_000);
    turn(&handle, "next", "op-5").await;
    assert_eq!(after(&handle).await, [end(9_000, None)], "a loop of its own, which the job still running holds");
}

/// A clear or a rewind that removes the turn that opened the loop is not stored: its write fails and it is withdrawn, the history
/// and the header as they were. The loop goes on as the header keeps it, and the job's end closes it.
async fn a_withdrawn_removal_leaves_the_loop_as_stored(removal: Removal) {
    let (rig, directory, provenance) = rigged();
    let next = launching(&rig, &provenance);
    let handle = start_thread(&directory).await;
    plan(&next, &[("s1", SHELL, false)]);
    at(&rig, 1_000);
    turn(&handle, "start a shell job", "op-1").await;
    assert_eq!(shown(&handle, 1).await, [end(1_000, None)]);
    at(&rig, 2_000);
    *lock(&rig.store.fail_when) = Some((Box::new(|record: &Record| matches!(record, Record::Rewind(_))), false));
    assert!(handle.request(removal_request(&handle, removal)).await.is_err(), "the removal is not stored");
    assert!(lock(&rig.store.fail_when).is_none(), "its write failed");
    at(&rig, 5_000);
    ended(&next, &provenance, "s1", WorkState::Completed, 4_000).await;
    assert_eq!(shown(&handle, 2).await, [end(1_000, None), done(1_000, 4_000)], "the loop the header kept closes as its job ends");
    assert!(!handle.cell.header.load().contains_key(HEADER_KEY));
}

#[tokio::test(start_paused = true)]
async fn a_withdrawn_clear_leaves_the_loop_as_stored() {
    a_withdrawn_removal_leaves_the_loop_as_stored(Removal::Clear).await;
}

#[tokio::test(start_paused = true)]
async fn a_withdrawn_rewind_leaves_the_loop_as_stored() {
    a_withdrawn_removal_leaves_the_loop_as_stored(Removal::Rewind).await;
}

/// The removal sent and held at the store, accepted but not stored, until the sender says go; the task answers whether it was
/// stored. The clear here is a runtime's own, which keeps no copy of the conversation: the write held is the clear's.
async fn held_removal(rig: &Rig, handle: &Arc<SessionHandle>, removal: Removal) -> (tokio::task::JoinHandle<bool>, std::sync::mpsc::Sender<()>) {
    let (arrived, go) = (Arc::new(Notify::new()), std::sync::mpsc::channel());
    *lock(&rig.store.commit_gate) = Some((arrived.clone(), go.1));
    let mut req = removal_request(handle, removal);
    if matches!(removal, Removal::Clear) {
        req.ctx = CallContext::internal("test");
    }
    let removing = {
        let handle = handle.clone();
        tokio::spawn(async move { handle.request(req).await.is_ok() })
    };
    arrived.notified().await;
    (removing, go.0)
}

/// What was sent to the actor's inbox before this is taken in: a read it answers at once is answered.
async fn taken_in(handle: &SessionHandle) {
    let (tx, rx) = tokio::sync::oneshot::channel();
    handle.inbox.send(super::actor::Inbox::ForkPlan { idle: false, tx }).await.expect("the actor runs");
    let _ = rx.await;
}

fn ledger(handle: &SessionHandle) -> Vec<String> {
    lock(&handle.cell.stop_ledger).clone()
}

/// The job holding the loop of the turn a clear or a rewind removes ends while that removal's write is held; the write then fails
/// and the removal is withdrawn. The loop is as stored, and its job has ended: it closes as of that end.
async fn a_job_ended_during_a_withdrawn_removal_closes_its_loop(removal: Removal) {
    let (rig, directory, provenance) = rigged();
    let next = launching(&rig, &provenance);
    let handle = start_thread(&directory).await;
    plan(&next, &[("s1", SHELL, false)]);
    at(&rig, 1_000);
    turn(&handle, "start a shell job", "op-1").await;
    assert_eq!(shown(&handle, 1).await, [end(1_000, None)]);
    at(&rig, 2_000);
    let (removing, go) = held_removal(&rig, &handle, removal).await;
    at(&rig, 5_000);
    ended(&next, &provenance, "s1", WorkState::Completed, 4_000).await;
    taken_in(&handle).await;
    rig.store.fail_next.store(true, SeqCst);
    go.send(()).expect("released");
    assert!(!removing.await.expect("the removal ran"), "the removal is not stored");
    assert_eq!(shown(&handle, 2).await, [end(1_000, None), done(1_000, 4_000)], "the loop as stored closes as of its job's end");
    assert!(!handle.cell.header.load().contains_key(HEADER_KEY));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_job_ended_during_a_withdrawn_clear_closes_its_loop() {
    a_job_ended_during_a_withdrawn_removal_closes_its_loop(Removal::Clear).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_job_ended_during_a_withdrawn_rewind_closes_its_loop() {
    a_job_ended_during_a_withdrawn_removal_closes_its_loop(Removal::Rewind).await;
}

/// Another device's message arrives while a clear or a rewind that removes the turn that opened the loop waits for its write: its
/// turn waits for that write, since whether it joins the loop or opens its own depends on it. Withdrawn, the history keeps the loop
/// as stored and the turn joins it; stored, the loop went with its opener and the turn opens its own, which the job still holds.
async fn a_turn_sent_during_a_removal_waits_for_its_write(removal: Removal, stored: bool) {
    let (rig, directory, provenance) = rigged();
    let next = launching(&rig, &provenance);
    let handle = start_thread(&directory).await;
    plan(&next, &[("s1", SHELL, false)]);
    at(&rig, 1_000);
    turn(&handle, "start a shell job", "op-1").await;
    assert_eq!(shown(&handle, 1).await, [end(1_000, None)]);
    at(&rig, 2_000);
    let (removing, go) = held_removal(&rig, &handle, removal).await;
    let admitted = || ledger(&handle).iter().filter(|event| event.starts_with("run:admitted:")).count();
    let before = admitted();
    at(&rig, 3_000);
    let sending = {
        let handle = handle.clone();
        tokio::spawn(async move { turn(&handle, "meanwhile", "op-2").await })
    };
    // The message's start is decided: held behind the removal's write, or admitted ahead of it.
    eventually_on!(&[&handle.cell.stepped], || (admitted() > before || ledger(&handle).iter().any(|event| event.starts_with("run:deferred:"))).then_some(()))
        .await;
    rig.store.fail_next.store(!stored, SeqCst);
    go.send(()).expect("released");
    assert_eq!(removing.await.expect("the removal ran"), stored);
    sending.await.expect("the message was sent");
    let (opened, kept) = if stored { (3_000, Vec::new()) } else { (1_000, vec![end(1_000, None)]) };
    let mut expected = kept;
    expected.push(end(opened, None));
    assert_eq!(shown(&handle, expected.len()).await, expected, "the message's turn is of the loop the stored history keeps");
    at(&rig, 6_000);
    ended(&next, &provenance, "s1", WorkState::Completed, 5_000).await;
    expected.push(done(opened, 5_000));
    assert_eq!(shown(&handle, expected.len()).await, expected);
    assert!(!handle.cell.header.load().contains_key(HEADER_KEY));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_sent_during_a_withdrawn_clear_joins_the_loop_as_stored() {
    a_turn_sent_during_a_removal_waits_for_its_write(Removal::Clear, false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_sent_during_a_withdrawn_rewind_joins_the_loop_as_stored() {
    a_turn_sent_during_a_removal_waits_for_its_write(Removal::Rewind, false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_sent_during_a_stored_rewind_opens_a_loop_of_its_own() {
    a_turn_sent_during_a_removal_waits_for_its_write(Removal::Rewind, true).await;
}

/// A rewind of the turn whose shell job holds the loop is held at the store; the job finishes, then another device's message
/// is sent, its start waiting for the rewind's write; the write fails. The loop is as stored, and its job finished before the
/// message was sent: it closes as of that finish, and the message's turn opens a loop of its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restored_loop_whose_job_finished_closes_before_a_message_sent_meanwhile() {
    let (rig, directory, provenance) = rigged();
    let next = launching(&rig, &provenance);
    let handle = start_thread(&directory).await;
    plan(&next, &[("s1", SHELL, false)]);
    at(&rig, 1_000);
    turn(&handle, "start a shell job", "op-1").await;
    assert_eq!(shown(&handle, 1).await, [end(1_000, None)]);
    at(&rig, 2_000);
    let (removing, go) = held_removal(&rig, &handle, Removal::Rewind).await;
    at(&rig, 5_000);
    ended(&next, &provenance, "s1", WorkState::Completed, 4_000).await;
    taken_in(&handle).await;
    at(&rig, 6_000);
    let sending = {
        let handle = handle.clone();
        tokio::spawn(async move { turn(&handle, "meanwhile", "op-2").await })
    };
    eventually_on!(&[&handle.cell.stepped], || ledger(&handle).iter().any(|event| event.starts_with("run:deferred:")).then_some(())).await;
    rig.store.fail_next.store(true, SeqCst);
    go.send(()).expect("released");
    assert!(!removing.await.expect("the removal ran"), "the removal is not stored");
    sending.await.expect("the message was sent");
    assert_eq!(shown(&handle, 3).await, [end(1_000, None), done(1_000, 4_000), end(6_000, Some(6_000))]);
    assert!(!handle.cell.header.load().contains_key(HEADER_KEY));
}

/// A prompt with no output yet is stopped and handed back to the composer while a channel message, which runs unasked, waits
/// in the queue: the prompt's turn opened the loop and leaves the conversation, so the loop leaves with it. The channel
/// message's turn opens a loop of its own, at its own start. `producer`: the run rewinds its prompt itself before it ends.
async fn a_reclaimed_prompt_takes_its_loop_from_a_message_queued_behind_it(producer: bool) {
    let (rig, directory, _provenance) = rigged();
    rig.set_script(Arc::new(move |run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            if matches!(&run.input.prompt, PromptContent::Text(text) if text == "draft") {
                run.cancel.cancelled().await;
                if producer {
                    run.port.closing().prompt_rewound(run.input_item.clone()).await.expect("the prompt is rewound");
                }
                return RunOutcome::Interrupted;
            }
            answer()
        })
    }));
    let handle = start_thread(&directory).await;
    at(&rig, 1_000);
    let draft = json!({ "threadId": handle.id, "opId": "op-1", "input": { "prompt": "draft", "options": { "clientSubmissionId": "sub1" } } });
    handle.request(request("turn/start", draft, "op-1")).await.expect("started");
    eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;
    at(&rig, 2_000);
    let (durable, saved) = tokio::sync::oneshot::channel();
    let channel = super::actor::Inbox::TaskNotification {
        surface: "channel".into(),
        task_id: String::new(),
        status: "completed".into(),
        text: "a channel message".into(),
        card: None,
        origin: Some(super::completions::ORIGIN_CHANNEL),
        hop: 0,
        live: true,
        durable: Some(durable),
        hold: None,
    };
    handle.inbox.send(channel).await.expect("the actor runs");
    saved.await.expect("answered").expect("queued durably");
    at(&rig, 3_000);
    let stopped = handle.stop(Stop { turn: None, restore_prompt: None, submission_id: None, ctx: connection() }).await.expect("stop");
    assert_eq!(stopped["restoreText"], json!("draft"), "the prompt is handed back: {stopped}");
    let ran = eventually_on!(&[&handle.cell.stepped], || {
        (handle.cell.queue.load().is_empty() && rows(&handle).len() == 1 && settled_idle(&handle)).then(|| rows(&handle))
    })
    .await;
    assert_eq!(ran, [end(3_000, Some(3_000))], "the channel message's turn is a loop of its own");
    assert_eq!(open_loop(&handle), (None, None));
}

#[tokio::test(start_paused = true)]
async fn a_prompt_a_stop_hands_back_takes_its_loop_from_a_message_queued_behind_it() {
    a_reclaimed_prompt_takes_its_loop_from_a_message_queued_behind_it(false).await;
}

#[tokio::test(start_paused = true)]
async fn a_prompt_its_run_rewinds_takes_its_loop_from_a_message_queued_behind_it() {
    a_reclaimed_prompt_takes_its_loop_from_a_message_queued_behind_it(true).await;
}
