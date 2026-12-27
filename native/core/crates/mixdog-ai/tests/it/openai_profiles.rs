//! The neutral Responses builder against the recorded gateway and xAI request
//! heads (`compat-responses` and `xai-tool-search` oracles). The profiles are
//! built here from data only, the way a gateway family would.

#![allow(clippy::disallowed_methods, reason = "test-only: reads recorded oracle files synchronously")]

use std::sync::Arc;

use mixdog_ai::providers::openai::body::build;
use mixdog_ai::providers::openai::config::CodexIdentity;
use mixdog_ai::providers::openai::config::ModelFacts;
use mixdog_ai::providers::openai::config::ModelFactsSource;
use mixdog_ai::providers::openai::config::OpenAiConfig;
use mixdog_ai::providers::openai::config::WireContext;
use mixdog_ai::providers::openai::profile::BuildInputs;
use mixdog_ai::providers::openai::profile::ORDER_ROUTED;
use mixdog_ai::providers::openai::profile::ParallelToolCalls;
use mixdog_ai::providers::openai::profile::ResponsesProfile;
use mixdog_ai::providers::openai::profile::SystemPlacement;
use mixdog_ai::providers::openai::profile::build_body as build_request;
use mixdog_core_api::domain::provider::CacheTier;
use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::Message;
use mixdog_core_api::domain::provider::ModelRequest;
use mixdog_core_api::domain::provider::Phase;
use mixdog_core_api::domain::provider::ProviderReplay;
use mixdog_core_api::domain::provider::ProviderState;
use mixdog_core_api::domain::provider::RequestOptions;
use mixdog_core_api::domain::provider::Role;
use mixdog_core_api::domain::provider::ToolCall;
use mixdog_core_api::domain::provider::ToolDefinition;
use mixdog_protocol::ProviderId;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

fn body_of(profile: &ResponsesProfile, inputs: &BuildInputs<'_>) -> Map<String, Value> {
    build_request(profile, inputs).body
}

// histories (the fixtures' transcripts)

fn text(role: Role, text: &str) -> Message {
    Message::new(role, Content::Text(text.into()))
}

fn assistant_calls(content: &str, calls: Vec<ToolCall>) -> Message {
    let mut m = text(Role::Assistant, content);
    m.tool_calls = calls;
    m
}

fn call(id: &str, name: &str, arguments: Value) -> ToolCall {
    ToolCall { id: id.into(), name: name.into(), arguments, native_type: None }
}

fn tool(id: &str, content: &str) -> Message {
    let mut m = text(Role::Tool, content);
    m.tool_call_id = Some(id.into());
    m
}

fn def(name: &str, description: &str, schema: Value) -> ToolDefinition {
    ToolDefinition { name: name.into(), description: description.into(), input_schema: schema, defer_loading: false, freeform: None }
}

fn session_tools() -> Vec<ToolDefinition> {
    vec![
        def("Read", "Read a file", json!({"type": "object", "properties": {"path": {"type": "string"}}})),
        def("load_tool", "Load tools", json!({"type": "object", "properties": {"names": {"type": "array"}}})),
    ]
}

fn deferred_tools() -> Vec<ToolDefinition> {
    let mut tools = session_tools();
    let mut forecast = def("mcp__weather__forecast", "Forecast", json!({"type": "object", "properties": {"city": {"type": "string"}}}));
    forecast.defer_loading = true;
    tools.push(forecast);
    tools
}

fn request(model: &str, messages: Vec<Message>, tools: Vec<ToolDefinition>, cache_key: Option<&str>) -> ModelRequest {
    ModelRequest { model: model.into(), messages, tools, options: RequestOptions { prompt_cache_key: cache_key.map(str::to_owned), ..Default::default() } }
}

// gateway family: OpenCode Go, Muse Code, Command Code, xAI, ...

fn gateway(name: &str, prompt_cache_key: bool) -> ResponsesProfile {
    let mut profile = ResponsesProfile::gateway(ProviderId::from(format!("compat-responses:{name}").as_str()));
    profile.prompt_cache_key = prompt_cache_key;
    profile
}

// xAI

fn xai_http() -> ResponsesProfile {
    let mut profile = ResponsesProfile::gateway(ProviderId::from("xai-responses"));
    profile.order = ORDER_ROUTED.to_vec();
    profile.prompt_cache_key = true;
    profile.parallel_tool_calls = ParallelToolCalls::WithTools;
    profile
}

// first-party profile (the same builder)

struct Facts;
impl ModelFactsSource for Facts {
    fn facts(&self, _model: &str) -> ModelFacts {
        ModelFacts { reasoning: Some(true), codex_reasoning_summaries: Some(true), verbosity: Some(true), native_tool_search: Some(true), ..Default::default() }
    }
}

struct Ctx;
impl WireContext for Ctx {
    fn request_id(&self) -> String {
        "0".repeat(32)
    }
    fn now_unix_ms(&self) -> u64 {
        0
    }
    fn turn_state(&self, _scope: &str, _turn_id: &str) -> Option<String> {
        None
    }
}

#[test]
fn a_websocket_delta_keeps_the_hit_body_when_its_source_is_in_the_stripped_prefix() {
    use mixdog_ai::providers::openai::{codec::OpenAiCodec, config::NoFacts, delta};
    use mixdog_core_api::domain::{keepalive::TransportKind, provider::ScopedCacheSource};
    use sha2::{Digest, Sha256};

    let codec = OpenAiCodec::new(OpenAiConfig::api_key(false, Arc::new(NoFacts), Arc::new(Ctx)), TransportKind::WebSocket);
    let body = "src/first.rs:12: parsed configuration\nsrc/second.rs:35: resolved the workspace";
    let mut req = request(
        "gpt-5",
        vec![text(Role::User, "Find configuration"), assistant_calls("", vec![call("call_source", "grep", json!({}))]), tool("call_source", body)],
        vec![],
        None,
    );
    let first = codec.ws_body(&req, None).0;
    let mut chain = delta::Chain::default();
    chain.anchor(
        "resp_1",
        &first,
        &[json!({
            "type": "function_call", "call_id": "call_hit", "name": "grep", "arguments": "{}",
        })],
    );
    let mut hit = tool("call_hit", body);
    hit.scoped_cache_source = Some(ScopedCacheSource { call_id: "call_source".into(), body_sha256: format!("{:x}", Sha256::digest(body.as_bytes())) });
    req.messages.push(assistant_calls("", vec![call("call_hit", "grep", json!({}))]));
    req.messages.push(hit);
    let second = codec.ws_body(&req, None).0;
    let frame = delta::compute(true, &chain, &second);
    assert_eq!(frame.mode, delta::Mode::Delta);
    assert_eq!(
        frame.frame["input"],
        json!([
            { "type": "function_call_output", "call_id": "call_hit", "output": body }
        ])
    );
}

