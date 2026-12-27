use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use mixdog_core::run_host::late::Bound;
use mixdog_core_agents::setup::LiveRoute;
use mixdog_core_api::ids::ThreadId;
use mixdog_tools::orch::util::PortError;
use serde_json::{Map, Value};

/// The setup tool's live route, bound to `SessionLiveRoute`.
#[derive(Default)]
pub struct LateLiveRoute(OnceLock<Arc<dyn LiveRoute>>);

impl LateLiveRoute {
    /// Binds the route; a second bind is refused.
    pub fn bind(&self, route: Arc<dyn LiveRoute>) -> Result<(), Arc<dyn LiveRoute>> {
        self.0.set(route)
    }
}

#[async_trait]
impl LiveRoute for LateLiveRoute {
    /// Unbound, no property is set.
    fn route(&self, thread: &ThreadId) -> Value {
        match self.0.get() {
            Some(route) => route.route(thread),
            None => Value::Object(Map::new()),
        }
    }

    /// Unbound, the saved Lead route is unread.
    fn saved_route(&self) -> Value {
        match self.0.get() {
            Some(route) => route.saved_route(),
            None => Value::Null,
        }
    }

    /// Unbound, the Lead preset is unread: its chain is absent.
    fn lead_fallbacks(&self) -> Value {
        match self.0.get() {
            Some(route) => route.lead_fallbacks(),
            None => Value::Null,
        }
    }

    /// Unbound, the held sessions cannot be read, which is this method's error.
    async fn positions(&self, thread: &ThreadId, lead: bool) -> Result<Value, PortError> {
        match self.0.get() {
            Some(route) => route.positions(thread, lead).await,
            None => Err(PortError::Unavailable { capability: "live route".into(), message: "the session layer is not up yet".into() }),
        }
    }
}

crate::late_seams::late_bound!(LateLiveRoute, "live route");
