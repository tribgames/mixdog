//! The production worlds of the hidden-role dispatch ([`DispatchWorld`], [`HostWorld`]): what a
//! `cycle1-agent` (or title, or explore) dispatch reads of the configuration and the product
//! around it, and what the inline host checks before it runs one.
//!
//! The values are Node's: `getHiddenAgent` (`defaults/agents.json` with the frontmatter of its `systemFile`),
//! `resolveRuntimeSpec`, and `contextSelectionFromState(resolveRouteContextState(..))`.
//! `configuredAgentRouteCandidates` is the config's `agents.<role>` entry: Node asks the bot store
//! first, but an internal role is never a bot (agent creation refuses a name that collides with
//! `listHiddenAgentNames`), so the store answers "no bot" and the config decides.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use mixdog_agent::cancel::Cancel;
use mixdog_agent::env::Clock;
use mixdog_ai::catalog::{CatalogService, ProviderReadiness};
use mixdog_ai::service::admin_route::{jnum, number, resolve_route_context_state, truthy};
use mixdog_core_config::config::Config;
use mixdog_core_config::config::hidden_agents::hidden_agent;
use mixdog_core_ports::ports::route_facts::RouteFacts;
use serde_json::{Map, Value};

use super::agent_dispatch::{DispatchWorld, HostWorld};
use super::run_seams::EnvReader;

/// `String(value ?? '').trim()`.
fn clean(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => mixdog_js::js_trim(text).to_owned(),
        Some(other) => mixdog_js::js_trim(&mixdog_js::value_to_string(other)).to_owned(),
    }
}

/// `resolveRuntimeSpec(preset, { lane: 'agent', agentId })`: effort and fast changes share a
/// session; role, provider or model changes do not. (Node throws `agent lane requires agentId` for an
/// empty id; a dispatch always names its agent, so the id is never empty here.)
pub fn resolve_runtime_spec(preset: &Value, agent: &str) -> Value {
    let provider = Some(clean(preset.get("provider"))).filter(|p| !p.is_empty()).unwrap_or_else(|| "unknown".into());
    let model = Some(clean(preset.get("model"))).filter(|m| !m.is_empty()).unwrap_or_else(|| "_".into());
    serde_json::json!({
        "lane": "agent",
        "scopeKey": format!("agent:{agent}:{provider}:{model}"),
        "reuse": true,
        "preset": preset,
    })
}

/// `configuredAgentRouteCandidates(config, role)` for an internal role: the config's `agents.<role>`
/// when it names a route.
pub fn configured_route_candidates(config: &Map<String, Value>, role: &str) -> Vec<Value> {
    let id = mixdog_js::js_trim(role);
    if id.is_empty() {
        return Vec::new();
    }
    config.get("agents").and_then(|agents| agents.get(id)).filter(|route| truthy(Some(route))).cloned().into_iter().collect()
}

/// `assertOpen(signal)`: an aborted signal throws its own reason first, then a closed host throws.
fn open_check(closed: bool, cancel: Option<&Cancel>) -> Result<(), String> {
    if let Some(cancel) = cancel.filter(|cancel| cancel.is_aborted()) {
        return Err(cancel.reason());
    }
    if closed {
        return Err("session runtime host is closed".to_owned());
    }
    Ok(())
}

/// The model window a route's own context choice is sized on (`cachedRouteWindows`).
pub trait RouteWindows: Send + Sync {
    fn window_meta(&self, provider: &str, model: &str) -> Option<Value>;
}

/// The provider catalog's cached model row.
pub struct CatalogWindows(pub Arc<CatalogService>);

impl RouteWindows for CatalogWindows {
    fn window_meta(&self, provider: &str, model: &str) -> Option<Value> {
        self.0.cached_windows(provider, model).and_then(|windows| serde_json::to_value(windows).ok())
    }
}

