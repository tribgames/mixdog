//! The conversation compaction measures and summarizes. Measured, it is the messages a summary would replace, at
//! their full size; summarized, it is user and assistant text (the memory-ingest projection) plus bounded runtime
//! conversation rows and one record per tool call.

use std::borrow::Cow;
use std::collections::HashMap;

use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::ContentPart;
use mixdog_core_api::domain::provider::MISSING_TOOL_RESULT;
use mixdog_core_api::domain::provider::Role;
use mixdog_core_api::domain::provider::ToolCall;
use mixdog_js::js_trim;
use mixdog_js::utf16_len;
use sha2::Digest;
use sha2::Sha256;

use super::estimate::MessageMeter;
use super::fresh::FreshContext;
use super::fresh::split_fresh_source;
use super::ingest::IngestView;
use super::ingest::should_exclude_ingest_message;
use super::messages::is_compact_conversation_row;
use super::messages::latest_actual_user_instruction_index;
use super::messages::pending_task_notification_indexes;
use super::redact::redact_arguments;
use super::redact::redact_raw_secret_string;
use super::sizes::QUOTE_MAX_CHARS;
use super::summary::COMPACTION_SYSTEM_PROMPT;
use super::summary::build_compaction_prompt_with_budget;
use super::text_utils::content_text;
use crate::message::AgentMessage;
use crate::message::Source;
use crate::message::ToolKind;
use crate::project::strip_runtime_user_context;

mod batch_read;
mod old_result;

use batch_read::parse_batch_read_header;
use batch_read::trim_batch_read_body;
use batch_read::trim_search_body;
use old_result::REPORT_HEAD_CHARS;
use old_result::REPORT_MAX_CHARS;
use old_result::REPORT_TAIL_CHARS;
pub use old_result::SUMMARY_OLD_RESULT_MAX_CHARS;
use old_result::cut_old_result;
use old_result::quote_result;
use old_result::reads_files;

/// What the summary reads of runtime conversation rows, but for an agent's report.
const SUMMARY_RUNTIME_ROW_CHARS: usize = 4_000;
/// Isolated summary projection limits for the active request, which every first batch carries whole (UTF-16 units).
const SUMMARY_TEXT_MAX_CHARS: usize = 6_000;
const SUMMARY_TEXT_HEAD_CHARS: usize = 4_000;
const SUMMARY_TEXT_TAIL_CHARS: usize = 1_500;
/// Isolated summary projection limits for tool arguments and tool results (UTF-16 units).
/// The limit is the size above which a result is offloaded from the conversation; under it the summarizer reads a result
/// as the agent read it, unless it is an old one ([`trim_summary_history`]).
pub const SUMMARY_TOOL_MAX_CHARS: usize = crate::offload::DEFAULT_THRESHOLD;
pub const SUMMARY_TOOL_HEAD_CHARS: usize = 34_000;
pub const SUMMARY_TOOL_TAIL_CHARS: usize = 14_000;
/// Per-result UTF-16 budget for the more recent successful `read`/`grep` bodies of a history that does not fit its route
/// ([`trim_summary_history`]).
pub const SUMMARY_TRIMMED_READ_SEARCH_MAX_CHARS: usize = 8_000;
const SUMMARY_TRIMMED_READ_SEARCH_HEAD_CHARS: usize = 5_000;
const SUMMARY_TRIMMED_READ_SEARCH_TAIL_CHARS: usize = 2_500;
/// Assistant tool-call groups at the end of the history that every isolated summary reads whole while its window has room:
/// the steps the work stands in, which the rebuild may have no room to keep verbatim. Older results have been answered.
const SUMMARY_WHOLE_RECENT_TOOL_GROUPS: usize = 5;
/// Of those, the newest stay whole even in a history no route's window holds.
const SUMMARY_PROTECTED_RECENT_TOOL_GROUPS: usize = 2;

/// The first text of a content (a string, or the first text part).
fn first_text(content: &Content) -> String {
    match content {
        Content::Text(text) => text.to_string(),
        Content::Parts(parts) => parts
            .iter()
            .find_map(|p| match p {
                ContentPart::Text(t, _) => Some(t.clone()),
                _ => None,
            })
            .unwrap_or_default(),
    }
}

fn should_exclude(m: &AgentMessage) -> bool {
    let text = first_text(&m.message.content);
    let meta_source = match m.source {
        Some(Source::TaskNotification) => "task-notification",
        Some(Source::CompactSummary) => "compact-summary",
        Some(Source::ActiveTurnContinuation) => "compact-active-turn-continuation",
        Some(Source::CompactExecutionRecovery) => "compact-execution-recovery",
        Some(Source::CompactFileRestore) => "compact-file-restore",
        _ => "",
    };
    should_exclude_ingest_message(&IngestView {
        role: m.role(),
        first_text: &text,
        meta_source,
        skill_body: m.source == Some(Source::Skill),
        has_tool_calls: !m.tool_calls().is_empty(),
    })
}

fn ingest_role(role: Role) -> Option<Role> {
    matches!(role, Role::User | Role::Assistant).then_some(role)
}

/// A cut at `end` that would split a surrogate pair moves back one unit.
pub(super) fn code_point_end(units: &[u16], end: usize) -> usize {
    if end > 0 && end < units.len() && (0xd800..=0xdbff).contains(&units[end - 1]) { end - 1 } else { end }
}

/// A tail start at `start` that would split a surrogate pair moves forward one unit.
fn code_point_start(units: &[u16], start: usize) -> usize {
    if start > 0 && start < units.len() && (0xdc00..=0xdfff).contains(&units[start]) { start + 1 } else { start }
}

fn bounded(text: &str, limit: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= limit {
        return text.to_owned();
    }
    let end = code_point_end(&units, limit);
    format!("{}… [{} more chars]", String::from_utf16_lossy(&units[..end]), units.len() - end)
}

/// Keeps `text` whole through `max_units` UTF-16 units; above that keeps up to
/// `head_units` from the start and `tail_units` from the end without splitting
/// a surrogate pair, separated by an omission marker reporting the exact
/// omitted UTF-16 unit count. A cut inside a row's `<n>\t` prefix shows no part of the number: a head ending there
/// ends before that row, a tail starting there starts after its tab. Any other cut stays where it falls, so a
/// redacted span ending a cut line is kept. A text cut before keeps its count: a marker in what is left out now is
/// counted as the units it stood for, not as its own.
pub(super) fn head_tail_bounded(text: &str, max_units: usize, head_units: usize, tail_units: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= max_units {
        return text.to_owned();
    }
    let (head_end, tail_start) = split_points(&units, head_units, tail_units);
    let dropped = String::from_utf16_lossy(&units[head_end..tail_start]);
    let omitted = tail_start.saturating_sub(head_end) + omitted_before(&dropped);
    format!("{}\n… [{omitted} chars omitted]\n{}", String::from_utf16_lossy(&units[..head_end]), String::from_utf16_lossy(&units[tail_start..]))
}

