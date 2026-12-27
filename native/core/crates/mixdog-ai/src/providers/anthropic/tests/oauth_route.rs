use super::*;
use crate::claude_floors;
use crate::claude_floors::Feature;

const OK: &str = concat!(
    "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"model\":\"m\",\"usage\":{\"input_tokens\":4,\"cache_read_input_tokens\":6}}}\n\n",
    "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
    "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"fine\"}}\n\n",
    "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
    "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":2}}\n\n",
    "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
);

const TOKEN: &str = "fixture-access-token";

fn caps_config(caps: ModelCaps) -> AnthropicConfig {
    AnthropicConfig::new(Arc::new(move |_: &str| Some(caps.clone())))
}

fn subscription(config: AnthropicConfig, script: Vec<Scripted>) -> (AnthropicAdapter, Arc<ScriptedHttp>, Arc<MemoryStore>) {
    let http = ScriptedHttp::new(script);
    let store = MemoryStore::signed_in();
    let session = Arc::new(OAuthSession::new(store.file.clone(), http.clone()));
    (AnthropicAdapter::oauth(config, http.clone(), session, false, cpu_bulk()), http, store)
}

fn refusal_body(kind: &str, message: &str) -> String {
    json!({ "type": "error", "error": { "type": kind, "message": message } }).to_string()
}

fn ask(model: &str, options: RequestOptions) -> Arc<ModelRequest> {
    let mut req = request(base_messages(), options);
    req.model = model.into();
    Arc::new(req)
}

async fn text_of(adapter: &AnthropicAdapter, request: Arc<ModelRequest>) -> Result<String, ProviderError> {
    let mut stream = adapter.attempt(request).await?;
    let mut text = String::new();
    for item in drain(stream.as_mut()).await {
        if let StreamEvent::TextDelta(t) = item? {
            text.push_str(&t);
        }
    }
    Ok(text)
}

fn find<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}

fn body_of(sent: &mixdog_core_api::domain::provider::WireRequest) -> Value {
    serde_json::from_slice(&sent.body).expect("a plain JSON body")
}

const BASE_BETAS: &str = "oauth-2025-04-20,interleaved-thinking-2025-05-14,context-management-2025-06-27";

