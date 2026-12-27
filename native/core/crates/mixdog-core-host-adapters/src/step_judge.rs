use std::sync::Arc;

use async_trait::async_trait;
use mixdog_agent::step_effort::StepAutoEffort;
use mixdog_ai::effort::{RejectionEntry, effort_options_for, reasoning_row};
use mixdog_ai::providers::custom::Protocol;
use mixdog_ai::providers::custom::reasoning::{ReasoningRow, is_custom_provider_name};
use mixdog_services::effort_judge::{AutoLadder, CustomLadder, StepLadder};
use serde_json::{Map, Value};

/// A custom route's reasoning facts (`providerClient.customConfig` and the effective model row).
pub struct CustomRoute {
    pub row: ReasoningRow,
    pub protocol: Protocol,
    pub base_url: String,
}

/// What the route says about its efforts, read by the run's host for the turn's route.
pub struct StepLadderFacts {
    /// `effortOptionsFor(provider, autoEffortModel(provider, providerClient, model))`.
    pub options: Vec<String>,
    /// Set for a custom route.
    pub custom: Option<CustomRoute>,
}

#[async_trait]
pub trait LadderSources: Send + Sync {
    fn cached_row(&self, provider: &str, model: &str) -> Option<Map<String, Value>>;
    async fn rejected(&self, provider: &str, model_id: &str) -> Option<RejectionEntry>;
    /// The protocol and base URL of a custom provider; `None` when its config is not known.
    fn custom_config(&self, provider: &str) -> Option<(Protocol, String)>;
    fn anthropic_levels(&self, model: &str) -> Vec<String>;
}

/// `autoEffortModel(provider, providerImpl, model)`: an Anthropic route's id with the levels its
/// wire builder accepts (provider rows ignored, an empty list not falling back to a family
/// ladder); any other route's cached row with its id set to the model.
fn auto_effort_model(sources: &dyn LadderSources, provider: &str, model: &str) -> Value {
    if matches!(provider, "anthropic" | "anthropic-oauth") {
        return mixdog_ai::effort::anthropic_ladder_row(model, sources.anthropic_levels(model));
    }
    mixdog_ai::effort::ladder_row(model, sources.cached_row(provider, model))
}

/// The ladder facts of a route: `effortOptionsFor(provider, autoEffortModel(..))`, and for a
/// custom route its effective row and config (`resolveCustomReasoning`'s inputs).
pub async fn ladder_facts(sources: &dyn LadderSources, provider: &str, model: &str) -> StepLadderFacts {
    let meta = auto_effort_model(sources, provider, model);
    let rejected = sources.rejected(provider, model).await;
    let options = effort_options_for(provider, &meta, rejected.as_ref());
    let custom = is_custom_provider_name(provider).then(|| sources.custom_config(provider)).flatten().map(|(protocol, base_url)| CustomRoute {
        row: reasoning_row(&meta),
        protocol,
        base_url,
    });
    StepLadderFacts { options, custom }
}

/// The ladder of a run. `None` when the route cannot take a judged effort: a custom route whose
/// config or row is not known resolves no level at any step (`if (!level) return null`).
pub fn ladder_for(provider: &str, auto: &StepAutoEffort, facts: StepLadderFacts) -> Option<Arc<dyn StepLadder>> {
    if is_custom_provider_name(provider) {
        let CustomRoute { row, protocol, base_url } = facts.custom?;
        return Some(Arc::new(CustomLadder { base: auto.base.clone(), row, protocol, base_url }));
    }
    Some(Arc::new(AutoLadder { base: auto.base.clone(), options: facts.options }))
}
