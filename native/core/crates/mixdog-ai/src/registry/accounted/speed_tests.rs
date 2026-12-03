//! Dispatched service tiers reach the existing catalog calculator and stay with each billed attempt; only premium
//! tiers enter the speed statistics. The inline price table is a fixture, not a provider price policy.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use mixdog_core_api::domain::keepalive::KeepaliveSchedule;
use mixdog_core_api::domain::keepalive::TransportKind;
use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::ErrorResponse;
use mixdog_core_api::domain::provider::ModelRequest;
use mixdog_core_api::domain::provider::ModelStream;
use mixdog_core_api::domain::provider::ProviderAdapter;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::RequestOptions;
use mixdog_core_api::domain::provider::SendEnd;
use mixdog_core_api::domain::provider::StreamEvent;
use mixdog_core_api::domain::provider::Usage;
use mixdog_core_api::domain::provider::WireCodec;
use mixdog_core_api::domain::provider::WireDecoder;
use mixdog_core_api::domain::provider::WireRequest;
use mixdog_core_api::domain::retry::RetryPolicy;
use mixdog_protocol::ProviderId;
use serde_json::{Value, json};

use super::AccountedAdapter;
use super::AccountingDeps;
use crate::catalog::{CatalogPricing, CatalogService, CatalogSnapshot, LITELLM_CACHE_FILE, ModelsDevSource};
use crate::oauth::CredentialIo;
use crate::registry::accounting::UsageRow;
use crate::registry::accounting::UsageSink;
use crate::transport::{Exchange, HttpResponse, HttpSend};

#[derive(Default)]
struct Ledger(Mutex<Vec<UsageRow>>);

#[async_trait]
impl UsageSink for Ledger {
    async fn record_queued(&self, row: UsageRow) -> Result<(), String> {
        self.0.lock().unwrap().push(row);
        Ok(())
    }
}

struct NoCodec;

impl WireCodec for NoCodec {
    fn transport(&self) -> TransportKind {
        TransportKind::Http1
    }
    fn encode(&self, _: &ModelRequest) -> Result<WireRequest, ProviderError> {
        unreachable!()
    }
    fn decoder(&self, _: &ModelRequest) -> Box<dyn WireDecoder> {
        unreachable!()
    }
    fn classify(&self, _: &ErrorResponse) -> ProviderError {
        unreachable!()
    }
}

