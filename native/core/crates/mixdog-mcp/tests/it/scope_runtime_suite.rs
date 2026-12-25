use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;

use async_trait::async_trait;
use mixdog_mcp::McpHub;
use mixdog_mcp::McpIo;
use mixdog_mcp::McpServer;
use mixdog_mcp::McpServerConfig;
use mixdog_mcp::hub::ScopeReleased;
use mixdog_mcp::mcp_glue::Failure;
use mixdog_mcp::mcp_glue::LiveServer;
use mixdog_mcp::mcp_glue::StatusInput;
use mixdog_mcp::mcp_glue::record_scope_failure;
use mixdog_mcp::mcp_glue::status_value;
use mixdog_mcp::mcp_logins::LoginBackend;
use mixdog_mcp::mcp_logins::McpLogins;
use mixdog_mcp::mcp_logins::Started;
use mixdog_mcp::oauth::account::AccountMode;
use mixdog_mcp::plugin_servers::Catalog;
use mixdog_mcp::result::OutputPolicy;
use mixdog_mcp::scope_runtime::Op;
use mixdog_mcp::scope_runtime::Resolved;
use mixdog_mcp::scope_runtime::ScopeConfigs;
use mixdog_mcp::scope_runtime::ScopeRuntime;
use mixdog_mcp::scope_runtime::request_scope;
use mixdog_mcp::scope_runtime::with_request_scope;
use mixdog_mcp::server::ServerState;
use serde_json::json;
use tokio::sync::oneshot;

