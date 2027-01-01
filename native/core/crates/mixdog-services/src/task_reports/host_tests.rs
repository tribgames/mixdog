//! `TaskReportHost` over scripted stores: the staged pending-work read, the report a payload
//! becomes, the files of a turn, the watch records, the bot-owned work registry, and a send's
//! follow to its one final report.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_api::work_provenance::{LaunchProvenance, WorkKind, WorkProvenance, WorkState};
use mixdog_store::work_provenance::WorkProvenanceStore;
use mixdog_tools::exec::{ExecConfig, ExecRuntime, ExtSyntax, FixedShell, IoLanes, OsPromptElevation, TaskNotifier, WakeHub};
use serde_json::{Value, json};

use super::chain::{AgentTask, Owed};
use super::follow::{FINAL_POLL, FINAL_SETTLE, RuntimeView, SessionRecord};
use super::host::{AgentRegistry, BotWork, HomeQueue, InFlight, LiveWatches, OwnReportError, SessionStore, TaskReportHost, TurnArtifacts};
use super::rearm::{RearmHost, rearm_task_watch};
use super::rows::ChainRows;
use super::rows_tests::{Log, answer, background_result};
use super::send::{Origin, Submission, TaskSends, TurnEnd, TurnSubmit};
use crate::bots::delivery::env::SleepRetry;
use crate::bots::delivery::home::TaskReport;

/// The bot home: its queued reports and its stored watches. A report that ends a send is queued only while that send's
/// watch is stored and consumes it in the same step; every watch a step drops ends its follow (the queue's `WatchEnds`).
#[derive(Default)]
struct Home {
    reports: Mutex<Vec<(String, TaskReport)>>,
    fail: bool,
    fail_count: Mutex<usize>,
    delivered: tokio::sync::Notify,
    disowned: Mutex<Vec<String>>,
    stored: Mutex<Vec<Value>>,
    live: Mutex<Option<Arc<LiveWatches>>>,
}

impl Home {
    fn with_watches(run_ids: &[&str]) -> Self {
        Self { stored: Mutex::new(run_ids.iter().map(|id| json!({"runId": id})).collect()), ..Self::default() }
    }

    fn take_watch(&self, run_id: &str) -> bool {
        let mut stored = self.stored.lock().unwrap();
        let Some(at) = stored.iter().position(|watch| watch["runId"] == run_id) else { return false };
        stored.remove(at);
        true
    }

    fn watch_dropped(&self, run_id: &str) {
        let live = self.live.lock().unwrap().clone();
        if let Some(live) = live {
            live.ended(run_id);
        }
    }
}

#[async_trait]
impl HomeQueue for Home {
    async fn enqueue_task(&self, agent_id: &str, report: &TaskReport) -> Result<bool, String> {
        if self.fail {
            return Err("home unavailable".into());
        }
        {
            let mut failures = self.fail_count.lock().unwrap();
            if *failures > 0 {
                *failures -= 1;
                return Err("home unavailable".into());
            }
        }
        let ends = !report.watch_id.is_empty();
        if ends && !self.take_watch(&report.watch_id) {
            return Ok(false);
        }
        self.reports.lock().unwrap().push((agent_id.to_owned(), report.clone()));
        if ends {
            self.watch_dropped(&report.watch_id);
        }
        self.delivered.notify_one();
        Ok(true)
    }
    async fn disown(&self, run_id: &str) -> Result<(), String> {
        self.disowned.lock().unwrap().push(run_id.to_owned());
        Ok(())
    }
    async fn watches(&self) -> Result<Vec<Value>, String> {
        Ok(self.stored.lock().unwrap().clone())
    }
    async fn owned(&self) -> Result<Vec<Value>, String> {
        Ok(vec![json!({"runId": "o1"})])
    }
    async fn watch(&self, watch: Value) -> Result<(), crate::bots::delivery::queue::WatchError> {
        self.stored.lock().unwrap().push(watch);
        Ok(())
    }
    async fn unwatch(&self, run_id: &str) -> Result<(), String> {
        if self.take_watch(run_id) {
            self.watch_dropped(run_id);
        }
        Ok(())
    }
    async fn own(&self, _: Value) -> Result<(), String> {
        Ok(())
    }
    async fn disown_all(&self, _: Vec<String>) -> Result<(), String> {
        Ok(())
    }
    async fn follow(&self, run_id: &str, submission_id: &str) -> Result<(), String> {
        if let Some(watch) = self.stored.lock().unwrap().iter_mut().find(|watch| watch["runId"] == run_id) {
            watch["follows"] = json!(submission_id);
        }
        Ok(())
    }
}

/// The reads of session `known`'s messages: how many, one held back (by its number) until the test lets it go, and how many of
/// the coming ones fail, of the messages and of a turn's files.
#[derive(Default)]
struct Reads {
    count: AtomicUsize,
    held: AtomicUsize,
    reached: tokio::sync::Notify,
    go: tokio::sync::Notify,
    failing: AtomicUsize,
    files_failing: AtomicUsize,
}

/// Takes one of the failures `left`.
fn fails(left: &AtomicUsize) -> bool {
    left.try_update(Ordering::SeqCst, Ordering::SeqCst, |left| left.checked_sub(1)).is_ok()
}

#[derive(Default)]
struct Sessions {
    artifacts: Mutex<Option<Result<TurnArtifacts, String>>>,
    runtime: Mutex<Option<Arc<dyn RuntimeView>>>,
    /// The stored messages of session `known`, when a test scripts them.
    messages: Arc<Mutex<Option<Vec<Value>>>>,
    reads: Arc<Reads>,
    taken: bool,
}

