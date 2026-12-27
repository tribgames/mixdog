//! The model listing of the compat family: the request each provider makes (URL, header order, credential), the shapes
//! of roster it reads, which rows it lists, what each provider adds to a row, and how a refusal or a broken answer
//! fails.

use std::sync::Arc;
use std::sync::Mutex;

use async_trait::async_trait;
use bytes::Bytes;
use mixdog_ai::providers::compat::adapter::ApiKeySource;
use mixdog_ai::providers::compat::adapter::CompatAdapter;
use mixdog_ai::providers::compat::chat::CompatChatCodec;
use mixdog_ai::providers::compat::chat::CompatConfig;
use mixdog_ai::providers::compat::profile::CompatProfile;
use mixdog_ai::providers::compat::profile::ListingShape;
use mixdog_ai::transport::BodyStream;
use mixdog_ai::transport::Exchange;
use mixdog_ai::transport::HttpResponse;
use mixdog_ai::transport::HttpSend;
use mixdog_core_api::domain::provider::ModelListing;
use mixdog_core_api::domain::provider::ModelRecord;
use mixdog_core_api::domain::provider::ProviderAdapter;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::TransportFault;
use mixdog_core_api::domain::provider::WireRequest;
use serde_json::Value;
use serde_json::json;

struct Body(Option<Vec<u8>>);

#[async_trait]
impl BodyStream for Body {
    async fn next(&mut self) -> Option<Result<Bytes, TransportFault>> {
        self.0.take().map(|b| Ok(Bytes::from(b)))
    }
}

/// Answers each request with the next scripted (status, body); the last answer repeats.
struct Answers {
    script: Mutex<Vec<(u16, Vec<u8>)>>,
    sent: Mutex<Vec<WireRequest>>,
}

impl Answers {
    fn new(script: Vec<(u16, Value)>) -> Arc<Self> {
        let script = script.into_iter().map(|(status, body)| (status, body.to_string().into_bytes())).collect();
        Arc::new(Self { script: Mutex::new(script), sent: Mutex::default() })
    }

    fn raw(status: u16, body: &str) -> Arc<Self> {
        Arc::new(Self { script: Mutex::new(vec![(status, body.as_bytes().to_vec())]), sent: Mutex::default() })
    }

    fn requests(&self) -> Vec<WireRequest> {
        self.sent.lock().unwrap().clone()
    }
}

#[async_trait]
impl HttpSend for Answers {
    async fn send(&self, request: WireRequest, _exchange: Exchange) -> Result<HttpResponse, ProviderError> {
        self.sent.lock().unwrap().push(request);
        let mut script = self.script.lock().unwrap();
        let (status, body) = if script.len() > 1 { script.remove(0) } else { script[0].clone() };
        Ok(HttpResponse { status, headers: vec![], body: Box::new(Body(Some(body))) })
    }
}

struct Key {
    current: Mutex<String>,
    reloads: Mutex<u32>,
}

#[async_trait]
impl ApiKeySource for Key {
    async fn key(&self) -> Result<String, ProviderError> {
        Ok(self.current.lock().unwrap().clone())
    }
    async fn reload(&self) -> Result<String, ProviderError> {
        *self.reloads.lock().unwrap() += 1;
        *self.current.lock().unwrap() = "reloaded-key".into();
        Ok("reloaded-key".into())
    }
}

fn key(value: &str) -> Arc<Key> {
    Arc::new(Key { current: Mutex::new(value.into()), reloads: Mutex::new(0) })
}

fn adapter(profile: CompatProfile, http: Arc<Answers>, key: Arc<Key>, _unused: Option<()>) -> CompatAdapter {
    let config = CompatConfig::for_profile(&profile);
    CompatAdapter::new(CompatChatCodec::new(profile, config), http, Some(key))
}

fn ids(rows: &[ModelRecord]) -> Vec<&str> {
    rows.iter().map(|r| r.id.as_str()).collect()
}

fn header<'a>(request: &'a WireRequest, name: &str) -> Option<&'a str> {
    request.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}

fn roster_profiles() -> Vec<CompatProfile> {
    [
        CompatProfile::xai(),
        CompatProfile::deepseek(),
        CompatProfile::openrouter(),
        CompatProfile::mimo_oauth(),
        CompatProfile::muse_code_oauth(),
        CompatProfile::command_code_oauth(),
    ]
    .into_iter()
    .collect()
}

