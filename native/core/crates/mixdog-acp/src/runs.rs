//! One turn of a session whose route names an agent preset. The turn has begun as every turn of the session does
//! (its settings reconciled, its prompt current, its input carrying the turn's context and reminders); from here it
//! runs in that agent.

use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine;
use mixdog_agent::agent_tool::flow::seams::TurnResult;
use mixdog_agent::env::CompactEvent;
use mixdog_agent::env::CompactStatus;
use mixdog_agent::env::CompactTrigger;
use mixdog_agent::limits::MAX_OUTPUT_RECOVERY_LIMIT;
use mixdog_agent::limits::MAX_OUTPUT_RESUME_PROMPT;
use mixdog_agent::limits::REFUSAL_RECOVERY_PROMPT;
use mixdog_agent::response::Termination;
use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_ports::ports::route_facts::AgentAskError;
use mixdog_core_run::run_host::progress::RunProgress;
use mixdog_core_session::session::RunOutcome;
use mixdog_core_session::session::transcript_writer::TurnTranscript;
use mixdog_protocol::ThreadId;
use mixdog_protocol::TurnId;
use mixdog_store::schema::record::Header;
use mixdog_store::schema::record::HeaderChange;
use serde_json::Value;
use serde_json::json;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::agents::AUTH_REQUIRED;
use crate::agents::Agents;
use crate::agents::DEFAULT_MODEL;
use crate::agents::Refusal;
use crate::agents::lock;
use crate::preset::AgentPreset;
use crate::preset::Distribution;
use crate::preset::ProcessScope;
use crate::surface::TurnSurface;
use crate::turn::Ask;
use crate::turn::Pictures;
use crate::turn::TurnContext;
use crate::turn::TurnEnd;

/// The header key a session keeps its agent's own session under: `{ agent, sessionId, prompt }`, `prompt` telling
/// which text of Mixdog's prompt that session holds. The session layer drops it at a fork, a rewind and a clear.
pub const SESSION_KEY: &str = mixdog_core_session::session::turn_ops::AGENT_SESSION;

/// The text of the input row a reply the agent began on its own is shown under.
pub const WAKE_TEXT: &str = "The agent continued after a background command finished.";

/// The agent's session a conversation holds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stored {
    pub session_id: String,
    /// [`crate::session::digest`] of Mixdog's prompt as that session holds it.
    pub prompt: Option<String>,
}

/// The conversation a session holds from before a turn, for an agent whose own session starts without it.
#[async_trait]
pub trait Conversation: Send + Sync {
    /// Summarizes the conversation with Mixdog's own compaction, makes the summary the session's stored context and
    /// returns it as a structured handoff; `None` for a session with no earlier conversation. `Err` tells why no summary was made.
    async fn hand_over(&self) -> Result<Option<mixdog_agent::compact::fresh::Handoff>, String>;

    /// Whether [`Self::hand_over`] has a summary to make now, which takes a model request: `false` for a session with no
    /// earlier conversation, or one whose earlier summary is handed over as it stands.
    fn hand_over_summarizes(&self) -> bool {
        false
    }

    /// The agent's context, as its last turn left the session's reading, has reached the session's compaction
    /// trigger: the reading and the trigger. `None` for a session below it, with automatic compaction off, or with
    /// no reading.
    fn compaction_due(&self) -> Option<Due> {
        None
    }

    /// The session's automatic compaction trigger (in tokens) when running under `effective_window`, or `None` when
    /// automatic compaction is off.
    fn auto_compaction_trigger(&self, _effective_window: u64) -> Option<u64> {
        None
    }

    /// The session's own compaction of the conversation it holds, as a manual Compact makes it: Mixdog's summary
    /// becomes the stored context, then the header stops naming the agent's session, and the summary is returned as
    /// a structured handoff for the session the agent starts next. `None` for a session with nothing to compact; on error,
    /// the header keeps naming the agent's session.
    async fn compact(&self) -> Result<Option<mixdog_agent::compact::fresh::Handoff>, String> {
        self.hand_over().await
    }

    /// Compacts the live in-progress conversation mid-turn (including work committed during this turn), stores
    /// Mixdog's summary as the session's context, then leaves the agent's session behind, and returns the summary as
    /// a structured handoff for the fresh agent session. On error, the agent's session is left intact.
    async fn compact_mid_turn(&self, _effective_window: Option<u64>) -> Result<Option<mixdog_agent::compact::fresh::Handoff>, String> {
        self.compact().await
    }

    /// Whether the conversation holds a standing stored summary that has not yet been delivered
    /// to an agent session (so the next turn must never skip it by reopening an older session).
    fn has_undelivered_summary(&self) -> bool {
        false
    }

    /// Mixdog's prompt for the session as the last summary [`Self::compact`], [`Self::compact_mid_turn`] or
    /// [`Self::hand_over`] stored rebuilt it: the prompt the next turn is asked with, which the agent's session that goes
    /// on from the summary is opened under. `Ok(None)` while no stored summary rebuilt it; `Err` when rebuilding failed
    /// after the compaction was stored so the turn must fail without sending a request under pre-compaction rules.
    fn rebuilt_prompt(&self) -> Result<Option<Option<String>>, String> {
        Ok(None)
    }

    /// The session's folder as it stands now, which a workspace move during the turn changed: the folder the agent's
    /// session that goes on from a summary is opened in. `None` where the conversation does not read it.
    fn live_cwd(&self) -> Option<AbsPath> {
        None
    }
}

/// What the agent's session that goes on from a summary is opened under, the prompt and the folder the next turn is
/// asked with: Mixdog's prompt as the summary rebuilt it, else `rules`, in the session's folder as it stands now, else
/// `cwd`. Fails if rebuilding the prompt after storing the compaction failed. Its tools are the ones the session lists
/// when it opens, which the summary's fold left.
fn after_summary(conversation: &dyn Conversation, rules: Option<String>, cwd: AbsPath) -> Result<(Option<String>, AbsPath), String> {
    let rules = conversation.rebuilt_prompt()?.unwrap_or(rules);
    Ok((rules, conversation.live_cwd().unwrap_or(cwd)))
}

/// The token occupancy at which Mixdog compacts an ACP session: the session's own automatic compaction trigger on the
/// window the agent's context is held in, as for a provider's session. `None` when automatic compaction is off or no
/// effective window is known.
pub(crate) fn effective_compaction_trigger(conversation: &dyn Conversation, effective_window: u64) -> Option<u64> {
    if effective_window == 0 {
        return None;
    }
    conversation.auto_compaction_trigger(effective_window).map(|trigger| trigger.max(1))
}

pub use mixdog_core_run::run_host::session_context_meta::AcpWindow;

/// Resolves the agent's effective context window once across preset quirks, reported/header windows, the common
/// default context policy, and any explicit user selection.
pub(crate) fn resolve_effective_context_window(
    quirks: &crate::preset::Quirks,
    model: &str,
    active_model: Option<&str>,
    reported_window: Option<u64>,
    selected_window: AcpWindow,
) -> Option<u64> {
    let raw_window = reported_window
        .filter(|window| *window > 0)
        .or_else(|| active_model.and_then(|active| quirks.context_window_cap(active)))
        .or_else(|| quirks.context_window_cap(model))
        .or(quirks.default_context_window_cap)
        .or(match selected_window {
            AcpWindow::Tokens(tokens) => Some(tokens),
            _ => None,
        })
        .filter(|window| *window > 0)?;
    let capped = quirks.effective_context_window_for(model, active_model, raw_window);
    Some(selected_window.effective(capped))
}

fn header_positive_u64(header: &Header, key: &str) -> Option<u64> {
    let n = header.get(key).and_then(Value::as_f64)?.floor();
    (n.is_finite() && n >= 1.0).then_some(n as u64)
}

fn header_context_tokens(header: &Header) -> Option<u64> {
    if header.get("lastContextTokensStaleAfterCompact") == Some(&Value::Bool(true)) {
        return None;
    }
    header_positive_u64(header, "lastContextTokens")
}

fn header_context_window(header: &Header, reported: Option<u64>) -> Option<u64> {
    header_positive_u64(header, mixdog_core_session::session::turn_ops::AGENT_WINDOW)
        .or(reported)
        .or_else(|| header_positive_u64(header, "rawContextWindow"))
        .or_else(|| header_positive_u64(header, "contextWindow"))
}

/// A context that reached the session's compaction trigger.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Due {
    pub used: u64,
    pub trigger: u64,
}

/// The loop's event of an automatic compaction pass over the context `due` holds, `duration_ms` long, that ended `status`.
fn pass(due: Due, duration_ms: i64, status: CompactStatus) -> CompactEvent {
    CompactEvent {
        dropped_count: 0,
        dropped: None,
        trigger: CompactTrigger::Auto,
        status,
        before_tokens: due.used,
        duration_ms: duration_ms.max(0) as u64,
        after_tokens: due.used,
        before_messages: 0,
        after_messages: 0,
        pressure_tokens: due.used,
        trigger_tokens: due.trigger,
        boundary_tokens: 0,
        target_budget_tokens: 0,
    }
}

/// The attachments the session's rows name, and where the pictures its agent shows are kept.
#[async_trait]
pub trait Attachments: Send + Sync {
    /// The bytes of the stored attachment `reference` names.
    async fn bytes(&self, reference: &str) -> Option<Vec<u8>>;

    /// The file the stored attachment `reference` names is kept in, for an agent that reads it there; `None` for
    /// attachments that are in no file the agent can open.
    fn path(&self, _reference: &str) -> Option<String> {
        None
    }

    /// The store's own file at `path`, made again where it is gone; `None` for any other path, and where it can never be read
    /// again.
    async fn file_at(&self, _path: &str) -> Option<String> {
        None
    }

    /// Keeps `image`, a picture the agent showed, as Mixdog keeps a picture its own media generation made; `None` where
    /// nothing keeps one, or it could not be kept.
    async fn keep_image(&self, _image: ShownImage) -> Option<KeptImage> {
        None
    }
}

/// A picture the agent showed, to keep.
#[derive(Clone, Debug, PartialEq)]
pub struct ShownImage {
    pub bytes: Vec<u8>,
    pub mime: String,
    /// What the agent made it from, where it says.
    pub prompt: String,
    /// How it was asked for (`aspect`), where the agent says.
    pub options: Value,
    /// The agent's route and the model it ran on.
    pub provider: String,
    pub model: String,
}

/// A kept picture: its media asset, and the file that holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeptImage {
    pub asset_id: String,
    pub path: Option<String>,
}

pub(crate) struct NoAttachments;

#[async_trait]
impl Attachments for NoAttachments {
    async fn bytes(&self, _reference: &str) -> Option<Vec<u8>> {
        None
    }
}

fn failed_coded(provider: &str, message: String, reason: &str, notice: mixdog_agent::env::NoticePayload) -> RunOutcome {
    let mut data = json!({ "reason": reason });
    mixdog_core_session::session::failure_record::attach_failure_notice(&mut data, &notice);
    RunOutcome::Failed(mixdog_core_session::session::failure_record::classified_turn_error(message, provider, data))
}

pub(crate) fn save_error_message(subject: &str, err: &mixdog_core_session::session::run::RunError) -> String {
    match err {
        mixdog_core_session::session::run::RunError::Closed => format!("{subject} could not be saved because the session closed."),
        mixdog_core_session::session::run::RunError::NotApplied => format!("{subject} could not be saved."),
        mixdog_core_session::session::run::RunError::DiskFull => mixdog_agent::env::CommitError::DiskFull.to_string(),
        mixdog_core_session::session::run::RunError::Cancelled => format!("{subject} was cancelled before it could be saved."),
    }
}

pub(crate) fn save_error_notice(subject: &str, err: &mixdog_core_session::session::run::RunError) -> mixdog_agent::env::NoticePayload {
    let subject_key = match subject {
        "The turn's final reply" => "final_reply",
        "The continuation prompt's dispatch intent" => "dispatch_intent",
        _ => "reply",
    };
    let cause = match err {
        mixdog_core_session::session::run::RunError::Closed => "closed",
        mixdog_core_session::session::run::RunError::NotApplied => "not_applied",
        mixdog_core_session::session::run::RunError::DiskFull => return mixdog_agent::env::NoticePayload::new(mixdog_agent::env::DISK_FULL_STOPPED),
        mixdog_core_session::session::run::RunError::Cancelled => "cancelled",
    };
    mixdog_agent::env::NoticePayload::new("acp-save-failed").param("subject", subject_key).param("cause", cause)
}

pub(crate) fn save_failed_end(subject: &str, err: &mixdog_core_session::session::run::RunError) -> TurnEnd {
    TurnEnd::Failed { message: save_error_message(subject, err), code: None, reported: false, notice: Some(save_error_notice(subject, err)) }
}

