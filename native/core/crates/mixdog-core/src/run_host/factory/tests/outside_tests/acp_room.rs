//! ACP replay byte limits and handoff room across compaction and idle clears.

use super::*;

/// Regression (#599): real manual `/compact` (`thread/compact/start` via `HostManualCompaction` -> `SessionCompactors`
/// -> `FreshCompactor`) targeting `acp-antigravity` commits a sendable fresh replay for reducible over-limit Korean
/// history and rejects mandatory irreducible multibyte input before any summary call without mutating persisted state.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn manual_compaction_enforces_acp_replay_byte_limit_on_oversized_multibyte_history() {
    use mixdog_agent::message::content_text;
    use mixdog_agent::project::project_for_wire;
    use mixdog_ai::providers::antigravity_cli::PROVIDER_ID as ACP_ANTIGRAVITY;
    use mixdog_ai::providers::antigravity_cli::host::{PROMPT_TEXT_LIMIT, fresh_prompt_text_bytes};

    const SUMMARY: &str = "## Goal\n- HANDOFF_SUMMARY_599\n\n## Constraints & Preferences\n- (none)\n\n## User Messages\n- (none)\n\n## Progress\n### Done\n- done\n\n### In Progress\n- (none)\n\n### Blocked\n- (none)\n\n## Key Decisions\n- (none)\n\n## Next Steps\n- (none)\n\n## Critical Context\n- (none)\n\n## Relevant Files\n- (none)";

    fn done(text: &str) -> Vec<StreamEvent> {
        vec![StreamEvent::TextDelta(text.to_owned()), StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None }]
    }

    async fn run_turn(world: &World, id: &ThreadId, handle: &Arc<mixdog_core_session::session::SessionHandle>, op: &str, prompt: &str, count: usize) {
        let covered = handle.header_snapshot().get("turnCoverage").cloned();
        let started =
            handle.request(request("turn/start", json!({ "threadId": id, "opId": op, "input": { "prompt": prompt } }), op)).await.expect("turn/start");
        assert!(matches!(started, Reply::Value(_)));
        settled_turns(world, id, handle, count, covered).await;
    }

    async fn setup(prompts: [&str; 2]) -> (World, Arc<Scripted>, ThreadId, Arc<mixdog_core_session::session::SessionHandle>) {
        // Extra summary replies cover ACP folded summarization on reducible history and avoid script exhaustion on unfixed paths.
        let provider = Arc::new(Scripted {
            id: ProviderId::from(ACP_ANTIGRAVITY),
            policy: RetryPolicy::codex_default(),
            keepalive: KeepaliveSchedule::SPEC,
            codec: MockCodec,
            script: Mutex::new(VecDeque::from([done("ok"), done("ok"), done(SUMMARY), done(SUMMARY), done(SUMMARY), done(SUMMARY)])),
            requests: Mutex::new(Vec::new()),
            fail_first: std::sync::atomic::AtomicBool::new(false),
        });
        let world = turn_world_at(
            provider.clone(),
            Arc::new(NoMcp),
            Vec::new(),
            false,
            None,
            None,
            Arc::new(MockFileService::default()),
            false,
            Arc::new(Fixed),
            Arc::new(HeaderCompactConfig),
            true,
            None,
        )
        .await;
        world.registry.init_providers(json!({ ACP_ANTIGRAVITY: { "enabled": true } }).as_object().expect("providers")).await.expect("init acp-antigravity");
        let (id, handle) = started_thread(&world, json!({ "provider": ACP_ANTIGRAVITY, "model": "m", "contextWindow": 200_000 })).await;
        run_turn(&world, &id, &handle, "op-1", prompts[0], 1).await;
        run_turn(&world, &id, &handle, "op-2", prompts[1], 2).await;
        (world, provider, id, handle)
    }

    // 52,000 Korean chars = 156,000 UTF-8 bytes (~78k estimated tokens < 200k window, yet > 150,000-byte ACP prompt limit).
    let oversized_korean = "가나다라".repeat(13_000);

    // Reducible over-limit Korean history commits a sendable fresh replay that keeps summary + latest input under the host limit.
    {
        let earlier = format!("이전 대화 기록 {oversized_korean}");
        let (world, provider, id, handle) = setup([earlier.as_str(), "최신 요청을 유지해줘 KEEP_USER_599"]).await;

        let before_rows = world.directory.model_context(&id).read().await.expect("pre-compact model context");
        assert_eq!(before_rows, world.rig.store.model_context(&id));
        let before_messages: Vec<_> = before_rows.iter().map(|(_, row)| message_of(row).expect("valid row")).collect();
        assert!(fresh_prompt_text_bytes(&project_for_wire(&before_messages)) > PROMPT_TEXT_LIMIT);
        let calls_before = lock(&provider.requests).len();
        assert_eq!(calls_before, 2);

        let Reply::Value(reply) = handle
            .request(request("thread/compact/start", json!({ "threadId": id, "opId": "op-compact-ok" }), "op-compact-ok"))
            .await
            .expect("thread/compact/start")
        else {
            panic!("thread/compact/start must reply with a value");
        };

        assert_eq!(reply["changed"], json!(true), "reducible over-limit Korean history must compact: {reply}");
        assert!(reply.get("error").is_none_or(Value::is_null), "reducible compaction must not error: {reply}");
        assert_eq!(reply["freshContext"], json!(true), "reducible compaction must report freshContext=true: {reply}");
        assert!(lock(&provider.requests).len() > calls_before, "reducible manual compact must run summarization");

        assert!(world.rig.store.records(&id).iter().any(|(_, r)| matches!(r, Record::Compacted(_))), "must persist Record::Compacted");
        let after_rows = world.directory.model_context(&id).read().await.expect("post-compact model context");
        assert_eq!(after_rows, world.rig.store.model_context(&id));
        let after_messages: Vec<_> = after_rows.iter().map(|(_, row)| message_of(row).expect("valid row")).collect();
        assert!(after_messages.iter().any(|m| m.text().contains("HANDOFF_SUMMARY_599")), "persisted context must contain summary");
        assert!(after_messages.iter().any(|m| m.role() == Role::User && m.text().contains("KEEP_USER_599")), "persisted context must keep latest user input");
        assert!(fresh_prompt_text_bytes(&project_for_wire(&after_messages)) <= PROMPT_TEXT_LIMIT);

        let header = handle.live_header().header();
        assert_eq!(header.get("compaction").and_then(|c| c.get("lastChanged")), Some(&json!(true)));
        assert_eq!(header.get("pendingCacheBreakIntent"), Some(&json!("manual_compaction")));

        {
            let mut script = lock(&provider.script);
            script.clear();
            script.push_back(done("ok"));
        }
        run_turn(&world, &id, &handle, "op-3", "다음 작업을 이어서 진행해줘 NEXT_USER_599", 3).await;
        let next_req = lock(&provider.requests).last().cloned().expect("next turn request");
        let next_bytes = fresh_prompt_text_bytes(&next_req.messages);
        assert!(next_bytes <= PROMPT_TEXT_LIMIT, "persisted context with next user prompt must fit {PROMPT_TEXT_LIMIT}-byte ACP limit, got {next_bytes}");
        assert!(next_req.messages.iter().any(|m| content_text(&m.content).contains("HANDOFF_SUMMARY_599")));
        assert!(next_req.messages.iter().any(|m| m.role == Role::User && content_text(&m.content).contains("KEEP_USER_599")));
        assert!(next_req.messages.iter().any(|m| m.role == Role::User && content_text(&m.content).contains("NEXT_USER_599")));
    }

    // Mandatory irreducible multibyte input rejects before any summary call and preserves persisted state untouched.
    {
        let mandatory_input = format!("MANDATORY_INPUT_599 {oversized_korean}");
        let (world, provider, id, handle) = setup(["이전 대화 맥락", mandatory_input.as_str()]).await;

        let before_rows = world.directory.model_context(&id).read().await.expect("pre-compact model context");
        let before_store_rows = world.rig.store.model_context(&id);
        assert_eq!(before_rows, before_store_rows);
        let before_messages: Vec<_> = before_rows.iter().map(|(_, row)| message_of(row).expect("valid row")).collect();
        assert!(before_messages.iter().any(|m| m.role() == Role::User && m.text().contains("MANDATORY_INPUT_599")));
        let before_projected = project_for_wire(&before_messages);
        assert!(fresh_prompt_text_bytes(&before_projected) > PROMPT_TEXT_LIMIT);
        assert!(
            before_projected.iter().rfind(|m| m.role == Role::User).is_some_and(|m| fresh_prompt_text_bytes(std::slice::from_ref(m)) > PROMPT_TEXT_LIMIT),
            "mandatory user input alone must exceed {PROMPT_TEXT_LIMIT}-byte ACP prompt limit"
        );
        let calls_before = lock(&provider.requests).len();
        assert_eq!(calls_before, 2);

        let Reply::Value(reply) = handle
            .request(request("thread/compact/start", json!({ "threadId": id, "opId": "op-compact-reject" }), "op-compact-reject"))
            .await
            .expect("thread/compact/start")
        else {
            panic!("thread/compact/start must reply with a value");
        };

        assert_eq!(lock(&provider.requests).len(), calls_before, "mandatory irreducible input must reject before any summary call");
        assert_eq!(reply["changed"], json!(false), "mandatory irreducible input must not apply compaction: {reply}");
        let error = reply.get("error").and_then(Value::as_str).expect("rejection must surface an error");
        assert!(
            error.contains("Antigravity CLI fresh replay") && error.contains(&PROMPT_TEXT_LIMIT.to_string()),
            "rejection must cite the ACP fresh replay byte limit: {reply}"
        );
        assert_eq!(reply["freshContext"], json!(false), "rejected compaction must report freshContext=false: {reply}");

        assert!(world.rig.store.records(&id).iter().all(|(_, r)| !matches!(r, Record::Compacted(_))), "rejected compaction must not persist Record::Compacted");
        let after_rows = world.directory.model_context(&id).read().await.expect("post-rejection model context");
        assert_eq!(after_rows, before_rows, "rejected compaction must preserve persisted model_context untouched");
        assert_eq!(world.rig.store.model_context(&id), before_store_rows, "rejected compaction must preserve stored context untouched");

        let header = handle.live_header().header();
        assert_eq!(header.get("compaction").and_then(|c| c.get("lastChanged")), Some(&json!(false)));
        assert_eq!(header.get("compaction").and_then(|c| c.get("lastStage")), Some(&json!("manual_failed")));
        assert_eq!(header.get("compaction").and_then(|c| c.get("lastError")), Some(&json!(error)));
        assert!(header.get("pendingCacheBreakIntent").is_none(), "rejected compaction must not arm pendingCacheBreakIntent");
    }
}

