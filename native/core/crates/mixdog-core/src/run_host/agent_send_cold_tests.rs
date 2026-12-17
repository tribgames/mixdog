//! Cold-session regression tests for route-less agent sends over the production SQLite index,
//! `StoreThreads`, `SessionDirectory`, `StoreWorkers`, `AgentRegistry`, `AgentSendWorld`, and
//! `SendFlowImpl`.

use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use mixdog_agent::agent_tool::board::JobBoard;
use mixdog_agent::agent_tool::flow::early::EarlyNotice;
use mixdog_agent::agent_tool::flow::job_starter::JobStarter;
use mixdog_agent::agent_tool::flow::reconcile::JobHandle;
use mixdog_agent::agent_tool::flow::seams::AssistantText;
use mixdog_agent::agent_tool::flow::seams::OwnerNotify;
use mixdog_agent::agent_tool::flow::seams::ReviewHandle;
use mixdog_agent::agent_tool::flow::seams::SubagentEvents;
use mixdog_agent::agent_tool::flow::seams::TaskStarts;
use mixdog_agent::agent_tool::flow::seams::TurnError;
use mixdog_agent::agent_tool::flow::seams::TurnRequest;
use mixdog_agent::agent_tool::flow::seams::TurnResult;
use mixdog_agent::agent_tool::flow::seams::TurnReviews;
use mixdog_agent::agent_tool::flow::seams::TurnSessions;
use mixdog_agent::agent_tool::flow::seams::WorkerInbox;
use mixdog_agent::agent_tool::flow::send::SendFlowDeps;
use mixdog_agent::agent_tool::flow::send::SendFlowImpl;
use mixdog_agent::agent_tool::flow::turn::TurnRunner;
use mixdog_agent::agent_tool::flow::worker_turns::Claim;
use mixdog_agent::agent_tool::flow::worker_turns::TurnOwner;
use mixdog_agent::agent_tool::flow::world::SpawnContext;
use mixdog_agent::agent_tool::host::CloseOptions;
use mixdog_agent::agent_tool::host::DispatchOptions;
use mixdog_agent::agent_tool::host::Hide;
use mixdog_agent::agent_tool::host::Registry;
use mixdog_agent::agent_tool::host::Sessions;
use mixdog_agent::agent_tool::scope::Scope;
use mixdog_agent::agent_tool::views::JobViews;
use mixdog_agent::agent_tool::views::WorkerFacts;
use mixdog_agent::agent_tool::views::WorkerLive;
use mixdog_agent::agent_tool::views::Workers;
use mixdog_ai::service::admin_route::Obj;
use mixdog_core_api::domain::mock::MockFileService;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_ports::ports::route::FollowOptions;
use mixdog_core_ports::ports::route::Route;
use mixdog_core_session::session::agent_registry::ReapWindow;
use mixdog_core_session::session::run_stamps::Records;
use mixdog_core_session::session::thread_state::SessionThreads;
use mixdog_tools::orch::agent::AgentReply;
use mixdog_tools::orch::agent::HideFailed;
use serde_json::Value;
use serde_json::json;
use tokio::sync::oneshot;

use super::admission::Limits;
use super::admission::ResourceAdmission;
use super::agent_inputs::FileEnvironment;
use super::agent_send_world::AgentConfig;
use super::agent_send_world::AgentSendWorld;
use super::agent_send_world::ThreadHeaders;
use super::agent_send_world::tests::NoBots;
use super::agent_send_world::tests::NoRuns;
use super::agent_send_world::tests::Now;
use super::agent_send_world::tests::Queue;
use super::agent_send_world::tests::Routes;
use super::agent_send_world::tests::Sizes;
use super::agent_send_world::tests::Stored;
use super::pool_store_tests::NOW;
use super::pool_store_tests::world_with_reap;

struct TestConfig(Obj);

impl AgentConfig for TestConfig {
    fn agent(&self) -> Obj {
        self.0.clone()
    }
}

struct Noop;

impl ReapWindow for Noop {
    fn terminal_reap_ms(&self, _: &str) -> f64 {
        3_600_000.0
    }
}

