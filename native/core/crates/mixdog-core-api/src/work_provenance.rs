//! Durable launch provenance, scoped admission fencing, honest stop outcomes, and
//! completion-wake suppression contracts for turn-scoped undo operations.

use std::fmt;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

/// What the task ids of tool calls that went on in the background start with.
pub const TOOL_CALL_PREFIX: &str = "task_call_";

/// Category of background or delegated work tracked by launch provenance.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkKind {
    AgentTask,
    ShellJob,
}

/// Durable lifecycle state of an admitted piece of work.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkState {
    Admitted,
    Running,
    Completed,
    Failed,
    Cancelled,
}

impl WorkState {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }
}

/// What ends a [`WorkLease`]: the store that counts them.
pub trait LeaseEnd: Send + Sync {
    /// A lease on `task_id` ended, at `at_ms` when its holder knew the moment; `running` when it was the execution's own.
    fn ended(&self, task_id: &str, running: bool, at_ms: Option<u64>);
}

/// A hold of admitted work on the turn loops of the threads it was launched for (its origin's and every ancestor's origin's).
/// A hold is a live object, never a field: admission returns the execution's lease, which lives in whatever runs the work
/// and ends as that ends, by any path; a report takes a lease of its own, which every hop that hands the report on
/// asynchronously carries until the owner's queue entry has one. Nothing is written when a lease starts or ends.
#[must_use = "the work holds its turn loops exactly as long as its lease lives"]
pub struct WorkLease {
    task_id: String,
    running: bool,
    at_ms: Option<u64>,
    end: Option<std::sync::Arc<dyn LeaseEnd>>,
}

impl WorkLease {
    pub fn new(task_id: impl Into<String>, running: bool, end: std::sync::Arc<dyn LeaseEnd>) -> Self {
        Self { task_id: task_id.into(), running, at_ms: None, end: Some(end) }
    }

    /// A lease no loop waits on (a provenance that keeps no holds).
    pub fn unheld(task_id: impl Into<String>) -> Self {
        Self { task_id: task_id.into(), running: false, at_ms: None, end: None }
    }

    pub fn task_id(&self) -> &str {
        &self.task_id
    }

    /// Ends the lease as of `at_ms`, the moment its holder knows the work ended there.
    pub fn end_at(mut self, at_ms: u64) {
        self.at_ms = Some(at_ms);
    }
}

impl Drop for WorkLease {
    fn drop(&mut self) {
        if let Some(end) = self.end.take() {
            end.ended(&self.task_id, self.running, self.at_ms);
        }
    }
}

impl fmt::Debug for WorkLease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkLease").field("task_id", &self.task_id).field("running", &self.running).finish()
    }
}

/// Work of a thread with a live lease ([`WorkProvenance::holding`]).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Holding {
    pub work: LaunchProvenance,
    /// Its execution's lease lives (else only reports of it do).
    pub running: bool,
    /// A report of it holds a lease: its completion is on its way or queued.
    pub reporting: bool,
}

impl Holding {
    /// Whether it holds its threads' turn loops: an awaited command does until its end was taken in, whatever processes it left.
    pub fn holds_loops(&self) -> bool {
        self.work.may_hold_loops() && (self.work.kind != WorkKind::ShellJob || self.reporting || !self.work.has_survivors)
    }
}

