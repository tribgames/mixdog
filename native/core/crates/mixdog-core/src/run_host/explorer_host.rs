//! The real [`ExplorerHost`]: the route the `explore` tool runs on and the read-only filesystem
//! tools, as Node's `runtime/explore/tool.mjs` takes them.
//!
//! - route: `resolveMaintenanceRoute({ agent: 'explore-agent', config, includeDefault: false })`,
//!   i.e. the saved `agents.explore` route (never Main's), none while Explore is switched off;
//!   then `initProviders(config.providers)` and `getProvider(route.provider)`. Explore runs its tools in
//!   Mixdog's loop, so a route an agent serves is refused (its settings refuse to save one).
//! - tools: `readOnlyFilesystemTools()`, one list for the process (identical schema bytes for
//!   every explorer).

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::PoisonError;

use async_trait::async_trait;
use mixdog_agent::effort::EffortWiring;
use mixdog_agent::env::RouteFallback;
use mixdog_agent::env::RouteSwitchRequest;
use mixdog_agent::explorer::ExplorerHost;
use mixdog_agent::explorer::ExplorerRoute;
use mixdog_agent::explorer::explorer_model_parameters;
use mixdog_agent::text_only::TextOnlyInput;
use mixdog_agent::tools::ToolSet;
use mixdog_ai::service::admin_route::{ensure_provider_enabled, normalize_workflow_route, provider_switched_off};
use mixdog_ai::service::error_text::{ErrorView, PresentOptions, present_error_text};
use mixdog_ai::service::routes::execution_fallbacks;
use mixdog_core_api::domain::provider::{ProviderAdapter, ProviderError, RequestOptions};
use mixdog_core_api::domain::tool::Tool;
use mixdog_core_config::config::agent_disabled;
use mixdog_core_ports::ports::domain_sessions::Obj;
use mixdog_core_ports::ports::route_facts::{RouteFacts, RouteSender};
use mixdog_core_run::run_host::hop_host::{ConfigSnapshot, RegisteredEligibility, RouteEligibilitySource};
use mixdog_core_run::run_host::route_chain::{BotRoutes, RouteReadUnavailable};
use mixdog_core_run::run_host::route_fallback::{HopHost, HopWrite, RouteEligibility, RouteHop, Runner};
use mixdog_tools::policy::surface::SessionClass;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::run_host::session_tools::readonly_filesystem_tools;
use crate::run_host::summary_host::trimmed;

/// The settings agent the hidden `explore-agent` runs on (`ROLE_BY_MAINT_KEY.explore`).
const EXPLORE_ROLE: &str = "explore";
/// The session class whose `harness.json` tool list the explorer follows: a sub-agent that writes no files.
pub(crate) const EXPLORER_CLASS: SessionClass = SessionClass::ReadOnlyAgent;

/// What the tool answers when no route is saved.
pub const NO_MODEL: &str = "Explore has no model; pick one under Workflows → Built-in agents → Explore";

/// `normalizeMaintenanceCandidate` of a complete object route.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Candidate {
    pub provider: String,
    pub model: String,
    pub effort: Option<String>,
    pub fast: bool,
    pub model_parameters: Option<Value>,
    pub account: Option<String>,
    pub fallbacks: Vec<Value>,
}

#[derive(PartialEq, Debug)]
pub(crate) enum Chosen {
    NoModel,
    Route(Candidate),
    /// Node returns an array route as it is; it has no `provider`, so no provider is ready.
    Array,
}

/// `resolveMaintenanceRoute` for `explore-agent` over an agent config.
pub(crate) fn choose(config: &Map<String, Value>) -> Chosen {
    if agent_disabled(config, EXPLORE_ROLE) {
        return Chosen::NoModel;
    }
    match config.get("agents").and_then(|agents| agents.get(EXPLORE_ROLE)) {
        Some(Value::Object(route)) => {
            let (provider, model) = (trimmed(route.get("provider")), trimmed(route.get("model")));
            if provider.is_empty() || model.is_empty() {
                return Chosen::NoModel;
            }
            let effort = trimmed(route.get("effort"));
            let fallbacks = normalize_workflow_route(&Value::Object(route.clone()), &json!({}), false)
                .ok()
                .flatten()
                .and_then(|normalized| execution_fallbacks(&normalized).ok())
                .unwrap_or_default();
            Chosen::Route(Candidate {
                provider,
                model,
                effort: (!effort.is_empty()).then_some(effort),
                fast: route.get("fast") == Some(&Value::Bool(true)),
                model_parameters: route.get("modelParameters").filter(|p| p.is_object()).cloned(),
                account: mixdog_ai::service::admin_route::route_account(&Value::Object(route.clone())),
                fallbacks,
            })
        }
        Some(Value::Array(_)) => Chosen::Array,
        // No route, or a value that is no route (a preset name): the tool has no model.
        _ => Chosen::NoModel,
    }
}

