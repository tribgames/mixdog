//! Steers and queued entries delivered to an agent between and after its rounds.

use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_terminal_drain_distinguishes_task_notifications_from_user_steers() {
    use mixdog_agent::agent_tool::flow::seams::OwnerNotify as _;

    // 1. Mixed background-completion notification + user steer drained together at Terminal drain:
    // the agent must receive them as distinct, clearly labeled blocks rather than one plain user string.
    {
        let gate = Arc::new(tokio::sync::Notify::new());
        let ready = Arc::new(tokio::sync::Notify::new());
        let agent = Arc::new(Agent {
            defer_replies: Mutex::new(VecDeque::from(["round 1 reply".to_owned(), "round 2 final".to_owned()])),
            round1_gate: Some(gate.clone()),
            round1_ready: Some(ready.clone()),
            ..Agent::default()
        });
        let (world, id, handle) = on_agents_route(&agent, &[], json!({ "provider": "outside", "model": "default" })).await;
        let covered_before = handle.header_snapshot().get("turnCoverage").cloned();
        start_turn(&id, &handle, "first prompt").await;
        ready.notified().await;

        let notice = "<task-notification>\n<task-id>bg_7</task-id>\n<status>completed</status>\n<summary>worker finished</summary>\n</task-notification>";
        let meta = json!({ "execution_surface": "agent", "execution_id": "bg_7", "status": "completed" });
        assert!(mixdog_core_session::session::agent_registry::flow::SessionCompletions::new(world.directory.clone()).notify(id.as_str(), notice, &meta));
        let queued = handle
            .request(request("turn/start", json!({ "threadId": id, "opId": "op-steer-mixed", "input": { "prompt": "also check the logs" } }), "op-steer-mixed"))
            .await
            .expect("queued steer");
        assert!(matches!(queued, Reply::Value(ref v) if v["kind"] == "queued"), "{queued:?}");
        eventually_on_awaiting(
            || "durable notification + steer queued".to_owned(),
            &[&world.rig.store.committed, handle.stepped()],
            || {
                let (queued, unacked) = handle.queue_durable_counts();
                (queued >= 2 && unacked == 0).then_some(())
            },
        )
        .await;
        gate.notify_one();
        settled_turns(&world, &id, &handle, 1, covered_before).await;

        let turns = lock(&agent.turns).clone();
        assert_eq!(turns.len(), 2, "expected initial round + terminal-drained continuation round: {turns:?}");
        let round2_input = &turns[1].1;
        let parts = round2_input["content"].as_array().expect("mixed notification + steer must be distinct content blocks, not one joined string");
        let texts: Vec<&str> = parts.iter().filter_map(|p| p.get("text").and_then(Value::as_str)).collect();
        let notif_block = texts.iter().copied().find(|t| t.contains("<task id=\"bg_7\" status=\"completed\"")).expect("notification block");
        let user_block = texts.iter().copied().find(|t| t.contains("also check the logs")).expect("user steer block");
        assert_ne!(notif_block, user_block, "notification and user steer must not be concatenated into one block");
        assert!(
            notif_block.contains("[Background task notification — from the runtime, not the user]"),
            "notification must be labeled as runtime: {notif_block}"
        );
        assert!(!notif_block.contains("Sent mid-turn"), "notification must not be labeled as user speech: {notif_block}");
        assert!(user_block.starts_with(mixdog_agent::project::STEERING_NOTE), "user steer must carry the steering note: {user_block}");
        assert!(!user_block.contains("[Background task notification"), "user steer must not carry notification label: {user_block}");
    }

    // 2. Notification-only Terminal drain: carries `meta.source = "task-notification"` and runtime label, never plain user speech.
    {
        let gate = Arc::new(tokio::sync::Notify::new());
        let ready = Arc::new(tokio::sync::Notify::new());
        let agent = Arc::new(Agent {
            defer_replies: Mutex::new(VecDeque::from(["round 1 reply".to_owned(), "round 2 final".to_owned()])),
            round1_gate: Some(gate.clone()),
            round1_ready: Some(ready.clone()),
            ..Agent::default()
        });
        let (world, id, handle) = on_agents_route(&agent, &[], json!({ "provider": "outside", "model": "default" })).await;
        let covered_before = handle.header_snapshot().get("turnCoverage").cloned();
        start_turn(&id, &handle, "first prompt").await;
        ready.notified().await;

        let notice = "<task-notification>\n<task-id>bg_8</task-id>\n<status>completed</status>\n<summary>only notification</summary>\n</task-notification>";
        let meta = json!({ "execution_surface": "agent", "execution_id": "bg_8", "status": "completed" });
        assert!(mixdog_core_session::session::agent_registry::flow::SessionCompletions::new(world.directory.clone()).notify(id.as_str(), notice, &meta));
        eventually_on_awaiting(
            || "durable notification queued".to_owned(),
            &[&world.rig.store.committed, handle.stepped()],
            || {
                let (queued, unacked) = handle.queue_durable_counts();
                (queued >= 1 && unacked == 0).then_some(())
            },
        )
        .await;
        gate.notify_one();
        settled_turns(&world, &id, &handle, 1, covered_before).await;

        let turns = lock(&agent.turns).clone();
        assert_eq!(turns.len(), 2, "expected initial round + notification continuation round: {turns:?}");
        let round2_input = &turns[1].1;
        assert_eq!(round2_input.pointer("/meta/source").and_then(Value::as_str), Some("task-notification"));
        let parts = round2_input["content"].as_array().expect("notification-only input carries structured block");
        let notif_block = parts[0]["text"].as_str().expect("notification text");
        assert!(notif_block.contains("[Background task notification — from the runtime, not the user]"), "{notif_block}");
        assert!(notif_block.contains("<task id=\"bg_8\" status=\"completed\""), "{notif_block}");
        assert!(!notif_block.contains("Sent mid-turn"), "{notif_block}");
    }
}

