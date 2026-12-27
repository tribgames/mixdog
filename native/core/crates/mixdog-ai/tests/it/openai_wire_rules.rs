//! The OpenAI Responses wire, per route: freeform tools as `custom` tools, the Codex identity block of the WebSocket
//! (handshake headers and frame metadata), the process settings that change a request, and what a cut stream says.

use std::sync::Arc;
use std::sync::Mutex;

use mixdog_ai::providers::openai::adapter::SessionContext;
use mixdog_ai::providers::openai::client_meta::codex_uuid_v7;
use mixdog_ai::providers::openai::codec::OpenAiCodec;
use mixdog_ai::providers::openai::config::CodexIdentity;
use mixdog_ai::providers::openai::config::CodexPersistent;
use mixdog_ai::providers::openai::config::ModelFacts;
use mixdog_ai::providers::openai::config::ModelFactsSource;
use mixdog_ai::providers::openai::config::OpenAiConfig;
use mixdog_ai::providers::openai::config::WireContext;
use mixdog_core_api::domain::keepalive::TransportKind;
use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::Message;
use mixdog_core_api::domain::provider::ModelRequest;
use mixdog_core_api::domain::provider::RequestOptions;
use mixdog_core_api::domain::provider::RequestThread;
use mixdog_core_api::domain::provider::Role;
use mixdog_core_api::domain::provider::ToolDefinition;
use mixdog_core_api::domain::provider::ToolExclusionSink;
use mixdog_core_api::domain::provider::WireCodec;
use mixdog_core_api::domain::tool::Freeform;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

#[derive(Clone, Default)]
struct Ctx {
    now: u64,
    turn_state: Option<String>,
    settings: Vec<(String, String)>,
}

impl WireContext for Ctx {
    fn request_id(&self) -> String {
        "0".repeat(32)
    }
    fn now_unix_ms(&self) -> u64 {
        self.now
    }
    fn turn_state(&self, scope: &str, turn_id: &str) -> Option<String> {
        (scope == "scope-1" && turn_id == "turn-1").then(|| self.turn_state.clone()).flatten()
    }
    fn var(&self, name: &str) -> Option<String> {
        self.settings.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone())
    }
}

#[derive(Default)]
struct Facts {
    native_tool_search: bool,
    fast: bool,
}

impl ModelFactsSource for Facts {
    fn facts(&self, _model: &str) -> ModelFacts {
        ModelFacts { native_tool_search: Some(self.native_tool_search), fast_tier: self.fast, codex_fast_tier: self.fast, ..ModelFacts::default() }
    }
}

fn identity(installation: &str) -> CodexIdentity {
    CodexIdentity { installation_id: installation.into(), user_agent: "ua/1".into(), version: "0.166.0".into(), beta_features: "remote_compaction_v2".into() }
}

fn codex(transport: TransportKind, ctx: Ctx, facts: Facts) -> OpenAiCodec {
    OpenAiCodec::new(OpenAiConfig::codex(false, identity("inst-1"), Arc::new(facts), Arc::new(ctx)), transport)
}

fn api_key(transport: TransportKind, ctx: Ctx, facts: Facts) -> OpenAiCodec {
    OpenAiCodec::new(OpenAiConfig::api_key(false, Arc::new(facts), Arc::new(ctx)), transport)
}

fn user(text: &str) -> Message {
    Message::new(Role::User, Content::Text(text.into()))
}

fn request(model: &str, options: RequestOptions) -> ModelRequest {
    ModelRequest { model: model.into(), messages: vec![Message::new(Role::System, Content::Text("sys".into())), user("go")], tools: vec![], options }
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}

fn body(codec: &OpenAiCodec, request: &ModelRequest) -> Value {
    serde_json::from_slice(&codec.encode(request).unwrap().body).unwrap()
}

// freeform (custom) tools

const GRAMMAR: &str = "start: line+\nline: /.+/";

fn lookup() -> ToolDefinition {
    ToolDefinition {
        name: "lookup".into(),
        description: "Read a value".into(),
        input_schema: json!({"type": "object", "properties": {"key": {"type": "string"}}, "required": ["key"]}),
        defer_loading: false,
        freeform: None,
    }
}