fn has_window(meta: &Value) -> bool {
    number(meta.get("contextWindow")) > 0.0 || number(meta.get("maxContextWindow")) > 0.0
}

/// Route windows resolved through [`RouteFacts`]: answers ACP agent routes from the agent's reported window and
/// provider routes from the catalog, matching primary sessions.
pub struct RouteFactsWindows(pub Arc<dyn RouteFacts>);

impl RouteWindows for RouteFactsWindows {
    fn window_meta(&self, provider: &str, model: &str) -> Option<Value> {
        let meta = self.0.model_meta(provider, model);
        self.0.window_meta(provider, model, &meta).filter(has_window)
    }
}

/// `contextSelectionFromState(resolveRouteContextState(preset, null), preset)`: the session fields a
/// route's own context choice creates a session with. A model whose window is not known resolves to
/// nothing, so the choice travels as stored. Only set fields are returned.
pub fn context_selection(preset: &Value, windows: &dyn RouteWindows) -> Map<String, Value> {
    let route = preset.as_object().cloned().unwrap_or_default();
    let meta = windows.window_meta(&clean(route.get("provider")), &clean(route.get("model")));
    let state = resolve_route_context_state(&route, meta.as_ref());
    let window_known = state.context_default_percent.is_some();
    let percent = state.context_percent.map(jnum).or_else(|| route.get("contextPercent").cloned());
    let window = state.selected_context_window.map(jnum);
    let tokens = state.context_tokens.map(jnum).or_else(|| if window_known { None } else { route.get("contextTokens").cloned() });
    let mut chosen = Map::new();
    for (key, value) in [("contextPercent", percent), ("selectedContextWindow", window), ("contextTokens", tokens)] {
        if let Some(value) = value.filter(|v| truthy(Some(v))) {
            chosen.insert(key.into(), value);
        }
    }
    chosen
}

/// [`DispatchWorld`] over the saved config, the shipped internal agents and the catalog.
pub struct AgentWorld {
    config: Config,
    windows: Arc<dyn RouteWindows>,
    env: EnvReader,
    clock: Arc<dyn Clock>,
    stall_log: StallLog,
}

/// Where the `stall_abort` rows of a stopped dispatch go (the host's failure log).
pub type StallLog = Arc<dyn Fn(Map<String, Value>) + Send + Sync>;

impl AgentWorld {
    pub fn new(config: Config, windows: Arc<dyn RouteWindows>, env: EnvReader, clock: Arc<dyn Clock>, stall_log: StallLog) -> Self {
        Self { config, windows, env, clock, stall_log }
    }
}

impl DispatchWorld for AgentWorld {
    /// The `agent` section of the saved file (`getConfigSnapshot` is `loadConfig`'s agent config): the roles' routes
    /// (`agents.<role>`), `presets`, `default` and `maintenance`.
    fn config(&self) -> Map<String, Value> {
        self.config.agent()
    }

    fn hidden_agent(&self, name: &str) -> Option<Value> {
        hidden_agent(name)
    }

    fn route_candidates(&self, config: &Map<String, Value>, role: &str) -> Vec<Value> {
        configured_route_candidates(config, role)
    }

    fn runtime_spec(&self, preset: &Value, agent: &str) -> Value {
        resolve_runtime_spec(preset, agent)
    }

    fn context_selection(&self, preset: &Value) -> Map<String, Value> {
        context_selection(preset, self.windows.as_ref())
    }

    fn env(&self, name: &str) -> Option<String> {
        (self.env)(name)
    }

    fn clock(&self) -> Arc<dyn Clock> {
        self.clock.clone()
    }

    fn diagnostic(&self, line: &str) {
        mixdog_rt::node_stderr!("{line}");
    }

    fn record_stall_abort(&self, ctx: Map<String, Value>) {
        (self.stall_log)(ctx);
    }
}

