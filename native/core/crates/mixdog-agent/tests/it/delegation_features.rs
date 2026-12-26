//! Delegated agents and jobs, stated as behaviours: what a job board counts and keeps, what a settled turn
//! does to the job and the worker's row, what the owner is told, how a spawn and a send behave, and the
//! watchdog's verdicts and texts. Inputs are written here; the expected values follow from each rule.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicI64;
use std::sync::atomic::Ordering;

use async_trait::async_trait;
use mixdog_agent::agent_tool::board::CancelAll;
use mixdog_agent::agent_tool::board::CancelNotice;
use mixdog_agent::agent_tool::board::Completion;
use mixdog_agent::agent_tool::board::JobBoard;
use mixdog_agent::agent_tool::board::JobMeta;
use mixdog_agent::agent_tool::board::JobOwner;
use mixdog_agent::agent_tool::board::JobSnapshot;
use mixdog_agent::agent_tool::board::NewJob;
use mixdog_agent::agent_tool::flow::reconcile::FinalStatus;
use mixdog_agent::agent_tool::flow::reconcile::JobHandle;
use mixdog_agent::agent_tool::flow::reconcile::reconcile_finally;
use mixdog_agent::agent_tool::flow::reconcile::reconcile_watchdog_partial;
use mixdog_agent::agent_tool::flow::result::WorkerResult;
use mixdog_agent::agent_tool::flow::seams::RowUpdate;
use mixdog_agent::agent_tool::flow::seams::SessionNames;
use mixdog_agent::agent_tool::flow::seams::TurnListener;
use mixdog_agent::agent_tool::flow::seams::TurnOutcome;
use mixdog_agent::agent_tool::flow::seams::TurnResult;
use mixdog_agent::agent_tool::flow::seams::TurnSource;
use mixdog_agent::agent_tool::flow::seams::TurnStart;
use mixdog_agent::agent_tool::flow::seams::Unobserve;
use mixdog_agent::agent_tool::flow::seams::WorkerRows;
use mixdog_agent::agent_tool::flow::worker_turns::PROCESS_RESTART_FAILURE;
use mixdog_agent::agent_tool::flow::worker_turns::WorkerTurns;
use mixdog_agent::agent_tool::flow::world::SpawnContext;
use mixdog_agent::agent_tool::host::DispatchOptions;
use mixdog_agent::agent_tool::host::Prepared;
use mixdog_agent::agent_tool::host::SpawnOptions;
use mixdog_agent::agent_tool::progress::Snapshot;
use mixdog_agent::agent_tool::progress::WatchdogPolicy;
use mixdog_agent::agent_tool::progress::stale_report;
use mixdog_agent::agent_tool::scope::Caller;
use mixdog_agent::agent_tool::scope::Scope;
use mixdog_agent::agent_tool::scope::SessionFacts;
use mixdog_agent::agent_tool::watchdog::AgentKind;
use mixdog_agent::agent_tool::watchdog::Overrides;
use mixdog_agent::agent_tool::watchdog::is_watchdog_abort;
use mixdog_agent::agent_tool::watchdog::resolve_policy;
use mixdog_agent::agent_tool::watchdog::stall_warn_ms;
use mixdog_agent::agent_tool::watchdog::stopped_handoff;
use mixdog_agent::compact::pressure::Header;
use mixdog_agent::compact::pressure::TerminalUsage;
use mixdog_agent::compact::pressure::terminal_usage;
use mixdog_agent::env::Clock;
use mixdog_agent::response::Termination;
use mixdog_agent::result_kind::ResultKind;
use mixdog_agent::result_kind::classify_result_kind;
use mixdog_core_api::work_provenance::LaunchProvenance;
use mixdog_core_api::work_provenance::WorkKind;
use mixdog_core_api::work_provenance::WorkProvenance;
use mixdog_core_api::work_provenance::WorkState;
use mixdog_protocol::ThreadId;
use mixdog_store::work_provenance::WorkProvenanceStore;
use mixdog_tools::exec::TaskNotifier;
use mixdog_tools::orch::agent::TaskResult;
use mixdog_tools::orch::agent::render;
use serde_json::Value;
use serde_json::json;

use crate::flow_scenarios::Rig;
use crate::flow_scenarios::asked;
use crate::flow_scenarios::backend;
use crate::flow_scenarios::execute_with_parts;
use crate::flow_scenarios::lock;
use crate::flow_scenarios::resolved_parts;
use crate::flow_scenarios::rig;
use crate::flow_scenarios::settle;

/// 2026-03-01T10:00:00.000Z
const START: i64 = 1_772_359_200_000;

pub(crate) struct TestClock(pub(crate) AtomicI64);
impl Clock for TestClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

fn register(board: &JobBoard, id: &str, caller: Option<&str>, pid: Option<u64>, session: Option<&str>) {
    board
        .register(NewJob {
            task_id: Some(id.into()),
            label: Some(id.into()),
            operation: "spawn".into(),
            owner: JobOwner { caller_session_id: caller.map(str::to_owned), owner_session_id: None, host_pid: pid },
            meta: JobMeta { tag: Some(id.into()), session_id: session.map(str::to_owned), ..JobMeta::default() },
            ..NewJob::default()
        })
        .unwrap();
}

fn done(board: &JobBoard, id: &str) {
    board.complete(id, Completion { notify: false, ..Completion::new("completed") });
}

// ---- the job board ---------------------------------------------------------------------------------

/// The busy count is what keeps the lead from being treated as idle: the running jobs of the asking scope,
/// where a running job whose worker session belongs to another client process of the shared daemon is not that
/// client's, and a finished job is never busy.
#[tokio::test(start_paused = true)]
async fn the_busy_count_is_the_running_jobs_of_the_scope_on_its_own_client_process() {
    backend();
    let board = JobBoard::new(Arc::new(TestClock(AtomicI64::new(START))), None, None);
    register(&board, "a", Some("s1"), Some(11), Some("w11"));
    register(&board, "b", Some("s1"), Some(11), Some("w12"));
    register(&board, "c", Some("s2"), Some(11), Some("w11"));
    register(&board, "d", Some("s1"), Some(11), Some("w11"));
    register(&board, "e", Some("s1"), Some(11), Some("unknown"));
    done(&board, "d");
    // The worker sessions' client processes: w11 runs under 11, w12 under 12, `unknown` has no record.
    let pid = |session: &str| match session {
        "w11" => Some(11),
        "w12" => Some(12),
        _ => None,
    };
    let s1_on_11 = Scope { caller_session_id: Some("s1".into()), host_pid: Some(11) };
    let ids = |scope: &Scope| board.list_jobs_for_client(scope, &pid).into_iter().map(|j| j.task_id).collect::<Vec<_>>();
    // b runs under another process and drops out; the finished d stays listed but is not busy; e has no record and stays.
    assert_eq!(ids(&s1_on_11), ["a", "d", "e"]);
    assert_eq!(board.busy_count(&s1_on_11, &pid), 2);
    let s1_on_12 = Scope { caller_session_id: Some("s1".into()), host_pid: Some(12) };
    assert_eq!(ids(&s1_on_12), ["b", "d", "e"]);
    assert_eq!(board.busy_count(&s1_on_12, &pid), 2);
    // Another session's jobs are not this scope's, and a scope with no process asks no worker.
    assert_eq!(board.running_count("s2"), 1);
    assert_eq!(board.running_count("s1"), 3);
    assert_eq!(board.running_count("nobody"), 0);
}

/// A finished job stays on the board for 30 minutes so it can be read, then leaves; a running job never expires.
#[tokio::test(start_paused = true)]
async fn a_finished_job_leaves_the_board_after_thirty_minutes_and_a_running_one_stays() {
    backend();
    let clock = Arc::new(TestClock(AtomicI64::new(START)));
    let board = JobBoard::new(clock.clone(), None, None);
    register(&board, "finished", Some("s1"), None, None);
    register(&board, "running", Some("s1"), None, None);
    done(&board, "finished");
    let scope = Scope { caller_session_id: Some("s1".into()), host_pid: None };
    clock.0.fetch_add(30 * 60_000, Ordering::SeqCst);
    assert_eq!(board.list_jobs(&scope).len(), 2, "exactly at the retention it is still there");
    clock.0.fetch_add(1, Ordering::SeqCst);
    let left: Vec<String> = board.list_jobs(&scope).into_iter().map(|j| j.task_id).collect();
    assert_eq!(left, ["running"]);
}

/// An owner that takes a completion only once it is let.
struct SlowOwner {
    arrived: tokio::sync::Notify,
    take: tokio::sync::Notify,
}
#[async_trait]
impl TaskNotifier for SlowOwner {
    async fn finished(&self, _owner: &ThreadId, _surface: &str, _task_id: &str, _status: &str, _notification: String) -> bool {
        self.arrived.notify_one();
        self.take.notified().await;
        true
    }
}

/// A job's completion goes to its owner from a task of its own, so the job can be pruned first. Its owner keeps the
/// completion's receipt for as long as the board lists the job as held: a completion still on its way is listed, and it
/// is let go of once the owner has taken it. Not listed, the owner dropped the receipt and queued the same result again.
#[tokio::test(start_paused = true)]
async fn a_pruned_job_is_still_held_for_its_owner_while_its_completion_is_on_its_way() {
    backend();
    let owner = Arc::new(SlowOwner { arrived: tokio::sync::Notify::new(), take: tokio::sync::Notify::new() });
    let board = JobBoard::new(Arc::new(TestClock(AtomicI64::new(START))), Some(owner.clone()), None);
    register(&board, "job", Some("lead"), None, None);
    board.complete("job", Completion::new("completed"));
    owner.arrived.notified().await;
    assert_eq!(board.cleanup_jobs(&Scope::default(), true), 1, "the row is gone");
    assert_eq!(board.held_by("lead"), ["job"], "its completion has not reached the owner");
    assert!(board.held_by("other").is_empty());
    owner.take.notify_one();
    settle().await;
    assert!(board.held_by("lead").is_empty(), "taken by the owner, nothing of the job is left to deliver");
}

// ---- what a settled turn does to its job -----------------------------------------------------------

#[derive(Default)]
struct Owner(Mutex<Vec<String>>);
#[async_trait]
impl TaskNotifier for Owner {
    async fn finished(&self, _owner: &ThreadId, _surface: &str, _task_id: &str, _status: &str, notification: String) -> bool {
        lock(&self.0).push(notification);
        true
    }
}

fn watched(board: &JobBoard, id: &str) -> Arc<JobHandle> {
    register(board, id, Some("lead"), None, None);
    Arc::new(JobHandle::new(board.clone(), id.into(), "spawn".into(), None))
}

fn result_json(row: &JobSnapshot) -> Value {
    match &row.result {
        Some(TaskResult::Json(v)) => v.clone(),
        other => panic!("{other:?}"),
    }
}

/// A turn the watchdog stopped that still left partial output is reported to the owner as a failure (never as a
/// completion) carrying that output, once, and a later net reconcile does not turn it back into a success.
#[tokio::test(start_paused = true)]
async fn a_watchdog_stop_with_partial_output_reaches_the_owner_once_as_a_failure() {
    backend();
    let owner = Arc::new(Owner::default());
    let board = JobBoard::new(Arc::new(TestClock(AtomicI64::new(START))), Some(owner.clone()), None);
    let job = watched(&board, "task_wd");
    let value = WorkerResult { value: json!({ "tag": "worker", "content": "partial findings", "stallAbort": true }), error: None };
    job.set_terminal_value(value.clone());
    reconcile_watchdog_partial(&job, &value);
    reconcile_finally(&job, FinalStatus::Idle);
    settle().await;
    let row = job.snapshot().unwrap();
    assert_eq!((row.status.as_str(), row.terminal_reason.as_deref()), ("failed", Some("agent-watchdog-partial")));
    assert_eq!(row.error.as_deref(), Some("stalled: the progress watchdog stopped the turn"));
    assert_eq!(result_json(&row)["content"], "partial findings");
    let told = lock(&owner.0).clone();
    assert_eq!(told.len(), 1);
    assert!(
        told[0].contains("<status>failed</status>")
            && told[0].contains("partial findings")
            && told[0].contains("<error>stalled: the progress watchdog stopped the turn</error>"),
        "{}",
        told[0]
    );
}

/// The finishing net settles a job whose terminal result was recorded but never reconciled: a normal end completes it
/// with the recorded value, an errored end fails it with the recorded error, and a turn with no recorded value
/// changes nothing.
#[tokio::test(start_paused = true)]
async fn the_finishing_net_settles_a_stranded_job_from_its_recorded_terminal_value() {
    backend();
    let board = JobBoard::new(Arc::new(TestClock(AtomicI64::new(START))), None, None);
    let ok = watched(&board, "t_ok");
    ok.set_terminal_value(WorkerResult { value: json!({ "content": "answer" }), error: None });
    reconcile_finally(&ok, FinalStatus::Idle);
    let row = ok.snapshot().unwrap();
    assert_eq!((row.status.as_str(), row.error.clone(), row.terminal_reason.as_deref()), ("completed", None, Some("agent-finally-reconcile")));
    assert_eq!(result_json(&row)["content"], "answer");

    let bad = watched(&board, "t_bad");
    bad.set_terminal_value(WorkerResult { value: json!({ "content": "" }), error: Some("agent finished without a final answer".into()) });
    reconcile_finally(&bad, FinalStatus::Error);
    let row = bad.snapshot().unwrap();
    assert_eq!((row.status.as_str(), row.error.as_deref()), ("failed", Some("agent finished without a final answer")));

    let none = watched(&board, "t_none");
    reconcile_finally(&none, FinalStatus::Idle);
    assert_eq!(none.status().as_deref(), Some("running"));
}

// ---- the worker's row ------------------------------------------------------------------------------

#[derive(Default)]
struct Probe {
    listener: Mutex<Option<Arc<dyn TurnListener>>>,
    rows: Mutex<Vec<RowUpdate>>,
    observed: std::sync::atomic::AtomicUsize,
    unobserved: Arc<std::sync::atomic::AtomicUsize>,
}
struct Source(Arc<Probe>);
impl TurnSource for Source {
    fn observe_session_turns(&self, _: &str, listener: Arc<dyn TurnListener>) -> Option<Unobserve> {
        *lock(&self.0.listener) = Some(listener);
        self.0.observed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let unobserved = self.0.unobserved.clone();
        Some(Box::new(move || {
            unobserved.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }))
    }
}
struct Rows(Arc<Probe>);
impl WorkerRows for Rows {
    fn upsert(&self, _: &str, _: Option<&str>, update: RowUpdate) {
        lock(&self.0.rows).push(update);
    }
}
struct Names;
impl SessionNames for Names {
    fn tag_for_session(&self, _: &str) -> Option<String> {
        Some("scout".into())
    }
    fn agent(&self, _: &str) -> Option<String> {
        Some("worker".into())
    }
}

