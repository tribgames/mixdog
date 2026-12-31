//! The fresh-context rebuild: protected prefix, the handoff summary (or the
//! previous one), a stable acknowledgement and the volatile tail, within the
//! compact budget. Rule-only when no handoff text is given.

use std::collections::HashMap;
use std::sync::LazyLock;

use async_trait::async_trait;
use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::ContentPart;
use mixdog_core_api::domain::provider::ImageSource;
use mixdog_core_api::domain::provider::Role;
use mixdog_js::JsRegex;
use serde_json::Value as JsonValue;
use sha2::Digest;
use sha2::Sha256;

use super::execution_tail::MessageRows;
use super::execution_tail::TailContext;
use super::execution_tail::TailOptions;
use super::execution_tail::build_execution_tail_fitting;
use super::execution_tail::transcript_dump;
use super::file_restore::FileRestoreState;
use super::file_restore::FileRestorer;
use super::file_restore::MAX_RESTORED_FILES;
use super::file_restore::RestoreOptions;
use super::file_restore::RestoreTime;
use super::file_restore::TimedRestorer;
use super::messages::context_ack_message;
use super::messages::is_protected_context_ack;
use super::messages::latest_actual_user_instruction_index;
use super::messages::pending_task_notification_indexes;
use super::messages::request_start;
use super::messages::split_protected_context_indexed;
use super::sizes::{CompactSizes, INDEX_MAX_TOKENS, estimated, in_window};
use super::skills::{CurrentSkills, SkillState, is_restored_load};
use super::triggers::RequestMediaLimit;
use crate::message::AgentMessage;
use crate::message::CompactStub;
use crate::message::Source;
use crate::message_row::role_name;
use crate::offload::Artifact;
use crate::project::SUMMARY_PREFIX_ANCHOR;
use crate::project::is_summary_message;
use crate::project::strip_runtime_user_context;
use crate::project::stripped_content;
use crate::recovery::RoundEnd;
use crate::repair::sanitize_tool_pairs;

/// Opens with the whole text 1.5.9 wrote: that build knows a summary by it.
pub const SUMMARY_PREFIX: &str = "A previous model worked on this task and produced the compacted handoff summary below. Build on the work already done and avoid duplicating it. The summary covers the session; retained requests and execution records follow it. Actual tool outcomes take precedence over plans or older claims in the summary. Of the user's messages below only the last is the current request; the earlier ones are kept for what they decided, allowed, forbade or took back. A permission known only from the summary does not cover what cannot be undone (commit, push, deploy, delete, send): find the user's own words still standing in the transcript, or ask. Its prohibitions hold. Check what a call changed before repeating it.";
pub const LATEST_TURN_EXCEEDS_CONTEXT: &str = "LATEST_TURN_EXCEEDS_CONTEXT";
/// Lead of the summary header line naming the dump of the transcript the summary replaced.
pub const TRANSCRIPT_POINTER_LEAD: &str = "Full transcript before this compaction:";

pub(crate) fn antigravity_fresh_replay_limit(provider: &str) -> Option<usize> {
    let provider = mixdog_js::js_trim(provider);
    (provider.eq_ignore_ascii_case(mixdog_ai::providers::antigravity_cli::PROVIDER_ID) || provider.eq_ignore_ascii_case("acp-antigravity-cli"))
        .then_some(mixdog_ai::providers::antigravity_cli::host::PROMPT_TEXT_LIMIT)
}

pub(crate) fn projected_fresh_replay_bytes(messages: &[AgentMessage], tail_reminder: Option<&str>) -> usize {
    let mut wire = crate::project::project_for_wire(messages);
    if let Some(text) = tail_reminder {
        wire.push(crate::send::tail_reminder_message(text));
    }
    mixdog_ai::providers::antigravity_cli::host::fresh_prompt_text_bytes(&wire)
}

/// Floor for the reserve-adjusted compact budget.
const MIN_EFFECTIVE_COMPACT_BUDGET_TOKENS: u64 = 1024;
const ACTIVE_TURN_CONTINUATION_HEAD: [&str; 4] = [
    "<system-reminder>",
    crate::project::ACTIVE_TURN_CONTINUATION_ANCHOR,
    "The latest user request or task notification was in progress when the context was compacted. Continue it from the records above without repeating messages or completed tool calls.",
    // External agents read this without Mixdog's rules, where it also stands.
    "Only a user request that still stands permits commit, push and other irreversible actions; a summary, plan, todo item or agent report does not.",
];
const ACTIVE_TURN_CONTINUATION_ARCHIVE: &str = "Read an execution archive only for missing evidence.";
const ACTIVE_TURN_CONTINUATION_TAIL: [&str; 2] = ["</active-turn-continuation>", "</system-reminder>"];

/// A compacted conversation ready to hand off to a fresh session (such as an ACP agent session).
/// Retains structured message entries until delivery so unreachable execution-archive reminders and
/// compaction-generated archive stubs can be omitted/neutralized by structure without ever scanning
/// or rewriting genuine retained records.
#[derive(Clone, Debug, PartialEq)]
pub struct Handoff {
    body: HandoffBody,
    reminder: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
enum HandoffBody {
    Messages(Vec<AgentMessage>),
    Text(String),
}

impl Handoff {
    pub fn from_messages(messages: Vec<AgentMessage>) -> Self {
        Self { body: HandoffBody::Messages(messages), reminder: None }
    }

    pub fn from_text(text: impl Into<String>) -> Self {
        Self { body: HandoffBody::Text(text.into()), reminder: None }
    }

    pub fn with_reminder(mut self, reminder: String) -> Self {
        self.reminder = Some(reminder);
        self
    }

    /// Renders the handoff messages (and optional compaction Goal/todo reminder) into the text
    /// representation sent to an external agent. When `archive_accessible` is `false`, only
    /// runtime-generated compaction archive reminders and stubs are omitted or neutralized by
    /// structure; all retained records remain byte-for-byte intact.
    pub fn render_body(&self, archive_accessible: bool) -> String {
        let body = match &self.body {
            HandoffBody::Messages(messages) => render_handoff_messages(messages, archive_accessible),
            HandoffBody::Text(text) => text.clone(),
        };
        match &self.reminder {
            Some(reminder) if !reminder.is_empty() => {
                if body.is_empty() {
                    reminder.clone()
                } else {
                    format!("{body}\n\n{reminder}")
                }
            }
            _ => body,
        }
    }

