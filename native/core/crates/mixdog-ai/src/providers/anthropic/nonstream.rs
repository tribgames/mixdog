use mixdog_core_api::domain::provider::ProviderReplay;
use mixdog_core_api::domain::provider::StreamEvent;
use mixdog_core_api::domain::provider::ToolCall;
use mixdog_protocol::ProviderId;
use serde_json::Value;
use serde_json::json;

use super::decoder::NATIVE_CALL_TYPES;
use super::decoder::NATIVE_RESULT_TYPES;
use super::decoder::UsageAcc;
use super::decoder::fallback_record;
use super::decoder::stop_reason;
use super::decoder::update_shows;
use super::replay_blocks;

/// `MAX_NON_STREAMING_TOKENS`: the largest `max_tokens` the API takes without streaming.
const MAX_NON_STREAMING_TOKENS: u64 = 64_000;

/// `PROVIDER_NONSTREAM_TOTAL_TIMEOUT_MS` in seconds, as the SDK writes it into `X-Stainless-Timeout`.
pub(super) const TIMEOUT_SECONDS: &str = "300";

/// The streaming body as the non-streaming one: `stream` false in its place, `max_tokens` (and a thinking budget)
/// capped. `None` for a body that is not a JSON object.
pub(super) fn body(streaming: &[u8]) -> Option<Vec<u8>> {
    let mut body: serde_json::Map<String, Value> = serde_json::from_slice(streaming).ok()?;
    body.insert("stream".into(), Value::Bool(false));
    if body.get("max_tokens").and_then(Value::as_f64).is_some_and(|max| max > MAX_NON_STREAMING_TOKENS as f64) {
        body.insert("max_tokens".into(), json!(MAX_NON_STREAMING_TOKENS));
        if let Some(thinking) = body.get_mut("thinking").and_then(Value::as_object_mut)
            && let Some(budget) = thinking.get("budget_tokens").and_then(Value::as_f64).filter(|b| *b > 0.0)
        {
            thinking.insert("budget_tokens".into(), json!(budget.min((MAX_NON_STREAMING_TOKENS - 1) as f64) as u64));
        }
    }
    serde_json::to_vec(&body).ok()
}

fn tool_call(block: &Value) -> StreamEvent {
    StreamEvent::ToolCallDone(ToolCall {
        id: block.get("id").and_then(Value::as_str).unwrap_or("").to_owned(),
        name: block.get("name").and_then(Value::as_str).unwrap_or("").to_owned(),
        arguments: block.get("input").filter(|i| i.is_object()).cloned().unwrap_or_else(|| json!({})),
        native_type: None,
    })
}

