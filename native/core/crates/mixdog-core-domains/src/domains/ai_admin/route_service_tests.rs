//! The route service over a real config file and scripted catalog, route, refresh and session ports: a model chosen while the catalog is read is taken, and a
//! default route with no model is told to choose one when the catalog lists models.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use mixdog_ai::service::admin_route::{Obj, ensure_provider_enabled, window_meta_of};
use mixdog_core_api::ids::ThreadId;
use mixdog_core_api::mock::MockStatePublisher;
use mixdog_tools::orch::util::PortError;
use serde_json::{Value, json};

use super::chain::RouteFacts;
use super::model_list::ModelListService;
use super::model_list_tests::Offline;
use super::route_service::{LiveControls, RouteService, SessionFollow};
use mixdog_ai::catalog::{CatalogService, CatalogSnapshot, ModelsDevSource};
use mixdog_ai::oauth::CredentialIo;
use mixdog_ai::service::effort_configuration::UnsupportedEfforts;
use mixdog_core_config::config::Config;
use mixdog_core_config::config::ConfigLanes;
use mixdog_core_ports::ports::route::FollowOptions;
use mixdog_core_ports::ports::route::Followed;
use mixdog_core_ports::ports::route::Route;
use mixdog_core_ports::ports::route_write::RouteWriter;

/// The directory's live control threads, as the test publishes them.
#[derive(Default)]
struct Controls(Mutex<Vec<ThreadId>>);

impl LiveControls for Controls {
    fn sync_live(&self, sync: &mut dyn FnMut(&ThreadId)) {
        for thread in self.0.lock().unwrap().clone() {
            sync(&thread);
        }
    }
}

const KNOWN: [&str; 6] = ["openai", "openai-oauth", "anthropic", "anthropic-oauth", "gemini", "acp-antigravity"];

#[derive(Default)]
pub(super) struct Log {
    ensured: Vec<Value>,
    route_states: Vec<Value>,
    refreshes: Vec<Value>,
    statusline: u32,
    pub(super) follows: Vec<FollowOptions>,
    tunes: u32,
    switches: u32,
}

struct Facts {
    case: Value,
    log: Arc<Mutex<Log>>,
}

#[async_trait]
impl RouteFacts for Facts {
    fn is_known(&self, provider: &str, _: &Obj) -> bool {
        KNOWN.contains(&provider.trim())
    }

    async fn ensure_ready(&self, config: &Obj, provider: &str) -> Result<(), String> {
        if self.case["unavailable"] == provider {
            return Err("provider unavailable".into());
        }
        let keys: Vec<Value> = ensure_provider_enabled(config, provider).keys().map(|k| Value::from(k.as_str())).collect();
        self.log.lock().unwrap().ensured.push(Value::Array(keys));
        Ok(())
    }

    fn model_meta(&self, provider: &str, model: &str) -> Value {
        let by_model = &self.case["metas"][format!("{provider}/{model}")];
        if !by_model.is_null() {
            return by_model.clone();
        }
        self.case["meta"].clone()
    }

    fn window_meta(&self, _: &str, _: &str, meta: &Value) -> Option<Value> {
        window_meta_of(Some(meta), None).cloned()
    }

    fn catalog_knows(&self, model: &str, provider: &str) -> bool {
        self.case["knows"][format!("{provider}/{model}")].as_bool().unwrap_or(false)
    }

    fn fast_capable(&self, provider: &str, _: &Value, _: Option<&str>, _: &Value) -> bool {
        self.case["fastTable"][provider].as_bool().unwrap_or(false)
    }

    fn ultrafast_capable(&self, provider: &str, _: &Value) -> bool {
        self.case["ultraTable"][provider].as_bool().unwrap_or(false)
    }

    fn auto_effort_capable(&self, provider: &str, model: &str, _: &Value, _: &Value) -> Option<bool> {
        self.case["autoTable"][format!("{provider}/{model}")].as_bool()
    }
}

pub(super) struct Writer {
    route: Mutex<Route>,
    log: Arc<Mutex<Log>>,
    /// The next route refresh fails (the last step of ready_control).
    refresh_fails: std::sync::atomic::AtomicBool,
}

