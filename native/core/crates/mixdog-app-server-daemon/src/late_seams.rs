use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use mixdog_core::run_host::late::Bound;
use mixdog_core_agents::agents::AgentEvidence;
use mixdog_core_api::CallContext;
use mixdog_core_api::CoreError;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_base::ops::{OpGate, ThreadOpGates};
use mixdog_core_config::config::DEFAULT_MIXY_NAME;

use crate::compose_mcp::SessionFacts;

/// The thread scope's op gates, bound to the directory's `ThreadOps`.
#[derive(Default)]
pub struct LateThreadGates(OnceLock<Arc<dyn ThreadOpGates>>);

impl LateThreadGates {
    /// Binds the gates; a second bind is refused.
    pub fn bind(&self, gates: Arc<dyn ThreadOpGates>) -> Result<(), Arc<dyn ThreadOpGates>> {
        self.0.set(gates)
    }
}

#[async_trait]
impl ThreadOpGates for LateThreadGates {
    async fn gate(&self, thread: &ThreadId, ctx: &CallContext) -> Result<OpGate, CoreError> {
        match self.0.get() {
            Some(gates) => gates.gate(thread, ctx).await,
            None => Err(CoreError::ThreadNotFound { thread_id: thread.clone() }),
        }
    }
}

/// `AgentSeams.evidence`, bound to `SessionAgentEvidence`.
#[derive(Default)]
pub struct LateAgentEvidence(OnceLock<Arc<dyn AgentEvidence>>);

impl LateAgentEvidence {
    /// Binds the evidence; a second bind is refused.
    pub fn bind(&self, evidence: Arc<dyn AgentEvidence>) -> Result<(), Arc<dyn AgentEvidence>> {
        self.0.set(evidence)
    }
}

#[async_trait]
impl AgentEvidence for LateAgentEvidence {
    /// Unbound, no home thread can be read, and Node's evidence of an unreadable thread is none.
    async fn home_greeted(&self, agent_id: &str) -> bool {
        match self.0.get() {
            Some(evidence) => evidence.home_greeted(agent_id).await,
            None => false,
        }
    }

    async fn home_chatted(&self, agent_id: &str) -> Result<bool, String> {
        match self.0.get() {
            Some(evidence) => evidence.home_chatted(agent_id).await,
            None => Err("the session layer is not up yet".to_owned()),
        }
    }

    async fn home_thread_route(&self, agent_id: &str) -> Option<serde_json::Value> {
        match self.0.get() {
            Some(evidence) => evidence.home_thread_route(agent_id).await,
            None => None,
        }
    }

    /// Unbound, the routines cannot be read, which is this method's error.
    async fn mixy_owns_routines(&self) -> Result<bool, String> {
        match self.0.get() {
            Some(evidence) => evidence.mixy_owns_routines().await,
            None => Err("the session layer is not up yet".to_owned()),
        }
    }
}

/// `SetupSeams.facts`, bound to `SessionSetupFacts`.
#[derive(Default)]
pub struct LateSessionFacts(OnceLock<Arc<dyn SessionFacts>>);

impl LateSessionFacts {
    /// Binds the facts; a second bind is refused.
    pub fn bind(&self, facts: Arc<dyn SessionFacts>) -> Result<(), Arc<dyn SessionFacts>> {
        self.0.set(facts)
    }
}

#[async_trait]
impl SessionFacts for LateSessionFacts {
    /// Unbound, there is no session record, which `SessionSetupFacts` answers as coding mode.
    async fn agent_mode(&self, thread: &ThreadId) -> bool {
        match self.0.get() {
            Some(facts) => facts.agent_mode(thread).await,
            None => false,
        }
    }

    /// Unbound, the identity cannot be read: the unrenamed default, as an unreadable manifest is.
    async fn mixy_name(&self) -> String {
        match self.0.get() {
            Some(facts) => facts.mixy_name().await,
            None => DEFAULT_MIXY_NAME.to_owned(),
        }
    }

    async fn settings_reach_session(&self, thread: &ThreadId) -> bool {
        match self.0.get() {
            Some(facts) => facts.settings_reach_session(thread).await,
            None => false,
        }
    }
}

macro_rules! late_bound {
    ($cell:ty, $name:literal) => {
        impl Bound for $cell {
            fn cell(&self) -> &'static str {
                $name
            }

            fn is_bound(&self) -> bool {
                self.0.get().is_some()
            }
        }
    };
}
pub(crate) use late_bound;

late_bound!(LateThreadGates, "thread op gates");
late_bound!(LateAgentEvidence, "agent evidence");
late_bound!(LateSessionFacts, "session facts");
