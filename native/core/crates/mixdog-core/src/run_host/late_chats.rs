use std::sync::Arc;

use mixdog_core_api::ids::ThreadId;
use mixdog_core_ports::ports::route::AgentChats;

use super::compose_parts::LateDirectory;
use super::late::Bound;

/// [`AgentChats`] of the directory once it is bound; before that a bot has no chats.
pub struct LateAgentChats(pub Arc<LateDirectory>);

impl AgentChats for LateAgentChats {
    fn chats_of(&self, agent_id: &str) -> Option<Vec<ThreadId>> {
        self.0.directory()?.chats_of(agent_id)
    }
}

impl Bound for LateAgentChats {
    fn cell(&self) -> &'static str {
        "agent chats"
    }

    fn is_bound(&self) -> bool {
        self.0.is_bound()
    }
}
