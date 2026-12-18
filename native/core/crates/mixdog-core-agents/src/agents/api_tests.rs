//! The `agent/` methods as a connection calls them: a paired phone's calls are no-widen whatever they send, and a
//! standing allow is refused over remote access.

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use futures::FutureExt as _;
use mixdog_core_api::CoreError;
use mixdog_core_api::CoreRequest;
use mixdog_core_api::DomainService;
use mixdog_core_api::Reply;
use mixdog_core_api::call::CallContext;
use mixdog_core_api::ids::Method;
use mixdog_rt::{DurabilityIo, InLane, LaneToken as _};
use mixdog_tools::policy::FileGrantStore;
use serde_json::Value;
use serde_json::json;

use super::tests::writable;
use super::*;

struct Catalog;

#[async_trait]
impl ConnectorCatalog for Catalog {
    async fn installed(&self) -> Result<Vec<String>, String> {
        Ok(vec!["gmail".into()])
    }
    async fn tool_names(&self, _: &str) -> Result<Vec<String>, String> {
        Ok(vec!["send".into()])
    }
    fn connector_of(&self, server: &str) -> Option<String> {
        (server == "gmail").then(|| "gmail".to_owned())
    }
}

/// A catalog whose installed connectors change while a test runs.
struct Live(std::sync::Mutex<Vec<String>>);

#[async_trait]
impl ConnectorCatalog for Live {
    async fn installed(&self) -> Result<Vec<String>, String> {
        Ok(self.0.lock().unwrap().clone())
    }
    async fn tool_names(&self, _: &str) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    fn connector_of(&self, _: &str) -> Option<String> {
        None
    }
}

/// A catalog of one connector, `linear`, whose server connects no catalog connector the defaults would ask for.
struct Linear;

#[async_trait]
impl ConnectorCatalog for Linear {
    async fn installed(&self) -> Result<Vec<String>, String> {
        Ok(vec!["linear".into()])
    }
    async fn tool_names(&self, _: &str) -> Result<Vec<String>, String> {
        Ok(vec!["list_issues".into()])
    }
    fn connector_of(&self, _: &str) -> Option<String> {
        None
    }
}

const LINEAR_2_OFF: &[u8] = br#"{"connectors":{"off":["linear-2"]}}"#;
const LINEAR_TOOL: &str = "mcp__linear__list_issues";

