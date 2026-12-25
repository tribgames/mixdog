//! Antigravity CLI (#599) fresh-replay byte fit.

use super::*;

#[tokio::test]
async fn acp_antigravity_fresh_compaction_fits_multibyte_replay_and_preserves_mandatory_content() {
    use mixdog_agent::compact::messages::context_ack_message;
    use mixdog_agent::compact::skills::{CurrentSkill, CurrentSkillResult, CurrentSkills};
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_ai::providers::antigravity_cli::host::PROMPT_TEXT_LIMIT;

    struct KoreanSkill(String);
    #[async_trait]
    impl CurrentSkills for KoreanSkill {
        async fn resolve(&self, name: &str, _: bool) -> Result<Option<CurrentSkill>, String> {
            Ok((name == "korean-ops").then(|| CurrentSkill {
                body: self.0.clone(),
                tools: Vec::new(),
                result: Some(CurrentSkillResult { summary: "Loaded skill: korean-ops".to_owned(), native: None }),
            }))
        }
    }

    const NEON_WINDOW: u64 = 1_048_576;
    const NEON_TARGET: u64 = 157_286;

    let protected_policy = format!("<system-reminder>\nProtected policy: preserve verbatim.\n{}\n</system-reminder>", "보호규칙".repeat(1_000));
    let pending_notif = format!(
        "<task-notification>\n<task-id>job-599</task-id>\n<status>completed</status>\n<summary>배치 검증 완료</summary>\n<result>\n필수 알림 본문 {}\n</result>\n</task-notification>",
        "알림상세".repeat(1_000)
    );
    let latest_user = format!("최신 한국어 요청: 필수 본문을 보존하고 압축 후에도 150KB 이하로 맞춰 주세요.\n{}", "요청상세".repeat(1_800));
    let skill_body = format!("<skill>\n<name>korean-ops</name>\n{}\n</skill>", "스킬규칙".repeat(2_000));

    let mut messages = vec![
        system("Session rules."),
        AgentMessage::user(protected_policy.clone()),
        context_ack_message(),
        AgentMessage::user(format!("이전 작업 요청: {}", "이전맥락 ".repeat(200))),
        AgentMessage::assistant(format!("이전 작업 응답: {}", "이전결과 ".repeat(200)), Vec::new()),
        AgentMessage::user(latest_user.clone()),
        AgentMessage::sourced(Source::TaskNotification, pending_notif.clone()),
        AgentMessage::sourced(Source::Skill, skill_body.clone()),
    ];
    for i in 1..=10 {
        messages.extend(group(&format!("c{i}"), &format!("기록-{i}: {}{}", "é".repeat(5_500), "한글".repeat(400))));
    }
    let total_chars: usize = messages.iter().map(|m| m.text().chars().count()).sum();
    assert!(total_chars < PROMPT_TEXT_LIMIT, "fixture must stay below 150k Unicode chars while exceeding 150k UTF-8 bytes ({total_chars})");

    let summary_body =
        valid_summary("acp-multibyte").replace("## Critical Context\n- (none)", &format!("## Critical Context\n- 요약기록 {}", "가".repeat(7_500)));

    for active_turn in [true, false] {
        let archive = Arc::new(RecordingArchive::new());
        let sender = Arc::new(Scripted::answering(vec![summary_body.clone()]));
        let resolver = Arc::new(MapResolver(vec![RouteSpec {
            step: RouteStep::Maintainer,
            provider: "openai",
            model: "gpt-5-mini",
            context_window: 200_000,
            calibration: 1.0,
            sender: sender.clone(),
        }]));
        let compactor = acp_planned_compactor(
            mixdog_ai::providers::antigravity_cli::PROVIDER_ID,
            NEON_WINDOW,
            1,
            resolver,
            archive.clone(),
            Some(Arc::new(KoreanSkill(skill_body.clone()))),
        );
        let req = CompactRequest {
            messages: &messages,
            budget_tokens: NEON_TARGET,
            trigger: if active_turn { CompactTrigger::Reactive } else { CompactTrigger::Auto },
            require_reduction: false,
            reference_latest_attachments: active_turn,
            active_turn,
            latest_user_prefix: "",
            tail_reminder: None,
            spent: None,
        };

        let output = compactor.compact(req).await.expect("reducible ACP multibyte transcript must compact to fit");
        assert!(!output.skipped, "active_turn={active_turn}: compaction must not skip");
        assert_eq!(sender.prompts().len(), 1, "active_turn={active_turn}: OpenAI maintainer summary should run once");

        let replay_bytes = acp_fresh_replay_bytes(&output.messages);
        assert!(
            replay_bytes <= PROMPT_TEXT_LIMIT,
            "active_turn={active_turn}: compacted ACP fresh replay must fit {PROMPT_TEXT_LIMIT} UTF-8 bytes, got {replay_bytes}"
        );

        assert_eq!(output.messages[0].role(), Role::System);
        assert_eq!(output.messages[0].text(), "Session rules.");
        assert!(output.messages.iter().any(|m| m.text() == protected_policy), "active_turn={active_turn}: protected prefix must stay verbatim");
        assert!(output.messages.iter().any(|m| m.text() == latest_user), "active_turn={active_turn}: latest user request must stay verbatim");
        assert!(
            output.messages.iter().any(|m| m.source == Some(Source::TaskNotification) && m.text() == pending_notif),
            "active_turn={active_turn}: pending task notification must stay verbatim"
        );
        assert!(output.messages.iter().any(|m| m.source == Some(Source::CompactSummary)), "active_turn={active_turn}: summary must be present");
        assert!(
            output.messages.iter().any(|m| m.source == Some(Source::CompactExecutionRecovery)),
            "active_turn={active_turn}: omitted tool groups must carry an execution recovery reference"
        );
        let written = archive.written();
        assert!(!written.is_empty(), "active_turn={active_turn}: omitted execution must be archived, not silently deleted");
        for i in 1..=10 {
            let call_id = format!("c{i}");
            let marker = format!("기록-{i}:");
            let kept = output.messages.iter().any(|m| m.tool_call_id() == Some(call_id.as_str()) && m.text().contains(&marker));
            let archived = written.iter().any(|blob| blob.contains(&marker));
            assert!(kept || archived, "active_turn={active_turn}: tool group c{i} must be either kept or archived");
        }
    }
}