/// Finding 1b / 6 regression: a Terminal-drain batch mixing a typed user steer, a background-task notification,
/// and a runtime meta prompt (`SteerMode::Prompt` without `TYPED`, e.g. Goal deadline warning) labels each
/// truthfully and omits `[delivery: ...]` on ordinary deliveries while preserving it on uncertain redeliveries.
#[test]
fn outside_terminal_drain_distinguishes_user_steers_notifications_and_meta_prompts() {
    use mixdog_agent::env::SteerMode;
    use mixdog_core_api::ids::QueuedId;
    use mixdog_core_session::session::SteerInput;

    let steers = vec![
        SteerInput {
            queued_ids: vec![QueuedId::from("q-typed-user")],
            content: json!("also check the logs"),
            text: None,
            mode: SteerMode::Prompt,
            execution: None,
            submitted_at: None,
            message_id: None,
            originals_missing: 0,
            transcript_meta: Some(json!({ mixdog_agent::message_row::TYPED: true })),
            redelivery: false,
        },
        SteerInput {
            queued_ids: vec![QueuedId::from("q-bg-notif")],
            content: json!("<task-notification><task-id>bg_11</task-id></task-notification>"),
            text: None,
            mode: SteerMode::TaskNotification,
            execution: Some(json!({ "execution_id": "bg_11" })),
            submitted_at: None,
            message_id: None,
            originals_missing: 0,
            transcript_meta: None,
            redelivery: false,
        },
        SteerInput {
            queued_ids: vec![QueuedId::from("q-goal-meta")],
            content: json!("<goal_deadline>deadline approaching</goal_deadline>"),
            text: None,
            mode: SteerMode::Prompt,
            execution: None,
            submitted_at: None,
            message_id: None,
            originals_missing: 0,
            transcript_meta: None,
            redelivery: false,
        },
    ];
    let out = super::outside::input_from_steers(&steers, &[]);
    let parts = out["content"].as_array().expect("mixed batch emits distinct blocks");
    assert_eq!(parts.len(), 3, "{parts:?}");
    let user = parts[0]["text"].as_str().expect("user block");
    let notif = parts[1]["text"].as_str().expect("notification block");
    let meta = parts[2]["text"].as_str().expect("meta prompt block");

    assert!(!user.contains("[delivery:"), "ordinary delivery must not add delivery tag: {user}");
    assert_eq!(user, format!("{}\nalso check the logs", mixdog_agent::project::STEERING_NOTE));
    assert!(!user.contains("[Runtime notice") && !user.contains("[Background task notification"), "{user}");

    assert!(!notif.contains("[delivery:"), "notification must not add delivery tag: {notif}");
    assert!(notif.contains("[Background task notification — from the runtime, not the user]"), "{notif}");
    assert!(notif.contains("<task-id>bg_11</task-id>"), "{notif}");
    assert!(!notif.contains("Sent mid-turn"), "{notif}");

    assert!(!meta.contains("[delivery:"), "meta prompt must not add delivery tag: {meta}");
    assert!(meta.contains("[Runtime notice — from the runtime, not the user]"), "{meta}");
    assert!(meta.contains("<goal_deadline>deadline approaching</goal_deadline>"), "{meta}");
    assert!(!meta.contains("Sent mid-turn"), "meta prompt must not be labeled as user speech: {meta}");
}

/// Finding 3 regression: stopping a turn after round 1 completes and Terminal drain peeks queued steers —
/// before the continuation prompt is actually sent (e.g. during header refresh or pre-prompt setup) —
/// must leave those steers queued across the interrupted turn (neither dequeued nor recorded before
/// `RunPhase::Interrupted`) so a subsequent turn still delivers them, while flushing round 1's reply unmarked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_terminal_drain_keeps_steers_queued_when_stopped_before_prompt_send() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let ready = Arc::new(tokio::sync::Notify::new());
    let agent = Arc::new(Agent {
        defer_replies: Mutex::new(VecDeque::from(["round 1 reply".to_owned(), "turn 2 reply".to_owned()])),
        round1_gate: Some(gate.clone()),
        round1_ready: Some(ready.clone()),
        round2_cancel_before_prompt: true,
        ..Agent::default()
    });
    let (world, id, handle) = on_agents_route(&agent, &[], json!({ "provider": "outside", "model": "default" })).await;
    start_turn(&id, &handle, "first prompt").await;
    ready.notified().await;

    let queued = handle
        .request(request(
            "turn/start",
            json!({ "threadId": id, "opId": "op-terminal-stop", "input": { "prompt": "survive pre-prompt cancel" } }),
            "op-terminal-stop",
        ))
        .await
        .expect("queued steer");
    assert!(matches!(queued, Reply::Value(ref v) if v["kind"] == "queued"), "{queued:?}");
    eventually_on_awaiting(
        || "durable queued steer".to_owned(),
        &[&world.rig.store.committed, handle.stepped()],
        || {
            world
                .rig
                .feeds
                .frames(id.as_str())
                .iter()
                .any(|(_, m, p)| m == "thread/queue/changed" && p["queued"].as_array().is_some_and(|q| !q.is_empty()))
                .then_some(())
        },
    )
    .await;

    gate.notify_one();
    // Turn 1 interrupts in round 2 before prompt send; the steer stays queued and drives Turn 2 to completion.
    until(&world, &handle, "interrupted turn 1 followed by surviving turn 2", || {
        let frames = world.rig.feeds.frames(id.as_str());
        frames.iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "interrupted")
            && frames.iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "completed")
    })
    .await;

    let records = world.rig.store.records(&id);
    let interrupted_idx = records
        .iter()
        .position(|(_, r)| matches!(r, Record::Run(run) if run.phase == mixdog_store::schema::record::RunPhase::Interrupted))
        .expect("turn 1 interrupted record");
    let round1_reply_idx = records
        .iter()
        .position(|(_, r)| matches!(r, Record::Item(item) if format!("{:?}", item.body).contains("round 1 reply")))
        .expect("round 1 reply flushed before turn 1 ended");
    assert!(round1_reply_idx < interrupted_idx, "round 1 reply must be preserved before turn 1 interrupts");

    let dequeue_idx =
        records.iter().position(|(_, r)| matches!(r, Record::Queue(q) if q.entry.is_none())).expect("surviving steer eventually dequeued for turn 2");
    assert!(
        dequeue_idx > interrupted_idx,
        "unsent terminal steer must NOT be dequeued before turn 1 interrupts (dequeue={dequeue_idx}, interrupted={interrupted_idx})"
    );

    let steer_item_idx = records
        .iter()
        .position(|(_, r)| matches!(r, Record::Item(item) if format!("{:?}", item.body).contains("survive pre-prompt cancel")))
        .expect("surviving steer recorded for turn 2");
    assert!(
        steer_item_idx > interrupted_idx,
        "unsent terminal steer must NOT be recorded in transcript before turn 1 interrupts (item={steer_item_idx}, interrupted={interrupted_idx})"
    );
    assert!(
        records.iter().any(|(_, r)| matches!(r, Record::Item(item) if format!("{:?}", item.body).contains("turn 2 reply"))),
        "surviving steer must complete in turn 2"
    );
}