const ACP_CONCISE_SUMMARY_599: &str = "## Goal\n- OK599\n## Constraints\n- b\n## User Messages\n- c\n## Progress\n- d\n## Key Decisions\n- e\n## Next Steps\n- f\n## Critical Context\n- g\n## Relevant Files\n- h";

struct AcpIdleConfig(Value);

impl crate::run_host::host_seams::ConfigSeams for AcpIdleConfig {
    fn hidden_agent(&self, agent: Option<&str>) -> bool {
        HeaderCompactConfig.hidden_agent(agent)
    }
    fn synced_compaction(&self, header: &mixdog_store::schema::record::Header, install: bool) -> Option<Value> {
        HeaderCompactConfig.synced_compaction(header, install)
    }
    fn route_config(&self, header: &mixdog_store::schema::record::Header) -> mixdog_app_protocol::v2::thread::ThreadRoute {
        let mut route = HeaderCompactConfig.route_config(header);
        route.auto_clear = Some(self.0.clone());
        route
    }
    fn settings_changes(&self, thread: &ThreadId) -> Option<mixdog_core_session::session::turn_ops::SettingsFeed> {
        HeaderCompactConfig.settings_changes(thread)
    }
    fn run_settings(&self, thread: &ThreadId, header: &mixdog_store::schema::record::Header) -> crate::run_host::assemble::RunSettings {
        let mut settings = HeaderCompactConfig.run_settings(thread, header);
        if let Some(compact) = settings.compact.as_mut() {
            compact.auto = false;
        }
        settings
    }
    fn stored_instruction_files(&self) -> Option<Value> {
        HeaderCompactConfig.stored_instruction_files()
    }
    fn response_language(&self) -> Option<(String, String)> {
        HeaderCompactConfig.response_language()
    }
}

