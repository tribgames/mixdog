//! Wire-time envelope for synthetic user messages, and the classification of
//! user messages the compaction rules share.
//!
//! The runtime stores compaction summaries, continuation nudges, recovery
//! prompts, interruption markers, task notifications and injected context as
//! ordinary user rows so the next model step can consume them. On the wire
//! those rows are wrapped in a fixed tag the system rules declare as
//! runtime-authored, so the human's own prompt stays the only unwrapped user
//! voice. The stored transcript keeps the raw rows.

use std::sync::LazyLock;

use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::ContentPart;
use mixdog_core_api::domain::provider::Message;
use mixdog_core_api::domain::provider::MessageSource;
use mixdog_core_api::domain::provider::Role;
use regex::Regex;

use crate::interrupt::PROCESS_RESTART_INTERRUPT_MESSAGE as PROCESS_RESTART_MARKER;
use crate::message::AgentMessage;
use crate::message::Source;

pub const SUMMARY_PREFIX_ANCHOR: &str = "A previous model worked on this task and produced the compacted handoff summary below.";
pub const ACTIVE_TURN_CONTINUATION_ANCHOR: &str = "<active-turn-continuation>";
const TAG: &str = "mixdog-runtime";
const PROCESS_RESTART_WIRE_TEXT: &str = "[mixdog-runtime] The app restarted mid-turn. Continue from where you left off. \
    For an unconfirmed tool result, check the current state. Skip work already applied. \
    Retry only if you can confirm the action was not applied and is no longer running. If you cannot tell, ask the user.";
/// The note a steered message the user typed mid-turn carries to the model, ahead of their words.
pub const STEERING_NOTE: &str = "<mixdog-runtime>Sent mid-turn: answer this first.</mixdog-runtime>";
/// The note as 1.5.9 sent it, for the rows it stored.
const STEERING_NOTE_1_5_9: &str = "<mixdog-runtime kind=\"steering\">\nThe user sent this message while you were working. Reply to it in visible text before you continue.\n</mixdog-runtime>";

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("static pattern")
}

static COMPACT_STATE_TEXT: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)^(?:A previous model worked on this task and produced the compacted handoff summary below\b|Re-attached after compaction\b)"));
static CONTEXT_ATTACHMENT_TEXT: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)^(?:Reference files:\s|<(?:skill|memory-context|mcp-instructions|available-deferred-tools)\b)"));
static RUNTIME_CONTROL_TEXT: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)^(?:Output token limit hit\.|\[mixdog-runtime\]|\[request interrupted\b|Async \S+ task \S+ \([^)]*\) finished\.)"));
static ENVELOPE_OPEN: LazyLock<Regex> = LazyLock::new(|| re(&format!(r"(?i)^\s*<{TAG}\b")));
static SUMMARY_HEADER: LazyLock<Regex> = LazyLock::new(|| re(r"\nmessages=\d+\s+(?:sha256=|compact_type=)"));
static REFERENCE_FILES: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^Reference files:\s*"));
static SYNTHETIC_CONTROL: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)^(?:\[mixdog-runtime\]|\[request interrupted(?: by user(?: for tool use)?| by process restart)?\])(?:\s|$)"));
static CONTROL_MARKER: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)^\[(?:truncated|request interrupted(?: by user(?: for tool use)?| by process restart)?)\]$"));
static BRACKETED_SHELL_STATUS: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?im)^\[status:\s*(?:running|pending|queued|completed|failed|cancelled|canceled|error|timeout|done|success)\]"));
static ASYNC_HEADER: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^Async .+ finished\."));

/// A user message's text: string content, or the text blocks joined.
pub fn user_text(message: &AgentMessage) -> String {
    match &message.message.content {
        Content::Text(text) => text.to_string(),
        Content::Parts(parts) => parts
            .iter()
            .filter_map(|p| match p {
                ContentPart::Text(t, _) => Some(t.as_str()),
                _ => None,
            })
            .collect(),
    }
}

fn string_content(message: &AgentMessage) -> Option<&str> {
    match &message.message.content {
        Content::Text(text) => Some(text),
        Content::Parts(_) => None,
    }
}

fn is_imported(message: &AgentMessage) -> bool {
    message.source == Some(Source::Import)
}

