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
    Interrupted,
    Failed {
        message: String,
        code: Option<i64>,
        /// The agent itself reported the failure for the prompt (its error answer or its notice), as against one of
        /// the turn's own (the process ended, a step before the prompt failed).
        reported: bool,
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
    /// The header change that records the agent's session with the conversation. It is saved once the prompt is
    /// written to the agent and never before: a session is recorded only as holding what the prompt carried to it.
    pub record: Option<HeaderChange>,
    /// The window the user selected for the session, below the agent's own: it sets the effective window and the
    /// compaction boundary, and the agent's reports move only the raw window.
    pub selected_window: Option<u64>,
    /// The session's attachments, used to resolve `AttachmentRef` parts in mid-turn steers and tool results.
    pub attachments: Option<Arc<dyn crate::runs::Attachments>>,
    /// Where the pictures the agent shows are kept; `None` for a turn whose pictures are shown nowhere.
    pub pictures: Option<Pictures>,
    /// The session's conversation transcript writer for mid-turn assistant text and human steers.
    pub transcript: Option<TurnTranscript>,
    /// Set once the turn emits any visible output (text, reasoning, tool call, image card, or visible row).
    pub output_produced: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// Live automatic compaction policy for mid-turn `usage_update` readings; `None` when mid-turn compaction is off.
    pub mid_turn_compaction: Option<MidTurnCompaction>,
    /// Slot for an outer turn loop that may continue after this round (steers, completion reminder, Stop hook):
    /// a normal completion hands its trailing assistant commit here instead of committing before the outer loop decides.
    pub defer_final: Option<Arc<std::sync::Mutex<Option<ItemCommit>>>>,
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

fn hex_val(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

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
        let stage = if matches!(end, TurnEnd::Failed { .. } | TurnEnd::Refused { .. }) { "error" } else { "done" };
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

/// A call of a Mixdog tool the agent made, as far as it got.
type Running = std::pin::Pin<Box<dyn std::future::Future<Output = Handed> + Send>>;

struct LaunchedAnswer {
    ask: ToolAsk,
    answer: Value,
    due: Due,
    handed_off: bool,
    aborted: bool,
}

/// Result of a finished launched call, handed back to the turn loop so its row is committed and (for MCP tool calls)
/// its answer is delivered with mid-turn steers once all concurrent calls finish.
struct LaunchedResult {
    row: ItemCommit,
    /// Loaded `<skill>` bodies returned by `Skill` / `skill_view` calls, committed as sourced `Source::Skill` rows.
    skill_bodies: Vec<String>,
    /// Signaled once `row` is durably committed, so a detached background task amends it strictly after commit.
    committed: Option<tokio::sync::oneshot::Sender<()>>,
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
}

fn image_output_for<'a>(session: &AgentSession, fit: &'a dyn mixdog_core_api::domain::ext::ToolImageFitter) -> crate::mcp::ImageOutput<'a> {
    crate::mcp::ImageOutput {
        supports_images: session.images,
        max_raw_bytes: session.preset.quirks.mcp_max_output_bytes,
        max_inline_text_bytes: session.preset.quirks.max_inline_text_bytes,
        fit,
    }
}

fn is_user_input_tool(name: &str, arguments: &Value) -> bool {
    let target = if name == "call_tool" { arguments.get("name").and_then(Value::as_str).map_or(name, mixdog_js::js_trim) } else { name };
    matches!(target, "ask_user" | "handoff_user")
}

