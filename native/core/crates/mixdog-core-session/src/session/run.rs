//! The run's port into its actor (RL §5.2). Every method is cancel-safe: sends go into the
//! bounded producer lane (a full lane is backpressure while the actor's outbox waits on
//! storage), replies come back on oneshots. The run selects each await against its token.

use async_trait::async_trait;
use bytes::Bytes;
pub use mixdog_agent::env::DrainRequest;
pub use mixdog_agent::env::DrainStage;
pub use mixdog_agent::env::Priority;
pub use mixdog_agent::env::SteerMode;
use mixdog_app_protocol::v2::thread::ItemDeltaParams;
use mixdog_core_api::domain::approval::ApprovalAsk;
use mixdog_core_api::domain::approval::ApprovalGate;
use mixdog_core_api::domain::provider::ProviderState;
use mixdog_core_api::ids::ItemId;
use mixdog_core_api::ids::QueuedId;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_api::ids::TurnId;
use mixdog_protocol::ApprovalResolution;
use mixdog_protocol::ThreadItem;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::sync::oneshot;
use tokio::sync::watch;

use std::sync::Arc;
use std::sync::atomic::AtomicU8;
use std::sync::atomic::Ordering;

use mixdog_core_api::CoreError;
use mixdog_rt::CancellationToken;
use mixdog_rt::LaneToken;
use mixdog_rt::Scope;

use super::SessionLanes;
use super::control::Ctl;
use super::frames::encode;
use super::seams::ContextStep;
use super::seams::ThreadStore;
use mixdog_core_ports::ports::threads::Section;

const STEER_GATE_PENDING: u8 = 0;
const STEER_GATE_COMMITTING: u8 = 1;
const STEER_GATE_CANCELLED: u8 = 2;

/// Atomic commit/cancel handshake between [`RunPort::consume_steers`] and the session actor:
/// whichever side leaves `PENDING` first wins, so cancellation before mutation leaves steers untouched
/// while mutation once begun can never be misreported as cancelled.
#[derive(Debug)]
pub(crate) struct SteerConsumeGate(AtomicU8);

impl SteerConsumeGate {
    pub(crate) fn new() -> Self {
        Self(AtomicU8::new(STEER_GATE_PENDING))
    }

    pub(crate) fn is_pending(&self) -> bool {
        self.0.load(Ordering::Acquire) == STEER_GATE_PENDING
    }

    pub(crate) fn try_cancel(&self) -> bool {
        self.0.compare_exchange(STEER_GATE_PENDING, STEER_GATE_CANCELLED, Ordering::AcqRel, Ordering::Acquire).is_ok()
    }

    pub(crate) fn try_commit(&self) -> bool {
        self.0.compare_exchange(STEER_GATE_PENDING, STEER_GATE_COMMITTING, Ordering::AcqRel, Ordering::Acquire).is_ok()
    }
}

/// A run's read of its thread's model context (`mixdog_store::context`).
#[derive(Clone)]
pub struct ModelContext {
    pub(crate) store: Arc<dyn ThreadStore>,
    /// The thread's sensitive marks: the rows read back in full, and the calls' marks.
    pub(crate) sensitive: Arc<dyn super::seams::SensitiveMarks>,
    pub(crate) lanes: SessionLanes,
    pub(crate) thread: ThreadId,
    /// The run's input row, which the read leaves out.
    pub(crate) input: ItemId,
}

impl ModelContext {
    /// The lineage's model rows since its last compaction, oldest first, before the run's input
    /// row (today's `session.messages` at ask start). Read once the input row is durable. A row
    /// the log stores redacted reads as it was committed while this process holds it, as Node's
    /// in-memory session does: the stored copy is the only one a marker replaced.
    pub async fn read(&self) -> Result<Vec<(ItemId, Value)>, CoreError> {
        self.read_from(0).await
    }

    /// [`read`](Self::read) without its first `skip` rows, whose frames the store does not read.
    pub async fn read_from(&self, skip: usize) -> Result<Vec<(ItemId, Value)>, CoreError> {
        let mut rows = read_context_from(&self.store, &self.lanes, &self.thread, skip).await?;
        rows.retain(|(iid, _)| *iid != self.input);
        self.sensitive.held(&self.thread, &mut rows);
        Ok(rows)
    }

    /// [`read`](Self::read) for a copy of the conversation: a row the log's damage took reads as the stand-in for a message
    /// whose content is gone, where a turn's read fails.
    pub(crate) async fn read_past_damage(&self) -> Result<Vec<(ItemId, Value)>, CoreError> {
        let mut rows = fold_context_at(&self.store, &self.lanes, &self.thread, ContextFrom::PastDamage, |out: &mut Vec<_>, rows| {
            out.extend(rows);
            false
        })
        .await?;
        pair_lost_bodies(&mut rows);
        rows.retain(|(iid, _)| *iid != self.input);
        self.sensitive.held(&self.thread, &mut rows);
        Ok(rows)
    }

    /// The bodies of the context's newest rows, widened until one satisfies `wanted` or the whole context is held: what a
    /// caller that looks for the newest such row reads, as the whole context holds no newer one.
    pub async fn read_tail_until(&self, wanted: impl Fn(&Value) -> bool) -> Result<Vec<Value>, CoreError> {
        let len = self.len().await?;
        let mut take = 16usize;
        loop {
            let skip = len.saturating_sub(take);
            let rows: Vec<Value> = self.read_from(skip).await?.into_iter().map(|(_, body)| body).collect();
            if skip == 0 || rows.iter().any(&wanted) {
                return Ok(rows);
            }
            take = take.saturating_mul(8);
        }
    }

    /// Whether the indexed model context contains no rows.
    pub async fn is_empty(&self) -> Result<bool, CoreError> {
        self.len().await.map(|len| len == 0)
    }

    /// How many rows [`read`](Self::read) returns for a context with no input row: a caller that wants
    /// `session.messages.length` never reads the conversation. A position in the rows a later read returns: every
    /// write acknowledged before the ask is counted, and the index holds what is counted.
    pub async fn len(&self) -> Result<usize, CoreError> {
        let token = CancellationToken::new();
        self.store.unheld(&self.thread).await;
        let (store, thread) = (self.store.clone(), self.thread.clone());
        self.lanes.io.submit_wait(&token, move |lane| store.context_len(lane, &thread)).await.map_err(context_refused)?.await.map_err(|_| context_dropped())?
    }

    /// [`len`](Self::len) for a caller that shows the number and reads no row by it (a status pass asks it of every
    /// running worker): from memory once the store has counted the thread, with no lane and no wait for the index.
    /// A thread whose index lost one of its batches shows the index's count, asked every time, until the next start
    /// re-projects it.
    pub async fn shown_len(&self) -> Result<usize, CoreError> {
        match self.store.context_len_kept(&self.thread) {
            Some(len) => Ok(len),
            None => self.len().await,
        }
    }

    /// `rememberSensitiveValues(sessionId, executionCalls)` for this thread (`loop/tool-phase.mjs:49`).
    pub fn remember_sensitive(&self, calls: &[Value]) -> bool {
        self.sensitive.remember(&self.thread, calls)
    }

    /// A call's arguments as this thread stores them (`redactSensitiveToolCall`, `sensitive-projection.mjs:62`).
    pub fn redact_arguments(&self, arguments: &Value) -> Value {
        let call = serde_json::json!({ "toolCalls": [{ "arguments": arguments }] });
        let stored = self.sensitive.redacted(&self.thread, std::slice::from_ref(&call));
        stored.first().and_then(|message| message.pointer("/toolCalls/0/arguments")).cloned().unwrap_or_else(|| arguments.clone())
    }

    /// `redactSensitiveText(sessionId, text)` for this thread.
    pub fn redact_text(&self, text: &str) -> String {
        self.sensitive.redact_text(&self.thread, text)
    }
}

fn context_dropped() -> CoreError {
    CoreError::Internal { incident_id: "session-context-job-dropped".into() }
}

/// A turn's read waits for room on a full lane (a burst of reads let go by a rewrite fills it) rather than being refused:
/// only a lane with no healthy worker fails it.
fn context_refused(error: mixdog_rt::SubmitWaitError) -> CoreError {
    match error {
        mixdog_rt::SubmitWaitError::Full(full) => CoreError::from(full),
        mixdog_rt::SubmitWaitError::Wedged(_) => CoreError::Internal { incident_id: "session-context-lane-wedged".into() },
        mixdog_rt::SubmitWaitError::Cancelled => context_dropped(),
        mixdog_rt::SubmitWaitError::ShutDown(_) => CoreError::Internal { incident_id: "session-context-lane-shut-down".into() },
    }
}

/// The model context of `thread`: its lineage's model rows since the last compaction, oldest
/// first, as of the rows acked so far.
pub(crate) async fn read_context(store: &Arc<dyn ThreadStore>, lanes: &SessionLanes, thread: &ThreadId) -> Result<Vec<(ItemId, Value)>, CoreError> {
    read_context_from(store, lanes, thread, 0).await
}

/// [`read_context`] without the first `skip` rows.
async fn read_context_from(store: &Arc<dyn ThreadStore>, lanes: &SessionLanes, thread: &ThreadId, skip: usize) -> Result<Vec<(ItemId, Value)>, CoreError> {
    let mut rows = fold_context(store, lanes, thread, skip, |out: &mut Vec<_>, rows| out.extend(rows)).await?;
    pair_lost_bodies(&mut rows);
    Ok(rows)
}

/// The calls and results around a message whose stored content is gone, paired again: a lost result is told as the result of
/// the call before it that has none, and a result whose call was in a lost message goes with it. Rows with no such message
/// are left as they are.
fn pair_lost_bodies(rows: &mut Vec<(ItemId, Value)>) {
    use std::collections::HashSet;

    use mixdog_store::context::is_lost_body;
    if !rows.iter().any(|(_, body)| is_lost_body(body)) {
        return;
    }
    let role = |body: &Value| body.get("role").and_then(Value::as_str).unwrap_or_default().to_owned();
    let answers = |body: &Value| body.get("toolCallId").and_then(Value::as_str).map(str::to_owned);
    let answered: HashSet<String> = rows.iter().filter(|(_, body)| role(body) == "tool").filter_map(|(_, body)| answers(body)).collect();
    let mut called: HashSet<String> = HashSet::new();
    let mut open: std::collections::VecDeque<String> = Default::default();
    rows.retain_mut(|(_, body)| {
        match role(body).as_str() {
            "assistant" => {
                for call in body.get("toolCalls").and_then(Value::as_array).into_iter().flatten() {
                    if let Some(id) = call.get("id").and_then(Value::as_str) {
                        called.insert(id.to_owned());
                        if !answered.contains(id) {
                            open.push_back(id.to_owned());
                        }
                    }
                }
            }
            "tool" if is_lost_body(body) => {
                let Some(call) = open.pop_front() else { return false };
                body["toolCallId"] = Value::String(call);
            }
            "tool" => return answers(body).is_none_or(|call| called.contains(&call)),
            _ => {}
        }
        true
    });
}

/// A consumer that needs only part of each row can discard the rest before the next page is read.
pub(super) async fn fold_context<T: Default + Send + 'static>(
    store: &Arc<dyn ThreadStore>,
    lanes: &SessionLanes,
    thread: &ThreadId,
    skip: usize,
    visit: impl Fn(&mut T, Vec<(ItemId, Value)>) + Send + 'static,
) -> Result<T, CoreError> {
    fold_context_until(store, lanes, thread, skip, move |acc: &mut T, rows| {
        visit(acc, rows);
        false
    })
    .await
}

/// [`fold_context`] whose `visit` answers whether it holds what it reads for: no page after that one is read.
pub(super) async fn fold_context_until<T: Default + Send + 'static>(
    store: &Arc<dyn ThreadStore>,
    lanes: &SessionLanes,
    thread: &ThreadId,
    skip: usize,
    visit: impl Fn(&mut T, Vec<(ItemId, Value)>) -> bool + Send + 'static,
) -> Result<T, CoreError> {
    fold_context_at(store, lanes, thread, ContextFrom::Row(skip), visit).await
}

/// How a context read begins.
#[derive(Clone, Copy)]
enum ContextFrom {
    /// At this row; damage fails it.
    Row(usize),
    /// At the first row, going on past damage.
    PastDamage,
}

