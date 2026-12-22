//! The host the report watchers run over (`createAgentTaskSessions` of `agent-task-sessions.mjs`):
//! `FollowHost` and `RearmHost` in terms of the session directory and the agent registry. The
//! stores themselves are two seams - [`SessionStore`] (the stored sessions, their runtimes and
//! steering queue, the notification bus) and [`AgentRegistry`] (the queued agent results, the
//! in-flight work, the stored workers, the background agent tasks) - the daemon fills; everything
//! the Node module decides over them is here: the three-stage `taskSessionPendingWork`, the
//! report a payload becomes in the bot's home, the files of a turn, the bot-owned work registry
//! and the watch records.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, Weak};

use async_trait::async_trait;
use mixdog_core_base::rooms::ids::room_member_of_session;
use serde_json::{Map, Value};

use super::chain::{AgentTask, Outcome, Owed, Pending, pending_work_of};
use super::follow::{DAMAGED_TEXT, FollowHost, RuntimeView, SessionRecord};
use super::rearm::RearmHost;
use super::rows::ChainRows;
use crate::bots::delivery::env::RetryTimer;
use crate::bots::delivery::home::{AgentHomeDelivery, TaskReport};
use crate::bots::delivery::queue::{Handoffs, WatchError};

/// The files a turn produced (`turnArtifacts`): `omitted` counts those left out of the list.
#[derive(Clone, Debug, Default)]
pub struct TurnArtifacts {
    pub files: Vec<Value>,
    pub omitted: f64,
}

/// The session directory: stored sessions, their live runtimes and the notification bus.
#[async_trait]
pub trait SessionStore: Send + Sync + 'static {
    /// Brings `rows` up to date with the session's stored log (`loadSession(id)`); `Err` when it could not be read this time.
    async fn read_chain(&self, session_id: &str, rows: &mut ChainRows) -> Result<SessionRecord, String>;
    /// `service().materializeSession`: the session's runtime; it fails when the session can never load.
    async fn materialize(&self, session_id: &str) -> Result<Option<Arc<dyn RuntimeView>>, String>;
    /// The submission ids still queued (durably) for the session after a restart.
    async fn queued_submission_ids(&self, session_id: &str) -> Vec<String>;
    /// `notifySessionCompletion`: whether a session runtime took the queued result.
    async fn notify_completion(&self, session_id: &str, text: &str, meta: &Value) -> bool;
    /// The files turn `run_id` produced, from its stored record.
    async fn turn_artifacts(&self, session_id: &str, run_id: &str) -> Result<TurnArtifacts, String>;
}

/// The agent registry and the process state `pendingWork` reads.
#[async_trait]
pub trait AgentRegistry: Send + Sync + 'static {
    /// The agent results queued for the session that no turn has taken yet (`owedAgentResults`).
    async fn owed_results(&self, session_id: &str) -> Vec<Owed>;
    /// `inFlightSessionActivity()`: the sessions with a turn running, and those an agent runs in.
    fn in_flight(&self) -> InFlight;
    /// `activeBackgroundTaskSessionIds({ surface: 'agent' })`.
    fn agent_task_owners(&self) -> HashSet<String>;
    /// This process's agent tasks (`listBackgroundTasks({ surface: 'agent' })`).
    fn agent_tasks(&self) -> Vec<AgentTask>;
    /// The background shell jobs and tool calls whose work still holds session `session_id`'s turn loop: running, or with
    /// their completion on its way or queued. A job left only to its survivors does not count.
    fn shell_holds(&self, session_id: &str) -> HashSet<String>;
    /// `listStoredAgentWorkersAsync({ runningSessionIds })`: the pool rows.
    async fn stored_workers(&self, running: &HashSet<String>) -> Vec<Value>;
    /// `settleRestartFailures`: the agents the restart killed become queued failure results.
    async fn settle_restart_failures(&self) -> Result<(), String>;
}

#[derive(Clone, Debug, Default)]
pub struct InFlight {
    pub working: HashSet<String>,
    pub agent_working: HashSet<String>,
}

/// `bot-owned-work.mjs`: the live work in a session that a bot sent, by run id in noting order.
pub struct BotWork {
    works: Mutex<Vec<(String, String, String)>>,
    on_change: Arc<dyn Fn(&str) + Send + Sync>,
}

