//! The tool pool's plug-ins against the real Node (`fixtures/tool-pool`, recorded by
//! `benchmarks/rust-core/recorders/record-tool-pool.mjs`): the caller facts, the tool list a
//! turn sees, the `call_tool` hand-off; and the session port's rules.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;

use async_trait::async_trait;
use mixdog_core_api::CoreError;
use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::mock::MockApprovalGate;
use mixdog_core_api::domain::mock::MockFileService;
use mixdog_core_api::domain::mock::MockProcessManager;
use mixdog_core_api::domain::mock::MockProgress;
use mixdog_core_api::domain::tool::SurfaceKind;
use mixdog_core_api::domain::tool::Tool;
use mixdog_core_api::domain::tool::ToolContext;
use mixdog_core_api::domain::tool::ToolIo;
use mixdog_core_api::domain::tool::ToolPart;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_ports::ports::run_stamps::RunStamps;
use mixdog_core_ports::ports::threads::Section;
use mixdog_core_ports::ports::threads::ThreadState;
use mixdog_protocol::ToolCallId;
use mixdog_protocol::TurnId;
use mixdog_services::bots::HeartbeatSessions;
use mixdog_store::schema::record::Header;
use mixdog_tools::orch::ports::CallerFacts;
use mixdog_tools::orch::session::RenameError;
use mixdog_tools::orch::session::SessionPort;
use mixdog_tools::orch::session::SidebarFlag;
use mixdog_tools::orch::session::TaskOrigin;
use mixdog_tools::orch::util::PortError;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use mixdog_core::run_host::tool_pool::callers::ThreadCallers;
use mixdog_core::run_host::tool_pool::session_output::ListPage;
use mixdog_core::run_host::tool_pool::session_port::AiTitleSetting;
use mixdog_core::run_host::tool_pool::session_port::BotIds;
use mixdog_core::run_host::tool_pool::session_port::BotRow;
use mixdog_core::run_host::tool_pool::session_port::BotWorld;
use mixdog_core::run_host::tool_pool::session_port::DirectorySessionPort;
use mixdog_core::run_host::tool_pool::session_port::LiveWork;
use mixdog_core::run_host::tool_pool::session_port::ProjectList;
use mixdog_core::run_host::tool_pool::session_port::SessionPortParts;
use mixdog_core::run_host::tool_pool::session_port::SessionWork;
use mixdog_core::run_host::tool_pool::session_port::Suggestions;
use mixdog_core::run_host::tool_pool::session_port::ThreadCatalog;
use mixdog_core::run_host::tool_pool::session_port::ThreadRequests;
use mixdog_core::run_host::unattended::UnattendedRunRegistry;

/// A thread store of headers, with the compare-and-set patch the session actor does.
#[derive(Default)]
struct Threads(Mutex<HashMap<String, Header>>);

impl Threads {
    fn with(id: &str, header: Value) -> Arc<Self> {
        let threads = Self::default();
        threads.0.lock().expect("threads").insert(id.to_owned(), header.as_object().expect("object").clone());
        Arc::new(threads)
    }

    fn header_of(&self, id: &str) -> Header {
        self.0.lock().expect("threads").get(id).cloned().expect("thread")
    }
}

fn missing(thread: &ThreadId) -> PortError {
    PortError::NotFound { target: thread.as_str().to_owned(), message: format!("session: {} is unavailable", thread.as_str()) }
}

#[async_trait]
impl ThreadState for Threads {
    async fn header(&self, thread: &ThreadId) -> Result<Header, PortError> {
        self.0.lock().expect("threads").get(thread.as_str()).cloned().ok_or_else(|| missing(thread))
    }

    async fn patch_header(&self, thread: &ThreadId, set: Map<String, Value>, unset: Vec<String>) -> Result<(), PortError> {
        let mut threads = self.0.lock().expect("threads");
        let header = threads.get_mut(thread.as_str()).ok_or_else(|| missing(thread))?;
        header.extend(set);
        header.retain(|key, _| !unset.contains(key));
        Ok(())
    }

    async fn patch_header_at(
        &self,
        thread: &ThreadId,
        at: &mixdog_core_ports::ports::threads::RunFence,
        expect: Map<String, Value>,
        set: Map<String, Value>,
        unset: Vec<String>,
    ) -> Result<mixdog_core_ports::ports::threads::FencedPatch, PortError> {
        mixdog_core_ports::ports::threads::patch_at_rest(self, thread, at, expect, set, unset).await
    }