#[derive(Clone)]
struct ExplorerPromptSources {
    plugin_root: std::path::PathBuf,
    data_dir: std::path::PathBuf,
    io: mixdog_rt::InteractiveIo,
    harness: Arc<crate::run_host::workflow_surface::HarnessMetaCache>,
}

pub struct ConfigExplorerHost {
    config: ConfigSnapshot,
    facts: Arc<dyn RouteFacts>,
    /// Bound once the pool exists: the pool holds the `explore` tool, which holds this host.
    tools: OnceLock<ToolSet>,
    bound_tools: OnceLock<Vec<Arc<dyn Tool>>>,
    prompt_sources: Option<ExplorerPromptSources>,
}

impl ConfigExplorerHost {
    pub fn new(config: ConfigSnapshot, facts: Arc<dyn RouteFacts>) -> Self {
        Self { config, facts, tools: OnceLock::new(), bound_tools: OnceLock::new(), prompt_sources: None }
    }

    /// Configures `EXPLORER.md` overlay resolution (`data_dir/rules/agent/EXPLORER.md` over shipped)
    /// and the in-memory `harness.json` cache refreshed on `io`.
    pub fn with_prompt_sources(mut self, plugin_root: std::path::PathBuf, data_dir: std::path::PathBuf, io: mixdog_rt::InteractiveIo) -> Self {
        let harness = Arc::new(crate::run_host::workflow_surface::HarnessMetaCache::new(io, data_dir.clone()));
        self.prompt_sources = Some(ExplorerPromptSources { plugin_root, data_dir, io, harness });
        self
    }

    /// Refreshes the cached `harness.json` snapshot on the interactive-io lane.
    pub async fn refresh_harness(&self) {
        if let Some(sources) = self.prompt_sources.as_ref() {
            let _ = sources.harness.refresh().await;
        }
    }
    /// Takes the read-only filesystem tools out of `pool`, the registry the session tool sets
    /// are built from (`tools(Services)`). Once, before the first query.
    pub fn bind(&self, pool: &[Arc<dyn Tool>]) {
        let readonly = readonly_filesystem_tools(pool);
        assert!(self.bound_tools.set(readonly.clone()).is_ok(), "the explorer's tools are bound once");
        let _ = self.tools.set(ToolSet::new(readonly));
    }

    async fn resolve_provider(&self, config: &Obj, provider: &str, model: &str) -> Result<Arc<dyn ProviderAdapter>, String> {
        match sender(&*self.facts, config, provider).await? {
            Some(RouteSender::Provider(adapter)) => Ok(adapter),
            Some(RouteSender::Agent(_)) => Err(on_agent(provider, model)),
            None => Err(not_ready(provider)),
        }
    }
}

async fn sender(facts: &dyn RouteFacts, config: &Obj, provider: &str) -> Result<Option<RouteSender>, String> {
    // A provider the user switched off is not there, though it may still be registered from before.
    if provider_switched_off(config, provider) {
        return Ok(None);
    }
    // As a turn's hop does: a key-only provider has no enabled entry in the stored map.
    let providers = ensure_provider_enabled(config, provider);
    facts.sender(Some(&providers), provider).await
}

fn not_ready(provider: &str) -> String {
    format!("provider \"{provider}\" is not ready")
}

/// A route an agent serves runs the agent's own loop, which sends no request of Mixdog's: Explore's tools cannot run there.
fn on_agent(provider: &str, model: &str) -> String {
    format!("Explore cannot run on {provider}/{model}: an agent's route runs the agent's own loop, not Explore's tools. {NO_MODEL}")
}

struct ExploreNoBots;

#[async_trait]
impl BotRoutes for ExploreNoBots {
    async fn bot_route(&self, _: &str) -> Result<Option<Option<Value>>, RouteReadUnavailable> {
        Ok(None)
    }

