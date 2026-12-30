//! The agent tool's background-task table (Node `runtime/shared/background-tasks.mjs`, the
//! `surface: 'agent'` rows): one row per spawn/send job, kept for 30 minutes after it
//! finishes, scoped to the session or host process that started it. The shell's job table
//! (`mixdog_tools::exec`) is a different table: its rows own a process; these own a run.
//!
//! A row's completion is delivered once, as a `<task-notification>`, through
//! [`TaskNotifier`] to the session that started the job. A `notifyOnCancel` row reports its
//! cancellation after its run settles so the report can carry what the run produced; a run
//! that never settles reports header-only after [`CANCEL_NOTIFY_GRACE`], armed on the core
//! ticker.

use std::future::Future;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::OnceLock;
use std::sync::Weak;
use std::time::Duration;
use std::time::Instant;

use mixdog_core_api::work_provenance::WorkLease;
use mixdog_js::js_trim;
use mixdog_protocol::ThreadId;
use mixdog_rt::TaskClass;
use mixdog_rt::ticker::TimerHandle;
use mixdog_tools::exec::TaskNotifier;
use mixdog_tools::exec::Told;
use mixdog_tools::orch::agent::ResponseActivityView;
use mixdog_tools::orch::agent::TaskResult;
use serde_json::Value;

use super::error_text::ErrorText;
use super::error_text::PlainErrorText;
use super::flow::stages::TurnStage;
use super::host::Cleaned;
use super::host::TaskFacts;
use super::host::Tasks;
use super::scope::Scope;
use super::views::Workers;
use super::views::project_response_activity;
use crate::env::Clock;

mod render;

use render::body_of;
use render::has_cancel_output;
use render::notification_of;
pub use render::render_agent_completion;
pub use render::render_failed_call;

/// A job's report renderer.
type RenderFn = Arc<dyn Fn(&Value) -> String + Send + Sync>;
/// The text appended to a job's report once the session its meta names is known.
type Appendix = Arc<dyn Fn(Option<&str>) -> String + Send + Sync>;
/// A listener told a task id.
type NameListener = Arc<dyn Fn(&str) + Send + Sync>;

const TASK_TTL_MS: i64 = 30 * 60_000;
const MAX_TASKS: usize = 300;
const CANCEL_NOTIFY_GRACE: Duration = Duration::from_secs(10);

/// What a board's rows are, which their ids, views and completions say.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum JobKind {
    /// The agent tool's jobs.
    Agent,
    /// Calls of Mixdog's tools that an agent outside the loop made and that went on in the background past the time it
    /// waits for a call: a row's operation is the tool it calls.
    ToolCall,
}

impl JobKind {
    /// The execution surface the rows are listed, read and delivered under.
    pub fn surface(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::ToolCall => "tool",
        }
    }

    /// What the ids of the rows start with.
    pub fn id_prefix(self) -> &'static str {
        match self {
            Self::Agent => "task_agent_",
            Self::ToolCall => mixdog_core_api::work_provenance::TOOL_CALL_PREFIX,
        }
    }
}

/// The identity fields a job shows (the task's sanitized `meta`).
#[derive(Clone, Default, PartialEq, Debug)]
pub struct JobMeta {
    pub tag: Option<String>,
    pub session_id: Option<String>,
    pub agent: Option<String>,
    pub preset: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub fast: Option<bool>,
    pub reused: bool,
    pub respawned: bool,
    pub resumed: bool,
    pub effort_auto: Option<mixdog_ai::effort::EffortAuto>,
    /// Prior failed task id that an automatic wake job continues.
    pub continues_task_id: Option<String>,
}

/// Who started a job.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct JobOwner {
    pub caller_session_id: Option<String>,
    /// Receives the completion when there is no caller session.
    pub owner_session_id: Option<String>,
    pub host_pid: Option<u64>,
}

impl JobOwner {
    /// The session a job of this owner notifies: its caller, else its owner.
    pub fn notify_session(&self) -> Option<String> {
        self.caller_session_id.clone().filter(|s| !s.is_empty()).or_else(|| self.owner_session_id.clone().filter(|s| !s.is_empty()))
    }
}

#[derive(Clone, Default)]
pub struct NewJob {
    /// Taken from the board's sequence when absent.
    pub task_id: Option<String>,
    pub operation: String,
    pub label: Option<String>,
    pub owner: JobOwner,
    pub meta: JobMeta,
    pub notify_on_cancel: bool,
    /// Stops the run; called once when the job is cancelled.
    pub cancel: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Blocks model-initiated `task cancel` (`AgentTasks::cancel`); internal and session-close cancels still stop it.
    pub block_task_cancel: bool,
    pub started_at_ms: Option<i64>,
    /// The directory the work ran in (`task.input.cwd || task.meta.cwd`): its end is a command
    /// boundary for the review (see [`JobBoard::on_command_settled`]).
    pub cwd: Option<String>,
    /// `renderResult`: reads a structured result as its body.
    pub render: Option<RenderFn>,
}

pub struct Completion {
    /// Normalised like Node: `done`/`success` → `completed`, `error` → `failed`,
    /// `canceled`/`killed` → `cancelled`.
    pub status: String,
    pub result: Option<TaskResult>,
    /// The rendered body, when the result alone does not read as one.
    pub result_text: Option<String>,
    pub error: Option<String>,
    /// Sentences the owner reads after the presented `error` (they are not part of what is presented).
    pub error_notes: Vec<String>,
    pub notify: bool,
    pub terminal_reason: Option<String>,
}

impl Completion {
    pub fn new(status: &str) -> Self {
        Self { status: status.to_owned(), result: None, result_text: None, error: None, error_notes: Vec::new(), notify: true, terminal_reason: None }
    }
}

/// How the owner is told of a cancellation.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CancelNotice {
    /// A `notifyOnCancel` job reports once its run settles; any other stays silent.
    Default,
    Now,
    /// Owner teardown.
    Never,
    /// Owner's own close: reports once settled only if the run produced partial output.
    PartialOnly,
}

#[derive(Clone, PartialEq, Debug)]
pub struct JobSnapshot {
    pub task_id: String,
    pub operation: String,
    pub label: Option<String>,
    pub status: String,
    pub started_ms: i64,
    pub finished_ms: Option<i64>,
    pub error: Option<String>,
    pub result: Option<TaskResult>,
    pub meta: JobMeta,
    pub notified: bool,
    /// Why the run ended, when its ender said (`terminalReason`).
    pub terminal_reason: Option<String>,
    /// The stage the job's turn entered last before its session started it, and when (epoch ms).
    pub turn_stage: Option<(TurnStage, i64)>,
}

/// The cancellation `cancelBackgroundTasks` selects and applies.
#[derive(Clone, Debug)]
pub struct CancelAll {
    /// `cancelled` when blank.
    pub reason: String,
    pub terminal_reason: Option<String>,
    /// Only the jobs this session runs (its bound session, else its owner); without it the
    /// `scope` selects, and a job with no owner is never claimed.
    pub execution_session_id: Option<String>,
    pub scope: Scope,
    /// Only jobs started at or after this time (a turn's own work); `0` for all.
    pub started_since_ms: i64,
    pub notice: CancelNotice,
}

impl Default for CancelAll {
    fn default() -> Self {
        Self {
            reason: String::new(),
            terminal_reason: None,
            execution_session_id: None,
            scope: Scope::default(),
            started_since_ms: 0,
            notice: CancelNotice::Default,
        }
    }
}

