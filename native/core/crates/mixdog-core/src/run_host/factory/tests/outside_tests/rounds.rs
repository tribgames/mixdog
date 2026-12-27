//! An agent turn's rounds: skill preload, reminders, continuation headers and compaction due.

use super::*;

/// Outside-agent turns preload explicit skills (`$demo-skill`), record `appliedSkills` on the input row, commit the
/// hidden skill context/body rows, and include the loaded `<skill>` body in the prompt handed to the agent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_turn_preloads_explicit_skills_records_applied_and_places_body() {
    struct MockSkillTool(ToolSpec);
    #[async_trait]
    impl Tool for MockSkillTool {
        fn spec(&self) -> &ToolSpec {
            &self.0
        }
        async fn call(&self, _: &ToolContext, args: JsonValue) -> ToolOutcome {
            let name = args["name"].as_str().unwrap_or_default();
            Ok(ToolOutput {
                parts: vec![ToolPart::Text(format!("Loaded skill: {name}"))],
                follow_up_messages: vec![mixdog_core_api::domain::tool::FollowUpMessage {
                    text: format!("<skill>\n<name>{name}</name>\nFollow demo-skill rules.\n</skill>"),
                    meta: None,
                }],
                ..ToolOutput::default()
            })
        }
    }
    let skill_tool: Arc<dyn Tool> = Arc::new(MockSkillTool(ToolSpec {
        name: "Skill".into(),
        title: None,
        trigger: None,
        public: true,
        aliases: Vec::new(),
        description: "Skill".into(),
        input_schema: json!({ "type": "object" }),
        annotations: ToolAnnotations::default(),
        parallel_safe: true,
        exclusive_with: Vec::new(),
    }));
    let agent = Arc::new(Agent::default());
    OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent.clone()));
    let world =
        turn_world_full(scripted(&[]), Arc::new(NoMcp), Vec::new(), false, None, Some(vec![skill_tool]), Arc::new(MockFileService::default()), true).await;
    let header = json!({
        "provider": "outside",
        "model": "default",
        "tools": [{ "name": "Skill" }],
        "availableSkills": ["demo-skill"],
    });
    let (id, handle) = started_thread(&world, header).await;

    start_turn(&id, &handle, "please use $demo-skill here today").await;
    until(&world, &handle, "the agent's turn with preloaded skill", || !lock(&agent.turns).is_empty()).await;

    let sent = prompt_text(&lock(&agent.turns)[0].1);
    assert!(sent.contains("<skill>\n<name>demo-skill</name>\nFollow demo-skill rules.\n</skill>"), "{sent}");
    let records = world.rig.store.records(&id);
    let has_skill_row = records.iter().any(|(_, record)| {
        matches!(
            record,
            Record::Item(item)
                if matches!(
                    &item.body,
                    Slot::Inline(body)
                        if body.get("meta").and_then(Value::as_str) == Some("skill")
                            || body.pointer("/meta/source").and_then(Value::as_str) == Some("skill")
                )
        )
    });
    assert!(has_skill_row, "loaded skill body must be persisted as a sourced skill row: {records:?}");
    let has_applied = records.iter().any(|(_, record)| {
        matches!(
            record,
            Record::Amend(amend)
                if matches!(&amend.body, Slot::Inline(body) if body.pointer("/meta/transcript/appliedSkills") == Some(&json!(["demo-skill"])))
        )
    });
    assert!(has_applied, "input row must record appliedSkills: {records:?}");
    // Defect caught: the skill stamp was built from the prompt as typed and replaced the row the turn had already
    // saved with its reminders, so the stored prompt differed from the one the agent was sent.
    assert!(sent.contains("# Current Time"), "{sent}");
    let stored = records
        .iter()
        .rev()
        .find_map(|(_, record)| match record {
            Record::Amend(amend) => match &amend.body {
                Slot::Inline(body) if body.pointer("/meta/transcript/appliedSkills").is_some() => Some(body.to_string()),
                _ => None,
            },
            _ => None,
        })
        .expect("the skill stamp");
    assert!(stored.contains("# Current Time"), "the stored input row keeps the turn's reminders: {stored}");
}

