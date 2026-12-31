//! Which transcript messages are conversation, what text they contribute, and
//! the stable identity of each. Only real prose is kept: human prompts and
//! model replies, never tool traces, synthetic rows, summaries or runtime
//! notifications. Every rule under-strips rather than delete a person's own
//! words.

use mixdog_js::{JsRegex, js_trim, value_to_string};
use mixdog_protocol::message_class::is_typed;
use std::borrow::Cow;
use std::sync::LazyLock;

use serde_json::Value;
use sha2::{Digest, Sha256};

const LEADING_NAMED_SECTIONS: [&str; 3] = ["Project Instructions", "Additional context", "Prefetch"];

static SESSION_BLOCK: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^# Session\n(?:(?:Cwd|Model|Workflow): [^\n]*\n)+(?:\n|$)", ""));

/// `user` / `assistant` for the roles kept from a transcript; None for any other.
pub fn normalize_ingest_role(role: Option<&Value>) -> Option<&'static str> {
    let raw = js_trim(&role.filter(|r| !r.is_null()).map(value_to_string).unwrap_or_default()).to_lowercase();
    match raw.as_str() {
        "user" | "human" => Some("user"),
        "assistant" | "ai" | "model" => Some("assistant"),
        _ => None,
    }
}

/// The first textual block of a message content field.
fn first_text_content(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(items)) => {
            for item in items {
                if let Some(text) = item.as_str() {
                    return text.to_owned();
                }
                if item.get("type").and_then(Value::as_str) == Some("text")
                    && let Some(text) = item.get("text").and_then(Value::as_str)
                {
                    return text.to_owned();
                }
            }
            String::new()
        }
        _ => String::new(),
    }
}

/// Every textual block of a message content field, newline-joined.
pub fn all_text_content(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::String(text) => text.as_str(),
                _ if item.get("type").and_then(Value::as_str) == Some("text") => item.get("text").and_then(Value::as_str).unwrap_or_default(),
                _ => "",
            })
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

pub use mixdog_js::truthy_opt as truthy;

/// `m.ts ?? m.timestamp`.
pub fn raw_ts(message: &Value) -> Option<&Value> {
    message.get("ts").filter(|v| !v.is_null()).or_else(|| message.get("timestamp"))
}

/// JS `String(number)` for the integer-valued numbers timestamps are.
fn number_string(value: &serde_json::Number) -> String {
    match value.as_f64() {
        Some(n) if n.fract() == 0.0 && n.abs() < 1e21 && !value.is_i64() && !value.is_u64() => format!("{}", n as i128),
        _ => value.to_string(),
    }
}

fn tool_identity_ids(message: &Value) -> Vec<String> {
    let mut ids = Vec::new();
    if let Some(calls) = message.get("toolCalls").and_then(Value::as_array) {
        for call in calls {
            if truthy(call.get("id")) {
                ids.push(value_to_string(&call["id"]));
            }
        }
    }
    if truthy(message.get("toolCallId")) {
        ids.push(value_to_string(&message["toolCallId"]));
    }
    ids
}

/// A content-derived source reference for a session message, so a re-insert is
/// idempotent across compaction re-indexing. The identity hashes only durable
/// fields: role, tool ids, the message's original timestamp when it has one,
/// and the shaped content. An untimestamped message folds in its ordinal so
/// genuine textual repeats stay distinct rows.
pub fn stable_session_source_ref(session_id: &str, message: &Value, role: &str, content: &str, ordinal: usize) -> String {
    let original_ts = match raw_ts(message) {
        Some(Value::Number(n)) => number_string(n),
        Some(Value::String(text)) if !js_trim(text).is_empty() => text.clone(),
        _ => String::new(),
    };
    let ordinal_part = if original_ts.is_empty() { ordinal.to_string() } else { String::new() };
    let identity = [role, &original_ts, &ordinal_part, &tool_identity_ids(message).join(","), content].join("\u{0}");
    let digest = Sha256::digest(identity.as_bytes());
    let hex: String = digest.iter().take(12).map(|byte| format!("{byte:02x}")).collect();
    format!("session:{session_id}:{hex}")
}

/// `# <heading>\n<body>` at the very start, up to the next `# ` line or the end.
fn strip_leading_named_section(text: &str, heading: &str) -> String {
    let marker = format!("# {heading}\n");
    let Some(rest) = text.strip_prefix(&marker) else {
        return text.trim_start_matches('\n').to_owned();
    };
    let remaining = rest.find("\n# ").map_or("", |at| &rest[at..]);
    remaining.trim_start_matches('\n').to_owned()
}