fn freeform(name: &str, schema: Value, description: &str, grammar: Value) -> ToolDefinition {
    ToolDefinition {
        name: name.into(),
        description: "the tool's own description".into(),
        input_schema: schema,
        defer_loading: false,
        freeform: Some(Freeform { description: description.into(), grammar }),
    }
}

fn lark() -> Value {
    json!({"type": "grammar", "syntax": "lark", "definition": GRAMMAR})
}

type Reports = Arc<Mutex<Vec<(String, usize, String)>>>;

fn sent_tools(codec: &OpenAiCodec, tools: Vec<ToolDefinition>) -> (Vec<Value>, Vec<(String, usize, String)>) {
    let reports: Reports = Arc::default();
    let sink = reports.clone();
    let mut request = request("gpt-5", RequestOptions::default());
    request.tools = tools;
    request.options.on_tool_excluded = Some(ToolExclusionSink(Arc::new(move |r| sink.lock().unwrap().push((r.name, r.index, r.pointer)))));
    let body = body(codec, &request);
    let tools = body["tools"].as_array().cloned().unwrap_or_default();
    (tools, reports.lock().unwrap().clone())
}

#[test]
fn a_freeform_tool_goes_out_as_a_custom_tool_on_both_routes_with_its_own_description_and_grammar() {
    for (route, codec) in
        [("codex", codex(TransportKind::Http1, Ctx::default(), Facts::default())), ("api key", api_key(TransportKind::Http1, Ctx::default(), Facts::default()))]
    {
        let (tools, left_out) = sent_tools(&codec, vec![lookup(), freeform("apply_patch", json!({"type": "object"}), "Edit files with a patch", lark())]);
        assert!(left_out.is_empty(), "{route}");
        assert_eq!(tools.len(), 2, "{route}");
        assert_eq!(tools[0]["type"], "function", "{route}");
        assert_eq!(
            serde_json::to_string(&tools[1]).unwrap(),
            format!("{{\"type\":\"custom\",\"name\":\"apply_patch\",\"description\":\"Edit files with a patch\",\"format\":{}}}", lark()),
            "{route}: the keys in this order, the grammar as given"
        );
        // Without a description of its own the tool's description is used.
        let (tools, _) = sent_tools(&codec, vec![freeform("apply_patch", Value::Null, "", lark())]);
        assert_eq!(tools[0]["description"], "the tool's own description", "{route}");
    }
}

// Codex identity

const V7: &str = "0190a1b2-c3d4-7e5f-8a6b-1c2d3e4f5a6b";

fn socket(ctx: Ctx, facts: Facts) -> OpenAiCodec {
    codex(TransportKind::WebSocket, ctx, facts)
}

fn frame_metadata(codec: &OpenAiCodec, request: &ModelRequest, turn_state: Option<&str>) -> Map<String, Value> {
    let mut frame = Map::new();
    frame.insert("type".into(), "response.create".into());
    let framed = codec.ws_frame(request, frame, turn_state);
    framed["client_metadata"].as_object().unwrap().clone()
}