#[tokio::test]
async fn acp_antigravity_irreducible_mandatory_content_fails_before_summary_without_dropping_it() {
    use mixdog_agent::compact::messages::context_ack_message;
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_ai::providers::antigravity_cli::host::PROMPT_TEXT_LIMIT;

    const NEON_WINDOW: u64 = 1_048_576;
    const NEON_TARGET: u64 = 157_286;

    // Sub-case A: a single multibyte latest user request under 150k chars and 1M tokens but over 150k UTF-8 bytes.
    let huge_latest = format!("최신 한국어 요청: {}", "한".repeat(52_000));
    assert!(huge_latest.chars().count() < PROMPT_TEXT_LIMIT);
    assert!(huge_latest.len() > PROMPT_TEXT_LIMIT);
    let single_oversized = vec![
        system("Session rules."),
        AgentMessage::user(format!("이전 대화: {}", "기록 ".repeat(300))),
        AgentMessage::assistant(format!("이전 응답: {}", "완료 ".repeat(300)), Vec::new()),
        AgentMessage::user(huge_latest),
    ];

    for active_turn in [true, false] {
        let sender = Arc::new(Scripted::answering(vec![valid_summary("must-not-run")]));
        let resolver = Arc::new(MapResolver(vec![RouteSpec {
            step: RouteStep::Maintainer,
            provider: "openai",
            model: "gpt-5-mini",
            context_window: 200_000,
            calibration: 1.0,
            sender: sender.clone(),
        }]));
        let compactor =
            acp_planned_compactor(mixdog_ai::providers::antigravity_cli::PROVIDER_ID, NEON_WINDOW, 1, resolver, Arc::new(RecordingArchive::new()), None);
        let req = CompactRequest {
            messages: &single_oversized,
            budget_tokens: NEON_TARGET,
            trigger: if active_turn { CompactTrigger::Reactive } else { CompactTrigger::Auto },
            require_reduction: false,
            reference_latest_attachments: active_turn,
            active_turn,
            latest_user_prefix: "",
            tail_reminder: None,
            spent: None,
        };
        assert!(!compactor.reduces(&req).await, "active_turn={active_turn}: irreducible ACP replay must not report reduces=true");
        assert!(compactor.compact(req).await.is_err(), "active_turn={active_turn}: irreducible multibyte latest turn must fail");
        assert!(sender.prompts().is_empty(), "active_turn={active_turn}: irreducible ACP replay must fail before calling summary route");
    }

    // Sub-case B: each mandatory message fits individually, but protected prefix + pending notification + latest user exceed 150k UTF-8 bytes together.
    let protected_policy = format!("<system-reminder>\n{}\n</system-reminder>", "규".repeat(18_000));
    let pending_notif = format!(
        "<task-notification>\n<task-id>job-mandatory</task-id>\n<status>completed</status>\n<summary>완료</summary>\n<result>\n{}\n</result>\n</task-notification>",
        "알".repeat(18_000)
    );
    let latest_user = format!("요청: {}", "요".repeat(18_000));
    assert!(protected_policy.len() < PROMPT_TEXT_LIMIT && pending_notif.len() < PROMPT_TEXT_LIMIT && latest_user.len() < PROMPT_TEXT_LIMIT);
    let combined_mandatory = vec![
        system("Session rules."),
        AgentMessage::user(protected_policy),
        context_ack_message(),
        AgentMessage::user("이전 질문"),
        AgentMessage::assistant("이전 답변", Vec::new()),
        AgentMessage::user(latest_user),
        AgentMessage::sourced(Source::TaskNotification, pending_notif),
    ];

    let sender = Arc::new(Scripted::answering(vec![valid_summary("must-not-run")]));
    let resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Maintainer,
        provider: "openai",
        model: "gpt-5-mini",
        context_window: 200_000,
        calibration: 1.0,
        sender: sender.clone(),
    }]));
    let compactor =
        acp_planned_compactor(mixdog_ai::providers::antigravity_cli::PROVIDER_ID, NEON_WINDOW, 1, resolver, Arc::new(RecordingArchive::new()), None);
    let req = CompactRequest {
        messages: &combined_mandatory,
        budget_tokens: NEON_TARGET,
        trigger: CompactTrigger::Reactive,
        require_reduction: false,
        reference_latest_attachments: true,
        active_turn: true,
        latest_user_prefix: "",
        tail_reminder: None,
        spent: None,
    };
    assert!(
        compactor.compact(req).await.is_err(),
        "combined mandatory content exceeding 150KB must refuse rather than silently dropping protected prefix or pending notification"
    );
    assert!(sender.prompts().is_empty(), "combined irreducible mandatory content must fail before calling summary route");
}

