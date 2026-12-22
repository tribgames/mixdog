//! The no-progress compaction guard.

use super::*;

#[tokio::test]
async fn compaction_guard_stops_consecutive_no_progress_compactions_and_keeps_turn_untouched() {
    use mixdog_agent::limits::COMPACTION_LIMIT_MODEL_NOTICE;
    use mixdog_agent::message::Source;
    use mixdog_core_api::domain::provider::{Content, Role};

    struct OneShotReminderGuards {
        seen_turn_limited: Mutex<Vec<bool>>,
    }

    #[async_trait]
    impl TurnGuards for OneShotReminderGuards {
        fn note_user_wait(&self) {}
        fn saved(&self) -> Option<serde_json::Value> {
            None
        }
        async fn stale_reminder(&self, _: &[ToolCall], _: &[AgentMessage]) -> Option<String> {
            None
        }
        async fn completion_reminder(&self, turn_limited: bool) -> Option<String> {
            let mut seen = self.seen_turn_limited.lock().unwrap();
            let first = seen.is_empty();
            seen.push(turn_limited);
            (first && !turn_limited).then(|| "finish remaining work".to_owned())
        }
    }

    const LIMIT: u32 = 3;

    // Part 1: 4 read-only rounds (with preamble narration before tool calls) + completion reminder + Stop hook.
    // Compactions 1..=3 run and trip a guard of 3; the next request carries the one-shot runtime model
    // instruction once (at a valid position, never as TurnLimit), round 4 stays over trigger with compaction
    // off, tools remain enabled, and both completion reminders and Stop hooks still fire.
    {
        let mut attempts = Vec::new();
        for round in 0..4 {
            attempts.push(turn(vec![
                text(&format!("inspecting round {round}")),
                call(&format!("r{round}c1"), "echo", json!({"r": round, "n": 1})),
                call(&format!("r{round}c2"), "echo", json!({"r": round, "n": 2})),
                call(&format!("r{round}c3"), "echo", json!({"r": round, "n": 3})),
                call(&format!("r{round}c4"), "echo", json!({"r": round, "n": 4})),
                done(StopReason::ToolUse),
            ]));
        }
        attempts.push(turn(vec![text("draft"), done(StopReason::EndTurn)]));
        attempts.push(turn(vec![text("checked"), done(StopReason::EndTurn)]));
        attempts.push(turn(vec![text("final"), done(StopReason::EndTurn)]));

        let mut h = Harness::new(attempts);
        let compactor = Arc::new(Compactor100::default());
        h.compactor = Some(compactor.clone());
        let hook = Arc::new(StopHook::new(1, "verify output"));
        h.hooks = Some(hook.clone());
        let guards = Arc::new(OneShotReminderGuards { seen_turn_limited: Mutex::new(Vec::new()) });
        let mut cfg = config();
        cfg.compact =
            Some(CompactSettings { auto: true, context_window: Some(1_000), auto_limit: Some(600), token_calibration: 1.0, ..CompactSettings::default() });
        let messages: Vec<AgentMessage> = (0..7).map(|i| AgentMessage::user(format!("m{i}"))).collect();
        let mut env = h.run_env();
        env.guards = guards.clone();
        let run = Run::new(
            env,
            h.cancel.clone(),
            h.provider.clone() as Arc<dyn ProviderAdapter>,
            ToolSet::with_builtins(vec![Echo::tool()], vec!["echo".into()]),
            h.tool_env(),
            cfg,
            messages,
            RunCarry::default(),
        )
        .with_compaction_limit(LIMIT);
        let output = finish(run).await;

        assert_eq!(compactor.requests.lock().unwrap().len(), LIMIT as usize);
        let notices: Vec<_> = h
            .observer
            .events()
            .into_iter()
            .filter_map(|event| match event {
                RunEvent::Stage(Stage::CodedNotice { notice, .. }) if notice.code == "compaction-limit-reached" => Some(notice),
                _ => None,
            })
            .collect();
        assert_eq!(notices.len(), 1, "expected exactly one compaction-limit-reached notice: {notices:?}");
        assert_eq!(notices[0].params.get("reason").map(String::as_str), Some("no_progress"));
        assert_eq!(notices[0].params.get("count").map(String::as_str), Some(LIMIT.to_string()).as_deref());
        assert_eq!(notices[0].params.get("limit").map(String::as_str), Some(LIMIT.to_string()).as_deref());
        let requests = h.provider.requests();
        assert!(requests.iter().all(|req| req.options.tool_choice.is_none()), "guard must never force tool_choice=none");
        assert!(requests.iter().all(|req| !req.tools.is_empty()), "guard must leave tools enabled");
        assert!(!output.transcript.iter().any(|m| m.source == Some(Source::TurnLimit)), "guard must never inject a TurnLimit message");
        let model_notices: Vec<_> = output.transcript.iter().filter(|m| m.text().contains(COMPACTION_LIMIT_MODEL_NOTICE)).collect();
        assert_eq!(model_notices.len(), 1, "expected exactly one advisory model notice in transcript: {model_notices:?}");
        assert_eq!(model_notices[0].role(), Role::User);
        assert_eq!(model_notices[0].source, Some(Source::Hook));
        assert!(
            !mixdog_agent::project::is_actual_user_instruction(model_notices[0]),
            "advisory notice must be classified as runtime text, never a user instruction"
        );
        let notice_positions = |req: &ModelRequest| -> Vec<usize> {
            req.messages
                .iter()
                .enumerate()
                .filter_map(|(idx, m)| match &m.content {
                    Content::Text(text) if text.contains(COMPACTION_LIMIT_MODEL_NOTICE) => Some(idx),
                    _ => None,
                })
                .collect()
        };
        assert!(notice_positions(&requests[0]).is_empty(), "must not inject before compaction limit is reached");
        assert!(notice_positions(&requests[1]).is_empty(), "must not inject before compaction limit is reached");
        let first_after_trip = notice_positions(&requests[2]);
        assert_eq!(first_after_trip.len(), 1, "first request after trip must carry the advisory notice once");
        let notice_idx = first_after_trip[0];
        assert_eq!(notice_idx, requests[2].messages.len() - 1, "advisory notice must land at the tail before the next request");
        assert_eq!(requests[2].messages[notice_idx].role, Role::User);
        if let Content::Text(text) = &requests[2].messages[notice_idx].content {
            assert!(text.contains("<mixdog-runtime kind=\"runtime-control\">"), "wire request must envelope advisory notice as runtime-control: {text}");
        }
        assert!(
            notice_idx == 0 || !(requests[2].messages[notice_idx - 1].role == Role::Assistant && !requests[2].messages[notice_idx - 1].tool_calls.is_empty()),
            "advisory notice must never sit between an assistant tool call and its results"
        );
        for (idx, req) in requests.iter().enumerate().skip(3) {
            assert_eq!(notice_positions(req).len(), 1, "request {idx} must not receive a duplicate advisory notice");
        }
        assert_eq!(output.response.history_content.as_deref(), Some("final"));
        assert_eq!(*guards.seen_turn_limited.lock().unwrap(), vec![false, false, false]);
        assert_eq!(*hook.settled.lock().unwrap(), vec![true, false]);
    }

    // Part 2: Once tripped, reactive overflow compaction is also off — ContextOverflow surfaces directly.
    {
        let mut attempts = Vec::new();
        for round in 0..LIMIT {
            attempts.push(turn(vec![
                call(&format!("o{round}c1"), "echo", json!({"r": round, "n": 1})),
                call(&format!("o{round}c2"), "echo", json!({"r": round, "n": 2})),
                call(&format!("o{round}c3"), "echo", json!({"r": round, "n": 3})),
                call(&format!("o{round}c4"), "echo", json!({"r": round, "n": 4})),
                done(StopReason::ToolUse),
            ]));
        }
        attempts.push(Attempt::Reject(ProviderError::new(ErrorKind::ContextOverflow, DeliveryState::Accepted)));

        let mut h = Harness::new(attempts);
        let compactor = Arc::new(Compactor100::default());
        h.compactor = Some(compactor.clone());
        let mut cfg = config();
        cfg.compact =
            Some(CompactSettings { auto: true, context_window: Some(1_000), auto_limit: Some(600), token_calibration: 1.0, ..CompactSettings::default() });
        let messages: Vec<AgentMessage> = (0..7).map(|i| AgentMessage::user(format!("m{i}"))).collect();

        let failure = h
            .run(cfg, vec![Echo::tool()], messages)
            .with_compaction_limit(LIMIT)
            .run()
            .await
            .expect_err("tripped guard must not run reactive overflow recovery");
        assert!(matches!(failure.error, AgentError::ContextOverflow(_)));
        assert_eq!(compactor.requests.lock().unwrap().len(), LIMIT as usize);
        let notice_count = h
            .observer
            .events()
            .into_iter()
            .filter(|event| matches!(event, RunEvent::Stage(Stage::CodedNotice { notice, .. }) if notice.code == "compaction-limit-reached"))
            .count();
        assert_eq!(notice_count, 1);
    }
}

