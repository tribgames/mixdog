//! Route, model facts and the injected runtime context of the OpenAI
//! Responses codecs. The codecs are pure: every value that comes from the
//! clock, the credential store or a random source is read through
//! [`WireContext`], and every model capability through [`ModelFactsSource`].

use std::sync::Arc;

use serde_json::Value;

/// The `providerReplay` owner shared by both OpenAI routes: one Responses
/// wire family, so a reasoning item produced on one route replays on the other.
pub const REPLAY_OWNER: &str = "openai-responses";

/// Which backend a codec talks to.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Route {
    /// Public API with an API key (`openai`).
    ApiKey,
    /// ChatGPT / Codex backend with a subscription token (`openai-oauth`).
    Codex,
}

impl Route {
    pub const fn http_url(self) -> &'static str {
        match self {
            Self::ApiKey => "https://api.openai.com/v1/responses",
            Self::Codex => "https://chatgpt.com/backend-api/codex/responses",
        }
    }

    pub const fn ws_url(self) -> &'static str {
        match self {
            Self::ApiKey => "wss://api.openai.com/v1/responses",
            Self::Codex => "wss://chatgpt.com/backend-api/codex/responses",
        }
    }

    /// The provider id of the route.
    pub const fn id(self) -> &'static str {
        match self {
            Self::ApiKey => "openai",
            Self::Codex => "openai-oauth",
        }
    }
}

/// How a model on the public API takes its prompt-cache lifetime.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum PromptCacheLifetime {
    /// The model takes no lifetime field.
    #[default]
    None,
    /// `prompt_cache_options: {ttl: "30m"}`.
    Options30m,
    /// `prompt_cache_retention: "24h"`.
    Retention24h,
}

/// What the catalog says about one model. `None` means the catalog is silent:
/// the public API then sends nothing optional for that capability, while the
/// Codex backend keeps its defaults.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct ModelFacts {
    pub reasoning: Option<bool>,
    /// The Codex route's, as [`Self::codex_fast_tier`]: whether the roster's row takes `reasoning.summary`.
    pub codex_reasoning_summaries: Option<bool>,
    pub verbosity: Option<bool>,
    pub native_tool_search: Option<bool>,
    /// The model takes top-level `instructions` after the input, where no later request reads them from the prompt cache.
    pub instructions_after_input: bool,
    /// The public API's fast tiers (`openAiDirectSupportsFast`, `openAiDirectSupportsUltrafast`).
    pub fast_tier: bool,
    pub ultrafast_tier: bool,
    /// The Codex route's: what the cached Codex catalog row offers (`codexModelSupportsServiceTier`,
    /// `model-service-tiers.mjs`), never the model id.
    pub codex_fast_tier: bool,
    pub codex_ultrafast_tier: bool,
    pub prompt_cache: PromptCacheLifetime,
    /// Codex route only: the catalog's `access_programs` value for the model.
    pub access_programs: Option<Value>,
    /// Public API only: the model is known to take persistent reasoning (its catalog row, or its documentation, names it).
    pub persistent_reasoning: bool,
    /// Public API only: the model's documentation names `reasoning.context: "all_turns"` and does not state it as the default.
    pub all_turns_reasoning: bool,
}

/// Whether `model` takes top-level `instructions` after the input ([`ModelFacts::instructions_after_input`]): GPT 6.2 and
/// later, a fine-tune (`ft:<base>:...`) by its base model.
pub fn instructions_after_input(model: &str) -> bool {
    let id = mixdog_js::js_trim(model);
    let base = id.strip_prefix("ft:").and_then(|rest| rest.split(':').next()).unwrap_or(id);
    crate::service::routes::gpt_version(base).is_some_and(|version| version >= (6, 2))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct CodexPersistent {
    pub budget_seconds: u32,
    pub refresh_interval_seconds: Option<u32>,
}

impl CodexPersistent {
    pub fn from_budget(value: &Value) -> Option<Self> {
        let budget: Self = serde_json::from_value(value.clone()).ok()?;
        (budget.budget_seconds > 0).then_some(budget)
    }

    pub(super) fn anchor(self, start: u64, now: u64) -> u64 {
        match self.refresh_interval_seconds {
            Some(interval) if interval > 0 && now.saturating_sub(start) >= u64::from(interval) * 1000 => now,
            _ => start,
        }
    }
}

impl Default for CodexPersistent {
    fn default() -> Self {
        // Previously cached subscription rows kept the level but not Astra's timing.
        Self { budget_seconds: 86_400, refresh_interval_seconds: Some(43_200) }
    }
}

pub trait ModelFactsSource: Send + Sync {
    fn facts(&self, model: &str) -> ModelFacts;

    fn codex_persistent(&self, _model: &str) -> Option<CodexPersistent> {
        None
    }

    /// Reads the model roster the facts come from again (`refreshCodexCatalog`), so the next `facts` call sees it. A
    /// source with nothing to refresh leaves it.
    fn refresh<'a>(&'a self) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
        Box::pin(async {})
    }
}

/// A catalog with no rows: every model is unknown.
pub struct NoFacts;

impl ModelFactsSource for NoFacts {
    fn facts(&self, _model: &str) -> ModelFacts {
        ModelFacts::default()
    }
}

