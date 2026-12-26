//! ACP Antigravity overflow and replay.

use super::*;

fn acp_wire_replay_bytes(messages: &[mixdog_core_api::domain::provider::Message]) -> usize {
    mixdog_ai::providers::antigravity_cli::host::fresh_prompt_text_bytes(messages)
}

struct AcpByteCheckingProvider {
    id: ProviderId,
    policy: RetryPolicy,
    keepalive: KeepaliveSchedule,
    codec: MockCodec,
    requests: Mutex<Vec<Arc<ModelRequest>>>,
    calls_handed: Arc<std::sync::atomic::AtomicU64>,
}

impl AcpByteCheckingProvider {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            id: ProviderId::from(mixdog_ai::providers::antigravity_cli::PROVIDER_ID),
            policy: RetryPolicy::codex_default(),
            keepalive: KeepaliveSchedule::SPEC,
            codec: MockCodec,
            requests: Mutex::new(Vec::new()),
            calls_handed: Arc::default(),
        })
    }

    fn requests(&self) -> Vec<Arc<ModelRequest>> {
        self.requests.lock().unwrap().clone()
    }
}

#[async_trait]
impl ProviderAdapter for AcpByteCheckingProvider {
    fn id(&self) -> &ProviderId {
        &self.id
    }
    fn codec(&self) -> &dyn WireCodec {
        &self.codec
    }
    fn retry_policy(&self) -> &RetryPolicy {
        &self.policy
    }
    fn keepalive(&self) -> &KeepaliveSchedule {
        &self.keepalive
    }
    async fn attempt(&self, request: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
        use mixdog_ai::providers::antigravity_cli::host::PROMPT_TEXT_LIMIT;
        let bytes = acp_wire_replay_bytes(&request.messages);
        let identity = request.options.send_identity.clone();
        self.requests.lock().unwrap().push(request);
        if bytes > PROMPT_TEXT_LIMIT {
            let mut err = ProviderError::new(ErrorKind::ContextOverflow, DeliveryState::NotSent);
            err.should_retry = Some(false);
            err.message = format!(
                "Antigravity CLI prompt requires {bytes} bytes (limit {PROMPT_TEXT_LIMIT}). Nothing was sent. Compact the conversation or start a new session."
            );
            return Err(err);
        }
        Ok(Box::new(ScriptedStream(vec![text("ok"), done(StopReason::EndTurn)].into(), None, self.calls_handed.clone(), Some(identity))))
    }
    fn release_send(&self, _group: &str) {}
}

struct AcpTextOnly;

impl mixdog_agent::compact::estimate::MediaMeter for AcpTextOnly {
    fn part(&self, part: &mixdog_core_api::domain::provider::ContentPart) -> mixdog_agent::compact::estimate::PartMeter {
        panic!("media part in text-only ACP test: {part:?}")
    }
}

struct AcpMemoryArchive(Mutex<Vec<String>>);