impl BotWork {
    /// `on_change(session_id)` is `emitSessionBotWorkChange`.
    pub fn new(on_change: Arc<dyn Fn(&str) + Send + Sync>) -> Self {
        Self { works: Mutex::default(), on_change }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<(String, String, String)>> {
        self.works.lock().expect("bot work")
    }

    fn count(works: &[(String, String, String)], session_id: &str, agent_id: &str) -> usize {
        works.iter().filter(|(_, s, a)| s == session_id && a == agent_id).count()
    }

    pub fn note(&self, run_id: &str, session_id: &str, agent_id: &str) {
        if run_id.is_empty() || session_id.is_empty() || agent_id.is_empty() {
            return;
        }
        let first = {
            let mut works = self.lock();
            if works.iter().any(|(r, ..)| r == run_id) {
                return;
            }
            works.push((run_id.to_owned(), session_id.to_owned(), agent_id.to_owned()));
            Self::count(&works, session_id, agent_id) == 1
        };
        if first {
            (self.on_change)(session_id);
        }
    }

    pub fn end(&self, run_id: &str) {
        let gone = {
            let mut works = self.lock();
            let Some(at) = works.iter().position(|(r, ..)| r == run_id) else { return };
            let (_, session, agent) = works.remove(at);
            (Self::count(&works, &session, &agent) == 0).then_some(session)
        };
        if let Some(session) = gone {
            (self.on_change)(&session);
        }
    }

    /// `botWorkBySession`: every session with owned work and the bots owning it, each once.
    pub fn by_session(&self) -> Vec<(String, Vec<String>)> {
        let mut out: Vec<(String, Vec<String>)> = Vec::new();
        for (_, session, agent) in self.lock().iter() {
            match out.iter_mut().find(|(s, _)| s == session) {
                Some((_, agents)) => {
                    if !agents.contains(agent) {
                        agents.push(agent.clone());
                    }
                }
                None => out.push((session.clone(), vec![agent.clone()])),
            }
        }
        out
    }
}

/// What reaches the bot's home: the report a `deliver` payload carries (`enqueueTask`).
pub fn report_of(payload: &Value) -> TaskReport {
    let text = |key: &str| payload.get(key).filter(|v| !v.is_null()).map_or_else(String::new, mixdog_js::value_to_string);
    let number = |key: &str| mixdog_js::to_number_of(payload.get(key));
    let finite = |n: f64| if n.is_nan() { 0.0 } else { n };
    TaskReport {
        run_id: text("runId"),
        task_session_id: text("taskSessionId"),
        title: text("title"),
        status: text("status"),
        text: text("text"),
        target: payload.get("target").and_then(Value::as_str).map(str::to_owned),
        files: payload.get("files").and_then(Value::as_array).cloned().unwrap_or_default(),
        omitted: finite(number("omitted")),
        hop: finite(number("hop")),
        watch_id: text("watchId"),
        watch_ids: payload.get("watchIds").and_then(Value::as_array).map(|ids| ids.iter().map(mixdog_js::value_to_string).collect()).unwrap_or_default(),
        progress_run_id: text("progressRunId"),
        from: text("from"),
    }
}

/// The bot home's delivery queue and the watch records it keeps (`agent-home-delivery.mjs`).
#[async_trait]
pub trait HomeQueue: Send + Sync + 'static {
    /// Whether the report was queued: one that ends a send is queued only while that send's watch is stored, and
    /// consumes it in the same write.
    async fn enqueue_task(&self, agent_id: &str, report: &TaskReport) -> Result<bool, String>;
    async fn disown(&self, run_id: &str) -> Result<(), String>;
    async fn watches(&self) -> Result<Vec<Value>, String>;
    async fn owned(&self) -> Result<Vec<Value>, String>;
    /// `watches.add`: the durable watch of a reporting turn, stored before the turn can start.
    async fn watch(&self, watch: Value) -> Result<(), WatchError>;
    /// `watches.remove`: the watch of a turn that was never taken.
    async fn unwatch(&self, run_id: &str) -> Result<(), String>;
    /// `watches.own`: the durable record of a bot's work that reports nothing.
    async fn own(&self, work: Value) -> Result<(), String>;
    /// `watches.disown(ids)`: the records of the work one turn ended, in one write.
    async fn disown_all(&self, run_ids: Vec<String>) -> Result<(), String>;
    /// `watches.follow(runId, submissionId)`: the watch of `run_id` follows the turn submitted as
    /// `submission_id`.
    async fn follow(&self, run_id: &str, submission_id: &str) -> Result<(), String>;
}

