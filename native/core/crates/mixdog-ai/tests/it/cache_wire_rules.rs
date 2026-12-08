use std::sync::Arc;

use mixdog_ai::providers::compat::responses::CompatResponsesCodec;
use mixdog_ai::providers::compat::{CompatChatCodec, CompatConfig, CompatProfile};
use mixdog_ai::providers::connect::rewrite::RewriteCodec;
use mixdog_ai::providers::custom::{CustomRequestConfig, CustomRewriter, Protocol, ReasoningSource, responses_codec};
use mixdog_ai::providers::openai::codec::OpenAiCodec;
use mixdog_ai::providers::openai::config::{CodexIdentity, NoFacts, OpenAiConfig, WireContext};
use mixdog_core_api::domain::keepalive::TransportKind;
use mixdog_core_api::domain::provider::{
    CacheTier, Content, ContentPart, ImageSource, Message, MessageSource, ModelRequest, RequestOptions, RequestThread, Role, ToolCall, ToolDefinition,
    WireCodec, WireRequest,
};
use serde_json::{Value, json};

fn request(options: RequestOptions) -> ModelRequest {
    ModelRequest {
        model: "gpt-5".into(),
        messages: vec![Message::new(Role::System, Content::Text("rules".into())), Message::new(Role::User, Content::Text("question".into()))],
        tools: Vec::new(),
        options,
    }
}

fn body(wire: &WireRequest) -> Value {
    serde_json::from_slice(&wire.body).expect("encoded request is JSON")
}

fn header<'a>(wire: &'a WireRequest, name: &str) -> Option<&'a str> {
    wire.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}

