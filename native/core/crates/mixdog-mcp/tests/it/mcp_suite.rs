//! MCP plugin suite: the client against a real stdio server process (`mock/server.rs`).
#![allow(clippy::disallowed_methods, reason = "test fixtures read artifacts directly")]

use std::sync::Arc;
use std::time::Duration;

use mixdog_core_api::domain::tool::ToolPart;
use mixdog_mcp::McpHub;
use mixdog_mcp::McpIo;
use mixdog_mcp::McpServer;
use mixdog_mcp::McpServerConfig;
use mixdog_mcp::admission::AdmissionError;
use mixdog_mcp::result::OutputPolicy;
use mixdog_mcp::result::Spiller;
use mixdog_mcp::rpc::RpcClient;
use mixdog_mcp::rpc::RpcError;
use mixdog_mcp::server::CallError;
use mixdog_mcp::server::ConnectStep;
use mixdog_mcp::server::ServerState;
use serde_json::Value;
use serde_json::json;
use tokio_util::sync::CancellationToken;

/// The test function the scripted servers run as (`mixdog_testkit::mcp_server`): nothing unless started as one.
#[test]
fn scripted_server() {
    mixdog_testkit::mcp_server::serve_if_asked();
}

fn text_of(parts: &[ToolPart]) -> String {
    parts.iter().filter_map(|p| if let ToolPart::Text(t) = p { Some(t.as_str()) } else { None }).collect()
}

fn starts(file: &std::path::Path) -> usize {
    std::fs::read_to_string(file).unwrap_or_default().lines().count()
}

fn hook_handler(raw: Value) -> mixdog_mcp::hooks::HookHandler {
    mixdog_mcp::hooks::HookHandler { raw, source: std::path::PathBuf::new(), plugin_root: None, plugin_data: None, untrusted: false }
}

fn mock_bin() -> String {
    mixdog_testkit::bin_exe!("mixdog-mcp-mock-server")
}
fn io() -> McpIo {
    let tokens = mixdog_rt::testing::tokens();
    McpIo { spawn: tokens.spawn_io, durability: tokens.durability_io, cpu: tokens.cpu_bulk }
}
fn config(name: &str, extra: Value) -> McpServerConfig {
    let mut entry = json!({"command": mock_bin()});
    entry.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    let env = std::env::vars().collect();
    McpServerConfig::from_entry(name, &entry, &env).unwrap()
}
fn server(extra: Value, artifacts: &std::path::Path) -> Arc<McpServer> {
    let spiller = Spiller::new(artifacts.to_path_buf(), io().durability);
    McpServer::new(config("mock", extra), io(), spiller, OutputPolicy::default(), None)
}
async fn ready(extra: Value, artifacts: &std::path::Path) -> Arc<McpServer> {
    let server = server(extra, artifacts);
    server.connect().await.unwrap();
    server
}
async fn until(server: &McpServer, wanted: impl Fn(&ServerState) -> bool) {
    let mut rx = server.subscribe();
    let reached = tokio::time::timeout(Duration::from_secs(60), rx.wait_for(|s| wanted(s))).await;
    reached.expect("timed out after 60 s waiting for the server to reach the awaited state").unwrap();
}
async fn call(server: &Arc<McpServer>, tool: &str, args: Value) -> Result<String, CallError> {
    let out = server.call_tool("t1", tool, args, &CancellationToken::new(), None).await?;
    Ok(text_of(&out.parts))
}

#[tokio::test(flavor = "multi_thread")]
async fn lists_every_page_and_calls_a_tool() {
    let dir = tempfile::tempdir().unwrap();
    let server = ready(json!({}), dir.path()).await;
    let catalog = server.catalog().unwrap();
    assert_eq!(catalog.entries.len(), 9, "both pages were followed");
    assert_eq!(catalog.entries[0].qualified, "mcp__mock__echo");
    assert_eq!(catalog.entries[0].annotations.read_only_hint, Some(true));
    assert_eq!(call(&server, "echo", json!({"text": "hi"})).await.unwrap(), "hi");
    assert!(matches!(call(&server, "nope", json!({})).await, Err(CallError::UnknownTool { .. })));
    server.close().await;
}
#[tokio::test(flavor = "multi_thread")]
async fn what_a_result_leaves_out_is_kept_with_the_callers_other_results() {
    let dir = tempfile::tempdir().unwrap();
    let server = ready(json!({}), dir.path()).await;
    for owner in ["sess_a", "sess_a", "../b"] {
        server.call_tool(owner, "big", json!({}), &CancellationToken::new(), None).await.unwrap();
    }
    server.close().await;
    let names =
        |folder: &str| std::fs::read_dir(dir.path().join(folder)).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect::<Vec<_>>();
    let mut folders = names("");
    folders.sort();
    assert_eq!(folders, ["___b", "sess_a"], "nothing lies beside the sessions' folders");
    let kept = names("sess_a");
    assert_eq!(kept.len(), 1, "the same text is kept once");
    assert!(kept[0].len() == 68 && mixdog_store::tool_results::is_result(&kept[0]), "{kept:?}");
}