#[async_trait]
impl HomeQueue for Arc<AgentHomeDelivery> {
    async fn enqueue_task(&self, agent_id: &str, report: &TaskReport) -> Result<bool, String> {
        AgentHomeDelivery::enqueue_task(self, agent_id, report).await.map(|(_, queued)| queued)
    }
    async fn disown(&self, run_id: &str) -> Result<(), String> {
        self.disown_task(vec![run_id.to_owned()]).await
    }
    async fn watch(&self, watch: Value) -> Result<(), WatchError> {
        self.watch_task(watch).await
    }
    async fn unwatch(&self, run_id: &str) -> Result<(), String> {
        self.unwatch_task(run_id).await
    }
    async fn own(&self, work: Value) -> Result<(), String> {
        self.own_task(work).await
    }
    async fn disown_all(&self, run_ids: Vec<String>) -> Result<(), String> {
        self.disown_task(run_ids).await
    }
    async fn watches(&self) -> Result<Vec<Value>, String> {
        self.task_watches().await
    }
    async fn owned(&self) -> Result<Vec<Value>, String> {
        self.owned_tasks().await
    }
    async fn follow(&self, run_id: &str, submission_id: &str) -> Result<(), String> {
        self.follow_task(run_id, submission_id).await
    }
}

/// What follows a stored watch in this process: its send's turn, or the watch re-attached after a restart.
#[async_trait]
pub trait LiveWatch: Send + Sync {
    /// The watch left the store (its report had, the watch removed): the follow stops and lets go of the bot's work.
    fn ended(&self);
    /// Queues `text` as the watch's final report, the answer of turn `answer_id`, while the watch is stored; whether it was.
    async fn report(&self, text: &str, answer_id: &str) -> Result<bool, String>;
}

/// The follows of this process's stored watches, by run id.
#[derive(Default)]
pub struct LiveWatches {
    live: Mutex<HashMap<String, Weak<dyn LiveWatch>>>,
}

impl LiveWatches {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Weak<dyn LiveWatch>>> {
        self.live.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn attach(&self, run_id: &str, watch: Weak<dyn LiveWatch>) {
        self.lock().insert(run_id.to_owned(), watch);
    }

    pub fn detach(&self, run_id: &str) {
        self.lock().remove(run_id);
    }

    pub fn get(&self, run_id: &str) -> Option<Arc<dyn LiveWatch>> {
        self.lock().get(run_id).and_then(Weak::upgrade)
    }

    /// Watch `run_id` left the store: its follow, if one runs here, ends.
    pub fn ended(&self, run_id: &str) {
        let watch = self.lock().remove(run_id).and_then(|watch| watch.upgrade());
        if let Some(watch) = watch {
            watch.ended();
        }
    }
}

/// The watch store's hand-offs, which also end the follow of every watch a write removes.
pub struct WatchEnds {
    pub handoffs: Arc<dyn Handoffs>,
    pub live: Arc<LiveWatches>,
}

impl Handoffs for WatchEnds {
    fn note(&self, watch: &Value) {
        self.handoffs.note(watch);
    }
    fn end(&self, run_id: &str) {
        self.handoffs.end(run_id);
        self.live.ended(run_id);
    }
    fn end_watch(&self, watch: &Value) {
        self.handoffs.end_watch(watch);
        if let Some(run_id) = watch.get("runId").and_then(Value::as_str) {
            self.live.ended(run_id);
        }
    }
}

/// Why a task session's own report (`session action=report`) went nowhere.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OwnReportError {
    /// No agent waits on a report of this session.
    NoWatch,
    /// The turn running answers no send an agent waits on.
    NotOwed,
    /// The session's record cannot tell which send the running turn answers.
    Ambiguous,
    /// The report of this result went out already.
    Reported,
    /// The session's record could not be read this time.
    Unread(String),
    Failed(String),
}