#[async_trait]
impl RouteWriter for Writer {
    fn route(&self, _: &ThreadId) -> Route {
        self.route.lock().unwrap().clone()
    }

    fn set_route_state(&self, _: &ThreadId, route: Route) {
        self.log.lock().unwrap().route_states.push(Value::Object(route.clone()));
        *self.route.lock().unwrap() = route;
    }

    fn generation(&self, _: &ThreadId) -> u64 {
        0
    }

    async fn refresh_route_effort(&self, _: &ThreadId, meta: Option<Value>, guard_supersede: bool, lease: Option<u64>) -> Result<Option<Route>, PortError> {
        self.log.lock().unwrap().refreshes.push(json!({ "meta": meta, "expectedIsLive": guard_supersede, "lease": lease }));
        if self.refresh_fails.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(PortError::Failed { capability: "route".into(), message: "refused".into() });
        }
        Ok(None)
    }

    fn refresh_statusline_usage(&self, _: &ThreadId, _: &Route) {
        self.log.lock().unwrap().statusline += 1;
    }
}

struct Session {
    log: Arc<Mutex<Log>>,
    case: Value,
    writer: Arc<Writer>,
}

#[async_trait]
impl SessionFollow for Session {
    fn open_lease(&self, _: &ThreadId, origin: Option<u64>) -> u64 {
        origin.unwrap_or(0)
    }

    async fn follow(&self, _: &ThreadId, options: &FollowOptions) -> Result<Followed, PortError> {
        self.log.lock().unwrap().follows.push(options.clone());
        Ok(Followed::default())
    }

    async fn tune(&self, _: &ThreadId) -> Result<(), PortError> {
        self.log.lock().unwrap().tunes += 1;
        Ok(())
    }

    async fn tuning_pick(&self, _: &ThreadId) -> Result<Option<Route>, PortError> {
        Ok(self.case["tuningPick"].as_object().cloned())
    }

    async fn has_session(&self, _: &ThreadId) -> Result<bool, PortError> {
        Ok(true)
    }

    async fn seat(&self, _: &ThreadId) -> Result<(), PortError> {
        Ok(())
    }

    // The conversation the recording addressed runs `continueSession`; a switch to another model
    // records a boundary (its clock reading is the recording's 0).
    async fn switch_now(&self, thread: &ThreadId) -> Result<Option<Value>, PortError> {
        self.log.lock().unwrap().switches += 1;
        let route = self.writer.route(thread);
        let held = &self.case["continueSession"];
        if route.get("provider") == Some(&held["provider"]) && route.get("model") == Some(&held["model"]) {
            return Ok(None);
        }
        Ok(Some(json!({ "provider": route.get("provider"), "modelId": route.get("model"), "at": 0 })))
    }
}

fn obj(v: &Value) -> Obj {
    v.as_object().cloned().unwrap_or_default()
}

pub(super) async fn rig(case: &Value) -> (RouteService, Arc<Writer>, Arc<Mutex<Log>>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let lanes = ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
    let path = dir.path().join("mixdog-config.json");
    std::fs::write(&path, serde_json::to_vec(&json!({ "agent": case["config"] })).unwrap()).unwrap();
    let (config, _) = Config::open(&path, Arc::new(MockStatePublisher::default()), lanes).await.unwrap();
    // The model list reads the catalog the case recorded (`snapshot`), none when it records none.
    let snapshot: CatalogSnapshot =
        if case["snapshot"].is_null() { CatalogSnapshot::default() } else { serde_json::from_value(case["snapshot"].clone()).unwrap() };
    let io = CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
    let catalog = Arc::new(CatalogService::cold_start(snapshot, Vec::new(), ModelsDevSource::new(Arc::new(Offline), dir.path().to_path_buf(), io)).await);
    let models = Arc::new(ModelListService {
        catalog,
        config: config.clone(),
        primary_provider: Arc::new(String::new),
        unsupported: Arc::new(UnsupportedEfforts::default()),
        host: None,
    });
    if !case["fileOverride"].is_null() {
        std::fs::write(&path, serde_json::to_vec(&json!({ "agent": case["fileOverride"] })).unwrap()).unwrap();
    }
    let log = Arc::new(Mutex::new(Log::default()));
    let writer = Arc::new(Writer { route: Mutex::new(obj(&case["live"])), log: log.clone(), refresh_fails: Default::default() });
    let service = RouteService {
        config,
        facts: Arc::new(Facts { case: case.clone(), log: log.clone() }),
        writer: writer.clone(),
        session: Arc::new(Session { log: log.clone(), case: case.clone(), writer: writer.clone() }),
        models,
        controls: Arc::new(Controls::default()),
    };
    (service, writer, log, dir)
}