struct Turns {
    probe: Arc<Probe>,
    board: JobBoard,
    turns: WorkerTurns,
}

fn turns() -> Turns {
    let probe = Arc::new(Probe::default());
    let clock: Arc<dyn Clock> = Arc::new(TestClock(AtomicI64::new(START)));
    let board = JobBoard::new(clock.clone(), None, None);
    let turns = WorkerTurns::new(Arc::new(Source(probe.clone())), Arc::new(Rows(probe.clone())), Arc::new(Names), clock, Arc::new(|| {}));
    Turns { probe, board, turns }
}

impl Turns {
    /// Runs one turn of the session for `job`: the turn starts, then settles as `outcome`.
    fn run(&self, job: Option<Arc<JobHandle>>, outcome: TurnOutcome) -> Vec<RowUpdate> {
        let claim = self.turns.claim("sess_w1", job);
        let listener = lock(&self.probe.listener).clone().expect("the session is observed");
        listener.turn_started(TurnStart {
            turn_id: "turn-1".into(),
            started_at_ms: START,
            submission_ids: vec![claim.submission_id.clone()],
            ..TurnStart::default()
        });
        let outcome = TurnOutcome { turn_id: "turn-1".into(), ..outcome };
        listener.turn_ending(&outcome);
        listener.turn_settled(outcome);
        claim.release(FinalStatus::Idle);
        std::mem::take(&mut *lock(&self.probe.rows))
    }
}

/// A worker whose runtime ended is not held: its listener is let go of with its owner, and the session is observed afresh
/// (a new listener) when it runs again.
#[tokio::test(start_paused = true)]
async fn a_worker_that_ends_leaves_no_owner_and_is_observed_again_when_it_returns() {
    use std::sync::atomic::Ordering::SeqCst;

    backend();
    let t = turns();
    assert!(t.turns.observe("sess_w1"));
    assert!(t.turns.observe("sess_w1"));
    assert_eq!((t.probe.observed.load(SeqCst), t.probe.unobserved.load(SeqCst)), (1, 0), "one owner serves the session while it is held");
    t.turns.forget("sess_w1");
    assert_eq!(t.probe.unobserved.load(SeqCst), 1, "the ended session's listener is let go of");
    assert!(t.turns.observe("sess_w1"));
    assert_eq!(t.probe.observed.load(SeqCst), 2, "the session that returns is observed by a new owner");
}

fn ended(done: bool, stalled: bool, result: Option<TurnResult>) -> TurnOutcome {
    TurnOutcome { turn_id: String::new(), done, result, stalled, compact_failed: false, queued: false, submissions: Vec::new() }
}

/// A worker's row says `running` from the real start of a turn (carrying the job that runs it) and settles on how the
/// turn ended: a finished one idle, a stopped one an error, a watchdog stop a failure with the stall reason, an owner's
/// cancel cancelled, and an empty finish an error; a turn cut off by a process restart is failed with that reason.
#[tokio::test(start_paused = true)]
async fn a_workers_row_runs_while_its_turn_does_and_settles_on_how_the_turn_ended() {
    backend();
    let t = turns();
    let finished = Some(TurnResult { content: "ok".into(), iterations: 1, ..TurnResult::default() });
    let job = watched(&t.board, "task_a");
    let rows = t.run(Some(job.clone()), ended(true, false, finished.clone()));
    assert_eq!(rows.len(), 2);
    assert_eq!((rows[0].status.as_deref(), rows[0].task_id.clone()), (Some("running"), Some(Some("task_a".to_owned()))));
    assert_eq!(rows[0].turn_started_at.as_deref(), Some("2026-03-01T10:00:00.000Z"));
    assert_eq!((rows[1].status.as_deref(), rows[1].stage.as_deref()), (Some("idle"), Some("idle")));
    assert_eq!(rows[1].finished_at.as_deref(), Some("2026-03-01T10:00:00.000Z"));

    let settled = |rows: &[RowUpdate]| (rows[1].status.clone().unwrap(), rows[1].failure_reason.clone());
    assert_eq!(settled(&t.run(None, ended(false, false, None))), ("error".into(), None));
    assert_eq!(
        settled(&t.run(None, TurnOutcome { done: false, compact_failed: true, ..TurnOutcome::default() })),
        ("error".into(), Some("compact-failed".into()))
    );
    assert_eq!(settled(&t.run(None, ended(false, true, None))), ("failed".into(), Some("stalled".into())));
    let empty = Some(TurnResult { termination: Some(Termination::Empty), ..TurnResult::default() });
    assert_eq!(settled(&t.run(None, ended(true, false, empty))), ("error".into(), None));

    let cancelled = watched(&t.board, "task_b");
    t.board.cancel("task_b", "user stop", CancelNotice::Never);
    assert_eq!(settled(&t.run(Some(cancelled), ended(false, false, None))), ("cancelled".into(), None));

    let cut = watched(&t.board, "task_c");
    t.board.cancel_all(&CancelAll {
        scope: Scope { caller_session_id: Some("lead".into()), host_pid: None },
        terminal_reason: Some(PROCESS_RESTART_FAILURE.into()),
        notice: CancelNotice::Never,
        ..CancelAll::default()
    });
    let rows = t.run(Some(cut), ended(false, false, None));
    assert_eq!(
        (rows[1].status.as_deref(), rows[1].failure_reason.as_deref(), rows[1].task_id.clone()),
        (Some("failed"), Some("process-restart"), Some(Some("task_c".to_owned())))
    );
}

/// A dispatch that opened no turn at all still settles the row itself, on the status it ends with.
#[tokio::test(start_paused = true)]
async fn a_dispatch_that_started_no_turn_settles_the_row_on_release() {
    backend();
    let t = turns();
    let claim = t.turns.claim("sess_w1", None);
    claim.release(FinalStatus::Error);
    let rows = std::mem::take(&mut *lock(&t.probe.rows));
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status.as_deref(), Some("error"));
}

// ---- terminal totals -------------------------------------------------------------------------------

fn header(v: Value) -> Header {
    v.as_object().unwrap().clone()
}

fn finish(header: &mut Header, usage: &Value, tool_calls: f64, incremental: bool) {
    let ask = TerminalUsage {
        usage: Some(usage),
        last_turn: usage,
        tool_calls_total: tool_calls,
        incremental,
        input_excludes_cache: false,
        now: 1_800_000_000_000.0,
    };
    terminal_usage(header, &ask).apply(header);
}

/// A finished turn adds its tokens and its tool calls (the delegated agents' calls included, as the turn counted
/// them) to the session totals once, and the context gauge takes the turn's own last reading.
#[test]
fn a_finished_turn_adds_its_tokens_and_tool_calls_to_the_session_totals() {
    let mut h = header(json!({ "provider": "openai", "totalInputTokens": 0, "totalOutputTokens": 0 }));
    finish(&mut h, &json!({ "inputTokens": 10, "outputTokens": 2 }), 4.0, false);
    assert_eq!(
        (h["totalInputTokens"].clone(), h["totalOutputTokens"].clone(), h["totalToolCalls"].clone(), h["tokensCumulative"].clone()),
        (json!(10), json!(2), json!(4), json!(12))
    );
    assert_eq!((h["lastInputTokens"].clone(), h["lastOutputTokens"].clone(), h["lastContextTokens"].clone()), (json!(10), json!(2), json!(10)));
    finish(&mut h, &json!({ "inputTokens": 5, "outputTokens": 1 }), 2.0, false);
    assert_eq!(
        (h["totalInputTokens"].clone(), h["totalOutputTokens"].clone(), h["totalToolCalls"].clone(), h["tokensCumulative"].clone()),
        (json!(15), json!(3), json!(6), json!(18))
    );
}

// ---- the watchdog ----------------------------------------------------------------------------------

fn no_env(_: &str) -> Option<String> {
    None
}

/// The deadlines a job's watchdog runs under: defaults of 2 minutes to the first transport and 10 to the first
/// visible output; the idle backstop is the role's stall budget (10 minutes, 5 for a worker, 7 for a heavy worker,
/// the hidden agent's own cap) held at least a tick above the provider's own recovery window; `STALL_TIMEOUT_S` moves it.
#[test]
fn the_watchdog_policy_follows_the_agent_role_the_environment_and_the_overrides() {
    let idle = |kind: AgentKind<'_>, env: &dyn Fn(&str) -> Option<String>| resolve_policy(kind, Overrides::default(), env).idle_stale_ms;
    let policy = resolve_policy(AgentKind::default(), Overrides::default(), &no_env);
    assert_eq!((policy.first_transport_ms, policy.first_semantic_ms, policy.idle_stale_ms), (120_000, 600_000, 600_000));
    assert_eq!(
        idle(AgentKind { name: Some("worker"), ..AgentKind::default() }, &no_env),
        315_000,
        "5 minutes, held above the provider's 300 s recovery window plus a tick"
    );
    assert_eq!(idle(AgentKind { name: Some("heavy-worker"), ..AgentKind::default() }, &no_env), 420_000);
    assert_eq!(idle(AgentKind { name: Some("x"), hidden: true, stall_cap_idle_seconds: Some(900) }, &no_env), 900_000);
    let env = |name: &str| (name == "STALL_TIMEOUT_S").then(|| "100".to_owned());
    assert_eq!(idle(AgentKind::default(), &env), 100_000);
    let own = Overrides { idle_timeout_ms: Some(4_000), first_transport_timeout_ms: Some(7_000), ..Overrides::default() };
    let policy = resolve_policy(AgentKind::default(), own, &no_env);
    // A deadline shorter than the provider's own first-byte budget (60 s) is held one tick (15 s) above it.
    assert_eq!((policy.idle_stale_ms, policy.first_transport_ms), (4_000, 75_000));
    let long = Overrides { first_transport_timeout_ms: Some(200_000), ..Overrides::default() };
    assert_eq!(resolve_policy(AgentKind::default(), long, &no_env).first_transport_ms, 200_000);
    assert_eq!(stall_warn_ms(AgentKind::default(), &no_env), 600_000);
    assert_eq!(stall_warn_ms(AgentKind { name: Some("worker"), ..AgentKind::default() }, &no_env), 300_000);
    assert_eq!(stall_warn_ms(AgentKind::default(), &env), 100_000);
}

/// Only the sentences the watchdog itself aborts with count as a stall; a user cancel or any other abort does not.
#[test]
fn only_the_watchdogs_own_abort_sentences_are_a_stall() {
    for stall in [
        "agent task stale (600000ms without stream/tool progress)",
        "agent first transport stale (120000ms)",
        "agent first semantic response stale (600000ms)",
        "agent first response stale (5ms)",
        "agent task stale  (1ms)",
    ] {
        assert!(is_watchdog_abort(stall), "{stall}");
    }
    for other in ["agent task stale", "task stale (1ms)", "agent something stale (1ms)", "Session closed: closeSession", "", "Agent task stale (1ms)"] {
        assert!(!is_watchdog_abort(other), "{other}");
    }
}

/// The owner reads the stop and its reason before the partial text, and which background shell jobs the stop ended or
/// is still ending.
#[test]
fn a_watchdog_handoff_names_the_stop_then_the_shell_jobs_then_the_partial_text() {
    let names = |l: &[&str]| l.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    assert_eq!(
        stopped_handoff("agent task stale (1ms)", "half done", &[], &[]),
        "[Agent stopped by the progress watchdog: agent task stale (1ms). The output below is partial.]\n\nhalf done"
    );
    assert_eq!(
        stopped_handoff("m", "p", &names(&["a", "b"]), &names(&["c"])),
        "[Agent stopped by the progress watchdog: m. The output below is partial.]\n[Stopped its background shell jobs: a, b.] [Still stopping its background shell jobs: c.]\n\np"
    );
}

/// A run is stale when it made no progress for the idle budget, unless a keepalive newer than that progress still holds it;
/// a person's approval is never a stall; the wait for the first transport has its own deadline.
#[test]
fn a_run_is_stale_after_the_idle_budget_unless_a_keepalive_or_an_approval_holds_it() {
    let policy = WatchdogPolicy { first_transport_ms: 120_000, first_semantic_ms: 600_000, idle_stale_ms: 1_000 };
    let working = Snapshot { last_progress_at: 10_000, ..Snapshot::default() };
    assert_eq!(stale_report(&working, 10_900, &policy), None);
    assert_eq!(stale_report(&working, 11_001, &policy).as_deref(), Some("agent task stale (1000ms without stream/tool progress)"));
    let kept = Snapshot { last_keepalive_at: 11_000, ..working.clone() };
    assert_eq!(stale_report(&kept, 11_500, &policy), None, "a recent keepalive after the last progress holds it");
    assert!(stale_report(&kept, 13_001, &policy).is_some(), "but only up to three idle budgets past the last progress");
    let asking = Snapshot { awaiting_user: true, ..working };
    assert_eq!(stale_report(&asking, 999_999, &policy), None);
    let connecting = Snapshot { waiting_for_transport: true, model_request_started_at: 1_000, last_progress_at: 1_000, ..Snapshot::default() };
    assert_eq!(stale_report(&connecting, 121_001, &policy).as_deref(), Some("agent first transport stale (120000ms)"));
}

// ---- classification of the text a tool returned -----------------------------------------------------

#[test]
fn a_returned_text_is_an_error_a_zero_match_or_normal_by_its_start_and_tool() {
    use ResultKind::*;
    let kind = classify_result_kind;
    assert_eq!(kind("Error: agent: unknown type \"x\"", "agent"), Error);
    assert_eq!(kind("  error [code 7]: no", "agent"), Error);
    assert_eq!(kind("[ERROR something]", "agent"), Error);
    assert_eq!(kind("Errors happened", "agent"), Normal);
    assert_eq!(kind("(no matches)", "grep"), ZeroMatch);
    assert_eq!(kind("(no files found)", "glob"), ZeroMatch);
    assert_eq!(kind("agents: 0 · tasks: 0", "agent"), Normal);
    // A missing path is a miss, not a failure, for the read-only navigation tools only, and a permission refusal is still an error.
    assert_eq!(kind("Error: ENOENT: no such file", "read"), ZeroMatch);
    assert_eq!(kind("Error: ENOENT: no such file", "bash"), Error);
    assert_eq!(kind("Error: no such file: permission denied", "read"), Error);
}

// ---- the agent tool over a scripted world ------------------------------------------------------------

fn config() -> Value {
    json!({
        "default": "main-preset",
        "presets": [{ "id": "main-preset", "name": "MAIN", "provider": "anthropic", "model": "opus", "effort": "high" }],
        "agents": { "worker": { "provider": "openai", "model": "gpt-5", "effort": "medium" } },
    })
}

