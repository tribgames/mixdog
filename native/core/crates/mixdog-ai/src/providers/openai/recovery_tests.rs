use std::sync::atomic::AtomicUsize;

use mixdog_core_api::domain::provider::{Content, Message as ChatMessage, RequestOptions, Role};
use serde_json::json;

use super::*;
use crate::catalog::{PricedUsage, UsageArgs};
use crate::providers::openai::config::{ModelFacts, ModelFactsSource, OpenAiConfig};
use crate::providers::openai::scripted::{Dialed, ScriptedDial, Wire as SocketWire};
use crate::registry::accounted::{AccountedAdapter, AccountingDeps};
use crate::registry::accounting::{UsagePricing, UsageRow, UsageSink};
use crate::transport::link::{Exchange, HttpResponse};
use crate::transport::testing::Once;

#[derive(Default)]
struct Keys(AtomicUsize);

#[async_trait]
impl CredentialSource for Keys {
    async fn current(&self) -> Result<Attempt, ProviderError> {
        Ok(Credential { bearer: "fixture-old".into(), account_id: None }.into())
    }

    async fn after_rejection(&self, rejected: &Attempt) -> Result<Option<Attempt>, ProviderError> {
        assert_eq!(rejected.bearer, "fixture-old");
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(Some(Credential { bearer: "fixture-new".into(), account_id: None }.into()))
    }
}

struct Facts;

impl ModelFactsSource for Facts {
    fn facts(&self, _: &str) -> ModelFacts {
        ModelFacts { reasoning: Some(true), ..ModelFacts::default() }
    }
}

#[derive(Default)]
struct Http {
    replies: Mutex<VecDeque<(u16, String)>>,
    requests: Mutex<Vec<Value>>,
}

#[async_trait]
impl HttpSend for Http {
    async fn send(&self, wire: WireRequest, _: Exchange) -> Result<HttpResponse, ProviderError> {
        if wire.method == "HEAD" {
            return Ok(HttpResponse { status: 200, headers: Vec::new(), body: Box::new(Once(None)) });
        }
        self.requests.lock().unwrap().push(serde_json::from_slice(&wire.body).unwrap());
        let (status, body) = self.replies.lock().unwrap().pop_front().expect("scripted HTTP reply");
        Ok(HttpResponse { status, headers: Vec::new(), body: Box::new(Once(Some(Bytes::from(body)))) })
    }
}

fn adapter(
    transport: TransportKind,
    mode: TransportMode,
    context: Arc<SessionContext>,
    keys: Arc<Keys>,
    dial: Arc<ScriptedDial>,
    http: Arc<Http>,
) -> OpenAiAdapter {
    OpenAiAdapter::new(
        ProviderId::from("openai"),
        OpenAiCodec::new(OpenAiConfig::api_key(true, Arc::new(Facts), context.clone()), transport),
        AdapterLinks { http, dial, context, credentials: keys, compress_lane: mixdog_rt::testing::tokens().cpu_bulk, listing: ListingLookup::new() },
    )
    .with_mode(mode)
}

fn context(switch: Option<&'static str>) -> Arc<SessionContext> {
    Arc::new(
        SessionContext::with_sources(|| 0, || "request-id".into())
            .with_var(move |key| (key == "MIXDOG_OPENAI_HTTP_FALLBACK").then_some(switch).flatten().map(str::to_owned)),
    )
}

fn codex_adapter(mode: TransportMode, context: Arc<SessionContext>, keys: Arc<Keys>, dial: Arc<ScriptedDial>, http: Arc<Http>) -> OpenAiAdapter {
    let identity = super::super::config::CodexIdentity {
        installation_id: "fixture-installation".into(),
        user_agent: "fixture".into(),
        version: "1".into(),
        beta_features: String::new(),
    };
    let codec = OpenAiCodec::new(OpenAiConfig::codex(false, identity, Arc::new(Facts), context.clone()), TransportKind::WebSocket);
    OpenAiAdapter::new(
        ProviderId::from("openai-oauth"),
        codec,
        AdapterLinks { http, dial, context, credentials: keys, compress_lane: mixdog_rt::testing::tokens().cpu_bulk, listing: ListingLookup::new() },
    )
    .with_mode(mode)
}

fn request() -> ModelRequest {
    ModelRequest {
        model: "gpt-6.1-sol".into(),
        messages: vec![ChatMessage::new(Role::User, Content::Text("first question".into()))],
        tools: Vec::new(),
        options: RequestOptions { session_id: Some("scope".into()), ..RequestOptions::default() },
    }
}

const CREATED: &str = r#"{"type":"response.created","response":{"id":"r","model":"served-model"}}"#;
const DONE: &str = r#"{"type":"response.completed","response":{"id":"r","output":[]}}"#;
const AUTH: &str = r#"{"type":"error","status":401,"error":{"code":"invalid_api_key","message":"key rejected"}}"#;
const TEXT: &str = r#"{"type":"response.output_text.delta","item_id":"message","delta":"visible" }"#;
const CALL: &str = r#"{"type":"response.output_item.done","item":{"type":"function_call","id":"item","call_id":"call","name":"lookup","arguments":"{}","status":"completed"}}"#;
const HOSTED_CALL: &str = r#"{"type":"response.web_search_call.completed","item_id":"search"}"#;

fn sse(records: &[&str]) -> String {
    records.iter().map(|record| format!("data: {record}\n\n")).collect()
}

fn socket(frames: &[&str]) -> Dialed {
    Dialed::Socket { frames: frames.iter().map(|s| (*s).into()).collect(), close: (1000, String::new()) }
}

async fn result(adapter: &dyn ProviderAdapter, request: ModelRequest) -> (Vec<StreamEvent>, Option<ProviderError>) {
    let mut stream = match adapter.attempt(Arc::new(request)).await {
        Ok(stream) => stream,
        Err(error) => return (Vec::new(), Some(error)),
    };
    let mut events = Vec::new();
    while let Some(event) = stream.next().await {
        match event {
            Ok(event) => events.push(event),
            Err(error) => return (events, Some(error)),
        }
    }
    assert!(matches!(events.last(), Some(StreamEvent::Completed { .. })));
    (events, None)
}

#[tokio::test]
async fn fallback_opt_out_blocks_switching_and_prior_stickiness_but_not_explicit_http() {
    for (transport, setting, sticky, expect_http) in [
        (TransportKind::WebSocket, Some(" Off "), false, false),
        (TransportKind::WebSocket, Some("0"), true, false),
        (TransportKind::WebSocket, Some("typo"), false, true),
        (TransportKind::Http1, Some("false"), false, true),
    ] {
        let http = Arc::new(Http::default());
        if expect_http {
            http.replies.lock().unwrap().push_back((200, sse(&[DONE])));
        }
        let dial = ScriptedDial::with(vec![Dialed::Rejected { status: 404, body: "{}".into() }]);
        let adapter = adapter(transport, TransportMode::Auto, context(setting), Arc::new(Keys::default()), dial.clone(), http.clone());
        if sticky {
            adapter.pool.mark_http("scope");
        }
        let (_, error) = result(&adapter, request()).await;
        assert_eq!(error.and_then(|e| e.status), (!expect_http).then_some(404));
        assert_eq!(http.requests.lock().unwrap().len(), usize::from(expect_http));
        assert_eq!(dial.wire().len(), usize::from(transport == TransportKind::WebSocket));
    }
}

#[tokio::test]
async fn a_single_attempt_request_is_submitted_once_on_either_transport() {
    for (mode, over_http) in [(TransportMode::Auto, true), (TransportMode::WsDelta, false)] {
        let http = Arc::new(Http::default());
        http.replies.lock().unwrap().push_back((503, "{}".into()));
        let dial = ScriptedDial::with(vec![Dialed::Socket { frames: vec![CREATED.into()], close: (1011, String::new()) }]);
        let adapter = adapter(TransportKind::WebSocket, mode, context(None), Arc::new(Keys::default()), dial.clone(), http.clone());
        let mut request = request();
        request.options.single_attempt = true;
        let (_, error) = result(&adapter, request).await;
        assert!(error.is_some());
        assert_eq!(http.requests.lock().unwrap().len(), usize::from(over_http));
        assert_eq!(dial.wire().iter().filter(|entry| matches!(entry, SocketWire::Upgrade { .. })).count(), usize::from(!over_http));
    }
}