    async fn stored_bot_route(&self, _: &str) -> Result<Option<Value>, RouteReadUnavailable> {
        Ok(None)
    }
}

/// In-memory session state for one explorer run so it reuses [`RouteHop`] directly without a persisted session.
struct ExploreHopHost {
    config: ConfigSnapshot,
    facts: Arc<dyn RouteFacts>,
    eligibility: RegisteredEligibility,
    session: Mutex<Value>,
    bots: ExploreNoBots,
}

impl ExploreHopHost {
    fn new(config: ConfigSnapshot, facts: Arc<dyn RouteFacts>, route: &Candidate) -> Self {
        let mut session = Map::new();
        session.insert("owner".into(), Value::String("agent".to_owned()));
        session.insert("agent".into(), Value::String(EXPLORE_ROLE.to_owned()));
        session.insert("provider".into(), Value::String(route.provider.clone()));
        session.insert("model".into(), Value::String(route.model.clone()));
        if let Some(effort) = &route.effort {
            session.insert("effort".into(), Value::String(effort.clone()));
        }
        session.insert("fast".into(), Value::Bool(route.fast));
        if let Some(params) = &route.model_parameters {
            session.insert("modelParameters".into(), params.clone());
        }
        if let Some(account) = &route.account {
            session.insert("account".into(), Value::String(account.clone()));
        }
        session.insert("routeFallbacks".into(), Value::Array(route.fallbacks.clone()));
        Self { config, eligibility: RegisteredEligibility(facts.clone()), facts, session: Mutex::new(Value::Object(session)), bots: ExploreNoBots }
    }
}

#[async_trait]
impl HopHost for ExploreHopHost {
    async fn route_eligibility(&self, route: &Value) -> RouteEligibility {
        let provider = trimmed(route.get("provider"));
        let model = trimmed(route.get("model"));
        if provider.is_empty() || model.is_empty() {
            return RouteEligibility::Unknown;
        }
        self.eligibility.eligibility(&provider, &model, route.get("account").and_then(Value::as_str)).await
    }

    fn session(&self) -> Option<Value> {
        Some(self.session.lock().unwrap_or_else(PoisonError::into_inner).clone())
    }

    fn config(&self) -> Obj {
        (self.config)()
    }

    fn bots(&self) -> &dyn BotRoutes {
        &self.bots
    }

    fn model_label(&self, _provider: &str, model: &str) -> String {
        model.to_owned()
    }

    fn error_text(&self, error: &ProviderError) -> String {
        present_error_text(&ErrorView::from(error), &PresentOptions::default())
    }

    async fn runner(&self, provider: &str) -> Result<Option<Runner>, String> {
        Ok(sender(&*self.facts, &(self.config)(), provider).await?.map(|sender| match sender {
            RouteSender::Provider(adapter) => Runner::Loop(adapter),
            RouteSender::Agent(_) => Runner::Agent,
        }))
    }

    async fn agent_ready(&self, provider: &str, model: &str) -> Result<(), String> {
        Err(on_agent(provider, model))
    }

    async fn unavailable_cause(&self, provider: &str) -> (Option<String>, bool) {
        (None, provider_switched_off(&(self.config)(), provider))
    }

    fn raw_context_window(&self, _provider: &str, _model: &str, _route: &Value) -> Option<u64> {
        None
    }

    async fn apply_hop(&self, route: Obj, write: HopWrite) -> Result<Option<Value>, String> {
        let mut session = self.session.lock().unwrap_or_else(PoisonError::into_inner);
        let map = session.as_object_mut().expect("explorer synthetic session is an object");
        for (key, value) in route {
            map.insert(key, value);
        }
        map.insert("routeFallbacks".into(), Value::Array(write.chain));
        if let Some(primary) = write.primary {
            map.insert("routeFallbackPrimary".into(), primary);
        }
        map.insert("routeFallbackIndex".into(), json!(write.index));
        map.insert("routeFallbackFailures".into(), Value::Array(write.failures));
        Ok(Some(session.clone()))
    }

    fn wiring(&self, _updated: &Value, _provider: &Arc<dyn ProviderAdapter>) -> (Option<EffortWiring>, Option<TextOnlyInput>) {
        (None, None)
    }
}