/// Where the head kept of `units` ends and the tail starts, by the rules of [`head_tail_bounded`].
fn split_points(units: &[u16], head_units: usize, tail_units: usize) -> (usize, usize) {
    const NEWLINE: u16 = b'\n' as u16;
    const TAB: u16 = b'\t' as u16;
    let digit = |unit: &u16| (u16::from(b'0')..=u16::from(b'9')).contains(unit);
    // The start of the row whose `<n>\t` prefix a cut at `at` falls inside, and the end of that prefix.
    let inside_prefix = |at: usize| {
        let row = units[..at].iter().rposition(|unit| *unit == NEWLINE).map_or(0, |line_break| line_break + 1);
        let digits = units[row..].iter().take_while(|unit| digit(unit)).count();
        (row < at && at <= row + digits && units.get(row + digits) == Some(&TAB)).then_some((row, row + digits + 1))
    };
    let head_end = code_point_end(units, head_units.min(units.len()));
    let head_end = inside_prefix(head_end).map_or(head_end, |(row, _)| row.saturating_sub(1));
    let tail_start = code_point_start(units, units.len().saturating_sub(tail_units).max(head_end));
    let tail_start = inside_prefix(tail_start).map_or(tail_start, |(_, after_tab)| after_tab);
    (head_end, tail_start)
}

/// What the omission markers whole inside `dropped` stood for, less their own length.
fn omitted_before(dropped: &str) -> usize {
    const OPEN: &str = "\n… [";
    const OMITTED: &str = " chars omitted";
    const CLOSE: &str = "]\n";
    let mut extra = 0usize;
    let mut rest = dropped;
    while let Some(start) = rest.find(OPEN) {
        let after = &rest[start + OPEN.len()..];
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        // The mark may name where the whole is.
        let close = after[digits..].starts_with(OMITTED).then(|| after[digits..].find(CLOSE)).flatten();
        match (after[..digits].parse::<usize>(), close) {
            (Ok(count), Some(close)) => {
                let marker = OPEN.len() + digits + close + CLOSE.len();
                extra += count.saturating_sub(utf16_len(&rest[start..start + marker]));
                rest = &rest[start + marker - 1..];
            }
            _ => rest = after,
        }
    }
    extra
}

fn arguments_text(arguments: &serde_json::Value) -> String {
    match arguments {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Null => "{}".to_owned(),
        other => mixdog_js::json_stringify(other),
    }
}

fn serialized_tool_args(arguments: &serde_json::Value) -> String {
    let redacted = redact_arguments(arguments);
    arguments_text(redacted.as_ref().unwrap_or(arguments))
}

fn tool_call_label(call: &ToolCall) -> String {
    if call.id.is_empty() { call.name.clone() } else { format!("{} id={}", call.name, call.id) }
}

fn sha256_bytes(text: &str) -> [u8; 32] {
    Sha256::digest(text.as_bytes()).into()
}

/// What a result's text is, which decides how it is cut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BodyKind {
    /// The files of a successful batch `read`.
    BatchRead,
    /// Any other successful read or search.
    Search,
    /// What a command, an edit or any other tool answered, and every failed call.
    Output {
        /// It is of a command that prints what files hold, whose code speaks of errors without failing.
        reads_files: bool,
    },
    /// What an agent or an explorer answered.
    Report,
}

struct ProjectedToolRecord {
    text: String,
    /// `(body_offset, prefix_sha256, kind)` of a result that may be cut.
    trimmable: Option<(usize, [u8; 32], BodyKind)>,
}

fn is_error_or_absent_result_body(body: &str) -> bool {
    let trimmed_start = body.trim_start();
    trimmed_start.starts_with("Error:")
        || trimmed_start.starts_with("Error [code")
        || trimmed_start.starts_with("[error")
        || trimmed_start.starts_with("[path absent]")
}

fn project_tool_call_record(call: &ToolCall, result: Option<&AgentMessage>) -> ProjectedToolRecord {
    let label = tool_call_label(call);
    let args = head_tail_bounded(&serialized_tool_args(&call.arguments), SUMMARY_TOOL_MAX_CHARS, SUMMARY_TOOL_HEAD_CHARS, SUMMARY_TOOL_TAIL_CHARS);
    let (status, body, kind) = project_tool_result(call, result);
    let prefix = format!("[tool call: {label}]\narguments:\n{args}\n[tool result{status}: {label}]\n");
    let body_offset = prefix.len();
    let trimmable = kind.map(|kind| (body_offset, sha256_bytes(&prefix), kind));
    let text = format!("{prefix}{body}");
    ProjectedToolRecord { text, trimmable }
}

/// A call's result as the summary reads it: `(status, body, what it may be cut as)`. What the user answered is never cut.
fn project_tool_result(call: &ToolCall, result: Option<&AgentMessage>) -> (&'static str, String, Option<BodyKind>) {
    let Some(r) = result else {
        return (" (missing)", "(no result)".to_owned(), None);
    };
    let raw = content_text(&crate::project::model_content(r));
    if js_trim(&raw) == MISSING_TOOL_RESULT {
        return (" (missing)", "(no result)".to_owned(), None);
    }
    let failed = r.tool_kind == Some(ToolKind::Error) || r.message.is_error;
    let status = if failed { " (failed)" } else { "" };
    let redacted = redact_raw_secret_string(&raw);
    if js_trim(&redacted).is_empty() {
        return (if failed { " (failed)" } else { " (empty)" }, "(empty result)".to_owned(), None);
    }
    let (name, arguments) = crate::limits::unwrap_tool_call(&call.name, &call.arguments);
    if asks_user(call) {
        return (status, redacted, None);
    }
    let shown = head_tail_bounded(&redacted, SUMMARY_TOOL_MAX_CHARS, SUMMARY_TOOL_HEAD_CHARS, SUMMARY_TOOL_TAIL_CHARS);
    let searched = !failed && matches!(name, "read" | "grep" | "code_graph" | "glob" | "find" | "list") && !is_error_or_absent_result_body(&shown);
    let first_line = shown.split('\n').next().unwrap_or_default();
    let batch = name == "read"
        && (arguments.get("file_path").is_some_and(serde_json::Value::is_array)
            || matches!(r.message.content, Content::Parts(_))
            || parse_batch_read_header(first_line).is_some());
    let kind = if searched {
        if batch { BodyKind::BatchRead } else { BodyKind::Search }
    } else if matches!(name, "agent" | "explore") {
        BodyKind::Report
    } else {
        let command = arguments.get("command").and_then(serde_json::Value::as_str);
        BodyKind::Output { reads_files: name == "shell" && command.is_some_and(reads_files) }
    };
    (status, shown, Some(kind))
}

