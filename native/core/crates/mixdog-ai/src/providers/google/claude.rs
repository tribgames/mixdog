use mixdog_core_api::domain::keepalive::TransportKind;
use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::ErrorResponse;
use mixdog_core_api::domain::provider::Exposure;
use mixdog_core_api::domain::provider::ModelRequest;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::StreamEvent;
use mixdog_core_api::domain::provider::WireDecoder;
use mixdog_core_api::domain::provider::WireRequest;
use mixdog_protocol::ProviderId;
use serde_json::Value;
use serde_json::json;

use super::maas::VertexModel;
use super::serving::claude_needs_interleaved_beta;
use super::serving::claude_pricing_model;
use crate::claude_floors;
use crate::providers::anthropic::AnthropicDecoder;
use crate::providers::anthropic::CapsLookup;
use crate::providers::anthropic::THINKING_TOKEN_COUNT;
use crate::providers::anthropic::errors::classify_response;
use crate::providers::anthropic::vertex_body;

/// `VERTEX_ANTHROPIC_VERSION`.
const VERTEX_ANTHROPIC_VERSION: &str = "vertex-2023-10-16";
const INTERLEAVED_THINKING_BETA: &str = "interleaved-thinking-2025-05-14";
/// Vertex's name of Anthropic's tool-search beta (`VERTEX_CLAUDE_BETAS`).
const TOOL_SEARCH_BETA: &str = "tool-search-tool-2025-10-19";

/// `encodeURIComponent(model)` with `@` kept, over the characters a Vertex model id may hold (`MODEL_ID`).
fn path_id(id: &str) -> String {
    id.replace(':', "%3A")
}

/// The HTTP request of a Claude send to the location base `base`.
#[allow(clippy::result_large_err, reason = "Keep the canonical structured failure by value and preserve this contract without an extra boxing allocation")]
pub fn wire(caps: &CapsLookup, request: &ModelRequest, model: &VertexModel, base: &str) -> Result<WireRequest, ProviderError> {
    let (mut body, features) = vertex_body(caps, request, &model.id)?;
    body.shift_remove("model");
    body.insert("anthropic_version".into(), json!(VERTEX_ANTHROPIC_VERSION));
    // `vertexClaudeBetas`: interleaved thinking only for a manual budget with tools on a model that documents it.
    let mut betas = Vec::new();
    let manual = body.get("thinking").and_then(|t| t.get("type")).and_then(Value::as_str) == Some("enabled");
    let tools = body.get("tools").and_then(Value::as_array).is_some_and(|t| !t.is_empty());
    if manual && tools && claude_needs_interleaved_beta(&model.id) {
        betas.push(INTERLEAVED_THINKING_BETA);
    }
    if features.tool_search {
        betas.push(TOOL_SEARCH_BETA);
    }
    if features.thinking_token_count {
        betas.push(THINKING_TOKEN_COUNT);
    }
    if !betas.is_empty() {
        body.insert("anthropic_beta".into(), json!(betas));
    }
    let body = serde_json::to_vec(&body).map_err(|e| {
        let mut err = ProviderError::new(ErrorKind::Unknown, DeliveryState::NotSent);
        err.message = e.to_string();
        err
    })?;
    Ok(WireRequest {
        transport: TransportKind::Http1,
        method: "POST".into(),
        url: format!("{base}/publishers/anthropic/models/{}:streamRawPredict", path_id(&model.id)),
        // Node's spelling (vertex-ai.mjs:483), which undici keeps on the wire.
        headers: vec![("Content-Type".into(), "application/json".into())],
        body,
    })
}

/// Whether `response` refused `wire` for the thinking count it asks for: the count is then off for the model on this route,
/// and the request is to be built again without it.
pub fn refused_thinking_count(response: &ErrorResponse, wire: &WireRequest, model: &VertexModel) -> bool {
    use claude_floors::Feature::ThinkingTokenCount;
    let refused = claude_floors::rejection(response.status, &String::from_utf8_lossy(&response.body)) == Some(ThinkingTokenCount)
        && serde_json::from_slice::<Value>(&wire.body)
            .is_ok_and(|body| body["anthropic_beta"].as_array().is_some_and(|betas| betas.iter().any(|beta| beta == THINKING_TOKEN_COUNT)));
    if refused {
        claude_floors::mark_unsupported(ThinkingTokenCount, "vertex-ai", &model.id);
    }
    refused
}

