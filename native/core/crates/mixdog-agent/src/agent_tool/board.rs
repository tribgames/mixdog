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
use std::time::Duration;
use std::time::Instant;

use mixdog_js::js_trim;
use mixdog_protocol::ThreadId;
use mixdog_rt::TaskClass;
use mixdog_rt::ticker::TimerHandle;
use mixdog_tools::exec::TaskNotifier;
use mixdog_tools::orch::agent::TaskResult;
use serde_json::Value;

use super::error_text::ErrorText;
use super::error_text::PlainErrorText;
use super::flow::stages::TurnStage;
use super::host::Cleaned;
use super::host::TaskFacts;
use super::host::Tasks;
use super::scope::Scope;
use crate::env::Clock;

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
    Silent,
    Delivered,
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
    acknowledged: bool,
    /// `callerSessionId || routingSessionId`: the scope key.
    session_id: Option<String>,
    host_pid: Option<u64>,
    /// Receives the completion.
    notify_session: Option<String>,
    meta: JobMeta,
    notify_on_cancel: bool,
    cancel: Option<Arc<dyn Fn() + Send + Sync>>,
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

fn escape_field(value: &str) -> String {
    value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn field(name: &str, value: &str) -> String {
    format!("<{name}>{}</{name}>", escape_field(value))
}

/// `renderAgentCompletionEnvelope`.
pub fn render_agent_completion(task_id: &str, tag: &str, status: &str, result: &str, error: &str, detail: &str) -> String {
    let who = if tag.is_empty() { task_id } else { tag };
    render_completion(task_id, tag, status, &format!("Agent \"{who}\""), result, error, detail)
}

/// The `<task-notification>` of a finished row whose summary names it as `subject`.
fn render_completion(task_id: &str, tag: &str, status: &str, subject: &str, result: &str, error: &str, detail: &str) -> String {
    let outcome = if matches!(status, "cancelled" | "canceled") {
        "was cancelled"
    } else if status.is_empty() {
        "completed"
    } else {
        status
    };
    let detail = if detail.is_empty() { String::new() } else { format!(" ({detail})") };
    let mut lines = vec!["<task-notification>".to_owned(), field("task-id", task_id)];
    if !tag.is_empty() {
        lines.push(field("tag", tag));
    }
    lines.push(field("status", status));
    lines.push(field("summary", &format!("{subject} {outcome}{detail}")));
    if !result.is_empty() {
        lines.push(format!("<result>\n{result}\n</result>"));
    }
    if status == "failed" && !error.is_empty() {
        lines.push(field("error", error));
    }
    lines.push("</task-notification>".to_owned());
    lines.join("\n")
}

/// `resultTextForTask`.
fn body_of(task: &Record) -> String {
    if let Some(text) = task.result_text.as_deref().filter(|t| !t.is_empty()) {
        return text.to_owned();
    }
    match &task.result {
        Some(TaskResult::Content(content)) => content.clone(),
        Some(TaskResult::Json(value)) => task
            .render
            .as_ref()
            .map(|render| render(value))
            .filter(|rendered| !rendered.is_empty())
            .unwrap_or_else(|| serde_json::to_string_pretty(value).unwrap_or_default()),
        None => String::new(),
    }
}

/// The authored body of an agent task (`content` on a JSON result, else `body_of`).
fn authored_agent_body(task: &Record) -> String {
    let authored = task.result.as_ref().filter(|result| matches!(result, TaskResult::Json(_))).and_then(TaskResult::content).map(str::to_owned);
    authored.unwrap_or_else(|| body_of(task))
}

fn has_cancel_output(kind: JobKind, task: &Record) -> bool {
    match kind {
        JobKind::ToolCall => !body_of(task).is_empty(),
        JobKind::Agent => !authored_agent_body(task).is_empty(),
    }
}

/// `renderBackgroundTaskNotification` for the board's surface. A tool call's reads as that tool's call, with its result.
fn notification_of(kind: JobKind, task: &Record) -> String {
    if kind == JobKind::ToolCall {
        let error = task.error.as_deref().unwrap_or_default();
        let detail = if task.status == "cancelled" { error } else { "" };
        return render_completion(&task.task_id, "", &task.status, &format!("Tool call \"{}\"", task.operation), &body_of(task), error, detail);
    }
    // An agent's authored `content` is the notification's body; the renderer serves views only.
    let body = authored_agent_body(task);
    let appendix = task.appendix.as_ref().map(|f| f(task.meta.session_id.as_deref())).unwrap_or_default();
    let result = if appendix.is_empty() { body } else { [body, appendix].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n\n") };
    let tag = task.meta.tag.clone().filter(|t| !t.is_empty()).or_else(|| task.label.clone()).unwrap_or_default();
    let error = task.error.as_deref().unwrap_or_default();
    let detail = if task.status == "cancelled" {
        error.to_owned()
    } else if let Some(prior) = task.meta.continues_task_id.as_deref().filter(|s| !s.is_empty()) {
        format!("auto-resumed after failed task {prior}")
    } else {
        String::new()
    };
    render_agent_completion(&task.task_id, &tag, &task.status, &result, error, &detail)
}

struct Outgoing {
    session: String,
    task_id: String,
    status: String,
    text: String,
    hop: u32,
}

#[derive(Default)]
struct State {
    tasks: Vec<Record>,
    seq: u64,
    lost: Lost,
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
fn note_evicted(lost: &mut Lost, task: &Record) {
    let Some(session) = task.meta.session_id.clone().filter(|s| !s.is_empty()) else { return };
    let delivered = task.status == "cancelled" || task.notified_with_body || task.acknowledged;
    let owner = owner_of(task);
    let tag = task.meta.tag.clone().filter(|t| !t.is_empty() && !task.tag_superseded).map(|tag| (owner.clone(), tag));
    if delivered {
        lost.sessions.retain(|(_, lost)| *lost != session);
        if let Some(key) = tag {
            lost.tags.remove(&key);
        }
    } else {
        if let Some(key) = tag {
            lost.tags.insert(key, session.clone());
        }
        lost.sessions.insert((owner, session));
    }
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
    /// Woken after every row change, for [`JobBoard::wait_terminal`].
    changed: tokio::sync::Notify,
    state: Mutex<State>,
    /// The completions handed to the notifier that it has not taken yet, as (session, task id). Locked under `state`.
    /// A row can be pruned while its completion is still on its way to the owner.
    delivering: Mutex<Vec<(String, String)>>,
}

/// One entry of `Inner::delivering`, taken out when the notifier took the completion (or its task ended without).
struct Delivering {
    inner: Arc<Inner>,
    entry: (String, String),
}

impl Drop for Delivering {
    fn drop(&mut self) {
        let mut delivering = self.inner.delivering.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(at) = delivering.iter().position(|entry| *entry == self.entry) {
            delivering.swap_remove(at);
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
}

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
                changed: tokio::sync::Notify::new(),
                state: Mutex::new(State::default()),
                delivering: Mutex::new(Vec::new()),
            }),
        }
    }

    /// `noteCommandToolSettled(cwd)`: runs when a job that worked in a directory finishes, in
    /// any way (its files may have changed after its turn sealed). Set once, before jobs run.
    pub fn on_command_settled(&self, listener: NameListener) {
        let _ = self.inner.command_settled.set(listener);
    }

    /// How a job's error reads on its row and in its notice (`presentErrorText`); the plain
    /// rules by default. Set once, before jobs run.
    pub fn set_error_text(&self, text: Arc<dyn ErrorText>) {
        let _ = self.inner.error_text.set(text);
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

    fn run(&self, effects: Effects) {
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
        let surface = self.inner.kind.surface();
        for out in effects.send {
            let delivering = Delivering { inner: self.inner.clone(), entry: (out.session.clone(), out.task_id.clone()) };
            let Some(notifier) = self.inner.notifier.clone() else { continue };
            drop(mixdog_rt::spawn("agent-job-notify", TaskClass::Work, async move {
                let _delivering = delivering;
                notifier.finished_at_hop(&ThreadId::from(out.session.as_str()), surface, &out.task_id, &out.status, out.text, out.hop).await;
            }));
        }
    }

    /// `pruneTasks`: rows finished more than the TTL ago (all rows when `force`) inside `scope`,
    /// then the oldest finished rows beyond the cap.
    fn prune(&self, state: &mut State, scope: &Scope, force: bool) {
        let now = self.now();
        let State { tasks, lost, .. } = state;
        tasks.retain(|t| {
            let expired = force || t.finished_ms.is_some_and(|f| f > 0 && now - f > TASK_TTL_MS);
            let evict = expired && matches_scope(t, scope, true);
            if evict {
                note_evicted(lost, t);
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
            let State { tasks, lost, .. } = state;
            tasks.retain(|t| {
                let evict = t.task_id == id;
                if evict {
                    note_evicted(lost, t);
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
                let kind = match self.inner.kind {
                    JobKind::Agent => "agent",
                    JobKind::ToolCall => "call",
                };
                let id = format!("task_{kind}_{}_{}", base36(self.now().max(0) as u64), base36(state.seq));
                if !exists(state, &id) {
                    break Ok(id);
                }
            },
        }
    }

    pub fn register(&self, job: NewJob) -> Result<String, String> {
        let mut state = self.lock();
        self.prune(&mut state, &Scope::default(), false);
        let id = self.allocate_id(&mut state, job.task_id.as_deref())?;
        let registered = self.now();
        let started = match job.started_at_ms {
            Some(requested) if requested > 0 => requested.min(registered),
            _ => registered,
        };
        let session_id = job.owner.caller_session_id.clone().filter(|s| !s.is_empty());
        let notify_session = session_id.clone().or_else(|| job.owner.owner_session_id.clone().filter(|s| !s.is_empty()));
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
            acknowledged: false,
            session_id: session_id.clone(),
            host_pid: job.owner.host_pid.filter(|p| *p > 0),
            notify_session,
            meta: job.meta,
            notify_on_cancel: job.notify_on_cancel,
            cancel: job.cancel,
            cancel_state: None,
            cancel_timer: None,
            hop: 0,
            appendix: None,
            cwd: job.cwd.filter(|c| !c.is_empty()),
            terminal_reason: None,
            render: job.render,
            turn_stage: None,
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
        let task_id = self.register(job)?;
        let board = self.clone();
        let id = task_id.clone();
        let run = run(task_id.clone());
        drop(mixdog_rt::spawn("agent-job", TaskClass::Work, async move {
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

    /// `getBackgroundTask(id, { surface: 'agent', context })`.
    pub fn get(&self, task_id: &str, scope: &Scope) -> Option<JobSnapshot> {
        let mut state = self.lock();
        self.prune(&mut state, &Scope::default(), false);
        state.tasks.iter().find(|t| t.task_id == js_trim(task_id)).filter(|t| matches_scope(t, scope, true)).map(Self::snapshot)
    }

    /// `listBackgroundTasks({ surface: 'agent', context })`, oldest first.
    pub fn list_jobs(&self, scope: &Scope) -> Vec<JobSnapshot> {
        let mut state = self.lock();
        self.prune(&mut state, scope, false);
        state.tasks.iter().filter(|t| matches_scope(t, scope, true)).map(Self::snapshot).collect()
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
        let sent = delivering.iter().filter(|(session, _)| session == session_id).map(|(_, task)| task.clone());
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
    /// [`JobBoard::busy_count`] for the session's own scope (its session id, no process, so no
    /// worker is asked).
    pub fn running_count(&self, session_id: &str) -> u64 {
        self.busy_count(&Scope { caller_session_id: Some(session_id.to_owned()), host_pid: None }, &|_| None)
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
            Some(task) if task.status == "running" => false,
            Some(task) => task.status == "cancelled" || task.notified_with_body || task.acknowledged,
        }
    }

    /// `lostResults.delete(sessionId)`: the agent `session_id` was closed or is gone. No result is lost by it or to it any
    /// more, nor by `owner`'s `tag` (either may be empty).
    pub fn forget_lost(&self, session_id: &str, tag: &str, owner: &str) {
        let mut state = self.lock();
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

    /// `mergeJobMeta`: a later update to a job's identity fields.
    pub fn update_meta(&self, task_id: &str, update: impl FnOnce(&mut JobMeta)) {
        let mut state = self.lock();
        let Some(task) = state.tasks.iter_mut().find(|t| t.task_id == task_id) else { return };
        let tag = task.meta.tag.clone();
        update(&mut task.meta);
        if let Some(label) = task.meta.tag.clone().filter(|t| !t.is_empty()).or_else(|| task.meta.session_id.clone().filter(|s| !s.is_empty())) {
            task.label = Some(label);
        }
        if task.meta.tag != tag {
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
        let latest = state
            .tasks
            .iter()
            .filter(|t| t.meta.session_id.as_deref() == Some(id))
            .fold(None::<&Record>, |best, task| if best.is_none_or(|b| task.started_ms >= b.started_ms) { Some(task) } else { best })?;
        (latest.status == "failed").then(|| latest.task_id.clone())
    }

    /// `notifyTaskCompletion`: exactly once with a body (a header-only preview may precede).
    fn notify_locked(&self, task: &mut Record, effects: &mut Effects) -> bool {
        if !is_terminal(&task.status) || task.acknowledged {
            return false;
        }
        if matches!(task.cancel_state, Some(CancelState::Pending | CancelState::PendingPartialOnly | CancelState::Silent)) {
            return false;
        }
        let has_body = !body_of(task).is_empty();
        if task.notified_with_body || (task.notified && !has_body) {
            return false;
        }
        let (Some(session), Some(_)) = (task.notify_session.clone(), &self.inner.notifier) else { return false };
        self.inner.delivering.lock().unwrap_or_else(|p| p.into_inner()).push((session.clone(), task.task_id.clone()));
        let text = notification_of(self.inner.kind, task);
        effects.send.push(Outgoing { session, task_id: task.task_id.clone(), status: task.status.clone(), text, hop: task.hop });
        task.notified = true;
        task.notified_with_body |= has_body;
        true
    }

    fn complete_locked(&self, task: &mut Record, completion: Completion, effects: &mut Effects) -> bool {
        if is_terminal(&task.status) {
            return false;
        }
        task.status = normalize_status(&completion.status);
        task.finished_ms = Some(self.now());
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
        if completion.notify {
            self.notify_locked(task, effects);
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

    /// A running job whose work found nothing to run and never reached its session leaves the board as if it had never
    /// been listed: nobody is told, and the newest earlier job of its owner's tag holds the tag again.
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
            task.session_id.unwrap_or_default()
        };
        self.run(Effects { changed: vec![changed], ..Effects::default() });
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
                    self.notify_locked(task, &mut effects);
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
        if let Some(task) = self.lock().tasks.iter_mut().find(|t| t.task_id == task_id).filter(|t| is_terminal(&t.status)) {
            task.acknowledged = true;
            task.notified = true;
            task.notified_with_body = true;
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

    fn deliver_cancelled(&self, task_id: &str) -> bool {
        let mut effects = Effects::default();
        let sent = {
            let mut state = self.lock();
            let Some(task) = state.tasks.iter_mut().find(|t| t.task_id == task_id) else { return false };
            if task.cancel_state == Some(CancelState::PendingPartialOnly) && !has_cancel_output(self.inner.kind, task) {
                Self::resolve_pending(task, CancelState::Silent);
                false
            } else {
                Self::resolve_pending(task, CancelState::Delivered) && self.notify_locked(task, &mut effects)
            }
        };
        self.run(effects);
        sent
    }

    /// `cancelBackgroundTask`: stops the run, marks the row `cancelled` with `reason`.
    pub fn cancel(&self, task_id: &str, reason: &str, notice: CancelNotice) {
        let _ = self.cancel_with(task_id, reason, notice, None, None);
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
                    if options.notice == CancelNotice::Never {
                        Self::resolve_pending(task, CancelState::Silent);
                    }
                    continue;
                }
                running.push(task.task_id.clone());
            }
        }
        for id in &running {
            let _ = self.cancel_with(id, &reason, options.notice, options.terminal_reason.clone(), None);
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
    ) -> Option<mixdog_tools::exec::AgentTaskCancellation> {
        use mixdog_tools::exec::AgentTaskCancellation;

        let selected = |task: &&mut Record| task.task_id == task_id && scope.is_none_or(|scope| matches_scope(task, scope, true));
        let mut effects = Effects::default();
        // The row reads cancelled before its run is stopped: a run that wakes to the stop settles as cancelled.
        let (hook, operation) = {
            let mut state = self.lock();
            let task = state.tasks.iter_mut().find(selected)?;
            if is_terminal(&task.status) {
                if notice == CancelNotice::Never {
                    Self::resolve_pending(task, CancelState::Silent);
                }
                return Some(AgentTaskCancellation::AlreadySettled { status: task.status.clone() });
            }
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
        };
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
}

/// `renderBackgroundTask(task, { includeResult: true })` of a row of a `kind` board: the header (a tool call's names its
/// tool), the identity meta the row carries (`publicTaskMeta`: unset values are left out) and the run's report.
fn render_task(kind: JobKind, task: &JobSnapshot) -> String {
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

/// The board's rows as the `task` tool lists, reads, waits for and cancels them (Node `task-tool.mjs` over the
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
        let task = JobBoard::get(self, task_id, &scope)?;
        let images = images_of(&task);
        Some(mixdog_tools::exec::AgentTaskView { text: render_task(self.inner.kind, &task), operation: task.operation, status: task.status, images })
    }

    async fn settled(&self, task_id: &str) {
        self.wait_terminal(task_id).await;
    }

    fn cancel(&self, owner: &ThreadId, task_id: &str, reason: &str) -> Option<mixdog_tools::exec::AgentTaskCancellation> {
        let scope = Scope { caller_session_id: Some(owner.as_str().to_owned()), host_pid: None };
        self.cancel_with(task_id, reason, CancelNotice::Default, None, Some(&scope))
    }

    fn acknowledge(&self, task_id: &str) {
        JobBoard::acknowledge(self, task_id);
    }
}