fn decode_field(value: &str) -> String {
    value.replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

#[derive(Debug, PartialEq)]
pub struct TaskNotification {
    pub surface: String,
}

/// Parses only the outer fields of a `<task-notification>` envelope; a result
/// may itself contain tags, so its contents are never searched.
pub fn parse_task_notification(text: &str) -> Option<TaskNotification> {
    let value = mixdog_js::js_trim(text);
    let head = "<task-notification>\n";
    let tail = "\n</task-notification>";
    if !value.starts_with(head) || !value.ends_with(tail) {
        return None;
    }
    let mut fields_text = value[head.len()..value.len() - tail.len()].to_owned();
    if let Some(start) = fields_text.find("\n<result>\n") {
        let end = fields_text.rfind("\n</result>")?;
        if end < start {
            return None;
        }
        let after = end + "\n</result>".len();
        fields_text = format!("{}{}", &fields_text[..start], &fields_text[after..]);
    }
    static FIELD: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^<([\w-]+)>([^<]*)</([\w-]+)>$"));
    let mut task_id = None;
    let mut status = None;
    let mut summary = None;
    for cap in FIELD.captures_iter(&fields_text) {
        if cap[1] != cap[3] {
            continue;
        }
        let value = decode_field(&cap[2]);
        match &cap[1] {
            "task-id" => task_id = Some(value),
            "status" => status = Some(value),
            "summary" => summary = Some(value),
            _ => {}
        }
    }
    let (task_id, status, summary) = (task_id?, status?, summary?);
    if task_id.is_empty() || summary.is_empty() || !matches!(status.as_str(), "completed" | "failed" | "cancelled") {
        return None;
    }
    let surface = if summary.starts_with("Agent \"") {
        "agent".to_owned()
    } else if summary.starts_with("Shell task ") {
        "shell".to_owned()
    } else {
        static SURFACE: LazyLock<Regex> = LazyLock::new(|| re(r"^(\S+) task "));
        SURFACE.captures(&summary).map_or_else(|| "tool".to_owned(), |c| c[1].to_owned())
    };
    Some(TaskNotification { surface })
}

fn is_bracketed_shell_notification(text: &str) -> bool {
    let value = mixdog_js::js_trim(text);
    if value.is_empty() {
        return false;
    }
    if parse_task_notification(value).is_some_and(|n| n.surface == "shell") {
        return true;
    }
    static TASK_ID: LazyLock<Regex> = LazyLock::new(|| re(r"(?im)^\[task_id:\s*\S+\]"));
    TASK_ID.is_match(value) && BRACKETED_SHELL_STATUS.is_match(value)
}

pub fn is_internal_runtime_notification(text: &str) -> bool {
    let value = mixdog_js::js_trim(text);
    if value.is_empty() {
        return false;
    }
    if parse_task_notification(value).is_some() || is_bracketed_shell_notification(value) {
        return true;
    }
    static BACKGROUND: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^background task\b"));
    static TASK_ID: LazyLock<Regex> = LazyLock::new(|| re(r"(?im)^task_id:\s*\S+"));
    static STATUS: LazyLock<Regex> = LazyLock::new(|| re(r"(?im)^status:\s*(?:running|pending|queued|completed|failed|cancelled|canceled)\b"));
    static DETAIL: LazyLock<Regex> = LazyLock::new(|| re(r"(?im)^(?:surface|operation|type|target|role|agent|preset|model|effort|fast|notification):\s*"));
    (BACKGROUND.is_match(value) && TASK_ID.is_match(value) && STATUS.is_match(value))
        || (TASK_ID.is_match(value) && STATUS.is_match(value) && DETAIL.is_match(value))
}

fn completion_wrapper_quoted_lines(text: &str) -> Option<Vec<String>> {
    let value = mixdog_js::js_trim(text);
    let split = value.find("\n\nResult:\n")?;
    let preamble = mixdog_js::js_trim(&value[..split]);
    if preamble.is_empty() || !ASYNC_HEADER.is_match(preamble) {
        return None;
    }
    let quoted: Vec<String> =
        value[split + "\n\nResult:\n".len()..].split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).filter(|l| !l.is_empty()).map(str::to_owned).collect();
    (!quoted.is_empty()).then_some(quoted)
}

pub fn is_model_visible_tool_completion_wrapper(text: &str) -> bool {
    let value = mixdog_js::js_trim(text);
    if value.is_empty() {
        return false;
    }
    if parse_task_notification(value).is_some() {
        return true;
    }
    let Some(lines) = completion_wrapper_quoted_lines(value) else {
        return false;
    };
    if !lines.iter().all(|l| l.starts_with("> ")) {
        return false;
    }
    let unquoted = lines.iter().map(|l| &l[2..]).collect::<Vec<_>>().join("\n");
    is_internal_runtime_notification(&unquoted)
}

pub fn is_control_marker(text: &str) -> bool {
    CONTROL_MARKER.is_match(mixdog_js::js_trim(text))
}