/// Durable launch provenance persisted at admission before execution starts.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchProvenance {
    /// Reused existing task id (`task-<call_id>` for shell jobs, `JobBoard` task id for agent
    /// tasks, or `queued:<id>` for a follow-up queued on a busy worker before a board row exists).
    pub task_id: String,
    pub kind: WorkKind,
    /// Thread whose conversation turn launched this work.
    pub origin_thread: String,
    /// Turn or occurrence id on `origin_thread` that launched this work (`None` for legacy records).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    /// Tool call id that launched this work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// Parent task id when launched from a worker turn executing a parent task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_task_id: Option<String>,
    /// Operation label (`spawn`, `send`, `wake`, `queued-send`, `shell`, `shell-queued`, `shell-survivors`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<String>,
    /// Human-readable label (command line for shell jobs, agent name/tag for agent tasks).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Worker session executing an agent assignment (bound immediately for sends, on bind for spawns).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_session_id: Option<String>,
    /// Specific turn id started on `worker_session_id` for this assignment, so stopping it never
    /// touches unrelated earlier assignments on a pooled worker.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_turn_id: Option<String>,
    /// Queued entry id on `worker_session_id` when a send queued behind an in-flight turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queued_id: Option<String>,
    /// True when a fresh spawn created `worker_session_id`; false for sends/wakes to an existing worker.
    #[serde(default)]
    pub owns_worker_session: bool,
    /// True when a foreground shell command was promoted to a background job.
    #[serde(default)]
    pub promoted: bool,
    /// True when an exited shell job transitioned to tracking surviving descendants.
    #[serde(default)]
    pub has_survivors: bool,
    /// True when the model that started this shell job waits for its result ([`WorkProvenance::set_awaited`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub awaited: bool,
    /// OS process id of the runtime that admitted this work.
    #[serde(default)]
    pub host_pid: u32,
    /// Unique incarnation id of the runtime process that admitted this work.
    #[serde(default)]
    pub runtime_id: String,
    /// Durable lifecycle state.
    pub state: WorkState,
    /// Epoch milliseconds at admission.
    pub admitted_at_ms: u64,
    /// Epoch milliseconds at terminal settlement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_at_ms: Option<u64>,
    /// Deterministic `completion_<sha256>` queue id associated with this work's completion delivery.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion_qid: Option<String>,
}

impl LaunchProvenance {
    /// Whether such work holds turn loops while its leases live: a shell job, which may be a server, only when awaited.
    pub fn may_hold_loops(&self) -> bool {
        self.kind != WorkKind::ShellJob || self.awaited
    }

    /// Whether this is a background tool call that ends with the core's process. A media job does not: its own store goes on with it.
    pub fn ends_with_core(&self) -> bool {
        self.kind == WorkKind::AgentTask && self.task_id.starts_with(TOOL_CALL_PREFIX) && !self.is_generation()
    }

    /// Whether this is a media generation that went on in the background.
    pub fn is_generation(&self) -> bool {
        self.kind == WorkKind::AgentTask && self.task_id.starts_with(TOOL_CALL_PREFIX) && self.operation.as_deref() == Some("media")
    }
}

/// Refusal at admission before execution starts.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum AdmitError {
    /// Refused because a scoped cancellation fence covers the origin turn or an ancestor task.
    Fenced { reason: String },
    /// Refused because durable provenance persistence failed before execution could start.
    PersistenceFailed { reason: String },
}

impl fmt::Display for AdmitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Fenced { reason } => write!(f, "work admission refused by cancellation fence: {reason}"),
            Self::PersistenceFailed { reason } => write!(f, "work launch provenance could not be persisted: {reason}"),
        }
    }
}

impl std::error::Error for AdmitError {}

/// Honest per-task outcome of a scoped stop. Only `ConfirmedStopped` permits undo to proceed
/// cleanly; the other three variants are explicit blockers.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopOutcome {
    /// Worker exit and/or process-tree termination (including survivors) was confirmed, or the work
    /// was already durably confirmed terminal before the stop.
    ConfirmedStopped,
    /// Stop was attempted or requested, but real worker exit or process-tree termination could not
    /// be confirmed (e.g. wedged turn, survivors still running, or missing from live registry
    /// without confirmed terminal state).
    Unconfirmed { reason: String },
    /// Work was admitted by a prior runtime incarnation (before a restart) and has no confirmed
    /// terminal exit; this runtime has no live control handle for it.
    UnavailableAfterRestart { reason: String },
    /// Work owned by the thread lacks turn launch provenance (legacy record or live task without
    /// provenance), so ownership by the undone span cannot be proved or ruled out.
    UnknownLegacyOwnership { reason: String },
}

impl StopOutcome {
    pub fn is_blocker(&self) -> bool {
        !matches!(self, Self::ConfirmedStopped)
    }
}

/// Outcome for one affected or legacy-unknown item evaluated during a scoped stop.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkStopEntry {
    pub task_id: String,
    pub kind: WorkKind,
    pub origin_thread: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_session_id: Option<String>,
    /// Human-readable label (command line for shell jobs, agent name/tag for agent tasks).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub outcome: StopOutcome,
}

/// Aggregated result of a turn-scoped stop operation.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopedStopReport {
    pub origin_thread: String,
    pub turns: Vec<String>,
    pub entries: Vec<WorkStopEntry>,
    pub suppressed_tasks: Vec<String>,
    pub suppressed_qids: Vec<String>,
}

