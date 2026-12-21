//! `model/list`: a snapshot the provider listing produced reaches the rows, and a cold placeholder schedules the load that replaces it.

#![allow(clippy::disallowed_methods, reason = "test setup: writes the catalog cache files on the test thread")]

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_ai::catalog::CatalogService;
use mixdog_ai::catalog::{CatalogSnapshot, ModelSource, ModelsDevSource};
use mixdog_ai::oauth::CredentialIo;
use mixdog_ai::service::effort_configuration::UnsupportedEfforts;
use mixdog_ai::transport::http::{HttpResponse, HttpSend};
use mixdog_core_api::domain::provider::{DeliveryState, ErrorKind, ProviderError, WireRequest};
use mixdog_core_api::mock::MockStatePublisher;
use serde_json::{Value, json};

use super::model_list::{ListHost, ModelListService};
use mixdog_ai::catalog::ProviderReadiness;
use mixdog_ai::registry::effective::EffectiveProviders;
use mixdog_ai::registry::keys::{ApiKeyStore, Environment, MemoryVault};
use mixdog_ai::registry::providers::{ProviderBuilder, ProviderRegistry};
use mixdog_ai::service::admin_route::Obj;
use mixdog_core_config::config::Config;
use mixdog_core_config::config::ConfigLanes;

pub(super) struct Offline;

#[async_trait]
impl HttpSend for Offline {
    async fn send(&self, _: WireRequest, _exchange: mixdog_ai::transport::Exchange) -> Result<HttpResponse, ProviderError> {
        Err(ProviderError::new(ErrorKind::Transient, DeliveryState::NotSent))
    }
}

struct Listed(Vec<mixdog_core_api::domain::provider::ModelRecord>);

#[async_trait]
impl mixdog_core_api::domain::provider::ModelListing for Listed {
    async fn list_models(&self) -> Result<Vec<mixdog_core_api::domain::provider::ModelRecord>, ProviderError> {
        Ok(self.0.clone())
    }
}

/// The service over a snapshot the providers' own listing code produced (`codex_record`): the
/// facts the picker rows read are the record's, not a recorded input.
#[tokio::test]
async fn a_snapshot_the_provider_listing_produced_reaches_the_rows() {
    let rows = [
        json!({ "slug": "gpt-5-codex", "display_name": "GPT 5.4", "description": "d54", "default_service_tier": "priority",
                "supports_reasoning_effort_updates": false, "supported_reasoning_levels": [{ "effort": "low" }, { "effort": "high" }] }),
        json!({ "slug": "gpt-6-mini", "display_name": "GPT 5.5" }),
    ];
    let records: Vec<_> = rows.iter().map(|row| mixdog_ai::providers::openai::models::codex_record(row).unwrap()).collect();
    let source = ModelSource::new(serde_json::from_value(json!("openai-oauth")).unwrap(), Arc::new(Listed(records)));
    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let io = CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
    let metadata = ModelsDevSource::new(Arc::new(Offline), dir.path().to_path_buf(), io);
    let catalog = Arc::new(CatalogService::cold_start(CatalogSnapshot::default(), vec![source], metadata).await);
    let lanes = ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
    let path = dir.path().join("mixdog-config.json");
    std::fs::write(&path, serde_json::to_vec(&json!({ "agent": {} })).unwrap()).unwrap();
    let (config, _) = Config::open(path, Arc::new(MockStatePublisher::default()), lanes).await.unwrap();
    let service = ModelListService {
        catalog,
        config,
        primary_provider: Arc::new(|| "openai-oauth".to_owned()),
        unsupported: Arc::new(UnsupportedEfforts::default()),
        host: None,
    };
    let rows = service.rows(false, false).await.unwrap();
    let row = |id: &str| rows.iter().find(|r| r["id"] == id).unwrap_or_else(|| panic!("{id} in {rows:?}"));
    let (stated, silent) = (row("gpt-5-codex"), row("gpt-6-mini"));
    assert_eq!(stated["display"], "GPT 5.4");
    assert_eq!(stated["description"], "d54");
    assert_eq!(stated["tier"], "version");
    assert_eq!(stated["defaultServiceTier"], "priority");
    // The catalog says this model takes no mid-conversation effort update.
    assert_eq!(stated["autoEffortCapable"], json!(false));
    // A row that states no effort levels gives the judge no ladder to move along, and the id alone never makes a route
    // Auto-capable (`hydrate_provider_model_row`).
    assert_eq!(silent["autoEffortCapable"], json!(false));
}

/// The first read after a start is answered with the roster on disk, and asks the provider again itself when that roster aged.
#[tokio::test]
async fn the_first_read_after_a_start_asks_the_provider_of_an_aged_disk_roster_again() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Counted(Arc<AtomicUsize>);
    #[async_trait]
    impl mixdog_core_api::domain::provider::ModelListing for Counted {
        async fn list_models(&self) -> Result<Vec<mixdog_core_api::domain::provider::ModelRecord>, ProviderError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(["old", "new"].map(mixdog_core_api::domain::provider::ModelRecord::new).to_vec())
        }
    }

    const NOW: u64 = 10 * mixdog_ai::catalog::REVALIDATE_AFTER_MS;
    let asked = Arc::new(AtomicUsize::new(0));
    let saved = vec![mixdog_ai::catalog::ModelRecord::new("deepseek".into(), "old")];
    let source = ModelSource::new("deepseek".into(), Arc::new(Counted(asked.clone()))).with_saved_roster(saved, NOW - mixdog_ai::catalog::REVALIDATE_AFTER_MS);
    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let io = CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
    let metadata = ModelsDevSource::new(Arc::new(Offline), dir.path().to_path_buf(), io);
    let catalog = Arc::new(CatalogService::cold_start(CatalogSnapshot::default(), vec![source], metadata).await.with_clock(Arc::new(|| NOW)));
    let (tx, mut changed) = tokio::sync::mpsc::unbounded_channel();
    catalog.on_revalidated(move || tx.send(()).unwrap());
    let lanes = ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
    let path = dir.path().join("mixdog-config.json");
    std::fs::write(&path, serde_json::to_vec(&json!({ "agent": {} })).unwrap()).unwrap();
    let (config, _) = Config::open(path, Arc::new(MockStatePublisher::default()), lanes).await.unwrap();
    let service = ModelListService {
        catalog,
        config,
        primary_provider: Arc::new(|| "deepseek".to_owned()),
        unsupported: Arc::new(UnsupportedEfforts::default()),
        host: None,
    };
    let ids = |rows: Vec<Value>| {
        let mut ids: Vec<_> = rows.iter().map(|row| row["id"].as_str().unwrap().to_owned()).collect();
        ids.sort();
        ids
    };
    assert_eq!(ids(service.rows(false, false).await.unwrap()), ["old"], "the read does not wait for the provider");
    tokio::time::timeout(std::time::Duration::from_secs(10), changed.recv()).await.expect("the provider was not asked again").unwrap();
    assert_eq!(ids(service.rows(false, false).await.unwrap()), ["new", "old"]);
    assert_eq!(asked.load(Ordering::SeqCst), 1);
}

