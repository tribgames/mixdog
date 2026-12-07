//! The write side of the live route: replacing it, and refreshing the route, which fills the effort, Fast, context and
//! display fields of the route once the provider and the model row are known. Adopting a route
//! (`route/set`, `fast/set`) uses it; what an adopted route does to the thread is
//! [`super::route::SessionRoutes`].

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_ai::service::admin_route::{Obj, refresh_route_fields};
use mixdog_core_api::ids::ThreadId;
use mixdog_tools::orch::util::PortError;
use serde_json::Value;

use super::route::{LiveRoute, Route, RouteSession};
use super::route_facts::RouteFacts;
use mixdog_core_config::config::Config;

/// The runtime's route cell per thread. The session owner implements it: the route is replaced
/// whole, and every replacement advances the route generation, which a refresh that began
/// earlier checks before it writes.
pub trait RouteCell: LiveRoute {
    /// `setRouteState(route)`: replaces the route and advances its generation.
    fn set_route_state(&self, thread: &ThreadId, route: Route);
    /// Advanced by every [`Self::set_route_state`].
    fn route_generation(&self, thread: &ThreadId) -> u64;
    /// The route the thread's runtime boots on: the one its creator passed or its resumed session holds, resolved
    /// against the config. It is no `set_route_state`: the generation stays, and a route set on the thread in this
    /// process stands. A request the config does not resolve leaves the route as it is.
    fn boot(&self, thread: &ThreadId, request: &Route);
}

/// `refreshStatuslineUsageSnapshot(route)`: the usage service's reading for the statusline.
pub trait StatuslineUsage: Send + Sync {
    fn refresh(&self, thread: &ThreadId, route: &Route);
}

/// What route adoption does to the live route.
#[async_trait]
pub trait RouteWriter: Send + Sync {
    fn route(&self, thread: &ThreadId) -> Route;
    fn set_route_state(&self, thread: &ThreadId, route: Route);
    /// The session generation a lease holds (`getSessionGeneration()`).
    fn generation(&self, thread: &ThreadId) -> u64;
    /// `refreshRouteEffort(modelMeta, expectedRoute, null, lease)`. `meta` is the model row the
    /// caller already holds (else it is looked up). With `guard_supersede`, the route that stands
    /// when this call began must still stand when it writes (`rt.route !== expectedRoute`), and
    /// a lease whose session generation moved ends it: both answer `None`.
    async fn refresh_route_effort(&self, thread: &ThreadId, meta: Option<Value>, guard_supersede: bool, lease: Option<u64>)
    -> Result<Option<Route>, PortError>;
    fn refresh_statusline_usage(&self, thread: &ThreadId, route: &Route);
    /// [`RouteCell::boot`] of the thread's route cell; a writer over no cell boots nothing.
    fn boot(&self, _thread: &ThreadId, _request: &Route) {}
}

/// [`RouteWriter`] over the session's route cell, the config, and the route facts.
pub struct LiveRouteWriter {
    pub cell: Arc<dyn RouteCell>,
    pub session: Arc<dyn RouteSession>,
    pub config: Config,
    pub facts: Arc<dyn RouteFacts>,
    pub usage: Arc<dyn StatuslineUsage>,
}

#[async_trait]
impl RouteWriter for LiveRouteWriter {
    fn route(&self, thread: &ThreadId) -> Route {
        self.cell.route(thread)
    }

    fn set_route_state(&self, thread: &ThreadId, route: Route) {
        self.cell.set_route_state(thread, route);
    }

    fn boot(&self, thread: &ThreadId, request: &Route) {
        self.cell.boot(thread, request);
    }

    fn generation(&self, thread: &ThreadId) -> u64 {
        self.session.generation(thread)
    }

    async fn refresh_route_effort(
        &self,
        thread: &ThreadId,
        meta: Option<Value>,
        guard_supersede: bool,
        lease: Option<u64>,
    ) -> Result<Option<Route>, PortError> {
        let target = self.cell.route(thread);
        let began = self.cell.route_generation(thread);
        let config: Obj = self.config.agent();
        let provider = target.get("provider").and_then(Value::as_str).unwrap_or("").trim().to_owned();
        let model = target.get("model").and_then(Value::as_str).unwrap_or("").trim().to_owned();
        self.facts.ensure_ready(&config, &provider).await.map_err(|message| PortError::Failed { capability: "providers".into(), message })?;
        let meta = match meta {
            Some(meta) => meta,
            None => self.facts.model_meta(&provider, &model),
        };
        // A rapid second resume or model change can replace the route while provider metadata is
        // loading; an older completion never overwrites it, nor does one whose session was replaced.
        if guard_supersede && self.cell.route_generation(thread) != began {
            return Ok(None);
        }
        if lease.is_some_and(|token| self.session.generation(thread) != token) {
            return Ok(None);
        }
        let live_provider = self.cell.route(thread).get("provider").and_then(Value::as_str).unwrap_or("").to_owned();
        let rejected = self.facts.effort_rejection(&provider, &model);
        let refresh_meta = match self.facts.effort_meta(&provider, &model) {
            Some(ref anthropic_row) => {
                let mut combined = meta.as_object().cloned().unwrap_or_default();
                if let Some(obj) = anthropic_row.as_object() {
                    for key in ["reasoningLevels", "customReasoning", "manualThinking"] {
                        if let Some(val) = obj.get(key) {
                            combined.insert(key.to_owned(), val.clone());
                        }
                    }
                    combined.shift_remove("reasoningOptions");
                }
                Value::Object(combined)
            }
            None => meta.clone(),
        };
        let fast = |provider: &str, meta: &Value, effort: Option<&str>, params: &Value| self.facts.fast_capable(provider, meta, effort, params);
        let windows = |provider: &str, model: &str| self.facts.window_meta(provider, model, &meta);
        let route = refresh_route_fields(&config, &target, Some(&refresh_meta), &live_provider, rejected.as_ref(), &fast, &windows);
        self.cell.set_route_state(thread, route.clone());
        Ok(Some(route))
    }

    fn refresh_statusline_usage(&self, thread: &ThreadId, route: &Route) {
        self.usage.refresh(thread, route);
    }
}