#[async_trait]
impl SessionStore for Sessions {
    async fn read_chain(&self, session_id: &str, rows: &mut ChainRows) -> Result<SessionRecord, String> {
        if session_id != "known" {
            return Ok(SessionRecord::Gone);
        }
        if self.reads.count.fetch_add(1, Ordering::SeqCst) + 1 == self.reads.held.load(Ordering::SeqCst) {
            self.reads.reached.notify_one();
            self.reads.go.notified().await;
        }
        if fails(&self.reads.failing) {
            return Err("database is locked".into());
        }
        Log::of(self.messages.lock().unwrap().as_deref().unwrap_or(&[])).update(rows);
        Ok(SessionRecord::Read)
    }
    async fn materialize(&self, _session_id: &str) -> Result<Option<Arc<dyn RuntimeView>>, String> {
        self.runtime.lock().unwrap().clone().map(Some).ok_or_else(|| "can never load".into())
    }
    async fn queued_submission_ids(&self, _session_id: &str) -> Vec<String> {
        vec!["s1".into()]
    }
    async fn notify_completion(&self, _session_id: &str, _text: &str, _meta: &Value) -> bool {
        self.taken
    }
    async fn turn_artifacts(&self, _session_id: &str, _run_id: &str) -> Result<TurnArtifacts, String> {
        if fails(&self.reads.files_failing) {
            return Err("database is locked".into());
        }
        self.artifacts.lock().unwrap().clone().unwrap_or_else(|| Ok(TurnArtifacts::default()))
    }
}

#[derive(Default)]
struct Agents {
    in_flight: InFlight,
    owners: HashSet<String>,
    tasks: Vec<AgentTask>,
    shells: Mutex<HashSet<String>>,
    /// The launch book whose shell leases hold the session, read instead of `shells`.
    provenance: Option<Arc<dyn WorkProvenance>>,
    owed: Mutex<Vec<Owed>>,
    pool: Vec<Value>,
    owed_reads: AtomicUsize,
    pool_reads: AtomicUsize,
    settled: AtomicUsize,
}

