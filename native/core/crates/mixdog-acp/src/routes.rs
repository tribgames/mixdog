//! A route on an agent, for every reader of a route: the agent is no provider of the catalog or the registry, so what
//! those readers ask of a route's provider is answered here for an agent's route.

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_agent::agent_tool::model_select::{ListOptions, ModelCatalog, ModelRow};
use mixdog_ai::service::routes::{
    DefaultSearchFallback, DefaultSearchRoute, is_web_search_capable_provider, pick_quick_web_search_model, web_search_capable_for,
};
use mixdog_core_api::call::CoreRequest;
use mixdog_core_api::call::Reply;
use mixdog_core_api::error::CoreError;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::Method;
use mixdog_core_api::service::Admit;
use mixdog_core_api::service::DomainService;
use mixdog_core_domains::domains::ai_account::collaborators::WebSearchModels;
use mixdog_core_domains::domains::ai_account::failure::Failure;
use mixdog_core_domains::domains::ai_admin::chain::RouteFacts;
use mixdog_core_ports::ports::route::Route;
use mixdog_core_ports::ports::route_facts::AgentAnswer;
use mixdog_core_ports::ports::route_facts::AgentAsk;
use mixdog_core_ports::ports::route_facts::AgentAskError;
use mixdog_core_ports::ports::route_facts::RouteSender;
use mixdog_core_ports::ports::route_write::RouteWriter;
use mixdog_protocol::ThreadId;
use mixdog_tools::orch::util::PortError;
use serde_json::Map;
use serde_json::Value;

use crate::agents::Agents;
use crate::preset::AgentPreset;

fn is_own_orchestration(preset: &AgentPreset, model: &str) -> bool {
    preset.quirks.own_orchestration.iter().any(|prefix| model.starts_with(prefix.as_str()))
}

fn preset_search_capable(preset: &AgentPreset) -> bool {
    !matches!(preset.own_tools_off, Some(crate::preset::OwnToolsOff::AgentFile(_))) && is_web_search_capable_provider(&preset.provider)
}

fn model_web_search_capable(agents: &Agents, preset: &AgentPreset, model: &str) -> bool {
    let model = model.trim();
    preset_search_capable(preset)
        && web_search_capable_for(&preset.provider, model, None, None)
        && agents.refuses_model(preset, model).is_none()
        && !is_own_orchestration(preset, model)
}

fn web_search_capable(agents: &Arc<Agents>, preset: &AgentPreset, model: &str) -> bool {
    model_web_search_capable(agents, preset, model) && agents.selectable(preset).is_ok()
}

fn pick_acp_search_model(agents: &Agents, preset: &AgentPreset, models: &crate::session::Models, skip_model: Option<&str>) -> Option<String> {
    if !preset_search_capable(preset) {
        return None;
    }
    let capable: Vec<String> = crate::tiers::offered(models, &preset.quirks)
        .into_iter()
        .map(|listed| listed.id)
        .filter(|id| skip_model != Some(id.as_str()) && model_web_search_capable(agents, preset, id))
        .collect();
    if let Some(picked) = pick_quick_web_search_model(&preset.provider, &capable) {
        return Some(picked);
    }
    if models.available.is_empty()
        && preset.quirks.runs_default
        && skip_model != Some(crate::agents::DEFAULT_MODEL)
        && model_web_search_capable(agents, preset, crate::agents::DEFAULT_MODEL)
    {
        return Some(crate::agents::DEFAULT_MODEL.to_owned());
    }
    None
}

const CHOOSE_SEARCH_ROUTE: &str = "open /websearch to choose another provider/model";

fn sibling_failure_reason(preset: &AgentPreset, state: &crate::agents::ObservedState) -> String {
    use crate::agents::Readiness;
    use crate::upkeep::Step;
    let name = format!("{} ({})", preset.label, preset.provider);
    match (state.running, state.refused.as_deref(), state.readiness.as_ref()) {
        (Some(Step::Installing), _, _) => format!("{name} is installing; wait for installation to finish, or {CHOOSE_SEARCH_ROUTE}"),
        (Some(Step::Updating), _, Some(Readiness::VersionTooOld { version })) => {
            format!("{name} {version} is updating; wait for the update to finish, or {CHOOSE_SEARCH_ROUTE}")
        }
        (Some(Step::Updating), _, _) => format!("{name} is updating; wait for the update to finish, or {CHOOSE_SEARCH_ROUTE}"),
        (_, Some(message), _) => format!("{name} refused the signed-in account: {message}; sign in to another account in Settings, or {CHOOSE_SEARCH_ROUTE}"),
        (_, _, Some(Readiness::Ready { .. })) => format!("{name} is ready, but offers no web-search-capable model; {CHOOSE_SEARCH_ROUTE}"),
        (_, _, Some(Readiness::SignedOut { .. })) => format!("{name} is signed out; sign in to {name} in Settings, or {CHOOSE_SEARCH_ROUTE}"),
        (_, _, Some(Readiness::NotInstalled)) => format!("{name} is not installed; install and sign in to {name} in Settings, or {CHOOSE_SEARCH_ROUTE}"),
        (_, _, Some(Readiness::VersionTooOld { version })) => {
            format!("{name} {version} is too old ({} or later is needed); update it in Settings, or {CHOOSE_SEARCH_ROUTE}", preset.minimum_version)
        }
        (_, _, Some(Readiness::VersionUnknown)) => format!("{name}'s version could not be read; check it in Settings, or {CHOOSE_SEARCH_ROUTE}"),
        (_, _, Some(Readiness::Unsupported)) => format!("{name} does not run on this computer; {CHOOSE_SEARCH_ROUTE}"),
        (_, _, Some(Readiness::Failed { message, .. })) => format!("{name} did not start: {message}; {CHOOSE_SEARCH_ROUTE}"),
        (_, _, Some(Readiness::Waiting { message })) => format!("{message}; {CHOOSE_SEARCH_ROUTE}"),
        (Some(Step::Checking), _, Some(Readiness::Checking) | None) => format!("{name} is still being checked; try again shortly, or {CHOOSE_SEARCH_ROUTE}"),
        (None, _, Some(Readiness::Checking) | None) => format!("{name} has not finished checking yet; check it in Settings, or {CHOOSE_SEARCH_ROUTE}"),
    }
}