fn acp_text_done(text: &str) -> Vec<StreamEvent> {
    vec![StreamEvent::TextDelta(text.to_owned()), StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None }]
}

async fn start_thread_with_op(world: &World, op: &str, header: Value) -> (ThreadId, Arc<mixdog_core_session::session::SessionHandle>) {
    let reply = world
        .directory
        .request(request("thread/start", json!({ "opId": op, "kind": "task", "projectPath": world.workspace.path() }), op))
        .await
        .expect("thread/start");
    let Reply::Subscribe(subscribe) = reply else { panic!("thread/start subscribes") };
    let id = ThreadId::from(subscribe.result["thread"]["id"].as_str().expect("thread id"));
    let handle = world.directory.handle(&id).expect("loaded");
    handle
        .request(CoreRequest {
            method: Method("thread/header/patch"),
            params: json!({ "threadId": id, "set": header }),
            op: None,
            ctx: CallContext::internal("test"),
        })
        .await
        .expect("route");
    (id, handle)
}

async fn run_settled_turn(world: &World, id: &ThreadId, handle: &Arc<mixdog_core_session::session::SessionHandle>, op: &str, prompt: &str, count: usize) {
    let covered = handle.header_snapshot().get("turnCoverage").cloned();
    let started = handle.request(request("turn/start", json!({ "threadId": id, "opId": op, "input": { "prompt": prompt } }), op)).await.expect("turn/start");
    assert!(matches!(started, Reply::Value(_)));
    settled_turns(world, id, handle, count, covered).await;
}