fn mock_bin() -> String {
    mixdog_testkit::bin_exe!("mixdog-mcp-mock-server")
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

type Gate = (oneshot::Sender<()>, oneshot::Receiver<()>);

/// What the scopes are configured to run, and where a resolve can be held.
#[derive(Default)]
struct Configs {
    configs: Mutex<Vec<McpServerConfig>>,
    gates: Mutex<VecDeque<Gate>>,
    resolves: Mutex<usize>,
    /// The plugin data folders a resolve answers, by server name.
    data_folders: Mutex<Vec<(String, PathBuf)>>,
    /// The data folders made, in order.
    made: Mutex<Vec<PathBuf>>,
    /// The data folders that cannot be made.
    refused: Mutex<Vec<PathBuf>>,
}

#[async_trait]
impl ScopeConfigs for Configs {
    async fn resolve(&self, _: &str, _: &str, only: Option<&str>) -> Resolved {
        *lock(&self.resolves) += 1;
        // Read before the gate: what a gated resolve answers is stale once the test moves on.
        let snapshot = lock(&self.configs).clone();
        let gate = lock(&self.gates).pop_front();
        if let Some((entered, go)) = gate {
            let _ = entered.send(());
            let _ = go.await;
        }
        Resolved { configs: snapshot, targets: only.map(|name| vec![name.to_owned()]).unwrap_or_default(), data_folders: lock(&self.data_folders).clone() }
    }

    async fn make_data_folders(&self, folders: Vec<PathBuf>) -> Vec<(PathBuf, String)> {
        let refused = lock(&self.refused).clone();
        lock(&self.made).extend(folders.iter().cloned());
        folders.into_iter().filter(|folder| refused.contains(folder)).map(|folder| (folder, "access denied".to_owned())).collect()
    }
}

struct Rig {
    runtime: Arc<ScopeRuntime>,
    hub: Arc<McpHub>,
    configs: Arc<Configs>,
    _artifacts: tempfile::TempDir,
}

async fn until(server: &McpServer, wanted: impl Fn(&ServerState) -> bool) {
    let mut rx = server.subscribe();
    rx.wait_for(|state| wanted(state)).await.unwrap();
}

fn ready(state: &ServerState) -> bool {
    matches!(state, ServerState::Ready(_))
}

fn closed(state: &ServerState) -> bool {
    matches!(state, ServerState::Closed)
}

/// A scope whose first connect did not return carries Node's one generic failure, named `mcp`
/// (`connect.mjs:121-124`), which the status matches by server name (`server-catalog.mjs:159`): an
/// ordinary server that is not connected stays `disconnected`; only a server named `mcp` shows `failed`.
#[test]
fn a_recorded_scope_failure_marks_only_the_server_it_names() {
    let status_of = |recorded: Option<&str>| {
        let catalog = Catalog {
            servers: [("linear", json!({"command": "linear-mcp"})), ("mcp", json!({"command": "mcp-mcp"}))]
                .into_iter()
                .map(|(name, cfg)| (name.to_owned(), cfg))
                .collect(),
            sources: Default::default(),
            entries: Default::default(),
            plugins: Default::default(),
            warnings: Vec::new(),
            adoption: None,
        };
        let mut failures = std::collections::HashMap::new();
        record_scope_failure(&mut failures, recorded.map(str::to_owned));
        let status = status_value(&StatusInput {
            catalog: &catalog,
            live: &Default::default(),
            failures: &failures,
            login_pending: &Default::default(),
            connecting: &Default::default(),
            oauth: &Default::default(),
            health: &Default::default(),
            in_use: &Default::default(),
            google_client: false,
        });
        let row = |name: &str| status["servers"].as_array().unwrap().iter().find(|row| row["name"] == name).cloned().unwrap();
        (row("linear"), row("mcp"), status["failedCount"].clone())
    };
    let (linear, generic, failed) = status_of(Some("the initial MCP connect was cancelled"));
    assert_eq!(linear["status"], "disconnected");
    assert_eq!(linear["error"], json!(null));
    assert_eq!(generic["status"], "failed");
    assert_eq!(generic["error"], "the initial MCP connect was cancelled");
    assert_eq!(failed, 1);
    let (linear, generic, failed) = status_of(None);
    assert_eq!((linear["status"].clone(), generic["status"].clone(), failed), (json!("disconnected"), json!("disconnected"), json!(0)));
}

/// `statusRows` (`server-catalog.mjs:198`, `:232`): a row's warnings are its catalog entry's, then those its connection
/// carries (`missingEnvWarnings`, which `getMcpServerStatus` reports, mcp/client.mjs:319); a connected server the catalog
/// does not name lists its own.
#[test]
fn a_rows_warnings_are_its_entrys_then_its_connections() {
    let catalog = Catalog {
        servers: [("envsrv".to_owned(), json!({"command": "envsrv"}))].into_iter().collect(),
        sources: Default::default(),
        entries: [("envsrv".to_owned(), json!({"warnings": ["from the catalog"]}))].into_iter().collect(),
        plugins: Default::default(),
        warnings: Vec::new(),
        adoption: None,
    };
    let missing = |name: &str| LiveServer {
        tools: Vec::new(),
        capabilities: json!({}),
        warnings: vec![format!("missing environment variable(s): {name}")],
        connected: true,
    };
    let live: std::collections::HashMap<String, LiveServer> =
        [("envsrv".to_owned(), missing("FT_A")), ("loose".to_owned(), missing("FT_B"))].into_iter().collect();
    let status = status_value(&StatusInput {
        catalog: &catalog,
        live: &live,
        failures: &Default::default(),
        login_pending: &Default::default(),
        connecting: &Default::default(),
        oauth: &Default::default(),
        health: &Default::default(),
        in_use: &Default::default(),
        google_client: false,
    });
    let row = |name: &str| status["servers"].as_array().unwrap().iter().find(|row| row["name"] == name).cloned().unwrap();
    assert_eq!(row("envsrv")["warnings"], json!(["from the catalog", "missing environment variable(s): FT_A"]));
    assert_eq!(row("loose")["warnings"], json!(["missing environment variable(s): FT_B"]));
}

/// `statusRows` over `getMcpServerStatus` (`server-catalog.mjs:157-199`, `mcp/client.mjs:307-320`): a server whose
/// connection ended by itself stays registered, not alive: its row reads failed and not connected, with the end as its
/// error, and keeps the tools, capabilities and warnings it had. One the catalog does not name reads the same end.
#[test]
fn a_dead_connections_row_is_failed_and_keeps_what_it_listed() {
    let catalog = Catalog {
        servers: [("dies".to_owned(), json!({"command": "dies"}))].into_iter().collect(),
        sources: Default::default(),
        entries: Default::default(),
        plugins: Default::default(),
        warnings: Vec::new(),
        adoption: None,
    };
    let dead = LiveServer {
        tools: vec![("mcp__dies__say".to_owned(), "says".to_owned())],
        capabilities: json!({"tools": {}}),
        warnings: vec!["missing environment variable(s): FT_D".to_owned()],
        connected: false,
    };
    let live: std::collections::HashMap<String, LiveServer> = [("dies".to_owned(), dead.clone()), ("loose".to_owned(), dead)].into_iter().collect();
    let end = |name: &str| Failure { msg: format!("MCP server \"{name}\" closed"), auth_required: false };
    let failures: std::collections::HashMap<String, Failure> = [("dies".to_owned(), end("dies")), ("loose".to_owned(), end("loose"))].into_iter().collect();
    let status = status_value(&StatusInput {
        catalog: &catalog,
        live: &live,
        failures: &failures,
        login_pending: &Default::default(),
        connecting: &Default::default(),
        oauth: &Default::default(),
        health: &Default::default(),
        in_use: &Default::default(),
        google_client: false,
    });
    let row = |name: &str| status["servers"].as_array().unwrap().iter().find(|row| row["name"] == name).cloned().unwrap();
    let dies = row("dies");
    assert_eq!((dies["connected"].clone(), dies["status"].clone()), (json!(false), json!("failed")));
    assert_eq!(dies["error"], "MCP server \"dies\" closed");
    assert_eq!((dies["toolCount"].clone(), dies["tools"].clone()), (json!(1), json!([{"name": "mcp__dies__say", "description": "says"}])));
    assert_eq!(dies["capabilities"], json!({"tools": true, "prompts": false, "resources": false}));
    assert_eq!(dies["warnings"], json!(["missing environment variable(s): FT_D"]));
    let loose = row("loose");
    assert_eq!(
        (loose["connected"].clone(), loose["error"].clone(), loose["toolCount"].clone()),
        (json!(false), json!("MCP server \"loose\" closed"), json!(1))
    );
    assert_eq!((status["connectedCount"].clone(), status["failedCount"].clone()), (json!(0), json!(1)));
}

/// Defect caught: an enabled MCP server whose first connect is still running being reported as
/// `"disconnected"` instead of `"pending"`, while disabled, failed, connected, and settled-offline
/// servers must keep their distinct statuses.
#[test]
fn connecting_enabled_server_reports_pending_not_disconnected() {
    let catalog = Catalog {
        servers: [
            ("starting", json!({ "type": "http", "url": "http://127.0.0.1:1/mcp" })),
            ("disabled", json!({ "type": "http", "url": "http://127.0.0.1:2/mcp", "enabled": false })),
            ("failed", json!({ "type": "http", "url": "http://127.0.0.1:3/mcp" })),
            ("ready", json!({ "type": "http", "url": "http://127.0.0.1:4/mcp" })),
            ("offline", json!({ "type": "http", "url": "http://127.0.0.1:5/mcp" })),
        ]
        .into_iter()
        .map(|(name, cfg)| (name.to_owned(), cfg))
        .collect(),
        sources: Default::default(),
        entries: Default::default(),
        plugins: Default::default(),
        warnings: Vec::new(),
        adoption: None,
    };
    let live: std::collections::HashMap<String, LiveServer> =
        [("ready".to_owned(), LiveServer { tools: Vec::new(), capabilities: json!({}), warnings: Vec::new(), connected: true })].into_iter().collect();
    let failures: std::collections::HashMap<String, Failure> =
        [("failed".to_owned(), Failure { msg: "connection refused".to_owned(), auth_required: false })].into_iter().collect();
    let connecting: std::collections::HashSet<String> = ["starting", "disabled", "failed", "ready"].into_iter().map(str::to_owned).collect();
    let status = status_value(&StatusInput {
        catalog: &catalog,
        live: &live,
        failures: &failures,
        login_pending: &Default::default(),
        connecting: &connecting,
        oauth: &Default::default(),
        health: &Default::default(),
        in_use: &Default::default(),
        google_client: false,
    });
    let row = |name: &str| status["servers"].as_array().unwrap().iter().find(|row| row["name"] == name).unwrap()["status"].clone();
    assert_eq!(row("starting"), json!("pending"));
    assert_eq!(row("disabled"), json!("disabled"));
    assert_eq!(row("failed"), json!("failed"));
    assert_eq!(row("ready"), json!("connected"));
    assert_eq!(row("offline"), json!("disconnected"));
}

fn io() -> McpIo {
    let tokens = mixdog_rt::testing::tokens();
    McpIo { spawn: tokens.spawn_io, durability: tokens.durability_io, cpu: tokens.cpu_bulk }
}
fn config(name: &str) -> McpServerConfig {
    McpServerConfig::from_entry(name, &json!({"command": mock_bin()}), &std::env::vars().collect()).unwrap()
}
impl Configs {
    fn set(&self, names: &[&str]) {
        *lock(&self.configs) = names.iter().map(|name| config(name)).collect();
    }

    /// The next resolve stops at a gate: the first half fires when it got there, the second lets it on.
    fn arm(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (entered_tx, entered_rx) = oneshot::channel();
        let (go_tx, go_rx) = oneshot::channel();
        lock(&self.gates).push_back((entered_tx, go_rx));
        (entered_rx, go_tx)
    }

    fn resolves(&self) -> usize {
        *lock(&self.resolves)
    }

    fn made(&self) -> Vec<PathBuf> {
        lock(&self.made).clone()
    }
}
fn rig() -> Rig {
    let artifacts = tempfile::tempdir().unwrap();
    let hub = McpHub::new(io(), artifacts.path().to_path_buf(), OutputPolicy::default());
    let configs = Arc::new(Configs::default());
    let runtime = ScopeRuntime::new(hub.clone(), configs.clone());
    Rig { runtime, hub, configs, _artifacts: artifacts }
}

#[tokio::test(flavor = "multi_thread")]
async fn reconcile_returns_the_replacement_catalog_under_the_same_server_name() {
    let Rig { runtime, hub, configs, .. } = rig();
    let version = |tool: &str| {
        let entry = json!({"command": mock_bin(), "env": {"MOCK_TOOLS": json!([tool]).to_string()}});
        McpServerConfig::from_entry("plugin-demo", &entry, &std::env::vars().collect()).unwrap()
    };
    *lock(&configs.configs) = vec![version("before")];
    runtime.open("s1", "t1", "").await.unwrap();
    assert!(hub.tool_in("s1", "mcp__plugin-demo__before").is_some());

    *lock(&configs.configs) = vec![version("after")];
    runtime.run("s1", Op::Reconcile).await;
    assert!(hub.tool_in("s1", "mcp__plugin-demo__before").is_none());
    assert!(hub.tool_in("s1", "mcp__plugin-demo__after").is_some());

    lock(&configs.configs).clear();
    runtime.run("s1", Op::Reconcile).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn reconcile_acknowledges_removal_after_the_server_exits() {
    let Rig { runtime, hub, configs, _artifacts } = rig();
    let stopped = _artifacts.path().join("stopped");
    let entry = json!({"command": mock_bin(), "env": {"MOCK_STOPPED": stopped}});
    let server = McpServerConfig::from_entry("plugin-demo", &entry, &std::env::vars().collect()).unwrap();
    *lock(&configs.configs) = vec![server];
    runtime.open("s1", "t1", "").await.unwrap();
    assert!(hub.tool_in("s1", "mcp__plugin-demo__echo").is_some());

    lock(&configs.configs).clear();
    runtime.run("s1", Op::Reconcile).await;
    assert!(hub.tool_in("s1", "mcp__plugin-demo__echo").is_none());
    assert_eq!(std::fs::read(stopped).unwrap().as_slice(), b"closed stdin");
}

#[tokio::test(flavor = "current_thread")]
async fn a_shared_replacement_starts_after_the_last_owner_releases_its_predecessor() {
    let Rig { runtime, hub, configs, _artifacts } = rig();
    let stopped = _artifacts.path().join("stopped");
    let version = |env| McpServerConfig::from_entry("plugin-demo", &json!({"command": mock_bin(), "env": env}), &std::env::vars().collect()).unwrap();
    *lock(&configs.configs) = vec![version(json!({"MOCK_STOPPED": stopped}))];
    runtime.open("s1", "t1", "").await.unwrap();
    runtime.open("s2", "t2", "").await.unwrap();
    let old = hub.server_in("s2", "plugin-demo").unwrap();
    assert!(hub.held_elsewhere("s2", &old));

    *lock(&configs.configs) = vec![version(json!({"MOCK_REQUIRE_STOPPED": stopped, "MOCK_TOOLS": "[\"replacement\"]"}))];
    let reconcile = runtime.run("s1", Op::Reconcile);
    tokio::pin!(reconcile);
    assert!(futures::poll!(&mut reconcile).is_pending());
    assert!(hub.tool_in("s2", "mcp__plugin-demo__echo").is_some(), "the other holder still owns the old server");

    // The second reconcile adopts the waiting replacement and gives up the last old holder.
    tokio::time::timeout(BARRIER, async {
        tokio::join!(reconcile, runtime.run("s2", Op::Reconcile));
    })
    .await
    .unwrap();
    assert!(hub.tool_in("s1", "mcp__plugin-demo__replacement").is_some());
    assert!(hub.tool_in("s2", "mcp__plugin-demo__replacement").is_some());
    hub.close_all().await;
}

#[tokio::test(flavor = "current_thread")]
async fn a_retained_server_dying_during_reconcile_does_not_hold_up_the_scheduled_work() {
    let Rig { runtime, hub, configs, .. } = rig();
    configs.set(&["retained", "changing"]);
    runtime.open("s1", "t1", "").await.unwrap();
    runtime.open("s2", "t2", "").await.unwrap();
    let retained = hub.server_in("s1", "retained").unwrap();
    let mut retained_state = retained.subscribe();
    let changing =
        McpServerConfig::from_entry("changing", &json!({"command": mock_bin(), "env": {"MOCK_TOOLS": "[\"replacement\"]"}}), &std::env::vars().collect())
            .unwrap();
    *lock(&configs.configs) = vec![config("retained"), changing];
    let reconcile = runtime.run("s1", Op::Reconcile);
    tokio::pin!(reconcile);
    assert!(futures::poll!(&mut reconcile).is_pending());

    // Only the replacement was scheduled. The retained server dies while the other scope
    // still holds the replacement's predecessor, before the reconcile can finish.
    let stop = tokio_util::sync::CancellationToken::new();
    let _ = retained.call_tool_unlisted("t1", "die_soon", json!({}), &stop, None).await.unwrap();
    tokio::time::timeout(BARRIER, retained_state.wait_for(|state| matches!(&**state, ServerState::Failed { .. }))).await.unwrap().unwrap();
    runtime.release("t2");
    tokio::time::timeout(BARRIER, reconcile).await.unwrap();
    assert!(hub.tool_in("s1", "mcp__changing__replacement").is_some());
    assert!(matches!(&*retained.state(), ServerState::Failed { .. }), "reconcile neither waited for nor started a retry");
    hub.close_all().await;
}

/// A fan-out whose configuration was resolved before the owner closed cannot bring the scope back:
/// the apply finds the scope released, and nothing opens it again, for its owner or any other.
#[tokio::test(flavor = "multi_thread")]
async fn a_fan_out_overtaken_by_a_release_cannot_resurrect_the_scope() {
    let Rig { runtime, hub, configs, .. } = rig();
    configs.set(&["alpha"]);
    runtime.open("s1", "t1", "/w").await.unwrap();
    let alpha = hub.server_in("s1", "alpha").unwrap();
    until(&alpha, ready).await;

    let (entered, go) = configs.arm();
    let fan = runtime.fan_out(&Op::Reconcile);
    assert_eq!(fan.len(), 1);
    entered.await.unwrap();
    runtime.release("t1");
    assert!(hub.is_released("s1") && !hub.has_scope("s1"));
    go.send(()).unwrap();
    for task in fan {
        task.await.unwrap();
    }
    assert!(!hub.has_scope("s1"), "the reconcile resolved `alpha` and found the scope released");
    until(&alpha, closed).await;

    // Released once: a second release finds nothing, and nothing opens the scope again.
    runtime.release("t1");
    assert_eq!(runtime.open("s1", "t1", "/w").await, Err(ScopeReleased));
    assert_eq!(runtime.open("s1", "t2", "/w").await, Err(ScopeReleased), "the scope is gone for every owner");
    let resolves = configs.resolves();
    runtime.run("s1", Op::Reset).await;
    assert_eq!(configs.resolves(), resolves, "an operation on a released scope resolves nothing");
}
#[tokio::test(flavor = "multi_thread")]
async fn the_runtime_scope_stays_readable_after_its_servers_are_dropped() {
    let Rig { runtime, hub, configs, .. } = rig();
    configs.set(&["alpha"]);
    let scope = runtime.open_runtime("/w").await.unwrap();
    let alpha = hub.server_in(&scope, "alpha").unwrap();
    until(&alpha, ready).await;

    runtime.release("runtime");
    until(&alpha, closed).await;
    assert!(hub.servers_in(&scope).is_empty());
    assert!(!hub.is_released(&scope) && runtime.is_open(&scope));
    assert_eq!(runtime.runtime_ready().await.as_deref(), Some(scope.as_str()), "a read with no session still finds it");

    // The hub's own `disconnectAll` is the same, and a reset brings the servers back.
    runtime.run(&scope, Op::Reset).await;
    let again = hub.server_in(&scope, "alpha").unwrap();
    until(&again, ready).await;
    hub.release_scope(&scope).await;
    until(&again, closed).await;
    assert!(!hub.is_released(&scope));
    runtime.run(&scope, Op::Reset).await;
    until(&hub.server_in(&scope, "alpha").unwrap(), ready).await;
    assert_eq!(runtime.open_runtime("/w").await, Ok(scope.clone()), "the owner is not closed");
}
/// A folder set while a scope is being released is never left behind: whichever of the two comes first, the scope ends with none.
#[tokio::test(flavor = "multi_thread")]
async fn a_scope_root_set_while_the_scope_is_released_is_not_left_behind() {
    let Rig { hub, .. } = rig();
    for round in 0..300 {
        let scope = format!("raced-{round}");
        let setter = {
            let (hub, scope) = (hub.clone(), scope.clone());
            std::thread::spawn(move || {
                for _ in 0..20 {
                    hub.set_scope_root(&scope, "/w");
                }
            })
        };
        hub.retire_scope(&scope);
        setter.join().unwrap();
        assert!(!hub.has_scope_root(&scope), "round {round}");
    }
}
/// An owner that closes while its scope is still opening (a failed create after the seed, a
/// session closed at once) leaves no server behind, and the owner opens nothing afterwards.
#[tokio::test(flavor = "multi_thread")]
async fn an_owner_that_closes_while_its_scope_is_opening_leaves_nothing_behind() {
    let Rig { runtime, hub, configs, .. } = rig();
    configs.set(&["alpha"]);
    let (entered, go) = configs.arm();
    let opening = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.open("s1", "t1", "/w").await }
    });
    entered.await.unwrap();
    runtime.release("t1");
    go.send(()).unwrap();
    assert_eq!(opening.await.unwrap(), Err(ScopeReleased), "the opener is told, not handed a dead scope");
    assert!(!hub.has_scope("s1") && hub.is_released("s1"));
    assert_eq!(runtime.open("s2", "t1", "/w").await, Err(ScopeReleased), "a closed owner opens no other scope");
}
/// A released scope keeps no workspace folder.
#[tokio::test(flavor = "multi_thread")]
async fn a_released_scope_forgets_its_workspace_folder() {
    let Rig { runtime, hub, configs, .. } = rig();
    configs.set(&["alpha"]);
    runtime.open("s1", "t1", "/w").await.unwrap();
    assert!(hub.has_scope_root("s1"));
    runtime.release("t1");
    assert!(!hub.has_scope_root("s1"));
    hub.set_scope_root("s1", "/w");
    assert!(!hub.has_scope_root("s1"), "a released scope takes no folder again");
}
/// A second opener of a scope that is still connecting waits for that connect (and so sees every
/// server settled); an operation requested meanwhile queues behind it and resolves its
/// configuration only when its turn comes; a worker sharing the scope does not release it.
#[tokio::test(flavor = "multi_thread")]
async fn a_second_opener_waits_for_the_first_connect_and_an_operation_queues_behind_it() {
    let Rig { runtime, hub, configs, .. } = rig();
    configs.set(&["alpha"]);
    let (entered, go) = configs.arm();
    let first = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.open("s1", "lead", "/w").await }
    });
    entered.await.unwrap();
    let second = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.open("s1", "worker", "/w").await }
    });
    let queued = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.run("s1", Op::Reconcile).await }
    });
    // Everyone has arrived at the readiness barrier (the barrier counts its waiters), and none can pass it.
    let mut waiting = runtime.waiting("s1").expect("the scope is open");
    waiting.wait_for(|count| *count == 3).await.unwrap();
    assert!(!first.is_finished() && !second.is_finished() && !queued.is_finished());
    assert!(runtime.is_open("s1") && hub.servers_in("s1").is_empty(), "no half-opened scope is visible");
    assert_eq!(configs.resolves(), 1, "the queued operation has not resolved anything yet");

    go.send(()).unwrap();
    assert_eq!(first.await.unwrap(), Ok(()));
    assert_eq!(second.await.unwrap(), Ok(()));
    assert!(ready(&hub.server_in("s1", "alpha").unwrap().state()), "an opener returns with the servers settled");
    queued.await.unwrap();
    assert_eq!(configs.resolves(), 2, "the queued operation resolved after the first connect, in its own turn");

    runtime.release("worker");
    assert!(runtime.is_open("s1"), "only the scope's opener releases it");
    runtime.release("lead");
    assert!(!runtime.is_open("s1") && hub.is_released("s1"));
}
/// A full connect requested while an older operation is resolving voids that operation's apply and
/// every operation queued before the full connect; what is applied last is what was configured last.
#[tokio::test(flavor = "multi_thread")]
async fn a_newer_full_connect_voids_the_older_operations_and_the_last_configuration_wins() {
    let Rig { runtime, hub, configs, .. } = rig();
    configs.set(&[]);
    runtime.open("s1", "t1", "/w").await.unwrap();
    assert!(hub.servers_in("s1").is_empty());
    assert_eq!(configs.resolves(), 1);

    // An older full connect is resolving `alpha` (the configuration of the moment) ..
    configs.set(&["alpha"]);
    let (older_entered, older_go) = configs.arm();
    let older = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.run("s1", Op::Reset).await }
    });
    older_entered.await.unwrap();
    // .. a reconcile is requested behind it, `alpha` is then switched off, and a newer full connect is requested.
    let reconcile = runtime.fan_out(&Op::Reconcile);
    configs.set(&[]);
    let (newer_entered, newer_go) = configs.arm();
    let newer = runtime.fan_out(&Op::Reset);
    assert_eq!((reconcile.len(), newer.len()), (1, 1));

    older_go.send(()).unwrap();
    older.await.unwrap();
    // The newer connect holds the turn now (the reconcile before it bailed without resolving): the
    // older apply, which would have started `alpha`, was void.
    newer_entered.await.unwrap();
    assert!(hub.servers_in("s1").is_empty(), "the older operation's stale `alpha` was not applied");
    assert_eq!(configs.resolves(), 3, "open, the older connect and the newer connect; the voided reconcile resolved nothing");
    newer_go.send(()).unwrap();
    for task in reconcile.into_iter().chain(newer) {
        task.await.unwrap();
    }
    assert!(hub.servers_in("s1").is_empty());
    assert!(!hub.is_released("s1") && runtime.is_open("s1"), "voiding operations leaves the scope itself open");
}
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_server_is_connected_again_by_the_next_operation_once_per_operation() {
    let Rig { runtime, hub, configs, .. } = rig();
    let dir = tempfile::tempdir().unwrap();
    let down = dir.path().join("down");
    std::fs::write(&down, "").unwrap();
    let server = |name: &str| {
        let entry = json!({"command": mock_bin(), "env": {"MOCK_STARTS": dir.path().join(name), "MOCK_DOWN_WHILE": down}});
        McpServerConfig::from_entry(name, &entry, &std::env::vars().collect()).unwrap()
    };
    let starts = |name: &str| std::fs::read_to_string(dir.path().join(name)).unwrap_or_default().lines().count();
    let failed = |name: &str| matches!(&*hub.server_in("s1", name).unwrap().state(), ServerState::Failed { .. });
    configs.set(&[]);
    runtime.open("s1", "t1", "/w").await.unwrap();

    *lock(&configs.configs) = vec![server("files"), server("docs")];
    runtime.run("s1", Op::Reconcile).await;
    assert!(failed("files") && failed("docs"));
    assert_eq!((starts("files"), starts("docs")), (1, 1), "a reconcile connects a new server once");

    std::fs::remove_file(&down).unwrap();
    runtime.run("s1", Op::Only("docs".to_owned(), true)).await;
    assert!(ready(&hub.server_in("s1", "docs").unwrap().state()), "the toggle connected the failed server");
    assert!(failed("files"), "the toggle leaves the other failed server alone");
    assert_eq!((starts("files"), starts("docs")), (1, 2), "the toggle connects only its own server, once");

    runtime.run("s1", Op::Reconcile).await;
    assert!(ready(&hub.server_in("s1", "files").unwrap().state()), "the reconcile connected the failed server");
    assert_eq!((starts("files"), starts("docs")), (2, 2), "retried once failed, left alone once connected");
    runtime.run("s1", Op::Reconcile).await;
    assert_eq!((starts("files"), starts("docs")), (2, 2), "a connected server is not retried again");
    runtime.release("t1");
}
/// A request carries the scope it was resolved to through the work it runs (a thread's own scope is
/// resolved from its header by `McpRuntime::scope_of_request`, a child's from its parent's).
/// A session resuming starts its scope while another scope's apply is still building that scope's servers: the generations
/// the start reads are not held across the apply. (Stall log of 2026-12-05: `resume-tools` polls of up to 4.2 s behind
/// `mcp.scope.open`.)
#[tokio::test(flavor = "multi_thread")]
async fn a_scope_starts_while_another_scopes_apply_is_building_its_servers() {
    let Rig { runtime, hub, configs, .. } = rig();
    let dir = tempfile::tempdir().unwrap();
    let down = dir.path().join("down");
    std::fs::write(&down, "").unwrap();
    let failing = McpServerConfig::from_entry("down", &json!({"command": mock_bin(), "env": {"MOCK_DOWN_WHILE": down}}), &std::env::vars().collect()).unwrap();
    *lock(&configs.configs) = vec![failing.clone()];
    runtime.open("busy", "t0", "").await.unwrap();
    until(&hub.server_in("busy", "down").unwrap(), |state| matches!(state, ServerState::Failed { .. })).await;

    let generation = hub.generation("busy");
    let (entered_tx, entered) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let applying = std::thread::spawn({
        let hub = hub.clone();
        move || {
            let gate = Mutex::new((entered_tx, released));
            hub.apply_at("busy", generation, vec![failing], &|_| {
                let gate = lock(&gate);
                let _ = gate.0.send(());
                let _ = gate.1.recv();
                false
            })
        }
    });
    entered.recv().unwrap();
    let readable = hub.try_generation("busy");
    let started = readable.is_some().then(|| runtime.start("resuming", "t1", ""));
    release.send(()).unwrap();
    drop(release);
    assert!(applying.join().unwrap(), "the held apply landed");
    assert_eq!(readable, Some(generation), "the scope generations were held across another scope's apply");
    assert_eq!(started, Some(Ok(())));
    runtime.release("t1");
    runtime.release("t0");
}