    async fn patch_header_if(
        &self,
        thread: &ThreadId,
        expect: Map<String, Value>,
        set: Map<String, Value>,
        unset: Vec<String>,
    ) -> Result<Option<Map<String, Value>>, PortError> {
        let current = {
            let threads = self.0.lock().expect("threads");
            let header = threads.get(thread.as_str()).ok_or_else(|| missing(thread))?;
            expect.keys().map(|key| (key.clone(), header.get(key).cloned().unwrap_or(Value::Null))).collect::<Map<_, _>>()
        };
        if current != expect {
            return Ok(Some(current));
        }
        self.patch_header(thread, set, unset).await.map(|()| None)
    }

    async fn store_header(&self, thread: &ThreadId, write: mixdog_core_ports::ports::threads::HeaderWrite) -> mixdog_core_ports::ports::threads::HeaderStored {
        mixdog_core_ports::ports::threads::HeaderStored::of_patch(self.patch_header(thread, write.set, write.unset).await)
    }
    fn log_identity(&self, _: &ThreadId) -> Option<String> {
        None
    }
    /// This fake holds nothing but the header it answers.
    async fn held_fields(
        &self,
        thread: &ThreadId,
        keys: &'static [&'static str],
    ) -> Result<serde_json::Map<String, serde_json::Value>, mixdog_tools::orch::util::PortError> {
        Ok(mixdog_core_ports::ports::threads::held_of(&self.header(thread).await?, keys))
    }
    async fn publish(&self, _: &ThreadId, _: Section) -> Result<(), PortError> {
        Ok(())
    }
}

struct NoStamps;

#[async_trait]
impl RunStamps for NoStamps {
    async fn stamp_of(&self, _: &ThreadId) -> Option<Value> {
        None
    }
}

#[tokio::test]
async fn a_user_is_available_unless_the_session_has_no_approval_surface() {
    let marks = HeartbeatSessions::new();
    let registry = UnattendedRunRegistry::new(Arc::new(NoStamps));
    let threads = Threads::with("sess_a", json!({}));
    threads.0.lock().expect("threads").insert("sess_b".into(), json!({ "approvalMode": "implicit" }).as_object().expect("object").clone());
    let callers = ThreadCallers::new(threads, marks, registry);
    assert!(callers.user_available(&ThreadId::from("sess_a")).await);
    assert!(!callers.user_available(&ThreadId::from("sess_b")).await);
    assert!(!callers.user_available(&ThreadId::from("sess_gone")).await);
}

#[tokio::test]
async fn can_ask_user_decides_per_caller_kind() {
    use mixdog_tools::policy::RunKind;

    let marks = HeartbeatSessions::new();
    let registry = UnattendedRunRegistry::new(Arc::new(NoStamps));
    let threads = Threads::with("sess_human", json!({}));
    {
        let mut map = threads.0.lock().expect("threads");
        for (id, header) in [
            ("sess_cli", json!({ "sourceType": "cli" })),
            ("sess_home_lead", json!({})),
            ("sess_home_bot", json!({})),
            ("sess_rmem_room01_bot", json!({})),
            ("sess_implicit", json!({ "approvalMode": "implicit" })),
            ("sess_rmem_room01_quiet", json!({ "approvalMode": "implicit" })),
            ("sess_worker", json!({ "owner": "agent", "parentSessionId": "sess_human" })),
            ("sess_headless", json!({ "sourceType": "webhook" })),
            ("sess_beat", json!({})),
        ] {
            map.insert(id.into(), header.as_object().expect("object").clone());
        }
    }
    marks.mark("sess_beat");
    let callers = ThreadCallers::new(threads, marks, registry.clone());

    assert!(callers.can_ask_user(&ThreadId::from("sess_human")).await, "human desktop chat can ask");
    assert!(callers.can_ask_user(&ThreadId::from("sess_cli")).await, "human CLI chat can ask");
    assert!(callers.can_ask_user(&ThreadId::from("sess_home_lead")).await, "Mixy home chat can ask");
    assert!(callers.can_ask_user(&ThreadId::from("sess_home_bot")).await, "attended bot home can ask");
    assert!(callers.can_ask_user(&ThreadId::from("sess_rmem_room01_bot")).await, "room member with approval surface can ask");

    assert!(!callers.can_ask_user(&ThreadId::from("sess_implicit")).await, "implicit approvalMode has no user");
    assert!(!callers.can_ask_user(&ThreadId::from("sess_rmem_room01_quiet")).await, "room member without approval surface cannot ask");
    assert!(!callers.can_ask_user(&ThreadId::from("sess_worker")).await, "delegated agent worker cannot ask");
    assert!(!callers.can_ask_user(&ThreadId::from("sess_headless")).await, "non-interactive source cannot ask");
    assert!(!callers.can_ask_user(&ThreadId::from("sess_beat")).await, "heartbeat session cannot ask");
    assert!(!callers.can_ask_user(&ThreadId::from("sess_gone")).await, "missing thread cannot ask");

    let schedule_mark = registry.mark("sess_home_bot", RunKind::Schedule, "bot", "daily");
    assert!(!callers.can_ask_user(&ThreadId::from("sess_home_bot")).await, "unattended schedule run on bot home cannot ask");
    drop(schedule_mark);
    assert!(callers.can_ask_user(&ThreadId::from("sess_home_bot")).await, "attended bot home can ask again after schedule finishes");

    let webhook_mark = registry.mark("sess_home_lead", RunKind::Webhook, "lead", "hook");
    assert!(!callers.can_ask_user(&ThreadId::from("sess_home_lead")).await, "unattended webhook run on Mixy home cannot ask");
    drop(webhook_mark);
}

