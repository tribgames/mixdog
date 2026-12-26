//! The model proxy end to end: a request survives the wire, the PC runs it on its own provider and
//! broker, and the server end sees the same events, retries and failures as a local send.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use mixdog_ai::admission::Admission;
use mixdog_ai::retry::StandardRetryDecider;
use mixdog_core_api::domain::mock::{MockAttempt, MockProvider};
use serde_json::json;

use super::*;

/// A state with the typed Gemini slot and the provider-owned keys that ride beside it.
fn provider_state() -> p::ProviderState {
    let mut state = p::ProviderState {
        gemini: Some(p::GeminiCacheState {
            cache_name: "cachedContents/abc".into(),
            cache_created_at: 1_700_000_000_000,
            cache_created_at_iter: 2,
            cache_expires_at: 1_700_000_300_000,
            cache_model: "gemini-2.5-pro".into(),
            cache_token_size: 4096,
            cache_prefix_content_count: 3,
            cache_prefix_hash: "h".into(),
            cache_credential_fingerprint: "f".into(),
        }),
        ..Default::default()
    };
    state.rest.insert("previousResponseId".into(), json!("r1"));
    state.rest.insert("xaiResponses".into(), json!({ "slot": [1, null, "x"] }));
    state
}

fn request() -> p::ModelRequest {
    let mut assistant = p::Message::new(p::Role::Assistant, p::Content::Text("calling".into()));
    assistant.tool_calls.push(p::ToolCall {
        id: "c1".into(),
        name: "read".into(),
        arguments: json!({ "path": "a" }),
        native_type: Some("custom_tool_call".into()),
    });
    assistant.phase = Some(p::Phase::Commentary);
    assistant.thinking_blocks = Some(json!([{ "type": "thinking" }]));
    assistant.turn_reminder = Some("remember".into());
    assistant.push_replay(p::ProviderReplay { owner: "openai".into(), items: json!([1, 2]) });
    let mut user = p::Message::new(
        p::Role::User,
        p::Content::Parts(vec![
            p::ContentPart::Text("hi".into(), None),
            p::ContentPart::Image(p::ImageSource::Base64 { data: "AAAA".into(), mime_type: "image/png".into(), width: None, height: None }),
            p::ContentPart::File { source: p::BinarySource::Base64("QUJD".into()), mime_type: "text/plain".into(), filename: Some("a.txt".into()), text: None },
            p::ContentPart::Document { source: p::DocumentSource::Text { media_type: None, data: "d".into() }, title: Some("T".into()) },
        ]),
    );
    user.source = Some(p::MessageSource::TailReminder);
    user.cache_tier = Some(p::CacheTier::Env);
    let mut options = p::RequestOptions {
        session_id: Some("s".into()),
        prompt_cache_scope: Some("shared".into()),
        xai_responses_cache_scope: Some("prefix".into()),
        effort: Some("high".into()),
        fast: true,
        iteration: 3,
        temperature: p::Temperature::new(0.5),
        model_parameters: Some(json!({ "serviceTier": "priority" })),
        thread: Some(p::RequestThread { id: ThreadId::from("t1"), window: 2, turn: Some(TurnId::from("u1")), turn_started_at_ms: None }),
        shared_cache_prefix_count: Some(4),
        provider_state: Some(provider_state()),
        effort_projection: Some(p::EffortProjection { initial_effort: "low".into(), updates: BTreeMap::from([(2, "high".into())]) }),
        ..Default::default()
    };
    options.hosted_tools.push(p::HostedTool::WebSearch(p::HostedWebSearch {
        tool_type: "web_search".into(),
        allowed_domains: vec!["a.com".into()],
        user_location: Some(p::UserLocation { country: Some("KR".into()), ..Default::default() }),
        max_uses: None,
        context_size: Some("low".into()),
        include_sources: true,
    }));
    p::ModelRequest {
        model: "gpt-5".into(),
        messages: vec![user, assistant],
        tools: vec![p::ToolDefinition {
            name: "read".into(),
            description: "d".into(),
            input_schema: json!({ "type": "object" }),
            defer_loading: true,
            freeform: None,
        }],
        options,
    }
}

#[test]
fn a_request_survives_the_wire() {
    let sent = request();
    let text = serde_json::to_string(&w::ProxyCall::Send { provider: "openai".into(), request: Box::new(request_out(&sent)) }).unwrap();
    let w::ProxyCall::Send { request, .. } = serde_json::from_str(&text).unwrap() else { panic!("not a send") };
    assert_eq!(request_in(*request).unwrap(), sent);
}

/// A request cut after a batch whose last row is a skill body (stamped as the cut request's tail), then closed by a Stop or
/// taken over by two of the user's messages, is the same Anthropic body on the PC as at home: the stamp, the prompt and the
/// typed record cross the wire, so neither the Stop's line nor the user's words fold into the already-sent result. A peer that
/// predates those fields reads the prompt's `source` alias, which keeps the words out of the result as well.
#[test]
fn a_cut_request_lowers_to_the_same_anthropic_body_after_the_proxy() {
    use mixdog_ai::providers::anthropic::{AnthropicCodec, AnthropicConfig, Flavor};
    use mixdog_core_api::domain::provider::WireCodec;
    let user = |text: &str, source: Option<p::MessageSource>, typed: bool| {
        let mut message = p::Message::new(p::Role::User, p::Content::Text(text.into()));
        message.source = source;
        message.typed = typed;
        message
    };
    let prompt = |text: &str| user(text, Some(p::MessageSource::Prompt), true);
    let mut asked = p::Message::new(p::Role::Assistant, p::Content::Text("".into()));
    for (id, name) in [("toolu_1", "Skill"), ("toolu_2", "shell")] {
        asked.tool_calls.push(p::ToolCall { id: id.into(), name: name.into(), arguments: json!({}), native_type: None });
    }
    let result = |id: &str, text: &str| {
        let mut message = p::Message::new(p::Role::Tool, p::Content::Text(text.into()));
        message.tool_call_id = Some(id.into());
        message
    };
    const SKILL: &str = "<mixdog-runtime kind=\"context-attachment\">\n<skill>\n<name>demo</name>\nSteps.\n</skill>\n</mixdog-runtime>";
    let mut skill = user(SKILL, None, false);
    skill.sent_request_tail = true;
    let cut = vec![prompt("go"), asked, result("toolu_1", "Loaded skill: demo"), result("toolu_2", "built"), skill];
    let stop = user("<mixdog-runtime kind=\"runtime-control\">\n[Request interrupted by user]\n</mixdog-runtime>", None, false);
    let steered = user("and this", Some(p::MessageSource::Steering), true);
    let codec = AnthropicCodec::new(Flavor::ApiKey, AnthropicConfig::new(Arc::new(|_: &str| None)));
    let encoded = |request: &p::ModelRequest| -> Value { serde_json::from_slice(&codec.encode(request).expect("encodes").body).expect("JSON") };
    for tail in [vec![stop, prompt("next")], vec![prompt("?"), prompt("이거 먼저"), steered]] {
        let sent =
            p::ModelRequest { model: "claude-sonnet-4-6".into(), messages: [cut.clone(), tail].concat(), tools: Vec::new(), options: Default::default() };
        let text = serde_json::to_string(&request_out(&sent)).unwrap();
        let home = encoded(&sent);
        assert_eq!(encoded(&request_in(serde_json::from_str(&text).unwrap()).unwrap()), home, "the PC sends what home would");
        // The cut request's last result, as it sent it: the skill body folded in, nothing after it.
        assert_eq!(home["messages"][2]["content"][1]["content"], json!(format!("built\n\n{SKILL}")), "{home}");
        // What a peer that predates the fields reads: the alias, no stamp, no record.
        let mut old: Value = serde_json::from_str(&text).unwrap();
        for message in old["messages"].as_array_mut().unwrap() {
            for key in ["prompt", "sentRequestTail", "typed"] {
                message.as_object_mut().unwrap().shift_remove(key);
            }
        }
        let old = encoded(&request_in(serde_json::from_value(old).unwrap()).unwrap());
        let outputs: String = old["messages"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|message| message["content"].as_array().cloned().unwrap_or_default())
            .filter(|block| block["type"] == "tool_result")
            .map(|block| block["content"].to_string())
            .collect();
        assert!(!outputs.contains("next") && !outputs.contains("이거 먼저") && !outputs.contains("and this"), "{old}");
    }
}

