//! The route service over a real config file and scripted catalog, route, refresh and session ports: a model chosen while the catalog is read is taken, and a
//! default route with no model is told to choose one when the catalog lists models.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use mixdog_ai::service::admin_route::{Obj, ensure_provider_enabled, window_meta_of};
use mixdog_core_api::domain::provider::{ModelListing, ModelRecord, ProviderError};
use mixdog_core_api::ids::ThreadId;
use mixdog_core_api::mock::MockStatePublisher;
use mixdog_tools::orch::util::PortError;
use serde_json::{Value, json};
use tokio::sync::Notify;

use super::chain::RouteFacts;
use super::model_list::ModelListService;
use super::model_list_tests::Offline;
use super::route_service::{LiveControls, RouteService, SessionFollow};
use mixdog_ai::catalog::{CatalogService, CatalogSnapshot, ModelRecord as CatalogModelRecord, ModelSource, ModelsDevSource};
use mixdog_ai::oauth::CredentialIo;
use mixdog_ai::service::effort_configuration::UnsupportedEfforts;
use mixdog_core_config::config::Config;
use mixdog_core_config::config::ConfigLanes;
use mixdog_core_ports::ports::route::FollowOptions;
use mixdog_core_ports::ports::route::Followed;
use mixdog_core_ports::ports::route::Route;
use mixdog_core_ports::ports::route_write::RouteWriter;
use mixdog_protocol::ProviderId;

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

/// A provider listing held open by the test: it says it was asked, then answers nothing once released.
struct Gated {
    asked: Arc<Notify>,
    release: Arc<Notify>,
}

#[async_trait]
impl ModelListing for Gated {
    async fn list_models(&self) -> Result<Vec<ModelRecord>, ProviderError> {
        self.asked.notify_one();
        self.release.notified().await;
        Ok(Vec::new())
    }
}