#[async_trait]
impl AgentRegistry for Agents {
    async fn owed_results(&self, _session_id: &str) -> Vec<Owed> {
        self.owed_reads.fetch_add(1, Ordering::SeqCst);
        self.owed.lock().unwrap().clone()
    }
    fn in_flight(&self) -> InFlight {
        self.in_flight.clone()
    }
    fn agent_task_owners(&self) -> HashSet<String> {
        self.owners.clone()
    }
    fn agent_tasks(&self) -> Vec<AgentTask> {
        self.tasks.clone()
    }
    fn shell_holds(&self, session_id: &str) -> HashSet<String> {
        match &self.provenance {
            Some(provenance) => provenance.holding(session_id).into_iter().map(|held| held.work.task_id).collect(),
            None => self.shells.lock().unwrap().clone(),
        }
    }
    fn launched_by(&self, task_id: &str) -> Option<Option<String>> {
        self.provenance.as_ref()?.get(task_id).map(|work| work.parent_task_id)
    }
    async fn stored_workers(&self, _running: &HashSet<String>) -> Vec<Value> {
        self.pool_reads.fetch_add(1, Ordering::SeqCst);
        self.pool.clone()
    }
    async fn settle_restart_failures(&self) -> Result<(), String> {
        self.settled.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

fn host(home: Arc<Home>, sessions: Sessions, agents: Arc<Agents>) -> (Arc<TaskReportHost>, Arc<BotWork>, Arc<Mutex<Vec<String>>>) {
    let changes: Arc<Mutex<Vec<String>>> = Arc::default();
    let sink = Arc::clone(&changes);
    let bot_work = Arc::new(BotWork::new(Arc::new(move |session| sink.lock().unwrap().push(session.to_owned()))));
    let live = Arc::new(LiveWatches::default());
    *home.live.lock().unwrap() = Some(Arc::clone(&live));
    (TaskReportHost::with_live(home, Arc::new(sessions), agents, Arc::clone(&bot_work), Arc::new(SleepRetry), live), bot_work, changes)
}

#[tokio::test]
async fn deliver_queues_the_report_the_payload_names_and_surfaces_a_failure() {
    let home = Arc::new(Home::with_watches(&["w1"]));
    let (h, ..) = host(Arc::clone(&home), Sessions::default(), Arc::default());
    let payload = json!({
        "runId": "task-1_a1_end", "taskSessionId": "task-1", "title": "T", "status": "completed", "text": "answer", "target": "session",
        "hop": 2, "watchId": "w1", "from": "room:x", "files": [{"path": "a"}], "omitted": 3,
    });
    assert!(h.deliver("agent-1", payload.clone()).await.unwrap());
    assert!(!h.deliver("agent-1", payload).await.unwrap(), "the report consumed its watch");
    let (agent, report) = home.reports.lock().unwrap()[0].clone();
    assert_eq!(agent, "agent-1");
    assert_eq!(
        (report.run_id.as_str(), report.task_session_id.as_str(), report.status.as_str(), report.text.as_str()),
        ("task-1_a1_end", "task-1", "completed", "answer")
    );
    assert_eq!((report.target.as_deref(), report.hop, report.omitted, report.watch_id.as_str()), (Some("session"), 2.0, 3.0, "w1"));
    assert_eq!((report.files.len(), report.from.as_str()), (1, "room:x"));

    let (h, ..) = host(Arc::new(Home { fail: true, ..Home::default() }), Sessions::default(), Arc::default());
    assert_eq!(h.deliver("agent-1", json!({"runId": "r"})).await.unwrap_err(), "home unavailable");
}

struct SignalRuntime {
    busy: Mutex<bool>,
    /// The approval the session waits on.
    approval: Mutex<Option<String>>,
    tx: Mutex<Vec<tokio::sync::mpsc::UnboundedSender<()>>>,
}

impl SignalRuntime {
    fn notify(&self) {
        for tx in self.tx.lock().unwrap().iter() {
            let _ = tx.send(());
        }
    }
    /// Every subscription let go.
    fn is_closed(&self) -> bool {
        let subscribed = self.tx.lock().unwrap();
        !subscribed.is_empty() && subscribed.iter().all(tokio::sync::mpsc::UnboundedSender::is_closed)
    }
}

impl RuntimeView for SignalRuntime {
    fn busy(&self) -> bool {
        *self.busy.lock().unwrap()
    }
    fn queued_ids(&self) -> Vec<String> {
        Vec::new()
    }
    fn tool_approval_id(&self) -> Option<String> {
        self.approval.lock().unwrap().clone()
    }
    fn subscribe(&self) -> tokio::sync::mpsc::UnboundedReceiver<()> {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        self.tx.lock().unwrap().push(tx);
        rx
    }
}

fn mixy() -> Origin {
    Origin {
        agent_id: "mixy".into(),
        session_id: "sess_home_mixy".into(),
        title: "Fix it".into(),
        notify: true,
        target_session: false,
        text_only: false,
        envelope_name: None,
        agent_name: "Mixy".into(),
        hop: 0,
        bot_chain: Vec::new(),
        run: None,
    }
}

#[tokio::test(start_paused = true)]
async fn a_runtime_notification_that_finishes_a_send_delivers_with_retries_and_releases_the_runtime() {
    let rig = SendRig::new(Duration::ZERO);
    let (home, runtime, bot_work) = (Arc::clone(&rig.home), Arc::clone(&rig.runtime), Arc::clone(&rig.bot_work));
    *home.fail_count.lock().unwrap() = 1;
    rig.send("r1").await.send(completed("all done")).unwrap();
    mixdog_rt::time::sleep(Duration::from_millis(1)).await;
    assert!(home.reports.lock().unwrap().is_empty(), "held while busy");
    assert!(!runtime.is_closed(), "still subscribed while waiting");

    rig.idle();
    mixdog_rt::time::sleep(Duration::from_millis(1)).await;
    assert!(home.reports.lock().unwrap().is_empty(), "first try failed and awaits retry delay");
    assert!(!runtime.is_closed(), "still watched until the report is had");
    assert!(!bot_work.by_session().is_empty(), "the work is the agent's until the report is had");

    mixdog_rt::time::timeout(Duration::from_secs(1), async {
        loop {
            if !home.reports.lock().unwrap().is_empty() {
                break;
            }
            home.delivered.notified().await;
        }
    })
    .await
    .expect("retried report is delivered");
    mixdog_rt::time::sleep(Duration::from_millis(1)).await;
    {
        let reports = home.reports.lock().unwrap();
        assert_eq!(reports.len(), 1);
        let (agent, report) = &reports[0];
        assert_eq!(
            (agent.as_str(), report.run_id.as_str(), report.task_session_id.as_str(), report.status.as_str(), report.text.as_str(), report.watch_id.as_str()),
            ("mixy", "known_r1_end", "known", "completed", "all done", "r1")
        );
    }
    assert!(runtime.is_closed(), "unwatched once the report is had");
    assert!(bot_work.by_session().is_empty(), "the work ends with its report");
    runtime.notify();
    mixdog_rt::time::sleep(Duration::from_secs(20)).await;
    assert_eq!(home.reports.lock().unwrap().len(), 1, "no duplicate delivery");

    drop(rig);
    assert_eq!(Arc::strong_count(&runtime), 1, "completed send releases the session runtime");
}

/// The run a send was made in reaches its report from this process and, off the stored watch, from the next one.
#[tokio::test(start_paused = true)]
async fn a_runs_send_names_the_run_in_its_report_also_after_a_restart() {
    let run = crate::bots::live::UnattendedRun { kind: crate::bots::RoutineKind::Webhook, name: "hook".into() };
    let reported = |rig: &SendRig| rig.home.reports.lock().unwrap().iter().map(|(_, report)| report.run.clone()).collect::<Vec<_>>();
    let rig = SendRig::new(Duration::ZERO);
    rig.idle();
    rig.send_from("r1", &Origin { run: Some(run.clone()), ..mixy() }).await.send(completed("all done")).unwrap();
    rig.pass(Duration::from_secs(60)).await;
    assert_eq!(reported(&rig), [Some(run.clone())]);

    let next = SendRig::new(Duration::ZERO);
    next.store(json!([prompt("r1"), answer("all done")]));
    next.idle();
    let watch = json!({
        "runId": "r1", "agentId": "mixy", "homeSessionId": "sess_home_mixy", "taskSessionId": "known", "title": "Fix it", "owner": "last", "at": 1,
        "run": { "kind": "webhook", "name": "hook" }
    });
    next.home.stored.lock().unwrap().push(watch.clone());
    rearm_task_watch(next.host.clone(), &watch, false).await;
    next.pass(Duration::from_secs(60)).await;
    assert_eq!(reported(&next), [Some(run)]);
}

/// Turns the test ends by hand, by submission id, and the submission that took one instead of its own (a room's turn).
#[derive(Default)]
struct Turns(Mutex<HashMap<String, tokio::sync::oneshot::Receiver<TurnEnd>>>, Mutex<HashMap<String, String>>);

#[async_trait]
impl TurnSubmit for Turns {
    async fn submit(&self, _: &str, _: Value, id: &str, submission: Submission) -> Result<Option<tokio::sync::oneshot::Receiver<TurnEnd>>, String> {
        let turn = self.1.lock().unwrap().get(id).cloned();
        if let (Some(turn), Some(follow)) = (turn, submission.follow) {
            follow(turn).await?;
        }
        Ok(self.0.lock().unwrap().remove(id))
    }
}

/// Sends from Mixy's chat into task session `known`, whose stored messages, shell jobs and runtime the test scripts.
struct SendRig {
    home: Arc<Home>,
    agents: Arc<Agents>,
    runtime: Arc<SignalRuntime>,
    messages: Arc<Mutex<Option<Vec<Value>>>>,
    reads: Arc<Reads>,
    host: Arc<TaskReportHost>,
    bot_work: Arc<BotWork>,
    turns: Arc<Turns>,
    sends: Arc<TaskSends>,
}

impl SendRig {
    fn new(settle: Duration) -> Self {
        Self::over(settle, Agents::default())
    }

    fn over(settle: Duration, agents: Agents) -> Self {
        mixdog_rt::testing::tokens();
        let runtime = Arc::new(SignalRuntime { busy: Mutex::new(true), approval: Mutex::default(), tx: Mutex::default() });
        let messages: Arc<Mutex<Option<Vec<Value>>>> = Arc::default();
        let reads: Arc<Reads> = Arc::default();
        let sessions = Sessions {
            runtime: Mutex::new(Some(runtime.clone() as Arc<dyn RuntimeView>)),
            messages: Arc::clone(&messages),
            reads: Arc::clone(&reads),
            ..Sessions::default()
        };
        let (home, agents) = (Arc::new(Home::default()), Arc::new(agents));
        let (host, bot_work, _) = host(Arc::clone(&home), sessions, Arc::clone(&agents));
        let turns = Arc::new(Turns::default());
        let submit: Arc<dyn TurnSubmit> = turns.clone();
        let sends = TaskSends::with_timing(Arc::clone(&host), submit, "proc".into(), Arc::new(|| 1), settle, FINAL_POLL, vec![Duration::from_millis(50)]);
        Self { home, agents, runtime, messages, reads, host, bot_work, turns, sends }
    }

    /// Sends `id`; the turn it starts ends when the returned sender says how.
    async fn send(&self, id: &str) -> tokio::sync::oneshot::Sender<TurnEnd> {
        self.send_from(id, &mixy()).await
    }

    async fn send_from(&self, id: &str, origin: &Origin) -> tokio::sync::oneshot::Sender<TurnEnd> {
        let (end, ended) = tokio::sync::oneshot::channel();
        self.turns.0.lock().unwrap().insert(id.to_owned(), ended);
        let answer = self.sends.send_as("known", &json!("do it"), origin, id, None).await.unwrap();
        assert_eq!(answer["reportsBack"], json!(true));
        end
    }

    /// Re-attaches the watch of send `r1`, as the last process left it stored.
    async fn reattach(&self) {
        let watch = json!({
            "runId": "r1", "agentId": "mixy", "homeSessionId": "sess_home_mixy", "taskSessionId": "known", "title": "Fix it", "owner": "last", "at": 1
        });
        self.home.stored.lock().unwrap().push(watch.clone());
        rearm_task_watch(self.host.clone(), &watch, false).await;
    }

    fn store(&self, messages: Value) {
        *self.messages.lock().unwrap() = Some(messages.as_array().unwrap().clone());
    }

    fn append(&self, rows: Value) {
        self.messages.lock().unwrap().get_or_insert_with(Vec::new).extend(rows.as_array().unwrap().iter().cloned());
    }

    fn hold(&self, shells: &[&str]) {
        *self.agents.shells.lock().unwrap() = shells.iter().map(|id| (*id).to_owned()).collect();
    }

    fn idle(&self) {
        *self.runtime.busy.lock().unwrap() = false;
        self.runtime.notify();
    }

    /// `(send, text)` of every report queued.
    fn reports(&self) -> Vec<(String, String)> {
        self.home.reports.lock().unwrap().iter().map(|(_, report)| (report.watch_id.clone(), report.text.clone())).collect()
    }

    /// `time` of paused time, the runtime signalling a change every poll.
    async fn pass(&self, time: Duration) {
        let mut left = time;
        while !left.is_zero() {
            let step = left.min(FINAL_POLL);
            mixdog_rt::time::sleep(step).await;
            self.runtime.notify();
            for _ in 0..20 {
                tokio::task::yield_now().await;
            }
            left -= step;
        }
    }
}

/// Turn `id`'s prompt row as the session stores it: named by its submission.
fn prompt(id: &str) -> Value {
    json!({"content": "do it", "meta": {"transcript": {"checkpointId": id}}, "role": "user"})
}

/// A shell call `call` whose job `job` went to the background.
fn background_shell(call: &str, job: &str, command: &str) -> [Value; 2] {
    [
        json!({"content": "", "role": "assistant", "toolCalls": [{"arguments": {"command": command, "background": true}, "id": call, "name": "shell"}]}),
        background_result(call, job),
    ]
}

/// The prompt row of the turn execution `id` wakes, as `batch_row` stores it (no checkpoint).
fn wake(id: &str, status: &str) -> Value {
    json!({
        "role": "user", "content": format!("shell task {status}"),
        "meta": {
            "transcript": {"messageId": format!("msg_wake_{id}"), "consumedExecutionIds": [id]},
            "source": "task-notification",
            "execution": {"surface": "shell", "id": id, "status": status}
        }
    })
}

/// The end row of a woken turn, stamped with its review's checkpoint.
fn wake_answer(text: &str) -> Value {
    let transcript = json!({"messageId": "msg_end", "at": 90, "checkpointId": "wake-item", "completion": {"status": "done"}});
    json!({"content": text, "meta": {"transcript": transcript}, "role": "assistant"})
}

/// The turn job `job`'s completion wakes, answering `verdict`.
fn completion_turn(job: &str, verdict: &str) -> Value {
    json!([wake(job, "completed"), wake_answer(verdict)])
}

fn completed(text: &str) -> TurnEnd {
    TurnEnd { status: "completed".into(), text: text.into() }
}

/// #681: a send whose turn ends with a job still running in the background delivers no answer of that turn, however long the
/// job runs, and stays the agent's work, its watch stored; the turn the job's completion wakes answers, and that verdict goes
/// out once.
#[tokio::test(start_paused = true)]
async fn a_turn_that_leaves_its_build_running_reports_nothing_until_the_build_s_verdict_once() {
    let rig = SendRig::new(FINAL_SETTLE);
    let end = rig.send("r1").await;
    let [call, result] = background_shell("c1", "task-c1", "cargo test --workspace");
    rig.store(json!([prompt("r1"), call, result, answer("The tests run in the background; I will report when they finish.")]));
    rig.hold(&["task-c1"]);
    rig.idle();
    end.send(completed("The tests run in the background; I will report when they finish.")).unwrap();
    rig.pass(Duration::from_secs(20 * 60)).await;
    assert!(rig.reports().is_empty(), "no interim answer goes out");
    assert_eq!(rig.home.stored.lock().unwrap().len(), 1, "the watch stays");
    assert!(!rig.runtime.is_closed());
    assert_eq!(rig.bot_work.by_session(), vec![("known".to_owned(), vec!["mixy".to_owned()])], "the agent sees it working");

    rig.hold(&[]);
    rig.append(completion_turn("task-c1", "All 812 tests passed."));
    rig.pass(Duration::from_secs(60)).await;
    assert_eq!(rig.reports(), vec![("r1".to_owned(), "All 812 tests passed.".to_owned())]);
    assert!(rig.bot_work.by_session().is_empty());
    rig.pass(Duration::from_secs(5 * 60)).await;
    assert_eq!(rig.reports().len(), 1, "the verdict goes out once");
}

/// The record of work `task_id` that a turn of session `origin` starts.
fn launched(task_id: &str, kind: WorkKind, origin: &str) -> LaunchProvenance {
    LaunchProvenance {
        task_id: task_id.into(),
        kind,
        origin_thread: origin.into(),
        turn_id: None,
        tool_call_id: None,
        parent_task_id: None,
        operation: None,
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
        admitted_at_ms: 1_000,
        settled_at_ms: None,
        completion_qid: None,
    }
}

/// Turn `send` of the lead starts agent task `task` and ends; the task's answer, `interim`, wakes a turn that passes it on.
fn agent_turn(send: &str, task: &str, interim: &str) -> Vec<Value> {
    let mut rows = json!([
        prompt(send),
        {"content": "", "role": "assistant", "toolCalls": [{"arguments": {"action": "spawn"}, "id": send, "name": "agent"}]},
        {"agentTaskIds": [task], "content": "started", "role": "tool", "toolCallId": send},
        answer("An agent is on it.")
    ]);
    let rows = rows.as_array_mut().unwrap();
    rows.extend(completion_turn(task, interim).as_array().unwrap().iter().cloned());
    std::mem::take(rows)
}

/// The record of work `task_id` of session `origin`, launched by the turn that ran task `parent` or woken by command `parent`.
fn launched_by_task(task_id: &str, kind: WorkKind, origin: &str, parent: &str) -> LaunchProvenance {
    LaunchProvenance { parent_task_id: Some(parent.into()), awaited: kind == WorkKind::ShellJob, ..launched(task_id, kind, origin) }
}

/// An agent that answered while a build it awaits runs, its own or that of an agent it started, holds the report, and so does the
/// build that the turn the first one woke starts: the lead's answers until then are interim, and the one to the last verdict goes
/// out, once. No board or pool row of the agents is left.
#[tokio::test(start_paused = true)]
async fn an_agent_s_awaited_build_holds_the_report_until_the_answer_to_its_verdict() {
    for (builder, parent, owner) in [("w1", "task_agent_1", "known"), ("w2", "task_agent_2", "w1")] {
        let book = WorkProvenanceStore::in_memory();
        drop(book.admit(launched("task_agent_1", WorkKind::AgentTask, "known")).await.unwrap());
        drop(book.admit(launched_by_task("task_agent_2", WorkKind::AgentTask, "w1", "task_agent_1")).await.unwrap());
        let build = book.admit(launched_by_task("task-b1", WorkKind::ShellJob, builder, parent)).await.unwrap();
        let rig = SendRig::over(FINAL_SETTLE, Agents { provenance: Some(book.clone()), ..Agents::default() });
        let end = rig.send("r1").await;
        rig.store(json!(agent_turn("r1", "task_agent_1", "The agent waits for its build.")));
        rig.idle();
        end.send(completed("An agent is on it.")).unwrap();
        rig.pass(Duration::from_secs(20 * 60)).await;
        assert!(rig.reports().is_empty(), "the build of {builder} runs: {:?}", rig.reports());

        drop(book.admit(launched_by_task("task_agent_3", WorkKind::AgentTask, owner, "task-b1")).await.unwrap());
        let second = book.admit(launched_by_task("task-b2", WorkKind::ShellJob, builder, "task_agent_3")).await.unwrap();
        drop(build);
        rig.pass(Duration::from_secs(20 * 60)).await;
        assert!(rig.reports().is_empty(), "the second build of {builder} runs: {:?}", rig.reports());

        drop(book.admit(launched_by_task("task_agent_4", WorkKind::AgentTask, owner, "task-b2")).await.unwrap());
        *rig.agents.owed.lock().unwrap() = vec![Owed { text: "passed".into(), meta: json!({"execution_id": "task_agent_4"}) }];
        drop(second);
        rig.pass(Duration::from_secs(5 * 60)).await;
        assert!(rig.reports().is_empty(), "the woken turn's result is queued: {:?}", rig.reports());

        rig.agents.owed.lock().unwrap().clear();
        rig.append(completion_turn("task_agent_4", "The agent's build passed."));
        rig.pass(Duration::from_secs(5 * 60)).await;
        assert_eq!(rig.reports(), vec![("r1".to_owned(), "The agent's build passed.".to_owned())], "{builder}");
    }
}

/// Two sends gave work to one agent, and each left a build of its own running there: whichever build ends first, its verdict
/// ends its own send alone, and neither holds the other.
#[tokio::test(start_paused = true)]
async fn builds_of_one_agent_hold_and_answer_only_the_send_that_launched_them() {
    for order in [[1, 2], [2, 1]] {
        let book = WorkProvenanceStore::in_memory();
        let mut builds = HashMap::new();
        for n in [1, 2] {
            drop(book.admit(launched(&format!("task_agent_{n}"), WorkKind::AgentTask, "known")).await.unwrap());
            let build = launched_by_task(&format!("task-b{n}"), WorkKind::ShellJob, "w1", &format!("task_agent_{n}"));
            builds.insert(n, book.admit(build).await.unwrap());
            let wake = launched_by_task(&format!("task_wake_{n}"), WorkKind::AgentTask, "known", &format!("task-b{n}"));
            drop(book.admit(wake).await.unwrap());
        }
        let row = |n: u32| json!({"sessionId": "w1", "ownerSessionId": "known", "taskId": format!("task_agent_{n}"), "status": "idle"});
        let rig = SendRig::over(FINAL_SETTLE, Agents { provenance: Some(book.clone()), pool: vec![row(1), row(2)], ..Agents::default() });
        let ends = [rig.send("r1").await, rig.send("r2").await];
        let turns = [1, 2].map(|n| agent_turn(&format!("r{n}"), &format!("task_agent_{n}"), "The agent waits."));
        rig.store(json!(turns.concat()));
        rig.idle();
        for end in ends {
            end.send(completed("An agent is on it.")).unwrap();
        }
        rig.pass(Duration::from_secs(60)).await;
        assert!(rig.reports().is_empty(), "{:?}", rig.reports());

        let mut told = Vec::new();
        for n in order {
            drop(builds.remove(&n));
            rig.append(completion_turn(&format!("task_wake_{n}"), &format!("Build {n} passed.")));
            rig.pass(Duration::from_secs(60)).await;
            told.push((format!("r{n}"), format!("Build {n} passed.")));
            assert_eq!(rig.reports(), told);
        }
    }
}

/// A turn that leaves a server running it does not await ends with its final answer: that goes out at once, and the turn the
/// server's own end wakes later reports nothing more.
#[tokio::test(start_paused = true)]
async fn a_server_left_running_does_not_hold_the_final_report() {
    let rig = SendRig::new(FINAL_SETTLE);
    let end = rig.send("r1").await;
    let [call, result] = background_shell("c2", "task-c2", "npm run dev");
    rig.store(json!([prompt("r1"), call, result, answer("The dev server is up on :3000.")]));
    rig.idle();
    end.send(completed("The dev server is up on :3000.")).unwrap();
    rig.pass(Duration::from_secs(30)).await;
    assert_eq!(rig.reports(), vec![("r1".to_owned(), "The dev server is up on :3000.".to_owned())]);
    assert!(rig.bot_work.by_session().is_empty());
    rig.append(completion_turn("task-c2", "The server stopped."));
    rig.pass(Duration::from_secs(60)).await;
    assert_eq!(rig.reports().len(), 1, "the send had its report");
}

/// A turn that leaves awaited work running reports explicitly: the report goes out once, consumes the send's watch and ends
/// the agent's work; the turn's own end, and the server's exit later, report nothing more.
#[tokio::test(start_paused = true)]
async fn an_explicit_report_ends_a_send_whose_server_keeps_running() {
    let rig = SendRig::new(FINAL_SETTLE);
    let end = rig.send("r1").await;
    let [call, result] = background_shell("c2", "task-c2", "npm run dev");
    rig.store(json!([prompt("r1"), call, result]));
    rig.hold(&["task-c2"]);
    assert_eq!(rig.host.report_own("known", "The dev server is up on :3000.").await, Ok(vec!["r1".to_owned()]));
    assert_eq!(rig.reports(), vec![("r1".to_owned(), "The dev server is up on :3000.".to_owned())]);
    assert!(rig.home.stored.lock().unwrap().is_empty(), "the report consumed the watch");
    assert!(rig.bot_work.by_session().is_empty(), "the follow ended with it");
    assert_eq!(rig.host.report_own("known", "again").await, Err(OwnReportError::NoWatch), "one report per result");

    rig.append(json!([answer("Server started.")]));
    rig.idle();
    end.send(completed("Server started.")).unwrap();
    rig.pass(Duration::from_secs(60)).await;
    rig.hold(&[]);
    rig.pass(Duration::from_secs(60)).await;
    assert_eq!(rig.reports().len(), 1, "nothing more when the turn ends or the server exits");
}

/// The session's own report needs a watch whose send the running turn answers, a record that tells which, and text.
#[tokio::test(start_paused = true)]
async fn the_session_s_own_report_is_refused_unless_the_running_turn_owes_it() {
    let rig = SendRig::new(FINAL_SETTLE);
    assert_eq!(rig.host.report_own("known", "done").await, Err(OwnReportError::NoWatch), "no agent waits on the session");
    let end = rig.send("r1").await;
    let unnamed = json!([
        prompt("r1"),
        {"content": "", "role": "assistant", "toolCalls": [{"arguments": {"action": "spawn"}, "id": "c1", "name": "agent"}]},
        {"content": "started", "role": "tool", "toolCallId": "c1"},
        answer("Reviewing."),
        wake("t9", "completed")
    ]);
    rig.store(unnamed);
    assert_eq!(rig.host.report_own("known", "done").await, Err(OwnReportError::Ambiguous), "r1's agent is not named: t9 may be it");
    let [call, result] = background_shell("c2", "task-c2", "npm run dev");
    rig.store(json!([prompt("r1"), call, result, answer("Server started.")]));
    rig.hold(&["task-c2"]);
    assert_eq!(rig.host.report_own("known", "done").await, Err(OwnReportError::NotOwed), "r1's turn ended: this turn is another's");
    assert!(matches!(rig.host.report_own("known", "  ").await, Err(OwnReportError::Failed(_))), "a report has text");
    assert!(rig.reports().is_empty());
    rig.idle();
    end.send(completed("Server started.")).unwrap();
    rig.pass(Duration::from_secs(60)).await;
    assert!(rig.reports().is_empty(), "the server still holds");
}

/// The session's own report and its turn's end race for the one report: exactly one goes out, and the send ends.
#[tokio::test(start_paused = true)]
async fn an_explicit_report_racing_the_turn_s_own_end_goes_out_once() {
    let rig = SendRig::new(Duration::ZERO);
    let end = rig.send("r1").await;
    rig.store(json!([prompt("r1")]));
    *rig.runtime.busy.lock().unwrap() = false;
    let explicit = rig.host.report_own("known", "explicit");
    let automatic = async {
        end.send(completed("automatic")).unwrap();
        mixdog_rt::time::sleep(Duration::from_millis(1)).await;
    };
    let (outcome, ()) = tokio::join!(explicit, automatic);
    assert!(matches!(outcome, Ok(_) | Err(OwnReportError::Reported) | Err(OwnReportError::NoWatch)), "{outcome:?}");
    rig.pass(Duration::from_secs(60)).await;
    let reports = rig.reports();
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].1, if outcome.is_ok() { "explicit" } else { "automatic" });
    assert!(rig.bot_work.by_session().is_empty());
    assert!(rig.home.stored.lock().unwrap().is_empty());
}