#[tokio::test]
async fn acp_antigravity_resized_compactor_follows_seated_provider_for_replay_byte_limit() {
    use mixdog_agent::boundary::CompactSettings;
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::env::SeatedRoute;

    let huge_korean_latest = format!("최신 한국어 요청: {}", "한".repeat(52_000));
    let messages = vec![
        system("Session rules."),
        AgentMessage::user("이전 작업"),
        AgentMessage::assistant("이전 결과", Vec::new()),
        AgentMessage::user(huge_korean_latest.clone()),
    ];

    // Direction A: switching from openai to acp-antigravity must activate the 150KB ACP replay byte limit.
    let to_acp_sender = Arc::new(Scripted::answering(vec![valid_summary("must-not-run")]));
    let to_acp_resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Maintainer,
        provider: "openai",
        model: "gpt-5-mini",
        context_window: 200_000,
        calibration: 1.0,
        sender: to_acp_sender.clone(),
    }]));
    let openai_compactor = acp_planned_compactor("openai", 1_048_576, 1, to_acp_resolver, Arc::new(RecordingArchive::new()), None);
    let acp_seated = SeatedRoute {
        header: json!({ "provider": mixdog_ai::providers::antigravity_cli::PROVIDER_ID, "model": "gemini-4-neon" }).as_object().unwrap().clone(),
        settings: CompactSettings { auto: true, context_window: Some(1_048_576), token_calibration: 1.0, ..CompactSettings::default() },
    };
    let resized_to_acp = openai_compactor.resized(&acp_seated).expect("resized compactor for acp-antigravity");
    let acp_req = CompactRequest {
        messages: &messages,
        budget_tokens: 157_286,
        trigger: CompactTrigger::Reactive,
        require_reduction: false,
        reference_latest_attachments: true,
        active_turn: true,
        latest_user_prefix: "",
        tail_reminder: None,
        spent: None,
    };
    assert!(resized_to_acp.compact(acp_req).await.is_err(), "resized acp-antigravity compactor must reject irreducible >150KB fresh replay");
    assert!(to_acp_sender.prompts().is_empty(), "resized acp-antigravity compactor must fail before calling summary route");

    // Direction B: switching from acp-antigravity to anthropic must drop the ACP 150KB byte limit.
    let to_anthropic_sender = Arc::new(Scripted::answering(vec![valid_summary("anthropic-ok")]));
    let to_anthropic_resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Maintainer,
        provider: "openai",
        model: "gpt-5-mini",
        context_window: 200_000,
        calibration: 1.0,
        sender: to_anthropic_sender.clone(),
    }]));
    let acp_compactor =
        acp_planned_compactor(mixdog_ai::providers::antigravity_cli::PROVIDER_ID, 1_048_576, 1, to_anthropic_resolver, Arc::new(RecordingArchive::new()), None);
    let anthropic_seated = SeatedRoute {
        header: json!({ "provider": "anthropic", "model": "claude-opus-4-6" }).as_object().unwrap().clone(),
        settings: CompactSettings { auto: true, context_window: Some(1_000_000), token_calibration: 1.0, ..CompactSettings::default() },
    };
    let resized_to_anthropic = acp_compactor.resized(&anthropic_seated).expect("resized compactor for anthropic");
    let anthropic_req = CompactRequest {
        messages: &messages,
        budget_tokens: 150_000,
        trigger: CompactTrigger::Reactive,
        require_reduction: false,
        reference_latest_attachments: false,
        active_turn: true,
        latest_user_prefix: "",
        tail_reminder: None,
        spent: None,
    };
    let output = resized_to_anthropic.compact(anthropic_req).await.expect("resized non-ACP compactor must not enforce Antigravity's 150KB limit");
    assert!(output.messages.iter().any(|m| m.text() == huge_korean_latest), "non-ACP target must preserve the 156KB latest user turn");
}