/// A directory link: a junction on Windows (it needs no privilege), a symlink elsewhere.
fn link_dir(target: &Path, link: &Path) {
    #[cfg(windows)]
    {
        let made = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(link).arg(target).output().unwrap();
        assert!(made.status.success(), "mklink: {}", String::from_utf8_lossy(&made.stderr));
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
}

/// Ada, saved, whose policy switches off `linear-2`; with `linked`, her folder is then moved under `elsewhere` and linked
/// back. Answers her `agent.json`, and the connector switches and dispatch's policy over the same data folder.
async fn ada(agents: &Arc<AgentDefinitions>, elsewhere: Option<&Path>) -> (std::path::PathBuf, AgentConnectors, Arc<mixdog_mcp::permissions::ConnectorPolicy>) {
    agents.save(json!({ "name": "Ada", "body": "Body" }).as_object().unwrap()).await.unwrap();
    let data = dir_data(agents);
    let mut folder = data.join("agents").join("ada");
    if let Some(elsewhere) = elsewhere {
        let kept = elsewhere.join("ada");
        std::fs::rename(&folder, &kept).unwrap();
        link_dir(&kept, &folder);
        folder = kept;
    }
    write(&folder.join("agent.json"), LINEAR_2_OFF).unwrap();
    let connectors = AgentConnectors::new(agents.clone(), Arc::new(Linear));
    let tokens = mixdog_rt::testing::tokens();
    let io = mixdog_mcp::permissions::PolicyIo { maintenance: tokens.maintenance_io, interactive: tokens.interactive_io, durability: tokens.durability_io };
    (folder.join("agent.json"), connectors, mixdog_mcp::permissions::ConnectorPolicy::new(data, io))
}

/// #416: Ada's folder is a link into another tool's tree, whose policy switches off `linear-2`, which a start merged into
/// `linear` and recorded for that policy. Settings reads it as dispatch does: `linear` shows off and its tool reads
/// `disabled` in both; switching `linear` on from Settings writes that choice, and both then read it on.
#[tokio::test]
async fn settings_read_a_linked_policy_through_the_recorded_merges_as_dispatch_does() {
    use mixdog_mcp::permissions::Permission;
    let (_dir, agents) = writable(json!({})).await;
    let agents = Arc::new(agents);
    let elsewhere = tempfile::tempdir().unwrap();
    let (_, connectors, dispatch) = ada(&agents, Some(elsewhere.path())).await;
    write(&dir_data(&agents).join("connector-merge-pending.json"), br#"{"merged":[{"name":"linear","from":["linear","linear-2"]}]}"#).unwrap();

    dispatch.reload().await;
    assert_eq!(connectors.list("ada").await.unwrap(), json!([{ "id": "linear", "enabled": false }]));
    assert_eq!(connectors.tool_permission("ada", "linear", "list_issues").await.unwrap(), Permission::Disabled);
    assert_eq!(dispatch.permission("ada", LINEAR_TOOL), Permission::Disabled);

    connectors.set_enabled("ada", &json!("linear"), &json!(true), false).await.unwrap();
    dispatch.reload().await;
    assert_eq!(connectors.list("ada").await.unwrap(), json!([{ "id": "linear", "enabled": true }]));
    assert_eq!(connectors.tool_permission("ada", "linear", "list_issues").await.unwrap(), Permission::Auto);
    assert_eq!(dispatch.permission("ada", LINEAR_TOOL), Permission::Auto);
}

/// In an installation with no link, the zero-length merge record a cut 1.4.5 start left is not read: Settings shows Ada's
/// policy as v1.5.0 did, `linear` on beside the `linear-2` it switches off, as dispatch reads it, and switching `linear` off
/// saves that choice over her policy, nothing else.
#[tokio::test]
async fn without_a_link_settings_show_and_save_a_policy_whatever_the_merge_record_holds() {
    use mixdog_mcp::permissions::Permission;
    let (_dir, agents) = writable(json!({})).await;
    let agents = Arc::new(agents);
    let (file, connectors, dispatch) = ada(&agents, None).await;
    write(&dir_data(&agents).join("connector-merge-pending.json"), b"").unwrap();

    dispatch.reload().await;
    assert_eq!(connectors.list("ada").await.unwrap(), json!([{ "id": "linear", "enabled": true }]));
    assert_eq!(connectors.tool_permission("ada", "linear", "list_issues").await.unwrap(), Permission::Auto);
    assert_eq!(dispatch.permission("ada", LINEAR_TOOL), Permission::Auto);

    connectors.set_enabled("ada", &json!("linear"), &json!(false), false).await.unwrap();
    dispatch.reload().await;
    let stored: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(stored["connectors"], json!({ "off": ["linear", "linear-2"] }));
    assert_eq!(connectors.list("ada").await.unwrap(), json!([{ "id": "linear", "enabled": false }]));
    assert_eq!(dispatch.permission("ada", LINEAR_TOOL), Permission::Disabled);
}

/// #416: Ada's folder is a link into another tool's tree and the merge record parses but holds no valid group. Settings
/// shows her policy as dispatch enforces it, every connector off, and refuses an edit, saying why, rather than save a policy
/// derived from that view: her `agent.json` stays as it is.
#[tokio::test]
async fn settings_refuse_to_edit_a_linked_policy_while_the_merge_record_does_not_read() {
    use mixdog_mcp::permissions::Permission;
    let (_dir, agents) = writable(json!({})).await;
    let agents = Arc::new(agents);
    let elsewhere = tempfile::tempdir().unwrap();
    let (file, connectors, dispatch) = ada(&agents, Some(elsewhere.path())).await;
    write(&dir_data(&agents).join("connector-merge-pending.json"), br#"{"merged":[{"name":"linear","frum":["linear","linear-2"]}]}"#).unwrap();

    dispatch.reload().await;
    assert_eq!(connectors.list("ada").await.unwrap(), json!([{ "id": "linear", "enabled": false }]));
    assert_eq!(connectors.tool_permission("ada", "linear", "list_issues").await.unwrap(), Permission::Disabled);
    assert_eq!(dispatch.permission("ada", LINEAR_TOOL), Permission::Disabled);
    for enabled in [true, false] {
        let refusal = connectors.set_enabled("ada", &json!("linear"), &json!(enabled), false).await.unwrap_err();
        assert!(matches!(&refusal, AgentsError::Refused(message) if message == HELD_POLICY), "{refusal:?}");
    }
    assert_eq!(std::fs::read(&file).unwrap(), LINEAR_2_OFF);
}

#[tokio::test]
async fn a_connector_installed_while_an_edit_waits_is_not_enabled_by_migrating_a_legacy_policy() {
    let (_dir, agents) = writable(serde_json::json!({})).await;
    let agents = Arc::new(agents);
    agents.save(serde_json::json!({ "name": "Legacy", "body": "Body" }).as_object().unwrap()).await.unwrap();
    // A save refuses a legacy list; one only ever sits on disk.
    let data = dir_data(&agents);
    write(&data.join("agents/legacy/agent.json"), r#"{"connectors":["gmail"]}"#.as_bytes()).unwrap();
    let catalog = Arc::new(Live(std::sync::Mutex::new(vec!["gmail".into()])));
    let connectors = Arc::new(AgentConnectors::new(agents.clone(), catalog.clone()));
    // Another turn of the agent holds its queue; the edit starts behind it.
    let turn = lifecycle(&dir_data(&agents), "legacy").await;
    let edit = tokio::spawn({
        let connectors = connectors.clone();
        async move { connectors.set_enabled("legacy", &Value::String("gmail".into()), &Value::Bool(true), false).await }
    });
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    catalog.0.lock().unwrap().push("drive".into());
    drop(turn);
    edit.await.unwrap().unwrap();
    // `drive` was installed when the edit's turn came, and the legacy list never enabled it.
    let stored = agents.connector_policy("legacy").await.unwrap();
    assert!(stored.enabled("gmail"));
    assert!(!stored.enabled("drive"), "{:?}", stored.json());
}

// `unconstrained`: inside a tokio test the handle's oneshot would otherwise answer Pending once the task's coop budget is spent.
fn on_lane<R: Send + 'static>(job: impl FnOnce(&InLane<DurabilityIo>) -> R + Send + 'static) -> R {
    tokio::task::unconstrained(mixdog_rt::testing::tokens().durability_io.submit(&CancellationToken::new(), job).unwrap())
        .now_or_never()
        .expect("the test backend runs the job inline")
        .unwrap()
}

/// `std::fs::write`, through the statefile publication.
fn write(path: &Path, body: &[u8]) -> std::io::Result<()> {
    let (path, body) = (path.to_owned(), body.to_vec());
    on_lane(move |lane| mixdog_statefile::write_file(lane, &path, &body, &mixdog_statefile::Opts::default()).map(drop).map_err(std::io::Error::other))
}

fn dir_data(agents: &AgentDefinitions) -> std::path::PathBuf {
    agents.folders.data.clone()
}

async fn service() -> (tempfile::TempDir, AgentService) {
    let (dir, agents) = writable(json!({})).await;
    let agents = Arc::new(agents);
    agents.save(json!({ "name": "Ada", "body": "Body" }).as_object().unwrap()).await.unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let data = dir_data(&agents);
    let connectors = AgentConnectors::new(agents.clone(), Arc::new(Catalog));
    connectors.set_tool_permission("ada", &json!("gmail"), &json!("send"), &json!("needs_approval"), false).await.unwrap();
    let grants = FileGrantStore::with_clock(data.join("human-gate"), tokens.interactive_io, tokens.durability_io, Arc::new(|| 1));
    let service = AgentService::new(
        agents,
        connectors,
        AgentPermissions::new(grants),
        lifecycle_tests::quiet_lifecycle(),
        mixdog_core_base::support::testing::scopes(dir.path(), "agent").await,
    );
    (dir, service)
}

async fn call(service: &AgentService, method: &'static str, params: Value, relay: bool) -> Result<Value, CoreError> {
    let ctx = if relay {
        CallContext::connection(mixdog_core_api::ids::ConnectionId(1), mixdog_protocol::Origin::Relay, CancellationToken::new())
    } else {
        CallContext::internal("agents")
    };
    match service.call(CoreRequest { method: Method(method), params, op: None, ctx }).await? {
        Reply::Value(value) => Ok(value),
        other => panic!("not a value reply: {other:?}"),
    }
}

fn message(error: CoreError) -> String {
    match error {
        CoreError::DomainError { message, .. } => message.as_deref().unwrap_or("").to_owned(),
        other => panic!("not a domain error: {other:?}"),
    }
}

#[tokio::test]
async fn a_phone_cannot_create_a_standing_allow_over_remote_access() {
    let (_dir, service) = service().await;
    let params = json!({ "agentId": "ada", "action": "write", "mode": "allow" });
    let refused = call(&service, "agent/setAgentPermission", params, true).await.unwrap_err();
    assert_eq!(message(refused), "setAgentPermission cannot create a standing allow over remote access; use the desktop.");
}

#[tokio::test]
async fn browser_site_permission_cannot_be_blocked_but_can_be_allowed_and_reset_to_ask() {
    let (_dir, service) = service().await;
    let site = "browser_site:https://shop.example";
    let refused = call(&service, "agent/setAgentPermission", json!({ "agentId": "ada", "action": site, "mode": "block" }), false).await.unwrap_err();
    assert_eq!(message(refused), format!("{site} cannot be blocked"));
    let allowed = call(&service, "agent/setAgentPermission", json!({ "agentId": "ada", "action": site, "mode": "allow" }), false).await.unwrap();
    assert!(allowed.as_array().unwrap().iter().any(|row| row["action"] == site && row["mode"] == "allow"), "{allowed}");
    let reset = call(&service, "agent/setAgentPermission", json!({ "agentId": "ada", "action": site, "mode": "ask" }), false).await.unwrap();
    assert!(!reset.as_array().unwrap().iter().any(|row| row["action"] == site), "{reset}");
}

#[tokio::test]
async fn a_phone_call_is_no_widen_whatever_options_it_sends_and_the_desktops_is_not() {
    let (_dir, service) = service().await;
    let widen = json!({ "agentId": "ada", "connectorId": "gmail", "toolName": "send", "permission": "auto", "options": { "noWiden": false } });
    let refused = call(&service, "agent/setAgentConnectorToolPermission", widen.clone(), true).await.unwrap_err();
    assert!(!message(refused).is_empty());
    // The same widening from the desktop is allowed.
    call(&service, "agent/setAgentConnectorToolPermission", widen, false).await.unwrap();
    // A phone may narrow.
    let narrow = json!({ "agentId": "ada", "connectorId": "gmail", "toolName": "send", "permission": "disabled" });
    call(&service, "agent/setAgentConnectorToolPermission", narrow, true).await.unwrap();
}

#[tokio::test]
async fn a_definition_saved_through_the_service_can_be_read_back_and_deleted() {
    let (_dir, service) = service().await;
    let saved = call(&service, "agent/saveAgentDefinition", json!({ "payload": { "name": "Bea", "body": "Be kind" } }), false).await.unwrap();
    assert_eq!(saved["id"], "bea");
    let got = call(&service, "agent/getAgentDefinition", json!({ "agentId": "bea" }), false).await.unwrap();
    assert!(got.to_string().contains("Be kind"), "{got}");
    let missing_payload = call(&service, "agent/saveAgentDefinition", json!({}), false).await.unwrap_err();
    assert!(matches!(missing_payload, CoreError::InvalidParams { .. }));
}