fn resolve_explorer_effort(
    facts: &dyn RouteFacts,
    provider: &str,
    model: &str,
    explicit: Option<&str>,
    fast: bool,
    model_parameters: Option<&Value>,
) -> Option<String> {
    let meta = (!provider.is_empty() && !model.is_empty()).then(|| facts.effort_meta(provider, model).unwrap_or_else(|| facts.model_meta(provider, model)));
    let provider_effort = (!provider.is_empty()).then(|| facts.provider_effort(provider)).flatten();
    let rejected = (!provider.is_empty() && !model.is_empty()).then(|| facts.effort_rejection(provider, model)).flatten();
    mixdog_ai::effort::resolve_route_effort(&mixdog_ai::effort::EffortResolveInput {
        provider,
        model,
        route_effort: explicit,
        provider_effort: provider_effort.as_deref(),
        model_meta: meta.as_ref(),
        rejected: rejected.as_ref(),
        fast,
        model_parameters,
        ..mixdog_ai::effort::EffortResolveInput::default()
    })
}

fn request_for_explorer_route(facts: &dyn RouteFacts, fields: &Obj) -> RouteSwitchRequest {
    let provider = trimmed(fields.get("provider"));
    let model = trimmed(fields.get("model"));
    let explicit = trimmed(fields.get("effort"));
    let fast = fields.get("fast") == Some(&Value::Bool(true));
    let raw_params = fields.get("modelParameters").filter(|p| p.is_object()).cloned();
    let effort = resolve_explorer_effort(facts, &provider, &model, (!explicit.is_empty()).then_some(explicit.as_str()), fast, raw_params.as_ref());
    RouteSwitchRequest {
        options: RequestOptions { effort, fast, model_parameters: explorer_model_parameters(&provider, raw_params), ..Default::default() },
        header: fields.clone(),
        ..Default::default()
    }
}

#[async_trait]
impl ExplorerHost for ConfigExplorerHost {
    async fn system_prompt_template(&self) -> Option<String> {
        let sources = self.prompt_sources.as_ref()?.clone();
        let (plugin_root, data_dir) = (sources.plugin_root, sources.data_dir);
        let seq = sources.harness.begin_refresh();
        let (text, meta) = mixdog_core_base::support::on_lane(sources.io, &mixdog_rt::CancellationToken::new(), move |_| {
            let files = mixdog_core_prompt::prompt::source_files::LiveFiles;
            let text = crate::run_host::rules::build_explorer_prompt_template(&files, &plugin_root, Some(&data_dir));
            let meta = crate::run_host::rules::read_harness_meta_files(&files, &data_dir);
            (text, meta)
        })
        .await
        .ok()?;
        sources.harness.store(seq, meta);
        (!text.is_empty()).then_some(text)
    }
    async fn route(&self) -> Result<ExplorerRoute, String> {
        let config = (self.config)();
        let chosen = match choose(&config) {
            Chosen::NoModel => return Err(NO_MODEL.to_owned()),
            chosen => chosen,
        };
        let Chosen::Route(route) = chosen else {
            self.facts.sender(Some(&Map::new()), "undefined").await?;
            return Err(not_ready("undefined"));
        };
        let resolved_effort = |provider: &str, model: &str, explicit: Option<String>, fast: bool, params: Option<&Value>| -> Option<String> {
            resolve_explorer_effort(&*self.facts, provider, model, explicit.as_deref(), fast, params)
        };
        let hop = (!route.fallbacks.is_empty()).then(|| {
            let hop_host = Arc::new(ExploreHopHost::new(self.config.clone(), self.facts.clone(), &route));
            let hop_facts = self.facts.clone();
            let hop = Arc::new(RouteHop::new(hop_host.clone()).with_request_for_route(move |fields| request_for_explorer_route(&*hop_facts, fields)));
            (hop_host, hop)
        });
        match self.resolve_provider(&config, &route.provider, &route.model).await {
            Ok(provider) => {
                let effort = resolved_effort(&route.provider, &route.model, route.effort, route.fast, route.model_parameters.as_ref());
                Ok(ExplorerRoute {
                    model: route.model,
                    provider,
                    effort,
                    fast: route.fast,
                    model_parameters: route.model_parameters,
                    account_pin: route.account,
                    // The caller's thread: the explorer takes it from the call.
                    owner_session_id: None,
                    fallback: hop.map(|(_, hop)| hop as Arc<dyn RouteFallback>),
                })
            }
            Err(primary_err) => {
                let Some((hop_host, hop)) = hop else { return Err(primary_err) };
                let Some(provider) = hop.unavailable(&primary_err).await? else { return Err(primary_err) };
                let _ = hop.reconsider(None).await?;
                let landed = hop_host.session().unwrap_or_default();
                let landed_provider = trimmed(landed.get("provider"));
                let landed_model = trimmed(landed.get("model"));
                let effort = trimmed(landed.get("effort"));
                let landed_fast = landed.get("fast") == Some(&Value::Bool(true));
                let landed_params = landed.get("modelParameters").filter(|p| p.is_object()).cloned();
                let effort = resolved_effort(&landed_provider, &landed_model, (!effort.is_empty()).then_some(effort), landed_fast, landed_params.as_ref());
                Ok(ExplorerRoute {
                    model: landed_model,
                    provider,
                    effort,
                    fast: landed_fast,
                    model_parameters: landed_params,
                    account_pin: Some(trimmed(landed.get("account"))).filter(|account| !account.is_empty()),
                    owner_session_id: None,
                    fallback: Some(hop as Arc<dyn RouteFallback>),
                })
            }
        }
    }