impl OwnReportError {
    /// The refusal the model reads.
    pub fn message(&self) -> String {
        match self {
            Self::NoWatch => "session: report is only for a task session whose agent waits on its result; no agent waits on this session".to_owned(),
            Self::NotOwed => "session: this turn answers no message an agent waits on; its report already went out or was never owed".to_owned(),
            Self::Ambiguous => {
                "session: which message this turn answers cannot be told from the session's record; the report is left to the turn's end".to_owned()
            }
            Self::Reported => "session: the report of this result already went out".to_owned(),
            Self::Unread(why) => format!("session: nothing was reported, this session's record could not be read just now ({why}); send the report again"),
            Self::Failed(why) => format!("session: the report could not be queued ({why})"),
        }
    }
}

/// The host of the report watchers over one daemon's stores.
pub struct TaskReportHost {
    home: Arc<dyn HomeQueue>,
    sessions: Arc<dyn SessionStore>,
    agents: Arc<dyn AgentRegistry>,
    bot_work: Arc<BotWork>,
    timer: Arc<dyn RetryTimer>,
    live: Arc<LiveWatches>,
}

impl TaskReportHost {
    pub fn new(
        home: Arc<dyn HomeQueue>,
        sessions: Arc<dyn SessionStore>,
        agents: Arc<dyn AgentRegistry>,
        bot_work: Arc<BotWork>,
        timer: Arc<dyn RetryTimer>,
    ) -> Arc<Self> {
        Self::with_live(home, sessions, agents, bot_work, timer, Arc::default())
    }

    /// [`Self::new`] over the follows the watch store ends ([`WatchEnds`]).
    pub fn with_live(
        home: Arc<dyn HomeQueue>,
        sessions: Arc<dyn SessionStore>,
        agents: Arc<dyn AgentRegistry>,
        bot_work: Arc<BotWork>,
        timer: Arc<dyn RetryTimer>,
        live: Arc<LiveWatches>,
    ) -> Arc<Self> {
        Arc::new(Self { home, sessions, agents, bot_work, timer, live })
    }

    /// The bot home's queue and watch records.
    pub fn home(&self) -> &Arc<dyn HomeQueue> {
        &self.home
    }

    /// `session action=report`: task session `session_id`'s own final report, for work it leaves running on purpose.
    /// It goes to every stored watch whose send the running turn answers, through that watch's follow, once: the watch
    /// is consumed with it. The run ids of the sends it reported.
    pub async fn report_own(&self, session_id: &str, text: &str) -> Result<Vec<String>, OwnReportError> {
        if mixdog_js::js_trim(text).is_empty() {
            return Err(OwnReportError::Failed("the report has no text".to_owned()));
        }
        let field = |watch: &Value, key: &str| watch.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        let watches: Vec<Value> =
            self.home.watches().await.map_err(OwnReportError::Failed)?.into_iter().filter(|watch| field(watch, "taskSessionId") == session_id).collect();
        if watches.is_empty() {
            return Err(OwnReportError::NoWatch);
        }
        let (mut owed, mut ambiguous) = (Vec::new(), false);
        for watch in &watches {
            let run_id = field(watch, "runId");
            let follows = field(watch, "follows");
            let mut rows = ChainRows::new(if follows.is_empty() { &run_id } else { &follows });
            if self.sessions.read_chain(session_id, &mut rows).await.map_err(OwnReportError::Unread)? == SessionRecord::Damaged {
                return Err(OwnReportError::Failed(DAMAGED_TEXT.to_owned()));
            }
            // A send still queued has no turn yet: this turn is not its.
            let Some(chain) = rows.chain() else { continue };
            // The latest turn known to be the chain's has no end yet: it is the turn running, this one, whatever else the
            // record leaves open.
            if chain.outcome == Some(Outcome::Open) {
                owed.push((run_id, chain.id));
            } else {
                ambiguous |= chain.ambiguous;
            }
        }
        if owed.is_empty() {
            return Err(if ambiguous { OwnReportError::Ambiguous } else { OwnReportError::NotOwed });
        }
        let mut follows = Vec::new();
        for (run_id, answer_id) in owed {
            let Some(watch) = self.live.get(&run_id) else {
                return Err(OwnReportError::Failed(format!("the watch of {run_id} is not followed in this process yet")));
            };
            follows.push((run_id, answer_id, watch));
        }
        let mut reported = Vec::new();
        for (run_id, answer_id, watch) in follows {
            if watch.report(text, &answer_id).await.map_err(OwnReportError::Failed)? {
                reported.push(run_id);
            }
        }
        if reported.is_empty() { Err(OwnReportError::Reported) } else { Ok(reported) }
    }
}