/// The control session carries the desktop's thread-less calls (settings reads, image resizes): a Lead route whose
/// provider cannot be readied (an agent not installed) still starts it, on that route as it is.
#[tokio::test]
async fn a_control_session_starts_on_a_lead_route_that_cannot_be_readied() {
    let thread = ThreadId::from("t");
    let case = json!({ "config": {}, "live": { "provider": "acp-antigravity", "model": "gemini-4-neon" } });
    let (service, writer, log, _dir) = rig(&case).await;
    writer.refresh_fails.store(true, std::sync::atomic::Ordering::SeqCst);
    service.ready_control(&thread).await.expect("the control session starts");
    assert_eq!(log.lock().unwrap().refreshes.len(), 1, "the route was offered to be readied");
    assert_eq!(writer.route(&thread), obj(&case["live"]), "the route stands as it is");
}

fn lead_preset(config: &Obj) -> Value {
    mixdog_ai::service::admin_route::find_preset(config, config.get("default")).cloned().unwrap_or(Value::Null)
}

/// Issue #544: a model picked in a New task is that task's; the configured Lead (its model, effort and fallback chain) stays,
/// and a next task without a pick starts on it.
#[tokio::test]
async fn a_new_tasks_pick_runs_that_task_and_leaves_the_configured_lead_default() {
    let thread = ThreadId::from("t");
    let lead = json!({
        "id": "workflow-lead", "name": "WORKFLOW LEAD", "type": "agent", "tools": "full",
        "provider": "openai", "model": "gpt-5", "effort": "high",
        "fallbacks": [{ "provider": "anthropic", "model": "claude-sonnet" }]
    });
    let case = json!({
        "config": { "presets": [lead.clone()], "default": "workflow-lead" },
        "live": { "provider": "openai", "model": "gpt-5", "effort": "high" }
    });
    let (service, writer, _log, _dir) = rig(&case).await;
    let pick = obj(&json!({ "provider": "anthropic-oauth", "model": "claude-x", "effort": "low" }));
    service.adopt_draft(&thread, &pick).await.expect("the pick is adopted");

    let route = writer.route(&thread);
    assert_eq!(
        (&route["provider"], &route["model"], &route["effort"]),
        (&json!("anthropic-oauth"), &json!("claude-x"), &json!("low")),
        "the task runs on its pick"
    );
    let config = service.config.agent();
    assert_eq!(config.get("default"), Some(&json!("workflow-lead")));
    let stored = lead_preset(&config);
    assert_eq!((&stored["provider"], &stored["model"], &stored["effort"]), (&lead["provider"], &lead["model"], &lead["effort"]), "the Lead keeps its model");
    assert_eq!(stored["fallbacks"], lead["fallbacks"], "the Lead keeps its chain");
    let next = mixdog_ai::service::admin_route::resolve_route(&config, &Obj::new(), &|_, _| true).unwrap();
    assert_eq!((&next["provider"], &next["model"]), (&json!("openai"), &json!("gpt-5")), "a next task without a pick starts on the Lead");
}

/// A first install has no Lead: the first New task pick becomes it, so later tasks have a default to start on.
#[tokio::test]
async fn a_new_tasks_pick_becomes_the_lead_while_none_is_configured() {
    let thread = ThreadId::from("t");
    let case = json!({ "config": {}, "live": { "provider": "anthropic-oauth", "model": "" } });
    let (service, writer, _log, _dir) = rig(&case).await;
    let pick = obj(&json!({ "provider": "anthropic-oauth", "model": "claude-x", "effort": "low" }));
    service.adopt_draft(&thread, &pick).await.expect("the pick is adopted");

    assert_eq!(writer.route(&thread)["model"], json!("claude-x"));
    let stored = lead_preset(&service.config.agent());
    assert_eq!((&stored["provider"], &stored["model"], &stored["effort"]), (&json!("anthropic-oauth"), &json!("claude-x"), &json!("low")));
}