#[tokio::test]
async fn a_roster_is_read_from_data_or_as_a_bare_array_and_anything_else_lists_nothing() {
    let rows = json!([{"id": "model-a"}, {"id": "model-b"}]);
    for (what, answer, listed) in [
        ("data array", json!({"data": rows}), vec!["model-a", "model-b"]),
        ("bare array", rows.clone(), vec!["model-a", "model-b"]),
        ("data that is not an array", json!({"data": "oops"}), vec![]),
        ("an object without data", json!({"models": rows}), vec![]),
        ("a scalar", json!(7), vec![]),
    ] {
        let adapter = adapter(CompatProfile::deepseek(), Answers::new(vec![(200, answer)]), key("k"), None);
        let found = adapter.list_models().await.unwrap_or_else(|e| panic!("{what}: {e:?}"));
        assert_eq!(ids(&found), listed, "{what}");
    }
}

#[tokio::test]
async fn a_refused_listing_fails_with_the_status_and_never_echoes_the_key() {
    for profile in roster_profiles() {
        let id = profile.id;
        let bad = json!({"error": {"message": "bad key the-secret-key", "code": "invalid_api_key"}});
        for status in [401_u16, 403, 500] {
            // A decorated roster shows its seed roster on a failure other than a refused key.
            let decorated = matches!(profile.listing.shape, ListingShape::Decorated { .. });
            let http = Answers::new(vec![(status, bad.clone())]);
            let result = adapter(profile.clone(), http, key("the-secret-key"), None).list_models().await;
            match result {
                Ok(rows) => assert!(decorated && status != 401 && !rows.is_empty(), "{id} {status}: listed {:?}", ids(&rows)),
                Err(error) => {
                    assert_eq!(error.status, Some(status), "{id} {status}");
                    assert!(!error.message.contains("the-secret-key"), "{id} {status}: {}", error.message);
                }
            }
        }
    }
}

#[tokio::test]
async fn the_decorated_listing_shows_the_seed_roster_when_the_roster_is_empty_or_unreachable_but_not_when_the_key_is_refused() {
    let profile = CompatProfile::mimo_oauth();
    let ListingShape::Decorated { default_levels, seed_when_empty } = profile.listing.shape else { panic!("MiMo's listing is decorated") };
    assert!(seed_when_empty);
    // The seed stands in for the failed fetch and carries its failure, told when it is the user's to fix (a refused plan).
    for (what, status, body) in [
        ("empty roster", 200, json!({"data": []})),
        ("server error", 500, json!({"error": "boom"})),
        ("forbidden", 403, json!({"error": {"message": "no plan"}})),
    ] {
        let listed =
            adapter(profile.clone(), Answers::new(vec![(status, body)]), key("k"), None).list_roster().await.unwrap_or_else(|e| panic!("{what}: {e:?}"));
        assert!(!listed.rows.is_empty(), "{what}: the seed roster is shown");
        assert!(listed.rows.iter().all(|r| r.reasoning_content_field.as_deref() == Some("reasoning_content")), "{what}");
        assert_eq!(listed.cause.as_ref().and_then(|cause| cause.status), (status != 200).then_some(status), "{what}: the failure travels with the seed");
        assert_eq!(listed.cause.as_ref().is_some_and(|cause| cause.user_can_act()), status == 403, "{what}");
    }
    let refused = adapter(profile.clone(), Answers::new(vec![(401, json!({"error": {"message": "no"}}))]), key("k"), None).list_models().await;
    assert_eq!(refused.unwrap_err().status, Some(401), "a refused key is the caller's to hear");
    // A roster that has rows is listed as it is, each row given the default ladder when it declares none.
    let rows =
        adapter(profile, Answers::new(vec![(200, json!({"data": [{"id": "m-1", "name": " Model One "}]}))]), key("k"), None).list_models().await.unwrap();
    assert_eq!(ids(&rows), ["m-1"]);
    assert_eq!(rows[0].name.as_deref(), Some("Model One"), "the name the roster states, trimmed");
    assert_eq!(rows[0].reasoning_levels, default_levels.iter().map(|l| (*l).to_owned()).collect::<Vec<_>>());
}

fn go_profile() -> (CompatProfile, &'static str, &'static str) {
    let profile = CompatProfile::opencode_go();
    let ListingShape::ConsoleConfig { url, provider_key } = profile.listing.shape else { panic!("OpenCode Go reads the console config") };
    (profile, url, provider_key)
}