/// Whether `call` asks the user, whose answer is their own words.
pub(super) fn asks_user(call: &ToolCall) -> bool {
    matches!(crate::limits::unwrap_tool_call(&call.name, &call.arguments).0, "ask_user" | "handoff_user")
}

/// How a step a compaction quotes shows one of its results.
pub(super) enum Quoted {
    Whole,
    Cut(String),
    /// Nothing but the content of files, which are there to read as they now are.
    FileContent,
}

pub(super) fn quoted_result(call: &ToolCall, result: &AgentMessage) -> Quoted {
    let text_only = match &result.message.content {
        Content::Text(_) => true,
        Content::Parts(parts) => parts.iter().all(|part| matches!(part, ContentPart::Text(..))),
    };
    let (_, body, kind) = project_tool_result(call, Some(result));
    let Some(kind) = kind.filter(|_| text_only) else { return Quoted::Whole };
    let reads = crate::limits::unwrap_tool_call(&call.name, &call.arguments).0 == "read";
    if reads && matches!(kind, BodyKind::BatchRead | BodyKind::Search) {
        return Quoted::FileContent;
    }
    quote_result(&body, kind).map_or(Quoted::Whole, Quoted::Cut)
}

/// A call's arguments in at most about `QUOTE_MAX_CHARS`, in the shape they had, each long text in them cut to its start and
/// end; `None` where they are no longer than that.
pub(super) fn quoted_arguments(arguments: &serde_json::Value) -> Option<serde_json::Value> {
    fn cut(value: &serde_json::Value, max: usize) -> serde_json::Value {
        match value {
            serde_json::Value::String(text) => serde_json::Value::String(head_tail_bounded(text, max, max * 3 / 5, max * 7 / 20)),
            serde_json::Value::Array(items) => serde_json::Value::Array(items.iter().map(|item| cut(item, max)).collect()),
            serde_json::Value::Object(fields) => serde_json::Value::Object(fields.iter().map(|(name, value)| (name.clone(), cut(value, max))).collect()),
            other => other.clone(),
        }
    }
    if utf16_len(&arguments_text(arguments)) <= QUOTE_MAX_CHARS {
        return None;
    }
    let object = match arguments {
        serde_json::Value::String(text) => serde_json::from_str::<serde_json::Value>(text).ok().filter(serde_json::Value::is_object)?,
        other => other.clone(),
    };
    // Many texts share the room one would have.
    let mut max = QUOTE_MAX_CHARS;
    let mut shorter = cut(&object, max);
    while max > 200 && utf16_len(&arguments_text(&shorter)) > QUOTE_MAX_CHARS {
        max /= 2;
        shorter = cut(&object, max);
    }
    (arguments_text(&shorter).len() < arguments_text(arguments).len()).then_some(shorter)
}

/// One older tool record projected from a real tool call, carrying its exact result-body offset, prefix digest, and kind so
/// trimming never relies on parsing assistant prose or slices a misaligned record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TrimmableRecord {
    pub(crate) head_index: usize,
    pub(crate) body_offset: usize,
    pub(crate) prefix_sha256: [u8; 32],
    pub(crate) kind: BodyKind,
    /// Before the newest [`SUMMARY_WHOLE_RECENT_TOOL_GROUPS`] groups.
    pub(crate) old: bool,
}

/// Provenance-backed list of older tool records eligible for trimming
/// (already excluding the newest protected assistant tool-call groups).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SummaryTrimPlan {
    pub(crate) expected_len: usize,
    pub(crate) rows_offset: usize,
    pub(crate) candidates: Vec<TrimmableRecord>,
}

impl SummaryTrimPlan {
    /// Remaps `SummaryInput.messages` indices into `source.live` indices reported by `split_fresh_source`.
    /// Returns `None` (fail-closed) when lengths or surviving indices do not match.
    pub(crate) fn remap_for_live(&self, input_len: usize, live_input_indices: Option<&[usize]>) -> Option<Self> {
        let live_indices = live_input_indices?;
        if input_len != self.expected_len {
            return None;
        }
        let mut input_to_live = vec![None; input_len];
        for (live_idx, &orig_idx) in live_indices.iter().enumerate() {
            if orig_idx >= input_len {
                return None;
            }
            input_to_live[orig_idx] = Some(live_idx);
        }
        let candidates = self
            .candidates
            .iter()
            .filter_map(|candidate| {
                let input_idx = self.rows_offset.checked_add(candidate.head_index)?;
                let live_idx = (*input_to_live.get(input_idx)?)?;
                Some(TrimmableRecord { head_index: live_idx, ..*candidate })
            })
            .collect();
        Some(Self { expected_len: live_indices.len(), rows_offset: 0, candidates })
    }
}

fn single_record(role: Role, text: String) -> AgentMessage {
    if role == Role::User { AgentMessage::user(text) } else { AgentMessage::assistant(text, Vec::new()) }
}

fn conversation_rows_with_trim_plan(messages: &[AgentMessage]) -> (Vec<AgentMessage>, SummaryTrimPlan) {
    let results: HashMap<&str, &AgentMessage> = messages.iter().filter(|m| m.role() == Role::Tool).filter_map(|m| m.tool_call_id().map(|id| (id, m))).collect();
    let mut out = Vec::new();
    let mut staged: Vec<(usize, TrimmableRecord)> = Vec::new();
    let mut tool_group_count = 0usize;
    for m in messages {
        let content = js_trim(&content_text(&crate::project::model_content(m))).to_owned();
        if is_compact_conversation_row(m) {
            // A notification can carry a background command's output: the
            // summary reads it redacted like a tool outcome.
            let text = redact_raw_secret_string(&content);
            let text = if text.starts_with("<agent ") {
                head_tail_bounded(&text, REPORT_MAX_CHARS, REPORT_HEAD_CHARS, REPORT_TAIL_CHARS)
            } else {
                bounded(&text, SUMMARY_RUNTIME_ROW_CHARS)
            };
            if !text.is_empty() {
                let mut record = single_record(Role::User, text);
                record.source = m.source;
                out.push(record);
            }
            continue;
        }
        if let Some(role) = ingest_role(m.role())
            && !content.is_empty()
            && !should_exclude(m)
        {
            let mut record = single_record(role, content);
            record.source = m.source;
            record.typed = m.typed;
            out.push(record);
        }
        if m.role() == Role::Assistant && !m.tool_calls().is_empty() {
            let group_idx = tool_group_count;
            tool_group_count += 1;
            for call in m.tool_calls() {
                let head_index = out.len();
                let projected = project_tool_call_record(call, results.get(call.id.as_str()).copied());
                if let Some((body_offset, prefix_sha256, kind)) = projected.trimmable {
                    staged.push((group_idx, TrimmableRecord { head_index, body_offset, prefix_sha256, kind, old: false }));
                }
                out.push(single_record(Role::Assistant, projected.text));
            }
        }
    }
    let protected_from_group = tool_group_count.saturating_sub(SUMMARY_PROTECTED_RECENT_TOOL_GROUPS);
    let whole_from_group = tool_group_count.saturating_sub(SUMMARY_WHOLE_RECENT_TOOL_GROUPS);
    let candidates = staged
        .into_iter()
        .filter(|(group_idx, _)| *group_idx < protected_from_group)
        .map(|(group_idx, record)| TrimmableRecord { old: group_idx < whole_from_group, ..record })
        .collect();
    let expected_len = out.len();
    (out, SummaryTrimPlan { expected_len, rows_offset: 0, candidates })
}

