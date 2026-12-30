//! What a worker's turn borrows from the session side (WP-SESSION implements these): the
//! session manager's ask, the turn review, the worker rows, the turn stream, resource admission
//! and the owner's inbox. Each is one Node collaborator of `createSpawnRunner`,
//! `createJobStarter` and `createWorkerTurns`; the decisions around them are the port.

use std::sync::Arc;

use crate::cancel::Cancel;
use crate::env::Yielder;
use async_trait::async_trait;
use serde_json::Value;

use super::stages::StageCallback;
use crate::response::Termination;

type TerminalResultCallback = dyn Fn(&TurnResult) + Send + Sync;
type SubmittedCallback = dyn Fn(&str) + Send + Sync;

/// What a finished ask hands its caller: the fields the flow reads of Node's result.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct TurnResult {
    pub content: String,
    /// The whole report when the ask carried earlier answers (`reportContent`).
    pub report_content: Option<String>,
    /// `terminationReason`: set for a finish without an answer only.
    pub termination: Option<Termination>,
    pub iterations: u32,
    pub tool_calls_total: u64,
    /// `stopReason ?? stop_reason`.
    pub stop_reason: Option<String>,
}

impl TurnResult {
    /// `turnReportText`: the report of earlier answers when the ask carried them, else its content.
    pub fn report_text(&self) -> &str {
        self.report_content.as_deref().unwrap_or(&self.content)
    }
}

/// A turn that threw.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct TurnError {
    pub message: String,
    /// `error.carriedReport`: the answers the turn went on past.
    pub carried_report: Option<String>,
    /// `error.partialHandoff`: the text a canonical turn read off its own transcript.
    pub partial_handoff: Option<String>,
    /// What the owner must learn beside the failure (the background shell jobs a stall stopped), kept apart from
    /// `message` so the presentation of the message cannot drop it.
    pub notes: Vec<String>,
    /// A worker's wake ([`TurnKind::Wake`]) found another turn of its session taking the completions it was for: nothing ran,
    /// and its job leaves no report.
    pub wake_taken: bool,
}

impl TurnError {
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into(), ..Self::default() }
    }

    /// The failure as plain text for a caller that shows it unpresented: the message, then each note.
    pub fn text_with_notes(&self) -> String {
        self.notes.iter().fold(self.message.clone(), |text, note| format!("{text} {note}"))
    }
}

/// A tool result message of the turn (`onToolResult`).
#[derive(Clone, Default, PartialEq, Debug)]
pub struct ToolResultMessage {
    /// `message.uiDiff`, when it is a string.
    pub ui_diff: Option<String>,
}

pub type NotifyFn = Arc<dyn Fn(&str, &Value) -> bool + Send + Sync>;

/// The callbacks a turn is given (Node `turnHooks`).
#[derive(Clone)]
pub struct TurnHooks {
    pub submission_id: String,
    /// `workerNotifyFn(sessionId)`: tool completions the worker's own tools produce.
    pub notify: NotifyFn,
    pub on_tool_result: Arc<dyn Fn(&ToolResultMessage) + Send + Sync>,
    /// Set for a job's turn only.
    pub on_terminal_result: Option<Arc<TerminalResultCallback>>,
    /// Set for a job's turn only: told the id of the turn this request started, once the session started it. The job's
    /// cancellation stops that turn and no other.
    pub on_submitted: Option<Arc<SubmittedCallback>>,
    /// Set for a job's turn only: told each stage the turn enters before the session started it.
    pub on_stage: Option<Arc<StageCallback>>,
    /// Parent agent task id executing this worker turn, propagated to descendant tool calls.
    pub parent_task_id: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TurnKind {
    /// A fresh worker's first turn.
    Spawn,
    /// A follow-up turn of a reused worker: a session that runs in-process is first brought to
    /// the current settings and its agent's current permission (`reconcileAgentSession`,
    /// `followAgentPermission`).
    Send,
    /// A reused worker's own continuation, run because a background completion was queued while it was idle: the turn's
    /// input is the queued completions, never its empty prompt.
    Wake,
}

/// One turn to run on a worker session.
#[derive(Clone)]
pub struct TurnRequest {
    pub kind: TurnKind,
    pub session_id: String,
    /// The text; the host combines it with `attachments` (`handoffContent`).
    pub prompt: String,
    pub attachments: Vec<Value>,
    pub context: Option<Value>,
    pub cwd: String,
    /// The trusted text a routine's skill is selected from (`skillSelection`).
    pub skill_selection: Option<String>,
    pub hooks: TurnHooks,
    /// The job's admitted slot, for the loop to hand back during provider requests.
    pub slot: Option<Arc<dyn Yielder>>,
    /// The job's cancellation: it ends every wait of the turn before the session started it.
    pub cancel: Option<Cancel>,
}

/// One assistant row a session gained during a turn, as text: its own content and, when that is
/// blank, the visible text inside its provider replay envelope.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct AssistantText {
    pub content: String,
    pub replay: String,
}