/// Removing a send's stored watch ends its follow: the runtime subscription goes, the agent's work ends, and the build that held
/// it reports nothing when it finishes.
#[tokio::test(start_paused = true)]
async fn removing_the_watch_ends_the_send_s_follow_and_its_work() {
    let rig = SendRig::new(FINAL_SETTLE);
    let end = rig.send("r1").await;
    let [call, result] = background_shell("c1", "task-c1", "cargo build");
    rig.store(json!([prompt("r1"), call, result, answer("Building.")]));
    rig.hold(&["task-c1"]);
    rig.idle();
    end.send(completed("Building.")).unwrap();
    rig.pass(Duration::from_secs(30)).await;
    assert!(!rig.bot_work.by_session().is_empty());

    rig.host.home().unwatch("r1").await.unwrap();
    rig.pass(Duration::from_millis(10)).await;
    assert!(rig.bot_work.by_session().is_empty(), "the work ends with its watch");
    assert!(rig.runtime.is_closed(), "the runtime subscription ends with it");
    rig.hold(&[]);
    rig.append(completion_turn("task-c1", "Build passed."));
    rig.pass(Duration::from_secs(60)).await;
    assert!(rig.reports().is_empty());
}

/// Two sends to one session are reported each by its own chain: the one whose turn started nothing reports when it ends, the
/// one whose build still runs waits for the build's verdict; each goes out once.
#[tokio::test(start_paused = true)]
async fn overlapping_sends_report_each_by_its_own_chain() {
    let rig = SendRig::new(FINAL_SETTLE);
    let (first, second) = (rig.send("r1").await, rig.send("r2").await);
    let [call, result] = background_shell("c1", "task-c1", "cargo build");
    rig.store(json!([prompt("r1"), call, result, answer("Building."), prompt("r2"), answer("The README is fixed.")]));
    rig.hold(&["task-c1"]);
    rig.idle();
    first.send(completed("Building.")).unwrap();
    second.send(completed("The README is fixed.")).unwrap();
    rig.pass(Duration::from_secs(60)).await;
    assert_eq!(rig.reports(), vec![("r2".to_owned(), "The README is fixed.".to_owned())]);

    rig.hold(&[]);
    rig.append(completion_turn("task-c1", "Build passed."));
    rig.pass(Duration::from_secs(60)).await;
    assert_eq!(rig.reports(), vec![("r2".to_owned(), "The README is fixed.".to_owned()), ("r1".to_owned(), "Build passed.".to_owned())]);
    rig.pass(Duration::from_secs(5 * 60)).await;
    assert_eq!(rig.reports().len(), 2);
    assert!(rig.bot_work.by_session().is_empty());
}

