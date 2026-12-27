//! The compat family's Responses wire: which wire a gateway model is reached on, the request head per route and
//! transport (URL, header order, body key order), and the xAI `prompt_cache_key` (what it identifies and what changes it).

use std::collections::HashMap;
use std::sync::Arc;

use mixdog_ai::providers::compat::chat::CompatConfig;
use mixdog_ai::providers::compat::chat::EnvSource;
use mixdog_ai::providers::compat::profile::CompatProfile;
use mixdog_ai::providers::compat::profile::CredentialKind;
use mixdog_ai::providers::compat::profile::LegacyWire;
use mixdog_ai::providers::compat::profile::Wire;
use mixdog_ai::providers::compat::responses::CompatResponsesCodec;
use mixdog_ai::providers::compat::wire_route::RouteSource;
use mixdog_ai::providers::compat::wire_route::WireFacts;
use mixdog_ai::providers::compat::wire_route::resolve_wire;
use mixdog_ai::registry::keys::Environment;
use mixdog_core_api::domain::keepalive::TransportKind;
use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::Message;
use mixdog_core_api::domain::provider::ModelRequest;
use mixdog_core_api::domain::provider::RequestOptions;
use mixdog_core_api::domain::provider::Role;
use mixdog_core_api::domain::provider::ToolDefinition;
use mixdog_core_api::domain::provider::WireCodec;
use serde_json::Value;
use serde_json::json;

// which wire a model is reached on

/// A gateway that offers Chat and Responses, defaults to Chat, and started pre-table sessions on Chat.
fn gateway() -> CompatProfile {
    let mut profile = CompatProfile::plain("custom", "http://127.0.0.1/v1", CredentialKind::Keyless);
    profile.default_wire = Wire::Chat;
    profile.wires.offered = &[Wire::Chat, Wire::Responses];
    profile.wires.legacy = LegacyWire::Fixed(Wire::Chat);
    profile
}

fn known() -> WireFacts<'static> {
    WireFacts { model: "any-model", known: true, ..WireFacts::default() }
}

fn route(facts: WireFacts<'_>) -> Option<(Wire, RouteSource)> {
    resolve_wire(&gateway(), &facts).map(|r| (r.wire, r.source))
}

#[test]
fn a_models_wire_is_decided_by_the_first_tier_that_speaks_in_this_order() {
    use RouteSource::*;
    use Wire::*;
    let rows: Vec<(&str, WireFacts<'static>, Option<(Wire, RouteSource)>)> = vec![
        ("nothing known about the wire: the default", known(), Some((Chat, Default))),
        ("a pinned wire stays", WireFacts { keep: Some(Responses), ..known() }, Some((Responses, Pinned))),
        ("a pin outranks the user's override", WireFacts { keep: Some(Responses), override_wire: Some(Chat), ..known() }, Some((Responses, Pinned))),
        ("a pin the model is no longer offered on is dropped", WireFacts { keep: Some(Responses), exclude: &[Responses], ..known() }, Some((Chat, Default))),
        ("a pin on a wire the gateway never offered is dropped", WireFacts { keep: Some(Wire::Messages), ..known() }, Some((Chat, Default))),
        ("a model nothing describes keeps its pin", WireFacts { keep: Some(Responses), known: false, ..known() }, Some((Responses, Pinned))),
        ("the user's override", WireFacts { override_wire: Some(Responses), ..known() }, Some((Responses, Override))),
        ("an override outranks the catalog", WireFacts { override_wire: Some(Chat), catalog_wire: Some(Responses), ..known() }, Some((Chat, Override))),
        ("an override works even for an undescribed model", WireFacts { override_wire: Some(Responses), known: false, ..known() }, Some((Responses, Override))),
        (
            "an override on the wire just refused is not taken again",
            WireFacts { override_wire: Some(Responses), exclude: &[Responses], ..known() },
            Some((Chat, Default)),
        ),
        ("the catalog's wire", WireFacts { catalog_wire: Some(Responses), ..known() }, Some((Responses, Catalog))),
        ("a catalog wire the gateway does not offer says nothing", WireFacts { catalog_wire: Some(Wire::Gemini), ..known() }, Some((Chat, Default))),
        ("the one wire the roster advertises", WireFacts { endpoints: Some(&[Responses]), ..known() }, Some((Responses, Endpoints))),
        ("a roster that advertises both leaves the default", WireFacts { endpoints: Some(&[Chat, Responses]), ..known() }, Some((Chat, Default))),
        (
            "the catalog outranks the single-wire roster rule when both wires are advertised",
            WireFacts { endpoints: Some(&[Chat, Responses]), catalog_wire: Some(Responses), ..known() },
            Some((Responses, Catalog)),
        ),
        (
            "a catalog wire the roster does not advertise says nothing: the one advertised wire",
            WireFacts { endpoints: Some(&[Responses]), catalog_wire: Some(Chat), ..known() },
            Some((Responses, Endpoints)),
        ),
        ("a model nothing describes gets the default, flagged unknown", WireFacts { known: false, ..known() }, Some((Chat, Unknown))),
        ("a session that predates the table keeps the wire it started on", WireFacts { legacy: true, ..known() }, Some((Chat, Legacy))),
        ("and that outranks the override", WireFacts { legacy: true, override_wire: Some(Responses), ..known() }, Some((Chat, Legacy))),
        ("a legacy session on an undescribed model is unknown", WireFacts { legacy: true, known: false, ..known() }, Some((Chat, Unknown))),
        ("a roster that advertises nothing leaves no wire", WireFacts { endpoints: Some(&[]), ..known() }, None),
        ("every offered wire refused leaves no wire", WireFacts { exclude: &[Chat, Responses], ..known() }, None),
    ];
    for (what, facts, expected) in rows {
        assert_eq!(route(facts), expected, "{what}");
    }
}

