use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use bytes::Bytes;
use mixdog_core_api::domain::provider::{
    Content, DeliveryState, ErrorKind, Exposure, Message, ModelRequest, ModelStream, ProviderAdapter, ProviderError, RequestOptions, Role, StreamEvent,
    TransportFault, WireCodec, WireRequest,
};
use serde_json::{Value, json};

use super::auth::{Authorization, RequestAuth};
use super::codec::{GEMINI_ORIGIN, GoogleCodec};
use super::serving::VertexPlace;
use super::traits::{CatalogGoogleTraits, ModelTraits};
use crate::transport::{BodyStream, Exchange, HttpResponse, HttpSend};

fn traits() -> Arc<dyn ModelTraits> {
    Arc::new(CatalogGoogleTraits(Vec::new()))
}

fn request() -> ModelRequest {
    ModelRequest {
        model: "gemini-3.6-flash".into(),
        messages: vec![Message::new(Role::User, Content::Text("hello".into()))],
        tools: vec![],
        options: RequestOptions::default(),
    }
}

#[derive(Default)]
struct Script {
    sent: Mutex<Vec<WireRequest>>,
    replies: Mutex<VecDeque<(u16, Chunks)>>,
}

impl Script {
    fn answer(&self, status: u16, chunks: impl IntoIterator<Item = Result<Bytes, TransportFault>>) {
        self.replies.lock().unwrap().push_back((status, Chunks(chunks.into_iter().collect())));
    }
}

struct Chunks(VecDeque<Result<Bytes, TransportFault>>);

#[async_trait]
impl BodyStream for Chunks {
    async fn next(&mut self) -> Option<Result<Bytes, TransportFault>> {
        self.0.pop_front()
    }
}

#[async_trait]
impl HttpSend for Script {
    async fn send(&self, wire: WireRequest, _: Exchange) -> Result<HttpResponse, ProviderError> {
        self.sent.lock().unwrap().push(wire);
        let (status, chunks) = self.replies.lock().unwrap().pop_front().expect("unexpected send");
        Ok(HttpResponse { status, headers: vec![], body: Box::new(chunks) })
    }
}

struct Bound;

#[async_trait]
impl RequestAuth for Bound {
    async fn authorize(&self) -> Result<Authorization, ProviderError> {
        Ok(Authorization { headers: vec![("Authorization".into(), "Bearer fixture".into())], identity: "account".into() })
    }

    async fn rejected(&self, _: &Authorization) -> bool {
        false
    }
}

async fn failure(stream: &mut dyn ModelStream) -> ProviderError {
    while let Some(event) = stream.next().await {
        match event {
            Err(error) => return error,
            Ok(StreamEvent::Completed { .. }) => panic!("expected a failed turn"),
            Ok(_) => {}
        }
    }
    panic!("stream closed without a failure");
}

#[tokio::test]
async fn eligible_vertex_gemini_unary_recovery_keeps_the_selected_location_and_account() {
    let http = Arc::new(Script::default());
    http.answer(404, []);
    http.answer(200, [Ok(Bytes::from_static(b"data: {\"candidates\":[{}]}\n\n"))]);
    http.answer(200, [Ok(Bytes::from_static(b"{\n\"candidates\":[{\"finishReason\":\"STOP\",\"content\":{\"parts\":[{\"text\":\"recovered\"}]}}]\n}"))]);
    let mut request = request();
    request.options.send_group = Some("send".into());
    request.options.model_parameters = Some(json!({"serviceTier": "priority"}));
    // Priority is served in `us`, rather than a single region. Let it fall back from `us` to global.
    let adapter =
        super::vertex(VertexPlace::project("project", None, Some("us")), Arc::new(Bound), "account".into(), http.clone(), traits(), Arc::new(|_| None));
    let request = Arc::new(request);
    let err = failure(adapter.attempt(request.clone()).await.unwrap().as_mut()).await;
    assert!(adapter.recovers_spent(&request, &err));
    for exposure in [Exposure { tool_dispatched: true, ..Exposure::default() }, Exposure { tool_input_cut: true, ..Exposure::default() }] {
        let mut unsafe_failure = err.clone();
        unsafe_failure.exposure = exposure;
        assert!(!adapter.recovers_spent(&request, &unsafe_failure));
    }
    let mut long_wait = err.clone();
    long_wait.retry_after = Some(std::time::Duration::from_secs(301));
    assert!(!adapter.recovers_spent(&request, &long_wait));
    assert!(!adapter.recovers_spent(&ModelRequest { model: "anthropic/claude-sonnet-4".into(), ..(*request).clone() }, &err));
    assert!(!adapter.recovers_spent(&ModelRequest { model: "openai/gpt-oss-120b-maas".into(), ..(*request).clone() }, &err));
    let mut recovered = adapter.recover_spent(request).await.unwrap();
    let mut text = String::new();
    let mut completed = false;
    while let Some(event) = recovered.next().await {
        match event.unwrap() {
            StreamEvent::TextDelta(delta) => text.push_str(&delta),
            StreamEvent::Completed { .. } => completed = true,
            _ => {}
        }
    }
    assert!(completed);
    assert_eq!(text, "recovered");
    let sent = http.sent.lock().unwrap();
    assert_eq!(sent.len(), 3);
    assert!(sent[0].url.contains("/locations/us/"));
    assert_eq!(sent[2].url, "https://aiplatform.googleapis.com/v1/projects/project/locations/global/publishers/google/models/gemini-3.6-flash:generateContent");
    assert_eq!(sent[2].headers, sent[1].headers);
    assert_eq!(sent[2].body, sent[1].body);
}

