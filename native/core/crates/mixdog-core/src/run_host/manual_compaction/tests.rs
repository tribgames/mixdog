//! The manual compaction pass: the rows it archives and the header change it commits.

use super::*;
/// A manual pass archives each message as its stored row (Node's `serializeExecutionArchive` over `session.messages`),
/// never as `null`.
#[test]
fn a_manual_pass_archives_each_message_as_its_stored_row() {
    use mixdog_agent::compact::execution_tail::MessageRows;
    let rows = vec![
        json!({ "role": "user", "content": "hi" }),
        json!({ "role": "assistant", "content": "", "toolCalls": [{ "id": "c1", "name": "read", "arguments": {} }] }),
        json!({ "role": "tool", "content": "body", "toolCallId": "c1" }),
    ];
    let messages: Vec<AgentMessage> = rows.iter().map(|row| message_of(row).unwrap()).collect();
    let stored = registered(&messages, &rows);
    for (message, row) in messages.iter().zip(&rows) {
        assert_eq!(&stored.row(message), row);
    }
}

#[test]
fn a_header_change_names_what_was_set_and_what_went() {
    let before = json!({ "a": 1, "b": 2, "c": 3 }).as_object().cloned().unwrap();
    let after = json!({ "a": 1, "b": 5, "d": 4 }).as_object().cloned().unwrap();
    let change = header_change(&before, &after);
    assert_eq!(Value::Object(change.set), json!({ "b": 5, "d": 4 }));
    assert_eq!(change.unset, ["c"]);
}

/// A session whose agent holds the conversation is summarized whatever its stored rows measure; any other keeps its own threshold.
#[test]
fn a_manual_pass_on_an_agents_session_summarizes_whatever_the_stored_rows_measure() {
    let held =
        json!({ "acpSession": { "sessionId": "s-1" }, "compaction": { "timeoutMs": 9, "conversationThresholdTokens": 20000 } }).as_object().cloned().unwrap();
    let header = pass_header(&held, false);
    assert_eq!(header["compaction"], json!({ "timeoutMs": 9, "conversationThresholdTokens": 1 }));
    let own = json!({ "compaction": { "conversationThresholdTokens": 20000 } }).as_object().cloned().unwrap();
    assert_eq!(pass_header(&own, false), own);
}

/// A user's own compaction summarizes a conversation under the threshold too: left to the rows-only pass it keeps every row.
#[test]
fn a_users_own_compaction_summarizes_whatever_the_conversation_measures() {
    let own = json!({ "compaction": { "conversationThresholdTokens": 20000 } }).as_object().cloned().unwrap();
    assert_eq!(pass_header(&own, true)["compaction"], json!({ "conversationThresholdTokens": 1 }));
    let unset = Header::new();
    assert_eq!(pass_header(&unset, true)["compaction"], json!({ "conversationThresholdTokens": 1 }));
}

/// A manual pass whose summary route was refused with a 429 records that route and the provider's cause.
#[test]
fn a_manual_pass_refused_with_a_429_names_the_summary_route() {
    let route = mixdog_agent::env::CompactRoute { provider: "openai-oauth".into(), model: "gpt-5-mini".into() };
    let message = failure_message(CompactError::RouteFailed("Provider is rate-limited (retry in 90s).".into(), route));
    assert_eq!(message, "Compact failed on OpenAI OAuth gpt-5-mini: Provider is rate-limited (retry in 90s).");
}

#[test]
fn compact_request_trigger_distinguishes_automatic_passes_from_explicit_manual_compact() {
    assert_eq!(compact_request_trigger("auto_clear", false), CompactTrigger::AutoClear);
    assert_eq!(compact_request_trigger("manual", false), CompactTrigger::AutoClear);
    assert_eq!(CompactTrigger::AutoClear.as_str(), "auto_clear");
    assert_eq!(compact_request_trigger("manual", true), CompactTrigger::Auto);
}