/// The input row's text: its content, a string or its text parts.
fn prompt_text(input: &Value) -> String {
    match input.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// The input row is the wake an agent's own reply asked for, not something to tell the agent: every other
/// notification of the session (a Goal's continuation, a routine, a shell's end) is a prompt.
pub fn is_wake(input: &Value) -> bool {
    input.pointer("/meta/source").and_then(Value::as_str) == Some("task-notification") && prompt_text(input).contains(WAKE_TEXT)
}

/// The `(agent_id, stored)` recorded in `header`'s [`SESSION_KEY`], without trimming.
pub fn parse_stored_session<H: mixdog_store::schema::shared_header::HeaderFields + ?Sized>(header: &H) -> Option<(String, Stored)> {
    let (agent, session_id, prompt) = mixdog_store::sqlite::acp_sessions::parse_acp_session_header(header)?;
    Some((agent.to_owned(), Stored { session_id: session_id.to_owned(), prompt: prompt.map(str::to_owned) }))
}

/// The session of `preset`'s agent the conversation holds, if its header holds one of that agent's.
pub fn stored_session(header: &Header, preset: &AgentPreset) -> Option<Stored> {
    let (agent, stored) = parse_stored_session(header)?;
    (agent == preset.id).then_some(stored)
}

/// What one turn of a thread on an agent is asked with.
pub struct TurnRequest {
    pub thread: ThreadId,
    pub cwd: AbsPath,
    /// The agent's session the conversation holds (its header's [`SESSION_KEY`]), if it holds one of this agent's.
    pub stored: Option<Stored>,
    /// Mixdog's prompt for the session.
    pub rules: Option<String>,
    /// The turn's input row, as it is sent: the turn's context ahead of the prompt, its reminders behind it.
    pub input: Value,
    pub conversation: Arc<dyn Conversation>,
    pub attachments: Arc<dyn Attachments>,
    /// The session's last measured context occupancy from the header, when fresh.
    pub last_context_tokens: Option<u64>,
    /// The context window persisted on the session header (raw or effective), if any.
    pub context_window: Option<u64>,
}

/// What of a message did not reach the agent: how many images, and the name of each file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct LeftOut {
    pub(crate) images: usize,
    pub(crate) files: Vec<String>,
}

impl LeftOut {
    pub(crate) async fn notify(&self, surface: &dyn TurnSurface, label: &str, supports_images: bool) {
        if self.images > 0 {
            let why = if supports_images { "could not be read".to_owned() } else { format!("{label} takes no images") };
            let payload = mixdog_agent::env::NoticePayload::new("acp-images-not-sent")
                .param("count", self.images.to_string())
                .param("agent", label)
                .param("reason", if supports_images { "unreadable" } else { "unsupported" });
            let _ = surface.coded_notice(format!("{} image(s) of this message were not sent to {label}: {why}.", self.images), true, payload).await;
        }
        if !self.files.is_empty() {
            let named = self.files.iter().map(|name| format!("\"{name}\"")).collect::<Vec<_>>().join(", ");
            let notice = format!("Not sent to {label} (not readable where the session keeps its attachments): {named}.");
            let payload = mixdog_agent::env::NoticePayload::new("acp-files-not-sent").param("agent", label).param("files", named);
            let _ = surface.coded_notice(notice, true, payload).await;
        }
    }
}

/// The name a file part is shown under.
fn file_name(part: &Value) -> &str {
    ["filename", "name"].iter().find_map(|key| part.get(*key).and_then(Value::as_str).filter(|name| !name.is_empty())).unwrap_or("attachment")
}

/// The text of a file that goes into the prompt itself; a longer one is read by the agent from where it is stored.
const EMBEDDED_TEXT_MAX_BYTES: usize = 256 * 1024;

/// `text` as the path of a URI: every byte that is not a path character of one percent-encoded.
fn uri_path(text: &str) -> String {
    let mut path = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' | b':' => path.push(char::from(byte)),
            other => path.push_str(&format!("%{other:02X}")),
        }
    }
    path
}

/// `path` as a `file:` URI.
fn file_uri(path: &str) -> String {
    let path = path.replace('\\', "/");
    format!("{}{}", if path.starts_with('/') { "file://" } else { "file:///" }, uri_path(&path))
}

/// The block an attached file reaches the agent as, together with the path it is linked by, which may be outside `cwd`:
/// where the attachment is stored, or the store's file the core sends it by (its copy, or what it was converted to). A
/// file that is text is in the prompt: an embedded resource where the agent takes one (`embedded`), else a text block
/// under the file's name. Any other file (a PDF, a document), one the core sends by its path (`reference`) and a text too
/// long for the prompt is a link, which the agent reads with a tool of its own: every agent takes a link, and none is sent
/// bytes it may drop. A link says where the user picked the file (`sourcePath`), which grants nothing there. `None` for a
/// file that can be neither read nor linked.
async fn file_block(part: &Value, embedded: bool, attachments: &dyn Attachments, max_embedded_bytes: usize) -> (Option<Value>, Option<String>) {
    let field = |key: &str| part.get(key).and_then(Value::as_str).filter(|text| !text.is_empty());
    let reference = field("attachmentRef");
    let name = file_name(part);
    let stored = reference.and_then(|reference| attachments.path(reference));
    let bytes = match (field("data"), reference) {
        _ if field("reference").is_some() => None,
        (Some(data), _) => base64::engine::general_purpose::STANDARD.decode(data).ok(),
        (None, Some(reference)) => attachments.bytes(reference).await,
        (None, None) => None,
    };
    let text = bytes.and_then(|bytes| String::from_utf8(bytes).ok()).filter(|text| !text.contains('\0'));
    let mime = field("mimeType").or_else(|| field("mediaType"));
    let in_prompt = text.filter(|text| text.len() <= max_embedded_bytes || stored.is_none());
    let sent_by = match field("reference").and_then(|sent| sent.lines().find_map(|line| line.strip_prefix("Path: "))) {
        Some(path) => attachments.file_at(path).await,
        None => None,
    };
    let converted = sent_by.as_deref().filter(|path| reference.is_some_and(|reference| !path.contains(reference)));
    let converted = converted.and_then(|path| path.rsplit(['/', '\\']).next()).map(str::to_owned);
    match (in_prompt, sent_by.or(stored)) {
        (Some(text), stored) => {
            let block = if embedded {
                let uri = stored.as_deref().map_or_else(|| format!("attachment:///{}", uri_path(name)), file_uri);
                json!({ "type": "resource", "resource": { "uri": uri, "mimeType": mime.unwrap_or("text/plain"), "text": text } })
            } else {
                json!({ "type": "text", "text": format!("[Attached file: {name}]\n{text}") })
            };
            (Some(block), stored)
        }
        (None, Some(stored)) => {
            let mut link = json!({ "type": "resource_link", "uri": file_uri(&stored), "name": converted.as_deref().unwrap_or(name) });
            if let Some(mime) = mime.filter(|_| converted.is_none()) {
                link["mimeType"] = json!(mime);
            }
            let what = if converted.is_some() { format!("\"{name}\", converted") } else { "A copy of the file as attached".to_owned() };
            if let Some(picked) = field("sourcePath") {
                link["description"] = json!(format!("{what}; the user's own file is {picked}"));
            } else if converted.is_some() {
                link["description"] = json!(what);
            }
            (Some(link), Some(stored))
        }
        (None, None) => (None, None),
    }
}

/// The session's token estimate of the text prompt `blocks` carry, an embedded file's included.
fn sent_tokens(blocks: &[Value], chars_per_token: Option<f64>) -> u64 {
    let text = |block: &Value| block.get("text").or_else(|| block.pointer("/resource/text")).and_then(Value::as_str).map(str::to_owned);
    blocks.iter().filter_map(text).map(|text| crate::mcp::estimate_agent_tokens(&text, chars_per_token)).sum()
}

/// An input part's `type`, its media type, and whether it is an image.
fn part_kind(part: &Value) -> (Option<&str>, Option<&str>, bool) {
    let kind = part.get("type").and_then(Value::as_str);
    let mime = ["mimeType", "mediaType"].iter().find_map(|key| part.get(*key).and_then(Value::as_str).filter(|mime| !mime.is_empty()));
    let is_image = kind == Some("image") || mime.is_some_and(|mime| mime.starts_with("image/"));
    (kind, mime, is_image)
}

/// Pure syntactic check of whether `input` has any part that could produce a prompt block when `images` is allowed.
fn has_candidate_parts(input: &Value, images: bool) -> bool {
    let Some(Value::Array(parts)) = input.get("content") else {
        return true;
    };
    parts.iter().any(|part| {
        let (kind, _, is_image) = part_kind(part);
        let has_payload = ["data", "attachmentRef"].iter().any(|key| part.get(*key).and_then(Value::as_str).is_some_and(|s| !s.is_empty()));
        match kind {
            Some("text") if part.get("text").is_some_and(Value::is_string) => true,
            Some("image" | "file") if is_image => images && has_payload,
            Some("text" | "file") => has_payload,
            _ => false,
        }
    })
}

/// Formats a single queued [`SteerInput`] as ACP prompt blocks for `_session/steering`: never truncates
/// typed text, preserves attachment blocks, keeps runtime notices / task notifications labelled, and ends
/// with the turn's tail reminder (as a wake turn's prompt does) so the steered input is not the last thing read.
/// Returns `None` when `_session/steering` cannot carry the entry in full (e.g. an image for an agent
/// without image support, an unreadable file, or a linked attachment path requiring session allow-listing),
/// so the entry stays queued for turn-end `session/prompt` delivery instead.
pub(crate) async fn steer_prompt_blocks(
    steer: &mixdog_core_session::session::SteerInput,
    capabilities: (bool, bool),
    attachments: &dyn Attachments,
    tail_reminder: Option<&str>,
) -> Option<Vec<Value>> {
    let is_typed = steer.mode == mixdog_agent::env::SteerMode::Prompt
        && steer.transcript_meta.as_ref().and_then(|meta| meta.get(mixdog_agent::message_row::TYPED)) == Some(&Value::Bool(true));
    let label = if steer.mode == mixdog_agent::env::SteerMode::TaskNotification {
        Some("[Background task notification — from the runtime, not the user]")
    } else if !is_typed {
        Some("[Runtime notice — from the runtime, not the user]")
    } else {
        None
    };
    let content = mixdog_agent::project::steer_value(&steer.content, is_typed, steer.mode);
    let input = match (&content, label) {
        (Value::String(text), Some(label)) => json!({ "role": "user", "content": format!("{label}\n{text}") }),
        (Value::String(text), None) => json!({ "role": "user", "content": text }),
        (Value::Array(items), Some(label)) => {
            let mut parts = Vec::with_capacity(items.len() + 1);
            parts.push(json!({ "type": "text", "text": label }));
            parts.extend(items.iter().cloned());
            json!({ "role": "user", "content": parts })
        }
        (Value::Array(items), None) => json!({ "role": "user", "content": items }),
        _ => json!({ "role": "user", "content": "" }),
    };
    let (mut blocks, left_out, attached) = prompt_blocks(&input, capabilities, attachments).await;
    if blocks.is_empty() || left_out.images > 0 || !left_out.files.is_empty() || !attached.is_empty() {
        return None;
    }
    if let Some(tail) = tail_reminder.filter(|tail| !tail.trim().is_empty()) {
        blocks.push(json!({ "type": "text", "text": tail }));
    }
    Some(blocks)
}

/// The input row as the blocks of a prompt: its text parts as text, its images as image blocks where the agent takes
/// them (`images`), its files as [`file_block`] makes them. Also returns the non-text/file attachment blocks separately
/// so a mid-turn rollover can resend the turn's attachments to the fresh session, along with what was left out and any
/// stored attachment paths to allow for this session.
async fn prompt_blocks_with_attachments(
    input: &Value,
    (images, embedded): (bool, bool),
    attachments: &dyn Attachments,
) -> (Vec<Value>, Vec<Value>, LeftOut, Vec<String>) {
    prompt_blocks_with_attachments_and_limit(input, (images, embedded), attachments, EMBEDDED_TEXT_MAX_BYTES).await
}

async fn prompt_blocks_with_attachments_and_limit(
    input: &Value,
    (images, embedded): (bool, bool),
    attachments: &dyn Attachments,
    max_embedded_bytes: usize,
) -> (Vec<Value>, Vec<Value>, LeftOut, Vec<String>) {
    let text = |text: &str| json!({ "type": "text", "text": text });
    let mut input = std::borrow::Cow::Borrowed(input);
    if input.pointer("/meta/source").and_then(Value::as_str) == Some("task-notification") {
        let short = mixdog_agent::project::short_notes_value(&input["content"], &input["meta"]);
        input.to_mut()["content"] = short;
    }
    let delivery_tag = input.pointer("/meta/deliveryIds").and_then(Value::as_array).and_then(|ids| {
        let qids: Vec<mixdog_core_api::ids::QueuedId> =
            ids.iter().filter_map(Value::as_str).filter(|id| !id.is_empty()).map(mixdog_core_api::ids::QueuedId::from).collect();
        crate::mcp::delivery_tag(&qids)
    });
    let parts = match input.get("content") {
        Some(Value::Array(parts)) => parts,
        Some(Value::String(content)) => {
            let rendered = match delivery_tag {
                Some(tag) if !content.is_empty() => format!("{tag}\n{content}"),
                _ => content.clone(),
            };
            return (vec![text(&rendered)], Vec::new(), LeftOut::default(), Vec::new());
        }
        _ => return (vec![text("")], Vec::new(), LeftOut::default(), Vec::new()),
    };
    let (mut blocks, mut attachment_blocks, mut left_out, mut attached) = (Vec::new(), Vec::new(), LeftOut::default(), Vec::new());
    if let Some(tag) = delivery_tag
        && !parts.is_empty()
    {
        blocks.push(text(&tag));
    }
    for part in parts {
        let (kind, mime, is_image) = part_kind(part);
        match kind {
            Some("text") if part.get("text").is_some_and(Value::is_string) => blocks.extend(part.get("text").and_then(Value::as_str).map(text)),
            Some("image" | "file") if is_image => {
                let data = match (part.get("data").and_then(Value::as_str), part.get("attachmentRef").and_then(Value::as_str)) {
                    _ if !images => None,
                    (Some(data), _) => Some(data.to_owned()),
                    (None, Some(reference)) => attachments.bytes(reference).await.map(|bytes| base64::engine::general_purpose::STANDARD.encode(bytes)),
                    (None, None) => None,
                };
                match data {
                    Some(data) => {
                        let block = json!({ "type": "image", "mimeType": mime.unwrap_or("image/png"), "data": data });
                        attachment_blocks.push(block.clone());
                        blocks.push(block);
                    }
                    None => left_out.images += 1,
                }
            }
            // A stored text attachment is a text part that names its attachment in place of its text.
            Some("text" | "file") => match file_block(part, embedded, attachments, max_embedded_bytes).await {
                (Some(block), stored) => {
                    attachment_blocks.push(block.clone());
                    blocks.push(block);
                    if let Some(stored) = stored {
                        attached.push(stored);
                    }
                }
                (None, _) => left_out.files.push(file_name(part).to_owned()),
            },
            _ => {}
        }
    }
    (blocks, attachment_blocks, left_out, attached)
}