fn spawn_scenario(steps: Value) -> Value {
    json!({ "config": config(), "nextTag": "worker-1", "canonical": true, "owner": "lead", "lockOwner": "lead", "tags": {}, "steps": steps })
}

fn host() -> Value {
    json!({
        "agent": { "name": "worker", "defined": true, "disabled": false, "kind": null, "contact": false, "permission": null,
                   "candidates": [{ "provider": "openai", "model": "gpt-5", "effort": "medium" }] },
        "delegation": { "chain": ["lead"], "acting": "lead" },
    })
}

fn lead() -> SpawnContext {
    SpawnContext {
        caller_session_id: Some("lead".into()),
        session_id: None,
        owner_session_id: Some("lead".into()),
        client_host_pid: Some(4242),
        ..SpawnContext::default()
    }
}

fn args(tag: &str) -> Value {
    json!({ "agent": "worker", "prompt": "do it", "tag": tag })
}

/// Starts a spawn on a scripted world and lets it run out; answers the world and the job it made.
async fn spawned(scenario: Value, host: Value, args: Value, respawned: bool) -> (Rig, JobSnapshot) {
    backend();
    let rig = rig(&scenario, Some(&host));
    let context = lead();
    let job = rig
        .spawn
        .start_deferred_spawn_job(&args, "/work", &context, &context, SpawnOptions { respawned, ..SpawnOptions::default() })
        .await
        .expect("the job starts");
    settle().await;
    settle().await;
    let row = rig.shared.board.get(job.task_id(), &Scope::default()).unwrap();
    (rig, row)
}

fn told(rig: &Rig) -> Vec<String> {
    lock(&rig.shared.notices).iter().filter(|n| n["session"] == "lead").map(|n| n["text"].as_str().unwrap().to_owned()).collect()
}

fn logged(rig: &Rig, head: &str) -> usize {
    lock(&rig.shared.log).iter().filter(|e| e == &&json!(head) || e[0] == head).count()
}

/// A spawn runs the worker's turn and the owner is told once that the agent completed, with the agent's identity;
/// the job carries the route it runs on and the status of the board is published at the start and at the end.
#[tokio::test(start_paused = true)]
async fn a_spawn_runs_to_completion_and_tells_its_owner_once() {
    let (rig, row) =
        spawned(spawn_scenario(json!([{ "terminal": { "content": "done" } }, { "return": { "content": "done" } }])), host(), args("scout"), false).await;
    assert_eq!((row.status.as_str(), row.error.clone()), ("completed", None));
    let meta = &row.meta;
    assert_eq!((meta.tag.as_deref(), meta.agent.as_deref(), meta.preset.as_deref()), (Some("scout"), Some("worker"), Some("agent-worker")));
    assert_eq!((meta.provider.as_deref(), meta.model.as_deref(), meta.effort.as_deref()), (Some("openai"), Some("gpt-5"), Some("medium")));
    assert_eq!(result_json(&row)["content"], "done");
    let notices = told(&rig);
    assert!(notices.iter().filter(|t| t.contains("status: completed") && t.contains("tag: scout")).count() >= 1, "{notices:?}");
    assert!(notices.iter().all(|t| !t.contains("failed")), "{notices:?}");
    assert_eq!(logged(&rig, "status"), 3, "published when the job starts, when the worker's row turns running, and once it settled");
    assert_eq!(lock(&rig.shared.log)[0], json!("status"), "the first publication is the job's start");
}

/// A spawn that cannot start fails its job with the reason and the owner is told of that failure.
#[tokio::test(start_paused = true)]
async fn a_spawn_that_cannot_start_fails_its_job_naming_why() {
    let no_agent = |args: &mut Value| {
        args.as_object_mut().unwrap().remove("agent");
    };
    let cases: Vec<(&str, Box<dyn Fn(&mut Value, &mut Value, &mut Value)>, &str)> = vec![
        ("no agent", Box::new(move |a, _, _| no_agent(a)), "agent spawn: agent is required"),
        ("unknown agent", Box::new(|_, h, _| h["agent"]["defined"] = json!(false)), "agent spawn: unknown agent \"worker\""),
        ("turned off", Box::new(|_, h, _| h["agent"]["disabled"] = json!(true)), "agent spawn: agent \"worker\" is turned off"),
        (
            "no prompt",
            Box::new(|a, _, _| {
                a.as_object_mut().unwrap().remove("prompt");
            }),
            "agent: prompt/message/file is required",
        ),
        ("taken tag", Box::new(|_, _, s| s["tags"] = json!({ "scout": "sess_other" })), "agent spawn: tag \"scout\" already exists"),
        ("session creation", Box::new(|_, _, s| s["createThrows"] = json!("provider unavailable")), "provider unavailable"),
    ];
    for (name, change, error) in cases {
        let (mut a, mut h, mut s) = (args("scout"), host(), spawn_scenario(json!([{ "return": { "content": "never" } }])));
        change(&mut a, &mut h, &mut s);
        let (rig, row) = spawned(s, h, a, false).await;
        assert_eq!((row.status.as_str(), row.error.as_deref()), ("failed", Some(error)), "{name}");
        assert_eq!(logged(&rig, "ask"), 0, "{name}: no turn ran");
        let notices = told(&rig);
        assert_eq!(notices.len(), 1, "{name}: {notices:?}");
        assert!(notices[0].contains("<status>failed</status>") && notices[0].contains(error), "{name}: {}", notices[0]);
    }
}

/// A respawn is marked on the job's card, and a host-set skill selection reaches the worker's turn while none is invented.
#[tokio::test(start_paused = true)]
async fn a_respawn_is_marked_and_a_skill_selection_reaches_the_turn_only_when_given() {
    let (_, row) = spawned(spawn_scenario(json!([])), host(), args("scout"), true).await;
    assert!(row.meta.respawned);
    let (rig, _) =
        spawned(spawn_scenario(json!([])), host(), json!({ "agent": "worker", "prompt": "p", "tag": "t", "skillSelection": "use $payload" }), false).await;
    assert_eq!(*lock(&rig.shared.selections), [json!({ "skillSelection": "use $payload" })]);
    let (rig, _) = spawned(spawn_scenario(json!([])), host(), args("t"), false).await;
    assert_eq!(*lock(&rig.shared.selections), [json!({})]);
}

/// A turn the watchdog stopped is a failure of the job: with partial output the owner gets it (marked as partial, with
/// the shell jobs the stop ended), with none (a row of only a dot is none) the owner gets the plain reason.
#[tokio::test(start_paused = true)]
async fn a_stalled_spawn_fails_with_its_partial_output_or_with_the_reason_when_it_has_none() {
    let stale = "agent task stale (600000ms without stream/tool progress)";
    let (rig, row) = spawned(spawn_scenario(json!([{ "say": "half done" }, { "stall": stale }])), host(), args("t"), false).await;
    assert_eq!((row.status.as_str(), row.terminal_reason.as_deref()), ("failed", Some("agent-watchdog-partial")));
    assert_eq!(row.error.as_deref(), Some("stalled: the progress watchdog stopped the turn"));
    let content = result_json(&row)["content"].as_str().unwrap().to_owned();
    assert!(
        content.starts_with(&format!("[Agent stopped by the progress watchdog: {stale}. The output below is partial.]")) && content.ends_with("half done"),
        "{content}"
    );
    assert_eq!(told(&rig).len(), 1);

    let (_, row) = spawned(spawn_scenario(json!([{ "say": "." }, { "stall": stale }])), host(), args("t"), false).await;
    assert_eq!((row.status.as_str(), row.terminal_reason.as_deref()), ("failed", Some("agent-stream-stalled")));
    assert_eq!(row.error.as_deref(), Some("The agent went stale after 10m without new stream/tool progress."));
    let (_, row) = spawned(spawn_scenario(json!([{ "stall": "agent first transport stale (120000ms)" }])), host(), args("t"), false).await;
    assert_eq!(row.error.as_deref(), Some("Agent watchdog stopped the run: no model response in 2m."));
}

/// The shell jobs a stall stopped are named in the partial output the owner reads.
#[tokio::test(start_paused = true)]
async fn a_stalled_spawn_names_the_shell_jobs_its_stop_ended() {
    let mut host = host();
    host["stoppedShellJobs"] = json!({ "stopped": ["mine-a"], "stopping": ["mine-b"] });
    let steps = json!([{ "say": "half" }, { "stall": "agent task stale (600000ms without stream/tool progress)" }]);
    let (_, row) = spawned(spawn_scenario(steps), host, args("t"), false).await;
    let content = result_json(&row)["content"].as_str().unwrap().to_owned();
    assert!(content.contains("[Stopped its background shell jobs: mine-a.] [Still stopping its background shell jobs: mine-b.]"), "{content}");
}

/// A turn that ends abnormally (an empty finish) or throws fails the job with a reason, and the owner is told once.
#[tokio::test(start_paused = true)]
async fn an_abnormal_or_throwing_turn_fails_the_job() {
    let (rig, row) = spawned(spawn_scenario(json!([{ "return": { "content": "", "termination": "empty" } }])), host(), args("t"), false).await;
    assert_eq!(row.status, "failed");
    assert_eq!(row.error.as_deref(), Some("agent 'worker' finished without a final answer (stopReason=none, 1 iterations, 0 tool calls)"));
    assert_eq!(told(&rig).len(), 1);
    let (rig, row) = spawned(spawn_scenario(json!([{ "throw": { "message": "boom" } }])), host(), args("t"), false).await;
    assert_eq!((row.status.as_str(), row.error.as_deref()), ("failed", Some("boom")));
    assert_eq!(told(&rig).len(), 1);
}

/// A job cancelled before its work starts runs nothing and the owner reads the cancellation once.
#[tokio::test(start_paused = true)]
async fn a_job_cancelled_before_it_starts_runs_nothing() {
    let mut scenario = spawn_scenario(json!([{ "return": { "content": "never" } }]));
    scenario["cancel"] = json!("before");
    let (rig, row) = spawned(scenario, host(), args("t"), false).await;
    assert_eq!((row.status.as_str(), row.error.as_deref()), ("cancelled", Some("cancelled early")));
    assert_eq!((logged(&rig, "createChild"), logged(&rig, "ask")), (0, 0));
    let notices = told(&rig);
    assert_eq!(notices.len(), 1);
    assert!(notices[0].contains("<status>cancelled</status>"), "{}", notices[0]);
}

/// A running turn cancelled by its owner reports once, as cancelled, with the output it had produced (header only when none).
#[tokio::test(start_paused = true)]
async fn a_cancelled_running_turn_tells_the_owner_once_with_its_partial_output() {
    let (rig, row) = spawned(
        spawn_scenario(json!([{ "say": "partial work" }, { "cancelTask": "user stop" }, { "return": { "content": "late" } }])),
        host(),
        args("t"),
        false,
    )
    .await;
    assert_eq!(row.status, "cancelled");
    let notices = told(&rig);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].contains("<status>cancelled</status>") && notices[0].contains("partial work"), "{}", notices[0]);
    let (rig, _) = spawned(spawn_scenario(json!([{ "cancelTask": "user stop" }, { "return": { "content": "" } }])), host(), args("t"), false).await;
    let notices = told(&rig);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].contains("<status>cancelled</status>") && !notices[0].contains("<result>"), "{}", notices[0]);
    // With no assistant text of its own, what the cancelled turn still returned stands in for its output.
    let (rig, _) = spawned(spawn_scenario(json!([{ "cancelTask": "user stop" }, { "return": { "content": "returned" } }])), host(), args("t"), false).await;
    let notices = told(&rig);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].contains("<result>\nreturned\n</result>"), "{}", notices[0]);
}

fn send_scenario(surface: &str, busy: bool, steps: Value) -> Value {
    json!({
        "config": config(), "surface": surface, "busy": busy, "tags": { "scout": "sess_w1" }, "steps": steps,
        "session": { "id": "sess_w1", "agent": "worker", "provider": "openai", "model": "gpt-5", "cwd": "/work", "parentSessionId": "lead", "ownerSessionId": "lead", "clientHostPid": 4242 },
    })
}

fn caller() -> Caller {
    Caller { scope: Scope { caller_session_id: Some("lead".into()), host_pid: Some(4242) }, cwd: "/work".into(), ..Caller::default() }
}

/// A send to an idle agent runs a send job whose completion the owner gets; to a busy one it only queues the prompt
/// behind the running turn and says how deep the queue is; a busy agent with no queue to take it runs a job.
#[tokio::test(start_paused = true)]
async fn a_send_to_a_busy_agent_queues_and_to_an_idle_one_runs_a_job() {
    backend();
    let message = json!({ "type": "send", "tag": "scout", "prompt": "follow up" });
    let mut busy = send_scenario("process", true, json!([]));
    busy["pendingDepth"] = json!(2);
    let rig = rig(&busy, None);
    let reply = render(&rig.runtime.handle(&message, &caller()).await, "scout");
    assert_eq!(reply, "agent message queued\ntarget: scout sess_w1\nagent: worker\nqueueDepth: 2");
    assert!(rig.shared.board.list_jobs(&Scope::default()).is_empty());

    let mut full = send_scenario("process", true, json!([{ "return": { "content": "ran" } }]));
    full["noPending"] = json!(true);
    let rig = self::rig(&full, None);
    rig.runtime.handle(&message, &caller()).await;
    settle().await;
    settle().await;
    let jobs = rig.shared.board.list_jobs(&Scope::default());
    assert_eq!((jobs.len(), jobs[0].operation.as_str(), jobs[0].status.as_str()), (1, "send", "completed"));

    let rig = self::rig(&send_scenario("process", false, json!([{ "return": { "content": "followed" } }])), None);
    rig.runtime.handle(&message, &caller()).await;
    settle().await;
    settle().await;
    let jobs = rig.shared.board.list_jobs(&Scope::default());
    assert_eq!((jobs.len(), jobs[0].operation.as_str(), jobs[0].status.as_str()), (1, "send", "completed"));
    assert_eq!(result_json(&jobs[0])["content"], "followed");
    assert!(told(&rig).iter().any(|t| t.contains("followed")));
}

/// An agent its session woke for a completion runs the wake as a send job of its owner: the owner is told the wake's
/// answer, and `agent read` by tag returns it. A closed agent is not woken.
#[tokio::test(start_paused = true)]
async fn a_woken_agent_runs_its_wake_as_a_task_its_owner_hears_and_reads_by_tag() {
    backend();
    let rig = rig(&send_scenario("process", false, json!([{ "return": { "content": "the build passed" } }])), None);
    rig.send.wake_worker("sess_w1", Box::new(())).await.expect("woken");
    settle().await;
    settle().await;
    assert!(told(&rig).iter().any(|t| t.contains("the build passed")), "{:?}", told(&rig));
    let jobs = rig.shared.board.list_jobs(&Scope::default());
    assert_eq!((jobs.len(), jobs[0].operation.as_str(), jobs[0].status.as_str()), (1, "send", "completed"));
    assert_eq!(result_json(&jobs[0])["content"], "the build passed");
    let read = render(&rig.runtime.handle(&json!({ "type": "read", "tag": "scout" }), &caller()).await, "scout");
    assert!(read.contains("the build passed"), "{read}");

    let mut closed = send_scenario("process", false, json!([]));
    closed["session"]["closed"] = json!(true);
    let rig = self::rig(&closed, None);
    assert!(rig.send.wake_worker("sess_w1", Box::new(())).await.is_err());
    assert!(rig.shared.board.list_jobs(&Scope::default()).is_empty());
}