#[tokio::test]
async fn a_user_attends_a_worker_delegated_under_a_session_they_can_answer_in() {
    use mixdog_tools::policy::RunKind;

    let marks = HeartbeatSessions::new();
    let registry = UnattendedRunRegistry::new(Arc::new(NoStamps));
    let threads = Threads::with("sess_human", json!({}));
    {
        let mut map = threads.0.lock().expect("threads");
        for (id, header) in [
            ("sess_home_bot", json!({})),
            ("sess_worker", json!({ "owner": "agent", "parentSessionId": "sess_human" })),
            ("sess_sub", json!({ "owner": "agent", "parentSessionId": "sess_worker" })),
            ("sess_bot_worker", json!({ "owner": "agent", "parentSessionId": "sess_home_bot" })),
            ("sess_orphan", json!({ "owner": "agent", "parentSessionId": "sess_gone" })),
            ("sess_headless", json!({ "sourceType": "webhook" })),
        ] {
            map.insert(id.into(), header.as_object().expect("object").clone());
        }
    }
    let callers = ThreadCallers::new(threads, marks, registry.clone());

    assert!(callers.user_attends(&ThreadId::from("sess_human")).await);
    assert!(callers.user_attends(&ThreadId::from("sess_worker")).await, "a worker under a human chat");
    assert!(callers.user_attends(&ThreadId::from("sess_sub")).await, "a worker's worker");
    assert!(!callers.user_attends(&ThreadId::from("sess_orphan")).await);
    assert!(!callers.user_attends(&ThreadId::from("sess_headless")).await);

    assert!(callers.user_attends(&ThreadId::from("sess_bot_worker")).await, "a worker under an attended bot home");
    let schedule_mark = registry.mark("sess_home_bot", RunKind::Schedule, "bot", "daily");
    assert!(!callers.user_attends(&ThreadId::from("sess_bot_worker")).await, "a worker under a scheduled run");
    drop(schedule_mark);
}

/// Who may see and end an agent's shell command (`task`): the session that started the agent, at any depth, never the agent's
/// sibling, its own agents, or the session a conversation that is no agent came from. The agent goes by its tag.
#[tokio::test]
async fn a_session_leads_the_agents_it_started_at_any_depth_and_no_other_session() {
    use mixdog_tools::exec::AgentLeads;

    let threads = Threads::with("sess_lead", json!({}));
    {
        let mut map = threads.0.lock().expect("threads");
        for (id, header) in [
            ("sess_worker", json!({ "owner": "agent", "parentSessionId": "sess_lead", "agentTag": "rev" })),
            ("sess_sub", json!({ "owner": "agent", "parentSessionId": "sess_worker" })),
            ("sess_sibling", json!({ "owner": "agent", "parentSessionId": "sess_lead" })),
            ("sess_fork", json!({ "parentSessionId": "sess_lead" })),
            ("sess_loop_a", json!({ "owner": "agent", "parentSessionId": "sess_loop_b" })),
            ("sess_loop_b", json!({ "owner": "agent", "parentSessionId": "sess_loop_a" })),
        ] {
            map.insert(id.into(), header.as_object().expect("object").clone());
        }
    }
    let callers = ThreadCallers::new(threads, HeartbeatSessions::new(), UnattendedRunRegistry::new(Arc::new(NoStamps)));
    for (lead, agent, leads) in [
        ("sess_lead", "sess_worker", true),
        ("sess_lead", "sess_sub", true),
        ("sess_worker", "sess_sub", true),
        ("sess_worker", "sess_lead", false),
        ("sess_worker", "sess_sibling", false),
        ("sess_sub", "sess_worker", false),
        ("sess_lead", "sess_fork", false),
        ("sess_lead", "sess_loop_a", false),
        ("sess_lead", "sess_gone", false),
    ] {
        assert_eq!(callers.leads(&ThreadId::from(lead), &ThreadId::from(agent)).await, leads, "{lead} leads {agent}");
    }
    assert_eq!((callers.name(&ThreadId::from("sess_worker")).await, callers.name(&ThreadId::from("sess_sub")).await), ("rev".into(), "sess_sub".into()));
}