impl Launch {
    /// Runs the call until `due` where there is one, its tool's own hold ending by then, and hands the turn its result
    /// row and answer: its result; for a call not over by then, or one the turn ends without, the answer that it goes
    /// on as a background task, no longer the turn's; for one the session's loss or the turn's stop ended where it was
    /// (an approval it waits on included), that.
    async fn run(self, due: Due) {
        let Self { ask, id, handover, calls, session, coordinate_space, attachments, cwd, stop, release, ended, fit } = self;
        let call = ToolCall { id: id.clone(), name: ask.name.clone(), arguments: ask.arguments.clone(), native_type: None };
        let held = calls.clone();
        let mut running: Running = Box::pin(async move { held.call_by_in_space(call, due.hold, coordinate_space).await });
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
        let (row, skill_bodies, committed, answer, handed_off, aborted) = match over {
            Ok(outcome) => {
                let skill_bodies = if is_skill_call(&ask.name, &ask.arguments) {
                    outcome.follow_ups.iter().filter(|text| text.trim_start().starts_with("<skill>")).cloned().collect()
                } else {
                    Vec::new()
                };
                let fallback = crate::runs::NoAttachments;
                let attachments: &dyn crate::runs::Attachments = attachments.as_deref().unwrap_or(&fallback);
                let answer = crate::mcp::rendered(&outcome, &ask.name, image_output, attachments, artifacts.as_deref()).await;
                (rows::tool_message(new_item_id(), &outcome.message), skill_bodies, None, answer, false, false)
            }
            Err(Some(text)) => {
                drop(running);
                (
                    rows::tool_result(new_item_id(), &id, text.to_owned(), true, None),
                    Vec::new(),
                    None,
                    crate::mcp::result_text(text.to_owned(), true),
                    false,
                    true,
                )
            }
            Err(None) => {
                calls.let_go(&id).await;
                let result_iid = new_item_id();
                let (committed_tx, pending) = if is_user_input_tool(&ask.name, &ask.arguments) {
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    (Some(tx), Some((result_iid.clone(), rx)))
                } else {
                    (None, None)
                };
                let task = keep(&handover, &cwd, &ask.name, (calls, id.clone(), pending), (image_output, fit.clone()), attachments, artifacts, running);
                session.keep_call(ask.name.clone(), ask.arguments.clone(), task.clone());
                let text = crate::mcp::kept(&ask.name, &task);
                let row = if committed_tx.is_some() {
                    rows::tool_result_pending(result_iid, &id, text.clone())
                } else {
                    rows::tool_result(result_iid, &id, text.clone(), false, None)
                };
                (row, Vec::new(), committed_tx, crate::mcp::result_text(text, false), true, false)
            }
        };
        let _ = ended.send(LaunchedResult { row, skill_bodies, committed, reply: Some(LaunchedAnswer { ask, answer, due, handed_off, aborted }) });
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
    let tool_name = tool.to_owned();
    let job = NewJob {
        operation: tool.to_owned(),
        owner: JobOwner { caller_session_id: Some(handed.thread.as_str().to_owned()), ..JobOwner::default() },
        cancel: Some(Arc::new(move || stop.abort())),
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
}

/// State of mid-turn compaction when a live `usage_update` reaches Mixdog's trigger.
#[derive(Clone, Copy, Debug)]
enum MidTurnCompact {
    /// Context crossed the trigger while quiet; wait to see whether the agent finishes (`Incoming::Response`) or starts new work.
    Armed { due: crate::runs::Due, effective_window: u64 },
    /// Work was open when the trigger was crossed, or new work began after arming; roll over at the next provably quiet point.
    Trigger { due: crate::runs::Due, effective_window: u64 },
    /// Quiet point reached: `session/cancel` was sent and the loop is observing updates until the agent answers the prompt.
    Cancelling { due: crate::runs::Due, effective_window: u64 },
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
    /// The step the spinner was last told of.
    marked: Option<CallMark>,
    model_time: ModelTime,
    plans: u64,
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
    /// Pictures the agent's messages showed.
    pictures: u64,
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
    /// The estimated tokens of the tool answers handed to the agent since that occupancy was told: what its next
    /// request holds beyond the reading.
    appended: u64,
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
    /// The last text chunk, held back while it has the form of the agent's notice of a failure of its own: the prompt's
    /// end tells whether it is one, and anything the agent sends after it shows it as the reply's.
    held: Option<String>,
    draft: Draft,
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
fn rejection(options: &[(String, String)]) -> Option<String> {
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

fn outcome(option: Option<String>) -> Value {
    match option {
        Some(option) => json!({ "outcome": { "outcome": "selected", "optionId": option } }),
        None => json!({ "outcome": { "outcome": "cancelled" } }),
    }
}

/// What a tool answer adds to the agent's context: the session's token estimate of its text blocks, as a provider
/// session's pre-send pass prices what was appended since its last reading.
fn answer_tokens(answer: &Value) -> u64 {
    let blocks = answer.get("content").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    blocks.iter().filter_map(|block| block.get("text").and_then(Value::as_str)).map(mixdog_js::token_estimate::estimate_tokens).sum()
}

/// The cost reported by a `usage_update` when given in USD.
fn cost_of(update: &Value) -> Option<UsdTicks> {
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
            if is_live && context.used > 0 {
                // The reading is of a request the agent made with every answer handed to it before.
                self.appended = 0;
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
            let effective = self.context.selected_window.map_or(context.size, |selected| selected.min(context.size));
            let auto_config = (!self.replying)
                .then(|| self.context.mid_turn_compaction.as_ref().and_then(|cfg| (cfg.trigger)(effective).map(|trigger| (trigger, cfg.after_rollover))))
                .flatten();
            if let Some((trigger, after_rollover)) = auto_config {
                if is_live && context.used > 0 {
                    let first_live = !self.saw_live_usage;
                    self.saw_live_usage = true;
                    if first_live && after_rollover && context.used >= trigger {
                        self.mid_turn_disabled = true;
                        if matches!(self.mid_turn_compact, Some(MidTurnCompact::Armed { .. } | MidTurnCompact::Trigger { .. })) {
                            self.mid_turn_compact = None;
                        }
                    }
                }
                if is_live && !self.mid_turn_disabled && context.used >= trigger {
                    let due = crate::runs::Due { used: context.used, trigger };
                    self.mid_turn_compact = Some(match self.mid_turn_compact {
                        Some(MidTurnCompact::Cancelling { .. }) => MidTurnCompact::Cancelling { due, effective_window: effective },
                        Some(MidTurnCompact::Trigger { .. }) => MidTurnCompact::Trigger { due, effective_window: effective },
                        _ if !self.is_quiet() => MidTurnCompact::Trigger { due, effective_window: effective },
                        _ => MidTurnCompact::Armed { due, effective_window: effective },
                    });
                } else if is_live
                    && context.used > 0
                    && context.used < trigger
                    && matches!(self.mid_turn_compact, Some(MidTurnCompact::Armed { .. } | MidTurnCompact::Trigger { .. }))
                {
                    // The agent compacted its own context before the prompt was cancelled: nothing is left to compact.
                    self.mid_turn_compact = None;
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
        if !text.trim().is_empty() {
            self.last_text = text.to_owned();
            if !calls.is_empty()
                && let Some(transcript) = &self.context.transcript
            {
                transcript.assistant_text(text);
            }
        }
        surface.commit(rows::assistant(item, text, calls)).await
    }

    /// Commits the text shown so far as an assistant row of its own.
    async fn end_text(&mut self, surface: &dyn TurnSurface) -> Result<(), RunError> {
        self.blank.clear();
        let Some((item, text)) = self.text.take() else { return Ok(()) };
        self.commit_assistant(surface, item, &text, Vec::new()).await
    }

    /// Closes trailing text at turn end: plain commit on error/cancel/compact/refusal/cut-short, final commit when the
    /// turn ends here, or deferred into `context.defer_final` when an outer loop still decides whether to continue.
    async fn end_text_close(&mut self, surface: &dyn TurnSurface, mode: TextClose) -> Result<(), RunError> {
        self.blank.clear();
        let Some((item, text)) = self.text.take() else { return Ok(()) };
        self.mark_output();
        self.draft.message_committed();
        if !text.trim().is_empty() {
            self.last_text = text.to_owned();
        }
        let commit = rows::assistant(item, &text, Vec::new());
        if matches!(mode, TextClose::FinalOrDefer)
            && let Some(slot) = &self.context.defer_final
        {
            *slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(commit);
            return Ok(());
        }
        let res = match mode {
            TextClose::Plain => surface.commit(commit.clone()).await,
            TextClose::FinalOrDefer => surface.commit_final(commit.clone()).await,
        };
        if matches!(res, Err(RunError::Cancelled)) {
            let _ = surface.closing().commit(commit).await;
            return Err(RunError::Cancelled);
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

    /// Shows the chunk held back as a possible notice: the agent went on after it, so it is the reply's.
    async fn show_held(&mut self) -> Result<(), RunError> {
        match self.held.take() {
            Some(held) => self.text(&held).await,
            None => Ok(()),
        }
    }

    /// An item is opened by the first chunk that shows something, so none is left open with nothing to commit.
    async fn text(&mut self, chunk: &str) -> Result<(), RunError> {
        self.said.push_str(chunk);
        if self.text.is_none() && chunk.trim().is_empty() {
            self.blank.push_str(chunk);
            return Ok(());
        }
        self.mark_output();
        self.context.mark(|progress, now| progress.stream_delta(StreamKind::Text, now));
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
        self.context.mark(|progress, now| progress.stream_delta(StreamKind::Reasoning, now));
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
        let id = self.session.call_id(agent_id, self.context.turn.as_str(), self.epoch);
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
        let mut extra = Vec::new();
        let result_text = if embed && !pictures.is_empty() {
            let (prompt, aspect) = prompt_aspect;
            let mut iter = pictures.into_iter().enumerate();
            let first_kept = match iter.next() {
                Some((n, pic)) => self.keep_picture(pic, &prompt, aspect.as_deref(), &format!("{agent_id}-picture-{}", n + 1)).await,
                None => None,
            };
            extra.extend(iter.map(|(n, pic)| (n, pic, prompt.clone(), aspect.clone())));
            match first_kept {
                Some(kept) => rows::picture_result(&kept, &prompt, (&self.session.preset.provider, &self.context.model)),
                None => earlier.tool.result_text(),
            }
        } else {
            earlier.tool.result_text()
        };
        self.commit_result(rows::tool_result(new_item_id(), &id, result_text, earlier.tool.status == "failed", earlier.tool.diff(&self.differ))).await?;
        for (n, pic, prompt, aspect) in extra {
            let _ = self.show_picture(pic, &prompt, aspect.as_deref(), &format!("{agent_id}-picture-{}", n + 1)).await?;
        }
        if !embed {
            self.show_pictures_of(agent_id, &earlier.tool).await?;
        }
        Ok(())
    }

    /// The item and text of the assistant row a new call is made under: the text shown before it, settled, or a new item.
    async fn text_before_call(&mut self) -> Result<(ItemId, String), RunError> {
        self.end_reasoning().await?;
        self.blank.clear();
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
            if update.get("sessionUpdate").and_then(Value::as_str) == Some("tool_call") {
                self.arm_mid_turn_trigger();
            }
            return Ok(None);
        }
        if !self.calls.contains_key(&agent_id) && self.is_mixdog_call(update).await {
            self.reports.insert(agent_id);
            self.arm_mid_turn_trigger();
            return Ok(None);
        }
        let was_closed = self.calls.get(&agent_id).is_some_and(|call| call.closed);
        let handled = self.call_card(update).await?;
        if handled.is_some() && !was_closed {
            self.arm_mid_turn_trigger();
        }
        Ok(handled)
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
            let id = self.session.call_id(&agent_id, self.context.turn.as_str(), self.epoch);
            let (name, arguments) = tool.card(self.cards());
            let opened_as_media = name == "media";
            self.context.mark(|progress, now| progress.tool_call(Some(&name), now));
            // The call is the turn's once its row is stored, and from then on the turn's end gives it a result: a row
            // the session did not take leaves no call to close, so no result is written for a call that is not there.
            let surface = self.surface.clone();
            self.commit_assistant(surface.as_ref(), item, &text, vec![(id.clone(), name, arguments)]).await?;
            self.mark(CallMark::ToolCall).await;
            self.order.push(agent_id.clone());
            self.calls.insert(agent_id.clone(), Call { id, tool, closed: false, opened_as_media });
        }
        let ended = self.calls.get(&agent_id).is_some_and(|call| !call.closed && call.tool.ended());
        if ended {
            let surface = self.surface.clone();
            self.close_call(surface.as_ref(), &agent_id, None).await?;
            self.show_pictures(&agent_id).await?;
            self.mark_after_call().await;
            // The agent ran the call itself: it holds the call's result as it tells of its end.
            if !self.calls_open() {
                self.model_time.resume((self.context.now_ms)());
            }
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
        let (earlier, tool, name, arguments, embed, pictures, prompt_aspect) = {
            let Some(call) = self.calls.get_mut(agent_id) else { return Ok(()) };
            let (name, arguments) = call.tool.late_card(&cards, &call.id);
            let embed = name == "media" && call.tool.status != "failed";
            let pictures = if embed { call.tool.pictures() } else { Vec::new() };
            let prompt_aspect = if embed { call.tool.picture_request() } else { (String::new(), None) };
            if embed {
                call.tool.drop_pictures();
            }
            (call.id.clone(), call.tool.clone(), name, arguments, embed, pictures, prompt_aspect)
        };
        self.late += 1;
        let id = format!("{earlier}.update-{}", self.late);
        self.commit_assistant(surface.as_ref(), new_item_id(), "", vec![(id.clone(), name, arguments)]).await?;
        let mut extra = Vec::new();
        let result_text = if embed && !pictures.is_empty() {
            let (prompt, aspect) = prompt_aspect;
            let mut iter = pictures.into_iter().enumerate();
            let first_kept = match iter.next() {
                Some((n, pic)) => self.keep_picture(pic, &prompt, aspect.as_deref(), &format!("{agent_id}-picture-{}", n + 1)).await,
                None => None,
            };
            extra.extend(iter.map(|(n, pic)| (n, pic, prompt.clone(), aspect.clone())));
            match first_kept {
                Some(kept) => rows::picture_result(&kept, &prompt, (&self.session.preset.provider, &self.context.model)),
                None => tool.result_text(),
            }
        } else {
            tool.result_text()
        };
        self.commit_result(rows::tool_result(new_item_id(), &id, result_text, tool.status == "failed", tool.diff(&self.differ))).await?;
        for (n, pic, prompt, aspect) in extra {
            let _ = self.show_picture(pic, &prompt, aspect.as_deref(), &format!("{agent_id}-picture-{}", n + 1)).await?;
        }
        self.show_pictures(agent_id).await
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
        let id = self.session.call_id(card, self.context.turn.as_str(), self.epoch);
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
        let id = self.session.call_id(&format!("mixdog-{}", self.handed), self.context.turn.as_str(), self.epoch);
        self.context.mark(|progress, now| progress.tool_call(Some(name), now));
        let surface = self.surface.clone();
        self.commit_assistant(surface.as_ref(), item, &text, vec![(id.clone(), name.to_owned(), arguments.clone())]).await?;
        Ok(id)
    }

    /// Sends a call's answer to the agent: once the last of its open calls is answered, the agent has the turn back.
    async fn send_answer(
        &mut self,
        answer_tx: tokio::sync::oneshot::Sender<Value>,
        name: &str,
        mut answer: Value,
        protected_from: usize,
        max_inline_text_bytes: Option<usize>,
        artifacts: Option<&dyn mixdog_agent::offload::ArtifactStore>,
    ) -> bool {
        if let Some(max_bytes) = max_inline_text_bytes.filter(|b| *b > 0) {
            crate::mcp::enforce_answer_text_budget(&mut answer, name, protected_from, max_bytes, artifacts).await;
        }
        let sent = answer_tx.send(answer).is_ok();
        if !sent {
            tracing::warn!("[acp] {} gave up its call of {} before it was answered; the call's row holds its answer", self.agent(), name);
        } else if !self.calls_open() {
            self.model_time.resume((self.context.now_ms)());
        }
        sent
    }

    /// Delivers `base` to `ask`, attaching ready mid-turn steers once no sibling Mixdog tool call awaits an answer
    /// (`self.running == self.planning`), or immediately when every ready steer is a task notification so any wait
    /// ended by a notification delivers it with this step's tool results. Steers are peeked for attachment resolution,
    /// then atomically claimed and committed BEFORE `ask.answer.send` so a concurrently stopped submission is never
    /// delivered to the agent without being recorded, while a racing Stop or `due` expiration during attachment
    /// resolution leaves queued entries untouched.
    async fn deliver_answer(&mut self, ask: ToolAsk, base: Value, due: Due, handed_off: bool) -> Result<(), RunError> {
        let name = ask.name;
        let base_len = base.get("content").and_then(Value::as_array).map_or(0, Vec::len);
        let max_inline_text_bytes = self.session.preset.quirks.max_inline_text_bytes;
        let artifacts = self.context.calls.as_ref().and_then(|calls| calls.artifacts());
        let expired = || due.answer.is_some_and(|deadline| tokio::time::Instant::now() >= deadline);
        if handed_off || expired() || ask.answer.is_closed() || self.context.cancel.is_cancelled() || self.session.gone().is_cancelled() {
            self.send_answer(ask.answer, &name, base, base_len, max_inline_text_bytes, artifacts.as_deref()).await;
            return Ok(());
        }
        let peeked = tokio::select! {
            biased;
            () = self.context.cancel.cancelled() => None,
            () = self.session.gone().cancelled() => None,
            () = until(due.answer) => None,
            steers = self.surface.peek_steers() => Some(steers),
        };
        let steers = match peeked {
            None | Some(Err(RunError::Cancelled)) => {
                self.send_answer(ask.answer, &name, base, base_len, max_inline_text_bytes, artifacts.as_deref()).await;
                return Ok(());
            }
            Some(Ok(steers)) if steers.is_empty() => {
                self.send_answer(ask.answer, &name, base, base_len, max_inline_text_bytes, artifacts.as_deref()).await;
                return Ok(());
            }
            Some(Ok(steers)) => steers,
            Some(Err(error)) => {
                self.send_answer(ask.answer, &name, base, base_len, max_inline_text_bytes, artifacts.as_deref()).await;
                return Err(error);
            }
        };
        if self.running > self.planning && !steers.iter().all(|steer| steer.task_notification) {
            self.send_answer(ask.answer, &name, base, base_len, max_inline_text_bytes, artifacts.as_deref()).await;
            return Ok(());
        }
        let fallback = crate::runs::NoAttachments;
        let attachments: &dyn crate::runs::Attachments = self.context.attachments.as_deref().unwrap_or(&fallback);
        let capabilities = (self.session.images, self.session.embedded);
        let resolved = tokio::select! {
            biased;
            () = self.context.cancel.cancelled() => None,
            () = self.session.gone().cancelled() => None,
            () = until(due.answer) => None,
            resolved = async {
                let mut entries = Vec::with_capacity(steers.len());
                for steer in &steers {
                    let (blocks, left, attached) =
                        crate::mcp::steer_blocks(std::slice::from_ref(steer), capabilities, attachments, max_inline_text_bytes).await;
                    entries.push((steer, blocks, left, attached));
                }
                entries
            } => Some(resolved),
        };
        let Some(mut resolved) = resolved else {
            self.send_answer(ask.answer, &name, base, base_len, max_inline_text_bytes, artifacts.as_deref()).await;
            return Ok(());
        };
        if expired() || ask.answer.is_closed() || self.context.cancel.is_cancelled() || self.session.gone().is_cancelled() {
            self.send_answer(ask.answer, &name, base, base_len, max_inline_text_bytes, artifacts.as_deref()).await;
            return Ok(());
        }
        let queued_ids = steers.iter().flat_map(|steer| steer.queued_ids.iter().cloned()).collect();
        // Bound pre-dequeue waiting by turn stop, session loss, and the MCP call deadline without
        // ever dropping `commit_fut` mid-commit: once the actor dequeues, the committed steers are
        // returned and delivered rather than discarded.
        let commit_cancel = self.context.cancel.child_token();
        let surface = self.surface.clone();
        let commit_fut = surface.commit_steers(queued_ids, (self.context.now_ms)(), commit_cancel.clone());
        tokio::pin!(commit_fut);
        let commit_result = loop {
            tokio::select! {
                biased;
                res = &mut commit_fut => break res,
                () = self.session.gone().cancelled(), if !commit_cancel.is_cancelled() => commit_cancel.cancel(),
                () = until(due.answer), if !commit_cancel.is_cancelled() => commit_cancel.cancel(),
            }
        };
        let claimed = match commit_result {
            Ok(claimed) if claimed.is_empty() => {
                self.send_answer(ask.answer, &name, base, base_len, max_inline_text_bytes, artifacts.as_deref()).await;
                return Ok(());
            }
            Ok(claimed) => claimed,
            Err(RunError::Cancelled) => {
                self.send_answer(ask.answer, &name, base, base_len, max_inline_text_bytes, artifacts.as_deref()).await;
                return Ok(());
            }
            Err(error) => {
                self.send_answer(ask.answer, &name, base, base_len, max_inline_text_bytes, artifacts.as_deref()).await;
                return Err(error);
            }
        };
        let mut steer_blocks = Vec::new();
        let mut left_out = crate::runs::LeftOut::default();
        let mut attached_paths = Vec::new();
        for entry in &claimed {
            if let Some(pos) =
                resolved.iter().position(|(steer, _, _, _)| steer.queued_ids == entry.queued_ids && steer.task_notification == entry.task_notification)
            {
                let (_, mut entry_blocks, entry_left, mut entry_attached) = resolved.remove(pos);
                steer_blocks.append(&mut entry_blocks);
                left_out.images += entry_left.images;
                left_out.files.extend(entry_left.files);
                attached_paths.append(&mut entry_attached);
            }
        }
        for path in attached_paths {
            self.session.allow_attached(&path);
        }
        if let Some(transcript) = &self.context.transcript {
            for entry in &claimed {
                if !entry.task_notification {
                    let content = match &entry.content {
                        mixdog_core_api::domain::provider::Content::Text(text) => Value::String(text.to_string()),
                        mixdog_core_api::domain::provider::Content::Parts(parts) => {
                            Value::Array(parts.iter().map(mixdog_agent::message_row::part_row).collect())
                        }
                    };
                    transcript.user(&content);
                }
            }
        }
        let mut answer = base;
        if let Some(blocks) = answer.get_mut("content").and_then(Value::as_array_mut) {
            blocks.append(&mut steer_blocks);
        } else {
            answer["content"] = Value::Array(steer_blocks);
        }
        if !self.send_answer(ask.answer, &name, answer, base_len, max_inline_text_bytes, artifacts.as_deref()).await {
            return Ok(());
        }
        left_out.notify(self.surface.closing().as_ref(), &self.session.preset.label, self.session.images).await;
        Ok(())
    }

    /// A call the agent made of a Mixdog tool through the session's server: shown as that tool's call and run through
    /// Mixdog's pipeline as a task beside the turn's other work ([`Launch`]), so the agent's other calls run beside it
    /// and its reports and questions are taken meanwhile. A call of a tool the session's surface does not hold is
    /// refused, and the same call made again while it goes on is answered with its task: neither has a card, and
    /// neither runs.
    async fn handed(&mut self, ask: ToolAsk) -> Result<(), RunError> {
        // The agent waits on the call from its receipt: the lookup of the tool and the commit of its row are the turn's.
        let received = (self.context.now_ms)();
        let Some(handed) = self.session.handed.clone() else {
            ask.refuse("This session hands out no tools.");
            return Ok(());
        };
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
            let base = crate::mcp::result_text(crate::mcp::kept_again(&ask.name, &task), false);
            return self.deliver_answer(ask, base, due, false).await;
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
            let answer =
                crate::mcp::rendered(&outcome, &ask.name, image_output_for(self.session, self.context.fit.as_ref()), &crate::runs::NoAttachments, None).await;
            if stored.is_err() {
                let _ = ask.answer.send(answer);
                return stored;
            }
            return self.deliver_answer(ask, answer, due, false).await;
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
        };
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
            if let Some(committed) = finished.committed {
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
            return stored.map(|()| None);
        };
        if stored.is_err() || reply.aborted {
            if reply.ask.answer.send(reply.answer).is_err() {
                tracing::warn!("[acp] {} gave up its call of {} before it was answered; the call's row holds its answer", self.agent(), reply.ask.name);
            }
            return stored.map(|()| None);
        }
        let handing = answer_tokens(&reply.answer);
        self.next_request_due(handing);
        if self.is_quiet() && matches!(self.mid_turn_compact, Some(MidTurnCompact::Trigger { .. })) {
            let mut answer = reply.answer;
            let base_len = answer.get("content").and_then(Value::as_array).map_or(0, Vec::len);
            if let Some(max_bytes) = self.session.preset.quirks.max_inline_text_bytes.filter(|b| *b > 0) {
                let artifacts = self.context.calls.as_ref().and_then(|calls| calls.artifacts());
                crate::mcp::enforce_answer_text_budget(&mut answer, &reply.ask.name, base_len, max_bytes, artifacts.as_deref()).await;
            }
            let content = answer.get("content").and_then(Value::as_array).cloned().unwrap_or_default();
            let is_error = answer.get("isError").and_then(Value::as_bool).unwrap_or(false);
            self.withheld_tool_results.push(WithheldToolResult { tool_name: reply.ask.name.clone(), is_error, content });
            return Ok(Some(reply.ask));
        }
        self.appended += handing;
        self.deliver_answer(reply.ask, reply.answer, reply.due, reply.handed_off).await.map(|()| None)
    }

    /// Decides the compaction before the agent's next request rather than after it: that request holds the context last
    /// read, the answers handed to it since, and the `handing` tokens of the answer about to be handed. Once that
    /// reaches the session's trigger the turn rolls over at its next quiet point, as for a reading that reached it, and
    /// the answer that would cross it is never handed.
    fn next_request_due(&mut self, handing: u64) {
        if self.replying || self.mid_turn_disabled || matches!(self.mid_turn_compact, Some(MidTurnCompact::Trigger { .. } | MidTurnCompact::Cancelling { .. }))
        {
            return;
        }
        let (Some(used), Some((_, context)), Some(compaction)) = (self.occupancy, self.seen_context, self.context.mid_turn_compaction.as_ref()) else {
            return;
        };
        if compaction.after_rollover && !self.saw_live_usage {
            return;
        }
        let effective = self.context.selected_window.map_or(context.size, |selected| selected.min(context.size));
        let Some(trigger) = (compaction.trigger)(effective) else { return };
        let next = used + self.appended + handing;
        if next >= trigger {
            self.mid_turn_compact = Some(MidTurnCompact::Trigger { due: crate::runs::Due { used: next, trigger }, effective_window: effective });
        }
    }

    fn arm_mid_turn_trigger(&mut self) {
        if let Some(MidTurnCompact::Armed { due, effective_window }) = self.mid_turn_compact {
            self.mid_turn_compact = Some(MidTurnCompact::Trigger { due, effective_window });
        }
    }

    fn has_open_agent_calls(&self) -> bool {
        self.calls.values().any(|call| !call.closed) || self.session.has_open_background_calls()
    }

    fn is_quiet(&self) -> bool {
        self.running == 0 && !self.has_open_agent_calls()
    }

    /// Ends the calls of Mixdog tools still running as `end` tells them to (the turn's stop, or its release of them),
    /// stores their result rows on `surface`, and sends their answers.
    async fn launches_ended(&mut self, surface: &dyn TurnSurface, end: &CancellationToken, rows: &mut tokio::sync::mpsc::UnboundedReceiver<LaunchedResult>) {
        end.cancel();
        for launch in std::mem::take(&mut self.launches) {
            let _ = launch.await;
        }
        while let Ok(finished) = rows.try_recv() {
            self.running = self.running.saturating_sub(1);
            self.result_told(finished.row.body.get("uiDiff").and_then(Value::as_str).map(str::to_owned));
            if surface.commit(finished.row).await.is_ok()
                && let Some(committed) = finished.committed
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
        let (call_id, embed_media, failed, pictures, prompt_aspect, fallback_text, diff) = {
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
            (call.id.clone(), embed_media, failed, pictures, prompt_aspect, text, diff)
        };
        if embed_media && !pictures.is_empty() {
            let (prompt, aspect) = prompt_aspect;
            let mut iter = pictures.into_iter().enumerate();
            let first_kept = match iter.next() {
                Some((n, pic)) => self.keep_picture(pic, &prompt, aspect.as_deref(), &format!("{agent_id}-picture-{}", n + 1)).await,
                None => None,
            };
            let result = match first_kept {
                Some(kept) => rows::picture_result(&kept, &prompt, (&self.session.preset.provider, &self.context.model)),
                None => fallback_text,
            };
            let row = rows::tool_result(new_item_id(), &call_id, result, failed, diff.clone());
            self.result_told(diff);
            surface.commit(row).await?;
            for (n, pic) in iter {
                let _ = self.show_picture(pic, &prompt, aspect.as_deref(), &format!("{agent_id}-picture-{}", n + 1)).await?;
            }
            return Ok(());
        }
        let row = rows::tool_result(new_item_id(), &call_id, fallback_text, failed, diff.clone());
        self.result_told(diff);
        surface.commit(row).await
    }

    async fn plan(&mut self, update: &Value) -> Result<(), RunError> {
        self.end_reasoning().await?;
        let surface = self.surface.clone();
        self.end_text(surface.as_ref()).await?;
        self.plans += 1;
        let id = self.session.call_id(&format!("plan-{}", self.plans), self.context.turn.as_str(), self.epoch);
        let (arguments, text) = rows::plan(update);
        let name = crate::mcp::STEP_LIST_TOOL;
        self.commit_assistant(surface.as_ref(), new_item_id(), "", vec![(id.clone(), name.to_owned(), arguments.clone())]).await?;
        // The session has one step list, the one its `todo` tool keeps: where the agent is handed that tool, its own
        // plan is written into the same list by the same call, launched beside the turn's other work so it never
        // stalls the turn loop. A session that hands no tools shows the plan as the call's card only.
        match self.context.calls.clone() {
            Some(calls) if !arguments["items"].as_array().is_none_or(Vec::is_empty) => {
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
            _ => self.commit_result(rows::tool_result(new_item_id(), &id, text, false, None)).await,
        }
    }

    /// A chunk of the agent's message whose `content` is no text: a picture is kept and shown as a picture's card (or a
    /// textual placeholder when storage is unavailable, never raw base64), and other content shows as the text it reads
    /// as ([`rows::block_text`]).
    async fn content_chunk(&mut self, content: Option<&Value>) -> Result<(), RunError> {
        let Some(content) = content.filter(|content| content.get("type").and_then(Value::as_str) != Some("text")) else { return Ok(()) };
        if let Some(picture) = rows::picture(content) {
            self.pictures += 1;
            let card = format!("picture-{}", self.pictures);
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
        if matches!(kind, "agent_message_chunk" | "agent_thought_chunk" | "tool_call" | "tool_call_update" | "plan") {
            self.show_held().await?;
        }
        match kind {
            "agent_message_chunk" => match chunk() {
                Some(text) if self.session.preset.quirks.failure_notice(text).is_some() => {
                    self.held = Some(text.to_owned());
                    Ok(())
                }
                Some(text) => self.text(text).await,
                None => self.content_chunk(update.get("content")).await,
            },
            "agent_thought_chunk" => {
                match chunk().map(str::to_owned).or_else(|| update.get("content").and_then(|c| rows::block_text(c).or_else(|| rows::image_fallback_text(c)))) {
                    Some(text) => self.thought(&text).await,
                    None => Ok(()),
                }
            }
            "tool_call" | "tool_call_update" => self.call(update).await.map(drop),
            "plan" => self.plan(update).await,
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
        if let Some(id) = request.get("toolCallId").and_then(Value::as_str) {
            // The question is the user's to answer: the call gets its card.
            self.reports.remove(id);
        }
        let was_closed = request.get("toolCallId").and_then(Value::as_str).and_then(|id| self.calls.get(id)).is_some_and(|call| call.closed);
        let Some(agent_id) = self.call_card(&request).await? else { return Ok(outcome(None)) };
        if !was_closed {
            self.arm_mid_turn_trigger();
        }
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
                Some((tool, arguments)) => self.piped(calls.judge(&id, tool, &arguments)).await,
                None => {
                    let tool = call.tool.outside_policy_name(self.agent());
                    let arguments = call.tool.outside_arguments();
                    self.piped(calls.judge_outside(&id, &tool, &arguments)).await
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
                    let _ =
                        self.surface.notice(format!("{}'s call \"{shown}\" was not allowed in this session: {refusal}", self.session.preset.label), true).await;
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
            let _ = self.surface.notice(notice, true).await;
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
        let _ = self.surface.notice(format!("Excluded incompatible tool(s) from {}: {summary}.", self.session.preset.label), true).await;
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

#[derive(Clone, Copy)]
enum TextClose {
    Plain,
    FinalOrDefer,
}

enum Ended {
    /// The agent closed the prompt, or what had arrived of a reply it began on its own is shown (`None`).
    Agent(Option<Result<Value, RpcError>>),
    /// Mid-turn compaction triggered before the agent could start another round; the agent's answer of the cancel.
    Compact(crate::runs::Due, u64, Value),
    Stopped,
    /// The agent's process ended.
    Gone,
    /// The session stopped taking the turn's reports: it is closing, or the run was cancelled.
    Surface,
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
    TurnEnd::Failed { message, code, reported: true }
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
        answered = reply.permission(&params) => Ok(answered),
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
pub async fn run(session: &Arc<AgentSession>, surface: Arc<dyn TurnSurface>, ask: Ask, mut context: TurnContext) -> TurnEnd {
    let record = context.record.take();
    let started_at_ms = (context.now_ms)();
    let (waiting, mut stream, owed) = session.attach_reported(matches!(ask, Ask::Prompt(_)));
    let mut queued: VecDeque<Incoming> = waiting.into();
    let (launched, mut launched_rows) = tokio::sync::mpsc::unbounded_channel();
    let stop = CancellationToken::new();
    let release = CancellationToken::new();
    let mut progress_rx = context.progress.as_ref().map(watch::Sender::subscribe);
    context.mark(|progress, now| progress.ask_start(now));
    let replying = matches!(ask, Ask::Reply);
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
        marked: None,
        model_time: ModelTime::starting(started_at_ms),
        plans: 0,
        handed: 0,
        running: 0,
        planning: 0,
        launches: Vec::new(),
        launched,
        stop: stop.clone(),
        release: release.clone(),
        pictures: 0,
        shown: HashSet::new(),
        reports: HashSet::new(),
        listed: None,
        tools_digest: session.served_tools_digest(),
        said: String::new(),
        differ: LineDiffer::new(),
        seen_context: None,
        window: None,
        occupancy: None,
        appended: 0,
        mid_turn_compact: None,
        saw_live_usage: false,
        mid_turn_disabled: false,
        withheld_tool_results: Vec::new(),
        cost: None,
        held: None,
        draft: Draft::default(),
    };
    let prompt = match ask {
        Ask::Prompt(blocks) => {
            // The prompt is the turn's request: the watchdog times the agent's first answer from its send, as it times a
            // provider's from the request's start.
            context.mark(|progress, now| progress.stage_change("requesting", now));
            let sent = tokio::select! {
                biased;
                () = context.cancel.cancelled() => None,
                sent = session.prompt(blocks) => Some(sent),
            };
            match sent {
                Some(Ok(id)) => {
                    // Written, the prompt is the agent's: what is left to wait for is its first answer.
                    mixdog_rt::turn_trace!("[acp] agent session {} holds the turn's prompt", session.session_id);
                    session.mark_handoff_sent();
                    context.mark(|progress, now| progress.stream_delta(StreamKind::Transport, now));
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
    let ended = loop {
        let mut surface_failed = false;
        while let Ok(row) = launched_rows.try_recv() {
            match reply.launch_ended(row).await {
                Ok(Some(ask)) => {
                    if let Some(MidTurnCompact::Trigger { due, effective_window }) = reply.mid_turn_compact {
                        reply.mid_turn_compact = Some(MidTurnCompact::Cancelling { due, effective_window });
                        session.tell("session/cancel", json!({ "sessionId": session.session_id }));
                    }
                    ask.refuse("Context compacted; continuing in a fresh session.");
                }
                Ok(None) => {}
                Err(_) => {
                    surface_failed = true;
                    break;
                }
            }
        }
        if surface_failed {
            break Ended::Surface;
        }
        if reply.is_quiet()
            && let Some(MidTurnCompact::Trigger { due, effective_window }) = reply.mid_turn_compact
        {
            reply.mid_turn_compact = Some(MidTurnCompact::Cancelling { due, effective_window });
            session.tell("session/cancel", json!({ "sessionId": session.session_id }));
        }
        if backlog && queued.is_empty() {
            backlog = false;
            if reply.end_reasoning().await.is_err() || reply.end_text(surface.as_ref()).await.is_err() {
                break Ended::Surface;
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
                let slot = (!running && !replying).then(|| context.calls.as_ref().and_then(|c| c.slot())).flatten();
                if let Some(slot) = slot {
                    enum IdleEvent {
                        Incoming(Incoming),
                        Ended(Ended),
                        WriteDraft,
                    }
                    let mut idle: Option<IdleEvent> = None;
                    let idle_slot = &mut idle;
                    let cancel = &context.cancel;
                    let yielded = slot
                        .run_yielded(
                            Box::pin(async {
                                tokio::select! {
                                    biased;
                                    () = cancel.cancelled() => {
                                        *idle_slot = Some(IdleEvent::Ended(Ended::Stopped));
                                        false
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
                            if reply.write_draft(true).await.is_err() {
                                break Ended::Surface;
                            }
                            continue;
                        }
                        None => break Ended::Stopped,
                    }
                } else {
                    tokio::select! {
                        biased;
                        () = context.cancel.cancelled() => break Ended::Stopped,
                        Some(row) = launched_rows.recv() => {
                            match reply.launch_ended(row).await {
                                Ok(Some(ask)) => {
                                    if let Some(MidTurnCompact::Trigger { due, effective_window }) = reply.mid_turn_compact {
                                        reply.mid_turn_compact = Some(MidTurnCompact::Cancelling { due, effective_window });
                                        session.tell("session/cancel", json!({ "sessionId": session.session_id }));
                                    }
                                    ask.refuse("Context compacted; continuing in a fresh session.");
                                }
                                Ok(None) => {}
                                Err(_) => break Ended::Surface,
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
                            if reply.write_draft(true).await.is_err() {
                                break Ended::Surface;
                            }
                            continue;
                        }
                    }
                }
            }
        };
        let step = match incoming {
            Incoming::Notification { method, params, report } if method == "session/update" => {
                let update = params.get("update").unwrap_or(&Value::Null);
                // What the agent says once its prompt is cancelled for a compaction is its answer to the cancel
                // ("The request was cancelled by the client."), no part of the turn: it is neither shown nor stored,
                // or the summary would read it as the work having been interrupted.
                let acknowledges_cancel = matches!(reply.mid_turn_compact, Some(MidTurnCompact::Cancelling { .. }))
                    && matches!(update.get("sessionUpdate").and_then(Value::as_str), Some("agent_message_chunk" | "agent_thought_chunk"));
                // A stopped turn tells no more readings: it acknowledges the prefix it told, and a reading it reads after the
                // stop stays in `Routing::owed`, which holds every routed reading no turn acknowledged, for a later turn to
                // tell. Its cost is this turn's.
                let report = report.filter(|_| !context.cancel.is_cancelled());
                if acknowledges_cancel { Ok(()) } else { reply.update(update, report, !backlog).await }
            }
            Incoming::Request { id, params, .. } => match reply.mid_turn_compact {
                Some(MidTurnCompact::Cancelling { .. }) => {
                    session.refuse(id);
                    Ok(())
                }
                _ => match handle_permission_request(&mut reply, session, &context, id, params).await {
                    Ok(Some(ended)) => break ended,
                    Ok(None) => Ok(()),
                    Err(error) => Err(error),
                },
            },
            Incoming::Response { id, result } if Some(id) == prompt => match reply.mid_turn_compact {
                Some(MidTurnCompact::Cancelling { due, effective_window }) if matches!(&result, Ok(answer) if answer.get("stopReason").and_then(Value::as_str) == Some("cancelled")) =>
                {
                    break Ended::Compact(due, effective_window, result.unwrap_or_default());
                }
                _ => break Ended::Agent(Some(result)),
            },
            Incoming::Tool(ask) => {
                if context.cancel.is_cancelled() {
                    ask.refuse("Cancelled");
                    break Ended::Stopped;
                }
                match reply.mid_turn_compact {
                    Some(MidTurnCompact::Cancelling { .. }) => {
                        ask.refuse("Context compacted; continuing in a fresh session.");
                        Ok(())
                    }
                    Some(MidTurnCompact::Armed { due, effective_window } | MidTurnCompact::Trigger { due, effective_window }) if reply.is_quiet() => {
                        reply.mid_turn_compact = Some(MidTurnCompact::Cancelling { due, effective_window });
                        session.tell("session/cancel", json!({ "sessionId": session.session_id }));
                        ask.refuse("Context compacted; continuing in a fresh session.");
                        Ok(())
                    }
                    _ => {
                        let handed = reply.handed(ask).await;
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
            _ => Ok(()),
        };
        if step.is_err() {
            break Ended::Surface;
        }
    };
    // The agent's time ends as its answer to the prompt arrives, or the turn stops: what the turn settles after it is not
    // the agent's.
    let answered_at = (context.now_ms)();
    let refuse_reason = if matches!(ended, Ended::Compact(..)) { "Context compacted; continuing in a fresh session." } else { "Cancelled" };
    let left_behind = matches!(reply.mid_turn_compact, Some(MidTurnCompact::Cancelling { .. })) && !matches!(ended, Ended::Compact(..));
    if left_behind && let Some(compaction) = &context.mid_turn_compaction {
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
    let tool_calls = reply.order.len() as u64 + reply.late + reply.handed;
    // Report only context updates actually observed and surfaced by this turn (including late updates from between turns).
    let reported = reply.seen_context.map(|(_, context)| context);
    reply.acknowledge();
    let cancelled_by_agent = matches!(&ended, Ended::Agent(Some(Ok(answer))) if answer.get("stopReason").and_then(Value::as_str) == Some("cancelled"));
    let end = match ended {
        Ended::Agent(Some(Err(error))) => {
            reply.launches_ended(surface.as_ref(), &stop, &mut launched_rows).await;
            reply.report_tool_exclusions().await;
            let _ = reply.show_held().await;
            let _ = reply.close(surface.as_ref(), ("The agent's turn failed before this call ended.", true), TextClose::Plain).await;
            session.detach(stream, Vec::new()).await;
            let timing = timing_of(started_at_ms, reply.model_time.worked_ms(answered_at), (context.now_ms)());
            if let Some(usage) = usage_of(&Value::Null, reported, reply.cost, &context, timing, tool_calls) {
                let _ = surface.usage(usage).await;
            }
            let detail = error.data_text();
            failure(&session.preset.quirks, error.message, detail, Some(error.code))
        }
        Ended::Agent(answer) if !cancelled_by_agent => {
            let answer = answer.and_then(Result::ok);
            // The agent's notice of a failure of its own closes a prompt it answers with no usage: a chunk of that form
            // anywhere else is the reply's.
            let quirks = &session.preset.quirks;
            let notice = match (reply.held.take(), &answer) {
                (Some(held), Some(answer)) if answer.get("usage").is_none() => quirks.failure_notice(&held),
                (Some(held), _) => {
                    let _ = reply.text(&held).await;
                    None
                }
                (None, _) => None,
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
            let (background, close_err) = if let Some(why) = short {
                reply.launches_ended(surface.as_ref(), &stop, &mut launched_rows).await;
                let text = format!("{} stopped before this call ended ({why}).", session.preset.label);
                // The "stopped early" notice follows the reply below, so this reply is committed unmarked.
                let close_err = reply.close(surface.as_ref(), (&text, true), TextClose::Plain).await.err();
                (Vec::new(), close_err)
            } else if notice.is_some() {
                reply.launches_ended(surface.as_ref(), &stop, &mut launched_rows).await;
                let _ = reply.close(surface.as_ref(), ("The agent's turn failed before this call ended.", true), TextClose::Plain).await;
                (Vec::new(), None)
            } else {
                reply.launches_ended(surface.as_ref(), &release, &mut launched_rows).await;
                let mode = if refused_by_text { TextClose::Plain } else { TextClose::FinalOrDefer };
                match reply.close(surface.as_ref(), ("Still running in the agent's background.", false), mode).await {
                    Ok(background) => (background, None),
                    Err(err) => (Vec::new(), Some(err)),
                }
            };
            session.detach(stream, background).await;
            let answer = answer.unwrap_or(Value::Null);
            let timing = timing_of(started_at_ms, reply.model_time.worked_ms(answered_at), (context.now_ms)());
            if let Some(usage) = usage_of(&answer, reported, reply.cost, &context, timing, tool_calls) {
                let _ = surface.usage(usage).await;
            }
            // A reply, or a notice, that is the agent's word that the account may not use it is no answer to the
            // prompt: the turn is refused, in the agent's own words. A notice of another failure fails the turn.
            match (notice, close_err) {
                (Some(notice), _) if refuses(&notice) => TurnEnd::Refused { message: notice },
                (Some(notice), _) => failure(quirks, notice, None, None),
                (None, Some(RunError::Cancelled)) => TurnEnd::Interrupted,
                (None, Some(err)) => TurnEnd::Failed { message: format!("The turn's final reply could not be saved: {err:?}"), code: None, reported: false },
                (None, None) if refused_by_text => TurnEnd::Refused { message: reply.said.trim().to_owned() },
                (None, None) => {
                    if let Some(why) = short {
                        let _ = surface.notice(format!("{} stopped early: {why}.", session.preset.label), true).await;
                    }
                    TurnEnd::Completed { text: std::mem::take(&mut reply.last_text), stop_reason, tool_calls }
                }
            }
        }
        Ended::Compact(due, effective_window, answer) => {
            reply.launches_ended(surface.as_ref(), &stop, &mut launched_rows).await;
            let _ = reply.show_held().await;
            let _ = reply.close(surface.as_ref(), ("Cancelled", true), TextClose::Plain).await;
            session.detach(stream, Vec::new()).await;
            let timing = timing_of(started_at_ms, reply.model_time.worked_ms(answered_at), (context.now_ms)());
            if let Some(usage) = usage_of(&answer, reported, reply.cost, &context, timing, tool_calls) {
                let _ = surface.usage(usage).await;
            }
            TurnEnd::CompactNeeded { due, effective_window, tool_calls, withheld_tool_results: std::mem::take(&mut reply.withheld_tool_results) }
        }
        Ended::Gone => {
            reply.launches_ended(surface.as_ref(), &stop, &mut launched_rows).await;
            let _ = reply.show_held().await;
            let _ = reply.close(surface.as_ref(), ("The agent's process ended before this call did.", true), TextClose::Plain).await;
            session.detach(stream, Vec::new()).await;
            TurnEnd::Failed { message: session.closed().to_string(), code: None, reported: false }
        }
        // The agent cancelled the prompt itself: keep any usage it reported with the cancel answer.
        Ended::Agent(answer) => {
            let answer = answer.and_then(Result::ok).unwrap_or(Value::Null);
            let closing = surface.closing();
            reply.launches_ended(closing.as_ref(), &stop, &mut launched_rows).await;
            let _ = reply.close(closing.as_ref(), ("Cancelled", true), TextClose::Plain).await;
            session.detach(stream, Vec::new()).await;
            let timing = timing_of(started_at_ms, reply.model_time.worked_ms(answered_at), (context.now_ms)());
            if let Some(usage) = usage_of(&answer, reported, reply.cost, &context, timing, tool_calls) {
                let _ = closing.usage(usage).await;
            }
            TurnEnd::Interrupted
        }
        // The user stopped the turn, or the session is gone from under the turn: the agent is told to stop, and what
        // the turn showed is closed on a surface whose waits outlive the turn's token.
        Ended::Stopped | Ended::Surface => {
            session.cancel(prompt);
            let closing = surface.closing();
            reply.launches_ended(closing.as_ref(), &stop, &mut launched_rows).await;
            let _ = reply.close(closing.as_ref(), ("Cancelled", true), TextClose::Plain).await;
            session.detach(stream, Vec::new()).await;
            let timing = timing_of(started_at_ms, reply.model_time.worked_ms(answered_at), (context.now_ms)());
            if let Some(usage) = usage_of(&Value::Null, reported, reply.cost, &context, timing, tool_calls) {
                let _ = closing.usage(usage).await;
            }
            TurnEnd::Interrupted
        }
    };
    if !matches!(end, TurnEnd::CompactNeeded { .. }) {
        context.settle_progress(&end);
    }
    end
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

    /// A surface on the test's `clock`: each row it commits and each claim of steers takes `step_ms` of it. It records the
    /// turn's usages, and hands out `steers` until they are claimed.
    #[derive(Clone)]
    struct TimedSurface {
        clock: Arc<std::sync::atomic::AtomicI64>,
        step_ms: i64,
        steers: Arc<std::sync::Mutex<Vec<crate::surface::SteerDelivery>>>,
        usages: Arc<std::sync::Mutex<Vec<TurnUsage>>>,
    }

    impl TimedSurface {
        fn new(clock: &Arc<std::sync::atomic::AtomicI64>, step_ms: i64, steers: Vec<crate::surface::SteerDelivery>) -> Self {
            Self { clock: clock.clone(), step_ms, steers: Arc::new(std::sync::Mutex::new(steers)), usages: Arc::default() }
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
        async fn peek_steers(&self) -> Result<Vec<crate::surface::SteerDelivery>, RunError> {
            Ok(self.steers.lock().unwrap().clone())
        }
        async fn commit_steers(
            &self,
            _queued_ids: Vec<mixdog_core_api::ids::QueuedId>,
            _now_ms: i64,
            _cancel: CancellationToken,
        ) -> Result<Vec<crate::surface::SteerDelivery>, RunError> {
            self.step();
            Ok(std::mem::take(&mut *self.steers.lock().unwrap()))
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
        let surface = TimedSurface::new(&clock, 1_000, Vec::new());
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

    /// A call of a Mixdog tool between two steps of the agent's that stream nothing: the call's run, the commit of its
    /// result's row and the claim of the steer its answer carries are in no span, and the step after it is the agent's
    /// from the moment its answer is sent, to its next call. Each step counts its whole wait, though it streamed no text.
    #[tokio::test]
    async fn a_calls_answer_gives_the_agent_the_turn_back_as_it_is_sent_and_a_step_that_streams_nothing_counts_its_wait() {
        let _ = mixdog_rt::testing::tokens();
        let gated = gated_session().await;
        let clock = Arc::new(std::sync::atomic::AtomicI64::new(0));
        let steer = crate::surface::SteerDelivery {
            queued_ids: vec![mixdog_core_api::ids::QueuedId::from("q-1")],
            content: mixdog_core_api::domain::provider::Content::Text("and the tests too".into()),
            task_notification: false,
        };
        let surface = TimedSurface::new(&clock, 1_000, vec![steer]);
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
            marked: None,
            model_time: ModelTime::starting(0),
            plans: 0,
            handed: 0,
            running: 0,
            planning: 0,
            launches: Vec::new(),
            launched,
            stop: CancellationToken::new(),
            release: CancellationToken::new(),
            pictures: 0,
            shown: HashSet::new(),
            reports: HashSet::new(),
            listed: None,
            tools_digest: None,
            said: String::new(),
            differ: LineDiffer::new(),
            seen_context: None,
            window: None,
            occupancy: None,
            appended: 0,
            mid_turn_compact: None,
            saw_live_usage: false,
            mid_turn_disabled: false,
            withheld_tool_results: Vec::new(),
            cost: None,
            held: None,
            draft: Draft::default(),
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
            reply: Some(LaunchedAnswer {
                ask,
                answer: crate::mcp::result_text("read ran".into(), false),
                due: Due::default(),
                handed_off: false,
                aborted: false,
            }),
        };
        assert!(reply.launch_ended(finished).await.expect("the call's end").is_none());
        let sent = answer_rx.await.expect("the call's answer").to_string();
        assert!(sent.contains("read ran") && sent.contains("and the tests too"), "the answer carries the steer: {sent}");
        assert_eq!(clock.load(std::sync::atomic::Ordering::SeqCst), 7_000, "the row's commit and the steer's claim took 1 s each");
        // The agent's next call, 1 s after the answer reached it.
        clock.store(8_000, std::sync::atomic::Ordering::SeqCst);
        reply.running += 1;
        reply.mark(CallMark::ToolCall).await;
        assert_eq!(reply.model_time.worked_ms(9_000), 2_000, "the step to the first call and the one from the answer's send to the next");
        assert_eq!(speed(reply.model_time.worked_ms(9_000), 200), Some(100.0));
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
            record: None,
            selected_window: None,
            attachments: None,
            pictures: None,
            transcript: None,
            output_produced: None,
            mid_turn_compaction: None,
            defer_final: None,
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

    #[derive(Clone)]
    struct SteerCommitTestSurface {
        steers: Arc<std::sync::Mutex<Vec<crate::surface::SteerDelivery>>>,
        on_commit: Arc<
            dyn Fn(CancellationToken) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<crate::surface::SteerDelivery>, RunError>> + Send>>
                + Send
                + Sync,
        >,
    }

    #[async_trait::async_trait]
    impl TurnSurface for SteerCommitTestSurface {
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
        async fn peek_steers(&self) -> Result<Vec<crate::surface::SteerDelivery>, RunError> {
            Ok(self.steers.lock().unwrap().clone())
        }
        async fn commit_steers(
            &self,
            _queued_ids: Vec<mixdog_core_api::ids::QueuedId>,
            _now_ms: i64,
            cancel: CancellationToken,
        ) -> Result<Vec<crate::surface::SteerDelivery>, RunError> {
            (self.on_commit)(cancel).await
        }
        fn closing(&self) -> Arc<dyn TurnSurface> {
            Arc::new(self.clone())
        }
    }

    /// `deliver_answer` never drops already-committed steers when Stop races after `commit_steers`,
    /// and bounds pre-dequeue `commit_steers` waiting by `due.answer`, leaving steers queued.
    #[tokio::test]
    async fn deliver_answer_preserves_committed_steers_on_stop_and_bounds_pre_dequeue_commit_by_deadline() {
        let _ = mixdog_rt::testing::tokens();
        let processes: Arc<dyn mixdog_core_api::domain::process::ProcessManager> = Arc::new(GatedStdinProcesses {
            active_writes: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            total_writes: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            write_started: Arc::new(tokio::sync::Notify::new()),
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
        let session = AgentSession::test_session_for(connection);

        // Stop fires after `commit_steers` commits the steer -> committed steer must be delivered.
        let cancel = CancellationToken::new();
        let steer = crate::surface::SteerDelivery {
            queued_ids: vec![mixdog_core_api::ids::QueuedId::from("q-post-commit")],
            content: mixdog_core_api::domain::provider::Content::Text("committed steer survives stop".into()),
            task_notification: false,
        };
        let steers = Arc::new(std::sync::Mutex::new(vec![steer.clone()]));
        let cancel_after_commit = cancel.clone();
        let committed_steer = steer.clone();
        let surface: Arc<dyn TurnSurface> = Arc::new(SteerCommitTestSurface {
            steers: steers.clone(),
            on_commit: Arc::new(move |_commit_cancel| {
                let cancel_after_commit = cancel_after_commit.clone();
                let committed_steer = committed_steer.clone();
                Box::pin(async move {
                    cancel_after_commit.cancel();
                    Ok(vec![committed_steer])
                })
            }),
        });
        let context = test_context(cancel);
        let (launched, _launched_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut reply = Reply {
            session: &session,
            surface,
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
            marked: None,
            model_time: ModelTime::starting(0),
            plans: 0,
            handed: 0,
            running: 0,
            planning: 0,
            launches: Vec::new(),
            launched,
            stop: CancellationToken::new(),
            release: CancellationToken::new(),
            pictures: 0,
            shown: HashSet::new(),
            reports: HashSet::new(),
            listed: None,
            tools_digest: None,
            said: String::new(),
            differ: LineDiffer::new(),
            seen_context: None,
            window: None,
            occupancy: None,
            appended: 0,
            mid_turn_compact: None,
            saw_live_usage: false,
            mid_turn_disabled: false,
            withheld_tool_results: Vec::new(),
            cost: None,
            held: None,
            draft: Draft::default(),
        };
        let (answer_tx, answer_rx) = tokio::sync::oneshot::channel();
        let ask = ToolAsk { name: "read".into(), arguments: json!({}), received: tokio::time::Instant::now(), answer: answer_tx };
        reply.deliver_answer(ask, crate::mcp::result_text("base output".into(), false), Due::default(), false).await.expect("deliver");
        let delivered = answer_rx.await.expect("tool answer");
        let rendered = delivered.to_string();
        assert!(rendered.contains("base output"), "base output missing: {rendered}");
        assert!(rendered.contains("committed steer survives stop"), "already-committed steer must not be discarded on Stop: {rendered}");

        // `commit_steers` stalls before dequeue -> cancelled when `due.answer` expires, base sent on time.
        let queued = Arc::new(std::sync::Mutex::new(vec![crate::surface::SteerDelivery {
            queued_ids: vec![mixdog_core_api::ids::QueuedId::from("q-deadline")],
            content: mixdog_core_api::domain::provider::Content::Text("stalled steer stays queued".into()),
            task_notification: false,
        }]));
        let queued_for_commit = queued.clone();
        let surface2: Arc<dyn TurnSurface> = Arc::new(SteerCommitTestSurface {
            steers: queued.clone(),
            on_commit: Arc::new(move |commit_cancel| {
                let queued_for_commit = queued_for_commit.clone();
                Box::pin(async move {
                    commit_cancel.cancelled().await;
                    // Cancelled prior to mutation: leave `queued_for_commit` untouched.
                    assert_eq!(queued_for_commit.lock().unwrap().len(), 1);
                    Err(RunError::Cancelled)
                })
            }),
        });
        let context2 = test_context(CancellationToken::new());
        let mut reply2 = Reply { surface: surface2, context: &context2, ..reply };
        let (answer_tx2, answer_rx2) = tokio::sync::oneshot::channel();
        let ask2 = ToolAsk { name: "read".into(), arguments: json!({}), received: tokio::time::Instant::now(), answer: answer_tx2 };
        let started = tokio::time::Instant::now();
        let due = Due { answer: Some(started + Duration::from_millis(60)), hold: None };
        reply2.deliver_answer(ask2, crate::mcp::result_text("timely base".into(), false), due, false).await.expect("deliver timely");
        assert!(started.elapsed() < Duration::from_millis(300), "commit_steers stall must be bounded by due.answer");
        let delivered2 = answer_rx2.await.expect("timely answer").to_string();
        assert!(delivered2.contains("timely base"), "{delivered2}");
        assert!(!delivered2.contains("stalled steer stays queued"), "{delivered2}");
        assert_eq!(queued.lock().unwrap().len(), 1, "deadline-aborted steer must stay queued");
    }

    /// Finding 1 (ACP route) regression: while a sibling Mixdog tool call is still running (`running > planning`),
    /// `deliver_answer` attaches ready task notifications immediately so any wait ended by a notification delivers
    /// it with this step's tool results, while still holding non-notification user steers for the last sibling.
    #[tokio::test]
    async fn deliver_answer_attaches_task_notifications_with_sibling_running_and_holds_user_steers() {
        let _ = mixdog_rt::testing::tokens();
        let processes: Arc<dyn mixdog_core_api::domain::process::ProcessManager> = Arc::new(GatedStdinProcesses {
            active_writes: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            total_writes: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            write_started: Arc::new(tokio::sync::Notify::new()),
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
        let session = AgentSession::test_session_for(connection);
        let context = test_context(CancellationToken::new());
        let (launched, _launched_rx) = tokio::sync::mpsc::unbounded_channel();

        let make_surface = |items: Vec<crate::surface::SteerDelivery>| -> (Arc<std::sync::Mutex<Vec<crate::surface::SteerDelivery>>>, Arc<dyn TurnSurface>) {
            let queue = Arc::new(std::sync::Mutex::new(items));
            let q = queue.clone();
            let surface: Arc<dyn TurnSurface> = Arc::new(SteerCommitTestSurface {
                steers: queue.clone(),
                on_commit: Arc::new(move |_| {
                    let q = q.clone();
                    Box::pin(async move { Ok(std::mem::take(&mut *q.lock().unwrap())) })
                }),
            });
            (queue, surface)
        };

        let make_reply = |surface: Arc<dyn TurnSurface>, running: usize| Reply {
            session: &session,
            surface,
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
            marked: None,
            model_time: ModelTime::starting(0),
            plans: 0,
            handed: 0,
            running,
            planning: 0,
            launches: Vec::new(),
            launched: launched.clone(),
            stop: CancellationToken::new(),
            release: CancellationToken::new(),
            pictures: 0,
            shown: HashSet::new(),
            reports: HashSet::new(),
            listed: None,
            tools_digest: None,
            said: String::new(),
            differ: LineDiffer::new(),
            seen_context: None,
            window: None,
            occupancy: None,
            appended: 0,
            mid_turn_compact: None,
            saw_live_usage: false,
            mid_turn_disabled: false,
            withheld_tool_results: Vec::new(),
            cost: None,
            held: None,
            draft: Draft::default(),
        };

        // Case 1: Only task notifications queued while a sibling call is running (`running = 1 > planning = 0`) -> delivered now.
        let (notif_q, notif_surface) = make_surface(vec![crate::surface::SteerDelivery {
            queued_ids: vec![mixdog_core_api::ids::QueuedId::from("q-notif-1")],
            content: mixdog_core_api::domain::provider::Content::Text("background job done".into()),
            task_notification: true,
        }]);
        let mut reply_notif = make_reply(notif_surface, 1);
        let (tx1, rx1) = tokio::sync::oneshot::channel();
        let ask1 = ToolAsk { name: "task".into(), arguments: json!({}), received: tokio::time::Instant::now(), answer: tx1 };
        reply_notif.deliver_answer(ask1, crate::mcp::result_text("wait ended".into(), false), Due::default(), false).await.expect("deliver notif");
        let rendered1 = rx1.await.expect("notif answer").to_string();
        assert!(rendered1.contains("wait ended"), "{rendered1}");
        assert!(rendered1.contains("background job done"), "notification must be delivered even with sibling running: {rendered1}");
        assert!(notif_q.lock().unwrap().is_empty(), "notification must be committed");

        // Case 2: Non-notification user steer while a sibling call is running -> held until the last sibling answers.
        let (user_q, user_surface) = make_surface(vec![crate::surface::SteerDelivery {
            queued_ids: vec![mixdog_core_api::ids::QueuedId::from("q-user-1")],
            content: mixdog_core_api::domain::provider::Content::Text("follow-up user prompt".into()),
            task_notification: false,
        }]);
        let mut reply_user = make_reply(user_surface, 1);
        let (tx2, rx2) = tokio::sync::oneshot::channel();
        let ask2 = ToolAsk { name: "read".into(), arguments: json!({}), received: tokio::time::Instant::now(), answer: tx2 };
        reply_user.deliver_answer(ask2, crate::mcp::result_text("read output".into(), false), Due::default(), false).await.expect("deliver user held");
        let rendered2 = rx2.await.expect("held answer").to_string();
        assert!(rendered2.contains("read output"), "{rendered2}");
        assert!(!rendered2.contains("follow-up user prompt"), "user steer must wait for last sibling: {rendered2}");
        assert_eq!(user_q.lock().unwrap().len(), 1, "user steer stays queued");

        // Case 3: Last sibling finishes (`running = 0 == planning = 0`) -> queued user steer is delivered.
        reply_user.running = 0;
        let (tx3, rx3) = tokio::sync::oneshot::channel();
        let ask3 = ToolAsk { name: "read".into(), arguments: json!({}), received: tokio::time::Instant::now(), answer: tx3 };
        reply_user.deliver_answer(ask3, crate::mcp::result_text("last output".into(), false), Due::default(), false).await.expect("deliver user final");
        let rendered3 = rx3.await.expect("final answer").to_string();
        assert!(rendered3.contains("last output"), "{rendered3}");
        assert!(rendered3.contains("follow-up user prompt"), "last sibling must deliver queued user steer: {rendered3}");
        assert!(user_q.lock().unwrap().is_empty(), "user steer committed");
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
            marked: None,
            model_time: ModelTime::starting(0),
            plans: 0,
            handed: 0,
            running: 0,
            planning: 0,
            launches: Vec::new(),
            launched,
            stop: CancellationToken::new(),
            release: CancellationToken::new(),
            pictures: 0,
            shown: HashSet::new(),
            reports: HashSet::new(),
            listed: None,
            tools_digest: None,
            said: String::new(),
            differ: LineDiffer::new(),
            seen_context: Some((1, ContextUse { used: 255_999, size: 256_000 })),
            window: Some(256_000),
            occupancy: Some(255_999),
            appended: 0,
            mid_turn_compact: None,
            saw_live_usage: false,
            mid_turn_disabled: false,
            withheld_tool_results: Vec::new(),
            cost: None,
            held: None,
            draft: Draft::default(),
        };

        // Pre-live (backlog/owed) occupancy after a rollover must NOT trigger mid-turn compaction before first live usage.
        reply.next_request_due(500);
        assert!(reply.mid_turn_compact.is_none(), "next_request_due must wait for saw_live_usage after rollover");

        // Once a live usage_update below the trigger arrives, a tool answer crossing the trigger (256,000) triggers compaction.
        reply.context_reported(&Value::Null, Some((2, ContextUse { used: 255_900, size: 256_000 })), true).await.expect("context_reported");
        assert!(reply.saw_live_usage && !reply.mid_turn_disabled);
        reply.next_request_due(500);
        assert!(
            matches!(reply.mid_turn_compact, Some(MidTurnCompact::Trigger { due, effective_window: 256_000 }) if due.trigger == 256_000 && due.used == 256_400)
        );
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
}