// first-party heads that need the contract's native call types

fn first_party_configs() -> [(&'static str, OpenAiConfig); 2] {
    let identity = CodexIdentity { installation_id: "i".into(), user_agent: "ua".into(), version: "1".into(), beta_features: "b".into() };
    [
        ("openai", OpenAiConfig::api_key(false, Arc::new(Facts), Arc::new(Ctx))),
        ("openai-oauth", OpenAiConfig::codex(false, identity, Arc::new(Facts), Arc::new(Ctx))),
    ]
}

// tool choice, parallel calls, schema exclusion

#[test]
fn forced_tool_choice_names_the_function_and_parallel_override_is_honored_per_profile() {
    let config = first_party_configs().into_iter().next().unwrap().1;
    let mut req = request("gpt-5.5", vec![text(Role::User, "x")], session_tools(), None);
    req.options.tool_choice = Some("Read".into());
    assert_eq!(build(&config, &req).map["tool_choice"], json!({"type": "function", "name": "Read"}));
    req.options.tool_choice = Some("required".into());
    assert_eq!(build(&config, &req).map["tool_choice"], json!("required"));

    req.options.parallel_tool_calls = Some(false);
    let mut profile = xai_http();
    assert_eq!(body_of(&profile, &BuildInputs::new(&req))["parallel_tool_calls"], json!(true));
    profile.honor_parallel_override = true;
    assert_eq!(body_of(&profile, &BuildInputs::new(&req))["parallel_tool_calls"], json!(false));
}

#[test]
fn a_tool_with_an_unusable_schema_is_left_out_and_reported_once() {
    let mut tools = session_tools();
    tools.push(def("Broken", "bad", json!({"type": "array"})));
    let req = request("grok-4", vec![text(Role::User, "x")], tools, None);
    let mut profile = xai_http();
    profile.tool_label = "[xai] tool".into();
    let built = build_request(&profile, &BuildInputs::new(&req));
    let names: Vec<_> = built.body["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Read", "load_tool"]);
    assert_eq!(built.excluded.len(), 1);
    assert_eq!(built.excluded[0].name, "Broken");
    assert!(built.excluded[0].message.starts_with("[xai] tool \"Broken\""));
}

use mixdog_ai::providers::openai::continuation::ContinuationSpec;
use mixdog_ai::providers::openai::continuation::TurnResult;
use mixdog_ai::providers::openai::continuation::next_slot;
use mixdog_ai::providers::openai::continuation::resume;
use mixdog_ai::providers::openai::continuation::with_slot;
use mixdog_ai::providers::openai::effort::EffortProjection;

fn spec() -> ContinuationSpec {
    gateway("opencode-go", false).continuation
}

const OWNER: &str = "compat-responses:opencode-go";

/// The session's provider state holding `slot` under the route's key.
fn st(slot: Value) -> ProviderState {
    with_slot(None, &spec(), slot)
}

fn turn_output() -> Vec<Value> {
    vec![
        json!({"type": "reasoning", "id": "rs_9", "encrypted_content": "ENC9", "summary": []}),
        json!({"type": "reasoning", "id": "rs_empty", "summary": []}),
        json!({"type": "message", "role": "assistant", "content": []}),
    ]
}

#[test]
fn the_slot_records_the_turn_and_resumes_a_stateless_conversation() {
    let output = turn_output();
    let history = vec![text(Role::User, "go"), text(Role::Assistant, "ok"), text(Role::User, "next")];
    let slot =
        next_slot(&spec(), OWNER, None, &TurnResult { response_id: Some("resp_1"), output: &output, model: "gpt-5.5", message_count: 1, updated_at_ms: 7 });
    assert_eq!(
        serde_json::to_string(&slot).unwrap(),
        concat!(
            r#"{"previousResponseId":null,"responseId":"resp_1","store":false,"owner":"compat-responses:opencode-go","#,
            r#""encryptedReasoningItems":[{"type":"reasoning","id":"rs_9","encrypted_content":"ENC9","summary":[]}],"#,
            r#""encryptedReasoningHistory":[{"messageIndex":1,"items":[{"type":"reasoning","id":"rs_9","encrypted_content":"ENC9","summary":[]}],"owner":"compat-responses:opencode-go"}],"#,
            r#""seenMessageCount":1,"model":"gpt-5.5","updatedAt":7}"#
        )
    );

    let resumed = resume(&spec(), OWNER, Some(&st(slot)), "gpt-5.5", &history).unwrap();
    assert_eq!(resumed.previous_response_id, None);
    assert_eq!(resumed.start_index, 0, "a stateless conversation resends everything");
    assert_eq!(resumed.reset_reason, None);
    let profile = gateway("opencode-go", false);
    let req = request("gpt-5.5", history, vec![], None);
    let body = body_of(&profile, &BuildInputs { continuation: Some(&resumed), ..BuildInputs::new(&req) });
    let kinds: Vec<_> = body["input"].as_array().unwrap().iter().map(|i| i["type"].as_str().or(i["role"].as_str()).unwrap()).collect();
    assert_eq!(kinds, ["user", "reasoning", "assistant", "user"], "reasoning goes before the message it followed");
    assert!(body.get("previous_response_id").is_none());
}

