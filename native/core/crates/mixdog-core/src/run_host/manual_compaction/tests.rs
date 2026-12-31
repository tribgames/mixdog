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

#[tokio::test]
async fn scheduled_pre_switch_pass_respects_acp_failed_room_guard_unlike_manual_compact() {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use mixdog_agent::boundary::CompactSettings;
    use mixdog_agent::compact::compactor::{CompactorConfig, FreshCompactor, FreshParts, Handoff, HandoffSource, Work};
    use mixdog_agent::compact::kept::Kept;
    use mixdog_agent::env::Compactor;
    use mixdog_agent::message::Source;
    use mixdog_agent::project::project_for_wire;
    use mixdog_ai::providers::antigravity_cli::PROVIDER_ID as ACP_ANTIGRAVITY;
    use mixdog_ai::providers::antigravity_cli::host::{PROMPT_TEXT_LIMIT, fresh_prompt_text_bytes};
    use mixdog_protocol::ProviderId;

    const CONCISE_NOTE: &str = "OK599";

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
        booked: Mutex<Header>,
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
            *self.booked.lock().unwrap() = header(&self.header, &[]).set;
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
        /// Notes written ahead on the warm fork.
        prepared: Arc<AtomicUsize>,
    }
    #[async_trait]
    impl HandoffSource for TrackedHandoff {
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
        async fn write(&self, work: Work<'_>) -> Result<Handoff, CompactError> {
            let mut kept = work.previous.clone();
            let recaps: u64 = kept.recaps.iter().map(|held| mixdog_js::token_estimate::estimate_tokens(&held.recap.text)).sum();
            if recaps > work.shares.recaps_most(0) {
                kept.recaps.clear();
                kept.running.history = "merged".into();
            }
            if work.note {
                if work.forked_only { &self.prepared } else { &self.calls }.fetch_add(1, Ordering::SeqCst);
                kept.note = self.replies.lock().unwrap().pop_front().expect("scripted note");
            }
            // By a route whose input counts its cache.
            if work.note
                && work.forked_only
                && let Some(spent) = work.spent
            {
                spent.push(SummarySpend {
                    usage: mixdog_core_api::domain::provider::Usage { input_tokens: 100, output_tokens: 7, cache_read_tokens: 60, ..Default::default() },
                    input_excludes_cache: false,
                    route: None,
                    fast: false,
                    effort: None,
                    response_model: None,
                    cache_strategy: None,
                    duration_ms: None,
                });
            }
            Ok(Handoff { kept, failed: false, covers: None, usage: None, input_excludes_cache: false, summary_ms: 1.0, route: None })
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
                    recaps: None,
                    ids: None,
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
    let prep: Arc<mixdog_agent::compact::prep::SummaryPrep> = Arc::default();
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
            prep: prep.clone(),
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
    let older_user = format!("이전 대화: {}", "기록".repeat(10_000));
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
    let probe_tx = Transcript { header: probe_header.clone(), rows: Mutex::new(probe_rows.clone()), commits: AtomicUsize::new(0), booked: Mutex::default() };
    replies.lock().unwrap().push_back(CONCISE_NOTE.to_owned());
    let probe_res = host.pass(&thread, "manual", false, true, make_snapshot(probe_header, &probe_rows), &probe_tx, &cancel).await.unwrap().unwrap();
    assert_eq!(probe_res["changed"], json!(true));
    let probe_msgs: Vec<_> = probe_tx.rows.lock().unwrap().iter().map(|(_, r)| message_of(r).unwrap()).collect();
    let base_header_bytes =
        fresh_prompt_text_bytes(&project_for_wire(&probe_msgs)) - (2 + Kept { note: CONCISE_NOTE.to_owned(), ..Kept::default() }.render().len());
    calls.store(0, Ordering::SeqCst);
    hook_triggers.lock().unwrap().clear();

    let tight_prompt = format!("{base_latest}{}", "x".repeat(PROMPT_TEXT_LIMIT - 180 - base_header_bytes));
    let overflowing_note = format!("{CONCISE_NOTE}\n- {}", "y".repeat(300));
    let tight_rows = make_rows(&tight_prompt);

    // Scheduled pre-switch pass (trigger = "manual", require_reduction = false, summarize = false) on old ACP route
    // respects the armed 180B room floor with zero summary calls while keeping hook name "manual".
    *failed_room.lock().unwrap() = Some(180);
    replies.lock().unwrap().push_back(overflowing_note);
    let acp_header = make_header(ACP_ANTIGRAVITY, false);
    let pre_switch_tx = Transcript { header: acp_header.clone(), rows: Mutex::new(tight_rows.clone()), commits: AtomicUsize::new(0), booked: Mutex::default() };
    let pre_switch_res =
        host.pass(&thread, "manual", false, false, make_snapshot(acp_header.clone(), &tight_rows), &pre_switch_tx, &cancel).await.unwrap().unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 0, "scheduled pre-switch pass must respect ACP failed-room guard");
    assert_eq!(pre_switch_res["changed"], json!(false));
    assert_eq!(pre_switch_tx.commits.load(Ordering::SeqCst), 0);
    assert_eq!(*failed_room.lock().unwrap(), Some(180));
    assert_eq!(*hook_triggers.lock().unwrap(), ["manual"]);

    // Non-ACP route with the same scheduled pass (summarize = false) and armed room floor is unaffected.
    let non_acp_header = make_header("anthropic", true);
    let non_acp_tx =
        Transcript { header: non_acp_header.clone(), rows: Mutex::new(tight_rows.clone()), commits: AtomicUsize::new(0), booked: Mutex::default() };
    let non_acp_res = host.pass(&thread, "manual", false, false, make_snapshot(non_acp_header, &tight_rows), &non_acp_tx, &cancel).await.unwrap().unwrap();
    assert_eq!(non_acp_res["changed"], json!(true));
    assert_eq!(non_acp_tx.commits.load(Ordering::SeqCst), 1);
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // Explicit manual /compact (trigger = "manual", summarize = true) stays allowed on the same tight ACP thread,
    // emits no active-turn continuation, commits under 150k bytes, and clears the marker.
    *failed_room.lock().unwrap() = Some(180);
    replies.lock().unwrap().push_back(CONCISE_NOTE.to_owned());
    let manual_tx = Transcript { header: acp_header.clone(), rows: Mutex::new(tight_rows.clone()), commits: AtomicUsize::new(0), booked: Mutex::default() };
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
    let idle_rows = make_rows(&base_latest);
    let idle_tx = Transcript { header: idle_header.clone(), rows: Mutex::new(idle_rows.clone()), commits: AtomicUsize::new(0), booked: Mutex::default() };
    replies.lock().unwrap().push_back("IDLE42".to_owned());
    host.prepare_idle_on(&thread, make_snapshot(idle_header.clone(), &idle_rows), &idle_tx, &|| false).await;
    assert_eq!(prepared.load(Ordering::SeqCst), 0, "a turn began while it was built: no fork is sent");
    host.prepare_idle_on(&thread, make_snapshot(idle_header.clone(), &idle_rows), &idle_tx, &|| true).await;
    assert_eq!(idle_tx.commits.load(Ordering::SeqCst), 0, "nothing is applied while the thread sits idle");
    let summaries = calls.load(Ordering::SeqCst);
    let idle_res = host.pass(&thread, "auto_clear", true, false, make_snapshot(idle_header, &idle_rows), &idle_tx, &cancel).await.unwrap().unwrap();
    assert_eq!((idle_res["changed"].clone(), idle_res["preparedSummary"].clone()), (json!(true), json!(true)), "{idle_res}");
    assert_eq!(prepared.load(Ordering::SeqCst), 1);
    assert_eq!(calls.load(Ordering::SeqCst), summaries, "the swap sends no summary request");
    let booked = idle_tx.booked.lock().unwrap().clone();
    let total = |key: &str| booked.get(key).and_then(Value::as_f64);
    assert_eq!(
        ["totalInputTokens", "totalCachedReadTokens", "totalUncachedInputTokens", "totalOutputTokens"].map(total),
        [Some(40.0), Some(60.0), Some(40.0), Some(7.0)],
        "what the idle preparation cost, as the conversation's provider counts"
    );
    let swapped: Vec<_> = idle_tx.rows.lock().unwrap().iter().map(|(_, r)| message_of(r).unwrap()).collect();
    assert!(swapped.iter().any(|m| m.text().contains("IDLE42")), "the held summary is the compaction's");

    // Parts of the size a larger window gave them are merged down, on the user's command and before a switch of the model; what
    // cannot fit even then is refused with no request sent.
    use mixdog_agent::compact::kept::Held;
    use mixdog_agent::compact::recap::Recap;
    use mixdog_agent::compact::running::RunningSummary;
    let recap =
        |n: usize| Recap { first: format!("f{n}"), last: format!("l{n}"), element: "k".into(), category: "fact".into(), text: "it was done ".repeat(660) };
    let full = Kept {
        running: RunningSummary { rules: Vec::new(), history: "what was merged ".repeat(1_300) },
        recaps: (0..10).map(|n| Held { recap: recap(n), unread: Vec::new(), unmade: Vec::new() }).collect(),
        note: "found out ".repeat(600),
        apart: 0,
    };
    let summary = mixdog_agent::message_row::row_of(&full.message("A previous model worked on this.\nmessages=9 sha256=ab roles=user:9"));
    let rows_with = |latest: String| {
        let mut rows = make_rows(&latest);
        rows[0].1 = summary.clone();
        rows
    };
    // In a window with room for them they stand, and their merge is started once the compaction is stored; not on a route the
    // session is about to leave.
    for (pick, merges) in [
        (None, true),
        (Some(json!({ "provider": "anthropic", "model": "m", "effort": "high" })), true),
        (Some(json!({ "provider": "openai", "model": "m" })), false),
        (Some(json!({ "provider": "anthropic", "model": "m", "account": "other" })), false),
    ] {
        let mut large_header = make_header("anthropic", true);
        large_header.extend(pick.clone().map(|pick| ("pendingRoute".to_owned(), pick)));
        let rows = rows_with("and this".to_owned());
        let snapshot = make_snapshot(large_header.clone(), &rows);
        let tx = Transcript { header: large_header, rows: Mutex::new(rows), commits: AtomicUsize::new(0), booked: Mutex::default() };
        replies.lock().unwrap().push_back("LARGE".to_owned());
        assert!(!prep.holds());
        let result = host.pass(&thread, "manual", false, true, snapshot, &tx, &cancel).await.unwrap().unwrap();
        assert_eq!((result["changed"].clone(), prep.holds()), (json!(true), merges), "{pick:?}: {result}");
        let stood = tx.rows.lock().unwrap().iter().map(|(_, row)| message_of(row).unwrap()).any(|m| Kept::of(&m).recaps.len() == 10);
        assert!(stood, "unmerged");
        prep.cancel(thread.as_str(), "closed");
    }

    let mut small_header = make_header("anthropic", false);
    small_header.insert("contextWindow".into(), json!(32_000));
    for summarize in [true, false] {
        for (latest, fits) in [("and this".to_owned(), true), ("word ".repeat(40_000), false)] {
            let rows = rows_with(latest);
            let mut snapshot = make_snapshot(small_header.clone(), &rows);
            snapshot.context_window = json!(32_000);
            let tx = Transcript { header: small_header.clone(), rows: Mutex::new(rows), commits: AtomicUsize::new(0), booked: Mutex::default() };
            let sent = calls.load(Ordering::SeqCst);
            replies.lock().unwrap().clear();
            replies.lock().unwrap().push_back("SMALL".to_owned());
            let result = host.pass(&thread, "manual", false, summarize, snapshot, &tx, &cancel).await.unwrap().unwrap();
            assert_eq!(result["changed"], json!(fits), "summarize {summarize}: {result}");
            assert_eq!((calls.load(Ordering::SeqCst) - sent, tx.commits.load(Ordering::SeqCst)), if fits { (1, 1) } else { (0, 0) });
        }
    }
}