#[tokio::test]
async fn acp_antigravity_under_threshold_preview_requires_minimum_valid_summary_headings() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_schema::{minimal_schema_summary, minimum_valid_schema_summary, summary_is_schema_valid};
    use mixdog_ai::providers::antigravity_cli::host::PROMPT_TEXT_LIMIT;

    const NEON_WINDOW: u64 = 1_048_576;
    const NEON_TARGET: u64 = 157_286;

    let min_headings = minimum_valid_schema_summary();
    assert!(summary_is_schema_valid(&min_headings));
    let concise_valid = "## Goal\n- a\n## Constraints\n- b\n## User Messages\n- c\n## Progress\n- d\n## Key Decisions\n- e\n## Next Steps\n- f\n## Critical Context\n- g\n## Relevant Files\n- h";
    assert!(summary_is_schema_valid(concise_valid));
    assert!(concise_valid.len() > min_headings.len() && concise_valid.len() < minimal_schema_summary().len());

    let older_user = format!("이전 대화: {}", "기록".repeat(2_000));
    let older_assistant = format!("이전 응답: {}", "완료".repeat(2_000));
    let build_messages = |latest: String| {
        vec![
            system("Session rules."),
            AgentMessage::user(older_user.clone()),
            AgentMessage::assistant(older_assistant.clone(), Vec::new()),
            AgentMessage::user(latest),
        ]
    };

    let base_latest = "요청: ".to_owned();
    let probe_msgs = build_messages(base_latest.clone());
    let owner = mixdog_protocol::ProviderId::from(mixdog_ai::providers::antigravity_cli::PROVIDER_ID);
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let probe_archive = RecordingArchive::new();
    let probe_ctx = FreshContext {
        tail: TailContext { meter: &meter, rows: &Rows, archive: &probe_archive, redactor: &NoRedaction, preview: false },
        attachments: &NoAttachments,
    };
    let header_only = fresh_context_compact_messages(
        &probe_ctx,
        &probe_msgs,
        NEON_TARGET,
        &FreshOptions {
            force: true,
            preview: true,
            preview_summary: true,
            active_turn: false,
            context_window: NEON_WINDOW,
            max_budget_tokens: NEON_WINDOW,
            ..FreshOptions::default()
        },
    )
    .await
    .expect("header-only probe fits");
    let base_header_bytes = acp_fresh_replay_bytes(&header_only.messages);
    let messages_with_headroom = |headroom: usize| {
        let pad = PROMPT_TEXT_LIMIT - headroom - base_header_bytes;
        build_messages(format!("{base_latest}{}", "x".repeat(pad)))
    };
    fn make_req(messages: &[AgentMessage]) -> CompactRequest<'_> {
        CompactRequest { budget_tokens: NEON_TARGET, trigger: CompactTrigger::Reactive, ..request(messages, true) }
    }

    // 1. Header-only fits with 80 bytes left (< 122 bytes for `\n\n` + required headings):
    // under default threshold (no forced threshold), PlannedHandoff must refuse before calling summary.
    let tight_msgs = messages_with_headroom(80);
    assert!(acp_fresh_replay_bytes(&tight_msgs) > PROMPT_TEXT_LIMIT);
    let tight_sender = Arc::new(Scripted::answering(vec![concise_valid.to_owned()]));
    let tight_resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Maintainer,
        provider: "openai",
        model: "gpt-5-mini",
        context_window: 200_000,
        calibration: 1.0,
        sender: tight_sender.clone(),
    }]));
    let tight_compactor =
        acp_planned_compactor(mixdog_ai::providers::antigravity_cli::PROVIDER_ID, NEON_WINDOW, 0, tight_resolver, Arc::new(RecordingArchive::new()), None);
    assert!(
        !tight_compactor.summary.as_ref().unwrap().triggered(tight_compactor.estimate_tokens(&tight_msgs[1..3])),
        "fixture must stay under default threshold"
    );
    assert!(!tight_compactor.reduces(&make_req(&tight_msgs)).await, "cannot promote when minimum valid headings overflow");
    assert!(tight_compactor.compact(make_req(&tight_msgs)).await.is_err(), "must fail cleanly when minimum valid headings cannot fit");
    assert!(tight_sender.prompts().is_empty(), "must not spend a futile summary call");

    // 2. Actual fitting case: 180 bytes left (< minimal_schema_summary's 277 bytes, >= concise_valid's 154 bytes)
    // still promotes under the default threshold and succeeds verbatim.
    let fitting_msgs = messages_with_headroom(180);
    let fit_sender = Arc::new(Scripted::answering(vec![concise_valid.to_owned()]));
    let fit_resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Maintainer,
        provider: "openai",
        model: "gpt-5-mini",
        context_window: 200_000,
        calibration: 1.0,
        sender: fit_sender.clone(),
    }]));
    let fit_compactor =
        acp_planned_compactor(mixdog_ai::providers::antigravity_cli::PROVIDER_ID, NEON_WINDOW, 0, fit_resolver, Arc::new(RecordingArchive::new()), None);
    assert!(
        !fit_compactor.summary.as_ref().unwrap().triggered(fit_compactor.estimate_tokens(&fitting_msgs[1..3])),
        "fitting fixture must stay under default threshold"
    );
    assert!(fit_compactor.reduces(&make_req(&fitting_msgs)).await, "actual fitting under-threshold ACP case must report reduces=true");
    let fit_out = fit_compactor.compact(make_req(&fitting_msgs)).await.expect("concise valid summary must fit");
    assert!(!fit_out.skipped);
    assert_eq!(fit_sender.prompts().len(), 1);
    assert!(acp_fresh_replay_bytes(&fit_out.messages) <= PROMPT_TEXT_LIMIT);
    assert!(fit_out.messages.iter().any(|m| m.source == Some(Source::CompactSummary) && m.text().contains(concise_valid)));

    // 3. Custom HandoffSource without a schema floor still fits in the 80-byte headroom.
    struct TinyCustomHandoff(AtomicUsize);
    #[async_trait]
    impl HandoffSource for TinyCustomHandoff {
        fn triggered(&self, _: u64) -> bool {
            false
        }
        async fn handoff(&self, _: &[AgentMessage], _: u64, _: Option<&mixdog_agent::env::SummarySpendLog>) -> Result<Handoff, CompactError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(Handoff { text: "ok".into(), usage: None, input_excludes_cache: false, summary_ms: 1.0, route: None })
        }
    }
    let custom_source = Arc::new(TinyCustomHandoff(AtomicUsize::new(0)));
    let custom_compactor = FreshCompactor {
        parts: tight_compactor.parts.clone(),
        triggers: None,
        summary: Some(Arc::clone(&custom_source) as Arc<dyn HandoffSource>),
        config: tight_compactor.config.clone(),
    };
    assert!(custom_compactor.reduces(&make_req(&tight_msgs)).await, "custom source without schema floor must still be allowed");
    let custom_out = custom_compactor.compact(make_req(&tight_msgs)).await.expect("custom source returning 'ok' must fit in 80-byte headroom");
    assert!(!custom_out.skipped);
    assert_eq!(custom_source.0.load(Ordering::SeqCst), 1);
    assert!(acp_fresh_replay_bytes(&custom_out.messages) <= PROMPT_TEXT_LIMIT);
    assert!(custom_out.messages.iter().any(|m| m.source == Some(Source::CompactSummary) && m.text().ends_with("\n\nok")));
}

