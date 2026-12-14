//! The one factory that projects a route's effort configuration and text-only input at turn
//! start: `prepareTurnEffortConfiguration` / `turnEffortConfigurationMode`
//! (`providers/effort-configuration.mjs`) and the managed local model's `assertLocalModelInput`
//! gate (`local-provider/input-capabilities.mjs`).
//!
//! [`wire_route`] answers `RunSettings.effort`, `RunSettings.text_only` and the snapshot the
//! user turn is stamped with; [`RouteWirer`] is the same factory behind `HopDeps.wiring`, so a
//! route hop and a turn start can never disagree.
//!
//! What Node reads off a provider object arrives as [`ProviderFacts`]: its `config`, its custom
//! protocol, its cached model row (custom routes) and the Anthropic effort gates of the model's
//! catalog caps, with Node's release-generation floor for a model no catalog describes
//! ([`AnthropicEffortGates::for_model`]).

use std::sync::Arc;

use mixdog_agent::effort::{EffortMode, EffortRoute, EffortSnapshot, EffortWiring, ProjectingAdapter, WireEffort, model_key};
use mixdog_agent::message::AgentMessage;
use mixdog_agent::text_only::{MediaText, TextOnlyInput, TextOnlyModel};
use mixdog_ai::providers::anthropic::ModelCaps;
use mixdog_ai::providers::custom::reasoning::{EFFORT_LEVELS as CUSTOM_EFFORT_LEVELS, is_custom_provider_name};
use mixdog_ai::providers::local::PROVIDER_ID as LOCAL_PROVIDER;
use mixdog_ai::service::effort_configuration::{UnsupportedEfforts, UpdateMode, custom_auto_effort_capable, effort_configuration_mode};
use mixdog_core_api::domain::provider::ProviderAdapter;
use serde_json::{Map, Value, json};

use super::hop_host::HopWiring;

/// The ordinary levels shared by first-party routes.
const EFFORTS: [&str; 6] = ["minimal", "low", "medium", "high", "xhigh", "max"];

/// The session fields the configuration reads.
pub struct TurnRoute<'a> {
    pub provider: &'a str,
    pub model: &'a str,
    /// `session.effort`.
    pub effort: Option<&'a str>,
    /// `session.modelParameters || {}`.
    pub model_parameters: &'a Value,
    /// `session.messages`, with each row's `meta.effortConfiguration` as `effort`.
    pub messages: &'a [AgentMessage],
}

/// `modelSupportsXhighEffort` / `modelSupportsMaxEffort` of the model.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AnthropicEffortGates {
    pub xhigh: bool,
    pub max: bool,
}

pub use mixdog_ai::claude_floors::{ADAPTIVE_FLOOR, MANUAL_REJECTED_FLOOR, MAX_FLOOR, XHIGH_FLOOR, claude_generation};

impl AnthropicEffortGates {
    /// The gates a catalog row's caps give: the advertised ladder decides, and `xhigh` implies `max`.
    pub fn from_caps(caps: &ModelCaps) -> Self {
        let has = |level: &str| caps.effort_levels.iter().any(|l| l == level);
        Self { xhigh: has("xhigh"), max: has("max") || has("xhigh") }
    }

    /// `modelSupportsXhighEffort` / `modelSupportsMaxEffort`: the catalog's caps when the
    /// catalog describes the model (a stated empty ladder is a model that takes no effort; the
    /// caps carry the generation floor where it is silent), else the floor of the model id (a new release
    /// inherits it; a non-claude id has no generation and gets neither).
    pub fn for_model(model: &str, caps: Option<&ModelCaps>) -> Self {
        if let Some(caps) = caps.filter(|c| c.ladder_stated || c.supports_effort()) {
            return Self::from_caps(caps);
        }
        let generation = claude_generation(model);
        Self { xhigh: generation.is_some_and(|g| g >= XHIGH_FLOOR), max: generation.is_some_and(|g| g >= MAX_FLOOR) }
    }
}