/// Defect caught: a turn that only read files stopped compacting after its third compaction, however
/// long each one had lasted.
#[tokio::test]
async fn compaction_guard_lets_read_only_work_compact_as_often_as_it_needs() {
    use mixdog_agent::limits::{CompactionGuard, DEFAULT_MAX_NO_PROGRESS_COMPACTIONS};

    // A compaction leaves one or two messages of 100 tokens and a round adds two: 700 is reached again after three rounds.
    let compactions = DEFAULT_MAX_NO_PROGRESS_COMPACTIONS as usize + 2;
    let mut attempts: Vec<_> =
        (0..(compactions - 1) * 3).map(|round| turn(vec![call(&format!("c{round}"), "echo", json!({"n": round})), done(StopReason::ToolUse)])).collect();
    attempts.push(turn(vec![text("findings"), done(StopReason::EndTurn)]));
    let mut h = Harness::new(attempts);
    let compactor = Arc::new(Compactor100::default());
    h.compactor = Some(compactor.clone());
    let mut cfg = config();
    cfg.compact =
        Some(CompactSettings { auto: true, context_window: Some(1_000), auto_limit: Some(700), token_calibration: 1.0, ..CompactSettings::default() });
    let messages: Vec<AgentMessage> = (0..8).map(|i| AgentMessage::user(format!("m{i}"))).collect();
    let guard = CompactionGuard::default();

    let output = finish(h.run(cfg, vec![Echo::tool()], messages).with_compaction_guard(guard.clone())).await;
    assert_eq!(output.response.content, "findings");
    assert_eq!(compactor.requests.lock().unwrap().len(), compactions, "every compaction that lasted three rounds must be followed by the next");
    assert!(!guard.is_stopped());
}

