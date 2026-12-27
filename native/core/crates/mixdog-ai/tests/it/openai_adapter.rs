//! The OpenAI adapter over scripted HTTP and WebSocket seams.
//!
//! Not covered here: the retry after a model rejects a mid-conversation
//! effort update. A rejection can only be recorded with a live call, so it is
//! left to the K1 live smoke; the rule that decides it is unit-tested in
//! `openai_profiles.rs` (`without_effort_updates`), and the adapter's single
//! read of the request's effort projection waits for the P0-API domain type.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;

use async_trait::async_trait;
use bytes::Bytes;
use mixdog_ai::catalog::ListingLookup;
use mixdog_ai::providers::openai::adapter::AdapterLinks;
use mixdog_ai::providers::openai::adapter::Attempt;
use mixdog_ai::providers::openai::adapter::Credential;
use mixdog_ai::providers::openai::adapter::CredentialSource;
use mixdog_ai::providers::openai::adapter::OpenAiAdapter;
use mixdog_ai::providers::openai::adapter::SessionContext;
use mixdog_ai::providers::openai::codec::OpenAiCodec;
use mixdog_ai::providers::openai::config::CodexIdentity;
use mixdog_ai::providers::openai::config::ModelFacts;
use mixdog_ai::providers::openai::config::ModelFactsSource;
use mixdog_ai::providers::openai::config::OpenAiConfig;
use mixdog_ai::transport::BodyStream;
use mixdog_ai::transport::HttpResponse;
use mixdog_ai::transport::HttpSend;
use mixdog_ai::transport::WsDial;
use mixdog_ai::transport::WsSocket;
use mixdog_ai::transport::ws::ConnectError;
use mixdog_ai::transport::ws::Message;
use mixdog_core_api::domain::keepalive::KeepaliveSchedule;
use mixdog_core_api::domain::keepalive::LinkLiveness;
use mixdog_core_api::domain::keepalive::TransportKeepalive;
use mixdog_core_api::domain::keepalive::TransportKind;
use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::Message as ChatMessage;
use mixdog_core_api::domain::provider::ModelRequest;
use mixdog_core_api::domain::provider::ProviderAdapter;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::RequestOptions;
use mixdog_core_api::domain::provider::RequestThread;
use mixdog_core_api::domain::provider::Role;
use mixdog_core_api::domain::provider::StreamEvent;
use mixdog_core_api::domain::provider::TransportFault;
use mixdog_core_api::domain::provider::WireRequest;
use mixdog_protocol::ProviderId;
use tokio_tungstenite::tungstenite::http::Response;

// scripted seams

struct VecBody(VecDeque<Bytes>);

#[async_trait]
impl BodyStream for VecBody {
    async fn next(&mut self) -> Option<Result<Bytes, TransportFault>> {
        self.0.pop_front().map(Ok)
    }
}

type Scripted = (u16, Vec<(String, String)>, Vec<Bytes>);

#[derive(Default)]
struct ScriptedHttp {
    responses: Mutex<VecDeque<Scripted>>,
    seen: Mutex<Vec<WireRequest>>,
    /// Every HEAD warm-up with the exchange it was sent under; they are not turns, so seen leaves them out.
    warmups: Mutex<Vec<(WireRequest, mixdog_ai::transport::Exchange)>>,
    /// The warm-ups fail while this is set (a refused connection).
    warmup_fails: std::sync::atomic::AtomicBool,
}

impl ScriptedHttp {
    fn with(responses: Vec<Scripted>) -> Arc<Self> {
        Arc::new(Self { responses: Mutex::new(responses.into()), seen: Mutex::default(), warmups: Mutex::default(), warmup_fails: Default::default() })
    }
}

