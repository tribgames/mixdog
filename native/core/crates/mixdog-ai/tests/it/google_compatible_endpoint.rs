//! Tool conversations of a custom provider that points at Google's OpenAI-compatible endpoint. Google returns the thought
//! signature of a step's first call in `tool_calls[].extra_content.google.thought_signature` and refuses the next request
//! without it (<https://ai.google.dev/gemini-api/docs/thought-signatures>); a call it did not sign takes the documented
//! bypass token. No other endpoint is sent the field.

use std::sync::Arc;

use mixdog_ai::providers::compat::chat::CustomReplay;
use mixdog_ai::providers::custom::chat_codec;
use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::Message;
use mixdog_core_api::domain::provider::ModelRequest;
use mixdog_core_api::domain::provider::ProviderReplay;
use mixdog_core_api::domain::provider::RequestOptions;
use mixdog_core_api::domain::provider::Role;
use mixdog_core_api::domain::provider::StreamEvent;
use mixdog_core_api::domain::provider::ToolCall;
use mixdog_core_api::domain::provider::WireCodec;
use serde_json::Value;
use serde_json::json;

const GOOGLE: &str = "https://generativelanguage.googleapis.com/v1beta/openai/";
const NEON: &str = "models/gemini-4-neon";
const BYPASS: &str = "skip_thought_signature_validator";

/// Two parallel calls as the endpoint streams them: each whole in its own chunk, without an `index`, the first one signed.
const PARALLEL_CALLS: &str = concat!(
    r#"data: {"choices":[{"delta":{"role":"assistant","tool_calls":[{"extra_content":{"google":{"thought_signature":"sig-A"}},"function":{"arguments":"{\"city\":\"Paris\"}","name":"get_weather"},"id":"call_1","type":"function"}]},"index":0}],"model":"gemini-4-neon"}"#,
    "\n\n",
    r#"data: {"choices":[{"delta":{"role":"assistant","tool_calls":[{"function":{"arguments":"{\"city\":\"Tokyo\"}","name":"get_weather"},"id":"call_2","type":"function"}]},"index":0}],"model":"gemini-4-neon"}"#,
    "\n\n",
    r#"data: {"choices":[{"delta":{"role":"assistant"},"finish_reason":"stop","index":0}],"model":"gemini-4-neon"}"#,
    "\n\ndata: [DONE]\n\n",
);

fn codec(base_url: &str, replays_reasoning: bool) -> Arc<dyn WireCodec> {
    chat_codec("custom-abc", base_url, CustomReplay(Arc::new(move |_| replays_reasoning)))
}

fn text(role: Role, text: &str) -> Message {
    Message::new(role, Content::Text(text.into()))
}

fn request(model: &str, messages: Vec<Message>) -> ModelRequest {
    ModelRequest { model: model.into(), messages, tools: vec![], options: RequestOptions::default() }
}

/// The turn a streamed reply becomes, and the results that answer its calls.
fn answered(codec: &dyn WireCodec, model: &str, sse: &str) -> Vec<Message> {
    let mut decoder = codec.decoder(&request(model, vec![text(Role::User, "Weather?")]));
    let mut events = decoder.feed(sse.as_bytes()).expect("decodes");
    events.extend(decoder.finish().expect("finishes"));
    let mut turn = text(Role::Assistant, "");
    for event in events {
        match event {
            StreamEvent::ToolCallDone(call) => turn.tool_calls.push(call),
            StreamEvent::ReasoningReplay(replay) => turn.push_replay(replay),
            _ => {}
        }
    }
    with_results(turn)
}

/// A step that called `ids`, recorded without a signature.
fn unsigned_step(ids: &[&str]) -> Vec<Message> {
    let mut turn = text(Role::Assistant, "");
    turn.tool_calls = ids.iter().map(|id| ToolCall { id: (*id).into(), name: "get_weather".into(), arguments: json!({}), native_type: None }).collect();
    with_results(turn)
}

fn with_results(turn: Message) -> Vec<Message> {
    let results = turn.tool_calls.iter().map(|call| {
        let mut result = text(Role::Tool, "sunny");
        result.tool_call_id = Some(call.id.clone());
        result
    });
    let mut out: Vec<Message> = results.collect();
    out.insert(0, turn);
    out
}

fn conversation(steps: Vec<Vec<Message>>) -> Vec<Message> {
    std::iter::once(text(Role::User, "Weather?")).chain(steps.into_iter().flatten()).collect()
}

