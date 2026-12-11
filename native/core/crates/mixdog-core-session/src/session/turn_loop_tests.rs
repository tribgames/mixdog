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