fn strip_user_turn_prefix_envelopes(text: &str) -> String {
    let mut out = match SESSION_BLOCK.find(text) {
        Some(block) => format!("{}{}", &text[..block.start], &text[block.end..]),
        None => text.to_owned(),
    };
    for heading in LEADING_NAMED_SECTIONS {
        out = strip_leading_named_section(&out, heading);
    }
    out.strip_prefix("# Task\n").map_or(out.clone(), str::to_owned)
}

/// The prose of one message: its text blocks, never tool traces. A user
/// message loses the deterministic prefix envelopes the session manager adds; what a person typed is theirs whole.
pub fn session_message_content_for_ingest(message: &Value) -> String {
    let base = all_text_content(message.get("content"));
    if base.is_empty() {
        return base;
    }
    if normalize_ingest_role(message.get("role")) == Some("user") && !is_typed(message) {
        return strip_user_turn_prefix_envelopes(&base);
    }
    base
}

/// `projectSessionMessagesForIngest`: what Node's memory proxy hands the memory runtime for `ingest_session`
/// (`memory-runtime-proxy/tool-wire.mjs`): the conversation rows only, each its role, its prose and the identity
/// fields the stable source reference reads. The ingest then shapes the projected rows once more, as Node's runtime does.
pub fn project_session_messages_for_ingest(messages: &Value) -> Vec<Value> {
    messages.as_array().into_iter().flatten().filter_map(memory_row).collect()
}

/// [`conversation_row`] of a message memory takes; `None` for one it keeps out.
pub(crate) fn memory_row(message: &Value) -> Option<Value> {
    let message = without_runtime_context(message);
    if should_exclude_ingest_message(&message) { None } else { shaped_row(&message) }
}

/// The key naming a row's stored item, beside the row's own fields: what both ways into memory and a conversation match by.
pub const ITEM_ID: &str = "itemId";

pub fn with_item_id(mut row: Value, id: &str) -> Value {
    if let Some(fields) = row.as_object_mut() {
        fields.insert(ITEM_ID.into(), Value::String(id.to_owned()));
    }
    row
}

pub fn item_id(row: &Value) -> Option<&str> {
    row.get(ITEM_ID).and_then(Value::as_str).filter(|id| !id.is_empty())
}

/// A user or assistant row as memory holds it, whichever way it gets there (the session's own ingest, and every line
/// of the watched transcript): its words, and what says who wrote them and when. `None` for any other row and for one
/// without words.
pub fn conversation_row(message: &Value) -> Option<Value> {
    shaped_row(&without_runtime_context(message))
}

fn shaped_row(message: &Value) -> Option<Value> {
    let fields = message.as_object()?;
    let role = normalize_ingest_role(fields.get("role"))?;
    let content = session_message_content_for_ingest(message);
    if js_trim(&content).is_empty() {
        return None;
    }
    let mut next = serde_json::Map::new();
    next.insert("role".into(), Value::String(role.into()));
    next.insert("content".into(), Value::String(content));
    for key in ["ts", "timestamp", ITEM_ID] {
        if let Some(value) = fields.get(key) {
            next.insert(key.into(), value.clone());
        }
    }
    if truthy(fields.get("toolCallId")) {
        next.insert("toolCallId".into(), fields["toolCallId"].clone());
    }
    if let Some(calls) = fields.get("toolCalls").and_then(Value::as_array) {
        let ids: Vec<Value> = calls.iter().filter(|call| truthy(call.get("id"))).map(|call| serde_json::json!({ "id": call["id"] })).collect();
        if !ids.is_empty() {
            next.insert("toolCalls".into(), Value::Array(ids));
        }
    }
    let mut transcript = serde_json::Map::new();
    for key in [mixdog_protocol::message_class::TYPED, "at", "messageId"] {
        if let Some(value) = message.get("meta").and_then(|meta| meta.get("transcript")).and_then(|transcript| transcript.get(key)) {
            transcript.insert(key.into(), value.clone());
        }
    }
    let mut meta = serde_json::Map::new();
    if let Some(source) = source_of(message) {
        meta.insert("source".into(), Value::String(source.into()));
    }
    if !transcript.is_empty() {
        meta.insert("transcript".into(), Value::Object(transcript));
    }
    if !meta.is_empty() {
        next.insert("meta".into(), Value::Object(meta));
    }
    Some(Value::Object(next))
}

/// When the message was written or sent, in ms: its own `ts`/`timestamp` (seconds, ms or a date string), else the time
/// its row records (`meta.transcript.at`).
pub fn row_time_ms(message: &Value) -> Option<i64> {
    let own = match raw_ts(message) {
        Some(Value::Number(n)) => n.as_f64().map(|n| (if n < 1e12 { n * 1000.0 } else { n }) as i64),
        Some(Value::String(text)) => Some(mixdog_js::time::date_parse(text)).filter(|at| at.is_finite()).map(|at| at as i64),
        _ => None,
    };
    own.or_else(|| message.pointer("/meta/transcript/at").and_then(Value::as_i64))
}

