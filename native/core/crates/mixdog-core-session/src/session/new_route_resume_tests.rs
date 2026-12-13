//! Issue #562 across a restart: a reopened session boots on the Context window its record holds (none included) through the
//! production route cell and refresh, and a later write that names no window keeps it; a new session or another model
//! takes the model's saved window.

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_ai::catalog::{CatalogService, CatalogSnapshot, ModelsDevSource};
use mixdog_ai::oauth::CredentialIo;
use mixdog_ai::service::admin_route::{Obj, resolve_route, window_meta_of};
use mixdog_ai::service::effort_configuration::UnsupportedEfforts;
use mixdog_ai::transport::{HttpResponse, HttpSend};
use mixdog_core_api::domain::provider::{DeliveryState, ErrorKind, ProviderError, WireRequest};
use mixdog_core_api::ids::ThreadId;
use mixdog_core_api::mock::MockStatePublisher;
use mixdog_core_config::config::{Config, ConfigLanes};
use mixdog_core_domains::domains::ai_admin::model_list::ModelListService;
use mixdog_core_domains::domains::ai_admin::route_service::{LiveControls, RouteService, SessionFollow, SetRouteOptions};
use mixdog_core_ports::ports::route::{FollowOptions, Followed, Route, RouteSession};
use mixdog_core_ports::ports::route_facts::RouteFacts;
use mixdog_core_ports::ports::route_write::{LiveRouteWriter, StatuslineUsage};
use mixdog_store::schema::record::Header;
use mixdog_tools::orch::util::PortError;
use serde_json::{Value, json};

use crate::session::NewThreadRoute;
use crate::session::route_cell::SessionRoutes;

struct Offline;

#[async_trait]
impl HttpSend for Offline {
    async fn send(&self, _: WireRequest, _: mixdog_ai::transport::Exchange) -> Result<HttpResponse, ProviderError> {
        Err(ProviderError::new(ErrorKind::Transient, DeliveryState::NotSent))
    }
}

/// Every model's row: a 200k default window of a 1M largest (the default is 20%).
struct Facts;