struct AcpArmedIdleOverflowFixture {
    clock: Arc<Moving>,
    world: World,
    provider: Arc<Scripted>,
    id: ThreadId,
    handle: Arc<mixdog_core_session::session::SessionHandle>,
    tight_prompt: String,
    overflowing_summary: String,
}

async fn setup_acp_armed_idle_overflow_fixture() -> AcpArmedIdleOverflowFixture {
    use std::sync::atomic::{AtomicI64, Ordering};

    use mixdog_agent::project::project_for_wire;
    use mixdog_ai::providers::antigravity_cli::PROVIDER_ID as ACP_ANTIGRAVITY;
    use mixdog_ai::providers::antigravity_cli::host::{PROMPT_TEXT_LIMIT, fresh_prompt_text_bytes};

    async fn setup_world(
        clock: Arc<Moving>,
        script: Vec<Vec<StreamEvent>>,
        auto_clear: Value,
    ) -> (World, Arc<Scripted>, ThreadId, Arc<mixdog_core_session::session::SessionHandle>) {
        let provider = Arc::new(Scripted {
            id: ProviderId::from(ACP_ANTIGRAVITY),
            policy: RetryPolicy::codex_default(),
            keepalive: KeepaliveSchedule::SPEC,
            codec: MockCodec,
            script: Mutex::new(VecDeque::from(script)),
            requests: Mutex::new(Vec::new()),
            fail_first: std::sync::atomic::AtomicBool::new(false),
        });
        let world = turn_world_at(
            provider.clone(),
            Arc::new(NoMcp),
            Vec::new(),
            false,
            None,
            None,
            Arc::new(MockFileService::default()),
            false,
            clock,
            Arc::new(AcpIdleConfig(auto_clear)),
            true,
            None,
        )
        .await;
        world.registry.init_providers(json!({ ACP_ANTIGRAVITY: { "enabled": true } }).as_object().expect("providers")).await.expect("init acp-antigravity");
        let (id, handle) = started_thread(&world, json!({ "provider": ACP_ANTIGRAVITY, "model": "m", "contextWindow": 1_048_576 })).await;
        (world, provider, id, handle)
    }

    let older_user = format!("이전 대화: {}", "기록".repeat(2_000));
    let base_latest = "요청: ".to_owned();
    let auto_clear = json!({ "enabled": true, "idleMs": 300_000, "minContextPercent": 0 });

    let base_header_bytes = {
        let probe_clock = Arc::new(Moving(AtomicI64::new(1_700_000_000_000)));
        let (world, _, id, handle) =
            setup_world(probe_clock, vec![acp_text_done("ok"), acp_text_done("ok"), acp_text_done(ACP_CONCISE_SUMMARY_599)], auto_clear.clone()).await;
        run_settled_turn(&world, &id, &handle, "op-p1", &older_user, 1).await;
        run_settled_turn(&world, &id, &handle, "op-p2", &base_latest, 2).await;
        let Reply::Value(reply) =
            handle.request(request("thread/compact/start", json!({ "threadId": id, "opId": "op-p-compact" }), "op-p-compact")).await.expect("probe compact")
        else {
            panic!("probe compact must reply with a value");
        };
        assert_eq!(reply["changed"], json!(true), "probe compact must succeed: {reply}");
        let rows = world.directory.model_context(&id).read().await.expect("probe model context");
        let messages: Vec<_> = rows.iter().map(|(_, row)| message_of(row).expect("valid row")).collect();
        fresh_prompt_text_bytes(&project_for_wire(&messages)) - (2 + ACP_CONCISE_SUMMARY_599.len())
    };

    let tight_prompt = format!("{base_latest}{}", "x".repeat(PROMPT_TEXT_LIMIT - 180 - base_header_bytes));
    let overflowing_summary = format!("{ACP_CONCISE_SUMMARY_599}\n- {}", "y".repeat(300));
    let clock = Arc::new(Moving(AtomicI64::new(1_700_000_000_000)));
    let (world, provider, id, handle) = setup_world(clock.clone(), vec![acp_text_done("ok"), acp_text_done("ok")], auto_clear).await;
    run_settled_turn(&world, &id, &handle, "op-1", &older_user, 1).await;
    run_settled_turn(&world, &id, &handle, "op-2", &tight_prompt, 2).await;
    assert_eq!(lock(&provider.requests).len(), 2);

    // First idle auto-clear pays for one overflowing ACP summary, records the room floor, and still lets Turn 3 complete.
    clock.0.fetch_add(10 * 60_000, Ordering::SeqCst);
    lock(&provider.script).extend([acp_text_done(&overflowing_summary), acp_text_done("turn-3-ok")]);
    run_settled_turn(&world, &id, &handle, "op-3", &tight_prompt, 3).await;
    assert_eq!(lock(&provider.requests).len(), 4, "first idle auto-clear runs one overflowing summary plus Turn 3");
    assert!(world.rig.store.records(&id).iter().all(|(_, r)| !matches!(r, Record::Compacted(_))));

    AcpArmedIdleOverflowFixture { clock, world, provider, id, handle, tight_prompt, overflowing_summary }
}