/// The row without the reminders the runtime put around its words (`meta.runtimeUserContext`): the transcript holds
/// the words alone, and a row that differs from it would be stored a second time.
pub fn without_runtime_context(message: &Value) -> Cow<'_, Value> {
    if message.pointer("/meta/runtimeUserContext").is_none() {
        return Cow::Borrowed(message);
    }
    let Ok(decoded) = mixdog_agent::message_row::message_of(message) else { return Cow::Borrowed(message) };
    let stripped = mixdog_agent::message_row::row_of(&mixdog_agent::project::strip_runtime_user_context(&decoded));
    let mut row = message.clone();
    row["content"] = stripped["content"].clone();
    Cow::Owned(row)
}

/// What a row says it comes from. A Goal's prompt taken into a running turn is stored as a steered row; its entry's mode
/// still names it.
fn source_of(message: &Value) -> Option<&str> {
    let goal = message.pointer("/meta/transcript/goalEntry").and_then(Value::as_str);
    goal.or_else(|| mixdog_protocol::message_class::meta_source(message))
}

/// The row as the shared ingest predicate reads it.
pub fn should_exclude_ingest_message(message: &Value) -> bool {
    use mixdog_agent::compact::ingest::{IngestView, should_exclude_ingest_message as excluded};
    use mixdog_core_api::domain::provider::Role;
    if message.get("memoryEligible") == Some(&Value::Bool(false)) {
        return true;
    }
    let role = match normalize_ingest_role(message.get("role")) {
        Some("user") => Role::User,
        Some("assistant") => Role::Assistant,
        _ => return !message.is_object(),
    };
    let meta_source = source_of(message).unwrap_or_default();
    if meta_source == "memory-cycle" {
        return true;
    }
    let first_text = first_text_content(message.get("content"));
    excluded(&IngestView {
        role,
        first_text: &first_text,
        meta_source,
        skill_body: meta_source == "skill",
        has_tool_calls: message.get("toolCalls").is_some_and(Value::is_array),
        typed: is_typed(message),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::should_exclude_ingest_message;

    /// A skill body never reaches memory as the user's words, whichever form its `meta` takes (the bare source, or the
    /// object a sent-tail stamp makes of it) and whatever its text says.
    #[test]
    fn a_skill_body_is_kept_out_of_memory_in_either_meta_form() {
        for meta in [json!("skill"), json!({ "source": "skill", "sentRequestTail": true })] {
            for content in ["<skill>\n<name>demo</name>\nSteps.\n</skill>", "Steps."] {
                let row = json!({ "role": "user", "content": content, "meta": meta });
                assert!(should_exclude_ingest_message(&row), "{row}");
            }
        }
        assert!(!should_exclude_ingest_message(&json!({ "role": "user", "content": "Steps." })));
    }

    /// Nor does what a hook or the runtime said under a hook's source.
    #[test]
    fn a_hook_row_is_kept_out_of_memory_in_either_meta_form() {
        for meta in [json!("hook"), json!({ "source": "hook", "sentRequestTail": true })] {
            for content in ["<system-reminder>\n2 todo steps are open.\n</system-reminder>", "Stop hook: run the tests"] {
                let row = json!({ "role": "user", "content": content, "meta": meta });
                assert!(should_exclude_ingest_message(&row), "{row}");
                assert!(super::project_session_messages_for_ingest(&json!([row])).is_empty());
            }
        }
    }

    /// The session's own ingest reads the model context, where the runtime's reminders ride a person's words.
    #[test]
    fn a_reminder_around_typed_words_is_not_ingested() {
        let suffix = "\n\n<system-reminder>\n# Current Time\n</system-reminder>";
        let row = json!({ "role": "user", "content": format!("run it{suffix}"), "meta": { "runtimeUserContext": { "prefix": "", "suffix": suffix } } });
        assert_eq!(super::project_session_messages_for_ingest(&json!([row])), [json!({ "role": "user", "content": "run it" })]);
    }

    #[test]
    fn memory_cycle_and_ineligible_messages_are_excluded() {
        assert!(should_exclude_ingest_message(&json!({ "role": "user", "content": "Length target: about 60", "memoryEligible": false })));
        assert!(should_exclude_ingest_message(&json!({ "role": "user", "content": "Length target: about 60", "meta": { "source": "memory-cycle" } })));
    }
}