struct Lead;

#[async_trait::async_trait]
impl mixdog_mcp::result::Conversations for Lead {
    async fn top_of(&self, id: &str) -> Option<String> {
        (id != "sess_unknown").then(|| "sess_lead".to_owned())
    }
}

/// An agent's lies from the start with the conversation at the top above it, told apart from that one's own.
#[tokio::test(flavor = "multi_thread")]
async fn what_an_agents_result_leaves_out_is_kept_with_the_conversation_above() {
    let dir = tempfile::tempdir().unwrap();
    let spiller = Spiller::new(dir.path().to_path_buf(), io().durability);
    let server = McpServer::new(config("mock", json!({})), io(), spiller.clone(), OutputPolicy::default(), None);
    spiller.bind_conversations(std::sync::Arc::new(Lead));
    server.connect().await.unwrap();
    for owner in ["sess_agent", "sess_lead", "sess_unknown"] {
        server.call_tool(owner, "big", json!({}), &CancellationToken::new(), None).await.unwrap();
    }
    server.close().await;
    let names = |folder: &str| {
        let mut names: Vec<_> = std::fs::read_dir(dir.path().join(folder)).unwrap().map(|entry| entry.unwrap().path()).collect();
        names.sort();
        names
    };
    assert_eq!(names("").len(), 2, "none for the agent");
    let marked: Vec<bool> = names("sess_lead").iter().map(|path| mixdog_store::tool_results::is_an_agents(path)).collect();
    assert_eq!(marked.iter().filter(|agents| **agents).count(), 1);
    assert_eq!((marked.len(), names("sess_unknown").len()), (2, 1));
}
/// The clock moves only where this test advances it, and the server reports a progress only when asked for one, so how fast either
/// side runs decides nothing.
#[tokio::test(start_paused = true)]
async fn progress_resets_the_idle_timeout_and_silence_cancels_the_request() {
    // tokio moves a paused clock by itself when it has nothing to poll, but not while a blocking task runs.
    let (still, held) = std::sync::mpsc::channel::<()>();
    tokio::task::spawn_blocking(move || held.recv());
    let dir = tempfile::tempdir().unwrap();
    let server = ready(json!({"timeoutMs": 300, "env": {"MOCK_TOOLS": "[\"paced\", \"hang\", \"cancels\"]"}}), dir.path()).await;

    let paced = {
        let server = Arc::clone(&server);
        tokio::spawn(async move { call(&server, "paced", json!({"steps": 3})).await })
    };
    while server.gate().active() < 1 {
        tokio::task::yield_now().await;
    }
    for _ in 0..3 {
        tokio::time::advance(Duration::from_millis(200)).await;
        assert_eq!(unlisted(&server, "step").await, "stepped");
    }
    assert_eq!(paced.await.unwrap().unwrap(), "paced done", "600 ms in total, never 300 ms without progress");

    let mut hung = std::pin::pin!(call(&server, "hang", json!({})));
    assert!(futures::poll!(hung.as_mut()).is_pending());
    tokio::time::advance(Duration::from_millis(299)).await;
    let early = futures::poll!(hung.as_mut());
    assert!(early.is_pending(), "ended after 299 ms of silence: {early:?}");
    tokio::time::advance(Duration::from_millis(1)).await;
    match futures::poll!(hung.as_mut()) {
        std::task::Poll::Ready(Err(CallError::TimedOut(text))) => {
            assert_eq!(text, "MCP tool call timed out after 300ms without progress (server=\"mock\", tool=\"hang\")");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(call(&server, "cancels", json!({})).await.unwrap(), "1", "server saw notifications/cancelled");

    // The close waits on real time.
    tokio::time::resume();
    drop(still);
    server.close().await;
}
/// A call that keeps reporting progress past `maxTotalTimeoutMs` ends with the text of an idle timeout (`mcpCallTimeout` fires at the cap).
#[tokio::test(flavor = "multi_thread")]
async fn the_total_cap_ends_a_progressing_call_with_the_timeout_text() {
    let dir = tempfile::tempdir().unwrap();
    let server = ready(json!({"timeoutMs": 300, "maxTotalTimeoutMs": 400, "env": {"MOCK_TOOLS": "[\"progress\"]"}}), dir.path()).await;
    let outcome =
        mixdog_rt::time::timeout(Duration::from_secs(5), call(&server, "progress", json!({}))).await.expect("maxTotalTimeoutMs ends the progressing call");
    match outcome {
        Err(CallError::TimedOut(text)) => assert_eq!(text, "MCP tool call timed out after 300ms without progress (server=\"mock\", tool=\"progress\")"),
        other => panic!("{other:?}"),
    }
    server.close().await;
}
#[tokio::test(flavor = "multi_thread")]
async fn caller_cancel_ends_the_call() {
    let dir = tempfile::tempdir().unwrap();
    let server = ready(json!({"timeoutMs": 0}), dir.path()).await;
    let cancel = CancellationToken::new();
    let hung = {
        let server = Arc::clone(&server);
        let cancel = cancel.clone();
        tokio::spawn(async move { server.call_tool("t", "hang", json!({}), &cancel, None).await })
    };
    while server.gate().active() < 1 {
        tokio::task::yield_now().await;
    }
    cancel.cancel();
    let result = hung.await.unwrap();
    assert!(matches!(result, Err(CallError::Rpc(RpcError::Cancelled))), "{result:?}");
    server.close().await;
}
#[tokio::test(flavor = "multi_thread")]
async fn crash_is_a_failed_state_with_the_stderr_tail_and_reconnect_recovers() {
    let dir = tempfile::tempdir().unwrap();
    let server = ready(json!({}), dir.path()).await;
    // `executeMcpTool` (mcp/client.mjs:536-575): a call whose connection ends under it reconnects the server for the
    // next call and is not replayed, since the request may have reached the server; the dead server's stderr follows.
    let crashed = call(&server, "crash", json!({})).await;
    match &crashed {
        Err(CallError::Recovery { message, outcome_unknown: true }) => {
            assert!(
                message.starts_with("Tool call failed: MCP error -32000: Connection closed; MCP server \"mock\" was reconnected for the next call, but this call was not replayed because the request may already have reached the server"),
                "{message}"
            );
            assert!(message.contains("crashing on purpose"), "{message}");
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(&*server.state(), ServerState::Ready(_)), "reconnected by the failed call");
    assert_eq!(call(&server, "echo", json!({"text": "again"})).await.unwrap(), "again");
    // An explicit reconnect still replaces the connection.
    server.reconnect().await.unwrap();
    assert_eq!(call(&server, "echo", json!({"text": "once more"})).await.unwrap(), "once more");
    server.close().await;
}
async fn unlisted(server: &McpServer, tool: &str) -> String {
    let out = server.call_tool_unlisted("t", tool, json!({}), &CancellationToken::new(), None).await.unwrap();
    text_of(&out.parts)
}
/// A server whose connection ended while no call was in flight, with the file its starts are counted in.
async fn died(dir: &std::path::Path, extra: Value) -> (Arc<McpServer>, std::path::PathBuf) {
    let counted = dir.join("starts");
    let mut entry = json!({"env": {"MOCK_STARTS": counted}});
    entry["env"].as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    let server = ready(entry, dir).await;
    assert_eq!(unlisted(&server, "die_soon").await, "dying");
    until(&server, |s| matches!(s, ServerState::Failed { .. })).await;
    assert_eq!(starts(&counted), 1);
    (server, counted)
}
/// `executeMcpTool` (mcp/client.mjs:540-590): a call that finds no live connection (the SDK's `Not connected`) was
/// never delivered, so after the reconnect it is replayed once and its answer is the call's.
#[tokio::test(flavor = "multi_thread")]
async fn a_call_on_a_dead_connection_reconnects_and_is_replayed_once() {
    let dir = tempfile::tempdir().unwrap();
    let (server, counted) = died(dir.path(), json!({})).await;
    assert!(server.catalog().is_some_and(|c| c.entries.iter().any(|e| e.tool == "echo")), "the dead connection's tools stay listed");
    assert_eq!(call(&server, "echo", json!({"text": "after"})).await.unwrap(), "after");
    assert_eq!(starts(&counted), 2, "one reconnect");
    server.close().await;
}
/// `getMcpTools` and `resolveMcpToolTarget` (mcp/client.mjs:232-238, 1622-1633) do not look at liveness: a server whose
/// connection ended by itself still offers its tools, and the call that finds the connection gone reconnects it.
#[tokio::test(flavor = "multi_thread")]
async fn a_dead_connections_tools_stay_offered_and_their_call_reconnects_it() {
    let dir = tempfile::tempdir().unwrap();
    let counted = dir.path().join("starts");
    let hub = McpHub::new(io(), dir.path().join("artifacts"), OutputPolicy::default());
    hub.apply(vec![config("mock", json!({"env": {"MOCK_STARTS": counted}}))]);
    let server = hub.server("mock").unwrap();
    until(&server, |s| matches!(s, ServerState::Ready(_))).await;
    let offered = hub.tools().len();
    assert_eq!(unlisted(&server, "die_soon").await, "dying");
    until(&server, |s| matches!(s, ServerState::Failed { .. })).await;
    assert_eq!(hub.tools().len(), offered, "the dead server's tools are still offered");
    let (target, entry) = hub.resolve("mcp__mock__echo").expect("its tool still resolves");
    assert_eq!(call(&target, &entry.tool, json!({"text": "back"})).await.unwrap(), "back");
    assert_eq!(starts(&counted), 2, "the call reconnected it");
    hub.close_all().await;
}
/// `reconnectMcpServer` (mcp/client.mjs:432-452): the reconnect is shared; calls that failed on the same connection
/// reuse the replacement a peer made instead of each closing a fresh one.
#[tokio::test(flavor = "multi_thread")]
async fn calls_that_fail_together_share_one_reconnect() {
    let dir = tempfile::tempdir().unwrap();
    let (server, counted) = died(dir.path(), json!({})).await;
    let calls: Vec<_> = (0..4)
        .map(|n| {
            let server = Arc::clone(&server);
            tokio::spawn(async move { call(&server, "echo", json!({"text": format!("c{n}")})).await })
        })
        .collect();
    for (n, joined) in calls.into_iter().enumerate() {
        assert_eq!(joined.await.unwrap().unwrap(), format!("c{n}"));
    }
    assert_eq!(starts(&counted), 2, "four calls, one reconnect");
    server.close().await;
}
#[tokio::test(flavor = "multi_thread")]
async fn list_changed_relists_the_catalog() {
    let dir = tempfile::tempdir().unwrap();
    let server = ready(json!({}), dir.path()).await;
    let before = server.catalog().unwrap().digest.clone();
    call(&server, "grow", json!({})).await.unwrap();
    until(&server, |s| matches!(s, ServerState::Ready(r) if r.catalog.entries.len() == 10)).await;
    assert_ne!(server.catalog().unwrap().digest, before);
    server.close().await;
}
fn client_of(server: &McpServer) -> Arc<RpcClient> {
    match &*server.state() {
        ServerState::Ready(ready) => Arc::clone(&ready.client),
        other => panic!("{}", other.describe()),
    }
}

/// A restart of a server this process runs claimed and is closing the process: a connect asked for meanwhile (a hub
/// start, a call's connect) is not answered with the connection being retired, it joins the restart.
#[tokio::test(flavor = "multi_thread")]
async fn a_connect_while_a_restart_closes_the_process_joins_the_restart() {
    let dir = tempfile::tempdir().unwrap();
    let server = ready(json!({}), dir.path()).await;
    let before = client_of(&server);
    let retiring = server.hold_connect(ConnectStep::Retiring);
    let reconnect = tokio::spawn({
        let server = Arc::clone(&server);
        async move { server.reconnect().await }
    });
    retiring.reached.notified().await;
    let joined = server.connect();
    tokio::pin!(joined);
    assert!(futures::poll!(joined.as_mut()).is_pending(), "the connect was answered with the connection being retired");
    retiring.release();
    reconnect.await.unwrap().unwrap();
    joined.await.unwrap();
    let after = client_of(&server);
    assert!(!Arc::ptr_eq(&before, &after), "the restart made a new connection");
    assert!(before.is_closed());
    server.close().await;
}

async fn hub_of_good_busy_and_missing(dir: &std::path::Path) -> Arc<McpHub> {
    let hub = McpHub::new(io(), dir.to_path_buf(), OutputPolicy::default());
    let mut missing = config("missing", json!({}));
    missing.transport = mixdog_mcp::config::TransportConfig::Stdio {
        command: "mixdog-definitely-not-installed".to_owned(),
        args: Vec::new(),
        env: std::env::vars().collect(),
        cwd: None,
        stderr: "pipe".to_owned(),
    };
    hub.apply(vec![config("good", json!({"timeoutMs": 0, "outbound": {"echo": "message"}})), config("busy", json!({"timeoutMs": 0})), missing]);
    for name in ["good", "busy", "missing"] {
        until(&hub.server(name).unwrap(), |s| !matches!(s, ServerState::Starting)).await;
    }
    hub
}
#[tokio::test(flavor = "multi_thread")]
async fn a_hung_or_missing_server_never_blocks_another() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub_of_good_busy_and_missing(dir.path()).await;
    let status = hub.status();
    assert!(status.iter().find(|s| s.name == "missing").unwrap().state.starts_with("failed"));
    assert_eq!(status.iter().find(|s| s.name == "good").unwrap().state, "ready");

    let busy = hub.server("busy").unwrap();
    let cancel = CancellationToken::new();
    let hanging = {
        let (busy, cancel) = (Arc::clone(&busy), cancel.clone());
        tokio::spawn(async move { busy.call_tool("t", "hang", json!({}), &cancel, None).await })
    };
    let good = hub.server("good").unwrap();
    let echoed = mixdog_rt::time::timeout(Duration::from_secs(5), call(&good, "echo", json!({"text": "fast"}))).await;
    assert_eq!(echoed.expect("not blocked by the hung server").unwrap(), "fast");
    cancel.cancel();
    assert!(matches!(hanging.await.unwrap(), Err(CallError::Rpc(RpcError::Cancelled))));
    hub.close_all().await;
}
#[tokio::test(flavor = "multi_thread")]
async fn a_published_tool_resolves_by_its_servers_name_and_reports_its_outbound_kind() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub_of_good_busy_and_missing(dir.path()).await;
    let tools = hub.tools();
    assert!(tools.iter().any(|t| t.spec().name == "mcp__good__echo"));
    assert!(tools.iter().any(|t| t.spec().name == "mcp__busy__echo"));
    assert!(hub.resolve("mcp__good__big").is_some());
    // The session tool set narrows each tool by its own server's scope, found by name.
    let target = hub.tool_target("mcp__good__echo").expect("a listed tool resolves");
    assert_eq!(target.server.name(), "good");
    assert!(target.entry.is_some());
    assert!(hub.tool_target("mcp__nowhere__echo").is_none());
    // The policy asks the resolved tool what a call does outside the machine: `good` declares
    // its `echo` a message, `busy` declares nothing and `echo` is read-only there.
    let echo = hub.tool("mcp__good__echo").expect("a published tool resolves");
    assert_eq!(echo.spec().name, "mcp__good__echo");
    assert_eq!(echo.outbound_kind(&json!({})), Some(mixdog_core_api::domain::approval::ActionKind::Message));
    assert_eq!(hub.tool("mcp__busy__echo").expect("resolves").outbound_kind(&json!({})), None);
    assert!(hub.tool("mcp__good__nothing").is_none() && hub.tool("read").is_none());
    hub.close_all().await;
}
/// A server whose start failed is connected again when its unchanged configuration is applied
/// (Node's reconcile retries a recorded failure, `server-connection.mjs` `reconcileServers`); a
/// connected one keeps its connection.
#[tokio::test(flavor = "multi_thread")]
async fn applying_the_unchanged_configuration_of_a_failed_server_connects_it_again() {
    let dir = tempfile::tempdir().unwrap();
    let down = dir.path().join("down");
    std::fs::write(&down, "").unwrap();
    let hub = McpHub::new(io(), dir.path().join("artifacts"), OutputPolicy::default());
    let files = config("files", json!({"env": {"MOCK_DOWN_WHILE": down}}));
    hub.apply(vec![files.clone()]);
    let first = hub.server("files").unwrap();
    until(&first, |s| !matches!(s, ServerState::Starting)).await;
    assert!(matches!(&*first.state(), ServerState::Failed { .. }));

    std::fs::remove_file(&down).unwrap();
    hub.apply(vec![files.clone()]);
    let again = hub.server("files").unwrap();
    assert!(!matches!(&*again.state(), ServerState::Failed { .. }), "the failed server is connecting again");
    // The connect ends by itself, bounded by the server's startup timeout.
    until(&again, |s| !matches!(s, ServerState::Starting)).await;
    assert!(matches!(&*again.state(), ServerState::Ready(_)), "the server reconnected");
    hub.apply(vec![files]);
    assert!(Arc::ptr_eq(&again, &hub.server("files").unwrap()), "a connected server is kept");
    hub.close_all().await;
}
#[tokio::test(flavor = "multi_thread")]
async fn a_scope_holds_its_own_servers_and_releasing_it_closes_only_them() {
    let dir = tempfile::tempdir().unwrap();
    let hub = McpHub::new(io(), dir.path().to_path_buf(), OutputPolicy::default());
    hub.apply(vec![config("shared", json!({}))]);
    hub.apply_in("runtime-a", vec![config("own", json!({}))]);
    hub.apply_in(" runtime-b ", vec![config("shared", json!({}))]);
    for (scope, name) in [("global", "shared"), ("runtime-a", "own"), ("runtime-b", "shared")] {
        until(&hub.server_in(scope, name).unwrap(), |s| matches!(s, ServerState::Ready(_))).await;
    }
    let names = |scope: &str| -> Vec<String> { hub.tools_in(scope).iter().map(|tool| tool.spec().name.clone()).collect() };
    let of = |scope: &str, server: &str| names(scope).iter().all(|name| name.starts_with(&format!("mcp__{server}__"))) && !names(scope).is_empty();
    assert!(of("runtime-a", "own") && of("global", "shared") && of("runtime-b", "shared"));
    assert_eq!(names(""), names("global"), "an empty id is the default scope");
    assert!(names("runtime-c").is_empty() && !hub.has_scope("runtime-c"), "a scope never connected has nothing");

    assert!(hub.tool_target_in("runtime-a", "mcp__own__echo").is_some());
    assert!(hub.tool_target_in("runtime-b", "mcp__own__echo").is_none(), "another scope's server is not found");
    assert!(hub.tool_target("mcp__own__echo").is_none() && hub.tool("mcp__own__echo").is_none());
    assert!(hub.tool_in("runtime-a", "mcp__own__echo").is_some());
    assert!(hub.tool_in("runtime-b", "mcp__own__echo").is_none(), "a lookup in another scope does not find it");
    assert_eq!(hub.status().len(), 1, "the default scope's status lists its own servers");

    // Changing one scope's servers leaves the others': a scope applied again keeps what is unchanged.
    let before = hub.server_in("runtime-b", "shared").unwrap();
    hub.apply_in("runtime-a", vec![config("own", json!({})), config("more", json!({}))]);
    assert!(Arc::ptr_eq(&before, &hub.server_in("runtime-b", "shared").unwrap()));
    assert_eq!(hub.servers_in("runtime-a").iter().map(|s| s.name().to_owned()).collect::<Vec<_>>(), ["own", "more"]);

    let own = hub.server_in("runtime-a", "own").unwrap();
    hub.release_scope("runtime-a").await;
    assert!(!hub.has_scope("runtime-a") && names("runtime-a").is_empty());
    assert!(matches!(&*own.state(), ServerState::Closed));
    assert!(of("global", "shared") && of("runtime-b", "shared"), "the other scopes are untouched");
    hub.close_all().await;
    assert!(!hub.has_scope("global") && !hub.has_scope("runtime-b"));
}
#[tokio::test(flavor = "multi_thread")]
async fn scopes_with_the_same_stdio_configuration_share_one_process_until_the_last_lets_it_go() {
    let dir = tempfile::tempdir().unwrap();
    let counted = dir.path().join("starts");
    let hub = McpHub::new(io(), dir.path().join("artifacts"), OutputPolicy::default());
    let same = config("mock", json!({"env": {"MOCK_STARTS": counted}}));
    hub.apply_in("s1", vec![same.clone()]);
    hub.apply_in("s2", vec![same.clone()]);
    let (one, two) = (hub.server_in("s1", "mock").unwrap(), hub.server_in("s2", "mock").unwrap());
    assert!(Arc::ptr_eq(&one, &two), "the second scope adopts the first's connection");
    until(&one, |s| matches!(s, ServerState::Ready(_))).await;
    assert_eq!(starts(&counted), 1, "one process for both scopes");
    assert!(hub.held_elsewhere("s1", &one));

    hub.apply_in("s3", vec![config("mock", json!({"env": {"MOCK_STARTS": counted, "MOCK_SCOPE": "s3"}}))]);
    let own = hub.server_in("s3", "mock").unwrap();
    assert!(!Arc::ptr_eq(&own, &one), "another configuration is not shared");
    until(&own, |s| matches!(s, ServerState::Ready(_))).await;
    assert_eq!(starts(&counted), 2);

    assert_eq!(unlisted(&one, "die_soon").await, "dying");
    until(&one, |s| matches!(s, ServerState::Failed { .. })).await;
    hub.apply_in("s2", vec![same.clone()]);
    assert!(Arc::ptr_eq(&hub.server_in("s2", "mock").unwrap(), &one), "the retry connects the shared connection again");
    until(&one, |s| matches!(s, ServerState::Ready(_))).await;
    assert_eq!(starts(&counted), 3, "one new process, for both scopes");
    assert!(Arc::ptr_eq(&hub.server_in("s1", "mock").unwrap(), &one));

    hub.release_scope("s1").await;
    assert!(matches!(&*two.state(), ServerState::Ready(_)), "the other scope keeps the process");
    assert_eq!(call(&two, "echo", json!({"text": "still"})).await.unwrap(), "still");
    assert!(!hub.held_elsewhere("s2", &two));
    hub.release_scope("s2").await;
    assert!(matches!(&*two.state(), ServerState::Closed), "the last scope to let it go closes it");

    // A scope connecting the configuration afterwards starts a process again.
    hub.apply_in("s4", vec![same]);
    let again = hub.server_in("s4", "mock").unwrap();
    assert!(!Arc::ptr_eq(&again, &one));
    until(&again, |s| matches!(s, ServerState::Ready(_))).await;
    assert_eq!(starts(&counted), 4);
    hub.close_all().await;
}
#[tokio::test(flavor = "multi_thread")]
async fn a_shared_connection_admits_each_scopes_calls_by_that_scopes_gate() {
    let dir = tempfile::tempdir().unwrap();
    let hub = McpHub::new(io(), dir.path().join("artifacts"), OutputPolicy::default());
    let same = config("mock", json!({"maxConcurrency": 1, "timeoutMs": 0}));
    hub.apply_in("s1", vec![same.clone()]);
    hub.apply_in("s2", vec![same]);
    let server = hub.server_in("s1", "mock").unwrap();
    assert!(Arc::ptr_eq(&server, &hub.server_in("s2", "mock").unwrap()), "one shared connection");
    until(&server, |s| matches!(s, ServerState::Ready(_))).await;
    assert!(!Arc::ptr_eq(&server.gate_in("s1"), &server.gate_in("s2")), "each scope has its own gate");
    assert!(Arc::ptr_eq(&server.gate_in("s1"), &server.gate_in("s1")));
    let call_in = |scope: &'static str, tool: &'static str, cancel: CancellationToken| {
        let server = Arc::clone(&server);
        tokio::spawn(async move {
            let out = server.call_tool_in(scope, scope, tool, json!({"text": scope}), &cancel, None).await?;
            Ok::<String, CallError>(text_of(&out.parts))
        })
    };
    let hanging = CancellationToken::new();
    let held = call_in("s1", "hang", hanging.clone());
    while server.gate_in("s1").active() < 1 {
        tokio::task::yield_now().await;
    }
    let waiting = call_in("s1", "echo", CancellationToken::new());
    while server.gate_in("s1").queued() < 1 {
        tokio::task::yield_now().await;
    }
    let elsewhere = call_in("s2", "echo", CancellationToken::new());
    let answered = tokio::time::timeout(Duration::from_secs(30), elsewhere).await.expect("the other scope's call is not queued behind the first's");
    assert_eq!(answered.unwrap().unwrap(), "s2");

    hub.release_scope("s1").await;
    match waiting.await.unwrap() {
        Err(CallError::Admission(AdmissionError::Closed(reason))) => assert_eq!(reason, "MCP mock disconnected"),
        other => panic!("{other:?}"),
    }
    assert!(matches!(&*server.state(), ServerState::Ready(_)), "the other scope keeps the connection");
    hanging.cancel();
    assert!(held.await.unwrap().is_err());
    hub.close_all().await;
}
#[tokio::test(flavor = "multi_thread")]
async fn an_mcp_tool_hook_runs_the_tool_and_a_timeout_cancels_it() {
    use mixdog_mcp::hook_runner::run_mcp_tool_handler;
    let dir = tempfile::tempdir().unwrap();
    let hub = McpHub::new(io(), dir.path().to_path_buf(), OutputPolicy::default());
    hub.apply(vec![config("mock", json!({}))]);
    let server = hub.server("mock").unwrap();
    until(&server, |s| matches!(s, ServerState::Ready(_))).await;
    let cancel = CancellationToken::new();

    let echo = hook_handler(json!({"type": "mcp_tool", "server": "mock", "tool": "echo"}));
    let ran = run_mcp_tool_handler(&hub, None, &echo, json!({"text": "from hook"}), "PreToolUse", &cancel).await;
    assert_eq!((ran.exit_code, ran.stdout.as_str(), ran.timed_out), (0, "from hook", false));

    let hang = hook_handler(json!({"type": "mcp_tool", "tool": "mcp__mock__hang", "timeout": 0.3}));
    let ran = run_mcp_tool_handler(&hub, None, &hang, json!({}), "PreToolUse", &cancel).await;
    assert_eq!((ran.exit_code, ran.timed_out), (-1, true));
    // The hook's own limit ended it, not the server's call timeout, whose text names the server and the tool.
    assert_eq!(ran.stderr, "mcp_tool hook timed out: mcp__mock__hang");

    let none = hook_handler(json!({"type": "mcp_tool"}));
    let ran = run_mcp_tool_handler(&hub, None, &none, json!({}), "PreToolUse", &cancel).await;
    assert_eq!(ran.stderr, "mcp_tool handler missing tool name");
    hub.close_all().await;
}
/// An `mcp_tool` hook finds its tool among the servers of the scope its session holds
/// (`scopeId: rt.mcpScopeId`, `boot/infrastructure.mjs:97`), never another session's.
#[tokio::test(flavor = "multi_thread")]
async fn an_mcp_tool_hook_runs_in_its_sessions_scope_only() {
    use mixdog_mcp::hook_runner::run_mcp_tool_handler;
    let dir = tempfile::tempdir().unwrap();
    let hub = McpHub::new(io(), dir.path().to_path_buf(), OutputPolicy::default());
    hub.apply_in("session-a", vec![config("mock", json!({}))]);
    until(&hub.server_in("session-a", "mock").unwrap(), |s| matches!(s, ServerState::Ready(_))).await;
    let cancel = CancellationToken::new();
    let echo = hook_handler(json!({"type": "mcp_tool", "server": "mock", "tool": "echo"}));

    let own = run_mcp_tool_handler(&hub, Some("session-a"), &echo, json!({"text": "from a"}), "PreToolUse", &cancel).await;
    assert_eq!((own.exit_code, own.stdout.as_str()), (0, "from a"));
    let other = run_mcp_tool_handler(&hub, Some("session-b"), &echo, json!({"text": "from b"}), "PreToolUse", &cancel).await;
    assert_eq!(other.stderr, "MCP server \"mock\" not connected", "another session's server is not used");
    let none = run_mcp_tool_handler(&hub, None, &echo, json!({"text": "from none"}), "PreToolUse", &cancel).await;
    assert_eq!(none.stderr, "MCP server \"mock\" not connected", "a session with no scope reads the default scope, which holds nothing here");
    hub.close_all().await;
}
/// `extension-scopes.test.mjs` "a live MCP registry is filtered per session cwd, cascading the plugin scope from owner
/// metadata": a plugin's server is limited by the plugin's scope as well as its own.
#[tokio::test(flavor = "multi_thread")]
async fn a_live_registry_is_filtered_per_cwd_with_the_owning_plugins_scope() {
    use mixdog_mcp::scopes::ExtensionScopes;
    let dir = tempfile::tempdir().unwrap();
    let hub = McpHub::new(io(), dir.path().join("artifacts"), OutputPolicy::default());
    hub.apply_in(
        "scope-test",
        vec![config("UnityMCP", json!({})), config("plugin-unity-tools", json!({"_mixdogPlugin": {"id": "unity", "key": "tools"}})), config("demo", json!({}))],
    );
    for name in ["UnityMCP", "plugin-unity-tools", "demo"] {
        until(&hub.server_in("scope-test", name).unwrap(), |s| matches!(s, ServerState::Ready(_))).await;
    }
    let (a, b) = (dir.path().join("alpha"), dir.path().join("beta"));
    let servers = |scopes: &ExtensionScopes, cwd: &std::path::Path| {
        let mut names: Vec<String> = hub
            .tools_for_cwd("scope-test", scopes, cwd)
            .iter()
            .filter_map(|tool| tool.spec().name.strip_prefix("mcp__")?.split_once("__").map(|(server, _)| server.to_owned()))
            .collect();
        names.dedup();
        names
    };
    let scoped = ExtensionScopes::from_config(&json!({"mcp": {"UnityMCP": [b.to_string_lossy()]}, "plugins": {"unity": [b.to_string_lossy()]}}));
    assert_eq!(servers(&scoped, &a), ["demo"]);
    assert_eq!(servers(&scoped, &b.join("Assets")), ["UnityMCP", "plugin-unity-tools", "demo"]);
    // No scopes at all: the live catalog passes through untouched.
    assert_eq!(hub.tools_for_cwd("scope-test", &ExtensionScopes::default(), &a).len(), hub.tools_in("scope-test").len());
    hub.close_all().await;
}
