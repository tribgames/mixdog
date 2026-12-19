//! What tests compare: transcripts and requests as lines.

use super::*;

/// One line per message: role, source, calls or call id, text.
pub(super) fn dump(messages: &[AgentMessage]) -> Vec<String> {
    messages
        .iter()
        .map(|m| {
            let role = format!("{:?}", m.role()).to_lowercase();
            let source = m.source.map(|s| format!("<{s:?}>")).unwrap_or_default();
            let calls: Vec<String> = m.tool_calls().iter().map(|c| format!("{}#{}", c.name, c.id)).collect();
            let id = m.tool_call_id().map(|i| format!("#{i}")).unwrap_or_default();
            let kind = m.tool_kind.map(|k| format!("({k:?})")).unwrap_or_default();
            let calls = if calls.is_empty() { String::new() } else { format!("[{}]", calls.join(",")) };
            format!("{role}{source}{id}{kind}{calls}:{}", m.text())
        })
        .collect()
}

pub(super) fn wire_dump(request: &ModelRequest) -> Vec<String> {
    request
        .messages
        .iter()
        .map(|m| match &m.content {
            Content::Text(t) => format!("{:?}:{t}", m.role),
            Content::Parts(_) => format!("{:?}:<parts>", m.role),
        })
        .collect()
}

pub(super) fn wire_role(message: &AgentMessage) -> &'static str {
    use mixdog_core_api::domain::provider::Role;
    match message.role() {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        other => panic!("a role the recording has none of: {other:?}"),
    }
}