/// Node distinguishes boundary removal from turn retention: only matching producer provenance
/// permits slicing a request, while `is_protected_context_user` also recognizes legacy envelope-only
/// rows. Leaving an unmarked row unsliced does not make it a retainable instruction.
pub fn strip_runtime_user_context(message: &AgentMessage) -> AgentMessage {
    let context = message
        .stored
        .as_ref()
        .filter(|_| message.role() == Role::User)
        .and_then(|row| row.get("meta"))
        .and_then(|meta| meta.get("runtimeUserContext"))
        .and_then(|context| Some((context.get("prefix")?.as_str()?, context.get("suffix")?.as_str()?)));
    let Some((prefix, suffix)) = context else { return message.clone() };
    let Some(content) = stripped_content(&message.message.content, prefix, suffix) else { return message.clone() };
    let mut out = message.clone();
    out.message.content = content;
    let mut row = crate::message_row::row_of(&out).as_object().expect("message row").clone();
    let meta = row.get_mut("meta").and_then(serde_json::Value::as_object_mut).expect("runtime context meta");
    meta.shift_remove("runtimeUserContext");
    meta.shift_remove("agentListing");
    if meta.is_empty() {
        row.shift_remove("meta");
    }
    out.stored = Some(std::sync::Arc::new(row.into()));
    out
}

/// `stripRuntimeUserContext`'s content: `None` when the recorded boundaries no longer match.
pub(crate) fn stripped_content(content: &Content, prefix: &str, suffix: &str) -> Option<Content> {
    match content {
        Content::Text(text) => {
            let inner = text.strip_prefix(prefix)?;
            (text.len() >= prefix.len() + suffix.len()).then_some(())?;
            Some(Content::Text(inner.strip_suffix(suffix)?.to_owned().into()))
        }
        Content::Parts(parts) => {
            let is_text = |part: Option<&ContentPart>, want: &str| matches!(part, Some(ContentPart::Text(text, _)) if text == want);
            if (!prefix.is_empty() && !is_text(parts.first(), prefix)) || (!suffix.is_empty() && !is_text(parts.last(), suffix)) {
                return None;
            }
            let (head, tail) = (usize::from(!prefix.is_empty()), usize::from(!suffix.is_empty()));
            (parts.len() >= head + tail).then(|| Content::Parts(parts[head..parts.len() - tail].to_vec()))
        }
    }
}

pub fn is_summary_message(m: &AgentMessage) -> bool {
    m.role() == Role::User
        && !is_imported(m)
        && !m.typed
        && (m.source == Some(Source::CompactSummary) || string_content(m).is_some_and(|c| c.starts_with(SUMMARY_PREFIX_ANCHOR) && SUMMARY_HEADER.is_match(c)))
}

/// A non-imported user turn made only of `<system-reminder>` envelopes, including legacy rows
/// without provenance. Node classifies the shape, not the author's intent; only a leading prefix
/// protects such a row from the conversation-tail filter.
pub fn is_protected_context_user(m: &AgentMessage) -> bool {
    let Some(text) = string_content(m) else {
        return false;
    };
    if m.role() != Role::User || is_imported(m) || m.typed {
        return false;
    }
    let mut content = mixdog_js::js_trim(text);
    // ASCII folding keeps byte offsets: the tags are ASCII, and a full Unicode lower-casing can change a
    // character's byte length, which would shift the index used to slice `content`.
    if !content.to_ascii_lowercase().starts_with("<system-reminder>") {
        return false;
    }
    let closing = "</system-reminder>";
    while content.to_ascii_lowercase().starts_with("<system-reminder>") {
        let Some(at) = content.to_ascii_lowercase().find(closing) else {
            return true;
        };
        content = mixdog_js::js_trim(&content[at + closing.len()..]);
    }
    content.is_empty()
}

pub fn is_injected_skill_body(m: &AgentMessage) -> bool {
    if m.role() != Role::User || is_imported(m) || m.typed {
        return false;
    }
    m.source == Some(Source::Skill) || string_content(m).is_some_and(|c| mixdog_js::js_trim_start(c).starts_with("<skill>"))
}

fn is_synthetic_source(source: Option<Source>) -> bool {
    matches!(
        source,
        Some(
            Source::ScheduleResult
                | Source::TaskNotification
                | Source::GoalContinuation
                | Source::GoalCloseout
                | Source::CompactContext
                | Source::ActiveTurnContinuation
                | Source::CompactExecutionRecovery
                | Source::CompactFileRestore
                | Source::MaxOutputRecovery
                | Source::RefusalRecovery
                | Source::StreamCutRecovery
        )
    )
}

/// The human's own instruction, as opposed to summaries and runtime-injected
/// turns. A row its submission recorded as typed is one by that record; only a
/// row without the record is judged by its text.
pub fn is_actual_user_instruction(m: &AgentMessage) -> bool {
    if m.role() != Role::User || is_summary_message(m) || is_protected_context_user(m) || is_injected_skill_body(m) {
        return false;
    }
    let text = user_text(m);
    if m.typed {
        return !mixdog_js::js_trim(&text).is_empty() || matches!(&m.message.content, Content::Parts(p) if !p.is_empty());
    }
    if is_imported(m) {
        return !mixdog_js::js_trim(&text).is_empty();
    }
    let trimmed = mixdog_js::js_trim_start(&text);
    if REFERENCE_FILES.is_match(trimmed)
        || SYNTHETIC_CONTROL.is_match(trimmed)
        || is_internal_runtime_notification(&text)
        || is_model_visible_tool_completion_wrapper(&text)
        || is_synthetic_source(m.source)
    {
        return false;
    }
    !mixdog_js::js_trim(&text).is_empty() || matches!(&m.message.content, Content::Parts(p) if !p.is_empty())
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SyntheticKind {
    RuntimeControl,
    CompactState,
    ContextAttachment,
}

impl SyntheticKind {
    fn name(self) -> &'static str {
        match self {
            Self::RuntimeControl => "runtime-control",
            Self::CompactState => "compact-state",
            Self::ContextAttachment => "context-attachment",
        }
    }
}

