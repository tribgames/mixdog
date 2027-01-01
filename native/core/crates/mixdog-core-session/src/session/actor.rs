type EncodedBundle = (EncodedRecord, Vec<SharedShown>, Option<Record>, Vec<Arc<ThreadItem>>);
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
use super::completions;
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
use super::pending;
use super::prompt_history;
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
use super::state::SharedShown;
use super::state::ShownRef;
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

/// The notice a safety refusal ends a turn with (`completeTurn`, `turn.mjs`); the desktop translates it by this text.
const REFUSAL_NOTICE: &str = "The model refused to respond (safety refusal) — retry or rephrase your prompt.";

mod approvals;
mod compaction_reminder;
#[cfg(test)]
mod cut_call_tests;
mod display_rows;
mod draft;
#[cfg(test)]
mod early_result_tests;
mod failure;
mod goal;
#[cfg(test)]
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test setup")]
mod head_follow_tests;
mod lifecycle;
mod loop_state;
mod mutation;
pub(in crate::session) use mutation::user_title;
pub(in crate::session) use mutation::user_titled_keys;
mod offload_prune;
pub(in crate::session) use offload_prune::prune_stored;
mod owner_opens;
mod producer;
mod project_move;
#[cfg(test)]
mod prompt_start_tests;
mod prompts;
#[cfg(test)]
mod provisional_tool_call_tests;
mod publication;
mod queue;
#[cfg(test)]
mod race_tests;
mod recovery;
mod release;
mod run_end;
mod run_shown;
#[cfg(test)]
mod show_rule_tests;
mod status;
#[cfg(test)]
mod step_publication_tests;
mod turn_end_amend;
mod turn_ops;
mod turn_start;
pub use turn_start::continues_work;
mod undo_ops;
mod units;
mod work_stop;

/// The header key of the session's saved provider state (Node `session.providerState`).
const PROVIDER_STATE: &str = "providerState";
/// The note that ends a frame: it tells a phone to show what came before it, and changes nothing the view holds.
const FRAME_NOTE: &str = "thread/frame";
/// The notes of a streaming reply, which change an in-progress item's text at most: published without rebuilding the view
/// ([`SessionActor::publish_notes`]), as a note of [`LIVE_FIGURES`] alone is.
const STREAMING_NOTES: [&str; 3] = ["item/agentMessage/delta", "item/reasoning/textDelta", FRAME_NOTE];
/// The spinner's counts of the reply streaming now.
const LIVE_FIGURES: [&str; 2] = ["liveCall", "liveOutputTokens"];
/// How long, and over how many frames, a stream may run on the last view before it is rebuilt. The time counts only while a
/// subscription follows the feed; the frames bound what the feed keeps for the next one in any case.
const VIEW_DEFER_MS: i64 = 250;
const VIEW_DEFER_FRAMES: usize = 256;
/// What the desktop host throws when the runtime refuses a rename (`session-host-lifecycle.ts:228`).
const SESSION_NOT_AVAILABLE: &str = "Session is not available.";
/// What the desktop host throws for a title that is empty once normalized (`session-host-lifecycle.ts:226`).
const SESSION_TITLE_INVALID: &str = "Session title is invalid.";
/// What Node's IPC and remote methods threw for a title `sessionDisplayName` refuses (`ipc-validation.ts:1043`); with the
/// Node host gone the core is the first place a phone's rename is checked.
const TITLE_INVALID: &str = "title is invalid.";

/// How long a thread nobody watches may sit quiet before it unloads: one nobody ever watched, or one its last subscriber
/// left (`retainedAt`). Codex unloads a thread nobody follows after 60 s (`thread_unload_delay`); a loaded thread holds its
/// window, feed ring and model context, and reopening one reads only its newest window, whatever the history's length.
pub(super) const IDLE_EVICT: Duration = Duration::from_secs(60);
/// The same for a bot's home thread: its routines fire into it every few minutes, and each unload releases its MCP scope and
/// sends its context to memory, so it keeps the longer delay between fires.
pub(super) const BOT_HOME_IDLE_EVICT: Duration = Duration::from_secs(10 * 60);
/// How long a thread nobody watches stays loaded when its route writes idle summaries, so a summary due within it runs
/// before the thread unloads.
pub(super) const IDLE_PREP_RETAIN: Duration = Duration::from_secs(10 * 60);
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