fn encoded(codec: &dyn WireCodec, model: &str, messages: Vec<Message>) -> Value {
    serde_json::from_slice(&codec.encode(&request(model, messages)).expect("encodes").body).expect("a JSON body")
}

/// The `extra_content` of every call in the request, in order.
fn extras(body: &Value) -> Vec<Value> {
    let messages = body["messages"].as_array().expect("messages");
    messages.iter().filter_map(|m| m.get("tool_calls")?.as_array()).flatten().map(|call| call["extra_content"].clone()).collect()
}

fn signed(signature: &str) -> Value {
    json!({ "google": { "thought_signature": signature } })
}

#[test]
fn a_signature_goes_back_on_the_call_it_came_with_and_its_parallel_sibling_stays_unsigned() {
    let codec = codec(GOOGLE, false);
    let step = answered(codec.as_ref(), NEON, PARALLEL_CALLS);
    assert_eq!(step[0].tool_calls.len(), 2, "two calls without an index are two calls");
    let body = encoded(codec.as_ref(), NEON, conversation(vec![step]));
    assert_eq!(extras(&body), [signed("sig-A"), Value::Null]);
    let roles: Vec<&str> = body["messages"].as_array().unwrap().iter().map(|m| m["role"].as_str().unwrap()).collect();
    assert_eq!(roles, ["user", "assistant", "tool", "tool"], "every result follows the calls");
}

#[test]
fn a_session_renamed_call_still_finds_its_signature() {
    let codec = codec(GOOGLE, false);
    let mut step = answered(codec.as_ref(), NEON, PARALLEL_CALLS);
    let renamed = mixdog_protocol::tool_call_ids::distinct_id("call_1", 1, 1);
    step[0].tool_calls[0].id.clone_from(&renamed);
    step[1].tool_call_id = Some(renamed);
    let body = encoded(codec.as_ref(), NEON, conversation(vec![step]));
    assert_eq!(extras(&body), [signed("sig-A"), Value::Null]);
}

#[test]
fn a_reply_keeps_its_reasoning_and_its_signatures_in_the_one_envelope_a_session_stores() {
    let codec = codec(GOOGLE, true);
    let sse = format!("data: {}\n\n{PARALLEL_CALLS}", json!({ "choices": [{ "delta": { "reasoning_content": "plan" } }] }));
    let step = answered(codec.as_ref(), NEON, &sse);
    assert_eq!(step[0].provider_replay().len(), 1);
    let body = encoded(codec.as_ref(), NEON, conversation(vec![step]));
    assert_eq!(body["messages"][1]["reasoning_content"], "plan");
    assert_eq!(extras(&body), [signed("sig-A"), Value::Null]);
}

#[test]
fn a_history_google_did_not_sign_takes_the_bypass_token_on_the_first_call_of_each_step() {
    let codec = codec(GOOGLE, false);
    let mut foreign = unsigned_step(&["g1"]);
    foreign[0].push_replay(ProviderReplay {
        owner: "gemini".into(),
        items: json!({ "model": NEON, "parts": [{ "functionCall": { "name": "get_weather" }, "thoughtSignature": "sig-native" }] }),
    });
    let saved_before = unsigned_step(&["a1", "a2"]);
    let body = encoded(codec.as_ref(), NEON, conversation(vec![foreign, saved_before]));
    assert_eq!(extras(&body), [signed(BYPASS), signed(BYPASS), Value::Null]);
}

#[test]
fn a_signature_another_model_made_is_not_sent() {
    let codec = codec(GOOGLE, false);
    let step = answered(codec.as_ref(), "models/gemini-3.8-flash", PARALLEL_CALLS);
    let body = encoded(codec.as_ref(), NEON, conversation(vec![step]));
    assert_eq!(extras(&body), [signed(BYPASS), Value::Null]);
}

#[test]
fn no_other_endpoint_is_sent_or_records_a_signature() {
    let gateway = codec("https://gw.example/v1", false);
    let step = answered(gateway.as_ref(), "gemini-4-neon", PARALLEL_CALLS);
    assert!(step[0].provider_replay().is_empty());
    let recorded = answered(codec(GOOGLE, false).as_ref(), "gemini-4-neon", PARALLEL_CALLS);
    let body = encoded(gateway.as_ref(), "gemini-4-neon", conversation(vec![step, recorded]));
    assert!(!body.to_string().contains("extra_content"), "{body}");
}