async fn fold_context_at<T: Default + Send + 'static>(
    store: &Arc<dyn ThreadStore>,
    lanes: &SessionLanes,
    thread: &ThreadId,
    from: ContextFrom,
    visit: impl Fn(&mut T, Vec<(ItemId, Value)>) -> bool + Send + 'static,
) -> Result<T, CoreError> {
    let token = CancellationToken::new();
    let mut read = None;
    let (mut acc, mut visit) = (T::default(), visit);
    loop {
        store.unheld(thread).await;
        let (store_io, thread) = (store.clone(), thread.clone());
        let page = lanes
            .io
            .submit_wait(&token, move |lane| match (read, from) {
                (None, ContextFrom::Row(skip)) if skip > 0 => store_io.context_from_io(lane, &thread, skip),
                (None, ContextFrom::PastDamage) => store_io.context_past_damage_io(lane, &thread),
                (read, _) => store_io.context_io(lane, &thread, read),
            })
            .await
            .map_err(context_refused)?
            .await
            .map_err(|_| context_dropped())??;
        let store_cpu = store.clone();
        let held;
        (acc, visit, read, held) = lanes
            .cpu
            .submit_wait(&token, move |lane| {
                let (next, held) = match store_cpu.context_cpu(lane, page)? {
                    ContextStep::More(next) => (Some(next), false),
                    ContextStep::Page { first, mut rows, next } => {
                        if first {
                            acc = T::default();
                        }
                        for (_, body) in &mut rows {
                            mixdog_protocol::message_class::without_display_facts(body);
                        }
                        let held = visit(&mut acc, rows);
                        (next, held)
                    }
                };
                Ok::<_, CoreError>((acc, visit, next, held))
            })
            .await
            .map_err(context_refused)?
            .await
            .map_err(|_| context_dropped())??;
        if held || read.is_none() {
            return Ok(acc);
        }
    }
}

/// The run's input rows: pending until their records are acked (the first model call waits,
/// RL §5.4), then durable, or failed with the barrier error.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum InputState {
    Pending,
    Durable,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunError {
    /// The actor is gone (thread closing), or the thread will never take what it was handed.
    Closed,
    /// The record failed its barrier and was not applied.
    NotApplied,
    /// The row is kept in memory for a full disk, and the turn goes no further than it.
    DiskFull,
    /// The run's token fired while the call waited on the lane or its reply; the message may or
    /// may not have been taken.
    Cancelled,
}

/// One steering input handed to the run at a model-call boundary (R10), as today's drain
/// returns it (`ask-turn-steering-drain.mjs`): a steered entry alone, the queued prompts merged
/// into one, or one background job's completion.
#[derive(Clone, Debug, PartialEq)]
pub struct SteerInput {
    /// The queue entries this input took, in queue order (`ids`).
    pub queued_ids: Vec<QueuedId>,
    /// The model content: a string or an array of prompt parts (`content`).
    pub content: Value,
    /// Display text (`text`); a steered entry carries its own, if any.
    pub text: Option<String>,
    /// `TaskNotification` for a completion: the drain's `SteerEntry.mode`, stored under its own
    /// source, never as the user speaking.
    pub mode: SteerMode,
    /// A completion's execution provenance (`SteerEntry.execution`).
    pub execution: Option<Value>,
    /// When a steered prompt was sent, and its `messageId`, which a merged group carries none of.
    pub submitted_at: Option<i64>,
    pub message_id: Option<String>,
    /// How many of the entry's images go without their original: the core's own count, taken from the entry as the input
    /// is built, so the message it becomes records it whatever id it is delivered under.
    pub originals_missing: u32,
    /// The entry's own `transcriptMeta` (a bot's sender and chain), which the message stores in `meta.transcript`
    /// (`steeringMessageFromEntry`).
    pub transcript_meta: Option<Value>,
    /// True only when resending an entry previously marked delivery-uncertain (`dispatchIntent`).
    pub redelivery: bool,
}

/// `queuePriorityValue(entry.priority) <= queuePriorityValue(max)`: `now` (0) and `next` (1)
/// pass every drain, `later` (2) only a `later` drain; a missing or unknown priority is `next`.
/// The priority is the entry's own top-level field, as Node's queue entries carry it.
pub(crate) fn within_priority(entry: &Value, max: Priority) -> bool {
    let rank = match entry.get("priority").and_then(Value::as_str) {
        Some("now") => 0,
        Some("later") => 2,
        _ => 1,
    };
    let ceiling = match max {
        Priority::Next => 1,
        Priority::Later => 2,
    };
    rank <= ceiling
}

#[cfg(any(test, feature = "test-support"))]
#[test]
fn a_next_drain_leaves_later_entries_queued() {
    let entry = |priority: Option<&str>| match priority {
        Some(p) => serde_json::json!({ "message": "m", "priority": p }),
        None => serde_json::json!({ "message": "m" }),
    };
    // The Goal's continuation entry is queued with its priority at the top level.
    let goal = super::goal_lane::continuation_entry("p", None, 1);
    assert!(!within_priority(&goal, Priority::Next));
    assert!(within_priority(&goal, Priority::Later));
    for (priority, next, later) in [(Some("now"), true, true), (Some("next"), true, true), (None, true, true), (Some("later"), false, true)] {
        assert_eq!(within_priority(&entry(priority), Priority::Next), next, "{priority:?}");
        assert_eq!(within_priority(&entry(priority), Priority::Later), later, "{priority:?}");
    }
}

/// The turn's final assistant row says it completed the turn (`meta.transcript.completion`), which the turn's end
/// reads to name its reply: a run that builds its rows itself (an outside agent's) leaves the mark to this.
fn mark_final_reply(body: &mut Value) {
    if body.get("role").and_then(Value::as_str) != Some("assistant") {
        return;
    }
    let says_something = match body.get("content") {
        Some(Value::String(text)) => !text.trim().is_empty(),
        Some(Value::Array(parts)) => parts.iter().any(|part| part.get("text").and_then(Value::as_str).is_some_and(|text| !text.trim().is_empty())),
        _ => false,
    };
    if !says_something {
        return;
    }
    let Some(object) = body.as_object_mut() else { return };
    let meta = object.entry("meta").or_insert_with(|| serde_json::json!({}));
    let Some(meta) = meta.as_object_mut() else { return };
    let transcript = meta.entry("transcript").or_insert_with(|| serde_json::json!({}));
    let Some(transcript) = transcript.as_object_mut() else { return };
    transcript.entry("completion").or_insert_with(|| serde_json::json!({ "status": "done" }));
}

/// A fresh id for a history row the core creates.
pub fn new_item_id() -> ItemId {
    ItemId::from(format!("itm_{}", uuid::Uuid::new_v4().simple()))
}

/// A history row the run commits.
#[derive(Clone, Debug, PartialEq)]
pub struct ItemCommit {
    pub iid: ItemId,
    pub role: Option<String>,
    /// Part of the model context.
    pub model: bool,
    pub visible: bool,
    /// The model message (FORMAT.md §5.2 `item.body`).
    pub body: Value,
    /// The row's prompt-history text (the record's `prompt`), when the run knows it; `None`
    /// leaves it to the row's own facts (`user_row`).
    pub prompt: Option<String>,
}

/// What a compaction's header change is computed from: the header as the actor holds it.
pub(crate) type DeferredHeader = Box<dyn FnOnce(&mixdog_store::schema::record::Header) -> mixdog_store::schema::record::HeaderChange + Send>;

/// A step of one model call, as the spinner hears it (`turn.mjs` `streamHandlers` at b6f10295a).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallMark {
    /// The `streaming` stage: the response began.
    Streaming,
    /// A tool call began in the stream (`onStreamItemStart` of a tool: `withdrawLiveCall`), and its batch opens
    /// (`openToolCalls`: `closeThinkingForToolBatch` with `taskWaitSpinnerMode`).
    ToolCall,
    /// Whether a call of the open batch is still a `task wait` (`taskWaitSpinnerMode`): `true` as a batch holding one opens,
    /// `false` once the last of them settles (`refreshTaskWaitSpinner`). The wait has no card, so the spinner is what shows it.
    TaskWait(bool),
    /// A call waits for the person's answer (`approveToolRequest`: the spinner's `tool-approval` mode).
    ToolApproval,
    /// The tool batch is over and the turn goes back to the model (`onToolPhaseCompleted`: `requesting`).
    ToolPhaseCompleted,
    /// The model thinks with no reasoning text shown: a thinking block opened, was signed or ended encrypted, redacted or
    /// omitted. Its time counts as thinking.
    Thinking,
    /// `true`: the model's thinking streams as progress updates, shown as text, which end no thinking; `false`: the updates
    /// ended, and output that follows ends the thinking.
    ThinkingUpdates(bool),
    /// A fragment of a tool call's arguments streamed, in `mixdog_js::token_estimate::token_units`: output the live count
    /// estimates.
    ToolArgs(u64),
    /// The provider's live count of the attempt's thinking no text shows, in tokens: a running total.
    ThinkingTokens(u64),
    /// An attempt of the model call starts: a thinking block it streams counts from here.
    Attempt,
    /// The attempt was cut in its calls, and the text it said before them is committed next: their cards wait for the retry.
    AttemptCallsCut,
    /// The attempt failed and will not be kept: what it streamed is streamed again or not at all, save the text it kept
    /// (in `mixdog_js::token_estimate::token_units`).
    AttemptDiscarded(u64),
}

/// What a compaction pass's summary model used (`accumulateCompactUsage`).
#[derive(Clone, Debug, PartialEq)]
pub struct CompactUsageReport {
    pub iteration: u32,
    pub usage: mixdog_core_api::domain::provider::Usage,
    pub reasoning_tokens: Option<u64>,
    pub reasoning_tokens_complete: bool,
    /// The convention of the adapter that produced the usage.
    pub input_excludes_cache: bool,
    /// The summary request's time (`requestMs`); 0 when unknown.
    pub request_ms: u64,
}

/// The request the loop is about to send, as its pre-send check judged it.
#[derive(Clone, Debug, PartialEq)]
pub struct SendCheck {
    pub messages: std::sync::Arc<[mixdog_agent::message::AgentMessage]>,
    pub tools: Vec<mixdog_core_api::domain::provider::ToolDefinition>,
    /// A context-overflow retry is pending (`reactivePending`).
    pub reactive: bool,
}

/// What the ask's settlement reads of a finished run (`result` of `settleAskTurn`).
#[derive(Clone, Debug, PartialEq)]
pub struct Settled {
    /// `session.messages` after the terminal assistant message was appended.
    pub transcript: Vec<mixdog_agent::message::AgentMessage>,
    /// `result.usage`: the ask's aggregate.
    pub usage: mixdog_core_api::domain::provider::Usage,
    /// `usage` over the ask's chat requests alone: its compaction summaries reach the usage log on their own
    /// ([`RunPort::summaries_spent`]).
    pub chat_usage: mixdog_core_api::domain::provider::Usage,
    /// `result.lastTurnUsage`.
    pub last_turn_usage: mixdog_core_api::domain::provider::Usage,
    /// `result.toolCallsTotal`.
    pub tool_calls_total: u64,
    /// `result.lastSendTools`: the tools of the last request.
    pub send_tools: Arc<[mixdog_core_api::domain::provider::ToolDefinition]>,
    /// `result.model`: the model the last response named.
    pub response_model: String,
    /// `askStartedAt`, in wall-clock milliseconds.
    pub asked_at_ms: i64,
    /// The convention of the adapter the ask ended on, which its aggregate is settled by.
    pub input_excludes_cache: bool,
}

/// Everything Node's `usageDeltaEvent` carries about one model call (`onUsageDelta`).
#[derive(Clone, Debug, PartialEq)]
pub struct UsageReport {
    pub iteration: u32,
    pub usage: mixdog_core_api::domain::provider::Usage,
    /// `response.model || model`.
    pub model: String,
    /// The model the request named.
    pub requested_model: String,
    /// `deltaToolCalls`.
    pub delta_tool_calls: u64,
    /// `requestMs`.
    pub request_ms: u64,
    /// `deltaPrompt`.
    pub delta_prompt: u64,
    /// `sendTools`.
    pub send_tools: Arc<[mixdog_core_api::domain::provider::ToolDefinition]>,
    /// `reasoningUsage(usage)`: `None` when the provider reported none.
    pub reasoning_tokens: Option<u64>,
    pub reasoning_tokens_complete: bool,
    /// `outgoing`: the transcript the request carried.
    pub outgoing: std::sync::Arc<[mixdog_agent::message::AgentMessage]>,
    /// `sendStartedAt`.
    pub sent_at_ms: i64,
    /// The convention of the adapter that produced this usage (`providerInputExcludesCache`).
    pub input_excludes_cache: bool,
    /// The session's transcript-cache book as the call's owner settled it, when it changed (`cacheTailBook`).
    pub tail_book: Option<Value>,
}