fn apply_model_settings(rows: &mut [Value], settings: &Map<String, Value>, agents: &Agents, include_saved_effort: bool) {
    for row in rows {
        let provider = row["provider"].as_str().unwrap_or_default();
        let id = row["id"].as_str().unwrap_or_default();
        let saved = settings.get(&format!("{provider}/{id}"));
        let resolved_effort = row.get("effortOptions").map(|_| {
            let provider_effort = agents.provider_effort(provider);
            mixdog_ai::effort::resolve_route_effort(&mixdog_ai::effort::EffortResolveInput {
                provider,
                model: id,
                provider_effort: provider_effort.as_deref(),
                model_meta: Some(row),
                ..mixdog_ai::effort::EffortResolveInput::default()
            })
            .map_or(Value::Null, Value::String)
        });
        let Some(row) = row.as_object_mut() else { continue };
        if let Some(saved) = saved {
            if let Some(hidden @ Value::Bool(_)) = saved.get("hidden") {
                row.insert("savedHidden".to_owned(), hidden.clone());
            }
            if saved.get("favorite") == Some(&Value::Bool(true)) {
                row.insert("favorite".to_owned(), Value::Bool(true));
            }
        }
        if let Some(resolved) = resolved_effort {
            let saved_effort = saved.filter(|_| include_saved_effort).and_then(|s| s.get("effort"));
            row.insert("savedEffort".to_owned(), saved_effort.cloned().unwrap_or(Value::Null));
            row.insert("resolvedEffort".to_owned(), resolved);
        }
    }
}

fn is_unknown_acp_route(provider: &str) -> bool {
    provider.starts_with("acp-") && !matches!(mixdog_js::js_trim(provider), "acp-antigravity" | "acp-antigravity-cli")
}

fn inner_provider(provider: &str) -> &str {
    if mixdog_js::js_trim(provider) == "acp-antigravity-cli" { "acp-antigravity" } else { provider }
}

fn norm_provider(value: &str) -> String {
    value.to_lowercase().chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit()).collect()
}

fn unknown_acp_route_error(provider: &str) -> String {
    format!("ACP agent route \"{provider}\" is not available: no matching ACP agent preset is configured in Settings.")
}

/// [`RouteFacts`] that knows the agents' routes; every other provider is the catalog's.
pub struct AgentRouteFacts {
    pub inner: Arc<dyn RouteFacts>,
    pub agents: Arc<Agents>,
}

#[async_trait]
impl RouteFacts for AgentRouteFacts {
    fn is_known(&self, provider: &str, config: &Map<String, Value>) -> bool {
        // A saved route on an agent stays the agent's while its CLI is off or signed out, as a signed-out provider's
        // does: picking it is refused by `ensure_ready`, and a turn on it fails saying the agent's state.
        self.agents.preset_of_route(provider).is_some() || self.inner.is_known(inner_provider(provider), config)
    }

    /// As a provider's readiness waits for its initialization, an agent's waits for the check of its CLI that runs, or
    /// that it starts, and then says whether a route on it can be chosen.
    async fn ensure_ready(&self, config: &Map<String, Value>, provider: &str) -> Result<(), String> {
        match self.agents.preset_of_route(provider) {
            Some(preset) => self.agents.checked(preset).await.map_err(|refusal| refusal.message(preset)),
            None if is_unknown_acp_route(provider) => Err(unknown_acp_route_error(provider)),
            None => self.inner.ensure_ready(config, inner_provider(provider)).await,
        }
    }

    async fn ensure_route_ready(&self, config: &Map<String, Value>, provider: &str, model: &str) -> Result<(), String> {
        match self.agents.preset_of_route(provider) {
            Some(preset) => {
                let model = if model.is_empty() { crate::agents::DEFAULT_MODEL } else { model };
                if let Some(why) = self.agents.refuses_model(preset, model) {
                    return Err(why);
                }
                self.ensure_ready(config, provider).await
            }
            None if is_unknown_acp_route(provider) => Err(unknown_acp_route_error(provider)),
            None => self.inner.ensure_route_ready(config, inner_provider(provider), model).await,
        }
    }

