//! The conversation compaction measures and summarizes: user and assistant
//! text (the memory-ingest projection) plus runtime conversation rows and one
//! line per tool call, cut in chunks; for a summary, runtime rows are bounded.

use std::borrow::Cow;
use std::collections::HashMap;

use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::ContentPart;
use mixdog_core_api::domain::provider::MISSING_TOOL_RESULT;
use mixdog_core_api::domain::provider::Role;
use mixdog_core_api::domain::provider::ToolCall;
use mixdog_js::is_js_space;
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
use super::summary::COMPACTION_SYSTEM_PROMPT;
use super::summary::build_compaction_prompt_with_budget;
use super::text_utils::content_text;
use crate::message::AgentMessage;
use crate::message::Source;
use crate::message::ToolKind;
use crate::project::strip_runtime_user_context;

const HANDOFF_SOURCE_CHUNK_CHARS: usize = 1_600;
/// What the summary reads of runtime conversation rows.
const SUMMARY_RUNTIME_ROW_CHARS: usize = 4_000;
/// Cheap threshold projection limits for tool calls (used when `summary == false`).
const THRESHOLD_TOOL_ARGS_CHARS: usize = 200;
const THRESHOLD_TOOL_OUTCOME_CHARS: usize = 300;
/// Isolated summary projection limits for the active request, which every first batch carries whole (UTF-16 units).
const SUMMARY_TEXT_MAX_CHARS: usize = 6_000;
const SUMMARY_TEXT_HEAD_CHARS: usize = 4_000;
const SUMMARY_TEXT_TAIL_CHARS: usize = 1_500;
/// Isolated summary projection limits for tool arguments and tool results (UTF-16 units).
/// The limit is the size above which a result is offloaded from the conversation, so the summarizer reads every
/// result as the agent read it; only arguments and results that bypassed the offload are cut.
pub const SUMMARY_TOOL_MAX_CHARS: usize = crate::offload::DEFAULT_THRESHOLD;
pub const SUMMARY_TOOL_HEAD_CHARS: usize = 34_000;
pub const SUMMARY_TOOL_TAIL_CHARS: usize = 14_000;
/// Per-result UTF-16 budget for older successful `read`/`grep` bodies, trimmed only for a history no route's window
/// holds whole, down to that route's call budget.
pub const SUMMARY_TRIMMED_READ_SEARCH_MAX_CHARS: usize = 8_000;
const SUMMARY_TRIMMED_READ_SEARCH_HEAD_CHARS: usize = 5_000;
const SUMMARY_TRIMMED_READ_SEARCH_TAIL_CHARS: usize = 2_500;
/// Number of most recent assistant tool-call groups kept verbatim during progressive summary trimming.
const SUMMARY_PROTECTED_RECENT_TOOL_GROUPS: usize = 2;
/// UTF-16 units reserved for the `\n… [N chars omitted]\n` separator inside a trimmed batch entry.
const BATCH_OMISSION_MARKER_RESERVE: usize = 32;
/// Minimum UTF-16 excerpt required for each nonempty `[ok]` batch entry; if protected material leaves
/// less room than this, the batch is kept verbatim rather than reduced to headers with empty excerpts.
const MIN_BATCH_ENTRY_EXCERPT_CHARS: usize = 400;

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

pub(super) fn chunk(role: Role, content: &str) -> Vec<AgentMessage> {
    let units: Vec<u16> = content.encode_utf16().collect();
    let mut out = Vec::new();
    let mut offset = 0;
    while offset < units.len() {
        let end = code_point_end(&units, (offset + HANDOFF_SOURCE_CHUNK_CHARS).min(units.len()));
        let text = String::from_utf16_lossy(&units[offset..end]);
        out.push(if role == Role::User { AgentMessage::user(text) } else { AgentMessage::assistant(text, Vec::new()) });
        offset = end;
    }
    out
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
    const NEWLINE: u16 = b'\n' as u16;
    const TAB: u16 = b'\t' as u16;
    let digit = |unit: &u16| (u16::from(b'0')..=u16::from(b'9')).contains(unit);
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= max_units {
        return text.to_owned();
    }
    // The start of the row whose `<n>\t` prefix a cut at `at` falls inside, and the end of that prefix.
    let inside_prefix = |at: usize| {
        let row = units[..at].iter().rposition(|unit| *unit == NEWLINE).map_or(0, |line_break| line_break + 1);
        let digits = units[row..].iter().take_while(|unit| digit(unit)).count();
        (row < at && at <= row + digits && units.get(row + digits) == Some(&TAB)).then_some((row, row + digits + 1))
    };
    let head_end = code_point_end(&units, head_units.min(units.len()));
    let head_end = inside_prefix(head_end).map_or(head_end, |(row, _)| row.saturating_sub(1));
    let tail_start = code_point_start(&units, units.len().saturating_sub(tail_units).max(head_end));
    let tail_start = inside_prefix(tail_start).map_or(tail_start, |(_, after_tab)| after_tab);
    let dropped = String::from_utf16_lossy(&units[head_end..tail_start]);
    let omitted = tail_start.saturating_sub(head_end) + omitted_before(&dropped);
    format!("{}\n… [{omitted} chars omitted]\n{}", String::from_utf16_lossy(&units[..head_end]), String::from_utf16_lossy(&units[tail_start..]))
}