#[tokio::test]
async fn acp_antigravity_retry_room_sizing_handles_tiny_tools_and_ignores_non_overflow_failures() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_ai::providers::antigravity_cli::PROVIDER_ID as ACP_ANTIGRAVITY;
    use mixdog_ai::providers::antigravity_cli::host::PROMPT_TEXT_LIMIT;

    const NEON_WINDOW: u64 = 1_048_576;
    const NEON_TARGET: u64 = 157_286;

    struct RoomFloor {
        inner: Arc<dyn HandoffSource>,
        failed_room: Arc<Mutex<Option<usize>>>,
    }
    #[async_trait]
    impl HandoffSource for RoomFloor {
        fn minimum_handoff_text(&self) -> Option<String> {
            self.inner.minimum_handoff_text()
        }
        fn acp_handoff_room_floor(&self) -> Option<usize> {
            self.failed_room.lock().unwrap().map(|room| room.saturating_add(1))
        }
        fn record_acp_handoff_overflow(&self, available_room_bytes: usize) {
            let mut slot = self.failed_room.lock().unwrap();
            *slot = Some(slot.map_or(available_room_bytes, |cur| cur.max(available_room_bytes)));
        }
        fn clear_acp_handoff_overflow(&self) {
            *self.failed_room.lock().unwrap() = None;
        }
        fn triggered(&self, dropped_tokens: u64) -> bool {
            self.inner.triggered(dropped_tokens)
        }
        async fn handoff(
            &self,
            messages: &[AgentMessage],
            budget_tokens: u64,
            spent: Option<&mixdog_agent::env::SummarySpendLog>,
        ) -> Result<Handoff, CompactError> {
            self.inner.handoff(messages, budget_tokens, spent).await
        }
    }

    fn recovery(messages: &[AgentMessage]) -> CompactRequest<'_> {
        CompactRequest {
            budget_tokens: NEON_TARGET,
            trigger: CompactTrigger::Reactive,
            active_turn: true,
            reference_latest_attachments: true,
            ..request(messages, false)
        }
    }

    fn ok_summary(text: String) -> Result<SummaryResponse, SummaryFailure> {
        Ok(SummaryResponse { text, tool_call: false, stop: Some(StopReason::EndTurn), usage: None, input_excludes_cache: false, model: None })
    }

    async fn probe_header_bytes(probe_ctx: &FreshContext<'_>, probe_msgs: &[AgentMessage]) -> usize {
        let out = fresh_context_compact_messages(
            probe_ctx,
            probe_msgs,
            NEON_TARGET,
            &FreshOptions {
                force: true,
                preview: true,
                preview_summary: true,
                active_turn: true,
                context_window: NEON_WINDOW,
                max_budget_tokens: NEON_WINDOW,
                ..FreshOptions::default()
            },
        )
        .await
        .expect("header-only probe fits");
        acp_fresh_replay_bytes(&out.messages)
    }

    let concise_valid = "## Goal\n- a\n## Constraints\n- b\n## User Messages\n- c\n## Progress\n- d\n## Key Decisions\n- e\n## Next Steps\n- f\n## Critical Context\n- g\n## Relevant Files\n- h";
    let overflowing_valid = valid_summary("overflow");
    assert!(summary_is_schema_valid(concise_valid) && summary_is_schema_valid(&overflowing_valid));
    assert!(2 + concise_valid.len() <= 180 && 2 + overflowing_valid.len() > 200);

    let older_user = format!("이전 대화: {}", "기록".repeat(2_000));
    let older_assistant = format!("이전 응답: {}", "완료".repeat(2_000));
    let base_latest = "요청: ".to_owned();
    let active_tiny_tool = |latest: String| {
        vec![
            system("Session rules."),
            AgentMessage::user(older_user.clone()),
            AgentMessage::assistant(older_assistant.clone(), Vec::new()),
            AgentMessage::user(latest),
            AgentMessage::assistant("", vec![ToolCall { id: "c1".into(), name: "ok".into(), arguments: json!({}), native_type: None }]),
            AgentMessage::tool_text("c1", "ok", ToolKind::Normal),
        ]
    };
    let earlier_tiny_tool = |latest: String| {
        vec![
            system("Session rules."),
            AgentMessage::user(older_user.clone()),
            AgentMessage::assistant(older_assistant.clone(), Vec::new()),
            AgentMessage::user("ping"),
            AgentMessage::assistant("", vec![ToolCall { id: "c0".into(), name: "ok".into(), arguments: json!({}), native_type: None }]),
            AgentMessage::tool_text("c0", "ok", ToolKind::Normal),
            AgentMessage::user(latest),
        ]
    };

    let owner = mixdog_protocol::ProviderId::from(ACP_ANTIGRAVITY);
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let probe_archive = RecordingArchive::new();
    let probe_ctx = FreshContext {
        tail: TailContext { meter: &meter, rows: &Rows, archive: &probe_archive, redactor: &NoRedaction, preview: false },
        attachments: &NoAttachments,
    };

    let active_base = probe_header_bytes(&probe_ctx, &active_tiny_tool(base_latest.clone())).await;
    let active_tight = active_tiny_tool(format!("{base_latest}{}", "x".repeat(PROMPT_TEXT_LIMIT - 180 - active_base)));
    let active_improved = active_tiny_tool(format!("{base_latest}{}", "x".repeat(PROMPT_TEXT_LIMIT - 200 - active_base)));

    let earlier_base = probe_header_bytes(&probe_ctx, &earlier_tiny_tool(base_latest.clone())).await;
    let earlier_tight = earlier_tiny_tool(format!("{base_latest}{}", "x".repeat(PROMPT_TEXT_LIMIT - 180 - earlier_base)));

    let sender = Arc::new(OutcomeSender::with_outcomes(vec![
        Err(SummaryFailure::Failed("transient summary failure".into())),
        ok_summary(overflowing_valid.clone()),
        ok_summary(concise_valid.to_owned()),
        ok_summary(overflowing_valid),
    ]));
    let resolver: Arc<dyn summary_run::RouteResolver> = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Maintainer,
        provider: "openai",
        model: "gpt-5-mini",
        context_window: 200_000,
        calibration: 1.0,
        sender: sender.clone(),
    }]));
    let failed_room = Arc::new(Mutex::new(None));
    let build_compactor = || {
        let mut compactor = acp_planned_compactor(ACP_ANTIGRAVITY, NEON_WINDOW, 0, resolver.clone(), Arc::new(RecordingArchive::new()), None);
        let inner = compactor.summary.take().expect("planned handoff");
        compactor.summary = Some(Arc::new(RoomFloor { inner, failed_room: failed_room.clone() }));
        compactor
    };

    // 1. Summary-route error before completion must not arm the room floor.
    let c0 = build_compactor();
    assert!(!c0.summary.as_ref().unwrap().triggered(c0.estimate_tokens(&active_tight[1..3])), "fixture stays under default 20k threshold");
    let proactive = CompactRequest { trigger: CompactTrigger::Auto, require_reduction: true, reference_latest_attachments: false, ..recovery(&active_tight) };
    assert!(!c0.reduces(&proactive).await, "wait for a wire refusal before promoting a speculative replay");
    assert!(c0.compact(recovery(&active_tight)).await.is_err());
    assert_eq!(sender.sent.lock().unwrap().len(), 1);
    assert_eq!(*failed_room.lock().unwrap(), None);

    // 2. Active-turn tiny tool: completed-handoff overflow records unarchived 180B room (not a larger recovery reminder),
    // so retrying identical history never pays again.
    let c1 = build_compactor();
    assert!(c1.reduces(&recovery(&active_tight)).await);
    assert!(c1.compact(recovery(&active_tight)).await.is_err());
    assert_eq!(sender.sent.lock().unwrap().len(), 2);
    assert_eq!(*failed_room.lock().unwrap(), Some(180));

    let c2 = build_compactor();
    assert!(!c2.reduces(&recovery(&active_tight)).await);
    assert!(c2.compact(recovery(&active_tight)).await.is_err());
    assert_eq!(sender.sent.lock().unwrap().len(), 2, "identical active tiny-tool history must not pay again");

    // Slightly more room (200B > 180B) recovers and clears the marker.
    let c3 = build_compactor();
    assert!(c3.reduces(&recovery(&active_improved)).await);
    let recovered = c3.compact(recovery(&active_improved)).await.expect("improved room recovers");
    assert!(!recovered.skipped && acp_fresh_replay_bytes(&recovered.messages) <= PROMPT_TEXT_LIMIT);
    assert_eq!(sender.sent.lock().unwrap().len(), 3);
    assert_eq!(*failed_room.lock().unwrap(), None);

    // 3. Earlier-turn tiny tool: archiving must likewise not inflate failed room; identical history pays once.
    let c4 = build_compactor();
    assert!(c4.reduces(&recovery(&earlier_tight)).await);
    assert!(c4.compact(recovery(&earlier_tight)).await.is_err());
    assert_eq!(sender.sent.lock().unwrap().len(), 4);
    assert_eq!(*failed_room.lock().unwrap(), Some(180));

    let c5 = build_compactor();
    assert!(!c5.reduces(&recovery(&earlier_tight)).await);
    assert!(c5.compact(recovery(&earlier_tight)).await.is_err());
    assert_eq!(sender.sent.lock().unwrap().len(), 4, "identical earlier tiny-tool history must not pay again");
}