/// A wake whose completions another turn of the worker took ran nothing: its task leaves the board, its owner is told
/// nothing, and its hand-off is let go.
#[tokio::test(start_paused = true)]
async fn a_wake_whose_completions_another_turn_took_leaves_no_task_and_tells_nobody() {
    backend();
    let taken = json!([{ "wakeTaken": "agent session sess_w1 has no completion left for this wake" }]);
    let rig = rig(&send_scenario("process", false, taken), None);
    let handoff = Arc::new(());
    rig.send.wake_worker("sess_w1", Box::new(handoff.clone())).await.expect("woken");
    settle().await;
    settle().await;
    assert!(rig.shared.board.list_jobs(&Scope::default()).is_empty());
    assert!(told(&rig).is_empty(), "{:?}", told(&rig));
    assert_eq!(Arc::strong_count(&handoff), 1, "the job let its hand-off go");
}

/// A wake whose turn had nothing to say is no failure and no report: its task leaves the board and its owner is told nothing,
/// though the shell it was for still runs. One that produced files reports them.
#[tokio::test(start_paused = true)]
async fn a_wake_that_ended_quietly_leaves_no_task_and_tells_nobody() {
    backend();
    let running = mixdog_agent::agent_tool::flow::seams::RunningTask {
        task_id: "task-1".into(),
        surface: "shell".into(),
        label: "npm run dev".into(),
        running_ms: Some(1_000),
    };
    let ended = |content: &str| {
        let result = json!({ "content": content, "termination": "quiet" });
        json!([{ "terminal": result }, { "return": result }])
    };
    let rig = rig(&send_scenario("process", false, ended("")), None);
    rig.shared.running.lock().unwrap().push(running);
    rig.send.wake_worker("sess_w1", Box::new(())).await.expect("woken");
    settle().await;
    settle().await;
    assert!(rig.shared.board.list_jobs(&Scope::default()).is_empty());
    assert!(told(&rig).is_empty(), "{:?}", told(&rig));

    let rig = self::rig(&send_scenario("process", false, ended("out/report.md")), None);
    rig.send.wake_worker("sess_w1", Box::new(())).await.expect("woken");
    settle().await;
    settle().await;
    assert!(told(&rig).iter().any(|t| t.contains("out/report.md")), "{:?}", told(&rig));
}

/// The agent tool answers a bad request as text: an unknown type and a task that is not there.
#[tokio::test(start_paused = true)]
async fn the_agent_tool_answers_a_bad_request_as_an_error_text() {
    backend();
    let rig = rig(&spawn_scenario(json!([])), Some(&host()));
    let answer = |args: Value| {
        let (rig, caller) = (&rig, caller());
        async move { render(&rig.runtime.handle(&args, &caller).await, "") }
    };
    assert_eq!(answer(json!({ "action": "definitely_bad_action" })).await, "Error: agent: unknown action \"definitely_bad_action\"");
    assert_eq!(answer(json!({ "type": "definitely_bad_type" })).await, "Error: agent: unknown action \"definitely_bad_type\"");
    assert_eq!(answer(json!({ "action": "read", "task_id": "task_missing" })).await, "Error: agent read/status: task \"task_missing\" not found");
}

// ---- job views ---------------------------------------------------------------------------------------

/// The roster lists running jobs first, then a counted section of the finished ones (a job with no tag reads `-`); a status
/// card shows a job that has no session yet as spawning, marks a respawned or resumed job with the note that says what
/// context it has, and a lookup that names nothing, or something unknown, answers why.
#[tokio::test(start_paused = true)]
async fn the_roster_and_the_status_cards_read_the_jobs_the_way_the_rules_say() {
    backend();
    let rig = rig(&spawn_scenario(json!([])), Some(&host()));
    let board = &rig.shared.board;
    let add = |id: &str, operation: &str, tag: Option<&str>, meta: JobMeta| {
        board
            .register(NewJob {
                task_id: Some(id.into()),
                label: tag.map(str::to_owned),
                operation: operation.into(),
                owner: JobOwner { caller_session_id: Some("lead".into()), ..JobOwner::default() },
                meta: JobMeta { tag: tag.map(str::to_owned), ..meta },
                ..NewJob::default()
            })
            .unwrap();
    };
    add("task_a", "spawn", Some("jv-done"), JobMeta::default());
    add("task_b", "spawn", None, JobMeta { respawned: true, ..JobMeta::default() });
    add("task_c", "send", None, JobMeta { resumed: true, ..JobMeta::default() });
    add("task_d", "spawn", Some("x"), JobMeta::default());
    for id in ["task_a", "task_b", "task_c"] {
        done(board, id);
    }
    let ask = |args: Value| {
        let (rig, caller) = (&rig, caller());
        async move { render(&rig.runtime.handle(&args, &caller).await, "") }
    };
    assert_eq!(
        ask(json!({ "type": "list" })).await,
        "agents: 0 · tasks: 4\n- task_d  spawn  running  x\n- finished tasks: 3 (latest 3; pass tag=<text> to find one)\n- task_a  spawn  completed  jv-done\n- task_b  spawn  completed  -\n- task_c  send  completed  -"
    );
    let spawning = ask(json!({ "type": "read", "task_id": "task_d" })).await;
    assert_eq!(
        spawning,
        "agent task: task_d\nstatus: running\ntype: spawn\ntarget: x\nworker: running/spawning\nlast_progress: spawning worker session\ndiagnostic: worker session not started yet\nstarted: 2026-03-01 10:00:00Z\nelapsed: 0s (running)\nnotification: on completion"
    );
    let respawned = ask(json!({ "type": "read", "task_id": "task_b" })).await;
    assert!(
        respawned.contains("respawned: true\nnote: previous session reaped — fresh session, no prior context; re-supply anchors if needed\n"),
        "{respawned}"
    );
    let resumed = ask(json!({ "type": "read", "task_id": "task_c" })).await;
    assert!(resumed.contains("resumed: true\nnote: previous session reaped — resumed from its saved transcript, prior context kept\n"), "{resumed}");
    assert_eq!(ask(json!({ "type": "read", "tag": "jv-missing" })).await, "Error: agent read/status: no task found for tag/sessionId \"jv-missing\"");
    assert_eq!(ask(json!({ "type": "read" })).await, "Error: agent read/status: task_id, tag, or sessionId is required");
}

// ---- following the agent's route on a send ------------------------------------------------------------

fn route_scenario(surface: &str, busy: bool, session: Value) -> Value {
    let mut scenario = send_scenario(surface, busy, json!([]));
    scenario["config"]["agents"]["worker"] = json!({ "provider": "xai", "model": "grok", "effort": "high", "fast": true });
    let mut base = json!({ "id": "sess_w1", "agent": "worker", "provider": "openai", "model": "gpt-5", "effort": "medium", "presetName": "AGENT WORKER", "cwd": "/work", "parentSessionId": "lead", "ownerSessionId": "lead" });
    base.as_object_mut().unwrap().extend(session.as_object().unwrap().clone());
    scenario["session"] = base;
    scenario
}

/// Sends `prompt` to the scenario's worker; answers the route calls the send made, in order.
async fn route_calls(scenario: Value, route: Option<Value>) -> Result<Vec<Value>, String> {
    backend();
    let rig = rig(&scenario, None);
    let prepared = Prepared {
        args: json!({ "tag": "scout", "prompt": "follow up" }),
        session: SessionFacts { id: "sess_w1".into(), agent: "worker".into(), cwd: "/work".into(), ..SessionFacts::default() },
        session_id: "sess_w1".into(),
        prompt: Some("follow up".into()),
        route,
    };
    let context = lead();
    rig.send.dispatch_to_existing_session(&prepared, &context, DispatchOptions::default()).await?;
    settle().await;
    Ok(lock(&rig.shared.log).iter().filter(|e| matches!(e[0].as_str(), Some("setRoute" | "updateSessionRoute" | "holdSessionRoute"))).cloned().collect())
}

/// A worker that runs on its agent's configured route follows that route when it is sent to: an idle in-process one takes it
/// in place (flagged when the provider changes), a busy one holds it for its next turn, a canonical one applies it through
/// the surface; a worker already on it, one whose held route already is it, or one started on a preset of its own is left alone.
#[tokio::test(start_paused = true)]
async fn a_send_makes_the_worker_follow_its_agents_configured_route() {
    let want = json!({ "provider": "xai", "model": "grok", "effort": "high", "fast": true });
    let calls = route_calls(route_scenario("process", false, json!({})), None).await.unwrap();
    assert_eq!(calls.len(), 1);
    let call = &calls[0];
    assert_eq!((call[0].clone(), call[1].clone(), call[3].clone()), (json!("updateSessionRoute"), json!("sess_w1"), json!(true)), "{call}");
    for key in ["provider", "model", "effort", "fast"] {
        assert_eq!(call[2][key], want[key], "{key}");
    }

    let calls = route_calls(route_scenario("process", true, json!({})), None).await.unwrap();
    assert_eq!((calls.len(), calls[0][0].clone(), calls[0][2]["model"].clone()), (1, json!("holdSessionRoute"), json!("grok")));

    let calls = route_calls(route_scenario("canonical", false, json!({})), None).await.unwrap();
    assert_eq!((calls.len(), calls[0][0].clone(), calls[0][1]["provider"].clone()), (1, json!("setRoute"), json!("xai")));

    let on_route = json!({ "provider": "xai", "model": "grok", "effort": "high", "fast": true });
    assert!(route_calls(route_scenario("process", false, on_route.clone()), None).await.unwrap().is_empty());
    let stale = route_scenario(
        "process",
        false,
        json!({ "provider": "xai", "model": "grok", "effort": "high", "fast": true, "heldRoute": { "provider": "openai", "model": "gpt-5" } }),
    );
    assert_eq!(route_calls(stale, None).await.unwrap(), [json!(["holdSessionRoute", "sess_w1", null])], "a hold that is obsolete is dropped");
    let held = route_scenario("process", false, json!({ "heldRoute": on_route }));
    assert!(route_calls(held, None).await.unwrap().is_empty(), "a held route that already is the agent's route is left");
    let own_preset = route_scenario("process", false, json!({ "presetName": "MY PRESET" }));
    assert!(route_calls(own_preset, None).await.unwrap().is_empty(), "a worker started on a preset of its own keeps it");
}

/// A follow-up send to a worker currently running on a fallback route keeps that healthy fallback when the agent's
/// configured workflow assignment has not changed, and only switches when the user actually changed the assignment.
#[tokio::test(start_paused = true)]
async fn a_send_keeps_an_active_fallback_when_workflow_assignment_is_unchanged() {
    let active_fallback = json!({ "provider": "anthropic", "model": "sonnet", "effort": "low", "fast": false });
    let mut unchanged = route_scenario(
        "canonical",
        false,
        json!({
            "provider": "anthropic",
            "model": "sonnet",
            "effort": "low",
            "fast": false,
            "routeFallbackSource": { "agent": "worker" },
            "routeFallbacks": [active_fallback.clone()],
            "routeFallbackPrimary": { "provider": "xai", "model": "grok", "effort": "high", "fast": true },
            "routeFallbackIndex": 1,
            "routeFallbackFailures": [{ "provider": "xai", "model": "grok", "kind": "provider_unavailable", "error": "down" }],
        }),
    );
    unchanged["config"]["agents"]["worker"]["fallbacks"] = json!([active_fallback.clone()]);
    assert!(
        route_calls(unchanged, None).await.unwrap().is_empty(),
        "an active fallback for the unchanged configured assignment must not bounce back to the broken primary"
    );

    let mut changed = route_scenario(
        "canonical",
        false,
        json!({
            "provider": "anthropic",
            "model": "sonnet",
            "effort": "low",
            "fast": false,
            "routeFallbackSource": { "agent": "worker" },
            "routeFallbacks": [active_fallback.clone()],
            "routeFallbackPrimary": { "provider": "openai", "model": "gpt-5", "effort": "medium", "fast": false },
            "routeFallbackIndex": 1,
            "routeFallbackFailures": [{ "provider": "openai", "model": "gpt-5", "kind": "provider_unavailable", "error": "down" }],
        }),
    );
    changed["config"]["agents"]["worker"]["fallbacks"] = json!([active_fallback]);
    let calls = route_calls(changed, None).await.unwrap();
    assert_eq!(calls.len(), 1, "a changed workflow assignment still updates the worker route");
    assert_eq!((calls[0][0].clone(), calls[0][1]["provider"].clone(), calls[0][1]["model"].clone()), (json!("setRoute"), json!("xai"), json!("grok")));
}

/// When a worker is running on active fallback F and the user removes F from the same preset (leaving source and
/// primary unchanged), the next follow-up send applies the updated route/chain rather than keeping removed F.
#[tokio::test(start_paused = true)]
async fn a_send_updates_route_when_active_fallback_is_removed_from_the_same_preset() {
    let fallback_f = json!({ "provider": "anthropic", "model": "sonnet", "effort": "low", "fast": false });
    let fallback_g = json!({ "provider": "google", "model": "gemini-pro", "fast": false });

    // Case 1: F is removed from `[F, G]` -> `[G]` on the same preset (`worker-preset`), same primary (`xai/grok`).
    let mut replaced = route_scenario(
        "canonical",
        false,
        json!({
            "provider": "anthropic",
            "model": "sonnet",
            "effort": "low",
            "fast": false,
            "routeFallbackSource": { "preset": "worker-preset" },
            "routeFallbacks": [fallback_f.clone(), fallback_g.clone()],
            "routeFallbackPrimary": { "provider": "xai", "model": "grok", "effort": "high", "fast": true },
            "routeFallbackIndex": 1,
            "routeFallbackFailures": [{ "provider": "xai", "model": "grok", "kind": "provider_unavailable", "error": "down" }],
        }),
    );
    replaced["config"]["presets"] = json!([{
        "id": "worker-preset",
        "name": "WORKER PRESET",
        "provider": "xai",
        "model": "grok",
        "effort": "high",
        "fast": true,
        "fallbacks": [fallback_g.clone()],
    }]);
    replaced["config"]["agents"]["worker"] = json!("worker-preset");
    let calls = route_calls(replaced.clone(), None).await.unwrap();
    assert_eq!(calls.len(), 1, "removing active fallback F from the preset must trigger a route/chain update");
    assert_eq!((calls[0][0].clone(), calls[0][1]["provider"].clone(), calls[0][1]["model"].clone()), (json!("setRoute"), json!("xai"), json!("grok")));
    assert_eq!(calls[0][1]["routeFallbackSource"], json!({ "preset": "worker-preset" }));
    assert_eq!(calls[0][1]["routeFallbacks"], json!([fallback_g]));

    // Case 2: F is removed leaving an empty fallback list `[]`.
    replaced["config"]["presets"][0]["fallbacks"] = json!([]);
    let calls = route_calls(replaced, None).await.unwrap();
    assert_eq!(calls.len(), 1, "clearing fallbacks while on active fallback F must trigger a route/chain update");
    assert_eq!(calls[0][1]["routeFallbacks"], json!([]));
}