/// A root the scope moves to while an apply is making a server that follows it reaches that server: the apply read the
/// previous root, and the move found the server not yet visible.
#[tokio::test(flavor = "multi_thread")]
async fn a_root_change_during_an_apply_reaches_the_server_the_apply_made() {
    let dir = tempfile::tempdir().unwrap();
    let (first, second, down) = (dir.path().join("first"), dir.path().join("second"), dir.path().join("down"));
    std::fs::create_dir_all(&first).unwrap();
    std::fs::create_dir_all(&second).unwrap();
    std::fs::write(&down, "").unwrap();
    let env = std::env::vars().collect();
    let failing = McpServerConfig::from_entry("down", &json!({"command": mock_bin(), "env": {"MOCK_DOWN_WHILE": down}}), &env).unwrap();
    let following = McpServerConfig::from_entry("plug", &json!({"command": mock_bin(), "_mixdogRootsFollowScope": true}), &env).unwrap();
    let Rig { hub, .. } = rig();
    hub.set_scope_root("busy", first.to_str().unwrap());
    hub.apply_in("busy", vec![failing.clone()]);
    until(&hub.server_in("busy", "down").unwrap(), |state| matches!(state, ServerState::Failed { .. })).await;

    let generation = hub.generation("busy");
    let (entered_tx, entered) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let applying = std::thread::spawn({
        let hub = hub.clone();
        move || {
            let gate = Mutex::new((entered_tx, released));
            hub.apply_at("busy", generation, vec![following, failing], &|_| {
                let gate = lock(&gate);
                let _ = gate.0.send(());
                let _ = gate.1.recv();
                false
            })
        }
    });
    entered.recv().unwrap();
    hub.set_scope_root("busy", second.to_str().unwrap());
    release.send(()).unwrap();
    drop(release);
    assert!(applying.join().unwrap(), "the held apply landed");

    let plug = hub.server_in("busy", "plug").unwrap();
    until(&plug, ready).await;
    let out = plug.call_tool_unlisted("t", "roots", json!({}), &tokio_util::sync::CancellationToken::new(), None).await.unwrap();
    let text: String =
        out.parts.iter().filter_map(|part| if let mixdog_core_api::domain::tool::ToolPart::Text(text) = part { Some(text.as_str()) } else { None }).collect();
    let listed: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(listed["result"]["roots"], json!([{"uri": url::Url::from_file_path(&second).unwrap().to_string(), "name": "second"}]));
    hub.close_all().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_carries_its_scope_through_the_work_it_runs() {
    let Rig { runtime, hub, configs, .. } = rig();
    configs.set(&["alpha"]);
    runtime.open("s1", "t1", "/w").await.unwrap();
    assert!(runtime.is_open("s1"));
    runtime.release("t1");
    assert!(!runtime.is_open("s1"), "a released scope is no longer open: a thread naming it reads nothing");
    assert_eq!(request_scope(), None);
    let seen = with_request_scope(Some("s2".to_owned()), async {
        tokio::task::yield_now().await;
        request_scope()
    })
    .await;
    assert_eq!(seen.as_deref(), Some("s2"));
    // No scope is read unless named: the argument-less methods read `global`, which holds nothing.
    assert!(hub.server("alpha").is_none() && hub.tools().is_empty() && !hub.has_scope("global"));
}
/// The runtime scope has the id the hub minted, is opened once and connected (a second caller waits for
/// the first's connect and starts no second connection set), is ready for readers whenever they come,
/// and is no session's: releasing sessions leaves it, and its id never changes.
#[tokio::test(flavor = "multi_thread")]
async fn the_runtime_scope_is_one_stable_connected_scope_that_no_session_takes() {
    let Rig { runtime, hub, configs, .. } = rig();
    configs.set(&["alpha"]);
    assert_eq!(runtime.runtime_ready().await, None, "not started: nothing to read yet");
    let scope = runtime.open_runtime("/w").await.unwrap();
    assert_eq!(scope, hub.runtime_scope());
    assert_eq!(runtime.open_runtime("/w").await.unwrap(), scope, "opened once");
    assert_eq!(configs.resolves(), 1, "the second call started no second connect");
    assert_eq!(hub.servers_in(&scope).len(), 1);
    assert_eq!(runtime.runtime_ready().await.as_deref(), Some(scope.as_str()));
    runtime.open("s1", "t1", "/w").await.unwrap();
    assert_ne!(scope, "s1");
    runtime.release("t1");
    assert_eq!(runtime.runtime_ready().await.as_deref(), Some(scope.as_str()), "a session's close leaves the runtime scope");
    assert!(!hub.is_released(&scope) && ready(&hub.server_in(&scope, "alpha").unwrap().state()));
}
/// Every path a sign-in spawns keeps the scope of the request that began it: the flow's own task and the
/// follow-up it spawns when it completes (`mixdog-rt` does not carry task-locals across a spawn).
#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_and_its_completion_follow_up_keep_the_request_scope() {
    struct Probe {
        started: Mutex<Vec<Option<String>>>,
        completed: Mutex<Vec<Option<String>>>,
        done: tokio::sync::Notify,
    }
    #[async_trait]
    impl LoginBackend for Probe {
        async fn start(&self, _: &str, _: AccountMode, _: bool) -> Result<Started, mixdog_mcp::mcp_error_codes::McpFailure> {
            lock(&self.started).push(request_scope());
            Ok(Started::Connected)
        }
        async fn settle(&self, _: &str, _: AccountMode, _: bool, _: Option<String>) -> (bool, Option<mixdog_mcp::mcp_error_codes::McpFailure>) {
            (true, None)
        }
        fn open_browser(&self, _: &str) {}
        async fn completed(&self, _: &str) {
            lock(&self.completed).push(request_scope());
            self.done.notify_one();
        }
    }
    let _ = io();
    let probe = Arc::new(Probe { started: Mutex::default(), completed: Mutex::default(), done: tokio::sync::Notify::new() });
    let feeds = Arc::new(mixdog_core_api::feed_publisher::LoginFeeds::new(Arc::new(mixdog_core_api::mock::MockScopedFeeds::new(
        mixdog_core_api::mock::MockLimits::default(),
    ))));
    let logins = McpLogins::new(probe.clone(), feeds);
    with_request_scope(Some("s1".to_owned()), logins.begin("srv", &json!({}))).await.unwrap();
    probe.done.notified().await;
    assert_eq!(*lock(&probe.started), [Some("s1".to_owned())], "the flow's task addresses the scope that began it");
    assert_eq!(*lock(&probe.completed), [Some("s1".to_owned())], "so does the follow-up it spawns on completion");
}
/// A control thread that names the runtime scope as its own (it was created in it, and resumes in it) does
/// not become its owner: the daemon keeps the scope, so closing the thread releases nothing and the
/// control thread and a thread-less read share one connection set.
#[tokio::test(flavor = "multi_thread")]
async fn a_control_thread_in_the_runtime_scope_neither_owns_nor_releases_it() {
    let Rig { runtime, hub, configs, .. } = rig();
    configs.set(&["alpha"]);
    // Resumed before the boot connect started: the opener is the control thread, the scope is still the daemon's.
    let scope = hub.runtime_scope().to_owned();
    runtime.open(&scope, "ctl", "/w").await.unwrap();
    assert_eq!(runtime.open_runtime("/w").await.unwrap(), scope);
    assert_eq!(configs.resolves(), 1, "one connection set for the control thread and the daemon");
    runtime.release("ctl");
    assert_eq!(runtime.runtime_ready().await.as_deref(), Some(scope.as_str()), "the control thread's close leaves the scope");
    assert!(!hub.is_released(&scope) && ready(&hub.server_in(&scope, "alpha").unwrap().state()));
}
#[tokio::test(flavor = "multi_thread")]
async fn starting_the_runtime_scope_does_not_wait_for_its_connect_but_an_operation_does() {
    let Rig { runtime, hub, configs, .. } = rig();
    configs.set(&["alpha"]);
    let (entered, go) = configs.arm();
    let scope = runtime.start_runtime("/w").expect("started");
    assert_eq!(scope.as_str(), hub.runtime_scope());
    entered.await.unwrap();
    assert_eq!(runtime.start_runtime("/w").unwrap(), scope, "a second start is the same scope");
    assert!(runtime.is_open(&scope) && hub.servers_in(&scope).is_empty(), "pending: open, nothing connected yet");
    assert_eq!(configs.resolves(), 1, "the second start resolved nothing");

    let queued = tokio::spawn({
        let (runtime, scope) = (runtime.clone(), scope.clone());
        async move { runtime.run(&scope, Op::Reconcile).await }
    });
    let mut waiting = runtime.waiting(&scope).expect("the scope is open");
    waiting.wait_for(|count| *count == 1).await.unwrap();
    assert!(!queued.is_finished(), "the operation waits at the barrier");
    assert_eq!(configs.resolves(), 1, "and has resolved nothing");

    go.send(()).unwrap();
    queued.await.unwrap();
    assert!(ready(&hub.server_in(&scope, "alpha").unwrap().state()));
    assert_eq!(configs.resolves(), 2, "the operation resolved after the first connect, in its own turn");
    assert_eq!(runtime.runtime_ready().await.as_deref(), Some(scope.as_str()));
}
/// `awaitInitialConnect` (`initial-connect-gate.mjs`): a wait for a scope whose first connect is held ends when that connect settles, at the
/// same instant (the clock is paused: it moves only by the runtime's timers), and otherwise only when the startup budget passes (the default
/// 30 s with no server configured). The wait has armed its timer when it counts itself at the barrier, so a held connect is let go after that.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn the_wait_for_a_held_first_connect_ends_when_it_settles_or_on_the_startup_budget() {
    let Rig { runtime, configs, .. } = rig();
    configs.set(&[]);
    let mut waiting = runtime.waiting_all();
    for (scope, release) in [("s-released", true), ("s-held", false)] {
        let (entered, go) = configs.arm();
        runtime.start(scope, "t1", "/w").unwrap();
        tokio::time::timeout(BARRIER, entered).await.expect("the first connect to reach its gate").unwrap();
        let started = tokio::time::Instant::now();
        let wait = {
            let runtime = runtime.clone();
            tokio::spawn(async move { runtime.await_initial(scope).await })
        };
        tokio::time::timeout(BARRIER, waiting.wait_for(|count| *count == 1)).await.expect("the wait to reach the barrier").unwrap();
        let mut go = Some(go);
        if release {
            go.take().unwrap().send(()).unwrap();
        } else {
            tokio::time::advance(std::time::Duration::from_secs(30)).await;
        }
        tokio::time::timeout(BARRIER, wait).await.expect("the wait to end").unwrap();
        let waited = started.elapsed();
        match go {
            None => assert_eq!(waited, std::time::Duration::ZERO, "the connect settled inside the wait"),
            Some(go) => {
                assert_eq!(waited, std::time::Duration::from_secs(30), "nothing settled it: the budget ended the wait");
                go.send(()).unwrap();
            }
        }
    }
}
/// How long a paused-clock test waits for a step that needs no time; past it the step is named as missing.
const BARRIER: std::time::Duration = std::time::Duration::from_secs(60);
/// `awaitInitialConnect(maxWaitMs)` with the agent grace: a spawned agent's first turn waits for a held first connect for the grace
/// (3 s) and not for the whole startup budget.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn the_wait_for_a_held_first_connect_ends_at_the_cap_before_the_startup_budget() {
    let Rig { runtime, configs, .. } = rig();
    configs.set(&[]);
    let (entered, go) = configs.arm();
    runtime.start("s-capped", "t1", "/w").unwrap();
    tokio::time::timeout(BARRIER, entered).await.expect("the first connect to reach its gate").unwrap();
    let started = tokio::time::Instant::now();
    let grace = std::time::Duration::from_secs(3);
    tokio::time::timeout(BARRIER, runtime.await_initial_within("s-capped", grace)).await.expect("the wait to return");
    assert_eq!(started.elapsed(), grace, "the cap ended the wait, not the 30 s budget");
    go.send(()).unwrap();
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn the_first_request_waits_for_a_superseding_connect_without_renewing_its_grace() {
    use std::time::Duration;

    let Rig { runtime, configs, .. } = rig();
    let (first_entered, first_go) = configs.arm();
    runtime.start("s1", "t1", "").unwrap();
    first_entered.await.unwrap();

    let started = tokio::time::Instant::now();
    let grace = Duration::from_secs(3);
    let wait = runtime.await_initial_within("s1", grace);
    tokio::pin!(wait);
    assert!(futures::poll!(&mut wait).is_pending());
    tokio::time::advance(Duration::from_secs(1)).await;

    let (replacement_entered, replacement_go) = configs.arm();
    let replacement = runtime.fan_out(&Op::Reset).pop().unwrap();
    first_go.send(()).unwrap();
    replacement_entered.await.unwrap();
    assert!(futures::poll!(&mut wait).is_pending(), "the original connect has settled but its replacement has not");
    tokio::time::timeout(BARRIER, wait).await.unwrap();
    assert_eq!(started.elapsed(), grace);
    replacement_go.send(()).unwrap();
    replacement.await.unwrap();
}
/// A server whose startup budget is disabled may never settle its connect, so the wait is not made at all
/// (`budgets.includes(0) ? 0`): it returns while the first connect is still held.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn the_wait_for_a_first_connect_is_not_made_when_a_servers_startup_budget_is_disabled() {
    let Rig { runtime, configs, .. } = rig();
    let unbounded = McpServerConfig::from_entry("alpha", &json!({"command": mock_bin(), "startupTimeoutMs": 0}), &std::env::vars().collect()).unwrap();
    *lock(&configs.configs) = vec![config("beta"), unbounded];
    let (entered, go) = configs.arm();
    runtime.start("s-unbounded", "t1", "/w").unwrap();
    tokio::time::timeout(BARRIER, entered).await.expect("the first connect to reach its gate").unwrap();
    let started = tokio::time::Instant::now();
    tokio::time::timeout(BARRIER, runtime.await_initial("s-unbounded")).await.expect("the wait to return");
    assert_eq!(started.elapsed(), std::time::Duration::ZERO, "the held connect was not waited for");
    go.send(()).unwrap();
}
#[tokio::test(flavor = "multi_thread")]
async fn a_cwd_change_readvertises_the_roots_of_the_scopes_following_servers() {
    async fn asked(server: &McpServer, tool: &str) -> String {
        let out = server.call_tool_unlisted("t", tool, json!({}), &tokio_util::sync::CancellationToken::new(), None).await.unwrap();
        out.parts.iter().filter_map(|part| if let mixdog_core_api::domain::tool::ToolPart::Text(text) = part { Some(text.as_str()) } else { None }).collect()
    }
    let dir = tempfile::tempdir().unwrap();
    let (first, second) = (dir.path().join("first"), dir.path().join("second"));
    std::fs::create_dir_all(&first).unwrap();
    std::fs::create_dir_all(&second).unwrap();
    let uri = |root: &std::path::Path| url::Url::from_file_path(root).unwrap().to_string();

    let Rig { runtime, hub, configs, .. } = rig();
    let following = McpServerConfig::from_entry("plug", &json!({"command": mock_bin(), "_mixdogRootsFollowScope": true}), &std::env::vars().collect()).unwrap();
    *lock(&configs.configs) = vec![following];
    runtime.open("s1", "t1", first.to_str().unwrap()).await.unwrap();
    let plug = hub.server_in("s1", "plug").unwrap();
    until(&plug, ready).await;
    let listed: serde_json::Value = serde_json::from_str(&asked(&plug, "roots").await).unwrap();
    assert_eq!(listed["result"]["roots"], json!([{"uri": uri(&first), "name": "first"}]));

    runtime.cwd_changed("s1", second.to_str().unwrap()).await;
    let kept = hub.server_in("s1", "plug").unwrap();
    assert!(Arc::ptr_eq(&plug, &kept), "no reconnect: the connection and its tools stay as they are");
    let mut told = String::new();
    for _ in 0..200 {
        told = asked(&plug, "roots_changes").await;
        if told != "0" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(told, "1");
    let listed: serde_json::Value = serde_json::from_str(&asked(&plug, "roots").await).unwrap();
    assert_eq!(listed["result"]["roots"], json!([{"uri": uri(&second), "name": "second"}]));
    runtime.release("t1");
}
/// `ensurePluginServerData` (`connect.mjs:119`, `server-connection.mjs:41`): a plugin server's data folder is made in the
/// turn of an operation that connects it, before the connect: every enabled one's by a full connect or a reconcile, the
/// toggled one's by a toggle on. The readiness wait and a toggle off, which connect nothing, make none.
#[tokio::test(flavor = "multi_thread")]
async fn plugin_data_folders_are_made_only_by_the_operations_that_connect() {
    fn paths(names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(|name| PathBuf::from(*name)).collect()
    }
    let Rig { runtime, configs, .. } = rig();
    // A disabled startup budget: the readiness wait resolves, then returns at once.
    let unbounded = McpServerConfig::from_entry("alpha", &json!({"command": mock_bin(), "startupTimeoutMs": 0}), &std::env::vars().collect()).unwrap();
    *lock(&configs.configs) = vec![unbounded];
    *lock(&configs.data_folders) = vec![("alpha".to_owned(), PathBuf::from("/d/alpha")), ("beta".to_owned(), PathBuf::from("/d/beta"))];
    let (entered, go) = configs.arm();
    runtime.start("s1", "t1", "/w").unwrap();
    entered.await.unwrap();
    runtime.await_initial("s1").await;
    assert_eq!(configs.resolves(), 2, "the wait resolved the configuration");
    assert_eq!(configs.made(), Vec::<PathBuf>::new(), "the wait makes nothing");
    go.send(()).unwrap();
    runtime.open("s1", "t1", "/w").await.unwrap();
    assert_eq!(configs.made(), paths(&["/d/alpha", "/d/beta"]), "the first connect is a full one");

    runtime.run("s1", Op::Only("alpha".to_owned(), false)).await;
    assert_eq!(configs.made(), paths(&["/d/alpha", "/d/beta"]), "a toggle off makes none");
    runtime.run("s1", Op::Only("alpha".to_owned(), true)).await;
    assert_eq!(configs.made(), paths(&["/d/alpha", "/d/beta", "/d/alpha"]), "a toggle on makes its own server's");
    runtime.run("s1", Op::Reconcile).await;
    assert_eq!(configs.made(), paths(&["/d/alpha", "/d/beta", "/d/alpha", "/d/alpha", "/d/beta"]), "a reconcile makes every enabled one's");
    runtime.release("t1");
}
/// `ensurePluginServerData` throws before the connect: a server whose data folder cannot be made fails with the reason,
/// and the others connect.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_whose_data_folder_cannot_be_made_fails_to_connect() {
    let Rig { runtime, hub, configs, .. } = rig();
    configs.set(&["alpha", "beta"]);
    *lock(&configs.data_folders) = vec![("alpha".to_owned(), PathBuf::from("/d/alpha")), ("beta".to_owned(), PathBuf::from("/d/beta"))];
    *lock(&configs.refused) = vec![PathBuf::from("/d/alpha")];
    runtime.open("s1", "t1", "/w").await.unwrap();
    assert!(
        matches!(&*hub.server_in("s1", "alpha").unwrap().state(), ServerState::Failed { cause } if cause == "access denied"),
        "the refused folder's server failed"
    );
    assert!(ready(&hub.server_in("s1", "beta").unwrap().state()), "the other server connected");
    runtime.release("t1");
}
/// An owner that left memory (an idle session unloaded) lets its scope go and opens a new one when it comes back; an
/// owner that was closed cannot.
#[tokio::test(flavor = "multi_thread")]
async fn an_unloaded_owner_opens_a_new_scope_and_a_closed_one_cannot() {
    let Rig { runtime, configs, .. } = rig();
    configs.set(&["alpha"]);
    runtime.open("s1", "t1", "/w").await.unwrap();
    runtime.release_unloaded("t1");
    assert_eq!(runtime.open("s1", "t1", "/w").await, Err(ScopeReleased), "the released scope stays released");
    runtime.open("s2", "t1", "/w").await.unwrap();
    runtime.release("t1");
    assert_eq!(runtime.open("s3", "t1", "/w").await, Err(ScopeReleased), "a closed owner opens no other scope");
}