/// A turn waiting for the user's approval tells the agent once, as `blocked`; the send's watch stays, and its final report still
/// goes out when the turn ends.
#[tokio::test(start_paused = true)]
async fn an_approval_wait_is_one_blocked_notice_and_the_final_report_still_goes_out() {
    let rig = SendRig::new(FINAL_SETTLE);
    let end = rig.send("r1").await;
    rig.store(json!([prompt("r1")]));
    *rig.runtime.approval.lock().unwrap() = Some("ap1".into());
    rig.pass(Duration::from_secs(10 * 60)).await;
    let reported = || rig.home.reports.lock().unwrap().iter().map(|(_, report)| (report.status.clone(), report.run_id.clone())).collect::<Vec<_>>();
    let blocked = ("blocked".to_owned(), "known_ap1_blocked".to_owned());
    assert_eq!(reported(), vec![blocked.clone()], "one notice, however long the wait");
    assert_eq!(rig.home.stored.lock().unwrap().len(), 1, "the watch stays");
    assert_eq!(rig.bot_work.by_session(), vec![("known".to_owned(), vec!["mixy".to_owned()])]);

    *rig.runtime.approval.lock().unwrap() = None;
    rig.append(json!([answer("Deleted the branch.")]));
    rig.idle();
    end.send(completed("Deleted the branch.")).unwrap();
    rig.pass(Duration::from_secs(60)).await;
    assert_eq!(reported(), vec![blocked, ("completed".to_owned(), "known_r1_end".to_owned())]);
    assert!(rig.home.stored.lock().unwrap().is_empty());
}