#[test]
fn the_socket_opens_as_a_prewarm_with_one_identity_block_and_no_turn() {
    let options = RequestOptions { session_id: Some("session-a".into()), ..RequestOptions::default() };
    let wire = socket(Ctx { now: 1_700_000_000_123, ..Ctx::default() }, Facts::default()).encode(&request("gpt-5.5", options)).unwrap();
    let h = &wire.headers;
    assert_eq!((wire.method.as_str(), wire.url.as_str()), ("GET", "wss://chatgpt.com/backend-api/codex/responses"));
    let session = codex_uuid_v7("session-a");
    assert_eq!(header(h, "session-id"), Some(session.as_str()));
    assert_eq!(header(h, "thread-id"), Some(session.as_str()), "with no thread of its own the thread is the session");
    assert_eq!(header(h, "x-client-request-id"), Some(session.as_str()), "on a socket the request id is the thread, not a random draw");
    assert_eq!(header(h, "x-codex-window-id"), Some(format!("{session}:0").as_str()));
    assert_eq!(header(h, "x-codex-routing-hint"), Some("model=gpt-5.5"));
    assert!(header(h, "x-codex-turn-state").is_none(), "a socket opens without turn state");
    assert_eq!(header(h, "originator"), Some("codex_cli_rs"));
    assert_eq!(header(h, "OpenAI-Beta"), Some("responses_websockets=2026-02-06"));
    let turn: Value = serde_json::from_str(header(h, "x-codex-turn-metadata").unwrap()).unwrap();
    assert_eq!((turn["request_kind"].as_str(), turn["turn_id"].as_str()), (Some("prewarm"), Some("")));
    assert!(turn.get("turn_trigger").is_none() && turn.get("turn_started_at_unix_ms").is_none(), "a prewarm has no turn");
    assert_eq!((turn["installation_id"].as_str(), turn["session_id"].as_str()), (Some("inst-1"), Some(session.as_str())));
}

// process settings

fn stateless(setting: Option<&str>) -> Ctx {
    Ctx { settings: setting.map(|v| ("MIXDOG_OAI_STATELESS_HTTP".to_owned(), v.to_owned())).into_iter().collect(), ..Ctx::default() }
}

fn http_headers(ctx: Ctx, options: RequestOptions) -> Vec<(String, String)> {
    codex(TransportKind::Http1, ctx, Facts::default()).encode(&request("gpt-5", options)).unwrap().headers
}

#[test]
fn the_http_request_anchors_the_conversation_on_the_cache_key_unless_stateless_http_is_set() {
    let options = RequestOptions { session_id: Some("session-a".into()), prompt_cache_key: Some("lane-1".into()), ..RequestOptions::default() };
    let on = http_headers(stateless(None), options.clone());
    let key = header(&on, "session-id").expect("anchored").to_owned();
    assert!(!key.is_empty());
    assert_eq!((header(&on, "session_id"), header(&on, "thread-id")), (Some(key.as_str()), Some(key.as_str())), "the three anchors carry the body's cache key");
    assert!(header(&on, "x-codex-window-id").is_none(), "the thread's window and metadata ride only the socket");
    assert_eq!(header(&on, "x-client-request-id"), Some("0".repeat(32).as_str()));
    assert_eq!(header(&on, "OpenAI-Beta"), Some("responses=experimental"));

    for spelling in ["1", "true", "YES", " on "] {
        let off = http_headers(stateless(Some(spelling)), options.clone());
        assert!(["session_id", "session-id", "thread-id"].iter().all(|h| header(&off, h).is_none()), "{spelling:?}: no anchors");
        assert!(header(&off, "x-client-request-id").is_some(), "{spelling:?}: the rest of the request is unchanged");
    }
    for spelling in ["0", "false", "", "maybe"] {
        let still = http_headers(stateless(Some(spelling)), options.clone());
        assert_eq!(header(&still, "session-id"), Some(key.as_str()), "{spelling:?}: only the documented spellings turn it on");
    }
}

