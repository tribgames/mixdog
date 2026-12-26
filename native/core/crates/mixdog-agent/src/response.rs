//! One provider response folded from a stream, stop-reason vocabulary, the
//! assistant messages committed from it, and the termination classification.

use mixdog_core_api::domain::provider::AccountRouting;
use mixdog_core_api::domain::provider::ProviderReplay;
use mixdog_core_api::domain::provider::ProviderState;
use mixdog_core_api::domain::provider::ServedBy;
use mixdog_core_api::domain::provider::StopReason;
use mixdog_core_api::domain::provider::StreamEvent;
use mixdog_core_api::domain::provider::ToolCall;
use mixdog_core_api::domain::provider::Usage;
use mixdog_protocol::JsonValue;

use crate::message::AgentMessage;
use crate::repair::ToolCallIds;

/// A completed (or recovered) provider turn.
#[derive(Clone, Debug, Default)]
pub struct ModelResponse {
    pub model: String,
    pub content: String,
    pub reasoning: String,
    pub tool_calls: Vec<ToolCall>,
    pub stop: Option<StopReason>,
    pub usage: Usage,
    pub replay: Vec<ProviderReplay>,
    /// Extended-thinking blocks of a turn without a block replay (Node `thinkingBlocks`); the committed message
    /// echoes them only when no replay or ordered block list stands for them (`assistantEchoFields`).
    pub thinking_blocks: Option<JsonValue>,
    /// Provider-native blocks (server tool use) kept verbatim.
    pub server_blocks: Vec<JsonValue>,
    pub truncated: bool,
    /// The stream was cut after text the owner could not withdraw.
    pub stream_cut: bool,
    /// Runtime notice delivered after this turn's tool results.
    pub recovery_notice: Option<AgentMessage>,
    /// What history stores when `content` is an aggregate of earlier segments.
    pub history_content: Option<String>,
    /// The whole report when the ask carried earlier answers.
    pub report_content: Option<String>,
    pub max_output_recovery_attempts: Option<u32>,
    /// The session's provider state as the provider left it (Node writes
    /// `opts.providerState` back); `None` when the request did not change it.
    /// The run stores it as the pending state for the next request.
    pub provider_state: Option<ProviderState>,
    /// Node's result `providerMetadata` (Anthropic's `anthropicFallbacks`), from `StreamEvent::ProviderMetadata`: the
    /// committed assistant turn keeps it (`assistantEchoFields`).
    pub provider_metadata: Option<JsonValue>,
    /// Node's result `hasThinkingContent` / `contentBlockTypes` (Anthropic), from `StreamEvent::ContentSummary`;
    /// `None` for a provider that states no summary.
    pub content_summary: Option<(bool, Vec<String>)>,
    /// The request's wall time as the usage ledger measured it (Node
    /// `result.response.usageDurationMs`), from `Completed.request_ms`; `None`
    /// when the send was not accounted, and the loop's own clock stands in.
    pub request_ms: Option<u64>,
    /// The roster account that served the answer (Node `providerMetadata.accountRouting`).
    pub account_routing: Option<AccountRouting>,
    /// The provider and the model the request was made to ([`ResponseBuilder::asked_of`]).
    pub served_by: Option<ServedBy>,
}

impl ModelResponse {
    pub fn has_content(&self) -> bool {
        !mixdog_js::js_trim(&self.content).is_empty()
    }

    /// The text history stores for this response.
    pub fn history_text(&self) -> &str {
        self.history_content.as_deref().unwrap_or(&self.content)
    }
}

/// Folds stream events into a [`ModelResponse`]. Deltas are hints; the folded
/// result is the truth.
pub struct ResponseBuilder {
    response: ModelResponse,
    ids: ToolCallIds,
    completed: bool,
}

impl ResponseBuilder {
    pub fn new(model: &str, ids: ToolCallIds) -> Self {
        Self { response: ModelResponse { model: model.to_owned(), ..ModelResponse::default() }, ids, completed: false }
    }

    /// The answer is `provider`'s to a request for `model`: the turn it becomes says who can read its reasoning.
    pub fn asked_of(mut self, provider: &str, model: &str) -> Self {
        self.response.served_by = Some(ServedBy { provider: provider.to_owned(), model: model.to_owned() });
        self
    }