#[tokio::test]
async fn acp_antigravity_under_limit_auto_clear_does_not_double_count_preview_headings_with_reserve() {
    use mixdog_agent::compact::compactor::SUMMARY_OUTPUT_TOKENS;
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_ai::providers::antigravity_cli::PROVIDER_ID as ACP_ANTIGRAVITY;
    use mixdog_ai::providers::antigravity_cli::host::PROMPT_TEXT_LIMIT;

    const NEON_WINDOW: u64 = 1_048_576;
    const NEON_TARGET: u64 = 157_286;

    let build_messages = |filler_units: usize| {
        vec![
            system("Session rules."),
            AgentMessage::user(format!("Older request: {}", "ab ".repeat(filler_units))),
            AgentMessage::assistant("Older reply: completed earlier investigation.", Vec::new()),
            AgentMessage::user("Latest short follow-up."),
        ]
    };

    let owner = mixdog_protocol::ProviderId::from(ACP_ANTIGRAVITY);
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let probe_archive = RecordingArchive::new();
    let probe_ctx = FreshContext {
        tail: TailContext { meter: &meter, rows: &Rows, archive: &probe_archive, redactor: &NoRedaction, preview: true },
        attachments: &NoAttachments,
    };
    let probe_msgs = build_messages(10);
    let header_only = fresh_context_compact_messages(
        &probe_ctx,
        &probe_msgs,
        NEON_TARGET,
        &FreshOptions {
            force: true,
            preview: true,
            preview_summary: true,
            context_window: NEON_WINDOW,
            max_budget_tokens: NEON_WINDOW,
            ..FreshOptions::default()
        },
    )
    .await
    .expect("header-only preview fits");

    // Each `"ab "` unit is 3 ASCII bytes = 1 token under ACP's 3.0 chars/token meter.
    let reserve_boundary = meter.messages(&header_only.messages) + SUMMARY_OUTPUT_TOKENS;
    let boundary_units = 10 + (reserve_boundary - meter.messages(&probe_msgs)) as usize;
    let at_boundary = build_messages(boundary_units);
    let above_boundary = build_messages(boundary_units + 1);

    let short_summary = valid_summary("acp-reserve");
    let sender = Arc::new(Scripted::answering(vec![short_summary.clone()]));
    let resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Maintainer,
        provider: "openai",
        model: "gpt-5-mini",
        context_window: 200_000,
        calibration: 1.0,
        sender: sender.clone(),
    }]));
    let compactor = acp_planned_compactor(ACP_ANTIGRAVITY, NEON_WINDOW, 1, resolver, Arc::new(RecordingArchive::new()), None);

    fn auto_clear_req(messages: &[AgentMessage]) -> CompactRequest<'_> {
        CompactRequest { budget_tokens: NEON_TARGET, trigger: CompactTrigger::AutoClear, ..request(messages, true) }
    }

    assert!(acp_fresh_replay_bytes(&above_boundary) < PROMPT_TEXT_LIMIT);
    assert_eq!(compactor.estimate_tokens(&at_boundary), reserve_boundary);
    assert_eq!(compactor.estimate_tokens(&above_boundary), reserve_boundary + 1);
    assert!(!compactor.reduces(&auto_clear_req(&at_boundary)).await, "at exact 4096-token reserve boundary must still report reduces=false");
    assert!(
        compactor.reduces(&auto_clear_req(&above_boundary)).await,
        "1 token above header-only 4096-token reserve must not be suppressed by counting minimum headings twice"
    );

    let output = compactor.compact(auto_clear_req(&above_boundary)).await.expect("under-150KB ACP auto-clear must succeed");
    assert!(!output.skipped);
    assert_eq!(sender.prompts().len(), 1);
    assert!(compactor.estimate_tokens(&output.messages) < reserve_boundary + 1);
    assert!(acp_fresh_replay_bytes(&output.messages) <= PROMPT_TEXT_LIMIT);
    assert!(output.messages.iter().any(|m| m.source == Some(Source::CompactSummary) && m.text().contains(&short_summary)));
}