/// A compaction of the run's model context: the store's `compacted` record.
#[derive(Clone, Debug, PartialEq)]
pub struct Compaction {
    /// The new model context, in order: each row's item id and stored body.
    pub replacement: Vec<(ItemId, Value)>,
    /// Wall-clock milliseconds of the compaction (the divider's `at`).
    pub at: i64,
    /// Node `droppedMessages`: how many rows the pass took out (always written).
    pub dropped_count: u64,
    /// The identities the compaction took out of the model context, when the loop reports them.
    pub dropped: Option<Dropped>,
}

/// The `compacted` record's `dropped: {messageIds, callIds}`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Dropped {
    pub message_ids: Vec<String>,
    pub call_ids: Vec<String>,
}

/// What the port handed the session and whose save is still to be told ([`RunPort::saved`]).
pub struct Queued {
    rx: oneshot::Receiver<Result<(), RunError>>,
    /// Its wait ends with the run's token.
    scoped: bool,
}

/// A cancelled run releases every wait of the port while the actor reads nothing (the state of
/// a full durability outbox, G3(c)); the actor's end of the lane is held here and never drained.
#[cfg(test)]
mod cancel_tests {
    use mixdog_core_api::domain::approval::ApprovalKind;

    use super::*;

    fn port(lane: usize) -> (RunPort, mpsc::Receiver<ProducerMsg>, mpsc::Receiver<Ctl>, CancellationToken) {
        let (tx, rx) = mpsc::channel(lane);
        let (ctl, ctl_rx) = mpsc::channel(4);
        let cancel = CancellationToken::new();
        let port = RunPort {
            thread: ThreadId::from("t"),
            turn: TurnId::from("r"),
            tx,
            input: watch::channel(InputState::Pending).1,
            cancel: cancel.clone(),
            ctl,
            provider: None,
            call_epoch: Default::default(),
            disk_full: Default::default(),
            meters: Arc::new(crate::session::testing::TestCompaction::default()),
            meters_provider: Arc::new(String::new),
            shown: Arc::new(watch::channel(false).0),
            titles: None,
            signals: Arc::default(),
            prompt: Arc::new(crate::session::stop::PromptState::new(Default::default())),
            #[cfg(feature = "replay-settled")]
            replay_run: Default::default(),
        };
        (port, rx, ctl_rx, cancel)
    }

    fn ask() -> ApprovalAsk {
        ApprovalAsk {
            kind: ApprovalKind::Tool,
            call_id: None,
            tool: Some("bash".to_owned()),
            action_kind: None,
            reason: None,
            payload: Value::Null,
            remember: Vec::new(),
            expires_after: None,
        }
    }

    #[tokio::test]
    async fn a_send_blocked_on_a_full_lane_ends_at_cancel() {
        let (port, _actor, _ctl, cancel) = port(1);
        port.notice("fills the lane".into(), mixdog_agent::env::Tone::Info).await.expect("room for one");
        let blocked = tokio::spawn({
            let port = port.clone();
            async move { port.save_provider_state(None).await }
        });
        cancel.cancel();
        assert_eq!(blocked.await.unwrap(), Err(RunError::Cancelled));
    }

    #[tokio::test]
    async fn an_approval_rides_the_control_lane_past_a_full_producer_lane_and_ends_at_cancel() {
        let (port, _actor, mut ctl, cancel) = port(1);
        port.notice("fills the lane".into(), mixdog_agent::env::Tone::Info).await.expect("room for one");
        let asking = tokio::spawn({
            let port = port.clone();
            async move { port.request(ask()).await }
        });
        // The actor reads only its control lane (the producers are held back by the outbox): the
        // approval is there although the producer lane is full.
        assert!(matches!(ctl.recv().await, Some(Ctl::Approval { .. })));
        cancel.cancel();
        assert!(matches!(asking.await.unwrap(), ApprovalResolution::Cancelled { .. }));
    }

    /// A close resolves the pending approval `Interrupted` and then fires the run's token. The
    /// request task is not polled between the two (a current-thread runtime, so this holds on
    /// every schedule): it must still answer with the resolution that was sent first.
    #[tokio::test]
    async fn an_approval_resolved_before_the_cancel_keeps_its_resolution() {
        let (port, _actor, mut ctl, cancel) = port(4);
        let asking = tokio::spawn({
            let port = port.clone();
            async move { port.request(ask()).await }
        });
        let Some(Ctl::Approval { reply, .. }) = ctl.recv().await else { panic!("the approval is on the control lane") };
        reply.send(ApprovalResolution::Interrupted { at: 7 }).expect("the request still waits");
        cancel.cancel();
        assert!(matches!(asking.await.unwrap(), ApprovalResolution::Interrupted { at: 7 }));
    }
}

/// Monotonic identifier of one steer-delivery reservation owned by [`SessionActor`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AttemptId(pub u64);

/// Terminal wire/stdin delivery outcome of a reserved steer attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliveryOutcome {
    /// All steer bytes were written and flushed to the peer: commit exactly the frozen qids and rows
    /// to the original turn regardless of current route or turn liveness.
    Flushed,
    /// Proven that zero steer bytes escaped and no write can resume: release the reservation and
    /// clear any dispatch intent written by this attempt (preserving prior uncertainty if any).
    NotSent,
    /// Bytes may have escaped (partial write, mid-write error/abort, or uncertain stdin state):
    /// leave the entry queued as non-editable, delivery-uncertain work for replay with the same delivery ids.
    PossiblySent,
}

/// Exact previewed steer group validated atomically inside the session actor's reservation transition.
#[derive(Debug, Clone, PartialEq)]
pub struct ExpectedSteerGroup {
    pub queued_ids: Vec<QueuedId>,
    pub mode: SteerMode,
    pub content: Value,
}

/// Returned by [`SteerPermit::try_arm`] when the unarmed permit was already revoked by Stop, turn end,
/// or session loss.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SteerPermitRevoked;

/// Future that resolves as soon as any of a small set of [`CancellationToken`]s is cancelled.
pub struct AnyCancelled {
    futures: Vec<std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>>,
}

impl AnyCancelled {
    pub fn new(tokens: Vec<CancellationToken>) -> Self {
        let futures = tokens.into_iter().map(|t| Box::pin(async move { t.cancelled().await }) as _).collect();
        Self { futures }
    }
}

impl std::future::Future for AnyCancelled {
    type Output = ();

    fn poll(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<Self::Output> {
        for fut in &mut self.futures {
            if fut.as_mut().poll(cx).is_ready() {
                return std::task::Poll::Ready(());
            }
        }
        std::task::Poll::Pending
    }
}

enum PermitPhase {
    Unarmed,
    Armed { abort: CancellationToken },
    Settled,
}

struct PermitShared {
    attempt_id: AttemptId,
    tx: mpsc::Sender<ProducerMsg>,
    phase: std::sync::Mutex<PermitPhase>,
    exposed: std::sync::atomic::AtomicBool,
}

impl PermitShared {
    fn send_finish(&self, outcome: DeliveryOutcome, reply: Option<SteerFinishReply>) {
        let msg = ProducerMsg::FinishSteerAttempt { attempt_id: self.attempt_id, outcome, reply };
        if let Err(tokio::sync::mpsc::error::TrySendError::Full(msg)) = self.tx.try_send(msg) {
            let tx = self.tx.clone();
            drop(mixdog_rt::spawn("session.finish-steer-attempt", mixdog_rt::TaskClass::Work, async move {
                let _ = tx.send(msg).await;
            }));
        }
    }
}

/// Actor- and lifecycle-side handle to a reserved steer attempt: atomically revokes an unarmed permit
/// (settling `NotSent`) or signals an armed writer's abort token (never settling it directly).
#[derive(Clone)]
pub struct PermitControl(Arc<PermitShared>);

impl PermitControl {
    /// Atomically revokes an unarmed permit (`Unarmed -> Settled`, returning `true` so the session actor
    /// can settle `NotSent` synchronously) or cancels an armed writer's abort token (returning `false`).
    pub(crate) fn try_revoke_unarmed(&self) -> bool {
        let mut phase = self.0.phase.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        match &*phase {
            PermitPhase::Unarmed => {
                *phase = PermitPhase::Settled;
                true
            }
            PermitPhase::Armed { abort } => {
                let abort = abort.clone();
                drop(phase);
                abort.cancel();
                false
            }
            PermitPhase::Settled => false,
        }
    }

    /// Revokes an unarmed permit (sending `FinishSteerAttempt(NotSent)`) or signals an armed writer to abort.
    pub fn revoke_or_abort(&self) {
        if self.try_revoke_unarmed() {
            self.0.send_finish(DeliveryOutcome::NotSent, None);
        }
    }
}

/// One-use reservation permit constructed inside [`SessionActor`] before replying to [`RunPort::reserve_steers`].
/// A failed reply send, an unpolled reply, or dropping before [`Self::try_arm`] settles the attempt `NotSent`.
pub struct SteerPermit {
    shared: Option<Arc<PermitShared>>,
    inputs: Vec<SteerInput>,
}

impl std::fmt::Debug for SteerPermit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SteerPermit").field("attempt_id", &self.shared.as_ref().map(|s| s.attempt_id)).field("inputs", &self.inputs.len()).finish()
    }
}

impl SteerPermit {
    pub(crate) fn new_in_actor(attempt_id: AttemptId, tx: mpsc::Sender<ProducerMsg>, inputs: Vec<SteerInput>) -> (Self, PermitControl) {
        let shared =
            Arc::new(PermitShared { attempt_id, tx, phase: std::sync::Mutex::new(PermitPhase::Unarmed), exposed: std::sync::atomic::AtomicBool::new(false) });
        let control = PermitControl(shared.clone());
        (Self { shared: Some(shared), inputs }, control)
    }

    pub(crate) fn disarm_in_actor(mut self) {
        if let Some(shared) = self.shared.take() {
            let mut phase = shared.phase.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            *phase = PermitPhase::Settled;
        }
    }

    pub(crate) fn is_unarmed(&self) -> bool {
        self.shared.as_ref().is_some_and(|shared| matches!(*shared.phase.lock().unwrap_or_else(std::sync::PoisonError::into_inner), PermitPhase::Unarmed))
    }

    pub(crate) fn sender(&self) -> mpsc::Sender<ProducerMsg> {
        self.shared.as_ref().expect("live permit").tx.clone()
    }

    /// Suppresses [`Drop`]'s `NotSent` after handing the commit message to the actor while keeping
    /// the shared phase `Unarmed` so a concurrent Stop/turn-end/undo still revokes it synchronously.
    pub(crate) fn detach_for_actor_commit(mut self) {
        self.shared.take().expect("live permit");
    }

    pub fn attempt_id(&self) -> AttemptId {
        self.shared.as_ref().expect("live permit").attempt_id
    }

    pub fn inputs(&self) -> &[SteerInput] {
        &self.inputs
    }

    pub fn control(&self) -> PermitControl {
        PermitControl(self.shared.as_ref().expect("live permit").clone())
    }

    /// Atomically transitions `Unarmed -> Armed` against concurrent Stop/turn-end/session-loss revocation.
    pub fn try_arm(mut self, abort_tokens: Vec<CancellationToken>) -> Result<ArmedSteerPermit, SteerPermitRevoked> {
        let shared = self.shared.take().expect("live permit");
        let inputs = std::mem::take(&mut self.inputs);
        let already_cancelled = abort_tokens.iter().any(CancellationToken::is_cancelled);
        let mut phase = shared.phase.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        match *phase {
            PermitPhase::Unarmed if !already_cancelled => {
                let abort = CancellationToken::new();
                *phase = PermitPhase::Armed { abort: abort.clone() };
                drop(phase);
                Ok(ArmedSteerPermit { shared: Some(shared), inputs, abort, abort_tokens })
            }
            PermitPhase::Unarmed => {
                *phase = PermitPhase::Settled;
                drop(phase);
                shared.send_finish(DeliveryOutcome::NotSent, None);
                Err(SteerPermitRevoked)
            }
            PermitPhase::Armed { .. } | PermitPhase::Settled => Err(SteerPermitRevoked),
        }
    }
}