/// Between-turn `hand_over()` attaches the compaction Goal/todo reminder when it summarizes a
/// prior conversation, matching `compact()` and `compact_mid_turn()`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn between_turn_hand_over_carries_compaction_goal_and_todo_reminder() {
    let agent = Arc::new(Agent { hand_over: true, ..Agent::default() });
    let header = json!({
        "provider": "scripted",
        "model": "m",
        "todo": { "phases": [{ "name": "Work", "tasks": [{ "content": "write the report", "status": "in_progress" }] }], "updatedAt": 1 },
    });
    let (world, id, handle) = on_agents_route(&agent, &["first answer"], header).await;

    start_turn(&id, &handle, "first question").await;
    until(&world, &handle, "the first turn's answer", || !lock(&world.ledger.0).is_empty()).await;

    *lock(&world.rig.compaction.heir_rows) = Some(vec![json!({ "role": "user", "content": "summary of turn 1" })]);
    *lock(&world.live_settings) = json!({ "provider": "outside", "model": "default" }).as_object().expect("a route").clone();
    let started =
        handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-2", "input": { "prompt": "continue" } }), "op-2")).await.expect("turn/start");
    assert!(matches!(started, Reply::Value(_)), "turn/start answers a value");
    until(&world, &handle, "the agent's hand-over turn", || !lock(&agent.turns).is_empty()).await;

    let handed = lock(&agent.handed_over).clone();
    assert!(
        matches!(handed.as_slice(), [(true, Ok(Some(summary)))] if summary.contains("summary of turn 1") && summary.contains("<todo_state>") && summary.contains("write the report")),
        "between-turn hand_over must carry the compaction todo reminder: {handed:?}"
    );
}