/// What Node reads off the provider object.
#[derive(Clone)]
pub struct ProviderFacts {
    /// `provider.config`.
    pub config: Value,
    /// `provider.customConfig.protocol`.
    pub protocol: Option<String>,
    /// `provider.getCachedModelInfo(model)`: the row a custom route declares its levels on.
    pub cached_model: Option<Value>,
    /// Declared wire effort levels (e.g., from Anthropic `ModelCaps`) when no cached model row is present.
    pub effort_levels: Option<Vec<String>>,
    /// Stored endpoint effort rejection entry for `(provider, model)`, if any.
    pub rejected: Option<mixdog_ai::effort::RejectionEntry>,
    pub gates: AnthropicEffortGates,
    /// The route's wire value for a session effort name: the identity for the official
    /// Responses routes, the row's own mapping for a custom one.
    pub wire: WireEffort,
}

impl ProviderFacts {
    pub fn plain(config: Value) -> Self {
        Self {
            config,
            protocol: None,
            cached_model: None,
            effort_levels: None,
            rejected: None,
            gates: AnthropicEffortGates::default(),
            wire: Arc::new(|e| Some(e.to_owned())),
        }
    }
}

/// `codexModelSupportsEffortUpdates(id)`: the OAuth catalog's own answer, `None` without one.
pub type CodexDeclared = dyn Fn(&str) -> Option<bool> + Send + Sync;

fn update_mode(mode: UpdateMode) -> EffortMode {
    match mode {
        UpdateMode::Responses => EffortMode::Responses,
        UpdateMode::Anthropic => EffortMode::Anthropic,
    }
}

/// `turnEffortConfigurationMode(session, provider)`: `Responses` / `Anthropic` (a
/// mid-conversation update), `Custom` (per-request effort), or none. A custom route takes an
/// update mode only when its model declares levels.
pub fn turn_effort_configuration_mode(
    route: &TurnRoute<'_>,
    facts: &ProviderFacts,
    unsupported: &UnsupportedEfforts,
    codex_declared: &CodexDeclared,
) -> Option<EffortMode> {
    let protocol = facts.protocol.as_deref().map(Value::from);
    let mut opts: Map<String, Value> = facts.config.as_object().cloned().unwrap_or_default();
    opts.insert("modelParameters".into(), route.model_parameters.clone());
    match &protocol {
        Some(p) => opts.insert("protocol".into(), p.clone()),
        None => opts.shift_remove("protocol"),
    };
    let custom = is_custom_provider_name(route.provider) && {
        let mut row: Map<String, Value> = facts.cached_model.as_ref().and_then(Value::as_object).cloned().unwrap_or_default();
        row.insert("id".into(), json!(route.model));
        custom_auto_effort_capable(route.provider, protocol.as_ref(), &Value::Object(row))
    };
    let mode = effort_configuration_mode(route.provider, &json!(route.model), &Value::Object(opts), unsupported, codex_declared);
    match mode {
        Some(mode) if custom || !is_custom_provider_name(route.provider) => Some(update_mode(mode)),
        _ if custom => Some(EffortMode::Custom),
        _ => None,
    }
}

fn efforts_for(mode: EffortMode, provider: &str) -> impl Iterator<Item = &'static str> {
    let levels: &[&'static str] = if mode == EffortMode::Custom || is_custom_provider_name(provider) { &CUSTOM_EFFORT_LEVELS } else { &EFFORTS };
    levels.iter().copied().chain((provider == "openai-oauth").then_some(mixdog_ai::effort::PERSISTENT_EFFORT))
}