impl Drop for SteerPermit {
    fn drop(&mut self) {
        if let Some(shared) = self.shared.take() {
            let mut phase = shared.phase.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if matches!(*phase, PermitPhase::Unarmed) {
                *phase = PermitPhase::Settled;
                drop(phase);
                shared.send_finish(DeliveryOutcome::NotSent, None);
            }
        }
    }
}

/// Armed steer-delivery writer ownership handle: journals dispatch intent before exposing bytes, exposes
/// an abort signal driven by Stop/turn-end/session-loss, and settles the attempt with its terminal outcome.
pub struct ArmedSteerPermit {
    shared: Option<Arc<PermitShared>>,
    inputs: Vec<SteerInput>,
    abort: CancellationToken,
    abort_tokens: Vec<CancellationToken>,
}

impl std::fmt::Debug for ArmedSteerPermit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ArmedSteerPermit").field("attempt_id", &self.shared.as_ref().map(|s| s.attempt_id)).finish()
    }
}

impl ArmedSteerPermit {
    pub fn attempt_id(&self) -> AttemptId {
        self.shared.as_ref().expect("armed permit").attempt_id
    }

    pub fn inputs(&self) -> &[SteerInput] {
        &self.inputs
    }

    pub fn is_aborted(&self) -> bool {
        self.abort.is_cancelled() || self.abort_tokens.iter().any(CancellationToken::is_cancelled)
    }

    /// Future resolving when Stop, turn end, or session loss aborts this armed writer.
    pub fn aborted(&self) -> AnyCancelled {
        let mut tokens = Vec::with_capacity(self.abort_tokens.len() + 1);
        tokens.push(self.abort.clone());
        tokens.extend(self.abort_tokens.iter().cloned());
        AnyCancelled::new(tokens)
    }

    /// Records that at least one byte of this response/prompt has been exposed to the wire or stdin.
    pub fn mark_exposed(&self) {
        if let Some(shared) = &self.shared {
            shared.exposed.store(true, Ordering::Release);
        }
    }

    pub fn is_exposed(&self) -> bool {
        self.shared.as_ref().is_some_and(|s| s.exposed.load(Ordering::Acquire))
    }

    /// Durably journals the dispatch intent on the session log before exposing bytes.
    /// Returns `Err(RunError::Cancelled)` if aborted prior to completion, or `Err(RunError::NotApplied | Closed)`
    /// if the intent could not be saved; in all error cases no byte has been exposed yet.
    pub async fn journal_intent(&self) -> Result<(), RunError> {
        if self.is_aborted() {
            return Err(RunError::Cancelled);
        }
        let shared = self.shared.as_ref().expect("armed permit");
        let (reply, rx) = oneshot::channel();
        let msg = ProducerMsg::JournalSteerIntent { attempt_id: shared.attempt_id, reply };
        let aborted = self.aborted();
        tokio::pin!(aborted);
        tokio::select! {
            biased;
            () = &mut aborted => return Err(RunError::Cancelled),
            sent = shared.tx.send(msg) => sent.map_err(|_| RunError::Closed)?,
        }
        let durable = tokio::select! {
            biased;
            () = &mut aborted => return Err(RunError::Cancelled),
            res = rx => res.map_err(|_| RunError::Closed)??,
        };
        if let Some(durable) = durable {
            tokio::select! {
                biased;
                () = &mut aborted => return Err(RunError::Cancelled),
                res = durable => res.map_err(|_| RunError::Closed)??,
            }
        }
        Ok(())
    }

    /// Settles the attempt with `outcome` and returns a receiver resolving once the actor has processed
    /// (and, for `Flushed`, durably committed) the transition.
    pub fn finish(mut self, outcome: DeliveryOutcome) -> oneshot::Receiver<Result<Vec<SteerInput>, RunError>> {
        let (reply_tx, reply_rx) = oneshot::channel();
        match self.take_armed() {
            Some(shared) => shared.send_finish(outcome, Some(reply_tx)),
            None => {
                let _ = reply_tx.send(Ok(Vec::new()));
            }
        }
        reply_rx
    }

    /// Settles the attempt with `outcome` without waiting for a reply.
    pub fn finish_detached(mut self, outcome: DeliveryOutcome) {
        if let Some(shared) = self.take_armed() {
            shared.send_finish(outcome, None);
        }
    }

    /// The attempt's shared state when the permit is still armed, settled now: only its taker sends the attempt's finish.
    fn take_armed(&mut self) -> Option<Arc<PermitShared>> {
        let shared = self.shared.take()?;
        let mut phase = shared.phase.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !matches!(*phase, PermitPhase::Armed { .. }) {
            return None;
        }
        *phase = PermitPhase::Settled;
        drop(phase);
        Some(shared)
    }
}

impl Drop for ArmedSteerPermit {
    fn drop(&mut self) {
        if let Some(shared) = self.take_armed() {
            let outcome = if shared.exposed.load(Ordering::Acquire) { DeliveryOutcome::PossiblySent } else { DeliveryOutcome::NotSent };
            shared.send_finish(outcome, None);
        }
    }
}

/// One-use reservation permit for a native/API steering drain. Unlike [`SteerPermit`], the caller
/// builds the transcript rows after reserving and submits them together through [`Self::queue_commit`];
/// dropping without committing releases the reservation as `NotSent`.
pub struct NativeSteerPermit {
    permit: SteerPermit,
    turn: TurnId,
    cancel: CancellationToken,
}

impl std::fmt::Debug for NativeSteerPermit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NativeSteerPermit").field("permit", &self.permit).field("turn", &self.turn).finish()
    }
}

impl NativeSteerPermit {
    pub(crate) fn new_in_actor(permit: SteerPermit, turn: TurnId, cancel: CancellationToken) -> Self {
        Self { permit, turn, cancel }
    }

    pub(crate) fn disarm_in_actor(self) {
        self.permit.disarm_in_actor();
    }

    pub fn attempt_id(&self) -> AttemptId {
        self.permit.attempt_id()
    }

    pub fn inputs(&self) -> &[SteerInput] {
        self.permit.inputs()
    }

    /// Hands `items` to the originating session actor's ordered producer lane to dequeue this
    /// reservation's entries and commit `items` in one atomic outbox unit.
    pub async fn queue_commit(self, items: Vec<ItemCommit>) -> Result<Queued, RunError> {
        if self.cancel.is_cancelled() || !self.permit.is_unarmed() {
            return Err(RunError::Cancelled);
        }
        let tx = self.permit.sender();
        let (ack, rx) = oneshot::channel();
        let msg = ProducerMsg::CommitSteerAttempt { turn: self.turn.clone(), attempt_id: self.permit.attempt_id(), items, ack };
        tokio::select! {
            biased;
            () = self.cancel.cancelled() => return Err(RunError::Cancelled),
            sent = tx.send(msg) => sent.map_err(|_| RunError::Closed)?,
        }
        self.permit.detach_for_actor_commit();
        Ok(Queued { rx, scoped: false })
    }
}

pub(super) type SteerConsumeReply = oneshot::Sender<Result<(Vec<SteerInput>, Option<oneshot::Receiver<Result<(), RunError>>>), RunError>>;
pub(super) type SteerReserveReply = oneshot::Sender<Result<Option<SteerPermit>, RunError>>;
pub(super) type NativeSteerReserveReply = oneshot::Sender<Result<Option<NativeSteerPermit>, RunError>>;
pub(super) type SteerIntentReply = oneshot::Sender<Result<Option<oneshot::Receiver<Result<(), RunError>>>, RunError>>;
pub(super) type SteerFinishReply = oneshot::Sender<Result<Vec<SteerInput>, RunError>>;
pub(super) type PreparedSteerBefore = Box<(ItemCommit, mixdog_protocol::message_class::RowFacts)>;
pub(super) type PreparedSteerRow = (Vec<QueuedId>, Value, mixdog_protocol::message_class::RowFacts);

pub(crate) enum ProducerMsg {
    Section(Section),
    ItemStarted {
        turn: TurnId,
        item: ThreadItem,
    },
    Delta {
        item: ItemId,
        text: String,
        /// `item/agentMessage/delta` or `item/reasoning/textDelta`.
        method: &'static str,
        params: Bytes,
    },
    /// A started call's streaming subject (bounded and redacted by the run), shown on its provisional card at the
    /// session's next frame.
    ToolArgs {
        turn: TurnId,
        item: ItemId,
        preview: Value,
    },
    /// A streamed call settled before its batch (Node's `__earlyNotify`): its result row as it will be stored, which closes
    /// the call's card now; the row itself is committed later, in call order.
    EarlyResult {
        turn: TurnId,
        row: Value,
    },
    /// A view-only line or notification of the run (not persisted).
    Shown {
        turn: TurnId,
        shown: RunShown,
    },
    Commit {
        turn: TurnId,
        item: ItemCommit,
        turn_final: bool,
        ack: oneshot::Sender<Result<(), RunError>>,
    },
    /// One step of the run's draft (the `draft` record's body).
    Draft {
        turn: TurnId,
        body: Value,
        ack: oneshot::Sender<Result<(), RunError>>,
    },
    TakeSteers {
        turn: TurnId,
        request: DrainRequest,
        reply: oneshot::Sender<Vec<SteerInput>>,
    },
    ReserveNativeSteers {
        turn: TurnId,
        request: DrainRequest,
        reply: NativeSteerReserveReply,
    },
    CommitSteerAttempt {
        turn: TurnId,
        attempt_id: AttemptId,
        items: Vec<ItemCommit>,
        ack: oneshot::Sender<Result<(), RunError>>,
    },
    PeekSteers {
        turn: TurnId,
        request: DrainRequest,
        reply: oneshot::Sender<Vec<SteerInput>>,
    },
    CanSendNow {
        turn: TurnId,
        qid: QueuedId,
        interrupt: bool,
        reply: oneshot::Sender<bool>,
    },
    ReserveSteers {
        turn: TurnId,
        request: DrainRequest,
        /// Optional single queue entry to reserve alone (used by ACP send-now and `_session/steering`).
        only_qid: Option<QueuedId>,
        /// Exact previewed groups to validate against live state, or `None` to reserve all ready entries for `request`.
        expected: Option<Vec<ExpectedSteerGroup>>,
        now_ms: i64,
        before: Option<Box<ItemCommit>>,
        cancel: CancellationToken,
        reply: SteerReserveReply,
    },
    CompleteReserveSteers {
        turn: TurnId,
        request: DrainRequest,
        only_qid: Option<QueuedId>,
        expected: Option<Vec<ExpectedSteerGroup>>,
        now_ms: i64,
        cancel: CancellationToken,
        prepared: Result<(Option<PreparedSteerBefore>, Vec<PreparedSteerRow>), CoreError>,
        reply: SteerReserveReply,
    },
    JournalSteerIntent {
        attempt_id: AttemptId,
        reply: SteerIntentReply,
    },
    FinishSteerAttempt {
        attempt_id: AttemptId,
        outcome: DeliveryOutcome,
        reply: Option<SteerFinishReply>,
    },
    ConsumeSteers {
        turn: TurnId,
        request: DrainRequest,
        qids: Vec<QueuedId>,
        now_ms: i64,
        before: Option<Box<ItemCommit>>,
        cancel: CancellationToken,
        gate: Arc<SteerConsumeGate>,
        reply: SteerConsumeReply,
    },
    FinishConsumeSteers {
        turn: TurnId,
        request: DrainRequest,
        qids: Vec<QueuedId>,
        now_ms: i64,
        cancel: CancellationToken,
        gate: Arc<SteerConsumeGate>,
        prepared: Result<(Option<PreparedSteerBefore>, Vec<PreparedSteerRow>), CoreError>,
        reply: SteerConsumeReply,
    },
    /// The skills the turn's own prompt loaded (`recordAppliedSkills`): stamped on its input row.
    AppliedSkills {
        turn: TurnId,
        names: Vec<String>,
        ack: oneshot::Sender<Result<(), RunError>>,
    },
    /// Replaces the turn's input row body in place (turn context, reminders, outgoing effort) via
    /// an `amend` record instead of rewriting the whole model context as a `compacted` record.
    AmendInput {
        turn: TurnId,
        item: ItemId,
        body: Value,
        ack: oneshot::Sender<Result<(), RunError>>,
    },
    ProviderState {
        turn: TurnId,
        state: Option<ProviderState>,
        ack: oneshot::Sender<Result<(), RunError>>,
    },
    /// Header keys the run's session state is saved under (`todoCheck`, the `_repeat*` guards, the pinned
    /// `wireRoute`, the re-rooted prompt): the keys that differ are written in one `meta` record.
    Header {
        turn: TurnId,
        change: mixdog_store::schema::record::HeaderChange,
        /// A fallback title: written only if the live header still has no title of its own (one the user gave meanwhile wins).
        untitled_only: bool,
        ack: oneshot::Sender<Result<(), RunError>>,
    },
    /// Answered once everything the session accepted so far is on disk, or once a write of it fails: an ack of a run's
    /// record says only that the session holds it (a failed save keeps it in memory and acks it).
    WritesLanded {
        ack: oneshot::Sender<Result<(), RunError>>,
    },
    /// The header a compaction states, computed by the actor from the header as it stands once the compaction is applied
    /// (the provider continuation reset, the replacement in), because Node stamps `committedAt` after those mutations
    /// (`compaction-runner.mjs:695-749`).
    Compacted {
        turn: TurnId,
        compaction: Compaction,
        /// The header fields the compaction sets with it (a manual compaction's `compaction`
        /// record, its reset reading, its re-armed reminders), written in the one meta record
        /// that counts the compaction. A run's compaction is counted by the actor, beside what its caller states here.
        header: Option<DeferredHeader>,
        /// The finished pass that made it, whose telemetry and context reading are written with it.
        pass: Option<Box<mixdog_agent::env::CompactPass>>,
        ack: oneshot::Sender<Result<(), RunError>>,
    },
    ContextRewound {
        turn: TurnId,
        replacement: Vec<(ItemId, Value)>,
        /// The replacement is the context the provider last saw (a refused prompt leaves the rows it had): the lineage and the
        /// provider continuation stay.
        unchanged: bool,
        ack: oneshot::Sender<Result<(), RunError>>,
    },
    /// The pre-send compaction's Goal reminder (`markPendingGoalReminder(session, 'compaction')` and
    /// `snapshotPendingGoalReminder`); a `preview` prices it on a copy of the header and changes nothing.
    GoalReminder {
        turn: TurnId,
        preview: bool,
        reply: oneshot::Sender<Option<super::goal_reminder::GoalReminder>>,
    },
    /// `acknowledgePendingGoalReminder(session, revision)` of a pre-send compaction.
    GoalReminderAcknowledged {
        revision: u64,
    },
    /// What the pre-send decision reads from the session for the request about to go out, over the header as it stands:
    /// the pressure its provider reading gives it (`resolveContextTokensWithSource` over `session.contextPressureBaseline*`)
    /// and its unanchored mark.
    ProviderPressure {
        turn: TurnId,
        messages: Vec<mixdog_agent::message::AgentMessage>,
        tools: Vec<mixdog_core_api::domain::provider::ToolDefinition>,
        reply: oneshot::Sender<mixdog_agent::env::SessionPressure>,
    },
    /// The turn's prompt goes back to the composer (`finalizeInterruptedTurn` rewound it): the rewind record.
    PromptRewound {
        turn: TurnId,
        item: ItemId,
        ack: oneshot::Sender<Result<(), RunError>>,
    },
}
/// A thought of the model: its row's id, what it said, and when it began and ended.
#[derive(Clone, Debug, PartialEq)]
pub struct Thought {
    pub id: ItemId,
    pub text: String,
    pub started_at: i64,
    pub at: i64,
    /// Its provider keeps its words to itself: the row says only that the model thought, and how long.
    pub redacted: bool,
}

