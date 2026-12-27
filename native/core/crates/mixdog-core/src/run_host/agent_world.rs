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
use mixdog_ai::service::admin_route::{agent_context_selection, number, truthy};
use mixdog_core_config::config::Config;
use mixdog_core_config::config::hidden_agents::hidden_agent;
use mixdog_core_ports::ports::route_facts::RouteFacts;
use serde_json::{Map, Value};

use super::agent_dispatch::{DispatchWorld, HostWorld};
use super::run_seams::EnvReader;
use super::tool_surface::clean;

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
    agent_context_selection(&route, meta.as_ref())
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