/// `relays_updates`: the request was sent asking for progress updates ([`super::betas::sent_display_updates`]).
pub(super) fn events(owner: &ProviderId, requested: &str, message: &Value, relays_updates: bool) -> Vec<StreamEvent> {
    let blocks: Vec<Value> = message.get("content").and_then(Value::as_array).cloned().unwrap_or_default();
    let kind = |block: &Value| block.get("type").and_then(Value::as_str).unwrap_or("").to_owned();
    let fallbacks: Vec<(Value, String)> = blocks.iter().filter_map(fallback_record).collect();
    let mut out = Vec::new();
    let model = fallbacks
        .last()
        .map(|(_, to)| to.clone())
        .or_else(|| message.get("model").and_then(Value::as_str).filter(|m| !m.is_empty()).map(str::to_owned))
        .unwrap_or_else(|| requested.to_owned());
    if model != requested {
        out.push(StreamEvent::ServedModel(model));
    }
    let field = |block: &Value, name: &str| block.get(name).and_then(Value::as_str).unwrap_or("").to_owned();
    let note = |block: &Value| Some(field(block, "thinking")).filter(|text| relays_updates && kind(block) == "thinking" && update_shows(text));
    if !relays_updates {
        let reasoning: Vec<String> = blocks.iter().filter(|b| kind(b) == "thinking").map(|b| field(b, "thinking")).filter(|text| !text.is_empty()).collect();
        if !reasoning.is_empty() {
            out.push(StreamEvent::ReasoningDelta(reasoning.join("\n\n")));
        }
    }
    if blocks.iter().any(|block| note(block).is_some()) {
        // The text too as it would stream, among the notes: what is shown of a reply with notes is what its deltas showed.
        let mut after = None;
        for block in &blocks {
            if let Some(text) = note(block) {
                out.push(StreamEvent::ProgressDelta(if after.is_some() { format!("\n\n{text}") } else { text }));
                after = Some("note");
            } else if kind(block) == "text" {
                let text = field(block, "text");
                if text.is_empty() {
                    continue;
                }
                if after == Some("note") {
                    out.push(StreamEvent::ProgressDelta("\n\n".to_owned()));
                }
                out.push(StreamEvent::TextDelta(text));
                after = Some("text");
            } else if kind(block) == "tool_use" {
                out.push(tool_call(block));
            }
        }
    } else {
        let text: String = blocks.iter().filter(|b| kind(b) == "text").map(|b| field(b, "text")).collect();
        if !text.is_empty() {
            // The whole text at once: no text delta streamed (`onTextDelta` is not called).
            out.push(StreamEvent::FinalContent(text));
        }
        out.extend(blocks.iter().filter(|b| kind(b) == "tool_use").map(tool_call));
    }
    let replayable = replay_blocks::sanitize(&blocks, &mut |_, _| {});
    let thinking: Vec<Value> = replayable.iter().filter(|b| replay_blocks::is_thinking(b)).cloned().collect();
    if !thinking.is_empty() {
        out.push(StreamEvent::ThinkingBlocks(Value::Array(thinking)));
    }
    // The native server-tool blocks, as the streamed turn reports them (`ServerToolBlock`).
    for block in replayable.iter().filter(|b| NATIVE_CALL_TYPES.contains(&kind(b).as_str()) || NATIVE_RESULT_TYPES.contains(&kind(b).as_str())) {
        out.push(StreamEvent::ServerToolBlock(block.clone()));
    }
    out.push(StreamEvent::ReasoningReplay(ProviderReplay { owner: owner.clone(), items: Value::Array(replayable) }));
    let mut usage = UsageAcc::default();
    usage.update(message.get("usage").unwrap_or(&Value::Null));
    out.push(StreamEvent::Usage(usage.usage()));
    if !fallbacks.is_empty() {
        let records: Vec<Value> = fallbacks.into_iter().map(|(record, _)| record).collect();
        out.push(StreamEvent::ProviderMetadata(json!({ "anthropicFallbacks": records })));
    }
    out.push(StreamEvent::ContentSummary {
        has_thinking: blocks.iter().any(replay_blocks::is_thinking),
        block_types: blocks.iter().map(kind).filter(|k| !k.is_empty()).collect(),
    });
    out.push(StreamEvent::Completed { pricing_model: None, request_ms: None, stop: stop_reason(message.get("stop_reason").and_then(Value::as_str)) });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_whole_answer_tells_its_reasoning_unless_the_blocks_are_notes() {
        let message = json!({ "model": "m", "stop_reason": "end_turn", "content": [
            { "type": "thinking", "thinking": "First.", "signature": "a" },
            { "type": "thinking", "thinking": "", "signature": "b" },
            { "type": "text", "text": "Answer." },
            { "type": "thinking", "thinking": "Second.", "signature": "c" },
        ] });
        let reasoning = |relays: bool| -> Vec<String> {
            events(&ProviderId::from("anthropic"), "m", &message, relays)
                .into_iter()
                .filter_map(|event| if let StreamEvent::ReasoningDelta(text) = event { Some(text) } else { None })
                .collect()
        };
        assert_eq!(reasoning(false), ["First.\n\nSecond."]);
        assert!(reasoning(true).is_empty(), "progress updates are shown as such");
    }
}