#[tokio::test]
async fn vertex_terminal_failures_carry_reported_usage_without_completing_the_turn() {
    let http = Arc::new(Script::default());
    let usage = Bytes::from_static(
        b"data: {\"usageMetadata\":{\"promptTokenCount\":20,\"cachedContentTokenCount\":5,\"candidatesTokenCount\":8,\"thoughtsTokenCount\":3}}\n\n",
    );
    for end in [Ok(Bytes::from_static(b"data: {\"candidates\":[{\"finishReason\":\"SAFETY\"}]}\n\n")), Err(TransportFault::TruncatedStream)] {
        http.answer(200, [Ok(usage.clone()), end]);
    }
    let adapter = super::vertex_express_at("fixture", None, http, traits());
    let request = Arc::new(request());
    for kind in [Some(ErrorKind::Policy), None] {
        let err = failure(adapter.attempt(request.clone()).await.unwrap().as_mut()).await;
        if let Some(kind) = kind {
            assert_eq!(err.kind, kind);
            assert!(!adapter.recovers_spent(&request, &err));
        } else {
            assert_eq!(err.transport, Some(TransportFault::TruncatedStream));
        }
        assert_eq!(err.partial_model.as_deref(), Some("gemini-3.6-flash"));
        let usage = err.partial_usage.clone().expect("reported tokens belong to the failed attempt");
        assert_eq!((usage.input_tokens, usage.cache_read_tokens, usage.output_tokens, usage.reasoning_tokens), (15, 5, 11, Some(3)));
    }
}

/// Counts the refreshes a refused credential asks for.
#[derive(Default)]
struct Refreshing(std::sync::atomic::AtomicUsize);

#[async_trait]
impl RequestAuth for Refreshing {
    async fn authorize(&self) -> Result<Authorization, ProviderError> {
        Ok(Authorization { headers: vec![("Authorization".into(), "Bearer fixture".into())], identity: String::new() })
    }

    async fn rejected(&self, _: &Authorization) -> bool {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0
    }
}

#[tokio::test]
async fn a_401_that_asks_for_a_policy_refreshes_nothing_and_an_expired_token_does() {
    let body = |reason: &str| {
        Bytes::from(
            json!({"error": {"code": 401, "message": "Policy required", "status": "UNAUTHENTICATED",
            "details": [{"@type": "type.googleapis.com/google.rpc.ErrorInfo", "reason": reason}]}})
            .to_string(),
        )
    };
    for (reason, kind, refreshes, sends) in [("AI_POLICY_REQUIRED", ErrorKind::Policy, 0, 1), ("ACCESS_TOKEN_EXPIRED", ErrorKind::Auth, 1, 2)] {
        let http = Arc::new(Script::default());
        for _ in 0..sends {
            http.answer(401, [Ok(body(reason))]);
        }
        let auth = Arc::new(Refreshing::default());
        let codec = GoogleCodec::antigravity("https://gateway.invalid", "project", "1.0.0", traits());
        let adapter = super::adapter::GoogleAdapter::new(codec, super::policy::antigravity(), http.clone(), auth.clone(), String::new());
        let error = adapter.attempt(Arc::new(request())).await.err().expect("a refusal");
        assert_eq!(error.kind, kind, "{error:?}");
        assert_eq!((auth.0.load(std::sync::atomic::Ordering::SeqCst), http.sent.lock().unwrap().len()), (refreshes, sends), "{reason}");
    }
}