/// Regression (#599 P1): an idle auto-clear before submission runs through `HostManualCompaction` (`active_turn: false`)
/// and must enforce the completed-handoff room floor after an ACP handoff overflow without repeating the expensive summary,
/// blocking live sends, preventing explicit manual `/compact`, or adding active-turn continuation text.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn idle_auto_clear_enforces_acp_completed_handoff_room_floor_without_blocking_manual_or_live_sends() {
    use std::sync::atomic::Ordering;

    use mixdog_agent::message::{Source, content_text};
    use mixdog_agent::project::project_for_wire;
    use mixdog_ai::providers::antigravity_cli::host::{PROMPT_TEXT_LIMIT, fresh_prompt_text_bytes};

    let AcpArmedIdleOverflowFixture { clock, world, provider, id, handle, tight_prompt, .. } = setup_acp_armed_idle_overflow_fixture().await;

    // Second idle auto-clear on equally tight history makes zero summary calls and does not block Turn 4.
    clock.0.fetch_add(10 * 60_000, Ordering::SeqCst);
    lock(&provider.script).push_back(acp_text_done("turn-4-ok"));
    run_settled_turn(&world, &id, &handle, "op-4", &tight_prompt, 4).await;
    assert_eq!(lock(&provider.requests).len(), 5, "second idle auto-clear must make zero summary calls");
    assert!(world.rig.store.records(&id).iter().all(|(_, r)| !matches!(r, Record::Compacted(_))));

    // Explicit manual `/compact` stays allowed on the same tight history, emits no continuation text, and commits.
    let calls_before_manual = lock(&provider.requests).len();
    lock(&provider.script).extend(std::iter::repeat_with(|| acp_text_done(ACP_CONCISE_SUMMARY_599)).take(8));
    let Reply::Value(reply) =
        handle.request(request("thread/compact/start", json!({ "threadId": id, "opId": "op-manual" }), "op-manual")).await.expect("manual compact")
    else {
        panic!("manual compact must reply with a value");
    };
    assert_eq!(reply["changed"], json!(true), "true manual /compact must remain allowed: {reply}");
    assert_eq!(reply["freshContext"], json!(true), "manual /compact must report freshContext=true: {reply}");
    assert!(lock(&provider.requests).len() > calls_before_manual, "manual /compact must run summarization");
    assert!(world.rig.store.records(&id).iter().any(|(_, r)| matches!(r, Record::Compacted(_))));

    let after_rows = world.directory.model_context(&id).read().await.expect("post-compact model context");
    let after_messages: Vec<_> = after_rows.iter().map(|(_, row)| message_of(row).expect("valid row")).collect();
    assert!(after_messages.iter().any(|m| m.text().contains("OK599")));
    assert!(after_messages.iter().all(|m| m.source != Some(Source::ActiveTurnContinuation)));
    assert!(fresh_prompt_text_bytes(&project_for_wire(&after_messages)) <= PROMPT_TEXT_LIMIT);

    let calls_after_manual = lock(&provider.requests).len();
    {
        let mut script = lock(&provider.script);
        script.clear();
        script.push_back(acp_text_done("turn-5-ok"));
    }
    run_settled_turn(&world, &id, &handle, "op-5", "다음 작업 NEXT_599", 5).await;
    assert_eq!(lock(&provider.requests).len(), calls_after_manual + 1);
    let next_req = lock(&provider.requests).last().cloned().expect("next turn request");
    assert!(next_req.messages.iter().any(|m| content_text(&m.content).contains("OK599")));
    assert!(next_req.messages.iter().any(|m| m.role == Role::User && content_text(&m.content).contains("NEXT_599")));
}

