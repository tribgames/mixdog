//! The reasoning a request carries of the turns in its context, and what it takes there.

use serde_json::Value;
use serde_json::json;

use super::StatusInput;
use super::num;
use super::or;
use super::string_or_empty;
use crate::compact::estimate::is_reasoning_block;
use crate::compact::estimate::native_blocks_text;
use crate::message::AgentMessage;

/// The reasoning one turn puts into the request.
pub(super) struct Reasoning {
    pub(super) blocks: Vec<Value>,
    pub(super) tokens: f64,
    pub(super) source: ReasoningSource,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum ReasoningSource {
    /// The provider's own figure.
    Reported,
    /// Estimated in the provider's tokens, by the length of the sealed copies.
    Sealed,
    /// Estimated by the text of the blocks.
    Text,
}

/// Whether requests to `provider` replay the envelopes of `owner`: both routes of a first-party family share one wire.
fn replays(provider: &str, owner: &str) -> bool {
    match owner {
        "anthropic" => matches!(provider, "anthropic" | "anthropic-oauth"),
        "openai-responses" => matches!(provider, "openai" | "openai-oauth"),
        _ => provider == owner,
    }
}

/// The reasoning blocks of the turn's recorded provider form: an envelope of blocks stands for the native lists. `reads`: the
/// envelope owners the request replays.
fn recorded(message: &AgentMessage, reads: impl Fn(&str) -> bool) -> Vec<Value> {
    let of = |items: Option<&Value>| -> Vec<Value> {
        items.and_then(Value::as_array).into_iter().flatten().filter(|block| is_reasoning_block(block)).cloned().collect()
    };
    if let Some(replay) = message.message.provider_replay().iter().find(|replay| replay.items.is_array() && reads(replay.owner.as_str())) {
        return of(Some(&replay.items));
    }
    let gemini = message.provider_metadata.as_ref().and_then(|metadata| metadata.pointer("/gemini/thoughtParts"));
    [message.message.thinking_blocks.as_ref(), message.message.assistant_blocks.as_ref(), gemini].into_iter().flat_map(of).collect()
}

/// What the reasoning of a turn takes, by the length of the sealed copy each of its blocks holds; `None` when one holds none.
/// Measured on turns whose reasoning the provider reported: 3,900 of Claude Opus 5.6 (within 10% per session) and 190 of GPT-6.3,
/// whose sealed copy is mostly not its reasoning (within 40%, where its length alone says thirty times too much).
fn sealed_tokens(provider: &str, blocks: &[Value]) -> Option<u64> {
    let openai = matches!(provider, "openai" | "openai-oauth");
    let (per_character, per_block, per_turn) = if openai { (0.055, 225.0, 0.0) } else { (0.285, 385.0, 132.0) };
    let characters = |block: &Value| {
        let key = match block.get("type").and_then(Value::as_str)? {
            "thinking" => "signature",
            "redacted_thinking" => "data",
            "reasoning" if openai => "encrypted_content",
            _ => return None,
        };
        block.get(key).and_then(Value::as_str).filter(|sealed| !sealed.is_empty()).map(str::len)
    };
    let sealed = blocks.iter().map(characters).sum::<Option<usize>>()?;
    Some((sealed as f64 * per_character - blocks.len() as f64 * per_block + per_turn).max(0.0).round() as u64)
}

/// What the session's next request carries of the reasoning `message` recorded; `None` when that is nothing.
pub(super) fn carried(message: &AgentMessage, input: &StatusInput<'_>) -> Option<Reasoning> {
    let provider = string_or_empty(or(input.session.get("provider"), Some(&json!(input.route.provider))));
    let model = string_or_empty(or(input.session.get("model"), Some(&json!(input.route.model))));
    if !message.sends_reasoning_to(&provider, &model) {
        return None;
    }
    let blocks = recorded(message, |owner| message.names_its_server() || replays(&provider, owner));
    if blocks.is_empty() {
        return None;
    }
    let reported = message.reported_reasoning_tokens().map(|tokens| (tokens, ReasoningSource::Reported));
    let sealed = || sealed_tokens(&provider, &blocks).map(|tokens| (tokens, ReasoningSource::Sealed));
    let text = || (blocks.iter().map(|block| input.meter.text_tokens_of(&native_blocks_text(block))).sum(), ReasoningSource::Text);
    let (tokens, source) = reported.or_else(sealed).unwrap_or_else(text);
    Some(Reasoning { blocks, tokens: tokens as f64, source })
}

/// The status row of the reasoning in the context: the turns that hold some, what it takes, and how much of that the provider
/// reported.
pub(super) fn summary(input: &StatusInput<'_>) -> Value {
    let (mut count, mut tokens, mut counted) = (0, 0.0, 0.0);
    for reasoning in input.messages.iter().filter_map(|message| carried(message, input)) {
        count += 1;
        tokens += reasoning.tokens;
        counted += if reasoning.source == ReasoningSource::Reported { reasoning.tokens } else { 0.0 };
    }
    json!({ "count": count, "tokens": num(tokens), "countedTokens": num(counted) })
}