/// A task a session started that still runs and whose end wakes it (`awaitingBackgroundWork` counts it): the id `task`
/// takes, its surface (`agent`, `tool`, `shell`), what it runs and, of a shell command, for how long.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct RunningTask {
    pub task_id: String,
    pub surface: String,
    pub label: String,
    pub running_ms: Option<u64>,
}

/// The background shell jobs a timeout reap stopped (`takeStoppedShellJobs`): `stopped` are
/// confirmed gone, `stopping` were killed but their processes are not yet confirmed gone.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct StoppedShellJobs {
    pub stopped: Vec<String>,
    pub stopping: Vec<String>,
}

/// The session manager, as a worker's turn uses it.
#[async_trait]
pub trait TurnSessions: Send + Sync {
    /// `takeStoppedShellJobs(sessionId)`: the shells the progress watchdog's stop of this
    /// session's turn ended, read once for the owner's handoff. None by default.
    fn take_stopped_shell_jobs(&self, _session_id: &str) -> StoppedShellJobs {
        StoppedShellJobs::default()
    }
    /// `session.messages.length` (`resolveHandoffMessageStartIndex`), read from the store.
    async fn message_count(&self, session_id: &str) -> usize;
    /// The assistant rows appended from message index `start` on, read from the store.
    async fn assistant_texts(&self, session_id: &str, start: usize) -> Vec<AssistantText>;
    /// `notDoneReport(session)`: the lines naming what the agent's own todo list leaves undone.
    fn not_done_report(&self, session_id: &str) -> String;
    /// `whileTurnDispatched(sessionId, …)` around the route that runs the turn: the canonical
    /// session runtime when the session has one, else the in-process manager's ask.
    async fn run_turn(&self, request: TurnRequest) -> Result<TurnResult, TurnError>;
    /// `mgr.unloadSessionRuntime`: releases the process-local state of a session whose turn is over.
    fn unload_runtime(&self, session_id: &str, reason: &str);
    /// The tasks the worker `session_id` started that still run, in the order they started. None by default.
    fn running_tasks(&self, _session_id: &str) -> Vec<RunningTask> {
        Vec::new()
    }
    /// What the worker `session_id` reports reaches `owner_session_id`: a value the worker marks sensitive, now or
    /// later, is the owner's to redact too (`carrySensitiveValues`). Nothing by default.
    fn carry_marks(&self, _session_id: &str, _owner_session_id: &str) {}
    /// `text` with the values `session_id` marked sensitive as the marker (`redactSensitiveText`). Unchanged by default.
    fn redact_text(&self, _session_id: &str, text: &str) -> String {
        text.to_owned()
    }
}

/// `emitSubagentEvent`.
pub trait SubagentEvents: Send + Sync {
    fn start(&self, agent: &str, session_id: &str, tag: &str);
    fn stop(&self, agent: &str, session_id: &str, tag: &str, status: &str);
}

/// One turn's review of the worker's edits, handed to the owner when the turn completes.
pub trait ReviewHandle: Send + Sync {
    /// Idempotent: the first call hands the patches over.
    fn complete(&self, patches: Vec<String>);
}

/// `beginAgentTurnReview`.
pub trait TurnReviews: Send + Sync {
    fn begin(&self, owner_session_id: &str, session_id: &str, tag: &str, agent: &str) -> Box<dyn ReviewHandle>;
}