/// Regression (#599 copy-only heir): copying an ACP source via `thread/fork` (`compact: true`) into a non-ACP heir
/// must judge the compacted copy against the heir's route/token budget instead of the source's 150,000-byte ACP limit.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acp_source_compacted_copy_to_non_acp_heir_allows_over_acp_byte_limit_when_within_token_budget() {
    use mixdog_agent::project::project_for_wire;
    use mixdog_ai::providers::antigravity_cli::PROVIDER_ID as ACP_ANTIGRAVITY;
    use mixdog_ai::providers::antigravity_cli::host::{PROMPT_TEXT_LIMIT, fresh_prompt_text_bytes};

    const SUMMARY_BASE: &str = "## Goal\n- HANDOFF_HEIR_599\n## Constraints\n- b\n## User Messages\n- c\n## Progress\n- d\n## Key Decisions\n- e\n## Next Steps\n- f\n## Critical Context\n- g\n## Relevant Files\n- h";

    let provider = Arc::new(Scripted {
        id: ProviderId::from(ACP_ANTIGRAVITY),
        policy: RetryPolicy::codex_default(),
        keepalive: KeepaliveSchedule::SPEC,
        codec: MockCodec,
        script: Mutex::new(VecDeque::from([acp_text_done("ok"), acp_text_done("ok")])),
        requests: Mutex::new(Vec::new()),
        fail_first: std::sync::atomic::AtomicBool::new(false),
    });
    let world = turn_world_at(
        provider.clone(),
        Arc::new(NoMcp),
        Vec::new(),
        false,
        None,
        None,
        Arc::new(MockFileService::default()),
        false,
        Arc::new(Fixed),
        Arc::new(HeaderCompactConfig),
        true,
        None,
    )
    .await;
    world.registry.init_providers(json!({ ACP_ANTIGRAVITY: { "enabled": true } }).as_object().expect("providers")).await.expect("init acp-antigravity");

    let (source_id, source_handle) =
        start_thread_with_op(&world, "op-start-source", json!({ "provider": ACP_ANTIGRAVITY, "model": "m", "contextWindow": 1_048_576 })).await;
    let (heir_id, _heir_handle) =
        start_thread_with_op(&world, "op-start-heir", json!({ "provider": "openai", "model": "gpt-5", "contextWindow": 1_048_576 })).await;
    *lock(&world.rig.inherit.budget) = Some(200_000);
    *lock(&world.rig.inherit.basis) = Some((200_000, 60_000, true));

    // Retained latest prompt fits under the 150,000-byte ACP limit (~145 KB), while the summarized handoff (~7.6 KB)
    // pushes the combined compacted copy past 150,000 bytes (~51k tokens << 200k non-ACP heir budget).
    let older_user = format!("이전 대화 맥락: {}", "기록".repeat(2_000));
    let retained_prompt = format!("최신 요청 KEEP_HEIR_599 {}", "word ".repeat(29_000));
    let long_summary = format!("{SUMMARY_BASE}\n- {}", "note ".repeat(1_500));
    run_settled_turn(&world, &source_id, &source_handle, "op-1", &older_user, 1).await;
    run_settled_turn(&world, &source_id, &source_handle, "op-2", &retained_prompt, 2).await;

    let before_source_rows = world.directory.model_context(&source_id).read().await.expect("source model context before fork");
    let before_source_messages: Vec<_> = before_source_rows.iter().map(|(_, row)| message_of(row).expect("valid source row")).collect();
    let latest_projected = project_for_wire(&before_source_messages);
    assert!(
        latest_projected.iter().rfind(|m| m.role == Role::User).is_some_and(|m| fresh_prompt_text_bytes(std::slice::from_ref(m)) < PROMPT_TEXT_LIMIT),
        "retained source request alone must stay under {PROMPT_TEXT_LIMIT} bytes so overflow comes from handoff + retained request"
    );
    assert_eq!(lock(&provider.requests).len(), 2);

    lock(&provider.script).extend(std::iter::repeat_with(|| acp_text_done(&long_summary)).take(4));
    let Reply::Value(fork) = source_handle
        .request(request(
            "thread/fork",
            json!({ "threadId": source_id, "intoThreadId": heir_id, "compact": true, "opId": "op-fork-non-acp" }),
            "op-fork-non-acp",
        ))
        .await
        .expect("compacted copy from ACP source to non-ACP heir within token budget must succeed")
    else {
        panic!("thread/fork must reply with a value");
    };

    assert_eq!(fork["compacted"], json!(true), "non-ACP heir copy must report compacted=true: {fork}");
    assert_eq!(fork["provider"], json!("openai"), "heir must keep its non-ACP route: {fork}");
    assert!(lock(&provider.requests).len() > 2, "compacted copy must run summarization");

    let heir_rows = world.directory.model_context(&heir_id).read().await.expect("heir model context");
    assert_eq!(heir_rows, world.rig.store.model_context(&heir_id));
    let heir_messages: Vec<_> = heir_rows.iter().map(|(_, row)| message_of(row).expect("valid heir row")).collect();
    assert!(heir_messages.iter().any(|m| m.text().contains("HANDOFF_HEIR_599")), "heir must receive the summarized handoff");
    assert!(heir_messages.iter().any(|m| m.role() == Role::User && m.text().contains("KEEP_HEIR_599")), "heir must retain the latest user request");
    let heir_acp_bytes = fresh_prompt_text_bytes(&project_for_wire(&heir_messages));
    assert!(
        heir_acp_bytes > PROMPT_TEXT_LIMIT,
        "summarized handoff + retained request must exceed ACP {PROMPT_TEXT_LIMIT}-byte cap ({heir_acp_bytes} bytes) yet succeed for non-ACP heir"
    );

    assert_eq!(
        world.directory.model_context(&source_id).read().await.expect("source model context after fork"),
        before_source_rows,
        "copy-only heir compaction must leave source model_context untouched"
    );
    assert!(
        world.rig.store.records(&source_id).iter().all(|(_, r)| !matches!(r, Record::Compacted(_))),
        "copy-only heir compaction must not commit Record::Compacted to source"
    );
    let archives = |id: &ThreadId| world.workspace.path().join("data").join("tool-results").join(id.as_str());
    assert!(archives(&heir_id).is_dir(), "what the copy's compaction archived is the heir's");
    assert!(!archives(&source_id).exists(), "nothing is written among the source's files");
}