impl Thought {
    /// Its transcript row.
    pub fn row(&self) -> Value {
        let content = if self.redacted { Vec::new() } else { vec![self.text.as_str()] };
        let mut row = serde_json::json!({ "kind": "reasoning", "id": self.id.as_str(), "content": content, "at": self.at, "startedAt": self.started_at });
        if self.redacted {
            row["redacted"] = Value::Bool(true);
        }
        row
    }

    /// Its item as it begins.
    pub fn begun(&self) -> ThreadItem {
        let mut meta = mixdog_protocol::ItemMeta { at: Some(self.started_at), ..Default::default() };
        if self.redacted {
            meta.ext.insert("redacted".into(), Value::Bool(true));
        }
        ThreadItem::Reasoning { id: self.id.clone(), summary: Vec::new(), content: Vec::new(), meta }
    }

    /// Whether `meta` is that of a redacted thought's item.
    pub fn redacted_in(meta: &mixdog_protocol::ItemMeta) -> bool {
        meta.ext.get("redacted") == Some(&Value::Bool(true))
    }

    /// Whether there is a row of it to show: one that says nothing after all has none.
    pub fn shows(&self) -> bool {
        self.redacted || !self.text.trim().is_empty()
    }
}

/// A part of what a cut attempt showed.
#[derive(Clone, Debug)]
pub enum ShownPart {
    Text(ItemId, String),
    Thought(Thought),
}

/// What the run shows besides its rows and deltas.
pub(crate) enum RunShown {
    /// A transcript notice (`pushNotice(text, tone, {transcript: true})`).
    Notice { text: String, tone: mixdog_agent::env::Tone, notice: Option<mixdog_agent::env::NoticePayload> },
    /// One model call's usage (`onUsageDelta`).
    Usage(UsageReport),
    /// The finished `Reasoning` item (`item/completed`).
    Reasoning(Box<ThreadItem>),
    /// A finished thought ahead of everything its response showed: a row of its own.
    ThoughtDone(Thought),
    /// The assistant text streamed before a tool call, final as the call starts (`settleSegmentBeforeToolCall`): its row
    /// until the assistant row that carries it is committed under the same id.
    TextSettled(ItemId),
    /// A finished thought of a response that showed text or a call before it: its row until the assistant row that names it
    /// where it stood (`meta.segments`) is committed.
    ThoughtSettled(Thought),
    /// A cut attempt's shown output settled for display only: its texts and thoughts in the order shown, each stored once as a
    /// non-model display record (`Form::Display`) or, blank, ended with no row, all after the end of the draft's message, whose
    /// write `ack` tells.
    DisplaySettled { parts: Vec<ShownPart>, ack: oneshot::Sender<Result<(), RunError>> },
    /// The compact marker (`applyCompactEvent`).
    Compact(mixdog_agent::env::CompactEvent),
    /// The pre-send check of a request (`compactTelemetry(ctx, 'pre_send_check')`).
    Check(SendCheck),
    /// A stage of a pre-send compaction pass (`compactTelemetry` of `compactBeforeSend`).
    Pass(Box<mixdog_agent::env::CompactPass>),
    /// A tool call's arguments streamed or completed in the provider stream (markSessionStreamDelta('tool')).
    ToolStream,
    /// The summary model's usage of a compaction pass (`accumulateCompactUsage`).
    CompactUsage(CompactUsageReport),
    /// The ask's end (`applyAskTerminalUsageTotals`, `recordProviderContextBaseline`).
    Settled(Settled),
    /// The billed compaction summary requests of a run, however it ended: each an event of the usage log.
    SummariesSpent(Vec<mixdog_agent::env::SummarySpend>),
    /// A hosted web search's spend (`onNativeWebSearchUsage`): the delta `reportNativeWebSearchUsage` hands the turn.
    SearchUsage(Value),
    /// A stage the client shows as its status (`onStageChange(stage, detail)` relayed to `applyStageChange`).
    Stage { stage: String, detail: Option<Value> },
    /// One provider request of the turn (`thread/modelRequest/updated`).
    ModelRequest { request_index: u32, phase: mixdog_app_protocol::v2::thread::ModelRequestPhase, tool_calls: Option<Vec<Value>> },
    /// The tool batch of a request (`thread/toolBatch/updated`).
    ToolBatch {
        request_index: u32,
        phase: mixdog_app_protocol::v2::thread::ToolBatchPhase,
        iteration: Option<u32>,
        calls: Option<u32>,
        duration_ms: Option<u64>,
    },
    /// A mark of the model call the spinner follows (`streamHandlers`, `turn-live-call.mjs`).
    Call(CallMark),
}
impl UsageReport {
    /// The report of a loop `RunEvent::Usage`.
    pub fn from_event(iteration: u32, usage: mixdog_core_api::domain::provider::Usage, delta: mixdog_agent::env::UsageDelta) -> Self {
        Self {
            iteration,
            usage,
            model: delta.model,
            requested_model: delta.requested_model,
            delta_tool_calls: delta.delta_tool_calls,
            request_ms: delta.request_ms,
            delta_prompt: delta.delta_prompt,
            send_tools: delta.send_tools,
            reasoning_tokens: delta.reasoning_tokens,
            reasoning_tokens_complete: delta.reasoning_tokens_complete,
            outgoing: delta.outgoing,
            sent_at_ms: delta.sent_at_ms,
            input_excludes_cache: delta.input_excludes_cache,
            tail_book: delta.tail_book,
        }
    }
}

#[derive(Clone)]
pub struct RunPort {
    pub(crate) thread: ThreadId,
    pub(crate) turn: TurnId,
    pub(crate) tx: mpsc::Sender<ProducerMsg>,
    pub(crate) input: watch::Receiver<InputState>,
    /// The run's token: it ends every wait of the port except the commits, whose rows an abort
    /// still writes.
    pub(crate) cancel: CancellationToken,
    /// The actor's control lane, for what must not queue behind the producers (approvals).
    pub(crate) ctl: mpsc::Sender<Ctl>,
    /// The header's `providerState` as acked at turn start.
    pub(crate) provider: Option<ProviderState>,
    /// How many times calls have left the session's model context, as the session counts it now.
    pub(crate) call_epoch: Arc<std::sync::atomic::AtomicU64>,
    /// Set by the actor while records wait for a full disk ([`Self::disk_full`]).
    pub(crate) disk_full: Arc<std::sync::atomic::AtomicBool>,
    /// The host that prices the thread's pressure, and the provider it prices on.
    pub(crate) meters: Arc<dyn super::turn_ops::ManualCompaction>,
    /// The provider the thread is on right now: a hop to another route moves it mid-run, and the meters
    /// are prepared for the provider the reports will be priced on.
    pub(crate) meters_provider: Arc<dyn Fn() -> String + Send + Sync>,
    /// Set at the turn's first visible output, and by the actor when the turn settles.
    pub(crate) shown: Arc<watch::Sender<bool>>,
    /// The session titles the turn's prompt schedules.
    pub(crate) titles: Option<Arc<super::session_title::TitleHooks>>,
    /// Event signals for active-turn prioritize (`turn/steer`) and durable queue enqueue.
    pub(crate) signals: Arc<super::control::RunSignals>,
    /// The prompt that started the run, which a Stop may take back.
    pub(crate) prompt: Arc<super::stop::PromptState>,
    /// The run a replay's settled signal counts this port's waits on (a tool's approval waits on the tool's task).
    #[cfg(feature = "replay-settled")]
    pub(crate) replay_run: mixdog_ai::transport::replay_bytes::Run,
}
impl RunPort {
    /// Pops a queued entry id prioritized (`turn/steer`) for this active run, if any.
    pub fn take_prioritized(&self) -> Option<QueuedId> {
        self.signals.take_prioritized()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn push_prioritized_for_test(&self, qid: QueuedId) {
        self.signals.push_prioritized(qid);
    }

    /// Resolves with the next queued entry id prioritized (`turn/steer`) for this active run.
    pub async fn wait_prioritized(&self) -> QueuedId {
        self.signals.wait_prioritized().await
    }

    /// Re-validates against live actor state whether `qid` is still an eligible, unreserved queued prompt
    /// prioritized for immediate send-now in this turn (never already carried, steered, held, or dequeued).
    pub async fn can_send_now(&self, qid: &QueuedId) -> bool {
        let (reply, rx) = oneshot::channel();
        matches!(self.call(ProducerMsg::CanSendNow { turn: self.turn.clone(), qid: qid.clone(), interrupt: false, reply }, rx).await, Ok(true))
    }

    pub async fn interrupt_for_send_now(&self, qid: QueuedId) -> bool {
        let (reply, rx) = oneshot::channel();
        // Acceptance cancels this run before the actor replies.
        self.send(ProducerMsg::CanSendNow { turn: self.turn.clone(), qid, interrupt: true, reply }).await.is_ok() && rx.await.unwrap_or(false)
    }

    /// Notified when a queued entry becomes durable on this thread.
    pub fn queue_durable_notified(&self) -> tokio::sync::futures::Notified<'_> {
        self.signals.queue_durable_notified()
    }