struct NeverListed;

/// The listing of a recorded load scenario: its rows as the provider's typed records, and, when the scenario says so,
/// an invalidation (`invalidateProviderCaches`) taken inside `listModels()`.
struct LoadListing {
    rows: Vec<Value>,
    host: std::sync::OnceLock<ListHost>,
    invalidate_while_listing: bool,
}

#[async_trait]
impl mixdog_core_api::domain::provider::ModelListing for LoadListing {
    async fn list_models(&self) -> Result<Vec<mixdog_core_api::domain::provider::ModelRecord>, ProviderError> {
        if self.invalidate_while_listing {
            self.host.get().expect("the host is set before the load").invalidate();
        }
        Ok(self
            .rows
            .iter()
            .map(|row| {
                let mut record = mixdog_core_api::domain::provider::ModelRecord::new(row["id"].as_str().unwrap());
                record.display_name = row["display"].as_str().map(str::to_owned);
                record.hidden = row["hidden"] == true;
                record.manual = row["manual"] == true;
                record.mode = row["mode"].as_str().map(str::to_owned);
                record
            })
            .collect())
    }
}

/// A builder whose providers are mocks: the registry prepares them as production does.
struct BuildsMock;

#[async_trait]
impl ProviderBuilder for BuildsMock {
    async fn build(&self, _: &str, _: &Value) -> Result<Arc<dyn mixdog_core_api::domain::provider::ProviderAdapter>, String> {
        Ok(Arc::new(mixdog_core_api::domain::mock::MockProvider::new([])))
    }
    async fn custom_key_ids(&self, _: &str) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    fn available(&self, _: &str) -> bool {
        true
    }
    async fn oauth_credentials_usable(&self, _: &str) -> Result<bool, String> {
        Ok(false)
    }
}

struct NoEnv;
impl Environment for NoEnv {
    fn var(&self, _: &str) -> Option<String> {
        None
    }
}

/// The gates of a runtime that is up and idle.
struct IdleGates;

impl super::model_warmup::WarmupMarks for IdleGates {
    fn profile(&self, _: &str, _: Option<serde_json::Value>) {}
}

impl super::model_warmup::WarmupGates for IdleGates {
    fn busy(&self) -> Option<&'static str> {
        None
    }
    fn closing(&self) -> bool {
        false
    }
    fn closed(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        Box::pin(std::future::pending())
    }
}

#[async_trait]
impl mixdog_ai::catalog::ListedRows for NeverListed {
    async fn list_rows(&self) -> Result<Vec<Arc<Value>>, ()> {
        Err(())
    }
}
/// A non-fetching miss schedules the provider-model warm-up (`scheduleProviderModelWarmup()`, `model-meta.mjs:67`, which
/// is `provider-warmups.mjs`'s warm: here `ModelWarmup`): the load it starts remembers the listed rows, which replace the
/// cold placeholder (`remember`). The registry builds the mock provider, which lists `mock-model` and caches no row.
#[tokio::test]
async fn a_cold_placeholder_schedules_the_load_that_replaces_it() {
    let listing = Arc::new(LoadListing { rows: Vec::new(), host: std::sync::OnceLock::new(), invalidate_while_listing: false });
    let source = ModelSource::new("p".into(), listing.clone());
    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let io = CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
    let metadata = ModelsDevSource::new(Arc::new(Offline), dir.path().to_path_buf(), io);
    let catalog = Arc::new(CatalogService::cold_start(CatalogSnapshot::default(), vec![source], metadata).await);
    let lanes = ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
    let path = dir.path().join("mixdog-config.json");
    std::fs::write(&path, serde_json::to_vec(&json!({ "agent": { "providers": { "p": { "enabled": true } } } })).unwrap()).unwrap();
    let (config, _) = Config::open(path, Arc::new(MockStatePublisher::default()), lanes).await.unwrap();
    let builder: Arc<dyn ProviderBuilder> = Arc::new(BuildsMock);
    let readiness = ProviderReadiness::new(Arc::new(ProviderRegistry::new(builder.clone())), catalog.clone());
    let env: Arc<dyn Environment> = Arc::new(NoEnv);
    let keys = ApiKeyStore::new(Arc::new(MemoryVault::default()), env.clone(), false);
    let effective = Arc::new(EffectiveProviders::new(builder, keys, env));
    let host = ListHost::new(readiness, effective, config.clone(), Arc::new(Obj::new), serde_json::Map::new());
    assert!(listing.host.set(host.clone()).is_ok());
    catalog.bind_providers(Arc::new(|provider| {
        (provider == "p").then(|| mixdog_ai::catalog::RouteProvider { cached: None, listing: Some(Arc::new(NeverListed)) })
    }));
    let service = ModelListService {
        catalog: catalog.clone(),
        config,
        primary_provider: Arc::new(|| "p".to_owned()),
        unsupported: Arc::new(UnsupportedEfforts::default()),
        host: Some(host),
    };
    let service = Arc::new(service);
    let warmup =
        super::model_warmup::ModelWarmup::new(super::model_warmup::WarmupConfig { enabled: true, delay: std::time::Duration::ZERO, before_first_turn: false });
    warmup.bind(service.clone(), Arc::new(IdleGates)).unwrap();
    assert!(service.warm_needed(), "nothing is loaded or loading yet");
    assert_eq!(catalog.model_meta("p", "mock-model"), json!({ "id": "mock-model", "provider": "p" }), "the cold placeholder");
    warmup.settle().await;
    let row = catalog.model_meta("p", "mock-model");
    assert!(!service.warm_needed(), "the miss scheduled the warm-up, which loaded the catalog");
    assert_eq!(row["display"], "mock-model", "the load's row replaced the placeholder: {row}");
}