/// The input row as the blocks of a prompt: its text parts as text, its images as image blocks where the agent takes
/// them (`images`), its files as [`file_block`] makes them. Also what was left out and any stored attachment paths to
/// allow for this session.
pub(crate) async fn prompt_blocks(input: &Value, capabilities: (bool, bool), attachments: &dyn Attachments) -> (Vec<Value>, LeftOut, Vec<String>) {
    prompt_blocks_with_text_limit(input, capabilities, attachments, EMBEDDED_TEXT_MAX_BYTES).await
}

/// The input row as the blocks of a prompt: its text parts as text, its images as image blocks where the agent takes
/// them (`images`), its files as [`file_block`] makes them, capping inline expansion of stored text files/pastes at
/// `max_embedded_bytes` (clamped to [`EMBEDDED_TEXT_MAX_BYTES`]).
pub(crate) async fn prompt_blocks_with_text_limit(
    input: &Value,
    capabilities: (bool, bool),
    attachments: &dyn Attachments,
    max_embedded_bytes: usize,
) -> (Vec<Value>, LeftOut, Vec<String>) {
    let limit = max_embedded_bytes.min(EMBEDDED_TEXT_MAX_BYTES);
    let (blocks, _, left_out, attached) = prompt_blocks_with_attachments_and_limit(input, capabilities, attachments, limit).await;
    (blocks, left_out, attached)
}

/// One turn of a thread on `preset`'s agent, reported to `surface`: the agent's process is found or started, its
/// session opened and recorded, its model chosen, and the input sent as a prompt, or, for the wake an agent's own
/// reply asked for, that reply shown. Every wait in it ends with the turn's cancel or the agent's exit.
pub async fn serve(agents: &Arc<Agents>, preset: &AgentPreset, request: TurnRequest, surface: Arc<dyn TurnSurface>, context: TurnContext) -> TurnEnd {
    Box::pin(serve_with_refusal(agents, preset, request, surface, context)).await.0
}

/// Wraps a [`TurnSurface`] to record whether the turn emitted any visible output.
/// Pre-prompt stages, compaction events, notices, header saves, and hidden commits do not flip the flag.
#[derive(Clone)]
struct TrackedSurface {
    inner: Arc<dyn TurnSurface>,
    output_produced: Arc<std::sync::atomic::AtomicBool>,
}