/// What the omission markers whole inside `dropped` stood for, less their own length.
fn omitted_before(dropped: &str) -> usize {
    const OPEN: &str = "\n… [";
    const CLOSE: &str = " chars omitted]\n";
    let mut extra = 0usize;
    let mut rest = dropped;
    while let Some(start) = rest.find(OPEN) {
        let after = &rest[start + OPEN.len()..];
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        match after[..digits].parse::<usize>() {
            Ok(count) if after[digits..].starts_with(CLOSE) => {
                let marker = OPEN.len() + digits + CLOSE.len();
                extra += count.saturating_sub(utf16_len(&rest[start..start + marker]));
                rest = &rest[start + marker - 1..];
            }
            _ => rest = after,
        }
    }
    extra
}

/// `text.replace(/\s+/g, ' ')`.
fn collapse_space(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_space = false;
    for c in text.chars() {
        if is_js_space(c) {
            if !in_space {
                out.push(' ');
            }
            in_space = true;
        } else {
            out.push(c);
            in_space = false;
        }
    }
    out
}

fn tool_call_line(name: &str, arguments: &serde_json::Value, result: Option<&AgentMessage>) -> String {
    let raw = match arguments {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Null => "{}".to_owned(),
        other => mixdog_js::json_stringify(other),
    };
    let args = bounded(&collapse_space(&raw), THRESHOLD_TOOL_ARGS_CHARS);
    // Arguments arrive redacted; the outcome is redacted here, before any cut
    // can split a secret from its key.
    let outcome = js_trim(&redact_raw_secret_string(&result.map(|r| content_text(&r.message.content)).unwrap_or_default())).to_owned();
    // An ask_user or handoff_user result is the user's own answer: never cut.
    let shown = if matches!(name, "ask_user" | "handoff_user") { outcome } else { bounded(&collapse_space(&outcome), THRESHOLD_TOOL_OUTCOME_CHARS) };
    let tail = match result {
        None => "(no result)".to_owned(),
        Some(_) if shown.is_empty() => "(empty result)".to_owned(),
        Some(_) => shown,
    };
    format!("[tool call] {name}({args}) → {tail}")
}

fn serialized_tool_args(arguments: &serde_json::Value) -> String {
    let redacted = redact_arguments(arguments);
    let value = redacted.as_ref().unwrap_or(arguments);
    match value {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Null => "{}".to_owned(),
        other => mixdog_js::json_stringify(other),
    }
}

fn tool_call_label(call: &ToolCall) -> String {
    if call.id.is_empty() { call.name.clone() } else { format!("{} id={}", call.name, call.id) }
}

fn sha256_bytes(text: &str) -> [u8; 32] {
    Sha256::digest(text.as_bytes()).into()
}