#[test]
fn a_stored_response_sends_only_what_follows_it() {
    let history = vec![text(Role::User, "go"), text(Role::Assistant, "ok"), text(Role::User, "next")];
    let slot = json!({"previousResponseId": "resp_7", "seenMessageCount": 1, "model": "m"});
    let resumed = resume(&spec(), OWNER, Some(&st(slot)), "m", &history).unwrap();
    assert_eq!((resumed.previous_response_id.as_deref(), resumed.start_index), (Some("resp_7"), 2));
    let req = request("m", history, vec![], None);
    let mut profile = gateway("opencode-go", false);
    let body = body_of(&profile, &BuildInputs { continuation: Some(&resumed), ..BuildInputs::new(&req) });
    assert_eq!(body["previous_response_id"], "resp_7");
    assert_eq!(body["input"].as_array().unwrap().len(), 1);
    let keys: Vec<_> = body.keys().map(String::as_str).collect();
    assert_eq!(keys, ["model", "input", "store", "include", "stream", "previous_response_id"]);

    // A route whose continuation anchors the instructions drops them.
    profile.system = SystemPlacement::Instructions { fallback: None, environment_message: false };
    profile.instructions_with_previous_response = false;
    let mut with_system = req.clone();
    with_system.messages.insert(0, text(Role::System, "rules"));
    let continued = body_of(&profile, &BuildInputs { continuation: Some(&resumed), ..BuildInputs::new(&with_system) });
    assert!(continued.get("instructions").is_none());
}