/// Finding 2 regression: once Terminal steering claims a queued entry as "sending" for the
/// continuation prompt, `thread/queue/delete` (both composer restore and plain delete) must not
/// return or remove it while delivery is in flight, and the continuation prompt commits it once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_terminal_sending_steer_cannot_be_restored_or_deleted_while_in_flight() {
    let r1_gate = Arc::new(tokio::sync::Notify::new());
    let r1_ready = Arc::new(tokio::sync::Notify::new());
    let r2_gate = Arc::new(tokio::sync::Notify::new());
    let r2_ready = Arc::new(tokio::sync::Notify::new());
    let agent = Arc::new(Agent {
        defer_replies: Mutex::new(VecDeque::from(["round 1 reply".to_owned(), "round 2 reply".to_owned()])),
        round1_gate: Some(r1_gate.clone()),
        round1_ready: Some(r1_ready.clone()),
        round2_pre_prompt_ready: Some(r2_ready.clone()),
        round2_pre_prompt_gate: Some(r2_gate.clone()),
        ..Agent::default()
    });
    let (world, id, handle) = on_agents_route(&agent, &[], json!({ "provider": "outside", "model": "default" })).await;
    start_turn(&id, &handle, "first prompt").await;
    r1_ready.notified().await;

    let queued = handle
        .request(request(
            "turn/start",
            json!({
                "threadId": id,
                "opId": "op-sending-steer",
                "input": { "prompt": "in-flight terminal steer", "options": { "clientSubmissionId": "sub-sending-1" } }
            }),
            "op-sending-steer",
        ))
        .await
        .expect("queued steer");
    assert!(matches!(queued, Reply::Value(ref v) if v["kind"] == "queued"), "{queued:?}");
    eventually_on_awaiting(
        || "durable queued steer before round 1 ends".to_owned(),
        &[&world.rig.store.committed, handle.stepped()],
        || (handle.queue_durable_counts().0 == 1).then_some(()),
    )
    .await;
    let qid = world
        .rig
        .store
        .records(&id)
        .into_iter()
        .find_map(|(_, r)| match r {
            Record::Queue(q) if q.action == mixdog_store::schema::record::QueueAction::Enqueue => Some(q.qid.as_str().to_owned()),
            _ => None,
        })
        .expect("durable queue id");

    // Round 1 finishes -> outside.rs claims the steer as "sending" and pauses inside Round 2 before `on_prompt_sent`.
    r1_gate.notify_one();
    r2_ready.notified().await;

    // While claimed "sending", restoring all queued items or restoring/deleting by qid must not return or remove it.
    let restore_all = handle
        .request(request("thread/queue/delete", json!({ "threadId": id, "opId": "op-restore-all", "restore": true, "currentText": "" }), "op-restore-all"))
        .await
        .expect("restore all returns empty reply");
    assert!(
        matches!(restore_all, Reply::Value(ref v) if v["count"] == 0 && v["text"] == "" && v["ids"].as_array().is_some_and(Vec::is_empty)),
        "sending steer must not be returned to composer by restore-all: {restore_all:?}"
    );
    let restore_one = handle
        .request(request(
            "thread/queue/delete",
            json!({ "threadId": id, "opId": "op-restore-one", "queuedId": qid, "restore": true, "currentText": "" }),
            "op-restore-one",
        ))
        .await
        .expect("restore by id returns empty reply");
    assert!(
        matches!(restore_one, Reply::Value(ref v) if v["count"] == 0 && v["text"] == "" && v["ids"].as_array().is_some_and(Vec::is_empty)),
        "sending steer must not be returned to composer by id: {restore_one:?}"
    );
    let delete_one = handle
        .request(request("thread/queue/delete", json!({ "threadId": id, "opId": "op-delete-one", "queuedId": qid, "restore": false }), "op-delete-one"))
        .await;
    assert!(
        matches!(delete_one, Err(mixdog_core_api::error::CoreError::QueuedEntryNotFound { .. })),
        "plain delete of a sending steer must be refused as not found: {delete_one:?}"
    );

    // Allow Round 2 to invoke `on_prompt_sent` and complete.
    r2_gate.notify_one();
    until(&world, &handle, "turn 1 completes after round 2", || {
        world.rig.feeds.frames(id.as_str()).iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "completed")
    })
    .await;

    let turns = lock(&agent.turns).clone();
    assert_eq!(turns.len(), 2, "round 1 + round 2 continuation: {turns:?}");
    let round2_input = turns[1].1.to_string();
    assert!(!round2_input.contains("[delivery:"), "ordinary first delivery must not add delivery tag: {round2_input}");
    assert!(round2_input.contains("in-flight terminal steer"), "{round2_input}");

    let records = world.rig.store.records(&id);
    let cancelled_dequeues = records
        .iter()
        .filter(|(_, r)| {
            matches!(
                r,
                Record::Queue(q)
                    if q.qid.as_str() == qid
                        && q.action == mixdog_store::schema::record::QueueAction::Dequeue
                        && q.reason == Some(mixdog_store::schema::record::DequeueReason::Cancelled)
            )
        })
        .count();
    assert_eq!(cancelled_dequeues, 0, "sending steer must never be cancelled-dequeued");
    let steer_rows = records
        .iter()
        .filter(|(_, r)| {
            matches!(
                r,
                Record::Item(item)
                    if matches!(&item.body, Slot::Inline(body) if body["role"] == "user" && body["content"] == "in-flight terminal steer")
            )
        })
        .count();
    assert_eq!(steer_rows, 1, "in-flight steer must commit to transcript exactly once");
    assert_eq!(handle.queue_durable_counts(), (0, 0), "queue must be empty after commit");
}

