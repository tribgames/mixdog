use super::*;

/// Once turn preparation has seated a picker edit, the provider receives those fields, not the
/// previous send's options or the fallback chain's defaults.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_next_provider_request_uses_the_seated_model_effort_and_speed() {
    let (provider, mut sent) = handing();
    let world = turn_world(provider).await;
    let (id, handle) = started_thread(&world, json!({ "provider": "scripted", "model": "fallback", "fast": false })).await;
    let mut requests = Vec::new();
    for (n, op) in ["first", "second"].into_iter().enumerate() {
        if n == 1 {
            handle
                .request(CoreRequest {
                    method: Method("thread/header/patch"),
                    params: json!({ "threadId": id, "set": {
                        "model": "selected", "effort": "high", "effortAuto": false, "fast": true, "modelParameters": { "serviceTier": "ultrafast" }
                    }}),
                    op: None,
                    ctx: CallContext::internal("test"),
                })
                .await
                .unwrap();
        }
        let before = handle.header_snapshot().get("turnCoverage").cloned();
        handle.request(request("turn/start", json!({ "threadId": id, "opId": op, "input": { "prompt": op } }), op)).await.unwrap();
        requests.push(tokio::time::timeout(Duration::from_secs(30), sent.recv()).await.expect("provider send").unwrap());
        settled_turns(&world, &id, &handle, n + 1, before).await;
    }
    assert_eq!(requests[0].model.as_str(), "fallback");
    assert!(!requests[0].options.fast);
    assert_eq!(requests[1].model.as_str(), "selected");
    assert_eq!(requests[1].options.effort.as_deref(), Some("high"));
    assert!(requests[1].options.fast);
    assert_eq!(requests[1].options.model_parameters, Some(json!({ "serviceTier": "ultrafast" })));
}

#[test]
fn a_fresh_turn_at_saved_effort_supersedes_the_previous_turns_stamp() {
    use mixdog_agent::effort::{EffortMode, EffortRoute, EffortSnapshot, EffortWiring, ProjectingAdapter};

    let saved = EffortSnapshot {
        provider: "openai".into(),
        model: "gpt-6".into(),
        mode: EffortMode::Responses,
        initial_effort: "high".into(),
        effort: "medium".into(),
        judged: false,
    };
    let previous = EffortSnapshot { effort: "high".into(), ..saved.clone() };
    let mut config = RunConfig::new(ThreadId::from("thread"), TurnId::from("turn"), "gpt-6");
    config.options.effort = Some("medium".into());
    config.effort = Some(EffortWiring {
        route: EffortRoute {
            provider: saved.provider.clone(),
            model: saved.model.clone(),
            mode: Some(saved.mode),
            allowed: vec!["medium".into(), "high".into()],
            seed: Some(saved),
            wire: Arc::new(|effort| Some(effort.to_owned())),
        },
        adapter: Arc::new(ProjectingAdapter::new(Arc::new(Scripted {
            id: ProviderId::from("openai"),
            policy: RetryPolicy::codex_default(),
            keepalive: KeepaliveSchedule::SPEC,
            codec: MockCodec,
            script: Mutex::default(),
            requests: Mutex::default(),
            fail_first: Default::default(),
        }))),
    });
    let mut row = json!({"role": "user", "content": "new question"});
    stamp_outgoing_effort(&mut row, &config);
    let mut earlier = AgentMessage::user("earlier question");
    earlier.effort = Some(previous);
    let messages = [earlier, AgentMessage::assistant("answer", Vec::new()), message_of(&row).unwrap()];
    let projection = config.effort.unwrap().route.project(&messages).unwrap();
    assert_eq!(projection.initial_effort, "high");
    assert_eq!(projection.updates.get(&2).map(String::as_str), Some("medium"));
}

