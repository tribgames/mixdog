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
use mixdog_core_api::work_provenance::LaunchProvenance;
use mixdog_core_api::work_provenance::WorkKind;
use mixdog_core_api::work_provenance::WorkLease;
use mixdog_core_api::work_provenance::WorkProvenance;
use mixdog_core_api::work_provenance::WorkState;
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
        awaited: false,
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
    /// The commands it then marks as awaited, or no longer.
    marks: Vec<(&'static str, bool)>,
    /// Told once it launched its work.
    launched: Option<Arc<Notify>>,
    /// A gate it waits for then (one never opened: the process dies in the turn).
    gate: Option<Arc<Notify>>,
    /// It ends with nothing to say, which nobody asked it to.
    quiet: bool,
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
        let (launch, marks, launched, gate, quiet) = {
            let mut next = lock(&next);
            (std::mem::take(&mut next.launch), std::mem::take(&mut next.marks), next.launched.take(), next.gate.take(), std::mem::take(&mut next.quiet))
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
            for (task, awaited) in marks {
                provenance.set_awaited(&[task.to_owned()], awaited).await;
            }
            if let Some(launched) = launched {
                launched.notify_one();
            }
            if let Some(gate) = gate {
                gate.notified().await;
            }
            if quiet {
                let termination = Some(mixdog_agent::response::Termination::Quiet);
                return RunOutcome::Completed(Box::new(TurnResult { iterations: 1, termination, ..Default::default() }));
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
    let kind = directory.provenance().and_then(|provenance| provenance.get(task)).expect("its record").kind;
    let surface = if kind == SHELL { "shell" } else { "agent" };
    directory.finished(owner, surface, task, "completed", format!("{task} finished.")).await;
    let carried = lock(next).reports.remove(task);
    drop(carried);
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

/// A background command holds no loop: the turn that started it closes its own, with its own time, while the command still runs
/// and is still the session's work. Its end wakes a loop of its own, open while that turn runs.
#[tokio::test(start_paused = true)]
async fn a_running_command_holds_no_loop_and_its_end_wakes_one_of_its_own() {
    let (rig, directory, provenance) = rigged();
    let next = launching(&rig, &provenance);
    let handle = start_thread(&directory).await;
    plan(&next, &[("s1", SHELL, false)]);
    at(&rig, 1_000);
    turn(&handle, "start a server", "op-1").await;
    assert_eq!(shown(&handle, 1).await, [end(1_000, Some(1_000))]);
    assert_eq!(open_loop(&handle), (None, None));
    assert!(!rig.store.stored_header(&handle.id).expect("the header").contains_key(HEADER_KEY));
    assert_eq!(held(&provenance, &handle.id), [("s1".to_owned(), true)], "the command is still the session's running work");

    at(&rig, 5_000);
    let (running, gate) = gated(&next);
    reported(&directory, &provenance, &next, &handle.id, "s1", WorkState::Completed, 4_000).await;
    running.notified().await;
    eventually_on!(&[&handle.cell.stepped], || (open_loop(&handle) == (Some(5_000), Some(5_000))).then_some(())).await;
    at(&rig, 6_000);
    gate.notify_one();
    assert_eq!(shown(&handle, 2).await[1], end(5_000, Some(6_000)));
    assert_eq!(open_loop(&handle), (None, None));
}

/// A Lead's loop waits for the worker it started, not for a command the worker left running once it answered. What the worker
/// reports after that command ended still reaches the Lead, in a loop of its own.
#[tokio::test(start_paused = true)]
async fn a_command_of_a_worker_that_answered_holds_no_loop_of_its_lead() {
    let (rig, directory, provenance) = rigged();
    let next = launching(&rig, &provenance);
    let [lead, worker] = [start_thread(&directory).await, start_thread(&directory).await];
    plan(&next, &[("a1", AGENT, false)]);
    at(&rig, 1_000);
    turn(&lead, "start an agent", "op-1").await;
    assert_eq!(shown(&lead, 1).await, [end(1_000, None)], "the worker holds the Lead's loop");
    let command = provenance.admit(record("s1", SHELL, worker.id.as_str(), Some("w-1"), Some("a1"))).await.expect("admitted");

    at(&rig, 5_000);
    reported(&directory, &provenance, &next, &lead.id, "a1", WorkState::Completed, 4_000).await;
    assert_eq!(shown(&lead, 2).await[1], end(1_000, Some(5_000)));
    assert_eq!(held(&provenance, &lead.id), [("s1".to_owned(), true)], "the worker's command runs on");
    assert_eq!(open_loop(&lead), (None, None));

    let woken = provenance.admit(record("a2", AGENT, lead.id.as_str(), None, None)).await.expect("admitted");
    command.end_at(7_000);
    lock(&next).runs.insert("a2".into(), woken);
    at(&rig, 9_000);
    reported(&directory, &provenance, &next, &lead.id, "a2", WorkState::Completed, 8_000).await;
    assert_eq!(shown(&lead, 3).await[2], end(9_000, Some(9_000)), "the worker's later report");
}

/// Of two commands the turn marked one as awaited: that one alone holds the loop, also through a silent check-in on it, until the
/// turn its end wakes closes the loop. The other runs on.
#[tokio::test(start_paused = true)]
async fn an_awaited_command_holds_the_loop_until_its_end_is_answered() {
    let (rig, directory, provenance) = rigged();
    let next = launching(&rig, &provenance);
    let handle = start_thread(&directory).await;
    plan(&next, &[("s1", SHELL, false), ("s2", SHELL, false)]);
    lock(&next).marks = vec![("s1", true)];
    at(&rig, 1_000);
    turn(&handle, "start a build and a server", "op-1").await;
    assert_eq!(shown(&handle, 1).await, [end(1_000, None)]);
    assert_eq!(shown_loop(&handle).expect("open")["shells"], json!(1), "the loop names the command it waits for");

    lock(&next).quiet = true;
    at(&rig, 700_000);
    directory.finished(&handle.id, "shell", "s1:check-in:700000", "check-in", "s1 wrote no output.".into()).await;
    assert_eq!(shown(&handle, 2).await[1], end(1_000, None), "the check-in closes nothing");
    assert_eq!(quiet_ends(&handle), (vec![false, true], Some(700_000), Some(1_000)));
    assert_eq!(open_loop(&handle), (Some(1_000), Some(1_000)));

    at(&rig, 800_000);
    reported(&directory, &provenance, &next, &handle.id, "s1", WorkState::Completed, 790_000).await;
    assert_eq!(shown(&handle, 3).await[2], end(1_000, Some(800_000)));
    assert_eq!(held(&provenance, &handle.id), [("s2".to_owned(), true)]);
}

/// A command that ended just before the turn marked it holds the loop until its notice, still on its way as the turn ends, was
/// answered.
#[tokio::test(start_paused = true)]
async fn a_mark_on_a_command_that_just_ended_holds_the_loop_until_its_notice_is_answered() {
    let (rig, directory, provenance) = rigged();
    let next = launching(&rig, &provenance);
    let handle = start_thread(&directory).await;
    plan(&next, &[("s1", SHELL, true)]);
    lock(&next).marks = vec![("s1", true)];
    at(&rig, 1_000);
    turn(&handle, "start a build", "op-1").await;
    assert_eq!(shown(&handle, 1).await, [end(1_000, None)]);
    at(&rig, 5_000);
    delivered(&directory, &next, &handle.id, "s1").await;
    assert_eq!(shown(&handle, 2).await[1], end(1_000, Some(5_000)));
}

/// A turn that takes the mark back closes the loop as it ends; the command's end still wakes the agent, in a loop of its own.
#[tokio::test(start_paused = true)]
async fn a_mark_taken_back_lets_go_of_the_loop() {
    let (rig, directory, provenance) = rigged();
    let next = launching(&rig, &provenance);
    let handle = start_thread(&directory).await;
    plan(&next, &[("s1", SHELL, false)]);
    lock(&next).marks = vec![("s1", true)];
    at(&rig, 1_000);
    turn(&handle, "start a build", "op-1").await;
    assert_eq!(shown(&handle, 1).await, [end(1_000, None)]);
    lock(&next).marks = vec![("s1", false)];
    at(&rig, 5_000);
    turn(&handle, "do not wait for it", "op-2").await;
    assert_eq!(shown(&handle, 2).await[1], end(1_000, Some(5_000)));
    at(&rig, 9_000);
    reported(&directory, &provenance, &next, &handle.id, "s1", WorkState::Completed, 8_000).await;
    assert_eq!(shown(&handle, 3).await[2], end(9_000, Some(9_000)));
}

/// An awaited command that ends and leaves a server running holds the loop until its end was answered, not while the server runs.
#[tokio::test(start_paused = true)]
async fn what_an_awaited_command_left_running_holds_no_loop() {
    let (rig, directory, provenance) = rigged();
    let next = launching(&rig, &provenance);
    let handle = start_thread(&directory).await;
    plan(&next, &[("s1", SHELL, false)]);
    lock(&next).marks = vec![("s1", true)];
    at(&rig, 1_000);
    turn(&handle, "start it", "op-1").await;
    assert_eq!(shown(&handle, 1).await, [end(1_000, None)]);
    let report = provenance.hold("s1").expect("a report's lease");
    provenance.mark_shell_survivors("s1").await.expect("stored");
    lock(&next).reports.insert("s1".to_owned(), report);
    at(&rig, 5_000);
    let (running, gate) = gated(&next);
    delivered(&directory, &next, &handle.id, "s1").await;
    running.notified().await;
    // The survivors' mark is dated by the store's own clock: the turn ends after it.
    let ended = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).expect("after the epoch").as_millis() as u64 + 60_000;
    at(&rig, ended);
    gate.notify_one();
    let ended = i64::try_from(ended).expect("a time");
    assert_eq!(shown(&handle, 2).await[1], end(1_000, Some(ended)));
    assert_eq!(held(&provenance, &handle.id), [("s1".to_owned(), true)], "the server runs on");
}

/// A command a worker awaits holds its Lead's loop past the worker's answer, until the worker answered its end.
#[tokio::test(start_paused = true)]
async fn a_command_a_worker_awaits_holds_its_leads_loop() {
    let (rig, directory, provenance) = rigged();
    let next = launching(&rig, &provenance);
    let [lead, worker] = [start_thread(&directory).await, start_thread(&directory).await];
    plan(&next, &[("a1", AGENT, false)]);
    at(&rig, 1_000);
    turn(&lead, "start an agent", "op-1").await;
    shown(&lead, 1).await;
    let command = provenance.admit(record("s1", SHELL, worker.id.as_str(), Some("w-1"), Some("a1"))).await.expect("admitted");
    provenance.set_awaited(&["s1".to_owned()], true).await;
    at(&rig, 5_000);
    reported(&directory, &provenance, &next, &lead.id, "a1", WorkState::Completed, 4_000).await;
    assert_eq!(shown(&lead, 2).await[1], end(1_000, None), "the worker answered, its build runs");

    let report = provenance.hold("s1").expect("a report's lease");
    command.end_at(7_000);
    let woken = provenance.admit(record("a2", AGENT, lead.id.as_str(), None, None)).await.expect("admitted");
    drop(report);
    lock(&next).runs.insert("a2".into(), woken);
    at(&rig, 9_000);
    reported(&directory, &provenance, &next, &lead.id, "a2", WorkState::Completed, 8_000).await;
    assert_eq!(shown(&lead, 3).await[2], end(1_000, Some(9_000)), "the worker's later report closes the loop");
}

/// Whether the turn ends `handle` shows ended with nothing to say, and when its last such end and its last other one were.
fn quiet_ends(handle: &SessionHandle) -> (Vec<bool>, Option<i64>, Option<i64>) {
    let quiet = handle
        .cell
        .view
        .load_full()
        .items
        .iter()
        .filter_map(|item| match item.as_ref() {
            ThreadItem::TurnEnd { meta, .. } => Some(meta.ext.get("reacted") == Some(&json!(true))),
            _ => None,
        })
        .collect();
    let header = handle.cell.header.load();
    let at = |key: &str| header.get(key).and_then(Value::as_i64);
    (quiet, at("quietEndedAt"), at("newsEndedAt"))
}

/// A check-in on a command that runs on wakes a loop of its own. One with nothing to say closes it with no row but its quiet end,
/// which no client shows, counts as news or notifies of; one that says something ends as any turn.
#[tokio::test(start_paused = true)]
async fn a_silent_check_in_leaves_the_finished_loop_as_it_was() {
    let (rig, directory, provenance) = rigged();
    let next = launching(&rig, &provenance);
    let handle = start_thread(&directory).await;
    plan(&next, &[("s1", SHELL, false)]);
    at(&rig, 1_000);
    turn(&handle, "start a server", "op-1").await;
    shown(&handle, 1).await;

    lock(&next).quiet = true;
    at(&rig, 700_000);
    directory.finished(&handle.id, "shell", "s1:check-in:700000", "check-in", "s1 wrote no output.".into()).await;
    assert_eq!(shown(&handle, 2).await, [end(1_000, Some(1_000)), end(700_000, Some(700_000))], "no row of its own closes the loop");
    assert_eq!(quiet_ends(&handle), (vec![false, true], Some(700_000), Some(1_000)));
    assert_eq!(open_loop(&handle), (None, None));

    at(&rig, 1_900_000);
    directory.finished(&handle.id, "shell", "s1:check-in:1900000", "check-in", "s1 wrote no output.".into()).await;
    assert_eq!(shown(&handle, 3).await[2], end(1_900_000, Some(1_900_000)));
    assert_eq!(quiet_ends(&handle), (vec![false, true, false], Some(700_000), Some(1_900_000)));
}

/// The process of a one-shot run ends with its loop: its commands hold it until what they deliver was answered, or they ended
/// with nothing to tell.
#[tokio::test(start_paused = true)]
async fn a_one_shot_runs_commands_hold_its_loop() {
    let (rig, directory, provenance) = rigged();
    let next = launching(&rig, &provenance);
    let handle = start_with_session(&directory, json!({ "toolProfile": "headless", "approvalMode": "implicit" })).await;
    plan(&next, &[("s1", SHELL, false), ("s2", SHELL, false)]);
    at(&rig, 1_000);
    turn(&handle, "start two builds", "op-1").await;
    assert_eq!(shown(&handle, 1).await, [end(1_000, None)]);
    assert_eq!(shown_loop(&handle).expect("open")["shells"], json!(2));
    at(&rig, 5_000);
    reported(&directory, &provenance, &next, &handle.id, "s1", WorkState::Completed, 4_000).await;
    assert_eq!(shown(&handle, 2).await[1], end(1_000, None));
    at(&rig, 8_000);
    ended(&next, &provenance, "s2", WorkState::Cancelled, 7_000).await;
    assert_eq!(shown(&handle, 3).await[2], done(1_000, 7_000));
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

/// Durable provenance at a path, and the sessions of a process over it.
async fn process(rig: &Rig, path: &std::path::Path) -> (SessionDirectory, Arc<WorkProvenanceStore>, Plan) {
    let provenance = WorkProvenanceStore::open(path.to_owned(), mixdog_rt::testing::tokens().durability_io).await.expect("provenance");
    let directory = SessionDirectory::new(rig.deps());
    directory.set_provenance(provenance.clone());
    let next = launching(rig, &provenance);
    (directory, provenance, next)
}

/// An awaited shell job outlives the process with its mark, and so does a report its owner took in before the process stopped:
/// after the restart the loop goes on, and the turn of each report joins it. The shell job's end wakes its owner though nobody
/// has it open.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_awaited_shell_job_and_a_taken_report_carry_their_loops_across_a_restart() {
    let rig = Rig::new();
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("work-provenance.json");
    let (first, _provenance, next) = process(&rig, &path).await;
    let shell = start_thread(&first).await;
    plan(&next, &[("s1", SHELL, false)]);
    lock(&next).marks = vec![("s1", true)];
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
            loaded: super::control::NoticeHold::enter(&quiet.cell),
        })
        .await
        .expect("the actor runs");
    eventually_on!(&[&quiet.cell.stepped], || (quiet.cell.queue.load().len() == 1 && settled_idle(&quiet)).then_some(())).await;
    let (shell_id, quiet_id) = (shell.id.clone(), quiet.id.clone());
    drop((shell, quiet));
    first.shutdown().await;

    let (second, provenance, next) = process(&rig, &path).await;
    // The restart's reconcile of the shell jobs adopts it.
    for lease in provenance.adopt(&|record| record.kind == SHELL) {
        lock(&next).runs.insert(lease.task_id().to_owned(), lease);
    }
    at(&rig, 5_000);
    assert!(second.handle(&shell_id).is_none(), "nobody has it open");
    reported(&second, &provenance, &next, &shell_id, "s1", WorkState::Completed, 4_000).await;
    let shell = second.handle(&shell_id).expect("opened for the end");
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

/// A loop the previous version stored open for a command alone closes once its session opens, as of its last turn's end, whether
/// the command runs on, ended while the session was not loaded, or ends after: neither that end nor the opening dates it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_loop_stored_open_for_a_command_closes_once_when_its_session_opens() {
    use mixdog_store::schema::blob::Slot;
    use mixdog_store::schema::record::HeaderChange;
    use mixdog_store::schema::record::MetaRecord;

    for ended_before in [false, true] {
        let rig = Rig::new();
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("work-provenance.json");
        let (first, _provenance, next) = process(&rig, &path).await;
        let handle = start_thread(&first).await;
        plan(&next, &[("a1", AGENT, false), ("s1", SHELL, false)]);
        at(&rig, 1_000);
        turn(&handle, "start a server", "op-1").await;
        assert_eq!(shown(&handle, 1).await, [end(1_000, None)]);
        let id = handle.id.clone();
        drop(handle);
        first.shutdown().await;
        // What the previous version kept once the command alone held the loop.
        let mut kept = rig.store.stored_header(&id).and_then(|header| header.get(HEADER_KEY).cloned()).expect("kept");
        kept["work"] = json!(["s1"]);
        let set = serde_json::Map::from_iter([(HEADER_KEY.to_owned(), kept)]);
        rig.store.append_record(&id, Record::Meta(MetaRecord { op: None, change: Slot::Inline(HeaderChange { set, ..Default::default() }) }));

        let (second, provenance, next) = process(&rig, &path).await;
        let mut leases = provenance.adopt(&|record| record.kind == SHELL);
        if ended_before {
            leases.drain(..).for_each(|lease| lease.end_at(4_000));
        }
        at(&rig, 6_000);
        let handle = second.open_handle(&id, &CallContext::internal("test")).await.expect("open");
        let closed = [end(1_000, None), done(1_000, 1_000)];
        assert_eq!(shown(&handle, 2).await, closed, "ended before: {ended_before}");
        assert!(!handle.cell.header.load().contains_key(HEADER_KEY));
        if !ended_before {
            assert_eq!(held(&provenance, &id), [("s1".to_owned(), true)], "the command runs on as the session's work");
            lock(&next).runs.extend(leases.into_iter().map(|lease| (lease.task_id().to_owned(), lease)));
            at(&rig, 9_000);
            reported(&second, &provenance, &next, &id, "s1", WorkState::Completed, 8_000).await;
            assert_eq!(shown(&handle, 3).await[2], end(9_000, Some(9_000)));
        }
        let before = rows(&handle);
        drop(handle);
        second.shutdown().await;
        let (third, ..) = process(&rig, &path).await;
        let handle = third.open_handle(&id, &CallContext::internal("test")).await.expect("open");
        assert_eq!(shown(&handle, before.len()).await, before, "closed once");
    }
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

/// A turn starts background work and ends, its loop held open by the work; then the conversation loses that turn. The loop goes with it,
/// unsettled, and no later turn joins it. The work runs on as this thread's, so it holds the loop a later turn opens while it runs;
/// its end shows no closing of the removed turn's loop.
async fn a_removed_turns_loop_goes_with_it(removal: Removal) {
    let (rig, directory, provenance) = rigged();
    let next = launching(&rig, &provenance);
    let handle = start_thread(&directory).await;
    plan(&next, &[("a1", AGENT, false)]);
    at(&rig, 1_000);
    turn(&handle, "start an agent", "op-1").await;
    assert_eq!(shown(&handle, 1).await, [end(1_000, None)]);
    at(&rig, 2_000);
    handle.request(removal_request(&handle, removal)).await.expect("the turn is removed");
    eventually_on!(&[&handle.cell.stepped], || (rows(&handle).is_empty() && settled_idle(&handle)).then_some(())).await;
    assert_eq!(open_loop(&handle), (None, None), "neither the header nor the runtime section keeps the removed turn's loop");
    match removal {
        Removal::Clear => {
            at(&rig, 4_000);
            ended(&next, &provenance, "a1", WorkState::Completed, 3_000).await;
            at(&rig, 5_000);
            turn(&handle, "next", "op-2").await;
            assert_eq!(after(&handle).await, [end(5_000, Some(5_000))], "the work's end closed nothing; the next turn is a loop of its own");
        }
        Removal::Rewind => {
            at(&rig, 5_000);
            turn(&handle, "next", "op-2").await;
            assert_eq!(after(&handle).await, [end(5_000, None)], "a loop of its own, which the work still running holds");
            at(&rig, 8_000);
            ended(&next, &provenance, "a1", WorkState::Completed, 7_000).await;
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