/// A queued entry restored after a restart:
/// - An ordinary queued entry (never dispatched before crash) runs automatically with the user's words
///   unchanged (no `[delivery: ...]` tag and no `meta.deliveryIds`).
/// - An entry whose dispatch was already in flight before the crash (`dispatchIntent` present) is held
///   uncertain on restart and carries `[delivery: <id> — ignore if already received]` (matching
///   `clientSubmissionId` when present, else `qid`) only when the user explicitly resends it, while
///   keeping the stored user transcript row free of the tag text.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_restored_queue_entry_after_restart_carries_delivery_tag() {
    for (case_name, submission_id, prompt_text) in
        [("with-submission-id", Some("sub-restart-tag-1"), "survive restart with submission id"), ("fallback-qid", None, "survive restart with qid")]
    {
        let gate = Arc::new(tokio::sync::Notify::new());
        let ready = Arc::new(tokio::sync::Notify::new());
        let agent1 = Arc::new(Agent { round1_gate: Some(gate.clone()), round1_ready: Some(ready.clone()), ..Agent::default() });
        let (world1, id, handle1) = on_agents_route(&agent1, &[], json!({ "provider": "outside", "model": "default" })).await;
        start_turn(&id, &handle1, "initial prompt").await;
        ready.notified().await;

        let input = match submission_id {
            Some(sub) => json!({ "prompt": prompt_text, "options": { "clientSubmissionId": sub } }),
            None => json!({ "prompt": prompt_text }),
        };
        let queued = handle1
            .request(request("turn/start", json!({ "threadId": id, "opId": format!("op-q-{case_name}"), "input": input }), &format!("op-q-{case_name}")))
            .await
            .expect("queued steer");
        assert!(matches!(queued, Reply::Value(ref v) if v["kind"] == "queued"), "{case_name}: {queued:?}");
        eventually_on_awaiting(
            || format!("{case_name}: durable queued steer"),
            &[&world1.rig.store.committed, handle1.stepped()],
            || (handle1.queue_durable_counts().0 == 1).then_some(()),
        )
        .await;

        // Snapshot durable records right at the simulated crash point (turn 1 running, steer durably queued, no dequeue).
        let on_disk = world1.rig.store.records(&id);
        let (qid_id, queued_entry) = on_disk
            .iter()
            .find_map(|(_, r)| match r {
                Record::Queue(q) if q.action == mixdog_store::schema::record::QueueAction::Enqueue => {
                    let Slot::Inline(entry) = q.entry.as_ref()? else { return None };
                    Some((q.qid.clone(), entry.clone()))
                }
                _ => None,
            })
            .expect("durable queue entry");
        let qid = qid_id.as_str().to_owned();
        assert!(
            !on_disk.iter().any(|(_, r)| matches!(r, Record::Queue(q) if q.action == mixdog_store::schema::record::QueueAction::Dequeue)),
            "{case_name}: steer must still be queued at crash point"
        );

        gate.notify_one();
        world1.directory.shutdown().await;

        // (a) Ordinary queued entry (never dispatched before crash): auto-runs after restart with exact user words
        // and no `[delivery: ...]` tag.
        {
            let agent2 = Arc::new(Agent::default());
            OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent2.clone()));
            let world2 = turn_world_full(scripted(&[]), Arc::new(NoMcp), Vec::new(), false, None, None, Arc::new(MockFileService::default()), false).await;
            for (_, record) in &on_disk {
                world2.rig.store.append_record(&id, record.clone());
            }
            let handle2 = world2.directory.open_handle(&id, &CallContext::internal("test")).await.expect("open_handle");
            eventually_on_awaiting(|| format!("{case_name}: crash recovery completes (ordinary)"), &[handle2.stepped()], || handle2.recovered().then_some(()))
                .await;
            let resumed = handle2
                .request(request("thread/resume", json!({ "threadId": id, "window": { "lastItems": 32 } }), &format!("op-resume-ord-{case_name}")))
                .await
                .expect("thread/resume");
            assert!(matches!(resumed, Reply::Subscribe(_)), "{case_name}: {resumed:?}");

            until(&world2, &handle2, &format!("{case_name}: ordinary restarted queue entry completes"), || {
                !lock(&agent2.turns).is_empty()
                    && world2.rig.feeds.frames(id.as_str()).iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "completed")
            })
            .await;

            let turns = lock(&agent2.turns).clone();
            assert_eq!(turns.len(), 1, "{case_name}: expected restored ordinary entry to run once: {turns:?}");
            assert_eq!(
                turns[0].1["content"].as_str(),
                Some(prompt_text),
                "{case_name}: ordinary restored entry must send user's words unchanged without delivery tag: {:?}",
                turns[0].1
            );
            assert!(turns[0].1.pointer("/meta/deliveryIds").is_none(), "{case_name}: ordinary outgoing prompt must not carry meta.deliveryIds");
            let stored_row = world2
                .rig
                .store
                .records(&id)
                .into_iter()
                .find_map(|(_, r)| match r {
                    Record::Item(item) => match item.body {
                        Slot::Inline(body) if body["role"] == "user" && body["content"].as_str() == Some(prompt_text) => Some(body),
                        _ => None,
                    },
                    _ => None,
                })
                .expect("stored user transcript row for ordinary restored entry");
            assert!(stored_row.pointer("/meta/deliveryIds").is_none(), "{case_name}: ordinary stored row must not carry meta.deliveryIds: {stored_row}");
            world2.directory.shutdown().await;
        }

        // (b) Crash-uncertain entry (`dispatchIntent` durably journaled before crash): held on restart and carries
        // `[delivery: <expected_id> — ignore if already received]` only when explicitly resent by the user.
        {
            let expected_id = submission_id.unwrap_or(qid.as_str());
            let expected_tag = format!("[delivery: {expected_id} — ignore if already received]");
            let mut uncertain_entry = queued_entry;
            uncertain_entry["dispatchIntent"] = json!({ "deliveryIds": [expected_id] });

            let agent3 = Arc::new(Agent::default());
            OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent3.clone()));
            let world3 = turn_world_full(scripted(&[]), Arc::new(NoMcp), Vec::new(), false, None, None, Arc::new(MockFileService::default()), false).await;
            for (_, record) in &on_disk {
                world3.rig.store.append_record(&id, record.clone());
            }
            world3.rig.store.append_record(
                &id,
                Record::Queue(mixdog_store::schema::record::QueueRecord {
                    qid: qid_id.clone(),
                    action: mixdog_store::schema::record::QueueAction::Update,
                    reason: None,
                    op: None,
                    entry: Some(Slot::Inline(uncertain_entry)),
                }),
            );
            let handle3 = world3.directory.open_handle(&id, &CallContext::internal("test")).await.expect("open_handle");
            eventually_on_awaiting(|| format!("{case_name}: crash recovery completes (uncertain)"), &[handle3.stepped()], || handle3.recovered().then_some(()))
                .await;
            let resumed = handle3
                .request(request("thread/resume", json!({ "threadId": id, "window": { "lastItems": 32 } }), &format!("op-resume-unc-{case_name}")))
                .await
                .expect("thread/resume");
            assert!(matches!(resumed, Reply::Subscribe(_)), "{case_name}: {resumed:?}");
            assert!(lock(&agent3.turns).is_empty(), "{case_name}: crash-uncertain entry must stay held on restart");

            mixdog_core_api::RunControl::steer(handle3.as_ref(), None, json!({ "queuedId": qid }), OpId::from(format!("op-resend-{case_name}")))
                .expect("explicit user resend");
            until(&world3, &handle3, &format!("{case_name}: resent uncertain entry completes"), || {
                !lock(&agent3.turns).is_empty()
                    && world3.rig.feeds.frames(id.as_str()).iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "completed")
            })
            .await;

            let turns = lock(&agent3.turns).clone();
            assert_eq!(turns.len(), 1, "{case_name}: expected resent uncertain entry to run once: {turns:?}");
            let outgoing_content = turns[0].1["content"].as_str().expect("outgoing prompt string");
            assert_eq!(
                outgoing_content,
                format!("{expected_tag}\n{prompt_text}"),
                "{case_name}: resent uncertain outgoing prompt must carry {expected_tag} and prompt text, got: {outgoing_content}"
            );
            assert!(
                turns[0].1.pointer("/meta/deliveryIds").is_none(),
                "{case_name}: outgoing prompt strips meta.deliveryIds after prepending tag so ACP does not double-tag: {:?}",
                turns[0].1
            );
            let stored_row = world3
                .rig
                .store
                .records(&id)
                .into_iter()
                .find_map(|(_, r)| match r {
                    Record::Item(item) => match item.body {
                        Slot::Inline(body) if body["role"] == "user" && body["content"].as_str() == Some(prompt_text) => Some(body),
                        _ => None,
                    },
                    _ => None,
                })
                .expect("stored user transcript row for resent uncertain entry");
            assert_eq!(
                stored_row.pointer("/meta/deliveryIds"),
                Some(&json!([expected_id])),
                "{case_name}: stored row for uncertain resend must carry meta.deliveryIds matching {expected_id}"
            );
            world3.directory.shutdown().await;
        }
    }
}