    fn model_meta(&self, provider: &str, model: &str) -> Value {
        match self.agents.preset_of_route(provider) {
            Some(preset) => {
                let mut row = self.agents.model_row(preset, model);
                if let Some(obj) = row.as_object_mut() {
                    obj.insert("supportsWebSearch".to_owned(), Value::Bool(web_search_capable(&self.agents, preset, model)));
                }
                row
            }
            None => self.inner.model_meta(inner_provider(provider), model),
        }
    }

    async fn model_meta_fetching(&self, provider: &str, model: &str) -> Value {
        match self.agents.preset_of_route(provider) {
            Some(_) => self.model_meta(provider, model),
            None => self.inner.model_meta_fetching(inner_provider(provider), model).await,
        }
    }

    fn window_meta(&self, provider: &str, model: &str, meta: &Value) -> Option<Value> {
        match self.agents.preset_of_route(provider) {
            Some(preset) => self.agents.window_meta(preset, model),
            None => self.inner.window_meta(inner_provider(provider), model, meta),
        }
    }

    fn catalog_knows(&self, model: &str, provider: &str) -> bool {
        self.agents.preset_of_route(provider).is_some() || self.inner.catalog_knows(model, inner_provider(provider))
    }

    fn fast_capable(&self, provider: &str, meta: &Value, effort: Option<&str>, params: &Value) -> bool {
        self.agents.preset_of_route(provider).is_none() && self.inner.fast_capable(inner_provider(provider), meta, effort, params)
    }

    fn ultrafast_capable(&self, provider: &str, meta: &Value) -> bool {
        self.agents.preset_of_route(provider).is_none() && self.inner.ultrafast_capable(inner_provider(provider), meta)
    }

    fn auto_effort_capable(&self, provider: &str, model: &str, meta: &Value, params: &Value) -> Option<bool> {
        if self.agents.preset_of_route(provider).is_some() {
            return Some(false);
        }
        self.inner.auto_effort_capable(inner_provider(provider), model, meta, params)
    }

    fn provider_effort(&self, provider: &str) -> Option<String> {
        self.inner.provider_effort(inner_provider(provider))
    }

    fn effort_rejection(&self, provider: &str, model: &str) -> Option<mixdog_ai::effort::RejectionEntry> {
        self.inner.effort_rejection(inner_provider(provider), model)
    }

    fn effort_meta(&self, provider: &str, model: &str) -> Option<Value> {
        self.agents.preset_of_route(provider).is_none().then(|| self.inner.effort_meta(inner_provider(provider), model)).flatten()
    }

    /// A one-shot request on an agent's route is the agent's to answer; the agent is readied by the question itself,
    /// as a turn on it is. An unknown `acp-*` route fails with an ACP routing error instead of falling through to the
    /// HTTP provider registry, while native Antigravity delegates to the inner provider registry.
    async fn sender(&self, providers: Option<&Map<String, Value>>, provider: &str) -> Result<Option<RouteSender>, String> {
        match self.agents.preset_of_route(provider) {
            Some(preset) => Ok(Some(RouteSender::Agent(Arc::new(AgentQuestion { agents: self.agents.clone(), preset: preset.clone() })))),
            None if is_unknown_acp_route(provider) => Err(unknown_acp_route_error(provider)),
            None => self.inner.sender(providers, inner_provider(provider)).await,
        }
    }

    fn registered(&self, provider: &str) -> Option<Arc<dyn mixdog_core_api::domain::provider::ProviderAdapter>> {
        self.agents.preset_of_route(provider).is_none().then(|| self.inner.registered(inner_provider(provider))).flatten()
    }

    fn agent_quota_stop(&self, provider: &str, model: &str) -> Option<mixdog_core_ports::ports::route_facts::AgentQuotaStop> {
        match self.agents.preset_of_route(provider) {
            Some(_) => self.agents.quota_stop(provider, model),
            None => self.inner.agent_quota_stop(inner_provider(provider), model),
        }
    }

    fn init_error(&self, provider: &str) -> Option<String> {
        if self.agents.preset_of_route(provider).is_some() {
            None
        } else if is_unknown_acp_route(provider) {
            Some(unknown_acp_route_error(provider))
        } else {
            self.inner.init_error(inner_provider(provider))
        }
    }