#[tokio::test]
async fn a_model_chosen_while_the_catalog_is_read_is_taken_not_refused() {
    let thread = ThreadId::from("t");
    let case = json!({ "config": {}, "live": { "provider": "anthropic-oauth", "model": "" } });
    let (mut service, writer, log, dir) = rig(&case).await;
    let (asked, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let tokens = mixdog_rt::testing::tokens();
    let io = CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
    let source = ModelSource::new(serde_json::from_value(json!("openai-oauth")).unwrap(), Arc::new(Gated { asked: asked.clone(), release: release.clone() }));
    let catalog = Arc::new(
        CatalogService::cold_start(CatalogSnapshot::default(), vec![source], ModelsDevSource::new(Arc::new(Offline), dir.path().to_path_buf(), io)).await,
    );
    service.models = Arc::new(ModelListService {
        catalog,
        config: service.config.clone(),
        primary_provider: Arc::new(String::new),
        unsupported: Arc::new(UnsupportedEfforts::default()),
        host: None,
    });
    let pick = async {
        asked.notified().await;
        *writer.route.lock().unwrap() = obj(&json!({ "provider": "anthropic-oauth", "model": "claude-x" }));
        release.notify_one();
    };
    let (ready, ()) = tokio::join!(service.ready_default(&thread), pick);
    ready.expect("a model chosen during the catalog read stands");
    assert_eq!(log.lock().unwrap().refreshes.len(), 1, "the chosen route is readied");

    // Still no model once the read is done: refused, as before.
    *writer.route.lock().unwrap() = obj(&case["live"]);
    release.notify_one();
    let refused = service.ready_default(&thread).await.expect_err("still no model");
    assert!(refused.starts_with("No provider models available"), "{refused}");
}

struct Lists(Vec<ModelRecord>);

#[async_trait]
impl ModelListing for Lists {
    async fn list_models(&self) -> Result<Vec<ModelRecord>, ProviderError> {
        Ok(self.0.clone())
    }
}

/// A default route with no model is refused before a thread exists: "No provider models available" when the catalog lists none
/// (the first test above), "No model selected" when it lists some and the route names none.
#[tokio::test]
async fn a_default_route_with_no_model_is_told_to_choose_one_when_the_catalog_lists_models() {
    let thread = ThreadId::from("t");
    let case = json!({ "config": {}, "live": { "provider": "anthropic-oauth", "model": "" } });
    let (mut service, _writer, log, dir) = rig(&case).await;
    let tokens = mixdog_rt::testing::tokens();
    let io = CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
    let record = mixdog_ai::providers::openai::models::codex_record(&json!({ "slug": "gpt-5-codex", "display_name": "GPT 5" })).unwrap();
    let source = ModelSource::new(serde_json::from_value(json!("openai-oauth")).unwrap(), Arc::new(Lists(vec![record])));
    let catalog = Arc::new(
        CatalogService::cold_start(CatalogSnapshot::default(), vec![source], ModelsDevSource::new(Arc::new(Offline), dir.path().to_path_buf(), io)).await,
    );
    service.models = Arc::new(ModelListService {
        catalog,
        config: service.config.clone(),
        primary_provider: Arc::new(String::new),
        unsupported: Arc::new(UnsupportedEfforts::default()),
        host: None,
    });
    let refused = service.ready_default(&thread).await.expect_err("a model-less route is refused");
    assert_eq!(refused, "No model selected. Choose a model first.");
    assert!(log.lock().unwrap().refreshes.is_empty(), "nothing is readied for it");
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

/// A pick of the Lead's own model with another effort and Fast, in a New task or an established session, leaves what an
/// unpicked task runs on as the Lead configures it; a pick of another model is still remembered for that model.
#[tokio::test]
async fn a_pick_of_the_leads_model_leaves_the_leads_effort_and_fast() {
    let thread = ThreadId::from("t");
    let lead = json!({ "id": "workflow-lead", "name": "WORKFLOW LEAD", "type": "agent", "tools": "full", "provider": "openai", "model": "gpt-5", "effort": "high", "fast": false });
    let case = json!({ "config": { "presets": [lead], "default": "workflow-lead" }, "live": { "provider": "openai", "model": "gpt-5", "effort": "high" } });
    let (service, writer, _log, _dir) = rig(&case).await;
    let pick = obj(&json!({ "provider": "openai", "model": "gpt-5", "effort": "low", "fast": true }));
    service.adopt_draft(&thread, &pick).await.expect("the draft pick is adopted");
    let route = writer.route(&thread);
    assert_eq!((&route["effort"], &route["fast"]), (&json!("low"), &json!(true)), "the task runs on its pick");
    service.set_route(&thread, &pick, &super::route_service::SetRouteOptions::default()).await.expect("the session pick is adopted");
    let other = obj(&json!({ "provider": "anthropic", "model": "claude-x", "effort": "medium" }));
    service.set_route(&thread, &other, &super::route_service::SetRouteOptions::default()).await.expect("another model is picked");

    let config = service.config.agent();
    let next = mixdog_ai::service::admin_route::resolve_route(&config, &Obj::new(), &|_, _| true).unwrap();
    assert_eq!((&next["model"], &next["effort"], &next["fast"]), (&json!("gpt-5"), &json!("high"), &json!(false)), "an unpicked task runs on the Lead");
    assert_eq!(config["modelSettings"]["anthropic/claude-x"]["effort"], json!("medium"), "another model's pick is remembered");
}

/// The first-run seed is decided where it is saved: a Lead another writer stored after this runtime read its config stays,
/// and the task still runs on its pick.
#[tokio::test]
async fn a_new_tasks_seed_loses_to_a_lead_stored_before_its_save() {
    let thread = ThreadId::from("t");
    let theirs = json!({ "default": "theirs", "presets": [{ "id": "theirs", "provider": "anthropic", "model": "claude-sonnet" }] });
    let case = json!({ "config": {}, "fileOverride": theirs, "live": { "provider": "anthropic-oauth", "model": "" } });
    let (service, writer, _log, _dir) = rig(&case).await;
    let pick = obj(&json!({ "provider": "openai", "model": "gpt-5", "effort": "low" }));
    service.adopt_draft(&thread, &pick).await.expect("the pick is adopted");

    assert_eq!(writer.route(&thread)["model"], json!("gpt-5"), "the task runs on its pick");
    let config = service.config.reload_full_config().await.unwrap();
    assert_eq!(config.get("default"), Some(&json!("theirs")));
    assert_eq!(lead_preset(&config)["model"], json!("claude-sonnet"), "the stored Lead stays");
}

/// A Lead another window moved onto the picked model before the pick's save keeps its own effort and Fast.
#[tokio::test]
async fn a_pick_saved_after_the_lead_moved_onto_its_model_leaves_the_new_leads_settings() {
    let thread = ThreadId::from("t");
    let lead = |provider: &str, model: &str| json!({ "default": "workflow-lead", "presets": [{ "id": "workflow-lead", "name": "WORKFLOW LEAD", "type": "agent", "tools": "full", "provider": provider, "model": model, "effort": "high", "fast": false }] });
    let case = json!({ "config": lead("openai", "gpt-5"), "fileOverride": lead("anthropic", "claude-x"), "live": { "provider": "openai", "model": "gpt-5", "effort": "high" } });
    let (service, writer, _log, _dir) = rig(&case).await;
    let pick = obj(&json!({ "provider": "anthropic", "model": "claude-x", "effort": "low", "fast": true }));
    service.set_route(&thread, &pick, &super::route_service::SetRouteOptions::default()).await.expect("the pick is adopted");

    let route = writer.route(&thread);
    assert_eq!((&route["model"], &route["effort"], &route["fast"]), (&json!("claude-x"), &json!("low"), &json!(true)), "the session runs its pick");
    let config = service.config.reload_full_config().await.unwrap();
    let next = mixdog_ai::service::admin_route::resolve_route(&config, &Obj::new(), &|_, _| true).unwrap();
    assert_eq!((&next["model"], &next["effort"], &next["fast"]), (&json!("claude-x"), &json!("high"), &json!(false)), "the new Lead keeps its settings");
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

#[tokio::test]
async fn session_only_explicit_null_context_tokens_does_not_restore_model_settings() {
    let thread = ThreadId::from("t");
    for meta in [json!({ "id": "gpt-5", "provider": "openai", "contextWindow": 200000 }), json!({ "id": "gpt-5", "provider": "openai" })] {
        let case = json!({
            "config": {
                "modelSettings": {
                    "openai/gpt-5": { "contextTokens": 100000 }
                }
            },
            "live": { "provider": "openai", "model": "gpt-5", "contextTokens": 100000 },
            "meta": meta
        });
        let (service, writer, _log, _dir) = rig(&case).await;
        let options = super::route_service::SetRouteOptions { session_only: true, ..Default::default() };
        let next = obj(&json!({
            "provider": "openai",
            "model": "gpt-5",
            "contextTokens": null
        }));
        service.set_route(&thread, &next, &options).await.expect("explicit clear succeeds");
        let route = writer.route(&thread);
        assert_eq!(route.get("contextTokens"), Some(&Value::Null), "explicit null clear must survive two-pass resolution without restoring modelSettings");
        assert!(route.get("contextPercent").is_none(), "no saved percent should be restored");
        assert_eq!(
            service.config.agent()["modelSettings"]["openai/gpt-5"]["contextTokens"],
            json!(100000),
            "session-only clear must leave shared modelSettings untouched"
        );
    }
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
async fn a_same_model_write_naming_no_window_keeps_a_session_without_one_on_the_default() {
    let thread = ThreadId::from("t");
    let (service, writer, _log, _dir) = rig(&windowed(json!({ "provider": "openai", "model": "gpt-5", "effort": "high" }))).await;
    for next in [
        json!({ "provider": "openai", "model": "gpt-5", "effort": "low" }),
        json!({ "provider": "openai", "model": "gpt-5", "modelParameters": { "verbosity": "low" } }),
    ] {
        service.set_route(&thread, &obj(&next), &super::route_service::SetRouteOptions::default()).await.expect("the write is adopted");
        let route = writer.route(&thread);
        assert!(route.get("contextPercent").is_none(), "{next}: the saved 80% is not taken: {route:?}");
        assert!(!truthy_tokens(&route), "{next}: no window is chosen: {route:?}");
        assert_eq!(saved_context(&service, "openai/gpt-5"), (json!(80), Value::Null), "{next}: the model's saved window stays");
    }
    service.set_effort(&thread, &json!("medium"), false).await.expect("an effort change");
    assert!(writer.route(&thread).get("contextPercent").is_none());
    assert_eq!(saved_context(&service, "openai/gpt-5"), (json!(80), Value::Null), "an effort tuning leaves the saved window");
}

fn truthy_tokens(route: &Obj) -> bool {
    route.get("contextTokens").is_some_and(|tokens| !tokens.is_null())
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

fn antigravity_snapshot(rows: &[(&str, &[&str])]) -> Value {
    let mut snapshot = CatalogSnapshot::default();
    let provider = ProviderId::from("acp-antigravity");
    let records = rows
        .iter()
        .map(|(id, efforts)| {
            let mut record = CatalogModelRecord::new(provider.clone(), *id);
            record.reasoning_efforts = efforts.iter().map(|level| (*level).to_owned()).collect();
            record.context_window = Some(500_000);
            record.max_context_window = Some(1_048_576);
            record
        })
        .collect();
    snapshot.models.insert(provider, records);
    serde_json::to_value(snapshot).unwrap()
}

fn neon_metas(provider: &str) -> Value {
    let mut metas = Obj::new();
    metas.insert(
        format!("{provider}/gemini-4-neon"),
        json!({
            "id": "gemini-4-neon",
            "provider": provider,
            "contextWindow": 500_000,
            "maxContextWindow": 1_048_576,
            "reasoningLevels": ["low", "medium", "high", "xhigh"]
        }),
    );
    metas.insert(
        format!("{provider}/gemini-4-neon-high"),
        json!({
            "id": "gemini-4-neon-high",
            "provider": provider,
            "contextWindow": 500_000,
            "maxContextWindow": 1_048_576,
            "supportsReasoning": true
        }),
    );
    Value::Object(metas)
}

fn assert_followed_effort_unpin(log: &Arc<Mutex<Log>>) {
    let guard = log.lock().unwrap();
    assert_eq!(guard.follows.len(), 1, "unpinning a saved tier route must follow the session onto the base model");
    let follow = &guard.follows[0];
    assert!(follow.apply_to_current_session && follow.switch_established && follow.defer_until_next_turn, "{follow:?}");
    assert!(!follow.compact_before_switch, "explicit /effort must not trigger pre-switch compaction");
    assert_eq!(guard.tunes, 0, "unpinning replaces same-model tune with session follow");
}

#[tokio::test]
async fn set_effort_unpins_saved_native_antigravity_tier_route_preserving_scopes_and_context() {
    let thread = ThreadId::from("t");
    let snapshot = antigravity_snapshot(&[("gemini-4-neon", &["low", "medium", "high", "xhigh"])]);

    // Main Lead is the saved tier pin: explicit /effort unpins to the grouped base, preserves live context and
    // saved modelSettings context, replaces legacy autoEffort, and updates the Lead preset with its fallbacks.
    let lead = json!({
        "id": "workflow-lead", "name": "WORKFLOW LEAD", "type": "agent", "tools": "full",
        "provider": "acp-antigravity", "model": "gemini-4-neon-high",
        "fallbacks": [{ "provider": "openai", "model": "gpt-5" }]
    });
    let main_case = json!({
        "config": {
            "default": "workflow-lead",
            "presets": [{ "id": "other", "name": "workflow-lead", "provider": "openai", "model": "gpt-5" }, lead.clone()],
            "modelSettings": { "acp-antigravity/gemini-4-neon": { "contextPercent": 80 } }
        },
        "live": { "provider": "acp-antigravity", "model": "gemini-4-neon-high", "contextTokens": 524_288, "autoEffort": true },
        "metas": neon_metas("acp-antigravity"),
        "snapshot": snapshot.clone()
    });
    let (service, writer, log, _dir) = rig(&main_case).await;
    let updated = service.set_effort(&thread, &json!("low"), false).await.expect("explicit effort edit");
    assert_eq!(
        (&updated["provider"], &updated["model"], &updated["effort"], &updated["effortAuto"]),
        (&json!("acp-antigravity"), &json!("gemini-4-neon"), &json!("low"), &json!(false)),
        "explicit /effort unpins saved native Antigravity tier route to its grouped base"
    );
    assert!(updated.get("autoEffort").is_none(), "legacy autoEffort is replaced by explicit effortAuto");
    assert_eq!(updated.get("contextTokens"), Some(&json!(524_288)), "thread contextTokens is preserved");
    assert!(updated.get("contextPercent").is_none(), "saved modelSettings contextPercent must not override thread context");
    assert_eq!(writer.route(&thread)["model"], json!("gemini-4-neon"));
    assert_eq!(log.lock().unwrap().refreshes.last().unwrap()["meta"]["id"], json!("gemini-4-neon"), "effort refresh uses base model metadata");
    assert_followed_effort_unpin(&log);
    let config = service.config.agent();
    assert_eq!(
        (&config["modelSettings"]["acp-antigravity/gemini-4-neon"]["effort"], &config["modelSettings"]["acp-antigravity/gemini-4-neon"]["effortAuto"]),
        (&json!("low"), &json!(false))
    );
    assert_eq!(saved_context(&service, "acp-antigravity/gemini-4-neon"), (json!(80), Value::Null), "saved base window is preserved");
    assert!(config["modelSettings"].get("acp-antigravity/gemini-4-neon-high").is_none(), "old tier pin settings key is not written");
    let stored_lead = lead_preset(&config);
    assert_eq!(
        (&stored_lead["provider"], &stored_lead["model"], &stored_lead["effort"], &stored_lead["effortAuto"]),
        (&json!("acp-antigravity"), &json!("gemini-4-neon"), &json!("low"), &json!(false)),
        "Lead pinned to the edited tier route moves to the grouped base"
    );
    assert_eq!(stored_lead["fallbacks"], lead["fallbacks"], "Lead fallbacks are preserved");

    let mut unavailable = main_case.clone();
    unavailable["unavailable"] = json!("acp-antigravity");
    let (service, writer, log, _dir) = rig(&unavailable).await;
    let before_config = service.config.agent();
    assert!(service.set_effort(&thread, &json!("low"), false).await.is_err());
    assert_eq!(writer.route(&thread)["model"], json!("gemini-4-neon-high"));
    assert_eq!(service.config.agent(), before_config);
    assert!(log.lock().unwrap().follows.is_empty());

    // session_only: unpins the live route while leaving the Lead preset and modelSettings untouched.
    let (service, writer, log, _dir) = rig(&main_case).await;
    let before_config = service.config.agent();
    let updated = service.set_effort(&thread, &json!("low"), true).await.expect("session-only effort edit");
    assert_eq!(
        (&updated["provider"], &updated["model"], &updated["effort"], &updated["effortAuto"]),
        (&json!("acp-antigravity"), &json!("gemini-4-neon"), &json!("low"), &json!(false))
    );
    assert_eq!(updated.get("contextTokens"), Some(&json!(524_288)));
    assert_eq!(writer.route(&thread)["model"], json!("gemini-4-neon"));
    assert_eq!(log.lock().unwrap().refreshes.last().unwrap()["meta"]["id"], json!("gemini-4-neon"));
    assert_followed_effort_unpin(&log);
    assert_eq!(service.config.agent(), before_config, "session-only edit writes nothing to config");

    // Non-Main session: unpins live route and base modelSettings, leaving a different Lead preset untouched.
    let other_lead = json!({
        "id": "workflow-lead", "name": "WORKFLOW LEAD", "type": "agent", "tools": "full",
        "provider": "openai", "model": "gpt-5", "effort": "high",
        "fallbacks": [{ "provider": "anthropic", "model": "claude-sonnet" }]
    });
    let non_main_case = json!({
        "config": { "default": "workflow-lead", "presets": [other_lead.clone()] },
        "live": { "provider": "acp-antigravity", "model": "gemini-4-neon-high", "contextPercent": 50 },
        "metas": neon_metas("acp-antigravity"),
        "snapshot": snapshot.clone()
    });
    let (service, _writer, log, _dir) = rig(&non_main_case).await;
    let updated = service.set_effort(&thread, &json!("medium"), false).await.expect("non-main effort edit");
    assert_eq!(
        (&updated["provider"], &updated["model"], &updated["effort"], &updated["effortAuto"]),
        (&json!("acp-antigravity"), &json!("gemini-4-neon"), &json!("medium"), &json!(false))
    );
    assert_eq!(updated.get("contextPercent"), Some(&json!(50)));
    assert_followed_effort_unpin(&log);
    let config = service.config.agent();
    assert_eq!(config["modelSettings"]["acp-antigravity/gemini-4-neon"]["effort"], json!("medium"));
    assert_eq!(saved_context(&service, "acp-antigravity/gemini-4-neon"), (Value::Null, Value::Null));
    assert!(config["modelSettings"].get("acp-antigravity/gemini-4-neon-high").is_none());
    let stored_lead = lead_preset(&config);
    assert_eq!(
        (&stored_lead["provider"], &stored_lead["model"], &stored_lead["effort"], &stored_lead["fallbacks"]),
        (&other_lead["provider"], &other_lead["model"], &other_lead["effort"], &other_lead["fallbacks"]),
        "non-Main effort edit leaves the Lead preset unchanged"
    );

    // Hopped / pending tuning pick + explicit /effort auto when grouped base supports Auto.
    let hopped_case = json!({
        "config": {},
        "live": { "provider": "openai", "model": "gpt-5", "effort": "high" },
        "tuningPick": { "provider": "acp-antigravity", "model": "gemini-4-neon-high", "contextTokens": 524_288 },
        "metas": neon_metas("acp-antigravity"),
        "autoTable": { "acp-antigravity/gemini-4-neon": true },
        "snapshot": snapshot.clone()
    });
    let (service, _writer, log, _dir) = rig(&hopped_case).await;
    let auto = service.set_effort(&thread, &json!("auto"), false).await.expect("explicit auto on hopped tier route");
    assert_eq!(
        (&auto["provider"], &auto["model"], &auto["effort"], &auto["effortAuto"]),
        (&json!("acp-antigravity"), &json!("gemini-4-neon"), &Value::Null, &json!(true))
    );
    assert_eq!(auto.get("contextTokens"), Some(&json!(524_288)));
    assert_followed_effort_unpin(&log);
    let hopped_config = service.config.agent();
    assert_eq!(hopped_config["modelSettings"]["acp-antigravity/gemini-4-neon"]["effortAuto"], json!(true));
    assert!(hopped_config["modelSettings"].get("openai/gpt-5").is_none());
    assert!(hopped_config["modelSettings"].get("acp-antigravity/gemini-4-neon-high").is_none());
    assert!(hopped_config.get("presets").is_none());

    let mut held_case = hopped_case;
    held_case["tuningPick"]["preSwitchCompaction"] = json!(true);
    let (service, _, log, _dir) = rig(&held_case).await;
    service.set_effort(&thread, &json!("medium"), true).await.unwrap();
    assert!(log.lock().unwrap().follows[0].compact_before_switch);

    // Legacy native Antigravity provider alias resolves canonical catalog metadata while preserving its provider id.
    let legacy_case = json!({
        "config": {},
        "live": { "provider": "acp-antigravity-cli", "model": "gemini-4-neon-high" },
        "metas": neon_metas("acp-antigravity"),
        "snapshot": snapshot
    });
    let (service, _writer, log, _dir) = rig(&legacy_case).await;
    let legacy = service.set_effort(&thread, &json!("low"), true).await.expect("legacy alias effort edit");
    assert_eq!(
        (&legacy["provider"], &legacy["model"], &legacy["effort"], &legacy["effortAuto"]),
        (&json!("acp-antigravity-cli"), &json!("gemini-4-neon"), &json!("low"), &json!(false))
    );
    assert_eq!(log.lock().unwrap().refreshes.last().unwrap()["meta"]["id"], json!("gemini-4-neon"));
    assert_followed_effort_unpin(&log);
}

#[tokio::test]
async fn set_effort_keeps_stored_tier_pins_when_unqualified_or_other_provider() {
    let thread = ThreadId::from("t");

    // Base does not declare the saved tier ("other-high" while "other" only offers low/medium).
    let unsupported_tier = json!({
        "config": {
            "default": "workflow-lead",
            "presets": [{ "id": "workflow-lead", "name": "WORKFLOW LEAD", "type": "agent", "tools": "full", "provider": "acp-antigravity", "model": "other-high" }]
        },
        "live": { "provider": "acp-antigravity", "model": "other-high" },
        "metas": {
            "acp-antigravity/other": { "id": "other", "provider": "acp-antigravity", "contextWindow": 500_000, "reasoningLevels": ["low", "medium"] },
            "acp-antigravity/other-high": { "id": "other-high", "provider": "acp-antigravity", "contextWindow": 500_000, "supportsReasoning": true }
        },
        "snapshot": antigravity_snapshot(&[("other", &["low", "medium"])])
    });
    let (service, _writer, log, _dir) = rig(&unsupported_tier).await;
    let updated = service.set_effort(&thread, &json!("low"), false).await.expect("unsupported tier keeps pin");
    assert_eq!(updated["model"], json!("other-high"));
    assert_eq!(lead_preset(&service.config.agent())["model"], json!("other-high"));
    assert!(log.lock().unwrap().follows.is_empty());
    assert_eq!(log.lock().unwrap().tunes, 1);

    // Base is unresolved / placeholder with no effort options.
    let unresolved_base = json!({
        "config": {},
        "live": { "provider": "acp-antigravity", "model": "lone-high" },
        "metas": {
            "acp-antigravity/lone": { "id": "lone", "provider": "acp-antigravity" },
            "acp-antigravity/lone-high": { "id": "lone-high", "provider": "acp-antigravity", "supportsReasoning": true }
        }
    });
    let (service, _writer, log, _dir) = rig(&unresolved_base).await;
    let updated = service.set_effort(&thread, &json!("low"), false).await.expect("unresolved base keeps pin");
    assert_eq!(updated["model"], json!("lone-high"));
    assert!(log.lock().unwrap().follows.is_empty());
    assert_eq!(log.lock().unwrap().tunes, 1);

    // Exact suffixed row is explicitly listed alongside the base in the catalog snapshot.
    let exact_listed = json!({
        "config": {},
        "live": { "provider": "acp-antigravity", "model": "gemini-4-neon-low" },
        "metas": {
            "acp-antigravity/gemini-4-neon": { "id": "gemini-4-neon", "provider": "acp-antigravity", "contextWindow": 500_000, "reasoningLevels": ["low", "high"] },
            "acp-antigravity/gemini-4-neon-low": { "id": "gemini-4-neon-low", "provider": "acp-antigravity", "contextWindow": 500_000, "supportsReasoning": true }
        },
        "snapshot": antigravity_snapshot(&[("gemini-4-neon", &["low", "high"]), ("gemini-4-neon-low", &[])])
    });
    let (service, _writer, log, _dir) = rig(&exact_listed).await;
    let updated = service.set_effort(&thread, &json!("high"), false).await.expect("exact listed row keeps pin");
    assert_eq!(updated["model"], json!("gemini-4-neon-low"));
    assert!(log.lock().unwrap().follows.is_empty());
    assert_eq!(log.lock().unwrap().tunes, 1);

    // Other providers and legacy antigravity-oauth never rewrite suffixed pins even if a base model declares efforts.
    for (provider, base, pinned) in
        [("openai", "gpt-5", "gpt-5-high"), ("antigravity-oauth", "gemini-4-neon", "gemini-4-neon-high"), ("acp-claude", "claude-opus", "claude-opus-high")]
    {
        let mut metas = Obj::new();
        metas.insert(
            format!("{provider}/{base}"),
            json!({ "id": base, "provider": provider, "contextWindow": 200_000, "reasoningLevels": ["low", "medium", "high", "xhigh"] }),
        );
        metas.insert(format!("{provider}/{pinned}"), json!({ "id": pinned, "provider": provider, "contextWindow": 200_000, "supportsReasoning": true }));
        let other_provider = json!({
            "config": {},
            "live": { "provider": provider, "model": pinned },
            "metas": Value::Object(metas)
        });
        let (service, _writer, log, _dir) = rig(&other_provider).await;
        let updated = service.set_effort(&thread, &json!("low"), false).await.expect("other provider keeps pin");
        assert_eq!(updated["model"], json!(pinned), "{provider} must keep its model id");
        assert!(log.lock().unwrap().follows.is_empty());
        assert_eq!(log.lock().unwrap().tunes, 1);
    }

    // Invalid input, empty/null (non-explicit) input, and refused /effort auto leave a supported pin untouched.
    let snapshot = antigravity_snapshot(&[("gemini-4-neon", &["low", "medium", "high", "xhigh"])]);
    let supported_case = json!({
        "config": {
            "default": "workflow-lead",
            "presets": [{ "id": "workflow-lead", "name": "WORKFLOW LEAD", "type": "agent", "tools": "full", "provider": "acp-antigravity", "model": "gemini-4-neon-high" }]
        },
        "live": { "provider": "acp-antigravity", "model": "gemini-4-neon-high" },
        "metas": neon_metas("acp-antigravity"),
        "autoTable": { "acp-antigravity/gemini-4-neon": false, "acp-antigravity/gemini-4-neon-high": false },
        "snapshot": snapshot
    });
    let (service, writer, log, _dir) = rig(&supported_case).await;
    assert!(service.set_effort(&thread, &json!("bogus"), false).await.is_err());
    assert_eq!(writer.route(&thread)["model"], json!("gemini-4-neon-high"));
    assert_eq!(lead_preset(&service.config.agent())["model"], json!("gemini-4-neon-high"));
    assert!(log.lock().unwrap().follows.is_empty());
    assert_eq!(log.lock().unwrap().tunes, 0);

    let cleared = service.set_effort(&thread, &json!(""), false).await.expect("empty input keeps pin");
    assert_eq!(cleared["model"], json!("gemini-4-neon-high"));
    assert_eq!(lead_preset(&service.config.agent())["model"], json!("gemini-4-neon-high"));
    assert!(log.lock().unwrap().follows.is_empty());
    assert_eq!(log.lock().unwrap().tunes, 1);

    let nulled = service.set_effort(&thread, &Value::Null, false).await.expect("null input keeps pin");
    assert_eq!(nulled["model"], json!("gemini-4-neon-high"));
    assert_eq!(lead_preset(&service.config.agent())["model"], json!("gemini-4-neon-high"));
    assert!(log.lock().unwrap().follows.is_empty());
    assert_eq!(log.lock().unwrap().tunes, 2);

    let refused_auto = service.set_effort(&thread, &json!("auto"), true).await.expect("refused auto keeps pin");
    assert_eq!((&refused_auto["model"], &refused_auto["effortAuto"]), (&json!("gemini-4-neon-high"), &json!(false)));
    assert!(log.lock().unwrap().follows.is_empty());
    assert_eq!(log.lock().unwrap().tunes, 3);
}
