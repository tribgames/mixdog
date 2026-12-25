//! Whether Node's `restoreTranscriptRange` shows any row for a stored message, over every role.
//! One call per message; the thread projection's typed facts and the compaction check of
//! what a dropped message would show answer from the same rules.

use std::collections::HashMap;

use mixdog_js::js_trim;
use mixdog_js::to_number;
use serde_json::Value;

use super::is_room_row;
use super::js::str_of;
use super::js::truthy;
use super::user_row;
use super::user_text::UserText;
use super::user_text::tool_result_text;
use crate::tool_visibility::is_hidden_tool_item;
use crate::tool_visibility::is_task_wait;

/// `restoredContentText`.
fn content_text(message: &Value) -> String {
    match message.get("content") {
        Some(Value::String(text)) => text.clone(),
        other => tool_result_text(other),
    }
}

/// A `meta.transcript.completion` that `restoredTranscriptMetadata` keeps: a status and a
/// finite elapsed time.
fn completion(value: &Value) -> Option<&str> {
    let status = value.get("status")?.as_str().filter(|s| !s.is_empty())?;
    to_number(value.get("elapsedMs")?).is_finite().then_some(status)
}

fn is_context_ack(message: &Value) -> bool {
    str_of(message.get("meta").unwrap_or(&Value::Null), "source") == Some("context-ack")
        && message.get("content").and_then(Value::as_str).is_some_and(|c| js_trim(c) == ".")
        && !message.get("toolCalls").is_some_and(Value::is_array)
}

fn calls(message: &Value) -> &[Value] {
    match message.get("tool_calls").or_else(|| message.get("toolCalls")) {
        Some(Value::Array(list)) => list,
        _ => &[],
    }
}

fn call_name(call: &Value) -> String {
    let name = call.pointer("/function/name").filter(|n| truthy(Some(n))).or_else(|| call.get("name").filter(|n| truthy(Some(n))));
    let name = name.map(mixdog_js::value_to_string).unwrap_or_default();
    let name = js_trim(&name);
    if name.is_empty() { "tool".to_owned() } else { name.to_owned() }
}

fn call_args(call: &Value) -> Option<Value> {
    let args = call.pointer("/function/arguments").filter(|a| !a.is_null()).or_else(|| call.get("arguments"))?;
    Some(match args {
        Value::String(text) => serde_json::from_str(text).unwrap_or_else(|_| args.clone()),
        other => other.clone(),
    })
}

/// Whether the core took the skill `call` of `message` loads for no built-in one as the call was made (`skillShown`).
fn skill_shown(message: &Value, call: &Value) -> bool {
    let marks = message.pointer("/meta/transcript/provisionalToolCalls");
    let mark = call.get("id").and_then(Value::as_str).and_then(|id| marks?.get(id)?.get("skillShown"));
    mark == Some(&Value::Bool(true))
}

/// A call the transcript draws a card for (`restoredToolCallItems` and
/// `isTranscriptHiddenToolItem`): control tools, task waits, built-in skill loads, and
/// skill calls without a result (pending or interrupted without a tool record) not marked [`skill_shown`]
/// show no card, judged from the normalized call identity (`call_tool` unwrapped).
fn call_shown(message: &Value, call: &Value, results: &HashMap<String, String>) -> bool {
    let name = call_name(call);
    let args = call_args(call);
    let (target_name, target_args) = crate::tool_visibility::call_display_identity(&name, args.as_ref());
    if crate::tool_visibility::is_hidden_control_tool_name(&target_name) {
        return false;
    }
    if is_task_wait(&target_name, target_args.as_ref()) {
        return false;
    }
    let result = call.get("id").and_then(Value::as_str).and_then(|id| results.get(id)).filter(|result| !js_trim(result).is_empty());
    match result {
        Some(result) => !is_hidden_tool_item(&target_name, result),
        None => !crate::tool_visibility::is_skill_tool_name(&target_name) || skill_shown(message, call),
    }
}

/// The message's reply text row, its tool cards, or the failed ends and switches it records.
fn assistant_shown(message: &Value, results: &HashMap<String, String>) -> bool {
    !js_trim(&content_text(message)).is_empty() || calls(message).iter().any(|call| call_shown(message, call, results))
}

/// The ends and switches `restoreTranscriptRange` adds for any role.
fn events_shown(message: &Value) -> bool {
    if let Some(Value::Array(previous)) = message.pointer("/meta/transcript/previousCompletions")
        && previous.iter().any(|value| value.is_object() && completion(value).is_some())
    {
        return true;
    }
    if message.pointer("/meta/transcript/completion").filter(|c| c.is_object()).and_then(completion) == Some("failed") {
        return true;
    }
    let list = |key: &str| -> Vec<&Value> {
        match message.pointer(&format!("/meta/{key}")) {
            Some(Value::Array(list)) => list.iter().collect(),
            _ => Vec::new(),
        }
    };
    let has = |boundary: &Value, key: &str| truthy(boundary.get(key));
    list("sessionInheritances").iter().any(|b| has(b, "sessionId") && has(b, "provider") && has(b, "modelId"))
        || list("modelSwitches").iter().any(|b| has(b, "provider") && has(b, "modelId"))
        || list("workflowSwitches").iter().any(|b| has(b, "to"))
        || list("orchestrationModeSwitches").iter().any(|b| has(b, "to"))
}