/// The cold quick picker offers a Gemini-wire row the ladder its sends are checked against over the older unmarked one a
/// saved row holds: OpenCode Go's saved `minimal` for a Gemini model its catalog declares `low`..`xhigh` for is not
/// offered. Its saved Claude model keeps the saved ladder over the catalog's, as v1.5.0 offered it.
#[tokio::test]
async fn the_quick_picker_offers_a_gemini_rows_declared_ladder_over_its_saved_one() {
    use mixdog_ai::catalog::{MODELS_DEV_CACHE_FILE, OauthModelCache, account_fingerprint, roster_key};
    use mixdog_core_api::domain::provider::{ModelListing, ModelRecord, ReasoningOption, RosterIdentity};

    const PROVIDER: &str = "opencode-go-oauth";
    struct Saved(Vec<ModelRecord>, RosterIdentity);
    #[async_trait]
    impl ModelListing for Saved {
        async fn roster_identity(&self) -> RosterIdentity {
            self.1.clone()
        }
        async fn list_models(&self) -> Result<Vec<ModelRecord>, ProviderError> {
            Ok(self.0.clone())
        }
    }
    let levels = |values: &[&str]| values.iter().map(|v| (*v).to_owned()).collect::<Vec<_>>();
    let saved = |id: &str, values: &[&str]| {
        let mut record = ModelRecord::new(id);
        record.picker.reasoning_options = vec![ReasoningOption { kind: "effort".into(), values: levels(values) }];
        record
    };
    let dir = tempfile::tempdir().unwrap();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis();
    let declared = json!({ "opencode-go": { "models": {
        "gemini-9-neon": { "id": "gemini-9-neon", "reasoning": true, "provider": { "npm": "@ai-sdk/google" },
            "reasoning_options": [{ "type": "effort", "values": ["low", "medium", "high", "xhigh"] }] },
        "claude-9-x": { "id": "claude-9-x", "reasoning": true, "provider": { "npm": "@ai-sdk/anthropic" },
            "reasoning_options": [{ "type": "effort", "values": ["low", "medium", "high", "xhigh", "max"] }] },
    } } });
    std::fs::write(dir.path().join(MODELS_DEV_CACHE_FILE), format!("{{\"fetchedAt\":{now},\"data\":{declared}}}\n")).unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let io = CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
    let me = RosterIdentity { account: Some(account_fingerprint(&["acct-a"])), ..Default::default() };
    let rows = vec![saved("gemini-9-neon", &["minimal", "low", "high"]), saved("claude-9-x", &["low", "high"])];
    let saving = ModelSource::new(PROVIDER.into(), Arc::new(Saved(rows, me.clone()))).with_oauth_cache(OauthModelCache::new(dir.path().to_path_buf(), io));
    saving.list().await.unwrap();
    let catalog =
        Arc::new(CatalogService::composed(CatalogSnapshot::default(), Vec::new(), Arc::new(Offline), dir.path().to_path_buf(), io, tokens.cpu_bulk).await);
    catalog.sign_in_roster(PROVIDER, &roster_key(&me).unwrap());
    let lanes = ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
    let path = dir.path().join("mixdog-config.json");
    std::fs::write(&path, serde_json::to_vec(&json!({ "agent": {} })).unwrap()).unwrap();
    let (config, _) = Config::open(path, Arc::new(MockStatePublisher::default()), lanes).await.unwrap();
    let service = ModelListService {
        catalog: catalog.clone(),
        config,
        primary_provider: Arc::new(|| PROVIDER.to_owned()),
        unsupported: Arc::new(UnsupportedEfforts::default()),
        host: None,
    };
    let mut providers = serde_json::Map::new();
    providers.insert(PROVIDER.into(), json!({ "enabled": true }));
    let quick = service.quick_rows(&catalog.snapshot(), &providers, &Obj::new(), &Obj::new());
    let offered = |id: &str| {
        let row = quick.iter().find(|row| row["provider"] == PROVIDER && row["id"] == id).unwrap_or_else(|| panic!("{id} in {quick:?}"));
        row["effortOptions"].as_array().unwrap().iter().map(|item| item["value"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
    };
    assert_eq!(offered("gemini-9-neon"), levels(&["low", "medium", "high", "xhigh"]));
    assert_eq!(offered("claude-9-x"), levels(&["low", "high"]));
}

#[tokio::test]
async fn model_list_serves_fresh_disk_catalogs_without_downloading_and_refreshes_stale_or_missing() {
    use mixdog_ai::catalog::{LITELLM_CACHE_FILE, ListingLookup, MODELS_DEV_CACHE_FILE, REFRESH_AFTER};
    use mixdog_ai::transport::http::BodyStream;
    use mixdog_core_api::domain::provider::{ModelListing, ModelRecord, TransportFault};

    const DISK_MODELS_DEV: &str =
        r#"{"openai":{"models":{"gpt-m":{"name":"GPT Disk","limit":{"context":200000,"output":8000},"cost":{"input":1.5,"output":6.0}}}}}"#;
    const FRESH_MODELS_DEV: &str =
        r#"{"openai":{"models":{"gpt-m":{"name":"GPT Fresh","limit":{"context":200000,"output":8000},"cost":{"input":1.5,"output":6.0}}}}}"#;
    const DISK_LITELLM: &str = r#"{"openai/gpt-x":{"max_input_tokens":128000,"max_output_tokens":4096,"mode":"chat","input_cost_per_token":0.0000025,"output_cost_per_token":0.00001}}"#;
    const FRESH_LITELLM: &str = r#"{"openai/gpt-x":{"max_input_tokens":256000,"max_output_tokens":4096,"mode":"chat","input_cost_per_token":0.0000025,"output_cost_per_token":0.00001}}"#;

    struct OnceBody(Option<bytes::Bytes>);
    #[async_trait]
    impl BodyStream for OnceBody {
        async fn next(&mut self) -> Option<Result<bytes::Bytes, TransportFault>> {
            self.0.take().map(Ok)
        }
    }

    struct CatalogHttp(std::sync::Mutex<Vec<String>>);
    #[async_trait]
    impl HttpSend for CatalogHttp {
        async fn send(&self, request: WireRequest, _: mixdog_ai::transport::Exchange) -> Result<HttpResponse, ProviderError> {
            self.0.lock().unwrap().push(request.url.clone());
            let body = if request.url.contains("models.dev") {
                FRESH_MODELS_DEV
            } else if request.url.contains("litellm") {
                FRESH_LITELLM
            } else {
                panic!("unexpected catalog URL: {}", request.url);
            };
            Ok(HttpResponse { status: 200, headers: Vec::new(), body: Box::new(OnceBody(Some(bytes::Bytes::from_static(body.as_bytes())))) })
        }
    }

    struct EnrichingListing(ListingLookup);
    #[async_trait]
    impl ModelListing for EnrichingListing {
        async fn list_models(&self) -> Result<Vec<ModelRecord>, ProviderError> {
            self.0.load_models_dev().await;
            Ok(self.0.enrich_listed("openai", vec![ModelRecord::new("gpt-m"), ModelRecord::new("gpt-x")]))
        }
    }

    async fn run_case(fetched_at: Option<u64>) -> (Vec<String>, Vec<Value>, Arc<CatalogService>) {
        let dir = tempfile::tempdir().unwrap();
        if let Some(at) = fetched_at {
            std::fs::write(dir.path().join(MODELS_DEV_CACHE_FILE), format!("{{\"fetchedAt\":{at},\"data\":{DISK_MODELS_DEV}}}\n")).unwrap();
            std::fs::write(dir.path().join(LITELLM_CACHE_FILE), format!("{{\"fetchedAt\":{at},\"data\":{DISK_LITELLM}}}\n")).unwrap();
        }
        let tokens = mixdog_rt::testing::tokens();
        let io = CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
        let http = Arc::new(CatalogHttp(std::sync::Mutex::new(Vec::new())));
        let catalog =
            Arc::new(CatalogService::composed(CatalogSnapshot::default(), Vec::new(), http.clone(), dir.path().to_path_buf(), io, tokens.cpu_bulk).await);
        let lookup = catalog.listing_lookup();
        catalog.set_sources(vec![ModelSource::new("openai".into(), Arc::new(EnrichingListing(lookup)))]);
        let lanes = ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
        let path = dir.path().join("mixdog-config.json");
        std::fs::write(&path, serde_json::to_vec(&json!({ "agent": {} })).unwrap()).unwrap();
        let (config, _) = Config::open(path, Arc::new(MockStatePublisher::default()), lanes).await.unwrap();
        let service = ModelListService {
            catalog: catalog.clone(),
            config,
            primary_provider: Arc::new(|| "openai".to_owned()),
            unsupported: Arc::new(UnsupportedEfforts::default()),
            host: None,
        };
        let rows = service.rows(false, false).await.unwrap();
        let mut asked = http.0.lock().unwrap().clone();
        asked.sort();
        (asked, rows, catalog)
    }

    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    let find = |rows: &[Value], id: &str| rows.iter().find(|r| r["id"] == id).unwrap_or_else(|| panic!("{id} in {rows:?}")).clone();

    // Younger than 6 h: no catalog download, model/list serves from the disk copies.
    let (asked, rows, _) = run_case(Some(now.saturating_sub(60_000))).await;
    assert!(asked.is_empty(), "fresh disk catalogs should not download: {asked:?}");
    assert_eq!(find(&rows, "gpt-m")["display"], "GPT Disk");
    assert_eq!(find(&rows, "gpt-x")["contextWindow"], json!(128_000));

    // Older than 6 h: downloads both catalogs and serves the refreshed metadata.
    let stale_at = now.saturating_sub(REFRESH_AFTER.as_millis() as u64 + 1_000);
    let (asked, rows, catalog) = run_case(Some(stale_at)).await;
    assert_eq!(asked.len(), 2, "stale disk catalogs must refresh both tables: {asked:?}");
    assert_eq!(find(&rows, "gpt-m")["display"], "GPT Fresh");
    let refreshed_x = catalog.listing_lookup().enrich_listed("openai", vec![ModelRecord::new("gpt-x")]).remove(0);
    assert_eq!(refreshed_x.context_window, Some(256_000));

    // Missing disk copies: downloads both catalogs and serves the refreshed metadata.
    let (asked, rows, catalog) = run_case(None).await;
    assert_eq!(asked.len(), 2, "missing disk catalogs must refresh both tables: {asked:?}");
    assert_eq!(find(&rows, "gpt-m")["display"], "GPT Fresh");
    let refreshed_x = catalog.listing_lookup().enrich_listed("openai", vec![ModelRecord::new("gpt-x")]).remove(0);
    assert_eq!(refreshed_x.context_window, Some(256_000));
}

/// Regression: `model/list` with its catalog state answers how each provider's listing ended in the same read as the rows:
/// a whole answer in `completeProviders`, a refusal the user can act on with its text, a cause that passes as `null`.
#[tokio::test]
async fn the_catalog_state_answers_each_listing_reason_with_the_rows() {
    use mixdog_core_api::call::{CoreRequest, Reply};
    use mixdog_core_api::ids::{ConnectionId, Method};
    use mixdog_core_api::service::DomainService;

    struct Failing(ProviderError);
    #[async_trait]
    impl mixdog_core_api::domain::provider::ModelListing for Failing {
        async fn list_models(&self) -> Result<Vec<mixdog_core_api::domain::provider::ModelRecord>, ProviderError> {
            Err(self.0.clone())
        }
    }
    let failed = |kind, message: &str| {
        let mut error = ProviderError::new(kind, DeliveryState::NotSent);
        error.message = message.to_owned();
        error
    };
    let sources = vec![
        ModelSource::new("deepseek".into(), Arc::new(Failing(failed(ErrorKind::Auth, "Sign in to DeepSeek again.")))),
        ModelSource::new("xai".into(), Arc::new(Failing(failed(ErrorKind::Transient, "The provider did not answer in time.")))),
        ModelSource::new("openai-oauth".into(), Arc::new(Listed(vec![mixdog_core_api::domain::provider::ModelRecord::new("gpt-x")]))),
    ];
    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let io = CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
    let metadata = ModelsDevSource::new(Arc::new(Offline), dir.path().to_path_buf(), io);
    let catalog = Arc::new(CatalogService::cold_start(CatalogSnapshot::default(), sources, metadata).await);
    catalog.refresh().await;
    let lanes = ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
    let path = dir.path().join("mixdog-config.json");
    std::fs::write(&path, serde_json::to_vec(&json!({ "agent": {} })).unwrap()).unwrap();
    let (config, _) = Config::open(path, Arc::new(MockStatePublisher::default()), lanes).await.unwrap();
    let service = ModelListService {
        catalog,
        config,
        primary_provider: Arc::new(|| "openai-oauth".to_owned()),
        unsupported: Arc::new(UnsupportedEfforts::default()),
        host: None,
    };
    let request = CoreRequest {
        method: Method("model/list"),
        params: json!({ "withCatalogState": true }),
        op: None,
        ctx: mixdog_core_api::CallContext::connection(ConnectionId(1), mixdog_protocol::Origin::Local, tokio_util::sync::CancellationToken::new()),
    };
    let Reply::Value(answer) = service.call(request).await.unwrap() else { panic!("not a value") };
    assert_eq!(answer["completeProviders"], json!(["openai-oauth"]));
    let failed = answer["failedProviders"].as_object().expect("the reasons ride with the rows");
    assert_eq!(failed["deepseek"]["message"], json!("Sign in to DeepSeek again."));
    assert_eq!(failed.get("xai"), Some(&Value::Null), "answered with a cause that passes: told as none");
    assert!(!failed.contains_key("openai-oauth"));
}

/// Regression: opening the picker on an already-loaded catalog revalidates Codex against the live `@openai/codex`
/// version so a model unlocked by a newer version appears on that reopen, while:
/// - `quick: true` shows the loaded rows at once without waiting on npm (and omits `catalogComplete` so callers follow up);
/// - concurrent `quick: false` reopens coalesce into one npm lookup;
/// - an unchanged live version hits the confirmed disk roster with zero Codex backend fetches;
/// - other `Ok` providers are not asked again, and overdue failed providers still refresh in the background without blocking.
#[tokio::test]
async fn a_picker_reopen_revalidates_codex_against_the_live_version_without_blocking_quick_or_reasking_other_ok_providers() {
    use bytes::Bytes;
    use mixdog_ai::catalog::{ListingLookup, ProviderStatus, RETRY_AFTER_MS};
    use mixdog_ai::client_versions::{ClientVersions, Dialect};
    use mixdog_ai::providers::openai::adapter::{Attempt, Credential, CredentialSource};
    use mixdog_ai::providers::openai::codec::OpenAiCodec;
    use mixdog_ai::providers::openai::config::{CodexIdentity, NoFacts, OpenAiConfig, WireContext};
    use mixdog_ai::providers::openai::models::OpenAiModels;
    use mixdog_ai::registry::versioned::VersionedAdapter;
    use mixdog_ai::transport::http::BodyStream;
    use mixdog_core_api::domain::keepalive::{KeepaliveSchedule, TransportKind};
    use mixdog_core_api::domain::provider::{ModelListing, ModelRecord, ModelRequest, ModelStream, ProviderAdapter, TransportFault, WireCodec};
    use mixdog_core_api::domain::retry::RetryPolicy;
    use mixdog_protocol::ProviderId;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::time::Duration;

    struct OneChunk(Option<Bytes>);
    #[async_trait]
    impl BodyStream for OneChunk {
        async fn next(&mut self) -> Option<Result<Bytes, TransportFault>> {
            self.0.take().map(Ok)
        }
    }

    struct GatedNpm {
        version: Mutex<String>,
        calls: AtomicUsize,
        gate: tokio::sync::watch::Receiver<bool>,
        arrived: Arc<tokio::sync::Semaphore>,
    }
    #[async_trait]
    impl HttpSend for GatedNpm {
        async fn send(&self, _: WireRequest, _: mixdog_ai::transport::Exchange) -> Result<HttpResponse, ProviderError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.arrived.add_permits(1);
            self.gate.clone().wait_for(|open| *open).await.unwrap();
            let version = self.version.lock().unwrap().clone();
            Ok(HttpResponse { status: 200, headers: Vec::new(), body: Box::new(OneChunk(Some(Bytes::from(format!(r#"{{"version":"{version}"}}"#))))) })
        }
    }

    struct CodexBackend {
        urls: Mutex<Vec<String>>,
    }
    #[async_trait]
    impl HttpSend for CodexBackend {
        async fn send(&self, request: WireRequest, _: mixdog_ai::transport::Exchange) -> Result<HttpResponse, ProviderError> {
            self.urls.lock().unwrap().push(request.url.clone());
            let body = if request.url.ends_with("client_version=0.172.0") {
                json!({"models": [{"slug": "gpt-5.5"}, {"slug": "gpt-6.2-astra"}]})
            } else {
                json!({"models": [{"slug": "gpt-5.5"}]})
            };
            Ok(HttpResponse { status: 200, headers: Vec::new(), body: Box::new(OneChunk(Some(Bytes::from(body.to_string())))) })
        }
    }

    struct Ctx;
    impl WireContext for Ctx {
        fn request_id(&self) -> String {
            "0".repeat(32)
        }
        fn now_unix_ms(&self) -> u64 {
            0
        }
        fn turn_state(&self, _: &str, _: &str) -> Option<String> {
            None
        }
    }

    struct Creds;
    #[async_trait]
    impl CredentialSource for Creds {
        async fn current(&self) -> Result<Attempt, ProviderError> {
            Ok(Credential { bearer: "tok-1".into(), account_id: Some("acct-a".into()) }.into())
        }
        async fn after_rejection(&self, _: &Attempt) -> Result<Option<Attempt>, ProviderError> {
            Ok(None)
        }
    }

    struct CodexModelsAdapter {
        id: ProviderId,
        codec: OpenAiCodec,
        models: OpenAiModels,
        retry: RetryPolicy,
    }
    #[async_trait]
    impl ProviderAdapter for CodexModelsAdapter {
        fn id(&self) -> &ProviderId {
            &self.id
        }
        fn codec(&self) -> &dyn WireCodec {
            &self.codec
        }
        fn retry_policy(&self) -> &RetryPolicy {
            &self.retry
        }
        fn keepalive(&self) -> &KeepaliveSchedule {
            &KeepaliveSchedule::SPEC
        }
        fn models(&self) -> Option<&dyn ModelListing> {
            Some(&self.models)
        }
        async fn attempt(&self, _: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
            unreachable!("picker test never sends")
        }
        fn release_send(&self, _: &str) {}
    }

    struct CountingListing {
        calls: Arc<AtomicUsize>,
        rows: Vec<ModelRecord>,
    }
    #[async_trait]
    impl ModelListing for CountingListing {
        async fn list_models(&self) -> Result<Vec<ModelRecord>, ProviderError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.rows.clone())
        }
    }

    struct GatedFailingListing {
        calls: Arc<AtomicUsize>,
        succeed: Arc<std::sync::atomic::AtomicBool>,
        gate: tokio::sync::watch::Receiver<bool>,
        arrived: Arc<tokio::sync::Semaphore>,
    }
    #[async_trait]
    impl ModelListing for GatedFailingListing {
        async fn list_models(&self) -> Result<Vec<ModelRecord>, ProviderError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.arrived.add_permits(1);
            self.gate.clone().wait_for(|open| *open).await.unwrap();
            if self.succeed.load(Ordering::SeqCst) {
                return Ok(vec![ModelRecord::new("bravo-1")]);
            }
            let mut err = ProviderError::new(ErrorKind::Transient, DeliveryState::NotSent);
            err.message = "unavailable".into();
            Err(err)
        }
    }

    struct ListingOnlyAdapter {
        id: ProviderId,
        listing: Box<dyn ModelListing>,
        codec: mixdog_core_api::domain::mock::MockProvider,
        retry: RetryPolicy,
    }
    #[async_trait]
    impl ProviderAdapter for ListingOnlyAdapter {
        fn id(&self) -> &ProviderId {
            &self.id
        }
        fn codec(&self) -> &dyn WireCodec {
            self.codec.codec()
        }
        fn retry_policy(&self) -> &RetryPolicy {
            &self.retry
        }
        fn keepalive(&self) -> &KeepaliveSchedule {
            &KeepaliveSchedule::SPEC
        }
        fn models(&self) -> Option<&dyn ModelListing> {
            Some(&*self.listing)
        }
        async fn attempt(&self, _: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
            unreachable!("picker test never sends")
        }
        fn release_send(&self, _: &str) {}
    }

    struct PickerBuilder {
        codex: Arc<dyn ProviderAdapter>,
        other_ok: Arc<dyn ProviderAdapter>,
        other_failing: Arc<dyn ProviderAdapter>,
    }
    #[async_trait]
    impl ProviderBuilder for PickerBuilder {
        async fn build(&self, name: &str, _: &Value) -> Result<Arc<dyn ProviderAdapter>, String> {
            match name {
                "openai-oauth" => Ok(self.codex.clone()),
                "custom-aaaa" => Ok(self.other_ok.clone()),
                "custom-bbbb" => Ok(self.other_failing.clone()),
                other => Err(format!("unexpected provider {other}")),
            }
        }
        async fn custom_key_ids(&self, _: &str) -> Result<Vec<String>, String> {
            Ok(Vec::new())
        }
        fn available(&self, _: &str) -> bool {
            true
        }
        async fn oauth_credentials_usable(&self, name: &str) -> Result<bool, String> {
            Ok(name == "openai-oauth")
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let io = || CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
    let now_epoch = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    let clock = Arc::new(AtomicU64::new(now_epoch));
    std::fs::write(dir.path().join("modelsdev-catalog.json"), format!("{{\"fetchedAt\":{now_epoch},\"data\":{{}}}}\n")).unwrap();
    std::fs::write(dir.path().join("litellm-catalog.json"), format!("{{\"fetchedAt\":{now_epoch},\"data\":{{}}}}\n")).unwrap();

    let catalog_clock = Arc::clone(&clock);
    let catalog = Arc::new(
        CatalogService::composed(
            CatalogSnapshot::default(),
            Vec::new(),
            Arc::new(Offline),
            dir.path().to_path_buf(),
            io(),
            mixdog_rt::testing::tokens().cpu_bulk,
        )
        .await
        .with_clock(Arc::new(move || catalog_clock.load(Ordering::SeqCst))),
    );

    let (npm_gate, npm_gate_rx) = tokio::sync::watch::channel(true);
    let npm_arrived = Arc::new(tokio::sync::Semaphore::new(0));
    let npm = Arc::new(GatedNpm { version: Mutex::new("0.171.0".into()), calls: AtomicUsize::new(0), gate: npm_gate_rx, arrived: npm_arrived.clone() });
    let backend = Arc::new(CodexBackend { urls: Mutex::new(Vec::new()) });
    let versions_clock = Arc::clone(&clock);
    let versions =
        ClientVersions::with_clock(npm.clone(), dir.path().to_path_buf(), io(), Arc::new(NoEnv), Arc::new(move || versions_clock.load(Ordering::SeqCst)));
    let identity = CodexIdentity { installation_id: "i".into(), user_agent: "ua".into(), version: versions.codex_live(), beta_features: "b".into() };
    let codec = OpenAiCodec::new(OpenAiConfig::codex(false, identity, Arc::new(NoFacts), Arc::new(Ctx)), TransportKind::Http1);
    let models = OpenAiModels::new(codec.clone(), backend.clone(), Arc::new(Creds), ListingLookup::new());
    let codex_adapter: Arc<dyn ProviderAdapter> =
        Arc::new(CodexModelsAdapter { id: ProviderId::from("openai-oauth"), codec, models, retry: RetryPolicy::codex_default() });
    let codex = VersionedAdapter::wrap(codex_adapter, Dialect::Codex, versions);

    let other_calls = Arc::new(AtomicUsize::new(0));
    let other_ok: Arc<dyn ProviderAdapter> = Arc::new(ListingOnlyAdapter {
        id: ProviderId::from("custom-aaaa"),
        listing: Box::new(CountingListing { calls: other_calls.clone(), rows: vec![ModelRecord::new("other-1")] }),
        codec: mixdog_core_api::domain::mock::MockProvider::new([]),
        retry: RetryPolicy::codex_default(),
    });

    let (failing_gate, failing_gate_rx) = tokio::sync::watch::channel(true);
    let failing_arrived = Arc::new(tokio::sync::Semaphore::new(0));
    let failing_calls = Arc::new(AtomicUsize::new(0));
    let failing_succeed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let other_failing: Arc<dyn ProviderAdapter> = Arc::new(ListingOnlyAdapter {
        id: ProviderId::from("custom-bbbb"),
        listing: Box::new(GatedFailingListing {
            calls: failing_calls.clone(),
            succeed: failing_succeed.clone(),
            gate: failing_gate_rx,
            arrived: failing_arrived.clone(),
        }),
        codec: mixdog_core_api::domain::mock::MockProvider::new([]),
        retry: RetryPolicy::codex_default(),
    });

    let providers_cfg = json!({
        "openai-oauth": { "enabled": true },
        "custom-aaaa": { "type": "custom", "schemaVersion": 2, "name": "Alpha", "protocol": "openai-chat", "baseURL": "http://127.0.0.1:9/a/v1", "auth": "none", "enabled": true },
        "custom-bbbb": { "type": "custom", "schemaVersion": 2, "name": "Bravo", "protocol": "openai-chat", "baseURL": "http://127.0.0.1:9/b/v1", "auth": "none", "enabled": true }
    });
    let lanes = ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
    let path = dir.path().join("mixdog-config.json");
    std::fs::write(&path, serde_json::to_vec(&json!({ "agent": { "providers": providers_cfg } })).unwrap()).unwrap();
    let (config, _) = Config::open(path, Arc::new(MockStatePublisher::default()), lanes).await.unwrap();

    let builder: Arc<dyn ProviderBuilder> = Arc::new(PickerBuilder { codex, other_ok, other_failing });
    let registry = Arc::new(ProviderRegistry::new(builder.clone()));
    let readiness = ProviderReadiness::new(registry.clone(), catalog.clone());
    let env: Arc<dyn Environment> = Arc::new(NoEnv);
    let keys = ApiKeyStore::new(Arc::new(MemoryVault::default()), env.clone(), false);
    let effective = Arc::new(EffectiveProviders::new(builder, keys, env));
    let initial = providers_cfg.as_object().cloned().unwrap();
    readiness.set_providers(initial.clone());
    let host = ListHost::new(readiness.clone(), effective, config.clone(), Arc::new(Obj::new), initial);
    let service = Arc::new(ModelListService {
        catalog: catalog.clone(),
        config,
        primary_provider: Arc::new(|| "openai-oauth".to_owned()),
        unsupported: Arc::new(UnsupportedEfforts::default()),
        host: Some(host.clone()),
    });

    let row_ids = |rows: &[Value]| -> Vec<String> {
        let mut ids: Vec<String> = rows.iter().map(|r| r["id"].as_str().unwrap().to_owned()).collect();
        ids.sort();
        ids
    };

    // 1) Initial load under npm 0.171.0: catalog is adopted with openai-oauth=Ok, custom-aaaa=Ok, custom-bbbb=Missing.
    readiness.ensure_providers_ready(None).await.unwrap();
    readiness.settle_refreshes().await;
    let first = service.rows(false, false).await.unwrap();
    assert!(service.cache_loaded(), "initial partial catalog is adopted");
    assert_eq!(row_ids(&first), ["gpt-5.5", "other-1"]);
    assert_eq!(catalog.snapshot().status.get(&ProviderId::from("openai-oauth")), Some(&ProviderStatus::Ok));
    assert_eq!(catalog.snapshot().status.get(&ProviderId::from("custom-aaaa")), Some(&ProviderStatus::Ok));
    let npm_after_first = npm.calls.load(Ordering::SeqCst);
    let backend_after_first = backend.urls.lock().unwrap().len();
    let other_after_first = other_calls.load(Ordering::SeqCst);
    let failing_after_first = failing_calls.load(Ordering::SeqCst);
    while let Ok(permit) = npm_arrived.try_acquire() {
        permit.forget();
    }
    while let Ok(permit) = failing_arrived.try_acquire() {
        permit.forget();
    }

    // 2) npm publishes 0.172.0 (unlocking gpt-6.2-astra) within 24 h TTL and within custom-bbbb's 30 s backoff.
    clock.fetch_add(10_000, Ordering::SeqCst);
    *npm.version.lock().unwrap() = "0.172.0".into();
    npm_gate.send_replace(false);

    // Quick read returns cached rows immediately without waiting on npm and starts no lookup.
    let quick =
        tokio::time::timeout(Duration::from_secs(2), service.rows(false, true)).await.expect("quick read must return at once without waiting on npm").unwrap();
    assert_eq!(row_ids(&quick), ["gpt-5.5", "other-1"]);
    assert_eq!(npm.calls.load(Ordering::SeqCst), npm_after_first, "quick read starts no lookup");

    // Two concurrent full reopens coalesce into one npm lookup while another quick read still returns at once.
    let s1 = service.clone();
    let s2 = service.clone();
    let full1 = tokio::spawn(async move { s1.rows(false, false).await });
    tokio::time::timeout(Duration::from_secs(2), npm_arrived.acquire()).await.expect("picker reopen must ask npm for live Codex version").unwrap().forget();
    let full2 = tokio::spawn(async move { s2.rows(false, false).await });
    tokio::time::timeout(Duration::from_secs(2), host.joined.acquire())
        .await
        .expect("second concurrent reopen must join the flight in progress")
        .unwrap()
        .forget();
    let quick_during =
        tokio::time::timeout(Duration::from_secs(2), service.rows(false, true)).await.expect("quick read during in-flight reopen must return at once").unwrap();
    assert_eq!(row_ids(&quick_during), ["gpt-5.5", "other-1"]);

    npm_gate.send_replace(true);
    let (r1, r2) = (full1.await.unwrap().unwrap(), full2.await.unwrap().unwrap());
    assert_eq!(row_ids(&r1), ["gpt-5.5", "gpt-6.2-astra", "other-1"], "model unlocked by 0.172.0 appears on reopen");
    assert_eq!(row_ids(&r2), ["gpt-5.5", "gpt-6.2-astra", "other-1"]);
    assert_eq!(npm.calls.load(Ordering::SeqCst), npm_after_first + 1, "exactly one coalesced npm lookup per open");
    assert_eq!(backend.urls.lock().unwrap().len(), backend_after_first + 1);
    assert_eq!(backend.urls.lock().unwrap().last().map(String::as_str), Some("https://chatgpt.com/backend-api/codex/models?client_version=0.172.0"));
    assert_eq!(other_calls.load(Ordering::SeqCst), other_after_first, "other Ok provider is not asked again");
    assert_eq!(failing_calls.load(Ordering::SeqCst), failing_after_first, "failing provider inside backoff is not asked again");

    // 3) Reopen when npm still reports 0.172.0: one npm lookup, zero Codex backend fetches (served fresh from disk).
    let quick_same = service.rows(false, true).await.unwrap();
    assert_eq!(row_ids(&quick_same), ["gpt-5.5", "gpt-6.2-astra", "other-1"]);
    let same = service.rows(false, false).await.unwrap();
    assert_eq!(row_ids(&same), ["gpt-5.5", "gpt-6.2-astra", "other-1"]);
    assert_eq!(npm.calls.load(Ordering::SeqCst), npm_after_first + 2);
    assert_eq!(backend.urls.lock().unwrap().len(), backend_after_first + 1, "unchanged live version uses fresh disk roster");
    assert_eq!(other_calls.load(Ordering::SeqCst), other_after_first);

    // 4) Non-Codex overdue rule unchanged: once custom-bbbb passes its backoff, reopen asks it in the background
    // without waiting, and once complete, quick still omits catalogComplete because Codex revalidates on open.
    let (recovered_tx, recovered_rx) = tokio::sync::oneshot::channel();
    let recovered_tx = Mutex::new(Some(recovered_tx));
    let moved = registry.clone();
    catalog.on_late_answer(move || {
        moved.bump_catalog_revision();
        if let Some(tx) = recovered_tx.lock().unwrap().take() {
            let _ = tx.send(());
        }
    });
    clock.fetch_add(RETRY_AFTER_MS, Ordering::SeqCst);
    failing_succeed.store(true, Ordering::SeqCst);
    failing_gate.send_replace(false);
    let after_backoff =
        tokio::time::timeout(Duration::from_secs(2), service.rows(false, false)).await.expect("reopen must not wait on overdue non-Codex provider").unwrap();
    assert_eq!(row_ids(&after_backoff), ["gpt-5.5", "gpt-6.2-astra", "other-1"]);
    tokio::time::timeout(Duration::from_secs(2), failing_arrived.acquire())
        .await
        .expect("overdue non-Codex provider was asked in the background")
        .unwrap()
        .forget();
    failing_gate.send_replace(true);
    tokio::time::timeout(Duration::from_secs(2), recovered_rx).await.expect("late recovery answer landed").unwrap();
    assert!(catalog.snapshot().complete(), "every provider is now Ok");
    // Re-adopt after late answer bumped revision, then confirm quick omits catalogComplete even on a complete catalog.
    let settled = service.rows(false, false).await.unwrap();
    assert_eq!(row_ids(&settled), ["bravo-1", "gpt-5.5", "gpt-6.2-astra", "other-1"]);
    assert!(service.cache_loaded());
    let quick_complete = service.rows(false, true).await.unwrap();
    assert_eq!(row_ids(&quick_complete), ["bravo-1", "gpt-5.5", "gpt-6.2-astra", "other-1"]);
    assert!(
        quick_complete.iter().all(|row| row.get("catalogComplete").is_none()),
        "quick must omit catalogComplete when Codex revalidates so callers follow up with quick:false"
    );
}