/// `notifySessionCompletion(owner, text, meta)`: delivers a completion card to an owner session;
/// `false` when it could not.
pub trait OwnerNotify: Send + Sync {
    fn notify(&self, owner_session_id: &str, text: &str, meta: &Value) -> bool;
}

/// The worker's own queue of tool completions (`enqueueCompletionMessage`).
pub trait WorkerInbox: Send + Sync {
    /// Queues the completion for the worker's next model-call boundary; `false` when nothing queued.
    fn enqueue_completion(&self, session_id: &str, text: &str, meta: &Value) -> bool;
}

/// A slot in the agent lane (`resourceAdmission`). Work runs while it is held; the host scopes
/// the lease to the work it admits (`runWithLease`).
#[async_trait]
pub trait Lease: Send {
    async fn release(self: Box<Self>);
    /// The handle the loop hands the slot back through while a provider request is in flight
    /// (`runYielded`).
    fn yielder(&self) -> Arc<dyn Yielder>;
}

#[async_trait]
pub trait Admission: Send + Sync {
    /// Waits for a slot; `cancel` abandons the wait, and its reason is the error.
    async fn acquire(&self, label: &str, owner_key: Option<&str>, cancel: &Cancel) -> Result<Box<dyn Lease>, String>;
}

/// `recordAgentTaskStart`: the tool call that started a job owns it.
pub trait TaskStarts: Send + Sync {
    fn record(&self, tool_call_id: &str, task_id: &str);

    /// `takeAgentTaskStarts`: the task ids tool call `tool_call_id` started, forgotten once taken.
    fn take(&self, _tool_call_id: &str) -> Vec<String> {
        Vec::new()
    }
}

/// The store the agent tool records into, for the tool batch to take from (Node's `agent-task-starts.mjs` is a module-level map).
static CALL_STARTS: std::sync::Mutex<Option<Arc<dyn TaskStarts>>> = std::sync::Mutex::new(None);

/// Binds the store `assemble` wired, replacing an earlier one.
pub fn bind_call_starts(starts: Arc<dyn TaskStarts>) {
    *CALL_STARTS.lock().unwrap_or_else(|p| p.into_inner()) = Some(starts);
}

/// The task ids an `agent` tool call started; none when no store is bound.
pub fn take_call_starts(tool_call_id: &str) -> Vec<String> {
    let starts = CALL_STARTS.lock().unwrap_or_else(|p| p.into_inner()).clone();
    starts.map(|s| s.take(tool_call_id)).unwrap_or_default()
}

/// A turn started on a worker session (`onTurnStart`).
#[derive(Clone, Default, PartialEq, Debug)]
pub struct TurnStart {
    pub turn_id: String,
    pub started_at_ms: i64,
    pub submission_ids: Vec<String>,
    /// The route the session admitted the turn with (`provider`, `model`, `effort`, `fast`): the turn runs on it and
    /// its job reports it.
    pub route: serde_json::Map<String, serde_json::Value>,
}

const SHOWN_ROUTE_KEYS: [&str; 4] = ["provider", "model", "effort", "fast"];

/// The route a turn admitted with `pick` (a held `pendingRoute`) runs on, or `None` when it names no provider and model.
pub fn pick_route(pick: &Value) -> Option<serde_json::Map<String, Value>> {
    let named = |key: &str| pick.get(key).and_then(Value::as_str).is_some_and(|v| !v.is_empty());
    if !named("provider") || !named("model") {
        return None;
    }
    Some(serde_json::Map::from_iter([
        ("provider".to_owned(), pick["provider"].clone()),
        ("model".to_owned(), pick["model"].clone()),
        ("effort".to_owned(), pick.get("effectiveEffort").cloned().unwrap_or(Value::Null)),
        ("fast".to_owned(), Value::Bool(pick.get("fast") == Some(&Value::Bool(true)))),
    ]))
}