impl TrackedSurface {
    fn mark_output(&self) {
        self.output_produced.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

#[async_trait]
impl TurnSurface for TrackedSurface {
    async fn item_started(&self, item: mixdog_protocol::ThreadItem) -> Result<(), mixdog_core_session::session::run::RunError> {
        self.mark_output();
        self.inner.item_started(item).await
    }
    async fn delta(&self, item: mixdog_protocol::ItemId, text: String) -> Result<(), mixdog_core_session::session::run::RunError> {
        self.mark_output();
        self.inner.delta(item, text).await
    }
    async fn text_settled(&self, item: mixdog_protocol::ItemId) -> Result<(), mixdog_core_session::session::run::RunError> {
        self.inner.text_settled(item).await
    }
    async fn reasoning_delta(&self, item: mixdog_protocol::ItemId, text: String) -> Result<(), mixdog_core_session::session::run::RunError> {
        self.mark_output();
        self.inner.reasoning_delta(item, text).await
    }
    async fn reasoning_completed(&self, item: mixdog_protocol::ItemId, text: String) -> Result<(), mixdog_core_session::session::run::RunError> {
        self.mark_output();
        self.inner.reasoning_completed(item, text).await
    }
    async fn commit(&self, item: mixdog_core_session::session::ItemCommit) -> Result<(), mixdog_core_session::session::run::RunError> {
        if item.visible {
            self.mark_output();
        }
        self.inner.commit(item).await
    }
    async fn commit_final(&self, item: mixdog_core_session::session::ItemCommit) -> Result<(), mixdog_core_session::session::run::RunError> {
        if item.visible {
            self.mark_output();
        }
        self.inner.commit_final(item).await
    }
    async fn notice(&self, text: String, warn: bool) -> Result<(), mixdog_core_session::session::run::RunError> {
        self.inner.notice(text, warn).await
    }
    async fn coded_notice(
        &self,
        text: String,
        warn: bool,
        notice: mixdog_agent::env::NoticePayload,
    ) -> Result<(), mixdog_core_session::session::run::RunError> {
        self.inner.coded_notice(text, warn, notice).await
    }
    async fn context_update(&self, usage: crate::surface::TurnUsage) -> Result<(), mixdog_core_session::session::run::RunError> {
        self.inner.context_update(usage).await
    }
    async fn usage(&self, usage: crate::surface::TurnUsage) -> Result<(), mixdog_core_session::session::run::RunError> {
        self.inner.usage(usage).await
    }
    async fn draft(&self, body: Value) -> Result<(), mixdog_core_session::session::run::RunError> {
        self.inner.draft(body).await
    }
    async fn save_header(&self, change: HeaderChange) -> Result<(), mixdog_core_session::session::run::RunError> {
        self.inner.save_header(change).await
    }
    async fn approve(&self, ask: mixdog_core_api::domain::approval::ApprovalAsk) -> mixdog_protocol::ApprovalResolution {
        self.inner.approve(ask).await
    }
    async fn stage(&self, stage: &str) -> Result<(), mixdog_core_session::session::run::RunError> {
        self.inner.stage(stage).await
    }
    async fn compact_event(&self, event: crate::surface::CompactEvent) -> Result<(), mixdog_core_session::session::run::RunError> {
        self.inner.compact_event(event).await
    }
    async fn call_mark(&self, mark: crate::surface::CallMark) -> Result<(), mixdog_core_session::session::run::RunError> {
        self.inner.call_mark(mark).await
    }
    fn call_epoch(&self) -> u64 {
        self.inner.call_epoch()
    }
    fn closing(&self) -> Arc<dyn TurnSurface> {
        Arc::new(Self { inner: self.inner.closing(), output_produced: self.output_produced.clone() })
    }
}

fn clone_turn_context(base: &TurnContext, record: Option<HeaderChange>, mid_turn_compaction: Option<crate::turn::MidTurnCompaction>) -> TurnContext {
    TurnContext {
        turn: base.turn.clone(),
        model: base.model.clone(),
        effort: base.effort.clone(),
        now_ms: base.now_ms.clone(),
        cancel: base.cancel.clone(),
        progress: base.progress.clone(),
        calls: base.calls.clone(),
        on_tool_result: base.on_tool_result.clone(),
        prompt_permit: None,
        steer_port: base.steer_port.clone(),
        send_now: base.send_now.clone(),
        record,
        selected_window: base.selected_window,
        attachments: base.attachments.clone(),
        pictures: base.pictures.clone(),
        transcript: base.transcript.clone(),
        output_produced: base.output_produced.clone(),
        mid_turn_compaction,
        compaction_guard: base.compaction_guard.clone(),
        call_ids: base.call_ids.clone(),
        defer_final: base.defer_final.clone(),
        defer_cut_short_notice: base.defer_cut_short_notice,
        tail_reminder: base.tail_reminder.clone(),
        fit: base.fit.clone(),
    }
}

fn mid_turn_compaction_for(
    conversation: &Arc<dyn Conversation>,
    after_rollover: bool,
    left_behind: &Arc<std::sync::atomic::AtomicBool>,
) -> crate::turn::MidTurnCompaction {
    let conversation = conversation.clone();
    crate::turn::MidTurnCompaction {
        trigger: Arc::new(move |effective_window| effective_compaction_trigger(conversation.as_ref(), effective_window)),
        after_rollover,
        left_behind: left_behind.clone(),
    }
}

/// The compaction the turn makes before its prompt is sent, as a provider's session decides one before a request: due
/// once the context the last turn left, with the `sending` tokens of what this turn's message adds, reaches the trigger.
#[allow(clippy::too_many_arguments, reason = "the turn's start hands what it holds of the session's context")]
fn pre_turn_compaction_due(
    agents: &Agents,
    preset: &AgentPreset,
    thread: &ThreadId,
    context: &TurnContext,
    last_context_tokens: Option<u64>,
    header_window: Option<u64>,
    conversation: &dyn Conversation,
    sending: u64,
) -> Option<Due> {
    let running = agents.running(thread).filter(|session| session.preset.id == preset.id);
    let active_model = running.as_ref().and_then(|session| session.models().current);
    let known_window = header_window.or_else(|| agents.reported_window(preset, &context.model));
    let effective = resolve_effective_context_window(&preset.quirks, &context.model, active_model.as_deref(), known_window, context.selected_window);
    let policy_due = conversation.compaction_due();
    let cliff_due = last_context_tokens.map(|used| used + sending).and_then(|used| {
        let trigger = effective_compaction_trigger(conversation, effective?)?;
        (used >= trigger).then_some(Due { used, trigger })
    });
    match (policy_due, cliff_due) {
        (Some(a), Some(b)) => Some(if b.trigger < a.trigger { b } else { a }),
        (Some(due), None) | (None, Some(due)) => Some(due),
        (None, None) => None,
    }
}

/// Whether `session` actually connected to Mixdog's MCP tool server and was given an
/// archive-reading tool (`read` or `grep`) that `calls` can execute.
fn session_can_read_archive(session: &crate::session::AgentSession, calls: Option<&mixdog_agent::handed::HandedCalls>) -> bool {
    let Some(calls) = calls else {
        return false;
    };
    session.tools_connected() && (calls.has_tool("read") || calls.has_tool("grep"))
}

fn same_session_continuation_prompt(withheld: Vec<crate::turn::WithheldToolResult>, runtime_note: &str) -> Vec<Value> {
    let mut blocks = Vec::new();
    for result in withheld {
        let error = if result.is_error { ", error" } else { "" };
        let heading = format!(
            "# Completed tool result ({}{error})\nThis tool call already finished before Mixdog attempted mid-turn compaction; its result was withheld instead of delivered directly. Use this result without re-running the call.",
            result.tool_name
        );
        blocks.push(json!({ "type": "text", "text": heading }));
        if result.content.is_empty() {
            blocks.push(json!({ "type": "text", "text": "(empty result)" }));
        } else {
            blocks.extend(result.content);
        }
    }
    blocks.push(json!({ "type": "text", "text": runtime_note }));
    blocks
}

fn failed_compaction_continuation_prompt(withheld: Vec<crate::turn::WithheldToolResult>) -> Vec<Value> {
    same_session_continuation_prompt(
        withheld,
        "[mixdog-runtime] Mixdog could not compact the session context mid-turn. Continue the in-progress turn in this session without repeating already-completed work.",
    )
}

async fn emit_compaction_limit_notice(guard: &mixdog_agent::limits::CompactionGuard, surface: &Arc<dyn TurnSurface>) {
    if let Some(notice) = guard.take_stop_notice() {
        let _ = surface.coded_notice(notice.user_message(), true, notice.notice_payload()).await;
    }
}

fn append_prompt_notice(prompt: &mut Vec<Value>, notice: &str) {
    if let Some(last_text) = prompt.iter_mut().rev().find(|block| block.get("type").and_then(Value::as_str) == Some("text"))
        && let Some(Value::String(text)) = last_text.get_mut("text")
    {
        if !text.is_empty() {
            text.push_str("\n\n");
        }
        text.push_str(notice);
        return;
    }
    prompt.push(json!({ "type": "text", "text": notice }));
}

fn recovery_prompt(instruction: &str, tail_reminder: Option<&str>) -> Vec<Value> {
    let text = match tail_reminder.filter(|t| !t.is_empty()) {
        Some(tail) => format!("{instruction}\n\n{tail}"),
        None => instruction.to_owned(),
    };
    vec![json!({ "type": "text", "text": text })]
}

fn withdrawn_compaction_continuation_prompt(withheld: Vec<crate::turn::WithheldToolResult>) -> Vec<Value> {
    same_session_continuation_prompt(
        withheld,
        "[mixdog-runtime] The session context is already below the compaction trigger. Continue the in-progress turn in this session without repeating already-completed work.",
    )
}

async fn serve_with_refusal(
    agents: &Arc<Agents>,
    preset: &AgentPreset,
    request: TurnRequest,
    surface: Arc<dyn TurnSurface>,
    context: TurnContext,
) -> (TurnEnd, bool) {
    let surface: Arc<dyn TurnSurface> = match &context.output_produced {
        Some(output_produced) => Arc::new(TrackedSurface { inner: surface, output_produced: output_produced.clone() }),
        None => surface,
    };
    let thread = request.thread.clone();
    let conversation = request.conversation.clone();
    let mut context = context;
    if context.attachments.is_none() {
        context.attachments = Some(request.attachments.clone());
    }
    if context.tail_reminder.is_none() {
        context.tail_reminder = request.input.pointer("/meta/tailReminder").and_then(Value::as_str).map(str::to_owned);
    }
    if is_wake(&request.input) {
        // The reply is in the session that asked for this turn. One opened since has none of it, a prompt's turn that ran
        // first has shown it, and one of another preset (the route moved meanwhile) is not this route's to show: the wake
        // then has nothing to show, and is never a prompt.
        let session = agents
            .running(&thread)
            .filter(|running| running.preset.id == preset.id && running.woken() && !running.gone().is_cancelled())
            .and_then(|running| running.try_enter_use().ok().map(|use_guard| (running, use_guard)));
        let Some((session, _use)) = session else {
            let end = TurnEnd::Completed { text: String::new(), stop_reason: None, tool_calls: 0 };
            context.settle_progress(&end);
            return (end, false);
        };
        return (crate::turn::run(&session, surface, Ask::Reply, context).await, false);
    }
    let Begun { mut session, mut session_use, mut prompt, mut record, attached, mut attachment_blocks, mut compaction_failed, rolled_over } =
        match Box::pin(begin(agents, preset, request, &surface, &context)).await {
            Ok(begun) => begun,
            // The turn ended before the agent was asked anything: what the agent queued for it is answered here, whatever
            // step of the start it ended at.
            Err((end, pre_prompt_refusal)) => {
                account_learned(agents, preset, &end).await;
                let why = match &end {
                    TurnEnd::Failed { message, .. } => message.as_str(),
                    _ => "the turn was stopped before it started",
                };
                agents.unrun(&thread, why).await;
                context.settle_progress(&end);
                return (end, pre_prompt_refusal);
            }
        };
    let model = context.model.clone();
    let mut accumulated_tool_calls: u64 = 0;
    let mut accumulated_text = String::new();
    let mut max_output_recovery_count: u32 = 0;
    let mut refusal_retry_used = false;
    let mut after_rollover = rolled_over;
    // The tool calls the agent's current session ran in this turn: none after a rollover is a fresh session.
    let mut calls_since_open: u64 = 0;
    let mut needs_settle: bool;
    let left_behind = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let caller_owns_defer = context.defer_final.is_some();
    let defer_slot = context.defer_final.clone().unwrap_or_else(|| Arc::new(std::sync::Mutex::new(None)));
    let mut prompt_permit = context.prompt_permit.take();
    let end = loop {
        let reports = session.reported_context_reports();
        let compaction =
            (!compaction_failed && !context.compaction_guard.is_stopped()).then(|| mid_turn_compaction_for(&conversation, after_rollover, &left_behind));
        let took_model_notice = !context.cancel.is_cancelled()
            && match context.compaction_guard.take_model_notice() {
                Some(model_notice) => {
                    append_prompt_notice(&mut prompt, model_notice);
                    true
                }
                None => false,
            };
        let mut segment_context = clone_turn_context(&context, record.take(), compaction);
        segment_context.defer_final = Some(defer_slot.clone());
        segment_context.defer_cut_short_notice = true;
        segment_context.prompt_permit = prompt_permit.take();
        let segment_end = crate::turn::run(&session, surface.clone(), Ask::Prompt(prompt), segment_context).await;
        // Only a window the agent reported in this turn is the turn's model's.
        if let Some(reported) = session.context_use().filter(|_| session.reported_context_reports() > reports) {
            let capped = preset.quirks.effective_context_window_for(&model, session.models().current.as_deref(), reported.size);
            agents.window_reported(preset, &model, capped).await;
        }
        enum Rollover {
            Threshold { due: Due, effective_window: u64, withheld_tool_results: Vec<crate::turn::WithheldToolResult> },
            Overflow { message: String, due: Due, effective_window: Option<u64> },
        }
        let rollover = match segment_end {
            TurnEnd::CompactNeeded { due, effective_window, tool_calls, withheld_tool_results } => {
                accumulated_tool_calls += tool_calls;
                calls_since_open += tool_calls;
                needs_settle = true;
                if context.cancel.is_cancelled() {
                    left_behind.store(true, std::sync::atomic::Ordering::SeqCst);
                    break TurnEnd::Interrupted;
                }
                Rollover::Threshold { due, effective_window, withheld_tool_results }
            }
            TurnEnd::ContextOverflow { message, used, effective_window, tool_calls } => {
                accumulated_tool_calls += tool_calls;
                calls_since_open += tool_calls;
                needs_settle = true;
                if context.cancel.is_cancelled() {
                    left_behind.store(true, std::sync::atomic::Ordering::SeqCst);
                    break TurnEnd::Interrupted;
                }
                // A session that holds only the handoff and still overflows is not helped by another summary.
                if (after_rollover && calls_since_open == 0) || compaction_failed || context.compaction_guard.is_stopped() {
                    emit_compaction_limit_notice(&context.compaction_guard, &surface).await;
                    break TurnEnd::ContextOverflow { message, used, effective_window, tool_calls: accumulated_tool_calls };
                }
                let resolved_window = effective_window.or_else(|| {
                    resolve_effective_context_window(
                        &preset.quirks,
                        &model,
                        session.models().current.as_deref(),
                        agents.reported_window(preset, &model),
                        context.selected_window,
                    )
                });
                let trigger = resolved_window.and_then(|window| effective_compaction_trigger(conversation.as_ref(), window)).unwrap_or(used);
                Rollover::Overflow { message, due: Due { used, trigger }, effective_window: resolved_window }
            }
            TurnEnd::CompactionWithdrawn { tool_calls, withheld_tool_results } => {
                accumulated_tool_calls += tool_calls;
                calls_since_open += tool_calls;
                needs_settle = true;
                if context.cancel.is_cancelled() {
                    left_behind.store(true, std::sync::atomic::Ordering::SeqCst);
                    break TurnEnd::Interrupted;
                }
                prompt = withdrawn_compaction_continuation_prompt(withheld_tool_results);
                continue;
            }
            TurnEnd::Completed { text, stop_reason, tool_calls } => {
                if stop_reason.as_deref() == Some("max_tokens") && !context.cancel.is_cancelled() && max_output_recovery_count < MAX_OUTPUT_RECOVERY_LIMIT {
                    accumulated_tool_calls += tool_calls;
                    calls_since_open += tool_calls;
                    if !text.is_empty() {
                        accumulated_text.push_str(&text);
                    }
                    max_output_recovery_count += 1;
                    prompt = recovery_prompt(MAX_OUTPUT_RESUME_PROMPT, context.tail_reminder.as_deref());
                    continue;
                }
                if stop_reason.as_deref() == Some("refusal") && !context.cancel.is_cancelled() && !refusal_retry_used {
                    accumulated_tool_calls += tool_calls;
                    calls_since_open += tool_calls;
                    refusal_retry_used = true;
                    prompt = recovery_prompt(REFUSAL_RECOVERY_PROMPT, context.tail_reminder.as_deref());
                    continue;
                }
                if matches!(stop_reason.as_deref(), Some("max_tokens" | "refusal"))
                    && !context.cancel.is_cancelled()
                    && let Some(why) = crate::turn::cut_short(stop_reason.as_deref())
                {
                    let payload = mixdog_agent::env::NoticePayload::new("acp-stopped-early")
                        .param("agent", preset.label.as_str())
                        .param("reason", stop_reason.as_deref().unwrap_or_default());
                    let _ = surface.coded_notice(format!("{} stopped early: {why}.", preset.label), true, payload).await;
                }
                let final_text = if accumulated_text.is_empty() {
                    text
                } else {
                    accumulated_text.push_str(&text);
                    accumulated_text
                };
                needs_settle = false;
                break TurnEnd::Completed { text: final_text, stop_reason, tool_calls: accumulated_tool_calls + tool_calls };
            }
            other => {
                if took_model_notice
                    && matches!(other, TurnEnd::Failed { .. })
                    && accumulated_tool_calls == 0
                    && accumulated_text.is_empty()
                    && context.output_produced.as_ref().is_some_and(|flag| !flag.load(std::sync::atomic::Ordering::SeqCst))
                {
                    context.compaction_guard.restore_model_notice();
                }
                needs_settle = false;
                break other;
            }
        };
        let (due, window_arg) = match &rollover {
            Rollover::Threshold { due, effective_window, .. } => (*due, Some(*effective_window)),
            Rollover::Overflow { due, effective_window, .. } => (*due, *effective_window),
        };
        let _ = surface.stage("compacting").await;
        let began = (context.now_ms)();
        // Run summarization on its own task so an ACP-backed compactor does not nest a second full turn on the active
        // turn's worker stack.
        let mut compact_task = mixdog_rt::spawn(
            "acp.compact.mid_turn",
            mixdog_rt::TaskClass::Work,
            mixdog_rt::carry_task_locals({
                let conversation = conversation.clone();
                async move { conversation.compact_mid_turn(window_arg).await }
            }),
        );
        let made = tokio::select! {
            biased;
            () = context.cancel.cancelled() => {
                compact_task.abort();
                left_behind.store(true, std::sync::atomic::Ordering::SeqCst);
                drop(session_use.take());
                release_session(agents, preset, &thread, &session.session_id);
                break TurnEnd::Interrupted;
            }
            joined = &mut compact_task => match joined {
                Ok(made) => made,
                Err(error) => Err(format!("mid-turn compaction task failed: {error}")),
            },
        };
        let _ = surface.stage("requesting").await;
        let summary = match made {
            Ok(Some(summary)) => {
                let kind = match &rollover {
                    Rollover::Threshold { .. } => "mid-turn",
                    Rollover::Overflow { .. } => "overflow-recovery",
                };
                mixdog_rt::turn_trace!(
                    "[acp] session={} mixdog compaction {}: {} at {} of trigger {} tokens (window {}), left agent session {} in {}ms",
                    thread.as_str(),
                    kind,
                    preset.id,
                    due.used,
                    due.trigger,
                    window_arg.unwrap_or(0),
                    session.session_id,
                    (context.now_ms)() - began
                );
                let _ = surface.compact_event(pass(due, (context.now_ms)() - began, CompactStatus::Compacted)).await;
                context.compaction_guard.record_compaction();
                emit_compaction_limit_notice(&context.compaction_guard, &surface).await;
                summary
            }
            Ok(None) => {
                if context.cancel.is_cancelled() {
                    left_behind.store(true, std::sync::atomic::Ordering::SeqCst);
                    drop(session_use.take());
                    release_session(agents, preset, &thread, &session.session_id);
                    break TurnEnd::Interrupted;
                }
                let _ = surface.compact_event(pass(due, (context.now_ms)() - began, CompactStatus::NoChange)).await;
                context.compaction_guard.record_compaction();
                emit_compaction_limit_notice(&context.compaction_guard, &surface).await;
                match rollover {
                    Rollover::Threshold { withheld_tool_results, .. } => {
                        tracing::warn!(
                            "[acp] {}'s context reached the mid-turn compaction trigger ({} of {} tokens) with nothing to compact; continuing on agent session {}",
                            preset.id,
                            due.used,
                            due.trigger,
                            session.session_id
                        );
                        compaction_failed = true;
                        prompt = failed_compaction_continuation_prompt(withheld_tool_results);
                        continue;
                    }
                    Rollover::Overflow { message, due, effective_window } => {
                        tracing::warn!("[acp] {} overflowed context on agent session {} with nothing to compact; failing turn", preset.id, session.session_id);
                        break TurnEnd::ContextOverflow { message, used: due.used, effective_window, tool_calls: accumulated_tool_calls };
                    }
                }
            }
            Err(why) => {
                if context.cancel.is_cancelled() {
                    left_behind.store(true, std::sync::atomic::Ordering::SeqCst);
                    drop(session_use.take());
                    release_session(agents, preset, &thread, &session.session_id);
                    break TurnEnd::Interrupted;
                }
                let _ = surface.compact_event(pass(due, (context.now_ms)() - began, CompactStatus::Failed)).await;
                context.compaction_guard.record_compaction();
                emit_compaction_limit_notice(&context.compaction_guard, &surface).await;
                match rollover {
                    Rollover::Threshold { withheld_tool_results, .. } => {
                        tracing::warn!(
                            "[acp] {}'s context reached the mid-turn compaction trigger ({} of {} tokens) and was not summarized: {why}; continuing on agent session {}",
                            preset.id,
                            due.used,
                            due.trigger,
                            session.session_id
                        );
                        let reason = mixdog_core_session::session::failure_record::classify_notice_reason(&why);
                        let text = match mixdog_core_session::session::failure_record::notice_reason_english(reason) {
                            Some(short) => format!(
                                "Mixdog could not summarize the conversation mid-turn for {} ({short}); continuing in the current session.",
                                preset.label
                            ),
                            None => format!("Mixdog could not summarize the conversation mid-turn for {}; continuing in the current session.", preset.label),
                        };
                        let payload = mixdog_agent::env::NoticePayload::new("acp-mid-turn-summary-failed")
                            .param("agent", preset.label.as_str())
                            .param("reason", reason)
                            .detail(why);
                        let _ = surface.coded_notice(text, true, payload).await;
                        compaction_failed = true;
                        prompt = failed_compaction_continuation_prompt(withheld_tool_results);
                        continue;
                    }
                    Rollover::Overflow { message, due, effective_window } => {
                        tracing::warn!(
                            "[acp] {} overflowed context on agent session {} and could not be summarized ({why}); failing turn",
                            preset.id,
                            session.session_id
                        );
                        let reason = mixdog_core_session::session::failure_record::classify_notice_reason(&why);
                        let text = match mixdog_core_session::session::failure_record::notice_reason_english(reason) {
                            Some(short) => {
                                format!("Mixdog could not summarize the conversation after {} overflowed its context ({short}).", preset.label)
                            }
                            None => format!("Mixdog could not summarize the conversation after {} overflowed its context.", preset.label),
                        };
                        let payload = mixdog_agent::env::NoticePayload::new("acp-overflow-summary-failed")
                            .param("agent", preset.label.as_str())
                            .param("reason", reason)
                            .detail(why);
                        let _ = surface.coded_notice(text, true, payload).await;
                        break TurnEnd::ContextOverflow { message, used: due.used, effective_window, tool_calls: accumulated_tool_calls };
                    }
                }
            }
        };
        left_behind.store(true, std::sync::atomic::Ordering::SeqCst);
        after_rollover = true;
        calls_since_open = 0;
        attachment_blocks.extend(session.take_steered_attachments());
        let held = session.hold_server();
        drop(session_use.take());
        release_session(agents, preset, &thread, &session.session_id);
        let (rules, cwd) = match after_summary(conversation.as_ref(), session.rules.clone(), session.cwd.clone()) {
            Ok(next) => next,
            Err(why) => {
                drop(held);
                break prompt_rebuild_failed(why);
            }
        };
        let (new_session, new_use) = tokio::select! {
            biased;
            () = context.cancel.cancelled() => {
                drop(held);
                break TurnEnd::Interrupted;
            }
            opened = agents.open_session(&thread, preset, cwd, None, rules) => match opened {
                Ok(opened) => opened,
                Err(refusal) => {
                    drop(held);
                    break refusal.to_turn_end(preset);
                }
            },
        };
        drop(held);
        if context.model != DEFAULT_MODEL {
            let agent_model = agent_model_id(agents, preset, &new_session, &context.model, context.effort.as_deref());
            let selected = tokio::select! {
                biased;
                () = context.cancel.cancelled() => {
                    drop(new_use);
                    cancel_started_session(agents, preset, &thread, &new_session.session_id, None, &surface).await;
                    break TurnEnd::Interrupted;
                }
                selected = new_session.select_model(&agent_model) => selected,
            };
            if let Err(fault) = selected {
                drop(new_use);
                release_session(agents, preset, &thread, &new_session.session_id);
                break Refusal::Fault(fault).to_turn_end(preset);
            }
        }
        for path in &attached {
            new_session.allow_attached(path);
        }
        let archive_accessible = session_can_read_archive(&new_session, context.calls.as_deref());
        let lead = summary.render_lead(archive_accessible);
        let base_continuation = mixdog_agent::compact::fresh::active_turn_continuation_text(archive_accessible).to_owned();
        let continuation = match context.tail_reminder.as_deref().filter(|t| !t.is_empty()) {
            Some(tail) => format!("{base_continuation}\n\n{tail}"),
            None => base_continuation,
        };
        let mut next_prompt: Vec<Value> =
            new_session.take_unsent_prompt().into_iter().chain([lead]).map(|text| json!({ "type": "text", "text": text })).collect();
        next_prompt.extend(attachment_blocks.iter().cloned());
        next_prompt.push(json!({ "type": "text", "text": continuation }));
        let next_record = session_record(preset, &new_session);
        session = new_session;
        session_use = new_use;
        // What was left behind is the session this rollover just ended.
        left_behind.store(false, std::sync::atomic::Ordering::SeqCst);
        prompt = next_prompt;
        record = Some(next_record);
    };
    drop(session_use);
    // What was steered into this turn is this turn's: a later turn's rollover does not send it.
    drop(session.take_steered_attachments());
    let mut end = end;
    let take_deferred = || defer_slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
    // The agent connects to the session's tool server while it opens the session, or after it when that attempt took
    // too long: one that has not by the end of a turn it answered works with its own tools only.
    let unconnected = matches!(end, TurnEnd::Completed { .. }) && session.take_unconnected();
    if unconnected {
        // Flush any deferred reply unmarked before the notice so the notice still follows the reply and nothing
        // follows a marked final.
        if let Some(item) = take_deferred()
            && let Err(err) = surface.commit(item.clone()).await
        {
            end = deferred_commit_failed(&surface, item, err).await;
            needs_settle = true;
        }
        if matches!(end, TurnEnd::Completed { .. }) {
            let payload = mixdog_agent::env::NoticePayload::new("acp-tools-unconnected").param("agent", preset.label.as_str());
            let _ = surface
                .coded_notice(
                    format!(
                        "{} did not take Mixdog's tools: it never connected to the session's tool server, and works with its own tools only.",
                        preset.label
                    ),
                    true,
                    payload,
                )
                .await;
        }
    } else if !caller_owns_defer {
        if let Some(item) = take_deferred() {
            if matches!(end, TurnEnd::Completed { .. }) {
                if let Err(err) = surface.commit_final(item.clone()).await {
                    end = deferred_commit_failed(&surface, item, err).await;
                    needs_settle = true;
                }
            } else {
                let _ = surface.closing().commit(item).await;
            }
        }
    } else if !matches!(end, TurnEnd::Completed { .. })
        && let Some(item) = take_deferred()
    {
        let _ = surface.closing().commit(item).await;
    }
    if needs_settle {
        context.settle_progress(&end);
    }
    account_learned(agents, preset, &end).await;
    // The agent's session is gone: the conversation stops naming it, and the next turn starts a new one with the
    // conversation handed over. A record that cannot be dropped fails to reopen there, which hands it over too.
    if matches!(end, TurnEnd::Failed { code: Some(crate::turn::SESSION_NOT_FOUND), .. }) {
        agents.end_process(&thread);
        let _ = surface.save_header(unset_session_change()).await;
    }
    // The agent's session was cancelled for a rollover that never came: it holds answers given only to move on to a
    // fresh session, so the conversation stops naming it and the next turn hands the conversation over to a new one.
    if left_behind.load(std::sync::atomic::Ordering::SeqCst) {
        agents.abandon_shared(preset, &session.session_id);
        agents.end_process(&thread);
        unset_session(&surface).await;
    }
    (end, false)
}

/// What a turn of `preset`'s agent, a session's or a one-off question's, learned of the account is the agent's state
/// from here. A refusal stands, in the agent's words, through every check and a restart of the app, until a sign-in
/// succeeds or the agent answers a turn.
async fn account_learned(agents: &Agents, preset: &AgentPreset, end: &TurnEnd) {
    match end {
        TurnEnd::Refused { message } => agents.refused(preset, message).await,
        TurnEnd::Completed { .. } => agents.answered(preset).await,
        TurnEnd::Failed { message, code: Some(AUTH_REQUIRED), notice, .. } => {
            let cause = notice.as_ref().and_then(|n| n.detail.as_deref()).unwrap_or(message.as_str());
            agents.signed_out(preset, cause.to_owned()).await;
        }
        _ => {}
    }
}

fn unset_session_change() -> HeaderChange {
    HeaderChange { set: Default::default(), unset: vec![SESSION_KEY.to_owned()], patch: Default::default() }
}

async fn unset_session(surface: &Arc<dyn TurnSurface>) {
    let _ = surface.closing().save_header(unset_session_change()).await;
}

async fn cancel_started_session(
    agents: &Agents,
    preset: &AgentPreset,
    thread: &ThreadId,
    session_id: &str,
    stored: Option<&Stored>,
    surface: &Arc<dyn TurnSurface>,
) {
    if preset.scope == ProcessScope::Shared {
        agents.abandon_shared(preset, session_id);
        if let Some(stored) = stored {
            agents.abandon_shared(preset, &stored.session_id);
            unset_session(surface).await;
        }
    }
    agents.end_process(thread);
}

/// Ends the agent's session `session_id` of `thread`: given up on its preset's shared server, and its process ended.
fn release_session(agents: &Agents, preset: &AgentPreset, thread: &ThreadId, session_id: &str) {
    if preset.scope == ProcessScope::Shared {
        agents.abandon_shared(preset, session_id);
    }
    agents.end_process(thread);
}

/// The end of a turn none of whose message could be sent to the agent.
fn nothing_sendable(preset: &AgentPreset) -> TurnEnd {
    TurnEnd::Failed {
        message: format!("Nothing of this message could be sent to {}.", preset.label),
        code: None,
        reported: false,
        notice: Some(mixdog_agent::env::NoticePayload::new("acp-nothing-sendable").param("agent", preset.label.as_str())),
    }
}

/// The end of a turn whose prompt could not be rebuilt after its compaction was stored.
fn prompt_rebuild_failed(why: String) -> TurnEnd {
    TurnEnd::Failed {
        message: why.clone(),
        code: None,
        reported: false,
        notice: Some(mixdog_agent::env::NoticePayload::new("acp-prompt-rebuild-failed").detail(why)),
    }
}

/// The header change that records `session` as the conversation's agent session.
fn session_record(preset: &AgentPreset, session: &crate::session::AgentSession) -> HeaderChange {
    let record = json!({ "agent": preset.id, "sessionId": session.session_id, "prompt": session.prompt, "images": session.images });
    HeaderChange { set: std::iter::once((SESSION_KEY.to_owned(), record)).collect(), unset: Vec::new(), patch: Default::default() }
}

/// The agent's own id of the route's `model` at `effort` that `session` runs.
pub(crate) fn agent_model_id(agents: &Agents, preset: &AgentPreset, session: &crate::session::AgentSession, model: &str, effort: Option<&str>) -> String {
    let provider_effort = agents.provider_effort(&preset.provider);
    crate::tiers::agent_model_for(&session.models(), &preset.quirks.effort_tiers, model, effort, provider_effort.as_deref())
}

/// The turn's end once the commit of its deferred final reply `item` failed with `err`: a cancel commits it on the
/// closing surface and interrupts the turn; any other failure fails it.
async fn deferred_commit_failed(
    surface: &Arc<dyn TurnSurface>,
    item: mixdog_core_session::session::ItemCommit,
    err: mixdog_core_session::session::run::RunError,
) -> TurnEnd {
    match err {
        mixdog_core_session::session::run::RunError::Cancelled => {
            let _ = surface.closing().commit(item).await;
            TurnEnd::Interrupted
        }
        err => save_failed_end("The turn's final reply", &err),
    }
}

struct Begun {
    session: Arc<crate::session::AgentSession>,
    session_use: Option<crate::shared::SessionUse>,
    prompt: Vec<Value>,
    record: Option<HeaderChange>,
    attached: Vec<String>,
    attachment_blocks: Vec<Value>,
    compaction_failed: bool,
    rolled_over: bool,
}

/// The start of a prompt's turn: the agent's process found or started, its session opened, its model chosen, and the
/// prompt's blocks made, with the header change that records the session with the conversation once the prompt is
/// sent (`None` when the record stands). `Err` is the end of a turn that never reached the agent.
#[allow(clippy::result_large_err, reason = "the refused turn's end, moved out once")]
async fn begin(
    agents: &Arc<Agents>,
    preset: &AgentPreset,
    request: TurnRequest,
    surface: &Arc<dyn TurnSurface>,
    context: &TurnContext,
) -> Result<Begun, (TurnEnd, bool)> {
    let TurnRequest { thread, mut cwd, stored, mut rules, input, conversation, attachments, last_context_tokens, context_window } = request;
    let refused = |refusal: Refusal| {
        let eligible = !matches!(refusal, Refusal::Closed);
        (refusal.to_turn_end(preset), eligible)
    };
    // A model of another preset of the agent is never asked of this one: the route goes nowhere until it names that preset.
    if let Some((why, payload)) = agents.refuses_model_notice(preset, &context.model) {
        return Err((TurnEnd::Failed { message: why, code: None, reported: false, notice: Some(payload) }, true));
    }
    // Reject prompts with no sendable candidate parts before compaction, opening a new session, or running handover.
    let known_images = agents.running(&thread).filter(|running| running.preset.id == preset.id).is_none_or(|running| running.images);
    if !has_candidate_parts(&input, known_images) {
        let (_, left_out, _) = prompt_blocks(&input, (known_images, false), attachments.as_ref()).await;
        left_out.notify(surface.as_ref(), &preset.label, known_images).await;
        return Err((nothing_sendable(preset), false));
    }
    // The session compacts where a provider's does: before the request is sent, once the context the last turn left
    // has reached the session's trigger. The agent owns the context, so the
    // compaction is the one a manual Compact makes of an agent's session: Mixdog's summary becomes the stored context,
    // the agent's session is left behind, and this turn opens a new one on the summary. A summary that cannot be made
    // leaves the agent's session as it is.
    let mut stored = stored;
    let mut compacted = None;
    let mut compaction_failed = false;
    // What the turn's message adds to the agent's context is what its prompt carries: its text and the text of each file
    // that goes inline. It counts for a turn with a session to go on in whose context the last turn left, and the prompt
    // made to count it is the one sent where the session the turn goes on in takes what it was made for.
    let made_for =
        agents.running(&thread).filter(|running| running.preset.id == preset.id).map_or((known_images, false), |running| (running.images, running.embedded));
    let made = match (&stored, last_context_tokens) {
        (Some(_), Some(_)) => Some((made_for, prompt_blocks_with_attachments(&input, made_for, attachments.as_ref()).await)),
        _ => None,
    };
    let sending = made.as_ref().map_or(0, |(_, (blocks, ..))| sent_tokens(blocks, preset.quirks.chars_per_token()));
    if let (Some(_), Some(due)) =
        (&stored, pre_turn_compaction_due(agents, preset, &thread, context, last_context_tokens, context_window, conversation.as_ref(), sending))
    {
        if context.compaction_guard.is_stopped() {
            emit_compaction_limit_notice(&context.compaction_guard, surface).await;
        } else {
            // The pass shows as a provider's does: the spinner's `compacting` while the summary is made, the divider of the
            // compaction it stores, and the loop's marker of the pass, which the session shows where the loop's would be.
            let _ = surface.stage("compacting").await;
            let began = (context.now_ms)();
            let mut compact_task = mixdog_rt::spawn(
                "acp.compact.pre_turn",
                mixdog_rt::TaskClass::Work,
                mixdog_rt::carry_task_locals({
                    let conversation = conversation.clone();
                    async move { conversation.compact().await }
                }),
            );
            let made = tokio::select! {
                biased;
                // The process holds the session the compaction was leaving behind: it ends with the stop, as the session
                // is not to be continued past a compaction that may have been stored.
                () = context.cancel.cancelled() => {
                    compact_task.abort();
                    agents.end_process(&thread);
                    return Err((TurnEnd::Interrupted, false));
                }
                joined = &mut compact_task => match joined {
                    Ok(made) => made,
                    Err(error) => Err(format!("pre-turn compaction task failed: {error}")),
                },
            };
            let _ = surface.stage("requesting").await;
            match made {
                Ok(Some(summary)) => {
                    mixdog_rt::turn_trace!(
                        "[acp] session={} mixdog compaction before the turn: {} at {} of trigger {} tokens in {}ms",
                        thread.as_str(),
                        preset.id,
                        due.used,
                        due.trigger,
                        (context.now_ms)() - began
                    );
                    let _ = surface.compact_event(pass(due, (context.now_ms)() - began, CompactStatus::Compacted)).await;
                    context.compaction_guard.record_compaction();
                    emit_compaction_limit_notice(&context.compaction_guard, surface).await;
                    compacted = Some(summary);
                    stored = None;
                    match after_summary(conversation.as_ref(), rules, cwd) {
                        Ok((rebuilt, moved)) => {
                            rules = rebuilt;
                            cwd = moved;
                        }
                        Err(why) => {
                            if preset.scope == ProcessScope::Shared
                                && let Some(running) = agents.running(&thread)
                            {
                                agents.abandon_shared(preset, &running.session_id);
                            }
                            agents.end_process(&thread);
                            return Err((prompt_rebuild_failed(why), false));
                        }
                    }
                }
                Ok(None) => {
                    if context.cancel.is_cancelled() {
                        agents.end_process(&thread);
                        return Err((TurnEnd::Interrupted, false));
                    }
                    tracing::warn!(
                        "[acp] {}'s context reached the compaction trigger ({} of {} tokens) with nothing to compact; continuing in the current session",
                        preset.id,
                        due.used,
                        due.trigger
                    );
                    let _ = surface.compact_event(pass(due, (context.now_ms)() - began, CompactStatus::NoChange)).await;
                    context.compaction_guard.record_compaction();
                    emit_compaction_limit_notice(&context.compaction_guard, surface).await;
                    compaction_failed = true;
                }
                Err(why) => {
                    if context.cancel.is_cancelled() {
                        agents.end_process(&thread);
                        return Err((TurnEnd::Interrupted, false));
                    }
                    tracing::warn!(
                        "[acp] {}'s context reached the compaction trigger ({} of {} tokens) and was not summarized: {why}",
                        preset.id,
                        due.used,
                        due.trigger
                    );
                    let _ = surface.compact_event(pass(due, (context.now_ms)() - began, CompactStatus::Failed)).await;
                    context.compaction_guard.record_compaction();
                    emit_compaction_limit_notice(&context.compaction_guard, surface).await;
                    let reason = mixdog_core_session::session::failure_record::classify_notice_reason(&why);
                    let text = match mixdog_core_session::session::failure_record::notice_reason_english(reason) {
                        Some(short) => format!(
                            "Mixdog could not summarize the conversation before the turn for {} ({short}); continuing in the current session.",
                            preset.label
                        ),
                        None => format!("Mixdog could not summarize the conversation before the turn for {}; continuing in the current session.", preset.label),
                    };
                    let payload = mixdog_agent::env::NoticePayload::new("acp-pre-turn-summary-failed")
                        .param("agent", preset.label.as_str())
                        .param("reason", reason)
                        .detail(why);
                    let _ = surface.coded_notice(text, true, payload).await;
                    compaction_failed = true;
                }
            }
        }
    }
    // Never skip a standing stored summary by reopening an older agent session: clear the stale
    // `SESSION_KEY` before opening so the turn opens fresh and hands over the stored summary.
    if stored.is_some() && conversation.has_undelivered_summary() {
        if preset.scope == ProcessScope::Shared
            && let Some(stored) = stored.as_ref()
        {
            agents.abandon_shared(preset, &stored.session_id);
        }
        unset_session(surface).await;
        stored = None;
    }
    let rolled_over = compacted.is_some();
    // The shared server the ended session ran on serves the session opened next on it, with no close in between.
    let held = if stored.is_none() {
        let held = agents.hold_shared(&thread, preset);
        // The conversation holds no agent session to continue (its first agent turn, or a fork, a rewind, a clear or
        // Mixdog's own turns since): a process still running for the thread holds one that is not this conversation's.
        agents.end_process(&thread);
        held
    } else {
        None
    };
    let readying = (context.now_ms)();
    let resolved = tokio::select! {
        biased;
        () = context.cancel.cancelled() => {
            // The stop ended a wait for an agent that has not closed the prompt cancelled before: it is not waited on again.
            if let Some(running) = agents.running(&thread).filter(|running| running.holds_cancelled_prompt()) {
                agents.abandon_shared(preset, &running.session_id);
                agents.end_process(&thread);
                if preset.scope.uses_server_lifecycle() && stored.is_some() {
                    unset_session(surface).await;
                }
            } else if preset.scope == ProcessScope::Shared && stored.as_ref().is_some_and(|stored| agents.is_abandoned(preset, &stored.session_id)) {
                unset_session(surface).await;
            }
            return Err((TurnEnd::Interrupted, false));
        }
        resolved = agents.resolve_running(&thread, preset, &cwd, stored.clone(), rules.as_deref()) => match resolved {
            Ok(resolved) => resolved,
            Err(refusal) => return Err(refused(refusal)),
        },
    };
    let (mut session, mut session_use, header_cleared) = match resolved {
        crate::agents::ExistingSession::Reuse(session, session_use) => (session, session_use, false),
        crate::agents::ExistingSession::Open { stored: open_stored, abandoned } => {
            // Unset an abandoned SESSION_KEY promptly before blocking on opening a replacement session.
            let header_cleared = abandoned && stored.is_some();
            if header_cleared {
                unset_session(surface).await;
            }
            let (session, session_use) = tokio::select! {
                biased;
                () = context.cancel.cancelled() => return Err((TurnEnd::Interrupted, false)),
                opened = agents.open_session(&thread, preset, cwd.clone(), open_stored, rules) => match opened {
                    Ok(opened) => opened,
                    Err(refusal) => return Err(refused(refusal)),
                },
            };
            (session, session_use, header_cleared)
        }
    };
    drop(held);
    let newly_opened = session.handoff_pending() || stored.as_ref().map(|stored| stored.session_id.as_str()) != Some(session.session_id.as_str());
    mixdog_rt::turn_trace!(
        "[acp] session={} {} agent session {} of {} ready in {}ms",
        thread.as_str(),
        if newly_opened { "new" } else { "running" },
        session.session_id,
        preset.id,
        (context.now_ms)() - readying
    );
    // Build the prompt blocks before running handover or selecting a model so an all-dropped prompt never triggers
    // handover or leaves a newly opened session orphaned.
    let capabilities = (session.images, session.embedded);
    let (mut blocks, attachment_blocks, left_out, attached) = match made.filter(|(made_for, _)| *made_for == capabilities) {
        Some((_, made)) => made,
        None => prompt_blocks_with_attachments(&input, capabilities, attachments.as_ref()).await,
    };
    left_out.notify(surface.as_ref(), &preset.label, session.images).await;
    if blocks.is_empty() {
        drop(session_use);
        if newly_opened {
            session.close().await;
            agents.end_process(&thread);
        }
        return Err((nothing_sendable(preset), false));
    }
    // What rides the prompt ahead of the user's own blocks.
    let mut lead: Vec<String> = Vec::new();
    let fresh = session.handoff_pending() || header_cleared || newly_opened;
    if fresh {
        // The agent's session starts without the conversation the Mixdog session holds (the route came to the agent in
        // the middle of it, a fork, a rewind, or a session the agent could not reopen): Mixdog's own compaction
        // summarizes it once, the summary becomes the session's stored context, and the agent reads it ahead of the
        // user's message. Its session is recorded only once the prompt that carries the summary is written to it, so
        // a summary that failed, or one the turn was stopped before sending, is handed over by the next turn and the
        // agent never goes on blind.
        let automatic = compacted.is_some();
        let mut summarized = false;
        let handed = match compacted {
            // The automatic compaction above made the summary and told of it.
            Some(summary) => Ok(Some(summary)),
            // The summary is the session's compaction too: the spinner shows it as one while it is made.
            None => {
                summarized = conversation.hand_over_summarizes();
                if summarized {
                    let _ = surface.stage("compacting").await;
                }
                let handed = tokio::select! {
                    biased;
                    () = context.cancel.cancelled() => {
                        drop(session_use);
                        cancel_started_session(agents, preset, &thread, &session.session_id, stored.as_ref(), surface).await;
                        return Err((TurnEnd::Interrupted, false));
                    }
                    handed = conversation.hand_over() => handed,
                };
                if summarized {
                    let _ = surface.stage("requesting").await;
                }
                handed
            }
        };
        match handed {
            Ok(Some(summary)) => {
                // An automatic compaction shows as a provider's does, by the divider of what it stored;
                // a first-time hand-over or standing-summary delivery emits no notice, while replacing an
                // earlier ACP session with a freshly summarized one tells the user why.
                if !automatic && (session.restarted || (stored.is_some() && summarized)) {
                    let notice = format!("{} could not reopen its earlier session: the conversation above was summarized for the new one.", preset.label);
                    let payload = mixdog_agent::env::NoticePayload::new("acp-session-reopened-summarized").param("agent", preset.label.as_str());
                    let _ = surface.coded_notice(notice, false, payload).await;
                }
                // The summary's fold may have moved the prompt or the tools the session was opened with, and the session's
                // folder may have moved while it was made: the session, which holds nothing yet, is opened again under what
                // the next turn is asked with, which goes on in it.
                let (rebuilt, moved) = match after_summary(conversation.as_ref(), session.rules.clone(), session.cwd.clone()) {
                    Ok(next) => next,
                    Err(why) => {
                        drop(session_use);
                        let _ = session.close().await;
                        if preset.scope == ProcessScope::Shared {
                            agents.abandon_shared(preset, &session.session_id);
                            if let Some(stored) = stored.as_ref() {
                                agents.abandon_shared(preset, &stored.session_id);
                            }
                        }
                        if stored.is_some() {
                            unset_session(surface).await;
                        }
                        agents.end_process(&thread);
                        return Err((prompt_rebuild_failed(why), false));
                    }
                };
                // The comparison reads the session's tools as they stand now: a stop ends that wait as it ends the close's.
                let goes_on = tokio::select! {
                    biased;
                    () = context.cancel.cancelled() => None,
                    goes_on = crate::agents::goes_on_in(&session, preset, &moved, rebuilt.as_deref()) => Some(goes_on),
                };
                let Some(goes_on) = goes_on else {
                    drop(session_use);
                    cancel_started_session(agents, preset, &thread, &session.session_id, stored.as_ref(), surface).await;
                    return Err((TurnEnd::Interrupted, false));
                };
                if !goes_on {
                    drop(session_use);
                    let held = session.hold_server();
                    let closed = tokio::select! {
                        biased;
                        () = context.cancel.cancelled() => false,
                        () = session.close() => true,
                    };
                    if !closed {
                        cancel_started_session(agents, preset, &thread, &session.session_id, stored.as_ref(), surface).await;
                        return Err((TurnEnd::Interrupted, false));
                    }
                    agents.end_process(&thread);
                    let replaced = session.session_id.clone();
                    (session, session_use) = tokio::select! {
                        biased;
                        () = context.cancel.cancelled() => return Err((TurnEnd::Interrupted, false)),
                        opened = agents.open_session(&thread, preset, moved, None, rebuilt) => match opened {
                            Ok(opened) => opened,
                            Err(refusal) => return Err(refused(refusal)),
                        },
                    };
                    drop(held);
                    mixdog_rt::turn_trace!(
                        "[acp] session={} new agent session {} of {} holds what the hand-over left, in place of {replaced}",
                        thread.as_str(),
                        session.session_id,
                        preset.id
                    );
                }
                let archive_accessible = session_can_read_archive(&session, context.calls.as_deref());
                lead.push(summary.render_lead(archive_accessible));
            }
            Ok(None) => {}
            Err(why) => {
                drop(session_use);
                agents.end_process(&thread);
                let reason = mixdog_core_session::session::failure_record::classify_notice_reason(&why);
                let payload =
                    mixdog_agent::env::NoticePayload::new("acp-summary-failed").param("agent", preset.label.as_str()).param("reason", reason).detail(&why);
                return Err((
                    TurnEnd::Failed {
                        message: format!("The conversation could not be summarized for {}: {why}", preset.label),
                        code: None,
                        reported: false,
                        notice: Some(payload),
                    },
                    false,
                ));
            }
        }
    }
    // Saved by the turn once the prompt is written: a session is never recorded as holding a summary or a prompt the
    // turn was stopped before sending.
    let record = (fresh || stored.as_ref().and_then(|stored| stored.prompt.as_deref()) != session.prompt.as_deref()).then(|| session_record(preset, &session));
    if context.model != DEFAULT_MODEL {
        let model = agent_model_id(agents, preset, &session, &context.model, context.effort.as_deref());
        let selected = tokio::select! {
            biased;
            // A request the agent never answers leaves its process in a state nobody knows: it is not kept.
            () = context.cancel.cancelled() => {
                drop(session_use);
                cancel_started_session(agents, preset, &thread, &session.session_id, stored.as_ref(), surface).await;
                return Err((TurnEnd::Interrupted, false));
            }
            selected = session.select_model(&model) => selected,
        };
        if let Err(fault) = selected {
            return Err(refused(Refusal::Fault(fault)));
        }
    }
    for path in &attached {
        session.allow_attached(path);
    }
    // An agent whose system prompt takes nothing from its client is given Mixdog's prompt in the text of the first
    // prompt its session gets, and again when the prompt changed.
    let mut prompt: Vec<Value> = session.take_unsent_prompt().into_iter().chain(lead).map(|text| json!({ "type": "text", "text": text })).collect();
    prompt.append(&mut blocks);
    Ok(Begun { session, session_use, prompt, record, attached, attachment_blocks, compaction_failed, rolled_over })
}

/// One turn of a session on `preset`'s agent, begun.
pub struct AgentTurn {
    pub thread: ThreadId,
    pub turn: TurnId,
    /// The header the turn runs on.
    pub header: Header,
    /// The turn's input row, as it is sent.
    pub input: Value,
    /// Mixdog's prompt for the session, as the header holds it.
    pub rules: Option<String>,
    pub surface: Arc<dyn TurnSurface>,
    pub cancel: CancellationToken,
    pub progress: Option<watch::Sender<RunProgress>>,
    pub transcript: Option<TurnTranscript>,
    /// The session's tools, each call run as the loop runs one.
    pub calls: Option<Arc<mixdog_agent::handed::HandedCalls>>,
    pub conversation: Arc<dyn Conversation>,
    pub attachments: Arc<dyn Attachments>,
    /// The hook of the job that owns a sub-agent's turn: told each tool result the turn gains.
    pub on_tool_result: Option<crate::turn::ToolResultHook>,
    /// Reserved terminal-steer permit handed to the ACP prompt writer.
    pub prompt_permit: Option<crate::turn::PromptSteerHandoff>,
    /// Optional run port for ACP send-now (`turn/steer` -> prioritize) and capability-gated `_session/steering`.
    pub steer_port: Option<mixdog_core_session::session::RunPort>,
    /// Optional slot populated when ACP send-now cancels the running prompt so the outer loop sends the entry alone.
    pub send_now: Option<Arc<std::sync::Mutex<Option<mixdog_core_api::ids::QueuedId>>>>,
    /// Set once the turn emits any visible output (text, reasoning, tool call, image card, or visible row).
    pub output_produced: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// Slot for an outer turn loop that decides after this round whether the turn continues or ends.
    pub defer_final: Option<Arc<std::sync::Mutex<Option<mixdog_core_session::session::ItemCommit>>>>,
    /// Shared logical-turn compaction guard across outer continuation rounds and segments.
    pub compaction_guard: mixdog_agent::limits::CompactionGuard,
}

/// The folders the agent writes what it makes in: the home Mixdog keeps for an agent it installs, and the agent/user
/// homes for a CLI.
fn agent_homes(agents: &Agents, preset: &AgentPreset) -> Vec<AbsPath> {
    let mut homes = Vec::new();
    match preset.distribution {
        Distribution::Registry { .. } => homes.extend(AbsPath::new(agents.home(preset))),
        Distribution::Cli { .. } => {
            for key in ["GEMINI_HOME", if cfg!(windows) { "USERPROFILE" } else { "HOME" }] {
                homes.extend((agents.parts.env)(key).and_then(AbsPath::new));
            }
        }
    }
    homes
}

/// Runs `turn` on `preset`'s agent to the run's outcome.
pub async fn drive(agents: &Arc<Agents>, preset: &AgentPreset, now_ms: Arc<dyn Fn() -> i64 + Send + Sync>, turn: AgentTurn) -> RunOutcome {
    let AgentTurn {
        thread,
        turn,
        header,
        input,
        rules,
        surface,
        cancel,
        progress,
        transcript,
        calls,
        conversation,
        attachments,
        on_tool_result,
        prompt_permit,
        steer_port,
        send_now,
        output_produced,
        defer_final,
        compaction_guard,
    } = turn;
    let Some(cwd) = header.get("cwd").and_then(Value::as_str).and_then(AbsPath::new) else {
        return failed_coded(
            &preset.provider,
            "The session has no working folder to start the agent in.".to_owned(),
            "acpAgent",
            mixdog_agent::env::NoticePayload::new("acp-no-working-folder"),
        );
    };
    let thread_id = thread.clone();
    let pictures = Pictures { keep: attachments.clone(), files: agents.parts.files.clone(), homes: agent_homes(agents, preset) };
    let model = header.get("model").and_then(Value::as_str).unwrap_or(DEFAULT_MODEL).to_owned();
    let request = TurnRequest {
        thread,
        cwd,
        stored: stored_session(&header, preset),
        rules,
        input,
        conversation,
        attachments: attachments.clone(),
        last_context_tokens: header_context_tokens(&header),
        context_window: header_context_window(&header, agents.reported_window(preset, &model)),
    };
    let effort = if header.contains_key("effort") { header.get("effort") } else { header.get("preset").and_then(|preset| preset.get("effort")) };
    let effort = effort.and_then(Value::as_str).map(mixdog_js::js_trim).filter(|effort| !effort.is_empty()).map(str::to_owned);
    let clock = now_ms.clone();
    let selected_window = AcpWindow::from_header(&header);
    let tail_reminder = request.input.pointer("/meta/tailReminder").and_then(Value::as_str).map(str::to_owned);
    let context = TurnContext {
        turn,
        model: model.clone(),
        effort,
        now_ms,
        cancel,
        progress,
        calls,
        on_tool_result,
        prompt_permit,
        steer_port,
        send_now,
        record: None,
        selected_window,
        attachments: Some(attachments),
        pictures: Some(pictures),
        transcript: transcript.clone(),
        output_produced,
        mid_turn_compaction: None,
        compaction_guard,
        call_ids: crate::turn::TurnCallIds::default(),
        defer_final,
        defer_cut_short_notice: false,
        tail_reminder,
        fit: agents.parts.fit.clone(),
    };
    let stop = context.cancel.clone();
    match serve_with_refusal(agents, preset, request, surface, context).await {
        (TurnEnd::Failed { message, code, reported, notice }, pre_prompt_refusal) => {
            // Only what the agent itself reported for the prompt is the account's quota speaking; a lost session is not.
            let current = agents.running(&thread_id).and_then(|session| session.models().current);
            let now_ms = clock();
            let check = (reported && code != Some(crate::turn::SESSION_NOT_FOUND)).then(|| crate::agents::QuotaCheck {
                model: &model,
                current: current.as_deref(),
                now_ms,
                stop: &stop,
            });
            let mut data = json!({ "reason": "acpAgent", "code": code });
            if pre_prompt_refusal {
                data["prePromptRefusal"] = json!(true);
            }
            if let Some(notice) = notice.as_ref() {
                mixdog_core_session::session::failure_record::attach_failure_notice(&mut data, notice);
            }
            RunOutcome::Failed(agents.failure(preset, message, code, data, check).await)
        }
        (end, _) => outcome(&preset.provider, end, transcript.as_ref()),
    }
}

/// What an agent answered a question asked outside every conversation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Answered {
    pub text: String,
    pub stop_reason: Option<String>,
    pub usage: Option<crate::surface::TurnUsage>,
}

/// Where the turn of a question asked outside every conversation reports: nothing of it is shown, no call of the
/// agent's is approved, and its usage is kept for the asker.
#[derive(Clone, Default)]
struct Unshown(Arc<std::sync::Mutex<Option<crate::surface::TurnUsage>>>);

#[async_trait]
impl TurnSurface for Unshown {
    async fn item_started(&self, _: mixdog_protocol::ThreadItem) -> Result<(), mixdog_core_session::session::run::RunError> {
        Ok(())
    }
    async fn delta(&self, _: mixdog_protocol::ItemId, _: String) -> Result<(), mixdog_core_session::session::run::RunError> {
        Ok(())
    }
    async fn text_settled(&self, _: mixdog_protocol::ItemId) -> Result<(), mixdog_core_session::session::run::RunError> {
        Ok(())
    }
    async fn reasoning_delta(&self, _: mixdog_protocol::ItemId, _: String) -> Result<(), mixdog_core_session::session::run::RunError> {
        Ok(())
    }
    async fn reasoning_completed(&self, _: mixdog_protocol::ItemId, _: String) -> Result<(), mixdog_core_session::session::run::RunError> {
        Ok(())
    }
    async fn commit(&self, _: mixdog_core_session::session::ItemCommit) -> Result<(), mixdog_core_session::session::run::RunError> {
        Ok(())
    }
    async fn notice(&self, _: String, _: bool) -> Result<(), mixdog_core_session::session::run::RunError> {
        Ok(())
    }
    async fn usage(&self, usage: crate::surface::TurnUsage) -> Result<(), mixdog_core_session::session::run::RunError> {
        *lock(&self.0) = Some(usage);
        Ok(())
    }
    async fn draft(&self, _: Value) -> Result<(), mixdog_core_session::session::run::RunError> {
        Ok(())
    }
    async fn save_header(&self, _: HeaderChange) -> Result<(), mixdog_core_session::session::run::RunError> {
        Ok(())
    }
    /// Nobody is asked: the agent is refused the call, as a session with nobody to approve refuses it, and goes on.
    async fn approve(&self, _: mixdog_core_api::domain::approval::ApprovalAsk) -> mixdog_protocol::ApprovalResolution {
        mixdog_protocol::ApprovalResolution::Unavailable { at: 0 }
    }
    async fn stage(&self, _: &str) -> Result<(), mixdog_core_session::session::run::RunError> {
        Ok(())
    }
    async fn compact_event(&self, _: crate::surface::CompactEvent) -> Result<(), mixdog_core_session::session::run::RunError> {
        Ok(())
    }
    async fn call_mark(&self, _: crate::surface::CallMark) -> Result<(), mixdog_core_session::session::run::RunError> {
        Ok(())
    }
    fn call_epoch(&self) -> u64 {
        0
    }
    fn closing(&self) -> Arc<dyn TurnSurface> {
        Arc::new(self.clone())
    }
}

/// The model a one-off question runs on: a bare model id (no effort) or `(model, effort)` for a route carrying an effort tier.
pub trait AskModel<'a> {
    fn into_model_effort(self) -> (&'a str, Option<&'a str>);
}

