//! The connector permission lookups: the permission each agent has for each tool under its policy files, and whether a project's
//! paths have a tool's connector switched off; and a call's dispatch over them and the hook bus, as the daemon composes it.
#![allow(clippy::disallowed_methods, reason = "test fixtures write policy files directly")]

use std::path::Path;
use std::sync::Arc;

use mixdog_mcp::permissions::ConnectorPolicy;
use mixdog_mcp::permissions::PolicyIo;
use serde_json::json;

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

/// A merge record that parses but whose one group has no `from`; [`LINEAR_RECORD`] repaired, of the same size.
const MISSHAPEN_RECORD: &str = r#"{"merged":[{"name":"linear","frum":["linear","linear-2"]}]}"#;
const LINEAR_RECORD: &str = r#"{"merged":[{"name":"linear","from":["linear","linear-2"]}]}"#;

/// Writes `text` over the file at `path`, of the same size, and gives the file back its modification time, so a check of
/// size and mtime sees no change.
fn repair_in_place(path: &Path, text: &str) {
    let meta = std::fs::metadata(path).unwrap();
    assert_eq!(meta.len(), text.len() as u64, "the repair keeps the size");
    std::fs::write(path, text).unwrap();
    std::fs::File::options().write(true).open(path).unwrap().set_modified(meta.modified().unwrap()).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_damaged_policy_is_kept_aside_and_its_good_copy_restored_but_without_one_it_stays() {
    let tokens = mixdog_rt::testing::tokens();
    let io = PolicyIo { maintenance: tokens.maintenance_io, interactive: tokens.interactive_io, durability: tokens.durability_io };
    let good = r#"{"connectors":{"off":["gmail"]}}"#;
    let dir = tempfile::tempdir().unwrap();
    let agent = dir.path().join("agents").join("worker");
    std::fs::create_dir_all(&agent).unwrap();
    std::fs::write(agent.join("agent.json"), r#"{"connectors":"#).unwrap();
    std::fs::write(agent.join("agent.json.bak"), good).unwrap();
    let policy = ConnectorPolicy::new(dir.path().to_path_buf(), io);
    policy.reload().await;
    assert_eq!(policy.permission("worker", "mcp__gmail__read").name(), "disabled");
    assert_eq!(std::fs::read_to_string(agent.join("agent.json")).unwrap(), good);
    let aside: Vec<_> = std::fs::read_dir(&agent).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().contains(".corrupt-")).collect();
    assert_eq!(aside.len(), 1);
    assert_eq!(std::fs::read_to_string(aside[0].path()).unwrap(), r#"{"connectors":"#);

    let lone = tempfile::tempdir().unwrap();
    let agent = lone.path().join("agents").join("worker");
    std::fs::create_dir_all(&agent).unwrap();
    std::fs::write(agent.join("agent.json"), "{").unwrap();
    let policy = ConnectorPolicy::new(lone.path().to_path_buf(), io);
    policy.reload().await;
    assert_eq!(policy.permission("worker", "mcp__gmail__read").name(), "disabled");
    assert_eq!(std::fs::read_to_string(agent.join("agent.json")).unwrap(), "{", "kept in place: moving it would read as no policy");
}

/// #416: an agent's folder is a link into another tool's tree, where its `agent.json` is damaged beside a good `.bak`. The
/// daemon's load reads the policy where it is: nothing there is renamed, restored or locked, the link still points where it
/// did, and the good copy's restriction applies, no more.
#[tokio::test(flavor = "multi_thread")]
async fn a_policy_reached_through_a_link_is_read_in_place() {
    let tokens = mixdog_rt::testing::tokens();
    let io = PolicyIo { maintenance: tokens.maintenance_io, interactive: tokens.interactive_io, durability: tokens.durability_io };
    let dir = tempfile::tempdir().unwrap();
    let other = dir.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("agent.json"), r#"{"connectors":"#).unwrap();
    std::fs::write(other.join("agent.json.bak"), r#"{"connectors":{"off":["gmail"]}}"#).unwrap();
    let data = dir.path().join("data");
    let link = data.join("agents").join("worker");
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    #[cfg(windows)]
    {
        let made = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(&link).arg(&other).output().unwrap();
        assert!(made.status.success(), "mklink: {}", String::from_utf8_lossy(&made.stderr));
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(&other, &link).unwrap();
    let pointed = std::fs::read_link(&link).unwrap();

    let policy = ConnectorPolicy::new(data, io);
    policy.reload().await;

    assert_eq!(policy.permission("worker", "mcp__gmail__read").name(), "disabled");
    assert_eq!(policy.permission("worker", "mcp__outbox__say").name(), "auto");
    let mut names: Vec<String> = std::fs::read_dir(&other).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    assert_eq!(names, ["agent.json", "agent.json.bak"]);
    assert_eq!(std::fs::read_to_string(other.join("agent.json")).unwrap(), r#"{"connectors":"#);
    assert_eq!(std::fs::read_to_string(other.join("agent.json.bak")).unwrap(), r#"{"connectors":{"off":["gmail"]}}"#);
    assert_eq!(std::fs::read_link(&link).unwrap(), pointed);
}

const LINEAR: &str = "mcp__linear__list_issues";
const LINEAR_2: &str = "mcp__linear-2__list_issues";
const GMAIL: &str = "mcp__gmail__read";

/// `{ "projects": { <root>: { off } } }`.
fn project_policy(root: &Path, off: &[&str]) -> String {
    let mut projects = serde_json::Map::new();
    projects.insert(root.to_string_lossy().into_owned(), json!({ "off": off }));
    json!({ "projects": projects }).to_string()
}

/// In an installation with no link, the zero-length `connector-merge-pending.json` a 1.4.5 start left when it was cut is
/// never read: every policy was rewritten by the migration and reads as v1.5.0 reads it. `worker` has `linear-2` off and
/// nothing else, an agent without a policy has every connector, and so does the project but for `linear-2`.
#[tokio::test(flavor = "multi_thread")]
async fn without_a_link_a_damaged_merge_record_changes_no_policy() {
    let tokens = mixdog_rt::testing::tokens();
    let io = PolicyIo { maintenance: tokens.maintenance_io, interactive: tokens.interactive_io, durability: tokens.durability_io };
    let dir = tempfile::tempdir().unwrap();
    let worker = dir.path().join("agents").join("worker");
    std::fs::create_dir_all(&worker).unwrap();
    std::fs::create_dir_all(dir.path().join("agents").join("free")).unwrap();
    std::fs::write(worker.join("agent.json"), r#"{"connectors":{"off":["linear-2"]}}"#).unwrap();
    let root = dir.path().join("ws");
    std::fs::write(dir.path().join("project-connectors.json"), project_policy(&root, &["linear-2"])).unwrap();
    std::fs::write(dir.path().join("connector-merge-pending.json"), "").unwrap();
    let paths = [root];
    let policy = ConnectorPolicy::new(dir.path().to_path_buf(), io);

    policy.reload().await;
    policy.refresh("worker", Some(LINEAR)).await;

    assert_eq!(policy.permission("worker", LINEAR_2).name(), "disabled");
    assert_eq!(policy.permission("worker", LINEAR).name(), "auto");
    assert_eq!(policy.permission("worker", GMAIL).name(), "auto");
    assert_eq!(policy.permission("free", GMAIL).name(), "auto");
    assert!(policy.project_disabled(&paths, LINEAR_2));
    assert!(!policy.project_disabled(&paths, LINEAR));
    assert!(!policy.project_disabled(&paths, GMAIL));
}

/// #416: `held`'s folder is a link into another tool's tree, whose policy switches off `linear-2`, which a 1.4.5 start
/// merged into `linear`, and the merge record parses but holds no valid group (`frum`). That agent alone fails closed, no
/// connector on for it, while `worker`, whose policy the migration rewrote, and `free`, which has none, read as they are;
/// on Unix the project policy is a link too, and the project it names has every connector off. The record is then
/// repaired with neither its size nor its mtime moving: the next refresh reads it again, and `held` (and the project)
/// has `linear` off and the rest on.
#[tokio::test(flavor = "multi_thread")]
async fn a_linked_policy_fails_closed_alone_while_the_merge_record_does_not_read() {
    let tokens = mixdog_rt::testing::tokens();
    let io = PolicyIo { maintenance: tokens.maintenance_io, interactive: tokens.interactive_io, durability: tokens.durability_io };
    let dir = tempfile::tempdir().unwrap();
    let (data, other) = (dir.path().join("data"), dir.path().join("other"));
    std::fs::create_dir_all(other.join("held")).unwrap();
    std::fs::write(other.join("held").join("agent.json"), r#"{"connectors":{"off":["linear-2"]}}"#).unwrap();
    std::fs::create_dir_all(data.join("agents").join("worker")).unwrap();
    std::fs::create_dir_all(data.join("agents").join("free")).unwrap();
    std::fs::write(data.join("agents").join("worker").join("agent.json"), r#"{"connectors":{"off":["linear-2"]}}"#).unwrap();
    link_dir(&other.join("held"), &data.join("agents").join("held"));
    let (root, elsewhere) = (dir.path().join("ws"), [dir.path().join("elsewhere")]);
    #[cfg(unix)]
    {
        std::fs::write(other.join("projects.json"), project_policy(&root, &["linear-2"])).unwrap();
        std::os::unix::fs::symlink(other.join("projects.json"), data.join("project-connectors.json")).unwrap();
    }
    let record = data.join("connector-merge-pending.json");
    std::fs::write(&record, MISSHAPEN_RECORD).unwrap();
    let paths = [root];
    let policy = ConnectorPolicy::new(data.clone(), io);

    policy.reload().await;
    assert_eq!(policy.permission("held", LINEAR).name(), "disabled");
    assert_eq!(policy.permission("held", GMAIL).name(), "disabled");
    assert_eq!(policy.permission("worker", LINEAR_2).name(), "disabled");
    assert_eq!(policy.permission("worker", LINEAR).name(), "auto");
    assert_eq!(policy.permission("worker", GMAIL).name(), "auto");
    assert_eq!(policy.permission("free", GMAIL).name(), "auto");
    assert_eq!(policy.project_disabled(&paths, GMAIL), cfg!(unix));
    assert!(!policy.project_disabled(&elsewhere, GMAIL));

    repair_in_place(&record, LINEAR_RECORD);
    policy.refresh("held", Some(LINEAR)).await;
    assert_eq!(policy.permission("held", LINEAR).name(), "disabled");
    assert_eq!(policy.permission("held", GMAIL).name(), "auto");
    assert_eq!(policy.project_disabled(&paths, LINEAR), cfg!(unix));
    assert!(!policy.project_disabled(&paths, GMAIL));
    assert_eq!(std::fs::read_to_string(other.join("held").join("agent.json")).unwrap(), r#"{"connectors":{"off":["linear-2"]}}"#);
}

/// Node stat-checks the policy files on every read (`cachedRead`): a policy saved after the start load, by any
/// writer, is what the refresh before the next connector call (or at a turn start) answers; one switched back on is
/// on again. A call of a tool that is no connector tool reads nothing, as Node reads the files for an MCP name alone.
#[tokio::test(flavor = "multi_thread")]
async fn a_policy_saved_after_the_start_load_is_read_at_the_next_refresh() {
    let tokens = mixdog_rt::testing::tokens();
    let io = PolicyIo { maintenance: tokens.maintenance_io, interactive: tokens.interactive_io, durability: tokens.durability_io };
    let dir = tempfile::tempdir().unwrap();
    let agent = dir.path().join("agents").join("worker");
    std::fs::create_dir_all(&agent).unwrap();
    let policy = ConnectorPolicy::new(dir.path().to_path_buf(), io);
    policy.reload().await;
    let tool = "mcp__outbox__say";
    assert_eq!(policy.permission("worker", tool).name(), "auto");
    // Each save has a size of its own, so its stamp moves however coarse the file times are.
    for (connectors, expected) in
        [(r#"{"tools":{"outbox":{"say":"needs_approval"}}}"#, "needs_approval"), (r#"{"off":["outbox"]}"#, "disabled"), (r#"{"off":[]}"#, "auto")]
    {
        std::fs::write(agent.join("agent.json"), format!(r#"{{"connectors":{connectors}}}"#)).unwrap();
        policy.refresh("worker", Some(tool)).await;
        assert_eq!(policy.permission("worker", tool).name(), expected, "after saving {connectors}");
    }
    std::fs::write(agent.join("agent.json"), r#"{"connectors":{"off":["outbox","other"]}}"#).unwrap();
    policy.refresh("worker", Some("read")).await;
    assert_eq!(policy.permission("worker", tool).name(), "auto", "a call of a built-in tool reads no policy");
    let later = dir.path().join("agents").join("later");
    std::fs::create_dir_all(&later).unwrap();
    std::fs::write(later.join("agent.json"), r#"{"connectors":{"off":["outbox"]}}"#).unwrap();
    policy.refresh("later", None).await;
    assert_eq!(policy.permission("later", tool).name(), "disabled", "an agent made after the start load");

    let root = dir.path().join("ws");
    let paths = [root.clone()];
    assert!(!policy.project_disabled(&paths, tool));
    let mut projects = serde_json::Map::new();
    projects.insert(root.to_string_lossy().into_owned(), json!({ "off": ["outbox"] }));
    std::fs::write(dir.path().join("project-connectors.json"), json!({ "projects": projects }).to_string()).unwrap();
    policy.refresh("", Some(tool)).await;
    assert!(policy.project_disabled(&paths, tool), "the project switched the connector off");
}

/// Node reads `serverConnector` and the tool's server as the servers are when the call is judged: a catalog connector's
/// high-risk tool asks once its server is connected, and a name the resolver tells back is judged by its server and tool.
#[tokio::test(flavor = "multi_thread")]
async fn the_connector_of_a_server_and_a_cut_name_are_read_live() {
    let tokens = mixdog_rt::testing::tokens();
    let io = PolicyIo { maintenance: tokens.maintenance_io, interactive: tokens.interactive_io, durability: tokens.durability_io };
    let dir = tempfile::tempdir().unwrap();
    let policy = ConnectorPolicy::new(dir.path().to_path_buf(), io);
    let connected = Arc::new(std::sync::Mutex::new(None::<String>));
    let source = connected.clone();
    policy.set_server_connectors(Arc::new(move |server| source.lock().unwrap().clone().filter(|_| server == "gmail")));
    policy.set_resolver(Arc::new(|name| (name == "mcp__gmail__cut_1a2b3c").then(|| ("gmail".to_owned(), "send_email".to_owned()))));
    assert_eq!(policy.permission("worker", "mcp__gmail__send_email").name(), "auto");
    *connected.lock().unwrap() = Some("gmail".to_owned());
    assert_eq!(policy.permission("worker", "mcp__gmail__send_email").name(), "needs_approval");
    assert_eq!(policy.permission("worker", "mcp__gmail__cut_1a2b3c").name(), "needs_approval", "a cut name is told back to its tool");
    assert_eq!(policy.permission("worker", "mcp__gmail__read_email").name(), "auto");
}

/// A remembered approval's key is the connector and the server's own tool name: every account of the connector reads the
/// same, and a name cut with a hash suffix is told back to its tool.
#[tokio::test(flavor = "multi_thread")]
async fn a_tools_identity_is_its_connector_and_tool_whichever_account_serves_it() {
    let tokens = mixdog_rt::testing::tokens();
    let io = PolicyIo { maintenance: tokens.maintenance_io, interactive: tokens.interactive_io, durability: tokens.durability_io };
    let dir = tempfile::tempdir().unwrap();
    let policy = ConnectorPolicy::new(dir.path().to_path_buf(), io);
    policy.set_resolver(Arc::new(|name| (name == "mcp__gmail-2__cut_1a2b3c").then(|| ("gmail-2".to_owned(), "send_email".to_owned()))));
    assert_eq!(policy.identity("mcp__gmail__send_email"), "mcp__gmail__send_email");
    assert_eq!(policy.identity("mcp__gmail-2__send_email"), "mcp__gmail__send_email");
    assert_eq!(policy.identity("mcp__gmail-2__cut_1a2b3c"), "mcp__gmail__send_email");
    assert_eq!(policy.identity("mcp__slack__post"), "mcp__slack__post");
    assert_eq!(policy.identity("shell"), "shell");
}

struct NoTools;

impl mixdog_tools::policy::ToolResolver for NoTools {
    fn resolve(&self, _scope: Option<&str>, _name: &str) -> Option<Arc<dyn mixdog_core_api::domain::tool::Tool>> {
        None
    }
}

/// The dispatch of a tool call over `data`, as the daemon composes it (`compose_flip`): the connector policies, then the
/// hook bus.
fn dispatch(data: &Path) -> mixdog_tools::policy::ToolPolicy {
    let tokens = mixdog_rt::testing::tokens();
    let io = PolicyIo { maintenance: tokens.maintenance_io, interactive: tokens.interactive_io, durability: tokens.durability_io };
    let processes = Arc::new(mixdog_core_api::domain::mock::MockProcessManager::default());
    let bus = mixdog_mcp::hook_bus::HookBus::new(data.to_path_buf(), tokens.maintenance_io, processes, None, None, None);
    let hook = mixdog_mcp::pre_tool::BusPreToolHook::new(bus, Arc::new(|_: &mixdog_protocol::ThreadId| mixdog_mcp::hook_bus::HookCommon::default()));
    let grants = Arc::new(mixdog_tools::policy::MemoryGrantStore::default());
    mixdog_tools::policy::ToolPolicy::new(grants, ConnectorPolicy::new(data.to_path_buf(), io)).with_hook(Arc::new(hook))
}

/// What dispatch answers a call of `name` by an agent without a connector policy: `Ok` when it runs, else the refusal the
/// model reads.
async fn call(policy: &mixdog_tools::policy::ToolPolicy, cwd: &Path, name: &str) -> Result<(), String> {
    let gate = mixdog_core_api::domain::mock::MockApprovalGate::default();
    let grants = mixdog_tools::policy::SessionGrants::default();
    policy
        .authorize(mixdog_tools::policy::AuthorizeRequest {
            call_id: &mixdog_protocol::ToolCallId::from("call-1"),
            thread_id: &mixdog_protocol::ThreadId::from("thread-1"),
            name,
            args: json!({}),
            cwd,
            facts: &mixdog_tools::policy::SessionFacts::default(),
            surface: &mixdog_tools::policy::SessionSurface::default(),
            schema_name: None,
            settings: mixdog_tools::policy::PolicySettings::default(),
            account: None,
            session_grants: &grants,
            tools: &NoTools,
            approvals: &gate,
            cancel: &tokio_util::sync::CancellationToken::new(),
        })
        .await
        .map(drop)
        .map_err(|error| error.message_for_model)
}

/// #416 for hooks: `<data>/hooks` is a link into another tool's tree, whose rule denies `mcp__linear-2__delete_issue`, a
/// server a 1.4.5 start merged into `linear`, and the merge record parses but holds no valid group. Whether that rule
/// applies to a call cannot be judged, so dispatch denies every connector call, one by an agent without a connector policy
/// too, and lets any other tool run. Once the record is repaired, with neither its size nor its mtime moving, the next call
/// reads it: the rule denies `linear`'s delete, and the rest of `linear` runs. Without the link a zero-length record is
/// never read, and the rule is judged as v1.5.0 judges it: it names `linear-2` alone.
#[tokio::test(flavor = "multi_thread")]
async fn a_linked_hooks_file_denies_connector_calls_while_the_merge_record_does_not_read() {
    const RULES: &str = r#"[{"tool":"mcp__linear-2__delete_issue","action":"deny","reason":"no deletes"}]"#;
    let dir = tempfile::tempdir().unwrap();
    let (data, other) = (dir.path().join("data"), dir.path().join("other"));
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("hooks.json"), RULES).unwrap();
    link_dir(&other, &data.join("hooks"));
    let record = data.join("connector-merge-pending.json");
    std::fs::write(&record, MISSHAPEN_RECORD).unwrap();
    let policy = dispatch(&data);
    let cwd = dir.path();

    let refusal = call(&policy, cwd, LINEAR).await.unwrap_err();
    assert!(refusal.contains("denied by hook") && refusal.contains("connector-merge-pending.json does not read"), "{refusal}");
    assert!(call(&policy, cwd, GMAIL).await.is_err());
    assert_eq!(call(&policy, cwd, "read").await, Ok(()));

    repair_in_place(&record, LINEAR_RECORD);
    assert_eq!(call(&policy, cwd, LINEAR).await, Ok(()));
    let refusal = call(&policy, cwd, "mcp__linear__delete_issue").await.unwrap_err();
    assert!(refusal.contains("no deletes"), "{refusal}");
    assert_eq!(std::fs::read_to_string(other.join("hooks.json")).unwrap(), RULES);

    let plain = tempfile::tempdir().unwrap();
    let data = plain.path().join("data");
    std::fs::create_dir_all(data.join("hooks")).unwrap();
    std::fs::write(data.join("hooks").join("hooks.json"), RULES).unwrap();
    std::fs::write(data.join("connector-merge-pending.json"), "").unwrap();
    let policy = dispatch(&data);
    assert_eq!(call(&policy, plain.path(), LINEAR).await, Ok(()));
    assert_eq!(call(&policy, plain.path(), "mcp__linear__delete_issue").await, Ok(()));
    let refusal = call(&policy, plain.path(), "mcp__linear-2__delete_issue").await.unwrap_err();
    assert!(refusal.contains("no deletes"), "{refusal}");
}

/// #416: `<data>/hooks.json` is a link into another tool's tree, where the file is damaged, beside the good copy
/// `<data>/hooks.json.bak` v1.5.0 restored it from. The rules are read from that copy where it is: its block fires, and the
/// file, the copy and the link stay as they were.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_damaged_linked_rules_file_is_read_from_its_backup_and_its_block_fires() {
    const RULES: &str = r#"[{"tool":"shell","action":"deny","reason":"no shell here"}]"#;
    let dir = tempfile::tempdir().unwrap();
    let (data, other) = (dir.path().join("data"), dir.path().join("other"));
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("hooks.json"), r#"[{"tool":"#).unwrap();
    std::fs::write(data.join("hooks.json.bak"), RULES).unwrap();
    std::os::unix::fs::symlink(other.join("hooks.json"), data.join("hooks.json")).unwrap();
    let policy = dispatch(&data);

    let refusal = call(&policy, dir.path(), "shell").await.unwrap_err();

    assert!(refusal.contains("no shell here"), "{refusal}");
    assert_eq!(std::fs::read_to_string(other.join("hooks.json")).unwrap(), r#"[{"tool":"#);
    assert_eq!(std::fs::read_to_string(data.join("hooks.json.bak")).unwrap(), RULES);
    assert_eq!(std::fs::read_link(data.join("hooks.json")).unwrap(), other.join("hooks.json"));
    let mut names: Vec<String> = std::fs::read_dir(&data).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    assert_eq!(names, ["hooks.json", "hooks.json.bak"]);
}