fn ctx() -> ToolContext {
    let tokens = mixdog_rt::testing::tokens();
    ToolContext {
        call_id: ToolCallId::from("call_1"),
        thread_id: ThreadId::from("sess_main"),
        turn_id: TurnId::from("r"),
        tool: "call_tool".into(),
        cwd: AbsPath::new(std::env::temp_dir()).expect("absolute"),
        surface: SurfaceKind::Lead,
        cancel: CancellationToken::new(),
        deadline: None,
        progress: Arc::new(MockProgress::default()),
        io: ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
        approvals: Arc::new(MockApprovalGate::default()),
        files: Arc::new(MockFileService::default()),
        processes: Arc::new(MockProcessManager::default()),
        options: Default::default(),
        review: None,
    }
}

// --- the session port ---------------------------------------------------------------------------

#[path = "session_port_doubles.rs"]
mod replay;

mod fork_rules;
mod send_rules;
mod session_tool_rules;

#[derive(Default)]
struct Requests {
    calls: Mutex<Vec<(String, String, Value)>>,
    reply: Mutex<Value>,
    interrupted: bool,
    /// The stored transcript `thread/…` reads answer: `ThreadItem`s as the protocol writes them.
    transcript: Vec<Value>,
    /// The incident a `thread/items/list` read fails with, when set.
    failed_read: Option<&'static str>,
}

#[async_trait]
impl ThreadRequests for Requests {
    async fn transcript(&self, _: &ThreadId) -> Result<Vec<mixdog_protocol::ThreadItem>, CoreError> {
        Ok(self.transcript.iter().map(|item| serde_json::from_value(item.clone()).expect("a protocol item")).collect())
    }
    async fn request(&self, thread: &ThreadId, method: &'static str, params: Value) -> Result<Value, CoreError> {
        // A page of the stored transcript, newest first, as `thread/items/list` answers it.
        if method == "thread/items/list" {
            if let Some(incident) = self.failed_read {
                return Err(CoreError::Internal { incident_id: incident.into() });
            }
            let items: Vec<mixdog_protocol::ThreadItem> =
                self.transcript.iter().map(|item| serde_json::from_value(item.clone()).expect("a protocol item")).collect();
            let end = match params.get("cursor").and_then(Value::as_str) {
                Some(cursor) => items.iter().position(|item| item.id().as_str() == cursor).expect("cursor row"),
                None => items.len(),
            };
            let start = end.saturating_sub(params["limit"].as_u64().expect("limit") as usize);
            let data = items[start..end].to_vec();
            let has_older = start > 0;
            let next_cursor = has_older.then(|| data[0].id().as_str().to_owned());
            return Ok(serde_json::to_value(mixdog_app_protocol::v2::thread::ThreadItemsListResponse {
                data,
                has_older,
                has_newer: end < items.len(),
                next_cursor,
                backwards_cursor: None,
            })
            .expect("page"));
        }
        // A fork carries the conversation compacted when asked, and answers that it did.
        let compacted = (method == "thread/fork").then(|| params.get("compact").cloned().unwrap_or(Value::Bool(false)));
        self.calls.lock().expect("calls").push((thread.as_str().to_owned(), method.to_owned(), params));
        let mut reply = self.reply.lock().expect("reply").clone();
        if let Some(compacted) = compacted {
            reply["compacted"] = compacted;
        }
        Ok(reply)
    }
    async fn set_caller_cwd(&self, _: &ThreadId, path: &str) -> Result<String, CoreError> {
        Ok(path.to_owned())
    }
    fn interrupt(&self, _: &ThreadId) -> Result<bool, CoreError> {
        Ok(self.interrupted)
    }
    fn compact_after_turn(&self, thread: &ThreadId) -> Result<(), CoreError> {
        self.calls.lock().expect("calls").push((thread.as_str().to_owned(), "compact-after-turn".to_owned(), Value::Null));
        Ok(())
    }
    async fn submit(&self, thread: &ThreadId, _: &Value, id: &str, _: u32, _: &[String], _: Option<&str>) -> Result<bool, CoreError> {
        self.calls.lock().expect("calls").push((thread.as_str().to_owned(), "submit".to_owned(), json!(id)));
        Ok(true)
    }
    async fn start(&self, params: Value) -> Result<Value, CoreError> {
        self.calls.lock().expect("calls").push((String::new(), "thread/start".to_owned(), params));
        Ok(self.reply.lock().expect("reply").clone())
    }
    fn turn_state(&self, _: &ThreadId) -> (u32, Vec<String>) {
        (0, Vec::new())
    }
}