impl<'a> AskModel<'a> for &'a str {
    fn into_model_effort(self) -> (&'a str, Option<&'a str>) {
        (self, None)
    }
}

impl<'a> AskModel<'a> for (&'a str, Option<&'a str>) {
    fn into_model_effort(self) -> (&'a str, Option<&'a str>) {
        self
    }
}

/// Asks `preset`'s agent `prompt` under the instructions `system`, in a process and a session of its own that hold
/// no conversation, are handed no tools and end with the answer: what writes a session's summary when the session's
/// own model is the agent. `model` and `effort` are the route's, as a turn's are. Nothing the agent does in it is
/// approved, and a caller that stops waiting ends it. An answer the agent stopped short of (a refusal, a limit it
/// reached) is no answer: the error says why it stopped.
pub async fn ask_once<'a>(
    agents: &Arc<Agents>,
    preset: &AgentPreset,
    model: impl AskModel<'a>,
    system: &str,
    prompt: &str,
    now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
) -> Result<Answered, String> {
    ask_routed(agents, preset, model, system, prompt, now_ms).await.map_err(AgentAskError::into_message)
}

pub(crate) async fn ask_routed<'a>(
    agents: &Arc<Agents>,
    preset: &AgentPreset,
    model: impl AskModel<'a>,
    system: &str,
    prompt: &str,
    now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
) -> Result<Answered, AgentAskError> {
    let (model, effort) = model.into_model_effort();
    if !agents.enabled() {
        return Err(AgentAskError::Unavailable(Refusal::Off.message(preset)));
    }
    if let Some(why) = agents.refuses_model(preset, model) {
        return Err(AgentAskError::Unavailable(why));
    }
    let cwd = AbsPath::new(agents.parts.probe_cwd.clone())
        .ok_or_else(|| AgentAskError::Failed("the agents have no folder to start a question's session in".to_owned()))?;
    let refused = |refusal: Refusal| {
        let message = refusal.message(preset);
        if matches!(refusal, Refusal::Off | Refusal::NotReady(_)) || refusal.signed_out() {
            AgentAskError::Unavailable(message)
        } else {
            AgentAskError::Failed(message)
        }
    };
    // Held to the answer: the CLI is not replaced under a process no session holds.
    let (program, _starting) = agents.ready_program(preset).await.map_err(refused)?;
    agents.ensure_shared_storage_lock(preset).await;
    let open_guard = agents.begin_session_open();
    let open = crate::session::Open {
        preset,
        program: &program,
        cwd,
        definitions: &agents.parts.definitions,
        stored: None,
        rules: Some(system.to_owned()),
        held: None,
        grants: Arc::default(),
        handed: None,
        temp: None,
    };
    let opened = if preset.scope.uses_server_lifecycle() {
        agents.await_ephemeral_stops(&preset.id).await;
        agents
            .open_own_server(
                preset,
                &program,
                crate::host::OwnHostOwner::Ephemeral(None),
                None,
                agents.parts.files.clone(),
                open,
                Arc::new(|| {}),
                Box::new(|| {}),
            )
            .await
    } else {
        crate::session::AgentSession::open(agents.parts.processes.clone(), agents.parts.files.clone(), open, Arc::new(|| {}), Box::new(|| {}))
            .await
            .map(crate::session::OwnedSession::new)
    };
    let owned = match opened {
        Ok(owned) => owned,
        Err(fault) => {
            agents.open_failed(preset, &fault).await;
            return Err(refused(Refusal::Fault(fault)));
        }
    };
    let session = owned.session().clone();
    let _ephemeral_guard = open_guard.into_live_ephemeral(preset.id.clone(), session.session_id.clone());
    let answered = async {
        if model != DEFAULT_MODEL {
            let model = agent_model_id(agents, preset, &session, model, effort);
            session.select_model(&model).await.map_err(|fault| refused(Refusal::Fault(fault)))?;
        }
        let surface = Unshown::default();
        let blocks = session.take_unsent_prompt().into_iter().chain([prompt.to_owned()]).map(|text| json!({ "type": "text", "text": text })).collect();
        let context = TurnContext {
            turn: TurnId::from("question"),
            model: model.to_owned(),
            effort: effort.map(str::to_owned),
            now_ms,
            cancel: CancellationToken::new(),
            progress: None,
            calls: None,
            on_tool_result: None,
            prompt_permit: None,
            steer_port: None,
            send_now: None,
            record: None,
            selected_window: AcpWindow::Automatic,
            attachments: None,
            pictures: None,
            transcript: None,
            output_produced: None,
            mid_turn_compaction: None,
            compaction_guard: mixdog_agent::limits::CompactionGuard::default(),
            call_ids: crate::turn::TurnCallIds::default(),
            defer_final: None,
            defer_cut_short_notice: false,
            tail_reminder: None,
            fit: agents.parts.fit.clone(),
        };
        let end = crate::turn::run(&session, Arc::new(surface.clone()), Ask::Prompt(blocks), context).await;
        account_learned(agents, preset, &end).await;
        match end {
            TurnEnd::Completed { text, stop_reason, .. } => {
                if let Some(why) = crate::turn::cut_short(stop_reason.as_deref()) {
                    let message = format!("{} stopped before it answered: {why}.", preset.label);
                    Err(if stop_reason.as_deref() == Some("max_tokens") { AgentAskError::OutputLimit(message) } else { AgentAskError::Failed(message) })
                } else {
                    let usage = lock(&surface.0).take();
                    Ok(Answered { text, stop_reason, usage })
                }
            }
            TurnEnd::Interrupted | TurnEnd::CompactNeeded { .. } | TurnEnd::CompactionWithdrawn { .. } => {
                Err(AgentAskError::Failed(format!("{} stopped before it answered.", preset.label)))
            }
            TurnEnd::Refused { message } | TurnEnd::Failed { message, code: Some(AUTH_REQUIRED), .. } => Err(AgentAskError::Unavailable(message)),
            TurnEnd::Failed { message, .. } if preset.quirks.quota_notice(&message).is_some() => Err(AgentAskError::Unavailable(message)),
            TurnEnd::Failed { message, .. } | TurnEnd::ContextOverflow { message, .. } => Err(AgentAskError::Failed(message)),
        }
    }
    .await;
    // The question's session is no conversation of the user's: the agent is asked to forget it before its process ends.
    tokio::select! {
        biased;
        () = agents.stop_token.cancelled() => {}
        () = session.close() => {}
    }
    answered
}