#[async_trait]
impl Sessions for Noop {
    async fn rehydrate_agent_sessions(&self) -> bool {
        true
    }
    async fn read_session_handoff(&self, _: &str) -> Option<String> {
        None
    }
    async fn close_session(&self, _: &str, _: &str, _: CloseOptions) -> bool {
        true
    }
    async fn close_turn(&self, _: &str, _: &str, _: &str) -> bool {
        true
    }
    async fn descendant_session_ids(&self, _: &str) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    fn clear_statusline_route(&self, _: &str) {}
    async fn hide_sessions(&self, _: &[Hide]) -> Vec<HideFailed> {
        Vec::new()
    }
    async fn reveal_session(&self, _: &str) {}
    async fn is_hidden(&self, _: &str) -> bool {
        false
    }
}

impl TaskStarts for Noop {
    fn record(&self, _: &str, _: &str) {}
}

impl ReviewHandle for Noop {
    fn complete(&self, _: Vec<String>) {}
}

impl TurnReviews for Noop {
    fn begin(&self, _: &str, _: &str, _: &str, _: &str) -> Box<dyn ReviewHandle> {
        Box::new(Noop)
    }
}

impl SubagentEvents for Noop {
    fn start(&self, _: &str, _: &str, _: &str) {}
    fn stop(&self, _: &str, _: &str, _: &str, _: &str) {}
}

impl WorkerInbox for Noop {
    fn enqueue_completion(&self, _: &str, _: &str, _: &Value) -> bool {
        false
    }
}

impl OwnerNotify for Noop {
    fn notify(&self, _: &str, _: &str, _: &Value) -> bool {
        true
    }
}

#[async_trait]
impl Workers for Noop {
    async fn session(&self, _: &str) -> Option<WorkerFacts> {
        None
    }
    fn live(&self, _: &str) -> WorkerLive {
        WorkerLive::default()
    }
    async fn entries(&self, _: bool, _: &Scope) -> Vec<(String, WorkerFacts)> {
        Vec::new()
    }
}

#[async_trait]
impl TurnOwner for Noop {
    fn claim(&self, _: &str, _: Option<Arc<JobHandle>>) -> Claim {
        Claim::custom("sub-1".into(), Box::new(|_| {}))
    }
    fn observe(&self, _: &str) -> bool {
        true
    }
}

/// Captures turn dispatch without opening the cold session actor in `SessionDirectory`.
struct SignalTurns(Mutex<Option<oneshot::Sender<()>>>);

#[async_trait]
impl TurnSessions for SignalTurns {
    async fn message_count(&self, _: &str) -> usize {
        0
    }
    async fn assistant_texts(&self, _: &str, _: usize) -> Vec<AssistantText> {
        Vec::new()
    }
    fn not_done_report(&self, _: &str) -> String {
        String::new()
    }
    async fn run_turn(&self, _: TurnRequest) -> Result<TurnResult, TurnError> {
        if let Some(tx) = self.0.lock().unwrap().take() {
            let _ = tx.send(());
        }
        Ok(TurnResult { content: "ok".into(), ..TurnResult::default() })
    }
    fn unload_runtime(&self, _: &str, _: &str) {}
}

fn neon_fallback() -> Value {
    json!({
        "provider": "google",
        "model": "gemini-4-neon",
        "effort": "xhigh",
        "fast": false,
        "effortAuto": false,
        "contextPercent": 100,
        "contextTokens": 500000,
    })
}

fn fallback_preset_config(fallback: &Value) -> Value {
    json!({
        "modules": { "autoEffort": { "enabled": false } },
        "presets": [{
            "id": "coding-heavy",
            "name": "CODING HEAVY",
            "provider": "anthropic-oauth",
            "model": "claude-opus-4-8",
            "effort": "high",
            "fast": false,
            "effortAuto": false,
            "account": "primary-acct",
            "contextTokens": 200000,
            "fallbacks": [fallback],
        }],
        "agents": { "heavy-worker": "coding-heavy" },
    })
}