#[tokio::test]
async fn public_websocket_reloads_in_band_401_once_and_never_after_visible_output_or_a_call() {
    for (frames, reload, second_401) in
        [(vec![CREATED, AUTH], true, false), (vec![AUTH], true, true), (vec![CREATED, TEXT, AUTH], false, false), (vec![CREATED, CALL, AUTH], false, false)]
    {
        let keys = Arc::new(Keys::default());
        let mut script = vec![socket(&frames)];
        if reload {
            script.push(socket(if second_401 { &[AUTH] } else { &[DONE] }));
        }
        let dial = ScriptedDial::with(script);
        let adapter = adapter(TransportKind::WebSocket, TransportMode::WsDelta, context(None), keys.clone(), dial.clone(), Arc::new(Http::default()));
        let (events, error) = result(&adapter, request()).await;
        assert_eq!(keys.0.load(Ordering::SeqCst), usize::from(reload));
        assert_eq!(error.as_ref().and_then(|e| e.status), (!reload || second_401).then_some(401));
        if let Some(error) = error {
            assert_eq!(error.reauth_required, second_401);
            if !reload {
                assert!(error.unsafe_to_retry);
                assert!(events.iter().any(|event| matches!(event, StreamEvent::TextDelta(_) | StreamEvent::ToolCallDone(_))));
            }
        }
        let upgrades: Vec<_> = dial
            .wire()
            .into_iter()
            .filter_map(|entry| match entry {
                SocketWire::Upgrade { headers, .. } => headers.into_iter().find(|(name, _)| name == "authorization").map(|(_, key)| key),
                _ => None,
            })
            .collect();
        assert_eq!(upgrades, if reload { vec!["Bearer fixture-old", "Bearer fixture-new"] } else { vec!["Bearer fixture-old"] });
    }
}