struct Bots(Vec<&'static str>);

#[async_trait]
impl BotIds for Bots {
    async fn ids(&self) -> Result<Vec<String>, String> {
        Ok(self.0.iter().map(|s| (*s).to_owned()).collect())
    }
    async fn name(&self, id: &str) -> String {
        format!("Agent {id}")
    }
}

struct NoCatalog;

#[async_trait]
impl ThreadCatalog for NoCatalog {
    async fn page(&self, _: Option<&str>, _: usize) -> Result<ListPage, CoreError> {
        Ok(ListPage { sessions: Vec::new(), next_cursor: None })
    }
    async fn row(&self, _: &str) -> Result<Option<Value>, CoreError> {
        Ok(None)
    }
    fn live(&self) -> LiveWork {
        LiveWork::default()
    }
    fn work_of(&self, _: &str) -> SessionWork {
        SessionWork::default()
    }
}

/// No bots, routines, held requests or watches: the tests that do not read `session bots`.
struct NoBotWorld;

#[async_trait]
impl BotWorld for NoBotWorld {
    async fn bots(&self) -> Result<Vec<BotRow>, String> {
        Ok(Vec::new())
    }
    async fn routines(&self) -> Result<Vec<Value>, String> {
        Ok(Vec::new())
    }
    async fn held_requests(&self) -> Result<Vec<Value>, String> {
        Ok(Vec::new())
    }
    async fn task_watches(&self) -> Result<Vec<Value>, String> {
        Ok(Vec::new())
    }
}

struct NoProjects;

#[async_trait]
impl ProjectList for NoProjects {
    async fn list(&self) -> Vec<mixdog_tools::orch::session::ProjectRow> {
        Vec::new()
    }
}

struct Titles(bool);

impl AiTitleSetting for Titles {
    fn enabled(&self) -> bool {
        self.0
    }
}

#[derive(Default)]
struct Suggested(Mutex<Vec<(String, String, bool)>>);

#[async_trait]
impl Suggestions for Suggested {
    async fn record(&self, _agent_id: &str, key: &str, text: &str, dismissed: bool) -> Result<Value, String> {
        self.0.lock().expect("suggested").push((key.to_owned(), text.to_owned(), dismissed));
        Ok(json!({ "recorded": true }))
    }
}

struct Messages;

#[async_trait]
impl mixdog_core_ports::ports::memory_source::ThreadMessages for Messages {
    async fn messages(&self, _: &ThreadId) -> Result<Vec<Value>, PortError> {
        Ok(Vec::new())
    }
}

struct Now;

impl mixdog_agent::env::Clock for Now {
    fn now_ms(&self) -> i64 {
        42
    }
}

struct Port {
    port: Arc<DirectorySessionPort>,
    callers: Arc<ThreadCallers>,
    threads: Arc<Threads>,
    requests: Arc<Requests>,
}

fn port(headers: &[(&str, Value)], requests: Requests) -> Port {
    let threads = Arc::new(Threads::default());
    for (id, header) in headers {
        threads.0.lock().expect("threads").insert((*id).to_owned(), header.as_object().expect("object").clone());
    }
    let marks = HeartbeatSessions::new();
    let runs = UnattendedRunRegistry::new(Arc::new(NoStamps));
    let requests = Arc::new(requests);
    let suggested = Arc::new(Suggested::default());
    let callers = Arc::new(ThreadCallers::new(threads.clone(), marks, runs));
    let port = Arc::new(DirectorySessionPort::new(SessionPortParts {
        callers: callers.clone(),
        threads: threads.clone(),
        requests: requests.clone(),
        titles: Arc::new(mixdog_core_session::session::session_title::StoredTitles::new(threads.clone(), Arc::new(Messages), Arc::new(Now))),
        ai_titles: Arc::new(Titles(true)),
        projects: Arc::new(NoProjects),
        bots: Arc::new(Bots(vec!["ann"])),
        suggestions: suggested.clone(),
        catalog: Arc::new(NoCatalog),
        world: Arc::new(NoBotWorld),
        quota: mixdog_core_session::session::testing::Rig::new().quota.clone(),
        clock: Arc::new(Now),
        listing: Arc::new(replay::Fixture::default()),
        send: Arc::new(mixdog_core::run_host::tool_pool::session_send::LateSend::default()),
        bot_sources: Arc::new(mixdog_core::run_host::tool_pool::session_bots::LateBotSources::default()),
        io: mixdog_rt::testing::tokens().interactive_io,
    }));
    Port { port, callers, threads, requests }
}

fn thread(id: &str) -> ThreadId {
    ThreadId::from(id)
}

/// `attendedAgentOf` and `resolveSessionMode`: a bot's own chat is attended and acts as the bot;
/// a delegated worker, a coding session and an unattended run are not and do not.
#[tokio::test]
async fn the_caller_is_what_the_session_record_says() {
    let p = port(
        &[
            ("sess_home_ann", json!({ "sourceType": "exec" })),
            ("sess_home_lead", json!({ "sourceType": "exec" })),
            ("sess_work", json!({ "sourceType": "lead", "owner": "agent", "taskOrigin": { "sessionId": "sess_home_ann", "agentId": "ann" } })),
            ("sess_code", json!({ "sourceType": "lead" })),
        ],
        Requests::default(),
    );
    let ann = p.port.caller(&thread("sess_home_ann")).await;
    assert_eq!((ann.attended_agent.as_str(), ann.acting_bot.as_str(), ann.is_mixy_chat, ann.ai_titles_enabled), ("ann", "ann", false, true));
    assert!(ann.task_origin.is_none());
    assert!(p.port.caller(&thread("sess_home_lead")).await.is_mixy_chat);
    let worker = p.port.caller(&thread("sess_work")).await;
    assert_eq!((worker.attended_agent.as_str(), worker.acting_bot.as_str()), ("", ""));
    assert_eq!(worker.task_origin, Some(TaskOrigin { session_id: "sess_home_ann".into(), agent_id: "ann".into() }));
    // A coding Lead acts as Mixy's coding mode, not as a bot.
    let code = p.port.caller(&thread("sess_code")).await;
    assert_eq!((code.attended_agent.as_str(), code.acting_bot.as_str()), ("", ""));
}

#[tokio::test]
async fn a_task_session_reaches_its_origin_by_session_or_by_the_agents_home() {
    let p = port(&[], Requests::default());
    let origin = TaskOrigin { session_id: "sess_origin".into(), agent_id: "ann".into() };
    assert!(p.port.is_task_origin("sess_origin", &origin));
    assert!(p.port.is_task_origin("sess_home_ann", &origin));
    assert!(!p.port.is_task_origin("sess_home_bob", &origin));
    assert!(!p.port.is_task_origin("sess_other", &origin));
}

/// `resolveBotTarget`: a known bot id (Mixy or a contact) names its home chat; any other id, bot-shaped
/// or not, stays as it was.
#[tokio::test]
async fn a_bot_id_resolves_to_its_home_chat() {
    let p = port(&[], Requests::default());
    for (target, want) in [("ann", "sess_home_ann"), ("lead", "sess_home_lead"), ("bob", "bob"), ("sess_abc", "sess_abc"), ("", "")] {
        assert_eq!(p.port.resolve_target(target).await.expect("resolved"), want, "{target}");
    }
}

#[tokio::test]
async fn the_status_is_the_sessions_route_and_project() {
    let p = port(
        &[
            (
                "sess_a",
                json!({
                    "title": "Fix it", "titleSource": "ai", "provider": "anthropic", "model": "claude-sonnet-4", "effort": "high",
                    "autoEffort": false, "fast": true, "workspace": { "projectPath": "/proj" }
                }),
            ),
            ("sess_b", json!({ "desktopSession": { "projectPath": "/desk" } })),
            ("sess_c", json!({})),
        ],
        Requests::default(),
    );
    let cwd = AbsPath::new(std::env::temp_dir()).expect("absolute");
    let shown = cwd.as_path().to_string_lossy().into_owned();
    let a = p.port.status(&thread("sess_a"), &cwd).await;
    assert_eq!(
        serde_json::to_value(&a).expect("json"),
        json!({
            "sessionId": "sess_a", "title": "Fix it", "titleSource": "ai", "cwd": shown, "project": "/proj",
            "provider": "anthropic", "model": "claude-sonnet-4", "effort": "high", "autoEffort": false, "fast": true
        })
    );
    assert_eq!(p.port.status(&thread("sess_b"), &cwd).await.project, "/desk");
    let c = p.port.status(&thread("sess_c"), &cwd).await;
    assert_eq!((c.project.as_str(), c.title, c.provider, c.auto_effort, c.fast), (shown.as_str(), None, None, false, false));
}

/// `updateSessionAiTitle`: a title the model chose never overwrites the user's, locks against
/// generated ones, and is a title as `normalizeSessionTitle` makes it.
#[tokio::test]
async fn a_model_title_never_overwrites_the_users() {
    let p = port(
        &[
            ("sess_user", json!({ "title": "Mine", "titleLocked": true })),
            ("sess_ai", json!({ "title": "Old", "titleLocked": true, "titleSource": "ai" })),
            ("sess_free", json!({ "title": "Old" })),
            ("sess_closed", json!({ "closed": true })),
        ],
        Requests::default(),
    );
    assert_eq!(p.port.rename(&thread("sess_user"), "New").await, Err(RenameError::UserTitle));
    assert_eq!(p.threads.header_of("sess_user")["title"], "Mine");
    assert_eq!(p.port.rename(&thread("sess_ai"), "  A   fresh\n title ").await, Ok("A fresh title".to_owned()));
    let header = p.threads.header_of("sess_ai");
    assert_eq!((header["title"].as_str(), header["titleLocked"].as_bool(), header["titleSource"].as_str()), (Some("A fresh title"), Some(true), Some("ai")));
    assert_eq!(header["titleUpdatedAt"], 42);
    assert_eq!(p.port.rename(&thread("sess_free"), &"x".repeat(150)).await, Ok("x".repeat(100)));
    assert_eq!(p.port.rename(&thread("sess_free"), "   ").await, Err(RenameError::Failed("empty-title".into())));
    assert_eq!(p.port.rename(&thread("sess_closed"), "T").await, Err(RenameError::Failed("not-found".into())));
    assert_eq!(p.port.rename(&thread("sess_gone"), "T").await, Err(RenameError::Failed("not-found".into())));
}

#[tokio::test]
async fn a_fork_is_a_new_thread_titled_as_a_copy() {
    let requests = Requests { reply: Mutex::new(json!({ "thread": { "id": "sess_copy" } })), ..Requests::default() };
    let p = port(&[("sess_a", json!({})), ("sess_copy", json!({ "title": "Fix it" }))], requests);
    assert_eq!(p.port.fork(&thread("sess_a"), false).await, Ok(("sess_copy".to_owned(), false)));
    let calls = p.requests.calls.lock().expect("calls").clone();
    assert_eq!((calls[0].0.as_str(), calls[0].1.as_str(), &calls[0].2["threadId"]), ("sess_a", "thread/fork", &json!("sess_a")));
    assert_eq!(calls.len(), 1, "a plain fork compacts nothing");
    let header = p.threads.header_of("sess_copy");
    assert_eq!((header["title"].as_str(), header["titleLocked"].as_bool(), header["titleSource"].as_str()), (Some("Fix it (Fork)"), Some(true), Some("ai")));
}

fn session_tool(p: &Port) -> mixdog_tools::orch::session::SessionTool {
    mixdog_tools::orch::session::SessionTool::new(p.port.clone(), p.callers.clone())
}

async fn answer(tool: &mixdog_tools::orch::session::SessionTool, context: &ToolContext, args: Value) -> Result<String, String> {
    match tool.call(context, args).await {
        Ok(out) => match &out.parts[0] {
            ToolPart::Text(text) => Ok(text.clone()),
            other => panic!("a text answer, got {other:?}"),
        },
        Err(error) => Err(error.message_for_model),
    }
}

#[tokio::test]
async fn the_sidebar_flags_and_the_control_actions_become_thread_requests() {
    let requests = Requests { reply: Mutex::new(json!(true)), interrupted: true, ..Requests::default() };
    let p = port(&[("sess_a", json!({})), ("sess_x", json!({}))], requests);
    p.port.sidebar(&thread("sess_a"), SidebarFlag::Favorite, true).await.expect("favorite");
    p.port.sidebar(&thread("sess_a"), SidebarFlag::Archived, true).await.expect("archive");
    p.port.sidebar(&thread("sess_a"), SidebarFlag::Archived, false).await.expect("restore");
    let calls = p.requests.calls.lock().expect("calls").clone();
    assert_eq!(calls.iter().map(|c| c.1.as_str()).collect::<Vec<_>>(), ["thread/metadata/update", "thread/archive", "thread/unarchive"]);
    assert_eq!(calls[0].2["favorite"], true);
    let control = |action: &str| mixdog_tools::orch::session::ControlCall {
        action: action.to_owned(),
        args: json!({ "session_id": " sess_x " }),
        caller_thread: thread("sess_a"),
        caller: Default::default(),
        cwd: String::new(),
        attachment_parts: Vec::new(),
    };
    assert_eq!(p.port.control(control("cancel")).await, Ok(json!({ "sessionId": "sess_x", "aborted": true })));
    assert_eq!(p.port.control(control("delete")).await, Ok(json!({ "sessionId": "sess_x", "deleted": true })));
    assert!(matches!(p.port.control(control("zap")).await, Err(PortError::Unavailable { .. })));
}

// --- `session action=list|read` quoting ------------------------------------------------------------

/// `session action=read` through the tool and the port: another session's stored transcript is quoted from its newest
/// row (offset 0), each row by Node's row kinds, with Node's argument refusals and its unavailable-session sentence.
#[tokio::test]
async fn read_quotes_the_stored_transcript_from_its_newest_row() {
    let transcript = vec![
        json!({ "type": "userMessage", "id": "u1", "content": [], "displayText": "fix it", "countsForPromptHistory": true }),
        json!({ "type": "agentMessage", "id": "a1", "text": "done" }),
        json!({ "type": "turnEnd", "id": "t1", "status": "done", "elapsedMs": 5 }),
    ];
    let p = port(&[("sess_main", json!({})), ("sess_other", json!({}))], Requests { transcript, ..Requests::default() });
    let tool = session_tool(&p);
    let context = ctx();
    let read = |args: Value| answer(&tool, &context, args);
    let out: Value = serde_json::from_str(&read(json!({ "action": "read", "session_id": "sess_other", "limit": 2 })).await.expect("read")).expect("json");
    assert_eq!(out["sessionId"], "sess_other");
    assert_eq!(out["items"][0], json!({ "kind": "assistant", "offset": 1, "id": "a1", "text": "done" }));
    assert_eq!(
        (out["items"][1]["kind"].clone(), out["items"][1]["offset"].clone(), out["items"][1]["status"].clone()),
        (json!("turndone"), json!(0), json!("done"))
    );
    assert_eq!(out["nextOffset"], 2, "an older row is left");
    let whole: Value = serde_json::from_str(&read(json!({ "action": "read", "session_id": "sess_other" })).await.expect("read")).expect("json");
    assert_eq!((whole["items"].as_array().map(Vec::len), whole["nextOffset"].clone()), (Some(3), Value::Null));
    let past: Value =
        serde_json::from_str(&read(json!({ "action": "read", "session_id": "sess_other", "offset": 2, "limit": 5 })).await.expect("read")).expect("json");
    assert_eq!((past["items"][0]["text"].clone(), past["offset"].clone()), (json!("fix it"), json!(2)));
    for (args, want) in [
        (json!({ "action": "read", "session_id": "sess_other", "limit": 0 }), "session: limit must be an integer from 1 to 100"),
        (json!({ "action": "read", "session_id": "sess_other", "offset": -1 }), "session: offset must be a nonnegative safe integer"),
        (json!({ "action": "read", "session_id": "sess_other", "text_offset": 3 }), "session: text_offset requires offset, limit:1 and item_id from read"),
        (json!({ "action": "read", "session_id": "sess_gone" }), "session sess_gone is not available"),
    ] {
        let message = read(args).await.expect_err("refused");
        assert!(message.contains(want), "{message}");
    }
}

/// A bot-shaped id with no session reads as an unknown bot; a failure of a session that exists stays itself, even when its
/// text calls that id unavailable.
#[tokio::test]
async fn only_a_missing_session_reads_as_an_unknown_bot() {
    let p = port(&[("sess_main", json!({})), ("bob", json!({}))], Requests { failed_read: Some("bob is unavailable"), ..Requests::default() });
    let tool = session_tool(&p);
    let context = ctx();
    let unknown = answer(&tool, &context, json!({ "action": "read", "session_id": "zed" })).await.expect_err("unknown bot");
    assert!(unknown.contains("session: \"zed\" is neither a session nor a known bot id; bot ids: lead, ann;"), "{unknown}");
    let failed = answer(&tool, &context, json!({ "action": "read", "session_id": "bob" })).await.expect_err("store failure");
    assert!(failed.contains("internal error (incident bob is unavailable)"), "{failed}");
    assert!(!failed.contains("known bot id"), "{failed}");
}