#[async_trait]
impl HttpSend for ScriptedHttp {
    async fn send(&self, request: WireRequest, exchange: mixdog_ai::transport::Exchange) -> Result<HttpResponse, ProviderError> {
        // A HEAD is the provider's connection warm-up, not a turn: answered empty, recorded apart and never scripted.
        if request.method == "HEAD" {
            self.warmups.lock().unwrap().push((request, exchange));
            if self.warmup_fails.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(ProviderError::transport(TransportFault::Closed, mixdog_core_api::domain::provider::DeliveryState::NotSent));
            }
            return Ok(HttpResponse { status: 200, headers: Vec::new(), body: Box::new(VecBody(VecDeque::new())) });
        }
        self.seen.lock().unwrap().push(request);
        let (status, headers, chunks) = self.responses.lock().unwrap().pop_front().expect("scripted response");
        Ok(HttpResponse { status, headers, body: Box::new(VecBody(chunks.into())) })
    }
}

struct NeverAlive;
impl TransportKeepalive for NeverAlive {
    fn kind(&self) -> TransportKind {
        TransportKind::WebSocket
    }
    fn arm(&self, _: &KeepaliveSchedule) -> Result<(), TransportFault> {
        Ok(())
    }
    fn liveness(&self) -> LinkLiveness {
        LinkLiveness::Alive
    }
    fn may_start_response(&self) -> bool {
        true
    }
}

struct ScriptSocket {
    sent: Arc<Mutex<Vec<Message>>>,
    frames: VecDeque<Result<Message, TransportFault>>,
}

#[async_trait]
impl WsSocket for ScriptSocket {
    async fn send(&self, message: Message) -> Result<(), TransportFault> {
        self.sent.lock().unwrap().push(message);
        Ok(())
    }
    async fn recv(&mut self) -> Option<Result<Message, TransportFault>> {
        self.frames.pop_front()
    }
    fn link(&self) -> Arc<dyn TransportKeepalive> {
        Arc::new(NeverAlive)
    }
}