    fn default_search_fallback(&self, config: &Map<String, Value>, main_provider: &str, main_model: &str) -> DefaultSearchFallback {
        let Some(main_preset) = self.agents.preset_of_route(main_provider) else {
            return self.inner.default_search_fallback(config, inner_provider(main_provider), main_model);
        };
        let mut siblings = self.agents.presets().iter().filter(|p| p.tool_prefix == main_preset.tool_prefix && preset_search_capable(p));
        if !self.agents.enabled() {
            let reason = if let Some(sibling) = siblings.next() {
                let name = format!("{} ({})", sibling.label, sibling.provider);
                Some(format!("ACP agents are turned off in Settings; enable ACP agents and sign in to {name} in Settings, or {CHOOSE_SEARCH_ROUTE}"))
            } else if is_web_search_capable_provider(&main_preset.provider) {
                Some(format!("ACP agents are turned off in Settings; {CHOOSE_SEARCH_ROUTE}"))
            } else {
                None
            };
            return DefaultSearchFallback { route: None, reason };
        }
        let mut reason = None;
        for preset in siblings {
            let state = self.agents.observed_state(preset);
            if state.refused.is_none()
                && let Some(crate::agents::Readiness::Ready { models, .. }) = &state.readiness
            {
                let skip = (preset.provider == main_provider).then_some(main_model.trim());
                if let Some(model) = pick_acp_search_model(&self.agents, preset, models, skip) {
                    return DefaultSearchFallback { route: Some(DefaultSearchRoute { provider: preset.provider.clone(), model }), reason: None };
                }
            }
            if reason.is_none() {
                reason = Some(sibling_failure_reason(preset, &state));
            }
        }
        if reason.is_none() && is_web_search_capable_provider(&main_preset.provider) {
            reason = Some(format!("no search-capable {} preset is available; {CHOOSE_SEARCH_ROUTE}", main_preset.label));
        }
        DefaultSearchFallback { route: None, reason }
    }
}

/// One question for the agent of a route, outside every conversation.
struct AgentQuestion {
    agents: Arc<Agents>,
    preset: AgentPreset,
}

#[async_trait]
impl AgentAsk for AgentQuestion {
    async fn ask(&self, model: &str, effort: Option<&str>, system: &str, prompt: &str) -> Result<AgentAnswer, String> {
        self.ask_routed(model, effort, system, prompt).await.map_err(AgentAskError::into_message)
    }

    async fn ask_routed(&self, model: &str, effort: Option<&str>, system: &str, prompt: &str) -> Result<AgentAnswer, AgentAskError> {
        use mixdog_core_session::session::Clock as _;
        let now_ms = Arc::new(|| mixdog_core_session::session::SystemClock.now_ms());
        let answered = crate::runs::ask_routed(&self.agents, &self.preset, (model, effort), system, prompt, now_ms).await?;
        Ok(agent_answer(answered))
    }
}

fn agent_answer(answered: crate::runs::Answered) -> AgentAnswer {
    let input_excludes_cache = answered.usage.as_ref().is_some_and(crate::surface::input_excludes_cache);
    AgentAnswer {
        text: answered.text,
        stop_reason: answered.stop_reason,
        usage: answered.usage.as_ref().map(crate::surface::provider_usage),
        input_excludes_cache,
    }
}

/// [`RouteWriter`] for a session that may be on an agent's route: leaving the agent's preset's route ends the session
/// there, and an agent's route has no provider usage to read.
pub struct AgentRouteWriter {
    pub inner: Arc<dyn RouteWriter>,
    pub agents: Arc<Agents>,
}

impl AgentRouteWriter {
    fn on_agent(&self, route: &Route) -> bool {
        route.get("provider").and_then(Value::as_str).is_some_and(|provider| self.agents.preset_of_route(provider).is_some())
    }
}

#[async_trait]
impl RouteWriter for AgentRouteWriter {
    fn route(&self, thread: &ThreadId) -> Route {
        self.inner.route(thread)
    }

    /// A session whose route leaves the preset its agent runs on (for a provider, or for another preset of the agent)
    /// has no use for that agent's session from that moment: it is ended here, not at the session's next turn, which may
    /// never come. A turn that runs in it meanwhile (the switch takes effect at the next turn) is not cut off: the session
    /// ends when that turn is over, unless the route came back to the preset by then. On a shared server the session
    /// alone leaves it.
    fn set_route_state(&self, thread: &ThreadId, route: Route) {
        let preset = route.get("provider").and_then(Value::as_str).and_then(|provider| self.agents.preset_of_route(provider));
        if let Some(running) = self.agents.running(thread) {
            if preset.is_some_and(|preset| preset.id == running.preset.id) {
                running.keep_after_turn();
            } else if !running.end_after_turn() {
                self.agents.end_process(thread);
            }
        }
        self.inner.set_route_state(thread, route);
    }

    fn generation(&self, thread: &ThreadId) -> u64 {
        self.inner.generation(thread)
    }

    async fn refresh_route_effort(
        &self,
        thread: &ThreadId,
        meta: Option<Value>,
        guard_supersede: bool,
        lease: Option<u64>,
    ) -> Result<Option<Route>, PortError> {
        self.inner.refresh_route_effort(thread, meta, guard_supersede, lease).await
    }

    fn refresh_statusline_usage(&self, thread: &ThreadId, route: &Route) {
        if !self.on_agent(route) {
            self.inner.refresh_statusline_usage(thread, route);
        }
    }

    fn boot(&self, thread: &ThreadId, request: &Route) {
        self.inner.boot(thread, request);
    }
}