/// ACP send-now (`turn/steer` -> `prioritize`): when two messages are queued behind a running ACP turn and the
/// user prioritizes the second entry, round 1 cancels and sets `report.send_now = Some(second_qid)`, round 2
/// sends ONLY the prioritized entry alone (never bundling the earlier queued entry), and the earlier entry
/// follows on the next round.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_send_now_sends_only_prioritized_entry_alone() {
    let r1_ready = Arc::new(tokio::sync::Notify::new());
    let agent = Arc::new(Agent {
        round1_ready: Some(r1_ready.clone()),
        round1_wait_send_now: true,
        defer_replies: Mutex::new(VecDeque::from(["round 2 reply".to_owned(), "round 3 reply".to_owned()])),
        ..Agent::default()
    });
    let (world, id, handle) = on_agents_route(&agent, &[], json!({ "provider": "outside", "model": "default" })).await;
    start_turn(&id, &handle, "running turn").await;
    r1_ready.notified().await;

    for (op, text) in [("op-sn-q1", "first queued"), ("op-sn-q2", "second send now")] {
        let queued = handle.request(request("turn/start", json!({ "threadId": id, "opId": op, "input": { "prompt": text } }), op)).await.expect("queued");
        assert!(matches!(queued, Reply::Value(ref v) if v["kind"] == "queued"), "{queued:?}");
    }
    eventually_on_awaiting(
        || "both messages durably queued".to_owned(),
        &[&world.rig.store.committed, handle.stepped()],
        || (handle.queue_durable_counts().0 == 2).then_some(()),
    )
    .await;
    let second_qid = world
        .rig
        .store
        .records(&id)
        .into_iter()
        .filter_map(|(_, r)| match r {
            Record::Queue(q) if q.action == mixdog_store::schema::record::QueueAction::Enqueue => Some((q.qid.as_str().to_owned(), q.entry)),
            _ => None,
        })
        .find_map(|(qid, entry)| match entry {
            Some(Slot::Inline(v)) if v["message"] == "second send now" => Some(qid),
            _ => None,
        })
        .expect("second qid");

    mixdog_core_api::RunControl::steer(handle.as_ref(), None, json!({ "queuedId": second_qid }), OpId::from("op-sn-go")).expect("prioritize");

    until(&world, &handle, "all rounds complete after send-now", || {
        world.rig.feeds.frames(id.as_str()).iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "completed")
    })
    .await;

    let turns = lock(&agent.turns).clone();
    assert_eq!(turns.len(), 3, "round 1 (cancelled) + round 2 (send-now alone) + round 3 (remaining queued): {turns:?}");
    let round2 = turns[1].1.to_string();
    assert!(round2.contains("second send now"), "round 2 must carry prioritized entry: {round2}");
    assert!(!round2.contains("first queued"), "send-now round 2 must send prioritized entry ALONE: {round2}");
    let round3 = turns[2].1.to_string();
    assert!(round3.contains("first queued"), "round 3 delivers the remaining queued entry: {round3}");
}