#[tokio::test]
async fn the_first_outbound_request_uses_judged_effort_without_changing_the_saved_route() {
    use super::super::super::auto_effort::{ConfigAutoEffort, EffortConfiguration, EffortDiagnostics, JudgeAnswer, TurnAutoEffort, TurnJudge, TurnJudgeInput};
    struct JudgeRoute;
    #[async_trait]
    impl EffortConfiguration for JudgeRoute {
        async fn configured(&self, _: &mixdog_store::schema::record::Header) -> bool {
            true
        }
    }
    #[async_trait]
    impl super::super::super::step_judge::LadderSources for JudgeRoute {
        fn cached_row(&self, _: &str, _: &str) -> Option<serde_json::Map<String, Value>> {
            json!({"reasoningLevels": ["low", "medium", "high"]}).as_object().cloned()
        }
        async fn rejected(&self, _: &str, _: &str) -> Option<mixdog_ai::effort::RejectionEntry> {
            None
        }
        fn custom_config(&self, _: &str) -> Option<(mixdog_ai::providers::custom::Protocol, String)> {
            None
        }
        fn anthropic_levels(&self, _: &str) -> Vec<String> {
            Vec::new()
        }
    }
    #[async_trait]
    impl TurnJudge for JudgeRoute {
        async fn judge(&self, input: TurnJudgeInput) -> JudgeAnswer {
            assert_eq!(input.request, "hard problem");
            JudgeAnswer::Probs { probs: vec![0.0, 0.0, 1.0, 0.0], ms: 0 }
        }
    }
    impl EffortDiagnostics for JudgeRoute {
        fn record(&self, _: serde_json::Map<String, Value>) {}
        fn warn(&self, _: &str) {}
    }
    let root = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let (cfg, _) = mixdog_core_config::config::Config::open(
        root.path().join("config.json"),
        Arc::new(mixdog_core_api::mock::MockStatePublisher::default()),
        mixdog_core_config::config::ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io },
    )
    .await
    .unwrap();
    let auto = Arc::new(TurnAutoEffort::new(
        Arc::new(ConfigAutoEffort::new(cfg, Arc::new(|name| (name == "MIXDOG_AUTO_EFFORT").then(|| "on".to_owned())))),
        Arc::new(JudgeRoute),
        Arc::new(JudgeRoute),
        Arc::new(JudgeRoute),
        Arc::new(JudgeRoute),
        Arc::new(String::new),
    ));
    let provider = Arc::new(Scripted {
        id: ProviderId::from("scripted"),
        policy: RetryPolicy::codex_default(),
        keepalive: KeepaliveSchedule::SPEC,
        codec: MockCodec,
        script: Mutex::new(VecDeque::from([vec![
            StreamEvent::TextDelta("answer".into()),
            StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None },
        ]])),
        requests: Mutex::new(Vec::new()),
        fail_first: std::sync::atomic::AtomicBool::new(false),
    });
    let World { workspace, directory, ledger, .. } = turn_world_at(
        provider.clone(),
        Arc::new(NoMcp),
        Vec::new(),
        false,
        None,
        None,
        Arc::new(MockFileService::default()),
        false,
        Arc::new(Fixed),
        Arc::new(Config),
        false,
        Some(auto),
    )
    .await;
    let reply =
        directory.request(request("thread/start", json!({ "opId": "op-start", "kind": "task", "projectPath": workspace.path() }), "op-start")).await.unwrap();
    let Reply::Subscribe(subscribe) = reply else { panic!("thread/start subscribes") };
    let id = ThreadId::from(subscribe.result["thread"]["id"].as_str().unwrap());
    let handle = directory.handle(&id).unwrap();
    handle
        .request(CoreRequest {
            method: Method("thread/header/patch"),
            params: json!({ "threadId": id, "set": { "provider": "scripted", "model": "m", "effort": "low", "effortAuto": true } }),
            op: None,
            ctx: CallContext::internal("test"),
        })
        .await
        .unwrap();
    handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-1", "input": { "prompt": "hard problem" } }), "op-1")).await.unwrap();
    eventually_on_awaiting(|| "the turn's usage record".to_owned(), &[&ledger.1], || (!lock(&ledger.0).is_empty()).then_some(())).await;
    assert_eq!(lock(&provider.requests)[0].options.effort.as_deref(), Some("high"));
    assert!(lock(&provider.requests)[0].options.effort_auto);
    assert_eq!(handle.live_header().header()["effort"], "low");
}