    /// A tool call starts ahead of the commit of the message that names it: from here on no Stop takes the prompt back, as
    /// after that commit. `false`: a Stop already took it, the turn leaves the conversation whole and the call must not start.
    pub fn call_starts(&self) -> bool {
        self.prompt.commit_unless_taken()
    }

    fn mark_shown(&self) {
        self.shown.send_if_modified(|shown| !std::mem::replace(shown, true));
    }

    /// `scheduleFirstTitle` of the turn preparation: the session's title from this turn's `prompt` (`None` for an
    /// injected turn), over its `header` and the `history` before the turn's input. The model is asked once the turn
    /// shows its first output or settles.
    pub fn schedule_title(&self, header: &mixdog_store::schema::record::Header, history: &[Value], prompt: Option<&Value>) -> bool {
        let Some(titles) = &self.titles else { return false };
        let mut shown = self.shown.subscribe();
        let after = Box::pin(async move { shown.wait_for(|shown| *shown).await.map(drop).map_err(drop) });
        titles.turn_prepared(self.thread.as_str(), header, history, prompt, after)
    }

    /// Reads the facts of the stored attachments `messages` carry before a report that prices them
    /// reaches the actor, which meters synchronously (`MediaMeter::prepare`).
    async fn prepare_meters(&self, messages: &[mixdog_agent::message::AgentMessage]) {
        self.meters.prepare_books(&self.thread, &(self.meters_provider)(), messages).await;
    }

    /// The session's saved provider state, read once at turn start as today's loop options
    /// read `session.providerState` (`ask-turn-loop-options.mjs:71`).
    pub async fn provider_state(&self) -> Option<ProviderState> {
        self.provider.clone()
    }

