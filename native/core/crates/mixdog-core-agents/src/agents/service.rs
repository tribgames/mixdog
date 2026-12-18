//! The `agent/` domain service for the agent definitions and permissions: the definition reads
//! and edits of `workflow-agents-api/agent-editor.mjs`, the connector switches of
//! `agent-connectors.mjs` and the permission table and approval audit of `human-gate/store.mjs`.
//! The service claims exactly [`METHODS`]; the lead and home methods of `agent/` belong to the
//! service that owns Mixy's identity.
//!
//! A method's answer is what Node's action returns, `null` for none. A Node `Error` reaches the
//! caller as a domain error carrying its message.

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_core_api::CoreError;
use mixdog_core_api::CoreRequest;
use mixdog_core_api::DomainService;
use mixdog_core_api::Reply;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::Method;
use mixdog_core_api::service::Admit;
use mixdog_core_base::support::OpScopes;
use mixdog_core_config::workflow::ids::truthy;
use mixdog_core_rooms::rooms::home::Presence;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use super::AgentConnectors;
use super::AgentDefinitions;
use super::AgentGreetings;
use super::AgentHomeSessions;
use super::AgentsError;
use super::SaveOptions;
use super::edit;
use super::permissions::AgentPermissions;

const DOMAIN: &str = "agent";

pub const METHODS: &[&str] = &[
    "agent/agentDefinitionPresence",
    "agent/archivedAgentIdentities",
    "agent/getAgentDefinition",
    "agent/getAgentAvatarImage",
    "agent/saveAgentDefinition",
    "agent/deleteAgentDefinition",
    "agent/restoreAgentDefinition",
    "agent/resetAgentDefinition",
    "agent/purgeAgentDefinition",
    "agent/getAgentConnectors",
    "agent/getAgentAlwaysAllowedTools",
    "agent/getAgentConnectorTools",
    "agent/getAgentPermissions",
    "agent/setAgentConnectors",
    "agent/setAgentConnectorEnabled",
    "agent/setAgentConnectorToolPermission",
    "agent/setAgentPermission",
    "agent/recordAgentApprovalAudit",
];

/// What the desktop host did around the definition calls (`session-host-lifecycle.ts` `invokeCapability`): a deleted
/// agent's home thread is archived, a restored one's is brought back, and an agent a dialog saved is recorded as
/// greeted.
#[derive(Clone)]
pub struct AgentLifecycle {
    homes: AgentHomeSessions,
    greetings: AgentGreetings,
}

impl AgentLifecycle {
    pub fn new(homes: AgentHomeSessions, greetings: AgentGreetings) -> Self {
        Self { homes, greetings }
    }

    /// A catalog read (`listAgents`) was answered with `agents`: deletions that did not pass through the editor are
    /// reconciled and an agent a chat's setup tool just created greets the user. Neither holds the reply, and the two
    /// start together and run independently, as the two `void` calls of Node's `invokeCapability` do: neither waits for
    /// the other, and a failure of one does not stop the other.
    pub fn listed(&self, agents: Value) {
        let homes = self.homes.clone();
        drop(mixdog_rt::spawn("agent-home-reconcile", mixdog_rt::TaskClass::Work, async move {
            if let Err(error) = homes.reconcile().await {
                tracing::warn!("[mixdog-session] Could not archive the threads of removed agents: {error:?}");
            }
        }));
        let greetings = self.greetings.clone();
        drop(mixdog_rt::spawn("agent-greetings-reconcile", mixdog_rt::TaskClass::Work, async move {
            if let Err(error) = greetings.reconcile(&agents).await {
                tracing::warn!("[mixdog-session] Could not check for new agents: {error:?}");
            }
        }));
    }

    /// A deleted agent's home thread is archived by its fixed id once the definition is proven gone on disk. It does
    /// not hold the reply (`void this.retireAgentHomes(...)`).
    fn retire_later(&self, agent_id: &str) {
        let homes = self.homes.clone();
        let ids = vec![agent_id.to_owned()];
        drop(mixdog_rt::spawn("agent-home-retire", mixdog_rt::TaskClass::Work, async move {
            if let Err(error) = homes.retire(&ids).await {
                tracing::warn!("[mixdog-session] Could not archive the threads of removed agents: {error:?}");
            }
        }));
    }
}