/// `None` for a real user instruction (or nothing to wrap): a typed row always.
pub fn classify_synthetic_user(m: &AgentMessage) -> Option<SyntheticKind> {
    if m.role() != Role::User || is_imported(m) || m.typed {
        return None;
    }
    let text = user_text(m);
    if mixdog_js::js_trim(&text).is_empty() {
        return None;
    }
    if ENVELOPE_OPEN.is_match(&text) || parse_task_notification(&text).is_some() {
        return None;
    }
    let trimmed = mixdog_js::js_trim_start(&text);
    let control_source = matches!(m.source, Some(Source::MaxOutputRecovery | Source::RefusalRecovery | Source::StreamCutRecovery | Source::TaskNotification));
    if control_source || RUNTIME_CONTROL_TEXT.is_match(trimmed) {
        return Some(SyntheticKind::RuntimeControl);
    }
    if is_actual_user_instruction(m) {
        return None;
    }
    if is_summary_message(m)
        || m.source == Some(Source::ActiveTurnContinuation)
        || text.contains(ACTIVE_TURN_CONTINUATION_ANCHOR)
        || COMPACT_STATE_TEXT.is_match(trimmed)
    {
        return Some(SyntheticKind::CompactState);
    }
    if is_injected_skill_body(m) || CONTEXT_ATTACHMENT_TEXT.is_match(trimmed) {
        return Some(SyntheticKind::ContextAttachment);
    }
    Some(SyntheticKind::RuntimeControl)
}

fn open_tag(kind: SyntheticKind) -> String {
    format!("<{TAG} kind=\"{}\">\n", kind.name())
}

fn close_tag() -> String {
    format!("\n</{TAG}>")
}

fn envelope_content(content: &Content, kind: SyntheticKind) -> Content {
    match content {
        Content::Text(text) => Content::Text(format!("{}{text}{}", open_tag(kind), close_tag()).into()),
        Content::Parts(parts) => {
            let texts: Vec<usize> = parts.iter().enumerate().filter(|(_, p)| matches!(p, ContentPart::Text(_, _))).map(|(i, _)| i).collect();
            let (Some(&first), Some(&last)) = (texts.first(), texts.last()) else {
                return content.clone();
            };
            Content::Parts(
                parts
                    .iter()
                    .enumerate()
                    .map(|(i, part)| match part {
                        ContentPart::Text(t, _) if i == first || i == last => {
                            let open = if i == first { open_tag(kind) } else { String::new() };
                            let close = if i == last { close_tag() } else { String::new() };
                            ContentPart::Text(format!("{open}{t}{close}"), None)
                        }
                        other => other.clone(),
                    })
                    .collect(),
            )
        }
    }
}

fn noted(text: &str, short: bool) -> String {
    if short { format!("{STEERING_NOTE}\n{text}") } else { format!("{STEERING_NOTE_1_5_9}\n\n{text}") }
}

/// The note rides inside the first text part so image and part indices stay those of the stored message. A message with no
/// text goes as stored: a lone note part would outlive an image the person chose to continue without, leaving an empty request.
fn with_steering_note(content: &Content, short: bool) -> Content {
    match content {
        Content::Text(text) => Content::Text(noted(text, short).into()),
        Content::Parts(parts) => {
            let mut out = parts.clone();
            if let Some(text) = out.iter_mut().find_map(|p| match p {
                ContentPart::Text(t, _) => Some(t),
                _ => None,
            }) {
                *text = noted(text, short);
            }
            Content::Parts(out)
        }
    }
}

/// Whether the row of a user message goes short ([`mixdog_protocol::short_note::SENT_SHORT`]). One not stored yet is this app's
/// own, and its row will say so.
fn sent_short(m: &AgentMessage) -> bool {
    let mark = |row: &std::sync::Arc<crate::message::StoredRow>| row.get("meta").and_then(|meta| meta.get(mixdog_protocol::short_note::SENT_SHORT)).cloned();
    m.stored.as_ref().is_none_or(|row| mark(row) == Some(serde_json::Value::Bool(true)))
}