/// When a runtime hop records `routeFallbackPrimary` with omitted default `contextTokens`:
/// - an unchanged preset whose `contextTokens` equals the primary's effective/default window keeps the active fallback;
/// - editing the preset to an explicit reduced cap (e.g. 200k default -> 100k) triggers a route update instead of
///   wildcard-matching `None`.
#[tokio::test(start_paused = true)]
async fn a_send_keeps_an_active_fallback_when_primary_omits_default_context_tokens() {
    let active_fallback = json!({ "provider": "anthropic", "model": "sonnet", "effort": "low", "fast": false });
    let mut scenario = route_scenario(
        "canonical",
        false,
        json!({
            "provider": "anthropic",
            "model": "sonnet",
            "effort": "low",
            "fast": false,
            "routeFallbackSource": { "agent": "worker" },
            "routeFallbacks": [active_fallback.clone()],
            "routeFallbackPrimary": { "provider": "xai", "model": "grok", "effort": "high", "fast": true, "contextPercent": 100 },
            "routeFallbackIndex": 1,
            "routeFallbackFailures": [{ "provider": "xai", "model": "grok", "kind": "provider_unavailable", "error": "down" }],
        }),
    );
    scenario["config"]["providers"] = json!({
        "xai": { "models": [{ "id": "grok", "contextWindow": 200000 }] }
    });
    scenario["config"]["agents"]["worker"] = json!({
        "provider": "xai",
        "model": "grok",
        "effort": "high",
        "fast": true,
        "contextPercent": 100,
        "contextTokens": 200000,
        "fallbacks": [active_fallback.clone()],
    });
    assert!(
        route_calls(scenario.clone(), None).await.unwrap().is_empty(),
        "omitted default contextTokens on routeFallbackPrimary must match unchanged 200k default window"
    );

    // Preset carrying only the default `contextTokens` (no `contextPercent`) also matches when default window is 200k.
    scenario["config"]["agents"]["worker"] = json!({
        "provider": "xai",
        "model": "grok",
        "effort": "high",
        "fast": true,
        "contextTokens": 200000,
        "fallbacks": [active_fallback.clone()],
    });
    assert!(
        route_calls(scenario.clone(), None).await.unwrap().is_empty(),
        "preset with default contextTokens alone must match when primary's effective window is 200k"
    );

    // Editing the preset from omitted 200k default -> explicit reduced cap (100k) MUST trigger a route update.
    scenario["config"]["agents"]["worker"] = json!({
        "provider": "xai",
        "model": "grok",
        "effort": "high",
        "fast": true,
        "contextTokens": 100000,
        "fallbacks": [active_fallback.clone()],
    });
    let calls = route_calls(scenario.clone(), None).await.unwrap();
    assert_eq!(calls.len(), 1, "changing omitted default 200k -> explicit reduced 100k must apply the edit");
    assert_eq!(calls[0][1]["contextTokens"], json!(100000));

    // Even when primary's model window is unknown (no selectedContextWindow / no provider model meta),
    // omitted `contextTokens` must NOT wildcard-match an explicit reduced cap.
    let mut unknown_window = scenario.clone();
    unknown_window["config"].as_object_mut().unwrap().shift_remove("providers");
    let calls = route_calls(unknown_window, None).await.unwrap();
    assert_eq!(calls.len(), 1, "unknown window must not wildcard-match omitted contextTokens to 100k");
    assert_eq!(calls[0][1]["contextTokens"], json!(100000));

    // When routeFallbackPrimary recorded `selectedContextWindow: 200000` (omitting default `contextTokens`),
    // 200k matches and 100k triggers an update.
    let mut with_selected = scenario.clone();
    with_selected["config"].as_object_mut().unwrap().shift_remove("providers");
    with_selected["session"]["routeFallbackPrimary"]["selectedContextWindow"] = json!(200000);
    with_selected["config"]["agents"]["worker"]["contextTokens"] = json!(200000);
    assert!(route_calls(with_selected.clone(), None).await.unwrap().is_empty(), "selectedContextWindow 200k matches unchanged 200k");
    with_selected["config"]["agents"]["worker"]["contextTokens"] = json!(100000);
    let calls = route_calls(with_selected, None).await.unwrap();
    assert_eq!(calls.len(), 1, "selectedContextWindow 200k must not match reduced 100k");
    assert_eq!(calls[0][1]["contextTokens"], json!(100000));

    // When routeFallbackPrimary recorded an explicit non-default contextTokens that differs, it is a real change.
    scenario["session"]["routeFallbackPrimary"]["contextTokens"] = json!(100000);
    scenario["config"]["agents"]["worker"]["contextTokens"] = json!(200000);
    let calls = route_calls(scenario, None).await.unwrap();
    assert_eq!(calls.len(), 1, "different explicit contextTokens on primary must trigger route update");
    assert_eq!(calls[0][1]["contextTokens"], json!(200000));
}

/// Clearing an explicit `contextTokens` cap on the agent's assignment (returning to the model's
/// default window) must be detected symmetrically against both an active fallback's recorded
/// `routeFallbackPrimary` and a non-hopped session, applying the cleared route.
#[tokio::test(start_paused = true)]
async fn a_send_updates_route_when_explicit_context_tokens_cap_is_cleared() {
    let active_fallback = json!({ "provider": "anthropic", "model": "sonnet", "effort": "low", "fast": false });
    let mut on_fallback = route_scenario(
        "canonical",
        false,
        json!({
            "provider": "anthropic",
            "model": "sonnet",
            "effort": "low",
            "fast": false,
            "routeFallbackSource": { "agent": "worker" },
            "routeFallbacks": [active_fallback.clone()],
            "routeFallbackPrimary": {
                "provider": "xai",
                "model": "grok",
                "effort": "high",
                "fast": true,
                "contextTokens": 100000,
                "selectedContextWindow": 100000,
            },
            "routeFallbackIndex": 1,
            "routeFallbackFailures": [{ "provider": "xai", "model": "grok", "kind": "provider_unavailable", "error": "down" }],
        }),
    );
    // Updated assignment clears `contextTokens` back to the model's default window.
    on_fallback["config"]["agents"]["worker"] = json!({
        "provider": "xai",
        "model": "grok",
        "effort": "high",
        "fast": true,
        "fallbacks": [active_fallback.clone()],
    });
    let calls = route_calls(on_fallback, None).await.unwrap();
    assert_eq!(calls.len(), 1, "clearing explicit contextTokens on recorded primary must apply updated route");
    assert_eq!((calls[0][0].clone(), calls[0][1]["provider"].clone(), calls[0][1]["model"].clone()), (json!("setRoute"), json!("xai"), json!("grok")));
    assert_eq!(calls[0][1].get("contextTokens"), Some(&Value::Null), "route_to_set must explicitly clear contextTokens");

    // Same symmetry on a non-hopped session carrying an explicit `contextTokens` cap.
    let mut direct = route_scenario(
        "canonical",
        false,
        json!({
            "provider": "xai",
            "model": "grok",
            "effort": "high",
            "fast": true,
            "contextTokens": 100000,
            "selectedContextWindow": 100000,
        }),
    );
    direct["config"]["agents"]["worker"] = json!({
        "provider": "xai",
        "model": "grok",
        "effort": "high",
        "fast": true,
    });
    let calls = route_calls(direct, None).await.unwrap();
    assert_eq!(calls.len(), 1, "clearing explicit contextTokens on a non-hopped session must apply updated route");
    assert_eq!(calls[0][1].get("contextTokens"), Some(&Value::Null), "route_to_set must explicitly clear contextTokens");
}

/// For a catalog-only 200k default model (not in any hardcoded model-name heuristic and absent from
/// `config.providers`), follow-up `send` relies on the authoritative `selectedContextWindow` preserved
/// on `routeFallbackPrimary`: unchanged 200k stays on the active fallback while changing to 100k updates.
#[tokio::test(start_paused = true)]
async fn a_send_matches_catalog_only_200k_default_via_authoritative_selected_context_window() {
    let active_fallback = json!({ "provider": "anthropic", "model": "sonnet", "effort": "low", "fast": false });
    let mut scenario = route_scenario(
        "canonical",
        false,
        json!({
            "provider": "anthropic",
            "model": "sonnet",
            "effort": "low",
            "fast": false,
            "routeFallbackSource": { "agent": "worker" },
            "routeFallbacks": [active_fallback.clone()],
            "routeFallbackPrimary": {
                "provider": "acme-catalog",
                "model": "acme-reasoner-200k",
                "effort": "high",
                "fast": true,
                "selectedContextWindow": 200000,
            },
            "routeFallbackIndex": 1,
            "routeFallbackFailures": [{ "provider": "acme-catalog", "model": "acme-reasoner-200k", "kind": "provider_unavailable", "error": "down" }],
        }),
    );
    scenario["config"].as_object_mut().unwrap().shift_remove("providers");
    scenario["config"]["agents"]["worker"] = json!({
        "provider": "acme-catalog",
        "model": "acme-reasoner-200k",
        "effort": "high",
        "fast": true,
        "contextTokens": 200000,
        "fallbacks": [active_fallback.clone()],
    });
    assert!(
        route_calls(scenario.clone(), None).await.unwrap().is_empty(),
        "catalog-only 200k default model with authoritative selectedContextWindow=200000 must stay on active fallback"
    );

    // Changing to an explicit reduced cap (100k) must detect the change and update.
    scenario["config"]["agents"]["worker"]["contextTokens"] = json!(100000);
    let calls = route_calls(scenario, None).await.unwrap();
    assert_eq!(calls.len(), 1, "changing catalog-only 200k -> 100k must apply the route update");
    assert_eq!(
        (calls[0][0].clone(), calls[0][1]["provider"].clone(), calls[0][1]["model"].clone(), calls[0][1]["contextTokens"].clone()),
        (json!("setRoute"), json!("acme-catalog"), json!("acme-reasoner-200k"), json!(100000))
    );
}

/// Reassigning a workflow agent from preset A to preset B carries B's `routeFallbackSource` and `routeFallbacks`
/// through follow-up send — both when primaries differ and when A and B share the same primary.
#[tokio::test(start_paused = true)]
async fn a_send_carries_new_fallback_source_and_chain_when_workflow_preset_changes() {
    let presets = json!([
        {
            "id": "preset-a",
            "name": "PRESET A",
            "provider": "openai",
            "model": "gpt-5",
            "effort": "medium",
            "fallbacks": [{ "provider": "google", "model": "gemini-pro" }]
        },
        {
            "id": "preset-b",
            "name": "PRESET B",
            "provider": "xai",
            "model": "grok",
            "effort": "high",
            "fast": true,
            "fallbacks": [{ "provider": "anthropic", "model": "claude-sonnet", "effort": "low" }]
        },
        {
            "id": "preset-b-same-primary",
            "name": "PRESET B SAME PRIMARY",
            "provider": "openai",
            "model": "gpt-5",
            "effort": "medium",
            "fallbacks": [{ "provider": "anthropic", "model": "claude-haiku" }]
        }
    ]);

    // Case 1: different primary (preset-a -> preset-b).
    let mut diff_primary = route_scenario(
        "canonical",
        false,
        json!({
            "provider": "openai",
            "model": "gpt-5",
            "effort": "medium",
            "fast": false,
            "routeFallbackSource": { "preset": "preset-a" },
            "routeFallbacks": [{ "provider": "google", "model": "gemini-pro", "fast": false }],
        }),
    );
    diff_primary["config"]["presets"] = presets.clone();
    diff_primary["config"]["agents"]["worker"] = json!("preset-b");
    let calls = route_calls(diff_primary, None).await.unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0][1]["provider"], json!("xai"));
    assert_eq!(calls[0][1]["model"], json!("grok"));
    assert_eq!(calls[0][1]["routeFallbackSource"], json!({ "preset": "preset-b" }));
    assert_eq!(calls[0][1]["routeFallbacks"][0]["provider"], json!("anthropic"));
    assert_eq!(calls[0][1]["routeFallbacks"][0]["model"], json!("claude-sonnet"));

    // Case 2: shared primary (preset-a -> preset-b-same-primary) while worker is on primary or hopped on A's fallback.
    let mut same_primary = route_scenario(
        "canonical",
        false,
        json!({
            "provider": "google",
            "model": "gemini-pro",
            "fast": false,
            "routeFallbackSource": { "preset": "preset-a" },
            "routeFallbacks": [{ "provider": "google", "model": "gemini-pro", "fast": false }],
            "routeFallbackPrimary": { "provider": "openai", "model": "gpt-5", "effort": "medium", "fast": false },
            "routeFallbackIndex": 1,
        }),
    );
    same_primary["config"]["presets"] = presets;
    same_primary["config"]["agents"]["worker"] = json!("preset-b-same-primary");
    let calls = route_calls(same_primary, None).await.unwrap();
    assert_eq!(calls.len(), 1, "reassignment to another preset with the same primary must still update fallback source/chain");
    assert_eq!(calls[0][1]["routeFallbackSource"], json!({ "preset": "preset-b-same-primary" }));
    assert_eq!(calls[0][1]["routeFallbacks"][0]["provider"], json!("anthropic"));
    assert_eq!(calls[0][1]["routeFallbacks"][0]["model"], json!("claude-haiku"));
}

