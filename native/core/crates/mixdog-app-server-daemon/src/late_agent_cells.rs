use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use mixdog_core::run_host::late::Bound;
use mixdog_core_agents::agents::OwnedRoutines;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_ports::ports::route::{ChatRouteSetter, FollowOptions, Route};
use mixdog_tools::orch::util::PortError;

use crate::domain_seams::agent_effects::RoutineChannels;

const CHANNELS_DOWN: &str = "the channel stack is not up yet";

/// `DaemonAgentEffects.channels`, bound to `ServiceChannels { admin, runtime }`.
#[derive(Default)]
pub struct LateRoutineChannels(OnceLock<Arc<dyn RoutineChannels>>);

impl LateRoutineChannels {
    /// Binds the channels; a second bind is refused.
    pub fn bind(&self, channels: Arc<dyn RoutineChannels>) -> Result<(), Arc<dyn RoutineChannels>> {
        self.0.set(channels)
    }
}

#[async_trait]
impl RoutineChannels for LateRoutineChannels {
    async fn delete_owned(&self, agent_id: &str) -> Result<OwnedRoutines, String> {
        match self.0.get() {
            Some(channels) => channels.delete_owned(agent_id).await,
            None => Err(CHANNELS_DOWN.to_owned()),
        }
    }

    async fn reload(&self) -> Result<(), String> {
        match self.0.get() {
            Some(channels) => channels.reload().await,
            None => Err(CHANNELS_DOWN.to_owned()),
        }
    }

    fn reload_soon(&self) {
        match self.0.get() {
            Some(channels) => channels.reload_soon(),
            None => tracing::warn!("[channels] schedule reload skipped: {CHANNELS_DOWN}"),
        }
    }
}

impl Bound for LateRoutineChannels {
    fn cell(&self) -> &'static str {
        "agent routine channels"
    }

    fn is_bound(&self) -> bool {
        self.0.get().is_some()
    }
}

/// `ChatRoutes::new(route_service)` for the `AgentRouteFollow` of the agent route setter.
#[derive(Default)]
pub struct LateChatRoutes(OnceLock<Arc<dyn ChatRouteSetter>>);

impl LateChatRoutes {
    /// Binds the setter; a second bind is refused.
    pub fn bind(&self, setter: Arc<dyn ChatRouteSetter>) -> Result<(), Arc<dyn ChatRouteSetter>> {
        self.0.set(setter)
    }
}

#[async_trait]
impl ChatRouteSetter for LateChatRoutes {
    async fn set_route(&self, thread: &ThreadId, pick: Route, options: FollowOptions) -> Result<(), PortError> {
        match self.0.get() {
            Some(setter) => setter.set_route(thread, pick, options).await,
            None => Err(PortError::Unavailable { capability: "route".into(), message: "the route service is not up yet".into() }),
        }
    }
}

impl Bound for LateChatRoutes {
    fn cell(&self) -> &'static str {
        "agent chat routes"
    }

    fn is_bound(&self) -> bool {
        self.0.get().is_some()
    }
}