    pub fn push(&mut self, event: StreamEvent) {
        let response = &mut self.response;
        match event {
            StreamEvent::TextDelta(text) => response.content.push_str(&text),
            StreamEvent::ReasoningDelta(text) => response.reasoning.push_str(&text),
            StreamEvent::ReasoningReplay(replay) => response.replay.push(replay),
            StreamEvent::FinalContent(text) => response.content = text,
            StreamEvent::ReturnedCalls(mut calls) => {
                // A call that also ran live keeps the id it was resolved to then.
                self.ids.resolve_all(&mut calls);
                response.tool_calls = calls;
            }
            StreamEvent::ThinkingBlocks(blocks) => response.thinking_blocks = Some(blocks),
            StreamEvent::ToolCallDone(mut call) => {
                self.ids.resolve(&mut call);
                response.tool_calls.push(call);
            }
            StreamEvent::Usage(usage) => response.usage = usage,
            StreamEvent::ProviderState(state) => response.provider_state = Some(state),
            StreamEvent::ServedModel(model) => response.model = model,
            StreamEvent::ProviderMetadata(metadata) => response.provider_metadata = Some(metadata),
            StreamEvent::AccountRouting(routing) => response.account_routing = Some(routing),
            StreamEvent::ContentSummary { has_thinking, block_types } => response.content_summary = Some((has_thinking, block_types)),
            StreamEvent::ServerToolBlock(block) => response.server_blocks.push(block),
            StreamEvent::Completed { stop, request_ms, .. } => {
                response.stop = stop;
                response.request_ms = request_ms;
                self.completed = true;
            }
            StreamEvent::ItemStart { .. }
            | StreamEvent::ProgressDelta(_)
            | StreamEvent::ToolCallStart { .. }
            | StreamEvent::ToolCallIdRenamed { .. }
            | StreamEvent::ToolCallArgsDelta { .. }
            | StreamEvent::Refusal(_)
            | StreamEvent::Citation(_)
            | StreamEvent::ProviderKeepalive
            | StreamEvent::Notice { .. }
            | StreamEvent::ResponseId(_)
            | StreamEvent::AccountStage(_)
            | StreamEvent::WireRerouted(_)
            | StreamEvent::OutputStarted
            | StreamEvent::Progress(_)
            | StreamEvent::ThinkingTokens(_)
            | StreamEvent::ReasoningHeld(_)
            | StreamEvent::ReasoningRedacted
            | StreamEvent::ChunkProgress(_) => {}
        }
    }

    pub fn completed(&self) -> bool {
        self.completed
    }

    pub fn so_far(&self) -> &ModelResponse {
        &self.response
    }

    pub fn finish(self) -> ModelResponse {
        self.response
    }
}

// ---------------------------------------------------------------------------
// Stop-reason vocabulary
// ---------------------------------------------------------------------------

/// The provider-neutral spelling of a stop reason (used in runtime prompts).
pub fn stop_text(stop: &StopReason) -> String {
    match stop {
        StopReason::EndTurn => "end_turn".into(),
        StopReason::ToolUse => "tool_use".into(),
        StopReason::MaxTokens => "max_tokens".into(),
        StopReason::StopSequence => "stop_sequence".into(),
        StopReason::ContentFilter => "content_filter".into(),
        StopReason::Refusal => "refusal".into(),
        StopReason::ContinueTurn => "end_turn_false".into(),
        StopReason::Other(value) => value.clone(),
    }
}

/// True output ceilings. `pause_turn` is a provider-controlled pause and
/// `OTHER` is opaque; neither is a token-cap continuation.
pub fn is_output_limit(stop: Option<&StopReason>) -> bool {
    match stop {
        Some(StopReason::MaxTokens) => true,
        Some(StopReason::Other(value)) => matches!(mixdog_js::js_trim(value).to_ascii_lowercase().as_str(), "length" | "max_tokens" | "max_output_tokens"),
        _ => false,
    }
}

/// Stops that signal the turn was cut short mid-synthesis (empty-turn nudge
/// semantics); wider than [`is_output_limit`].
pub fn is_incomplete(stop: Option<&StopReason>) -> bool {
    match stop {
        Some(StopReason::MaxTokens) => true,
        Some(StopReason::Other(value)) => {
            matches!(value.as_str(), "pause_turn" | "max_tokens" | "length" | "MAX_TOKENS" | "OTHER")
        }
        _ => false,
    }
}

