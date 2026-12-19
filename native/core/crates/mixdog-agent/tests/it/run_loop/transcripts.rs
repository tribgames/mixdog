//! Transcripts and settings a test starts from.

use super::*;

pub(super) fn compact_settings() -> CompactSettings {
    CompactSettings { auto: true, context_window: Some(1_000), token_calibration: 1.0, ..CompactSettings::default() }
}

pub(super) fn eleven_messages() -> Vec<AgentMessage> {
    let mut messages: Vec<AgentMessage> = (0..10).map(|i| AgentMessage::user(format!("m{i}"))).collect();
    messages.push(AgentMessage::user("latest"));
    messages
}

pub(super) fn system_message(text: &str) -> AgentMessage {
    use mixdog_core_api::domain::provider::{Content, Message, Role};
    AgentMessage::new(Message::new(Role::System, Content::Text(text.to_owned().into())))
}