/// A session's own report whose record could not be read goes nowhere: the caller is told to send it again, the watch stays, and
/// the report sent again goes out once.
#[tokio::test(start_paused = true)]
async fn a_report_whose_session_could_not_be_read_is_sent_again() {
    let rig = SendRig::new(FINAL_SETTLE);
    let _end = rig.send("r1").await;
    let [call, result] = background_shell("c2", "task-c2", "npm run dev");
    rig.store(json!([prompt("r1"), call, result]));
    rig.hold(&["task-c2"]);
    let own = "The dev server is up on :3000.";
    rig.reads.failing.store(1, Ordering::SeqCst);
    let refused = rig.host.report_own("known", own).await.expect_err("unread");
    assert!(matches!(&refused, OwnReportError::Unread(_)) && refused.message().contains("send the report again"), "{refused:?}");
    assert!(rig.reports().is_empty() && rig.home.stored.lock().unwrap().len() == 1, "the watch stays");
    assert_eq!(rig.host.report_own("known", own).await, Ok(vec!["r1".to_owned()]));
    assert_eq!(rig.reports(), vec![("r1".to_owned(), own.to_owned())]);
}

/// Two agents' messages to one room member are answered by one turn, submitted under an id of the room's, that leaves a build
/// running: each agent gets that turn's chain as its send's, the build's verdict alone, once.
#[tokio::test(start_paused = true)]
async fn two_sends_one_turn_took_each_report_the_woken_turn_s_answer_once() {
    let rig = SendRig::new(FINAL_SETTLE);
    *rig.turns.1.lock().unwrap() = ["r1", "r2"].map(|id| (id.to_owned(), "rturn_1".to_owned())).into();
    let nova = Origin { agent_id: "nova".into(), session_id: "sess_home_nova".into(), ..mixy() };
    let (first, second) = (rig.send("r1").await, rig.send_from("r2", &nova).await);
    let [call, result] = background_shell("c1", "task-c1", "cargo build");
    rig.store(json!([prompt("rturn_1"), call, result, answer("Building.")]));
    rig.hold(&["task-c1"]);
    rig.idle();
    for end in [first, second] {
        end.send(completed("Building.")).unwrap();
    }
    rig.pass(Duration::from_secs(20 * 60)).await;
    assert!(rig.reports().is_empty(), "no interim answer goes out");
    assert_eq!(rig.home.stored.lock().unwrap().len(), 2);

    rig.hold(&[]);
    rig.append(completion_turn("task-c1", "Build passed."));
    rig.pass(Duration::from_secs(5 * 60)).await;
    let mut told: Vec<_> =
        rig.home.reports.lock().unwrap().iter().map(|(agent, report)| (agent.clone(), report.watch_id.clone(), report.text.clone())).collect();
    told.sort();
    let verdict = |agent: &str, send: &str| (agent.to_owned(), send.to_owned(), "Build passed.".to_owned());
    assert_eq!(told, [verdict("mixy", "r1"), verdict("nova", "r2")]);
    assert!(rig.home.stored.lock().unwrap().is_empty() && rig.bot_work.by_session().is_empty());
}