/// A fully pinned spawn (explicit provider + model) registers its job immediately without waiting on a stalled
/// bot-store route lookup; the lookup runs inside the timed 120s preparation task.
#[tokio::test(start_paused = true)]
async fn a_fully_pinned_spawn_registers_immediately_without_waiting_on_store_lookup() {
    backend();
    let scenario = spawn_scenario(json!([{ "return": { "content": "ok" } }]));
    let mut h = host();
    h["agent"]["stallCandidates"] = json!(true);
    let rig = rig(&scenario, Some(&h));
    let pinned = json!({
        "agent": "worker",
        "provider": "openai",
        "model": "gpt-5",
        "prompt": "do it",
        "tag": "pinned",
    });
    let job = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        rig.spawn.start_deferred_spawn_job(&pinned, "/cwd", &lead(), &lead(), mixdog_agent::agent_tool::host::SpawnOptions::default()),
    )
    .await
    .expect("fully pinned spawn must not block job registration on stalled route_candidates")
    .expect("job registered");
    let snap = job.snapshot().expect("job on board");
    assert_eq!((snap.meta.provider.as_deref(), snap.meta.model.as_deref()), (Some("openai"), Some("gpt-5")));

    // Advancing past the 120s preparation deadline times out the stalled lookup inside the background prep task.
    mixdog_rt::time::sleep(std::time::Duration::from_secs(125)).await;
    settle().await;
    let finished = rig.shared.board.get(job.task_id(), &Scope::default()).expect("finished job");
    assert_eq!(finished.status, "failed");
    assert_eq!(finished.error.as_deref(), Some("agent spawn prep timed out before session bind"));
}

/// When session creation binds a fallback route instead of the planned primary, the worker card metadata,
/// bound tag descriptor, and worker row all reflect the bound executable route.
#[tokio::test(start_paused = true)]
async fn a_spawn_worker_card_reflects_the_bound_executable_fallback_route() {
    let mut scenario = spawn_scenario(json!([{ "terminal": { "content": "done" } }, { "return": { "content": "done" } }]));
    scenario["session"] = json!({
        "id": "sess_w1",
        "cwd": "/work",
        "parentSessionId": "lead",
        "ownerSessionId": "lead",
        "provider": "anthropic",
        "model": "sonnet-4",
        "effort": "low",
        "fast": true,
        "routeFallbackPrimary": { "provider": "openai", "model": "gpt-5", "effort": "medium", "fast": false },
        "routeFallbackIndex": 1,
    });
    let (rig, row) = spawned(scenario, host(), args("scout"), false).await;
    assert_eq!(row.status, "completed");
    assert_eq!(
        (row.meta.provider.as_deref(), row.meta.model.as_deref(), row.meta.effort.as_deref(), row.meta.fast),
        (Some("anthropic"), Some("sonnet-4"), Some("low"), Some(true)),
        "job board metadata must reflect the bound executable fallback route"
    );
    let log = lock(&rig.shared.log);
    let bind = log.iter().find(|e| e[0] == "bindTag").expect("bindTag logged");
    assert_eq!(
        (bind[3]["provider"].clone(), bind[3]["model"].clone(), bind[3]["effort"].clone(), bind[3]["fast"].clone()),
        (json!("anthropic"), json!("sonnet-4"), json!("low"), json!(true))
    );
    let upsert = log.iter().find(|e| e[0] == "upsert").expect("upsert logged");
    assert_eq!(
        (upsert[3]["provider"].clone(), upsert[3]["model"].clone(), upsert[3]["effort"].clone(), upsert[3]["fast"].clone()),
        (json!("anthropic"), json!("sonnet-4"), json!("low"), json!(true))
    );
}

/// An explicit model on a send goes through the surface that can change a session's route, and fails where it cannot.
#[tokio::test(start_paused = true)]
async fn an_explicit_model_on_a_send_needs_a_surface_that_can_change_the_route() {
    let route = json!({ "provider": "xai", "model": "grok" });
    let calls = route_calls(route_scenario("canonical", false, json!({})), Some(route.clone())).await.unwrap();
    assert_eq!(calls, [json!(["setRoute", { "provider": "xai", "model": "grok", "presetName": "__direct__" }])]);
    let error = route_calls(route_scenario("process", false, json!({})), Some(route)).await.unwrap_err();
    assert_eq!(error, "agent spawn: this surface cannot change the model of reused session \"sess_w1\"");
}

/// A running worker's turn keeps its model: a reused tag given another one queues the brief and says the model applies
/// from the worker's next turn.
#[tokio::test(start_paused = true)]
async fn an_explicit_model_for_a_running_worker_is_reported_as_its_next_turns() {
    backend();
    let mut scenario = route_scenario("canonical", true, json!({}));
    scenario["enqueueReturns"] = json!({ "queueDepth": 1 });
    let rig = rig(&scenario, None);
    let prepared = Prepared {
        args: json!({ "tag": "scout", "prompt": "follow up" }),
        session: SessionFacts { id: "sess_w1".into(), agent: "worker".into(), cwd: "/work".into(), ..SessionFacts::default() },
        session_id: "sess_w1".into(),
        prompt: Some("follow up".into()),
        route: Some(json!({ "provider": "xai", "model": "grok" })),
    };
    let reply = rig.send.dispatch_to_existing_session(&prepared, &lead(), DispatchOptions::default()).await.unwrap();
    let shown = render(&reply, "scout");
    assert!(shown.contains("note: agent is running on openai/gpt-5; xai/grok applies from its next turn"), "{shown}");
}

/// A send naming a model moves a live worker onto it, as a spawn on its tag does, and says what it runs on; the agent's
/// configured route is not what it follows.
#[tokio::test(start_paused = true)]
async fn a_send_naming_a_model_moves_the_live_worker_onto_it() {
    backend();
    let rig = rig(&route_scenario("canonical", false, json!({})), None);
    let send = json!({ "type": "send", "tag": "scout", "prompt": "follow up", "provider": "anthropic", "model": "claude-x" });
    let reply = render(&rig.runtime.handle(&send, &caller()).await, "scout");
    settle().await;
    let routes: Vec<Value> = lock(&rig.shared.log).iter().filter(|e| e[0] == "setRoute").map(|e| e[1].clone()).collect();
    assert_eq!(routes.len(), 1, "{routes:?}");
    assert_eq!((routes[0]["provider"].clone(), routes[0]["model"].clone()), (json!("anthropic"), json!("claude-x")));
    assert!(reply.contains("note: runs on anthropic/claude-x"), "{reply}");
}

/// A model named for a worker stays its model: a later send naming none does not move it back to the preset it was
/// spawned on.
#[tokio::test(start_paused = true)]
async fn a_send_naming_no_model_keeps_the_model_last_named() {
    backend();
    let mut scenario = route_scenario("canonical", false, json!({ "provider": "xai", "model": "grok", "effort": "high", "fast": true }));
    scenario["setRouteApplies"] = json!(true);
    scenario["steps"] = json!([{ "return": { "content": "one" } }, { "return": { "content": "two" } }]);
    let rig = rig(&scenario, None);
    let named = json!({ "type": "send", "tag": "scout", "prompt": "first", "provider": "anthropic", "model": "claude-x" });
    rig.runtime.handle(&named, &caller()).await;
    settle().await;
    rig.runtime.handle(&json!({ "type": "send", "tag": "scout", "prompt": "second" }), &caller()).await;
    settle().await;
    let routes: Vec<Value> = lock(&rig.shared.log).iter().filter(|e| e[0] == "setRoute").map(|e| e[1]["model"].clone()).collect();
    assert_eq!(routes, [json!("claude-x")], "the unnamed send leaves the named model");
}

/// Effort or Fast alone pins no model: after a send that only turns Fast off, a model the agent is configured on since
/// is the one the worker's next send runs on.
#[tokio::test(start_paused = true)]
async fn a_send_changing_only_fast_keeps_the_worker_following_its_agents_model() {
    backend();
    let mut scenario = route_scenario("canonical", false, json!({ "provider": "xai", "model": "grok", "effort": "high", "fast": true }));
    scenario["setRouteApplies"] = json!(true);
    scenario["steps"] = json!([{ "return": { "content": "one" } }, { "return": { "content": "two" } }]);
    let rig = rig(&scenario, None);
    let first = render(&rig.runtime.handle(&json!({ "type": "send", "tag": "scout", "prompt": "first", "fast": false }), &caller()).await, "scout");
    rig.shared.board.wait_settled(task_of(&first)).await.expect("the first send's task");
    lock(&rig.shared.config)["agents"]["worker"]["model"] = json!("grok-2");
    let second = render(&rig.runtime.handle(&json!({ "type": "send", "tag": "scout", "prompt": "second" }), &caller()).await, "scout");
    let card = render(&rig.runtime.handle(&json!({ "type": "read", "task_id": task_of(&second) }), &caller()).await, "");
    assert!(card.contains("\nmodel: xai/grok-2\n"), "{card}");
}

/// The task id a spawn/send acknowledgement names.
fn task_of(reply: &str) -> &str {
    reply.lines().next().and_then(|line| line.strip_prefix("agent task: ")).unwrap_or_else(|| panic!("an acknowledgement: {reply}"))
}

/// An idle worker sent a brief on another model, which its session holds for the brief's turn: the reply's card names the
/// model that turn runs on before it starts, and the brief's report and notification name it too.
#[tokio::test(start_paused = true)]
async fn a_send_moving_an_idle_worker_shows_and_reports_the_model_its_turn_runs_on() {
    backend();
    let mut scenario = route_scenario("canonical", false, json!({}));
    scenario["afterSetRoute"] = json!({ "pendingRoute": { "provider": "anthropic", "model": "claude-x", "fast": false } });
    scenario["steps"] = json!([{ "return": { "content": "done" } }]);
    let rig = rig(&scenario, None);
    let send = json!({ "type": "send", "tag": "scout", "prompt": "follow up", "provider": "anthropic", "model": "claude-x" });
    let reply = render(&rig.runtime.handle(&send, &caller()).await, "scout");
    assert!(reply.contains("\nnote: runs on anthropic/claude-x\n"), "{reply}");
    let card = render(&rig.runtime.handle(&json!({ "type": "read", "task_id": task_of(&reply) }), &caller()).await, "");
    assert!(card.contains("\nmodel: anthropic/claude-x\n"), "{card}");
    let task = rig.shared.board.wait_settled(task_of(&reply)).await.expect("the send's task");
    assert_eq!((task.meta.provider.as_deref(), task.meta.model.as_deref()), (Some("anthropic"), Some("claude-x")), "the notification's header");
    let Some(TaskResult::Json(result)) = &task.result else { panic!("a result: {:?}", task.result) };
    assert_eq!((result["provider"].clone(), result["model"].clone()), (json!("anthropic"), json!("claude-x")));
}

/// A brief queued behind a running turn with one model, then another named before its turn starts: its task reports the
/// route the turn was admitted with, the later one.
#[tokio::test(start_paused = true)]
async fn a_queued_brief_reports_the_route_its_turn_was_admitted_with() {
    use mixdog_agent::agent_tool::flow::worker_turns::QueuedFollowup;

    backend();
    let probe = Arc::new(Probe::default());
    let clock: Arc<dyn Clock> = Arc::new(TestClock(AtomicI64::new(START)));
    let owner = Arc::new(Owner::default());
    let board = JobBoard::new(clock.clone(), Some(owner.clone()), None);
    let turns = WorkerTurns::new(Arc::new(Source(probe.clone())), Arc::new(Rows(probe.clone())), Arc::new(Names), clock, Arc::new(|| {}));
    let claim = turns.claim("sess_w1", Some(watched(&board, "task_1")));
    let listener = lock(&probe.listener).clone().expect("observed");
    let end = |turn: &str, content: &str| {
        let outcome = TurnOutcome {
            turn_id: turn.into(),
            done: true,
            result: Some(TurnResult { content: content.into(), iterations: 1, ..TurnResult::default() }),
            stalled: false,
            compact_failed: false,
            queued: turn == "turn-1",
            submissions: Vec::new(),
        };
        listener.turn_ending(&outcome);
        listener.turn_settled(outcome);
    };
    listener.turn_started(TurnStart {
        turn_id: "turn-1".into(),
        started_at_ms: START,
        submission_ids: vec![claim.submission_id.clone()],
        ..TurnStart::default()
    });
    let identity = json!({ "tag": "scout", "sessionId": "sess_w1", "agent": "worker", "provider": "xai", "model": "grok-b" });
    let meta = JobMeta {
        tag: Some("scout".into()),
        session_id: Some("sess_w1".into()),
        agent: Some("worker".into()),
        provider: Some("xai".into()),
        model: Some("grok-b".into()),
        ..JobMeta::default()
    };
    turns
        .watch_queued(
            "sess_w1",
            QueuedFollowup {
                board: board.clone(),
                owner: JobOwner { caller_session_id: Some("lead".into()), owner_session_id: Some("lead".into()), host_pid: None },
                hop: 0,
                meta,
                identity: identity.as_object().cloned().unwrap(),
                canonical: true,
                agent: "worker".into(),
                queued_task_id: None,
                lease: None,
                submission: None,
            },
        )
        .commit();
    end("turn-1", "first answer");
    claim.release(FinalStatus::Idle);
    let admitted = json!({ "provider": "anthropic", "model": "claude-c", "effort": "low", "fast": true });
    listener.turn_started(TurnStart {
        turn_id: "turn-2".into(),
        started_at_ms: START + 1000,
        submission_ids: vec!["agent-message-queued".into()],
        route: admitted.as_object().cloned().unwrap(),
    });
    end("turn-2", "queued answer");
    settle().await;
    let task = board.list_jobs(&Scope::default()).into_iter().find(|job| job.task_id != "task_1").expect("the queued brief's task");
    assert_eq!(
        (task.meta.provider.as_deref(), task.meta.model.as_deref(), task.meta.effort.as_deref(), task.meta.fast),
        (Some("anthropic"), Some("claude-c"), Some("low"), Some(true))
    );
    let Some(TaskResult::Json(result)) = &task.result else { panic!("a result: {:?}", task.result) };
    assert_eq!((result["provider"].clone(), result["model"].clone()), (json!("anthropic"), json!("claude-c")));
}

// ---- files and images ---------------------------------------------------------------------------------

/// The file and image parts a call carries go with the prompt as the worker's turn on a spawn and on a send, in order after
/// the text; a send with no part hands the plain prompt.
#[tokio::test(start_paused = true)]
async fn the_files_and_images_of_a_call_reach_the_workers_turn() {
    backend();
    let rig = rig(&spawn_scenario(json!([{ "return": { "content": "ok" } }])), Some(&host()));
    execute_with_parts(&rig, json!({ "type": "spawn", "agent": "worker", "prompt": "do it", "tag": "scout" })).await;
    let turn = asked(&rig);
    let parts = turn.as_array().expect("text and parts");
    assert_eq!(parts.len(), 3);
    assert!(parts[0].to_string().contains("do it"));
    assert_eq!(&parts[1..], &resolved_parts()[..]);

    let rig = self::rig(&send_scenario("process", false, json!([{ "return": { "content": "ok" } }])), None);
    execute_with_parts(&rig, json!({ "type": "send", "tag": "scout", "prompt": "follow up" })).await;
    let turn = asked(&rig);
    assert_eq!(turn.as_array().map(Vec::len), Some(3));
    assert_eq!(&turn.as_array().unwrap()[1..], &resolved_parts()[..]);

    let rig = self::rig(&send_scenario("process", false, json!([{ "return": { "content": "ok" } }])), None);
    rig.runtime.handle(&json!({ "type": "send", "tag": "scout", "prompt": "follow up" }), &caller()).await;
    settle().await;
    assert_eq!(asked(&rig), json!("follow up"));
}