/// `response.completed` and `response.done` can arrive in one chunk; the first
/// terminal frame ends the turn and the buffered rest is ignored (as Node's
/// loop does), so the history gets one replay, one state and one completion.
#[test]
fn a_second_terminal_frame_in_the_same_chunk_is_ignored() {
    use mixdog_ai::providers::openai::decoder::Framing;
    use mixdog_core_api::domain::provider::StreamEvent;
    use mixdog_core_api::domain::provider::WireDecoder;
    let profile = gateway("opencode-go", false);
    let req = request("m", vec![text(Role::User, "go")], vec![], None);
    let item = r#"{"type":"reasoning","id":"rs_1","encrypted_content":"E","summary":[]}"#;
    let response = format!(r#"{{"id":"resp_1","output":[{item}],"usage":{{"input_tokens":1,"output_tokens":2}}}}"#);
    let sse = format!("data: {{\"type\":\"response.completed\",\"response\":{response}}}\n\ndata: {{\"type\":\"response.done\",\"response\":{response}}}\n\n");
    let mut decoder = profile.decoder_for(&req, Framing::Sse, Arc::new(Ctx));
    let mut events = decoder.feed(sse.as_bytes()).unwrap();
    events.extend(decoder.finish().unwrap());
    let count = |f: fn(&StreamEvent) -> bool| events.iter().filter(|e| f(e)).count();
    assert_eq!(count(|e| matches!(e, StreamEvent::ReasoningReplay(_))), 1);
    assert_eq!(count(|e| matches!(e, StreamEvent::ProviderState(_))), 1);
    assert_eq!(count(|e| matches!(e, StreamEvent::Usage(_))), 1);
    assert_eq!(count(|e| matches!(e, StreamEvent::Completed { .. })), 1);
    assert!(decoder.terminal_seen());
}

/// The same through the live compat route: the replay and the slot the decoder
/// emits for one response feed the next request, and reasoning goes out once.
#[test]
fn the_emitted_replay_and_slot_send_reasoning_once_on_the_next_turn() {
    use mixdog_ai::providers::compat::CompatConfig;
    use mixdog_ai::providers::compat::CompatProfile;
    use mixdog_ai::providers::compat::responses::CompatResponsesCodec;
    use mixdog_core_api::domain::keepalive::TransportKind;
    use mixdog_core_api::domain::provider::StreamEvent;
    use mixdog_core_api::domain::provider::WireCodec;

    let profile = CompatProfile::opencode_go();
    let codec = CompatResponsesCodec::new(profile.clone(), CompatConfig::for_profile(&profile), TransportKind::Http1);
    let reasoning = json!({"type": "reasoning", "id": "rs_1", "encrypted_content": "ENC-1", "summary": []});
    let message_item = json!({"type": "message", "id": "msg_1", "role": "assistant", "status": "completed",
        "content": [{"type": "output_text", "text": "ok", "annotations": []}]});
    let user = |t: &str| json!({"role": "user", "content": [{"type": "input_text", "text": t}]});
    let assistant = json!({"role": "assistant", "content": [{"type": "output_text", "text": "ok"}]});

    // One response's emitted replay and state, then the next request built on both.
    let next_input = |output: Value, attach_replay: bool| {
        let first = request("gpt-5.5", vec![text(Role::User, "go")], vec![], None);
        let sse = format!("data: {}\n\n", json!({"type": "response.completed", "response": {"id": "resp_1", "output": output}}));
        let events = codec.decoder(&first).feed(sse.as_bytes()).unwrap();
        let mut reply = text(Role::Assistant, "ok");
        let mut state = None;
        for event in events {
            match event {
                StreamEvent::ReasoningReplay(replay) if attach_replay => reply.push_replay(replay),
                StreamEvent::ProviderState(s) => state = Some(s),
                _ => {}
            }
        }
        let mut next = request("gpt-5.5", vec![text(Role::User, "go"), reply, text(Role::User, "more")], vec![], None);
        next.options.provider_state = state;
        let wire = codec.encode(&next).unwrap();
        serde_json::from_slice::<Value>(&wire.body).unwrap()["input"].clone()
    };
    assert_eq!(next_input(json!([reasoning.clone()]), true), json!([user("go"), reasoning.clone(), user("more")]), "a reasoning-only replay goes out once");
    assert_eq!(next_input(json!([reasoning.clone(), message_item.clone()]), true), json!([user("go"), reasoning.clone(), message_item, user("more")]));
    assert_eq!(next_input(json!([reasoning.clone()]), false), json!([user("go"), reasoning, assistant, user("more")]), "history alone");
}

#[test]
fn effort_updates_ride_as_items_and_the_initial_effort_leads() {
    let history = vec![
        text(Role::User, "a"),
        assistant_calls("", vec![call("c1", "Read", json!({}))]),
        tool("c1", "r"),
        text(Role::User, "b"),
        text(Role::Assistant, "ok"),
    ];
    let wire = |e: &str| Some(e.to_owned());
    let effort = EffortProjection::from_session("low", [(0, "low".to_owned()), (2, "high".to_owned()), (3, "high".to_owned())], &wire).unwrap();
    assert_eq!(effort.updates.len(), 1, "an unchanged effort is not an update");
    let mut profile = gateway("custom", false);
    profile.reasoning = Some(mixdog_ai::providers::openai::profile::ReasoningSpec {
        summary: false,
        default_effort: None,
        effort_aliases: vec![],
        persistent: false,
        all_turns: false,
    });
    let req = request("m", history, vec![], None);
    let body = body_of(&profile, &BuildInputs { effort: Some(&effort), ..BuildInputs::new(&req) });
    assert_eq!(body["reasoning"], json!({"effort": "low"}));
    let kinds: Vec<_> = body["input"].as_array().unwrap().iter().map(|i| i["type"].as_str().or(i["role"].as_str()).unwrap()).collect();
    // The update on the tool result applies after its batch, before the next user message.
    assert_eq!(kinds, ["user", "function_call", "function_call_output", "configuration_update", "user", "assistant"]);
    assert_eq!(body["input"][3]["reasoning"], json!({"effort": "high"}));

    let none = |e: &str| (e != "ultra").then(|| e.to_owned());
    assert!(EffortProjection::from_session("low", [(1, "ultra".to_owned())], &none).is_none());
}

#[test]
fn the_decoder_tags_replays_with_the_profile_owner() {
    use mixdog_ai::providers::openai::decoder::Framing;
    use mixdog_core_api::domain::provider::StreamEvent;
    let profile = gateway("opencode-go", false);
    let mut decoder = profile.decoder(Framing::Sse, Arc::new(Ctx));
    let frame = r#"data: {"type":"response.output_item.done","output_index":0,"item":{"type":"reasoning","id":"rs_1","encrypted_content":"E","summary":[]}}

data: {"type":"response.completed","response":{"id":"r","status":"completed","output":[]}}

"#;
    use mixdog_core_api::domain::provider::WireDecoder;
    let events = decoder.feed(frame.as_bytes()).unwrap();
    let owners: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::ReasoningReplay(r) => Some(r.owner.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(owners, [ProviderId::from(OWNER)]);
}

#[test]
fn frames_buffered_behind_a_terminal_frame_finish_the_turn_once() {
    use mixdog_ai::providers::openai::decoder::Framing;
    use mixdog_core_api::domain::provider::StreamEvent;
    use mixdog_core_api::domain::provider::WireDecoder;
    let item = r#"{"type":"reasoning","id":"rs_1","encrypted_content":"E","summary":[]}"#;
    let chunk = format!(
        "data: {{\"type\":\"response.output_item.done\",\"item\":{item}}}\n\n\
         data: {{\"type\":\"response.completed\",\"response\":{{\"id\":\"r\",\"output\":[{item}]}}}}\n\n\
         data: {{\"type\":\"response.done\",\"response\":{{\"id\":\"r\",\"status\":\"completed\",\"output\":[{item}]}}}}\n\n"
    );
    let mut decoder = gateway("opencode-go", false).decoder(Framing::Sse, Arc::new(Ctx));
    let mut events = decoder.feed(chunk.as_bytes()).unwrap();
    events.extend(decoder.finish().unwrap());
    let count = |f: fn(&StreamEvent) -> bool| events.iter().filter(|e| f(e)).count();
    assert_eq!(count(|e| matches!(e, StreamEvent::ReasoningReplay(_))), 1);
    assert_eq!(count(|e| matches!(e, StreamEvent::Completed { .. })), 1);
}

use mixdog_ai::providers::openai::effort_retry::without_effort_updates;
use mixdog_core_api::domain::keepalive::TransportKind;
use mixdog_core_api::domain::provider::ErrorResponse;
use mixdog_core_api::domain::provider::WireRequest;

fn effort_request() -> WireRequest {
    let body = json!({"model": "m", "input": [
        {"role": "user", "content": []},
        {"type": "configuration_update", "reasoning": {"effort": "high"}},
        {"role": "user", "content": []}
    ]});
    WireRequest {
        transport: TransportKind::Http1,
        method: "POST".into(),
        url: "https://example.test/v1/responses".into(),
        headers: vec![("x".into(), "y".into())],
        body: serde_json::to_vec(&body).unwrap(),
    }
}

fn rejection(status: u16, body: Value) -> ErrorResponse {
    ErrorResponse { status: Some(status), headers: vec![], body: serde_json::to_vec(&body).unwrap() }
}

#[test]
fn a_rejected_effort_update_is_retried_once_without_updates() {
    let sent = effort_request();
    let rejected = rejection(400, json!({"error": {"code": "invalid_value", "param": "input[1].reasoning"}}));
    let retry = without_effort_updates(&sent, &rejected).expect("retry");
    let body: Value = serde_json::from_slice(&retry.body).unwrap();
    assert_eq!(body["input"].as_array().unwrap().len(), 2);
    assert_eq!((retry.url.as_str(), retry.headers.clone()), (sent.url.as_str(), sent.headers.clone()));
    // The retried request carries no update, so a second rejection cannot loop.
    assert!(without_effort_updates(&retry, &rejected).is_none());
}

#[test]
fn live_routes_flow_provider_state_through_the_request_aware_decoder() {
    use mixdog_ai::providers::compat::CompatConfig;
    use mixdog_ai::providers::compat::CompatProfile;
    use mixdog_ai::providers::compat::responses::CompatResponsesCodec;
    use mixdog_core_api::domain::keepalive::TransportKind;
    use mixdog_core_api::domain::provider::StreamEvent;
    use mixdog_core_api::domain::provider::WireCodec;

    let profile = CompatProfile::opencode_go();
    let codec = CompatResponsesCodec::new(profile.clone(), CompatConfig::for_profile(&profile), TransportKind::Http1);
    let item = r#"{"type":"reasoning","id":"rs_1","encrypted_content":"E","summary":[]}"#;
    let sse = format!("data: {{\"type\":\"response.completed\",\"response\":{{\"id\":\"resp_1\",\"output\":[{item}]}}}}\n\n");
    let first = request("gpt-5.5", vec![text(Role::User, "go")], vec![], None);
    let mut decoder = codec.decoder(&first);
    let events = decoder.feed(sse.as_bytes()).unwrap();
    let state = events.into_iter().find_map(|e| if let StreamEvent::ProviderState(s) = e { Some(s) } else { None }).expect("the compat route reports its slot");
    assert_eq!(state.rest["compatResponses"]["responseId"], "resp_1");

    let mut next = request("gpt-5.5", vec![text(Role::User, "go"), text(Role::Assistant, "ok"), text(Role::User, "more")], vec![], None);
    next.options.provider_state = Some(state);
    let wire = codec.encode(&next).unwrap();
    let body: Value = serde_json::from_slice(&wire.body).unwrap();
    let kinds: Vec<_> = body["input"].as_array().unwrap().iter().map(|i| i["type"].as_str().or(i["role"].as_str()).unwrap().to_owned()).collect();
    assert_eq!(kinds, ["user", "reasoning", "assistant", "user"]);

    let (_, config) = first_party_configs().into_iter().next().unwrap();
    let openai = mixdog_ai::providers::openai::codec::OpenAiCodec::new(config, TransportKind::Http1);
    let mut decoder = openai.decoder(&first);
    let events = decoder.feed(sse.as_bytes()).unwrap();
    assert!(!events.iter().any(|e| matches!(e, StreamEvent::ProviderState(_))));
}

#[test]
fn migrated_legacy_reasoning_envelopes_are_sent_unchanged_and_in_order() {
    let reasoning = r#"{"type":"reasoning","id":"rs_before","encrypted_content":"ENC_BEFORE","summary":[{"type":"summary_text","text":"plan"}]},{"type":"reasoning","encrypted_content":"ENC_NO_ID","summary":[]}"#;
    let after = r#"{"type":"reasoning","id":"rs_after","encrypted_content":"ENC_AFTER","summary":[]}"#;
    let calls = r#"{"type":"function_call","call_id":"call_one","name":"list","arguments":"{\"path\":\"a\",\"meta\":true,\"limit\":0}"},{"type":"function_call","call_id":"call_two","name":"list","arguments":"{\"path\":\"b\",\"limit\":0}"}"#;
    let cases: Vec<(&str, bool, String)> = vec![
        (
            "text and tool calls on the codex route",
            false,
            format!(
                r#"[{reasoning},{{"type":"message","role":"assistant","content":[{{"type":"output_text","text":"Checking the folders first."}}],"internal_chat_message_metadata_passthrough":{{}}}},{after},{calls}]"#
            ),
        ),
        (
            "text and tool calls on the public route",
            true,
            format!(r#"[{reasoning},{{"role":"assistant","content":[{{"type":"output_text","text":"Checking the folders first."}}]}},{after},{calls}]"#),
        ),
        (
            "tool call without text",
            false,
            format!(
                r#"[{reasoning},{after},{{"type":"function_call","call_id":"call_sh","name":"shell","arguments":"{{\"timeout_ms\":20000,\"command\":\"echo hi\"}}"}}]"#
            ),
        ),
        (
            "text only",
            false,
            format!(
                r#"[{reasoning},{{"type":"message","role":"assistant","content":[{{"type":"output_text","text":"Status: done\n\nNothing else to run."}}],"internal_chat_message_metadata_passthrough":{{}}}}]"#
            ),
        ),
        (
            "native search, custom and namespaced calls with a phase",
            false,
            format!(
                r#"[{reasoning},{{"type":"message","role":"assistant","content":[{{"type":"output_text","text":"Loading the tools first."}}],"phase":"commentary","internal_chat_message_metadata_passthrough":{{}}}},{after},{{"type":"tool_search_call","call_id":"call_search","execution":"client","arguments":{{"names":["shell"]}}}},{{"type":"custom_tool_call","call_id":"call_patch","name":"apply_patch","input":"*** Begin Patch"}}]"#
            ),
        ),
    ];
    assert_eq!(cases.len(), 5);
    let mut configs = first_party_configs().into_iter();
    let (public, codex) = (configs.next().unwrap().1, configs.next().unwrap().1);
    for (name, is_public, items) in cases {
        let case = serde_json::json!({ "name": name, "items": serde_json::from_str::<Value>(&items).unwrap() });
        let config = if is_public { &public } else { &codex };
        let mut reply = text(Role::Assistant, "");
        reply.push_replay(ProviderReplay { owner: ProviderId::from("openai-responses"), items: case["items"].clone() });
        let req = request("gpt-5.5", vec![text(Role::User, "go"), reply, text(Role::User, "next")], vec![], None);
        let sent = build(config, &req).map["input"].as_array().unwrap().clone();
        let sent: Vec<&Value> = sent.iter().filter(|i| !i["type"].as_str().unwrap_or("").ends_with("_output")).collect();
        let items = case["items"].as_array().unwrap();
        assert_eq!(sent.len(), items.len() + 2, "{name}");
        for (sent, expected) in sent[1..sent.len() - 1].iter().zip(items) {
            assert_eq!(serde_json::to_string(sent).unwrap(), serde_json::to_string(expected).unwrap(), "{name}");
        }
    }
}
/// A two-step tool turn: each step's decoded envelope holds every output item of the response, reasoning verbatim, and the next
/// request replays the reasoning of both steps verbatim and in place around the call and its result.
#[test]
fn a_multi_step_reasoning_turn_replays_each_steps_reasoning_in_place() {
    use mixdog_ai::providers::openai::decoder::Framing;
    use mixdog_core_api::domain::provider::StreamEvent;
    use mixdog_core_api::domain::provider::WireDecoder;
    let reasoning_1 = r#"{"type":"reasoning","id":"rs_1","encrypted_content":"ENC_ONE","summary":[{"type":"summary_text","text":"plan"}]}"#;
    let call = r#"{"type":"function_call","id":"fc_1","call_id":"call_a","name":"list","arguments":"{\"path\":\"a\"}"}"#;
    let reasoning_2 = r#"{"type":"reasoning","id":"rs_2","encrypted_content":"ENC_TWO","summary":[]}"#;
    let steps: [(&str, &[&str]); 2] = [("resp_1", &[reasoning_1, call]), ("resp_2", &[reasoning_2])];
    let profile = gateway("opencode-go", false);
    let mut history = vec![text(Role::User, "go")];
    let mut envelopes = Vec::new();
    for (response, items) in steps {
        let mut sse = String::new();
        for item in items {
            sse.push_str(&format!("data: {{\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{item}}}\n\n"));
        }
        sse.push_str(&format!(
            "data: {{\"type\":\"response.completed\",\"response\":{{\"id\":\"{response}\",\"status\":\"completed\",\"output\":[{}]}}}}\n\n",
            items.join(",")
        ));
        let mut decoder = profile.decoder(Framing::Sse, Arc::new(Ctx));
        let mut events = Vec::new();
        // Odd chunking exercises framing across unit boundaries.
        for chunk in sse.as_bytes().chunks(13) {
            events.extend(decoder.feed(chunk).unwrap());
        }
        events.extend(decoder.finish().unwrap());
        let mut calls = Vec::new();
        let mut replay = Vec::new();
        for event in events {
            match event {
                StreamEvent::ToolCallDone(c) => calls.push(c),
                StreamEvent::ReasoningReplay(r) => replay.push(r),
                _ => {}
            }
        }
        assert_eq!(replay.len(), 1, "one ordered envelope per response");
        assert_eq!(replay[0].owner, ProviderId::from(OWNER));
        let want: Value = serde_json::from_str(&format!("[{}]", items.join(","))).unwrap();
        assert_eq!(replay[0].items, want, "every output item, reasoning verbatim");
        envelopes.push(replay[0].items.clone());
        let ids: Vec<String> = calls.iter().map(|c| c.id.clone()).collect();
        let mut assistant = assistant_calls("", calls);
        assistant.push_replay(replay.remove(0));
        history.push(assistant);
        for id in ids {
            history.push(tool(&id, "listed"));
        }
    }
    let req = request("m", history, vec![], None);
    let body = body_of(&profile, &BuildInputs::new(&req));
    let input = body["input"].as_array().unwrap();
    let at = |wanted: &dyn Fn(&Value) -> bool| input.iter().position(wanted).unwrap_or_else(|| panic!("no such item in {input:?}"));
    let reasoning_at = |id: &str| at(&|item| item["type"] == "reasoning" && item["id"] == id);
    let (first, call_at, output_at, second) = (
        reasoning_at("rs_1"),
        at(&|item| item["type"] == "function_call" && item["call_id"] == "call_a"),
        at(&|item| item["type"] == "function_call_output" && item["call_id"] == "call_a"),
        reasoning_at("rs_2"),
    );
    assert!(first < call_at && call_at < output_at && output_at < second, "{first} {call_at} {output_at} {second}");
    let sent: Vec<String> = input.iter().filter(|item| item["type"] == "reasoning").map(|item| item.to_string()).collect();
    let want: Vec<String> = [reasoning_1, reasoning_2].iter().map(|item| serde_json::from_str::<Value>(item).unwrap().to_string()).collect();
    assert_eq!(sent, want, "the reasoning of both steps is sent verbatim, with its field order");
}

// the whole request head of each route, with small tracked inputs
//
// Node 1.4.5 `openai-compat-responses` / `openai-oauth` / xAI heads: the key order is part of the contract (the prompt
// cache is a byte prefix), so the bodies are compared as text. The expected bodies are written out here from Node's
// recorded heads (first-party/openai, first-party/openai-oauth, compat/<gateway>, compat/custom-cmd and the xAI
// http/ws heads), over a four-message history of this test.

fn head_history() -> Vec<Message> {
    vec![
        text(Role::User, "find it"),
        assistant_calls("looking", vec![call("c1", "Read", json!({"path": "a.txt"}))]),
        tool("c1", "file text"),
        text(Role::User, "next"),
    ]
}

/// The lowered history of the public API and every gateway: plain role messages.
fn plain_input() -> Value {
    json!([
        {"role": "user", "content": [{"type": "input_text", "text": "find it"}]},
        {"role": "assistant", "content": [{"type": "output_text", "text": "looking"}]},
        {"type": "function_call", "call_id": "c1", "name": "Read", "arguments": "{\"path\":\"a.txt\"}"},
        {"type": "function_call_output", "call_id": "c1", "output": "file text"},
        {"role": "user", "content": [{"type": "input_text", "text": "next"}]}
    ])
}

/// The Codex route's messages are typed and carry the metadata passthrough.
fn codex_input() -> Value {
    json!([
        {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "find it"}], "internal_chat_message_metadata_passthrough": {}},
        {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "looking"}], "internal_chat_message_metadata_passthrough": {}},
        {"type": "function_call", "call_id": "c1", "name": "Read", "arguments": "{\"path\":\"a.txt\"}"},
        {"type": "function_call_output", "call_id": "c1", "output": "file text"},
        {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "next"}], "internal_chat_message_metadata_passthrough": {}}
    ])
}