const AFTER_THE_LOSS: &str = "The restart lost the test run; I ran it again and it passed.";

/// The owner of a shell job as the daemon wakes it: the completion is on its way for two polls of the follow, then a turn takes
/// it and answers.
struct WokenOwner {
    told: Mutex<Vec<String>>,
    messages: Arc<Mutex<Option<Vec<Value>>>>,
}

#[async_trait]
impl TaskNotifier for WokenOwner {
    async fn finished(&self, owner: &ThreadId, surface: &str, task_id: &str, status: &str, _: String) -> bool {
        self.told.lock().unwrap().push(format!("{} {surface} {task_id} {status}", owner.as_str()));
        mixdog_rt::time::sleep(FINAL_POLL * 2).await;
        let turn = completion_turn(task_id, AFTER_THE_LOSS);
        self.messages.lock().unwrap().get_or_insert_with(Vec::new).extend(turn.as_array().unwrap().iter().cloned());
        true
    }
}

struct NoStrips;

impl mixdog_spawn::tasks::TaskPublisher for NoStrips {
    fn thread_updated(&self, _: &str, _: &mixdog_spawn::tasks::ShellJobsState) {}
    fn host_updated(&self, _: &mixdog_spawn::tasks::HostShellJobs) {}
    fn schedule_expiry(&self, _: u64) {}
}

