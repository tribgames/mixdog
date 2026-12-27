use std::sync::Arc;

use mixdog_core_config::config::Config;
use mixdog_core_ports::ports::domain_sessions::Obj;
use mixdog_core_run::run_host::route_chain::BotRoutes;
use mixdog_core_session::session::route_session::RouteConfig;

use super::turn_inputs::BotRouteStore;

pub struct ConfigRouteConfig {
    config: Config,
    bots: Arc<BotRouteStore>,
}

impl ConfigRouteConfig {
    pub fn new(config: Config, bots: Arc<BotRouteStore>) -> Self {
        Self { config, bots }
    }
}

impl RouteConfig for ConfigRouteConfig {
    fn agent_config(&self) -> Obj {
        self.config.agent()
    }

    fn bots(&self) -> &(dyn BotRoutes + Send + Sync) {
        &*self.bots
    }
}