    fn tools(&self) -> ToolSet {
        let default_set = self.tools.get().expect("the explorer's tools are bound before a query");
        let Some(sources) = self.prompt_sources.as_ref() else {
            return default_set.clone();
        };
        let meta = sources.harness.get();
        if meta.disabled_tools_for(EXPLORER_CLASS).is_empty() {
            return default_set.clone();
        }
        let bound = self.bound_tools.get().expect("the explorer's tools are bound before a query");
        ToolSet::new(bound.iter().filter(|tool| !meta.is_tool_disabled_for(EXPLORER_CLASS, &tool.spec().name)).cloned().collect())
    }
}

#[cfg(test)]
mod key_provider_tests {
    use mixdog_ai::registry::providers::{ProviderBuilder, ProviderRegistry};
    use mixdog_core_api::domain::mock::MockProvider;
    use mixdog_core_api::domain::provider::ProviderAdapter;
    use serde_json::json;

    use super::*;
    use crate::run_host::compaction_world::tests::facts_in;

    /// The host over `config`, its providers built by `registry`; the directory holds the facts' files.
    async fn host_over(config: Map<String, Value>, registry: Arc<ProviderRegistry>) -> (tempfile::TempDir, ConfigExplorerHost) {
        let dir = tempfile::tempdir().unwrap();
        let facts = facts_in(dir.path(), registry).await;
        (dir, ConfigExplorerHost::new(Arc::new(move || config.clone()), facts))
    }

    /// Builds a provider only from an entry the config enables, and only when its key is stored.
    struct StoredKey;

