use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use mixdog_core::run_host::late::Bound;
use mixdog_core_agents::setup::RoutePositions;
use mixdog_core_api::ids::ThreadId;
use mixdog_tools::orch::util::PortError;
use serde_json::Value;

/// The `agents` status reader's positions, bound to `SessionRoutePositions`.
#[derive(Default)]
pub struct LateRoutePositions(OnceLock<Arc<dyn RoutePositions>>);

impl LateRoutePositions {
    /// Binds the positions; a second bind is refused.
    pub fn bind(&self, positions: Arc<dyn RoutePositions>) -> Result<(), Arc<dyn RoutePositions>> {
        self.0.set(positions)
    }
}

#[async_trait]
impl RoutePositions for LateRoutePositions {
    async fn others(&self, caller: &ThreadId) -> Result<Vec<Value>, PortError> {
        match self.0.get() {
            Some(positions) => positions.others(caller).await,
            None => Err(PortError::Unavailable { capability: "route positions".into(), message: "the session layer is not up yet".into() }),
        }
    }
}

impl Bound for LateRoutePositions {
    fn cell(&self) -> &'static str {
        "route positions"
    }

    fn is_bound(&self) -> bool {
        self.0.get().is_some()
    }
}