fn outcome(provider: &str, end: TurnEnd, transcript: Option<&TurnTranscript>) -> RunOutcome {
    match end {
        TurnEnd::Completed { text, stop_reason, tool_calls } => {
            if let Some(transcript) = transcript {
                transcript.final_text(&text);
            }
            let termination = match stop_reason.as_deref() {
                Some("refusal") => Some(Termination::Refusal),
                Some("max_tokens" | "max_turn_requests") => Some(Termination::Truncated),
                _ => None,
            };
            RunOutcome::Completed(Box::new(TurnResult {
                content: text,
                report_content: None,
                termination,
                iterations: 1,
                tool_calls_total: tool_calls,
                stop_reason,
            }))
        }
        TurnEnd::Interrupted | TurnEnd::CompactNeeded { .. } | TurnEnd::CompactionWithdrawn { .. } => RunOutcome::Interrupted,
        TurnEnd::Failed { message, code, notice, .. } => {
            let mut data = json!({ "reason": "acpAgent", "code": code });
            if let Some(notice) = notice.as_ref() {
                mixdog_core_session::session::failure_record::attach_failure_notice(&mut data, notice);
            }
            let err = if code == Some(crate::agents::AUTH_REQUIRED) {
                mixdog_core_session::session::failure_record::auth_turn_error(message, provider, data)
            } else {
                mixdog_core_session::session::failure_record::classified_turn_error(message, provider, data)
            };
            RunOutcome::Failed(err)
        }
        TurnEnd::ContextOverflow { message, .. } => RunOutcome::Failed(mixdog_core_session::session::failure_record::context_overflow_turn_error(
            message,
            provider,
            json!({ "reason": "acpAgent", "code": Option::<i64>::None }),
        )),
        TurnEnd::Refused { message } => {
            RunOutcome::Failed(mixdog_core_session::session::failure_record::auth_turn_error(message, provider, json!({ "reason": "acpAgentAccount" })))
        }
    }
}