/// Every agent whose purge a crash cut off (its `.purging` marker with the definition archived or gone) is purged again,
/// one at a time as a purge of the id: its routines go, then its folder and route. One failing does not stop the rest.
pub(super) async fn finish_unfinished_purges(agents: &AgentDefinitions) {
    let ids = match agents.job(edit::unfinished_purges).await {
        Ok(ids) => ids,
        Err(error) => {
            tracing::warn!("[mixdog-agents] Could not look for unfinished agent purges: {error:?}");
            return;
        }
    };
    for id in ids {
        if let Err(error) = agents.purge(&id).await {
            tracing::warn!("[mixdog-agents] Could not finish the purge of agent \"{id}\": {error}");
        }
    }
}

pub struct AgentService {
    agents: Arc<AgentDefinitions>,
    connectors: AgentConnectors,
    permissions: AgentPermissions,
    lifecycle: AgentLifecycle,
    ops: OpScopes,
}

fn invalid(path: &str, expected: &str) -> CoreError {
    CoreError::InvalidParams { path: path.into(), expected: expected.into() }
}

fn failed(error: AgentsError) -> CoreError {
    match error {
        AgentsError::Lane(error) => error,
        other => CoreError::DomainError { domain: DOMAIN.into(), code: None, message: Some(other.to_string().into()), detail: None },
    }
}

fn text<'a>(params: &'a Value, key: &str) -> Result<&'a str, CoreError> {
    params.get(key).and_then(Value::as_str).ok_or_else(|| invalid(&format!("params.{key}"), "string"))
}

/// `Array.isArray(ids) ? ids.filter((id) => typeof id === 'string') : []`.
fn ids(params: &Value) -> Vec<String> {
    params.get("agentIds").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
}

fn presence_text(presence: Presence) -> &'static str {
    match presence {
        Presence::Present => "present",
        Presence::Deleted => "deleted",
        Presence::Unknown => "unknown",
    }
}

/// `options?.noWiden` as the editor and the connector writers read it: any truthy value.
fn no_widen(params: &Value) -> bool {
    truthy(params.get("options").and_then(|options| options.get("noWiden")))
}

impl AgentService {
    /// Starting the domain finishes the purges a crash cut short (`finishUnfinishedPurges` at the session runtime's
    /// boot), once and off the caller's path.
    pub fn new(agents: Arc<AgentDefinitions>, connectors: AgentConnectors, permissions: AgentPermissions, lifecycle: AgentLifecycle, ops: OpScopes) -> Self {
        let boot = agents.clone();
        drop(mixdog_rt::spawn("agent-finish-purges", mixdog_rt::TaskClass::Work, async move { finish_unfinished_purges(&boot).await }));
        Self { agents, connectors, permissions, lifecycle, ops }
    }