/// `normalizedEffort(provider, model, effort)`; `None` is Node's `null`.
fn normalized_effort(provider: &str, model: &str, effort: Option<&str>, model_parameters: &Value, facts: &ProviderFacts) -> Option<String> {
    let provider_effort = facts.config.get("reasoningEffort").and_then(Value::as_str).map(mixdog_js::js_trim).filter(|e| !e.is_empty());
    let synthesized_meta = facts.effort_levels.as_ref().map(|levels| mixdog_ai::effort::anthropic_ladder_row(model, levels.clone()));
    let model_meta = synthesized_meta.as_ref().or(facts.cached_model.as_ref());
    let raw = mixdog_ai::effort::resolve_route_effort(&mixdog_ai::effort::EffortResolveInput {
        provider,
        model,
        route_effort: effort,
        provider_effort,
        model_meta,
        rejected: facts.rejected.as_ref(),
        model_parameters: model_parameters.is_object().then_some(model_parameters),
        ..mixdog_ai::effort::EffortResolveInput::default()
    })?;
    if provider == "anthropic" || provider == "anthropic-oauth" {
        let mut level = mixdog_js::js_trim(&raw).to_lowercase();
        if level == "extra-high" || level == "very-high" {
            level = "xhigh".into();
        }
        if (level == "xhigh" && !facts.gates.xhigh) || (level == "max" && !facts.gates.max) {
            return Some("high".into());
        }
        return ["low", "medium", "high", "xhigh", "max"].contains(&level.as_str()).then_some(level);
    }
    let value = mixdog_js::js_trim(&raw).to_lowercase();
    Some(if value == "ultra" { "max".into() } else { value })
}

fn valid_snapshot(value: &EffortSnapshot, provider: &str, model: &str, mode: EffortMode) -> bool {
    let allowed = |effort: &str| efforts_for(mode, provider).any(|level| level == effort);
    value.provider == provider && value.model == model_key(model) && value.mode == mode && allowed(&value.initial_effort) && allowed(&value.effort)
}

/// `prepareTurnEffortConfiguration(session, provider, turnEffort)`: the turn's snapshot, or
/// none when the route takes no effort configuration or the effort is not valid for it. A
/// custom route's snapshot only records the turn's effort. `turn_effort` overrides the
/// session's saved effort for this turn only.
pub fn prepare_turn_effort_configuration(
    route: &TurnRoute<'_>,
    facts: &ProviderFacts,
    turn_effort: Option<&str>,
    unsupported: &UnsupportedEfforts,
    codex_declared: &CodexDeclared,
) -> Option<EffortSnapshot> {
    let mode = turn_effort_configuration_mode(route, facts, unsupported, codex_declared)?;
    let effort = normalized_effort(route.provider, route.model, turn_effort.or(route.effort), route.model_parameters, facts)?;
    if !efforts_for(mode, route.provider).any(|level| level == effort) {
        return None;
    }
    let first = route.messages.iter().filter_map(|m| m.effort.as_ref()).find(|s| valid_snapshot(s, route.provider, route.model, mode));
    let initial_effort = first.map(|s| s.initial_effort.clone()).filter(|e| !e.is_empty()).unwrap_or_else(|| effort.clone());
    Some(EffortSnapshot { provider: route.provider.to_owned(), model: model_key(route.model), mode, initial_effort, effort, judged: false })
}

/// The managed local model's catalog entry (`localProviderModelEntry(model)`).
#[derive(Clone, Debug)]
pub struct LocalEntry {
    pub name: String,
    pub supports_function_calling: Option<bool>,
}

/// The text-only gate of `assertLocalModelInput`: only the managed local runtime is text-only.
/// The model's name is its entry's (else the id), and tools are supported as the model server's
/// capabilities say (`runtimeCapabilities.tools`), else as the entry does.
pub fn text_only_input(
    provider: &str,
    model: &str,
    entry: Option<&LocalEntry>,
    runtime_tools: Option<bool>,
    media: Arc<dyn MediaText>,
) -> Option<TextOnlyInput> {
    (provider == LOCAL_PROVIDER).then(|| TextOnlyInput {
        model: TextOnlyModel {
            name: entry.map_or_else(|| model.to_owned(), |e| e.name.clone()),
            supports_tools: runtime_tools.or(entry.and_then(|e| e.supports_function_calling)),
        },
        media,
    })
}

/// What a route's wiring is.
pub struct Wired {
    /// The snapshot the user turn is stamped with (`session.effortConfiguration`).
    pub configuration: Option<EffortSnapshot>,
    /// `RunSettings.effort`: only a route that projects its history (`Responses`, `Anthropic`).
    pub effort: Option<EffortWiring>,
    /// `RunSettings.text_only`.
    pub text_only: Option<TextOnlyInput>,
}