/// Whether Node's restore shows a row for `message`. A tool message makes no row of its own
/// (its result fills the call's card); `results` maps call ids to their result text.
pub fn message_shown(message: &Value, text: &mut UserText<'_>, results: &HashMap<String, String>) -> bool {
    if is_room_row(message) {
        return true;
    }
    let body = match message.get("role").and_then(Value::as_str) {
        Some("user") => user_row(message, text).is_visible(),
        Some("assistant") if !is_context_ack(message) => assistant_shown(message, results),
        _ => false,
    };
    body || events_shown(message)
}

/// `message_shown` for each of `messages`, results taken from the tool messages themselves.
pub fn messages_shown(messages: &[Value], text: &mut UserText<'_>) -> Vec<bool> {
    let mut results = HashMap::new();
    for message in messages {
        if message.get("role").and_then(Value::as_str) != Some("tool") {
            continue;
        }
        let id = match message.get("tool_call_id") {
            Some(Value::String(id)) if !id.is_empty() => id.as_str(),
            _ => message.get("toolCallId").and_then(Value::as_str).unwrap_or(""),
        };
        if !id.is_empty() {
            results.insert(id.to_owned(), content_text(message));
        }
    }
    messages.iter().map(|message| message_shown(message, text, &results)).collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::NoParts;
    use super::super::user_text::UserText;
    use super::messages_shown;

    fn assistant_call(id: &str, name: &str) -> serde_json::Value {
        json!({
            "role": "assistant",
            "content": "",
            "toolCalls": [{ "id": id, "name": name, "arguments": { "name": "docx" } }],
        })
    }

    fn tool_result(id: &str, content: &str) -> serde_json::Value {
        json!({ "role": "tool", "tool_call_id": id, "content": content })
    }

    #[test]
    fn skill_call_hides_until_a_non_builtin_result_arrives() {
        let mut text = UserText::new(&NoParts);
        // Pending or interrupted without a tool result: hidden.
        assert_eq!(messages_shown(&[assistant_call("s1", "Skill")], &mut text), vec![false]);
        // Built-in skill load: hidden.
        assert_eq!(messages_shown(&[assistant_call("s2", "Skill"), tool_result("s2", "Loaded built-in skill: docx")], &mut text), vec![false, false]);
        // User skill load: shown.
        assert_eq!(messages_shown(&[assistant_call("s3", "Skill"), tool_result("s3", "Loaded skill: notes")], &mut text), vec![true, false]);
        // Failed skill load: shown.
        assert_eq!(messages_shown(&[assistant_call("s4", "skill_view"), tool_result("s4", "Error: skill not found")], &mut text), vec![true, false]);
        // Non-skill pending call stays shown.
        assert_eq!(messages_shown(&[assistant_call("r1", "read")], &mut text), vec![true]);
    }

    #[test]
    fn a_skill_call_marked_shown_as_it_was_made_shows_without_a_result() {
        let mut text = UserText::new(&NoParts);
        let marked = |id: &str| {
            let mut message = assistant_call("s1", "Skill");
            message["meta"] = json!({ "transcript": { "provisionalToolCalls": { id: { "itemId": "call:s1", "skillShown": true } } } });
            message
        };
        assert_eq!(messages_shown(&[marked("s1")], &mut text), vec![true]);
        assert_eq!(messages_shown(&[marked("other")], &mut text), vec![false]);
        assert_eq!(messages_shown(&[marked("s1"), tool_result("s1", "Loaded skill: notes")], &mut text), vec![true, false]);
        assert_eq!(messages_shown(&[marked("s1"), tool_result("s1", "Loaded built-in skill: docx")], &mut text), vec![false, false], "the result decides");
    }

    #[test]
    fn bridged_call_tool_skill_and_control_presence_uses_target_identity() {
        let mut text = UserText::new(&NoParts);
        let bridged = |id: &str, target: &str, arguments: serde_json::Value| {
            json!({
                "role": "assistant",
                "content": "",
                "toolCalls": [{ "id": id, "name": "call_tool", "arguments": { "name": target, "arguments": arguments } }],
            })
        };
        assert_eq!(messages_shown(&[bridged("bs1", "Skill", json!({ "name": "pdf" }))], &mut text), vec![false]);
        assert_eq!(
            messages_shown(&[bridged("bs2", "Skill", json!({ "name": "pdf" })), tool_result("bs2", "Loaded built-in skill: pdf")], &mut text),
            vec![false, false]
        );
        assert_eq!(
            messages_shown(&[bridged("bs3", "Skill", json!({ "name": "mine" })), tool_result("bs3", "Loaded skill: mine")], &mut text),
            vec![true, false]
        );
        assert_eq!(
            messages_shown(&[bridged("bs4", "Skill", json!({ "name": "bad" })), tool_result("bs4", "Error: unknown skill")], &mut text),
            vec![true, false]
        );
        assert_eq!(messages_shown(&[bridged("bt1", "todo", json!({ "op": "view" }))], &mut text), vec![false]);
        assert_eq!(messages_shown(&[bridged("bw1", "task", json!({ "action": "wait" }))], &mut text), vec![false]);
    }
}
