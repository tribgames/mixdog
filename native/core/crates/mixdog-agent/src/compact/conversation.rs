//! The conversation compaction measures and summarizes: user and assistant
//! text (the memory-ingest projection) plus runtime conversation rows and one
//! line per tool call, cut in chunks; for a summary, runtime rows are bounded.

use std::collections::HashMap;

use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::ContentPart;
use mixdog_core_api::domain::provider::MISSING_TOOL_RESULT;
use mixdog_core_api::domain::provider::Role;
use mixdog_core_api::domain::provider::ToolCall;
use mixdog_js::is_js_space;
use mixdog_js::js_trim;

use super::fresh::FreshContext;
use super::fresh::split_fresh_source;
use super::ingest::IngestView;
use super::ingest::should_exclude_ingest_message;
use super::messages::is_compact_conversation_row;
use super::messages::latest_actual_user_instruction_index;
use super::messages::pending_task_notification_indexes;
use super::redact::redact_arguments;
use super::redact::redact_raw_secret_string;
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
/// omitted UTF-16 unit count.
pub(super) fn head_tail_bounded(text: &str, max_units: usize, head_units: usize, tail_units: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= max_units {
        return text.to_owned();
    }
    let head_end = code_point_end(&units, head_units.min(units.len()));
    let raw_tail_start = units.len().saturating_sub(tail_units).max(head_end);
    let tail_start = code_point_start(&units, raw_tail_start);
    let omitted = tail_start.saturating_sub(head_end);
    format!("{}\n… [{omitted} chars omitted]\n{}", String::from_utf16_lossy(&units[..head_end]), String::from_utf16_lossy(&units[tail_start..]))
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

fn tool_call_record(call: &ToolCall, result: Option<&AgentMessage>) -> String {
    let label = tool_call_label(call);
    let args = head_tail_bounded(&serialized_tool_args(&call.arguments), SUMMARY_TOOL_MAX_CHARS, SUMMARY_TOOL_HEAD_CHARS, SUMMARY_TOOL_TAIL_CHARS);
    let (status, body) = match result {
        None => (" (missing)", "(no result)".to_owned()),
        Some(r) => {
            let raw = content_text(&r.message.content);
            if js_trim(&raw) == MISSING_TOOL_RESULT {
                (" (missing)", "(no result)".to_owned())
            } else {
                let failed = r.tool_kind == Some(ToolKind::Error) || r.message.is_error;
                let redacted = redact_raw_secret_string(&raw);
                if js_trim(&redacted).is_empty() {
                    if failed { (" (failed)", "(empty result)".to_owned()) } else { (" (empty)", "(empty result)".to_owned()) }
                } else {
                    let shown = if matches!(call.name.as_str(), "ask_user" | "handoff_user") {
                        redacted
                    } else {
                        head_tail_bounded(&redacted, SUMMARY_TOOL_MAX_CHARS, SUMMARY_TOOL_HEAD_CHARS, SUMMARY_TOOL_TAIL_CHARS)
                    };
                    (if failed { " (failed)" } else { "" }, shown)
                }
            }
        }
    };
    format!("[tool call: {label}]\narguments:\n{args}\n[tool result{status}: {label}]\n{body}")
}

fn single_record(role: Role, text: String) -> AgentMessage {
    if role == Role::User { AgentMessage::user(text) } else { AgentMessage::assistant(text, Vec::new()) }
}

fn conversation_rows(messages: &[AgentMessage], summary: bool) -> Vec<AgentMessage> {
    let results: HashMap<&str, &AgentMessage> = messages.iter().filter(|m| m.role() == Role::Tool).filter_map(|m| m.tool_call_id().map(|id| (id, m))).collect();
    let mut out = Vec::new();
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
                for call in m.tool_calls() {
                    out.push(single_record(Role::Assistant, tool_call_record(call, results.get(call.id.as_str()).copied())));
                }
            } else {
                let lines: Vec<String> = m.tool_calls().iter().map(|c| tool_call_line(&c.name, &c.arguments, results.get(c.id.as_str()).copied())).collect();
                out.extend(chunk(Role::Assistant, &lines.join("\n")));
            }
        }
    }
    out
}

/// What the isolated summary writer reads: the previous summary (if any) plus
/// chronological conversation records, and the active user request as
/// orientation for the first batch.
pub struct SummaryInput {
    pub messages: Vec<AgentMessage>,
    pub active_request: Option<String>,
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
    out.extend(conversation_rows(&rest, true));
    Ok(SummaryInput { messages: out, active_request })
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