struct ProjectedToolRecord {
    text: String,
    /// When this record is an eligible successful `read`/`grep` call, holds
    /// `(body_offset, prefix_sha256, is_batch_read)`.
    trimmable: Option<(usize, [u8; 32], bool)>,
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
    let (status, body, eligible_success, is_batch_read) = match result {
        None => (" (missing)", "(no result)".to_owned(), false, false),
        Some(r) => {
            let raw = content_text(&r.message.content);
            if js_trim(&raw) == MISSING_TOOL_RESULT {
                (" (missing)", "(no result)".to_owned(), false, false)
            } else {
                let failed = r.tool_kind == Some(ToolKind::Error) || r.message.is_error;
                let redacted = redact_raw_secret_string(&raw);
                if js_trim(&redacted).is_empty() {
                    if failed { (" (failed)", "(empty result)".to_owned(), false, false) } else { (" (empty)", "(empty result)".to_owned(), false, false) }
                } else {
                    let shown = if matches!(call.name.as_str(), "ask_user" | "handoff_user") {
                        redacted
                    } else {
                        head_tail_bounded(&redacted, SUMMARY_TOOL_MAX_CHARS, SUMMARY_TOOL_HEAD_CHARS, SUMMARY_TOOL_TAIL_CHARS)
                    };
                    let eligible = !failed
                        && matches!(call.name.as_str(), "read" | "grep" | "code_graph" | "glob" | "find" | "list")
                        && !is_error_or_absent_result_body(&shown);
                    let first_line = shown.split('\n').next().unwrap_or_default();
                    let batch = call.name == "read"
                        && (call.arguments.get("file_path").is_some_and(serde_json::Value::is_array)
                            || matches!(r.message.content, Content::Parts(_))
                            || parse_batch_read_header(first_line).is_some());
                    (if failed { " (failed)" } else { "" }, shown, eligible, batch)
                }
            }
        }
    };
    let prefix = format!("[tool call: {label}]\narguments:\n{args}\n[tool result{status}: {label}]\n");
    let body_offset = prefix.len();
    let trimmable = eligible_success.then(|| (body_offset, sha256_bytes(&prefix), is_batch_read));
    let text = format!("{prefix}{body}");
    ProjectedToolRecord { text, trimmable }
}

/// One older successful `read`/`grep` record projected from a real tool call, carrying its exact
/// result-body offset, prefix digest, and batch identity so progressive trimming never relies on
/// parsing assistant prose or slices a misaligned record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TrimmableRecord {
    pub(crate) head_index: usize,
    pub(crate) body_offset: usize,
    pub(crate) prefix_sha256: [u8; 32],
    pub(crate) is_batch_read: bool,
}

/// Provenance-backed list of older successful `read`/`grep` records eligible for progressive trimming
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

fn conversation_rows_with_trim_plan(messages: &[AgentMessage], summary: bool) -> (Vec<AgentMessage>, SummaryTrimPlan) {
    let results: HashMap<&str, &AgentMessage> = messages.iter().filter(|m| m.role() == Role::Tool).filter_map(|m| m.tool_call_id().map(|id| (id, m))).collect();
    let mut out = Vec::new();
    let mut staged: Vec<(usize, TrimmableRecord)> = Vec::new();
    let mut tool_group_count = 0usize;
    for m in messages {
        let content = js_trim(&content_text(&m.message.content)).to_owned();
        if is_compact_conversation_row(m) {
            // A notification can carry a background command's output: the
            // summary reads it redacted like a tool outcome.
            let text = if summary { bounded(&redact_raw_secret_string(&content), SUMMARY_RUNTIME_ROW_CHARS) } else { content };
            if !text.is_empty() {
                if summary {
                    let mut record = single_record(Role::User, text);
                    record.source = m.source;
                    out.push(record);
                } else {
                    out.extend(chunk(Role::User, &text));
                }
            }
            continue;
        }
        if let Some(role) = ingest_role(m.role())
            && !content.is_empty()
            && !should_exclude(m)
        {
            if summary {
                let mut record = single_record(role, content);
                record.source = m.source;
                record.typed = m.typed;
                out.push(record);
            } else {
                out.extend(chunk(role, &content));
            }
        }
        if m.role() == Role::Assistant && !m.tool_calls().is_empty() {
            if summary {
                let group_idx = tool_group_count;
                tool_group_count += 1;
                for call in m.tool_calls() {
                    let head_index = out.len();
                    let projected = project_tool_call_record(call, results.get(call.id.as_str()).copied());
                    if let Some((body_offset, prefix_sha256, is_batch_read)) = projected.trimmable {
                        staged.push((group_idx, TrimmableRecord { head_index, body_offset, prefix_sha256, is_batch_read }));
                    }
                    out.push(single_record(Role::Assistant, projected.text));
                }
            } else {
                let lines: Vec<String> = m.tool_calls().iter().map(|c| tool_call_line(&c.name, &c.arguments, results.get(c.id.as_str()).copied())).collect();
                out.extend(chunk(Role::Assistant, &lines.join("\n")));
            }
        }
    }
    let protected_from_group = tool_group_count.saturating_sub(SUMMARY_PROTECTED_RECENT_TOOL_GROUPS);
    let candidates = staged.into_iter().filter(|(group_idx, _)| *group_idx < protected_from_group).map(|(_, record)| record).collect();
    let expected_len = out.len();
    (out, SummaryTrimPlan { expected_len, rows_offset: 0, candidates })
}