/// A failed `reconcile_turn` during continuation header refresh must fail/stop the continuation instead of
/// falling back to the stale pre-session header (which would otherwise cause `runs.rs` to kill the live ACP process).
#[tokio::test]
async fn outside_turn_continuation_header_refresh_failure_propagates_error_without_stale_fallback() {
    struct RefreshParts {
        result: Mutex<Option<Result<mixdog_store::schema::record::Header, TurnError>>>,
        seen_probe: Mutex<Option<mixdog_store::schema::record::Header>>,
    }

    #[async_trait]
    impl RunParts for RefreshParts {
        async fn assemble(&self, _: AssembleInput<'_>) -> Result<Assembled, TurnError> {
            unreachable!("not used in refresh_continuation_header test")
        }

        async fn reconcile_turn(
            &self,
            _: &ThreadId,
            header: mixdog_store::schema::record::Header,
            _: bool,
        ) -> Result<mixdog_store::schema::record::Header, TurnError> {
            *lock(&self.seen_probe) = Some(header);
            lock(&self.result).take().expect("configured result")
        }
    }

    let mut stale = mixdog_store::schema::record::Header::new();
    stale.insert("provider".into(), json!("outside"));
    stale.insert("pendingRoute".into(), json!({ "provider": "outside", "model": "default" }));

    // 1. Reconcile error must propagate as RunOutcome::Failed and never return the stale header.
    let failing = RefreshParts {
        result: Mutex::new(Some(Err(TurnError {
            message: "failed to read persisted session header".into(),
            data: json!({ "reason": "store_unavailable" }),
            provider_error: None,
        }))),
        seen_probe: Mutex::new(None),
    };
    let cancel = tokio_util::sync::CancellationToken::new();
    let outcome = super::super::outside::refresh_continuation_header(&failing, &ThreadId::from("thr_refresh"), &stale, &cancel).await;
    match outcome {
        Err(RunOutcome::Failed(err)) => {
            assert_eq!(err.message, "failed to read persisted session header");
            assert_eq!(err.data, json!({ "reason": "store_unavailable" }));
        }
        other => panic!("expected RunOutcome::Failed on reconcile error, got {other:?}"),
    }
    let probe = lock(&failing.seen_probe).clone().expect("probe passed to reconcile_turn");
    assert!(!probe.contains_key("pendingRoute"), "pendingRoute must be stripped before reconciling continuation");

    // 2. Successful reconcile returns the refreshed header containing the persisted agentSession.
    let mut refreshed = stale.clone();
    refreshed.shift_remove("pendingRoute");
    refreshed.insert(AGENT_SESSION.into(), json!({ "agent": "antigravity", "sessionId": "sess-live" }));
    let succeeding = RefreshParts { result: Mutex::new(Some(Ok(refreshed))), seen_probe: Mutex::new(None) };
    let ok = super::super::outside::refresh_continuation_header(&succeeding, &ThreadId::from("thr_refresh"), &stale, &cancel).await.expect("refreshed header");
    assert_eq!(ok.get(AGENT_SESSION).and_then(|v| v.get("sessionId")), Some(&json!("sess-live")));

    // 3. Cancellation interrupts cleanly instead of returning a stale header.
    cancel.cancel();
    let cancelled = RefreshParts { result: Mutex::new(None), seen_probe: Mutex::new(None) };
    let interrupted = super::super::outside::refresh_continuation_header(&cancelled, &ThreadId::from("thr_refresh"), &stale, &cancel).await;
    assert!(matches!(interrupted, Err(RunOutcome::Interrupted)), "expected Interrupted, got {interrupted:?}");
}