struct Environment(&'static [(&'static str, &'static str)]);

impl WireContext for Environment {
    fn request_id(&self) -> String {
        "0".repeat(32)
    }
    fn now_unix_ms(&self) -> u64 {
        0
    }
    fn turn_state(&self, _: &str, _: &str) -> Option<String> {
        None
    }
    fn var(&self, name: &str) -> Option<String> {
        self.0.iter().find_map(|&(key, value)| (key == name).then(|| value.to_owned()))
    }
}

fn openai_key(config: OpenAiConfig, transport: TransportKind, request: &ModelRequest) -> String {
    let wire = OpenAiCodec::new(config, transport).encode(request).expect("encodes");
    body(&wire)["prompt_cache_key"].as_str().expect("cache key").to_owned()
}

#[test]
fn openai_prefix_keys_match_across_transports_and_use_configured_lanes_only() {
    let mut req = request(RequestOptions {
        session_id: Some("session".into()),
        prompt_cache_key: Some("wire-case".into()),
        model_parameters: Some(json!({ "promptCacheLaneSlot": 39 })),
        ..Default::default()
    });
    let public = |vars| OpenAiConfig::api_key(false, Arc::new(NoFacts), Arc::new(Environment(vars)));
    let unsharded = openai_key(public(&[]), TransportKind::Http1, &req);
    assert_eq!(unsharded, openai_key(public(&[("MIXDOG_OPENAI_CACHE_LANE_SHARDS", "1")]), TransportKind::Http1, &req));

    let config = public(&[("MIXDOG_OPENAI_CACHE_MAX_PARALLEL", "2")]).with_prompt_cache_lanes(&json!({ "promptCacheLaneShards": 4 }));
    let sharded = openai_key(config.clone(), TransportKind::Http1, &req);
    assert!(sharded.ends_with("-s03"), "slot 39 wraps in four configured lanes: {sharded}");
    assert_ne!(sharded.strip_suffix("-s03"), Some(unsharded.as_str()), "the lane also participates in the hash");
    assert_eq!(sharded, openai_key(config.clone(), TransportKind::WebSocket, &req));
    req.options.model_parameters = Some(json!({ "promptCacheLaneAuto": true, "promptCacheLaneSlot": 39 }));
    assert!(openai_key(config, TransportKind::Http1, &req).ends_with("-s13"));
}

#[test]
fn codex_keeps_thread_keys_but_uses_its_lanes_for_shared_prefix_keys() {
    let config = OpenAiConfig::codex(
        false,
        CodexIdentity { installation_id: "install".into(), user_agent: "codex/1".into(), version: "1".into(), beta_features: "none".into() },
        Arc::new(NoFacts),
        Arc::new(Environment(&[("MIXDOG_OPENAI_OAUTH_CACHE_MAX_PARALLEL", "3"), ("MIXDOG_OPENAI_CACHE_MAX_PARALLEL", "2")])),
    );
    let mut req =
        request(RequestOptions { session_id: Some("thread-key".into()), model_parameters: Some(json!({ "cacheLaneSlot": 2 })), ..Default::default() });
    assert_eq!(openai_key(config.clone(), TransportKind::Http1, &req), "thread-key");
    req.options.prompt_cache_scope = Some("shared".into());
    assert!(openai_key(config, TransportKind::Http1, &req).ends_with("-s02"));
}

#[test]
fn a_configured_codex_prefix_lane_hashes_the_session_not_the_thread_id() {
    let config = OpenAiConfig::codex(
        false,
        CodexIdentity { installation_id: "install".into(), user_agent: "codex/1".into(), version: "1".into(), beta_features: "none".into() },
        Arc::new(NoFacts),
        Arc::new(Environment(&[("MIXDOG_OAI_CODEX_THREAD_CACHE_KEY", "0")])),
    )
    .with_prompt_cache_lanes(&json!({ "promptCacheLaneShards": 3 }));
    let mut req =
        request(RequestOptions { session_id: Some("session-a".into()), model_parameters: Some(json!({ "promptCacheLaneSlot": 2 })), ..Default::default() });
    let key = openai_key(config.clone(), TransportKind::Http1, &req);
    assert!(key.ends_with("-s02"));
    req.options.thread = Some(RequestThread { id: "thread-1".into(), window: 0, turn: None, turn_started_at_ms: None });
    assert_eq!(openai_key(config.clone(), TransportKind::Http1, &req), key);
    req.options.session_id = Some("session-b".into());
    assert_ne!(openai_key(config, TransportKind::Http1, &req), key);
}

#[test]
fn xai_chat_tool_results_do_not_add_file_id_placeholders_to_the_prefix() {
    let mut req = request(RequestOptions::default());
    let mut assistant = Message::new(Role::Assistant, Content::Text(String::new().into()));
    assistant.tool_calls.push(ToolCall { id: "call_1".into(), name: "capture".into(), arguments: json!({}), native_type: None });
    let mut tool = Message::new(
        Role::Tool,
        Content::Parts(vec![
            ContentPart::Text("before".into(), None),
            ContentPart::Image(ImageSource::FileId("file-9".into())),
            ContentPart::Text("after".into(), None),
        ]),
    );
    tool.tool_call_id = Some("call_1".into());
    req.messages.extend([assistant, tool]);
    let wire = CompatChatCodec::new(CompatProfile::xai(), CompatConfig::default()).encode(&req).unwrap();
    assert_eq!(body(&wire)["messages"][3], json!({ "role": "tool", "tool_call_id": "call_1", "content": "before\nafter" }));
}

#[test]
fn openrouter_chat_leaves_breakpoints_on_their_text_blocks() {
    let mut req = request(RequestOptions::default());
    let marker = json!({ "type": "ephemeral", "ttl": "1h" });
    let marked = |text: &str| ContentPart::Text(text.into(), Some(json!({ "cache_control": marker }).as_object().unwrap().clone()));
    req.messages[0].content = Content::Parts(vec![marked("rules"), ContentPart::Text("tail".into(), None)]);
    req.messages[1].content = Content::Parts(vec![marked("question")]);
    let encode = |profile| body(&CompatChatCodec::new(profile, CompatConfig::default()).encode(&req).unwrap());
    let supported = encode(CompatProfile::openrouter());
    assert_eq!(
        supported["messages"][0]["content"],
        json!([
            { "type": "text", "text": "rules", "cache_control": marker },
            { "type": "text", "text": "tail" },
        ])
    );
    assert_eq!(supported["messages"][1]["content"][0]["cache_control"], marker);
    let unsupported = encode(CompatProfile::deepseek());
    assert_eq!(unsupported["messages"][0]["content"], "rules\ntail");
    assert!(unsupported["messages"][1]["content"][0].get("cache_control").is_none());
}

fn lookup_tool() -> ToolDefinition {
    ToolDefinition {
        name: "lookup".into(),
        description: "Read a value".into(),
        input_schema: json!({ "type": "object", "properties": { "key": { "type": "string" } }, "required": ["key"] }),
        defer_loading: false,
        freeform: None,
    }
}

fn cache_control_of(msg: &Value) -> Vec<&Value> {
    msg["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|part| part.get("cache_control"))
        .collect()
}

#[test]
fn openrouter_chat_auto_marks_claude_only_skipping_tool_messages() {
    let ephemeral = json!({ "type": "ephemeral" });
    for model in ["anthropic/claude-sonnet-4", "~anthropic/claude-opus-4", "custom/Claude-3.7-Sonnet"] {
        let mut call_msg = Message::new(Role::Assistant, Content::Text(String::new().into()));
        call_msg.tool_calls.push(ToolCall { id: "call_1".into(), name: "lookup".into(), arguments: json!({ "key": "a" }), native_type: None });
        let mut tool_msg = Message::new(Role::Tool, Content::Text("tool output".into()));
        tool_msg.tool_call_id = Some("call_1".into());
        let req = ModelRequest {
            model: model.into(),
            messages: vec![
                Message::new(Role::System, Content::Text("rules".into())),
                Message::new(Role::User, Content::Text("first".into())),
                Message::new(Role::Assistant, Content::Text("ack".into())),
                Message::new(Role::User, Content::Text("second".into())),
                call_msg,
                tool_msg,
            ],
            tools: vec![lookup_tool()],
            options: RequestOptions::default(),
        };
        let encoded = body(&CompatChatCodec::new(CompatProfile::openrouter(), CompatConfig::default()).encode(&req).unwrap());
        let msgs = encoded["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 6, "{model}");
        assert_eq!(msgs[0]["content"], json!([{ "type": "text", "text": "rules", "cache_control": ephemeral }]), "{model}");
        assert_eq!(msgs[1]["content"], json!("first"), "{model}: unmarked user stays plain string");
        assert_eq!(msgs[2]["content"], json!([{ "type": "text", "text": "ack", "cache_control": ephemeral }]), "{model}");
        assert_eq!(msgs[3]["content"], json!([{ "type": "text", "text": "second", "cache_control": ephemeral }]), "{model}");
        assert_eq!(msgs[4]["content"], Value::Null, "{model}: empty assistant tool-call content stays null");
        assert_eq!(msgs[5]["role"], "tool", "{model}");
        assert_eq!(msgs[5]["content"], json!("tool output"), "{model}: tool message is never marked");
        assert!(cache_control_of(&msgs[5]).is_empty(), "{model}");
        let total_markers: usize = msgs.iter().map(|m| cache_control_of(m).len()).sum();
        assert_eq!(total_markers, 3, "{model}");

        let disabled = body(
            &CompatChatCodec::new(CompatProfile::openrouter(), CompatConfig::default())
                .with_cache_control(Some(false))
                .encode(&req)
                .unwrap(),
        );
        assert!(disabled["messages"].as_array().unwrap().iter().all(|m| cache_control_of(m).is_empty()), "{model}: opt-out leaves no markers");
    }

    // Multipart system message marks only its last non-empty text part.
    let multipart_req = ModelRequest {
        model: "anthropic/claude-sonnet-4".into(),
        messages: vec![
            Message::new(
                Role::System,
                Content::Parts(vec![ContentPart::Text("base".into(), None), ContentPart::Text("overlay".into(), None)]),
            ),
            Message::new(Role::User, Content::Text("hello".into())),
        ],
        tools: vec![lookup_tool()],
        options: RequestOptions::default(),
    };
    let encoded = body(&CompatChatCodec::new(CompatProfile::openrouter(), CompatConfig::default()).encode(&multipart_req).unwrap());
    assert_eq!(
        encoded["messages"][0]["content"],
        json!([
            { "type": "text", "text": "base" },
            { "type": "text", "text": "overlay", "cache_control": ephemeral },
        ])
    );
    assert_eq!(encoded["messages"][1]["content"], json!([{ "type": "text", "text": "hello", "cache_control": ephemeral }]));
}

#[test]
fn openrouter_chat_skips_auto_marking_for_kimi_qwen_gemini_and_other_models() {
    for model in [
        "moonshotai/kimi-k2",
        "qwen/qwen3-coder",
        "qwen/qwen3.5-plus-02-15",
        "Qwen/Qwen3-235B",
        "google/gemini-2.5-pro",
        "meta-llama/llama-3.3-70b-instruct",
        "mistralai/mistral-large",
        "openai/gpt-5",
    ] {
        let req = ModelRequest {
            model: model.into(),
            messages: vec![
                Message::new(Role::System, Content::Text("rules".into())),
                Message::new(Role::User, Content::Text("first".into())),
                Message::new(Role::Assistant, Content::Text("reply".into())),
                Message::new(Role::User, Content::Text("second".into())),
            ],
            tools: vec![lookup_tool()],
            options: RequestOptions::default(),
        };
        let encoded = body(&CompatChatCodec::new(CompatProfile::openrouter(), CompatConfig::default()).encode(&req).unwrap());
        let msgs = encoded["messages"].as_array().unwrap();
        assert!(msgs.iter().all(|m| cache_control_of(m).is_empty()), "{model}");
        assert_eq!(msgs[0]["content"], json!("rules"), "{model}");
        assert_eq!(msgs[3]["content"], json!("second"), "{model}");
    }
}

#[test]
fn non_openrouter_chat_cache_control_forwards_explicit_markers_without_auto_marking() {
    let marker = json!({ "type": "ephemeral", "ttl": "1h" });
    let marked = |text: &str| ContentPart::Text(text.into(), Some(json!({ "cache_control": marker }).as_object().unwrap().clone()));
    let codec = CompatChatCodec::new(CompatProfile::deepseek(), CompatConfig::default()).with_cache_control(Some(true));

    let unmarked_req = ModelRequest {
        model: "anthropic/claude-sonnet-4".into(),
        messages: vec![
            Message::new(Role::System, Content::Text("rules".into())),
            Message::new(Role::User, Content::Text("first".into())),
            Message::new(Role::Assistant, Content::Text("reply".into())),
            Message::new(Role::User, Content::Text("second".into())),
        ],
        tools: vec![lookup_tool()],
        options: RequestOptions::default(),
    };
    let unmarked = body(&codec.encode(&unmarked_req).unwrap());
    let msgs = unmarked["messages"].as_array().unwrap();
    assert!(msgs.iter().all(|m| cache_control_of(m).is_empty()));
    assert_eq!(msgs[0]["content"], json!("rules"));
    assert_eq!(msgs[3]["content"], json!("second"));

    let explicit_req = ModelRequest {
        model: "anthropic/claude-sonnet-4".into(),
        messages: vec![
            Message::new(Role::System, Content::Parts(vec![marked("rules"), ContentPart::Text("tail".into(), None)])),
            Message::new(Role::User, Content::Parts(vec![marked("first")])),
            Message::new(Role::Assistant, Content::Text("reply".into())),
            Message::new(Role::User, Content::Text("second".into())),
        ],
        tools: vec![lookup_tool()],
        options: RequestOptions::default(),
    };
    let forwarded = body(&codec.encode(&explicit_req).unwrap());
    assert_eq!(
        forwarded["messages"][0]["content"],
        json!([
            { "type": "text", "text": "rules", "cache_control": marker },
            { "type": "text", "text": "tail" },
        ])
    );
    assert_eq!(forwarded["messages"][1]["content"][0]["cache_control"], marker);
    assert_eq!(forwarded["messages"][2]["content"], json!("reply"));
    assert_eq!(forwarded["messages"][3]["content"], json!("second"));

    // Opting out on OpenRouter disables both explicit forwarding and auto-marking.
    let disabled = body(
        &CompatChatCodec::new(CompatProfile::openrouter(), CompatConfig::default())
            .with_cache_control(Some(false))
            .encode(&explicit_req)
            .unwrap(),
    );
    assert_eq!(disabled["messages"][0]["content"], json!("rules\ntail"));
    assert!(disabled["messages"].as_array().unwrap().iter().all(|m| cache_control_of(m).is_empty()));
}

#[test]
fn openrouter_chat_skips_env_system_and_tail_reminder_when_auto_marking() {
    let ephemeral = json!({ "type": "ephemeral" });
    let mut tier3 = Message::new(Role::System, Content::Text("rules".into()));
    tier3.cache_tier = Some(CacheTier::Tier3);
    let mut env = Message::new(Role::System, Content::Text("cwd=/workspace".into()));
    env.cache_tier = Some(CacheTier::Env);
    let mut reminder = Message::new(Role::User, Content::Text("<system-reminder>stay concise</system-reminder>".into()));
    reminder.source = Some(MessageSource::TailReminder);

    let req = ModelRequest {
        model: "anthropic/claude-sonnet-4".into(),
        messages: vec![
            tier3,
            env.clone(),
            Message::new(Role::User, Content::Text("first".into())),
            Message::new(Role::Assistant, Content::Text("ack".into())),
            Message::new(Role::User, Content::Text("second".into())),
            reminder,
        ],
        tools: vec![lookup_tool()],
        options: RequestOptions::default(),
    };
    let codec = CompatChatCodec::new(CompatProfile::openrouter(), CompatConfig::default());
    let encoded = body(&codec.encode(&req).unwrap());
    let msgs = encoded["messages"].as_array().unwrap();
    assert_eq!(msgs[0]["content"], json!([{ "type": "text", "text": "rules", "cache_control": ephemeral }]));
    assert_eq!(msgs[1]["content"], json!("cwd=/workspace"), "CacheTier::Env system message stays unmarked");
    assert_eq!(msgs[2]["content"], json!("first"));
    assert_eq!(msgs[3]["content"], json!([{ "type": "text", "text": "ack", "cache_control": ephemeral }]));
    assert_eq!(msgs[4]["content"], json!([{ "type": "text", "text": "second", "cache_control": ephemeral }]));
    assert_eq!(msgs[5]["content"], json!("<system-reminder>stay concise</system-reminder>"), "TailReminder stays unmarked");

    // When all system messages are Env, no system breakpoint is placed.
    let env_only_req = ModelRequest {
        model: "anthropic/claude-sonnet-4".into(),
        messages: vec![env, Message::new(Role::User, Content::Text("hello".into()))],
        tools: vec![lookup_tool()],
        options: RequestOptions::default(),
    };
    let env_only = body(&codec.encode(&env_only_req).unwrap());
    assert_eq!(env_only["messages"][0]["content"], json!("cwd=/workspace"));
    assert_eq!(env_only["messages"][1]["content"], json!([{ "type": "text", "text": "hello", "cache_control": ephemeral }]));
}

#[test]
fn openrouter_chat_discarded_marker_on_tool_call_assistant_does_not_block_auto_marking() {
    let ephemeral = json!({ "type": "ephemeral" });
    let discarded = json!({ "type": "ephemeral", "ttl": "1h" });
    let mut call_msg = Message::new(
        Role::Assistant,
        Content::Parts(vec![ContentPart::Text("checking".into(), Some(json!({ "cache_control": discarded }).as_object().unwrap().clone()))]),
    );
    call_msg.tool_calls.push(ToolCall { id: "call_1".into(), name: "lookup".into(), arguments: json!({ "key": "a" }), native_type: None });
    let mut tool_msg = Message::new(Role::Tool, Content::Text("value".into()));
    tool_msg.tool_call_id = Some("call_1".into());

    let req = ModelRequest {
        model: "anthropic/claude-sonnet-4".into(),
        messages: vec![
            Message::new(Role::System, Content::Text("rules".into())),
            Message::new(Role::User, Content::Text("first".into())),
            call_msg,
            tool_msg,
            Message::new(Role::User, Content::Text("next".into())),
        ],
        tools: vec![lookup_tool()],
        options: RequestOptions::default(),
    };
    let encoded = body(&CompatChatCodec::new(CompatProfile::openrouter(), CompatConfig::default()).encode(&req).unwrap());
    let msgs = encoded["messages"].as_array().unwrap();
    assert_eq!(msgs[0]["content"], json!([{ "type": "text", "text": "rules", "cache_control": ephemeral }]));
    assert_eq!(msgs[1]["content"], json!("first"));
    assert_eq!(msgs[2]["content"], json!([{ "type": "text", "text": "checking", "cache_control": ephemeral }]));
    assert_eq!(msgs[3]["content"], json!("value"));
    assert_eq!(msgs[4]["content"], json!([{ "type": "text", "text": "next", "cache_control": ephemeral }]));
}

#[test]
fn openrouter_chat_skips_auto_marking_for_one_shot_requests() {
    let mut req = ModelRequest {
        model: "anthropic/claude-sonnet-4".into(),
        messages: vec![Message::new(Role::System, Content::Text("rules".into())), Message::new(Role::User, Content::Text("single question".into()))],
        tools: Vec::new(),
        options: RequestOptions::default(),
    };
    let codec = CompatChatCodec::new(CompatProfile::openrouter(), CompatConfig::default());
    let one_shot = body(&codec.encode(&req).unwrap());
    assert_eq!(one_shot["messages"][0]["content"], json!("rules"));
    assert_eq!(one_shot["messages"][1]["content"], json!("single question"));

    req.tools.push(lookup_tool());
    let with_tools = body(&codec.encode(&req).unwrap());
    assert_eq!(cache_control_of(&with_tools["messages"][0]), vec![&json!({ "type": "ephemeral" })]);
    assert_eq!(cache_control_of(&with_tools["messages"][1]), vec![&json!({ "type": "ephemeral" })]);
}

#[test]
fn openrouter_chat_fork_matches_parent_prefix_and_skips_one_shot_parent() {
    let ephemeral = json!({ "type": "ephemeral" });
    let mut env = Message::new(Role::System, Content::Text("cwd=/workspace".into()));
    env.cache_tier = Some(CacheTier::Env);
    let mut call_msg = Message::new(Role::Assistant, Content::Text(String::new().into()));
    call_msg.tool_calls.push(ToolCall { id: "call_1".into(), name: "lookup".into(), arguments: json!({ "key": "shot" }), native_type: None });
    let mut tool_msg = Message::new(
        Role::Tool,
        Content::Parts(vec![ContentPart::Text("captured".into(), None), ContentPart::Image(ImageSource::Url("https://example.com/shot.png".into()))]),
    );
    tool_msg.tool_call_id = Some("call_1".into());
    let mut reminder = Message::new(Role::User, Content::Text("<system-reminder>parent tail</system-reminder>".into()));
    reminder.source = Some(MessageSource::TailReminder);

    // 7 prefix messages lower to 8 wire messages because tool media emits an extra user message.
    let prefix_messages = vec![
        Message::new(Role::System, Content::Text("rules".into())),
        env,
        Message::new(Role::User, Content::Text("first".into())),
        call_msg,
        tool_msg,
        Message::new(Role::User, Content::Text("prefix tail".into())),
        reminder,
    ];
    let codec = CompatChatCodec::new(CompatProfile::openrouter(), CompatConfig::default());
    let parent_req = ModelRequest {
        model: "anthropic/claude-sonnet-4".into(),
        messages: prefix_messages.clone(),
        tools: vec![lookup_tool()],
        options: RequestOptions::default(),
    };
    let parent = body(&codec.encode(&parent_req).unwrap());
    let parent_msgs = parent["messages"].as_array().unwrap();
    assert_eq!(parent_msgs.len(), 8);

    let mut fork_messages = prefix_messages;
    fork_messages.push(Message::new(Role::User, Content::Text("fork question".into())));
    let mut fork_req = ModelRequest {
        model: "anthropic/claude-sonnet-4".into(),
        messages: fork_messages,
        tools: vec![lookup_tool()],
        options: RequestOptions { shared_cache_prefix_count: Some(7), ..Default::default() },
    };
    let forked = body(&codec.encode(&fork_req).unwrap());
    let msgs = forked["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 9);
    assert_eq!(&msgs[..8], parent_msgs.as_slice(), "fork prefix must match parent wire bytes exactly");
    assert_eq!(msgs[0]["content"], json!([{ "type": "text", "text": "rules", "cache_control": ephemeral }]));
    assert_eq!(msgs[1]["content"], json!("cwd=/workspace"));
    assert_eq!(msgs[2]["content"], json!([{ "type": "text", "text": "first", "cache_control": ephemeral }]));
    assert_eq!(msgs[3]["content"], Value::Null);
    assert_eq!(msgs[4]["role"], "tool");
    assert_eq!(msgs[5]["role"], "user");
    assert!(cache_control_of(&msgs[5]).is_empty(), "tool media user message has no text part");
    assert_eq!(msgs[6]["content"], json!([{ "type": "text", "text": "prefix tail", "cache_control": ephemeral }]));
    assert_eq!(msgs[7]["content"], json!("<system-reminder>parent tail</system-reminder>"));
    assert_eq!(msgs[8]["content"], json!("fork question"), "fork suffix must never be marked");

    // Out-of-range prefix count marks nothing.
    fork_req.options.shared_cache_prefix_count = Some(99);
    let invalid = body(&codec.encode(&fork_req).unwrap());
    assert!(invalid["messages"].as_array().unwrap().iter().all(|m| cache_control_of(m).is_empty()));

    // A fork whose parent slice is one-shot must not invent markers the parent never wrote.
    let one_shot_fork = ModelRequest {
        model: "anthropic/claude-sonnet-4".into(),
        messages: vec![
            Message::new(Role::System, Content::Text("rules".into())),
            Message::new(Role::User, Content::Text("parent question".into())),
            Message::new(Role::User, Content::Text("fork follow-up".into())),
        ],
        tools: Vec::new(),
        options: RequestOptions { shared_cache_prefix_count: Some(2), ..Default::default() },
    };
    let encoded_one_shot_fork = body(&codec.encode(&one_shot_fork).unwrap());
    assert!(encoded_one_shot_fork["messages"].as_array().unwrap().iter().all(|m| cache_control_of(m).is_empty()));
}

#[test]
fn openrouter_chat_preserves_explicit_cache_control_without_auto_marking() {
    let marker = json!({ "type": "ephemeral", "ttl": "1h" });
    let marked = |text: &str| ContentPart::Text(text.into(), Some(json!({ "cache_control": marker }).as_object().unwrap().clone()));
    let req = ModelRequest {
        model: "anthropic/claude-sonnet-4".into(),
        messages: vec![
            Message::new(Role::System, Content::Parts(vec![marked("rules")])),
            Message::new(Role::User, Content::Text("first".into())),
            Message::new(Role::Assistant, Content::Text("reply".into())),
            Message::new(Role::User, Content::Text("second".into())),
        ],
        tools: vec![lookup_tool()],
        options: RequestOptions::default(),
    };
    let encoded = body(&CompatChatCodec::new(CompatProfile::openrouter(), CompatConfig::default()).encode(&req).unwrap());
    let msgs = encoded["messages"].as_array().unwrap();
    assert_eq!(msgs[0]["content"], json!([{ "type": "text", "text": "rules", "cache_control": marker }]));
    assert_eq!(msgs[1]["content"], json!("first"));
    assert_eq!(msgs[2]["content"], json!("reply"));
    assert_eq!(msgs[3]["content"], json!("second"));
}

#[test]
fn compatible_gateway_responses_uses_per_profile_cache_key_defaults() {
    let codec = |profile, setting| CompatResponsesCodec::new(profile, CompatConfig::default(), TransportKind::Http1).with_prompt_cache_key(setting);
    let mut req = request(RequestOptions { session_id: Some("session".into()), ..Default::default() });

    // OpenRouter defaults prompt_cache_key on and supports opt-out.
    let default_on = codec(CompatProfile::openrouter(), None).encode(&req).unwrap();
    assert_eq!(body(&default_on)["prompt_cache_key"], "session");
    assert_eq!(header(&default_on, "session-id"), None);
    assert_eq!(header(&default_on, "x-client-request-id"), None);
    assert!(body(&codec(CompatProfile::openrouter(), Some(false)).encode(&req).unwrap()).get("prompt_cache_key").is_none());
    req.options.model_parameters = Some(json!({ "responsesPromptCacheKey": false }));
    assert!(body(&codec(CompatProfile::openrouter(), None).encode(&req).unwrap()).get("prompt_cache_key").is_none());
    assert!(body(&codec(CompatProfile::openrouter(), Some(true)).encode(&req).unwrap()).get("prompt_cache_key").is_none());
    req.options.model_parameters = Some(json!({ "responsesPromptCacheKey": true }));
    let overridden = codec(CompatProfile::openrouter(), Some(false)).encode(&req).unwrap();
    assert_eq!(body(&overridden)["prompt_cache_key"], "session");
    assert_eq!(header(&overridden, "session-id"), None);
    assert_eq!(header(&overridden, "x-client-request-id"), None);

    // Command Code and OpenCode Go default prompt_cache_key off and allow opt-in.
    for profile in [CompatProfile::command_code_oauth(), CompatProfile::opencode_go()] {
        let mut req = request(RequestOptions { session_id: Some("session".into()), ..Default::default() });
        let default_off = codec(profile.clone(), None).encode(&req).unwrap();
        assert!(body(&default_off).get("prompt_cache_key").is_none(), "{}", profile.id);
        if profile.id == "opencode-go-oauth" {
            assert_eq!(header(&default_off, "x-opencode-session"), Some("session"));
        }

        let opted_in = codec(profile.clone(), Some(true)).encode(&req).unwrap();
        assert_eq!(body(&opted_in)["prompt_cache_key"], "session", "{}", profile.id);
        assert_eq!(header(&opted_in, "session-id"), None, "{}", profile.id);
        assert_eq!(header(&opted_in, "x-client-request-id"), None, "{}", profile.id);

        req.options.model_parameters = Some(json!({ "responsesPromptCacheKey": true }));
        let per_request_in = codec(profile.clone(), None).encode(&req).unwrap();
        assert_eq!(body(&per_request_in)["prompt_cache_key"], "session", "{}", profile.id);

        req.options.model_parameters = Some(json!({ "responsesPromptCacheKey": false }));
        let per_request_out = codec(profile.clone(), Some(true)).encode(&req).unwrap();
        assert!(body(&per_request_out).get("prompt_cache_key").is_none(), "{}", profile.id);
    }
}

struct NoRows;

impl mixdog_ai::catalog::CachedModelInfo for NoRows {
    fn cached_row(&self, _: &str) -> Option<Arc<Value>> {
        None
    }
}

#[test]
fn disabling_custom_responses_caching_omits_the_key_and_synthetic_headers() {
    let endpoint = "https://custom.example/v1";
    let config = mixdog_ai::providers::custom::config::normalize(&json!({
        "type": "custom", "schemaVersion": 2, "name": "Custom", "protocol": "openai-responses",
        "baseURL": endpoint, "responsesPromptCacheKey": false,
    }))
    .unwrap();
    let rewriter = CustomRewriter {
        config: CustomRequestConfig {
            responses_prompt_cache_key: config["responsesPromptCacheKey"].as_bool(),
            headers: vec![("X-Client-Request-Id".into(), "supplied".into())],
            ..Default::default()
        },
        wire: Protocol::OpenaiResponses,
        reasoning: ReasoningSource { rows: Arc::new(NoRows), configured: None, base_url: endpoint.into() },
    };
    let codec = RewriteCodec::new(responses_codec("custom-cache", endpoint), rewriter);
    let mut req = request(RequestOptions { session_id: Some("session".into()), prompt_cache_key: Some("saved".into()), ..Default::default() });
    let wire = codec.encode(&req).unwrap();
    assert!(body(&wire).get("prompt_cache_key").is_none());
    assert_eq!(header(&wire, "session-id"), None);
    assert_eq!(header(&wire, "x-client-request-id"), Some("supplied"));

    req.options.model_parameters = Some(json!({ "responsesPromptCacheKey": true, "providerCacheKey": "named", "promptCacheKey": " explicit " }));
    assert_eq!(body(&codec.encode(&req).unwrap())["prompt_cache_key"], "session");
    req.options.prompt_cache_scope = Some("shared".into());
    let wire = codec.encode(&req).unwrap();
    assert_eq!(body(&wire)["prompt_cache_key"], "explicit");
    assert_eq!(header(&wire, "session-id"), Some("explicit"));
    assert_eq!(header(&wire, "x-client-request-id"), Some("supplied"));
    req.options.model_parameters.as_mut().unwrap().as_object_mut().unwrap().remove("promptCacheKey");
    assert_eq!(body(&codec.encode(&req).unwrap())["prompt_cache_key"], "named");
}
