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
    /// `tokens` is the provider's own figure, not an estimate of the blocks.
    pub(super) reported: bool,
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
    let reported = message.reported_reasoning_tokens();
    let tokens = reported.unwrap_or_else(|| blocks.iter().map(|block| input.meter.text_tokens_of(&native_blocks_text(block))).sum());
    Some(Reasoning { blocks, tokens: tokens as f64, reported: reported.is_some() })
}

/// The status row of the reasoning in the context: the turns that hold some, what it takes, and how much of that the provider
/// reported.
pub(super) fn summary(input: &StatusInput<'_>) -> Value {
    let (mut count, mut tokens, mut counted) = (0, 0.0, 0.0);
    for reasoning in input.messages.iter().filter_map(|message| carried(message, input)) {
        count += 1;
        tokens += reasoning.tokens;
        counted += if reasoning.reported { reasoning.tokens } else { 0.0 };
    }
    json!({ "count": count, "tokens": num(tokens), "countedTokens": num(counted) })
}
