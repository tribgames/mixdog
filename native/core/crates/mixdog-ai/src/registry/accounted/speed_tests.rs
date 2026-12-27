//! Which billing and speed tier each recorded attempt carries, through the accounted adapter and the record writer:
//! each billed attempt's price uses the tier it dispatched, while `sentSpeedTier` keeps only premium speed tiers.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;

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
use serde_json::Value;
use serde_json::json;

use super::AccountedAdapter;
use super::AccountingDeps;
use crate::catalog::CatalogPricing;
use crate::catalog::CatalogService;
use crate::catalog::CatalogSnapshot;
use crate::catalog::LITELLM_CACHE_FILE;
use crate::catalog::MODELS_DEV_CACHE_FILE;
use crate::catalog::ModelsDevSource;
use crate::catalog::PricedUsage;
use crate::catalog::UsageArgs;
use crate::oauth::CredentialIo;
use crate::registry::accounting::UsagePricing;
use crate::registry::accounting::UsageRow;
use crate::registry::accounting::UsageSink;
use crate::transport::Exchange;
use crate::transport::HttpResponse;
use crate::transport::HttpSend;

mod prices;

/// Prices by tokens alone and keeps the pricing tier each call was priced under.
#[derive(Default)]
struct Pricing(Mutex<Vec<Option<String>>>);

impl UsagePricing for Pricing {
    fn price_usage(&self, args: &UsageArgs) -> PricedUsage {
        self.0.lock().unwrap().push(args.request_service_tier.clone());
        PricedUsage { input: args.input_tokens, cost_usd: Some(args.input_tokens + args.output_tokens), rates: Default::default() }
    }
}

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

type Script = Vec<Result<StreamEvent, ProviderError>>;

struct Events(VecDeque<Result<StreamEvent, ProviderError>>);

#[async_trait]
impl ModelStream for Events {
    async fn next(&mut self) -> Option<Result<StreamEvent, ProviderError>> {
        self.0.pop_front()
    }
    fn delivery(&self) -> DeliveryState {
        DeliveryState::Accepted
    }
    fn on_wire_left(&mut self, _left: std::sync::Arc<dyn Fn() + Send + Sync>) {}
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
    async fn attempt(&self, request: std::sync::Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
        let (tier, script) = self.plan.lock().unwrap().pop_front().unwrap();
        if !tier.is_empty() {
            request.options.send_identity.note_dispatched_speed_tier(tier);
        }
        Ok(Box::new(Events(script.into())))
    }
}

fn usage(input: u64, output: u64) -> Usage {
    Usage { input_tokens: input, output_tokens: output, ..Usage::default() }
}

fn billed_failure(input: u64, output: u64) -> Script {
    let mut error = ProviderError::new(ErrorKind::Overloaded, DeliveryState::Accepted);
    error.partial_usage = Some(Box::new(usage(input, output)));
    vec![Err(error)]
}

fn unbilled_failure() -> Script {
    vec![Err(ProviderError::new(ErrorKind::Auth, DeliveryState::NotSent))]
}

fn completed(input: u64, output: u64) -> Script {
    vec![Ok(StreamEvent::Usage(usage(input, output))), Ok(StreamEvent::Completed { stop: None, pricing_model: None, request_ms: None })]
}