enum Dialed {
    Socket(Vec<Message>),
    Rejected(u16),
    /// An upgrade refused with `status` and this body.
    Refused(u16, &'static str),
}

struct ScriptedDial {
    script: Mutex<VecDeque<Dialed>>,
    sent: Arc<Mutex<Vec<Message>>>,
    requests: Mutex<Vec<Vec<(String, String)>>>,
}

impl ScriptedDial {
    fn with(script: Vec<Dialed>) -> Arc<Self> {
        Arc::new(Self { script: Mutex::new(script.into()), sent: Arc::default(), requests: Mutex::default() })
    }
}

#[async_trait]
impl WsDial for ScriptedDial {
    async fn dial(
        &self,
        request: tokio_tungstenite::tungstenite::handshake::client::Request,
    ) -> Result<(Box<dyn WsSocket>, Response<Option<Vec<u8>>>), ConnectError> {
        self.requests.lock().unwrap().push(request.headers().iter().map(|(k, v)| (k.as_str().to_owned(), v.to_str().unwrap().to_owned())).collect());
        match self.script.lock().unwrap().pop_front().expect("scripted dial") {
            Dialed::Socket(frames) => Ok((
                Box::new(ScriptSocket { sent: self.sent.clone(), frames: frames.into_iter().map(Ok).collect() }),
                Response::builder().status(101).body(None).unwrap(),
            )),
            Dialed::Rejected(status) => Err(ConnectError::Rejected(Response::builder().status(status).body(Some(b"{}".to_vec())).unwrap())),
            Dialed::Refused(status, body) => Err(ConnectError::Rejected(Response::builder().status(status).body(Some(body.as_bytes().to_vec())).unwrap())),
        }
    }
}

struct Credentials {
    current: Credential,
    refreshed: Mutex<Option<Credential>>,
    asked: Mutex<u32>,
}

impl Credentials {
    fn new(current: &str, refreshed: Option<&str>) -> Arc<Self> {
        let credential = |b: &str| Credential { bearer: b.into(), account_id: Some("acct".into()) };
        Arc::new(Self { current: credential(current), refreshed: Mutex::new(refreshed.map(credential)), asked: Mutex::new(0) })
    }
}

#[async_trait]
impl CredentialSource for Credentials {
    async fn current(&self) -> Result<Attempt, ProviderError> {
        Ok(self.current.clone().into())
    }
    async fn after_rejection(&self, _: &Attempt) -> Result<Option<Attempt>, ProviderError> {
        *self.asked.lock().unwrap() += 1;
        Ok(self.refreshed.lock().unwrap().take().map(Into::into))
    }
}

struct Facts;
impl ModelFactsSource for Facts {
    fn facts(&self, _: &str) -> ModelFacts {
        ModelFacts::default()
    }
}

fn adapter(transport: TransportKind, http: Arc<ScriptedHttp>, dial: Arc<ScriptedDial>, credentials: Arc<Credentials>) -> OpenAiAdapter {
    adapter_in(Arc::new(SessionContext::new()), transport, http, dial, credentials)
}

fn adapter_in(
    context: Arc<SessionContext>,
    transport: TransportKind,
    http: Arc<dyn HttpSend>,
    dial: Arc<ScriptedDial>,
    credentials: Arc<dyn CredentialSource>,
) -> OpenAiAdapter {
    let identity = CodexIdentity { installation_id: "i".into(), user_agent: "ua".into(), version: "1".into(), beta_features: "b".into() };
    let config = OpenAiConfig::codex(false, identity, Arc::new(Facts), context.clone());
    OpenAiAdapter::new(
        ProviderId::from("openai-oauth"),
        OpenAiCodec::new(config, transport),
        AdapterLinks { http, dial, compress_lane: mixdog_rt::testing::tokens().cpu_bulk, credentials, context, listing: ListingLookup::new() },
    )
}

fn request(turn: Option<&str>) -> Arc<ModelRequest> {
    Arc::new(ModelRequest {
        model: "gpt-fixture".into(),
        messages: vec![ChatMessage::new(Role::User, Content::Text("hi".into()))],
        tools: vec![],
        options: RequestOptions {
            transport_scope: Some("scope".into()),
            thread: turn.map(|t| RequestThread { id: "thread-1".into(), window: 2, turn: Some(t.into()), turn_started_at_ms: None }),
            ..Default::default()
        },
    })
}

/// A complete one-message answer, "The result is 42.", as SSE.
fn sse(_name: &str) -> Vec<Bytes> {
    let events = [
        r#"{"type":"response.created","response":{"id":"resp_fx","model":"gpt-fixture"}}"#,
        r#"{"type":"response.output_item.added","output_index":0,"item":{"type":"message","id":"msg_fx","role":"assistant","content":[]}}"#,
        r#"{"type":"response.output_text.delta","output_index":0,"item_id":"msg_fx","delta":"The result "}"#,
        r#"{"type":"response.output_text.delta","output_index":0,"item_id":"msg_fx","delta":"is 42."}"#,
        r#"{"type":"response.output_item.done","output_index":0,"item":{"type":"message","id":"msg_fx","role":"assistant","content":[{"type":"output_text","text":"The result is 42."}]}}"#,
        r#"{"type":"response.completed","response":{"id":"resp_fx","model":"gpt-fixture","status":"completed","usage":{"input_tokens":20,"output_tokens":8,"total_tokens":28},"output":[{"type":"message","id":"msg_fx","role":"assistant","content":[{"type":"output_text","text":"The result is 42."}]}]}}"#,
    ];
    let body: String = events
        .iter()
        .map(|e| {
            let kind = e.split('"').nth(3).unwrap();
            format!("event: {kind}\ndata: {e}\n\n")
        })
        .collect();
    vec![Bytes::from(body)]
}

async fn collect(adapter: &OpenAiAdapter, request: Arc<ModelRequest>) -> Result<Vec<StreamEvent>, ProviderError> {
    let mut stream = adapter.attempt(request).await?;
    let mut events = Vec::new();
    while let Some(event) = stream.next().await {
        events.push(event?);
    }
    Ok(events)
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}

fn text_of(events: &[StreamEvent]) -> String {
    events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::TextDelta(t) => Some(t.as_str()),
            _ => None,
        })
        .collect()
}

// HTTP