fn conversation_rows(messages: &[AgentMessage], summary: bool) -> Vec<AgentMessage> {
    conversation_rows_with_trim_plan(messages, summary).0
}

/// What the isolated summary writer reads: the previous summary (if any) plus
/// chronological conversation records, and the active user request as
/// orientation for the first batch.
pub struct SummaryInput {
    pub messages: Vec<AgentMessage>,
    pub active_request: Option<String>,
    /// Provenance metadata for progressive trimming of older successful `read`/`grep` records.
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
    let mut turn_input: Vec<usize> = pending_task_notification_indexes(&source.live);
    turn_input.extend(latest_user);
    let rest: Vec<AgentMessage> = source.live.iter().enumerate().filter(|(i, _)| !turn_input.contains(i)).map(|(_, m)| m.clone()).collect();
    let rest = super::text_utils::with_referenced_text(ctx.attachments, rest).await?;
    let mut out: Vec<AgentMessage> = source.previous_summary.into_iter().collect();
    let rows_offset = out.len();
    let (rows, mut trim_plan) = conversation_rows_with_trim_plan(&rest, true);
    out.extend(rows);
    trim_plan.rows_offset = rows_offset;
    trim_plan.expected_len = out.len();
    Ok(SummaryInput { messages: out, active_request, trim_plan: Some(trim_plan) })
}

/// The conversation compaction measures against its summary threshold, or
/// with `summary`, the input the summary is written from. The turn input (the
/// latest request and unanswered notifications) is never replaced by a summary.
/// Stored text attachments are read as their text; a transient store error is the error.
pub async fn conversation_compaction_input(
    ctx: &FreshContext<'_>,
    messages: &[AgentMessage],
    summary: bool,
) -> Result<Vec<AgentMessage>, crate::env::CompactError> {
    if summary {
        return conversation_summary_input(ctx, messages).await.map(|input| input.messages);
    }
    let source = split_fresh_source(ctx, messages).await;
    let mut turn_input: Vec<usize> = pending_task_notification_indexes(&source.live);
    turn_input.extend(latest_actual_user_instruction_index(&source.live));
    let rest: Vec<AgentMessage> = source.live.iter().enumerate().filter(|(i, _)| !turn_input.contains(i)).map(|(_, m)| m.clone()).collect();
    let rest = super::text_utils::with_referenced_text(ctx.attachments, rest).await?;
    let mut out: Vec<AgentMessage> = source.previous_summary.into_iter().collect();
    out.extend(conversation_rows(&rest, false));
    Ok(out)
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum BatchEntryStatus {
    Ok,
    Preserved,
}

struct BatchEntry<'a> {
    header: &'a str,
    body: &'a str,
    status: BatchEntryStatus,
}

fn parse_batch_read_header(first_line: &str) -> Option<usize> {
    let rest = first_line.strip_prefix("read ")?;
    let digits_end = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits_end == 0 {
        return None;
    }
    let count: usize = rest[..digits_end].parse().ok()?;
    if count < 2 {
        return None;
    }
    let after = &rest[digits_end..];
    if !after.is_empty() && !after.starts_with(' ') {
        return None;
    }
    Some(count)
}

fn is_valid_batch_entry_suffix(suffix: &str) -> bool {
    if suffix.is_empty() {
        return true;
    }
    if let Some(rest) = suffix.strip_prefix(" (truncated ") {
        return rest.ends_with(')');
    }
    if let Some(rest) = suffix.strip_prefix(" [= entry #") {
        let Some(rest) = rest.strip_suffix(", identical result omitted]") else {
            return false;
        };
        return !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit());
    }
    false
}