fn text_of(body: &Map<String, Value>) -> String {
    serde_json::to_string(body).unwrap()
}

#[test]
fn the_first_party_head_of_the_public_api_and_of_the_codex_route_is_nodes_whole_request() {
    let [(_, public), (_, codex)] = first_party_configs();
    let mut req = request("gpt-5.5", head_history(), vec![], None);
    req.options.session_id = Some("sess-1".into());
    let sent = build(&public, &req).map;
    // The public API's cache key is derived from the prefix: `mixdog-openai-` and eighteen hex digits.
    let key = sent["prompt_cache_key"].as_str().unwrap().to_owned();
    let digits = key.strip_prefix("mixdog-openai-").expect("the derived key's prefix");
    assert!(digits.len() == 18 && digits.chars().all(|c| c.is_ascii_hexdigit()), "{key}");
    let want = json!({
        "model": "gpt-5.5", "instructions": "You are a helpful assistant.", "input": plain_input(), "tool_choice": "auto",
        "parallel_tool_calls": true, "reasoning": {"effort": "high", "summary": "auto"}, "store": false, "stream": true,
        "include": ["reasoning.encrypted_content"], "prompt_cache_key": key, "text": {"verbosity": "low"}
    });
    assert_eq!(text_of(&sent), want.to_string(), "public API");

    // The Codex route sends the session's own cache namespace without sequential_cutoff.
    let mut req = request("gpt-5.5", head_history(), vec![], Some("sess-1"));
    req.options.session_id = Some("sess-1".into());
    let want = json!({
        "model": "gpt-5.5", "instructions": "You are a helpful assistant.", "input": codex_input(), "tool_choice": "auto",
        "parallel_tool_calls": true, "reasoning": {"effort": "high", "summary": "auto"}, "store": false, "stream": true,
        "include": ["reasoning.encrypted_content"], "prompt_cache_key": "sess-1", "text": {"verbosity": "low"}
    });
    assert_eq!(text_of(&build(&codex, &req).map), want.to_string(), "Codex route");
}