    /// Renders the full handoff lead with [`SUMMARY_PREFIX`] applied once: messages that hold a compaction's own summary bring
    /// theirs, whatever the others quote.
    pub fn render_lead(&self, archive_accessible: bool) -> String {
        let body = self.render_body(archive_accessible);
        match &self.body {
            HandoffBody::Messages(messages) => with_lead(&body, messages.iter().any(is_summary_message)),
            HandoffBody::Text(_) => handoff_lead(&body),
        }
    }
}

/// Text of `message` for an ACP handover/compaction summary: carries no old image bytes, replacing
/// each image part with a short text mark naming what it was. Only tool-produced images suggest
/// capturing or reading again; user-attached images cannot be re-captured by the agent.
fn handoff_message_text(message: &AgentMessage, tool_name: Option<&str>, archive_accessible: bool) -> String {
    if !archive_accessible && let Some(CompactStub::SupersededObservation { without_archive }) = &message.compact_stub {
        return without_archive.clone();
    }
    let mark = |what: String| {
        if message.role() == Role::Tool {
            format!("[image omitted from summary: {what}; capture or read again if needed]")
        } else {
            format!("[image omitted from summary: {what}]")
        }
    };
    match &*crate::project::model_content(message) {
        Content::Text(text) if !archive_accessible && message.source == Some(Source::CompactSummary) => {
            text.lines().filter(|line| !line.starts_with(TRANSCRIPT_POINTER_LEAD)).collect::<Vec<_>>().join("\n")
        }
        Content::Text(text) => text.to_string(),
        Content::Parts(parts) => parts
            .iter()
            .filter_map(|part| match part {
                ContentPart::Text(text, _) if !text.is_empty() => Some(text.clone()),
                ContentPart::Image(source) => {
                    let what = match (tool_name, source) {
                        (Some(tool), ImageSource::Base64 { mime_type, .. }) if !mime_type.is_empty() => format!("{tool} ({mime_type})"),
                        (Some(tool), _) => tool.to_owned(),
                        (None, ImageSource::Base64 { mime_type, .. }) if !mime_type.is_empty() => mime_type.clone(),
                        (None, _) => "image".to_owned(),
                    };
                    Some(mark(what))
                }
                ContentPart::File { mime_type, filename, text: None, .. } if mime_type.trim().to_ascii_lowercase().starts_with("image/") => {
                    let what = filename.as_deref().map(str::trim).filter(|name| !name.is_empty()).map(str::to_owned).unwrap_or_else(|| match tool_name {
                        Some(tool) => format!("{tool} ({mime_type})"),
                        None => mime_type.clone(),
                    });
                    Some(mark(what))
                }
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

fn render_handoff_messages(messages: &[AgentMessage], archive_accessible: bool) -> String {
    let mut call_names: HashMap<&str, &str> = HashMap::new();
    for message in messages {
        if message.role() == Role::Assistant {
            for call in message.tool_calls() {
                call_names.insert(call.id.as_str(), call.name.as_str());
            }
        }
    }
    let mut text = Vec::new();
    for message in messages {
        if !archive_accessible && (message.source == Some(Source::CompactExecutionRecovery) || matches!(message.compact_stub, Some(CompactStub::ArchivedGroup)))
        {
            continue;
        }
        let name = (message.role() == Role::Tool).then(|| message.tool_call_id().and_then(|id| call_names.get(id).copied())).flatten();
        match message.role() {
            Role::Assistant => {
                let said = handoff_message_text(message, None, archive_accessible);
                let trimmed = mixdog_js::js_trim(&said);
                let mut parts = Vec::new();
                if !trimmed.is_empty() {
                    parts.push(said);
                }
                let archived_ids = match &message.compact_stub {
                    Some(CompactStub::ArchivedToolArgs(ids)) => ids.as_slice(),
                    _ => &[],
                };
                for call in message.tool_calls() {
                    let args = if !archive_accessible && archived_ids.iter().any(|id| id == &call.id) {
                        r#"{"omitted":"Tool call arguments omitted to fit context budget."}"#.to_owned()
                    } else {
                        match &call.arguments {
                            JsonValue::String(s) => s.clone(),
                            JsonValue::Null => "{}".to_owned(),
                            other => mixdog_js::json_stringify(other),
                        }
                    };
                    parts.push(format!("[tool call] {}({args})", call.name));
                }
                if !parts.is_empty() {
                    text.push(format!("## Assistant\n{}", parts.join("\n")));
                }
            }
            Role::Tool => {
                let said = if !archive_accessible && matches!(message.compact_stub, Some(CompactStub::ArchivedToolResult)) {
                    "[Tool result body omitted to fit context budget. This call already ran; run it again only if its exact content is needed.]".to_owned()
                } else {
                    handoff_message_text(message, name, archive_accessible)
                };
                let trimmed = mixdog_js::js_trim(&said);
                if !trimmed.is_empty() || name.is_some() {
                    let heading = match name {
                        Some(name) => format!("## Tool result ({name})"),
                        None => "## Tool result".to_owned(),
                    };
                    let body = if trimmed.is_empty() { "(empty result)".to_owned() } else { said };
                    text.push(format!("{heading}\n{body}"));
                }
            }
            _ => {
                let said = handoff_message_text(message, None, archive_accessible);
                if !mixdog_js::js_trim(&said).is_empty() {
                    text.push(format!("## User\n{said}"));
                }
            }
        }
    }
    text.join("\n\n")
}

/// A summary's opening sentence and header line where a rendered handoff's own message starts.
static RENDERED_SUMMARY: LazyLock<JsRegex> = LazyLock::new(|| {
    JsRegex::new_static(
        &format!(r"(?:^|\n\n## User\r?\n|^## User\r?\n){}[^\n]*\nmessages=\d+\s+(?:sha256=|compact_type=)", SUMMARY_PREFIX_ANCHOR.replace('.', r"\.")),
        "",
    )
});

/// Shared lead text for a compacted conversation handoff (such as a fresh ACP session starting from
/// Mixdog's compacted summary and retained records). Uses [`SUMMARY_PREFIX`] as the single source
/// of wording without duplicating it when `summary` holds a compaction's own summary (its opening sentence and header), under
/// this wording or an earlier one, and removes only a redundant leading `## User` heading so trailing whitespace in retained
/// tool results stays intact.
pub fn handoff_lead(summary: &str) -> String {
    with_lead(summary, RENDERED_SUMMARY.is_match(summary))
}

fn with_lead(body: &str, holds_summary: bool) -> String {
    if mixdog_js::js_trim(body).is_empty() {
        return SUMMARY_PREFIX.to_owned();
    }
    if !holds_summary {
        return format!("{SUMMARY_PREFIX}\n\n{body}");
    }
    let unheaded = body.strip_prefix("## User\n").or_else(|| body.strip_prefix("## User\r\n"));
    unheaded.filter(|rest| rest.starts_with(SUMMARY_PREFIX_ANCHOR)).unwrap_or(body).to_owned()
}

/// Shared active-turn continuation reminder telling a model to resume an in-progress turn after
/// compaction without repeating completed work. When `archive_accessible` is `false`, the clause
/// referring to recovering missing evidence from an execution archive is omitted rather than
/// claiming access the session does not have.
pub fn active_turn_continuation_text(archive_accessible: bool) -> String {
    let archive = archive_accessible.then_some(ACTIVE_TURN_CONTINUATION_ARCHIVE);
    ACTIVE_TURN_CONTINUATION_HEAD.into_iter().chain(archive).chain(ACTIVE_TURN_CONTINUATION_TAIL).collect::<Vec<_>>().join("\n")
}

/// What the attachment store knows about a message's media.
#[async_trait]
pub trait AttachmentSeam: Send + Sync {
    /// The message with its attachments carried by reference (this writes stored copies, so it
    /// is asynchronous; the two questions below read the message alone).
    async fn reference_media(&self, message: &AgentMessage) -> AgentMessage;
    fn has_referencable_media(&self, message: &AgentMessage) -> bool;
    /// Tokens the message's attachments alone cost.
    fn attachment_tokens(&self, message: &AgentMessage) -> u64;
    /// `referenceOversizedAttachments`: the transcript with the user messages whose attachments
    /// would crowd `context_window` carried by reference; `None` when nothing is rewritten.
    async fn preflight(&self, messages: &[AgentMessage], context_window: u64, native_pdf: bool) -> Option<Preflight> {
        let _ = (messages, context_window, native_pdf);
        None
    }
    /// What the session's route takes of media in one request, for a model with `context_window` tokens.
    fn media_limit(&self, context_window: u64) -> RequestMediaLimit {
        let _ = context_window;
        RequestMediaLimit::default()
    }
    /// `attachmentTextForPart` for the summarizer: a stored text attachment's text, `Gone` for a
    /// blob that is permanently unreadable, `None` when the part is not one; `Err` is a transient
    /// read failure.
    async fn stored_text(&self, part: &mixdog_core_api::domain::provider::ContentPart) -> Result<Option<super::text_utils::StoredText>, String> {
        let _ = part;
        Ok(None)
    }
}

/// What an attachment preflight rewrote (`referenceOversizedAttachments`' result).
#[derive(Clone, Debug, PartialEq)]
pub struct Preflight {
    pub messages: Vec<AgentMessage>,
    pub referenced_messages: usize,
    pub inline_tokens_before: u64,
    pub budget_tokens: u64,
}

pub struct FreshContext<'a> {
    pub tail: TailContext<'a>,
    pub attachments: &'a dyn AttachmentSeam,
}

#[derive(Clone, Debug, Default)]
pub struct FreshOptions {
    pub reserve_tokens: u64,
    /// The hard window the soft target may widen toward.
    pub max_budget_tokens: u64,
    pub context_window: u64,
    pub handoff_token_cap: Option<u64>,
    pub handoff_text: String,
    pub active_turn: bool,
    pub reference_latest_attachments: bool,
    /// Compact even when the transcript already fits.
    pub force: bool,
    pub preview: bool,
    pub preview_summary: bool,
    /// When true, a rebuild that is not smaller than the transcript is not taken.
    pub require_reduction: bool,
    /// Node `latestUserPrefix`: the current Goal snapshot the kept latest request carries ahead of
    /// its text, or the standalone context row when no real request is left.
    pub latest_user_prefix: String,
    /// The prompt is rebuilt after the compaction and states the settings: no kept request tells of them.
    pub prompt_rebuilt: bool,
    /// Ephemeral per-request tail reminder (`send.rs` `TailReminder`) appended on the next send,
    /// when known (`None` for manual/between-turns compaction).
    pub tail_reminder: Option<String>,
    /// The provider's tokens to one estimated token; 0 reads as 1.
    pub token_calibration: f64,
    pub sizes: CompactSizes,
    /// The size restored files and skills may fill the rebuilt conversation up to; `None` leaves them the soft target.
    pub restore_ceiling: Option<u64>,
    /// What the compaction may still wait for what it restores; its previews and its pass share one.
    pub restore_time: RestoreTime,
    /// A held summary stands for the messages before this one only: those from here on are kept, in the same allowance.
    pub summary_ends: Option<usize>,
}

/// How the compacted list's trailing tool round closes when its signed thinking no longer binds.
fn round_end(opts: &FreshOptions) -> RoundEnd {
    if opts.active_turn { RoundEnd::Continue } else { RoundEnd::Close }
}

#[derive(Debug)]
pub enum FreshError {
    /// The latest turn alone does not fit the model (`LATEST_TURN_EXCEEDS_CONTEXT`).
    LatestTurnExceeds(String),
    /// A completed real handoff overflowed the ACP fresh-replay byte limit when only
    /// `available_room_bytes` remained for `\n\n{handoff}` beyond the mandatory frame.
    HandoffReplayOverflow {
        message: String,
        available_room_bytes: usize,
    },
    Failed(String),
}

impl FreshError {
    pub fn message(&self) -> &str {
        match self {
            Self::LatestTurnExceeds(text) | Self::Failed(text) | Self::HandoffReplayOverflow { message: text, .. } => text,
        }
    }
}

impl From<String> for FreshError {
    fn from(text: String) -> Self {
        Self::Failed(text)
    }
}

impl From<&str> for FreshError {
    fn from(text: &str) -> Self {
        Self::Failed(text.to_owned())
    }
}

#[derive(Debug)]
pub struct FreshResult {
    pub messages: Vec<AgentMessage>,
    /// False when the transcript already fit and was only sanitized.
    pub fresh_context: bool,
}

#[derive(Debug)]
pub(super) struct PlannedFresh {
    pub(super) result: FreshResult,
    pub(super) summary_body_tokens: u64,
}

/// The budget less the request reserve, floored so a huge tool surface cannot
/// leave a degenerate target.
pub fn effective_budget(budget_tokens: u64, reserve_tokens: u64) -> Result<u64, FreshError> {
    if budget_tokens == 0 {
        return Err("compact: budgetTokens must be > 0".into());
    }
    if reserve_tokens == 0 {
        return Ok(budget_tokens);
    }
    let remaining = budget_tokens.saturating_sub(reserve_tokens);
    if remaining >= MIN_EFFECTIVE_COMPACT_BUDGET_TOKENS {
        return Ok(remaining);
    }
    Ok(1.max(budget_tokens.min(MIN_EFFECTIVE_COMPACT_BUDGET_TOKENS)))
}

/// Dropped tool-result stubs that point at an id no longer in the transcript
/// go back to the missing-result stub.
pub fn reconcile_dedup_stubs(messages: Vec<AgentMessage>) -> Vec<AgentMessage> {
    let present: std::collections::HashSet<String> =
        messages.iter().filter(|m| m.role() == Role::Tool).filter_map(|m| m.tool_call_id().map(str::to_owned)).collect();
    messages
        .into_iter()
        .map(|mut m| {
            if m.role() != Role::Tool {
                return m;
            }
            let Content::Text(text) = &m.message.content else {
                return m;
            };
            if let Some(rest) = text.strip_prefix("[duplicate-of tool_use_id=")
                && let Some(end) = rest.find(']')
                && !rest[..end].is_empty()
                && !present.contains(&rest[..end])
            {
                m.message.content = Content::Text(mixdog_core_api::domain::provider::MISSING_TOOL_RESULT.to_owned().into());
            }
            m
        })
        .collect()
}

fn sanitized(messages: &[AgentMessage]) -> Vec<AgentMessage> {
    reconcile_dedup_stubs(sanitize_tool_pairs(messages))
}

pub(super) struct Source_ {
    pub(super) protected_prefix: Vec<AgentMessage>,
    pub(super) previous_summary: Option<AgentMessage>,
    pub(super) previous_ack: Option<AgentMessage>,
    pub(super) previous_file_restore: Option<AgentMessage>,
    pub(super) live: Vec<AgentMessage>,
    /// Original index in the `messages` slice for each entry of `live`, present when `sanitized`
    /// preserved 1:1 input indices (no tool messages or tool calls in `messages`).
    pub(super) live_input_indices: Option<Vec<usize>>,
}

pub(super) async fn split_fresh_source(ctx: &FreshContext<'_>, messages: &[AgentMessage]) -> Source_ {
    let preserves_indices = !messages.iter().any(|m| m.role() == Role::Tool || !m.tool_calls().is_empty());
    let redacted = super::redact::redact_tool_call_secrets(&sanitized(messages));
    let preserves_indices = preserves_indices && redacted.len() == messages.len();
    let split = split_protected_context_indexed(&redacted);
    // A recovery or file-restore reminder right after the system prompt reads as protected
    // prefix and would outlive every pass; it belongs to the conversation.
    let is_recovery = |m: &AgentMessage| matches!(m.source, Some(Source::CompactExecutionRecovery | Source::CompactFileRestore));
    let mut protected_prefix = Vec::new();
    let mut conversation = Vec::new();
    let mut conversation_indices = Vec::new();
    for (idx, m) in split.protected_prefix {
        if is_recovery(&m) {
            conversation.push(m);
            conversation_indices.push(idx);
        } else {
            protected_prefix.push(m);
        }
    }
    for (idx, m) in split.conversation {
        conversation.push(m);
        conversation_indices.push(idx);
    }
    let mut previous_summary = None;
    let mut previous_ack = None;
    let mut previous_file_restore = None;
    for index in (0..conversation.len()).rev() {
        if previous_file_restore.is_none() && conversation[index].source == Some(Source::CompactFileRestore) {
            previous_file_restore = Some(conversation[index].clone());
        }
        if previous_summary.is_none() && is_summary_message(&conversation[index]) {
            previous_summary = Some(conversation[index].clone());
            if conversation.get(index + 1).is_some_and(is_protected_context_ack) {
                previous_ack = Some(conversation[index + 1].clone());
            }
        }
        if previous_summary.is_some() && previous_file_restore.is_some() {
            break;
        }
    }
    let latest_user = latest_actual_user_instruction_index(&conversation);
    // A steered turn is still told by the message that began it.
    let begun_by = latest_user.and_then(|index| request_start(&conversation, index));
    // Project older requests before budgeting; the shared user-message rules still decide tail retention.
    let mut live = Vec::with_capacity(conversation.len());
    let mut live_input_indices = preserves_indices.then(|| Vec::with_capacity(conversation.len()));
    for (index, (m, orig_idx)) in conversation.into_iter().zip(conversation_indices).enumerate() {
        let kept =
            if Some(index) == latest_user || Some(index) == begun_by { m } else { ctx.attachments.reference_media(&strip_runtime_user_context(&m)).await };
        if stays_live(&kept) {
            live.push(kept);
            if let Some(indices) = &mut live_input_indices {
                indices.push(orig_idx);
            }
        }
    }
    Source_ { protected_prefix, previous_summary, previous_ack, previous_file_restore, live, live_input_indices }
}

fn stays_live(m: &AgentMessage) -> bool {
    !is_summary_message(m) && !matches!(m.source, Some(Source::CompactSkillWindow | Source::CompactFileRestore)) && !is_restored_load(m)
}

/// Where in `source.live` the messages a held summary does not stand for start.
fn uncovered_from(source: &Source_, messages: &[AgentMessage], opts: &FreshOptions) -> Option<usize> {
    let after = sanitized(messages.get(opts.summary_ends?..)?);
    let kept = after.iter().filter(|m| m.role() != Role::System && stays_live(m)).count();
    Some(source.live.len().saturating_sub(kept))
}

fn sha16(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// `messages=N sha256=… roles=…`: the header names the history the summary
/// replaced.
pub(super) fn compact_header(rows: &dyn MessageRows, old_history: &[AgentMessage]) -> String {
    let rows: Vec<JsonValue> = old_history.iter().map(|m| rows.model_row(m)).collect();
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for m in old_history {
        let role = role_name(m.role());
        match counts.iter_mut().find(|(r, _)| *r == role) {
            Some((_, n)) => *n += 1,
            None => counts.push((role, 1)),
        }
    }
    let roles = counts.iter().map(|(r, n)| format!("{r}:{n}")).collect::<Vec<_>>().join(", ");
    let roles = if roles.is_empty() { "none".to_owned() } else { roles };
    format!("{SUMMARY_PREFIX}\nmessages={} sha256={} roles={roles}", old_history.len(), sha16(&mixdog_js::json_stringify(&JsonValue::Array(rows))))
}

pub fn make_summary_message(content: String) -> AgentMessage {
    AgentMessage::sourced(Source::CompactSummary, content)
}

/// A memory digest's blocks start with one of these labels; they are kept
/// whole and joined by blank lines.
fn split_memory_handoff_root_blocks(text: &str) -> (String, Vec<String>) {
    static HEADER: std::sync::LazyLock<mixdog_js::JsRegex> = std::sync::LazyLock::new(|| {
        mixdog_js::JsRegex::new_static(r"^# (?:chunk \d+ root=\d+(?: category=\S+)?|raw_pending \d+ id=\d+|raw_terminal \d+ id=\d+)[ \t]*$", "m")
    });
    if mixdog_js::js_trim(text).is_empty() {
        return (String::new(), Vec::new());
    }
    let starts: Vec<usize> = HEADER.find_iter(text).map(|m| m.start).collect();
    if starts.is_empty() {
        return (mixdog_js::js_trim(text).to_owned(), Vec::new());
    }
    let preamble = mixdog_js::js_trim(&text[..starts[0]]).to_owned();
    let blocks = starts
        .iter()
        .enumerate()
        .map(|(i, start)| {
            let end = starts.get(i + 1).copied().unwrap_or(text.len());
            mixdog_js::js_trim(&text[*start..end]).to_owned()
        })
        .filter(|b| !b.is_empty())
        .collect();
    (preamble, blocks)
}

/// The header line pointing at `dump`, the transcript the summary replaced, for exact details the summary lacks.
fn transcript_pointer(dump: &Artifact) -> String {
    format!(
        "{TRANSCRIPT_POINTER_LEAD} {} (JSONL: line N+1 is message index N; an \"archivedMessage\" line names the file holding that message). Read it only for exact details this summary lacks, such as code, error text or output written earlier.",
        dump.display_path
    )
}

/// The dump the header of `summary` names.
fn summary_dump(summary: &AgentMessage) -> Option<String> {
    let text = summary.text();
    let named = text.lines().find_map(|line| line.strip_prefix(TRANSCRIPT_POINTER_LEAD))?;
    Some(named.split_once(" (JSONL:")?.0.trim().to_owned())
}

/// The summary message for a handoff, plus the UTF-8 bytes and tokens added beyond the compact
/// header (`0` when empty); the compact budget is applied around it, so every block and line of
/// the handoff is kept.
fn fresh_context_summary_message_measured(
    ctx: &FreshContext<'_>,
    old_history: &[AgentMessage],
    handoff: &str,
    transcript: Option<&Artifact>,
) -> (AgentMessage, usize, u64) {
    let handoff = mixdog_js::js_trim(handoff);
    let header = compact_header(ctx.tail.rows, old_history);
    let header = match transcript {
        Some(dump) => format!("{header}\n{}", transcript_pointer(dump)),
        None => header,
    };
    if handoff.is_empty() {
        return (make_summary_message(header), 0, 0);
    }
    let (preamble, blocks) = split_memory_handoff_root_blocks(handoff);
    let body =
        if blocks.is_empty() { handoff.to_owned() } else { std::iter::once(preamble).filter(|p| !p.is_empty()).chain(blocks).collect::<Vec<_>>().join("\n\n") };
    let header_len = header.len();
    let header_tokens = ctx.tail.meter.text_tokens_of(&header);
    let content = format!("{header}\n\n{body}");
    let body_bytes = content.len().saturating_sub(header_len);
    let body_tokens = ctx.tail.meter.text_tokens_of(&content).saturating_sub(header_tokens);
    (make_summary_message(content), body_bytes, body_tokens)
}

fn active_turn_continuation(messages: &[AgentMessage]) -> Option<AgentMessage> {
    let latest = latest_actual_user_instruction_index(messages);
    let pending = pending_task_notification_indexes(messages).last().copied();
    let input = latest.max(pending)?;
    let after = &messages[input + 1..];
    let existing = |m: &AgentMessage| {
        m.role() == Role::User
            && (m.source == Some(Source::ActiveTurnContinuation)
                || matches!(&m.message.content, Content::Text(t) if t.contains(crate::project::ACTIVE_TURN_CONTINUATION_ANCHOR)))
    };
    let activity = |m: &AgentMessage| m.role() == Role::Tool || (m.role() == Role::Assistant && !is_protected_context_ack(m));
    if !after.iter().any(existing) && !after.iter().any(activity) {
        return None;
    }
    Some(active_turn_continuation_message())
}

/// The user turn that tells the model to resume a request Compact (or a thinking repair) interrupted.
pub(crate) fn active_turn_continuation_message() -> AgentMessage {
    AgentMessage::sourced(Source::ActiveTurnContinuation, active_turn_continuation_text(true))
}

struct Tail {
    latest_user: Option<AgentMessage>,
    turn_input: bool,
    volatile: Vec<AgentMessage>,
    omitted_groups: usize,
}

struct Layout {
    /// The archive the summary's header names.
    transcript: Option<Artifact>,
    summary: Option<AgentMessage>,
    summary_cost: u64,
    summary_body_bytes: usize,
    summary_body_tokens: u64,
    extra_room_bytes: usize,
    tail: Tail,
    stable_head: Vec<AgentMessage>,
    finalized: Vec<AgentMessage>,
    mandatory_cost: u64,
}

fn post_process_tail(
    mut volatile: Vec<AgentMessage>,
    skills: &SkillState,
    latest_user: &Option<AgentMessage>,
    continuation: &Option<AgentMessage>,
    opts: &FreshOptions,
) -> Vec<AgentMessage> {
    skills.reconcile_tail(&mut volatile);
    let latest = latest_user.as_ref().and_then(|latest| volatile.iter().rposition(|m| m.role() == Role::User && m.message.content == latest.message.content));
    for (index, message) in volatile.iter_mut().enumerate() {
        if Some(index) == latest {
            *message = prepend_latest_user_context(message, &opts.latest_user_prefix, opts.prompt_rebuilt);
        } else if let Some(cleaned) =
            with_clean_context(message, &|context| without_restated(&GOAL_STATE_REMINDER.replace_all_with(context, |_| String::new()), opts.prompt_rebuilt))
        {
            *message = cleaned;
        }
    }
    volatile.extend(continuation.clone());
    // Older compacted sessions may have only synthetic Goal turns left: the current snapshot is kept
    // without inventing a human instruction to attach it to.
    let prefix = mixdog_js::js_trim(&opts.latest_user_prefix);
    if latest_user.is_none() && !prefix.is_empty() {
        volatile.push(AgentMessage::sourced(Source::CompactContext, prefix));
    }
    volatile
}

fn make_stable_head(
    protected_prefix: &[AgentMessage],
    summary: &Option<AgentMessage>,
    turn_input: bool,
    previous_ack: &Option<AgentMessage>,
    skills: &SkillState,
    volatile: &[AgentMessage],
) -> Vec<AgentMessage> {
    // Every pass rebuilds the ack; it keeps the previous ack's id so the
    // archive does not count an unchanged ack as dropped.
    let stable_ack = if turn_input && summary.is_some() {
        let mut ack = context_ack_message();
        if let Some(id) = previous_ack.as_ref().and_then(|a| a.message_id.clone())
            && !volatile.iter().any(|m| m.message_id.as_deref() == Some(id.as_str()))
        {
            ack.message_id = Some(id);
        }
        Some(ack)
    } else {
        None
    };
    let mut stable_head = protected_prefix.to_vec();
    stable_head.extend(summary.clone());
    stable_head.extend(stable_ack);
    stable_head.extend(skills.restored_rows());
    stable_head.extend(skills.reload_line(volatile));
    stable_head
}

#[allow(clippy::too_many_arguments, reason = "internal fresh layout builder")]
fn build_layout(
    ctx: &FreshContext<'_>,
    messages: &[AgentMessage],
    base: &[AgentMessage],
    source: &Source_,
    summary: Option<AgentMessage>,
    transcript: Option<Artifact>,
    summary_body_bytes: usize,
    summary_body_tokens: u64,
    extra_room_bytes: usize,
    skills: &SkillState,
    tail: Tail,
    end: RoundEnd,
) -> Layout {
    let stable_head = make_stable_head(&source.protected_prefix, &summary, tail.turn_input, &source.previous_ack, skills, &tail.volatile);
    let mut assembled = stable_head.clone();
    assembled.extend(tail.volatile.iter().cloned());
    let finalized = finalize_assembled(messages, base, &assembled, end);
    let summary_cost = summary.as_ref().map_or(0, |s| ctx.tail.meter.compact_message(s));
    let mandatory_cost = ctx.tail.meter.compact_messages(&finalized).saturating_sub(summary_cost);
    Layout { transcript, summary, summary_cost, summary_body_bytes, summary_body_tokens, extra_room_bytes, tail, stable_head, finalized, mandatory_cost }
}

static GOAL_STATE_REMINDER: LazyLock<JsRegex> =
    LazyLock::new(|| JsRegex::new_static(r"<system-reminder>\s*<goal_state>[\s\S]*?<\/goal_state>\s*<\/system-reminder>\s*", "gi"));
static TODO_STATE_REMINDER: LazyLock<JsRegex> =
    LazyLock::new(|| JsRegex::new_static(r"<system-reminder>\s*<todo_state>[\s\S]*?<\/todo_state>\s*<\/system-reminder>\s*", "gi"));

/// The settings notice (`mixdog_core_prompt::prompt::notice`): a prompt composed anew after it holds the settings as they stand,
/// which may have moved on from what it told. A notice of another workflow, orchestration mode or working folder says more
/// than that prompt does and stays. The user's texts it quotes may name the closing tag: its own ends the paragraph.
static SETTINGS_NOTICE: LazyLock<JsRegex> =
    LazyLock::new(|| JsRegex::new_static(r"<system-reminder>\s*Settings changed during this conversation;[\s\S]*?<\/system-reminder>(?=\n\n|\s*$)\s*", "gi"));

/// Runtime context without what is stated anew after a compaction: a todo snapshot, and by a rebuilt prompt the settings.
fn without_restated(context: &str, prompt_rebuilt: bool) -> String {
    let context = TODO_STATE_REMINDER.replace_all_with(context, |_| String::new());
    if prompt_rebuilt { without_settings(&context) } else { context }
}

fn without_settings(context: &str) -> String {
    SETTINGS_NOTICE.replace_all_with(context, |_| String::new())
}

/// The recorded suffix of a message as it stands without its settings notice.
pub fn without_settings_notice(suffix: &str) -> String {
    clean_suffix(suffix, &without_settings)
}

/// A context's suffix after `clean`, without the separators that then end it: a text part of nothing but those is refused.
fn clean_suffix(suffix: &str, clean: &dyn Fn(&str) -> String) -> String {
    let kept = clean(suffix);
    if kept == suffix { kept } else { mixdog_js::js_trim_end(&kept).to_owned() }
}

/// `withRuntimeUserContext`'s content: text gains `prefix` and `suffix`, parts gain them as text blocks.
fn with_prefix(content: &Content, prefix: &str, suffix: &str) -> Content {
    match content {
        Content::Text(body) => Content::Text(format!("{prefix}{body}{suffix}").into()),
        Content::Parts(parts) => {
            let block = |text: &str| (!text.is_empty()).then(|| ContentPart::Text(text.to_owned(), None));
            Content::Parts(block(prefix).into_iter().chain(parts.iter().cloned()).chain(block(suffix)).collect())
        }
    }
}

/// The producer's `runtimeUserContext` (prefix, suffix) a user message's stored meta records.
fn runtime_user_context(meta: &serde_json::Map<String, JsonValue>, message: &AgentMessage) -> Option<(String, String)> {
    let context = meta.get("runtimeUserContext").filter(|_| message.role() == Role::User)?;
    Some((context.get("prefix")?.as_str()?.to_owned(), context.get("suffix")?.as_str()?.to_owned()))
}

/// `message` with its recorded runtime context put through `clean`; `None` when that changes nothing, or would leave a message
/// of no content.
fn with_clean_context(message: &AgentMessage, clean: &dyn Fn(&str) -> String) -> Option<AgentMessage> {
    let meta = message.stored.as_ref()?.get("meta")?.as_object()?;
    let (old_prefix, old_suffix) = runtime_user_context(meta, message)?;
    let clean_prefix = clean(&old_prefix);
    let clean_suffix = clean_suffix(&old_suffix, clean);
    if clean_prefix == old_prefix && clean_suffix == old_suffix {
        return None;
    }
    let own = stripped_content(&message.message.content, &old_prefix, &old_suffix)?;
    let new_prefix = match mixdog_js::js_trim(&clean_prefix) {
        "" => String::new(),
        kept => format!("{kept}\n\n"),
    };
    let content = with_prefix(&own, &new_prefix, &clean_suffix);
    let empty = match &content {
        Content::Text(body) => mixdog_js::js_trim(body).is_empty(),
        Content::Parts(parts) => parts.is_empty(),
    };
    if empty {
        return None;
    }
    let mut meta = meta.clone();
    let mut row = message.stored.as_ref()?.to_map();
    if new_prefix.is_empty() && clean_suffix.is_empty() {
        meta.shift_remove("runtimeUserContext");
    } else {
        meta.insert("runtimeUserContext".to_owned(), serde_json::json!({ "prefix": new_prefix, "suffix": clean_suffix }));
    }
    if meta.is_empty() {
        row.shift_remove("meta");
    } else {
        row.insert("meta".to_owned(), JsonValue::Object(meta));
    }
    if let Content::Text(body) = &content {
        row.insert("content".to_owned(), JsonValue::String(body.to_string()));
    } else if let (Content::Parts(old), Some(JsonValue::Array(parts))) = (&message.message.content, row.get_mut("content"))
        && parts.len() == old.len()
    {
        let block = |text: &str| (!text.is_empty()).then(|| serde_json::json!({ "type": "text", "text": text }));
        let own = parts[usize::from(!old_prefix.is_empty())..parts.len() - usize::from(!old_suffix.is_empty())].to_vec();
        *parts = block(&new_prefix).into_iter().chain(own).chain(block(&clean_suffix)).collect();
    }
    let mut out = message.clone();
    out.message.content = content;
    out.stored = Some(std::sync::Arc::new(row.into()));
    Some(out)
}

/// `prependLatestUserContext`: the latest request with `prefix` (trimmed) ahead of its own text
/// as producer-owned runtime context. Its own context comes off first; a Goal or todo snapshot
/// its suffix carried is replaced by the one the prefix brings, and any stale todo snapshot or
/// settings notice a rebuilt prompt answers is removed even when the new prefix carries none.
fn prepend_latest_user_context(message: &AgentMessage, prefix: &str, prompt_rebuilt: bool) -> AgentMessage {
    let clean = |context: &str| without_restated(context, prompt_rebuilt);
    let text = mixdog_js::js_trim(prefix);
    if text.is_empty() {
        return with_clean_context(message, &clean).unwrap_or_else(|| message.clone());
    }
    // A message the run built has no stored row yet: its text one is the base the meta rides on.
    let mut row = match (&message.stored, &message.message.content) {
        (Some(stored), _) => stored.to_map(),
        (None, Content::Text(_)) => serde_json::Map::new(),
        (None, Content::Parts(_)) => {
            let mut out = message.clone();
            out.message.content = with_prefix(&message.message.content, &format!("{text}\n\n"), "");
            return out;
        }
    };
    let mut meta = row.get("meta").and_then(JsonValue::as_object).cloned().unwrap_or_default();
    let context = runtime_user_context(&meta, message);
    let stripped = context.and_then(|(p, s)| stripped_content(&message.message.content, &p, &s).map(|content| (content, s)));
    let (content, mut suffix) = match stripped {
        Some((content, suffix)) => {
            // The kept suffix still carries the turn's agent list reminder: it stays told.
            meta.shift_remove("runtimeUserContext");
            if let Some(told) = meta.shift_remove("agentListing") {
                meta.insert("agentListing".to_owned(), told);
            }
            (content, suffix)
        }
        None => (message.message.content.clone(), String::new()),
    };
    if text.contains("<goal_state>") {
        suffix = GOAL_STATE_REMINDER.replace_all_with(&suffix, |_| String::new());
    }
    suffix = clean_suffix(&suffix, &clean);
    let prefix = format!("{text}\n\n");
    let content = with_prefix(&content, &prefix, &suffix);
    if message.stored.is_none()
        && let Content::Text(body) = &content
    {
        row.insert("role".to_owned(), JsonValue::String("user".to_owned()));
        row.insert("content".to_owned(), JsonValue::String(body.to_string()));
    }
    meta.insert("runtimeUserContext".to_owned(), serde_json::json!({ "prefix": prefix, "suffix": suffix }));
    row.insert("meta".to_owned(), JsonValue::Object(meta));
    let mut out = message.clone();
    out.message.content = content;
    // The meta rides the stored row the host writes the message back over.
    out.stored = Some(std::sync::Arc::new(row.into()));
    out
}

fn finalize_assembled(messages: &[AgentMessage], base: &[AgentMessage], assembled: &[AgentMessage], end: RoundEnd) -> Vec<AgentMessage> {
    let mut result = sanitized(assembled);
    // Signatures cover what the model saw before them: compared against the request this result
    // becomes, after every edit (a Goal prefix, a referenced attachment, a shortened result).
    crate::recovery::rebind_thinking(messages, &mut result, end);
    rebase_effort(base, result)
}

/// What of `share` restored content may take beside the `kept` tokens of a rebuild of `before`: below `ceiling`, and no more
/// than half of what the compaction freed.
fn restore_room(share: u64, before: u64, kept: u64, ceiling: u64) -> u64 {
    share.min(before.saturating_sub(kept) / 2).min(ceiling.saturating_sub(kept))
}

#[allow(clippy::too_many_arguments, reason = "internal fresh layout builder")]
async fn fresh_layout(
    ctx: &FreshContext<'_>,
    messages: &[AgentMessage],
    base: &[AgentMessage],
    source: &Source_,
    skills: &mut SkillState,
    budget_tokens: u64,
    opts: &FreshOptions,
    max_replay_bytes: Option<usize>,
    min_handoff_room_bytes: Option<usize>,
    before_tokens: u64,
    ceiling: u64,
) -> Result<Layout, FreshError> {
    let handoff = mixdog_js::js_trim(&opts.handoff_text);
    let replace_conversation = replaces_conversation(opts);
    let uncovered = uncovered_from(source, messages, opts);
    let covered = &source.live[..uncovered.unwrap_or(source.live.len())];
    let previous_dump = source.previous_summary.as_ref().and_then(summary_dump);
    let (summary, transcript, summary_body_bytes, summary_body_tokens) = if replace_conversation {
        // A preview names the path the dump would take, so it measures the same header the real pass writes.
        let transcript = transcript_dump(&ctx.tail, &source.live, previous_dump.as_deref()).await;
        let (message, body_bytes, body_tokens) = fresh_context_summary_message_measured(ctx, covered, handoff, transcript.as_ref());
        (Some(message), transcript, body_bytes, body_tokens)
    } else {
        (source.previous_summary.clone(), None, 0, 0)
    };
    let extra_room_bytes = if opts.preview && replace_conversation { min_handoff_room_bytes.unwrap_or(0).saturating_sub(summary_body_bytes) } else { 0 };
    let latest_user = latest_actual_user_instruction_index(&source.live).map(|i| source.live[i].clone());
    let turn_input = latest_user.is_some() || !pending_task_notification_indexes(&source.live).is_empty();
    // The turn goes on in the messages after a held summary: only the round they end on is closed.
    let continuation = if turn_input && opts.active_turn && uncovered.is_none() { active_turn_continuation(&source.live) } else { None };
    let tail_options = TailOptions {
        context_window: if opts.context_window > 0 { opts.context_window } else { budget_tokens },
        preserve_conversation: !replace_conversation,
        token_calibration: opts.token_calibration,
        uncovered,
        sizes: opts.sizes,
        previous_dump: previous_dump.as_deref(),
    };
    let tail_reminder = opts.tail_reminder.as_deref();
    let held_skills = &*skills;
    let measure_closure = max_replay_bytes.map(|_| {
        let summary = &summary;
        let latest_user = &latest_user;
        let continuation = &continuation;
        move |execution_messages: &[AgentMessage]| -> usize {
            let volatile = post_process_tail(execution_messages.to_vec(), held_skills, latest_user, continuation, opts);
            let mut assembled = make_stable_head(&source.protected_prefix, summary, turn_input, &source.previous_ack, held_skills, &volatile);
            assembled.extend(volatile);
            let finalized = finalize_assembled(messages, base, &assembled, round_end(opts));
            projected_fresh_replay_bytes(&finalized, tail_reminder).saturating_add(extra_room_bytes)
        }
    });
    let replay_fit = max_replay_bytes.zip(measure_closure.as_ref()).map(|(limit, f)| (f as &(dyn Fn(&[AgentMessage]) -> usize + Sync), limit));
    let execution = build_execution_tail_fitting(&ctx.tail, &source.live, &tail_options, replay_fit).await?;
    let lay_out = |skills: &SkillState| {
        let volatile = post_process_tail(execution.messages.clone(), skills, &latest_user, &continuation, opts);
        let tail = Tail { latest_user: latest_user.clone(), turn_input, volatile, omitted_groups: execution.omitted_groups };
        let (summary, transcript) = (summary.clone(), transcript.clone());
        build_layout(ctx, messages, base, source, summary, transcript, summary_body_bytes, summary_body_tokens, extra_room_bytes, skills, tail, round_end(opts))
    };
    let named = lay_out(skills);
    // A preview decides whether the pass is worth it without what the pass may add, and a replay of limited length has no
    // room to spare.
    if opts.preview || max_replay_bytes.is_some() {
        return Ok(named);
    }
    // Measured on the whole rebuild that only names the skills, and beside the index of what is left out: a text takes the
    // room of neither.
    let size = |layout: &Layout| ctx.tail.meter.compact_messages(&layout.finalized);
    let window = tail_options.context_window;
    let kept = size(&named).saturating_add(estimated(INDEX_MAX_TOKENS, opts.token_calibration));
    let room = restore_room(in_window(opts.sizes.skills, window, opts.token_calibration), before_tokens, kept, ceiling);
    skills.restore_within(room, &named.tail.volatile, ctx.tail.meter);
    if skills.restores_any() {
        let restored = lay_out(skills);
        if size(&restored) <= size(&named).saturating_add(room) {
            return Ok(restored);
        }
    }
    Ok(named)
}

/// The preview carries the real summary envelope but no invented AI text.
fn replaces_conversation(opts: &FreshOptions) -> bool {
    !mixdog_js::js_trim(&opts.handoff_text).is_empty() || (opts.preview && opts.preview_summary)
}

/// The compact budget: the soft target, widened toward the model window when
/// the mandatory context and the handoff need more.
fn fresh_budget(target: u64, budget_tokens: u64, layout: &Layout, opts: &FreshOptions) -> Result<u64, FreshError> {
    if opts.max_budget_tokens <= budget_tokens {
        return Ok(target);
    }
    let required = layout.mandatory_cost + layout.summary_cost;
    Ok(effective_budget(opts.max_budget_tokens, opts.reserve_tokens)?.min(target.max(required)))
}

fn mandatory_overflows(budget: u64, cost: u64, summary: &Option<AgentMessage>) -> bool {
    cost > budget || (summary.is_some() && cost == budget)
}

fn count(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn assert_mandatory_fits(
    ctx: &FreshContext<'_>,
    budget: u64,
    cost: u64,
    summary: &Option<AgentMessage>,
    context_window: u64,
    latest_user: &Option<AgentMessage>,
) -> Result<(), FreshError> {
    if !mandatory_overflows(budget, cost, summary) {
        return Ok(());
    }
    let window = if context_window > 0 { format!("{}-token", count(context_window)) } else { "current".to_owned() };
    let attachments = latest_user.as_ref().map_or(0, |m| ctx.attachments.attachment_tokens(m));
    let cause = if attachments > 0 {
        format!("Its attachments alone are about {} tokens.", count(attachments))
    } else {
        "The latest message and protected session context (system rules, tool definitions) are that large.".to_owned()
    };
    Err(FreshError::LatestTurnExceeds(format!(
        "The latest message cannot fit this model ({LATEST_TURN_EXCEEDS_CONTEXT}): it needs about {} tokens, but the {window} window leaves {} for it. {cause} Shorten the message or move large pasted text into a file the model can read. A larger context window helps only if it holds {} tokens plus room for the answer.",
        count(cost),
        count(budget),
        count(cost),
    )))
}

/// Re-seeds the first user message with the last effort the transcript
/// recorded, so the rebuilt transcript keeps the session's effort.
fn rebase_effort(before: &[AgentMessage], mut after: Vec<AgentMessage>) -> Vec<AgentMessage> {
    let Some(last) = before.iter().rev().find_map(|m| m.effort.clone()) else {
        return after;
    };
    for m in &mut after {
        m.effort = None;
    }
    if let Some(first_user) = after.iter_mut().find(|m| m.role() == Role::User) {
        let mut seeded = last.clone();
        seeded.initial_effort = last.effort;
        first_user.effort = Some(seeded);
    }
    after
}

pub async fn fresh_context_compact_messages(
    ctx: &FreshContext<'_>,
    messages: &[AgentMessage],
    budget_tokens: u64,
    opts: &FreshOptions,
) -> Result<FreshResult, FreshError> {
    fresh_context_compact_messages_with_skills(ctx, messages, budget_tokens, opts, None, None).await
}

pub async fn fresh_context_compact_messages_with_file_restore(
    ctx: &FreshContext<'_>,
    messages: &[AgentMessage],
    budget_tokens: u64,
    opts: &FreshOptions,
    file_restorer: Option<&dyn FileRestorer>,
) -> Result<FreshResult, FreshError> {
    fresh_context_compact_messages_with_skills(ctx, messages, budget_tokens, opts, None, file_restorer).await
}

pub(super) async fn fresh_context_compact_messages_with_skills(
    ctx: &FreshContext<'_>,
    messages: &[AgentMessage],
    budget_tokens: u64,
    opts: &FreshOptions,
    resolver: Option<&dyn CurrentSkills>,
    file_restorer: Option<&dyn FileRestorer>,
) -> Result<FreshResult, FreshError> {
    fresh_context_compact_messages_with_skills_and_room(ctx, messages, budget_tokens, opts, resolver, file_restorer, None).await.map(|planned| planned.result)
}

/// The handoff's fresh replay must leave the room its summary needs within the Antigravity CLI byte `limit`.
fn check_replay_room(layout: &Layout, tail_reminder: Option<&str>, limit: usize, opts: &FreshOptions) -> Result<(), FreshError> {
    let bytes = projected_fresh_replay_bytes(&layout.finalized, tail_reminder);
    if bytes.saturating_add(layout.extra_room_bytes) <= limit {
        return Ok(());
    }
    let cannot_fit = || {
        format!(
            "Antigravity CLI fresh replay requires {bytes} bytes (limit {limit}): mandatory session context and latest message cannot fit without losing data. Shorten the message or move large text into a file."
        )
    };
    if opts.preview || mixdog_js::js_trim(&opts.handoff_text).is_empty() {
        let text = if bytes > limit {
            cannot_fit()
        } else {
            let available_room = limit.saturating_sub(bytes.saturating_sub(layout.summary_body_bytes));
            format!(
                "Antigravity CLI fresh replay leaves {available_room} bytes for compaction summary (limit {limit}), which did not improve after a previous summary overflowed; skipping automatic retry. Shorten the message, move large text into a file, or run /compact manually."
            )
        };
        return Err(FreshError::LatestTurnExceeds(text));
    }
    let mandatory_bytes = bytes.saturating_sub(layout.summary_body_bytes);
    Err(FreshError::HandoffReplayOverflow { message: cannot_fit(), available_room_bytes: limit.saturating_sub(mandatory_bytes) })
}

pub(super) async fn fresh_context_compact_messages_with_skills_and_room(
    ctx: &FreshContext<'_>,
    messages: &[AgentMessage],
    budget_tokens: u64,
    opts: &FreshOptions,
    resolver: Option<&dyn CurrentSkills>,
    file_restorer: Option<&dyn FileRestorer>,
    min_handoff_room_bytes: Option<usize>,
) -> Result<PlannedFresh, FreshError> {
    let target = effective_budget(budget_tokens, opts.reserve_tokens)?;
    let max_replay_bytes = antigravity_fresh_replay_limit(ctx.tail.meter.replay_owner.as_str());
    let tail_reminder = opts.tail_reminder.as_deref();
    let base = sanitized(messages);
    let before_tokens = ctx.tail.meter.compact_messages(&base);
    let before_bytes_exceed = max_replay_bytes.is_some_and(|limit| projected_fresh_replay_bytes(&base, tail_reminder) > limit);
    if !opts.force && before_tokens <= target && !before_bytes_exceed {
        return Ok(PlannedFresh { result: FreshResult { messages: base, fresh_context: false }, summary_body_tokens: 0 });
    }
    let mut source = split_fresh_source(ctx, &base).await;
    crate::project::mark_answered_steers(&mut source.live);
    // The caller compares the result with the transcript as it came.
    let before_tokens = before_tokens.min(ctx.tail.meter.compact_messages(messages));
    let mut skills = SkillState::read(&source.live, resolver, opts.preview, &opts.restore_time).await;
    // Restored files and skills never widen the conversation past this, so the next compaction stays well away.
    let widest = if opts.max_budget_tokens > budget_tokens { effective_budget(opts.max_budget_tokens, opts.reserve_tokens)? } else { target };
    let ceiling = opts.restore_ceiling.unwrap_or(target).min(widest);
    let mut layout =
        fresh_layout(ctx, messages, &base, &source, &mut skills, budget_tokens, opts, max_replay_bytes, min_handoff_room_bytes, before_tokens, ceiling).await?;
    let mut budget = fresh_budget(target, budget_tokens, &layout, opts)?;
    let replay_overflows = |finalized: &[AgentMessage]| max_replay_bytes.is_some_and(|limit| projected_fresh_replay_bytes(finalized, tail_reminder) > limit);
    let replay_needs_room = |layout: &Layout| {
        max_replay_bytes.is_some_and(|limit| projected_fresh_replay_bytes(&layout.finalized, tail_reminder).saturating_add(layout.extra_room_bytes) > limit)
    };
    // The latest request is kept verbatim — except its attachments: when they
    // are what does not fit (or the provider already refused the request as
    // too long), they travel by reference instead of failing the turn.
    if (opts.reference_latest_attachments || mandatory_overflows(budget, layout.mandatory_cost, &layout.summary) || replay_needs_room(&layout))
        && let Some(latest) = latest_actual_user_instruction_index(&source.live)
        && ctx.attachments.has_referencable_media(&source.live[latest])
    {
        source.live[latest] = ctx.attachments.reference_media(&source.live[latest]).await;
        skills = SkillState::read(&source.live, resolver, opts.preview, &opts.restore_time).await;
        layout =
            fresh_layout(ctx, messages, &base, &source, &mut skills, budget_tokens, opts, max_replay_bytes, min_handoff_room_bytes, before_tokens, ceiling)
                .await?;
        budget = fresh_budget(target, budget_tokens, &layout, opts)?;
    }
    assert_mandatory_fits(ctx, budget, layout.mandatory_cost, &layout.summary, opts.context_window, &layout.tail.latest_user)?;
    if let Some(limit) = max_replay_bytes {
        check_replay_room(&layout, tail_reminder, limit, opts)?;
    }
    let room_uncapped = budget as i64 - layout.mandatory_cost as i64;
    let room = match opts.handoff_token_cap.filter(|cap| *cap > 0) {
        Some(cap) => room_uncapped.min(cap as i64),
        None => room_uncapped,
    };
    if layout.summary.is_some() && layout.summary_cost as i64 > room {
        return Err(FreshError::Failed(format!(
            "freshContextCompactMessages: complete handoff exceeds the compact budget={room}; refusing to drop older context"
        )));
    }
    let meter = ctx.tail.meter;
    let rebuilt = layout.finalized;
    let replace_conversation = replaces_conversation(opts);
    let cwd = file_restorer.and_then(FileRestorer::cwd);
    // A preview measures the names alone.
    let timed = file_restorer.filter(|r| r.reads_disk() && !opts.preview).map(|inner| TimedRestorer { inner, time: opts.restore_time.clone() });
    let disk_restorer = timed.as_ref().map(|r| r as &dyn FileRestorer);
    let archive = layout.transcript.as_ref().map(|transcript| transcript.sha256.as_str());
    let mut file_state = FileRestoreState::extract(
        &source.live,
        source.previous_file_restore.as_ref(),
        &layout.tail.volatile,
        cwd,
        disk_restorer,
        archive,
        replace_conversation,
    )
    .await;
    let window = if opts.context_window > 0 { opts.context_window } else { budget_tokens };
    if replace_conversation {
        file_state.list_dropped(&source.live, &rebuilt);
    }
    let rebuilt_tokens = meter.compact_messages(&rebuilt);
    let index_tokens = estimated(INDEX_MAX_TOKENS, opts.token_calibration);
    // What is left out is named even where nothing more fits below the ceiling.
    let limit = budget.max(ceiling).max(rebuilt_tokens.saturating_add(index_tokens).min(widest));
    let result = if file_state.should_emit(replace_conversation, layout.tail.omitted_groups) {
        let files = in_window(opts.sizes.files, window, opts.token_calibration);
        let restore_opts = RestoreOptions {
            available_budget: limit.saturating_sub(rebuilt_tokens),
            excerpt_tokens: restore_room(files, before_tokens, rebuilt_tokens, ceiling),
            file_tokens: files / MAX_RESTORED_FILES as u64,
            index_tokens,
            preview: opts.preview,
        };
        let try_file_candidate = |file_msg: AgentMessage| -> Option<Vec<AgentMessage>> {
            let mut stable = layout.stable_head.clone();
            stable.push(file_msg);
            stable.extend(layout.tail.volatile.iter().cloned());
            let candidate = finalize_assembled(messages, &base, &stable, round_end(opts));
            let candidate_tokens = meter.compact_messages(&candidate);
            let within_reduction = !opts.require_reduction || candidate_tokens < before_tokens;
            (candidate_tokens <= limit && within_reduction && !replay_overflows(&candidate)).then_some(candidate)
        };
        // The names go on alone where the excerpts beside them are too much.
        let index_only = disk_restorer.is_some().then(|| file_state.clone());
        let with_disk = match file_state.build(&layout.tail.volatile, disk_restorer, ctx.tail.redactor, meter, restore_opts).await {
            Some(file_msg) => try_file_candidate(file_msg),
            None => None,
        };
        if let Some(candidate) = with_disk {
            candidate
        } else if let Some(index_only) = index_only {
            match index_only.build(&layout.tail.volatile, None, ctx.tail.redactor, meter, restore_opts).await {
                Some(index_msg) => try_file_candidate(index_msg).unwrap_or(rebuilt),
                None => rebuilt,
            }
        } else {
            rebuilt
        }
    } else {
        rebuilt
    };
    let final_tokens = meter.compact_messages(&result);
    if final_tokens > limit {
        return Err(FreshError::Failed(format!("freshContextCompactMessages: compacted result exceeds budget={limit} (result={final_tokens})")));
    }
    if let Some(limit) = max_replay_bytes {
        let final_bytes = projected_fresh_replay_bytes(&result, tail_reminder);
        if final_bytes > limit {
            return Err(FreshError::Failed(format!(
                "freshContextCompactMessages: compacted ACP fresh replay exceeds limit={limit} bytes (result={final_bytes})"
            )));
        }
    }
    Ok(PlannedFresh { result: FreshResult { messages: result, fresh_context: true }, summary_body_tokens: layout.summary_body_tokens })
}
