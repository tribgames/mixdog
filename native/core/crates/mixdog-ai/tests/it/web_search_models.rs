//! The list of models that can search the web: which tier answers a read (a forced scan of the enabled providers,
//! the adopted cache, the provider-models cache, the quick rows), what is adopted, and when a moved catalog drops
//! the adopted rows. The world is a small scripted one: providers, their listings and the catalog rows.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;

use async_trait::async_trait;
use mixdog_ai::service::web_search_models::CatalogFacts;
use mixdog_ai::service::web_search_models::QuickFacts;
use mixdog_ai::service::web_search_models::WebSearchCatalog;
use mixdog_ai::service::web_search_models::hydrated_model;
use mixdog_ai::service::web_search_models::main_model_meta;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

#[derive(Default)]
struct World {
    route: Value,
    providers: Vec<(String, Value)>,
    /// A provider's `listModels`; `Err` is a throw. A provider absent here cannot list.
    listings: HashMap<String, Result<Value, ()>>,
    /// A provider's live roster, what the quick rows read first.
    rosters: HashMap<String, Vec<Value>>,
    main_capable: bool,
    client: bool,
    ready_error: Option<String>,
    models_cache: Option<Vec<Value>>,
    collected: Vec<Value>,
    probe: Arc<Probe>,
}

/// What the catalog did to the world, and the one thing a test moves: the catalog revision.
#[derive(Default)]
struct Probe {
    revision: Mutex<f64>,
    listed: Mutex<Vec<String>>,
    remembered: Mutex<Vec<(String, String)>>,
    collected_with: Mutex<Vec<bool>>,
}

fn catalog_of(world: World) -> (WebSearchCatalog<World>, Arc<Probe>) {
    let probe = world.probe.clone();
    (WebSearchCatalog::new(world), probe)
}

fn enabled(name: &str) -> (String, Value) {
    (name.to_owned(), json!({"enabled": true}))
}

fn searcher(id: &str) -> Value {
    json!({"id": id, "supportsWebSearch": true})
}

fn plain(id: &str) -> Value {
    json!({"id": id, "supportsWebSearch": false})
}

fn sort_key(row: &Value) -> String {
    format!("{}\n{}", row["provider"].as_str().unwrap_or(""), row["id"].as_str().unwrap_or(""))
}

impl QuickFacts for World {
    fn route(&self) -> Value {
        self.route.clone()
    }
    fn display_providers(&self) -> Vec<(String, Value)> {
        self.providers.clone()
    }
    fn display_web_search_route(&self) -> Value {
        Value::Null
    }
    fn web_search_route_state(&self) -> Value {
        Value::Null
    }
    fn cached_models(&self, provider: &str) -> Vec<Value> {
        self.rosters.get(provider).cloned().unwrap_or_default()
    }
    fn models_dev(&self, _provider: &str) -> Option<Map<String, Value>> {
        None
    }
    fn hydrated(&self, provider: &str, model: &Value) -> Value {
        hydrated_model(provider, model, &json!({}))
    }
    fn cache_row(&self, provider: &str, model: &Value) -> Value {
        let mut row = model.as_object().cloned().unwrap_or_default();
        row.insert("provider".into(), provider.into());
        Value::Object(row)
    }
    fn capable_for(&self, _provider: &str, _model: &Value) -> bool {
        self.main_capable
    }
    fn main_model_meta(&self) -> Option<Value> {
        main_model_meta(&self.route, None)
    }
    fn sort(&self, mut rows: Vec<Value>) -> Vec<Value> {
        rows.sort_by_key(sort_key);
        rows
    }
}

#[async_trait]
impl CatalogFacts for World {
    fn quick(&self) -> &dyn QuickFacts {
        self
    }
    fn client_mode(&self) -> bool {
        self.client
    }
    fn revision(&self) -> f64 {
        *self.probe.revision.lock().unwrap()
    }
    fn models_cache(&self) -> Option<Vec<Value>> {
        self.models_cache.clone()
    }
    fn from_cache_rows(&self, rows: &[Value]) -> Vec<Value> {
        rows.to_vec()
    }
    async fn collect_provider_models(&self, force: bool) -> Result<Vec<Value>, String> {
        self.probe.collected_with.lock().unwrap().push(force);
        Ok(self.collected.clone())
    }
    async fn prepare(&self) -> Result<(), String> {
        Ok(())
    }
    fn providers_config(&self) -> Vec<(String, Value)> {
        self.providers.clone()
    }
    async fn ensure_providers_ready(&self) -> Result<(), String> {
        self.ready_error.clone().map_or(Ok(()), Err)
    }
    fn can_list(&self, name: &str) -> bool {
        self.listings.contains_key(name)
    }
    async fn refresh_models(&self, _name: &str) -> Option<Result<Value, ()>> {
        None
    }
    async fn list_models(&self, name: &str) -> Result<Value, ()> {
        self.probe.listed.lock().unwrap().push(name.to_owned());
        self.listings[name].clone()
    }
    fn remember(&self, provider: &str, id: &str, _row: &Value) {
        self.probe.remembered.lock().unwrap().push((provider.to_owned(), id.to_owned()));
    }
}