/// `item/completed` of an item a history row shows. `texts`: the streamed texts the row's record took that it shows none of.
fn item_completed(thread: &ThreadId, row: &ItemRecord, item: &ThreadItem, texts: Vec<mixdog_core_api::ids::ItemId>) -> Note {
    Note::new(
        "item/completed",
        &ItemNotificationParams {
            thread_id: thread.clone(),
            turn_id: TurnId::from(row.turn.as_ref().map_or("", |turn| turn.as_str())),
            item: item.clone(),
            room_view: None,
            texts,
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
    /// The record takes the header's context reading away: a route change resets it for the new model.
    reading_reset: bool,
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
            reading_reset: matches!(record, Record::Meta(MetaRecord { change: Slot::Inline(change), .. })
                if change.set.get("lastContextTokens").and_then(Value::as_f64) == Some(0.0)),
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
    pub context_rev: u64,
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
}

/// The refusal of what a pending undo blocks.
fn undo_pending() -> CoreError {
    super::undo::undo_error(mixdog_protocol::UndoErrorCode::UndoPending, "An undo operation is pending on this thread.")
}

/// The refusal of a start an undo claimed the thread from.
fn undo_cancelled() -> CoreError {
    coded("session", TURN_STOPPED, "Cancelled by undo.")
}

/// The refusal of a start whose queued work left the queue before it ran ([`SessionActor::left_queue`]).
fn left_queue_refusal() -> CoreError {
    coded("session", TURN_STOPPED, "The queued entry left the queue before the turn started.")
}

/// The header a fork of a thread starts from. It is a conversation of its own: the external agent's session, any pending undo,
/// the open turn loop and the compaction asked for stay the source's.
pub(super) fn fork_header(source: &Header) -> Header {
    let mut header = source.clone();
    for key in
        [super::turn_ops::AGENT_SESSION, super::undo::PENDING_UNDO_KEY, super::undo::RETAINED_UNDO_KEY, super::turn_loop::HEADER_KEY, turn_ops::COMPACTION_OWED]
    {
        header.shift_remove(key);
    }
    header
}

pub(super) fn history_conflict() -> CoreError {
    CoreError::PreconditionFailed {
        precondition: mixdog_core_api::error::Precondition::Revision {
            expected: "unchanged history".into(),
            actual: "history changed or has pending writes".into(),
        },
    }
}

/// The idle summary's timer, or the host task it started: ended when dropped, so a closed or unloaded thread sends none.
struct IdlePrepTask(tokio::task::JoinHandle<()>);

impl Drop for IdlePrepTask {
    fn drop(&mut self) {
        self.0.abort();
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
    const ORDER: [&str; 20] = [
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
        "fromSession",
        "fromName",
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
    /// The holds of the queued sends it took, by entry, until it ends ([`SessionActor::hold_taken_sends`]).
    sends: Vec<(String, mixdog_core_api::work_provenance::WorkLease)>,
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
    /// Only check-ins on commands that still run started it.
    check_in: bool,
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
    /// The header before the run's first compaction, once one is stored: what a prompt handed back takes its count, time
    /// and context reading from.
    before_compaction: Option<Arc<Header>>,
    /// When the run began (`askStartedAt`) and the input row's `meta.transcript` (`transcriptMeta`): what a
    /// failure record that no end item states is built from.
    started_at: i64,
    /// The start of the loop the run belongs to ([`super::turn_loop`]).
    loop_started_at: i64,
    /// The run's waits on the person, which its elapsed time leaves out ([`SessionActor::follow_person_wait`]).
    paused: super::spinner::Paused,
    transcript: Value,
    /// The turn's review: its end names the checkpoint the review records under.
    review: super::turn_snapshot::TurnSnapshot,
    /// What the turn's stream and cards counted, for the live end of a failure.
    live: super::live_end::LiveCounts,
    /// `completionVerb` (`pickDoneVerb(stats.turns)` at `beginTurn`).
    verb: &'static str,
    /// The spinner's `liveCall` (`turn-live-call.mjs`).
    live_call: super::live_call::LiveCall,
    /// The spinner's `liveOutputTokens`.
    live_output: super::live_call::LiveOutput,
    /// The session's input and output tokens as the turn began (`turn.inputBaseline`, `turn.outputBaseline`).
    tokens_at_start: (u64, u64),
    /// The session's speed sums as the turn began ([`super::stats::SessionStats::speed_sums`]): the turn's own are what grew
    /// since, the spinner's `turnSpeed`.
    speed_at_start: (f64, f64),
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
    /// The turn's waits on the person, which its elapsed time leaves out.
    paused_ms: i64,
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
    /// The turn ended with nothing to say, which nobody asked it to ([`mixdog_agent::response::Termination::Quiet`]).
    quiet: bool,
    /// The route the turn started with (`turn.routeMeta`).
    route_meta: &'a serde_json::Map<String, Value>,
    /// The turn's last model row: the final reply, whose completion names the turn's verb.
    last: Option<&'a ItemRecord>,
    started_at: i64,
    /// The turn's waits on the person, which its elapsed time leaves out.
    paused_ms: i64,
    /// How the turn's end leaves its loop.
    turn_loop: super::turn_loop::LoopEnd,
    /// The input row's `meta.transcript` (`transcriptMeta`).
    transcript: &'a Value,
    live: &'a mut super::live_end::LiveCounts,
    changes: Option<&'a mixdog_protocol::TurnEndChanges>,
}

/// A coded notice's `code`, `params` and non-blank `detail`, written into the toast or transcript row that shows it.
fn notice_fields(row: &mut Value, notice: &mixdog_agent::env::NoticePayload) {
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
                PromptPart::Text { text: Some(text), attachment_ref: None, attachment_reference: None, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect(),
    }
}

/// [`prompt_text`] of a queue entry's `message`.
fn message_text(message: Value) -> String {
    serde_json::from_value::<PromptContent>(message).map(|prompt| prompt_text(&TurnInput { prompt, options: None })).unwrap_or_default()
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
        // Only what a person typed ever goes back to a composer.
        if !super::pending::is_persons_entry(&queued.entry) {
            return Self { id: queued.qid.clone(), ..Self::default() };
        }
        Self::of_prompt(queued.qid.clone(), &queued.entry)
    }

    /// [`Self::of`] for a prompt already known to be a person's.
    pub(super) fn of_prompt(id: String, entry: &Value) -> Self {
        // `entry.text` is `promptDisplayText(content, options)` (`entry-shape.mjs:17`): the display text when it is not blank, so
        // a composer's chip tokens come back though the intake turned the pasted texts they name into stored parts
        // (`materializePromptSubmission`); else the prompt's text, less the captions its images come back with.
        let shown = entry.pointer("/options/displayText").and_then(Value::as_str).filter(|text| !mixdog_js::js_trim(text).is_empty());
        let written = || match &entry["message"] {
            Value::Array(parts) => Value::Array(super::restore_hydrate::without_captions(parts, None).into_iter().cloned().collect()),
            message => message.clone(),
        };
        let text = shown.map_or_else(|| message_text(written()), str::to_owned);
        let files = entry["message"].as_array().map(|parts| parts.iter().filter(|part| part["type"] == "file").cloned().collect()).unwrap_or_default();
        let pasted_images = entry.pointer("/options/pastedImages").cloned();
        let image_positions = super::prompt_submission::sent_image_positions(&entry["message"], pasted_images.as_ref().unwrap_or(&Value::Null));
        Self { id, text, pasted_images, pasted_texts: entry.pointer("/options/pastedTexts").cloned(), image_positions, files }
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

use mixdog_js::truthy;

/// `mergePastedField`: the entries' maps in one, an entry's falsy value skipped; `null` when empty.
fn merged_pasted(taken: &[Taken], field: impl Fn(&Taken) -> Option<&Value>) -> Value {
    let mut out = serde_json::Map::new();
    for entry in taken {
        let Some(Value::Object(map)) = field(entry) else { continue };
        for (key, buffer) in map {
            if truthy(buffer) {
                out.insert(key.clone(), buffer.clone());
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
    /// card when the card gates admit it. `expect_notification` is true only when a matching
    /// [`Self::TaskNotification`] is queued behind it.
    CompletionCard {
        content: String,
        meta: Value,
        expect_notification: bool,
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
    /// What the installs of the session's new worktree say as they run (`SetupEvent::to_value`).
    WorktreeSetup(Value),
    /// `TaskNotifier`: a detached job of this thread finished.
    TaskNotification {
        surface: String,
        task_id: String,
        status: String,
        text: String,
        /// What the completion's card shows beyond `text` (`completion_card_text`): stored beside it, never sent to the model.
        card: Option<Value>,
        /// `Some(ORIGIN_CHANNEL)`: a channel notification, queued as an entry of its own
        /// (unique id, no execution) through this same path.
        origin: Option<&'static str>,
        /// The bot-chain hop of the turn that started the job (0: none): the entry carries it as `transcriptMeta.hop`.
        hop: u32,
        /// The notice starts a turn of an idle thread: the thread was loaded when the job finished, or was opened for one that
        /// wakes it all the same (a channel's, an agent's report).
        live: bool,
        /// Answered once the queued entry is durable (Node's `settlePendingMessageWrites` after
        /// `enqueuePendingMessage`), or once the same entry, already queued, is.
        durable: Option<oneshot::Sender<Result<(), RunError>>>,
        /// The report's hold on the turn loops waiting on its job: the entry it queues keeps it while it runs unasked.
        hold: Option<mixdog_core_api::work_provenance::WorkLease>,
        /// Keeps the thread loaded until this is taken.
        loaded: super::control::NoticeHold,
    },
    /// An agent status signal (`agent_activity.rs`): `named`, the job board's, a job of this thread was added or finished;
    /// otherwise one from a source that names no session.
    AgentActivity {
        named: bool,
    },
    /// The usage figures of a session moved; `owns`: of an agent of this thread ([`SessionDirectory::session_figures`]).
    AgentFigures {
        owns: bool,
    },
    /// Work this thread launched, or descended from work it did, stopped holding its turn loop `at`, or the thread was
    /// published and may have missed such a release while it loaded ([`super::turn_loop`]).
    LoopWorkReleased {
        at: Option<i64>,
    },
    /// Generations of this thread ended that queued completions may have waited for ([`mixdog_tools::exec::WakeHub::gather`]).
    /// `restart`: they were an earlier run's, cut with it; it is answered once no completion waits in the stored queue for a
    /// wake, and dropped where one still does as the thread unloads.
    GenerationsEnded {
        restart: Option<oneshot::Sender<()>>,
        loaded: Option<super::control::NoticeHold>,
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
        /// The compaction's own cancel: once aborted (a turn took over from a given-up clear), its result is not applied.
        cancel: Option<mixdog_agent::cancel::Cancel>,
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
    #[cfg(test)]
    Listened(oneshot::Sender<Vec<(String, Option<String>)>>),
    /// The idle deadline, come now: a test on the real clock does not wait out [`IDLE_EVICT`]. The unload is decided as the
    /// deadline's is: a thread that is watched, working or busy stays.
    #[cfg(any(test, feature = "test-support"))]
    IdleDue,
    /// [`Inbox::IdleDue`] for a caller that waits for the decision: answered once the thread stays loaded or has left the
    /// directory (an archive of a tree lets go of what it opened before the next tree starts).
    IdleRelease(oneshot::Sender<()>),
    /// Cold-record release: unloads an idle thread only if no `for_use` open promoted it.
    ColdRelease(oneshot::Sender<()>),
    /// A cold record open was promoted to `for_use`: start its deferred display and Goal work.
    PromotedForUse,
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

/// A crashed run's id, what it left, the end it is closed with when it stores its end as a record, and the reminders its stored
/// message told.
pub(crate) type RecoveredRun = (String, super::seams::CrashedRows, Option<serde_json::Map<String, Value>>, super::prompt_notice::Revisions);

/// State-change update to apply durably to stored `turndone` rows.
pub(crate) enum TurnChangesPatch {
    Checkpoint { checkpoint_id: String, changes: Option<mixdog_protocol::TurnEndChanges> },
    ClearAll,
}

/// Results of lane jobs the actor submitted.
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
    /// The entries the stored queue of `worker` holds ([`SessionActor::check_earlier_sends`]).
    WorkerQueueRead {
        worker: ThreadId,
        queue: Result<Vec<String>, CoreError>,
    },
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
        reply: producer::SteerTakeReply,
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
    /// A native steering commit with its rows' facts read.
    SteerCommitFacts {
        place: u64,
        turn: TurnId,
        attempt_id: super::run::AttemptId,
        prepared: Result<Vec<(ItemCommit, RowFacts)>, CoreError>,
        ack: oneshot::Sender<Result<(), RunError>>,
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
    /// The rows a starting turn waits for were posted, or the wait ended ([`SessionActor::end_owed_post`]).
    OwedPosted(Box<InputStart>),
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
    /// Whether the context of a thread held to be damaged there reads whole now ([`SessionActor::check_context`]).
    ContextChecked {
        check: u64,
        reads: bool,
    },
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
    /// The idle thread's cache is about to expire: its background summary starts, unless a turn started since (`.0`, the
    /// arm's generation).
    IdlePrepDue(u64),
    /// The meter answered for the idle summary of generation `.0`: `.1`, the context is worth one.
    IdlePrepChecked(u64, bool),
    /// The meter answered at the end of a bot's turn: `.1`, its context is worth arming the idle summary of generation `.0`.
    IdlePrepWorth(u64, bool),
    /// The claim window of the desktop request `id` ended.
    SetupUiExpired(String),
    /// `retainedRetryInput()` for a `turn/retryFailed` that passed its first gates.
    RetryChecked {
        op: Option<OpId>,
        tx: Waiter,
        key: String,
        retained: Option<super::quota_lane::Retained>,
        provenance: Option<Value>,
        /// A person asked for the retry from a connection.
        by_user: bool,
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
    cancel: Option<mixdog_agent::cancel::Cancel>,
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
    /// A person asked for the resume from a connection (Retry).
    by_user: bool,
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
    pub(super) input_ready_at: Option<i64>,
    /// The card of a skill call that stands from the call on ([`super::live_end::SKILL_SHOWN`]).
    pub(super) skill_shown: bool,
}

impl ProvisionalToolIdentity {
    fn of(id: &mixdog_core_api::ids::ItemId, started_at: Option<i64>, meta: &mixdog_protocol::ItemMeta) -> Self {
        Self {
            item_id: id.clone(),
            started_at,
            at: meta.at,
            input_ready_at: meta.ext.get("inputReadyAt").and_then(Value::as_i64),
            skill_shown: meta.ext.contains_key(super::live_end::SKILL_SHOWN),
        }
    }

    /// A stored call's card takes the id and the start times its provisional card showed.
    pub(super) fn stamp(&self, id: &mut mixdog_core_api::ids::ItemId, started_at: &mut Option<i64>, meta: &mut mixdog_protocol::ItemMeta) {
        *id = self.item_id.clone();
        if self.started_at.is_some() {
            *started_at = self.started_at;
        }
        if self.at.is_some() {
            meta.at = self.at;
        }
        if let Some(ready) = self.input_ready_at {
            meta.ext.insert("inputReadyAt".into(), Value::from(ready));
        }
        if self.skill_shown {
            meta.ext.insert(super::live_end::SKILL_SHOWN.into(), Value::Bool(true));
        }
    }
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
    /// Frames published since the view was last built ([`Self::publish_notes`] defers the view across a streaming reply), and
    /// when it was built.
    deferred_frames: usize,
    view_built_ms: i64,
    /// The thread's list row as the last view showed it, with the header and the archive's answer it was made from.
    shown_row: Option<(std::sync::Weak<Header>, Option<f64>, Arc<mixdog_protocol::ThreadSummary>)>,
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
    /// The last handoff left units behind for want of room in the durability lane: the next goes once there is some.
    short_of_room: bool,
    /// The callers of the repair under way ([`Ctl::Repair`]); empty while none is.
    repairs: Vec<Waiter>,
    /// The checks of a damaged context started so far: only the newest one's answer counts.
    context_checks: u64,
    /// [`Inbox::WritesLanded`] waiters, each with the last entry accepted before it: answered once every record up to that
    /// entry is stored, or with the next failed barrier.
    writes_landed: Vec<(u64, oneshot::Sender<Result<(), RunError>>)>,
    /// The line of unit reads (`units.rs`), and whether one is being read.
    unit_jobs: std::collections::VecDeque<units::UnitJob>,
    unit_reading: bool,
    /// The text items of the running turn that settled before a tool call or a thought ([`RunShown::TextSettled`]), and its
    /// thoughts that wait for their response's row ([`RunShown::ThoughtSettled`]): at the turn's close, one no record of the
    /// turn holds is stored as a record of its own.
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
    /// The cards no call of a retry takes when the running attempt is cut in them ([`Self::pass_cards`]).
    passed_cards: Vec<mixdog_core_api::ids::ItemId>,
    /// The text of a cut attempt is committed next: no message of its retry, so the cards it was cut in stay.
    cut_text_due: bool,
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
    /// The arm of the idle thread's background summary: bumped by each arm and each turn start, so a timer or meter read
    /// of an earlier one starts nothing.
    /// Shared with the host's summary task, which asks it right before the fork starts.
    idle_prep: Arc<std::sync::atomic::AtomicU64>,
    /// The timer, or the host's summary task once it runs.
    idle_prep_timer: Option<IdlePrepTask>,
    /// An idle summary was armed since the last turn start, rewind or compaction: its timer, or the summary it started.
    idle_prep_armed: bool,
    /// A person wrote here since the host last took up an idle summary: a bot's chat is armed for one only then. Cleared by
    /// the host's task as its fork starts, so one a turn put off stays owed.
    rest_owed: Arc<std::sync::atomic::AtomicBool>,
    /// The idle clock of a primary thread (armed at [`IDLE_EVICT`]) may still take the rest of [`IDLE_PREP_RETAIN`] once,
    /// while an idle summary is armed, before it unloads.
    idle_evict_extend: bool,
    /// The admitted start that already attempted a pre-switch compaction.
    pre_switch_compacted: Option<String>,
    /// Even the absence of a pending pick is frozen across the asynchronous start gates.
    admitted_pick: Option<(String, Option<Value>)>,
    /// The core's hold on new turn starts ([`SessionDeps::start_hold`]), read once where a start is decided: a client's
    /// `turn/start` ([`Self::turn_start`]) and a queue drain ([`Self::drain_gated`]). An in-core start waited it out before it
    /// was admitted (`SessionHandle::turn_start`).
    start_hold: watch::Receiver<StartHold>,
    /// Moves once the core stops: what the session only waits for no longer keeps the core.
    core_stop: watch::Receiver<bool>,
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
    /// Who waits to hear that the wake a restart owed this thread was taken ([`Inbox::GenerationsEnded`]).
    restart_wakes: Vec<oneshot::Sender<()>>,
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
    /// The secret ask answered by taking its page over, and its run, until the call's takeover card is open ([`Self::hold_handover`]).
    handover: Option<(TurnId, ApprovalAsk)>,
    /// By detached call id: the provisional result row a failed turn recorded its completion on, and that completion,
    /// which the call's final result carries over ([`Self::settle_detached_result`]).
    detached_failures: std::collections::HashMap<String, (ItemRecord, Value)>,
    /// Opened from the store, not yet resumed: the first resume drains the restored queue.
    restored_queue: bool,
    /// A client resumed it in this process.
    resumed: bool,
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
    /// The Goal's last decision found work it waits for: the end of that work decides it again, so it keeps the thread loaded.
    goal_waiting: bool,
    /// A person's Retry revived the Goal with no retry turn of its own: the continuation it decides next is theirs.
    goal_retried_by_user: bool,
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
    /// Ends the wait of the starting turn for the rows owed before it ([`Self::post_owed`]).
    owed_post: Option<CancellationToken>,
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
    /// A continuation was asked for while that check or a decision ran: it is decided once the check is back, or again when the
    /// decision found work to wait for.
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
    /// Records wait in memory because the disk was full at their last save, for the runs to see ([`RunPort::disk_full`]).
    disk_full: Arc<std::sync::atomic::AtomicBool>,
    /// While they do: when they are saved again, with nothing else asking for it.
    save_retry_at: Option<tokio::time::Instant>,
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
    settling_retries: Vec<(Option<OpId>, Waiter, String, bool)>,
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
    /// Told when the questions of other sessions this runtime shows moved ([`Self::show_handed_questions`]).
    handed_moved: Arc<tokio::sync::Notify>,
    /// Last field: decrements the directory's live-actor count only after all actor-owned state drops.
    _lifetime: super::residency::ActorLifetimeGuard,
}

/// The runtimes started in this process: each actor's identity is the next count.
static RUNTIMES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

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

/// The durability lane has room for one unit, or is gone.
async fn lane_room(lane: &mpsc::Sender<ToDurability>) {
    let _ = lane.reserve().await;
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
        lifetime: super::residency::ActorLifetimeGuard,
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
            core_stop: cell.stop_latches.core_stop(),
            cell,
            feed,
            deferred_frames: 0,
            view_built_ms: 0,
            shown_row: None,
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
            short_of_room: false,
            repairs: Vec::new(),
            context_checks: 0,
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
            passed_cards: Vec::new(),
            cut_text_due: false,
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
            idle_prep: Arc::default(),
            idle_prep_timer: None,
            idle_prep_armed: false,
            rest_owed: Arc::default(),
            idle_evict_extend: false,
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
            restart_wakes: Vec::new(),
            stats,
            steer_marked: Vec::new(),
            sending_steers: Default::default(),
            next_steer_attempt: 1,
            steer_attempts: Default::default(),
            abort_ended: Default::default(),
            detached: Default::default(),
            handover: None,
            detached_failures: Default::default(),
            restored_queue: false,
            resumed: false,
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
            goal_waiting: false,
            goal_retried_by_user: false,
            settling: false,
            settling_wake: false,
            agent_done: Vec::new(),
            completed_reasons: None,
            starting: false,
            owed_post: None,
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
            disk_full: Arc::default(),
            save_retry_at: None,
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
            handed_moved: Arc::default(),
            deps,
            _lifetime: lifetime,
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
                // Ahead of what may end the damage (a stored compaction, a check that reads whole), so it is not told after its
                // end. A thread that closes leaves it be: a close that is undone takes it then.
                () = self.cell.context_unreadable.notified(), if !self.deleting && !self.tombstoned && !self.cell.closed.load(SeqCst) => {
                    self.stepping();
                    self.context_unreadable();
                }
                go = mark_go(&mut self.delete_mark), if marking => { self.stepping(); self.mark_deleted(go.ok()) }
                Some(msg) = self.ch.dur_rx.recv() => { self.stepping(); self.on_durability(msg) }
                Some(done) = self.jobs_rx.recv() => { self.stepping(); self.on_job(done) }
                () = lane_room(&self.ch.dur_tx), if self.short_of_room => self.stepping(),
                // The core's hold moved while a queue drain waits on it: the pump below drains once it is open (a release, a
                // cancelled drain).
                Ok(()) = self.start_hold.changed(), if self.drain_held => self.stepping(),
                Ok(()) = self.core_stop.changed() => self.stepping(),
                () = self.handed_moved.notified() => { self.stepping(); self.show_handed_questions() }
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
                _ = sleep_until(self.save_retry_at), if self.save_retry_at.is_some() => {
                    self.stepping();
                    self.save_retry_at = None;
                    self.retry_due |= self.outbox.has_failed_writes();
                }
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
            if self.follow_person_wait() {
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
            if self.owed_post.is_some() && self.start_ended() {
                self.end_owed_post();
            }
            self.hold_core_while_busy();
            self.answer_restart_wakes();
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
                self.manual_compact_due = self.projected.header.contains_key(turn_ops::COMPACTION_OWED);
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
        self.deps.runtime_hooks.started(&self.id, self.runtime, self.handed_moved.clone());
        self.show_handed_questions();
        self.load_persisted_prompts();
        self.publish_undo_scope();
        // An open loop the header kept is let go of now when nothing holds it any more (what died with an earlier process).
        self.adopt_earlier_work();
        self.settle_idle_loop();
        self.pump();
        self.cell.queue_holds_work.store(self.queue_holds_work(), SeqCst);
        self.cell.restored_queue.store(self.restored_queue, SeqCst);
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
        self.cell.restored_queue.store(self.restored_queue, SeqCst);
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
        // A question nobody will answer any more leaves the chats that show a copy of it.
        let unanswered: Vec<ApprovalId> = self.book.open_requests().map(|(aid, _)| aid).collect();
        for aid in unanswered {
            self.settle_question(aid, &ApprovalResolution::Interrupted { at: self.deps.clock.now_ms() });
        }
        self.deps.runtime_hooks.stopped(&self.id, self.runtime);
        self.deps.snapshots.runtime_stopped(&self.id);
        // What its background summaries spent reaches the usage log as a run's summaries do: no run will bill it now.
        let (spent, header) = (self.deps.gateway_usage.clone(), self.acked.header.clone());
        self.deps.compaction.close_prep(&self.id, Box::new(move |spends| spent.record_summaries(&header, &spends)));
        let usage = self.deps.gateway_usage.clone();
        tokio::spawn(async move { usage.settle().await });
        let stopped = self.unload_stopped.take();
        self.cell.stepped.notify_waiters();
        drop(self);
        if let Some(stopped) = stopped {
            let _ = stopped.send(());
        }
    }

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

    fn accept_record_with_final(
        &mut self,
        record: Record,
        class: Class,
        display: Display,
        notes: Vec<Note>,
        mut effects: Vec<Effect>,
        turn_final: bool,
    ) -> u64 {
        // A queued host submission taken off unrun is settled once its removal is written: its sender waits on this answer,
        // and a removal rolled back leaves the entry to run.
        if let Record::Queue(queue) = &record
            && queue.action == QueueAction::Dequeue
            && queue.reason == Some(DequeueReason::Cancelled)
            && let Some(submission) = self
                .projected
                .queue
                .iter()
                .find(|q| q.qid == queue.qid.as_str())
                .and_then(|q| q.entry.pointer("/options/clientSubmissionId"))
                .and_then(Value::as_str)
            && let Some(start) = self.cell.routine_starts.lock().unwrap_or_else(|p| p.into_inner()).remove(submission)
        {
            effects.push(Effect::SettleStart(submission.to_owned(), Box::new(start)));
        }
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
        // What comes between a cut attempt and its retry and is no part of either: the cards it was cut in do not outlast it.
        if rows_leave
            || moves.route
            || matches!(&*record, Record::ModelSwitch(_))
            || matches!(&*record, Record::Item(item) if shown && item.visible && item.role.as_ref().is_some_and(|role| role.as_str() == "user"))
        {
            self.pass_cards();
        }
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
            self.deps.wakes.forget_given(&self.id);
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
        if moves.reading_reset && self.stats.outdated() {
            let context = mixdog_app_protocol::v2::thread::ThreadContext { stats: Some(self.stats.json(self.turns_closed)), ..Default::default() };
            self.accept_view_after(Some(entry), Change::Section(Section::Context(context)), Vec::new(), Vec::new());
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
        // With nothing else on its way to the header, the projected one is the live one, and stays it with this change.
        let alone = (self.usage_unsaved.is_none() || Arc::ptr_eq(&self.cell.header.load(), &self.projected.header))
            && !self.outbox.changes().any(super::state::moves_header);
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
        if alone {
            self.cell.header.store(self.projected.header.clone());
            self.cell.note_route();
        } else {
            self.publish_live_header();
        }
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
            Change::ItemStarted { turn, mut item, mut name } => {
                if let ThreadItem::ToolCall { name: tool, input, meta, .. } = &mut item {
                    match super::live_end::skill_card(tool, Some(input), self.deps.builtin_skills.as_ref(), std::path::Path::new(&self.cwd())) {
                        Some(false) => return,
                        Some(true) => drop(meta.ext.insert(super::live_end::SKILL_SHOWN.into(), Value::Bool(true))),
                        None => {}
                    }
                }
                if let ThreadItem::ToolCall { id, run, meta, .. } = &mut item {
                    if let Some(call_id) = run.call_id.as_deref()
                        && (self.early_results.contains_key(call_id)
                            || self.tool_call_committed_or_in_flight(call_id)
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
                    if run.call_id.is_some() {
                        let shown = self.shown_card(id);
                        name = Some(std::mem::replace(id, shown));
                    }
                    // The card now carries the subject of the arguments the model completed: a preview would only go back.
                    self.tool_args.forget(id);
                    let mut replaced_call_id: Option<String> = None;
                    // A card a cut attempt left is told with the times of the call that takes it.
                    let existing = self
                        .projected
                        .live
                        .iter()
                        .find_map(|live| match &live.item {
                            ThreadItem::ToolCall { id: live_id, run: live_run, meta: live_meta, .. } if live_id == id && !is_cut_card(&live.item) => {
                                if live_run.call_id != run.call_id {
                                    replaced_call_id = live_run.call_id.clone();
                                }
                                Some(ProvisionalToolIdentity::of(live_id, live_run.started_at, live_meta))
                            }
                            _ => None,
                        })
                        .or_else(|| run.call_id.as_deref().and_then(|cid| self.provisional_tool_identities.get(cid)).cloned());
                    if let Some(old_call_id) = replaced_call_id {
                        self.provisional_tool_identities.remove(&old_call_id);
                    }
                    let now = self.deps.clock.now_ms();
                    run.live = Some(true);
                    run.completed_count = Some(0);
                    run.started_at = existing.as_ref().and_then(|prior| prior.started_at).or(run.started_at).or(Some(now));
                    meta.at = existing.as_ref().and_then(|prior| prior.at).or(meta.at).or(Some(now));
                    if !meta.ext.contains_key("inputStreaming") {
                        let ready = existing.and_then(|prior| prior.input_ready_at).unwrap_or(now);
                        meta.ext.insert("inputReadyAt".into(), Value::from(ready));
                    }
                    meta.turn_id.get_or_insert_with(|| turn.clone());
                    meta.ext.insert("provisional".into(), Value::Bool(true));
                    if let Some(call_id) = run.call_id.as_deref() {
                        self.provisional_tool_identities.insert(call_id.to_owned(), ProvisionalToolIdentity::of(id, run.started_at, meta));
                    }
                    for note in &mut notes {
                        if note.method == "item/started" {
                            *note = Note::new(
                                "item/started",
                                &ItemNotificationParams {
                                    thread_id: self.id.clone(),
                                    turn_id: turn.clone(),
                                    item: item.clone(),
                                    room_view: None,
                                    texts: Vec::new(),
                                },
                            );
                        }
                    }
                }
                Change::ItemStarted { turn, item, name }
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
                                    Some(ProvisionalToolIdentity::of(id, run.started_at, meta))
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
                    Record::Item(logged) if logged.visible => deps
                        .transcript
                        .items_as(lane, logged, end)
                        .into_iter()
                        .filter_map(|shown| match shown {
                            Shown::Item(item) => Some(item),
                            Shown::Update(_) => None,
                        })
                        .collect(),
                    _ => Vec::new(),
                };
                if !provisional_calls.is_empty() {
                    for item in &mut unit {
                        if let ThreadItem::ToolCall { id, run, meta, .. } = item
                            && let Some(identity) = run.call_id.as_deref().and_then(|cid| provisional_calls.get(cid))
                        {
                            identity.stamp(id, &mut run.started_at, meta);
                        }
                    }
                }
                if live
                    && turn_final
                    && let Some(ThreadItem::AgentMessage { meta, .. }) = unit.iter_mut().rev().find(|item| matches!(item, ThreadItem::AgentMessage { .. }))
                {
                    meta.ext.insert("turnFinal".into(), json!(true));
                }
                let unit: Vec<Arc<ThreadItem>> = unit.into_iter().map(Arc::new).collect();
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
                                    identity.stamp(id, &mut run.started_at, meta);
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
                let shown: Vec<SharedShown> = shown
                    .into_iter()
                    .map(|entry| match entry {
                        Shown::Item(item) => {
                            let shared = unit.iter().find(|u| u.id() == item.id() && ***u == item).cloned().unwrap_or_else(|| Arc::new(item));
                            SharedShown::Item(shared)
                        }
                        Shown::Update(item) => SharedShown::Update(Arc::new(item)),
                    })
                    .collect();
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
            JobDone::EarlyShown { place, .. }
            | JobDone::CommitFacts { place, .. }
            | JobDone::CommitUnread { place, .. }
            | JobDone::SteerCommitFacts { place, .. } => Some(*place),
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
                self.accept_view(Change::PromptPersisted(prompt_history::shared(persisted)), Vec::new())
            }
            JobDone::Archived(ordinals) => self.show_archived(ordinals),
            JobDone::UnitsRead(read) => self.units_read(*read),
            JobDone::WorkerQueueRead { worker, queue } => self.worker_queue_read(&worker, queue),
            JobDone::PromptFlushed { list, unwritten } => {
                if let Some(list) = list {
                    let list = self.redacted_prompts(&list);
                    self.accept_view(Change::PromptPersisted(prompt_history::shared(list)), Vec::new());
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
                if !self.draft_fenced() {
                    self.retry_due |= self.outbox.encoded_behind_held();
                }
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
                    self.note_committed_texts(&item);
                }
                self.mark_committing(&turn, &item);
                self.commit_with_facts(turn, item, turn_final, facts, ack);
            }
            JobDone::SteerCommitFacts { turn, attempt_id, prepared, ack, .. } => {
                self.finish_native_steer_commit(turn, attempt_id, prepared, ack);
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
            JobDone::InputFacts(start) => self.post_owed(start),
            JobDone::OwedPosted(start) => self.owed_posted(start),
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
                    self.compaction_paid();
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
            JobDone::UndoFlightEnded => self.undo_flight_ended(),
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
            JobDone::IdlePrepDue(generation) => self.idle_prep_due(generation),
            JobDone::IdlePrepChecked(generation, worth) => self.idle_prep_checked(generation, worth),
            JobDone::IdlePrepWorth(generation, worth) => self.idle_prep_worth(generation, worth),
            JobDone::SetupUiExpired(id) => self.setup_ui_settled(&id),
            JobDone::RetryChecked { op, tx, key, retained, provenance, by_user } => self.retry_checked(op, tx, key, retained, provenance, by_user),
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
            JobDone::ContextChecked { check, reads } => self.context_checked(check, reads),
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

    /// A response commits as one message under its first segment's id, whose rows are its segments' (`meta.segments`): each
    /// of them is this commit's ([`Self::committed_texts`]).
    fn note_committed_texts(&mut self, item: &ItemCommit) {
        let segments = item.body.pointer("/meta/segments").and_then(Value::as_array).into_iter().flatten();
        let named = segments.filter_map(|segment| segment.get("id").and_then(Value::as_str)).map(mixdog_core_api::ids::ItemId::from);
        self.committed_texts.extend(std::iter::once(item.iid.clone()).chain(named));
    }

    fn lookup_answered(&mut self, id: String, req: CoreRequest, tx: Waiter, found: Result<Option<Value>, CoreError>) {
        self.submission_lookup = None;
        match found {
            Ok(Some(answer)) => {
                self.submissions.remember(&id, answer.clone());
                self.take_up_known(&id);
                self.answer_op(&req, tx, answer);
            }
            Ok(None) => {
                self.submission_looked = Some(id);
                if let Err((error, tx)) = self.mutation(req, tx) {
                    let _ = tx.send(Err(error));
                }
                self.submission_looked = None;
            }
            Err(error) => self.fail_op(&req, tx, error),
        }
    }

    fn encode_done(&mut self, id: u64, result: Result<EncodedBundle, CoreError>) {
        match result {
            Ok((encoded, shown, stored, unit)) => {
                if let Some(entry) = self.outbox.get_mut(id)
                    && let Change::Record { display, .. } = &mut entry.change
                    && !shown.is_empty()
                {
                    *display = Display::Shared(shown);
                }
                self.outbox.encoded(id, encoded, stored, unit);
            }
            Err(error) => {
                self.fail_unit(id, &error);
                self.rebuild_projected();
            }
        }
        // A record that could not be encoded holds back what is behind it no more, as one that was.
        if self.outbox.has_unsaved() || self.outbox.awaits_retry() {
            self.retry_due = true;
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
        if !self.pending_undo_blocking()
            && !self.tombstoned
            && self.acked.header.get("closed") != Some(&Value::Bool(true))
            && !self.compaction_refused()
            && std::mem::take(&mut self.compact_scheduled)
        {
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
            self.forget_retry();
            self.wake_undo_idle_waiters();
            self.refuse_start(reply, &undo_cancelled());
            return;
        }
        self.wake_undo_idle_waiters();
        self.retry_provenance = Some(provenance);
        self.retry_prior = prior;
        self.start_run_with(DeferredStart { input, body, op_ref, reply, prompt, wake, retried: false, work });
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

    /// The thread's list row. Making it reads the whole header and writes a catalog row: it is made again only for another
    /// header (a weak handle to the last one keeps its address from being given to another) or another archive stamp.
    fn list_row(&mut self) -> Arc<mixdog_protocol::ThreadSummary> {
        let header = &self.acked.header;
        let archived_at = self.deps.archive.resolve(self.id.as_str(), header.get("archivedAt")).archived_at;
        if let Some((of, at, row)) = &self.shown_row
            && std::ptr::eq(of.as_ptr(), Arc::as_ptr(header))
            && *at == archived_at
        {
            return row.clone();
        }
        let resolved = super::archive_trees::resolved_header(&self.deps.archive, self.id.as_str(), header);
        let row = Arc::new(self.deps.transcript.summary(&self.id, &resolved));
        self.shown_row = Some((Arc::downgrade(header), archived_at, row.clone()));
        row
    }

    fn view(&mut self) -> SessionView {
        let row = self.list_row();
        let mut view = SessionView::build(self.feed_id.clone(), row, &self.acked, self.storage(), self.items_with_previews());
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
        self.publish_takeover();
        let shown = self.book.shown();
        if self.cell.shown_approval.load().as_ref().map(|request| request.id) != shown.map(|request| request.id) {
            self.cell.shown_approval.store(shown.cloned().map(Arc::new));
            self.cell.live_changed();
            // `runtime.subscribe`: a state change its watchers read (a send's approval wait).
            self.cell.shown_changed.send_modify(|seq| *seq += 1);
        }
    }

    fn settle_save_notice(&self, was_outstanding: bool) {
        if was_outstanding && !self.save_risk.outstanding() {
            tracing::info!(session = self.id.as_str(), "the conversation save failure is resolved: the session's warning is withdrawn");
            self.deps.notices.save_resolved(self.id.as_str());
        }
    }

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
            Ctl::View(reply) => {
                let _ = reply.send(self.current_view());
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
            // A resume also drains what the thread holds queued now, a completion it was opened for among it.
            Ctl::Resumed => {
                // The view coming restarts the idle clock (`addSubscriber`'s `onViewersChange`, `idleClock.refresh`): an unload the
                // deadline decided before the client's attach is counted is void ([`Self::idle_checked`]).
                self.arm_idle_evict();
                self.arm_rest();
                self.arm_agent_idle();
                let refresh_cancelled = self.sync_resumed_tools();
                self.resumed = true;
                let restored = std::mem::take(&mut self.restored_queue);
                if !refresh_cancelled && (restored || self.manual_compact_due || self.queue_holds_work()) {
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
            Ctl::Repair(tx) => self.repair_requested(tx),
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
                let abort = mixdog_agent::cancel::Abort::core_stop(self.id.as_str());
                self.cell.abort_compaction(&abort);
                // Node's exit drain: what a failed write left is written once more, in accept order.
                self.shutting_down = true;
                self.retry_due |= self.outbox.awaits_retry();
                if let Some(run) = &self.run {
                    run.cancel.abort_with(&abort);
                }
                self.signal_all_attempts_stop_or_end();
                let _ = done.send(self.close_work("exit"));
            }
        }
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
                        Some(ProvisionalToolIdentity::of(id, run.started_at, meta))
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
            if let Some(ready) = identity.input_ready_at {
                entry.insert("inputReadyAt".into(), Value::from(ready));
            }
            if identity.skill_shown {
                entry.insert(super::live_end::SKILL_SHOWN.into(), Value::Bool(true));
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
            let cwd = self.cwd();
            if let Some(run) = self.run.as_mut() {
                run.live.tool_batch(calls, self.deps.builtin_skills.as_ref(), std::path::Path::new(&cwd), now);
            }
            self.publish_live(None);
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
                let mut effects = producer::transcribed(&record);
                effects.push(Effect::ItemAck(ack));
                let entry = self.accept_record_with_final(record, Class::Normal, display, Vec::new(), effects, turn_final);
                if let Some(call) = drafted {
                    self.draft_results.insert(entry, (turn.as_str().to_owned(), call));
                }
                if is_assistant && !std::mem::take(&mut self.cut_text_due) {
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
                    self.store_pending_undo(Some(durable));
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
                self.store_pending_undo(Some(durable));
            }
            return;
        }
        self.store_pending_undo(None);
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
        self.starts_gated() || self.move_held() || self.compacting() || self.core_stops() || self.core_hold() != StartHold::Open
    }

    /// The core stops: nothing of the session starts in this process any more. Its hold on starts ([`Self::core_hold`]) says so
    /// only a moment later, and a fence sets none.
    fn core_stops(&self) -> bool {
        self.cell.stop_latches.core_stops()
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

    /// `ask` of run `turn` is put to the person: the run still runs and was not stopped, or its call went on past it
    /// ([`Ctl::Detach`]).
    fn asks_for(&self, turn: &TurnId, ask: &ApprovalAsk) -> bool {
        match &self.run {
            Some(run) if run.turn == *turn => !run.cancel.is_aborted(),
            _ => ask.call_id.as_ref().is_some_and(|call| self.detached.contains(call.as_str())),
        }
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
            // A positioned reader still holds this call as a loose row, not a stored unit.
            if let Some(live) = self.acked.live.iter_mut().find(|live| super::seams::updates(&live.item, &update)) {
                live.item = super::seams::merge_update(&live.item, &update);
                if let Some(projected) = self.projected.live.iter_mut().find(|entry| entry.item.id() == live.item.id()) {
                    projected.item = live.item.clone();
                }
                self.tool_args.forget(live.item.id());
                notes.push(Note::new(
                    "item/started",
                    &ItemNotificationParams {
                        thread_id: self.id.clone(),
                        turn_id: live.turn.clone(),
                        item: live.item.clone(),
                        room_view: None,
                        texts: Vec::new(),
                    },
                ));
            }
            self.early_results.insert(call, (row.clone(), update));
            return;
        }
        if let Some(closed) = self.fold_early(&update) {
            notes.push(item_completed(&self.id, row, &closed, Vec::new()));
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

    /// A finished thinking row: a display record of the turn, no message of it. It states when the thinking began and
    /// ended, so its length reads the same live and reloaded.
    fn show_reasoning(&mut self, turn: &TurnId, id: &str, content: &[String]) {
        let mut row = json!({ "kind": "reasoning", "id": id, "content": content, "at": self.deps.clock.now_ms() });
        let started = self.projected.live.iter().find_map(|live| match &live.item {
            ThreadItem::Reasoning { id: live_id, meta, .. } if live_id.as_str() == id => meta.at,
            _ => None,
        });
        if let Some(started) = started {
            row["startedAt"] = json!(started);
        }
        self.show_stored(Some(turn), id, row);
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
            notice_fields(&mut toast, notice);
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

    /// The running turn's live figures that changed: its thinking clock, and its output count when `output` is one due.
    fn publish_live(&mut self, output: Option<u64>) {
        let thinking = self.run.as_mut().and_then(|run| run.live.thinking_patch());
        let mut fields: Vec<(&str, Value)> = thinking.into_iter().flatten().collect();
        if let Some(tokens) = output {
            fields.push(("liveOutputTokens", json!(tokens)));
        }
        if !fields.is_empty() {
            self.patch_spinner(fields);
        }
    }

    /// The stats section: the totals as they stand, with the turns the session closed (set({ stats })).
    fn publish_stats(&mut self) {
        let context = mixdog_app_protocol::v2::thread::ThreadContext { stats: Some(self.stats.json(self.turns_closed)), ..Default::default() };
        self.accept_view(Change::Section(Section::Context(context)), Vec::new());
    }

    /// A compaction changed the context: the reading it published measured the context before it.
    pub(super) fn context_compacted(&mut self) {
        if self.stats.outdated() {
            self.publish_stats();
        }
    }

    /// The cards of `turn` whose calls no message holds: its uncommitted provisional ones and those a cut attempt left.
    fn uncommitted_cards(&self, turn: &TurnId) -> Vec<super::state::LiveItem> {
        let uncommitted = |live: &&super::state::LiveItem| {
            live.turn == *turn
                && matches!(
                    &live.item,
                    ThreadItem::ToolCall { run, .. }
                        if !run.call_id.as_deref().is_some_and(|call_id| self.tool_call_committed_or_in_flight(call_id))
                )
        };
        self.projected.live.iter().filter(uncommitted).cloned().collect()
    }

    /// An attempt was cut in its calls: their cards are no call's from here, and stand where they are for the calls of the
    /// retry ([`Self::shown_card`]) until something settles that none takes them ([`Self::pass_cards`]). Those passed already
    /// go now.
    pub(super) fn hold_cut_cards(&mut self, turn: &TurnId) {
        let passed = std::mem::take(&mut self.passed_cards);
        let (above, cards) = self.uncommitted_cards(turn).into_iter().partition(|live| passed.contains(live.item.id()));
        self.withdraw_cards(above);
        let mut cut = Vec::new();
        for live in cards {
            if let ThreadItem::ToolCall { id, run, .. } = live.item
                && let Some(call_id) = run.call_id
            {
                self.provisional_tool_identities.remove(&call_id);
                cut.push(id);
            }
        }
        if !cut.is_empty() {
            self.accept_view(Change::CallsCut(cut), Vec::new());
        }
    }

    /// The card the call shows on that the run names `name`: the one it has, else the first a cut attempt left, whose place is
    /// where the retry's next call comes, else one of that name. The run gives no name again in a later attempt or run
    /// (`PortObserver::card`), so no card that left, and none stored, is shown again.
    fn shown_card(&self, name: &mixdog_core_api::ids::ItemId) -> mixdog_core_api::ids::ItemId {
        let live = &self.projected.live;
        let card = live.iter().find(|live| live.name.as_ref() == Some(name)).or_else(|| live.iter().find(|live| is_cut_card(&live.item)));
        card.map_or_else(|| name.clone(), |live| live.item.id().clone())
    }

    /// Something comes that ends what the cards shown so far wait for (a text or a thought the calls after it stand below, another model, a
    /// user's message, a compaction): no call of a retry takes any of them. Those a cut attempt left go now, `true` when there
    /// were any; those of the attempt still running go when it is cut ([`Self::hold_cut_cards`]).
    pub(super) fn pass_cards(&mut self) -> bool {
        let cards: Vec<_> = self.projected.live.iter().filter(|live| is_cut_card(&live.item)).cloned().collect();
        let any = !cards.is_empty();
        self.withdraw_cards(cards);
        let cards = self.projected.live.iter().filter(|live| matches!(live.item, ThreadItem::ToolCall { .. }));
        self.passed_cards = cards.map(|live| live.item.id().clone()).collect();
        any
    }
    /// Withdraws every card of `turn` whose call no message holds.
    pub(super) fn withdraw_live_tool_calls(&mut self, turn: &TurnId) {
        let cards = self.uncommitted_cards(turn);
        self.withdraw_cards(cards);
        self.passed_cards.clear();
        self.cut_text_due = false;
    }

    /// Emits `item/completed` with `meta.status = Interrupted` and `meta.ext.withdrawn = true` for each of `cards`, removing it
    /// from `live`.
    fn withdraw_cards(&mut self, cards: Vec<super::state::LiveItem>) {
        for super::state::LiveItem { turn, mut item, .. } in cards {
            let id = item.id().clone();
            if let ThreadItem::ToolCall { run, meta, .. } = &mut item {
                match run.call_id.as_deref() {
                    Some(call_id) if !self.tool_call_committed_or_in_flight(call_id) => {
                        self.provisional_tool_identities.remove(call_id);
                    }
                    Some(_) => {}
                    // The call the card was told with.
                    None => run.call_id = meta.ext.shift_remove("callId").and_then(|call| call.as_str().map(str::to_owned)),
                }
                meta.status = Some(mixdog_protocol::ItemStatus::Interrupted);
                meta.ext.insert("withdrawn".into(), Value::Bool(true));
            }
            let note = Note::new(
                "item/completed",
                &ItemNotificationParams { thread_id: self.id.clone(), turn_id: turn.clone(), item, room_view: None, texts: Vec::new() },
            );
            self.accept_view(Change::LiveEnded(id), vec![note]);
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
        let note = Note::new(
            "item/completed",
            &ItemNotificationParams { thread_id: self.id.clone(), turn_id: turn, item: item.clone(), room_view: None, texts: Vec::new() },
        );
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

    fn on_inbox(&mut self, msg: Inbox) {
        match msg {
            Inbox::GoalChanged(goal) => self.goal_changed(goal),
            Inbox::CompletionCard { content, meta, expect_notification } => self.completion_card(&content, &meta, expect_notification),
            Inbox::OwnerOpen { key, row, stored } => self.owner_open(key, row, stored),
            Inbox::SetupUiRequest { id, window } => self.setup_ui_request(id, window),
            Inbox::SetupUiSettled { id } => self.setup_ui_settled(&id),
            Inbox::WorktreeSetup(event) => self.worktree_setup(&event),
            Inbox::TaskNotification { surface, task_id, status, text, card, origin, hop, live, durable, hold, loaded } => {
                self.task_notification(&surface, task_id, status, text, card, origin, hop, live, durable, hold);
                drop(loaded);
            }
            Inbox::AgentActivity { named } => {
                // What holds the open loop is shown by kind: an agent of it may have moved on.
                self.loop_check |= self.turn_loop.is_some();
                self.agent_activity(named)
            }
            Inbox::AgentFigures { owns } => {
                if owns || self.follows_every_signal() {
                    self.loop_check |= self.turn_loop.is_some();
                    self.agent_activity(false);
                }
            }
            Inbox::LoopWorkReleased { at } => {
                if let Some(open) = self.turn_loop.as_mut().or(self.loop_removed.as_mut().map(|removed| &mut removed.open)) {
                    if let Some(at) = at {
                        open.ended(at);
                    }
                    self.loop_check = true;
                }
                self.goal_work_released();
            }
            Inbox::CompletionsHeld(held) => self.receipts_listed(held),
            Inbox::GenerationsEnded { restart, loaded } => {
                // An archived thread is not woken for what an earlier run left.
                let archived = restart.is_some() && self.deps.archive.resolve(self.id.as_str(), self.acked.header.get("archivedAt")).archived();
                if !archived && self.run.is_none() && !self.impending_wake_batch().is_empty() {
                    self.start_next_queued();
                }
                match restart {
                    // Nothing of an archived thread is to be tried again.
                    Some(taken) if archived => drop(taken.send(())),
                    taken => self.restart_wakes.extend(taken),
                }
                drop(loaded);
            }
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
            Inbox::CommitCompaction { snapshot, compaction, header, cancel, tx } => self.commit_compaction(snapshot, compaction, header, cancel, tx),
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
            #[cfg(test)]
            Inbox::Listened(tx) => {
                let mut entries: Vec<(String, Option<String>)> = self.listened.iter().map(|(id, card)| (id.clone(), card.clone())).collect();
                entries.sort();
                let _ = tx.send(entries);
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
            Inbox::PromotedForUse => {
                if self.status_passes == 0 {
                    self.read_context_display();
                }
                self.refresh_goal();
                self.schedule_goal_continuation();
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

    #[allow(clippy::too_many_arguments)]
    fn task_notification(
        &mut self,
        surface: &str,
        task_id: String,
        status: String,
        text: String,
        card: Option<Value>,
        origin: Option<&'static str>,
        hop: u32,
        live: bool,
        durable: Option<oneshot::Sender<Result<(), RunError>>>,
        hold: Option<mixdog_core_api::work_provenance::WorkLease>,
    ) {
        // The listener's card for this completion is this notification's to use, whether or not it queues anything.
        let listened = self.listened.remove(mixdog_js::js_trim(&task_id));
        // A closing or closed owner never queues a completion (`notification-bus.mjs` `notifySessionCompletion`: `if
        // (!open) return handled`): the close cancels the session's shells, and their completions must not enqueue
        // model work for it. Nor does the owner in a core that stops, which ends its agents and shells: its queue is the next
        // start's. A tool call's end whose card already showed is taken all the same: the next start would show a second.
        let closed = self.acked.header.get("closed") == Some(&Value::Bool(true));
        let stops = self.core_stops() && !(surface == "tool" && listened.is_some());
        if origin.is_none() && (self.deleting || self.tombstoned || stops || self.cell.closed.load(SeqCst) || closed) {
            if let Some(durable) = durable {
                // Only the stored tombstone is for good: another close can be undone, and the session opened again.
                let _ = durable.send(Err(if closed { RunError::Closed } else { RunError::NotApplied }));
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
                let _ = durable.send(Err(RunError::Closed));
            }
            return;
        };
        let acks = |durable: Option<oneshot::Sender<Result<(), RunError>>>| durable.map(Effect::ItemAck).into_iter().collect::<Vec<_>>();
        // The lead ended the command and has its answer: an agent that has reported owes no second report for it. One whose turn runs
        // learns of it as of any other end.
        let unwoken = card.as_ref().is_some_and(mixdog_tools::exec::ended_by_lead) && !self.turn_busy();
        // The end of an earlier run's command that wakes nobody now wakes nobody when the thread is opened again either. It never wakes a
        // thread the person archived meanwhile.
        let earlier = self.deps.wakes.of_earlier_run(&task_id);
        // A client resumed the thread while it was opened for this: the resume's drain found the queue without it.
        let live = live || (!earlier && origin.is_none() && self.resumed);
        let live = live && !(earlier && self.deps.archive.resolve(self.id.as_str(), self.acked.header.get("archivedAt")).archived());
        if unwoken || (!live && earlier) {
            completions::keep_unwoken(&mut entry);
        }
        if unwoken {
            // No turn follows to have the agents' list read again without the command.
            self.deps.agent_signals.session_record(self.id.as_str());
        }
        if let Some(card) = card
            && let Some(execution) = entry.get_mut("execution").and_then(Value::as_object_mut)
        {
            execution.insert("card".into(), card);
        }
        if origin.is_none()
            && let Some(whole) = self.deps.wakes.take_whole(&self.id, mixdog_js::js_trim(&task_id))
        {
            completions::keep_whole(&mut entry, whole);
        }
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
                let _ = durable.send(Err(RunError::Closed));
            }
            return;
        }
        // The entry keeps the report's hold while it runs unasked ([`Self::keep_queue_holds`]).
        if let Some(hold) = hold {
            self.queue_holds.entry(qid.clone()).or_default().push(hold);
            self.loop_check = true;
        }
        // A generation's end is in the thread now: it keeps its place in its set, and no longer holds the others back.
        if origin.is_none() {
            let task = mixdog_js::js_trim(&task_id);
            if let Some(order) = self.deps.wakes.gathered_order(task) {
                entry[completions::START_ORDER] = Value::from(order);
            }
            self.deps.wakes.gather_closed(task);
        }
        // The same completion queued twice is one entry; its waiter follows that enqueue. Delivered live again (a re-attached
        // report waking the completion a thread opened for it kept), the entry still starts its turn.
        if self.projected.queue.iter().any(|q| q.qid == qid) {
            if durable.is_some() {
                self.outbox.push(None, Change::Barrier, Vec::new(), acks(durable));
            }
            if live && self.run.is_none() {
                self.start_next_queued();
            }
            return;
        }
        let record = Record::Queue(QueueRecord { qid: id(&qid), action: QueueAction::Enqueue, reason: None, op: None, entry: Some(Slot::Inline(entry)) });
        self.accept_record(record, Class::Normal, Display::None, Vec::new(), acks(durable));
        // A running turn takes the completion where it next takes its queue.
        if live && self.run.is_none() {
            self.start_next_queued();
        }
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

    fn cwd(&self) -> String {
        self.acked.header.get("cwd").and_then(Value::as_str).unwrap_or_default().to_owned()
    }
}

/// The live card of `item` while it is an uncommitted provisional call (stamped `provisional`, no result yet).
fn provisional_card<'a>(live: &'a [super::state::LiveItem], item: &mixdog_core_api::ids::ItemId) -> Option<&'a super::state::LiveItem> {
    live.iter().find(|live| {
        matches!(&live.item, ThreadItem::ToolCall { id, output: None, run, meta, .. }
            if id == item && run.result.is_none() && meta.ext.get("provisional") == Some(&Value::Bool(true)))
    })
}

/// A live card no call holds any more: the attempt that streamed its call was cut (`Change::CallsCut`).
fn is_cut_card(item: &ThreadItem) -> bool {
    matches!(item, ThreadItem::ToolCall { run, meta, .. } if run.call_id.is_none() && meta.ext.get("provisional") == Some(&Value::Bool(true)))
}

/// The card of `item` clients were told last, for a preview of its call: not while they were told it as another call's.
fn previewed_card<'a>(
    live: &[super::state::LiveItem],
    told: &'a [super::state::LiveItem],
    item: &mixdog_core_api::ids::ItemId,
) -> Option<&'a super::state::LiveItem> {
    let told = provisional_card(told, item)?;
    provisional_card(live, item).is_none_or(|held| held.name == told.name).then_some(told)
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