/// Continuation rounds inside `drive_outside` must compute `History::compaction_due()` from the refreshed session
/// header instead of passing `due: None`, so context pressure accumulated during round 1 triggers compaction before
/// round 2 runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_turn_continuation_round_computes_compaction_due_from_refreshed_header() {
    let agent = Arc::new(Agent { round1_header_usage: Some((256_000, 256_000)), ..Agent::default() });
    OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent.clone()));
    block_one_stop();
    let world = turn_world_at(
        scripted(&[]),
        Arc::new(NoMcp),
        Vec::new(),
        false,
        None,
        None,
        Arc::new(MockFileService::default()),
        false,
        Arc::new(Fixed),
        Arc::new(HeaderCompactConfig),
        false,
        None,
    )
    .await;
    let (id, handle) = started_thread(&world, json!({ "provider": "outside", "model": "default" })).await;
    write_stop_hook_config(world.workspace.path());

    start_turn(&id, &handle, "do the work").await;
    until(&world, &handle, "continuation round with compaction due", || lock(&agent.turns).len() >= 2).await;

    let seen_due = lock(&agent.seen_due).clone();
    assert!(seen_due.len() >= 2, "expected at least 2 rounds, got {seen_due:?}");
    assert_eq!(seen_due[0], None, "round 1 starts with no prior usage");
    assert_eq!(seen_due[1], Some((256_000, 256_000)), "round 2 must receive compaction_due from refreshed header");
}

/// `History::auto_compaction_trigger` clamps a stale 1M `compactBoundaryTokens` to the live capped `effective_window`,
/// and `History::compact_mid_turn` summarizes live `ModelContext` rows, stores the compaction replacement first, then
/// leaves `agentSession` behind and resets `lastContextTokens` to 0.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_turn_mid_turn_compaction_compacts_live_context_and_clamps_stale_boundary() {
    const HELD: &str = mixdog_core_session::session::turn_ops::AGENT_SESSION;
    let agent = Arc::new(Agent { mid_turn_compact_window: Some(256_000), ..Agent::default() });
    let header = json!({
        "provider": "outside",
        "model": "default",
        "contextWindow": 1_048_576,
        "compactBoundaryTokens": 1_048_576,
        "lastContextTokens": 210_000,
        "todo": { "phases": [{ "name": "Work", "tasks": [
            { "content": "map the modules", "status": "completed" },
            { "content": "write the report", "status": "in_progress" },
        ] }], "updatedAt": 1 },
        HELD: { "agent": "outside", "sessionId": "s-mid" },
    });
    OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent.clone()));
    let world = turn_world_at(
        scripted(&[]),
        Arc::new(NoMcp),
        Vec::new(),
        false,
        None,
        None,
        Arc::new(MockFileService::default()),
        false,
        Arc::new(Fixed),
        Arc::new(HeaderCompactConfig),
        false,
        None,
    )
    .await;
    let (id, handle) = started_thread(&world, header).await;
    *lock(&world.rig.compaction.heir_rows) = Some(vec![json!({ "role": "user", "content": "mid-turn summary body" })]);

    start_turn(&id, &handle, "long turn work").await;
    until(&world, &handle, "mid-turn compaction", || !lock(&agent.mid_turn_compacted).is_empty()).await;

    let triggers = lock(&agent.seen_auto_triggers).clone();
    assert_eq!(triggers, vec![Some(256_000)], "stale 1M explicit boundary must be clamped to effective_window=256k");

    let compacted = lock(&agent.mid_turn_compacted).clone();
    assert!(matches!(compacted.as_slice(), [Ok(Some(summary))] if summary.contains("mid-turn summary body")), "expected mid-turn summary, got {compacted:?}");
    // The agent that goes on is told where the work stands, as a provider's request is after a compaction: without
    // the step list it plans the task anew after every rollover.
    assert!(
        matches!(compacted.as_slice(), [Ok(Some(summary))] if summary.contains("<todo_state>") && summary.contains("write the report")),
        "the summary carries the open step list: {compacted:?}"
    );
    let live_header = handle.live_header().header();
    assert!(!live_header.contains_key(HELD), "agentSession must be unset on mid-turn compaction");
    assert_eq!(live_header.get("lastContextTokens"), Some(&json!(0)), "lastContextTokens must be reset to 0");

    let records = world.rig.store.records(&id);
    let left = records.iter().position(
        |(_, record)| matches!(record, Record::Meta(meta) if matches!(&meta.change, Slot::Inline(change) if change.unset.iter().any(|key| key == HELD))),
    );
    let stored = records.iter().position(|(_, record)| matches!(record, Record::Compacted(_)));
    let (left, stored) = (left.expect("agentSession unset write"), stored.expect("Record::Compacted write"));
    assert!(stored < left, "Record::Compacted must be committed before agentSession is unset");
}
