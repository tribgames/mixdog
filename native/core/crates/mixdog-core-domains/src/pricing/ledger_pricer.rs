//! The ledger's price table over the model catalog. `mixdog-ai` and
//! `mixdog-ledger` do not depend on each other; this adapter joins them.

use std::sync::Arc;

use mixdog_ai::catalog::CatalogService;
use mixdog_ai::catalog::ColdCatalog;
use mixdog_ai::catalog::PricingCatalog;
use mixdog_ai::catalog::UsageArgs;
use mixdog_ledger::refresh::Pricer;
use mixdog_ledger::repair::PriceRequest;
use mixdog_ledger::repair::Priced;

/// A [`Pricer`] that exists only for a loaded catalog: a cold one cannot be
/// wrapped, so the refresh never stamps an empty revision as checked.
#[derive(Clone)]
pub struct CatalogPricer {
    catalog: PricingCatalog,
}

impl CatalogPricer {
    /// Fails with [`ColdCatalog`] until both price tables are resident.
    pub fn new(service: &Arc<CatalogService>) -> Result<Self, ColdCatalog> {
        Ok(Self { catalog: service.pricing()? })
    }
}

impl CatalogPricer {
    /// The pricer of the ledger's refresh as Node runs it (`runRefreshAsync`): the catalog is
    /// warmed from disk first, then whatever it holds prices the unpriced rows, a cold one
    /// included (nothing priced, the empty-tables revision). It needs no ordering with the
    /// catalog's load: a refresh after the load sees the new revision and runs again.
    pub fn ungated(service: &Arc<CatalogService>) -> Self {
        Self { catalog: service.pricing_unchecked() }
    }
}

impl Pricer for CatalogPricer {
    fn revision(&self) -> String {
        self.catalog.revision()
    }

    fn repricing_key(&self) -> String {
        self.catalog.content_revision()
    }

    fn ready(&self) -> bool {
        self.catalog.is_warm()
    }

    fn price(&self, request: &PriceRequest) -> mixdog_ledger::error::Result<Priced> {
        Ok(self.priced(request, false))
    }

    /// A restored day of the earlier daemon is a sum of requests: a route with context-size tiers cannot be priced from it
    /// (`historicalAggregate`), because the sum does not say which requests crossed a tier.
    fn price_aggregate(&self, request: &PriceRequest) -> mixdog_ledger::error::Result<Priced> {
        Ok(self.priced(request, true))
    }
}

impl CatalogPricer {
    fn priced(&self, request: &PriceRequest, aggregate: bool) -> Priced {
        let args = UsageArgs {
            provider: request.provider.clone(),
            model: request.model.clone(),
            requested_model: request.requested_model.clone(),
            pricing_model: request.pricing_model.clone(),
            input_tokens_known: request.input_tokens_known,
            uncached_input_tokens: Some(request.uncached_input_tokens),
            output_tokens: request.output_tokens,
            cache_read_tokens: request.cache_read_tokens,
            cache_write_tokens: request.cache_write_tokens,
            cache_write_1h_tokens: request.cache_write_1h_tokens.unwrap_or(0.0),
            request_service_tier: request.request_service_tier.clone(),
            service_tier: request.service_tier.clone(),
            kind: Some(request.kind.clone()),
            ts: Some(request.ts as f64),
            historical: request.historical,
            historical_aggregate: aggregate,
            ..UsageArgs::default()
        };
        let priced = self.catalog.price_usage(&match &request.stored_rates {
            Some(rates) => args.with_stored_counts(rates),
            None => args,
        });
        Priced { cost_usd: priced.cost_usd, rates: Some(priced.rates_json()) }
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "a test seeds the catalog cache files on the test thread")]
mod tests {
    use mixdog_ai::catalog::CatalogSnapshot;
    use mixdog_ai::catalog::LITELLM_CACHE_FILE;
    use mixdog_ai::catalog::MODELS_DEV_CACHE_FILE;
    use mixdog_ai::catalog::ModelsDevSource;
    use mixdog_ai::oauth::CredentialIo;
    use mixdog_ai::transport::http::HttpResponse;
    use mixdog_ai::transport::http::HttpSend;
    use mixdog_core_api::domain::provider::DeliveryState;
    use mixdog_core_api::domain::provider::ErrorKind;
    use mixdog_core_api::domain::provider::ProviderError;
    use mixdog_core_api::domain::provider::WireRequest;
    use mixdog_ledger::reader::UsageReader;
    use mixdog_ledger::refresh::UsageRefresher;
    use mixdog_ledger::requests::RequestQuery;
    use mixdog_ledger::writer::UsageWriter;
    use serde_json::Value;
    use serde_json::json;