/// What the isolated summary writer reads: the previous summary (if any) plus
/// chronological conversation records, and the active user request as
/// orientation for the first batch.
pub struct SummaryInput {
    pub messages: Vec<AgentMessage>,
    pub active_request: Option<String>,
    /// Provenance metadata for trimming older tool records.
    pub(crate) trim_plan: Option<SummaryTrimPlan>,
}

/// The input the isolated summary writer reads from `messages`, plus the
/// active user request as orientation (kept verbatim in the successor's
/// conversation without being replaced or duplicated).
pub async fn conversation_summary_input(ctx: &FreshContext<'_>, messages: &[AgentMessage]) -> Result<SummaryInput, crate::env::CompactError> {
    let source = split_fresh_source(ctx, messages).await;
    let latest_user = latest_actual_user_instruction_index(&source.live);
    let active_request = match latest_user {
        Some(index) => {
            let stripped = strip_runtime_user_context(&source.live[index]);
            let mut resolved = super::text_utils::with_referenced_text(ctx.attachments, vec![stripped]).await?;
            let text = redact_raw_secret_string(&content_text(&resolved.remove(0).message.content));
            (!js_trim(&text).is_empty()).then(|| head_tail_bounded(&text, SUMMARY_TEXT_MAX_CHARS, SUMMARY_TEXT_HEAD_CHARS, SUMMARY_TEXT_TAIL_CHARS))
        }
        None => None,
    };
    let rest = without_turn_input(ctx, &source.live, latest_user).await?;
    let mut out: Vec<AgentMessage> = source.previous_summary.into_iter().collect();
    let rows_offset = out.len();
    let (rows, mut trim_plan) = conversation_rows_with_trim_plan(&rest);
    out.extend(rows);
    trim_plan.rows_offset = rows_offset;
    trim_plan.expected_len = out.len();
    Ok(SummaryInput { messages: out, active_request, trim_plan: Some(trim_plan) })
}

/// What of a conversation a summary can stand in for: everything but the turn input (the latest request and unanswered
/// notifications) and the rows a rebuild writes itself.
pub(super) struct Replaceable {
    /// Tokens of the previous summary.
    pub summary: u64,
    /// Tokens of the messages since, tool results and reasoning at their full size, stored text attachments as their text.
    pub conversation: u64,
    /// Whether [`conversation_summary_input`] finds anything in it to write a summary from.
    pub readable: bool,
}

/// A transient store error is the error.
pub(super) async fn replaceable(ctx: &FreshContext<'_>, messages: &[AgentMessage]) -> Result<Replaceable, crate::env::CompactError> {
    let source = split_fresh_source(ctx, messages).await;
    let mut rest = without_turn_input(ctx, &source.live, latest_actual_user_instruction_index(&source.live)).await?;
    rest.retain(|m| is_compact_conversation_row(m) || !should_exclude(m));
    let says = |m: &AgentMessage| m.role() != Role::Tool && (!m.tool_calls().is_empty() || !js_trim(&content_text(&m.message.content)).is_empty());
    let meter = ctx.tail.meter;
    Ok(Replaceable {
        summary: source.previous_summary.as_ref().map_or(0, |m| meter.compact_message(m)),
        conversation: meter.compact_messages(&rest),
        readable: source.previous_summary.is_some() || rest.iter().any(says),
    })
}

/// `live` less the turn input (the request at `latest_user` and unanswered notifications), its stored text read.
async fn without_turn_input(ctx: &FreshContext<'_>, live: &[AgentMessage], latest_user: Option<usize>) -> Result<Vec<AgentMessage>, crate::env::CompactError> {
    let mut turn_input: Vec<usize> = pending_task_notification_indexes(live);
    turn_input.extend(latest_user);
    let rest: Vec<AgentMessage> = live.iter().enumerate().filter(|(i, _)| !turn_input.contains(i)).map(|(_, m)| m.clone()).collect();
    super::text_utils::with_referenced_text(ctx.attachments, rest).await
}

/// Outcome of progressive summary-input trimming over `head`.
pub(crate) struct TrimmedSummaryHistory<'a> {
    pub messages: Cow<'a, [AgentMessage]>,
    pub trimmed_records: usize,
    pub before_tokens: u64,
    pub after_tokens: u64,
}

fn measure_compaction_prompt_tokens(
    meter: &MessageMeter<'_>,
    head: &[AgentMessage],
    previous: Option<&str>,
    active_request: Option<&str>,
    output_budget_tokens: Option<u64>,
) -> u64 {
    let prompt = build_compaction_prompt_with_budget(head, previous, active_request, output_budget_tokens);
    let mut sys = AgentMessage::user(COMPACTION_SYSTEM_PROMPT);
    sys.message.role = Role::System;
    meter.messages(&[sys, AgentMessage::user(prompt)])
}

fn trim_candidate_record(text: &str, candidate: TrimmableRecord) -> Option<String> {
    if candidate.body_offset > text.len() || !text.is_char_boundary(candidate.body_offset) {
        return None;
    }
    let (prefix, body) = text.split_at(candidate.body_offset);
    if sha256_bytes(prefix) != candidate.prefix_sha256 {
        return None;
    }
    let trimmed_body = if candidate.old {
        cut_old_result(body, candidate.kind)?
    } else if utf16_len(body) <= SUMMARY_TRIMMED_READ_SEARCH_MAX_CHARS {
        return None;
    } else if candidate.kind == BodyKind::BatchRead {
        // Known batch read (plain text or rich): use verified batch trimming or keep verbatim—never fall through to single-read slicing.
        trim_batch_read_body(body, SUMMARY_TRIMMED_READ_SEARCH_MAX_CHARS)?
    } else {
        trim_search_body(body, SUMMARY_TRIMMED_READ_SEARCH_MAX_CHARS, SUMMARY_TRIMMED_READ_SEARCH_HEAD_CHARS, SUMMARY_TRIMMED_READ_SEARCH_TAIL_CHARS)?
    };
    Some(format!("{prefix}{trimmed_body}"))
}