#[test]
fn proxied_text_blocks_keep_cache_markers_at_their_original_positions() {
    use mixdog_ai::providers::compat::{CompatChatCodec, CompatConfig, CompatProfile};
    use mixdog_core_api::domain::provider::WireCodec;

    let mut sent = request();
    sent.messages = vec![p::Message::new(
        p::Role::System,
        p::Content::Parts(vec![
            p::ContentPart::Text("before".into(), None),
            p::ContentPart::Text(
                "marked".into(),
                Some(
                    json!({
                        "cache_control": { "type": "ephemeral", "ttl": "1h" },
                        "localOnly": "not forwarded",
                    })
                    .as_object()
                    .unwrap()
                    .clone(),
                ),
            ),
            p::ContentPart::Text("after".into(), None),
        ]),
    )];
    let wire = serde_json::to_string(&request_out(&sent)).unwrap();
    assert!(!wire.contains("localOnly"));
    assert!(wire.contains(r#""cacheControl":{"type":"ephemeral","ttl":"1h"}"#));
    let got = request_in(serde_json::from_str(&wire).unwrap()).unwrap();
    let encoded = CompatChatCodec::new(CompatProfile::openrouter(), CompatConfig::default()).encode(&got).unwrap();
    let body: Value = serde_json::from_slice(&encoded.body).unwrap();
    assert_eq!(
        body["messages"][0]["content"],
        json!([
            { "type": "text", "text": "before" },
            { "type": "text", "text": "marked", "cache_control": { "type": "ephemeral", "ttl": "1h" } },
            { "type": "text", "text": "after" },
        ])
    );
}

/// The account that served an answer rides on the history the server sends back, so the PC's pool keeps the next turn on it
/// (Node's `providerMetadata.accountRouting`, read by `sessionAccountId` and `customKeyServedBy`; the PC's pool reads it as
/// `KeyPool`'s bound hint).
#[test]
fn the_account_that_served_an_answer_rides_on_the_history() {
    let mut sent = request();
    let mut served = p::Message::new(p::Role::Assistant, p::Content::Text("ok".into()));
    served.account_routing = Some(p::AccountRouting { provider: "custom-x".into(), account_id: "k2".into(), session_account_id: Some("k1".into()) });
    sent.messages.push(served);
    let text = serde_json::to_string(&request_out(&sent)).unwrap();
    assert!(text.contains(r#""accountRouting":{"provider":"custom-x","accountId":"k2","sessionAccountId":"k1"}"#), "{text}");
    let got = request_in(serde_json::from_str(&text).unwrap()).unwrap();
    assert_eq!(got.messages.last().unwrap().account_routing, sent.messages.last().unwrap().account_routing);
}

#[test]
fn the_senders_scope_and_unresolved_references_stay_home() {
    let mut sent = request();
    sent.messages[0] = p::Message::new(
        p::Role::User,
        p::Content::Parts(vec![p::ContentPart::File {
            source: p::BinarySource::AttachmentRef("blob-1".into()),
            mime_type: "application/pdf".into(),
            filename: Some("C:\\x\\y.pdf".into()),
            text: None,
        }]),
    );
    sent.options.transport_scope = Some("sender-scope".into());
    sent.options.model_max_output_tokens = Some(9);
    let text = serde_json::to_string(&request_out(&sent)).unwrap();
    assert!(!text.contains("blob-1") && !text.contains("sender-scope"));
    let got = request_in(serde_json::from_str(&text).unwrap()).unwrap();
    assert_eq!(got.messages[0].content, p::Content::Parts(vec![p::ContentPart::Text("[attachment unavailable: y.pdf]".into(), None)]));
    assert_eq!((got.options.transport_scope, got.options.model_max_output_tokens), (None, None));
}

#[test]
fn a_listed_model_keeps_its_name_window_and_wire_over_the_wire() {
    let mut listed = p::ModelRecord::new("gpt-5.6-sol");
    listed.name = Some("gpt-5.6-sol".into());
    listed.context_window = Some(272_000);
    listed.max_context_window = Some(1_000_000);
    listed.runtime_context_window = Some(16_384);
    listed.input_cost_per_m = Some(0.4);
    listed.output_cost_per_m = Some(1.6);
    listed.cache_read_cost_per_m = Some(0.0);
    // Every fact the `model/list` row reads crosses with the model.
    listed.provider_name = Some("Gateway".into());
    listed.manual = true;
    listed.supports_reasoning_effort_updates = Some(true);
    listed.supports_prompt_caching = Some(true);
    listed.reasoning_content_field = Some("reasoning_content".into());
    listed.picker.tier = Some("version".into());
    listed.picker.latest = true;
    listed.picker.description = Some("a model".into());
    listed.picker.default_service_tier = Some("priority".into());
    listed.picker.default_model_parameters = [("context".to_owned(), "272k".to_owned())].into();
    listed.picker.default_fast = true;
    listed.picker.supports_max_mode = true;
    for wire in
        [None, Some(p::WireIds::One("sol-wire".into())), Some(p::WireIds::Tiers(vec![("high".into(), "sol-high".into()), ("low".into(), "sol-low".into())]))]
    {
        listed.wire = wire;
        let text = serde_json::to_string(&model_out(&listed)).unwrap();
        assert_eq!(model_in(serde_json::from_str(&text).unwrap()), listed);
    }
}

#[test]
fn the_wire_ids_are_nodes_row_shape() {
    // Node rows carry `wire` as a bare id or as `{ level: id }`.
    let row = |wire: serde_json::Value| {
        let mut model = serde_json::to_value(model_out(&p::ModelRecord::new("m"))).unwrap();
        model["wire"] = wire;
        model_in(serde_json::from_value(model).unwrap()).wire
    };
    assert_eq!(row(json!("m-wire")), Some(p::WireIds::One("m-wire".into())));
    assert_eq!(row(json!({ "xhigh": "m-x", "low": "m-l" })), Some(p::WireIds::Tiers(vec![("xhigh".into(), "m-x".into()), ("low".into(), "m-l".into())])));
    let mut listed = p::ModelRecord::new("m");
    listed.wire = Some(p::WireIds::Tiers(vec![("xhigh".into(), "m-x".into()), ("low".into(), "m-l".into())]));
    assert_eq!(serde_json::to_value(model_out(&listed)).unwrap()["wire"], json!({ "xhigh": "m-x", "low": "m-l" }));
    listed.wire = Some(p::WireIds::One("m-wire".into()));
    assert_eq!(serde_json::to_value(model_out(&listed)).unwrap()["wire"], json!("m-wire"));
}

#[test]
fn a_bad_temperature_is_refused() {
    let mut wire = request_out(&request());
    wire.options.temperature = Some(-1.0);
    assert_eq!(request_in(wire), Err(Invalid("invalid temperature -1".into())));
}

/// The variant's name. No wildcard: a `StreamEvent` variant added without a wire form (and a sample below) stops compiling here.
fn variant_name(event: &p::StreamEvent) -> &'static str {
    use p::StreamEvent as E;
    match event {
        E::ItemStart { .. } => "ItemStart",
        E::TextDelta(_) => "TextDelta",
        E::ReasoningDelta(_) => "ReasoningDelta",
        E::ProgressDelta(_) => "ProgressDelta",
        E::ThinkingTokens(_) => "ThinkingTokens",
        E::ReasoningReplay(_) => "ReasoningReplay",
        E::ReasoningHeld(_) => "ReasoningHeld",
        E::ReasoningRedacted => "ReasoningRedacted",
        E::ToolCallStart { .. } => "ToolCallStart",
        E::ToolCallIdRenamed { .. } => "ToolCallIdRenamed",
        E::ToolCallArgsDelta { .. } => "ToolCallArgsDelta",
        E::ToolCallDone(_) => "ToolCallDone",
        E::Usage(_) => "Usage",
        E::Refusal(_) => "Refusal",
        E::Citation(_) => "Citation",
        E::ServerToolBlock(_) => "ServerToolBlock",
        E::ProviderKeepalive => "ProviderKeepalive",
        E::Progress(_) => "Progress",
        E::ChunkProgress(_) => "ChunkProgress",
        E::FinalContent(_) => "FinalContent",
        E::ReturnedCalls(_) => "ReturnedCalls",
        E::ThinkingBlocks(_) => "ThinkingBlocks",
        E::ProviderState(_) => "ProviderState",
        E::Notice { .. } => "Notice",
        E::ServedModel(_) => "ServedModel",
        E::ProviderMetadata(_) => "ProviderMetadata",
        E::ResponseId(_) => "ResponseId",
        E::AccountRouting(_) => "AccountRouting",
        E::AccountStage(_) => "AccountStage",
        E::WireRerouted(_) => "WireRerouted",
        E::OutputStarted => "OutputStarted",
        E::ContentSummary { .. } => "ContentSummary",
        E::Completed { .. } => "Completed",
    }
}

const STREAM_EVENT_VARIANTS: [&str; 33] = [
    "ProgressDelta",
    "ThinkingTokens",
    "AccountRouting",
    "AccountStage",
    "WireRerouted",
    "OutputStarted",
    "ContentSummary",
    "ItemStart",
    "TextDelta",
    "ReasoningDelta",
    "ReasoningReplay",
    "ReasoningHeld",
    "ReasoningRedacted",
    "ToolCallStart",
    "ToolCallIdRenamed",
    "ToolCallArgsDelta",
    "ToolCallDone",
    "Usage",
    "Refusal",
    "Citation",
    "ServerToolBlock",
    "ProviderKeepalive",
    "Progress",
    "ChunkProgress",
    "FinalContent",
    "ReturnedCalls",
    "ThinkingBlocks",
    "ProviderState",
    "Notice",
    "ServedModel",
    "ProviderMetadata",
    "ResponseId",
    "Completed",
];

fn call(id: &str) -> p::ToolCall {
    p::ToolCall { id: id.into(), name: "read".into(), arguments: json!({ "path": id }), native_type: None }
}

fn stream_event_samples() -> Vec<p::StreamEvent> {
    let state = provider_state();
    vec![
        p::StreamEvent::ItemStart { kind: p::ItemKind::Tool, phase: None },
        p::StreamEvent::ItemStart { kind: p::ItemKind::Text, phase: Some(p::Phase::Commentary) },
        p::StreamEvent::TextDelta("a".into()),
        p::StreamEvent::ReasoningDelta("b".into()),
        p::StreamEvent::ProgressDelta("reading".into()),
        p::StreamEvent::ThinkingTokens(1_250),
        p::StreamEvent::ReasoningReplay(p::ProviderReplay { owner: "openai".into(), items: json!([{ "id": "rs1" }]) }),
        p::StreamEvent::ReasoningHeld(true),
        p::StreamEvent::ReasoningRedacted,
        p::StreamEvent::ToolCallStart { id: "c1".into(), name: "read".into() },
        p::StreamEvent::ToolCallIdRenamed { from: "call_0000000000000001".into(), to: "c1".into() },
        p::StreamEvent::ToolCallArgsDelta { id: "c1".into(), delta: "{\"p".into() },
        p::StreamEvent::ToolCallDone(call("c1")),
        p::StreamEvent::Usage(p::Usage { input_tokens: 3, output_tokens: 1, ..Default::default() }),
        p::StreamEvent::Refusal("no".into()),
        p::StreamEvent::Citation(json!({ "url": "u" })),
        p::StreamEvent::ServerToolBlock(json!({ "type": "server_tool_use" })),
        p::StreamEvent::ProviderKeepalive,
        p::StreamEvent::Progress(p::ProgressKind::Semantic),
        p::StreamEvent::Progress(p::ProgressKind::Reasoning),
        p::StreamEvent::Progress(p::ProgressKind::Text),
        p::StreamEvent::Progress(p::ProgressKind::Tool),
        p::StreamEvent::ChunkProgress(None),
        p::StreamEvent::ChunkProgress(Some(p::ProgressKind::Tool)),
        p::StreamEvent::FinalContent("final".into()),
        p::StreamEvent::ReturnedCalls(vec![call("c1"), p::ToolCall { native_type: Some("custom_tool_call".into()), ..call("c2") }]),
        p::StreamEvent::ReturnedCalls(Vec::new()),
        p::StreamEvent::ThinkingBlocks(json!([{ "type": "thinking", "signature": "s" }])),
        p::StreamEvent::ProviderState(state),
        p::StreamEvent::Notice { message: "m".into(), warn: true, notice: None },
        p::StreamEvent::ServedModel("gemini-3.8-flash".into()),
        p::StreamEvent::ProviderMetadata(json!({ "anthropicFallbacks": [{ "trigger": "refusal" }] })),
        p::StreamEvent::ResponseId("resp_1".into()),
        p::StreamEvent::AccountRouting(p::AccountRouting { provider: "custom-x".into(), account_id: "k2".into(), session_account_id: Some("k2".into()) }),
        p::StreamEvent::AccountStage(p::AccountStage::Switching { message: "Quota exhausted — switching to the next account".into() }),
        p::StreamEvent::AccountStage(p::AccountStage::Changed { provider: "custom-x".into(), account_id: "k2".into(), at: 1 }),
        p::StreamEvent::WireRerouted(json!({ "provider": "openrouter", "model": "m", "wire": "chat", "source": "reroute", "loweredAssistantCount": 0 })),
        p::StreamEvent::OutputStarted,
        p::StreamEvent::ContentSummary { has_thinking: true, block_types: vec!["thinking_delta".into(), "text_delta".into()] },
        p::StreamEvent::Completed { stop: Some(p::StopReason::ToolUse), pricing_model: None, request_ms: None },
    ]
}

#[test]
fn every_stream_event_survives_the_wire() {
    let events = stream_event_samples();
    let mut seen: Vec<&str> = events.iter().map(variant_name).collect();
    seen.sort_unstable();
    seen.dedup();
    let mut all = STREAM_EVENT_VARIANTS.to_vec();
    all.sort_unstable();
    assert_eq!(seen, all, "a sample for every StreamEvent variant");
    for event in events {
        let text = serde_json::to_string(&event_out(&event)).unwrap();
        // The PC's account id stays on the PC: the server reads the change without it.
        let arrives = match event {
            p::StreamEvent::AccountStage(p::AccountStage::Changed { provider, at, .. }) => {
                assert!(!text.contains("k2"), "{text}");
                p::StreamEvent::AccountStage(p::AccountStage::Changed { provider, account_id: String::new(), at })
            }
            // The wire has no word for these two: the model reasons.
            p::StreamEvent::ReasoningHeld(_) | p::StreamEvent::ReasoningRedacted => p::StreamEvent::Progress(p::ProgressKind::Reasoning),
            other => other,
        };
        assert_eq!(event_in(serde_json::from_str(&text).unwrap()).unwrap(), Incoming::Event(arrives), "{text}");
    }
}

#[tokio::test(start_paused = true)]
async fn tool_call_id_renamed_survives_model_proxy_wire_for_interleaved_identical_args() {
    use mixdog_core_api::domain::provider::ProviderAdapter as _;

    let _tokens = mixdog_rt::testing::tokens();
    let original = vec![
        p::StreamEvent::ToolCallStart { id: "call_synth_1".into(), name: "lookup".into() },
        p::StreamEvent::ToolCallStart { id: "call_synth_0".into(), name: "lookup".into() },
        p::StreamEvent::ToolCallIdRenamed { from: "call_synth_0".into(), to: "call_real_0".into() },
        p::StreamEvent::ToolCallIdRenamed { from: "call_synth_1".into(), to: "call_real_1".into() },
        p::StreamEvent::ToolCallDone(p::ToolCall { id: "call_real_0".into(), name: "lookup".into(), arguments: json!({}), native_type: None }),
        p::StreamEvent::ToolCallDone(p::ToolCall { id: "call_real_1".into(), name: "lookup".into(), arguments: json!({}), native_type: None }),
        p::StreamEvent::Completed { stop: Some(p::StopReason::ToolUse), pricing_model: None, request_ms: Some(1) },
    ];

    let collected = Mutex::new(Vec::new());
    let (_tx, rx) = std::sync::mpsc::channel();
    let mut pc_sink = EventSink { events: &Collect(&collected), excluded: rx };
    for event in &original {
        pc_sink.event(event.clone());
    }
    let mut wire_events: Vec<Value> = collected.into_inner().unwrap().into_iter().map(|ev| serde_json::to_value(ev).unwrap()).collect();
    wire_events.insert(2, json!({ "type": "futureUnknownEvent", "x": 1 }));

    struct ReplayWire(Vec<Value>);
    #[async_trait]
    impl ModelProxyTransport for ReplayWire {
        async fn execute(&self, _: Value, events: &mut (dyn FnMut(Value) + Send), _: &CancellationToken) -> Result<Value, ProxyError> {
            for ev in &self.0 {
                events(ev.clone());
            }
            Ok(serde_json::to_value(w::ProxyAnswer::Sent { attempts: 1 }).unwrap())
        }
    }

    let adapter = crate::domains::ai_admin::model_proxy_adapter::ProxiedAdapter::new(
        "mock",
        w::ProxyTraits::default(),
        Arc::new(ReplayWire(wire_events)),
        Arc::new(NoStore),
    );
    let mut stream = adapter.attempt(Arc::new(hi())).await.unwrap();
    let mut decoded = Vec::new();
    while let Some(item) = stream.next().await {
        decoded.push(item.unwrap());
    }
    assert_eq!(decoded, original);
}

#[test]
fn the_progress_final_content_returned_call_and_thinking_block_events_keep_their_wire_form() {
    let wire = |event: p::StreamEvent| serde_json::to_value(event_out(&event)).unwrap();
    assert_eq!(wire(p::StreamEvent::Progress(p::ProgressKind::Tool)), json!({ "type": "progress", "kind": "tool" }));
    assert_eq!(wire(p::StreamEvent::ChunkProgress(None)), json!({ "type": "chunkProgress", "kind": null }));
    assert_eq!(wire(p::StreamEvent::FinalContent("f".into())), json!({ "type": "finalContent", "text": "f" }));
    assert_eq!(wire(p::StreamEvent::ThinkingBlocks(json!([1]))), json!({ "type": "thinkingBlocks", "value": [1] }));
    assert_eq!(
        wire(p::StreamEvent::ReturnedCalls(vec![call("c1")])),
        json!({ "type": "returnedCalls", "calls": [{ "id": "c1", "name": "read", "arguments": { "path": "c1" }, "nativeType": null }] }),
    );
}

/// The session's provider state crosses the wire whole, in both directions, with no fallback for a state that cannot
/// be written: the JSON built for the wire is what serde writes for the type (so every key Node's `providerState`
/// has is there), the event and the request each carry it, and the other end reads back the same state.
#[test]
fn the_provider_state_crosses_the_wire_whole() {
    let state = provider_state();
    assert_eq!(state.to_json(), serde_json::to_value(&state).unwrap());
    assert_eq!(p::ProviderState::default().to_json(), json!({}));
    assert_eq!(
        state.to_json()["gemini"],
        json!({
            "cacheName": "cachedContents/abc",
            "cacheCreatedAt": 1_700_000_000_000_u64,
            "cacheCreatedAtIter": 2,
            "cacheExpiresAt": 1_700_000_300_000_u64,
            "cacheModel": "gemini-2.5-pro",
            "cacheTokenSize": 4096,
            "cachePrefixContentCount": 3,
            "cachePrefixHash": "h",
            "cacheCredentialFingerprint": "f",
        }),
    );
    let w::ProxyEvent::ProviderState { state: sent } = event_out(&p::StreamEvent::ProviderState(state.clone())) else { panic!("not a state") };
    assert_eq!(sent, state.to_json());
    assert_eq!(sent["xaiResponses"], json!({ "slot": [1, null, "x"] }));
    assert_eq!(event_in(w::ProxyEvent::ProviderState { state: sent }).unwrap(), Incoming::Event(p::StreamEvent::ProviderState(state.clone())));
    // A state this core cannot read is refused, not replaced by an empty one.
    assert!(event_in(w::ProxyEvent::ProviderState { state: json!({ "gemini": 3 }) }).is_err());
    let mut asked = request();
    asked.options.provider_state = Some(state.clone());
    assert_eq!(request_out(&asked).options.provider_state, Some(state.to_json()));
    assert_eq!(request_in(request_out(&asked)).unwrap().options.provider_state, Some(state));
}

/// A proxied send of a pinned session goes out on the PC through the pinned account; an older peer that sends no pin
/// is read as unpinned.
#[test]
fn a_pinned_sends_account_crosses_the_wire() {
    let mut asked = request();
    asked.options.account_pin = Some("acct-b".into());
    assert_eq!(request_in(request_out(&asked)).unwrap().options.account_pin.as_deref(), Some("acct-b"));
    let mut older = serde_json::to_value(request_out(&request())).unwrap();
    older["options"].as_object_mut().unwrap().remove("accountPin");
    assert_eq!(request_in(serde_json::from_value(older).unwrap()).unwrap().options.account_pin, None);
}

/// A quota stop the user's own settings made keeps its hold and what it covers across the wire, so the server's card says
/// why; a failure from a peer that predates them, or with a hold this side does not know, reads as having none.
#[test]
fn a_quota_stops_hold_and_scope_cross_the_wire() {
    let mut capped = p::ProviderError::new(p::ErrorKind::QuotaExhausted, p::DeliveryState::NotSent);
    capped.reset_at = Some(std::time::UNIX_EPOCH + std::time::Duration::from_millis(1_800_000_000_000));
    capped.quota_hold = Some(p::QuotaHold::Cap { percent: 80 });
    capped.quota_limit_scope = Some(p::QuotaLimitScope::Model { models: vec!["gpt-5".into()], except: Vec::new() });
    let wire = serde_json::to_value(failure_out(&capped, w::ProxyOutcome::Provider)).unwrap();
    let (back, _) = failure_in(serde_json::from_value(wire.clone()).unwrap()).unwrap();
    assert_eq!((back.quota_hold, back.quota_limit_scope.clone(), back.reset_at), (capped.quota_hold, capped.quota_limit_scope.clone(), capped.reset_at));

    let mut missing = p::ProviderError::new(p::ErrorKind::QuotaExhausted, p::DeliveryState::NotSent);
    missing.quota_hold = Some(p::QuotaHold::PinMissing);
    let (back, _) = failure_in(serde_json::from_value(serde_json::to_value(failure_out(&missing, w::ProxyOutcome::Provider)).unwrap()).unwrap()).unwrap();
    assert_eq!(back.quota_hold, Some(p::QuotaHold::PinMissing));

    let mut older = wire.clone();
    older.as_object_mut().unwrap().retain(|key, _| key != "quotaHold" && key != "quotaLimitScope");
    let (back, _) = failure_in(serde_json::from_value(older).unwrap()).unwrap();
    assert_eq!((back.quota_hold, back.quota_limit_scope.clone()), (None, None));
    let mut newer = wire;
    newer["quotaHold"] = json!({ "kind": "somethingLater" });
    assert_eq!(failure_in(serde_json::from_value(newer).unwrap()).unwrap().0.quota_hold, None);
}

#[test]
fn events_and_failures_survive_the_wire() {
    let usage =
        p::Usage { input_tokens: 5, output_tokens: 2, cache_read_tokens: 1, raw: Some(json!({ "x": 1 })), cost: Some(p::UsdTicks(7)), ..Default::default() };
    for event in [
        p::StreamEvent::ItemStart { kind: p::ItemKind::Reasoning, phase: Some(p::Phase::FinalAnswer) },
        p::StreamEvent::TextDelta("a".into()),
        p::StreamEvent::ReasoningReplay(p::ProviderReplay { owner: "openai".into(), items: json!([1]) }),
        p::StreamEvent::ToolCallDone(p::ToolCall { id: "c".into(), name: "n".into(), arguments: json!({}), native_type: None }),
        p::StreamEvent::Usage(usage.clone()),
        p::StreamEvent::ProviderKeepalive,
        p::StreamEvent::Completed { stop: Some(p::StopReason::Other("x".into())), pricing_model: None, request_ms: None },
        p::StreamEvent::Completed { stop: None, pricing_model: None, request_ms: None },
        p::StreamEvent::Completed { stop: Some(p::StopReason::EndTurn), pricing_model: Some("zen-3".into()), request_ms: Some(1_250) },
    ] {
        let text = serde_json::to_string(&event_out(&event)).unwrap();
        assert_eq!(event_in(serde_json::from_str(&text).unwrap()).unwrap(), Incoming::Event(event));
    }
    let mut error = p::ProviderError::new(p::ErrorKind::RateLimited, p::DeliveryState::Accepted);
    error.status = Some(429);
    error.retry_after = Some(Duration::from_millis(1500));
    error.exposure.text_emitted = true;
    error.transport = Some(p::TransportFault::KeepaliveExpired { transport: TransportKind::WebSocket });
    error.partial_usage = Some(Box::new(usage));
    error.message = "failed with Bearer abcdefghijkl".into();
    error.notices = vec![
        p::ProviderNotice { message: "served as another model".into(), warn: true, notice: None },
        p::ProviderNotice { message: "info only".into(), warn: false, notice: None },
    ];
    let wire = failure_out(&error, w::ProxyOutcome::Fallback { model: "m2".into() });
    assert_eq!(wire.message, "failed with [redacted]");
    let (back, outcome) = failure_in(serde_json::from_str(&serde_json::to_string(&wire).unwrap()).unwrap()).unwrap();
    error.message = "failed with [redacted]".into();
    assert_eq!((back, outcome), (error, w::ProxyOutcome::Fallback { model: "m2".into() }));
}

// -- both ends over a loopback ---------------------------------------------------------------

struct Mock(Arc<MockProvider>);

#[async_trait]
impl ProviderLookup for Mock {
    async fn adapter(&self, name: &str) -> Option<Arc<dyn p::ProviderAdapter>> {
        (name == "mock").then(|| self.0.clone() as Arc<dyn p::ProviderAdapter>)
    }
}

struct Quota;
#[async_trait]
impl QuotaProbe for Quota {
    async fn usable(&self, _: &str, model: &str) -> Result<bool, String> {
        if model == "broken" {
            return Err("usage fetch failed".into());
        }
        Ok(model == "ok")
    }
}

struct Wires;
#[async_trait]
impl WireRouter for Wires {
    async fn route(&self, _: &dyn p::ProviderAdapter, _: &str, context: w::ProxyRouteContext) -> Result<Option<w::ProxyWireRoute>, p::ProviderError> {
        Ok(context.agent.then_some(w::ProxyWireRoute { wire: w::ProxyWire::Messages, source: w::ProxyRouteSource::Family, profile_id: "mock:messages".into() }))
    }
}

struct Config;
#[async_trait]
impl ProviderConfigSource for Config {
    async fn public(&self) -> Result<(Vec<(String, w::ProxyProviderInfo)>, bool), String> {
        Ok((Vec::new(), true))
    }
}

/// The PC end behind the transport the server end calls.
pub(in crate::domains::ai_admin) struct Loopback(pub(in crate::domains::ai_admin) ProxyRunner);

struct Collect<'a>(&'a Mutex<Vec<w::ProxyEvent>>);
impl ProxyEvents for Collect<'_> {
    fn emit(&self, event: w::ProxyEvent) {
        self.0.lock().unwrap().push(event);
    }
}

#[async_trait]
impl ModelProxyTransport for Loopback {
    async fn execute(&self, call: Value, events: &mut (dyn FnMut(Value) + Send), cancel: &CancellationToken) -> Result<Value, ProxyError> {
        let call: w::ProxyCall = serde_json::from_value(call).expect("a typed call");
        let collected = Mutex::new(Vec::new());
        let result = self.0.run(call, None, &Collect(&collected), cancel).await;
        for event in collected.into_inner().unwrap() {
            events(serde_json::to_value(event).unwrap());
        }
        match result {
            Ok(answer) => Ok(serde_json::to_value(answer).unwrap()),
            Err(failure) => Err(ProxyError::Remote(serde_json::to_value(failure).unwrap())),
        }
    }
}

struct NoStore;
#[async_trait]
impl AttachmentReader for NoStore {
    async fn read(&self, _: &str) -> Result<Vec<u8>, ReadError> {
        Err(ReadError::Permanent)
    }
}

#[derive(Default)]
struct Sink {
    events: Vec<p::StreamEvent>,
    discards: u32,
    abandoned: Vec<(u64, u64)>,
}

impl AttemptSink for Sink {
    fn event(&mut self, event: p::StreamEvent) {
        self.events.push(event);
    }
    fn discard(&mut self) {
        self.discards += 1;
        self.events.clear();
    }
    fn abandoned(&mut self, usage: &p::Usage, _: Option<&str>) {
        self.abandoned.push((usage.input_tokens, usage.output_tokens));
    }
}

/// A PC with no network: its catalog lists what models says and fetches nothing.
struct Offline;

#[async_trait]
impl mixdog_ai::transport::HttpSend for Offline {
    async fn send(&self, _: p::WireRequest, _exchange: mixdog_ai::transport::Exchange) -> Result<mixdog_ai::transport::HttpResponse, p::ProviderError> {
        Err(p::ProviderError::new(p::ErrorKind::Transient, p::DeliveryState::NotSent))
    }
}

pub(in crate::domains::ai_admin) fn hi() -> p::ModelRequest {
    p::ModelRequest {
        model: "m".into(),
        messages: vec![p::Message::new(p::Role::User, p::Content::Text("hi".into()))],
        tools: Vec::new(),
        options: p::RequestOptions::default(),
    }
}

pub(in crate::domains::ai_admin) fn rejected(status: u16) -> MockAttempt {
    MockAttempt::Rejected(p::ErrorResponse { status: Some(status), headers: Vec::new(), body: Vec::new() })
}

/// Node's `ModelProxyUnavailableError` (model-proxy-channel.mjs `request` with no client): the text a
/// send with no PC behind it reports, and a transient failure that sent nothing.
#[test]
fn a_send_with_no_pc_reads_as_nodes_model_proxy_unavailable_error() {
    let text = "model proxy unavailable: no desktop client is connected to run model calls";
    let SendError::Provider(error) = execution_error(ProxyError::Unavailable(text.into())) else { panic!("not a provider error") };
    assert_eq!(error.message, text);
    assert_eq!((error.kind, error.delivery), (p::ErrorKind::Transient, p::DeliveryState::NotSent));
}

/// A PC lost after it took the call up may have sent it: the failure records an unknown delivery, never "nothing sent".
#[test]
fn a_pc_lost_mid_call_leaves_the_delivery_unknown() {
    let text = "model proxy unavailable: the desktop client disconnected";
    let SendError::Provider(error) = execution_error(ProxyError::Lost(text.into())) else { panic!("not a provider error") };
    assert_eq!(error.message, text);
    assert_eq!((error.kind, error.delivery), (p::ErrorKind::Transient, p::DeliveryState::Ambiguous));
}

async fn catalog(models: &[(&str, &str)]) -> Arc<mixdog_ai::catalog::CatalogService> {
    use mixdog_ai::catalog::{CatalogSnapshot, ModelRecord};
    let mut snapshot = CatalogSnapshot::default();
    for (provider, id) in models {
        snapshot.models.entry((*provider).into()).or_default().push(ModelRecord::new((*provider).into(), *id));
    }
    catalog_asking(snapshot, Vec::new()).await
}

async fn catalog_asking(
    snapshot: mixdog_ai::catalog::CatalogSnapshot,
    sources: Vec<mixdog_ai::catalog::ModelSource>,
) -> Arc<mixdog_ai::catalog::CatalogService> {
    use mixdog_ai::catalog::{CatalogService, ModelsDevSource};
    let tokens = mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let io = mixdog_ai::oauth::CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
    let metadata = ModelsDevSource::new(Arc::new(Offline), dir.path().to_path_buf(), io);
    Arc::new(CatalogService::cold_start(snapshot, sources, metadata).await)
}
pub(in crate::domains::ai_admin) async fn loopback(attempts: impl IntoIterator<Item = MockAttempt>) -> Loopback {
    loopback_on(Arc::new(MockProvider::new(attempts))).await
}

/// A PC whose provider is `provider`, so a test can count the attempts it was asked for.
pub(in crate::domains::ai_admin) async fn loopback_on(provider: Arc<MockProvider>) -> Loopback {
    let catalog = catalog(&[("mock", "listed")]).await;
    let broker = Arc::new(ModelBroker::new(Arc::new(Admission::new()), Arc::new(mixdog_ai::retry::StandardRetryDecider)));
    let _ = StandardRetryDecider;
    Loopback(ProxyRunner { providers: Arc::new(Mock(provider)), broker, quota: Arc::new(Quota), wire: Arc::new(Wires), config: Arc::new(Config), catalog })
}
#[tokio::test(start_paused = true)]
async fn the_pc_retries_and_the_server_sees_each_discard() {
    let pc = loopback([rejected(503), MockAttempt::Body(b"u:10,5\n".to_vec()), MockAttempt::Body(b"t:hi\ndone\n".to_vec())]).await;
    let mut sink = Sink::default();
    let attempts = remote_send(&pc, &NoStore, "mock", &hi(), &mut sink, &CancellationToken::new()).await.unwrap();
    assert_eq!(attempts, 3);
    assert_eq!(sink.discards, 2);
    assert_eq!(sink.abandoned, vec![(10, 5)]);
    assert!(matches!(sink.events.last(), Some(p::StreamEvent::Completed { .. })));
}
#[tokio::test(start_paused = true)]
async fn a_refusal_keeps_its_classification() {
    let pc = loopback([rejected(401)]).await;
    let error = remote_send(&pc, &NoStore, "mock", &hi(), &mut Sink::default(), &CancellationToken::new()).await.unwrap_err();
    assert!(matches!(error, SendError::Provider(e) if e.status == Some(401)));
}
#[tokio::test(start_paused = true)]
async fn a_provider_the_pc_lacks_is_refused_by_name() {
    let pc = loopback([]).await;
    let error = remote_send(&pc, &NoStore, "absent", &hi(), &mut Sink::default(), &CancellationToken::new()).await.unwrap_err();
    let SendError::Provider(e) = error else { panic!("{error:?}") };
    assert_eq!((e.kind, e.code.as_deref()), (p::ErrorKind::InvalidRequest, Some("MODEL_PROXY_PROVIDER_UNAVAILABLE")));
}
/// A session send that reaches the PC on a path carrying no verdicts back (`modelProxy/run` from a connection) is refused
/// before any provider is asked: nothing of the session's transcript is sent unjudged.
#[tokio::test(start_paused = true)]
async fn a_session_send_with_no_way_back_to_its_owner_is_refused_unsent() {
    let pc = loopback([MockAttempt::Body(b"t:hi\ndone\n".to_vec())]).await;
    let call = w::ProxyCall::SessionSend { provider: "mock".into(), request: Box::new(request_out(&hi())) };
    let failure = pc.0.run(call, None, &Collect(&Mutex::new(Vec::new())), &CancellationToken::new()).await.unwrap_err();
    assert_eq!((failure.code.as_deref(), failure.delivery), (Some("MODEL_PROXY_SESSION_UNSUPPORTED"), w::ProxyDelivery::NotSent));
    // The PC's provider still holds its one answer: it was never asked.
    let plain = w::ProxyCall::Send { provider: "mock".into(), request: Box::new(request_out(&hi())) };
    assert!(pc.0.run(plain, None, &Collect(&Mutex::new(Vec::new())), &CancellationToken::new()).await.is_ok());
}

/// The layout a PC describes survives the wire, and one that does not read (a digest that is not 64 hex digits, a tail
/// outside the markers) is no layout at all.
#[test]
fn a_manifest_crosses_the_wire_whole_and_a_malformed_one_is_refused() {
    use mixdog_core_api::domain::cache_tail::{Digest, Marker, WireManifest, Zone};
    let manifest = WireManifest {
        markers: vec![
            Marker { zone: Zone::System, ttl_ms: 3_600_000, block: 0, digest: Digest([1; 32]) },
            Marker { zone: Zone::Messages, ttl_ms: 300_000, block: 2, digest: Digest([0xab; 32]) },
        ],
        boundaries: vec![Digest([1; 32]), Digest([2; 32]), Digest([0xab; 32])],
        tail: Some(1),
        positions: Vec::new(),
    };
    let wire = manifest_out(&manifest);
    assert_eq!(manifest_in(wire.clone()), Some(manifest));
    let mut short = wire.clone();
    short.boundaries[1].pop();
    assert_eq!(manifest_in(short), None);
    let mut beyond = wire;
    beyond.tail = Some(2);
    assert_eq!(manifest_in(beyond), None);
}

#[tokio::test(start_paused = true)]
async fn the_other_calls_are_answered_on_the_pc() {
    let pc = loopback([]).await;
    let ask = |call| async { pc.0.run(call, None, &Collect(&Mutex::new(Vec::new())), &CancellationToken::new()).await };
    let w::ProxyAnswer::Usable { usable } = ask(w::ProxyCall::QuotaUsable { provider: "mock".into(), model: "ok".into() }).await.unwrap() else { panic!() };
    assert!(usable);
    let route =
        ask(w::ProxyCall::ResolveWireRoute { provider: "mock".into(), model: "m".into(), context: w::ProxyRouteContext { agent: true, legacy: false } })
            .await
            .unwrap();
    assert_eq!(
        route,
        w::ProxyAnswer::Route {
            route: Some(w::ProxyWireRoute { wire: w::ProxyWire::Messages, source: w::ProxyRouteSource::Family, profile_id: "mock:messages".into() })
        }
    );
    assert!(matches!(ask(w::ProxyCall::ProviderConfig).await.unwrap(), w::ProxyAnswer::ProviderConfig { ready: Some(true), .. }));
    assert!(ask(w::ProxyCall::QuotaUsable { provider: "absent".into(), model: "x".into() }).await.is_err());
    // A measurement that failed fails the call with its message, as a plain error with no code.
    let failure = ask(w::ProxyCall::QuotaUsable { provider: "mock".into(), model: "broken".into() }).await.unwrap_err();
    assert_eq!((failure.message.as_str(), failure.code, failure.kind), ("usage fetch failed", None, w::ProxyErrorKind::Unknown));
    // A call the server gave up reads nothing of the PC's.
    let given_up = CancellationToken::new();
    given_up.cancel();
    let failure =
        pc.0.run(w::ProxyCall::QuotaUsable { provider: "mock".into(), model: "ok".into() }, None, &Collect(&Mutex::new(Vec::new())), &given_up)
            .await
            .unwrap_err();
    assert_eq!(failure.message, "The remote session cancelled the model call.");
    // A cached listing answers from the PC's catalog.
    let w::ProxyAnswer::Models { models, .. } = ask(w::ProxyCall::ListModels { provider: "mock".into(), refresh: false, learn_media: None }).await.unwrap()
    else {
        panic!()
    };
    assert_eq!(models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["listed"]);
}

#[tokio::test(start_paused = true)]
async fn an_empty_pc_listing_keeps_its_completeness_through_the_ssh_catalog() {
    use mixdog_ai::catalog::{CatalogService, ModelSource};

    struct EmptyListing(bool);

    #[async_trait]
    impl p::ModelListing for EmptyListing {
        async fn list_models(&self) -> Result<Vec<p::ModelRecord>, p::ProviderError> {
            Ok(Vec::new())
        }

        async fn list_roster(&self) -> Result<p::ListedRoster, p::ProviderError> {
            Ok(p::ListedRoster {
                rows: Vec::new(),
                provenance: p::Provenance::Proxied { complete: self.0 },
                identity: Default::default(),
                cause: None,
                rest: None,
                on_published: None,
            })
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    for complete in [false, true] {
        let mut pc = loopback([]).await;
        let io = mixdog_ai::oauth::CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
        let source = ModelSource::new("mock".into(), Arc::new(EmptyListing(complete)));
        let metadata = mixdog_ai::catalog::ModelsDevSource::new(Arc::new(Offline), dir.path().to_path_buf(), io);
        pc.0.catalog = Arc::new(CatalogService::cold_start(Default::default(), vec![source], metadata).await);
        let remote = ModelSource::new("mock".into(), Arc::new(ProxyListing::new(Arc::new(pc), "mock".into(), Arc::default())));
        let listing = remote.listing().await.unwrap();
        assert!(listing.rows.is_empty());
        assert_eq!(listing.complete, complete);
    }
}

/// Regression: a listing that failed on the PC with nothing to show reaches the server as the PC's outcome, with the PC's
/// kind and reason, and the server tells it exactly when the PC does: an expired sign-in and a cause its source marked
/// lasting are told, a timeout is not.
#[tokio::test(start_paused = true)]
async fn a_failed_pc_listing_is_told_on_the_server_as_on_the_pc() {
    use mixdog_ai::catalog::{CatalogService, ListingReason, ModelSource};

    struct Failing(p::ProviderError);

    #[async_trait]
    impl p::ModelListing for Failing {
        async fn list_models(&self) -> Result<Vec<p::ModelRecord>, p::ProviderError> {
            Err(self.0.clone())
        }
    }

    let failed = |kind, message: &str, lasting| {
        let mut error = p::ProviderError::new(kind, p::DeliveryState::NotSent);
        error.message = message.to_owned();
        error.lasting = lasting;
        error
    };
    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    for (error, told) in [
        (failed(p::ErrorKind::Auth, "OpenCode sign-in expired: refresh rejected", false), true),
        (failed(p::ErrorKind::Transient, "the stored login cannot be read right now", true), true),
        (failed(p::ErrorKind::Transient, "the provider did not answer in time", false), false),
    ] {
        let mut pc = loopback([]).await;
        let io = mixdog_ai::oauth::CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
        let source = ModelSource::new("mock".into(), Arc::new(Failing(error.clone())));
        let metadata = mixdog_ai::catalog::ModelsDevSource::new(Arc::new(Offline), dir.path().to_path_buf(), io);
        pc.0.catalog = Arc::new(CatalogService::cold_start(Default::default(), vec![source], metadata).await);
        let remote = ModelSource::new("mock".into(), Arc::new(ProxyListing::new(Arc::new(pc), "mock".into(), Arc::default())));
        let listing = remote.listing().await.expect("the PC answers its outcome");
        assert!(listing.rows.is_empty() && !listing.complete, "the PC listed nothing");
        let refused = listing.reason.expect("the PC's reason crosses with its rows");
        assert_eq!((refused.kind, refused.message.as_str()), (error.kind, error.message.as_str()), "the PC's own failure");
        assert_eq!(ListingReason::answered("mock", &refused).told, told, "{}", error.message);
    }
}

/// Regression: a roster the PC shows in place of its provider's answer, empty or not, crosses with the reason the PC's
/// listing stated (a Codex sign-in the provider refused, with no roster kept or one kept): the server's catalog holds the
/// same rows, not complete, and tells the refusal.
#[tokio::test(start_paused = true)]
async fn a_stale_pc_roster_carries_its_reason_to_the_server() {
    use mixdog_ai::catalog::{CatalogService, ModelSource};

    struct Refused(Vec<p::ModelRecord>);

    #[async_trait]
    impl p::ModelListing for Refused {
        async fn list_models(&self) -> Result<Vec<p::ModelRecord>, p::ProviderError> {
            Ok(self.list_roster().await?.rows)
        }

        async fn list_roster(&self) -> Result<p::ListedRoster, p::ProviderError> {
            let mut refusal = p::ProviderError::new(p::ErrorKind::Auth, p::DeliveryState::Accepted);
            refusal.status = Some(401);
            refusal.message = "Sign in to ChatGPT again.".into();
            Ok(p::ListedRoster {
                rows: self.0.clone(),
                provenance: p::Provenance::Seed,
                identity: Default::default(),
                cause: Some(refusal),
                rest: None,
                on_published: None,
            })
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let io = || mixdog_ai::oauth::CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
    for kept in [Vec::new(), vec![p::ModelRecord::new("gpt-kept")]] {
        let mut pc = loopback([]).await;
        let source = ModelSource::new("mock".into(), Arc::new(Refused(kept.clone())));
        let metadata = mixdog_ai::catalog::ModelsDevSource::new(Arc::new(Offline), dir.path().to_path_buf(), io());
        pc.0.catalog = Arc::new(CatalogService::cold_start(Default::default(), vec![source], metadata).await);
        let remote = ModelSource::new("mock".into(), Arc::new(ProxyListing::new(Arc::new(pc), "mock".into(), Arc::default())));
        let metadata = mixdog_ai::catalog::ModelsDevSource::new(Arc::new(Offline), dir.path().to_path_buf(), io());
        let server = CatalogService::cold_start(Default::default(), vec![remote], metadata).await;
        server.refresh().await;
        let snapshot = server.snapshot();
        let id = mixdog_protocol::ProviderId::from("mock");
        assert_eq!(snapshot.models_of(&id).iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), kept.iter().map(|m| m.id.as_str()).collect::<Vec<_>>());
        assert!(!matches!(snapshot.status.get(&id), Some(mixdog_ai::catalog::ProviderStatus::Ok)), "{:?}", snapshot.status);
        let reason = snapshot.reason(&id).unwrap_or_else(|| panic!("no reason crossed: {:?}", snapshot.status));
        assert!(reason.told && reason.message == "Sign in to ChatGPT again.", "{reason:?}");
    }
}

/// Regression: with no PC connected, a proxied listing fails with the cause the user can act on (open the app on the PC),
/// so the server's catalog tells it instead of loading without end.
#[tokio::test(start_paused = true)]
async fn a_listing_with_no_pc_connected_is_told() {
    use mixdog_ai::catalog::{CatalogService, ModelSource};

    struct NoPc;

    #[async_trait]
    impl ModelProxyTransport for NoPc {
        async fn execute(&self, _: Value, _: &mut (dyn FnMut(Value) + Send), _: &CancellationToken) -> Result<Value, ProxyError> {
            Err(ProxyError::Absent("model proxy unavailable: no desktop client is connected to run model calls".into()))
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let io = mixdog_ai::oauth::CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
    let remote = ModelSource::new("mock".into(), Arc::new(ProxyListing::new(Arc::new(NoPc), "mock".into(), Arc::default())));
    let metadata = mixdog_ai::catalog::ModelsDevSource::new(Arc::new(Offline), dir.path().to_path_buf(), io);
    let server = CatalogService::cold_start(Default::default(), vec![remote], metadata).await;
    server.refresh().await;
    let reason = server.snapshot().reason(&mixdog_protocol::ProviderId::from("mock")).cloned().expect("the failed listing states why");
    assert!(reason.told && reason.answered, "{reason:?}");
    assert_eq!(reason.message, "model proxy unavailable: no desktop client is connected to run model calls");
}

#[tokio::test(flavor = "current_thread")]
async fn the_store_serves_attachments_by_their_digest() {
    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let store = mixdog_store::blobs::BlobStore::new(dir.path());
    let bytes = b"stored pdf bytes".to_vec();
    let put = bytes.clone();
    let writer = store.clone();
    let digest = mixdog_core_base::support::on_lane(tokens.durability_io, &CancellationToken::new(), move |lane| {
        writer.put(lane, &put).map(|digest| digest.as_str().to_owned())
    })
    .await
    .unwrap()
    .unwrap();
    let attachments = StoreAttachments { store, interactive: tokens.interactive_io };
    let hex = digest.strip_prefix("sha256:").unwrap();
    assert_eq!(attachments.read(hex).await.unwrap(), bytes);
    // A blob that is not there will never be readable; a malformed reference is an error.
    assert_eq!(attachments.read(&"0".repeat(64)).await, Err(ReadError::Permanent));
    assert!(matches!(attachments.read("not-a-digest").await, Err(ReadError::Other(_))));
}

#[test]
fn proxied_notices_preserve_structured_payload_across_wire_round_trip() {
    let payload =
        p::NoticePayload::new("provider-model-substituted").param("from", "claude-3-5-sonnet").param("to", "claude-sonnet-4-5").detail("deprecated endpoint");

    let event = p::StreamEvent::Notice {
        message: "claude-3-5-sonnet is no longer offered — continuing on claude-sonnet-4-5.".to_owned(),
        warn: false,
        notice: Some(payload.clone()),
    };
    let wire_event = event_out(&event);
    let json_event = serde_json::to_value(&wire_event).expect("serialize wire notice event");
    let decoded_wire: w::ProxyEvent = serde_json::from_value(json_event).expect("deserialize wire notice event");
    assert_eq!(event_in(decoded_wire).expect("decode notice event"), Incoming::Event(event));

    let mut error = p::ProviderError::new(p::ErrorKind::Transient, p::DeliveryState::NotSent);
    error.message = "upstream unavailable".to_owned();
    error.notices.push(p::ProviderNotice { message: "1 image was not sent".to_owned(), warn: true, notice: Some(payload.clone()) });
    let wire_failure = failure_out(&error, w::ProxyOutcome::Provider);
    let json_failure = serde_json::to_value(&wire_failure).expect("serialize wire failure");
    let decoded_failure: w::ProxyFailure = serde_json::from_value(json_failure).expect("deserialize wire failure");
    let (decoded_error, _) = failure_in(decoded_failure).expect("decode wire failure");
    assert_eq!(decoded_error.notices.len(), 1);
    assert_eq!(decoded_error.notices[0].notice, Some(payload));
}

#[test]
fn a_notice_the_adapter_raised_as_a_stage_crosses_with_its_code() {
    let collected = Mutex::new(Vec::new());
    let (_tx, rx) = std::sync::mpsc::channel();
    let mut sink = EventSink { events: &Collect(&collected), excluded: rx };
    sink.stage("requesting", None);
    sink.stage(
        "notice",
        Some(json!({ "tone": "info", "message": "a is no longer offered — continuing on b", "code": "provider-model-substituted", "params": { "from": "a", "to": "b" } })),
    );
    let sent = collected.into_inner().unwrap();
    assert_eq!(sent.len(), 1, "only the notice crosses");
    let Incoming::Event(p::StreamEvent::Notice { message, warn, notice }) = event_in(sent.into_iter().next().unwrap()).expect("decodes") else {
        panic!("a notice event")
    };
    assert_eq!((message.as_str(), warn), ("a is no longer offered — continuing on b", false));
    assert_eq!(notice, Some(p::NoticePayload::new("provider-model-substituted").param("from", "a").param("to", "b")));
}

/// A PC provider whose endpoint takes audio, which it knows once it was asked to learn it, keeping each request it is given.
struct Hearing {
    inner: Arc<MockProvider>,
    given: Mutex<Vec<Arc<p::ModelRequest>>>,
    refuses: Option<p::ProviderError>,
    learned: std::sync::atomic::AtomicBool,
    /// Why the next try to learn it fails.
    unanswered: Mutex<Option<p::ProviderError>>,
}

#[async_trait]
impl p::ProviderAdapter for Hearing {
    fn id(&self) -> &mixdog_protocol::ProviderId {
        self.inner.id()
    }
    fn codec(&self) -> &dyn p::WireCodec {
        self.inner.codec()
    }
    fn retry_policy(&self) -> &mixdog_core_api::domain::retry::RetryPolicy {
        self.inner.retry_policy()
    }
    fn keepalive(&self) -> &mixdog_core_api::domain::keepalive::KeepaliveSchedule {
        self.inner.keepalive()
    }
    fn release_send(&self, _: &str) {}
    async fn media_wire(&self, _: &p::ModelRequest) -> MediaWire {
        if self.learned.load(std::sync::atomic::Ordering::Relaxed) { MediaWire::OpenAiResponses } else { MediaWire::Unlearned }
    }
    async fn learn_media(&self, _: &p::ModelRequest) -> Result<(), p::ProviderError> {
        if let Some(why) = self.unanswered.lock().unwrap().take() {
            return Err(why);
        }
        self.learned.store(true, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }
    async fn attempt(&self, request: Arc<p::ModelRequest>) -> Result<Box<dyn p::ModelStream>, p::ProviderError> {
        self.given.lock().unwrap().push(request);
        if let Some(refusal) = &self.refuses {
            return Err(refusal.clone());
        }
        self.inner.attempt(Arc::new(hi())).await
    }
}

/// The PC provider's own listing.
struct ListsAHearingModel;

#[async_trait]
impl p::ModelListing for ListsAHearingModel {
    async fn list_models(&self) -> Result<Vec<p::ModelRecord>, p::ProviderError> {
        let mut listed = p::ModelRecord::new("listed");
        listed.supports_audio = Some(true);
        Ok(vec![listed])
    }
}

struct Named(Arc<dyn p::ProviderAdapter>);

#[async_trait]
impl ProviderLookup for Named {
    async fn adapter(&self, _: &str) -> Option<Arc<dyn p::ProviderAdapter>> {
        Some(self.0.clone())
    }
}

/// A PC that predates the audio and video form of a listed model.
struct Older(Loopback);

#[async_trait]
impl ModelProxyTransport for Older {
    async fn execute(&self, call: Value, events: &mut (dyn FnMut(Value) + Send), cancel: &CancellationToken) -> Result<Value, ProxyError> {
        let mut answer = self.0.execute(call, events, cancel).await?;
        for model in answer.get_mut("models").and_then(Value::as_array_mut).into_iter().flatten() {
            model.as_object_mut().unwrap().remove("mediaWire");
        }
        Ok(answer)
    }
}

/// A PC that lists `listed` as a model that hears, and whose own registry says `inputs` of it.
async fn hearing_pc(inputs: MediaInputs) -> (Loopback, Arc<Hearing>) {
    pc_that(inputs, None).await
}

/// [`hearing_pc`] whose provider answers each request with `refuses`, when there is one.
async fn pc_that(inputs: MediaInputs, refuses: Option<p::ProviderError>) -> (Loopback, Arc<Hearing>) {
    let inner = Arc::new(MockProvider::new([MockAttempt::Body(b"t:heard\ndone\n".to_vec())]));
    let hearing = Arc::new(Hearing { inner, given: Mutex::default(), refuses, learned: Default::default(), unanswered: Mutex::default() });
    let mut pc = loopback([]).await;
    pc.0.providers = Arc::new(Named(mixdog_ai::registry::egress::EgressGuard::with_inputs(hearing.clone(), Arc::new(move |_| inputs))));
    // The server's listing has the PC ask its own providers first, so the model comes from one that is registered there.
    let source = mixdog_ai::catalog::ModelSource::new("mock".into(), Arc::new(ListsAHearingModel));
    pc.0.catalog = catalog_asking(Default::default(), vec![source]).await;
    (pc, hearing)
}

/// The client generation, moved on by a PC that connects.
struct Epoch(tokio::sync::watch::Sender<u64>);

impl mixdog_core_api::ClientEpoch for Epoch {
    fn client_epoch(&self) -> tokio::sync::watch::Receiver<u64> {
        self.0.subscribe()
    }
}

/// The server's provider for `pc` as its registry hands it out after a start: nothing has listed the PC's models.
async fn on_the_server_with(pc: impl ModelProxyTransport + 'static, epoch: Arc<Epoch>) -> Arc<dyn p::ProviderAdapter> {
    use mixdog_ai::registry::providers::ProviderBuilder as _;
    let builder = Arc::new(crate::domains::ai_admin::model_proxy_adapter::ProxiedBuilder::new(Arc::new(pc), Arc::new(NoStore), epoch));
    let adapter = builder.build("mock", &json!({})).await.unwrap();
    mixdog_ai::registry::egress::EgressGuard::with_inputs(adapter, Arc::new(move |model| builder.media_inputs("mock", model)))
}

async fn on_the_server(pc: impl ModelProxyTransport + 'static) -> Arc<dyn p::ProviderAdapter> {
    on_the_server_with(pc, Arc::new(Epoch(tokio::sync::watch::channel(1).0))).await
}

/// The PC the server is connected to, which another one takes the place of; none at first.
#[derive(Clone, Default)]
struct Connected(Arc<Mutex<Option<Arc<dyn ModelProxyTransport>>>>);

#[async_trait]
impl ModelProxyTransport for Connected {
    async fn execute(&self, call: Value, events: &mut (dyn FnMut(Value) + Send), cancel: &CancellationToken) -> Result<Value, ProxyError> {
        let pc = self.0.lock().unwrap().clone();
        match pc {
            Some(pc) => pc.execute(call, events, cancel).await,
            None => Err(ProxyError::Absent("model proxy unavailable: no desktop client is connected to run model calls".into())),
        }
    }
}

#[tokio::test(start_paused = true)]
async fn what_a_pc_takes_is_asked_of_the_pc_connected_now() {
    let (pc, epoch) = (Connected::default(), Arc::new(Epoch(tokio::sync::watch::channel(1).0)));
    let server = on_the_server_with(pc.clone(), epoch.clone()).await;
    let Err(absent) = server.attempt(a_voice_note()).await else { panic!("no PC is connected") };
    assert_eq!((absent.code.as_deref(), absent.should_retry), (None, Some(false)), "the file is not what is wrong");
    assert!(absent.message.contains("no desktop client is connected"), "{}", absent.message);
    assert!(server.learn_media(&a_voice_note()).await.is_err(), "the intake leaves it to the send");

    *pc.0.lock().unwrap() = Some(Arc::new(Older(hearing_pc(HEARS).await.0)));
    epoch.0.send_modify(|generation| *generation += 1);
    let Err(refused) = server.attempt(a_voice_note()).await else { panic!("an older PC states no form for the file") };
    assert_eq!(refused.code.as_deref(), Some("media-endpoint"));

    let (updated, hearing) = hearing_pc(HEARS).await;
    *pc.0.lock().unwrap() = Some(Arc::new(updated));
    epoch.0.send_modify(|generation| *generation += 1);
    let sent = server.attempt(a_voice_note()).await;
    assert!(sent.is_ok(), "{:?}", sent.err());
    assert_eq!(hearing.given.lock().unwrap().len(), 1);
}

/// A PC that sends and cannot list its models.
struct Unlisted(Loopback);

#[async_trait]
impl ModelProxyTransport for Unlisted {
    async fn execute(&self, call: Value, events: &mut (dyn FnMut(Value) + Send), cancel: &CancellationToken) -> Result<Value, ProxyError> {
        if call["method"] == "listModels" {
            return Err(ProxyError::Unavailable("model proxy unavailable: the listing failed".into()));
        }
        self.0.execute(call, events, cancel).await
    }
}

#[tokio::test(start_paused = true)]
async fn what_an_earlier_pc_took_says_nothing_of_the_one_connected_now() {
    let (pc, epoch) = (Connected::default(), Arc::new(Epoch(tokio::sync::watch::channel(1).0)));
    let server = on_the_server_with(pc.clone(), epoch.clone()).await;
    *pc.0.lock().unwrap() = Some(Arc::new(hearing_pc(HEARS).await.0));
    server.learn_media(&a_voice_note()).await.unwrap();
    assert_eq!(server.media_wire(&a_voice_note()).await, MediaWire::OpenAiResponses);

    let (next, hearing) = hearing_pc(HEARS).await;
    *pc.0.lock().unwrap() = Some(Arc::new(Unlisted(next)));
    epoch.0.send_modify(|generation| *generation += 1);
    let Err(unlearned) = server.attempt(a_voice_note()).await else { panic!("nobody told what this PC takes") };
    assert!(unlearned.code.is_none() && unlearned.message.contains("the listing failed"), "{unlearned:?}");
    assert!(hearing.given.lock().unwrap().is_empty());
}

#[test]
fn a_listing_asked_for_earlier_does_not_replace_a_later_one() {
    let epoch = Arc::new(Epoch(tokio::sync::watch::channel(1).0));
    let listed = ListedMedia::new(epoch.clone());
    let row = |wire: &str| {
        let mut row = catalog_model_out(&mixdog_ai::catalog::ModelRecord::new("mock".into(), "m"));
        (row.supports_audio_input, row.media_wire) = (Some(true), Some(wire.into()));
        [row]
    };
    let (cached, refreshed) = (listed.ask(), listed.ask());
    listed.hear("mock", &row("openAiResponses"), true, refreshed);
    listed.hear("mock", &row("gemini"), true, cached);
    assert_eq!(listed.of("mock", "m").1, MediaWire::OpenAiResponses);
    let earlier_pc = listed.ask();
    epoch.0.send_modify(|generation| *generation += 1);
    listed.hear("mock", &row("gemini"), true, listed.ask());
    listed.hear("mock", &row("openAiResponses"), true, earlier_pc);
    assert_eq!(listed.of("mock", "m").1, MediaWire::Gemini);
}

/// The PC told the refusal; the one that takes its place has no memory of it, and the server leaves the file out for it.
#[tokio::test(start_paused = true)]
async fn the_server_remembers_a_refusal_the_pc_told() {
    let mut unreadable = p::ProviderError::new(p::ErrorKind::InvalidRequest, p::DeliveryState::Accepted);
    (unreadable.status, unreadable.code) = (Some(400), Some("invalid_audio_data".into()));
    unreadable.message = "Invalid audio data.".into();
    let (pc, epoch) = (Connected::default(), Arc::new(Epoch(tokio::sync::watch::channel(1).0)));
    let server = on_the_server_with(pc.clone(), epoch.clone()).await;
    let mut request = Arc::unwrap_or_clone(a_voice_note());
    request.options.session_id = Some("s".into());
    *pc.0.lock().unwrap() = Some(Arc::new(pc_that(HEARS, Some(unreadable)).await.0));
    let mut refused = None;
    match server.attempt(Arc::new(request.clone())).await {
        Err(error) => refused = Some(error),
        Ok(mut stream) => {
            while let Some(event) = stream.next().await {
                refused = event.err().or(refused);
            }
        }
    }
    let refused = refused.expect("the PC tells the refusal");
    assert_eq!(refused.code.as_deref(), Some("media-format"));
    assert!(refused.message.starts_with("note.wav was refused by listed: the provider cannot read it."), "{}", refused.message);

    let (restarted, hearing) = hearing_pc(HEARS).await;
    *pc.0.lock().unwrap() = Some(Arc::new(restarted));
    epoch.0.send_modify(|generation| *generation += 1);
    request.messages.push(p::Message::new(p::Role::User, p::Content::Text("go on".into())));
    let mut stream = server.attempt(Arc::new(request)).await.unwrap();
    while let Some(event) = stream.next().await {
        event.unwrap();
    }
    let given = hearing.given.lock().unwrap()[0].clone();
    assert!(!format!("{:?}", given.messages).contains("File"), "{:?}", given.messages);
}

fn a_voice_note() -> Arc<p::ModelRequest> {
    use base64::Engine as _;
    let mut wav = b"RIFF\x2c\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x08\0\0\0\x08\0\0\0\x01\0\x08\0data\x08\0\0\0".to_vec();
    wav.extend([128; 8]);
    let file = p::ContentPart::File {
        source: p::BinarySource::Base64(base64::engine::general_purpose::STANDARD.encode(wav)),
        mime_type: "audio/wav".into(),
        filename: Some("note.wav".into()),
        text: None,
    };
    let mut request = hi();
    request.model = "listed".into();
    request.messages = vec![p::Message::new(p::Role::User, p::Content::Parts(vec![p::ContentPart::Text("listen".into(), None), file]))];
    Arc::new(request)
}

const HEARS: MediaInputs = MediaInputs { audio: Some(true), video: Some(false) };

#[tokio::test(start_paused = true)]
async fn a_proxied_audio_file_reaches_the_pcs_provider_and_an_older_pc_is_not_sent_one() {
    let (pc, hearing) = hearing_pc(HEARS).await;
    let sent = on_the_server(pc).await.attempt(a_voice_note()).await;
    assert!(sent.is_ok(), "{:?}", sent.err());
    let given = hearing.given.lock().unwrap().clone();
    assert_eq!(given.len(), 1);
    assert_eq!(given[0].messages[0].content, a_voice_note().messages[0].content);

    let (pc, hearing) = hearing_pc(HEARS).await;
    let server = on_the_server(Older(pc)).await;
    let Err(refused) = server.attempt(a_voice_note()).await else { panic!("an older PC states no form for the file") };
    assert_eq!((refused.code.as_deref(), refused.delivery, refused.should_retry), (Some("media-endpoint"), p::DeliveryState::NotSent, Some(false)));
    assert_eq!(refused.message, "note.wav was not sent to listed: the connection to listed cannot carry audio files.");
    assert!(hearing.given.lock().unwrap().is_empty());
}

/// Listing the PC's models asks no program what it takes: the PC says it does not know yet, and learns it when a file goes. A
/// failure to learn it is that send's alone.
#[tokio::test(start_paused = true)]
async fn a_listing_leaves_what_a_model_takes_open_until_a_file_is_sent() {
    let (pc, hearing) = hearing_pc(HEARS).await;
    let mut why = p::ProviderError::new(p::ErrorKind::Transient, p::DeliveryState::NotSent);
    why.message = "the program did not answer".into();
    *hearing.unanswered.lock().unwrap() = Some(why);
    let server = on_the_server(pc).await;
    let listed = server.models().unwrap().list_roster().await.unwrap();
    assert_eq!(listed.provenance, p::Provenance::Proxied { complete: true });
    assert!(hearing.unanswered.lock().unwrap().is_some(), "nothing was asked");
    assert_eq!(server.media_wire(&a_voice_note()).await, MediaWire::Unlearned);

    let Err(failed) = server.attempt(a_voice_note()).await else { panic!("the PC could not learn it") };
    assert!(failed.code.is_none() && failed.message.contains("the program did not answer"), "{failed:?}");
    assert!(hearing.given.lock().unwrap().is_empty());
    let sent = server.attempt(a_voice_note()).await;
    assert!(sent.is_ok(), "{:?}", sent.err());
    assert_eq!(hearing.given.lock().unwrap().len(), 1);
    assert_eq!(server.media_wire(&a_voice_note()).await, MediaWire::OpenAiResponses);

    let listing = w::ProxyCall::ListModels { provider: "mock".into(), refresh: true, learn_media: None };
    assert_eq!(serde_json::to_value(listing).unwrap(), json!({ "method": "listModels", "provider": "mock", "refresh": true }), "as an older PC reads it");
}

/// After a reconnect nothing has listed the PC's models: an earlier file still goes with the message after it, and one that cannot be
/// asked for is left out without an error.
#[tokio::test(start_paused = true)]
async fn an_old_file_goes_through_a_pc_connected_anew_and_a_failed_listing_does_not_fail_the_message() {
    let mut request = Arc::unwrap_or_clone(a_voice_note());
    request.messages.push(p::Message::new(p::Role::Assistant, p::Content::Text("ok".into())));
    request.messages.push(p::Message::new(p::Role::User, p::Content::Text("and now?".into())));
    for lists in [true, false] {
        let (pc, hearing) = hearing_pc(HEARS).await;
        let server = if lists { on_the_server(pc).await } else { on_the_server(Unlisted(pc)).await };
        let sent = server.attempt(Arc::new(request.clone())).await;
        assert!(sent.is_ok(), "{:?}", sent.err());
        let given = hearing.given.lock().unwrap()[0].clone();
        assert_eq!(given.messages[0].content == request.messages[0].content, lists, "{:?}", given.messages[0].content);
    }
}

/// The PC's registry decides again for the provider that sends, and its refusal comes back as it is.
#[tokio::test(start_paused = true)]
async fn the_pcs_own_refusal_of_a_proxied_audio_file_keeps_its_code() {
    let (pc, hearing) = hearing_pc(MediaInputs { audio: Some(false), video: None }).await;
    let Err(refused) = on_the_server(pc).await.attempt(a_voice_note()).await else { panic!("the PC refuses it") };
    assert_eq!((refused.code.as_deref(), refused.should_retry), (Some("media-model"), Some(false)));
    assert_eq!(refused.message, "note.wav was not sent to listed: listed takes no audio.");
    assert!(hearing.given.lock().unwrap().is_empty());
}

/// A PC lists its models while it learns what one takes, and the two answers come in any order.
#[test]
fn a_listing_that_has_yet_to_learn_a_form_takes_no_learned_one_away() {
    let epoch = Arc::new(Epoch(tokio::sync::watch::channel(1).0));
    let listed = ListedMedia::new(epoch.clone());
    let row = |audio: Option<bool>, wire: Option<&str>| {
        let mut row = catalog_model_out(&mixdog_ai::catalog::ModelRecord::new("mock".into(), "m"));
        (row.supports_audio_input, row.media_wire) = (audio, wire.map(str::to_owned));
        [row]
    };
    let unlearned = || row(Some(true), Some("unlearned"));
    let wire = || listed.of("mock", "m").1;
    listed.hear("mock", &row(None, None), true, listed.ask());
    listed.hear("mock", &unlearned(), true, listed.ask());
    assert_eq!(wire(), MediaWire::Unlearned, "a row that knew nothing of the model learned nothing");

    let (without_facts, learning, listing) = (listed.ask(), listed.ask(), listed.ask());
    listed.hear("mock", &unlearned(), true, listing);
    listed.hear("mock", &row(None, None), true, without_facts);
    assert_eq!(wire(), MediaWire::Unlearned);
    listed.hear("mock", &row(Some(true), Some("antigravityAcp")), true, learning);
    assert_eq!(wire(), MediaWire::AntigravityAcp, "the listing was asked for later and answered first");
    for complete in [true, false] {
        listed.hear("mock", &unlearned(), complete, listed.ask());
        assert_eq!(wire(), MediaWire::AntigravityAcp);
    }
    listed.hear("mock", &row(Some(true), Some("antigravityAcpAudio")), true, listed.ask());
    assert_eq!(wire(), MediaWire::AntigravityAcpAudio, "another program was learned");
    epoch.0.send_modify(|generation| *generation += 1);
    listed.hear("mock", &unlearned(), true, listed.ask());
    assert_eq!(wire(), MediaWire::Unlearned, "another PC");
}

/// A form this server does not know is no form: the listing still reads.
#[test]
fn an_unknown_media_form_of_a_newer_pc_is_none() {
    let mut row = catalog_model_out(&mixdog_ai::catalog::ModelRecord::new("mock".into(), "m"));
    (row.supports_audio_input, row.media_wire) = (Some(true), Some("somethingLater".into()));
    let listed = ListedMedia::default();
    listed.hear("mock", &[row.clone()], true, listed.ask());
    assert_eq!(listed.of("mock", "m"), (MediaInputs { audio: Some(true), video: None }, MediaWire::None));
    row.media_wire = Some("openAiResponses".into());
    listed.hear("mock", &[row], true, listed.ask());
    assert_eq!(listed.of("mock", "m").1, MediaWire::OpenAiResponses);
}