fn usage_frame(metadata: Value) -> Bytes {
    Bytes::from(format!("data: {}\n\n", json!({"usageMetadata": metadata})))
}

#[test]
fn sparse_usage_folds_by_token_family_and_new_zero_wins_across_aliases() {
    let api = GoogleCodec::gemini(GEMINI_ORIGIN, traits());
    let vertex = GoogleCodec::vertex(VertexPlace::express(), traits());
    let antigravity = GoogleCodec::antigravity("https://gateway.invalid", "project", "1.0.0", traits());
    let request = request();
    for (codec, envelope, expected_input) in [(&api, false, 22), (&vertex, false, 22), (&antigravity, true, 22)] {
        let mut decoder = codec.decoder(&request);
        let frame = |chunk: Value| {
            let data = if envelope { json!({"response": chunk}) } else { chunk };
            format!("data: {data}\n\n")
        };
        for chunk in [
            json!({"usageMetadata": {"promptTokenCount": 20, "toolUsePromptTokenCount": 2, "cachedContentTokenCount": 5, "thoughtsTokenCount": 3}}),
            json!({"usageMetadata": {"candidatesTokenCount": 8, "cachedContentTokenCount": null}}),
        ] {
            assert!(decoder.feed(frame(chunk).as_bytes()).unwrap().iter().all(|event| !matches!(event, StreamEvent::Usage(_))));
        }
        let interim = decoder
            .feed(
                frame(json!({"usageMetadata": {"cached_content_token_count": 0, "thoughts_token_count": 0},
            "candidates": [{"finishReason": "STOP", "content": {"parts": [{"text": "done"}]}}]}))
                .as_bytes(),
            )
            .unwrap();
        assert!(interim.iter().all(|event| !matches!(event, StreamEvent::Usage(_))));
        let done = decoder.finish().unwrap();
        let usages = done
            .iter()
            .filter_map(|event| match event {
                StreamEvent::Usage(usage) => Some(usage),
                _ => None,
            })
            .collect::<Vec<_>>();
        let [usage] = usages.as_slice() else {
            panic!("one terminal usage event");
        };
        assert_eq!((usage.input_tokens, usage.cache_read_tokens, usage.output_tokens, usage.reasoning_tokens), (expected_input, 0, 8, Some(0)));
    }
}

struct RowSink(tokio::sync::mpsc::UnboundedSender<crate::registry::accounting::UsageRow>);

#[async_trait]
impl crate::registry::accounting::UsageSink for RowSink {
    async fn record_queued(&self, row: crate::registry::accounting::UsageRow) -> Result<(), String> {
        self.0.send(row).map_err(|error| error.to_string())
    }
}

struct TokenPricing;

impl crate::registry::accounting::UsagePricing for TokenPricing {
    fn price_usage(&self, args: &crate::catalog::UsageArgs) -> crate::catalog::PricedUsage {
        crate::catalog::PricedUsage { input: args.input_tokens, cost_usd: Some(0.0), rates: Default::default() }
    }
}