/// A refused Claude send: Vertex's error body read as Anthropic's (`applyAnthropicErrorContract` over the body text).
pub fn classify(response: &ErrorResponse) -> ProviderError {
    let mut error = classify_response(response);
    // The route words its own refusal (vertex-ai.mjs:497): the status and the first 300 UTF-16 units of the body.
    let text = String::from_utf8_lossy(&response.body);
    error.message = format!("Vertex AI Claude streamRawPredict {}: {}", response.status.unwrap_or(0), mixdog_js::slice_utf16(&text, 300));
    error
}

/// Anthropic's decoder for the model, every turn billed as the requested publisher model at its location.
pub struct ClaudeDecoder {
    inner: AnthropicDecoder,
    pricing_model: String,
}

pub fn decoder(model: &VertexModel, location: &str, known: std::collections::HashSet<String>) -> ClaudeDecoder {
    ClaudeDecoder {
        // `buildAnthropicTurnResult(parsed, { useModel: model })`; the replay is Anthropic's (`createProviderReplay('anthropic', …)`).
        inner: AnthropicDecoder::for_model(ProviderId::from("anthropic"), &model.id).with_known_tools(known),
        pricing_model: claude_pricing_model(&model.id, location),
    }
}

impl ClaudeDecoder {
    fn map(&self, events: Vec<StreamEvent>) -> Vec<StreamEvent> {
        events
            .into_iter()
            .map(|event| match event {
                StreamEvent::Completed { stop, request_ms, .. } => StreamEvent::Completed { stop, pricing_model: Some(self.pricing_model.clone()), request_ms },
                other => other,
            })
            .collect()
    }
}

impl WireDecoder for ClaudeDecoder {
    fn feed(&mut self, unit: &[u8]) -> Result<Vec<StreamEvent>, ProviderError> {
        let events = self.inner.feed(unit)?;
        Ok(self.map(events))
    }

    fn finish(&mut self) -> Result<Vec<StreamEvent>, ProviderError> {
        let events = self.inner.finish()?;
        Ok(self.map(events))
    }

    fn terminal_seen(&self) -> bool {
        self.inner.terminal_seen()
    }

    fn exposure(&self) -> Exposure {
        self.inner.exposure()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use mixdog_core_api::domain::provider::Content;
    use mixdog_core_api::domain::provider::Message;
    use mixdog_core_api::domain::provider::RequestOptions;
    use mixdog_core_api::domain::provider::Role;

    use super::super::maas::vertex_model;
    use super::*;
    use crate::providers::anthropic::ModelCaps;

    #[test]
    fn a_model_that_omits_its_thinking_is_asked_for_the_summary() {
        let caps: CapsLookup = Arc::new(|_: &str| {
            Some(ModelCaps {
                adaptive_thinking: true,
                effort_levels: vec!["low".into(), "high".into()],
                thinking_display_updates: true,
                ..ModelCaps::default()
            })
        });
        let body = |model: &str| -> Value {
            let messages = vec![Message::new(Role::User, Content::Text("go".into()))];
            let request = ModelRequest { model: model.into(), messages, tools: Vec::new(), options: RequestOptions::default() };
            serde_json::from_slice(&wire(&caps, &request, &vertex_model(model).unwrap(), "https://v.invalid").unwrap().body).unwrap()
        };
        let asked = body("claude-opus-5-5");
        assert_eq!(asked["thinking"], json!({ "type": "adaptive", "display": "summarized" }));
        assert_eq!(asked["anthropic_beta"], json!([THINKING_TOKEN_COUNT]), "progress updates need a header this route does not send");
    }
}