#[tokio::test]
async fn opencode_go_lists_the_console_configs_models_with_their_limits_prices_and_reasoning() {
    let (profile, url, provider_key) = go_profile();
    let config = json!({"providers": {provider_key: {"package": "@ai-sdk/openai-compatible", "models": {
        "model-one": {
            "name": " Model One ",
            "limit": {"context": 200_000, "output": 8_000},
            "cost": {"input": 1.5, "output": 6.0, "cache": {"read": 0.15, "write": 1.875}},
            "capabilities": {"reasoning": {"supported": true, "effort": ["low", "high", ""]}},
        },
        "model-two": {"package": "@ai-sdk/openai", "limit": {"context": 0, "output": -1}},
        "model-off": {"disabled": true},
    }}}});
    let http = Answers::new(vec![(200, config)]);
    let (_dir, lookup) = go_base(provider_key, &["model-off"]).await;
    let adapter = adapter(profile.clone(), http.clone(), key("access-token"), None).with_listing_lookup(lookup);
    let rows = adapter.list_models().await.unwrap();
    assert_eq!(ids(&rows), ["model-one", "model-two"], "a disabled model is not listed");
    let sent = http.requests();
    assert_eq!((sent[0].method.as_str(), sent[0].url.as_str()), ("GET", url));
    assert_eq!(header(&sent[0], "authorization"), Some("Bearer access-token"));
    let one = &rows[0];
    assert_eq!(one.name.as_deref(), Some("Model One"));
    assert_eq!((one.context_window, one.max_output_tokens), (Some(200_000), Some(8_000)));
    assert_eq!(
        (one.input_cost_per_m, one.output_cost_per_m, one.cache_read_cost_per_m, one.cache_write_cost_per_m),
        (Some(1.5), Some(6.0), Some(0.15), Some(1.875))
    );
    assert_eq!((one.supports_reasoning, one.reasoning_levels.clone()), (Some(true), vec!["low".to_owned(), "high".to_owned()]), "empty levels are dropped");
    let two = &rows[1];
    assert_eq!(two.name.as_deref(), Some("model-two"), "no name: the id");
    assert_eq!((two.context_window, two.max_output_tokens), (None, None), "a limit that is not positive states nothing");
    // Each model's wire follows its package, the provider's package standing in for a model that names none. The
    // listing hands the wires to the adapter as the per-model wires, so the route reads as an override.
    let wire = |model: &str| {
        let adapter = &adapter;
        let model = model.to_owned();
        async move { adapter.wire_routing().expect("routed").resolve_wire_route(&model, &Default::default()).await.unwrap().map(|r| (r.wire, r.source)) }
    };
    assert_eq!(wire("model-one").await, Some(("chat".to_owned(), "override".to_owned())));
    assert_eq!(wire("model-two").await, Some(("responses".to_owned(), "override".to_owned())));
}

#[tokio::test]
async fn the_console_config_reloads_a_refused_token_once_and_fails_when_it_is_refused_again() {
    let (profile, _, provider_key) = go_profile();
    let config = json!({"providers": {provider_key: {"models": {"m": {"name": "M"}}}}});
    let source = key("stale");
    let http = Answers::new(vec![(401, json!({"error": "expired"})), (200, config)]);
    let (_dir, lookup) = go_base(provider_key, &["m"]).await;
    let rows = adapter(profile.clone(), http.clone(), source.clone(), None).with_listing_lookup(lookup).list_models().await.unwrap();
    assert_eq!(ids(&rows), ["m"]);
    let sent = http.requests();
    assert_eq!((sent.len(), *source.reloads.lock().unwrap()), (2, 1));
    assert_eq!(header(&sent[0], "authorization"), Some("Bearer stale"));
    assert_eq!(header(&sent[1], "authorization"), Some("Bearer reloaded-key"));

    let source = key("stale");
    let http = Answers::new(vec![(401, json!({"error": "expired"}))]);
    let error = adapter(profile, http.clone(), source.clone(), None).list_models().await.unwrap_err();
    assert_eq!(error.status, Some(401));
    assert_eq!((http.requests().len(), *source.reloads.lock().unwrap()), (2, 1), "one reload, one more try");
}

async fn models_dev_lookup(document: Value) -> (tempfile::TempDir, mixdog_ai::catalog::ListingLookup) {
    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let io = mixdog_ai::oauth::CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
    let metadata = mixdog_ai::catalog::ModelsDevSource::new(Answers::new(vec![(200, document)]), dir.path().to_path_buf(), io);
    let service = mixdog_ai::catalog::CatalogService::cold_start(mixdog_ai::catalog::CatalogSnapshot::default(), Vec::new(), metadata).await;
    let lookup = service.listing_lookup();
    lookup.load_models_dev().await;
    (dir, lookup)
}