/// The backend routes the prompt cache by `session-id`: an agent-owned session sends its owner-and-role identity there and
/// as the body's cache key on both transports, so a new sub-agent lands on its same-role siblings' warm prefix; every
/// thread id stays the worker's own, and Lead (no shared identity) anchors on its own thread.
#[test]
fn an_agent_session_anchors_the_cache_on_its_owner_and_role_and_keeps_its_own_thread() {
    let options = |own: &str, shared: Option<&str>| RequestOptions {
        session_id: Some(own.into()),
        thread: Some(RequestThread { id: own.into(), window: 0, turn: None, turn_started_at_ms: None }),
        cache_session_id: shared.map(str::to_owned),
        ..RequestOptions::default()
    };
    let http = codex(TransportKind::Http1, Ctx::default(), Facts::default());
    let anchors = |options: RequestOptions| {
        let wire = http.encode(&request("gpt-5", options)).unwrap();
        let body: Value = serde_json::from_slice(&wire.body).unwrap();
        let named = |name: &str| header(&wire.headers, name).unwrap().to_owned();
        (body["prompt_cache_key"].as_str().unwrap().to_owned(), named("session_id"), named("session-id"), named("thread-id"))
    };
    let lead = anchors(options(V7, None));
    assert_eq!(lead, (V7.to_owned(), V7.to_owned(), V7.to_owned(), V7.to_owned()), "Lead anchors on its own thread");

    let shared = codex_uuid_v7("lead:worker");
    let first = anchors(options("w1-thread", Some("lead:worker")));
    assert_eq!(first, (shared.clone(), shared.clone(), shared.clone(), "w1-thread".to_owned()));
    let sibling = anchors(options("w2-thread", Some("lead:worker")));
    assert_eq!(sibling, (shared.clone(), shared.clone(), shared.clone(), "w2-thread".to_owned()), "a same-role sibling shares the key");
    let reviewer = anchors(options("r1-thread", Some("lead:reviewer")));
    assert_ne!(reviewer.0, shared, "another role keys apart");
    assert_eq!(reviewer.1, reviewer.0);

    let ws = socket(Ctx::default(), Facts::default());
    let agent = request("gpt-5", options("w1-thread", Some("lead:worker")));
    let handshake = ws.encode(&agent).unwrap().headers;
    assert_eq!(header(&handshake, "session-id"), Some(shared.as_str()));
    assert_eq!(header(&handshake, "thread-id"), Some(codex_uuid_v7("w1-thread").as_str()));
    let meta = frame_metadata(&ws, &agent, None);
    assert_eq!((meta["session_id"].as_str(), meta["thread_id"].as_str()), (Some(shared.as_str()), Some(codex_uuid_v7("w1-thread").as_str())));
    let handshake = ws.encode(&request("gpt-5", options(V7, None))).unwrap().headers;
    assert_eq!((header(&handshake, "session-id"), header(&handshake, "thread-id")), (Some(V7), Some(V7)), "Lead's socket is unchanged");
}

// persistent reasoning

/// Facts of a reasoning model; `persistent` says whether it is known to take persistent reasoning.
struct Reasoning {
    persistent: bool,
}

impl ModelFactsSource for Reasoning {
    fn facts(&self, _model: &str) -> ModelFacts {
        ModelFacts { reasoning: Some(true), codex_reasoning_summaries: Some(false), persistent_reasoning: self.persistent, ..ModelFacts::default() }
    }
}

/// The public API takes persistent reasoning as a deadline with the hosted clock and no effort, only for a model known to
/// take it. An API capability alone grants nothing on the subscription route.
#[test]
fn persistent_reasoning_goes_out_only_where_the_model_is_known_to_take_it() {
    let mut persistent = request("gpt-6.3-astra", RequestOptions { effort: Some("persistent".into()), ..RequestOptions::default() });
    persistent.tools = vec![lookup()];
    let public =
        |known: bool| OpenAiCodec::new(OpenAiConfig::api_key(false, Arc::new(Reasoning { persistent: known }), Arc::new(Ctx::default())), TransportKind::Http1);
    let oauth = OpenAiCodec::new(
        OpenAiConfig::codex(false, identity("inst-1"), Arc::new(Reasoning { persistent: true }), Arc::new(Ctx::default())),
        TransportKind::Http1,
    );
    let clocks = |body: &Value| body["tools"].as_array().map_or(0, |tools| tools.iter().filter(|t| t["type"] == "clock").count());

    let sent = body(&public(true), &persistent);
    assert_eq!(sent["reasoning"], json!({"experimental": {"persistent": {"deadline": "24h"}}, "summary": "auto"}));
    assert_eq!(clocks(&sent), 1);
    assert!(sent["tools"].as_array().unwrap().iter().any(|t| t["name"] == "lookup"), "the route's own tools stay");

    // The subscription's roster says the model gives no summary; that is not the API key's setting.
    for (route, codec, summary) in [("unknown model", public(false), Some("auto")), ("subscription", oauth, None)] {
        let reasoning = |effort: &str| {
            let mut asked = json!({"effort": effort});
            if let Some(summary) = summary {
                asked["summary"] = summary.into();
            }
            asked
        };
        let sent = body(&codec, &persistent);
        assert_eq!(sent["reasoning"], reasoning("high"), "{route}");
        assert_eq!(clocks(&sent), 0, "{route}");
        let mut plain = persistent.clone();
        plain.options.effort = Some("max".into());
        let sent = body(&codec, &plain);
        assert_eq!(sent["reasoning"], reasoning("max"), "{route}");
        assert_eq!(clocks(&sent), 0, "{route}");
    }
    let mut plain = persistent.clone();
    plain.options.effort = Some("max".into());
    let sent = body(&public(true), &plain);
    assert_eq!((sent["reasoning"].clone(), clocks(&sent)), (json!({"effort": "max", "summary": "auto"}), 0));
}