/// `model/list` with the agents' entries after the catalog's rows.
pub struct AgentModelList {
    pub inner: Arc<dyn DomainService>,
    pub agents: Arc<Agents>,
    /// The saved `modelSettings` (`"<provider>/<model>"` → the model's favourite and hidden marks).
    pub settings: Arc<dyn Fn() -> Map<String, Value> + Send + Sync>,
}

impl AgentModelList {
    /// The agents' rows with the marks the user saved for them, under the keys a provider's row carries them.
    fn rows(&self) -> Vec<Value> {
        let settings = (self.settings)();
        let mut rows = self.agents.picker_rows();
        apply_model_settings(&mut rows, &settings, &self.agents, true);
        rows
    }
}

#[async_trait]
impl DomainService for AgentModelList {
    fn methods(&self) -> &'static [&'static str] {
        self.inner.methods()
    }

    async fn call(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        let reply = self.inner.call(req).await?;
        let rows = self.rows();
        Ok(match reply {
            Reply::Value(Value::Array(mut models)) => {
                models.extend(rows);
                Reply::Value(Value::Array(models))
            }
            Reply::Value(Value::Object(mut read)) => {
                if let Some(Value::Array(models)) = read.get_mut("models") {
                    models.extend(rows);
                }
                Reply::Value(Value::Object(read))
            }
            other => other,
        })
    }

    fn notify(&self, method: Method, params: Value, from: ConnectionId) -> Admit {
        self.inner.notify(method, params, from)
    }
}

/// [`ModelCatalog`] with the ACP agents' rows alongside the provider catalog's.
pub struct AgentModelCatalog {
    pub inner: Arc<dyn ModelCatalog>,
    pub agents: Arc<Agents>,
    /// The saved `modelSettings` (`"<provider>/<model>"` → the model's favourite, hidden and effort marks).
    pub settings: Arc<dyn Fn() -> Map<String, Value> + Send + Sync>,
}

impl AgentModelCatalog {
    fn matching_presets(&self, provider: &str) -> impl Iterator<Item = &AgentPreset> {
        let wanted = norm_provider(provider);
        self.agents
            .presets()
            .iter()
            .filter(move |preset| !wanted.is_empty() && (norm_provider(&preset.provider) == wanted || norm_provider(&preset.id) == wanted))
    }

    fn rows(&self, catalog_complete: bool) -> Vec<ModelRow> {
        let settings = (self.settings)();
        let mut rows = self.agents.ready_picker_rows();
        apply_model_settings(&mut rows, &settings, &self.agents, true);
        let text = |row: &Value, key: &str| row.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        rows.into_iter()
            .map(|row| ModelRow { provider: text(&row, "provider"), id: text(&row, "id"), display: text(&row, "display"), catalog_complete, row })
            .collect()
    }
}

#[async_trait]
impl ModelCatalog for AgentModelCatalog {
    async fn list(&self, options: ListOptions) -> Result<Vec<ModelRow>, String> {
        if !options.quick
            && self.agents.enabled()
            && let Some(provider) = options.provider.as_deref().map(str::trim).filter(|p| !p.is_empty())
        {
            for preset in self.matching_presets(provider) {
                let _ = self.agents.ensure_checked(preset).await;
            }
        }
        let mut rows = self.inner.list(options.clone()).await?;
        let catalog_complete = options.quick && !options.force && rows.iter().all(|row| row.catalog_complete);
        rows.extend(self.rows(catalog_complete));
        Ok(rows)
    }

    async fn agent_provider(&self, agent: &str) -> Option<String> {
        self.inner.agent_provider(agent).await
    }

    async fn provider_state(&self, provider: &str) -> Option<String> {
        if let Some(preset) = self.matching_presets(provider).next() {
            return self.agents.selectable(preset).err().map(|refusal| refusal.message(preset));
        }
        self.inner.provider_state(inner_provider(provider)).await
    }
}

/// `account/listWebSearchModels` with the ready web-search-capable agents' entries after the catalog's rows.
pub struct AgentWebSearchModels {
    pub inner: Arc<dyn WebSearchModels>,
    pub agents: Arc<Agents>,
    /// The saved `modelSettings` (`"<provider>/<model>"` → the model's favourite, hidden and effort marks).
    pub settings: Arc<dyn Fn() -> Map<String, Value> + Send + Sync>,
}

impl AgentWebSearchModels {
    fn rows(&self) -> Vec<Value> {
        let settings = (self.settings)();
        let mut rows: Vec<Value> = self
            .agents
            .picker_rows()
            .into_iter()
            .filter_map(|mut row| {
                let provider = row.get("provider").and_then(Value::as_str)?;
                let id = row.get("id").and_then(Value::as_str)?;
                let preset = self.agents.preset_of_route(provider)?;
                if !web_search_capable(&self.agents, preset, id) {
                    return None;
                }
                if let Some(obj) = row.as_object_mut() {
                    obj.insert("supportsWebSearch".to_owned(), Value::Bool(true));
                    obj.insert("webSearchCapable".to_owned(), Value::Bool(true));
                    obj.insert("webSearchToolType".to_owned(), Value::String("web_search".to_owned()));
                    obj.insert("mode".to_owned(), Value::String("chat".to_owned()));
                }
                Some(row)
            })
            .collect();
        apply_model_settings(&mut rows, &settings, &self.agents, false);
        rows
    }
}