/// Turn-end ACP steer delivery: a long typed user message (32 KiB) is NEVER truncated for the agent, in a mixed batch or
/// alone, while shown whole in the transcript. The labels of the batch's parts are owned by
/// `outside_terminal_drain_distinguishes_user_steers_notifications_and_meta_prompts`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_terminal_steer_preserves_long_message_and_labels_runtime_notices() {
    use mixdog_agent::env::SteerMode;
    use mixdog_core_session::session::SteerInput;

    let long_text = format!("HEAD-{}TAIL", "x".repeat(32 * 1024));
    let mut typed_meta = serde_json::Map::new();
    typed_meta.insert(mixdog_agent::message_row::TYPED.to_owned(), json!(true));
    let mut steers = vec![
        SteerInput {
            mode: SteerMode::Prompt,
            content: json!(long_text.clone()),
            text: None,
            queued_ids: vec![mixdog_core_api::ids::QueuedId::from("q-long")],
            execution: None,
            submitted_at: None,
            message_id: None,
            originals_missing: 0,
            transcript_meta: Some(Value::Object(typed_meta)),
            redelivery: false,
        },
        SteerInput {
            mode: SteerMode::Prompt,
            content: json!("runtime status notice"),
            text: None,
            queued_ids: vec![mixdog_core_api::ids::QueuedId::from("q-notice")],
            execution: None,
            submitted_at: None,
            message_id: None,
            originals_missing: 0,
            transcript_meta: None,
            redelivery: false,
        },
        SteerInput {
            mode: SteerMode::TaskNotification,
            content: json!("background job finished"),
            text: None,
            queued_ids: vec![mixdog_core_api::ids::QueuedId::from("q-task")],
            execution: None,
            submitted_at: None,
            message_id: None,
            originals_missing: 0,
            transcript_meta: None,
            redelivery: false,
        },
    ];
    let formatted = super::super::outside::input_from_steers(&steers, &[]);
    let parts = formatted["content"].as_array().expect("labelled mixed parts array");
    assert_eq!(parts.len(), 3, "{parts:?}");
    let user_part = parts[0]["text"].as_str().expect("user part");
    assert!(user_part.contains(&long_text), "32 KiB user message must never be truncated");
    let quoted = "<task-notification>\n<task-id>t1</task-id>\n<status>completed</status>\n<summary>Shell task \"x\"</summary>\n</task-notification>";
    steers[1].content = json!(quoted);
    let formatted = super::super::outside::input_from_steers(&steers, &[]);
    assert!(formatted["content"][1]["text"].as_str().is_some_and(|text| text.ends_with(quoted)), "a notice that is no completion goes as it is: {formatted}");

    // End-to-end delivery through outside.rs for the 32 KiB user message.
    let r1_gate = Arc::new(tokio::sync::Notify::new());
    let r1_ready = Arc::new(tokio::sync::Notify::new());
    let agent = Arc::new(Agent {
        defer_replies: Mutex::new(VecDeque::from(["r1".to_owned(), "r2".to_owned()])),
        round1_gate: Some(r1_gate.clone()),
        round1_ready: Some(r1_ready.clone()),
        ..Agent::default()
    });
    let (world, id, handle) = on_agents_route(&agent, &[], json!({ "provider": "outside", "model": "default" })).await;
    start_turn(&id, &handle, "first").await;
    r1_ready.notified().await;

    handle
        .request(request("turn/start", json!({ "threadId": id, "opId": "op-long", "input": { "prompt": long_text } }), "op-long"))
        .await
        .expect("queue long message");
    eventually_on_awaiting(
        || "long message durably queued".to_owned(),
        &[&world.rig.store.committed, handle.stepped()],
        || (handle.queue_durable_counts().0 == 1).then_some(()),
    )
    .await;
    r1_gate.notify_one();
    until(&world, &handle, "turn completes with full 32 KiB continuation", || {
        world.rig.feeds.frames(id.as_str()).iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "completed")
    })
    .await;

    let turns = lock(&agent.turns).clone();
    assert_eq!(turns.len(), 2);
    let sent_text = turns[1].1["content"].as_str().expect("round 2 prompt string");
    assert!(sent_text.contains(&long_text), "agent must receive full 32 KiB message without truncation");
    let stored = world.rig.store.records(&id).into_iter().find_map(|(_, r)| match r {
        Record::Item(item) => match item.body {
            Slot::Inline(body) if body["role"] == "user" && body["content"].as_str() == Some(long_text.as_str()) => Some(body),
            _ => None,
        },
        _ => None,
    });
    assert!(stored.is_some(), "transcript must also hold the full 32 KiB user message");
}

/// Finding 6 regression: `[delivery: <id> — ignore if already received]` must NOT be added to ordinary
/// queued deliveries (the agent sees the user's words unchanged), and MUST be added only on a user resend
/// of a delivery-uncertain entry.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_delivery_tag_omitted_on_ordinary_delivery_and_kept_on_uncertain_resend() {
    let r1_gate = Arc::new(tokio::sync::Notify::new());
    let r1_ready = Arc::new(tokio::sync::Notify::new());
    let agent = Arc::new(Agent {
        defer_replies: Mutex::new(VecDeque::from(["r1 reply".to_owned(), "r2 reply".to_owned(), "r3 reply".to_owned()])),
        round1_gate: Some(r1_gate.clone()),
        round1_ready: Some(r1_ready.clone()),
        round2_possibly_sent: true,
        ..Agent::default()
    });
    let (world, id, handle) = on_agents_route(&agent, &[], json!({ "provider": "outside", "model": "default" })).await;
    start_turn(&id, &handle, "turn one").await;
    r1_ready.notified().await;

    handle
        .request(request(
            "turn/start",
            json!({
                "threadId": id,
                "opId": "op-f6-q",
                "input": { "prompt": "exact user words", "options": { "clientSubmissionId": "sub-f6-1" } }
            }),
            "op-f6-q",
        ))
        .await
        .expect("queue follow-up");
    eventually_on_awaiting(
        || "follow-up queued".to_owned(),
        &[&world.rig.store.committed, handle.stepped()],
        || (handle.queue_durable_counts() == (1, 0)).then_some(()),
    )
    .await;
    r1_gate.notify_one();

    // Round 2 receives ordinary first delivery WITHOUT `[delivery: ...]`, then simulates drop (`PossiblySent`)
    // leaving the entry uncertain and held.
    until(&world, &handle, "turn 1 fails after round 2 PossiblySent", || {
        world.rig.feeds.frames(id.as_str()).iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "failed")
    })
    .await;
    let first_attempt = lock(&agent.turns)[1].1.clone();
    let words = format!("{}\nexact user words", mixdog_agent::project::STEERING_NOTE);
    assert_eq!(first_attempt["content"], json!(words), "ordinary delivery must send user's words unchanged after the steering note: {first_attempt}");

    let qid = world
        .rig
        .store
        .records(&id)
        .into_iter()
        .find_map(|(_, r)| match r {
            Record::Queue(q) if q.action == mixdog_store::schema::record::QueueAction::Enqueue => Some(q.qid.as_str().to_owned()),
            _ => None,
        })
        .expect("queued id");

    // User explicitly resends the uncertain entry: this resend MUST include `[delivery: sub-f6-1 — ignore if already received]`.
    mixdog_core_api::RunControl::steer(handle.as_ref(), None, json!({ "queuedId": qid }), OpId::from("op-f6-resend")).expect("resend");
    until(&world, &handle, "resend turn completes", || world.rig.feeds.frames(id.as_str()).iter().filter(|(_, m, _)| m == "turn/completed").count() >= 2).await;
    let resend_input = lock(&agent.turns)[2].1.clone();
    assert_eq!(
        resend_input["content"],
        json!("[delivery: sub-f6-1 — ignore if already received]\nexact user words"),
        "user resend of uncertain entry must keep delivery tag: {resend_input}"
    );
}