/// Regression: the tail holds every tool round by tokens, and the byte limit then cuts most of them; only the first was
/// counted, so about 24,000 tokens of tool work went unsummarized.
#[tokio::test]
async fn acp_antigravity_tool_work_cut_by_the_byte_limit_is_summarized() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_ai::providers::antigravity_cli::PROVIDER_ID as ACP_ANTIGRAVITY;
    use mixdog_ai::providers::antigravity_cli::host::PROMPT_TEXT_LIMIT;

    let mut messages = vec![system("Session rules."), AgentMessage::user("x".repeat(110_000))];
    for i in 0..12 {
        messages.extend(group(&format!("c{i}"), &"ab ".repeat(3_000)));
    }
    let sender = Arc::new(Scripted::answering(vec![valid_summary("acp-bytes")]));
    let resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Maintainer,
        provider: "openai",
        model: "gpt-5-mini",
        context_window: 200_000,
        calibration: 1.0,
        sender: sender.clone(),
    }]));
    let compactor = acp_planned_compactor(ACP_ANTIGRAVITY, 1_048_576, 0, resolver, Arc::new(RecordingArchive::new()), None);
    let output = compactor.compact(CompactRequest { budget_tokens: 157_286, active_turn: true, ..request(&messages, true) }).await.expect("the pass fits");
    assert!(acp_fresh_replay_bytes(&output.messages) <= PROMPT_TEXT_LIMIT);
    let kept = result_ids(&output.messages);
    assert!(kept.len() < 12 && kept.last().is_some_and(|id| id == "c11"), "{kept:?}");
    let whole = output.messages.iter().filter(|m| m.role() == Role::Tool && !m.text().contains(" chars omitted]")).count();
    assert!(whole <= 2, "only the newest two results stay whole: {whole}");
    assert_eq!(sender.prompts().len(), 1);
}
