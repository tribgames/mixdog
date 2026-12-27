//! Two production seams of the agent tool's assembly (`mixdog_agent::agent_tool::assemble`):
//!
//! - [`ModelListCatalog`]: `AgentParts.catalog`, the agent tool's model listing. It is the
//!   rows of the `model/list` service (`ModelListService::rows`), mapped to `ModelRow`.
//! - [`LateBoardNotifier`]: the `TaskNotifier` of `JobBoard::new`. A finished agent job reaches
//!   its owner through the session notification;
//!   the session directory is that delivery (`impl TaskNotifier for SessionDirectory`), and the
//!   board is built before the directory exists, so it goes through the late directory.

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_agent::agent_tool::model_select::{ListOptions, ModelCatalog, ModelRow};
use mixdog_ai::registry::providers::ProviderRegistry;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_domains::domains::ai_admin::model_list::ModelListService;
use mixdog_tools::exec::TaskNotifier;
use serde_json::Value;

use mixdog_core_run::run_host::route_chain::{BotRoutes, route_candidates};

use super::compose_parts::LateDirectory;
use super::late::Bound;

/// `ModelCatalog` over the `model/list` rows. `ListOptions.provider` scopes a forced refresh to
/// the providers it names, as Node's `collectProviderModels({ force, provider })` does.
pub struct ModelListCatalog {
    pub models: Arc<ModelListService>,
    /// The registry's own state: what a built-in provider's init set aside is read from it, and nothing is started.
    pub registry: Arc<ProviderRegistry>,
    /// An ACP agent route's state: `None` when the provider is no agent's, `Some(None)` when the agent can run, else why not.
    pub agent_state: Arc<AgentState>,
    /// The bots' own routes: a bot's route is the stored one, not the config's.
    pub bots: Arc<dyn BotRoutes>,
}

/// The state of the ACP agent a provider id names.
pub type AgentState = dyn Fn(&str) -> Option<Option<String>> + Send + Sync;

/// `{ provider, id, display, catalogComplete }` of a `collectProviderModels` row.
fn model_row(row: &Value) -> ModelRow {
    let text = |key: &str| row.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    ModelRow {
        provider: text("provider"),
        id: text("id"),
        display: text("display"),
        catalog_complete: row.get("catalogComplete") == Some(&Value::Bool(true)),
        row: row.clone(),
    }
}

#[async_trait]
impl ModelCatalog for ModelListCatalog {
    async fn list(&self, options: ListOptions) -> Result<Vec<ModelRow>, String> {
        Ok(self.models.rows_for(options.force, options.quick, options.provider.as_deref()).await?.iter().map(model_row).collect())
    }

    async fn agent_provider(&self, agent: &str) -> Option<String> {
        let config = self.models.config.agent();
        let candidates = route_candidates(&config, agent, &*self.bots).await.ok()?;
        let route = candidates.iter().find_map(|candidate| {
            if candidate.is_object() {
                mixdog_agent::agent_tool::flow::preset::normalize_agent_route(Some(candidate)).map(Value::Object)
            } else {
                mixdog_core_config::config::agent_routes::route_of(&config, candidate)
                    .or_else(|| mixdog_agent::agent_tool::flow::preset::resolve_agent_route_candidate(&config, candidate))
            }
        })?;
        route.get("provider").and_then(Value::as_str).map(str::trim).filter(|p| !p.is_empty()).map(str::to_owned)
    }

    async fn provider_state(&self, provider: &str) -> Option<String> {
        if let Some(state) = (self.agent_state)(provider) {
            return state;
        }
        let cause = self.registry.init_errors().get(provider).cloned();
        let switched_off = mixdog_ai::service::admin_route::provider_switched_off(&self.models.config.agent(), provider);
        // A provider the registry holds, or has not built yet, runs; one its init set aside or the user switched off does not.
        (self.registry.registered(provider).is_none() && (cause.is_some() || switched_off))
            .then(|| mixdog_ai::service::error_text::provider_unavailable_text(provider, cause.as_deref(), switched_off))
    }
}

/// The board's `TaskNotifier` through the late directory. The directory is bound once after
/// `TurnPath::new`; the composition verifies this cell (`verify_bound`) before the listener
/// accepts, and no job can finish before then, so a read of the verified cell expects it.
pub struct LateBoardNotifier(pub Arc<LateDirectory>);

impl Bound for LateBoardNotifier {
    fn cell(&self) -> &'static str {
        "agent board notifier"
    }

    fn is_bound(&self) -> bool {
        self.0.is_bound()
    }
}

#[async_trait]
impl TaskNotifier for LateBoardNotifier {
    async fn finished(&self, owner: &ThreadId, surface: &str, task_id: &str, status: &str, notification: String) -> bool {
        let directory = self.0.directory().expect("the agent board notifier is verified bound before jobs run");
        directory.finished(owner, surface, task_id, status, notification).await
    }

    async fn finished_at_hop(&self, owner: &ThreadId, surface: &str, task_id: &str, status: &str, notification: String, hop: u32) -> bool {
        let directory = self.0.directory().expect("the agent board notifier is verified bound before jobs run");
        directory.finished_at_hop(owner, surface, task_id, status, notification, hop).await
    }
}