#[tokio::test]
async fn a_learned_cli_minimum_updates_the_messages_replay_listing_and_token_exchanges() {
    use crate::oauth::PkceProvider;

    let minimum = refusal_body("invalid_request_error", "Claude Code 2.1.317 does not support this model; version 2.9.120 or newer is required");
    let token = r#"{"access_token":"fixture-next","refresh_token":"fixture-next-refresh","expires_in":28800,"scope":"user:inference"}"#;
    let http = ScriptedHttp::new([
        Scripted::body(400, &minimum),
        Scripted::body(401, &refusal_body("authentication_error", "Token expired")),
        Scripted::body(200, token),
        Scripted::body(200, OK),
        Scripted::body(200, r#"{"data":[{"id":"claude-opus-4-8"}]}"#),
        Scripted::body(200, token),
    ]);
    let store = MemoryStore::signed_in();
    let version = Arc::new(crate::providers::anthropic::ClaudeClientVersion::fixed(""));
    let session = OAuthSession::new(store.file.clone(), http.clone()).with_cli_version_source(version.clone());
    let adapter = AnthropicAdapter::oauth(caps_config(ModelCaps::default()), http.clone(), Arc::new(session), false, cpu_bulk());
    assert_eq!(text_of(&adapter, ask("m", RequestOptions::default())).await.expect("the replay completes"), "fine");
    adapter.list_rows().await.expect("model list");
    let login = crate::providers::anthropic::AnthropicLogin::new(store.file.clone(), http.clone()).with_cli_version_source(version);
    login.authorize_url(&crate::oauth::AuthorizeRequest { redirect_uri: "http://localhost/callback", code_challenge: "challenge", state: "state" });
    assert!(login.exchange("code", "verifier", "http://localhost/callback").await.is_ok());

    let sent = http.sent();
    let requests: Vec<_> = sent.iter().map(|wire| (url::Url::parse(&wire.url).unwrap().path().to_owned(), find(&wire.headers, "user-agent"))).collect();
    let learned = Some("claude-cli/2.9.120 (external, sdk-cli)");
    assert_eq!(
        requests,
        [
            ("/v1/messages".to_owned(), Some("claude-cli/2.1.317 (external, sdk-cli)")),
            ("/v1/messages".to_owned(), learned),
            ("/v1/oauth/token".to_owned(), learned),
            ("/v1/messages".to_owned(), learned),
            ("/v1/models".to_owned(), learned),
            ("/v1/oauth/token".to_owned(), learned),
        ]
    );
}

// Requests

#[tokio::test]
async fn a_subscription_send_posts_the_claude_code_identity_first_and_names_messages_before_system() {
    let (adapter, http, _store) = subscription(caps_config(sonnet_caps()), vec![Scripted::body(200, OK)]);
    assert_eq!(text_of(&adapter, ask("claude-sonnet-4-6", RequestOptions::default())).await.unwrap(), "fine");
    let sent = &http.sent()[0];
    assert_eq!((sent.method.as_str(), sent.url.as_str()), ("POST", "https://api.anthropic.com/v1/messages"));
    assert_eq!(sent.headers[0], ("Authorization".to_owned(), format!("Bearer {TOKEN}")), "the credential is the first header");
    assert_eq!(find(&sent.headers, "content-type"), Some("application/json"));
    assert_eq!(find(&sent.headers, "anthropic-beta"), Some(format!("{BASE_BETAS},effort-2025-11-24").as_str()));
    let body = body_of(sent);
    let keys: Vec<&String> = body.as_object().unwrap().keys().collect();
    assert_eq!(keys[..5], ["model", "max_tokens", "messages", "stream", "system"], "{keys:?}");
    assert_eq!(body["stream"], true);
    assert_eq!(body["system"][0], json!({ "type": "text", "text": "You are Claude Code, Anthropic's official CLI for Claude." }));
    assert_eq!(body["system"][1]["text"], "\n\nYou are a fixture assistant.");
    assert_eq!(body["system"][1]["cache_control"], json!({ "type": "ephemeral", "ttl": "1h" }));
    assert_eq!(body["thinking"], json!({ "type": "adaptive" }));
    assert_eq!(body["context_management"], json!({ "edits": [{ "type": "clear_thinking_20251015", "keep": "all" }] }));
}

#[tokio::test]
async fn the_subscription_stream_yields_the_text_usage_and_stop_reason() {
    let (adapter, _http, _store) = subscription(caps_config(sonnet_caps()), vec![Scripted::body(200, OK)]);
    let mut stream = adapter.attempt(ask("claude-sonnet-4-6", RequestOptions::default())).await.unwrap();
    let events: Vec<StreamEvent> = drain(stream.as_mut()).await.into_iter().map(Result::unwrap).collect();
    let folded = fold(&events);
    assert_eq!(folded.content, "fine");
    assert_eq!(folded.stop, Some(StopReason::EndTurn));
    let usage = folded.usage.expect("usage");
    assert_eq!((usage.input_tokens, usage.cache_read_tokens, usage.output_tokens), (4, 6, 2));
}

#[tokio::test]
async fn an_error_event_after_text_ends_the_subscription_stream_with_its_typed_error_once() {
    let body = concat!(
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"model\":\"m\",\"usage\":{\"input_tokens\":1}}}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"partial\"}}\n\n",
        "event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}\n\n",
    );
    let (adapter, http, _store) = subscription(caps_config(sonnet_caps()), vec![Scripted::body(200, body)]);
    let mut stream = adapter.attempt(ask("claude-sonnet-4-6", RequestOptions::default())).await.unwrap();
    let items = drain(stream.as_mut()).await;
    let texts: String = items
        .iter()
        .filter_map(|i| match i {
            Ok(StreamEvent::TextDelta(t)) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(texts, "partial");
    let err = items.last().unwrap().as_ref().expect_err("the stream ends in the error");
    assert_eq!(err.kind, ErrorKind::Overloaded);
    assert!(err.exposure.text_emitted);
    assert_eq!(http.sent().len(), 1, "one attempt replays nothing on its own");
}

// Refusals

#[tokio::test]
async fn a_transient_refusal_is_worded_by_its_status_alone_and_another_one_carries_the_scrubbed_body() {
    let (adapter, _http, _store) = subscription(caps_config(sonnet_caps()), vec![Scripted::body(529, &refusal_body("overloaded_error", "Overloaded"))]);
    let err = adapter.attempt(ask("claude-sonnet-4-6", RequestOptions::default())).await.err().expect("refused");
    assert_eq!((err.kind, err.status, err.message.as_str()), (ErrorKind::Overloaded, Some(529), "Anthropic OAuth API 529"));
    let echoed = refusal_body("invalid_request_error", &format!("bad request for {TOKEN}"));
    let (adapter, http, _store) = subscription(caps_config(sonnet_caps()), vec![Scripted::body(400, &echoed)]);
    let err = adapter.attempt(ask("claude-sonnet-4-6", RequestOptions::default())).await.err().expect("refused");
    assert_eq!((err.kind, err.status), (ErrorKind::InvalidRequest, Some(400)));
    assert!(err.message.starts_with("Anthropic OAuth API 400: "), "{}", err.message);
    assert!(!err.message.contains(TOKEN), "the credential the server echoed is redacted: {}", err.message);
    assert_eq!(http.sent().len(), 1);
}

// A refused floor feature and a refused fast request on the subscription route

fn display_caps() -> ModelCaps {
    ModelCaps {
        adaptive_thinking: true,
        effort_levels: vec!["low".into(), "high".into()],
        max_output_tokens: Some(16384),
        thinking_display_updates: true,
        ..ModelCaps::default()
    }
}

/// A request for the thinking's summary tells the notes among it from the reasoning, streamed and read whole alike, and sends
/// every block back as it came; a custom endpoint, which is asked for no display, has all of it as reasoning.
#[tokio::test]
async fn the_notes_among_summarized_reasoning_are_relayed_as_text_where_they_stood() {
    use crate::providers::anthropic::signature::signed;
    let thinking = |text: &str, kind: &str| json!({ "type": "thinking", "thinking": text, "signature": signed(kind, 40) });
    let blocks = [
        thinking("weighing", "thinking"),
        thinking("Reading a.", "narration"),
        thinking("Reading b.", "narration"),
        thinking("hm", "thinking"),
        json!({ "type": "tool_use", "id": "c1", "name": "lookup", "input": {} }),
        json!({ "type": "text", "text": "Done." }),
    ];
    let mut frames = vec![json!({ "type": "message_start", "message": { "model": "claude-opus-5-6", "usage": { "input_tokens": 1 } } })];
    for (index, block) in blocks.iter().enumerate() {
        let (opening, deltas) = match block["type"].as_str().unwrap() {
            "thinking" => (
                json!({ "type": "thinking", "thinking": "", "signature": "" }),
                vec![json!({ "type": "thinking_delta", "thinking": block["thinking"] }), json!({ "type": "signature_delta", "signature": block["signature"] })],
            ),
            "text" => (json!({ "type": "text", "text": "" }), vec![json!({ "type": "text_delta", "text": block["text"] })]),
            _ => (block.clone(), Vec::new()),
        };
        frames.push(json!({ "type": "content_block_start", "index": index, "content_block": opening }));
        frames.extend(deltas.into_iter().map(|delta| json!({ "type": "content_block_delta", "index": index, "delta": delta })));
        frames.push(json!({ "type": "content_block_stop", "index": index }));
    }
    frames.push(json!({ "type": "message_delta", "delta": { "stop_reason": "tool_use" }, "usage": { "output_tokens": 9 } }));
    frames.push(json!({ "type": "message_stop" }));
    let streamed: String = frames.iter().map(|frame| format!("data: {frame}\n\n")).collect();
    let whole = json!({ "model": "claude-opus-5-6", "content": blocks, "stop_reason": "tool_use", "usage": { "input_tokens": 1, "output_tokens": 9 } });

    let ask = || ask("claude-opus-5-6", RequestOptions::default());
    async fn shown(mut stream: Box<dyn ModelStream>) -> (Vec<String>, Value) {
        let (mut shown, mut replay) = (Vec::new(), Value::Null);
        for item in drain(stream.as_mut()).await {
            match item.expect("no failure") {
                StreamEvent::ReasoningDelta(text) => shown.push(format!("reasoning {text}")),
                StreamEvent::ProgressDelta(text) => shown.push(format!("note {text}")),
                StreamEvent::TextDelta(text) => shown.push(format!("text {text}")),
                StreamEvent::ToolCallDone(call) => shown.push(format!("call {}", call.id)),
                StreamEvent::ReasoningReplay(blocks) => replay = blocks.items,
                _ => {}
            }
        }
        (shown, replay)
    }
    let sorted = ["reasoning weighing", "note Reading a.", "note \n\nReading b.", "reasoning hm", "call c1", "note \n\n", "text Done."].map(str::to_owned);
    let (adapter, http, _store) = subscription(caps_config(display_caps()), vec![Scripted::body(200, &streamed), Scripted::body(200, &whole.to_string())]);
    let live = shown(adapter.attempt(ask()).await.expect("the stream opens")).await;
    assert_eq!(body_of(&http.sent()[0])["thinking"]["display"], "summarized");
    assert_eq!(live, (sorted.to_vec(), json!(blocks)));
    let read = shown(adapter.recover_spent(ask()).await.expect("the re-issue answers")).await;
    assert_eq!(read, (sorted.to_vec(), json!(blocks)), "read whole");

    let custom = AnthropicConfig { custom_endpoint: true, ..caps_config(display_caps()) };
    let endpoint = AnthropicAdapter::api_key(custom, ScriptedHttp::new([Scripted::body(200, &streamed)]), Arc::new(FixedKey), cpu_bulk());
    let (live, _) = shown(endpoint.attempt(ask()).await.expect("the stream opens")).await;
    assert_eq!(live, ["reasoning weighing", "reasoning Reading a.", "reasoning Reading b.", "reasoning hm", "call c1", "text Done."]);
}

#[tokio::test]
async fn a_refused_thinking_count_is_replayed_once_without_its_beta_on_the_subscription_route() {
    let model = "claude-sonnet-5-23";
    let refused = refusal_body("invalid_request_error", "Unexpected value(s) `thinking-token-count-2026-05-13` for the `anthropic-beta` header");
    let (adapter, http, _store) =
        subscription(caps_config(display_caps()), vec![Scripted::body(400, &refused), Scripted::body(200, OK), Scripted::body(200, OK)]);
    for _ in 0..2 {
        assert_eq!(text_of(&adapter, ask(model, RequestOptions::default())).await.expect("the turn is served"), "fine");
    }
    let asked: Vec<bool> = http.sent().iter().map(|sent| find(&sent.headers, "anthropic-beta").unwrap().contains("thinking-token-count")).collect();
    assert_eq!(asked, [true, false, false]);
}

/// A model of a family no floor measures is offered effort updates on the subscription route. One that refuses them is
/// served by the replay without them (its own turn effort at the top level, no control message), and no later request
/// of that model carries one: the conversation never fails on the update.
#[tokio::test]
async fn a_refused_effort_update_is_replayed_once_without_it_and_never_sent_to_that_model_again() {
    use mixdog_core_api::domain::provider::EffortProjection;
    let model = "claude-nova-5-2";
    let asked = || {
        let mut messages = base_messages();
        messages.push(text_message(Role::Assistant, "a1"));
        messages.push(text_message(Role::User, "q2"));
        let at = messages.len() - 1;
        let projection = EffortProjection { initial_effort: "low".into(), updates: [(at, "high".to_owned())].into_iter().collect() };
        let mut req = request(messages, RequestOptions { effort: Some("high".into()), effort_projection: Some(projection), ..RequestOptions::default() });
        req.model = model.into();
        Arc::new(req)
    };
    let refused = refusal_body("invalid_request_error", "messages.2: mid-conversation output_config requires a model that supports per-turn effort");
    let (adapter, http, _store) =
        subscription(caps_config(display_caps()), vec![Scripted::body(400, &refused), Scripted::body(200, OK), Scripted::body(200, OK)]);
    assert_eq!(text_of(&adapter, asked()).await.expect("the turn is served"), "fine");
    let sent = http.sent();
    assert_eq!(sent.len(), 2);
    let controls = |i: usize| body_of(&sent[i])["messages"].as_array().unwrap().iter().filter(|m| m["role"] == "system").count();
    assert_eq!((controls(0), &body_of(&sent[0])["output_config"]["effort"]), (1, &json!("low")));
    assert!(find(&sent[0].headers, "anthropic-beta").unwrap().contains("per-turn-control-2026-07-01"));
    assert!(!find(&sent[0].headers, "anthropic-beta").unwrap().contains("mid-conversation-output-config"));
    assert_eq!((controls(1), &body_of(&sent[1])["output_config"]["effort"]), (0, &json!("high")));
    assert!(!find(&sent[1].headers, "anthropic-beta").unwrap().contains("per-turn-control"));
    assert!(!find(&sent[1].headers, "anthropic-beta").unwrap().contains("mid-conversation-output-config"));
    assert!(!claude_floors::enabled(Feature::EffortUpdates, "anthropic-oauth", model));
    text_of(&adapter, asked()).await.expect("the next turn is served at once");
    let sent = http.sent();
    assert_eq!(sent.len(), 3, "no refused attempt precedes it");
    assert_eq!(body_of(&sent[2])["messages"].as_array().unwrap().iter().filter(|m| m["role"] == "system").count(), 0);
    // A refused level is the level's own failure, and a turn-scoped message's error is not the update's.
    assert_eq!(claude_floors::rejection(Some(400), "output_config.effort: 'ultra' is not a valid level"), None);
    assert_eq!(claude_floors::rejection(Some(400), "messages.3.clear_at: mid-conversation system message"), Some(Feature::TurnScopedSystem));
}

/// A 400 that names `output_config` or "mid-conversation" on a request that carried no effort update says nothing
/// about updates: it surfaces as it is, with no replay, and the model keeps its updates.
#[tokio::test]
async fn a_400_naming_output_config_on_a_request_without_an_update_switches_nothing_off() {
    let model = "claude-nova-5-4";
    for said in ["output_config: Extra inputs are not permitted", "a mid-conversation system message is not allowed here"] {
        let refused = refusal_body("invalid_request_error", said);
        let (adapter, http, _store) = subscription(caps_config(display_caps()), vec![Scripted::body(400, &refused)]);
        let err = text_of(&adapter, ask(model, RequestOptions { effort: Some("high".into()), ..RequestOptions::default() })).await.expect_err("refused");
        assert_eq!(err.status, Some(400), "{said}");
        assert_eq!(http.sent().len(), 1, "{said}: no replay");
        assert!(claude_floors::enabled(Feature::EffortUpdates, "anthropic-oauth", model), "{said}");
    }
}

/// A count thinks nothing: it carries the betas its input is written under, and never the one for the live thinking count.
#[tokio::test]
async fn a_count_does_not_ask_for_the_live_thinking_count() {
    let answer = || vec![Scripted::body(200, r#"{"input_tokens":2095}"#)];
    let key_http = ScriptedHttp::new(answer());
    let by_key = AnthropicAdapter::api_key(caps_config(display_caps()), key_http.clone(), Arc::new(FixedKey), cpu_bulk());
    let (subscribed, http, _store) = subscription(caps_config(display_caps()), answer());
    for (adapter, http) in [(&by_key, &key_http), (&subscribed, &http)] {
        let asked = ask("claude-sonnet-5-25", RequestOptions::default());
        let turn = adapter.codec().encode(&asked).unwrap();
        let turn_betas = find(&turn.headers, "anthropic-beta").unwrap();
        assert!(turn_betas.contains("thinking-token-count"), "the turn asks for it");
        adapter.input_count().expect("a count").count_input(&asked).await.unwrap();
        let others: Vec<&str> = turn_betas.split(',').filter(|beta| !beta.starts_with("thinking-token-count")).collect();
        assert_eq!(find(&http.sent()[0].headers, "anthropic-beta"), Some(others.join(",").as_str()));
    }
}

/// An endpoint that is not Anthropic's own is not known to count for free.
#[test]
fn another_endpoint_is_never_asked_to_count() {
    let adapter = AnthropicAdapter::api_key(config("https://proxy.example"), ScriptedHttp::new(Vec::new()), Arc::new(FixedKey), cpu_bulk());
    assert!(adapter.input_count().is_none());
}
