//! Durable launch provenance, scoped admission fencing, honest stop outcomes, and
//! completion-wake suppression contracts for turn-scoped undo operations.

use std::fmt;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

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

    /// Persist launch provenance durably at admission before execution starts.
    async fn admit(&self, record: LaunchProvenance) -> Result<(), AdmitError>;

    /// Persist (or update to promoted) a background shell job's provenance under the admission fence.
    async fn admit_or_promote_shell(&self, record: LaunchProvenance) -> Result<(), AdmitError>;

    /// Record that an exited shell job transitioned to tracking surviving descendants.
    async fn mark_shell_survivors(&self, task_id: &str) -> Result<(), AdmitError>;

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