#[tokio::test]
async fn compaction_guard_allows_unbounded_compactions_when_turn_edits_or_answers() {
    struct FailingEdit(ToolSpec);
    #[async_trait]
    impl Tool for FailingEdit {
        fn spec(&self) -> &ToolSpec {
            &self.0
        }
        async fn call(&self, _ctx: &ToolContext, _args: JsonValue) -> ToolOutcome {
            Err(mixdog_core_api::domain::tool::ToolError::new(
                mixdog_core_api::domain::tool::ToolErrorCode::Failed { reason: "edit failed".into() },
                "edit failed",
            ))
        }
    }

    // Part 1: A turn that keeps making succeeded `edit` calls compacts past the default limit with no guard action.
    {
        let mut attempts = Vec::new();
        for round in 0..5 {
            attempts.push(turn(vec![
                call(&format!("e{round}"), "edit", json!({"file_path": "a.txt", "n": round})),
                call(&format!("r{round}c1"), "echo", json!({"r": round, "n": 1})),
                call(&format!("r{round}c2"), "echo", json!({"r": round, "n": 2})),
                call(&format!("r{round}c3"), "echo", json!({"r": round, "n": 3})),
                done(StopReason::ToolUse),
            ]));
        }
        attempts.push(turn(vec![text("all edits done"), done(StopReason::EndTurn)]));

        let mut h = Harness::new(attempts);
        let compactor = Arc::new(Compactor100::default());
        h.compactor = Some(compactor.clone());
        let mut cfg = config();
        cfg.compact =
            Some(CompactSettings { auto: true, context_window: Some(1_000), auto_limit: Some(600), token_calibration: 1.0, ..CompactSettings::default() });
        let messages: Vec<AgentMessage> = (0..7).map(|i| AgentMessage::user(format!("m{i}"))).collect();

        let output = finish(h.run(cfg, vec![Echo::tool(), Echo::named("edit")], messages)).await;
        assert_eq!(output.response.content, "all edits done");
        assert_eq!(compactor.requests.lock().unwrap().len(), 6, "succeeded edits must reset the streak so all 6 pre-send compactions run");
        assert!(!h.observer.events().iter().any(|event| matches!(
            event,
            RunEvent::Stage(Stage::CodedNotice { notice, .. }) if notice.code == "compaction-limit-reached"
        )));
    }

    // Part 2: A failed `edit` call does NOT count as progress — the guard still trips at its limit.
    {
        let mut attempts = Vec::new();
        for round in 0..3 {
            attempts.push(turn(vec![
                call(&format!("fe{round}"), "edit", json!({"file_path": "a.txt", "n": round})),
                call(&format!("fr{round}c1"), "echo", json!({"r": round, "n": 1})),
                call(&format!("fr{round}c2"), "echo", json!({"r": round, "n": 2})),
                call(&format!("fr{round}c3"), "echo", json!({"r": round, "n": 3})),
                done(StopReason::ToolUse),
            ]));
        }
        attempts.push(turn(vec![text("done after failed edits"), done(StopReason::EndTurn)]));

        let mut h = Harness::new(attempts);
        let compactor = Arc::new(Compactor100::default());
        h.compactor = Some(compactor.clone());
        let mut cfg = config();
        cfg.compact =
            Some(CompactSettings { auto: true, context_window: Some(1_000), auto_limit: Some(600), token_calibration: 1.0, ..CompactSettings::default() });
        let messages: Vec<AgentMessage> = (0..7).map(|i| AgentMessage::user(format!("m{i}"))).collect();
        let edit_spec = Echo::named("edit").spec().clone();

        let output = finish(h.run(cfg, vec![Echo::tool(), Arc::new(FailingEdit(edit_spec))], messages).with_compaction_limit(2)).await;
        assert_eq!(output.response.content, "done after failed edits");
        assert_eq!(compactor.requests.lock().unwrap().len(), 2, "failed edits must not reset the guard");
        assert!(h.observer.events().iter().any(|event| matches!(
            event,
            RunEvent::Stage(Stage::CodedNotice { notice, .. }) if notice.code == "compaction-limit-reached"
        )));
    }

    // Part 3: A turn that keeps delivering assistant answers across Stop-hook rounds compacts 5 times (more than the default) without tripping.
    {
        let mut attempts = Vec::new();
        for round in 1..=5 {
            attempts.push(turn(vec![text(&format!("answer round {round}")), done(StopReason::EndTurn)]));
        }
        let mut h = Harness::new(attempts);
        let compactor = Arc::new(Compactor100::default());
        h.compactor = Some(compactor.clone());
        h.hooks = Some(Arc::new(StopHook::new(4, "continue answering")));
        let mut cfg = config();
        cfg.compact =
            Some(CompactSettings { auto: true, context_window: Some(1_000), auto_limit: Some(400), token_calibration: 1.0, ..CompactSettings::default() });
        let messages: Vec<AgentMessage> = (0..5).map(|i| AgentMessage::user(format!("m{i}"))).collect();

        let output = finish(h.run(cfg, vec![Echo::tool()], messages)).await;
        assert_eq!(output.response.content, "answer round 1\n\nanswer round 2\n\nanswer round 3\n\nanswer round 4\n\nanswer round 5");
        assert_eq!(h.provider.requests().len(), 5, "all 5 Stop-hook rounds must run");
        assert_eq!(compactor.requests.lock().unwrap().len(), 5, "delivered answers must reset the guard so all 5 compactions run");
        assert!(!h.observer.events().iter().any(|event| matches!(
            event,
            RunEvent::Stage(Stage::CodedNotice { notice, .. }) if notice.code == "compaction-limit-reached"
        )));
    }
}

/// Defect caught (item 1): native standalone partial text kept across a stalled stream retry
/// (`send.rs` `keep_shown`) failed to reset `CompactionGuard`, while retracted drafts must not reset it.
#[tokio::test]
async fn compaction_guard_resets_on_kept_retry_partial_text_only_when_standalone() {
    // Part 1: Kept standalone partial text on a stalled retry resets the streak (3 compactions run on limit = 2).
    {
        let mut h = Harness::new(vec![
            turn(vec![text("kept partial answer"), Step::Fail(idle_stall(true))]),
            turn(vec![call("c1", "echo", json!({})), done(StopReason::ToolUse)]),
            turn(vec![text("final"), done(StopReason::EndTurn)]),
        ]);
        h.observer = Observer::new(Retracted::Refused);
        Arc::get_mut(&mut h.observer).unwrap().reset_channel = false;
        let compactor = Arc::new(Compactor100::default());
        h.compactor = Some(compactor.clone());
        let mut cfg = config();
        cfg.compact =
            Some(CompactSettings { auto: true, context_window: Some(1_000), auto_limit: Some(300), token_calibration: 1.0, ..CompactSettings::default() });
        let messages: Vec<AgentMessage> = (0..5).map(|i| AgentMessage::user(format!("m{i}"))).collect();

        let output = finish(h.run(cfg, vec![Echo::tool()], messages).with_compaction_limit(2)).await;
        assert_eq!(output.response.content, "final");
        assert!(
            h.sink.committed.lock().unwrap().iter().any(|m| m.text().contains("kept partial answer")),
            "kept partial answer must be committed as an intermediate assistant row"
        );
        assert_eq!(compactor.requests.lock().unwrap().len(), 3, "kept standalone retry partial must reset streak so the 3rd compaction runs");
    }

    // Part 2: Retracted partial text does NOT reset the streak (trips after 2 compactions on limit = 2).
    {
        let mut h = Harness::new(vec![
            turn(vec![text("retracted draft"), Step::Fail(idle_stall(true))]),
            turn(vec![call("c1", "echo", json!({})), done(StopReason::ToolUse)]),
            turn(vec![call("c2", "echo", json!({})), done(StopReason::ToolUse)]),
            turn(vec![text("final"), done(StopReason::EndTurn)]),
        ]);
        let compactor = Arc::new(Compactor100::default());
        h.compactor = Some(compactor.clone());
        let mut cfg = config();
        cfg.compact =
            Some(CompactSettings { auto: true, context_window: Some(1_000), auto_limit: Some(300), token_calibration: 1.0, ..CompactSettings::default() });
        let messages: Vec<AgentMessage> = (0..5).map(|i| AgentMessage::user(format!("m{i}"))).collect();

        let output = finish(h.run(cfg, vec![Echo::tool()], messages).with_compaction_limit(2)).await;
        assert_eq!(output.response.content, "final");
        assert_eq!(compactor.requests.lock().unwrap().len(), 2, "retracted draft must not reset streak");
    }
}