/// A resident models.dev table whose `provider_key` lists `models` with no facts of their own.
async fn go_base(provider_key: &str, models: &[&str]) -> (tempfile::TempDir, mixdog_ai::catalog::ListingLookup) {
    let rows: serde_json::Map<String, Value> = models.iter().map(|id| ((*id).to_owned(), json!({"id": id}))).collect();
    models_dev_lookup(json!({ provider_key: {"models": rows} })).await
}

/// Regression: after a good listing, a refresh whose config leaves nothing usable, or whose models.dev base is not
/// resident, keeps the kept roster on screen and on disk, marks it stale, and records why.
#[tokio::test]
async fn a_failed_refresh_after_a_good_one_keeps_the_roster_and_records_its_reason() {
    use mixdog_ai::catalog::{CatalogSnapshot, ListingLookup, ModelSource, OauthModelCache, ProviderCatalog, ProviderStatus};
    use mixdog_protocol::ProviderId;

    let (profile, _, provider_key) = go_profile();
    let (_base_dir, lookup) = go_base(provider_key, &["glm-5", "kimi-k2.5"]).await;
    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let io = mixdog_ai::oauth::CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
    let cache = OauthModelCache::new(dir.path().to_path_buf(), io).with_clock(Arc::new(|| 1_800_000_000_000));
    let provider = ProviderId::from(profile.id);
    let source = |config: Value, lookup: ListingLookup| {
        let go = adapter(profile.clone(), Answers::new(vec![(200, config)]), key("k"), None).with_listing_lookup(lookup);
        ModelSource::of_adapter(provider.clone(), Arc::new(go) as Arc<dyn ProviderAdapter>).expect("a listing adapter").with_oauth_cache(cache.clone())
    };
    let roster_file = || std::fs::read_dir(dir.path()).unwrap().map(|entry| std::fs::read(entry.unwrap().path()).unwrap()).collect::<Vec<_>>();
    let shown = |catalog: &ProviderCatalog| catalog.snapshot().models_of(&provider).iter().map(|m| m.id.clone()).collect::<Vec<_>>();

    let good = json!({"providers": {provider_key: {"models": {"glm-5": {"name": "GLM-5 Org"}}}}});
    let all_disabled = json!({"providers": {provider_key: {"models": {"glm-5": {"disabled": true}, "kimi-k2.5": {"disabled": true}}}}});
    let overlay_alone = json!({"providers": {provider_key: {"models": {"org-model": {"name": "Org"}}}}});
    // Settings is told the reason the user can act on (nothing enabled), never a base not read yet.
    for (what, config, failing_lookup, reason, told) in [
        ("nothing usable", all_disabled, lookup.clone(), "has no available OpenCode Go models", true),
        ("no base", overlay_alone, ListingLookup::new(), "isn't available yet", false),
    ] {
        let catalog = ProviderCatalog::new(CatalogSnapshot::default());
        catalog.refresh(&[source(good.clone(), lookup.clone())]).await;
        assert_eq!(catalog.snapshot().status.get(&provider), Some(&ProviderStatus::Ok), "{what}");
        assert_eq!(shown(&catalog), ["glm-5", "kimi-k2.5"], "{what}");
        let kept = roster_file();
        assert_eq!(kept.len(), 1, "{what}: the good roster is kept");

        catalog.refresh(&[source(config, failing_lookup).bypassing_cache()]).await;
        let snapshot = catalog.snapshot();
        assert!(matches!(snapshot.status.get(&provider), Some(ProviderStatus::Stale { .. })), "{what}: {:?}", snapshot.status);
        assert_eq!(shown(&catalog), ["glm-5", "kimi-k2.5"], "{what}: the kept roster stays");
        let failure = snapshot.reason(&provider).unwrap_or_else(|| panic!("{what}: no reason recorded"));
        assert!(failure.message.contains(reason), "{what}: {}", failure.message);
        assert_eq!(failure.told, told, "{what}: told only when the user can act on it");
        assert_eq!(roster_file(), kept, "{what}: the kept roster is not overwritten");
    }
}

/// Answers the one scripted body once `open` is notified, counting what it was asked; `arrived` is notified as each request
/// arrives.
struct Gated {
    body: Value,
    open: Arc<tokio::sync::Notify>,
    arrived: Arc<tokio::sync::Notify>,
    asked: Mutex<usize>,
}