impl AcpMemoryArchive {
    fn new() -> Self {
        Self(Mutex::new(Vec::new()))
    }
    fn written(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

#[async_trait]
impl mixdog_agent::offload::ArtifactStore for AcpMemoryArchive {
    async fn persist(&self, content: &str) -> Option<mixdog_agent::offload::Artifact> {
        let mut stored = self.0.lock().unwrap();
        stored.push(content.to_owned());
        let path = format!("/archive/run-{}.txt", stored.len());
        Some(mixdog_agent::offload::Artifact { display_path: path.clone(), path, lines: content.lines().count(), sha256: "ef".repeat(32) })
    }
    async fn preview(&self, content: &str) -> Option<mixdog_agent::offload::Artifact> {
        let path = format!("/archive/run-{}.txt", self.0.lock().unwrap().len() + 1);
        Some(mixdog_agent::offload::Artifact { display_path: path.clone(), path, lines: content.lines().count(), sha256: "ef".repeat(32) })
    }
}

struct AcpColdFork;

#[async_trait]
impl mixdog_agent::compact::summary_run::ForkSource for AcpColdFork {
    fn warm(&self) -> bool {
        false
    }
    fn request(&self) -> Option<mixdog_agent::compact::summary_run::ForkRequest> {
        None
    }
    async fn send(
        &self,
        _: &mixdog_agent::compact::summary_run::SummaryRoute,
    ) -> Result<mixdog_agent::compact::summary_run::SummaryResponse, mixdog_agent::compact::summary_run::SummaryFailure> {
        panic!("cold fork does not send")
    }
}

struct AcpCountingSummarySender {
    response: String,
    prompts: Mutex<Vec<String>>,
}

impl AcpCountingSummarySender {
    fn new(response: String) -> Arc<Self> {
        Arc::new(Self { response, prompts: Mutex::new(Vec::new()) })
    }
    fn prompts(&self) -> Vec<String> {
        self.prompts.lock().unwrap().clone()
    }
}

#[async_trait]
impl mixdog_agent::compact::summary_run::SummarySender for AcpCountingSummarySender {
    async fn send(
        &self,
        _: &str,
        prompt: &str,
        _: &mixdog_agent::compact::summary_run::SummaryCall,
    ) -> Result<mixdog_agent::compact::summary_run::SummaryResponse, mixdog_agent::compact::summary_run::SummaryFailure> {
        self.prompts.lock().unwrap().push(prompt.to_owned());
        Ok(mixdog_agent::compact::summary_run::SummaryResponse {
            text: self.response.clone(),
            tool_call: false,
            stop: Some(StopReason::EndTurn),
            usage: Some(mixdog_core_api::domain::provider::Usage { input_tokens: 100, output_tokens: 40, ..Default::default() }),
            input_excludes_cache: false,
            model: Some("gpt-5-mini".into()),
        })
    }
}

struct AcpOpenAiMaintainerResolver(Arc<AcpCountingSummarySender>);

#[async_trait]
impl mixdog_agent::compact::summary_run::RouteResolver for AcpOpenAiMaintainerResolver {
    async fn resolve(
        &self,
        step: mixdog_agent::compact::summary_run::RouteStep,
    ) -> Result<Option<mixdog_agent::compact::summary_run::SummaryRoute>, mixdog_agent::compact::summary_run::SummaryFailure> {
        if step != mixdog_agent::compact::summary_run::RouteStep::Maintainer {
            return Ok(None);
        }
        Ok(Some(mixdog_agent::compact::summary_run::SummaryRoute {
            step,
            provider_name: "openai".into(),
            model: "gpt-5-mini".into(),
            context_window: 200_000,
            model_window: 200_000,
            calibration: 1.0,
            fast: false,
            effort: None,
            sender: self.0.clone(),
        }))
    }
}

fn acp_valid_summary(critical_context: &str) -> String {
    format!(
        "## Goal\n- continue ACP task\n\n## Constraints & Preferences\n- (none)\n\n## User Messages\n- (none)\n\n## Progress\n### Done\n- compacted\n\n### In Progress\n- (none)\n\n### Blocked\n- (none)\n\n## Key Decisions\n- (none)\n\n## Next Steps\n- (none)\n\n## Critical Context\n{critical_context}\n\n## Relevant Files\n- (none)"
    )
}

fn acp_real_compactor(sender: Arc<AcpCountingSummarySender>, archive: Arc<AcpMemoryArchive>, context_window: u64) -> Arc<dyn Compactor> {
    use mixdog_agent::compact::compactor::{CompactorConfig, FreshCompactor, FreshParts, PlannedHandoff, SummaryConfig};
    use mixdog_agent::compact::summary_run::SummaryMode;

    let parts = Arc::new(FreshParts {
        media: Arc::new(AcpTextOnly),
        replay_owner: ProviderId::from(mixdog_ai::providers::antigravity_cli::PROVIDER_ID),
        rows: Arc::new(crate::compact_support::Rows),
        archive,
        attachments: Arc::new(crate::compact_support::NoAttachments),
        redactor: Arc::new(crate::compact_support::NoRedaction),
        blobs: Arc::new(crate::compact_support::NoBlobs),
        skills: None,
        file_restore: None,
    });
    let handoff = PlannedHandoff {
        parts: parts.clone(),
        fork: Arc::new(AcpColdFork),
        resolver: Arc::new(AcpOpenAiMaintainerResolver(sender)),
        config: SummaryConfig {
            mode: SummaryMode::Maintainer,
            reserve_tokens: 0,
            context_window,
            token_calibration: 1.0,
            conversation_threshold_tokens: Some(1),
            timeout_ms: None,
            sizes: Default::default(),
        },
    };
    Arc::new(FreshCompactor {
        parts,
        triggers: None,
        summary: Some(Arc::new(handoff)),
        config: CompactorConfig { context_window, max_budget_tokens: context_window, ..CompactorConfig::default() },
    })
}

// ---- Antigravity CLI (#599) reactive fresh-replay byte fit & no-progress across attempts ------------------

#[tokio::test]
async fn acp_antigravity_reactive_overflow_compacts_multibyte_fresh_replay_to_fit_and_succeeds() {
    use mixdog_agent::compact::messages::context_ack_message;
    use mixdog_ai::providers::antigravity_cli::host::PROMPT_TEXT_LIMIT;

    const NEON_WINDOW: u64 = 1_048_576;

    let protected_policy = format!("<system-reminder>\nProtected policy: preserve verbatim.\n{}\n</system-reminder>", "보호규칙".repeat(1_000));
    let pending_notif = format!(
        "<task-notification>\n<task-id>job-599-loop</task-id>\n<status>completed</status>\n<summary>배치 완료</summary>\n<result>\n필수 알림 {}\n</result>\n</task-notification>",
        "알림상세".repeat(1_000)
    );
    let latest_user = format!("최신 한국어 요청: 필수 본문을 보존해 주세요.\n{}", "요청상세".repeat(1_800));

    let mut messages = vec![
        system_message("Session rules."),
        AgentMessage::user(protected_policy.clone()),
        context_ack_message(),
        AgentMessage::user(format!("이전 대화: {}", "이전맥락 ".repeat(200))),
        AgentMessage::assistant(format!("이전 응답: {}", "이전결과 ".repeat(200)), Vec::new()),
        AgentMessage::user(latest_user.clone()),
        AgentMessage::sourced(Source::TaskNotification, pending_notif.clone()),
    ];
    for i in 1..=10 {
        let id = format!("c{i}");
        messages.push(AgentMessage::assistant(
            String::new(),
            vec![ToolCall { id: id.clone(), name: "read".into(), arguments: json!({ "path": format!("src/{id}.rs") }), native_type: None }],
        ));
        messages.push(AgentMessage::tool_text(&id, format!("기록-{i}: {}{}", "é".repeat(5_500), "한글".repeat(400)), ToolKind::Normal));
    }

    let summary = acp_valid_summary(&format!("- 요약기록 {}", "가".repeat(7_500)));
    let summary_sender = AcpCountingSummarySender::new(summary);
    let archive = Arc::new(AcpMemoryArchive::new());
    let provider = AcpByteCheckingProvider::new();
    let mut h = Harness::with_adapter(provider.clone());
    h.real_compactor = Some(acp_real_compactor(summary_sender.clone(), archive.clone(), NEON_WINDOW));
    let mut cfg = RunConfig::new(ThreadId::from("t"), TurnId::from("r"), "gemini-4-neon");
    cfg.compact = Some(CompactSettings { auto: true, context_window: Some(NEON_WINDOW), token_calibration: 1.0, ..CompactSettings::default() });

    let output = finish(h.run(cfg, vec![], messages)).await;
    assert_eq!(output.response.content, "ok");

    let requests = provider.requests();
    assert_eq!(requests.len(), 2, "expected initial over-limit fresh refusal then compacted fit send");
    assert!(acp_wire_replay_bytes(&requests[0].messages) > PROMPT_TEXT_LIMIT);
    assert!(
        acp_wire_replay_bytes(&requests[1].messages) <= PROMPT_TEXT_LIMIT,
        "compacted retry request must fit {PROMPT_TEXT_LIMIT} UTF-8 bytes, got {}",
        acp_wire_replay_bytes(&requests[1].messages)
    );
    assert_eq!(summary_sender.prompts().len(), 1, "OpenAI maintainer summary should run once");
    assert!(output.transcript.iter().any(|m| m.text() == protected_policy), "protected prefix must stay verbatim");
    assert!(output.transcript.iter().any(|m| m.text() == latest_user), "latest user request must stay verbatim");
    assert!(
        output.transcript.iter().any(|m| m.source == Some(Source::TaskNotification) && m.text() == pending_notif),
        "pending task notification must stay verbatim"
    );
    assert!(output.transcript.iter().any(|m| m.source == Some(Source::CompactExecutionRecovery)), "omitted execution must leave a recovery reference");
    assert!(!archive.written().is_empty(), "omitted execution must be archived losslessly");
}

#[tokio::test]
async fn acp_antigravity_irreducible_overflow_uses_the_next_route_without_resubmitting_to_acp() {
    let provider = AcpByteCheckingProvider::new();
    let mut h = Harness::with_adapter(provider.clone());
    let next = Scripted::new(vec![turn(vec![text("accepted"), done(StopReason::EndTurn)])]);
    let route = PlayRoute::new(
        RouteDecision::Switch(RouteSwitch {
            provider: next.clone(),
            model: "larger".into(),
            notice: "Switched to larger.".into(),
            notice_payload: None,
            request: Default::default(),
            effort: None,
            text_only: None,
        }),
        Vec::new(),
    );
    h.route = Some(route.clone());
    let summary = AcpCountingSummarySender::new(acp_valid_summary("- not needed"));
    h.real_compactor = Some(acp_real_compactor(summary.clone(), Arc::new(AcpMemoryArchive::new()), 500_000));
    let mut cfg = RunConfig::new(ThreadId::from("t"), TurnId::from("r"), "gemini-4-neon");
    cfg.agent_mode = true;
    cfg.compact = Some(CompactSettings { auto: true, context_window: Some(500_000), ..CompactSettings::default() });
    let prompt = "한".repeat(52_000);
    let output = finish(h.run(cfg, vec![], vec![AgentMessage::user(prompt.clone())])).await;
    assert_eq!(output.response.content, "accepted");
    assert_eq!(route.asked.lock().unwrap()[0].0, ErrorKind::ContextOverflow);
    assert_eq!(provider.requests().len(), 1);
    assert!(summary.prompts().is_empty());
    assert_eq!(next.requests().len(), 1);
    assert_eq!(wire_dump(&next.requests()[0]), [format!("User:{prompt}")]);
}

#[tokio::test]
async fn acp_antigravity_irreducible_and_no_progress_overflow_stops_across_attempts_without_wasting_summaries() {
    const NEON_WINDOW: u64 = 1_048_576;

    // Part 1: Across two consecutive agent_mode attempts on an irreducible >150KB multibyte transcript,
    // reactive compaction fails before calling OpenAI summary, never rewrites the transcript, and never resends.
    {
        let huge_latest = format!("최신 한국어 요청: {}", "한".repeat(52_000));
        let messages = vec![
            system_message("Session rules."),
            AgentMessage::user(format!("이전 대화: {}", "기록 ".repeat(300))),
            AgentMessage::assistant(format!("이전 응답: {}", "완료 ".repeat(300)), Vec::new()),
            AgentMessage::user(huge_latest),
        ];

        let summary_sender = AcpCountingSummarySender::new(acp_valid_summary("- must not run"));
        let compactor = acp_real_compactor(summary_sender.clone(), Arc::new(AcpMemoryArchive::new()), NEON_WINDOW);
        let mut cfg = RunConfig::new(ThreadId::from("t"), TurnId::from("r"), "gemini-4-neon");
        cfg.agent_mode = true;
        cfg.compact = Some(CompactSettings { auto: true, context_window: Some(NEON_WINDOW), token_calibration: 1.0, ..CompactSettings::default() });

        let provider1 = AcpByteCheckingProvider::new();
        let mut h1 = Harness::with_adapter(provider1.clone());
        h1.real_compactor = Some(compactor.clone());
        let first_failure = h1.run(cfg.clone(), vec![], messages.clone()).run().await.expect_err("attempt 1 must fail on irreducible ACP replay");
        assert!(summary_sender.prompts().is_empty(), "attempt 1 must spend zero summary calls");
        assert!(h1.sink.replaced.lock().unwrap().is_empty(), "attempt 1 must not rewrite transcript");
        assert_eq!(provider1.requests().len(), 1, "agent_mode must not resend after irreducible reactive compaction failure");

        let provider2 = AcpByteCheckingProvider::new();
        let mut h2 = Harness::with_adapter(provider2.clone());
        h2.real_compactor = Some(compactor);
        let second_run = Run::new(
            h2.run_env(),
            h2.cancel.clone(),
            provider2.clone(),
            ToolSet::with_builtins(vec![], Vec::new()),
            h2.tool_env(),
            cfg,
            messages,
            first_failure.carry,
        );
        let _second_failure = second_run.run().await.expect_err("attempt 2 must also fail cleanly on irreducible ACP replay");
        assert!(summary_sender.prompts().is_empty(), "attempt 2 must still spend zero summary calls");
        assert!(h2.sink.replaced.lock().unwrap().is_empty(), "attempt 2 must still not rewrite transcript");
        assert_eq!(provider2.requests().len(), 1, "attempt 2 must not loop or resend twice");
    }

    // Part 2: When reactive overflow compaction makes no progress (either `skipped: true` or unchanged messages),
    // the loop must stop immediately instead of resending the identical rejected request.
    struct NoProgressCompactor {
        skipped: bool,
        calls: Mutex<Vec<CompactTrigger>>,
    }
    #[async_trait]
    impl Compactor for NoProgressCompactor {
        fn estimate_tokens(&self, messages: &[AgentMessage]) -> u64 {
            messages.len() as u64 * 100
        }
        async fn reduces(&self, _: &CompactRequest<'_>) -> bool {
            false
        }
        async fn compact(&self, request: CompactRequest<'_>) -> Result<CompactOutput, CompactError> {
            self.calls.lock().unwrap().push(request.trigger);
            Ok(CompactOutput {
                messages: request.messages.to_vec(),
                usage: None,
                input_excludes_cache: false,
                dropped_count: 0,
                dropped: None,
                skipped: self.skipped,
                pipeline_ms: 0.0,
                summary_ms: None,
                summary_route: None,
            })
        }
    }

    for skipped in [true, false] {
        let provider = AcpByteCheckingProvider::new();
        let mut h = Harness::with_adapter(provider.clone());
        let compactor = Arc::new(NoProgressCompactor { skipped, calls: Mutex::new(Vec::new()) });
        h.real_compactor = Some(compactor.clone());
        let mut cfg = RunConfig::new(ThreadId::from("t"), TurnId::from("r"), "gemini-4-neon");
        cfg.compact = Some(CompactSettings { auto: true, context_window: Some(NEON_WINDOW), token_calibration: 1.0, ..CompactSettings::default() });
        let messages =
            vec![system_message("rules"), AgentMessage::user("a"), AgentMessage::assistant("b", Vec::new()), AgentMessage::user("한".repeat(52_000))];

        let _failure = h.run(cfg, vec![], messages).run().await.expect_err("no-progress reactive compaction must stop");
        assert_eq!(provider.requests().len(), 1, "skipped={skipped}: no-progress reactive compaction must not resend the identical rejected request");
        assert_eq!(compactor.calls.lock().unwrap().as_slice(), &[CompactTrigger::Reactive], "skipped={skipped}: reactive pass must run once");
        assert!(h.sink.replaced.lock().unwrap().is_empty(), "skipped={skipped}: transcript must remain untouched");
    }
}

#[tokio::test]
async fn acp_antigravity_irreducible_overflow_fallback_adopts_destination_tool_snapshot_before_sending() {
    use std::sync::atomic::AtomicBool;

    use mixdog_core_api::domain::provider::{ToolDefinition, Usage};

    struct SwitchingRoute {
        switched: Arc<AtomicBool>,
        decision: Mutex<Option<RouteDecision>>,
        asked: Mutex<Vec<ErrorKind>>,
    }

    #[async_trait]
    impl RouteFallback for SwitchingRoute {
        async fn advance(&self, error: ProviderError, _last_usage: Option<&Usage>) -> RouteDecision {
            self.asked.lock().unwrap().push(error.kind);
            self.switched.store(true, Ordering::SeqCst);
            self.decision.lock().unwrap().take().expect("one overflow, one fallback switch")
        }
        fn usage_segments(&self, _total: &Usage, _current: (&str, &str)) -> Vec<UsageSegment> {
            Vec::new()
        }
    }

    struct RouteSnapshotMcp {
        switched: Arc<AtomicBool>,
        snapshots: Mutex<Vec<bool>>,
    }

    #[async_trait]
    impl McpCatalog for RouteSnapshotMcp {
        async fn refresh(&self) {}

        async fn snapshot(&self, mut tools: Vec<ToolDefinition>, messages: &[AgentMessage]) -> Result<Vec<ToolDefinition>, String> {
            assert!(!messages.is_empty(), "snapshot reads the transcript the request is built from");
            let on_destination = self.switched.load(Ordering::SeqCst);
            self.snapshots.lock().unwrap().push(on_destination);
            let (name, description) =
                if on_destination { ("office", "Destination route deferred tool.") } else { ("acp_only", "Departing ACP route deferred tool.") };
            tools.push(ToolDefinition {
                name: name.into(),
                description: description.into(),
                input_schema: json!({ "type": "object" }),
                defer_loading: true,
                freeform: None,
            });
            Ok(tools)
        }
    }

    let switched = Arc::new(AtomicBool::new(false));
    let provider = AcpByteCheckingProvider::new();
    let mut h = Harness::with_adapter(provider.clone());
    let next = Scripted::new(vec![turn(vec![text("accepted"), done(StopReason::EndTurn)])]);
    let route = Arc::new(SwitchingRoute {
        switched: Arc::clone(&switched),
        decision: Mutex::new(Some(RouteDecision::Switch(RouteSwitch {
            provider: next.clone(),
            model: "larger".into(),
            notice: "Switched to larger.".into(),
            notice_payload: None,
            request: Default::default(),
            effort: None,
            text_only: None,
        }))),
        asked: Mutex::new(Vec::new()),
    });
    let mcp = Arc::new(RouteSnapshotMcp { switched: Arc::clone(&switched), snapshots: Mutex::new(Vec::new()) });
    h.route = Some(route.clone());
    h.mcp = Some(mcp.clone());

    let summary = AcpCountingSummarySender::new(acp_valid_summary("- not needed"));
    h.real_compactor = Some(acp_real_compactor(summary.clone(), Arc::new(AcpMemoryArchive::new()), 500_000));
    let mut cfg = RunConfig::new(ThreadId::from("t"), TurnId::from("r"), "gemini-4-neon");
    cfg.agent_mode = true;
    cfg.compact = Some(CompactSettings { auto: true, context_window: Some(500_000), ..CompactSettings::default() });
    let prompt = "한".repeat(52_000);

    let output = finish(h.run(cfg, vec![Echo::tool()], vec![AgentMessage::user(prompt.clone())])).await;
    assert_eq!(output.response.content, "accepted");
    assert_eq!(route.asked.lock().unwrap().as_slice(), &[ErrorKind::ContextOverflow]);
    assert_eq!(provider.requests().len(), 1);
    assert!(summary.prompts().is_empty());
    let acp_tools: Vec<(String, bool)> = provider.requests()[0].tools.iter().map(|t| (t.name.clone(), t.defer_loading)).collect();
    assert_eq!(acp_tools, [("echo".to_owned(), false), ("acp_only".to_owned(), true)]);
    assert_eq!(next.requests().len(), 1);
    assert_eq!(wire_dump(&next.requests()[0]), [format!("User:{prompt}")]);
    let dest_tools: Vec<(String, bool)> = next.requests()[0].tools.iter().map(|t| (t.name.clone(), t.defer_loading)).collect();
    assert_eq!(
        dest_tools,
        [("echo".to_owned(), false), ("office".to_owned(), true)],
        "fallback after irreducible ACP overflow must adopt the destination tool snapshot before sending"
    );
    assert!(mcp.snapshots.lock().unwrap().contains(&true), "destination route must invoke McpCatalog::snapshot before sending");
}

#[tokio::test]
async fn acp_antigravity_coding_mode_live_session_sends_valid_suffix_when_only_fresh_replay_overflows() {
    use mixdog_agent::compact::compactor::{CompactorConfig, FreshCompactor, FreshParts, HandoffSource, PlannedHandoff, SummaryConfig};
    use mixdog_agent::compact::summary_run::SummaryMode;
    use mixdog_agent::compact::summary_schema::summary_is_schema_valid;
    use mixdog_ai::providers::antigravity_cli::PROVIDER_ID;
    use mixdog_ai::providers::antigravity_cli::acp_wire::{
        AcpIncoming, AcpNotification, AcpRpcError, AgyModelInfo, AgySessionConfig, PermissionDecision, PromptResult,
    };
    use mixdog_ai::providers::antigravity_cli::host::{
        AcpConnection, AgyHostPool, AgyHostTimers, AgyTransport, PROMPT_TEXT_LIMIT, PromptFuture, StartedTransport, StepParams,
    };
    use mixdog_ai::providers::antigravity_cli::mcp_bridge::ParkedToolCall;
    use mixdog_ai::providers::antigravity_cli::reconcile::AcpContentBlock;
    use mixdog_core_api::domain::provider::SendStages;

    struct AcpLiveConnection {
        session_id: String,
        replies: Arc<Mutex<VecDeque<String>>>,
        incoming_tx: tokio::sync::mpsc::UnboundedSender<AcpIncoming>,
        _mcp_tx: tokio::sync::mpsc::UnboundedSender<ParkedToolCall>,
        prompts: Arc<Mutex<Vec<String>>>,
        shutdowns: Arc<AtomicU64>,
    }

    #[async_trait]
    impl AcpConnection for AcpLiveConnection {
        async fn initialize(&self, _timeout: Duration) -> Result<JsonValue, AcpRpcError> {
            Ok(json!({ "protocolVersion": 1 }))
        }
        async fn new_session_with_meta(
            &self,
            _cwd: &Path,
            _mcp_servers: Vec<JsonValue>,
            _meta: Option<JsonValue>,
            _timeout: Duration,
        ) -> Result<AgySessionConfig, AcpRpcError> {
            Ok(AgySessionConfig {
                session_id: self.session_id.clone(),
                models: vec![AgyModelInfo {
                    id: "gemini-4-neon".to_owned(),
                    name: "Gemini 4 Neon".to_owned(),
                    efforts: Vec::new(),
                    context_window: Some(500_000),
                    is_default: true,
                }],
                active_model: Some("gemini-4-neon".to_owned()),
                ..Default::default()
            })
        }
        async fn set_model(&self, _session_id: &str, _model_id: &str, _timeout: Duration) -> Result<JsonValue, AcpRpcError> {
            Ok(json!({}))
        }
        async fn set_config_option(&self, _session_id: &str, _config_id: &str, _value: &str, _timeout: Duration) -> Result<JsonValue, AcpRpcError> {
            Ok(json!({}))
        }
        fn prompt(&self, session_id: &str, blocks: &[AcpContentBlock]) -> Result<PromptFuture, AcpRpcError> {
            let text = blocks
                .iter()
                .filter_map(|block| match block {
                    AcpContentBlock::Text { text } => Some(text.as_str()),
                    AcpContentBlock::Image { .. } | AcpContentBlock::Media(_) => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            self.prompts.lock().unwrap().push(text);
            let reply = self.replies.lock().unwrap().pop_front().expect("ACP fake reply script exhausted");
            let _ = self.incoming_tx.send(AcpIncoming::Update { session_id: session_id.to_owned(), update: AcpNotification::TextChunk(reply) });
            Ok(Box::pin(std::future::ready(Ok(PromptResult { stop_reason: Some("end_turn".into()), ..Default::default() }))))
        }
        fn cancel(&self, _session_id: &str) -> Result<(), AcpRpcError> {
            Ok(())
        }
        fn respond_permission(&self, _rpc_id: JsonValue, _decision: PermissionDecision, _options: &[JsonValue]) -> Result<(), AcpRpcError> {
            Ok(())
        }
        fn stderr_tail(&self) -> String {
            String::new()
        }
        async fn shutdown(&self) {
            self.shutdowns.fetch_add(1, Ordering::SeqCst);
        }
    }

    struct AcpLiveTransport {
        replies: Arc<Mutex<VecDeque<String>>>,
        starts: Arc<AtomicU64>,
        prompts: Arc<Mutex<Vec<String>>>,
        shutdowns: Arc<AtomicU64>,
    }

    #[async_trait]
    impl AgyTransport for AcpLiveTransport {
        async fn start_session(&self, _params: &StepParams, _system_prompt: &str, _cwd: &Path) -> Result<StartedTransport, ProviderError> {
            let n = self.starts.fetch_add(1, Ordering::SeqCst) + 1;
            let (incoming_tx, acp_incoming) = tokio::sync::mpsc::unbounded_channel();
            let (mcp_tx, mcp_calls) = tokio::sync::mpsc::unbounded_channel();
            let connection = Arc::new(AcpLiveConnection {
                session_id: format!("sess-live-{n}"),
                replies: Arc::clone(&self.replies),
                incoming_tx,
                _mcp_tx: mcp_tx,
                prompts: Arc::clone(&self.prompts),
                shutdowns: Arc::clone(&self.shutdowns),
            });
            Ok(StartedTransport { connection, acp_incoming, mcp_bridge: None, mcp_calls, mcp_servers: Vec::new() })
        }
    }

    struct AcpLiveStream {
        rx: tokio::sync::mpsc::Receiver<Result<StreamEvent, ProviderError>>,
        cancel: CancellationToken,
        delivery: DeliveryState,
        completed: bool,
    }

    impl Drop for AcpLiveStream {
        fn drop(&mut self) {
            if !self.completed {
                self.cancel.cancel();
            }
        }
    }

    #[async_trait]
    impl ModelStream for AcpLiveStream {
        async fn next(&mut self) -> Option<Result<StreamEvent, ProviderError>> {
            let item = self.rx.recv().await?;
            match &item {
                Ok(StreamEvent::Completed { .. }) => {
                    self.delivery = DeliveryState::Accepted;
                    self.completed = true;
                }
                Ok(_) => self.delivery = DeliveryState::Accepted,
                Err(err) => {
                    self.delivery = err.delivery;
                    self.completed = true;
                }
            }
            Some(item)
        }
        fn delivery(&self) -> DeliveryState {
            self.delivery
        }
        fn on_wire_left(&mut self, _left: Arc<dyn Fn() + Send + Sync>) {}
    }

    struct AcpLiveHostAdapter {
        id: ProviderId,
        policy: RetryPolicy,
        keepalive: KeepaliveSchedule,
        codec: MockCodec,
        pool: Arc<AgyHostPool>,
        starts: Arc<AtomicU64>,
        prompts: Arc<Mutex<Vec<String>>>,
        shutdowns: Arc<AtomicU64>,
    }

    impl AcpLiveHostAdapter {
        fn new(replies: Vec<String>) -> Arc<Self> {
            let starts = Arc::new(AtomicU64::new(0));
            let prompts = Arc::new(Mutex::new(Vec::new()));
            let shutdowns = Arc::new(AtomicU64::new(0));
            let transport = Arc::new(AcpLiveTransport {
                replies: Arc::new(Mutex::new(replies.into())),
                starts: Arc::clone(&starts),
                prompts: Arc::clone(&prompts),
                shutdowns: Arc::clone(&shutdowns),
            });
            Arc::new(Self {
                id: ProviderId::from(PROVIDER_ID),
                policy: RetryPolicy::codex_default(),
                keepalive: KeepaliveSchedule::SPEC,
                codec: MockCodec,
                pool: Arc::new(AgyHostPool::with_transport(AgyHostTimers::default(), transport)),
                starts,
                prompts,
                shutdowns,
            })
        }
    }

    #[async_trait]
    impl ProviderAdapter for AcpLiveHostAdapter {
        fn id(&self) -> &ProviderId {
            &self.id
        }
        fn codec(&self) -> &dyn WireCodec {
            &self.codec
        }
        fn retry_policy(&self) -> &RetryPolicy {
            &self.policy
        }
        fn send_stages(&self, _model: &str) -> SendStages {
            SendStages { reconnecting: false, ..Default::default() }
        }
        fn keepalive(&self) -> &KeepaliveSchedule {
            &self.keepalive
        }
        async fn attempt(&self, request: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
            let host_handle = self.pool.get_or_create("acct-live", "scope-live").await;
            let params = StepParams {
                request,
                binary: std::path::PathBuf::from("agy"),
                gemini_dir: std::env::temp_dir(),
                current_exe: std::path::PathBuf::from("mixdog"),
                credential_version: Some("v1".to_owned()),
                extra_env: Vec::new(),
                io: None,
            };
            let (tx, rx) = tokio::sync::mpsc::channel(128);
            let cancel = CancellationToken::new();
            let step_cancel = cancel.clone();
            drop(tokio::spawn(async move {
                let mut host = host_handle.lock().await;
                host.run_step(params, tx, step_cancel).await;
            }));
            Ok(Box::new(AcpLiveStream { rx, cancel, delivery: DeliveryState::NotSent, completed: false }))
        }
        fn release_send(&self, _group: &str) {}
    }

    const WINDOW: u64 = 500_000;
    const AUTO_LIMIT: u64 = 50_000;

    let old_user = format!("Old request: {}end", "alpha ".repeat(1_667));
    let old_assistant = format!("Old answer: {}end", "bravo ".repeat(1_667));
    let new_user = format!("New request: {}end", "delta ".repeat(24_000));
    let handoff_8kb = acp_valid_summary(&format!("- detail {}end", "note ".repeat(1_600)));

    assert!(summary_is_schema_valid(&handoff_8kb), "8KB handoff fixture must be schema-valid");
    assert!(handoff_8kb.len() >= 8_000, "handoff fixture must be ~8KB, got {}", handoff_8kb.len());
    assert!(new_user.len() + 2 <= PROMPT_TEXT_LIMIT, "original 144KB suffix must fit PROMPT_TEXT_LIMIT");
    assert!(new_user.len() + handoff_8kb.len() > PROMPT_TEXT_LIMIT, "valid 8KB handoff plus 144KB latest message must overflow PROMPT_TEXT_LIMIT");

    let parts = Arc::new(FreshParts {
        media: Arc::new(AcpTextOnly),
        replay_owner: ProviderId::from(PROVIDER_ID),
        rows: Arc::new(crate::compact_support::Rows),
        archive: Arc::new(AcpMemoryArchive::new()),
        attachments: Arc::new(crate::compact_support::NoAttachments),
        redactor: Arc::new(crate::compact_support::NoRedaction),
        blobs: Arc::new(crate::compact_support::NoBlobs),
        skills: None,
        file_restore: None,
    });
    let sender = AcpCountingSummarySender::new(handoff_8kb);
    let handoff = Arc::new(PlannedHandoff {
        parts: parts.clone(),
        fork: Arc::new(AcpColdFork),
        resolver: Arc::new(AcpOpenAiMaintainerResolver(sender.clone())),
        config: SummaryConfig {
            mode: SummaryMode::Maintainer,
            reserve_tokens: 0,
            context_window: WINDOW,
            token_calibration: 1.0,
            conversation_threshold_tokens: None,
            timeout_ms: None,
            sizes: Default::default(),
        },
    });
    let compactor: Arc<dyn Compactor> = Arc::new(FreshCompactor {
        parts,
        triggers: None,
        summary: Some(handoff.clone() as Arc<dyn HandoffSource>),
        config: CompactorConfig { context_window: WINDOW, max_budget_tokens: WINDOW, ..CompactorConfig::default() },
    });

    let adapter = AcpLiveHostAdapter::new(vec![old_assistant.clone(), "turn 2 ok".to_owned()]);
    let cwd = std::env::temp_dir().to_string_lossy().into_owned();
    let make_cfg = |turn_id: &str| {
        let mut cfg = RunConfig::new(ThreadId::from("t-live"), TurnId::from(turn_id), "gemini-4-neon");
        cfg.agent_mode = false;
        cfg.options.cwd = Some(cwd.clone());
        cfg.compact = Some(CompactSettings {
            auto: true,
            context_window: Some(WINDOW),
            auto_limit: Some(AUTO_LIMIT),
            token_calibration: 1.0,
            ..CompactSettings::default()
        });
        cfg
    };

    let mut h1 = Harness::with_adapter(adapter.clone());
    h1.real_compactor = Some(compactor.clone());
    let turn1_messages = vec![system_message("Session rules."), AgentMessage::user(old_user.clone())];
    let out1 = finish(h1.run(make_cfg("r1"), vec![], turn1_messages)).await;
    assert_eq!(out1.response.content, old_assistant);
    assert_eq!(adapter.starts.load(Ordering::SeqCst), 1, "turn 1 opens one live ACP session");
    assert_eq!(adapter.shutdowns.load(Ordering::SeqCst), 0);
    assert_eq!(adapter.prompts.lock().unwrap().len(), 1);

    let mut turn2_messages = out1.transcript;
    turn2_messages.push(AgentMessage::assistant(out1.response.content, Vec::new()));
    turn2_messages.push(AgentMessage::user(new_user.clone()));
    let turn2_wire = mixdog_agent::project::project_for_wire(&turn2_messages);
    assert!(acp_wire_replay_bytes(&turn2_wire) > PROMPT_TEXT_LIMIT, "fresh replay of ~20KB prior + 144KB new message must exceed {PROMPT_TEXT_LIMIT} bytes");
    assert!(
        compactor.estimate_tokens(&turn2_messages) >= AUTO_LIMIT,
        "total transcript tokens ({}) must exceed auto threshold ({AUTO_LIMIT})",
        compactor.estimate_tokens(&turn2_messages)
    );
    let prior = &turn2_messages[..turn2_messages.len() - 1];
    assert!(!handoff.triggered(compactor.estimate_tokens(prior)), "~20KB prior plain conversation must stay under normal summary threshold");

    let mut h2 = Harness::with_adapter(adapter.clone());
    h2.real_compactor = Some(compactor);
    let out2 = finish(h2.run(make_cfg("r2"), vec![], turn2_messages)).await;
    assert_eq!(out2.response.content, "turn 2 ok");
    assert!(sender.prompts().is_empty(), "a hypothetical replay must not trigger a paid summary before a live send");
    assert_eq!(adapter.starts.load(Ordering::SeqCst), 1, "turn 2 must reuse the matching live ACP session");
    assert_eq!(adapter.shutdowns.load(Ordering::SeqCst), 0, "matching live ACP session must not reset");
    let prompts = adapter.prompts.lock().unwrap().clone();
    assert_eq!(prompts.len(), 2, "turn 2 must still send its legal suffix on the live ACP session");
    assert_eq!(prompts[1], new_user, "matching live ACP session must receive only the legal incremental suffix");
    assert!(prompts[1].len() + 2 <= PROMPT_TEXT_LIMIT);
    assert!(h2.sink.replaced.lock().unwrap().is_empty(), "transcript must remain uncompacted when only fresh replay overflowed");
    assert!(out2.transcript.iter().any(|m| m.text() == old_user));
    assert!(out2.transcript.iter().any(|m| m.text() == old_assistant));
    assert!(out2.transcript.iter().any(|m| m.text() == new_user));

    adapter.pool.shutdown_all().await;
}

// ---- Antigravity CLI (#598) fabricated ACP tool-exchange text through the agent send/turn path -----------

#[tokio::test]
async fn acp_antigravity_fabricated_tool_exchange_surfaces_without_durable_assistant_row() {
    use mixdog_ai::providers::antigravity_cli::PROVIDER_ID;
    use mixdog_ai::providers::antigravity_cli::acp_wire::{
        AcpIncoming, AcpNotification, AcpRpcError, AgyModelInfo, AgySessionConfig, PermissionDecision, PromptResult,
    };
    use mixdog_ai::providers::antigravity_cli::host::{AcpConnection, AgyHostPool, AgyHostTimers, AgyTransport, PromptFuture, StartedTransport, StepParams};
    use mixdog_ai::providers::antigravity_cli::mcp_bridge::ParkedToolCall;
    use mixdog_ai::providers::antigravity_cli::reconcile::AcpContentBlock;
    use mixdog_core_api::domain::provider::SendStages;

    struct AcpEchoConnection {
        session_id: String,
        chunks: Mutex<Vec<String>>,
        incoming_tx: tokio::sync::mpsc::UnboundedSender<AcpIncoming>,
        _mcp_tx: tokio::sync::mpsc::UnboundedSender<ParkedToolCall>,
        prompts: Arc<Mutex<Vec<String>>>,
        shutdowns: Arc<AtomicU64>,
    }

    #[async_trait]
    impl AcpConnection for AcpEchoConnection {
        async fn initialize(&self, _timeout: Duration) -> Result<JsonValue, AcpRpcError> {
            Ok(json!({ "protocolVersion": 1 }))
        }
        async fn new_session_with_meta(
            &self,
            _cwd: &Path,
            _mcp_servers: Vec<JsonValue>,
            _meta: Option<JsonValue>,
            _timeout: Duration,
        ) -> Result<AgySessionConfig, AcpRpcError> {
            Ok(AgySessionConfig {
                session_id: self.session_id.clone(),
                models: vec![AgyModelInfo {
                    id: "gemini-2.5-pro".to_owned(),
                    name: "Gemini 2.5 Pro".to_owned(),
                    efforts: Vec::new(),
                    context_window: Some(256_000),
                    is_default: true,
                }],
                active_model: Some("gemini-2.5-pro".to_owned()),
                ..Default::default()
            })
        }
        async fn set_model(&self, _session_id: &str, _model_id: &str, _timeout: Duration) -> Result<JsonValue, AcpRpcError> {
            Ok(json!({}))
        }
        async fn set_config_option(&self, _session_id: &str, _config_id: &str, _value: &str, _timeout: Duration) -> Result<JsonValue, AcpRpcError> {
            Ok(json!({}))
        }
        fn prompt(&self, session_id: &str, blocks: &[AcpContentBlock]) -> Result<PromptFuture, AcpRpcError> {
            let text = blocks
                .iter()
                .filter_map(|block| match block {
                    AcpContentBlock::Text { text } => Some(text.as_str()),
                    AcpContentBlock::Image { .. } | AcpContentBlock::Media(_) => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            self.prompts.lock().unwrap().push(text);
            for chunk in std::mem::take(&mut *self.chunks.lock().unwrap()) {
                let _ = self.incoming_tx.send(AcpIncoming::Update { session_id: session_id.to_owned(), update: AcpNotification::TextChunk(chunk) });
            }
            Ok(Box::pin(std::future::ready(Ok(PromptResult { stop_reason: Some("end_turn".into()), ..Default::default() }))))
        }
        fn cancel(&self, _session_id: &str) -> Result<(), AcpRpcError> {
            Ok(())
        }
        fn respond_permission(&self, _rpc_id: JsonValue, _decision: PermissionDecision, _options: &[JsonValue]) -> Result<(), AcpRpcError> {
            Ok(())
        }
        fn stderr_tail(&self) -> String {
            String::new()
        }
        async fn shutdown(&self) {
            self.shutdowns.fetch_add(1, Ordering::SeqCst);
        }
    }

    struct AcpEchoTransport {
        turns: Mutex<VecDeque<Vec<String>>>,
        next_id: AtomicU64,
        prompts: Arc<Mutex<Vec<String>>>,
        shutdowns: Arc<AtomicU64>,
    }

    #[async_trait]
    impl AgyTransport for AcpEchoTransport {
        async fn start_session(&self, _params: &StepParams, _system_prompt: &str, _cwd: &Path) -> Result<StartedTransport, ProviderError> {
            let chunks = self.turns.lock().unwrap().pop_front().expect("ACP fake turn script exhausted");
            let n = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
            let (incoming_tx, acp_incoming) = tokio::sync::mpsc::unbounded_channel();
            let (mcp_tx, mcp_calls) = tokio::sync::mpsc::unbounded_channel();
            let connection = Arc::new(AcpEchoConnection {
                session_id: format!("sess-598-{n}"),
                chunks: Mutex::new(chunks),
                incoming_tx,
                _mcp_tx: mcp_tx,
                prompts: Arc::clone(&self.prompts),
                shutdowns: Arc::clone(&self.shutdowns),
            });
            Ok(StartedTransport { connection, acp_incoming, mcp_bridge: None, mcp_calls, mcp_servers: Vec::new() })
        }
    }

    struct AcpEchoStream {
        rx: tokio::sync::mpsc::Receiver<Result<StreamEvent, ProviderError>>,
        cancel: CancellationToken,
        delivery: DeliveryState,
    }

    impl Drop for AcpEchoStream {
        fn drop(&mut self) {
            self.cancel.cancel();
        }
    }

    #[async_trait]
    impl ModelStream for AcpEchoStream {
        async fn next(&mut self) -> Option<Result<StreamEvent, ProviderError>> {
            let item = self.rx.recv().await?;
            match &item {
                Ok(_) => self.delivery = DeliveryState::Accepted,
                Err(err) => self.delivery = err.delivery,
            }
            Some(item)
        }
        fn delivery(&self) -> DeliveryState {
            self.delivery
        }
        fn on_wire_left(&mut self, _left: Arc<dyn Fn() + Send + Sync>) {}
    }

    struct AcpEchoHostAdapter {
        id: ProviderId,
        policy: RetryPolicy,
        keepalive: KeepaliveSchedule,
        codec: MockCodec,
        pool: Arc<AgyHostPool>,
        prompts: Arc<Mutex<Vec<String>>>,
        shutdowns: Arc<AtomicU64>,
    }

    impl AcpEchoHostAdapter {
        fn new(turns: Vec<Vec<String>>) -> Arc<Self> {
            let mut policy = RetryPolicy::codex_default();
            for row in [&mut policy.request, &mut policy.midstream, &mut policy.transport, &mut policy.connection] {
                row.schedule.max_retries = 1;
                row.by_kind.clear();
            }
            policy.recovery = None;
            policy.honor_should_retry_true = true;
            let prompts = Arc::new(Mutex::new(Vec::new()));
            let shutdowns = Arc::new(AtomicU64::new(0));
            let transport = Arc::new(AcpEchoTransport {
                turns: Mutex::new(turns.into()),
                next_id: AtomicU64::new(0),
                prompts: Arc::clone(&prompts),
                shutdowns: Arc::clone(&shutdowns),
            });
            Arc::new(Self {
                id: ProviderId::from(PROVIDER_ID),
                policy,
                keepalive: KeepaliveSchedule::SPEC,
                codec: MockCodec,
                pool: Arc::new(AgyHostPool::with_transport(AgyHostTimers::default(), transport)),
                prompts,
                shutdowns,
            })
        }
    }

    #[async_trait]
    impl ProviderAdapter for AcpEchoHostAdapter {
        fn id(&self) -> &ProviderId {
            &self.id
        }
        fn codec(&self) -> &dyn WireCodec {
            &self.codec
        }
        fn retry_policy(&self) -> &RetryPolicy {
            &self.policy
        }
        fn send_stages(&self, _model: &str) -> SendStages {
            SendStages { reconnecting: false, ..Default::default() }
        }
        fn keepalive(&self) -> &KeepaliveSchedule {
            &self.keepalive
        }
        async fn attempt(&self, request: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
            let host_handle = self.pool.get_or_create("acct-598", "scope-598").await;
            let params = StepParams {
                request,
                binary: std::path::PathBuf::from("agy"),
                gemini_dir: std::env::temp_dir(),
                current_exe: std::path::PathBuf::from("mixdog"),
                credential_version: Some("v1".to_owned()),
                extra_env: Vec::new(),
                io: None,
            };
            let (tx, rx) = tokio::sync::mpsc::channel(128);
            let cancel = CancellationToken::new();
            let step_cancel = cancel.clone();
            drop(tokio::spawn(async move {
                let mut host = host_handle.lock().await;
                host.run_step(params, tx, step_cancel).await;
            }));
            Ok(Box::new(AcpEchoStream { rx, cancel, delivery: DeliveryState::NotSent }))
        }
        fn release_send(&self, _group: &str) {}
    }

    struct CountingReadFile {
        spec: ToolSpec,
        calls: Arc<AtomicU64>,
    }

    #[async_trait]
    impl Tool for CountingReadFile {
        fn spec(&self) -> &ToolSpec {
            &self.spec
        }
        async fn call(&self, _ctx: &ToolContext, _args: JsonValue) -> ToolOutcome {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(ToolOutput { parts: vec![ToolPart::Text("real file contents".into())], ..ToolOutput::default() })
        }
    }

    let mut read_spec = Echo::named("read_file").spec().clone();
    read_spec.input_schema = json!({"type": "object", "properties": {"path": {"type": "string"}}});

    let initial = vec![
        system_message("Session rules."),
        AgentMessage::user("Read prev.txt"),
        AgentMessage::assistant(
            String::new(),
            vec![ToolCall { id: "prior_1".into(), name: "read_file".into(), arguments: json!({"path": "prev.txt"}), native_type: None }],
        ),
        AgentMessage::tool_text("prior_1", "prev ok", ToolKind::Normal),
        AgentMessage::user("Now read test.txt"),
    ];

    let cases: [(&str, bool, Retracted, &str, &str, usize, &[Duration], &[(u32, u32)]); 2] = [
        (
            "non-retracting-product-observer",
            false,
            Retracted::Refused,
            "Checking. <tool_ca",
            r#"ll id="call_1" name="mcp_mixdog_read_file">{"path":"test.txt"}</tool_call></assistant><tool_result id="call_1" name="mcp_mixdog_read_file">ok</tool_result><assistant>Done"#,
            1,
            &[],
            &[],
        ),
        (
            "withdrawing-observer",
            true,
            Retracted::Withdrawn,
            "Checking. [tool_call_record id=\"call_2\" name=\"read_file\"] {\"path\":\"test.txt\"}\n",
            "[result_record id=\"call_2\" name=\"read_file\"]\nok\n[end_result]\nDone",
            2,
            &[Duration::from_secs(5)],
            &[(1, 1)],
        ),
    ];

    for (label, reset_channel, retract, chunk_a, chunk_b, expected_attempts, expected_waits, expected_reconnecting) in cases {
        let turns = vec![vec![chunk_a.to_owned(), chunk_b.to_owned()], vec![chunk_a.to_owned(), chunk_b.to_owned()]];
        let adapter = AcpEchoHostAdapter::new(turns);
        let mut h = Harness::with_adapter(adapter.clone());
        h.observer = Observer::new(retract);
        Arc::get_mut(&mut h.observer).expect("one owner").reset_channel = reset_channel;
        let route = PlayRoute::new(RouteDecision::Fail("fallback must not be entered".into()), Vec::new());
        h.route = Some(route.clone());

        let tool_runs = Arc::new(AtomicU64::new(0));
        let tool: Arc<dyn Tool> = Arc::new(CountingReadFile { spec: read_spec.clone(), calls: Arc::clone(&tool_runs) });
        let cfg = RunConfig::new(ThreadId::from("t"), TurnId::from("r"), "gemini-2.5-pro");

        let failure = h.run(cfg, vec![tool], initial.clone()).run().await.expect_err("fabricated ACP tool exchange must fail the turn");
        let AgentError::Provider(err) = &failure.error else {
            panic!("{label}: expected Provider error, got {:?}", failure.error);
        };
        assert_eq!(err.kind, ErrorKind::Transient, "{label}");
        assert_eq!(err.delivery, DeliveryState::Accepted, "{label}");
        assert!(err.exposure.text_emitted, "{label}: the visible progress prefix counts as exposure");
        assert_eq!(err.message, "Antigravity CLI wrote a tool exchange as text instead of calling the tool", "{label}");

        assert_eq!(tool_runs.load(Ordering::SeqCst), 0, "{label}: fabricated exchange text must never execute the tool");
        let events = h.observer.events();
        assert!(
            !events.iter().any(|event| matches!(event, RunEvent::ToolCalls { .. } | RunEvent::ToolResult { .. } | RunEvent::ToolCallObserved { .. })),
            "{label}: fabricated exchange text must emit no tool-call lifecycle events: {events:?}"
        );
        let visible_text: String = events
            .iter()
            .filter_map(|event| match event {
                RunEvent::TextDelta(chunk) => Some(chunk.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(visible_text, "Checking. ".repeat(expected_attempts), "{label}: fabricated success must not flash on screen");
        assert!(
            !events.iter().any(|event| matches!(event, RunEvent::AttemptDisplaySettled)),
            "{label}: kept fabricated text must not emit AttemptDisplaySettled"
        );

        assert!(h.sink.committed.lock().unwrap().is_empty(), "{label}: error must not commit any durable assistant or tool row");
        assert_eq!(dump(&failure.transcript), dump(&initial), "{label}: failed turn must not append an assistant or tool row");
        assert!(failure.carried_report.is_empty(), "{label}: failed turn must not carry fabricated report text");

        let prompts = adapter.prompts.lock().unwrap().clone();
        assert_eq!(prompts.len(), expected_attempts, "{label}");
        assert!(
            prompts[0].contains("[tool_call_record id=\"prior_1\" name=\"read_file\"]"),
            "{label}: ACP fresh replay should carry synthetic prior tool history: {}",
            prompts[0]
        );
        assert_eq!(adapter.shutdowns.load(Ordering::SeqCst), expected_attempts as u64, "{label}: each rejected ACP session must reset");
        assert_eq!(*h.waiter.0.lock().unwrap(), expected_waits, "{label}");
        let reconnecting: Vec<(u32, u32)> = events
            .iter()
            .filter_map(|event| match event {
                RunEvent::Stage(Stage::Reconnecting { attempt, max, .. }) => Some((*attempt, *max)),
                _ => None,
            })
            .collect();
        assert_eq!(reconnecting, expected_reconnecting, "{label}");
        assert!(route.asked.lock().unwrap().is_empty(), "{label}: accepted error after exposed text must not enter fallback route");

        adapter.pool.shutdown_all().await;
    }
}