#[test]
fn a_gateway_head_has_no_instructions_and_sends_a_cache_key_only_where_its_profile_does() {
    for (name, model) in [("opencode-go", "gpt-5.5"), ("muse-code", "muse-spark"), ("command-code", "gpt-5.5"), ("xai", "grok-4")] {
        let req = request(model, head_history(), vec![], Some("sess-1"));
        let want = json!({"model": model, "input": plain_input(), "store": false, "include": ["reasoning.encrypted_content"], "stream": true});
        assert_eq!(text_of(&body_of(&gateway(name, false), &BuildInputs::new(&req))), want.to_string(), "{name}");
    }
    // A custom route whose profile sends the cache key puts it last.
    let req = request("openai/gpt-5.6-sol", head_history(), vec![], Some("sess-1"));
    let want = json!({
        "model": "openai/gpt-5.6-sol", "input": plain_input(), "store": false, "include": ["reasoning.encrypted_content"],
        "stream": true, "prompt_cache_key": "sess-1"
    });
    assert_eq!(text_of(&body_of(&gateway("custom-cmd", true), &BuildInputs::new(&req))), want.to_string());
}

// consecutive requests of one session
//
// A provider's prompt cache serves a request the bytes it shares with an earlier one from their start, so each request of a
// growing transcript has to carry the one before it unchanged up to the end of that one's input.