    #[async_trait]
    impl ProviderBuilder for StoredKey {
        async fn build(&self, name: &str, config: &Value) -> Result<Arc<dyn ProviderAdapter>, String> {
            if name != "openrouter" || config.get("enabled") != Some(&Value::Bool(true)) {
                return Err(format!("unknown enabled provider: {name}"));
            }
            Ok(Arc::new(MockProvider::new([])))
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

    #[tokio::test]
    async fn an_api_key_provider_with_no_enabled_entry_resolves_on_a_cold_registry() {
        let config = json!({ "enabledAgents": ["explore"], "agents": { "explore": { "provider": "openrouter", "model": "some/model" } }, "providers": {} });
        let config = config.as_object().expect("config").clone();
        let (_dir, host) = host_over(config, Arc::new(ProviderRegistry::new(Arc::new(StoredKey)))).await;
        let route = host.route().await.expect("the explorer's provider is initialised from the stored key");
        assert_eq!(route.model, "some/model");
    }

    /// Explore's saved route sends through the account it is pinned to.
    #[tokio::test]
    async fn explores_route_carries_its_account_pin_to_the_send() {
        let config = json!({
            "enabledAgents": ["explore"], "providers": {},
            "agents": { "explore": { "provider": "openrouter", "model": "some/model", "account": "key-b" } },
        });
        let config = config.as_object().expect("config").clone();
        let (_dir, host) = host_over(config, Arc::new(ProviderRegistry::new(Arc::new(StoredKey)))).await;
        assert_eq!(host.route().await.expect("a route").account_pin.as_deref(), Some("key-b"));
    }

    /// Explore runs its read-only tools in Mixdog's loop: a saved route an agent serves is refused, saying so, and
    /// no provider of that name is asked of the registry.
    #[tokio::test]
    async fn a_route_an_agent_serves_is_refused_without_asking_the_registry() {
        let config = json!({ "enabledAgents": ["explore"], "agents": { "explore": { "provider": "acp-agent", "model": "m" } }, "providers": {} });
        let config = config.as_object().expect("config").clone();
        let (_dir, host) = host_over(config, Arc::new(ProviderRegistry::new(Arc::new(StoredKey)))).await;
        assert_eq!(host.route().await.err(), Some(on_agent("acp-agent", "m")));
    }

    #[tokio::test]
    async fn an_explicitly_disabled_provider_stays_disabled_even_with_its_key_stored() {
        let config = json!({ "enabledAgents": ["explore"], "agents": { "explore": { "provider": "openrouter", "model": "some/model" } }, "providers": { "openrouter": { "enabled": false } } });
        let config = config.as_object().expect("config").clone();
        let (_dir, host) = host_over(config, Arc::new(ProviderRegistry::new(Arc::new(StoredKey)))).await;
        let error = host.route().await.err().expect("a provider the user switched off gives no route");
        assert_eq!(error, not_ready("openrouter"));
    }

    /// A provider registered while it was on and switched off since is not used: the registry still holds it, the route
    /// does not take it.
    #[tokio::test]
    async fn a_provider_switched_off_after_it_was_registered_gives_no_route() {
        let config = json!({ "enabledAgents": ["explore"], "agents": { "explore": { "provider": "openrouter", "model": "some/model" } }, "providers": {} });
        let config = Arc::new(std::sync::Mutex::new(config.as_object().expect("config").clone()));
        let registry = Arc::new(ProviderRegistry::new(Arc::new(StoredKey)));
        let dir = tempfile::tempdir().unwrap();
        let host = ConfigExplorerHost::new(
            Arc::new({
                let config = config.clone();
                move || config.lock().unwrap().clone()
            }),
            facts_in(dir.path(), registry.clone()).await,
        );
        host.route().await.expect("registered while on");
        config.lock().unwrap()["providers"] = json!({ "openrouter": { "enabled": false }, "anthropic": { "enabled": true } });
        assert!(registry.get("openrouter").await.is_some(), "still registered");
        assert_eq!(host.route().await.err(), Some(not_ready("openrouter")));
    }

    #[tokio::test]
    async fn primary_plan_limit_refusal_answers_from_configured_fallback() {
        use std::collections::VecDeque;
        use std::time::{Duration, Instant};

        use mixdog_agent::env::Clock;
        use mixdog_core_api::domain::common::AbsPath;
        use mixdog_core_api::domain::keepalive::KeepaliveSchedule;
        use mixdog_core_api::domain::mock::{MockCodec, MockFileService, MockProcessManager};
        use mixdog_core_api::domain::provider::{DeliveryState, ErrorKind, ModelRequest, ModelStream, StopReason, StreamEvent, WireCodec};
        use mixdog_core_api::domain::retry::RetryPolicy;
        use mixdog_core_api::domain::tool::ToolIo;
        use mixdog_protocol::{ProviderId, ThreadId, TurnId};
        use mixdog_tools::orch::explore::{ExploreRun, ExploreRunner};
        use tokio_util::sync::CancellationToken;

        use crate::run_host::explorer_env::ExplorerEnv;

        struct QuotaRefusingProvider {
            id: ProviderId,
            policy: RetryPolicy,
            keepalive: KeepaliveSchedule,
            codec: MockCodec,
        }

        #[async_trait]
        impl ProviderAdapter for QuotaRefusingProvider {
            fn release_send(&self, _: &str) {}
            fn id(&self) -> &ProviderId {
                &self.id
            }
            fn codec(&self) -> &dyn WireCodec {
                &self.codec
            }
            fn retry_policy(&self) -> &RetryPolicy {
                &self.policy
            }
            fn keepalive(&self) -> &KeepaliveSchedule {
                &self.keepalive
            }
            async fn attempt(&self, _: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
                let mut error = ProviderError::new(ErrorKind::QuotaExhausted, DeliveryState::NotSent);
                error.message = "The plan limit is reached and credit use is off".to_owned();
                error.status = Some(429);
                Err(error)
            }
        }

        struct ScriptStream(VecDeque<StreamEvent>);

        #[async_trait]
        impl ModelStream for ScriptStream {
            async fn next(&mut self) -> Option<Result<StreamEvent, ProviderError>> {
                self.0.pop_front().map(Ok)
            }
            fn delivery(&self) -> DeliveryState {
                DeliveryState::Accepted
            }
            fn on_wire_left(&mut self, _: Arc<dyn Fn() + Send + Sync>) {}
        }

        struct FallbackProvider {
            id: ProviderId,
            policy: RetryPolicy,
            keepalive: KeepaliveSchedule,
            codec: MockCodec,
            seen_models: Mutex<Vec<String>>,
            seen_params: Mutex<Vec<Option<Value>>>,
        }

        #[async_trait]
        impl ProviderAdapter for FallbackProvider {
            fn release_send(&self, _: &str) {}
            fn id(&self) -> &ProviderId {
                &self.id
            }
            fn codec(&self) -> &dyn WireCodec {
                &self.codec
            }
            fn retry_policy(&self) -> &RetryPolicy {
                &self.policy
            }
            fn keepalive(&self) -> &KeepaliveSchedule {
                &self.keepalive
            }
            async fn attempt(&self, request: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
                self.seen_models.lock().unwrap().push(request.model.clone());
                self.seen_params.lock().unwrap().push(request.options.model_parameters.clone());
                Ok(Box::new(ScriptStream(VecDeque::from([
                    StreamEvent::TextDelta("src/fallback.rs:7 ok".into()),
                    StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None },
                ]))))
            }
        }

        struct TwoRouteBuilder {
            fallback: Arc<FallbackProvider>,
        }

        #[async_trait]
        impl ProviderBuilder for TwoRouteBuilder {
            async fn build(&self, name: &str, config: &Value) -> Result<Arc<dyn ProviderAdapter>, String> {
                if config.get("enabled") != Some(&Value::Bool(true)) {
                    return Err(format!("unknown enabled provider: {name}"));
                }
                match name {
                    "anthropic-oauth" => Ok(Arc::new(QuotaRefusingProvider {
                        id: ProviderId::from("anthropic-oauth"),
                        policy: RetryPolicy::codex_default(),
                        keepalive: KeepaliveSchedule::SPEC,
                        codec: MockCodec,
                    })),
                    "openai-oauth" => Ok(self.fallback.clone()),
                    other => Err(format!("unexpected provider: {other}")),
                }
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

        struct FixedClock;
        impl Clock for FixedClock {
            fn now_ms(&self) -> i64 {
                1_000
            }
        }

        let fallback = Arc::new(FallbackProvider {
            id: ProviderId::from("openai-oauth"),
            policy: RetryPolicy::codex_default(),
            keepalive: KeepaliveSchedule::SPEC,
            codec: MockCodec,
            seen_models: Mutex::new(Vec::new()),
            seen_params: Mutex::new(Vec::new()),
        });
        let config = json!({
            "enabledAgents": ["explore"],
            "agents": {
                "explore": {
                    "provider": "anthropic-oauth",
                    "model": "claude-haiku-5-5",
                    "effort": "low",
                    "fast": false,
                    "modelParameters": {},
                    "fallbacks": [
                        {
                            "provider": "openai-oauth",
                            "model": "gpt-6.2-sol",
                            "effort": "low",
                            "fast": false,
                            "modelParameters": { "serviceTier": "priority" }
                        }
                    ]
                }
            },
            "providers": {}
        });
        let config = config.as_object().expect("config").clone();
        let (_dir, host) = host_over(config, Arc::new(ProviderRegistry::new(Arc::new(TwoRouteBuilder { fallback: fallback.clone() })))).await;
        host.bind(&[]);

        let tokens = mixdog_rt::testing::tokens();
        let env = ExplorerEnv {
            clock: Arc::new(FixedClock),
            cwd: AbsPath::new(std::env::temp_dir()).unwrap(),
            files: Arc::new(MockFileService::default()),
            processes: Arc::new(MockProcessManager::default()),
            io: ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
        };
        let explorer = env.explorer(Arc::new(host));
        let thread = ThreadId::from("sess-fb");
        let turn_id = TurnId::from("explore:call-fb:1");
        let cwd = AbsPath::new(std::env::temp_dir()).unwrap();
        let cancel = CancellationToken::new();
        let answer = explorer
            .explore(ExploreRun {
                query: "where?",
                thread: &thread,
                turn_id: &turn_id,
                cwd: &cwd,
                cancel: &cancel,
                deadline: Instant::now() + Duration::from_secs(60),
            })
            .await
            .expect("answer comes from fallback route");
        assert_eq!((answer.text.as_str(), answer.late), ("src/fallback.rs:7 ok", false));
        assert_eq!(*fallback.seen_models.lock().unwrap(), ["gpt-6.2-sol"]);
        assert_eq!(*fallback.seen_params.lock().unwrap(), [Some(json!({ "serviceTier": "priority" }))]);
    }

    #[tokio::test]
    #[allow(clippy::disallowed_methods, reason = "test setup writes temporary harness.json")]
    async fn explorer_tools_exclude_harness_disabled_tools() {
        struct StubTool(mixdog_core_api::domain::tool::ToolSpec);
        #[async_trait]
        impl Tool for StubTool {
            fn spec(&self) -> &mixdog_core_api::domain::tool::ToolSpec {
                &self.0
            }
            async fn call(&self, _: &mixdog_core_api::domain::tool::ToolContext, _: Value) -> mixdog_core_api::domain::tool::ToolOutcome {
                unreachable!("stub tool is not called")
            }
        }
        let mk = |name: &str| -> Arc<dyn Tool> {
            Arc::new(StubTool(mixdog_core_api::domain::tool::ToolSpec {
                name: name.into(),
                title: None,
                trigger: None,
                public: true,
                aliases: Vec::new(),
                description: String::new(),
                input_schema: json!({ "type": "object" }),
                annotations: mixdog_core_api::domain::tool::ToolAnnotations {
                    read_only_hint: Some(true),
                    ..mixdog_core_api::domain::tool::ToolAnnotations::default()
                },
                parallel_safe: true,
                exclusive_with: Vec::new(),
            }))
        };
        let (dir, host) = host_over(Map::new(), Arc::new(ProviderRegistry::new(Arc::new(StoredKey)))).await;
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let host = host.with_prompt_sources(dir.path().to_path_buf(), data.clone(), mixdog_rt::testing::tokens().interactive_io);
        host.bind(&[mk("read"), mk("grep"), mk("find")]);

        assert!(host.tools().get("read").is_some());
        assert!(host.tools().get("grep").is_some());
        assert!(host.tools().get("find").is_some());

        std::fs::write(data.join("harness.json"), r#"{"disabledTools":["grep","load_tool"]}"#).unwrap();
        // `tools()` reads only the in-memory cache without sync disk I/O until refreshed on the lane.
        assert!(host.tools().get("grep").is_some(), "unrefreshed cache must not read disk synchronously");
        host.system_prompt_template().await;
        let filtered = host.tools();
        assert!(filtered.get("read").is_some());
        assert!(filtered.get("grep").is_none(), "harness-disabled grep must be excluded from Explorer");
        assert!(filtered.get("find").is_some());

        // Changing `harness.json` on disk without refreshing leaves the cached `tools()` snapshot intact.
        std::fs::write(data.join("harness.json"), r#"{"disabledTools":["read"]}"#).unwrap();
        let still_cached = host.tools();
        assert!(still_cached.get("grep").is_none());
        assert!(still_cached.get("read").is_some());

        host.refresh_harness().await;
        let updated = host.tools();
        assert!(updated.get("read").is_none());
        assert!(updated.get("grep").is_some(), "re-enabled grep returns after async refresh");

        // The explorer follows the read-only agent class's own list once it has one.
        std::fs::write(data.join("harness.json"), r#"{"disabledTools":["read"],"classDisabledTools":{"readonlyAgent":["find"],"agent":["grep"]}}"#).unwrap();
        host.refresh_harness().await;
        let classed = host.tools();
        assert!(classed.get("read").is_some() && classed.get("grep").is_some());
        assert!(classed.get("find").is_none());

        std::fs::remove_file(data.join("harness.json")).unwrap();
        host.system_prompt_template().await;
        assert!(host.tools().get("read").is_some());
    }
}
