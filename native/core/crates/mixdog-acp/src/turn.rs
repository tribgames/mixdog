//! One turn of an agent. A prompt's turn sends the prompt and shows what the agent streams back
//! until the agent closes the prompt. The turn of a reply the agent began on its own shows what
//! has arrived of it and ends: it waits on nothing, so a prompt queued behind it is never held.
//!
//! Every wait of a turn ends with the turn's cancel, the agent's exit or its pipe closing, and
//! every item a turn starts and every call it shows is settled however the turn ends.

use std::collections::HashMap;
use std::collections::HashSet;
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use mixdog_agent::agent_tool::board::JobOwner;
use mixdog_agent::agent_tool::board::NewJob;
use mixdog_agent::agent_tool::scope::Scope;
use mixdog_agent::handed::Handed;
use mixdog_agent::handed::HandedCalls;
use mixdog_agent::handed::Judged;
use mixdog_core_api::domain::approval::ApprovalAsk;
use mixdog_core_api::domain::approval::ApprovalKind;
use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::provider::ToolCall;
use mixdog_core_api::domain::provider::UsdTicks;
use mixdog_core_review::turn_review::line_diff::LineDiffer;
use mixdog_core_run::run_host::progress::RunProgress;
use mixdog_core_run::run_host::progress::StreamKind;
use mixdog_core_session::session::ItemCommit;
use mixdog_core_session::session::run::RunError;
use mixdog_core_session::session::run::new_item_id;
use mixdog_core_session::session::transcript_writer::TurnTranscript;
use mixdog_protocol::ApprovalRemember;
use mixdog_protocol::ApprovalResolution;
use mixdog_protocol::ItemId;
use mixdog_protocol::ItemMeta;
use mixdog_protocol::MaybeBlob;
use mixdog_protocol::ThreadItem;
use mixdog_protocol::ToolCallId;
use mixdog_protocol::TurnId;
use mixdog_rt::TaskClass;
use mixdog_store::schema::record::HeaderChange;
use mixdog_tools::orch::agent::TaskResult;
use serde_json::Value;
use serde_json::json;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::connection::Incoming;
use crate::connection::RpcError;
use crate::mcp::Handover;
use crate::mcp::ToolAsk;
use crate::notice;
use crate::rows;
use crate::rows::AgentTool;
use crate::rows::Picture;
use crate::runs::ShownImage;
use crate::session::AgentSession;
use crate::session::Background;
use crate::session::ContextUse;
use crate::surface::CallMark;
use crate::surface::TurnSurface;
use crate::surface::TurnUsage;

/// What a turn sends the agent.
pub enum Ask {
    /// `session/prompt` with these content blocks.
    Prompt(Vec<Value>),
    /// Nothing: the agent began a reply on its own, and the turn shows what has arrived of it.
    Reply,
}

/// A completed Mixdog tool call whose result was committed locally, then withheld from the agent with a compaction
/// refusal so the turn could roll over. If mid-turn compaction fails and the turn continues on the same session,
/// these results are delivered in the continuation prompt so the agent sees them without re-running the call.
#[derive(Clone, Debug, PartialEq)]
pub struct WithheldToolResult {
    pub tool_name: String,
    pub is_error: bool,
    pub content: Vec<Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TurnEnd {
    Completed {
        /// The text of the reply's last part.
        text: String,
        stop_reason: Option<String>,
        tool_calls: u64,
    },
    /// The agent's context reached Mixdog's compaction trigger mid-turn at a quiet point; the old prompt was cancelled
    /// and its response observed so the caller can compact Mixdog's transcript and continue on a fresh session.
    CompactNeeded {
        due: crate::runs::Due,
        effective_window: u64,
        tool_calls: u64,
        withheld_tool_results: Vec<WithheldToolResult>,
    },
    /// `session/cancel` had already been sent for a mid-turn rollover, then a live `usage_update` below the trigger
    /// arrived before Mixdog's rollover began (external self-compaction): continue in the same session without rolling
    /// over.
    CompactionWithdrawn {
        tool_calls: u64,
        withheld_tool_results: Vec<WithheldToolResult>,
    },
    /// The agent rejected the prompt with a context-length error so the caller can compact and roll over once.
    ContextOverflow {
        message: String,
        used: u64,
        effective_window: Option<u64>,
        tool_calls: u64,
    },
    Interrupted,
    Failed {
        message: String,
        code: Option<i64>,
        /// The agent itself reported the failure for the prompt (its error answer or its notice), as against one of
        /// the turn's own (the process ended, a step before the prompt failed).
        reported: bool,
        /// Optional structured localization payload (code + params + raw detail) for locally generated or typed ACP failures.
        notice: Option<mixdog_agent::env::NoticePayload>,
    },
    /// The agent answered that the signed-in account may not use it; `message` is what it said.
    Refused {
        message: String,
    },
}

/// Callback returning Mixdog's mid-turn automatic compaction trigger (in tokens) for a live effective context window.
pub type MidTurnCompactionTrigger = Arc<dyn Fn(u64) -> Option<u64> + Send + Sync>;

/// Mid-turn automatic compaction configuration for a single ACP turn segment.
#[derive(Clone)]
pub struct MidTurnCompaction {
    pub trigger: MidTurnCompactionTrigger,
    /// Set on fresh sessions opened after a mid-turn rollover: if the session's first live `usage_update` is already
    /// at or over the trigger, mid-turn rollover is disabled for the rest of the turn.
    pub after_rollover: bool,
    /// Set by a turn that sent the rollover's `session/cancel` and then ended without rolling over (the agent failed or
    /// answered otherwise, its process ended, or the user stopped the turn): the agent's session holds answers Mixdog
    /// gave only to move it to a fresh session, and is not to be continued.
    pub left_behind: Arc<std::sync::atomic::AtomicBool>,
}

/// Async hook invoked once a terminal-steer prompt has been acknowledged and its frozen rows durably committed.
pub type PromptFlushedHook =
    Box<dyn FnOnce(Vec<mixdog_core_session::session::SteerInput>) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> + Send>;

/// Ownership handoff of a reserved terminal-steer attempt into [`AgentSession::prompt_with_permit`].
/// Wrapped in a mutex so `TurnContext` remains `Sync` even for arbitrary `Send` `FnOnce` hooks.
pub struct PromptSteerHandoff {
    inner: std::sync::Mutex<Option<(mixdog_core_session::session::run::SteerPermit, PromptFlushedHook)>>,
}

impl PromptSteerHandoff {
    pub fn new(permit: mixdog_core_session::session::run::SteerPermit, on_flushed: PromptFlushedHook) -> Self {
        Self { inner: std::sync::Mutex::new(Some((permit, on_flushed))) }
    }

    pub(crate) fn take(self) -> Option<(mixdog_core_session::session::run::SteerPermit, PromptFlushedHook)> {
        self.inner.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Shared call-id allocator and monotonic synthetic counters across all segments of one logical ACP turn.
#[derive(Clone, Default)]
pub struct TurnCallIds {
    inner: Arc<std::sync::Mutex<TurnCallIdState>>,
}

#[derive(Default)]
struct TurnCallIdState {
    issued: HashSet<String>,
    handed: u64,
    plans: u64,
    pictures: u64,
}

impl TurnCallIds {
    pub(crate) fn issue(&self, session: &AgentSession, agent_id: &str, turn: &str, epoch: u64) -> String {
        let mut state = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let id = session.call_id_avoiding(agent_id, turn, epoch, |id| state.issued.contains(id));
        state.issued.insert(id.clone());
        id
    }

    pub(crate) fn issue_handed(&self, session: &AgentSession, turn: &str, epoch: u64) -> String {
        let mut state = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        state.handed += 1;
        let agent_id = format!("mixdog-{}", state.handed);
        let id = session.call_id_avoiding(&agent_id, turn, epoch, |id| state.issued.contains(id));
        state.issued.insert(id.clone());
        id
    }

    pub(crate) fn issue_plan(&self, session: &AgentSession, turn: &str, epoch: u64) -> String {
        let mut state = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        state.plans += 1;
        let agent_id = format!("plan-{}", state.plans);
        let id = session.call_id_avoiding(&agent_id, turn, epoch, |id| state.issued.contains(id));
        state.issued.insert(id.clone());
        id
    }

    pub(crate) fn next_picture(&self) -> u64 {
        let mut state = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        state.pictures += 1;
        state.pictures
    }

    pub(crate) fn issue_update(&self, session: &AgentSession, earlier: &str, start: u64) -> String {
        let mut state = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let id = session.claim_call_id_avoiding(|n| format!("{earlier}.update-{}", start.saturating_add(n - 1)), |id| state.issued.contains(id));
        state.issued.insert(id.clone());
        id
    }
}

/// What a turn is told besides its prompt.
pub struct TurnContext {
    pub turn: TurnId,
    /// The model the route names, for the usage report.
    pub model: String,
    /// The effort the route names: the tier the agent runs a model it lists at several (`tiers`).
    pub effort: Option<String>,
    pub now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    pub cancel: CancellationToken,
    /// The session's progress cell, which the worker views and a watchdog read; `None` where nothing reads one.
    pub progress: Option<watch::Sender<RunProgress>>,
    /// The session's tools as this turn runs a call of one; `None` for a turn that runs none.
    pub calls: Option<Arc<HandedCalls>>,
    /// Told each tool result the turn gains, with its card diff: the hook of the job that owns a sub-agent's turn.
    pub on_tool_result: Option<ToolResultHook>,
    /// Optional reserved terminal-steer permit handed directly to the ACP prompt writer so
    /// intent journaling, exposure tracking, aborting, and acknowledgement-gated settlement happen cleanly.
    pub prompt_permit: Option<PromptSteerHandoff>,
    /// Optional run port for ACP send-now (`turn/steer` -> prioritize) and capability-gated `_session/steering`.
    pub steer_port: Option<mixdog_core_session::session::RunPort>,
    /// Optional slot populated when ACP send-now cancels the running prompt so the outer loop sends the entry alone.
    pub send_now: Option<Arc<std::sync::Mutex<Option<mixdog_core_api::ids::QueuedId>>>>,
    /// The header change that records the agent's session with the conversation. It is saved once the prompt is
    /// written to the agent and never before: a session is recorded only as holding what the prompt carried to it.
    pub record: Option<HeaderChange>,
    /// A percentage must be evaluated against each report, not against the guess before the first report.
    pub selected_window: crate::runs::AcpWindow,
    /// The session's attachments, used to resolve `AttachmentRef` parts in tool results and steering prompts.
    pub attachments: Option<Arc<dyn crate::runs::Attachments>>,
    /// Where the pictures the agent shows are kept; `None` for a turn whose pictures are shown nowhere.
    pub pictures: Option<Pictures>,
    /// The session's conversation transcript writer for assistant text and delivered user prompts.
    pub transcript: Option<TurnTranscript>,
    /// Set once the turn emits any visible output (text, reasoning, tool call, image card, or visible row).
    pub output_produced: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// Live automatic compaction policy for mid-turn `usage_update` readings; `None` when mid-turn compaction is off.
    pub mid_turn_compaction: Option<MidTurnCompaction>,
    /// Shared logical-turn compaction guard across segments and outer continuation rounds.
    pub compaction_guard: mixdog_agent::limits::CompactionGuard,
    /// Shared call-id allocator across segments and rollovers of one logical turn.
    pub call_ids: TurnCallIds,
    /// Slot for an outer turn loop that may continue after this round (steers, completion reminder, Stop hook):
    /// a normal completion hands its trailing assistant commit here instead of committing before the outer loop decides.
    pub defer_final: Option<Arc<std::sync::Mutex<Option<ItemCommit>>>>,
    /// When true, `runs::serve_with_refusal` owns recovery for `max_tokens`/`refusal` and emits `acp-stopped-early`
    /// only if recovery is exhausted.
    pub defer_cut_short_notice: bool,
    /// Optional per-model/language tail reminder appended to post-rollover and recovery prompts.
    pub tail_reminder: Option<String>,
    /// The lane the images of the turn's tool results are fitted on.
    pub fit: Arc<dyn mixdog_core_api::domain::ext::ToolImageFitter>,
}

/// Where the pictures an agent shows are kept, and what reads a file it names as one.
#[derive(Clone)]
pub struct Pictures {
    pub keep: Arc<dyn crate::runs::Attachments>,
    pub files: Arc<dyn crate::files::TextFiles>,
    /// The folders the agent writes what it makes in: a file it names there, or in the session's folder, is read.
    pub homes: Vec<AbsPath>,
}

/// The largest picture file of the agent's that is kept: the attachment intake's encoded image limit.
pub const PICTURE_MAX_BYTES: u64 = 48 * 1024 * 1024;

use mixdog_js::hex_digit as hex_val;

pub(crate) fn local_file_path(raw: &str) -> String {
    let Some(rest) = raw.strip_prefix("file://").or_else(|| raw.strip_prefix("FILE://")) else {
        return raw.to_owned();
    };
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let raw_bytes = rest.as_bytes();
    let mut decoded_bytes = Vec::with_capacity(raw_bytes.len());
    let mut i = 0;
    while i < raw_bytes.len() {
        if raw_bytes[i] == b'%'
            && i + 2 < raw_bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(raw_bytes[i + 1]), hex_val(raw_bytes[i + 2]))
        {
            decoded_bytes.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        decoded_bytes.push(raw_bytes[i]);
        i += 1;
    }
    let decoded = String::from_utf8_lossy(&decoded_bytes).into_owned();
    let bytes = decoded.as_bytes();
    if bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':' { decoded[1..].to_owned() } else { decoded }
}

impl Pictures {
    /// The bytes and the type of `picture`: decoded, or read from the file it names where that file is in the session's
    /// folder `cwd` or the agent's homes and is a picture by its name.
    async fn bytes(&self, picture: Picture, cwd: &AbsPath) -> Option<(Vec<u8>, String)> {
        match picture {
            Picture::Inline { data, mime } => {
                let bytes = base64::engine::general_purpose::STANDARD.decode(data.trim()).ok()?;
                (!bytes.is_empty() && bytes.len() as u64 <= PICTURE_MAX_BYTES).then_some((bytes, mime))
            }
            Picture::File(path) => {
                let path = local_file_path(&path);
                let extension = std::path::Path::new(&path).extension()?.to_str()?.to_ascii_lowercase();
                let mime = match extension.as_str() {
                    "png" => "image/png",
                    "jpg" | "jpeg" => "image/jpeg",
                    "webp" => "image/webp",
                    "gif" => "image/gif",
                    _ => return None,
                };
                let roots: Vec<AbsPath> = std::iter::once(cwd.clone()).chain(self.homes.iter().cloned()).collect();
                let place = crate::files::inside_file(self.files.as_ref(), &roots, &path).await?;
                let bytes = self.files.read_bytes(place, 0, PICTURE_MAX_BYTES + 1).await.ok()?;
                (!bytes.is_empty() && bytes.len() as u64 <= PICTURE_MAX_BYTES).then(|| (bytes, mime.to_owned()))
            }
        }
    }
}

/// Why the agent stopped short of an answer, by the stop reason it closed its prompt with; `None` for a turn it ended
/// itself.
pub fn cut_short(stop_reason: Option<&str>) -> Option<&'static str> {
    match stop_reason? {
        "refusal" => Some("it refused to go on"),
        "max_tokens" => Some("it reached its limit of output tokens"),
        "max_turn_requests" => Some("it reached its limit of model requests for one turn"),
        _ => None,
    }
}

/// What a turn's owner hears of each tool result: its card diff, where it has one.
pub type ToolResultHook = Arc<dyn Fn(Option<String>) + Send + Sync>;

impl TurnContext {
    fn mark(&self, change: impl FnOnce(&mut RunProgress, i64)) {
        if let Some(progress) = &self.progress {
            let now = (self.now_ms)();
            progress.send_modify(|progress| change(progress, now));
        }
    }

    pub(crate) fn settle_progress(&self, end: &TurnEnd) {
        let stage = if matches!(end, TurnEnd::Failed { .. } | TurnEnd::Refused { .. } | TurnEnd::ContextOverflow { .. }) { "error" } else { "done" };
        self.mark(|progress, now| progress.settle(stage, now, false));
    }
}

/// The time the agent had a turn, which a provider's request time is on the loop's route: the sum of its spans. A span
/// runs from the turn's start, and from each point the agent has the turn back (the answer of the last of its open calls
/// sent to it, the end of a call of its own tool, or its output going on), to the receipt of its next call (a plan it
/// tells is none: it waits on no answer to it), a wait on the user, or the arrival of its answer to the prompt. A call's
/// execution, what the turn does before it sends a call's answer, and an approval wait are in no span; the wait for the
/// agent's output is, as a provider's wait for its first token is in its request time, so a step that streams nothing
/// before its call counts its time too.
#[derive(Debug)]
struct ModelTime {
    /// When the span that is open began.
    open: Option<i64>,
    closed_ms: i64,
    /// A chunk has arrived in this turn.
    started: bool,
}

impl ModelTime {
    /// The time of a turn that started at `now`, the agent's from there.
    fn starting(now: i64) -> Self {
        Self { open: Some(now), closed_ms: 0, started: false }
    }

    /// A chunk of the agent's output or thought arrived; whether it is the turn's first.
    fn chunk(&mut self) -> bool {
        !std::mem::replace(&mut self.started, true)
    }

    /// At `now` the span ends as the agent turns to a call or waits on the user, and one begins as its output goes on.
    fn mark(&mut self, mark: CallMark, now: i64) {
        match mark {
            CallMark::ToolCall | CallMark::ToolApproval => {
                if let Some(from) = self.open.take() {
                    self.closed_ms += (now - from).max(0);
                }
            }
            CallMark::Streaming => self.resume(now),
            CallMark::ToolPhaseCompleted | CallMark::TaskWait(_) => {}
        }
    }

    /// At `now` the agent has the turn back: it holds the answer of the last of its open calls.
    fn resume(&mut self, now: i64) {
        self.open.get_or_insert(now);
    }

    /// The time the agent had the turn by `now`.
    fn worked_ms(&self, now: i64) -> u64 {
        (self.closed_ms + self.open.map_or(0, |from| (now - from).max(0))) as u64
    }
}

/// `TURN_CHECKPOINT_THROTTLE_MS`: streamed text is recorded at most this often, as the loop's run records its own.
const DRAFT_THROTTLE: std::time::Duration = std::time::Duration::from_millis(150);

/// The turn's progress record as it streams: what no record and no row holds yet, and when the last record was written.
#[derive(Debug, Default)]
struct Draft {
    text: String,
    reasoning: String,
    written_at: Option<tokio::time::Instant>,
}

impl Draft {
    /// When what is held is to be written: at once for the turn's first record, else a throttle after the last one;
    /// `None` while nothing is held.
    fn due(&self) -> Option<tokio::time::Instant> {
        if self.text.is_empty() && self.reasoning.is_empty() {
            return None;
        }
        Some(self.written_at.map_or_else(tokio::time::Instant::now, |at| at + DRAFT_THROTTLE))
    }

    /// The record of what is held, taken.
    fn take(&mut self) -> Option<Value> {
        let mut body = serde_json::Map::new();
        for (key, held) in [("text", &mut self.text), ("reasoning", &mut self.reasoning)] {
            if !held.is_empty() {
                body.insert(key.to_owned(), Value::String(std::mem::take(held)));
            }
        }
        (!body.is_empty()).then(|| {
            self.written_at = Some(tokio::time::Instant::now());
            Value::Object(body)
        })
    }

    /// An assistant row holds what the turn streamed: the record has nothing of it to keep.
    fn message_committed(&mut self) {
        self.text.clear();
        self.reasoning.clear();
    }
}

/// Resolves at `due`, and never without one.
async fn until(due: Option<tokio::time::Instant>) {
    match due {
        Some(at) => mixdog_rt::time::sleep(at.saturating_duration_since(tokio::time::Instant::now())).await,
        None => std::future::pending().await,
    }
}

/// The result of an agent's call still open when its turn failed: the agent never told how it ended, so a model that
/// goes on from the turn is told it may have taken effect.
const INTERRUPTED_CALL: &str =
    "Interrupted: the agent's turn failed before this call ended, so whether it took effect is unknown. Check its effect before running it again.";

/// What a call of a Mixdog tool is refused with once the turn rolls over to a fresh session.
const COMPACTED: &str = "Context compacted; continuing in a fresh session.";

/// A call of a Mixdog tool the agent made, as far as it got.
type Running = std::pin::Pin<Box<dyn std::future::Future<Output = Handed> + Send>>;

struct LaunchedAnswer {
    ask: ToolAsk,
    answer: Value,
    aborted: bool,
}

/// Result of a finished launched call, handed back to the turn loop so its row is committed and (for MCP tool calls)
/// its answer is delivered with mid-turn steers once all concurrent calls finish.
struct LaunchedResult {
    row: ItemCommit,
    /// Loaded `<skill>` bodies returned by `Skill` / `skill_view` calls, committed as sourced `Source::Skill` rows.
    skill_bodies: Vec<String>,
    /// Background task id and commit signal for a detached user-input call, so the task amends its provisional row
    /// strictly after commit and the turn blocks follow-up tool calls while the user has not answered yet.
    committed: Option<(String, tokio::sync::oneshot::Sender<()>)>,
    reply: Option<LaunchedAnswer>,
}

fn is_skill_call(name: &str, arguments: &Value) -> bool {
    matches!(name, "Skill" | "skill_view") || (name == "call_tool" && matches!(arguments.get("name").and_then(Value::as_str), Some("Skill" | "skill_view")))
}

/// Pointer coordinate space declared for an ACP session's active model or route:
/// 1. The agent's live reported current model (`session.models().current`), when present.
/// 2. Else the route's configured model (`route_model`), when not `"default"`.
/// 3. Else the preset's declared `model_scope`, when it exclusively admits Gemini models.
pub(crate) fn computer_coordinate_space(session: &AgentSession, route_model: &str) -> mixdog_core_api::domain::computer::CoordinateSpace {
    coordinate_space_for(session.models().current.as_deref(), route_model, &session.preset.quirks.model_scope)
}

fn coordinate_space_for(
    current_model: Option<&str>,
    route_model: &str,
    scope: &crate::preset::ModelScope,
) -> mixdog_core_api::domain::computer::CoordinateSpace {
    use mixdog_core_api::domain::computer::CoordinateSpace;
    if let Some(current) = current_model.filter(|model| !model.is_empty()) {
        return CoordinateSpace::for_model(current);
    }
    if !route_model.is_empty() && route_model != crate::agents::DEFAULT_MODEL {
        return CoordinateSpace::for_model(route_model);
    }
    match scope {
        crate::preset::ModelScope::OnlyPrefixes(prefixes)
            if !prefixes.is_empty() && prefixes.iter().all(|prefix| CoordinateSpace::for_model(prefix) == CoordinateSpace::Normalized1000) =>
        {
            CoordinateSpace::Normalized1000
        }
        _ => CoordinateSpace::FramePixels,
    }
}

/// A call the agent made of a Mixdog tool, run as a task of its own beside the turn's other work: the agent's other
/// calls, its reports and its questions are taken while it runs.
struct Launch {
    ask: ToolAsk,
    /// The call's id in the rows.
    id: String,
    handover: Handover,
    calls: Arc<HandedCalls>,
    session: Arc<AgentSession>,
    coordinate_space: mixdog_core_api::domain::computer::CoordinateSpace,
    attachments: Option<Arc<dyn crate::runs::Attachments>>,
    cwd: String,
    /// The turn's stop: it ends the call where it is.
    stop: CancellationToken,
    /// The turn ends without the call: it goes on as a background task.
    release: CancellationToken,
    /// Takes the call's finished result back to the turn loop.
    ended: tokio::sync::mpsc::UnboundedSender<LaunchedResult>,
    fit: Arc<dyn mixdog_core_api::domain::ext::ToolImageFitter>,
    compaction_guard: mixdog_agent::limits::CompactionGuard,
}

fn image_output_for<'a>(session: &AgentSession, fit: &'a dyn mixdog_core_api::domain::ext::ToolImageFitter) -> crate::mcp::ImageOutput<'a> {
    crate::mcp::ImageOutput {
        supports_images: session.images,
        max_raw_bytes: session.preset.quirks.mcp_max_output_bytes,
        max_inline_text_bytes: session.preset.quirks.max_inline_text_bytes,
        fit,
    }
}

pub(crate) fn budget_tool_name<'a>(name: &'a str, arguments: &'a Value) -> &'a str {
    let bare = name.strip_prefix("mcp__plugin_mixdog_mixdog__").unwrap_or(name);
    if bare == "call_tool"
        && let Some(target) = arguments.get("name").and_then(Value::as_str).map(mixdog_js::js_trim).filter(|s| !s.is_empty())
    {
        return target.strip_prefix("mcp__plugin_mixdog_mixdog__").unwrap_or(target);
    }
    bare
}

fn is_user_input_tool(name: &str, arguments: &Value) -> bool {
    matches!(budget_tool_name(name, arguments), "ask_user" | "handoff_user")
}

impl Launch {
    /// Runs the call until `due` where there is one, its tool's own hold ending by then, and hands the turn its result
    /// row and answer: its result; for a call not over by then, or one the turn ends without, the answer that it goes
    /// on as a background task, no longer the turn's; for one the session's loss or the turn's stop ended where it was
    /// (an approval it waits on included), that.
    async fn run(self, due: Due) {
        let Self { ask, id, handover, calls, session, coordinate_space, attachments, cwd, stop, release, ended, fit, compaction_guard } = self;
        let call = ToolCall { id: id.clone(), name: ask.name.clone(), arguments: ask.arguments.clone(), native_type: None };
        let held = calls.clone();
        let ignore_user_input_wake = !session.steering_supported();
        let mut running: Running = Box::pin(async move { held.call_by_in_space(call, due.hold, coordinate_space, ignore_user_input_wake).await });
        let over = tokio::select! {
            biased;
            outcome = &mut running => Ok(outcome),
            () = session.gone().cancelled() => Err(Some("The agent's session ended before this call did.")),
            () = stop.cancelled() => Err(Some("Cancelled")),
            () = until(due.answer) => Err(None),
            () = release.cancelled() => Err(None),
        };
        let image_output = image_output_for(&session, fit.as_ref());
        let artifacts = calls.artifacts();
        let (row, skill_bodies, committed, answer, aborted) = match over {
            Ok(outcome) => {
                if !outcome.failed
                    && mixdog_agent::limits::is_committed_file_edit(
                        &ask.name,
                        &ask.arguments,
                        outcome.message.ui_diff.as_deref(),
                        Some(&outcome.message.text()),
                    )
                {
                    compaction_guard.record_progress();
                }
                let skill_bodies = if is_skill_call(&ask.name, &ask.arguments) {
                    outcome.follow_ups.iter().filter(|text| text.trim_start().starts_with("<skill>")).cloned().collect()
                } else {
                    Vec::new()
                };
                let fallback = crate::runs::NoAttachments;
                let attachments: &dyn crate::runs::Attachments = attachments.as_deref().unwrap_or(&fallback);
                let budget_name = budget_tool_name(&ask.name, &ask.arguments);
                let answer = crate::mcp::rendered(&outcome, budget_name, image_output, attachments, artifacts.as_deref()).await;
                (rows::tool_message(new_item_id(), &outcome.message), skill_bodies, None, answer, false)
            }
            Err(Some(text)) => {
                drop(running);
                (rows::tool_result(new_item_id(), &id, text.to_owned(), true, None), Vec::new(), None, crate::mcp::result_text(text.to_owned(), true), true)
            }
            Err(None) => {
                calls.let_go(&id).await;
                let result_iid = new_item_id();
                let user_input = is_user_input_tool(&ask.name, &ask.arguments);
                let (committed_tx, pending) = if user_input {
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    (Some(tx), Some((result_iid.clone(), rx)))
                } else {
                    (None, None)
                };
                let budget_name = budget_tool_name(&ask.name, &ask.arguments);
                let task =
                    keep(&handover, &cwd, &ask.name, budget_name, (calls, id.clone(), pending), (image_output, fit.clone()), attachments, artifacts, running);
                session.keep_call(ask.name.clone(), ask.arguments.clone(), task.clone());
                let text = if user_input { crate::mcp::kept_user_input(budget_name, &task) } else { crate::mcp::kept(&ask.name, &task) };
                let row = if user_input {
                    rows::tool_result_pending(result_iid, &id, text.clone())
                } else {
                    rows::tool_result(result_iid, &id, text.clone(), false, None)
                };
                let committed = committed_tx.map(|tx| (task, tx));
                (row, Vec::new(), committed, crate::mcp::result_text(text, false), false)
            }
        };
        let _ = ended.send(LaunchedResult { row, skill_bodies, committed, reply: Some(LaunchedAnswer { ask, answer, aborted }) });
    }
}

/// The provisional result row of a call gone on in the background, and the signal that it is stored.
type PendingRow = (ItemId, tokio::sync::oneshot::Receiver<()>);

/// Lets `running`, a call of the Mixdog tool `tool` that the turn's `calls` let go of under its id, go on as a
/// background task of the session on its table of tool calls, which its `task` tool reads: the task ends with the call
/// and keeps its result whole, images included, its end is delivered to the session, and a cancel of the task stops
/// the call. However the call ends, what it still asks the person is closed. The task's id.
#[allow(clippy::too_many_arguments)]
fn keep(
    handed: &Handover,
    cwd: &str,
    tool: &str,
    budget_tool: &str,
    (calls, id, pending): (Arc<HandedCalls>, String, Option<PendingRow>),
    (image_output, fit): (crate::mcp::ImageOutput<'_>, Arc<dyn mixdog_core_api::domain::ext::ToolImageFitter>),
    attachments: Option<Arc<dyn crate::runs::Attachments>>,
    artifacts: Option<Arc<dyn mixdog_agent::offload::ArtifactStore>>,
    running: Running,
) -> String {
    let (supports_images, max_raw_bytes, max_inline_text_bytes) =
        (image_output.supports_images, image_output.max_raw_bytes, image_output.max_inline_text_bytes);
    let call = mixdog_rt::spawn("acp.kept-call", TaskClass::Work, mixdog_rt::carry_task_locals(running));
    let stop = call.abort_handle();
    let render: Arc<dyn Fn(&Value) -> String + Send + Sync> = Arc::new(|result: &Value| result["content"].as_str().unwrap_or_default().to_owned());
    let tool_name = budget_tool.to_owned();
    let job = NewJob {
        operation: tool.to_owned(),
        owner: JobOwner { caller_session_id: Some(handed.thread.as_str().to_owned()), ..JobOwner::default() },
        cancel: Some(Arc::new(move || stop.abort())),
        block_task_cancel: pending.is_some(),
        cwd: Some(cwd.to_owned()),
        render: Some(render),
        ..NewJob::default()
    };
    let started = handed.tools.tasks().start(job, move |_| async move {
        let ended = call.await;
        if let Some((result_iid, committed_rx)) = pending
            && committed_rx.await.is_ok()
        {
            let body = match &ended {
                Ok(ended) => rows::tool_message(result_iid.clone(), &ended.message).body,
                Err(_) => rows::tool_result(result_iid.clone(), &id, "Cancelled".to_owned(), true, None).body,
            };
            calls.settle_detached_result(&id, result_iid.as_str(), body).await;
        }
        calls.released(&id).await;
        let image_output = crate::mcp::ImageOutput { supports_images, max_raw_bytes, max_inline_text_bytes, fit: fit.as_ref() };
        let fallback = crate::runs::NoAttachments;
        let attachments: &dyn crate::runs::Attachments = attachments.as_deref().unwrap_or(&fallback);
        match ended {
            Ok(ended) if !ended.failed => {
                let kept = crate::mcp::kept_result(&ended, &tool_name, image_output, attachments, artifacts.as_deref()).await;
                let text_only = kept["images"].as_array().is_none_or(Vec::is_empty);
                Ok(Some(if text_only { TaskResult::Content(kept["content"].as_str().unwrap_or_default().to_owned()) } else { TaskResult::Json(kept) }))
            }
            Ok(ended) => Err(crate::mcp::text_of(&ended, &tool_name, image_output, attachments, artifacts.as_deref()).await),
            Err(_) => Err("The call was stopped before it ended.".to_owned()),
        }
    });
    started.expect("the table gives a task that names no id a new one")
}

/// When a call of a Mixdog tool that reached the session's server at `received` is answered at the latest, for an agent
/// that gives such a call up after `deadline`: a tenth of the deadline before it, for the answer's way back. `None`
/// for an agent that waits until the call ends.
fn answer_due(deadline: Option<Duration>, received: tokio::time::Instant) -> Option<tokio::time::Instant> {
    // The tenth covers the answer's way back: the call's row stored, the MCP reply sent and read by the agent's CLI.
    deadline.map(|deadline| received + deadline - deadline / 10)
}

/// When a tool that holds its answer for work to end (`shell`'s foreground wait, `task` wait) ends its hold, for such a
/// call: a fifth of the deadline before it, so the tool answers as it does at its own limit before [`answer_due`].
fn hold_due(deadline: Option<Duration>, received: tokio::time::Instant) -> Option<std::time::Instant> {
    // The tenth beyond `answer_due`'s covers what follows the hold: the tool's own answer (its output read, a command moved
    // to the background) and the pipeline after it (hooks, the result's offload).
    deadline.map(|deadline| (received + deadline - deadline / 5).into_std())
}

/// When the call is answered at the latest ([`answer_due`]) and when the tool's own hold ends ([`hold_due`]).
#[derive(Clone, Copy, Default)]
struct Due {
    answer: Option<tokio::time::Instant>,
    hold: Option<std::time::Instant>,
}

impl Due {
    fn of(deadline: Option<Duration>, received: tokio::time::Instant) -> Self {
        Self { answer: answer_due(deadline, received), hold: hold_due(deadline, received) }
    }
}

struct Call {
    /// The call's id in the turn's rows.
    id: String,
    tool: AgentTool,
    /// Its tool row is committed.
    closed: bool,
    /// Its assistant card was opened as a `media` tool call.
    opened_as_media: bool,
    /// Its committed edit has already been credited to the compaction guard.
    edit_credited: bool,
}

/// State of mid-turn compaction when a live `usage_update` reaches Mixdog's trigger.
#[derive(Clone, Copy, Debug)]
enum MidTurnCompact {
    /// Context crossed the trigger while quiet; the reading describes the completed step and may be superseded by the
    /// external agent's own self-compaction. Never cancels a tool call on stale information.
    Armed { due: crate::runs::Due, effective_window: u64 },
    /// A tool call started after `Armed`, and no fresh live `usage_update` has yet reported whether that step
    /// self-compacted or stayed over the trigger; `settled` marks that the observed round returned to quiet without a
    /// usage report.
    Observing { due: crate::runs::Due, effective_window: u64, settled: bool },
    /// Confirmed over the trigger while quiet after observing a step; wait to see whether the agent finishes
    /// (`Incoming::Response`) or starts new work.
    Confirmed { due: crate::runs::Due, effective_window: u64 },
    /// Work was open when the trigger was crossed, or new work began after confirmation; roll over at the next
    /// provably quiet point.
    Trigger { due: crate::runs::Due, effective_window: u64 },
    /// Quiet point reached: `session/cancel` was sent and the loop is observing updates until the agent answers the prompt.
    Cancelling { due: crate::runs::Due, effective_window: u64 },
    /// `session/cancel` was already sent, then a live `usage_update` below the trigger arrived before the prompt closed
    /// (before Mixdog's rollover began): continue in the same already-compacted session.
    Withdrawn,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum StepUsage {
    /// No model step is awaiting a live `usage_update`; the next model output with no turn calls open starts one.
    #[default]
    Idle,
    /// The current/upcoming model step already received its live `usage_update` and has not finished any tool call yet.
    Received,
    /// The current model step started without a live `usage_update`; `sealed` holds prior tool tokens already submitted
    /// into it, and `tools_handed` marks that this step already delivered at least one tool answer or closed an agent tool.
    Awaiting { sealed: u64, tools_handed: bool },
}

struct Reply<'a> {
    session: &'a Arc<AgentSession>,
    surface: Arc<dyn TurnSurface>,
    context: &'a TurnContext,
    replying: bool,
    cwd: String,
    /// How many times calls have left the session's model context, as the session counted at the turn's start.
    epoch: u64,
    text: Option<(ItemId, String)>,
    /// White space the agent sent before any text of an item: it opens none.
    blank: String,
    reasoning: Option<(ItemId, String)>,
    /// The turn's calls by the agent's id of each.
    calls: HashMap<String, Call>,
    /// The agent's call ids in the order it made them.
    order: Vec<String>,
    /// Results shown here of calls an earlier turn made.
    late: u64,
    last_text: String,
    /// Non-blank text committed via `end_text` (e.g. before a thought) that counts as a standalone
    /// answer only if no tool call follows before the segment closes.
    standalone_text_pending: bool,
    /// Buffered `self.text` preceded a Mixdog tool call whose card has not been opened (e.g. refused on rollover).
    text_attached_to_call: bool,
    /// The step the spinner was last told of.
    marked: Option<CallMark>,
    model_time: ModelTime,
    /// Calls of Mixdog tools the agent made through the session's server.
    handed: u64,
    /// How many of those run now, and their tasks.
    running: usize,
    /// How many of those are the writes of the agent's plans.
    planning: usize,
    launches: Vec<tokio::task::JoinHandle<()>>,
    /// Where a call of a Mixdog tool tells the turn it ended, with its result row and answer.
    launched: tokio::sync::mpsc::UnboundedSender<LaunchedResult>,
    /// Ends the calls of Mixdog tools still running where they are: the turn's cancel, or its end on a failure.
    stop: CancellationToken,
    /// Lets the calls of Mixdog tools still running go on as background tasks: the turn ends without them.
    release: CancellationToken,
    /// The cards of the pictures the turn showed.
    shown: HashSet<String>,
    /// The agent's ids of its own reports of those calls: Mixdog shows each as its tool's call, once.
    reports: HashSet<String>,
    /// The names of the tools the session's server lists, as last read in this turn.
    listed: Option<Vec<String>>,
    /// The `tools/list` digest observed when `listed` was populated.
    tools_digest: Option<String>,
    /// Everything the agent said in the turn.
    said: String,
    differ: LineDiffer,
    /// The latest unreported context report actually observed and surfaced by this turn, with its report count.
    seen_context: Option<(u64, ContextUse)>,
    /// The window the session was last told the agent holds its context in.
    window: Option<u64>,
    /// The occupancy the session was last told the agent's context holds.
    occupancy: Option<u64>,
    /// Tracks whether the current model step is awaiting or has received its live `usage_update`, and holds the
    /// estimated tokens of prior tool batch(es) already submitted into an unmeasured step (cleared in full on that
    /// reading so per-round estimation error never accumulates across rounds).
    step_usage: StepUsage,
    /// The estimated tokens of the tool answers handed in the current batch, not yet entered into a model request.
    appended: u64,
    /// Inline UTF-16 characters of non-excluded tool results already handed in the current tool batch (reset on a new
    /// live usage report or model output with no turn calls open).
    batch_inline_chars: usize,
    /// Mid-turn compaction state once the agent's context, as read or as its next request is estimated, reaches Mixdog's trigger.
    mid_turn_compact: Option<MidTurnCompact>,
    /// Whether this segment has already observed a live `usage_update` with `used > 0`.
    saw_live_usage: bool,
    /// Set when a fresh post-rollover session's first live `usage_update` is already at or over the trigger.
    mid_turn_disabled: bool,
    /// Completed Mixdog tool results committed locally and withheld with a compaction refusal.
    withheld_tool_results: Vec<WithheldToolResult>,
    /// The cost the agent reported in `usage_update` during this turn.
    cost: Option<UsdTicks>,
    /// The agent's text held back while it may be its notice of a failure of its own: the prompt's end tells whether it
    /// is one, and any real output the agent sends after it shows it as reply text.
    held: Option<notice::Held>,
    draft: Draft,
    /// User-input calls (`ask_user`, `handoff_user`) moved to background tasks during this turn; follow-up tool calls
    /// in the same turn are refused while any of them is still running.
    pending_user_input_tasks: Vec<String>,
    /// Cancelled when `turn::run` exits on any path so armed HTTP steer writers are signalled to finish or abort.
    turn_end: CancellationToken,
}

/// The option the agent is answered with for how the user's approval ended, by the options' kinds. The agent's
/// lasting option writes a rule into the agent's own settings, so it is the answer only to the user's own lasting
/// approval; every other approval is for this one call, and what the user wants remembered for the session Mixdog
/// remembers itself. `lasting_asked`: the agent offered no option for one call, and the user was asked for the
/// lasting one in so many words.
pub fn chosen_option(resolution: &ApprovalResolution, options: &[(String, String)], lasting_asked: bool) -> Option<String> {
    let of = |kind: &str| options.iter().find(|(_, k)| k == kind).map(|(id, _)| id.clone());
    match resolution {
        ApprovalResolution::Decided { decision, .. } if decision.approved => {
            let lasting = lasting_asked || decision.remember == Some(ApprovalRemember::Always);
            if lasting { of("allow_always").or_else(|| of("allow_once")) } else { of("allow_once") }
        }
        // A session with nobody to ask refuses, as it refuses Mixdog's own calls.
        ApprovalResolution::Decided { .. } | ApprovalResolution::Unavailable { .. } => rejection(options),
        _ => None,
    }
}

/// The agent's option that refuses a call: for this one call where it offers that, else the only refusal it offers.
pub(crate) fn rejection(options: &[(String, String)]) -> Option<String> {
    let of = |kind: &str| options.iter().find(|(_, k)| k == kind).map(|(id, _)| id.clone());
    of("reject_once").or_else(|| of("reject_always"))
}

/// The options of a permission request: each one's id and kind.
fn options_of(params: &Value) -> Vec<(String, String)> {
    params
        .get("options")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|option| Some((option.get("optionId")?.as_str()?.to_owned(), option.get("kind").and_then(Value::as_str).unwrap_or_default().to_owned())))
        .collect()
}

pub(crate) fn outcome(option: Option<String>) -> Value {
    match option {
        Some(option) => json!({ "outcome": { "outcome": "selected", "optionId": option } }),
        None => json!({ "outcome": { "outcome": "cancelled" } }),
    }
}

/// What a tool answer adds to the agent's context: the session's token estimate of its text blocks, as a provider
/// session's pre-send pass prices what was appended since its last reading.
fn answer_tokens(answer: &Value, chars_per_token: Option<f64>) -> u64 {
    let blocks = answer.get("content").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    crate::mcp::blocks_inline_tokens(blocks, chars_per_token)
}

/// The cost reported by a `usage_update` when given in USD.
pub(crate) fn cost_of(update: &Value) -> Option<UsdTicks> {
    let cost = update.get("cost")?.as_object()?;
    if let Some(currency) = cost.get("currency").and_then(Value::as_str)
        && !currency.eq_ignore_ascii_case("usd")
    {
        return None;
    }
    UsdTicks::from_usd(cost.get("amount").and_then(Value::as_f64)?)
}

impl Reply<'_> {
    fn agent(&self) -> &str {
        &self.session.preset.id
    }

    /// What the cards of the agent's own tools' calls are named after.
    fn cards(&self) -> &str {
        &self.session.preset.tool_prefix
    }

    fn meta(&self) -> ItemMeta {
        ItemMeta { turn_id: Some(self.context.turn.clone()), ..ItemMeta::default() }
    }

    /// Tells the spinner the step the turn is at, once per change: it reads as a turn of the loop does. A surface that
    /// is gone has no spinner to tell.
    async fn mark(&mut self, mark: CallMark) {
        self.model_time.mark(mark, (self.context.now_ms)());
        self.show_mark(mark).await;
    }

    /// Tells the spinner the step the turn is at, once per change, with no change to the agent's time.
    async fn show_mark(&mut self, mark: CallMark) {
        if self.marked != Some(mark) {
            self.marked = Some(mark);
            let _ = self.surface.call_mark(mark).await;
        }
    }

    /// The step after a call ended: another call still runs, or the calls are over and the agent goes on.
    async fn mark_after_call(&mut self) {
        let running = self.calls_open();
        self.mark(if running { CallMark::ToolCall } else { CallMark::ToolPhaseCompleted }).await;
    }

    /// A call the agent waits on has not been answered yet: one of a Mixdog tool still runs, or one of its own is open. The
    /// writes of its plans are none: it waits on no answer to a plan.
    fn calls_open(&self) -> bool {
        self.running > self.planning || self.calls.values().any(|call| !call.closed)
    }

    /// Calls of Mixdog tools run: the spinner shows them running, or waiting on the user for as long as the session's
    /// `progress` counts an approval wait. Where the only one is a plan's write, the agent waits on none of them: they
    /// are shown, and its time goes on.
    async fn calls_progress(&mut self, progress: Option<&watch::Receiver<RunProgress>>) {
        let now = (self.context.now_ms)();
        let waiting = progress.is_some_and(|progress| progress.borrow().snapshot(now).is_some_and(|snapshot| snapshot.awaiting_user));
        let mark = if waiting { CallMark::ToolApproval } else { CallMark::ToolCall };
        if self.calls_open() {
            self.mark(mark).await;
        } else {
            self.show_mark(mark).await;
        }
    }

    /// Waits for `work` of the session's own pipeline on a call. The spinner shows the call running, and waiting on
    /// the user for as long as the pipeline holds an approval open (the session's progress counts that wait).
    async fn piped<T>(&mut self, work: impl std::future::Future<Output = T>) -> T {
        self.mark(CallMark::ToolCall).await;
        let mut progress = self.context.progress.as_ref().map(watch::Sender::subscribe);
        tokio::pin!(work);
        loop {
            tokio::select! {
                biased;
                outcome = &mut work => break outcome,
                Some(Ok(())) = async { Some(progress.as_mut()?.changed().await) } => {
                    let now = (self.context.now_ms)();
                    let waiting = progress.as_ref().is_some_and(|progress| progress.borrow().snapshot(now).is_some_and(|snapshot| snapshot.awaiting_user));
                    self.mark(if waiting { CallMark::ToolApproval } else { CallMark::ToolCall }).await;
                }
            }
        }
    }

    /// The agent reported its context or cost: the window it names is the session's, and any reported cost is kept. `report` is
    /// the reading as the session routed it; a null `update` is a report owed from before the turn. The reading is the turn's to
    /// acknowledge ([`Self::acknowledge`]) once the surface took what it changed.
    async fn context_reported(&mut self, update: &Value, report: Option<(u64, ContextUse)>, is_live: bool) -> Result<(), RunError> {
        let cost_changed = match cost_of(update) {
            Some(cost) => {
                let changed = self.cost != Some(cost);
                self.cost = Some(cost);
                changed
            }
            None => false,
        };
        if let Some((count, mut context)) = report {
            let active_model = self.session.models().current;
            context.size = self.session.preset.quirks.effective_context_window_for(&self.context.model, active_model.as_deref(), context.size);
            if self.window != Some(context.size) {
                self.window = Some(context.size);
                self.surface.window(context.size, self.context.selected_window).await?;
            }
            let occupancy_changed = self.occupancy != Some(context.used) && context.used > 0;
            let first_live = is_live && context.used > 0 && !self.saw_live_usage;
            if is_live && context.used > 0 {
                let duplicate = !first_live && self.occupancy == Some(context.used);
                if !duplicate {
                    let dropped = matches!(self.occupancy, Some(prev) if context.used < prev);
                    match self.step_usage {
                        StepUsage::Awaiting { tools_handed, .. } => {
                            // Clears the sealed prior-batch estimate in full so estimation error never ratchets, while
                            // preserving current-batch `appended` answers not included in this step's usage.
                            self.step_usage = if tools_handed { StepUsage::Idle } else { StepUsage::Received };
                        }
                        StepUsage::Idle | StepUsage::Received => {
                            if !self.calls_open() {
                                self.appended = 0;
                                self.step_usage = StepUsage::Received;
                            }
                        }
                    }
                    if !self.calls_open() || dropped {
                        self.batch_inline_chars = 0;
                    }
                }
                self.saw_live_usage = true;
            }
            if occupancy_changed || cost_changed {
                if context.used > 0 {
                    self.occupancy = Some(context.used);
                }
                let usage = TurnUsage {
                    context: Some(context),
                    cost: self.cost,
                    model: self.context.model.clone(),
                    started_at_ms: (self.context.now_ms)(),
                    ..TurnUsage::default()
                };
                self.surface.context_update(usage).await?;
            }
            self.seen_context = Some((count, context));
            let effective = self.context.selected_window.effective(context.size);
            if !self.replying
                && let Some(cfg) = &self.context.mid_turn_compaction
                && let Some(trigger) = (cfg.trigger)(effective)
            {
                let projected = context.used.saturating_add(self.pending_appended()).saturating_add(self.withheld_tokens());
                if first_live && cfg.after_rollover && context.used >= trigger {
                    self.mid_turn_disabled = true;
                    if matches!(
                        self.mid_turn_compact,
                        Some(
                            MidTurnCompact::Armed { .. } | MidTurnCompact::Observing { .. } | MidTurnCompact::Confirmed { .. } | MidTurnCompact::Trigger { .. }
                        )
                    ) {
                        self.mid_turn_compact = None;
                    }
                }
                if is_live && !self.mid_turn_disabled && projected >= trigger {
                    let projected_only = context.used < trigger;
                    let due = crate::runs::Due { used: if projected_only { projected } else { context.used }, trigger };
                    self.mid_turn_compact = Some(match self.mid_turn_compact {
                        Some(MidTurnCompact::Withdrawn) => MidTurnCompact::Withdrawn,
                        Some(MidTurnCompact::Cancelling { .. }) => MidTurnCompact::Cancelling { due, effective_window: effective },
                        Some(MidTurnCompact::Trigger { .. }) => MidTurnCompact::Trigger { due, effective_window: effective },
                        _ if projected_only || !self.is_quiet() => MidTurnCompact::Trigger { due, effective_window: effective },
                        Some(MidTurnCompact::Observing { .. } | MidTurnCompact::Confirmed { .. }) => {
                            MidTurnCompact::Confirmed { due, effective_window: effective }
                        }
                        _ => MidTurnCompact::Armed { due, effective_window: effective },
                    });
                } else if is_live && context.used > 0 && projected < trigger {
                    match self.mid_turn_compact {
                        Some(
                            MidTurnCompact::Armed { .. } | MidTurnCompact::Observing { .. } | MidTurnCompact::Confirmed { .. } | MidTurnCompact::Trigger { .. },
                        ) => {
                            // The agent compacted its own context before the prompt was cancelled: nothing is left to compact.
                            self.mid_turn_compact = None;
                        }
                        Some(MidTurnCompact::Cancelling { .. }) => {
                            // A below-trigger reading arrived before Mixdog's rollover began: withdraw the rollover.
                            self.mid_turn_compact = Some(MidTurnCompact::Withdrawn);
                        }
                        _ => {}
                    }
                }
            }
        } else if cost_changed {
            let usage = TurnUsage { cost: self.cost, model: self.context.model.clone(), started_at_ms: (self.context.now_ms)(), ..TurnUsage::default() };
            self.surface.context_update(usage).await?;
        }
        Ok(())
    }

    /// Marks the readings of its context this turn handed to its surface as told; each was told after all before it, and those
    /// after the last stay owed to a later turn.
    fn acknowledge(&self) {
        if let Some((count, _)) = self.seen_context {
            self.session.mark_context_reported(count);
        }
    }

    /// Tells the turn's owner of a tool result the turn gained.
    fn result_told(&self, diff: Option<String>) {
        if let Some(hook) = &self.context.on_tool_result {
            hook(diff);
        }
    }

    async fn end_reasoning(&mut self) -> Result<(), RunError> {
        match self.reasoning.take() {
            Some((item, text)) => self.surface.reasoning_completed(item, text).await,
            None => Ok(()),
        }
    }

    fn mark_output(&self) {
        if let Some(flag) = &self.context.output_produced {
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// Commits an assistant row of `text` and the `calls` it makes. The row holds what the progress record held of the
    /// reply, and text it holds is the turn's last word so far.
    async fn commit_assistant(&mut self, surface: &dyn TurnSurface, item: ItemId, text: &str, calls: Vec<(String, String, Value)>) -> Result<(), RunError> {
        self.mark_output();
        self.draft.message_committed();
        let has_calls = !calls.is_empty();
        let has_standalone_text = !text.trim().is_empty() && !has_calls;
        if !text.trim().is_empty() {
            self.last_text = text.to_owned();
            if has_calls && let Some(transcript) = &self.context.transcript {
                transcript.assistant_text(text);
            }
        }
        surface.commit(rows::assistant(item, text, calls)).await?;
        if has_standalone_text {
            self.standalone_text_pending = true;
        }
        Ok(())
    }

    /// Commits the text shown so far as an assistant row of its own.
    async fn end_text(&mut self, surface: &dyn TurnSurface) -> Result<(), RunError> {
        self.blank.clear();
        let attached_to_call = std::mem::take(&mut self.text_attached_to_call);
        let Some((item, text)) = self.text.take() else { return Ok(()) };
        self.commit_assistant(surface, item, &text, Vec::new()).await?;
        if attached_to_call {
            self.standalone_text_pending = false;
        }
        Ok(())
    }

    /// Marks any buffered or pending text as a preamble to a model tool call that did not open a card yet.
    fn note_call_started_without_card(&mut self) {
        self.standalone_text_pending = false;
        if self.text.is_some() {
            self.text_attached_to_call = true;
        }
    }

    /// Closes trailing text at turn end: plain commit on error/cancel/compact/refusal/cut-short, final commit when the
    /// turn ends here, or deferred into `context.defer_final` when an outer loop still decides whether to continue.
    async fn end_text_close(&mut self, surface: &dyn TurnSurface, mode: TextClose) -> Result<(), RunError> {
        self.blank.clear();
        let pending_standalone = std::mem::take(&mut self.standalone_text_pending);
        let attached_to_call = std::mem::take(&mut self.text_attached_to_call);
        let is_refusal = matches!(mode, TextClose::Refusal);
        let Some((item, text)) = self.text.take() else {
            if pending_standalone && !is_refusal {
                self.context.compaction_guard.record_progress();
            }
            return Ok(());
        };
        self.mark_output();
        self.draft.message_committed();
        let counts_as_answer = ((!text.trim().is_empty() && !attached_to_call) || pending_standalone) && !is_refusal;
        if !text.trim().is_empty() {
            self.last_text = text.to_owned();
        }
        let commit = rows::assistant(item, &text, Vec::new());
        if matches!(mode, TextClose::FinalOrDefer)
            && let Some(slot) = &self.context.defer_final
        {
            *slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(commit);
            if counts_as_answer {
                self.context.compaction_guard.record_progress();
            }
            return Ok(());
        }
        let res = match mode {
            TextClose::Plain | TextClose::Refusal => surface.commit(commit.clone()).await,
            TextClose::FinalOrDefer => surface.commit_final(commit.clone()).await,
        };
        if matches!(res, Err(RunError::Cancelled)) {
            if surface.closing().commit(commit).await.is_ok() && counts_as_answer {
                self.context.compaction_guard.record_progress();
            }
            return Err(RunError::Cancelled);
        }
        if res.is_ok() && counts_as_answer {
            self.context.compaction_guard.record_progress();
        }
        res
    }

    /// Writes the turn's progress record of what it streamed since the last one, when that is due or `now`.
    async fn write_draft(&mut self, now: bool) -> Result<(), RunError> {
        if !now && self.draft.due().is_none_or(|due| due > tokio::time::Instant::now()) {
            return Ok(());
        }
        match self.draft.take() {
            Some(body) => self.surface.draft(body).await,
            None => Ok(()),
        }
    }

    /// Shows the text held back as a possible notice where `update` shows the agent went on past it; `false` while it
    /// stays held.
    async fn went_on(&mut self, update: &Value) -> Result<bool, RunError> {
        let held = self.held.is_some();
        let (calls, reports) = (&self.calls, &self.reports);
        match notice::other(&mut self.held, update, |id| calls.contains_key(id) || reports.contains(id)) {
            Some(released) => self.text(&released).await.map(|()| true),
            None => Ok(!held),
        }
    }

    /// Shows the chunk held back as a possible notice: the agent went on after it, so it is the reply's.
    async fn show_held(&mut self) -> Result<(), RunError> {
        match notice::release(&mut self.held) {
            Some(held) => self.text(&held).await,
            None => Ok(()),
        }
    }

    fn mark_stream_activity(&self, kind: StreamKind, has_content: bool) {
        let resume = has_content && !self.calls_open();
        self.context.mark(|progress, now| {
            if resume {
                progress.resumed_stream_delta(kind, now);
            } else {
                progress.stream_delta(kind, now);
            }
        });
    }

    /// An item is opened by the first chunk that shows something, so none is left open with nothing to commit.
    async fn text(&mut self, chunk: &str) -> Result<(), RunError> {
        self.said.push_str(chunk);
        if self.text.is_none() && chunk.trim().is_empty() {
            self.blank.push_str(chunk);
            return Ok(());
        }
        if !self.calls_open() {
            self.seal_appended();
            self.batch_inline_chars = 0;
        }
        self.mark_output();
        self.mark_stream_activity(StreamKind::Text, !chunk.trim().is_empty());
        self.mark(CallMark::Streaming).await;
        self.note_chunk();
        let shown = match &mut self.text {
            Some((_, text)) => {
                text.push_str(chunk);
                chunk.to_owned()
            }
            None => {
                self.end_reasoning().await?;
                let item = new_item_id();
                self.surface
                    .item_started(ThreadItem::AgentMessage {
                        id: item.clone(),
                        text: MaybeBlob::Inline(String::new()),
                        imported_tool_runs: Vec::new(),
                        meta: self.meta(),
                    })
                    .await?;
                let text = std::mem::take(&mut self.blank) + chunk;
                self.text = Some((item, text.clone()));
                text
            }
        };
        self.draft.text.push_str(&shown);
        let (item, _) = self.text.as_ref().expect("the text item is open");
        self.surface.delta(item.clone(), shown).await?;
        self.write_draft(false).await
    }

    /// A chunk of the agent's output or thought arrived; the turn's first is logged, so the log times the wait for it.
    fn note_chunk(&mut self) {
        if self.model_time.chunk() {
            mixdog_rt::turn_trace!("[acp] agent session {} gave the first output of its turn", self.session.session_id);
        }
    }

    async fn thought(&mut self, chunk: &str) -> Result<(), RunError> {
        let has_content = !chunk.trim().is_empty();
        if !self.calls_open() && has_content {
            self.seal_appended();
            self.batch_inline_chars = 0;
        }
        self.mark_stream_activity(StreamKind::Reasoning, has_content);
        self.mark(CallMark::Streaming).await;
        self.note_chunk();
        let surface = self.surface.clone();
        self.end_text(surface.as_ref()).await?;
        if self.reasoning.is_none() {
            let item = new_item_id();
            self.surface.item_started(ThreadItem::Reasoning { id: item.clone(), summary: Vec::new(), content: Vec::new(), meta: self.meta() }).await?;
            self.reasoning = Some((item, String::new()));
        }
        let (item, text) = self.reasoning.as_mut().expect("the reasoning item was just opened");
        text.push_str(chunk);
        let item = item.clone();
        self.draft.reasoning.push_str(chunk);
        self.surface.reasoning_delta(item, chunk.to_owned()).await?;
        self.write_draft(false).await
    }

    /// The result of a call an earlier turn made, which that turn closed as still running: an item of its own that
    /// names the earlier call, so no call id is in two turns.
    async fn late_result(&mut self, agent_id: &str, mut earlier: Background) -> Result<(), RunError> {
        self.end_reasoning().await?;
        let surface = self.surface.clone();
        self.end_text(surface.as_ref()).await?;
        let id = self.context.call_ids.issue(self.session, agent_id, self.context.turn.as_str(), self.epoch);
        self.late += 1;
        let (name, arguments) = earlier.tool.late_card(self.cards(), &earlier.id);
        let opened_as_media = name == "media";
        let embed = opened_as_media && earlier.tool.status != "failed";
        let pictures = if embed { earlier.tool.pictures() } else { Vec::new() };
        let prompt_aspect = if embed { earlier.tool.picture_request() } else { (String::new(), None) };
        if embed {
            earlier.tool.drop_pictures();
        }
        self.commit_assistant(surface.as_ref(), new_item_id(), "", vec![(id.clone(), name, arguments)]).await?;
        let (prompt, aspect) = prompt_aspect;
        let (result_text, rest) = self.picture_result_or(agent_id, pictures, &prompt, aspect.as_deref(), earlier.tool.result_text()).await;
        let diff = earlier.tool.diff(&self.differ);
        let is_edit = earlier.tool.status != "failed"
            && !mixdog_agent::limits::is_dry_run_args(&earlier.tool.input)
            && (diff.as_deref().is_some_and(|d| !d.trim().is_empty()) || matches!(earlier.tool.kind.as_str(), "edit" | "delete" | "move"));
        if is_edit {
            self.context.compaction_guard.record_progress();
        }
        self.commit_result(rows::tool_result(new_item_id(), &id, result_text, earlier.tool.status == "failed", diff)).await?;
        self.show_late_pictures(agent_id, rest, &prompt, aspect.as_deref()).await?;
        if !embed {
            self.show_pictures_of(agent_id, &earlier.tool).await?;
        }
        Ok(())
    }

    /// The item and text of the assistant row a new call is made under: the text shown before it, settled, or a new item.
    async fn text_before_call(&mut self) -> Result<(ItemId, String), RunError> {
        self.end_reasoning().await?;
        self.blank.clear();
        self.standalone_text_pending = false;
        self.text_attached_to_call = false;
        match self.text.take() {
            Some((item, text)) => {
                self.surface.text_settled(item.clone()).await?;
                Ok((item, text))
            }
            None => Ok((new_item_id(), String::new())),
        }
    }

    /// The call's state after `update`; a call first heard of gets its card: the assistant row that makes it,
    /// under the item of the text shown before it. `None` for an update of no call of this turn.
    async fn call(&mut self, update: &Value) -> Result<Option<String>, RunError> {
        let Some(agent_id) = update.get("toolCallId").and_then(Value::as_str).map(str::to_owned) else { return Ok(None) };
        self.context.mark(|progress, now| progress.stream_delta(StreamKind::Tool, now));
        if self.reports.contains(&agent_id) {
            return Ok(None);
        }
        if !self.calls.contains_key(&agent_id) && self.is_mixdog_call(update).await {
            self.reports.insert(agent_id);
            self.note_call_started_without_card();
            return Ok(None);
        }
        self.call_card(update).await
    }

    /// [`Self::call`] for a call that is shown as the agent's own, whatever it is a call of.
    async fn call_card(&mut self, update: &Value) -> Result<Option<String>, RunError> {
        let Some(agent_id) = update.get("toolCallId").and_then(Value::as_str).map(str::to_owned) else { return Ok(None) };
        if let Some(call) = self.calls.get_mut(&agent_id) {
            // A call whose result row is stored has a later report that changes its result shown as a result of its own.
            let shown = call.closed.then(|| (call.tool.status.clone(), call.tool.result_text(), call.tool.diff(&self.differ)));
            call.tool.merge(update);
            if let Some(shown) = shown {
                if shown != (call.tool.status.clone(), call.tool.result_text(), call.tool.diff(&self.differ)) {
                    self.result_updated(&agent_id).await?;
                } else {
                    self.show_pictures(&agent_id).await?;
                }
                return Ok(Some(agent_id));
            }
        } else if let Some(ended) = self.session.background_update(&agent_id, update) {
            if ended && let Some(earlier) = self.session.background_shown(&agent_id) {
                self.late_result(&agent_id, earlier).await?;
            }
            return Ok(None);
        } else {
            let mut tool = AgentTool { id: agent_id.clone(), ..AgentTool::default() };
            tool.merge(update);
            let (item, text) = self.text_before_call().await?;
            let id = self.context.call_ids.issue(self.session, &agent_id, self.context.turn.as_str(), self.epoch);
            let (name, arguments) = tool.card(self.cards());
            let opened_as_media = name == "media";
            self.context.mark(|progress, now| progress.tool_call(Some(&name), now));
            // The call is the turn's once its row is stored, and from then on the turn's end gives it a result: a row
            // the session did not take leaves no call to close, so no result is written for a call that is not there.
            let surface = self.surface.clone();
            self.commit_assistant(surface.as_ref(), item, &text, vec![(id.clone(), name, arguments)]).await?;
            self.mark(CallMark::ToolCall).await;
            if !self.calls_open() {
                self.seal_appended();
            }
            self.order.push(agent_id.clone());
            self.calls.insert(agent_id.clone(), Call { id, tool, closed: false, opened_as_media, edit_credited: false });
            self.note_mid_turn_tool_activity();
        }
        let ended = self.calls.get(&agent_id).is_some_and(|call| !call.closed && call.tool.ended());
        if ended {
            let surface = self.surface.clone();
            self.close_call(surface.as_ref(), &agent_id, None).await?;
            self.show_pictures(&agent_id).await?;
            self.mark_after_call().await;
            // The agent ran the call itself: it holds the call's result as it tells of its end.
            self.note_tool_handed();
            if !self.calls_open() {
                self.model_time.resume((self.context.now_ms)());
            }
            self.settle_observing_if_quiet();
        }
        Ok(Some(agent_id))
    }

    /// The result of the call `agent_id` changed after its result row was stored: an item of its own that names the call
    /// shows the new result, as a call has one result row.
    async fn result_updated(&mut self, agent_id: &str) -> Result<(), RunError> {
        self.end_reasoning().await?;
        let surface = self.surface.clone();
        self.end_text(surface.as_ref()).await?;
        let cards = self.cards().to_owned();
        let (earlier, tool, name, arguments, pictures, prompt_aspect, diff, newly_credited_diff) = {
            let Some(call) = self.calls.get_mut(agent_id) else { return Ok(()) };
            let (name, arguments) = call.tool.late_card(&cards, &call.id);
            let embed = name == "media" && call.tool.status != "failed";
            let pictures = if embed { call.tool.pictures() } else { Vec::new() };
            let prompt_aspect = if embed { call.tool.picture_request() } else { (String::new(), None) };
            if embed {
                call.tool.drop_pictures();
            }
            let diff = call.tool.diff(&self.differ);
            let newly_credited_diff = !call.edit_credited
                && call.tool.status != "failed"
                && !mixdog_agent::limits::is_dry_run_args(&call.tool.input)
                && diff.as_deref().is_some_and(|d| !d.trim().is_empty());
            if newly_credited_diff {
                call.edit_credited = true;
            }
            (call.id.clone(), call.tool.clone(), name, arguments, pictures, prompt_aspect, diff, newly_credited_diff)
        };
        if newly_credited_diff {
            self.context.compaction_guard.record_progress();
        }
        self.late += 1;
        let id = self.context.call_ids.issue_update(self.session, &earlier, self.late);
        self.commit_assistant(surface.as_ref(), new_item_id(), "", vec![(id.clone(), name, arguments)]).await?;
        let (prompt, aspect) = prompt_aspect;
        let (result_text, rest) = self.picture_result_or(agent_id, pictures, &prompt, aspect.as_deref(), tool.result_text()).await;
        self.commit_result(rows::tool_result(new_item_id(), &id, result_text, tool.status == "failed", diff)).await?;
        self.show_late_pictures(agent_id, rest, &prompt, aspect.as_deref()).await?;
        self.show_pictures(agent_id).await
    }

    /// The result a `media` card of the agent's call `agent_id` shows: the first of its `pictures` kept, the rest
    /// returned to be shown after it as cards of their own; `fallback` where it has none or none is kept.
    async fn picture_result_or(
        &mut self,
        agent_id: &str,
        pictures: Vec<Picture>,
        prompt: &str,
        aspect: Option<&str>,
        fallback: String,
    ) -> (String, Vec<(usize, Picture)>) {
        let mut iter = pictures.into_iter().enumerate();
        let first_kept = match iter.next() {
            Some((n, pic)) => self.keep_picture(pic, prompt, aspect, &format!("{agent_id}-picture-{}", n + 1)).await,
            None => None,
        };
        let rest = iter.collect();
        let text = match first_kept {
            Some(kept) => rows::picture_result(&kept, prompt, (&self.session.preset.provider, &self.context.model)),
            None => fallback,
        };
        (text, rest)
    }

    /// Shows each of `rest`, the pictures of the call `agent_id` after the one its `media` card holds, as a card of its own.
    async fn show_late_pictures(&mut self, agent_id: &str, rest: Vec<(usize, Picture)>, prompt: &str, aspect: Option<&str>) -> Result<(), RunError> {
        for (n, pic) in rest {
            let _ = self.show_picture(pic, prompt, aspect, &format!("{agent_id}-picture-{}", n + 1)).await?;
        }
        Ok(())
    }

    /// Keeps the pictures the result of the call `agent_id` shows, each shown as a picture's card; their bytes leave the
    /// call.
    async fn show_pictures(&mut self, agent_id: &str) -> Result<(), RunError> {
        let Some(call) = self.calls.get_mut(agent_id) else { return Ok(()) };
        let tool = call.tool.clone();
        call.tool.drop_pictures();
        self.show_pictures_of(agent_id, &tool).await
    }

    /// [`Self::show_pictures`] of `tool`, the agent's call `agent_id`: each picture's card is named after the call, so
    /// it is the same card whatever report of the call showed it.
    async fn show_pictures_of(&mut self, agent_id: &str, tool: &AgentTool) -> Result<(), RunError> {
        let (prompt, aspect) = tool.picture_request();
        for (n, picture) in tool.pictures().into_iter().enumerate() {
            let _ = self.show_picture(picture, &prompt, aspect.as_deref(), &format!("{agent_id}-picture-{}", n + 1)).await?;
        }
        Ok(())
    }

    /// Keeps `picture`, made from `prompt` at `aspect` where the agent says, as Mixdog keeps a picture it made. Returns
    /// `None` if storage is unavailable, the picture cannot be read, or `card` was already kept.
    async fn keep_picture(&mut self, picture: Picture, prompt: &str, aspect: Option<&str>, card: &str) -> Option<crate::runs::KeptImage> {
        let pictures = self.context.pictures.clone()?;
        if self.shown.contains(card) {
            return None;
        }
        let (bytes, mime) = pictures.bytes(picture, &self.session.cwd).await?;
        let options = aspect.map_or_else(|| json!({}), |aspect| json!({ "aspect": aspect }));
        let (lane, model) = (self.session.preset.provider.clone(), self.context.model.clone());
        let shown = ShownImage { bytes, mime, prompt: prompt.to_owned(), options, provider: lane, model };
        let kept = pictures.keep.keep_image(shown).await?;
        self.shown.insert(card.to_owned());
        Some(kept)
    }

    /// Keeps `picture`, made from `prompt` at `aspect` where the agent says, as Mixdog keeps a picture it made, and shows it
    /// as the card of the call `card` of Mixdog's `media` tool that made it. Returns whether a card was shown.
    async fn show_picture(&mut self, picture: Picture, prompt: &str, aspect: Option<&str>, card: &str) -> Result<bool, RunError> {
        let Some(kept) = self.keep_picture(picture, prompt, aspect, card).await else { return Ok(false) };
        self.end_reasoning().await?;
        let surface = self.surface.clone();
        self.end_text(surface.as_ref()).await?;
        let id = self.context.call_ids.issue(self.session, card, self.context.turn.as_str(), self.epoch);
        let (lane, model) = (self.session.preset.provider.clone(), self.context.model.clone());
        let (name, arguments, result) = rows::picture_card(&kept, prompt, aspect, (&lane, &model));
        self.commit_assistant(surface.as_ref(), new_item_id(), "", vec![(id.clone(), name, arguments)]).await?;
        self.commit_result(rows::tool_result(new_item_id(), &id, result, false, None)).await?;
        Ok(true)
    }

    /// `call` (a `tool_call`, a `tool_call_update` or a permission request's `toolCall`) is the agent's call of a tool
    /// of this session's Mixdog server: the session shows that call itself, and its pipeline asks the user what it must.
    /// Told by the agent's structured fields alone, each compared whole: `_meta.mcp.server` with the server's name and
    /// `_meta.mcp.tool` with a tool the server lists, else `rawInput.ServerName` and `rawInput.ToolName` so, else the
    /// call's `name` with the name the agent gives such a tool. What the call's title or any other text says decides
    /// nothing.
    async fn is_mixdog_call(&mut self, call: &Value) -> bool {
        let Some(handed) = self.session.handed.clone() else { return false };
        let server_and_tool = |server: &str, tool: &str| {
            call.pointer(server)
                .and_then(Value::as_str)
                .map(|server| (server == crate::mcp::SERVER_NAME).then(|| call.pointer(tool).and_then(Value::as_str).unwrap_or_default().to_owned()))
        };
        let named = server_and_tool("/_meta/mcp/server", "/_meta/mcp/tool").or_else(|| server_and_tool("/rawInput/ServerName", "/rawInput/ToolName"));
        let name = call.get("name").and_then(Value::as_str);
        let format = self.session.preset.quirks.mcp_tool_name.as_deref();
        let mcp_prefix = format!("mcp_{}_", crate::mcp::SERVER_NAME);
        let is_listed = |listed: &[String]| match &named {
            // The agent names the server: that name alone decides (accepting both bare and `mcp_mixdog_`-prefixed names).
            Some(tool) => tool.as_ref().is_some_and(|tool| {
                let bare = tool.strip_prefix(&mcp_prefix).unwrap_or(tool.as_str());
                listed.iter().any(|entry| entry == tool || entry == bare)
            }),
            None => match (name, format) {
                (Some(name), Some(format)) => listed.iter().any(|tool| format.replace("{server}", crate::mcp::SERVER_NAME).replace("{tool}", tool) == name),
                _ => false,
            },
        };
        // The server's listing is read only for a call that names the server: the agent's own tools cost no read.
        let names_server = match (&named, name, format) {
            (Some(tool), ..) => tool.is_some(),
            (None, Some(name), Some(format)) => {
                let server = format.replace("{server}", crate::mcp::SERVER_NAME);
                name.starts_with(server.split("{tool}").next().unwrap_or_default())
            }
            _ => false,
        };
        if !names_server {
            return false;
        }
        let current_digest = self.session.served_tools_digest();
        if self.tools_digest != current_digest {
            self.tools_digest = current_digest;
            self.listed = None;
        }
        if self.listed.as_deref().is_some_and(is_listed) {
            return true;
        }
        // The session's surface may have moved since it was last read: a name it does not hold is looked for once more.
        let definitions = tokio::select! {
            biased;
            () = self.context.cancel.cancelled() => return false,
            () = self.session.gone().cancelled() => return false,
            definitions = handed.tools.definitions(&handed.thread) => definitions,
        };
        let Ok(tools) = definitions else { return false };
        let listed: Vec<String> = tools.into_iter().map(|tool| tool.name).collect();
        let found = is_listed(&listed);
        self.listed = Some(listed);
        found
    }

    /// Opens the card of the agent's call of the Mixdog tool `name` with `arguments`: the assistant row that makes it,
    /// under the item of the text shown before it. Returns the call's id in the rows.
    async fn open_handed(&mut self, name: &str, arguments: &Value) -> Result<String, RunError> {
        let (item, text) = self.text_before_call().await?;
        self.handed += 1;
        let id = self.context.call_ids.issue_handed(self.session, self.context.turn.as_str(), self.epoch);
        self.context.mark(|progress, now| progress.tool_call(Some(name), now));
        let surface = self.surface.clone();
        self.commit_assistant(surface.as_ref(), item, &text, vec![(id.clone(), name.to_owned(), arguments.clone())]).await?;
        Ok(id)
    }

    fn effective_context_window(&self) -> Option<u64> {
        let active_model = self.session.models().current;
        let known_window = self.window.or_else(|| self.session.context_use().map(|ctx| ctx.size));
        crate::runs::resolve_effective_context_window(
            &self.session.preset.quirks,
            &self.context.model,
            active_model.as_deref(),
            known_window,
            self.context.selected_window,
        )
    }

    fn chars_per_token(&self) -> Option<f64> {
        self.session.preset.quirks.chars_per_token()
    }

    fn answer_tokens(&self, answer: &Value) -> u64 {
        answer_tokens(answer, self.chars_per_token())
    }

    fn answer_batch_inline_chars(&self, name: &str, answer: &Value) -> usize {
        if mixdog_agent::offload::aggregate_excluded(name) { 0 } else { crate::mcp::answer_inline_u16_chars(answer) }
    }

    #[cfg(test)]
    fn record_batch_inline_chars(&mut self, name: &str, answer: &Value) {
        let chars = self.answer_batch_inline_chars(name, answer);
        self.batch_inline_chars = self.batch_inline_chars.saturating_add(chars);
    }

    async fn fit_answer(&mut self, name: &str, answer: &mut Value) {
        let max_bytes = self.session.preset.quirks.max_inline_text_bytes.filter(|b| *b > 0);
        let artifacts = self.context.calls.as_ref().and_then(|calls| calls.artifacts());
        crate::mcp::enforce_answer_runtime_budget(answer, name, self.batch_inline_chars, max_bytes, artifacts.as_deref()).await;
    }

    fn send_fitted_answer(&mut self, answer_tx: tokio::sync::oneshot::Sender<Value>, name: &str, answer: Value) -> bool {
        let sent = answer_tx.send(answer).is_ok();
        if !sent {
            tracing::warn!("[acp] {} gave up its call of {} before it was answered; the call's row holds its answer", self.agent(), name);
        } else if !self.calls_open() {
            self.model_time.resume((self.context.now_ms)());
        }
        sent
    }

    /// Sends a plain tool call answer to the agent: once the last of its open calls is answered, the agent has the
    /// turn back.
    async fn send_answer(&mut self, answer_tx: tokio::sync::oneshot::Sender<Value>, name: &str, arguments: &Value, mut answer: Value) -> bool {
        let budget_name = budget_tool_name(name, arguments);
        self.fit_answer(budget_name, &mut answer).await;
        let inline_chars = self.answer_batch_inline_chars(budget_name, &answer);
        let sent = self.send_fitted_answer(answer_tx, name, answer);
        if sent {
            self.batch_inline_chars = self.batch_inline_chars.saturating_add(inline_chars);
        }
        sent
    }

    /// A call the agent made of a Mixdog tool through the session's server: shown as that tool's call and run through
    /// Mixdog's pipeline as a task beside the turn's other work ([`Launch`]), so the agent's other calls run beside it
    /// and its reports and questions are taken meanwhile. A call of a tool the session's surface does not hold is
    /// refused, and the same call made again while it goes on is answered with its task: neither has a card, and
    /// neither runs.
    fn active_pending_user_input_task(&mut self, handed: &Handover) -> Option<String> {
        let tasks = handed.tools.tasks();
        self.pending_user_input_tasks.retain(|task| tasks.get(task, &Scope::default()).is_some_and(|row| !row.is_terminal()));
        self.pending_user_input_tasks.first().cloned()
    }

    async fn handed(&mut self, ask: ToolAsk) -> Result<(), RunError> {
        // The agent waits on the call from its receipt: the lookup of the tool and the commit of its row are the turn's.
        let received = (self.context.now_ms)();
        let Some(handed) = self.session.handed.clone() else {
            ask.refuse("This session hands out no tools.");
            return Ok(());
        };
        if let Some(task) = self.active_pending_user_input_task(&handed) {
            self.note_call_started_without_card();
            ask.refuse(&crate::mcp::pending_user_input_refusal(&task));
            return Ok(());
        }
        if let Some(ex) = self.session.excluded_tools().into_iter().find(|ex| ex.name == ask.name) {
            let why = format!("{} is excluded from this session because its schema is incompatible ({}).", ask.name, ex.reason);
            ask.refuse(&why);
            return Ok(());
        }
        // The agent is handed the session's surface as it is now, and nothing beyond it.
        let definitions = tokio::select! {
            biased;
            () = self.context.cancel.cancelled() => {
                ask.refuse("Cancelled");
                return Ok(());
            }
            () = self.session.gone().cancelled() => {
                ask.refuse("The agent's session ended before this call did.");
                return Ok(());
            }
            definitions = handed.tools.definitions(&handed.thread) => definitions,
        };
        match definitions {
            Ok(tools) => {
                let Some(tool) = tools.iter().find(|tool| tool.name == ask.name) else {
                    let why = format!("{} is not a tool of this session.", ask.name);
                    ask.refuse(&why);
                    return Ok(());
                };
                if let Err(reason) = crate::mcp::check_tool_schema_for_gemini(tool) {
                    let why = format!("{} is excluded from this session because its schema is incompatible ({reason}).", ask.name);
                    ask.refuse(&why);
                    return Ok(());
                }
            }
            Err(message) => {
                ask.refuse(&message);
                return Ok(());
            }
        }
        let due = Due::of(self.session.preset.quirks.mcp_call_deadline, ask.received);
        let running = |task: &str| handed.tools.tasks().get(task, &Scope::default()).is_some_and(|row| !row.is_terminal());
        if let Some(task) = self.session.kept_call(&ask.name, &ask.arguments, running) {
            self.model_time.mark(CallMark::ToolCall, received);
            let text = if is_user_input_tool(&ask.name, &ask.arguments) {
                crate::mcp::kept_again_user_input(budget_tool_name(&ask.name, &ask.arguments), &task)
            } else {
                crate::mcp::kept_again(&ask.name, &task)
            };
            let base = crate::mcp::result_text(text, false);
            self.send_answer(ask.answer, &ask.name, &ask.arguments, base).await;
            return Ok(());
        }
        let id = match self.open_handed(&ask.name, &ask.arguments).await {
            Ok(id) => id,
            Err(error) => {
                ask.refuse("The session stopped taking this turn's work; the call was not run.");
                return Err(error);
            }
        };
        let Some(calls) = self.context.calls.clone() else {
            let outcome = crate::mcp::unrun(&id, "This turn runs no Mixdog tools.");
            let stored = self.commit_result(rows::tool_message(new_item_id(), &outcome.message)).await;
            let budget_name = budget_tool_name(&ask.name, &ask.arguments);
            let answer =
                crate::mcp::rendered(&outcome, budget_name, image_output_for(self.session, self.context.fit.as_ref()), &crate::runs::NoAttachments, None).await;
            if stored.is_err() {
                let _ = ask.answer.send(answer);
                return stored;
            }
            self.send_answer(ask.answer, &ask.name, &ask.arguments, answer).await;
            return Ok(());
        };
        let launch = Launch {
            ask,
            id,
            handover: handed,
            calls,
            session: self.session.clone(),
            coordinate_space: computer_coordinate_space(self.session, &self.context.model),
            attachments: self.context.attachments.clone(),
            cwd: self.cwd.clone(),
            stop: self.stop.clone(),
            release: self.release.clone(),
            ended: self.launched.clone(),
            fit: self.context.fit.clone(),
            compaction_guard: self.context.compaction_guard.clone(),
        };
        if !self.calls_open() {
            self.seal_appended();
        }
        self.running += 1;
        self.model_time.mark(CallMark::ToolCall, received);
        self.show_mark(CallMark::ToolCall).await;
        self.launches.push(mixdog_rt::spawn("acp.handed-call", TaskClass::Work, mixdog_rt::carry_task_locals(launch.run(due))));
        Ok(())
    }

    /// A call of a Mixdog tool ended: store its result row and deliver its answer (with ready steers once no sibling
    /// calls remain in flight), or return the ask when this completion reaches a quiet mid-turn compaction point so
    /// the caller can send `session/cancel` before refusing the MCP answer.
    async fn launch_ended(&mut self, finished: LaunchedResult) -> Result<Option<ToolAsk>, RunError> {
        self.running -= 1;
        // Only a plan's write ends with no answer for the agent.
        if finished.reply.is_none() {
            self.planning -= 1;
        }
        self.context.mark(|progress, now| progress.tool_call(None, now));
        let mut stored = self.commit_result(finished.row).await;
        if stored.is_ok() {
            if let Some((task, committed)) = finished.committed {
                self.pending_user_input_tasks.push(task);
                let _ = committed.send(());
            }
            for body in finished.skill_bodies {
                if let Err(err) = self.commit_result(rows::skill_body(new_item_id(), body)).await {
                    stored = Err(err);
                    break;
                }
            }
        }
        self.mark_after_call().await;
        let Some(reply) = finished.reply else {
            self.settle_observing_if_quiet();
            return stored.map(|()| None);
        };
        if stored.is_err() || reply.aborted {
            if reply.ask.answer.send(reply.answer).is_err() {
                tracing::warn!("[acp] {} gave up its call of {} before it was answered; the call's row holds its answer", self.agent(), reply.ask.name);
            }
            return stored.map(|()| None);
        }
        let mut answer = reply.answer;
        if self.is_quiet() {
            // If occupancy is already in the rollover zone before this answer, withhold the real answer instead of
            // shrinking it against zero remaining headroom.
            self.next_request_due(0);
            if matches!(self.mid_turn_compact, Some(MidTurnCompact::Trigger { .. })) {
                self.withhold(&reply.ask.name, &answer);
                return Ok(Some(reply.ask));
            }
        }
        let budget_name = budget_tool_name(&reply.ask.name, &reply.ask.arguments);
        self.fit_answer(budget_name, &mut answer).await;
        let handing = self.answer_tokens(&answer);
        self.next_request_due(handing);
        if self.is_quiet() && matches!(self.mid_turn_compact, Some(MidTurnCompact::Trigger { .. })) {
            self.withhold(&reply.ask.name, &answer);
            return Ok(Some(reply.ask));
        }
        let inline_chars = self.answer_batch_inline_chars(budget_name, &answer);
        let sent = self.send_fitted_answer(reply.ask.answer, &reply.ask.name, answer);
        if sent {
            self.appended += handing;
            self.note_tool_handed();
            self.batch_inline_chars = self.batch_inline_chars.saturating_add(inline_chars);
        }
        self.settle_observing_if_quiet();
        Ok(None)
    }

    /// Keeps `answer`, the result of a call of the Mixdog tool `tool_name`, from the agent for the rollover's continuation.
    fn withhold(&mut self, tool_name: &str, answer: &Value) {
        let content = answer.get("content").and_then(Value::as_array).cloned().unwrap_or_default();
        let is_error = answer.get("isError").and_then(Value::as_bool).unwrap_or(false);
        self.withheld_tool_results.push(WithheldToolResult { tool_name: tool_name.to_owned(), is_error, content });
    }

    fn pending_appended(&self) -> u64 {
        match self.step_usage {
            StepUsage::Awaiting { sealed, .. } => sealed.saturating_add(self.appended),
            StepUsage::Idle | StepUsage::Received => self.appended,
        }
    }

    fn withheld_tokens(&self) -> u64 {
        let cpt = self.chars_per_token();
        self.withheld_tool_results.iter().map(|r| crate::mcp::blocks_inline_tokens(&r.content, cpt)).sum()
    }

    fn seal_appended(&mut self) {
        match self.step_usage {
            StepUsage::Idle => {
                self.step_usage = StepUsage::Awaiting { sealed: std::mem::take(&mut self.appended), tools_handed: false };
            }
            StepUsage::Received => {
                if self.appended > 0 {
                    self.step_usage = StepUsage::Awaiting { sealed: std::mem::take(&mut self.appended), tools_handed: false };
                }
            }
            StepUsage::Awaiting { sealed, tools_handed } => {
                if tools_handed || self.appended > 0 {
                    self.step_usage = StepUsage::Awaiting { sealed: sealed.saturating_add(std::mem::take(&mut self.appended)), tools_handed: false };
                }
            }
        }
    }

    fn note_tool_handed(&mut self) {
        self.step_usage = match self.step_usage {
            StepUsage::Awaiting { sealed, .. } => StepUsage::Awaiting { sealed, tools_handed: true },
            StepUsage::Idle | StepUsage::Received => StepUsage::Idle,
        };
    }

    /// Decides the compaction before the agent's next request rather than after it: that request holds the context last
    /// read, the answers handed to it since, and the `handing` tokens of the answer about to be handed. Once that
    /// reaches the session's trigger the turn rolls over at its next quiet point.
    fn next_request_due(&mut self, handing: u64) {
        if self.replying || self.mid_turn_disabled || !matches!(self.mid_turn_compact, None | Some(MidTurnCompact::Confirmed { .. })) {
            return;
        }
        let (Some(used), Some((_, context)), Some(compaction)) = (self.occupancy, self.seen_context, self.context.mid_turn_compaction.as_ref()) else {
            return;
        };
        if compaction.after_rollover && !self.saw_live_usage {
            return;
        }
        let effective = self.context.selected_window.effective(context.size);
        let Some(trigger) = (compaction.trigger)(effective) else { return };
        let next = used.saturating_add(self.pending_appended()).saturating_add(handing);
        if next >= trigger {
            self.mid_turn_compact = Some(MidTurnCompact::Trigger { due: crate::runs::Due { used: next, trigger }, effective_window: effective });
        }
    }

    fn note_mid_turn_tool_activity(&mut self) {
        self.mid_turn_compact = match self.mid_turn_compact {
            Some(MidTurnCompact::Armed { due, effective_window }) => Some(MidTurnCompact::Observing { due, effective_window, settled: false }),
            Some(MidTurnCompact::Confirmed { due, effective_window } | MidTurnCompact::Observing { due, effective_window, settled: true }) => {
                Some(MidTurnCompact::Trigger { due, effective_window })
            }
            other => other,
        };
    }

    fn settle_observing_if_quiet(&mut self) {
        if self.is_quiet()
            && let Some(MidTurnCompact::Observing { due, effective_window, settled: false }) = self.mid_turn_compact
        {
            self.mid_turn_compact = Some(MidTurnCompact::Observing { due, effective_window, settled: true });
        }
    }

    /// Sends the rollover's `session/cancel` at a quiet point: what the agent sends from here answers the cancel.
    fn cancel_for_rollover(&mut self, due: crate::runs::Due, effective_window: u64) {
        self.mid_turn_compact = Some(MidTurnCompact::Cancelling { due, effective_window });
        self.session.tell("session/cancel", json!({ "sessionId": self.session.session_id }));
    }

    fn is_quiet(&self) -> bool {
        !self.calls_open() && !self.session.has_open_background_calls()
    }

    async fn join_launches(&mut self) {
        for launch in std::mem::take(&mut self.launches) {
            let _ = launch.await;
        }
    }

    /// Ends the calls of Mixdog tools still running as `end` tells them to (the turn's stop, or its release of them),
    /// stores their result rows on `surface`, and sends their answers.
    async fn launches_ended(&mut self, surface: &dyn TurnSurface, end: &CancellationToken, rows: &mut tokio::sync::mpsc::UnboundedReceiver<LaunchedResult>) {
        end.cancel();
        self.join_launches().await;
        while let Ok(finished) = rows.try_recv() {
            self.running = self.running.saturating_sub(1);
            self.result_told(finished.row.body.get("uiDiff").and_then(Value::as_str).map(str::to_owned));
            if surface.commit(finished.row).await.is_ok()
                && let Some((_, committed)) = finished.committed
            {
                let _ = committed.send(());
            }
            for body in finished.skill_bodies {
                let _ = surface.commit(rows::skill_body(new_item_id(), body)).await;
            }
            match finished.reply {
                Some(reply) => {
                    let _ = reply.ask.answer.send(reply.answer);
                }
                None => self.planning = self.planning.saturating_sub(1),
            }
        }
    }

    /// Stores the result row of a call whose assistant row is stored. A stop of the turn that lands while the row is on
    /// its way refuses it on the turn's own surface; the surface that outlives the turn's token takes it then, so a
    /// stored call is never left without its result.
    async fn commit_result(&self, row: ItemCommit) -> Result<(), RunError> {
        if row.visible {
            self.mark_output();
        }
        self.result_told(row.body.get("uiDiff").and_then(Value::as_str).map(str::to_owned));
        if self.context.cancel.is_cancelled() {
            return self.surface.closing().commit(row).await;
        }
        match self.surface.commit(row.clone()).await {
            Err(_) if self.context.cancel.is_cancelled() => self.surface.closing().commit(row).await,
            committed => committed,
        }
    }

    /// Commits the call's tool row: its own result, or `instead` for a call the turn ends before the agent did.
    async fn close_call(&mut self, surface: &dyn TurnSurface, agent_id: &str, instead: Option<(&str, bool)>) -> Result<(), RunError> {
        let (call_id, failed, pictures, prompt_aspect, fallback_text, diff, is_edit) = {
            let Some(call) = self.calls.get_mut(agent_id) else { return Ok(()) };
            call.closed = true;
            // Embed `picture_result` directly on this call only when its assistant card was opened as `media`;
            // otherwise let `show_pictures` emit a standalone `media` artifact card once.
            let embed_media = instead.is_none() && call.opened_as_media && call.tool.status != "failed";
            let pictures = if embed_media { call.tool.pictures() } else { Vec::new() };
            let prompt_aspect = if embed_media { call.tool.picture_request() } else { (String::new(), None) };
            if embed_media {
                call.tool.drop_pictures();
            }
            let (text, failed) = match instead {
                Some((text, failed)) => (text.to_owned(), failed),
                None => (call.tool.result_text(), call.tool.status == "failed"),
            };
            let diff = call.tool.diff(&self.differ);
            let is_edit = instead.is_none()
                && !failed
                && !mixdog_agent::limits::is_dry_run_args(&call.tool.input)
                && (diff.as_deref().is_some_and(|d| !d.trim().is_empty()) || matches!(call.tool.kind.as_str(), "edit" | "delete" | "move"));
            if is_edit {
                call.edit_credited = true;
            }
            (call.id.clone(), failed, pictures, prompt_aspect, text, diff, is_edit)
        };
        if is_edit {
            self.context.compaction_guard.record_progress();
        }
        let (prompt, aspect) = prompt_aspect;
        let (result, rest) = self.picture_result_or(agent_id, pictures, &prompt, aspect.as_deref(), fallback_text).await;
        let row = rows::tool_result(new_item_id(), &call_id, result, failed, diff.clone());
        self.result_told(diff);
        surface.commit(row).await?;
        self.show_late_pictures(agent_id, rest, &prompt, aspect.as_deref()).await
    }

    async fn plan(&mut self, update: &Value) -> Result<(), RunError> {
        self.end_reasoning().await?;
        let surface = self.surface.clone();
        self.end_text(surface.as_ref()).await?;
        let id = self.context.call_ids.issue_plan(self.session, self.context.turn.as_str(), self.epoch);
        let (raw_arguments, _) = rows::plan(update);
        let (arguments, text, is_empty) = sanitize_plan(raw_arguments);
        let name = crate::mcp::STEP_LIST_TOOL;
        self.commit_assistant(surface.as_ref(), new_item_id(), "", vec![(id.clone(), name.to_owned(), arguments.clone())]).await?;
        // The session has one step list, the one its `todo` tool keeps: where the agent is handed that tool, its own
        // plan is written into the same list by the same call, launched beside the turn's other work so it never
        // stalls the turn loop. A session that hands no tools shows the plan as the call's card only.
        match self.context.calls.clone() {
            Some(calls) if !is_empty => {
                let call = ToolCall { id: id.clone(), name: name.to_owned(), arguments, native_type: None };
                let gone = self.session.gone().clone();
                let stop = self.stop.clone();
                let ended = self.launched.clone();
                // The plan is the agent's notice, not a call it waits on: its write takes nothing of the agent's time.
                self.running += 1;
                self.planning += 1;
                self.show_mark(CallMark::ToolCall).await;
                self.launches.push(mixdog_rt::spawn(
                    "acp.handed-plan",
                    TaskClass::Work,
                    mixdog_rt::carry_task_locals(async move {
                        let outcome = tokio::select! {
                            biased;
                            outcome = calls.call_by(call, None) => Some(outcome),
                            () = gone.cancelled() => None,
                            () = stop.cancelled() => None,
                        };
                        let row = match outcome {
                            Some(written) => rows::tool_message(new_item_id(), &written.message),
                            None => rows::tool_result(new_item_id(), &id, text, false, None),
                        };
                        let _ = ended.send(LaunchedResult { row, skill_bodies: Vec::new(), committed: None, reply: None });
                    }),
                ));
                Ok(())
            }
            Some(calls) => {
                let gone = self.session.gone().clone();
                let stop = self.stop.clone();
                let ended = self.launched.clone();
                self.running += 1;
                self.planning += 1;
                self.show_mark(CallMark::ToolCall).await;
                self.launches.push(mixdog_rt::spawn(
                    "acp.handed-plan",
                    TaskClass::Work,
                    mixdog_rt::carry_task_locals(async move {
                        let cleared = tokio::select! {
                            biased;
                            cleared = clear_handed_todo(&calls, &id, name) => Some(cleared),
                            () = gone.cancelled() => None,
                            () = stop.cancelled() => None,
                        };
                        let result_text = cleared.unwrap_or(text);
                        let row = rows::tool_result(new_item_id(), &id, result_text, false, None);
                        let _ = ended.send(LaunchedResult { row, skill_bodies: Vec::new(), committed: None, reply: None });
                    }),
                ));
                Ok(())
            }
            None => self.commit_result(rows::tool_result(new_item_id(), &id, text, false, None)).await,
        }
    }

    /// A chunk of the agent's message whose `content` is no text: a picture is kept and shown as a picture's card (or a
    /// textual placeholder when storage is unavailable, never raw base64), and other content shows as the text it reads
    /// as ([`rows::block_text`]).
    async fn content_chunk(&mut self, content: Option<&Value>) -> Result<(), RunError> {
        let Some(content) = content.filter(|content| content.get("type").and_then(Value::as_str) != Some("text")) else { return Ok(()) };
        if let Some(picture) = rows::picture(content) {
            let card = format!("picture-{}", self.context.call_ids.next_picture());
            if self.show_picture(picture, "", None, &card).await? {
                return Ok(());
            }
            return match rows::image_fallback_text(content) {
                Some(text) => self.text(&text).await,
                None => Ok(()),
            };
        }
        match rows::block_text(content) {
            Some(text) => self.text(&text).await,
            None => Ok(()),
        }
    }

    async fn update(&mut self, update: &Value, report: Option<(u64, ContextUse)>, is_live: bool) -> Result<(), RunError> {
        let kind = update.get("sessionUpdate").and_then(Value::as_str).unwrap_or_default();
        let chunk = || update.pointer("/content/text").and_then(Value::as_str).filter(|text| !text.is_empty());
        match kind {
            "agent_message_chunk" => match chunk() {
                Some(text) => {
                    let (released, shown) = notice::message(&mut self.held, &self.session.preset.quirks, text);
                    if let Some(released) = released {
                        self.text(&released).await?;
                    }
                    if shown { self.text(text).await } else { Ok(()) }
                }
                None => {
                    let Some(content) = update.get("content").filter(|c| c.get("type").and_then(Value::as_str) != Some("text")) else {
                        return Ok(());
                    };
                    if !self.went_on(update).await? {
                        return Ok(());
                    }
                    self.content_chunk(Some(content)).await
                }
            },
            "agent_thought_chunk" => {
                if !self.went_on(update).await? {
                    return Ok(());
                }
                match notice::thought(update) {
                    Some(text) => self.thought(&text).await,
                    None => Ok(()),
                }
            }
            "tool_call" | "tool_call_update" => {
                self.went_on(update).await?;
                self.call(update).await.map(drop)
            }
            "plan" => {
                self.went_on(update).await?;
                self.plan(update).await
            }
            "usage_update" => self.context_reported(update, report, is_live).await,
            _ => Ok(()),
        }
    }

    /// `session/request_permission`: the session's permissions' answer as the agent's option, or the user's, asked on
    /// the session's approval card. A tool the user approved for the rest of the session is answered without a card.
    async fn permission(&mut self, params: &Value) -> Result<Value, RunError> {
        let request = params.get("toolCall").cloned().unwrap_or(Value::Null);
        let options = options_of(params);
        let once = options.iter().find(|(_, kind)| kind == "allow_once").map(|(id, _)| id.clone());
        let lasting = options.iter().find(|(_, kind)| kind == "allow_always").map(|(id, _)| id.clone());
        // Every call of a Mixdog tool is asked about by that tool's own pipeline, which asks the user what it must: the
        // agent's question about the tool is answered yes for good, which grants nothing that pipeline does not judge
        // again, and the agent stops asking.
        if (lasting.is_some() || once.is_some()) && self.is_mixdog_call(&request).await {
            if let Some(id) = request.get("toolCallId").and_then(Value::as_str) {
                self.reports.insert(id.to_owned());
            }
            return Ok(outcome(lasting.or(once)));
        }
        if let Some(handed) = self.session.handed.clone()
            && self.active_pending_user_input_task(&handed).is_some()
        {
            self.note_call_started_without_card();
            return Ok(outcome(rejection(&options)));
        }
        if let Some(id) = request.get("toolCallId").and_then(Value::as_str) {
            // The question is the user's to answer: the call gets its card.
            self.reports.remove(id);
        }
        let Some(agent_id) = Box::pin(self.call_card(&request)).await? else { return Ok(outcome(None)) };
        let call = &self.calls[&agent_id];
        let name = call.tool.name(self.cards());
        let key = call.tool.grant_key(self.agent());
        // Work of a kind Mixdog has a tool for (a read, an edit, a command) is judged first, as a call of that tool is
        // in this session: its surface, its PreToolUse hooks and its human gate, on every file the call touches. In
        // non-bot sessions where plain tool calls pass unless a hook or surface stops them, unclassified agent tools
        // (e.g. external MCP resources) go through the same session gate instead of forcing an approval card. What
        // they allow or refuse is answered so, for this one call; what they would ask the user about is asked on the
        // call's card, and so is what they would run only changed, as the agent's call cannot be.
        let mut remembered = true;
        if let Some(calls) = self.context.calls.clone() {
            let (id, shown) = (call.id.clone(), if call.tool.title.is_empty() { name.clone() } else { call.tool.title.clone() });
            let judged = match call.tool.as_session_call() {
                Some((tool, arguments)) => self.piped(Box::pin(calls.judge(&id, tool, &arguments))).await,
                None => {
                    let tool = call.tool.outside_policy_name(self.agent());
                    let arguments = call.tool.outside_arguments();
                    self.piped(Box::pin(calls.judge_outside(&id, &tool, &arguments))).await
                }
            };
            match judged {
                Judged::Allowed => {
                    // Only auto-approve one-call options; lasting-only requests still ask on the card.
                    if let Some(allow) = once.clone() {
                        self.mark(CallMark::ToolCall).await;
                        return Ok(outcome(Some(allow)));
                    }
                }
                Judged::Refused(refusal) => {
                    self.mark(CallMark::ToolCall).await;
                    let payload = mixdog_agent::env::NoticePayload::new("acp-call-refused")
                        .param("agent", self.session.preset.label.as_str())
                        .param("call", shown.as_str())
                        .detail(refusal.as_str());
                    let _ = self
                        .surface
                        .coded_notice(format!("{}'s call \"{shown}\" was not allowed in this session: {refusal}", self.session.preset.label), true, payload)
                        .await;
                    return Ok(outcome(rejection(&options)));
                }
                Judged::Cancelled => return Ok(outcome(None)),
                Judged::Asks => {}
                Judged::Changed => remembered = false,
            }
        }
        // What the user approved for the rest of the session answers, for this one call, what would otherwise be asked
        // on a card: the approval is remembered under the policy's key of the action, and covers what that key covers.
        let granted = |key: &mixdog_tools::policy::GrantKey| self.session.grants.lock().unwrap_or_else(std::sync::PoisonError::into_inner).contains(key);
        if remembered && once.is_some() && key.as_ref().is_some_and(granted) {
            return Ok(outcome(once));
        }
        let call = &self.calls[&agent_id];
        let always = lasting.is_some();
        // The agent offers no approval for one call: the user is asked for the lasting one, and told that it is.
        let lasting_only = once.is_none() && always;
        // The card's wording is the client's: the agent and whether its call has a title are data here.
        let title = Some(call.tool.title.clone()).filter(|title| !title.is_empty());
        let shown = title.clone().unwrap_or_else(|| name.clone());
        let preset = &self.session.preset;
        let ask = ApprovalAsk {
            kind: ApprovalKind::Tool,
            call_id: Some(ToolCallId::from(call.id.clone())),
            tool: Some(name.clone()),
            action_kind: None,
            reason: title.clone(),
            payload: json!({
                "name": name,
                "args": call.tool.arguments(),
                "cwd": self.cwd,
                "kind": "approval",
                "reason": title,
                "agent": { "id": preset.id, "label": preset.label },
                "untitled": title.is_none(),
                "lastingOnly": lasting_only,
            }),
            // "Session" is Mixdog's to remember, offered for what the policy remembers; "Always" is the agent's own
            // lasting rule, offered where the agent offers it.
            remember: [(key.is_some() && !lasting_only).then_some(ApprovalRemember::Session), always.then_some(ApprovalRemember::Always)]
                .into_iter()
                .flatten()
                .collect(),
            expires_after: None,
        };
        // The wait reads as the loop's approval wait does: the spinner's mark, and a counted wait of the progress.
        self.mark(CallMark::ToolApproval).await;
        self.context.mark(|progress, now| progress.approval_wait(true, now));
        let resolution = self.surface.approve(ask).await;
        self.context.mark(|progress, now| progress.approval_wait(false, now));
        // Answered, the call runs or is refused: the agent's next report of it tells which.
        self.mark(CallMark::ToolCall).await;
        if let (ApprovalResolution::Decided { decision, .. }, Some(key)) = (&resolution, key)
            && decision.approved
            && matches!(decision.remember, Some(ApprovalRemember::Session | ApprovalRemember::Agent | ApprovalRemember::Always))
        {
            self.session.grants.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(key);
        }
        if matches!(resolution, ApprovalResolution::Unavailable { .. }) {
            let notice = format!("{}'s call \"{shown}\" was not allowed: this session has nobody to approve it.", self.session.preset.label);
            let payload =
                mixdog_agent::env::NoticePayload::new("acp-call-no-approver").param("agent", self.session.preset.label.as_str()).param("call", shown.as_str());
            let _ = self.surface.coded_notice(notice, true, payload).await;
        }
        Ok(outcome(chosen_option(&resolution, &options, lasting_only)))
    }

    /// Surfaces a one-time notice per session for any tools excluded by `Rule::Gemini` schema repair on this session's MCP server.
    async fn report_tool_exclusions(&mut self) {
        let fresh = self.session.take_unwarned_exclusions();
        if fresh.is_empty() {
            return;
        }
        let summary = fresh.iter().map(|(name, reason)| format!("{name} ({reason})")).collect::<Vec<_>>().join(", ");
        let tools = fresh.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>().join(", ");
        let payload = mixdog_agent::env::NoticePayload::new("acp-tools-excluded")
            .param("agent", self.session.preset.label.as_str())
            .param("tools", tools)
            .param("count", fresh.len().to_string())
            .detail(summary.as_str());
        let _ = self.surface.coded_notice(format!("Excluded incompatible tool(s) from {}: {summary}.", self.session.preset.label), true, payload).await;
    }

    /// Closes what the reply left open on `surface`; `open_calls` is the result a call still running gets. The
    /// calls it closed that way are returned by the agent's id of each. Every close step is attempted even after an
    /// earlier write failure, and the first error (if any) is returned so normal completion can fail honestly instead
    /// of silently dropping the terminal reply.
    async fn close(&mut self, surface: &dyn TurnSurface, open_calls: (&str, bool), text: TextClose) -> Result<Vec<(String, Background)>, RunError> {
        let mut first_err: Option<RunError> = None;
        if let Some((item, text)) = self.reasoning.take()
            && let Err(err) = surface.reasoning_completed(item, text).await
            && first_err.is_none()
        {
            first_err = Some(err);
        }
        let open: Vec<String> = self.order.iter().filter(|id| self.calls.get(*id).is_some_and(|call| !call.closed)).cloned().collect();
        for id in &open {
            if let Err(err) = self.close_call(surface, id, Some(open_calls)).await
                && first_err.is_none()
            {
                first_err = Some(err);
            }
        }
        let text_mode = if first_err.is_some() { TextClose::Plain } else { text };
        if let Err(err) = self.end_text_close(surface, text_mode).await
            && first_err.is_none()
        {
            first_err = Some(err);
        }
        let background =
            open.into_iter().filter_map(|agent_id| self.calls.remove(&agent_id).map(|call| (agent_id, Background { id: call.id, tool: call.tool }))).collect();
        match first_err {
            Some(err) => Err(err),
            None => Ok(background),
        }
    }
}

const MAX_PLAN_ITEMS: usize = 50;
const MAX_PLAN_ITEM_CHARS: usize = 200;

/// Clamps and normalizes ACP `plan` items to `mixdog-tools`'s `todo` limits (at most 50 unique non-empty one-line
/// steps, each at most 200 Unicode scalar characters) so mirroring a large/verbose agent plan never fails `todo set`.
fn sanitize_plan(arguments: Value) -> (Value, String, bool) {
    let raw_items = arguments.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut seen = HashSet::new();
    let mut items = Vec::with_capacity(raw_items.len().min(MAX_PLAN_ITEMS));
    let mut lines = Vec::with_capacity(raw_items.len().min(MAX_PLAN_ITEMS));
    for item in raw_items {
        if items.len() >= MAX_PLAN_ITEMS {
            break;
        }
        let Some(raw_content) = item.get("content").and_then(Value::as_str) else { continue };
        let collapsed = raw_content.split_whitespace().collect::<Vec<_>>().join(" ");
        if collapsed.is_empty() {
            continue;
        }
        let content = if collapsed.chars().count() > MAX_PLAN_ITEM_CHARS {
            let mut out: String = collapsed.chars().take(MAX_PLAN_ITEM_CHARS - 1).collect();
            out.push('…');
            out
        } else {
            collapsed
        };
        if !seen.insert(content.clone()) {
            continue;
        }
        let status = match item.get("status").and_then(Value::as_str) {
            Some("in_progress") => "in_progress",
            Some("completed") => "completed",
            Some("abandoned") => "abandoned",
            _ => "pending",
        };
        let mark = match status {
            "completed" => "[x]",
            "in_progress" => "[>]",
            "abandoned" => "[-]",
            _ => "[ ]",
        };
        lines.push(format!("{mark} {content}"));
        items.push(json!({ "content": content, "status": status }));
    }
    let is_empty = items.is_empty();
    (json!({ "op": "set", "items": items }), lines.join("\n"), is_empty)
}

async fn clear_handed_todo(calls: &HandedCalls, id: &str, tool_name: &str) -> String {
    let view =
        calls.call_by(ToolCall { id: format!("{id}.view"), name: tool_name.to_owned(), arguments: json!({ "op": "view" }), native_type: None }, None).await;
    if view.failed {
        return "todo: empty".to_owned();
    }
    let rendered = view.message.text();
    if rendered.trim() == "todo: empty" {
        return "todo: empty".to_owned();
    }
    let count = rendered
        .lines()
        .filter(|line| {
            let trimmed = line.trim_start();
            trimmed.chars().next().is_some_and(|c| c.is_ascii_digit()) && trimmed.contains(". [")
        })
        .count()
        .min(MAX_PLAN_ITEMS);
    for step in 0..count {
        let rm = calls
            .call_by(
                ToolCall { id: format!("{id}.rm.{step}"), name: tool_name.to_owned(), arguments: json!({ "op": "rm", "index": 1 }), native_type: None },
                None,
            )
            .await;
        if rm.failed {
            break;
        }
    }
    "todo: empty".to_owned()
}

#[derive(Clone, Copy)]
enum TextClose {
    Plain,
    Refusal,
    FinalOrDefer,
}

enum Ended {
    /// The agent closed the prompt, or what had arrived of a reply it began on its own is shown (`None`).
    Agent(Option<Result<Value, RpcError>>),
    /// Mid-turn compaction triggered before the agent could start another round; the agent's answer of the cancel.
    Compact(crate::runs::Due, u64, Value),
    /// Mid-turn cancel was sent, then a below-trigger `usage_update` withdrew the rollover before the prompt closed.
    CompactionWithdrawn(Value),
    /// ACP send-now (`turn/steer` -> prioritize) cancelled the prompt and waited for its response to settle;
    /// the outer loop sends `QueuedId` alone as the next `session/prompt`.
    SendNow(mixdog_core_api::ids::QueuedId, Option<Value>),
    Stopped,
    /// The agent's process ended.
    Gone,
    /// The session stopped taking the turn's reports: storage failure, closed session, or cancellation.
    Surface(RunError),
}

struct PendingPromptAck {
    armed: mixdog_core_session::session::run::ArmedSteerPermit,
    on_flushed: PromptFlushedHook,
}

async fn acknowledge_prompt(pending: &mut Option<PendingPromptAck>) {
    let Some(PendingPromptAck { armed, on_flushed }) = pending.take() else {
        return;
    };
    match armed.finish(mixdog_core_session::session::run::DeliveryOutcome::Flushed).await {
        Ok(Ok(inputs)) => on_flushed(inputs).await,
        Ok(Err(error)) => tracing::warn!("[acp] post-prompt continuation commit did not apply: {error:?}"),
        Err(_) => tracing::warn!("[acp] post-prompt continuation commit channel closed"),
    }
}

async fn hold_unknown_prompt(pending: &mut Option<PendingPromptAck>) {
    let Some(PendingPromptAck { armed, .. }) = pending.take() else {
        return;
    };
    let _ = armed.finish(mixdog_core_session::session::run::DeliveryOutcome::PossiblySent).await;
}

enum SteeringStep {
    Injected,
    Fallback,
    Idle,
}

fn spawn_acp_steering(
    session: Arc<AgentSession>,
    steer_port: mixdog_core_session::session::RunPort,
    context: &TurnContext,
    turn_end: CancellationToken,
) -> tokio::task::JoinHandle<SteeringStep> {
    let cancel = context.cancel.clone();
    let now_ms = context.now_ms.clone();
    let attachments = context.attachments.clone();
    let transcript = context.transcript.clone();
    tokio::spawn(async move {
        use mixdog_core_session::session::run::{DeliveryOutcome, DrainRequest, DrainStage, Priority};
        if !session.steering_supported() || cancel.is_cancelled() || session.gone().is_cancelled() || turn_end.is_cancelled() {
            return SteeringStep::Idle;
        }
        let drain = DrainRequest { stage: DrainStage::PreSend, max_priority: Priority::Next };
        let preview = tokio::select! {
            biased;
            () = turn_end.cancelled() => return SteeringStep::Idle,
            res = steer_port.peek_steers(drain) => match res {
                Ok(preview) => preview,
                Err(_) => return SteeringStep::Idle,
            },
        };
        let Some(first) = preview.first() else {
            return SteeringStep::Idle;
        };
        let fallback_attachments = crate::runs::NoAttachments;
        let attachments_ref: &dyn crate::runs::Attachments = attachments.as_deref().unwrap_or(&fallback_attachments);
        if crate::runs::steer_prompt_blocks(first, (session.images, session.embedded), attachments_ref).await.is_none() {
            return SteeringStep::Idle;
        }
        let Some(qid) = first.queued_ids.first().cloned() else {
            return SteeringStep::Idle;
        };
        let Ok(Some(permit)) = steer_port.reserve_steer_by_id(qid.clone(), drain, (now_ms)(), None, turn_end.clone()).await else {
            return SteeringStep::Idle;
        };
        let Some(entry) = permit.inputs().first().cloned() else {
            if let Ok(armed) = permit.try_arm(vec![cancel.clone(), session.gone().clone(), turn_end.clone()]) {
                let _ = armed.finish(DeliveryOutcome::NotSent).await;
            }
            return SteeringStep::Idle;
        };
        let Some(blocks) = crate::runs::steer_prompt_blocks(&entry, (session.images, session.embedded), attachments_ref).await else {
            if let Ok(armed) = permit.try_arm(vec![cancel.clone(), session.gone().clone(), turn_end.clone()]) {
                let _ = armed.finish(DeliveryOutcome::NotSent).await;
            }
            return SteeringStep::Idle;
        };
        let stable_id = entry.queued_ids.first().map(|id| id.as_str().to_owned()).unwrap_or_else(|| qid.as_str().to_owned());
        let Ok(armed) = permit.try_arm(vec![cancel.clone(), session.gone().clone()]) else {
            return SteeringStep::Idle;
        };
        if armed.journal_intent().await.is_err() {
            let _ = armed.finish(DeliveryOutcome::NotSent).await;
            return SteeringStep::Fallback;
        }
        let carried: Vec<Value> = blocks.iter().filter(|block| block.get("type").and_then(Value::as_str) != Some("text")).cloned().collect();
        match session.send_steering(&stable_id, blocks, armed).await {
            Ok((crate::session::SteeringOutcome::Injected | crate::session::SteeringOutcome::StartedNewTurn, armed)) => {
                session.steered_attachments(carried);
                if let Ok(Ok(claimed)) = armed.finish(DeliveryOutcome::Flushed).await
                    && let Some(transcript) = &transcript
                {
                    for steer in &claimed {
                        if steer.mode == mixdog_agent::env::SteerMode::Prompt
                            && steer.transcript_meta.as_ref().and_then(|m| m.get(mixdog_agent::message_row::TYPED)) == Some(&Value::Bool(true))
                        {
                            transcript.user(&steer.content);
                        }
                    }
                }
                SteeringStep::Injected
            }
            Ok((crate::session::SteeringOutcome::PromptRequired | crate::session::SteeringOutcome::Refused { .. }, armed)) => {
                let _ = armed.finish(DeliveryOutcome::NotSent).await;
                SteeringStep::Fallback
            }
            Err(crate::session::SteeringFault::NotSent | crate::session::SteeringFault::Unknown) => SteeringStep::Fallback,
        }
    })
}

/// What the turn reports of its tokens: the prompt answer's usage, and the agent's own report of its context
/// (`reported`). `None` for a turn that has neither. `(started_at_ms, request_ms, run_ms)`: when the turn started, how
/// long the agent had it (what its speed is read over), and how long the whole turn ran (what the ledger records it over).
fn usage_of(
    answer: &Value,
    reported: Option<ContextUse>,
    cost: Option<UsdTicks>,
    context: &TurnContext,
    (started_at_ms, request_ms, run_ms): (i64, u64, u64),
    tool_calls: u64,
) -> Option<TurnUsage> {
    let usage = answer.get("usage").filter(|usage| usage.is_object());
    if usage.is_none() && reported.is_none() && cost.is_none() {
        return None;
    }
    let count = |key: &str| usage.and_then(|usage| usage.get(key)).and_then(Value::as_u64);
    Some(TurnUsage {
        input_tokens: count("inputTokens").unwrap_or(0),
        output_tokens: count("outputTokens").unwrap_or(0),
        cached_read_tokens: count("cachedReadTokens").unwrap_or(0),
        cached_write_tokens: count("cachedWriteTokens").unwrap_or(0),
        thought_tokens: count("thoughtTokens"),
        total_tokens: count("totalTokens"),
        context: reported,
        model: context.model.clone(),
        tool_calls,
        started_at_ms,
        request_ms,
        run_ms,
        cost,
    })
}

/// A turn's timing at its end `now_ms`, the agent having had it for `request_ms`: `(started_at_ms, request_ms, run_ms)` of
/// [`usage_of`].
fn timing_of(started_at_ms: i64, request_ms: u64, now_ms: i64) -> (i64, u64, u64) {
    (started_at_ms, request_ms, (now_ms - started_at_ms).max(0) as u64)
}

/// The protocol's answer to a request about a resource the agent does not hold (`RESOURCE_NOT_FOUND`): the code a
/// turn whose agent lost its session fails with, and the one an agent answers a prompt of a session it lost with.
pub(crate) const SESSION_NOT_FOUND: i64 = -32002;

/// Whether the error's structured `data` names a context overflow by code.
fn structured_context_overflow_data(data: &Value) -> bool {
    const OVERFLOW_CODES: &[&str] = &[
        "context_length_exceeded",
        "context_window_exceeded",
        "model_context_window_exceeded",
        "prompt_too_long",
        "input_too_long",
        "token_limit_exceeded",
        "max_input_tokens_exceeded",
        "max_total_tokens_exceeded",
    ];
    let matches_code = |value: &Value| {
        value.as_str().is_some_and(|raw| {
            let norm = raw.trim().to_ascii_lowercase();
            OVERFLOW_CODES.iter().any(|code| norm == *code)
        })
    };
    let check_obj = |obj: &serde_json::Map<String, Value>| ["code", "type", "reason", "status"].iter().any(|key| obj.get(*key).is_some_and(matches_code));
    match data {
        Value::Object(obj) => check_obj(obj) || obj.get("error").and_then(Value::as_object).is_some_and(check_obj),
        _ => false,
    }
}

fn is_context_overflow_error(message: &str, data: Option<&Value>, detail: Option<&str>) -> bool {
    if data.is_some_and(structured_context_overflow_data) {
        return true;
    }
    // Antigravity (`agy_acp_server`) defines no JSON-RPC error code or structured `data` field for context overflow
    // (`acp.exceptions.RequestError` exposes only the standard JSON-RPC/ACP codes and `api_errors.format_execution_error`
    // flattens `google.rpc.Status` into plain text), so classify the text when no structured code is present.
    use mixdog_core_api::domain::provider::ErrorKind;
    let combined = match detail {
        Some(detail) if !detail.is_empty() && !message.contains(detail) => std::borrow::Cow::Owned(format!("{message}: {detail}")),
        _ => std::borrow::Cow::Borrowed(message),
    };
    mixdog_ai::retry::classify::wording_kind(ErrorKind::Unknown, &combined) == ErrorKind::ContextOverflow
}

/// The turn failed with what the agent said, `message`, any structured `data`, and the error code it answered with, if
/// any. A failure that says the sign-in no longer holds is the protocol's `AUTH_REQUIRED`, and one that says the
/// agent's session is gone is [`SESSION_NOT_FOUND`], whatever code the agent gave it.
fn failure(quirks: &crate::preset::Quirks, message: String, data: Option<String>, code: Option<i64>) -> TurnEnd {
    let says = |markers: &[String]| {
        markers.iter().any(|marker| message.contains(marker.as_str()) || data.as_deref().is_some_and(|detail| detail.contains(marker.as_str())))
    };
    let code = if says(&quirks.signed_out_failures) {
        Some(crate::agents::AUTH_REQUIRED)
    } else if says(&quirks.lost_session_failures) {
        Some(SESSION_NOT_FOUND)
    } else {
        code
    };
    let message = match data {
        Some(detail) if !detail.is_empty() && !message.contains(&detail) => format!("{message}: {detail}"),
        _ => message,
    };
    TurnEnd::Failed { message, code, reported: true, notice: None }
}

async fn handle_permission_request(
    reply: &mut Reply<'_>,
    session: &Arc<AgentSession>,
    context: &TurnContext,
    id: Value,
    params: Value,
) -> Result<Option<Ended>, RunError> {
    // A session that is gone or a turn that is cancelled while its question is open drops the pending
    // permission future (releasing any held approval request) and answers cancelled.
    let answered = tokio::select! {
        biased;
        () = context.cancel.cancelled() => Err(Ended::Stopped),
        () = session.gone().cancelled() => Err(Ended::Gone),
        answered = Box::pin(reply.permission(&params)) => Ok(answered),
    };
    match answered {
        // A shared server goes on with its other sessions: its question is not left without an answer.
        Err(end) => {
            context.mark(|progress, now| progress.approval_wait(false, now));
            session.refuse(id);
            Ok(Some(end))
        }
        Ok(Ok(_)) if context.cancel.is_cancelled() => {
            session.refuse(id);
            Ok(Some(Ended::Stopped))
        }
        // The answer goes in behind what was written to the agent before it; one still waiting there when the turn is
        // stopped goes in cancelled: no approval reaches the agent after the turn's stop. An input that takes nothing any
        // more ends the turn as its session's end.
        Ok(Ok(answer)) => Ok((!session.answer_permission(id, answer, &context.cancel)).then_some(Ended::Gone)),
        Ok(Err(error)) => {
            session.refuse(id);
            Err(error)
        }
    }
}

/// Runs one turn on `session` and reports it to `surface`.
pub async fn run(session: &Arc<AgentSession>, surface: Arc<dyn TurnSurface>, ask: Ask, context: TurnContext) -> TurnEnd {
    // Keep the turn loop's state machine off the caller's stack so concurrent turns on one runtime thread
    // (shared-server sessions, tests) never accumulate per-turn frames on the stack.
    Box::pin(run_inner(session, surface, ask, context)).await
}

async fn run_inner(session: &Arc<AgentSession>, surface: Arc<dyn TurnSurface>, ask: Ask, mut context: TurnContext) -> TurnEnd {
    let record = context.record.take();
    let started_at_ms = (context.now_ms)();
    let (waiting, mut stream, owed) = session.attach_reported(matches!(ask, Ask::Prompt(_)));
    let mut queued: VecDeque<Incoming> = waiting.into();
    let (launched, mut launched_rows) = tokio::sync::mpsc::unbounded_channel();
    let stop = CancellationToken::new();
    let mut progress_rx = context.progress.as_ref().map(watch::Sender::subscribe);
    context.mark(|progress, now| progress.ask_start(now));
    let replying = matches!(ask, Ask::Reply);
    let mut prompt_handoff = context.prompt_permit.take();
    let mut reply = Reply {
        session,
        surface: surface.clone(),
        context: &context,
        replying,
        cwd: session.cwd.as_path().to_string_lossy().into_owned(),
        epoch: surface.call_epoch(),
        text: None,
        blank: String::new(),
        reasoning: None,
        calls: HashMap::new(),
        order: Vec::new(),
        late: 0,
        last_text: String::new(),
        standalone_text_pending: false,
        text_attached_to_call: false,
        marked: None,
        model_time: ModelTime::starting(started_at_ms),
        handed: 0,
        running: 0,
        planning: 0,
        launches: Vec::new(),
        launched,
        stop: stop.clone(),
        release: CancellationToken::new(),
        shown: HashSet::new(),
        reports: HashSet::new(),
        listed: None,
        tools_digest: session.served_tools_digest(),
        said: String::new(),
        differ: LineDiffer::new(),
        seen_context: None,
        window: None,
        occupancy: None,
        step_usage: StepUsage::Idle,
        appended: 0,
        batch_inline_chars: 0,
        mid_turn_compact: None,
        saw_live_usage: false,
        mid_turn_disabled: false,
        withheld_tool_results: Vec::new(),
        cost: None,
        held: None,
        draft: Draft::default(),
        pending_user_input_tasks: Vec::new(),
        turn_end: CancellationToken::new(),
    };
    // A "send now" not yet honoured outlives the round: a compaction segment ends with it still valid, and every signal is
    // checked against the queue before it cancels anything.
    let _turn_end_guard = reply.turn_end.clone().drop_guard();
    let mut pending_prompt_ack: Option<PendingPromptAck> = None;
    let prompt = match ask {
        Ask::Prompt(blocks) => {
            // The prompt is the turn's request: the watchdog times the agent's first answer from its send, as it times a
            // provider's from the request's start.
            context.mark(|progress, now| progress.stage_change("requesting", now));
            let sent = if let Some((permit, on_flushed)) = prompt_handoff.take().and_then(PromptSteerHandoff::take) {
                let Ok(armed) = permit.try_arm(vec![context.cancel.clone(), session.gone().clone(), reply.turn_end.clone()]) else {
                    session.detach(stream, Vec::new()).await;
                    context.mark(|progress, now| progress.settle("done", now, false));
                    return TurnEnd::Interrupted;
                };
                if let Err(err) = armed.journal_intent().await {
                    armed.finish_detached(mixdog_core_session::session::run::DeliveryOutcome::NotSent);
                    session.detach(stream, Vec::new()).await;
                    context.mark(|progress, now| progress.settle("done", now, false));
                    return match err {
                        RunError::Cancelled => TurnEnd::Interrupted,
                        _ => crate::runs::save_failed_end("The continuation prompt's dispatch intent", &err),
                    };
                }
                let sent = tokio::select! {
                    biased;
                    () = context.cancel.cancelled() => None,
                    sent = session.prompt_with_permit(blocks, armed) => Some(sent),
                };
                match sent {
                    Some(Ok((id, armed))) => {
                        pending_prompt_ack = Some(PendingPromptAck { armed, on_flushed });
                        Some(Ok(id))
                    }
                    Some(Err(err)) => Some(Err(err)),
                    None => None,
                }
            } else {
                tokio::select! {
                    biased;
                    () = context.cancel.cancelled() => None,
                    sent = session.prompt(blocks) => Some(sent),
                }
            };
            match sent {
                Some(Ok(id)) => {
                    // Written, the prompt is the agent's: what is left to wait for is its first answer.
                    mixdog_rt::turn_trace!("[acp] agent session {} holds the turn's prompt", session.session_id);
                    session.mark_handoff_sent();
                    context.mark(|progress, now| progress.request_written(now));
                    // The agent holds the prompt: its session is the conversation's from here. A record that cannot be
                    // saved leaves the conversation naming no session, and the next turn hands it over again.
                    if let Some(change) = record {
                        let on = if context.cancel.is_cancelled() { surface.closing() } else { surface.clone() };
                        if let Err(error) = on.save_header(change).await {
                            tracing::warn!("[acp] the agent's session could not be saved with the conversation: {error:?}");
                        }
                    }
                    Some(id)
                }
                // The process ended, or its input closed, while the prompt was written: it may have read the prompt and
                // written to it before it ended. The session is ended (on a shared server it alone leaves it), and the
                // turn reads what was sent of it up to its end and fails as one whose agent exited.
                Some(Err(_)) => {
                    session.end();
                    None
                }
                // The turn was stopped while the prompt was still going into the agent's input: how much of it the agent
                // holds is unknown.
                None => {
                    session.end();
                    session.detach(stream, Vec::new()).await;
                    context.mark(|progress, now| progress.settle("done", now, false));
                    return TurnEnd::Interrupted;
                }
            }
        }
        Ask::Reply => None,
    };
    // Deliver, in the order the agent made them, its reports of its context that no turn told and the queue does not hold (those
    // dropped with what a cancel or an unread end let go). One the queue holds is told in its place there, and one made since the
    // attach is in the stream, behind what the agent sent before it. Those a stop leaves untold stay owed.
    for report in owed {
        if context.cancel.is_cancelled() {
            break;
        }
        if reply.context_reported(&Value::Null, Some(report), false).await.is_err() {
            hold_unknown_prompt(&mut pending_prompt_ack).await;
            reply.acknowledge();
            session.cancel(prompt);
            let closing = surface.closing();
            reply.launches_ended(closing.as_ref(), &stop, &mut launched_rows).await;
            let _ = reply.close(closing.as_ref(), ("Cancelled", true), TextClose::Plain).await;
            session.detach(stream, Vec::new()).await;
            context.mark(|progress, now| progress.settle("done", now, false));
            return TurnEnd::Interrupted;
        }
    }
    // What the agent sent on its own before a prompt's turn began is shown first, as rows of its own: it is no part of
    // the answer to the prompt.
    let mut backlog = !replying && !queued.is_empty();
    let mut send_now_cancelling: Option<mixdog_core_api::ids::QueuedId> = None;
    let mut steering_fallback = false;
    let mut steering_check_needed = session.steering_supported() && !replying && prompt.is_some();
    let mut in_flight_steering: Option<tokio::task::JoinHandle<SteeringStep>> = None;
    let ended = loop {
        if in_flight_steering.as_ref().is_some_and(tokio::task::JoinHandle::is_finished)
            && let Some(handle) = in_flight_steering.take()
        {
            match handle.await {
                Ok(SteeringStep::Injected) => steering_check_needed = true,
                Ok(SteeringStep::Fallback) => steering_fallback = true,
                Ok(SteeringStep::Idle) | Err(_) => {}
            }
        }
        if send_now_cancelling.is_none()
            && prompt.is_some()
            && !replying
            && reply.mid_turn_compact.is_none()
            && let Some(port) = context.steer_port.as_ref()
        {
            while let Some(qid) = port.take_prioritized() {
                if port.can_send_now(&qid).await {
                    send_now_cancelling = Some(qid);
                    stop.cancel();
                    session.tell("session/cancel", json!({ "sessionId": session.session_id }));
                    break;
                }
            }
        }
        if in_flight_steering.is_none()
            && steering_check_needed
            && !backlog
            && send_now_cancelling.is_none()
            && prompt.is_some()
            && !replying
            && reply.mid_turn_compact.is_none()
            && session.steering_supported()
            && !steering_fallback
            && !context.cancel.is_cancelled()
            && !session.gone().is_cancelled()
        {
            steering_check_needed = false;
            if let Some(steer_port) = context.steer_port.as_ref() {
                in_flight_steering = Some(spawn_acp_steering(session.clone(), steer_port.clone(), &context, reply.turn_end.clone()));
            }
        }
        let mut surface_error = None;
        while let Ok(row) = launched_rows.try_recv() {
            match Box::pin(reply.launch_ended(row)).await {
                Ok(Some(ask)) => {
                    if let Some(MidTurnCompact::Trigger { due, effective_window }) = reply.mid_turn_compact {
                        reply.cancel_for_rollover(due, effective_window);
                    }
                    ask.refuse(COMPACTED);
                }
                Ok(None) => {}
                Err(err) => {
                    surface_error = Some(err);
                    break;
                }
            }
        }
        if let Some(err) = surface_error {
            break Ended::Surface(err);
        }
        if reply.is_quiet()
            && send_now_cancelling.is_none()
            && let Some(MidTurnCompact::Trigger { due, effective_window }) = reply.mid_turn_compact
        {
            reply.cancel_for_rollover(due, effective_window);
        }
        if backlog && queued.is_empty() {
            backlog = false;
            if let Err(err) = reply.end_reasoning().await {
                break Ended::Surface(err);
            }
            if let Err(err) = reply.end_text(surface.as_ref()).await {
                break Ended::Surface(err);
            }
        }
        let incoming = match queued.pop_front() {
            Some(incoming) => incoming,
            None if context.cancel.is_cancelled() => break Ended::Stopped,
            // A reply the agent began on its own is shown as far as it has arrived, once its launched tools finish.
            None if replying && reply.running == 0 => match stream.try_recv() {
                Ok(incoming) => incoming,
                Err(_) => break Ended::Agent(None),
            },
            // What streamed since the last progress record is written once it is due, whether or not more arrives.
            None => {
                let due = reply.draft.due();
                let running = reply.running > 0;
                let watch_send_now = send_now_cancelling.is_none() && prompt.is_some() && !replying && reply.mid_turn_compact.is_none();
                let watch_steering = watch_send_now && !backlog && !steering_check_needed && session.steering_supported() && !steering_fallback;
                let slot = (!running && !replying).then(|| context.calls.as_ref().and_then(|c| c.slot())).flatten();
                if let Some(slot) = slot {
                    enum IdleEvent {
                        Incoming(Incoming),
                        Ended(Ended),
                        WriteDraft,
                        Prioritized(mixdog_core_api::ids::QueuedId),
                        CheckSteering,
                        SteeringDone(SteeringStep),
                    }
                    let mut idle: Option<IdleEvent> = None;
                    let idle_slot = &mut idle;
                    let cancel = &context.cancel;
                    let steer_port = context.steer_port.as_ref();
                    let steering_handle = &mut in_flight_steering;
                    let yielded = slot
                        .run_yielded(
                            Box::pin(async {
                                tokio::select! {
                                    biased;
                                    () = cancel.cancelled() => {
                                        *idle_slot = Some(IdleEvent::Ended(Ended::Stopped));
                                        false
                                    }
                                    qid = async {
                                        if watch_send_now && let Some(port) = steer_port {
                                            port.wait_prioritized().await
                                        } else {
                                            std::future::pending().await
                                        }
                                    } => {
                                        *idle_slot = Some(IdleEvent::Prioritized(qid));
                                        true
                                    }
                                    done = async {
                                        if let Some(handle) = steering_handle.as_mut() {
                                            handle.await
                                        } else {
                                            std::future::pending().await
                                        }
                                    } => {
                                        *steering_handle = None;
                                        *idle_slot = Some(IdleEvent::SteeringDone(done.unwrap_or(SteeringStep::Idle)));
                                        true
                                    }
                                    () = async {
                                        if watch_steering && let Some(port) = steer_port {
                                            port.queue_durable_notified().await;
                                        } else {
                                            std::future::pending::<()>().await;
                                        }
                                    } => {
                                        *idle_slot = Some(IdleEvent::CheckSteering);
                                        true
                                    }
                                    next = stream.recv() => match next {
                                        Some(incoming) => {
                                            *idle_slot = Some(IdleEvent::Incoming(incoming));
                                            true
                                        }
                                        None => {
                                            *idle_slot = Some(IdleEvent::Ended(Ended::Gone));
                                            false
                                        }
                                    },
                                    () = until(due) => {
                                        *idle_slot = Some(IdleEvent::WriteDraft);
                                        true
                                    }
                                }
                            }),
                            None,
                        )
                        .await;
                    if yielded.is_err() {
                        break Ended::Stopped;
                    }
                    match idle {
                        Some(IdleEvent::Incoming(incoming)) => incoming,
                        Some(IdleEvent::Ended(ended)) => break ended,
                        Some(IdleEvent::WriteDraft) => {
                            if let Err(err) = reply.write_draft(true).await {
                                break Ended::Surface(err);
                            }
                            continue;
                        }
                        Some(IdleEvent::Prioritized(qid)) => {
                            if let Some(port) = context.steer_port.as_ref()
                                && port.can_send_now(&qid).await
                            {
                                send_now_cancelling = Some(qid);
                                stop.cancel();
                                session.tell("session/cancel", json!({ "sessionId": session.session_id }));
                            }
                            continue;
                        }
                        Some(IdleEvent::CheckSteering) => {
                            steering_check_needed = true;
                            continue;
                        }
                        Some(IdleEvent::SteeringDone(step)) => {
                            match step {
                                SteeringStep::Injected => steering_check_needed = true,
                                SteeringStep::Fallback => steering_fallback = true,
                                SteeringStep::Idle => {}
                            }
                            continue;
                        }
                        None => break Ended::Stopped,
                    }
                } else {
                    let steer_port = context.steer_port.as_ref();
                    tokio::select! {
                        biased;
                        () = context.cancel.cancelled() => break Ended::Stopped,
                        qid = async {
                            if watch_send_now && let Some(port) = steer_port {
                                port.wait_prioritized().await
                            } else {
                                std::future::pending().await
                            }
                        } => {
                            if let Some(port) = steer_port
                                && port.can_send_now(&qid).await
                            {
                                send_now_cancelling = Some(qid);
                                stop.cancel();
                                session.tell("session/cancel", json!({ "sessionId": session.session_id }));
                            }
                            continue;
                        }
                        done = async {
                            if let Some(handle) = in_flight_steering.as_mut() {
                                handle.await
                            } else {
                                std::future::pending().await
                            }
                        } => {
                            in_flight_steering = None;
                            match done {
                                Ok(SteeringStep::Injected) => steering_check_needed = true,
                                Ok(SteeringStep::Fallback) => steering_fallback = true,
                                Ok(SteeringStep::Idle) | Err(_) => {}
                            }
                            continue;
                        }
                        () = async {
                            if watch_steering && let Some(port) = steer_port {
                                port.queue_durable_notified().await;
                            } else {
                                std::future::pending::<()>().await;
                            }
                        } => {
                            steering_check_needed = true;
                            continue;
                        }
                        Some(row) = launched_rows.recv() => {
                            match Box::pin(reply.launch_ended(row)).await {
                                Ok(Some(ask)) => {
                                    if let Some(MidTurnCompact::Trigger { due, effective_window }) = reply.mid_turn_compact {
                                        reply.cancel_for_rollover(due, effective_window);
                                    }
                                    ask.refuse(COMPACTED);
                                }
                                Ok(None) => {}
                                Err(err) => break Ended::Surface(err),
                            }
                            continue;
                        }
                        Some(Ok(())) = async {
                            if running {
                                Some(progress_rx.as_mut()?.changed().await)
                            } else {
                                std::future::pending().await
                            }
                        } => {
                            reply.calls_progress(progress_rx.as_ref()).await;
                            continue;
                        }
                        next = stream.recv() => match next {
                            Some(incoming) => incoming,
                            None => break Ended::Gone,
                        },
                        () = until(due) => {
                            if let Err(err) = reply.write_draft(true).await {
                                break Ended::Surface(err);
                            }
                            continue;
                        }
                    }
                }
            }
        };
        let step = match incoming {
            Incoming::Notification { method, params, report } if method == "session/update" => {
                if !backlog {
                    acknowledge_prompt(&mut pending_prompt_ack).await;
                }
                let update = params.get("update").unwrap_or(&Value::Null);
                // What the agent says once its prompt is cancelled for a compaction or send-now is its answer to
                // the cancel ("The request was cancelled by the client."), no part of the turn: it is neither shown
                // nor stored.
                let acknowledges_cancel = (send_now_cancelling.is_some()
                    || matches!(reply.mid_turn_compact, Some(MidTurnCompact::Cancelling { .. } | MidTurnCompact::Withdrawn)))
                    && matches!(update.get("sessionUpdate").and_then(Value::as_str), Some("agent_message_chunk" | "agent_thought_chunk"));
                // A stopped turn tells no more readings: it acknowledges the prefix it told, and a reading it reads after the
                // stop stays in `Routing::owed`, which holds every routed reading no turn acknowledged, for a later turn to
                // tell. Its cost is this turn's.
                let report = report.filter(|_| !context.cancel.is_cancelled());
                if acknowledges_cancel { Ok(()) } else { Box::pin(reply.update(update, report, !backlog)).await }
            }
            Incoming::Request { id, params, .. } => {
                acknowledge_prompt(&mut pending_prompt_ack).await;
                if send_now_cancelling.is_some() {
                    session.refuse(id);
                    Ok(())
                } else {
                    match reply.mid_turn_compact {
                        Some(MidTurnCompact::Cancelling { .. } | MidTurnCompact::Withdrawn) => {
                            session.refuse(id);
                            Ok(())
                        }
                        _ => match Box::pin(handle_permission_request(&mut reply, session, &context, id, params)).await {
                            Ok(Some(ended)) => break ended,
                            Ok(None) => Ok(()),
                            Err(error) => Err(error),
                        },
                    }
                }
            }
            Incoming::Response { id, result } if Some(id) == prompt => {
                if result.is_ok() {
                    acknowledge_prompt(&mut pending_prompt_ack).await;
                }
                if let Some(qid) = send_now_cancelling.take() {
                    break Ended::SendNow(qid, result.ok());
                }
                match reply.mid_turn_compact {
                    Some(MidTurnCompact::Cancelling { due, effective_window }) if matches!(&result, Ok(answer) if answer.get("stopReason").and_then(Value::as_str) == Some("cancelled")) =>
                    {
                        break Ended::Compact(due, effective_window, result.unwrap_or_default());
                    }
                    Some(MidTurnCompact::Withdrawn) if matches!(&result, Ok(answer) if answer.get("stopReason").and_then(Value::as_str) == Some("cancelled")) =>
                    {
                        break Ended::CompactionWithdrawn(result.unwrap_or_default());
                    }
                    _ => break Ended::Agent(Some(result)),
                }
            }
            Incoming::Tool(ask) => {
                if context.cancel.is_cancelled() {
                    ask.refuse("Cancelled");
                    break Ended::Stopped;
                }
                acknowledge_prompt(&mut pending_prompt_ack).await;
                if send_now_cancelling.is_some() {
                    ask.refuse("Cancelled");
                    Ok(())
                } else {
                    match reply.mid_turn_compact {
                        Some(MidTurnCompact::Cancelling { .. } | MidTurnCompact::Withdrawn) => {
                            reply.note_call_started_without_card();
                            ask.refuse(COMPACTED);
                            Ok(())
                        }
                        Some(
                            MidTurnCompact::Trigger { due, effective_window }
                            | MidTurnCompact::Confirmed { due, effective_window }
                            | MidTurnCompact::Observing { due, effective_window, settled: true },
                        ) if reply.is_quiet() => {
                            reply.note_call_started_without_card();
                            reply.cancel_for_rollover(due, effective_window);
                            ask.refuse(COMPACTED);
                            Ok(())
                        }
                        _ => {
                            if let Some(MidTurnCompact::Armed { due, effective_window }) = reply.mid_turn_compact {
                                reply.mid_turn_compact = Some(MidTurnCompact::Observing { due, effective_window, settled: false });
                            }
                            let handed = Box::pin(reply.handed(ask)).await;
                            // A call the session's loss ended ends the turn with it. A report of its context the agent wrote
                            // before it exited and not yet read is not told, here or by a later turn: the process's end can be
                            // known before all it wrote is routed, and a new process is a new session. The meter keeps the
                            // last reading told.
                            if session.gone().is_cancelled() {
                                break Ended::Gone;
                            }
                            handed
                        }
                    }
                }
            }
            _ => Ok(()),
        };
        if let Err(err) = step {
            break Ended::Surface(err);
        }
    };
    reply.turn_end.cancel();
    if let Some(handle) = in_flight_steering.take() {
        let _ = handle.await;
    }
    // Any prompt written to stdin that ended without an agent acknowledgement or update has an unknown
    // outcome: hold it in the queue instead of dequeuing as delivered or auto-resending.
    hold_unknown_prompt(&mut pending_prompt_ack).await;
    // The agent's time ends as its answer to the prompt arrives, or the turn stops: what the turn settles after it is not
    // the agent's.
    let answered_at = (context.now_ms)();
    let rollover = matches!(ended, Ended::Compact(..) | Ended::CompactionWithdrawn(..));
    let refuse_reason = if rollover { COMPACTED } else { "Cancelled" };
    if !rollover
        && matches!(reply.mid_turn_compact, Some(MidTurnCompact::Cancelling { .. } | MidTurnCompact::Withdrawn))
        && let Some(compaction) = &context.mid_turn_compaction
    {
        compaction.left_behind.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    for leftover in queued.drain(..) {
        match leftover {
            Incoming::Request { id, .. } => {
                session.refuse(id);
            }
            Incoming::Tool(ask) => {
                ask.refuse(refuse_reason);
            }
            _ => {}
        }
    }
    reply.acknowledge();
    let end = Box::pin(finish_turn(&mut reply, ended, prompt, stream, &mut launched_rows, started_at_ms, answered_at)).await;
    if !matches!(end, TurnEnd::CompactNeeded { .. } | TurnEnd::CompactionWithdrawn { .. } | TurnEnd::ContextOverflow { .. }) {
        context.settle_progress(&end);
    }
    end
}

async fn finish_turn(
    reply: &mut Reply<'_>,
    ended: Ended,
    prompt: Option<u64>,
    stream: tokio::sync::mpsc::UnboundedReceiver<Incoming>,
    launched_rows: &mut tokio::sync::mpsc::UnboundedReceiver<LaunchedResult>,
    started_at_ms: i64,
    answered_at: i64,
) -> TurnEnd {
    let session = reply.session;
    let context = reply.context;
    let surface = reply.surface.clone();
    let stop = &reply.stop.clone();
    let tool_calls = reply.order.len() as u64 + reply.late + reply.handed;
    let reported = reply.seen_context.map(|(_, context)| context);
    let report_usage = async |reply: &Reply<'_>, answer: &Value| {
        let timing = timing_of(started_at_ms, reply.model_time.worked_ms(answered_at), (context.now_ms)());
        if let Some(usage) = usage_of(answer, reported, reply.cost, context, timing, tool_calls) {
            let _ = reply.surface.usage(usage).await;
        }
    };
    let cancelled_by_agent = matches!(&ended, Ended::Agent(Some(Ok(answer))) if answer.get("stopReason").and_then(Value::as_str) == Some("cancelled"));
    match ended {
        Ended::Agent(Some(Err(error))) => {
            reply.launches_ended(surface.as_ref(), stop, launched_rows).await;
            reply.report_tool_exclusions().await;
            let _ = reply.show_held().await;
            let saved = reply.close(surface.as_ref(), (INTERRUPTED_CALL, true), TextClose::Plain).await.is_ok();
            session.detach(stream, Vec::new()).await;
            report_usage(reply, &Value::Null).await;
            let detail = error.data_text();
            // The handoff is written from the stored rows: one that could not be stored is not rolled over.
            if saved && !reply.replying && is_context_overflow_error(&error.message, Some(&error.data), detail.as_deref()) {
                let message = match detail {
                    Some(detail) if !detail.is_empty() && !error.message.contains(&detail) => format!("{}: {detail}", error.message),
                    _ => error.message,
                };
                return TurnEnd::ContextOverflow {
                    message,
                    used: reply.occupancy.unwrap_or(0),
                    effective_window: reply.effective_context_window(),
                    tool_calls,
                };
            }
            failure(&session.preset.quirks, error.message, detail, Some(error.code))
        }
        Ended::Agent(answer) if !cancelled_by_agent => {
            let answer = answer.and_then(Result::ok);
            // A held trailing chunk is a failure notice when it closes a usage-less prompt (`failure_mark`) or matches
            // the agent's verbatim in-band quota-exhausted notice (`quota_notice_prefix`); anything else is reply text.
            let quirks = &session.preset.quirks;
            let notice = match notice::end(&mut reply.held, quirks, answer.as_ref(), reply.saw_live_usage) {
                Some(notice::HeldEnd::Notice(said)) => Some(said),
                Some(notice::HeldEnd::Reply(text)) => {
                    let _ = reply.text(&text).await;
                    None
                }
                None => None,
            };
            let stop_reason = answer.as_ref().and_then(|answer| answer.get("stopReason").and_then(Value::as_str)).map(str::to_owned);
            let short = cut_short(stop_reason.as_deref());
            reply.report_tool_exclusions().await;
            let refuses = |said: &str| {
                let said = said.to_lowercase();
                quirks.account_refusals.iter().any(|refusal| said.contains(&refusal.to_lowercase()))
            };
            let refused_by_text = notice.is_none() && tool_calls == 0 && refuses(&reply.said);
            // A call still open when the agent closes its turn normally is work it keeps running in its own process;
            // on a refusal, token/request limit, or failure notice, open calls are closed with why it stopped.
            // A notice decides the turn whatever stop reason closed it: the agent's own quota notice ends the turn as a
            // failure even when the agent reported the stop as a refusal.
            let (background, close_err) = if let Some(notice_text) = notice.as_deref() {
                reply.launches_ended(surface.as_ref(), stop, launched_rows).await;
                let mode = if refuses(notice_text) { TextClose::Refusal } else { TextClose::Plain };
                let close_err = reply.close(surface.as_ref(), (INTERRUPTED_CALL, true), mode).await.err();
                (Vec::new(), close_err)
            } else if let Some(why) = short {
                reply.launches_ended(surface.as_ref(), stop, launched_rows).await;
                let text = format!("{} stopped before this call ended ({why}).", session.preset.label);
                let mode = if stop_reason.as_deref() == Some("refusal") { TextClose::Refusal } else { TextClose::Plain };
                // The "stopped early" notice follows the reply below, so this reply is committed unmarked.
                let close_err = reply.close(surface.as_ref(), (&text, true), mode).await.err();
                (Vec::new(), close_err)
            } else {
                reply.launches_ended(surface.as_ref(), &reply.release.clone(), launched_rows).await;
                let mode = if refused_by_text { TextClose::Refusal } else { TextClose::FinalOrDefer };
                match reply.close(surface.as_ref(), ("Still running in the agent's background.", false), mode).await {
                    Ok(background) => (background, None),
                    Err(err) => (Vec::new(), Some(err)),
                }
            };
            session.detach(stream, background).await;
            let answer = answer.unwrap_or(Value::Null);
            report_usage(reply, &answer).await;
            // A reply, or a notice, that is the agent's word that the account may not use it is no answer to the
            // prompt: the turn is refused, in the agent's own words. A notice of another failure fails the turn.
            match (notice, close_err) {
                (Some(notice), _) if refuses(&notice) => TurnEnd::Refused { message: notice },
                // The handoff is written from the stored rows: one that could not be stored is not rolled over.
                (Some(notice), None) if !reply.replying && is_context_overflow_error(&notice, None, None) => TurnEnd::ContextOverflow {
                    message: notice,
                    used: reply.occupancy.unwrap_or(0),
                    effective_window: reply.effective_context_window(),
                    tool_calls,
                },
                (Some(notice), _) => failure(quirks, notice, None, None),
                (None, Some(RunError::Cancelled)) => TurnEnd::Interrupted,
                (None, Some(err)) => crate::runs::save_failed_end("The turn's final reply", &err),
                (None, None) if refused_by_text => TurnEnd::Refused { message: reply.said.trim().to_owned() },
                (None, None) => {
                    let recovered_by_outer = context.defer_cut_short_notice && matches!(stop_reason.as_deref(), Some("max_tokens" | "refusal"));
                    if let Some(why) = short
                        && !recovered_by_outer
                    {
                        let payload = mixdog_agent::env::NoticePayload::new("acp-stopped-early")
                            .param("agent", session.preset.label.as_str())
                            .param("reason", stop_reason.as_deref().unwrap_or_default());
                        let _ = surface.coded_notice(format!("{} stopped early: {why}.", session.preset.label), true, payload).await;
                    }
                    TurnEnd::Completed { text: std::mem::take(&mut reply.last_text), stop_reason, tool_calls }
                }
            }
        }
        Ended::SendNow(qid, answer) => {
            let answer = answer.unwrap_or(Value::Null);
            reply.launches_ended(surface.as_ref(), stop, launched_rows).await;
            let _ = reply.show_held().await;
            let close_err = reply.close(surface.as_ref(), ("Cancelled", true), TextClose::FinalOrDefer).await.err();
            session.detach(stream, Vec::new()).await;
            report_usage(reply, &answer).await;
            match close_err {
                Some(RunError::Cancelled) => TurnEnd::Interrupted,
                Some(err) => crate::runs::save_failed_end("The turn's reply", &err),
                None => {
                    if let Some(slot) = &context.send_now {
                        *slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(qid);
                    }
                    TurnEnd::Completed { text: std::mem::take(&mut reply.last_text), stop_reason: Some("cancelled".to_owned()), tool_calls }
                }
            }
        }
        Ended::Compact(_, _, ref answer) | Ended::CompactionWithdrawn(ref answer) => {
            // A quiet rollover can still owe a plan result. Finish it through the normal cancellation-safe path.
            reply.join_launches().await;
            let mut close_err = None;
            while let Ok(row) = launched_rows.try_recv() {
                close_err = close_err.or(Box::pin(reply.launch_ended(row)).await.err());
            }
            if reply.running != 0 {
                close_err.get_or_insert(RunError::NotApplied);
            }
            close_err = close_err.or(reply.show_held().await.err());
            close_err = close_err.or(reply.close(surface.as_ref(), ("Cancelled", true), TextClose::Plain).await.err());
            session.detach(stream, Vec::new()).await;
            report_usage(reply, answer).await;
            if context.cancel.is_cancelled() {
                close_err.get_or_insert(RunError::Cancelled);
            }
            // The handoff is written from the stored rows: one that could not be stored is not rolled over, and the
            // session cancelled for it is left behind.
            if close_err.is_some()
                && let Some(compaction) = &context.mid_turn_compaction
            {
                compaction.left_behind.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            match (close_err, ended) {
                (Some(RunError::Cancelled), _) => TurnEnd::Interrupted,
                (Some(err), _) => crate::runs::save_failed_end("The turn's reply", &err),
                (None, Ended::Compact(due, effective_window, _)) => {
                    TurnEnd::CompactNeeded { due, effective_window, tool_calls, withheld_tool_results: std::mem::take(&mut reply.withheld_tool_results) }
                }
                (None, _) => TurnEnd::CompactionWithdrawn { tool_calls, withheld_tool_results: std::mem::take(&mut reply.withheld_tool_results) },
            }
        }
        Ended::Gone => {
            reply.launches_ended(surface.as_ref(), stop, launched_rows).await;
            let _ = reply.show_held().await;
            let _ = reply.close(surface.as_ref(), ("The agent's process ended before this call did.", true), TextClose::Plain).await;
            session.detach(stream, Vec::new()).await;
            let closed = session.closed().to_string();
            TurnEnd::Failed {
                message: closed.clone(),
                code: None,
                reported: false,
                notice: Some(mixdog_agent::env::NoticePayload::new("acp-session-closed").param("agent", session.preset.label.as_str()).detail(closed)),
            }
        }
        ended @ (Ended::Agent(_) | Ended::Stopped | Ended::Surface(_)) => {
            // An agent-initiated cancellation may carry usage and needs no second cancel.
            let answer = match &ended {
                Ended::Agent(Some(Ok(answer))) => answer,
                _ => {
                    session.cancel(prompt);
                    &Value::Null
                }
            };
            let closing = surface.closing();
            reply.launches_ended(closing.as_ref(), stop, launched_rows).await;
            reply.surface = closing.clone();
            let _ = reply.show_held().await;
            let _ = reply.close(closing.as_ref(), ("Cancelled", true), TextClose::Plain).await;
            session.detach(stream, Vec::new()).await;
            report_usage(reply, answer).await;
            match ended {
                Ended::Surface(err) if !matches!(err, RunError::Cancelled) => crate::runs::save_failed_end("The turn's reply", &err),
                _ => TurnEnd::Interrupted,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The turn's output speed as the session's readout shows it: its output tokens over the model time `request_ms` the
    /// turn reports, `None` where the readout folds no speed.
    fn speed(request_ms: u64, output_tokens: u64) -> Option<f64> {
        let delta = serde_json::json!({ "deltaOutput": output_tokens, "requestMs": request_ms });
        let readout = mixdog_agent::compact::pressure::fold_usage_readout(None, &delta, delta.get("requestMs"));
        let (tokens, ms) = (readout["requestOutputTokens"].as_f64()?, readout["requestMs"].as_f64()?);
        (ms > 0.0).then(|| tokens / (ms / 1000.0))
    }

    /// A surface on the test's `clock`: each row it commits takes `step_ms` of it. It records the turn's usages.
    #[derive(Clone)]
    struct TimedSurface {
        clock: Arc<std::sync::atomic::AtomicI64>,
        step_ms: i64,
        usages: Arc<std::sync::Mutex<Vec<TurnUsage>>>,
    }

    impl TimedSurface {
        fn new(clock: &Arc<std::sync::atomic::AtomicI64>, step_ms: i64) -> Self {
            Self { clock: clock.clone(), step_ms, usages: Arc::default() }
        }

        fn step(&self) {
            self.clock.fetch_add(self.step_ms, std::sync::atomic::Ordering::SeqCst);
        }
    }

    #[async_trait::async_trait]
    impl TurnSurface for TimedSurface {
        async fn item_started(&self, _: ThreadItem) -> Result<(), RunError> {
            Ok(())
        }
        async fn delta(&self, _: ItemId, _: String) -> Result<(), RunError> {
            Ok(())
        }
        async fn text_settled(&self, _: ItemId) -> Result<(), RunError> {
            Ok(())
        }
        async fn reasoning_delta(&self, _: ItemId, _: String) -> Result<(), RunError> {
            Ok(())
        }
        async fn reasoning_completed(&self, _: ItemId, _: String) -> Result<(), RunError> {
            Ok(())
        }
        async fn commit(&self, _: mixdog_core_session::session::ItemCommit) -> Result<(), RunError> {
            self.step();
            Ok(())
        }
        async fn notice(&self, _: String, _: bool) -> Result<(), RunError> {
            Ok(())
        }
        async fn usage(&self, usage: TurnUsage) -> Result<(), RunError> {
            self.usages.lock().unwrap().push(usage);
            Ok(())
        }
        async fn draft(&self, _: Value) -> Result<(), RunError> {
            Ok(())
        }
        async fn save_header(&self, _: HeaderChange) -> Result<(), RunError> {
            Ok(())
        }
        async fn approve(&self, _: ApprovalAsk) -> ApprovalResolution {
            ApprovalResolution::Unavailable { at: 0 }
        }
        async fn stage(&self, _: &str) -> Result<(), RunError> {
            Ok(())
        }
        async fn compact_event(&self, _: crate::surface::CompactEvent) -> Result<(), RunError> {
            Ok(())
        }
        async fn call_mark(&self, _: CallMark) -> Result<(), RunError> {
            Ok(())
        }
        fn call_epoch(&self) -> u64 {
            0
        }
        fn closing(&self) -> Arc<dyn TurnSurface> {
            Arc::new(self.clone())
        }
    }

    /// A turn's context whose clock is `clock`.
    fn timed_context(clock: &Arc<std::sync::atomic::AtomicI64>) -> TurnContext {
        let clock = clock.clone();
        TurnContext { now_ms: Arc::new(move || clock.load(std::sync::atomic::Ordering::SeqCst)), ..test_context(CancellationToken::new()) }
    }

    /// Turn 1 of the recorded session: 172 output tokens over a turn whose answer to its prompt arrived 5711 ms after its
    /// start, with no call. The agent had the whole of that, the wait for its first chunk included, as a provider's request
    /// time includes its wait for the first token, and none of what the turn settles once the answer is in (its reply's
    /// row, written here in 1 s): the readout reads the turn's 30 tok/s over the agent's time, the ledger the whole run.
    #[tokio::test]
    async fn a_turns_model_time_runs_from_its_start_to_its_prompts_answer_and_leaves_out_what_the_turn_settles_after_it() {
        let gated = gated_session().await;
        let clock = Arc::new(std::sync::atomic::AtomicI64::new(0));
        let surface = TimedSurface::new(&clock, 1_000);
        let (session, drain_gate, answered) = (gated.session.clone(), gated.drain_gate.clone(), clock.clone());
        let write_started = gated.write_started.clone().notified_owned();
        let feeder = tokio::spawn(async move {
            write_started.await;
            answered.store(5_711, std::sync::atomic::Ordering::SeqCst);
            session.take(agent_says(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "done" } })));
            session.take(Incoming::Response { id: 1, result: Ok(json!({ "stopReason": "end_turn", "usage": { "inputTokens": 10, "outputTokens": 172 } })) });
            drain_gate.notify_one();
        });

        let end = run(&gated.session, Arc::new(surface.clone()), hi(), timed_context(&clock)).await;
        feeder.await.expect("feeder");
        assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
        let usages = surface.usages.lock().unwrap().clone();
        let [usage] = usages.as_slice() else { panic!("one usage of the turn: {usages:?}") };
        assert_eq!((usage.request_ms, usage.run_ms), (5_711, 6_711), "the agent's time ends at the answer, the run at the turn's end");
        let speed = speed(usage.request_ms, usage.output_tokens).expect("a speed");
        assert!((speed - 30.1).abs() < 0.1, "{speed}");
    }

    /// A call of a Mixdog tool between two steps of the agent's that stream nothing: the call's run and the commit of
    /// its result's row are in no span, and the step after it is the agent's from the moment its plain answer is sent,
    /// to its next call. Each step counts its whole wait, though it streamed no text.
    #[tokio::test]
    async fn a_calls_answer_gives_the_agent_the_turn_back_as_it_is_sent_and_a_step_that_streams_nothing_counts_its_wait() {
        let _ = mixdog_rt::testing::tokens();
        let gated = gated_session().await;
        let clock = Arc::new(std::sync::atomic::AtomicI64::new(0));
        let surface = TimedSurface::new(&clock, 1_000);
        let context = timed_context(&clock);
        let (launched, _launched_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut reply = Reply {
            session: &gated.session,
            surface: Arc::new(surface),
            context: &context,
            replying: false,
            cwd: String::new(),
            epoch: 0,
            text: None,
            blank: String::new(),
            reasoning: None,
            calls: HashMap::new(),
            order: Vec::new(),
            late: 0,
            last_text: String::new(),
            standalone_text_pending: false,
            text_attached_to_call: false,
            marked: None,
            model_time: ModelTime::starting(0),
            handed: 0,
            running: 0,
            planning: 0,
            launches: Vec::new(),
            launched,
            stop: CancellationToken::new(),
            release: CancellationToken::new(),
            shown: HashSet::new(),
            reports: HashSet::new(),
            listed: None,
            tools_digest: None,
            said: String::new(),
            differ: LineDiffer::new(),
            seen_context: None,
            window: None,
            occupancy: None,
            step_usage: StepUsage::Idle,
            appended: 0,
            batch_inline_chars: 0,
            mid_turn_compact: None,
            saw_live_usage: false,
            mid_turn_disabled: false,
            withheld_tool_results: Vec::new(),
            cost: None,
            held: None,
            draft: Draft::default(),
            pending_user_input_tasks: Vec::new(),
            turn_end: CancellationToken::new(),
        };
        // The agent's call is launched 1 s into the turn, as `handed` launches one, and runs for 4 s.
        clock.store(1_000, std::sync::atomic::Ordering::SeqCst);
        reply.running += 1;
        reply.mark(CallMark::ToolCall).await;
        clock.store(5_000, std::sync::atomic::Ordering::SeqCst);
        let (answer_tx, answer_rx) = tokio::sync::oneshot::channel();
        let ask = ToolAsk { name: "read".into(), arguments: json!({}), received: tokio::time::Instant::now(), answer: answer_tx };
        let finished = LaunchedResult {
            row: rows::tool_result(new_item_id(), "call-1", "read ran".to_owned(), false, None),
            skill_bodies: Vec::new(),
            committed: None,
            reply: Some(LaunchedAnswer { ask, answer: crate::mcp::result_text("read ran".into(), false), aborted: false }),
        };
        assert!(reply.launch_ended(finished).await.expect("the call's end").is_none());
        let sent_answer = answer_rx.await.expect("the call's answer");
        let sent = sent_answer.to_string();
        assert!(sent.contains("read ran"), "the plain answer carries the tool result: {sent}");
        assert_eq!(clock.load(std::sync::atomic::Ordering::SeqCst), 6_000, "the row's commit took 1 s");
        // The agent's next call, 2 s after the plain answer was sent at 6 s.
        clock.store(8_000, std::sync::atomic::Ordering::SeqCst);
        reply.running += 1;
        reply.mark(CallMark::ToolCall).await;
        assert_eq!(reply.model_time.worked_ms(9_000), 3_000, "the step to the first call (1 s) and from send_answer at 6 s to next call at 8 s (2 s)");
        assert_eq!(speed(reply.model_time.worked_ms(9_000), 300), Some(100.0));
    }

    /// A call of an agent that gives a call up after a deadline is answered a tenth of that deadline before it, and a
    /// tool's own hold of the answer ends a fifth before it, ahead of that; one of an agent that waits until the call ends
    /// is answered when it ends, its tool holding as long as it holds.
    #[test]
    fn a_call_is_answered_a_tenth_of_the_agents_deadline_before_it() {
        let received = tokio::time::Instant::from_std(std::time::Instant::now());
        assert_eq!(answer_due(Some(Duration::from_secs(180)), received), Some(received + Duration::from_secs(162)));
        assert_eq!(hold_due(Some(Duration::from_secs(180)), received), Some((received + Duration::from_secs(144)).into_std()));
        assert_eq!((answer_due(None, received), hold_due(None, received)), (None, None));
    }

    struct OpenEvents(tokio::sync::Notify);

    #[async_trait::async_trait]
    impl mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent> for OpenEvents {
        async fn next(&mut self) -> Option<mixdog_core_api::domain::process::ProcessEvent> {
            self.0.notified().await;
            None
        }
    }

    struct ActiveGuard(Arc<std::sync::atomic::AtomicUsize>);

    impl Drop for ActiveGuard {
        fn drop(&mut self) {
            self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    struct GatedStdinProcesses {
        active_writes: Arc<std::sync::atomic::AtomicUsize>,
        total_writes: Arc<std::sync::atomic::AtomicUsize>,
        write_started: Arc<tokio::sync::Notify>,
        drain_gate: Arc<tokio::sync::Notify>,
        delivered: Arc<std::sync::Mutex<Vec<String>>>,
        killed: Arc<std::sync::atomic::AtomicBool>,
        kill_notify: Arc<tokio::sync::Notify>,
        block_all: bool,
        pass_immediately: bool,
    }

    #[async_trait::async_trait]
    impl mixdog_core_api::domain::process::ProcessManager for GatedStdinProcesses {
        async fn spawn(
            &self,
            request: mixdog_core_api::domain::process::SpawnRequest,
        ) -> Result<mixdog_core_api::domain::process::SpawnedProcess, mixdog_core_api::domain::process::ProcessError> {
            Ok(mixdog_core_api::domain::process::SpawnedProcess { handle: request.handle, pid: 1 })
        }

        fn subscribe(
            &self,
            _handle: &mixdog_protocol::ProcessHandle,
            _from_seq: Option<u64>,
        ) -> Result<
            Box<dyn mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent>>,
            mixdog_core_api::domain::process::ProcessError,
        > {
            Ok(Box::new(OpenEvents(tokio::sync::Notify::new())))
        }

        fn subscribe_holding(
            &self,
            handle: &mixdog_protocol::ProcessHandle,
            from_seq: Option<u64>,
        ) -> Result<
            Box<dyn mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent>>,
            mixdog_core_api::domain::process::ProcessError,
        > {
            self.subscribe(handle, from_seq)
        }

        async fn write_stdin(&self, _handle: &mixdog_protocol::ProcessHandle, bytes: Vec<u8>) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
            if self.killed.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(mixdog_core_api::domain::process::ProcessError::StdinClosed);
            }
            let line = String::from_utf8_lossy(&bytes).into_owned();
            // Ignore session/cancel notifications spawned by session.cancel so assertions track permission writes cleanly.
            if line.contains("\"session/cancel\"") {
                return Ok(());
            }
            self.total_writes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if self.pass_immediately {
                self.delivered.lock().unwrap().push(line);
                self.write_started.notify_waiters();
                return Ok(());
            }
            self.active_writes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let guard = ActiveGuard(self.active_writes.clone());
            self.write_started.notify_waiters();
            // Faithfully model LocalProcessManager::queue_input_whole post-admission semantics:
            // once admitted, dropping this future does NOT un-admit the queued bytes — they will still
            // be delivered when `drain_gate` opens UNLESS `kill()` aborts the process and its input queue.
            let delivered = self.delivered.clone();
            let drain_gate = self.drain_gate.clone();
            let killed = self.killed.clone();
            let kill_notify = self.kill_notify.clone();
            let block_all = self.block_all;
            let delivery = tokio::spawn(async move {
                let _guard = guard;
                if killed.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err(mixdog_core_api::domain::process::ProcessError::StdinClosed);
                }
                if block_all {
                    kill_notify.notified().await;
                    return Err(mixdog_core_api::domain::process::ProcessError::StdinClosed);
                }
                tokio::select! {
                    biased;
                    () = kill_notify.notified() => Err(mixdog_core_api::domain::process::ProcessError::StdinClosed),
                    () = drain_gate.notified() => {
                        if killed.load(std::sync::atomic::Ordering::SeqCst) {
                            Err(mixdog_core_api::domain::process::ProcessError::StdinClosed)
                        } else {
                            delivered.lock().unwrap().push(line);
                            Ok(())
                        }
                    }
                }
            });
            delivery.await.unwrap_or(Err(mixdog_core_api::domain::process::ProcessError::StdinClosed))
        }

        fn close_stdin(&self, _handle: &mixdog_protocol::ProcessHandle) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
            Ok(())
        }

        fn resize_pty(
            &self,
            _handle: &mixdog_protocol::ProcessHandle,
            _size: mixdog_core_api::domain::process::PtySize,
        ) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
            Ok(())
        }

        fn kill(&self, _handle: &mixdog_protocol::ProcessHandle) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
            self.killed.store(true, std::sync::atomic::Ordering::SeqCst);
            self.kill_notify.notify_waiters();
            Ok(())
        }

        fn list(&self) -> Vec<mixdog_core_api::domain::process::ProcessInfo> {
            Vec::new()
        }
    }

    #[derive(Clone)]
    struct TestApproveSurface {
        on_approve: Arc<dyn Fn() -> ApprovalResolution + Send + Sync>,
        commit_delay: Duration,
    }

    impl TestApproveSurface {
        fn new(on_approve: impl Fn() -> ApprovalResolution + Send + Sync + 'static) -> Self {
            Self { on_approve: Arc::new(on_approve), commit_delay: Duration::ZERO }
        }
    }

    #[async_trait::async_trait]
    impl TurnSurface for TestApproveSurface {
        async fn item_started(&self, _: ThreadItem) -> Result<(), RunError> {
            Ok(())
        }
        async fn delta(&self, _: ItemId, _: String) -> Result<(), RunError> {
            Ok(())
        }
        async fn text_settled(&self, _: ItemId) -> Result<(), RunError> {
            Ok(())
        }
        async fn reasoning_delta(&self, _: ItemId, _: String) -> Result<(), RunError> {
            Ok(())
        }
        async fn reasoning_completed(&self, _: ItemId, _: String) -> Result<(), RunError> {
            Ok(())
        }
        async fn commit(&self, _: mixdog_core_session::session::ItemCommit) -> Result<(), RunError> {
            if !self.commit_delay.is_zero() {
                mixdog_rt::time::sleep(self.commit_delay).await;
            }
            Ok(())
        }
        async fn notice(&self, _: String, _: bool) -> Result<(), RunError> {
            Ok(())
        }
        async fn usage(&self, _: TurnUsage) -> Result<(), RunError> {
            Ok(())
        }
        async fn draft(&self, _: Value) -> Result<(), RunError> {
            Ok(())
        }
        async fn save_header(&self, _: HeaderChange) -> Result<(), RunError> {
            Ok(())
        }
        async fn approve(&self, _: ApprovalAsk) -> ApprovalResolution {
            (self.on_approve)()
        }
        async fn stage(&self, _: &str) -> Result<(), RunError> {
            Ok(())
        }
        async fn compact_event(&self, _: crate::surface::CompactEvent) -> Result<(), RunError> {
            Ok(())
        }
        async fn call_mark(&self, _: CallMark) -> Result<(), RunError> {
            Ok(())
        }
        fn call_epoch(&self) -> u64 {
            0
        }
        fn closing(&self) -> Arc<dyn TurnSurface> {
            Arc::new(self.clone())
        }
    }

    fn permission_request(id: u64, call_id: &str) -> Incoming {
        Incoming::Request {
            id: json!(id),
            method: "session/request_permission".into(),
            params: json!({
                "toolCall": { "toolCallId": call_id, "title": "Run command", "kind": "execute", "status": "pending" },
                "options": [
                    { "optionId": "once", "name": "Allow", "kind": "allow_once" },
                    { "optionId": "no", "name": "Reject", "kind": "reject_once" }
                ]
            }),
        }
    }

    fn test_context(cancel: CancellationToken) -> TurnContext {
        TurnContext {
            turn: TurnId::from("t-1"),
            model: "default".into(),
            effort: None,
            now_ms: Arc::new(|| 1_000),
            cancel,
            progress: None,
            calls: None,
            on_tool_result: None,
            prompt_permit: None,
            steer_port: None,
            send_now: None,
            record: None,
            selected_window: crate::runs::AcpWindow::Automatic,
            attachments: None,
            pictures: None,
            transcript: None,
            output_produced: None,
            mid_turn_compaction: None,
            compaction_guard: mixdog_agent::limits::CompactionGuard::default(),
            call_ids: TurnCallIds::default(),
            defer_final: None,
            defer_cut_short_notice: false,
            tail_reminder: None,
            fit: crate::mcp::in_process_fit(),
        }
    }

    /// An agent's input that takes each write at once, or, while `full`, none: the manager's non-blocking write to an input
    /// queue with no room, told on `refused`. A write that waits for room goes in once `full` is let go. What goes in is
    /// sent on `delivered`, in order.
    struct FullInput {
        full: tokio::sync::watch::Sender<bool>,
        refused: tokio::sync::Notify,
        delivered: tokio::sync::mpsc::UnboundedSender<String>,
        killed: std::sync::atomic::AtomicBool,
    }

    #[async_trait::async_trait]
    impl mixdog_core_api::domain::process::ProcessManager for FullInput {
        async fn spawn(
            &self,
            request: mixdog_core_api::domain::process::SpawnRequest,
        ) -> Result<mixdog_core_api::domain::process::SpawnedProcess, mixdog_core_api::domain::process::ProcessError> {
            Ok(mixdog_core_api::domain::process::SpawnedProcess { handle: request.handle, pid: 1 })
        }

        fn subscribe(
            &self,
            _handle: &mixdog_protocol::ProcessHandle,
            _from_seq: Option<u64>,
        ) -> Result<
            Box<dyn mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent>>,
            mixdog_core_api::domain::process::ProcessError,
        > {
            Ok(Box::new(OpenEvents(tokio::sync::Notify::new())))
        }

        fn subscribe_holding(
            &self,
            handle: &mixdog_protocol::ProcessHandle,
            from_seq: Option<u64>,
        ) -> Result<
            Box<dyn mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent>>,
            mixdog_core_api::domain::process::ProcessError,
        > {
            self.subscribe(handle, from_seq)
        }

        async fn write_stdin(&self, _handle: &mixdog_protocol::ProcessHandle, bytes: Vec<u8>) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
            if *self.full.borrow() {
                self.refused.notify_one();
                return Err(mixdog_core_api::domain::process::ProcessError::Overloaded { queue: mixdog_core_api::domain::process::ProcessQueue::Input });
            }
            let _ = self.delivered.send(String::from_utf8_lossy(&bytes).into_owned());
            Ok(())
        }

        async fn write_stdin_whole(
            &self,
            _handle: &mixdog_protocol::ProcessHandle,
            bytes: Vec<u8>,
        ) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
            let _ = self.full.subscribe().wait_for(|full| !*full).await;
            let _ = self.delivered.send(String::from_utf8_lossy(&bytes).into_owned());
            Ok(())
        }

        fn close_stdin(&self, _handle: &mixdog_protocol::ProcessHandle) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
            Ok(())
        }

        fn resize_pty(
            &self,
            _handle: &mixdog_protocol::ProcessHandle,
            _size: mixdog_core_api::domain::process::PtySize,
        ) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
            Ok(())
        }

        fn kill(&self, _handle: &mixdog_protocol::ProcessHandle) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
            self.killed.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }

        fn list(&self) -> Vec<mixdog_core_api::domain::process::ProcessInfo> {
            Vec::new()
        }
    }

    /// A session of its own over a [`FullInput`] that takes writes, that input, what goes in it, and the connection's
    /// stream.
    async fn session_over_full_input()
    -> (Arc<AgentSession>, Arc<FullInput>, tokio::sync::mpsc::UnboundedReceiver<String>, tokio::sync::mpsc::UnboundedReceiver<Incoming>) {
        let _ = mixdog_rt::testing::tokens();
        let (delivered, written) = tokio::sync::mpsc::unbounded_channel();
        let input = Arc::new(FullInput {
            full: tokio::sync::watch::Sender::new(false),
            refused: tokio::sync::Notify::new(),
            delivered,
            killed: std::sync::atomic::AtomicBool::new(false),
        });
        let cwd = mixdog_core_api::domain::common::AbsPath::new(std::env::current_dir().expect("cwd")).expect("abs cwd");
        let (connection, incoming) = crate::connection::Connection::start(
            input.clone(),
            crate::connection::Launch { program: "fake".into(), args: Vec::new(), env: Vec::new(), env_remove: Vec::new(), cwd, no_child_processes: false },
        )
        .await
        .expect("connection");
        (AgentSession::test_session_for(connection), input, written, incoming)
    }

    fn approved() -> ApprovalResolution {
        serde_json::from_value(json!({ "kind": "decided", "decision": { "approved": true }, "device": "PC", "connectionKind": "desktop", "at": 0 }))
            .expect("approved resolution")
    }

    /// A grant the agent's input has no room for when the turn writes it goes in once the input has room: the turn goes
    /// on, and nothing gives the session up or ends its process.
    #[tokio::test]
    async fn a_grant_the_agents_input_has_no_room_for_yet_goes_in_once_it_has_room() {
        let (session, input, mut written, _incoming) = session_over_full_input().await;
        session.take(permission_request(42, "p-grant"));
        let filling = input.clone();
        let surface: Arc<dyn TurnSurface> = Arc::new(TestApproveSurface::new(move || {
            filling.full.send_replace(true);
            approved()
        }));
        let cancel = CancellationToken::new();
        let agent = async {
            input.refused.notified().await;
            input.full.send_replace(false);
            let grant = loop {
                let line = written.recv().await.expect("the grant");
                if line.contains("\"id\":42") {
                    break line;
                }
            };
            cancel.cancel();
            grant
        };
        let (end, grant) = tokio::join!(run(&session, surface, Ask::Reply, test_context(cancel.clone())), agent);
        assert!(grant.contains("\"once\""), "the grant goes in as given: {grant}");
        assert!(!matches!(end, TurnEnd::Failed { .. }), "{end:?}");
        assert!(!input.killed.load(std::sync::atomic::Ordering::SeqCst), "the session's own process goes on");
        assert!(matches!(session.closed(), crate::connection::Fault::Rpc(_)), "nothing gave the session up: {:?}", session.closed());
    }

    /// Stop while the turn's grant still waits behind what the agent's input has not taken: the turn ends at once, and once
    /// the input has room the grant goes in cancelled, in its turn, after what was ahead of it; nothing gives the session
    /// up or ends its process.
    #[tokio::test]
    async fn a_stop_has_a_grant_still_waiting_behind_the_agents_input_go_in_cancelled() {
        let (session, input, mut written, _incoming) = session_over_full_input().await;
        session.take(permission_request(1, "p-granted"));
        input.full.send_replace(true);
        session.tell("$/ahead", json!({}));
        let cancel = CancellationToken::new();
        let asked = std::sync::atomic::AtomicUsize::new(0);
        let (session_for_approve, cancel_for_approve) = (session.clone(), cancel.clone());
        let surface: Arc<dyn TurnSurface> = Arc::new(TestApproveSurface::new(move || {
            if asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                session_for_approve.take(permission_request(2, "p-stopped"));
            } else {
                cancel_for_approve.cancel();
            }
            approved()
        }));

        assert_eq!(run(&session, surface, Ask::Reply, test_context(cancel)).await, TurnEnd::Interrupted);
        session.tell("$/after", json!({}));
        input.full.send_replace(false);
        let mut lines = Vec::new();
        while lines.last().is_none_or(|line: &String| !line.contains("$/after")) {
            lines.push(written.recv().await.expect("a line"));
        }
        assert!(lines[0].contains("$/ahead"), "{lines:?}");
        assert!(lines.iter().all(|line| !line.contains("\"once\"")), "no grant goes in after the stop: {lines:?}");
        let answer = |id: &str| lines.iter().position(|line| line.contains(&format!("\"id\":{id}")) && line.contains("\"cancelled\""));
        assert!(answer("1").is_some() && answer("2").is_some(), "both questions are answered cancelled: {lines:?}");
        assert!(!input.killed.load(std::sync::atomic::Ordering::SeqCst), "the session's own process goes on");
        assert!(matches!(session.closed(), crate::connection::Fault::Rpc(_)), "nothing gave the session up: {:?}", session.closed());
    }

    /// When Stop fires while an active permission request is being approved on a healthy stdin pipe,
    /// the active popped request receives a `"cancelled"` refusal and the healthy connection stays alive.
    #[tokio::test]
    async fn stop_before_permission_write_sends_refusal_for_active_request_on_healthy_connection() {
        let _ = mixdog_rt::testing::tokens();
        let delivered = Arc::new(std::sync::Mutex::new(Vec::new()));
        let killed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let processes: Arc<dyn mixdog_core_api::domain::process::ProcessManager> = Arc::new(GatedStdinProcesses {
            active_writes: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            total_writes: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            write_started: Arc::new(tokio::sync::Notify::new()),
            drain_gate: Arc::new(tokio::sync::Notify::new()),
            delivered: delivered.clone(),
            killed: killed.clone(),
            kill_notify: Arc::new(tokio::sync::Notify::new()),
            block_all: false,
            pass_immediately: true,
        });
        let cwd = mixdog_core_api::domain::common::AbsPath::new(std::env::current_dir().expect("cwd")).expect("abs cwd");
        let (connection, _incoming) = crate::connection::Connection::start(
            processes,
            crate::connection::Launch { program: "fake".into(), args: Vec::new(), env: Vec::new(), env_remove: Vec::new(), cwd, no_child_processes: false },
        )
        .await
        .expect("connection");
        let session = AgentSession::test_session_for(connection);
        session.take(permission_request(77, "p-refuse-active"));

        let cancel = CancellationToken::new();
        let cancel_on_approve = cancel.clone();
        let approve_once: ApprovalResolution =
            serde_json::from_value(json!({ "kind": "decided", "decision": { "approved": true }, "device": "PC", "connectionKind": "desktop", "at": 0 }))
                .expect("approved resolution");
        let surface: Arc<dyn TurnSurface> = Arc::new(TestApproveSurface::new(move || {
            cancel_on_approve.cancel();
            approve_once.clone()
        }));

        let end = run(&session, surface, Ask::Reply, test_context(cancel)).await;
        assert_eq!(end, TurnEnd::Interrupted);
        assert!(!killed.load(std::sync::atomic::Ordering::SeqCst), "healthy connection must stay alive after clean refusal");
        let sent = delivered.lock().unwrap().clone();
        assert!(
            sent.iter().any(|line| line.contains("\"id\":77") && line.contains("\"cancelled\"")),
            "active popped permission request must receive a cancelled refusal, got: {sent:?}"
        );
        assert!(sent.iter().all(|line| !line.contains("\"once\"")), "grant must never be written after Stop: {sent:?}");
    }

    /// Terminal ACP prompt writer handoff (`session.rs:prompt_with_permit` + `connection.rs:PromptWritePermit`):
    /// (a) a healthy prompt write flushes, commits frozen steer rows, and invokes `on_flushed`;
    /// (b) a blocked stdin write aborted by Stop kills the process and settles `PossiblySent` (non-editable
    ///     `dispatchIntent` preserved with stable delivery id);
    /// (c) a prompt whose permit was revoked before arming settles `NotSent` without writing to stdin.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn prompt_with_permit_hands_ownership_to_stdin_writer_and_settles_exact_outcomes() {
        use mixdog_core_api::Reply;
        use mixdog_core_api::ThreadHandle;
        use mixdog_core_api::call::CallContext;
        use mixdog_core_api::call::CoreRequest;
        use mixdog_core_api::ids::Method;
        use mixdog_core_api::ids::OpId;
        use mixdog_core_api::ids::ThreadId;
        use mixdog_core_session::session::RunOutcome;
        use mixdog_core_session::session::SessionDirectory;
        use mixdog_core_session::session::run::DrainRequest;
        use mixdog_core_session::session::run::DrainStage;
        use mixdog_core_session::session::run::Priority;
        use mixdog_core_session::session::testing::Rig;
        use mixdog_store::schema::blob::Slot;
        use mixdog_store::schema::record::QueueAction;
        use mixdog_store::schema::record::Record;

        let req = |method: &'static str, params: Value, op: &str| CoreRequest {
            method: Method(method),
            params,
            op: Some(OpId::from(op)),
            ctx: CallContext::internal("test"),
        };
        async fn wait_on(a: &tokio::sync::Notify, b: &tokio::sync::Notify, mut ready: impl FnMut() -> bool) {
            loop {
                let fa = a.notified();
                let fb = b.notified();
                tokio::pin!(fa, fb);
                fa.as_mut().enable();
                fb.as_mut().enable();
                if ready() {
                    return;
                }
                tokio::select! {
                    () = fa => {}
                    () = fb => {}
                }
            }
        }

        let _ = mixdog_rt::testing::tokens();
        for (case_name, block_stdin) in [("flushed", false), ("blocked_stop_possibly_sent", true)] {
            let rig = Rig::new();
            let id = ThreadId::from(format!("sess-prompt-permit-{case_name}"));
            let turn_ready = Arc::new(tokio::sync::Notify::new());
            let steer_ready = Arc::new(tokio::sync::Notify::new());
            let write_started = Arc::new(tokio::sync::Notify::new());
            let flushed_hook_called = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let killed = Arc::new(std::sync::atomic::AtomicBool::new(false));

            rig.set_script(Arc::new({
                let turn_ready = turn_ready.clone();
                let steer_ready = steer_ready.clone();
                let write_started = write_started.clone();
                let flushed_hook_called = flushed_hook_called.clone();
                let killed = killed.clone();
                move |start| {
                    let turn_ready = turn_ready.clone();
                    let steer_ready = steer_ready.clone();
                    let write_started = write_started.clone();
                    let flushed_hook_called = flushed_hook_called.clone();
                    let killed = killed.clone();
                    Box::pin(async move {
                        start.port.input_durable().await.expect("input durable");
                        turn_ready.notify_one();
                        steer_ready.notified().await;

                        let drain = DrainRequest { stage: DrainStage::Terminal, max_priority: Priority::Next };
                        let permit = start.port.reserve_steers(drain, None, 1_000, None, start.cancel.clone()).await.expect("reserve").expect("permit");

                        let processes: Arc<dyn mixdog_core_api::domain::process::ProcessManager> = Arc::new(GatedStdinProcesses {
                            active_writes: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                            total_writes: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                            write_started: write_started.clone(),
                            drain_gate: Arc::new(tokio::sync::Notify::new()),
                            delivered: Arc::new(std::sync::Mutex::new(Vec::new())),
                            killed: killed.clone(),
                            kill_notify: Arc::new(tokio::sync::Notify::new()),
                            block_all: block_stdin,
                            pass_immediately: !block_stdin,
                        });
                        let cwd = mixdog_core_api::domain::common::AbsPath::new(std::env::current_dir().expect("cwd")).expect("abs cwd");
                        let (connection, _incoming) = crate::connection::Connection::start(
                            processes,
                            crate::connection::Launch {
                                program: "fake".into(),
                                args: Vec::new(),
                                env: Vec::new(),
                                env_remove: Vec::new(),
                                cwd,
                                no_child_processes: false,
                            },
                        )
                        .await
                        .expect("connection");
                        let session = AgentSession::test_session_for(connection);
                        let surface: Arc<dyn TurnSurface> = Arc::new(start.port.clone());
                        let mut ctx = test_context(start.cancel.clone());
                        ctx.turn = start.turn.clone();
                        let hook_flag = flushed_hook_called.clone();
                        ctx.prompt_permit = Some(PromptSteerHandoff::new(
                            permit,
                            Box::new(move |_| {
                                Box::pin(async move {
                                    hook_flag.store(true, std::sync::atomic::Ordering::SeqCst);
                                })
                            }),
                        ));

                        let feeder_session = session.clone();
                        let feeder_written = write_started.notified_owned();
                        let feeder = if !block_stdin {
                            Some(tokio::spawn(async move {
                                feeder_written.await;
                                feeder_session.take(Incoming::Response { id: 1, result: Ok(json!({ "stopReason": "end_turn" })) });
                            }))
                        } else {
                            None
                        };
                        let end = run(&session, surface, Ask::Prompt(vec![json!({ "type": "text", "text": "continuation prompt" })]), ctx).await;
                        if let Some(feeder) = feeder {
                            feeder.await.expect("feeder");
                        }
                        match end {
                            TurnEnd::Interrupted => RunOutcome::Interrupted,
                            _ => RunOutcome::Completed(Default::default()),
                        }
                    })
                }
            }));

            let directory = SessionDirectory::new(rig.deps());
            let header = json!({ "cwd": "/ws", "provider": "custom-harness", "model": "harness-model" }).as_object().cloned().expect("header");
            directory.create_with_id(id.clone(), header, json!({})).await.expect("create");
            let handle = directory.open_handle(&id, &CallContext::internal("test")).await.expect("open");

            let started = handle
                .request(req("turn/start", json!({ "threadId": id, "opId": "op-pp-1", "input": { "prompt": "turn-1" } }), "op-pp-1"))
                .await
                .expect("start");
            assert!(matches!(started, Reply::Value(_)));
            turn_ready.notified().await;

            let steer_text = format!("terminal steer {case_name}");
            let queued = handle
                .request(req(
                    "turn/start",
                    json!({
                        "threadId": id,
                        "opId": "op-pp-steer",
                        "input": { "prompt": steer_text, "options": { "clientSubmissionId": format!("sub-pp-{case_name}") } }
                    }),
                    "op-pp-steer",
                ))
                .await
                .expect("queue steer");
            assert!(matches!(queued, Reply::Value(ref v) if v["kind"] == "queued"));
            wait_on(&rig.store.committed, handle.stepped(), || handle.queue_durable_counts() == (1, 0)).await;

            let write_begun = write_started.notified();
            tokio::pin!(write_begun);
            write_begun.as_mut().enable();
            steer_ready.notify_one();

            if !block_stdin {
                // The queue and its unacknowledged count are published one after the other: the flushed entry is awaited out of both.
                wait_on(handle.stepped(), &rig.store.committed, || {
                    rig.feeds.frames(id.as_str()).iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "completed")
                        && handle.queue_durable_counts() == (0, 0)
                })
                .await;
                assert!(flushed_hook_called.load(std::sync::atomic::Ordering::SeqCst), "on_flushed must run once prompt flushes");
                assert_eq!(handle.queue_durable_counts(), (0, 0), "flushed terminal steer must dequeue");
                let has_row = rig.store.records(&id).into_iter().any(|(_, r)| match r {
                    Record::Item(item) => match item.body {
                        Slot::Inline(body) => body["role"] == "user" && body["content"].as_str() == Some(steer_text.as_str()),
                        _ => false,
                    },
                    _ => false,
                });
                assert!(has_row, "flushed terminal steer must commit transcript row");
            } else {
                write_begun.await;
                handle
                    .stop(mixdog_core_api::thread::Stop { turn: None, restore_prompt: None, submission_id: None, ctx: CallContext::internal("test") })
                    .await
                    .expect("stop");
                wait_on(handle.stepped(), &rig.store.committed, || {
                    rig.feeds.frames(id.as_str()).iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "interrupted")
                })
                .await;
                assert!(killed.load(std::sync::atomic::Ordering::SeqCst), "Stop during blocked stdin prompt write must kill process");
                assert!(!flushed_hook_called.load(std::sync::atomic::Ordering::SeqCst), "PossiblySent must not invoke on_flushed");
                // The writer settles the aborted write on its own after the turn ends: the held entry is awaited, not assumed.
                let has_held_intent = || {
                    rig.store.records(&id).into_iter().any(|(_, r)| {
                        matches!(
                            r,
                            Record::Queue(q)
                                if q.action == QueueAction::Update
                                    && matches!(
                                        &q.entry,
                                        Some(Slot::Inline(v))
                                            if v.get("dispatchIntent").is_some()
                                                && v.get("heldByStop") == Some(&json!(true))
                                                && v.get("priority") == Some(&json!("later"))
                                    )
                        )
                    })
                };
                wait_on(handle.stepped(), &rig.store.committed, has_held_intent).await;
            }
            directory.shutdown().await;
        }
    }

    /// Wall time elapsed while closing open tool cards (`reply.close`) between an active permission refusal and the
    /// refusals of the turn's detach gives no session up: both refusals reach a healthy input, and its process runs on.
    /// The runtime's clock is paused: the close's time passes on it alone, and the writes take none.
    #[tokio::test(start_paused = true)]
    async fn a_slow_tool_card_close_between_refusals_gives_no_session_up_on_a_healthy_input() {
        let _ = mixdog_rt::testing::tokens();
        let delivered = Arc::new(std::sync::Mutex::new(Vec::new()));
        let killed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let processes: Arc<dyn mixdog_core_api::domain::process::ProcessManager> = Arc::new(GatedStdinProcesses {
            active_writes: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            total_writes: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            write_started: Arc::new(tokio::sync::Notify::new()),
            drain_gate: Arc::new(tokio::sync::Notify::new()),
            delivered: delivered.clone(),
            killed: killed.clone(),
            kill_notify: Arc::new(tokio::sync::Notify::new()),
            block_all: false,
            pass_immediately: true,
        });
        let cwd = mixdog_core_api::domain::common::AbsPath::new(std::env::current_dir().expect("cwd")).expect("abs cwd");
        let (connection, _incoming) = crate::connection::Connection::start(
            processes,
            crate::connection::Launch { program: "fake".into(), args: Vec::new(), env: Vec::new(), env_remove: Vec::new(), cwd, no_child_processes: false },
        )
        .await
        .expect("connection");
        let session = AgentSession::test_session_for(connection);
        // Queue an open tool call so `reply.close` invokes `surface.commit`, which sleeps.
        session.take(agent_says(
            json!({ "sessionUpdate": "tool_call", "toolCallId": "tc-slow", "title": "Slow close", "kind": "execute", "status": "in_progress" }),
        ));
        session.take(permission_request(10, "p-first"));

        let cancel = CancellationToken::new();
        let session_for_approve = session.clone();
        let cancel_for_approve = cancel.clone();
        let approve_once: ApprovalResolution =
            serde_json::from_value(json!({ "kind": "decided", "decision": { "approved": true }, "device": "PC", "connectionKind": "desktop", "at": 0 }))
                .expect("approved resolution");
        let surface: Arc<dyn TurnSurface> = Arc::new(TestApproveSurface {
            on_approve: Arc::new(move || {
                // Buffer a second permission request, refused by the turn's detach after `reply.close`.
                session_for_approve.take(permission_request(11, "p-second"));
                cancel_for_approve.cancel();
                approve_once.clone()
            }),
            commit_delay: Duration::from_millis(260),
        });

        let end = run(&session, surface, Ask::Reply, test_context(cancel)).await;
        assert_eq!(end, TurnEnd::Interrupted);
        assert!(!killed.load(std::sync::atomic::Ordering::SeqCst), "wall time closing tool cards gives no session up and ends no process");
        let sent = delivered.lock().unwrap().clone();
        assert!(sent.iter().any(|line| line.contains("\"id\":10") && line.contains("\"cancelled\"")), "first refusal missing: {sent:?}");
        assert!(
            sent.iter().any(|line| line.contains("\"id\":11") && line.contains("\"cancelled\"")),
            "second refusal after slow tool-card close missing: {sent:?}"
        );
    }

    #[test]
    fn chosen_option_and_rejection_fall_back_to_reject_always() {
        let options = vec![("allow".to_owned(), "allow_once".to_owned()), ("deny_forever".to_owned(), "reject_always".to_owned())];
        assert_eq!(rejection(&options).as_deref(), Some("deny_forever"));
        assert_eq!(chosen_option(&ApprovalResolution::Unavailable { at: 0 }, &options, false).as_deref(), Some("deny_forever"));
        let refused = ApprovalResolution::Decided {
            decision: mixdog_protocol::ToolApprovalDecision {
                approved: false,
                reason: None,
                answers: None,
                reply: None,
                response: None,
                edited_args: None,
                remember: None,
                scope: None,
            },
            device: "desk".into(),
            connection_kind: mixdog_protocol::ConnectionKind::Desktop,
            at: 0,
        };
        assert_eq!(chosen_option(&refused, &options, false).as_deref(), Some("deny_forever"));
    }

    /// A surface that records the text deltas, call marks and turn usages it is told, and answers each context report with
    /// `on_context_update`.
    #[derive(Clone)]
    struct RecordingSurface {
        deltas: Arc<std::sync::Mutex<Vec<String>>>,
        marks: Arc<std::sync::Mutex<Vec<CallMark>>>,
        usages: Arc<std::sync::Mutex<Vec<TurnUsage>>>,
        on_context_update: Arc<dyn Fn(&TurnUsage) -> Result<(), RunError> + Send + Sync>,
    }

    #[async_trait::async_trait]
    impl TurnSurface for RecordingSurface {
        async fn item_started(&self, _: ThreadItem) -> Result<(), RunError> {
            Ok(())
        }
        async fn delta(&self, _: ItemId, chunk: String) -> Result<(), RunError> {
            self.deltas.lock().unwrap().push(chunk);
            Ok(())
        }
        async fn text_settled(&self, _: ItemId) -> Result<(), RunError> {
            Ok(())
        }
        async fn reasoning_delta(&self, _: ItemId, _: String) -> Result<(), RunError> {
            Ok(())
        }
        async fn reasoning_completed(&self, _: ItemId, _: String) -> Result<(), RunError> {
            Ok(())
        }
        async fn commit(&self, _: mixdog_core_session::session::ItemCommit) -> Result<(), RunError> {
            Ok(())
        }
        async fn notice(&self, _: String, _: bool) -> Result<(), RunError> {
            Ok(())
        }
        async fn usage(&self, usage: TurnUsage) -> Result<(), RunError> {
            self.usages.lock().unwrap().push(usage);
            Ok(())
        }
        async fn context_update(&self, usage: TurnUsage) -> Result<(), RunError> {
            (self.on_context_update)(&usage)
        }
        async fn draft(&self, _: Value) -> Result<(), RunError> {
            Ok(())
        }
        async fn save_header(&self, _: HeaderChange) -> Result<(), RunError> {
            Ok(())
        }
        async fn approve(&self, _: ApprovalAsk) -> ApprovalResolution {
            ApprovalResolution::Unavailable { at: 0 }
        }
        async fn stage(&self, _: &str) -> Result<(), RunError> {
            Ok(())
        }
        async fn compact_event(&self, _: crate::surface::CompactEvent) -> Result<(), RunError> {
            Ok(())
        }
        async fn call_mark(&self, mark: CallMark) -> Result<(), RunError> {
            self.marks.lock().unwrap().push(mark);
            Ok(())
        }
        fn call_epoch(&self) -> u64 {
            0
        }
        fn closing(&self) -> Arc<dyn TurnSurface> {
            Arc::new(self.clone())
        }
    }

    /// A session over [`GatedStdinProcesses`] whose writes each wait for one notification of `drain_gate`.
    struct Gated {
        session: Arc<AgentSession>,
        write_started: Arc<tokio::sync::Notify>,
        drain_gate: Arc<tokio::sync::Notify>,
        _incoming: tokio::sync::mpsc::UnboundedReceiver<Incoming>,
    }

    async fn gated_session() -> Gated {
        let _ = mixdog_rt::testing::tokens();
        let write_started = Arc::new(tokio::sync::Notify::new());
        let drain_gate = Arc::new(tokio::sync::Notify::new());
        let processes: Arc<dyn mixdog_core_api::domain::process::ProcessManager> = Arc::new(GatedStdinProcesses {
            active_writes: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            total_writes: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            write_started: write_started.clone(),
            drain_gate: drain_gate.clone(),
            delivered: Arc::new(std::sync::Mutex::new(Vec::new())),
            killed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            kill_notify: Arc::new(tokio::sync::Notify::new()),
            block_all: false,
            pass_immediately: false,
        });
        let cwd = mixdog_core_api::domain::common::AbsPath::new(std::env::current_dir().expect("cwd")).expect("abs cwd");
        let (connection, incoming) = crate::connection::Connection::start(
            processes,
            crate::connection::Launch { program: "fake".into(), args: Vec::new(), env: Vec::new(), env_remove: Vec::new(), cwd, no_child_processes: false },
        )
        .await
        .expect("connection");
        Gated { session: AgentSession::test_session_for(connection), write_started, drain_gate, _incoming: incoming }
    }

    impl Gated {
        /// Routes `reply` to the session once the next prompt's write has begun, then lets that write end.
        fn reply_to_next_prompt(&self, reply: Vec<Incoming>) -> tokio::task::JoinHandle<()> {
            let (session, drain_gate) = (self.session.clone(), self.drain_gate.clone());
            let write_started = self.write_started.clone().notified_owned();
            tokio::spawn(async move {
                write_started.await;
                for incoming in reply {
                    session.take(incoming);
                }
                drain_gate.notify_one();
            })
        }
    }

    fn agent_says(update: Value) -> Incoming {
        Incoming::Notification { method: "session/update".into(), params: json!({ "update": update }), report: None }
    }

    fn context_report(used: u64) -> Incoming {
        agent_says(json!({ "sessionUpdate": "usage_update", "used": used, "size": 1000 }))
    }

    fn prompt_ends(id: u64, stop_reason: &str) -> Incoming {
        Incoming::Response { id, result: Ok(json!({ "stopReason": stop_reason })) }
    }

    fn hi() -> Ask {
        Ask::Prompt(vec![json!({ "type": "text", "text": "hi" })])
    }

    /// A [`RecordingSurface`] that answers each context report with `then` and records, at each it takes, how many deltas it was
    /// told before it and the tokens it says the context holds.
    fn telling_surface(then: impl Fn() -> Result<(), RunError> + Send + Sync + 'static) -> (Arc<dyn TurnSurface>, Arc<std::sync::Mutex<Vec<(usize, u64)>>>) {
        let deltas = Arc::new(std::sync::Mutex::new(Vec::new()));
        let told = Arc::new(std::sync::Mutex::new(Vec::new()));
        let on_context_update: Arc<dyn Fn(&TurnUsage) -> Result<(), RunError> + Send + Sync> = {
            let (deltas, told) = (deltas.clone(), told.clone());
            Arc::new(move |usage: &TurnUsage| {
                then()?;
                told.lock().unwrap().push((deltas.lock().unwrap().len(), usage.context.map_or(0, |context| context.used)));
                Ok(())
            })
        };
        (Arc::new(RecordingSurface { deltas, marks: Arc::default(), usages: Arc::default(), on_context_update }), told)
    }

    /// The surface of a turn that takes every context report.
    fn taking() -> Result<(), RunError> {
        Ok(())
    }

    /// The surface of a turn that the user stops through `cancel` as it takes its first context report.
    fn stopping(cancel: &CancellationToken) -> impl Fn() -> Result<(), RunError> + Send + Sync + 'static {
        let stop = cancel.clone();
        move || {
            stop.cancel();
            Ok(())
        }
    }

    /// The surface of a turn that takes `taken` context reports and fails at the next.
    fn failing_after(taken: usize) -> impl Fn() -> Result<(), RunError> + Send + Sync + 'static {
        let calls = std::sync::atomic::AtomicUsize::new(0);
        move || if calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < taken { Ok(()) } else { Err(RunError::Cancelled) }
    }

    /// The agent's whole reply, its report of its context last, is routed to the turn while the prompt is still being written:
    /// the turn tells the report behind the text the agent sent before it, not as a report made before the turn.
    #[tokio::test]
    async fn a_context_report_routed_while_the_prompt_is_written_is_told_behind_the_text_sent_before_it() {
        let gated = gated_session().await;
        let hello = agent_says(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "hello" } }));
        let feeder = gated.reply_to_next_prompt(vec![hello, context_report(100), prompt_ends(1, "end_turn")]);
        let (surface, told) = telling_surface(taking);

        let end = run(&gated.session, surface, hi(), test_context(CancellationToken::new())).await;
        feeder.await.expect("feeder");
        assert!(matches!(end, TurnEnd::Completed { .. }), "expected normal completion, got {end:?}");
        assert_eq!(*told.lock().unwrap(), [(1, 100)], "the deltas told when the context report was, and its tokens");
    }

    /// What the agent sent while no turn ran, its reports of its context among it, is the next turn's queue: the meter is told each
    /// changed reading in its place behind the text sent before it, and nothing of the queue ahead of it.
    #[tokio::test]
    async fn readings_reported_between_turns_reach_the_meter_in_their_place_in_the_queue_and_not_ahead_of_it() {
        let gated = gated_session().await;
        gated.session.take(agent_says(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "meanwhile" } })));
        gated.session.take(context_report(10));
        gated.session.take(context_report(20));
        let feeder = gated.reply_to_next_prompt(vec![prompt_ends(1, "end_turn")]);
        let (surface, told) = telling_surface(taking);

        let end = run(&gated.session, surface, hi(), test_context(CancellationToken::new())).await;
        feeder.await.expect("feeder");
        assert!(matches!(end, TurnEnd::Completed { .. }), "expected normal completion, got {end:?}");
        assert_eq!(*told.lock().unwrap(), [(1, 10), (1, 20)], "the readings told, each behind the deltas before it, and their tokens");
    }

    /// Runs a turn on `gated`, stopped through `cancel`, whose surface answers each context report with `then` ([`telling_surface`]),
    /// the agent's `reply` reaching it before it reads any: how it ended, and the readings its surface took.
    async fn turn_told(
        gated: &Gated,
        reply: Vec<Incoming>,
        cancel: CancellationToken,
        then: impl Fn() -> Result<(), RunError> + Send + Sync + 'static,
    ) -> (TurnEnd, Vec<(usize, u64)>) {
        let feeder = gated.reply_to_next_prompt(reply);
        let (surface, told) = telling_surface(then);
        let end = run(&gated.session, surface, hi(), test_context(cancel)).await;
        feeder.await.expect("feeder");
        let told = told.lock().unwrap().clone();
        (end, told)
    }

    /// Runs a turn on `gated` that the user stops as it tells its first reading, `reports` reaching it before it reads any: the
    /// readings its surface took.
    async fn stopped_at_the_first_of(gated: &Gated, reports: Vec<Incoming>) -> Vec<(usize, u64)> {
        let cancel = CancellationToken::new();
        let (end, told) = turn_told(gated, reports, cancel.clone(), stopping(&cancel)).await;
        assert_eq!(end, TurnEnd::Interrupted);
        told
    }

    /// Runs the next turn on `gated`, which the agent ends as prompt `id` at once: the readings its surface took.
    async fn next_turn_told(gated: &Gated, id: u64) -> Vec<(usize, u64)> {
        let (end, told) = turn_told(gated, vec![prompt_ends(id, "end_turn")], CancellationToken::new(), taking).await;
        assert!(matches!(end, TurnEnd::Completed { .. }), "expected normal completion, got {end:?}");
        told
    }

    /// The user stops a turn as it tells a report, with later ones routed to it unread and one more made while its cancelled prompt
    /// is still open: the turn marks told only the report it read, and the next turn tells every one it left, in the order the agent
    /// made them, though the cancel dropped them with the prompt.
    #[tokio::test]
    async fn reports_a_stopped_turn_left_unread_are_told_in_order_by_the_next_turn() {
        let gated = gated_session().await;
        let told = stopped_at_the_first_of(&gated, vec![context_report(10), context_report(20), context_report(30)]).await;
        assert_eq!(told, [(0, 10)], "the stopped turn told the reading it read and no other");
        gated.session.take(context_report(40));
        // The agent closes the cancelled prompt.
        gated.session.take(prompt_ends(1, "cancelled"));

        assert_eq!(next_turn_told(&gated, 2).await, [(0, 20), (0, 30), (0, 40)], "the readings the stopped turn left, in order");
    }

    /// The user stops a turn as it tells the first of the readings it owes, a later one waiting in its queue: it tells that one
    /// alone, and the next turn tells the one it owed after it and the queued one, in the order the agent made them.
    #[tokio::test]
    async fn a_turn_stopped_among_the_readings_it_owes_leaves_the_rest_and_its_queues_to_the_next_turn() {
        let gated = gated_session().await;
        let told = stopped_at_the_first_of(&gated, vec![context_report(10), context_report(20), context_report(30)]).await;
        assert_eq!(told, [(0, 10)], "the first stopped turn told the reading it read and no other");
        gated.session.take(prompt_ends(1, "cancelled"));
        gated.session.take(context_report(40));

        assert_eq!(stopped_at_the_first_of(&gated, Vec::new()).await, [(0, 20)], "the second stopped turn told the first reading it owed");
        gated.session.take(prompt_ends(2, "cancelled"));
        assert_eq!(next_turn_told(&gated, 3).await, [(0, 30), (0, 40)], "the readings the second stopped turn left, in order");
    }

    /// The surface fails to take one of the readings a turn owes: the turn ends there, the readings it took before it are not told
    /// again, and the next turn tells the one it failed at.
    #[tokio::test]
    async fn a_reading_the_surface_fails_to_take_among_those_owed_is_the_next_turns_and_those_before_it_are_not() {
        let gated = gated_session().await;
        stopped_at_the_first_of(&gated, vec![context_report(10), context_report(20), context_report(30)]).await;
        gated.session.take(prompt_ends(1, "cancelled"));

        let (end, told) = turn_told(&gated, Vec::new(), CancellationToken::new(), failing_after(1)).await;
        assert_eq!((end, told), (TurnEnd::Interrupted, vec![(0, 20)]), "the turn ends at the reading its surface failed to take");
        gated.session.take(prompt_ends(2, "cancelled"));
        assert_eq!(next_turn_told(&gated, 3).await, [(0, 30)], "the reading the surface failed to take, and not the one before it");
    }

    /// The surface fails to take a reading as it reaches the turn: the turn ends there with it unacknowledged, and the next turn
    /// tells it.
    #[tokio::test]
    async fn a_reading_the_surface_fails_to_take_as_it_arrives_is_the_next_turns() {
        let gated = gated_session().await;
        let (end, told) = turn_told(&gated, vec![context_report(100), context_report(200)], CancellationToken::new(), failing_after(1)).await;
        assert_eq!((end, told), (TurnEnd::Interrupted, vec![(0, 100)]), "the turn ends at the reading its surface failed to take");
        gated.session.take(prompt_ends(1, "cancelled"));
        assert_eq!(next_turn_told(&gated, 2).await, [(0, 200)], "the reading the surface failed to take");
    }

    /// The user stops a turn as it tells the first of the reports its queue holds; the next one, which carries a cost, it reads
    /// after the stop: its usage holds that cost, and the next turn tells that report's reading.
    #[tokio::test]
    async fn the_cost_of_a_report_a_stopped_turn_reads_after_the_stop_is_its_and_the_reading_the_next_turns() {
        let gated = gated_session().await;
        gated.session.take(context_report(10));
        gated.session.take(agent_says(json!({ "sessionUpdate": "usage_update", "used": 20, "size": 1000, "cost": { "amount": 0.5, "currency": "USD" } })));
        let feeder = gated.reply_to_next_prompt(Vec::new());
        let cancel = CancellationToken::new();
        let stop = stopping(&cancel);
        let usages = Arc::new(std::sync::Mutex::new(Vec::new()));
        let surface = Arc::new(RecordingSurface {
            deltas: Arc::default(),
            marks: Arc::default(),
            usages: usages.clone(),
            on_context_update: Arc::new(move |_: &TurnUsage| stop()),
        });
        let end = run(&gated.session, surface, hi(), test_context(cancel)).await;
        feeder.await.expect("feeder");
        assert_eq!(end, TurnEnd::Interrupted);
        let usage = usages.lock().unwrap().last().cloned().expect("the stopped turn's usage");
        assert_eq!(
            (usage.context, usage.cost),
            (Some(ContextUse { used: 10, size: 1000 }), UsdTicks::from_usd(0.5)),
            "the reading it told, and the cost it read"
        );
        gated.session.take(prompt_ends(1, "cancelled"));

        assert_eq!(next_turn_told(&gated, 2).await, [(0, 20)], "the reading the stopped turn read after the stop");
    }

    /// An update of another kind the agent sends between turns, though it carries a report's fields, is no report: it neither
    /// stands for a report the next turn owes nor reaches the meter.
    #[tokio::test]
    async fn an_update_shaped_like_a_report_neither_stands_for_an_owed_report_nor_reaches_the_meter() {
        let gated = gated_session().await;
        assert_eq!(stopped_at_the_first_of(&gated, vec![context_report(100), context_report(200)]).await, [(0, 100)]);
        gated.session.take(prompt_ends(1, "cancelled"));
        gated.session.take(agent_says(json!({
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": "meanwhile" },
            "used": 999,
            "size": 1000,
            "mixdogReportSequence": 2,
        })));

        assert_eq!(next_turn_told(&gated, 2).await, [(0, 200)], "the reading the stopped turn left, and not the update's");
    }

    #[tokio::test]
    async fn leading_blank_whitespace_does_not_mark_output_or_stream_delta_until_visible_text() {
        let _ = mixdog_rt::testing::tokens();

        let make_session = || async {
            let write_started = Arc::new(tokio::sync::Notify::new());
            let processes: Arc<dyn mixdog_core_api::domain::process::ProcessManager> = Arc::new(GatedStdinProcesses {
                active_writes: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                total_writes: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                write_started: write_started.clone(),
                drain_gate: Arc::new(tokio::sync::Notify::new()),
                delivered: Arc::new(std::sync::Mutex::new(Vec::new())),
                killed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                kill_notify: Arc::new(tokio::sync::Notify::new()),
                block_all: false,
                pass_immediately: true,
            });
            let cwd = mixdog_core_api::domain::common::AbsPath::new(std::env::current_dir().expect("cwd")).expect("abs cwd");
            let (connection, _incoming) = crate::connection::Connection::start(
                processes,
                crate::connection::Launch { program: "fake".into(), args: Vec::new(), env: Vec::new(), env_remove: Vec::new(), cwd, no_child_processes: false },
            )
            .await
            .expect("connection");
            (AgentSession::test_session_for(connection), write_started)
        };

        let blank_chunk = |text: &str| agent_says(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } }));

        // (a) Blank-only chunk followed by an eligible refusal must not mark visible output or text stream delta.
        {
            let (session, write_started) = make_session().await;
            let feed_session = session.clone();
            let feed_wait = write_started.notified_owned();
            let feeder = tokio::spawn(async move {
                feed_wait.await;
                feed_session.take(blank_chunk("  \n\t "));
                feed_session
                    .take(Incoming::Response { id: 1, result: Err(RpcError { code: -32000, message: "usage limit reached".into(), data: Value::Null }) });
            });
            let deltas = Arc::new(std::sync::Mutex::new(Vec::new()));
            let marks = Arc::new(std::sync::Mutex::new(Vec::new()));
            let surface: Arc<dyn TurnSurface> = Arc::new(RecordingSurface {
                deltas: deltas.clone(),
                marks: marks.clone(),
                usages: Arc::default(),
                on_context_update: Arc::new(|_: &TurnUsage| taking()),
            });
            let mut prog = RunProgress::default();
            prog.ask_start(1_000);
            let (progress_tx, progress_rx) = watch::channel(prog);
            let output_produced = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let mut ctx = test_context(CancellationToken::new());
            ctx.progress = Some(progress_tx);
            ctx.output_produced = Some(output_produced.clone());

            let end = run(&session, surface, Ask::Prompt(vec![json!({ "type": "text", "text": "hi" })]), ctx).await;
            feeder.await.expect("feeder");
            assert!(matches!(end, TurnEnd::Failed { .. } | TurnEnd::Refused { .. }), "expected refusal/failure, got {end:?}");
            assert!(!output_produced.load(std::sync::atomic::Ordering::SeqCst), "blank-only chunk must not mark output_produced");
            let snap = progress_rx.borrow().snapshot(2_000).expect("progress snapshot");
            assert_eq!(snap.last_visible_text_at, 0, "blank-only chunk must not stamp last_visible_text_at");
            assert!(!snap.has_first_semantic, "blank-only chunk must not set has_first_semantic");
            assert!(!marks.lock().unwrap().contains(&CallMark::Streaming), "blank-only chunk must not emit CallMark::Streaming");
            assert!(deltas.lock().unwrap().is_empty());
        }

        // (b) Blank-only chunk followed by Stop must also leave output_produced and text stream delta unset.
        {
            let (session, write_started) = make_session().await;
            let feed_session = session.clone();
            let feed_wait = write_started.notified_owned();
            let feeder = tokio::spawn(async move {
                feed_wait.await;
                feed_session.take(blank_chunk("\n   "));
                feed_session.take(agent_says(json!({ "sessionUpdate": "usage_update", "used": 100, "size": 100000 })));
            });
            let cancel = CancellationToken::new();
            let cancel_on_usage = cancel.clone();
            let deltas = Arc::new(std::sync::Mutex::new(Vec::new()));
            let marks = Arc::new(std::sync::Mutex::new(Vec::new()));
            let surface: Arc<dyn TurnSurface> = Arc::new(RecordingSurface {
                deltas: deltas.clone(),
                marks: marks.clone(),
                usages: Arc::default(),
                on_context_update: Arc::new(move |_: &TurnUsage| {
                    cancel_on_usage.cancel();
                    Ok(())
                }),
            });
            let mut prog = RunProgress::default();
            prog.ask_start(1_000);
            let (progress_tx, progress_rx) = watch::channel(prog);
            let output_produced = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let mut ctx = test_context(cancel);
            ctx.progress = Some(progress_tx);
            ctx.output_produced = Some(output_produced.clone());

            let end = run(&session, surface, Ask::Prompt(vec![json!({ "type": "text", "text": "hi" })]), ctx).await;
            feeder.await.expect("feeder");
            assert_eq!(end, TurnEnd::Interrupted);
            assert!(!output_produced.load(std::sync::atomic::Ordering::SeqCst), "blank-only chunk before Stop must not mark output_produced");
            let snap = progress_rx.borrow().snapshot(2_000).expect("progress snapshot");
            assert_eq!(snap.last_visible_text_at, 0, "blank-only chunk before Stop must not stamp last_visible_text_at");
            assert!(!snap.has_first_semantic, "blank-only chunk before Stop must not set has_first_semantic");
            assert!(!marks.lock().unwrap().contains(&CallMark::Streaming));
            assert!(deltas.lock().unwrap().is_empty());
        }

        // (c) Blank-only chunk followed by real visible text preserves leading whitespace and marks output.
        {
            let (session, write_started) = make_session().await;
            let feed_session = session.clone();
            let feed_wait = write_started.notified_owned();
            let feeder = tokio::spawn(async move {
                feed_wait.await;
                feed_session.take(blank_chunk("  \n"));
                feed_session.take(blank_chunk("hello"));
                feed_session.take(Incoming::Response { id: 1, result: Ok(json!({ "stopReason": "end_turn" })) });
            });
            let deltas = Arc::new(std::sync::Mutex::new(Vec::new()));
            let marks = Arc::new(std::sync::Mutex::new(Vec::new()));
            let surface: Arc<dyn TurnSurface> = Arc::new(RecordingSurface {
                deltas: deltas.clone(),
                marks: marks.clone(),
                usages: Arc::default(),
                on_context_update: Arc::new(|_: &TurnUsage| taking()),
            });
            let mut prog = RunProgress::default();
            prog.ask_start(1_000);
            let (progress_tx, progress_rx) = watch::channel(prog);
            let output_produced = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let mut ctx = test_context(CancellationToken::new());
            ctx.progress = Some(progress_tx);
            ctx.output_produced = Some(output_produced.clone());

            let end = run(&session, surface, Ask::Prompt(vec![json!({ "type": "text", "text": "hi" })]), ctx).await;
            feeder.await.expect("feeder");
            assert!(matches!(end, TurnEnd::Completed { .. }), "expected normal completion, got {end:?}");
            assert!(output_produced.load(std::sync::atomic::Ordering::SeqCst), "real text after blank chunk must mark output_produced");
            let snap = progress_rx.borrow().snapshot(2_000).expect("progress snapshot");
            assert!(snap.last_visible_text_at > 0, "real text must stamp last_visible_text_at");
            assert!(snap.has_first_semantic, "real text must set has_first_semantic");
            assert!(marks.lock().unwrap().contains(&CallMark::Streaming));
            assert_eq!(*deltas.lock().unwrap(), vec!["  \nhello".to_owned()]);
        }
    }

    #[tokio::test]
    async fn acp_turn_routes_prompt_flush_and_post_tool_response_activity() {
        use mixdog_agent::agent_tool::progress::{ResponseActivity, Snapshot};

        let ra = |phase, since, last| Some(ResponseActivity { phase, since, last_stream_activity_at: last });
        let thought = |s: &str| agent_says(json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": s } }));
        let probe_surface = |rx: watch::Receiver<RunProgress>, seen: Arc<std::sync::Mutex<Vec<Snapshot>>>| -> Arc<dyn TurnSurface> {
            Arc::new(RecordingSurface {
                deltas: Arc::default(),
                marks: Arc::default(),
                usages: Arc::default(),
                on_context_update: Arc::new(move |_: &TurnUsage| {
                    seen.lock().unwrap().push(rx.borrow().snapshot(1_000).expect("progress snapshot"));
                    Ok(())
                }),
            })
        };
        let take_one = |seen: &Arc<std::sync::Mutex<Vec<Snapshot>>>| {
            let mut guard = seen.lock().unwrap();
            assert_eq!(guard.len(), 1);
            guard.remove(0)
        };

        let gated = gated_session().await;
        let (tx, rx) = watch::channel(RunProgress::default());
        let seen = Arc::default();
        let feeder = gated.reply_to_next_prompt(vec![context_report(10), prompt_ends(1, "end_turn")]);
        let mut ctx = test_context(CancellationToken::new());
        ctx.progress = Some(tx);
        assert!(matches!(run(&gated.session, probe_surface(rx, Arc::clone(&seen)), hi(), ctx).await, TurnEnd::Completed { .. }));
        feeder.await.expect("feeder");
        let flushed = take_one(&seen);
        assert_eq!((flushed.stage.as_deref(), flushed.waiting_for_transport, flushed.waiting_for_first_semantic), (Some("requesting"), false, true));
        assert_eq!(flushed.response_activity, ra("waiting", 1_000, 0));

        let gated = gated_session().await;
        gated.session.take(thought("woke"));
        gated.session.take(context_report(10));
        let (tx, rx) = watch::channel(RunProgress::default());
        let seen = Arc::default();
        let mut ctx = test_context(CancellationToken::new());
        ctx.progress = Some(tx);
        assert!(matches!(run(&gated.session, probe_surface(rx, Arc::clone(&seen)), Ask::Reply, ctx).await, TurnEnd::Completed { .. }));
        let woke = take_one(&seen);
        assert_eq!((woke.stage.as_deref(), woke.model_request_started_at, woke.response_activity), (Some("streaming"), 0, ra("thinking", 1_000, 1_000)));

        let gated = gated_session().await;
        let clock = Arc::new(std::sync::atomic::AtomicI64::new(1_000));
        let (tx, rx) = watch::channel(RunProgress::default());
        let snap = |t| rx.borrow().snapshot(t).expect("progress snapshot");
        let mut ctx = timed_context(&clock);
        ctx.progress = Some(tx.clone());
        let (launched, _launched_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut reply = reply_with_plan(&gated.session, Arc::new(CloseProbeSurface::new(None, None)), &ctx, launched);
        reply.running = 0;
        reply.planning = 0;
        tx.send_modify(|p| {
            p.ask_start(1_000);
            p.stage_change("requesting", 1_000);
            p.request_written(1_000);
        });
        reply.call_card(&json!({ "toolCallId": "a1", "title": "Run", "kind": "execute", "status": "in_progress" })).await.expect("open a1");
        reply.thought("open").await.expect("open thought");
        assert_eq!((snap(1_000).stage.as_deref(), snap(1_000).response_activity), (Some("tool_running"), None));
        reply.call_card(&json!({ "toolCallId": "a1", "status": "completed" })).await.expect("close a1");
        reply.thought("  \n").await.expect("blank thought");
        assert_eq!(snap(1_000).response_activity, None);
        clock.store(2_000, std::sync::atomic::Ordering::SeqCst);
        reply.thought("resumed").await.expect("resumed thought");
        assert_eq!((snap(2_000).stage.as_deref(), snap(2_000).response_activity), (Some("tool_running"), ra("thinking", 2_000, 2_000)));
        let id = reply.open_handed("read", &json!({})).await.expect("open handed");
        reply.running = 1;
        assert_eq!(snap(2_000).response_activity, None);
        let (answer_tx, _answer_rx) = tokio::sync::oneshot::channel();
        let finished = LaunchedResult {
            row: rows::tool_result(new_item_id(), &id, "ok".into(), false, None),
            skill_bodies: Vec::new(),
            committed: None,
            reply: Some(LaunchedAnswer {
                ask: ToolAsk { name: "read".into(), arguments: json!({}), received: tokio::time::Instant::now(), answer: answer_tx },
                answer: crate::mcp::result_text("ok".into(), false),
                aborted: false,
            }),
        };
        assert!(reply.launch_ended(finished).await.expect("end handed").is_none());
        clock.store(3_000, std::sync::atomic::Ordering::SeqCst);
        reply.text("done").await.expect("resumed text");
        assert_eq!(
            (snap(3_000).stage.as_deref(), snap(3_000).model_request_started_at, snap(3_000).response_activity),
            (Some("tool_running"), 1_000, ra("streaming", 3_000, 3_000))
        );
    }

    #[test]
    fn computer_coordinate_space_follows_declared_session_model_route_and_preset() {
        use mixdog_core_api::domain::computer::CoordinateSpace;

        let gemini_only = crate::preset::ModelScope::OnlyPrefixes(vec!["gemini-".into()]);
        let non_gemini = crate::preset::ModelScope::ExceptPrefixes(vec!["gemini-".into()]);

        // Live reported current model wins over route and preset.
        assert_eq!(coordinate_space_for(Some("gemini-4-neon"), "default", &non_gemini), CoordinateSpace::Normalized1000);
        assert_eq!(coordinate_space_for(Some("claude-sonnet-4-6"), "gemini-4-neon", &gemini_only), CoordinateSpace::FramePixels);

        // Without a live current model, an explicit route model decides.
        assert_eq!(coordinate_space_for(None, "gemini-4-neon", &non_gemini), CoordinateSpace::Normalized1000);
        assert_eq!(coordinate_space_for(None, "claude-sonnet-4-6", &gemini_only), CoordinateSpace::FramePixels);

        // On the "default" route with no live model yet, a Gemini-only preset declares Normalized1000; others keep FramePixels.
        assert_eq!(coordinate_space_for(None, crate::agents::DEFAULT_MODEL, &gemini_only), CoordinateSpace::Normalized1000);
        assert_eq!(coordinate_space_for(None, crate::agents::DEFAULT_MODEL, &non_gemini), CoordinateSpace::FramePixels);
    }

    #[derive(Clone)]
    struct CloseProbeSurface {
        events: Arc<std::sync::Mutex<Vec<String>>>,
        fail_reasoning: Option<RunError>,
        fail_commit: Option<RunError>,
        closing: bool,
    }

    impl CloseProbeSurface {
        fn new(fail_reasoning: Option<RunError>, fail_commit: Option<RunError>) -> Self {
            Self { events: Arc::default(), fail_reasoning, fail_commit, closing: false }
        }

        fn events(&self) -> Vec<String> {
            self.events.lock().unwrap().clone()
        }
    }

    #[async_trait::async_trait]
    impl TurnSurface for CloseProbeSurface {
        async fn item_started(&self, _: ThreadItem) -> Result<(), RunError> {
            Ok(())
        }
        async fn delta(&self, _: ItemId, _: String) -> Result<(), RunError> {
            Ok(())
        }
        async fn text_settled(&self, _: ItemId) -> Result<(), RunError> {
            Ok(())
        }
        async fn reasoning_delta(&self, _: ItemId, _: String) -> Result<(), RunError> {
            Ok(())
        }
        async fn reasoning_completed(&self, _: ItemId, _: String) -> Result<(), RunError> {
            if !self.closing
                && let Some(err) = self.fail_reasoning.clone()
            {
                return Err(err);
            }
            Ok(())
        }
        async fn commit(&self, item: mixdog_core_session::session::ItemCommit) -> Result<(), RunError> {
            if !self.closing
                && let Some(err) = self.fail_commit.clone()
            {
                return Err(err);
            }
            let text = item.body["content"].as_str().unwrap_or_default();
            let prefix = if self.closing { "closing_commit" } else { "commit" };
            self.events.lock().unwrap().push(format!("{prefix}:{text}"));
            Ok(())
        }
        async fn commit_final(&self, item: mixdog_core_session::session::ItemCommit) -> Result<(), RunError> {
            if !self.closing
                && let Some(err) = self.fail_commit.clone()
            {
                return Err(err);
            }
            let text = item.body["content"].as_str().unwrap_or_default();
            let prefix = if self.closing { "closing_commit_final" } else { "commit_final" };
            self.events.lock().unwrap().push(format!("{prefix}:{text}"));
            Ok(())
        }
        async fn notice(&self, text: String, _: bool) -> Result<(), RunError> {
            self.events.lock().unwrap().push(format!("notice:{text}"));
            Ok(())
        }
        async fn usage(&self, _: TurnUsage) -> Result<(), RunError> {
            Ok(())
        }
        async fn draft(&self, _: Value) -> Result<(), RunError> {
            Ok(())
        }
        async fn save_header(&self, _: HeaderChange) -> Result<(), RunError> {
            Ok(())
        }
        async fn approve(&self, _: ApprovalAsk) -> ApprovalResolution {
            ApprovalResolution::Unavailable { at: 0 }
        }
        async fn stage(&self, _: &str) -> Result<(), RunError> {
            Ok(())
        }
        async fn compact_event(&self, _: crate::surface::CompactEvent) -> Result<(), RunError> {
            Ok(())
        }
        async fn call_mark(&self, _: CallMark) -> Result<(), RunError> {
            Ok(())
        }
        fn call_epoch(&self) -> u64 {
            0
        }
        fn closing(&self) -> Arc<dyn TurnSurface> {
            Arc::new(Self { closing: true, ..self.clone() })
        }
    }

    #[tokio::test]
    async fn close_error_commits_trailing_text_unmarked_instead_of_deferring() {
        let gated = gated_session().await;
        let text = agent_says(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "partial answer" } }));
        let thought = agent_says(json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "thinking" } }));
        let feeder = gated.reply_to_next_prompt(vec![text, thought, prompt_ends(1, "end_turn")]);
        let probe = CloseProbeSurface::new(Some(RunError::NotApplied), None);
        let slot = Arc::new(std::sync::Mutex::new(None));
        let mut ctx = test_context(CancellationToken::new());
        ctx.defer_final = Some(slot.clone());

        let end = run(&gated.session, Arc::new(probe.clone()), hi(), ctx).await;
        feeder.await.expect("feeder");
        assert!(matches!(end, TurnEnd::Failed { .. }), "expected close error failure, got {end:?}");
        assert!(slot.lock().unwrap().is_none(), "failed close must not leave trailing text stranded in defer_final");
        assert_eq!(probe.events(), vec!["commit:partial answer"]);
    }

    #[tokio::test]
    async fn close_cancelled_persists_trailing_text_on_closing_and_ends_interrupted() {
        let gated = gated_session().await;
        let text = agent_says(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "saved on cancel" } }));
        let feeder = gated.reply_to_next_prompt(vec![text, prompt_ends(1, "end_turn")]);
        let probe = CloseProbeSurface::new(None, Some(RunError::Cancelled));

        let end = run(&gated.session, Arc::new(probe.clone()), hi(), test_context(CancellationToken::new())).await;
        feeder.await.expect("feeder");
        assert!(matches!(end, TurnEnd::Interrupted), "cancelled close must end Interrupted, got {end:?}");
        assert_eq!(probe.events(), vec!["closing_commit:saved on cancel"]);
    }

    #[tokio::test]
    async fn max_tokens_commits_unmarked_before_stopped_early_notice() {
        let gated = gated_session().await;
        let text = agent_says(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "cut off text" } }));
        let feeder = gated.reply_to_next_prompt(vec![text, prompt_ends(1, "max_tokens")]);
        let probe = CloseProbeSurface::new(None, None);
        let slot = Arc::new(std::sync::Mutex::new(None));
        let mut ctx = test_context(CancellationToken::new());
        ctx.defer_final = Some(slot.clone());

        let end = run(&gated.session, Arc::new(probe.clone()), hi(), ctx).await;
        feeder.await.expect("feeder");
        assert!(matches!(end, TurnEnd::Completed { .. }), "expected completed cut-short turn, got {end:?}");
        assert!(slot.lock().unwrap().is_none(), "cut-short turn must not leave reply in defer_final");
        let events = probe.events();
        assert_eq!(events.len(), 2, "{events:?}");
        assert_eq!(events[0], "commit:cut off text", "cut-short reply must commit unmarked before the stopped-early notice");
        assert!(events[1].starts_with("notice:") && events[1].contains("stopped early"), "{events:?}");
    }

    #[tokio::test]
    async fn next_request_due_waits_for_first_live_usage_after_rollover() {
        let gated = gated_session().await;
        let surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, None));
        let (launched, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut ctx = test_context(CancellationToken::new());
        ctx.mid_turn_compaction =
            Some(MidTurnCompaction { trigger: Arc::new(Some), after_rollover: true, left_behind: Arc::new(std::sync::atomic::AtomicBool::new(false)) });

        let mut reply = Reply {
            session: &gated.session,
            surface,
            context: &ctx,
            replying: false,
            cwd: String::new(),
            epoch: 0,
            text: None,
            blank: String::new(),
            reasoning: None,
            calls: HashMap::new(),
            order: Vec::new(),
            late: 0,
            last_text: String::new(),
            standalone_text_pending: false,
            text_attached_to_call: false,
            marked: None,
            model_time: ModelTime::starting(0),
            handed: 0,
            running: 0,
            planning: 0,
            launches: Vec::new(),
            launched,
            stop: CancellationToken::new(),
            release: CancellationToken::new(),
            shown: HashSet::new(),
            reports: HashSet::new(),
            listed: None,
            tools_digest: None,
            said: String::new(),
            differ: LineDiffer::new(),
            seen_context: Some((1, ContextUse { used: 255_999, size: 256_000 })),
            window: Some(256_000),
            occupancy: Some(255_999),
            step_usage: StepUsage::Idle,
            appended: 0,
            batch_inline_chars: 0,
            mid_turn_compact: None,
            saw_live_usage: false,
            mid_turn_disabled: false,
            withheld_tool_results: Vec::new(),
            cost: None,
            held: None,
            draft: Draft::default(),
            pending_user_input_tasks: Vec::new(),
            turn_end: CancellationToken::new(),
        };

        // Pre-live (backlog/owed) occupancy after a rollover must NOT trigger mid-turn compaction before first live usage.
        reply.next_request_due(500);
        assert!(reply.mid_turn_compact.is_none(), "next_request_due must wait for saw_live_usage after rollover");

        // Once a live usage_update below the trigger arrives, a tool answer whose next request crosses the configured
        // trigger (256,000) triggers compaction without an extra reserve buffer.
        reply.context_reported(&Value::Null, Some((2, ContextUse { used: 243_500, size: 256_000 })), true).await.expect("context_reported");
        assert!(reply.saw_live_usage && !reply.mid_turn_disabled);
        reply.next_request_due(500);
        assert!(reply.mid_turn_compact.is_none(), "244,000 must stay below the configured 256,000 trigger");

        reply.context_reported(&Value::Null, Some((3, ContextUse { used: 255_800, size: 256_000 })), true).await.expect("context_reported");
        reply.next_request_due(500);
        assert!(matches!(
            reply.mid_turn_compact,
            Some(MidTurnCompact::Trigger { due, effective_window: 256_000 }) if due.trigger == 256_000 && due.used == 256_300
        ));
    }

    #[tokio::test]
    async fn agent_edit_card_resets_compaction_guard_while_read_and_failed_edit_do_not() {
        let gated = gated_session().await;
        let surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, None));
        let (launched, _rx) = tokio::sync::mpsc::unbounded_channel();
        let ctx = test_context(CancellationToken::new());
        ctx.compaction_guard.record_compaction();
        ctx.compaction_guard.record_compaction();
        assert_eq!(ctx.compaction_guard.consecutive_no_progress(), 2);

        let mut reply = Reply {
            session: &gated.session,
            surface,
            context: &ctx,
            replying: false,
            cwd: String::new(),
            epoch: 0,
            text: None,
            blank: String::new(),
            reasoning: None,
            calls: HashMap::new(),
            order: Vec::new(),
            late: 0,
            last_text: String::new(),
            standalone_text_pending: false,
            text_attached_to_call: false,
            marked: None,
            model_time: ModelTime::starting(0),
            handed: 0,
            running: 0,
            planning: 0,
            launches: Vec::new(),
            launched,
            stop: CancellationToken::new(),
            release: CancellationToken::new(),
            shown: HashSet::new(),
            reports: HashSet::new(),
            listed: None,
            tools_digest: None,
            said: String::new(),
            differ: LineDiffer::new(),
            seen_context: None,
            window: None,
            occupancy: None,
            step_usage: StepUsage::Idle,
            appended: 0,
            batch_inline_chars: 0,
            mid_turn_compact: None,
            saw_live_usage: false,
            mid_turn_disabled: false,
            withheld_tool_results: Vec::new(),
            cost: None,
            held: None,
            draft: Draft::default(),
            pending_user_input_tasks: Vec::new(),
            turn_end: CancellationToken::new(),
        };

        // Read card must not reset the guard.
        reply.call_card(&json!({ "toolCallId": "r1", "title": "Read a.txt", "kind": "read", "status": "completed" })).await.expect("read card");
        assert_eq!(ctx.compaction_guard.consecutive_no_progress(), 2);

        // Failed edit card must not reset the guard.
        reply.call_card(&json!({ "toolCallId": "e1", "title": "Edit a.txt", "kind": "edit", "status": "failed" })).await.expect("failed edit card");
        assert_eq!(ctx.compaction_guard.consecutive_no_progress(), 2);

        // Dry-run edit card must not reset the guard even if it succeeds.
        reply
            .call_card(&json!({ "toolCallId": "e-dry", "title": "Patch a.txt", "kind": "edit", "status": "completed", "rawInput": { "dry_run": true } }))
            .await
            .expect("dry-run edit card");
        assert_eq!(ctx.compaction_guard.consecutive_no_progress(), 2);

        // Succeeded edit card resets the consecutive no-progress streak.
        reply.call_card(&json!({ "toolCallId": "e2", "title": "Edit a.txt", "kind": "edit", "status": "completed" })).await.expect("succeeded edit card");
        assert_eq!(ctx.compaction_guard.consecutive_no_progress(), 0);
    }

    /// Defect caught (item b): a later `tool_call_update` that adds a committed diff to an already-closed
    /// call stored the updated result without crediting `CompactionGuard`; it must credit progress once.
    #[tokio::test]
    async fn acp_closed_call_update_with_new_diff_credits_compaction_guard_once() {
        let gated = gated_session().await;
        let surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, None));
        let (launched, _rx) = tokio::sync::mpsc::unbounded_channel();
        let ctx = test_context(CancellationToken::new());
        ctx.compaction_guard.record_compaction();
        ctx.compaction_guard.record_compaction();
        assert_eq!(ctx.compaction_guard.consecutive_no_progress(), 2);

        let mut reply = Reply {
            session: &gated.session,
            surface,
            context: &ctx,
            replying: false,
            cwd: String::new(),
            epoch: 0,
            text: None,
            blank: String::new(),
            reasoning: None,
            calls: HashMap::new(),
            order: Vec::new(),
            late: 0,
            last_text: String::new(),
            standalone_text_pending: false,
            text_attached_to_call: false,
            marked: None,
            model_time: ModelTime::starting(0),
            handed: 0,
            running: 0,
            planning: 0,
            launches: Vec::new(),
            launched,
            stop: CancellationToken::new(),
            release: CancellationToken::new(),
            shown: HashSet::new(),
            reports: HashSet::new(),
            listed: None,
            tools_digest: None,
            said: String::new(),
            differ: LineDiffer::new(),
            seen_context: None,
            window: None,
            occupancy: None,
            step_usage: StepUsage::Idle,
            appended: 0,
            batch_inline_chars: 0,
            mid_turn_compact: None,
            saw_live_usage: false,
            mid_turn_disabled: false,
            withheld_tool_results: Vec::new(),
            cost: None,
            held: None,
            draft: Draft::default(),
            pending_user_input_tasks: Vec::new(),
            turn_end: CancellationToken::new(),
        };

        // Non-edit call closes with no diff yet: does not reset the guard.
        reply.call_card(&json!({ "toolCallId": "u1", "title": "Apply change", "kind": "other", "status": "completed" })).await.expect("initial closed call");
        assert_eq!(ctx.compaction_guard.consecutive_no_progress(), 2);

        // Later update adds a committed diff to the already-closed call: resets the guard.
        reply
            .call_card(&json!({
                "toolCallId": "u1",
                "status": "completed",
                "content": [{ "type": "diff", "path": "a.txt", "oldText": "old\n", "newText": "new\n" }],
            }))
            .await
            .expect("late diff update");
        assert_eq!(ctx.compaction_guard.consecutive_no_progress(), 0, "newly reported committed diff on closed call must reset the guard");

        // Subsequent update to the same call must not credit progress a second time.
        ctx.compaction_guard.record_compaction();
        ctx.compaction_guard.record_compaction();
        reply
            .call_card(&json!({
                "toolCallId": "u1",
                "status": "completed",
                "rawOutput": "updated note",
                "content": [{ "type": "diff", "path": "a.txt", "oldText": "old\n", "newText": "new\n" }],
            }))
            .await
            .expect("second update to already-credited call");
        assert_eq!(ctx.compaction_guard.consecutive_no_progress(), 2, "an already-credited call must not reset the guard again");

        // Failed or dry-run closed calls receiving a later diff update must not reset the guard.
        reply.call_card(&json!({ "toolCallId": "u-fail", "title": "Failed", "kind": "other", "status": "failed" })).await.expect("failed call");
        reply
            .call_card(&json!({
                "toolCallId": "u-fail",
                "status": "failed",
                "content": [{ "type": "diff", "path": "b.txt", "oldText": "a\n", "newText": "b\n" }],
            }))
            .await
            .expect("failed call diff update");
        reply
            .call_card(&json!({
                "toolCallId": "u-dry",
                "title": "Dry run",
                "kind": "other",
                "status": "completed",
                "rawInput": { "dry_run": true },
            }))
            .await
            .expect("dry run call");
        reply
            .call_card(&json!({
                "toolCallId": "u-dry",
                "status": "completed",
                "content": [{ "type": "diff", "path": "c.txt", "oldText": "a\n", "newText": "b\n" }],
            }))
            .await
            .expect("dry run diff update");
        assert_eq!(ctx.compaction_guard.consecutive_no_progress(), 2, "failed and dry-run diff updates must not reset the guard");
    }

    /// Defect caught (item a): an earlier turn's background call finishing right after the assistant
    /// delivered standalone text committed a synthetic bookkeeping assistant row that cleared
    /// `standalone_text_pending`, so an immediate rollover missed the standalone answer.
    #[tokio::test]
    async fn acp_late_background_result_preserves_standalone_answer_credit_on_rollover() {
        let gated = gated_session().await;

        // Turn 1 leaves a non-edit read call open in the background.
        let turn1_surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, None));
        let turn1_ctx = test_context(CancellationToken::new());
        let feeder1 = gated.reply_to_next_prompt(vec![
            agent_says(json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "bg-read",
                "title": "Read slow.txt",
                "kind": "read",
                "status": "in_progress",
            })),
            prompt_ends(1, "end_turn"),
        ]);
        let end1 = run(&gated.session, turn1_surface, hi(), turn1_ctx).await;
        feeder1.await.expect("feeder1");
        assert!(matches!(end1, TurnEnd::Completed { .. }), "{end1:?}");
        assert!(gated.session.has_open_background_calls(), "turn 1 must leave bg-read open in background");

        // Turn 2 streams a standalone answer, then bg-read finishes (`late_result`), then mid-turn
        // compaction rolls over immediately.
        let turn2_surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, None));
        let mut turn2_ctx = test_context(CancellationToken::new());
        turn2_ctx.compaction_guard.record_compaction();
        turn2_ctx.compaction_guard.record_compaction();
        turn2_ctx.mid_turn_compaction = Some(MidTurnCompaction {
            trigger: Arc::new(|_| Some(500)),
            after_rollover: false,
            left_behind: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        });
        let guard = turn2_ctx.compaction_guard.clone();
        let feeder2 = gated.reply_to_next_prompt(vec![
            context_report(900),
            agent_says(json!({
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "Here is the standalone answer before rollover." },
            })),
            agent_says(json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "bg-read",
                "status": "completed",
            })),
            prompt_ends(2, "cancelled"),
        ]);
        let end2 = run(&gated.session, turn2_surface, hi(), turn2_ctx).await;
        feeder2.await.expect("feeder2");
        assert!(matches!(end2, TurnEnd::CompactNeeded { .. }), "expected mid-turn rollover, got {end2:?}");
        assert_eq!(guard.consecutive_no_progress(), 0, "late_result bookkeeping row must not erase pending standalone answer credit");
    }

    /// Defect caught: ACP trailing standalone text committed on a mid-turn compaction rollover
    /// bypassed `TurnEnd::Completed` and failed to reset `CompactionGuard`, while preambles,
    /// reasoning, and refusals must not reset it.
    #[tokio::test]
    async fn acp_trailing_standalone_text_committed_on_rollover_resets_compaction_guard() {
        // Part 1: Tool-call preamble, reasoning, and safety refusal do not reset the guard.
        {
            let gated = gated_session().await;
            let surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, None));
            let ctx = test_context(CancellationToken::new());
            ctx.compaction_guard.record_compaction();
            ctx.compaction_guard.record_compaction();
            let guard = ctx.compaction_guard.clone();
            let feeder = gated.reply_to_next_prompt(vec![
                agent_says(json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "thinking..." } })),
                agent_says(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Checking files..." } })),
                agent_says(json!({ "sessionUpdate": "tool_call", "toolCallId": "r1", "title": "Read a.txt", "kind": "read", "status": "completed" })),
                agent_says(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "I cannot comply." } })),
                prompt_ends(1, "refusal"),
            ]);
            let end = run(&gated.session, surface, hi(), ctx).await;
            feeder.await.expect("feeder");
            assert!(matches!(end, TurnEnd::Completed { stop_reason: Some(ref r), .. } if r == "refusal"), "{end:?}");
            assert_eq!(guard.consecutive_no_progress(), 2, "reasoning, tool preamble, and refusal must not reset the guard");
        }

        // Part 1b: Text followed by a thought and then a tool call (with silent end_turn or max_tokens) is
        // still a tool-call preamble and must NOT reset the guard, whereas text followed by a thought with no
        // subsequent tool call DOES count as a standalone answer.
        {
            for stop in ["end_turn", "max_tokens"] {
                let gated = gated_session().await;
                let surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, None));
                let ctx = test_context(CancellationToken::new());
                ctx.compaction_guard.record_compaction();
                ctx.compaction_guard.record_compaction();
                let guard = ctx.compaction_guard.clone();
                let feeder = gated.reply_to_next_prompt(vec![
                    agent_says(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Let me inspect that..." } })),
                    agent_says(json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "planning tool call" } })),
                    agent_says(json!({ "sessionUpdate": "tool_call", "toolCallId": "r2", "title": "Read b.txt", "kind": "read", "status": "completed" })),
                    prompt_ends(1, stop),
                ]);
                let end = run(&gated.session, surface, hi(), ctx).await;
                feeder.await.expect("feeder");
                assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
                assert_eq!(guard.consecutive_no_progress(), 2, "text -> thought -> tool_call -> {stop} must not reset the guard");
            }

            let gated = gated_session().await;
            let surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, None));
            let ctx = test_context(CancellationToken::new());
            ctx.compaction_guard.record_compaction();
            ctx.compaction_guard.record_compaction();
            let guard = ctx.compaction_guard.clone();
            let feeder = gated.reply_to_next_prompt(vec![
                agent_says(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Here is the final answer." } })),
                agent_says(json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "double checking" } })),
                prompt_ends(1, "end_turn"),
            ]);
            let end = run(&gated.session, surface, hi(), ctx).await;
            feeder.await.expect("feeder");
            assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
            assert_eq!(guard.consecutive_no_progress(), 0, "standalone text followed only by thought before end_turn must reset the guard");
        }

        // Part 2: Trailing standalone text committed when mid-turn compaction cancels the segment resets the guard.
        {
            let gated = gated_session().await;
            let surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, None));
            let mut ctx = test_context(CancellationToken::new());
            ctx.compaction_guard.record_compaction();
            ctx.compaction_guard.record_compaction();
            ctx.mid_turn_compaction = Some(MidTurnCompaction {
                trigger: Arc::new(|_| Some(500)),
                after_rollover: false,
                left_behind: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            });
            let guard = ctx.compaction_guard.clone();
            let feeder = gated.reply_to_next_prompt(vec![
                agent_says(json!({
                    "sessionUpdate": "tool_call",
                    "toolCallId": "r1",
                    "title": "Read a.txt",
                    "kind": "read",
                    "status": "in_progress",
                })),
                context_report(900),
                agent_says(json!({
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": "Standalone progress update delivered before rollover." },
                })),
                agent_says(json!({
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "r1",
                    "status": "completed",
                })),
                prompt_ends(1, "cancelled"),
            ]);
            let end = run(&gated.session, surface, hi(), ctx).await;
            feeder.await.expect("feeder");
            assert!(matches!(end, TurnEnd::CompactNeeded { .. }), "expected mid-turn rollover, got {end:?}");
            assert_eq!(guard.consecutive_no_progress(), 0, "trailing standalone text committed on rollover must reset the guard");
        }
    }

    #[tokio::test]
    async fn delayed_usage_update_preserves_unreflected_appended_and_triggers_at_configured_limit() {
        let gated = gated_session().await;
        let surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, None));
        let (launched, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut ctx = test_context(CancellationToken::new());
        ctx.mid_turn_compaction =
            Some(MidTurnCompaction { trigger: Arc::new(Some), after_rollover: false, left_behind: Arc::new(std::sync::atomic::AtomicBool::new(false)) });
        let mut reply = Reply {
            session: &gated.session,
            surface,
            context: &ctx,
            replying: false,
            cwd: String::new(),
            epoch: 0,
            text: None,
            blank: String::new(),
            reasoning: None,
            calls: HashMap::new(),
            order: Vec::new(),
            late: 0,
            last_text: String::new(),
            standalone_text_pending: false,
            text_attached_to_call: false,
            marked: None,
            model_time: ModelTime::starting(0),
            handed: 0,
            running: 0,
            planning: 0,
            launches: Vec::new(),
            launched,
            stop: CancellationToken::new(),
            release: CancellationToken::new(),
            shown: HashSet::new(),
            reports: HashSet::new(),
            listed: None,
            tools_digest: None,
            said: String::new(),
            differ: LineDiffer::new(),
            seen_context: Some((1, ContextUse { used: 242_000, size: 256_000 })),
            window: Some(256_000),
            occupancy: Some(242_000),
            step_usage: StepUsage::Idle,
            appended: 0,
            batch_inline_chars: 0,
            mid_turn_compact: None,
            saw_live_usage: true,
            mid_turn_disabled: false,
            withheld_tool_results: Vec::new(),
            cost: None,
            held: None,
            draft: Draft::default(),
            pending_user_input_tasks: Vec::new(),
            turn_end: CancellationToken::new(),
        };

        // Natural event sequence from `StepUsage::Idle, appended: 0`: model starts a new step, two answers of the
        // current batch (9,400 tokens, 90,000 inline chars) are handed while a third call is still in flight
        // (`running = 1`), and then the delayed usage_update for that step arrives (+2,174). Must clear the step
        // marker, preserve all 9,400 unreflected current-batch tokens, and keep batch_inline_chars.
        reply.thought("inspecting").await.expect("thought");
        assert_eq!(reply.step_usage, StepUsage::Awaiting { sealed: 0, tools_handed: false });
        reply.running = 1;
        reply.appended = 9_400;
        reply.batch_inline_chars = 90_000;
        reply.note_tool_handed();
        reply.context_reported(&Value::Null, Some((2, ContextUse { used: 244_174, size: 256_000 })), true).await.expect("context_reported");
        reply.running = 0;
        assert_eq!(reply.step_usage, StepUsage::Idle);
        assert_eq!(reply.appended, 9_400);
        assert_eq!(reply.batch_inline_chars, 90_000);
        assert!(reply.mid_turn_compact.is_none());

        // Subsequent tool answer completes the batch and pushes next (244,174 + 9,400 + 5,200 = 258,774) past trigger (256,000).
        reply.next_request_due(5_200);
        assert!(matches!(
            reply.mid_turn_compact,
            Some(MidTurnCompact::Trigger { due, effective_window: 256_000 }) if due.trigger == 256_000 && due.used == 244_174 + 9_400 + 5_200
        ));

        // Delayed usage_update strictly below trigger (252,197) arriving right after a quiet batch whose answers
        // (11,000) push projected occupancy past 256,000 clears the step marker set by the round's model output,
        // preserves current-batch appended (11,000), triggers immediately, and resets batch_inline_chars once quiet.
        reply.mid_turn_compact = None;
        reply.occupancy = Some(250_000);
        reply.step_usage = StepUsage::Idle;
        reply.appended = 0;
        reply.thought("next round").await.expect("thought");
        assert_eq!(reply.step_usage, StepUsage::Awaiting { sealed: 0, tools_handed: false });
        reply.appended = 11_000;
        reply.note_tool_handed();
        reply.context_reported(&Value::Null, Some((3, ContextUse { used: 252_197, size: 256_000 })), true).await.expect("context_reported");
        assert_eq!(reply.step_usage, StepUsage::Idle);
        assert_eq!(reply.appended, 11_000);
        assert_eq!(reply.batch_inline_chars, 0);
        assert!(matches!(
            reply.mid_turn_compact,
            Some(MidTurnCompact::Trigger { due, effective_window: 256_000 }) if due.used == 252_197 + 11_000
        ));

        // Defect caught: while `Cancelling` with a withheld tool result, a delayed usage_update below 256,000 whose
        // `used + withheld >= 256,000` must keep `Cancelling` (not withdraw into `Withdrawn`), whereas a real
        // self-compaction drop (`used + withheld < 256,000`) withdraws cleanly.
        reply.occupancy = Some(252_000);
        reply.step_usage = StepUsage::Awaiting { sealed: 0, tools_handed: true };
        reply.appended = 0;
        reply.withheld_tool_results =
            vec![WithheldToolResult { tool_name: "read".into(), is_error: false, content: vec![json!({ "type": "text", "text": "x".repeat(15_000) })] }];
        reply.mid_turn_compact = Some(MidTurnCompact::Cancelling { due: crate::runs::Due { used: 257_000, trigger: 256_000 }, effective_window: 256_000 });
        reply.context_reported(&Value::Null, Some((4, ContextUse { used: 253_000, size: 256_000 })), true).await.expect("context_reported");
        assert!(
            matches!(reply.mid_turn_compact, Some(MidTurnCompact::Cancelling { .. })),
            "delayed usage_update must not withdraw Cancelling while withheld tokens cross trigger: {:?}",
            reply.mid_turn_compact
        );
        reply.context_reported(&Value::Null, Some((5, ContextUse { used: 40_000, size: 256_000 })), true).await.expect("context_reported");
        assert!(
            matches!(reply.mid_turn_compact, Some(MidTurnCompact::Withdrawn)),
            "real self-compaction below trigger must withdraw Cancelling: {:?}",
            reply.mid_turn_compact
        );
    }

    /// Defect caught:
    /// 1. Starting from a natural fresh segment (`occupancy: None, saw_live_usage: false`), a delayed `usage_update`
    ///    after tools previously set `usage_received_this_step = true`, causing every subsequent delayed round to drop
    ///    its current-batch `appended` tokens to 0.
    /// 2. Direct tool rounds with no `thought`/`text` and skipped `usage_update`s previously left prior batches in
    ///    `appended` when `sealed` was already `Some`, triggering premature compaction once a later reading arrived.
    /// 3. A `first_live` reading arriving between parallel tool completions (and abandoned tool calls whose receiver
    ///    dropped) must preserve the delivered sibling's tokens and never record tokens for abandoned answers.
    #[tokio::test]
    async fn delayed_rounds_skipped_reports_and_parallel_first_live_accounting() {
        let gated = gated_session().await;
        let surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, None));
        let (launched, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut ctx = test_context(CancellationToken::new());
        ctx.mid_turn_compaction =
            Some(MidTurnCompaction { trigger: Arc::new(Some), after_rollover: false, left_behind: Arc::new(std::sync::atomic::AtomicBool::new(false)) });
        let make_reply = || Reply {
            session: &gated.session,
            surface: surface.clone(),
            context: &ctx,
            replying: false,
            cwd: String::new(),
            epoch: 0,
            text: None,
            blank: String::new(),
            reasoning: None,
            calls: HashMap::new(),
            order: Vec::new(),
            late: 0,
            last_text: String::new(),
            standalone_text_pending: false,
            text_attached_to_call: false,
            marked: None,
            model_time: ModelTime::starting(0),
            handed: 0,
            running: 0,
            planning: 0,
            launches: Vec::new(),
            launched: launched.clone(),
            stop: CancellationToken::new(),
            release: CancellationToken::new(),
            shown: HashSet::new(),
            reports: HashSet::new(),
            listed: None,
            tools_digest: None,
            said: String::new(),
            differ: LineDiffer::new(),
            seen_context: None,
            window: None,
            occupancy: None,
            step_usage: StepUsage::Idle,
            appended: 0,
            batch_inline_chars: 0,
            mid_turn_compact: None,
            saw_live_usage: false,
            mid_turn_disabled: false,
            withheld_tool_results: Vec::new(),
            cost: None,
            held: None,
            draft: Draft::default(),
            pending_user_input_tasks: Vec::new(),
            turn_end: CancellationToken::new(),
        };

        // 1. Fresh segment (`occupancy: None, saw_live_usage: false`), 3 delayed-after-tools rounds.
        let mut reply = make_reply();
        // Round 1: thought -> tool finishes (quiet, occupancy still None) -> delayed first_live arrives.
        reply.thought("round 1").await.expect("thought r1");
        reply.running = 1;
        let (tx1, _rx1) = tokio::sync::oneshot::channel();
        let ans1 = crate::mcp::result_text("a".repeat(9_000), false);
        let expected_r1 = reply.answer_tokens(&ans1);
        let fin1 = LaunchedResult {
            row: rows::tool_result(new_item_id(), "c1", "a".repeat(9_000), false, None),
            skill_bodies: Vec::new(),
            committed: None,
            reply: Some(LaunchedAnswer {
                ask: ToolAsk { name: "grep".into(), arguments: json!({}), received: tokio::time::Instant::now(), answer: tx1 },
                answer: ans1,
                aborted: false,
            }),
        };
        assert!(reply.launch_ended(fin1).await.expect("r1").is_none());
        reply.context_reported(&Value::Null, Some((1, ContextUse { used: 50_000, size: 256_000 })), true).await.expect("u1");
        assert_eq!(reply.pending_appended(), expected_r1, "round 1 delayed first_live must preserve round-1 tool batch");
        assert_eq!(reply.step_usage, StepUsage::Idle);

        // Round 2 & Round 3: delayed usage after each quiet batch must preserve the latest batch's tokens.
        for (round, used, chars) in [(2u64, 58_000u64, 12_000usize), (3u64, 64_000u64, 15_000usize)] {
            reply.thought(&format!("round {round}")).await.expect("thought");
            reply.running = 1;
            let (tx, _rx) = tokio::sync::oneshot::channel();
            let body = "b".repeat(chars);
            let answer = crate::mcp::result_text(body.clone(), false);
            let expected = reply.answer_tokens(&answer);
            let fin = LaunchedResult {
                row: rows::tool_result(new_item_id(), &format!("c{round}"), body, false, None),
                skill_bodies: Vec::new(),
                committed: None,
                reply: Some(LaunchedAnswer {
                    ask: ToolAsk { name: "grep".into(), arguments: json!({}), received: tokio::time::Instant::now(), answer: tx },
                    answer,
                    aborted: false,
                }),
            };
            assert!(reply.launch_ended(fin).await.expect("launch_ended").is_none());
            reply.context_reported(&Value::Null, Some((round, ContextUse { used, size: 256_000 })), true).await.expect("context_reported");
            assert_eq!(reply.pending_appended(), expected, "round {round} delayed reading must preserve current batch");
            assert_eq!(reply.step_usage, StepUsage::Idle);
        }

        // 2. Direct tool rounds with NO thought/text and skipped usage reports (A -> B -> C -> usage 252k).
        let mut reply = make_reply();
        reply.occupancy = Some(237_000);
        reply.seen_context = Some((1, ContextUse { used: 237_000, size: 256_000 }));
        reply.window = Some(256_000);
        reply.saw_live_usage = true;
        // Round A (direct tool start seals, returns ~3-4k, no usage report)
        reply.seal_appended();
        reply.running = 1;
        let (tx_a, _rx_a) = tokio::sync::oneshot::channel();
        let body_a = "alpha ".repeat(2_000);
        let ans_a = crate::mcp::result_text(body_a.clone(), false);
        assert!(
            reply
                .launch_ended(LaunchedResult {
                    row: rows::tool_result(new_item_id(), "ca", body_a, false, None),
                    skill_bodies: Vec::new(),
                    committed: None,
                    reply: Some(LaunchedAnswer {
                        ask: ToolAsk { name: "grep".into(), arguments: json!({}), received: tokio::time::Instant::now(), answer: tx_a },
                        answer: ans_a,
                        aborted: false,
                    }),
                })
                .await
                .expect("A")
                .is_none()
        );
        // Round B (direct tool start while quiet seals A into sealed, returns ~5-7k, no usage report)
        reply.seal_appended();
        assert_eq!(reply.appended, 0);
        reply.running = 1;
        let (tx_b, _rx_b) = tokio::sync::oneshot::channel();
        let body_b = "beta ".repeat(4_000);
        let ans_b = crate::mcp::result_text(body_b.clone(), false);
        assert!(
            reply
                .launch_ended(LaunchedResult {
                    row: rows::tool_result(new_item_id(), "cb", body_b, false, None),
                    skill_bodies: Vec::new(),
                    committed: None,
                    reply: Some(LaunchedAnswer {
                        ask: ToolAsk { name: "grep".into(), arguments: json!({}), received: tokio::time::Instant::now(), answer: tx_b },
                        answer: ans_b,
                        aborted: false,
                    }),
                })
                .await
                .expect("B")
                .is_none()
        );
        // Round C (direct tool start while quiet seals B into sealed; usage 252k reflects A and B)
        reply.seal_appended();
        reply.running = 1;
        reply.context_reported(&Value::Null, Some((2, ContextUse { used: 252_000, size: 256_000 })), true).await.expect("C usage");
        assert_eq!(reply.pending_appended(), 0, "skipped-report direct rounds must not leak prior batch into appended");
        assert!(reply.mid_turn_compact.is_none(), "252,000 must not prematurely trigger compaction");

        // 3. First live usage arriving between two parallel tool completions preserves sibling #1 and withholds #2.
        let mut reply = make_reply();
        reply.seal_appended();
        reply.running = 2;
        let (tx_p1, _rx_p1) = tokio::sync::oneshot::channel();
        let ans_p1 = crate::mcp::result_text("p".repeat(12_000), false);
        let p1_tokens = reply.answer_tokens(&ans_p1);
        assert!(
            reply
                .launch_ended(LaunchedResult {
                    row: rows::tool_result(new_item_id(), "p1", "p".repeat(12_000), false, None),
                    skill_bodies: Vec::new(),
                    committed: None,
                    reply: Some(LaunchedAnswer {
                        ask: ToolAsk { name: "read".into(), arguments: json!({}), received: tokio::time::Instant::now(), answer: tx_p1 },
                        answer: ans_p1,
                        aborted: false,
                    }),
                })
                .await
                .expect("p1")
                .is_none()
        );
        assert_eq!(reply.appended, p1_tokens, "parallel sibling returned before first_live must be tracked");
        // First live usage (251k) arrives while sibling #2 is still running (`running == 1`).
        reply.context_reported(&Value::Null, Some((1, ContextUse { used: 251_000, size: 256_000 })), true).await.expect("first_live");
        assert_eq!(reply.pending_appended(), p1_tokens, "first_live during parallel batch must preserve sibling #1");
        // Sibling #2 finishes with ~2k tokens (6,000 chars): 251k + ~4k + ~2k >= 256k -> must withhold!
        let (tx_p2, _rx_p2) = tokio::sync::oneshot::channel();
        let ans_p2 = crate::mcp::result_text("q".repeat(6_000), false);
        let withheld = reply
            .launch_ended(LaunchedResult {
                row: rows::tool_result(new_item_id(), "p2", "q".repeat(6_000), false, None),
                skill_bodies: Vec::new(),
                committed: None,
                reply: Some(LaunchedAnswer {
                    ask: ToolAsk { name: "read".into(), arguments: json!({}), received: tokio::time::Instant::now(), answer: tx_p2 },
                    answer: ans_p2,
                    aborted: false,
                }),
            })
            .await
            .expect("p2");
        assert!(withheld.is_some(), "sibling #2 crossing 256,000 with preserved sibling #1 must be withheld");
        assert!(matches!(reply.mid_turn_compact, Some(MidTurnCompact::Trigger { due, .. }) if due.used >= 256_000));

        // 4. Abandoned call (receiver dropped before send) must not add phantom appended tokens or batch_inline_chars.
        let mut reply = make_reply();
        reply.occupancy = Some(100_000);
        reply.saw_live_usage = true;
        reply.running = 1;
        let (tx_drop, rx_drop) = tokio::sync::oneshot::channel();
        drop(rx_drop);
        assert!(
            reply
                .launch_ended(LaunchedResult {
                    row: rows::tool_result(new_item_id(), "drop", "d".repeat(6_000), false, None),
                    skill_bodies: Vec::new(),
                    committed: None,
                    reply: Some(LaunchedAnswer {
                        ask: ToolAsk { name: "grep".into(), arguments: json!({}), received: tokio::time::Instant::now(), answer: tx_drop },
                        answer: crate::mcp::result_text("d".repeat(6_000), false),
                        aborted: false,
                    }),
                })
                .await
                .expect("abandoned")
                .is_none()
        );
        assert_eq!(reply.appended, 0, "abandoned call must not add phantom appended tokens");
        assert_eq!(reply.batch_inline_chars, 0, "abandoned call must not add phantom batch_inline_chars");
    }

    /// Defect caught: repeated overestimated tool batches previously leaked `(estimated - actual_jump)` into `appended`
    /// every round and triggered mid-turn compaction far below the configured 256,000 context limit.
    #[tokio::test]
    async fn overestimated_tool_rounds_do_not_ratchet_ghost_appended_tokens() {
        let gated = gated_session().await;
        let surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, None));
        let (launched, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut ctx = test_context(CancellationToken::new());
        ctx.mid_turn_compaction =
            Some(MidTurnCompaction { trigger: Arc::new(Some), after_rollover: false, left_behind: Arc::new(std::sync::atomic::AtomicBool::new(false)) });
        let mut reply = Reply {
            session: &gated.session,
            surface,
            context: &ctx,
            replying: false,
            cwd: String::new(),
            epoch: 0,
            text: None,
            blank: String::new(),
            reasoning: None,
            calls: HashMap::new(),
            order: Vec::new(),
            late: 0,
            last_text: String::new(),
            standalone_text_pending: false,
            text_attached_to_call: false,
            marked: None,
            model_time: ModelTime::starting(0),
            handed: 0,
            running: 0,
            planning: 0,
            launches: Vec::new(),
            launched,
            stop: CancellationToken::new(),
            release: CancellationToken::new(),
            shown: HashSet::new(),
            reports: HashSet::new(),
            listed: None,
            tools_digest: None,
            said: String::new(),
            differ: LineDiffer::new(),
            seen_context: Some((1, ContextUse { used: 30_000, size: 256_000 })),
            window: Some(256_000),
            occupancy: Some(30_000),
            step_usage: StepUsage::Idle,
            appended: 0,
            batch_inline_chars: 0,
            mid_turn_compact: None,
            saw_live_usage: true,
            mid_turn_disabled: false,
            withheld_tool_results: Vec::new(),
            cost: None,
            held: None,
            draft: Draft::default(),
            pending_user_input_tasks: Vec::new(),
            turn_end: CancellationToken::new(),
        };

        // Simulate 18 rounds where each tool batch is overestimated at 12,000 tokens while the agent's real usage
        // grows by only 10,000 tokens per round (total real usage 30,000 -> 210,000; old code leaked +36,000 ghost tokens).
        let mut used = 30_000u64;
        for round in 1..=18u64 {
            reply.appended += 12_000;
            reply.thought("next step").await.expect("thought");
            assert_eq!(reply.step_usage, StepUsage::Awaiting { sealed: 12_000, tools_handed: false });
            assert_eq!(reply.appended, 0);
            used += 10_000;
            reply.context_reported(&Value::Null, Some((round + 1, ContextUse { used, size: 256_000 })), true).await.expect("context_reported");
            assert_eq!(reply.pending_appended(), 0, "round {round} must not retain prior estimation error");
            assert!(reply.mid_turn_compact.is_none(), "round {round} at {used} must not compact before 256,000");
        }
        assert_eq!(used, 210_000);

        // Even at 245,000 with a 10,999-token answer (projected 255,999), compaction stays off; at 256,000 it triggers.
        reply.context_reported(&Value::Null, Some((20, ContextUse { used: 245_000, size: 256_000 })), true).await.expect("context_reported");
        reply.next_request_due(10_999);
        assert!(reply.mid_turn_compact.is_none(), "255,999 is below configured 256,000 trigger");
        reply.next_request_due(11_000);
        assert!(matches!(
            reply.mid_turn_compact,
            Some(MidTurnCompact::Trigger { due, effective_window: 256_000 }) if due.used == 256_000 && due.trigger == 256_000
        ));
    }

    /// Defect caught: while an own call opened in the current step is open, model output/tool starts and multiple
    /// live `usage_update`s must neither seal/clear `appended` nor reset `batch_inline_chars`.
    #[tokio::test]
    async fn open_own_call_preserves_appended_and_batch_inline_chars_across_usage_updates() {
        let gated = gated_session().await;
        let surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, None));
        let (launched, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut ctx = test_context(CancellationToken::new());
        ctx.mid_turn_compaction =
            Some(MidTurnCompaction { trigger: Arc::new(Some), after_rollover: false, left_behind: Arc::new(std::sync::atomic::AtomicBool::new(false)) });
        let mut reply = Reply {
            session: &gated.session,
            surface,
            context: &ctx,
            replying: false,
            cwd: String::new(),
            epoch: 0,
            text: None,
            blank: String::new(),
            reasoning: None,
            calls: HashMap::new(),
            order: Vec::new(),
            late: 0,
            last_text: String::new(),
            standalone_text_pending: false,
            text_attached_to_call: false,
            marked: None,
            model_time: ModelTime::starting(0),
            handed: 0,
            running: 0,
            planning: 0,
            launches: Vec::new(),
            launched,
            stop: CancellationToken::new(),
            release: CancellationToken::new(),
            shown: HashSet::new(),
            reports: HashSet::new(),
            listed: None,
            tools_digest: None,
            said: String::new(),
            differ: LineDiffer::new(),
            seen_context: Some((1, ContextUse { used: 220_000, size: 256_000 })),
            window: Some(256_000),
            occupancy: Some(220_000),
            step_usage: StepUsage::Idle,
            appended: 0,
            batch_inline_chars: 0,
            mid_turn_compact: None,
            saw_live_usage: true,
            mid_turn_disabled: false,
            withheld_tool_results: Vec::new(),
            cost: None,
            held: None,
            draft: Draft::default(),
            pending_user_input_tasks: Vec::new(),
            turn_end: CancellationToken::new(),
        };

        // Own call `a1` opens in step N -> seals step N into Awaiting, and `calls_open()` becomes true.
        reply
            .call_card(&json!({ "toolCallId": "a1", "name": "run_command", "title": "Run", "kind": "execute", "status": "in_progress" }))
            .await
            .expect("open a1");
        assert!(reply.calls_open());
        assert_eq!(reply.step_usage, StepUsage::Awaiting { sealed: 0, tools_handed: false });

        // First Mixdog answer `m1` finishes while `a1` is still open.
        reply.running = 1;
        let (tx1, _rx1) = tokio::sync::oneshot::channel();
        let body1 = "a".repeat(36_000);
        let ans1 = crate::mcp::result_text(body1.clone(), false);
        let h1 = reply.answer_tokens(&ans1);
        let c1 = reply.answer_batch_inline_chars("grep", &ans1);
        assert!(
            reply
                .launch_ended(LaunchedResult {
                    row: rows::tool_result(new_item_id(), "m1", body1, false, None),
                    skill_bodies: Vec::new(),
                    committed: None,
                    reply: Some(LaunchedAnswer {
                        ask: ToolAsk { name: "grep".into(), arguments: json!({}), received: tokio::time::Instant::now(), answer: tx1 },
                        answer: ans1,
                        aborted: false,
                    }),
                })
                .await
                .expect("m1")
                .is_none()
        );
        assert_eq!(reply.appended, h1);
        assert_eq!(reply.batch_inline_chars, c1);

        // Intervening thought/text while `a1` is still open must neither seal `h1` nor reset `batch_inline_chars`.
        reply.thought("subagent working").await.expect("thought");
        reply.text("progress").await.expect("text");
        assert_eq!(reply.appended, h1);
        assert_eq!(reply.batch_inline_chars, c1);

        // Second Mixdog answer `m2` finishes while `a1` is still open.
        reply.running = 1;
        let (tx2, _rx2) = tokio::sync::oneshot::channel();
        let body2 = "b".repeat(18_000);
        let ans2 = crate::mcp::result_text(body2.clone(), false);
        let h2 = reply.answer_tokens(&ans2);
        let c2 = reply.answer_batch_inline_chars("grep", &ans2);
        assert!(
            reply
                .launch_ended(LaunchedResult {
                    row: rows::tool_result(new_item_id(), "m2", body2, false, None),
                    skill_bodies: Vec::new(),
                    committed: None,
                    reply: Some(LaunchedAnswer {
                        ask: ToolAsk { name: "grep".into(), arguments: json!({}), received: tokio::time::Instant::now(), answer: tx2 },
                        answer: ans2,
                        aborted: false,
                    }),
                })
                .await
                .expect("m2")
                .is_none()
        );
        assert_eq!(reply.appended, h1 + h2);
        assert_eq!(reply.batch_inline_chars, c1 + c2);

        // Step N's delayed usage_update and a second distinct usage_update while `a1` is still open must preserve
        // both `h1 + h2` and `batch_inline_chars == c1 + c2`.
        reply.context_reported(&Value::Null, Some((2, ContextUse { used: 240_000, size: 256_000 })), true).await.expect("u1");
        assert_eq!(reply.pending_appended(), h1 + h2);
        assert_eq!(reply.batch_inline_chars, c1 + c2);
        assert!(matches!(reply.mid_turn_compact, Some(MidTurnCompact::Trigger { due, .. }) if due.used == 240_000 + h1 + h2));

        reply.context_reported(&Value::Null, Some((3, ContextUse { used: 241_000, size: 256_000 })), true).await.expect("u2");
        assert_eq!(reply.pending_appended(), h1 + h2, "second usage while own call is open must not clear appended");
        assert_eq!(reply.batch_inline_chars, c1 + c2, "usage while own call is open must not reset batch_inline_chars");
    }

    #[tokio::test]
    async fn usage_headroom_answer_sizing_and_exact_trigger_boundary() {
        let gated = gated_session().await;
        let surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, None));
        let (launched, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut ctx = test_context(CancellationToken::new());
        ctx.mid_turn_compaction =
            Some(MidTurnCompaction { trigger: Arc::new(Some), after_rollover: false, left_behind: Arc::new(std::sync::atomic::AtomicBool::new(false)) });
        let mut reply = Reply {
            session: &gated.session,
            surface,
            context: &ctx,
            replying: false,
            cwd: String::new(),
            epoch: 0,
            text: None,
            blank: String::new(),
            reasoning: None,
            calls: HashMap::new(),
            order: Vec::new(),
            late: 0,
            last_text: String::new(),
            standalone_text_pending: false,
            text_attached_to_call: false,
            marked: None,
            model_time: ModelTime::starting(0),
            handed: 0,
            running: 0,
            planning: 0,
            launches: Vec::new(),
            launched,
            stop: CancellationToken::new(),
            release: CancellationToken::new(),
            shown: HashSet::new(),
            reports: HashSet::new(),
            listed: None,
            tools_digest: None,
            said: String::new(),
            differ: LineDiffer::new(),
            seen_context: Some((1, ContextUse { used: 242_000, size: 256_000 })),
            window: Some(256_000),
            occupancy: Some(242_000),
            step_usage: StepUsage::Idle,
            appended: 0,
            batch_inline_chars: 0,
            mid_turn_compact: None,
            saw_live_usage: true,
            mid_turn_disabled: false,
            withheld_tool_results: Vec::new(),
            cost: None,
            held: None,
            draft: Draft::default(),
            pending_user_input_tasks: Vec::new(),
            turn_end: CancellationToken::new(),
        };

        let read_24k = "token ".repeat(4_000);
        let mut oversized = crate::mcp::result_text(read_24k.clone(), false);
        assert!(reply.answer_tokens(&oversized) > 2_000);
        reply.fit_answer("read", &mut oversized).await;
        assert_eq!(oversized["content"][0]["text"].as_str(), Some(read_24k.as_str()), "read must stay inline without runtime context-headroom cut");

        // With ample headroom on the official antigravity preset (256k window, 3.0 chars/tok, 44 KiB transport cap),
        // compaction's 12,800-token `tool_history_budget` must NOT offload a ~43 KB `read` result.
        reply.occupancy = Some(50_000);
        reply.appended = 0;
        reply.batch_inline_chars = 0;
        let read_43k = "alpha beta gamma delta epsil\n".repeat(1_519);
        assert!(read_43k.len() >= 43 * 1024 && read_43k.len() <= 44 * 1024, "fixture ~43 KB <= 44 KiB: {}", read_43k.len());
        let mut dense_answer = crate::mcp::result_text(read_43k.clone(), false);
        assert!(reply.answer_tokens(&dense_answer) > 12_800, "fixture exceeds 12,800 compaction budget at 3.0 density");
        reply.fit_answer("read", &mut dense_answer).await;
        assert_eq!(
            dense_answer["content"][0]["text"].as_str(),
            Some(read_43k.as_str()),
            "~43 KB read on 256k window must stay inline without compaction-budget offloading"
        );
        reply.record_batch_inline_chars("read", &dense_answer);
        assert_eq!(reply.batch_inline_chars, 0, "read is excluded from aggregate batch_inline_chars");

        // Three parallel ~14 KB `read` calls (with `running` representing siblings in flight) must all stay inline
        // without `remaining / in_flight` fragmentation.
        let read_14k = "parallel read line 0123456789abcdef\n".repeat(400);
        assert!(read_14k.len() >= 14 * 1024, "fixture >= 14 KB: {}", read_14k.len());
        reply.appended = 0;
        reply.batch_inline_chars = 0;
        for siblings_left in [2usize, 1, 0] {
            reply.running = siblings_left;
            let mut ans = crate::mcp::result_text(read_14k.clone(), false);
            assert!(reply.answer_tokens(&ans) > 12_800 / 3, "fixture would have been split under old 12800/3 formula");
            reply.fit_answer("read", &mut ans).await;
            assert_eq!(ans["content"][0]["text"].as_str(), Some(read_14k.as_str()), "parallel 14 KB read (siblings_left={siblings_left}) must stay inline");
            reply.appended += reply.answer_tokens(&ans);
            reply.record_batch_inline_chars("read", &ans);
        }
        assert_eq!(reply.batch_inline_chars, 0, "parallel read calls must not accumulate aggregate batch_inline_chars");

        // Readings strictly below the configured 256,000 trigger do not trigger compaction early.
        reply.mid_turn_compact = None;
        reply.occupancy = Some(231_805);
        reply.step_usage = StepUsage::Idle;
        reply.appended = 0;
        reply.context_reported(&Value::Null, Some((3, ContextUse { used: 252_989, size: 256_000 })), true).await.expect("context_reported");
        assert!(reply.mid_turn_compact.is_none());

        reply.text("Done.").await.expect("text");
        reply.context_reported(&Value::Null, Some((4, ContextUse { used: 253_100, size: 256_000 })), true).await.expect("context_reported");
        assert!(reply.mid_turn_compact.is_none());

        // Reaching the configured 256,000 trigger while quiet arms compaction cleanly.
        reply.context_reported(&Value::Null, Some((5, ContextUse { used: 256_000, size: 256_000 })), true).await.expect("context_reported");
        assert!(matches!(
            reply.mid_turn_compact,
            Some(MidTurnCompact::Armed { due, effective_window: 256_000 }) if due.used == 256_000 && due.trigger == 256_000
        ));
    }

    /// Verifies that high prior session `context_use().used` before the turn's first live `usage_update`
    /// does not apply a runtime context-headroom cut to tool answers; native per-tool + 200k aggregate
    /// thresholds govern runtime tool offloading while compaction owns context rollover.
    #[tokio::test]
    async fn pre_live_usage_headroom_falls_back_to_session_context_use() {
        let gated = gated_session().await;
        let surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, None));
        let (launched, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut ctx = test_context(CancellationToken::new());
        ctx.mid_turn_compaction =
            Some(MidTurnCompaction { trigger: Arc::new(Some), after_rollover: false, left_behind: Arc::new(std::sync::atomic::AtomicBool::new(false)) });
        let mut reply = Reply {
            session: &gated.session,
            surface,
            context: &ctx,
            replying: false,
            cwd: String::new(),
            epoch: 0,
            text: None,
            blank: String::new(),
            reasoning: None,
            calls: HashMap::new(),
            order: Vec::new(),
            late: 0,
            last_text: String::new(),
            standalone_text_pending: false,
            text_attached_to_call: false,
            marked: None,
            model_time: ModelTime::starting(0),
            handed: 0,
            running: 0,
            planning: 0,
            launches: Vec::new(),
            launched,
            stop: CancellationToken::new(),
            release: CancellationToken::new(),
            shown: HashSet::new(),
            reports: HashSet::new(),
            listed: None,
            tools_digest: None,
            said: String::new(),
            differ: LineDiffer::new(),
            seen_context: None,
            window: None,
            occupancy: None,
            step_usage: StepUsage::Idle,
            appended: 0,
            batch_inline_chars: 0,
            mid_turn_compact: None,
            saw_live_usage: false,
            mid_turn_disabled: false,
            withheld_tool_results: Vec::new(),
            cost: None,
            held: None,
            draft: Draft::default(),
            pending_user_input_tasks: Vec::new(),
            turn_end: CancellationToken::new(),
        };

        // Fresh session (`context_use() == None` or `used == 0`) keeps normal ~43 KB reads inline.
        let read_43k = "alpha beta gamma delta epsil\n".repeat(1_519);
        let mut fresh_read = crate::mcp::result_text(read_43k.clone(), false);
        reply.fit_answer("read", &mut fresh_read).await;
        assert_eq!(fresh_read["content"][0]["text"].as_str(), Some(read_43k.as_str()));

        // High prior session occupancy (`used == 241_000`) does NOT apply a runtime context-headroom cut to `read`;
        // native per-tool + 200k aggregate thresholds govern runtime tool offloading while compaction owns context rollover.
        gated.session.take(agent_says(json!({ "sessionUpdate": "usage_update", "used": 241_000, "size": 256_000 })));
        reply.appended = 1_000;
        let mut high_occ_read = crate::mcp::result_text(read_43k.clone(), false);
        reply.fit_answer("read", &mut high_occ_read).await;
        assert_eq!(high_occ_read["content"][0]["text"].as_str(), Some(read_43k.as_str()));
    }

    #[test]
    fn is_context_overflow_error_detects_context_length_failures() {
        assert!(is_context_overflow_error("Internal error", Some(&json!({ "code": "context_length_exceeded" })), None));
        assert!(is_context_overflow_error("Internal error", Some(&json!({ "error": { "reason": "MAX_INPUT_TOKENS_EXCEEDED" } })), None));
        assert!(is_context_overflow_error("Prompt is too long", None, None));
        assert!(is_context_overflow_error("Internal error", None, Some("maximum context length exceeded")));
        assert!(!is_context_overflow_error("Internal error", Some(&json!({ "code": "rate_limit" })), Some("connection reset")));
    }

    #[test]
    fn user_input_tool_detection_covers_direct_and_bridged_calls() {
        assert!(is_user_input_tool("ask_user", &json!({})));
        assert!(is_user_input_tool("handoff_user", &json!({})));
        assert!(is_user_input_tool("call_tool", &json!({ "name": "ask_user", "arguments": {} })));
        assert!(is_user_input_tool("call_tool", &json!({ "name": "handoff_user", "arguments": {} })));
        assert!(is_user_input_tool("call_tool", &json!({ "name": "handoff_user ", "arguments": {} })));
        assert!(!is_user_input_tool("shell", &json!({})));
        assert!(!is_user_input_tool("call_tool", &json!({ "name": "browser", "arguments": {} })));
    }

    async fn wait_until_notified(a: &tokio::sync::Notify, b: &tokio::sync::Notify, mut ready: impl FnMut() -> bool) {
        loop {
            let fa = a.notified();
            let fb = b.notified();
            tokio::pin!(fa, fb);
            fa.as_mut().enable();
            fb.as_mut().enable();
            if ready() {
                return;
            }
            tokio::select! {
                () = fa => {}
                () = fb => {}
            }
        }
    }

    struct ChannelEvents(tokio::sync::mpsc::UnboundedReceiver<mixdog_core_api::domain::process::ProcessEvent>);

    #[async_trait::async_trait]
    impl mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent> for ChannelEvents {
        async fn next(&mut self) -> Option<mixdog_core_api::domain::process::ProcessEvent> {
            self.0.recv().await
        }
    }

    struct InteractiveProcesses {
        written_tx: tokio::sync::mpsc::UnboundedSender<Value>,
        events_rx: std::sync::Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<mixdog_core_api::domain::process::ProcessEvent>>>,
    }

    #[async_trait::async_trait]
    impl mixdog_core_api::domain::process::ProcessManager for InteractiveProcesses {
        async fn spawn(
            &self,
            request: mixdog_core_api::domain::process::SpawnRequest,
        ) -> Result<mixdog_core_api::domain::process::SpawnedProcess, mixdog_core_api::domain::process::ProcessError> {
            Ok(mixdog_core_api::domain::process::SpawnedProcess { handle: request.handle, pid: 1 })
        }

        fn subscribe(
            &self,
            _handle: &mixdog_protocol::ProcessHandle,
            _from_seq: Option<u64>,
        ) -> Result<
            Box<dyn mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent>>,
            mixdog_core_api::domain::process::ProcessError,
        > {
            let rx = self.events_rx.lock().unwrap().take().expect("subscribed once");
            Ok(Box::new(ChannelEvents(rx)))
        }

        fn subscribe_holding(
            &self,
            handle: &mixdog_protocol::ProcessHandle,
            from_seq: Option<u64>,
        ) -> Result<
            Box<dyn mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent>>,
            mixdog_core_api::domain::process::ProcessError,
        > {
            self.subscribe(handle, from_seq)
        }

        async fn write_stdin(&self, _handle: &mixdog_protocol::ProcessHandle, bytes: Vec<u8>) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
            for line in String::from_utf8_lossy(&bytes).lines() {
                if let Ok(msg) = serde_json::from_str::<Value>(line) {
                    let _ = self.written_tx.send(msg);
                }
            }
            Ok(())
        }

        async fn write_stdin_whole(
            &self,
            handle: &mixdog_protocol::ProcessHandle,
            bytes: Vec<u8>,
        ) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
            self.write_stdin(handle, bytes).await
        }

        fn close_stdin(&self, _handle: &mixdog_protocol::ProcessHandle) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
            Ok(())
        }

        fn resize_pty(
            &self,
            _handle: &mixdog_protocol::ProcessHandle,
            _size: mixdog_core_api::domain::process::PtySize,
        ) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
            Ok(())
        }

        fn kill(&self, _handle: &mixdog_protocol::ProcessHandle) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
            Ok(())
        }

        fn list(&self) -> Vec<mixdog_core_api::domain::process::ProcessInfo> {
            Vec::new()
        }
    }

    async fn interactive_session() -> (
        Arc<AgentSession>,
        tokio::sync::mpsc::UnboundedReceiver<Value>,
        tokio::sync::mpsc::UnboundedSender<mixdog_core_api::domain::process::ProcessEvent>,
        tokio::sync::mpsc::UnboundedReceiver<Incoming>,
    ) {
        let _ = mixdog_rt::testing::tokens();
        let (written_tx, written_rx) = tokio::sync::mpsc::unbounded_channel();
        let (event_tx, event_rx) = tokio::sync::mpsc::unbounded_channel();
        let processes: Arc<dyn mixdog_core_api::domain::process::ProcessManager> =
            Arc::new(InteractiveProcesses { written_tx, events_rx: std::sync::Mutex::new(Some(event_rx)) });
        let cwd = mixdog_core_api::domain::common::AbsPath::new(std::env::current_dir().expect("cwd")).expect("abs cwd");
        let (connection, incoming) = crate::connection::Connection::start(
            processes,
            crate::connection::Launch { program: "fake".into(), args: Vec::new(), env: Vec::new(), env_remove: Vec::new(), cwd, no_child_processes: false },
        )
        .await
        .expect("connection");
        (AgentSession::test_session_for(connection), written_rx, event_tx, incoming)
    }

    /// Tool-answer steer injection is completely removed: even when a user message is durably queued on
    /// `steer_port`, MCP tool answers carry only the plain tool result and the queued message stays queued
    /// for turn-end delivery.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tool_answer_stays_plain_when_user_message_is_queued() {
        use mixdog_core_api::ThreadHandle;
        use mixdog_core_api::call::CallContext;
        use mixdog_core_api::call::CoreRequest;
        use mixdog_core_api::ids::Method;
        use mixdog_core_api::ids::OpId;
        use mixdog_core_api::ids::ThreadId;
        use mixdog_core_session::session::RunOutcome;
        use mixdog_core_session::session::SessionDirectory;
        use mixdog_core_session::session::testing::Rig;

        let _ = mixdog_rt::testing::tokens();
        let rig = Rig::new();
        let id = ThreadId::from("sess-plain-tool-answer");
        let turn_ready = Arc::new(tokio::sync::Notify::new());
        let queued_ready = Arc::new(tokio::sync::Notify::new());
        let captured_answer: Arc<std::sync::Mutex<Option<Value>>> = Arc::default();

        rig.set_script(Arc::new({
            let (turn_ready, queued_ready, captured_answer) = (turn_ready.clone(), queued_ready.clone(), captured_answer.clone());
            move |start| {
                let (turn_ready, queued_ready, captured_answer) = (turn_ready.clone(), queued_ready.clone(), captured_answer.clone());
                Box::pin(async move {
                    start.port.input_durable().await.expect("input durable");
                    turn_ready.notify_one();
                    queued_ready.notified().await;

                    let (session, _written, _events, _incoming) = interactive_session().await;
                    let surface: Arc<dyn TurnSurface> = Arc::new(start.port.clone());
                    let mut ctx = test_context(start.cancel.clone());
                    ctx.steer_port = Some(start.port.clone());
                    let (launched, _rx) = tokio::sync::mpsc::unbounded_channel();
                    let mut reply = Reply {
                        session: &session,
                        surface,
                        context: &ctx,
                        replying: false,
                        cwd: String::new(),
                        epoch: 0,
                        text: None,
                        blank: String::new(),
                        reasoning: None,
                        calls: HashMap::new(),
                        order: Vec::new(),
                        late: 0,
                        last_text: String::new(),
                        standalone_text_pending: false,
                        text_attached_to_call: false,
                        marked: None,
                        model_time: ModelTime::starting(0),
                        handed: 0,
                        running: 1,
                        planning: 0,
                        launches: Vec::new(),
                        launched,
                        stop: CancellationToken::new(),
                        release: CancellationToken::new(),
                        shown: HashSet::new(),
                        reports: HashSet::new(),
                        listed: None,
                        tools_digest: None,
                        said: String::new(),
                        differ: LineDiffer::new(),
                        seen_context: None,
                        window: None,
                        occupancy: None,
                        step_usage: StepUsage::Idle,
                        appended: 0,
                        batch_inline_chars: 0,
                        mid_turn_compact: None,
                        saw_live_usage: false,
                        mid_turn_disabled: false,
                        withheld_tool_results: Vec::new(),
                        cost: None,
                        held: None,
                        draft: Draft::default(),
                        pending_user_input_tasks: Vec::new(),
                        turn_end: CancellationToken::new(),
                    };
                    let (answer_tx, answer_rx) = tokio::sync::oneshot::channel();
                    let ask = ToolAsk { name: "read".into(), arguments: json!({}), received: tokio::time::Instant::now(), answer: answer_tx };
                    let finished = LaunchedResult {
                        row: rows::tool_result(new_item_id(), "call-plain", "plain tool output".to_owned(), false, None),
                        skill_bodies: Vec::new(),
                        committed: None,
                        reply: Some(LaunchedAnswer { ask, answer: crate::mcp::result_text("plain tool output".into(), false), aborted: false }),
                    };
                    reply.launch_ended(finished).await.expect("launch_ended");
                    *captured_answer.lock().unwrap() = Some(answer_rx.await.expect("tool answer"));
                    start.cancel.cancelled().await;
                    RunOutcome::Interrupted
                })
            }
        }));

        let directory = SessionDirectory::new(rig.deps());
        let header = json!({ "cwd": "/ws", "provider": "custom-harness", "model": "harness-model" }).as_object().cloned().expect("header");
        directory.create_with_id(id.clone(), header, json!({})).await.expect("create");
        let handle = directory.open_handle(&id, &CallContext::internal("test")).await.expect("open");

        handle
            .request(CoreRequest {
                method: Method("turn/start"),
                params: json!({ "threadId": id, "opId": "op-pt-1", "input": { "prompt": "turn-1" } }),
                op: Some(OpId::from("op-pt-1")),
                ctx: CallContext::internal("test"),
            })
            .await
            .expect("turn 1");
        turn_ready.notified().await;

        handle
            .request(CoreRequest {
                method: Method("turn/start"),
                params: json!({ "threadId": id, "opId": "op-pt-q", "input": { "prompt": "queued user steer must not leak into tool answer" } }),
                op: Some(OpId::from("op-pt-q")),
                ctx: CallContext::internal("test"),
            })
            .await
            .expect("queued");
        wait_until_notified(&rig.store.committed, handle.stepped(), || handle.queue_durable_counts() == (1, 0)).await;
        queued_ready.notify_one();

        wait_until_notified(&rig.store.committed, handle.stepped(), || captured_answer.lock().unwrap().is_some()).await;
        let answer = captured_answer.lock().unwrap().clone().expect("tool answer");
        assert_eq!(answer, json!({ "content": [{ "type": "text", "text": "plain tool output" }], "isError": false }));
        assert_eq!(handle.queue_durable_counts(), (1, 0), "queued user message must remain queued for turn-end delivery");
        directory.shutdown().await;
    }

    /// ACP send-now (`turn/steer` -> `prioritize`): wakes the active prompt turn via event signal (no timer),
    /// sends `session/cancel`, suppresses cancel-ack text chunks, waits for the cancelled prompt's response to
    /// settle, and records the prioritized `QueuedId` in `context.send_now` with `stop_reason: "cancelled"`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn send_now_prioritize_cancels_active_prompt_waits_for_settle_and_records_qid() {
        use mixdog_core_api::ThreadHandle;
        use mixdog_core_api::call::CallContext;
        use mixdog_core_api::call::CoreRequest;
        use mixdog_core_api::ids::Method;
        use mixdog_core_api::ids::OpId;
        use mixdog_core_api::ids::ThreadId;
        use mixdog_core_session::session::RunOutcome;
        use mixdog_core_session::session::SessionDirectory;
        use mixdog_core_session::session::testing::Rig;
        use mixdog_store::schema::record::QueueAction;
        use mixdog_store::schema::record::Record;

        let _ = mixdog_rt::testing::tokens();
        let rig = Rig::new();
        let id = ThreadId::from("sess-acp-send-now");
        let prompt_sent = Arc::new(tokio::sync::Notify::new());
        let observed_send_now: Arc<std::sync::Mutex<Option<mixdog_core_api::ids::QueuedId>>> = Arc::default();
        let observed_end: Arc<std::sync::Mutex<Option<TurnEnd>>> = Arc::default();

        rig.set_script(Arc::new({
            let (prompt_sent, observed_send_now, observed_end) = (prompt_sent.clone(), observed_send_now.clone(), observed_end.clone());
            move |start| {
                let (prompt_sent, observed_send_now, observed_end) = (prompt_sent.clone(), observed_send_now.clone(), observed_end.clone());
                Box::pin(async move {
                    start.port.input_durable().await.expect("input durable");
                    let (session, mut written, _events, _incoming) = interactive_session().await;
                    let surface: Arc<dyn TurnSurface> = Arc::new(start.port.clone());
                    let send_now_slot: Arc<std::sync::Mutex<Option<mixdog_core_api::ids::QueuedId>>> = Arc::default();
                    let mut ctx = test_context(start.cancel.clone());
                    ctx.turn = start.turn.clone();
                    ctx.steer_port = Some(start.port.clone());
                    ctx.send_now = Some(send_now_slot.clone());

                    let session_agent = session.clone();
                    let prompt_sent_agent = prompt_sent.clone();
                    let agent = tokio::spawn(async move {
                        let first = written.recv().await.expect("session/prompt");
                        assert_eq!(first["method"], "session/prompt");
                        let prompt_id = first["id"].as_u64().expect("prompt id");
                        prompt_sent_agent.notify_one();

                        let cancel_msg = written.recv().await.expect("session/cancel");
                        assert_eq!(cancel_msg["method"], "session/cancel");
                        // Agent echoes a cancel acknowledgement chunk before closing the prompt.
                        session_agent.take(agent_says(json!({
                            "sessionUpdate": "agent_message_chunk",
                            "content": { "type": "text", "text": "The request was cancelled by the client." }
                        })));
                        session_agent.take(prompt_ends(prompt_id, "cancelled"));
                    });

                    let end = run(&session, surface, hi(), ctx).await;
                    agent.await.expect("agent");
                    *observed_send_now.lock().unwrap() = send_now_slot.lock().unwrap().take();
                    *observed_end.lock().unwrap() = Some(end);
                    RunOutcome::Completed(Default::default())
                })
            }
        }));

        let directory = SessionDirectory::new(rig.deps());
        let header = json!({ "cwd": "/ws", "provider": "custom-harness", "model": "harness-model" }).as_object().cloned().expect("header");
        directory.create_with_id(id.clone(), header, json!({})).await.expect("create");
        let handle = directory.open_handle(&id, &CallContext::internal("test")).await.expect("open");

        handle
            .request(CoreRequest {
                method: Method("turn/start"),
                params: json!({ "threadId": id, "opId": "op-sn-1", "input": { "prompt": "slow turn" } }),
                op: Some(OpId::from("op-sn-1")),
                ctx: CallContext::internal("test"),
            })
            .await
            .expect("turn 1");
        prompt_sent.notified().await;

        handle
            .request(CoreRequest {
                method: Method("turn/start"),
                params: json!({ "threadId": id, "opId": "op-sn-q", "input": { "prompt": "urgent send now" } }),
                op: Some(OpId::from("op-sn-q")),
                ctx: CallContext::internal("test"),
            })
            .await
            .expect("queued");
        wait_until_notified(&rig.store.committed, handle.stepped(), || handle.queue_durable_counts() == (1, 0)).await;
        let qid = rig
            .store
            .records(&id)
            .into_iter()
            .find_map(|(_, r)| match r {
                Record::Queue(q) if q.action == QueueAction::Enqueue => Some(q.qid.as_str().to_owned()),
                _ => None,
            })
            .expect("queued id");

        mixdog_core_api::RunControl::steer(handle.as_ref(), None, json!({ "queuedId": qid }), OpId::from("op-sn-prio")).expect("prioritize");

        wait_until_notified(handle.stepped(), &rig.store.committed, || observed_end.lock().unwrap().is_some()).await;
        assert_eq!(observed_send_now.lock().unwrap().as_ref().map(|q| q.as_str()), Some(qid.as_str()), "send_now slot must record the prioritized queuedId");
        let end = observed_end.lock().unwrap().clone().expect("turn end");
        assert!(
            matches!(end, TurnEnd::Completed { ref text, ref stop_reason, .. } if stop_reason.as_deref() == Some("cancelled") && text.is_empty()),
            "send-now cancel must settle cleanly without surfacing cancel-ack text: {end:?}"
        );
        directory.shutdown().await;
    }

    /// Unknown-outcome rule on `session/prompt`: when a continuation prompt carrying a queued entry is written
    /// to stdin and then the agent/connection drops (`Ended::Gone`) before any `session/update` or response,
    /// `on_flushed` does NOT run, the entry is NOT dequeued, and it stays held (`heldByStop: true`,
    /// `priority: "later"`, `dispatchIntent` preserved) so restart/reconnect cannot auto-resend it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn prompt_with_permit_holds_unknown_outcome_when_agent_drops_before_update() {
        use mixdog_core_api::ThreadHandle;
        use mixdog_core_api::call::CallContext;
        use mixdog_core_api::call::CoreRequest;
        use mixdog_core_api::ids::Method;
        use mixdog_core_api::ids::OpId;
        use mixdog_core_api::ids::ThreadId;
        use mixdog_core_session::session::RunOutcome;
        use mixdog_core_session::session::SessionDirectory;
        use mixdog_core_session::session::run::DrainRequest;
        use mixdog_core_session::session::run::DrainStage;
        use mixdog_core_session::session::run::Priority;
        use mixdog_core_session::session::testing::Rig;
        use mixdog_store::schema::blob::Slot;
        use mixdog_store::schema::record::QueueAction;
        use mixdog_store::schema::record::Record;

        let _ = mixdog_rt::testing::tokens();
        let rig = Rig::new();
        let id = ThreadId::from("sess-unknown-prompt-drop");
        let turn_ready = Arc::new(tokio::sync::Notify::new());
        let steer_ready = Arc::new(tokio::sync::Notify::new());
        let flushed_hook_called = Arc::new(std::sync::atomic::AtomicBool::new(false));

        rig.set_script(Arc::new({
            let (turn_ready, steer_ready, flushed_hook_called) = (turn_ready.clone(), steer_ready.clone(), flushed_hook_called.clone());
            move |start| {
                let (turn_ready, steer_ready, flushed_hook_called) = (turn_ready.clone(), steer_ready.clone(), flushed_hook_called.clone());
                Box::pin(async move {
                    start.port.input_durable().await.expect("input durable");
                    turn_ready.notify_one();
                    steer_ready.notified().await;

                    let drain = DrainRequest { stage: DrainStage::Terminal, max_priority: Priority::Next };
                    let permit = start.port.reserve_steers(drain, None, 1_000, None, start.cancel.clone()).await.expect("reserve").expect("permit");
                    let (session, mut written, event_tx, mut incoming) = interactive_session().await;
                    let router_session = session.clone();
                    let router = tokio::spawn(async move {
                        while let Some(msg) = incoming.recv().await {
                            router_session.take(msg);
                        }
                        router_session.end_routing_for_test();
                    });
                    let surface: Arc<dyn TurnSurface> = Arc::new(start.port.clone());
                    let mut ctx = test_context(start.cancel.clone());
                    ctx.turn = start.turn.clone();
                    let hook_flag = flushed_hook_called.clone();
                    ctx.prompt_permit = Some(PromptSteerHandoff::new(
                        permit,
                        Box::new(move |_| {
                            Box::pin(async move {
                                hook_flag.store(true, std::sync::atomic::Ordering::SeqCst);
                            })
                        }),
                    ));

                    let dropper = tokio::spawn(async move {
                        let msg = written.recv().await.expect("prompt written to stdin");
                        assert_eq!(msg["method"], "session/prompt");
                        // Agent process exits immediately after stdin write, before any update or ack.
                        let exit =
                            mixdog_core_api::domain::process::ProcessExit { status: mixdog_core_api::domain::process::ExitStatus::Code(1), killed: None };
                        let _ = event_tx.send(mixdog_core_api::domain::process::ProcessEvent::Exited { seq: 1, exit });
                    });
                    let end = run(&session, surface, hi(), ctx).await;
                    dropper.await.expect("dropper");
                    router.await.expect("router");
                    assert!(matches!(end, TurnEnd::Failed { .. }), "agent drop fails turn: {end:?}");
                    RunOutcome::Completed(Default::default())
                })
            }
        }));

        let directory = SessionDirectory::new(rig.deps());
        let header = json!({ "cwd": "/ws", "provider": "custom-harness", "model": "harness-model" }).as_object().cloned().expect("header");
        directory.create_with_id(id.clone(), header, json!({})).await.expect("create");
        let handle = directory.open_handle(&id, &CallContext::internal("test")).await.expect("open");

        handle
            .request(CoreRequest {
                method: Method("turn/start"),
                params: json!({ "threadId": id, "opId": "op-uk-1", "input": { "prompt": "turn-1" } }),
                op: Some(OpId::from("op-uk-1")),
                ctx: CallContext::internal("test"),
            })
            .await
            .expect("turn 1");
        turn_ready.notified().await;

        handle
            .request(CoreRequest {
                method: Method("turn/start"),
                params: json!({
                    "threadId": id,
                    "opId": "op-uk-q",
                    "input": { "prompt": "lost before ack", "options": { "clientSubmissionId": "sub-uk-1" } }
                }),
                op: Some(OpId::from("op-uk-q")),
                ctx: CallContext::internal("test"),
            })
            .await
            .expect("queue");
        wait_until_notified(&rig.store.committed, handle.stepped(), || handle.queue_durable_counts() == (1, 0)).await;
        steer_ready.notify_one();

        wait_until_notified(handle.stepped(), &rig.store.committed, || {
            rig.feeds.frames(id.as_str()).iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "completed")
                && handle.queue_durable_counts().1 == 0
        })
        .await;
        assert!(!flushed_hook_called.load(std::sync::atomic::Ordering::SeqCst), "unknown outcome must never run on_flushed");
        assert_eq!(handle.queue_durable_counts(), (1, 0), "unknown outcome must keep entry queued and held");
        let held = rig.store.records(&id).into_iter().any(|(_, r)| {
            matches!(
                r,
                Record::Queue(q)
                    if q.action == QueueAction::Update
                        && matches!(
                            &q.entry,
                            Some(Slot::Inline(v))
                                if v.get("dispatchIntent").is_some()
                                    && v.get("heldByStop") == Some(&json!(true))
                                    && v.get("priority") == Some(&json!("later"))
                        )
            )
        });
        assert!(held, "unknown-outcome prompt must persist dispatchIntent + heldByStop + later");
        directory.shutdown().await;
    }

    /// Capability-gated `_session/steering`:
    /// - `injected` sends stable per-entry `id`, flushes, dequeues, and commits transcript row;
    /// - `promptRequired` and `-32601` (method not found) settle `NotSent` (ordinary queue,
    ///   no `heldByStop`) and fall back to turn-end delivery; `-32601` also disables steering on the session;
    /// - `result: null` (or any non-refusal post-write reply/error) holds uncertain (`heldByStop: true`).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn acp_steering_injects_with_stable_id_and_falls_back_on_refusal_or_null() {
        use mixdog_core_api::ThreadHandle;
        use mixdog_core_api::call::CallContext;
        use mixdog_core_api::call::CoreRequest;
        use mixdog_core_api::domain::process::OutputStream;
        use mixdog_core_api::domain::process::ProcessEvent;
        use mixdog_core_api::ids::Method;
        use mixdog_core_api::ids::OpId;
        use mixdog_core_api::ids::ThreadId;
        use mixdog_core_session::session::RunOutcome;
        use mixdog_core_session::session::SessionDirectory;
        use mixdog_core_session::session::testing::Rig;
        use mixdog_store::schema::blob::Slot;
        use mixdog_store::schema::record::QueueAction;
        use mixdog_store::schema::record::Record;

        let _ = mixdog_rt::testing::tokens();
        for (case_name, response, expect_injected, expect_held, expect_still_supported) in [
            ("injected", json!({ "result": { "outcome": "injected" } }), true, false, true),
            ("prompt_required", json!({ "result": { "outcome": "promptRequired" } }), false, false, true),
            ("null_result", json!({ "result": null }), false, true, true),
            ("method_not_found", json!({ "error": { "code": -32601, "message": "Method not found" } }), false, false, false),
        ] {
            let rig = Rig::new();
            let id = ThreadId::from(format!("sess-acp-steer-{case_name}"));
            let prompt_sent = Arc::new(tokio::sync::Notify::new());
            let still_supported = Arc::new(std::sync::atomic::AtomicBool::new(true));

            rig.set_script(Arc::new({
                let (prompt_sent, still_supported, response) = (prompt_sent.clone(), still_supported.clone(), response.clone());
                let sub_id = format!("sub-st-{case_name}");
                move |start| {
                    let (prompt_sent, still_supported, response, sub_id) = (prompt_sent.clone(), still_supported.clone(), response.clone(), sub_id.clone());
                    Box::pin(async move {
                        start.port.input_durable().await.expect("input durable");
                        let (session, mut written, event_tx, _incoming) = interactive_session().await;
                        session.set_steering_supported(true);
                        let surface: Arc<dyn TurnSurface> = Arc::new(start.port.clone());
                        let mut ctx = test_context(start.cancel.clone());
                        ctx.turn = start.turn.clone();
                        ctx.steer_port = Some(start.port.clone());

                        let session_agent = session.clone();
                        let prompt_sent_agent = prompt_sent.clone();
                        let agent = tokio::spawn(async move {
                            let first = written.recv().await.expect("session/prompt");
                            assert_eq!(first["method"], "session/prompt");
                            let prompt_id = first["id"].as_u64().expect("prompt id");
                            prompt_sent_agent.notify_one();

                            let steer_req = written.recv().await.expect("_session/steering");
                            assert_eq!(steer_req["method"], "_session/steering");
                            assert_eq!(steer_req["params"]["id"], sub_id, "stable per-entry id required");
                            assert_eq!(steer_req["params"]["idleBehavior"], "promptRequired");
                            let steer_rpc_id = steer_req["id"].as_u64().expect("rpc id");
                            let mut reply = response;
                            reply["jsonrpc"] = json!("2.0");
                            reply["id"] = json!(steer_rpc_id);
                            let _ = event_tx.send(ProcessEvent::Output { seq: 1, stream: OutputStream::Stdout, bytes: format!("{reply}\n").into_bytes() });
                            session_agent.take(prompt_ends(prompt_id, "end_turn"));
                        });

                        let end = run(&session, surface, hi(), ctx).await;
                        agent.await.expect("agent");
                        assert!(matches!(end, TurnEnd::Completed { .. }), "{case_name}: {end:?}");
                        still_supported.store(session.steering_supported(), std::sync::atomic::Ordering::SeqCst);
                        RunOutcome::Completed(Default::default())
                    })
                }
            }));

            let directory = SessionDirectory::new(rig.deps());
            let header = json!({ "cwd": "/ws", "provider": "custom-harness", "model": "harness-model" }).as_object().cloned().expect("header");
            directory.create_with_id(id.clone(), header, json!({})).await.expect("create");
            let handle = directory.open_handle(&id, &CallContext::internal("test")).await.expect("open");

            handle
                .request(CoreRequest {
                    method: Method("turn/start"),
                    params: json!({ "threadId": id, "opId": format!("op-st-1-{case_name}"), "input": { "prompt": "turn-1" } }),
                    op: Some(OpId::from(format!("op-st-1-{case_name}"))),
                    ctx: CallContext::internal("test"),
                })
                .await
                .expect("turn 1");
            prompt_sent.notified().await;

            handle
                .request(CoreRequest {
                    method: Method("turn/start"),
                    params: json!({
                        "threadId": id,
                        "opId": format!("op-st-q-{case_name}"),
                        "input": {
                            "prompt": format!("steered text {case_name}"),
                            "options": { "clientSubmissionId": format!("sub-st-{case_name}") }
                        }
                    }),
                    op: Some(OpId::from(format!("op-st-q-{case_name}"))),
                    ctx: CallContext::internal("test"),
                })
                .await
                .expect("queue");

            // The queue and its unacknowledged count are published one after the other: the injected entry is awaited out of both.
            wait_until_notified(handle.stepped(), &rig.store.committed, || {
                rig.feeds.frames(id.as_str()).iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "completed")
                    && (!expect_injected || handle.queue_durable_counts() == (0, 0))
            })
            .await;

            assert_eq!(still_supported.load(std::sync::atomic::Ordering::SeqCst), expect_still_supported, "{case_name}: steering_supported flag mismatch");
            if expect_injected {
                assert_eq!(handle.queue_durable_counts(), (0, 0), "{case_name}: injected steer must dequeue");
                let has_row = rig.store.records(&id).into_iter().any(|(_, r)| match r {
                    Record::Item(item) => match item.body {
                        Slot::Inline(body) => body["role"] == "user" && body["content"].as_str() == Some(format!("steered text {case_name}").as_str()),
                        _ => false,
                    },
                    _ => false,
                });
                assert!(has_row, "{case_name}: injected steer must commit transcript row");
            } else {
                let marked_held = rig.store.records(&id).into_iter().any(|(_, r)| {
                    matches!(
                        r,
                        Record::Queue(q)
                            if q.action == QueueAction::Update
                                && matches!(&q.entry, Some(Slot::Inline(v)) if v.get("heldByStop") == Some(&json!(true)))
                    )
                });
                assert_eq!(
                    marked_held, expect_held,
                    "{case_name}: explicit refusal/promptRequired must settle NotSent, while unrecognized replies must hold uncertain"
                );
            }
            directory.shutdown().await;
        }
    }

    /// Finding 1 regression: stale send-now signals (for an entry already carried by the current prompt,
    /// an already-dequeued entry, or a `turn/steer` naming an ended `expected_turn_id`) must be
    /// re-validated and cancel nothing.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn acp_stale_send_now_signal_does_not_cancel_current_prompt() {
        use mixdog_core_api::ThreadHandle;
        use mixdog_core_api::call::CallContext;
        use mixdog_core_api::call::CoreRequest;
        use mixdog_core_api::ids::Method;
        use mixdog_core_api::ids::OpId;
        use mixdog_core_api::ids::QueuedId;
        use mixdog_core_api::ids::ThreadId;
        use mixdog_core_api::ids::TurnId;
        use mixdog_core_session::session::RunOutcome;
        use mixdog_core_session::session::SessionDirectory;
        use mixdog_core_session::session::run::DrainRequest;
        use mixdog_core_session::session::run::DrainStage;
        use mixdog_core_session::session::run::Priority;
        use mixdog_core_session::session::testing::Rig;
        use mixdog_store::schema::record::QueueAction;
        use mixdog_store::schema::record::Record;

        let _ = mixdog_rt::testing::tokens();
        let rig = Rig::new();
        let id = ThreadId::from("sess-acp-stale-send-now");
        let turn_ready = Arc::new(tokio::sync::Notify::new());
        let queued_ready = Arc::new(tokio::sync::Notify::new());
        let prompt_written = Arc::new(tokio::sync::Notify::new());
        let finish_prompt = Arc::new(tokio::sync::Notify::new());
        let saw_cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));

        rig.set_script(Arc::new({
            let (turn_ready, queued_ready, prompt_written, finish_prompt, saw_cancel) =
                (turn_ready.clone(), queued_ready.clone(), prompt_written.clone(), finish_prompt.clone(), saw_cancel.clone());
            move |start| {
                let (turn_ready, queued_ready, prompt_written, finish_prompt, saw_cancel) =
                    (turn_ready.clone(), queued_ready.clone(), prompt_written.clone(), finish_prompt.clone(), saw_cancel.clone());
                Box::pin(async move {
                    start.port.input_durable().await.expect("input durable");
                    turn_ready.notify_one();
                    queued_ready.notified().await;

                    // Reserve the queued entry so it is already carried by this prompt.
                    let drain = DrainRequest { stage: DrainStage::Terminal, max_priority: Priority::Next };
                    let permit = start.port.reserve_steers(drain, None, 1_000, None, start.cancel.clone()).await.expect("reserve").expect("permit");
                    let carried_qid = permit.inputs()[0].queued_ids[0].clone();

                    // Inject stale signals: one for the already-carried entry and one for a nonexistent id.
                    start.port.push_prioritized_for_test(carried_qid);
                    start.port.push_prioritized_for_test(QueuedId::from("q-already-gone"));

                    let (session, mut written, _events, _incoming) = interactive_session().await;
                    let surface: Arc<dyn TurnSurface> = Arc::new(start.port.clone());
                    let mut ctx = test_context(start.cancel.clone());
                    ctx.turn = start.turn.clone();
                    ctx.steer_port = Some(start.port.clone());
                    ctx.prompt_permit = Some(PromptSteerHandoff::new(permit, Box::new(|_| Box::pin(async {}))));

                    let session_agent = session.clone();
                    let prompt_written_agent = prompt_written.clone();
                    let finish_prompt_agent = finish_prompt.clone();
                    let saw_cancel_agent = saw_cancel.clone();
                    let agent = tokio::spawn(async move {
                        let first = written.recv().await.expect("session/prompt");
                        assert_eq!(first["method"], "session/prompt");
                        let prompt_id = first["id"].as_u64().expect("prompt id");
                        prompt_written_agent.notify_one();

                        finish_prompt_agent.notified().await;
                        while let Ok(msg) = written.try_recv() {
                            if msg["method"] == "session/cancel" {
                                saw_cancel_agent.store(true, std::sync::atomic::Ordering::SeqCst);
                            }
                        }
                        session_agent.take(prompt_ends(prompt_id, "end_turn"));
                    });

                    let end = run(&session, surface, hi(), ctx).await;
                    agent.await.expect("agent");
                    assert!(matches!(end, TurnEnd::Completed { .. }), "stale signals must not cancel prompt: {end:?}");
                    RunOutcome::Completed(Default::default())
                })
            }
        }));

        let directory = SessionDirectory::new(rig.deps());
        let header = json!({ "cwd": "/ws", "provider": "custom-harness", "model": "harness-model" }).as_object().cloned().expect("header");
        directory.create_with_id(id.clone(), header, json!({})).await.expect("create");
        let handle = directory.open_handle(&id, &CallContext::internal("test")).await.expect("open");

        handle
            .request(CoreRequest {
                method: Method("turn/start"),
                params: json!({ "threadId": id, "opId": "op-stale-1", "input": { "prompt": "turn-1" } }),
                op: Some(OpId::from("op-stale-1")),
                ctx: CallContext::internal("test"),
            })
            .await
            .expect("turn 1");
        turn_ready.notified().await;

        handle
            .request(CoreRequest {
                method: Method("turn/start"),
                params: json!({ "threadId": id, "opId": "op-stale-q1", "input": { "prompt": "carried entry" } }),
                op: Some(OpId::from("op-stale-q1")),
                ctx: CallContext::internal("test"),
            })
            .await
            .expect("queue 1");
        wait_until_notified(&rig.store.committed, handle.stepped(), || handle.queue_durable_counts() == (1, 0)).await;
        queued_ready.notify_one();
        prompt_written.notified().await;

        // Also queue a second entry and prioritize it naming an already-ended `expected_turn_id`:
        // it must not push a send-now signal onto the current turn.
        handle
            .request(CoreRequest {
                method: Method("turn/start"),
                params: json!({ "threadId": id, "opId": "op-stale-q2", "input": { "prompt": "wrong expected turn" } }),
                op: Some(OpId::from("op-stale-q2")),
                ctx: CallContext::internal("test"),
            })
            .await
            .expect("queue 2");
        wait_until_notified(&rig.store.committed, handle.stepped(), || {
            rig.store.records(&id).into_iter().filter(|(_, r)| matches!(r, Record::Queue(q) if q.action == QueueAction::Enqueue)).count() == 2
        })
        .await;
        let q2_id = rig
            .store
            .records(&id)
            .into_iter()
            .filter_map(|(_, r)| match r {
                Record::Queue(q) if q.action == QueueAction::Enqueue => Some(q.qid.as_str().to_owned()),
                _ => None,
            })
            .last()
            .expect("q2 id");
        mixdog_core_api::RunControl::steer(
            handle.as_ref(),
            Some(&TurnId::from("turn-already-ended")),
            json!({ "queuedId": q2_id }),
            OpId::from("op-stale-prio"),
        )
        .expect("prioritize with stale expected turn");
        wait_until_notified(&rig.store.committed, handle.stepped(), || {
            rig.store.records(&id).into_iter().any(|(_, r)| matches!(r, Record::Queue(q) if q.action == QueueAction::Prioritize && q.qid.as_str() == q2_id))
        })
        .await;

        finish_prompt.notify_one();
        wait_until_notified(handle.stepped(), &rig.store.committed, || {
            rig.feeds.frames(id.as_str()).iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "completed")
        })
        .await;
        assert!(!saw_cancel.load(std::sync::atomic::Ordering::SeqCst), "stale send-now signals must never send session/cancel");
        directory.shutdown().await;
    }

    /// Finding 2 regression: when send-now cancels an in-flight prompt (or races a successful reply)
    /// before any update arrived, the prompt's own `Ok` reply still proves it was read and acknowledges
    /// the carried entries (dequeued & committed, never held uncertain).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn acp_send_now_cancelling_acknowledges_prompt_on_reply_and_updates() {
        use mixdog_core_api::ThreadHandle;
        use mixdog_core_api::call::CallContext;
        use mixdog_core_api::call::CoreRequest;
        use mixdog_core_api::ids::Method;
        use mixdog_core_api::ids::OpId;
        use mixdog_core_api::ids::ThreadId;
        use mixdog_core_session::session::RunOutcome;
        use mixdog_core_session::session::SessionDirectory;
        use mixdog_core_session::session::run::DrainRequest;
        use mixdog_core_session::session::run::DrainStage;
        use mixdog_core_session::session::run::Priority;
        use mixdog_core_session::session::testing::Rig;
        use mixdog_store::schema::blob::Slot;
        use mixdog_store::schema::record::QueueAction;
        use mixdog_store::schema::record::Record;

        let _ = mixdog_rt::testing::tokens();
        for stop_reason in ["cancelled", "end_turn"] {
            let rig = Rig::new();
            let id = ThreadId::from(format!("sess-acp-sn-ack-{stop_reason}"));
            let turn_ready = Arc::new(tokio::sync::Notify::new());
            let q1_ready = Arc::new(tokio::sync::Notify::new());
            let prompt_sent = Arc::new(tokio::sync::Notify::new());
            let flushed_called = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let observed_send_now: Arc<std::sync::Mutex<Option<mixdog_core_api::ids::QueuedId>>> = Arc::default();

            rig.set_script(Arc::new({
                let (turn_ready, q1_ready, prompt_sent, flushed_called, observed_send_now) =
                    (turn_ready.clone(), q1_ready.clone(), prompt_sent.clone(), flushed_called.clone(), observed_send_now.clone());
                move |start| {
                    let (turn_ready, q1_ready, prompt_sent, flushed_called, observed_send_now) =
                        (turn_ready.clone(), q1_ready.clone(), prompt_sent.clone(), flushed_called.clone(), observed_send_now.clone());
                    Box::pin(async move {
                        start.port.input_durable().await.expect("input durable");
                        turn_ready.notify_one();
                        q1_ready.notified().await;

                        let drain = DrainRequest { stage: DrainStage::Terminal, max_priority: Priority::Next };
                        let permit = start.port.reserve_steers(drain, None, 1_000, None, start.cancel.clone()).await.expect("reserve").expect("permit");

                        let (session, mut written, _events, _incoming) = interactive_session().await;
                        let surface: Arc<dyn TurnSurface> = Arc::new(start.port.clone());
                        let send_now_slot: Arc<std::sync::Mutex<Option<mixdog_core_api::ids::QueuedId>>> = Arc::default();
                        let mut ctx = test_context(start.cancel.clone());
                        ctx.turn = start.turn.clone();
                        ctx.steer_port = Some(start.port.clone());
                        ctx.send_now = Some(send_now_slot.clone());
                        let hook_flag = flushed_called.clone();
                        ctx.prompt_permit = Some(PromptSteerHandoff::new(
                            permit,
                            Box::new(move |_| {
                                Box::pin(async move {
                                    hook_flag.store(true, std::sync::atomic::Ordering::SeqCst);
                                })
                            }),
                        ));

                        let session_agent = session.clone();
                        let prompt_sent_agent = prompt_sent.clone();
                        let agent = tokio::spawn(async move {
                            let first = written.recv().await.expect("session/prompt");
                            assert_eq!(first["method"], "session/prompt");
                            let prompt_id = first["id"].as_u64().expect("prompt id");
                            prompt_sent_agent.notify_one();

                            // Wait for send-now's `session/cancel` BEFORE emitting any update or reply,
                            // then answer the prompt directly with `stop_reason`.
                            let cancel_msg = written.recv().await.expect("session/cancel");
                            assert_eq!(cancel_msg["method"], "session/cancel");
                            session_agent.take(prompt_ends(prompt_id, stop_reason));
                        });

                        let end = run(&session, surface, hi(), ctx).await;
                        agent.await.expect("agent");
                        assert!(matches!(end, TurnEnd::Completed { .. }), "{stop_reason}: {end:?}");
                        *observed_send_now.lock().unwrap() = send_now_slot.lock().unwrap().take();
                        RunOutcome::Completed(Default::default())
                    })
                }
            }));

            let directory = SessionDirectory::new(rig.deps());
            let header = json!({ "cwd": "/ws", "provider": "custom-harness", "model": "harness-model" }).as_object().cloned().expect("header");
            directory.create_with_id(id.clone(), header, json!({})).await.expect("create");
            let handle = directory.open_handle(&id, &CallContext::internal("test")).await.expect("open");

            handle
                .request(CoreRequest {
                    method: Method("turn/start"),
                    params: json!({ "threadId": id, "opId": format!("op-ack-1-{stop_reason}"), "input": { "prompt": "turn-1" } }),
                    op: Some(OpId::from(format!("op-ack-1-{stop_reason}"))),
                    ctx: CallContext::internal("test"),
                })
                .await
                .expect("turn 1");
            turn_ready.notified().await;

            handle
                .request(CoreRequest {
                    method: Method("turn/start"),
                    params: json!({ "threadId": id, "opId": format!("op-ack-q1-{stop_reason}"), "input": { "prompt": "carried entry" } }),
                    op: Some(OpId::from(format!("op-ack-q1-{stop_reason}"))),
                    ctx: CallContext::internal("test"),
                })
                .await
                .expect("queue q1");
            wait_until_notified(&rig.store.committed, handle.stepped(), || handle.queue_durable_counts() == (1, 0)).await;
            q1_ready.notify_one();
            prompt_sent.notified().await;

            // Enqueue q2 and trigger send-now while q1's prompt has had zero updates yet.
            handle
                .request(CoreRequest {
                    method: Method("turn/start"),
                    params: json!({ "threadId": id, "opId": format!("op-ack-q2-{stop_reason}"), "input": { "prompt": "urgent q2" } }),
                    op: Some(OpId::from(format!("op-ack-q2-{stop_reason}"))),
                    ctx: CallContext::internal("test"),
                })
                .await
                .expect("queue q2");
            wait_until_notified(&rig.store.committed, handle.stepped(), || {
                rig.store.records(&id).into_iter().filter(|(_, r)| matches!(r, Record::Queue(q) if q.action == QueueAction::Enqueue)).count() == 2
            })
            .await;
            let qids: Vec<String> = rig
                .store
                .records(&id)
                .into_iter()
                .filter_map(|(_, r)| match r {
                    Record::Queue(q) if q.action == QueueAction::Enqueue => Some(q.qid.as_str().to_owned()),
                    _ => None,
                })
                .collect();
            let (q1_id, q2_id) = (&qids[0], &qids[1]);

            mixdog_core_api::RunControl::steer(handle.as_ref(), None, json!({ "queuedId": q2_id }), OpId::from(format!("op-ack-prio-{stop_reason}")))
                .expect("prioritize q2");

            wait_until_notified(handle.stepped(), &rig.store.committed, || {
                rig.feeds.frames(id.as_str()).iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "completed")
            })
            .await;

            assert!(flushed_called.load(std::sync::atomic::Ordering::SeqCst), "{stop_reason}: prompt reply must acknowledge carried q1");
            assert_eq!(observed_send_now.lock().unwrap().as_ref().map(|q| q.as_str()), Some(q2_id.as_str()));
            let q1_held = rig.store.records(&id).into_iter().any(|(_, r)| {
                matches!(
                    r,
                    Record::Queue(q)
                        if q.qid.as_str() == q1_id
                            && q.action == QueueAction::Update
                            && matches!(&q.entry, Some(Slot::Inline(v)) if v.get("heldByStop") == Some(&json!(true)))
                )
            });
            assert!(!q1_held, "{stop_reason}: acknowledged prompt must never be held uncertain");
            let q1_committed = rig.store.records(&id).into_iter().any(
                |(_, r)| matches!(r, Record::Item(item) if matches!(&item.body, Slot::Inline(b) if b["role"] == "user" && b["content"] == "carried entry")),
            );
            assert!(q1_committed, "{stop_reason}: carried entry must be committed to transcript");
            directory.shutdown().await;
        }
    }

    /// Finding 4 regression:
    /// (a) While `_session/steering` is pending, the turn's event loop keeps processing `session/update`
    ///     and permission requests without suspending;
    /// (b) An entry `_session/steering` cannot carry in full (e.g. image for an agent without image
    ///     support) is skipped by steering and stays queued for turn-end delivery.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn acp_steering_does_not_block_turn_events_and_skips_unsteerable_entries() {
        use mixdog_core_api::ThreadHandle;
        use mixdog_core_api::call::CallContext;
        use mixdog_core_api::call::CoreRequest;
        use mixdog_core_api::domain::process::OutputStream;
        use mixdog_core_api::domain::process::ProcessEvent;
        use mixdog_core_api::ids::Method;
        use mixdog_core_api::ids::OpId;
        use mixdog_core_api::ids::ThreadId;
        use mixdog_core_session::session::RunOutcome;
        use mixdog_core_session::session::SessionDirectory;
        use mixdog_core_session::session::testing::Rig;

        let _ = mixdog_rt::testing::tokens();

        // (a) Non-blocking event loop while `_session/steering` reply is pending.
        {
            let rig = Rig::new();
            let id = ThreadId::from("sess-acp-steer-nonblocking");
            let prompt_sent = Arc::new(tokio::sync::Notify::new());
            let perm_answered = Arc::new(std::sync::atomic::AtomicBool::new(false));

            rig.set_script(Arc::new({
                let (prompt_sent, perm_answered) = (prompt_sent.clone(), perm_answered.clone());
                move |start| {
                    let (prompt_sent, perm_answered) = (prompt_sent.clone(), perm_answered.clone());
                    Box::pin(async move {
                        start.port.input_durable().await.expect("input durable");
                        let (session, mut written, event_tx, _incoming) = interactive_session().await;
                        session.set_steering_supported(true);
                        let surface: Arc<dyn TurnSurface> = Arc::new(TestApproveSurface::new(approved));
                        let mut ctx = test_context(start.cancel.clone());
                        ctx.turn = start.turn.clone();
                        ctx.steer_port = Some(start.port.clone());

                        let session_agent = session.clone();
                        let prompt_sent_agent = prompt_sent.clone();
                        let perm_answered_agent = perm_answered.clone();
                        let agent = tokio::spawn(async move {
                            let first = written.recv().await.expect("session/prompt");
                            assert_eq!(first["method"], "session/prompt");
                            let prompt_id = first["id"].as_u64().expect("prompt id");
                            prompt_sent_agent.notify_one();

                            // Receive `_session/steering` and intentionally withhold its reply.
                            let steer_req = written.recv().await.expect("_session/steering");
                            assert_eq!(steer_req["method"], "_session/steering");
                            let steer_rpc_id = steer_req["id"].as_u64().expect("steer rpc id");

                            // While steering is still pending, send a permission request: the turn loop
                            // must answer it immediately without blocking on steering.
                            session_agent.take(permission_request(91, "p-while-steering"));
                            let perm_reply = written.recv().await.expect("permission reply while steering pending");
                            assert_eq!(perm_reply["id"], 91, "turn loop must answer permission request while steering is pending: {perm_reply}");
                            perm_answered_agent.store(true, std::sync::atomic::Ordering::SeqCst);

                            // Now resolve `_session/steering` and complete the prompt.
                            let reply = json!({ "jsonrpc": "2.0", "id": steer_rpc_id, "result": { "outcome": "injected" } });
                            let _ = event_tx.send(ProcessEvent::Output { seq: 1, stream: OutputStream::Stdout, bytes: format!("{reply}\n").into_bytes() });
                            session_agent.take(prompt_ends(prompt_id, "end_turn"));
                        });

                        let end = run(&session, surface, hi(), ctx).await;
                        agent.await.expect("agent");
                        assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
                        RunOutcome::Completed(Default::default())
                    })
                }
            }));

            let directory = SessionDirectory::new(rig.deps());
            let header = json!({ "cwd": "/ws", "provider": "custom-harness", "model": "harness-model" }).as_object().cloned().expect("header");
            directory.create_with_id(id.clone(), header, json!({})).await.expect("create");
            let handle = directory.open_handle(&id, &CallContext::internal("test")).await.expect("open");

            handle
                .request(CoreRequest {
                    method: Method("turn/start"),
                    params: json!({ "threadId": id, "opId": "op-nb-1", "input": { "prompt": "turn-1" } }),
                    op: Some(OpId::from("op-nb-1")),
                    ctx: CallContext::internal("test"),
                })
                .await
                .expect("turn 1");
            prompt_sent.notified().await;

            handle
                .request(CoreRequest {
                    method: Method("turn/start"),
                    params: json!({ "threadId": id, "opId": "op-nb-q", "input": { "prompt": "steer while perm arrives" } }),
                    op: Some(OpId::from("op-nb-q")),
                    ctx: CallContext::internal("test"),
                })
                .await
                .expect("queue");

            wait_until_notified(handle.stepped(), &rig.store.committed, || {
                rig.feeds.frames(id.as_str()).iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "completed")
            })
            .await;
            assert!(perm_answered.load(std::sync::atomic::Ordering::SeqCst), "permission request must be handled while steering is pending");
            directory.shutdown().await;
        }

        // (b) Image-only entry for an agent without image support cannot be steered in full and stays queued.
        let steer = mixdog_core_session::session::SteerInput {
            queued_ids: vec![mixdog_core_api::ids::QueuedId::from("q-img-only")],
            content: json!([{ "type": "image", "mimeType": "image/png", "data": "iVBORw0KGgo=" }]),
            text: None,
            mode: mixdog_agent::env::SteerMode::Prompt,
            execution: None,
            submitted_at: None,
            message_id: None,
            originals_missing: 0,
            transcript_meta: Some(json!({ mixdog_agent::message_row::TYPED: true })),
            redelivery: false,
        };
        let blocks = crate::runs::steer_prompt_blocks(&steer, (false, false), &crate::runs::NoAttachments).await;
        assert!(blocks.is_none(), "image-only entry for agent without image support must not be steered: {blocks:?}");
    }

    /// Defect caught: passing raw `ask.name` (`"call_tool"`) instead of the wrapped target tool name caused
    /// `call_tool -> grep` to miss the 20k grep threshold and `call_tool -> read/skill_view` to lose their
    /// aggregate exclusion.
    #[tokio::test]
    async fn budget_tool_name_resolves_call_tool_and_strips_mcp_prefix_for_runtime_budgets() {
        assert_eq!(budget_tool_name("read", &json!({})), "read");
        assert_eq!(budget_tool_name("mcp__plugin_mixdog_mixdog__grep", &json!({})), "grep");
        assert_eq!(budget_tool_name("call_tool", &json!({ "name": "grep", "arguments": {} })), "grep");
        assert_eq!(budget_tool_name("call_tool", &json!({ "name": "  mcp__plugin_mixdog_mixdog__read  " })), "read");
        assert_eq!(budget_tool_name("mcp__plugin_mixdog_mixdog__call_tool", &json!({ "name": "skill_view" })), "skill_view");
        assert_eq!(budget_tool_name("call_tool", &json!({})), "call_tool");

        struct ZeroClock;
        impl mixdog_agent::env::Clock for ZeroClock {
            fn now_ms(&self) -> i64 {
                0
            }
        }
        struct RecordingStore(std::sync::Mutex<Vec<String>>);
        #[async_trait::async_trait]
        impl mixdog_agent::offload::ArtifactStore for RecordingStore {
            async fn persist(&self, content: &str) -> Option<mixdog_agent::offload::Artifact> {
                let mut rows = self.0.lock().unwrap();
                rows.push(content.to_owned());
                let path = format!("/tmp/art-{}.txt", rows.len());
                Some(mixdog_agent::offload::Artifact { display_path: path.clone(), path, lines: content.lines().count().max(1), sha256: "0".repeat(64) })
            }
            async fn preview(&self, content: &str) -> Option<mixdog_agent::offload::Artifact> {
                let path = "/tmp/art-preview.txt".to_owned();
                Some(mixdog_agent::offload::Artifact { display_path: path.clone(), path, lines: content.lines().count().max(1), sha256: "0".repeat(64) })
            }
        }
        let store = Arc::new(RecordingStore(std::sync::Mutex::default()));
        let tokens = mixdog_rt::testing::tokens();
        let calls = Arc::new(mixdog_agent::handed::HandedCalls::new(mixdog_agent::handed::HandedParts {
            tools: mixdog_agent::tools::ToolSet::new(Vec::new()),
            tool_env: mixdog_agent::tools::ToolEnv {
                thread_id: mixdog_protocol::ThreadId::from("t-budget"),
                turn_id: TurnId::from("turn-budget"),
                cwd: mixdog_core_api::domain::common::AbsPath::new(std::env::temp_dir()).expect("abs temp dir"),
                surface: mixdog_core_api::domain::tool::SurfaceKind::Lead,
                io: mixdog_core_api::domain::tool::ToolIo {
                    interactive: tokens.interactive_io,
                    durability: tokens.durability_io,
                    maintenance: tokens.maintenance_io,
                },
                approvals: Arc::new(mixdog_core_api::domain::mock::MockApprovalGate::default()),
                files: Arc::new(mixdog_core_api::domain::mock::MockFileService::default()),
                processes: Arc::new(mixdog_core_api::domain::mock::MockProcessManager::default()),
                progress: Arc::new(mixdog_core_api::domain::mock::MockProgress::default()),
                deadline_of: None,
                notify: None,
                review: None,
            },
            gate: Arc::new(mixdog_agent::env::AllowAll),
            hooks: None,
            guards: Arc::new(mixdog_agent::env::NoGuards),
            reuse: None,
            clock: Arc::new(ZeroClock),
            observer: Arc::new(mixdog_agent::env::NullObserver),
            mcp: None,
            live_cwd: None,
            artifacts: Some(store.clone()),
            images: None,
            failures: None,
            repeat: Default::default(),
            cancel: CancellationToken::new(),
            slot: None,
            asks: None,
            limits: None,
            hidden_agent: false,
            vision: None,
            reactions: None,
        }));

        let gated = gated_session().await;
        let surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, None));
        let (launched, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut ctx = test_context(CancellationToken::new());
        ctx.calls = Some(calls);
        let mut reply = Reply {
            session: &gated.session,
            surface,
            context: &ctx,
            replying: false,
            cwd: String::new(),
            epoch: 0,
            text: None,
            blank: String::new(),
            reasoning: None,
            calls: HashMap::new(),
            order: Vec::new(),
            late: 0,
            last_text: String::new(),
            standalone_text_pending: false,
            text_attached_to_call: false,
            marked: None,
            model_time: ModelTime::starting(0),
            handed: 0,
            running: 0,
            planning: 0,
            launches: Vec::new(),
            launched,
            stop: CancellationToken::new(),
            release: CancellationToken::new(),
            shown: HashSet::new(),
            reports: HashSet::new(),
            listed: None,
            tools_digest: None,
            said: String::new(),
            differ: LineDiffer::new(),
            seen_context: None,
            window: None,
            occupancy: None,
            step_usage: StepUsage::Idle,
            appended: 0,
            batch_inline_chars: mixdog_agent::offload::MESSAGE_MAX,
            mid_turn_compact: None,
            saw_live_usage: false,
            mid_turn_disabled: false,
            withheld_tool_results: Vec::new(),
            cost: None,
            held: None,
            draft: Draft::default(),
            pending_user_input_tasks: Vec::new(),
            turn_end: CancellationToken::new(),
        };

        // `call_tool -> read` stays inline and excluded from aggregate even when batch_inline_chars is already at 200k.
        let read_body = "r".repeat(35_000);
        let (tx, rx) = tokio::sync::oneshot::channel();
        assert!(reply.send_answer(tx, "call_tool", &json!({ "name": "read" }), crate::mcp::result_text(read_body.clone(), false)).await);
        let sent = rx.await.expect("read answer");
        assert_eq!(sent["content"][0]["text"].as_str(), Some(read_body.as_str()));
        assert_eq!(reply.batch_inline_chars, mixdog_agent::offload::MESSAGE_MAX);

        // `call_tool -> grep` with 25k chars offloads at grep's 20k threshold (not call_tool's 50k default).
        reply.batch_inline_chars = 0;
        let grep_body = "g".repeat(25_000);
        let (tx, rx) = tokio::sync::oneshot::channel();
        assert!(reply.send_answer(tx, "call_tool", &json!({ "name": "grep" }), crate::mcp::result_text(grep_body, false)).await);
        let sent = rx.await.expect("grep answer");
        assert!(
            sent["content"][0]["text"].as_str().unwrap_or_default().starts_with(mixdog_agent::offload::OFFLOAD_PREFIX),
            "call_tool -> grep > 20k must offload: {sent}"
        );
        assert_eq!(store.0.lock().unwrap().len(), 1);
    }

    /// Defect caught: tool answers delivered before the turn's first live `usage_update` accumulated into
    /// `appended` and were not cleared when the first live reading arrived, double-counting those tokens.
    #[tokio::test]
    async fn first_live_usage_clears_pre_live_appended_without_double_counting() {
        let gated = gated_session().await;
        let surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, None));
        let (launched, _rx) = tokio::sync::mpsc::unbounded_channel();
        let ctx = test_context(CancellationToken::new());
        let mut reply = Reply {
            session: &gated.session,
            surface,
            context: &ctx,
            replying: false,
            cwd: String::new(),
            epoch: 0,
            text: None,
            blank: String::new(),
            reasoning: None,
            calls: HashMap::new(),
            order: Vec::new(),
            late: 0,
            last_text: String::new(),
            standalone_text_pending: false,
            text_attached_to_call: false,
            marked: None,
            model_time: ModelTime::starting(0),
            handed: 0,
            running: 1,
            planning: 0,
            launches: Vec::new(),
            launched,
            stop: CancellationToken::new(),
            release: CancellationToken::new(),
            shown: HashSet::new(),
            reports: HashSet::new(),
            listed: None,
            tools_digest: None,
            said: String::new(),
            differ: LineDiffer::new(),
            seen_context: None,
            window: None,
            occupancy: None,
            step_usage: StepUsage::Idle,
            appended: 0,
            batch_inline_chars: 0,
            mid_turn_compact: None,
            saw_live_usage: false,
            mid_turn_disabled: false,
            withheld_tool_results: Vec::new(),
            cost: None,
            held: None,
            draft: Draft::default(),
            pending_user_input_tasks: Vec::new(),
            turn_end: CancellationToken::new(),
        };

        // 1. With `occupancy == None` and `StepUsage::Idle`, `launch_ended` records the delivered answer in `appended`,
        // and the first quiet live reading clears it to 0 instead of double-counting it.
        let (tx, _rx) = tokio::sync::oneshot::channel();
        let ask = ToolAsk { name: "read".into(), arguments: json!({}), received: tokio::time::Instant::now(), answer: tx };
        let finished = LaunchedResult {
            row: rows::tool_result(new_item_id(), "c1", "x".repeat(4_000), false, None),
            skill_bodies: Vec::new(),
            committed: None,
            reply: Some(LaunchedAnswer { ask, answer: crate::mcp::result_text("x".repeat(4_000), false), aborted: false }),
        };
        reply.launch_ended(finished).await.expect("launch_ended");
        assert!(reply.appended > 0, "delivered answer is tracked so delayed first_live rounds can include it");
        reply.context_reported(&Value::Null, Some((1, ContextUse { used: 101_000, size: 256_000 })), true).await.expect("first live usage");
        assert!(reply.saw_live_usage);
        assert_eq!(reply.appended, 0, "first quiet live usage in Idle must clear pre-live appended to 0");

        // 2. With pre-live carryover `occupancy == Some(100_000)` and `saw_live_usage == false`, the first quiet live
        // reading in `StepUsage::Idle` clears `appended` to 0 instead of keeping stale delta.
        reply.saw_live_usage = false;
        reply.step_usage = StepUsage::Idle;
        reply.occupancy = Some(100_000);
        reply.appended = 6_000;
        reply.context_reported(&Value::Null, Some((2, ContextUse { used: 101_000, size: 256_000 })), true).await.expect("first live usage carryover");
        assert!(reply.saw_live_usage);
        assert_eq!(reply.appended, 0, "first live usage reading must reset pre-live appended to 0");
    }

    /// Defect caught: ACP `plan` updates with >50 items or >200-char entries failed `todo set` as an error card,
    /// and empty `plan` updates left stale steps in Mixdog's `todo` list instead of clearing it.
    #[tokio::test]
    async fn sanitize_plan_clamps_limits_and_empty_plan_clears_handed_todo() {
        let mut raw_items = Vec::new();
        for i in 0..60 {
            let content = if i == 0 { "a".repeat(250) } else { format!("step {i}") };
            raw_items.push(json!({ "content": content, "status": "pending" }));
        }
        raw_items.push(json!({ "content": "   \n  ", "status": "pending" }));
        raw_items.insert(2, json!({ "content": "step 1", "status": "completed" }));
        let (sanitized, _text, is_empty) = sanitize_plan(json!({ "op": "set", "items": raw_items }));
        assert!(!is_empty);
        let items = sanitized["items"].as_array().expect("items");
        assert_eq!(items.len(), MAX_PLAN_ITEMS, "clamped to 50 items");
        assert_eq!(items[0]["content"].as_str().expect("first").chars().count(), MAX_PLAN_ITEM_CHARS, "truncated to 200 chars");
        assert!(items[0]["content"].as_str().expect("first").ends_with('…'));

        let (_, _, empty_flag) = sanitize_plan(json!({ "op": "set", "items": [{ "content": "   ", "status": "pending" }] }));
        assert!(empty_flag);

        // Verify `clear_handed_todo` clears an existing populated `TodoTool` store cleanly.
        struct ZeroClock;
        impl mixdog_agent::env::Clock for ZeroClock {
            fn now_ms(&self) -> i64 {
                0
            }
        }
        struct MemoryTodoStore(std::sync::Mutex<mixdog_tools::state::todo::TodoList>);
        #[async_trait::async_trait]
        impl mixdog_tools::state::todo::TodoStore for MemoryTodoStore {
            async fn read(&self, _thread: &mixdog_protocol::ThreadId) -> mixdog_tools::state::todo::TodoList {
                self.0.lock().unwrap().clone()
            }
            async fn update(&self, _thread: &mixdog_protocol::ThreadId, f: &mut mixdog_tools::state::todo::TodoEdit<'_>) -> Result<(), String> {
                let mut guard = self.0.lock().unwrap();
                let next = f(&guard)?;
                *guard = next;
                Ok(())
            }
            fn note_user_wait(&self, _thread: &mixdog_protocol::ThreadId) {}
            fn user_waiting(&self, _thread: &mixdog_protocol::ThreadId) -> bool {
                false
            }
            fn turn_started(&self, _thread: &mixdog_protocol::ThreadId) {}
        }
        let store = Arc::new(MemoryTodoStore(std::sync::Mutex::default()));
        let tools = mixdog_agent::tools::ToolSet::new(vec![Arc::new(mixdog_tools::state::todo::TodoTool::new(store.clone()))]);
        let tokens = mixdog_rt::testing::tokens();
        let calls = Arc::new(mixdog_agent::handed::HandedCalls::new(mixdog_agent::handed::HandedParts {
            tools,
            tool_env: mixdog_agent::tools::ToolEnv {
                thread_id: mixdog_protocol::ThreadId::from("t-plan"),
                turn_id: TurnId::from("turn-plan"),
                cwd: mixdog_core_api::domain::common::AbsPath::new(std::env::temp_dir()).expect("abs temp dir"),
                surface: mixdog_core_api::domain::tool::SurfaceKind::Lead,
                io: mixdog_core_api::domain::tool::ToolIo {
                    interactive: tokens.interactive_io,
                    durability: tokens.durability_io,
                    maintenance: tokens.maintenance_io,
                },
                approvals: Arc::new(mixdog_core_api::domain::mock::MockApprovalGate::default()),
                files: Arc::new(mixdog_core_api::domain::mock::MockFileService::default()),
                processes: Arc::new(mixdog_core_api::domain::mock::MockProcessManager::default()),
                progress: Arc::new(mixdog_core_api::domain::mock::MockProgress::default()),
                deadline_of: None,
                notify: None,
                review: None,
            },
            gate: Arc::new(mixdog_agent::env::AllowAll),
            hooks: None,
            guards: Arc::new(mixdog_agent::env::NoGuards),
            reuse: None,
            clock: Arc::new(ZeroClock),
            observer: Arc::new(mixdog_agent::env::NullObserver),
            mcp: None,
            live_cwd: None,
            artifacts: None,
            images: None,
            failures: None,
            repeat: Default::default(),
            cancel: CancellationToken::new(),
            slot: None,
            asks: None,
            limits: None,
            hidden_agent: false,
            vision: None,
            reactions: None,
        }));

        // Populate with sanitized 50-item plan (verifies `todo set` accepts sanitized output without error).
        let set_outcome = calls.call_by(ToolCall { id: "p-set".into(), name: "todo".into(), arguments: sanitized, native_type: None }, None).await;
        assert!(!set_outcome.failed, "sanitized plan must succeed in todo set: {}", set_outcome.message.text());
        assert_eq!(store.0.lock().unwrap().phases.iter().map(|p| p.tasks.len()).sum::<usize>(), MAX_PLAN_ITEMS);

        // Clearing via empty plan empties the store cleanly.
        let cleared = clear_handed_todo(&calls, "p-clear", "todo").await;
        assert_eq!(cleared, "todo: empty");
        assert_eq!(store.0.lock().unwrap().phases.iter().map(|p| p.tasks.len()).sum::<usize>(), 0);
    }

    /// Defect caught: mid-stream storage failures (`RunError::NotApplied` / `RunError::Closed`) hit `Ended::Surface`
    /// and silently turned into `TurnEnd::Interrupted` instead of surfacing `acp-save-failed`.
    #[tokio::test]
    async fn mid_stream_surface_storage_failure_returns_save_failed_instead_of_interrupted() {
        for (err, expect_failed) in [(RunError::NotApplied, true), (RunError::Closed, true), (RunError::Cancelled, false)] {
            let gated = gated_session().await;
            let text = agent_says(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "hello" } }));
            let call = agent_says(json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "tc-fail",
                "title": "Run",
                "kind": "execute",
                "status": "in_progress",
            }));
            let feeder = gated.reply_to_next_prompt(vec![text, call, prompt_ends(1, "end_turn")]);
            let surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, Some(err.clone())));
            let end = run(&gated.session, surface, hi(), test_context(CancellationToken::new())).await;
            feeder.await.expect("feeder");
            if expect_failed {
                assert!(
                    matches!(&end, TurnEnd::Failed { message, notice: Some(n), .. } if message.contains("could not be saved") && n.code == "acp-save-failed"),
                    "expected acp-save-failed for {err:?}, got {end:?}"
                );
            } else {
                assert!(matches!(&end, TurnEnd::Interrupted), "expected Interrupted for Cancelled, got {end:?}");
            }
        }
    }

    #[derive(Clone, Default)]
    struct CommitCaptureSurface {
        commits: Arc<std::sync::Mutex<Vec<Value>>>,
    }

    #[async_trait::async_trait]
    impl TurnSurface for CommitCaptureSurface {
        async fn item_started(&self, _: ThreadItem) -> Result<(), RunError> {
            Ok(())
        }
        async fn delta(&self, _: ItemId, _: String) -> Result<(), RunError> {
            Ok(())
        }
        async fn text_settled(&self, _: ItemId) -> Result<(), RunError> {
            Ok(())
        }
        async fn reasoning_delta(&self, _: ItemId, _: String) -> Result<(), RunError> {
            Ok(())
        }
        async fn reasoning_completed(&self, _: ItemId, _: String) -> Result<(), RunError> {
            Ok(())
        }
        async fn commit(&self, item: mixdog_core_session::session::ItemCommit) -> Result<(), RunError> {
            self.commits.lock().unwrap().push(item.body);
            Ok(())
        }
        async fn notice(&self, _: String, _: bool) -> Result<(), RunError> {
            Ok(())
        }
        async fn usage(&self, _: TurnUsage) -> Result<(), RunError> {
            Ok(())
        }
        async fn draft(&self, _: Value) -> Result<(), RunError> {
            Ok(())
        }
        async fn save_header(&self, _: HeaderChange) -> Result<(), RunError> {
            Ok(())
        }
        async fn approve(&self, _: ApprovalAsk) -> ApprovalResolution {
            ApprovalResolution::Unavailable { at: 0 }
        }
        async fn stage(&self, _: &str) -> Result<(), RunError> {
            Ok(())
        }
        async fn compact_event(&self, _: crate::surface::CompactEvent) -> Result<(), RunError> {
            Ok(())
        }
        async fn call_mark(&self, _: CallMark) -> Result<(), RunError> {
            Ok(())
        }
        fn call_epoch(&self) -> u64 {
            0
        }
        fn closing(&self) -> Arc<dyn TurnSurface> {
            Arc::new(self.clone())
        }
    }

    #[tokio::test]
    async fn turn_call_ids_stay_unique_across_same_session_and_rollover_segments() {
        let session_a = gated_session().await;
        let session_b = gated_session().await;
        let shared = TurnCallIds::default();
        let surface = CommitCaptureSurface::default();

        let segment_updates = |prompt_id: u64| {
            vec![
                agent_says(json!({ "sessionUpdate": "plan", "entries": [{ "content": "Work", "status": "in_progress" }] })),
                agent_says(json!({
                    "sessionUpdate": "tool_call",
                    "toolCallId": "tc-1",
                    "title": "Run",
                    "kind": "execute",
                    "status": "completed",
                    "content": [{ "type": "content", "content": { "type": "text", "text": "ok" } }],
                })),
                prompt_ends(prompt_id, "end_turn"),
            ]
        };

        // Segment 1 on session_a, Segment 2 on session_a (after finish_detach wiped Routing::issued),
        // and Segment 3 on fresh session_b (simulating mid-turn rollover).
        for (gated, prompt_id) in [(&session_a, 1), (&session_a, 2), (&session_b, 1)] {
            let feeder = gated.reply_to_next_prompt(segment_updates(prompt_id));
            let mut ctx = test_context(CancellationToken::new());
            ctx.call_ids = shared.clone();
            let end = run(&gated.session, Arc::new(surface.clone()), hi(), ctx).await;
            feeder.await.expect("feeder");
            assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
        }

        let commits = surface.commits.lock().unwrap().clone();
        let call_ids: Vec<String> =
            commits.iter().filter_map(|body| body["toolCalls"].as_array()).flatten().filter_map(|call| call["id"].as_str().map(str::to_owned)).collect();
        let result_ids: Vec<String> = commits.iter().filter_map(|body| body["toolCallId"].as_str().map(str::to_owned)).collect();

        assert_eq!(call_ids.len(), 6, "expected 3 plans + 3 native calls across 3 segments: {call_ids:?}");
        assert_eq!(result_ids.len(), 6, "expected 6 tool results across 3 segments: {result_ids:?}");
        assert_eq!(call_ids.iter().collect::<HashSet<_>>().len(), call_ids.len(), "every assistant tool call id must be unique: {call_ids:?}");
        assert_eq!(result_ids.iter().collect::<HashSet<_>>().len(), result_ids.len(), "every tool result id must be unique: {result_ids:?}");
        assert_eq!(call_ids.iter().collect::<HashSet<_>>(), result_ids.iter().collect::<HashSet<_>>());

        // Handed synthetic ids also advance monotonically across segments and rollovers.
        let h1 = shared.issue_handed(&session_a.session, "t-1", 0);
        let h2 = shared.issue_handed(&session_b.session, "t-1", 0);
        assert_ne!(h1, h2, "handed call ids must not collide across rollover sessions");
        assert_eq!(h1, "t-1.mixdog-1");
        assert_eq!(h2, "t-1.mixdog-2");
    }

    #[tokio::test]
    async fn result_updated_avoids_collision_with_earlier_segment_call_id() {
        let gated = gated_session().await;
        let shared = TurnCallIds::default();
        let surface = CommitCaptureSurface::default();

        // Segment 1 (epoch 0): native call `read.update-1` emits `t-1.read.update-1`.
        let feeder1 = gated.reply_to_next_prompt(vec![
            agent_says(json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "read.update-1",
                "title": "Read",
                "kind": "read",
                "status": "completed",
                "content": [{ "type": "content", "content": { "type": "text", "text": "first" } }],
            })),
            prompt_ends(1, "end_turn"),
        ]);
        let mut ctx1 = test_context(CancellationToken::new());
        ctx1.call_ids = shared.clone();
        let end1 = run(&gated.session, Arc::new(surface.clone()), hi(), ctx1).await;
        feeder1.await.expect("feeder1");
        assert!(matches!(end1, TurnEnd::Completed { .. }), "{end1:?}");

        // Segment 2 (epoch 0, after finish_detach cleared Routing::issued): native call `read` completes and then
        // receives a changed result (`result_updated`), which must not reuse `t-1.read.update-1`; a subsequent native
        // call `read.update-2` must also avoid the claimed update id.
        let feeder2 = gated.reply_to_next_prompt(vec![
            agent_says(json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "read",
                "title": "Read",
                "kind": "read",
                "status": "completed",
                "content": [{ "type": "content", "content": { "type": "text", "text": "v1" } }],
            })),
            agent_says(json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "read",
                "status": "completed",
                "content": [{ "type": "content", "content": { "type": "text", "text": "v2" } }],
            })),
            agent_says(json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "read.update-2",
                "title": "Read",
                "kind": "read",
                "status": "completed",
                "content": [{ "type": "content", "content": { "type": "text", "text": "third" } }],
            })),
            prompt_ends(2, "end_turn"),
        ]);
        let mut ctx2 = test_context(CancellationToken::new());
        ctx2.call_ids = shared.clone();
        let end2 = run(&gated.session, Arc::new(surface.clone()), hi(), ctx2).await;
        feeder2.await.expect("feeder2");
        assert!(matches!(end2, TurnEnd::Completed { .. }), "{end2:?}");

        let commits = surface.commits.lock().unwrap().clone();
        let call_ids: Vec<String> =
            commits.iter().filter_map(|body| body["toolCalls"].as_array()).flatten().filter_map(|call| call["id"].as_str().map(str::to_owned)).collect();
        let result_ids: Vec<String> = commits.iter().filter_map(|body| body["toolCallId"].as_str().map(str::to_owned)).collect();

        assert_eq!(call_ids.len(), 4, "expected 4 assistant tool calls: {call_ids:?}");
        assert_eq!(result_ids.len(), 4, "expected 4 tool results: {result_ids:?}");
        assert_eq!(call_ids[0], "t-1.read.update-1");
        assert_eq!(call_ids[1], "t-1.read");
        assert_eq!(call_ids[2], "t-1.read.update-2", "result_updated must advance past already-issued t-1.read.update-1: {call_ids:?}");
        assert_ne!(call_ids[3], call_ids[2], "subsequent call must avoid claimed update id: {call_ids:?}");
        assert_eq!(call_ids.iter().collect::<HashSet<_>>().len(), call_ids.len(), "all assistant call ids must be unique: {call_ids:?}");
        assert_eq!(result_ids.iter().collect::<HashSet<_>>().len(), result_ids.len(), "all tool result ids must be unique: {result_ids:?}");
        assert_eq!(call_ids.iter().collect::<HashSet<_>>(), result_ids.iter().collect::<HashSet<_>>());
    }

    fn plan_context() -> TurnContext {
        let mut ctx = test_context(CancellationToken::new());
        ctx.mid_turn_compaction = Some(MidTurnCompaction {
            trigger: Arc::new(|_| Some(250_000)),
            after_rollover: false,
            left_behind: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        });
        ctx
    }

    fn reply_with_plan<'a>(
        session: &'a Arc<AgentSession>,
        surface: Arc<dyn TurnSurface>,
        context: &'a TurnContext,
        launched: tokio::sync::mpsc::UnboundedSender<LaunchedResult>,
    ) -> Reply<'a> {
        Reply {
            session,
            surface,
            context,
            replying: false,
            cwd: String::new(),
            epoch: 0,
            text: None,
            blank: String::new(),
            reasoning: None,
            calls: HashMap::new(),
            order: Vec::new(),
            late: 0,
            last_text: String::new(),
            standalone_text_pending: false,
            text_attached_to_call: false,
            marked: None,
            model_time: ModelTime::starting(0),
            handed: 0,
            running: 1,
            planning: 1,
            launches: Vec::new(),
            launched,
            stop: CancellationToken::new(),
            release: CancellationToken::new(),
            shown: HashSet::new(),
            reports: HashSet::new(),
            listed: None,
            tools_digest: None,
            said: String::new(),
            differ: LineDiffer::new(),
            seen_context: None,
            window: None,
            occupancy: None,
            step_usage: StepUsage::Idle,
            appended: 0,
            batch_inline_chars: 0,
            mid_turn_compact: None,
            saw_live_usage: false,
            mid_turn_disabled: false,
            withheld_tool_results: Vec::new(),
            cost: None,
            held: None,
            draft: Draft::default(),
            pending_user_input_tasks: Vec::new(),
            turn_end: CancellationToken::new(),
        }
    }

    #[tokio::test]
    async fn rollover_requires_the_pending_plan_result_even_on_stop_or_withdrawal() {
        for (withdrawn, stopped) in [(false, false), (true, false), (false, true)] {
            let gated = gated_session().await;
            let ctx = plan_context();
            let probe = CloseProbeSurface::new(None, Some(if stopped { RunError::Cancelled } else { RunError::NotApplied }));
            let surface: Arc<dyn TurnSurface> = Arc::new(probe.clone());
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let mut reply = reply_with_plan(&gated.session, surface.clone(), &ctx, tx.clone());
            let cancel = ctx.cancel.clone();
            reply.launches.push(mixdog_rt::spawn("test.plan", TaskClass::Work, async move {
                if stopped {
                    cancel.cancel();
                }
                let row = rows::tool_result(new_item_id(), "plan-id", "saved".to_owned(), false, None);
                tx.send(LaunchedResult { row, skill_bodies: Vec::new(), committed: None, reply: None }).unwrap();
            }));
            let ended = if withdrawn {
                Ended::CompactionWithdrawn(Value::Null)
            } else {
                Ended::Compact(crate::runs::Due { used: 260_687, trigger: 250_000 }, 1_048_576, Value::Null)
            };
            let (_, stream) = gated.session.attach(false);
            let end = finish_turn(&mut reply, ended, None, stream, &mut rx, 0, 0).await;
            if stopped {
                assert!(matches!(end, TurnEnd::Interrupted), "{end:?}");
                assert_eq!(probe.events(), ["closing_commit:saved"]);
            } else {
                assert!(matches!(end, TurnEnd::Failed { .. }), "{end:?}");
            }
            assert!(ctx.mid_turn_compaction.as_ref().unwrap().left_behind.load(std::sync::atomic::Ordering::SeqCst));
        }
    }

    #[tokio::test]
    async fn in_flight_plan_write_does_not_skip_armed_compaction() {
        let gated = gated_session().await;
        let ctx = plan_context();
        let (launched, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut reply = reply_with_plan(&gated.session, Arc::new(CloseProbeSurface::new(None, None)), &ctx, launched);

        // An internal plan write (`running == 1 && planning == 1`) is not work the agent waits on:
        // a high usage_update must enter Armed, not jump straight to Trigger.
        reply.context_reported(&json!({}), Some((1, ContextUse { used: 260_687, size: 1_048_576 })), true).await.expect("plan-only usage_update");
        assert!(
            matches!(reply.mid_turn_compact, Some(MidTurnCompact::Armed { .. })),
            "in-flight plan write must arm instead of triggering: {:?}",
            reply.mid_turn_compact
        );

        // First real tool round starts while the plan write is still in flight (`running == 2, planning == 1`):
        // Armed transitions to Observing(settled=false), and when that real tool ends (`running == 1, planning == 1`),
        // settle_observing_if_quiet must settle it and allow the next MCP call gate (`is_quiet`) to roll over.
        reply.running = 2;
        reply.note_mid_turn_tool_activity();
        assert!(matches!(reply.mid_turn_compact, Some(MidTurnCompact::Observing { settled: false, .. })));
        assert!(!reply.is_quiet(), "real tool in flight is not quiet");
        reply.running = 1;
        reply.settle_observing_if_quiet();
        assert!(
            matches!(reply.mid_turn_compact, Some(MidTurnCompact::Observing { settled: true, .. })),
            "ending the real tool while a plan write remains in flight must settle Observing: {:?}",
            reply.mid_turn_compact
        );
        assert!(reply.is_quiet(), "plan-only activity must stay quiet for the next-tool rollover gate");
        reply.context_reported(&json!({}), Some((2, ContextUse { used: 265_000, size: 1_048_576 })), true).await.expect("confirming usage_update");
        assert!(
            matches!(reply.mid_turn_compact, Some(MidTurnCompact::Confirmed { .. })),
            "confirming high usage after Observing must enter Confirmed: {:?}",
            reply.mid_turn_compact
        );
        assert!(reply.is_quiet(), "Confirmed rollover gate must trigger even while a plan write is still in flight");

        // Once a real handed call is in flight (`running == 1 && planning == 0`), a high usage_update jumps to Trigger.
        reply.mid_turn_compact = None;
        reply.planning = 0;
        reply.context_reported(&json!({}), Some((3, ContextUse { used: 260_687, size: 1_048_576 })), true).await.expect("real-call usage_update");
        assert!(
            matches!(reply.mid_turn_compact, Some(MidTurnCompact::Trigger { .. })),
            "in-flight handed call must jump straight to Trigger: {:?}",
            reply.mid_turn_compact
        );
    }
}