fn adapter(plan: Vec<(&'static str, Script)>) -> (std::sync::Arc<dyn ProviderAdapter>, std::sync::Arc<Ledger>, std::sync::Arc<Pricing>) {
    let ledger = std::sync::Arc::new(Ledger::default());
    let sink: std::sync::Arc<dyn UsageSink> = ledger.clone();
    let pricing = std::sync::Arc::new(Pricing::default());
    let deps = AccountingDeps::new(pricing.clone(), std::sync::Arc::new(move || Some(sink.clone())));
    let inner =
        Provider { id: ProviderId::from("openai"), policy: RetryPolicy::codex_default(), keepalive: KeepaliveSchedule::SPEC, plan: Mutex::new(plan.into()) };
    (AccountedAdapter::wrap(std::sync::Arc::new(inner), "openai", std::sync::Arc::new(deps)), ledger, pricing)
}

/// One request of the send group `g`: the attempts of a send share its identity, as the loop's retries do.
fn request(identity: &mixdog_core_api::domain::provider::SendIdentity) -> std::sync::Arc<ModelRequest> {
    std::sync::Arc::new(ModelRequest {
        model: "gpt-x".into(),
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

struct Offline;

#[async_trait]
impl HttpSend for Offline {
    async fn send(&self, _: WireRequest, _: Exchange) -> Result<HttpResponse, ProviderError> {
        Err(ProviderError::new(ErrorKind::Transient, DeliveryState::NotSent))
    }
}

async fn catalog(litellm: Value) -> (Arc<CatalogService>, tempfile::TempDir) {
    catalog_of(litellm, json!({})).await
}

#[allow(clippy::disallowed_methods, reason = "test fixture write")]
async fn catalog_of(litellm: Value, models_dev: Value) -> (Arc<CatalogService>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(LITELLM_CACHE_FILE), json!({"fetchedAt": 1, "data": litellm}).to_string()).unwrap();
    std::fs::write(dir.path().join(MODELS_DEV_CACHE_FILE), json!({"fetchedAt": 1, "data": models_dev}).to_string()).unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let io = || CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
    let metadata = ModelsDevSource::new(Arc::new(Offline), dir.path().to_path_buf(), io());
    let litellm = ModelsDevSource::litellm(Arc::new(Offline), dir.path().to_path_buf(), io());
    let service = CatalogService::cold_start(CatalogSnapshot::default(), Vec::new(), metadata).await.with_litellm(litellm).await;
    (Arc::new(service), dir)
}

fn adapter_with(provider: &str, pricing: Arc<dyn UsagePricing>, plan: Vec<(&'static str, Script)>) -> (Arc<dyn ProviderAdapter>, Arc<Ledger>) {
    let ledger = Arc::new(Ledger::default());
    let sink: Arc<dyn UsageSink> = ledger.clone();
    let deps = AccountingDeps::new(pricing, Arc::new(move || Some(sink.clone())));
    let inner =
        Provider { id: ProviderId::from(provider), policy: RetryPolicy::codex_default(), keepalive: KeepaliveSchedule::SPEC, plan: Mutex::new(plan.into()) };
    (AccountedAdapter::wrap(Arc::new(inner), provider, Arc::new(deps)), ledger)
}

fn request_for(model: &str, identity: &mixdog_core_api::domain::provider::SendIdentity) -> Arc<ModelRequest> {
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

fn completed_usage(usage: Usage) -> Script {
    vec![Ok(StreamEvent::Usage(usage)), Ok(StreamEvent::Completed { stop: None, pricing_model: None, request_ms: None })]
}

fn rates_json(row: &UsageRow) -> Value {
    serde_json::from_str(row.rates.as_deref().unwrap()).unwrap()
}

fn sent_speed(row: &UsageRow) -> Option<String> {
    rates_json(row).get("sentSpeedTier").and_then(Value::as_str).map(str::to_owned)
}

/// A retry that goes out at another tier does not relabel the attempt it replaced: each billed attempt keeps the tier of
/// its own request, and an attempt that failed before it dispatched anything has none.
#[tokio::test]
async fn each_attempt_keeps_the_tier_of_its_own_dispatched_request() {
    let (adapter, ledger, pricing) = adapter(vec![("priority", billed_failure(10, 1)), ("", unbilled_failure()), ("ultrafast", completed(100, 20))]);
    let identity = mixdog_core_api::domain::provider::SendIdentity::default();
    for _ in 0..2 {
        let mut stream = adapter.attempt(request(&identity)).await.unwrap();
        assert!(matches!(stream.next().await, Some(Err(_))));
    }
    let mut stream = adapter.attempt(request(&identity)).await.unwrap();
    while stream.next().await.is_some() {}
    let rows = ledger.0.lock().unwrap().clone();
    assert_eq!(rows.len(), 2, "the billed first attempt and the send's own row");
    assert_eq!((rows[0].input, sent_speed(&rows[0])), (10.0, Some("priority".into())));
    assert_eq!((rows[1].input, sent_speed(&rows[1])), (100.0, Some("ultrafast".into())));
    assert_eq!(*pricing.0.lock().unwrap(), vec![Some("priority".into()), Some("ultrafast".into())]);
}

/// An attempt that dispatched nothing is not marked premium by the attempt before it: the shared identity is cleared as
/// each attempt begins.
#[tokio::test]
async fn an_attempt_that_dispatches_nothing_does_not_inherit_the_previous_tier() {
    let (adapter, ledger, pricing) = adapter(vec![("priority", billed_failure(10, 1)), ("", completed(100, 20))]);
    let identity = mixdog_core_api::domain::provider::SendIdentity::default();
    let mut stream = adapter.attempt(request(&identity)).await.unwrap();
    assert!(matches!(stream.next().await, Some(Err(_))));
    let mut stream = adapter.attempt(request(&identity)).await.unwrap();
    while stream.next().await.is_some() {}
    let rows = ledger.0.lock().unwrap().clone();
    assert_eq!(rows.len(), 2);
    assert_eq!(sent_speed(&rows[0]), Some("priority".into()));
    assert_eq!(sent_speed(&rows[1]), None, "standard: nothing carries the earlier attempt's tier");
    assert_eq!(*pricing.0.lock().unwrap(), vec![Some("priority".into()), None]);
}

/// Each dispatched billing tier reaches pricing as `request_service_tier`, while `sentSpeedTier` stays restricted to
/// speed tiers (Flex still groups as Standard speed), and reported response tiers still win where honoured.
#[tokio::test]
async fn each_dispatched_tier_reaches_the_price_while_flex_groups_as_standard_speed() {
    let (adapter, ledger, pricing) = adapter(vec![("ultrafast", completed(100, 20)), ("flex", completed(100, 20))]);
    for _ in 0..2 {
        let identity = mixdog_core_api::domain::provider::SendIdentity::default();
        let mut stream = adapter.attempt(request(&identity)).await.unwrap();
        while stream.next().await.is_some() {}
    }
    let rows = ledger.0.lock().unwrap().clone();
    assert_eq!(sent_speed(&rows[0]), Some("ultrafast".into()));
    assert_eq!(sent_speed(&rows[1]), None, "flex groups as standard speed");
    assert_eq!(*pricing.0.lock().unwrap(), vec![Some("ultrafast".into()), Some("flex".into())]);

    let (service, _dir) = catalog(json!({
        "vertex_ai/gemini-tier-test": {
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
    }))
    .await;
    let usage_with = |reported: Option<&str>| Usage {
        input_tokens: 1_000_000,
        output_tokens: 500_000,
        raw: reported.map(|tier| json!({ "service_tier": tier })),
        ..Usage::default()
    };
    let (vertex, ledger) = adapter_with(
        "vertex-ai",
        Arc::new(CatalogPricing(service)),
        vec![
            ("flex", completed_usage(usage_with(None))),
            ("flex", completed_usage(usage_with(Some("default")))),
            ("priority", completed_usage(usage_with(None))),
            ("priority", completed_usage(usage_with(Some("default")))),
            ("priority", completed_usage(usage_with(Some("flex")))),
        ],
    );
    for _ in 0..5 {
        let identity = mixdog_core_api::domain::provider::SendIdentity::default();
        let mut stream = vertex.attempt(request_for("gemini-tier-test", &identity)).await.unwrap();
        while stream.next().await.is_some() {}
    }
    let rows = ledger.0.lock().unwrap().clone();
    // Standard: 1M * $2 + 0.5M * $8 = $6.0; Flex: $3.0; Priority: $12.0.
    assert_eq!((rows[0].cost_usd, sent_speed(&rows[0]), rates_json(&rows[0])["requestServiceTier"].as_str()), (Some(3.0), None, Some("flex")));
    assert_eq!((rows[1].cost_usd, sent_speed(&rows[1])), (Some(6.0), None), "reported response tier prevents request-tier Flex pricing");
    assert_eq!((rows[2].cost_usd, sent_speed(&rows[2])), (Some(12.0), Some("priority".into())));
    assert_eq!((rows[3].cost_usd, sent_speed(&rows[3])), (Some(6.0), Some("priority".into())), "API downgrade to default wins");
    assert_eq!((rows[4].cost_usd, sent_speed(&rows[4])), (Some(3.0), Some("priority".into())), "reported Flex tier wins");
}

/// Regression for #476: with a priced catalog fixture, identical usage sent Fast on a fast-capable Anthropic Opus
/// costs twice Standard with token counts unchanged.
#[tokio::test]
async fn fast_anthropic_opus_costs_twice_standard_with_unchanged_tokens() {
    let (service, _dir) = catalog(json!({
        "claude-opus-5": {
            "litellm_provider": "anthropic",
            "input_cost_per_token": 5e-06,
            "output_cost_per_token": 2.5e-05,
            "cache_read_input_token_cost": 5e-07,
            "max_input_tokens": 200000,
            "mode": "chat"
        }
    }))
    .await;
    let sample = || Usage { input_tokens: 100_000, output_tokens: 20_000, cache_read_tokens: 50_000, ..Usage::default() };
    let (adapter, ledger) =
        adapter_with("anthropic", Arc::new(CatalogPricing(service)), vec![("", completed_usage(sample())), ("fast", completed_usage(sample()))]);
    for _ in 0..2 {
        let identity = mixdog_core_api::domain::provider::SendIdentity::default();
        let mut stream = adapter.attempt(request_for("claude-opus-5", &identity)).await.unwrap();
        while stream.next().await.is_some() {}
    }
    let rows = ledger.0.lock().unwrap().clone();
    let (standard, fast) = (&rows[0], &rows[1]);
    assert_eq!((standard.cost_usd, fast.cost_usd), (Some(1.025), Some(2.05)));
    assert_eq!((fast.input, fast.output, fast.cache_read, fast.cache_write), (standard.input, standard.output, standard.cache_read, standard.cache_write));
    assert_eq!((fast.input, fast.output, fast.cache_read, fast.cache_write), (100_000.0, 20_000.0, 50_000.0, 0.0));
    assert_eq!((sent_speed(standard), sent_speed(fast)), (None, Some("fast".into())));
}

/// When Mixdog omits a request tier (e.g. OpenAI project default set to Priority), an API response reporting a premium
/// tier still prices as premium, while OAuth estimates keep following the dispatched tier.
#[tokio::test]
async fn api_reported_premium_tier_prices_as_premium_when_no_tier_was_sent() {
    let (service, _dir) = catalog(json!({
        "gpt-tier-test": {
            "litellm_provider": "openai",
            "input_cost_per_token": 2e-06,
            "output_cost_per_token": 8e-06,
            "input_cost_per_token_priority": 4e-06,
            "output_cost_per_token_priority": 1.6e-05,
            "max_input_tokens": 1000000,
            "mode": "chat"
        }
    }))
    .await;
    let reported_priority = || Usage { input_tokens: 1_000_000, output_tokens: 500_000, raw: Some(json!({ "service_tier": "priority" })), ..Usage::default() };
    let (api, api_ledger) = adapter_with("openai", Arc::new(CatalogPricing(Arc::clone(&service))), vec![("", completed_usage(reported_priority()))]);
    let (oauth, oauth_ledger) = adapter_with("openai-oauth", Arc::new(CatalogPricing(service)), vec![("", completed_usage(reported_priority()))]);
    for adapter in [&api, &oauth] {
        let identity = mixdog_core_api::domain::provider::SendIdentity::default();
        let mut stream = adapter.attempt(request_for("gpt-tier-test", &identity)).await.unwrap();
        while stream.next().await.is_some() {}
    }
    let api_row = api_ledger.0.lock().unwrap()[0].clone();
    let oauth_row = oauth_ledger.0.lock().unwrap()[0].clone();
    // Standard: 1M * $2 + 0.5M * $8 = $6.0; Priority: $12.0.
    assert_eq!(api_row.cost_usd, Some(12.0));
    assert_eq!(rates_json(&api_row)["serviceTier"].as_str(), Some("priority"));
    assert_eq!(oauth_row.cost_usd, Some(6.0), "oauth estimates stay governed by the dispatched tier");
}

/// A reported premium tier the model publishes no rates for (Anthropic's committed-capacity Priority Tier) keeps the
/// Standard estimate instead of losing its cost.
#[tokio::test]
async fn a_reported_premium_tier_without_published_rates_stays_at_standard() {
    let (service, _dir) = catalog(json!({
        "claude-opus-5": {
            "litellm_provider": "anthropic",
            "input_cost_per_token": 5e-06,
            "output_cost_per_token": 2.5e-05,
            "max_input_tokens": 200000,
            "mode": "chat"
        }
    }))
    .await;
    let usage = Usage { input_tokens: 100_000, output_tokens: 20_000, raw: Some(json!({ "service_tier": "priority" })), ..Usage::default() };
    let (adapter, ledger) = adapter_with("anthropic", Arc::new(CatalogPricing(service)), vec![("", completed_usage(usage))]);
    let identity = mixdog_core_api::domain::provider::SendIdentity::default();
    let mut stream = adapter.attempt(request_for("claude-opus-5", &identity)).await.unwrap();
    while stream.next().await.is_some() {}
    // 100k * $5/M + 20k * $25/M = $1.0.
    assert_eq!(ledger.0.lock().unwrap()[0].cost_usd, Some(1.0));
}

/// A send ended after its last attempt failed books the failure under that attempt's own tier.
#[tokio::test]
async fn a_surfaced_failure_is_grouped_under_its_own_attempt() {
    let (adapter, ledger, pricing) = adapter(vec![("priority", billed_failure(40, 3))]);
    let identity = mixdog_core_api::domain::provider::SendIdentity::default();
    let mut stream = adapter.attempt(request(&identity)).await.unwrap();
    assert!(matches!(stream.next().await, Some(Err(_))));
    adapter.settle_send("g", SendEnd::Surfaced).await;
    let rows = ledger.0.lock().unwrap().clone();
    assert_eq!((rows.len(), rows[0].input, sent_speed(&rows[0])), (1, 40.0, Some("priority".into())));
    assert_eq!(*pricing.0.lock().unwrap(), vec![Some("priority".into())]);
}
