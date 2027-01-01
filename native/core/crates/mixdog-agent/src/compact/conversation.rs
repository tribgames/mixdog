//! The conversation as compaction reads it. Measured, it is the messages a rebuild would replace, at their full size; for
//! recaps, it is user and assistant text (the memory-ingest projection); for a note, that text with bounded runtime rows and
//! one record per tool call.

use std::collections::HashMap;

use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::ContentPart;
use mixdog_core_api::domain::provider::MISSING_TOOL_RESULT;
use mixdog_core_api::domain::provider::Role;
use mixdog_core_api::domain::provider::ToolCall;
use mixdog_js::js_trim;
use mixdog_js::utf16_len;

use super::dropped::Redactor;
use super::fresh::FreshContext;
use super::fresh::split_fresh_source;
use super::history::Material;
use super::ingest::IngestView;
use super::ingest::should_exclude_ingest_message;
use super::messages::is_compact_conversation_row;
use super::messages::latest_actual_user_instruction_index;
use super::messages::pending_task_notification_indexes;
use super::recap::RecapRow;
use super::redact::redact_arguments;
use super::redact::redact_raw_secret_string;
use super::sizes::QUOTE_MAX_CHARS;
use super::text_utils::content_text;
use crate::message::AgentMessage;
use crate::message::Source;
use crate::message::ToolKind;
use crate::project::is_actual_user_instruction;
use crate::project::strip_runtime_user_context;

mod batch_read;
mod old_result;

use batch_read::parse_batch_read_header;
use old_result::REPORT_HEAD_CHARS;
use old_result::REPORT_MAX_CHARS;
use old_result::REPORT_TAIL_CHARS;
pub use old_result::SUMMARY_OLD_RESULT_MAX_CHARS;
use old_result::cut_old_result;
use old_result::reads_files;

/// What the summary reads of runtime conversation rows, but for an agent's report.
const SUMMARY_RUNTIME_ROW_CHARS: usize = 4_000;
/// Isolated summary projection limits for tool arguments and tool results (UTF-16 units).
/// The limit is the size above which a result is offloaded from the conversation; under it the summarizer reads a result
/// as the agent read it, unless it is an old one ([`note_records`]).
pub const SUMMARY_TOOL_MAX_CHARS: usize = crate::offload::DEFAULT_THRESHOLD;
pub const SUMMARY_TOOL_HEAD_CHARS: usize = 34_000;
pub const SUMMARY_TOOL_TAIL_CHARS: usize = 14_000;
/// What a cut read or search keeps, with its lines (UTF-16 units).
const CUT_SEARCH_MAX_CHARS: usize = 8_000;
/// Tool steps at the end of the history a note reads whole: those the work stands in. Older results have been answered.
const WHOLE_RECENT_TOOL_GROUPS: usize = 5;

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

fn excluded(m: &AgentMessage, meta_source: &str) -> bool {
    let text = first_text(&m.message.content);
    should_exclude_ingest_message(&IngestView {
        role: m.role(),
        first_text: &text,
        meta_source,
        skill_body: m.source == Some(Source::Skill),
        has_tool_calls: !m.tool_calls().is_empty(),
        typed: m.typed,
    })
}

/// The runtime wrote it, or it is no part of the conversation: what the memory takes no more than a recap does.
fn should_exclude(m: &AgentMessage) -> bool {
    excluded(m, m.source.map_or("", crate::message_row::source_name))
}

/// A rebuild writes it itself. The work may still stand under what a hook or a loaded skill asked for.
fn rebuilt(m: &AgentMessage) -> bool {
    let by_the_rebuild =
        [Source::TaskNotification, Source::CompactSummary, Source::ActiveTurnContinuation, Source::CompactExecutionRecovery, Source::CompactFileRestore];
    excluded(m, m.source.filter(|source| by_the_rebuild.contains(source)).map_or("", crate::message_row::source_name))
}