fn parse_batch_entry_header(line: &str) -> Option<BatchEntryStatus> {
    if line.is_empty() || line.starts_with(char::is_whitespace) || line.starts_with('[') || line.starts_with("//") {
        return None;
    }
    for (tag, status) in [(" [ok]", BatchEntryStatus::Ok), (" [error]", BatchEntryStatus::Preserved), (" [absent]", BatchEntryStatus::Preserved)] {
        let Some(pos) = line.rfind(tag) else {
            continue;
        };
        if pos == 0 {
            continue;
        }
        let suffix = &line[pos + tag.len()..];
        if !is_valid_batch_entry_suffix(suffix) {
            continue;
        }
        let status = if suffix.starts_with(" [= entry #") { BatchEntryStatus::Preserved } else { status };
        return Some(status);
    }
    None
}

/// Parses a `read_batch::render_text` body only when the number of parsed entries matches the batch
/// header's count exactly; returns `None` when entry boundaries are ambiguous so callers keep the original.
fn parse_batch_read_body(body: &str) -> Option<(&str, Vec<BatchEntry<'_>>)> {
    let (batch_header, rest) = body.split_once("\n\n")?;
    let expected_count = parse_batch_read_header(batch_header)?;
    let mut entry_starts: Vec<(usize, BatchEntryStatus)> = Vec::new();
    let first_line_end = rest.find('\n').unwrap_or(rest.len());
    let first_status = parse_batch_entry_header(&rest[..first_line_end])?;
    entry_starts.push((0, first_status));

    let mut search_from = 0;
    while let Some(rel) = rest[search_from..].find("\n\n") {
        let sep = search_from + rel;
        let next = sep + 2;
        if next >= rest.len() {
            break;
        }
        let line_end = rest[next..].find('\n').map_or(rest.len(), |i| next + i);
        if let Some(status) = parse_batch_entry_header(&rest[next..line_end]) {
            entry_starts.push((next, status));
        }
        search_from = sep + 1;
    }

    if entry_starts.len() != expected_count {
        return None;
    }

    let mut entries = Vec::with_capacity(expected_count);
    for (idx, &(start, status)) in entry_starts.iter().enumerate() {
        let end = if idx + 1 < entry_starts.len() { entry_starts[idx + 1].0 - 2 } else { rest.len() };
        let block = &rest[start..end];
        let (header, entry_body) = match block.split_once('\n') {
            Some((h, b)) => (h, b),
            None => (block, ""),
        };
        entries.push(BatchEntry { header, body: entry_body, status });
    }
    Some((batch_header, entries))
}

fn is_read_range_opening_line(line: &str) -> bool {
    (line.starts_with("[lines ") && line.ends_with(']'))
        || (line.starts_with("[window lines ") && line.ends_with(']'))
        || (line.starts_with("... [tail of ") && line.ends_with(']'))
}

fn is_read_range_footer_line(line: &str) -> bool {
    line.ends_with(']')
        && (line.starts_with("[lines ")
            || line.starts_with("[window lines ")
            || line.starts_with("[output capped at ")
            || line.starts_with("[tail incomplete: "))
}

fn split_read_entry_markers(body: &str) -> (Option<&str>, &str, Option<&str>) {
    if body.is_empty() {
        return (None, "", None);
    }
    let (opening, mut middle) = match body.split_once('\n') {
        Some((first, rest)) if is_read_range_opening_line(first) => (Some(first), rest),
        None if is_read_range_opening_line(body) => return (Some(body), "", None),
        _ => (None, body),
    };
    let closing = match middle.rsplit_once('\n') {
        Some((rest, last)) if is_read_range_footer_line(last) => {
            middle = rest;
            Some(last)
        }
        None if !middle.is_empty() && is_read_range_footer_line(middle) => {
            let last = middle;
            middle = "";
            Some(last)
        }
        _ => None,
    };
    (opening, middle, closing)
}

fn has_embedded_range_marker(middle: &str) -> bool {
    middle.lines().any(is_read_range_opening_line)
}

fn head_tail_within_budget(text: &str, budget_units: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= budget_units {
        return text.to_owned();
    }
    if budget_units <= BATCH_OMISSION_MARKER_RESERVE {
        let marker = format!("… [{} chars omitted]", units.len());
        return if utf16_len(&marker) < units.len() { marker } else { text.to_owned() };
    }
    let content_budget = budget_units - BATCH_OMISSION_MARKER_RESERVE;
    let head = (content_budget * 2) / 3;
    let tail = content_budget - head;
    head_tail_bounded(text, budget_units, head, tail)
}