/// `mcp/reconnectMcp` for a thread whose scope was retired/unopened gives it a live
/// open scope and reconnects its servers (updating `scopeOpen` from `false` to `true`), fails with an
/// explicit reason for missing/closed/unadoptable threads instead of silently no-oping, and releases any
/// freshly minted scope that could not be adopted.
#[tokio::test(flavor = "multi_thread")]
async fn reconnect_mcp_opens_retired_thread_scope_and_refuses_missing_or_closed() {
    use mixdog_core_api::CoreError;
    use mixdog_core_api::CoreRequest;
    use mixdog_core_api::DomainService;
    use mixdog_core_api::Reply;
    use mixdog_core_api::call::CallContext;
    use mixdog_core_api::feed_publisher::LoginFeeds;
    use mixdog_core_api::ids::Method;
    use mixdog_core_api::mock::MockLimits;
    use mixdog_core_api::mock::MockScopedFeeds;
    use mixdog_mcp::config::Env;
    use mixdog_mcp::connector_accounts::AccountHealth;
    use mixdog_mcp::declaration_cache::DeclarationCache;
    use mixdog_mcp::extension_service::ExtensionConfig;
    use mixdog_mcp::mcp_glue::GlueHost;
    use mixdog_mcp::mcp_glue::GlueInputs;
    use mixdog_mcp::mcp_glue::McpGlue;
    use mixdog_mcp::mcp_glue::McpScopes;
    use mixdog_mcp::mcp_glue::McpSurface;
    use mixdog_mcp::mcp_glue::ThreadScopeState;
    use mixdog_mcp::mcp_secrets::McpServerSecrets;
    use mixdog_mcp::mcp_secrets::SecretOps;
    use mixdog_mcp::mcp_service::Incarnation;
    use mixdog_mcp::mcp_service::McpService;
    use mixdog_mcp::mcp_service::SessionToasts;
    use mixdog_mcp::oauth::MemoryStore;
    use mixdog_mcp::oauth::OAuthEnv;
    use mixdog_mcp::plugin_admin::GitRunner;
    use mixdog_mcp::plugin_admin::PluginAdmin;
    use mixdog_mcp::skill_catalog::SkillCatalog;
    use mixdog_mcp::skill_catalog::SkillSettings;
    use mixdog_mcp::skill_catalog::SkillSettingsSource;
    use mixdog_mcp::skills_watch::SkillsWatch;
    use serde_json::Map;
    use serde_json::Value;
    use std::collections::HashMap;
    use std::path::Path;

    struct MemConfig(Mutex<Map<String, Value>>);
    #[async_trait]
    impl ExtensionConfig for MemConfig {
        fn agent(&self) -> Map<String, Value> {
            lock(&self.0).clone()
        }
        async fn save_agent(&self, _: &Map<String, Value>, after: &Map<String, Value>) -> Result<(), String> {
            *lock(&self.0) = after.clone();
            Ok(())
        }
        fn set_disabled_skills(&self, _: &[String]) {}
    }

    struct NoGit;
    impl GitRunner for NoGit {
        fn run(&self, _: &[String], _: std::time::Duration) -> Result<String, String> {
            Err("git unused".to_owned())
        }
    }

    struct NoSkillSettings;
    impl SkillSettingsSource for NoSkillSettings {
        fn current(&self) -> SkillSettings {
            SkillSettings::default()
        }
    }

    struct NoSecrets;
    #[async_trait]
    impl SecretOps for NoSecrets {
        async fn save_gmail_app_password(&self, _: &str, _: &str) -> Result<(), mixdog_mcp::mcp_error_codes::McpFailure> {
            Ok(())
        }
        async fn forget_gmail_app_password(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        async fn save_oauth_client_secret(&self, _: &str, _: &str) -> Result<(), String> {
            Ok(())
        }
        async fn clear_oauth(&self, _: &Value) -> Result<bool, String> {
            Ok(false)
        }
        async fn read_secret(&self, _: &str) -> Result<Option<String>, String> {
            Ok(None)
        }
        async fn write_secret(&self, _: &str, _: Option<&str>) -> Result<(), String> {
            Ok(())
        }
        fn forget_account_health(&self, _: &str) {}
        fn configured_servers(&self) -> Map<String, Value> {
            Map::new()
        }
    }

    struct NoToasts;
    impl SessionToasts for NoToasts {
        fn closed(&self) -> bool {
            false
        }
        fn incarnation(&self, _: &str) -> Option<Arc<dyn Incarnation>> {
            None
        }
    }

    struct Surface {
        cwd: PathBuf,
        states: Mutex<HashMap<String, ThreadScopeState>>,
        reject_adopt: Mutex<HashMap<String, String>>,
        attempted_adopts: Mutex<Vec<(String, String)>>,
        told_skills: std::sync::atomic::AtomicUsize,
    }

    #[async_trait]
    impl McpSurface for Surface {
        async fn current_cwd(&self, _: Option<&str>) -> Result<PathBuf, String> {
            Ok(self.cwd.clone())
        }
        async fn thread_scope(&self, thread: &str) -> Result<Option<String>, String> {
            Ok(match lock(&self.states).get(thread) {
                Some(ThreadScopeState::Active(scope)) => scope.clone(),
                _ => None,
            })
        }
        async fn thread_scope_state(&self, thread: &str) -> Result<ThreadScopeState, String> {
            Ok(lock(&self.states).get(thread).cloned().unwrap_or(ThreadScopeState::Missing))
        }
        async fn adopt_thread_scope(&self, thread: &str, expected: Option<&str>, scope: &str) -> Result<Option<String>, String> {
            lock(&self.attempted_adopts).push((thread.to_owned(), scope.to_owned()));
            if let Some(reason) = lock(&self.reject_adopt).get(thread).cloned() {
                return Err(reason);
            }
            let mut states = lock(&self.states);
            match states.get_mut(thread) {
                Some(ThreadScopeState::Active(current)) => {
                    if current.as_deref() == expected {
                        *current = Some(scope.to_owned());
                    }
                    Ok(current.clone())
                }
                Some(ThreadScopeState::Closed) => Err(format!("thread \"{thread}\" is closed")),
                Some(ThreadScopeState::Missing) | None => Err(format!("thread \"{thread}\" was not found")),
            }
        }
        async fn refresh_surface(&self) {}
        async fn tool_names(&self) -> Result<Vec<String>, String> {
            Ok(Vec::new())
        }
        fn open_browser(&self, _: &str) {}
        fn announce_plugins(&self) {}
        fn announce_skills(&self) {
            self.told_skills.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        async fn flush_skills_save(&self) {}
    }

    let tokens = mixdog_rt::testing::tokens();
    let io = McpIo { spawn: tokens.spawn_io, durability: tokens.durability_io, cpu: tokens.cpu_bulk };
    let dir = tempfile::tempdir().unwrap();
    let hub = McpHub::new(io, dir.path().join("artifacts"), OutputPolicy::default());
    let agent = Arc::new(MemConfig(Mutex::new(json!({ "mcpServers": { "alpha": { "command": mock_bin() } } }).as_object().unwrap().clone())));
    let surface = Arc::new(Surface {
        cwd: dir.path().to_path_buf(),
        states: Mutex::new(HashMap::from([
            ("t-retired".to_owned(), ThreadScopeState::Active(Some("s-retired".to_owned()))),
            ("t-closed".to_owned(), ThreadScopeState::Closed),
            ("t-reject".to_owned(), ThreadScopeState::Active(Some("s-reject-old".to_owned()))),
        ])),
        reject_adopt: Mutex::new(HashMap::from([("t-reject".to_owned(), "cas rejected".to_owned())])),
        attempted_adopts: Mutex::new(Vec::new()),
        told_skills: 0.into(),
    });
    let env = OAuthEnv { store: Arc::new(MemoryStore::default()), plugin_data: dir.path().to_path_buf(), io: io.durability, installation: None };
    let glue = McpGlue::new(GlueInputs {
        hub: hub.clone(),
        config: agent.clone(),
        admin: Arc::new(PluginAdmin::new(dir.path().to_path_buf(), Arc::new(NoGit), Arc::new(|| {}))),
        declarations: Arc::new(DeclarationCache::new()),
        maintenance: tokens.maintenance_io,
        oauth_env: env,
        env: Env::default(),
        surface: surface.clone(),
        health: Arc::new(AccountHealth::default()),
        login_feeds: Arc::new(LoginFeeds::new(Arc::new(MockScopedFeeds::new(MockLimits::default())))),
    });
    let skills_watch = SkillsWatch::new();
    let skill_catalog = SkillCatalog::new(dir.path().to_path_buf(), tokens.maintenance_io, Arc::new(|_| Vec::new()), Arc::new(NoSkillSettings), &skills_watch);
    let host = Arc::new(GlueHost::new(glue.clone(), skill_catalog));
    let service = McpService::new(
        agent,
        host.clone(),
        glue.clone(),
        Arc::new(McpServerSecrets::new(Arc::new(NoSecrets), Env::default())),
        Path::new("/home/user").to_path_buf(),
        Arc::new(NoToasts),
    );
    let call = |method: &'static str, params: Value| {
        let service = &service;
        async move {
            match service.call(CoreRequest { method: Method(method), params, op: None, ctx: CallContext::internal("test") }).await {
                Ok(Reply::Value(value)) => Ok(value),
                Ok(_) => panic!("expected Reply::Value"),
                Err(CoreError::DomainError { message: Some(msg), .. }) => Err(msg.to_string()),
                Err(other) => panic!("unexpected error: {other:?}"),
            }
        }
    };

    // Simulate idle unload: `t-retired` previously opened `s-retired`, then unloaded it so `s-retired` is retired.
    glue.open("s-retired", "t-retired", dir.path()).await.unwrap();
    glue.release_unloaded("t-retired");

    // Status before reconnect reports `scopeOpen: false` and `alpha` disconnected.
    let before = call("mcp/mcpStatus", json!({ "threadId": "t-retired" })).await.unwrap();
    assert_eq!(before["scopeOpen"], json!(false));
    assert_eq!(before["connectedCount"], json!(0));

    // Reconnect rotates the retired scope, opens it, and connects `alpha` instead of silently no-oping.
    let reconnected = call("mcp/reconnectMcp", json!({ "threadId": "t-retired" })).await.unwrap();
    assert_eq!(reconnected["scopeOpen"], json!(true));
    assert_eq!(reconnected["connectedCount"], json!(1));
    assert_eq!(reconnected["servers"][0]["status"], json!("connected"));
    let rotated = surface.thread_scope("t-retired").await.unwrap().expect("rotated scope stored");
    assert_ne!(rotated, "s-retired");

    // Missing and closed threads fail with explicit reasons instead of silently succeeding with zero work.
    let missing_err = call("mcp/reconnectMcp", json!({ "threadId": "t-missing" })).await.unwrap_err();
    assert!(missing_err.contains("not found"), "missing error: {missing_err}");
    let closed_err = call("mcp/reconnectMcp", json!({ "threadId": "t-closed" })).await.unwrap_err();
    assert!(closed_err.contains("closed"), "closed error: {closed_err}");

    // When adopting a freshly minted scope fails, the error is surfaced and the minted scope is released (no leak).
    glue.open("s-reject-old", "t-reject", dir.path()).await.unwrap();
    glue.release_unloaded("t-reject");
    let reject_err = call("mcp/reconnectMcp", json!({ "threadId": "t-reject" })).await.unwrap_err();
    assert!(reject_err.contains("cas rejected"), "reject error: {reject_err}");
    let minted_rejected =
        lock(&surface.attempted_adopts).iter().find(|(thread, _)| thread == "t-reject").map(|(_, scope)| scope.clone()).expect("fresh scope was minted");
    assert!(hub.is_released(&minted_rejected), "unadopted minted scope must be released without leaking");

    // A skill made, saved or removed changes a file, which no saved setting says: the clients are told through the surface.
    let told = || surface.told_skills.load(std::sync::atomic::Ordering::SeqCst);
    assert_eq!(told(), 0);
    mixdog_mcp::extension_service::ExtensionHost::announce(&*host, "skills").await;
    assert_eq!(told(), 1);

    glue.release("t-retired");
    hub.close_all().await;
}

/// - A scope retired during prewarm/reload is rotated and reconnected; a scope retired during
///   the reconnect itself fails with an explicit error and `mcpStatus` reports `scopeOpen: false` (never
///   reporting `scopeOpen: true` with 0 servers for a retired scope).
/// - A closed child whose header still carries its live parent's open `mcpScopeId` is refused
///   as closed instead of reconnecting against the parent's scope.
#[tokio::test(flavor = "multi_thread")]
async fn reconnect_mcp_handles_mid_request_retirement_and_refuses_closed_child_with_live_parent_scope() {
    use mixdog_core_api::CoreError;
    use mixdog_core_api::CoreRequest;
    use mixdog_core_api::DomainService;
    use mixdog_core_api::Reply;
    use mixdog_core_api::call::CallContext;
    use mixdog_core_api::feed_publisher::LoginFeeds;
    use mixdog_core_api::ids::Method;
    use mixdog_core_api::mock::MockLimits;
    use mixdog_core_api::mock::MockScopedFeeds;
    use mixdog_mcp::config::Env;
    use mixdog_mcp::connector_accounts::AccountHealth;
    use mixdog_mcp::declaration_cache::DeclarationCache;
    use mixdog_mcp::extension_service::ExtensionConfig;
    use mixdog_mcp::extension_service::ExtensionHost;
    use mixdog_mcp::mcp_glue::GlueHost;
    use mixdog_mcp::mcp_glue::GlueInputs;
    use mixdog_mcp::mcp_glue::McpGlue;
    use mixdog_mcp::mcp_glue::McpScopes;
    use mixdog_mcp::mcp_glue::McpSurface;
    use mixdog_mcp::mcp_glue::ThreadScopeState;
    use mixdog_mcp::mcp_secrets::McpServerSecrets;
    use mixdog_mcp::mcp_secrets::SecretOps;
    use mixdog_mcp::mcp_service::Incarnation;
    use mixdog_mcp::mcp_service::McpRuntime;
    use mixdog_mcp::mcp_service::McpService;
    use mixdog_mcp::mcp_service::OAuthState;
    use mixdog_mcp::mcp_service::SessionToasts;
    use mixdog_mcp::oauth::MemoryStore;
    use mixdog_mcp::oauth::OAuthEnv;
    use mixdog_mcp::plugin_admin::GitRunner;
    use mixdog_mcp::plugin_admin::PluginAdmin;
    use mixdog_mcp::skill_catalog::SkillCatalog;
    use mixdog_mcp::skill_catalog::SkillSettings;
    use mixdog_mcp::skill_catalog::SkillSettingsSource;
    use mixdog_mcp::skills_watch::SkillsWatch;
    use serde_json::Map;
    use serde_json::Value;
    use std::collections::HashMap;
    use std::path::Path;
    use std::sync::atomic::AtomicBool;
    use std::sync::atomic::Ordering;

    struct MemConfig(Mutex<Map<String, Value>>);
    #[async_trait]
    impl ExtensionConfig for MemConfig {
        fn agent(&self) -> Map<String, Value> {
            lock(&self.0).clone()
        }
        async fn save_agent(&self, _: &Map<String, Value>, after: &Map<String, Value>) -> Result<(), String> {
            *lock(&self.0) = after.clone();
            Ok(())
        }
        fn set_disabled_skills(&self, _: &[String]) {}
    }
    struct NoGit;
    impl GitRunner for NoGit {
        fn run(&self, _: &[String], _: std::time::Duration) -> Result<String, String> {
            Err("git unused".to_owned())
        }
    }
    struct NoSkillSettings;
    impl SkillSettingsSource for NoSkillSettings {
        fn current(&self) -> SkillSettings {
            SkillSettings::default()
        }
    }
    struct NoSecrets;
    #[async_trait]
    impl SecretOps for NoSecrets {
        async fn save_gmail_app_password(&self, _: &str, _: &str) -> Result<(), mixdog_mcp::mcp_error_codes::McpFailure> {
            Ok(())
        }
        async fn forget_gmail_app_password(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        async fn save_oauth_client_secret(&self, _: &str, _: &str) -> Result<(), String> {
            Ok(())
        }
        async fn clear_oauth(&self, _: &Value) -> Result<bool, String> {
            Ok(false)
        }
        async fn read_secret(&self, _: &str) -> Result<Option<String>, String> {
            Ok(None)
        }
        async fn write_secret(&self, _: &str, _: Option<&str>) -> Result<(), String> {
            Ok(())
        }
        fn forget_account_health(&self, _: &str) {}
        fn configured_servers(&self) -> Map<String, Value> {
            Map::new()
        }
    }
    struct NoToasts;
    impl SessionToasts for NoToasts {
        fn closed(&self) -> bool {
            false
        }
        fn incarnation(&self, _: &str) -> Option<Arc<dyn Incarnation>> {
            None
        }
    }

    struct Surface {
        cwd: PathBuf,
        // Raw stored header fields (so a closed child keeps its parent's `mcpScopeId`, matching real `close.rs`).
        headers: Mutex<HashMap<String, (bool, Option<String>)>>,
    }
    #[async_trait]
    impl McpSurface for Surface {
        async fn current_cwd(&self, _: Option<&str>) -> Result<PathBuf, String> {
            Ok(self.cwd.clone())
        }
        async fn thread_scope(&self, thread: &str) -> Result<Option<String>, String> {
            Ok(lock(&self.headers).get(thread).and_then(|(_, scope)| scope.clone()))
        }
        async fn thread_scope_state(&self, thread: &str) -> Result<ThreadScopeState, String> {
            Ok(match lock(&self.headers).get(thread) {
                None => ThreadScopeState::Missing,
                Some((true, _)) => ThreadScopeState::Closed,
                Some((false, scope)) => ThreadScopeState::Active(scope.clone()),
            })
        }
        async fn adopt_thread_scope(&self, thread: &str, expected: Option<&str>, scope: &str) -> Result<Option<String>, String> {
            let mut headers = lock(&self.headers);
            match headers.get_mut(thread) {
                None => Err(format!("thread \"{thread}\" was not found")),
                Some((true, _)) => Err(format!("thread \"{thread}\" is closed")),
                Some((false, current)) => {
                    if current.as_deref() == expected {
                        *current = Some(scope.to_owned());
                    }
                    Ok(current.clone())
                }
            }
        }
        async fn refresh_surface(&self) {}
        async fn tool_names(&self) -> Result<Vec<String>, String> {
            Ok(Vec::new())
        }
        fn open_browser(&self, _: &str) {}
        fn announce_plugins(&self) {}
        async fn flush_skills_save(&self) {}
    }

    /// Runtime adapter that can simulate an idle unload retiring `retire_on_prewarm` during `await_keychain_prewarm`.
    struct HookedRuntime {
        glue: Arc<McpGlue>,
        retire_on_prewarm: Mutex<Option<String>>,
    }
    #[async_trait]
    impl McpRuntime for HookedRuntime {
        async fn scope_of_request(&self, thread: Option<&str>) -> Result<Option<String>, String> {
            self.glue.scope_of_request(thread).await
        }
        async fn ensure_thread_scope(&self, thread: &str) -> Result<Option<String>, String> {
            self.glue.ensure_thread_scope(thread).await
        }
        fn is_scope_open(&self, scope: &str) -> bool {
            self.glue.is_scope_open(scope)
        }
        async fn catalog(&self) -> Catalog {
            self.glue.catalog().await
        }
        async fn status(&self) -> Value {
            self.glue.status().await
        }
        async fn server_config(&self, name: &str) -> Result<Value, mixdog_mcp::mcp_error_codes::McpFailure> {
            self.glue.server_config(name).await
        }
        async fn plugins_status(&self) -> Value {
            self.glue.plugins_status().await
        }
        async fn await_keychain_prewarm(&self) {
            if let Some(owner) = lock(&self.retire_on_prewarm).take() {
                self.glue.release_unloaded(&owner);
            }
            self.glue.await_keychain_prewarm().await;
        }
        async fn reload_full_config(&self) {
            self.glue.reload_full_config().await
        }
        async fn oauth_state(&self, cfg: &Value) -> Option<OAuthState> {
            self.glue.oauth_state(cfg).await
        }
        async fn begin_login(&self, name: &str, opts: &Value) -> Result<Value, mixdog_mcp::mcp_error_codes::McpFailure> {
            self.glue.begin_login(name, opts).await
        }
        async fn login_status(&self, name: &str, opts: &Value) -> Result<Value, mixdog_mcp::mcp_error_codes::McpFailure> {
            self.glue.login_status(name, opts).await
        }
        async fn cancel_login(&self, name: &str) -> Result<Value, mixdog_mcp::mcp_error_codes::McpFailure> {
            self.glue.cancel_login(name).await
        }
        async fn complete_login(&self, name: &str, input: &str) -> Result<Value, mixdog_mcp::mcp_error_codes::McpFailure> {
            self.glue.complete_login(name, input).await
        }
        async fn guard_sign_out(&self, name: &str) -> Box<dyn Send> {
            self.glue.guard_sign_out(name).await
        }
        async fn clear_oauth(&self, cfg: &Value) -> Result<bool, String> {
            self.glue.clear_oauth(cfg).await
        }
        fn forget_account_health(&self, name: &str) {
            self.glue.forget_account_health(name)
        }
        async fn probe_auth(&self, probe: &Value) -> Result<Value, mixdog_mcp::mcp_error_codes::McpFailure> {
            self.glue.probe_auth(probe).await
        }
        fn tools(&self) -> Vec<Value> {
            self.glue.tools()
        }
    }

    /// Host adapter that can simulate an idle unload retiring `retire_on_reconnect` mid-reconnect.
    struct HookedHost {
        inner: Arc<GlueHost>,
        glue: Arc<McpGlue>,
        retire_on_reconnect: Mutex<Option<String>>,
        observed_status_after_retire: Mutex<Option<Value>>,
        armed: AtomicBool,
    }
    #[async_trait]
    impl ExtensionHost for HookedHost {
        async fn reconcile_plugins_and_announce(&self) {
            self.inner.reconcile_plugins_and_announce().await
        }
        async fn announce(&self, kind: &str) {
            self.inner.announce(kind).await
        }
        async fn announce_without_invalidating(&self, kind: &str) {
            self.inner.announce_without_invalidating(kind).await
        }
        async fn tool_names(&self) -> Result<Vec<String>, String> {
            self.inner.tool_names().await
        }
        async fn reconnect_mcp_and_announce(&self, only: Option<&str>, enabled: bool, drop: &[String]) -> Value {
            self.inner.reconnect_mcp_and_announce(only, enabled, drop).await
        }
        async fn reconnect_all_mcp_and_announce(&self) -> Value {
            let owner = if self.armed.swap(false, Ordering::SeqCst) { lock(&self.retire_on_reconnect).take() } else { None };
            if let Some(owner) = owner {
                self.glue.release_unloaded(&owner);
                let status = self.inner.reconnect_all_mcp_and_announce().await;
                *lock(&self.observed_status_after_retire) = Some(status.clone());
                return status;
            }
            self.inner.reconnect_all_mcp_and_announce().await
        }
        async fn schedule_mcp_toggle(&self, name: &str, enabled: bool) -> Value {
            self.inner.schedule_mcp_toggle(name, enabled).await
        }
        async fn publish_mcp_changes(&self, changes: &[(String, bool)]) {
            self.inner.publish_mcp_changes(changes).await
        }
        async fn announce_mcp_changes(&self, changes: &[(String, bool)]) {
            self.inner.announce_mcp_changes(changes).await
        }
        async fn connect_configured_mcp(&self, name: &str, enabled: bool) -> Value {
            self.inner.connect_configured_mcp(name, enabled).await
        }
        fn invalidate_skills(&self) {
            self.inner.invalidate_skills()
        }
        async fn flush_skills_save(&self) {
            self.inner.flush_skills_save().await
        }
        async fn current_cwd(&self, thread: Option<&str>) -> Result<PathBuf, String> {
            self.inner.current_cwd(thread).await
        }
        async fn plugin_mcp_summary(&self, thread: Option<&str>) -> Result<Value, String> {
            self.inner.plugin_mcp_summary(thread).await
        }
        async fn skills_status(&self, thread: Option<&str>) -> Value {
            self.inner.skills_status(thread).await
        }
    }

    let tokens = mixdog_rt::testing::tokens();
    let io = McpIo { spawn: tokens.spawn_io, durability: tokens.durability_io, cpu: tokens.cpu_bulk };
    let dir = tempfile::tempdir().unwrap();
    let hub = McpHub::new(io, dir.path().join("artifacts"), OutputPolicy::default());
    let agent = Arc::new(MemConfig(Mutex::new(json!({ "mcpServers": { "alpha": { "command": mock_bin() } } }).as_object().unwrap().clone())));
    let surface = Arc::new(Surface {
        cwd: dir.path().to_path_buf(),
        headers: Mutex::new(HashMap::from([
            ("t-prewarm".to_owned(), (false, Some("s-prewarm".to_owned()))),
            ("t-mid".to_owned(), (false, Some("s-mid".to_owned()))),
            ("t-parent".to_owned(), (false, Some("s-parent".to_owned()))),
            // Closed child still carries its live parent's `mcpScopeId` (matches `close.rs`).
            ("t-closed-child".to_owned(), (true, Some("s-parent".to_owned()))),
        ])),
    });
    let env = OAuthEnv { store: Arc::new(MemoryStore::default()), plugin_data: dir.path().to_path_buf(), io: io.durability, installation: None };
    let glue = McpGlue::new(GlueInputs {
        hub: hub.clone(),
        config: agent.clone(),
        admin: Arc::new(PluginAdmin::new(dir.path().to_path_buf(), Arc::new(NoGit), Arc::new(|| {}))),
        declarations: Arc::new(DeclarationCache::new()),
        maintenance: tokens.maintenance_io,
        oauth_env: env,
        env: Env::default(),
        surface: surface.clone(),
        health: Arc::new(AccountHealth::default()),
        login_feeds: Arc::new(LoginFeeds::new(Arc::new(MockScopedFeeds::new(MockLimits::default())))),
    });
    let skills_watch = SkillsWatch::new();
    let skill_catalog = SkillCatalog::new(dir.path().to_path_buf(), tokens.maintenance_io, Arc::new(|_| Vec::new()), Arc::new(NoSkillSettings), &skills_watch);
    let runtime = Arc::new(HookedRuntime { glue: glue.clone(), retire_on_prewarm: Mutex::new(None) });
    let host = Arc::new(HookedHost {
        inner: Arc::new(GlueHost::new(glue.clone(), skill_catalog)),
        glue: glue.clone(),
        retire_on_reconnect: Mutex::new(None),
        observed_status_after_retire: Mutex::new(None),
        armed: AtomicBool::new(false),
    });
    let service = McpService::new(
        agent,
        host.clone(),
        runtime.clone(),
        Arc::new(McpServerSecrets::new(Arc::new(NoSecrets), Env::default())),
        Path::new("/home/user").to_path_buf(),
        Arc::new(NoToasts),
    );
    let call = |method: &'static str, params: Value| {
        let service = &service;
        async move {
            match service.call(CoreRequest { method: Method(method), params, op: None, ctx: CallContext::internal("test") }).await {
                Ok(Reply::Value(value)) => Ok(value),
                Ok(_) => panic!("expected Reply::Value"),
                Err(CoreError::DomainError { message: Some(msg), .. }) => Err(msg.to_string()),
                Err(other) => panic!("unexpected error: {other:?}"),
            }
        }
    };

    // Finding 3 (part 1): scope retired during `await_keychain_prewarm` is rotated AFTER prewarm and connects cleanly.
    glue.open("s-prewarm", "t-prewarm", dir.path()).await.unwrap();
    *lock(&runtime.retire_on_prewarm) = Some("t-prewarm".to_owned());
    let prewarm_ok = call("mcp/reconnectMcp", json!({ "threadId": "t-prewarm" })).await.unwrap();
    assert_eq!(prewarm_ok["scopeOpen"], json!(true));
    assert_eq!(prewarm_ok["connectedCount"], json!(1));
    assert_ne!(surface.thread_scope("t-prewarm").await.unwrap().as_deref(), Some("s-prewarm"));

    // Finding 3 (part 2): scope retired during the reconnect fan-out reports `scopeOpen: false` in status
    // and fails the reconnect with an explicit error rather than silently returning `scopeOpen: true`, 0 servers.
    glue.open("s-mid", "t-mid", dir.path()).await.unwrap();
    *lock(&host.retire_on_reconnect) = Some("t-mid".to_owned());
    host.armed.store(true, Ordering::SeqCst);
    let mid_err = call("mcp/reconnectMcp", json!({ "threadId": "t-mid" })).await.unwrap_err();
    assert!(mid_err.contains("closed during reconnect"), "unexpected mid-retire error: {mid_err}");
    let observed = lock(&host.observed_status_after_retire).clone().expect("status captured after retirement");
    assert_eq!(observed["scopeOpen"], json!(false), "status must check live openness, not stale request_scope: {observed}");

    // Finding 4: closed child carrying its live parent's open `mcpScopeId` must be refused as closed.
    glue.open("s-parent", "t-parent", dir.path()).await.unwrap();
    let child_err = call("mcp/reconnectMcp", json!({ "threadId": "t-closed-child" })).await.unwrap_err();
    assert!(child_err.contains("closed"), "closed child must be refused even when parent scope is open: {child_err}");

    glue.release("t-prewarm");
    glue.release("t-mid");
    glue.release("t-parent");
    hub.close_all().await;
}

/// Defect caught: `mcp/mcpStatus` reporting `"disconnected"` instead of `"pending"` while an
/// enabled server's first connect is still running on an open scope, or reporting `"pending"` after
/// the scope is closed.
#[tokio::test(flavor = "multi_thread")]
async fn mcp_status_reports_pending_while_first_connect_runs_and_disconnected_when_closed() {
    use mixdog_core_api::CoreRequest;
    use mixdog_core_api::DomainService;
    use mixdog_core_api::Reply;
    use mixdog_core_api::call::CallContext;
    use mixdog_core_api::feed_publisher::LoginFeeds;
    use mixdog_core_api::ids::Method;
    use mixdog_core_api::mock::MockLimits;
    use mixdog_core_api::mock::MockScopedFeeds;
    use mixdog_mcp::config::Env;
    use mixdog_mcp::connector_accounts::AccountHealth;
    use mixdog_mcp::declaration_cache::DeclarationCache;
    use mixdog_mcp::extension_service::ExtensionConfig;
    use mixdog_mcp::mcp_glue::GlueHost;
    use mixdog_mcp::mcp_glue::GlueInputs;
    use mixdog_mcp::mcp_glue::McpGlue;
    use mixdog_mcp::mcp_glue::McpScopes;
    use mixdog_mcp::mcp_glue::McpSurface;
    use mixdog_mcp::mcp_glue::ThreadScopeState;
    use mixdog_mcp::mcp_secrets::McpServerSecrets;
    use mixdog_mcp::mcp_secrets::SecretOps;
    use mixdog_mcp::mcp_service::Incarnation;
    use mixdog_mcp::mcp_service::McpService;
    use mixdog_mcp::mcp_service::SessionToasts;
    use mixdog_mcp::oauth::MemoryStore;
    use mixdog_mcp::oauth::OAuthEnv;
    use mixdog_mcp::plugin_admin::GitRunner;
    use mixdog_mcp::plugin_admin::PluginAdmin;
    use mixdog_mcp::skill_catalog::SkillCatalog;
    use mixdog_mcp::skill_catalog::SkillSettings;
    use mixdog_mcp::skill_catalog::SkillSettingsSource;
    use mixdog_mcp::skills_watch::SkillsWatch;
    use serde_json::Map;
    use serde_json::Value;
    use std::path::Path;
    use tokio::net::TcpListener;
    use tokio::sync::Notify;

    struct MemConfig(Mutex<Map<String, Value>>);
    #[async_trait]
    impl ExtensionConfig for MemConfig {
        fn agent(&self) -> Map<String, Value> {
            lock(&self.0).clone()
        }
        async fn save_agent(&self, _: &Map<String, Value>, after: &Map<String, Value>) -> Result<(), String> {
            *lock(&self.0) = after.clone();
            Ok(())
        }
        fn set_disabled_skills(&self, _: &[String]) {}
    }

    struct NoGit;
    impl GitRunner for NoGit {
        fn run(&self, _: &[String], _: std::time::Duration) -> Result<String, String> {
            Err("git unused".to_owned())
        }
    }

    struct NoSkillSettings;
    impl SkillSettingsSource for NoSkillSettings {
        fn current(&self) -> SkillSettings {
            SkillSettings::default()
        }
    }

    struct NoSecrets;
    #[async_trait]
    impl SecretOps for NoSecrets {
        async fn save_gmail_app_password(&self, _: &str, _: &str) -> Result<(), mixdog_mcp::mcp_error_codes::McpFailure> {
            Ok(())
        }
        async fn forget_gmail_app_password(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        async fn save_oauth_client_secret(&self, _: &str, _: &str) -> Result<(), String> {
            Ok(())
        }
        async fn clear_oauth(&self, _: &Value) -> Result<bool, String> {
            Ok(false)
        }
        async fn read_secret(&self, _: &str) -> Result<Option<String>, String> {
            Ok(None)
        }
        async fn write_secret(&self, _: &str, _: Option<&str>) -> Result<(), String> {
            Ok(())
        }
        fn forget_account_health(&self, _: &str) {}
        fn configured_servers(&self) -> Map<String, Value> {
            Map::new()
        }
    }

    struct NoToasts;
    impl SessionToasts for NoToasts {
        fn closed(&self) -> bool {
            false
        }
        fn incarnation(&self, _: &str) -> Option<Arc<dyn Incarnation>> {
            None
        }
    }

    struct OneThreadSurface {
        cwd: PathBuf,
        scope: String,
    }
    #[async_trait]
    impl McpSurface for OneThreadSurface {
        async fn current_cwd(&self, _: Option<&str>) -> Result<PathBuf, String> {
            Ok(self.cwd.clone())
        }
        async fn thread_scope(&self, thread: &str) -> Result<Option<String>, String> {
            Ok((thread == "t-connecting").then(|| self.scope.clone()))
        }
        async fn thread_scope_state(&self, thread: &str) -> Result<ThreadScopeState, String> {
            Ok(if thread == "t-connecting" { ThreadScopeState::Active(Some(self.scope.clone())) } else { ThreadScopeState::Missing })
        }
        async fn adopt_thread_scope(&self, _: &str, _: Option<&str>, scope: &str) -> Result<Option<String>, String> {
            Ok(Some(scope.to_owned()))
        }
        async fn refresh_surface(&self) {}
        async fn tool_names(&self) -> Result<Vec<String>, String> {
            Ok(Vec::new())
        }
        fn open_browser(&self, _: &str) {}
        fn announce_plugins(&self) {}
        async fn flush_skills_save(&self) {}
    }

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stuck_url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let accepted = Arc::new(Notify::new());
    let accepted_task = accepted.clone();
    let server_task = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            held.push(stream);
            accepted_task.notify_waiters();
        }
    });

    let tokens = mixdog_rt::testing::tokens();
    let io = McpIo { spawn: tokens.spawn_io, durability: tokens.durability_io, cpu: tokens.cpu_bulk };
    let dir = tempfile::tempdir().unwrap();
    let hub = McpHub::new(io, dir.path().join("artifacts"), OutputPolicy::default());
    let agent = Arc::new(MemConfig(Mutex::new(
        json!({
            "mcpServers": {
                "stuck": { "type": "http", "url": stuck_url },
                "off": { "type": "http", "url": "http://127.0.0.1:1/mcp", "enabled": false }
            }
        })
        .as_object()
        .unwrap()
        .clone(),
    )));
    let surface = Arc::new(OneThreadSurface { cwd: dir.path().to_path_buf(), scope: "s-connecting".to_owned() });
    let env = OAuthEnv { store: Arc::new(MemoryStore::default()), plugin_data: dir.path().to_path_buf(), io: io.durability, installation: None };
    let glue = McpGlue::new(GlueInputs {
        hub: hub.clone(),
        config: agent.clone(),
        admin: Arc::new(PluginAdmin::new(dir.path().to_path_buf(), Arc::new(NoGit), Arc::new(|| {}))),
        declarations: Arc::new(DeclarationCache::new()),
        maintenance: tokens.maintenance_io,
        oauth_env: env,
        env: Env::default(),
        surface: surface.clone(),
        health: Arc::new(AccountHealth::default()),
        login_feeds: Arc::new(LoginFeeds::new(Arc::new(MockScopedFeeds::new(MockLimits::default())))),
    });
    let skills_watch = SkillsWatch::new();
    let skill_catalog = SkillCatalog::new(dir.path().to_path_buf(), tokens.maintenance_io, Arc::new(|_| Vec::new()), Arc::new(NoSkillSettings), &skills_watch);
    let service = McpService::new(
        agent,
        Arc::new(GlueHost::new(glue.clone(), skill_catalog)),
        glue.clone(),
        Arc::new(McpServerSecrets::new(Arc::new(NoSecrets), Env::default())),
        Path::new("/home/user").to_path_buf(),
        Arc::new(NoToasts),
    );

    let accepted_wait = accepted.notified();
    glue.start("s-connecting", "t-connecting", dir.path()).unwrap();
    tokio::time::timeout(BARRIER, accepted_wait).await.expect("stuck server accepted connect");

    let Reply::Value(connecting_status) = service
        .call(CoreRequest { method: Method("mcp/mcpStatus"), params: json!({ "threadId": "t-connecting" }), op: None, ctx: CallContext::internal("test") })
        .await
        .unwrap()
    else {
        panic!("expected Reply::Value");
    };
    let status_of = |status: &Value, name: &str| status["servers"].as_array().unwrap().iter().find(|row| row["name"] == name).unwrap()["status"].clone();
    assert_eq!(connecting_status["scopeOpen"], json!(true));
    assert_eq!(status_of(&connecting_status, "stuck"), json!("pending"));
    assert_eq!(status_of(&connecting_status, "off"), json!("disabled"));

    glue.release("t-connecting");
    let Reply::Value(closed_status) = service
        .call(CoreRequest { method: Method("mcp/mcpStatus"), params: json!({ "threadId": "t-connecting" }), op: None, ctx: CallContext::internal("test") })
        .await
        .unwrap()
    else {
        panic!("expected Reply::Value");
    };
    assert_eq!(closed_status["scopeOpen"], json!(false));
    assert_eq!(status_of(&closed_status, "stuck"), json!("disconnected"));

    hub.close_all().await;
    server_task.abort();
}