#[tokio::test]
async fn explicit_auto_effort_false_is_never_changed_by_judge_in_turn_run() {
    use super::super::super::auto_effort::{ConfigAutoEffort, EffortConfiguration, EffortDiagnostics, JudgeAnswer, TurnAutoEffort, TurnJudge, TurnJudgeInput};
    struct AlwaysHigh;
    #[async_trait]
    impl EffortConfiguration for AlwaysHigh {
        async fn configured(&self, _: &mixdog_store::schema::record::Header) -> bool {
            true
        }
    }
    #[async_trait]
    impl super::super::super::step_judge::LadderSources for AlwaysHigh {
        fn cached_row(&self, _: &str, _: &str) -> Option<serde_json::Map<String, Value>> {
            json!({"reasoningLevels": ["low", "medium", "high"]}).as_object().cloned()
        }
        async fn rejected(&self, _: &str, _: &str) -> Option<mixdog_ai::effort::RejectionEntry> {
            None
        }
        fn custom_config(&self, _: &str) -> Option<(mixdog_ai::providers::custom::Protocol, String)> {
            None
        }
        fn anthropic_levels(&self, _: &str) -> Vec<String> {
            Vec::new()
        }
    }
    #[async_trait]
    impl TurnJudge for AlwaysHigh {
        async fn judge(&self, _: TurnJudgeInput) -> JudgeAnswer {
            JudgeAnswer::Probs { probs: vec![0.0, 0.0, 1.0, 0.0], ms: 0 }
        }
    }
    impl EffortDiagnostics for AlwaysHigh {
        fn record(&self, _: serde_json::Map<String, Value>) {}
        fn warn(&self, _: &str) {}
    }
    let root = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let (cfg, _) = mixdog_core_config::config::Config::open(
        root.path().join("config.json"),
        Arc::new(mixdog_core_api::mock::MockStatePublisher::default()),
        mixdog_core_config::config::ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io },
    )
    .await
    .unwrap();
    let auto = Arc::new(TurnAutoEffort::new(
        Arc::new(ConfigAutoEffort::new(cfg, Arc::new(|name| (name == "MIXDOG_AUTO_EFFORT").then(|| "on".to_owned())))),
        Arc::new(AlwaysHigh),
        Arc::new(AlwaysHigh),
        Arc::new(AlwaysHigh),
        Arc::new(AlwaysHigh),
        Arc::new(String::new),
    ));
    let provider = Arc::new(Scripted {
        id: ProviderId::from("scripted"),
        policy: RetryPolicy::codex_default(),
        keepalive: KeepaliveSchedule::SPEC,
        codec: MockCodec,
        script: Mutex::new(VecDeque::from([vec![
            StreamEvent::TextDelta("answer".into()),
            StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None },
        ]])),
        requests: Mutex::new(Vec::new()),
        fail_first: std::sync::atomic::AtomicBool::new(false),
    });
    let World { workspace, directory, ledger, .. } = turn_world_at(
        provider.clone(),
        Arc::new(NoMcp),
        Vec::new(),
        false,
        None,
        None,
        Arc::new(MockFileService::default()),
        false,
        Arc::new(Fixed),
        Arc::new(Config),
        false,
        Some(auto),
    )
    .await;
    let reply =
        directory.request(request("thread/start", json!({ "opId": "op-start", "kind": "task", "projectPath": workspace.path() }), "op-start")).await.unwrap();
    let Reply::Subscribe(subscribe) = reply else { panic!("thread/start subscribes") };
    let id = ThreadId::from(subscribe.result["thread"]["id"].as_str().unwrap());
    let handle = directory.handle(&id).unwrap();
    handle
        .request(CoreRequest {
            method: Method("thread/header/patch"),
            params: json!({ "threadId": id, "set": { "provider": "scripted", "model": "m", "effort": "low", "effortAuto": false } }),
            op: None,
            ctx: CallContext::internal("test"),
        })
        .await
        .unwrap();
    handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-1", "input": { "prompt": "hard problem" } }), "op-1")).await.unwrap();
    eventually_on_awaiting(|| "the turn's usage record".to_owned(), &[&ledger.1], || (!lock(&ledger.0).is_empty()).then_some(())).await;
    assert_eq!(lock(&provider.requests)[0].options.effort.as_deref(), Some("low"));
    assert!(!lock(&provider.requests)[0].options.effort_auto);
}