// the request head

struct MapEnv(HashMap<String, String>);

impl Environment for MapEnv {
    fn var(&self, name: &str) -> Option<String> {
        self.0.get(name).cloned()
    }
}

fn config(env: &[(&str, &str)]) -> CompatConfig {
    let vars = env.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    CompatConfig { environment: Some(EnvSource(Arc::new(MapEnv(vars)))), ..CompatConfig::default() }
}

fn lookup() -> ToolDefinition {
    ToolDefinition {
        name: "lookup".into(),
        description: "Read a value".into(),
        input_schema: json!({"type": "object", "properties": {"key": {"type": "string"}}, "required": ["key"]}),
        defer_loading: false,
        freeform: None,
    }
}

fn request(model: &str, options: RequestOptions) -> ModelRequest {
    ModelRequest {
        model: model.into(),
        messages: vec![Message::new(Role::System, Content::Text("be brief".into())), Message::new(Role::User, Content::Text("go".into()))],
        tools: vec![lookup()],
        options,
    }
}

fn encode(profile: CompatProfile, config: CompatConfig, transport: TransportKind, request: &ModelRequest) -> (String, String, Vec<(String, String)>, Value) {
    let wire = CompatResponsesCodec::new(profile, config, transport).encode(request).unwrap();
    (wire.method, wire.url, wire.headers, serde_json::from_slice(&wire.body).unwrap())
}

fn keys(body: &Value) -> Vec<&str> {
    body.as_object().unwrap().keys().map(String::as_str).collect()
}

#[test]
fn an_http_request_goes_to_the_responses_endpoint_with_the_fixed_header_order_and_the_stream_flag() {
    let options = RequestOptions { session_id: Some("s1".into()), ..RequestOptions::default() };
    for (profile, accept) in [
        (CompatProfile::xai(), "application/json"),
        (CompatProfile::opencode_go(), "application/json"),
        (CompatProfile::muse_code_oauth(), "text/event-stream"),
    ] {
        let id = profile.id;
        let base = profile.base_url;
        let (method, url, headers, body) = encode(profile.clone(), CompatConfig::default(), TransportKind::Http1, &request("m1", options.clone()));
        assert_eq!((method.as_str(), url.as_str()), ("POST", format!("{base}/responses").as_str()), "{id}");
        assert_eq!(
            (headers[0].clone(), headers[1].clone()),
            (("content-type".into(), "application/json".into()), ("accept".into(), accept.into())),
            "{id}: content type, then accept, then the profile's own"
        );
        assert_eq!(body["stream"], true, "{id}");
        assert_eq!(body["model"], "m1", "{id}");
        assert!(body["input"].is_array(), "{id}");
    }
}