#[async_trait]
impl WebSearchModels for AgentWebSearchModels {
    async fn list(&self, thread: Option<&ThreadId>, force: bool) -> Result<Value, Failure> {
        let mut value = self.inner.list(thread, force).await?;
        let rows = self.rows();
        if let Value::Array(models) = &mut value {
            models.retain(|row| row.get("provider").and_then(Value::as_str).is_none_or(|provider| self.agents.preset_of_route(provider).is_none()));
            models.extend(rows);
        }
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, Ordering};

    use mixdog_core_api::domain::common::AbsPath;
    use serde_json::json;

    use super::*;
    use crate::agents::{AgentsParts, Readiness, Refusals, Windows, lock};
    use crate::files::TextFiles;
    use crate::preset::{AgentPreset, test_presets};
    use crate::session::{AgentModel, Models, Program};
    use crate::upkeep::Slot;

    #[derive(Default)]
    struct NoRefusals;

    #[async_trait]
    impl Refusals for NoRefusals {
        async fn read(&self) -> HashMap<String, String> {
            HashMap::new()
        }
        async fn keep(&self, _: HashMap<String, String>) {}
        async fn read_windows(&self) -> Windows {
            Windows::new()
        }
        async fn keep_windows(&self, _: Windows) {}
    }

    struct NoFiles;

    #[async_trait]
    impl TextFiles for NoFiles {
        async fn read(&self, _: AbsPath) -> Result<String, String> {
            Err("unused".into())
        }
        async fn resolved(&self, path: AbsPath) -> Result<AbsPath, String> {
            Ok(path)
        }
        async fn create(&self, _: AbsPath, _: String) -> Result<(), String> {
            Ok(())
        }
    }

    fn build_agents(presets: Vec<AgentPreset>, enabled: Arc<AtomicBool>) -> (tempfile::TempDir, Arc<Agents>) {
        let dir = tempfile::tempdir().unwrap();
        let processes = Arc::new(mixdog_spawn::LocalProcessManager::new(mixdog_rt::testing::tokens().spawn_io, mixdog_spawn::ProcessConfig::default()));
        let agents = Agents::new(AgentsParts {
            refusals: Arc::new(NoRefusals),
            presets,
            processes,
            files: Arc::new(NoFiles),
            fit: crate::mcp::in_process_fit(),
            enabled: {
                let enabled = enabled.clone();
                Arc::new(move || enabled.load(Ordering::SeqCst))
            },
            changed: Arc::new(|| {}),
            probe_cwd: dir.path().to_path_buf(),
            definitions: dir.path().join("defs"),
            data_dir: dir.path().join("data"),
            temp_dir: dir.path().join("tmp"),
            env: Arc::new(|_| None),
            mcp_bridge: None,
            registry: None,
        });
        (dir, agents)
    }

    fn seed_slot(agents: &Agents, preset_id: &str, readiness: Readiness) {
        let mut slots = lock(&agents.slots);
        let mut slot = Slot::default();
        slot.readiness = Some(readiness);
        slot.program = Some(Program::at("stub"));
        slots.insert(preset_id.to_owned(), slot);
    }

    fn models(list: &[(&str, &str)]) -> Models {
        Models {
            available: list.iter().map(|(id, name)| AgentModel { id: (*id).to_owned(), name: (*name).to_owned() }).collect(),
            current: list.first().map(|(id, _)| (*id).to_owned()),
            config_option: None,
        }
    }

    struct EmptyCatalog;

    #[async_trait]
    impl ModelCatalog for EmptyCatalog {
        async fn list(&self, _: ListOptions) -> Result<Vec<ModelRow>, String> {
            Ok(Vec::new())
        }
    }

