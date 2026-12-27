//! A setup owner whose parts are built after the setup service: the route actions need the route service and the
//! built directory, and the setup service is composed (with every owner's action names) before either exists. The
//! service registers this cell by the names it will serve; the owner is bound once it is built.

use std::sync::Arc;
use std::sync::OnceLock;

use async_trait::async_trait;
use mixdog_core_api::CoreError;
use mixdog_core_api::CoreRequest;
use mixdog_core_api::Reply;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::Method;
use mixdog_core_api::service::Admit;
use mixdog_core_api::service::DomainService;
use mixdog_core_domains::domains::instructions::setup_actions::InstructionCalls;
use mixdog_core_ports::ports::setup_actions::SetupActions;
use mixdog_core_ports::ports::setup_actions::SetupCall;
use mixdog_core_session::session::route_setup::CoreCalls;
use mixdog_tools::orch::util::PortError;
use serde_json::Value;

use crate::compose_domains::LateDomains;

pub struct LateSetupActions {
    actions: &'static [&'static str],
    owner: OnceLock<Arc<dyn SetupActions>>,
}

impl LateSetupActions {
    pub fn new(actions: &'static [&'static str]) -> Arc<Self> {
        Arc::new(Self { actions, owner: OnceLock::new() })
    }

    /// Binds the built owner; a second bind is refused.
    pub fn bind(&self, owner: Arc<dyn SetupActions>) -> Result<(), &'static str> {
        self.owner.set(owner).map_err(|_| "setup actions")
    }
}

#[async_trait]
impl SetupActions for LateSetupActions {
    fn actions(&self) -> &'static [&'static str] {
        self.actions
    }

    async fn run(&self, call: &SetupCall<'_>) -> Result<Value, PortError> {
        match self.owner.get() {
            Some(owner) => owner.run(call).await,
            None => {
                Err(PortError::Unavailable { capability: "setup".to_owned(), message: format!("setup {} was called before its owner was bound", call.action) })
            }
        }
    }
}

/// The configure lane of the route actions (`CoreCalls`): one core method on another thread, over the registered services.
pub struct DomainCoreCalls(pub Arc<LateDomains>);

#[async_trait]
impl CoreCalls for DomainCoreCalls {
    async fn call(&self, method: &'static str, params: Value) -> Result<Value, CoreError> {
        self.0.call(method, params).await
    }
}

/// The harness text actions reach the instructions service, built after the setup service, the same way.
#[async_trait]
impl InstructionCalls for DomainCoreCalls {
    async fn call(&self, method: &'static str, params: Value) -> Result<Value, CoreError> {
        self.0.call(method, params).await
    }
}

/// The same lane as the service `DefinitionSetup` calls for Mixy's instructions. It is only called, never registered,
/// so it serves no methods of its own.
#[async_trait]
impl DomainService for DomainCoreCalls {
    fn methods(&self) -> &'static [&'static str] {
        &[]
    }

    async fn call(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        self.0.call(req.method.as_str(), req.params).await.map(Reply::Value)
    }

    fn notify(&self, _: Method, _: Value, _: ConnectionId) -> Admit {
        Admit::Accepted
    }
}
