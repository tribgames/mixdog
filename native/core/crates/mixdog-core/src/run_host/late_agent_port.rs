use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use mixdog_tools::orch::agent::{AgentPort, AgentReply, AgentRequest};
use mixdog_tools::orch::util::PortError;

use super::late::Bound;

#[derive(Default)]
pub struct LateAgentPort(OnceLock<Arc<dyn AgentPort>>);

impl LateAgentPort {
    /// Binds the assembled runtime's port; a second bind is refused.
    pub fn bind(&self, port: Arc<dyn AgentPort>) -> Result<(), Arc<dyn AgentPort>> {
        self.0.set(port)
    }
}

#[async_trait]
impl AgentPort for LateAgentPort {
    async fn execute(&self, request: AgentRequest<'_>) -> Result<AgentReply, PortError> {
        self.0.get().expect("the agent port is bound before the server accepts").execute(request).await
    }
}

impl Bound for LateAgentPort {
    fn cell(&self) -> &'static str {
        "agent port"
    }

    fn is_bound(&self) -> bool {
        self.0.get().is_some()
    }
}