    #[tokio::test]
    async fn agent_model_catalog_resolves_signed_in_acp_models_by_id_display_and_words() {
        use mixdog_agent::agent_tool::model_select::resolve_requested_model;

        let enabled = Arc::new(AtomicBool::new(true));
        let (_dir, agents) = build_agents(test_presets(), enabled);
        seed_slot(
            &agents,
            "antigravity",
            Readiness::Ready {
                version: "1.5.2".into(),
                models: models(&[
                    ("gemini-4-neon-low", "Gemini 4 Neon (Low)"),
                    ("gemini-4-neon-medium", "Gemini 4 Neon (Medium)"),
                    ("gemini-4-neon-high", "Gemini 4 Neon (High)"),
                    ("gemini-4-neon-xhigh", "Gemini 4 Neon (XHigh)"),
                    ("gemini-3-flash", "Gemini 3 Flash"),
                    ("gemini-pro-orchestrator", "Orchestrator"),
                ]),
            },
        );
        seed_slot(
            &agents,
            "antigravity-cli",
            Readiness::Ready {
                version: "1.5.16".into(),
                models: models(&[
                    ("claude-opus-5-5-low", "Claude Opus 5.5 (Low)"),
                    ("claude-opus-5-5-high", "Claude Opus 5.5 (High)"),
                    ("gpt-oss-120b-medium", "GPT-OSS 120B (Medium)"),
                ]),
            },
        );
        let saved = json!({
            "acp-antigravity/gemini-4-neon": { "effort": "xhigh" }
        });
        let catalog = AgentModelCatalog { inner: Arc::new(EmptyCatalog), agents, settings: Arc::new(move || saved.as_object().cloned().unwrap_or_default()) };

        for query in ["gemini-4-neon", "Antigravity · Gemini 4 Neon", "Gemini 4 Neon", "4 neon"] {
            let (routed, note) = resolve_requested_model(&json!({ "provider": "acp-antigravity", "model": query }), Some(&catalog)).await.expect(query);
            assert_eq!(routed["provider"], "acp-antigravity", "{query}");
            assert_eq!(routed["model"], "gemini-4-neon", "{query}");
            assert_eq!(routed["modelDefaults"]["effort"], "xhigh", "{query}");
            assert_eq!(routed["modelDefaults"]["fast"], false, "{query}");
            assert_eq!(routed["modelDefaults"]["efforts"], json!(["low", "medium", "high", "xhigh"]), "{query}");
            assert_eq!(note, "runs on acp-antigravity/gemini-4-neon", "{query}");
        }

        // Exact preset id also resolves to its preset without matching siblings.
        let (by_preset, note) = resolve_requested_model(&json!({ "provider": "antigravity", "model": "gemini-4-neon" }), Some(&catalog)).await.unwrap();
        assert_eq!((by_preset["provider"].as_str(), by_preset["model"].as_str()), (Some("acp-antigravity"), Some("gemini-4-neon")));
        assert_eq!(note, "runs on acp-antigravity/gemini-4-neon");

        for query in ["claude-opus-5-5", "Antigravity · Claude Opus 5.5", "opus 5.5"] {
            let (routed, note) = resolve_requested_model(&json!({ "provider": "acp-antigravity-cli", "model": query }), Some(&catalog)).await.expect(query);
            assert_eq!(routed["provider"], "acp-antigravity-cli", "{query}");
            assert_eq!(routed["model"], "claude-opus-5-5", "{query}");
            assert_eq!(note, "runs on acp-antigravity-cli/claude-opus-5-5", "{query}");
        }

        let fast_err =
            resolve_requested_model(&json!({ "provider": "acp-antigravity", "model": "gemini-4-neon", "fast": true }), Some(&catalog)).await.unwrap_err();
        assert!(fast_err.contains("does not support fast"), "{fast_err}");
    }

    struct ConfiguredFallbackFacts {
        fallback: DefaultSearchFallback,
    }

    #[async_trait]
    impl RouteFacts for ConfiguredFallbackFacts {
        fn is_known(&self, _: &str, _: &Map<String, Value>) -> bool {
            false
        }
        async fn ensure_ready(&self, _: &Map<String, Value>, provider: &str) -> Result<(), String> {
            Err(format!("unknown provider {provider}"))
        }
        fn model_meta(&self, _: &str, _: &str) -> Value {
            Value::Null
        }
        fn window_meta(&self, _: &str, _: &str, _: &Value) -> Option<Value> {
            None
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
        fn default_search_fallback(&self, _: &Map<String, Value>, _: &str, _: &str) -> DefaultSearchFallback {
            self.fallback.clone()
        }
    }

    struct FactsSearchHost {
        main: Value,
        stored: Value,
        facts: Arc<dyn RouteFacts>,
        ready_calls: std::sync::Mutex<Vec<String>>,
        fallback_calls: std::sync::atomic::AtomicUsize,
    }

    impl FactsSearchHost {
        fn new(main: Value, stored: Value, facts: Arc<dyn RouteFacts>) -> Arc<Self> {
            Arc::new(Self { main, stored, facts, ready_calls: std::sync::Mutex::new(Vec::new()), fallback_calls: std::sync::atomic::AtomicUsize::new(0) })
        }

        fn ready_calls(&self) -> Vec<String> {
            self.ready_calls.lock().unwrap().clone()
        }