/// The provider said the turn is over: `end_turn`, or the `stop` chat wires call it. A filter, a cut, a tool stop with no call
/// and a response that names no reason are not that.
pub fn ends_turn(stop: Option<&StopReason>) -> bool {
    match stop {
        Some(StopReason::EndTurn) => true,
        Some(StopReason::Other(value)) => value == "stop",
        _ => false,
    }
}

/// A provider-declared continuation: the provider intends to keep sampling
/// inside the same user turn. Structural only.
pub fn continuation_signal(stop: Option<&StopReason>) -> Option<&'static str> {
    match stop {
        Some(StopReason::ContinueTurn) => Some("end_turn_false"),
        Some(StopReason::Other(value)) if mixdog_js::js_trim(value).eq_ignore_ascii_case("pause_turn") => Some("pause_turn"),
        _ => None,
    }
}

/// Why a loop ended without an answer, so the owner can promote an empty or cut
/// finish to an explicit error instead of a silent "completed".
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Termination {
    Refusal,
    Truncated,
    Empty,
    /// Not abnormal: nobody asked the turn anything ([`crate::notice_turn::NoticeTurn`]) and the model ended it with nothing to
    /// say. It leaves no message, and the last answer before it stands.
    Quiet,
}

/// `hidden_agent`: hidden roles legitimately end with text-only or empty turns.
pub fn classify_termination(response: &ModelResponse, hidden_agent: bool) -> Option<Termination> {
    let has_content = response.has_content() || !mixdog_js::js_trim(&response.reasoning).is_empty();
    let stop = response.stop.as_ref();
    if matches!(stop, Some(StopReason::Refusal)) {
        return Some(Termination::Refusal);
    }
    if is_output_limit(stop) || (!has_content && is_incomplete(stop)) {
        return Some(Termination::Truncated);
    }
    if !has_content && !hidden_agent {
        return Some(Termination::Empty);
    }
    None
}

// ---------------------------------------------------------------------------
// Assistant messages
// ---------------------------------------------------------------------------

fn echo(message: &mut AgentMessage, response: &ModelResponse, keep_blocks: bool) {
    for replay in &response.replay {
        message.message.push_replay(replay.clone());
    }
    // Native blocks exist only in this list and are order-bound; a complete
    // provider replay already holds every block, so it wins.
    if keep_blocks && response.replay.is_empty() && !response.server_blocks.is_empty() {
        message.message.assistant_blocks = Some(JsonValue::Array(response.server_blocks.clone()));
    }
    if response.replay.is_empty() && message.message.assistant_blocks.is_none() {
        message.message.thinking_blocks = response.thinking_blocks.clone();
    }
    if !response.reasoning.is_empty() {
        message.reasoning = Some(response.reasoning.clone());
    }
    message.provider_metadata = response.provider_metadata.clone().filter(JsonValue::is_object);
    // `recordServingAccount`: the message stores which account served it (`providerMetadata.accountRouting`).
    if let Some(routing) = &response.account_routing {
        let mut row = serde_json::Map::new();
        row.insert("provider".into(), routing.provider.clone().into());
        row.insert("accountId".into(), routing.account_id.clone().into());
        if let Some(session) = &routing.session_account_id {
            row.insert("sessionAccountId".into(), session.clone().into());
        }
        record_metadata(message, "accountRouting", JsonValue::Object(row));
    }
    let recorded = !message.message.provider_replay().is_empty()
        || message.message.thinking_blocks.is_some()
        || message.message.assistant_blocks.is_some()
        || message.provider_metadata.as_ref().is_some_and(|metadata| metadata.get("gemini").is_some());
    if let Some(served) = response.served_by.as_ref().filter(|_| recorded) {
        record_metadata(message, "servedBy", serde_json::json!({ "provider": served.provider, "model": served.model }));
    }
    if let Some(tokens) = kept_reasoning_tokens(message, &response.usage) {
        record_metadata(message, "reasoningTokens", tokens.into());
    }
}

/// What the provider reported of the reasoning `message` keeps in a form that is sent back whole: signed thinking and
/// encrypted reasoning items take in a later request what they took to write. `None` where the report is not of this one
/// call.
fn kept_reasoning_tokens(message: &AgentMessage, usage: &Usage) -> Option<u64> {
    let whole = |items: &JsonValue| {
        let kind = |block: &JsonValue| matches!(block["type"].as_str(), Some("thinking" | "redacted_thinking" | "reasoning"));
        items.as_array().is_some_and(|blocks| blocks.iter().any(kind))
    };
    let native = [message.message.thinking_blocks.as_ref(), message.message.assistant_blocks.as_ref()];
    let kept = message.message.provider_replay().iter().map(|replay| &replay.items).chain(native.into_iter().flatten()).any(whole);
    let (tokens, complete) = crate::run::reasoning_usage(usage);
    // A report of none beside reasoning that is there says nothing of its size.
    tokens.filter(|tokens| kept && complete && *tokens > 0 && !crate::compact::pressure::counts_a_turn(usage))
}