#[tokio::test]
async fn dropping_a_vertex_stream_accounts_sparse_observed_usage_once_without_a_terminal_event() {
    use crate::registry::accounted::{AccountedAdapter, AccountingDeps};
    use crate::registry::accounting::UsageSink;

    for cancel in [true, false] {
        let http = Arc::new(Script::default());
        http.answer(
            200,
            [
                Ok(usage_frame(json!({"promptTokenCount": 20, "cachedContentTokenCount": 5, "thoughtsTokenCount": 3}))),
                Ok(usage_frame(json!({"candidatesTokenCount": 8}))),
                Ok(Bytes::from_static(b"data: {\"candidates\":[{\"finishReason\":\"STOP\",\"content\":{\"parts\":[{\"text\":\"done\"}]}}]}\n\n")),
            ],
        );
        let (tx, mut rows) = tokio::sync::mpsc::unbounded_channel();
        let sink: Arc<dyn UsageSink> = Arc::new(RowSink(tx));
        let deps = AccountingDeps::new(Arc::new(TokenPricing), Arc::new(move || Some(sink.clone())));
        let adapter = AccountedAdapter::wrap(Arc::new(super::vertex_express_at("fixture", None, http, traits())), "vertex-ai", Arc::new(deps));
        let mut request = request();
        request.options.send_group = Some("group".into());
        let mut stream = adapter.attempt(Arc::new(request)).await.unwrap();
        for _ in 0..2 {
            assert!(matches!(stream.next().await, Some(Ok(StreamEvent::ChunkProgress(None)))));
        }
        if !cancel {
            while let Some(event) = stream.next().await {
                if matches!(event.unwrap(), StreamEvent::Completed { .. }) {
                    break;
                }
            }
        }
        drop(stream);
        adapter
            .settle_send(
                "group",
                if cancel { mixdog_core_api::domain::provider::SendEnd::Cancelled } else { mixdog_core_api::domain::provider::SendEnd::Surfaced },
            )
            .await;
        drop(adapter);
        let row = rows.recv().await.expect("one attempt row");
        assert_eq!((row.status.as_str(), row.input, row.cache_read, row.output), (if cancel { "cancelled" } else { "completed" }, 15.0, 5.0, 11.0));
        assert!(rows.recv().await.is_none(), "no second row for the same attempt");
    }
}

#[tokio::test]
async fn unary_prompt_block_and_auth_refusal_are_authoritative() {
    for (status, body, expected) in [
        (200, b"{\"promptFeedback\":{\"blockReason\":\"SAFETY\"},\"usageMetadata\":{\"promptTokenCount\":6}}".as_slice(), ErrorKind::Policy),
        (401, b"{\"error\":{\"status\":\"UNAUTHENTICATED\",\"message\":\"revoked\"}}".as_slice(), ErrorKind::Auth),
    ] {
        let http = Arc::new(Script::default());
        http.answer(status, [Ok(Bytes::from_static(body))]);
        let adapter = super::gemini("fixture", http, traits());
        let Err(err) = adapter.recover_spent(Arc::new(request())).await else {
            panic!("expected a unary refusal");
        };
        assert_eq!(err.kind, expected);
        assert!(err.recovery_terminal, "the caller must keep the unary verdict");
        if expected == ErrorKind::Policy {
            assert_eq!(err.partial_usage.clone().unwrap().input_tokens, 6);
        }
    }
}