/// [`HostWorld`] of the inline host: open until [`AgentHost::close`], and the providers the agents
/// reach are readied through the runtime's [`ProviderReadiness`] (`ensure_providers_ready(None)`).
pub struct AgentHost {
    readiness: Arc<ProviderReadiness>,
    closed: Arc<AtomicBool>,
}

impl AgentHost {
    pub fn new(readiness: Arc<ProviderReadiness>) -> Self {
        Self { readiness, closed: Arc::new(AtomicBool::new(false)) }
    }

    /// The host is closing: every later dispatch is refused.
    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }
}

#[async_trait]
impl HostWorld for AgentHost {
    fn assert_open(&self, cancel: Option<&Cancel>) -> Result<(), String> {
        open_check(self.closed.load(Ordering::SeqCst), cancel)
    }

    async fn prepare_providers(&self, cancel: &Cancel) -> Result<(), String> {
        self.assert_open(Some(cancel))?;
        self.readiness.ensure_providers_ready(None).await.map_err(|error| error.message)?;
        self.assert_open(Some(cancel))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Table;

    impl RouteWindows for Table {
        fn window_meta(&self, provider: &str, model: &str) -> Option<Value> {
            match (provider, model) {
                ("p", "known") => Some(serde_json::json!({ "contextWindow": 400000, "maxContextWindow": 1000000 })),
                ("p", "plain") => Some(serde_json::json!({ "contextWindow": 200000, "maxContextWindow": 200000 })),
                ("p", "only-max") => Some(serde_json::json!({ "maxContextWindow": 500000 })),
                _ => None,
            }
        }
    }
    #[test]
    fn the_route_candidates_of_a_role_are_its_configured_route() {
        let config = serde_json::json!({ "agents": { "maintainer": { "provider": "p", "model": "m" }, "explore": "" } });
        let config = config.as_object().unwrap();
        assert_eq!(configured_route_candidates(config, " maintainer "), vec![serde_json::json!({ "provider": "p", "model": "m" })]);
        assert!(configured_route_candidates(config, "explore").is_empty(), "an empty route is no route");
        assert!(configured_route_candidates(config, "").is_empty());
        assert!(configured_route_candidates(config, "absent").is_empty());
    }

    struct Epoch;

    impl Clock for Epoch {
        fn now_ms(&self) -> i64 {
            0
        }
    }

    #[test]
    fn an_aborted_signal_is_refused_with_its_reason_before_a_closed_host() {
        let cancel = Cancel::new();
        assert_eq!(open_check(false, Some(&cancel)), Ok(()));
        assert_eq!(open_check(true, None), Err("session runtime host is closed".to_owned()));
        cancel.abort("stop now");
        assert_eq!(open_check(true, Some(&cancel)), Err("stop now".to_owned()));
        assert_eq!(open_check(false, Some(&cancel)), Err("stop now".to_owned()));
    }

    #[tokio::test]
    async fn a_dispatch_reads_the_agent_section_of_the_saved_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mixdog-config.json");
        let saved = serde_json::json!({
            "agent": { "agents": { "maintainer": { "provider": "p", "model": "m", "effortAuto": false } }, "default": "lead", "presets": [{ "id": "lead", "effortAuto": false }] },
            "agents": { "greeted": true },
        });
        std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
        let tokens = mixdog_rt::testing::tokens();
        let lanes = mixdog_core_config::config::ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
        let (config, _) = Config::open(path, Arc::new(mixdog_core_api::mock::MockStatePublisher::default()), lanes).await.unwrap();
        let world = AgentWorld::new(config, Arc::new(Table), Arc::new(|_: &str| None), Arc::new(Epoch), Arc::new(|_| {}));
        let seen = world.config();
        assert_eq!(
            world.route_candidates(&seen, "maintainer"),
            vec![serde_json::json!({ "provider": "p", "model": "m", "effortAuto": false })],
            "the Maintainer's route"
        );
        assert_eq!(seen.get("default"), Some(&serde_json::json!("lead")));
        assert_eq!(seen.get("presets"), Some(&serde_json::json!([{ "id": "lead", "effortAuto": false }])));
        assert!(seen.get("agent").is_none(), "the section itself, not the file that holds it");
    }