/// The effort wiring of `route` over `adapter`: the projection inputs and the one
/// [`ProjectingAdapter`] that hands each request's projection to the provider.
pub fn wire_effort(route: &TurnRoute<'_>, facts: &ProviderFacts, snapshot: &EffortSnapshot, adapter: &Arc<dyn ProviderAdapter>) -> Option<EffortWiring> {
    (snapshot.mode != EffortMode::Custom).then(|| EffortWiring {
        route: EffortRoute {
            provider: route.provider.to_owned(),
            model: route.model.to_owned(),
            mode: Some(snapshot.mode),
            allowed: efforts_for(snapshot.mode, route.provider).map(str::to_owned).collect(),
            seed: Some(snapshot.clone()),
            wire: facts.wire.clone(),
        },
        adapter: Arc::new(ProjectingAdapter::new(adapter.clone())),
    })
}

/// The factory: `RunSettings.effort`, `.text_only` and the stamped snapshot for one route.
pub fn wire_route(
    route: &TurnRoute<'_>,
    facts: &ProviderFacts,
    turn_effort: Option<&str>,
    adapter: &Arc<dyn ProviderAdapter>,
    unsupported: &UnsupportedEfforts,
    codex_declared: &CodexDeclared,
    text_only: Option<TextOnlyInput>,
) -> Wired {
    let configuration = prepare_turn_effort_configuration(route, facts, turn_effort, unsupported, codex_declared);
    let effort = configuration.as_ref().and_then(|snapshot| wire_effort(route, facts, snapshot, adapter));
    Wired { configuration, effort, text_only }
}

/// What the wiring reads of a route that is not in the session row.
pub trait WiringSource: Send + Sync {
    /// The provider object's facts for `provider`/`model`.
    fn facts(&self, provider: &str, model: &str, adapter: &Arc<dyn ProviderAdapter>) -> ProviderFacts;
    /// `localProviderModelEntry(model)`.
    fn local_entry(&self, model: &str) -> Option<LocalEntry>;
    /// `localModelState(model).capabilities.tools`.
    fn runtime_tools(&self, model: &str) -> Option<bool>;
    /// The media layer behind the text-only check, for the session `updated`.
    fn media(&self, updated: &Value) -> Arc<dyn MediaText>;
}

/// `HopDeps.wiring`: the turn-start factory over the hopped session's row.
pub struct RouteWirer {
    source: Arc<dyn WiringSource>,
    unsupported: Arc<UnsupportedEfforts>,
    codex_declared: Arc<CodexDeclared>,
}

impl RouteWirer {
    pub fn new(source: Arc<dyn WiringSource>, unsupported: Arc<UnsupportedEfforts>, codex_declared: Arc<CodexDeclared>) -> Self {
        Self { source, unsupported, codex_declared }
    }
}

/// A session row's messages as the configuration reads them.
fn messages_of(session: &Value) -> Vec<AgentMessage> {
    session
        .get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|row| {
            let mut message = AgentMessage::user("");
            message.effort = EffortSnapshot::from_body(row);
            message
        })
        .collect()
}

/// The route's explicit effort: top-level `effort` when present, else `preset.effort` (matching
/// `assemble::resolve_request_effort_with` and `admin_route::resolve_route_effort_state`).
fn route_effort_of(updated: &Value) -> Option<&str> {
    let effort = if updated.as_object().is_some_and(|map| map.contains_key("effort")) {
        updated.get("effort")
    } else {
        updated.get("preset").and_then(|preset| preset.get("effort"))
    };
    effort.and_then(Value::as_str).map(mixdog_js::js_trim).filter(|e| !e.is_empty())
}