/// Trims what an isolated summary, which reads no cache, can do without: every [`TrimmableRecord::old`] result to its start,
/// its end and the lines between them that report a failure, then, where the complete prompt still exceeds `target_tokens`,
/// the more recent successful `read`/`grep` bodies oldest first until it fits. Never touches the newest protected tool
/// groups, tool arguments, the user's answers, missing/empty results, user/assistant prose, or the previous summary.
pub(crate) fn trim_summary_history<'a>(
    meter: &MessageMeter<'_>,
    head: &'a [AgentMessage],
    previous: Option<&str>,
    active_request: Option<&str>,
    target_tokens: Option<u64>,
    output_budget_tokens: Option<u64>,
    trim_plan: Option<&SummaryTrimPlan>,
) -> TrimmedSummaryHistory<'a> {
    let untrimmed = |tokens| TrimmedSummaryHistory { messages: Cow::Borrowed(head), trimmed_records: 0, before_tokens: tokens, after_tokens: tokens };
    let Some(plan) = trim_plan.filter(|plan| plan.rows_offset == 0 && head.len() == plan.expected_len) else {
        return untrimmed(0);
    };
    let candidates = || {
        plan.candidates
            .iter()
            .filter(|candidate| candidate.old || (target_tokens.is_some() && matches!(candidate.kind, BodyKind::BatchRead | BodyKind::Search)))
    };
    if candidates().next().is_none() {
        return untrimmed(0);
    }

    let before_tokens = measure_compaction_prompt_tokens(meter, head, previous, active_request, output_budget_tokens);
    let mut working: Option<Vec<AgentMessage>> = None;
    let mut trimmed_records = 0usize;
    let mut estimated_tokens = before_tokens;
    // Whether `estimated_tokens` is a measure of the prompt as it stands.
    let mut measured = true;

    for &candidate in candidates() {
        let current = working.as_deref().unwrap_or(head);
        if !candidate.old
            && let Some(target) = target_tokens
            && estimated_tokens <= target
        {
            if !measured {
                estimated_tokens = measure_compaction_prompt_tokens(meter, current, previous, active_request, output_budget_tokens);
                measured = true;
            }
            if estimated_tokens <= target {
                break;
            }
        }
        let idx = candidate.head_index;
        if idx >= current.len() || current[idx].role() != Role::Assistant {
            continue;
        }
        let raw = content_text(&current[idx].message.content);
        let Some(trimmed_text) = trim_candidate_record(&raw, candidate) else {
            continue;
        };
        let mut replacement = current[idx].clone();
        replacement.message.content = Content::Text(trimmed_text.into());
        let saved = meter.message(&current[idx]).saturating_sub(meter.message(&replacement));
        working.get_or_insert_with(|| head.to_vec())[idx] = replacement;
        trimmed_records += 1;
        estimated_tokens = estimated_tokens.saturating_sub(saved);
        measured = false;
    }

    match working {
        Some(messages) => {
            let after_tokens =
                if measured { estimated_tokens } else { measure_compaction_prompt_tokens(meter, &messages, previous, active_request, output_budget_tokens) };
            TrimmedSummaryHistory { messages: Cow::Owned(messages), trimmed_records, before_tokens, after_tokens }
        }
        None => untrimmed(before_tokens),
    }
}

#[cfg(test)]
mod tests {
    use mixdog_core_api::domain::provider::ContentPart;
    use mixdog_protocol::ProviderId;

    use super::*;
    use crate::compact::estimate::MediaMeter;
    use crate::compact::estimate::PartMeter;

    struct NoMedia;
    impl MediaMeter for NoMedia {
        fn part(&self, _: &ContentPart) -> PartMeter {
            PartMeter { text: String::new(), tokens: 0 }
        }
    }

    fn call(id: &str, name: &str, args: serde_json::Value) -> ToolCall {
        ToolCall { id: id.into(), name: name.into(), arguments: args, native_type: None }
    }

    fn push_tool(messages: &mut Vec<AgentMessage>, name: &str, id: &str, args: serde_json::Value, body: &str, failed: bool) {
        messages.push(AgentMessage::assistant(String::new(), vec![call(id, name, args)]));
        messages.push(AgentMessage::tool_text(id, body, if failed { ToolKind::Error } else { ToolKind::Normal }));
    }

    fn text_of(m: &AgentMessage) -> String {
        content_text(&m.message.content)
    }

    /// The summary writer reads the runtime's notes as the model it writes for did.
    #[test]
    fn a_summary_reads_the_short_notes() {
        let mut start =
            AgentMessage::tool_text("c1", "agent task: t9\nstatus: running\ntype: spawn\ntarget: rev sess_1\nnotification: on completion", ToolKind::Normal);
        start.tool_meta = Some(serde_json::json!({ "code": "agent-view" }));
        let note = "<task-notification>\n<task-id>task_agent_1</task-id>\n<status>completed</status>\n<summary>Agent \"rev\"</summary>\n<result>\nDone.\n</result>\n</task-notification>";
        let messages = [
            AgentMessage::assistant(String::new(), vec![call("c1", "agent", serde_json::json!({}))]),
            start,
            AgentMessage::sourced(Source::TaskNotification, note),
        ];
        let rows: Vec<String> = conversation_rows_with_trim_plan(&messages).0.iter().map(text_of).collect();
        assert!(rows[0].ends_with("\nagent rev: started"), "{rows:?}");
        assert_eq!(rows[1], "<agent tag=\"rev\" status=\"completed\">\nDone.\n</agent>");
    }

    /// Defect caught: a summary input under its target must never trim large verbatim tool results.
    #[test]
    fn small_summary_input_below_target_is_never_trimmed() {
        let owner = ProviderId::from("anthropic");
        let meter = MessageMeter { media: &NoMedia, replay_owner: &owner };
        let body = "alpha beta gamma delta\n".repeat(1_500);
        let mut raw = Vec::new();
        push_tool(&mut raw, "read", "r1", serde_json::json!({ "file_path": "a.rs" }), &body, false);
        push_tool(&mut raw, "read", "r2", serde_json::json!({ "file_path": "b.rs" }), "small", false);
        push_tool(&mut raw, "read", "r3", serde_json::json!({ "file_path": "c.rs" }), "small", false);
        let (head, plan) = conversation_rows_with_trim_plan(&raw);
        let out = trim_summary_history(&meter, &head, None, None, Some(64_000), None, Some(&plan));
        assert_eq!(out.trimmed_records, 0);
        assert!(matches!(out.messages, Cow::Borrowed(_)));
        assert_eq!(text_of(&out.messages[0]), text_of(&head[0]));
    }