#[tokio::test]
async fn http_attempt_sends_credentials_and_streams_the_answer() {
    let http = ScriptedHttp::with(vec![(200, vec![], sse("text"))]);
    let adapter = adapter(TransportKind::Http1, http.clone(), ScriptedDial::with(vec![]), Credentials::new("tok", None));
    let events = collect(&adapter, request(None)).await.unwrap();
    assert_eq!(text_of(&events), "The result is 42.");
    let seen = http.seen.lock().unwrap();
    assert_eq!(header(&seen[0].headers, "authorization"), Some("Bearer tok"));
    assert_eq!(header(&seen[0].headers, "chatgpt-account-id"), Some("acct"));
    assert_eq!(seen[0].headers[0].0, "Authorization", "the credential leads the headers");
}

#[tokio::test]
async fn a_401_reloads_the_credential_once_and_replays() {
    let http = ScriptedHttp::with(vec![(401, vec![], vec![Bytes::from_static(br#"{"error":{"code":"invalid_api_key"}}"#)]), (200, vec![], sse("text"))]);
    let credentials = Credentials::new("old", Some("new"));
    let adapter = adapter(TransportKind::Http1, http.clone(), ScriptedDial::with(vec![]), credentials.clone());
    collect(&adapter, request(None)).await.unwrap();
    let seen = http.seen.lock().unwrap();
    assert_eq!(header(&seen[0].headers, "authorization"), Some("Bearer old"));
    assert_eq!(header(&seen[1].headers, "authorization"), Some("Bearer new"));
    assert_eq!(*credentials.asked.lock().unwrap(), 1);
}

struct Refreshing(Arc<std::sync::atomic::AtomicUsize>);
impl ModelFactsSource for Refreshing {
    fn facts(&self, _: &str) -> ModelFacts {
        ModelFacts::default()
    }
    fn refresh<'a>(&'a self) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        })
    }
}

/// `openai-oauth.mjs:323`: an unknown-model refusal reads the roster again and sends the same id once more; a second
/// refusal is the answer, and a refusal that is not about the model is not retried.
#[tokio::test]
async fn an_unknown_model_refusal_refreshes_the_roster_and_resends_the_same_id_once() {
    let refused = || (404, vec![], vec![Bytes::from_static(br#"{"error":{"code":"model_not_found","message":"The model gpt-fixture does not exist"}}"#)]);
    let build = |http: Arc<ScriptedHttp>| {
        let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let context = Arc::new(SessionContext::new());
        let identity = CodexIdentity { installation_id: "i".into(), user_agent: "ua".into(), version: "1".into(), beta_features: "b".into() };
        let config = OpenAiConfig::codex(false, identity, Arc::new(Refreshing(reads.clone())), context.clone());
        let adapter = OpenAiAdapter::new(
            ProviderId::from("openai-oauth"),
            OpenAiCodec::new(config, TransportKind::Http1),
            AdapterLinks {
                http,
                dial: ScriptedDial::with(vec![]),
                compress_lane: mixdog_rt::testing::tokens().cpu_bulk,
                credentials: Credentials::new("t", None),
                context,
                listing: ListingLookup::new(),
            },
        );
        (adapter, reads)
    };

    let http = ScriptedHttp::with(vec![refused(), (200, vec![], sse("text"))]);
    let (adapter, reads) = build(http.clone());
    collect(&adapter, request(None)).await.expect("the resend answers");
    let bodies: Vec<serde_json::Value> = http.seen.lock().unwrap().iter().map(|r| serde_json::from_slice(&r.body).unwrap()).collect();
    assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(bodies.len(), 2);
    assert_eq!(bodies[0]["model"], "gpt-fixture");
    assert_eq!(bodies[1]["model"], "gpt-fixture", "the same id");

    let http = ScriptedHttp::with(vec![refused(), refused()]);
    let (adapter, reads) = build(http.clone());
    assert!(adapter.attempt(request(None)).await.is_err());
    assert_eq!((reads.load(std::sync::atomic::Ordering::SeqCst), http.seen.lock().unwrap().len()), (1, 2), "once, never more");
}

#[tokio::test]
async fn the_turn_state_token_replays_within_its_turn_only() {
    let issued = vec![("x-codex-turn-state".to_owned(), "tok-1".to_owned())];
    let http = ScriptedHttp::with(vec![(200, issued, sse("text")), (200, vec![], sse("text")), (200, vec![], sse("text"))]);
    let adapter = adapter(TransportKind::Http1, http.clone(), ScriptedDial::with(vec![]), Credentials::new("t", None));
    collect(&adapter, request(Some("turn-1"))).await.unwrap();
    collect(&adapter, request(Some("turn-1"))).await.unwrap();
    collect(&adapter, request(Some("turn-2"))).await.unwrap();
    let seen = http.seen.lock().unwrap();
    assert_eq!(header(&seen[0].headers, "x-codex-turn-state"), None);
    assert_eq!(header(&seen[1].headers, "x-codex-turn-state"), Some("tok-1"));
    assert_eq!(header(&seen[2].headers, "x-codex-turn-state"), None, "a new turn starts clean");
}

/// Node raises `requesting` before each HTTP/SSE request and names the attempt (`openai-http-sse-request.mjs:133`).
#[tokio::test]
async fn an_http_attempt_raises_requesting_and_names_its_attempt() {
    let http = ScriptedHttp::with(vec![(200, vec![], sse("text")), (200, vec![], sse("text"))]);
    let adapter = adapter(TransportKind::Http1, http, ScriptedDial::with(vec![]), Credentials::new("tok", None));
    let sent = request(None);
    collect(&adapter, sent.clone()).await.unwrap();
    collect(&adapter, sent.clone()).await.unwrap();
    let first = serde_json::json!({ "attempt": 1, "maxAttempts": 5, "retry": false });
    let second = serde_json::json!({ "attempt": 2, "maxAttempts": 5, "retry": true });
    assert_eq!(sent.options.send_identity.take_stages(), vec![("requesting", Some(first)), ("requesting", Some(second))]);
}

// WebSocket

fn frame(json: &str) -> Message {
    Message::text(json.to_owned())
}

#[tokio::test]
async fn ws_attempt_sends_one_create_frame_and_streams_frames() {
    let dial = ScriptedDial::with(vec![Dialed::Socket(vec![
        frame(r#"{"type":"response.created","response":{"id":"resp_1","model":"m"}}"#),
        frame(r#"{"type":"response.output_item.added","output_index":0,"item":{"type":"message","id":"msg_1","role":"assistant","content":[]}}"#),
        frame(r#"{"type":"response.output_text.delta","output_index":0,"item_id":"msg_1","delta":"hello"}"#),
        frame(
            r#"{"type":"response.completed","response":{"id":"resp_1","model":"m","status":"completed","usage":{"input_tokens":1,"output_tokens":1},"output":[{"type":"message","id":"msg_1","role":"assistant","content":[{"type":"output_text","text":"hello"}]}]}}"#,
        ),
    ])]);
    let adapter = adapter(TransportKind::WebSocket, ScriptedHttp::with(vec![]), dial.clone(), Credentials::new("tok", None));
    let events = collect(&adapter, request(None)).await.unwrap();
    assert_eq!(text_of(&events), "hello");
    let sent = dial.sent.lock().unwrap();
    assert_eq!(sent.len(), 1);
    let Message::Text(body) = &sent[0] else { panic!("text frame") };
    assert!(body.as_str().starts_with(r#"{"type":"response.create","model":"gpt-fixture""#));
    let handshake = dial.requests.lock().unwrap();
    assert_eq!(header(&handshake[0], "authorization"), Some("Bearer tok"));
    assert_eq!(header(&handshake[0], "chatgpt-account-id"), Some("acct"));
}

#[tokio::test]
async fn a_rejected_upgrade_reloads_the_credential_like_a_401_response() {
    let dial = ScriptedDial::with(vec![
        Dialed::Rejected(401),
        Dialed::Socket(vec![frame(r#"{"type":"response.completed","response":{"id":"r","model":"m","status":"completed","output":[]}}"#)]),
    ]);
    let adapter = adapter(TransportKind::WebSocket, ScriptedHttp::with(vec![]), dial.clone(), Credentials::new("old", Some("new")));
    collect(&adapter, request(None)).await.unwrap();
    let handshake = dial.requests.lock().unwrap();
    assert_eq!(header(&handshake[0], "authorization"), Some("Bearer old"));
    assert_eq!(header(&handshake[1], "authorization"), Some("Bearer new"));
}

fn key_adapter(transport: TransportKind, http: Arc<ScriptedHttp>, dial: Arc<ScriptedDial>, credentials: Arc<Credentials>) -> OpenAiAdapter {
    key_adapter_in(Arc::new(SessionContext::new()), transport, http, dial, credentials)
}

fn key_adapter_in(
    context: Arc<SessionContext>,
    transport: TransportKind,
    http: Arc<dyn HttpSend>,
    dial: Arc<ScriptedDial>,
    credentials: Arc<dyn CredentialSource>,
) -> OpenAiAdapter {
    let config = OpenAiConfig::api_key(true, Arc::new(Facts), context.clone());
    OpenAiAdapter::new(
        ProviderId::from("openai"),
        OpenAiCodec::new(config, transport),
        AdapterLinks { http, dial, compress_lane: mixdog_rt::testing::tokens().cpu_bulk, credentials, context, listing: ListingLookup::new() },
    )
}

// the error cases of a turn, on both routes and both transports

const BAD_INPUT: &str = r#"{"error":{"message":"Invalid 'input': expected a string.","type":"invalid_request_error","param":"input","code":null}}"#;
const INVALID_KEY: &str = r#"{"error":{"message":"Incorrect API key provided.","type":"invalid_request_error","code":"invalid_api_key"}}"#;

/// A 400 says what the server said and is never resent, on the API-key route and the subscription route alike.
#[tokio::test]
async fn an_http_400_surfaces_the_servers_words_with_its_status_and_is_not_resent() {
    for oauth in [false, true] {
        let http = ScriptedHttp::with(vec![(400, vec![], vec![Bytes::from_static(BAD_INPUT.as_bytes())])]);
        let adapter = if oauth {
            adapter(TransportKind::Http1, http.clone(), ScriptedDial::with(vec![]), Credentials::new("old", Some("new")))
        } else {
            key_adapter(TransportKind::Http1, http.clone(), ScriptedDial::with(vec![]), Credentials::new("fixture-key", None))
        };
        let err = adapter.attempt(request(None)).await.err().expect("the request is refused");
        assert_eq!(err.status, Some(400), "oauth: {oauth}");
        assert!(err.message.contains("Invalid 'input': expected a string."), "oauth: {oauth}: {}", err.message);
        assert!(!err.reauth_required, "oauth: {oauth}");
        assert_eq!(http.seen.lock().unwrap().len(), 1, "oauth: {oauth}: a refusal of the request is not replayed");
    }
}

/// On the subscription route the 401 asks the account for a renewed credential and sends once more with it.
#[tokio::test]
async fn an_oauth_http_401_ends_the_turn_when_the_renewed_credential_is_refused_too() {
    let refused = || (401, vec![], vec![Bytes::from_static(INVALID_KEY.as_bytes())]);
    let http = ScriptedHttp::with(vec![refused(), refused()]);
    let credentials = Credentials::new("old", Some("new"));
    let adapter = adapter(TransportKind::Http1, http.clone(), ScriptedDial::with(vec![]), credentials.clone());
    let err = adapter.attempt(request(None)).await.err().expect("rejected twice");
    assert_eq!((err.status, err.reauth_required), (Some(401), true));
    assert_eq!(err.kind, ErrorKind::Auth);
    let seen = http.seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!((header(&seen[0].headers, "authorization"), header(&seen[1].headers, "authorization")), (Some("Bearer old"), Some("Bearer new")));
    assert_eq!(*credentials.asked.lock().unwrap(), 1);
}

// the recorded error cases, replayed whole (providers-intercepted)