#[async_trait]
impl RouteFacts for Facts {
    fn is_known(&self, _: &str, _: &Obj) -> bool {
        true
    }
    async fn ensure_ready(&self, _: &Obj, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn model_meta(&self, provider: &str, model: &str) -> Value {
        json!({ "id": model, "provider": provider, "contextWindow": 200000, "maxContextWindow": 1000000 })
    }
    fn window_meta(&self, _: &str, _: &str, meta: &Value) -> Option<Value> {
        window_meta_of(Some(meta), None).cloned()
    }
    fn catalog_knows(&self, _: &str, _: &str) -> bool {
        true
    }
    fn fast_capable(&self, _: &str, _: &Value, _: Option<&str>, _: &Value) -> bool {
        false
    }
    fn ultrafast_capable(&self, _: &str, _: &Value) -> bool {
        false
    }
}

struct Session;

#[async_trait]
impl RouteSession for Session {
    fn generation(&self, _: &ThreadId) -> u64 {
        0
    }
    async fn live_turn_messages(&self, _: &ThreadId) -> Result<Vec<Value>, PortError> {
        Ok(Vec::new())
    }
    fn has_user_conversation(&self, _: &[Value]) -> bool {
        false
    }
    async fn update_route(&self, _: &ThreadId, _: Route, _: bool) -> Result<bool, PortError> {
        Ok(true)
    }
    async fn record_boundary(&self, _: &ThreadId, _: &str, _: Value) -> Result<bool, PortError> {
        Ok(false)
    }
    async fn rebuild_tool_surface(&self, _: &ThreadId, _: &str) -> Result<(), PortError> {
        Ok(())
    }
    async fn owner_fallbacks(&self, _: &ThreadId, _: &Header, _: &str, _: &str) -> Result<Option<Vec<Value>>, PortError> {
        Ok(None)
    }
    fn write_statusline(&self, _: &ThreadId, _: &Route) {}
    fn invalidate_context_status(&self, _: &ThreadId) {}
}

#[async_trait]
impl SessionFollow for Session {
    fn open_lease(&self, _: &ThreadId, origin: Option<u64>) -> u64 {
        origin.unwrap_or(0)
    }
    async fn follow(&self, _: &ThreadId, _: &FollowOptions) -> Result<Followed, PortError> {
        Ok(Followed::default())
    }
    async fn tune(&self, _: &ThreadId) -> Result<(), PortError> {
        Ok(())
    }
    async fn switch_now(&self, _: &ThreadId) -> Result<Option<Value>, PortError> {
        Ok(None)
    }
    async fn has_session(&self, _: &ThreadId) -> Result<bool, PortError> {
        Ok(true)
    }
    async fn seat(&self, _: &ThreadId) -> Result<(), PortError> {
        Ok(())
    }
}

impl StatuslineUsage for Session {
    fn refresh(&self, _: &ThreadId, _: &Route) {}
}

impl LiveControls for Session {
    fn sync_live(&self, _: &mut dyn FnMut(&ThreadId)) {}
}

/// A freshly started process: the route cell, writer and route service the composition builds over a config that saved 80%
/// for `openai/gpt-5` and 50% for `anthropic/claude-x`.
async fn restarted() -> (RouteService, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mixdog-config.json");
    let agent = json!({ "modelSettings": { "openai/gpt-5": { "contextPercent": 80 }, "anthropic/claude-x": { "contextPercent": 50 } } });
    std::fs::write(&path, serde_json::to_vec(&json!({ "agent": agent })).unwrap()).unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let lanes = ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
    let (config, _) = Config::open(&path, Arc::new(MockStatePublisher::default()), lanes).await.unwrap();
    let io = CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
    let catalog = Arc::new(
        CatalogService::cold_start(CatalogSnapshot::default(), Vec::new(), ModelsDevSource::new(Arc::new(Offline), dir.path().to_path_buf(), io)).await,
    );
    let models = Arc::new(ModelListService {
        catalog,
        config: config.clone(),
        primary_provider: Arc::new(String::new),
        unsupported: Arc::new(UnsupportedEfforts::default()),
        host: None,
    });
    let resolving = config.clone();
    let cell = Arc::new(SessionRoutes::new(move |request: &Route| resolve_route(&resolving.agent(), request, &|_, _| true)));
    let facts: Arc<dyn RouteFacts> = Arc::new(Facts);
    let writer = Arc::new(LiveRouteWriter { cell, session: Arc::new(Session), config: config.clone(), facts: facts.clone(), usage: Arc::new(Session) });
    let service = RouteService { config, facts, writer, session: Arc::new(Session), models, controls: Arc::new(Session) };
    (service, dir)
}

fn obj(value: Value) -> Obj {
    value.as_object().cloned().expect("an object")
}

/// What `create_keys` recorded for a session made while no window was saved for its model, with `window` over it.
fn record(window: Value) -> Obj {
    let mut header = obj(json!({ "provider": "openai", "model": "gpt-5", "effort": "high", "fast": false, "modelParameters": {}, "contextPercent": null }));
    header.extend(obj(window));
    header
}

async fn reopen(service: &RouteService, thread: &ThreadId, header: &Obj) -> Route {
    NewThreadRoute::boot(service, thread, header);
    NewThreadRoute::prepare(service, thread).await;
    service.writer.route(thread)
}

fn saved_percent(service: &RouteService, key: &str) -> Value {
    service.config.agent()["modelSettings"][key]["contextPercent"].clone()
}

#[tokio::test]
async fn a_reopened_session_without_a_window_stays_on_the_default_and_a_parameter_change_keeps_it() {
    let (service, _dir) = restarted().await;
    let thread = ThreadId::from("sess_old");
    let route = reopen(&service, &thread, &record(json!({}))).await;
    assert_eq!((&route["contextPercent"], &route["selectedContextWindow"]), (&json!(20), &json!(200000)), "the default window, not the saved 80%: {route:?}");

    let change = obj(json!({ "provider": "openai", "model": "gpt-5", "modelParameters": { "verbosity": "low" } }));
    service.set_route(&thread, &change, &SetRouteOptions::default()).await.expect("a parameter change");
    let route = service.writer.route(&thread);
    assert_eq!((&route["contextPercent"], &route["selectedContextWindow"]), (&json!(20), &json!(200000)), "still the default window: {route:?}");
    assert_eq!(saved_percent(&service, "openai/gpt-5"), json!(80), "the model's saved window stays");
}

#[tokio::test]
async fn a_reopened_session_runs_the_window_it_recorded() {
    let (service, _dir) = restarted().await;
    let thread = ThreadId::from("sess_half");
    let route = reopen(&service, &thread, &record(json!({ "contextPercent": 50 }))).await;
    assert_eq!(route["contextPercent"], json!(50));
    let thread = ThreadId::from("sess_tokens");
    let route = reopen(&service, &thread, &record(json!({ "contextTokens": 300000 }))).await;
    assert_eq!(route["selectedContextWindow"], json!(300000));
}

#[tokio::test]
async fn a_new_session_and_a_model_switch_take_the_saved_window() {
    let (service, _dir) = restarted().await;
    let fresh = ThreadId::from("sess_new");
    NewThreadRoute::adopt(&service, &fresh, Some(&obj(json!({ "provider": "openai", "model": "gpt-5" })))).await.expect("a new task's pick");
    assert_eq!(service.writer.route(&fresh)["contextPercent"], json!(80), "a new session takes the saved window");

    let thread = ThreadId::from("sess_old");
    reopen(&service, &thread, &record(json!({}))).await;
    let switch = obj(json!({ "provider": "anthropic", "model": "claude-x" }));
    service.set_route(&thread, &switch, &SetRouteOptions::default()).await.expect("a model switch");
    assert_eq!(service.writer.route(&thread)["contextPercent"], json!(50), "another model takes its saved window");
}