    #[tokio::test]
    async fn agent_host_prepares_registry_from_effective_provider_snapshot() {
        mixdog_rt::testing::tokens();
        use mixdog_ai::registry::providers::{ProviderBuilder, ProviderRegistry};
        use mixdog_core_api::domain::mock::MockProvider;
        use mixdog_core_api::domain::provider::ProviderAdapter;
        use mixdog_protocol::ProviderId;

        struct StubBuilder;
        #[async_trait]
        impl ProviderBuilder for StubBuilder {
            async fn build(&self, name: &str, _: &Value) -> Result<Arc<dyn ProviderAdapter>, String> {
                let mut provider = MockProvider::new([]);
                provider.id = ProviderId::from(name.to_owned());
                Ok(Arc::new(provider))
            }
            async fn custom_key_ids(&self, _: &str) -> Result<Vec<String>, String> {
                Ok(Vec::new())
            }
            fn available(&self, _: &str) -> bool {
                true
            }
            async fn oauth_credentials_usable(&self, _: &str) -> Result<bool, String> {
                Ok(true)
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let registry = Arc::new(ProviderRegistry::new(Arc::new(StubBuilder)));
        let catalog = crate::run_host::compaction_world::tests::cold_catalog(dir.path()).await;
        let readiness = ProviderReadiness::new(registry.clone(), catalog);
        readiness.set_providers(serde_json::json!({ "opencode-go-oauth": { "enabled": true } }).as_object().cloned().unwrap());
        let host = AgentHost::new(readiness);
        host.prepare_providers(&Cancel::new()).await.expect("effective providers initialize the registry");
        assert!(registry.registered("opencode-go-oauth").is_some());
    }

    #[test]
    fn route_facts_windows_resolves_acp_windows_and_ignores_windowless_placeholders() {
        struct StubFacts;
        #[async_trait]
        impl RouteFacts for StubFacts {
            fn is_known(&self, _: &str, _: &Map<String, Value>) -> bool {
                true
            }
            async fn ensure_ready(&self, _: &Map<String, Value>, _: &str) -> Result<(), String> {
                Ok(())
            }
            fn model_meta(&self, provider: &str, model: &str) -> Value {
                serde_json::json!({ "id": model, "provider": provider })
            }
            fn window_meta(&self, provider: &str, model: &str, meta: &Value) -> Option<Value> {
                match (provider, model) {
                    ("acp-agent", "m") => Some(serde_json::json!({ "contextWindow": 250_000, "maxContextWindow": 250_000 })),
                    ("acp-agent", "unreported") => None,
                    _ => Some(meta.clone()),
                }
            }
            fn catalog_knows(&self, _: &str, _: &str) -> bool {
                false
            }
            fn fast_capable(&self, _: &str, _: &Value, _: Option<&str>, _: &Value) -> bool {
                false
            }
            fn ultrafast_capable(&self, _: &str, _: &Value) -> bool {
                false
            }
        }

        let windows = RouteFactsWindows(Arc::new(StubFacts));
        assert_eq!(windows.window_meta("acp-agent", "m"), Some(serde_json::json!({ "contextWindow": 250_000, "maxContextWindow": 250_000 })));
        assert_eq!(windows.window_meta("acp-agent", "unreported"), None);
        assert_eq!(windows.window_meta("other", "m"), None, "windowless placeholder rows must not be treated as a known window");

        let chosen = context_selection(&serde_json::json!({ "provider": "acp-agent", "model": "m", "contextPercent": 50 }), &windows);
        assert_eq!(chosen.get("selectedContextWindow"), Some(&serde_json::json!(125_000)));
        assert_eq!(chosen.get("contextPercent"), Some(&serde_json::json!(50)));
    }
}
