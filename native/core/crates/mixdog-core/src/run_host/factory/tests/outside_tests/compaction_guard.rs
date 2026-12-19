//! Manual compaction on an agent's route and the no-progress compaction guard.

use super::*;

/// Regression (#527 follow-up): after a manual compaction on an outside (ACP) route, the first turn folds the prompt
/// once and consumes `pendingCacheBreakIntent`; a later prompt-settings edit only stages the settings notice while
/// keeping both the prompt blocks and the ACP agent session.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn manual_compaction_on_outside_route_consumes_intent_and_later_settings_edit_keeps_prompt_and_session() {
    use std::collections::HashSet;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicUsize;

    use mixdog_agent::env::Clock;
    use mixdog_core_ports::ports::route::{LiveRoute, Route};
    use mixdog_core_ports::ports::threads::ThreadState as _;
    use mixdog_core_prompt::prompt::blocks::SystemBlocks;
    use mixdog_core_prompt::prompt::notice::OwnedSections;
    use mixdog_core_session::session::agent_registry::{LiveSessions, Row};
    use mixdog_core_session::session::thread_state::SessionThreads;
    use mixdog_core_session::session::thread_switches::{SurfaceFailure, WorkflowSurface, WorkflowTarget};
    use mixdog_mcp::hub::ScopeReleased;
    use mixdog_mcp::mcp_glue::McpScopes;
    use mixdog_store::schema::record::Header;
    use mixdog_tools::policy::ConnectorPermissions;

    use crate::run_host::prompt_rebuild::{PromptRebuild, RebuildRequest};
    use crate::run_host::prompt_session::SessionPrompt;
    use crate::run_host::session_tools::{SessionMcp, SkillsListed};
    use crate::run_host::surface_host::{FeatureDenied, LeadSurfaceHost, SurfaceGeneration, SurfaceSources};
    use crate::run_host::tool_surface::SurfaceHost as ToolSurfaceHost;

    const HELD: &str = mixdog_core_session::session::turn_ops::AGENT_SESSION;

    struct OneClock;
    impl Clock for OneClock {
        fn now_ms(&self) -> i64 {
            1
        }
    }

    struct EmptyMcp;
    impl SessionMcp for EmptyMcp {
        fn tools(&self, _: Option<&str>, _: &std::path::Path) -> Vec<Arc<dyn Tool>> {
            Vec::new()
        }
    }

    struct EmptySkills;
    #[async_trait]
    impl SkillsListed for EmptySkills {
        async fn any_for(&self, _: &std::path::Path) -> Result<bool, String> {
            Ok(false)
        }
    }

    struct OpenScopes;
    #[async_trait]
    impl McpScopes for OpenScopes {
        async fn open(&self, _: &str, _: &str, _: &std::path::Path) -> Result<(), ScopeReleased> {
            Ok(())
        }
        fn start(&self, _: &str, _: &str, _: &std::path::Path) -> Result<(), ScopeReleased> {
            Ok(())
        }
        fn release(&self, _: &str) {}
        fn start_runtime(&self, _: &std::path::Path) -> Result<String, ScopeReleased> {
            Ok(String::new())
        }
    }

    struct EmptyRoutes;
    impl LiveRoute for EmptyRoutes {
        fn route(&self, _: &ThreadId) -> Route {
            Route::new()
        }
        fn adopt_held(&self, _: &ThreadId, _: &Route) {}
    }

    struct EmptyGates;
    #[async_trait]
    impl FeatureDenied for EmptyGates {
        async fn denied(&self, _: Option<&Header>) -> Result<Vec<String>, String> {
            Ok(Vec::new())
        }
    }

    struct EmptyConnectors;
    #[async_trait]
    impl ConnectorPermissions for EmptyConnectors {
        fn needs_approval(&self, _: &str, _: &str) -> bool {
            false
        }
        fn disabled(&self, _: &str, _: &str) -> bool {
            false
        }
        fn project_disabled(&self, _: &ThreadId, _: &str) -> bool {
            false
        }
        async fn allow_always(&self, _: &str, _: &str) -> bool {
            false
        }
    }

    struct EmptyToolHost;
    impl ToolSurfaceHost for EmptyToolHost {
        fn bridge_tools(&self) -> Vec<Value> {
            Vec::new()
        }
        fn mcp_server_instructions(&self, _: Option<&str>) -> Value {
            json!({})
        }
        fn defined(&self, _: &str) -> bool {
            true
        }
    }

    struct EmptyLive;
    impl LiveSessions for EmptyLive {
        fn while_idle(&self, _: &str, at: &mut dyn FnMut() -> bool) -> bool {
            at()
        }
        fn loaded(&self) -> Vec<String> {
            Vec::new()
        }
        fn header(&self, _: &str) -> Option<Row> {
            None
        }
        fn running(&self, _: &str) -> bool {
            false
        }
        fn has_live_work(&self, _: &str) -> bool {
            false
        }
        fn runtime_stage(&self, _: &str) -> Option<String> {
            None
        }
    }

    struct PlainWorkflow;
    #[async_trait]
    impl WorkflowSurface for PlainWorkflow {
        async fn target(&self, _: &Header, _: &str, _: Option<&str>) -> Result<WorkflowTarget, SurfaceFailure> {
            Ok(WorkflowTarget {
                summary: Value::Null,
                orchestration_mode: String::new(),
                pack_context: String::new(),
                orchestration_context: String::new(),
                agent_catalog_context: String::new(),
                contact_catalog_context: String::new(),
            })
        }
        async fn live_denied_tools(&self, _: &Header, _: &Value) -> Result<Vec<String>, SurfaceFailure> {
            Ok(Vec::new())
        }
        async fn internal_tools(&self, _: &Header) -> Result<Vec<Value>, SurfaceFailure> {
            Ok(Vec::new())
        }
        async fn orchestration_instructions(&self, _: &str) -> Result<String, SurfaceFailure> {
            Ok(String::new())
        }
    }

    struct PromptState {
        core: String,
        skills: String,
        core_memory: String,
    }

    struct LivePrompt {
        state: Arc<Mutex<PromptState>>,
        rebuilds: Arc<AtomicUsize>,
    }

    impl LivePrompt {
        fn current_sections(&self) -> OwnedSections {
            let state = lock(&self.state);
            OwnedSections { skills: state.skills.clone(), core_memory: state.core_memory.clone(), ..OwnedSections::default() }
        }
    }

    #[async_trait]
    impl PromptRebuild for LivePrompt {
        async fn sections(&self, _: &RebuildRequest) -> Result<Option<OwnedSections>, String> {
            Ok(Some(self.current_sections()))
        }

        async fn rebuild(&self, _: RebuildRequest) -> Result<SessionPrompt, String> {
            self.rebuilds.fetch_add(1, Ordering::SeqCst);
            let (core, skills, sections) = {
                let state = lock(&self.state);
                let sections = OwnedSections { skills: state.skills.clone(), core_memory: state.core_memory.clone(), ..OwnedSections::default() };
                (state.core.clone(), state.skills.clone(), sections)
            };
            Ok(SessionPrompt {
                blocks: SystemBlocks {
                    base: Some("base".into()),
                    stable: Some("stable".into()),
                    core: Some(format!("{core}\n{skills}")),
                    env: Some("env".into()),
                    ..SystemBlocks::default()
                },
                environment_tail: String::new(),
                prompt_identity: json!({}),
                prompt_settings: sections.record(),
                sections,
                response_language: Value::Null,
                profile_revision: String::new(),
                has_project_instructions: false,
            })
        }
    }

    struct TurnSeen {
        header: Header,
        input: Value,
        session_id: String,
        replaced: bool,
    }

    #[derive(Default)]
    struct AcpSessionAgent {
        next_session: AtomicUsize,
        turns: Mutex<Vec<TurnSeen>>,
    }

    #[async_trait]
    impl OutsideAgents for AcpSessionAgent {
        fn serves(&self, header: &Header) -> bool {
            provider_of(header) == "outside"
        }

        fn prompts(&self, _: &Value) -> bool {
            true
        }

        async fn run(&self, turn: OutsideTurn) -> RunOutcome {
            let prompt_blocks = SystemBlocks::from_header(&turn.header).node_messages();
            let existing = turn
                .header
                .get(HELD)
                .filter(|held| held.get("promptBlocks") == Some(&Value::Array(prompt_blocks.clone())))
                .and_then(|held| held.get("sessionId"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let (session_id, replaced) = match existing {
                Some(session_id) => (session_id, false),
                None => {
                    let id = format!("acp-{}", self.next_session.fetch_add(1, Ordering::SeqCst) + 1);
                    let mut set = serde_json::Map::new();
                    set.insert(HELD.to_owned(), json!({ "agent": "outside", "sessionId": id, "promptBlocks": prompt_blocks }));
                    let _ = turn.port.save_header(mixdog_store::schema::record::HeaderChange { set, unset: Vec::new(), patch: Default::default() }).await;
                    (id, true)
                }
            };
            lock(&self.turns).push(TurnSeen { header: turn.header.clone(), input: turn.input.clone(), session_id, replaced });
            let _ = turn.port.input_durable().await;
            RunOutcome::Completed(Box::new(mixdog_agent::agent_tool::flow::seams::TurnResult {
                content: "done".into(),
                report_content: None,
                termination: None,
                iterations: 1,
                tool_calls_total: 0,
                stop_reason: None,
            }))
        }

        async fn unrun(&self, _: &ThreadId, _: &str) {}

        fn loop_turn(&self, _: &ThreadId, _: &Header) -> Option<mixdog_store::schema::record::HeaderChange> {
            None
        }
    }

    let prompt_state = Arc::new(Mutex::new(PromptState { core: "core v0".into(), skills: "- alpha: first skill".into(), core_memory: "remember me".into() }));
    let rebuilds = Arc::new(AtomicUsize::new(0));
    let live_prompt = Arc::new(LivePrompt { state: prompt_state.clone(), rebuilds: rebuilds.clone() });
    let agent = Arc::new(AcpSessionAgent::default());

    OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent.clone()));
    TURN_SETTINGS.with(|slot| {
        let prompt = live_prompt.clone();
        *slot.borrow_mut() = Some(Box::new(move |directory| {
            let threads = Arc::new(SessionThreads::new(directory));
            let sources = SurfaceSources {
                mode: String::new(),
                pool: Vec::new(),
                agent_tools: HashSet::new(),
                mcp: Arc::new(EmptyMcp),
                scopes: Arc::new(OpenScopes),
                cwd: PathBuf::new(),
                routes: Arc::new(EmptyRoutes),
                feature_denied: Arc::new(EmptyGates),
                connectors: Arc::new(EmptyConnectors),
                orchestration_mode: Arc::new(String::new),
                hidden_agent: Arc::new(|_| false),
                prompt,
                skills: Arc::new(EmptySkills),
                tool_host: Arc::new(EmptyToolHost),
                clock: Arc::new(OneClock),
                threads: threads.clone(),
                messages: threads,
                live: Arc::new(EmptyLive),
                workflow: Arc::new(PlainWorkflow),
                config_revision: Arc::new(|| 1),
                surface_generation: SurfaceGeneration::default(),
            };
            Arc::new(LeadSurfaceHost::new(sources).expect("empty pool is accepted"))
        }));
    });

    let world = turn_world_full(scripted(&[]), Arc::new(NoMcp), Vec::new(), false, None, None, Arc::new(MockFileService::default()), true).await;
    let initial_sections = live_prompt.current_sections();
    let header = json!({
        "provider": "outside",
        "model": "default",
        "promptIdentity": {},
        "bp3EnvSplit": true,
        "promptBase": "base",
        "promptStable": "stable",
        "bp3CoreContext": "core v0\n- alpha: first skill",
        "promptEnv": "env",
        "promptSettings": initial_sections.record(),
        "tools": [],
        "lastProviderSendAt": 1,
        "providerCacheOpts": { "cacheStrategy": { "messages": "1h" } },
    });
    let (id, handle) = started_thread(&world, header).await;

    // Turn 1 establishes a conversation on the ACP route.
    let r1 = handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-1", "input": { "prompt": "first" } }), "op-1")).await.expect("turn 1");
    assert!(matches!(r1, Reply::Value(_)));
    until(&world, &handle, "turn 1", || lock(&agent.turns).len() == 1).await;

    // Simulate a manual compaction on the ACP session (`manual_compaction.rs`): marks fold pending + manual_compaction
    // intent and drops the pre-compaction ACP session; prompt sources also moved so the next turn folds once.
    lock(&prompt_state).core = "core v1".into();
    let threads = SessionThreads::new(world.directory.clone());
    let mut set = serde_json::Map::new();
    set.insert("pendingCacheBreakIntent".into(), json!("manual_compaction"));
    set.insert("promptFoldPending".into(), json!(true));
    set.insert("compactionFoldPending".into(), json!(true));
    set.insert("promptSettingsRecheck".into(), json!("compact"));
    threads.patch_header(&id, set, vec![HELD.into(), "promptSettingsTold".into(), "promptSettingsNotice".into()]).await.expect("manual compaction marks");
    rebuilds.store(0, Ordering::SeqCst);

    // Turn 2 (first ACP turn after manual compaction): folds once, opens a fresh ACP session, and consumes the intent.
    let r2 = handle
        .request(request("turn/start", json!({ "threadId": id, "opId": "op-2", "input": { "prompt": "after compaction" } }), "op-2"))
        .await
        .expect("turn 2");
    assert!(matches!(r2, Reply::Value(_)));
    until(&world, &handle, "turn 2", || lock(&agent.turns).len() == 2).await;

    let (turn2_blocks, turn2_session_id) = {
        let turns = lock(&agent.turns);
        let turn2 = &turns[1];
        assert!(
            turn2.header.get("bp3CoreContext").and_then(Value::as_str).is_some_and(|text| text.contains("core v1")),
            "first turn after manual compaction folds the prompt once: {:?}",
            turn2.header.get("bp3CoreContext")
        );
        assert!(turn2.header.get("pendingCacheBreakIntent").is_none(), "assemble_outside must consume pendingCacheBreakIntent from the turn header");
        assert!(turn2.replaced, "first turn after manual compaction opens a fresh ACP session");
        (SystemBlocks::from_header(&turn2.header).node_messages(), turn2.session_id.clone())
    };
    assert_eq!(rebuilds.load(Ordering::SeqCst), 1, "first turn after manual compaction rebuilds the prompt once");
    assert!(
        handle.live_header().header().get("pendingCacheBreakIntent").is_none(),
        "first outside turn after manual compaction must clear pendingCacheBreakIntent from the live session header"
    );

    // Edit prompt settings (add a skill) before Turn 3.
    lock(&prompt_state).skills = "- alpha: first skill\n- beta: second skill".into();

    // Turn 3: must NOT re-fold the prompt or replace the ACP session; must only stage and carry the settings notice.
    let r3 = handle
        .request(request("turn/start", json!({ "threadId": id, "opId": "op-3", "input": { "prompt": "after skill edit" } }), "op-3"))
        .await
        .expect("turn 3");
    assert!(matches!(r3, Reply::Value(_)));
    until(&world, &handle, "turn 3", || lock(&agent.turns).len() == 3).await;

    assert_eq!(rebuilds.load(Ordering::SeqCst), 1, "later outside turn after settings edit must not re-fold the prompt");
    let turns = lock(&agent.turns);
    let turn3 = &turns[2];
    assert_eq!(SystemBlocks::from_header(&turn3.header).node_messages(), turn2_blocks, "later outside turn must keep the prompt blocks unchanged");
    assert_eq!(turn3.session_id, turn2_session_id, "later outside turn must keep the ACP session");
    assert!(!turn3.replaced, "later outside turn must not replace the ACP session");
    let turn3_text = prompt_text(&turn3.input);
    assert!(
        turn3_text.contains("Settings changed during this conversation") && turn3_text.contains("beta"),
        "later outside turn must carry the staged prompt-settings notice: {turn3_text}"
    );
    assert!(handle.live_header().header().get("pendingCacheBreakIntent").is_none());
    assert_eq!(
        handle.live_header().header().get(HELD).and_then(|held| held.get("sessionId")),
        Some(&json!(turn2_session_id)),
        "live header keeps the ACP session"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_compaction_guard_trips_on_no_progress_without_suppressing_reminders_or_stop_hooks() {
    use mixdog_agent::limits::{COMPACTION_LIMIT_MODEL_NOTICE, DEFAULT_MAX_NO_PROGRESS_COMPACTIONS};
    use mixdog_tools::state::todo::{TodoList, TodoPhase, TodoStatus, TodoTask};

    #[derive(Default)]
    struct TrippingOutsideAgent {
        turns: Mutex<Vec<Value>>,
        observed_stopped: Mutex<Vec<bool>>,
    }

    #[async_trait]
    impl OutsideAgents for TrippingOutsideAgent {
        fn serves(&self, header: &mixdog_store::schema::record::Header) -> bool {
            provider_of(header) == "outside"
        }

        fn prompts(&self, _: &Value) -> bool {
            true
        }

        async fn run(&self, turn: OutsideTurn) -> RunOutcome {
            let round = {
                let mut turns = lock(&self.turns);
                turns.push(turn.input.clone());
                turns.len()
            };
            let _ = turn.port.input_durable().await;
            if round == 1 {
                for _ in 0..DEFAULT_MAX_NO_PROGRESS_COMPACTIONS.saturating_sub(1) {
                    assert!(!turn.compaction_guard.record_compaction());
                }
                assert!(turn.compaction_guard.record_compaction(), "default outside guard must trip at limit");
                assert!(turn.compaction_guard.take_stop_notice().is_some(), "stop notice must fire once on trip");
                assert!(turn.compaction_guard.take_stop_notice().is_none());
            } else {
                assert!(turn.compaction_guard.take_stop_notice().is_none(), "shared guard must not re-emit notice");
            }
            lock(&self.observed_stopped).push(turn.compaction_guard.is_stopped());
            RunOutcome::Completed(Box::new(mixdog_agent::agent_tool::flow::seams::TurnResult {
                content: String::new(),
                report_content: None,
                termination: None,
                iterations: 1,
                tool_calls_total: 0,
                stop_reason: None,
            }))
        }

        async fn unrun(&self, _: &ThreadId, _: &str) {}

        fn loop_turn(&self, _: &ThreadId, _: &mixdog_store::schema::record::Header) -> Option<mixdog_store::schema::record::HeaderChange> {
            None
        }
    }

    let agent = Arc::new(TrippingOutsideAgent::default());
    OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent.clone()));
    HOOK_PROCESSES.with(|slot| {
        *slot.borrow_mut() = Some(Arc::new(ScriptedHookProcesses::new([r#"{"decision":"block","reason":"keep going"}"#.to_owned(), "{}".to_owned()], None)));
    });
    let world = turn_world_full(scripted(&[]), Arc::new(NoMcp), Vec::new(), false, None, None, Arc::new(MockFileService::default()), false).await;
    let (id, handle) = started_thread(&world, json!({ "provider": "outside", "model": "default" })).await;
    write_stop_hook_config(world.workspace.path());
    *lock(&world.rig.todos.0) = TodoList {
        phases: vec![TodoPhase {
            name: "Work".to_owned(),
            tasks: vec![TodoTask { content: "finish migration".to_owned(), status: TodoStatus::Pending, note: None }],
        }],
        updated_at_ms: 1,
    };

    let covered_before = handle.header_snapshot().get("turnCoverage").cloned();
    start_turn(&id, &handle, "go").await;
    settled_turns(&world, &id, &handle, 1, covered_before).await;

    let turns = lock(&agent.turns);
    assert!(turns.len() >= 3, "tripped guard must not suppress completion reminder or Stop hook: {turns:?}");
    assert!(!prompt_text(&turns[0]).contains(COMPACTION_LIMIT_MODEL_NOTICE), "must not inject model notice before guard trips: {:?}", turns[0]);
    assert_eq!(
        prompt_text(&turns[1]).matches(COMPACTION_LIMIT_MODEL_NOTICE).count(),
        1,
        "next outside round after trip must carry the advisory model notice once: {:?}",
        turns[1]
    );
    for (idx, turn) in turns.iter().enumerate().skip(2) {
        assert!(!prompt_text(turn).contains(COMPACTION_LIMIT_MODEL_NOTICE), "outside round {idx} must not repeat the advisory model notice: {turn:?}");
    }
    assert!(turns.iter().skip(1).any(|t| prompt_text(t).contains(FINISH_MIGRATION_REMINDER)), "expected todo completion reminder round: {turns:?}");
    assert!(turns.iter().skip(1).any(|t| prompt_text(t).contains("keep going")), "expected Stop hook Continue round: {turns:?}");
    assert!(lock(&agent.observed_stopped).iter().all(|stopped| *stopped), "tripped state must persist across outer continuation rounds");
    let frames = world.rig.feeds.frames(id.as_str());
    let shown_as_user = frames
        .iter()
        .any(|(_, m, p)| m == "item/completed" && p["item"]["type"] == "userMessage" && p["item"].to_string().contains(COMPACTION_LIMIT_MODEL_NOTICE));
    assert!(!shown_as_user, "advisory model notice must never render as a visible user message");
    let has_cannot_continue = frames.iter().any(|(_, m, p)| {
        m == "item/completed"
            && p["item"]["type"] == "statusRow"
            && p["item"]["kind"] == "notice"
            && p["item"].pointer("/meta/ext/code").and_then(Value::as_str) == Some("stop-hook-cannot-continue")
    });
    assert!(!has_cannot_continue, "tripped guard must never emit stop-hook-cannot-continue");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_compaction_guard_resets_across_rounds_when_agent_answers() {
    use std::sync::atomic::AtomicUsize;

    use mixdog_agent::limits::DEFAULT_MAX_NO_PROGRESS_COMPACTIONS;

    #[derive(Default)]
    struct AnsweringOutsideAgent {
        turns: Mutex<Vec<Value>>,
        total_compactions: AtomicUsize,
    }

    #[async_trait]
    impl OutsideAgents for AnsweringOutsideAgent {
        fn serves(&self, header: &mixdog_store::schema::record::Header) -> bool {
            provider_of(header) == "outside"
        }

        fn prompts(&self, _: &Value) -> bool {
            true
        }

        async fn run(&self, turn: OutsideTurn) -> RunOutcome {
            let round = {
                let mut turns = lock(&self.turns);
                turns.push(turn.input.clone());
                turns.len()
            };
            let _ = turn.port.input_durable().await;
            assert_eq!(turn.compaction_guard.consecutive_no_progress(), 0, "prior round answer must have reset streak before round {round}");
            for _ in 0..DEFAULT_MAX_NO_PROGRESS_COMPACTIONS.saturating_sub(1) {
                assert!(!turn.compaction_guard.record_compaction(), "round {round} must stay below limit");
                self.total_compactions.fetch_add(1, Ordering::SeqCst);
            }
            assert!(!turn.compaction_guard.is_stopped());
            assert!(turn.compaction_guard.take_stop_notice().is_none());
            RunOutcome::Completed(Box::new(mixdog_agent::agent_tool::flow::seams::TurnResult {
                content: format!("round {round} progress answer"),
                report_content: None,
                termination: None,
                iterations: 1,
                tool_calls_total: 0,
                stop_reason: None,
            }))
        }

        async fn unrun(&self, _: &ThreadId, _: &str) {}

        fn loop_turn(&self, _: &ThreadId, _: &mixdog_store::schema::record::Header) -> Option<mixdog_store::schema::record::HeaderChange> {
            None
        }
    }

    let agent = Arc::new(AnsweringOutsideAgent::default());
    OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent.clone()));
    HOOK_PROCESSES.with(|slot| {
        *slot.borrow_mut() = Some(Arc::new(ScriptedHookProcesses::new(
            [
                r#"{"decision":"block","reason":"next 1"}"#.to_owned(),
                r#"{"decision":"block","reason":"next 2"}"#.to_owned(),
                r#"{"decision":"block","reason":"next 3"}"#.to_owned(),
                r#"{"decision":"block","reason":"next 4"}"#.to_owned(),
                "{}".to_owned(),
            ],
            None,
        )));
    });
    let world = turn_world_full(scripted(&[]), Arc::new(NoMcp), Vec::new(), false, None, None, Arc::new(MockFileService::default()), false).await;
    let (id, handle) = started_thread(&world, json!({ "provider": "outside", "model": "default" })).await;
    write_stop_hook_config(world.workspace.path());

    let covered_before = handle.header_snapshot().get("turnCoverage").cloned();
    start_turn(&id, &handle, "go").await;
    settled_turns(&world, &id, &handle, 1, covered_before).await;

    assert_eq!(lock(&agent.turns).len(), 5);
    assert_eq!(
        agent.total_compactions.load(Ordering::SeqCst),
        5 * DEFAULT_MAX_NO_PROGRESS_COMPACTIONS.saturating_sub(1) as usize,
        "delivered answers across outer rounds must allow unbounded compactions"
    );
}

/// Defect caught (item 4): native <-> outside route handoffs inside one logical turn previously
/// constructed a fresh `CompactionGuard` on each side instead of sharing one turn-lifetime guard.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compaction_guard_is_shared_across_native_and_outside_route_handoffs() {
    use mixdog_agent::limits::DEFAULT_MAX_NO_PROGRESS_COMPACTIONS;

    struct SmallAutoWindow {
        auto_limit: u64,
        target_tokens: u64,
    }

    #[async_trait]
    impl crate::run_host::host_seams::ConfigSeams for SmallAutoWindow {
        fn hidden_agent(&self, agent: Option<&str>) -> bool {
            crate::run_host::host_seams::ConfigSeams::hidden_agent(&Config, agent)
        }
        fn synced_compaction(&self, header: &mixdog_store::schema::record::Header, install: bool) -> Option<Value> {
            crate::run_host::host_seams::ConfigSeams::synced_compaction(&Config, header, install)
        }
        fn route_config(&self, header: &mixdog_store::schema::record::Header) -> mixdog_app_protocol::v2::thread::ThreadRoute {
            crate::run_host::host_seams::ConfigSeams::route_config(&Config, header)
        }
        fn settings_changes(&self, _: &ThreadId) -> Option<mixdog_core_session::session::turn_ops::SettingsFeed> {
            None
        }
        fn run_settings(&self, thread: &ThreadId, header: &mixdog_store::schema::record::Header) -> crate::run_host::assemble::RunSettings {
            let mut settings = crate::run_host::host_seams::ConfigSeams::run_settings(&Config, thread, header);
            settings.compact = Some(mixdog_agent::boundary::CompactSettings {
                auto: true,
                agent_owner: crate::run_host::compaction_world::is_agent_owner(header),
                context_window: Some(100_000),
                auto_limit: Some(self.auto_limit),
                target_tokens: Some(self.target_tokens),
                token_calibration: 1.0,
                last_context_tokens: header.get("lastContextTokens").and_then(Value::as_u64),
                ..Default::default()
            });
            settings
        }
        fn stored_instruction_files(&self) -> Option<Value> {
            None
        }
        fn response_language(&self) -> Option<(String, String)> {
            None
        }
    }

    // Part 1 (native -> outside): automatic compaction on the native loop advances the shared guard
    // and the fallback outside agent inherits that non-zero no-progress streak.
    {
        #[derive(Default)]
        struct ObservingOutsideAgent {
            observed_streaks: Mutex<Vec<u32>>,
        }

        #[async_trait]
        impl OutsideAgents for ObservingOutsideAgent {
            fn serves(&self, header: &mixdog_store::schema::record::Header) -> bool {
                provider_of(header) == AGENT_ROUTE
            }
            fn prompts(&self, _: &Value) -> bool {
                true
            }
            async fn run(&self, turn: OutsideTurn) -> RunOutcome {
                let _ = turn.port.input_durable().await;
                lock(&self.observed_streaks).push(turn.compaction_guard.consecutive_no_progress());
                RunOutcome::Completed(Box::new(mixdog_agent::agent_tool::flow::seams::TurnResult {
                    content: "finished on outside".into(),
                    report_content: None,
                    termination: None,
                    iterations: 1,
                    tool_calls_total: 0,
                    stop_reason: Some("end_turn".into()),
                }))
            }
            async fn unrun(&self, _: &ThreadId, _: &str) {}
            fn loop_turn(&self, _: &ThreadId, _: &mixdog_store::schema::record::Header) -> Option<mixdog_store::schema::record::HeaderChange> {
                None
            }
        }

        let agent = Arc::new(ObservingOutsideAgent::default());
        OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent.clone()));
        let round = |id: &str| {
            vec![
                StreamEvent::ToolCallDone(ToolCall { id: id.into(), name: "grep".into(), arguments: json!({}), native_type: None }),
                StreamEvent::Completed { stop: Some(StopReason::ToolUse), pricing_model: None, request_ms: None },
            ]
        };
        let primary = OutFrom::new(vec![round("c1"), round("c2"), round("c3")], 3);
        let providers = GatedProviders::new(vec![("primary", primary.clone() as Arc<dyn ProviderAdapter>)]);
        let config = json!({
            "default": "lead-route",
            "presets": [{ "id": "lead-route", "provider": "primary", "model": "m1", "fallbacks": [{ "provider": AGENT_ROUTE, "model": "gem" }] }],
            "providers": { "primary": { "enabled": true } },
        });
        let pool = vec![Arc::new(Says(named_spec("grep"), "alpha beta gamma ".repeat(600))) as Arc<dyn Tool>, named("Skill")];
        let world = turn_world_routed(
            primary,
            Arc::new(NoMcp),
            Vec::new(),
            false,
            None,
            Some(pool),
            Arc::new(MockFileService::default()),
            true,
            Arc::new(Fixed),
            Arc::new(SmallAutoWindow { auto_limit: 500, target_tokens: 400 }),
            false,
            None,
            Some(routed(providers, config)),
        )
        .await;
        let header = json!({
            "provider": "primary",
            "model": "m1",
            "agent": "reviewer",
            "owner": "agent",
            "tools": [{ "name": "grep" }],
            "routeFallbackSource": { "preset": "lead-route" }
        });
        let (id, handle) = started_thread(&world, header).await;

        let covered_before = handle.header_snapshot().get("turnCoverage").cloned();
        start_turn(&id, &handle, "inspect the codebase").await;
        settled_turns(&world, &id, &handle, 1, covered_before).await;

        let streaks = lock(&agent.observed_streaks).clone();
        assert_eq!(streaks.len(), 1, "outside fallback must run once: {streaks:?}");
        assert!(streaks[0] >= 1, "outside fallback must inherit native no-progress compaction count, got {streaks:?}");
    }

    // Part 2 (outside -> native): tripping the guard during the outside phase carries over as stopped
    // across `SwitchLoop` so the fallback native loop does not run automatic compaction.
    {
        #[derive(Default)]
        struct TrippingThenSwitchingOutsideAgent {
            ran: Mutex<usize>,
        }

        #[async_trait]
        impl OutsideAgents for TrippingThenSwitchingOutsideAgent {
            fn serves(&self, header: &mixdog_store::schema::record::Header) -> bool {
                provider_of(header) == "outside"
            }
            fn prompts(&self, _: &Value) -> bool {
                true
            }
            async fn run(&self, turn: OutsideTurn) -> RunOutcome {
                *lock(&self.ran) += 1;
                let _ = turn.port.input_durable().await;
                for _ in 0..DEFAULT_MAX_NO_PROGRESS_COMPACTIONS {
                    turn.compaction_guard.record_compaction();
                }
                assert!(turn.compaction_guard.is_stopped());
                RunOutcome::Failed(TurnError {
                    message: "account auth failed on outside agent".into(),
                    data: json!({ "reason": "acpAgentAccount" }),
                    provider_error: None,
                })
            }
            async fn unrun(&self, _: &ThreadId, _: &str) {}
            fn loop_turn(&self, _: &ThreadId, _: &mixdog_store::schema::record::Header) -> Option<mixdog_store::schema::record::HeaderChange> {
                None
            }
        }

        let agent = Arc::new(TrippingThenSwitchingOutsideAgent::default());
        OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent.clone()));
        let round = |id: &str| {
            vec![
                StreamEvent::ToolCallDone(ToolCall { id: id.into(), name: "grep".into(), arguments: json!({}), native_type: None }),
                StreamEvent::Completed { stop: Some(StopReason::ToolUse), pricing_model: None, request_ms: None },
            ]
        };
        let fallback = scripted_rounds(vec![
            round("c1"),
            round("c2"),
            vec![
                StreamEvent::TextDelta("done on native".into()),
                StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None },
            ],
        ]);
        let providers = GatedProviders::new(vec![("scripted", fallback.clone() as Arc<dyn ProviderAdapter>)]);
        let config = json!({
            "default": "lead-route",
            "presets": [{ "id": "lead-route", "provider": "outside", "model": "default", "fallbacks": [{ "provider": "scripted", "model": "m" }] }],
            "providers": { "scripted": { "enabled": true } },
        });
        let marker = "UNIQUE_UNCOMPACTED_GREP_MARKER";
        let pool = vec![Arc::new(Says(named_spec("grep"), format!("{marker} {}", "alpha beta gamma ".repeat(600)))) as Arc<dyn Tool>, named("Skill")];
        let world = turn_world_routed(
            fallback.clone(),
            Arc::new(NoMcp),
            Vec::new(),
            false,
            None,
            Some(pool),
            Arc::new(MockFileService::default()),
            true,
            Arc::new(Fixed),
            Arc::new(SmallAutoWindow { auto_limit: 500, target_tokens: 400 }),
            false,
            None,
            Some(routed(providers, config)),
        )
        .await;
        let (id, handle) = started_thread(&world, json!({ "provider": "outside", "model": "default", "agent": "lead", "tools": [{ "name": "grep" }] })).await;

        let covered_before = handle.header_snapshot().get("turnCoverage").cloned();
        start_turn(&id, &handle, "go").await;
        settled_turns(&world, &id, &handle, 1, covered_before).await;

        assert_eq!(*lock(&agent.ran), 1);
        let requests = lock(&fallback.requests).clone();
        assert_eq!(requests.len(), 3, "fallback native loop must run all 3 rounds");
        assert!(requests.iter().all(|req| req.options.tool_choice.is_none() && !req.tools.is_empty()), "carried trip must leave tools enabled");
        let notice_count = |req: &mixdog_core_api::domain::provider::ModelRequest| -> usize {
            req.messages
                .iter()
                .filter(|m| match &m.content {
                    mixdog_core_api::domain::provider::Content::Text(t) => t.contains(mixdog_agent::limits::COMPACTION_LIMIT_MODEL_NOTICE),
                    _ => false,
                })
                .count()
        };
        assert_eq!(notice_count(&requests[0]), 1, "first native request after outside trip must carry the advisory model notice once");
        assert_eq!(notice_count(&requests[1]), 1, "later native requests must not duplicate the advisory model notice");
        assert_eq!(notice_count(&requests[2]), 1, "later native requests must not duplicate the advisory model notice");
        let last_dump = format!("{:?}", requests.last().unwrap().messages);
        assert!(last_dump.contains(marker), "stopped guard carried from outside must keep native from compacting away grep results");
        let notices: Vec<_> = world
            .rig
            .feeds
            .frames(id.as_str())
            .into_iter()
            .filter(|(_, method, params)| {
                method == "item/completed"
                    && params["item"]["type"] == "statusRow"
                    && params["item"]["kind"] == "notice"
                    && params["item"].pointer("/meta/ext/code").and_then(Value::as_str) == Some("compaction-limit-reached")
            })
            .collect();
        assert_eq!(notices.len(), 1, "tripped guard carried to native must emit compaction-limit-reached once: {notices:?}");
    }

    // Part 3 (outside refusal alignment): a Completed round whose stop_reason is "refusal" with non-empty
    // refusal text must NOT reset the guard across outer Stop-hook continuation rounds.
    {
        #[derive(Default)]
        struct RefusingOutsideAgent {
            observed_streaks: Mutex<Vec<u32>>,
        }

        #[async_trait]
        impl OutsideAgents for RefusingOutsideAgent {
            fn serves(&self, header: &mixdog_store::schema::record::Header) -> bool {
                provider_of(header) == "outside"
            }
            fn prompts(&self, _: &Value) -> bool {
                true
            }
            async fn run(&self, turn: OutsideTurn) -> RunOutcome {
                let _ = turn.port.input_durable().await;
                let streak_before = turn.compaction_guard.consecutive_no_progress();
                lock(&self.observed_streaks).push(streak_before);
                if streak_before == 0 {
                    turn.compaction_guard.record_compaction();
                    turn.compaction_guard.record_compaction();
                }
                RunOutcome::Completed(Box::new(mixdog_agent::agent_tool::flow::seams::TurnResult {
                    content: "I cannot comply with that request.".into(),
                    report_content: None,
                    termination: None,
                    iterations: 1,
                    tool_calls_total: 0,
                    stop_reason: Some("refusal".into()),
                }))
            }
            async fn unrun(&self, _: &ThreadId, _: &str) {}
            fn loop_turn(&self, _: &ThreadId, _: &mixdog_store::schema::record::Header) -> Option<mixdog_store::schema::record::HeaderChange> {
                None
            }
        }

        let agent = Arc::new(RefusingOutsideAgent::default());
        OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent.clone()));
        HOOK_PROCESSES.with(|slot| {
            *slot.borrow_mut() =
                Some(Arc::new(ScriptedHookProcesses::new([r#"{"decision":"block","reason":"retry once"}"#.to_owned(), "{}".to_owned()], None)));
        });
        let world = turn_world_full(scripted(&[]), Arc::new(NoMcp), Vec::new(), false, None, None, Arc::new(MockFileService::default()), false).await;
        let (id, handle) = started_thread(&world, json!({ "provider": "outside", "model": "default" })).await;
        write_stop_hook_config(world.workspace.path());

        let covered_before = handle.header_snapshot().get("turnCoverage").cloned();
        start_turn(&id, &handle, "go").await;
        settled_turns(&world, &id, &handle, 1, covered_before).await;

        assert_eq!(*lock(&agent.observed_streaks), vec![0, 2], "refusal completion must not reset the guard across outer rounds");
    }
}

/// Defect caught (P2 review): across a native compaction-guard trip + failed send + outside hop
/// (through the real `FreshCompactor` heir summary) and across outside -> outside -> native
/// pre-output fail-back, the continuing route must deliver `COMPACTION_LIMIT_MODEL_NOTICE`
/// exactly once (neither zero nor two).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compaction_guard_delivers_model_notice_once_across_native_failed_send_outside_hop_and_failback() {
    use mixdog_agent::limits::{COMPACTION_LIMIT_MODEL_NOTICE, DEFAULT_MAX_NO_PROGRESS_COMPACTIONS};

    struct SmallAutoWindow {
        auto_limit: u64,
        target_tokens: u64,
    }

    #[async_trait]
    impl crate::run_host::host_seams::ConfigSeams for SmallAutoWindow {
        fn hidden_agent(&self, agent: Option<&str>) -> bool {
            crate::run_host::host_seams::ConfigSeams::hidden_agent(&Config, agent)
        }
        fn synced_compaction(&self, header: &mixdog_store::schema::record::Header, install: bool) -> Option<Value> {
            crate::run_host::host_seams::ConfigSeams::synced_compaction(&Config, header, install)
        }
        fn route_config(&self, header: &mixdog_store::schema::record::Header) -> mixdog_app_protocol::v2::thread::ThreadRoute {
            crate::run_host::host_seams::ConfigSeams::route_config(&Config, header)
        }
        fn settings_changes(&self, _: &ThreadId) -> Option<mixdog_core_session::session::turn_ops::SettingsFeed> {
            None
        }
        fn run_settings(&self, thread: &ThreadId, header: &mixdog_store::schema::record::Header) -> crate::run_host::assemble::RunSettings {
            let mut settings = crate::run_host::host_seams::ConfigSeams::run_settings(&Config, thread, header);
            settings.compact = Some(mixdog_agent::boundary::CompactSettings {
                auto: true,
                agent_owner: crate::run_host::compaction_world::is_agent_owner(header),
                context_window: Some(100_000),
                auto_limit: Some(self.auto_limit),
                target_tokens: Some(self.target_tokens),
                token_calibration: 1.0,
                last_context_tokens: header.get("lastContextTokens").and_then(Value::as_u64),
                ..Default::default()
            });
            settings
        }
        fn stored_instruction_files(&self) -> Option<Value> {
            None
        }
        fn response_language(&self) -> Option<(String, String)> {
            None
        }
    }

    // Part 1 (native trip + failed send -> outside hop with REAL FreshCompactor):
    // Native runs 3 no-progress compactions (tripping the guard) and commits the Hook notice row,
    // then the 4th send fails and hops to the outside agent. Real `FreshCompactor` drops the
    // `[mixdog-runtime]` Hook row from the heir summary (neither verbatim nor summarized), and the
    // re-armed latch delivers the notice once on `turn.input` so the outside model sees 1 copy total.
    {
        #[derive(Default)]
        struct HandoverObservingOutsideAgent {
            seen_inputs: Mutex<Vec<String>>,
            seen_handoff_leads: Mutex<Vec<String>>,
            seen_stopped: Mutex<Vec<bool>>,
            seen_remaining_notice: Mutex<Vec<Option<&'static str>>>,
        }

        #[async_trait]
        impl OutsideAgents for HandoverObservingOutsideAgent {
            fn serves(&self, header: &mixdog_store::schema::record::Header) -> bool {
                provider_of(header) == AGENT_ROUTE
            }
            fn prompts(&self, _: &Value) -> bool {
                true
            }
            async fn run(&self, turn: OutsideTurn) -> RunOutcome {
                let _ = turn.port.input_durable().await;
                let handoff = turn.history.hand_over().await.expect("real compactor hand_over").expect("taken_over produces a handoff");
                lock(&self.seen_handoff_leads).push(handoff.render_lead(true));
                lock(&self.seen_inputs).push(prompt_text(&turn.input));
                lock(&self.seen_stopped).push(turn.compaction_guard.is_stopped());
                lock(&self.seen_remaining_notice).push(turn.compaction_guard.take_model_notice());
                RunOutcome::Completed(Box::new(mixdog_agent::agent_tool::flow::seams::TurnResult {
                    content: "answered after outside handoff".into(),
                    report_content: None,
                    termination: None,
                    iterations: 1,
                    tool_calls_total: 0,
                    stop_reason: Some("end_turn".into()),
                }))
            }
            async fn unrun(&self, _: &ThreadId, _: &str) {}
            fn loop_turn(&self, _: &ThreadId, _: &mixdog_store::schema::record::Header) -> Option<mixdog_store::schema::record::HeaderChange> {
                None
            }
        }

        let agent = Arc::new(HandoverObservingOutsideAgent::default());
        OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent.clone()));
        let round = |id: &str| {
            vec![
                StreamEvent::ToolCallDone(ToolCall { id: id.into(), name: "grep".into(), arguments: json!({}), native_type: None }),
                StreamEvent::Completed { stop: Some(StopReason::ToolUse), pricing_model: None, request_ms: None },
            ]
        };
        // Round 1's lone execution group stays retained verbatim (`reduces == false`), so 4 tool rounds
        // trigger 3 automatic no-progress compactions (tripping DEFAULT_MAX_NO_PROGRESS_COMPACTIONS = 3)
        // right before request index 4, which OutFrom refuses so the turn hops to AGENT_ROUTE.
        let primary = OutFrom::new(vec![round("c1"), round("c2"), round("c3"), round("c4")], 4);
        let providers = GatedProviders::new(vec![("primary", primary.clone() as Arc<dyn ProviderAdapter>)]);
        let config = json!({
            "default": "lead-route",
            "presets": [{ "id": "lead-route", "provider": "primary", "model": "m1", "fallbacks": [{ "provider": AGENT_ROUTE, "model": "gem" }] }],
            "providers": { "primary": { "enabled": true } },
        });
        let pool = vec![Arc::new(Says(named_spec("grep"), "alpha beta gamma ".repeat(600))) as Arc<dyn Tool>, named("Skill")];
        let world = turn_world_routed(
            primary,
            Arc::new(NoMcp),
            Vec::new(),
            false,
            None,
            Some(pool),
            Arc::new(MockFileService::default()),
            true,
            Arc::new(Fixed),
            Arc::new(SmallAutoWindow { auto_limit: 500, target_tokens: 400 }),
            true,
            None,
            Some(routed(providers, config)),
        )
        .await;
        let header = json!({
            "provider": "primary",
            "model": "m1",
            "agent": "reviewer",
            "owner": "agent",
            "tools": [{ "name": "grep" }],
            "routeFallbackSource": { "preset": "lead-route" }
        });
        let (id, handle) = started_thread(&world, header).await;

        let covered_before = handle.header_snapshot().get("turnCoverage").cloned();
        start_turn(&id, &handle, "inspect the codebase").await;
        settled_turns(&world, &id, &handle, 1, covered_before).await;

        assert_eq!(*lock(&agent.seen_stopped), vec![true], "guard must have tripped on native before outside hop");
        assert_eq!(*lock(&agent.seen_remaining_notice), vec![None], "latch must be consumed for outside round 1");
        let leads = lock(&agent.seen_handoff_leads).clone();
        let inputs = lock(&agent.seen_inputs).clone();
        assert_eq!(leads.len(), 1);
        assert_eq!(inputs.len(), 1);
        assert_eq!(
            leads[0].matches(COMPACTION_LIMIT_MODEL_NOTICE).count(),
            0,
            "real FreshCompactor heir summary drops the committed [mixdog-runtime] Hook row: {}",
            leads[0]
        );
        assert_eq!(
            inputs[0].matches(COMPACTION_LIMIT_MODEL_NOTICE).count(),
            1,
            "outside prompt input must carry the advisory model notice once: {}",
            inputs[0]
        );
        let combined = format!("{}\n\n{}", leads[0], inputs[0]);
        assert_eq!(
            combined.matches(COMPACTION_LIMIT_MODEL_NOTICE).count(),
            1,
            "outside model must receive exactly one copy of the instruction (not 0 and not 2): {combined}"
        );
        let records = world.rig.store.records(&id);
        let replacement = records
            .iter()
            .rev()
            .find_map(|(_, record)| match record {
                Record::Compacted(compacted) => match &compacted.replacement {
                    Slot::Inline(entries) => Some(entries.clone()),
                    _ => None,
                },
                _ => None,
            })
            .expect("hand_over must store Record::Compacted");
        assert!(
            replacement.iter().all(|entry| !entry.body.to_string().contains(COMPACTION_LIMIT_MODEL_NOTICE)),
            "compacted replacement stored by hand_over must not retain a duplicate model-notice row: {replacement:?}"
        );
    }

    // Part 2 (native trip + failed send -> outside hop -> outside fails before output):
    // Because native already produced work (`loop_produced == true`), outside does NOT fail back
    // to a native fallback route (preventing any re-entry over the native-committed transcript).
    {
        #[derive(Default)]
        struct FailingOutsideAfterNative {
            seen_inputs: Mutex<Vec<String>>,
        }

        #[async_trait]
        impl OutsideAgents for FailingOutsideAfterNative {
            fn serves(&self, header: &mixdog_store::schema::record::Header) -> bool {
                provider_of(header) == AGENT_ROUTE
            }
            fn prompts(&self, _: &Value) -> bool {
                true
            }
            async fn run(&self, turn: OutsideTurn) -> RunOutcome {
                let _ = turn.port.input_durable().await;
                lock(&self.seen_inputs).push(prompt_text(&turn.input));
                RunOutcome::Failed(TurnError {
                    message: "account auth failed on outside agent".into(),
                    data: json!({ "reason": "acpAgentAccount" }),
                    provider_error: None,
                })
            }
            async fn unrun(&self, _: &ThreadId, _: &str) {}
            fn loop_turn(&self, _: &ThreadId, _: &mixdog_store::schema::record::Header) -> Option<mixdog_store::schema::record::HeaderChange> {
                None
            }
        }

        let agent = Arc::new(FailingOutsideAfterNative::default());
        OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent.clone()));
        let round = |id: &str| {
            vec![
                StreamEvent::ToolCallDone(ToolCall { id: id.into(), name: "grep".into(), arguments: json!({}), native_type: None }),
                StreamEvent::Completed { stop: Some(StopReason::ToolUse), pricing_model: None, request_ms: None },
            ]
        };
        let primary = OutFrom::new(vec![round("c1"), round("c2"), round("c3"), round("c4")], 4);
        let fallback_native = scripted_rounds(vec![vec![
            StreamEvent::TextDelta("should not run".into()),
            StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None },
        ]]);
        let providers = GatedProviders::new(vec![
            ("primary", primary.clone() as Arc<dyn ProviderAdapter>),
            ("fallback_native", fallback_native.clone() as Arc<dyn ProviderAdapter>),
        ]);
        let config = json!({
            "default": "lead-route",
            "presets": [{
                "id": "lead-route",
                "provider": "primary",
                "model": "m1",
                "fallbacks": [
                    { "provider": AGENT_ROUTE, "model": "gem" },
                    { "provider": "fallback_native", "model": "m2" }
                ]
            }],
            "providers": { "primary": { "enabled": true }, "fallback_native": { "enabled": true } },
        });
        let pool = vec![Arc::new(Says(named_spec("grep"), "alpha beta gamma ".repeat(600))) as Arc<dyn Tool>, named("Skill")];
        let world = turn_world_routed(
            primary,
            Arc::new(NoMcp),
            Vec::new(),
            false,
            None,
            Some(pool),
            Arc::new(MockFileService::default()),
            true,
            Arc::new(Fixed),
            Arc::new(SmallAutoWindow { auto_limit: 500, target_tokens: 400 }),
            false,
            None,
            Some(routed(providers, config)),
        )
        .await;
        let header = json!({
            "provider": "primary",
            "model": "m1",
            "agent": "reviewer",
            "owner": "agent",
            "tools": [{ "name": "grep" }],
            "routeFallbackSource": { "preset": "lead-route" }
        });
        let (id, handle) = started_thread(&world, header).await;

        start_turn(&id, &handle, "inspect the codebase").await;
        until(&world, &handle, "failed turn after outside failure", || {
            world.rig.feeds.frames(id.as_str()).iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "failed")
        })
        .await;

        let inputs = lock(&agent.seen_inputs).clone();
        assert_eq!(inputs.len(), 1);
        assert_eq!(inputs[0].matches(COMPACTION_LIMIT_MODEL_NOTICE).count(), 1);
        assert!(lock(&fallback_native.requests).is_empty(), "outside failure after native produced work must not fail back to a second native loop");
    }

    // Part 3 (outside A trips before output -> SwitchOutside to outside B which consumes the notice
    // onto in-memory prompt_input -> outside B fails before output -> SwitchLoop fail-back to native):
    // Because outside B never committed a notice row, `outside.rs` restores the latch and the native
    // fallback receives exactly one copy of the instruction (not 0 and not 2).
    {
        #[derive(Default)]
        struct ChainedOutsideAgents {
            b_inputs: Mutex<Vec<String>>,
        }

        #[async_trait]
        impl OutsideAgents for ChainedOutsideAgents {
            fn serves(&self, header: &mixdog_store::schema::record::Header) -> bool {
                matches!(provider_of(header), "outside" | AGENT_ROUTE)
            }
            fn prompts(&self, _: &Value) -> bool {
                true
            }
            async fn run(&self, turn: OutsideTurn) -> RunOutcome {
                let _ = turn.port.input_durable().await;
                if provider_of(&turn.header) == "outside" {
                    for _ in 0..DEFAULT_MAX_NO_PROGRESS_COMPACTIONS {
                        turn.compaction_guard.record_compaction();
                    }
                    assert!(turn.compaction_guard.is_stopped());
                } else {
                    lock(&self.b_inputs).push(prompt_text(&turn.input));
                }
                RunOutcome::Failed(TurnError {
                    message: "account auth failed on outside agent".into(),
                    data: json!({ "reason": "acpAgentAccount" }),
                    provider_error: None,
                })
            }
            async fn unrun(&self, _: &ThreadId, _: &str) {}
            fn loop_turn(&self, _: &ThreadId, _: &mixdog_store::schema::record::Header) -> Option<mixdog_store::schema::record::HeaderChange> {
                None
            }
        }

        let agent = Arc::new(ChainedOutsideAgents::default());
        OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent.clone()));
        let round = |id: &str| {
            vec![
                StreamEvent::ToolCallDone(ToolCall { id: id.into(), name: "grep".into(), arguments: json!({}), native_type: None }),
                StreamEvent::Completed { stop: Some(StopReason::ToolUse), pricing_model: None, request_ms: None },
            ]
        };
        let fallback_native = scripted_rounds(vec![
            round("c1"),
            vec![
                StreamEvent::TextDelta("done on native after fail-back".into()),
                StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None },
            ],
        ]);
        let providers = GatedProviders::new(vec![("scripted", fallback_native.clone() as Arc<dyn ProviderAdapter>)]);
        let config = json!({
            "default": "lead-route",
            "presets": [{
                "id": "lead-route",
                "provider": "outside",
                "model": "default",
                "fallbacks": [
                    { "provider": AGENT_ROUTE, "model": "default" },
                    { "provider": "scripted", "model": "m" }
                ]
            }],
            "providers": { "scripted": { "enabled": true } },
        });
        let pool = vec![Arc::new(Says(named_spec("grep"), "small".into())) as Arc<dyn Tool>, named("Skill")];
        let world = turn_world_routed(
            fallback_native.clone(),
            Arc::new(NoMcp),
            Vec::new(),
            false,
            None,
            Some(pool),
            Arc::new(MockFileService::default()),
            true,
            Arc::new(Fixed),
            Arc::new(SmallAutoWindow { auto_limit: 500, target_tokens: 400 }),
            false,
            None,
            Some(routed(providers, config)),
        )
        .await;
        let (id, handle) = started_thread(&world, json!({ "provider": "outside", "model": "default", "agent": "lead", "tools": [{ "name": "grep" }] })).await;

        let covered_before = handle.header_snapshot().get("turnCoverage").cloned();
        start_turn(&id, &handle, "go").await;
        settled_turns(&world, &id, &handle, 1, covered_before).await;

        let b_inputs = lock(&agent.b_inputs).clone();
        assert_eq!(b_inputs.len(), 1);
        assert_eq!(
            b_inputs[0].matches(COMPACTION_LIMIT_MODEL_NOTICE).count(),
            1,
            "outside_b must receive the advisory notice once on prompt_input: {}",
            b_inputs[0]
        );
        let requests = lock(&fallback_native.requests).clone();
        assert_eq!(requests.len(), 2, "native fallback must run both rounds");
        let notice_count = |req: &mixdog_core_api::domain::provider::ModelRequest| -> usize {
            req.messages
                .iter()
                .filter(|m| match &m.content {
                    mixdog_core_api::domain::provider::Content::Text(t) => t.contains(COMPACTION_LIMIT_MODEL_NOTICE),
                    _ => false,
                })
                .count()
        };
        assert_eq!(notice_count(&requests[0]), 1, "native fail-back request 0 must carry exactly one copy of the instruction");
        assert_eq!(notice_count(&requests[1]), 1, "native fail-back request 1 must still carry exactly one copy (no duplicate)");
    }
}