/// Whether `m` is a row of the conversation: what a person or the assistant said.
pub(super) fn is_row(m: &AgentMessage) -> bool {
    let said = match m.role() {
        Role::User => is_actual_user_instruction(m) && !is_compact_conversation_row(m),
        role => role == Role::Assistant,
    };
    said && !should_exclude(m)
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
pub(super) fn omitted_before(dropped: &str) -> usize {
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

fn is_error_or_absent_result_body(body: &str) -> bool {
    let trimmed_start = body.trim_start();
    trimmed_start.starts_with("Error:")
        || trimmed_start.starts_with("Error [code")
        || trimmed_start.starts_with("[error")
        || trimmed_start.starts_with("[path absent]")
}

fn tool_record(call: &ToolCall, result: Option<&AgentMessage>, old: bool) -> String {
    let label = tool_call_label(call);
    let args = head_tail_bounded(&serialized_tool_args(&call.arguments), SUMMARY_TOOL_MAX_CHARS, SUMMARY_TOOL_HEAD_CHARS, SUMMARY_TOOL_TAIL_CHARS);
    let (status, body, kind) = project_tool_result(call, result);
    let body = kind.filter(|_| old).and_then(|kind| cut_old_result(&body, kind)).unwrap_or(body);
    format!("[tool call: {label}]\narguments:\n{args}\n[tool result{status}: {label}]\n{body}")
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

/// The records a note is written from where no fork writes it, as `redactor` shows them: user and assistant text, runtime rows
/// and one record per tool call, the results before the newest [`WHOLE_RECENT_TOOL_GROUPS`] steps cut. The previous summary's
/// messages take no part.
pub fn note_records(messages: &[AgentMessage], redactor: &dyn Redactor) -> Vec<String> {
    let shown = redactor.redact(messages.iter().map(crate::message_row::row_of).collect());
    let messages: Vec<AgentMessage> = shown.iter().filter_map(|row| crate::message_row::message_of(row).ok()).collect();
    let results: HashMap<&str, &AgentMessage> = messages.iter().filter(|m| m.role() == Role::Tool).filter_map(|m| m.tool_call_id().map(|id| (id, m))).collect();
    let groups = messages.iter().filter(|m| m.role() == Role::Assistant && !m.tool_calls().is_empty()).count();
    let mut group = 0;
    let mut out = Vec::new();
    for m in &messages {
        let content = js_trim(&content_text(&crate::project::model_content(m))).to_owned();
        if is_compact_conversation_row(m) {
            // A notification can carry a background command's output: it is read redacted like a tool outcome.
            let text = redact_raw_secret_string(&content);
            let text = if text.starts_with("<agent ") {
                head_tail_bounded(&text, REPORT_MAX_CHARS, REPORT_HEAD_CHARS, REPORT_TAIL_CHARS)
            } else {
                bounded(&text, SUMMARY_RUNTIME_ROW_CHARS)
            };
            if !text.is_empty() {
                out.push(format!("RUNTIME: {text}"));
            }
            continue;
        }
        if matches!(m.role(), Role::User | Role::Assistant) && !content.is_empty() && !rebuilt(m) {
            let by = match m.role() {
                Role::Assistant => "ASSISTANT",
                _ if should_exclude(m) => "RUNTIME",
                _ => "USER",
            };
            out.push(format!("{by}: {}", redact_raw_secret_string(&content)));
        }
        if m.role() == Role::Assistant && !m.tool_calls().is_empty() {
            group += 1;
            let old = group + WHOLE_RECENT_TOOL_GROUPS <= groups;
            out.extend(m.tool_calls().iter().map(|call| tool_record(call, results.get(call.id.as_str()).copied(), old)));
        }
    }
    out
}

/// Which message each row of a [`Material`] is of; an answer stands with the call it answers, as in the rebuild.
pub(super) struct Places {
    pub rows: Vec<usize>,
    pub answers: Vec<usize>,
}

/// The rows `live[..until]` as recaps and merges read them, and their places: those of `standing` stay as they are, and the first
/// `apart` stand before their place. `ids` names the stored item of a message id.
pub(super) fn material(
    live: &[AgentMessage],
    until: usize,
    standing: &[usize],
    apart: usize,
    ids: &HashMap<String, String>,
    redactor: &dyn Redactor,
) -> (Material, Places) {
    let mut material = Material::default();
    let mut places = Places { rows: Vec::new(), answers: Vec::new() };
    let (mut met, mut gap) = (0, false);
    let calls = live.iter().enumerate().flat_map(|(at, m)| m.tool_calls().iter().map(move |call| (at, call)));
    let asked: HashMap<&str, usize> = calls.filter(|(_, call)| asks_user(call)).map(|(at, call)| (call.id.as_str(), at)).collect();
    for (at, m) in live.iter().enumerate() {
        let asked_at = m.tool_call_id().filter(|_| m.role() == Role::Tool).and_then(|id| asked.get(id)).copied();
        let answer = asked_at.is_some();
        if asked_at.unwrap_or(at) >= until {
            continue;
        }
        let own = strip_runtime_user_context(m);
        if !answer && !is_row(&own) {
            continue;
        }
        let text = js_trim(&redact_raw_secret_string(&content_text(&own.message.content))).to_owned();
        if text.is_empty() {
            continue;
        }
        if !answer {
            gap |= met <= apart;
            met += 1;
            if standing.contains(&at) {
                gap = true;
                continue;
            }
        }
        let id = m.message_id.as_ref().map_or_else(|| format!("row-{at}"), |id| ids.get(id).unwrap_or(id).clone());
        let ts_ms = m.stored.as_ref().and_then(|row| row.get("meta")?.pointer("/transcript/at")?.as_i64()).unwrap_or(0);
        let row = RecapRow { id, user: answer || m.role() == Role::User, text, ts_ms };
        if let Some(asked_at) = asked_at {
            material.answers.push((material.rows.len(), row));
            places.answers.push(asked_at);
        } else {
            if std::mem::take(&mut gap) && !material.rows.is_empty() {
                material.breaks.push(material.rows.len());
            }
            material.rows.push(row);
            places.rows.push(at);
        }
    }
    // What the session marked sensitive leaves with no request, and a history written before the mark no longer matches.
    let all = material.rows.iter_mut().chain(material.answers.iter_mut().map(|(_, row)| row)).collect::<Vec<_>>();
    let shown =
        redactor.redact(all.iter().map(|row| serde_json::json!({ "role": if row.user { "user" } else { "assistant" }, "content": row.text })).collect());
    for (row, shown) in all.into_iter().zip(shown) {
        if let Some(text) = shown.get("content").and_then(serde_json::Value::as_str) {
            row.text = text.to_owned();
        }
    }
    (material, places)
}

/// What of a conversation a summary can stand in for: everything but the turn input (the latest request and unanswered
/// notifications) and the rows a rebuild writes itself.
pub(super) struct Replaceable {
    /// Tokens of the previous summary.
    pub summary: u64,
    /// Tokens of the messages since, tool results and reasoning at their full size, stored text attachments as their text.
    pub conversation: u64,
    /// Whether it says anything to write from.
    pub readable: bool,
}

/// A transient store error is the error.
pub(super) async fn replaceable(ctx: &FreshContext<'_>, messages: &[AgentMessage]) -> Result<Replaceable, crate::env::CompactError> {
    let source = split_fresh_source(ctx, messages).await;
    let mut rest = without_turn_input(ctx, &source.live, latest_actual_user_instruction_index(&source.live)).await?;
    rest.retain(|m| is_compact_conversation_row(m) || !rebuilt(m));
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