#[test]
fn the_xai_socket_sends_a_response_create_frame_without_stream_or_http_headers() {
    let options = RequestOptions { session_id: Some("s1".into()), ..RequestOptions::default() };
    let (method, url, headers, body) = encode(CompatProfile::xai(), CompatConfig::default(), TransportKind::WebSocket, &request("grok-4", options));
    assert_eq!((method.as_str(), url.as_str()), ("GET", "wss://api.x.ai/v1/responses"));
    assert!(headers.iter().all(|(k, _)| k != "content-type" && k != "accept"), "{headers:?}");
    assert_eq!(keys(&body)[0], "type");
    assert_eq!(body["type"], "response.create");
    assert!(body.get("stream").is_none(), "a socket has no stream key");
    assert_eq!(body["instructions"], "be brief", "the system text travels as instructions");
}

#[test]
fn xai_takes_only_the_efforts_it_knows_and_forces_no_tool_choice_but_none() {
    let body = |effort: Option<&str>, choice: Option<&str>| {
        let options = RequestOptions { effort: effort.map(str::to_owned), tool_choice: choice.map(str::to_owned), ..RequestOptions::default() };
        encode(CompatProfile::xai(), CompatConfig::default(), TransportKind::Http1, &request("grok-4", options)).3
    };
    for effort in ["low", "medium", "high", "xhigh"] {
        assert_eq!(body(Some(effort), None)["reasoning"], json!({"effort": effort}), "{effort}");
    }
    assert_eq!(body(Some(" HIGH "), None)["reasoning"], json!({"effort": "high"}), "trimmed and lower-cased");
    for effort in ["none", "minimal", "max", "weird"] {
        assert!(body(Some(effort), None).get("reasoning").is_none(), "{effort}");
    }
    assert!(body(None, None).get("reasoning").is_none());
    assert!(body(None, Some("lookup")).get("tool_choice").is_none(), "xAI's Responses send forces no named tool");
    assert!(body(None, Some("required")).get("tool_choice").is_none());
}

#[test]
fn muse_code_places_reasoning_by_its_own_levels_and_caches_by_the_given_key_or_the_session() {
    let body =
        |options: RequestOptions| encode(CompatProfile::muse_code_oauth(), CompatConfig::default(), TransportKind::Http1, &request("muse-spark", options)).3;
    let with_effort = |effort: &str| body(RequestOptions { effort: Some(effort.into()), ..RequestOptions::default() });
    assert_eq!(with_effort("high")["reasoning"], json!({"effort": "high", "summary": "auto"}));
    assert_eq!(with_effort("max")["reasoning"], json!({"effort": "xhigh", "summary": "auto"}), "max is the top level it has");
    assert_eq!(with_effort("off")["reasoning"], json!({"effort": "none"}));
    assert!(with_effort("off").get("include").is_none(), "forced off asks for no encrypted reasoning back");
    assert!(with_effort("ultra").get("reasoning").is_none(), "a level it does not take is not sent");
    assert!(body(RequestOptions::default()).get("reasoning").is_none());

    let key = |options: RequestOptions| body(options).get("prompt_cache_key").cloned();
    assert_eq!(key(RequestOptions { session_id: Some("s1".into()), ..RequestOptions::default() }), Some(json!("s1")));
    assert_eq!(
        key(RequestOptions { session_id: Some("s1".into()), prompt_cache_key: Some(" lane ".into()), ..RequestOptions::default() }),
        Some(json!("lane"))
    );
    assert_eq!(
        key(RequestOptions { session_id: Some("s1".into()), prompt_cache_key: Some(String::new()), ..RequestOptions::default() }),
        None,
        "an explicit blank key suppresses caching"
    );
    let long = "k".repeat(65);
    let hashed = key(RequestOptions { prompt_cache_key: Some(long), ..RequestOptions::default() }).unwrap();
    let hashed = hashed.as_str().unwrap();
    assert!(
        hashed.starts_with("pc_") && hashed.len() == 3 + 32 && hashed[3..].bytes().all(|b| b.is_ascii_hexdigit()),
        "past 64 units the key is a bounded hash: {hashed}"
    );
    let kept = key(RequestOptions { prompt_cache_key: Some("k".repeat(64)), ..RequestOptions::default() }).unwrap();
    assert_eq!(kept.as_str().unwrap().len(), 64, "up to 64 units it is kept");
}

// the xAI cache key