    /// Defect caught: a body cut twice reported only the second cut, so 200,000 characters read as some hundreds omitted.
    #[test]
    fn a_text_cut_twice_reports_everything_left_out_of_the_original() {
        let original = "a".repeat(200_000);
        let once = head_tail_bounded(&original, 1_000, 300, 200);
        let twice = head_tail_bounded(&once, 100, 30, 20);
        assert_eq!(twice, format!("{}\n… [199950 chars omitted]\n{}", "a".repeat(30), "a".repeat(20)));
    }

    /// Defect caught: a cut inside a kept `<n>\t` row showed a false line number (`123\ttext` kept as `23\ttext`).
    #[test]
    fn a_cut_numbered_text_shows_no_partial_row_number() {
        let text = (100..200).map(|n| format!("{n}\trow text")).collect::<Vec<_>>().join("\n");
        let tail = "row text\n199\trow text";
        let cut = head_tail_bounded(&text, 100, 14, 24);
        assert_eq!(cut, format!("100\trow text\n… [{} chars omitted]\n{tail}", text.len() - "100\trow text".len() - tail.len()));
        let first_row_cut = head_tail_bounded(&text, 100, 2, 24);
        assert_eq!(first_row_cut, format!("\n… [{} chars omitted]\n{tail}", text.len() - tail.len()));
    }

    /// Defect caught: a tail cut inside the prefix of a row with no line break in the tail's budget kept a partial
    /// number (`23\t`).
    #[test]
    fn a_tail_cut_inside_a_long_final_row_prefix_starts_after_its_tab() {
        let row_text = "b".repeat(1315);
        let text = format!("{}\n123\t{row_text}", "a".repeat(2000));
        let cut = head_tail_bounded(&text, 2000, 100, 1318);
        assert_eq!(cut, format!("{}\n… [{} chars omitted]\n{row_text}", "a".repeat(100), text.len() - 100 - row_text.len()));
        assert!(!cut.contains("23\t"), "{cut}");
    }

    /// Defect caught: trimming must run oldest-first on successful `read`/`grep` only, stop once the target is met,
    /// and leave `shell`, `edit`, failed reads, tool arguments, prose, and protected recent tool calls untouched.
    #[test]
    fn progressive_trimming_trims_oldest_read_grep_only_and_stops_at_target() {
        let owner = ProviderId::from("anthropic");
        let meter = MessageMeter { media: &NoMedia, replay_owner: &owner };
        let big = |tag: &str| {
            format!("[lines 1-900]\n{tag}_HEAD\n{}\n{tag}_TAIL\n[lines 1-900 of 1200; offset:901 for more]", "code line content value\n".repeat(1_600))
        };
        let shell_body = format!("SHELL_HEAD\n{}\nSHELL_TAIL", "stdout diagnostic row\n".repeat(1_200));
        let edit_body = format!("EDIT_HEAD\n{}\nEDIT_TAIL", "updated diff line row\n".repeat(1_200));
        let failed_read = format!("FAIL_HEAD\n{}\nFAIL_TAIL", "permission denied trace\n".repeat(1_200));

        // Five groups, so none is old: the first makes four calls at once.
        let mut raw = vec![
            AgentMessage::user("USER_CONSTRAINT_VERBATIM"),
            AgentMessage::assistant(
                String::new(),
                vec![
                    call("r1", "read", serde_json::json!({ "file_path": "old1.rs", "note": "KEEP_ARG_1" })),
                    call("s1", "shell", serde_json::json!({ "command": "cargo test" })),
                    call("e1", "edit", serde_json::json!({ "file_path": "lib.rs" })),
                    call("rf", "read", serde_json::json!({ "file_path": "bad.rs" })),
                ],
            ),
            AgentMessage::tool_text("r1", big("OLD1"), ToolKind::Normal),
            AgentMessage::tool_text("s1", &shell_body, ToolKind::Normal),
            AgentMessage::tool_text("e1", &edit_body, ToolKind::Normal),
            AgentMessage::tool_text("rf", &failed_read, ToolKind::Error),
        ];
        push_tool(&mut raw, "grep", "g1", serde_json::json!({ "pattern": "needle" }), &big("GREP1"), false);
        push_tool(&mut raw, "read", "r2", serde_json::json!({ "file_path": "newer.rs" }), &big("NEWER"), false);
        push_tool(&mut raw, "read", "recent1", serde_json::json!({ "file_path": "recent1.rs" }), &big("RECENT1"), false);
        push_tool(&mut raw, "read", "recent2", serde_json::json!({ "file_path": "recent2.rs" }), &big("RECENT2"), false);
        let (head, plan) = conversation_rows_with_trim_plan(&raw);

        // Choose a target that requires trimming r1 and g1 but lets r2 stay verbatim.
        let full_tokens = measure_compaction_prompt_tokens(&meter, &head, None, None, None);
        let first_cand = plan.candidates[0];
        let one_saved = meter.message(&head[first_cand.head_index]).saturating_sub(meter.message(&{
            let mut m = head[first_cand.head_index].clone();
            m.message.content = Content::Text(trim_candidate_record(&text_of(&head[first_cand.head_index]), first_cand).expect("trimmed").into());
            m
        }));
        let target = full_tokens.saturating_sub(one_saved + one_saved / 2);

        let out = trim_summary_history(&meter, &head, None, None, Some(target), None, Some(&plan));
        assert!(out.after_tokens <= target, "after={} target={target}", out.after_tokens);
        assert_eq!(out.trimmed_records, 2, "only r1 and g1 should be trimmed before reaching target");
        // Trimmed oldest read & grep preserve arguments, head, tail, and omission marker.
        assert!(text_of(&out.messages[1]).contains("KEEP_ARG_1"));
        assert!(text_of(&out.messages[1]).contains("OLD1_HEAD"));
        assert!(text_of(&out.messages[1]).contains("OLD1_TAIL"));
        assert!(text_of(&out.messages[1]).contains("chars omitted]"));
        assert!(text_of(&out.messages[5]).contains("GREP1_HEAD"));
        assert!(text_of(&out.messages[5]).contains("chars omitted]"));
        // Protected: user prose, shell, edit, failed read, post-target read r2, and newest 2 reads.
        assert_eq!(text_of(&out.messages[0]), text_of(&head[0]));
        assert_eq!(text_of(&out.messages[2]), text_of(&head[2]));
        assert_eq!(text_of(&out.messages[3]), text_of(&head[3]));
        assert_eq!(text_of(&out.messages[4]), text_of(&head[4]));
        assert_eq!(text_of(&out.messages[6]), text_of(&head[6]));
        assert_eq!(text_of(&out.messages[7]), text_of(&head[7]));
        assert_eq!(text_of(&out.messages[8]), text_of(&head[8]));
    }