impl HopWiring for RouteWirer {
    fn wiring(&self, updated: &Value, provider: &Arc<dyn ProviderAdapter>) -> (Option<EffortWiring>, Option<TextOnlyInput>) {
        let text = |key: &str| updated.get(key).and_then(Value::as_str).unwrap_or("");
        let (name, model) = (text("provider"), text("model"));
        let messages = messages_of(updated);
        let parameters = updated.get("modelParameters").filter(|p| !p.is_null()).cloned().unwrap_or_else(|| json!({}));
        let route = TurnRoute { provider: name, model, effort: route_effort_of(updated), model_parameters: &parameters, messages: &messages };
        let facts = self.source.facts(name, model, provider);
        let text_only = text_only_input(name, model, self.source.local_entry(model).as_ref(), self.source.runtime_tools(model), self.source.media(updated));
        let mut wired = wire_route(&route, &facts, None, provider, &self.unsupported, &*self.codex_declared, text_only);
        if updated.get("__effortJudged") == Some(&Value::Bool(true))
            && let Some(seed) = wired.effort.as_mut().and_then(|w| w.route.seed.as_mut())
        {
            seed.judged = true;
        }
        (wired.effort, wired.text_only)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_catalogs_ladder_wins_over_the_floor() {
        let caps = ModelCaps { effort_levels: vec!["low".into(), "high".into()], ..ModelCaps::default() };
        let got = AnthropicEffortGates::for_model("claude-opus-5", Some(&caps));
        assert_eq!((got.xhigh, got.max), (false, false));
        let caps = ModelCaps { effort_levels: vec!["xhigh".into()], ..ModelCaps::default() };
        assert_eq!(AnthropicEffortGates::for_model("claude-3-5-sonnet", Some(&caps)), AnthropicEffortGates { xhigh: true, max: true });
    }

    #[test]
    fn only_the_managed_local_runtime_is_text_only() {
        struct NoMedia;
        #[async_trait::async_trait]
        impl MediaText for NoMedia {
            async fn prepare_pdf_text(
                &self,
                messages: Vec<mixdog_core_api::domain::provider::Message>,
            ) -> Result<Vec<mixdog_core_api::domain::provider::Message>, Box<mixdog_core_api::domain::provider::ProviderError>> {
                Ok(messages)
            }
            async fn prepare_for_route(
                &self,
                messages: Vec<mixdog_core_api::domain::provider::Message>,
                _: mixdog_core_api::domain::provider::MediaSupport,
            ) -> Result<Vec<mixdog_core_api::domain::provider::Message>, Box<mixdog_core_api::domain::provider::ProviderError>> {
                Ok(messages)
            }
            fn text_form(
                &self,
                _: &mixdog_core_api::domain::provider::ContentPart,
            ) -> Result<Option<String>, Box<mixdog_core_api::domain::provider::ProviderError>> {
                Ok(None)
            }
        }
        let media: Arc<dyn MediaText> = Arc::new(NoMedia);
        assert!(text_only_input("openai", "gpt-6", None, None, media.clone()).is_none());
        let entry = LocalEntry { name: "Qwen".into(), supports_function_calling: Some(true) };
        let input = text_only_input(LOCAL_PROVIDER, "qwen", Some(&entry), Some(false), media.clone()).unwrap();
        assert_eq!((input.model.name.as_str(), input.model.supports_tools), ("Qwen", Some(false)));
        let bare = text_only_input(LOCAL_PROVIDER, "qwen", None, None, media).unwrap();
        assert_eq!((bare.model.name.as_str(), bare.model.supports_tools), ("qwen", None));
    }

    #[test]
    fn a_custom_routes_snapshot_records_the_effort_and_projects_nothing() {
        let facts = ProviderFacts {
            protocol: Some("openai-chat".into()),
            cached_model: Some(json!({ "reasoningLevels": ["low", "high"] })),
            ..ProviderFacts::plain(json!({}))
        };
        let parameters = json!({});
        let route = TurnRoute { provider: "custom-x", model: "llama", effort: Some("high"), model_parameters: &parameters, messages: &[] };
        let snapshot = prepare_turn_effort_configuration(&route, &facts, None, &UnsupportedEfforts::default(), &|_| None).unwrap();
        assert_eq!((snapshot.mode, snapshot.effort.as_str()), (EffortMode::Custom, "high"));
    }

    #[test]
    fn a_subscription_switch_into_and_out_of_persistent_preserves_the_initial_effort() {
        let facts =
            ProviderFacts { cached_model: Some(json!({"id": "gpt-6.3-astra", "reasoningLevels": ["high", "persistent"]})), ..ProviderFacts::plain(json!({})) };
        let parameters = json!({});
        let snapshot = |messages: &[AgentMessage], effort| {
            let route = TurnRoute { provider: "openai-oauth", model: "gpt-6.3-astra", effort: Some(effort), model_parameters: &parameters, messages };
            prepare_turn_effort_configuration(&route, &facts, None, &UnsupportedEfforts::default(), &|_| Some(true)).unwrap()
        };
        let mut first = AgentMessage::user("start");
        first.effort = Some(snapshot(&[], "high"));
        let mut next = AgentMessage::user("continue");
        let on = snapshot(&[first], "persistent");
        assert_eq!((on.initial_effort.as_str(), on.effort.as_str()), ("high", "persistent"));
        next.effort = Some(on);
        assert_eq!(snapshot(&[next], "high").effort, "high");
    }

    #[test]
    fn absent_effort_defaults_to_high_clamped_for_responses_and_anthropic() {
        let parameters = json!({});
        let unsupported = UnsupportedEfforts::default();

        // OpenAI Responses with no effort defaults to high (not medium) even when catalog says low.
        let oai_facts = ProviderFacts {
            cached_model: Some(
                json!({ "id": "gpt-6.2-sol", "provider": "openai-oauth", "defaultEffort": "low", "reasoningLevels": ["low", "medium", "high", "xhigh"] }),
            ),
            ..ProviderFacts::plain(json!({}))
        };
        let oai_route = TurnRoute { provider: "openai-oauth", model: "gpt-6.2-sol", effort: None, model_parameters: &parameters, messages: &[] };
        let oai_snap = prepare_turn_effort_configuration(&oai_route, &oai_facts, None, &unsupported, &|_| Some(true)).unwrap();
        assert_eq!((oai_snap.mode, oai_snap.effort.as_str()), (EffortMode::Responses, "high"));

        // Model without high clamps to nearest supported level (medium).
        let clamped_facts = ProviderFacts {
            cached_model: Some(json!({ "id": "gpt-mini", "provider": "openai-oauth", "reasoningLevels": ["low", "medium"] })),
            ..ProviderFacts::plain(json!({}))
        };
        let clamped_route = TurnRoute { provider: "openai-oauth", model: "gpt-mini", effort: None, model_parameters: &parameters, messages: &[] };
        let clamped_snap = prepare_turn_effort_configuration(&clamped_route, &clamped_facts, None, &unsupported, &|_| Some(true)).unwrap();
        assert_eq!(clamped_snap.effort.as_str(), "medium");

        // Anthropic effort-update model (>= family floor) with no effort defaults to high.
        let claude_facts = ProviderFacts {
            cached_model: Some(json!({ "id": "claude-sonnet-5-5", "provider": "anthropic-oauth", "family": "sonnet" })),
            ..ProviderFacts::plain(json!({}))
        };
        let claude_route = TurnRoute { provider: "anthropic-oauth", model: "claude-sonnet-5-5", effort: None, model_parameters: &parameters, messages: &[] };
        let claude_snap = prepare_turn_effort_configuration(&claude_route, &claude_facts, None, &unsupported, &|_| None).unwrap();
        assert_eq!((claude_snap.mode, claude_snap.effort.as_str()), (EffortMode::Anthropic, "high"));

        // Resolved Anthropic model with an empty effort ladder (Haiku) yields no effort snapshot.
        let haiku_facts = ProviderFacts {
            cached_model: Some(json!({ "id": "claude-haiku-5-5", "provider": "anthropic-oauth", "family": "haiku" })),
            ..ProviderFacts::plain(json!({}))
        };
        let haiku_route = TurnRoute { provider: "anthropic-oauth", model: "claude-haiku-5-5", effort: None, model_parameters: &parameters, messages: &[] };
        assert!(prepare_turn_effort_configuration(&haiku_route, &haiku_facts, None, &unsupported, &|_| None).is_none());

        // Explicit effort is never overridden.
        let explicit_route = TurnRoute { provider: "openai-oauth", model: "gpt-6.2-sol", effort: Some("low"), model_parameters: &parameters, messages: &[] };
        let explicit_snap = prepare_turn_effort_configuration(&explicit_route, &oai_facts, None, &unsupported, &|_| Some(true)).unwrap();
        assert_eq!(explicit_snap.effort.as_str(), "low");
    }

    #[test]
    fn without_cached_model_row_turn_effort_clamps_to_declared_levels_and_rejections() {
        let parameters = json!({});
        let unsupported = UnsupportedEfforts::default();

        // No cached model row, Anthropic wire ladder offers only low/medium: clamps high to medium (matches send path).
        let clamped_facts = ProviderFacts { cached_model: None, effort_levels: Some(vec!["low".into(), "medium".into()]), ..ProviderFacts::plain(json!({})) };
        let claude_route = TurnRoute { provider: "anthropic-oauth", model: "claude-sonnet-5-5", effort: None, model_parameters: &parameters, messages: &[] };
        let snap = prepare_turn_effort_configuration(&claude_route, &clamped_facts, None, &unsupported, &|_| None).unwrap();
        assert_eq!(snap.effort.as_str(), "medium");

        // No cached model row and empty declared ladder (e.g. Haiku): yields no effort snapshot (never unclamped high).
        let empty_facts = ProviderFacts { cached_model: None, effort_levels: Some(Vec::new()), ..ProviderFacts::plain(json!({})) };
        assert!(prepare_turn_effort_configuration(&claude_route, &empty_facts, None, &unsupported, &|_| None).is_none());

        // Stored rejection of high steps down to medium even with no cached model row.
        let rejected_facts = ProviderFacts {
            cached_model: None,
            effort_levels: Some(vec!["low".into(), "medium".into(), "high".into()]),
            rejected: Some(mixdog_ai::effort::RejectionEntry { rejected: vec!["high".into()], allowed: Vec::new() }),
            ..ProviderFacts::plain(json!({}))
        };
        let rejected_snap = prepare_turn_effort_configuration(&claude_route, &rejected_facts, None, &unsupported, &|_| None).unwrap();
        assert_eq!(rejected_snap.effort.as_str(), "medium");

        // Configured provider reasoningEffort wins over default when route effort is absent.
        let provider_facts = ProviderFacts {
            cached_model: None,
            effort_levels: Some(vec!["low".into(), "medium".into(), "high".into()]),
            ..ProviderFacts::plain(json!({ "reasoningEffort": "low" }))
        };
        let provider_snap = prepare_turn_effort_configuration(&claude_route, &provider_facts, None, &unsupported, &|_| None).unwrap();
        assert_eq!(provider_snap.effort.as_str(), "low");
    }

    #[test]
    fn route_wirer_seeds_effort_projection_from_preset_effort_when_top_level_effort_is_absent() {
        struct StubSource;
        impl WiringSource for StubSource {
            fn facts(&self, _provider: &str, _model: &str, _adapter: &Arc<dyn ProviderAdapter>) -> ProviderFacts {
                ProviderFacts {
                    cached_model: Some(json!({
                        "id": "gpt-6.2-sol",
                        "provider": "openai-oauth",
                        "reasoningLevels": ["low", "medium", "high", "xhigh"]
                    })),
                    ..ProviderFacts::plain(json!({}))
                }
            }
            fn local_entry(&self, _: &str) -> Option<LocalEntry> {
                None
            }
            fn runtime_tools(&self, _: &str) -> Option<bool> {
                None
            }
            fn media(&self, _: &Value) -> Arc<dyn MediaText> {
                struct NoMedia;
                #[async_trait::async_trait]
                impl MediaText for NoMedia {
                    async fn prepare_pdf_text(
                        &self,
                        messages: Vec<mixdog_core_api::domain::provider::Message>,
                    ) -> Result<Vec<mixdog_core_api::domain::provider::Message>, Box<mixdog_core_api::domain::provider::ProviderError>> {
                        Ok(messages)
                    }
                    async fn prepare_for_route(
                        &self,
                        messages: Vec<mixdog_core_api::domain::provider::Message>,
                        _: mixdog_core_api::domain::provider::MediaSupport,
                    ) -> Result<Vec<mixdog_core_api::domain::provider::Message>, Box<mixdog_core_api::domain::provider::ProviderError>> {
                        Ok(messages)
                    }
                    fn text_form(
                        &self,
                        _: &mixdog_core_api::domain::provider::ContentPart,
                    ) -> Result<Option<String>, Box<mixdog_core_api::domain::provider::ProviderError>> {
                        Ok(None)
                    }
                }
                Arc::new(NoMedia)
            }
        }
        struct NoCodec;
        impl mixdog_core_api::domain::provider::WireCodec for NoCodec {
            fn transport(&self) -> mixdog_core_api::domain::keepalive::TransportKind {
                mixdog_core_api::domain::keepalive::TransportKind::Http1
            }
            fn encode(
                &self,
                _: &mixdog_core_api::domain::provider::ModelRequest,
            ) -> Result<mixdog_core_api::domain::provider::WireRequest, mixdog_core_api::domain::provider::ProviderError> {
                unreachable!()
            }
            fn decoder(&self, _: &mixdog_core_api::domain::provider::ModelRequest) -> Box<dyn mixdog_core_api::domain::provider::WireDecoder> {
                unreachable!()
            }
            fn classify(&self, _: &mixdog_core_api::domain::provider::ErrorResponse) -> mixdog_core_api::domain::provider::ProviderError {
                unreachable!()
            }
        }
        struct NoAdapter {
            id: mixdog_protocol::ProviderId,
            policy: mixdog_core_api::domain::retry::RetryPolicy,
            keepalive: mixdog_core_api::domain::keepalive::KeepaliveSchedule,
        }
        #[async_trait::async_trait]
        impl ProviderAdapter for NoAdapter {
            fn release_send(&self, _group: &str) {}
            fn id(&self) -> &mixdog_protocol::ProviderId {
                &self.id
            }
            fn codec(&self) -> &dyn mixdog_core_api::domain::provider::WireCodec {
                &NoCodec
            }
            fn retry_policy(&self) -> &mixdog_core_api::domain::retry::RetryPolicy {
                &self.policy
            }
            fn keepalive(&self) -> &mixdog_core_api::domain::keepalive::KeepaliveSchedule {
                &self.keepalive
            }
            async fn attempt(
                &self,
                _: Arc<mixdog_core_api::domain::provider::ModelRequest>,
            ) -> Result<Box<dyn mixdog_core_api::domain::provider::ModelStream>, mixdog_core_api::domain::provider::ProviderError> {
                unreachable!()
            }
        }
        let wirer = RouteWirer::new(Arc::new(StubSource), Arc::new(UnsupportedEfforts::default()), Arc::new(|_| Some(true)));
        let adapter: Arc<dyn ProviderAdapter> = Arc::new(NoAdapter {
            id: mixdog_protocol::ProviderId::from("openai-oauth"),
            policy: mixdog_core_api::domain::retry::RetryPolicy::codex_default(),
            keepalive: mixdog_core_api::domain::keepalive::KeepaliveSchedule::SPEC,
        });
        let updated = json!({
            "provider": "openai-oauth",
            "model": "gpt-6.2-sol",
            "preset": { "id": "p1", "provider": "openai-oauth", "model": "gpt-6.2-sol", "effort": "low" },
            "messages": []
        });
        let (effort_wiring, _) = wirer.wiring(&updated, &adapter);
        let seed = effort_wiring.expect("update-capable GPT route has effort wiring").route.seed.expect("seed snapshot");
        assert_eq!(seed.initial_effort, "low", "projection must seed from preset.effort, not default high");
        assert_eq!(seed.effort, "low");
    }
}