#[tokio::test]
async fn scheduled_pre_switch_pass_respects_acp_failed_room_guard_unlike_manual_compact() {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use mixdog_agent::boundary::CompactSettings;
    use mixdog_agent::compact::compactor::{CompactorConfig, FreshCompactor, FreshParts, Handoff, HandoffSource};
    use mixdog_agent::compact::summary_schema::minimum_valid_schema_summary;
    use mixdog_agent::env::{Compactor, SummarySpendLog};
    use mixdog_agent::message::Source;
    use mixdog_agent::project::project_for_wire;
    use mixdog_ai::providers::antigravity_cli::PROVIDER_ID as ACP_ANTIGRAVITY;
    use mixdog_ai::providers::antigravity_cli::host::{PROMPT_TEXT_LIMIT, fresh_prompt_text_bytes};
    use mixdog_protocol::ProviderId;

    const CONCISE_SUMMARY: &str = "## Goal\n- OK599\n## Constraints\n- b\n## User Messages\n- c\n## Progress\n- d\n## Key Decisions\n- e\n## Next Steps\n- f\n## Critical Context\n- g\n## Relevant Files\n- h";

    struct NoMedia;
    impl mixdog_agent::compact::estimate::MediaMeter for NoMedia {
        fn part(&self, part: &mixdog_core_api::domain::provider::ContentPart) -> mixdog_agent::compact::estimate::PartMeter {
            panic!("unexpected media part: {part:?}")
        }
    }
    impl mixdog_agent::compact::pressure::ImageIdentities for NoMedia {
        fn images(&self, _: &AgentMessage) -> Vec<mixdog_agent::compact::pressure::ImageDescriptor> {
            Vec::new()
        }
    }
    #[async_trait]
    impl mixdog_agent::compact::fresh::AttachmentSeam for NoMedia {
        async fn reference_media(&self, message: &AgentMessage) -> AgentMessage {
            message.clone()
        }
        fn has_referencable_media(&self, _: &AgentMessage) -> bool {
            false
        }
        fn attachment_tokens(&self, _: &AgentMessage) -> u64 {
            0
        }
    }
    impl mixdog_agent::compact::dropped::Redactor for NoMedia {
        fn redact(&self, rows: Vec<Value>) -> Vec<Value> {
            rows
        }
    }
    impl mixdog_protocol::message_class::user_text::Blobs for NoMedia {
        fn text_within(&self, _: &str, _: u64) -> Result<Option<String>, mixdog_protocol::message_class::user_text::ReadError> {
            Ok(None)
        }
    }
    #[async_trait]
    impl BlobReads for NoMedia {
        async fn read_with(&self, work: mixdog_agent::compact::blob_reads::StoreWork) -> Result<(), mixdog_agent::compact::blob_reads::StoreUnavailable> {
            work(self);
            Ok(())
        }
    }
    #[async_trait]
    impl ContextWorld for NoMedia {
        async fn snapshot(&self, _: Option<&ThreadId>) -> Result<Option<ContextSnapshot>, CoreError> {
            Ok(None)
        }
        fn lowering(
            &self,
            _: &ThreadId,
            _: &str,
        ) -> (Arc<dyn mixdog_agent::compact::estimate::MediaMeter>, Arc<dyn mixdog_agent::compact::pressure::ImageIdentities>) {
            (Arc::new(NoMedia), Arc::new(NoMedia))
        }
    }
    impl ContextStatusCache for NoMedia {
        fn invalidate(&self, _: &ThreadId) {}
    }
    impl Clock for NoMedia {
        fn now_ms(&self) -> i64 {
            1_700_000_000_000
        }
    }
    #[async_trait]
    impl ConfigSeams for NoMedia {
        fn hidden_agent(&self, _: Option<&str>) -> bool {
            false
        }
        fn synced_compaction(&self, _: &Header, _: bool) -> Option<Value> {
            None
        }
        fn route_config(&self, _: &Header) -> mixdog_app_protocol::v2::thread::ThreadRoute {
            Default::default()
        }
        fn settings_changes(&self, _: &ThreadId) -> Option<mixdog_core_session::session::turn_ops::SettingsFeed> {
            None
        }
        fn run_settings(&self, _: &ThreadId, header: &Header) -> super::super::assemble::RunSettings {
            let compaction = header.get("compaction").and_then(Value::as_object).cloned().unwrap_or_default();
            let (precompute, idle_precompute) = mixdog_agent::compact::settings::precompute_switches(&compaction, false);
            super::super::assemble::RunSettings {
                hidden_agent: false,
                agent_mode: false,
                limits: None,
                compact: Some(CompactSettings {
                    auto: false,
                    precompute,
                    idle_precompute,
                    context_window: header.get("contextWindow").and_then(Value::as_u64),
                    token_calibration: 1.0,
                    ..Default::default()
                }),
                escalated_max_output_tokens: None,
                read_body_required: false,
                vision: None,
                effort: None,
                step_auto_effort: None,
                text_only: None,
                attachments: None,
                file_text: None,
                model_max_output_tokens: None,
                auto_clear: None,
            }
        }
        fn stored_instruction_files(&self) -> Option<Value> {
            None
        }
        fn response_language(&self) -> Option<(String, String)> {
            None
        }
    }

    struct Hooks(Arc<Mutex<Vec<String>>>);
    #[async_trait]
    impl CompactHooks for Hooks {
        async fn pre(&self, _: &ThreadId, trigger: &str) {
            self.0.lock().unwrap().push(trigger.to_owned());
        }
        async fn post(&self, _: &ThreadId, _: &str) {}
    }

    struct Transcript {
        header: Header,
        rows: Mutex<Vec<(ItemId, Value)>>,
        commits: AtomicUsize,
    }
    #[async_trait]
    impl PassTranscript for Transcript {
        async fn context(&self, _: &ThreadId) -> Result<Vec<(ItemId, Value)>, CoreError> {
            Ok(self.rows.lock().unwrap().clone())
        }
        async fn commit(
            &self,
            _: &ThreadId,
            _: Vec<ItemId>,
            compaction: Compaction,
            header: CompactionHeader,
            _: &Cancel,
        ) -> Result<CompactionCommit, CoreError> {
            let _ = header(&self.header, &[]);
            *self.rows.lock().unwrap() = compaction.replacement;
            self.commits.fetch_add(1, Ordering::SeqCst);
            Ok(CompactionCommit::Applied)
        }
    }

    struct TrackedHandoff {
        triggered: bool,
        replies: Arc<Mutex<VecDeque<String>>>,
        calls: Arc<AtomicUsize>,
        failed_room: Arc<Mutex<Option<usize>>>,
        prep: Arc<mixdog_agent::compact::prep::SummaryPrep>,
        /// Summaries written ahead on the warm fork.
        prepared: Arc<AtomicUsize>,
    }
    #[async_trait]
    impl HandoffSource for TrackedHandoff {
        fn minimum_handoff_text(&self) -> Option<String> {
            Some(minimum_valid_schema_summary())
        }
        fn acp_handoff_room_floor(&self) -> Option<usize> {
            self.failed_room.lock().unwrap().map(|room| room.saturating_add(1))
        }
        fn record_acp_handoff_overflow(&self, available_room_bytes: usize) {
            let mut slot = self.failed_room.lock().unwrap();
            *slot = Some(slot.map_or(available_room_bytes, |prev| prev.max(available_room_bytes)));
        }
        fn clear_acp_handoff_overflow(&self) {
            *self.failed_room.lock().unwrap() = None;
        }
        fn triggered(&self, _: u64) -> bool {
            self.triggered
        }
        async fn handoff(&self, _: &[AgentMessage], _: u64, _: Option<&SummarySpendLog>) -> Result<Handoff, CompactError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let text = self.replies.lock().unwrap().pop_front().expect("scripted handoff reply");
            Ok(Handoff { text, usage: None, input_excludes_cache: false, summary_ms: 1.0, route: None })
        }
        fn summary_prep(&self) -> Option<Arc<mixdog_agent::compact::prep::SummaryPrep>> {
            Some(self.prep.clone())
        }
        fn can_prepare(&self) -> Result<(), &'static str> {
            Ok(())
        }
        fn pinned(&self) -> Option<Arc<dyn HandoffSource>> {
            Some(Arc::new(TrackedHandoff {
                triggered: self.triggered,
                replies: self.replies.clone(),
                calls: self.calls.clone(),
                failed_room: self.failed_room.clone(),
                prep: self.prep.clone(),
                prepared: self.prepared.clone(),
            }))
        }
        async fn prepared_handoff(&self, _: &[AgentMessage], _: u64, _: Option<&SummarySpendLog>) -> Option<Result<Handoff, CompactError>> {
            self.prepared.fetch_add(1, Ordering::SeqCst);
            let text = self.replies.lock().unwrap().pop_front().expect("scripted prepared reply");
            Some(Ok(Handoff { text, usage: None, input_excludes_cache: false, summary_ms: 1.0, route: None }))
        }
    }

    struct Compactors {
        replies: Arc<Mutex<VecDeque<String>>>,
        calls: Arc<AtomicUsize>,
        failed_room: Arc<Mutex<Option<usize>>>,
        prep: Arc<mixdog_agent::compact::prep::SummaryPrep>,
        prepared: Arc<AtomicUsize>,
    }
    #[async_trait]
    impl CompactorSource for Compactors {
        async fn compactor(&self, _: &ThreadId, header: &Header, _: &[Value], input: CompactorInput) -> Option<Arc<dyn Compactor>> {
            let provider = header.get("provider").and_then(Value::as_str).unwrap_or_default();
            let triggered = header.get("compaction").and_then(|c| c.get("conversationThresholdTokens")).and_then(Value::as_u64) == Some(1);
            let window = input.settings.context_window.unwrap_or(1_048_576);
            Some(Arc::new(FreshCompactor {
                parts: Arc::new(FreshParts {
                    media: Arc::new(NoMedia),
                    replay_owner: ProviderId::from(provider),
                    rows: input.rows,
                    archive: input.archive,
                    attachments: Arc::new(NoMedia),
                    redactor: Arc::new(NoMedia),
                    blobs: input.blobs,
                    skills: None,
                    file_restore: None,
                }),
                triggers: None,
                summary: Some(Arc::new(TrackedHandoff {
                    triggered,
                    replies: self.replies.clone(),
                    calls: self.calls.clone(),
                    failed_room: self.failed_room.clone(),
                    prep: self.prep.clone(),
                    prepared: self.prepared.clone(),
                })),
                config: CompactorConfig { context_window: window, max_budget_tokens: window, ..CompactorConfig::default() },
            }))
        }
    }

    let data = tempfile::tempdir().expect("data dir");
    let tokens = mixdog_rt::testing::tokens();
    let replies = Arc::new(Mutex::new(VecDeque::new()));
    let calls = Arc::new(AtomicUsize::new(0));
    let failed_room = Arc::new(Mutex::new(None));
    let prepared = Arc::new(AtomicUsize::new(0));
    let hook_triggers = Arc::new(Mutex::new(Vec::new()));
    let late = Arc::new(super::super::compose_parts::LateDirectory::default());
    let host = HostManualCompaction::new(ManualParts {
        world: Arc::new(NoMedia),
        threads: Arc::new(super::super::compose_parts::LateThreads(late.clone())),
        config: Arc::new(NoMedia),
        compactors: Arc::new(Compactors {
            replies: replies.clone(),
            calls: calls.clone(),
            failed_room: failed_room.clone(),
            prep: Arc::default(),
            prepared: prepared.clone(),
        }),
        directory: late,
        hooks: Arc::new(Hooks(hook_triggers.clone())),
        gauge: Arc::new(NoMedia),
        clock: Arc::new(NoMedia),
        recover: Arc::new(|_| {}),
        io: ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
        data_dir: data.path().to_path_buf(),
        blobs: Arc::new(NoMedia),
        reuses: Arc::default(),
    });

    let thread = ThreadId::from("sess_pre_switch");
    let cancel = Cancel::default();
    let older_user = format!("이전 대화: {}", "기록".repeat(2_000));
    let older_assistant = format!("이전 응답: {}", "완료".repeat(2_000));
    let base_latest = "요청: ".to_owned();
    let make_header = |provider: &str, force_threshold: bool| -> Header {
        let mut h = json!({ "provider": provider, "model": "m", "contextWindow": 1_048_576 }).as_object().cloned().unwrap();
        if force_threshold {
            h.insert("compaction".into(), json!({ "conversationThresholdTokens": 1 }));
        }
        h
    };
    let make_rows = |latest: &str| -> Vec<(ItemId, Value)> {
        vec![
            (ItemId::from("u1".to_owned()), json!({ "role": "user", "content": older_user })),
            (ItemId::from("a1".to_owned()), json!({ "role": "assistant", "content": older_assistant })),
            (ItemId::from("u2".to_owned()), json!({ "role": "user", "content": latest })),
        ]
    };
    let make_snapshot = |header: Header, rows: &[(ItemId, Value)]| -> ContextSnapshot {
        let provider = header["provider"].as_str().unwrap().to_owned();
        let raw_rows: Vec<Value> = rows.iter().map(|(_, r)| r.clone()).collect();
        let messages = super::super::factory::session_messages(&header, &raw_rows).unwrap();
        ContextSnapshot {
            header,
            replay_owner: ProviderId::from(provider.as_str()),
            provider,
            model: "m".to_owned(),
            context_window: json!(1_048_576),
            model_window: None,
            cwd: Value::Null,
            mode: Value::Null,
            messages,
            active: true,
            request_native: Vec::new(),
            request_defined: Vec::new(),
            session_defined: Vec::new(),
            agent_mode: false,
            annotations: HashMap::new(),
            media: Arc::new(NoMedia),
            images: Arc::new(NoMedia),
            rows: Arc::new(super::super::context_world::StoredBodies),
        }
    };

    let probe_header = make_header(ACP_ANTIGRAVITY, false);
    let probe_rows = make_rows(&base_latest);
    let probe_tx = Transcript { header: probe_header.clone(), rows: Mutex::new(probe_rows.clone()), commits: AtomicUsize::new(0) };
    replies.lock().unwrap().push_back(CONCISE_SUMMARY.to_owned());
    let probe_res = host.pass(&thread, "manual", false, true, make_snapshot(probe_header, &probe_rows), &probe_tx, &cancel).await.unwrap().unwrap();
    assert_eq!(probe_res["changed"], json!(true));
    let probe_msgs: Vec<_> = probe_tx.rows.lock().unwrap().iter().map(|(_, r)| message_of(r).unwrap()).collect();
    let base_header_bytes = fresh_prompt_text_bytes(&project_for_wire(&probe_msgs)) - (2 + CONCISE_SUMMARY.len());
    calls.store(0, Ordering::SeqCst);
    hook_triggers.lock().unwrap().clear();

    let tight_prompt = format!("{base_latest}{}", "x".repeat(PROMPT_TEXT_LIMIT - 180 - base_header_bytes));
    let overflowing_summary = format!("{CONCISE_SUMMARY}\n- {}", "y".repeat(300));
    let tight_rows = make_rows(&tight_prompt);

    // Scheduled pre-switch pass (trigger = "manual", require_reduction = false, summarize = false) on old ACP route
    // respects the armed 180B room floor with zero summary calls while keeping hook name "manual".
    *failed_room.lock().unwrap() = Some(180);
    replies.lock().unwrap().push_back(overflowing_summary);
    let acp_header = make_header(ACP_ANTIGRAVITY, false);
    let pre_switch_tx = Transcript { header: acp_header.clone(), rows: Mutex::new(tight_rows.clone()), commits: AtomicUsize::new(0) };
    let pre_switch_res =
        host.pass(&thread, "manual", false, false, make_snapshot(acp_header.clone(), &tight_rows), &pre_switch_tx, &cancel).await.unwrap().unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 0, "scheduled pre-switch pass must respect ACP failed-room guard");
    assert_eq!(pre_switch_res["changed"], json!(false));
    assert_eq!(pre_switch_tx.commits.load(Ordering::SeqCst), 0);
    assert_eq!(*failed_room.lock().unwrap(), Some(180));
    assert_eq!(*hook_triggers.lock().unwrap(), ["manual"]);

    // Non-ACP route with the same scheduled pass (summarize = false) and armed room floor is unaffected.
    let non_acp_header = make_header("anthropic", true);
    let non_acp_tx = Transcript { header: non_acp_header.clone(), rows: Mutex::new(tight_rows.clone()), commits: AtomicUsize::new(0) };
    let non_acp_res = host.pass(&thread, "manual", false, false, make_snapshot(non_acp_header, &tight_rows), &non_acp_tx, &cancel).await.unwrap().unwrap();
    assert_eq!(non_acp_res["changed"], json!(true));
    assert_eq!(non_acp_tx.commits.load(Ordering::SeqCst), 1);
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // Explicit manual /compact (trigger = "manual", summarize = true) stays allowed on the same tight ACP thread,
    // emits no active-turn continuation, commits under 150k bytes, and clears the marker.
    *failed_room.lock().unwrap() = Some(180);
    replies.lock().unwrap().push_back(CONCISE_SUMMARY.to_owned());
    let manual_tx = Transcript { header: acp_header.clone(), rows: Mutex::new(tight_rows.clone()), commits: AtomicUsize::new(0) };
    let manual_res = host.pass(&thread, "manual", false, true, make_snapshot(acp_header, &tight_rows), &manual_tx, &cancel).await.unwrap().unwrap();
    assert_eq!(manual_res["changed"], json!(true), "explicit manual /compact must stay allowed: {manual_res}");
    assert_eq!(manual_res["freshContext"], json!(true));
    assert_eq!(manual_tx.commits.load(Ordering::SeqCst), 1);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(*failed_room.lock().unwrap(), None);
    let after_msgs: Vec<_> = manual_tx.rows.lock().unwrap().iter().map(|(_, r)| message_of(r).unwrap()).collect();
    assert!(after_msgs.iter().any(|m| m.text().contains("OK599")));
    assert!(after_msgs.iter().all(|m| m.source != Some(Source::ActiveTurnContinuation)));
    assert!(fresh_prompt_text_bytes(&project_for_wire(&after_msgs)) <= PROMPT_TEXT_LIMIT);

    // The idle thread's summary is written ahead and held: nothing is committed until the auto-clear at the next send swaps
    // it in, with no summary request of its own, and its result says a held summary was used. Off by default: on here.
    let mut idle_header = make_header("anthropic", true);
    idle_header.insert("compaction".into(), json!({ "conversationThresholdTokens": 1, "idlePrecompute": true }));
    let mut idle_rows = make_rows(&base_latest);
    // What the summary stands for: the user's own words stay.
    idle_rows[1].1["content"] = json!("완료".repeat(6_000));
    let idle_tx = Transcript { header: idle_header.clone(), rows: Mutex::new(idle_rows.clone()), commits: AtomicUsize::new(0) };
    replies.lock().unwrap().push_back(CONCISE_SUMMARY.replace("OK599", "IDLE42"));
    host.prepare_idle_on(&thread, make_snapshot(idle_header.clone(), &idle_rows), &idle_tx, &|| false).await;
    assert_eq!(prepared.load(Ordering::SeqCst), 0, "a turn began while it was built: no fork is sent");
    host.prepare_idle_on(&thread, make_snapshot(idle_header.clone(), &idle_rows), &idle_tx, &|| true).await;
    assert_eq!(idle_tx.commits.load(Ordering::SeqCst), 0, "nothing is applied while the thread sits idle");
    let summaries = calls.load(Ordering::SeqCst);
    let idle_res = host.pass(&thread, "auto_clear", true, false, make_snapshot(idle_header, &idle_rows), &idle_tx, &cancel).await.unwrap().unwrap();
    assert_eq!((idle_res["changed"].clone(), idle_res["preparedSummary"].clone()), (json!(true), json!(true)), "{idle_res}");
    assert_eq!(prepared.load(Ordering::SeqCst), 1);
    assert_eq!(calls.load(Ordering::SeqCst), summaries, "the swap sends no summary request");
    let swapped: Vec<_> = idle_tx.rows.lock().unwrap().iter().map(|(_, r)| message_of(r).unwrap()).collect();
    assert!(swapped.iter().any(|m| m.text().contains("IDLE42")), "the held summary is the compaction's");
}