impl JobSnapshot {
    pub fn is_terminal(&self) -> bool {
        is_terminal(&self.status)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CancelState {
    Pending,
    PendingPartialOnly,
    Delivering,
    Silent,
    Delivered,
    Undeliverable,
}

struct Record {
    task_id: String,
    operation: String,
    label: Option<String>,
    status: String,
    started_ms: i64,
    finished_ms: Option<i64>,
    result: Option<TaskResult>,
    result_text: Option<String>,
    error: Option<String>,
    notified: bool,
    notified_with_body: bool,
    notice_delivered: bool,
    acknowledged: bool,
    /// True while a `JobBoard::start` run future is still active and may still call `reconcile`.
    run_active: bool,
    /// Number of hand-offs currently awaiting the notifier.
    delivering_count: u32,
    /// A hand-off was declined by the notifier and no newer attempt has started since.
    delivery_declined: bool,
    /// `notify_locked` had no notify session or no notifier (neither can change later).
    unroutable: bool,
    /// `callerSessionId || routingSessionId`: the scope key.
    session_id: Option<String>,
    host_pid: Option<u64>,
    /// Receives the completion.
    notify_session: Option<String>,
    meta: JobMeta,
    notify_on_cancel: bool,
    cancel: Option<Arc<dyn Fn() + Send + Sync>>,
    block_task_cancel: bool,
    cancel_state: Option<CancelState>,
    cancel_timer: Option<TimerHandle>,
    /// The bot-chain hop of the turn that started the job; its completion returns at it (0: none).
    hop: u32,
    /// Given the session the job's meta names when the report is built (a spawn gets it while it runs).
    appendix: Option<Appendix>,
    cwd: Option<String>,
    terminal_reason: Option<String>,
    render: Option<RenderFn>,
    turn_stage: Option<(TurnStage, i64)>,
    /// Set by `JobBoard::start` so a pre-admission row (`turn_stage: None`) cannot adopt an earlier turn's activity.
    requires_turn_start: bool,
    /// A later job of its owner's tag started: the tag is that job's, and this one no longer speaks for it.
    tag_superseded: bool,
}

/// The session a job reports to, which its lost result is kept for.
fn owner_of(task: &Record) -> String {
    js_trim(task.notify_session.as_deref().unwrap_or_default()).to_owned()
}

fn is_terminal(status: &str) -> bool {
    matches!(status, "completed" | "failed" | "cancelled")
}

fn normalize_status(status: &str) -> String {
    let value = js_trim(status).to_lowercase();
    match value.as_str() {
        "done" | "success" => "completed".to_owned(),
        "error" => "failed".to_owned(),
        "cancelled" | "canceled" | "killed" => "cancelled".to_owned(),
        "" => "running".to_owned(),
        _ => value,
    }
}

fn base36(mut n: u64) -> String {
    if n == 0 {
        return "0".to_owned();
    }
    let mut digits = Vec::new();
    while n > 0 {
        digits.push(char::from_digit((n % 36) as u32, 36).unwrap_or('0'));
        n /= 36;
    }
    digits.iter().rev().collect()
}

/// `taskMatchesScope`: session identity dominates (one host process runs many sessions); the
/// process matches only a task with no session.
fn matches_scope(task: &Record, scope: &Scope, include_unattributed: bool) -> bool {
    if scope.caller_session_id.is_none() && scope.host_pid.is_none() {
        return true;
    }
    if task.session_id.is_none() && task.host_pid.is_none() {
        return include_unattributed;
    }
    if let (Some(wanted), Some(owner)) = (&scope.caller_session_id, &task.session_id) {
        return wanted == owner;
    }
    scope.host_pid.is_some() && task.host_pid == scope.host_pid
}

/// A running job `session_id` started (its caller, else its owner).
fn runs_for(task: &Record, session_id: &str) -> bool {
    task.status == "running" && task.notify_session.as_deref() == Some(session_id)
}

struct Outgoing {
    session: String,
    task_id: String,
    status: String,
    text: String,
    hop: u32,
    has_body: bool,
    for_cancel: bool,
    owner_session: String,
    worker_session: Option<String>,
    /// How the job's launch record settles once the report is stored.
    settles: Option<(Arc<dyn mixdog_core_api::work_provenance::WorkProvenance>, mixdog_core_api::work_provenance::WorkState, u64)>,
    /// The report's own hold on the turn loops waiting on the job, released when the delivery drops after the notifier returns.
    _hold: Option<WorkLease>,
}

#[derive(Default)]
struct State {
    tasks: Vec<Record>,
    seq: u64,
    lost: Lost,
    /// Sessions whose latest pruned job had already delivered its result, so a pool row still
    /// visible after board TTL eviction stays delivered until a new run starts.
    evicted_delivered: std::collections::HashSet<String>,
    /// The jobs whose run has not exited, with the execution's lease once admitted ([`JobBoard::lease_run`]): a row may
    /// leave the board (pruned, withdrawn) while its run still goes on.
    runs: std::collections::HashMap<String, Option<WorkLease>>,
    /// What waits to hear that the board has nothing more to tell of a job ([`JobBoard::on_quiet`]).
    quiet: std::collections::HashMap<String, Box<dyn FnOnce() + Send>>,
}

fn is_record_delivered(task: &Record) -> bool {
    if task.status == "running" {
        return false;
    }
    if task.acknowledged {
        return true;
    }
    if task.status == "cancelled" {
        return !matches!(
            task.cancel_state,
            Some(CancelState::Pending | CancelState::PendingPartialOnly | CancelState::Delivering | CancelState::Undeliverable)
        );
    }
    task.notice_delivered
}

/// A cancelled job whose report waits for what the run still leaves: a read now shows less than it.
fn report_pending(task: &Record) -> bool {
    matches!(task.cancel_state, Some(CancelState::Pending | CancelState::PendingPartialOnly))
}

fn is_record_undeliverable(task: &Record) -> bool {
    if !is_terminal(&task.status) || is_record_delivered(task) {
        return false;
    }
    if task.delivering_count > 0 {
        return false;
    }
    if task.unroutable {
        return true;
    }
    if task.status == "cancelled" {
        return task.cancel_state == Some(CancelState::Undeliverable);
    }
    task.delivery_declined && !task.run_active
}

/// `lostResults` (`close-flow.mjs`): the agents (session id, and the owner's tag) whose undelivered job was pruned, each
/// under the owner it reported to. A missing job never reads as delivered. An entry ends with what it describes: its tag
/// given to a later job, its agent closed or gone, or its owner ended.
#[derive(Default)]
struct Lost {
    /// (owner, session).
    sessions: std::collections::HashSet<(String, String)>,
    /// (owner, tag) → the session whose job it was: a tag is one owner's.
    tags: std::collections::HashMap<(String, String), String>,
}

/// The eviction listener of `close-flow.mjs`: a pruned job marks its agent lost unless its result was delivered
/// (`cancelled`, or its completion went out with the body or was read); a later delivered one supersedes an earlier lost.
/// A job pruned before it had a session marks nothing: no agent of it is there to ask about.
fn note_evicted(lost: &mut Lost, evicted_delivered: &mut std::collections::HashSet<String>, task: &Record) {
    let Some(session) = task.meta.session_id.clone().filter(|s| !s.is_empty()) else { return };
    let delivered = is_record_delivered(task);
    let owner = owner_of(task);
    let tag = task.meta.tag.clone().filter(|t| !t.is_empty() && !task.tag_superseded).map(|tag| (owner.clone(), tag));
    if delivered {
        evicted_delivered.insert(session.clone());
        lost.sessions.retain(|(_, lost)| *lost != session);
        if let Some(key) = tag {
            lost.tags.remove(&key);
        }
    } else {
        evicted_delivered.remove(&session);
        if let Some(key) = tag {
            lost.tags.insert(key, session.clone());
        }
        lost.sessions.insert((owner, session));
    }
}

/// `task` as [`ReportSettled`] names it; `None` before it has a worker.
fn report_of(task: &Record) -> Option<(String, String)> {
    let worker = task.meta.session_id.as_deref().map(js_trim).filter(|session| !session.is_empty())?;
    Some((worker.to_owned(), task.task_id.clone()))
}

/// The job `task_id` is the newest of its owner's tag: the tag starts with no lost result, and the jobs before it no
/// longer speak for it.
fn claim_tag(state: &mut State, task_id: &str) {
    let Some(task) = state.tasks.iter().find(|t| t.task_id == task_id) else { return };
    let Some(tag) = task.meta.tag.clone().filter(|t| !t.is_empty()) else { return };
    let owner = owner_of(task);
    for earlier in state.tasks.iter_mut().filter(|t| t.task_id != task_id && t.meta.tag.as_deref() == Some(tag.as_str())) {
        if owner_of(earlier) == owner {
            earlier.tag_superseded = true;
        }
    }
    state.lost.tags.remove(&(owner, tag));
}

struct Inner {
    kind: JobKind,
    clock: Arc<dyn Clock>,
    notifier: Option<Arc<dyn TaskNotifier>>,
    on_change: Option<NameListener>,
    command_settled: OnceLock<NameListener>,
    error_text: OnceLock<Arc<dyn ErrorText>>,
    workers: OnceLock<Weak<dyn Workers>>,
    report_settled: OnceLock<ReportSettled>,
    provenance: Mutex<Option<Arc<dyn mixdog_core_api::work_provenance::WorkProvenance>>>,
    /// Woken after every row change, for [`JobBoard::wait_terminal`] and [`JobBoard::wait_settled`].
    changed: tokio::sync::Notify,
    state: Mutex<State>,
    /// The completions handed to the notifier that it has not taken yet, as (notify session, task id, worker session).
    /// Locked under `state`. A row can be pruned while its completion is still on its way to the owner.
    delivering: Mutex<Vec<(String, String, Option<String>)>>,
}

/// One in-flight delivery: settles the record and removes its `Inner::delivering` entry when the
/// notifier finishes, or treats the hand-off as declined if the task unwinds or is dropped.
struct Delivering {
    board: JobBoard,
    out: Outgoing,
    finished: bool,
}

impl Delivering {
    fn complete(mut self, delivered: bool) {
        self.finished = true;
        self.board.finish_delivery(&self.out, delivered);
    }
}

impl Drop for Delivering {
    fn drop(&mut self) {
        if !self.finished {
            self.board.finish_delivery(&self.out, false);
        }
    }
}

/// Clears `run_active` when a `JobBoard::start` future finishes (even if cancelled/dropped).
struct RunGuard {
    board: JobBoard,
    task_id: String,
    finished: bool,
}

impl RunGuard {
    fn complete(mut self) {
        self.finished = true;
        self.board.finish_run(&self.task_id);
    }
}

impl Drop for RunGuard {
    fn drop(&mut self) {
        if !self.finished {
            self.board.finish_run(&self.task_id);
        }
    }
}

/// Effects of an operation, run after the lock is released.
#[derive(Default)]
struct Effects {
    send: Vec<Outgoing>,
    changed: Vec<String>,
    /// Directories whose work just ended.
    settled: Vec<String>,
    /// Durable launch provenance terminal settlements `(task_id, state, settled_at_ms)`.
    settled_provenance: Vec<(String, mixdog_core_api::work_provenance::WorkState, u64)>,
    /// The jobs whose end nobody is to be told of any more, as `(worker session, task id)`.
    reports: Vec<(String, String)>,
}

/// Hears that the end of a job needs no telling any more, as `(worker session, task id)`: its owner stored the report, read it, or
/// is not to get one.
pub type ReportSettled = Arc<dyn Fn(&str, &str) + Send + Sync>;

#[derive(Clone)]
pub struct JobBoard {
    inner: Arc<Inner>,
}

impl JobBoard {
    /// `on_change(owner_session_id)` runs when a row is added or finishes (the session
    /// activity signal).
    pub fn new(clock: Arc<dyn Clock>, notifier: Option<Arc<dyn TaskNotifier>>, on_change: Option<NameListener>) -> Self {
        Self::of(JobKind::Agent, clock, notifier, on_change)
    }

    /// The table of the tool calls of agents outside the loop that went on in the background ([`JobKind::ToolCall`]):
    /// a finished call is delivered through `notifier` to the session that made it, as a finished agent job is.
    pub fn of_tool_calls(clock: Arc<dyn Clock>, notifier: Option<Arc<dyn TaskNotifier>>) -> Self {
        Self::of(JobKind::ToolCall, clock, notifier, None)
    }

    fn of(kind: JobKind, clock: Arc<dyn Clock>, notifier: Option<Arc<dyn TaskNotifier>>, on_change: Option<NameListener>) -> Self {
        Self {
            inner: Arc::new(Inner {
                kind,
                clock,
                notifier,
                on_change,
                command_settled: OnceLock::new(),
                error_text: OnceLock::new(),
                workers: OnceLock::new(),
                report_settled: OnceLock::new(),
                provenance: Mutex::new(None),
                changed: tokio::sync::Notify::new(),
                state: Mutex::new(State::default()),
                delivering: Mutex::new(Vec::new()),
            }),
        }
    }

    /// Attaches the durable launch provenance store for completion-wake suppression and terminal
    /// settlement tracking.
    pub fn set_provenance(&self, provenance: Arc<dyn mixdog_core_api::work_provenance::WorkProvenance>) {
        *self.inner.provenance.lock().unwrap_or_else(|p| p.into_inner()) = Some(provenance);
    }

    pub fn provenance(&self) -> Option<Arc<dyn mixdog_core_api::work_provenance::WorkProvenance>> {
        self.inner.provenance.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// True if `task_id` is currently tracked on the board and either non-terminal or its run
    /// future has not yet exited (`run_active`).
    pub fn is_active(&self, task_id: &str) -> bool {
        let state = self.lock();
        state.tasks.iter().find(|t| t.task_id == js_trim(task_id)).is_some_and(|t| !is_terminal(&t.status) || t.run_active)
    }

    /// Resolves with the row once it is terminal AND its run future has actually exited
    /// (`!run_active`). Unlike `wait_terminal`, a cancellation stop receipt alone does not satisfy
    /// this barrier until the underlying worker run exits.
    pub async fn wait_settled(&self, task_id: &str) -> Option<JobSnapshot> {
        loop {
            let woken = self.inner.changed.notified();
            tokio::pin!(woken);
            woken.as_mut().enable();
            let (row, active) = {
                let state = self.lock();
                let task = state.tasks.iter().find(|t| t.task_id == task_id)?;
                (Self::snapshot(task), task.run_active)
            };
            if is_terminal(&row.status) && !active {
                return Some(row);
            }
            woken.await;
        }
    }

    /// `noteCommandToolSettled(cwd)`: runs when a job that worked in a directory finishes, in
    /// any way (its files may have changed after its turn sealed). Set once, before jobs run.
    pub fn on_command_settled(&self, listener: NameListener) {
        let _ = self.inner.command_settled.set(listener);
    }

    /// Set once, before jobs run.
    pub fn on_report_settled(&self, listener: ReportSettled) {
        let _ = self.inner.report_settled.set(listener);
    }

    /// How a job's error reads on its row and in its notice (`presentErrorText`); the plain
    /// rules by default. Set once, before jobs run.
    pub fn set_error_text(&self, text: Arc<dyn ErrorText>) {
        let _ = self.inner.error_text.set(text);
    }

    /// Non-owning live worker reader used by `AgentTasks::view` for an authorized running agent task.
    /// Set once, before jobs run; ignored on non-agent boards so board holders never retain the session graph.
    pub fn set_workers(&self, workers: Weak<dyn Workers>) {
        if self.inner.kind == JobKind::Agent {
            let _ = self.inner.workers.set(workers);
        }
    }

    fn live_response_activity(&self, task: &JobSnapshot) -> Option<ResponseActivityView> {
        if self.inner.kind != JobKind::Agent || task.status != "running" {
            return None;
        }
        let session_id = task.meta.session_id.as_deref().map(js_trim).filter(|s| !s.is_empty())?;
        let workers = self.inner.workers.get().and_then(Weak::upgrade)?;
        let live = workers.live(session_id);
        project_response_activity(&live, None, self.now())
    }

    fn present(&self, message: &str) -> String {
        match self.inner.error_text.get() {
            Some(text) => text.present(message),
            None => PlainErrorText.present(message),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.inner.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn now(&self) -> i64 {
        self.inner.clock.now_ms()
    }

    /// Resolves with the row once it is terminal (`None`: no such row, or it was pruned).
    pub async fn wait_terminal(&self, task_id: &str) -> Option<JobSnapshot> {
        loop {
            let woken = self.inner.changed.notified();
            tokio::pin!(woken);
            woken.as_mut().enable();
            let row = self.lock().tasks.iter().find(|t| t.task_id == task_id).map(Self::snapshot)?;
            if is_terminal(&row.status) {
                return Some(row);
            }
            woken.await;
        }
    }

    fn run(&self, mut effects: Effects) {
        self.inner.changed.notify_waiters();
        if let Some(on_change) = &self.inner.on_change {
            for owner in &effects.changed {
                on_change(owner);
            }
        }
        if let Some(listener) = self.inner.command_settled.get() {
            for cwd in &effects.settled {
                listener(cwd);
            }
        }
        if !effects.settled_provenance.is_empty()
            && let Some(prov) = self.provenance()
        {
            for (task_id, work_state, settled_ms) in effects.settled_provenance {
                // A tool call whose end this process could not tell is the next one's to tell: its record stays open until then.
                if self.inner.kind == JobKind::ToolCall
                    && let Some(out) = effects.send.iter_mut().find(|out| out.task_id == task_id)
                {
                    out.settles = Some((prov.clone(), work_state, settled_ms));
                    continue;
                }
                let prov = prov.clone();
                drop(mixdog_rt::spawn("agent-job-provenance-settle", TaskClass::Work, async move {
                    prov.mark_settled(&task_id, work_state, settled_ms).await;
                }));
            }
        }
        for (worker, task_id) in &effects.reports {
            self.report_settled(worker, task_id);
        }
        let surface = self.inner.kind.surface();
        for out in effects.send {
            let delivering = Delivering { board: self.clone(), out, finished: false };
            let Some(notifier) = self.inner.notifier.clone() else { continue };
            // The report's hold lives until the notifier returns: the owner's queue entry has its own by then.
            drop(mixdog_rt::spawn("agent-job-notify", TaskClass::Work, async move {
                let told = notifier
                    .told_at_hop(
                        &ThreadId::from(delivering.out.session.as_str()),
                        surface,
                        &delivering.out.task_id,
                        &delivering.out.status,
                        delivering.out.text.clone(),
                        delivering.out.hop,
                    )
                    .await;
                if let Some((provenance, work_state, settled_ms)) = delivering.out.settles.clone().filter(|_| told != Told::Owed) {
                    provenance.mark_settled(&delivering.out.task_id, work_state, settled_ms).await;
                }
                delivering.complete(told == Told::Taken);
            }));
        }
    }

    /// The owner of `task_id` has stored its report, or never will.
    pub fn report_stored(&self, task_id: &str) {
        let worker = self.lock().tasks.iter().find(|task| task.task_id == task_id).and_then(|task| task.meta.session_id.clone());
        if let Some(worker) = worker {
            self.report_settled(&worker, task_id);
        }
    }

    fn report_settled(&self, worker: &str, task_id: &str) {
        if let Some(listener) = self.inner.report_settled.get() {
            listener(worker, task_id);
        }
    }

    fn finish_delivery(&self, out: &Outgoing, delivered: bool) {
        let changed = {
            let mut state = self.lock();
            {
                let mut delivering = self.inner.delivering.lock().unwrap_or_else(|p| p.into_inner());
                let target = (out.session.clone(), out.task_id.clone(), out.worker_session.clone());
                if let Some(at) = delivering.iter().position(|entry| *entry == target) {
                    delivering.swap_remove(at);
                }
            }
            if let Some(task) = state.tasks.iter_mut().find(|t| t.task_id == out.task_id) {
                let was_delivered = is_record_delivered(task);
                let was_undeliverable = is_record_undeliverable(task);
                task.delivering_count = task.delivering_count.saturating_sub(1);
                if delivered {
                    task.notice_delivered = true;
                    if out.for_cancel && task.cancel_state == Some(CancelState::Delivering) {
                        task.cancel_state = Some(CancelState::Delivered);
                    }
                    task.delivery_declined = false;
                } else {
                    if out.has_body && !task.acknowledged && !task.notice_delivered {
                        task.notified_with_body = false;
                    }
                    if !task.acknowledged && !task.notice_delivered && !task.notified_with_body {
                        task.notified = false;
                    }
                    if out.for_cancel && task.cancel_state == Some(CancelState::Delivering) {
                        task.cancel_state = Some(CancelState::Undeliverable);
                    } else if !task.acknowledged && !task.notice_delivered {
                        task.delivery_declined = true;
                    }
                }
                ((!was_delivered && is_record_delivered(task)) || (was_undeliverable != is_record_undeliverable(task)))
                    .then(|| task.session_id.clone().unwrap_or_default())
            } else if delivered {
                let worker_session = out.worker_session.as_deref().filter(|s| !s.is_empty());
                let finished = worker_session.filter(|w| !state.tasks.iter().any(|t| t.meta.session_id.as_deref() == Some(*w)));
                finished.map(|worker_session| {
                    state.evicted_delivered.insert(worker_session.to_owned());
                    state.lost.sessions.retain(|(_, lost)| lost != worker_session);
                    state.lost.tags.retain(|_, lost| lost != worker_session);
                    out.owner_session.clone()
                })
            } else {
                let worker_active = out
                    .worker_session
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .is_some_and(|w| state.tasks.iter().any(|t| t.meta.session_id.as_deref() == Some(w)) || state.evicted_delivered.contains(w));
                (!worker_active && !out.owner_session.is_empty()).then(|| out.owner_session.clone())
            }
        };
        self.fire_quiet(&out.task_id);
        if let Some(owner) = changed {
            self.inner.changed.notify_waiters();
            if let Some(on_change) = &self.inner.on_change {
                on_change(&owner);
            }
        }
    }

    fn finish_run(&self, task_id: &str) {
        let mut effects = Effects::default();
        let now = self.now().max(0) as u64;
        let lease = {
            let mut state = self.lock();
            if let Some(task) = state.tasks.iter_mut().find(|t| t.task_id == task_id) {
                let was_undeliverable = is_record_undeliverable(task);
                task.run_active = false;
                if task.status == "cancelled" {
                    let settled_ms = task.finished_ms.map(|ms| ms.max(0) as u64).unwrap_or(now);
                    effects.settled_provenance.push((task.task_id.clone(), mixdog_core_api::work_provenance::WorkState::Cancelled, settled_ms));
                }
                if !was_undeliverable && is_record_undeliverable(task) {
                    effects.changed.push(task.session_id.clone().unwrap_or_default());
                }
            }
            state.runs.remove(task_id).flatten()
        };
        self.run(effects);
        self.fire_quiet(task_id);
        // The run exited: whatever reports it sent hold on by their own leases.
        if let Some(lease) = lease {
            lease.end_at(now);
        }
    }

    /// The execution's lease of `task_id` ([`WorkLease`]) lives until its run has exited, whatever happens to its row; a run that
    /// already exited lets it go at once.
    pub fn lease_run(&self, task_id: &str, lease: WorkLease) {
        let late = {
            let mut state = self.lock();
            match state.runs.get_mut(task_id) {
                Some(slot) => slot.replace(lease),
                None => Some(lease),
            }
        };
        drop(late);
    }

    /// Calls `heard` once, when the run of `task_id` has exited and no report of it is on its way or still to be sent: the
    /// owner was told of its end, or never will be.
    pub fn on_quiet(&self, task_id: &str, heard: impl FnOnce() + Send + 'static) {
        self.lock().quiet.insert(task_id.to_owned(), Box::new(heard));
        self.fire_quiet(task_id);
    }

    fn fire_quiet(&self, task_id: &str) {
        let heard = {
            let mut state = self.lock();
            let busy = state.tasks.iter().any(|t| t.task_id == task_id && (!is_terminal(&t.status) || t.delivering_count > 0 || report_pending(t)));
            if busy || state.runs.contains_key(task_id) { None } else { state.quiet.remove(task_id) }
        };
        if let Some(heard) = heard {
            heard();
        }
    }

    /// `pruneTasks`: rows finished more than the TTL ago (all rows when `force`) inside `scope`,
    /// then the oldest finished rows beyond the cap.
    fn prune(&self, state: &mut State, scope: &Scope, force: bool) {
        let now = self.now();
        let State { tasks, lost, evicted_delivered, .. } = state;
        tasks.retain(|t| {
            let expired = force || t.finished_ms.is_some_and(|f| f > 0 && now - f > TASK_TTL_MS);
            let evict = expired && matches_scope(t, scope, true);
            if evict {
                note_evicted(lost, evicted_delivered, t);
            }
            !evict
        });
        if state.tasks.len() <= MAX_TASKS {
            return;
        }
        let mut removable: Vec<(i64, String)> =
            state.tasks.iter().filter(|t| is_terminal(&t.status)).map(|t| (t.finished_ms.unwrap_or(t.started_ms), t.task_id.clone())).collect();
        removable.sort_by_key(|(at, _)| *at);
        for (_, id) in removable {
            if state.tasks.len() <= MAX_TASKS {
                break;
            }
            let State { tasks, lost, evicted_delivered, .. } = state;
            tasks.retain(|t| {
                let evict = t.task_id == id;
                if evict {
                    note_evicted(lost, evicted_delivered, t);
                }
                !evict
            });
        }
    }

    fn allocate_id(&self, state: &mut State, requested: Option<&str>) -> Result<String, String> {
        let explicit = requested.map(js_trim).filter(|s| !s.is_empty()).map(str::to_owned);
        let exists = |state: &State, id: &str| state.tasks.iter().any(|t| t.task_id == id);
        match explicit {
            Some(id) if exists(state, &id) => Err(format!("background task already exists: {id}")),
            Some(id) => Ok(id),
            None => loop {
                state.seq += 1;
                let id = format!("{}{}_{}", self.inner.kind.id_prefix(), base36(self.now().max(0) as u64), base36(state.seq));
                if !exists(state, &id) {
                    break Ok(id);
                }
            },
        }
    }

    pub fn register(&self, job: NewJob) -> Result<String, String> {
        self.register_with(job, false)
    }

    /// A new id of this board's kind for a row started later under it ([`NewJob::task_id`]), for work whose launch is
    /// recorded before its row exists.
    pub fn new_task_id(&self) -> String {
        let mut state = self.lock();
        self.allocate_id(&mut state, None).expect("an id the board makes is new")
    }

    fn register_with(&self, job: NewJob, run_active: bool) -> Result<String, String> {
        let mut state = self.lock();
        self.prune(&mut state, &Scope::default(), false);
        let id = self.allocate_id(&mut state, job.task_id.as_deref())?;
        let registered = self.now();
        let started = match job.started_at_ms {
            Some(requested) if requested > 0 => requested.min(registered),
            _ => registered,
        };
        let session_id = job.owner.caller_session_id.clone().filter(|s| !s.is_empty());
        let notify_session = job.owner.notify_session();
        if let Some(worker_session) = job.meta.session_id.as_deref().map(js_trim).filter(|s| !s.is_empty()) {
            state.evicted_delivered.remove(worker_session);
        }
        state.tasks.push(Record {
            task_id: id.clone(),
            operation: if job.operation.is_empty() { "run".to_owned() } else { job.operation },
            label: job.label.filter(|l| !l.is_empty()),
            status: "running".to_owned(),
            started_ms: started,
            finished_ms: None,
            result: None,
            result_text: None,
            error: None,
            notified: false,
            notified_with_body: false,
            notice_delivered: false,
            acknowledged: false,
            run_active,
            delivering_count: 0,
            delivery_declined: false,
            unroutable: false,
            session_id: session_id.clone(),
            host_pid: job.owner.host_pid.filter(|p| *p > 0),
            notify_session,
            meta: job.meta,
            notify_on_cancel: job.notify_on_cancel,
            cancel: job.cancel,
            block_task_cancel: job.block_task_cancel,
            cancel_state: None,
            cancel_timer: None,
            hop: 0,
            appendix: None,
            cwd: job.cwd.filter(|c| !c.is_empty()),
            terminal_reason: None,
            render: job.render,
            turn_stage: None,
            requires_turn_start: run_active,
            tag_superseded: false,
        });
        claim_tag(&mut state, &id);
        drop(state);
        self.run(Effects { changed: vec![session_id.unwrap_or_default()], ..Effects::default() });
        Ok(id)
    }

    /// `startBackgroundTask`: registers the row and runs `run` as its work. What `run` returns
    /// completes the row; its failure fails it. A row cancelled meanwhile only releases its
    /// deferred report, carrying whatever was settled onto it. `run` is given the row's id.
    pub fn start<F, Fut>(&self, job: NewJob, run: F) -> Result<String, String>
    where
        F: FnOnce(String) -> Fut,
        Fut: Future<Output = Result<Option<TaskResult>, String>> + Send + 'static,
    {
        let task_id = self.register_with(job, true)?;
        self.lock().runs.insert(task_id.clone(), None);
        let board = self.clone();
        let id = task_id.clone();
        let run = run(task_id.clone());
        drop(mixdog_rt::spawn("agent-job", TaskClass::Work, async move {
            let guard = RunGuard { board: board.clone(), task_id: id.clone(), finished: false };
            match run.await {
                Ok(result) => {
                    board.complete(&id, Completion { result, terminal_reason: Some("run-resolved".to_owned()), ..Completion::new("completed") });
                    board.deliver_cancelled(&id);
                }
                Err(error) => {
                    if board.lock().tasks.iter().any(|t| t.task_id == id && t.status == "cancelled") {
                        board.deliver_cancelled(&id);
                    } else {
                        board.complete(&id, Completion { error: Some(error), terminal_reason: Some("run-rejected".to_owned()), ..Completion::new("failed") });
                    }
                }
            }
            guard.complete();
        }));
        Ok(task_id)
    }

    fn snapshot(task: &Record) -> JobSnapshot {
        JobSnapshot {
            task_id: task.task_id.clone(),
            operation: task.operation.clone(),
            label: task.label.clone(),
            status: task.status.clone(),
            started_ms: task.started_ms,
            finished_ms: task.finished_ms,
            error: task.error.clone(),
            result: task.result.clone(),
            meta: task.meta.clone(),
            notified: task.notified,
            terminal_reason: task.terminal_reason.clone(),
            turn_stage: task.turn_stage,
        }
    }

    fn live_allowed(task: &Record, scope: &Scope) -> bool {
        let started = match task.turn_stage {
            Some((stage, _)) => stage == TurnStage::Started,
            None => !task.requires_turn_start,
        };
        matches_scope(task, scope, false) && started
    }

    /// Like [`Self::get`], pairing the row with whether `scope` may attach live response activity
    /// (explicitly owned and its own turn has started).
    pub(super) fn get_scoped(&self, task_id: &str, scope: &Scope) -> Option<(JobSnapshot, bool)> {
        let mut state = self.lock();
        self.prune(&mut state, &Scope::default(), false);
        state
            .tasks
            .iter()
            .find(|t| t.task_id == js_trim(task_id))
            .filter(|t| matches_scope(t, scope, true))
            .map(|t| (Self::snapshot(t), Self::live_allowed(t, scope)))
    }

    /// `getBackgroundTask(id, { surface: 'agent', context })`.
    pub fn get(&self, task_id: &str, scope: &Scope) -> Option<JobSnapshot> {
        self.get_scoped(task_id, scope).map(|(task, _)| task)
    }

    /// The session `task_id`'s completion is delivered to.
    pub fn notify_session(&self, task_id: &str) -> Option<String> {
        self.lock().tasks.iter().find(|t| t.task_id == task_id).and_then(|t| t.notify_session.clone())
    }

    /// Like [`Self::list_jobs`], pairing each row with whether `scope` may attach live response activity.
    pub(super) fn list_jobs_scoped(&self, scope: &Scope) -> Vec<(JobSnapshot, bool)> {
        let mut state = self.lock();
        self.prune(&mut state, scope, false);
        state.tasks.iter().filter(|t| matches_scope(t, scope, true)).map(|t| (Self::snapshot(t), Self::live_allowed(t, scope))).collect()
    }

    /// `listBackgroundTasks({ surface: 'agent', context })`, oldest first.
    pub fn list_jobs(&self, scope: &Scope) -> Vec<JobSnapshot> {
        self.list_jobs_scoped(scope).into_iter().map(|(task, _)| task).collect()
    }

    /// The task ids of the jobs on the board whose completion `session_id` can still be told: its own and those that
    /// notify it, running or finished, and those whose completion is on its way to it: the notifier is handed a
    /// completion from a task of its own, and the job's row can be pruned before the owner has it. Whoever lets go of what
    /// is not listed here must first take in everything the notifier was given before the listing (a session reads the
    /// answer from the inbox its completions arrive in). A job that left the board otherwise is announced to nobody.
    pub fn held_by(&self, session_id: &str) -> Vec<String> {
        let holds = |held: &Option<String>| held.as_deref() == Some(session_id);
        let state = self.lock();
        let delivering = self.inner.delivering.lock().unwrap_or_else(|p| p.into_inner());
        let sent = delivering.iter().filter(|(session, _, _)| session == session_id).map(|(_, task, _)| task.clone());
        state.tasks.iter().filter(|t| holds(&t.notify_session) || holds(&t.session_id)).map(|t| t.task_id.clone()).chain(sent).collect()
    }

    /// `hasActiveBackgroundTasks({ callerSessionId, surface: 'agent' })`: a job the session
    /// started (its caller, else its owner) is still running. A job with no session is nobody's.
    pub fn has_running(&self, session_id: &str) -> bool {
        self.lock().tasks.iter().any(|t| runs_for(t, session_id))
    }

    /// The jobs [`Self::has_running`] counts, as (task id, label), in the order they started.
    pub fn running_of(&self, session_id: &str) -> Vec<(String, String)> {
        let state = self.lock();
        let label = |t: &Record| t.label.clone().filter(|l| !l.is_empty()).unwrap_or_else(|| t.operation.clone());
        state.tasks.iter().filter(|t| runs_for(t, session_id)).map(|t| (t.task_id.clone(), label(t))).collect()
    }

    /// The job view's list for a scope (`listJobs`): [`JobBoard::list_jobs`], then, when the scope
    /// names a process, a running job is dropped if its worker session runs under a different
    /// one. `worker_pid` answers the positive `clientHostPid` of a job's worker session (`None`:
    /// no such session, or none recorded, and the job stays). A finished job carries no pid and
    /// always stays.
    pub fn list_jobs_for_client(&self, scope: &Scope, worker_pid: &dyn Fn(&str) -> Option<u64>) -> Vec<JobSnapshot> {
        let wanted = scope.host_pid.filter(|pid| *pid >= 1);
        let mut jobs = self.list_jobs(scope);
        if let Some(wanted) = wanted {
            jobs.retain(|job| {
                is_terminal(&job.status) || job.meta.session_id.as_deref().filter(|id| !id.is_empty()).and_then(worker_pid).is_none_or(|pid| pid == wanted)
            });
        }
        jobs
    }

    /// The jobs `assertLeadIdle` (`activity-guards.mjs`) counts as busy for a scope: of the rows
    /// of [`JobBoard::list_jobs_for_client`], those whose lowercased status is one of
    /// `BUSY_JOB_STATES`. A job with no session and no process is in every scope, one with only a
    /// process is in the scope naming it, as in [`JobBoard::list_jobs`].
    pub fn busy_count(&self, scope: &Scope, worker_pid: &dyn Fn(&str) -> Option<u64>) -> u64 {
        self.list_jobs_for_client(scope, worker_pid)
            .iter()
            .filter(|t| matches!(t.status.as_str(), "starting" | "spawning" | "queued" | "pending" | "running"))
            .count() as u64
    }
    /// `activeBackgroundTaskSessionIds({ surface: 'agent' })`: the owner (caller, else routing)
    /// of every running job, from one pass; a job with no session adds nothing.
    pub fn running_owners(&self) -> std::collections::HashSet<String> {
        self.lock().tasks.iter().filter(|t| t.status == "running").filter_map(|t| t.notify_session.clone()).collect()
    }

    pub fn cleanup_jobs(&self, scope: &Scope, force: bool) -> u64 {
        let mut state = self.lock();
        let count = |state: &State| state.tasks.iter().filter(|t| matches_scope(t, scope, true)).count();
        let before = count(&state);
        self.prune(&mut state, scope, force);
        (before - count(&state)) as u64
    }

    /// `resultDelivered(row, scopedContext)` (`close-flow.mjs`): the newest job in `scope` that ran the session or holds
    /// the tag (one a later job of its tag superseded holds it no more) decides: running, not delivered; else delivered once
    /// cancelled, or once its completion went out with the body or was read. With no job left, delivered unless one was
    /// pruned undelivered ([`note_evicted`]).
    pub fn result_delivered(&self, session_id: &str, tag: &str, owner: &str, scope: &Scope) -> bool {
        let mut state = self.lock();
        self.prune(&mut state, scope, false);
        let mut latest: Option<&Record> = None;
        for task in state.tasks.iter().filter(|t| matches_scope(t, scope, true)) {
            let holds_tag = !tag.is_empty() && !task.tag_superseded && task.meta.tag.as_deref() == Some(tag);
            let runs = task.meta.session_id.as_deref() == Some(session_id) || holds_tag;
            // The later of two started together wins, as Node's `>=` over the list.
            if runs && latest.is_none_or(|held| task.started_ms >= held.started_ms) {
                latest = Some(task);
            }
        }
        match latest {
            None => {
                !state.lost.sessions.iter().any(|(_, lost)| lost == session_id)
                    && !(!tag.is_empty() && state.lost.tags.contains_key(&(js_trim(owner).to_owned(), tag.to_owned())))
            }
            Some(task) => is_record_delivered(task),
        }
    }

    fn latest_for_session<'a>(tasks: &'a [Record], session_id: &str, task_id: Option<&str>) -> Option<&'a Record> {
        let mut latest: Option<&Record> = None;
        for task in tasks {
            let matches_session = !session_id.is_empty() && task.meta.session_id.as_deref() == Some(session_id);
            let matches_task = task_id.is_some_and(|tid| task.task_id == tid);
            if (matches_session || matches_task) && latest.is_none_or(|held| task.started_ms >= held.started_ms) {
                latest = Some(task);
            }
        }
        latest
    }

    /// Whether the latest job on the board for `session_id` (or `task_id` before session binding)
    /// has delivered its completion (`cancelled`, completion notice delivered, or `acknowledged`).
    /// A running job (including a re-run) or an unnotified/in-flight completion is undelivered.
    pub fn session_delivered(&self, session_id: &str, task_id: Option<&str>) -> bool {
        let session_id = js_trim(session_id);
        let task_id = task_id.map(js_trim).filter(|id| !id.is_empty());
        if session_id.is_empty() && task_id.is_none() {
            return false;
        }
        let mut state = self.lock();
        self.prune(&mut state, &Scope::default(), false);
        match Self::latest_for_session(&state.tasks, session_id, task_id) {
            Some(task) => is_record_delivered(task),
            None => !session_id.is_empty() && state.evicted_delivered.contains(session_id),
        }
    }

    /// Whether no completion notice is pending for `session_id` (or `task_id`) and none will ever
    /// be sent — leaving `session_delivered` to mean actually delivered.
    pub fn session_undeliverable(&self, session_id: &str, task_id: Option<&str>) -> bool {
        let session_id = js_trim(session_id);
        let task_id = task_id.map(js_trim).filter(|id| !id.is_empty());
        if session_id.is_empty() && task_id.is_none() {
            return false;
        }
        let mut state = self.lock();
        self.prune(&mut state, &Scope::default(), false);
        match Self::latest_for_session(&state.tasks, session_id, task_id) {
            Some(task) => is_record_undeliverable(task),
            None => {
                if !session_id.is_empty() && state.evicted_delivered.contains(session_id) {
                    return false;
                }
                let delivering = self.inner.delivering.lock().unwrap_or_else(|p| p.into_inner());
                let in_flight = delivering
                    .iter()
                    .any(|(_, tid, worker)| task_id.is_some_and(|id| id == tid) || (!session_id.is_empty() && worker.as_deref() == Some(session_id)));
                !in_flight
            }
        }
    }

    /// `lostResults.delete(sessionId)`: the agent `session_id` was closed or is gone. No result is lost by it or to it any
    /// more, nor by `owner`'s `tag` (either may be empty).
    pub fn forget_lost(&self, session_id: &str, tag: &str, owner: &str) {
        let mut state = self.lock();
        if !session_id.is_empty() {
            state.evicted_delivered.remove(session_id);
        }
        let Lost { sessions, tags } = &mut state.lost;
        if !session_id.is_empty() {
            sessions.retain(|(of, lost)| lost != session_id && of != session_id);
            tags.retain(|(of, _), lost| lost != session_id && of != session_id);
        }
        if !tag.is_empty() {
            tags.remove(&(js_trim(owner).to_owned(), tag.to_owned()));
        }
    }

    /// The session ended (deleted, or torn down as an owner): no result is lost by it or to it any more.
    pub fn forget_session(&self, session_id: &str) {
        self.forget_lost(js_trim(session_id), "", "");
    }

    /// The bot-chain hop the job was started at (`notifyContext.hop`): its completion is delivered at it.
    pub fn set_hop(&self, task_id: &str, hop: u32) {
        if let Some(task) = self.lock().tasks.iter_mut().find(|t| t.task_id == task_id) {
            task.hop = hop;
        }
    }

    /// The job's turn entered `stage`.
    pub fn set_turn_stage(&self, task_id: &str, stage: TurnStage) {
        let now = self.now();
        if let Some(task) = self.lock().tasks.iter_mut().find(|t| t.task_id == task_id) {
            task.turn_stage = Some((stage, now));
        }
    }

    pub fn set_report_appendix(&self, task_id: &str, appendix: Appendix) {
        if let Some(task) = self.lock().tasks.iter_mut().find(|t| t.task_id == task_id) {
            task.appendix = Some(appendix);
        }
    }

    /// What the report of `task_id` tells beside its result.
    fn appendix_of(&self, task_id: &str) -> Option<String> {
        let (appendix, session) = {
            let state = self.lock();
            let task = state.tasks.iter().find(|t| t.task_id == task_id)?;
            (task.appendix.clone()?, task.meta.session_id.clone())
        };
        Some(appendix(session.as_deref()))
    }

    /// `mergeJobMeta`: a later update to a job's identity fields.
    pub fn update_meta(&self, task_id: &str, update: impl FnOnce(&mut JobMeta)) {
        let mut state = self.lock();
        let Some(task) = state.tasks.iter_mut().find(|t| t.task_id == task_id) else { return };
        let tag = task.meta.tag.clone();
        update(&mut task.meta);
        let worker_session = task.meta.session_id.as_deref().map(js_trim).filter(|s| !s.is_empty()).map(str::to_owned);
        if let Some(label) = task.meta.tag.clone().filter(|t| !t.is_empty()).or_else(|| task.meta.session_id.clone().filter(|s| !s.is_empty())) {
            task.label = Some(label);
        }
        let tag_changed = task.meta.tag != tag;
        if let Some(worker_session) = worker_session {
            state.evicted_delivered.remove(&worker_session);
        }
        if tag_changed {
            claim_tag(&mut state, task_id);
        }
    }

    /// Returns the task id of the newest job on `session_id` if that job ended in `failed`.
    pub fn latest_failed_for_session(&self, session_id: &str) -> Option<String> {
        let id = js_trim(session_id);
        if id.is_empty() {
            return None;
        }
        let state = self.lock();
        let latest = Self::latest_for_session(&state.tasks, id, None)?;
        (latest.status == "failed").then(|| latest.task_id.clone())
    }

    /// `notifyTaskCompletion`: exactly once with a body (a header-only preview may precede).
    fn notify_locked(&self, task: &mut Record, effects: &mut Effects) -> bool {
        if !is_terminal(&task.status) || task.acknowledged {
            return false;
        }
        if matches!(task.cancel_state, Some(CancelState::Pending | CancelState::PendingPartialOnly | CancelState::Silent | CancelState::Undeliverable)) {
            return false;
        }
        let has_body = !body_of(task).is_empty();
        if task.notified_with_body || (task.notified && !has_body) {
            return false;
        }
        let (Some(session), Some(_)) = (task.notify_session.clone(), &self.inner.notifier) else {
            task.unroutable = true;
            if task.status == "cancelled" {
                task.cancel_state = Some(CancelState::Undeliverable);
            }
            return false;
        };
        if let Some(prov) = self.provenance()
            && prov.is_completion_suppressed(&session, Some(&task.task_id), None)
        {
            task.acknowledged = true;
            task.notified = true;
            task.notified_with_body = true;
            if task.status == "cancelled" {
                task.cancel_state = Some(CancelState::Silent);
            }
            return false;
        }
        let worker_session = task.meta.session_id.as_deref().map(js_trim).filter(|s| !s.is_empty()).map(str::to_owned);
        self.inner.delivering.lock().unwrap_or_else(|p| p.into_inner()).push((session.clone(), task.task_id.clone(), worker_session.clone()));
        let text = notification_of(self.inner.kind, task);
        let for_cancel = task.status == "cancelled";
        let owner_session = task.session_id.clone().unwrap_or_default();
        let hold = self.provenance().and_then(|prov| prov.hold(&task.task_id));
        effects.send.push(Outgoing {
            session,
            task_id: task.task_id.clone(),
            status: task.status.clone(),
            text,
            hop: task.hop,
            has_body,
            for_cancel,
            owner_session,
            worker_session,
            settles: None,
            _hold: hold,
        });
        task.notified = true;
        task.notified_with_body |= has_body;
        task.delivery_declined = false;
        task.delivering_count += 1;
        if for_cancel {
            task.cancel_state = Some(CancelState::Delivering);
        }
        true
    }

    fn complete_locked(&self, task: &mut Record, completion: Completion, effects: &mut Effects) -> bool {
        if is_terminal(&task.status) {
            return false;
        }
        task.status = normalize_status(&completion.status);
        let finished_ms = self.now();
        task.finished_ms = Some(finished_ms);
        let work_state = match task.status.as_str() {
            "completed" => Some(mixdog_core_api::work_provenance::WorkState::Completed),
            "failed" => Some(mixdog_core_api::work_provenance::WorkState::Failed),
            "cancelled" if !task.run_active => Some(mixdog_core_api::work_provenance::WorkState::Cancelled),
            _ => None,
        };
        if let Some(ws) = work_state {
            effects.settled_provenance.push((task.task_id.clone(), ws, finished_ms.max(0) as u64));
        }
        if completion.terminal_reason.is_some() {
            task.terminal_reason = completion.terminal_reason;
        }
        task.result = completion.result.or(task.result.take());
        if let Some(text) = completion.result_text {
            task.result_text = Some(text);
        }
        if let Some(error) = completion.error {
            task.error = Some(completion.error_notes.iter().fold(self.present(&error), |text, note| format!("{text} {note}")));
        }
        effects.changed.push(task.session_id.clone().unwrap_or_default());
        if let Some(cwd) = task.cwd.clone() {
            effects.settled.push(cwd);
        }
        if !(completion.notify && self.notify_locked(task, effects)) {
            effects.reports.extend(report_of(task));
        }
        true
    }

    /// `completeBackgroundTask`: a no-op once the row is terminal.
    pub fn complete(&self, task_id: &str, completion: Completion) -> bool {
        let mut effects = Effects::default();
        let done = {
            let mut state = self.lock();
            match state.tasks.iter_mut().find(|t| t.task_id == task_id) {
                Some(task) => self.complete_locked(task, completion, &mut effects),
                None => false,
            }
        };
        self.run(effects);
        done
    }

    /// A running job that has nothing to tell its owner leaves the board as if it had never been listed: nobody is told, and the
    /// newest earlier job of its owner's tag holds the tag again.
    pub fn withdraw(&self, task_id: &str) {
        let changed = {
            let mut state = self.lock();
            let Some(at) = state.tasks.iter().position(|t| t.task_id == task_id && !is_terminal(&t.status)) else { return };
            let task = state.tasks.remove(at);
            if let Some(tag) = task.meta.tag.as_deref().filter(|t| !t.is_empty()) {
                let owner = owner_of(&task);
                let held = state.tasks.iter_mut().filter(|t| t.meta.tag.as_deref() == Some(tag) && owner_of(t) == owner).max_by_key(|t| t.started_ms);
                if let Some(held) = held {
                    held.tag_superseded = false;
                }
            }
            (report_of(&task), task.session_id.unwrap_or_default())
        };
        let (report, changed) = changed;
        let settled = (task_id.to_owned(), mixdog_core_api::work_provenance::WorkState::Completed, self.now().max(0) as u64);
        self.run(Effects { changed: vec![changed], settled_provenance: vec![settled], reports: report.into_iter().collect(), ..Effects::default() });
    }

    /// `reconcileBackgroundTask`: a terminal state the run's own path missed; a terminal row
    /// whose body never went out is re-announced.
    pub fn reconcile(&self, task_id: &str, completion: Completion) {
        let mut effects = Effects::default();
        {
            let mut state = self.lock();
            let Some(task) = state.tasks.iter_mut().find(|t| t.task_id == task_id) else { return };
            if is_terminal(&task.status) {
                if !task.notified_with_body {
                    let was_undeliverable = is_record_undeliverable(task);
                    self.notify_locked(task, &mut effects);
                    if was_undeliverable != is_record_undeliverable(task) {
                        effects.changed.push(task.session_id.clone().unwrap_or_default());
                    }
                }
            } else {
                let terminal_reason = completion.terminal_reason.clone().or_else(|| Some("reconciled".to_owned()));
                self.complete_locked(task, Completion { terminal_reason, ..completion }, &mut effects);
            }
        }
        self.run(effects);
    }

    /// A terminal read is the consumer's ACK: the completion is not announced again.
    pub fn acknowledge(&self, task_id: &str) {
        self.settle_notice(task_id, false);
    }

    /// The session was told how the task ends by another result, perhaps before the row says it ended: the end is not
    /// announced after it.
    pub fn told(&self, task_id: &str) {
        self.settle_notice(task_id, true);
    }

    fn settle_notice(&self, task_id: &str, running_too: bool) {
        let changed = {
            let mut state = self.lock();
            state.tasks.iter_mut().find(|t| t.task_id == task_id && (running_too || is_terminal(&t.status))).and_then(|task| {
                let was_delivered = is_record_delivered(task);
                task.acknowledged = true;
                task.notified = true;
                task.notified_with_body = true;
                task.notice_delivered = true;
                task.unroutable = false;
                task.delivery_declined = false;
                (!was_delivered).then(|| (task.session_id.clone().unwrap_or_default(), report_of(task)))
            })
        };
        if let Some((owner, report)) = changed {
            self.run(Effects { changed: vec![owner], reports: report.into_iter().collect(), ..Effects::default() });
        }
    }

    fn resolve_pending(task: &mut Record, next: CancelState) -> bool {
        if !matches!(task.cancel_state, Some(CancelState::Pending | CancelState::PendingPartialOnly)) {
            return false;
        }
        if let Some(timer) = task.cancel_timer.take() {
            let _ = timer.cancel();
        }
        task.cancel_state = Some(next);
        true
    }

    /// Silences a settled row's pending cancel report; true when that made the row read delivered.
    fn silence_settled(task: &mut Record) -> bool {
        let was_delivered = is_record_delivered(task);
        Self::resolve_pending(task, CancelState::Silent) && !was_delivered && is_record_delivered(task)
    }

    fn deliver_cancelled(&self, task_id: &str) -> bool {
        let mut effects = Effects::default();
        let sent = {
            let mut state = self.lock();
            let Some(task) = state.tasks.iter_mut().find(|t| t.task_id == task_id) else { return false };
            let was_delivered = is_record_delivered(task);
            let was_undeliverable = is_record_undeliverable(task);
            let sent = if task.cancel_state == Some(CancelState::PendingPartialOnly) && !has_cancel_output(self.inner.kind, task) {
                Self::resolve_pending(task, CancelState::Silent);
                false
            } else if Self::resolve_pending(task, CancelState::Delivering) {
                if self.notify_locked(task, &mut effects) {
                    true
                } else {
                    if task.acknowledged {
                        task.cancel_state = Some(CancelState::Silent);
                    } else if self.inner.notifier.is_none() || task.notify_session.is_none() {
                        task.unroutable = true;
                        task.cancel_state = Some(CancelState::Undeliverable);
                    }
                    false
                }
            } else {
                false
            };
            if (!was_delivered && is_record_delivered(task)) || (!was_undeliverable && is_record_undeliverable(task)) {
                effects.changed.push(task.session_id.clone().unwrap_or_default());
            }
            sent
        };
        self.run(effects);
        sent
    }

    /// `cancelBackgroundTask`: stops the run, marks the row `cancelled` with `reason`.
    pub fn cancel(&self, task_id: &str, reason: &str, notice: CancelNotice) {
        let _ = self.cancel_with(task_id, reason, notice, None, None, false);
    }

    /// `cancelBackgroundTasks`: every running job the selection names is cancelled (its owner
    /// told per `notice`); finished ones are only silenced when `notice` is `Never`. Returns the
    /// ids cancelled.
    pub fn cancel_all(&self, options: &CancelAll) -> Vec<String> {
        let reason = match js_trim(&options.reason) {
            "" => "cancelled".to_owned(),
            reason => reason.to_owned(),
        };
        let execution = options.execution_session_id.as_deref().map(js_trim).filter(|s| !s.is_empty());
        let mut running = Vec::new();
        let mut silenced = Vec::new();
        {
            let mut state = self.lock();
            for task in state.tasks.iter_mut() {
                if options.started_since_ms > 0 && task.started_ms < options.started_since_ms {
                    continue;
                }
                // Scoped teardown is exact: a job with no owner is not claimed by whichever session closes first.
                // A delegated job runs in its bound session; before binding it is its registering session's.
                let selected = match execution {
                    Some(id) => task.meta.session_id.as_deref().filter(|s| !s.is_empty()).or(task.session_id.as_deref()) == Some(id),
                    None => matches_scope(task, &options.scope, false),
                };
                if !selected {
                    continue;
                }
                if is_terminal(&task.status) {
                    if options.notice == CancelNotice::Never && Self::silence_settled(task) {
                        silenced.push(task.session_id.clone().unwrap_or_default());
                    }
                    continue;
                }
                running.push(task.task_id.clone());
            }
        }
        if !silenced.is_empty() {
            self.run(Effects { changed: silenced, ..Effects::default() });
        }
        for id in &running {
            let _ = self.cancel_with(id, &reason, options.notice, options.terminal_reason.clone(), None, false);
        }
        running
    }

    fn cancel_with(
        &self,
        task_id: &str,
        reason: &str,
        notice: CancelNotice,
        terminal_reason: Option<String>,
        scope: Option<&Scope>,
        respect_cancel_block: bool,
    ) -> Option<mixdog_tools::exec::AgentTaskCancellation> {
        use mixdog_tools::exec::AgentTaskCancellation;

        let selected = |task: &&mut Record| task.task_id == task_id && scope.is_none_or(|scope| matches_scope(task, scope, true));
        let mut effects = Effects::default();
        // The row reads cancelled before its run is stopped: a run that wakes to the stop settles as cancelled.
        let mut already_settled = None;
        let (hook, operation) = {
            let mut state = self.lock();
            let task = state.tasks.iter_mut().find(selected)?;
            if is_terminal(&task.status) {
                if notice == CancelNotice::Never && Self::silence_settled(task) {
                    effects.changed.push(task.session_id.clone().unwrap_or_default());
                }
                already_settled = Some(AgentTaskCancellation::AlreadySettled { status: task.status.clone() });
                (None, String::new())
            } else if respect_cancel_block && task.block_task_cancel {
                already_settled = Some(AgentTaskCancellation::Refused {
                    reason: format!(
                        "Error: task {} is waiting for user input and cannot be cancelled with `task cancel`; only the user can answer or dismiss it.",
                        mixdog_protocol::short_note::short_id(task_id)
                    ),
                });
                (None, String::new())
            } else {
                let completion =
                    Completion { error: Some(reason.to_owned()), notify: notice == CancelNotice::Now, terminal_reason, ..Completion::new("cancelled") };
                self.complete_locked(task, completion, &mut effects);
                if task.notify_on_cancel && notice != CancelNotice::Now && task.cancel_state.is_none() {
                    if notice == CancelNotice::Never {
                        task.cancel_state = Some(CancelState::Silent);
                    } else {
                        task.cancel_state = Some(if notice == CancelNotice::PartialOnly { CancelState::PendingPartialOnly } else { CancelState::Pending });
                        let board = self.clone();
                        let id = task.task_id.clone();
                        task.cancel_timer = Some(mixdog_rt::ticker().register(Instant::now() + CANCEL_NOTIFY_GRACE, move || {
                            board.deliver_cancelled(&id);
                        }));
                    }
                }
                (task.cancel.clone(), task.operation.clone())
            }
        };
        if let Some(settled) = already_settled {
            if !effects.changed.is_empty() {
                self.run(effects);
            }
            return Some(settled);
        }
        if let Some(hook) = hook {
            hook();
        }
        self.run(effects);
        Some(AgentTaskCancellation::Cancelled { operation })
    }

    /// `settleCancelledBackgroundTask`: the cancelled run stopped; its deferred report goes out
    /// carrying what it produced.
    pub fn settle_cancelled(&self, task_id: &str, result: Option<TaskResult>) {
        {
            let mut state = self.lock();
            let Some(task) = state.tasks.iter_mut().find(|t| t.task_id == task_id) else { return };
            if task.status != "cancelled" || !matches!(task.cancel_state, Some(CancelState::Pending | CancelState::PendingPartialOnly)) {
                return;
            }
            if result.is_some() {
                task.result = result;
            }
        }
        self.deliver_cancelled(task_id);
    }
}

impl Tasks for JobBoard {
    fn list(&self, scope: &Scope) -> Vec<TaskFacts> {
        self.list_jobs(scope).into_iter().map(|t| TaskFacts { task_id: t.task_id, session_id: t.meta.session_id, tag: t.meta.tag }).collect()
    }
    fn get(&self, task_id: &str, scope: &Scope) -> Option<TaskFacts> {
        JobBoard::get(self, task_id, scope).map(|t| TaskFacts { task_id: t.task_id, session_id: t.meta.session_id, tag: t.meta.tag })
    }
    fn is_active(&self, task_id: &str) -> bool {
        JobBoard::is_active(self, task_id)
    }
    fn cancel(&self, task_id: &str, reason: &str) {
        JobBoard::cancel(self, task_id, reason, CancelNotice::Default);
    }
    fn cancel_owner_close(&self, task_id: &str, reason: &str) {
        JobBoard::cancel(self, task_id, reason, CancelNotice::PartialOnly);
    }
    fn cancel_owned(&self, session_id: &str, reason: &str) {
        self.cancel_all(&CancelAll {
            reason: reason.to_owned(),
            scope: Scope { caller_session_id: Some(session_id.to_owned()), host_pid: None },
            ..CancelAll::default()
        });
    }
    fn cleanup(&self, scope: &Scope, force: bool) -> Cleaned {
        Cleaned { removed: self.cleanup_jobs(scope, force) }
    }
    fn result_delivered(&self, session_id: &str, tag: &str, owner: &str, scope: &Scope) -> bool {
        JobBoard::result_delivered(self, session_id, tag, owner, scope)
    }
    fn forget_lost(&self, session_id: &str, tag: &str, owner: &str) {
        JobBoard::forget_lost(self, session_id, tag, owner);
    }
    fn report_read(&self, task_id: &str, reader: &str) -> Option<String> {
        let state = self.lock();
        let task = state.tasks.iter().find(|t| t.task_id == task_id)?;
        let stands = is_terminal(&task.status) && !report_pending(task) && task.notify_session.as_deref() == Some(reader);
        drop(state);
        stands.then(|| self.appendix_of(task_id).unwrap_or_default())
    }
}

/// `renderBackgroundTask(task, { includeResult })` of a row of a `kind` board: the header (a tool call's names its
/// tool), the identity meta the row carries (`publicTaskMeta`: unset values are left out) and, `with_result`, the run's report.
fn render_task(kind: JobKind, task: &JobSnapshot, activity: Option<&ResponseActivityView>, with_result: bool) -> String {
    use super::stamp::iso_from_ms;
    let mut lines = vec!["background task".to_owned(), format!("task_id: {}", task.task_id), format!("surface: {}", kind.surface())];
    match kind {
        JobKind::ToolCall => lines.push(format!("tool: {}", task.operation)),
        JobKind::Agent if !task.operation.is_empty() && task.operation != "agent" => lines.push(format!("operation: {}", task.operation)),
        JobKind::Agent => {}
    }
    if let Some(label) = task.label.as_deref().filter(|l| !l.is_empty()) {
        lines.push(format!("label: {label}"));
    }
    lines.push(format!("status: {}", task.status));
    if let Some(activity) = activity {
        lines.extend(mixdog_tools::orch::agent::response_activity_lines(activity));
    }
    lines.push(format!("started: {}", iso_from_ms(task.started_ms)));
    if let Some(finished) = task.finished_ms {
        lines.push(format!("finished: {}", iso_from_ms(finished)));
    }
    if let Some(error) = task.error.as_deref().filter(|e| !e.is_empty()) {
        lines.push(format!("error: {error}"));
    }
    let meta = &task.meta;
    for (key, value) in [
        ("tag", &meta.tag),
        ("sessionId", &meta.session_id),
        ("agent", &meta.agent),
        ("provider", &meta.provider),
        ("model", &meta.model),
        ("preset", &meta.preset),
        ("effort", &meta.effort),
    ] {
        if let Some(value) = value.as_deref().filter(|v| !v.is_empty()) {
            lines.push(format!("{key}: {value}"));
        }
    }
    if let Some(fast) = meta.fast {
        lines.push(format!("fast: {fast}"));
    }
    for (key, on) in [("reused", meta.reused), ("respawned", meta.respawned), ("resumed", meta.resumed)] {
        if on {
            lines.push(format!("{key}: true"));
        }
    }
    if !with_result {
        return lines.join("\n");
    }
    let body = task.result.as_ref().and_then(TaskResult::content).filter(|c| !c.is_empty());
    match body {
        Some(body) => {
            lines.push(String::new());
            lines.push(body.to_owned());
        }
        None if task.status == "completed" && task.error.as_deref().is_none_or(str::is_empty) => {
            lines.push(String::new());
            lines.push("(no result body — use read for full output)".to_owned());
        }
        None => {}
    }
    lines.join("\n")
}

/// The images a row's structured result keeps beside its text (`images`: a tool call's, each `{ mimeType, data }` with the
/// data in base64), as the parts a `task` read gives after the text.
fn images_of(task: &JobSnapshot) -> Vec<mixdog_core_api::domain::tool::ToolPart> {
    use base64::Engine;
    let Some(TaskResult::Json(result)) = &task.result else { return Vec::new() };
    let image = |image: &Value| {
        let data = base64::engine::general_purpose::STANDARD.decode(image["data"].as_str()?).ok()?;
        let mime = image["mimeType"].as_str()?.to_owned();
        Some(mixdog_core_api::domain::tool::ToolPart::Image { mime, data: mixdog_core_api::domain::tool::ImageData::Bytes(data), width: None, height: None })
    };
    result["images"].as_array().into_iter().flatten().filter_map(image).collect()
}

/// The board's rows as the `task` tool lists, reads and cancels them (Node `task-tool.mjs` over the
/// `surface: 'agent'` rows of `background-tasks.mjs`), under the board's surface.
#[async_trait::async_trait]
impl mixdog_tools::exec::AgentTasks for JobBoard {
    fn surface(&self) -> &'static str {
        self.inner.kind.surface()
    }

    fn list(&self, owner: &ThreadId) -> Vec<mixdog_tools::exec::AgentTaskRow> {
        let scope = Scope { caller_session_id: Some(owner.as_str().to_owned()), host_pid: None };
        self.list_jobs(&scope)
            .into_iter()
            .map(|t| mixdog_tools::exec::AgentTaskRow { task_id: t.task_id, operation: t.operation, label: t.label, status: t.status, error: t.error })
            .collect()
    }

    fn view(&self, owner: &ThreadId, task_id: &str) -> Option<mixdog_tools::exec::AgentTaskView> {
        let scope = Scope { caller_session_id: Some(owner.as_str().to_owned()), host_pid: None };
        let (task, allow_live) = self.get_scoped(task_id, &scope)?;
        let activity = allow_live.then(|| self.live_response_activity(&task)).flatten();
        let images = images_of(&task);
        let mut text = render_task(self.inner.kind, &task, activity.as_ref(), true);
        if task.is_terminal()
            && let Some(rest) = self.appendix_of(task_id).filter(|rest| !rest.is_empty())
        {
            text = format!("{text}\n\n{rest}");
        }
        Some(mixdog_tools::exec::AgentTaskView {
            text,
            head: render_task(self.inner.kind, &task, activity.as_ref(), false),
            operation: task.operation,
            status: task.status,
            images,
        })
    }

    fn tagged(&self, owner: &ThreadId, tag: &str) -> Option<String> {
        let scope = Scope { caller_session_id: Some(owner.as_str().to_owned()), host_pid: None };
        self.list_jobs(&scope).into_iter().rfind(|t| t.meta.tag.as_deref() == Some(js_trim(tag))).map(|t| t.task_id)
    }

    fn cancel(&self, owner: &ThreadId, task_id: &str, reason: &str) -> Option<mixdog_tools::exec::AgentTaskCancellation> {
        let scope = Scope { caller_session_id: Some(owner.as_str().to_owned()), host_pid: None };
        self.cancel_with(task_id, reason, CancelNotice::Default, None, Some(&scope), true)
    }

    fn reports_later(&self, task_id: &str) -> bool {
        self.lock().tasks.iter().any(|t| t.task_id == task_id && report_pending(t))
    }

    fn acknowledge(&self, task_id: &str) {
        JobBoard::acknowledge(self, task_id);
    }
}