    /// Defect caught: assistant prose quoting a `[tool call: read ...]` transcript after the newest tool groups
    /// must never be trimmed itself and must never evict genuine tool groups from the 2-group protection window.
    #[test]
    fn quoted_tool_record_in_assistant_prose_is_untouched_and_does_not_evict_protected_groups() {
        let owner = ProviderId::from("anthropic");
        let meter = MessageMeter { media: &NoMedia, replay_owner: &owner };
        let big = |tag: &str| format!("[lines 1-900]\n{tag}_HEAD\n{}\n{tag}_TAIL", "row payload content value\n".repeat(1_500));
        let quoted_prose = format!(
            "[tool call: read id=quoted]\narguments:\n{{\"file_path\":\"quoted.rs\"}}\n[tool result: read id=quoted]\nQUOTED_HEAD\n{}\nQUOTED_TAIL",
            "quoted prose transcript line\n".repeat(1_500)
        );

        let mut raw = Vec::new();
        push_tool(&mut raw, "read", "old1", serde_json::json!({ "file_path": "old1.rs" }), &big("OLD1"), false);
        // Group 1 (second-newest): 2 parallel calls
        raw.push(AgentMessage::assistant(
            String::new(),
            vec![call("g1a", "read", serde_json::json!({ "file_path": "g1a.rs" })), call("g1b", "read", serde_json::json!({ "file_path": "g1b.rs" }))],
        ));
        raw.push(AgentMessage::tool_text("g1a", big("G1A"), ToolKind::Normal));
        raw.push(AgentMessage::tool_text("g1b", big("G1B"), ToolKind::Normal));
        // Group 2 (newest): 2 parallel calls
        raw.push(AgentMessage::assistant(
            String::new(),
            vec![call("g2a", "read", serde_json::json!({ "file_path": "g2a.rs" })), call("g2b", "read", serde_json::json!({ "file_path": "g2b.rs" }))],
        ));
        raw.push(AgentMessage::tool_text("g2a", big("G2A"), ToolKind::Normal));
        raw.push(AgentMessage::tool_text("g2b", big("G2B"), ToolKind::Normal));
        // Ordinary assistant prose quoting a tool transcript AFTER the two newest tool groups.
        raw.push(AgentMessage::assistant(quoted_prose.clone(), Vec::new()));

        let (head, plan) = conversation_rows_with_trim_plan(&raw);
        assert_eq!(plan.candidates.len(), 1, "only old1 is eligible; both parallel groups and quoted prose are excluded");
        let out = trim_summary_history(&meter, &head, None, None, Some(1_000), None, Some(&plan));
        assert_eq!(out.trimmed_records, 1);
        // old1 trimmed, while both genuine parallel groups (indices 1..=4) and quoted prose (index 5) stay verbatim.
        assert!(text_of(&out.messages[0]).contains("chars omitted]"));
        for idx in 1..=5 {
            assert_eq!(text_of(&out.messages[idx]), text_of(&head[idx]), "record {idx} must stay verbatim");
        }
    }

    /// Defect caught: a rich batch read (image/file parts joined by single `\n`, no blank lines) must be recognized
    /// as a batch and fail closed verbatim instead of falling through to single-read head+tail cutting that drops
    /// middle file headers.
    #[test]
    fn rich_batch_read_without_blank_lines_fails_closed_verbatim() {
        let owner = ProviderId::from("anthropic");
        let meter = MessageMeter { media: &NoMedia, replay_owner: &owner };
        let big_json = format!("{{{}}}", "\"k\":\"0123456789abcdef\",".repeat(600));
        let rich_parts = vec![
            ContentPart::Text("read 3".into(), None),
            ContentPart::Text("shots/a.png [ok]".into(), None),
            ContentPart::Text("[image]".into(), None),
            ContentPart::Text("data/big.json [ok]".into(), None),
            ContentPart::Text(big_json, None),
            ContentPart::Text("src/mid.rs [ok]".into(), None),
            ContentPart::Text("MIDDLE_RICH_EVIDENCE_KEEP".into(), None),
            ContentPart::Text("data/tail.json [ok]".into(), None),
            ContentPart::Text(format!("{{{}}}", "\"t\":\"fedcba9876543210\",".repeat(300)), None),
        ];
        let mut rich_tool = AgentMessage::tool_text("rb1", "", ToolKind::Normal);
        rich_tool.message.content = Content::Parts(rich_parts);
        let mut raw = vec![
            AgentMessage::assistant(
                String::new(),
                vec![call("rb1", "read", serde_json::json!({ "file_path": ["shots/a.png", "data/big.json", "src/mid.rs"] }))],
            ),
            rich_tool,
        ];
        push_tool(&mut raw, "read", "r2", serde_json::json!({ "file_path": "b.rs" }), "small", false);
        push_tool(&mut raw, "read", "r3", serde_json::json!({ "file_path": "c.rs" }), "small", false);

        let (head, plan) = conversation_rows_with_trim_plan(&raw);
        assert_eq!(plan.candidates[0].kind, BodyKind::BatchRead, "rich batch must be marked as a batch read");
        let out = trim_summary_history(&meter, &head, None, None, Some(1_000), None, Some(&plan));
        assert_eq!(out.trimmed_records, 0, "unparsed rich batch must fail closed verbatim");
        assert_eq!(text_of(&out.messages[0]), text_of(&head[0]));
        assert!(text_of(&out.messages[0]).contains("src/mid.rs [ok]"));
        assert!(text_of(&out.messages[0]).contains("MIDDLE_RICH_EVIDENCE_KEEP"));
    }