/// Values the codec cannot derive from the request.
pub trait WireContext: Send + Sync {
    /// A fresh 32-hex `x-client-request-id`.
    fn request_id(&self) -> String;
    fn now_unix_ms(&self) -> u64;
    fn persistent_start(&self, request: &mixdog_core_api::domain::provider::ModelRequest, budget: CodexPersistent, now: u64) -> u64 {
        budget.anchor(request.options.thread.as_ref().and_then(|t| t.turn_started_at_ms).unwrap_or(now), now)
    }
    /// Whether `route` refused `reasoning.context` for `model`.
    fn reasoning_context_refused(&self, _route: Route, _model: &str) -> bool {
        false
    }
    /// The `x-codex-turn-state` token of the logical turn `turn_id` in
    /// `scope`, if an earlier response of this turn issued one.
    fn turn_state(&self, scope: &str, turn_id: &str) -> Option<String>;
    /// A process setting the wire depends on (Node's `process.env`); the process environment unless a test injects one.
    fn var(&self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }
    /// `envFlag(name, false)` (`shared/env.mjs`): only the documented on/off spellings count, anything else is off.
    fn flag(&self, name: &str) -> bool {
        self.var(name).is_some_and(|v| matches!(v.trim().to_lowercase().as_str(), "1" | "true" | "yes" | "on"))
    }
}

/// The client identity the Codex backend fingerprints.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CodexIdentity {
    pub installation_id: String,
    /// Both are read per request: the version is the live one (codexClientVersionSync).
    pub user_agent: crate::client_versions::Live,
    pub version: crate::client_versions::Live,
    pub beta_features: String,
}

pub const CODEX_ORIGINATOR: &str = "codex_cli_rs";
pub const CODEX_WS_BETA: &str = "responses_websockets=2026-02-06";
pub const CODEX_HTTP_BETA: &str = "responses=experimental";

/// The backend plus what only that backend needs.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Target {
    ApiKey,
    Codex(CodexIdentity),
}

#[derive(Clone)]
pub struct OpenAiConfig {
    pub target: Target,
    /// Response storage (`store`): the public API defaults to true, the
    /// Codex backend to false.
    pub store: bool,
    pub facts: Arc<dyn ModelFactsSource>,
    pub context: Arc<dyn WireContext>,
    pub(super) cache_lanes: super::cache_key::LaneConfig,
    /// Shared by the clones of one configuration, so by both transports of a route and by no other route.
    pub(super) summary_refusals: Arc<SummaryRefusals>,
}

/// What refused `reasoning.summary` on one route: the API gives summaries to verified organisations alone and refuses the
/// whole request of any other, which `effort` without a summary answers. Kept as long as the provider stays built.
#[derive(Default, Debug)]
pub(super) struct SummaryRefusals(std::sync::Mutex<Refused>);

#[derive(Default, Debug)]
struct Refused {
    organization: bool,
    models: std::collections::HashSet<String>,
}

impl SummaryRefusals {
    /// Whether `error` refuses the summary a request for `model` asked for, which is then not asked for again.
    pub(super) fn note(&self, error: &mixdog_core_api::domain::provider::ProviderError, param: Option<&str>, model: &str) -> bool {
        let unverified = error.message.contains("verified to generate reasoning summaries");
        if error.status.is_some_and(|status| status != 400) || !(unverified || param == Some("reasoning.summary")) {
            return false;
        }
        let mut refused = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        refused.organization |= unverified;
        refused.models.insert(model.to_owned());
        true
    }

    fn covers(&self, model: &str) -> bool {
        let refused = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        refused.organization || refused.models.contains(model)
    }
}

impl OpenAiConfig {
    pub fn api_key(store: bool, facts: Arc<dyn ModelFactsSource>, context: Arc<dyn WireContext>) -> Self {
        Self { target: Target::ApiKey, store, facts, context, cache_lanes: Default::default(), summary_refusals: Default::default() }
    }

    pub fn codex(store: bool, identity: CodexIdentity, facts: Arc<dyn ModelFactsSource>, context: Arc<dyn WireContext>) -> Self {
        Self { target: Target::Codex(identity), store, facts, context, cache_lanes: Default::default(), summary_refusals: Default::default() }
    }

    /// Keep only the provider's prompt-cache lane settings, not its credentials or other config.
    pub fn with_prompt_cache_lanes(mut self, config: &Value) -> Self {
        self.cache_lanes = super::cache_key::LaneConfig::from_provider(config);
        self
    }

    /// Whether a request for `model` asks for a reasoning summary, as far as the route's refusals go.
    pub(super) fn asks_summary(&self, model: &str) -> bool {
        !self.summary_refusals.covers(model)
    }

    /// Whether a request for `model` carries `reasoning.context: "all_turns"`: on the public API only.
    pub(super) fn asks_all_turns(&self, model: &str, facts: &ModelFacts) -> bool {
        let route = self.route();
        route == Route::ApiKey && facts.all_turns_reasoning && !self.context.reasoning_context_refused(route, model)
    }

    pub fn route(&self) -> Route {
        match self.target {
            Target::ApiKey => Route::ApiKey,
            Target::Codex(_) => Route::Codex,
        }
    }
}

/// Capabilities of one model on one route, resolved once per request.
#[derive(Clone, Debug)]
pub(super) struct Capabilities {
    pub reasoning: bool,
    pub reasoning_summaries: bool,
    pub verbosity: bool,
    pub native_tool_search: bool,
}

impl Capabilities {
    pub(super) fn resolve(route: Route, facts: &ModelFacts, asks_summary: bool) -> Self {
        let public = route == Route::ApiKey;
        let only_if_declared = |declared: Option<bool>| !public || declared == Some(true);
        Self {
            reasoning: !public || facts.reasoning == Some(true),
            reasoning_summaries: asks_summary && (public || facts.codex_reasoning_summaries.unwrap_or(true)),
            verbosity: only_if_declared(facts.verbosity),
            native_tool_search: only_if_declared(facts.native_tool_search),
        }
    }
}

/// The connection scope of a request: its transport scope, else its session.
pub fn request_scope(request: &mixdog_core_api::domain::provider::ModelRequest) -> Option<&str> {
    request.options.transport_scope.as_deref().or(request.options.session_id.as_deref())
}
