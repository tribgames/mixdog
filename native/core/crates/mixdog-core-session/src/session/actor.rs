// Transparent names for existing callback/record shapes; no ownership or ordering change.
type EncodedBundle = (EncodedRecord, Vec<Shown>, Option<Record>, Vec<ThreadItem>);
type ActorAgentCompletion = (Option<Arc<dyn Fn(&TurnResult) + Send + Sync>>, oneshot::Sender<RunOutcome>);
type DraftQueueEntry = (super::turn_draft::DraftWrite, Option<oneshot::Sender<Result<(), RunError>>>);

use std::sync::Arc;
use std::sync::atomic::Ordering::SeqCst;
use std::time::Duration;

use mixdog_agent::agent_tool::flow::seams::TurnKind;
use mixdog_agent::agent_tool::flow::seams::TurnOutcome;
use mixdog_agent::agent_tool::flow::seams::TurnResult;
use mixdog_agent::agent_tool::flow::seams::TurnStart;
use mixdog_app_protocol::v2::thread::HistoryResetReason;
use mixdog_app_protocol::v2::thread::ItemNotificationParams;
use mixdog_app_protocol::v2::thread::PromptRestore;
use mixdog_app_protocol::v2::thread::StorageState;
use mixdog_app_protocol::v2::thread::ThreadContext;
use mixdog_app_protocol::v2::thread::ThreadHistoryResetParams;
use mixdog_app_protocol::v2::thread::ThreadIdParams;
use mixdog_app_protocol::v2::thread::ThreadNameSetParams;
use mixdog_app_protocol::v2::thread::ThreadNameUpdatedParams;
use mixdog_app_protocol::v2::thread::ThreadOpParams;
use mixdog_app_protocol::v2::thread::ThreadQueueChangedParams;
use mixdog_app_protocol::v2::thread::ThreadQueueDeleteParams;
use mixdog_app_protocol::v2::thread::ThreadRewindParams;
use mixdog_app_protocol::v2::thread::ThreadSectionParams;
use mixdog_app_protocol::v2::thread::ThreadValueParams;
use mixdog_app_protocol::v2::thread::TurnInput;
use mixdog_app_protocol::v2::thread::TurnNotificationParams;
use mixdog_app_protocol::v2::thread::TurnStartParams;
use mixdog_core_api::CoreError;
use mixdog_core_api::Feed;
use mixdog_core_api::Reply;
use mixdog_core_api::call::Caller;
use mixdog_core_api::call::CoreRequest;
use mixdog_core_api::domain::approval::ApprovalAsk;
use mixdog_core_api::domain::approval::ApprovalId;
use mixdog_core_api::domain::approval::ApprovalKind;
use mixdog_core_api::feed::FeedFrame;
use mixdog_core_api::ids::FeedEpoch;
use mixdog_core_api::ids::FeedId;
use mixdog_core_api::ids::OpId;
use mixdog_core_api::ids::QueuedId;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_api::ids::TurnId;
use mixdog_core_api::server_request::PendingServerRequest;
use mixdog_protocol::ApprovalResolution;
use mixdog_protocol::PromptContent;
use mixdog_protocol::PromptPart;
use mixdog_protocol::ThreadItem;
use mixdog_protocol::Turn;
use mixdog_protocol::TurnError;
use mixdog_protocol::TurnStatus;
use mixdog_rt::CancellationToken;
use mixdog_rt::LaneToken;
use mixdog_rt::TaskClass;
use mixdog_store::schema::blob::Slot;
use mixdog_store::schema::bounded::Digest;
use mixdog_store::schema::bounded::Json;
use mixdog_store::schema::bounded::Text;
use mixdog_store::schema::record::AmendRecord;
use mixdog_store::schema::record::Anchor;
use mixdog_store::schema::record::ApprovalPhase;
use mixdog_store::schema::record::ApprovalRecord;
use mixdog_store::schema::record::CompactedDropped;
use mixdog_store::schema::record::CompactedRecord;
use mixdog_store::schema::record::DequeueReason;
use mixdog_store::schema::record::Form;
use mixdog_store::schema::record::Header;
use mixdog_store::schema::record::HeaderChange;
use mixdog_store::schema::record::ItemRecord;
use mixdog_store::schema::record::MetaRecord;
use mixdog_store::schema::record::ModelSwitchEntry;
use mixdog_store::schema::record::ModelSwitchRecord;
use mixdog_store::schema::record::OpRef;
use mixdog_store::schema::record::QueueAction;
use mixdog_store::schema::record::QueueRecord;
use mixdog_store::schema::record::Record;
use mixdog_store::schema::record::Refs;
use mixdog_store::schema::record::ReplacementEntry;
use mixdog_store::schema::record::RewindReason;
use mixdog_store::schema::record::RewindRecord;
use mixdog_store::schema::record::RunPhase;
use mixdog_store::schema::record::RunRecord;
use mixdog_store::schema::record::TurnEndForm;
use mixdog_tools::policy::SessionSurface;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;
use tokio::sync::oneshot;
use tokio::sync::watch;

use super::SessionDeps;
use super::StartHold;
use super::control::ActiveRun;
use super::control::ControlCell;
use super::control::Ctl;
use super::durability::FromDurability;
use super::durability::ToDurability;
use super::frames::Note;
use super::new_id;
use super::ops;
use super::ops::Admit;
use super::ops::OpTable;
use super::ops::Waiter;
use super::outbox::Class;
use super::outbox::Effect;
use super::outbox::Entry;
use super::outbox::Outbox;
use super::outbox::Ready;
use super::outbox::answers_a_client;
use super::prompt_history;
/// The notice a safety refusal ends a turn with (`completeTurn`, `turn.mjs`); the desktop translates it by this text.
const REFUSAL_NOTICE: &str = "The model refused to respond (safety refusal) — retry or rephrase your prompt.";

use super::completions;
use super::pending;
use super::run::DrainRequest;
use super::run::DrainStage;
use super::run::InputState;
use super::run::ItemCommit;
use super::run::ModelContext;
use super::run::Priority;
use super::run::ProducerMsg;
use super::run::RunError;
use super::run::RunPort;
use super::run::RunShown;
use super::run::SteerInput;
use super::run::within_priority;
use super::seams::EncodedRecord;
use super::seams::RunOutcome;
use super::seams::RunStart;
use super::seams::Shown;
use super::state::Change;
use super::state::Display;
use super::state::Queued;
use super::state::SessionState;
use super::state::priority_rank;
use super::stop::Facts as PromptFacts;
use super::stop::PromptState;
use super::stop::WorkRef;
use super::user_facts::RowFacts;
use super::view::SessionView;
use mixdog_core_base::approvals::ApprovalBook;
use mixdog_core_base::approvals::Lineage;
use mixdog_core_base::approvals::request_frame;
use mixdog_core_base::approvals::request_params;
use mixdog_core_base::approvals::resolved_frame;
use mixdog_core_base::support::coded;
use mixdog_core_goal::goal::js::Goal;
use mixdog_core_ports::ports::threads::Section;

mod compaction_reminder;
mod draft;
#[cfg(test)]
mod early_result_tests;
mod failure;
mod goal;
#[cfg(test)]
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test setup")]
mod head_follow_tests;
mod lifecycle;
mod mutation;
mod offload_prune;
mod producer;
mod project_move;
#[cfg(test)]
mod prompt_start_tests;
mod prompts;
mod queue;
#[cfg(test)]
mod race_tests;
mod recovery;
mod run_end;
#[cfg(test)]
mod show_rule_tests;
mod status;
#[cfg(test)]
mod step_publication_tests;
mod turn_ops;
mod undo_ops;
mod units;
mod work_stop;

/// The header key of the session's saved provider state (Node `session.providerState`).
const PROVIDER_STATE: &str = "providerState";
/// The notes of a streaming reply that change only an in-progress item's text: published without rebuilding the view
/// ([`SessionActor::publish_notes`]).
const STREAMING_DELTAS: [&str; 2] = ["item/agentMessage/delta", "item/reasoning/textDelta"];
/// How long, and over how many frames, a stream may run on the last view before it is rebuilt.
const VIEW_DEFER_MS: i64 = 250;
const VIEW_DEFER_FRAMES: usize = 256;
/// What the desktop host throws when the runtime refuses a rename (`session-host-lifecycle.ts:228`).
const SESSION_NOT_AVAILABLE: &str = "Session is not available.";
/// What the desktop host throws for a title that is empty once normalized (`session-host-lifecycle.ts:226`).
const SESSION_TITLE_INVALID: &str = "Session title is invalid.";
/// What Node's IPC and remote methods threw for a title `sessionDisplayName` refuses (`ipc-validation.ts:1043`); with the
/// Node host gone the core is the first place a phone's rename is checked.
const TITLE_INVALID: &str = "title is invalid.";

/// How long a thread nobody watches may sit quiet before it unloads (`idleEvictMs` of
/// `session-service.mjs`: `MIXDOG_SESSION_IDLE_EVICT_MS`, default 5 minutes; 10 here, with every other idle release a person may come back to): one nobody ever watched, or one its last
/// subscriber left (`retainedAt`).
pub(super) const IDLE_EVICT: Duration = Duration::from_secs(10 * 60);
/// The same for a worker (an agent task's session): nobody opens it again once its result is handed back, and a loaded thread
/// holds its window, feed ring and model context. Codex unloads a thread nobody follows after 60 s (`thread_unload_delay`).
pub(super) const WORKER_IDLE_EVICT: Duration = Duration::from_secs(60);
/// How long an external (ACP) agent process may sit idle before it is released while its session stays loaded:
/// long enough to avoid cold-respawn thrashing during active back-and-forth turns, short enough that idle open tabs
/// do not pin dedicated agent server process trees indefinitely.
pub(super) const AGENT_PROCESS_IDLE: Duration = Duration::from_secs(10 * 60);
/// `STATUS_SETTLE_MS` (`session-status-scheduler.mjs:14`): the beat a status pass waits after its
/// first mark, here the load's.
pub(super) const STATUS_SETTLE: Duration = Duration::from_millis(16);
/// How long a route move waits for its new route's context status before it is accepted without it.
const ROUTE_STATUS_DEADLINE: Duration = Duration::from_secs(10);
/// The header keys that move the route's context window (`applyRouteContextWindow`).
const WINDOW_KEYS: [&str; 7] =
    ["provider", "model", "contextWindow", "rawContextWindow", "effectiveContextWindowPercent", "compactBoundaryTokens", "autoCompactTokenLimit"];
/// The header keys the workflow section is read from ([`SessionState::workflow`]).
const WORKFLOW_KEYS: [&str; 4] = ["workflow", "orchestrationMode", "pendingWorkflowId", "pendingOrchestrationMode"];

/// Strips ask-time visual media (`snapshot`, `favicon`, and upload `files[*].thumbnail`) from the persisted
/// `Record::Approval` body so snapshots, favicons, and thumbnails never reach disk in the session store.
/// Live server requests (`PendingServerRequest`) keep them in memory for the active card.
pub(crate) fn strip_ephemeral_approval_media(params: &mut Value) {
    fn strip_media_fields(value: Option<&mut Value>) {
        let Some(Value::Object(map)) = value else { return };
        map.shift_remove("snapshot");
        map.shift_remove("favicon");
        if let Some(Value::Array(files)) = map.get_mut("files") {
            for file in files {
                if let Value::Object(entry) = file {
                    entry.shift_remove("thumbnail");
                }
            }
        }
    }

    strip_media_fields(Some(params));
    let Some(root) = params.as_object_mut() else { return };
    strip_media_fields(root.get_mut("request"));
    strip_media_fields(root.get_mut("secret"));
    strip_media_fields(root.get_mut("takeover"));
    if let Some(card) = root.get_mut("card") {
        strip_media_fields(Some(card));
        if let Value::Object(card_map) = card {
            strip_media_fields(card_map.get_mut("secret"));
            strip_media_fields(card_map.get_mut("takeover"));
        }
    }
}

/// A room log's row and its room view leave as one notification: the view rides on the row's `item/completed` as
/// `roomView`; a cleared view is `roomView: null`, distinct from an absent one (unchanged). A view with no row in its
/// pass stays its own notification.
fn fold_room_view(notes: &mut Vec<Note>) {
    // Each view goes to the last row before it; of the views one row takes, the last.
    let mut views: Vec<(usize, bytes::Bytes)> = Vec::new();
    let mut folded = vec![false; notes.len()];
    let mut row = None;
    for (at, note) in notes.iter().enumerate() {
        if note.method == "item/completed" {
            row = Some(at);
        }
        if note.method != "thread/roomView/updated" {
            continue;
        }
        let Some(row) = row else { continue };
        let Some(view) = serde_json::from_slice::<Value>(&note.params).ok().and_then(|section| section.get("value").map(super::frames::encode)) else {
            continue;
        };
        folded[at] = true;
        match views.last_mut() {
            Some((last, held)) if *last == row => *held = view,
            _ => views.push((row, view)),
        }
    }
    for (row, view) in views {
        notes[row].with_room_view(&view);
    }
    let mut at = 0;
    notes.retain(|_| {
        at += 1;
        !folded[at - 1]
    });
}

fn archives_rows(change: &Change, ordinal: Option<u64>) -> bool {
    if ordinal.is_none() {
        return false;
    }
    let Change::Record { record, .. } = change else { return false };
    let Record::Compacted(compacted) = &**record else { return false };
    compacted.dropped.is_some() || compacted.dropped_count != Some(0)
}

/// Where a completion's stored row names the card that stands for it.
const CARD_ID: &str = "/meta/transcript/cardId";

/// `item/completed` of an item a history row shows.
fn item_completed(thread: &ThreadId, row: &ItemRecord, item: &ThreadItem) -> Note {
    Note::new(
        "item/completed",
        &ItemNotificationParams {
            thread_id: thread.clone(),
            turn_id: TurnId::from(row.turn.as_ref().map_or("", |turn| turn.as_str())),
            item: item.clone(),
            room_view: None,
        },
    )
}

/// The execution of a queued completion whose copy shows no row of its own.
fn suppressed_execution(entry: &Value) -> Option<String> {
    if entry.get("suppressDisplay") != Some(&Value::Bool(true)) {
        return None;
    }
    entry.pointer("/execution/id").and_then(Value::as_str).filter(|id| !id.is_empty()).map(str::to_owned)
}

/// Which parts of the session's route state a record's header change moves.
struct HeaderMoves {
    window: bool,
    held: bool,
    todo: bool,
    cwd: bool,
    route: bool,
    choice: bool,
    /// The record's Project move or its failure: the workspace the state shows carries them.
    project_move: bool,
}

impl HeaderMoves {
    fn of(record: &Record, header: &mixdog_store::schema::record::Header) -> Self {
        let moved = |keys: &[&str]| match record {
            Record::Meta(MetaRecord { change: Slot::Inline(change), .. }) => keys.iter().any(|key| {
                change.set.get(*key).is_some_and(|value| header.get(*key) != Some(value))
                    || (change.unset.iter().any(|unset| unset.as_str() == *key) && header.contains_key(*key))
            }),
            _ => false,
        };
        let held = moved(&["pendingRoute"]);
        let cwd = moved(&["cwd"]);
        Self {
            window: moved(&WINDOW_KEYS),
            held,
            todo: moved(&["todo"]),
            cwd,
            route: moved(&["provider", "model", "effort", "autoEffort", "effortAuto", "fast", "modelParameters", "selectedContextWindow", "account"])
                || cwd
                || held,
            choice: moved(&["contextPercent", "contextTokens"]),
            project_move: moved(&[super::thread_settings::PENDING_PROJECT_MOVE, super::thread_settings::PROJECT_MOVE_FAILED]),
        }
    }
}

/// A header change computed on the actor over a copy of the header as projected, awaiting its outside reads there.
pub type AwaitingHeaderUpdate =
    Box<dyn FnOnce(mixdog_store::schema::record::Header) -> futures::future::BoxFuture<'static, mixdog_store::schema::record::HeaderChange> + Send>;

/// What waits on a scheduled compaction: the requests asked meanwhile, in arrival order, and
/// whether the settled turn's Goal continues.
pub(super) struct AfterCompaction {
    waiting: Vec<Waiting>,
    goal_active: bool,
}

/// One thing the scheduled compaction holds: a request, or an admitted retry turn (Node's
/// `retryFailedTurn` enqueues it and its `runtime.ask` waits on the gate like any ask).
#[allow(clippy::large_enum_variant, reason = "Retain the existing queued request/retry ownership without adding a separate allocation for each retry")]
pub(super) enum Waiting {
    Request(CoreRequest, Waiter),
    /// The idle plan of a person's clear ([`Inbox::ForkPlan`]).
    Plan(oneshot::Sender<Result<ForkSource, CoreError>>),
    Retry(super::quota_lane::RetryTurn),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HistoryRevision {
    pub(super) log_id: String,
    pub(super) end: u64,
    pub(super) revision: u64,
}

pub(crate) struct ForkSource {
    pub revision: HistoryRevision,
    pub header: Header,
    pub active_input: Option<mixdog_core_api::ids::ItemId>,
    /// The gate held this plan and holds the thread's turns for its clear ([`Waiting::Plan`]) until this is dropped.
    pub _hold: Option<ClearHold>,
}

/// A clear the gate released is under way: dropped when it ended, however it ended, an answer nobody read included.
pub(crate) struct ClearHold(mpsc::UnboundedSender<JobDone>);

impl ClearHold {
    pub(super) fn new(tx: mpsc::UnboundedSender<JobDone>) -> Self {
        Self(tx)
    }
}

impl Drop for ClearHold {
    fn drop(&mut self) {
        let _ = self.0.send(JobDone::ClearSettled);
    }
}

/// Single-flight guard for an active `thread/undo` execution or crash recovery.
pub(crate) struct UndoFlightGuard(mpsc::UnboundedSender<JobDone>);

impl UndoFlightGuard {
    pub(super) fn new(tx: mpsc::UnboundedSender<JobDone>) -> Self {
        Self(tx)
    }
}

impl Drop for UndoFlightGuard {
    fn drop(&mut self) {
        let _ = self.0.send(JobDone::UndoFlightEnded);
    }
}

pub(crate) struct RewindPreview {
    pub revision: HistoryRevision,
    pub item: mixdog_core_api::ids::ItemId,
    pub text: String,
}

pub(super) fn history_conflict() -> CoreError {
    CoreError::PreconditionFailed {
        precondition: mixdog_core_api::error::Precondition::Revision {
            expected: "unchanged history".into(),
            actual: "history changed or has pending writes".into(),
        },
    }
}

/// The task that waits on a checkout's HEAD watch: ended (and the follow left) when dropped.
struct HeadTask(tokio::task::JoinHandle<()>);

impl Drop for HeadTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// What `shouldRunGoalContinuation` read for a Goal entry.
pub(crate) enum GoalCheck {
    /// A closeout: the runtime's Goal now (`refreshGoalState`).
    Status(Option<Goal>),
    /// A continuation: the runtime's decision now (`continuationDecision`).
    Decision(mixdog_core_goal::goal::Continuation),
}

/// A turn whose input row's facts are being read (`start_run_with`).
/// A turn start waiting for the failed turn's provenance (`failedTurnProvenance`, `ask-session.mjs:199`).
pub(crate) struct RetryWait {
    input: TurnInput,
    body: Value,
    op_ref: Option<OpRef>,
    reply: Option<Effect>,
    prompt: Option<String>,
    wake: bool,
    provenance: Option<Value>,
    prior: Option<super::quota_lane::Prior>,
    work: WorkRef,
}

/// What the actor does first.
#[allow(clippy::large_enum_variant, reason = "Preserve the session-create state and its record ownership without a new allocation at the actor boundary")]
pub(crate) enum Init {
    /// A new thread: its `session` record, answered with `value` once durable.
    Create {
        session: Record,
        tx: Option<Waiter>,
        value: Value,
        /// What the tool seed opened; kept once the `session` record is durable, abandoned if it fails.
        seed: Option<super::seams::SeededThread>,
        /// The settings counter followed from when the creation began (`CreateSpec::settings`).
        settings: Option<SettingsFollow>,
        /// A heir Node creates in memory whatever its save does (`inheritSession`): answered and held on a failed barrier.
        kept: bool,
    },
    /// An opened log: interrupted runs and their approvals are recovered (P §5.2, §8.2); the
    /// ops its scope fenced are refused from the start (P §9.4).
    /// `ready` is told once the recovery is saved (or failed): the opener returns the thread only then.
    Open { fenced: Vec<String>, ready: oneshot::Sender<()> },
}

/// How many committed receipts the actor keeps in memory (`SUBMISSION_ID_MEMORY`, `session-flow/queue.mjs`). A cache only:
/// a miss asks the store's submission index, which keeps every receipt for the thread's life.
const SUBMISSION_MEMORY: usize = 256;

/// A send admitted and not yet answered, shared with the task that hears its answer: the retries that joined it, then the
/// answer they and later retries get. `Settled(None)`: it failed or got no answer, so a later send is a new attempt.
enum PendingSubmission {
    Waiting(Vec<Waiter>),
    Settled(Option<Value>),
}

/// The receipts of the thread's client submissions (`clientSubmissionId`), by id: the answer each committed acceptance got
/// (`{kind:"started", turnId}` or `{kind:"queued", queuedId}`). Its authority is the first committed acceptance record,
/// which the store indexes; this is what the actor has seen of it, and the sends admitted but not yet answered.
#[derive(Default)]
struct Submissions {
    order: std::collections::VecDeque<String>,
    answers: std::collections::HashMap<String, Value>,
    /// The admitted sends whose answer is not known yet (their records are not durable): a retry joins one and hears what it
    /// hears, success or failure, never a speculative success.
    pending: std::collections::HashMap<String, Arc<std::sync::Mutex<PendingSubmission>>>,
}

/// The input row's `meta.transcript` as Node persists it (`persistedUserTranscriptMetadata`): its fields in that order, then
/// what the core adds (`clientSubmissionId`); `completionVerb` is the turn's (`beginTurn`) and is not persisted.
fn persisted_user_order(meta: &mut serde_json::Map<String, Value>) {
    const ORDER: [&str; 18] = [
        "messageId",
        "attemptId",
        "at",
        "modelId",
        "model",
        "provider",
        "agent",
        "sender",
        "device",
        "fromAgent",
        "hop",
        "botChain",
        "roomRow",
        "checkpointId",
        "submissionIds",
        "consumedExecutionIds",
        "attachments",
        "routineTrigger",
    ];
    meta.shift_remove("completionVerb");
    let mut ordered = serde_json::Map::new();
    for key in ORDER {
        if let Some(value) = meta.shift_remove(key) {
            ordered.insert(key.into(), value);
        }
    }
    ordered.append(meta);
    *meta = ordered;
}

/// The trimmed `clientSubmissionId` of a start, if it names one.
fn submission_id(input: &TurnInput) -> Option<&str> {
    input.options.as_ref().and_then(|options| options.client_submission_id.as_deref()).map(mixdog_js::js_trim).filter(|id| !id.is_empty())
}

/// The sender of a user prompt (`transcriptMeta.device`, `options.restorable`).
#[derive(Clone, Debug, PartialEq)]
struct Submitter {
    device: String,
    /// The composer may take the prompt back when the turn is stopped (Node's `options.restorable !== false`).
    restorable: bool,
}

/// A turn start (any: a client's, a queued one, a completion wake, a Goal turn) waiting for the previous turn's
/// records to land.
struct DeferredStart {
    input: TurnInput,
    body: Value,
    op_ref: Option<OpRef>,
    reply: Option<Effect>,
    prompt: Option<String>,
    wake: bool,
    /// The fresh save `awaitPreviousTurnDurable` makes for it is underway: one more failure refuses it.
    retried: bool,
    work: WorkRef,
}

struct RunSlot {
    turn: TurnId,
    /// The work this run executes (the inputs it claimed, those it took at a boundary included), which a Stop of the run freezes.
    work: WorkRef,
    /// Each entry the run took at a boundary, as its own unit of work: a targeted Stop freezes only the unit it targets.
    injected: Vec<WorkRef>,
    /// The Stop that froze this run's work: its outcome is settled once the run's close is accepted.
    stop: Option<String>,
    /// A Stop ended the run with the `interrupt` reason, which leaves no interruption marker in the history: the end is
    /// recorded on the turn's last row instead, with its cause when a message took the turn over.
    interrupt_end: Option<InterruptEnd>,
    /// The run's draft as streamed, which its `draft` records hold redacted.
    journal: super::turn_draft::DraftJournal,
    /// The prompt the run started on: what a stop may hand back.
    prompt: Arc<PromptState>,
    /// The provider of the route the turn started with (`routeMeta.provider`): a route change
    /// during the turn does not move the notices its end raises.
    provider: String,
    /// That route as the turn's transcript meta states it (`createTranscriptRouteMetadata`: `modelId`, the display
    /// `model`, `provider`), which the live end of a failure spreads into its row (`routeMeta`, `turn.mjs:139`).
    route_meta: serde_json::Map<String, Value>,
    /// The pending Goal reminder's revision the turn carries.
    goal_reminder: Option<u64>,
    /// The prompt-settings notice revision the run carried.
    notice: super::prompt_notice::CarriedNotice,
    /// The id of the run's input row.
    input_item: mixdog_core_api::ids::ItemId,
    /// An automatic Goal turn (`promptSource === 'goal-continuation'`).
    automatic: bool,
    /// A completion wake. Node wakes only the session it has current, so a wake of any other
    /// thread has no Node counterpart holding the ask lock (see [`Actor::ask_lock_held`]).
    wake: bool,
    /// The run's input shows no row (a kickoff, a retained retry): Node pushes none, so no immediate flush publishes the
    /// turn's start (frame-batched-store.mjs `flushImmediate`); its busy spinner shows with the runtime's next change.
    hidden: bool,
    /// Tool results the turn committed (its tool cards).
    tool_calls: u64,
    cancel: mixdog_agent::cancel::Cancel,
    /// The token `cancel` wraps: what bounds the turn's own lane jobs.
    token: CancellationToken,
    input: watch::Sender<InputState>,
    /// The run's input never became durable: no terminal record follows.
    start_failed: bool,
    /// A worker's turn: told the run's final result, then its outcome.
    agent: Option<ActorAgentCompletion>,
    /// The host submissions steered into this run (`turnSettlements`, `steering.mjs:219`): each
    /// is answered with this run's outcome, as the turn it joined settles.
    joined: Vec<oneshot::Sender<RunOutcome>>,
    /// The run's `onSensitiveValuesMarked` subscription (`ask-turn-state.mjs:104`).
    _marks: Box<dyn Send>,
    /// The turn's last model row (`session.messages` ends with it): the input row until the run
    /// commits another. A failed turn's completion is written onto it.
    last_model: Option<ItemRecord>,
    /// The input row as the turn committed it, once the run amended that row with what it carries (turn context,
    /// reminders, effort): a turn that fails while `last_model` is still the input row is recorded on this one, so
    /// a retry reads the prompt as it was typed.
    typed_input: Option<ItemRecord>,
    /// When the run began (`askStartedAt`) and the input row's `meta.transcript` (`transcriptMeta`): what a
    /// failure record that no end item states is built from.
    started_at: i64,
    /// The start of the loop the run belongs to ([`super::turn_loop`]).
    loop_started_at: i64,
    transcript: Value,
    /// The turn's review: its end names the checkpoint the review records under.
    review: super::turn_snapshot::TurnSnapshot,
    /// What the turn's stream and cards counted, for the live end of a failure.
    live: super::live_end::LiveCounts,
    /// `completionVerb` (`pickDoneVerb(stats.turns)` at `beginTurn`).
    verb: &'static str,
    /// The spinner's `liveCall` (`turn-live-call.mjs`).
    live_call: super::live_call::LiveCall,
    /// The session's input and output tokens as the turn began (`turn.inputBaseline`, `turn.outputBaseline`).
    tokens_at_start: (u64, u64),
    /// The port's first-output mark ([`RunPort::schedule_title`]), set when the run ends.
    shown: Arc<watch::Sender<bool>>,
    /// The run's registration with the core's lifecycle ([`super::BusyHold::run`]), held for the run's life: a confirmed stop's abort
    /// cancels it.
    _core_abort: Box<dyn Send + Sync>,
}

/// What a failed turn's close reads of its run ([`SessionActor::close_failed`]).
struct FailedClose<'a> {
    /// The turn's start was refused ([`RunSlot::start_failed`]): no row and no record of it is stored, so no end is.
    refused: bool,
    error: &'a TurnError,
    /// The route the turn started with: the live end's route (`turn.routeMeta`, `turn.mjs:555`), which a route change during
    /// the turn does not move. The durable completion reads the session's route at the close instead (ailedTurnCompletion).
    start_provider: &'a str,
    route_meta: &'a serde_json::Map<String, Value>,
    /// The turn's last model row, which the completion is recorded on.
    last: Option<&'a ItemRecord>,
    started_at: i64,
    /// How the turn's end leaves its loop.
    turn_loop: super::turn_loop::LoopEnd,
    /// The input row's `meta.transcript` (`transcriptMeta`).
    transcript: &'a Value,
    live: &'a mut super::live_end::LiveCounts,
    changes: Option<&'a mixdog_protocol::TurnEndChanges>,
}

/// How a Stop with the `interrupt` reason ended a run ([`RunSlot::interrupt_end`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InterruptEnd {
    /// The user's Stop while a message waited in the queue.
    Stop,
    /// A queued message was sent now and took the turn over.
    Message,
}

/// The `cause` a turn end taken over by the user's message carries.
pub(crate) const MESSAGE_CAUSE: &str = "message";

/// What a finished turn's close reads of its run ([`SessionActor::close_done`]).
struct DoneClose<'a> {
    /// A stop handed the prompt back to a composer: a cancelled turn then shows no end (`reclaimed`, `turn.mjs:610`).
    /// So does a turn whose start was refused ([`RunSlot::start_failed`]): nothing of it is stored, and no end is.
    reclaimed: bool,
    /// A cancelled end no interruption marker stands for in the history: it is recorded on the turn's last row.
    interrupt_end: Option<InterruptEnd>,
    /// `turnOutcome`: `done` or `cancelled`.
    status: &'static str,
    /// The turn's own `completionVerb`.
    verb: &'static str,
    /// `turn.askResult.content`: what the run's final result says.
    result: &'a str,
    /// The route the turn started with (`turn.routeMeta`).
    route_meta: &'a serde_json::Map<String, Value>,
    /// The turn's last model row: the final reply, whose completion names the turn's verb.
    last: Option<&'a ItemRecord>,
    started_at: i64,
    /// How the turn's end leaves its loop.
    turn_loop: super::turn_loop::LoopEnd,
    /// The input row's `meta.transcript` (`transcriptMeta`).
    transcript: &'a Value,
    live: &'a mut super::live_end::LiveCounts,
    changes: Option<&'a mixdog_protocol::TurnEndChanges>,
}

fn invalid(path: &str, expected: &str) -> CoreError {
    CoreError::InvalidParams { path: path.into(), expected: expected.into() }
}

fn parse<T: DeserializeOwned>(params: &Value, expected: &str) -> Result<T, CoreError> {
    <T as serde::Deserialize>::deserialize(params).map_err(|_| invalid("params", expected))
}

fn text<const N: usize>(value: &str, path: &str) -> Result<Text<N>, CoreError> {
    Text::try_from(value).map_err(|_| invalid(path, "a shorter id"))
}

fn id(value: &str) -> Text<{ mixdog_store::schema::bounded::ID_MAX }> {
    Text::try_from(value).expect("core-made ids are short")
}

/// The code of a `turn/start` the core refuses without a turn or a queue entry (the empty prompt Node's `submitAsync` answers
/// `false`). A client reads it as "not accepted".
pub const SUBMIT_REFUSED: &str = "SUBMIT_REFUSED";

/// The code of a turn refused because the previous turn is not saved to disk (`TurnPersistenceError`,
/// `turn-durability.mjs:21`).
pub const TURN_NOT_DURABLE: &str = "ETURNNOTDURABLE";

/// The code of a start whose work a user Stop froze: a stopped start's waiter, and an owner's retry of a stopped submission.
pub const TURN_STOPPED: &str = "ETURNSTOPPED";

/// The code of a worker's wake with nothing to run: another turn of the session took its completions, or runs and takes
/// them; a completion it leaves is handed on again when it ends.
pub const WAKE_TAKEN: &str = "EWAKETAKEN";

/// The code of a Stop whose cancellation fired here but whose record could not be saved.
pub const STOP_NOT_SAVED: &str = "ESTOPNOTSAVED";

/// `promptDisplayText` (`queue-helpers.mjs:89`), trimmed: the display text the options give when it is not blank, else the
/// prompt's text parts.
fn display_text(input: &TurnInput) -> String {
    let given = input.options.as_ref().and_then(|options| options.display_text.as_deref()).filter(|text| !mixdog_js::js_trim(text).is_empty());
    mixdog_js::js_trim(given.map_or_else(|| prompt_text(input), str::to_owned).as_str()).to_owned()
}

/// `promptDisplayText(..).trim()` is not blank (`submission.mjs:10`) as far as the prompt's texts go: it shows text
/// ([`display_text`]), or holds a text the intake moved into the store (a pasted text, `materializePromptSubmission`), which
/// Node's `promptContentText` reads back and the store never keeps empty (`saveBuffer`).
fn shows_text(input: &TurnInput) -> bool {
    let stored = match &input.prompt {
        PromptContent::Parts(parts) => parts
            .iter()
            .any(|part| matches!(part, PromptPart::Text { attachment_ref: Some(reference), .. } if super::prompt_submission::is_attachment_ref(reference))),
        PromptContent::Text(_) => false,
    };
    stored || !display_text(input).is_empty()
}

/// The prompt's text parts, as the user row shows them.
fn prompt_text(input: &TurnInput) -> String {
    match &input.prompt {
        PromptContent::Text(text) => text.clone(),
        PromptContent::Parts(parts) => parts
            .iter()
            .filter_map(|part| match part {
                PromptPart::Text { text: Some(text), attachment_ref: None, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect(),
    }
}

/// One queue entry taken back to the composer: what `restoreQueued` reads of it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Taken {
    id: String,
    /// The prompt's text (`entry.text`).
    text: String,
    /// `entry.pastedImages` and `entry.pastedTexts` (the options' maps), as queued: references or inline.
    pasted_images: Option<Value>,
    pasted_texts: Option<Value>,
    /// The key of each pasted image tied to an image of the prompt, and the position that image was sent at.
    image_positions: Vec<(String, usize)>,
    /// The `file` parts of the prompt (`entry.content`), as queued.
    files: Vec<Value>,
}

impl Taken {
    pub(super) fn of(queued: &Queued) -> Self {
        // `entry.text` is `promptDisplayText(content, options)` (`entry-shape.mjs:17`): the display text when it is not blank, so
        // a composer's chip tokens come back though the intake turned the pasted texts they name into stored parts
        // (`materializePromptSubmission`); else the prompt's text.
        let shown = queued.entry.pointer("/options/displayText").and_then(Value::as_str).filter(|text| !mixdog_js::js_trim(text).is_empty());
        let text = match shown {
            Some(shown) => shown.to_owned(),
            None => serde_json::from_value::<PromptContent>(queued.entry["message"].clone())
                .map(|prompt| prompt_text(&TurnInput { prompt, options: None }))
                .unwrap_or_default(),
        };
        let files = queued.entry["message"].as_array().map(|parts| parts.iter().filter(|part| part["type"] == "file").cloned().collect()).unwrap_or_default();
        let pasted_images = queued.entry.pointer("/options/pastedImages").cloned();
        let image_positions = super::prompt_submission::sent_image_positions(&queued.entry["message"], pasted_images.as_ref().unwrap_or(&Value::Null));
        Self { id: queued.qid.clone(), text, pasted_images, pasted_texts: queued.entry.pointer("/options/pastedTexts").cloned(), image_positions, files }
    }
}

/// The prompt a hand-back returns to its composer (`thread/promptRestore`), named by the submissions it answers: the id a
/// composer recognises as its own (`wasSubmittedHere`). Every hand-back (a stop's, a queued prompt's, a refused one's) is built here.
fn prompt_restore(ids: Vec<String>, text: String, device: String, at: i64) -> PromptRestore {
    PromptRestore { id: format!("restore-{at}-{}", ids.join(",")), ids, text, device, at }
}

/// The submission each queue entry answers (`options.clientSubmissionId`, which the sender registered), else its queue id.
fn submissions_of(queued: &[Queued]) -> Vec<String> {
    queued
        .iter()
        .map(|entry| entry.entry.pointer("/options/clientSubmissionId").and_then(Value::as_str).filter(|id| !id.is_empty()).unwrap_or(&entry.qid).to_owned())
        .collect()
}

/// The entries `restoreQueued(_, selectedId)` takes: the one named, or every one without a name.
pub(super) fn restore_taken(queue: &[Queued], selected: Option<&str>) -> Vec<Queued> {
    queue.iter().filter(|queued| selected.is_none_or(|id| queued_is(&queued.qid, &queued.entry, id))).cloned().collect()
}

/// Whether `selected` names the queue entry: its own queue id, or the submission it answers. Node names an entry by its submission
/// (`makeQueueEntry`), and the queue rows a client holds are named so (`queueOf`, protocol-client session-state.ts), so the id a
/// composer hands back is either one.
pub(super) fn queued_is(qid: &str, entry: &Value, selected: &str) -> bool {
    qid == selected || entry.pointer("/options/clientSubmissionId").and_then(Value::as_str) == Some(selected)
}

/// JavaScript truthiness of a queued value (`if (buffer)`).
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => false,
        Value::String(text) => !text.is_empty(),
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0),
        _ => true,
    }
}

/// `mergePastedField`: the entries' maps in one, an entry's falsy value skipped; `null` when empty.
fn merged_pasted(taken: &[Taken], field: impl Fn(&Taken) -> Option<&Value>) -> Value {
    let mut out = serde_json::Map::new();
    for entry in taken {
        if let Some(Value::Object(map)) = field(entry) {
            for (key, buffer) in map {
                if truthy(buffer) {
                    out.insert(key.clone(), buffer.clone());
                }
            }
        }
    }
    if out.is_empty() { Value::Null } else { Value::Object(out) }
}

pub(super) fn restored_reply(taken: &[Taken], current_text: Option<&str>) -> Value {
    let present = |text: &&str| !mixdog_js::js_trim(text).is_empty();
    let queued_text = taken.iter().map(|entry| entry.text.as_str()).filter(present).collect::<Vec<_>>().join("\n");
    let combined = [queued_text.as_str(), current_text.unwrap_or("")].into_iter().filter(present).collect::<Vec<_>>().join("\n");
    let mut images = merged_pasted(taken, |entry| entry.pasted_images.as_ref());
    // Each image carries the place it was sent at (`order`), the taken entries one after another: an object keyed by ids
    // lists them numerically, and the composer puts them back in this order. A client that reads no `order` keeps the map's.
    if let Value::Object(map) = &mut images {
        let mut offset = 0;
        for entry in taken {
            for (key, at) in &entry.image_positions {
                if let Some(Value::Object(image)) = map.get_mut(key) {
                    image.insert("order".into(), json!(offset + at));
                }
            }
            offset += entry.image_positions.iter().map(|(_, at)| at + 1).max().unwrap_or(0);
        }
    }
    let mut reply = json!({
        "count": taken.len(),
        "ids": taken.iter().map(|entry| entry.id.as_str()).filter(|id| !id.is_empty()).collect::<Vec<_>>(),
        "text": combined,
        "pastedImages": images,
        "pastedTexts": merged_pasted(taken, |entry| entry.pasted_texts.as_ref()),
    });
    let files: Vec<Value> = taken.iter().flat_map(|entry| entry.files.iter().cloned()).collect();
    if !files.is_empty() {
        reply["content"] = Value::Array(files);
    }
    reply
}

// `fixtures/desktop/queue/restore-queued-twin.json`: Node's `restoreQueued` (`take-entries.mjs`), recorded by
// `record-restore-queued.mjs` over a queue, the blobs on disk and the composer's text. Each case is the
// queue as a Node entry; here it is the queue entry the core keeps (`message`, `options.pasted*`).

/// What a mutation appends.
struct Plan {
    kind: PlanKind,
    value: Value,
    /// Recompute the prompt session part after release (`Some(publish)`).
    after: Option<bool>,
    /// A user-submitted prompt for the persisted history.
    prompt: Option<String>,
}

#[allow(clippy::large_enum_variant, reason = "Retain the existing run-plan state by value without boxing each TurnInput")]
enum PlanKind {
    /// The input as the message is built from it, how many of its images went without their original, the op, and whether a
    /// person typed it.
    StartRun(TurnInput, u32, Option<OpRef>, bool),
    /// A worker's wake: the queued completions its turn takes as its input, the op, and the wake's submission.
    StartWake(Vec<super::state::Queued>, Option<OpRef>, String),
    /// Records with their class, display and accept-time notes, then view-only changes.
    Records(Vec<(Record, Class, Display, Vec<Note>)>, Vec<Change>),
    /// [`Self::Records`] of a change that removes the turns it names from the history ([`SessionActor::remove_turns_loop`]).
    Removal(Vec<(Record, Class, Display, Vec<Note>)>, Vec<Change>, Removed),
}

/// The turns a history change removes.
enum Removed {
    /// Every turn, those older than the rows in view included.
    All,
    Turns(std::collections::HashSet<String>),
}

impl Removed {
    fn takes(&self, turn: &str) -> bool {
        match self {
            Self::All => true,
            Self::Turns(turns) => turns.contains(turn),
        }
    }
}

/// The open loop a history change took along with the turn that opened it, until that change's write settles
/// ([`SessionActor::remove_turns_loop`]).
struct RemovedLoop {
    open: super::turn_loop::OpenLoop,
    closing: Option<super::turn_loop::Closing>,
    /// The entry of the header's letting go of the loop, written in the change's unit: stored once it leaves the outbox released,
    /// withdrawn with the change when it fails.
    entry: u64,
}

/// The device and the composer's claim travel with a queue entry until it becomes a turn (`start_next_queued`).
fn with_submitter(entry: &mut Value, submitter: &Submitter) {
    if !submitter.device.is_empty() {
        entry["transcriptMeta"]["device"] = json!(submitter.device);
    }
    entry["restorable"] = json!(submitter.restorable);
}

/// `queue{dequeue, delivered}`.
fn dequeue(qid: &str) -> Record {
    Record::Queue(QueueRecord { qid: id(qid), action: QueueAction::Dequeue, reason: Some(DequeueReason::Delivered), op: None, entry: None })
}

fn turn_of(run: &RunRecord) -> Option<Turn> {
    let status = match run.phase {
        RunPhase::Started => TurnStatus::InProgress,
        RunPhase::Completed => TurnStatus::Completed,
        RunPhase::Failed => TurnStatus::Failed,
        RunPhase::Interrupted => TurnStatus::Interrupted,
        RunPhase::Attempt => return None,
    };
    let error = match &run.detail {
        Some(Slot::Inline(detail)) => serde_json::from_value::<TurnError>(detail.clone()).ok(),
        _ => None,
    };
    let started = run.phase == RunPhase::Started;
    Some(Turn {
        id: TurnId::from(run.rid.as_str()),
        status,
        started_at: run.at.filter(|_| started),
        completed_at: run.at.filter(|_| !started),
        error,
        stop_reason: None,
        termination_reason: None,
        start_position: None,
        end_position: None,
        items: None,
    })
}

fn goal_lane_status(goal: &Goal) -> &str {
    goal.get("status").and_then(Value::as_str).unwrap_or_default()
}

/// A thread's follow of the settings counter (`SettingsChanges`): the count already behind the thread when it began is not its
/// own (a Node session's router counts the announcements delivered after it exists).
pub(crate) struct SettingsFollow {
    changes: watch::Receiver<u64>,
    seen: u64,
    shown: super::turn_ops::ShownSender,
}

impl SettingsFollow {
    /// Follows `changes` from now: what the counter holds is behind the thread.
    pub(crate) fn begin(feed: super::turn_ops::SettingsFeed) -> Self {
        let super::turn_ops::SettingsFeed { mut changes, shown } = feed;
        let seen = *changes.borrow_and_update();
        shown.send_replace(seen);
        Self { changes, seen, shown }
    }

    /// Reports the announcements read so far as shown: the thread's state that counts them is published.
    fn shown(&self) {
        self.shown.send_if_modified(|shown| std::mem::replace(shown, self.seen) != self.seen);
    }

    /// The announcements since the last one read, however many the counter moved while the thread was busy; None once the configuration is gone.
    async fn announced(&mut self) -> Option<u64> {
        self.changes.changed().await.ok()?;
        let count = *self.changes.borrow_and_update();
        let announced = count - self.seen;
        self.seen = count;
        Some(announced)
    }
}

/// The announcements the thread's counter holds beyond what it has read; never ready for a thread without one (or once the configuration is gone).
async fn settings_changed(follow: &mut Option<SettingsFollow>) -> Option<u64> {
    match follow {
        Some(follow) => follow.announced().await,
        None => std::future::pending().await,
    }
}

/// The header change `normalizeStaleCompactingStage` makes: a `compaction` whose `lastStage` is `compacting`, or
/// whose `inProgress` is `true`, with `lastStage: 'interrupted'`, `inProgress: false` and `lastCheckedAt: now`;
/// `None` for any other header.
pub(crate) fn stale_compacting_change(header: &mixdog_store::schema::record::Header, now: i64) -> Option<HeaderChange> {
    let compaction = header.get("compaction")?.as_object()?;
    if compaction.get("lastStage").and_then(Value::as_str) != Some("compacting") && compaction.get("inProgress") != Some(&Value::Bool(true)) {
        return None;
    }
    let mut next = compaction.clone();
    next.insert("lastStage".into(), json!("interrupted"));
    next.insert("inProgress".into(), json!(false));
    next.insert("lastCheckedAt".into(), json!(now));
    let mut set = serde_json::Map::new();
    set.insert("compaction".into(), Value::Object(next));
    Some(HeaderChange { set, ..Default::default() })
}

/// A request routed to the actor.
pub(crate) enum Inbox {
    /// Releases the session's HEAD watch when its `cwd` lies at or under any path in `roots`.
    ReleaseHeadUnder {
        roots: Vec<std::path::PathBuf>,
        tx: oneshot::Sender<()>,
    },
    /// The folder is a project again: the HEAD follow its removal ended starts again.
    RestoreHeadUnder(std::path::PathBuf),
    /// `onGoalStatusChange`: the thread's visible Goal changed.
    GoalChanged(Option<Goal>),
    /// A completion as the session's listeners receive it (`{content, meta}`): shown as a live
    /// card when the card gates admit it.
    CompletionCard {
        content: String,
        meta: Value,
    },
    /// A visualize open a session working for this one drew in its panel: its card `key`, stored once as `row`; `stored`
    /// is told when that record is durable.
    OwnerOpen {
        key: String,
        row: Value,
        stored: oneshot::Sender<Result<(), RunError>>,
    },
    /// The setup tool's desktop request `id` (`notifySessionUi(.., { kind: 'setup-ui', id })`,
    /// taken by the session store's `setup-ui` action): the thread shows it as `setupUiRequest`
    /// until it is settled or `window` (its claim window) ends.
    SetupUiRequest {
        id: String,
        window: std::time::Duration,
    },
    /// The desktop request `id` can no longer be claimed (claimed, or ended unclaimed).
    SetupUiSettled {
        id: String,
    },
    /// `TaskNotifier`: a detached job of this thread finished.
    TaskNotification {
        surface: String,
        task_id: String,
        status: String,
        text: String,
        /// `Some(ORIGIN_CHANNEL)`: a channel notification, queued as an entry of its own
        /// (unique id, no execution) through this same path.
        origin: Option<&'static str>,
        /// The bot-chain hop of the turn that started the job (0: none): the entry carries it as `transcriptMeta.hop`.
        hop: u32,
        /// The thread was loaded when the job finished (Node's owner is the runtime's live
        /// session, `notification-bus.mjs:41`); one opened for the completion is never woken.
        live: bool,
        /// Answered once the queued entry is durable (Node's `settlePendingMessageWrites` after
        /// `enqueuePendingMessage`), or once the same entry, already queued, is.
        durable: Option<oneshot::Sender<Result<(), RunError>>>,
        /// The report's hold on the turn loops waiting on its job: the entry it queues keeps it while it runs unasked.
        hold: Option<mixdog_core_api::work_provenance::WorkLease>,
    },
    /// An agent status signal (`agent_activity.rs`): `named`, the job board's, a job of this thread was added or finished;
    /// otherwise one from a source that names no session.
    AgentActivity {
        named: bool,
    },
    /// Work this thread launched, or descended from work it did, stopped holding its turn loop `at`, or the thread was
    /// published and may have missed such a release while it loaded ([`super::turn_loop`]).
    LoopWorkReleased {
        at: Option<i64>,
    },
    /// The receipts of the executions a producer still holds for this session ([`SessionActor::receipts_due`]). It
    /// arrives here, behind every [`Inbox::TaskNotification`] sent before the producers were asked: a completion a
    /// producer no longer lists was either taken in by then or is listed as on its way.
    CompletionsHeld(super::completion_holders::Holding<std::collections::HashSet<String>>),
    /// A value marked in a session whose text this thread holds reached it (`SensitiveMarks::carry`): what the thread
    /// stored goes as for a mark of its own, whether a turn runs or not.
    SensitiveCarried,
    Request {
        req: CoreRequest,
        tx: Waiter,
    },
    /// A `thread/header/patch` its caller counts only once its own record is committed ([`SessionActor::stored_patch`]).
    /// The attempt goes beside the request, not in it: an operation's parameters are the same each time it is sent.
    StoredPatch {
        req: CoreRequest,
        tx: Waiter,
        attempt: mixdog_core_ports::ports::threads::Attempt,
    },
    /// The op store of this thread's scope (`ThreadOps`): the actor is the scope's only writer.
    Op {
        call: super::thread_ops::OpCall,
        tx: Waiter,
    },
    /// Answered once everything accepted so far is on disk, a write a failed save held going again with it (`Ok`), or
    /// once that write fails (`Err`): a fork copies durable history, so it first makes the one fresh save a turn start makes.
    WritesLanded {
        tx: oneshot::Sender<Result<(), RunError>>,
    },
    /// `thread/window/set`: read in the line of unit reads and installed at the feed's position then (`units.rs`).
    WindowDemand {
        params: mixdog_app_protocol::v2::thread::ThreadWindowSetParams,
        cancel: CancellationToken,
        tx: Waiter,
    },
    /// Answered once the stored records read for the positioned subscriptions so far are read: a positioned snapshot
    /// attached from then on carries them.
    TailReady {
        tx: oneshot::Sender<Result<(), CoreError>>,
    },
    /// Amends stored `turndone` rows with updated `changes` and notifies subscribers when review state
    /// changes (per-turn Undo/Reapply, composer Undo, clear change history, or late seal completion).
    UpdateTurnEndChanges {
        patch: TurnChangesPatch,
        tx: oneshot::Sender<Result<(), CoreError>>,
    },
    /// An acknowledged source for fork, or the idle history a clear must protect.
    ForkPlan {
        idle: bool,
        tx: oneshot::Sender<Result<ForkSource, CoreError>>,
    },
    /// The revision an idle history stands at, for a rewind whose target the stored history resolved.
    RewindRevision {
        tx: oneshot::Sender<Result<HistoryRevision, CoreError>>,
    },
    /// Read-only actor snapshot for `thread/undo/preview` and `thread/undo`.
    UndoSnapshot {
        tx: oneshot::Sender<super::undo::UndoActorSnapshot>,
    },
    /// Atomically claim single-flight undo execution (fresh `Stopping` or retry of `NeedsAttention`).
    UndoBegin {
        op_id: OpId,
        expected_stamp: super::undo::UndoActivityStamp,
        fresh: Option<Box<super::undo::DurablePendingUndo>>,
        tx: oneshot::Sender<Result<super::undo::UndoBeginOutcome, CoreError>>,
    },
    /// Atomically claim single-flight explicit abandon of a pending undo (cancelling an in-flight undo if needed).
    UndoAbandonBegin {
        op_id: OpId,
        tx: oneshot::Sender<Result<super::undo::UndoAbandonBeginOutcome, CoreError>>,
    },
    /// Abort any running or starting turn owned by this thread and wait until it and its review settle.
    UndoStopRunningTurn {
        tx: oneshot::Sender<Result<super::undo::UndoRunStop, CoreError>>,
    },
    /// Persist `header["pendingUndo"]` (or unset when `None`) and publish `thread/pendingUndo/updated`.
    /// When `expected_op_id` is `Some`, the write is skipped if the header no longer names that operation.
    UndoPersistState {
        durable: Option<Box<super::undo::DurablePendingUndo>>,
        op_result: Option<(OpId, Value)>,
        expected_op_id: Option<OpId>,
        tx: oneshot::Sender<Result<(), CoreError>>,
    },
    /// Append a `Record::WorkStop(Stopped)` stripping discarded completion wakes across restarts.
    UndoAppendWorkStop {
        sid: String,
        body: Value,
        tx: oneshot::Sender<Result<(), CoreError>>,
    },
    /// Atomically cut conversation history (unless `skip_rewind`) and persist the settled `Committed` receipt.
    UndoCommitCut {
        durable: Box<super::undo::DurablePendingUndo>,
        skip_rewind: bool,
        tx: oneshot::Sender<Result<(), CoreError>>,
    },
    /// The handle finished the outside reads/writes; decide against that same history.
    CheckedHistory {
        req: CoreRequest,
        revision: HistoryRevision,
        tx: Waiter,
    },
    /// The model rows of records not yet stored, in order (`session.messages` holds them in memory): a body by item id.
    UnsavedRows {
        tx: oneshot::Sender<Vec<(String, Value, bool)>>,
    },
    /// The count of user conversation rows the actor has taken ([`SessionActor::room_rows_commit`]).
    ConversationRows {
        tx: oneshot::Sender<u64>,
    },
    /// What `scheduleQuotaResume` reads of the session.
    QuotaFacts {
        tx: oneshot::Sender<super::quota_lane::ResumeCheck>,
    },
    /// `cancelQuotaResume`: the explicit cancel of the pending resume.
    QuotaCancelled {
        tx: oneshot::Sender<()>,
    },
    /// `subscribeQuotaResume`: the queued resume of this thread (or of every thread) changed.
    QuotaResumeChanged,
    /// `fireQuotaResume({ generation })`: the scheduler fires the queued resume of `generation`.
    QuotaResumeFire {
        generation: u64,
        tx: oneshot::Sender<Result<super::quota_resume_scheduler::FireOutcome, String>>,
    },
    /// `commitSessionCompaction`: a manual compaction's result, committed when no turn runs.
    /// `snapshot`: the model context (item ids) the compaction was planned on.
    CommitCompaction {
        snapshot: Vec<mixdog_core_api::ids::ItemId>,
        compaction: super::run::Compaction,
        header: Option<super::turn_ops::CompactionHeader>,
        tx: oneshot::Sender<Result<super::turn_ops::CompactionCommit, CoreError>>,
    },
    /// `pushNotice(text, tone)` of the hosted runtime with no `transcript` option: the polished
    /// text as a toast of the session. Answered once the toast is in the session's state.
    PushToast {
        text: String,
        tone: String,
        notice: Option<mixdog_agent::env::NoticePayload>,
        tx: oneshot::Sender<Result<(), CoreError>>,
    },
    /// `HeaderUpdates::update_header`: `update` computes a header change on the actor, from the
    /// header as projected, and the change is written as the next record; answered once durable.
    UpdateHeader {
        update: mixdog_core_ports::ports::threads::HeaderUpdate,
        tx: Waiter,
    },
    /// `setSessionProject`: the session is wanted in the registered Project `target` (`None`: the task workspace), among the
    /// registered Projects' identities `projects`. What it means for the session is decided here ([`project_move`]).
    ProjectMove {
        target: Option<String>,
        projects: Vec<String>,
        tx: Waiter,
    },
    /// [`Inbox::UpdateHeader`] whose change awaits an outside read (a route change's skill listing): the actor awaits
    /// it with no other message handled, so every other writer queues behind it, as behind Node's one synchronous pass.
    /// The step must not call the same session's actor.
    UpdateHeaderAwaiting {
        update: AwaitingHeaderUpdate,
        tx: Waiter,
    },
    /// The end of a test's marked turn (`ControlCell::ask_marked`; Node's `markSessionDone`): the mark is cleared and
    /// the prune the turn stopped runs, as a turn's end runs it (`run_ended`).
    #[cfg(test)]
    AskEnded,
    /// The idle deadline, come now: a test on the real clock does not wait out [`IDLE_EVICT`]. The unload is decided as the
    /// deadline's is: a thread that is watched, working or busy stays.
    #[cfg(any(test, feature = "test-support"))]
    IdleDue,
    /// [`Inbox::IdleDue`] for a caller that waits for the decision: answered once the thread stays loaded or has left the
    /// directory (an archive of a tree lets go of what it opened before the next tree starts).
    IdleRelease(oneshot::Sender<()>),
    /// Cold-record release: unloads an idle thread only if no `for_use` open promoted it.
    ColdRelease(oneshot::Sender<()>),
}

/// A route move waiting for its new route's context status: applied, with those figures, when the read returns.
struct PendingMove {
    seq: u64,
    /// The status pass its read is ([`SessionActor::next_status_pass`]).
    pass: u64,
    apply: MoveApply,
}

/// What a pending route move writes once its figures are read.
enum MoveApply {
    /// A `thread/header/patch` request, handled as it would have been.
    Request { req: CoreRequest, tx: Waiter },
    /// The change an [`Inbox::UpdateHeaderAwaiting`] computed.
    Change { change: mixdog_store::schema::record::HeaderChange, tx: Waiter },
}

/// Whether `msg` writes the thread's header: such a message waits behind a pending route move.
fn writes_header(msg: &Inbox) -> bool {
    match msg {
        Inbox::UpdateHeader { .. } | Inbox::UpdateHeaderAwaiting { .. } | Inbox::StoredPatch { .. } | Inbox::ProjectMove { .. } => true,
        Inbox::Request { req, .. } => req.method.as_str() == "thread/header/patch",
        _ => false,
    }
}

/// The end of a continuation decision's task, sent however it ends: armed until the decision is returned, it reports a task that
/// failed, panicked or was dropped as no decision ([`JobDone::GoalDecision`]`(None)`), which clears the pending-decision state
/// (`goal_scheduled`) so the thread is not counted busy for a decision that will never come.
struct DecisionEnd(Option<mpsc::UnboundedSender<JobDone>>);

impl Drop for DecisionEnd {
    fn drop(&mut self) {
        if let Some(jobs) = self.0.take() {
            let _ = jobs.send(JobDone::GoalDecision(None));
        }
    }
}

/// A crashed run's id, what it left, and the end it is closed with when it stores its end as a record.
pub(crate) type RecoveredRun = (String, super::seams::CrashedRows, Option<serde_json::Map<String, Value>>);

/// Results of lane jobs the actor submitted.
/// State-change update to apply durably to stored `turndone` rows.
pub(crate) enum TurnChangesPatch {
    Checkpoint { checkpoint_id: String, changes: Option<mixdog_protocol::TurnEndChanges> },
    ClearAll,
}

#[allow(
    clippy::large_enum_variant,
    reason = "Keep the established actor completion message and encoded record by value; boxing changes the mailbox representation and allocates on every encoded result"
)]
pub(in crate::session) enum JobDone {
    /// A clear whose plan the gate held has ended ([`ClearHold`]): turns may start again.
    ClearSettled,
    /// An in-flight undo execution or crash recovery task ended ([`UndoFlightGuard`]).
    UndoFlightEnded,
    /// Stored history rows read for amending `turndone` `changes` ([`SessionActor::update_turn_end_changes`]).
    TurnEndRowsForAmend {
        rows: Result<Vec<ItemRecord>, CoreError>,
        /// `None`: the review holds nothing to store for the checkpoint now.
        patch: Option<TurnChangesPatch>,
        tx: oneshot::Sender<Result<(), CoreError>>,
    },
    /// `clear_change_history` finished; clear stored `TurnEnd.changes` before replying on success.
    ChangeHistoryCleared {
        op: Option<OpId>,
        tx: Waiter,
        result: Result<Value, CoreError>,
    },
    /// The carry of a Project move the actor began ended ([`project_move`]).
    ProjectMoved(Result<(), CoreError>),
    /// What the runs the process died in leave, by run id ([`SessionActor::recover`]).
    /// Each crashed run with what it left, and the end it is closed with when it stores its end as a record.
    Recovered(Vec<RecoveredRun>),
    /// A send of submission `id` got its answer ([`Submissions::admit`]): `answer` when it succeeded, its receipt.
    SubmissionSettled {
        id: String,
        answer: Option<Value>,
    },
    /// The answer a retry `req` with an op of its own joined a pending send for (`None`: the send's waiter was dropped):
    /// its op settles with it before the retry hears it.
    SubmissionJoined {
        req: CoreRequest,
        tx: Waiter,
        answer: Option<Result<Value, CoreError>>,
    },
    /// The store's receipt of submission `id`, read for the send `req` ([`SessionActor::look_up_submission`]).
    SubmissionLooked {
        id: String,
        req: CoreRequest,
        tx: Waiter,
        found: Result<Option<Value>, CoreError>,
    },
    /// The journal's record of the operation of the stored patch `req`, read for it ([`SessionActor::look_up_stored`]).
    StoredLooked {
        req: CoreRequest,
        tx: Waiter,
        attempt: mixdog_core_ports::ports::threads::Attempt,
        found: Result<Option<super::seams::StoredOp>, CoreError>,
    },
    Encoded {
        id: u64,
        /// The encoding, the live items, and the record as the log stores it when that differs.
        result: Result<EncodedBundle, CoreError>,
    },
    /// The items of a call's early result row, and the row (`None`: the cpu lane could not run it).
    EarlyShown {
        place: u64,
        turn: TurnId,
        shown: Option<(Vec<Shown>, ItemRecord)>,
    },
    PromptSession {
        session: Vec<String>,
        publish: bool,
    },
    PromptPersisted(Vec<String>),
    /// The records whose rows a durable compaction took out of the context ([`SessionActor::mark_archived`]).
    Archived(Vec<u64>),
    /// A read of the line of unit reads ended (`units.rs`).
    UnitsRead(Box<units::UnitsRead>),
    /// The recovery's records are durable (or failed): requests are served again.
    RecoveryDone(Result<(), RunError>),
    /// A closing of the open loop written to be shown once stored was not stored: the closing it owed (see `loop_closing`).
    LoopClosingFailed(super::turn_loop::Closing),
    /// A prompt-history append job ended: the list as the writer saw it, and the appends that did
    /// not land (the write failed, or the lane refused or dropped the job).
    PromptFlushed {
        list: Option<Vec<String>>,
        unwritten: Vec<String>,
    },
    /// A wait of the prompt-history appends ended.
    PromptRetryDue(u64),
    /// A toast's time ran out (pushToast's timer).
    ToastExpired(String),
    /// The debounce of the turn's usage writes ran out ([`USAGE_SAVE_DEBOUNCE`]).
    UsageSaveDue,
    /// A draft file write ran ([`SessionActor::draft_pump`]).
    DraftWritten {
        write: super::turn_draft::DraftWrite,
        result: Result<(), CoreError>,
        ack: Option<oneshot::Sender<Result<(), RunError>>>,
    },
    /// The end record of run `.0` is durable: its draft file goes.
    DraftEnded(String),
    /// [`DRAFT_RETRY`] passed: the draft removals and the sweep that failed run again.
    DraftRetryDue,
    ApprovalId {
        turn: TurnId,
        ask: ApprovalAsk,
        reply: oneshot::Sender<ApprovalResolution>,
        result: Result<ApprovalId, CoreError>,
        /// `approvalSurface` of the asking session: `None` for a top-level one.
        surface: Option<super::delegation::ApprovalSurface>,
    },
    /// The running turn's session gained a sensitive value.
    SensitiveMarked,
    /// A Goal runtime answer for the lane (`None`: the call failed, nothing is published).
    GoalSeen(Option<Option<Goal>>),
    /// `goalTurnSettled`'s Goal.
    GoalSettled(Option<Option<Goal>>),
    /// `goalContinuation`'s decision.
    GoalDecision(Option<mixdog_core_goal::goal::Continuation>),
    /// The user prompt's archive of a finished Goal landed (its id, masked meanwhile).
    GoalArchived(String),
    /// `shouldRunGoalContinuation`'s reads for a dequeued Goal entry (`None`: the call failed).
    GoalEntryChecked {
        entry: Value,
        seen: Option<GoalCheck>,
    },
    /// A drain's reads for the Goal entries it would take: the drain goes on with them.
    SteerGoalsChecked {
        turn: TurnId,
        request: DrainRequest,
        reply: oneshot::Sender<Vec<SteerInput>>,
        checked: std::collections::HashMap<String, bool>,
        seen: Vec<(String, Value, Option<GoalCheck>)>,
    },
    /// `goalControl`'s answer for the request that asked.
    GoalControlled {
        op: Option<OpId>,
        tx: Waiter,
        result: Result<Value, mixdog_core_goal::goal::GoalError>,
    },
    /// A run's committed row with its facts read.
    CommitFacts {
        place: u64,
        turn: TurnId,
        item: ItemCommit,
        turn_final: bool,
        facts: RowFacts,
        ack: oneshot::Sender<Result<(), RunError>>,
    },
    /// A run's row whose facts could never be read (the io lane cannot run the job): the run hears it was not applied.
    CommitUnread {
        place: u64,
        turn: TurnId,
        item: ItemCommit,
        ack: oneshot::Sender<Result<(), RunError>>,
        error: CoreError,
    },
    /// A starting turn's input row with its facts read.
    InputFacts(Box<InputStart>),
    /// A starting turn whose input row's facts could never be read: the turn does not start, and its waiter hears why.
    InputUnread {
        reply: Option<Effect>,
        error: CoreError,
    },
    /// The failed turn's provenance read for a plain retry start.
    RetryProvenance(Box<RetryWait>),
    /// A user Stop's record landed (`Ok`) or failed to be saved.
    StopDurable {
        sid: String,
        result: Result<(), RunError>,
    },
    /// The Goal the runtime shows, read for the pending reminder the starting turn carries.
    ReminderGoal(Box<InputStart>, Option<Goal>),
    /// The quota-failed turn has nothing a resume could replay.
    QuotaUnresumable(TurnId),
    /// `agentStatusState()` read on load or after a job of this thread changed; `listener`: the
    /// status listener's read (see `read_agent_status`).
    AgentStatus {
        agents: mixdog_app_protocol::v2::thread::ThreadAgents,
        listener: bool,
    },
    /// The context status the load's status pass read (`read_context_display`), `null` for none.
    /// `pass` numbers the status pass that read it ([`SessionActor::next_status_pass`]).
    ContextStatus(u64, Value),
    /// The new route's context status a pending route move `seq` read ([`SessionActor::start_route_move`]); `None` when the
    /// read failed or missed its deadline.
    RouteStatus {
        seq: u64,
        status: Option<Value>,
    },
    /// The session's live workspace (`read_live_workspace`).
    LiveWorkspace(u64, Option<Value>),
    /// The follow of the checkout's HEAD that `follow_head` number `seq` made (`None`: outside a git checkout, or no file watcher).
    HeadFollowing(u64, Option<mixdog_scm::head_watch::HeadFollow>),
    /// HEAD of the checkout follow `seq` holds was written outside the session (`git switch`, `git branch -m`, a detach).
    HeadMoved(u64),
    /// The watch of follow `seq` is gone, let go of with the removed folder named.
    HeadEnded(u64, Option<std::path::PathBuf>),
    /// The idle deadline found the thread quiet; `working`: its background work still runs.
    IdleChecked {
        working: bool,
    },
    /// The external agent process idle deadline checked background work; `working`: background work still runs.
    AgentProcessIdleChecked {
        working: bool,
    },
    /// A turn operation's answer (`session/turn_ops.rs`) for the request that asked.
    Replied {
        op: Option<OpId>,
        tx: Waiter,
        result: Result<Value, CoreError>,
    },
    /// A side question's answer (`thread/askSide`); `background`: one the client asked on its own,
    /// bound to the `generation` that started it.
    SideAnswered {
        background: bool,
        generation: u64,
        op: Option<OpId>,
        tx: Waiter,
        result: Result<Value, CoreError>,
    },
    /// Manual compaction `id` ran and its PostCompact hook did: one that changed the history re-marks the Goal reminder.
    /// `requested`: a user's own request (`is_user_compaction`), which is told when nothing changed.
    Compacted {
        id: u64,
        op: Option<OpId>,
        tx: Waiter,
        result: Value,
        recover: bool,
        requested: bool,
    },
    /// Manual compaction `id` ended (its answer follows).
    CompactionEnded(u64),
    /// The compaction the session tool scheduled answered.
    ScheduledCompactionEnded,
    /// The idle auto-clear's check of the thread's context meter answered: whether the turn waiting to start is to be
    /// preceded by a compaction.
    IdleClearChecked(bool),
    /// The idle auto-clear's compaction ended (`None`) or was given up: the turn waiting to start goes on, and a skipped
    /// clear says why.
    IdleClearEnded(Option<String>),
    /// The claim window of the desktop request `id` ended.
    SetupUiExpired(String),
    /// `retainedRetryInput()` for a `turn/retryFailed` that passed its first gates.
    RetryChecked {
        op: Option<OpId>,
        tx: Waiter,
        key: String,
        retained: Option<super::quota_lane::Retained>,
        provenance: Option<Value>,
    },
    /// `finish_quota_settlement`'s `finish_goal` finished on the quota lane.
    QuotaSettlementFinished,
    /// `retainedRetryInput()` for a scheduler fire that passed its first gates.
    QuotaFireChecked {
        generation: u64,
        tx: oneshot::Sender<Result<super::quota_resume_scheduler::FireOutcome, String>>,
        retained: Option<super::quota_lane::Retained>,
        provenance: Option<Value>,
    },
    /// `reactivateUsageLimitedGoal` of a Goal resume answered.
    Resumed(Box<ResumeDone>),
    /// The model context a manual compaction's commit reconciles with (`commitSessionCompaction`).
    CompactionRows(Box<CommitRows>),
    /// The Goal the runtime shows, read for a pre-send compaction's reminder.
    CompactionReminder(Box<compaction_reminder::ReminderRead>),
    /// A durable compaction's prune starts (`pruneCompactedOffloads`): told when done.
    PruneOffloads(oneshot::Sender<()>),
    /// The old tool-result sidecars of the prune under way, listed: the actor decides, the scan and the deletes run off it.
    PruneListed(Vec<std::path::PathBuf>),
    /// The prune under way asks for its deletes: answered with what the session holds now, or none.
    PruneGrant(oneshot::Sender<Option<offload_prune::Held>>),
    /// The prune under way ended.
    Pruned,
}

/// A manual compaction's result and the context read to reconcile it with.
pub(crate) struct CommitRows {
    snapshot: Vec<mixdog_core_api::ids::ItemId>,
    compaction: super::run::Compaction,
    header: Option<super::turn_ops::CompactionHeader>,
    /// `runs_begun` when the read started: a turn begun since owns the context.
    begun: u64,
    rows: Result<Vec<(mixdog_core_api::ids::ItemId, Value)>, CoreError>,
    tx: oneshot::Sender<Result<super::turn_ops::CompactionCommit, CoreError>>,
}

/// `reactivateUsageLimitedGoal`'s answer with what the resume carries to settle it.
pub(crate) struct ResumeDone {
    op: Option<OpId>,
    tx: Waiter,
    key: String,
    goal_id: String,
    generation: Option<u64>,
    token: Arc<super::quota_lane::ResumeToken>,
    result: Result<Option<Goal>, mixdog_core_goal::goal::error::GoalError>,
}

pub(crate) struct InputStart {
    /// The work this start owns: a Stop that froze it while the row was read finishes it here, and it never runs.
    work: WorkRef,
    admitted_pick: Option<Value>,
    input: TurnInput,
    body: Value,
    facts: RowFacts,
    op_ref: Option<OpRef>,
    reply: Option<Effect>,
    prompt: Option<String>,
    wake: bool,
    agent: Option<super::control::AgentStart>,
    routine: Option<super::control::RoutineStart>,
}

impl Submissions {
    /// A committed receipt: the answer every later send of `id` gets. The first one stays.
    fn remember(&mut self, id: &str, answer: Value) {
        if self.answers.contains_key(id) {
            return;
        }
        self.answers.insert(id.to_owned(), answer);
        self.order.push_back(id.to_owned());
        while self.order.len() > SUBMISSION_MEMORY {
            if let Some(oldest) = self.order.pop_front() {
                self.answers.remove(&oldest);
            }
        }
    }

    /// A retry of a send still waiting for its answer joins it, or hears the answer it got. Gives the waiter back when no
    /// send of `id` is pending or the pending one failed (the retry is a new attempt).
    /// `joined` makes the waiter that takes part.
    fn join(&mut self, id: &str, waiter: Waiter, joined: impl FnOnce(Waiter) -> Waiter) -> Option<Waiter> {
        let Some(pending) = self.pending.get(id) else { return Some(waiter) };
        let mut pending = pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        match &mut *pending {
            PendingSubmission::Waiting(waiters) => {
                waiters.push(joined(waiter));
                None
            }
            PendingSubmission::Settled(Some(answer)) => {
                let _ = joined(waiter).send(Ok(Reply::Value(answer.clone())));
                None
            }
            PendingSubmission::Settled(None) => Some(waiter),
        }
    }

    /// Admits a send of `id`: the waiter its plan answers, which hands the answer to the original sender and every retry that
    /// joined meanwhile, then tells the actor (`JobDone::SubmissionSettled`), which keeps a success as the receipt.
    fn admit(&mut self, id: &str, original: Waiter, jobs: mpsc::WeakUnboundedSender<JobDone>) -> Waiter {
        let shared = Arc::new(std::sync::Mutex::new(PendingSubmission::Waiting(Vec::new())));
        self.pending.insert(id.to_owned(), shared.clone());
        let (wrapped, answered) = oneshot::channel::<Result<Reply, CoreError>>();
        let id = id.to_owned();
        tokio::spawn(async move {
            let answer = answered.await.ok();
            let value = match &answer {
                Some(Ok(Reply::Value(value))) => Some(value.clone()),
                _ => None,
            };
            let joined =
                match std::mem::replace(&mut *shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner), PendingSubmission::Settled(value.clone())) {
                    PendingSubmission::Waiting(joined) => joined,
                    PendingSubmission::Settled(_) => Vec::new(),
                };
            for waiter in joined {
                let copy = match &answer {
                    Some(Ok(Reply::Value(value))) => Ok(Reply::Value(value.clone())),
                    Some(Err(error)) => Err(error.clone()),
                    // An answer of another kind, or none: the retry hears the drop, as the original does.
                    _ => continue,
                };
                let _ = waiter.send(copy);
            }
            if let Some(answer) = answer {
                let _ = original.send(answer);
            }
            if let Some(jobs) = jobs.upgrade() {
                let _ = jobs.send(JobDone::SubmissionSettled { id, answer: value });
            }
        });
        wrapped
    }

    /// The answer of a pending send is in: it is no longer pending, and a success is its receipt.
    fn settled(&mut self, id: &str, answer: Option<Value>) {
        self.pending.remove(id);
        if let Some(answer) = answer {
            self.remember(id, answer);
        }
    }
}

/// `pushToast`'s default `ttlMs` (`notice-surface.mjs:10`).
const TOAST_TTL: std::time::Duration = std::time::Duration::from_millis(3000);

/// An opened session asks its producers what they still hold when it carries this many completion receipts
/// ([`SessionActor::receipts_due`]); fewer are not worth the listing.
const RECEIPTS_SHED_MIN: usize = 64;
/// A loaded session asks again after this many more.
const RECEIPTS_SHED_EVERY: usize = 256;

/// `saveSession`'s debounce (`store.mjs`: "debounced (150 ms) unless `opts.immediate`").
const USAGE_SAVE_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(150);

/// How long a draft file whose removal failed first waits before it is removed again ([`SessionActor::draft_failed`]); each
/// round that still owes a write doubles the wait, up to [`DRAFT_RETRY_MAX`].
const DRAFT_RETRY: std::time::Duration = std::time::Duration::from_secs(2);

const DRAFT_RETRY_MAX: std::time::Duration = std::time::Duration::from_secs(300);

pub(crate) struct ActorChannels {
    pub ctl_rx: mpsc::Receiver<Ctl>,
    pub inbox_rx: mpsc::Receiver<Inbox>,
    /// The inbox's sending side, for what must be read in the order of the completions that arrive in it; weak, so the
    /// inbox closes with its handle.
    pub inbox: mpsc::WeakSender<Inbox>,
    pub prod_tx: mpsc::Sender<ProducerMsg>,
    pub prod_rx: mpsc::Receiver<ProducerMsg>,
    pub dur_tx: mpsc::Sender<ToDurability>,
    pub dur_rx: mpsc::Receiver<FromDurability>,
    /// The directory the thread unloads from.
    pub directory: std::sync::Weak<super::directory::DirInner>,
    /// This actor's part of a replay's settled signal.
    #[cfg(feature = "replay-settled")]
    pub settled: Option<Arc<super::replay_settled::Lane>>,
}

// Preparation may finish in any order. Only a ready prefix may affect the actor:
// even a draft marker must not overtake a commit whose attachment read is pending.
#[derive(Default)]
struct ProducerPlaces {
    front: u64,
    places: std::collections::VecDeque<Option<PreparedProducer>>,
}

enum PreparedProducer {
    Message(Box<ProducerMsg>),
    Job(Box<JobDone>),
}

impl ProducerPlaces {
    fn reserve(&mut self) -> u64 {
        let place = self.front + self.places.len() as u64;
        self.places.push_back(None);
        place
    }

    fn put(&mut self, place: u64, msg: PreparedProducer) {
        self.places[(place - self.front) as usize] = Some(msg);
    }

    fn pop(&mut self) -> Option<PreparedProducer> {
        let msg = self.places.front_mut()?.take()?;
        self.places.pop_front();
        self.front += 1;
        Some(msg)
    }
}

#[derive(Clone, Debug)]
pub(super) struct ProvisionalToolIdentity {
    pub(super) item_id: mixdog_core_api::ids::ItemId,
    pub(super) started_at: Option<i64>,
    pub(super) at: Option<i64>,
}

pub(crate) struct SessionActor {
    /// The directory slot the actor holds from its launch to its end. The first field, so it is released before anything else
    /// the actor holds is dropped, the create's reply among them: whoever learns the actor ended finds the slot gone.
    slot: Option<super::directory::SlotLease>,
    id: ThreadId,
    /// The create's seed until the thread's first record is acknowledged (`Init::Create`).
    seed: Option<super::seams::SeededThread>,
    /// A created thread whose `session` record has not settled yet: its failure ends the thread.
    uncreated: bool,
    deps: Arc<SessionDeps>,
    cell: Arc<ControlCell>,
    feed: Arc<dyn Feed>,
    feed_id: FeedId,
    epoch: FeedEpoch,
    seq: u64,
    /// Frames published since the view was last built ([`Self::publish_notes`] defers the view across streaming deltas), and
    /// when it was built.
    deferred_frames: usize,
    view_built_ms: i64,
    /// Node's frame publication of this session's state, announced as `thread/frame` (`phone_frame.rs`).
    frames: super::phone_frame::Frames,
    lineage: Lineage,
    log_id: String,
    acked_end: u64,
    acked: SessionState,
    projected: SessionState,
    outbox: Outbox,
    /// Records released unsaved (a failed barrier) are handed again with the next records (`retry_due`).
    retry_due: bool,
    /// [`Inbox::WritesLanded`] waiters, each with the last entry accepted before it: answered once every record up to that
    /// entry is stored, or with the next failed barrier.
    writes_landed: Vec<(u64, oneshot::Sender<Result<(), RunError>>)>,
    /// The line of unit reads (`units.rs`), and whether one is being read.
    unit_jobs: std::collections::VecDeque<units::UnitJob>,
    unit_reading: bool,
    /// The text items of the running turn that settled before a tool call ([`RunShown::TextSettled`]): at the turn's
    /// close, one no record of the turn holds is stored as a record of its own.
    settled_texts: Vec<mixdog_core_api::ids::ItemId>,
    /// The rows of the running turn whose commit was accepted, stored or not yet: a text one of them holds is that
    /// record's, or the settle's when its record cannot be written ([`Change::Settled`]).
    committed_texts: Vec<mixdog_core_api::ids::ItemId>,
    /// The places in the line that what is released next waits for ([`units::UnitJob::Closing`]): behind a compaction's
    /// divider, and where the line stood when a turn's terminal record was first held for it (`close_marked`).
    closing_pending: usize,
    close_marked: Option<u64>,
    /// The running turns a stored compaction ran in: what such a turn stores that is no message is read from the
    /// records, which tell what the compaction left of the turn.
    compacted: Vec<String>,
    /// The newest stored records as a page of them reads, oldest first: what a positioned snapshot carries. `tail_older`:
    /// records older than them are stored. `tail_next`: one past the newest record the line has read; a subscription
    /// that follows the tail holds every record from there on.
    tail: Vec<Arc<super::reads::StoredUnit>>,
    tail_older: bool,
    tail_next: u64,
    /// The calls of the running turns, folded from the released entries (`units.rs`): how each reads in a stored
    /// record's unit until its turn ends. A demand's read holds the calls as they stood when it began.
    calls: Arc<super::window::Calls>,
    /// Provisional tool-call identities (`call_id -> ProvisionalToolIdentity`) preserved across assistant
    /// commits and later stored-record rereads (`UnitJob::Record` on tool results, `Tail`, `Held`, `Demand`).
    provisional_tool_identities: std::collections::HashMap<String, ProvisionalToolIdentity>,
    /// The arguments the model is streaming for provisional cards, shown on them once a frame ([`Self::push_frame`]).
    tool_args: super::tool_args_preview::ToolArgsPreviews,
    /// Tool call IDs whose assistant record has been durably stored, mapping to `(ordinal, assistant_iid)`,
    /// so late duplicate `ItemStarted` notifications cannot recreate a provisional live card, partial rewinds
    /// retain pre-rewind entries, and amending a tool-result row can re-read its call card. In-flight records
    /// still encoding/flushing are checked via `self.outbox.records()` so an encode failure never leaves stale
    /// entries behind. Inactive entries past the recent tail window are pruned above `COMMITTED_TOOL_CALL_CAP`
    /// while active (`calls`), `detached`, and tail-window calls remain pinned.
    committed_tool_calls: std::collections::HashMap<String, (u64, String)>,
    /// Next `committed_tool_calls.len()` above which `record_committed_tool_call` rescans for evictable entries,
    /// avoiding O(N) scans on every insert when more than `COMMITTED_TOOL_CALL_CAP` entries are pinned.
    committed_tool_calls_prune_at: usize,
    /// Late-sealed `TurnEndChanges` arriving while the turn is still closing (before `store_end`).
    late_turn_changes: std::collections::HashMap<String, Option<mixdog_protocol::TurnEndChanges>>,
    /// Amends of stored turn ends waiting their turn: one runs at a time ([`Self::next_turn_end_amend`]).
    turn_end_amends: std::collections::VecDeque<(TurnChangesPatch, oneshot::Sender<Result<(), CoreError>>)>,
    turn_end_amending: bool,
    /// The read of the newest stored records that failed, until one succeeds: a positioned snapshot is not attached on
    /// it ([`Inbox::TailReady`]).
    tail_unread: Option<CoreError>,
    /// The turn whose input row is being accepted ahead of its `started` record, with where it stores its end.
    starting_end: Option<(TurnId, TurnEndForm)>,
    /// The lowest ordinal a rewind or a clear released since the last publish removed from: the positioned grants are
    /// rebased below it once the history change is published.
    rebase_cut: Option<u64>,
    /// The cause of the last failed barrier, which the next turn's refusal names.
    save_failure: Arc<str>,
    /// A turn asked while records are unsaved (`awaitPreviousTurnDurable`): it starts once they land, and is refused
    /// if their retry fails.
    deferred_start: Option<DeferredStart>,
    /// The turn that just ended never landed its start unit on disk: keep any queued entry in the queue without
    /// immediately re-draining it in a tight loop on settle.
    skip_drain_after_settle: bool,
    /// The idle auto-clear works on the start in `deferred_start`: its meter check or its compaction is under way, and no
    /// turn starts meanwhile ([`Self::starts_gated`]).
    idle_clearing: bool,
    /// Clears the gate released whose copy-and-clear is under way ([`Waiting::Plan`]): no turn starts meanwhile, so a prompt
    /// queued behind the clear runs after it ([`Inbox::ClearSettled`]).
    pub(super) clear_holds: usize,
    /// An undo-to-point execution or crash recovery is currently active on this thread.
    pub(super) undo_in_flight: bool,
    /// Cancellation token for the active undo driver (cancelled by `thread/undo/abandon`).
    pub(super) undo_cancel: Option<CancellationToken>,
    /// Callers waiting for the current undo flight to end before claiming explicit abandon.
    pub(super) undo_flight_waiters: Vec<oneshot::Sender<()>>,
    /// Undo requested abort of a turn currently in `starting` before `start_run_read` completes.
    pub(super) undo_abort_starting: bool,
    /// Monotonic counter incremented each time a turn enters `starting` (detects preview→claim races).
    pub(super) undo_start_seq: u64,
    /// The undo scope last published (`publish_undo_scope`).
    pub(super) undo_scope: String,
    /// Monotonic counter incremented each time an undo commits a cut (drops stale in-flight Goal decisions).
    pub(super) undo_cut_epoch: u64,
    /// `undo_cut_epoch` captured when `schedule_goal_continuation` started its decision task.
    pub(super) goal_decision_cut_epoch: u64,
    /// Undo callers waiting for the active running or starting turn to finish settling.
    pub(super) undo_idle_waiters: Vec<oneshot::Sender<()>>,
    /// Turn currently in `settling` after `run_ended` cleared `self.run`.
    pub(super) settling_turn: Option<TurnId>,
    /// The Project move being carried out ([`project_move`]): it holds the session as a running turn does.
    carry: Option<project_move::Carry>,
    /// The registered Projects' identities as the last Project move request named them: what the session's own Project is
    /// read against.
    projects: Option<Vec<String>>,
    /// While a Project move is recorded or under way: the prompts that were queued when that began. What queued since is
    /// released through the queue's gate when it ends ([`Self::follow_move_hold`]).
    move_base: Option<Vec<String>>,
    /// The idle auto-clear has run for the start about to be taken again: it is decided once, never twice for one start.
    idle_cleared: bool,
    /// The admitted start that already attempted a pre-switch compaction.
    pre_switch_compacted: Option<String>,
    /// Even the absence of a pending pick is frozen across the asynchronous start gates.
    admitted_pick: Option<(String, Option<Value>)>,
    /// The core's hold on new turn starts ([`SessionDeps::start_hold`]), read once where a start is decided: a client's
    /// `turn/start` ([`Self::turn_start`]) and a queue drain ([`Self::drain_gated`]). An in-core start waited it out before it
    /// was admitted (`SessionHandle::turn_start`).
    start_hold: watch::Receiver<StartHold>,
    /// The session's hold on the core while it is busy ([`Self::core_busy`], [`SessionDeps::core_work`]).
    core_busy_hold: Option<Box<dyn super::BusyHold>>,
    /// The outbox entry of the last closed turn's `turnCoverage` record: the turn is settled once it is gone.
    coverage: Option<u64>,
    book: ApprovalBook,
    ops: OpTable,
    run: Option<RunSlot>,
    /// `rt.codeGraphFirstTurnPrewarmDone`: the runtime's first turn armed the code-graph warm.
    first_turn_prewarm_done: bool,
    /// A room member's handed-off questions moved in the changes being published.
    room_questions_moved: bool,
    /// A room member's approvals resolved in the changes being published.
    room_approvals_resolved: Vec<String>,
    /// The running turn is that first turn and has not shown visible output yet.
    turn_prewarm_armed: bool,
    /// The live-workspace reads started; only the latest one's answer is published.
    live_workspace_reads: u64,
    /// The checkout whose HEAD the session follows (its header's `cwd`), the follows started, the cancellation token for
    /// an in-flight follow job, and the task that waits on the shared HEAD watch (ended with the session, or when its `cwd`
    /// moves, or when its project is removed).
    head_cwd: String,
    head_follows: u64,
    head_cancel: CancellationToken,
    head_task: Option<HeadTask>,
    /// The removed folder whose release ended the HEAD follow; `None` while it runs or never ran.
    head_released: Option<std::path::PathBuf>,
    /// `stats.turns`: the turns this thread closed with an end (`publishTurnClose`), which `pickDoneVerb` reads.
    turns_closed: usize,
    /// The session's open turn loop, as the header keeps it ([`super::turn_loop`]); `None` while none is open.
    turn_loop: Option<super::turn_loop::OpenLoop>,
    /// Something that may let go of the open loop happened (work released, the queue or the header changed, the session
    /// opened): it is checked once no turn holds the session ([`SessionActor::settle_idle_loop`]).
    loop_check: bool,
    /// The loop a turn's end closed, owed its closing row until that end carries it.
    loop_closing: Option<super::turn_loop::Closing>,
    /// A write that let go of the open loop in the header (a closing; a history change that took no loop aside) was withdrawn: the
    /// loop is taken back as the header keeps it ([`SessionActor::loop_as_stored`]).
    loop_withdrawn: bool,
    /// The loop a history change took along with the turn that opened it, while that change is not stored
    /// ([`SessionActor::remove_turns_loop`]).
    loop_removed: Option<RemovedLoop>,
    /// The holds the queue keeps, by entry: the reports it took in ([`Inbox::TaskNotification`]) and the sends an earlier
    /// runtime queued on this worker, each kept while its entry runs unasked ([`SessionActor::keep_queue_holds`]).
    queue_holds: std::collections::HashMap<String, Vec<mixdog_core_api::work_provenance::WorkLease>>,
    /// state.stats (usage totals), folded from each model call's usage event.
    stats: super::stats::SessionStats,
    steer_marked: Vec<QueuedId>,
    /// Queue ids currently reserved by an active steer-delivery attempt, keyed by queue id to the
    /// owning [`super::run::AttemptId`]: kept durably in `projected.queue` so a crash/restart recovers
    /// them, and excluded from user delete/restore, prioritize, stop-cancel, queue drain, and duplicate
    /// steer peeks/reservations until the attempt finishes (`Flushed`, `NotSent`, or `PossiblySent`).
    sending_steers: std::collections::HashMap<String, super::run::AttemptId>,
    next_steer_attempt: u64,
    steer_attempts: std::collections::HashMap<super::run::AttemptId, producer::SteerAttempt>,
    /// The calls of the running turn whose wait for the person its abort ended, by call id, with what their card reads: the
    /// abort's `Error: <reason>`, which Node's question and approval waits settle with (`runAbortable`, ask-user-tool.mjs:249,
    /// before-hook.mjs:162) and its eager entry notices to the card (`notifyEarlyResult`, eager-dispatch/entry.mjs:39-44).
    /// Shared with every record encode of the turn, which reads it off the actor.
    abort_ended: Arc<std::collections::HashMap<String, String>>,
    /// The calls, by id, that their runs let go of to go on in the background ([`Ctl::Detach`]): their approvals are
    /// asked and answered whether or not their run still runs.
    detached: std::collections::HashSet<String>,
    /// By detached call id: the provisional result row a failed turn recorded its completion on, and that completion,
    /// which the call's final result carries over ([`Self::settle_detached_result`]).
    detached_failures: std::collections::HashMap<String, (ItemRecord, Value)>,
    /// Opened from the store, not yet resumed: the first resume drains the restored queue.
    restored_queue: bool,
    /// The context display fields a running turn published, held for the turn's end ([`Self::on_context_section`]).
    held_display: Option<ThreadContext>,
    /// What a route move read for the header it is about to write ([`Self::route_status_read`]), taken by the step that accepts the
    /// move: the new route's status, or `None` when the read failed.
    route_status: Option<Option<(u64, Value)>>,
    /// The status passes started, and the newest pass whose result was applied: a result older than that is dropped, whatever its
    /// arrival order.
    status_passes: u64,
    status_applied: u64,
    /// The route move whose new figures are being read off the actor ([`Self::start_route_move`]).
    route_move: Option<PendingMove>,
    /// The header writes that arrived while a route move was pending, in order: they follow it, as Node's route writes queue behind
    /// the one in flight (`routeWrite`, routes-write.mjs:112,129).
    route_queue: std::collections::VecDeque<Inbox>,
    /// The count of route moves started, which names each pending one.
    route_moves: u64,
    /// Which completions showed a live card (Node's per-session execution dedup).
    cards: super::cards::CardGate,
    /// Executions the session's listener took: their queued copy is `suppressDisplay`, and names the card that stands
    /// for it (none when an earlier card does).
    listened: std::collections::HashMap<String, Option<String>>,
    /// Executions whose queued copy a turn took in: its input row shows no row live.
    suppressed: std::collections::HashSet<String>,
    /// The work of the start being read (its provenance or its input row): what a Stop then freezes. A deferred start holds its
    /// own ([`DeferredStart::work`]).
    pending_work: Option<WorkRef>,
    /// The user Stops and the identities each froze ([`super::stop::StopBook`]).
    stops: super::stop::StopBook,
    /// A queue drain waited for [`Self::drain_gated`]: the pump runs it once starts are free.
    drain_held: bool,
    /// Open-time `refresh_resumed_tools` gate holding resumed queue drains until the refreshed tool surface lands.
    resumed_tools: Option<Arc<super::handle::ResumedToolsGate>>,
    /// A delete closed the thread (`Ctl::Delete`): no run starts again.
    deleting: bool,
    /// The thread's tombstone landed (`Ctl::Closed`).
    tombstoned: bool,
    /// The closes not answered yet: each is answered once this session has left memory, or is known to stay
    /// ([`Self::answer_closes`]). Node's `closeSession` returns after `_clearSessionRuntime`, so a resume that follows it
    /// loads the session anew and never meets the closed runtime.
    closed_acks: Vec<oneshot::Sender<()>>,
    /// The Goal a user prompt is archiving, masked from the lane until the archive lands.
    goal_suppressed: String,
    /// A continuation decision is on its way.
    goal_scheduled: bool,
    /// The Goal the lane last saw and the deadline warning it last delivered.
    goal_watch: super::goal_lane::GoalWatch,
    /// A turn ended and its settlement (`turn_settled`) is not back yet: no turn starts.
    settling: bool,
    /// The settling turn is a completion wake (see [`Self::ask_lock_held`]).
    settling_wake: bool,
    /// A worker's settling turn, and the host submissions steered into it: its outcome, told once
    /// the settlement is back.
    agent_done: Vec<(oneshot::Sender<RunOutcome>, RunOutcome)>,
    /// The last completed run's id, stop reason and termination reason (`ask-turn-commit.mjs`): its `turn/completed`
    /// carries the two, which the run record does not keep.
    completed_reasons: Option<(String, Option<String>, Option<String>)>,
    /// A turn's input row facts are being read: it starts next, no other turn does.
    starting: bool,
    /// The starting turn is a completion wake (see [`Self::ask_lock_held`]).
    starting_wake: bool,
    /// How many wakes this worker handed to the agent tool ([`super::WorkerWakes`]): each hand-off's number
    /// (`ControlCell::wake_handoff`).
    wake_handoffs: u64,
    /// Who sent the prompt the next run starts on: its device, and whether the composer may take it back. Set where the
    /// prompt is admitted (`turn/start`, a queued entry that starts), read when the run's input row is built.
    submitter: Option<Submitter>,
    /// `createSubmissionMemory`: the receipts of the thread's submissions by `clientSubmissionId`, so a retried send joins
    /// the original instead of posting the prompt twice; the store's submission index holds every receipt.
    submissions: Submissions,
    /// The parameters of the request whose receipt is being read from the store (a send's, a stored patch's): the inbox
    /// waits, so what came after it is taken after it, and a prune holds what they name ([`Self::prune_held`]).
    submission_lookup: Option<Value>,
    /// The submission the store holds no receipt of, while its send is admitted ([`Self::mutation`] does not ask again).
    submission_looked: Option<String>,
    /// The mutation in hand is a stored patch's ([`Self::stored_patch`]): it is answered at its own record's barrier,
    /// and a precondition that does not hold is its failure, not a reply.
    storing: bool,
    /// A dequeued Goal entry waits on `shouldRunGoalContinuation`: no other turn starts.
    goal_checking: bool,
    /// The runs the process died in are being finalized (`recover`): requests wait for them, so the first read or turn
    /// sees the recovered conversation (Node recovers before the session is returned).
    recovering: bool,
    /// The opener waiting for the open-time recovery.
    opened: Option<oneshot::Sender<()>>,
    /// When a thread nobody watches, quiet since, is unloaded (Node's `idleEvictMs` deadline
    /// on the idle clock); `None` while it is not waiting for that.
    idle_evict_at: Option<tokio::time::Instant>,
    /// When a watched thread, off the idle clock, is looked at for having gone quiet ([`Self::on_rest`]).
    rest_at: Option<tokio::time::Instant>,
    /// When an idle external (ACP) agent process is checked for release while this session stays loaded.
    agent_idle_at: Option<tokio::time::Instant>,
    /// Loaded by an open (a read, a status pass, a carried mark), and no turn has run since: what a sidebar's read loads.
    only_read: bool,
    /// The completion receipts held when the producers were last asked what they still hold, while their answer is awaited:
    /// a receipt recorded after the question is not theirs to let go.
    receipts_asked: Option<std::collections::HashSet<String>>,
    /// How many it held when the last answer was taken; the next question is due a step past it.
    receipts_shed_at: Option<usize>,
    /// The producers never list what they hold in this process ([`super::completion_holders::Holding::Never`]): they
    /// are not asked again.
    receipts_unlistable: bool,
    /// The releases waiting for the idle decision they asked for ([`Inbox::IdleRelease`]): answered once the thread stays, or has
    /// left the directory; dropped with the actor.
    idle_acks: Vec<oneshot::Sender<()>>,
    /// Cold-record releases waiting for the idle decision ([`Inbox::ColdRelease`]): cancelled if a `for_use` open promotes the thread.
    cold_acks: Vec<oneshot::Sender<()>>,
    /// Lets the directory start close work only after the previous actor has disposed of its runtime.
    unload_stopped: Option<oneshot::Sender<()>>,
    /// What an archive preparation of this thread must not cross, as the last step left it ([`super::archive_trees::RetentionMark`]).
    retention_seen: Option<super::archive_trees::RetentionFacts>,
    /// A continuation was asked for while that check ran; it is decided once the check is back.
    goal_deferred: bool,
    /// The last Goal runtime call: each waits for the one before.
    goal_tail: Option<tokio::task::JoinHandle<()>>,
    /// The expiry timer of each toast in the queue (`toastTimers`), by toast id: `thread/clear` and the thread's close cancel them.
    toast_timers: std::collections::HashMap<String, tokio::task::AbortHandle>,
    /// The turn's usage books not yet written, and whether their debounced write is armed (Node's per-iteration
    /// `saveSession` is debounced, `store.mjs` `saveSession`; the turn's terminal save writes what is still waiting).
    usage_unsaved: Option<HeaderChange>,
    usage_save_armed: bool,
    /// The draft file writes not run yet, in order (one runs at a time, [`Self::draft_pump`]), with the producer's ack.
    draft_queue: std::collections::VecDeque<DraftQueueEntry>,
    draft_busy: bool,
    /// The draft write running is a run's own step (it has the producer's ack): no record is handed on until it lands.
    draft_busy_fenced: bool,
    producers: ProducerPlaces,
    /// The run's end, taken while rows it sent before it were still being prepared, or while the prompt row its Stop hands back
    /// was still being saved: it is applied ([`Self::run_ended`]) once they are accepted, or that save landed or failed, as if
    /// it came after them.
    ended_run: Option<(TurnId, RunOutcome, Option<mixdog_protocol::TurnEndChanges>)>,
    /// Runs whose draft could neither be redacted nor removed: nothing more of them is written (`failClosed`,
    /// `turn-checkpoint.mjs:310`).
    draft_stopped: std::collections::HashSet<String>,
    /// Ended runs whose drafts wait for the held records (their end records among them) to land.
    drafts_after_save: Vec<String>,
    /// The tool rows accepted and not yet on disk whose call has a result in its run's draft, by outbox entry: the run and
    /// the call's id. A result leaves its run's draft only when the write of its call's row is acknowledged
    /// ([`Self::durability_acked`]), on a retry or after the run ended as well: until then the draft is the one place a
    /// rewrite or a recovery finds it.
    draft_results: std::collections::HashMap<u64, (String, String)>,
    /// How many times calls have left the session's model context (`mixdog_protocol::tool_call_ids::distinct_id`), shared
    /// with the runs' ports: a run tells its own count before the rewrite that takes calls out, and the header keeps
    /// the count each such record leaves.
    call_epoch: Arc<std::sync::atomic::AtomicU64>,
    /// A call may have entered at the count the header keeps: the next record that takes rows out of the context counts.
    calls_entered: bool,
    /// The drafts of ended runs still on disk, by run id: what each holds and the run's mark subscription, so a value marked
    /// before the file goes is taken out of it ([`JobDone::SensitiveMarked`]).
    ended_drafts: std::collections::HashMap<String, (super::turn_draft::DraftJournal, Box<dyn Send>)>,
    /// Drafts whose removal failed, by run id: removed again on the retry schedule until it succeeds.
    drafts_removing: std::collections::HashSet<String>,
    /// The open's sweep failed: it runs again on the retry schedule, keeping these runs' drafts.
    sweep_due: Option<Vec<String>>,
    /// While a draft write is owed: the wait before the next round ([`DRAFT_RETRY`] doubling up to [`DRAFT_RETRY_MAX`]).
    draft_backoff: Option<std::time::Duration>,
    /// The armed round of owed draft writes; aborted when the session ends.
    draft_retry: Option<tokio::task::JoinHandle<()>>,
    /// The session unloads once everything it accepted is on disk ([`Self::unload`]).
    unload_due: bool,
    /// An unload did not happen for a write's outcome: the write or reconcile it waited for failed, or it found the outcome
    /// owed with no retry to wait on ([`Self::unload`]). Its idle clock, left unarmed, starts over once the outbox is empty
    /// and nothing is owed.
    unload_owed: bool,
    /// Core shutdown stops the thread (`Ctl::Shutdown`).
    shutting_down: bool,
    /// Shutdown's write failed: nothing more is written ([`Self::exit_unwritten`]).
    exit_failed: Option<CoreError>,
    /// Callers released by this pump's entries ([`Effect::AfterPublish`]), told once its frames are published.
    after_publish: Vec<oneshot::Sender<Result<(), CoreError>>>,
    /// The callers waiting for the log's unknown outcome to be reconciled ([`Ctl::Reconcile`]), told by the retry's answer.
    reconciles: Vec<oneshot::Sender<Result<(), CoreError>>>,
    releasing: bool,
    replies_after_publish: Vec<(Waiter, Value)>,
    /// The surfaced tool calls running now (`createActiveToolTracker`'s `activeToolCalls`), by call id: category, count and start.
    active_calls: std::collections::BTreeMap<String, (&'static str, i64, i64)>,
    /// The early results whose card was not shown yet, by call id: each closes its card when the card is shown, unless the
    /// call's committed result was shown first. Emptied when the turn ends.
    early_results: std::collections::HashMap<String, (ItemRecord, ThreadItem)>,
    /// How many settings changes this thread announced (`setupChangeSeq`).
    setup_changes: u64,
    /// The prompt-history appends not on disk yet, and their write-behind and retry (`prompt-history-store.mjs`).
    prompt_appends: prompt_history::AppendQueue,
    /// Answered once the deleted thread's turn ended.
    delete_closed: Option<oneshot::Sender<Result<(), &'static str>>>,
    /// The delete's go for the mark with the header change to append, awaited once `delete_closed` answered.
    delete_mark: Option<oneshot::Receiver<serde_json::Map<String, Value>>>,
    /// Answered at the mark's ack.
    delete_marked: Option<oneshot::Sender<Result<(), RunError>>>,
    generation: u64,
    pending: bool,
    indeterminate: bool,
    save_risk: SaveRisk,
    published_storage: StorageState,
    /// A hidden input's start changed the runtime and no runtime note published it yet (`RunSlot::hidden`): a snapshot shows the
    /// runtime as last published, idle, as Node's store held it (a kickoff sets no busy until the turn's next runtime change).
    runtime_held: std::sync::atomic::AtomicBool,
    ch: ActorChannels,
    jobs_tx: mpsc::UnboundedSender<JobDone>,
    jobs_rx: mpsc::UnboundedReceiver<JobDone>,
    /// The tool-policy surface every run's authorize requests carry.
    surface: watch::Sender<Arc<SessionSurface>>,
    /// The quota-settlement guard and its store calls.
    quota: super::quota_lane::QuotaLane,
    /// `retryClaim`: the `<thread>\0<turnKey>` of the retry already admitted, so a late second
    /// click cannot enqueue another.
    retry_claim: String,
    /// `flags.quotaResumePending`: a quota resume revives the Goal and holds the next turn back.
    quota_pending: Option<Arc<super::quota_lane::ResumeToken>>,
    /// The generation of the queued resume this session last answered (fired, superseded or
    /// found unreplayable). Node cancels that entry synchronously; here the cancel lands on the
    /// quota lane after, so until then the entry is read as gone.
    quota_answered: Option<u64>,
    /// `state.commandBusy` / `flags.autoClearRunning`: compactions running.
    compactions: u32,
    /// The number the last compaction started took ([`JobDone::CompactionEnded`]).
    compaction_seq: u64,
    /// The compaction the idle auto-clear waits on, until it ends or the wait gives up ([`Self::idle_clear_ended`]).
    idle_clear_compaction: Option<u64>,
    /// Compactions still running that no longer own the session: an idle clear's whose wait gave up at its bound
    /// (`compactWithinTimeout` bounds the wait, not the compaction). They hold nothing back, and the next compaction to
    /// start aborts them ([`Self::compacting`]).
    given_up: Vec<u64>,
    /// The side questions in flight (`thread/askSide`).
    side_asks: turn_ops::SideAsks,
    /// `pendingCompactSessionIds` holds this session: the session tool scheduled a compaction for
    /// when the turn settles.
    compact_scheduled: bool,
    /// A user's `/compact` asked while a turn ran (`scheduleCompactForTurnEnd`): it runs once the session is idle, holds no
    /// command and shows nothing queued, after the turn and its queued follow-ups.
    manual_compact_due: bool,
    /// While a drain runs: the queue's ids in order as it started, and the entries it handed back so far
    /// ([`Self::hand_back_all`]).
    drain_handbacks: Option<(Vec<String>, Vec<super::state::Queued>)>,
    /// The scheduled compaction runs (`createCompactionGate`'s tail).
    after_compaction: Option<AfterCompaction>,
    /// A retry the compaction held, released while another turn it held ran: it is the next turn
    /// (Node's retry ask waits on the ask lock behind that turn).
    pending_retry: Option<super::quota_lane::RetryTurn>,
    /// `turn/retryFailed` calls that arrived while the failed turn was still settling; run as soon
    /// as Goal and quota settlement complete.
    settling_retries: Vec<(Option<OpId>, Waiter, String)>,
    /// The next run's input row shows no bubble: it is already on screen (a retained retry's `suppressDisplay`), or it is
    /// for the model alone (a kickoff).
    retry_hidden: bool,
    /// The transcript was rewritten (a compaction, a rewind, a clear, a restarted context) since its lineage
    /// was named: the next turn names a new one (`mintTranscriptEpoch`, `turn-checkpoint.mjs`).
    transcript_rewritten: bool,
    /// The prefix guard of this actor incarnation, handed to each of its runs; it ends with the actor.
    prefix_guard: Arc<super::seams::PrefixGuardSlot>,
    /// A compaction's prune a running turn stopped: it runs once that turn has ended (`offload_prune`).
    prune_deferred: bool,
    /// The prunes that run off the actor, one at a time, each ended before the actor ends (`offload_prune`).
    prunes: offload_prune::Prunes,
    /// The user conversation rows this actor has taken (a prompt, a carried or posted user row): an inheritance decided on
    /// an empty heir writes only while the count still stands ([`Inbox::ConversationRows`]).
    conversation_rows: u64,
    /// `None`: not read yet; `Some(None)`: the failed turn has none.
    retry_provenance: Option<Option<Value>>,
    /// The failed message a retained retry resends (`retainedUserTurn`): the retry row keeps its id and carries its
    /// recorded completions. Taken by the next turn start like `retry_provenance`.
    retry_prior: Option<super::quota_lane::Prior>,
    /// Turns begun so far: a manual compaction's commit is refused when one began since its read.
    runs_begun: u64,
    /// A model call of the running turn already counted its own usage (`usageMetricsTurnIncremental`),
    /// so the turn's end adds no totals.
    usage_incremental: bool,
    /// This runtime's identity among every runtime of the process ([`RUNTIMES`]), minted at boot: its start and stop name it,
    /// since a reopened thread's runtime can start before the earlier one's stop lands.
    runtime: u64,
}

/// The runtimes started in this process: each actor's identity is the next count.
static RUNTIMES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn input_row(
    (iid, turn): (&mixdog_core_api::ids::ItemId, &TurnId),
    op: Option<OpRef>,
    body: Value,
    facts: RowFacts,
    input: &TurnInput,
    has_submitter: bool,
    hidden: bool,
) -> ItemRecord {
    let shown = display_text(input);
    let shown_blank = has_submitter && !facts.visible && facts.prompt.is_none() && !shown.is_empty();
    let listed = facts.visible || shown_blank;
    ItemRecord {
        iid: id(iid.as_str()),
        turn: Some(id(turn.as_str())),
        role: Some(Text::try_from("user").expect("short")),
        form: Form::Message,
        model: true,
        visible: listed && !hidden,
        archive: None,
        op,
        prompt: facts.prompt.or_else(|| shown_blank.then_some(shown)).filter(|_| !hidden).map(Slot::Inline),
        refs: Vec::new().try_into().expect("empty list fits"),
        body: Slot::Inline(body),
    }
}

fn prompt_state(input: &TurnInput, submitter: Option<&Submitter>, wake: bool) -> Arc<PromptState> {
    Arc::new(PromptState::new(PromptFacts {
        text: display_text(input),
        ids: input.options.as_ref().and_then(|options| options.client_submission_id.clone()).filter(|id| !id.is_empty()).into_iter().collect(),
        device: submitter.map(|submitter| submitter.device.clone()).unwrap_or_default(),
        restorable: submitter.is_some_and(|submitter| submitter.restorable) && !wake,
        committed: false,
        shown_commit: None,
        entry: json!({ "message": input.prompt, "options": input.options }),
        user_stopped: false,
        reclaim: None,
    }))
}

struct TurnLaunch {
    turn: TurnId,
    admitted_pick: Option<Value>,
    input: TurnInput,
    input_iid: mixdog_core_api::ids::ItemId,
    input_body: Value,
    input_rx: watch::Receiver<InputState>,
    token: CancellationToken,
    cancel: mixdog_agent::cancel::Cancel,
    shown: Arc<watch::Sender<bool>>,
    review: super::turn_snapshot::TurnSnapshot,
    agent_turn: Option<super::seams::AgentTurn>,
    skill_selection: Option<String>,
    goal_reminder: Option<super::goal_reminder::GoalReminder>,
    notice: super::prompt_notice::CarriedNotice,
    unattended: bool,
}

struct TurnTask {
    warm: super::turn_warm::WarmNote,
    hooks: Arc<dyn super::lifecycle_hooks::LifecycleHooks>,
    thread: ThreadId,
    /// The header as the turn began: the state's allocation, held and not copied.
    header: Arc<mixdog_store::schema::record::Header>,
    review: super::turn_snapshot::TurnSnapshot,
    cancel: mixdog_agent::cancel::Cancel,
    ctl: mpsc::Sender<Ctl>,
    inbox: mpsc::WeakSender<Inbox>,
    turn: TurnId,
}

impl TurnTask {
    async fn run(
        self,
        admission: impl std::future::Future<Output = Result<Box<dyn Send>, mixdog_scm::error::ScmFailure>>,
        future: impl std::future::Future<Output = RunOutcome>,
    ) {
        let Self { warm, hooks, thread, header, review, cancel, ctl, inbox, turn } = self;
        let warm = warm.begin().await;
        let (outcome, admitted) = match admission.await {
            Ok(guard) => (future.await, Some(guard)),
            Err(mixdog_scm::error::ScmFailure::Cancelled) => (RunOutcome::Interrupted, None),
            Err(failure) => {
                let message = super::worktree::thrown_message(&failure);
                (RunOutcome::Failed(TurnError { message, data: json!({}), provider_error: None }), None)
            }
        };
        let failure = match &outcome {
            RunOutcome::Completed(_) => None,
            RunOutcome::Failed(error) => Some(mixdog_mcp::hooks::stop_failure_type(&error.message)),
            RunOutcome::Interrupted => Some("unknown"),
        };
        if let Some(error_type) = failure {
            tokio::spawn(async move { hooks.stop_failure(&thread, &header, error_type).await });
        }
        let changes = review
            .finish_with_late(
                &cancel,
                Some(Box::new(move |checkpoint_id, changes| {
                    if let Some(inbox) = inbox.upgrade() {
                        drop(mixdog_rt::spawn("turn-end-changes-late", TaskClass::Work, async move {
                            let (tx, _rx) = oneshot::channel();
                            let _ = inbox
                                .send(Inbox::UpdateTurnEndChanges { patch: TurnChangesPatch::Checkpoint { checkpoint_id, changes: Some(changes) }, tx })
                                .await;
                        }));
                    }
                })),
            )
            .await;
        drop(warm);
        let _ = ctl.send(Ctl::RunEnded { turn, outcome, changes }).await;
        drop(admitted);
    }
}

async fn sleep_until(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(deadline) => mixdog_rt::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

async fn resumed_tools_settled(gate: Option<&super::handle::ResumedToolsGate>) {
    match gate {
        Some(gate) => gate.settled().await,
        None => std::future::pending().await,
    }
}

/// A delete's go for its mark; an error when the delete dropped it.
async fn mark_go(mark: &mut Option<oneshot::Receiver<serde_json::Map<String, Value>>>) -> Result<serde_json::Map<String, Value>, oneshot::error::RecvError> {
    match mark {
        Some(mark) => mark.await,
        None => std::future::pending().await,
    }
}

/// Evidence behind this session's standing save warning. Outbox entries can disappear when a request is refused
/// or a durability task is lost; neither event proves that a record was saved.
#[derive(Default)]
struct SaveRisk {
    /// Accepted records still owed a write, even if the outbox eventually loses them.
    retained: std::collections::BTreeSet<u64>,
    /// Attempted records whose outcome must be reconciled, including records no longer owed a retry.
    unknown: std::collections::BTreeSet<u64>,
}

impl SaveRisk {
    fn outstanding(&self) -> bool {
        !self.retained.is_empty() || !self.unknown.is_empty()
    }

    fn acked(&mut self, ordinals: &[(u64, u64)]) {
        for &(id, _) in ordinals {
            self.retained.remove(&id);
        }
        // The writer reconciles its pending rollback before it can append and acknowledge anything new.
        if !ordinals.is_empty() {
            self.unknown.clear();
        }
    }
}

#[cfg(test)]
mod save_risk_tests {
    use super::SaveRisk;

    #[test]
    fn clearing_the_outbox_does_not_cover_retained_records() {
        let mut risk = SaveRisk::default();
        risk.retained.insert(5);
        // The outbox can be discarded on handoff failure. Neither that nor an unrelated ack covers record 5.
        risk.acked(&[]);
        risk.acked(&[(6, 10)]);
        assert!(risk.outstanding());
        risk.acked(&[(5, 11)]);
        assert!(!risk.outstanding());
    }
}

impl SessionActor {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: ThreadId,
        deps: Arc<SessionDeps>,
        cell: Arc<ControlCell>,
        feed: Arc<dyn Feed>,
        epoch: FeedEpoch,
        lineage: Lineage,
        log_id: String,
        acked_end: u64,
        state: SessionState,
        surface: watch::Sender<Arc<SessionSurface>>,
        ch: ActorChannels,
    ) -> Self {
        // The owner's start is stamped by the first session of the process (`PENDING_PROCESS_START_MS`).
        pending::owner_started_ms(deps.clock.now_ms());
        let (jobs_tx, jobs_rx) = mpsc::unbounded_channel();
        let goal_watch = super::goal_lane::GoalWatch::new(state.sections.goal.as_ref());
        let stats = super::stats::SessionStats::opened(state.header.get("usageReadout"));
        #[cfg(any(test, feature = "test-support"))]
        let (prompt_marks, record_marks) = (cell.prompt_marks.clone(), cell.record_marks.clone());
        // The idle period of the external agent the thread kept while unloaded goes on, on this load's clock.
        let agent_idle_at = ch.directory.upgrade().and_then(|directory| directory.take_agent_idle_due(&id));
        let turn_loop = super::turn_loop::kept(&state.header, state.window.iter().map(|row| row.item.as_ref()));
        Self {
            goal_watch,
            surface,
            feed_id: FeedId::from(id.as_str()),
            #[cfg(any(test, feature = "test-support"))]
            outbox: Outbox::numbered_on(deps.limits, record_marks),
            #[cfg(not(any(test, feature = "test-support")))]
            outbox: Outbox::new(deps.limits),
            slot: None,
            seed: None,
            uncreated: false,
            id,
            cell,
            feed,
            deferred_frames: 0,
            view_built_ms: 0,
            epoch,
            seq: 0,
            frames: Default::default(),
            lineage,
            log_id,
            acked_end,
            // A session is born with its count (`SessionDirectory::create`). One without it was written by an earlier build
            // or a migration: its calls carry their providers' ids, those that left its context and those of rows it has
            // since cleared too, so every call from here on enters past them, whatever rows it holds now.
            call_epoch: Arc::new(std::sync::atomic::AtomicU64::new(
                state.header.get(mixdog_protocol::tool_call_ids::CALL_EPOCH_KEY).and_then(Value::as_u64).unwrap_or(1),
            )),
            calls_entered: !state.header.contains_key(mixdog_protocol::tool_call_ids::CALL_EPOCH_KEY) || !state.window.is_empty() || state.has_older,
            projected: state.clone(),
            acked: state,
            retry_due: false,
            writes_landed: Vec::new(),
            unit_jobs: std::collections::VecDeque::from([units::UnitJob::Tail]),
            unit_reading: false,
            settled_texts: Vec::new(),
            committed_texts: Vec::new(),
            closing_pending: 0,
            close_marked: None,
            compacted: Vec::new(),
            tail: Vec::new(),
            // Every record stored before the actor began is older than this, and is the first read's to carry.
            tail_older: acked_end > 0,
            tail_next: acked_end,
            calls: Arc::default(),
            provisional_tool_identities: Default::default(),
            tool_args: Default::default(),
            committed_tool_calls: Default::default(),
            committed_tool_calls_prune_at: 0,
            late_turn_changes: Default::default(),
            turn_end_amends: Default::default(),
            turn_end_amending: false,
            tail_unread: None,
            starting_end: None,
            rebase_cut: None,
            save_failure: Arc::from(""),
            deferred_start: None,
            skip_drain_after_settle: false,
            idle_clearing: false,
            clear_holds: 0,
            undo_in_flight: false,
            undo_cancel: None,
            undo_flight_waiters: Vec::new(),
            undo_abort_starting: false,
            undo_start_seq: 0,
            undo_scope: String::new(),
            undo_cut_epoch: 0,
            goal_decision_cut_epoch: 0,
            undo_idle_waiters: Vec::new(),
            settling_turn: None,
            carry: None,
            projects: None,
            move_base: None,
            idle_cleared: false,
            pre_switch_compacted: None,
            admitted_pick: None,
            start_hold: deps.start_hold.clone(),
            core_busy_hold: None,
            coverage: None,
            book: ApprovalBook::default(),
            ops: OpTable::default(),
            run: None,
            first_turn_prewarm_done: false,
            room_questions_moved: false,
            room_approvals_resolved: Vec::new(),
            turn_prewarm_armed: false,
            live_workspace_reads: 0,
            head_cwd: String::new(),
            head_follows: 0,
            head_cancel: CancellationToken::new(),
            head_task: None,
            head_released: None,
            turns_closed: 0,
            turn_loop,
            loop_check: true,
            loop_closing: None,
            loop_withdrawn: false,
            loop_removed: None,
            queue_holds: std::collections::HashMap::new(),
            stats,
            steer_marked: Vec::new(),
            sending_steers: Default::default(),
            next_steer_attempt: 1,
            steer_attempts: Default::default(),
            abort_ended: Default::default(),
            detached: Default::default(),
            detached_failures: Default::default(),
            restored_queue: false,
            held_display: None,
            route_status: None,
            status_passes: 0,
            status_applied: 0,
            route_move: None,
            route_queue: Default::default(),
            route_moves: 0,
            cards: Default::default(),
            listened: Default::default(),
            suppressed: Default::default(),
            pending_work: None,
            stops: Default::default(),
            drain_held: false,
            resumed_tools: None,
            deleting: false,
            tombstoned: false,
            closed_acks: Vec::new(),
            goal_suppressed: String::new(),
            goal_scheduled: false,
            settling: false,
            settling_wake: false,
            agent_done: Vec::new(),
            completed_reasons: None,
            starting: false,
            starting_wake: false,
            wake_handoffs: 0,
            submitter: None,
            submissions: Submissions::default(),
            submission_lookup: None,
            submission_looked: None,
            storing: false,
            goal_checking: false,
            recovering: false,
            opened: None,
            idle_evict_at: None,
            rest_at: None,
            agent_idle_at,
            only_read: false,
            receipts_asked: None,
            receipts_shed_at: None,
            receipts_unlistable: false,
            idle_acks: Vec::new(),
            cold_acks: Vec::new(),
            unload_stopped: None,
            retention_seen: None,
            goal_deferred: false,
            goal_tail: None,
            toast_timers: std::collections::HashMap::new(),
            usage_unsaved: None,
            usage_save_armed: false,
            draft_queue: std::collections::VecDeque::new(),
            draft_busy: false,
            draft_busy_fenced: false,
            producers: ProducerPlaces::default(),
            ended_run: None,
            draft_stopped: std::collections::HashSet::new(),
            drafts_after_save: Vec::new(),
            draft_results: std::collections::HashMap::new(),
            ended_drafts: std::collections::HashMap::new(),
            drafts_removing: std::collections::HashSet::new(),
            sweep_due: None,
            draft_backoff: None,
            draft_retry: None,
            unload_due: false,
            unload_owed: false,
            shutting_down: false,
            exit_failed: None,
            after_publish: Vec::new(),
            reconciles: Vec::new(),
            releasing: false,
            replies_after_publish: Vec::new(),
            active_calls: std::collections::BTreeMap::new(),
            early_results: std::collections::HashMap::new(),
            setup_changes: 0,
            #[cfg(any(test, feature = "test-support"))]
            prompt_appends: prompt_history::AppendQueue::numbered_on(prompt_marks),
            #[cfg(not(any(test, feature = "test-support")))]
            prompt_appends: Default::default(),
            delete_closed: None,
            delete_mark: None,
            delete_marked: None,
            generation: 0,
            pending: false,
            indeterminate: false,
            save_risk: SaveRisk::default(),
            published_storage: StorageState::Ok,
            runtime_held: std::sync::atomic::AtomicBool::new(false),
            ch,
            jobs_tx,
            jobs_rx,
            quota: super::quota_lane::QuotaLane::new(&deps.quota),
            retry_claim: String::new(),
            quota_pending: None,
            quota_answered: None,
            compactions: 0,
            compaction_seq: 0,
            idle_clear_compaction: None,
            given_up: Vec::new(),
            side_asks: turn_ops::SideAsks::default(),
            compact_scheduled: false,
            manual_compact_due: false,
            drain_handbacks: None,
            after_compaction: None,
            pending_retry: None,
            settling_retries: Vec::new(),
            retry_hidden: false,
            transcript_rewritten: false,
            prefix_guard: Arc::default(),
            prune_deferred: false,
            prunes: Default::default(),
            conversation_rows: 0,
            retry_provenance: None,
            retry_prior: None,
            runs_begun: 0,
            usage_incremental: false,
            runtime: 0,
            deps,
        }
    }

    /// Takes the slot the actor holds until it ends ([`super::directory::SlotLease`]).
    pub(crate) fn hold(&mut self, slot: super::directory::SlotLease) {
        self.slot = Some(slot);
    }

    /// Attaches the open-time `refresh_resumed_tools` gate before the actor runs or its handle is published.
    pub(super) fn arm_resumed_tools(&mut self, gate: Arc<super::handle::ResumedToolsGate>) {
        self.resumed_tools = Some(gate);
    }

    pub async fn run(mut self, init: Init) {
        let mut settings = self.boot(init);
        self.stepped();
        loop {
            let deadline = self.book.next_deadline();
            let producers_open = self.outbox.producer_room() && self.producers.places.len() < self.ch.prod_rx.max_capacity();
            let marking = self.delete_closed.is_none() && self.delete_mark.is_some();
            tokio::select! {
                biased;
                // First: a write announces before it answers, so a read sent after the answer sees the change counted.
                Some(announced) = settings_changed(&mut settings) => { self.stepping(); self.on_settings_changed(announced) }
                Some(ctl) = self.ch.ctl_rx.recv() => { self.stepping(); self.on_ctl(ctl) }
                go = mark_go(&mut self.delete_mark), if marking => { self.stepping(); self.mark_deleted(go.ok()) }
                Some(msg) = self.ch.dur_rx.recv() => { self.stepping(); self.on_durability(msg) }
                Some(done) = self.jobs_rx.recv() => { self.stepping(); self.on_job(done) }
                // The core's hold moved while a queue drain waits on it: the pump below drains once it is open (a release, a
                // cancelled drain).
                Ok(()) = self.start_hold.changed(), if self.drain_held => self.stepping(),
                () = resumed_tools_settled(self.resumed_tools.as_deref()), if self.resumed_tools.is_some() => {
                    self.stepping();
                    let cancelled = self.resumed_tools.take().is_some_and(|gate| gate.is_cancelled());
                    if cancelled || self.cell.closed.load(SeqCst) || self.shutting_down {
                        self.drain_held = false;
                    }
                }
                _ = sleep_until(deadline), if deadline.is_some() => { self.stepping(); self.on_deadline() }
                _ = sleep_until(self.idle_evict_at), if self.idle_evict_at.is_some() => { self.stepping(); self.on_idle_evict() }
                _ = sleep_until(self.rest_at), if self.rest_at.is_some() => { self.stepping(); self.on_rest() }
                _ = sleep_until(self.agent_idle_at), if self.agent_idle_at.is_some() => { self.stepping(); self.on_agent_process_idle() }
                _ = sleep_until(self.frames.due()), if self.frames.due().is_some() => {
                    self.stepping();
                    let flushed = self.frames.flush();
                    self.publish_frame(flushed);
                }
                Some(msg) = self.ch.prod_rx.recv(), if producers_open => { self.stepping(); self.on_producer(msg) }
                Some(msg) = self.ch.inbox_rx.recv(), if !self.recovering && self.submission_lookup.is_none() && !self.prune_holds() => { self.stepping(); self.take_inbox(msg).await }
                else => break,
            }
            self.apply_ready_producers();
            if self.producers.places.is_empty()
                && let Some((turn, outcome, changes)) = self.ended_run.take()
            {
                self.run_ended(turn, outcome, changes);
            }
            // Under the inbox's own hold: a lookup, the recovery or a prune's granted deletes hold every write behind them.
            while self.route_move.is_none()
                && !self.recovering
                && self.submission_lookup.is_none()
                && !self.prune_holds()
                && let Some(msg) = self.route_queue.pop_front()
            {
                self.take_inbox(msg).await;
            }
            self.pump();
            if self.take_landed_end() {
                self.pump();
            }
            if self.publish_undo_scope() {
                self.pump();
            }
            if self.settle_idle_loop() {
                self.pump();
            }
            let flushed = if self.outbox.is_empty() { self.frames.chain_end() } else { None };
            self.publish_frame(flushed);
            if self.unload_due && self.outbox.is_empty() && self.save_risk.unknown.is_empty() && !self.pruning() {
                self.unload_due = false;
                if self.tombstoned {
                    self.try_unload();
                } else if self.idle_evict_at.is_none() || !self.idle_acks.is_empty() || !self.cold_acks.is_empty() {
                    self.on_idle_evict();
                }
            }
            if !self.closed_acks.is_empty() && !self.unload_due {
                self.try_unload();
            }
            // Not at once: an unload now could leave under the caller whose write settled the outcome.
            if self.unload_owed && self.outbox.is_empty() && !self.save_risk.outstanding() {
                self.unload_owed = false;
                self.arm_idle_evict();
            }
            if let Some(follow) = &settings {
                follow.shown();
            }
            self.hold_core_while_busy();
            self.publish_flags();
            self.stepped();
            if self.cell.closed.load(SeqCst)
                && self.outbox.is_empty()
                && !self.unload_due
                && self.delete_closed.is_none()
                && self.delete_mark.is_none()
                && !self.end_prunes()
            {
                break;
            }
        }
        self.wind_down();
    }

    fn boot(&mut self, init: Init) -> Option<SettingsFollow> {
        let mut created_at = None;
        self.restored_queue = matches!(init, Init::Open { .. });
        match init {
            Init::Create { session, tx, value, seed, settings, kept } => {
                self.seed = seed;
                self.uncreated = true;
                created_at = settings;
                self.projected.status_pending = true;
                self.acked.status_pending = true;
                let reply = if kept { Effect::Kept { tx, value } } else { Effect::Reply { op: None, tx, value } };
                self.accept_record(session, Class::Normal, Display::None, Vec::new(), vec![reply]);
            }
            Init::Open { fenced, ready } => {
                self.only_read = true;
                for op in fenced {
                    self.ops.fence(&OpId::from(op)).expect("a loading actor has seen no op");
                }
                self.opened = Some(ready);
                self.normalize_stale_compacting();
                self.let_go_of_closed_loop();
                self.recover();
                if !self.recovering {
                    self.recovery_ended();
                }
            }
        }
        // The session is installed (created or resumed): `syncSessionCompaction` (`boot/infrastructure.mjs`).
        self.sync_compaction();
        self.seed_route_config();
        self.seed_todo();
        self.runtime = RUNTIMES.fetch_add(1, SeqCst) + 1;
        self.deps.runtime_hooks.started(&self.id, self.runtime);
        self.load_persisted_prompts();
        self.publish_undo_scope();
        // An open loop the header kept is let go of now when nothing holds it any more (what died with an earlier process).
        self.adopt_earlier_work();
        self.settle_idle_loop();
        self.pump();
        self.cell.queue_holds_work.store(self.queue_holds_work(), SeqCst);
        // Nobody watches it until a client attaches (a worker, a headless run never does): it starts on the idle clock.
        self.arm_idle_evict();
        // `applyResolvedCwd` of the opened session's cwd (`resume.mjs:158`): unchanged.
        self.cwd_applied(false);
        if let Some(agents) = self.agents_with_scope() {
            self.accept_view(Change::Section(Section::Agents(agents)), Vec::new());
        }
        // The state starts with the resume this thread waits on (`getQuotaResume`, `context-state.mjs`).
        self.publish_quota_resume();
        self.read_agent_status(false);
        self.reconcile_offloads();
        self.read_context_display();
        self.read_live_workspace();
        self.follow_head();
        created_at.or_else(|| self.deps.compaction.settings_changes(&self.id).map(SettingsFollow::begin))
    }

    fn publish_flags(&mut self) {
        self.cell.turn_held.store(self.ask_lock_held(), SeqCst);
        self.cell.turn_pending.store(self.turn_pending(), SeqCst);
        self.cell.queue_holds_work.store(self.queue_holds_work(), SeqCst);
        self.cell.undo_blocking.store(self.pending_undo_blocking(), SeqCst);
        self.cell.ui_busy.store(self.ui_busy(), SeqCst);
        self.cell.compacting.store(self.compactions > 0, SeqCst);
        self.cell.gated.store(self.compaction_held(), SeqCst);
        self.note_retention_facts();
        #[cfg(any(test, feature = "test-support"))]
        {
            self.cell.busy.store(self.turn_busy(), SeqCst);
            self.cell.retry_blocked.store(self.retry_blocked(), SeqCst);
            self.cell.goal_pending.store(self.goal_scheduled, SeqCst);
            self.cell.recovered.store(!self.recovering && self.outbox.is_empty(), SeqCst);
            self.cell
                .drafts_settled
                .store(self.draft_queue.is_empty() && !self.draft_busy && self.drafts_removing.is_empty() && self.sweep_due.is_none(), SeqCst);
            // A job's sender is dropped only after its report is sent: read first, so an empty inbox is not one read before
            // the report arrived.
            self.cell.jobs_settled.store(self.jobs_tx.strong_count() == 1 && self.jobs_rx.is_empty(), SeqCst);
            self.cell.unacked.store(self.outbox.unacked(), SeqCst);
            self.cell.handed.store(self.outbox.handed().len(), SeqCst);
        }
        self.cell.stepped.notify_waiters();
    }

    fn wind_down(mut self) {
        if let Some(retry) = self.draft_retry.take() {
            retry.abort();
        }
        if self.draft_backoff.is_some() {
            tracing::warn!("session {}: it ends owing draft file writes; the next open takes them", self.id.as_str());
        }
        self.cancel_toast_timers();
        self.deps.runtime_hooks.stopped(&self.id, self.runtime);
        self.deps.snapshots.runtime_stopped(&self.id);
        let usage = self.deps.gateway_usage.clone();
        tokio::spawn(async move { usage.settle().await });
        let stopped = self.unload_stopped.take();
        self.cell.stepped.notify_waiters();
        drop(self);
        if let Some(stopped) = stopped {
            let _ = stopped.send(());
        }
    }

    // ───────────── accept, encode, hand off, release ─────────────

    /// Applies `change` to the projected state and appends it to the outbox; a durable record
    /// goes to cpu-interactive for its encode.
    fn accept_record(&mut self, record: Record, class: Class, display: Display, notes: Vec<Note>, effects: Vec<Effect>) {
        self.accept_record_entry(record, class, display, notes, effects);
    }

    /// [`Self::accept_record`], answering the outbox entry the record took, for a view that stands on it
    /// ([`Self::accept_view_after`]).
    fn accept_record_entry(&mut self, record: Record, class: Class, display: Display, notes: Vec<Note>, effects: Vec<Effect>) -> u64 {
        self.accept_record_with_final(record, class, display, notes, effects, false)
    }

    fn accept_record_with_final(&mut self, record: Record, class: Class, display: Display, notes: Vec<Note>, effects: Vec<Effect>, turn_final: bool) -> u64 {
        if matches!(&record, Record::Queue(queue) if matches!(queue.action, QueueAction::Enqueue | QueueAction::Prioritize)) {
            self.restored_queue = false;
        }
        // What runs unasked from the queue, and whether a completion wakes a turn (the header's options), hold the open loop.
        if matches!(&record, Record::Queue(_) | Record::Meta(_)) {
            self.loop_check = true;
        }
        let record = Arc::new(record);
        // Rows leave the model context with a compaction or a rewind; a call enters it with the assistant row that makes it.
        let rows_leave = matches!(&*record, Record::Compacted(_) | Record::Rewind(_));
        if let Record::Item(item) = &*record
            && item.role.as_ref().is_some_and(|role| role.as_str() == "assistant")
            && let Slot::Inline(body) = &item.body
            && body.get("toolCalls").and_then(Value::as_array).is_some_and(|calls| !calls.is_empty())
        {
            self.calls_entered = true;
        }
        if let Record::Item(item) = &*record
            && item.model
            && item.form == Form::Message
            && item.role.as_ref().is_some_and(|role| role.as_str() == "user")
            && match &item.body {
                Slot::Inline(body) => super::route_session::has_user_conversation(std::slice::from_ref(body)),
                Slot::Blob(_) => true,
            }
        {
            self.conversation_rows += 1;
        }
        let shown = !matches!(display, Display::Suppressed);
        let moves = HeaderMoves::of(&record, &self.projected.header);
        let window_before = (self.projected.header.get("contextWindow").cloned(), self.projected.header.get("rawContextWindow").cloned());
        let change = Change::Record { record: record.clone(), display };
        let queue_len_before = self.projected.queue.len();
        self.projected.apply(&change, None);
        if self.projected.queue.len() != queue_len_before
            || matches!(&*record, Record::Queue(_) | Record::WorkStop(_))
            || self.projected.header.get("pendingRoute").is_some_and(Value::is_object)
        {
            self.sync_wake_pending();
        }
        if moves.cwd {
            self.follow_head();
        }
        let entry = self.outbox.push(Some((record.clone(), class)), change, notes, effects);
        if self.outbox.has_unsaved() || self.outbox.awaits_retry() {
            self.retry_due = true;
        }
        self.submit_encode(entry, record, shown, turn_final);
        self.follow_header_moves(entry, &moves, &window_before);
        self.receipts_due();
        if rows_leave {
            self.calls_left(class);
        }
        entry
    }

    /// Rows of another session are copied into this one (a fork, an inherited conversation, a kept copy), and their calls
    /// keep the ids they entered that session under, the highest at the count `epoch`. This session counts no lower from
    /// here on, whatever its own header carried, so a call that enters it after those rows left its context equals none
    /// of them. `Some`: the count to store with the rows, when the header keeps a lower one.
    fn calls_copied(&mut self, epoch: u64) -> Option<u64> {
        let held = self.projected.header.get(mixdog_protocol::tool_call_ids::CALL_EPOCH_KEY).and_then(Value::as_u64).unwrap_or(0);
        let count = self.call_epoch.fetch_max(epoch, SeqCst).max(epoch);
        (count > held).then_some(count)
    }

    /// Rows left the model context, the calls among them: the header keeps a count no lower than the one any of them
    /// entered at, so a call that enters after the next start is told apart from them as one that enters now is. The
    /// count moves when a call may have entered at the one kept, and to what a run told ([`RunPort::call_epoch`]).
    fn calls_left(&mut self, class: Class) {
        use mixdog_protocol::tool_call_ids::CALL_EPOCH_KEY;
        let epoch = if std::mem::take(&mut self.calls_entered) { self.call_epoch.fetch_add(1, SeqCst) + 1 } else { self.call_epoch.load(SeqCst) };
        if self.projected.header.get(CALL_EPOCH_KEY).and_then(Value::as_u64).unwrap_or(0) >= epoch {
            return;
        }
        let mut set = serde_json::Map::new();
        set.insert(CALL_EPOCH_KEY.into(), json!(epoch));
        let meta = Record::Meta(MetaRecord { op: None, change: Slot::Inline(HeaderChange { set, ..Default::default() }) });
        self.accept_record(meta, class, Display::None, Vec::new(), Vec::new());
    }

    /// Asks the producers what they still hold once the session's completion receipts have grown by a step: at its open
    /// when it carries [`RECEIPTS_SHED_MIN`], and after every [`RECEIPTS_SHED_EVERY`] more, so a session that stays loaded for
    /// days sheds too. One question is out at a time, every answer puts the next a step further (one that let go of
    /// nothing too), and producers that never list in this process are asked once: no record a session accepts repeats a
    /// question whose answer cannot have changed.
    fn receipts_due(&mut self) {
        if self.receipts_asked.is_some() || self.receipts_unlistable || self.recovering || self.deleting || self.tombstoned || self.uncreated {
            return;
        }
        let held = mixdog_store::completion_receipts::count(&self.projected.header);
        let due = self.receipts_shed_at.map_or(RECEIPTS_SHED_MIN, |at| at + RECEIPTS_SHED_EVERY);
        if held < due {
            return;
        }
        let Some(holders) = self.deps.completion_holders.bound() else { return };
        self.receipts_asked = Some(mixdog_store::completion_receipts::ids(&self.projected.header).map(str::to_owned).collect());
        let (inbox, id) = (self.ch.inbox.clone(), self.id.clone());
        drop(tokio::spawn(async move {
            let held = super::completion_holders::held_receipts(&*holders, &id).await;
            if let Some(inbox) = inbox.upgrade() {
                let _ = inbox.send(Inbox::CompletionsHeld(held)).await;
            }
        }));
    }

    /// The producers' answer: every receipt they were asked about and no longer hold leaves the header, as one header
    /// change. A receipt recorded since the question stays, and so does that of a completion a user Stop made terminal
    /// (`stoppedWork` consumes its redelivery through it).
    fn receipts_listed(&mut self, held: super::completion_holders::Holding<std::collections::HashSet<String>>) {
        use super::completion_holders::Holding;
        let Some(asked) = self.receipts_asked.take() else { return };
        let held = match held {
            Holding::Held(held) if !(self.recovering || self.deleting || self.tombstoned) => held,
            Holding::Never => {
                self.receipts_unlistable = true;
                return;
            }
            // Not listed this time: asked again once the receipts have grown by a step, not by the next record.
            Holding::Held(_) | Holding::Later => {
                self.receipts_shed_at = Some(mixdog_store::completion_receipts::count(&self.projected.header));
                return;
            }
        };
        let header = &self.projected.header;
        let stopped = |qid: &str| mixdog_store::work_stops::stopped(&**header, &mixdog_store::work_stops::queued(qid)).is_some();
        let gone: Vec<String> = mixdog_store::completion_receipts::ids(&**header)
            .filter(|qid| asked.contains(*qid) && !held.contains(*qid) && !stopped(qid))
            .map(str::to_owned)
            .collect();
        if !gone.is_empty() {
            let meta = Record::Meta(MetaRecord { op: None, change: Slot::Inline(mixdog_store::completion_receipts::shed(gone)) });
            self.accept_record(meta, Class::Normal, Display::None, Vec::new(), Vec::new());
        }
        self.receipts_shed_at = Some(mixdog_store::completion_receipts::count(&self.projected.header));
    }

    fn follow_header_moves(&mut self, entry: u64, moves: &HeaderMoves, window_before: &(Option<Value>, Option<Value>)) {
        if moves.window && (self.projected.header.get("contextWindow").cloned(), self.projected.header.get("rawContextWindow").cloned()) != *window_before {
            self.held_display = None;
        }
        let figures = match self.route_status.take().filter(|_| moves.window) {
            Some(Some((pass, status))) => {
                self.apply_measurement(pass, &status);
                Some(self.display_figures(&status))
            }
            Some(None) => Some(self.unread_figures(window_before)),
            None => None,
        };
        if moves.window || moves.held || moves.choice {
            let context = figures.clone().unwrap_or_default();
            self.accept_view_after(Some(entry), Change::Section(Section::Context(context)), Vec::new(), Vec::new());
        }
        if moves.route {
            let route = self.deps.compaction.route_config(&self.projected.header);
            self.accept_view_after(Some(entry), Change::Section(Section::Route(route)), Vec::new(), Vec::new());
        }
        if moves.window {
            if figures.is_none() {
                self.read_context_display();
            }
            if let Some(agents) = self.agents_with_scope() {
                self.accept_view_after(Some(entry), Change::Section(Section::Agents(agents)), Vec::new(), Vec::new());
            }
            self.read_agent_status(false);
        }
        // The workspace is shown again behind the record that moved the Project move: it shows the move only once that record
        // is released, and nothing when its save fails.
        if moves.project_move {
            let workspace = self.projected.sections.workspace.clone();
            self.accept_view_after(Some(entry), Change::Section(Section::Workspace(workspace)), Vec::new(), Vec::new());
        }
        if moves.todo {
            let todo = mixdog_core_ports::ports::todo_list::snapshot_of(&self.projected.header);
            if self.projected.sections.todo != todo {
                self.accept_view_after(Some(entry), Change::Section(Section::Todo(todo)), Vec::new(), Vec::new());
            }
        }
    }

    /// A header change the run's usage reports make, as one meta record; nothing when it changes nothing.
    fn accept_header(&mut self, change: Option<HeaderChange>) {
        // What waits for the debounce is older: it is written first, so this change is not overwritten by it.
        self.save_usage();
        if let Some(change) = change {
            let meta = Record::Meta(MetaRecord { op: None, change: Slot::Inline(change) });
            self.accept_record(meta, Class::Normal, Display::None, Vec::new(), Vec::new());
        }
    }

    fn defer_header(&mut self, change: Option<HeaderChange>) {
        let Some(change) = change else { return };
        let meta = Arc::new(Record::Meta(MetaRecord { op: None, change: Slot::Inline(change.clone()) }));
        self.projected.apply(&Change::Record { record: meta, display: Display::None }, None);
        let unsaved = self.usage_unsaved.get_or_insert_with(HeaderChange::default);
        for key in change.unset {
            unsaved.set.shift_remove(&key);
            if !unsaved.unset.contains(&key) {
                unsaved.unset.push(key);
            }
        }
        for (key, value) in change.set {
            unsaved.unset.retain(|unset| unset != &key);
            unsaved.set.insert(key, value);
        }
        self.publish_live_header();
        if !self.usage_save_armed {
            self.usage_save_armed = true;
            let jobs = self.jobs_tx.clone();
            let due = self.deps.clock.sleep(USAGE_SAVE_DEBOUNCE);
            drop(tokio::spawn(async move {
                due.await;
                let _ = jobs.send(JobDone::UsageSaveDue);
            }));
        }
    }

    /// Writes the usage books still waiting for their debounce.
    fn save_usage(&mut self) {
        self.usage_save_armed = false;
        if let Some(change) = self.usage_unsaved.take() {
            let meta = Record::Meta(MetaRecord { op: None, change: Slot::Inline(change) });
            self.accept_record(meta, Class::Normal, Display::None, Vec::new(), Vec::new());
        }
    }

    /// The live header: the stored one with the usage books still waiting for their write.
    fn publish_live_header(&self) {
        // With no book waiting the live header is the stored one: the cell holds the state's allocation, not a copy of it.
        let Some(unsaved) = &self.usage_unsaved else {
            self.cell.header.store(self.acked.header.clone());
            return self.cell.note_route();
        };
        let mut header = Header::clone(&self.acked.header);
        for key in &unsaved.unset {
            header.shift_remove(key);
        }
        for (key, value) in &unsaved.set {
            header.insert(key.clone(), value.clone());
        }
        self.cell.header.store(Arc::new(header));
        self.cell.note_route();
    }

    /// A view-only change, released in order with the records around it.
    fn accept_view(&mut self, change: Change, notes: Vec<Note>) {
        self.accept_view_with(change, notes, Vec::new());
    }

    /// [`Self::accept_view`], with `effects` that run when the change is released.
    fn accept_view_with(&mut self, change: Change, notes: Vec<Note>, effects: Vec<Effect>) {
        self.accept_view_after(None, change, notes, effects);
    }

    fn tool_call_committed_or_in_flight(&self, call_id: &str) -> bool {
        self.committed_tool_calls.contains_key(call_id) || self.outbox.records().any(|record| assistant_record_has_call_id(record, call_id))
    }

    /// [`Self::accept_view_with`] for a view that stands on the record `needs` accepted before it: it is released
    /// after that record and dropped, failed, with it when the record cannot be encoded. A workspace carries the header's
    /// Project move as each state holds it: the projected header's here, the released header's when it is released
    /// ([`Self::release`]).
    fn accept_view_after(&mut self, needs: Option<u64>, change: Change, mut notes: Vec<Note>, effects: Vec<Effect>) {
        let change = match change {
            Change::Section(Section::Workspace(workspace)) => {
                Change::Section(Section::Workspace(super::thread_settings::with_project_move(workspace, &self.projected.header)))
            }
            Change::ItemStarted { turn, mut item } => {
                if let ThreadItem::ToolCall { id, run, meta, .. } = &mut item {
                    // The card now carries the subject of the arguments the model completed: a preview would only go back.
                    self.tool_args.forget(id);
                    if let Some(call_id) = run.call_id.as_deref()
                        && (self.tool_call_committed_or_in_flight(call_id)
                            || self
                                .projected
                                .window
                                .iter()
                                .any(|row| matches!(&*row.item, ThreadItem::ToolCall { run, .. } if run.call_id.as_deref() == Some(call_id)))
                            || self
                                .acked
                                .window
                                .iter()
                                .any(|row| matches!(&*row.item, ThreadItem::ToolCall { run, .. } if run.call_id.as_deref() == Some(call_id))))
                    {
                        return;
                    }
                    let mut replaced_call_id: Option<String> = None;
                    let existing = self
                        .projected
                        .live
                        .iter()
                        .find_map(|live| match &live.item {
                            ThreadItem::ToolCall { id: live_id, run: live_run, meta: live_meta, .. } if live_id == id => {
                                if live_run.call_id != run.call_id {
                                    replaced_call_id = live_run.call_id.clone();
                                }
                                Some((live_run.started_at, live_meta.at))
                            }
                            _ => None,
                        })
                        .or_else(|| {
                            run.call_id.as_deref().and_then(|cid| self.provisional_tool_identities.get(cid)).map(|identity| (identity.started_at, identity.at))
                        });
                    if let Some(old_call_id) = replaced_call_id {
                        self.provisional_tool_identities.remove(&old_call_id);
                    }
                    let now = self.deps.clock.now_ms();
                    run.live = Some(true);
                    run.completed_count = Some(0);
                    run.started_at = existing.and_then(|(started, _)| started).or(run.started_at).or(Some(now));
                    meta.at = existing.and_then(|(_, at)| at).or(meta.at).or(Some(now));
                    meta.turn_id.get_or_insert_with(|| turn.clone());
                    meta.ext.insert("provisional".into(), Value::Bool(true));
                    if let Some(call_id) = run.call_id.as_deref() {
                        self.provisional_tool_identities
                            .insert(call_id.to_owned(), ProvisionalToolIdentity { item_id: id.clone(), started_at: run.started_at, at: meta.at });
                    }
                    for note in &mut notes {
                        if note.method == "item/started" {
                            *note = Note::new(
                                "item/started",
                                &ItemNotificationParams { thread_id: self.id.clone(), turn_id: turn.clone(), item: item.clone(), room_view: None },
                            );
                        }
                    }
                }
                Change::ItemStarted { turn, item }
            }
            change => change,
        };
        self.projected.apply(&change, None);
        match needs {
            Some(needs) => self.outbox.push_after(needs, change, notes, effects),
            None => self.outbox.push(None, change, notes, effects),
        };
    }

    /// Where the turn of `row` stores its end: its `started` record's mark, which the turn whose input row is accepted
    /// ahead of that record has already.
    fn end_form(&self, row: &ItemRecord) -> Option<TurnEndForm> {
        let turn = row.turn.as_ref()?.as_str();
        let starting = || self.starting_end.as_ref().filter(|(starting, _)| starting.as_str() == turn).map(|(_, end)| *end);
        self.projected.turn_ends.get(turn).copied().or_else(starting)
    }

    /// `shown`: whether the record's items show live (a suppressed row shows none).
    fn submit_encode(&mut self, entry: u64, record: Arc<Record>, shown: bool, turn_final: bool) {
        let deps = self.deps.clone();
        let jobs = self.jobs_tx.clone();
        let thread = self.id.clone();
        // The open turn's `completionVerb`, which its live rows carry.
        let verb = self.run.as_ref().map(|slot| slot.verb);
        // What recovery commits of a crashed turn shows as a reopened history shows it, not as a live turn; so does a
        // display record, which is the row it shows.
        let live = !self.recovering && !matches!(&*record, Record::Item(row) if row.form == Form::Display);
        let turn = self.run.as_ref().map(|slot| slot.transcript.clone());
        let abort_ended = Arc::clone(&self.abort_ended);
        let at = self.deps.clock.now_ms();
        // A reply the history does not stamp shows at the time its row first showed (`streamingTail.at`), else now.
        let reply_at = self.run.as_mut().and_then(|slot| slot.live.tail_at(at)).unwrap_or(at);
        let end = match &*record {
            Record::Item(row) => self.end_form(row),
            _ => None,
        };
        let mut provisional_calls = std::collections::HashMap::new();
        if let Record::Item(row) = &*record
            && row.role.as_ref().is_some_and(|role| role.as_str() == "assistant")
            && let mixdog_store::schema::blob::Slot::Inline(body) = &row.body
        {
            for key in ["toolCalls", "tool_calls"] {
                if let Some(calls) = body.get(key).and_then(Value::as_array) {
                    for call_id in calls.iter().filter_map(|call| call.get("id").and_then(Value::as_str)).filter(|id| !id.is_empty()) {
                        if let Some(identity) = self.provisional_tool_identities.get(call_id) {
                            provisional_calls.insert(call_id.to_owned(), identity.clone());
                        } else if live
                            && let Some(identity) = self.projected.live.iter().find_map(|live_item| match &live_item.item {
                                ThreadItem::ToolCall { id, run, meta, .. } if run.result.is_none() && run.call_id.as_deref() == Some(call_id) => {
                                    Some(ProvisionalToolIdentity { item_id: id.clone(), started_at: run.started_at, at: meta.at })
                                }
                                _ => None,
                            })
                        {
                            provisional_calls.insert(call_id.to_owned(), identity);
                        }
                    }
                }
            }
        }
        // A full cpu lane is waited out: the record is a row of the thread, never dropped for a busy lane.
        let encode = move |lane: &mixdog_rt::InLane<mixdog_rt::CpuInteractive>| {
            // The log holds the record as the sensitive projection stores it; the live rows show it as committed.
            let stored = deps.sensitive.stored(&thread, &record);
            let result = deps.codec.encode(lane, stored.as_ref().unwrap_or(&record)).map(|encoded| {
                let Record::Item(row) = &*record else {
                    return (encoded, Vec::new(), Vec::new());
                };
                // The record's unit: its rows as a page of the log reads them, from this commit and no later read.
                let mut unit: Vec<ThreadItem> = match stored.as_ref().unwrap_or(&record) {
                    Record::Item(logged) if logged.visible => deps.transcript.rows_as(lane, logged, end).into_iter().map(|(item, _)| item).collect(),
                    _ => Vec::new(),
                };
                if !provisional_calls.is_empty() {
                    for item in &mut unit {
                        if let ThreadItem::ToolCall { id, run, meta, .. } = item
                            && let Some(identity) = run.call_id.as_deref().and_then(|cid| provisional_calls.get(cid))
                        {
                            *id = identity.item_id.clone();
                            if identity.started_at.is_some() {
                                run.started_at = identity.started_at;
                            }
                            if identity.at.is_some() {
                                meta.at = identity.at;
                            }
                        }
                    }
                }
                if live
                    && turn_final
                    && let Some(ThreadItem::AgentMessage { meta, .. }) = unit.iter_mut().rev().find(|item| matches!(item, ThreadItem::AgentMessage { .. }))
                {
                    meta.ext.insert("turnFinal".into(), json!(true));
                }
                if !shown {
                    return (encoded, Vec::new(), unit);
                }
                // A turn's end is written once, when the turn closes ([`Self::close_done`], [`Self::close_failed`]): a
                // message a running turn commits shows none, whatever completion it carries (its own, an earlier
                // attempt's, a marker's) and however its turn stores its end. A sealed reply recovery commits has no
                // close: its end shows as history shows it.
                let mut shown: Vec<Shown> = deps
                    .transcript
                    .items_as(lane, row, end)
                    .into_iter()
                    // A row of no turn (an heir's carried conversation) has no close: its end shows as history shows it.
                    .filter(|shown| !live || row.turn.is_none() || !matches!(shown, Shown::Item(ThreadItem::TurnEnd { .. })))
                    .map(|shown| {
                        if !live {
                            return shown;
                        }
                        let (attempt, raw) = match &row.body {
                            mixdog_store::schema::blob::Slot::Inline(body) => {
                                (body.pointer("/meta/transcript/attemptId").and_then(Value::as_str), body.get("content").and_then(Value::as_str))
                            }
                            _ => (None, None),
                        };
                        let live = |item| super::live_end::live_form(item, attempt, verb, turn.as_ref(), raw, reply_at);
                        match shown {
                            Shown::Item(item) => {
                                let mut item = live(item);
                                if let ThreadItem::ToolCall { id, run, meta, .. } = &mut item
                                    && run.result.is_none()
                                    && let Some(identity) = run.call_id.as_deref().and_then(|cid| provisional_calls.get(cid))
                                {
                                    *id = identity.item_id.clone();
                                    if identity.started_at.is_some() {
                                        run.started_at = identity.started_at;
                                    }
                                    if identity.at.is_some() {
                                        meta.at = identity.at;
                                    }
                                }
                                Shown::Item(item)
                            }
                            Shown::Update(item) => Shown::Update(super::live_end::live_result(live(item), at, &abort_ended)),
                        }
                    })
                    .collect();
                if live
                    && turn_final
                    && let Some(Shown::Item(ThreadItem::AgentMessage { meta, .. })) =
                        shown.iter_mut().rev().find(|item| matches!(item, Shown::Item(ThreadItem::AgentMessage { .. })))
                {
                    meta.ext.insert("turnFinal".into(), json!(true));
                }
                (encoded, shown, unit)
            });
            result.map(|(encoded, shown, unit)| (encoded, shown, stored, unit))
        };
        // Never cancelled: the record is the actor's to commit whatever becomes of its turn.
        mixdog_core_base::support::lane_job(self.deps.lanes.cpu, "record-encode", &CancellationToken::new(), encode, move |result| {
            let _ = jobs.send(JobDone::Encoded { id: entry, result: result.and_then(|encoded| encoded) });
        });
    }

    fn on_job(&mut self, done: JobDone) {
        let place = match &done {
            JobDone::EarlyShown { place, .. } | JobDone::CommitFacts { place, .. } | JobDone::CommitUnread { place, .. } => Some(*place),
            _ => None,
        };
        if let Some(place) = place {
            self.producers.put(place, PreparedProducer::Job(Box::new(done)));
            return;
        }
        self.apply_job(done);
    }

    fn apply_job(&mut self, done: JobDone) {
        match done {
            JobDone::Recovered(ended) => self.recovered(ended),
            JobDone::SubmissionSettled { id, answer } => self.submissions.settled(&id, answer),
            JobDone::SubmissionJoined { req, tx, answer } => self.submission_joined(req, tx, answer),
            JobDone::SubmissionLooked { id, req, tx, found } => self.lookup_answered(id, req, tx, found),
            JobDone::StoredLooked { req, tx, attempt, found } => self.stored_looked(req, tx, attempt, found),
            // An encode is pure and its entry's id is never reused: a result whose entry a failed barrier dropped finds
            // none, and one whose entry was kept through a held barrier still lands.
            JobDone::Encoded { id, result } => self.encode_done(id, result),
            // A list computed off the actor can land after a mark that its rows predate: it takes the marks here.
            JobDone::PromptSession { session, publish } => {
                let session = self.redacted_session_prompts(&session);
                self.accept_view(Change::PromptSession { session, publish }, Vec::new())
            }
            JobDone::PromptPersisted(persisted) => {
                let persisted = self.redacted_prompts(&persisted);
                self.accept_view(Change::PromptPersisted(persisted), Vec::new())
            }
            JobDone::Archived(ordinals) => self.show_archived(ordinals),
            JobDone::UnitsRead(read) => self.units_read(*read),
            JobDone::PromptFlushed { list, unwritten } => {
                if let Some(list) = list {
                    let list = self.redacted_prompts(&list);
                    self.accept_view(Change::PromptPersisted(list), Vec::new());
                }
                let next = self.prompt_appends.flushed(unwritten);
                self.run_prompt_step(next);
            }
            // A write that went with an earlier header write disarmed it: nothing is waiting.
            JobDone::UsageSaveDue => {
                if self.usage_save_armed {
                    self.save_usage();
                }
            }
            JobDone::DraftWritten { write, result, ack } => {
                self.draft_busy = false;
                self.draft_busy_fenced = false;
                match &result {
                    Err(error) => self.draft_failed(&write, error),
                    Ok(()) => self.draft_settled(&write),
                }
                if let Some(ack) = ack {
                    let _ = ack.send(Ok(()));
                }
                self.draft_pump();
            }
            JobDone::DraftRetryDue => self.draft_retry(),
            JobDone::DraftEnded(rid) => {
                self.draft_stopped.remove(&rid);
                // A barrier passes records a failed save holds: the end record may still be unsaved, and the draft is
                // what a restart recovers it from, so it goes once the held records land.
                if self.outbox.has_unsaved() {
                    self.drafts_after_save.push(rid);
                } else {
                    self.ended_drafts.remove(&rid);
                    self.draft_push(super::turn_draft::DraftWrite::Remove { rid }, None);
                }
            }
            // A timer cancelled after it fired (its job already queued) finds no owner: its toast is gone.
            JobDone::ToastExpired(id) => {
                if self.toast_timers.remove(&id).is_some() {
                    let mut toasts = self.projected.sections.runtime.as_ref().map(|runtime| runtime.toasts.clone()).unwrap_or_default();
                    toasts.retain(|toast| toast.get("id").and_then(Value::as_str) != Some(id.as_str()));
                    self.accept_view(Change::Section(Section::Toasts(toasts)), Vec::new());
                }
            }
            JobDone::PromptRetryDue(epoch) => {
                if let Some(batch) = self.prompt_appends.due(epoch) {
                    self.flush_prompts(batch);
                }
            }
            JobDone::ApprovalId { turn, ask, reply, result, surface } => self.approval_id(turn, ask, reply, result, surface),
            // Today's `ingestSessionTurn(turn.session)` on a mark (`ask-turn-state.mjs:104`):
            // the search rows get a replacement under the new version, once what the turn
            // committed so far is durable.
            JobDone::SensitiveMarked => self.sensitive_marked(),
            JobDone::GoalSeen(Some(goal)) => {
                self.publish_goal(goal);
            }
            JobDone::GoalSettled(goal) => self.goal_turn_settled(goal),
            JobDone::GoalSeen(None) => {}
            JobDone::EarlyShown { turn, shown, .. } => {
                if let Some((shown, record)) = shown {
                    self.early_shown(&turn, &record, shown);
                }
            }
            JobDone::CommitFacts { turn, item, turn_final, facts, ack, .. } => {
                if self.active(&turn) {
                    // A response commits as one message under its first segment's id, whose rows are its segments'
                    // (`meta.segments`): each of them is this commit's.
                    let segments = item.body.pointer("/meta/segments").and_then(Value::as_array).into_iter().flatten();
                    let named = segments.filter_map(|segment| segment.get("id").and_then(Value::as_str)).map(mixdog_core_api::ids::ItemId::from);
                    self.committed_texts.extend(std::iter::once(item.iid.clone()).chain(named));
                }
                self.mark_committing(&turn, &item);
                self.commit_with_facts(turn, item, turn_final, facts, ack);
            }
            JobDone::RecoveryDone(done) => {
                if let Err(error) = done {
                    tracing::warn!("[session] the recovered turn of {} could not be saved: {error:?}", self.id.as_str());
                }
                self.recovery_ended();
            }
            JobDone::LoopClosingFailed(closing) => {
                // The loop stays open as the header keeps it ([`Self::loop_as_stored`] may have taken it back already), its closing
                // owed as it was until it settles again.
                if self.turn_loop.is_none() {
                    self.turn_loop = super::turn_loop::stored(&self.projected.header);
                }
                if self.loop_closing.is_none() && self.turn_loop.as_ref().is_some_and(|open| open.turn == closing.turn && open.started_at == closing.started_at)
                {
                    self.loop_closing = Some(closing);
                }
            }
            JobDone::CommitUnread { turn, item, ack, error, .. } => {
                self.mark_committing(&turn, &item);
                tracing::warn!(thread = %self.id, "a run's row was not committed: its facts could not be read ({error:?})");
                let _ = ack.send(Err(RunError::NotApplied));
            }
            JobDone::InputUnread { reply, error } => self.input_unread(reply, error),
            JobDone::InputFacts(start) => {
                // `snapshotPendingGoalReminder` reads the Goal at request preparation, after the
                // earlier Goal calls of this thread.
                let (goals, thread) = (self.deps.goals.clone(), self.id.clone());
                self.goal_call(Box::pin(async move {
                    let goal = goals.stored_goal(&thread).await.ok().flatten();
                    JobDone::ReminderGoal(start, goal)
                }));
            }
            JobDone::ReminderGoal(start, goal) => {
                // The read is over: the start's work rides it from here.
                self.pending_work = None;
                self.start_run_read(*start, goal)
            }
            JobDone::StopDurable { sid, result } => self.stop_durable(&sid, result),
            JobDone::RetryProvenance(wait) => self.retry_provenance_read(wait),
            JobDone::Replied { op, tx, result } => self.replied(op, tx, result),
            JobDone::SideAnswered { background, generation, op, tx, result } => self.side_answered(background, generation, op, tx, result),
            JobDone::Compacted { id, op, tx, result, recover, requested } => self.compacted(id, op, tx, result, recover, requested),
            JobDone::CompactionEnded(id) => {
                self.compactions = self.compactions.saturating_sub(1);
                self.given_up.retain(|given_up| *given_up != id);
                if self.idle_clear_compaction == Some(id) {
                    self.idle_clear_compaction = None;
                }
                if !self.compacting() {
                    self.end_command_status();
                    // What queued behind the command goes on (`drain.mjs`: the commandBusy release re-kicks the queue).
                    self.start_next_queued();
                }
                // A busy change (`updateEntryBusy`'s `onBusyChange`): the idle clock starts over.
                self.try_unload();
            }
            JobDone::ScheduledCompactionEnded => self.scheduled_compaction_ended(),
            JobDone::ProjectMoved(result) => self.project_moved(result),
            JobDone::ClearSettled => {
                self.clear_holds = self.clear_holds.saturating_sub(1);
                if self.clear_holds == 0 && !self.deleting {
                    self.start_next_queued();
                }
            }
            JobDone::UndoFlightEnded => {
                self.undo_in_flight = false;
                self.undo_cancel = None;
                self.undo_abort_starting = false;
                self.publish_flags();
                for tx in self.undo_flight_waiters.drain(..) {
                    let _ = tx.send(());
                }
                // If an undo-to-point ended without rewinding history (e.g. NeedsAttention after
                // partial file revert), sync stored TurnEnd.changes for its remaining checkpoints.
                if let Some(durable) = super::undo::pending_undo_from_header(&self.acked.header)
                    && !durable.conversation_cut
                    && !durable.checkpoints.is_empty()
                    && let Some(inbox) = self.ch.inbox.upgrade()
                {
                    let (review, thread) = (self.deps.turn_review.clone(), self.id.clone());
                    let checkpoints: Vec<String> = durable.checkpoints.into_iter().map(|cp| cp.checkpoint_id).collect();
                    drop(mixdog_rt::spawn("undo-turn-changes-sync", TaskClass::Work, async move {
                        for checkpoint_id in checkpoints {
                            let patch = match super::turn_snapshot::read_turn_changes_outcome(&review, thread.as_str(), &checkpoint_id).await {
                                super::turn_snapshot::TurnChangesOutcome::Ready(changes) => Some(TurnChangesPatch::Checkpoint { checkpoint_id, changes }),
                                super::turn_snapshot::TurnChangesOutcome::Missing => Some(TurnChangesPatch::Checkpoint { checkpoint_id, changes: None }),
                                super::turn_snapshot::TurnChangesOutcome::Unchanged => None,
                            };
                            if let Some(patch) = patch {
                                let (tx, rx) = oneshot::channel();
                                if inbox.send(Inbox::UpdateTurnEndChanges { patch, tx }).await.is_ok() {
                                    let _ = rx.await;
                                }
                            }
                        }
                    }));
                }
                if !self.deleting && !self.pending_undo_blocking() {
                    let committed = self
                        .projected
                        .sections
                        .pending_undo
                        .as_ref()
                        .and_then(|p| p.receipt.as_ref())
                        .is_some_and(|r| r.outcome == mixdog_app_protocol::v2::thread::UndoOutcome::Committed);
                    if !committed {
                        self.start_next_queued();
                    }
                    self.try_unload();
                }
            }
            JobDone::TurnEndRowsForAmend { rows, patch, tx } => {
                self.turn_end_amending = false;
                match (patch, rows) {
                    (Some(patch), Ok(rows)) => self.apply_turn_end_amends(rows, patch, tx),
                    (Some(_), Err(err)) => {
                        let _ = tx.send(Err(err));
                    }
                    (None, _) => {
                        let _ = tx.send(Ok(()));
                    }
                }
                self.next_turn_end_amend();
            }
            JobDone::ChangeHistoryCleared { op, tx, result } => {
                if result.is_ok() {
                    let (done_tx, done_rx) = oneshot::channel();
                    self.update_turn_end_changes(TurnChangesPatch::ClearAll, done_tx);
                    let jobs = self.jobs_tx.clone();
                    tokio::spawn(async move {
                        let final_result = match done_rx.await {
                            Ok(Ok(())) => result,
                            Ok(Err(err)) => Err(err),
                            Err(_) => Err(CoreError::Internal { incident_id: "turn-end-amend channel closed".into() }),
                        };
                        let _ = jobs.send(JobDone::Replied { op, tx, result: final_result });
                    });
                } else {
                    self.replied(op, tx, result);
                }
            }
            JobDone::IdleClearChecked(due) => self.idle_clear_checked(due),
            JobDone::IdleClearEnded(skipped) => self.idle_clear_ended(skipped),
            JobDone::SetupUiExpired(id) => self.setup_ui_settled(&id),
            JobDone::RetryChecked { op, tx, key, retained, provenance } => self.retry_checked(op, tx, key, retained, provenance),
            JobDone::QuotaSettlementFinished => {
                self.quota.settling = self.quota.settling.saturating_sub(1);
                self.flush_settling_retries();
                self.try_unload();
            }
            JobDone::QuotaFireChecked { generation, tx, retained, provenance } => self.quota_fire_checked(generation, tx, retained, provenance),
            JobDone::Resumed(done) => self.resumed(*done),
            JobDone::CompactionRows(done) => self.compaction_rows(*done),
            JobDone::CompactionReminder(read) => self.compaction_reminder_read(*read),
            JobDone::PruneOffloads(told) => self.prune_offloads(told),
            JobDone::PruneListed(candidates) => self.prune_listed(candidates),
            JobDone::PruneGrant(grant) => self.prune_grant(grant),
            JobDone::Pruned => self.pruned(),
            JobDone::QuotaUnresumable(turn) => {
                self.notice_coded(
                    Some(&turn),
                    super::quota_lane::UNRESUMABLE,
                    "warn",
                    mixdog_agent::env::NoticePayload::new(super::quota_lane::UNRESUMABLE_CODE),
                );
            }
            JobDone::AgentStatus { agents, listener } => self.agent_status(agents, listener),
            JobDone::ContextStatus(pass, status) => self.context_display(pass, &status),
            JobDone::RouteStatus { seq, status } => self.route_status_read(seq, status),
            JobDone::LiveWorkspace(read, workspace) => {
                let workspace = super::thread_settings::with_project_move(workspace, &self.projected.header);
                if read == self.live_workspace_reads && !self.tombstoned && !self.cell.closed.load(SeqCst) && self.projected.sections.workspace != workspace {
                    self.accept_view(Change::Section(Section::Workspace(workspace)), Vec::new());
                }
            }
            JobDone::HeadFollowing(seq, follow) => self.head_following(seq, follow),
            JobDone::HeadMoved(seq) => {
                if seq == self.head_follows {
                    self.read_live_workspace();
                }
            }
            JobDone::HeadEnded(seq, released) => self.head_ended(seq, released),
            JobDone::IdleChecked { working } => self.idle_checked(working),
            JobDone::AgentProcessIdleChecked { working } => self.agent_process_idle_checked(working),
            JobDone::GoalDecision(decision) => self.goal_decision(decision),
            JobDone::GoalEntryChecked { entry, seen } => self.goal_entry_checked(entry, seen),
            JobDone::SteerGoalsChecked { turn, request, reply, mut checked, seen } => {
                for (qid, entry, read) in seen {
                    let due = self.goal_due(&entry, read);
                    checked.insert(qid, due);
                }
                self.take_steers(turn, request, reply, checked);
            }
            JobDone::GoalControlled { op, tx, result } => self.goal_controlled(op, tx, result),
            JobDone::GoalArchived(id) => {
                // `settle`: the mask lifts and the lane shows the record as it now is.
                if self.goal_suppressed == id {
                    self.goal_suppressed.clear();
                }
                self.refresh_goal();
            }
        }
    }

    fn lookup_answered(&mut self, id: String, req: CoreRequest, tx: Waiter, found: Result<Option<Value>, CoreError>) {
        self.submission_lookup = None;
        match found {
            Ok(Some(answer)) => {
                self.submissions.remember(&id, answer.clone());
                self.answer_op(&req, tx, answer);
            }
            Ok(None) => {
                self.submission_looked = Some(id);
                if let Err((error, tx)) = self.mutation(req, tx) {
                    let _ = tx.send(Err(error));
                }
                self.submission_looked = None;
            }
            Err(error) => {
                if let Some(op) = &req.op {
                    self.ops.failed(op, &error);
                }
                let _ = tx.send(Err(error));
            }
        }
    }

    fn encode_done(&mut self, id: u64, result: Result<EncodedBundle, CoreError>) {
        match result {
            Ok((encoded, shown, stored, unit)) => {
                if let Some(entry) = self.outbox.get_mut(id)
                    && let Change::Record { display, .. } = &mut entry.change
                    && !shown.is_empty()
                {
                    *display = Display::Items(shown);
                }
                self.outbox.encoded(id, encoded, stored, unit);
                if self.outbox.has_unsaved() || self.outbox.awaits_retry() {
                    self.retry_due = true;
                }
            }
            Err(error) => {
                for entry in self.outbox.remove_unit(id) {
                    let gone = entry.id;
                    self.fail_entry(entry, &error);
                    for dependent in self.outbox.remove_needing(gone) {
                        self.fail_entry(dependent, &error);
                    }
                }
                self.rebuild_projected();
            }
        }
    }

    fn sensitive_marked(&mut self) {
        self.redact_prompts();
        let marks = self.deps.sensitive.clone();
        let mut rewrites = Vec::new();
        for (rid, (journal, _)) in &mut self.ended_drafts {
            rewrites.push((rid.clone(), journal.reset(&*marks, &self.id)));
        }
        for (rid, body) in rewrites {
            self.outbox.drop_drafts(&rid);
            self.draft_push(super::turn_draft::DraftWrite::Replace { rid, body }, None);
        }
        if self.run.is_some() {
            let marks = self.deps.sensitive.clone();
            if let Some(run) = self.run.as_mut()
                && run.journal.written()
            {
                let body = run.journal.reset(&*marks, &self.id);
                let rid = run.turn.as_str().to_owned();
                self.outbox.drop_drafts(&rid);
                self.draft_push(super::turn_draft::DraftWrite::Replace { rid, body }, None);
            }
            let ack = self.ingest_when_durable();
            self.outbox.push(None, Change::Barrier, Vec::new(), vec![Effect::ItemAck(ack)]);
        }
    }

    fn goal_turn_settled(&mut self, goal: Option<Option<Goal>>) {
        self.settling = false;
        self.settling_turn = None;
        self.wake_undo_idle_waiters();
        for (done, outcome) in std::mem::take(&mut self.agent_done) {
            let _ = done.send(outcome);
        }
        self.finish_quota_settlement(goal.clone().flatten().as_ref());
        let active = goal.and_then(|goal| self.publish_goal(goal)).is_some_and(|goal| goal_lane_status(&goal) == "active");
        if self.deleting {
            self.flush_settling_retries();
            return;
        }
        let skip_drain = std::mem::take(&mut self.skip_drain_after_settle);
        if !self.pending_undo_blocking() && (std::mem::take(&mut self.compact_scheduled) | self.cell.pending_compact.swap(false, SeqCst)) {
            self.run_scheduled_compaction(active);
            self.flush_settling_retries();
            return;
        }
        if !skip_drain {
            self.start_next_queued();
        }
        if active {
            self.schedule_goal_continuation();
        }
        self.flush_settling_retries();
        self.try_unload();
    }

    fn input_unread(&mut self, reply: Option<Effect>, error: CoreError) {
        tracing::warn!(thread = %self.id, "a turn did not start: its input row's facts could not be read ({error:?})");
        self.starting = false;
        self.wake_undo_idle_waiters();
        if let Some(work) = self.pending_work.take()
            && let Some(sid) = self.stop_or_latched(&work)
        {
            return self.finish_stopped_start(work, reply, &sid);
        }
        self.submitter = None;
        self.retry_provenance = None;
        self.retry_prior = None;
        self.refuse_start(reply, &error);
    }

    fn retry_provenance_read(&mut self, wait: Box<RetryWait>) {
        let RetryWait { input, body, op_ref, reply, prompt, wake, provenance, prior, work } = *wait;
        self.starting = false;
        self.pending_work = None;
        if self.deleting {
            self.wake_undo_idle_waiters();
            self.refuse_start(reply, &CoreError::ThreadClosing { thread_id: self.id.clone() });
            return;
        }
        if self.pending_undo_blocking() || self.undo_abort_starting {
            self.undo_abort_starting = false;
            self.submitter = None;
            self.retry_provenance = None;
            self.retry_prior = None;
            self.retry_hidden = false;
            self.wake_undo_idle_waiters();
            self.refuse_start(reply, &coded("session", TURN_STOPPED, "Cancelled by undo."));
            return;
        }
        self.wake_undo_idle_waiters();
        self.retry_provenance = Some(provenance);
        self.retry_prior = prior;
        self.start_run_with(DeferredStart { input, body, op_ref, reply, prompt, wake, retried: false, work });
    }

    // ───────────── the Goal lane ─────────────

    /// Hands encoded records to the durability task in order, releases what is ready, and
    /// publishes the released frames and the storage state.
    fn pump(&mut self) {
        if let Some(error) = self.exit_failed.clone()
            && !self.outbox.is_empty()
        {
            self.fail_all(error);
        }
        if !self.hand_off() {
            return;
        }
        let (notes, header_moved) = self.release_ready();
        self.publish_released(notes, header_moved);
        // A history change that took a loop is stored: the loop is gone with the turn that opened it.
        if !self.loop_removal_pending() {
            self.loop_removed = None;
        }
        self.begin_due_move();
        self.follow_move_hold();
        if !self.starts_gated() {
            // The loop settles before a start the gate held resumes: one nothing holds any more (its work ended while the start
            // waited) closes as of then, and the turn opens a loop of its own rather than joining it.
            let deferred = self.deferred_start.take();
            if deferred.is_some() || (self.drain_held && !self.drain_gated()) {
                self.settle_idle_loop();
            }
            if let Some(start) = deferred {
                self.start_run_with(start);
            } else if !self.drain_gated() && std::mem::take(&mut self.drain_held) {
                self.start_next_queued();
            }
        }
    }

    /// `false` when the durability task is gone and every entry was failed.
    fn hand_off(&mut self) -> bool {
        let units = if self.draft_fenced() { Vec::new() } else { self.outbox.handoff(self.ch.dur_tx.capacity(), std::mem::take(&mut self.retry_due)) };
        for unit in units {
            let msg = ToDurability::Append { generation: self.generation, records: unit.records };
            if self.ch.dur_tx.try_send(msg).is_err() {
                self.indeterminate = true;
                tracing::error!(
                    session = self.id.as_str(),
                    generation = self.generation,
                    unsaved = self.outbox.unsaved_records().count(),
                    retained = ?self.save_risk.retained,
                    unknown = ?self.save_risk.unknown,
                    "durability task lost at handoff"
                );
                self.fail_all(CoreError::StorageIndeterminate { scope: "thread".into() });
                return false;
            }
        }
        true
    }

    fn release_ready(&mut self) -> (Vec<Note>, bool) {
        let mut notes = Vec::new();
        let mut header_moved = false;
        self.releasing = true;
        loop {
            // A turn's terminal record is released once the line has delivered everything stored before it: no state,
            // in a frame or in a snapshot, shows the turn ended without its last output and its end. What is released
            // so far goes out first, then the line; a read still in flight leaves the record for the pump that follows it.
            // It waits for the line as it stood then, not for what is asked of the line meanwhile. A compaction's divider
            // is delivered the same way before anything released after its record (the runtime leaving `compacting`).
            let closing = self.outbox.closes_turn_next();
            if closing.is_some() || self.closing_pending > 0 {
                if !notes.is_empty() {
                    fold_room_view(&mut notes);
                    self.publish(std::mem::take(&mut notes));
                }
                self.releasing = false;
                self.next_unit_job();
                self.releasing = true;
                // Marked once for each terminal record: one withdrawn since leaves the next turn's its own mark.
                if closing.is_some() && self.closing_pending == 0 && self.close_marked != closing && (self.unit_reading || !self.unit_jobs.is_empty()) {
                    self.close_marked = closing;
                    self.closing_pending += 1;
                    self.unit_jobs.push_back(units::UnitJob::Closing);
                }
                if self.closing_pending > 0 {
                    break;
                }
            }
            // An atomic dequeue+row unit goes out when nothing waits in the line: the unit of the row it stored then
            // follows the frame that takes the entry off the queue before any other frame, so no client holds the entry in
            // neither the queue nor the rows. What is released so far goes out first, then the line; a read in flight holds
            // the dequeue for the pump that follows it.
            if self.outbox.dequeue_unit_next() && self.line_busy() {
                if !notes.is_empty() {
                    fold_room_view(&mut notes);
                    self.publish(std::mem::take(&mut notes));
                }
                self.releasing = false;
                self.next_unit_job();
                self.releasing = true;
                if self.line_busy() {
                    break;
                }
            }
            let Some(ready) = self.outbox.pop_ready() else { break };
            match ready {
                Ready::Release(entry, ordinal) => header_moved |= self.release(entry, ordinal, &mut notes),
                Ready::Show(entry) => header_moved |= self.release(entry, None, &mut notes),
                Ready::Settle(entry, ordinal) => self.settle(entry, ordinal),
            }
            // A history change is out, and the grants rebased ([`Self::publish_notes`]), before anything released after
            // it: no frame of the new lineage is delivered by a grant of the old one.
            if self.rebase_cut.is_some() {
                fold_room_view(&mut notes);
                self.publish(std::mem::take(&mut notes));
            }
        }
        self.releasing = false;
        // Both states have folded everything accepted, each into a copy of its own header: they say the same again, and hold
        // it once.
        if self.outbox.is_empty() && !Arc::ptr_eq(&self.projected.header, &self.acked.header) && self.projected.header == self.acked.header {
            self.projected.header = self.acked.header.clone();
        }
        if self.outbox.is_empty() {
            self.projected.share_window(&self.acked);
        }
        if !self.writes_landed.is_empty() {
            let (landed, waiting): (Vec<_>, Vec<_>) =
                std::mem::take(&mut self.writes_landed).into_iter().partition(|(through, _)| !self.outbox.unwritten_through(*through));
            self.writes_landed = waiting;
            for (_, tx) in landed {
                let _ = tx.send(Ok(()));
            }
        }
        (notes, header_moved)
    }

    fn publish_released(&mut self, mut notes: Vec<Note>, header_moved: bool) {
        fold_room_view(&mut notes);
        let storage = self.storage();
        if storage != self.published_storage {
            self.published_storage = storage;
            notes.push(self.storage_note());
        }
        if !notes.is_empty() || header_moved {
            self.publish(notes);
        }
        // The units of the records this release stored go out behind the frames it published.
        self.next_unit_job();
        for released in self.after_publish.drain(..) {
            let _ = released.send(Ok(()));
        }
        self.publish_cell();
        for (tx, value) in self.replies_after_publish.drain(..) {
            let _ = tx.send(Ok(Reply::Value(value)));
        }
    }

    /// An entry shown before it settled (or held by a failed barrier) settles: a record's rows get the ordinal it was written
    /// at, and the effects it still holds run (a held entry ran its own at the failure).
    fn settle(&mut self, entry: Entry, ordinal: Option<u64>) {
        self.saved(&entry, ordinal);
        // What [`Self::release`] does at a durable compaction's ordinal: the rows it took out of the context show it.
        if entry.shown && archives_rows(&entry.change, ordinal) {
            self.mark_archived();
        }
        if let Some(ordinal) = ordinal {
            self.stored(&entry.change, &entry.unit, ordinal);
        }
        for effect in entry.effects {
            self.effect_done(effect);
        }
    }

    /// A record released unsaved is durable now: its rows get the ordinal it was written at.
    fn saved(&mut self, entry: &Entry, ordinal: Option<u64>) {
        let Some(ordinal) = ordinal else { return };
        self.acked_end = self.acked_end.max(ordinal + 1);
        if let Change::Record { display: Display::Items(shown), .. } = &entry.change {
            for item in shown.iter().filter_map(|shown| match shown {
                Shown::Item(item) => Some(item),
                Shown::Update(_) => None,
            }) {
                for state in [&mut self.acked, &mut self.projected] {
                    if let Some(row) = state.window.iter_mut().find(|row| row.item.id() == item.id()) {
                        row.ordinal = Some(ordinal);
                    }
                }
            }
        }
    }

    fn storage(&self) -> StorageState {
        if self.indeterminate {
            StorageState::Indeterminate
        } else if self.pending {
            StorageState::DurabilityPending
        } else {
            StorageState::Ok
        }
    }

    /// Applies a released entry to the acked state; `true` when it changed the stored header. The view (`thread/read`, a
    /// snapshot's summary) is published then even when no note carries the change: Node's rows read the live session
    /// (`session-catalog.mjs`), as after a compaction that shows nothing live.
    fn release(&mut self, mut entry: Entry, ordinal: Option<u64>, notes: &mut Vec<Note>) -> bool {
        let first_note = notes.len();
        // The workspace shown carries the Project move of the header as released, whatever was accepted since it was read: a
        // move whose record is not released, or whose save failed, is never shown.
        if let Change::Section(Section::Workspace(workspace)) = &mut entry.change {
            *workspace = super::thread_settings::with_project_move(workspace.take(), &self.acked.header);
        }
        let title = self.acked.sections.title.clone();
        let prompts = self.acked.prompt_history.clone();
        let queue_rows = self.acked.queued_rows();
        let asked = |acked: &SessionState| acked.sections.approvals.as_ref().and_then(|approvals| approvals.handoff_questions.clone());
        let asked_before = asked(&self.acked);
        // A settled segment shows only when no row of its item is in view now (`Change::Settled`): its note is told then.
        // A positioned subscription is sent no row by it: the text is its reply's record's, which reaches it as that
        // record's unit, and until then it holds the text as it streamed.
        if let Change::Settled { turn, item } = &entry.change
            && !self.acked.window.iter().any(|row| row.item.id() == item.id())
        {
            let told = ItemNotificationParams { thread_id: self.id.clone(), turn_id: turn.clone(), item: item.clone(), room_view: None };
            notes.push(Note::new("item/completed", &told).of_record(self.acked.history_rev, &self.id, turn));
        }
        let header_before = self.acked.header.clone();
        let browser_approval_resolved = matches!(
            &entry.change,
            Change::Record { record, .. }
                if matches!(
                    &**record,
                    Record::Approval(approval)
                        if approval.phase != ApprovalPhase::Requested
                            && self.acked.approvals.get(approval.aid.as_str()).is_some_and(|row| row.browser)
                )
        );
        if let Change::Record { record, .. } = &entry.change
            && let Record::Rewind(rewind) = &**record
        {
            self.rebase_cut = Some(self.rebase_cut.map_or(rewind.to_ordinal, |cut| cut.min(rewind.to_ordinal)));
            // The stored tail a positioned snapshot carries ends where the history now ends.
            self.tail.retain(|unit| unit.ordinal < rewind.to_ordinal);
            // A record committed and not yet sent that the rewind removed is no occurrence of the new lineage.
            self.unit_jobs.retain(|job| !matches!(job, units::UnitJob::Unit(unit) if unit.ordinal >= rewind.to_ordinal));
        }
        self.acked.apply(&entry.change, ordinal);
        // A room member's handed-off questions moved: its room is published again once this view
        // is out (`noteMemberRows`).
        if asked(&self.acked) != asked_before && mixdog_core_base::rooms::ids::room_member_of_session(self.id.as_str()).is_some() {
            self.room_questions_moved = true;
        }
        // A room member's approval resolved: its room stops showing it once this view is out.
        if let Change::Record { record, .. } = &entry.change
            && let Record::Approval(approval) = &**record
            && approval.phase != ApprovalPhase::Requested
            && mixdog_core_base::rooms::ids::room_member_of_session(self.id.as_str()).is_some()
        {
            self.room_approvals_resolved.push(approval.aid.as_str().to_owned());
        }
        if let Some(ordinal) = ordinal {
            self.acked_end = self.acked_end.max(ordinal + 1);
        }
        if let Change::EarlyResult { row, update } = &entry.change {
            self.early_result(row, update.clone(), notes);
            if let Some(turn) = self.running(row) {
                self.call_ended(turn, update, false);
            }
        }
        self.fold_shown_items(&entry.change, ordinal, notes);
        let header_moved = matches!(&entry.change, Change::Record { record, .. } if matches!(**record, Record::Meta(_) | Record::Session(_)));
        let queue_moved = matches!(&entry.change, Change::Record { record, .. } if matches!(**record, Record::Queue(_) | Record::WorkStop(_)));
        if header_moved {
            self.publish_live_header();
            self.refresh_surface();
            // `sessionRecords.onChange`: this session's stored record changed.
            self.deps.agent_signals.session_record(self.id.as_str());
            self.sync_wake_pending();
        } else if !Arc::ptr_eq(&header_before, &self.acked.header) {
            // A fold of its own changed the header (a completion's receipt, a Stop's `stoppedWork` and `owedStops`): the cell
            // is the acked header for its readers, and would otherwise keep the map from before for good.
            self.publish_live_header();
            self.sync_wake_pending();
        } else if queue_moved {
            self.sync_wake_pending();
        }
        notes.extend(entry.notes);
        self.tell_visible_items(&entry.change, notes);
        // A note that tells a record's rows is, for a positioned subscription, the feed moving on and no row: the record
        // reaches it as its unit, once stored and by its grant alone ([`Self::stored`]).
        if matches!(&entry.change, Change::Record { .. } | Change::EarlyResult { .. } | Change::Archived(_) | Change::Card(_)) {
            let lineage = self.acked.history_rev;
            for note in notes[first_note..].iter_mut().filter(|note| note.method == "item/completed" && note.positioned.is_none()) {
                *note = note.clone().of_record(lineage, &self.id, &TurnId::from(""));
            }
        }
        if let Some(ordinal) = ordinal {
            self.stored(&entry.change, &entry.unit, ordinal);
        }
        self.derived_notes(&entry.change, &title, &queue_rows, browser_approval_resolved, notes);
        // The list is replaced whole when an entry moves it: the same list is no change, with nothing compared.
        if !Arc::ptr_eq(&prompts, &self.acked.prompt_history)
            && let Some(change) = prompt_history::change(&prompts, &self.acked.prompt_history)
        {
            notes.push(Note::new("thread/promptHistory/updated", &ThreadSectionParams { thread_id: self.id.clone(), value: change }));
        }
        // A durable compaction that took rows out of the context: the rows in view show it, as a reopened window does.
        if archives_rows(&entry.change, ordinal) {
            self.mark_archived();
        }
        for effect in entry.effects {
            self.effect_done(effect);
        }
        header_moved
    }

    fn fold_shown_items(&mut self, change: &Change, ordinal: Option<u64>, notes: &mut Vec<Note>) {
        let Change::Record { record, display: Display::Items(shown) } = change else { return };
        match &**record {
            Record::Item(row) => {
                for shown in shown {
                    match shown {
                        Shown::Item(item) => {
                            let folded = match item {
                                ThreadItem::ToolCall { run, .. } => {
                                    run.call_id.as_ref().and_then(|call| self.early_results.remove(call)).and_then(|(_, update)| self.fold_early(&update))
                                }
                                _ => None,
                            };
                            self.track_active_tool(folded.as_ref().unwrap_or(item));
                            if let Some(ordinal) = ordinal
                                && let Some(projected) = self.projected.window.iter_mut().find(|projected| projected.item.id() == item.id())
                            {
                                projected.ordinal = Some(ordinal);
                            }
                        }
                        Shown::Update(update) => {
                            if let ThreadItem::ToolCall { run, .. } = update
                                && let Some(call) = &run.call_id
                            {
                                self.early_results.remove(call);
                            }
                            self.track_active_tool(update);
                            if let Some(merged) = self.acked.shown_for(update) {
                                notes.push(item_completed(&self.id, row, &merged));
                            }
                        }
                    }
                }
            }
            Record::Amend(_) => {
                for shown in shown {
                    match shown {
                        Shown::Update(update @ ThreadItem::ToolCall { run, .. }) => {
                            if let Some(call) = &run.call_id {
                                self.early_results.remove(call);
                            }
                            self.track_active_tool(update);
                            if let Some(merged) = self.acked.shown_for(update) {
                                let turn_id = match &*merged {
                                    ThreadItem::ToolCall { meta, .. } => meta.turn_id.clone().unwrap_or_else(|| TurnId::from("")),
                                    _ => TurnId::from(""),
                                };
                                notes.push(Note::new(
                                    "item/completed",
                                    &ItemNotificationParams { thread_id: self.id.clone(), turn_id, item: (*merged).clone(), room_view: None },
                                ));
                            }
                        }
                        Shown::Update(update @ ThreadItem::TurnEnd { .. }) => {
                            let item = self.acked.shown_for(update).map_or_else(|| update.clone(), |merged| (*merged).clone());
                            let turn_id = match &item {
                                ThreadItem::TurnEnd { meta, .. } => meta.turn_id.clone().unwrap_or_else(|| TurnId::from("")),
                                _ => TurnId::from(""),
                            };
                            notes.push(Note::new("item/completed", &ItemNotificationParams { thread_id: self.id.clone(), turn_id, item, room_view: None }));
                        }
                        _ => continue,
                    }
                }
            }
            _ => {}
        }
    }

    fn tell_visible_items(&self, change: &Change, notes: &mut Vec<Note>) {
        if let Change::Record { record, display: Display::Items(shown) } = change
            && let Record::Item(row) = &**record
            && row.visible
        {
            for shown in shown {
                let Shown::Item(item) = shown else { continue };
                let told = self.acked.window.iter().find(|held| held.item.id() == item.id()).map_or_else(|| item.clone(), |held| (*held.item).clone());
                notes.push(item_completed(&self.id, row, &told));
            }
        }
    }

    fn derived_notes(&self, change: &Change, title_before: &Option<String>, queue_before: &[Value], browser_approval_resolved: bool, notes: &mut Vec<Note>) {
        let thread = &self.id;
        match change {
            Change::Record { record, .. } => match &**record {
                Record::Run(run) => {
                    if let Some(mut turn) = turn_of(run) {
                        if let Some((_, stop, termination)) =
                            self.completed_reasons.as_ref().filter(|(rid, ..)| run.phase == RunPhase::Completed && rid == run.rid.as_str())
                        {
                            turn.stop_reason = stop.clone();
                            turn.termination_reason = termination.clone();
                        }
                        let method = if run.phase == RunPhase::Started { "turn/started" } else { "turn/completed" };
                        notes.push(Note::new(method, &TurnNotificationParams { thread_id: thread.clone(), turn }));
                        // The runtime changes at both ends: busy with its spinner as the turn begins, idle as it ends. A hidden
                        // input's start is published with the runtime's next change (`RunSlot::hidden`).
                        let hidden_start =
                            run.phase == RunPhase::Started && self.run.as_ref().is_some_and(|slot| slot.hidden && slot.turn.as_str() == run.rid.as_str());
                        if hidden_start {
                            self.runtime_held.store(true, SeqCst);
                        } else {
                            notes.push(self.runtime_note());
                        }
                    }
                }
                // Publish `thread/queue/changed` whenever the visible queue projection changes (including
                // `QueueAction::Update` transitioning an unknown-outcome entry to held); unchanged edits emit nothing.
                Record::Queue(queue) => {
                    if self.acked.queued_rows() != queue_before {
                        notes
                            .push(Note::new("thread/queue/changed", &ThreadQueueChangedParams { thread_id: thread.clone(), queued: self.acked.queued_rows() }));
                    }
                    if matches!(queue.action, QueueAction::Enqueue | QueueAction::Prioritize)
                        && let Some(active) = self.cell.run.load_full()
                    {
                        active.signals.notify_queue_durable();
                    }
                }
                Record::Approval(approval) if approval.phase != ApprovalPhase::Requested && !browser_approval_resolved => {
                    notes.push(self.section_note(&Section::Approvals(self.acked.sections.approvals.clone().unwrap_or_default())));
                }
                Record::Meta(_) | Record::Session(_) => {
                    if let Record::Meta(meta) = &**record
                        && let mixdog_store::schema::blob::Slot::Inline(header) = &meta.change
                    {
                        // `toolMode` is runtime state (Node's `runtime.toolMode`), moved by `thread/setToolMode` in the header.
                        if header.set.contains_key("toolMode") {
                            notes.push(self.runtime_note());
                        }
                        if WORKFLOW_KEYS.iter().any(|key| header.set.contains_key(*key) || header.unset.iter().any(|unset| unset.as_str() == *key)) {
                            notes.push(self.workflow_note());
                        }
                    }
                    if self.acked.sections.title != *title_before
                        && let Some(title) = &self.acked.sections.title
                    {
                        notes.push(Note::new("thread/name/updated", &ThreadNameUpdatedParams { thread_id: thread.clone(), title: title.clone() }));
                    }
                }
                _ => {}
            },
            Change::Section(section) => notes.push(self.section_note(section)),
            _ => {}
        }
    }

    fn section_note(&self, section: &Section) -> Note {
        fn note<T: Serialize>(method: &'static str, thread: &ThreadId, value: T) -> Note {
            Note::new(method, &ThreadSectionParams { thread_id: thread.clone(), value })
        }
        let t = &self.id;
        match section {
            Section::Runtime(_)
            | Section::ProgressHint(_)
            | Section::Spinner(_)
            | Section::SpinnerQuiet(_)
            | Section::Command(_)
            | Section::Toasts(_)
            | Section::ActiveTools(_)
            | Section::SetupChanged(_)
            | Section::TurnLoop(_) => self.runtime_note(),
            Section::Route(_) | Section::TurnEffort(_) => note("thread/route/updated", t, self.acked.route()),
            Section::Context(_) => note("thread/context/updated", t, self.acked.context()),
            Section::Todo(v) => note("thread/todo/updated", t, v),
            Section::Goal(Some(v)) => Note::new("thread/goal/updated", &ThreadValueParams { thread_id: t.clone(), value: v.clone() }),
            Section::Goal(None) => Note::new("thread/goal/cleared", &ThreadIdParams { thread_id: t.clone() }),
            Section::QuotaResume(v) => note("thread/quotaResume/updated", t, v),
            Section::Agents(v) => note("thread/agents/updated", t, v),
            Section::ShellJobs(v) => note("thread/shellJobs/updated", t, v),
            Section::Workspace(v) => note("thread/workspace/updated", t, v),
            Section::Approvals(v) => note("thread/approvals/updated", t, v),
            Section::PromptRestore(v) => note("thread/promptRestore", t, v),
            Section::PendingUndo(v) => note("thread/pendingUndo/updated", t, v),
            Section::UndoScope(v) => note("thread/undoScope/updated", t, v),
            Section::ProviderAccount(v) => note("thread/providerAccount/changed", t, v),
            Section::Remote(v) => note("thread/remote/updated", t, v),
            Section::SetupUiRequest(v) => note("thread/setupUiRequest/updated", t, v),
            Section::RoomView(v) => note("thread/roomView/updated", t, v),
        }
    }

    /// The runtime section with the storage state as it is now, the held start still held (see [`Self::view`]).
    fn storage_note(&self) -> Note {
        let mut value = self.acked.runtime(self.storage());
        if self.runtime_held.load(SeqCst) {
            value.busy = false;
            value.spinner = None;
        }
        Note::new("thread/runtime/updated", &ThreadSectionParams { thread_id: self.id.clone(), value })
    }

    /// The workflow section as the header and a staged workflow's published meta give it ([`SessionState::workflow`]).
    fn workflow_note(&self) -> Note {
        Note::new("thread/workflow/updated", &ThreadSectionParams { thread_id: self.id.clone(), value: self.acked.workflow() })
    }

    fn runtime_note(&self) -> Note {
        self.runtime_held.store(false, SeqCst);
        Note::new("thread/runtime/updated", &ThreadSectionParams { thread_id: self.id.clone(), value: self.acked.runtime(self.storage()) })
    }

    fn effect_done(&mut self, effect: Effect) {
        match effect {
            // A stored receipt's entry is withdrawn by a failed barrier, never held: it comes here at its record's ordinal.
            Effect::Kept { tx, value } => self.effect_done(Effect::Reply { op: None, tx, value }),
            Effect::Stored { op, tx, value } => self.effect_done(Effect::Reply { op, tx, value }),
            Effect::Reply { op, tx, value } => {
                // The first reply of a created thread is its `session` record's: the thread exists.
                self.uncreated = false;
                if let Some(seed) = self.seed.take() {
                    seed.keep();
                }
                if let Some(op) = &op {
                    self.ops.applied(op, &value);
                }
                // A change released by the pump is answered once its view is published (`replies_after_publish`).
                match tx {
                    Some(tx) if self.releasing => self.replies_after_publish.push((tx, value)),
                    Some(tx) => {
                        let _ = tx.send(Ok(Reply::Value(value)));
                    }
                    None => {}
                }
            }
            Effect::InputDurable => {
                if let Some(run) = &self.run {
                    run.input.send_replace(InputState::Durable);
                }
            }
            Effect::ItemAck(tx) | Effect::MarkAck(tx) => {
                let _ = tx.send(Ok(()));
            }
            Effect::PublishApproval(request) => {
                self.deps.server_requests.publish(request);
                // `approveToolRequest` sets the spinner's `tool-approval` before `requestToolApproval` (turn.mjs:295-296): the
                // request's frame shows that mode, however the run's mark and this effect reached the actor.
                if self.run.is_some() && self.spinner().is_some_and(|spinner| spinner.get("mode").and_then(Value::as_str) != Some("tool-approval")) {
                    self.patch_spinner([("mode", json!("tool-approval"))]);
                }
                // `set({ toolApproval })` flushes immediately (`draft-store.mjs:69-71`).
                let mark = super::phone_frame::Mark { immediate: true, ..Default::default() };
                let flushed = self.frames.mark(mark, tokio::time::Instant::now());
                self.publish_frame(flushed);
            }
            Effect::Resolved(aid, resolution) => {
                self.book.resolved(aid, &resolution);
                self.deps.server_requests.resolved(&aid.request_id(), resolved_frame(&self.id, aid, &resolution));
            }
            Effect::RecomputePrompts { publish } => self.recompute_prompts(publish),
            // The failed end is in the acked window, where the settlement reads it; the Goal settles after.
            Effect::TurnClosed { turn, settle } => {
                self.begin_quota_settlement(&turn);
                self.settle_goal(settle);
            }
            Effect::AfterPublish(tx) => self.after_publish.push(tx),
            Effect::Decided(_) => {}
            Effect::Draft(write, ack) => self.draft_push(write, ack),
            Effect::WakeNotification { qid, task_id } => self.wake_queued_notification(&qid, task_id.as_deref()),
            Effect::ChainUndo { .. } => {}
        }
    }

    fn rebuild_projected(&mut self) {
        let mut projected = self.acked.clone();
        for change in self.outbox.changes() {
            projected.apply(change, None);
        }
        projected.sections.workspace = super::thread_settings::with_project_move(projected.sections.workspace.take(), &projected.header);
        self.projected = projected;
    }

    /// A step began (a replay's settled signal, `replay_settled.rs`).
    fn stepping(&self) {
        #[cfg(feature = "replay-settled")]
        if let Some(lane) = &self.ch.settled {
            lane.stepping();
        }
    }

    /// A step ended (a replay's settled signal): idle when it left nothing in flight, every record acknowledged by the store, every
    /// job reported (the actor holds the only strong sender left: a job waiting on the clock or a registration holds a weak one).
    fn stepped(&self) {
        #[cfg(feature = "replay-settled")]
        if let Some(lane) = &self.ch.settled {
            let left = if !self.outbox.is_empty() {
                Some("a record not yet acknowledged by its store")
            } else if self.jobs_tx.strong_count() > 1 {
                Some("a job in flight")
            } else if !self.jobs_rx.is_empty() {
                Some("a job's answer not yet taken")
            } else {
                None
            };
            lane.stepped(left);
        }
    }

    fn publish(&mut self, notes: Vec<Note>) {
        let now = tokio::time::Instant::now();
        let mut out = Vec::with_capacity(notes.len() + 1);
        // `settleTurn` flushes after the turn's close was set (`publishTurnClose`, turn.mjs:605-664: the idle runtime among
        // it), so the runtime note the close put right behind the completion goes in the completion's frame, not in one of its own.
        // That frame goes out there, before anything the chain changes next (`flushEmit`): what the same release holds after it (the
        // next turn's start, whose rows a positioned subscription gets as their unit behind the release) waits for a frame of its own.
        let mut settling = false;
        for note in notes {
            let Some(mut mark) = super::phone_frame::mark_of(&note) else {
                out.push(note);
                continue;
            };
            if settling && note.method != "thread/runtime/updated" {
                settling = false;
                let flushed = self.frames.flush();
                self.push_frame(flushed, &mut out);
            }
            let closes = settling;
            settling = std::mem::take(&mut mark.now);
            self.frames.mark(mark, now);
            out.push(note);
            if closes {
                let flushed = self.frames.flush();
                self.push_frame(flushed, &mut out);
            }
        }
        if settling {
            let flushed = self.frames.flush();
            self.push_frame(flushed, &mut out);
        }
        self.publish_notes(out);
    }

    fn publish_frame(&mut self, flushed: Option<bool>) {
        let mut notes = Vec::new();
        self.push_frame(flushed, &mut notes);
        if !notes.is_empty() {
            self.publish_notes(notes);
        }
    }

    /// `thread/frame`: one of Node's publications of the session's state (`phone_frame.rs`). None once a delete closed the thread:
    /// Node's host dropped a deleted session's subscription and projection (`forgetDeletedSession`, `session-host-lifecycle.ts` at
    /// b6f10295a), so the turn the delete stopped published no further state to a phone.
    fn push_frame(&mut self, flushed: Option<bool>, notes: &mut Vec<Note>) {
        let Some(structure_changed) = flushed else { return };
        if self.deleting {
            return;
        }
        let previews = self.tool_args_shown();
        let structure_changed = structure_changed || !previews.is_empty();
        notes.extend(previews);
        let params = mixdog_app_protocol::v2::thread::ThreadFrameParams { thread_id: self.id.clone(), structure_changed };
        notes.push(Note::new("thread/frame", &params));
    }

    /// The provisional cards whose streamed arguments changed since the last frame, each as its `item/started` with a bounded
    /// preview of them for input. Display only: the card the session keeps, stores and replays has none of them.
    fn tool_args_shown(&mut self) -> Vec<Note> {
        let live = &self.projected.live;
        let changed = self.tool_args.take_changed(|item| provisional_card(live, item).is_some());
        changed
            .into_iter()
            .filter_map(|(item, preview)| {
                let card = provisional_card(live, &item)?;
                let mut shown = card.item.clone();
                if let ThreadItem::ToolCall { input, .. } = &mut shown {
                    *input = preview;
                }
                let params = ItemNotificationParams { thread_id: self.id.clone(), turn_id: card.turn.clone(), item: shown, room_view: None };
                Some(Note::new("item/started", &params))
            })
            .collect()
    }

    /// What a started call shows of its streaming arguments, for its card while it is a provisional one the session shows.
    pub(super) fn on_tool_args(&mut self, turn: &TurnId, item: mixdog_core_api::ids::ItemId, preview: Value) {
        if !self.active(turn) || provisional_card(&self.projected.live, &item).is_none() {
            return;
        }
        self.tool_args.set(item, preview);
        self.frames.mark(super::phone_frame::Mark::default(), tokio::time::Instant::now());
    }

    /// The view's items, each provisional card with the preview of its streaming arguments for input: a snapshot taken
    /// now shows what the last frame told.
    fn items_with_previews(&self) -> Option<Arc<[Arc<ThreadItem>]>> {
        if self.tool_args.is_empty() {
            return None;
        }
        let items = SessionView::items_of(&self.acked);
        Some(
            items
                .iter()
                .map(|item| match self.tool_args.current(item.id()) {
                    Some(preview) if provisional_card(&self.acked.live, item.id()).is_some() => {
                        let mut shown = (**item).clone();
                        if let ThreadItem::ToolCall { input, .. } = &mut shown {
                            *input = preview.clone();
                        }
                        Arc::new(shown)
                    }
                    _ => item.clone(),
                })
                .collect(),
        )
    }

    fn publish_notes(&mut self, mut notes: Vec<Note>) {
        // A deleted session leaves its viewers before its turn is stopped (`deleteSessionLocked`
        // drops the projection first): the stopped turn's rows reach no client.
        if self.deleting {
            notes.retain(|note| !(note.method.starts_with("item/") || note.method.starts_with("turn/")));
        }
        let start = self.seq + 1;
        let frames: Vec<FeedFrame> = notes
            .iter()
            .enumerate()
            .map(|(i, note)| {
                let seq = start + i as u64;
                super::frames::feed_frame(note, &self.feed_id, &self.epoch, seq)
            })
            .collect();
        self.seq += frames.len() as u64;
        let now = self.deps.clock.now_ms();
        let streaming_only = !notes.is_empty() && notes.iter().all(|note| STREAMING_DELTAS.contains(&note.method));
        if streaming_only
            && self.feed.defers()
            && self.deferred_frames + frames.len() <= VIEW_DEFER_FRAMES
            && now.saturating_sub(self.view_built_ms) < VIEW_DEFER_MS
        {
            self.deferred_frames += frames.len();
            // The actor is the feed's only producer and assigns contiguous seqs.
            let _ = self.feed.publish_deferred(&frames);
        } else {
            let view = Arc::new(self.view());
            self.cell.view.store(view.clone());
            // The actor is the feed's only producer and assigns contiguous seqs.
            let _ = self.feed.publish(&frames, Some(view));
            self.deferred_frames = 0;
            self.view_built_ms = now;
            // The history change is out: no frame of the new lineage is delivered by a grant of the old one.
            if let Some(cut) = self.rebase_cut.take() {
                self.rebase_grants(cut);
            }
        }
        let resolved = std::mem::take(&mut self.room_approvals_resolved);
        let moved = std::mem::take(&mut self.room_questions_moved);
        if let Some(member) = mixdog_core_base::rooms::ids::room_member_of_session(self.id.as_str()) {
            for approval in &resolved {
                self.deps.room_members.approval_resolved(&member.room_id, approval);
            }
            if moved {
                self.deps.room_members.questions_moved(&member.room_id);
            }
        }
    }

    /// After a rewind or a clear that removed the records from `cut` on: each positioned subscription keeps what it held
    /// below `cut` in the new lineage. A range cut through ends where the transcript now ends; one wholly removed is
    /// retired; a followed tail follows on from `cut`, the removed rows' surviving predecessor or the new start.
    fn rebase_grants(&self, cut: u64) {
        let lineage = self.acked.history_rev;
        self.feed.rebase(&mut |sub, held, version, at| {
            if held.lineage == lineage {
                return None;
            }
            let mut removed = Vec::new();
            let mut ranges = Vec::new();
            for range in &held.ranges {
                if range.first >= cut {
                    removed.push(range.id.to_string());
                    continue;
                }
                let mut kept = range.clone();
                if kept.last >= cut {
                    kept.last = cut - 1;
                    kept.newer = None;
                    // The record the range now ends at is not known here: a read of it starts over from its first.
                    kept.to = kept.from.clone();
                }
                ranges.push(kept);
            }
            let tail_from = held.tail_from.map(|from| from.min(cut));
            let params = mixdog_app_protocol::v2::thread::ThreadWindowChangedParams {
                thread_id: self.id.clone(),
                subscription_id: mixdog_protocol::SubscriptionId::from(sub.as_str()),
                request_id: None,
                window_version: version,
                lineage,
                at_feed_position: mixdog_app_protocol::v2::feed::FeedPosition { epoch: at.epoch.clone(), seq: at.seq },
                ranges: super::window::wire_ranges(&ranges),
                removed,
                added: Vec::new(),
                follow_tail: tail_from.is_some(),
            };
            let told = super::frames::frame(&Note::new(super::window::WINDOW_CHANGED, &params), &self.feed_id, &at.epoch, at.seq);
            Some((mixdog_core_api::feed::GrantAsk { lineage, ranges, tail_from }, told))
        });
    }

    fn view(&self) -> SessionView {
        let mut view = SessionView::build(
            self.feed_id.clone(),
            self.deps.transcript.summary(&self.id, &super::archive_trees::resolved_header(&self.deps.archive, self.id.as_str(), &self.acked.header)),
            &self.acked,
            self.storage(),
            self.items_with_previews(),
        );
        let units = if self.calls.is_empty() { Arc::from(self.tail.as_slice()) } else { self.tail.iter().map(|unit| self.settled_unit(unit)).collect() };
        view.tail = super::view::StoredTail { units, older: self.tail_older, next: self.tail_next, budget: self.feed.frame_budget() };
        if self.runtime_held.load(SeqCst)
            && let Some(runtime) = view.state.runtime.as_mut()
        {
            runtime.busy = false;
            runtime.spinner = None;
            runtime.turn_id = None;
        }
        view
    }

    fn update_turn_end_changes(&mut self, patch: TurnChangesPatch, tx: oneshot::Sender<Result<(), CoreError>>) {
        if let TurnChangesPatch::Checkpoint { checkpoint_id, changes } = &patch {
            let cp = checkpoint_id.trim();
            if cp.is_empty() {
                let _ = tx.send(Ok(()));
                return;
            }
            let active_matches = self.run.as_ref().is_some_and(|run| {
                run.transcript.get("checkpointId").and_then(Value::as_str).map(str::trim) == Some(cp)
                    || run.review.checkpoint().as_deref().map(str::trim) == Some(cp)
            });
            if active_matches {
                self.late_turn_changes.insert(cp.to_owned(), changes.clone());
                let _ = tx.send(Ok(()));
                return;
            }
        }
        self.turn_end_amends.push_back((patch, tx));
        self.next_turn_end_amend();
    }

    /// Starts the next waiting amend. One runs at a time and a checkpoint's value is read from the review when its
    /// turn comes, so a value captured before a later state change is never stored over it. A checkpoint whose
    /// record is gone keeps its stored end: that is the turn's history, the record only what can still be undone.
    fn next_turn_end_amend(&mut self) {
        if self.turn_end_amending {
            return;
        }
        let Some((patch, tx)) = self.turn_end_amends.pop_front() else {
            return;
        };
        self.turn_end_amending = true;
        let (ltx, landed) = oneshot::channel();
        self.when_writes_landed(ltx);
        let (store, lanes, id, jobs) = (self.deps.store.clone(), self.deps.lanes, self.id.clone(), self.jobs_tx.clone());
        let review = self.deps.turn_review.clone();
        drop(mixdog_rt::spawn("turn-end-changes-lookup", TaskClass::Work, async move {
            let _ = landed.await;
            let patch = match patch {
                TurnChangesPatch::Checkpoint { checkpoint_id, .. } => {
                    match super::turn_snapshot::read_turn_changes_outcome(&review, id.as_str(), &checkpoint_id).await {
                        super::turn_snapshot::TurnChangesOutcome::Ready(changes) => Some(TurnChangesPatch::Checkpoint { checkpoint_id, changes }),
                        super::turn_snapshot::TurnChangesOutcome::Missing | super::turn_snapshot::TurnChangesOutcome::Unchanged => None,
                    }
                }
                TurnChangesPatch::ClearAll => Some(TurnChangesPatch::ClearAll),
            };
            let rows = if let Some(patch) = &patch {
                store.unheld(&id).await;
                let token = CancellationToken::new();
                let thread = id.clone();
                let checkpoint_id = match patch {
                    TurnChangesPatch::Checkpoint { checkpoint_id, .. } => Some(checkpoint_id.clone()),
                    TurnChangesPatch::ClearAll => None,
                };
                match mixdog_core_base::support::on_lane_wait(lanes.io, &token, move |lane| {
                    store.turn_end_rows_for_amend(lane, &thread, checkpoint_id.as_deref())
                })
                .await
                {
                    Ok(Ok(read)) => Ok(read),
                    Ok(Err(err)) => Err(err),
                    Err(err) => Err(err),
                }
            } else {
                Ok(Vec::new())
            };
            let _ = jobs.send(JobDone::TurnEndRowsForAmend { rows, patch, tx });
        }));
    }

    fn apply_turn_end_amends(&mut self, rows: Vec<ItemRecord>, patch: TurnChangesPatch, tx: oneshot::Sender<Result<(), CoreError>>) {
        let mut amends: Vec<(Record, Vec<Shown>)> = Vec::new();
        for record in rows {
            if record.form != Form::Display {
                continue;
            }
            let Slot::Inline(Value::Object(mut body)) = record.body.clone() else {
                continue;
            };
            if body.get("kind").and_then(Value::as_str) != Some("turndone") {
                continue;
            }
            let desired: Option<Value> = match &patch {
                TurnChangesPatch::Checkpoint { checkpoint_id, changes } => {
                    let row_cp = body.get("checkpointId").and_then(Value::as_str).map(str::trim);
                    if row_cp != Some(checkpoint_id.trim()) {
                        continue;
                    }
                    changes.as_ref().filter(|c| !c.files.is_empty()).and_then(|c| serde_json::to_value(c).ok())
                }
                TurnChangesPatch::ClearAll => {
                    if !body.contains_key("changes") {
                        continue;
                    }
                    None
                }
            };
            if body.get("changes") == desired.as_ref() {
                continue;
            }
            match desired {
                Some(val) => {
                    body.insert("changes".into(), val);
                }
                None => {
                    body.shift_remove("changes");
                }
            }
            let next = Value::Object(body);
            let updated_record = ItemRecord { body: Slot::Inline(next.clone()), ..record.clone() };
            let shown: Vec<Shown> = super::transcript::display_item(&updated_record, &next).map(Shown::Update).into_iter().collect();
            let amend = Record::Amend(AmendRecord { iid: record.iid, op: None, refs: record.refs, body: Slot::Inline(next) });
            amends.push((amend, shown));
        }
        if amends.is_empty() {
            let _ = tx.send(Ok(()));
            return;
        }
        let last = amends.len() - 1;
        let (ack_tx, ack_rx) = oneshot::channel();
        let mut ack_tx = Some(ack_tx);
        self.outbox.begin_unit(false);
        for (idx, (amend, shown)) in amends.into_iter().enumerate() {
            let effects = if idx == last { ack_tx.take().map(Effect::MarkAck).into_iter().collect() } else { Vec::new() };
            self.accept_record(amend, Class::Normal, Display::Items(shown), Vec::new(), effects);
        }
        self.outbox.end_unit();
        tokio::spawn(async move {
            let res = match ack_rx.await {
                Ok(Ok(())) => Ok(()),
                Ok(Err(err)) => Err(CoreError::Internal { incident_id: format!("turn-end-amend: {err:?}").into() }),
                Err(_) => Err(CoreError::Internal { incident_id: "turn-end-amend ack dropped".into() }),
            };
            let _ = tx.send(res);
        });
    }

    /// The control cell follows the projected state.
    fn publish_cell(&self) {
        // A test reads the queue with the unacknowledged count: the count it finds is never older than the queue beside it.
        #[cfg(any(test, feature = "test-support"))]
        self.cell.unacked.store(self.outbox.unacked(), SeqCst);
        let queued: std::collections::HashSet<String> = self.projected.queue.iter().map(|q| q.qid.clone()).collect();
        if **self.cell.queued.load() != queued {
            self.cell.queued.store(Arc::new(queued));
        }
        if **self.cell.queue.load() != self.projected.queue {
            self.cell.queue.store(Arc::new(self.projected.queue.clone()));
        }
        let approvals: std::collections::HashSet<u64> = self.book.decidable().into_iter().map(|aid| aid.0).collect();
        if **self.cell.approvals.load() != approvals {
            self.cell.approvals.store(Arc::new(approvals));
            // `onSessionApprovalWaitChange`: the wait this session's turn holds changed.
            self.deps.agent_signals.approval_wait(self.id.as_str());
        }
        let takeover = super::secret_input::takeover_hold(self.book.open_requests());
        if **self.cell.takeover.load() != takeover {
            self.cell.takeover.store(Arc::new(takeover));
        }
        let shown = self.book.shown();
        if self.cell.shown_approval.load().as_ref().map(|request| request.id) != shown.map(|request| request.id) {
            self.cell.shown_approval.store(shown.cloned().map(Arc::new));
            self.cell.live_changed();
            // `runtime.subscribe`: a state change its watchers read (a send's approval wait).
            self.cell.shown_changed.send_modify(|seq| *seq += 1);
        }
    }

    // ───────────── durability ─────────────

    fn settle_save_notice(&self, was_outstanding: bool) {
        if was_outstanding && !self.save_risk.outstanding() {
            tracing::info!(session = self.id.as_str(), "the conversation save failure is resolved: the session's warning is withdrawn");
            self.deps.notices.save_resolved(self.id.as_str());
        }
    }

    fn on_durability(&mut self, msg: FromDurability) {
        match msg {
            FromDurability::Acked { generation, ordinals } => self.durability_acked(generation, ordinals),
            FromDurability::Failed { generation, entries, error } => self.durability_failed(generation, entries, error),
            FromDurability::Pending(pending) => self.pending = pending,
            FromDurability::Retried(result) => self.durability_retried(result),
            FromDurability::Redacted => {}
        }
    }

    fn durability_acked(&mut self, generation: u64, ordinals: Vec<(u64, u64)>) {
        if generation != self.generation {
            return;
        }
        self.indeterminate = false;
        let owed = self.save_risk.outstanding();
        self.save_risk.acked(&ordinals);
        for &(id, ordinal) in &ordinals {
            self.outbox.acked(id, ordinal);
            if let Some((rid, call)) = self.draft_results.remove(&id) {
                let journal = match self.run.as_mut().filter(|run| run.turn.as_str() == rid) {
                    Some(run) => Some(&mut run.journal),
                    None => self.ended_drafts.get_mut(&rid).map(|(journal, _)| journal),
                };
                if let Some(journal) = journal {
                    journal.result_landed(&call);
                }
            }
        }
        if owed {
            tracing::info!(
                session = self.id.as_str(),
                generation,
                records = ordinals.len(),
                ?ordinals,
                unsaved = self.save_risk.retained.len(),
                "a commit was acknowledged while earlier records were unsaved"
            );
        }
        if !self.outbox.has_unsaved() {
            for rid in std::mem::take(&mut self.drafts_after_save) {
                self.ended_drafts.remove(&rid);
                self.draft_push(super::turn_draft::DraftWrite::Remove { rid }, None);
            }
        }
        self.settle_save_notice(owed);
    }

    fn durability_failed(&mut self, generation: u64, entries: Vec<u64>, error: super::seams::BarrierError) {
        if generation != self.generation {
            return;
        }
        let (units, kinds) = self.outbox.batch_summary(&entries);
        let (outcome, stage, said) = match &error {
            super::seams::BarrierError::Failed { io_kind, cause } => ("not_applied", io_kind.clone(), cause.clone()),
            super::seams::BarrierError::Indeterminate { io_kind, cause } => ("unknown", io_kind.clone(), cause.clone()),
        };
        tracing::warn!(
            session = self.id.as_str(),
            generation,
            ?units,
            ?entries,
            records = kinds.len(),
            ?kinds,
            stage = &*stage,
            outcome,
            cause = &*said,
            "a commit failed"
        );
        let retain = matches!(error, super::seams::BarrierError::Failed { .. });
        if !retain {
            self.save_risk.unknown.extend(self.outbox.attempted_conversation(&entries));
        }
        let (error, cause) = match error {
            super::seams::BarrierError::Failed { io_kind, cause } => (CoreError::BarrierFailed { scope: "thread".into(), io_kind }, cause),
            super::seams::BarrierError::Indeterminate { cause, .. } => {
                self.indeterminate = true;
                (CoreError::StorageIndeterminate { scope: "thread".into() }, cause)
            }
        };
        if self.cell.closed.load(SeqCst) && !self.close_undone() {
            self.exit_unwritten(error, &cause);
            return;
        }
        if std::mem::take(&mut self.unload_due) {
            tracing::warn!("session {}: its close failed on a write; it stays open with its unwritten records held", self.id.as_str());
            self.unload_owed = true;
            self.answer_idle();
        }
        self.answer_closes();
        self.hold_failed(&error, cause, retain);
        self.save_risk.retained.extend(self.outbox.unsaved_conversation());
        tracing::warn!(
            session = self.id.as_str(),
            generation,
            unsaved = self.outbox.unsaved_records().count(),
            unknown = self.save_risk.unknown.len(),
            "records left unsaved by the failed commit"
        );
        if self.save_risk.outstanding() {
            self.deps.notices.save_failed(self.id.as_str());
        }
    }

    fn durability_retried(&mut self, result: Result<(), super::seams::BarrierError>) {
        self.indeterminate = result.is_err();
        for told in self.reconciles.drain(..) {
            let _ = told.send(result.as_ref().map(|_| ()).map_err(|_| CoreError::StorageIndeterminate { scope: "thread".into() }));
        }
        match &result {
            Ok(()) => {
                let owed = self.save_risk.outstanding();
                tracing::info!(
                    session = self.id.as_str(),
                    reconciled = ?self.save_risk.unknown,
                    unsaved = self.save_risk.retained.len(),
                    "the log's unknown outcome was reconciled"
                );
                self.save_risk.unknown.clear();
                self.settle_save_notice(owed);
            }
            Err(error) => {
                tracing::warn!(session = self.id.as_str(), ?error, "the log's unknown outcome could not be reconciled");
                if self.outbox.is_empty() && std::mem::take(&mut self.unload_due) {
                    if self.cell.closed.load(SeqCst) {
                        self.close_undone();
                    }
                    self.unload_owed = true;
                    self.answer_closes();
                    self.answer_idle();
                }
            }
        }
    }

    // ───────────── control lane ─────────────

    fn on_ctl(&mut self, ctl: Ctl) {
        match ctl {
            Ctl::Approval { turn, ask, reply } => {
                if !self.asks_for(&turn, &ask) {
                    let _ = reply.send(ApprovalResolution::Cancelled { at: self.deps.clock.now_ms() });
                    return;
                }
                // A session with no approval surface asks nobody (Node's headless runtime has
                // no `toolApprovalHook`).
                if super::session_options::approval_implicit(&self.acked.header) {
                    let _ = reply.send(ApprovalResolution::Unavailable { at: self.deps.clock.now_ms() });
                    return;
                }
                // A tool asks only after the turn produced output (`approveToolRequest` commits the prompt).
                self.prompt_committed();
                self.request_approval(turn, ask, reply);
            }
            Ctl::Abort { turn } => self.abort_requests(turn),
            Ctl::Detach { call_id } => {
                self.detached.insert(call_id);
            }
            Ctl::Released { call_id } => self.released(&call_id),
            Ctl::SettleDetachedResult { call_id, result_iid, body } => self.settle_detached_result(&call_id, &result_iid, body),
            Ctl::StopBusy(reply) => {
                let _ = reply.send(self.stop_busy());
            }
            Ctl::StopRun { turn, named, restore_prompt, canceller, unreadable, reply } => {
                let _ = reply.send(self.stop_run(&turn, named, restore_prompt, &canceller, unreadable));
            }
            Ctl::StopQueued { qid, canceller, reply } => {
                let _ = reply.send(self.stop_queued(&qid, &canceller));
            }
            Ctl::StopWork { submissions, reply } => {
                let _ = reply.send(self.stop_submissions(&submissions));
            }
            // What an earlier process left queued runs at the first resume: the restore alone starts no turn
            // (`restoreLeadSteeringFromDisk`, `steering.mjs:291`), the resume's release drains it once (`resume.mjs:72`).
            // A resume also drains the rows the thread holds queued now.
            Ctl::Resumed => {
                // The view coming restarts the idle clock (`addSubscriber`'s `onViewersChange`, `idleClock.refresh`): an unload the
                // deadline decided before the client's attach is counted is void ([`Self::idle_checked`]).
                self.arm_idle_evict();
                self.arm_rest();
                self.arm_agent_idle();
                let refresh_cancelled = self.sync_resumed_tools();
                let restored = std::mem::take(&mut self.restored_queue);
                if !refresh_cancelled && (restored || !self.projected.queued_rows().is_empty()) {
                    self.start_next_queued();
                }
                // The session boundary of the resume (`rearmGoalContinuationOnSessionBoundaries`): the continuation queued before it
                // is dropped, the Goal is read again and its continuation decided once the boundary has settled.
                self.cancel_goal_entries(None);
                self.refresh_goal();
                self.schedule_goal_continuation();
            }
            Ctl::Prioritize { queued, expected } => {
                if let Some(active) = self.cell.run.load_full() {
                    let mut steers = active.steers.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    for queued in steers.drain(..) {
                        if !self.steer_marked.contains(&queued) {
                            self.steer_marked.push(queued);
                        }
                    }
                }
                self.prioritize(&queued, expected.as_ref());
            }
            Ctl::Decide(decision, arbitrated) => self.decided(decision, arbitrated),
            Ctl::RunEnded { turn, outcome, changes } => self.run_ended(turn, outcome, changes),
            Ctl::RetryStorage => {
                let _ = self.ch.dur_tx.try_send(ToDurability::Retry);
            }
            Ctl::Held(keys, told) => {
                let held = keys.iter().map(|key| ((*key).to_owned(), self.projected.header.get(*key).cloned().unwrap_or(Value::Null))).collect();
                let _ = told.send(held);
            }
            Ctl::Reconcile(told) => {
                if !self.indeterminate && self.save_risk.unknown.is_empty() {
                    let _ = told.send(Ok(()));
                } else if self.ch.dur_tx.try_send(ToDurability::Retry).is_ok() {
                    self.reconciles.push(told);
                } else {
                    let _ = told.send(Err(CoreError::StorageIndeterminate { scope: "thread".into() }));
                }
            }
            Ctl::RefreshSurface => self.refresh_surface(),
            Ctl::CwdApplied { changed } => self.cwd_applied(changed),
            Ctl::Unsubscribed => self.try_unload(),
            Ctl::Closed(taken) => {
                if let Some(titles) = &self.deps.titles {
                    titles.session_disposed(self.id.as_str());
                }
                if let Some(directory) = self.ch.directory.upgrade()
                    && let Some(handle) = directory.loaded_handle(&self.id)
                {
                    handle.resumed_tools.cancel();
                }
                self.resumed_tools = None;
                self.drain_held = false;
                self.tombstoned = true;
                self.flush_settling_retries();
                self.closed_acks.push(taken);
                self.try_unload();
            }
            Ctl::Delete { abort, idle, guard, closed, mark, marked } => self.delete(&abort, idle, guard, closed, mark, marked),
            Ctl::Shutdown(done) => {
                self.cell.close();
                self.resumed_tools = None;
                self.drain_held = false;
                self.cell.abort_compaction(&mixdog_agent::cancel::Abort::runtime_close(self.id.as_str(), "cli-exit"));
                // Node's exit drain: what a failed write left is written once more, in accept order.
                self.shutting_down = true;
                self.retry_due |= self.outbox.awaits_retry();
                if let Some(run) = &self.run {
                    // Teardown's `quiesce('cli-exit')`.
                    run.cancel.abort_with(&mixdog_agent::cancel::Abort::runtime_close(self.id.as_str(), "cli-exit"));
                }
                self.signal_all_attempts_stop_or_end();
                let _ = done.send(self.close_work("exit"));
            }
        }
    }

    fn abort_requests(&mut self, turn: TurnId) {
        self.show_stopping(&turn);
        self.signal_attempts_stop_or_end(&turn);
        if let Some(text) = self.run.as_ref().filter(|run| run.turn == turn).map(|run| format!("Error: {}", run.cancel.reason())) {
            for call in self.book.open_asks().filter_map(|ask| ask.call_id.as_ref()) {
                Arc::make_mut(&mut self.abort_ended).insert(call.as_str().to_owned(), text.clone());
            }
            let now = self.deps.clock.now_ms();
            for aid in self.book.take_run(&turn) {
                let interrupted = ApprovalResolution::Interrupted { at: now };
                self.book.answer(aid, &interrupted);
                self.resolve(aid, &turn, interrupted);
            }
        }
    }

    fn decided(&mut self, decision: mixdog_core_api::thread::Decision, arbitrated: Option<oneshot::Sender<Result<bool, CoreError>>>) {
        let device = self.deps.devices.describe(decision.connection);
        let at = self.deps.clock.now_ms();
        let shown = self.cell.shown_approval.load_full();
        let refused = super::approval_notification::refuses_remote_allow(decision.origin, shown.as_deref(), &decision.request, &decision.result);
        let outcome = match (!refused).then(|| self.book.validate(&decision.request, &decision.result, device, at)) {
            Some(Ok(Some(mut accepted))) => {
                mixdog_core_base::approvals::word_as_the_persons(&mut accepted.resolution);
                self.resolve(accepted.aid, &accepted.rid, accepted.resolution);
                Ok(true)
            }
            None | Some(Ok(None)) => Ok(false),
            Some(Err(error)) => Err(error),
        };
        match (arbitrated, outcome) {
            (Some(arbitrated), outcome) => {
                let _ = arbitrated.send(outcome);
            }
            (None, Err(error)) => self.deps.server_requests.response_rejected(decision.connection, error),
            (None, Ok(_)) => {}
        }
    }

    /// Re-derives the tool-policy surface from the acked header; runs see the new value on
    /// their next authorize.
    fn refresh_surface(&self) {
        let next = self.deps.surfaces.surface(&self.id, &self.acked.header);
        self.surface.send_if_modified(|current| {
            let changed = **current != next;
            if changed {
                *current = Arc::new(next);
            }
            changed
        });
    }

    /// Persists a resolution through the control reserve; applied at its ack.
    fn resolve(&mut self, aid: ApprovalId, rid: &TurnId, resolution: ApprovalResolution) {
        let (phase, by_client) = match &resolution {
            ApprovalResolution::TimedOut { .. } => (ApprovalPhase::Expired, None),
            ApprovalResolution::Decided { device, .. } => (ApprovalPhase::Decided, Text::try_from(device.as_str()).ok()),
            _ => (ApprovalPhase::Decided, None),
        };
        let record = Record::Approval(ApprovalRecord {
            aid: id(&aid.0.to_string()),
            rid: id(rid.as_str()),
            phase,
            by_client,
            at: self.deps.clock.now_ms(),
            op: None,
            body: Some(Slot::Inline(serde_json::to_value(&resolution).expect("protocol types serialize"))),
        });
        self.accept_record(record, Class::Control, Display::None, Vec::new(), vec![Effect::Resolved(aid, resolution)]);
    }

    fn on_deadline(&mut self) {
        let now = tokio::time::Instant::now();
        let at = self.deps.clock.now_ms();
        for (aid, rid) in self.book.expired(now) {
            self.resolve(aid, &rid, ApprovalResolution::TimedOut { at });
        }
    }

    /// A route saved while a turn runs is held for the next turn (`pendingRoute`, written
    /// with Node's `session.heldRoute`).
    fn route_held(&self) -> bool {
        self.acked.header.get("pendingRoute").is_some_and(Value::is_object)
    }

    // ───────────── producers ─────────────

    /// A row's facts (`user_facts`) read the prompt-attachment store: an interactive-io lane job whose answer comes back
    /// as `done(Ok((body, facts)))`. A full lane is waited out, never refused: the row (a reply, a turn's input) is not lost
    /// to a busy lane; `done(Err)` names the lane when the job can never run.
    fn with_facts(&self, body: Value, done: impl FnOnce(Result<(Value, RowFacts), CoreError>) -> JobDone + Send + 'static) {
        let (store, jobs) = (self.deps.attachments.clone(), self.jobs_tx.clone());
        // The card a completion's row names stands for it while its record is in the history. One in view is; one that
        // left the view is looked for among the stored records, and a row whose card is gone shows itself.
        let card = body.pointer(CARD_ID).and_then(Value::as_str).filter(|card| !self.projected.window.iter().any(|row| row.item.id().as_str() == *card));
        let unseen = card.map(|card| (card.to_owned(), self.deps.store.clone(), self.id.clone()));
        mixdog_core_base::support::lane_job(
            self.deps.lanes.io,
            "row-facts",
            // Never cancelled: the row (a reply, a turn's input) must reach the actor, not be lost to a cancel.
            &CancellationToken::new(),
            move |lane| {
                let mut body = body;
                let facts = store.facts(lane, &mut body);
                if let Some((card, records, thread)) = unseen
                    && !matches!(records.history_row(lane, &thread, &card), Ok(Some(_)))
                    && let Some(transcript) = body.pointer_mut("/meta/transcript").and_then(Value::as_object_mut)
                {
                    transcript.shift_remove("cardId");
                    transcript.insert("cardCut".into(), Value::Bool(true));
                }
                (body, facts)
            },
            move |read| drop(jobs.send(done(read))),
        );
    }

    /// Stamps live provisional tool-call identities (`call:*` ids and original timestamps) onto an
    /// assistant record's `/meta/transcript/provisionalToolCalls` so evicted cards and reloaded threads
    /// resolve the exact `item/completed` item id and timestamps across read RPCs and transcript units.
    fn stamp_provisional_tool_identities(&self, body: &mut Value) {
        let call_ids: Vec<String> = ["toolCalls", "tool_calls"]
            .into_iter()
            .filter_map(|key| body.get(key).and_then(Value::as_array))
            .flatten()
            .filter_map(|call| call.get("id").and_then(Value::as_str).filter(|id| !id.is_empty()).map(str::to_owned))
            .collect();
        if call_ids.is_empty() {
            return;
        }
        let mut stamped = serde_json::Map::new();
        for call_id in call_ids {
            let identity = self.provisional_tool_identities.get(&call_id).cloned().or_else(|| {
                self.projected.live.iter().find_map(|live| match &live.item {
                    ThreadItem::ToolCall { id, run, meta, .. } if run.result.is_none() && run.call_id.as_deref() == Some(call_id.as_str()) => {
                        Some(ProvisionalToolIdentity { item_id: id.clone(), started_at: run.started_at, at: meta.at })
                    }
                    _ => None,
                })
            });
            let Some(identity) = identity else { continue };
            let mut entry = serde_json::Map::new();
            entry.insert("itemId".into(), Value::String(identity.item_id.as_str().to_owned()));
            if let Some(started_at) = identity.started_at {
                entry.insert("startedAt".into(), Value::from(started_at));
            }
            if let Some(at) = identity.at {
                entry.insert("at".into(), Value::from(at));
            }
            stamped.insert(call_id, Value::Object(entry));
        }
        if stamped.is_empty() {
            return;
        }
        let Some(root) = body.as_object_mut() else { return };
        let meta = root.entry("meta").or_insert_with(|| Value::Object(serde_json::Map::new()));
        let Some(meta_obj) = meta.as_object_mut() else { return };
        let transcript = meta_obj.entry("transcript").or_insert_with(|| Value::Object(serde_json::Map::new()));
        let Some(transcript_obj) = transcript.as_object_mut() else { return };
        transcript_obj.insert("provisionalToolCalls".into(), Value::Object(stamped));
    }

    /// A run's committed row, its facts read.
    fn commit_with_facts(&mut self, turn: TurnId, mut item: ItemCommit, turn_final: bool, facts: RowFacts, ack: oneshot::Sender<Result<(), RunError>>) {
        if !self.active(&turn) {
            let _ = ack.send(Err(RunError::NotApplied));
            return;
        }
        let is_assistant = item.role.as_deref() == Some("assistant");
        if is_assistant {
            self.stamp_provisional_tool_identities(&mut item.body);
        }
        let display = self.row_display(item.role.as_deref(), &item.body);
        // A provider batch of tool calls opens its cards as the assistant row that holds them is committed
        // (`openToolCalls`): the live end counts the ones Node would give a card.
        if is_assistant && let Some(calls) = item.body.get("toolCalls").and_then(Value::as_array) {
            let now = self.deps.clock.now_ms();
            if let Some(run) = self.run.as_mut() {
                run.live.tool_batch(calls, self.deps.builtin_skills.as_ref(), now);
            }
        }
        if item.role.as_deref() == Some("tool")
            && let Some(run) = self.run.as_mut()
        {
            run.tool_calls += 1;
        }
        // Node's catalog row counts this row once the turn settles (`ActiveRun::unsaved_messages`).
        if item.model
            && matches!(item.role.as_deref(), Some("user" | "assistant"))
            && let Some(active) = self.cell.run.load().as_ref()
        {
            active.unsaved_messages.fetch_add(1, SeqCst);
        }
        // The row of a call whose result the draft holds, whoever commits it (the call-order commit, a rerun that settled
        // first, a stopped turn's finalization): the draft gives the result up once this row is on disk.
        let drafted = (item.role.as_deref() == Some("tool"))
            .then(|| item.body.get("toolCallId").and_then(Value::as_str))
            .flatten()
            .filter(|call| self.run.as_ref().is_some_and(|run| run.turn.as_str() == turn.as_str() && run.journal.holds_result(call)))
            .map(str::to_owned);
        match self.item_record(&turn, item, facts, None) {
            Ok(record) => {
                if let (Record::Item(row), Some(run)) = (&record, self.run.as_mut())
                    && row.model
                {
                    run.last_model = Some(row.clone());
                }
                let entry = self.accept_record_with_final(record, Class::Normal, display, Vec::new(), vec![Effect::ItemAck(ack)], turn_final);
                if let Some(call) = drafted {
                    self.draft_results.insert(entry, (turn.as_str().to_owned(), call));
                }
                if is_assistant {
                    self.withdraw_live_tool_calls(&turn);
                }
            }
            Err(_) => {
                let _ = ack.send(Err(RunError::NotApplied));
            }
        }
    }

    /// A turn runs, is starting (its input row's facts being read), is settling, or a dequeued
    /// Goal entry is being checked.
    fn turn_busy(&self) -> bool {
        self.turn_held() || self.turn_pending()
    }

    /// The launch provenance this process keeps, once attached.
    fn provenance(&self) -> Option<Arc<dyn mixdog_core_api::work_provenance::WorkProvenance>> {
        self.ch.directory.upgrade().and_then(|dir| super::directory::SessionDirectory::over(dir).provenance())
    }

    /// What holds the open loop while no turn runs ([`super::turn_loop`]): the work of this session's that holds it, and the
    /// queue entries that run with no new decision.
    fn loop_holds(&self) -> super::turn_loop::Holds {
        let work = self.provenance().map(|provenance| provenance.holding(self.id.as_str())).unwrap_or_default();
        let wake = std::cell::OnceCell::new();
        let owed = self.projected.queue.iter().filter(|q| self.drains_unasked(q, &wake)).map(|q| q.qid.clone()).collect();
        let queued = self.queue_holds.values().flatten().map(|hold| hold.task_id().to_owned()).collect();
        super::turn_loop::Holds { work, owed, queued }
    }

    /// The queue keeps a hold while its entry runs unasked: one whose entry left the queue (a turn took it, it was removed) or
    /// now waits for a decision lets go.
    fn keep_queue_holds(&mut self) {
        if self.queue_holds.is_empty() {
            return;
        }
        let wake = std::cell::OnceCell::new();
        let owed: std::collections::HashSet<String> = self.projected.queue.iter().filter(|q| self.drains_unasked(q, &wake)).map(|q| q.qid.clone()).collect();
        let gone: Vec<String> = self.queue_holds.keys().filter(|qid| !owed.contains(*qid)).cloned().collect();
        let released: Vec<_> = gone.iter().filter_map(|qid| self.queue_holds.remove(qid)).collect();
        drop(released);
    }

    /// What an earlier runtime left holding this thread's loop goes on holding it only when the loop the header kept waited on
    /// it (a send it queued on a worker, a shell job): no later loop of this thread is that work's. As a worker, the sends
    /// queued on it before the restart are its queue's to hold while their entries run unasked.
    ///
    /// Known limits, accepted as the loop is a display fact a restart may close early: a queued send whose record names no
    /// queue id (`enqueue_turn` returned none) is let go of here, and a descendant's report queued before the restart held
    /// its loops by a lease in memory only, so nothing holds them until that report's turn starts.
    fn adopt_earlier_work(&mut self) {
        // What the queue held when this thread last unloaded in this process: its entries are still owed.
        if let Some(directory) = self.ch.directory.upgrade() {
            for (qid, holds) in directory.take_queue_holds(&self.id) {
                self.queue_holds.entry(qid).or_default().extend(holds);
            }
        }
        let Some(provenance) = self.provenance() else { return };
        let kept: std::collections::HashSet<String> = self.turn_loop.as_ref().map(|open| open.work.iter().cloned().collect()).unwrap_or_default();
        let stale: std::collections::HashSet<String> =
            provenance.holding(self.id.as_str()).into_iter().map(|held| held.work.task_id).filter(|task| !kept.contains(task)).collect();
        drop(provenance.adopt(&|record| stale.contains(&record.task_id)));
        let me = self.id.as_str().to_owned();
        let queued = provenance.adopt(&|record| record.operation.as_deref() == Some("queued-send") && record.worker_session_id.as_deref() == Some(&me));
        for lease in queued {
            if let Some(qid) = provenance.get(lease.task_id()).and_then(|record| record.queued_id) {
                self.queue_holds.entry(qid).or_default().push(lease);
            }
        }
        self.loop_check = true;
    }

    /// The open loop as the header keeps it and the runtime section shows it (`holds`), or none of it once it closed.
    fn write_loop(&mut self, holds: Option<&super::turn_loop::Holds>) {
        let (meta, shown) = self.loop_writes(holds);
        if let Some(meta) = meta {
            self.accept_record(meta, Class::Control, Display::None, Vec::new(), Vec::new());
        }
        if let Some(shown) = shown {
            self.accept_view(shown, Vec::new());
        }
    }

    /// [`Self::write_loop`]'s header record and runtime section change, each when it changes something.
    fn loop_writes(&self, holds: Option<&super::turn_loop::Holds>) -> (Option<Record>, Option<Change>) {
        let meta = super::turn_loop::header_change(&self.projected.header, self.turn_loop.as_ref())
            .map(|change| Record::Meta(MetaRecord { op: None, change: Slot::Inline(change) }));
        let shown = self.turn_loop.as_ref().zip(holds).map(|(open, holds)| {
            let directory = self.ch.directory.upgrade();
            let stage = |worker: &str| directory.as_ref()?.loaded_handle(&ThreadId::from(worker))?.cell.progress.borrow().stage();
            super::turn_loop::shown(open, holds, stage)
        });
        let changed = self.projected.sections.runtime.as_ref().and_then(|runtime| runtime.turn_loop.as_ref()) != shown.as_ref();
        (meta, changed.then(|| Change::Section(Section::TurnLoop(shown))))
    }

    /// The rule every change that removes turns from the history follows for the turn loop ([`super::turn_loop`]): a loop lives as
    /// long as the turn that opened it is in the stored history. A clear, a rewind, an undo's cut, a run's own prompt rewound and a
    /// Stop's hand-back each call this inside the unit that writes the removal, after its records, with the turns it removes:
    /// - a loop a surviving turn opened goes on, whichever of its turns leave;
    /// - a loop one of them opened leaves with them, unsettled: the header lets go of it in the removal's unit, and no row closes
    ///   it. Until that unit's write settles the loop waits aside, told of the work it waited on: stored, it is gone; withdrawn,
    ///   it is back as it was and settles as its work did meanwhile ([`Self::removal_withdrawn`]). No turn starts while it waits
    ///   ([`Self::starts_gated`]): whether that turn joins this loop or opens its own depends on how the write settles;
    /// - a closing on its way left the header still keeping the loop should it fail: when a removed turn opened that loop, the
    ///   header lets go of it in the removal's unit too.
    pub(super) fn remove_turns_loop(&mut self, removed: &dyn Fn(&str) -> bool) {
        let takes = self.turn_loop.as_ref().is_some_and(|open| removed(&open.turn));
        let kept = match super::turn_loop::stored(&self.projected.header) {
            Some(open) => removed(&open.turn),
            None => super::turn_loop::stored(&self.acked.header).is_some_and(|open| removed(&open.turn)),
        };
        if !takes && !kept {
            return;
        }
        let taken = if takes { self.turn_loop.take().map(|open| (open, self.loop_closing.take())) } else { None };
        let unset = HeaderChange { unset: vec![super::turn_loop::HEADER_KEY.into()], ..HeaderChange::default() };
        let entry =
            self.accept_record_entry(Record::Meta(MetaRecord { op: None, change: Slot::Inline(unset) }), Class::Control, Display::None, Vec::new(), Vec::new());
        if let (_, Some(shown)) = self.loop_writes(None) {
            self.accept_view(shown, Vec::new());
        }
        if let Some((open, closing)) = taken {
            self.loop_removed = Some(RemovedLoop { open, closing, entry });
        }
    }

    /// A loop a history change took waits for that change's write ([`Self::remove_turns_loop`]).
    fn loop_removal_pending(&self) -> bool {
        self.loop_removed.as_ref().is_some_and(|removed| self.outbox.contains(removed.entry))
    }

    /// The entry `entry` failed: when it is the header record of the history change that took a loop, that change was withdrawn,
    /// and the loop is back as it was, to settle if its work ended meanwhile. True then.
    pub(super) fn removal_withdrawn(&mut self, entry: u64) -> bool {
        let Some(removed) = self.loop_removed.take_if(|removed| removed.entry == entry) else { return false };
        self.turn_loop = Some(removed.open);
        self.loop_closing = removed.closing;
        self.loop_check = true;
        true
    }

    /// A withdrawn write that let go of the loop the header keeps ([`Self::loop_withdrawn`]) let go of nothing: the loop goes on as
    /// the header keeps it, to close as its work ends. Called once the state is rebuilt without it.
    fn loop_as_stored(&mut self) {
        if std::mem::take(&mut self.loop_withdrawn) && self.turn_loop.is_none() && self.loop_closing.is_none() {
            self.turn_loop = super::turn_loop::kept(&self.projected.header, self.projected.window.iter().map(|row| row.item.as_ref()));
        }
    }

    /// A turn starting at `at` joins the open loop, or opens one: answers the loop's start. The caller shows the loop once the turn
    /// runs ([`Self::write_loop`]).
    fn join_loop(&mut self, turn: &TurnId, at: i64) -> i64 {
        // A closing owed is of a loop this turn now holds, or of none still open: the loop's own close owes it again.
        self.loop_closing = None;
        if let Some(open) = &self.turn_loop {
            return open.started_at;
        }
        self.turn_loop = Some(super::turn_loop::OpenLoop::opened(turn.as_str(), at));
        at
    }

    /// The open loop closes when nothing holds it now (the caller knows no turn runs), as of the latest of its turns' ends and
    /// the ends of the work it waited on: answers the loop it closed, settled then, and the caller lets the header go of it with
    /// the row that closes it. Else it keeps what holds it.
    fn settle_loop(&mut self) -> Option<super::turn_loop::OpenLoop> {
        self.keep_queue_holds();
        let holds = self.loop_holds();
        let held = holds.work_ids();
        let provenance = self.provenance();
        let open = self.turn_loop.as_mut()?;
        // Work it waited on when it was last written that holds it no more let go meanwhile, whether or not this thread was told
        // (a reload, a release while it loaded).
        let released: Vec<i64> = open
            .work
            .iter()
            .filter(|task| !held.contains(task))
            .filter_map(|task| provenance.as_ref()?.released_at(task))
            .map(|at| i64::try_from(at).unwrap_or(i64::MAX))
            .collect();
        for at in released {
            open.ended(at);
        }
        if holds.is_empty() {
            return self.turn_loop.take();
        }
        open.work = held;
        self.write_loop(Some(&holds));
        None
    }

    /// The turn `turn` of the open loop ended at `at`: answers how the end leaves the loop. A loop it closes is owed its closing
    /// row until the end carries it ([`Self::loop_closing`]).
    pub(super) fn close_loop(&mut self, turn: &TurnId, at: i64) -> super::turn_loop::LoopEnd {
        let Some(open) = self.turn_loop.as_mut() else {
            // A turn whose own prompt a change removed took its loop aside: that loop ends no earlier than the turn, should the
            // change be withdrawn.
            if let Some(removed) = self.loop_removed.as_mut() {
                removed.open.ended(at);
            }
            return super::turn_loop::LoopEnd { started_at: at, settled_at: Some(at) };
        };
        open.ended(at);
        let (started_at, opener) = (open.started_at, open.turn == turn.as_str());
        let closed = self.settle_loop();
        let settled_at = closed.as_ref().map(|closed| closed.settled_at);
        self.loop_closing = closed.map(|closed| super::turn_loop::Closing::of(closed, opener));
        super::turn_loop::LoopEnd { started_at, settled_at }
    }

    /// `row` is the end of a turn that `end` leaves its loop by: it carries the loop's start, and its settlement and opener when it
    /// closed it.
    pub(super) fn stamp_end(&mut self, row: &mut serde_json::Map<String, Value>, end: super::turn_loop::LoopEnd) {
        super::turn_loop::stamp(row, end);
        if end.settled_at.is_some()
            && let Some(closing) = self.loop_closing.take()
        {
            row.insert(super::turn_loop::LOOP_TURN.into(), json!(closing.turn));
        }
    }

    /// The loop a turn's end closed when that end stored no row (a refused start, a no-op turn, a prompt handed back): a row of
    /// its own says it settled, unless that turn was the whole loop and showed nothing; the header lets go of the loop with it.
    pub(super) fn show_loop_closing(&mut self) {
        if self.loop_closing.is_some() {
            self.outbox.begin_unit(false);
            self.write_loop_closing();
            self.outbox.end_unit();
        }
    }

    /// [`Self::show_loop_closing`]'s records, in the unit the caller writes.
    pub(super) fn write_loop_closing(&mut self) {
        if let Some(closing) = self.loop_closing.take() {
            if !closing.opener {
                self.show_loop_done(&closing);
            }
            self.write_loop(None);
        }
    }

    /// The header still keeps a loop whose closing row is stored (the store kept the row of a batch a kill cut, not the header's
    /// letting go of the loop written after it): the header lets go of it now, and no second closing is owed.
    fn let_go_of_closed_loop(&mut self) {
        if self.turn_loop.is_none() && super::turn_loop::stored(&self.acked.header).is_some() {
            self.write_loop(None);
        }
    }

    /// The owed closing of the open loop, in a unit of its own shown only once stored: a failed save withdraws it whole, and the
    /// loop stays open as the header keeps it ([`JobDone::LoopClosingFailed`]).
    pub(super) fn write_closing_stored(&mut self) {
        let Some(closing) = self.loop_closing.take() else { return };
        let (ack, stored) = oneshot::channel();
        let first = self.outbox.next_id();
        // The header record of the closing is no event that may let go of the loop: a failed closing waits for one.
        let check = self.loop_check;
        self.outbox.begin_unit(false);
        let unattached = if closing.opener {
            Some(Effect::MarkAck(ack))
        } else {
            let id = new_id();
            self.show_stored_then(None, &id, super::turn_loop::done_row(&id, &closing), vec![Effect::MarkAck(ack)]).err().and_then(|mut effects| effects.pop())
        };
        self.write_loop(None);
        self.outbox.end_unit();
        self.loop_check = check;
        if let Some(effect) = unattached {
            let Some(entry) = self.outbox.last_durable_mut(first) else { return };
            entry.effects.push(effect);
        }
        let jobs = self.jobs_tx.clone();
        tokio::spawn(async move {
            if !matches!(stored.await, Ok(Ok(()))) {
                let _ = jobs.send(JobDone::LoopClosingFailed(closing));
            }
        });
    }

    /// The end of a turn that `end` leaves its loop by is stored in the unit the caller writes: an end that closed the loop takes
    /// the header's record of it along.
    pub(super) fn end_stored(&mut self, end: super::turn_loop::LoopEnd) {
        if end.settled_at.is_some() {
            self.write_loop(None);
        }
    }

    fn show_loop_done(&mut self, closing: &super::turn_loop::Closing) {
        let id = new_id();
        let _ = self.show_stored(None, &id, super::turn_loop::done_row(&id, closing));
    }

    /// Once something that may let go of the open loop happened and no turn holds the session, the loop closes if nothing else
    /// holds it, with the row that says so and the header's letting go of it in one unit. True when it wrote something.
    fn settle_idle_loop(&mut self) -> bool {
        if !self.loop_check || self.recovering || self.turn_busy() {
            return false;
        }
        self.loop_check = false;
        self.keep_queue_holds();
        if self.turn_loop.is_none() {
            return false;
        }
        let before = self.outbox.next_id();
        if let Some(closed) = self.settle_loop() {
            // The closing a failed one owed keeps whether its opener's end showed none (a run given up).
            let opener = self.loop_closing.as_ref().is_some_and(|owed| owed.opener);
            self.loop_closing = Some(super::turn_loop::Closing::of(closed, opener));
            self.write_closing_stored();
        }
        self.outbox.next_id() != before
    }

    /// True when an undo-to-point operation is active or in `NeedsAttention` and must block
    /// new turns, queue drains, completion wakes, goal continuations, and idle deletes.
    pub(super) fn pending_undo_blocking(&self) -> bool {
        self.undo_in_flight
            || self.projected.sections.pending_undo.as_ref().is_some_and(super::undo::is_blocking)
            || self.acked.sections.pending_undo.as_ref().is_some_and(super::undo::is_blocking)
    }

    pub(super) fn wake_undo_idle_waiters(&mut self) {
        if self.run.is_none() && !self.starting && !self.settling {
            for tx in self.undo_idle_waiters.drain(..) {
                let _ = tx.send(());
            }
        }
    }

    /// True when launch provenance durably suppresses completion wakes for `(task_id, qid)`.
    pub(super) fn completion_suppressed_by_provenance(&self, task_id: Option<&str>, qid: Option<&str>) -> bool {
        self.provenance().is_some_and(|prov| prov.is_completion_suppressed(self.id.as_str(), task_id, qid))
    }

    /// Clears a settled (non-blocking) undo receipt once new conversation work supersedes it.
    /// Another device starting a turn clears `cutPosition` immediately so the transcript cut marker
    /// disappears on every device, while preserving the owning device's `restoredPrompt` until it acts.
    /// Any settled receipt carrying `forcedFiles` keeps those forced recovery pointers across
    /// subsequent turns, rewinds, and clears so any device can still reapply those edits.
    pub(super) fn clear_settled_pending_undo(&mut self, caller: &Caller) {
        if self.pending_undo_blocking() || !self.projected.header.contains_key(super::undo::PENDING_UNDO_KEY) {
            return;
        }
        if let Some(mut durable) = super::undo::pending_undo_from_header(&self.projected.header) {
            let has_device_prompt = !durable.device.is_empty() && durable.public.receipt.as_ref().and_then(|r| r.restored_prompt.as_ref()).is_some();
            let caller_device = match caller {
                Caller::Connection(connection) => Some(self.deps.devices.describe(*connection).device),
                Caller::Internal(_) => None,
            };
            let keep_prompt = has_device_prompt && caller_device.as_deref() != Some(durable.device.as_str());
            if keep_prompt {
                if let Some(receipt) = durable.public.receipt.as_mut()
                    && receipt.cut_position.take().is_some()
                {
                    let mut set = serde_json::Map::new();
                    set.insert(super::undo::PENDING_UNDO_KEY.to_owned(), serde_json::to_value(&durable).expect("DurablePendingUndo serializes"));
                    let meta = Record::Meta(MetaRecord { op: None, change: Slot::Inline(HeaderChange { set, ..Default::default() }) });
                    let note = Note::new(
                        "thread/pendingUndo/updated",
                        &mixdog_app_protocol::v2::thread::ThreadSectionParams::<Option<mixdog_app_protocol::v2::thread::PendingUndoState>> {
                            thread_id: self.id.clone(),
                            value: Some(durable.public),
                        },
                    );
                    self.accept_record(meta, Class::Control, Display::None, vec![note], Vec::new());
                }
                return;
            }
        }
        self.clear_settled_pending_undo_force();
    }

    pub(super) fn clear_settled_pending_undo_force(&mut self) {
        if self.pending_undo_blocking() || !self.projected.header.contains_key(super::undo::PENDING_UNDO_KEY) {
            return;
        }
        if let Some(mut durable) = super::undo::pending_undo_from_header(&self.projected.header)
            && let Some(receipt) = durable.public.receipt.as_mut()
            && !receipt.forced_files.is_empty()
        {
            // The receipt stays what the operation was: recovery and a same-id retry both read its outcome.
            let superseded = receipt.cut_position.take().is_some() | receipt.restored_prompt.take().is_some();
            if superseded {
                let mut set = serde_json::Map::new();
                set.insert(super::undo::PENDING_UNDO_KEY.to_owned(), serde_json::to_value(&durable).expect("DurablePendingUndo serializes"));
                let meta = Record::Meta(MetaRecord { op: None, change: Slot::Inline(HeaderChange { set, ..Default::default() }) });
                let note = Note::new(
                    "thread/pendingUndo/updated",
                    &mixdog_app_protocol::v2::thread::ThreadSectionParams::<Option<mixdog_app_protocol::v2::thread::PendingUndoState>> {
                        thread_id: self.id.clone(),
                        value: Some(durable.public),
                    },
                );
                self.accept_record(meta, Class::Control, Display::None, vec![note], Vec::new());
            }
            return;
        }
        let change = HeaderChange { unset: vec![super::undo::PENDING_UNDO_KEY.to_owned()], ..Default::default() };
        let meta = Record::Meta(MetaRecord { op: None, change: Slot::Inline(change) });
        let note = Note::new(
            "thread/pendingUndo/updated",
            &mixdog_app_protocol::v2::thread::ThreadSectionParams::<Option<mixdog_app_protocol::v2::thread::PendingUndoState>> {
                thread_id: self.id.clone(),
                value: None,
            },
        );
        self.accept_record(meta, Class::Control, Display::None, vec![note], Vec::new());
    }

    /// A Project move being carried out holds an admitted start; one only recorded does not: the move waits for the start
    /// ([`Self::begin_due_move`]), and a prompt sent while it is recorded queues ([`Self::drain_gated`]).
    fn starts_gated(&self) -> bool {
        self.turn_unsettled()
            || self.compaction_held()
            || self.idle_clearing
            || self.clear_holds > 0
            || self.carrying()
            || self.prune_holds()
            || self.pending_undo_blocking()
            || self.loop_removal_pending()
            || self.resumed_tools.as_ref().is_some_and(|gate| gate.is_holding() || gate.is_cancelled())
    }

    pub(super) fn promote_resumed_tools(&self) {
        if self.resumed_tools.as_ref().is_some_and(|gate| gate.is_pending_open())
            && let Some(directory) = self.ch.directory.upgrade()
        {
            directory.ensure_resumed_for_use_loaded(&self.id, &self.cell);
        }
    }

    fn sync_resumed_tools(&mut self) -> bool {
        let active_handle = (!self.cell.closed.load(SeqCst) && !self.shutting_down && !self.deleting && !self.tombstoned)
            .then(|| self.ch.directory.upgrade().and_then(|dir| dir.loaded_handle(&self.id)))
            .flatten()
            .filter(|handle| Arc::ptr_eq(&handle.cell, &self.cell));
        let live =
            active_handle.is_some_and(|handle| !handle.resumed_tools.is_cancelled()) && !self.resumed_tools.as_ref().is_some_and(|gate| gate.is_cancelled());
        if !live {
            self.resumed_tools = None;
            self.drain_held = false;
            return true;
        }
        false
    }

    fn drain_gated(&self) -> bool {
        // A manual compaction holds the queue too (`commandBusy`, `drain.mjs` `mayStartDrain`); a turn already admitted goes on.
        // So does a Project move, recorded or under way: what queued behind it runs where the session is wanted.
        self.starts_gated() || self.move_held() || self.compacting() || self.core_hold() != StartHold::Open
    }

    /// The core's hold on new turn starts as it reads now.
    fn core_hold(&self) -> StartHold {
        *self.start_hold.borrow()
    }

    /// A turn runs, is starting or is settling: what Node's ask lock is held for. A Project move being carried out holds the
    /// session the same way: a prompt sent meanwhile queues behind it.
    fn turn_held(&self) -> bool {
        self.run.is_some() || self.starting || self.settling || self.deferred_start.is_some() || self.carrying()
    }

    /// What Node's ask lock is held for: [`Self::turn_held`] but for a completion wake, which Node
    /// runs only for its current session (`notification-bus.mjs:50`); the idle delete still
    /// refuses such a run as `busy` from the run itself. A wake holds none from its start to its
    /// settlement: the idle delete answers the same whichever of the wake's steps it meets.
    fn ask_lock_held(&self) -> bool {
        self.run.as_ref().is_some_and(|run| !run.wake) || (self.starting && !self.starting_wake) || (self.settling && !self.settling_wake) || self.carrying()
    }

    /// A turn is about to start (a dequeued Goal entry is checked, a quota resume is pending):
    /// Node's turn waiting for the ask lock.
    fn turn_pending(&self) -> bool {
        self.goal_checking || self.quota_pending.is_some()
    }

    /// Node's `state.busy`: set when `runTurn` begins, cleared when the turn closes, before its
    /// Goal settlement (`publishTurnClose`). A Project move being carried out counts as one: what a running turn refuses or
    /// puts off (a compaction, a rewind, a clear) it does too.
    fn ui_busy(&self) -> bool {
        self.run.is_some() || self.starting || self.carrying() || self.ask_marked()
    }

    #[cfg(test)]
    fn ask_marked(&self) -> bool {
        self.cell.ask_marked.load(SeqCst)
    }

    #[cfg(not(test))]
    fn ask_marked(&self) -> bool {
        false
    }

    fn active(&self, turn: &TurnId) -> bool {
        self.run.as_ref().is_some_and(|run| &run.turn == turn)
    }

    /// `ask` of run `turn` is put to the person: the run still runs, or its call went on past it ([`Ctl::Detach`]).
    fn asks_for(&self, turn: &TurnId, ask: &ApprovalAsk) -> bool {
        self.active(turn) || ask.call_id.as_ref().is_some_and(|call| self.detached.contains(call.as_str()))
    }

    /// The call `call_id` its run let go of ended ([`Ctl::Released`]): its approvals still open close, as nobody waits
    /// for them any more, and it is no longer asked for.
    fn released(&mut self, call_id: &str) {
        self.detached.remove(call_id);
        self.detached_failures.remove(call_id);
        if !self.calls.is_empty()
            && let Some(record) = Arc::make_mut(&mut self.calls).released(call_id)
        {
            self.unit_job(units::UnitJob::Record(record));
        }
        let at = self.deps.clock.now_ms();
        for (aid, rid) in self.book.take_where(|_, ask| ask.call_id.as_ref().is_some_and(|call| call.as_str() == call_id)) {
            self.resolve(aid, &rid, ApprovalResolution::Cancelled { at });
        }
    }

    /// Replaces the provisional background-handoff tool row `result_iid` of detached call `call_id` with its final
    /// stored tool-result body once the background call finishes.
    fn settle_detached_result(&mut self, call_id: &str, result_iid: &str, body: Value) {
        if self.tombstoned || self.deleting || self.shutting_down || !self.detached.contains(call_id) {
            return;
        }
        let Ok(iid) = text(result_iid, "iid") else { return };
        let Some(update) = super::transcript::tool_result_update(&body) else { return };
        if !self.calls.is_empty() {
            Arc::make_mut(&mut self.calls).settle_detached(call_id, &update);
        }
        // A turn still running fails on the final result, not on the provisional row it cached.
        if let Some(last) = self.run.as_mut().and_then(|run| run.last_model.as_mut()).filter(|last| last.iid == iid) {
            last.body = Slot::Inline(body.clone());
        }
        let failed = self.detached_failures.remove(call_id).and_then(|(last, completion)| {
            Self::amend_transcript(&ItemRecord { body: Slot::Inline(body.clone()), ..last }, "completion", completion).map(|(record, _)| record)
        });
        let amend = failed
            .unwrap_or_else(|| Record::Amend(AmendRecord { iid, op: None, refs: Vec::new().try_into().expect("empty list fits"), body: Slot::Inline(body) }));
        self.accept_record_entry(amend, Class::Normal, Display::Items(vec![Shown::Update(update)]), Vec::new(), Vec::new());
    }

    fn sync_compaction(&mut self) {
        let mut set = serde_json::Map::new();
        if let Some(synced) = self.deps.compaction.synced_compaction(&self.projected.header, true) {
            set.insert("compaction".into(), synced);
        }
        // A resumed session refreshes its cache policy for its route and agent class; a completed turn's install finds it already current.
        if let Some(opts) = self.deps.compaction.synced_cache_opts(&self.projected.header) {
            set.insert("providerCacheOpts".into(), opts);
        }
        if !set.is_empty() {
            self.accept_header(Some(mixdog_store::schema::record::HeaderChange { set, ..Default::default() }));
        }
    }

    /// A call's result exists (`onToolResult` of Node's `__earlyNotify`): its card closes now, before its row is committed in
    /// call order. It goes out in order with what the turn showed before it, and is resolved at its show ([`Self::early_result`]).
    fn early_shown(&mut self, turn: &TurnId, row: &ItemRecord, shown: Vec<Shown>) {
        if !self.active(turn) {
            return;
        }
        let at = self.deps.clock.now_ms();
        let verb = self.run.as_ref().map(|slot| slot.verb);
        let transcript = self.run.as_ref().map(|slot| slot.transcript.clone());
        for update in shown.into_iter().filter_map(|shown| match shown {
            Shown::Update(update) => Some(update),
            Shown::Item(_) => None,
        }) {
            let update = super::live_end::live_result(super::live_end::live_form(update, None, verb, transcript.as_ref(), None, at), at, &self.abort_ended);
            self.outbox.push(None, Change::EarlyResult { row: Box::new(row.clone()), update }, Vec::new(), Vec::new());
        }
    }

    fn early_result(&mut self, row: &ItemRecord, update: ThreadItem, notes: &mut Vec<Note>) {
        let ThreadItem::ToolCall { run, .. } = &update else { return };
        let Some(call) = run.call_id.clone() else { return };
        if self.acked.shown_for(&update).is_none() {
            self.early_results.insert(call, (row.clone(), update));
            return;
        }
        if let Some(closed) = self.fold_early(&update) {
            notes.push(item_completed(&self.id, row, &closed));
            self.track_active_tool(&closed);
        }
    }

    /// Folds an early result into its shown card when the card has no result yet: the closed card, now in the acked state.
    /// Nothing when the card is not shown or already has its result (the committed one is final).
    fn fold_early(&mut self, update: &ThreadItem) -> Option<ThreadItem> {
        let card = self.acked.shown_for(update)?;
        if !matches!(&*card, ThreadItem::ToolCall { run, .. } if run.result.is_none()) {
            return None;
        }
        let closed = super::seams::merge_update(&card, update);
        self.acked.apply(&Change::Card(closed.clone()), None);
        Some(closed)
    }

    /// `markToolCallActive` / `markToolCallDone` (active-tool-summary.mjs) from the shown tool rows: a live call with no result yet is
    /// running; its result ends it. Only the surfaced categories (Shell, Web Research, Agent: `classifyToolCategory`) are tracked, each call by
    /// its work units (`aggregateToolCategoryEntries`: a search of three queries counts three).
    fn track_active_tool(&mut self, item: &ThreadItem) {
        let ThreadItem::ToolCall { name, input, run, .. } = item else { return };
        let (Some(call_id), Some(true)) = (run.call_id.as_deref(), run.live) else { return };
        if run.result.is_none() {
            // `openToolCard`: the category and its work-unit count (`activeCount`) decide what is tracked.
            let Some((category, count)) = mixdog_protocol::tool_units::surfaced_tool_units(name, input) else { return };
            self.active_calls.insert(call_id.to_owned(), (category, count, self.deps.clock.now_ms()));
            self.publish_active_tools();
        } else if self.active_calls.remove(call_id).is_some() {
            self.publish_active_tools();
        }
    }

    /// `recomputeActiveToolSummary`: `count:startedAt` of Shell, Web Research and Agent in that order, and the per-tool counts; published
    /// when the summary differs from the held one.
    fn publish_active_tools(&mut self) {
        const SURFACED: [(&str, &str); 3] = [("Shell", "shell"), ("Web Research", "web_search"), ("Agent", "agent")];
        let mut totals = [(0_i64, 0_i64); 3];
        for (category, count, started) in self.active_calls.values() {
            let Some(at) = SURFACED.iter().position(|(surfaced, _)| surfaced == category) else { continue };
            totals[at].0 += (*count).max(1);
            if *started > 0 && (totals[at].1 == 0 || *started < totals[at].1) {
                totals[at].1 = *started;
            }
        }
        let next = totals
            .iter()
            .any(|(count, _)| *count > 0)
            .then(|| totals.iter().map(|(count, started)| format!("{count}:{started}")).collect::<Vec<_>>().join(":"));
        if next == self.projected.sections.runtime.as_ref().and_then(|runtime| runtime.active_tool_summary.clone()) {
            return;
        }
        let active = next.map(|summary| {
            let mut tools = serde_json::Map::new();
            for ((_, key), (count, started)) in SURFACED.iter().zip(totals) {
                if count > 0 {
                    tools.insert((*key).to_owned(), json!({ "count": count, "startedAt": started }));
                }
            }
            (summary, Value::Object(tools))
        });
        self.accept_view(Change::Section(Section::ActiveTools(active)), Vec::new());
    }

    /// `clearActiveToolSummary`: the turn ended, no call is running (and no early result waits for its card).
    fn clear_active_tools(&mut self) {
        self.early_results.clear();
        let held = self.projected.sections.runtime.as_ref().is_some_and(|runtime| runtime.active_tool_summary.is_some() || runtime.active_tools.is_some());
        if self.active_calls.is_empty() && !held {
            return;
        }
        self.active_calls.clear();
        if held {
            self.accept_view(Change::Section(Section::ActiveTools(None)), Vec::new());
        }
    }

    /// A settings change this runtime applied (`announceSettingsChange`): the surfaces re-read, and `setupChanged` counts it
    /// (notification-router.mjs: `{ action, seq, at }`); the route section follows the saved configuration.
    fn on_settings_changed(&mut self, announced: u64) {
        // Node's router counts every delivery (setupChangeSeq += 1): announcements that reached this thread together count one each.
        // Node delivers them to a session's listener, which exists from its creation: a task's from `client.create`, the control's
        // from the first control call (`ensureControlSession`, session-host-transport.ts:235), seated route or not - as this thread.
        for _ in 0..announced {
            self.setup_changes += 1;
            let change = json!({ "action": "settings_changed", "seq": self.setup_changes, "at": self.deps.clock.now_ms() });
            self.accept_view(Change::Section(Section::SetupChanged(change)), Vec::new());
        }
        self.sync_route_config();
    }

    /// The installed session's state holds the configured route values from its start (`createInitialSessionState` takes `baseRouteState()`):
    /// they are seeded into the state, not published, so a feed that attaches reads them in its snapshot and no frame announces them.
    fn seed_route_config(&mut self) {
        let change = Change::Section(Section::Route(self.deps.compaction.route_config(&self.projected.header)));
        self.projected.apply(&change, None);
        self.acked.apply(&change, None);
    }

    /// The installed session's state holds its stored list from its start (`todo: todoSnapshot(session)`,
    /// store-transcript-projection.mjs:312): seeded like the route values, no frame announces it.
    fn seed_todo(&mut self) {
        let todo = mixdog_core_ports::ports::todo_list::snapshot_of(&self.projected.header);
        if todo.is_some() {
            let change = Change::Section(Section::Todo(todo));
            self.projected.apply(&change, None);
            self.acked.apply(&change, None);
        }
    }

    /// The route section's configured values (`autoClear`, `systemShell`, `webSearchRoute` of `baseRouteState`), published when the
    /// saved configuration states something other than the section holds. Read at each announced settings change: the stored settings
    /// the route values come from are the ones settingsChanged compares.
    fn sync_route_config(&mut self) {
        let route = self.deps.compaction.route_config(&self.projected.header);
        let held = self.projected.sections.route.clone().unwrap_or_default();
        if route.auto_clear != held.auto_clear || route.system_shell != held.system_shell || route.web_search_route != held.web_search_route {
            self.accept_view(Change::Section(Section::Route(route)), Vec::new());
        }
    }

    /// A context section a producer published. While a turn runs, the display fields (`displayContextWindow`,
    /// `autoCompactTokenLimit`, `compactBoundaryTokens`) wait for the turn's end, as Node's `syncContextDisplayFields` runs when
    /// the turn settles (turn.mjs:530), a stopped one included.
    fn on_context_section(&mut self, mut context: ThreadContext) {
        if self.run.is_some() {
            let held = self.held_display.get_or_insert_with(Default::default);
            held.display_context_window = context.display_context_window.take().or(held.display_context_window);
            held.auto_compact_token_limit = context.auto_compact_token_limit.take().or(held.auto_compact_token_limit);
            held.compact_boundary_tokens = context.compact_boundary_tokens.take().or(held.compact_boundary_tokens);
            if context == ThreadContext::default() {
                return;
            }
        }
        self.accept_view(Change::Section(Section::Context(context)), Vec::new());
    }

    /// The disk-side heartbeat of `markSessionStreamDelta` (`runtime-liveness.mjs`, `HEARTBEAT_THROTTLE_MS`): a
    /// semantic model event of a live run refreshes `lastHeartbeatAt` once the stored one is over a minute old.
    fn stream_heartbeat(&mut self) {
        if self.run.is_none() {
            return;
        }
        let change = super::usage_books::stream_heartbeat(&self.projected.header, self.deps.clock.now_ms() as f64);
        self.accept_header(change);
    }

    /// The run produced output: its prompt is no longer the user's to take back (`commitPromptRestore`).
    fn prompt_committed(&self) {
        if let Some(run) = &self.run {
            run.prompt.commit();
        }
    }

    /// A finished thinking row: a display record of the turn, no message of it.
    fn show_reasoning(&mut self, turn: &TurnId, id: &str, content: &[String]) {
        self.show_stored(Some(turn), id, json!({ "kind": "reasoning", "id": id, "content": content }));
    }

    /// The run showed text: its prompt is committed as by output until that text settles as display only
    /// ([`super::stop::PromptState::commit_shown`]).
    fn prompt_shown(&self) {
        if let Some(run) = &self.run {
            run.prompt.commit_shown();
        }
    }

    /// `pushToast` (`notice-surface.mjs`): a transient notice of the session, shown in the runtime section's `toasts` for `TOAST_TTL` and then removed. Empty text is no toast.
    /// `effects` run when the toast's change is released; for an empty text, at once.
    fn push_toast_with(&mut self, text: &str, tone: &str, owner: Option<&str>, notice: Option<&mixdog_agent::env::NoticePayload>, effects: Vec<Effect>) {
        let text = mixdog_js::js_trim(text);
        if text.is_empty() {
            for effect in effects {
                self.effect_done(effect);
            }
            return;
        }
        let id = new_id();
        let mut toast = json!({ "id": id, "text": text, "tone": tone });
        if let Some(owner) = owner {
            toast["owner"] = json!(owner);
        }
        if let Some(notice) = notice {
            if !notice.code.is_empty() {
                toast["code"] = json!(notice.code);
            }
            if !notice.params.is_empty() {
                toast["params"] = json!(notice.params);
            }
            if let Some(detail) = notice.detail.as_deref().filter(|s| !s.trim().is_empty()) {
                toast["detail"] = json!(detail);
            }
        }
        let mut toasts = self.projected.sections.runtime.as_ref().map(|runtime| runtime.toasts.clone()).unwrap_or_default();
        toasts.push(toast);
        self.accept_view_with(Change::Section(Section::Toasts(toasts)), Vec::new(), effects);
        // Weak while it waits on the clock: the actor holds the channel open, and a timer is no job in flight.
        let jobs = self.jobs_tx.downgrade();
        let expiring = id.clone();
        let timer = tokio::spawn(async move {
            mixdog_rt::time::sleep(TOAST_TTL).await;
            if let Some(jobs) = jobs.upgrade() {
                let _ = jobs.send(JobDone::ToastExpired(expiring));
            }
        });
        self.toast_timers.insert(id, timer.abort_handle());
    }

    /// `clearToastTimers` (`notice-surface.mjs:125`): no toast in the queue expires after this.
    fn cancel_toast_timers(&mut self) {
        for (_, timer) in self.toast_timers.drain() {
            timer.abort();
        }
    }

    /// The spinner the runtime section shows, if any.
    fn spinner(&self) -> Option<&Value> {
        self.projected.sections.runtime.as_ref().and_then(|runtime| runtime.spinner.as_ref())
    }

    /// `set({ spinner: { ...spinner, ...fields } })`: nothing while no spinner is shown.
    fn patch_spinner<'a>(&mut self, fields: impl IntoIterator<Item = (&'a str, Value)>) {
        if self.spinner().is_none() {
            return;
        }
        let fields = fields.into_iter().map(|(key, value)| (key.to_owned(), value)).collect();
        self.accept_view(Change::Section(Section::Spinner(fields)), Vec::new());
    }

    /// The stats section: the totals as they stand, with the turns the session closed (set({ stats })).
    fn publish_stats(&mut self) {
        let context = mixdog_app_protocol::v2::thread::ThreadContext { stats: Some(self.stats.json(self.turns_closed)), ..Default::default() };
        self.accept_view(Change::Section(Section::Context(context)), Vec::new());
    }

    /// A compaction changed the context: the reading it published measured the context before it.
    pub(super) fn context_compacted(&mut self) {
        if self.stats.compacted() {
            self.publish_stats();
        }
    }

    /// Emits `item/completed` with `meta.status = Interrupted` and `meta.ext.withdrawn = true` for every
    /// uncommitted provisional `ThreadItem::ToolCall` still live for `turn`, removing it from `live`.
    pub(super) fn withdraw_live_tool_calls(&mut self, turn: &TurnId) {
        let dead_calls: Vec<ThreadItem> = self
            .projected
            .live
            .iter()
            .filter(|live| {
                live.turn == *turn
                    && matches!(
                        &live.item,
                        ThreadItem::ToolCall { run, .. }
                            if !run.call_id.as_deref().is_some_and(|call_id| self.tool_call_committed_or_in_flight(call_id))
                    )
            })
            .map(|live| live.item.clone())
            .collect();
        for mut item in dead_calls {
            let id = item.id().clone();
            if let ThreadItem::ToolCall { run, meta, .. } = &mut item {
                if let Some(call_id) = run.call_id.as_deref()
                    && !self.tool_call_committed_or_in_flight(call_id)
                {
                    self.provisional_tool_identities.remove(call_id);
                }
                meta.status = Some(mixdog_protocol::ItemStatus::Interrupted);
                meta.ext.insert("withdrawn".into(), Value::Bool(true));
            }
            let note = Note::new("item/completed", &ItemNotificationParams { thread_id: self.id.clone(), turn_id: turn.clone(), item, room_view: None });
            self.accept_view(Change::LiveEnded(id), vec![note]);
        }
    }

    /// A run's notice, live-only line or notification (`RunPort::notice`, `usage`, `compact_event`).
    fn run_shown(&mut self, turn: TurnId, shown: RunShown) {
        match shown {
            RunShown::Notice { text, tone, notice } => {
                let text = super::live_rows::polish_notice_text(&text);
                if text.is_empty() {
                    return;
                }
                self.notice_with(Some(&turn), &text, tone.as_str(), notice.as_ref());
            }
            // A finished thinking row is a record of the turn that is no message of it: it reads the same live, in a
            // snapshot, in any window and after a reload, and the model's context holds none of it.
            RunShown::Reasoning(item) => {
                if let ThreadItem::Reasoning { id, content, .. } = item.as_ref() {
                    self.show_reasoning(&turn, id.as_str(), content);
                }
            }
            RunShown::TextSettled(item) => {
                self.settled_texts.push(item.clone());
                // The streamed text as it stands: the live item the deltas built (none when nothing streamed into it). Whether
                // it shows is decided at its show (`Change::Settled`): the run hands its rows and its shown events on apart, so
                // its reply's commit may be ahead of it, and then that commit's row, or its failure, decides. A segment of only
                // whitespace settles as no row, as at the turn's close: a restore drops it.
                if let Some(text) = self
                    .projected
                    .live
                    .iter()
                    .find(|live| live.item.id() == &item)
                    .filter(
                        |live| !matches!(&live.item, ThreadItem::AgentMessage { text: mixdog_protocol::MaybeBlob::Inline(text), .. } if text.trim().is_empty()),
                    )
                    .map(|live| live.item.clone())
                {
                    self.accept_view(Change::Settled { turn, item: text }, Vec::new());
                }
            }
            RunShown::DisplaySettled { segments, reasoning, ack } => {
                // The draft's message ends first, as at an assistant commit (`mark_committing`), written whole without it: the
                // rows after it wait for that write (`Effect::Draft` with its ack), so a recovery never takes the attempt's
                // text into the model's history; a process that dies between them loses the display rows instead. None of it is
                // an answer: a prompt only its text committed is the user's to take back again.
                let marks = self.deps.sensitive.clone();
                let ended = self.run.as_mut().and_then(|run| {
                    run.prompt.shown_settled();
                    run.journal.message_committed();
                    run.journal
                        .written()
                        .then(|| super::turn_draft::DraftWrite::Append { rid: run.turn.as_str().to_owned(), body: run.journal.reset(&*marks, &self.id) })
                });
                match ended {
                    Some(ended) => self.accept_view_with(Change::Barrier, Vec::new(), vec![Effect::Draft(ended, Some(ack))]),
                    None => drop(ack.send(Ok(()))),
                }
                for (id, text) in segments {
                    // Blank text is no row, as at a settle before a tool call: its item ends with nothing stored, and a client's
                    // live row of it ends on its completion, which folds to no row.
                    if text.trim().is_empty() {
                        let ended = self.projected.live.iter().find(|live| live.item.id() == &id).map(|live| live.item.clone());
                        let notes = ended
                            .map(|item| {
                                Note::new(
                                    "item/completed",
                                    &ItemNotificationParams { thread_id: self.id.clone(), turn_id: turn.clone(), item, room_view: None },
                                )
                            })
                            .into_iter()
                            .collect();
                        self.accept_view(Change::LiveEnded(id), notes);
                        continue;
                    }
                    self.committed_texts.push(id.clone());
                    self.show_stored(Some(&turn), id.as_str(), json!({ "kind": "assistant", "id": id.as_str(), "text": text }));
                }
                // The thinking it was still showing came after all its text.
                if let Some((id, text)) = reasoning {
                    self.show_reasoning(&turn, id.as_str(), &[text]);
                }
                self.withdraw_live_tool_calls(&turn);
            }
            RunShown::Usage(report) => self.shown_usage(report),
            RunShown::Call(mark) => self.shown_call(mark),
            RunShown::Check(check) => {
                if let Some(books) = self.deps.compaction.books(&self.id, &self.projected.header) {
                    let change = super::usage_books::check_change(&self.projected.header, &check, &books, self.deps.clock.now_ms() as f64);
                    self.defer_header(change);
                }
            }
            RunShown::Settled(settled) => self.shown_settled(settled),
            RunShown::SummariesSpent(spends) => self.deps.gateway_usage.record_summaries(&self.projected.header, &spends),
            RunShown::SearchUsage(usage) => {
                let note =
                    Note::new("thread/tokenUsage/updated", &mixdog_app_protocol::v2::thread::TokenUsageUpdatedParams { thread_id: self.id.clone(), usage });
                self.accept_view(Change::Barrier, vec![note]);
            }
            RunShown::Stage { stage, detail } => {
                // The retained spinner takes the stage; the event stays for its readers (the CLI's exec feed).
                if let Some(fields) = super::spinner::stage_fields(self.spinner(), &stage, detail.as_ref(), self.deps.clock.now_ms()) {
                    self.patch_spinner(fields);
                }
                let note =
                    Note::new("thread/stage/updated", &mixdog_app_protocol::v2::thread::ThreadStageUpdatedParams { thread_id: self.id.clone(), stage, detail });
                self.accept_view(Change::Barrier, vec![note]);
            }
            RunShown::ModelRequest { request_index, phase, tool_calls } => {
                let params = mixdog_app_protocol::v2::thread::ModelRequestUpdatedParams {
                    thread_id: self.id.clone(),
                    turn_id: turn.clone(),
                    request_id: format!("model_request_{request_index}"),
                    request_index,
                    phase,
                    duration_ms: None,
                    usage: None,
                    tool_calls,
                };
                self.accept_view(Change::Barrier, vec![Note::new("thread/modelRequest/updated", &params)]);
            }
            RunShown::ToolBatch { request_index, phase, iteration, calls, duration_ms } => {
                let params = mixdog_app_protocol::v2::thread::ToolBatchUpdatedParams {
                    thread_id: self.id.clone(),
                    turn_id: turn.clone(),
                    batch_id: format!("tool_batch_{request_index}"),
                    phase,
                    iteration,
                    calls,
                    duration_ms,
                };
                self.accept_view(Change::Barrier, vec![Note::new("thread/toolBatch/updated", &params)]);
            }
            RunShown::ToolStream => self.stream_heartbeat(),
            RunShown::CompactUsage(report) => {
                let now = self.deps.clock.now_ms();
                let usage = super::live_rows::compact_usage_delta(self.id.as_str(), &report, now);
                // `persistIterationMetrics` marks the turn's usage incremental, as for any call.
                self.usage_incremental = true;
                let change = super::usage_books::compact_usage_change(&self.projected.header, report.input_excludes_cache, &usage, now as f64);
                self.accept_header(change);
                let mut usage = usage;
                usage["usageMetricsTurnId"] = self.projected.header.get("usageMetricsTurnId").cloned().unwrap_or(json!(0));
                usage["usageMetricsEpoch"] = self.projected.header.get("usageMetricsEpoch").cloned().unwrap_or(json!(0));
                let note =
                    Note::new("thread/tokenUsage/updated", &mixdog_app_protocol::v2::thread::TokenUsageUpdatedParams { thread_id: self.id.clone(), usage });
                self.accept_view(Change::Barrier, vec![note]);
            }
            RunShown::Pass(pass) => {
                if matches!(pass.stage, mixdog_agent::env::PassStage::Done { changed: true, .. }) {
                    self.context_compacted();
                }
                if let Some(books) = self.deps.compaction.books(&self.id, &self.projected.header) {
                    let change = super::usage_books::pass_change(&self.projected.header, &pass, &books, self.deps.clock.now_ms() as f64);
                    self.accept_header(change);
                }
            }
            RunShown::Compact(event) => {
                // A pass that changed the context writes the compaction record, whose divider is the one row it shows.
                if super::live_rows::compact_changed(&event) && !self.agent_mode() {
                    return;
                }
                let label = super::live_rows::compact_event_label(&event);
                match event.status {
                    // A pass that changed nothing says nothing happened: no client shows it once the pass has ended.
                    mixdog_agent::env::CompactStatus::Skipped | mixdog_agent::env::CompactStatus::NoChange => return,
                    // A failed pass is told where it failed, as a record of the turn.
                    mixdog_agent::env::CompactStatus::Failed => {
                        let id = new_id();
                        self.show_stored(Some(&turn), &id, json!({ "kind": "statusdone", "id": id, "label": label }));
                        return;
                    }
                    mixdog_agent::env::CompactStatus::Compacted => {}
                }
                let item = super::transcript::compact_marker_item(&new_id(), turn.as_str(), label);
                // A pass that changed the context marks where the turn began: the rows above it
                // are what the compaction took (`archiveItemsForCompaction`).
                let before = super::live_rows::compact_changed(&event).then(|| self.run.as_ref().map(|run| run.input_item.clone())).flatten();
                self.show_live(turn, item, before);
            }
        }
    }

    /// An agent's report of its context between model calls: the context's reading follows it, and no usage figure moves.
    fn shown_context(&mut self, used: u64) {
        let now = self.deps.clock.now_ms();
        self.stats.measured(used as f64, now);
        let set = [("lastContextTokens", json!(used)), ("lastContextTokensUpdatedAt", json!(now)), ("lastContextTokensStaleAfterCompact", json!(false))]
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect();
        self.defer_header(Some(HeaderChange { set, unset: Vec::new(), patch: Default::default() }));
        if let Some(run) = self.run.as_mut() {
            run.journal.context(Some(used));
        }
        self.publish_stats();
    }

    fn shown_usage(&mut self, report: super::run::UsageReport) {
        let context_only = report.usage.raw.as_ref().filter(|raw| raw.get("context_only") == Some(&Value::Bool(true)));
        if let Some(used) = context_only.and_then(|raw| raw.get("context_tokens")).and_then(Value::as_u64) {
            return self.shown_context(used);
        }
        if let Some(run) = self.run.as_mut() {
            run.live.usage(report.usage.output_tokens);
        }
        let now = self.deps.clock.now_ms();
        let usage = super::live_rows::usage_delta(self.id.as_str(), &report, now);
        self.stats.fold(&usage);
        self.usage_incremental = true;
        let books = self.deps.compaction.books(&self.id, &self.projected.header);
        let pressure_usage = mixdog_agent::compact::pressure::with_prompt_cache_evidence(&self.projected.header, &usage, &report.usage);
        let change = super::usage_books::usage_change(
            &self.projected.header,
            report.input_excludes_cache,
            &pressure_usage,
            &report.outgoing,
            &report.send_tools,
            books.as_ref(),
            (report.sent_at_ms as f64, now as f64),
        );
        let change = super::usage_books::with_tail_book(change, report.tail_book.as_ref());
        if let (Some(run), Some(reading)) = (self.run.as_mut(), change.as_ref().and_then(|change| change.set.get("lastContextTokens"))) {
            if reading.is_null() {
                run.journal.context(None);
            } else if let Some(tokens) = reading.as_u64() {
                run.journal.context(Some(tokens));
            }
        }
        self.defer_header(change);
        let usage: serde_json::Map<String, Value> =
            usage.as_object().into_iter().flatten().filter(|(key, _)| *key != "sendTools").map(|(key, value)| (key.clone(), value.clone())).collect();
        let note = Note::new(
            "thread/tokenUsage/updated",
            &mixdog_app_protocol::v2::thread::TokenUsageUpdatedParams { thread_id: self.id.clone(), usage: Value::Object(usage) },
        );
        self.accept_view(Change::Barrier, vec![note]);
        self.publish_stats();
        let Some(run) = self.run.as_mut() else { return };
        let had = run.live_call.next();
        let (input, output) = self.stats.tokens();
        let (input, output) = (input.saturating_sub(run.tokens_at_start.0), output.saturating_sub(run.tokens_at_start.1));
        if had {
            self.patch_spinner([("liveCall", Value::Null)]);
        }
        self.patch_spinner([("inputTokens", json!(input)), ("outputTokens", json!(output))]);
    }

    fn shown_settled(&mut self, settled: super::run::Settled) {
        let books = self.deps.compaction.books(&self.id, &self.projected.header);
        let now = self.deps.clock.now_ms();
        let change = super::usage_books::settled_change(&self.projected.header, &settled, self.usage_incremental, books.as_ref(), now as f64);
        self.accept_header(change);
        let (estimated_tokens, turn_effort) = super::usage_books::gateway_facts(&self.projected.header, &settled, books.as_ref());
        self.deps.gateway_usage.record_ask(&super::gateway_usage::Ask {
            header: &self.projected.header,
            usage: &settled.chat_usage,
            response_model: &settled.response_model,
            tool_calls_total: settled.tool_calls_total,
            message_count: settled.transcript.len(),
            estimated_tokens,
            turn_effort,
            duration_ms: (now - settled.asked_at_ms) as f64,
            transport_timing: None,
        });
    }

    fn shown_call(&mut self, mark: super::run::CallMark) {
        match mark {
            super::run::CallMark::Streaming => {
                let thinking = self.spinner().and_then(|spinner| spinner.get("thinking")).and_then(Value::as_bool) == Some(true);
                let mode = if thinking { "thinking" } else { "responding" };
                if self.spinner().and_then(|spinner| spinner.get("mode")).and_then(Value::as_str) != Some(mode) {
                    self.patch_spinner([("mode", json!(mode))]);
                }
            }
            super::run::CallMark::ToolCall => {
                if self.run.as_mut().is_some_and(|run| run.live_call.withdraw()) {
                    self.patch_spinner([("liveCall", Value::Null)]);
                }
                self.patch_spinner([("mode", json!("tool-use"))]);
            }
            super::run::CallMark::TaskWait(waiting) => {
                let mode = self.spinner().and_then(|spinner| spinner.get("mode")).and_then(Value::as_str);
                if waiting && mode != Some("task-wait") {
                    self.patch_spinner([("mode", json!("task-wait"))]);
                } else if !waiting && mode == Some("task-wait") {
                    self.patch_spinner([("mode", json!("tool-use"))]);
                }
            }
            super::run::CallMark::ToolApproval => {
                if self.spinner().and_then(|spinner| spinner.get("mode")).and_then(Value::as_str) != Some("tool-approval") {
                    self.patch_spinner([("mode", json!("tool-approval"))]);
                }
            }
            super::run::CallMark::ToolPhaseCompleted => {
                // The model takes the turn back: what it streams next is timed afresh, as a call after a usage report is. A
                // run whose model reports its usage once, at the turn's end (an agent outside the loop), has no report in between.
                if self.run.as_mut().is_some_and(|run| run.live_call.next()) {
                    self.patch_spinner([("liveCall", Value::Null)]);
                }
                let mode = self.spinner().and_then(|spinner| spinner.get("mode")).and_then(Value::as_str);
                if mode.is_some_and(|mode| mode != "requesting") {
                    self.patch_spinner([("mode", json!("requesting"))]);
                }
            }
        }
    }

    /// An agent-mode session compacts silently (`isAgentModeSession`).
    fn agent_mode(&self) -> bool {
        let mut header = Header::clone(&self.acked.header);
        header.entry("id").or_insert_with(|| Value::String(self.id.as_str().to_owned()));
        mixdog_store::agent_mode::session_mode_of(&header) == "agent"
    }

    /// A live-only row of the run, before the row `before` when it is in view, else last.
    fn show_live(&mut self, turn: TurnId, item: ThreadItem, before: Option<mixdog_core_api::ids::ItemId>) {
        let note = Note::new("item/completed", &ItemNotificationParams { thread_id: self.id.clone(), turn_id: turn, item: item.clone(), room_view: None });
        self.accept_view(Change::Shown { item, before }, vec![note]);
    }

    /// The live display of a user row: the row of a completion the listener showed is durable
    /// but shows no row of its own.
    fn row_display(&mut self, role: Option<&str>, body: &Value) -> Display {
        if role != Some("user") {
            return Display::None;
        }
        if let Some(execution) = body.pointer("/meta/execution/id").and_then(Value::as_str)
            && self.suppressed.remove(execution)
        {
            // A card the history no longer holds stands for nothing: the row shows.
            let cut = body.pointer("/meta/transcript/cardCut") == Some(&Value::Bool(true));
            return if cut { Display::None } else { Display::Suppressed };
        }
        // The queue ids a steered row took in: it shows nothing when every one was queued for the
        // model alone.
        let ids: Vec<&str> = body.pointer("/meta/submissionIds").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
        let hidden = ids.iter().filter(|id| self.suppressed.remove(**id)).count();
        if !ids.is_empty() && hidden == ids.len() { Display::Suppressed } else { Display::None }
    }

    /// The row of a run's commit. `facts`: the classification migration writes too, read from the
    /// body ([`Self::with_facts`]).
    fn item_record(&self, turn: &TurnId, mut item: ItemCommit, facts: RowFacts, op: Option<OpRef>) -> Result<Record, CoreError> {
        let (visible, prompt) = (item.visible && facts.visible && !self.card_stands(&item.body), item.prompt.take().or(facts.prompt));
        Ok(Record::Item(ItemRecord {
            iid: text(item.iid.as_str(), "itemId")?,
            turn: Some(text(turn.as_str(), "turnId")?),
            role: item.role.as_deref().map(|role| text(role, "role")).transpose()?,
            form: Form::Message,
            model: item.model,
            visible,
            archive: None,
            op,
            prompt: prompt.map(Slot::Inline),
            refs: Vec::new().try_into().expect("empty list fits"),
            body: Slot::Inline(item.body),
        }))
    }

    /// The id comes from the durable allocator off the actor, and a sub-agent's surface (`approvalSurface`, read by the
    /// queue's `delegationSurface`) from its record and the agents' names; the request continues in [`Self::approval_id`].
    /// Only a request of a delegated kind looks its surface up: a question's card never carries one, so it does not wait on it.
    fn request_approval(&mut self, turn: TurnId, ask: ApprovalAsk, reply: oneshot::Sender<ApprovalResolution>) {
        let ids = self.deps.approval_ids.clone();
        let jobs = self.jobs_tx.clone();
        let lookup = super::room_approval::is_delegated(&ask).then(|| (self.ch.directory.clone(), self.deps.agent_names.clone(), self.id.clone()));
        tokio::spawn(async move {
            let result = ids.next().await;
            let lookup = lookup.and_then(|(directory, names, thread)| Some((directory.upgrade()?.outer()?, names, thread)));
            let surface = match lookup {
                Some((directory, names, thread)) => super::delegation::approval_surface(thread.as_str(), &directory, &*names).await,
                None => None,
            };
            let _ = jobs.send(JobDone::ApprovalId { turn, ask, reply, result, surface });
        });
    }

    /// An allocator failure fails the ask like a cancelled one: no request was shown.
    fn approval_id(
        &mut self,
        turn: TurnId,
        ask: ApprovalAsk,
        reply: oneshot::Sender<ApprovalResolution>,
        result: Result<ApprovalId, CoreError>,
        surface: Option<super::delegation::ApprovalSurface>,
    ) {
        let aid = match result {
            Ok(aid) if self.asks_for(&turn, &ask) => aid,
            _ => {
                let _ = reply.send(ApprovalResolution::Cancelled { at: self.deps.clock.now_ms() });
                return;
            }
        };
        // A sub-agent's request is shown where Node's `approvalSurface` puts it, the delegation's root (its own surface, a room
        // seat's log), however many of the ancestors between are loaded: `lineage` reaches only the loaded parents.
        let lineage = match &surface {
            Some(root) => Lineage {
                surface: super::delegation::room_log_surface(&root.session_id).unwrap_or_else(|| ThreadId::from(root.session_id.as_str())),
                chain: self.lineage.chain.clone(),
            },
            None => self.lineage.clone(),
        };
        let request = ApprovalBook::request(aid, &self.id, &lineage, ask, self.deps.clock.now_ms());
        let mut params = request_params(&request, &turn);
        // Browser approvals use their own card (`params.request`, `BrowserApprovalHost`) and carry no tool card.
        if request.ask.kind != ApprovalKind::Browser {
            // Node's card of the request (`state.toolApproval`, `normalizeToolApprovalRequest` of the hook request:
            // `room_approval.rs` `tool_approval`), which the phone shows as Node's did.
            params["card"] = super::room_approval::tool_approval(&request);
            params["card"]["id"] = json!(super::room_approval::card_id(&request.id.0.to_string()));
            if let Some(surface) = &surface {
                super::room_approval::delegate_card(&mut params["card"], surface);
            }
        }
        let method = request.ask.kind.method();
        let pending = PendingServerRequest {
            id: aid.request_id(),
            method,
            thread: self.id.clone(),
            surface: lineage.surface.clone(),
            order: aid.0,
            frame: request_frame(&request, params.clone()),
        };
        let mut persisted_params = params;
        strip_ephemeral_approval_media(&mut persisted_params);
        let record = Record::Approval(ApprovalRecord {
            aid: id(&aid.0.to_string()),
            rid: id(turn.as_str()),
            phase: ApprovalPhase::Requested,
            by_client: None,
            at: self.deps.clock.now_ms(),
            op: None,
            body: Some(Slot::Inline(json!({ "method": method.as_str(), "params": persisted_params }))),
        });
        self.book.insert(request, turn, Some(reply));
        self.accept_record(record, Class::Control, Display::None, Vec::new(), vec![Effect::PublishApproval(pending)]);
    }

    // ───────────── inbox ─────────────

    fn on_inbox(&mut self, msg: Inbox) {
        match msg {
            Inbox::GoalChanged(goal) => self.goal_changed(goal),
            Inbox::CompletionCard { content, meta } => self.completion_card(&content, &meta),
            Inbox::OwnerOpen { key, row, stored } => self.owner_open(key, row, stored),
            Inbox::SetupUiRequest { id, window } => self.setup_ui_request(id, window),
            Inbox::SetupUiSettled { id } => self.setup_ui_settled(&id),
            Inbox::TaskNotification { surface, task_id, status, text, origin, hop, live, durable, hold } => {
                self.task_notification(&surface, task_id, status, text, origin, hop, live, durable, hold)
            }
            Inbox::AgentActivity { named } => {
                // What holds the open loop is shown by kind: an agent of it may have moved on.
                self.loop_check |= self.turn_loop.is_some();
                self.agent_activity(named)
            }
            Inbox::LoopWorkReleased { at } => {
                if let Some(open) = self.turn_loop.as_mut().or(self.loop_removed.as_mut().map(|removed| &mut removed.open)) {
                    if let Some(at) = at {
                        open.ended(at);
                    }
                    self.loop_check = true;
                }
            }
            Inbox::CompletionsHeld(held) => self.receipts_listed(held),
            Inbox::SensitiveCarried => {
                self.redact_prompts();
                // The log now (a queued batch rewrites it before it appends anyway); the search rows once what is
                // queued is durable. A running turn's own listener does the same; the second pass finds nothing.
                let _ = self.ch.dur_tx.try_send(ToDurability::Redact);
                let ack = self.ingest_when_durable();
                self.outbox.push(None, Change::Barrier, Vec::new(), vec![Effect::ItemAck(ack)]);
            }
            Inbox::WritesLanded { tx } => self.when_writes_landed(tx),
            Inbox::ForkPlan { idle, tx } => {
                // A person's clear (the idle plan) waits out the scheduled compaction, as Node's `afterCompaction(clear)`
                // does: its copy is then of the conversation the compaction left.
                if idle && let Some(after) = &mut self.after_compaction {
                    after.waiting.push(Waiting::Plan(tx));
                    #[cfg(any(test, feature = "test-support"))]
                    self.cell.gate_holds.fetch_add(1, SeqCst);
                } else {
                    let _ = tx.send(self.fork_plan(idle));
                }
            }
            Inbox::RewindRevision { tx } => {
                let _ = tx.send(self.history_revision(true));
            }
            Inbox::UndoSnapshot { tx } => {
                let _ = tx.send(self.undo_snapshot());
            }
            Inbox::UndoBegin { op_id, expected_stamp, fresh, tx } => {
                self.undo_begin(op_id, expected_stamp, fresh.map(|b| *b), tx);
            }
            Inbox::UndoAbandonBegin { op_id, tx } => {
                self.undo_abandon_begin(op_id, tx);
            }
            Inbox::UndoStopRunningTurn { tx } => {
                self.undo_stop_running_turn(tx);
            }
            Inbox::UndoPersistState { durable, op_result, expected_op_id, tx } => {
                self.undo_persist_state(durable.map(|b| *b), op_result, expected_op_id, tx);
            }
            Inbox::UndoAppendWorkStop { sid, body, tx } => {
                self.undo_append_work_stop(sid, body, tx);
            }
            Inbox::UndoCommitCut { durable, skip_rewind, tx } => {
                self.undo_commit_cut(*durable, skip_rewind, tx);
            }
            Inbox::CheckedHistory { req, revision, tx } => {
                let checked = self.history_revision(true).and_then(|actual| if actual == revision { Ok(()) } else { Err(history_conflict()) });
                match checked {
                    Ok(()) => self.on_inbox(Inbox::Request { req, tx }),
                    Err(error) => {
                        let _ = tx.send(Err(error));
                    }
                }
            }
            Inbox::ConversationRows { tx } => {
                let _ = tx.send(self.conversation_rows);
            }
            Inbox::UnsavedRows { tx } => {
                let rows = self
                    .outbox
                    .unsaved_records()
                    .filter_map(|record| match &**record {
                        Record::Item(item) if item.form == Form::Message && item.model => Some((item.iid.as_str(), &item.body, false)),
                        Record::Amend(amend) => Some((amend.iid.as_str(), &amend.body, true)),
                        _ => None,
                    })
                    .filter_map(|(iid, body, amend)| match body {
                        Slot::Inline(body) => Some((iid.to_owned(), body.clone(), amend)),
                        Slot::Blob(_) => None,
                    })
                    .collect();
                let _ = tx.send(rows);
            }
            Inbox::CommitCompaction { snapshot, compaction, header, tx } => self.commit_compaction(snapshot, compaction, header, tx),
            Inbox::PushToast { text, tone, notice, tx } => {
                // The caller is told when the toast is published, not when it is queued: an earlier unacknowledged record holds it back.
                self.push_toast_with(&super::live_rows::polish_notice_text(&text), &tone, None, notice.as_ref(), vec![Effect::AfterPublish(tx)]);
            }
            Inbox::QuotaFacts { tx } => {
                let _ = tx.send(self.resume_check());
            }
            Inbox::WindowDemand { params, cancel, tx } => self.unit_job(units::UnitJob::Demand(Box::new(units::WindowAsk::new(params, cancel, tx)))),
            Inbox::TailReady { tx } => self.tail_ready(tx),
            Inbox::UpdateTurnEndChanges { patch, tx } => self.update_turn_end_changes(patch, tx),
            Inbox::QuotaCancelled { tx } => {
                self.quota_cancel_now();
                let (settlement, id) = (self.quota.settlement.clone(), self.id.as_str().to_owned());
                self.quota.call(async move {
                    if let Err(error) = settlement.cancel_resume(&id).await {
                        tracing::warn!("a quota resume was cancelled in memory but its entry was not removed: {error:?}");
                    }
                    let _ = tx.send(());
                });
            }
            Inbox::ReleaseHeadUnder { roots, tx } => {
                self.release_head_under(&roots);
                let _ = tx.send(());
            }
            Inbox::RestoreHeadUnder(root) => self.restore_head_under(&root),
            Inbox::QuotaResumeChanged => self.publish_quota_resume(),
            Inbox::QuotaResumeFire { generation, tx } => self.quota_fire(generation, tx),
            Inbox::Op { call, tx } => self.op_call(call, tx),
            Inbox::UpdateHeader { update, tx } => self.update_header(update, tx),
            Inbox::ProjectMove { target, projects, tx } => self.project_move(target, projects, tx),
            // Awaited by the run loop, which handles it before this match.
            Inbox::UpdateHeaderAwaiting { .. } => unreachable!("the run loop awaits it"),
            #[cfg(test)]
            Inbox::AskEnded => {
                self.cell.ask_marked.store(false, SeqCst);
                self.run_deferred_prune();
            }
            #[cfg(any(test, feature = "test-support"))]
            Inbox::IdleDue => self.on_idle_evict(),
            Inbox::IdleRelease(ack) => {
                self.idle_acks.push(ack);
                self.on_idle_evict();
            }
            Inbox::ColdRelease(ack) => {
                if self.cell.opened_for_use.load(SeqCst) {
                    let _ = ack.send(());
                } else {
                    self.cold_acks.push(ack);
                    self.on_idle_evict();
                }
            }
            Inbox::StoredPatch { req, tx, attempt } => self.stored_patch(req, tx, attempt),
            Inbox::Request { req, tx } => {
                let tx = match &req.op {
                    Some(op) => {
                        let digest = ops::replay_key(&req);
                        match self.ops.admit(op, &digest, tx) {
                            Admit::New(tx) => tx,
                            Admit::Handled => return,
                        }
                    }
                    None => tx,
                };
                if let Err((error, tx)) = self.mutation(req, tx) {
                    let _ = tx.send(Err(error));
                }
            }
        }
    }

    /// A message from the inbox. While a route move is pending, a header write waits behind it; a `thread/header/patch` that moves
    /// the route window becomes the next pending move.
    async fn take_inbox(&mut self, msg: Inbox) {
        if self.route_move.is_some() && writes_header(&msg) {
            self.route_queue.push_back(msg);
            return;
        }
        match msg {
            Inbox::UpdateHeaderAwaiting { update, tx } => self.update_header_awaiting(update, tx).await,
            Inbox::Request { req, tx } => match self.window_move_header(&req) {
                Some(header) => self.start_route_move(MoveApply::Request { req, tx }, header),
                None => self.on_inbox(Inbox::Request { req, tx }),
            },
            msg => self.on_inbox(msg),
        }
    }

    /// `pushAsyncAgentResponse` behind Node's card gates (`execution-delivery.mjs`): the completion's card, a new row or
    /// the last inbound agent card extended. The card is a record of its own from the moment it shows (a display record,
    /// amended when a later completion extends it), so it is one occurrence where it showed, live and reopened; the
    /// completion's queued copy names it, and the row its turn stores shows nothing beside it.
    fn completion_card(&mut self, content: &str, meta: &Value) {
        let Some(card) = self.cards.admit(content, meta) else { return };
        let shown = if card { self.store_card(content, meta) } else { None };
        // The listener queues this completion's model copy itself, with no row of its own
        // (`suppressDisplay`): its card (or the earlier one it would duplicate) stands for it.
        if let Some(execution) = meta.get("execution_id").and_then(Value::as_str).filter(|e| !e.is_empty()) {
            self.listened.insert(execution.to_owned(), shown);
        }
    }

    /// The card of a completion, stored as the completion itself (the row is built from it on every read): its id.
    fn store_card(&mut self, content: &str, meta: &Value) -> Option<String> {
        let previous = match self.projected.live.last() {
            Some(live) => Some(live.item.clone()),
            None => self.projected.window.back().map(|row| (*row.item).clone()),
        };
        let completion = super::transcript::Completion { content, meta };
        let id = new_id();
        let now = self.deps.clock.now_ms();
        let (row, extends) = super::transcript::agent_response_row(&completion, &id, previous.as_ref(), now)?;
        if !extends {
            self.show_stored(None, &id, super::transcript::stored_card(&completion, &id, now))?;
            return Some(id);
        }
        // The card extended is a record: an amend adds this completion to it, and the row in view is replaced where it stands.
        let id = row.get("id").and_then(Value::as_str)?.to_owned();
        let iid = text(&id, "itemId").ok()?;
        let mut card = super::transcript::row_item(row.clone(), &super::transcript::RowCtx { turn: None, message: None, counts_prompt: false, source: None });
        super::reads::mark_history_position(&mut card, &id, 0);
        let note =
            Note::new("item/completed", &ItemNotificationParams { thread_id: self.id.clone(), turn_id: TurnId::from(""), item: card.clone(), room_view: None });
        let body = super::transcript::stored_extension(&completion, now);
        let amend = Record::Amend(AmendRecord { iid, op: None, refs: Vec::new().try_into().expect("empty list fits"), body: Slot::Inline(body) });
        let entry = self.accept_record_entry(amend, Class::Normal, Display::None, Vec::new(), Vec::new());
        self.accept_view_after(Some(entry), Change::Card(card), vec![note], Vec::new());
        Some(id)
    }

    /// A row the transcript keeps that is no message of the conversation (a notice, a completion's card): a display
    /// record of its own, shown as it is stored, which a reopen reads back where it stands. Its outbox entry.
    fn show_stored(&mut self, turn: Option<&TurnId>, id: &str, row: Value) -> Option<u64> {
        self.show_stored_then(turn, id, row, Vec::new()).ok()
    }

    /// [`Self::show_stored`] with `effects` that run when the record is released; they are handed back when no record
    /// can be made of the row.
    fn show_stored_then(&mut self, turn: Option<&TurnId>, id: &str, row: Value, effects: Vec<Effect>) -> Result<u64, Vec<Effect>> {
        let Some((record, shown)) = Self::display_record(turn, id, row) else { return Err(effects) };
        Ok(self.accept_record_entry(Record::Item(record), Class::Normal, Display::Items(shown), Vec::new(), effects))
    }

    /// The card `key` of a visualize open a session working for this one drew in its panel. The header holds every card the
    /// thread keeps, the pending ones included, so a card told again is no second one: that telling is answered once what
    /// is stored before it, the first telling's record included, is durable.
    fn owner_open(&mut self, key: String, row: Value, stored: oneshot::Sender<Result<(), RunError>>) {
        if super::owner_opens::entry(&self.projected.header, &key).is_some() {
            self.outbox.push(None, Change::Barrier, Vec::new(), vec![Effect::ItemAck(stored)]);
            return;
        }
        // A row of a valid id always makes a record; `stored`, dropped otherwise, tells its waiter it was not stored.
        let Some([(meta, _), (row, shown)]) = self.owner_open_records(&key, row, 0) else { return };
        self.outbox.begin_unit(false);
        self.accept_record(meta, Class::Normal, Display::None, Vec::new(), Vec::new());
        self.accept_record(row, Class::Normal, shown, Vec::new(), vec![Effect::ItemAck(stored)]);
        self.outbox.end_unit();
    }

    /// The records of card `key`: its header entry, then its `generation`th row.
    fn owner_open_records(&self, key: &str, mut row: Value, generation: u64) -> Option<[(Record, Display); 2]> {
        let iid = super::owner_opens::row_id(key, generation);
        row["id"] = json!(iid);
        let change = super::owner_opens::kept(key, &row, self.acked_end, generation);
        let (record, shown) = Self::display_record(None, &iid, row)?;
        Some([(Record::Meta(MetaRecord { op: None, change: Slot::Inline(change) }), Display::None), (Record::Item(record), Display::Items(shown))])
    }

    /// What a rewind to `to` makes of the cards whose rows it takes (those written at or after it): a card whose turn the
    /// rewind keeps is shown again by a new row, one of a turn it takes (`cut` of the card's turn) leaves the header.
    pub(super) fn owner_opens_after_rewind(&self, to: u64, cut: &dyn Fn(Option<&str>) -> bool) -> Vec<(Record, Display)> {
        let mut gone = Vec::new();
        let mut records = Vec::new();
        for (key, entry) in super::owner_opens::entries(&self.projected.header) {
            if entry.since < to {
                continue;
            }
            if cut(entry.owner_turn()) {
                gone.push(key.to_owned());
            } else {
                records.extend(self.owner_open_records(key, entry.row.clone(), entry.generation + 1).into_iter().flatten());
            }
        }
        if !gone.is_empty() {
            let change = super::owner_opens::forgotten(gone);
            records.insert(0, (Record::Meta(MetaRecord { op: None, change: Slot::Inline(change) }), Display::None));
        }
        records
    }

    /// [`Self::owner_opens_after_rewind`], accepted after the rewind, with [`Self::skill_grants_after_rewind`].
    pub(super) fn reshow_owner_opens(&mut self, to: u64, cut: &dyn Fn(Option<&str>) -> bool) {
        let grants = self.skill_grants_after_rewind(cut);
        for (record, display) in grants.into_iter().map(|record| (record, Display::None)).chain(self.owner_opens_after_rewind(to, cut)) {
            self.accept_record(record, Class::Normal, display, Vec::new(), Vec::new());
        }
    }

    /// The record by which a rewind forgets the user's invocations of skills reserved for them made in the turns it takes
    /// (`cut`); `None` when it takes none of them.
    pub(super) fn skill_grants_after_rewind(&self, cut: &dyn Fn(Option<&str>) -> bool) -> Option<Record> {
        let change = super::skill_grants::after_rewind(&self.projected.header, cut)?;
        Some(Record::Meta(MetaRecord { op: None, change: Slot::Inline(change) }))
    }

    /// The turns a rewind to ordinal `to` takes of the rows in view: those shown and those not yet stored (a running turn's rows
    /// can be in only one of the two). Every cleanup of what those turns leave (the loop one of them opened, the user's invocations
    /// of skills, the cards of work they launched) goes by this one set.
    pub(super) fn turns_from(&self, to: u64) -> std::collections::HashSet<String> {
        self.projected
            .window
            .iter()
            .chain(&self.acked.window)
            .filter(|row| row.ordinal.is_none_or(|ordinal| ordinal >= to))
            .filter_map(|row| super::view::meta(&row.item).turn_id.as_ref().map(|turn| turn.as_str().to_owned()))
            .collect()
    }

    /// A turn's end, stored as a record of the turn ([`TurnEndForm::Display`]): the end row the transcript holds when
    /// the turn closes, which every reader shows from this record and from no message of the turn.
    fn store_end(&mut self, turn: &TurnId, row: serde_json::Map<String, Value>, effects: Vec<Effect>) -> Result<u64, Vec<Effect>> {
        let id = row.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
        self.show_stored_then(Some(turn), &id, Value::Object(row), effects)
    }

    fn display_record(turn: Option<&TurnId>, id: &str, row: Value) -> Option<(ItemRecord, Vec<Shown>)> {
        let record = ItemRecord {
            iid: text(id, "itemId").ok()?,
            turn: turn.map(|turn| text(turn.as_str(), "turnId")).transpose().ok()?,
            role: None,
            form: Form::Display,
            model: false,
            visible: true,
            archive: None,
            op: None,
            prompt: None,
            refs: Vec::new().try_into().expect("empty list fits"),
            body: Slot::Inline(row),
        };
        let Slot::Inline(body) = &record.body else { return None };
        let shown = super::transcript::display_item(&record, body).map(Shown::Item).into_iter().collect();
        Some((record, shown))
    }

    /// A notice the user reads in the transcript (`pushNotice(text, tone, {transcript: true})`): `{kind: 'notice', id,
    /// text, tone}`, stored, of `turn` when a turn says it; `text` is already polished. Its row's id.
    fn notice(&mut self, turn: Option<&TurnId>, text: &str, tone: &str) -> Option<String> {
        self.notice_with(turn, text, tone, None)
    }

    /// A coded transcript notice storing `code`, `params`, and optional raw `detail` beside the English fallback `text`.
    pub(super) fn notice_coded(&mut self, turn: Option<&TurnId>, text: &str, tone: &str, notice: mixdog_agent::env::NoticePayload) -> Option<String> {
        self.notice_with(turn, text, tone, Some(&notice))
    }

    fn notice_with(&mut self, turn: Option<&TurnId>, text: &str, tone: &str, notice: Option<&mixdog_agent::env::NoticePayload>) -> Option<String> {
        let id = new_id();
        let mut row = json!({ "kind": "notice", "id": id, "text": text, "tone": tone });
        if let Some(notice) = notice {
            if !notice.code.is_empty() {
                row["code"] = json!(notice.code);
            }
            if !notice.params.is_empty() {
                row["params"] = json!(notice.params);
            }
            if let Some(detail) = notice.detail.as_deref().filter(|s| !s.trim().is_empty()) {
                row["detail"] = json!(detail);
            }
        }
        self.show_stored(turn, &id, row)?;
        Some(id)
    }

    /// Whether a card stands for the completion's row `body`: the row then shows nothing. The row names the card for as
    /// long as its record is in the history ([`Self::with_facts`]).
    fn card_stands(&self, body: &Value) -> bool {
        body.pointer(CARD_ID).is_some_and(Value::is_string)
    }

    #[allow(clippy::too_many_arguments)]
    fn task_notification(
        &mut self,
        surface: &str,
        task_id: String,
        status: String,
        text: String,
        origin: Option<&'static str>,
        hop: u32,
        live: bool,
        durable: Option<oneshot::Sender<Result<(), RunError>>>,
        hold: Option<mixdog_core_api::work_provenance::WorkLease>,
    ) {
        // The listener's card for this completion is this notification's to use, whether or not it queues anything.
        let listened = self.listened.remove(&task_id);
        // A closing or closed owner never queues a completion (`notification-bus.mjs` `notifySessionCompletion`: `if
        // (!open) return handled`): the close cancels the session's shells, and their completions must not enqueue
        // model work for it.
        if origin.is_none()
            && (self.deleting || self.tombstoned || self.cell.closed.load(SeqCst) || self.acked.header.get("closed") == Some(&Value::Bool(true)))
        {
            if let Some(durable) = durable {
                let _ = durable.send(Err(RunError::NotApplied));
            }
            return;
        }
        let now = self.deps.clock.now_ms();
        let built = match origin {
            None => completions::entry(surface, &task_id, &status, &text, now, hop),
            Some(_) => completions::channel_entry(&text, now).map(|entry| (new_id(), entry)),
        };
        let Some((qid, mut entry)) = built else {
            if let Some(durable) = durable {
                let _ = durable.send(Err(RunError::NotApplied));
            }
            return;
        };
        let acks = |durable: Option<oneshot::Sender<Result<(), RunError>>>| durable.map(Effect::ItemAck).into_iter().collect::<Vec<_>>();
        // Queued by the listener that showed it (`execution-delivery.mjs` `suppressDisplay`).
        if let Some(card) = listened {
            entry["suppressDisplay"] = Value::Bool(true);
            if let Some(card) = card {
                entry["cardId"] = Value::String(card);
            }
        }
        // A receipt can be projected by a result released unsaved. A durable marker must
        // follow that result: unlike a view barrier it cannot pass held records, and its
        // MarkAck fails rather than reporting an unsaved receipt as consumed.
        if mixdog_store::completion_receipts::contains(&self.projected.header, &qid) {
            if let Some(durable) = durable {
                let marker = Record::Meta(MetaRecord { op: None, change: Slot::Inline(HeaderChange::default()) });
                self.accept_record(marker, Class::Control, Display::None, Vec::new(), vec![Effect::MarkAck(durable)]);
            }
            return;
        }
        // A completion a user Stop froze is consumed whatever its record's save did: delivered again, it is never queued. Its
        // owner hears no consumption this process could not save.
        if self.stops.latched_identity(&mixdog_store::work_stops::queued(&qid)).is_some()
            || (origin.is_none() && self.completion_suppressed_by_provenance((!task_id.is_empty()).then_some(task_id.as_str()), Some(&qid)))
        {
            if let Some(durable) = durable {
                let _ = durable.send(Err(RunError::NotApplied));
            }
            return;
        }
        // The entry keeps the report's hold while it runs unasked ([`Self::keep_queue_holds`]).
        if let Some(hold) = hold {
            self.queue_holds.entry(qid.clone()).or_default().push(hold);
            self.loop_check = true;
        }
        // The same completion queued twice is one entry; its waiter follows that enqueue.
        if self.projected.queue.iter().any(|q| q.qid == qid) {
            if durable.is_some() {
                self.outbox.push(None, Change::Barrier, Vec::new(), acks(durable));
            }
            return;
        }
        let mut effects = Vec::new();
        if live && origin.is_none() && self.run.is_some() {
            let wake_task_id = mixdog_js::js_trim(&task_id);
            let wake_task_id = (!wake_task_id.is_empty()).then(|| wake_task_id.to_owned());
            effects.push(Effect::WakeNotification { qid: qid.clone(), task_id: wake_task_id });
        }
        effects.extend(acks(durable));
        let record = Record::Queue(QueueRecord { qid: id(&qid), action: QueueAction::Enqueue, reason: None, op: None, entry: Some(Slot::Inline(entry)) });
        self.accept_record(record, Class::Normal, Display::None, Vec::new(), effects);
        // A running turn takes the completion where it next takes its queue; once durable, a deliverable completion
        // ends its passive waits so it reaches the turn now.
        if live && self.run.is_none() {
            self.start_next_queued();
        }
    }

    // ───────────── runs ─────────────

    /// The run's input row and `run{started}` (appended after it, so it is durable only after
    /// its input, FORMAT.md §5.2), then the run task.
    fn start_run(&mut self, input: TurnInput, originals_missing: u32, op_ref: Option<OpRef>, reply: Option<Effect>, prompt: Option<String>, typed: bool) {
        let mut body = self.deps.transcript.user_message(&input, originals_missing);
        if typed {
            pending::record_typed(&mut body);
        }
        // A direct start's identity is allocated here, at its admission, not when its input row is read.
        let submissions = submission_id(&input).map(str::to_owned).into_iter().collect();
        let work = self.work_of(new_id(), Vec::new(), submissions, &input, false);
        self.start_run_with(DeferredStart { input, body, op_ref, reply, prompt, wake: false, retried: false, work });
    }

    /// `awaitPreviousTurnDurable` (`ask-turn-open.mjs:41`), which every ask passes: the previous turn's records
    /// (through its `turnCoverage`) have not all landed, or the crashed runs are still being finalized.
    fn turn_unsettled(&self) -> bool {
        self.outbox.has_unsaved() || self.recovering || self.coverage.is_some_and(|id| self.outbox.contains(id))
    }

    /// The scheduled compaction runs (`afterCompaction`): what holds an ask back as a queued prompt.
    fn compaction_held(&self) -> bool {
        self.after_compaction.is_some()
    }

    /// A compaction owns the session (`commandBusy`): one runs that is not given up ([`Self::given_up`]).
    fn compacting(&self) -> bool {
        self.compactions as usize > self.given_up.len()
    }

    /// A closed session or a worker whose tombstone blocks work (`blocks_work`) cannot auto-wake
    /// on a completion notification; a revived worker carrying an older tombstone can still wake.
    fn header_terminal_for_wake(header: &Header) -> bool {
        header.get("closed") == Some(&Value::Bool(true))
            || header.get("status").and_then(Value::as_str).is_some_and(|status| status.eq_ignore_ascii_case("closed"))
            || header.get("worker").and_then(Value::as_object).is_some_and(|worker| {
                worker.get("tombstone").and_then(Value::as_object).is_some_and(|tombstone| super::agent_registry::rows::blocks_work(worker, Some(tombstone)))
            })
    }

    /// Whether a completion may wake this idle thread: the session is not closing or terminal,
    /// `autoWakeCompletions` is not off (`infrastructure.mjs:154`, default on at
    /// `runtime-core.mjs:31`), and its last turn did not stop on provider quota: a wake would fail
    /// the same way, so the completion waits for that turn's retry or the user's next message.
    fn completion_wake(&self) -> bool {
        !self.cell.closed.load(SeqCst)
            && !Self::header_terminal_for_wake(&self.acked.header)
            && self.acked.header.get(super::session_options::AUTO_WAKE_COMPLETIONS) != Some(&Value::Bool(false))
            && !self.quota_stopped()
    }

    /// [`Self::start_run`] over an input row already built. `wake`: a completion wake, which
    /// continues the turn that launched the worker (`ask('', {continueTurn: true})`).
    fn start_run_with(&mut self, start: DeferredStart) {
        let DeferredStart { input, mut body, op_ref, reply, prompt, wake, retried: _, work } = start;
        // A turn ran: the thread keeps `idleEvictMs` from here on (`arm_idle_evict`).
        self.only_read = false;
        if !work.qids.is_empty() {
            self.restored_queue = false;
        }
        // Work a user Stop froze never runs, whichever stage resumes it (a deferred start released, a provenance read back): it
        // finishes its disposition instead.
        if let Some(sid) = self.stop_or_latched(&work) {
            return self.finish_stopped_start(work, reply, &sid);
        }
        // Queued work whose entries left the queue while deferred (e.g. deleted or handed back to the composer) never starts.
        if !work.qids.is_empty() && work.qids.iter().all(|qid| !self.projected.queue.iter().any(|q| q.qid == *qid)) {
            self.submitter = None;
            self.retry_provenance = None;
            self.retry_prior = None;
            self.retry_hidden = false;
            self.refuse_start(reply, &coded("session", TURN_STOPPED, "The queued entry left the queue before the turn started."));
            self.start_next_queued();
            return;
        }
        // A guess of the next message is of the conversation this turn moves on from.
        let (cancel_side, stale_waiters) = self.side_asks.turn_starts();
        if cancel_side {
            self.deps.side.cancel(&self.id);
        }
        for (op, tx) in stale_waiters {
            self.effect_done(Effect::Reply { op, tx: Some(tx), value: json!({ "text": "" }) });
        }
        if self.admitted_pick.as_ref().is_none_or(|(id, _)| id != &work.id) {
            self.admitted_pick = Some((work.id.clone(), self.acked.header.get("pendingRoute").cloned()));
        }
        // A kickoff (a runtime's own turn) reaches the model only: no user bubble (`submission.mjs:17-20`, `suppressDisplay`), however
        // it starts (a submit, or a Stop's requeue drained from the queue).
        if input.options.as_ref().and_then(|options| options.kickoff) == Some(true) {
            self.retry_hidden = true;
        }
        // Every turn waits here for the previous turn to land: records a failed barrier left unsaved are written again
        // first (the fresh save), and the turn starts once they land and is refused if they do not.
        if self.starts_gated() {
            #[cfg(any(test, feature = "test-support"))]
            self.ledger(format!("run:deferred:{}", work.id));
            self.promote_resumed_tools();
            let unsaved = self.outbox.has_unsaved();
            self.retry_due = unsaved;
            self.deferred_start = Some(DeferredStart { input, body, op_ref, reply, prompt, wake, retried: unsaved, work });
            return;
        }
        // Compact before a held Desktop pick takes effect, using the still-seated route.
        // Reuse the scheduled-compaction gate, so no other turn or second idle clear can
        // start on the old route while the summary is in flight.
        let cleared = std::mem::take(&mut self.idle_cleared);
        let pre_switch_compacted = self.pre_switch_compacted.as_ref() == Some(&work.id);
        use turn_ops::RouteSwitchCompaction;
        let pick = self.admitted_pick.as_ref().and_then(|(_, pick)| pick.as_ref());
        let switch = if cleared || pre_switch_compacted { RouteSwitchCompaction::NotNeeded } else { self.route_switch_compaction(pick) };
        if switch == RouteSwitchCompaction::Compact {
            self.pre_switch_compacted = Some(work.id.clone());
            self.deferred_start = Some(DeferredStart { input, body, op_ref, reply, prompt, wake, retried: false, work });
            self.run_scheduled_compaction(false);
            return;
        }
        // An idle clear here would still ask on the quota-blocked route the pick is escaping.
        if !cleared
            && !pre_switch_compacted
            && switch != RouteSwitchCompaction::QuotaBlocked
            && let Some(gate) = self.idle_gate(&input, wake)
        {
            self.deferred_start = Some(DeferredStart { input, body, op_ref, reply, prompt, wake, retried: false, work });
            self.check_idle_clear(gate);
            return;
        }
        if self.retry_provenance.is_none()
            && let Some(options) = input.options.as_ref()
            && (options.retry_failed_turn == Some(true) || options.retry_turn_id.is_some())
        {
            let retry_turn_id = options.retry_turn_id.clone().filter(|id| !id.is_empty());
            self.read_retry_provenance(DeferredStart { input, body, op_ref, reply, prompt, wake, retried: false, work }, retry_turn_id);
            return;
        }
        // A worker's turn (`SessionTurns`): its input row carries the handoff content and the
        // submission it answers, as `askSession` stamps them (`askTurns.started` submissionIds).
        let agent = self.claim_agent(wake, work.submissions.first().map_or("", String::as_str), &mut body);
        // A routine fire's queued turn (`routine-home-turn.mjs`): its input row carries the
        // fire's content, the submission and the marker row's trigger; it starts "committed".
        let routine = self.claim_routine(wake, &input, &mut body);
        // `stampTurnHop(session, transcriptMeta)` (`ask-turn-execute.mjs:171`): the turn takes the
        // hop and bot chain of the submission that starts it; a wake carries none.
        self.cell.turn_chain.stamp(body.pointer("/meta/transcript"));
        // The input row's facts read the prompt-attachment store first; no other turn starts
        // meanwhile.
        self.pre_switch_compacted = None;
        let admitted_pick = self.admitted_pick.take().and_then(|(_, pick)| pick);
        self.starting = true;
        self.undo_start_seq += 1;
        self.starting_wake = wake;
        #[cfg(any(test, feature = "test-support"))]
        self.cell.start_fence("read");
        self.runs_begun += 1;
        self.pending_work = Some(work.clone());
        self.with_facts(body, move |read| match read {
            Ok((body, facts)) => {
                JobDone::InputFacts(Box::new(InputStart { work, admitted_pick, input, body, facts, op_ref, reply, prompt, wake, agent, routine }))
            }
            Err(error) => JobDone::InputUnread { reply, error },
        });
    }

    fn read_retry_provenance(&mut self, start: DeferredStart, retry_turn_id: Option<String>) {
        let DeferredStart { input, mut body, op_ref, reply, prompt, wake, retried: _, work } = start;
        let context = ModelContext {
            store: self.deps.store.clone(),
            sensitive: self.deps.sensitive.clone(),
            lanes: self.deps.lanes,
            thread: self.id.clone(),
            input: mixdog_core_api::ids::ItemId::from(String::new()),
        };
        let jobs = self.jobs_tx.clone();
        self.starting = true;
        self.undo_start_seq += 1;
        self.starting_wake = wake;
        self.pending_work = Some(work.clone());
        tokio::spawn(async move {
            let messages: Vec<Value> = context.read().await.map(|rows| rows.into_iter().map(|(_, m)| m).collect()).unwrap_or_default();
            let provenance = super::quota_lane::failed_provenance(&messages, retry_turn_id.as_deref());
            let prior = super::quota_lane::retained_retry_input(&messages)
                .filter(|retained| Some(retained.message_id.as_str()) == retry_turn_id.as_deref())
                .map(|retained| retained.prior());
            if retry_turn_id.is_none()
                && let Some(trigger) = super::failed_prompt::repeated_routine_trigger(&messages, &body["content"])
            {
                body["meta"]["transcript"]["routineTrigger"] = trigger;
            }
            let _ = jobs.send(JobDone::RetryProvenance(Box::new(RetryWait { input, body, op_ref, reply, prompt, wake, provenance, prior, work })));
        });
    }

    /// A worker turn of submission `submission` waits to start, and it is a wake ([`TurnKind::Wake`]).
    fn waiting_wake(&self, submission: Option<&str>) -> bool {
        let waiting = self.cell.agent_starts.lock().unwrap_or_else(|p| p.into_inner());
        submission.and_then(|submission| waiting.get(submission)).is_some_and(|start| start.turn.kind == TurnKind::Wake)
    }

    /// The worker turn of `submission` this run is: a completion wake takes a worker's wake start, whose input row is the
    /// completions; any other run takes any other start, whose content is its input row's.
    fn claim_agent(&self, wake: bool, submission: &str, body: &mut Value) -> Option<super::control::AgentStart> {
        let agent = {
            let mut waiting = self.cell.agent_starts.lock().unwrap_or_else(|p| p.into_inner());
            match waiting.get(submission) {
                Some(start) if (start.turn.kind == TurnKind::Wake) == wake => waiting.remove(submission),
                _ => None,
            }
        }?;
        if !wake {
            body["content"] = agent.content.clone();
        }
        let submission = &agent.turn.hooks.submission_id;
        if !submission.is_empty() {
            body["meta"]["transcript"]["submissionIds"] = json!([submission]);
        }
        Some(agent)
    }

    fn claim_routine(&self, wake: bool, input: &TurnInput, body: &mut Value) -> Option<super::control::RoutineStart> {
        if wake {
            return None;
        }
        let submission = input.options.as_ref().and_then(|options| options.client_submission_id.clone()).unwrap_or_default();
        let routine = self.cell.routine_starts.lock().unwrap_or_else(|p| p.into_inner()).remove(&submission)?;
        body["content"] = routine.content.clone();
        body["meta"]["transcript"]["submissionIds"] = json!([submission]);
        if let Some(trigger) = &routine.trigger {
            body["meta"]["transcript"]["routineTrigger"] = trigger.clone();
        }
        for (key, value) in &routine.meta {
            body["meta"]["transcript"][key] = value.clone();
        }
        if let Some(sender) = routine.sender {
            body["meta"]["transcript"]["sender"] = json!(sender);
        }
        if let Some(agent) = &routine.from_agent {
            body["meta"]["transcript"]["fromAgent"] = json!(agent);
        }
        if let Some(hop) = routine.hop {
            body["meta"]["transcript"]["hop"] = json!(hop);
        }
        if !routine.bot_chain.is_empty() {
            body["meta"]["transcript"]["botChain"] = json!(routine.bot_chain);
        }
        if let Some(room_row) = &routine.room_row {
            body["meta"]["transcript"]["roomRow"] = json!(room_row);
        }
        Some(routine)
    }

    /// A turn that does not start: its waiter hears why (never a dropped reply), and the sends that joined it hear the drop.
    /// The start's end is a busy change (`updateEntryBusy`'s `onBusyChange`): the idle clock starts over.
    fn refuse_start(&mut self, reply: Option<Effect>, error: &CoreError) {
        if let Some(Effect::Reply { op, tx, .. }) = reply {
            if let Some(op) = &op {
                self.ops.failed(op, error);
            }
            if let Some(tx) = tx {
                let _ = tx.send(Err(error.clone()));
            }
        }
        self.try_unload();
    }

    fn stamp_input_meta(&self, body: &mut Value, input: &TurnInput, submitter: Option<&Submitter>) {
        let route = super::live_end::route_meta(
            self.acked.header.get("provider").and_then(Value::as_str).unwrap_or_default(),
            self.acked.header.get("model").and_then(Value::as_str).unwrap_or_default(),
        );
        let workflow = self.acked.header.get("workflow");
        let route_agent = ["name", "id"]
            .into_iter()
            .find_map(|key| workflow.and_then(|w| w.get(key)).and_then(Value::as_str).filter(|name| !name.is_empty()))
            .map(|name| mixdog_js::js_trim(name).to_owned())
            .unwrap_or_default();
        if let Some(meta) = body.pointer_mut("/meta/transcript").and_then(Value::as_object_mut) {
            meta.entry("at").or_insert_with(|| json!(self.deps.clock.now_ms()));
            if let Some(submission) = submission_id(input) {
                meta.entry("clientSubmissionId").or_insert_with(|| json!(submission));
            }
            if let Some(submitter) = submitter.filter(|submitter| !submitter.device.is_empty()) {
                meta.entry("device").or_insert_with(|| json!(submitter.device));
            }
            meta.entry("attemptId").or_insert_with(|| json!(new_id()));
            for (key, value) in route {
                meta.entry(key).or_insert(value);
            }
            if !route_agent.is_empty() {
                meta.entry("agent").or_insert_with(|| json!(route_agent));
            }
            persisted_user_order(meta);
        }
    }

    fn mint_transcript_epoch(&mut self) {
        let named = self.projected.header.get("transcriptEpoch").and_then(Value::as_str).is_some();
        if !named || self.transcript_rewritten {
            self.transcript_rewritten = false;
            let mut set = serde_json::Map::new();
            set.insert("transcriptEpoch".into(), json!(new_id()));
            let meta = Record::Meta(MetaRecord { op: None, change: Slot::Inline(HeaderChange { set, ..Default::default() }) });
            self.accept_record(meta, Class::Normal, Display::None, Vec::new(), Vec::new());
        }
    }

    fn record_goal_reminder(&mut self, shown: Option<Goal>) -> Option<super::goal_reminder::GoalReminder> {
        let (goal_reminder, change) = super::goal_reminder::snapshot(
            &self.projected.header,
            shown,
            &mixdog_core_ports::ports::todo_list::list_of(&self.projected.header),
            self.deps.clock.now_ms(),
        );
        if !change.set.is_empty() || !change.unset.is_empty() {
            let meta = Record::Meta(MetaRecord { op: None, change: Slot::Inline(change) });
            self.accept_record(meta, Class::Normal, Display::None, Vec::new(), Vec::new());
        }
        goal_reminder
    }

    fn stamp_retry(&mut self, body: &mut Value) {
        if let Some(Some(provenance)) = self.retry_provenance.take() {
            body["meta"]["provenance"] = provenance;
        }
        if let Some(prior) = self.retry_prior.take() {
            body["meta"]["transcript"]["messageId"] = json!(prior.message_id);
            body["meta"]["transcript"]["previousCompletions"] = Value::Array(prior.completions);
            for (key, value) in prior.reminders {
                body["meta"][key.as_str()] = value;
            }
            if prior.typed {
                pending::record_typed(body);
            }
        }
    }

    /// The route a turn admitted with `pick` runs on: the pick, as the turn's start switches the session to it
    /// (`apply_admitted`), else the session's own.
    fn admitted_route(&self, pick: Option<&Value>) -> serde_json::Map<String, Value> {
        use mixdog_agent::agent_tool::flow::seams::pick_route;
        use mixdog_agent::agent_tool::flow::seams::shown_route;
        pick.and_then(pick_route).unwrap_or_else(|| shown_route(&self.acked.header, Some(None)))
    }

    fn announce_turn_start(&mut self, turn: &TurnId, input_body: &Value, prompt: Option<String>, admitted_pick: Option<&Value>) {
        if let Some(run) = self.run.as_mut() {
            let body = run.journal.open(run.loop_started_at);
            let rid = run.turn.as_str().to_owned();
            self.draft_push(super::turn_draft::DraftWrite::Append { rid, body }, None);
        }
        let submission_ids: Vec<String> = input_body
            .pointer("/meta/transcript/submissionIds")
            .and_then(Value::as_array)
            .map(|ids| ids.iter().filter_map(Value::as_str).filter(|id| !id.is_empty()).map(str::to_owned).collect())
            .unwrap_or_default();
        let route = self.admitted_route(admitted_pick);
        let start = TurnStart { turn_id: turn.as_str().to_owned(), started_at_ms: self.deps.clock.now_ms(), submission_ids, route };
        for listener in self.cell.turn_listeners() {
            listener.turn_started(start.clone());
        }
        if let Some(prompt) = prompt {
            self.persist_prompt(prompt);
        }
    }

    /// [`Self::start_run_with`] once the input row's facts are read.
    fn start_run_read(&mut self, start: InputStart, shown: Option<Goal>) {
        self.starting = false;
        // The turn takes what completions are queued at its boundaries; one left when it ends is handed on again.
        self.cell.wake_handoff.store(0, SeqCst);
        let submitter = self.submitter.take();
        // A delete closed the thread meanwhile: the turn never starts, and its waiter hears so.
        if self.deleting {
            self.pending_work = None;
            self.wake_undo_idle_waiters();
            self.refuse_start(start.reply, &CoreError::ThreadClosing { thread_id: self.id.clone() });
            return;
        }
        // An undo claimed the thread while this turn was `starting`: abort it cleanly and wake the undo.
        if self.pending_undo_blocking() || self.undo_abort_starting {
            self.undo_abort_starting = false;
            self.pending_work = None;
            self.retry_provenance = None;
            self.retry_prior = None;
            self.retry_hidden = false;
            self.wake_undo_idle_waiters();
            self.refuse_start(start.reply, &coded("session", TURN_STOPPED, "Cancelled by undo."));
            return;
        }
        // A Stop froze this start while its row was read: the late read finishes the cancellation and never runs the model.
        if let Some(sid) = self.stop_or_latched(&start.work) {
            self.pending_work = None;
            self.wake_undo_idle_waiters();
            return self.finish_stopped_start(start.work, start.reply, &sid);
        }
        // Queued work whose entries left the queue while its row was read (e.g. deleted or handed back) never starts.
        if !start.work.qids.is_empty() && start.work.qids.iter().all(|qid| !self.projected.queue.iter().any(|q| q.qid == *qid)) {
            self.pending_work = None;
            self.retry_provenance = None;
            self.retry_prior = None;
            self.retry_hidden = false;
            self.wake_undo_idle_waiters();
            self.refuse_start(start.reply, &coded("session", TURN_STOPPED, "The queued entry left the queue before the turn started."));
            self.start_next_queued();
            return;
        }
        // Honour `starts_gated()` if a non-undo gate (clear, compaction, move, prune, unsaved barrier) opened while reading facts.
        if self.starts_gated() {
            let InputStart { work, admitted_pick, input, body, op_ref, reply, prompt, wake, agent, routine, .. } = start;
            if let Some(agent) = agent {
                let sub = agent.turn.hooks.submission_id.clone();
                self.cell.agent_starts.lock().unwrap_or_else(|p| p.into_inner()).insert(sub, agent);
            }
            if let Some(routine) = routine
                && let Some(sub) = input.options.as_ref().and_then(|o| o.client_submission_id.clone())
            {
                self.cell.routine_starts.lock().unwrap_or_else(|p| p.into_inner()).insert(sub, routine);
            }
            if admitted_pick.is_some() {
                self.admitted_pick = Some((work.id.clone(), admitted_pick));
            }
            self.submitter = submitter;
            self.pending_work = None;
            let unsaved = self.outbox.has_unsaved();
            self.retry_due = unsaved;
            self.deferred_start = Some(DeferredStart { input, body, op_ref, reply, prompt, wake, retried: unsaved, work });
            self.wake_undo_idle_waiters();
            return;
        }
        #[cfg(any(test, feature = "test-support"))]
        self.cell.start_fence("check");
        // The start gate (`StopLatches`): the run's work is registered as running under the lock a latch from outside the actor
        // takes, so a latch either came first (the start is refused here and never runs) or sees this run and aborts it through
        // the run's own cancel, created here and handed to the run below. Nothing between this point and the spawn yields.
        let turn = TurnId::from(new_id());
        let token = CancellationToken::new();
        let cancel = mixdog_agent::cancel::Cancel::from_token_with_parent_tools(&token, self.cell.parent_tools_snapshot());
        if !self.cell.stop_latches.begin(&self.id, &turn, &start.work.identities(), &cancel) {
            let sid = self.stop_or_latched(&start.work).expect("a latched start is frozen");
            return self.finish_stopped_start(start.work, start.reply, &sid);
        }
        #[cfg(any(test, feature = "test-support"))]
        self.cell.start_fence("gate");
        let InputStart { work, admitted_pick, input, mut body, facts, op_ref, reply, prompt, wake, agent, routine } = start;
        // Any new non-retry turn (user, agent/internal, wake, or a manually resumed Goal step)
        // supersedes a quota-stopped turn; retries finish their own resume entry via `finish_resume`.
        let is_retry = input.options.as_ref().is_some_and(|options| options.retry_failed_turn == Some(true) || options.retry_turn_id.is_some());
        if !is_retry {
            self.supersede_quota_resume();
        }
        let goal_reminder = self.record_goal_reminder(shown);
        // `bumpUsageMetricsTurnId` (`whileTurnDispatched`): the turn's usage counts under a new id.
        self.usage_incremental = false;
        let mut op_ref = op_ref;
        let value = json!({ "kind": "started", "turnId": turn });
        if let Some(op) = &mut op_ref {
            op.result = Json::try_from(value.clone()).ok();
        }
        let input_iid = mixdog_core_api::ids::ItemId::from(new_id());
        // Every turn (including a completion wake) gets its own distinct checkpoint so every
        // `turndone` independently seals and fixes its own change card. A start that names a
        // submission id uses it; any other turn (including a wake) uses its input item id.
        // Wake turns do not pre-stamp `meta.transcript.checkpointId` before `review.start`, so a
        // wake blocked before its review begins leaves no orphan `checkpointId` on its end row.
        let checkpoint = super::window::derive_turn_checkpoint_id(submission_id(&input), input_iid.as_str()).unwrap_or("");
        if !wake
            && !checkpoint.is_empty()
            && let Some(meta) = body.pointer_mut("/meta/transcript").and_then(Value::as_object_mut)
        {
            meta.insert("checkpointId".into(), Value::String(checkpoint.to_owned()));
        }
        self.stamp_input_meta(&mut body, &input, submitter.as_ref());
        self.sync_turn_chain();
        self.mint_transcript_epoch();
        let review = super::turn_snapshot::TurnSnapshot::new(self.deps.turn_review.clone(), self.id.as_str(), checkpoint);
        self.stamp_retry(&mut body);
        let input_body = body.clone();
        let hidden = std::mem::take(&mut self.retry_hidden);
        let prompt = if hidden { None } else { prompt };
        let answer = match reply {
            Some(Effect::Reply { op, tx, .. }) => Some(Effect::Reply { op, tx, value }),
            _ => None,
        };
        let (row_effects, answer): (Vec<Effect>, _) = if hidden { (answer.into_iter().collect(), None) } else { (Vec::new(), answer) };
        let input_display = if hidden { Display::None } else { self.row_display(Some("user"), &input_body) };
        let mut input_row = input_row((&input_iid, &turn), op_ref, body, facts, &input, submitter.is_some(), hidden);
        input_row.visible &= !self.card_stands(&input_body);
        let last_model = Some(input_row.clone());
        // `applyTurnContextMeta`: the turn starts with the window figures the live provider's rows give the model now.
        let window = self.deps.route_change.turn_window(&self.projected.header);
        if !window.set.is_empty() || !window.unset.is_empty() {
            self.accept_header(Some(window));
        }
        // The input row and the turn's start are one unit, so one revision shows both (`drain.mjs` `presentBatch` then `runTurn`'s
        // `set({ busy, spinner })`, one flush): a client never holds the accepted prompt's row with the session idle. The start
        // shows once durable (its waiter hears a failure), so the row shows with it, and a refused start withdraws both.
        self.outbox.begin_unit(false);
        // The turn stores its end as a record of its own, and is marked so before a row of it is projected.
        self.starting_end = Some((turn.clone(), TurnEndForm::Display));
        // Dequeue queued work (drained user prompts and completion wakes) in the same atomic outbox unit as its
        // input row and start record, so a crash or failed write leaves it queued instead of dropping it.
        for qid in &work.qids {
            if self.projected.queue.iter().any(|q| q.qid == *qid) {
                self.accept_record(dequeue(qid), Class::Control, Display::None, Vec::new(), Vec::new());
            }
        }
        self.accept_record(Record::Item(input_row), Class::Normal, input_display, Vec::new(), row_effects);
        // `startUsageMetricsTurn` goes out with the turn's first save (the user message's), not the debounce: a process
        // killed before that save keeps neither.
        self.accept_header(super::usage_books::turn_started(&self.projected.header));
        let started = Record::Run(RunRecord {
            rid: id(turn.as_str()),
            phase: RunPhase::Started,
            attribution: None,
            attempt: None,
            end: Some(TurnEndForm::Display),
            at: Some(self.deps.clock.now_ms()),
            op: None,
            detail: None,
        });
        let mut effects = vec![Effect::InputDurable];
        effects.extend(answer);
        let (input_tx, input_rx) = watch::channel(InputState::Pending);
        // A registration for the turn's life, not a job in flight.
        let jobs = self.jobs_tx.downgrade();
        let marks = self.deps.sensitive.on_marked(
            &self.id,
            Box::new(move || {
                if let Some(jobs) = jobs.upgrade() {
                    let _ = jobs.send(JobDone::SensitiveMarked);
                }
            }),
        );
        let caller_watchdog = agent.as_ref().is_some_and(|start| start.turn.caller_watchdog);
        let (agent_turn, agent) = match agent {
            Some(start) => (Some(start.turn.clone()), Some((start.turn.hooks.on_terminal_result.clone(), start.done))),
            None => (None, None),
        };
        let notice = super::prompt_notice::CarriedNotice::default();
        let mut skill_selection = None;
        let agent = match routine {
            Some(routine) => {
                skill_selection = routine.skill_selection;
                (routine.on_start)();
                Some((None, routine.done))
            }
            None => agent,
        };
        let unattended = (agent.is_some() && !caller_watchdog) || super::goal_lane::automatic(&input_body);
        let prompt_state = prompt_state(&input, submitter.as_ref(), wake);
        // The run is the busy session's running work, which a confirmed stop's abort cancels.
        let core_abort = self.hold_core().run(&token);
        let shown = Arc::new(watch::channel(false).0);
        #[cfg(any(test, feature = "test-support"))]
        self.ledger(format!("run:admitted:{}", work.id));
        self.reset_wake_state();
        self.agent_idle_at = None;
        let started_at = self.deps.clock.now_ms();
        let opening = self.turn_loop.is_none();
        let loop_started_at = self.join_loop(&turn, started_at);
        self.run = Some(RunSlot {
            journal: Default::default(),
            prompt: prompt_state.clone(),
            turn: turn.clone(),
            work,
            injected: Vec::new(),
            stop: None,
            interrupt_end: None,
            provider: self.acked.header.get("provider").and_then(Value::as_str).unwrap_or_default().to_owned(),
            route_meta: super::live_end::route_meta(
                self.acked.header.get("provider").and_then(Value::as_str).unwrap_or_default(),
                self.acked.header.get("model").and_then(Value::as_str).unwrap_or_default(),
            ),
            input_item: input_iid.clone(),
            automatic: super::goal_lane::automatic(&input_body),
            wake,
            hidden,
            tool_calls: 0,
            cancel: cancel.clone(),
            token: token.clone(),
            input: input_tx,
            start_failed: false,
            goal_reminder: goal_reminder.as_ref().map(|reminder| reminder.revision),
            notice: notice.clone(),
            agent,
            joined: Vec::new(),
            _marks: marks,
            last_model,
            typed_input: None,
            started_at,
            loop_started_at,
            transcript: input_body.pointer("/meta/transcript").cloned().unwrap_or(Value::Null),
            review: review.clone(),
            live: Default::default(),
            verb: super::live_end::done_verb(self.turns_closed),
            live_call: Default::default(),
            tokens_at_start: self.stats.tokens(),
            shown: shown.clone(),
            _core_abort: core_abort,
        });
        self.sync_wake_pending();
        // `onGoalTurnStarted`: the turn takes the Goal's open clock segment.
        let (goals, thread) = (self.deps.goals.clone(), self.id.clone());
        self.goal_call(Box::pin(async move { JobDone::GoalSeen(goals.turn_started(&thread).await.ok()) }));
        // `heavyRuntimeWarmupArm()` (`turn-open.mjs:22`): the runtime's first turn arms the warm;
        // `setActiveTurnCount(+1)` wakes the parked warmups.
        self.turn_prewarm_armed = !std::mem::replace(&mut self.first_turn_prewarm_done, true);
        self.deps.code_graph_prewarm.wake();
        // A worker starts no sub-agents of its own.
        if !super::close::is_worker(&self.acked.header) {
            self.deps.deletion.agent_turn_under_way(self.id.as_str());
        }
        // `beginBrowserTurn`: the browser host keeps the session's pages out of reclaim while the turn is live.
        self.deps.snapshots.turn_begun(&self.id);
        self.cell.publish_run(Some(Arc::new(ActiveRun {
            turn: turn.clone(),
            cancel: cancel.clone(),
            steers: Default::default(),
            prompt: prompt_state,
            unsaved_messages: Default::default(),
            signals: Arc::default(),
            admitted_pick: admitted_pick.clone(),
            pick_taken: Default::default(),
        })));
        self.cell.note_route();
        // Told once the run reads as running: whoever finds the turn counted on its row finds it running, so no
        // listing takes the row for the settled outcome of a turn that has only begun.
        self.deps.turn_starts.turn_started(&self.id, &turn);
        // After both: a close's hide of this session is conditional on the run and the release that just changed.
        super::archive_trees::restore_at_turn_start(&self.deps, &self.id, &self.projected.header);
        let _started = self.accept_record_entry(started, Class::Control, Display::None, Vec::new(), effects);
        // A loop the turn opened shows behind the start that makes the session busy: no runtime of it reads idle with the row.
        if opening {
            let holds = self.loop_holds();
            self.write_loop(Some(&holds));
        }
        self.starting_end = None;
        self.outbox.end_unit();
        // The running turn's loop start, the one its end is stamped with ([`super::turn_loop`]), beside the spinner's own start.
        if let Some(started_at) = self.run.as_ref().map(|run| run.loop_started_at) {
            self.patch_spinner([(super::turn_loop::LOOP_STARTED_AT, json!(started_at))]);
        }
        self.announce_turn_start(&turn, &input_body, prompt, admitted_pick.as_ref());
        self.spawn_turn_run(TurnLaunch {
            turn,
            admitted_pick,
            input,
            input_iid,
            input_body,
            input_rx,
            token,
            cancel,
            shown,
            review,
            agent_turn,
            skill_selection,
            goal_reminder,
            notice,
            unattended,
        });
    }

    /// Wires `RunPort`, workspace admission, `RunStart`, and `TurnTask` for an admitted turn and spawns `session-run`.
    fn spawn_turn_run(&mut self, launch: TurnLaunch) {
        let TurnLaunch {
            turn,
            admitted_pick,
            input,
            input_iid,
            input_body,
            input_rx,
            token,
            cancel,
            shown,
            review,
            agent_turn,
            skill_selection,
            goal_reminder,
            notice,
            unattended,
        } = launch;
        // `noteTurnForCacheWarm` (`ask-session.mjs:313`) runs in the run's task, below.
        let model_context = ModelContext {
            store: self.deps.store.clone(),
            sensitive: self.deps.sensitive.clone(),
            lanes: self.deps.lanes,
            thread: self.id.clone(),
            input: input_iid.clone(),
        };
        let warm = super::turn_warm::WarmNote {
            port: self.deps.warm.clone(),
            thread: self.id.clone(),
            input: super::turn_warm::warm_input(input.options.as_ref(), &input_body),
            ready: input_rx.clone(),
            context: model_context.clone(),
            cancel: token.clone(),
        };
        // The run's handle for a replay's settled signal, given to the port before the run is spawned (its tools' waits count on it).
        #[cfg(feature = "replay-settled")]
        let replay_run = mixdog_ai::transport::replay_bytes::Run::default();
        let port = RunPort {
            thread: self.id.clone(),
            turn: turn.clone(),
            tx: self.ch.prod_tx.clone(),
            input: input_rx,
            cancel: token.clone(),
            ctl: self.cell.ctl_tx.clone(),
            provider: self.acked.header.get(PROVIDER_STATE).and_then(|state| serde_json::from_value(state.clone()).ok()),
            call_epoch: self.call_epoch.clone(),
            meters: self.deps.compaction.clone(),
            meters_provider: {
                let cell = self.cell.clone();
                Arc::new(move || cell.header.load().get("provider").and_then(Value::as_str).unwrap_or_default().to_owned())
            },
            shown,
            titles: self.deps.titles.clone(),
            signals: self.cell.run.load_full().map(|active| active.signals.clone()).unwrap_or_default(),
            #[cfg(feature = "replay-settled")]
            replay_run: replay_run.clone(),
        };
        // A session takes moved settings gates at its next turn start (today's
        // `stageToolAvailability`).
        self.refresh_surface();
        // `admitTurnWorkspace` follows the session's live cwd, the one its header carries. The admitted turn then passes the
        // workspace gate (`prepareTurnWorkspace`) with its submission id and `promptContentText(prompt)`; `turn/start` carries
        // no `confirmLarge`.
        let admission = {
            let (admission, thread, token) = (self.deps.turn_admission.clone(), self.id.clone(), token.clone());
            let cell = self.cell.clone();
            let cwd: super::worktree::Cwd = Arc::new(move || cell.header.load().get("cwd").and_then(Value::as_str).unwrap_or_default().to_owned());
            let start = super::worktree::TurnStart {
                submission_id: submission_id(&input).unwrap_or_default().to_owned(),
                prompt: super::pending::content_text(input_body.get("content").unwrap_or(&Value::Null)),
                confirm_large: false,
            };
            async move {
                let admitted = admission.admit(thread.as_str(), cwd, &token).await?;
                admission.prepare(thread.as_str(), start, &token).await?;
                Ok::<_, mixdog_scm::error::ScmFailure>(admitted)
            }
        };
        let mut run_header = Header::clone(&self.acked.header);
        match admitted_pick {
            Some(pick) => {
                run_header.insert("pendingRoute".into(), pick);
            }
            None => {
                run_header.shift_remove("pendingRoute");
            }
        }
        let future = self.deps.runs.start(RunStart {
            prefix_guard: self.prefix_guard.clone(),
            cache_tail: self.deps.cache_tail.clone(),
            agent_turn,
            lifecycle: self.deps.lifecycle.clone(),
            skill_selection,
            goal_reminder,
            notice,
            unattended,
            verb: super::live_end::done_verb(self.turns_closed),
            thread: self.id.clone(),
            turn: turn.clone(),
            input,
            input_item: input_iid.clone(),
            input_body,
            header: run_header,
            port,
            context: model_context,
            surface: self.surface.subscribe(),
            progress: self.cell.progress.clone(),
            turn_messages: self.cell.turn_messages.clone(),
            cancel: token,
            signal: cancel.clone(),
            review: review.clone(),
            transcripts: self.deps.transcripts.clone(),
        });
        let ctl = self.cell.ctl_tx.clone();
        let task = TurnTask {
            warm,
            hooks: self.deps.lifecycle.clone(),
            thread: self.id.clone(),
            header: self.acked.header.clone(),
            review,
            cancel: cancel.clone(),
            ctl,
            inbox: self.ch.inbox.clone(),
            turn,
        };
        let run = task.run(admission, future);
        // A replay's settled signal counts the turn busy until it ends, except while it waits on the model or the user.
        #[cfg(feature = "replay-settled")]
        let run = mixdog_ai::transport::replay_bytes::in_run_as(replay_run, run);
        mixdog_rt::spawn("session-run", TaskClass::Work, run);
    }

    // ───────────── prompt history ─────────────

    fn cwd(&self) -> String {
        self.acked.header.get("cwd").and_then(Value::as_str).unwrap_or_default().to_owned()
    }
}

#[cfg(test)]
mod provisional_tool_call_tests {
    use std::sync::Arc;
    use std::sync::Mutex;
    use std::sync::atomic::Ordering::SeqCst;

    use mixdog_core_api::Reply;
    use mixdog_core_api::ThreadHandle;
    use mixdog_core_api::call::CallContext;
    use mixdog_core_api::call::CoreRequest;
    use mixdog_core_api::ids::ConnectionId;
    use mixdog_core_api::ids::ItemId;
    use mixdog_core_api::ids::Method;
    use mixdog_core_api::ids::OpId;
    use mixdog_core_api::thread::Stop;
    use mixdog_protocol::ItemMeta;
    use mixdog_protocol::ThreadItem;
    use mixdog_protocol::ToolRun;
    use mixdog_rt::CancellationToken;
    use serde_json::Value;
    use serde_json::json;
    use tokio::sync::mpsc;

    use crate::session::RunOutcome;
    use crate::session::SessionDirectory;
    use crate::session::run::ItemCommit;
    use crate::session::store::CoreThreadFeeds;
    use crate::session::testing::Rig;
    use crate::session::tests::idle;
    use crate::session::tests::request;
    use crate::session::tests::start_thread;
    use crate::session::tests::turn;

    fn provisional_call(id: &str, call_id: &str, name: &str, input: serde_json::Value) -> ThreadItem {
        ThreadItem::ToolCall {
            id: ItemId::from(id),
            name: name.to_owned(),
            input,
            output: None,
            run: Box::new(ToolRun { call_id: Some(call_id.to_owned()), count: Some(1), completed_count: Some(0), live: Some(true), ..Default::default() }),
            meta: ItemMeta::default(),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn provisional_tool_call_start_done_commit_and_result_dedup_without_duplicates() {
        let rig = Rig::new();
        rig.clock.0.store(10_000, SeqCst);
        let (stage_tx, mut stage_rx) = mpsc::unbounded_channel::<&'static str>();
        let (go_tx, go_rx) = mpsc::unbounded_channel::<()>();
        let steps = Arc::new(Mutex::new(Some((stage_tx, go_rx))));
        rig.set_script(Arc::new(move |run| {
            let steps = steps.clone();
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let Some((stage, mut go)) = steps.lock().unwrap().take() else {
                    return RunOutcome::Completed(Default::default());
                };
                // 1. Provisional start (args still streaming).
                run.port.item_started(provisional_call("call:c1", "c1", "read", json!({}))).await.expect("provisional start");
                let _ = stage.send("started");
                go.recv().await;

                // 2. Provisional done (full parsed args, same id).
                run.port.item_started(provisional_call("call:c1", "c1", "read", json!({ "file_path": "a.rs" }))).await.expect("provisional done");
                let _ = stage.send("done");
                go.recv().await;

                // 3. Committed assistant message with tool call (real RecordTranscript assigns an opaque id,
                //    which actor.rs remaps to the provisional live id so clients upsert cleanly).
                let assistant = ItemCommit {
                    iid: ItemId::from("itm_00000000000000000000000000000001"),
                    role: Some("assistant".into()),
                    model: true,
                    visible: true,
                    body: json!({
                        "role": "assistant",
                        "content": "",
                        "toolCalls": [{ "id": "c1", "name": "read", "arguments": { "file_path": "a.rs" } }],
                    }),
                    prompt: None,
                };
                run.port.commit_item(assistant).await.expect("commit assistant");
                // Late duplicate start after commit must be ignored.
                run.port.item_started(provisional_call("call:c1", "c1", "read", json!({ "file_path": "a.rs" }))).await.expect("late start ignored");
                let _ = stage.send("committed");
                go.recv().await;

                // 4. Committed tool result closes the same card.
                let result = ItemCommit {
                    iid: ItemId::from("itm_00000000000000000000000000000002"),
                    role: Some("tool".into()),
                    model: true,
                    visible: true,
                    body: json!({ "role": "tool", "toolCallId": "c1", "content": "file contents" }),
                    prompt: None,
                };
                run.port.commit_item(result).await.expect("commit result");
                RunOutcome::Completed(Default::default())
            })
        }));

        let mut deps = rig.deps_parts(rig.store.clone());
        deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
        let directory = SessionDirectory::new(Arc::new(deps));
        let handle = start_thread(&directory).await;
        turn(&handle, "read a.rs", "op-1").await;

        let tool_cards = |handle: &crate::session::SessionHandle| -> Vec<ThreadItem> {
            handle.cell.view.load_full().items.iter().filter(|item| matches!(item.as_ref(), ThreadItem::ToolCall { .. })).map(|item| (**item).clone()).collect()
        };

        assert_eq!(stage_rx.recv().await, Some("started"));
        crate::eventually_on!(&[&handle.cell.stepped], || (tool_cards(&handle).len() == 1).then_some(())).await;
        let cards = tool_cards(&handle);
        assert_eq!(cards.len(), 1);
        let ThreadItem::ToolCall { id, input, run, .. } = &cards[0] else { panic!("tool call") };
        assert_eq!(id.as_str(), "call:c1");
        assert_eq!(input, &json!({}));
        assert_eq!(run.live, Some(true));
        assert_eq!(run.started_at, Some(10_000));

        // Advance clock before ToolCallDone update: started_at must stay pinned to 10_000.
        rig.clock.0.store(10_400, SeqCst);
        go_tx.send(()).expect("advance to done");
        assert_eq!(stage_rx.recv().await, Some("done"));
        crate::eventually_on!(&[&handle.cell.stepped], || {
            tool_cards(&handle)
                .first()
                .is_some_and(|card| matches!(card, ThreadItem::ToolCall { input, .. } if input == &json!({ "file_path": "a.rs" })))
                .then_some(())
        })
        .await;
        let cards = tool_cards(&handle);
        assert_eq!(cards.len(), 1, "provisional done updates in place without duplicating");
        let ThreadItem::ToolCall { id, run, .. } = &cards[0] else { panic!("tool call") };
        assert_eq!(id.as_str(), "call:c1");
        assert_eq!(run.started_at, Some(10_000), "provisional start time preserved across arg completion");

        // Advance clock before assistant commit: committed card takes over id and started_at with zero duplicates.
        rig.clock.0.store(10_800, SeqCst);
        go_tx.send(()).expect("advance to commit");
        assert_eq!(stage_rx.recv().await, Some("committed"));
        crate::eventually_on!(&[&handle.cell.stepped], || (handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;
        let cards = tool_cards(&handle);
        assert_eq!(cards.len(), 1, "committed assistant tool call replaces provisional live card cleanly");
        let ThreadItem::ToolCall { id, run, .. } = &cards[0] else { panic!("tool call") };
        assert_eq!(id.as_str(), "call:c1");
        assert_eq!(run.started_at, Some(10_000), "committed card preserves original provisional start time");
        assert!(run.result.is_none());

        // Tool result closes the same card.
        rig.clock.0.store(11_200, SeqCst);
        go_tx.send(()).expect("advance to result");
        crate::eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;
        let cards = tool_cards(&handle);
        assert_eq!(cards.len(), 1, "tool result closes existing card without duplicating");
        let ThreadItem::ToolCall { id, run, .. } = &cards[0] else { panic!("tool call") };
        assert_eq!(id.as_str(), "call:c1");
        assert!(run.result.is_some());

        // Immediate frame flush was emitted on item/started for toolCall.
        let frames = rig.feeds.frames(handle.id.as_str());
        assert!(frames.iter().any(|(_, method, params)| method == "item/started" && params["item"]["id"] == "call:c1"));
        assert!(frames.iter().any(|(_, method, params)| method == "thread/frame" && params["structureChanged"] == true));
        drop(directory);
    }

    #[tokio::test(start_paused = true)]
    async fn a_streamed_calls_preview_shows_on_its_provisional_card_and_in_a_fresh_snapshot_until_its_arguments_complete() {
        let rig = Rig::new();
        rig.clock.0.store(10_000, SeqCst);
        let (stage_tx, mut stage_rx) = mpsc::unbounded_channel::<&'static str>();
        let (go_tx, go_rx) = mpsc::unbounded_channel::<()>();
        let steps = Arc::new(Mutex::new(Some((stage_tx, go_rx))));
        let full = json!({ "path": "notes.md", "content": "x".repeat(10_000) });
        let completed = full.clone();
        rig.set_script(Arc::new(move |run| {
            let steps = steps.clone();
            let completed = completed.clone();
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let Some((stage, mut go)) = steps.lock().unwrap().take() else {
                    return RunOutcome::Completed(Default::default());
                };
                run.port.item_started(provisional_call("call:w1", "w1", "write", json!({}))).await.expect("provisional start");
                // A preview for a card the session does not show is dropped.
                run.port.tool_args(ItemId::from("call:hidden"), json!({ "path": "x" })).await.expect("unshown preview");
                run.port.tool_args(ItemId::from("call:w1"), json!({ "path": "note" })).await.expect("preview");
                run.port.tool_args(ItemId::from("call:w1"), json!({ "path": "notes.md" })).await.expect("preview");
                let _ = stage.send("streamed");
                go.recv().await;
                run.port.item_started(provisional_call("call:w1", "w1", "write", completed)).await.expect("provisional done");
                let _ = stage.send("done");
                go.recv().await;
                RunOutcome::Completed(Default::default())
            })
        }));
        let mut deps = rig.deps_parts(rig.store.clone());
        deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
        let directory = SessionDirectory::new(Arc::new(deps));
        let handle = start_thread(&directory).await;
        turn(&handle, "write notes", "op-1").await;

        let card_inputs = |handle: &crate::session::SessionHandle| -> Vec<serde_json::Value> {
            handle
                .cell
                .view
                .load_full()
                .items
                .iter()
                .filter_map(|item| match item.as_ref() {
                    ThreadItem::ToolCall { input, .. } => Some(input.clone()),
                    _ => None,
                })
                .collect()
        };
        // The card's `item/started` notes in feed order, each with its input.
        let shown = || -> Vec<serde_json::Value> {
            rig.feeds
                .frames(handle.id.as_str())
                .into_iter()
                .filter(|(_, method, params)| method == "item/started" && params["item"]["type"] == "toolCall")
                .map(|(_, _, params)| params["item"].clone())
                .collect()
        };
        assert_eq!(stage_rx.recv().await, Some("streamed"));
        // A preview goes out with the next frame (`phone_frame.rs`), and a wait holds the paused clock.
        tokio::time::sleep(crate::session::phone_frame::FRAME).await;
        crate::eventually_on!(&[&handle.cell.stepped], || shown().last().filter(|item| item["input"] == json!({ "path": "notes.md" })).map(|_| ())).await;
        let previews: Vec<_> = shown().into_iter().filter(|item| item["input"].get("path").is_some()).collect();
        assert!(previews.iter().all(|item| item["id"] == "call:w1" && item["meta"]["ext"]["provisional"] == true), "{previews:?}");
        assert!(!shown().iter().any(|item| item["id"] == "call:hidden"), "no card is made for a call the session does not show");
        // A client that subscribes now reads the snapshot: the card shows the preview the last frame told.
        crate::eventually_on!(&[&handle.cell.stepped], || (card_inputs(&handle) == vec![json!({ "path": "notes.md" })]).then_some(())).await;

        go_tx.send(()).expect("advance to done");
        assert_eq!(stage_rx.recv().await, Some("done"));
        crate::eventually_on!(&[&handle.cell.stepped], || (card_inputs(&handle) == vec![full.clone()]).then_some(())).await;
        // Let the frames that follow the completed input go out: no preview follows it.
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let after = shown();
        let done_at = after.iter().rposition(|item| item["input"] == full).expect("the completed input is shown");
        assert!(after[done_at + 1..].iter().all(|item| item["input"] == full), "nothing goes back to a preview: {:?}", &after[done_at + 1..]);
        go_tx.send(()).expect("finish");
        crate::eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
        drop(directory);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn positioned_provisional_tool_call_keeps_id_and_started_at_across_commit_and_result() {
        let data = tempfile::tempdir().expect("data dir");
        let store = crate::session::tests::real_store(data.path()).await;
        let rig = Rig::new();
        rig.clock.0.store(20_000, SeqCst);

        let (stage_tx, mut stage_rx) = mpsc::unbounded_channel::<&'static str>();
        let (go_tx, go_rx) = mpsc::unbounded_channel::<()>();
        let steps = Arc::new(std::sync::Mutex::new(Some((stage_tx, go_rx))));

        rig.set_script(Arc::new(move |run| {
            let steps = steps.clone();
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let Some((stage, mut go)) = steps.lock().unwrap().take() else {
                    return RunOutcome::Completed(Default::default());
                };
                run.port.item_started(provisional_call("call:p1", "p1", "read", json!({}))).await.expect("start");
                let _ = stage.send("started");
                go.recv().await;

                run.port.item_started(provisional_call("call:p1", "p1", "read", json!({ "file_path": "p.rs" }))).await.expect("done");
                let _ = stage.send("done");
                go.recv().await;

                run.port
                    .commit_item(ItemCommit {
                        iid: ItemId::from("itm_00000000000000000000000000000011"),
                        role: Some("assistant".into()),
                        model: true,
                        visible: true,
                        body: json!({
                            "role": "assistant",
                            "content": "",
                            "toolCalls": [{ "id": "p1", "name": "read", "arguments": { "file_path": "p.rs" } }],
                        }),
                        prompt: None,
                    })
                    .await
                    .expect("commit assistant");
                let _ = stage.send("committed");
                go.recv().await;

                run.port
                    .commit_item(ItemCommit {
                        iid: ItemId::from("itm_00000000000000000000000000000012"),
                        role: Some("tool".into()),
                        model: true,
                        visible: true,
                        body: json!({ "role": "tool", "toolCallId": "p1", "content": "ok" }),
                        prompt: None,
                    })
                    .await
                    .expect("commit result");
                RunOutcome::Completed(Default::default())
            })
        }));

        let mut deps = rig.deps_parts(store);
        deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
        deps.feeds = Arc::new(CoreThreadFeeds::new(&mixdog_app_protocol::limits::Limits::default(), mixdog_rt::testing::tokens().cpu_interactive));
        let directory = SessionDirectory::new(Arc::new(deps));
        let handle = start_thread(&directory).await;

        // Attach a real positioned subscription so `thread/transcript/changed` unit frames are delivered.
        let conn = mixdog_core_api::mock::MockConnection::new(ConnectionId(77), mixdog_core_api::mock::MockLimits::default());
        let Reply::Subscribe(reply) = handle
            .request(request("thread/resume", json!({ "threadId": handle.id.as_str(), "window": { "lastItems": 32 }, "positionedWindow": true }), "op-pos-sub"))
            .await
            .expect("thread/resume positioned")
        else {
            panic!("thread/resume subscribes");
        };
        let sub = mixdog_core_api::ids::SubscriptionId::from("sub-pos");
        let attached = mixdog_core_api::feed::subscribe(&reply.feed, sub.clone(), reply.window, reply.resume_from, &conn).expect("attach positioned");
        mixdog_core_api::sink::ConnectionSink::send_control_release(&conn, bytes::Bytes::from_static(b"{}"), attached.release).expect("release");
        let _ = conn.drain_text_until(|frames| frames.iter().any(|f| f.contains("thread/snapshot"))).await;

        let collect_unit_tool_calls = |raw: &[String]| -> Vec<Value> {
            raw.iter()
                .filter(|frame| !frame.starts_with("control:"))
                .filter_map(|frame| frame.split_once(':'))
                .filter_map(|(_, json)| serde_json::from_str::<Value>(json).ok())
                .filter(|frame| frame["method"] == "thread/transcript/changed")
                .filter_map(|frame| frame["params"]["change"]["unit"]["items"].as_array().cloned())
                .flatten()
                .filter(|item| item["type"] == "toolCall")
                .collect()
        };

        turn(&handle, "read p.rs", "op-pos").await;

        assert_eq!(stage_rx.recv().await, Some("started"));
        crate::eventually_on!(&[&handle.cell.stepped], || {
            handle
                .cell
                .view
                .load_full()
                .items
                .iter()
                .any(|item| matches!(item.as_ref(), ThreadItem::ToolCall { id, .. } if id.as_str() == "call:p1"))
                .then_some(())
        })
        .await;
        rig.clock.0.store(20_500, SeqCst);
        go_tx.send(()).unwrap();
        assert_eq!(stage_rx.recv().await, Some("done"));
        crate::eventually_on!(&[&handle.cell.stepped], || {
            handle
                .cell
                .view
                .load_full()
                .items
                .iter()
                .any(|item| matches!(item.as_ref(), ThreadItem::ToolCall { id, input, .. } if id.as_str() == "call:p1" && input == &json!({ "file_path": "p.rs" })))
                .then_some(())
        })
        .await;
        rig.clock.0.store(21_000, SeqCst);
        go_tx.send(()).unwrap();
        assert_eq!(stage_rx.recv().await, Some("committed"));
        let committed_raw =
            conn.drain_text_until(|frames| collect_unit_tool_calls(frames).iter().any(|item| item["id"] == "call:p1" && item["run"]["result"].is_null())).await;
        let committed_units = collect_unit_tool_calls(&committed_raw);
        let first_unit = committed_units.last().expect("committed unit toolCall");
        assert_eq!(first_unit["id"], "call:p1", "committed positioned unit preserves provisional id");
        assert_eq!(first_unit["run"]["startedAt"], 20_000, "committed positioned unit preserves startedAt");
        assert_eq!(first_unit["meta"]["at"], 20_000, "committed positioned unit preserves meta.at");

        // Now deliver tool result which triggers `UnitJob::Record` reread of the assistant record.
        rig.clock.0.store(21_500, SeqCst);
        go_tx.send(()).unwrap();
        let closed_raw = conn.drain_text_until(|frames| collect_unit_tool_calls(frames).iter().any(|item| !item["run"]["result"].is_null())).await;
        let after_result = collect_unit_tool_calls(&closed_raw);
        let closed_unit = after_result.iter().rev().find(|item| !item["run"]["result"].is_null()).expect("result unit toolCall");
        assert_eq!(closed_unit["id"], "call:p1", "reread positioned unit after result preserves provisional id");
        assert_eq!(closed_unit["run"]["startedAt"], 20_000, "reread positioned unit preserves startedAt");
        assert_eq!(closed_unit["meta"]["at"], 20_000, "reread positioned unit preserves meta.at");
        reply.feed.detach(sub);
        drop(directory);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn background_pending_ask_user_stays_open_until_detached_settle_amends_it() {
        let data = tempfile::tempdir().expect("data dir");
        let store = crate::session::tests::real_store(data.path()).await;
        let rig = Rig::new();
        rig.clock.0.store(30_000, SeqCst);

        let (ctl_tx, mut ctl_rx) = mpsc::unbounded_channel();
        let ctl_slot = Arc::new(std::sync::Mutex::new(Some(ctl_tx)));
        let pending_iid = "itm_00000000000000000000000000000022";

        rig.set_script(Arc::new(move |run| {
            let ctl_slot = ctl_slot.clone();
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let Some(ctl_tx) = ctl_slot.lock().unwrap().take() else {
                    return RunOutcome::Completed(Default::default());
                };
                run.port
                    .commit_item(ItemCommit {
                        iid: ItemId::from("itm_00000000000000000000000000000021"),
                        role: Some("assistant".into()),
                        model: true,
                        visible: true,
                        body: json!({
                            "role": "assistant",
                            "content": "",
                            "toolCalls": [{ "id": "ask-1", "name": "ask_user", "arguments": { "questions": [{ "question": "Push?", "header": "Push", "options": [{"label": "Yes", "description": "Push"}, {"label": "No", "description": "Hold"}] }] } }],
                        }),
                        prompt: None,
                    })
                    .await
                    .expect("commit assistant ask_user");
                run.port.ctl.send(crate::session::control::Ctl::Detach { call_id: "ask-1".into() }).await.expect("detach ask-1");
                run.port
                    .commit_item(ItemCommit {
                        iid: ItemId::from(pending_iid),
                        role: Some("tool".into()),
                        model: true,
                        visible: true,
                        body: json!({
                            "role": "tool",
                            "toolCallId": "ask-1",
                            "content": "background task\ntask_id: task-1",
                            "meta": { "backgroundPending": true },
                        }),
                        prompt: None,
                    })
                    .await
                    .expect("commit pending tool row");
                let _ = ctl_tx.send(run.port.ctl.clone());
                RunOutcome::Completed(Default::default())
            })
        }));

        let mut deps = rig.deps_parts(store);
        deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
        deps.feeds = Arc::new(CoreThreadFeeds::new(&mixdog_app_protocol::limits::Limits::default(), mixdog_rt::testing::tokens().cpu_interactive));
        let directory = SessionDirectory::new(Arc::new(deps));
        let handle = start_thread(&directory).await;

        let conn = mixdog_core_api::mock::MockConnection::new(ConnectionId(88), mixdog_core_api::mock::MockLimits::default());
        let Reply::Subscribe(reply) = handle
            .request(request("thread/resume", json!({ "threadId": handle.id.as_str(), "window": { "lastItems": 32 }, "positionedWindow": true }), "op-bg-sub"))
            .await
            .expect("thread/resume positioned")
        else {
            panic!("thread/resume subscribes");
        };
        let sub = mixdog_core_api::ids::SubscriptionId::from("sub-bg");
        let attached = mixdog_core_api::feed::subscribe(&reply.feed, sub.clone(), reply.window, reply.resume_from, &conn).expect("attach positioned");
        mixdog_core_api::sink::ConnectionSink::send_control_release(&conn, bytes::Bytes::from_static(b"{}"), attached.release).expect("release");
        let _ = conn.drain_text_until(|frames| frames.iter().any(|f| f.contains("thread/snapshot"))).await;

        let collect_unit_tool_calls = |raw: &[String]| -> Vec<Value> {
            raw.iter()
                .filter(|frame| !frame.starts_with("control:"))
                .filter_map(|frame| frame.split_once(':'))
                .filter_map(|(_, json)| serde_json::from_str::<Value>(json).ok())
                .filter(|frame| frame["method"] == "thread/transcript/changed")
                .filter_map(|frame| frame["params"]["change"]["unit"]["items"].as_array().cloned())
                .flatten()
                .filter(|item| item["type"] == "toolCall")
                .collect()
        };

        turn(&handle, "ask before push", "op-bg-turn").await;
        let ctl = ctl_rx.recv().await.expect("actor control sender");
        crate::eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;

        // While backgrounded, the provisional tool row is stored for model history pairing, yet transcript view keeps
        // the ask_user card open (run.result is None) so the live question card does not falsely close.
        let open_cards: Vec<ThreadItem> = handle
            .cell
            .view
            .load_full()
            .items
            .iter()
            .filter(|item| matches!(item.as_ref(), ThreadItem::ToolCall { name, .. } if name == "ask_user"))
            .map(|item| (**item).clone())
            .collect();
        assert_eq!(open_cards.len(), 1);
        let ThreadItem::ToolCall { run, .. } = &open_cards[0] else { panic!("tool call") };
        assert!(run.result.is_none(), "backgroundPending provisional row must not close ask_user card: {:?}", run.result);

        // Flush the unit-job line so any turn-end re-read queued by `turn_ended` has delivered before we inspect `conn`,
        // and verify a fresh post-turn-end positioned snapshot also keeps the detached ask_user open.
        let Reply::Subscribe(after_turn) = handle
            .request(request(
                "thread/resume",
                json!({ "threadId": handle.id.as_str(), "window": { "lastItems": 32 }, "positionedWindow": true }),
                "op-bg-after-turn",
            ))
            .await
            .expect("thread/resume after turn end")
        else {
            panic!("thread/resume subscribes");
        };
        let before_units = conn.drain_text();
        let pending_unit = collect_unit_tool_calls(&before_units).into_iter().rev().find(|item| item["name"] == "ask_user").expect("ask_user unit");
        assert!(pending_unit["run"]["result"].is_null(), "positioned unit stays open while backgroundPending: {pending_unit}");
        assert_ne!(pending_unit["meta"]["status"], "interrupted", "turn-end re-read must not mark detached ask_user interrupted: {pending_unit}");
        assert_eq!(pending_unit["run"]["completedCount"], 0, "turn-end re-read must keep detached ask_user completedCount at 0: {pending_unit}");

        let conn_after = mixdog_core_api::mock::MockConnection::new(ConnectionId(90), mixdog_core_api::mock::MockLimits::default());
        let sub_after = mixdog_core_api::ids::SubscriptionId::from("sub-bg-after");
        let attached_after = mixdog_core_api::feed::subscribe(&after_turn.feed, sub_after.clone(), after_turn.window, after_turn.resume_from, &conn_after)
            .expect("attach after");
        mixdog_core_api::sink::ConnectionSink::send_control_release(&conn_after, bytes::Bytes::from_static(b"{}"), attached_after.release)
            .expect("release after");
        let after_snap_frames = conn_after.drain_text_until(|frames| frames.iter().any(|f| f.contains("thread/snapshot"))).await;
        let after_snap = after_snap_frames
            .iter()
            .filter(|f| !f.starts_with("control:"))
            .filter_map(|f| f.split_once(':'))
            .filter_map(|(_, json)| serde_json::from_str::<Value>(json).ok())
            .find(|f| f["method"] == "thread/snapshot")
            .expect("post-turn-end positioned snapshot");
        let snap_ask = after_snap["params"]["window"]["added"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|added| added["units"].as_array())
            .flatten()
            .filter_map(|unit| unit["items"].as_array())
            .flatten()
            .find(|item| item["type"] == "toolCall" && item["name"] == "ask_user")
            .expect("ask_user in post-turn-end snapshot");
        assert!(snap_ask["run"]["result"].is_null(), "post-turn-end snapshot keeps ask_user open: {snap_ask}");
        assert_ne!(snap_ask["meta"]["status"], "interrupted", "post-turn-end snapshot must not mark detached ask_user interrupted: {snap_ask}");
        assert_eq!(snap_ask["run"]["completedCount"], 0, "post-turn-end snapshot must keep detached ask_user completedCount at 0: {snap_ask}");
        after_turn.feed.detach(sub_after);

        // Now settle the detached call after the turn has ended.
        ctl.send(crate::session::control::Ctl::SettleDetachedResult {
            call_id: "ask-1".into(),
            result_iid: pending_iid.into(),
            body: json!({
                "role": "tool",
                "toolCallId": "ask-1",
                "content": "{\"answers\":{\"Push\":\"Yes\"}}",
            }),
        })
        .await
        .expect("settle detached result");
        ctl.send(crate::session::control::Ctl::Released { call_id: "ask-1".into() }).await.expect("release ask-1");

        crate::eventually_on!(&[&handle.cell.stepped], || {
            handle
                .cell
                .view
                .load_full()
                .items
                .iter()
                .any(|item| {
                    matches!(
                        item.as_ref(),
                        ThreadItem::ToolCall { name, run, .. }
                            if name == "ask_user"
                                && matches!(&run.result, Some(mixdog_protocol::MaybeBlob::Inline(text)) if text.contains("Yes"))
                    )
                })
                .then_some(())
        })
        .await;

        let settled_frames = conn
            .drain_text_until(|frames| {
                collect_unit_tool_calls(frames)
                    .iter()
                    .any(|item| item["name"] == "ask_user" && item["run"]["result"].as_str().is_some_and(|text| text.contains("Yes")))
            })
            .await;
        let settled_calls = collect_unit_tool_calls(&settled_frames);
        assert!(
            !settled_calls.iter().any(|item| item["name"] == "ask_user" && item["meta"]["status"] == "interrupted"),
            "settling then releasing must not emit an interrupted flicker frame: {settled_calls:?}"
        );
        let settled_unit = settled_calls.into_iter().rev().find(|item| item["name"] == "ask_user").expect("settled ask_user unit");
        assert!(
            settled_unit["run"]["result"].as_str().is_some_and(|text| text.contains("Yes") && !text.contains("background task")),
            "positioned unit updated with amended final answer: {settled_unit}"
        );

        let thread_id = handle.id.clone();
        reply.feed.detach(sub);
        drop(handle);
        drop(directory);

        // Cold reload from SQLite verifies FrameKind::Amend persisted the final answer over the provisional row.
        let store2 = crate::session::tests::real_store(data.path()).await;
        let rig2 = Rig::new();
        let mut deps2 = rig2.deps_parts(store2);
        deps2.transcript = Arc::new(crate::session::transcript::RecordTranscript);
        deps2.feeds = Arc::new(CoreThreadFeeds::new(&mixdog_app_protocol::limits::Limits::default(), mixdog_rt::testing::tokens().cpu_interactive));
        let directory2 = SessionDirectory::new(Arc::new(deps2));
        let handle2 = directory2.open_handle(&thread_id, &mixdog_core_api::call::CallContext::internal("bg-reload-test")).await.expect("reopen thread");
        let conn2 = mixdog_core_api::mock::MockConnection::new(ConnectionId(89), mixdog_core_api::mock::MockLimits::default());
        let Reply::Subscribe(reply2) = handle2
            .request(request(
                "thread/resume",
                json!({ "threadId": thread_id.as_str(), "window": { "lastItems": 32 }, "positionedWindow": true }),
                "op-bg-reload",
            ))
            .await
            .expect("thread/resume reload")
        else {
            panic!("thread/resume subscribes");
        };
        let sub2 = mixdog_core_api::ids::SubscriptionId::from("sub-bg-reload");
        let attached2 = mixdog_core_api::feed::subscribe(&reply2.feed, sub2.clone(), reply2.window, reply2.resume_from, &conn2).expect("attach reload");
        mixdog_core_api::sink::ConnectionSink::send_control_release(&conn2, bytes::Bytes::from_static(b"{}"), attached2.release).expect("release reload");
        let snap_frames = conn2.drain_text_until(|frames| frames.iter().any(|f| f.contains("thread/snapshot"))).await;
        let snap_json = snap_frames
            .iter()
            .filter(|f| !f.starts_with("control:"))
            .filter_map(|f| f.split_once(':'))
            .filter_map(|(_, json)| serde_json::from_str::<Value>(json).ok())
            .find(|f| f["method"] == "thread/snapshot")
            .expect("reload snapshot");
        let reloaded_text = serde_json::to_string(&snap_json).expect("serialize snapshot");
        assert!(reloaded_text.contains("Yes") && !reloaded_text.contains("background task"), "reloaded snapshot keeps amended result: {reloaded_text}");
        reply2.feed.detach(sub2);
        drop(directory2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn background_pending_ask_user_reads_as_ended_when_released_without_settling() {
        let data = tempfile::tempdir().expect("data dir");
        let store = crate::session::tests::real_store(data.path()).await;
        let rig = Rig::new();
        rig.clock.0.store(30_000, SeqCst);

        let (ctl_tx, mut ctl_rx) = mpsc::unbounded_channel();
        let ctl_slot = Arc::new(std::sync::Mutex::new(Some(ctl_tx)));
        let pending_iid = "itm_00000000000000000000000000000042";

        rig.set_script(Arc::new(move |run| {
            let ctl_slot = ctl_slot.clone();
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let Some(ctl_tx) = ctl_slot.lock().unwrap().take() else {
                    return RunOutcome::Completed(Default::default());
                };
                run.port
                    .commit_item(ItemCommit {
                        iid: ItemId::from("itm_00000000000000000000000000000041"),
                        role: Some("assistant".into()),
                        model: true,
                        visible: true,
                        body: json!({
                            "role": "assistant",
                            "content": "",
                            "toolCalls": [{ "id": "ask-1", "name": "ask_user", "arguments": { "questions": [{ "question": "Push?", "header": "Push", "options": [{"label": "Yes", "description": "Push"}, {"label": "No", "description": "Hold"}] }] } }],
                        }),
                        prompt: None,
                    })
                    .await
                    .expect("commit assistant ask_user");
                run.port.ctl.send(crate::session::control::Ctl::Detach { call_id: "ask-1".into() }).await.expect("detach ask-1");
                run.port
                    .commit_item(ItemCommit {
                        iid: ItemId::from(pending_iid),
                        role: Some("tool".into()),
                        model: true,
                        visible: true,
                        body: json!({
                            "role": "tool",
                            "toolCallId": "ask-1",
                            "content": "background task\ntask_id: task-1",
                            "meta": { "backgroundPending": true },
                        }),
                        prompt: None,
                    })
                    .await
                    .expect("commit pending tool row");
                let _ = ctl_tx.send(run.port.ctl.clone());
                RunOutcome::Completed(Default::default())
            })
        }));

        let mut deps = rig.deps_parts(store);
        deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
        deps.feeds = Arc::new(CoreThreadFeeds::new(&mixdog_app_protocol::limits::Limits::default(), mixdog_rt::testing::tokens().cpu_interactive));
        let directory = SessionDirectory::new(Arc::new(deps));
        let handle = start_thread(&directory).await;

        let conn = mixdog_core_api::mock::MockConnection::new(ConnectionId(91), mixdog_core_api::mock::MockLimits::default());
        let Reply::Subscribe(reply) = handle
            .request(request(
                "thread/resume",
                json!({ "threadId": handle.id.as_str(), "window": { "lastItems": 32 }, "positionedWindow": true }),
                "op-bg-unsettled-sub",
            ))
            .await
            .expect("thread/resume positioned")
        else {
            panic!("thread/resume subscribes");
        };
        let sub = mixdog_core_api::ids::SubscriptionId::from("sub-bg-unsettled");
        let attached = mixdog_core_api::feed::subscribe(&reply.feed, sub.clone(), reply.window, reply.resume_from, &conn).expect("attach positioned");
        mixdog_core_api::sink::ConnectionSink::send_control_release(&conn, bytes::Bytes::from_static(b"{}"), attached.release).expect("release");
        let _ = conn.drain_text_until(|frames| frames.iter().any(|f| f.contains("thread/snapshot"))).await;

        let collect_unit_tool_calls = |raw: &[String]| -> Vec<Value> {
            raw.iter()
                .filter(|frame| !frame.starts_with("control:"))
                .filter_map(|frame| frame.split_once(':'))
                .filter_map(|(_, json)| serde_json::from_str::<Value>(json).ok())
                .filter(|frame| frame["method"] == "thread/transcript/changed")
                .filter_map(|frame| frame["params"]["change"]["unit"]["items"].as_array().cloned())
                .flatten()
                .filter(|item| item["type"] == "toolCall")
                .collect()
        };

        turn(&handle, "ask before push", "op-bg-unsettled-turn").await;
        let ctl = ctl_rx.recv().await.expect("actor control sender");
        crate::eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;

        let _ = handle
            .request(request(
                "thread/resume",
                json!({ "threadId": handle.id.as_str(), "window": { "lastItems": 32 }, "positionedWindow": true }),
                "op-bg-unsettled-flush",
            ))
            .await
            .expect("flush unit line after turn end");
        let before_units = conn.drain_text();
        let pending_unit = collect_unit_tool_calls(&before_units).into_iter().rev().find(|item| item["name"] == "ask_user").expect("ask_user unit");
        assert!(pending_unit["run"]["result"].is_null(), "detached ask_user stays open after turn end: {pending_unit}");
        assert_ne!(pending_unit["meta"]["status"], "interrupted", "detached ask_user must not be interrupted before release: {pending_unit}");
        assert_eq!(pending_unit["run"]["completedCount"], 0, "detached ask_user completedCount stays 0 before release: {pending_unit}");

        // Release the detached call without settling: its record must be re-read and shown as ended.
        ctl.send(crate::session::control::Ctl::Released { call_id: "ask-1".into() }).await.expect("release ask-1");

        let ended_frames = conn
            .drain_text_until(|frames| collect_unit_tool_calls(frames).iter().any(|item| item["name"] == "ask_user" && item["meta"]["status"] == "interrupted"))
            .await;
        let ended_unit = collect_unit_tool_calls(&ended_frames).into_iter().rev().find(|item| item["name"] == "ask_user").expect("ended ask_user unit");
        assert!(ended_unit["run"]["result"].is_null(), "unsettled release keeps null result: {ended_unit}");
        assert_eq!(ended_unit["meta"]["status"], "interrupted", "unsettled release reads as interrupted: {ended_unit}");
        assert_eq!(ended_unit["run"]["completedCount"], 1, "unsettled release completes the call count: {ended_unit}");

        reply.feed.detach(sub);
        drop(handle);
        drop(directory);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_turn_failing_after_a_detached_answer_settled_keeps_the_answer() {
        let data = tempfile::tempdir().expect("data dir");
        let store = crate::session::tests::real_store(data.path()).await;
        let rig = Rig::new();
        rig.clock.0.store(30_000, SeqCst);

        let (ctl_tx, mut ctl_rx) = mpsc::unbounded_channel();
        let fail = Arc::new(tokio::sync::Notify::new());
        let failing = fail.clone();
        let pending_iid = "itm_00000000000000000000000000000032";

        rig.set_script(Arc::new(move |run| {
            let ctl_tx = ctl_tx.clone();
            let failing = failing.clone();
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                run.port
                    .commit_item(ItemCommit {
                        iid: ItemId::from("itm_00000000000000000000000000000031"),
                        role: Some("assistant".into()),
                        model: true,
                        visible: true,
                        body: json!({
                            "role": "assistant",
                            "content": "",
                            "toolCalls": [{ "id": "ask-1", "name": "ask_user", "arguments": { "questions": [{ "question": "Push?", "header": "Push", "options": [{"label": "Yes", "description": "Push"}, {"label": "No", "description": "Hold"}] }] } }],
                        }),
                        prompt: None,
                    })
                    .await
                    .expect("commit assistant ask_user");
                run.port.ctl.send(crate::session::control::Ctl::Detach { call_id: "ask-1".into() }).await.expect("detach ask-1");
                run.port
                    .commit_item(ItemCommit {
                        iid: ItemId::from(pending_iid),
                        role: Some("tool".into()),
                        model: true,
                        visible: true,
                        body: json!({
                            "role": "tool",
                            "toolCallId": "ask-1",
                            "content": "background task\ntask_id: task-1",
                            "meta": { "backgroundPending": true },
                        }),
                        prompt: None,
                    })
                    .await
                    .expect("commit pending tool row");
                let _ = ctl_tx.send(run.port.ctl.clone());
                failing.notified().await;
                RunOutcome::Failed(mixdog_protocol::TurnError { message: "provider failed".into(), data: json!({}), provider_error: None })
            })
        }));

        let mut deps = rig.deps_parts(store);
        deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
        deps.feeds = Arc::new(CoreThreadFeeds::new(&mixdog_app_protocol::limits::Limits::default(), mixdog_rt::testing::tokens().cpu_interactive));
        let directory = SessionDirectory::new(Arc::new(deps));
        let handle = start_thread(&directory).await;

        turn(&handle, "ask before push", "op-bg-fail-turn").await;
        let ctl = ctl_rx.recv().await.expect("actor control sender");
        ctl.send(crate::session::control::Ctl::SettleDetachedResult {
            call_id: "ask-1".into(),
            result_iid: pending_iid.into(),
            body: json!({ "role": "tool", "toolCallId": "ask-1", "content": "{\"answers\":{\"Push\":\"Yes\"}}" }),
        })
        .await
        .expect("settle detached result");
        crate::eventually_on!(&[&handle.cell.stepped], || {
            handle
                .cell
                .view
                .load_full()
                .items
                .iter()
                .any(|item| {
                    matches!(
                        item.as_ref(),
                        ThreadItem::ToolCall { name, run, .. }
                            if name == "ask_user"
                                && matches!(&run.result, Some(mixdog_protocol::MaybeBlob::Inline(text)) if text.contains("Yes"))
                    )
                })
                .then_some(())
        })
        .await;

        fail.notify_one();
        crate::eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;

        let thread_id = handle.id.clone();
        drop(handle);
        drop(directory);

        let store2 = crate::session::tests::real_store(data.path()).await;
        let rig2 = Rig::new();
        let mut deps2 = rig2.deps_parts(store2);
        deps2.transcript = Arc::new(crate::session::transcript::RecordTranscript);
        deps2.feeds = Arc::new(CoreThreadFeeds::new(&mixdog_app_protocol::limits::Limits::default(), mixdog_rt::testing::tokens().cpu_interactive));
        let directory2 = SessionDirectory::new(Arc::new(deps2));
        let handle2 = directory2.open_handle(&thread_id, &mixdog_core_api::call::CallContext::internal("bg-fail-reload-test")).await.expect("reopen thread");
        let conn2 = mixdog_core_api::mock::MockConnection::new(ConnectionId(90), mixdog_core_api::mock::MockLimits::default());
        let Reply::Subscribe(reply2) = handle2
            .request(request(
                "thread/resume",
                json!({ "threadId": thread_id.as_str(), "window": { "lastItems": 32 }, "positionedWindow": true }),
                "op-bg-fail-reload",
            ))
            .await
            .expect("thread/resume reload")
        else {
            panic!("thread/resume subscribes");
        };
        let sub2 = mixdog_core_api::ids::SubscriptionId::from("sub-bg-fail-reload");
        let attached2 = mixdog_core_api::feed::subscribe(&reply2.feed, sub2.clone(), reply2.window, reply2.resume_from, &conn2).expect("attach reload");
        mixdog_core_api::sink::ConnectionSink::send_control_release(&conn2, bytes::Bytes::from_static(b"{}"), attached2.release).expect("release reload");
        let snapshot = conn2.drain_text_until(|frames| frames.iter().any(|f| f.contains("thread/snapshot"))).await.join("\n");
        assert!(snapshot.contains("Yes") && !snapshot.contains("background task"), "the failed turn keeps the settled answer: {snapshot}");
        reply2.feed.detach(sub2);
        drop(directory2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stop_after_uncommitted_provisional_tool_call_restores_prompt_and_withdraws_card() {
        let rig = Rig::new();
        rig.clock.0.store(30_000, SeqCst);

        let (started_tx, mut started_rx) = mpsc::unbounded_channel::<()>();
        let started_tx = Arc::new(std::sync::Mutex::new(Some(started_tx)));

        rig.set_script(Arc::new(move |run| {
            let started_tx = started_tx.clone();
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                run.port.item_started(provisional_call("call:abort1", "abort1", "read", json!({}))).await.expect("start");
                if let Some(tx) = started_tx.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                run.cancel.cancelled().await;
                let _ = run.port.queue_display_settled(Vec::new(), None).await;
                RunOutcome::Interrupted
            })
        }));

        let mut deps = rig.deps_parts(rig.store.clone());
        deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
        let directory = SessionDirectory::new(Arc::new(deps));
        let handle = start_thread(&directory).await;
        let ctx = || CallContext::connection(ConnectionId(1), mixdog_protocol::Origin::Local, CancellationToken::new());
        handle
            .request(CoreRequest {
                method: Method("turn/start"),
                params: json!({
                    "threadId": handle.id,
                    "opId": "op-start-restore",
                    "input": {
                        "prompt": "please inspect foo.rs",
                        "options": { "clientSubmissionId": "sub-restore-1" }
                    }
                }),
                op: Some(OpId::from("op-start-restore")),
                ctx: ctx(),
            })
            .await
            .expect("turn/start");

        assert_eq!(started_rx.recv().await, Some(()));
        crate::eventually_on!(&[&handle.cell.stepped], || {
            handle
                .cell
                .view
                .load_full()
                .items
                .iter()
                .any(|item| matches!(item.as_ref(), ThreadItem::ToolCall { id, .. } if id.as_str() == "call:abort1"))
                .then_some(())
        })
        .await;

        let stop_reply = handle.stop(Stop { turn: None, restore_prompt: None, submission_id: None, ctx: ctx() }).await.expect("stop");
        assert_eq!(stop_reply["aborted"], true);
        assert_eq!(
            stop_reply["restoreText"], "please inspect foo.rs",
            "uncommitted provisional ToolCallStart must NOT prevent Stop from restoring the user prompt"
        );
        assert_eq!(stop_reply["restoredSubmissionIds"], json!(["sub-restore-1"]));
        let frames = crate::eventually_on!(&[&handle.cell.stepped, &*rig.feeds.published], || {
            let frames = rig.feeds.frames(handle.id.as_str());
            frames.iter().any(|(_, method, _)| method == "turn/completed").then_some(frames)
        })
        .await;
        let withdrawn = frames.iter().position(|(_, method, params)| {
            method == "item/completed" && params["item"]["id"] == "call:abort1" && params["item"]["meta"]["ext"]["withdrawn"] == true
        });
        let completed = frames.iter().position(|(_, method, _)| method == "turn/completed");
        assert!(
            withdrawn.zip(completed).is_some_and(|(withdrawn, completed)| withdrawn < completed),
            "the stopped turn withdraws its uncommitted provisional tool card before it completes: {:?}",
            frames.iter().map(|(_, method, _)| method.as_str()).collect::<Vec<_>>()
        );
        drop(directory);
    }

    #[tokio::test(start_paused = true)]
    async fn provisional_tool_compat_rename_alias_keeps_single_card_across_commit() {
        let rig = Rig::new();
        rig.clock.0.store(12_000, SeqCst);
        let (stage_tx, mut stage_rx) = mpsc::unbounded_channel::<&'static str>();
        let (go_tx, go_rx) = mpsc::unbounded_channel::<()>();
        let steps = Arc::new(Mutex::new(Some((stage_tx, go_rx))));
        rig.set_script(Arc::new(move |run| {
            let steps = steps.clone();
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let Some((stage, mut go)) = steps.lock().unwrap().take() else {
                    return RunOutcome::Completed(Default::default());
                };
                run.port.item_started(provisional_call("call:call_synth", "call_synth", "grep", json!({}))).await.expect("synth start");
                let _ = stage.send("started");
                go.recv().await;

                // Compat rename completion reuses synthesized card id while carrying final call_id.
                run.port.item_started(provisional_call("call:call_synth", "call_real", "grep", json!({ "pattern": "foo" }))).await.expect("renamed done");
                let _ = stage.send("renamed");
                go.recv().await;

                run.port
                    .commit_item(ItemCommit {
                        iid: ItemId::from("itm_00000000000000000000000000000021"),
                        role: Some("assistant".into()),
                        model: true,
                        visible: true,
                        body: json!({
                            "role": "assistant",
                            "content": "",
                            "toolCalls": [{ "id": "call_real", "name": "grep", "arguments": { "pattern": "foo" } }],
                        }),
                        prompt: None,
                    })
                    .await
                    .expect("commit assistant");
                RunOutcome::Completed(Default::default())
            })
        }));

        let mut deps = rig.deps_parts(rig.store.clone());
        deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
        let directory = SessionDirectory::new(Arc::new(deps));
        let handle = start_thread(&directory).await;
        turn(&handle, "grep foo", "op-rename").await;

        let tool_cards = |handle: &crate::session::SessionHandle| -> Vec<ThreadItem> {
            handle.cell.view.load_full().items.iter().filter(|item| matches!(item.as_ref(), ThreadItem::ToolCall { .. })).map(|item| (**item).clone()).collect()
        };

        assert_eq!(stage_rx.recv().await, Some("started"));
        crate::eventually_on!(&[&handle.cell.stepped], || (tool_cards(&handle).len() == 1).then_some(())).await;

        rig.clock.0.store(12_400, SeqCst);
        go_tx.send(()).unwrap();
        assert_eq!(stage_rx.recv().await, Some("renamed"));
        crate::eventually_on!(&[&handle.cell.stepped], || {
            tool_cards(&handle)
                .first()
                .is_some_and(|card| matches!(card, ThreadItem::ToolCall { run, .. } if run.call_id.as_deref() == Some("call_real")))
                .then_some(())
        })
        .await;
        let cards = tool_cards(&handle);
        assert_eq!(cards.len(), 1, "compat rename must update synthesized card in place with no orphan");
        let ThreadItem::ToolCall { id, run, .. } = &cards[0] else { panic!("tool call") };
        assert_eq!(id.as_str(), "call:call_synth");
        assert_eq!(run.call_id.as_deref(), Some("call_real"));
        assert_eq!(run.started_at, Some(12_000));

        rig.clock.0.store(12_800, SeqCst);
        go_tx.send(()).unwrap();
        crate::eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;
        let cards = tool_cards(&handle);
        assert_eq!(cards.len(), 1, "committed renamed call keeps single card with no orphan");
        let ThreadItem::ToolCall { id, run, .. } = &cards[0] else { panic!("tool call") };
        assert_eq!(id.as_str(), "call:call_synth");
        assert_eq!(run.call_id.as_deref(), Some("call_real"));
        assert_eq!(run.started_at, Some(12_000));
        drop(directory);
    }

    #[tokio::test(start_paused = true)]
    async fn provisional_tool_reused_id_after_withdrawal_gets_fresh_timestamp() {
        let rig = Rig::new();
        rig.clock.0.store(30_000, SeqCst);
        let (stage_tx, mut stage_rx) = mpsc::unbounded_channel::<&'static str>();
        let (go_tx, go_rx) = mpsc::unbounded_channel::<()>();
        let steps = Arc::new(Mutex::new(Some((stage_tx, go_rx))));

        rig.set_script(Arc::new(move |run| {
            let steps = steps.clone();
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let Some((stage, mut go)) = steps.lock().unwrap().take() else {
                    return RunOutcome::Completed(Default::default());
                };
                // Attempt 1 emits a provisional start that is withdrawn before commit.
                run.port.item_started(provisional_call("call:retry1", "retry1", "read", json!({}))).await.expect("attempt 1 start");
                let _ = stage.send("first_started");
                go.recv().await;

                run.port.queue_display_settled(Vec::new(), None).await.expect("withdraw uncommitted");
                let _ = stage.send("withdrawn");
                go.recv().await;

                // Attempt 2 reuses the same call_id after withdrawal: must get a fresh start timestamp.
                run.port.item_started(provisional_call("call:retry1", "retry1", "read", json!({ "file_path": "r.rs" }))).await.expect("attempt 2 start");
                let _ = stage.send("retry_started");
                go.recv().await;

                run.port
                    .commit_item(ItemCommit {
                        iid: ItemId::from("itm_00000000000000000000000000000031"),
                        role: Some("assistant".into()),
                        model: true,
                        visible: true,
                        body: json!({
                            "role": "assistant",
                            "content": "",
                            "toolCalls": [{ "id": "retry1", "name": "read", "arguments": { "file_path": "r.rs" } }],
                        }),
                        prompt: None,
                    })
                    .await
                    .expect("commit retry assistant");
                RunOutcome::Completed(Default::default())
            })
        }));

        let mut deps = rig.deps_parts(rig.store.clone());
        deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
        let directory = SessionDirectory::new(Arc::new(deps));
        let handle = start_thread(&directory).await;
        turn(&handle, "read r.rs", "op-retry").await;

        let tool_cards = |handle: &crate::session::SessionHandle| -> Vec<ThreadItem> {
            handle.cell.view.load_full().items.iter().filter(|item| matches!(item.as_ref(), ThreadItem::ToolCall { .. })).map(|item| (**item).clone()).collect()
        };

        assert_eq!(stage_rx.recv().await, Some("first_started"));
        crate::eventually_on!(&[&handle.cell.stepped], || (tool_cards(&handle).len() == 1).then_some(())).await;
        let ThreadItem::ToolCall { run, meta, .. } = &tool_cards(&handle)[0] else { panic!("tool call") };
        assert_eq!(run.started_at, Some(30_000));
        assert_eq!(meta.at, Some(30_000));

        go_tx.send(()).unwrap();
        assert_eq!(stage_rx.recv().await, Some("withdrawn"));
        crate::eventually_on!(&[&handle.cell.stepped], || tool_cards(&handle).is_empty().then_some(())).await;

        rig.clock.0.store(35_000, SeqCst);
        go_tx.send(()).unwrap();
        assert_eq!(stage_rx.recv().await, Some("retry_started"));
        crate::eventually_on!(&[&handle.cell.stepped], || (tool_cards(&handle).len() == 1).then_some(())).await;
        let ThreadItem::ToolCall { run, meta, .. } = &tool_cards(&handle)[0] else { panic!("tool call") };
        assert_eq!(run.started_at, Some(35_000), "reused id after withdrawal must get fresh started_at");
        assert_eq!(meta.at, Some(35_000), "reused id after withdrawal must get fresh meta.at");

        rig.clock.0.store(36_000, SeqCst);
        go_tx.send(()).unwrap();
        crate::eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;
        let cards = tool_cards(&handle);
        assert_eq!(cards.len(), 1);
        let ThreadItem::ToolCall { run, meta, .. } = &cards[0] else { panic!("tool call") };
        assert_eq!(run.started_at, Some(35_000), "committed retry preserves fresh retry start timestamp");
        assert_eq!(meta.at, Some(35_000));
        drop(directory);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn provisional_tool_partial_rewind_preserves_pre_rewind_timestamps_on_reread() {
        let data = tempfile::tempdir().expect("data dir");
        let store = crate::session::tests::real_store(data.path()).await;
        let rig = Rig::new();
        let turn_num = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let turn_num_script = turn_num.clone();
        let (stage_tx, mut stage_rx) = mpsc::unbounded_channel::<&'static str>();
        let (go_tx, go_rx) = mpsc::unbounded_channel::<()>();
        let go_rx = Arc::new(tokio::sync::Mutex::new(go_rx));

        rig.set_script(Arc::new(move |run| {
            let n = turn_num_script.fetch_add(1, SeqCst);
            let stage_tx = stage_tx.clone();
            let go_rx = go_rx.clone();
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let (call_id, assistant_iid, result_iid) = match n {
                    0 => ("c_keep", "itm_00000000000000000000000000000041", "itm_00000000000000000000000000000042"),
                    1 => ("c_drop", "itm_00000000000000000000000000000043", "itm_00000000000000000000000000000044"),
                    _ => ("c_drop", "itm_00000000000000000000000000000045", "itm_00000000000000000000000000000046"),
                };
                run.port.item_started(provisional_call(&format!("call:{call_id}"), call_id, "read", json!({}))).await.expect("provisional start");
                let _ = stage_tx.send(call_id);
                let _ = go_rx.lock().await.recv().await;
                run.port
                    .commit_item(ItemCommit {
                        iid: ItemId::from(assistant_iid),
                        role: Some("assistant".into()),
                        model: true,
                        visible: true,
                        body: json!({
                            "role": "assistant",
                            "content": "",
                            "toolCalls": [{ "id": call_id, "name": "read", "arguments": { "file_path": "f.rs" } }],
                        }),
                        prompt: None,
                    })
                    .await
                    .expect("commit assistant");
                run.port
                    .commit_item(ItemCommit {
                        iid: ItemId::from(result_iid),
                        role: Some("tool".into()),
                        model: true,
                        visible: true,
                        body: json!({ "role": "tool", "toolCallId": call_id, "content": "ok" }),
                        prompt: None,
                    })
                    .await
                    .expect("commit result");
                RunOutcome::Completed(Default::default())
            })
        }));

        let mut deps = rig.deps_parts(store);
        deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
        deps.feeds = Arc::new(CoreThreadFeeds::new(&mixdog_app_protocol::limits::Limits::default(), mixdog_rt::testing::tokens().cpu_interactive));
        let directory = SessionDirectory::new(Arc::new(deps));
        let handle = start_thread(&directory).await;

        let run_provisional_turn = |prompt: &'static str, op: &'static str, expected_call: &'static str, start_ms: u64, commit_ms: u64| {
            let handle = handle.clone();
            let clock = rig.clock.clone();
            let go_tx = go_tx.clone();
            async move {
                clock.0.store(start_ms, SeqCst);
                turn(&handle, prompt, op).await;
                crate::eventually_on!(&[&handle.cell.stepped], || {
                    handle
                        .cell
                        .view
                        .load_full()
                        .items
                        .iter()
                        .any(|item| {
                            matches!(
                                item.as_ref(),
                                ThreadItem::ToolCall { id, run, .. }
                                    if id.as_str() == format!("call:{expected_call}") && run.started_at == Some(start_ms as i64)
                            )
                        })
                        .then_some(())
                })
                .await;
                clock.0.store(commit_ms, SeqCst);
                go_tx.send(()).unwrap();
                crate::eventually_on!(&[&handle.cell.stepped], || crate::session::tests::settled_idle(&handle).then_some(())).await;
            }
        };

        let t1 = run_provisional_turn("first turn", "op-t1", "c_keep", 40_000, 40_500);
        t1.await;
        assert_eq!(stage_rx.recv().await, Some("c_keep"));

        let t2 = run_provisional_turn("second turn", "op-t2", "c_drop", 50_000, 50_500);
        t2.await;
        assert_eq!(stage_rx.recv().await, Some("c_drop"));

        // Find the second user message to partially rewind back before turn 2 (preserving turn 1).
        let second_user_id = handle
            .cell
            .view
            .load_full()
            .items
            .iter()
            .filter_map(|item| match item.as_ref() {
                ThreadItem::UserMessage { id, .. } => Some(id.clone()),
                _ => None,
            })
            .nth(1)
            .expect("second user message");

        handle
            .request(request("thread/rewind", json!({ "threadId": handle.id, "opId": "op-rewind", "itemId": second_user_id }), "op-rewind"))
            .await
            .expect("partial rewind");
        crate::eventually_on!(&[&handle.cell.stepped], || {
            let view = handle.cell.view.load_full();
            let has_drop = view.items.iter().any(|item| matches!(item.as_ref(), ThreadItem::ToolCall { run, .. } if run.call_id.as_deref() == Some("c_drop")));
            (crate::session::tests::settled_idle(&handle) && !has_drop).then_some(())
        })
        .await;

        // Attach a positioned subscription after the rewind so its snapshot comes from the reread `self.tail`.
        let conn = mixdog_core_api::mock::MockConnection::new(ConnectionId(88), mixdog_core_api::mock::MockLimits::default());
        let Reply::Subscribe(reply) = handle
            .request(request(
                "thread/resume",
                json!({ "threadId": handle.id.as_str(), "window": { "lastItems": 32 }, "positionedWindow": true }),
                "op-pos-after-rewind",
            ))
            .await
            .expect("thread/resume after rewind")
        else {
            panic!("thread/resume subscribes");
        };
        let sub = mixdog_core_api::ids::SubscriptionId::from("sub-rewind");
        let attached = mixdog_core_api::feed::subscribe(&reply.feed, sub.clone(), reply.window, reply.resume_from, &conn).expect("attach");
        mixdog_core_api::sink::ConnectionSink::send_control_release(&conn, bytes::Bytes::from_static(b"{}"), attached.release).expect("release");
        let snap_raw = conn.drain_text_until(|frames| frames.iter().any(|f| f.contains("thread/snapshot"))).await;
        let snap_items: Vec<Value> = snap_raw
            .iter()
            .filter(|frame| !frame.starts_with("control:"))
            .filter_map(|frame| frame.split_once(':'))
            .filter_map(|(_, json)| serde_json::from_str::<Value>(json).ok())
            .filter(|frame| frame["method"] == "thread/snapshot")
            .filter_map(|frame| frame["params"]["window"]["added"].as_array().cloned())
            .flatten()
            .filter_map(|range| range["units"].as_array().cloned())
            .flatten()
            .filter_map(|unit| unit["items"].as_array().cloned())
            .flatten()
            .filter(|item| item["type"] == "toolCall")
            .collect();
        assert_eq!(snap_items.len(), 1, "only pre-rewind committed tool call survives partial rewind");
        assert_eq!(snap_items[0]["id"], "call:c_keep", "pre-rewind committed tool call keeps provisional id on reread");
        assert_eq!(snap_items[0]["run"]["startedAt"], 40_000, "pre-rewind committed tool call keeps original startedAt on reread");
        assert_eq!(snap_items[0]["meta"]["at"], 40_000, "pre-rewind committed tool call keeps original meta.at on reread");
        reply.feed.detach(sub);

        // Turn 3 reuses the rewound-away call id (`c_drop`): must be accepted and get its fresh timestamp (60_000).
        let t3 = run_provisional_turn("third turn", "op-t3", "c_drop", 60_000, 60_500);
        t3.await;
        assert_eq!(stage_rx.recv().await, Some("c_drop"));
        let reused_card = handle
            .cell
            .view
            .load_full()
            .items
            .iter()
            .find_map(|item| match item.as_ref() {
                ThreadItem::ToolCall { id, run, meta, .. } if run.call_id.as_deref() == Some("c_drop") => Some((id.clone(), run.started_at, meta.at)),
                _ => None,
            })
            .expect("reused post-rewind tool call card");
        assert_eq!(reused_card.0.as_str(), "call:c_drop");
        assert_eq!(reused_card.1, Some(60_000), "rewound-away call id must not inherit old pre-rewind timestamp");
        assert_eq!(reused_card.2, Some(60_000));
        drop(directory);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn provisional_tool_items_read_matches_item_completed_id() {
        let data = tempfile::tempdir().expect("data dir");
        let store = crate::session::tests::real_store(data.path()).await;
        let rig = Rig::new();
        rig.clock.0.store(50_000, SeqCst);

        let (stage_tx, mut stage_rx) = mpsc::unbounded_channel::<&'static str>();
        let (go_tx, go_rx) = mpsc::unbounded_channel::<()>();
        let steps = Arc::new(Mutex::new(Some((stage_tx, go_rx))));

        rig.set_script(Arc::new(move |run| {
            let steps = steps.clone();
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let Some((stage, mut go)) = steps.lock().unwrap().take() else {
                    return RunOutcome::Completed(Default::default());
                };
                // Ordinary provisional call and compat-renamed provisional call in one turn.
                run.port.item_started(provisional_call("call:read_ok", "read_ok", "read", json!({}))).await.expect("ordinary start");
                run.port.item_started(provisional_call("call:synth_1", "synth_1", "grep", json!({}))).await.expect("compat start");
                run.port.item_started(provisional_call("call:synth_1", "real_1", "grep", json!({ "pattern": "x" }))).await.expect("compat rename");
                let _ = stage.send("started");
                go.recv().await;

                run.port
                    .commit_item(ItemCommit {
                        iid: ItemId::from("itm_00000000000000000000000000000051"),
                        role: Some("assistant".into()),
                        model: true,
                        visible: true,
                        body: json!({
                            "role": "assistant",
                            "content": "",
                            "toolCalls": [
                                { "id": "read_ok", "name": "read", "arguments": { "file_path": "a.rs" } },
                                { "id": "real_1", "name": "grep", "arguments": { "pattern": "x" } }
                            ],
                        }),
                        prompt: None,
                    })
                    .await
                    .expect("commit assistant");
                RunOutcome::Completed(Default::default())
            })
        }));

        let mut deps = rig.deps_parts(store);
        deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
        let directory = SessionDirectory::new(Arc::new(deps));
        let handle = start_thread(&directory).await;

        let conn = mixdog_core_api::mock::MockConnection::new(ConnectionId(91), mixdog_core_api::mock::MockLimits::default());
        let Reply::Subscribe(reply) = handle
            .request(request("thread/resume", json!({ "threadId": handle.id.as_str(), "window": { "lastItems": 32 } }), "op-sub-read"))
            .await
            .expect("thread/resume")
        else {
            panic!("thread/resume subscribes");
        };
        let sub = mixdog_core_api::ids::SubscriptionId::from("sub-items-read");
        let attached = mixdog_core_api::feed::subscribe(&reply.feed, sub.clone(), reply.window, reply.resume_from, &conn).expect("attach");
        mixdog_core_api::sink::ConnectionSink::send_control_release(&conn, bytes::Bytes::from_static(b"{}"), attached.release).expect("release");
        let _ = conn.drain_text_until(|frames| frames.iter().any(|f| f.contains("thread/snapshot"))).await;

        turn(&handle, "read and grep", "op-items-read").await;
        assert_eq!(stage_rx.recv().await, Some("started"));
        crate::eventually_on!(&[&handle.cell.stepped], || {
            let view = handle.cell.view.load_full();
            let count = view.items.iter().filter(|item| matches!(item.as_ref(), ThreadItem::ToolCall { .. })).count();
            (count == 2).then_some(())
        })
        .await;

        rig.clock.0.store(50_500, SeqCst);
        go_tx.send(()).unwrap();
        let frames = conn.drain_text_until(|frames| frames.iter().filter(|f| f.contains("item/completed") && f.contains("\"toolCall\"")).count() >= 2).await;
        let completed_ids: Vec<String> = frames
            .iter()
            .filter(|frame| !frame.starts_with("control:"))
            .filter_map(|frame| frame.split_once(':'))
            .filter_map(|(_, json)| serde_json::from_str::<Value>(json).ok())
            .filter(|frame| frame["method"] == "item/completed" && frame["params"]["item"]["type"] == "toolCall")
            .filter_map(|frame| frame["params"]["item"]["id"].as_str().map(str::to_owned))
            .collect();
        assert_eq!(completed_ids, vec!["call:read_ok".to_owned(), "call:synth_1".to_owned()]);

        let Reply::Value(read_reply) = mixdog_core_api::ThreadDirectory::request(
            &directory,
            request("thread/items/read", json!({ "threadId": handle.id.as_str(), "itemIds": completed_ids }), "op-read-completed"),
        )
        .await
        .expect("thread/items/read must succeed for exact item/completed ids") else {
            panic!("thread/items/read returns value");
        };
        let items = read_reply["items"].as_array().expect("items array");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["id"], "call:read_ok");
        assert_eq!(items[0]["run"]["callId"], "read_ok");
        assert_eq!(items[0]["run"]["startedAt"], 50_000);
        assert_eq!(items[0]["meta"]["at"], 50_000);
        assert_eq!(items[1]["id"], "call:synth_1");
        assert_eq!(items[1]["run"]["callId"], "real_1");
        assert_eq!(items[1]["run"]["startedAt"], 50_000);
        assert_eq!(items[1]["meta"]["at"], 50_000);

        reply.feed.detach(sub);
        drop(directory);
    }

    #[tokio::test(start_paused = true)]
    async fn provisional_tool_encode_failure_does_not_block_retry_with_same_id() {
        struct FailFirstAssistantCodec {
            failed_once: std::sync::atomic::AtomicBool,
        }
        impl crate::session::seams::RecordCodec for FailFirstAssistantCodec {
            fn encode(
                &self,
                lane: &mixdog_rt::InLane<mixdog_rt::CpuInteractive>,
                record: &mixdog_store::schema::record::Record,
            ) -> Result<crate::session::seams::EncodedRecord, mixdog_core_api::CoreError> {
                if let mixdog_store::schema::record::Record::Item(item) = record
                    && item.role.as_ref().is_some_and(|role| role.as_str() == "assistant")
                    && !self.failed_once.swap(true, SeqCst)
                {
                    return Err(mixdog_core_api::CoreError::ItemTooLarge { limit: 0 });
                }
                crate::session::store::StoreCodec.encode(lane, record)
            }
        }

        let rig = Rig::new();
        rig.clock.0.store(70_000, SeqCst);
        let (stage_tx, mut stage_rx) = mpsc::unbounded_channel::<&'static str>();
        let (go_tx, go_rx) = mpsc::unbounded_channel::<()>();
        let steps = Arc::new(Mutex::new(Some((stage_tx, go_rx))));

        rig.set_script(Arc::new(move |run| {
            let steps = steps.clone();
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let Some((stage, mut go)) = steps.lock().unwrap().take() else {
                    return RunOutcome::Completed(Default::default());
                };
                // First commit fails during encode: must not poison committed_tool_calls.
                let first_commit = run
                    .port
                    .commit_item(ItemCommit {
                        iid: ItemId::from("itm_00000000000000000000000000000061"),
                        role: Some("assistant".into()),
                        model: true,
                        visible: true,
                        body: json!({
                            "role": "assistant",
                            "content": "",
                            "toolCalls": [{ "id": "enc_retry_1", "name": "read", "arguments": { "file_path": "x.rs" } }],
                        }),
                        prompt: None,
                    })
                    .await;
                assert!(first_commit.is_err(), "first assistant encode must fail");
                let _ = stage.send("encode_failed");
                go.recv().await;

                // Retry reuses the exact same tool call id: provisional start must be accepted (not silently dropped).
                run.port.item_started(provisional_call("call:enc_retry_1", "enc_retry_1", "read", json!({}))).await.expect("retry provisional start");
                let _ = stage.send("retry_started");
                go.recv().await;

                run.port
                    .commit_item(ItemCommit {
                        iid: ItemId::from("itm_00000000000000000000000000000062"),
                        role: Some("assistant".into()),
                        model: true,
                        visible: true,
                        body: json!({
                            "role": "assistant",
                            "content": "",
                            "toolCalls": [{ "id": "enc_retry_1", "name": "read", "arguments": { "file_path": "x.rs" } }],
                        }),
                        prompt: None,
                    })
                    .await
                    .expect("retry commit assistant");
                RunOutcome::Completed(Default::default())
            })
        }));

        let mut deps = rig.deps_parts(rig.store.clone());
        deps.codec = Arc::new(FailFirstAssistantCodec { failed_once: std::sync::atomic::AtomicBool::new(false) });
        deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
        let directory = SessionDirectory::new(Arc::new(deps));
        let handle = start_thread(&directory).await;
        turn(&handle, "read x.rs", "op-enc-fail").await;

        assert_eq!(stage_rx.recv().await, Some("encode_failed"));
        rig.clock.0.store(72_000, SeqCst);
        go_tx.send(()).unwrap();

        assert_eq!(stage_rx.recv().await, Some("retry_started"));
        crate::eventually_on!(&[&handle.cell.stepped], || {
            handle
                .cell
                .view
                .load_full()
                .items
                .iter()
                .any(|item| {
                    matches!(
                        item.as_ref(),
                        ThreadItem::ToolCall { id, run, .. } if id.as_str() == "call:enc_retry_1" && run.started_at == Some(72_000)
                    )
                })
                .then_some(())
        })
        .await;

        rig.clock.0.store(73_000, SeqCst);
        go_tx.send(()).unwrap();
        crate::eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;
        let card = handle
            .cell
            .view
            .load_full()
            .items
            .iter()
            .find_map(|item| match item.as_ref() {
                ThreadItem::ToolCall { id, run, meta, .. } if run.call_id.as_deref() == Some("enc_retry_1") => Some((id.clone(), run.started_at, meta.at)),
                _ => None,
            })
            .expect("committed retry tool call");
        assert_eq!(card.0.as_str(), "call:enc_retry_1");
        assert_eq!(card.1, Some(72_000));
        assert_eq!(card.2, Some(72_000));
        drop(directory);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn provisional_tool_evicted_renamed_card_reads_and_lists_without_item_not_found() {
        let rig = Rig::new();
        rig.clock.0.store(40_000, SeqCst);
        let _data = tempfile::tempdir().expect("data dir");
        let store = crate::session::tests::real_store(_data.path()).await;
        let (stage_tx, mut stage_rx) = mpsc::unbounded_channel::<&'static str>();
        let (go_tx, go_rx) = mpsc::unbounded_channel::<()>();
        let steps = Arc::new(Mutex::new(Some((stage_tx, go_rx))));

        rig.set_script(Arc::new(move |run| {
            let steps = steps.clone();
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let Some((stage, mut go)) = steps.lock().unwrap().take() else {
                    return RunOutcome::Completed(Default::default());
                };
                // Start with synthesized id, then rename in place to real provider id before committing.
                run.port.item_started(provisional_call("call:synth_evict", "synth_evict", "grep", json!({}))).await.expect("start");
                run.port.item_started(provisional_call("call:synth_evict", "real_evict", "grep", json!({ "pattern": "evict" }))).await.expect("rename");
                let _ = stage.send("started");
                go.recv().await;

                run.port
                    .commit_item(ItemCommit {
                        iid: ItemId::from("itm_00000000000000000000000000000071"),
                        role: Some("assistant".into()),
                        model: true,
                        visible: true,
                        body: json!({
                            "role": "assistant",
                            "content": "",
                            "toolCalls": [{ "id": "real_evict", "name": "grep", "arguments": { "pattern": "evict" } }],
                        }),
                        prompt: None,
                    })
                    .await
                    .expect("commit renamed tool call");
                // Commit additional messages to evict the renamed tool call out of `view.items` (cap = 2).
                for i in 0..4u8 {
                    run.port
                        .commit_item(ItemCommit {
                            iid: ItemId::from(format!("itm_0000000000000000000000000000007{}", i + 2)),
                            role: Some("assistant".into()),
                            model: true,
                            visible: true,
                            body: json!({ "role": "assistant", "content": format!("filler message {i}") }),
                            prompt: None,
                        })
                        .await
                        .expect("commit filler");
                }
                RunOutcome::Completed(Default::default())
            })
        }));

        let mut deps = rig.deps_parts(store);
        deps.limits.view_items = 2;
        deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
        let directory = SessionDirectory::new(Arc::new(deps));
        let handle = start_thread(&directory).await;
        turn(&handle, "evict renamed card", "op-evict").await;

        assert_eq!(stage_rx.recv().await, Some("started"));
        crate::eventually_on!(&[&handle.cell.stepped], || {
            handle
                .cell
                .view
                .load_full()
                .items
                .iter()
                .any(|item| matches!(item.as_ref(), ThreadItem::ToolCall { id, run, .. } if id.as_str() == "call:synth_evict" && run.call_id.as_deref() == Some("real_evict")))
                .then_some(())
        })
        .await;

        rig.clock.0.store(45_000, SeqCst);
        go_tx.send(()).unwrap();
        crate::eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;

        // Confirm the renamed card has genuinely left the bounded `view.items` sliding window.
        let view = handle.cell.view.load_full();
        assert!(
            !view.items.iter().any(|item| item.id().as_str() == "call:synth_evict"),
            "renamed tool card must be evicted from view.items before testing durable reads: {:?}",
            view.items
        );

        // `thread/items/read` with the exact `item/completed` id must succeed with original timestamps.
        let Reply::Value(read_reply) = mixdog_core_api::ThreadDirectory::request(
            &directory,
            request("thread/items/read", json!({ "threadId": handle.id.as_str(), "itemIds": ["call:synth_evict"] }), "op-evict-read"),
        )
        .await
        .expect("evicted renamed card must still resolve via thread/items/read") else {
            panic!("thread/items/read returns value");
        };
        let read_item = &read_reply["items"][0];
        assert_eq!(read_item["id"], "call:synth_evict");
        assert_eq!(read_item["run"]["callId"], "real_evict");
        assert_eq!(read_item["run"]["startedAt"], 40_000);
        assert_eq!(read_item["meta"]["at"], 40_000);

        // `thread/items/list` must also project the exact `item/completed` id and original timestamps.
        let Reply::Value(list_reply) = mixdog_core_api::ThreadDirectory::request(
            &directory,
            request("thread/items/list", json!({ "threadId": handle.id.as_str(), "limit": 20 }), "op-evict-list"),
        )
        .await
        .expect("thread/items/list succeeds") else {
            panic!("thread/items/list returns value");
        };
        let listed_tool =
            list_reply["data"].as_array().expect("data array").iter().find(|item| item["type"] == "toolCall").expect("evicted tool call present in items/list");
        assert_eq!(listed_tool["id"], "call:synth_evict");
        assert_eq!(listed_tool["run"]["callId"], "real_evict");
        assert_eq!(listed_tool["run"]["startedAt"], 40_000);
        assert_eq!(listed_tool["meta"]["at"], 40_000);

        // `thread/turns/list` with `itemsView: true` must agree too.
        let Reply::Value(turns_reply) = mixdog_core_api::ThreadDirectory::request(
            &directory,
            request("thread/turns/list", json!({ "threadId": handle.id.as_str(), "itemsView": true }), "op-evict-turns"),
        )
        .await
        .expect("thread/turns/list succeeds") else {
            panic!("thread/turns/list returns value");
        };
        let turn_tool = turns_reply["data"]
            .as_array()
            .expect("turns array")
            .iter()
            .flat_map(|turn| turn["items"].as_array().into_iter().flatten())
            .find(|item| item["type"] == "toolCall")
            .expect("evicted tool call present in turns/list");
        assert_eq!(turn_tool["id"], "call:synth_evict");
        assert_eq!(turn_tool["run"]["callId"], "real_evict");
        assert_eq!(turn_tool["run"]["startedAt"], 40_000);
        assert_eq!(turn_tool["meta"]["at"], 40_000);
        drop(directory);
    }

    #[tokio::test(start_paused = true)]
    async fn provisional_tool_partial_cut_commit_withdraws_unfinished_b_while_a_proceeds() {
        let rig = Rig::new();
        rig.clock.0.store(60_000, SeqCst);
        let (stage_tx, mut stage_rx) = mpsc::unbounded_channel::<&'static str>();
        let (go_tx, go_rx) = mpsc::unbounded_channel::<()>();
        let steps = Arc::new(Mutex::new(Some((stage_tx, go_rx))));

        rig.set_script(Arc::new(move |run| {
            let steps = steps.clone();
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let Some((stage, mut go)) = steps.lock().unwrap().take() else {
                    return RunOutcome::Completed(Default::default());
                };
                run.port.item_started(provisional_call("call:cut_a", "cut_a", "read", json!({ "file_path": "a.rs" }))).await.expect("start A");
                run.port.item_started(provisional_call("call:cut_b", "cut_b", "grep", json!({}))).await.expect("start B");
                let _ = stage.send("both_started");
                go.recv().await;

                // Partial-tool recovery commits assistant [A] alone while B was cut mid-stream.
                run.port
                    .commit_item(ItemCommit {
                        iid: ItemId::from("itm_00000000000000000000000000000081"),
                        role: Some("assistant".into()),
                        model: true,
                        visible: true,
                        body: json!({
                            "role": "assistant",
                            "content": "",
                            "toolCalls": [{ "id": "cut_a", "name": "read", "arguments": { "file_path": "a.rs" } }],
                        }),
                        prompt: None,
                    })
                    .await
                    .expect("commit A");
                let _ = stage.send("a_committed");
                go.recv().await;

                // Now A finishes executing and commits its result.
                run.port
                    .commit_item(ItemCommit {
                        iid: ItemId::from("itm_00000000000000000000000000000082"),
                        role: Some("tool".into()),
                        model: true,
                        visible: true,
                        body: json!({
                            "role": "tool",
                            "toolCallId": "cut_a",
                            "toolName": "read",
                            "content": "file contents",
                        }),
                        prompt: None,
                    })
                    .await
                    .expect("commit A result");
                RunOutcome::Completed(Default::default())
            })
        }));

        let mut deps = rig.deps_parts(rig.store.clone());
        deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
        let directory = SessionDirectory::new(Arc::new(deps));
        let handle = start_thread(&directory).await;
        turn(&handle, "partial cut", "op-partial-cut").await;

        assert_eq!(stage_rx.recv().await, Some("both_started"));
        crate::eventually_on!(&[&handle.cell.stepped], || {
            let view = handle.cell.view.load_full();
            let count = view.items.iter().filter(|item| matches!(item.as_ref(), ThreadItem::ToolCall { .. })).count();
            (count == 2).then_some(())
        })
        .await;

        rig.clock.0.store(61_000, SeqCst);
        go_tx.send(()).unwrap();
        assert_eq!(stage_rx.recv().await, Some("a_committed"));
        // Before A's result commits or turn closes, B must ALREADY be withdrawn while A remains active.
        crate::eventually_on!(&[&handle.cell.stepped], || {
            let frames = rig.feeds.frames(handle.id.as_str());
            let b_withdrawn = frames.iter().any(|(_, method, params)| {
                method == "item/completed"
                    && params["item"]["id"] == "call:cut_b"
                    && params["item"]["meta"]["status"] == "interrupted"
                    && params["item"]["meta"]["ext"]["withdrawn"] == true
            });
            let view = handle.cell.view.load_full();
            let b_gone = !view.items.iter().any(|item| item.id().as_str() == "call:cut_b");
            let a_present = view.items.iter().any(|item| item.id().as_str() == "call:cut_a");
            (b_withdrawn && b_gone && a_present).then_some(())
        })
        .await;

        rig.clock.0.store(62_000, SeqCst);
        go_tx.send(()).unwrap();
        crate::eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;
        let view = handle.cell.view.load_full();
        let tool_cards: Vec<_> = view
            .items
            .iter()
            .filter_map(|item| match item.as_ref() {
                ThreadItem::ToolCall { id, run, .. } => Some((id.as_str().to_owned(), run.call_id.clone(), run.started_at, run.result.is_some())),
                _ => None,
            })
            .collect();
        assert_eq!(tool_cards, vec![("call:cut_a".to_owned(), Some("cut_a".to_owned()), Some(60_000), true)]);
        drop(directory);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn provisional_tool_window_demand_refits_within_frame_budget_after_id_substitution() {
        let rig = Rig::new();
        rig.clock.0.store(80_000, SeqCst);
        let _data = tempfile::tempdir().expect("data dir");
        let store = crate::session::tests::real_store(_data.path()).await;
        let long_call_id = format!("long_{}", "z".repeat(1_024));
        let long_item_id = format!("call:{long_call_id}");
        let long_call_for_script = long_call_id.clone();
        let long_item_for_script = long_item_id.clone();
        let (stage_tx, mut stage_rx) = mpsc::unbounded_channel::<&'static str>();
        let (go_tx, go_rx) = mpsc::unbounded_channel::<()>();
        let steps = Arc::new(Mutex::new(Some((stage_tx, go_rx))));

        rig.set_script(Arc::new(move |run| {
            let steps = steps.clone();
            let long_call_id = long_call_for_script.clone();
            let long_item_id = long_item_for_script.clone();
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let Some((stage, mut go)) = steps.lock().unwrap().take() else {
                    return RunOutcome::Completed(Default::default());
                };
                // Commit padded assistant records (~15 KiB each) followed by a tool call with a long opaque call id
                // so the range crosses the 64 KiB frame budget.
                for i in 0..4u8 {
                    run.port
                        .commit_item(ItemCommit {
                            iid: ItemId::from(format!("itm_0000000000000000000000000000009{i}")),
                            role: Some("assistant".into()),
                            model: true,
                            visible: true,
                            body: json!({ "role": "assistant", "content": format!("pad-{i}-{}", "a".repeat(15_000)) }),
                            prompt: None,
                        })
                        .await
                        .expect("commit pad");
                }
                run.port.item_started(provisional_call(&long_item_id, &long_call_id, "read", json!({ "file_path": "big.rs" }))).await.expect("start long");
                let _ = stage.send("started");
                go.recv().await;
                run.port
                    .commit_item(ItemCommit {
                        iid: ItemId::from("itm_00000000000000000000000000000099"),
                        role: Some("assistant".into()),
                        model: true,
                        visible: true,
                        body: json!({
                            "role": "assistant",
                            "content": "",
                            "toolCalls": [{ "id": long_call_id, "name": "read", "arguments": { "file_path": "big.rs" } }],
                        }),
                        prompt: None,
                    })
                    .await
                    .expect("commit long");
                RunOutcome::Completed(Default::default())
            })
        }));

        let mut deps = rig.deps_parts(store);
        deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
        let feed_limits = mixdog_core_base::feed::FeedLimits { ring_bytes: 1 << 20, max_snapshot_bytes: 64 << 10 };
        deps.feeds = Arc::new(CoreThreadFeeds { limits: feed_limits, cpu: mixdog_rt::testing::tokens().cpu_interactive });
        let directory = SessionDirectory::new(Arc::new(deps));
        let handle = start_thread(&directory).await;

        turn(&handle, "budget check", "op-budget").await;
        assert_eq!(stage_rx.recv().await, Some("started"));
        crate::eventually_on!(&[&handle.cell.stepped], || {
            handle.cell.view.load_full().items.iter().any(|item| item.id().as_str() == long_item_id).then_some(())
        })
        .await;
        go_tx.send(()).unwrap();
        crate::eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;

        let limits =
            mixdog_core_api::mock::MockLimits { queue_bytes: 256 << 10, control_reserve_bytes: 64 << 10, max_snapshot_bytes: 64 << 10, ring_bytes: 1 << 20 };
        let conn = mixdog_core_api::mock::MockConnection::new(ConnectionId(92), limits);
        let Reply::Subscribe(reply) = handle
            .request(CoreRequest {
                ctx: CallContext::connection(ConnectionId(92), mixdog_protocol::Origin::Local, CancellationToken::new()),
                ..request("thread/resume", json!({ "threadId": handle.id.as_str(), "window": { "lastItems": 32 }, "positionedWindow": true }), "op-sub-budget")
            })
            .await
            .expect("thread/resume")
        else {
            panic!("thread/resume subscribes");
        };
        let budget = mixdog_core_api::feed::FeedSource::frame_budget(&*reply.feed);
        let sub = mixdog_core_api::ids::SubscriptionId::from("sub-budget");
        let attached = mixdog_core_api::feed::subscribe(&reply.feed, sub.clone(), reply.window, reply.resume_from, &conn).expect("attach");
        mixdog_core_api::sink::ConnectionSink::send_control_release(&conn, bytes::Bytes::from_static(b"{}"), attached.release).expect("release");
        let snap_frames = conn.drain_text_until(|frames| frames.iter().any(|f| f.contains("thread/snapshot"))).await;
        let snapshot: Value = snap_frames
            .iter()
            .filter_map(|f| f.split_once(':'))
            .filter_map(|(_, json)| serde_json::from_str::<Value>(json).ok())
            .find(|v| v["method"] == "thread/snapshot")
            .expect("thread/snapshot");
        let version = snapshot["params"]["window"]["windowVersion"].as_u64().expect("windowVersion");

        let set_req = CoreRequest {
            ctx: CallContext::connection(ConnectionId(92), mixdog_protocol::Origin::Local, CancellationToken::new()),
            ..request(
                "thread/window/set",
                json!({
                    "threadId": handle.id.as_str(),
                    "subscriptionId": "sub-budget",
                    "requestId": "req-budget-1",
                    "baseWindowVersion": version,
                    "want": {
                        "ranges": [{
                            "at": "before",
                            "position": "h1:0:itm_00000000000000000000000000000099",
                            "rows": 10
                        }],
                        "pinned": [],
                        "followTail": false
                    }
                }),
                "op-window-budget",
            )
        };
        handle.request(set_req).await.expect("thread/window/set succeeds within frame budget");

        let frames = conn.drain_text_until(|frames| frames.iter().any(|f| f.contains("thread/window/changed"))).await;
        let changed_frame = frames.iter().rev().find(|f| f.contains("thread/window/changed")).expect("thread/window/changed frame");
        let (_, payload) = changed_frame.split_once(':').expect("prefixed frame");
        assert!(payload.len() <= budget, "positioned thread/window/changed frame ({} bytes) must stay within transport budget ({budget} bytes)", payload.len());
        assert!(payload.contains(&long_item_id), "fitted window still carries the substituted opaque call id");
        reply.feed.detach(sub);
        drop(directory);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn provisional_tool_cold_resume_publishes_call_id_and_items_read_accepts_both() {
        let rig = Rig::new();
        rig.clock.0.store(40_000, SeqCst);
        let _data = tempfile::tempdir().expect("data dir");
        let store = crate::session::tests::real_store(_data.path()).await;
        let (stage_tx, mut stage_rx) = mpsc::unbounded_channel::<&'static str>();
        let (go_tx, go_rx) = mpsc::unbounded_channel::<()>();
        let steps = Arc::new(Mutex::new(Some((stage_tx, go_rx))));
        let canonical_iid = "itm_00000000000000000000000000000081";

        rig.set_script(Arc::new(move |run| {
            let steps = steps.clone();
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let Some((stage, mut go)) = steps.lock().unwrap().take() else {
                    return RunOutcome::Completed(Default::default());
                };
                run.port.item_started(provisional_call("call:synth_cold", "synth_cold", "read", json!({}))).await.expect("start");
                run.port.item_started(provisional_call("call:synth_cold", "real_cold", "read", json!({ "file_path": "cold.rs" }))).await.expect("rename");
                let _ = stage.send("started");
                go.recv().await;
                run.port
                    .commit_item(ItemCommit {
                        iid: ItemId::from(canonical_iid),
                        role: Some("assistant".into()),
                        model: true,
                        visible: true,
                        body: json!({
                            "role": "assistant",
                            "content": "",
                            "toolCalls": [{ "id": "real_cold", "name": "read", "arguments": { "file_path": "cold.rs" } }],
                            "meta": { "transcript": { "at": 45_000 } }
                        }),
                        prompt: None,
                    })
                    .await
                    .expect("commit assistant");
                RunOutcome::Completed(Default::default())
            })
        }));

        let mut deps = rig.deps_parts(store.clone());
        deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
        let directory = SessionDirectory::new(Arc::new(deps));
        let handle = start_thread(&directory).await;
        let thread_id = handle.id.clone();
        turn(&handle, "cold resume check", "op-cold").await;
        assert_eq!(stage_rx.recv().await, Some("started"));
        crate::eventually_on!(&[&handle.cell.stepped], || {
            handle
                .cell
                .view
                .load_full()
                .items
                .iter()
                .any(|item| matches!(item.as_ref(), ThreadItem::ToolCall { id, run, .. } if id.as_str() == "call:synth_cold" && run.call_id.as_deref() == Some("real_cold")))
                .then_some(())
        })
        .await;
        rig.clock.0.store(45_000, SeqCst);
        go_tx.send(()).unwrap();
        crate::eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;
        drop(handle);
        drop(directory);

        // Cold resume from a brand-new SessionDirectory sharing only the durable store (`directory.rs::open` -> `items_as`).
        let rig2 = Rig::new();
        let mut deps2 = rig2.deps_parts(store);
        deps2.transcript = Arc::new(crate::session::transcript::RecordTranscript);
        let directory2 = SessionDirectory::new(Arc::new(deps2));
        let resumed = directory2.open_handle(&thread_id, &CallContext::internal("cold-resume-test")).await.expect("cold resume open");
        let view = resumed.cell.view.load_full();
        let cold_tool = view
            .items
            .iter()
            .find_map(|item| match item.as_ref() {
                ThreadItem::ToolCall { id, run, meta, .. } if run.call_id.as_deref() == Some("real_cold") => Some((id.clone(), run.started_at, meta.at)),
                _ => None,
            })
            .expect("cold-resumed view must contain the tool call");
        assert_eq!(cold_tool.0.as_str(), "call:synth_cold", "cold resume must publish call:* id, not canonical itm_*");
        assert_eq!(cold_tool.1, Some(40_000), "cold resume must preserve original startedAt");
        assert_eq!(cold_tool.2, Some(40_000), "cold resume must preserve original meta.at");

        // `thread/items/read` must accept BOTH the cold-resumed `call:*` id AND the canonical `itm_*` id.
        let Reply::Value(read_reply) = mixdog_core_api::ThreadDirectory::request(
            &directory2,
            request("thread/items/read", json!({ "threadId": thread_id.as_str(), "itemIds": ["call:synth_cold", canonical_iid] }), "op-cold-read"),
        )
        .await
        .expect("thread/items/read must accept both call:* and canonical itm_* ids") else {
            panic!("thread/items/read returns value");
        };
        let items = read_reply["items"].as_array().expect("items array");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["id"], "call:synth_cold");
        assert_eq!(items[1]["id"], "call:synth_cold");
        assert_eq!(items[0]["run"]["startedAt"], 40_000);
        drop(resumed);
        drop(directory2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn provisional_tool_items_list_byte_budget_counts_full_substituted_arguments() {
        let rig = Rig::new();
        rig.clock.0.store(70_000, SeqCst);
        let _data = tempfile::tempdir().expect("data dir");
        let store = crate::session::tests::real_store(_data.path()).await;
        let steps = Arc::new(Mutex::new(true));

        rig.set_script(Arc::new(move |run| {
            let steps = steps.clone();
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                if !std::mem::replace(&mut *steps.lock().unwrap(), false) {
                    return RunOutcome::Completed(Default::default());
                }
                for i in 0..10u8 {
                    let call_id = format!("big_call_{i}");
                    let item_id = format!("call:{call_id}");
                    let payload = "z".repeat(4_096);
                    run.port.item_started(provisional_call(&item_id, &call_id, "write", json!({}))).await.expect("start");
                    run.port
                        .commit_item(ItemCommit {
                            iid: ItemId::from(format!("itm_000000000000000000000000000000c{i}")),
                            role: Some("assistant".into()),
                            model: true,
                            visible: true,
                            body: json!({
                                "role": "assistant",
                                "content": "",
                                "toolCalls": [{ "id": call_id, "name": "write", "arguments": { "content": payload } }],
                            }),
                            prompt: None,
                        })
                        .await
                        .expect("commit big tool call");
                }
                RunOutcome::Completed(Default::default())
            })
        }));

        let mut deps = rig.deps_parts(store);
        deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
        let directory = SessionDirectory::new(Arc::new(deps));
        let handle = start_thread(&directory).await;
        turn(&handle, "byte budget check", "op-bytes").await;
        crate::eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;

        // With 10 substituted ~4 KiB tool rows (+ 1 user row = 11 rows) and byteBudget=5000,
        // full argument bytes exceed 5000 on the 2nd row so paging must stop at MIN_ROWS (8),
        // NOT return all 11 rows (which happened when summary display_row bytes overwrote row.bytes).
        let Reply::Value(list_reply) = mixdog_core_api::ThreadDirectory::request(
            &directory,
            request("thread/items/list", json!({ "threadId": handle.id.as_str(), "limit": 50, "byteBudget": 5_000 }), "op-bytes-list"),
        )
        .await
        .expect("thread/items/list succeeds") else {
            panic!("thread/items/list returns value");
        };
        let data = list_reply["data"].as_array().expect("data array");
        assert_eq!(data.len(), 8, "byteBudget=5000 must clamp substituted 4 KiB tool rows to MIN_ROWS (8), got {}", data.len());
        assert_eq!(list_reply["hasOlder"], true);
        drop(directory);
    }

    #[test]
    fn strip_ephemeral_approval_media_removes_snapshot_favicon_and_thumbnails_from_persisted_records() {
        let mut browser_params = json!({
            "action": "upload",
            "request": {
                "id": "b1",
                "url": "https://app.example/upload",
                "pageTitle": "Upload Photos",
                "favicon": "data:image/png;base64,iVBORw0KGgo=",
                "snapshot": { "dataUrl": "data:image/jpeg;base64,/9j/4AAQ", "width": 640, "height": 360 },
                "files": [
                    { "name": "a.png", "path": "/proj/a.png", "size": 100, "outside": false, "thumbnail": "data:image/jpeg;base64,/9j/4AAQ" },
                    { "name": "b.txt", "path": "/proj/b.txt", "size": 50, "outside": false }
                ]
            }
        });
        let live_browser = browser_params.clone();
        super::strip_ephemeral_approval_media(&mut browser_params);
        assert!(live_browser["request"].get("snapshot").is_some(), "live server request keeps snapshot");
        assert_eq!(browser_params["request"]["pageTitle"], json!("Upload Photos"));
        assert!(browser_params["request"].get("snapshot").is_none());
        assert!(browser_params["request"].get("favicon").is_none());
        assert!(browser_params["request"]["files"][0].get("thumbnail").is_none());
        assert_eq!(browser_params["request"]["files"][0]["name"], json!("a.png"));

        let mut handoff_params = json!({
            "kind": "takeover",
            "takeover": {
                "surface": "browser",
                "pageTitle": "Sign in",
                "favicon": "data:image/png;base64,iVBORw0KGgo=",
                "snapshot": { "dataUrl": "data:image/jpeg;base64,/9j/4AAQ", "width": 640, "height": 360 }
            },
            "card": {
                "kind": "takeover",
                "takeover": {
                    "surface": "browser",
                    "pageTitle": "Sign in",
                    "favicon": "data:image/png;base64,iVBORw0KGgo=",
                    "snapshot": { "dataUrl": "data:image/jpeg;base64,/9j/4AAQ", "width": 640, "height": 360 }
                },
                "secret": {
                    "surface": "browser",
                    "pageTitle": "Password",
                    "favicon": "data:image/png;base64,iVBORw0KGgo=",
                    "snapshot": { "dataUrl": "data:image/jpeg;base64,/9j/4AAQ", "width": 640, "height": 360 }
                }
            }
        });
        super::strip_ephemeral_approval_media(&mut handoff_params);
        for slot in [&handoff_params["takeover"], &handoff_params["card"]["takeover"], &handoff_params["card"]["secret"]] {
            assert!(slot.get("snapshot").is_none());
            assert!(slot.get("favicon").is_none());
            assert!(slot.get("pageTitle").is_some());
        }
    }
}

/// The live card of `item` while it is an uncommitted provisional call (stamped `provisional`, no result yet).
fn provisional_card<'a>(live: &'a [super::state::LiveItem], item: &mixdog_core_api::ids::ItemId) -> Option<&'a super::state::LiveItem> {
    live.iter().find(|live| {
        matches!(&live.item, ThreadItem::ToolCall { id, output: None, run, meta, .. }
            if id == item && run.result.is_none() && meta.ext.get("provisional") == Some(&Value::Bool(true)))
    })
}

fn assistant_record_has_call_id(record: &Record, call_id: &str) -> bool {
    let Record::Item(item) = record else { return false };
    if !item.role.as_ref().is_some_and(|role| role.as_str() == "assistant") {
        return false;
    }
    let Slot::Inline(body) = &item.body else { return false };
    ["toolCalls", "tool_calls"].into_iter().any(|key| {
        body.get(key).and_then(Value::as_array).is_some_and(|calls| calls.iter().any(|call| call.get("id").and_then(Value::as_str) == Some(call_id)))
    })
}