    /// `relay`: a paired phone's call. Node's host marked its authority writes no-widen whatever the phone sent
    /// (`remote-authority.ts` `remoteCapabilityArgs`: the phone cannot pass its own options, the arity forbids them) and
    /// refused a standing allow (`remote-methods.ts` `assertRemoteCapabilityCall`).
    async fn dispatch(&self, method: &str, params: &Value, relay: bool) -> Result<Value, CoreError> {
        let arg = |key: &str| params.get(key).unwrap_or(&Value::Null);
        let no_widen = |params: &Value| relay || no_widen(params);
        match method {
            "agent/agentDefinitionPresence" => {
                let wanted = ids(params);
                let found = self.agents.presence(&wanted).await.map_err(failed)?;
                let mut out = Map::new();
                for id in wanted {
                    let shown = found.get(&id).copied().map_or("unknown", presence_text);
                    out.insert(id, json!(shown));
                }
                Ok(Value::Object(out))
            }
            "agent/archivedAgentIdentities" => {
                let mut out = Map::new();
                for id in ids(params) {
                    let who = self.agents.archived_identity(&id).await.map_err(failed)?;
                    out.insert(id, who.map_or(Value::Null, |who| json!({ "name": who.name, "avatar": who.avatar })));
                }
                Ok(Value::Object(out))
            }
            "agent/getAgentDefinition" => self.agents.get(text(params, "agentId")?).await.map_err(failed),
            "agent/getAgentAvatarImage" => self.agents.avatar_image(text(params, "agentId")?).await.map_err(failed),
            "agent/saveAgentDefinition" => {
                let payload = params.get("payload").and_then(Value::as_object).ok_or_else(|| invalid("params.payload", "object"))?;
                let options = SaveOptions { no_widen: no_widen(params) };
                // The dialog that saved it greets it (or it already existed).
                let saved = self
                    .lifecycle
                    .greetings
                    .saving(self.agents.save_with(payload, options), |saved| saved.get("id").and_then(Value::as_str).map(str::to_owned))
                    .await
                    .map_err(failed)?;
                Ok(saved)
            }
            "agent/deleteAgentDefinition" => {
                let deleted = self.agents.delete(text(params, "agentId")?).await.map_err(failed)?;
                if let Some(id) = deleted.get("id").and_then(Value::as_str) {
                    self.lifecycle.retire_later(id);
                }
                Ok(deleted)
            }
            "agent/restoreAgentDefinition" => {
                let restored = self.agents.restore(text(params, "agentId")?).await.map_err(failed)?;
                // Its chat is back (out of the archive, writable) before the reply.
                if let Some(id) = restored.get("id").and_then(Value::as_str) {
                    self.lifecycle.homes.restore(id).await?;
                }
                Ok(restored)
            }
            "agent/purgeAgentDefinition" => self.agents.purge(text(params, "agentId")?).await.map_err(failed),
            "agent/getAgentConnectors" => self.connectors.list(text(params, "agentId")?).await.map_err(failed),
            "agent/getAgentAlwaysAllowedTools" => self.connectors.always_allowed(text(params, "agentId")?).await.map_err(failed),
            "agent/getAgentConnectorTools" => self.connectors.tools(text(params, "agentId")?).await.map_err(failed),
            "agent/getAgentPermissions" => self.permissions.table(arg("agentId")).await.map_err(failed),
            "agent/setAgentConnectors" => self.connectors.set(text(params, "agentId")?, arg("connectors"), no_widen(params)).await.map_err(failed),
            "agent/setAgentConnectorEnabled" => {
                self.connectors.set_enabled(text(params, "agentId")?, arg("connectorId"), arg("enabled"), no_widen(params)).await.map_err(failed)
            }
            "agent/setAgentConnectorToolPermission" => self
                .connectors
                .set_tool_permission(text(params, "agentId")?, arg("connectorId"), arg("toolName"), arg("permission"), no_widen(params))
                .await
                .map_err(failed),
            "agent/setAgentPermission" => {
                if relay && arg("mode") == "allow" {
                    return Err(CoreError::DomainError {
                        domain: DOMAIN.into(),
                        code: None,
                        message: Some("setAgentPermission cannot create a standing allow over remote access; use the desktop.".into()),
                        detail: None,
                    });
                }
                // The permission store judges `noWiden` strictly: only `true` counts.
                let strict = relay || params.get("options").and_then(|options| options.get("noWiden")) == Some(&Value::Bool(true));
                self.permissions.set(arg("agentId"), arg("action"), arg("mode"), strict).await.map_err(failed)
            }
            "agent/recordAgentApprovalAudit" => self.permissions.record_audit(arg("agentId"), arg("action"), arg("decision")).await.map_err(failed),
            other => Err(mixdog_core_base::support::wrong_method(DOMAIN, other)),
        }
    }
}