/// Defect caught (item 2): `apply_patch` with `dry_run: true` previously reset `CompactionGuard` as an edit,
/// while a committed-change signal (`uiDiff`) on a tool result was ignored.
#[tokio::test]
async fn compaction_guard_excludes_dry_run_apply_patch_and_counts_ui_diff() {
    struct DiffTool(ToolSpec, Option<String>);
    #[async_trait]
    impl Tool for DiffTool {
        fn spec(&self) -> &ToolSpec {
            &self.0
        }
        async fn call(&self, _: &ToolContext, _: JsonValue) -> ToolOutcome {
            Ok(ToolOutput { parts: vec![ToolPart::Text("ok".into())], meta: self.1.as_ref().map(|diff| json!({ "uiDiff": diff })), ..ToolOutput::default() })
        }
    }

    // Part 1: `apply_patch` with `dry_run: true` does not count as progress (trips at limit = 2).
    {
        let mut h = Harness::new(vec![
            turn(vec![call("c1", "apply_patch", json!({ "patch": "*** Begin Patch", "dry_run": true })), done(StopReason::ToolUse)]),
            turn(vec![call("c2", "apply_patch", json!({ "patch": "*** Begin Patch", "dry_run": true })), done(StopReason::ToolUse)]),
            turn(vec![call("c3", "apply_patch", json!({ "patch": "*** Begin Patch", "dry_run": true })), done(StopReason::ToolUse)]),
            turn(vec![text("done"), done(StopReason::EndTurn)]),
        ]);
        let compactor = Arc::new(Compactor100::default());
        h.compactor = Some(compactor.clone());
        let mut cfg = config();
        cfg.compact =
            Some(CompactSettings { auto: true, context_window: Some(1_000), auto_limit: Some(400), token_calibration: 1.0, ..CompactSettings::default() });
        let messages: Vec<AgentMessage> = (0..5).map(|i| AgentMessage::user(format!("m{i}"))).collect();
        let patch_spec = Echo::named("apply_patch").spec().clone();

        finish(h.run(cfg, vec![Arc::new(DiffTool(patch_spec, None))], messages).with_compaction_limit(2)).await;
        assert_eq!(compactor.requests.lock().unwrap().len(), 2, "dry-run apply_patch must not reset the guard");
        assert!(h.observer.events().iter().any(|event| matches!(
            event,
            RunEvent::Stage(Stage::CodedNotice { notice, .. }) if notice.code == "compaction-limit-reached"
        )));
    }

    // Part 2: A tool result carrying a committed `uiDiff` counts as progress even when not in the name allowlist.
    {
        let mut h = Harness::new(vec![
            turn(vec![call("c1", "custom_writer", json!({})), done(StopReason::ToolUse)]),
            turn(vec![call("c2", "custom_writer", json!({})), done(StopReason::ToolUse)]),
            turn(vec![call("c3", "custom_writer", json!({})), done(StopReason::ToolUse)]),
            turn(vec![text("done"), done(StopReason::EndTurn)]),
        ]);
        let compactor = Arc::new(Compactor100::default());
        h.compactor = Some(compactor.clone());
        let mut cfg = config();
        cfg.compact =
            Some(CompactSettings { auto: true, context_window: Some(1_000), auto_limit: Some(400), token_calibration: 1.0, ..CompactSettings::default() });
        let messages: Vec<AgentMessage> = (0..5).map(|i| AgentMessage::user(format!("m{i}"))).collect();
        let writer_spec = Echo::named("custom_writer").spec().clone();

        finish(h.run(cfg, vec![Arc::new(DiffTool(writer_spec, Some("@@ -1 +1 @@\n-old\n+new".into())))], messages).with_compaction_limit(2)).await;
        assert_eq!(compactor.requests.lock().unwrap().len(), 3, "committed uiDiff must reset the guard past limit = 2 (sends 1, 2, 4 cross 400)");
        assert!(!h.observer.events().iter().any(|event| matches!(
            event,
            RunEvent::Stage(Stage::CodedNotice { notice, .. }) if notice.code == "compaction-limit-reached"
        )));
    }
}