/// Finding 7 regression:
/// (a) A failed model-context read on a continuation round must surface as `Err` from `hand_over()`
///     rather than empty history that silently skips the stored summary;
/// (b) A continuation-round `hand_over()` compaction must NOT store the unsent queued entry into
///     `Record::Compacted.replacement` before its prompt is sent, nor record it twice under two item ids.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_continuation_handoff_surfaces_context_read_error_and_does_not_store_unsent_queued_entry() {
    // (a) Failed context read surfaces as Err from hand_over() on continuation round.
    {
        let r1_gate = Arc::new(tokio::sync::Notify::new());
        let r1_ready = Arc::new(tokio::sync::Notify::new());
        let agent = Arc::new(Agent {
            hand_over: true,
            defer_replies: Mutex::new(VecDeque::from(["round 1 answer".to_owned(), "round 2 answer".to_owned()])),
            round1_gate: Some(r1_gate.clone()),
            round1_ready: Some(r1_ready.clone()),
            ..Agent::default()
        });
        let (world, id, handle) = on_agents_route(&agent, &[], json!({ "provider": "outside", "model": "default" })).await;
        *lock(&world.rig.compaction.heir_rows) = Some(vec![json!({ "role": "user", "content": "summary of round 1" })]);
        start_turn(&id, &handle, "first question").await;
        r1_ready.notified().await;

        handle
            .request(request("turn/start", json!({ "threadId": id, "opId": "op-f7a-q", "input": { "prompt": "queued next" } }), "op-f7a-q"))
            .await
            .expect("queue");
        eventually_on_awaiting(
            || "f7a queued".to_owned(),
            &[&world.rig.store.committed, handle.stepped()],
            || (handle.queue_durable_counts() == (1, 0)).then_some(()),
        )
        .await;
        world.rig.store.fail_context.store(true, Ordering::SeqCst);
        r1_gate.notify_one();

        until(&world, &handle, "f7a turn completes", || {
            world.rig.feeds.frames(id.as_str()).iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "completed")
        })
        .await;
        let handed = lock(&agent.handed_over).clone();
        assert_eq!(handed.len(), 2, "round 1 and round 2 hand_over observations: {handed:?}");
        assert!(
            matches!(&handed[1].1, Err(err) if err.contains("could not be read")),
            "failed context read must surface as context-read Err from hand_over(), not Ok(None): {:?}",
            handed[1]
        );
    }

    // (b) Continuation hand_over() must not store the unsent queued entry in Compaction.replacement
    //     or record it twice under two item ids.
    {
        let r1_gate = Arc::new(tokio::sync::Notify::new());
        let r1_ready = Arc::new(tokio::sync::Notify::new());
        let agent = Arc::new(Agent {
            hand_over: true,
            defer_replies: Mutex::new(VecDeque::from(["round 1 answer".to_owned(), "round 2 answer".to_owned()])),
            round1_gate: Some(r1_gate.clone()),
            round1_ready: Some(r1_ready.clone()),
            ..Agent::default()
        });
        let (world, id, handle) = on_agents_route(&agent, &[], json!({ "provider": "outside", "model": "default" })).await;
        *lock(&world.rig.compaction.heir_rows) = Some(vec![json!({ "role": "user", "content": "summary of round 1" })]);
        start_turn(&id, &handle, "first question").await;
        r1_ready.notified().await;

        handle
            .request(request("turn/start", json!({ "threadId": id, "opId": "op-f7b-q", "input": { "prompt": "queued continuation payload" } }), "op-f7b-q"))
            .await
            .expect("queue");
        eventually_on_awaiting(
            || "f7b queued".to_owned(),
            &[&world.rig.store.committed, handle.stepped()],
            || (handle.queue_durable_counts() == (1, 0)).then_some(()),
        )
        .await;
        r1_gate.notify_one();

        until(&world, &handle, "f7b turn completes", || {
            world.rig.feeds.frames(id.as_str()).iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "completed")
        })
        .await;

        let handed = lock(&agent.handed_over).clone();
        assert!(matches!(&handed[1].1, Ok(Some(_))), "continuation hand_over must produce a summary: {handed:?}");

        let records = world.rig.store.records(&id);
        let compacted_contains_queued = records.iter().any(|(_, r)| match r {
            Record::Compacted(c) => match &c.replacement {
                Slot::Inline(entries) => entries.iter().any(|entry| entry.body.to_string().contains("queued continuation payload")),
                Slot::Blob(_) => false,
            },
            _ => false,
        });
        assert!(!compacted_contains_queued, "unsent queued entry must never be stored in Record::Compacted.replacement before send");

        let queued_item_ids: Vec<String> = records
            .iter()
            .filter_map(|(_, r)| match r {
                Record::Item(item) => match &item.body {
                    Slot::Inline(body) if body["role"] == "user" && body["content"] == "queued continuation payload" => Some(item.iid.as_str().to_owned()),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        assert_eq!(queued_item_ids.len(), 1, "queued entry must be recorded exactly once under one ItemId: {queued_item_ids:?}");
    }
}