#[async_trait]
impl DomainService for AgentService {
    fn methods(&self) -> &'static [&'static str] {
        METHODS
    }

    async fn call(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        if req.method.as_str() == "agent/resetAgentDefinition" {
            let agent_id = text(&req.params, "agentId")?.to_owned();
            let agents = self.agents.clone();
            let replay_agents = self.agents.clone();
            let replay_id = agent_id.clone();
            return self
                .ops
                .run(
                    &req,
                    None,
                    move || async move { agents.reset(&agent_id).await.map_err(failed) },
                    move || async move { replay_agents.get(&replay_id).await.map_err(failed) },
                )
                .await;
        }
        let relay = req.ctx.origin == mixdog_protocol::Origin::Relay;
        Ok(Reply::Value(self.dispatch(req.method.as_str(), &req.params, relay).await?))
    }

    fn notify(&self, _method: Method, _params: Value, _from: ConnectionId) -> Admit {
        Admit::Accepted
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use mixdog_tools::policy::FileGrantStore;
    use serde_json::json;

    use super::*;
    use crate::agents::tests::writable;

    #[tokio::test]
    async fn starting_the_domain_finishes_a_purge_a_crash_cut_off() {
        let (dir, agents) = writable(json!({})).await;
        let agents = Arc::new(agents);
        let data = dir.path().join("data");
        let cut = data.join("agents/cut");
        std::fs::create_dir_all(&cut).unwrap();
        std::fs::write(cut.join(".purging"), "purging\n").unwrap();
        std::fs::write(cut.join("AGENT.md.archived"), "---\nname: Cut\n---\n\nBody\n").unwrap();
        std::fs::write(cut.join(".deleted"), "deleted\n").unwrap();
        // A marker beside a live definition is not a purge to finish.
        let live = data.join("agents/live");
        std::fs::create_dir_all(&live).unwrap();
        std::fs::write(live.join(".purging"), "purging\n").unwrap();
        std::fs::write(live.join("AGENT.md"), "---\nname: Live\n---\n\nBody\n").unwrap();
        let tokens = mixdog_rt::testing::tokens();
        let connectors = AgentConnectors::new(agents.clone(), Arc::new(NoCatalog));
        let grants = FileGrantStore::with_clock(data.join("human-gate"), tokens.interactive_io, tokens.durability_io, Arc::new(|| 1));
        let _service = AgentService::new(
            agents,
            connectors,
            AgentPermissions::new(grants),
            crate::agents::lifecycle_tests::quiet_lifecycle(),
            mixdog_core_base::support::testing::scopes(dir.path(), "agent").await,
        );
        let started = std::time::Instant::now();
        while cut.exists() && started.elapsed() < std::time::Duration::from_secs(10) {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(!cut.exists(), "the marked folder is gone");
        assert!(live.join("AGENT.md").exists(), "a live agent is left alone");
    }

    #[tokio::test]
    async fn reset_agent_definition_replays_same_op_without_erasing_later_edit() {
        let (dir, agents) = writable(json!({})).await;
        let shipped = dir.path().join("shipped/agents/worker");
        let user = dir.path().join("data/agents/worker");
        std::fs::create_dir_all(&shipped).unwrap();
        std::fs::create_dir_all(&user).unwrap();
        std::fs::write(shipped.join("AGENT.md"), "---\nname: Worker\n---\n\nShipped body.\n").unwrap();
        std::fs::write(user.join("AGENT.md"), "---\nname: Worker\n---\n\nFirst override.\n").unwrap();
        let agents = Arc::new(agents);
        let tokens = mixdog_rt::testing::tokens();
        let connectors = AgentConnectors::new(agents.clone(), Arc::new(NoCatalog));
        let grants = FileGrantStore::with_clock(dir.path().join("data/human-gate"), tokens.interactive_io, tokens.durability_io, Arc::new(|| 1));
        let service = AgentService::new(
            agents,
            connectors,
            AgentPermissions::new(grants),
            crate::agents::lifecycle_tests::quiet_lifecycle(),
            mixdog_core_base::support::testing::scopes(dir.path(), "agent").await,
        );

        let missing_op = mixdog_core_base::support::testing::value(
            &service,
            mixdog_core_base::support::testing::request("agent/resetAgentDefinition", json!({ "agentId": "worker" }), None),
        )
        .await
        .unwrap_err();
        assert!(matches!(missing_op, CoreError::OpIdRequired), "{missing_op:?}");
        assert!(user.join("AGENT.md").exists());

        let params = mixdog_core_base::support::testing::with_op(json!({ "agentId": "worker" }), 11);
        let first = mixdog_core_base::support::testing::value(
            &service,
            mixdog_core_base::support::testing::request("agent/resetAgentDefinition", params.clone(), Some(11)),
        )
        .await
        .unwrap();
        assert!(first["body"].as_str().unwrap_or_default().contains("Shipped body."), "{first}");
        assert!(!user.exists());

        std::fs::create_dir_all(&user).unwrap();
        std::fs::write(user.join("AGENT.md"), "---\nname: Worker\n---\n\nLater edit.\n").unwrap();
        let replay = mixdog_core_base::support::testing::value(
            &service,
            mixdog_core_base::support::testing::request("agent/resetAgentDefinition", params, Some(11)),
        )
        .await
        .unwrap();
        assert_eq!(replay, first);
        assert!(std::fs::read_to_string(user.join("AGENT.md")).unwrap().contains("Later edit."));
    }

    struct NoCatalog;

    #[async_trait]
    impl crate::agents::ConnectorCatalog for NoCatalog {
        async fn installed(&self) -> Result<Vec<String>, String> {
            Ok(Vec::new())
        }
        async fn tool_names(&self, _: &str) -> Result<Vec<String>, String> {
            Ok(Vec::new())
        }
        fn connector_of(&self, _: &str) -> Option<String> {
            None
        }
    }
}