    use super::*;

    struct Offline;
    #[async_trait::async_trait]
    impl HttpSend for Offline {
        async fn send(&self, _: WireRequest, _exchange: mixdog_ai::transport::Exchange) -> Result<HttpResponse, ProviderError> {
            Err(ProviderError::new(ErrorKind::Transient, DeliveryState::NotSent))
        }
    }

    fn io() -> CredentialIo {
        let tokens = mixdog_rt::testing::tokens();
        CredentialIo { read: tokens.interactive_io, write: tokens.durability_io }
    }

    async fn catalog(dir: &std::path::Path) -> Arc<CatalogService> {
        let metadata = ModelsDevSource::new(Arc::new(Offline), dir.to_path_buf(), io());
        let litellm = ModelsDevSource::litellm(Arc::new(Offline), dir.to_path_buf(), io());
        Arc::new(CatalogService::cold_start(CatalogSnapshot::default(), Vec::new(), metadata).await.with_litellm(litellm).await)
    }

    #[tokio::test]
    async fn a_pricer_exists_only_for_a_warm_catalog_and_prices_like_the_catalog() {
        let dir = tempfile::tempdir().unwrap();
        assert!(CatalogPricer::new(&catalog(dir.path()).await).is_err(), "cold");

        let row =
            r#"{"fetchedAt":1,"data":{"gpt-x":{"litellm_provider":"openai","mode":"chat","input_cost_per_token":0.000001,"output_cost_per_token":0.000002}}}"#;
        std::fs::write(dir.path().join(LITELLM_CACHE_FILE), row).unwrap();
        std::fs::write(dir.path().join(MODELS_DEV_CACHE_FILE), r#"{"fetchedAt":1,"data":{}}"#).unwrap();
        let service = catalog(dir.path()).await;
        let pricer = CatalogPricer::new(&service).expect("warm");
        assert_eq!(pricer.revision(), service.pricing().unwrap().revision());
        assert!(!pricer.revision().is_empty());

        let request = PriceRequest {
            provider: "openai".into(),
            model: "gpt-x".into(),
            pricing_model: None,
            requested_model: None,
            input_tokens_known: None,
            uncached_input_tokens: 1000.0,
            output_tokens: 500.0,
            cache_read_tokens: 0.0,
            cache_write_tokens: 0.0,
            cache_write_1h_tokens: None,
            request_service_tier: None,
            service_tier: None,
            kind: "api".into(),
            ts: 1_800_000_000_000,
            historical: true,
            stored_rates: None,
        };
        let got = pricer.price(&request).unwrap();
        let direct = service.pricing().unwrap().price_usage(&UsageArgs {
            provider: "openai".into(),
            model: "gpt-x".into(),
            uncached_input_tokens: Some(1000.0),
            output_tokens: 500.0,
            kind: Some("api".into()),
            ts: Some(1_800_000_000_000.0),
            historical: true,
            ..UsageArgs::default()
        });
        assert_eq!(got.cost_usd, direct.cost_usd);
        assert_eq!(got.rates.as_deref(), Some(direct.rates_json().as_str()));
    }

    #[tokio::test]
    async fn a_record_priced_later_costs_what_it_would_have_at_once() {
        let empty = tempfile::tempdir().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let table = json!({ "fetchedAt": 1, "data": {
            "claude-x": { "litellm_provider": "anthropic", "mode": "chat", "input_cost_per_token": 3e-6, "output_cost_per_token": 1.5e-5 },
            "gemini/gemini-x": { "litellm_provider": "gemini", "mode": "chat", "input_cost_per_token": 3e-7, "input_cost_per_audio_token": 1e-6,
                "cache_read_input_token_cost": 3e-8, "cache_read_input_audio_token_cost": 1e-7, "output_cost_per_token": 2.5e-6 },
            "image-x": { "litellm_provider": "openai", "mode": "image_generation", "input_cost_per_token": 5e-6,
                "input_cost_per_image_token": 8e-6, "output_cost_per_image_token": 3e-5 },
        } });
        std::fs::write(dir.path().join(LITELLM_CACHE_FILE), table.to_string()).unwrap();
        std::fs::write(dir.path().join(MODELS_DEV_CACHE_FILE), r#"{"fetchedAt":1,"data":{}}"#).unwrap();
        let (without, with) = (catalog(empty.path()).await, catalog(dir.path()).await);
        let picture = json!({ "inputImageTokens": 2_000, "outputImageTokens": 1_756 });
        let cases = [
            // 100k * $3 + 10k * $15 + 3 searches * $10 per 1,000.
            ("anthropic", "claude-x", [100_000, 0, 10_000], json!({ "webSearches": 3 }), Value::Null, Some(0.48)),
            // Text 600k * $0.3 + audio 400k * $1 + cached 50k * $0.03 and 50k * $0.1 + 100k * $2.5.
            (
                "gemini",
                "gemini-x",
                [1_000_000, 100_000, 100_000],
                json!({ "audioInputTokens": 400_000, "audioCacheReadTokens": 50_000 }),
                Value::Null,
                Some(0.8365),
            ),
            // 1k words * $5 + 2k picture tokens * $8 + 1,756 drawn * $30.
            ("openai", "image-x", [3_000, 0, 1_756], json!({}), picture, Some(0.07368)),
            ("openai", "gpt-image-2", [0, 0, 0], json!({}), json!({}), None),
        ];
        for (provider, model, [input, cached, output], reported, media, cost) in cases {
            let args: UsageArgs = serde_json::from_value(json!({ "provider": provider, "model": model, "kind": "api", "uncachedInputTokens": input,
                "cacheReadTokens": cached, "outputTokens": output, "reported": reported, "media": media }))
            .unwrap();
            let at_once = with.pricing().unwrap().price_usage(&args);
            let unpriced = without.pricing_unchecked().price_usage(&args);
            assert_eq!((at_once.cost_usd, unpriced.cost_usd), (cost, None), "{model}");

            let tokens = mixdog_rt::testing::tokens();
            let ledger = tempfile::tempdir().unwrap();
            let path = ledger.path().join("ledger.sqlite");
            let writer = UsageWriter::open(tokens.sqlite_writer_thread, tokens.maintenance_io, &path).unwrap();
            let reader = UsageReader::new(&path, tokens.interactive_io, tokens.maintenance_io);
            let row = json!({ "id": model, "ts": 1_000, "day": "2026-01-01", "provider": provider, "model": model, "kind": "api", "sessionId": "s",
                "sourceType": "user", "input": input, "output": output, "cacheRead": cached, "cacheWrite": 0, "costUsd": null, "costSource": "unpriced",
                "origin": "live", "durationMs": 1, "rates": unpriced.rates_json() });
            writer.record_queued(serde_json::from_value(row).unwrap()).await.unwrap();
            let refresher = UsageRefresher::new(Arc::new(CatalogPricer::new(&with).unwrap()), tokens.cpu_bulk);
            refresher.refresh(&writer, &reader, 5_000).await.unwrap();
            let page = reader.requests_page(RequestQuery { to_ms: 5_000, ..RequestQuery::default() }).await.unwrap();
            assert_eq!(page["requests"][0]["costUsd"].as_f64(), cost, "{model}: {page}");
        }
    }
}
