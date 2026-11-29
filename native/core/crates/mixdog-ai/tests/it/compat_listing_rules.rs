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
use mixdog_core_api::domain::provider::Provenance;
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
async fn a_listing_is_one_get_of_the_models_endpoint_with_the_bearer_and_a_fixed_header_order() {
    for profile in roster_profiles() {
        let id = profile.id;
        let rules = profile.listing;
        let http = Answers::new(vec![(200, json!({"data": [{"id": "model-a"}]}))]);
        let adapter = adapter(profile.clone(), http.clone(), key("the-key"), None);
        adapter.list_models().await.unwrap_or_else(|e| panic!("{id}: {e:?}"));
        let sent = http.requests();
        assert_eq!(sent.len(), 1, "{id}: one fetch, no retry");
        assert_eq!((sent[0].method.as_str(), sent[0].url.as_str()), ("GET", format!("{}/models", profile.base_url).as_str()), "{id}");
        assert_eq!(header(&sent[0], "authorization"), Some("Bearer the-key"), "{id}");
        let names: Vec<&str> = sent[0].headers.iter().map(|(k, _)| k.as_str()).collect();
        if rules.plain_fetch {
            assert_eq!(names[0], "authorization", "{id}: the generic class sends the bearer first");
        } else {
            assert_eq!((names[0], *names.last().unwrap()), ("accept", "authorization"), "{id}: accept first, the bearer last");
        }
    }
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
async fn a_row_with_a_dropped_id_is_never_listed() {
    for profile in roster_profiles() {
        let rules = profile.listing;
        let id = profile.id;
        let Some(part) = rules.drop_id_containing.first() else { continue };
        let dropped = format!("x-{part}-y");
        let http = Answers::new(vec![(200, json!({"data": [{"id": "plain-model"}, {"id": dropped}]}))]);
        let found = adapter(profile, http, key("k"), None).list_models().await.unwrap_or_else(|e| panic!("{id}: {e:?}"));
        assert!(!ids(&found).contains(&dropped.as_str()), "{id}: {:?}", ids(&found));
        if !rules.servable_only {
            assert!(ids(&found).contains(&"plain-model"), "{id}: {:?}", ids(&found));
        }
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
async fn a_body_that_is_not_json_is_an_error_not_an_empty_list() {
    for profile in [CompatProfile::deepseek(), CompatProfile::muse_code_oauth(), CompatProfile::command_code_oauth()] {
        let id = profile.id;
        let error = adapter(profile, Answers::raw(200, "<html>no</html>"), key("k"), None).list_models().await.expect_err(id);
        assert!(!error.message.is_empty(), "{id}");
        // An endpoint that answers a page instead of a model list does so until the user changes it: Settings tells it.
        assert!(error.user_can_act(), "{id}: {error:?}");
    }
    let error = adapter(CompatProfile::command_code_oauth(), Answers::raw(200, "<html>"), key("k"), None).list_models().await.unwrap_err();
    assert_eq!(error.message, "Command Code /provider/v1/models returned invalid JSON", "Command Code names the path");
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

#[tokio::test]
async fn muse_code_lists_the_roster_alone_with_its_labels_and_the_default_ladder() {
    let profile = CompatProfile::muse_code_oauth();
    let ListingShape::Roster { default_levels } = profile.listing.shape else { panic!("Muse Code's listing is the roster alone") };
    let body = json!({"data": [
        {"id": "muse-a", "name": "Muse A", "context_window": 128_000, "max_output_tokens": 16_000, "created": 1_700_000_000},
        {"name": "no id at all"},
        {"id": "muse-b", "display_name": "Muse B"},
    ]});
    let rows = adapter(profile, Answers::new(vec![(200, body)]), key("k"), None).list_models().await.unwrap();
    assert_eq!(ids(&rows), ["muse-a", "muse-b"], "a row with no id is skipped");
    assert_eq!(rows[0].name.as_deref(), Some("Muse A"));
    assert_eq!(rows[1].name.as_deref(), Some("Muse B"), "`name` first, then `display_name`");
    assert!(rows[0].display_name.is_none(), "the label is the row's name alone");
    assert_eq!((rows[0].context_window, rows[0].max_output_tokens, rows[0].created), (Some(128_000), Some(16_000), Some(1_700_000_000)));
    let ladder: Vec<String> = default_levels.iter().map(|l| (*l).to_owned()).collect();
    assert_eq!(rows[1].reasoning_levels, ladder, "a model that does not say it cannot reason gets the default ladder");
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

/// A config that lists no models over a catalog not read yet fails on that catalog, a failure asked again; a config without
/// the provider's entry fails on that, the user's to fix, before any catalog is read.
#[tokio::test]
async fn a_console_config_that_lists_no_models_fails_when_the_catalog_has_none_to_fall_back_on() {
    let (profile, _, provider_key) = go_profile();
    let empty = json!({"providers": {provider_key: {"models": {}}}});
    let error = adapter(profile.clone(), Answers::new(vec![(200, empty)]), key("k"), None).list_models().await.unwrap_err();
    assert!(error.message.contains("isn't available yet") && !error.user_can_act(), "{error:?}");
    let error = adapter(profile, Answers::new(vec![(200, json!({"providers": {}}))]), key("k"), None).list_models().await.unwrap_err();
    assert!(error.message.contains("isn't set up in your OpenCode organization") && error.kind.is_deterministic(), "{error:?}");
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

/// Regression: `providers.opencode-go.models` overlays models.dev instead of replacing the roster, so disabled-only
/// or partial entries still list the remaining models.dev models and inherit unspecified base fields.
#[tokio::test]
async fn a_console_config_models_map_overlays_models_dev_instead_of_replacing_it() {
    let (profile, _, provider_key) = go_profile();
    let models_dev = json!({
        provider_key: {
            "models": {
                "glm-5": {"name": "GLM-5", "provider": {"npm": "@ai-sdk/openai-compatible"}, "limit": {"context": 200_000, "output": 16_000}},
                "kimi-k2.5": {"name": "Kimi K2.5", "provider": {"npm": "@ai-sdk/openai-compatible"}, "limit": {"context": 128_000, "output": 8_000}},
                "minimax-m2.5": {"name": "MiniMax M2.5", "provider": {"npm": "@ai-sdk/anthropic"}, "limit": {"context": 200_000, "output": 16_000}},
            }
        }
    });
    let (_dir, lookup) = models_dev_lookup(models_dev).await;

    // Disabled-only console overlay: remaining models.dev entries stay listed with their declared wires.
    let disabled_only = json!({"providers": {provider_key: {"models": {"glm-5": {"disabled": true}}}}});
    let go = adapter(profile.clone(), Answers::new(vec![(200, disabled_only)]), key("k"), None).with_listing_lookup(lookup.clone());
    let rows = go.list_models().await.unwrap();
    assert_eq!(ids(&rows), ["kimi-k2.5", "minimax-m2.5"]);
    assert_eq!(
        go.wire_routing().expect("routed").resolve_wire_route("minimax-m2.5", &Default::default()).await.unwrap().map(|r| r.wire),
        Some("messages".to_owned()),
        "models.dev per-model npm package survives the overlay"
    );

    // Partial field override plus an extra org model: base fields not overridden remain intact.
    let partial = json!({"providers": {provider_key: {"models": {
        "glm-5": {"name": "GLM-5 Org", "limit": {"context": 100_000}},
        "org-custom": {"name": "Org Custom", "limit": {"context": 64_000, "output": 4_000}},
    }}}});
    let rows = adapter(profile, Answers::new(vec![(200, partial)]), key("k"), None).with_listing_lookup(lookup).list_models().await.unwrap();
    assert_eq!(ids(&rows), ["glm-5", "kimi-k2.5", "minimax-m2.5", "org-custom"]);
    assert_eq!((rows[0].name.as_deref(), rows[0].context_window, rows[0].max_output_tokens), (Some("GLM-5 Org"), Some(100_000), Some(16_000)));
}

/// Regression: a config that leaves no model enabled fails with a reason the user can act on instead of listing nothing.
/// An overlay whose models.dev base cannot be read lists its enabled models alone, as a partial roster that says why; with
/// none enabled it fails on that reason, a failure asked again.
#[tokio::test]
async fn a_console_config_fails_when_nothing_usable_is_left_and_lists_its_models_alone_when_its_base_is_unavailable() {
    let (profile, _, provider_key) = go_profile();
    let (_dir, lookup) = go_base(provider_key, &["glm-5"]).await;
    let all_disabled = json!({"providers": {provider_key: {"models": {"glm-5": {"disabled": true}}}}});
    let go = adapter(profile.clone(), Answers::new(vec![(200, all_disabled.clone())]), key("k"), None).with_listing_lookup(lookup);
    let error = go.list_models().await.unwrap_err();
    assert!(error.message.contains("has no available OpenCode Go models") && error.kind.is_deterministic(), "{error:?}");

    let enabled = json!({"providers": {provider_key: {"models": {"org-model": {"name": "Org", "limit": {"context": 1000}}, "org-off": {"disabled": true}}}}});
    let listed = adapter(profile.clone(), Answers::new(vec![(200, enabled)]), key("k"), None).list_roster().await.unwrap();
    assert_eq!(ids(&listed.rows), ["org-model"]);
    assert_eq!(listed.provenance, Provenance::Partial);
    assert!(listed.cause.as_ref().is_some_and(|cause| cause.message.contains("isn't available yet") && !cause.user_can_act()), "{:?}", listed.cause);

    let error = adapter(profile, Answers::new(vec![(200, all_disabled)]), key("k"), None).list_models().await.unwrap_err();
    assert!(error.message.contains("isn't available yet") && !error.user_can_act(), "{error:?}");
}

/// The reference's alias rules: the provider keeps its own roster, `canonical` names where configured models take their
/// base (none of its other models is added), and a model's base is the one its `modelID` names before its own key. A
/// loaded catalog that has the canonical provider's rows and none of the provider's own still lists the configured models.
#[tokio::test]
async fn a_canonical_provider_supplies_the_base_of_configured_models_by_model_id_and_adds_no_models() {
    let (profile, _, provider_key) = go_profile();
    let upstream = json!({"models": {
        "api-model": {"id": "api-model", "name": "API Model", "limit": {"context": 1000, "output": 100}},
        "beta": {"id": "beta", "limit": {"context": 2000, "output": 200}},
        "upstream-only": {"id": "upstream-only"},
    }});
    let (_dir, lookup) =
        models_dev_lookup(json!({provider_key: {"models": {"go-own": {"id": "go-own", "name": "Go Own"}}}, "upstream": upstream.clone()})).await;
    let config = json!({"providers": {provider_key: {"canonical": "upstream", "models": {
        "alias": {"modelID": "api-model", "name": "Alias"},
        "beta": {"modelID": "not-upstream"},
    }}}});
    let list = |lookup| adapter(profile.clone(), Answers::new(vec![(200, config.clone())]), key("k"), None).with_listing_lookup(lookup);
    let rows = list(lookup).list_models().await.unwrap();
    assert_eq!(ids(&rows), ["go-own", "alias", "beta"]);
    assert_eq!((rows[1].name.as_deref(), rows[1].context_window, rows[1].max_output_tokens), (Some("Alias"), Some(1000), Some(100)), "based on `modelID`");
    assert_eq!((rows[2].context_window, rows[2].max_output_tokens), (Some(2000), Some(200)), "an unknown `modelID` falls back to the key");

    let (_bare_dir, no_own_rows) = models_dev_lookup(json!({"upstream": upstream})).await;
    let rows = list(no_own_rows).list_models().await.unwrap();
    assert_eq!(ids(&rows), ["alias", "beta"], "the configured models list on the canonical rows alone");
    assert_eq!((rows[0].context_window, rows[1].context_window), (Some(1000), Some(2000)));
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

/// Regression: a console config that enables no model of its own (none listed, or every one disabled) is the models.dev
/// roster: over a base whose load is on its way, the listing answers once that load lands, with the base's models and one
/// console request, instead of failing on a base not read yet.
#[tokio::test]
async fn an_overlay_that_enables_no_model_lists_the_base_once_its_load_lands_with_one_console_request() {
    use mixdog_ai::catalog::{CatalogService, CatalogSnapshot, ModelsDevSource};

    let (profile, _, provider_key) = go_profile();
    let tokens = mixdog_rt::testing::tokens();
    for (what, overlay, expected) in
        [("no models", json!({}), vec!["glm-5", "kimi-k2.5"]), ("every model disabled", json!({"glm-5": {"disabled": true}}), vec!["kimi-k2.5"])]
    {
        let dir = tempfile::tempdir().unwrap();
        let io = mixdog_ai::oauth::CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
        let models_dev = Gated::new(json!({provider_key: {"models": {"glm-5": {"id": "glm-5"}, "kimi-k2.5": {"id": "kimi-k2.5"}}}}));
        let metadata = ModelsDevSource::new(models_dev.clone(), dir.path().to_path_buf(), io);
        let service = CatalogService::cold_start(CatalogSnapshot::default(), Vec::new(), metadata).await;
        let config = Answers::new(vec![(200, json!({"providers": {provider_key: {"models": overlay}}}))]);
        let go = adapter(profile.clone(), config.clone(), key("k"), None).with_listing_lookup(service.listing_lookup());
        let listing = tokio::spawn(async move { go.list_roster().await });
        models_dev.arrived.notified().await;
        models_dev.open.notify_one();
        let listed = tokio::time::timeout(std::time::Duration::from_secs(30), listing).await.expect("the listing answered").unwrap();
        let listed = listed.unwrap_or_else(|error| panic!("{what}: {error:?}"));
        assert_eq!((ids(&listed.rows), listed.provenance), (expected, Provenance::Fetched), "{what}: the base's models, whole");
        assert!(listed.cause.is_none(), "{what}: no cause");
        assert_eq!((config.requests().len(), *models_dev.asked.lock().unwrap()), (1, 1), "{what}: one console request, one load of the base");
    }
}

/// Regression: a configured model that names no package, under a provider that names none, is given no wire, whether the
/// models.dev table is not read yet or is resident with no entry for the provider: the route's own rules decide it
/// (OpenCode Go sends a MiniMax model on Messages), never an invented Chat Completions override.
#[tokio::test]
async fn a_package_less_row_takes_the_routes_own_wire() {
    let (profile, _, provider_key) = go_profile();
    let config = json!({"providers": {provider_key: {"models": {"minimax-m2.5": {"name": "MiniMax M2.5"}}}}});
    let go = adapter(profile.clone(), Answers::new(vec![(200, config.clone())]), key("k"), None);
    let listed = go.list_roster().await.unwrap();
    assert_eq!(listed.provenance, Provenance::Partial);
    let route = go.wire_routing().expect("routed").resolve_wire_route("minimax-m2.5", &Default::default()).await.unwrap();
    assert_eq!(route.map(|r| (r.wire, r.source)), Some(("messages".to_owned(), "family".to_owned())));

    let (_dir, lookup) = models_dev_lookup(json!({"other": {"models": {"x": {"id": "x", "provider": {"npm": "@ai-sdk/openai-compatible"}}}}})).await;
    let go = adapter(profile, Answers::new(vec![(200, config)]), key("k"), None).with_listing_lookup(lookup);
    assert_eq!(ids(&go.list_roster().await.unwrap().rows), ["minimax-m2.5"]);
    let route = go.wire_routing().expect("routed").resolve_wire_route("minimax-m2.5", &Default::default()).await.unwrap();
    assert_eq!(route.map(|r| (r.wire, r.source)), Some(("messages".to_owned(), "family".to_owned())), "a resident table names no package for Go");
}

/// Regression: a roster kept stale after an empty answer, with no failure recorded, settles from its saved roster on the
/// scheduled retry, as before failed providers were asked themselves; it is not fetched again on every retry.
#[tokio::test]
async fn a_stale_roster_with_no_recorded_failure_settles_from_its_saved_roster_on_the_retry() {
    use mixdog_ai::catalog::{CatalogSnapshot, ModelSource, OauthModelCache, ProviderCatalog, ProviderStatus, RETRY_AFTER_MS};
    use mixdog_protocol::ProviderId;
    use std::sync::atomic::{AtomicU64, Ordering};

    const NOW: i64 = 1_800_000_000_000;
    let profile = CompatProfile::muse_code_oauth();
    let provider = ProviderId::from(profile.id);
    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let io = mixdog_ai::oauth::CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
    let cache = OauthModelCache::new(dir.path().to_path_buf(), io).with_clock(Arc::new(|| NOW));
    let source = |roster: Value| {
        let http = Answers::new(vec![(200, roster)]);
        let adapter = adapter(profile.clone(), http.clone(), key("k"), None);
        let source = ModelSource::of_adapter(provider.clone(), Arc::new(adapter) as Arc<dyn ProviderAdapter>)
            .expect("a listing adapter")
            .with_oauth_cache(cache.clone());
        (source, http)
    };
    let clock = Arc::new(AtomicU64::new(NOW as u64));
    let read = clock.clone();
    let catalog = ProviderCatalog::new(CatalogSnapshot::default()).with_clock(Arc::new(move || read.load(Ordering::SeqCst)));
    catalog.refresh(&[source(json!({"data": [{"id": "muse-1"}]})).0]).await;
    catalog.refresh(&[source(json!({"data": []})).0.bypassing_cache()]).await;
    assert!(matches!(catalog.snapshot().status.get(&provider), Some(ProviderStatus::Stale { .. })), "{:?}", catalog.snapshot().status);
    assert!(catalog.snapshot().reason(&provider).is_none(), "an empty answer records no failure");

    clock.fetch_add(RETRY_AFTER_MS, Ordering::SeqCst);
    let (retry, http) = source(json!({"data": []}));
    let claimed = catalog.claim_overdue(std::slice::from_ref(&retry));
    assert_eq!(claimed.len(), 1, "the stale roster is due again");
    catalog.refresh_claimed(&claimed).await;
    assert!(http.requests().is_empty(), "the saved roster answers the retry");
    assert_eq!(catalog.snapshot().status.get(&provider), Some(&ProviderStatus::Ok));
    assert_eq!(catalog.snapshot().models_of(&provider).iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["muse-1"]);
}

/// Regression: after a forced refresh failed over a kept roster, the ordinary retry once its backoff passed asks the console
/// instead of answering from the kept roster, so the recorded reason stands until the console's own answer clears it.
#[tokio::test]
async fn the_retry_after_a_failed_refresh_asks_the_console_and_only_its_answer_clears_the_reason() {
    use mixdog_ai::catalog::{CatalogSnapshot, ModelSource, OauthModelCache, ProviderCatalog, ProviderStatus, RETRY_AFTER_MS};
    use mixdog_protocol::ProviderId;
    use std::sync::atomic::{AtomicU64, Ordering};

    const NOW: u64 = 1_800_000_000_000;
    let (profile, _, provider_key) = go_profile();
    let (_base_dir, lookup) = go_base(provider_key, &["glm-5", "kimi-k2.5"]).await;
    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let io = mixdog_ai::oauth::CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
    // The kept roster stays within its TTL throughout: only the retry's own fetch can reach the console.
    let cache = OauthModelCache::new(dir.path().to_path_buf(), io).with_clock(Arc::new(|| 1_800_000_000_000));
    let provider = ProviderId::from(profile.id);
    let source = |config: &Value| {
        let console = Answers::new(vec![(200, config.clone())]);
        let go = adapter(profile.clone(), console.clone(), key("k"), None).with_listing_lookup(lookup.clone());
        let source =
            ModelSource::of_adapter(provider.clone(), Arc::new(go) as Arc<dyn ProviderAdapter>).expect("a listing adapter").with_oauth_cache(cache.clone());
        (source, console)
    };
    let clock = Arc::new(AtomicU64::new(NOW));
    let read = clock.clone();
    let catalog = ProviderCatalog::new(CatalogSnapshot::default()).with_clock(Arc::new(move || read.load(Ordering::SeqCst)));
    let shown = |catalog: &ProviderCatalog| catalog.snapshot().models_of(&provider).iter().map(|m| m.id.clone()).collect::<Vec<_>>();

    let good = json!({"providers": {provider_key: {"models": {"glm-5": {"name": "GLM-5 Org"}}}}});
    let all_disabled = json!({"providers": {provider_key: {"models": {"glm-5": {"disabled": true}, "kimi-k2.5": {"disabled": true}}}}});
    catalog.refresh(&[source(&good).0]).await;
    assert_eq!(catalog.snapshot().status.get(&provider), Some(&ProviderStatus::Ok));
    catalog.refresh(&[source(&all_disabled).0.bypassing_cache()]).await;
    assert!(catalog.snapshot().reason(&provider).is_some(), "the forced refresh recorded why it failed");

    for (config, recovers) in [(&all_disabled, false), (&good, true)] {
        clock.fetch_add(RETRY_AFTER_MS, Ordering::SeqCst);
        let (retry, console) = source(config);
        let claimed = catalog.claim_overdue(std::slice::from_ref(&retry));
        assert_eq!(claimed.len(), 1, "recovers {recovers}: the failed provider is overdue");
        catalog.refresh_claimed(&claimed).await;
        assert_eq!(console.requests().len(), 1, "recovers {recovers}: the retry asked the console");
        let snapshot = catalog.snapshot();
        let status = snapshot.status.get(&provider).cloned();
        let told = snapshot.reason(&provider).filter(|reason| reason.told).map(|reason| reason.message.clone());
        if recovers {
            assert_eq!((status, told), (Some(ProviderStatus::Ok), None), "the console's answer clears the reason");
        } else {
            assert!(matches!(&status, Some(ProviderStatus::Stale { .. })), "{status:?}");
            assert!(told.is_some_and(|message| message.contains("has no available OpenCode Go models")), "the reason stands while the console still fails");
        }
        assert_eq!(shown(&catalog), ["glm-5", "kimi-k2.5"], "recovers {recovers}");
    }
}

/// OpenCode Go sources over one roster cache, listed into a catalog on a controlled clock.
struct GoRig {
    catalog: mixdog_ai::catalog::ProviderCatalog,
    clock: Arc<std::sync::atomic::AtomicU64>,
    cache: mixdog_ai::catalog::OauthModelCache,
    profile: CompatProfile,
    provider: mixdog_protocol::ProviderId,
    dir: tempfile::TempDir,
}

impl GoRig {
    const NOW: u64 = 1_800_000_000_000;

    fn new() -> Self {
        let (profile, _, _) = go_profile();
        let dir = tempfile::tempdir().unwrap();
        let tokens = mixdog_rt::testing::tokens();
        let io = mixdog_ai::oauth::CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
        let cache = mixdog_ai::catalog::OauthModelCache::new(dir.path().to_path_buf(), io).with_clock(Arc::new(|| 1_800_000_000_000));
        let clock = Arc::new(std::sync::atomic::AtomicU64::new(Self::NOW));
        let read = clock.clone();
        let catalog = mixdog_ai::catalog::ProviderCatalog::new(mixdog_ai::catalog::CatalogSnapshot::default())
            .with_clock(Arc::new(move || read.load(std::sync::atomic::Ordering::SeqCst)));
        Self { catalog, clock, cache, provider: mixdog_protocol::ProviderId::from(profile.id), profile, dir }
    }

    /// A source whose console answers `config` over the models.dev `lookup`, and what its console was asked.
    fn source(&self, config: &Value, lookup: mixdog_ai::catalog::ListingLookup) -> (mixdog_ai::catalog::ModelSource, Arc<Answers>) {
        let console = Answers::new(vec![(200, config.clone())]);
        let go = adapter(self.profile.clone(), console.clone(), key("k"), None).with_listing_lookup(lookup);
        let source = mixdog_ai::catalog::ModelSource::of_adapter(self.provider.clone(), Arc::new(go) as Arc<dyn ProviderAdapter>)
            .expect("a listing adapter")
            .with_oauth_cache(self.cache.clone());
        (source, console)
    }

    fn status(&self) -> Option<mixdog_ai::catalog::ProviderStatus> {
        self.catalog.snapshot().status.get(&self.provider).cloned()
    }

    fn shown(&self) -> Vec<String> {
        self.catalog.snapshot().models_of(&self.provider).iter().map(|m| m.id.clone()).collect()
    }

    /// The reason Settings is told, and the one recorded.
    fn reasons(&self) -> (Option<String>, Option<String>) {
        let snapshot = self.catalog.snapshot();
        let recorded = snapshot.reason(&self.provider);
        (recorded.filter(|reason| reason.told).map(|reason| reason.message.clone()), recorded.map(|reason| reason.message.clone()))
    }

    fn rosters_kept(&self) -> usize {
        std::fs::read_dir(self.dir.path()).unwrap().count()
    }

    /// The retry the backoff schedules: once it passed, the provider is claimed as overdue and asked with `config` over
    /// `lookup`; what its console was asked.
    async fn retry(&self, config: &Value, lookup: mixdog_ai::catalog::ListingLookup) -> Arc<Answers> {
        self.clock.fetch_add(mixdog_ai::catalog::RETRY_AFTER_MS, std::sync::atomic::Ordering::SeqCst);
        let (source, console) = self.source(config, lookup);
        let claimed = self.catalog.claim_overdue(std::slice::from_ref(&source));
        assert_eq!(claimed.len(), 1, "the provider is due again");
        self.catalog.refresh_claimed(&claimed).await;
        console
    }
}

/// Regression: with no roster kept for the account and the models.dev base unreadable, the console config's enabled models
/// are listed, stale and stored nowhere, the reason recorded but not told; the scheduled retry reads the base and lists the
/// whole roster.
#[tokio::test]
async fn with_no_kept_roster_an_unreadable_base_lists_the_configured_models_and_is_asked_again() {
    use mixdog_ai::catalog::ProviderStatus;
    let (_, _, provider_key) = go_profile();
    let rig = GoRig::new();
    let config = json!({"providers": {provider_key: {"models": {"glm-5": {"name": "GLM-5 Org"}, "org-off": {"disabled": true}}}}});
    rig.catalog.refresh(&[rig.source(&config, mixdog_ai::catalog::ListingLookup::new()).0]).await;
    assert_eq!(rig.shown(), ["glm-5"], "the configured enabled models are listed");
    assert!(matches!(rig.status(), Some(ProviderStatus::Stale { .. })), "{:?}", rig.status());
    let (told, recorded) = rig.reasons();
    assert!(told.is_none() && recorded.is_some_and(|reason| reason.contains("isn't available yet")), "a base not read yet is recorded, not told");
    assert_eq!(rig.rosters_kept(), 0, "the configured models alone are not kept as the roster");

    let (_base_dir, lookup) = go_base(provider_key, &["glm-5", "kimi-k2.5"]).await;
    let console = rig.retry(&config, lookup).await;
    assert_eq!(console.requests().len(), 1);
    assert_eq!((rig.status(), rig.shown()), (Some(ProviderStatus::Ok), vec!["glm-5".to_owned(), "kimi-k2.5".to_owned()]));
    assert_eq!(rig.reasons(), (None, None));
    assert_eq!(rig.rosters_kept(), 1);
}

/// Regression: a transient failure with nothing to show (a config listing no models, with no models.dev base to read) leaves
/// the list empty with its reason recorded but not told; the scheduled retry lists the roster.
#[tokio::test]
async fn a_transient_failure_on_an_empty_list_tells_no_reason_and_is_asked_again() {
    use mixdog_ai::catalog::ProviderStatus;
    let (_, _, provider_key) = go_profile();
    let rig = GoRig::new();
    let config = json!({"providers": {provider_key: {"models": {}}}});
    rig.catalog.refresh(&[rig.source(&config, mixdog_ai::catalog::ListingLookup::new()).0]).await;
    assert!(matches!(rig.status(), Some(ProviderStatus::Missing { .. })), "{:?}", rig.status());
    assert!(rig.shown().is_empty());
    let (told, recorded) = rig.reasons();
    assert!(told.is_none() && recorded.is_some_and(|reason| reason.contains("isn't available yet")), "recorded, not told");

    let (_base_dir, lookup) = go_base(provider_key, &["glm-5"]).await;
    rig.retry(&config, lookup).await;
    assert_eq!((rig.status(), rig.shown()), (Some(ProviderStatus::Ok), vec!["glm-5".to_owned()]));
    assert_eq!(rig.reasons(), (None, None));
}

/// Regression: a config that leaves nothing enabled is the user's to fix: its reason is told on the empty list.
#[tokio::test]
async fn an_all_disabled_config_tells_its_reason_on_an_empty_list() {
    use mixdog_ai::catalog::ProviderStatus;
    let (_, _, provider_key) = go_profile();
    let rig = GoRig::new();
    let (_base_dir, lookup) = go_base(provider_key, &["glm-5"]).await;
    let all_disabled = json!({"providers": {provider_key: {"models": {"glm-5": {"disabled": true}}}}});
    rig.catalog.refresh(&[rig.source(&all_disabled, lookup).0]).await;
    assert!(matches!(rig.status(), Some(ProviderStatus::Missing { .. })), "{:?}", rig.status());
    assert!(rig.shown().is_empty());
    assert!(rig.reasons().0.is_some_and(|reason| reason.contains("has no available OpenCode Go models")), "{:?}", rig.reasons());
}