fn xai_key(env: &[(&str, &str)], mut request: ModelRequest, tweak: impl FnOnce(&mut RequestOptions)) -> Option<String> {
    tweak(&mut request.options);
    let body = encode(CompatProfile::xai(), config(env), TransportKind::Http1, &request).3;
    body.get("prompt_cache_key").map(|k| k.as_str().unwrap().to_owned())
}

fn session(id: &str) -> impl FnOnce(&mut RequestOptions) + '_ {
    move |o| o.session_id = Some(id.into())
}

#[test]
fn the_default_key_identifies_the_session_and_changes_with_the_session_model_and_namespace_only() {
    let base = || request("grok-4", RequestOptions::default());
    let key = xai_key(&[], base(), session("s1")).expect("a session has a key");
    let uuid = key.split('-').map(str::len).collect::<Vec<_>>();
    assert_eq!(uuid, [8, 4, 4, 4, 12], "{key}");
    assert!(key.split('-').nth(2).unwrap().starts_with('4'), "a version 4 shaped id: {key}");
    assert_eq!(xai_key(&[], base(), session("s1")), Some(key.clone()), "stable");
    assert_ne!(xai_key(&[], base(), session("s2")), Some(key.clone()), "another session");
    assert_ne!(xai_key(&[], request("grok-4.3", RequestOptions::default()), session("s1")), Some(key.clone()), "another model");
    let named = xai_key(&[], base(), |o| {
        o.session_id = Some("s1".into());
        o.prompt_cache_key = Some("team-a".into());
    });
    assert_ne!(named, Some(key.clone()), "the caller's key names the namespace");
    // What the conversation says does not change it.
    let mut other_text = base();
    other_text.messages[1] = Message::new(Role::User, Content::Text("something else entirely".into()));
    other_text.messages[0] = Message::new(Role::System, Content::Text("different system".into()));
    other_text.tools.clear();
    assert_eq!(xai_key(&[], other_text, session("s1")), Some(key.clone()));
    // The transport does not either.
    let ws = encode(CompatProfile::xai(), config(&[]), TransportKind::WebSocket, &{
        let mut r = base();
        r.options.session_id = Some("s1".into());
        r
    })
    .3;
    assert_eq!(ws["prompt_cache_key"].as_str(), Some(key.as_str()));
}

#[test]
fn the_prefix_scope_keys_the_model_system_text_and_tools_whoever_asks() {
    let prefix = |request: ModelRequest, session_id: Option<&str>| {
        xai_key(&[], request, |o| {
            o.xai_responses_cache_scope = Some("prefix".into());
            o.session_id = session_id.map(str::to_owned);
        })
    };
    let base = || request("grok-4", RequestOptions::default());
    let key = prefix(base(), Some("s1")).expect("a prefix key needs no session");
    assert_eq!(prefix(base(), Some("s2")), Some(key.clone()), "one-shot roles share it across sessions");
    assert_eq!(prefix(base(), None), Some(key.clone()));
    assert_eq!(xai_key(&[], base(), |o| o.prompt_cache_scope = Some("shared".into())), Some(key.clone()), "a shared request is a prefix request");
    let mut user_text = base();
    user_text.messages[1] = Message::new(Role::User, Content::Text("a different question".into()));
    assert_eq!(prefix(user_text, Some("s1")), Some(key.clone()), "the question is not part of the prefix");
    let mut system = base();
    system.messages[0] = Message::new(Role::System, Content::Text("another system prompt".into()));
    assert_ne!(prefix(system, Some("s1")), Some(key.clone()), "system text");
    let mut tools = base();
    tools.tools[0].description = "Read a different value".into();
    assert_ne!(prefix(tools, Some("s1")), Some(key.clone()), "tool descriptions");
    let mut schema = base();
    schema.tools[0].input_schema = json!({"type": "object", "properties": {"other": {"type": "string"}}});
    assert_ne!(prefix(schema, Some("s1")), Some(key.clone()), "tool schemas");
    let mut no_tools = base();
    no_tools.tools.clear();
    assert_ne!(prefix(no_tools, Some("s1")), Some(key.clone()), "the tool list");
    assert_ne!(prefix(request("grok-4.3", RequestOptions::default()), Some("s1")), Some(key.clone()), "model");
    assert_ne!(prefix(base(), Some("s1")), xai_key(&[], base(), session("s1")), "a prefix key and a session key are different keys");
}