fn record_metadata(message: &mut AgentMessage, key: &str, value: JsonValue) {
    let mut metadata = match message.provider_metadata.take() {
        Some(JsonValue::Object(map)) => map,
        _ => serde_json::Map::new(),
    };
    metadata.insert(key.to_owned(), value);
    message.provider_metadata = Some(JsonValue::Object(metadata));
}

/// The intermediate (no client tool call) assistant turn: max-output partials,
/// refusal narration, provider continuations, the terminal turn committed
/// before a steering drain. `None` when nothing is committable.
pub fn intermediate_message(response: &ModelResponse) -> Option<AgentMessage> {
    let keep_blocks = response.tool_calls.is_empty();
    let blocks = keep_blocks && response.replay.is_empty() && !response.server_blocks.is_empty();
    if response.content.is_empty() && response.reasoning.is_empty() && response.replay.is_empty() && response.thinking_blocks.is_none() && !blocks {
        return None;
    }
    let mut message = AgentMessage::assistant(response.content.clone(), Vec::new());
    echo(&mut message, response, keep_blocks);
    message.stop_reason = response.stop.clone();
    Some(message)
}

/// The tool-call assistant turn. Its call list stays authoritative.
pub fn tool_call_message(response: &ModelResponse) -> AgentMessage {
    let mut message = AgentMessage::assistant(response.content.clone(), response.tool_calls.clone());
    echo(&mut message, response, true);
    message
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_limit_and_incomplete_vocabulary() {
        assert!(is_output_limit(Some(&StopReason::MaxTokens)));
        assert!(is_output_limit(Some(&StopReason::Other(" Length ".into()))));
        assert!(!is_output_limit(Some(&StopReason::Other("pause_turn".into()))));
        assert!(is_incomplete(Some(&StopReason::Other("pause_turn".into()))));
        assert!(!is_incomplete(Some(&StopReason::Other("other".into()))));
        assert_eq!(continuation_signal(Some(&StopReason::Other("pause_turn".into()))), Some("pause_turn"));
    }

    #[test]
    fn the_ledgers_request_time_rides_the_terminal_event() {
        let fold = |request_ms| {
            let mut builder = ResponseBuilder::new("m", ToolCallIds::new(&[]));
            builder.push(StreamEvent::Completed { stop: None, pricing_model: None, request_ms });
            builder.finish().request_ms
        };
        assert_eq!(fold(Some(1_250)), Some(1_250));
        assert_eq!(fold(None), None);
    }

    #[test]
    fn termination_follows_content_and_stop() {
        let empty = ModelResponse::default();
        assert_eq!(classify_termination(&empty, false), Some(Termination::Empty));
        assert_eq!(classify_termination(&empty, true), None);
        let cut = ModelResponse { content: "x".into(), stop: Some(StopReason::MaxTokens), ..ModelResponse::default() };
        assert_eq!(classify_termination(&cut, false), Some(Termination::Truncated));
    }

    /// The thinking blocks of an Anthropic turn whose call leaked reach the assistant message that holds the call, and the
    /// final content the Responses collector returns replaces the streamed text.
    #[test]
    fn thinking_blocks_and_a_final_content_reach_the_committed_message() {
        let blocks = serde_json::json!([{ "type": "thinking", "thinking": "hm", "signature": "sig" }]);
        let mut builder = ResponseBuilder::new("m", ToolCallIds::new(&[]));
        builder.push(StreamEvent::TextDelta(String::new()));
        builder.push(StreamEvent::FinalContent("the visible answer".to_owned()));
        builder.push(StreamEvent::ThinkingBlocks(blocks.clone()));
        let response = builder.finish();
        assert_eq!(response.content, "the visible answer");
        let call =
            ToolCall { id: "toolu_leaked_0123456789abcdef".into(), name: "read".into(), arguments: serde_json::json!({ "path": "a" }), native_type: None };
        let message = tool_call_message(&ModelResponse { tool_calls: vec![call], ..response });
        assert_eq!(message.message.thinking_blocks.as_ref(), Some(&blocks));
    }

    /// The turn the loop commits from an answer Anthropic's server-side fallback served keeps the fallback record.
    #[test]
    fn a_fallback_answer_commits_its_fallback_record() {
        use mixdog_core_api::domain::provider::Content;
        let record = serde_json::json!({ "anthropicFallbacks": [{ "from": "claude-a", "to": "claude-b" }] });
        let mut builder = ResponseBuilder::new("m1", ToolCallIds::new(&[]));
        builder.push(StreamEvent::TextDelta("Hello".into()));
        builder.push(StreamEvent::ProviderMetadata(record.clone()));
        let message = intermediate_message(&builder.finish()).expect("a committed turn");
        assert_eq!(message.provider_metadata.as_ref(), Some(&record));
        assert_eq!(message.message.content, Content::Text("Hello".to_owned().into()));
    }

    /// What the provider reported of a call's reasoning is stored on the turn that holds the reasoning, and only there.
    #[test]
    fn the_reported_reasoning_tokens_are_stored_on_the_turn_that_keeps_the_reasoning() {
        let stored = |items: JsonValue, raw: JsonValue| {
            let mut builder = ResponseBuilder::new("m1", ToolCallIds::new(&[]));
            builder.push(StreamEvent::TextDelta("hi".into()));
            builder.push(StreamEvent::ReasoningReplay(ProviderReplay { owner: "anthropic".into(), items }));
            builder.push(StreamEvent::Usage(Usage { output_tokens: 90, raw: Some(raw), ..Usage::default() }));
            let row = crate::message_row::row_of(&intermediate_message(&builder.finish()).unwrap());
            crate::message_row::message_of(&row).unwrap().reported_reasoning_tokens()
        };
        let signed = serde_json::json!([{ "type": "thinking", "thinking": "", "signature": "s" }, { "type": "text", "text": "hi" }]);
        let reported = serde_json::json!({ "output_tokens_details": { "thinking_tokens": 41 } });
        assert_eq!(stored(signed.clone(), reported.clone()), Some(41));
        assert_eq!(stored(serde_json::json!([{ "type": "text", "text": "hi" }]), reported), None, "nothing of it stays in the context");
        assert_eq!(stored(signed.clone(), serde_json::json!({})), None, "a provider that reports none");
        let whole_turn = serde_json::json!({ "thinking_tokens": 900, "input_tokens_scope": "turn" });
        assert_eq!(stored(signed, whole_turn), None, "the sum of a turn's calls is no call's figure");
    }

    /// What the route had taken of the audio and video stays on the answer's row, for the send after a restart.
    #[test]
    fn the_media_a_route_took_is_stored_on_the_answer_and_read_back_from_its_row() {
        let taken = serde_json::json!({ "route": "openai/m1", "files": [["audio", "a.wav", 52]] });
        let mut builder = ResponseBuilder::new("m1", ToolCallIds::new(&[]));
        builder.push(StreamEvent::TextDelta("hi".into()));
        builder.push(StreamEvent::ProviderMetadata(serde_json::json!({ "media": taken })));
        let row = crate::message_row::row_of(&intermediate_message(&builder.finish()).unwrap());
        assert_eq!(crate::message_row::message_of(&row).unwrap().wire().media_taken, Some(taken));
    }

    /// The account that served an answer is stored on the message and read back for the next send.
    #[test]
    fn the_serving_key_is_stored_on_the_message_and_read_back_for_the_next_send() {
        let served = AccountRouting { provider: "anthropic".into(), account_id: "acct-2".into(), session_account_id: Some("acct-1".into()) };
        let mut builder = ResponseBuilder::new("m1", ToolCallIds::new(&[]));
        builder.push(StreamEvent::TextDelta("hi".into()));
        builder.push(StreamEvent::AccountRouting(served.clone()));
        let message = intermediate_message(&builder.finish()).unwrap();
        let stored = &message.provider_metadata.as_ref().unwrap()["accountRouting"];
        assert_eq!(
            (stored["provider"].as_str(), stored["accountId"].as_str(), stored["sessionAccountId"].as_str()),
            (Some("anthropic"), Some("acct-2"), Some("acct-1"))
        );
        assert_eq!(message.wire().account_routing, Some(served));
    }
}
