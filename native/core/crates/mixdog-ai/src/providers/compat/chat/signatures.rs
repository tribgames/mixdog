//! The thought signatures of Google's OpenAI-compatible endpoint, `tool_calls[].extra_content.google.thought_signature`
//! (<https://ai.google.dev/gemini-api/docs/thought-signatures>): it signs the first call of a step and refuses a request
//! whose current turn holds a step without one.

use mixdog_core_api::domain::provider::{ModelRequest, Role};
use mixdog_protocol::tool_call_ids::provider_id;
use mixdog_protocol::{JsonObject, JsonValue, ProviderId};
use serde_json::json;

use crate::providers::google::request::SIGNATURE_SENTINEL;
use crate::providers::google::traits::is_gemini_family_model;

/// The replay envelope's key: `{ model, calls: { <provider's call id>: <signature> } }`.
pub(super) const KEY: &str = "thoughtSignatures";

/// The signature a streamed call carries.
pub(super) fn of_call(call: &JsonValue) -> Option<&str> {
    call.pointer("/extra_content/google/thought_signature")?.as_str().filter(|signature| !signature.is_empty())
}

pub(super) fn record(model: &str, calls: JsonObject) -> JsonValue {
    json!({ "model": model, "calls": calls })
}

/// Puts on each call of the lowered `messages` the signature `model` gave it, and the bypass token on a step's first call
/// that has none. Earlier turns are not validated, but take the token too: a step is then the same bytes in every request.
pub(super) fn sign(owner: &ProviderId, request: &ModelRequest, model: &str, messages: &mut [JsonValue]) {
    let family = is_gemini_family_model(model);
    let turns = request.messages.iter().filter(|message| message.role == Role::Assistant && !message.tool_calls.is_empty());
    let lowered = messages.iter_mut().filter_map(|message| message.get_mut("tool_calls")?.as_array_mut());
    for (turn, calls) in turns.zip(lowered) {
        let recorded = turn.replay_for(owner).find_map(|replay| replay.items.get(KEY)).filter(|recorded| recorded["model"] == model);
        for (index, (call, wire)) in turn.tool_calls.iter().zip(calls).enumerate() {
            let own = recorded.and_then(|recorded| recorded["calls"].get(&*provider_id(&call.id))?.as_str());
            if let Some(signature) = own.or((family && index == 0).then_some(SIGNATURE_SENTINEL)) {
                wire["extra_content"] = json!({ "google": { "thought_signature": signature } });
            }
        }
    }
}