/// A session's transcript as each of its requests sees it: the system and environment texts and the first prompt, then a
/// step replayed from `owner`'s response items (reasoning, a commentary message, a function call and a custom tool call),
/// a step lowered from the stored message (a phased text and a call), and an answer followed by the next prompt.
fn growing_transcripts(owner: &str) -> Vec<Vec<Message>> {
    let mut environment = text(Role::System, "cwd: /w");
    environment.cache_tier = Some(CacheTier::Env);
    let patch = ToolCall { native_type: Some("custom_tool_call".into()), ..call("c2", "apply_patch", json!("*** Begin Patch")) };
    let mut replayed = assistant_calls("", vec![call("c1", "Read", json!({"path": "a.txt"})), patch]);
    replayed.push_replay(ProviderReplay {
        owner: ProviderId::from(owner),
        items: json!([
            {"type": "reasoning", "id": "rs_1", "encrypted_content": "ENC", "summary": []},
            {"type": "message", "id": "msg_1", "role": "assistant", "phase": "commentary", "content": [{"type": "output_text", "text": "looking"}]},
            {"type": "function_call", "id": "fc_1", "call_id": "c1", "name": "Read", "arguments": "{\"path\":\"a.txt\"}", "status": "completed"},
            {"type": "custom_tool_call", "id": "ctc_1", "call_id": "c2", "name": "apply_patch", "input": "*** Begin Patch", "status": "completed"}
        ]),
    });
    let mut spoken = assistant_calls("reading on", vec![call("c3", "mcp__weather__forecast", json!({"city": "Seoul"}))]);
    spoken.phase = Some(Phase::Commentary);
    let steps = [
        vec![text(Role::System, "rules"), environment, text(Role::User, "find it")],
        vec![replayed, tool("c1", "file text"), tool("c2", "patched")],
        vec![spoken, tool("c3", "sunny")],
        vec![text(Role::Assistant, "done"), text(Role::User, "next")],
    ];
    let mut so_far = Vec::new();
    steps
        .into_iter()
        .map(|step| {
            so_far.extend(step);
            so_far.clone()
        })
        .collect()
}

/// `base`'s capabilities with where each model takes its instructions, as the catalog's facts decide it.
struct ByModel<F>(F);
impl<F: ModelFactsSource> ModelFactsSource for ByModel<F> {
    fn facts(&self, model: &str) -> ModelFacts {
        ModelFacts { instructions_after_input: mixdog_ai::providers::openai::config::instructions_after_input(model), ..self.0.facts(model) }
    }
}