    /// How many times calls have left the session's model context (`mixdog_protocol::tool_call_ids::distinct_id`): the
    /// session's count, which the ids of the calls that enter it carry.
    pub fn call_epoch(&self) -> u64 {
        self.call_epoch.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Whether records of the session wait in memory for a full disk.
    pub fn disk_full(&self) -> bool {
        self.disk_full.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The run counts `epoch`: told before it queues a rewrite that takes calls out of the context, so the session, and
    /// the header written with that rewrite, count no lower.
    pub fn calls_left(&self, epoch: u64) {
        self.call_epoch.fetch_max(epoch, std::sync::atomic::Ordering::SeqCst);
    }

    /// Today's `persistProviderState`: `Some` replaces the saved state as a whole (the adapter
    /// already merged its slot into it), `None` deletes it. The agent calls it only where Node
    /// writes, when the provider reported an update or a state is present. Resolves once the
    /// header change is durable; an unchanged state appends nothing.
    pub async fn save_provider_state(&self, state: Option<ProviderState>) -> Result<(), RunError> {
        let (ack, rx) = oneshot::channel();
        self.call(ProducerMsg::ProviderState { turn: self.turn.clone(), state, ack }, rx).await?
    }

    /// Sets header keys of the session record the run holds state under; resolves once durable, and
    /// writes nothing for keys that already agree.
    pub async fn save_header(&self, change: mixdog_store::schema::record::HeaderChange) -> Result<(), RunError> {
        let (ack, rx) = oneshot::channel();
        self.call(ProducerMsg::Header { turn: self.turn.clone(), change, untitled_only: false, ack }, rx).await?
    }

    /// Saves a fallback title change unless the session holds a title of its own by the time it is written: the change was
    /// computed from an earlier header, and a rename since (`thread/name/set`) is kept.
    pub async fn save_fallback_title(&self, change: mixdog_store::schema::record::HeaderChange) -> Result<(), RunError> {
        let (ack, rx) = oneshot::channel();
        self.call(ProducerMsg::Header { turn: self.turn.clone(), change, untitled_only: true, ack }, rx).await?
    }

    /// The Goal reminder a pre-send compaction gives the kept latest request: the session's pending reminder is
    /// marked for the compaction and read (`compactBeforeSend`), or for a `preview` only read as it would be.
    pub async fn compaction_goal_reminder(&self, preview: bool) -> Result<Option<super::goal_reminder::GoalReminder>, RunError> {
        let (reply, rx) = oneshot::channel();
        self.call(ProducerMsg::GoalReminder { turn: self.turn.clone(), preview, reply }, rx).await
    }

    /// Clears the session's pending Goal reminder if `revision` is still the pending one: the compaction carried it.
    pub async fn acknowledge_goal_reminder(&self, revision: u64) -> Result<(), RunError> {
        self.send(ProducerMsg::GoalReminderAcknowledged { revision }).await
    }

    /// The session's reading of the request the loop is about to send (`messages`, `tools`): the pressure its provider
    /// reading gives it, the figure that send's check records, and whether its transcript is unanchored after a restart.
    pub async fn session_pressure(
        &self,
        messages: Vec<mixdog_agent::message::AgentMessage>,
        tools: Vec<mixdog_core_api::domain::provider::ToolDefinition>,
    ) -> Result<mixdog_agent::env::SessionPressure, RunError> {
        self.prepare_meters(&messages).await;
        let (reply, rx) = oneshot::channel();
        self.call(ProducerMsg::ProviderPressure { turn: self.turn.clone(), messages, tools, reply }, rx).await
    }

    /// The port for what closes a cancelled run (`finalizeCancelledTurn` saves after the abort): the same
    /// producer lane, but its waits no longer end with the run's fired token.
    #[must_use]
    pub fn closing(&self) -> Self {
        Self { cancel: CancellationToken::new(), ..self.clone() }
    }

    pub fn thread(&self) -> &ThreadId {
        &self.thread
    }

    pub fn turn(&self) -> &TurnId {
        &self.turn
    }

    /// The one wait of the port (RL §5.2): `work` ends when it finishes or when the run's token
    /// fires, so a producer lane the actor stopped reading (the durability outbox is full) or an
    /// ack that never comes cannot hold an aborted run.
    async fn scoped<T>(&self, work: impl std::future::Future<Output = Result<T, RunError>>) -> Result<T, RunError> {
        Scope::new().cancel(&self.cancel).run(work).await.done().unwrap_or(Err(RunError::Cancelled))
    }

    async fn send(&self, msg: ProducerMsg) -> Result<(), RunError> {
        self.scoped(async { self.tx.send(msg).await.map_err(|_| RunError::Closed) }).await
    }

    /// `msg` into the producer lane, then its reply.
    async fn call<T>(&self, msg: ProducerMsg, reply: oneshot::Receiver<T>) -> Result<T, RunError> {
        self.scoped(async {
            self.tx.send(msg).await.map_err(|_| RunError::Closed)?;
            reply.await.map_err(|_| RunError::Closed)
        })
        .await
    }

    /// Whether everything the session accepted so far is on disk: the one fresh save a held write gets is made for it.
    /// `Err`: that write failed, and what it held is in memory only.
    pub async fn writes_landed(&self) -> Result<(), RunError> {
        let (ack, rx) = oneshot::channel();
        self.call(ProducerMsg::WritesLanded { ack }, rx).await?
    }

    /// One fresh save while [`Self::disk_full`] holds: whether the disk is full still. The flag is set for the cause of the last
    /// failure before that failure is told, so a save that fails for another cause reads as no full disk.
    pub async fn still_full(&self) -> bool {
        self.writes_landed().await.is_err() && self.disk_full()
    }

    /// Resolves once the run's input rows are durable (the first model call waits on it).
    pub async fn input_durable(&self) -> Result<(), RunError> {
        let mut input = self.input.clone();
        let state = input.wait_for(|state| *state != InputState::Pending).await.map_err(|_| RunError::Closed)?;
        match *state {
            InputState::Durable => Ok(()),
            _ => Err(RunError::NotApplied),
        }
    }

    pub async fn section(&self, section: Section) -> Result<(), RunError> {
        self.send(ProducerMsg::Section(section)).await
    }

    /// `item/started` (not persisted).
    pub async fn item_started(&self, item: ThreadItem) -> Result<(), RunError> {
        self.mark_shown();
        self.send(ProducerMsg::ItemStarted { turn: self.turn.clone(), item }).await
    }

    /// `item/agentMessage/delta` (not persisted; ≤ 16 KiB, encoded here, RL §5.6).
    pub async fn delta(&self, item: ItemId, text: String) -> Result<(), RunError> {
        self.item_delta(item, text, "item/agentMessage/delta").await
    }

    /// `item/reasoning/textDelta` on the `Reasoning` item the run started (`item_started`):
    /// the thinking text Node's live turn shows (`appendReasoningDelta`). Not persisted.
    pub async fn reasoning_delta(&self, item: ItemId, text: String) -> Result<(), RunError> {
        self.item_delta(item, text, "item/reasoning/textDelta").await
    }

    /// What the call whose provisional card is `item` shows of its streaming arguments (not persisted; the card's
    /// `item/started` carries it as the card's input, at most once a frame).
    pub async fn tool_args(&self, item: ItemId, preview: Value) -> Result<(), RunError> {
        self.send(ProducerMsg::ToolArgs { turn: self.turn.clone(), item, preview }).await
    }

    async fn item_delta(&self, item: ItemId, text: String, method: &'static str) -> Result<(), RunError> {
        self.mark_shown();
        let params =
            encode(&ItemDeltaParams { thread_id: self.thread.clone(), turn_id: self.turn.clone(), item_id: item.clone(), delta: text.clone(), index: None });
        self.send(ProducerMsg::Delta { item, text, method, params }).await
    }

    /// A runtime notice of the turn (`onStageChange('notice', { tone, message })`): a transcript
    /// line of the stage's tone (`warn`, else `info`), live only.
    pub async fn notice(&self, text: String, tone: mixdog_agent::env::Tone) -> Result<(), RunError> {
        self.shown(RunShown::Notice { text, tone, notice: None }).await
    }

    /// A runtime notice of the turn carrying a localization code, string params, and optional raw detail
    /// beside its English fallback `text`.
    pub async fn coded_notice(&self, text: String, tone: mixdog_agent::env::Tone, notice: mixdog_agent::env::NoticePayload) -> Result<(), RunError> {
        self.shown(RunShown::Notice { text, tone, notice: Some(notice) }).await
    }

    /// One model call's usage (`onUsageDelta`): `thread/tokenUsage/updated` with Node's delta
    /// (`usageDeltaEvent`).
    pub async fn usage(&self, report: UsageReport) -> Result<(), RunError> {
        self.prepare_meters(&report.outgoing).await;
        self.usage_prepared(report).await
    }

    /// The facts a report prices (its media), read apart from the report's sending: a run that hands its reports on in order
    /// starts this as the report is produced, and sends the report once it is done ([`Self::usage_prepared`],
    /// [`Self::send_check_prepared`], [`Self::compact_pass_prepared`]).
    pub async fn prepare_report(&self, messages: &[mixdog_agent::message::AgentMessage]) {
        self.prepare_meters(messages).await;
    }

    /// [`Self::usage`] whose [`Self::prepare_report`] is done.
    pub async fn usage_prepared(&self, report: UsageReport) -> Result<(), RunError> {
        self.shown(RunShown::Usage(report)).await
    }

    /// The `Reasoning` item the run started (`item_started`) is complete: `item/completed` with
    /// the thinking text as its `content`, which Node's CLI reads. Live only.
    pub async fn reasoning_completed(&self, item: ItemId, text: String) -> Result<(), RunError> {
        let item = ThreadItem::Reasoning { id: item, summary: Vec::new(), content: vec![text], meta: Default::default() };
        self.shown(RunShown::Reasoning(Box::new(item))).await
    }

    /// The assistant text item the run started (`item_started`) is final: a tool call began streaming after it
    /// (`onStreamItemStart` → `settleSegmentBeforeToolCall`). `item/completed` with the text streamed into it. Live only; the
    /// assistant row committed under the same id takes its place.
    pub async fn text_settled(&self, item: ItemId) -> Result<(), RunError> {
        self.shown(RunShown::TextSettled(item)).await
    }

    /// A thought the run started (`item_started`) before its response showed anything is over: `item/completed`, and a row of
    /// its own unless it said nothing ([`Thought::shows`]).
    pub async fn thought_done(&self, thought: Thought) -> Result<(), RunError> {
        self.shown(RunShown::ThoughtDone(thought)).await
    }

    /// A thought the run started (`item_started`) after its response had shown text or a call is over: `item/completed` with
    /// what it said. Live only; the response's assistant row, which names it where it stood, takes its place.
    pub async fn thought_settled(&self, thought: Thought) -> Result<(), RunError> {
        self.shown(RunShown::ThoughtSettled(thought)).await
    }

    /// A cut attempt's shown output settled for display only, handed on in order with the run's drafts (after every one of
    /// the attempt, before any of the next): the run's draft ends its message as an assistant commit does, then each text and
    /// each thought is stored once as a non-model display item (`Form::Display`, `model: false`), a blank one ended with no
    /// row. Neither the records nor a recovery take any of it into model history. Its write is told by [`Self::saved`].
    pub async fn queue_display_settled(&self, parts: Vec<ShownPart>) -> Result<Queued, RunError> {
        let (ack, rx) = oneshot::channel();
        self.shown(RunShown::DisplaySettled { parts, ack }).await?;
        Ok(Queued { rx, scoped: false })
    }

    /// A compaction pass's marker (`onCompactEvent` → `applyCompactEvent`): the
    /// `Compact complete` / `failed` / `checked` row, live only; a compaction that changed the
    /// context puts it before the turn's input row, where the restored divider stands.
    pub async fn compact_event(&self, event: mixdog_agent::env::CompactEvent) -> Result<(), RunError> {
        self.shown(RunShown::Compact(event)).await
    }

    /// The pre-send check of the request the loop is about to send.
    pub async fn send_check(&self, check: SendCheck) -> Result<(), RunError> {
        self.prepare_meters(&check.messages).await;
        self.send_check_prepared(check).await
    }

    /// [`Self::send_check`] whose [`Self::prepare_report`] is done.
    pub async fn send_check_prepared(&self, check: SendCheck) -> Result<(), RunError> {
        self.shown(RunShown::Check(check)).await
    }

    /// The summary model's usage of a compaction pass: a usage report of the turn.
    pub async fn compact_usage(&self, report: CompactUsageReport) -> Result<(), RunError> {
        self.shown(RunShown::CompactUsage(report)).await
    }

    /// A tool call's arguments streamed or completed: semantic model progress.
    pub async fn tool_stream(&self) -> Result<(), RunError> {
        self.shown(RunShown::ToolStream).await
    }

    /// A stage of the compaction pass before a send, whose [`Self::prepare_report`] is done for its request.
    pub async fn compact_pass_prepared(&self, pass: Box<mixdog_agent::env::CompactPass>) -> Result<(), RunError> {
        self.shown(RunShown::Pass(pass)).await
    }

    /// The ask's end: its usage and transcript, before the run's outcome is reported.
    pub async fn settled(&self, settled: Settled) -> Result<(), RunError> {
        self.prepare_meters(&settled.transcript).await;
        self.shown(RunShown::Settled(settled)).await
    }

    /// The billed compaction summary requests of a run, completed, failed or cancelled: each reaches the usage log under
    /// the route that served it. None sends nothing.
    pub async fn summaries_spent(&self, spends: Vec<mixdog_agent::env::SummarySpend>) -> Result<(), RunError> {
        if spends.is_empty() {
            return Ok(());
        }
        self.shown(RunShown::SummariesSpent(spends)).await
    }

    /// A hosted web search's spend (`onNativeWebSearchUsage`): `thread/tokenUsage/updated` with the search's own
    /// delta (`source: native_web_search`). The search is not a main-stream request, so the header's usage books
    /// (`persistIterationMetrics`, fed by `onUsageDelta` only) and the live output count never hear it.
    pub async fn search_usage(&self, delta: Value) -> Result<(), RunError> {
        self.shown(RunShown::SearchUsage(delta)).await
    }

    /// A step of the model call the spinner follows.
    pub async fn call_mark(&self, mark: CallMark) -> Result<(), RunError> {
        self.shown(RunShown::Call(mark)).await
    }

    /// A stage the client shows as its status, never a transcript row: `thread/stage/updated`.
    pub async fn stage(&self, stage: String, detail: Option<Value>) -> Result<(), RunError> {
        self.shown(RunShown::Stage { stage, detail }).await
    }

    /// The turn's provider request `request_index` (from 1) started, or completed with the tool calls its response
    /// streamed: `thread/modelRequest/updated`.
    pub async fn model_request(
        &self,
        request_index: u32,
        phase: mixdog_app_protocol::v2::thread::ModelRequestPhase,
        tool_calls: Option<Vec<Value>>,
    ) -> Result<(), RunError> {
        self.shown(RunShown::ModelRequest { request_index, phase, tool_calls }).await
    }

    /// The tool batch of the turn's provider request `request_index` started, or completed (`iteration`, the calls it
    /// ran, its length): `thread/toolBatch/updated`.
    pub async fn tool_batch(
        &self,
        request_index: u32,
        phase: mixdog_app_protocol::v2::thread::ToolBatchPhase,
        completed: Option<(u32, u32, u64)>,
    ) -> Result<(), RunError> {
        let (iteration, calls, duration_ms) = match completed {
            Some((iteration, calls, duration_ms)) => (Some(iteration), Some(calls), Some(duration_ms)),
            None => (None, None, None),
        };
        self.shown(RunShown::ToolBatch { request_index, phase, iteration, calls, duration_ms }).await
    }

    /// A call settled before its batch: `row` is its result row as it will be committed; the card closes now.
    pub async fn early_result(&self, row: Value) -> Result<(), RunError> {
        self.send(ProducerMsg::EarlyResult { turn: self.turn.clone(), row }).await
    }

    async fn shown(&self, shown: RunShown) -> Result<(), RunError> {
        self.send(ProducerMsg::Shown { turn: self.turn.clone(), shown }).await
    }

    /// Appends a history row of this run and resolves once it is durable (or failed).
    pub async fn commit_item(&self, item: ItemCommit) -> Result<(), RunError> {
        let queued = self.queue_item(item).await?;
        self.saved(queued).await
    }

    /// Appends the assistant row committed as this turn's final word and resolves once it is durable (or failed).
    pub async fn commit_final_item(&self, item: ItemCommit) -> Result<(), RunError> {
        let queued = self.queue_final_item(item).await?;
        self.saved(queued).await
    }

    /// Hands a history row of this run to the session, which shows it in order with everything the run sends after it;
    /// its save is told by [`Self::saved`].
    pub async fn queue_item(&self, item: ItemCommit) -> Result<Queued, RunError> {
        self.queue_item_as(item, false).await
    }

    /// Hands the turn's final assistant row to the session; its live message carries `meta.ext.turnFinal`.
    pub async fn queue_final_item(&self, item: ItemCommit) -> Result<Queued, RunError> {
        self.queue_item_as(item, true).await
    }

    async fn queue_item_as(&self, mut item: ItemCommit, turn_final: bool) -> Result<Queued, RunError> {
        if turn_final {
            mark_final_reply(&mut item.body);
        }
        let (ack, rx) = oneshot::channel();
        self.send(ProducerMsg::Commit { turn: self.turn.clone(), item, turn_final, ack }).await?;
        Ok(Queued { rx, scoped: false })
    }

    /// Records what the run produced that no row holds yet (a `draft` record, see `RunDraft`), in order with its rows;
    /// resolves once it is durable (or failed). Recovery at open commits it if the process dies before the run ends.
    pub async fn draft(&self, body: Value) -> Result<(), RunError> {
        let queued = self.queue_draft(body).await?;
        self.saved(queued).await
    }

    /// [`Self::draft`], handed on; its write is told by [`Self::saved`].
    pub async fn queue_draft(&self, body: Value) -> Result<Queued, RunError> {
        let (ack, rx) = oneshot::channel();
        self.send(ProducerMsg::Draft { turn: self.turn.clone(), body, ack }).await?;
        Ok(Queued { rx, scoped: false })
    }

    /// Waits for the save of what was handed on: a row's, draft's or compaction's even past the run's abort (what an aborted
    /// run handed on is still written), another context change's only while the run lasts.
    pub async fn saved(&self, queued: Queued) -> Result<(), RunError> {
        let Queued { rx, scoped } = queued;
        let saved = async move { rx.await.map_err(|_| RunError::Closed)? };
        if scoped { self.scoped(saved).await } else { saved.await }
    }

    /// `recordAppliedSkills` for the turn's input row: `meta.transcript.appliedSkills` set to `names` (an amend of
    /// the row), called before the run commits any other row. Resolves once it is durable (or failed).
    pub async fn applied_skills(&self, names: Vec<String>) -> Result<(), RunError> {
        let (ack, rx) = oneshot::channel();
        self.call(ProducerMsg::AppliedSkills { turn: self.turn.clone(), names, ack }, rx).await?
    }

    /// Amends the turn's input row `item` in place with `body` (carried turn context, reminders,
    /// outgoing effort) without rewriting prior context rows. Resolves once durable (or failed).
    pub async fn amend_input(&self, item: ItemId, body: Value) -> Result<(), RunError> {
        let (ack, rx) = oneshot::channel();
        self.call(ProducerMsg::AmendInput { turn: self.turn.clone(), item, body, ack }, rx).await?
    }

    /// Input dequeued for injection at this boundary (`createAskSteeringDrain`). First the
    /// steered entries whose enqueue is durable and whose queue priority is at most
    /// `max_priority`, in queue order, one input each (`drainPendingSteering({maxPriority})`:
    /// `next` leaves `later` entries queued). Then the rest of the queue within that priority,
    /// at the `Terminal` stage, or at any stage when it holds task notifications only
    /// (`pendingQueueHoldsOnlyNotifications`): its prompts merged into one input, then each
    /// completion on its own, oldest first (`_groupPendingMessageEntries`). While a route saved
    /// during the turn is held, that rest stays queued for the next turn. A completion no
    /// boundary took starts its own turn when this one ends.
    pub async fn take_steers(&self, request: DrainRequest) -> Result<Vec<SteerInput>, RunError> {
        let (reply, rx) = oneshot::channel();
        self.send(ProducerMsg::TakeSteers { turn: self.turn.clone(), request, reply }).await?;
        tokio::select! {
            biased;
            () = self.cancel.cancelled() => Err(RunError::Cancelled),
            res = rx => res.map_err(|_| RunError::Closed),
        }
    }

    /// Whether the run's cancellation token has fired.
    pub fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    /// Resolves once the run's cancellation token fires.
    pub async fn cancelled(&self) {
        self.cancel.cancelled().await;
    }

    /// Reserves the input that [`Self::take_steers`] would take at this boundary without dequeuing
    /// deliverable entries yet, keeping them in the queue until the returned [`NativeSteerPermit`]
    /// commits their dequeue and injected transcript rows in one atomic outbox unit (or is dropped).
    pub async fn reserve_native_steers(&self, request: DrainRequest) -> Result<Option<NativeSteerPermit>, RunError> {
        if self.cancel.is_cancelled() {
            return Err(RunError::Cancelled);
        }
        let (reply, rx) = oneshot::channel();
        let msg = ProducerMsg::ReserveNativeSteers { turn: self.turn.clone(), request, reply };
        tokio::select! {
            biased;
            () = self.cancel.cancelled() => return Err(RunError::Cancelled),
            sent = self.tx.send(msg) => sent.map_err(|_| RunError::Closed)?,
        }
        tokio::select! {
            biased;
            () = self.cancel.cancelled() => Err(RunError::Cancelled),
            res = rx => res.map_err(|_| RunError::Closed)?,
        }
    }

    /// Read-only preview of [`Self::take_steers`]: returns entries ready at this boundary without dequeuing or claiming them.
    pub async fn peek_steers(&self, request: DrainRequest) -> Result<Vec<SteerInput>, RunError> {
        let (reply, rx) = oneshot::channel();
        self.call(ProducerMsg::PeekSteers { turn: self.turn.clone(), request, reply }, rx).await
    }

    /// Atomically claims, dequeues, and commits transcript rows for ready entries named in `qids`
    /// in a single durable journal unit, resolving once the unit is durable.
    pub async fn consume_steers(&self, request: DrainRequest, qids: Vec<QueuedId>, now_ms: i64) -> Result<Vec<SteerInput>, RunError> {
        if qids.is_empty() {
            return Ok(Vec::new());
        }
        if self.cancel.is_cancelled() {
            return Err(RunError::Cancelled);
        }
        let gate = Arc::new(SteerConsumeGate::new());
        let (reply, mut rx) = oneshot::channel();
        let msg =
            ProducerMsg::ConsumeSteers { turn: self.turn.clone(), request, qids, now_ms, before: None, cancel: self.cancel.clone(), gate: gate.clone(), reply };
        tokio::select! {
            biased;
            () = self.cancel.cancelled() => return Err(RunError::Cancelled),
            sent = self.tx.send(msg) => sent.map_err(|_| RunError::Closed)?,
        }
        let (inputs, durable) = tokio::select! {
            biased;
            res = &mut rx => res.map_err(|_| RunError::Closed)??,
            () = self.cancel.cancelled() => {
                if gate.try_cancel() {
                    return Err(RunError::Cancelled);
                }
                rx.await.map_err(|_| RunError::Closed)??
            }
        };
        if let Some(durable) = durable {
            durable.await.map_err(|_| RunError::Closed)??;
        }
        Ok(inputs)
    }

    /// Creates an actor-owned steer reservation in one atomic transition: validates turn, route,
    /// `StopLatches`, and exact previewed groups (when `expected` is `Some`), freezes qids/inputs/rows,
    /// installs `qid -> AttemptId`, and constructs the one-use [`SteerPermit`] inside the actor before
    /// replying. A failed send or unpolled reply settles `NotSent`.
    pub async fn reserve_steers(
        &self,
        request: DrainRequest,
        expected: Option<Vec<ExpectedSteerGroup>>,
        now_ms: i64,
        before: Option<ItemCommit>,
        cancel: CancellationToken,
    ) -> Result<Option<SteerPermit>, RunError> {
        self.reserve_steers_inner(request, None, expected, now_ms, before, cancel).await
    }

    /// Atomically reserves a single named queued entry (`qid`) alone, without merging sibling queued entries.
    pub async fn reserve_steer_by_id(
        &self,
        qid: QueuedId,
        request: DrainRequest,
        now_ms: i64,
        before: Option<ItemCommit>,
        cancel: CancellationToken,
    ) -> Result<Option<SteerPermit>, RunError> {
        self.reserve_steers_inner(request, Some(qid), None, now_ms, before, cancel).await
    }

    async fn reserve_steers_inner(
        &self,
        request: DrainRequest,
        only_qid: Option<QueuedId>,
        expected: Option<Vec<ExpectedSteerGroup>>,
        now_ms: i64,
        before: Option<ItemCommit>,
        cancel: CancellationToken,
    ) -> Result<Option<SteerPermit>, RunError> {
        if expected.as_ref().is_some_and(Vec::is_empty) {
            return Ok(None);
        }
        if self.cancel.is_cancelled() || cancel.is_cancelled() {
            return Err(RunError::Cancelled);
        }
        let (reply, rx) = oneshot::channel();
        let msg = ProducerMsg::ReserveSteers {
            turn: self.turn.clone(),
            request,
            only_qid,
            expected,
            now_ms,
            before: before.map(Box::new),
            cancel: cancel.clone(),
            reply,
        };
        tokio::select! {
            biased;
            () = self.cancel.cancelled() => return Err(RunError::Cancelled),
            () = cancel.cancelled() => return Err(RunError::Cancelled),
            sent = self.tx.send(msg) => sent.map_err(|_| RunError::Closed)?,
        }
        // If cancellation wins while the actor's reply is already buffered in `rx`, dropping `rx`
        // drops the `SteerPermit` inside it, whose `Drop` settles `NotSent` automatically.
        tokio::select! {
            biased;
            () = self.cancel.cancelled() => Err(RunError::Cancelled),
            () = cancel.cancelled() => Err(RunError::Cancelled),
            res = rx => res.map_err(|_| RunError::Closed)?,
        }
    }

    #[cfg(test)]
    pub(crate) async fn finish_steer_attempt_for_test(&self, attempt_id: AttemptId, outcome: DeliveryOutcome) -> Result<Vec<SteerInput>, RunError> {
        let (reply, rx) = oneshot::channel();
        self.tx.send(ProducerMsg::FinishSteerAttempt { attempt_id, outcome, reply: Some(reply) }).await.map_err(|_| RunError::Closed)?;
        rx.await.map_err(|_| RunError::Closed)?
    }

    #[cfg(test)]
    pub(crate) async fn finish_consume_steers_for_test(
        &self,
        request: DrainRequest,
        qids: Vec<QueuedId>,
        now_ms: i64,
        cancel: CancellationToken,
        gate: Arc<SteerConsumeGate>,
    ) -> Result<Vec<SteerInput>, RunError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(ProducerMsg::FinishConsumeSteers { turn: self.turn.clone(), request, qids, now_ms, cancel, gate, prepared: Ok((None, Vec::new())), reply })
            .await
            .map_err(|_| RunError::Closed)?;
        let (inputs, durable) = rx.await.map_err(|_| RunError::Closed)??;
        if let Some(durable) = durable {
            durable.await.map_err(|_| RunError::Closed)??;
        }
        Ok(inputs)
    }

    /// A cancelled turn that produced nothing hands its prompt back: the rewind record at the prompt's row
    /// (`session.messages` loses it in Node), so the row leaves the thread's items and its context.
    pub async fn prompt_rewound(&self, item: ItemId) -> Result<(), RunError> {
        let (ack, rx) = oneshot::channel();
        self.call(ProducerMsg::PromptRewound { turn: self.turn.clone(), item, ack }, rx).await?
    }

    /// A failed-turn retry's rewind (`prepareAskTurn` shrinking `session.messages`): the model
    /// context restarts at `replacement`, which holds the context less the stale copy of the
    /// failed prompt, then the run's input row. It is the store's `compacted` record that drops
    /// rows from the context, written with nothing taken out of the transcript and no divider, so
    /// the next turn reads the prompt once. Resolves once it is durable (or failed).
    pub async fn context_rewound(&self, replacement: Vec<(ItemId, Value)>) -> Result<(), RunError> {
        let queued = self.queue_context_rewound(replacement).await?;
        self.saved(queued).await
    }

    /// [`Self::context_rewound`], handed on; its save is told by [`Self::saved`].
    pub async fn queue_context_rewound(&self, replacement: Vec<(ItemId, Value)>) -> Result<Queued, RunError> {
        let (ack, rx) = oneshot::channel();
        self.send(ProducerMsg::ContextRewound { turn: self.turn.clone(), replacement, unchanged: false, ack }).await?;
        Ok(Queued { rx, scoped: true })
    }

    /// The model context restarts at the rows it held before the turn's prompt (a refused prompt, `turn-run.mjs` throws before
    /// `askSession`): the context the provider last saw, so the lineage and the continuation stay.
    pub async fn context_restored(&self, replacement: Vec<(ItemId, Value)>) -> Result<(), RunError> {
        let (ack, rx) = oneshot::channel();
        self.call(ProducerMsg::ContextRewound { turn: self.turn.clone(), replacement, unchanged: true, ack }, rx).await?
    }

    /// Appends the `compacted` record and resolves once it is durable, past the run's abort too. `Err`: nothing of it is kept.
    /// One whose write ended with its outcome unknown counts as written, as every record the session goes on holding.
    pub async fn compacted(&self, compaction: Compaction) -> Result<(), RunError> {
        let queued = self.queue_compacted(compaction, None).await?;
        self.saved(queued).await
    }

    /// Appends the `compacted` record and `header` atomically in one durability unit, resolving once both are durable
    /// (or failed).
    pub async fn compacted_with_header(&self, compaction: Compaction, header: mixdog_store::schema::record::HeaderChange) -> Result<(), RunError> {
        let queued = self.queue_compacted_with_header(compaction, header).await?;
        self.saved(queued).await
    }

    /// The thread's conversation `rows` through its own compactor, summarized whatever its size, for a holder that starts
    /// without it ([`super::turn_ops::ManualCompaction::compact_for_heir`]). Nothing is committed: the caller writes the
    /// rows it adopts with [`Self::compacted`].
    pub async fn compact_for_heir(&self, rows: &[Value], budget_tokens: u64) -> Result<Option<Vec<Value>>, CoreError> {
        self.meters.compact_for_heir(&self.thread, rows, budget_tokens, true, None).await
    }

    /// [`Self::compacted`], handed on with the pass that made it, whose [`Self::prepare_report`] is done (for its request, and
    /// for what it left); its save is told by [`Self::saved`].
    pub async fn queue_compacted(&self, compaction: Compaction, pass: Option<Box<mixdog_agent::env::CompactPass>>) -> Result<Queued, RunError> {
        let (ack, rx) = oneshot::channel();
        self.send(ProducerMsg::Compacted { turn: self.turn.clone(), compaction, header: None, pass, ack }).await?;
        Ok(Queued { rx, scoped: false })
    }

    /// [`Self::compacted_with_header`], handed on; its save is told by [`Self::saved`].
    pub async fn queue_compacted_with_header(&self, compaction: Compaction, header: mixdog_store::schema::record::HeaderChange) -> Result<Queued, RunError> {
        let (ack, rx) = oneshot::channel();
        let header: DeferredHeader = Box::new(move |_| header);
        self.send(ProducerMsg::Compacted { turn: self.turn.clone(), compaction, header: Some(header), pass: None, ack }).await?;
        Ok(Queued { rx, scoped: false })
    }
}
fn resolution_sent_before_cancel(rx: &mut oneshot::Receiver<ApprovalResolution>) -> ApprovalResolution {
    rx.try_recv().unwrap_or(ApprovalResolution::Cancelled { at: 0 })
}

#[async_trait]
impl ApprovalGate for RunPort {
    /// Persisted, published, and resolved by the first valid decision, expiry, or the run's
    /// own abort. A thread that closes first resolves it `interrupted`.
    async fn request(&self, ask: ApprovalAsk) -> ApprovalResolution {
        let interrupted = || ApprovalResolution::Interrupted { at: 0 };
        let (reply, mut rx) = oneshot::channel();
        let msg = Ctl::Approval { turn: self.turn.clone(), ask, reply };
        // The control lane, not the producer lane (RL §6.2): back-pressure on the producers
        // cannot hold an approval.
        let asked = self
            .scoped(async {
                self.ctl.send(msg).await.map_err(|_| RunError::Closed)?;
                // The user's decision is a replay's input (its settled signal).
                #[cfg(feature = "replay-settled")]
                let decided = mixdog_ai::transport::replay_bytes::turn_parked(Some(&self.replay_run), &mut rx).await;
                #[cfg(not(feature = "replay-settled"))]
                let decided = (&mut rx).await;
                decided.map_err(|_| RunError::Closed)
            })
            .await;
        match asked {
            Ok(resolution) => resolution,
            Err(RunError::Cancelled) => resolution_sent_before_cancel(&mut rx),
            Err(_) => interrupted(),
        }
    }

    /// On the control lane the call's approvals ride, so the actor holds it before any of them and before the run's end.
    async fn let_go(&self, call_id: &str) {
        let _ = self.scoped(async { self.ctl.send(Ctl::Detach { call_id: call_id.to_owned() }).await.map_err(|_| RunError::Closed) }).await;
    }

    /// Sent whether or not the run still runs or was stopped: an ask of the call left open has nobody waiting for it.
    async fn released(&self, call_id: &str) {
        let _ = self.ctl.send(Ctl::Released { call_id: call_id.to_owned() }).await;
    }

    async fn settle_detached_result(&self, call_id: &str, result_iid: &str, body: Value) {
        let _ = self.ctl.send(Ctl::SettleDetachedResult { call_id: call_id.to_owned(), result_iid: result_iid.to_owned(), body }).await;
    }
}