/// Defect caught (item 3): a completed compaction attempt that returns `skipped: true` escaped the guard,
/// and a fold failure after charging skipped emitting the one-shot stop notice.
#[tokio::test]
async fn compaction_guard_charges_skipped_attempts_and_emits_notice_before_fold_error() {
    // Part 1: A preview where `reduces` is false does not charge, while invoked `skipped: true` passes do charge and trip the guard.
    {
        let mut h = Harness::new(vec![
            turn(vec![call("c1", "echo", json!({})), done(StopReason::ToolUse)]),
            turn(vec![call("c2", "echo", json!({})), done(StopReason::ToolUse)]),
            turn(vec![call("c3", "echo", json!({})), done(StopReason::ToolUse)]),
            turn(vec![text("done"), done(StopReason::EndTurn)]),
        ]);
        let compactor = Arc::new(Compactor100 { skip: true, ..Default::default() });
        h.compactor = Some(compactor.clone());
        let mut cfg = config();
        cfg.compact =
            Some(CompactSettings { auto: true, context_window: Some(1_000), auto_limit: Some(100), token_calibration: 1.0, ..CompactSettings::default() });
        // Start with 2 messages: round 1 preview (`reduces: len > 2`) is false and must not charge.
        // Rounds 2 and 3 have 4 and 6 messages: both invoke `compact()`, get `skipped: true`, charge, and trip at limit = 2.
        // Round 4 sees the stopped guard and does not invoke `compact()`.
        let messages = vec![AgentMessage::user("m0"), AgentMessage::user("m1")];

        let output = finish(h.run(cfg, vec![Echo::tool()], messages).with_compaction_limit(2)).await;
        assert_eq!(output.response.content, "done");
        assert_eq!(compactor.requests.lock().unwrap().len(), 2, "preview must not charge; 2 skipped invocations must trip limit = 2");
        let notices: Vec<_> = h
            .observer
            .events()
            .into_iter()
            .filter(|event| matches!(event, RunEvent::Stage(Stage::CodedNotice { notice, .. }) if notice.code == "compaction-limit-reached"))
            .collect();
        assert_eq!(notices.len(), 1, "stop notice must emit once when the 2nd skipped pass trips the guard");
    }

    // Part 2: When `fold_compacted` fails after the compaction that trips the guard, the one-shot notice still emits.
    {
        let mut h = Harness::new(vec![turn(vec![text("never reached"), done(StopReason::EndTurn)])]);
        h.compactor = Some(Arc::new(Compactor100::default()));
        h.mcp = Some(Arc::new(FailingFoldMcp));
        let mut cfg = config();
        cfg.compact =
            Some(CompactSettings { auto: true, context_window: Some(1_000), auto_limit: Some(400), token_calibration: 1.0, ..CompactSettings::default() });
        let messages: Vec<AgentMessage> = (0..5).map(|i| AgentMessage::user(format!("m{i}"))).collect();

        let err = h.run(cfg, vec![Echo::tool()], messages).with_compaction_limit(1).run().await.expect_err("fold failure must surface");
        assert!(format!("{}", err.error).contains("the prompt could not be composed"), "{:?}", err.error);
        let notices: Vec<_> = h
            .observer
            .events()
            .into_iter()
            .filter(|event| matches!(event, RunEvent::Stage(Stage::CodedNotice { notice, .. }) if notice.code == "compaction-limit-reached"))
            .collect();
        assert_eq!(notices.len(), 1, "one-shot stop notice must emit at the charge point before fold failure returns");
        assert!(
            !err.transcript.iter().any(|m| m.text().contains(mixdog_agent::limits::COMPACTION_LIMIT_MODEL_NOTICE)),
            "must not inject model notice when fold failure ends the turn with no further request"
        );
    }
}