/// Regression (#599 copy-only heir): a successful compacted copy via `thread/fork` (`compact: true`) does not commit to
/// the source thread and must not clear the source's previously recorded ACP failed-room guard (`acp_handoff_overflow`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compacted_copy_for_heir_preserves_acp_source_failed_room_guard() {
    use std::sync::atomic::Ordering;

    use mixdog_ai::providers::antigravity_cli::PROVIDER_ID as ACP_ANTIGRAVITY;

    let AcpArmedIdleOverflowFixture { clock, world, provider, id: source_id, handle: source_handle, tight_prompt, overflowing_summary } =
        setup_acp_armed_idle_overflow_fixture().await;
    let (heir_id, _heir_handle) =
        start_thread_with_op(&world, "op-start-heir", json!({ "provider": ACP_ANTIGRAVITY, "model": "m", "contextWindow": 1_048_576 })).await;
    *lock(&world.rig.inherit.budget) = Some(200_000);
    *lock(&world.rig.inherit.basis) = Some((200_000, 100_000, true));

    let source_rows_before_copy = world.directory.model_context(&source_id).read().await.expect("source model context before copy");

    // A successful compacted copy into an heir must leave the source transcript untouched and preserve its failed-room guard.
    lock(&provider.script).extend(std::iter::repeat_with(|| acp_text_done(ACP_CONCISE_SUMMARY_599)).take(8));
    let Reply::Value(fork) = source_handle
        .request(request("thread/fork", json!({ "threadId": source_id, "intoThreadId": heir_id, "compact": true, "opId": "op-fork-copy" }), "op-fork-copy"))
        .await
        .expect("compacted copy for heir must succeed")
    else {
        panic!("thread/fork must reply with a value");
    };
    assert_eq!(fork["compacted"], json!(true), "copy for heir must report compacted=true: {fork}");
    let calls_after_copy = lock(&provider.requests).len();
    assert!(calls_after_copy > 4, "compacted copy must run summarization");
    let heir_rows = world.directory.model_context(&heir_id).read().await.expect("heir model context");
    assert_eq!(heir_rows, world.rig.store.model_context(&heir_id));
    let heir_messages: Vec<_> = heir_rows.iter().map(|(_, row)| message_of(row).expect("valid heir row")).collect();
    assert!(heir_messages.iter().any(|m| m.text().contains("OK599")), "heir must receive the concise handoff summary");
    assert_eq!(
        world.directory.model_context(&source_id).read().await.expect("source model context after copy"),
        source_rows_before_copy,
        "copy-only heir compaction must leave source model_context untouched"
    );
    assert!(
        world.rig.store.records(&source_id).iter().all(|(_, r)| !matches!(r, Record::Compacted(_))),
        "copy-only heir compaction must not commit Record::Compacted to source"
    );

    // Supply enough overflowing summary replies for multi-leg folded ACP summarization on an unfixed path plus live
    // Turn 4 so the red run reaches the guard assertion instead of exhausting the script.
    {
        let mut script = lock(&provider.script);
        script.clear();
        script.extend(std::iter::repeat_with(|| acp_text_done(&overflowing_summary)).take(8));
        script.push_back(acp_text_done("turn-4-ok"));
    }
    clock.0.fetch_add(10 * 60_000, Ordering::SeqCst);
    run_settled_turn(&world, &source_id, &source_handle, "op-4", &tight_prompt, 4).await;
    assert_eq!(
        lock(&provider.requests).len(),
        calls_after_copy + 1,
        "a successful compacted copy for an heir must not clear the source's previous failed-room guard"
    );
    let last_req = lock(&provider.requests).last().cloned().expect("turn 4 request");
    assert_ne!(last_req.options.request_kind.as_deref(), Some("compaction"), "the only post-copy call must be live Turn 4");
    assert!(world.rig.store.records(&source_id).iter().all(|(_, r)| !matches!(r, Record::Compacted(_))));
}