impl ScopedStopReport {
    /// True only when every affected and legacy-unknown item reached `ConfirmedStopped`.
    pub fn all_confirmed(&self) -> bool {
        self.entries.iter().all(|entry| !entry.outcome.is_blocker())
    }

    pub fn blockers(&self) -> Vec<&WorkStopEntry> {
        self.entries.iter().filter(|entry| entry.outcome.is_blocker()).collect()
    }
}

/// Target for durable completion-wake suppression.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SuppressionTarget {
    pub task_id: String,
    pub owner_thread: String,
}

/// Durable completion-wake suppression record persisted across restarts.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SuppressedCompletion {
    pub task_id: String,
    pub owner_thread: String,
    pub stop_id: String,
    pub completion_qid: String,
    pub suppressed_at_ms: u64,
}

/// Active admission fence guard; dropping it releases the fence.
pub trait AdmissionFenceGuard: Send + Sync {
    /// Extend this fence with additional task ids discovered while cancelling.
    fn extend_tasks(&self, task_ids: &[String]);
}

/// Shared seam for durable launch provenance, admission fencing, and wake suppression across
/// `mixdog-tools`, `mixdog-agent`, `mixdog-core`, and `mixdog-core-session`.
#[async_trait]
pub trait WorkProvenance: Send + Sync {
    /// Unique runtime incarnation id for this process/store instance.
    fn runtime_id(&self) -> &str;

    /// Fast synchronous fence check before creating work resources.
    fn check_admission(&self, origin_thread: &str, turn_id: Option<&str>, parent_task_id: Option<&str>) -> Result<(), AdmitError>;

    /// Persist launch provenance durably at admission before execution starts. Answers the execution's [`WorkLease`], for
    /// whatever runs the work to hold until it ends.
    async fn admit(&self, record: LaunchProvenance) -> Result<WorkLease, AdmitError>;

    /// Persist (or update to promoted) a background shell job's provenance under the admission fence, with its lease.
    async fn admit_or_promote_shell(&self, record: LaunchProvenance) -> Result<WorkLease, AdmitError>;

    /// Record that an exited shell job transitioned to tracking surviving descendants.
    async fn mark_shell_survivors(&self, task_id: &str) -> Result<(), AdmitError>;

    /// Record that the model waits for the results of the shell jobs among `task_ids`, or (`awaited` false) no longer does. The
    /// mark stands at once and goes with the job. One that ended takes it while its notice is on its way; one whose notice its
    /// owner has, and work of another kind, takes none.
    async fn set_awaited(&self, _task_ids: &[String], _awaited: bool) {}

    /// Record the worker session bound to an agent task (e.g. after deferred spawn preparation).
    async fn bind_worker_session(&self, task_id: &str, worker_session_id: &str, owns_worker_session: bool);

    /// Record the specific turn id started on `worker_session_id` for `task_id` and bind live
    /// descendant propagation for `(worker_session_id, worker_turn_id) -> task_id`.
    async fn bind_worker_turn(&self, task_id: &str, worker_session_id: &str, worker_turn_id: &str);

    /// Bind or unbind the active worker turn mapping in memory so tool calls in that turn inherit
    /// `parent_task_id` even before or outside durable updates.
    fn bind_live_turn(&self, worker_session_id: &str, worker_turn_id: &str, parent_task_id: &str);
    fn unbind_live_turn(&self, worker_session_id: &str, worker_turn_id: &str, parent_task_id: &str);

    /// Resolve the parent task id for a tool call executing on `(thread_id, turn_id)`.
    fn parent_task_for_turn(&self, thread_id: &str, turn_id: &str) -> Option<String>;

    /// Link a queued follow-up provenance record to its concrete `JobBoard` task id when the
    /// queued follow-up starts running as a board job.
    async fn link_queued_task(&self, queued_task_id: &str, board_task_id: &str);

    /// Record the worker queue entry id (`queuedId`) assigned when a send queued behind an
    /// in-flight turn on a busy worker session.
    async fn set_queued_id(&self, task_id: &str, queued_id: &str);

    /// Durably mark a task as settled (`Completed`, `Failed`, or `Cancelled`).
    async fn mark_settled(&self, task_id: &str, state: WorkState, settled_at_ms: u64);

