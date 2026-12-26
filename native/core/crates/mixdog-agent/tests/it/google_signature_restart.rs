//! A tool conversation on a custom provider at Google's OpenAI-compatible endpoint, continued from the stored session: the
//! thought signature the endpoint requires back is in the row a restart reads.

use std::sync::Arc;

use mixdog_agent::message::AgentMessage;
use mixdog_agent::message::ToolKind;
use mixdog_agent::message_row::message_of;
use mixdog_agent::message_row::row_of;
use mixdog_agent::repair::ToolCallIds;
use mixdog_agent::response::ResponseBuilder;
use mixdog_agent::response::tool_call_message;
use mixdog_ai::providers::compat::chat::CustomReplay;
use mixdog_ai::providers::custom::chat_codec;
use mixdog_core_api::domain::provider::ModelRequest;
use mixdog_core_api::domain::provider::RequestOptions;
use serde_json::Value;
use serde_json::json;

const MODEL: &str = "models/gemini-4-neon";

#[test]
fn a_restarted_session_sends_the_signature_its_stored_turn_was_given() {
    let codec = chat_codec("custom-abc", "https://generativelanguage.googleapis.com/v1beta/openai", CustomReplay(Arc::new(|_| false)));
    let request = |messages: &[AgentMessage]| ModelRequest {
        model: MODEL.into(),
        messages: messages.iter().map(AgentMessage::wire).collect(),
        tools: vec![],
        options: RequestOptions::default(),
    };
    let asked = AgentMessage::user("Weather?");
    let call = json!({ "id": "call_1", "type": "function", "function": { "name": "get_weather", "arguments": "{}" }, "extra_content": { "google": { "thought_signature": "sig-A" } } });
    let sse = format!(
        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        json!({ "choices": [{ "delta": { "tool_calls": [call] } }] }),
        json!({ "choices": [{ "delta": {}, "finish_reason": "stop" }] })
    );
    let mut decoder = codec.decoder(&request(std::slice::from_ref(&asked)));
    let mut builder = ResponseBuilder::new(MODEL, ToolCallIds::new(&[])).asked_of("custom-abc", MODEL);
    for event in decoder.feed(sse.as_bytes()).expect("decodes") {
        builder.push(event);
    }
    let history = [asked, tool_call_message(&builder.finish()), AgentMessage::tool_text("call_1", "sunny", ToolKind::Normal)];

    let stored: Vec<String> = history.iter().map(|message| row_of(message).to_string()).collect();
    let restored: Vec<AgentMessage> = stored.iter().map(|row| message_of(&serde_json::from_str(row).unwrap()).expect("a stored row")).collect();

    let body: Value = serde_json::from_slice(&codec.encode(&request(&restored)).expect("encodes").body).unwrap();
    assert_eq!(body["messages"][1]["tool_calls"][0]["extra_content"], json!({ "google": { "thought_signature": "sig-A" } }));
}