struct Subscription;

impl ModelFactsSource for Subscription {
    fn facts(&self, _: &str) -> ModelFacts {
        ModelFacts { codex_reasoning_summaries: Some(false), instructions_after_input: true, ..ModelFacts::default() }
    }

    fn codex_persistent(&self, _: &str) -> Option<CodexPersistent> {
        Some(CodexPersistent { budget_seconds: 3600, refresh_interval_seconds: Some(1800) })
    }
}

fn subscription(transport: TransportKind, context: Arc<dyn WireContext>) -> OpenAiCodec {
    OpenAiCodec::new(OpenAiConfig::codex(false, identity("inst-1"), Arc::new(Subscription), context), transport)
}

fn subscription_turn() -> ModelRequest {
    let thread = RequestThread { id: "thread".into(), window: 0, turn: Some("turn-1".into()), turn_started_at_ms: Some(0) };
    request(
        "gpt-6.3-astra",
        RequestOptions { session_id: Some("scope-1".into()), thread: Some(thread), effort: Some("persistent".into()), ..Default::default() },
    )
}

fn guidance(body: &Value) -> &str {
    body["input"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|item| {
            let text = item["content"][0]["text"].as_str()?;
            (item["role"] == "developer" && text.starts_with("<persistent_mode>")).then_some(text)
        })
        .unwrap_or_default()
}

#[test]
fn subscription_persistent_uses_the_client_clock_and_renews_from_the_first_step_due() {
    use std::sync::atomic::{AtomicU64, Ordering};
    let time = Arc::new(AtomicU64::new(1_799_000));
    let clock = time.clone();
    let ctx = SessionContext::with_sources(move || clock.load(Ordering::Relaxed), || "0".repeat(32));
    let codec = subscription(TransportKind::Http1, Arc::new(ctx));
    let mut req = subscription_turn();
    req.tools = vec![lookup()];
    let first = body(&codec, &req);
    assert_eq!(first["reasoning"], json!({"effort": "disabled"}));
    assert_eq!(first["tools"].as_array().unwrap().len(), 1);
    assert_eq!(first["tools"][0]["name"], "lookup");
    assert!(guidance(&first).contains("1970-01-01T01:00:00Z"));
    assert!(first["input"].as_array().unwrap().last().unwrap()["content"][0]["text"].as_str().unwrap().contains("1970-01-01T00:29:59Z"));
    time.store(1_900_000, Ordering::Relaxed);
    let renewed = body(&codec, &req);
    assert!(guidance(&renewed).contains("1970-01-01T01:31:40Z"));
    time.store(1_901_000, Ordering::Relaxed);
    assert_eq!(guidance(&body(&codec, &req)), guidance(&renewed));
    let next = req.options.thread.as_mut().unwrap();
    next.turn = Some("turn-2".into());
    next.turn_started_at_ms = Some(1_901_000);
    assert!(guidance(&body(&codec, &req)).contains("1970-01-01T01:31:41Z"));
    req.options.parent_session_id = Some("parent".into());
    assert!(!guidance(&body(&codec, &req)).contains("deadline:"));
}