/// Top-level instructions such a model reads after the input are outside what the next request shares with this one, so
/// the system text leads the input instead; the cache key stays the one the same text gives as instructions.
#[test]
fn a_model_that_takes_instructions_after_the_input_gets_its_system_text_as_the_first_message() {
    let identity = CodexIdentity { installation_id: "i".into(), user_agent: "ua".into(), version: "1".into(), beta_features: "b".into() };
    let mut req = request("gpt-6.2-astra", growing_transcripts("openai-responses").remove(0), session_tools(), None);
    req.options.session_id = Some("sess-1".into());
    let environment = "<environment_context>\ncwd: /w\n</environment_context>";

    let public = build(&OpenAiConfig::api_key(false, Arc::new(ByModel(Facts)), Arc::new(Ctx)), &req).map;
    assert!(!public.contains_key("instructions"), "{}", text_of(&public));
    assert_eq!(public["input"][0], json!({"type": "message", "role": "developer", "content": [{"type": "input_text", "text": "rules"}]}));
    assert_eq!(public["input"][1]["content"][0]["text"], environment);
    assert_eq!(public["input"][2]["role"], "user");
    let top_level = build(&OpenAiConfig::api_key(false, Arc::new(Facts), Arc::new(Ctx)), &req).map;
    assert_eq!(top_level["instructions"], "rules");
    assert_eq!(public["prompt_cache_key"], top_level["prompt_cache_key"]);

    let codex = build(&OpenAiConfig::codex(false, identity, Arc::new(ByModel(Facts)), Arc::new(Ctx)), &req).map;
    assert_eq!(codex["instructions"], "You are a helpful assistant.");
    assert_eq!(
        codex["input"][0],
        json!({"type": "message", "role": "developer", "content": [{"type": "input_text", "text": "rules"}], "internal_chat_message_metadata_passthrough": {}})
    );
    assert_eq!(codex["input"][1]["content"][0]["text"], environment);
}

/// A request as the provider's cache compares it, in the order the model reads it: the tools, then the input, with the
/// top-level instructions ahead of both, or behind the input for a model that takes them there. The input is left open,
/// as a later request continues it.
fn as_the_model_reads_it(body: &Map<String, Value>, instructions_after_input: bool) -> (String, usize) {
    let part = |key: &str| body.get(key).map(Value::to_string).unwrap_or_default();
    let input = body["input"].as_array().unwrap().iter().map(Value::to_string).collect::<Vec<_>>().join(",");
    let through_input = part("tools").len() + input.len();
    if instructions_after_input {
        (format!("{}{input}{}", part("tools"), part("instructions")), through_input)
    } else {
        (format!("{}{}{input}", part("instructions"), part("tools")), part("instructions").len() + through_input)
    }
}

/// The next request reads from cache what it shares with this one from the start: that has to be the whole of this
/// request through its input, the session's system text (`rules`) included.
fn assert_each_request_is_read_from_cache_by_the_next(shape: &str, instructions_after_input: bool, bodies: &[Map<String, Value>]) {
    for (at, pair) in bodies.windows(2).enumerate() {
        let (before, through_input) = as_the_model_reads_it(&pair[0], instructions_after_input);
        let (after, _) = as_the_model_reads_it(&pair[1], instructions_after_input);
        let shared = before.bytes().zip(after.bytes()).take_while(|(a, b)| a == b).count();
        assert!(shared >= through_input, "{shape}: request {} shares {shared} bytes with request {}, whose input ends at {through_input}", at + 2, at + 1);
        assert!(before[..shared].contains("rules"), "{shape}: the system text of request {} is outside what request {} shares with it", at + 1, at + 2);
        assert!(pair[1]["input"].as_array().unwrap().len() > pair[0]["input"].as_array().unwrap().len(), "{shape}: request {} adds nothing", at + 2);
    }
}

#[test]
fn each_request_of_a_session_is_read_from_cache_by_the_next_through_the_end_of_its_input() {
    use mixdog_ai::providers::openai::config::NoFacts;
    use mixdog_ai::providers::openai::config::instructions_after_input;

    let identity = || CodexIdentity { installation_id: "i".into(), user_agent: "ua".into(), version: "1".into(), beta_features: "b".into() };
    let first_party = [
        ("openai, capabilities declared", OpenAiConfig::api_key(false, Arc::new(ByModel(Facts)), Arc::new(Ctx))),
        ("openai, no catalog row", OpenAiConfig::api_key(false, Arc::new(ByModel(NoFacts)), Arc::new(Ctx))),
        ("openai-oauth, capabilities declared", OpenAiConfig::codex(false, identity(), Arc::new(ByModel(Facts)), Arc::new(Ctx))),
        ("openai-oauth, no catalog row", OpenAiConfig::codex(false, identity(), Arc::new(ByModel(NoFacts)), Arc::new(Ctx))),
    ];
    for (route, config) in &first_party {
        for model in ["gpt-6.2-astra", "gpt-6.2-sol", "ft:gpt-6.2-sol:acme::a1b2", "gpt-6.1-sol", "gpt-6-astra", "gpt-5.5"] {
            let bodies: Vec<_> = growing_transcripts("openai-responses")
                .into_iter()
                .map(|messages| {
                    let mut req = request(model, messages, deferred_tools(), Some("sess-1"));
                    req.options.session_id = Some("sess-1".into());
                    build(config, &req).map
                })
                .collect();
            assert_each_request_is_read_from_cache_by_the_next(&format!("{route}, {model}"), instructions_after_input(model), &bodies);
        }
    }
    for (route, profile) in [("compat gateway", gateway("x", true)), ("xai", xai_http())] {
        let bodies: Vec<_> = growing_transcripts(profile.input.replay_owner.as_str())
            .into_iter()
            .map(|messages| body_of(&profile, &BuildInputs::new(&request("m", messages, deferred_tools(), Some("sess-1")))))
            .collect();
        assert_each_request_is_read_from_cache_by_the_next(route, false, &bodies);
    }
}