fn active_fallback_header(cwd: &str, fallback: &Value) -> Obj {
    json!({
        "parentSessionId": "sess_lead",
        "ownerSessionId": "sess_lead",
        "visibility": "agent-only",
        "owner": "agent",
        "agent": "heavy-worker",
        "agentTag": "heavy1",
        "cwd": cwd,
        "status": "idle",
        "closed": false,
        "createdAt": NOW - 5000,
        "updatedAt": NOW - 1000,
        "lastUsedAt": NOW - 1000,
        "presetName": "AGENT HEAVY-WORKER",
        "provider": "google",
        "model": "gemini-4-neon",
        "effort": "xhigh",
        "fast": false,
        "effortAuto": false,
        "contextPercent": 100,
        "contextTokens": 500000,
        "selectedContextWindow": 500000,
        "routeFallbackSource": { "preset": "coding-heavy" },
        "routeFallbacks": [fallback],
        "routeFallbackPrimary": {
            "provider": "anthropic-oauth",
            "model": "claude-opus-4-8",
            "effort": "high",
            "fast": false,
            "effortAuto": false,
            "account": "primary-acct",
            "contextTokens": 200000,
            "selectedContextWindow": 200000,
        },
        "routeFallbackIndex": 1,
        "routeFallbackFailures": [{
            "provider": "anthropic-oauth",
            "model": "claude-opus-4-8",
            "kind": "quota_exhausted",
            "error": "quota exhausted",
        }],
        "worker": {
            "tag": "heavy1",
            "sessionId": "sess_worker",
            "agent": "heavy-worker",
            "ownerSessionId": "sess_lead",
            "parentSessionId": "sess_lead",
            "cwd": cwd,
            "status": "idle",
            "startedAt": NOW - 5000,
            "settledAt": NOW - 1000,
            "settledTurn": 0,
        },
    })
    .as_object()
    .cloned()
    .unwrap()
}

async fn seed_cold_worker(fallback: &Value) -> tempfile::TempDir {
    let data = tempfile::tempdir().expect("tempdir");
    let cwd = data.path().to_string_lossy().into_owned();
    let initial = world_with_reap(data, &[], Arc::new(Noop), |store| store).await;
    initial.directory.create_with_id(ThreadId::from("sess_worker"), active_fallback_header(&cwd, fallback), json!({})).await.expect("create worker");
    initial.directory.shutdown().await;
    initial.index.close();
    initial.data
}

