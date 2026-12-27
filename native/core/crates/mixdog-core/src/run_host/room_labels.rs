//! [`RoomLabels`] over the agent catalog (`memberLabels` of `agent-room-records.ts`).

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_core_agents::agents::{AgentRow, is_contact};
use mixdog_core_base::rooms::ids::MIXY_AGENT_ID;
use mixdog_core_rooms::rooms::live::RoomLabels;
use mixdog_core_rooms::rooms::turn_host::MemberLabel;
use mixdog_js::js_trim;
use serde_json::Value;

use super::member_names::{DefinitionNames, agent_name};

/// What the lead's label says of Mixy.
const MIXY_DESCRIPTION: &str = "The user's main assistant.";

pub struct DefinitionLabels {
    names: Arc<DefinitionNames>,
}

impl DefinitionLabels {
    /// `names`: the process's one names map (a member without a row keeps the name it was last
    /// given).
    pub fn new(names: Arc<DefinitionNames>) -> Self {
        Self { names }
    }
}

/// `agentDescription(row)`: the row's description, else its definition's, each trimmed.
fn agent_description(row: &AgentRow) -> String {
    let own = js_trim(&row.description);
    if !own.is_empty() {
        return own.to_owned();
    }
    row.definition.as_ref().map(|definition| js_trim(&definition.description).to_owned()).unwrap_or_default()
}

#[async_trait]
impl RoomLabels for DefinitionLabels {
    async fn labels(&self, members: &[String]) -> Result<HashMap<String, MemberLabel>, String> {
        // `contactAgentRows(listAgents().catch(() => []), { includeDisabled: true })`.
        let listed = self.names.source().rows().await.unwrap_or_default();
        let rows: Vec<&AgentRow> = listed.iter().filter(|row| !row.fixed && is_contact(&row.id, row.kind.as_deref())).collect();
        let lead = if members.iter().any(|id| id == MIXY_AGENT_ID) { self.names.mixy_name().await } else { String::new() };
        let mut labels = HashMap::new();
        for id in members {
            let row = rows.iter().find(|row| row.id == *id).copied();
            let is_lead = id == MIXY_AGENT_ID;
            let row_name = match row {
                Some(row) => agent_name(row),
                None => self.names.known(id).unwrap_or_else(|| id.clone()),
            };
            let name = if is_lead { lead.clone() } else { row_name };
            if row.is_some() {
                self.names.remember(id, &name);
            }
            let description = if is_lead { MIXY_DESCRIPTION.to_owned() } else { row.map(agent_description).unwrap_or_default() };
            labels.insert(
                id.clone(),
                MemberLabel {
                    id: id.clone(),
                    name,
                    route: row.map_or(Value::Null, |row| row.route.clone()),
                    description,
                    disabled: row.is_some_and(|row| row.disabled),
                },
            );
        }
        Ok(labels)
    }
}