        fn fallback_calls(&self) -> usize {
            self.fallback_calls.load(Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl mixdog_tools::web::SearchHost for FactsSearchHost {
        fn main_route(&self, _: &ThreadId) -> Value {
            self.main.clone()
        }
        fn stored_web_search_route(&self) -> Value {
            self.stored.clone()
        }
        async fn main_model_row(&self, provider: &str, model: &str) -> Result<Option<Value>, String> {
            if !is_web_search_capable_provider(provider) {
                return Ok(None);
            }
            self.ready_calls.lock().unwrap().push(provider.to_owned());
            self.facts.ensure_ready(&Map::new(), provider).await?;
            Ok(self.facts.catalog_knows(model, provider).then(|| self.facts.model_meta(provider, model)))
        }
        fn catalog_row(&self, _: &str, _: &str) -> Option<Value> {
            None
        }
        async fn provider(&self, _: &str) -> Result<Option<mixdog_tools::web::SearchProvider>, String> {
            Ok(Some(mixdog_tools::web::SearchProvider::Acp))
        }
        fn session_id(&self, thread: &ThreadId) -> Option<String> {
            Some(thread.as_str().to_owned())
        }
        fn default_search_fallback(&self, main_provider: &str, main_model: &str) -> DefaultSearchFallback {
            self.fallback_calls.fetch_add(1, Ordering::SeqCst);
            self.facts.default_search_fallback(&Map::new(), main_provider, main_model)
        }
    }

    #[tokio::test]
    async fn default_web_search_on_cli_preset_picks_quick_model_on_official_preset_and_never_other_providers() {
        use mixdog_tools::web::{ConfiguredSearchRoutes, SearchFamily, SearchRoutes};

        for catalog in [
            &[
                ("gemini-pro-orchestrator", "Orchestrator"),
                ("gemini-3-pro", "Gemini 3 Pro"),
                ("gemini-2.5-flash", "Gemini 2.5 Flash"),
                ("gemini-3-flash", "Gemini 3 Flash"),
            ][..],
            &[
                ("gemini-3-flash", "Gemini 3 Flash"),
                ("gemini-2.5-flash", "Gemini 2.5 Flash"),
                ("gemini-3-pro", "Gemini 3 Pro"),
                ("gemini-pro-orchestrator", "Orchestrator"),
            ][..],
        ] {
            let enabled = Arc::new(AtomicBool::new(true));
            let (_dir, agents) = build_agents(test_presets(), enabled);
            seed_slot(&agents, "antigravity", Readiness::Ready { version: "1.5.2".into(), models: models(catalog) });
            seed_slot(
                &agents,
                "antigravity-cli",
                Readiness::Ready { version: "1.5.16".into(), models: models(&[("claude-opus-4-6", "Claude Opus 4.6"), ("gpt-oss-120b", "GPT OSS 120B")]) },
            );

            let inner = Arc::new(ConfiguredFallbackFacts {
                fallback: DefaultSearchFallback { route: Some(DefaultSearchRoute { provider: "openai".into(), model: "gpt-5.2".into() }), reason: None },
            });
            let facts: Arc<dyn RouteFacts> = Arc::new(AgentRouteFacts { inner, agents });

            for model in ["claude-opus-4-6", "gpt-oss-120b"] {
                let host = FactsSearchHost::new(json!({ "provider": "acp-antigravity-cli", "model": model, "effort": "high" }), Value::Null, facts.clone());
                let routes = ConfiguredSearchRoutes::new(host.clone());
                let candidates = routes.candidates(&ThreadId::from("t-ready")).await.unwrap();
                let pairs: Vec<(&str, &str, SearchFamily)> = candidates.iter().map(|c| (c.provider.as_str(), c.model.as_str(), c.family)).collect();
                assert_eq!(
                    pairs,
                    [("acp-antigravity", "gemini-3-flash", SearchFamily::Acp)],
                    "{model}: must pick quick same-product Gemini model only and never another provider"
                );
                assert_eq!(candidates[0].effort, None, "Main model effort must not leak onto fallback route");
                assert_eq!(host.ready_calls(), vec!["acp-antigravity-cli".to_owned()]);
            }
        }
    }

    #[test]
    fn agent_answer_preserves_full_acp_usage_fields() {
        use crate::runs::Answered;
        use crate::session::ContextUse;
        use crate::surface::TurnUsage;
        use mixdog_core_api::domain::provider::UsdTicks;

        let exclusive = agent_answer(Answered {
            text: "summary".into(),
            stop_reason: Some("end_turn".into()),
            usage: Some(TurnUsage {
                input_tokens: 550,
                output_tokens: 200,
                cached_read_tokens: 300,
                cached_write_tokens: 150,
                thought_tokens: Some(40),
                total_tokens: Some(1240),
                context: Some(ContextUse { used: 1200, size: 100_000 }),
                cost: UsdTicks::from_usd(0.025),
                ..TurnUsage::default()
            }),
        });
        assert!(exclusive.input_excludes_cache);
        let usage = exclusive.usage.expect("usage preserved");
        assert_eq!(usage.input_tokens, 550);
        assert_eq!(usage.output_tokens, 200);
        assert_eq!(usage.cache_read_tokens, 300);
        assert_eq!(usage.cache_write_tokens, 150);
        assert_eq!(usage.reasoning_tokens, Some(40));
        assert_eq!(usage.cost, UsdTicks::from_usd(0.025));
        assert_eq!(usage.raw, Some(json!({ "input_tokens_scope": "turn", "context_tokens": 1200 })));

        let inclusive = agent_answer(Answered {
            text: "summary".into(),
            stop_reason: Some("end_turn".into()),
            usage: Some(TurnUsage {
                input_tokens: 1000,
                output_tokens: 200,
                cached_read_tokens: 300,
                cached_write_tokens: 150,
                total_tokens: Some(1200),
                ..TurnUsage::default()
            }),
        });
        assert!(!inclusive.input_excludes_cache);
        let usage = inclusive.usage.expect("usage preserved");
        assert_eq!(usage.cache_write_tokens, 150);
    }
}