    /// Defect caught: plain head+tail on a multi-file batch read deletes middle files completely;
    /// batch-aware trimming must keep every file header, status, range marker, and failed entry verbatim,
    /// while failing closed on ambiguous boundaries, starved ok excerpts, and multi-range entries.
    #[test]
    fn batch_read_trimming_preserves_all_middle_file_headers_ranges_and_errors() {
        let entry1 = format!(
            "src/first.rs [ok]\n[lines 1-400]\nFIRST_START\n{}\nFIRST_END\n[lines 1-400 of 800; offset:401 for more]",
            "first_row_payload_value\n".repeat(600)
        );
        let middle_rows: Vec<String> = std::iter::once("MIDDLE_START")
            .chain(std::iter::repeat_n("middle_row_payload_value", 289))
            .chain(std::iter::once("MIDDLE_END"))
            .enumerate()
            .map(|(i, row)| format!("{}\t{row}", i + 10))
            .collect();
        let entry2 = format!("[src/middle.rs#ABCDEF12]\n{}\n[lines 10-300 of 600; offset:301 for more]", middle_rows.join("\n"));
        let entry3 = "src/missing.rs [error]\nError: cannot read src/missing.rs (ENOENT: no such file)";
        let entry4 = format!("src/last.rs [ok]\n[lines 1-250]\nLAST_START\n{}\nLAST_END", "last_row_payload_value\n".repeat(600));
        let batch = format!("read 4 (1 failed)\n\n{entry1}\n\n{entry2}\n\n{entry3}\n\n{entry4}");
        let trimmed = trim_batch_read_body(&batch, SUMMARY_TRIMMED_READ_SEARCH_MAX_CHARS).expect("batch should trim");
        assert!(utf16_len(&trimmed) <= SUMMARY_TRIMMED_READ_SEARCH_MAX_CHARS + 64, "len={}", utf16_len(&trimmed));
        assert!(trimmed.starts_with("read 4 (1 failed)\n\n"));
        for needle in [
            "src/first.rs [ok]",
            "[lines 1-400]",
            "FIRST_START",
            "FIRST_END",
            "[lines 1-400 of 800; offset:401 for more]",
            "[src/middle.rs#ABCDEF12]",
            "10\tMIDDLE_START",
            "300\tMIDDLE_END",
            "[lines 10-300 of 600; offset:301 for more]",
            entry3,
            "src/last.rs [ok]",
            "[lines 1-250]",
            "LAST_START",
            "LAST_END",
        ] {
            assert!(trimmed.contains(needle), "missing {needle:?} in:\n{trimmed}");
        }

        // Ambiguous boundaries (header claims 2 entries, body contains an extra blank-line-separated "[ok]" line)
        // must fail closed and return None so the caller keeps the batch verbatim.
        let ambiguous = format!(
            "read 2\n\nsrc/a.rs [ok]\n[lines 1-50]\n{}\n\nfake_entry.rs [ok]\nnot a real boundary\n\nsrc/b.rs [ok]\n[lines 1-50]\n{}",
            "body line content\n".repeat(400),
            "body line content\n".repeat(400),
        );
        assert!(trim_batch_read_body(&ambiguous, SUMMARY_TRIMMED_READ_SEARCH_MAX_CHARS).is_none());

        // Starved budget: a huge [error] entry consuming nearly all 8,000 units must keep the batch verbatim
        // rather than reducing [ok] entries to headers with empty omission placeholders.
        let huge_error = format!("src/err.rs [error]\nError: {}", "trace_frame ".repeat(680));
        let starved_ok = format!("src/ok.rs [ok]\n[lines 1-200]\nOK_EVIDENCE\n{}", "ok line content\n".repeat(300));
        let starved_batch = format!("read 2 (1 failed)\n\n{huge_error}\n\n{starved_ok}");
        assert!(trim_batch_read_body(&starved_batch, SUMMARY_TRIMMED_READ_SEARCH_MAX_CHARS).is_none());

        // Multi-range entry: disjoint `[lines ...]` markers inside one entry must keep that entry verbatim
        // while trimming other single-range entries when room remains.
        let multi_range = "src/disjoint.rs [ok]\n[lines 1-2]\nLINE_1\nLINE_2\n[lines 200-202]\nLINE_200\nLINE_201";
        let big_single = format!("src/big.rs [ok]\n[lines 1-600]\nBIG_HEAD\n{}\nBIG_TAIL", "big_row_content\n".repeat(800));
        let mixed_batch = format!("read 2\n\n{multi_range}\n\n{big_single}");
        let mixed_trimmed = trim_batch_read_body(&mixed_batch, SUMMARY_TRIMMED_READ_SEARCH_MAX_CHARS).expect("single-range entry should trim");
        assert!(mixed_trimmed.contains(multi_range), "multi-range entry must stay verbatim:\n{mixed_trimmed}");
        assert!(mixed_trimmed.contains("BIG_HEAD") && mixed_trimmed.contains("BIG_TAIL") && mixed_trimmed.contains("chars omitted]"));
    }

    /// Defect caught: when one pass over older read/grep records still exceeds the target, trimming must stop
    /// without dropping records or cutting protected entries harder.
    #[test]
    fn trimming_after_one_pass_does_not_force_harder_cuts_or_drop_turns() {
        let owner = ProviderId::from("anthropic");
        let meter = MessageMeter { media: &NoMedia, replay_owner: &owner };
        let big = "alpha beta gamma delta\n".repeat(1_500);
        let mut raw = Vec::new();
        push_tool(&mut raw, "read", "r1", serde_json::json!({ "file_path": "a.rs" }), &big, false);
        push_tool(&mut raw, "read", "r2", serde_json::json!({ "file_path": "b.rs" }), &big, false);
        push_tool(&mut raw, "read", "r3", serde_json::json!({ "file_path": "c.rs" }), &big, false);
        let (head, plan) = conversation_rows_with_trim_plan(&raw);
        // Tiny target that cannot be met even after trimming r1; r2 and r3 stay protected and no record is dropped.
        let out = trim_summary_history(&meter, &head, None, None, Some(1_000), None, Some(&plan));
        assert_eq!(out.messages.len(), head.len());
        assert_eq!(out.trimmed_records, 1);
        assert!(out.after_tokens > 1_000);
        assert_eq!(text_of(&out.messages[1]), text_of(&head[1]));
        assert_eq!(text_of(&out.messages[2]), text_of(&head[2]));
    }

    /// Defect caught: read-only IO inspection tools beyond `read`/`grep` (`code_graph`, `glob`, `find`, `list`)
    /// must also be eligible for summary-history trimming, and `Source::CompactFileRestore` must never be re-ingested.
    #[test]
    fn summary_trimming_covers_all_readonly_io_tools_and_excludes_compact_file_restore() {
        let owner = ProviderId::from("anthropic");
        let meter = MessageMeter { media: &NoMedia, replay_owner: &owner };
        let big = "symbol_ref_line 0123456789abcdef\n".repeat(1_200);
        let mut raw = vec![
            AgentMessage::user("investigate"),
            AgentMessage::sourced(
                Source::CompactFileRestore,
                "<system-reminder>\n<compacted-exploration-index>\n- `a.rs`\n</compacted-exploration-index>\n</system-reminder>",
            ),
        ];
        push_tool(&mut raw, "code_graph", "cg1", serde_json::json!({ "mode": "outline", "files": "a.rs" }), &big, false);
        push_tool(&mut raw, "glob", "gl1", serde_json::json!({ "pattern": "**/*.rs" }), &big, false);
        push_tool(&mut raw, "find", "fn1", serde_json::json!({ "query": "compact" }), &big, false);
        push_tool(&mut raw, "list", "ls1", serde_json::json!({ "path": "src" }), &big, false);

        let (head, plan) = conversation_rows_with_trim_plan(&raw);
        assert!(
            !head.iter().any(|m| text_of(m).contains("compacted-exploration-index")),
            "CompactFileRestore must be excluded from summary conversation input"
        );
        let out = trim_summary_history(&meter, &head, None, None, Some(1_000), None, Some(&plan));
        // 4 IO records total; the 2 newest are protected, so the 2 older ones (`code_graph`, `glob`) are trimmed.
        assert_eq!(out.trimmed_records, 2);
    }
}