#[allow(clippy::disallowed_methods, reason = "test fixture write")]
async fn vertex_tier_catalog() -> (Arc<crate::catalog::CatalogService>, tempfile::TempDir) {
    use crate::catalog::{CatalogService, CatalogSnapshot, LITELLM_CACHE_FILE, ModelsDevSource};
    use crate::oauth::CredentialIo;

    struct Offline;
    #[async_trait]
    impl HttpSend for Offline {
        async fn send(&self, _: WireRequest, _: Exchange) -> Result<HttpResponse, ProviderError> {
            Err(ProviderError::new(ErrorKind::Transient, DeliveryState::NotSent))
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let table = json!({
        "vertex_ai/gemini-3.5-flash": {
            "litellm_provider": "vertex_ai-language-models",
            "input_cost_per_token": 2e-06,
            "output_cost_per_token": 8e-06,
            "input_cost_per_token_priority": 4e-06,
            "output_cost_per_token_priority": 1.6e-05,
            "input_cost_per_token_flex": 1e-06,
            "output_cost_per_token_flex": 4e-06,
            "max_input_tokens": 1000000,
            "mode": "chat"
        }
    });
    std::fs::write(dir.path().join(LITELLM_CACHE_FILE), json!({"fetchedAt": 1, "data": table}).to_string()).unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let io = || CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
    let metadata = ModelsDevSource::new(Arc::new(Offline), dir.path().to_path_buf(), io());
    let litellm = ModelsDevSource::litellm(Arc::new(Offline), dir.path().to_path_buf(), io());
    let service = Arc::new(CatalogService::cold_start(CatalogSnapshot::default(), Vec::new(), metadata).await.with_litellm(litellm).await);
    (service, dir)
}

async fn priced_vertex_turn(
    service: Arc<crate::catalog::CatalogService>,
    requested: &str,
    traffic_type: &str,
) -> (Vec<(String, String)>, crate::registry::accounting::UsageRow, Value) {
    use crate::catalog::CatalogPricing;
    use crate::registry::accounted::{AccountedAdapter, AccountingDeps};
    use crate::registry::accounting::UsageSink;

    let http = Arc::new(Script::default());
    let frame = Bytes::from(format!(
        "data: {}\n\n",
        json!({
            "candidates": [{"finishReason": "STOP", "content": {"parts": [{"text": "ok"}]}}],
            "usageMetadata": {
                "promptTokenCount": 100_000,
                "candidatesTokenCount": 50_000,
                "trafficType": traffic_type
            }
        })
    ));
    http.answer(200, [Ok(frame)]);
    let (tx, mut rows) = tokio::sync::mpsc::unbounded_channel();
    let sink: Arc<dyn UsageSink> = Arc::new(RowSink(tx));
    let deps = AccountingDeps::new(Arc::new(CatalogPricing(service)), Arc::new(move || Some(sink.clone())));
    let adapter = AccountedAdapter::wrap(Arc::new(super::vertex_express_at("fixture", None, http.clone(), traits())), "vertex-ai", Arc::new(deps));
    let mut req = request();
    // Not one of the models whose rates go by the day.
    req.model = "gemini-3.5-flash".into();
    req.options.model_parameters = Some(json!({"serviceTier": requested}));
    let mut stream = adapter.attempt(Arc::new(req)).await.unwrap();
    while let Some(event) = stream.next().await {
        event.unwrap();
    }
    let headers = http.sent.lock().unwrap()[0].headers.clone();
    let row = rows.recv().await.expect("one usage row");
    let rates: Value = serde_json::from_str(row.rates.as_deref().unwrap()).unwrap();
    (headers, row, rates)
}

#[tokio::test]
async fn vertex_served_traffic_type_overrides_dispatched_tier_for_pricing() {
    let (service, _dir) = vertex_tier_catalog().await;

    // 100k input + 50k output => Standard $0.6, Priority $1.2, Flex $0.3.
    let cases = [
        ("priority", "ON_DEMAND", 0.6, "default", Some("priority")),
        ("priority", "ON_DEMAND_PRIORITY", 1.2, "priority", Some("priority")),
        ("flex", "ON_DEMAND_FLEX", 0.3, "flex", None),
        ("flex", "ON_DEMAND", 0.6, "default", None),
    ];
    for (requested, traffic_type, expected_cost, expected_service_tier, expected_speed) in cases {
        let (headers, row, rates) = priced_vertex_turn(Arc::clone(&service), requested, traffic_type).await;
        assert!(
            headers.iter().any(|(name, value)| name.eq_ignore_ascii_case("X-Vertex-AI-LLM-Shared-Request-Type") && value == requested),
            "sent header for {requested}/{traffic_type}: {headers:?}"
        );
        assert_eq!(row.cost_usd, Some(expected_cost), "{requested}/{traffic_type}");
        assert_eq!(rates["requestServiceTier"].as_str(), Some(requested), "{requested}/{traffic_type}");
        assert_eq!(rates["serviceTier"].as_str(), Some(expected_service_tier), "{requested}/{traffic_type}");
        assert_eq!(rates.get("sentSpeedTier").and_then(Value::as_str), expected_speed, "{requested}/{traffic_type}");
    }
}

#[tokio::test]
async fn vertex_flex_served_from_provisioned_throughput_prices_as_standard() {
    let (service, _dir) = vertex_tier_catalog().await;
    let (headers, row, rates) = priced_vertex_turn(service, "flex", "PROVISIONED_THROUGHPUT").await;
    assert!(headers.iter().any(|(name, value)| name.eq_ignore_ascii_case("X-Vertex-AI-LLM-Shared-Request-Type") && value == "flex"));
    assert_eq!(row.cost_usd, Some(0.6), "reported PROVISIONED_THROUGHPUT stops request-tier Flex pricing");
    assert_eq!(rates["requestServiceTier"].as_str(), Some("flex"));
    assert_eq!(rates["serviceTier"].as_str(), Some("provisioned_throughput"));
    assert_eq!(rates.get("sentSpeedTier"), None);
}