    /// [`Self::mark_settled`], answering whether the settlement is stored: a stop reports its work stopped only once it is.
    async fn settle(&self, task_id: &str, state: WorkState, settled_at_ms: u64) -> Result<(), AdmitError> {
        self.mark_settled(task_id, state, settled_at_ms).await;
        Ok(())
    }

    /// A lease for a report of `task_id` on its way to its owner ([`WorkLease`]); `None` from a provenance that keeps no holds.
    fn hold(&self, _task_id: &str) -> Option<WorkLease> {
        None
    }

    /// Leases for the unended queued sends `which` picks, whose messages a turn takes now: the turn's to hold until it ends, beside
    /// whatever still holds them.
    fn hold_sends(&self, _which: &dyn Fn(&LaunchProvenance) -> bool) -> Vec<WorkLease> {
        Vec::new()
    }

    /// Whether a loop waits for a send queued on the worker session `worker`.
    fn send_awaited(&self, _worker: &str) -> bool {
        false
    }

    /// The leases an earlier runtime's unsettled work holds until what adopts it here decides (`filter` picks the records):
    /// its shell jobs until the restart reconcile has run, a queued send until its worker's queue gives up the entry.
    fn adopt(&self, _filter: &dyn Fn(&LaunchProvenance) -> bool) -> Vec<WorkLease> {
        Vec::new()
    }

    /// The work of `thread` with a live lease, launched by it or descended from work it launched (a pooled worker's calls on its
    /// assignment included). Which of it holds the thread's turn loop, [`Holding::holds_loops`] tells.
    fn holding(&self, _thread: &str) -> Vec<Holding> {
        Vec::new()
    }

    /// When the last lease on `task_id` ended in this process, else when it settled.
    fn released_at(&self, task_id: &str) -> Option<u64> {
        self.get(task_id).and_then(|record| record.settled_at_ms)
    }

    /// When a runtime between `runtime_id` and this one was first at work, as far as known: work `runtime_id` still had at `since_ms`
    /// ended before. `runtime_id` is empty for a runtime from before there was a provenance. `None` when none is known.
    fn succeeded_at(&self, _runtime_id: &str, _since_ms: u64) -> Option<u64> {
        None
    }

    /// Calls `listener` with the threads of work that let go of the loops it may have held, the work as it was then, and when,
    /// where that is known ([`Self::released_at`]).
    fn on_release(&self, _listener: ReleaseListener) {}

    /// Read a single provenance record by task id.
    fn get(&self, task_id: &str) -> Option<LaunchProvenance>;

    /// All known provenance records owned by `origin_thread` (direct launches).
    fn list_for_thread(&self, origin_thread: &str) -> Vec<LaunchProvenance>;

    /// Query all work launched by `(origin_thread, turns)` plus transitive descendants via
    /// `parent_task_id`, including work admitted before its tool-result row existed.
    fn query_affected(&self, origin_thread: &str, turns: &[String]) -> Vec<LaunchProvenance>;

    /// Atomically fence `(origin_thread, turns)` and every currently known affected task and its
    /// descendants, returning the fence guard and the affected snapshot captured under the lock.
    fn acquire_fence(&self, origin_thread: &str, turns: &[String]) -> (Box<dyn AdmissionFenceGuard>, Vec<LaunchProvenance>);

    /// Durably suppress completion wakes for the listed targets.
    async fn suppress_completions(&self, stop_id: &str, targets: &[SuppressionTarget], now_ms: u64) -> Result<Vec<SuppressedCompletion>, AdmitError>;

    /// True if completions for `task_id` are durably suppressed.
    fn is_task_suppressed(&self, task_id: &str) -> bool;

    /// True if a completion for `owner_thread` matching `task_id` or `qid` is durably suppressed.
    fn is_completion_suppressed(&self, owner_thread: &str, task_id: Option<&str>, qid: Option<&str>) -> bool;

    /// All durably suppressed completion records targeting `owner_thread`.
    fn suppressed_for_owner(&self, owner_thread: &str) -> Vec<SuppressedCompletion>;
}

/// What [`WorkProvenance::on_release`] calls.
pub type ReleaseListener = std::sync::Arc<dyn Fn(&[String], &LaunchProvenance, Option<u64>) + Send + Sync>;