enum Step {
    Event(Result<StreamEvent, ProviderError>),
    /// A provider-local replay hands off the old bill before dispatching its replacement.
    Replay(Usage, &'static str),
}

type Script = Vec<Step>;

struct Events {
    steps: VecDeque<Step>,
    sent: mixdog_core_api::domain::provider::SendIdentity,
}

#[async_trait]
impl ModelStream for Events {
    async fn next(&mut self) -> Option<Result<StreamEvent, ProviderError>> {
        loop {
            match self.steps.pop_front()? {
                Step::Event(event) => return Some(event),
                Step::Replay(usage, tier) => {
                    let mut error = ProviderError::new(ErrorKind::Overloaded, DeliveryState::Accepted);
                    error.partial_usage = Some(Box::new(usage));
                    assert!(super::handoff_abandoned_usage(&mut error, &self.sent));
                    self.sent.note_dispatched_service_tier(tier);
                }
            }
        }
    }
    fn delivery(&self) -> DeliveryState {
        DeliveryState::Accepted
    }
    fn on_wire_left(&mut self, _left: Arc<dyn Fn() + Send + Sync>) {}
}

/// An adapter whose attempts dispatch what the plan says, the way a real one hands its request to the transport: the
/// tier is noted on the send's identity at that moment, and an attempt planned with none fails before anything is sent.
struct Provider {
    id: ProviderId,
    policy: RetryPolicy,
    keepalive: KeepaliveSchedule,
    plan: Mutex<VecDeque<(&'static str, Script)>>,
}

#[async_trait]
impl ProviderAdapter for Provider {
    fn release_send(&self, _group: &str) {}
    fn id(&self) -> &ProviderId {
        &self.id
    }
    fn codec(&self) -> &dyn WireCodec {
        &NoCodec
    }
    fn retry_policy(&self) -> &RetryPolicy {
        &self.policy
    }
    fn keepalive(&self) -> &KeepaliveSchedule {
        &self.keepalive
    }
    async fn attempt(&self, request: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
        let (tier, script) = self.plan.lock().unwrap().pop_front().unwrap();
        if !tier.is_empty() {
            request.options.send_identity.note_dispatched_service_tier(tier);
        }
        Ok(Box::new(Events { steps: script.into(), sent: request.options.send_identity.clone() }))
    }
}

fn usage(input: u64, output: u64) -> Usage {
    Usage { input_tokens: input, output_tokens: output, ..Usage::default() }
}

fn billed_failure(input: u64, output: u64) -> Script {
    let mut error = ProviderError::new(ErrorKind::Overloaded, DeliveryState::Accepted);
    error.partial_usage = Some(Box::new(usage(input, output)));
    vec![Step::Event(Err(error))]
}

fn unbilled_failure() -> Script {
    vec![Step::Event(Err(ProviderError::new(ErrorKind::Auth, DeliveryState::NotSent)))]
}

fn completed(input: u64, output: u64) -> Script {
    vec![
        Step::Event(Ok(StreamEvent::Usage(usage(input, output)))),
        Step::Event(Ok(StreamEvent::Completed { stop: None, pricing_model: None, request_ms: None })),
    ]
}

struct Offline;

#[async_trait]
impl HttpSend for Offline {
    async fn send(&self, _: WireRequest, _: Exchange) -> Result<HttpResponse, ProviderError> {
        panic!("the fixture catalog is already on disk")
    }
}

async fn adapter(provider: &str, plan: Vec<(&'static str, Script)>) -> (Arc<dyn ProviderAdapter>, Arc<Ledger>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    // Input/output USD per million: Standard 2/10, Priority 4/20, Ultrafast 6/30, Flex 1/5.
    let tiered = json!({
        "input_cost_per_token": 0.000002, "output_cost_per_token": 0.000010,
        "input_cost_per_token_priority": 0.000004, "output_cost_per_token_priority": 0.000020,
        "input_cost_per_token_ultrafast": 0.000006, "output_cost_per_token_ultrafast": 0.000030,
        "input_cost_per_token_flex": 0.000001, "output_cost_per_token_flex": 0.000005
    });
    let table = json!({
        "openai/gpt-x": tiered,
        "vertex_ai/gemini-tier-test": tiered,
        "anthropic/claude-opus-4-8": { "input_cost_per_token": 0.000002, "output_cost_per_token": 0.000010 },
        "openai/gpt-base-only": { "input_cost_per_token": 0.000002, "output_cost_per_token": 0.000010 }
    });
    let tokens = mixdog_rt::testing::tokens();
    let io = CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
    let path = dir.path().join(LITELLM_CACHE_FILE);
    io.write_job(move |lane| {
        mixdog_statefile::write_file(lane, &path, json!({ "fetchedAt": 1, "data": table }).to_string().as_bytes(), &Default::default())
            .map(drop)
            .map_err(std::io::Error::other)
    })
    .await
    .unwrap();
    let metadata = ModelsDevSource::new(Arc::new(Offline), dir.path().to_owned(), io);
    let litellm = ModelsDevSource::litellm(Arc::new(Offline), dir.path().to_owned(), io);
    let catalog = CatalogService::cold_start(CatalogSnapshot::default(), Vec::new(), metadata).await.with_litellm(litellm).await;
    let ledger = Arc::new(Ledger::default());
    let sink: Arc<dyn UsageSink> = ledger.clone();
    let deps = AccountingDeps::new(Arc::new(CatalogPricing(Arc::new(catalog))), Arc::new(move || Some(sink.clone())));
    let inner =
        Provider { id: ProviderId::from(provider), policy: RetryPolicy::codex_default(), keepalive: KeepaliveSchedule::SPEC, plan: Mutex::new(plan.into()) };
    (AccountedAdapter::wrap(Arc::new(inner), provider, Arc::new(deps)), ledger, dir)
}

/// One request of the send group `g`: the attempts of a send share its identity, as the loop's retries do.
fn request(model: &str, identity: &mixdog_core_api::domain::provider::SendIdentity) -> Arc<ModelRequest> {
    Arc::new(ModelRequest {
        model: model.into(),
        messages: Vec::new(),
        tools: Vec::new(),
        options: RequestOptions {
            session_id: Some("session-1".into()),
            request_kind: Some("lead".into()),
            send_group: Some("g".into()),
            send_identity: identity.clone(),
            ..RequestOptions::default()
        },
    })
}

fn rates(row: &UsageRow) -> Value {
    serde_json::from_str(row.rates.as_deref().unwrap()).unwrap()
}

fn assert_price(row: &UsageRow, cost: Option<f64>, tier: Option<&str>, speed: Option<&str>) {
    assert_eq!(row.cost_usd, cost, "{}: {:?}", row.provider, rates(row));
    assert_eq!(rates(row)["requestServiceTier"], json!(tier));
    assert_eq!(rates(row)["sentSpeedTier"], json!(speed));
}

/// A retry that goes out at another tier does not relabel the attempt it replaced: each billed attempt keeps the tier of
/// its own request, and an attempt that failed before it dispatched anything has none.
#[tokio::test]
async fn each_attempt_keeps_the_tier_of_its_own_dispatched_request() {
    let (adapter, ledger, _dir) =
        adapter("openai", vec![("priority", billed_failure(10, 1)), ("", unbilled_failure()), ("ultrafast", completed(100, 20))]).await;
    let identity = mixdog_core_api::domain::provider::SendIdentity::default();
    for _ in 0..2 {
        let mut stream = adapter.attempt(request("gpt-x", &identity)).await.unwrap();
        assert!(matches!(stream.next().await, Some(Err(_))));
    }
    let mut stream = adapter.attempt(request("gpt-x", &identity)).await.unwrap();
    while stream.next().await.is_some() {}
    let rows = ledger.0.lock().unwrap().clone();
    assert_eq!(rows.len(), 2, "the billed first attempt and the send's own row");
    assert_eq!((rows[0].input, rows[1].input), (10.0, 100.0));
    assert_price(&rows[0], Some(0.000060), Some("priority"), Some("priority"));
    assert_price(&rows[1], Some(0.001200), Some("ultrafast"), Some("ultrafast"));
}

/// An attempt that dispatched nothing is not marked premium by the attempt before it: the shared identity is cleared as
/// each attempt begins.
#[tokio::test]
async fn an_attempt_that_dispatches_nothing_does_not_inherit_the_previous_tier() {
    let (adapter, ledger, _dir) = adapter("openai", vec![("priority", billed_failure(10, 1)), ("", completed(100, 20))]).await;
    let identity = mixdog_core_api::domain::provider::SendIdentity::default();
    let mut stream = adapter.attempt(request("gpt-x", &identity)).await.unwrap();
    assert!(matches!(stream.next().await, Some(Err(_))));
    let mut stream = adapter.attempt(request("gpt-x", &identity)).await.unwrap();
    while stream.next().await.is_some() {}
    let rows = ledger.0.lock().unwrap().clone();
    assert_eq!(rows.len(), 2);
    assert_price(&rows[0], Some(0.000060), Some("priority"), Some("priority"));
    assert_price(&rows[1], Some(0.000400), None, None);
}

/// The same measured tokens use the catalog's dispatched tier, including Flex without a response tier. A reported
/// default tier retains the existing API downgrade rule, while a subscription keeps the requested premium value.
#[tokio::test]
async fn the_dispatched_tier_reaches_the_catalog_price() {
    for (provider, model, tier, reported, cost, speed) in [
        ("openai", "gpt-x", "priority", None, 0.000800, Some("priority")),
        ("openai", "gpt-x", "ultrafast", None, 0.001200, Some("ultrafast")),
        ("anthropic", "claude-opus-4-8", "fast", None, 0.000800, Some("fast")),
        ("vertex-ai", "gemini-tier-test", "priority", None, 0.000800, Some("priority")),
        ("vertex-ai", "gemini-tier-test", "flex", None, 0.000200, None),
        ("openai", "gpt-x", "priority", Some("default"), 0.000400, Some("priority")),
        ("openai", "gpt-x", "flex", Some("default"), 0.000400, None),
        ("openai-oauth", "gpt-x", "priority", Some("default"), 0.000800, Some("priority")),
    ] {
        let mut script = completed(100, 20);
        if let Step::Event(Ok(StreamEvent::Usage(usage))) = &mut script[0] {
            usage.raw = reported.map(|tier| json!({ "service_tier": tier }));
        }
        let (adapter, ledger, _dir) = adapter(provider, vec![(tier, script)]).await;
        let mut stream = adapter.attempt(request(model, &Default::default())).await.unwrap();
        while let Some(event) = stream.next().await {
            event.unwrap();
        }
        let rows = ledger.0.lock().unwrap();
        assert_eq!(rows.len(), 1);
        assert_price(&rows[0], Some(cost), Some(tier), speed);
        assert_eq!(rates(&rows[0])["serviceTier"], json!(reported));
    }
}

#[tokio::test]
async fn a_missing_premium_table_does_not_fall_back_to_standard_prices() {
    let (adapter, ledger, _dir) = adapter("openai", vec![("priority", completed(100, 20))]).await;
    let mut stream = adapter.attempt(request("gpt-base-only", &Default::default())).await.unwrap();
    while let Some(event) = stream.next().await {
        event.unwrap();
    }
    let rows = ledger.0.lock().unwrap();
    assert_price(&rows[0], None, Some("priority"), Some("priority"));
    assert_eq!(rows[0].cost_source, "unpriced");
    assert_eq!(rates(&rows[0])["unpricedReason"], "missing-rate");
}

#[tokio::test]
async fn a_provider_local_replay_keeps_the_abandoned_requests_price() {
    let mut script = vec![Step::Replay(usage(10, 1), "flex")];
    script.extend(completed(100, 20));
    let (adapter, ledger, _dir) = adapter("openai", vec![("priority", script)]).await;
    let mut stream = adapter.attempt(request("gpt-x", &Default::default())).await.unwrap();
    while let Some(event) = stream.next().await {
        event.unwrap();
    }
    let rows = ledger.0.lock().unwrap();
    assert_eq!(rows.len(), 2);
    assert_price(&rows[0], Some(0.000060), Some("priority"), Some("priority"));
    assert_price(&rows[1], Some(0.000200), Some("flex"), None);
}

/// A send ended after its last attempt failed books the failure under that attempt's own tier.
#[tokio::test]
async fn a_surfaced_failure_is_grouped_under_its_own_attempt() {
    let (adapter, ledger, _dir) = adapter("openai", vec![("priority", billed_failure(40, 3))]).await;
    let identity = mixdog_core_api::domain::provider::SendIdentity::default();
    let mut stream = adapter.attempt(request("gpt-x", &identity)).await.unwrap();
    assert!(matches!(stream.next().await, Some(Err(_))));
    adapter.settle_send("g", SendEnd::Surfaced).await;
    let rows = ledger.0.lock().unwrap().clone();
    assert_eq!((rows.len(), rows[0].input, rows[0].status.as_str()), (1, 40.0, "failed"));
    assert_price(&rows[0], Some(0.000220), Some("priority"), Some("priority"));
}

#[tokio::test]
async fn cancellation_prices_only_the_usage_observed_at_the_dispatched_tier() {
    let (adapter, ledger, _dir) = adapter("openai", vec![("ultrafast", completed(40, 3))]).await;
    let mut stream = adapter.attempt(request("gpt-x", &Default::default())).await.unwrap();
    assert!(matches!(stream.next().await, Some(Ok(StreamEvent::Usage(_)))));
    drop(stream);
    adapter.settle_send("g", SendEnd::Cancelled).await;
    let rows = ledger.0.lock().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status, "cancelled");
    assert_price(&rows[0], Some(0.000330), Some("ultrafast"), Some("ultrafast"));
}