/// Defect caught: `carry_turn` stamping `meta.effortConfiguration` or carrying turn context/reminders
/// on a turn whose prior context did not change (`!rebound`) used to call `context_rewound` and write
/// a full-context `Record::Compacted` (and bump `callEpoch`) on every run instead of amending the
/// turn's own input row in place.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn carried_input_effort_and_reminders_amend_in_place_without_compacting() {
    use mixdog_agent::effort::{EffortMode, EffortRoute, EffortSnapshot};
    use mixdog_core_session::session::lifecycle_hooks::PromptVerdict;
    use mixdog_store::schema::blob::Slot;
    use mixdog_store::schema::record::{Record, RunPhase};

    let rig = Rig::new();
    let hooks = Arc::new(TurnHooks::default());
    *lock(&hooks.verdict) = PromptVerdict { blocked: false, reason: None, context: vec!["turn-one context".to_owned()] };
    let workspace = tempfile::tempdir().unwrap();
    let provider = Arc::new(Scripted {
        id: ProviderId::from("scripted"),
        policy: RetryPolicy::codex_default(),
        keepalive: KeepaliveSchedule::SPEC,
        codec: MockCodec,
        script: Mutex::new(VecDeque::from([
            vec![
                StreamEvent::TextDelta("first answer".into()),
                StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None },
            ],
            vec![
                StreamEvent::TextDelta("second answer".into()),
                StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None },
            ],
        ])),
        requests: Mutex::new(Vec::new()),
        fail_first: std::sync::atomic::AtomicBool::new(false),
    });
    let seed = EffortSnapshot {
        provider: "anthropic-oauth".into(),
        model: "claude-fable-5-2".into(),
        mode: EffortMode::Anthropic,
        initial_effort: "medium".into(),
        effort: "medium".into(),
        judged: false,
    };
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.lifecycle = hooks.clone();
    let parts = Parts {
        provider: provider.clone(),
        workspace: workspace.path().to_path_buf(),
        more: Vec::new(),
        settle: None,
        effort: Some(Arc::new(EffortParts {
            effort: Some("medium".into()),
            route: EffortRoute {
                provider: seed.provider.clone(),
                model: seed.model.clone(),
                mode: Some(seed.mode),
                allowed: vec!["low".into(), "medium".into(), "high".into()],
                seed: Some(seed.clone()),
                wire: Arc::new(|effort| Some(effort.to_owned())),
            },
            step_auto: None,
            judge: None,
        })),
    };
    deps.runs = Arc::new(RunHostFactory::new(
        mixdog_services::task_reports::runtime_state::RuntimeLiveness::new(),
        mixdog_tools::web::NativeSearchUsageSinks::new(),
        Arc::new(parts),
    ));
    let directory = SessionDirectory::new(Arc::new(deps));
    let reply =
        directory.request(request("thread/start", json!({ "opId": "op-start", "kind": "task", "projectPath": workspace.path() }), "op-start")).await.unwrap();
    let Reply::Subscribe(subscribe) = reply else { panic!("thread/start subscribes") };
    let id = ThreadId::from(subscribe.result["thread"]["id"].as_str().unwrap());
    let handle = directory.handle(&id).unwrap();

    let wait_done = |completed_turns: usize| {
        let store = rig.store.clone();
        let id = id.clone();
        let handle = handle.clone();
        async move {
            eventually_on_awaiting(
                || format!("{completed_turns} completed turns"),
                &[&store.committed, handle.stepped()],
                || {
                    let n = store.records(&id).into_iter().filter(|(_, r)| matches!(r, Record::Run(run) if run.phase == RunPhase::Completed)).count();
                    (n >= completed_turns && !handle.turn_busy()).then_some(())
                },
            )
            .await;
        }
    };

    // Turn 1: carries both turn context (from UserPromptSubmit hook) and outgoing effortConfiguration.
    handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-1", "input": { "prompt": "first question" } }), "op-1")).await.unwrap();
    wait_done(1).await;

    // Turn 2: no turn context, only outgoing effortConfiguration changes on the input row.
    *lock(&hooks.verdict) = PromptVerdict::default();
    handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-2", "input": { "prompt": "second question" } }), "op-2")).await.unwrap();
    wait_done(2).await;

    let records = rig.store.records(&id);
    let compactions: Vec<_> = records.iter().filter(|(_, r)| matches!(r, Record::Compacted(_))).collect();
    assert!(compactions.is_empty(), "normal turns carrying effort/reminders must not write Record::Compacted: {compactions:?}");

    let amended_effort_rows: Vec<&Value> = records
        .iter()
        .filter_map(|(_, r)| match r {
            Record::Amend(amend) => match &amend.body {
                Slot::Inline(body) if body.pointer("/meta/effortConfiguration") == Some(&seed.to_value()) => Some(body),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(amended_effort_rows.len(), 2, "each turn amends its own input row with effortConfiguration");

    assert_eq!(handle.header_snapshot().get("callEpoch"), Some(&json!(0)), "in-place input amends must not bump callEpoch");

    let requests = lock(&provider.requests);
    assert_eq!(requests.len(), 2);
    let turn2_user_texts = user_texts(&requests[1]);
    assert!(
        turn2_user_texts.iter().any(|t| t.contains("turn-one context") && t.contains("first question")),
        "turn 2 context read must see turn 1's amended input body: {turn2_user_texts:?}"
    );
}

pub(super) fn user_texts(request: &ModelRequest) -> Vec<String> {
    request
        .messages
        .iter()
        .filter(|m| m.role == mixdog_core_api::domain::provider::Role::User)
        .map(|m| match &m.content {
            mixdog_core_api::domain::provider::Content::Text(text) => text.to_string(),
            mixdog_core_api::domain::provider::Content::Parts(parts) => parts
                .iter()
                .filter_map(|p| match p {
                    mixdog_core_api::domain::provider::ContentPart::Text(text, _) => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n"),
        })
        .collect()
}

/// Defect caught: if `AmendInput` overwrote `run.last_model.body` with the carried body, a turn that
/// carried hook/turn context and failed before producing any row kept `# Additional context ... # Task`
/// on the stored input row, so a bare desktop Retry (`retryFailedTurn: true` with the typed text)
/// failed to match `trailing_unanswered_prompt_index` and sent the prompt twice.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_turn_with_turn_context_retries_with_typed_prompt_once() {
    use mixdog_agent::effort::{EffortMode, EffortRoute, EffortSnapshot};
    use mixdog_core_session::session::lifecycle_hooks::PromptVerdict;
    use mixdog_store::schema::record::{Record, RunPhase};

    let rig = Rig::new();
    let hooks = Arc::new(TurnHooks::default());
    *lock(&hooks.verdict) = PromptVerdict { blocked: false, reason: None, context: vec!["turn-one context".to_owned()] };
    let workspace = tempfile::tempdir().unwrap();
    let provider = Arc::new(Scripted {
        id: ProviderId::from("scripted"),
        policy: RetryPolicy::codex_default(),
        keepalive: KeepaliveSchedule::SPEC,
        codec: MockCodec,
        script: Mutex::new(VecDeque::from([vec![
            StreamEvent::TextDelta("retry answer".into()),
            StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None },
        ]])),
        requests: Mutex::new(Vec::new()),
        fail_first: std::sync::atomic::AtomicBool::new(true),
    });
    let seed = EffortSnapshot {
        provider: "anthropic-oauth".into(),
        model: "claude-fable-5-2".into(),
        mode: EffortMode::Anthropic,
        initial_effort: "medium".into(),
        effort: "medium".into(),
        judged: false,
    };
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.lifecycle = hooks.clone();
    deps.runs = Arc::new(RunHostFactory::new(
        mixdog_services::task_reports::runtime_state::RuntimeLiveness::new(),
        mixdog_tools::web::NativeSearchUsageSinks::new(),
        Arc::new(Parts {
            provider: provider.clone(),
            workspace: workspace.path().to_path_buf(),
            more: Vec::new(),
            settle: None,
            effort: Some(Arc::new(EffortParts {
                effort: Some("medium".into()),
                route: EffortRoute {
                    provider: seed.provider.clone(),
                    model: seed.model.clone(),
                    mode: Some(seed.mode),
                    allowed: vec!["low".into(), "medium".into(), "high".into()],
                    seed: Some(seed),
                    wire: Arc::new(|effort| Some(effort.to_owned())),
                },
                step_auto: None,
                judge: None,
            })),
        }),
    ));
    let directory = SessionDirectory::new(Arc::new(deps));
    let reply =
        directory.request(request("thread/start", json!({ "opId": "op-start", "kind": "task", "projectPath": workspace.path() }), "op-start")).await.unwrap();
    let Reply::Subscribe(subscribe) = reply else { panic!("thread/start subscribes") };
    let id = ThreadId::from(subscribe.result["thread"]["id"].as_str().unwrap());
    let handle = directory.handle(&id).unwrap();

    let wait_ended = |ended_turns: usize| {
        let store = rig.store.clone();
        let id = id.clone();
        let handle = handle.clone();
        async move {
            eventually_on_awaiting(
                || format!("{ended_turns} terminal turns"),
                &[&store.committed, handle.stepped()],
                || {
                    let n = store
                        .records(&id)
                        .into_iter()
                        .filter(|(_, r)| matches!(r, Record::Run(run) if matches!(run.phase, RunPhase::Completed | RunPhase::Failed)))
                        .count();
                    (n >= ended_turns && !handle.turn_busy()).then_some(())
                },
            )
            .await;
        }
    };

    // Turn 1: carries turn context + effortConfiguration via AmendInput, then fails before producing any row.
    handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-1", "input": { "prompt": "first question" } }), "op-1")).await.unwrap();
    wait_ended(1).await;
    assert!(
        rig.store.records(&id).iter().all(|(_, r)| !matches!(r, Record::Compacted(_))),
        "failed turn carrying context/effort must not write Record::Compacted"
    );

    // Turn 2: desktop Retry sends retryFailedTurn with the typed text; stale failed row must be dropped.
    *lock(&hooks.verdict) = PromptVerdict::default();
    handle
        .request(request(
            "turn/start",
            json!({ "threadId": id, "opId": "op-2", "input": { "prompt": "first question", "options": { "retryFailedTurn": true } } }),
            "op-2",
        ))
        .await
        .unwrap();
    wait_ended(2).await;

    let requests = lock(&provider.requests);
    assert_eq!(requests.len(), 1, "only the retry attempt reached the model");
    let texts = user_texts(&requests[0]);
    assert_eq!(texts.len(), 1, "failed turn's prompt must be rewound so the model gets the prompt once: {texts:?}");
    assert_eq!(texts.iter().filter(|t| t.contains("first question")).count(), 1, "prompt must appear once: {texts:?}");
    assert!(!texts[0].contains("turn-one context"), "failed turn's stale context must not remain: {texts:?}");
}

/// A turn that fails before an answer leaves its picture as attached, with its original: the retry has the copy made for the model
/// it then runs on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_turns_picture_is_sized_again_for_its_retry() {
    use mixdog_core_api::domain::provider::{BinarySource, ContentPart};
    use mixdog_store::schema::record::{Record, RunPhase};

    let rig = Rig::new();
    let workspace = tempfile::tempdir().unwrap();
    let provider = Arc::new(Scripted {
        id: ProviderId::from("scripted"),
        policy: RetryPolicy::codex_default(),
        keepalive: KeepaliveSchedule::SPEC,
        codec: MockCodec,
        script: Mutex::new(VecDeque::from([vec![
            StreamEvent::TextDelta("answer".into()),
            StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None },
        ]])),
        requests: Mutex::new(Vec::new()),
        fail_first: std::sync::atomic::AtomicBool::new(true),
    });
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.transcript = Arc::new(mixdog_core_session::session::transcript::RecordTranscript::new());
    let originals = deps.staged_originals.clone();
    let lane = mixdog_rt::testing::tokens().durability_io;
    let stage = move |lane: &_| originals.stage(lane, b"original");
    let original = mixdog_core_base::support::on_lane_wait(lane, &mixdog_rt::CancellationToken::new(), stage).await.unwrap().expect("staged");
    deps.runs = Arc::new(RunHostFactory::new(
        mixdog_services::task_reports::runtime_state::RuntimeLiveness::new(),
        mixdog_tools::web::NativeSearchUsageSinks::new(),
        Arc::new(Parts { provider: provider.clone(), workspace: workspace.path().to_path_buf(), more: Vec::new(), settle: None, effort: None }),
    ));
    let directory = SessionDirectory::new(Arc::new(deps));
    let reply =
        directory.request(request("thread/start", json!({ "opId": "op-start", "kind": "task", "projectPath": workspace.path() }), "op-start")).await.unwrap();
    let Reply::Subscribe(subscribe) = reply else { panic!("thread/start subscribes") };
    let id = ThreadId::from(subscribe.result["thread"]["id"].as_str().unwrap());
    let handle = directory.handle(&id).unwrap();

    let attached = "a".repeat(64);
    let prompt = json!([{ "type": "text", "text": "look" }, { "type": "image", "attachmentRef": attached, "mimeType": "image/png", "pasteId": 1 }]);
    let options = json!({ "pastedImages": { "1": { "id": 1, "type": "image", "mediaType": "image/png", "attachmentRef": attached, "originalRef": original, "originalMediaType": "image/webp" } } });
    let ended = async |turns: usize| {
        eventually_on_awaiting(
            || format!("turn {turns} ends"),
            &[&rig.store.committed, handle.stepped()],
            || {
                let ended = |record: &Record| matches!(record, Record::Run(run) if matches!(run.phase, RunPhase::Completed | RunPhase::Failed));
                let ends = rig.store.records(&id).iter().filter(|(_, record)| ended(record)).count();
                (ends >= turns && !handle.turn_busy()).then_some(())
            },
        )
        .await;
    };
    let sent_row = async || handle.model_messages(None).await.expect("rows").into_iter().find(|row| row["role"] == "user").expect("the message");
    let start = json!({ "threadId": id, "opId": "op-1", "input": { "prompt": prompt, "options": options } });
    handle.request(request("turn/start", start, "op-1")).await.unwrap();
    ended(1).await;
    let failed = sent_row().await;
    assert_eq!((failed["content"][1].get("modelRef"), &failed["content"][1]["originalRef"]), (None, &json!(original)));

    let key = format!("attempt:{}", failed.pointer("/meta/transcript/completion/attemptId").and_then(Value::as_str).expect("a failed end"));
    let retried = handle.request(request("turn/retryFailed", json!({ "threadId": id, "opId": "op-2", "turnKey": key }), "op-2")).await.unwrap();
    assert!(matches!(retried, Reply::Value(Value::Bool(true))), "the retry starts");
    ended(2).await;
    let record = sent_row().await["meta"]["transcript"]["attachments"][0].clone();
    assert_eq!((&record["modelRef"], &record["original"]), (&json!("f".repeat(64)), &json!({ "attachmentRef": original, "mimeType": "image/webp" })));
    let requests = lock(&provider.requests);
    let refs: Vec<&str> = requests[0]
        .messages
        .iter()
        .filter_map(|message| if let Content::Parts(parts) = &message.content { Some(parts) } else { None })
        .flatten()
        .filter_map(|part| if let ContentPart::File { source: BinarySource::AttachmentRef(reference), .. } = part { Some(reference.as_str()) } else { None })
        .collect();
    assert_eq!(refs, ["f".repeat(64)]);
}