/// A first-run seed runs, and saves as the default, the effort picked, not one remembered for that model.
#[tokio::test]
async fn a_seeded_pick_runs_and_saves_its_effort_over_a_remembered_one() {
    let thread = ThreadId::from("t");
    let case = json!({ "config": { "modelSettings": { "openai/gpt-5": { "effort": "high" } } }, "live": { "provider": "anthropic-oauth", "model": "" } });
    let (service, writer, _log, _dir) = rig(&case).await;
    let pick = obj(&json!({ "provider": "openai", "model": "gpt-5", "effort": "low" }));
    service.adopt_draft(&thread, &pick).await.expect("the pick is adopted");

    assert_eq!(writer.route(&thread)["effort"], json!("low"), "the task runs its pick");
    let config = service.config.reload_full_config().await.unwrap();
    let next = mixdog_ai::service::admin_route::resolve_route(&config, &Obj::new(), &|_, _| true).unwrap();
    assert_eq!((&next["model"], &next["effort"]), (&json!("gpt-5"), &json!("low")), "the seeded default is the pick");
}

#[tokio::test]
async fn session_only_route_resolution_preserves_route_fallbacks_and_source_including_clears() {
    let thread = ThreadId::from("t");
    let case = json!({
        "config": {},
        "live": { "provider": "openai", "model": "gpt-5" },
        "meta": { "id": "gpt-5", "provider": "openai", "contextWindow": 200000 }
    });
    let (service, writer, _log, _dir) = rig(&case).await;
    let options = super::route_service::SetRouteOptions { session_only: true, ..Default::default() };

    let next = obj(&json!({
        "provider": "openai",
        "model": "gpt-5",
        "routeFallbacks": [{ "provider": "anthropic", "model": "claude-sonnet" }],
        "routeFallbackSource": { "preset": "worker" }
    }));
    service.set_route(&thread, &next, &options).await.expect("session-only route set");
    let route = writer.route(&thread);
    assert_eq!(route.get("routeFallbacks"), Some(&json!([{ "provider": "anthropic", "model": "claude-sonnet" }])));
    assert_eq!(route.get("routeFallbackSource"), Some(&json!({ "preset": "worker" })));

    let clear = obj(&json!({
        "provider": "openai",
        "model": "gpt-5",
        "routeFallbacks": [],
        "routeFallbackSource": null
    }));
    service.set_route(&thread, &clear, &options).await.expect("session-only fallback clear");
    let cleared = writer.route(&thread);
    assert_eq!(cleared.get("routeFallbacks"), Some(&json!([])));
    assert_eq!(cleared.get("routeFallbackSource"), Some(&Value::Null));
}

/// Issue #562: a model whose default window is 20% of its largest, with 80% saved for it.
fn windowed(live: Value) -> Value {
    json!({
        "config": { "modelSettings": { "openai/gpt-5": { "contextPercent": 80 }, "anthropic/claude-x": { "contextPercent": 50 } } },
        "live": live,
        "meta": { "id": "gpt-5", "provider": "openai", "contextWindow": 200000, "maxContextWindow": 1000000 }
    })
}

fn saved_context(service: &RouteService, key: &str) -> (Value, Value) {
    let settings = &service.config.agent()["modelSettings"][key];
    (settings.get("contextPercent").cloned().unwrap_or(Value::Null), settings.get("contextTokens").cloned().unwrap_or(Value::Null))
}