#[async_trait]
impl FollowHost for TaskReportHost {
    async fn read_chain(&self, session_id: &str, rows: &mut ChainRows) -> Result<SessionRecord, String> {
        self.sessions.read_chain(session_id, rows).await
    }

    async fn owed_results(&self, session_id: &str) -> Vec<Owed> {
        self.agents.owed_results(session_id).await
    }

    async fn deliver_completion(&self, session_id: &str, text: &str, meta: &Value) -> Result<bool, String> {
        Ok(self.sessions.notify_completion(session_id, text, meta).await)
    }

    /// `taskSessionPendingWork`: the live state first, then the queued results, then the stored pool.
    fn timer(&self) -> Arc<dyn RetryTimer> {
        Arc::clone(&self.timer)
    }

    async fn pending_work(&self, session_id: &str, task_ids: Option<&HashSet<String>>) -> bool {
        let InFlight { working, agent_working } = self.agents.in_flight();
        let mut pending = Pending {
            agent_working,
            agent_task_owners: self.agents.agent_task_owners(),
            agent_tasks: if task_ids.is_some() { self.agents.agent_tasks() } else { Vec::new() },
            shell_held: if task_ids.is_some() { self.agents.shell_holds(session_id) } else { HashSet::new() },
            working,
            ..Pending::default()
        };
        if pending_work_of(session_id, &pending, task_ids) {
            return true;
        }
        pending.owed = self.agents.owed_results(session_id).await;
        if pending_work_of(session_id, &pending, task_ids) {
            return true;
        }
        pending.pool = self.agents.stored_workers(&pending.working).await;
        pending_work_of(session_id, &pending, task_ids)
    }

    fn shells_held(&self, session_id: &str) -> bool {
        !self.agents.shell_holds(session_id).is_empty()
    }
}

#[async_trait]
impl RearmHost for TaskReportHost {
    async fn deliver(&self, agent_id: &str, payload: Value) -> Result<bool, String> {
        self.home.enqueue_task(agent_id, &report_of(&payload)).await
    }

    fn live_watches(&self) -> &LiveWatches {
        &self.live
    }

    async fn disown(&self, run_id: &str) -> Result<(), String> {
        self.home.disown(run_id).await
    }

    async fn materialize_session(&self, session_id: &str) -> Result<Option<Arc<dyn RuntimeView>>, String> {
        self.sessions.materialize(session_id).await
    }

    async fn queued_submission_ids(&self, session_id: &str) -> Vec<String> {
        self.sessions.queued_submission_ids(session_id).await
    }

    /// `artifactFields`: `{ files, omitted? }`, none when the turn produced no files; a failed
    /// collection is logged and reports none.
    async fn artifact_fields(&self, session_id: &str, turn_id: &str) -> Map<String, Value> {
        let mut fields = Map::new();
        match self.sessions.turn_artifacts(session_id, turn_id).await {
            Ok(TurnArtifacts { files, omitted }) if !files.is_empty() => {
                fields.insert("files".into(), Value::Array(files));
                if omitted != 0.0 {
                    fields.insert("omitted".into(), mixdog_js::json_number(omitted));
                }
            }
            Ok(_) => {}
            Err(error) => mixdog_rt::node_stderr!("mixdog task sessions: collecting the files of {session_id} failed: {error}"),
        }
        fields
    }

    fn note_bot_work(&self, run_id: &str, session_id: &str, agent_id: &str) {
        self.bot_work.note(run_id, session_id, agent_id);
    }

    fn end_bot_work(&self, run_id: &str) {
        self.bot_work.end(run_id);
    }

    fn is_room_member_session(&self, session_id: &str) -> bool {
        room_member_of_session(session_id).is_some()
    }

    async fn list_watches(&self) -> Result<Vec<Value>, String> {
        self.home.watches().await
    }

    async fn owned_work(&self) -> Result<Vec<Value>, String> {
        self.home.owned().await
    }

    async fn settle_agent_results(&self) -> Result<(), String> {
        self.agents.settle_restart_failures().await
    }
}