/// In the `meta` of a steered message a compaction kept once the model had answered it: it goes without the note from then on.
const STEER_ANSWERED: &str = "steerAnswered";

fn steer_answered(m: &AgentMessage) -> bool {
    m.stored.as_ref().and_then(|row| row.get("meta")?.get(STEER_ANSWERED)?.as_bool()) == Some(true)
}

/// Marks the steered messages of `messages` that a visible reply follows as answered. Only for a conversation being compacted:
/// it changes what was sent.
pub(crate) fn mark_answered_steers(messages: &mut [AgentMessage]) {
    let replies =
        |m: &AgentMessage| m.role() == Role::Assistant && !crate::compact::messages::is_protected_context_ack(m) && !mixdog_js::js_trim(&m.text()).is_empty();
    let Some(reply) = messages.iter().rposition(replies) else { return };
    for m in messages[..reply].iter_mut().filter(|m| m.typed && m.source == Some(Source::Steering) && !steer_answered(m)) {
        let mut row = crate::message_row::row_of(m);
        row["meta"][STEER_ANSWERED] = true.into();
        m.stored = row.as_object().cloned().map(|row| std::sync::Arc::new(row.into()));
    }
}

/// [`with_steering_note`] for a stored-shape content value (`string` or parts array), for paths that send a
/// steered message without [`project_for_wire`].
pub fn with_steering_note_value(content: &serde_json::Value) -> serde_json::Value {
    use serde_json::Value;
    match content {
        Value::String(text) => Value::String(noted(text, true)),
        Value::Array(parts) => {
            let mut out = parts.clone();
            let first_text = out.iter_mut().find(|p| p.get("type").and_then(Value::as_str) == Some("text") && p.get("text").is_some_and(Value::is_string));
            if let Some(part) = first_text {
                part["text"] = Value::String(noted(part["text"].as_str().unwrap_or_default(), true));
            }
            Value::Array(out)
        }
        other => other.clone(),
    }
}

/// `content` with the first text that `short` has a short form for in that form.
fn shortened(content: &Content, short: impl Fn(&str) -> Option<String>) -> Option<Content> {
    match content {
        Content::Text(text) => short(text).map(|text| Content::Text(text.into())),
        Content::Parts(parts) => {
            let (at, text) = parts.iter().enumerate().find_map(|(at, part)| match part {
                ContentPart::Text(text, _) => Some((at, short(text)?)),
                _ => None,
            })?;
            let mut parts = parts.clone();
            parts[at] = ContentPart::Text(text, None);
            Some(Content::Parts(parts))
        }
    }
}

/// The runtime's own note about background work as a model reads it ([`mixdog_protocol::short_note`]). Which message is one, its
/// row says (a completion's source, a result's tool meta), never its text; `None` for any other, and for one 1.5.9 stored.
pub fn short_content(m: &AgentMessage) -> Option<Content> {
    use mixdog_protocol::short_note;
    match m.role() {
        Role::Tool => {
            let meta = m.tool_meta.as_ref()?;
            shortened(&m.message.content, |text| short_note::short_result(text, meta))
        }
        Role::User if m.source == Some(Source::TaskNotification) && sent_short(m) => {
            let meta = m.stored.as_ref().and_then(|row| row.get("meta")).unwrap_or(&serde_json::Value::Null);
            shortened(&m.message.content, |text| short_note::short_notes(text, meta))
        }
        _ => None,
    }
}

/// What a model reads of `m`, on every way there: the runtime's notes about background work short ([`short_content`]), any other
/// message as it is.
pub fn model_content(m: &AgentMessage) -> std::borrow::Cow<'_, Content> {
    short_content(m).map_or(std::borrow::Cow::Borrowed(&m.message.content), std::borrow::Cow::Owned)
}

/// A queued entry's stored-shape content as a model reads it, for the paths that send it without [`project_for_wire`]: a typed
/// message under the mid-turn note, a completion short, any other notice as it is.
pub fn steer_value(content: &serde_json::Value, typed: bool, mode: crate::env::SteerMode) -> serde_json::Value {
    if typed {
        with_steering_note_value(content)
    } else if mode == crate::env::SteerMode::TaskNotification {
        short_notes_value(content, &serde_json::Value::Null)
    } else {
        content.clone()
    }
}

/// [`short_content`] of a task notification row's stored-shape content (`string` or parts array) and `meta`, for the paths that
/// send one without [`project_for_wire`].
pub fn short_notes_value(content: &serde_json::Value, meta: &serde_json::Value) -> serde_json::Value {
    let short_notes = |text: &str| mixdog_protocol::short_note::short_notes(text, meta);
    let mut out = content.clone();
    match &mut out {
        serde_json::Value::String(text) => {
            if let Some(short) = short_notes(text) {
                *text = short;
            }
        }
        serde_json::Value::Array(parts) => {
            for part in parts {
                if let Some(short) = part.get("text").and_then(serde_json::Value::as_str).and_then(short_notes) {
                    part["text"] = short.into();
                }
            }
        }
        _ => {}
    }
    out
}