// ---- cancelling an agent and the agents below it -----------------------------------------------------------

/// Cancels the worker's agent tree from inside its turn: the agents below it are `sess_c1` (with `sess_c2` below it) and
/// `sess_c3`. `fail` lists the sessions whose close does not land. Answers the world, and what the cancel returned or threw.
async fn tree_cancelled(fail: &[&str]) -> (Rig, Value) {
    backend();
    let steps = json!([{ "say": "partial review" }, { "cancelTree": "agent session cancelled" }, { "return": { "content": "late" } }]);
    let mut scenario = spawn_scenario(steps);
    scenario["tree"] = json!({
        "children": [{ "id": "sess_c1", "parent": "sess_w1" }, { "id": "sess_c2", "parent": "sess_c1" }, { "id": "sess_c3", "parent": "sess_w1" }],
        "failClose": fail,
    });
    let rig = rig(&scenario, Some(&host()));
    register(&rig.shared.board, "owned", Some("sess_c1"), None, None);
    register(&rig.shared.board, "bound", Some("sess_w1"), None, Some("sess_c1"));
    register(&rig.shared.board, "other", Some("sess_x"), None, None);
    let context = lead();
    rig.spawn.start_deferred_spawn_job(&args("t"), "/work", &context, &context, SpawnOptions::default()).await.unwrap();
    settle().await;
    settle().await;
    let outcome = lock(&rig.shared.tree_cancel).clone();
    (rig, outcome)
}

fn closes(rig: &Rig) -> Vec<String> {
    lock(&rig.shared.log).iter().filter_map(|e| e.as_str()).filter(|e| e.starts_with("close:")).map(str::to_owned).collect()
}

/// Cancelling an agent closes every agent below it, deepest first, after cancelling the jobs they own or run, and cancels
/// with the reason the jobs of strangers are spared; the cancelled job tells its owner once with what it had produced.
#[tokio::test(start_paused = true)]
async fn cancelling_an_agent_tree_closes_every_agent_below_and_spares_strangers_jobs() {
    let (rig, outcome) = tree_cancelled(&[]).await;
    assert_eq!(outcome["threw"], Value::Null);
    let all = closes(&rig);
    for id in ["sess_c1", "sess_c2", "sess_c3", "sess_w1"] {
        assert!(all.contains(&format!("close:{id}:agent session cancelled")), "{id}: {all:?}");
    }
    let position = |entry: &str| all.iter().position(|e| e == entry).unwrap();
    assert!(position("close:sess_c2:agent session cancelled") < position("close:sess_c1:agent session cancelled"), "{all:?}");
    let state = |id: &str| rig.shared.board.get(id, &Scope::default()).map(|j| (j.status, j.error));
    assert_eq!(state("owned"), Some(("cancelled".into(), Some("agent session cancelled".into()))));
    assert_eq!(state("bound"), Some(("cancelled".into(), Some("agent session cancelled".into()))));
    assert_eq!(state("other"), Some(("running".into(), None)));
    let notices = told(&rig);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].contains("<status>cancelled</status>") && notices[0].contains("partial review"), "{}", notices[0]);
}

/// A close that does not land never stops the rest from closing; the cancel then fails naming the one session, or, when
/// several failed, once for all of them with the count.
#[tokio::test(start_paused = true)]
async fn a_close_that_fails_in_a_tree_cancel_still_closes_the_rest_and_is_reported_once() {
    let (rig, outcome) = tree_cancelled(&["sess_c2"]).await;
    assert_eq!(outcome["threw"], "agent session sess_c2 could not be durably closed");
    let all = closes(&rig);
    for id in ["sess_c1", "sess_c3", "sess_w1"] {
        assert!(all.contains(&format!("close:{id}:agent session cancelled")), "{id}: {all:?}");
    }
    let (_, outcome) = tree_cancelled(&["sess_c2", "sess_c3"]).await;
    assert_eq!(
        outcome["threw"],
        "agent tree cancel failed for 2 of 4 sessions: agent session sess_c2 could not be durably closed; agent session sess_c3 could not be durably closed"
    );
    let (rig, outcome) = tree_cancelled(&["sess_w1"]).await;
    assert_eq!(outcome["threw"], "agent session sess_w1 could not be durably closed");
    assert!(closes(&rig).contains(&"close:sess_c2:agent session cancelled".to_owned()), "the agents below closed first");
}

/// A stall with no output tells the owner which background shell jobs its stop ended or is still ending, after the
/// presented stall reason, in the owner's notification as well; when the stop ended none nothing is added.
#[tokio::test(start_paused = true)]
async fn a_stall_with_no_output_names_the_shell_jobs_on_the_error() {
    let stale = "agent task stale (600000ms without stream/tool progress)";
    let reason = "The agent went stale after 10m without new stream/tool progress.";
    let mut with_jobs = host();
    with_jobs["stoppedShellJobs"] = json!({ "stopped": ["mine-a"], "stopping": ["mine-b"] });
    let (rig, row) = spawned(spawn_scenario(json!([{ "stall": stale }])), with_jobs, args("t"), false).await;
    let named = format!("{reason} [Stopped its background shell jobs: mine-a.] [Still stopping its background shell jobs: mine-b.]");
    assert_eq!(row.error.as_deref(), Some(named.as_str()));
    let notices = told(&rig);
    assert!(notices.len() == 1 && notices[0].contains(&format!("<error>{named}</error>")), "{notices:?}");
    let mut none = host();
    none["stoppedShellJobs"] = json!({ "stopped": [], "stopping": [] });
    let (_, row) = spawned(spawn_scenario(json!([{ "stall": stale }])), none.clone(), args("t"), false).await;
    assert_eq!(row.error.as_deref(), Some(reason));
    let (_, row) = spawned(spawn_scenario(json!([{ "say": "half done" }, { "stall": stale }])), none, args("t"), false).await;
    let content = result_json(&row)["content"].as_str().unwrap().to_owned();
    assert!(!content.contains("shell jobs") && content.ends_with("\n\nhalf done"), "{content}");
}

/// Finding 2: a backend "session was closed" failure clarifies that the worker's Mixdog session
/// and tag stay open and pending background work may still wake it.
#[tokio::test(start_paused = true)]
async fn session_closed_turn_failure_notes_that_worker_session_stays_open() {
    let (rig, row) = spawned(spawn_scenario(json!([{ "throw": { "message": "The agent's session was closed." } }])), host(), args("t"), false).await;
    let err = row.error.as_deref().unwrap_or_default();
    assert!(err.contains("The agent's session was closed."), "{err}");
    assert!(err.contains("Mixdog session and tag stay open"), "{err}");
    let notices = told(&rig);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].contains("Mixdog session and tag stay open"), "{}", notices[0]);
}

/// Finding 5: an owner's own close suppresses header-only cancel notifications when the run
/// produced no output, while still delivering partial output when present.
#[tokio::test(start_paused = true)]
async fn owner_close_suppresses_header_only_cancel_notice_but_delivers_partial_output() {
    backend();
    let owner = Arc::new(Owner::default());
    let board = JobBoard::new(Arc::new(TestClock(AtomicI64::new(START))), Some(owner.clone()), None);
    let make = |id: &str| {
        board
            .register(NewJob {
                task_id: Some(id.into()),
                operation: "spawn".into(),
                owner: JobOwner { caller_session_id: Some("lead".into()), owner_session_id: Some("lead".into()), host_pid: None },
                meta: JobMeta { tag: Some(id.into()), session_id: Some(format!("sess_{id}")), ..JobMeta::default() },
                notify_on_cancel: true,
                ..NewJob::default()
            })
            .unwrap();
    };
    make("empty_close");
    board.cancel("empty_close", "cancelled by agent close", CancelNotice::PartialOnly);
    board.settle_cancelled("empty_close", None);
    settle().await;
    assert!(lock(&owner.0).is_empty(), "empty owner-close must not send a header-only notice: {:?}", lock(&owner.0));

    make("partial_close");
    board.cancel("partial_close", "cancelled by agent close", CancelNotice::PartialOnly);
    board.settle_cancelled("partial_close", Some(TaskResult::Json(json!({ "tag": "partial_close", "content": "partial findings" }))));
    settle().await;
    let notices = lock(&owner.0).clone();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].contains("<status>cancelled</status>") && notices[0].contains("partial findings"), "{}", notices[0]);
}

/// Finding 7: a follow-up queued behind a busy worker that runs as its own later unclaimed turn
/// registers on the job board and delivers its completion notification to the owner; if a later
/// claimed turn starts instead (meaning the follow-up was absorbed as steering), no spurious
/// notification is sent.
#[tokio::test(start_paused = true)]
async fn queued_followup_running_as_its_own_later_turn_notifies_owner() {
    use mixdog_agent::agent_tool::flow::worker_turns::QueuedFollowup;

    backend();
    let probe = Arc::new(Probe::default());
    let clock: Arc<dyn Clock> = Arc::new(TestClock(AtomicI64::new(START)));
    let owner = Arc::new(Owner::default());
    let board = JobBoard::new(clock.clone(), Some(owner.clone()), None);
    let turns = WorkerTurns::new(Arc::new(Source(probe.clone())), Arc::new(Rows(probe.clone())), Arc::new(Names), clock, Arc::new(|| {}));

    // Turn 1 is claimed by an initial job.
    let job1 = watched(&board, "task_1");
    let claim1 = turns.claim("sess_w1", Some(job1));
    let listener = lock(&probe.listener).clone().expect("observed");
    let end = |outcome: TurnOutcome| {
        listener.turn_ending(&outcome);
        listener.turn_settled(outcome);
    };
    listener.turn_started(TurnStart {
        turn_id: "turn-1".into(),
        started_at_ms: START,
        submission_ids: vec![claim1.submission_id.clone()],
        ..TurnStart::default()
    });

    // While turn 1 is busy, a follow-up is queued and watched.
    let mut identity = serde_json::Map::new();
    identity.insert("tag".into(), json!("scout"));
    identity.insert("sessionId".into(), json!("sess_w1"));
    identity.insert("agent".into(), json!("worker"));
    let watch = turns.watch_queued(
        "sess_w1",
        QueuedFollowup {
            board: board.clone(),
            owner: JobOwner { caller_session_id: Some("lead".into()), owner_session_id: Some("lead".into()), host_pid: None },
            hop: 0,
            meta: JobMeta { tag: Some("scout".into()), session_id: Some("sess_w1".into()), agent: Some("worker".into()), ..JobMeta::default() },
            identity: identity.clone(),
            canonical: true,
            agent: "worker".into(),
            queued_task_id: None,
            lease: None,
            submission: None,
        },
    );
    watch.commit();

    // Turn 1 finishes without absorbing the follow-up.
    end(TurnOutcome {
        turn_id: "turn-1".into(),
        done: true,
        result: Some(TurnResult { content: "first answer".into(), iterations: 1, ..TurnResult::default() }),
        stalled: false,
        compact_failed: false,
        queued: true,
        submissions: Vec::new(),
    });
    claim1.release(FinalStatus::Idle);

    // Turn 2 drains the queued follow-up as its own unclaimed turn (submission id not in claims).
    listener.turn_started(TurnStart {
        turn_id: "turn-2".into(),
        started_at_ms: START + 1000,
        submission_ids: vec!["agent-message-queued".into()],
        ..TurnStart::default()
    });
    end(TurnOutcome {
        turn_id: "turn-2".into(),
        done: true,
        result: Some(TurnResult { content: "queued follow-up answer".into(), iterations: 1, ..TurnResult::default() }),
        stalled: false,
        compact_failed: false,
        queued: false,
        submissions: Vec::new(),
    });
    settle().await;

    let notices = lock(&owner.0).clone();
    assert_eq!(notices.len(), 1, "queued follow-up turn must notify owner once: {notices:?}");
    assert!(
        notices[0].contains("<status>completed</status>")
            && notices[0].contains("<summary>Agent \"scout\"</summary>")
            && notices[0].contains("queued follow-up answer"),
        "{}",
        notices[0]
    );

    // A queued follow-up absorbed as steering (no unclaimed turn runs before the next claimed turn)
    // does not fire on the next claimed turn.
    let watch2 = turns.watch_queued(
        "sess_w1",
        QueuedFollowup {
            board: board.clone(),
            owner: JobOwner { caller_session_id: Some("lead".into()), owner_session_id: Some("lead".into()), host_pid: None },
            hop: 0,
            meta: JobMeta { tag: Some("scout".into()), session_id: Some("sess_w1".into()), agent: Some("worker".into()), ..JobMeta::default() },
            identity,
            canonical: true,
            agent: "worker".into(),
            queued_task_id: None,
            lease: None,
            submission: None,
        },
    );
    watch2.commit();
    let job3 = watched(&board, "task_3");
    let claim3 = turns.claim("sess_w1", Some(job3));
    listener.turn_started(TurnStart {
        turn_id: "turn-3".into(),
        started_at_ms: START + 2000,
        submission_ids: vec![claim3.submission_id.clone()],
        ..TurnStart::default()
    });
    end(TurnOutcome {
        turn_id: "turn-3".into(),
        done: true,
        result: Some(TurnResult { content: "claimed turn".into(), iterations: 1, ..TurnResult::default() }),
        stalled: false,
        compact_failed: false,
        queued: false,
        submissions: Vec::new(),
    });
    claim3.release(FinalStatus::Idle);
    settle().await;
    assert_eq!(lock(&owner.0).len(), 1, "claimed turn must not trigger stale queued watch: {:?}", lock(&owner.0));
}

/// The sessions told of a finished task, with what each was told.
#[derive(Default)]
struct Heard(Mutex<Vec<(String, String)>>);
#[async_trait]
impl TaskNotifier for Heard {
    async fn finished(&self, owner: &ThreadId, _surface: &str, _task_id: &str, _status: &str, notification: String) -> bool {
        lock(&self.0).push((owner.as_str().to_owned(), notification));
        true
    }
}