/// Distributes `max_chars` across every `[ok]` entry in a batch `read` while preserving the batch header,
/// every entry's path/status/line-range markers, any `[error]`/`[absent]` entries verbatim, and any
/// multi-range entry verbatim. Returns `None` (keep batch verbatim) when protected entries leave less
/// than `MIN_BATCH_ENTRY_EXCERPT_CHARS` for any trimmed `[ok]` entry.
fn trim_batch_read_body(body: &str, max_chars: usize) -> Option<String> {
    let original_units = utf16_len(body);
    if original_units <= max_chars {
        return None;
    }
    let (batch_header, entries) = parse_batch_read_body(body)?;

    struct Prepared<'a> {
        header: &'a str,
        opening: Option<&'a str>,
        middle: &'a str,
        closing: Option<&'a str>,
        preserved_raw: Option<&'a str>,
        middle_units: usize,
    }

    let mut prepared = Vec::with_capacity(entries.len());
    // Account for batch header + "\n\n" separators between blocks.
    let mut fixed_units = utf16_len(batch_header) + entries.len() * 2;
    let mut ok_indices: Vec<usize> = Vec::new();

    for (idx, entry) in entries.iter().enumerate() {
        if entry.status == BatchEntryStatus::Preserved {
            fixed_units += utf16_len(entry.header);
            if !entry.body.is_empty() {
                fixed_units += 1 + utf16_len(entry.body);
            }
            prepared.push(Prepared { header: entry.header, opening: None, middle: "", closing: None, preserved_raw: Some(entry.body), middle_units: 0 });
            continue;
        }
        let (opening, middle, closing) = split_read_entry_markers(entry.body);
        if has_embedded_range_marker(middle) {
            // Multiple disjoint `[lines ...]` ranges inside one entry: keep verbatim so no inner range marker is lost.
            fixed_units += utf16_len(entry.header);
            if !entry.body.is_empty() {
                fixed_units += 1 + utf16_len(entry.body);
            }
            prepared.push(Prepared { header: entry.header, opening: None, middle: "", closing: None, preserved_raw: Some(entry.body), middle_units: 0 });
            continue;
        }
        fixed_units += utf16_len(entry.header);
        if let Some(o) = opening {
            fixed_units += 1 + utf16_len(o);
        }
        if let Some(c) = closing {
            fixed_units += 1 + utf16_len(c);
        }
        let middle_units = utf16_len(middle);
        if !middle.is_empty() {
            fixed_units += 1;
            ok_indices.push(idx);
        }
        prepared.push(Prepared { header: entry.header, opening, middle, closing, preserved_raw: None, middle_units });
    }

    if ok_indices.is_empty() {
        return None;
    }

    // Water-filling allocation: short entries keep their full body; remaining budget is split evenly among long ones.
    let mut remaining_budget = max_chars.saturating_sub(fixed_units);
    let mut sorted_ok = ok_indices.clone();
    sorted_ok.sort_by_key(|&idx| prepared[idx].middle_units);
    let mut budgets = vec![0usize; prepared.len()];
    let mut remaining_count = sorted_ok.len();
    for idx in sorted_ok {
        let share = remaining_budget / remaining_count;
        let need = prepared[idx].middle_units;
        if need <= share {
            budgets[idx] = need;
            remaining_budget = remaining_budget.saturating_sub(need);
        } else {
            // Do not starve a nonempty `[ok]` entry down to an empty omission placeholder.
            if share < MIN_BATCH_ENTRY_EXCERPT_CHARS {
                return None;
            }
            budgets[idx] = share;
            remaining_budget = remaining_budget.saturating_sub(share);
        }
        remaining_count -= 1;
    }

    let mut rendered_blocks = Vec::with_capacity(prepared.len());
    for (idx, item) in prepared.iter().enumerate() {
        if let Some(raw_body) = item.preserved_raw {
            if raw_body.is_empty() {
                rendered_blocks.push(item.header.to_owned());
            } else {
                rendered_blocks.push(format!("{}\n{raw_body}", item.header));
            }
            continue;
        }
        let mut parts: Vec<Cow<'_, str>> = Vec::with_capacity(4);
        parts.push(Cow::Borrowed(item.header));
        if let Some(o) = item.opening {
            parts.push(Cow::Borrowed(o));
        }
        if !item.middle.is_empty() {
            let trimmed_mid = head_tail_within_budget(item.middle, budgets[idx]);
            parts.push(Cow::Owned(trimmed_mid));
        }
        if let Some(c) = item.closing {
            parts.push(Cow::Borrowed(c));
        }
        rendered_blocks.push(parts.join("\n"));
    }

    let rebuilt = format!("{batch_header}\n\n{}", rendered_blocks.join("\n\n"));
    (utf16_len(&rebuilt) < original_units).then_some(rebuilt)
}

