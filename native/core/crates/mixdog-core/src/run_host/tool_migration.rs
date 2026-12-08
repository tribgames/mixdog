use mixdog_agent::compact::pressure::invalidate_provider_context_baseline;
use mixdog_agent::env::Clock;
use mixdog_agent::message::AgentMessage;
use mixdog_core_api::domain::provider::Role;
use mixdog_store::schema::record::HeaderChange;
use serde_json::{Value, json};

use super::thinking_binding::rebind_to_changed_prefix;
use super::tool_exposure::TOOL_SURFACE_MIGRATION_INTENT;

fn set(change: &mut HeaderChange, key: &str, value: Value) {
    change.unset.retain(|k| k != key);
    change.set.insert(key.to_owned(), value);
}

fn unset(change: &mut HeaderChange, key: &str) {
    change.set.shift_remove(key);
    if !change.unset.iter().any(|k| k == key) {
        change.unset.push(key.to_owned());
    }
}

/// `invalidateForToolSurfaceMigration`: everything measured against the previous tool surface.
pub fn invalidate_for_tool_surface_migration(clock: &dyn Clock) -> HeaderChange {
    let mut change = HeaderChange::default();
    unset(&mut change, "providerState");
    let baseline = invalidate_provider_context_baseline();
    for (key, value) in baseline.set {
        set(&mut change, &key, value);
    }
    for key in baseline.unset {
        unset(&mut change, &key);
    }
    set(&mut change, "updatedAt", json!(clock.now_ms()));
    change
}

/// A session whose surface was re-applied outside a request: its header change, and the rebound
/// transcript when there is one to rebind.
pub struct Migrated {
    pub change: HeaderChange,
    /// The transcript with the stored thinking stripped (an open tool round ended first), `None`
    /// when it is left as it is.
    pub messages: Option<Vec<Value>>,
}

pub fn mark_tool_surface_migrated(clock: &dyn Clock, intent: Option<&str>, transcript: Option<&[Value]>) -> Migrated {
    let mut change = invalidate_for_tool_surface_migration(clock);
    set(&mut change, "pendingCacheBreakIntent", json!(intent.unwrap_or(TOOL_SURFACE_MIGRATION_INTENT)));
    let messages = transcript.map(rebind_to_changed_prefix).filter(|(_, changed)| *changed).map(|(rows, _)| rows);
    Migrated { change, messages }
}

/// `hasUnansweredToolCalls`: the latest assistant tool turn still waits for a result, which is not a
/// safe boundary to migrate at.
pub fn has_unanswered_tool_calls(messages: &[Value]) -> bool {
    let Some(index) = messages.iter().rposition(|m| {
        m.get("role").and_then(Value::as_str) == Some("assistant") && m.get("toolCalls").and_then(Value::as_array).is_some_and(|c| !c.is_empty())
    }) else {
        return false;
    };
    let answered: Vec<&str> = messages[index + 1..]
        .iter()
        .filter(|m| m.get("role").and_then(Value::as_str) == Some("tool"))
        .filter_map(|m| m.get("toolCallId").and_then(Value::as_str))
        .collect();
    messages[index]["toolCalls"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|call| call.get("id").and_then(Value::as_str).filter(|id| !id.is_empty()).is_some_and(|id| !answered.contains(&id)))
}

/// `hasUnansweredToolCalls` directly over [`AgentMessage`]s: scans backwards from the tail without
/// decoding or cloning transcript rows.
pub fn has_unanswered_tool_calls_messages(messages: &[AgentMessage]) -> bool {
    let Some(index) = messages.iter().rposition(|m| m.message.role == Role::Assistant && !m.message.tool_calls.is_empty()) else {
        return false;
    };
    let tail = &messages[index + 1..];
    messages[index]
        .message
        .tool_calls
        .iter()
        .filter(|call| !call.id.is_empty())
        .any(|call| !tail.iter().any(|m| m.message.role == Role::Tool && m.message.tool_call_id.as_deref() == Some(call.id.as_str())))
}

#[cfg(test)]
mod tests {
    use mixdog_core_api::domain::provider::{Content, Message, ToolCall};

    use super::*;

    fn user_msg(text: &str) -> AgentMessage {
        AgentMessage::user(text)
    }

    fn assistant_text(text: &str) -> AgentMessage {
        AgentMessage::new(Message::new(Role::Assistant, Content::Text(text.into())))
    }

    fn assistant_calls(ids: &[&str]) -> AgentMessage {
        let mut msg = Message::new(Role::Assistant, Content::Text(String::new().into()));
        msg.tool_calls = ids
            .iter()
            .map(|id| ToolCall { id: (*id).to_owned(), name: "read".to_owned(), arguments: json!({}), native_type: None })
            .collect();
        AgentMessage::new(msg)
    }

    fn tool_result(id: Option<&str>) -> AgentMessage {
        let mut msg = Message::new(Role::Tool, Content::Text("ok".into()));
        msg.tool_call_id = id.map(str::to_owned);
        AgentMessage::new(msg)
    }

    fn assert_matches_rows(messages: &[AgentMessage], expected: bool) {
        let rows: Vec<Value> = messages.iter().map(super::super::message_row::row_of).collect();
        assert_eq!(has_unanswered_tool_calls(&rows), expected);
        assert_eq!(has_unanswered_tool_calls_messages(messages), expected);
    }

    #[test]
    fn tail_only_has_unanswered_tool_calls_matches_full_row_semantics_across_multi_turn_histories() {
        assert_matches_rows(&[], false);
        assert_matches_rows(&[user_msg("hi"), assistant_text("hello")], false);

        // Single turn with answered calls.
        assert_matches_rows(&[user_msg("go"), assistant_calls(&["c1", "c2"]), tool_result(Some("c1")), tool_result(Some("c2"))], false);

        // Single turn with one call still waiting.
        assert_matches_rows(&[user_msg("go"), assistant_calls(&["c1", "c2"]), tool_result(Some("c1"))], true);

        // Multi-turn history: an older unanswered call is superseded by a newer answered assistant tool turn.
        assert_matches_rows(
            &[
                user_msg("turn 1"),
                assistant_calls(&["old_unanswered"]),
                user_msg("turn 2"),
                assistant_calls(&["c3", "c4"]),
                tool_result(Some("c4")),
                tool_result(Some("c3")),
                assistant_text("done"),
            ],
            false,
        );

        // Multi-turn history: earlier turns answered, latest assistant tool turn still pending.
        assert_matches_rows(
            &[
                user_msg("turn 1"),
                assistant_calls(&["c1"]),
                tool_result(Some("c1")),
                assistant_text("ok"),
                user_msg("turn 2"),
                assistant_calls(&["c2", "c3"]),
                tool_result(Some("c2")),
                tool_result(None),
            ],
            true,
        );

        // Empty tool-call ids do not count as unanswered (matches JS/row_of predicate).
        assert_matches_rows(&[user_msg("go"), assistant_calls(&["", "c1"]), tool_result(Some("c1"))], false);
    }
}