/// A follow-up the turn that ran it names by its submission reports that turn's outcome to its owner once: taken as steering
/// by an unclaimed turn (a manual retry, a quota resume), also when its send commits only after that turn settled, or by a
/// drain turn another follow-up started; a session the turn's own notice reaches already is told once. A send still on its
/// way when a turn settles is the later turn's that runs it.
#[tokio::test(start_paused = true)]
async fn a_follow_up_reports_the_turn_that_ran_it_to_its_owner_once() {
    use mixdog_agent::agent_tool::flow::worker_turns::QueuedFollowup;

    backend();
    let probe = Arc::new(Probe::default());
    let clock: Arc<dyn Clock> = Arc::new(TestClock(AtomicI64::new(START)));
    let heard = Arc::new(Heard::default());
    let board = JobBoard::new(clock.clone(), Some(heard.clone()), None);
    let turns = WorkerTurns::new(Arc::new(Source(probe.clone())), Arc::new(Rows(probe.clone())), Arc::new(Names), clock, Arc::new(|| {}));
    let follow_up = |caller: &str, submission: &str| QueuedFollowup {
        board: board.clone(),
        owner: JobOwner { caller_session_id: Some(caller.into()), owner_session_id: Some(caller.into()), host_pid: None },
        hop: 0,
        meta: JobMeta { tag: Some("scout".into()), session_id: Some("sess_w1".into()), agent: Some("worker".into()), ..JobMeta::default() },
        identity: serde_json::Map::from_iter([("tag".to_owned(), json!("scout")), ("sessionId".to_owned(), json!("sess_w1"))]),
        canonical: true,
        agent: "worker".into(),
        queued_task_id: None,
        lease: None,
        submission: Some(submission.into()),
    };
    assert!(turns.observe("sess_w1"));
    let listener = lock(&probe.listener).clone().expect("observed");
    let started = |turn: &str, submission: &str| {
        listener.turn_started(TurnStart { turn_id: turn.into(), started_at_ms: START, submission_ids: vec![submission.into()], ..TurnStart::default() });
    };
    let ended = |turn: &str, content: &str, ran: &[&str], queued: bool| {
        let outcome = TurnOutcome {
            turn_id: turn.into(),
            done: true,
            result: Some(TurnResult { content: content.into(), iterations: 1, ..TurnResult::default() }),
            queued,
            submissions: ran.iter().map(|s| (*s).to_owned()).collect(),
            ..TurnOutcome::default()
        };
        listener.turn_ending(&outcome);
        listener.turn_settled(outcome);
    };
    let told = |session: &str| lock(&heard.0).iter().filter(|(to, _)| to == session).map(|(_, text)| text.clone()).collect::<Vec<_>>();

    // An unclaimed retry turn takes a committed send as steering.
    started("turn-retry", "manual-retry");
    let watch = turns.watch_queued("sess_w1", follow_up("lead", "sub-a"));
    assert!(watch.armed());
    watch.commit();
    ended("turn-retry", "retry answer", &["manual-retry", "sub-a"], false);
    settle().await;
    let lead = told("lead");
    assert_eq!(lead.len(), 1, "the unclaimed turn reports the follow-up it took: {lead:?}");
    assert!(lead[0].contains("<status>completed</status>") && lead[0].contains("retry answer"), "{}", lead[0]);

    // It took one whose send had not returned yet: the report waits for the commit.
    started("turn-late", "quota-resume");
    let late = turns.watch_queued("sess_w1", follow_up("lead", "sub-b"));
    ended("turn-late", "late answer", &["quota-resume", "sub-b"], false);
    settle().await;
    assert_eq!(told("lead").len(), 1, "no report before the send is accepted");
    late.commit();
    settle().await;
    let lead = told("lead");
    assert!(lead.len() == 2 && lead[1].contains("late answer"), "{lead:?}");

    // A send still on its way when an unclaimed turn settles, then a claimed one: each runs as the later turn that reports it.
    for (turn, claimed) in [("turn-unclaimed", false), ("turn-claimed", true)] {
        let claim = claimed.then(|| turns.claim("sess_w1", Some(watched(&board, "task_claimed"))));
        started(turn, claim.as_ref().map_or("quota-resume", |c| c.submission_id.as_str()));
        let flying = turns.watch_queued("sess_w1", follow_up("lead", turn));
        ended(turn, "earlier answer", &[], false);
        if let Some(claim) = claim {
            claim.release(FinalStatus::Idle);
            board.complete("task_claimed", Completion::new("completed"));
        }
        settle().await;
        let before = told("lead").len();
        flying.commit();
        started("turn-after", turn);
        ended("turn-after", "its own answer", &[turn], false);
        settle().await;
        let lead = told("lead");
        assert!(lead.len() == before + 1 && lead[before].contains("its own answer"), "{turn}: {lead:?}");
    }

    // Two follow-ups behind a claimed turn: the drain turn runs the first and takes the second as steering; each owner is told.
    let claim = turns.claim("sess_w1", Some(watched(&board, "task_first")));
    started("turn-first", &claim.submission_id);
    turns.watch_queued("sess_w1", follow_up("lead", "sub-s1")).commit();
    turns.watch_queued("sess_w1", follow_up("other", "sub-s2")).commit();
    ended("turn-first", "first answer", &[], true);
    claim.release(FinalStatus::Idle);
    board.complete("task_first", Completion::new("completed"));
    settle().await;
    let before = told("lead").len();
    started("turn-drain", "sub-s1");
    ended("turn-drain", "drain answer", &["sub-s1", "sub-s2"], false);
    settle().await;
    let (lead, other) = (told("lead"), told("other"));
    assert!(lead.len() == before + 1 && lead[before].contains("drain answer"), "{lead:?}");
    assert!(other.len() == 1 && other[0].contains("drain answer"), "the steered follow-up's owner is told: {other:?}");

    // A claimed turn takes its own owner's send as steering: its own notice only.
    let claim = turns.claim("sess_w1", Some(watched(&board, "task_own")));
    started("turn-own", &claim.submission_id);
    turns.watch_queued("sess_w1", follow_up("lead", "sub-own")).commit();
    ended("turn-own", "own answer", &[claim.submission_id.as_str(), "sub-own"], false);
    claim.release(FinalStatus::Idle);
    board.complete("task_own", Completion::new("completed"));
    settle().await;
    assert_eq!(told("lead").len(), before + 2, "the claimed turn's own notice only: {:?}", told("lead"));
}

// ---- the work that holds its launcher's turn loop -------------------------------------------------------------

fn launched(task: &str, origin: &str, operation: &str) -> LaunchProvenance {
    LaunchProvenance {
        task_id: task.into(),
        kind: WorkKind::AgentTask,
        origin_thread: origin.into(),
        turn_id: None,
        tool_call_id: None,
        parent_task_id: None,
        operation: Some(operation.into()),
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

/// The work holding `thread`'s turn loop.
fn holding(provenance: &WorkProvenanceStore, thread: &str) -> Vec<String> {
    provenance.holding(thread).into_iter().map(|held| held.work.task_id).collect()
}

/// A brief the running worker refuses to queue is no work of its caller's: its queued send is settled cancelled, so neither
/// this process nor a restart that reads it finds it waiting.
#[tokio::test(start_paused = true)]
async fn a_send_the_worker_refuses_to_queue_holds_nothing_of_its_callers_loop() {
    backend();
    let mut scenario = route_scenario("canonical", true, json!({}));
    scenario["enqueueRefuses"] = json!("the worker refused the submission");
    let rig = rig(&scenario, None);
    let provenance = WorkProvenanceStore::in_memory();
    rig.shared.board.set_provenance(provenance.clone());
    let prepared = Prepared {
        args: json!({ "tag": "scout", "prompt": "follow up" }),
        session: SessionFacts { id: "sess_w1".into(), agent: "worker".into(), cwd: "/work".into(), ..SessionFacts::default() },
        session_id: "sess_w1".into(),
        prompt: Some("follow up".into()),
        route: None,
    };
    let caller = SpawnContext { tool_call_id: Some("call_refused".into()), ..lead() };
    let refused = rig.send.dispatch_to_existing_session(&prepared, &caller, DispatchOptions::default()).await.unwrap_err();
    assert_eq!(refused, "the worker refused the submission");
    assert_eq!(provenance.get("queued-send-call_refused").map(|record| record.state), Some(WorkState::Cancelled));
    assert!(holding(&provenance, "lead").is_empty());
}

/// A follow-up queued behind a worker's turn holds its caller's loop while it waits, through the later turn that runs it until
/// that turn's report is on its way; one the running turn took as steering lets go when that turn ends.
#[tokio::test(start_paused = true)]
async fn a_queued_follow_up_holds_its_callers_loop_until_the_turn_that_ran_it_ends() {
    use mixdog_agent::agent_tool::flow::worker_turns::QueuedFollowup;

    backend();
    let probe = Arc::new(Probe::default());
    let clock: Arc<dyn Clock> = Arc::new(TestClock(AtomicI64::new(START)));
    let board = JobBoard::new(clock.clone(), Some(Arc::new(Owner::default())), None);
    let provenance = WorkProvenanceStore::in_memory();
    board.set_provenance(provenance.clone());
    let turns = WorkerTurns::new(Arc::new(Source(probe.clone())), Arc::new(Rows(probe.clone())), Arc::new(Names), clock, Arc::new(|| {}));
    let follow_up = |queued: &str, lease| QueuedFollowup {
        board: board.clone(),
        owner: JobOwner { caller_session_id: Some("lead".into()), owner_session_id: Some("lead".into()), host_pid: None },
        hop: 0,
        meta: JobMeta { tag: Some("scout".into()), session_id: Some("sess_w1".into()), agent: Some("worker".into()), ..JobMeta::default() },
        identity: serde_json::Map::new(),
        canonical: true,
        agent: "worker".into(),
        queued_task_id: Some(queued.into()),
        lease: Some(Arc::new(lease)),
        submission: None,
    };
    let claim = turns.claim("sess_w1", Some(watched(&board, "task_1")));
    let listener = lock(&probe.listener).clone().expect("observed");
    let started = |turn: &str, submission: String| {
        listener.turn_started(TurnStart { turn_id: turn.into(), started_at_ms: START, submission_ids: vec![submission], ..TurnStart::default() });
    };
    let ended = |turn: &str, queued: bool| {
        let outcome = TurnOutcome { turn_id: turn.into(), done: true, queued, ..TurnOutcome::default() };
        listener.turn_ending(&outcome);
        listener.turn_settled(outcome);
    };

    started("turn-1", claim.submission_id.clone());
    let lease = provenance.admit(launched("queued-send-a", "lead", "queued-send")).await.unwrap();
    turns.watch_queued("sess_w1", follow_up("queued-send-a", lease)).commit();
    ended("turn-1", true);
    claim.release(FinalStatus::Idle);
    assert_eq!(holding(&provenance, "lead"), ["queued-send-a"], "the follow-up waits in the worker's queue");
    started("turn-2", "agent-message-queued".into());
    settle().await;
    assert!(holding(&provenance, "lead").contains(&"queued-send-a".to_owned()), "the turn that runs it holds the loop");
    ended("turn-2", false);
    settle().await;
    assert!(holding(&provenance, "lead").is_empty(), "its report was handed on");

    let claim = turns.claim("sess_w1", Some(watched(&board, "task_3")));
    started("turn-3", claim.submission_id.clone());
    let lease = provenance.admit(launched("queued-send-b", "lead", "queued-send")).await.unwrap();
    turns.watch_queued("sess_w1", follow_up("queued-send-b", lease)).commit();
    assert_eq!(holding(&provenance, "lead"), ["queued-send-b"]);
    ended("turn-3", false);
    claim.release(FinalStatus::Idle);
    assert!(holding(&provenance, "lead").is_empty(), "the turn took it as steering and ended");
}

/// A turn already under way when its worker was first observed took a follow-up: it lets go of its caller's loop as that turn ends,
/// and one that still waits behind the turn holds on.
#[tokio::test(start_paused = true)]
async fn a_follow_up_taken_by_a_turn_under_way_before_it_was_observed_lets_go_as_that_turn_ends() {
    use mixdog_agent::agent_tool::flow::worker_turns::QueuedFollowup;

    backend();
    let probe = Arc::new(Probe::default());
    let clock: Arc<dyn Clock> = Arc::new(TestClock(AtomicI64::new(START)));
    let board = JobBoard::new(clock.clone(), Some(Arc::new(Owner::default())), None);
    let provenance = WorkProvenanceStore::in_memory();
    let turns = WorkerTurns::new(Arc::new(Source(probe.clone())), Arc::new(Rows(probe.clone())), Arc::new(Names), clock, Arc::new(|| {}));
    for task in ["taken", "waits"] {
        let follow_up = QueuedFollowup {
            board: board.clone(),
            owner: JobOwner { caller_session_id: Some("lead".into()), ..JobOwner::default() },
            hop: 0,
            meta: JobMeta::default(),
            identity: serde_json::Map::new(),
            canonical: true,
            agent: "worker".into(),
            queued_task_id: Some(task.into()),
            lease: Some(Arc::new(provenance.admit(launched(task, "lead", "queued-send")).await.unwrap())),
            submission: Some(format!("sub-{task}")),
        };
        turns.watch_queued("sess_w1", follow_up).commit();
    }
    let listener = lock(&probe.listener).clone().expect("observed");
    let outcome = TurnOutcome { turn_id: "turn-1".into(), done: true, queued: true, submissions: vec!["sub-taken".into()], ..TurnOutcome::default() };
    listener.turn_ending(&outcome);
    listener.turn_settled(outcome);
    assert_eq!(holding(&provenance, "lead"), ["waits"]);
    assert_eq!(provenance.get("taken").map(|send| (send.state, send.settled_at_ms)), Some((WorkState::Admitted, None)), "its record stays as it was");
}

/// A job's run holds its launcher's loop until the run itself exits, whatever became of its row: cancelled with nobody told
/// and pruned off the board meanwhile, it holds the loop while it goes on.
#[tokio::test(start_paused = true)]
async fn a_silently_cancelled_job_pruned_off_the_board_holds_its_loop_until_its_run_exits() {
    backend();
    let board = JobBoard::new(Arc::new(TestClock(AtomicI64::new(START))), None, None);
    let provenance = WorkProvenanceStore::in_memory();
    board.set_provenance(provenance.clone());
    let (exit, exited) = tokio::sync::oneshot::channel::<()>();
    let job = NewJob {
        label: Some("quiet".into()),
        operation: "spawn".into(),
        owner: JobOwner { caller_session_id: Some("lead".into()), ..JobOwner::default() },
        ..NewJob::default()
    };
    let id = board
        .start(job, |_| async move {
            let _ = exited.await;
            Ok(None)
        })
        .unwrap();
    board.lease_run(&id, provenance.admit(launched(&id, "lead", "spawn")).await.unwrap());
    board.cancel(&id, "stopped", CancelNotice::Never);
    board.cleanup_jobs(&Scope::default(), true);
    assert!(board.get(&id, &Scope::default()).is_none(), "pruned");
    assert_eq!(holding(&provenance, "lead"), [id.clone()], "its run goes on");
    exit.send(()).unwrap();
    settle().await;
    assert!(holding(&provenance, "lead").is_empty(), "its run exited");
}