fn main_world() -> World {
    World {
        route: json!({"provider": "openai-oauth", "model": "gpt-5.5"}),
        main_capable: true,
        providers: vec![enabled("openai-oauth"), enabled("gemini")],
        listings: HashMap::from([
            ("openai-oauth".to_owned(), Ok(json!([searcher("gpt-5.5"), plain("gpt-4"), searcher("gpt-5.4")]))),
            ("gemini".to_owned(), Ok(json!([searcher("gemini-2.5-pro")]))),
        ]),
        ..World::default()
    }
}

fn ids(rows: &[Value]) -> Vec<String> {
    rows.iter().map(|r| format!("{}/{}", r["provider"].as_str().unwrap(), r["id"].as_str().unwrap())).collect()
}

#[tokio::test]
async fn a_forced_scan_lists_the_enabled_search_providers_and_keeps_the_rows_that_can_search() {
    let mut world = main_world();
    world.providers.push(("xai".to_owned(), json!({"enabled": false})));
    world.providers.push(enabled("deepseek"));
    world.listings.insert("xai".to_owned(), Ok(json!([searcher("grok-4")])));
    world.listings.insert("deepseek".to_owned(), Ok(json!([searcher("deepseek-chat")])));
    let (catalog, probe) = catalog_of(world);
    let rows = catalog.collect(true).await.unwrap();
    assert_eq!(ids(&rows), ["default/default", "openai-oauth/gpt-5.5", "openai-oauth/gpt-5.4", "gemini/gemini-2.5-pro"]);
    assert_eq!(rows[0]["display"], "Default");
    assert_eq!(rows[0]["description"], "Use current main model: openai-oauth/gpt-5.5");
    assert!(rows.iter().all(|r| r["webSearchCapable"] == true && r["webSearchToolType"] == "web_search"));
    assert_eq!(catalog.cached().map(|rows| rows.len()), Some(4), "the scan is adopted");
    let mut asked = probe.listed.lock().unwrap().clone();
    asked.sort();
    assert_eq!(asked, ["gemini", "openai-oauth"], "a disabled provider and one without hosted search are not listed");
    let mut kept = probe.remembered.lock().unwrap().clone();
    kept.sort();
    assert_eq!(
        kept,
        [
            ("gemini".to_owned(), "gemini-2.5-pro".to_owned()),
            ("openai-oauth".to_owned(), "gpt-5.4".to_owned()),
            ("openai-oauth".to_owned(), "gpt-5.5".to_owned())
        ],
        "every kept row is remembered for the model metadata"
    );
}

#[tokio::test]
async fn a_provider_whose_listing_fails_contributes_nothing_and_the_others_still_answer() {
    let mut world = main_world();
    world.listings.insert("gemini".to_owned(), Err(()));
    let (catalog, _) = catalog_of(world);
    let rows = catalog.collect(true).await.unwrap();
    assert_eq!(ids(&rows), ["default/default", "openai-oauth/gpt-5.5", "openai-oauth/gpt-5.4"]);
}

#[tokio::test]
async fn in_client_mode_the_shared_catalog_is_read_each_time_and_nothing_is_adopted() {
    let mut world = main_world();
    world.client = true;
    world.collected = vec![searcher("m1"), plain("m2")]
        .into_iter()
        .map(|mut row| {
            row["provider"] = json!("openai-api");
            row
        })
        .collect();
    let (catalog, probe) = catalog_of(world);
    let rows = catalog.collect(false).await.unwrap();
    assert_eq!(ids(&rows), ["default/default", "openai/m1"]);
    catalog.collect(true).await.unwrap();
    assert_eq!(*probe.collected_with.lock().unwrap(), [false, true]);
    assert!(catalog.cached().is_none());
}