#[tokio::test]
async fn compaction_recovers_an_unexplained_oauth_upgrade_refusal_without_resending_the_payload() {
    let mut compact = request();
    compact.options.request_kind = Some("compaction".into());
    let rejected = || Dialed::Rejected { status: 403, body: String::new() };
    let pace = Arc::new(crate::oauth::pace::FakePace::default());
    let ctx = Arc::new(SessionContext::with_sources(|| 0, || "request-id".into()).with_var(|_| None).with_retry_pace(pace.clone()));
    let keys = Arc::new(Keys::default());
    let http = Arc::new(Http::default());
    let retries = super::super::policy::retry_policy().midstream.schedule.max_retries as usize;
    let mut script = vec![rejected(), socket(&[DONE])];
    script.extend(std::iter::repeat_with(rejected).take(retries + 1));
    script.push(socket(&[DONE]));
    let dial = ScriptedDial::with(script);
    let adapter = codex_adapter(TransportMode::Auto, ctx, keys.clone(), dial.clone(), http.clone());

    compact.options.transport_scope = Some("scope#compact:first".into());
    let (lines, _guard) = mixdog_rt::node_log::capture_trace();
    let (_, error) = result(&adapter, compact.clone()).await;
    assert!(error.is_none(), "a new socket should recover the summary");
    assert!(
        lines
            .lock()
            .unwrap()
            .iter()
            .any(|(_, _, line)| { line.contains("status=403") && line.contains("delivery=NotSent") && line.contains("ws_phase=Some(Handshake)") })
    );
    assert_eq!(pace.waits.lock().unwrap().len(), 1);
    assert!(http.requests.lock().unwrap().is_empty());
    compact.options.transport_scope = None;
    http.replies.lock().unwrap().push_back((200, sse(&[DONE])));
    assert!(result(&adapter, compact.clone()).await.1.is_none());
    assert_eq!(pace.waits.lock().unwrap().len(), 1 + retries);
    assert_eq!(http.requests.lock().unwrap().len(), 1);
    assert!(lines.lock().unwrap().iter().any(|(_, _, line)| line.contains("bare_upgrade=true") && line.contains("action=http")));
    assert!(result(&adapter, request()).await.1.is_none());
    assert_eq!(dial.wire().iter().filter(|w| matches!(w, SocketWire::Frame(_))).count(), 2);
    assert_eq!(keys.0.load(Ordering::SeqCst), 0);

    let ctx = Arc::new(SessionContext::with_sources(|| 0, || "request-id".into()).with_var(|_| None).with_retry_pace(pace));
    let dial = ScriptedDial::with(std::iter::repeat_with(rejected).take(retries + 1).collect());
    let adapter = codex_adapter(TransportMode::WsFull, ctx, keys, dial, http.clone());
    let error = result(&adapter, compact).await.1.unwrap();
    assert_eq!((error.kind, error.status, error.delivery), (ErrorKind::Permission, Some(403), DeliveryState::NotSent));
    assert_eq!(http.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn compaction_honors_denials_even_when_the_upgrade_body_is_empty() {
    use base64::Engine;

    let denial = base64::engine::general_purpose::STANDARD.encode(r#"{"error":{"code":"invalid_workspace_selected","message":"private detail"}}"#);
    for (name, value, expected) in [
        ("x-error-json", denial, Some("invalid_workspace_selected")),
        ("x-openai-authorization-error", "private detail".into(), None),
        ("x-should-retry", "false".into(), None),
    ] {
        let mut compact = request();
        compact.options.request_kind = Some("compaction".into());
        let dial = ScriptedDial::with(vec![Dialed::RejectedWithHeader { status: 403, name, value }, socket(&[DONE])]);
        let http = Arc::new(Http::default());
        let adapter = codex_adapter(TransportMode::Auto, context(None), Arc::new(Keys::default()), dial.clone(), http.clone());
        let (lines, _guard) = mixdog_rt::node_log::capture_trace();
        let (_, error) = result(&adapter, compact).await;
        let error = error.expect("an explicit header denial must end the send before another dial");
        assert_eq!((error.kind, error.code.as_deref()), (ErrorKind::Permission, expected));
        assert_eq!(dial.wire().len(), 1);
        assert!(http.requests.lock().unwrap().is_empty());
        crate::service::error_text::trace_compaction_error("s", "openai-oauth", "m", "fork", &error);
        let lines = lines.lock().unwrap();
        assert!(lines.iter().all(|(_, _, line)| !line.contains("private detail")));
        assert!(lines.iter().any(|(_, _, line)| line.contains("bare_upgrade=false") && line.contains("action=stop")));
        if let Some(code) = expected {
            assert!(lines.iter().any(|(_, _, line)| line.contains(code)));
        }
    }
}

#[tokio::test]
async fn compaction_does_not_repeat_a_denied_or_already_submitted_request() {
    for (compact, refusal) in [
        (false, Dialed::Rejected { status: 403, body: String::new() }),
        (true, Dialed::Rejected { status: 403, body: r#"{"error":{"code":"request_authorization_denied"}}"#.into() }),
        (true, Dialed::Rejected { status: 403, body: "Forbidden".into() }),
        (true, socket(&[r#"{"type":"error","status":403,"error":{"code":"permission_denied"}}"#])),
    ] {
        let mut req = request();
        if compact {
            req.options.request_kind = Some("compaction".into());
        }
        let http = Arc::new(Http::default());
        let keys = Arc::new(Keys::default());
        let dial = ScriptedDial::with(vec![refusal]);
        let adapter = codex_adapter(TransportMode::Auto, context(None), keys.clone(), dial.clone(), http.clone());
        let (_, error) = result(&adapter, req).await;
        let error = error.unwrap();
        assert_eq!(error.status, Some(403));
        if compact && error.ws_phase == Some(WsPhase::Handshake) {
            assert_eq!(error.delivery, DeliveryState::NotSent);
        }
        assert_eq!(dial.wire().iter().filter(|w| matches!(w, SocketWire::Upgrade { .. })).count(), 1);
        assert!(http.requests.lock().unwrap().is_empty());
        assert_eq!(keys.0.load(Ordering::SeqCst), 0);
    }

    let mut compact = request();
    compact.options.request_kind = Some("compaction".into());
    let dial = ScriptedDial::with(vec![socket(&[AUTH]), Dialed::Rejected { status: 403, body: String::new() }, socket(&[DONE])]);
    let http = Arc::new(Http::default());
    let keys = Arc::new(Keys::default());
    let adapter = codex_adapter(TransportMode::Auto, context(None), keys.clone(), dial.clone(), http.clone());
    let (lines, _guard) = mixdog_rt::node_log::capture_trace();
    let (_, error) = result(&adapter, compact).await;
    assert_eq!(dial.wire().iter().filter(|w| matches!(w, SocketWire::Frame(_))).count(), 1, "an in-band 401 already took the summary frame");
    assert_eq!(error.unwrap().status, Some(403));
    assert_eq!(keys.0.load(Ordering::SeqCst), 1);
    assert!(http.requests.lock().unwrap().is_empty());
    assert!(lines.lock().unwrap().iter().any(|(_, _, line)| line.contains("[compact] provider-failure") && line.contains("status=401")));
}

#[tokio::test]
async fn oauth_401_renewal_is_shared_by_websocket_and_http_fallback() {
    let http = Arc::new(Http::default());
    http.replies.lock().unwrap().push_back((200, sse(&[AUTH])));
    let keys = Arc::new(Keys::default());
    let dial = ScriptedDial::with(vec![socket(&[AUTH]), Dialed::Rejected { status: 404, body: "{}".into() }]);
    let adapter = codex_adapter(TransportMode::Auto, context(None), keys.clone(), dial, http.clone());
    let (_, error) = result(&adapter, request()).await;
    assert!(error.is_some_and(|error| error.status == Some(401) && error.reauth_required));
    assert_eq!(keys.0.load(Ordering::SeqCst), 1);
    assert_eq!(http.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn oauth_force_http_is_explicit_in_auto_and_is_ignored_when_pinned_to_ws() {
    for mode in [TransportMode::Auto, TransportMode::WsDelta] {
        let expected_http = mode == TransportMode::Auto;
        let context = Arc::new(SessionContext::with_sources(|| 0, || "fixture".into()).with_var(|name| match name {
            "MIXDOG_OPENAI_HTTP_FALLBACK" => Some("off".into()),
            "MIXDOG_OPENAI_OAUTH_FORCE_HTTP_FALLBACK" => Some("yes".into()),
            _ => None,
        }));
        let http = Arc::new(Http::default());
        let dial = ScriptedDial::with(if expected_http { Vec::new() } else { vec![socket(&[DONE])] });
        let keys = Arc::new(Keys::default());
        if expected_http {
            http.replies.lock().unwrap().extend([(200, sse(&[AUTH])), (200, sse(&[DONE]))]);
        }
        let adapter = codex_adapter(mode, context, keys.clone(), dial.clone(), http.clone());
        assert!(result(&adapter, request()).await.1.is_none());
        assert_eq!(keys.0.load(Ordering::SeqCst), usize::from(expected_http));
        assert_eq!(http.requests.lock().unwrap().len(), if expected_http { 2 } else { 0 });
        assert_eq!(dial.wire().is_empty(), expected_http);
    }
}

#[tokio::test]
async fn a_hosted_tool_effect_vetoes_auth_recovery_without_emitting_a_client_call() {
    let keys = Arc::new(Keys::default());
    let dial = ScriptedDial::with(vec![socket(&[HOSTED_CALL, AUTH])]);
    let adapter = codex_adapter(TransportMode::Auto, context(None), keys.clone(), dial, Arc::new(Http::default()));
    let (events, error) = result(&adapter, request()).await;
    let error = error.unwrap();
    assert_eq!(error.status, Some(401));
    assert!(error.unsafe_to_retry && error.exposure.tool_dispatched);
    assert!(!events.iter().any(|event| matches!(event, StreamEvent::ToolCallDone(_))));
    assert_eq!(keys.0.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn visible_reasoning_ends_the_send_without_reconnect_refresh_or_fallback() {
    const REASONING: &str = r#"{"type":"response.output_item.done","item":{"type":"reasoning","id":"reasoning","encrypted_content":"opaque"}}"#;
    const DELTA: &str = r#"{"type":"response.reasoning_summary_text.delta","delta":"visible"}"#;
    const TRANSIENT: &str = r#"{"type":"error","status":503,"error":{"code":"server_error","message":"unavailable"}}"#;
    const UNKNOWN: &str = r#"{"type":"error","status":404,"error":{"code":"model_not_found","message":"model not found"}}"#;
    for shown in [REASONING, DELTA] {
        // A different failure for each entry to the retry/reconnect ladder.
        for (failure, status) in [(TRANSIENT, 503), (UNKNOWN, 404), (AUTH, 401)] {
            let dial = ScriptedDial::with(vec![socket(&[CREATED, shown, failure])]);
            let keys = Arc::new(Keys::default());
            let http = Arc::new(Http::default());
            let adapter = codex_adapter(TransportMode::Auto, context(None), keys.clone(), dial.clone(), http.clone());
            let (events, error) = result(&adapter, request()).await;
            assert!(events.iter().any(|event| matches!(event, StreamEvent::ReasoningDelta(_) | StreamEvent::Progress(ProgressKind::Reasoning))));
            let error = error.expect("the original failure must surface");
            assert_eq!(error.status, Some(status));
            // Unsafe for this send to retry on its own, and not ended for the loop, which may withdraw the reasoning and replay.
            assert!(error.unsafe_to_retry && !error.recovery_exhausted);
            assert_eq!(keys.0.load(Ordering::SeqCst), 0);
            assert_eq!(dial.wire().iter().filter(|entry| matches!(entry, SocketWire::Frame(_))).count(), 1);
            assert!(http.requests.lock().unwrap().is_empty());
        }
    }
}

fn with_update(mut request: ModelRequest, index: usize) -> ModelRequest {
    request.options.effort = Some("high".into());
    request.options.effort_projection =
        Some(mixdog_core_api::domain::provider::EffortProjection { initial_effort: "low".into(), updates: [(index, "high".into())].into() });
    request
}

fn update_in(body: &Value) -> bool {
    body["input"].as_array().unwrap().iter().any(|item| item["type"] == "configuration_update")
}

#[tokio::test]
async fn a_rejected_effort_value_does_not_disable_the_update_field() {
    let http = Arc::new(Http::default());
    http.replies.lock().unwrap().extend([
        (
            400,
            json!({"error": {
                "code": "unsupported_value", "param": "input[0].reasoning.effort",
                "message": "configuration_update rejected the effort value 'high'",
            }})
            .to_string(),
        ),
        (200, sse(&[DONE])),
    ]);
    let adapter = adapter(TransportKind::Http1, TransportMode::Auto, context(None), Arc::new(Keys::default()), ScriptedDial::with(Vec::new()), http.clone());
    assert_eq!(result(&adapter, with_update(request(), 0)).await.1.and_then(|error| error.status), Some(400));
    assert!(result(&adapter, with_update(request(), 0)).await.1.is_none());
    let requests = http.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(requests.iter().all(update_in));
}

#[tokio::test]
async fn rejected_effort_rebuilds_the_http_request_and_is_remembered_by_normalized_model() {
    let http = Arc::new(Http::default());
    http.replies.lock().unwrap().extend([
        (400, json!({"error": {"message": "Mid-conversation effort is not supported"}}).to_string()),
        (200, sse(&[DONE])),
        (200, sse(&[DONE])),
    ]);
    let adapter = adapter(TransportKind::Http1, TransportMode::Auto, context(None), Arc::new(Keys::default()), ScriptedDial::with(Vec::new()), http.clone());
    assert!(result(&adapter, with_update(request(), 0)).await.1.is_none());
    let mut alias = request();
    alias.model = "gpt-6-1-sol-2026-07-01".into();
    assert!(result(&adapter, with_update(alias, 0)).await.1.is_none());
    let requests = http.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert!(update_in(&requests[0]));
    assert_eq!(requests[0]["reasoning"]["effort"], "low");
    for body in &requests[1..] {
        assert!(!update_in(body));
        assert_eq!(body["reasoning"]["effort"], "high");
    }
}

const UNVERIFIED: &str =
    "Your organization must be verified to generate reasoning summaries. Please go to: https://platform.openai.com/settings/organization/general";

fn with_effort(model: &str) -> ModelRequest {
    let mut asked = request();
    asked.model = model.into();
    asked.options.effort = Some("low".into());
    asked
}

/// Its answer comes without the summary, and the refusal is paid once: the next send, of any model, asks for none.
#[tokio::test]
async fn an_unverified_organisation_gets_its_answer_without_a_summary() {
    let http = Arc::new(Http::default());
    http.replies.lock().unwrap().extend([
        (
            400,
            json!({"error": {"type": "invalid_request_error", "code": "unsupported_value", "param": "reasoning.summary", "message": UNVERIFIED}}).to_string(),
        ),
        (200, sse(&[DONE])),
        (200, sse(&[DONE])),
    ]);
    let adapter = adapter(TransportKind::Http1, TransportMode::Auto, context(None), Arc::new(Keys::default()), ScriptedDial::with(Vec::new()), http.clone());
    assert!(result(&adapter, with_effort("gpt-6.1-sol")).await.1.is_none());
    assert!(result(&adapter, with_effort("gpt-6-luna")).await.1.is_none());
    let requests = http.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0]["reasoning"], json!({"effort": "low", "summary": "auto"}));
    for body in &requests[1..] {
        assert_eq!(body["reasoning"], json!({"effort": "low"}));
    }
}

/// Every `gpt-6.1` model is documented to take `reasoning.context`; no other model is.
struct AllTurns;

impl ModelFactsSource for AllTurns {
    fn facts(&self, model: &str) -> ModelFacts {
        ModelFacts { reasoning: Some(true), all_turns_reasoning: model.starts_with("gpt-6.1"), ..ModelFacts::default() }
    }
}

fn all_turns_adapter(route: &str, transport: TransportKind, dial: Arc<ScriptedDial>, http: Arc<Http>) -> OpenAiAdapter {
    let context = context(None);
    let facts = Arc::new(AllTurns);
    let config = if route == "openai" {
        OpenAiConfig::api_key(true, facts, context.clone())
    } else {
        let identity = super::super::config::CodexIdentity {
            installation_id: "fixture-installation".into(),
            user_agent: "fixture".into(),
            version: "1".into(),
            beta_features: String::new(),
        };
        OpenAiConfig::codex(false, identity, facts, context.clone())
    };
    OpenAiAdapter::new(
        ProviderId::from(route),
        OpenAiCodec::new(config, transport),
        AdapterLinks {
            http,
            dial,
            context,
            credentials: Arc::new(Keys::default()),
            compress_lane: mixdog_rt::testing::tokens().cpu_bulk,
            listing: ListingLookup::new(),
        },
    )
    .with_mode(if transport == TransportKind::Http1 { TransportMode::Auto } else { TransportMode::WsDelta })
}

fn frames_of(dial: &ScriptedDial) -> Vec<Value> {
    dial.wire().into_iter().filter_map(|entry| if let SocketWire::Frame(text) = entry { Some(serde_json::from_str(&text).unwrap()) } else { None }).collect()
}

fn with_context() -> Value {
    json!({"effort": "low", "summary": "auto", "context": "all_turns"})
}

fn without_context() -> Value {
    json!({"effort": "low", "summary": "auto"})
}

/// The user sees the answer and no error; the field is refused once for the model, and never sent again.
#[tokio::test]
async fn a_refused_reasoning_context_is_left_out_and_remembered_on_either_transport() {
    let refusals = [
        json!({"error": {"type": "invalid_request_error", "code": "unsupported_parameter", "param": "reasoning.context", "message": "Unsupported parameter."}}),
        json!({"error": {"message": "Unknown parameter: 'reasoning.context'."}}),
    ];
    for refusal in &refusals {
        let http = Arc::new(Http::default());
        http.replies.lock().unwrap().extend([(400, refusal.to_string()), (200, sse(&[DONE])), (200, sse(&[DONE])), (200, sse(&[DONE]))]);
        let adapter = all_turns_adapter("openai", TransportKind::Http1, ScriptedDial::with(Vec::new()), http.clone());
        for model in ["gpt-6.1-sol", "gpt-6.1-sol", "gpt-6.1-terra"] {
            assert!(result(&adapter, with_effort(model)).await.1.is_none(), "{refusal}");
        }
        let sent: Vec<Value> = http.requests.lock().unwrap().iter().map(|body| body["reasoning"].clone()).collect();
        assert_eq!(sent, [with_context(), without_context(), without_context(), with_context()], "another model is asked itself");
    }
    let refused = json!({"type": "error", "status": 400, "error": refusals[0]["error"]}).to_string();
    let dial = ScriptedDial::with(vec![socket(&[&refused]), socket(&[DONE])]);
    let adapter = all_turns_adapter("openai", TransportKind::WebSocket, dial.clone(), Arc::new(Http::default()));
    assert!(result(&adapter, with_effort("gpt-6.1-sol")).await.1.is_none());
    let sent = frames_of(&dial);
    assert_eq!(sent.iter().map(|frame| frame["reasoning"].clone()).collect::<Vec<_>>(), [with_context(), without_context()]);
    assert_eq!(sent[0]["input"], sent[1]["input"]);
}

#[tokio::test]
async fn an_unrelated_400_is_the_answer_and_leaves_the_reasoning_context_alone() {
    let unrelated = [
        json!({"param": "reasoning.effort", "message": "Invalid value for the context of this request."}),
        json!({"param": "input[0].content", "message": "Invalid text near 'all_turns' and 'reasoning.context'."}),
        json!({"message": "Invalid text near 'all_turns'."}),
    ];
    for error in unrelated {
        let http = Arc::new(Http::default());
        http.replies.lock().unwrap().extend([(400, json!({ "error": error }).to_string()), (200, sse(&[DONE]))]);
        let adapter = all_turns_adapter("openai", TransportKind::Http1, ScriptedDial::with(Vec::new()), http.clone());
        assert_eq!(result(&adapter, with_effort("gpt-6.1-sol")).await.1.and_then(|error| error.status), Some(400), "{error}");
        assert!(result(&adapter, with_effort("gpt-6.1-sol")).await.1.is_none());
        assert!(http.requests.lock().unwrap().iter().all(|body| body["reasoning"] == with_context()), "{error}");
    }
}

/// The public API states the field for the model and the sign-in route never sends it; each records what its response names.
#[tokio::test]
async fn the_mode_the_response_names_is_in_the_turns_trace_of_every_route() {
    const USED: &str = r#"{"type":"response.completed","response":{"id":"r","reasoning":{"effort":"low","context":"current_turn"},"output":[]}}"#;
    for (route, sent, body) in [("openai", "all_turns", with_context()), ("openai-oauth", "-", without_context())] {
        let http = Arc::new(Http::default());
        http.replies.lock().unwrap().extend([(200, sse(&[USED])), (200, sse(&[DONE]))]);
        let adapter = all_turns_adapter(route, TransportKind::Http1, ScriptedDial::with(Vec::new()), http.clone());
        let (lines, _guard) = mixdog_rt::node_log::capture_trace();
        for _ in 0..2 {
            assert!(result(&adapter, with_effort("gpt-6.1-sol")).await.1.is_none());
        }
        let lines: Vec<String> =
            lines.lock().unwrap().iter().map(|(_, _, line)| line.clone()).filter(|line| line.contains("phase=reasoning-context")).collect();
        let line = |effective: &str| {
            format!("[responses] session=scope turn=- provider={route} model=gpt-6.1-sol kind=- phase=reasoning-context sent={sent} effective={effective}")
        };
        assert_eq!(lines, [line("current_turn"), line("-")]);
        assert!(http.requests.lock().unwrap().iter().all(|request| request["reasoning"] == body), "{route}");
    }
}

#[tokio::test]
async fn the_sign_in_routes_socket_mode_is_traced_and_its_frame_names_none() {
    const USED: &str = r#"{"type":"response.completed","response":{"id":"r","reasoning":{"context":"all_turns"},"output":[]}}"#;
    let dial = ScriptedDial::with(vec![socket(&[USED])]);
    let adapter = all_turns_adapter("openai-oauth", TransportKind::WebSocket, dial.clone(), Arc::new(Http::default()));
    let (lines, _guard) = mixdog_rt::node_log::capture_trace();
    assert!(result(&adapter, with_effort("gpt-6.1-sol")).await.1.is_none());
    assert!(lines.lock().unwrap().iter().any(|(_, _, line)| line.ends_with("phase=reasoning-context sent=- effective=all_turns")));
    assert_eq!(frames_of(&dial).iter().map(|frame| frame["reasoning"].clone()).collect::<Vec<_>>(), [without_context()]);
}

/// The refusal the conversation is repaired for, by its code on either transport.
#[tokio::test]
async fn refused_encrypted_reasoning_is_a_replay_refusal() {
    const CODE: &str = crate::providers::ENCRYPTED_REASONING_REFUSED;
    let refusal = json!({"error": {"type": "invalid_request_error", "code": CODE, "message": "The encrypted content could not be verified."}});
    let http = Arc::new(Http::default());
    http.replies.lock().unwrap().push_back((400, refusal.to_string()));
    let over_http = adapter(TransportKind::Http1, TransportMode::Auto, context(None), Arc::new(Keys::default()), ScriptedDial::with(Vec::new()), http);
    let frame = json!({"type": "error", "status": 400, "error": refusal["error"]}).to_string();
    let dial = ScriptedDial::with(vec![socket(&[&frame])]);
    let over_socket = adapter(TransportKind::WebSocket, TransportMode::WsDelta, context(None), Arc::new(Keys::default()), dial, Arc::new(Http::default()));
    for adapter in [over_http, over_socket] {
        let error = result(&adapter, request()).await.1.expect("refused");
        assert_eq!((error.kind, error.code.as_deref()), (ErrorKind::ReplayRejected, Some(CODE)));
    }
}

/// What the ChatGPT roster says of a model is the sign-in's own setting.
#[test]
fn the_signed_in_roster_does_not_decide_the_api_keys_summary() {
    use crate::providers::openai::config::{Capabilities, Route};
    let facts = ModelFacts { reasoning: Some(true), codex_reasoning_summaries: Some(false), ..ModelFacts::default() };
    assert!(Capabilities::resolve(Route::ApiKey, &facts, true).reasoning_summaries);
    assert!(!Capabilities::resolve(Route::Codex, &facts, true).reasoning_summaries);
}

#[tokio::test]
async fn a_summary_refused_over_the_socket_is_left_out_too() {
    let refused =
        json!({"type": "error", "status": 400, "error": {"code": "unsupported_value", "param": "reasoning.summary", "message": UNVERIFIED}}).to_string();
    let dial = ScriptedDial::with(vec![socket(&[&refused]), socket(&[DONE])]);
    let adapter = adapter(TransportKind::WebSocket, TransportMode::WsDelta, context(None), Arc::new(Keys::default()), dial.clone(), Arc::new(Http::default()));
    assert!(result(&adapter, with_effort("gpt-6.1-sol")).await.1.is_none());
    let reasoning: Vec<Value> = dial
        .wire()
        .into_iter()
        .filter_map(|entry| if let SocketWire::Frame(text) = entry { Some(serde_json::from_str::<Value>(&text).unwrap()["reasoning"].clone()) } else { None })
        .collect();
    assert_eq!(reasoning, [json!({"effort": "low", "summary": "auto"}), json!({"effort": "low"})]);
}

#[tokio::test]
async fn an_effort_error_indexes_the_sent_websocket_delta_and_reissues_full_input() {
    const REJECTED: &str = r#"{"type":"response.failed","response":{"error":{"status":400,"param":"input[0].type","message":"Unknown value"}}}"#;
    let dial = ScriptedDial::with(vec![socket(&[DONE, REJECTED]), socket(&[DONE])]);
    let adapter = adapter(TransportKind::WebSocket, TransportMode::WsDelta, context(None), Arc::new(Keys::default()), dial.clone(), Arc::new(Http::default()));
    let mut first = request();
    first.options.effort = Some("low".into());
    assert!(result(&adapter, first).await.1.is_none());
    let mut second = with_update(request(), 1);
    second.messages.push(ChatMessage::new(Role::User, Content::Text("follow-up".into())));
    assert!(result(&adapter, second).await.1.is_none());
    let frames: Vec<Value> = dial
        .wire()
        .into_iter()
        .filter_map(|entry| match entry {
            SocketWire::Frame(text) => Some(serde_json::from_str(&text).unwrap()),
            _ => None,
        })
        .collect();
    assert_eq!(frames.len(), 3);
    assert_eq!(frames[1]["previous_response_id"], "r");
    assert_eq!(frames[1]["input"][0]["type"], "configuration_update");
    assert!(frames[2].get("previous_response_id").is_none());
    assert!(!update_in(&frames[2]));
    assert_eq!(frames[2]["input"].as_array().unwrap().len(), 2);
    assert_eq!(frames[2]["reasoning"]["effort"], "high");
}

#[tokio::test]
async fn partial_sse_preserves_dispatched_calls_replay_and_reported_usage_without_resending() {
    const REJECTED: &str = r#"{"type":"response.failed","response":{"serviceTier":"priority","usage":{"input_tokens":11,"output_tokens":5,"input_tokens_details":{"cached_tokens":3},"output_tokens_details":{"reasoning_tokens":2}},"error":{"status":400,"message":"configuration_update rejected"}}}"#;
    let http = Arc::new(Http::default());
    for tail in [Some(REJECTED), None] {
        let mut frames = vec![CREATED, CALL];
        frames.extend(tail);
        http.replies.lock().unwrap().push_back((200, sse(&frames)));
    }
    let adapter = adapter(TransportKind::Http1, TransportMode::Auto, context(None), Arc::new(Keys::default()), ScriptedDial::with(Vec::new()), http.clone());
    for billed in [true, false] {
        let (events, failure) = result(&adapter, with_update(request(), 0)).await;
        let failure = failure.expect("neither terminal failure nor EOF completes the response");
        assert!(failure.unsafe_to_retry && failure.exposure.tool_dispatched);
        assert_eq!(events.iter().filter(|event| matches!(event, StreamEvent::ToolCallDone(_))).count(), 1);
        assert_eq!(failure.partial_model.as_deref(), Some("served-model"));
        let replay = failure.partial_replay.clone().unwrap();
        assert_eq!(replay.items[0]["call_id"], "call");
        if billed {
            let usage = failure.partial_usage.clone().unwrap();
            assert_eq!((usage.input_tokens, usage.output_tokens, usage.cache_read_tokens, usage.reasoning_tokens), (11, 5, 3, Some(2)));
            assert_eq!(usage.raw.unwrap()["service_tier"], "priority");
        } else {
            assert!(failure.partial_usage.is_none(), "EOF must not synthesize billed tokens");
        }
    }
    let requests = http.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(requests.iter().all(update_in), "a late refusal must not disable effort updates");
}

#[derive(Default)]
struct Ledger(Mutex<Vec<UsageRow>>, tokio::sync::Notify);

#[async_trait]
impl UsageSink for Ledger {
    async fn record_queued(&self, row: UsageRow) -> Result<(), String> {
        self.0.lock().unwrap().push(row);
        self.1.notify_one();
        Ok(())
    }
}

struct Pricing;

impl UsagePricing for Pricing {
    fn price_usage(&self, args: &UsageArgs) -> PricedUsage {
        PricedUsage { input: args.input_tokens, cost_usd: None, rates: Default::default() }
    }
}

#[tokio::test(start_paused = true)]
async fn cancelling_before_the_queued_failure_keeps_its_decoded_usage() {
    const FAILED: &str = r#"{"type":"response.failed","response":{"usage":{"input_tokens":11,"output_tokens":3},"error":{"status":400,"message":"configuration_update rejected"}}}"#;
    let http = Arc::new(Http::default());
    http.replies.lock().unwrap().push_back((200, sse(&[CREATED, TEXT, FAILED])));
    let inner = adapter(TransportKind::Http1, TransportMode::Auto, context(None), Arc::new(Keys::default()), ScriptedDial::with(Vec::new()), http.clone());
    let ledger = Arc::new(Ledger::default());
    let sink = Arc::clone(&ledger);
    let deps = AccountingDeps::new(Arc::new(Pricing), Arc::new(move || Some(sink.clone())));
    let accounted = AccountedAdapter::wrap(Arc::new(inner), "openai", Arc::new(deps));
    let mut stream = accounted.attempt(Arc::new(with_update(request(), 0))).await.unwrap();
    assert_eq!(stream.next().await, Some(Ok(StreamEvent::ServedModel("served-model".into()))));
    assert_eq!(stream.next().await, Some(Ok(StreamEvent::TextDelta("visible".into()))));
    drop(stream);
    tokio::time::timeout(Duration::from_secs(1), ledger.1.notified()).await.expect("cancelled usage row");
    let rows = ledger.0.lock().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].status.as_str(), rows[0].model.as_str(), rows[0].input, rows[0].output), ("cancelled", "served-model", 11.0, 3.0));
    assert_eq!(http.requests.lock().unwrap().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn cancellation_at_a_tool_from_the_completed_bundle_keeps_decoded_usage() {
    const COMPLETED: &str = r#"{"type":"response.completed","response":{"id":"r","model":"served-model","output":[{"type":"function_call","id":"item","call_id":"call","name":"lookup","arguments":"{}","status":"completed"}],"usage":{"input_tokens":17,"output_tokens":5}}}"#;
    for transport in [TransportKind::Http1, TransportKind::WebSocket] {
        let http = Arc::new(Http::default());
        let sockets = if transport == TransportKind::WebSocket {
            vec![socket(&[COMPLETED])]
        } else {
            http.replies.lock().unwrap().push_back((200, sse(&[COMPLETED])));
            Vec::new()
        };
        let inner = adapter(transport, TransportMode::WsDelta, context(None), Arc::new(Keys::default()), ScriptedDial::with(sockets), http);
        let ledger = Arc::new(Ledger::default());
        let sink = Arc::clone(&ledger);
        let deps = AccountingDeps::new(Arc::new(Pricing), Arc::new(move || Some(sink.clone())));
        let accounted = AccountedAdapter::wrap(Arc::new(inner), "openai", Arc::new(deps));
        let mut stream = accounted.attempt(Arc::new(request())).await.unwrap();
        loop {
            match stream.next().await.expect("tool before usage").unwrap() {
                StreamEvent::ToolCallDone(call) => {
                    assert_eq!(call.id, "call");
                    break;
                }
                StreamEvent::Usage(_) | StreamEvent::Completed { .. } => panic!("tool must be exposed first"),
                _ => {}
            }
        }
        drop(stream);
        tokio::time::timeout(Duration::from_secs(1), ledger.1.notified()).await.expect("cancelled usage row");
        let rows = ledger.0.lock().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].status.as_str(), rows[0].model.as_str(), rows[0].input, rows[0].output), ("cancelled", "served-model", 17.0, 5.0));
    }
}

#[tokio::test]
async fn the_accounted_send_keeps_a_billed_effort_refusal_exactly_once() {
    const BILLED: &str = r#"{"type":"response.failed","response":{"usage":{"input_tokens":11,"output_tokens":3,"cost_in_usd_ticks":125000000},"error":{"status":400,"message":"configuration_update rejected"}}}"#;
    const SUCCESS: &str =
        r#"{"type":"response.completed","response":{"id":"second","output":[],"model":"gpt-6.1-sol","usage":{"input_tokens":17,"output_tokens":5}}}"#;
    for transport in [TransportKind::Http1, TransportKind::WebSocket] {
        for effect in [None, Some(TEXT), Some(CALL)] {
            let mut first = vec![CREATED];
            first.extend(effect);
            first.push(BILLED);
            let mut sockets = Vec::new();
            let http = Arc::new(Http::default());
            if transport == TransportKind::WebSocket {
                sockets.push(socket(&first));
                if effect.is_none() {
                    sockets.push(socket(&[SUCCESS]));
                }
            } else {
                http.replies.lock().unwrap().push_back((200, sse(&first)));
                if effect.is_none() {
                    http.replies.lock().unwrap().push_back((200, sse(&[SUCCESS])));
                }
            }
            let dial = ScriptedDial::with(sockets);
            let inner = adapter(transport, TransportMode::WsDelta, context(None), Arc::new(Keys::default()), dial.clone(), http.clone());
            let ledger = Arc::new(Ledger::default());
            let sink = Arc::clone(&ledger);
            let deps = AccountingDeps::new(Arc::new(Pricing), Arc::new(move || Some(sink.clone())));
            let accounted = AccountedAdapter::wrap(Arc::new(inner), "openai", Arc::new(deps));
            let (events, error) = result(accounted.as_ref(), with_update(request(), 0)).await;
            let rows = ledger.0.lock().unwrap();
            let sent: Vec<Value> = if transport == TransportKind::WebSocket {
                dial.wire()
                    .into_iter()
                    .filter_map(|item| match item {
                        SocketWire::Frame(text) => Some(serde_json::from_str(&text).unwrap()),
                        _ => None,
                    })
                    .collect()
            } else {
                http.requests.lock().unwrap().clone()
            };
            assert!(update_in(&sent[0]));
            assert_eq!((rows[0].input, rows[0].output, rows[0].model.as_str()), (11.0, 3.0, "served-model"));
            assert_eq!(rows[0].cost_usd, Some(0.0125));
            if let Some(effect) = effect {
                assert_eq!(sent.len(), 1);
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0].status, "failed");
                assert!(error.unwrap().unsafe_to_retry);
                if effect == TEXT {
                    assert_eq!(events.iter().filter(|event| matches!(event, StreamEvent::TextDelta(_))).count(), 1);
                } else {
                    assert_eq!(events.iter().filter(|event| matches!(event, StreamEvent::ToolCallDone(_))).count(), 1);
                }
            } else {
                assert!(error.is_none());
                assert_eq!(sent.len(), 2);
                assert!(!update_in(&sent[1]));
                assert_eq!(rows.len(), 2);
                assert!(rows[0].id.ends_with(":abandoned:0"));
                assert_eq!((rows[1].input, rows[1].output, rows[1].attempts), (17.0, 5.0, 2));
            }
        }
    }
}

/// A source whose account moves to another login between sends, the account id staying: each `current` serves the next
/// login, and the login of every attempt handed back as rejected is kept.
struct Moving {
    served: AtomicUsize,
    rejected: Mutex<Vec<&'static str>>,
}

#[async_trait]
impl CredentialSource for Moving {
    async fn current(&self) -> Result<Attempt, ProviderError> {
        let login = ["grant-a", "grant-b"][self.served.fetch_add(1, Ordering::SeqCst).min(1)];
        Ok(Attempt::served_under(Credential { bearer: format!("token-of-{login}"), account_id: Some("acct".into()) }, login))
    }

    async fn after_rejection(&self, rejected: &Attempt) -> Result<Option<Attempt>, ProviderError> {
        self.rejected.lock().unwrap().push(rejected.login::<&'static str>().copied().unwrap_or("none"));
        Ok(None)
    }
}

/// A session's pooled socket was opened under one login; the account then moves to another, and the session's next
/// request reuses the socket, sending no authorization of its own. A 401 on that socket is the first login's: the
/// attempt handed back for renewal is the one the socket's upgrade carried, not the one served for the request.
#[tokio::test]
async fn a_401_on_a_reused_socket_is_of_the_login_that_opened_it() {
    let source = Arc::new(Moving { served: AtomicUsize::new(0), rejected: Mutex::default() });
    let dial = ScriptedDial::with(vec![socket(&[DONE, AUTH]), socket(&[DONE])]);
    let context = context(None);
    let adapter = OpenAiAdapter::new(
        ProviderId::from("openai"),
        OpenAiCodec::new(OpenAiConfig::api_key(true, Arc::new(Facts), context.clone()), TransportKind::WebSocket),
        AdapterLinks {
            http: Arc::new(Http::default()),
            dial: dial.clone(),
            context,
            credentials: source.clone(),
            compress_lane: mixdog_rt::testing::tokens().cpu_bulk,
            listing: ListingLookup::new(),
        },
    )
    .with_mode(TransportMode::WsDelta);
    assert!(result(&adapter, request()).await.1.is_none(), "the first request opens the socket and completes");
    assert!(result(&adapter, request()).await.1.is_none(), "the second is refused on that socket and completes on a new one");
    let upgrades: Vec<String> = dial
        .wire()
        .into_iter()
        .filter_map(|entry| match entry {
            SocketWire::Upgrade { headers, .. } => headers.into_iter().find(|(name, _)| name == "authorization").map(|(_, key)| key),
            _ => None,
        })
        .collect();
    assert_eq!(upgrades.len(), 2, "the second request reused the first one's socket until the 401: {upgrades:?}");
    assert_eq!(upgrades[0], "Bearer token-of-grant-a");
    assert_eq!(source.served.load(Ordering::SeqCst), 2, "the second request was served the second login");
    assert_eq!(*source.rejected.lock().unwrap(), ["grant-a"]);
}

// persistent reasoning's deadline

struct PersistentFacts;

impl ModelFactsSource for PersistentFacts {
    fn facts(&self, _: &str) -> ModelFacts {
        ModelFacts { reasoning: Some(true), persistent_reasoning: true, ..ModelFacts::default() }
    }
}

const DEADLINE_AT: &str = "2026-12-08T14:00:00Z";
const HOUR_MS: u64 = 60 * 60 * 1000;

fn deadline_ms() -> u64 {
    mixdog_js::time::date_parse(DEADLINE_AT) as u64
}

fn persistent_adapter(now_ms: u64, http: Arc<Http>) -> OpenAiAdapter {
    let context = Arc::new(SessionContext::with_sources(move || now_ms, || "request-id".into()));
    OpenAiAdapter::new(
        ProviderId::from("openai"),
        OpenAiCodec::new(OpenAiConfig::api_key(true, Arc::new(PersistentFacts), context.clone()), TransportKind::Http1),
        AdapterLinks {
            http,
            dial: ScriptedDial::with(Vec::new()),
            context,
            credentials: Arc::new(Keys::default()),
            compress_lane: mixdog_rt::testing::tokens().cpu_bulk,
            listing: ListingLookup::new(),
        },
    )
    .with_mode(TransportMode::Auto)
}

/// One model step that called `lookup` and its result; `deadline` is the `reasoning_deadline` its response reported.
fn step(n: usize, deadline: Option<(&str, &str)>) -> [ChatMessage; 2] {
    let id = format!("call_{n}");
    let mut call = ChatMessage::new(Role::Assistant, Content::Text(String::new().into()));
    call.tool_calls.push(mixdog_core_api::domain::provider::ToolCall { id: id.clone(), name: "lookup".into(), arguments: json!({}), native_type: None });
    let mut items = Vec::new();
    if let Some((at, reason)) = deadline {
        items.push(json!({"type": "reasoning_deadline", "id": format!("rd_{n}"), "deadline": at, "reason": reason}));
    }
    items.push(json!({"type": "function_call", "id": format!("fc_{n}"), "call_id": id, "name": "lookup", "arguments": "{}"}));
    call.push_replay(mixdog_core_api::domain::provider::ProviderReplay {
        owner: ProviderId::from(super::super::config::REPLAY_OWNER),
        items: Value::Array(items),
    });
    let mut result = ChatMessage::new(Role::Tool, Content::Text("42".into()));
    result.tool_call_id = Some(id);
    [call, result]
}

fn persistent_turn(steps: impl IntoIterator<Item = [ChatMessage; 2]>) -> ModelRequest {
    let mut messages = vec![ChatMessage::new(Role::User, Content::Text("migrate the schema".into()))];
    messages.extend(steps.into_iter().flatten());
    ModelRequest {
        model: "gpt-6.3-astra".into(),
        messages,
        tools: Vec::new(),
        options: RequestOptions { effort: Some("persistent".into()), session_id: Some("scope".into()), ..RequestOptions::default() },
    }
}

fn input_types(body: &Value) -> Vec<String> {
    body["input"].as_array().unwrap().iter().map(|item| item["role"].as_str().or(item["type"].as_str()).unwrap_or_default().to_owned()).collect()
}

fn renewal() -> Value {
    json!({"type": "configuration_update", "reasoning": {"experimental": {"persistent": {"deadline": "24h"}}}})
}

fn ended_at_deadline(events: &[StreamEvent]) -> bool {
    matches!(events.last(), Some(StreamEvent::Completed { stop: Some(mixdog_core_api::domain::provider::StopReason::Other(stop)), .. }) if stop == "reasoning_deadline_exceeded")
}

fn texts(events: &[StreamEvent]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::TextDelta(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// A deadline that runs out ends the turn finished, with what the model produced and a plain statement, whether the
/// response says so as an incomplete response or as an error naming it; nothing is sent again.
#[tokio::test]
async fn a_turn_whose_persistent_deadline_runs_out_ends_finished_and_says_so() {
    const INCOMPLETE: &str = r#"{"type":"response.incomplete","response":{"id":"r","status":"incomplete","incomplete_details":{"reason":"reasoning_deadline_exceeded"},"output":[]}}"#;
    const NAMED: &str = r#"{"type":"error","error":{"code":"reasoning_deadline_exceeded","message":"Reasoning deadline exceeded."}}"#;
    for end in [INCOMPLETE, NAMED] {
        let http = Arc::new(Http::default());
        http.replies.lock().unwrap().push_back((200, sse(&[CREATED, TEXT, end])));
        let adapter = persistent_adapter(deadline_ms(), http.clone());
        let (events, error) = result(&adapter, persistent_turn([])).await;
        assert!(error.is_none(), "{end}: {error:?}");
        let shown = texts(&events);
        assert_eq!(shown[0], "visible", "{end}");
        assert_eq!(shown[1], format!("\n\n{}", persistent::DEADLINE_REACHED), "{end}");
        assert!(ended_at_deadline(&events), "{end}");
        assert_eq!(http.requests.lock().unwrap().len(), 1, "{end}: never sent again");
    }
}

/// Tool results refused (HTTP 400) as sent after the deadline go once more, followed by the renewal, and the turn goes on;
/// a refusal of the renewed request is the send's answer as the API gave it, never a deadline the turn reached.
#[tokio::test]
async fn late_tool_results_are_renewed_once_and_a_refusal_of_the_renewal_surfaces() {
    let refused = || (400, json!({"error": {"type": "invalid_request_error", "message": "The reasoning deadline has passed."}}).to_string());
    let http = Arc::new(Http::default());
    http.replies.lock().unwrap().extend([refused(), (200, sse(&[CREATED, TEXT, DONE]))]);
    let adapter = persistent_adapter(deadline_ms() + HOUR_MS, http.clone());
    let (events, error) = result(&adapter, persistent_turn([step(1, None)])).await;
    assert!(error.is_none(), "{error:?}");
    assert_eq!(texts(&events), ["visible"], "the turn goes on");
    {
        let requests = http.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(input_types(&requests[0]).last().map(String::as_str), Some("function_call_output"));
        let mut renewed = requests[1]["input"].as_array().unwrap().clone();
        assert_eq!(renewed.pop(), Some(renewal()), "the renewal follows the tool result");
        assert_eq!(Value::Array(renewed), requests[0]["input"], "and nothing else changed");
    }

    let http = Arc::new(Http::default());
    http.replies.lock().unwrap().extend([refused(), refused()]);
    let adapter = persistent_adapter(deadline_ms() + HOUR_MS, http.clone());
    let (events, error) = result(&adapter, persistent_turn([step(1, None)])).await;
    let error = error.expect("the renewed request's refusal surfaces");
    assert_eq!((error.status, error.kind), (Some(400), ErrorKind::InvalidRequest));
    assert!(error.message.contains("The reasoning deadline has passed."), "{}", error.message);
    assert!(texts(&events).is_empty(), "no deadline is said to be reached");
    assert_eq!(http.requests.lock().unwrap().len(), 2, "renewed once, never again");

    // A refusal that does not name the deadline, or names another part of the request, is the error it is.
    for body in [
        json!({"error": {"type": "invalid_request_error", "message": "Invalid request."}}),
        json!({"error": {"type": "invalid_request_error", "message": "Invalid reasoning_deadline item.", "param": "input[1]"}}),
    ] {
        let http = Arc::new(Http::default());
        http.replies.lock().unwrap().push_back((400, body.to_string()));
        let adapter = persistent_adapter(deadline_ms() + HOUR_MS, http.clone());
        let (events, error) = result(&adapter, persistent_turn([step(1, None)])).await;
        assert_eq!(error.map(|e| (e.status, e.kind)), Some((Some(400), ErrorKind::InvalidRequest)), "{body}");
        assert!(texts(&events).is_empty(), "{body}");
        assert_eq!(http.requests.lock().unwrap().len(), 1, "{body}");
    }
}

/// A refusal is weighed by its status, kind and wording, and the request by what its encoding recorded, before the
/// request is read: it is parsed only to renew it, and then once, whichever part of the request the refusal names. A
/// request that is not persistent, continues no turn or already renews its deadline is never read.
#[tokio::test]
async fn a_refusal_parses_the_request_only_to_renew_it_and_then_once() {
    let refusal = |message: &str, param: Option<&str>| {
        let mut error = json!({"type": "invalid_request_error", "message": message});
        if let Some(param) = param {
            error["param"] = json!(param);
        }
        json!({ "error": error }).to_string()
    };
    let late = || refusal("The reasoning deadline has passed.", None);
    let continuing = || persistent_turn([step(1, None)]);
    let mut plain = continuing();
    plain.options.effort = Some("max".into());
    let cases = [
        ("unrelated", refusal("Invalid request.", None), continuing(), false, 0),
        ("unrelated part", refusal("Invalid request.", Some("input[0]")), continuing(), false, 0),
        ("other part", refusal("Invalid reasoning_deadline item.", Some("input[0]")), continuing(), false, 0),
        ("not persistent", late(), plain, false, 0),
        ("no tool results", late(), persistent_turn([]), false, 0),
        ("renewed already", late(), persistent_turn([step(1, Some((DEADLINE_AT, "turn_start")))]), false, 0),
        ("late", late(), continuing(), true, 1),
        ("late result", refusal("The reasoning deadline has passed.", Some("input[2]")), continuing(), true, 1),
    ];
    for (case, body, request, renews, parses) in cases {
        let http = Arc::new(Http::default());
        http.replies.lock().unwrap().push_back((400, body));
        if renews {
            http.replies.lock().unwrap().push_back((200, sse(&[CREATED, TEXT, DONE])));
        }
        let adapter = persistent_adapter(deadline_ms() + HOUR_MS, http.clone());
        REQUEST_PARSES.with(|count| count.set(0));
        let (_, error) = result(&adapter, request).await;
        assert_eq!(error.is_none(), renews, "{case}: {error:?}");
        assert_eq!(REQUEST_PARSES.with(std::cell::Cell::get), parses, "{case}");
        assert_eq!(http.requests.lock().unwrap().len(), if renews { 2 } else { 1 }, "{case}");
    }
}

/// Tool results that continue a turn renew its deadline once half of it has passed (and when it has passed), as the
/// server last reported it; a renewal the server acknowledged goes again where it went; a request that is not
/// persistent carries none.
#[tokio::test]
async fn a_long_turn_renews_its_deadline_from_half_way() {
    let sent = |now: u64, request: ModelRequest| async move {
        let http = Arc::new(Http::default());
        http.replies.lock().unwrap().push_back((200, sse(&[CREATED, DONE])));
        let (_, error) = result(&persistent_adapter(now, http.clone()), request).await;
        assert!(error.is_none(), "{error:?}");
        http.requests.lock().unwrap().remove(0)
    };
    let first = || persistent_turn([step(1, Some((DEADLINE_AT, "turn_start")))]);

    let body = sent(deadline_ms() - 13 * HOUR_MS, first()).await;
    assert_eq!(input_types(&body).last().map(String::as_str), Some("function_call_output"), "more than half left: no renewal");
    for now in [deadline_ms() - 11 * HOUR_MS, deadline_ms() + HOUR_MS] {
        let body = sent(now, first()).await;
        assert_eq!(body["input"].as_array().unwrap().last(), Some(&renewal()), "{now}");
        assert_eq!(body["tools"], json!([{"type": "clock"}]), "the clock goes with every request of the deadline");
    }

    // The second step's response acknowledged the renewal sent after the first step's result.
    let later = "2026-12-09T03:00:00Z";
    let body = sent(deadline_ms() - 11 * HOUR_MS, persistent_turn([step(1, Some((DEADLINE_AT, "turn_start"))), step(2, Some((later, "updated")))])).await;
    assert_eq!(
        input_types(&body),
        [
            "user",
            "reasoning_deadline",
            "function_call",
            "function_call_output",
            "configuration_update",
            "reasoning_deadline",
            "function_call",
            "function_call_output"
        ],
        "restored before the response that acknowledged it; the new deadline has more than half left"
    );
    assert_eq!(body["input"][4], renewal());

    let mut plain = first();
    plain.options.effort = Some("max".into());
    let body = sent(deadline_ms() + HOUR_MS, plain).await;
    assert!(input_types(&body).iter().all(|kind| kind != "configuration_update"));
    assert!(body.get("tools").is_none());
    assert_eq!(body["reasoning"]["effort"], "max");
}

#[tokio::test]
async fn stateful_veto_does_not_fire_for_store_true_without_conversation_or_background() {
    use mixdog_core_api::domain::retry::{JitterSamples, RetryClass, RetryDecider, RetryState, Verdict};

    let http = Arc::new(Http::default());
    http.replies.lock().unwrap().push_back((200, sse(&[CREATED])));
    let adapter = adapter(TransportKind::Http1, TransportMode::Auto, context(None), Arc::new(Keys::default()), ScriptedDial::with(vec![]), http.clone());
    let (_events, err) = result(&adapter, request()).await;
    let err = err.expect("truncated stream after response.created");
    assert_eq!(http.requests.lock().unwrap()[0]["store"], json!(true));
    assert_eq!(err.transport, Some(TransportFault::TruncatedStream));
    assert!(!err.unsafe_to_retry, "store:true alone must not trigger stateful veto");
    assert_ne!(err.should_retry, Some(false));
    let decider = crate::retry::StandardRetryDecider;
    let state = RetryState::new(RetryClass::Midstream, "gpt-5.4");
    let decision = decider.verdict(&err, &state, adapter.retry_policy(), JitterSamples { step: 0.5, advice: 0.5 });
    assert!(matches!(decision.verdict, Verdict::Retry { .. }), "expected Retry, got {:?}", decision.verdict);
}

#[tokio::test]
async fn ws_warm_continuation_and_late_results_renewal_preserve_encrypted_reasoning_after_body_release() {
    const CREATED1: &str = r#"{"type":"response.created","response":{"id":"r1","model":"gpt-6.3-astra"}}"#;
    const REASONING_DONE: &str =
        r#"{"type":"response.output_item.done","output_index":0,"item":{"type":"reasoning","id":"rs_1","encrypted_content":"ENC_SECRET","summary":[]}}"#;
    const CALL_DONE: &str = r#"{"type":"response.output_item.done","output_index":1,"item":{"type":"function_call","id":"fc_1","call_id":"call_1","name":"lookup","arguments":"{}","status":"completed"}}"#;
    const COMPLETED1: &str = r#"{"type":"response.completed","response":{"id":"r1","status":"completed","output":[{"type":"reasoning","id":"rs_1","encrypted_content":"ENC_SECRET","summary":[]},{"type":"function_call","id":"fc_1","call_id":"call_1","name":"lookup","arguments":"{}","status":"completed"}]}}"#;
    const LATE_FAILED: &str =
        r#"{"type":"response.failed","response":{"error":{"status":400,"type":"invalid_request_error","message":"The reasoning deadline has passed."}}}"#;

    let now_ms = deadline_ms() + HOUR_MS;
    let ctx = Arc::new(SessionContext::with_sources(move || now_ms, || "request-id".into()));
    let dial = ScriptedDial::with(vec![socket(&[CREATED1, REASONING_DONE, CALL_DONE, COMPLETED1, LATE_FAILED]), socket(&[CREATED, TEXT, DONE])]);
    let adapter = OpenAiAdapter::new(
        ProviderId::from("openai"),
        OpenAiCodec::new(OpenAiConfig::api_key(true, Arc::new(PersistentFacts), ctx.clone()), TransportKind::WebSocket),
        AdapterLinks {
            http: Arc::new(Http::default()),
            dial: dial.clone(),
            context: ctx,
            credentials: Arc::new(Keys::default()),
            compress_lane: mixdog_rt::testing::tokens().cpu_bulk,
            listing: ListingLookup::new(),
        },
    )
    .with_mode(TransportMode::WsDelta);

    // Turn 1: cold full frame anchors encrypted reasoning + function_call on the pooled socket.
    assert!(result(&adapter, persistent_turn([])).await.1.is_none());

    // Turn 2: replays encrypted reasoning + function_call + tool output -> sends delta on warm socket,
    // gets late-results 400 after ws.body was released, rebuilds full body with renewal on a fresh socket.
    let mut call = ChatMessage::new(Role::Assistant, Content::Text(String::new().into()));
    call.tool_calls.push(mixdog_core_api::domain::provider::ToolCall { id: "call_1".into(), name: "lookup".into(), arguments: json!({}), native_type: None });
    call.push_replay(mixdog_core_api::domain::provider::ProviderReplay {
        owner: ProviderId::from(super::super::config::REPLAY_OWNER),
        items: json!([
            {"type": "reasoning", "id": "rs_1", "encrypted_content": "ENC_SECRET", "summary": []},
            {"type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "lookup", "arguments": "{}"}
        ]),
    });
    let mut tool_out = ChatMessage::new(Role::Tool, Content::Text("42".into()));
    tool_out.tool_call_id = Some("call_1".into());
    let (events, error) = result(&adapter, persistent_turn([[call, tool_out]])).await;
    assert!(error.is_none(), "{error:?}");
    assert_eq!(texts(&events), ["visible"]);

    let wire = dial.wire();
    let upgrades = wire.iter().filter(|entry| matches!(entry, SocketWire::Upgrade { .. })).count();
    assert_eq!(upgrades, 2, "turn 2 delta reuses socket 1; renewal retry opens socket 2");
    let frames: Vec<Value> = wire
        .into_iter()
        .filter_map(|entry| match entry {
            SocketWire::Frame(text) => Some(serde_json::from_str(&text).unwrap()),
            _ => None,
        })
        .collect();
    assert_eq!(frames.len(), 3);
    assert!(frames[0].get("previous_response_id").is_none());
    assert_eq!(frames[1]["previous_response_id"], "r1");
    assert_eq!(frames[1]["input"].as_array().unwrap().len(), 1);
    assert_eq!(frames[1]["input"][0]["type"], "function_call_output");
    assert!(frames[2].get("previous_response_id").is_none(), "renewal retry sends a full frame on a fresh socket");
    assert_eq!(input_types(&frames[2]), ["user", "reasoning", "function_call", "function_call_output", "configuration_update"]);
    assert_eq!(frames[2]["input"][1]["encrypted_content"], "ENC_SECRET");
    assert_eq!(frames[2]["input"][4], renewal());
}