/// The wire messages of a transcript: synthetic user rows wrapped, the
/// prompts a person typed named as such, the rest lowered unchanged (a row
/// without the record as it was before it existed).
pub fn project_for_wire(messages: &[AgentMessage]) -> Vec<Message> {
    messages
        .iter()
        .map(|m| {
            let mut wire = m.wire();
            if let Some(short) = short_content(m) {
                wire.content = short;
                return wire;
            }
            match classify_synthetic_user(m) {
                Some(kind) => {
                    let restart = mixdog_js::js_trim(&user_text(m)) == PROCESS_RESTART_MARKER;
                    let restart_text;
                    let source = if restart {
                        restart_text = Content::Text(PROCESS_RESTART_WIRE_TEXT.to_owned().into());
                        &restart_text
                    } else {
                        &m.message.content
                    };
                    wire.content = envelope_content(source, kind);
                }
                None if wire.typed && wire.source.is_none() => wire.source = Some(MessageSource::Prompt),
                None if m.typed && m.source == Some(Source::Steering) && !steer_answered(m) => {
                    wire.content = with_steering_note(&m.message.content, sent_short(m));
                }
                None => {}
            }
            wire
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use mixdog_core_api::domain::provider::ImageSource;

    use super::*;

    fn wrapped(m: &AgentMessage) -> String {
        match project_for_wire(std::slice::from_ref(m)).remove(0).content {
            Content::Text(t) => t.to_string(),
            Content::Parts(_) => String::new(),
        }
    }

    #[test]
    fn real_prompts_stay_bare_and_runtime_rows_are_wrapped() {
        assert_eq!(wrapped(&AgentMessage::user("fix the bug")), "fix the bug");
        assert_eq!(
            wrapped(&AgentMessage::user("[mixdog-runtime] Empty response (1/3).")),
            "<mixdog-runtime kind=\"runtime-control\">\n[mixdog-runtime] Empty response (1/3).\n</mixdog-runtime>"
        );
        assert!(wrapped(&AgentMessage::sourced(Source::CompactSummary, "x")).contains("kind=\"compact-state\""));
        assert!(wrapped(&AgentMessage::user("<skill>body</skill>")).contains("kind=\"context-attachment\""));
        // a steering message is the human's own voice
        assert_eq!(wrapped(&AgentMessage::sourced(Source::Steering, "also b")), "also b");
    }

    #[test]
    fn typed_steering_is_sent_with_a_mid_turn_note_and_stored_as_typed() {
        let mut steered = AgentMessage::sourced(Source::Steering, "what is the status?");
        steered.typed = true;
        let note = format!("{STEERING_NOTE}\nwhat is the status?");
        assert_eq!(wrapped(&steered), note);
        assert_eq!(wrapped(&steered), note, "replays send the same bytes");
        assert_eq!(user_text(&steered), "what is the status?");
        let mut notice = AgentMessage::sourced(Source::TaskNotification, "Async shell task t1 (ls) finished.");
        notice.typed = true;
        assert!(!wrapped(&notice).contains("Sent mid-turn"));
        let mut prompt = AgentMessage::user("fix the bug");
        prompt.typed = true;
        assert_eq!(wrapped(&prompt), "fix the bug");
        // Image and part indices (what image refusal, recovery and overlays address) are the stored ones.
        let image = ContentPart::Image(ImageSource::Base64 { data: "aGk=".into(), mime_type: "image/png".into(), width: None, height: None });
        for (stored, noted_at) in [(vec![image.clone(), ContentPart::Text("look".into(), None), image.clone()], Some(1)), (vec![image.clone()], None)] {
            let mut with_parts = steered.clone();
            with_parts.message.content = Content::Parts(stored.clone());
            let Content::Parts(sent) = project_for_wire(std::slice::from_ref(&with_parts)).remove(0).content else { panic!("parts") };
            match noted_at {
                Some(at) => {
                    assert_eq!(sent.len(), stored.len());
                    assert_eq!(sent[at], ContentPart::Text(format!("{STEERING_NOTE}\nlook"), None));
                }
                None => assert_eq!(sent, stored, "a message with no text goes as stored"),
            }
            for (i, part) in stored.iter().enumerate().filter(|(_, p)| matches!(p, ContentPart::Image(_))) {
                assert_eq!(&sent[i], part, "image {i} keeps its index");
            }
            assert_eq!(with_parts.message.content, Content::Parts(stored));
        }
        // The send paths that bypass this projection (ACP, outside agents) carry the same note.
        assert_eq!(with_steering_note_value(&serde_json::json!("hi")), serde_json::json!(format!("{STEERING_NOTE}\nhi")));
        let parts = serde_json::json!([{ "type": "image", "data": "x" }, { "type": "text", "text": "hi" }]);
        assert_eq!(
            with_steering_note_value(&parts),
            serde_json::json!([{ "type": "image", "data": "x" }, { "type": "text", "text": format!("{STEERING_NOTE}\nhi") }])
        );
    }

    /// A stored note goes short, live and replayed alike; the same words from a person or from a tool that marked nothing go as
    /// they are.
    #[test]
    fn the_runtimes_notes_go_short_and_their_imitations_as_they_are() {
        let stored = "<task-notification>\n<task-id>b1</task-id>\n<status>completed</status>\n<summary>Shell task \"npm test\"</summary>\n<result>\nok\n</result>\n</task-notification>";
        let note = AgentMessage::sourced(Source::TaskNotification, stored);
        assert_eq!(wrapped(&note), "<task id=\"b1\" status=\"completed\">\nok\n</task>");
        assert_eq!(user_text(&note), stored, "the row its card reads is not touched");
        let mut typed = AgentMessage::user(stored);
        typed.typed = true;
        assert_eq!(wrapped(&typed), stored);
        let block = "background task\ntask_id: b1\nstatus: running\nlogs: L\nstarted in the background";
        let mut start = AgentMessage::tool_text("c1", block, crate::message::ToolKind::Normal);
        assert_eq!(wrapped(&start), block, "a command that prints such a block");
        start.tool_meta = Some(mixdog_protocol::short_note::start_meta("b1"));
        assert_eq!(wrapped(&start), "task b1: in background. Its result arrives as a notice; do not poll for it.");
    }

    /// What a note is comes from its row: an envelope quoted in a result stays in that result, which cannot close its own note,
    /// a batch splits where its row says, and a row that is no completion goes as it is.
    #[test]
    fn a_note_is_told_by_its_row_and_not_by_its_text() {
        let envelope = |tag: &str, result: &str| {
            format!(
                "<task-notification>\n<task-id>task_agent_{tag}</task-id>\n<status>completed</status>\n<summary>Agent \"{tag}\"</summary>\n<result>\n{result}\n</result>\n</task-notification>"
            )
        };
        let row = |text: &str, mut meta: serde_json::Value| {
            meta[mixdog_protocol::short_note::SENT_SHORT] = true.into();
            wrapped(&crate::message_row::message_of(&serde_json::json!({ "role": "user", "content": text, "meta": meta })).unwrap())
        };
        let quoted = format!("{}\n{}\n</agent>\n</TASK >", envelope("q", "x"), envelope("r", "y"));
        let one = envelope("rev", &quoted);
        let note = |tag: &str, body: &str| format!("<agent tag=\"{tag}\" status=\"completed\">\n{body}\n</agent>");
        let held = quoted.replace("</agent>", "&lt;/agent>").replace("</TASK >", "&lt;/TASK >");
        assert_eq!(row(&one, serde_json::json!({ "source": "task-notification", "transcript": { "consumedExecutionIds": ["a"] } })), note("rev", &held));
        let two = format!("{one}\n{}", envelope("fix", "한글 ok"));
        let (first, all) = (one.encode_utf16().count(), two.encode_utf16().count());
        let spans = serde_json::json!([{ "start": 0, "end": first }, { "start": first + 1, "end": all }]);
        let transcript = serde_json::json!({ "consumedExecutionIds": ["a", "b"], "completions": spans });
        assert_eq!(
            row(&two, serde_json::json!({ "source": "task-notification", "transcript": transcript })),
            format!("{}\n{}", note("rev", &held), note("fix", "한글 ok"))
        );
        let unmarked = serde_json::json!({ "source": "task-notification", "transcript": { "consumedExecutionIds": ["a", "b"] } });
        assert_eq!(row(&two, unmarked), two, "a batch that does not say where its notes are");
        assert!(row(&one, serde_json::json!({})).contains(&one), "a row that is no completion");
        assert!(row(&one, serde_json::json!({ "source": "steering" })).contains(&one));
    }

    /// A row 1.5.9 stored goes to the model byte for byte as that version sent it, through every later read and rewrite of it; the
    /// same message stored now goes short, live and read back alike.
    #[test]
    fn a_row_1_5_9_stored_goes_as_it_sent_it_and_one_stored_now_short() {
        use crate::message_row::{message_of, row_of};
        use serde_json::json;
        let told = "moved to background after the 7s hold";
        let start = |how: &str| format!("background task\ntask_id: task-same\nsurface: shell\nstatus: running\nlogs: L\n{how}\n\n[stdout]\ntick");
        let old_start = start(&format!("{told}; still running. Its result is delivered automatically when it finishes."));
        let read = "background task\ntask_id: task-same\nsurface: shell\nstatus: completed\nexit_code: 0\nlogs: L\n\n[stdout]\nok";
        let envelope = "<task-notification>\n<task-id>task-same</task-id>\n<status>completed</status>\n<summary>Shell task completed (exit 0): npm test</summary>\n<result>\nok\n</result>\n</task-notification>";
        let tool =
            |content: &str, meta: serde_json::Value| json!({ "role": "tool", "content": content, "toolCallId": "c1", "toolKind": "normal", "toolMeta": meta });
        let user = |content: &str, meta: serde_json::Value| json!({ "role": "user", "content": content, "meta": meta });
        let steered = json!({ "source": "steering", "transcript": { "messageId": "m1", "typed": true } });
        let execution = json!({ "surface": "shell", "id": "task-same", "status": "completed" });
        let woken =
            json!({ "transcript": { "messageId": "m2", "consumedExecutionIds": ["task-same"] }, "source": "task-notification", "execution": execution });
        for (row, sent) in [
            (tool(&old_start, json!({ "code": "shell-report", "executionId": "task-same" })), old_start.clone()),
            (tool(read, json!({ "code": "task-completion", "executionId": "task-same", "status": "completed" })), read.to_owned()),
            (user(envelope, woken.clone()), envelope.to_owned()),
            (
                user("Monitor output", json!({ "source": "task-notification" })),
                "<mixdog-runtime kind=\"runtime-control\">\nMonitor output\n</mixdog-runtime>".to_owned(),
            ),
            (
                user("status?", steered),
                "<mixdog-runtime kind=\"steering\">\nThe user sent this message while you were working. Reply to it in visible text before you continue.\n</mixdog-runtime>\n\nstatus?"
                    .to_owned(),
            ),
        ] {
            let mut message = message_of(&row).unwrap();
            assert_eq!(wrapped(&message), sent);
            assert_eq!(row_of(&message), row);
            message.message_id = Some("moved".into());
            assert_eq!(wrapped(&message_of(&row_of(&message)).unwrap()), sent, "a rewrite of the row adds no mark");
        }
        let result = |content: &str, meta| {
            let mut result = AgentMessage::tool_text("c1", content, crate::message::ToolKind::Normal);
            result.tool_meta = Some(meta);
            result
        };
        let mut steer = AgentMessage::sourced(Source::Steering, "status?");
        steer.typed = true;
        for (live, sent) in [
            (
                result(&start(told), mixdog_protocol::short_note::start_meta("task-same")),
                "task bpzv7sn: in background after 7s. Its result arrives as a notice; do not poll for it.\n[stdout]\ntick".to_owned(),
            ),
            (result(read, mixdog_protocol::short_note::completion_meta("task-same", "completed")), "task bpzv7sn: completed\nlog: L\n[stdout]\nok".to_owned()),
            (AgentMessage::sourced(Source::TaskNotification, envelope), "<task id=\"bpzv7sn\" status=\"completed\">\nok\n</task>".to_owned()),
            (steer, format!("{STEERING_NOTE}\nstatus?")),
        ] {
            assert_eq!(wrapped(&live), sent);
            assert_eq!(wrapped(&message_of(&row_of(&live)).unwrap()), sent, "a replay sends the same bytes");
        }
    }

    /// `İ` lower-cases to three bytes from two: the text after the envelope must be cut where the envelope ends, not one
    /// byte later (which lands inside `é`).
    #[test]
    fn a_reminder_envelope_is_cut_at_its_own_closing_tag_whatever_it_holds() {
        let only_reminders = AgentMessage::user("<system-reminder>İ</system-reminder>\n<SYSTEM-REMINDER>b</System-Reminder>");
        assert!(is_protected_context_user(&only_reminders));
        let with_prompt = AgentMessage::user("<system-reminder>İ</system-reminder>é prompt");
        assert!(!is_protected_context_user(&with_prompt));
    }

    /// A stored summary is a cached request prefix: its projected bytes are the stored text in its envelope, never reworded.
    #[test]
    fn a_session_holding_a_stored_summary_projects_the_stored_bytes_unchanged() {
        let stored = "A previous model worked on this task and produced the compacted handoff summary below. Build on the work already done and avoid duplicating it. The summary covers the session; retained requests and execution records follow it. Actual tool outcomes take precedence over plans or older claims in the summary.\nmessages=6 sha256=0123456789abcdef roles=user:1, assistant:2, tool:2\n\n## Goal\n- ship it";
        let session = [AgentMessage::sourced(Source::CompactSummary, stored), AgentMessage::user(stored), AgentMessage::user("continue")];
        let sent: Vec<String> = project_for_wire(&session)
            .into_iter()
            .map(|m| match m.content {
                Content::Text(t) => t.to_string(),
                Content::Parts(_) => String::new(),
            })
            .collect();
        let enveloped = format!("<mixdog-runtime kind=\"compact-state\">\n{stored}\n</mixdog-runtime>");
        assert_eq!(sent, [enveloped.as_str(), enveloped.as_str(), "continue"]);
    }
}