/// One daemon's shell runtime over the job records in `jobs`.
fn shell_runtime(jobs: &std::path::Path, owner: &Arc<WokenOwner>) -> Arc<ExecRuntime> {
    let tokens = mixdog_rt::testing::tokens();
    ExecRuntime::new(ExecConfig {
        tasks: Arc::new(mixdog_spawn::tasks::TaskRegistry::new(Arc::new(NoStrips), || 1)),
        lanes: IoLanes {
            interactive: tokens.interactive_io,
            durability: tokens.durability_io,
            maintenance: tokens.maintenance_io,
            spawn: tokens.spawn_io,
            pty: tokens.pty_io,
        },
        spill_dir: jobs.to_owned(),
        data_dir: None,
        skill_launcher_dir: None,
        notifier: Some(owner.clone()),
        survivors: None,
        wake: WakeHub::new(),
        policy: Arc::new(mixdog_tools::policy::exec::NodeCommandPolicy),
        elevation: Arc::new(OsPromptElevation),
        oem: None,
        skill_runtime: None,
        shell: Arc::new(FixedShell("/bin/sh".into())),
        script_syntax: Arc::new(ExtSyntax::new()),
        windows: false,
        powershell: false,
        warm_standby: false,
        now_ms: Arc::new(|| 2_000),
    })
}

/// #681 over a restart: the last daemon's test run still lives, so the re-attached watch waits. Once its process goes away, its
/// owner gets one completion and the turn that wakes is the one final report; the answer from before the restart never goes out.
#[tokio::test]
async fn an_adopted_job_whose_process_goes_away_is_one_completion_and_one_final_report() {
    let dir = tempfile::tempdir().unwrap();
    let (jobs, book) = (dir.path().join("jobs"), dir.path().join("work-provenance.json"));
    let durability = mixdog_rt::testing::tokens().durability_io;
    let launch = LaunchProvenance { turn_id: Some("r1".into()), operation: Some("shell".into()), ..launched("task-c1", WorkKind::ShellJob, "known") };
    let last = WorkProvenanceStore::open(book.clone(), durability).await.unwrap();
    drop(last.admit(launch).await.unwrap());
    drop(last);
    std::fs::create_dir_all(&jobs).unwrap();
    let record =
        json!({"pid": 7, "state": "running", "background": true, "ownerSessionId": "known", "command": "cargo test", "cwd": "/w", "startedAtMs": 1_000});
    std::fs::write(jobs.join("task-c1.owner.json"), record.to_string()).unwrap();

    let provenance = WorkProvenanceStore::open(book, durability).await.unwrap();
    let rig = SendRig::over(FINAL_SETTLE, Agents { provenance: Some(provenance.clone()), ..Agents::default() });
    let [call, result] = background_shell("c1", "task-c1", "cargo test");
    rig.store(json!([prompt("r1"), call, result, answer("The tests run in the background.")]));
    rig.idle();
    let owner = Arc::new(WokenOwner { told: Mutex::default(), messages: Arc::clone(&rig.messages) });
    let shells = shell_runtime(&jobs, &owner);
    shells.set_provenance(provenance);
    let lives = Arc::new(AtomicBool::new(true));
    let probe = Arc::clone(&lives);
    tokio::time::pause();
    shells.reconcile_lost_jobs(Arc::new(move |_| probe.load(Ordering::SeqCst))).await;
    rig.reattach().await;
    rig.pass(Duration::from_secs(60)).await;
    assert!(owner.told.lock().unwrap().is_empty() && rig.reports().is_empty(), "its process still runs");

    lives.store(false, Ordering::SeqCst);
    rig.pass(FINAL_POLL).await;
    assert_eq!(*owner.told.lock().unwrap(), vec!["known shell task-c1 failed".to_owned()]);
    assert!(rig.reports().is_empty(), "its completion is on its way");
    rig.pass(Duration::from_secs(5 * 60)).await;
    assert_eq!(rig.reports(), vec![("r1".to_owned(), AFTER_THE_LOSS.to_owned())]);

    shell_runtime(&jobs, &owner).reconcile_lost_jobs(Arc::new(|_| false)).await;
    assert_eq!(owner.told.lock().unwrap().len(), 1, "its record says it ended: a later start tells nothing");
}