/// Defect caught (item 4): a stopped `CompactionGuard` during a cold-cache pass previously returned
/// `Resolution::Irreducible`, persisting a verdict that exempted later requests with the same tail.
#[tokio::test]
async fn stopped_guard_cold_pass_permits_request_without_recording_irreducible() {
    use mixdog_agent::limits::CompactionGuard;
    use mixdog_ai::cache_tail::book::Book;
    use mixdog_core_api::domain::cache_tail::{
        Admission, Claim, ColdRequest, Counters, Digest, Marker, Permit, Purpose, Resolution, TTL_5M_MS, TailGate, TailGateHandle, TailRefusal, TailRoute,
        Unreduced, Verdict, WireManifest, Zone,
    };

    struct BookTailGate {
        book: Mutex<Book>,
        resolutions: Mutex<Vec<Resolution>>,
        unreduced: Mutex<Option<Unreduced>>,
    }

    impl TailGate for BookTailGate {
        fn admit<'a>(&'a self, _: Admission<'a>) -> std::pin::Pin<Box<dyn std::future::Future<Output = Verdict> + Send + 'a>> {
            unreachable!("scripted provider does not call admit")
        }
        fn settle(&self, _: &Permit, _: Option<Counters>) {}
        fn claim(&self, cold: ColdRequest) -> Claim {
            self.book.lock().unwrap().claim(cold.ticket)
        }
        fn resolve(&self, ticket: u64, resolution: Resolution) -> Option<Unreduced> {
            self.resolutions.lock().unwrap().push(resolution);
            let leave = self.book.lock().unwrap().resolve(ticket, resolution);
            *self.unreduced.lock().unwrap() = leave;
            leave
        }
        fn rebuilt(&self) -> u64 {
            let mut book = self.book.lock().unwrap();
            book.rebuilt();
            book.generation()
        }
        fn snapshot(&self) -> Option<JsonValue> {
            self.book.lock().unwrap().take_snapshot()
        }
        fn generation(&self) -> u64 {
            self.book.lock().unwrap().generation()
        }
        fn wait_for(&self, _: u64) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
            unreachable!("test owns the rewrite")
        }
    }

    let route = TailRoute("anthropic|claude|k".into());
    let digest = Digest([7; 32]);
    let manifest = WireManifest {
        markers: vec![Marker { zone: Zone::Messages, ttl_ms: TTL_5M_MS, block: 0, digest }],
        boundaries: vec![digest],
        tail: Some(0),
        positions: vec![0],
    };
    let mut book = Book::unrecorded(false, Some(0));
    let expired_at = TTL_5M_MS as i64 + 1;
    let cold =
        match book.admit(Admission { purpose: Purpose::Turn, route: &route, manifest: &manifest, generation: None, unreduced: None }, expired_at, true, 1) {
            Verdict::Refuse(TailRefusal::Rebuild(cold)) => cold,
            _ => panic!("expected cold rebuild offer"),
        };
    let gate = Arc::new(BookTailGate { book: Mutex::new(book), resolutions: Mutex::new(Vec::new()), unreduced: Mutex::new(None) });

    let guard = CompactionGuard::new(1);
    assert!(guard.record_compaction());
    assert!(guard.is_stopped());

    let compactor = Arc::new(Compactor100::default());
    let mut h = Harness::new(vec![Attempt::Reject(ProviderError::tail_refused(TailRefusal::Rebuild(cold))), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    h.compactor = Some(compactor.clone());
    let mut cfg = config();
    cfg.compact = Some(CompactSettings { agent_owner: true, ..compact_settings() });
    cfg.options.tail_gate = Some(TailGateHandle(gate.clone()));
    cfg.options.tail_generation = Some(0);
    let four = vec![system_message("rules"), AgentMessage::user("m0"), AgentMessage::user("m1"), AgentMessage::user("latest")];

    finish(h.run(cfg, vec![Echo::tool()], four).with_compaction_guard(guard)).await;

    assert!(compactor.requests.lock().unwrap().is_empty(), "stopped guard must not run cold compaction");
    assert_eq!(*gate.resolutions.lock().unwrap(), vec![Resolution::Failed], "stopped guard must resolve without Irreducible");
    let leave = gate.unreduced.lock().unwrap().expect("stopped cold pass must return one-shot Unreduced leave");
    let mut book = gate.book.lock().unwrap();
    assert_eq!(book.disposition(), None, "stopped guard must not record a disposition about the transcript");
    assert!(
        matches!(
            book.admit(Admission { purpose: Purpose::Turn, route: &route, manifest: &manifest, generation: None, unreduced: Some(leave) }, expired_at, true, 1),
            Verdict::Send(_)
        ),
        "returned one-shot leave permits this request unchanged"
    );
    assert!(
        matches!(
            book.admit(Admission { purpose: Purpose::Turn, route: &route, manifest: &manifest, generation: None, unreduced: None }, expired_at, true, 1),
            Verdict::Refuse(TailRefusal::Rebuild(_))
        ),
        "a later request with the same tail must not be exempted by a persisted verdict"
    );
}

/// Defect caught (item 5): cache-only cold passes below the ordinary compaction trigger previously
/// incremented `CompactionGuard` and tripped after 3 cold passes, while a stopped guard must still disable them.
#[tokio::test]
async fn cache_only_cold_passes_below_trigger_do_not_count_but_stopped_guard_disables_them() {
    use mixdog_agent::limits::CompactionGuard;
    use mixdog_core_api::domain::cache_tail::{Cold, ColdRequest, Resolution, TailGateHandle, TailRefusal};

    let expired = || TailRefusal::Rebuild(ColdRequest { ticket: 1, cold: Cold::Expired });
    let four = || vec![system_message("rules"), AgentMessage::user("m0"), AgentMessage::user("m1"), AgentMessage::user("latest")];

    // Part 1: 4 below-trigger cache-only passes (400 tokens vs trigger 1_000) run without counting or tripping the default limit.
    {
        let mut h = Harness::new(vec![
            Attempt::Reject(ProviderError::tail_refused(expired())),
            turn(vec![call("c1", "echo", json!({})), done(StopReason::ToolUse)]),
            Attempt::Reject(ProviderError::tail_refused(expired())),
            turn(vec![call("c2", "echo", json!({})), done(StopReason::ToolUse)]),
            Attempt::Reject(ProviderError::tail_refused(expired())),
            turn(vec![call("c3", "echo", json!({})), done(StopReason::ToolUse)]),
            Attempt::Reject(ProviderError::tail_refused(expired())),
            turn(vec![done(StopReason::EndTurn)]),
        ]);
        let compactor = Arc::new(Compactor100 { keeps_system: true, ..Default::default() });
        h.compactor = Some(compactor.clone());
        let guard = CompactionGuard::default();
        let mut cfg = config();
        cfg.hidden_agent = true;
        cfg.compact = Some(CompactSettings {
            auto: true,
            agent_owner: true,
            context_window: Some(10_000),
            auto_limit: Some(1_000),
            token_calibration: 1.0,
            ..CompactSettings::default()
        });
        cfg.options.tail_gate = Some(TailGateHandle(Arc::new(RecordingOwnsRewrite::default())));
        cfg.options.tail_generation = Some(1);

        finish(h.run(cfg, vec![Echo::tool()], four()).with_compaction_guard(guard.clone())).await;
        assert_eq!(compactor.requests.lock().unwrap().len(), 4, "all 4 below-trigger cache-only passes must run");
        assert!(compactor.requests.lock().unwrap().iter().all(|(_, trigger)| *trigger == CompactTrigger::CacheExpired));
        assert_eq!(guard.consecutive_no_progress(), 0, "below-trigger cache-only passes must not increment the streak");
        assert!(!guard.is_stopped());
        assert!(!h.observer.events().iter().any(|event| matches!(
            event,
            RunEvent::Stage(Stage::CodedNotice { notice, .. }) if notice.code == "compaction-limit-reached"
        )));
    }

    // Part 2: A cold pass at or above the ordinary trigger DOES count against the guard.
    {
        let mut h = Harness::new(vec![Attempt::Reject(ProviderError::tail_refused(expired())), turn(vec![done(StopReason::EndTurn)])]);
        let compactor = Arc::new(Compactor100 { keeps_system: true, ..Default::default() });
        h.compactor = Some(compactor.clone());
        let guard = CompactionGuard::default();
        let mut cfg = config();
        cfg.hidden_agent = true;
        cfg.compact = Some(CompactSettings {
            auto: true,
            agent_owner: true,
            context_window: Some(10_000),
            auto_limit: Some(300),
            token_calibration: 1.0,
            ..CompactSettings::default()
        });
        cfg.options.tail_gate = Some(TailGateHandle(Arc::new(RecordingOwnsRewrite::default())));
        cfg.options.tail_generation = Some(1);

        // Pre-send proactive compaction would fire first at 400 >= 300; test cold_compaction directly at >= trigger by
        // using a session_reading below trigger on pre-send or raising pressure via estimated tokens on the cold pass.
        // Here 4 messages = 400 tokens >= 300 trigger: pre-send compacts once (streak 1), leaving 3 messages (300 >= 300),
        // then the cold pass compacts again at pressure 300 >= 300 (streak 2).
        finish(h.run(cfg, vec![Echo::tool()], four()).with_compaction_guard(guard.clone())).await;
        assert_eq!(compactor.requests.lock().unwrap().len(), 2, "pre-send and >=trigger cold pass should both run");
        assert_eq!(compactor.requests.lock().unwrap()[1].1, CompactTrigger::CacheExpired);
        assert_eq!(guard.consecutive_no_progress(), 2, "a cold pass at/above trigger must count against the guard");
    }

    // Part 3: Once the guard is stopped, even a below-trigger cache-only pass is switched off.
    {
        let mut h = Harness::new(vec![Attempt::Reject(ProviderError::tail_refused(expired())), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
        let compactor = Arc::new(Compactor100 { keeps_system: true, ..Default::default() });
        h.compactor = Some(compactor.clone());
        let gate = Arc::new(RecordingOwnsRewrite::default());
        let guard = CompactionGuard::new(1);
        assert!(guard.record_compaction());
        let mut cfg = config();
        cfg.compact = Some(CompactSettings {
            auto: true,
            agent_owner: true,
            context_window: Some(10_000),
            auto_limit: Some(1_000),
            token_calibration: 1.0,
            ..CompactSettings::default()
        });
        cfg.options.tail_gate = Some(TailGateHandle(gate.clone()));
        cfg.options.tail_generation = Some(1);

        finish(h.run(cfg, vec![Echo::tool()], four()).with_compaction_guard(guard)).await;
        assert!(compactor.requests.lock().unwrap().is_empty(), "stopped guard must switch off below-trigger cache-only passes");
        assert_eq!(*gate.0.lock().unwrap(), vec![Resolution::Failed]);
    }
}

/// Defect caught (item b): a succeeded `apply_patch` whose result explicitly reports `(no changes)`
/// with no committed diff previously fell back to the tool name and reset `CompactionGuard`.
#[tokio::test]
async fn compaction_guard_ignores_no_change_apply_patch_result() {
    struct PatchOutputTool(ToolSpec, String);
    #[async_trait]
    impl Tool for PatchOutputTool {
        fn spec(&self) -> &ToolSpec {
            &self.0
        }
        async fn call(&self, _: &ToolContext, _: JsonValue) -> ToolOutcome {
            Ok(ToolOutput { parts: vec![ToolPart::Text(self.1.clone())], ..ToolOutput::default() })
        }
    }

    // Part 1: All-no-change `apply_patch` does not count as progress (trips at limit = 2).
    {
        let mut h = Harness::new(vec![
            turn(vec![call("c1", "apply_patch", json!({ "patch": "*** Begin Patch" })), done(StopReason::ToolUse)]),
            turn(vec![call("c2", "apply_patch", json!({ "patch": "*** Begin Patch" })), done(StopReason::ToolUse)]),
            turn(vec![call("c3", "apply_patch", json!({ "patch": "*** Begin Patch" })), done(StopReason::ToolUse)]),
            turn(vec![text("done"), done(StopReason::EndTurn)]),
        ]);
        let compactor = Arc::new(Compactor100::default());
        h.compactor = Some(compactor.clone());
        let mut cfg = config();
        cfg.compact =
            Some(CompactSettings { auto: true, context_window: Some(1_000), auto_limit: Some(400), token_calibration: 1.0, ..CompactSettings::default() });
        let messages: Vec<AgentMessage> = (0..5).map(|i| AgentMessage::user(format!("m{i}"))).collect();
        let patch_spec = Echo::named("apply_patch").spec().clone();
        let no_change = "apply_patch: applied 2 section(s)\n(no changes) a.txt\n(no changes) b.txt".to_owned();

        finish(h.run(cfg, vec![Arc::new(PatchOutputTool(patch_spec, no_change))], messages).with_compaction_limit(2)).await;
        assert_eq!(compactor.requests.lock().unwrap().len(), 2, "no-change apply_patch must not reset the guard");
        assert!(h.observer.events().iter().any(|event| matches!(
            event,
            RunEvent::Stage(Stage::CodedNotice { notice, .. }) if notice.code == "compaction-limit-reached"
        )));
    }

    // Part 2: Mixed `apply_patch` where at least one section committed DOES count as progress.
    {
        let mut h = Harness::new(vec![
            turn(vec![call("c1", "apply_patch", json!({ "patch": "*** Begin Patch" })), done(StopReason::ToolUse)]),
            turn(vec![call("c2", "apply_patch", json!({ "patch": "*** Begin Patch" })), done(StopReason::ToolUse)]),
            turn(vec![call("c3", "apply_patch", json!({ "patch": "*** Begin Patch" })), done(StopReason::ToolUse)]),
            turn(vec![text("done"), done(StopReason::EndTurn)]),
        ]);
        let compactor = Arc::new(Compactor100::default());
        h.compactor = Some(compactor.clone());
        let mut cfg = config();
        cfg.compact =
            Some(CompactSettings { auto: true, context_window: Some(1_000), auto_limit: Some(400), token_calibration: 1.0, ..CompactSettings::default() });
        let messages: Vec<AgentMessage> = (0..5).map(|i| AgentMessage::user(format!("m{i}"))).collect();
        let patch_spec = Echo::named("apply_patch").spec().clone();
        let mixed = "apply_patch: applied 2 section(s)\n(no changes) a.txt\n  OK b.txt (+1/-1)".to_owned();

        finish(h.run(cfg, vec![Arc::new(PatchOutputTool(patch_spec, mixed))], messages).with_compaction_limit(2)).await;
        assert_eq!(compactor.requests.lock().unwrap().len(), 3, "a patch with a committed section must keep resetting the guard");
        assert!(!h.observer.events().iter().any(|event| matches!(
            event,
            RunEvent::Stage(Stage::CodedNotice { notice, .. }) if notice.code == "compaction-limit-reached"
        )));
    }
}

/// Defect caught (item e): cold-cache compaction previously charged `CompactionGuard` using the
/// conservative max of ordinary pressure, estimate, and measured usage, spending a strike even when
/// the ordinary pressure decision honours a below-trigger provider reading (500 < 1,000 vs local
/// estimate 1,100).
#[tokio::test]
async fn cold_pass_charging_uses_ordinary_provider_reading_over_local_estimate() {
    use mixdog_agent::limits::CompactionGuard;
    use mixdog_core_api::domain::cache_tail::{Cold, ColdRequest, TailGateHandle, TailRefusal};

    let expired = || TailRefusal::Rebuild(ColdRequest { ticket: 1, cold: Cold::Expired });

    // Part 1: Below-trigger `session_last_reading` (500 for 11 messages) vs 1,100 local estimate and
    // 1,000 trigger: cold maintenance runs, but charging follows the ordinary pressure decision (0 strikes).
    {
        let mut h = Harness::new(vec![Attempt::Reject(ProviderError::tail_refused(expired())), turn(vec![done(StopReason::EndTurn)])]);
        let compactor = Arc::new(Compactor100 { keeps_system: true, session_last_reading: Some((500, 11)), ..Default::default() });
        h.compactor = Some(compactor.clone());
        let guard = CompactionGuard::default();
        let mut cfg = config();
        cfg.hidden_agent = true;
        cfg.compact = Some(CompactSettings {
            auto: true,
            agent_owner: true,
            context_window: Some(10_000),
            auto_limit: Some(1_000),
            token_calibration: 1.0,
            ..CompactSettings::default()
        });
        cfg.options.tail_gate = Some(TailGateHandle(Arc::new(RecordingOwnsRewrite::default())));
        cfg.options.tail_generation = Some(1);

        finish(h.run(cfg, vec![Echo::tool()], eleven_messages()).with_compaction_guard(guard.clone())).await;
        let requests = compactor.requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 1, "cold maintenance should run on conservative pressure");
        assert_eq!(requests[0].1, CompactTrigger::CacheExpired);
        assert_eq!(guard.consecutive_no_progress(), 0, "below-trigger provider reading for same transcript must not spend a guard strike");
    }

    // Part 2: Below-trigger `session_reading` (500) vs 1,100 local estimate and 1,000 trigger:
    // cold maintenance still runs on conservative max, while charging follows ordinary pressure (500 < 1,000).
    {
        let mut h = Harness::new(vec![Attempt::Reject(ProviderError::tail_refused(expired())), turn(vec![done(StopReason::EndTurn)])]);
        let compactor = Arc::new(Compactor100 { keeps_system: true, session_reading: Some(500), ..Default::default() });
        h.compactor = Some(compactor.clone());
        let guard = CompactionGuard::default();
        let mut cfg = config();
        cfg.hidden_agent = true;
        cfg.compact = Some(CompactSettings {
            auto: true,
            agent_owner: true,
            context_window: Some(10_000),
            auto_limit: Some(1_000),
            token_calibration: 1.0,
            ..CompactSettings::default()
        });
        cfg.options.tail_gate = Some(TailGateHandle(Arc::new(RecordingOwnsRewrite::default())));
        cfg.options.tail_generation = Some(1);

        finish(h.run(cfg, vec![Echo::tool()], eleven_messages()).with_compaction_guard(guard.clone())).await;
        let requests = compactor.requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 1, "cold maintenance should run on conservative pressure");
        assert_eq!(requests[0].1, CompactTrigger::CacheExpired);
        assert_eq!(guard.consecutive_no_progress(), 0, "provider reading precedence below trigger must not spend a guard strike");
    }
}

/// Defect caught: cancelling a native turn between the tripping boundary pass and the next send
/// previously still injected and committed `COMPACTION_LIMIT_MODEL_NOTICE` into the transcript sink.
#[tokio::test]
async fn compaction_guard_skips_model_notice_injection_when_cancelled_after_boundary_pass() {
    use mixdog_agent::limits::{COMPACTION_LIMIT_MODEL_NOTICE, CompactionGuard};

    struct CancelOnStopNotice {
        inner: Arc<Observer>,
        cancel: CancellationToken,
    }
    impl RunObserver for CancelOnStopNotice {
        fn event(&self, event: RunEvent) {
            if matches!(&event, RunEvent::Stage(Stage::CodedNotice { notice, .. }) if notice.code == "compaction-limit-reached") {
                self.cancel.cancel();
            }
            self.inner.event(event);
        }
        fn early_result_superseded(&self, generation: u64, message: AgentMessage) {
            self.inner.early_result_superseded(generation, message);
        }
        fn early_result_replaced(&self, generation: u64, call_id: &str, result: Option<AgentMessage>) {
            self.inner.early_result_replaced(generation, call_id, result);
        }
        fn can_retract(&self) -> bool {
            self.inner.can_retract()
        }
        fn retract_text(&self, retraction: TextRetraction) -> Retracted {
            self.inner.retract_text(retraction)
        }
    }

    let mut h = Harness::new(vec![turn(vec![text("never sent"), done(StopReason::EndTurn)])]);
    let compactor = Arc::new(Compactor100::default());
    h.compactor = Some(compactor.clone());
    let mut cfg = config();
    cfg.compact =
        Some(CompactSettings { auto: true, context_window: Some(1_000), auto_limit: Some(400), token_calibration: 1.0, ..CompactSettings::default() });
    let messages: Vec<AgentMessage> = (0..5).map(|i| AgentMessage::user(format!("m{i}"))).collect();
    let guard = CompactionGuard::new(1);

    let mut env = h.run_env();
    env.observer = Arc::new(CancelOnStopNotice { inner: h.observer.clone(), cancel: h.cancel.clone() });
    let run = Run::new(
        env,
        h.cancel.clone(),
        h.provider.clone(),
        ToolSet::with_builtins(vec![Echo::tool()], Vec::new()),
        h.tool_env(),
        cfg,
        messages,
        RunCarry::default(),
    )
    .with_compaction_guard(guard.clone());
    let err = run.run().await.expect_err("cancelled turn must abort before injecting model notice");
    assert!(matches!(err.error, AgentError::Aborted), "expected Aborted, got {:?}", err.error);
    assert!(h.provider.requests().is_empty(), "cancelled turn must not send a request");
    let committed = h.sink.committed.lock().unwrap().clone();
    assert!(
        committed.iter().all(|m| !m.text().contains(COMPACTION_LIMIT_MODEL_NOTICE)),
        "cancelled turn must not commit a stored model notice row: {committed:?}"
    );
    assert_eq!(guard.take_model_notice(), Some(COMPACTION_LIMIT_MODEL_NOTICE), "skipped inject on cancel must leave the one-shot model notice unconsumed");
}