#[tokio::test]
async fn a_same_model_write_naming_no_window_keeps_the_sessions_own_window_and_does_not_save_it() {
    let thread = ThreadId::from("t");
    for (live_window, key, want) in
        [(json!({ "contextPercent": 50 }), "contextPercent", json!(50)), (json!({ "contextTokens": 300000 }), "contextTokens", json!(300000))]
    {
        let mut live = json!({ "provider": "openai", "model": "gpt-5", "effort": "high" });
        live.as_object_mut().unwrap().extend(obj(&live_window));
        let (service, writer, _log, _dir) = rig(&windowed(live)).await;
        let next = obj(&json!({ "provider": "openai", "model": "gpt-5", "effort": "low" }));
        service.set_route(&thread, &next, &super::route_service::SetRouteOptions::default()).await.expect("the write is adopted");
        assert_eq!(writer.route(&thread).get(key), Some(&want), "{live_window}: the session keeps its window");
        assert_eq!(saved_context(&service, "openai/gpt-5"), (json!(80), Value::Null), "{live_window}: the model's saved window stays");
    }
    // A carried window equal to the default is no choice of the user's: the saved one stays.
    let (service, writer, _log, _dir) = rig(&windowed(json!({ "provider": "openai", "model": "gpt-5", "contextPercent": 20 }))).await;
    let next = obj(&json!({ "provider": "openai", "model": "gpt-5", "effort": "low" }));
    service.set_route(&thread, &next, &super::route_service::SetRouteOptions::default()).await.expect("the write is adopted");
    assert_eq!(writer.route(&thread)["contextPercent"], json!(20));
    assert_eq!(saved_context(&service, "openai/gpt-5"), (json!(80), Value::Null));
}

#[tokio::test]
async fn a_new_session_or_another_model_takes_that_models_saved_window() {
    let thread = ThreadId::from("t");
    let (service, writer, _log, _dir) = rig(&windowed(json!({ "provider": "openai", "model": "gpt-5", "effort": "high" }))).await;
    let other = obj(&json!({ "provider": "anthropic", "model": "claude-x" }));
    service.set_route(&thread, &other, &super::route_service::SetRouteOptions::default()).await.expect("another model is picked");
    assert_eq!(writer.route(&thread)["contextPercent"], json!(50), "another model takes its saved window");
    assert_eq!(saved_context(&service, "anthropic/claude-x"), (json!(50), Value::Null));

    let (service, writer, _log, _dir) = rig(&windowed(json!({ "provider": "anthropic-oauth", "model": "" }))).await;
    service.adopt_draft(&thread, &obj(&json!({ "provider": "openai", "model": "gpt-5", "effort": "low" }))).await.expect("a new task's pick");
    assert_eq!(writer.route(&thread)["contextPercent"], json!(80), "a new session takes the model's saved window");
}

#[tokio::test]
async fn an_explicit_window_is_applied_and_saved_and_an_explicit_default_clears_the_saved_one() {
    let thread = ThreadId::from("t");
    let (service, writer, _log, _dir) = rig(&windowed(json!({ "provider": "openai", "model": "gpt-5" }))).await;
    let pick = |window: Value| {
        let mut next = json!({ "provider": "openai", "model": "gpt-5" });
        next.as_object_mut().unwrap().extend(obj(&window));
        obj(&next)
    };
    service.set_route(&thread, &pick(json!({ "contextPercent": 50 })), &super::route_service::SetRouteOptions::default()).await.unwrap();
    assert_eq!(writer.route(&thread)["contextPercent"], json!(50));
    assert_eq!(saved_context(&service, "openai/gpt-5"), (json!(50), Value::Null), "an explicit window is saved");

    service.set_route(&thread, &pick(json!({ "contextTokens": 300000 })), &super::route_service::SetRouteOptions::default()).await.unwrap();
    assert_eq!(writer.route(&thread)["contextTokens"], json!(300000));
    assert_eq!(saved_context(&service, "openai/gpt-5"), (Value::Null, json!(300000)), "an explicit token count is saved");

    service.set_route(&thread, &pick(json!({ "contextPercent": 20 })), &super::route_service::SetRouteOptions::default()).await.unwrap();
    assert_eq!(writer.route(&thread)["contextPercent"], json!(20));
    assert_eq!(saved_context(&service, "openai/gpt-5"), (Value::Null, Value::Null), "an explicit default clears the saved window");
}