fn trim_candidate_record(text: &str, candidate: TrimmableRecord) -> Option<String> {
    if candidate.body_offset > text.len() || !text.is_char_boundary(candidate.body_offset) {
        return None;
    }
    let (prefix, body) = text.split_at(candidate.body_offset);
    if sha256_bytes(prefix) != candidate.prefix_sha256 {
        return None;
    }
    let original_units = utf16_len(body);
    if original_units <= SUMMARY_TRIMMED_READ_SEARCH_MAX_CHARS {
        return None;
    }
    let trimmed_body = if candidate.is_batch_read {
        // Known batch read (plain text or rich): use verified batch trimming or keep verbatim—never fall through to single-read slicing.
        trim_batch_read_body(body, SUMMARY_TRIMMED_READ_SEARCH_MAX_CHARS)?
    } else {
        let shrunk =
            head_tail_bounded(body, SUMMARY_TRIMMED_READ_SEARCH_MAX_CHARS, SUMMARY_TRIMMED_READ_SEARCH_HEAD_CHARS, SUMMARY_TRIMMED_READ_SEARCH_TAIL_CHARS);
        if utf16_len(&shrunk) >= original_units {
            return None;
        }
        shrunk
    };
    Some(format!("{prefix}{trimmed_body}"))
}

/// Progressively trims older successful `read`/`grep` result bodies in `head` only when the
/// complete isolated summary prompt exceeds `target_tokens` and provenance (`trim_plan`) is available.
/// Stops as soon as the prompt fits `target_tokens`, never touching the newest protected tool groups,
/// tool arguments, `edit`, `shell`, failed/missing/empty results, user/assistant prose, or the previous summary.
pub(crate) fn trim_summary_history_to_target<'a>(
    meter: &MessageMeter<'_>,
    head: &'a [AgentMessage],
    previous: Option<&str>,
    active_request: Option<&str>,
    target_tokens: u64,
    output_budget_tokens: Option<u64>,
    trim_plan: Option<&SummaryTrimPlan>,
) -> TrimmedSummaryHistory<'a> {
    let Some(plan) = trim_plan else {
        return TrimmedSummaryHistory { messages: Cow::Borrowed(head), trimmed_records: 0, before_tokens: 0, after_tokens: 0 };
    };
    if plan.candidates.is_empty() || plan.rows_offset != 0 || head.len() != plan.expected_len {
        return TrimmedSummaryHistory { messages: Cow::Borrowed(head), trimmed_records: 0, before_tokens: 0, after_tokens: 0 };
    }

    let before_tokens = measure_compaction_prompt_tokens(meter, head, previous, active_request, output_budget_tokens);
    if before_tokens <= target_tokens {
        return TrimmedSummaryHistory { messages: Cow::Borrowed(head), trimmed_records: 0, before_tokens, after_tokens: before_tokens };
    }

    let mut working: Option<Vec<AgentMessage>> = None;
    let mut trimmed_records = 0usize;
    let mut estimated_tokens = before_tokens;

    for &candidate in &plan.candidates {
        let idx = candidate.head_index;
        let current = working.as_deref().unwrap_or(head);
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
        let buf = working.get_or_insert_with(|| head.to_vec());
        buf[idx] = replacement;
        trimmed_records += 1;
        estimated_tokens = estimated_tokens.saturating_sub(saved);

        if estimated_tokens <= target_tokens {
            let actual = measure_compaction_prompt_tokens(meter, buf, previous, active_request, output_budget_tokens);
            estimated_tokens = actual;
            if actual <= target_tokens {
                return TrimmedSummaryHistory { messages: Cow::Owned(working.expect("modified buffer")), trimmed_records, before_tokens, after_tokens: actual };
            }
        }
    }

    match working {
        Some(buf) => {
            let after_tokens = measure_compaction_prompt_tokens(meter, &buf, previous, active_request, output_budget_tokens);
            TrimmedSummaryHistory { messages: Cow::Owned(buf), trimmed_records, before_tokens, after_tokens }
        }
        None => TrimmedSummaryHistory { messages: Cow::Borrowed(head), trimmed_records: 0, before_tokens, after_tokens: before_tokens },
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
        let (head, plan) = conversation_rows_with_trim_plan(&raw, true);
        let out = trim_summary_history_to_target(&meter, &head, None, None, 64_000, None, Some(&plan));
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

        let mut raw = vec![AgentMessage::user("USER_CONSTRAINT_VERBATIM")];
        push_tool(&mut raw, "read", "r1", serde_json::json!({ "file_path": "old1.rs", "note": "KEEP_ARG_1" }), &big("OLD1"), false);
        push_tool(&mut raw, "shell", "s1", serde_json::json!({ "command": "cargo test" }), &shell_body, false);
        push_tool(&mut raw, "edit", "e1", serde_json::json!({ "file_path": "lib.rs" }), &edit_body, false);
        push_tool(&mut raw, "read", "rf", serde_json::json!({ "file_path": "bad.rs" }), &failed_read, true);
        push_tool(&mut raw, "grep", "g1", serde_json::json!({ "pattern": "needle" }), &big("GREP1"), false);
        push_tool(&mut raw, "read", "r2", serde_json::json!({ "file_path": "newer.rs" }), &big("NEWER"), false);
        push_tool(&mut raw, "read", "recent1", serde_json::json!({ "file_path": "recent1.rs" }), &big("RECENT1"), false);
        push_tool(&mut raw, "read", "recent2", serde_json::json!({ "file_path": "recent2.rs" }), &big("RECENT2"), false);
        let (head, plan) = conversation_rows_with_trim_plan(&raw, true);

        // Choose a target that requires trimming r1 and g1 but lets r2 stay verbatim.
        let full_tokens = measure_compaction_prompt_tokens(&meter, &head, None, None, None);
        let first_cand = plan.candidates[0];
        let one_saved = meter.message(&head[first_cand.head_index]).saturating_sub(meter.message(&{
            let mut m = head[first_cand.head_index].clone();
            m.message.content = Content::Text(trim_candidate_record(&text_of(&head[first_cand.head_index]), first_cand).expect("trimmed").into());
            m
        }));
        let target = full_tokens.saturating_sub(one_saved + one_saved / 2);

        let out = trim_summary_history_to_target(&meter, &head, None, None, target, None, Some(&plan));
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

        let (head, plan) = conversation_rows_with_trim_plan(&raw, true);
        assert_eq!(plan.candidates.len(), 1, "only old1 is eligible; both parallel groups and quoted prose are excluded");
        let out = trim_summary_history_to_target(&meter, &head, None, None, 1_000, None, Some(&plan));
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

        let (head, plan) = conversation_rows_with_trim_plan(&raw, true);
        assert!(plan.candidates[0].is_batch_read, "rich batch must be marked is_batch_read");
        let out = trim_summary_history_to_target(&meter, &head, None, None, 1_000, None, Some(&plan));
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
        let entry2 = format!("src/middle.rs [ok]\n{}\n[lines 10-300 of 600; offset:301 for more]", middle_rows.join("\n"));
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
            "src/middle.rs [ok]",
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
        let (head, plan) = conversation_rows_with_trim_plan(&raw, true);
        // Tiny target that cannot be met even after trimming r1; r2 and r3 stay protected and no record is dropped.
        let out = trim_summary_history_to_target(&meter, &head, None, None, 1_000, None, Some(&plan));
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

        let (head, plan) = conversation_rows_with_trim_plan(&raw, true);
        assert!(
            !head.iter().any(|m| text_of(m).contains("compacted-exploration-index")),
            "CompactFileRestore must be excluded from summary conversation input"
        );
        let out = trim_summary_history_to_target(&meter, &head, None, None, 1_000, None, Some(&plan));
        // 4 IO records total; the 2 newest are protected, so the 2 older ones (`code_graph`, `glob`) are trimmed.
        assert_eq!(out.trimmed_records, 2);
    }
}