impl Gated {
    fn new(body: Value) -> Arc<Self> {
        Arc::new(Self { body, open: Arc::default(), arrived: Arc::default(), asked: Mutex::default() })
    }
}

#[async_trait]
impl HttpSend for Gated {
    async fn send(&self, _request: WireRequest, _exchange: Exchange) -> Result<HttpResponse, ProviderError> {
        *self.asked.lock().unwrap() += 1;
        self.arrived.notify_one();
        self.open.notified().await;
        Ok(HttpResponse { status: 200, headers: vec![], body: Box::new(Body(Some(self.body.to_string().into_bytes()))) })
    }
}

/// Regression: on a first run with no models.dev copy resident, the table's load starts with the console read; the
/// configured enabled models are listed as soon as the console answers, while the table is still on its way (so no listing
/// deadline is waited out), and the whole roster lands once the table arrives.
#[tokio::test]
async fn a_first_listing_over_a_cold_models_dev_table_lists_the_configured_models_at_once_and_completes_when_it_arrives() {
    use mixdog_ai::catalog::{CatalogService, CatalogSnapshot, ModelSource, ModelsDevSource, ProviderCatalog, ProviderStatus};
    use mixdog_protocol::ProviderId;

    let (profile, _, provider_key) = go_profile();
    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let io = mixdog_ai::oauth::CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
    let table = json!({provider_key: {"models": {"glm-5": {"id": "glm-5", "limit": {"context": 200_000}}, "kimi-k2.5": {"id": "kimi-k2.5"}}}});
    let models_dev = Gated::new(table);
    let open = models_dev.open.clone();
    let metadata = ModelsDevSource::new(models_dev.clone(), dir.path().to_path_buf(), io);
    let service = CatalogService::cold_start(CatalogSnapshot::default(), Vec::new(), metadata).await;
    let lookup = service.listing_lookup();
    assert!(!lookup.models_dev_resident(), "no models.dev copy is resident");

    let config = Answers::new(vec![(200, json!({"providers": {provider_key: {"models": {"glm-5": {"name": "GLM-5 Org"}}}}}))]);
    let go = adapter(profile.clone(), config.clone(), key("k"), None).with_listing_lookup(lookup);
    let provider = ProviderId::from(profile.id);
    let source = ModelSource::of_adapter(provider.clone(), Arc::new(go) as Arc<dyn ProviderAdapter>).expect("a listing adapter");
    let catalog = ProviderCatalog::new(CatalogSnapshot::default());
    let (landed, completed) = tokio::sync::oneshot::channel::<()>();
    let landed = Mutex::new(Some(landed));
    catalog.on_late_answer(move || {
        if let Some(landed) = landed.lock().unwrap().take() {
            let _ = landed.send(());
        }
    });
    let shown = |catalog: &ProviderCatalog| {
        catalog.snapshot().models_of(&provider).iter().map(|m| (m.id.clone(), m.name.clone(), m.context_window)).collect::<Vec<_>>()
    };

    let outcome = catalog.refresh(&[source]).await;
    assert!(outcome.failed.is_empty(), "{:?}", outcome.failed.iter().map(|(_, error)| &error.message).collect::<Vec<_>>());
    assert_eq!(*models_dev.asked.lock().unwrap(), 1, "the table's load started with the console read");
    assert!(matches!(catalog.snapshot().status.get(&provider), Some(ProviderStatus::Stale { .. })), "{:?}", catalog.snapshot().status);
    assert_eq!(shown(&catalog), [("glm-5".to_owned(), Some("GLM-5 Org".to_owned()), None)], "the configured models, usable at once");
    assert!(catalog.snapshot().reason(&provider).is_some_and(|reason| !reason.told), "a table on its way is recorded, not told");

    open.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(30), completed).await.expect("the whole roster landed").unwrap();
    assert_eq!(catalog.snapshot().status.get(&provider), Some(&ProviderStatus::Ok));
    assert_eq!(
        shown(&catalog),
        [("glm-5".to_owned(), Some("GLM-5 Org".to_owned()), Some(200_000)), ("kimi-k2.5".to_owned(), Some("kimi-k2.5".to_owned()), None)],
        "the configured model completed by the table, and the table's own, named by its id as `catalogRow` names a row with none"
    );
    assert!(catalog.snapshot().reason(&provider).is_none(), "the provider's answer cleared the reason");
    assert_eq!(*models_dev.asked.lock().unwrap(), 1, "the one load of the table");
    assert_eq!(config.requests().len(), 1, "the whole roster completes the console's first answer, never a second request");
}