/// Defect caught: if `AmendInput` overwrote `run.last_model.body`, a failed turn kept its unacknowledged
/// pending reminders on the failed row, so a subsequent different prompt carried those pending reminders
/// a second time in the model context.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_turn_followed_by_different_prompt_carries_pending_reminders_once() {
    use mixdog_agent::effort::{EffortMode, EffortRoute, EffortSnapshot};
    use mixdog_store::schema::record::{Record, RunPhase};

    let rig = Rig::new();
    let workspace = tempfile::tempdir().unwrap();
    let provider = Arc::new(Scripted {
        id: ProviderId::from("scripted"),
        policy: RetryPolicy::codex_default(),
        keepalive: KeepaliveSchedule::SPEC,
        codec: MockCodec,
        script: Mutex::new(VecDeque::from([vec![
            StreamEvent::TextDelta("second answer".into()),
            StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None },
        ]])),
        requests: Mutex::new(Vec::new()),
        fail_first: std::sync::atomic::AtomicBool::new(true),
    });
    let seed = EffortSnapshot {
        provider: "anthropic-oauth".into(),
        model: "claude-fable-5-2".into(),
        mode: EffortMode::Anthropic,
        initial_effort: "medium".into(),
        effort: "medium".into(),
        judged: false,
    };
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.runs = Arc::new(RunHostFactory::new(
        mixdog_services::task_reports::runtime_state::RuntimeLiveness::new(),
        mixdog_tools::web::NativeSearchUsageSinks::new(),
        Arc::new(Parts {
            provider: provider.clone(),
            workspace: workspace.path().to_path_buf(),
            more: Vec::new(),
            settle: None,
            effort: Some(Arc::new(EffortParts {
                effort: Some("medium".into()),
                route: EffortRoute {
                    provider: seed.provider.clone(),
                    model: seed.model.clone(),
                    mode: Some(seed.mode),
                    allowed: vec!["low".into(), "medium".into(), "high".into()],
                    seed: Some(seed),
                    wire: Arc::new(|effort| Some(effort.to_owned())),
                },
                step_auto: None,
                judge: None,
            })),
        }),
    ));
    let directory = SessionDirectory::new(Arc::new(deps));
    let reply =
        directory.request(request("thread/start", json!({ "opId": "op-start", "kind": "task", "projectPath": workspace.path() }), "op-start")).await.unwrap();
    let Reply::Subscribe(subscribe) = reply else { panic!("thread/start subscribes") };
    let id = ThreadId::from(subscribe.result["thread"]["id"].as_str().unwrap());
    let handle = directory.handle(&id).unwrap();

    handle
        .request(CoreRequest {
            method: Method("thread/header/patch"),
            params: json!({
                "threadId": id,
                "set": {
                    "pendingSetupNotice": {
                        "revision": 1,
                        "content": "<system-reminder>\nWorktree setup pending\n</system-reminder>"
                    }
                }
            }),
            op: None,
            ctx: CallContext::internal("test"),
        })
        .await
        .unwrap();

    let wait_ended = |ended_turns: usize| {
        let store = rig.store.clone();
        let id = id.clone();
        let handle = handle.clone();
        async move {
            eventually_on_awaiting(
                || format!("{ended_turns} terminal turns"),
                &[&store.committed, handle.stepped()],
                || {
                    let n = store
                        .records(&id)
                        .into_iter()
                        .filter(|(_, r)| matches!(r, Record::Run(run) if matches!(run.phase, RunPhase::Completed | RunPhase::Failed)))
                        .count();
                    (n >= ended_turns && !handle.turn_busy()).then_some(())
                },
            )
            .await;
        }
    };

    // Turn 1: carries the pending setup reminder via AmendInput, then fails before producing any row.
    handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-1", "input": { "prompt": "first question" } }), "op-1")).await.unwrap();
    wait_ended(1).await;

    // Turn 2: a different prompt carries the still-pending reminder; Turn 1's failed row must not also keep it.
    handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-2", "input": { "prompt": "different question" } }), "op-2")).await.unwrap();
    wait_ended(2).await;

    let requests = lock(&provider.requests);
    assert_eq!(requests.len(), 1);
    let texts = user_texts(&requests[0]);
    assert_eq!(texts.len(), 2, "failed turn prompt and new prompt are both in context: {texts:?}");
    assert!(!texts[0].contains("Worktree setup pending"), "failed turn row must not keep unacknowledged reminders: {texts:?}");
    assert!(texts[1].contains("Worktree setup pending"), "new prompt must carry the pending reminder: {texts:?}");
    let total_mentions: usize = texts.iter().map(|t| t.matches("Worktree setup pending").count()).sum();
    assert_eq!(total_mentions, 1, "pending reminder must appear once in context: {texts:?}");
    assert!(
        rig.store.records(&id).iter().all(|(_, r)| !matches!(r, Record::Compacted(_))),
        "neither the failed turn nor the subsequent turn should write Record::Compacted"
    );
}