/// A turn of Mixdog's own loop begins on a session whose header is `header`: an agent the session ran on before has no
/// part in it, and that agent's session is not continued after turns it never saw. The change that forgets it, if the
/// header holds one.
pub fn loop_turn(agents: &Agents, thread: &ThreadId, header: &Header) -> Option<HeaderChange> {
    agents.end_process(thread);
    header.contains_key(SESSION_KEY).then(unset_session_change)
}

#[cfg(test)]
mod output_tracking_tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[tokio::test]
    async fn tracked_surface_marks_visible_output_and_ignores_compaction_and_hidden_commits() {
        let produced = Arc::new(AtomicBool::new(false));
        let surface = TrackedSurface { inner: Arc::new(Unshown::default()), output_produced: produced.clone() };

        surface.stage("compacting").await.unwrap();
        surface.compact_event(pass(Due { used: 10_000, trigger: 8_000 }, 12, CompactStatus::Compacted)).await.unwrap();
        surface.notice("info".into(), false).await.unwrap();
        surface.save_header(unset_session_change()).await.unwrap();
        surface
            .commit(mixdog_core_session::session::ItemCommit {
                iid: mixdog_protocol::ItemId::from("hidden-1"),
                role: Some("user".into()),
                model: true,
                visible: false,
                body: json!({ "role": "user", "content": "<skill>hidden</skill>" }),
                prompt: None,
            })
            .await
            .unwrap();
        surface.call_mark(crate::surface::CallMark::ToolPhaseCompleted).await.unwrap();
        assert!(!produced.load(Ordering::SeqCst), "pre-prompt compaction, notices, header saves, and hidden rows must not mark output");

        // Visible commit (such as an image card from `show_picture`) flips output_produced.
        surface
            .commit(mixdog_core_session::session::ItemCommit {
                iid: mixdog_protocol::ItemId::from("card-1"),
                role: Some("assistant".into()),
                model: true,
                visible: true,
                body: json!({ "role": "assistant", "content": "", "tool_calls": [{ "id": "c1", "name": "media", "arguments": {} }] }),
                prompt: None,
            })
            .await
            .unwrap();
        assert!(produced.load(Ordering::SeqCst), "visible commit must mark output_produced");

        // Text delta, reasoning delta, reasoning completed, and closing visible commit each mark output_produced.
        for kind in ["delta", "reasoning_delta", "reasoning_completed", "closing_commit"] {
            let flag = Arc::new(AtomicBool::new(false));
            let s = TrackedSurface { inner: Arc::new(Unshown::default()), output_produced: flag.clone() };
            match kind {
                "delta" => s.delta(mixdog_protocol::ItemId::from("i1"), "hi".into()).await.unwrap(),
                "reasoning_delta" => s.reasoning_delta(mixdog_protocol::ItemId::from("i1"), "think".into()).await.unwrap(),
                "reasoning_completed" => s.reasoning_completed(mixdog_protocol::ItemId::from("i1"), "done".into()).await.unwrap(),
                "closing_commit" => s
                    .closing()
                    .commit(mixdog_core_session::session::ItemCommit {
                        iid: mixdog_protocol::ItemId::from("i2"),
                        role: Some("tool".into()),
                        model: true,
                        visible: true,
                        body: json!({ "role": "tool", "content": "ok" }),
                        prompt: None,
                    })
                    .await
                    .unwrap(),
                _ => unreachable!(),
            }
            assert!(flag.load(Ordering::SeqCst), "{kind} must mark output_produced");
        }
    }

    /// A file the core sends by its path is a link to its stored copy, its text not put into the prompt; where it was picked
    /// is said and not opened to the agent. One not sent by its path is as before.
    #[tokio::test]
    async fn a_file_sent_by_its_path_is_a_link_to_its_stored_copy() {
        struct Stored;
        #[async_trait]
        impl Attachments for Stored {
            async fn bytes(&self, _: &str) -> Option<Vec<u8>> {
                Some(b"hello".to_vec())
            }
            fn path(&self, reference: &str) -> Option<String> {
                Some(format!("/data/blobs/{reference}"))
            }
        }
        let part = json!({ "type": "text", "textKind": "file", "attachmentRef": "ab", "mimeType": "text/plain", "filename": "my log.txt", "sourcePath": "/logs/my log.txt" });
        let blocks = async |part: Value| prompt_blocks(&json!({ "role": "user", "content": [part] }), (false, false), &Stored).await;
        assert_eq!(blocks(part.clone()).await.0, [json!({ "type": "text", "text": "[Attached file: my log.txt]\nhello" })]);
        let mut kept = part;
        kept["reference"] = json!("[kept on disk]");
        let (linked, _, attached) = blocks(kept).await;
        assert_eq!(
            linked,
            [
                json!({ "type": "resource_link", "uri": "file:///data/blobs/ab", "name": "my log.txt", "mimeType": "text/plain", "description": "A copy of the file as attached; the user's own file is /logs/my log.txt" })
            ]
        );
        assert_eq!(attached, ["/data/blobs/ab"], "the agent may read the copy, not a path a message names");
    }

    /// The agent reads the file the message names: the package a legacy Office file was converted to, not the file itself.
    #[tokio::test]
    async fn a_file_sent_by_its_converted_copy_links_that_copy() {
        struct Stored;
        #[async_trait]
        impl Attachments for Stored {
            async fn bytes(&self, _: &str) -> Option<Vec<u8>> {
                None
            }
            fn path(&self, reference: &str) -> Option<String> {
                Some(format!("/data/blobs/{reference}"))
            }
            async fn file_at(&self, path: &str) -> Option<String> {
                path.starts_with("/data/files/").then(|| path.to_owned())
            }
        }
        let blocks = async |name: &str, path: &str| {
            let reference = format!("[Attachment kept on disk\nPath: {path}\nread it]");
            let part = json!({ "type": "file", "attachmentRef": "ab", "mimeType": "application/msword", "filename": name, "reference": reference });
            let (linked, _, attached) = prompt_blocks(&json!({ "role": "user", "content": [part] }), (false, false), &Stored).await;
            (linked, attached)
        };
        let (linked, attached) = blocks("old.doc", "/data/files/cd/old.docx").await;
        assert_eq!(
            linked,
            [json!({ "type": "resource_link", "uri": "file:///data/files/cd/old.docx", "name": "old.docx", "description": "\"old.doc\", converted" })]
        );
        assert_eq!(attached, ["/data/files/cd/old.docx"]);
        let (linked, attached) = blocks("old.doc", "/etc/passwd").await;
        assert_eq!((&linked[0]["uri"], attached), (&json!("file:///data/blobs/ab"), vec!["/data/blobs/ab".to_owned()]), "only the store's own files");
    }

    struct TriggerConversation(Option<u64>);

    #[async_trait]
    impl Conversation for TriggerConversation {
        async fn hand_over(&self) -> Result<Option<mixdog_agent::compact::fresh::Handoff>, String> {
            Ok(None)
        }

        fn auto_compaction_trigger(&self, _effective_window: u64) -> Option<u64> {
            self.0
        }
    }

    #[test]
    fn effective_compaction_trigger_respects_configured_trigger() {
        assert_eq!(effective_compaction_trigger(&TriggerConversation(Some(256_000)), 256_000), Some(256_000));
        assert_eq!(effective_compaction_trigger(&TriggerConversation(Some(180_000)), 256_000), Some(180_000));
        assert_eq!(effective_compaction_trigger(&TriggerConversation(Some(0)), 1_000), Some(1));
        assert_eq!(effective_compaction_trigger(&TriggerConversation(Some(256_000)), 0), None);
        assert_eq!(effective_compaction_trigger(&TriggerConversation(None), 256_000), None);
    }
}