/// The route an agent's session shows (`provider`, `model`, `effort`, `fast`): what its running turn runs on, else what
/// its next turn will. `turn` is `Some(pick)` while a turn runs: the pick it was admitted with until the session took it
/// (`ControlCell::running_pick`), then `None`: the session's own route, which a quota hop moves. An idle session's next
/// turn admits its held pick, else runs on its own route; a closed one runs no next turn and shows its own.
pub fn shown_route(session: &serde_json::Map<String, Value>, turn: Option<Option<&Value>>) -> serde_json::Map<String, Value> {
    let pick = match turn {
        Some(admitted) => admitted,
        None => session.get("pendingRoute").filter(|_| session.get("closed") != Some(&Value::Bool(true))),
    };
    pick.and_then(pick_route).unwrap_or_else(|| SHOWN_ROUTE_KEYS.into_iter().filter_map(|key| Some((key.to_owned(), session.get(key)?.clone()))).collect())
}

/// A turn's outcome (`onTurnSettled`).
#[derive(Clone, Default, PartialEq, Debug)]
pub struct TurnOutcome {
    pub turn_id: String,
    /// `status === 'done'`: the turn finished; otherwise it was stopped or failed.
    pub done: bool,
    pub result: Option<TurnResult>,
    /// The progress watchdog stopped the turn (`isAgentProgressWatchdogAbortError(abortCause)`).
    pub stalled: bool,
    /// The turn ended in [`crate::run::AgentError::CompactFailed`].
    pub compact_failed: bool,
    /// The core's stop cut the turn: the next start tells the owner, as after a crash.
    pub core_stopped: bool,
    /// A later turn starts from the session's queue unasked: a follow-up queued behind this turn that it did not take as
    /// steering runs next. A queue left with only what waits for a decision (a slash command, a held prompt) starts none.
    pub queued: bool,
    /// The client submission ids the turn ran: those it started with and those it took as steering.
    pub submissions: Vec<String>,
}

pub trait TurnListener: Send + Sync {
    fn turn_started(&self, start: TurnStart);
    /// The turn's outcome while its session still holds the run, before [`Self::turn_settled`]: what the run's end must not
    /// be read without (a worker row's final status) is written here.
    fn turn_ending(&self, _outcome: &TurnOutcome) {}
    fn turn_settled(&self, outcome: TurnOutcome);
    /// The prompts queued under these client submission ids left the session's queue, and no turn runs them.
    fn follow_ups_dropped(&self, _submissions: &[String]) {}
}

pub type Unobserve = Box<dyn FnOnce() + Send>;

/// The route that runs a worker session's turns (the canonical runtime, else the manager's ask
/// loop), as `observeSessionTurns` reports them.
pub trait TurnSource: Send + Sync {
    /// `None` when that route reports no turns.
    fn observe_session_turns(&self, session_id: &str, listener: Arc<dyn TurnListener>) -> Option<Unobserve>;
}

/// What the session knows of a worker by id.
pub trait SessionNames: Send + Sync {
    fn tag_for_session(&self, session_id: &str) -> Option<String>;
    fn agent(&self, session_id: &str) -> Option<String>;
}

/// A change to a worker's row (`upsertWorkerSessionDeferred`'s patch). Absent fields stay.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct RowUpdate {
    pub status: Option<String>,
    pub stage: Option<String>,
    /// `Some(None)` clears it.
    pub task_id: Option<Option<String>>,
    pub turn_started_at: Option<String>,
    pub finished_at: Option<String>,
    pub failure_reason: Option<String>,
    /// The task whose end the owner has not stored yet: written with the end itself, so a process that dies in between leaves
    /// the next one to tell it ([`ReportSettled`](crate::agent_tool::board::ReportSettled) lets go of it).
    pub report_owed: Option<String>,
}

#[async_trait]
pub trait WorkerRows: Send + Sync {
    fn upsert(&self, session_id: &str, tag: Option<&str>, update: RowUpdate);
    /// What [`Self::upsert`] and [`SessionNames`] read of `session_id` stays at hand until the returned guard drops: a
    /// dispatch takes it before its turn, whose row writes come from the turn's events with nothing to await.
    async fn hold(&self, _session_id: &str) -> Box<dyn Send> {
        Box::new(())
    }
}
