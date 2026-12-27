//! The `setup` tool's voice actions (the voice toggle and the `voice` entry of the features
//! status), on the same toggle the Built-in card uses.

use serde_json::{Value, json};

use super::setup::VoiceSetup;

/// The same toggle the Built-in card uses, then the state read back. `error` is the last warning or
/// failure the toggle reported (none: null); whether the state is the one asked for is the setup
/// dispatcher's to judge.
pub async fn voice_toggle_answer(setup: &VoiceSetup, enabled: bool) -> Value {
    let result = setup.toggle(Some(enabled)).await;
    match setup.status().await {
        Ok(status) => json!({"status": status, "error": result.notice_error()}),
        Err(err) => json!({"status": {"enabled": setup.is_enabled()}, "error": result.notice_error().unwrap_or(err.detail)}),
    }
}