async fn dispatch_cold_send(
    data: tempfile::TempDir,
    config: Value,
    records: Option<Arc<dyn Records>>,
) -> (tempfile::TempDir, Vec<(String, Route, FollowOptions)>, bool) {
    let cwd = data.path().to_string_lossy().into_owned();
    let id = ThreadId::from("sess_worker");
    let store = world_with_reap(data, &[], Arc::new(Noop), |s| s).await;
    store.index.reconciled().await.expect("index reconciled");
    let scope = Scope { caller_session_id: Some("sess_lead".into()), host_pid: None };
    store.registry.refresh_tags_from_sessions(false, &scope).await.expect("refresh registry");
    assert!(store.directory.handle(&id).is_none(), "worker must start unloaded");

    let routes = Arc::new(Routes::default());
    let world = Arc::new(AgentSendWorld {
        sessions: store.registry.clone(),
        live: store.directory.clone(),
        runtime: store.directory.clone(),
        blob_sizes: Arc::new(Sizes(Vec::new())),
        clock: Arc::new(Now),
        config: Arc::new(TestConfig(config.as_object().cloned().unwrap())),
        bots: Arc::new(NoBots),
        routes: routes.clone(),
        queue: Arc::new(Queue { accept: true, ended: true, submitted: Mutex::default(), sizes: Mutex::default() }),
        records: records.unwrap_or_else(|| store.directory.clone()),
        runs: Arc::new(NoRuns),
        headers: Arc::new(ThreadHeaders(Arc::new(SessionThreads::new(store.directory.clone())))),
    });
    let (done_tx, done) = oneshot::channel();
    let turn_sessions = Arc::new(SignalTurns(Mutex::new(Some(done_tx))));
    let clock: Arc<dyn mixdog_agent::env::Clock> = Arc::new(Now);
    let board = JobBoard::new(clock.clone(), None, None);
    let noop = Arc::new(Noop);
    let admission = Arc::new(ResourceAdmission::new(Limits::from_env(1, &|_| None), clock.clone()));
    let starter = Arc::new(JobStarter::new(board.clone(), noop.clone(), turn_sessions.clone(), admission, noop.clone(), Arc::new(|| {})));
    let early = Arc::new(EarlyNotice::new(noop.clone(), clock.clone()));
    let runner = Arc::new(TurnRunner::new(turn_sessions, noop.clone(), noop.clone(), noop.clone(), noop.clone(), early));
    let views = Arc::new(JobViews::new(board, store.registry.clone(), noop.clone(), clock));
    let env = Arc::new(FileEnvironment::new(Arc::new(MockFileService::default()), mixdog_rt::testing::tokens().interactive_io, cwd.clone(), Arc::default()));
    let send =
        Arc::new(SendFlowImpl::new(SendFlowDeps { world, registry: store.registry.clone(), env, views, starter, runner, turns: noop, default_cwd: cwd }));

    let prepared = send.prepare_send(&json!({ "tag": "heavy1", "prompt": "continue" }), &scope).await.expect("prepare send");
    assert!(prepared.route.is_none());
    let notify = SpawnContext { caller_session_id: Some("sess_lead".into()), session_id: Some("sess_lead".into()), ..SpawnContext::default() };
    let reply = send.dispatch_to_existing_session(&prepared, &notify, DispatchOptions::default()).await.expect("dispatch send");
    assert!(matches!(reply, AgentReply::Task { .. }), "expected task reply, got {reply:?}");
    mixdog_rt::time::timeout(Duration::from_secs(10), done).await.expect("send turn dispatched").expect("turn signal");

    let recorded = routes.0.lock().unwrap().clone();
    let loaded = store.directory.handle(&id).is_some();
    store.directory.shutdown().await;
    store.index.close();
    (store.data, recorded, loaded)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn route_less_send_to_cold_agent_on_active_fallback_retains_fallback_without_loading_session() {
    let fallback = neon_fallback();
    let data = seed_cold_worker(&fallback).await;
    let (_data, recorded, loaded) = dispatch_cold_send(data, fallback_preset_config(&fallback), None).await;
    assert!(recorded.is_empty(), "route-less send to a cold agent on an active fallback must not set_route back to primary: {recorded:?}");
    assert!(!loaded, "route check must not load the cold session actor");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unavailable_cold_record_does_not_reset_active_fallback() {
    let fallback = neon_fallback();
    let data = seed_cold_worker(&fallback).await;
    let unavailable: Arc<dyn Records> = Arc::new(Stored(Mutex::default()));
    let (_data, recorded, loaded) = dispatch_cold_send(data, fallback_preset_config(&fallback), Some(unavailable)).await;
    assert!(recorded.is_empty(), "unavailable cold record must not silently reset an active fallback: {recorded:?}");
    assert!(!loaded, "route check must not load the cold session actor");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changed_preset_still_updates_cold_agent_on_active_fallback() {
    let fallback = neon_fallback();
    let data = seed_cold_worker(&fallback).await;
    let mut changed = fallback_preset_config(&fallback);
    changed["presets"][0]["model"] = json!("claude-sonnet-4-6");
    let (_data, recorded, _loaded) = dispatch_cold_send(data, changed, None).await;
    assert_eq!(recorded.len(), 1, "changed preset must still update a cold agent on an active fallback: {recorded:?}");
    assert_eq!(recorded[0].0, "sess_worker");
    assert_eq!(recorded[0].1.get("provider"), Some(&json!("anthropic-oauth")));
    assert_eq!(recorded[0].1.get("model"), Some(&json!("claude-sonnet-4-6")));
}
