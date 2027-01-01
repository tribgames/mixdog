//! An agent's final reply held until the turn settles: Stop hooks, steers, failed compactions.

use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_failed_outcome_flushes_pending_final_unmarked() {
    let agent = Arc::new(Agent { defer_replies: Mutex::new(VecDeque::from(["reply before failure".to_owned()])), fail_after_defer: true, ..Agent::default() });
    let (world, id, handle) = on_agents_route(&agent, &[], json!({ "provider": "outside", "model": "default" })).await;
    start_turn(&id, &handle, "go").await;
    until(&world, &handle, "failed run", || {
        world.rig.store.records(&id).iter().any(|(_, r)| matches!(r, Record::Run(run) if run.phase != mixdog_store::schema::record::RunPhase::Started))
    })
    .await;

    let assistant_frames: Vec<(String, Option<Value>)> = world
        .rig
        .feeds
        .frames(id.as_str())
        .into_iter()
        .filter(|(_, method, params)| method == "item/completed" && params["item"]["type"] == "agentMessage")
        .map(|(_, _, params)| {
            let text = params["item"]["text"].as_str().unwrap_or_default().to_owned();
            let turn_final = params["item"].pointer("/meta/ext/turnFinal").cloned();
            (text, turn_final)
        })
        .collect();
    assert_eq!(assistant_frames, vec![("reply before failure".to_owned(), None)], "Failed outcome must flush pending_final once unmarked");
    let run_phases: Vec<_> = world
        .rig
        .store
        .records(&id)
        .into_iter()
        .filter_map(|(_, r)| match r {
            Record::Run(run) if run.phase != mixdog_store::schema::record::RunPhase::Started => Some(run.phase),
            _ => None,
        })
        .collect();
    assert_eq!(run_phases, vec![mixdog_store::schema::record::RunPhase::Failed]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn flush_pending_final_on_cancelled_port_persists_reply_unmarked_and_reports_cancelled() {
    use mixdog_core_session::session::run::{ItemCommit, RunError};

    for turn_final in [false, true] {
        let rig = mixdog_core_session::session::testing::Rig::new();
        let done = Arc::new(tokio::sync::Notify::new());
        let seen_err = Arc::new(Mutex::new(None));
        rig.set_script(Arc::new({
            let (done, seen_err) = (done.clone(), seen_err.clone());
            move |run| {
                let (done, seen_err) = (done.clone(), seen_err.clone());
                Box::pin(async move {
                    run.port.input_durable().await.expect("input durable");
                    let end_port = run.port.closing();
                    let report = super::super::outside::OutsideReport {
                        pending_final: Some(Arc::new(Mutex::new(Some(ItemCommit {
                            iid: new_item_id(),
                            role: Some("assistant".into()),
                            model: true,
                            visible: true,
                            body: json!({ "role": "assistant", "content": format!("reply final={turn_final}") }),
                            prompt: None,
                        })))),
                        ..Default::default()
                    };
                    // Cancel fires right before flush_pending_final sends on `run.port`.
                    run.cancel.cancel();
                    let res = super::super::outside::flush_pending_final(&run.port, &end_port, &report, turn_final).await;
                    *lock(&seen_err) = Some(res);
                    done.notify_one();
                    RunOutcome::Interrupted
                })
            }
        }));
        let directory = SessionDirectory::new(rig.deps());
        let reply =
            directory.request(request("thread/start", json!({ "opId": "op-s", "kind": "task", "projectPath": "/ws" }), "op-s")).await.expect("thread/start");
        let Reply::Subscribe(sub) = reply else { panic!("subscribe") };
        let id = ThreadId::from(sub.result["thread"]["id"].as_str().unwrap());
        let handle = directory.handle(&id).expect("handle");
        handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-1", "input": { "prompt": "go" } }), "op-1")).await.expect("turn/start");
        done.notified().await;
        eventually_on_awaiting(|| "turn idle".to_owned(), &[handle.stepped()], || (!handle.turn_busy()).then_some(())).await;

        assert_eq!(*lock(&seen_err), Some(Err(RunError::Cancelled)), "turn_final={turn_final}");
        let assistant_frames: Vec<(String, Option<Value>)> = rig
            .feeds
            .frames(id.as_str())
            .into_iter()
            .filter(|(_, method, params)| method == "item/completed" && params["item"]["type"] == "agentMessage")
            .map(|(_, _, params)| (params["item"]["text"].as_str().unwrap_or_default().to_owned(), params["item"].pointer("/meta/ext/turnFinal").cloned()))
            .collect();
        assert_eq!(
            assistant_frames,
            vec![(format!("reply final={turn_final}"), None)],
            "cancelled flush must persist the reply exactly once unmarked (turn_final={turn_final})"
        );
        directory.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_cancel_during_stop_hook_preserves_reply_and_ends_interrupted() {
    let agent = Arc::new(Agent { defer_replies: Mutex::new(VecDeque::from(["reply before hook cancel".to_owned()])), ..Agent::default() });
    let cancel_agent = agent.clone();
    HOOK_PROCESSES.with(|slot| {
        *slot.borrow_mut() = Some(Arc::new(ScriptedHookProcesses::new(
            [String::new()],
            Some(Arc::new(move || {
                if let Some(cancel) = lock(&cancel_agent.seen_cancel).clone() {
                    cancel.cancel();
                }
            })),
        )));
    });
    let (world, id, handle) = on_agents_route(&agent, &[], json!({ "provider": "outside", "model": "default" })).await;
    write_stop_hook_config(world.workspace.path());
    start_turn(&id, &handle, "go").await;
    until(&world, &handle, "interrupted run", || {
        world.rig.store.records(&id).iter().any(|(_, r)| matches!(r, Record::Run(run) if run.phase != mixdog_store::schema::record::RunPhase::Started))
    })
    .await;

    let assistant_frames: Vec<(String, Option<Value>)> = world
        .rig
        .feeds
        .frames(id.as_str())
        .into_iter()
        .filter(|(_, method, params)| method == "item/completed" && params["item"]["type"] == "agentMessage")
        .map(|(_, _, params)| (params["item"]["text"].as_str().unwrap_or_default().to_owned(), params["item"].pointer("/meta/ext/turnFinal").cloned()))
        .collect();
    assert_eq!(assistant_frames, vec![("reply before hook cancel".to_owned(), None)]);
    let run_phases: Vec<_> = world
        .rig
        .store
        .records(&id)
        .into_iter()
        .filter_map(|(_, r)| match r {
            Record::Run(run) if run.phase != mixdog_store::schema::record::RunPhase::Started => Some(run.phase),
            _ => None,
        })
        .collect();
    assert_eq!(run_phases, vec![mixdog_store::schema::record::RunPhase::Interrupted]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_steer_flushes_pending_final_atomically_ahead_of_claimed_steer() {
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

    // Enqueue a steer while round 1 is active and wait for it to be durable and acked in the actor's queue
    // (without requiring `!handle.turn_busy()`, since round 1 is held open on `gate`).
    let queued = handle
        .request(request("turn/start", json!({ "threadId": id, "opId": "op-steer", "input": { "prompt": "steered follow-up" } }), "op-steer"))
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
    settled_turns(&world, &id, &handle, 1, covered_before).await;

    let completed: Vec<(String, String, Option<Value>)> = world
        .rig
        .feeds
        .frames(id.as_str())
        .into_iter()
        .filter(|(_, method, _)| method == "item/completed")
        .filter_map(|(_, _, params)| {
            let kind = params["item"]["type"].as_str()?.to_owned();
            let text = params["item"]["text"]
                .as_str()
                .or_else(|| params["item"]["content"].as_array().and_then(|arr| arr.first()).and_then(|p| p["text"].as_str()))
                .unwrap_or_default()
                .to_owned();
            let turn_final = params["item"].pointer("/meta/ext/turnFinal").cloned();
            Some((kind, text, turn_final))
        })
        .collect();
    let r1 = completed.iter().position(|(k, t, _)| k == "agentMessage" && t == "round 1 reply").expect("round 1 reply");
    let steer = completed.iter().position(|(k, t, _)| k == "userMessage" && t == "steered follow-up").expect("steer row");
    let r2 = completed.iter().position(|(k, t, _)| k == "agentMessage" && t == "round 2 final").expect("round 2 reply");
    assert!(r1 < steer && steer < r2, "expected round 1 reply -> steer -> round 2 final, got {completed:?}");
    assert_eq!(completed[r1].2, None, "continued round 1 reply must be unmarked");
    assert_eq!(completed[r2].2, Some(json!(true)), "ending round 2 reply must be marked turnFinal");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_stop_hook_notices_follow_unmarked_reply() {
    fn notice_text(p: &Value) -> Option<&str> {
        (p["item"]["type"] == "statusRow" && p["item"]["kind"] == "notice").then(|| p["item"].pointer("/meta/ext/text").and_then(Value::as_str)).flatten()
    }

    // 1. StopVerdict::Ignored (block without reason): reply (unmarked) precedes the warning notice.
    {
        let agent = Arc::new(Agent { defer_replies: Mutex::new(VecDeque::from(["reply before ignored stop".to_owned()])), ..Agent::default() });
        HOOK_PROCESSES.with(|slot| {
            *slot.borrow_mut() = Some(Arc::new(ScriptedHookProcesses::new([r#"{"decision":"block"}"#.to_owned()], None)));
        });
        let (world, id, handle) = on_agents_route(&agent, &[], json!({ "provider": "outside", "model": "default" })).await;
        write_stop_hook_config(world.workspace.path());
        let covered_before = handle.header_snapshot().get("turnCoverage").cloned();
        start_turn(&id, &handle, "go").await;
        settled_turns(&world, &id, &handle, 1, covered_before).await;

        let frames = world.rig.feeds.frames(id.as_str());
        let reply_pos = frames
            .iter()
            .position(|(_, m, p)| m == "item/completed" && p["item"]["type"] == "agentMessage" && p["item"]["text"] == "reply before ignored stop")
            .expect("assistant reply");
        let notice_pos = frames
            .iter()
            .position(|(_, m, p)| m == "item/completed" && notice_text(p).is_some_and(|t| t.contains("without a reason")))
            .expect("StopVerdict::Ignored warning notice");
        assert!(reply_pos < notice_pos, "StopVerdict::Ignored warning must follow the reply: {frames:?}");
        assert_eq!(frames[reply_pos].2["item"].pointer("/meta/ext/turnFinal"), None, "reply followed by notice must be unmarked");
    }

    // 2. STOP_CONTINUATION_LIMIT (9 blocks with reason): final round's reply (unmarked) precedes the limit notice.
    {
        let replies: VecDeque<String> = (1..=9).map(|i| format!("round {i} reply")).collect();
        let hook_outputs: Vec<String> = (1..=9).map(|_| r#"{"decision":"block","reason":"keep going"}"#.to_owned()).collect();
        let agent = Arc::new(Agent { defer_replies: Mutex::new(replies), ..Agent::default() });
        HOOK_PROCESSES.with(|slot| {
            *slot.borrow_mut() = Some(Arc::new(ScriptedHookProcesses::new(hook_outputs, None)));
        });
        let (world, id, handle) = on_agents_route(&agent, &[], json!({ "provider": "outside", "model": "default" })).await;
        write_stop_hook_config(world.workspace.path());
        let covered_before = handle.header_snapshot().get("turnCoverage").cloned();
        start_turn(&id, &handle, "go").await;
        settled_turns(&world, &id, &handle, 1, covered_before).await;

        let frames = world.rig.feeds.frames(id.as_str());
        let reply9_pos = frames
            .iter()
            .position(|(_, m, p)| m == "item/completed" && p["item"]["type"] == "agentMessage" && p["item"]["text"] == "round 9 reply")
            .expect("round 9 reply");
        let limit_notice_pos = frames
            .iter()
            .position(|(_, m, p)| m == "item/completed" && notice_text(p).is_some_and(|t| t.contains("continuations in this turn")))
            .expect("Stop continuation limit notice");
        assert!(reply9_pos < limit_notice_pos, "Stop continuation limit notice must follow round 9 reply: {frames:?}");
        assert!(
            !frames.iter().any(|(_, m, p)| m == "item/completed" && p["item"].pointer("/meta/ext/turnFinal") == Some(&json!(true))),
            "no reply may be marked turnFinal when followed by the continuation-limit notice"
        );
    }
}

/// Regression: when `History::compact_mid_turn` fails (no summary route succeeds), `agentSession` and
/// `lastContextTokens` remain untouched, no `Record::Compacted` is written, continuation rounds within the same turn
/// see compaction suppressed (no storm), the held final reply is still saved once as `turnFinal`, and the next turn
/// follows the normal compaction schedule.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_turn_failed_compaction_keeps_agent_session_and_suppresses_same_turn_storm() {
    const HELD: &str = mixdog_core_session::session::turn_ops::AGENT_SESSION;
    let agent = Arc::new(Agent {
        mid_turn_compact_window: Some(256_000),
        defer_replies: Mutex::new(VecDeque::from(["round 1 kept reply".to_owned(), "round 2 final reply".to_owned()])),
        ..Agent::default()
    });
    let header = json!({
        "provider": "outside",
        "model": "default",
        "contextWindow": 256_000,
        "compactBoundaryTokens": 256_000,
        "lastContextTokens": 256_000,
        HELD: { "agent": "outside", "sessionId": "s-keep" },
    });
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
    write_stop_hook_config(world.workspace.path());
    let (id, handle) = started_thread(&world, header).await;
    // No compactor / summary route available -> compact_for_heir returns Ok(None) -> compact_mid_turn returns Err.
    *lock(&world.rig.compaction.heir_rows) = None;

    let covered_before = handle.header_snapshot().get("turnCoverage").cloned();
    start_turn(&id, &handle, "long work").await;
    settled_turns(&world, &id, &handle, 1, covered_before).await;

    // Round 1 saw trigger and failed; Round 2 (same turn continuation) saw both due and auto_compaction_trigger suppressed.
    let seen_due = lock(&agent.seen_due).clone();
    assert_eq!(seen_due, vec![Some((256_000, 256_000)), None], "same-turn continuation must suppress compaction_due after failure");
    let seen_triggers = lock(&agent.seen_auto_triggers).clone();
    assert_eq!(seen_triggers, vec![Some(256_000), None], "same-turn continuation must suppress auto_compaction_trigger after failure");
    let compacted = lock(&agent.mid_turn_compacted).clone();
    assert!(compacted.iter().all(Result::is_err), "compaction failed on every attempt: {compacted:?}");

    // Old agentSession and lastContextTokens stayed intact; no Record::Compacted or agentSession unset was written.
    let live_header = handle.live_header().header();
    assert_eq!(live_header.get(HELD).and_then(|v| v.get("sessionId")), Some(&json!("s-keep")), "agentSession must be kept on failure");
    assert_eq!(live_header.get("lastContextTokens"), Some(&json!(256_000)), "lastContextTokens must not be reset on failure");
    let records = world.rig.store.records(&id);
    assert!(!records.iter().any(|(_, r)| matches!(r, Record::Compacted(_))), "no Record::Compacted on failure");
    assert!(
        !records.iter().any(|(_, r)| matches!(r, Record::Meta(meta) if matches!(&meta.change, Slot::Inline(change) if change.unset.iter().any(|k| k == HELD)))),
        "agentSession must not be unset on failure"
    );

    // Final reply was still saved once with turnFinal on the last round.
    let finals: Vec<String> = world
        .rig
        .feeds
        .frames(id.as_str())
        .into_iter()
        .filter_map(|(_, m, p)| {
            (m == "item/completed" && p["item"]["type"] == "agentMessage" && p["item"].pointer("/meta/ext/turnFinal") == Some(&json!(true)))
                .then(|| p["item"]["text"].as_str().unwrap_or_default().to_owned())
        })
        .collect();
    assert_eq!(finals, vec!["round 2 final reply".to_owned()], "held final reply must be saved once with turnFinal");

    // Next turn follows the normal schedule: once a summary route succeeds, Record::Compacted is saved before agentSession is unset.
    *lock(&world.rig.compaction.heir_rows) = Some(vec![json!({ "role": "user", "content": "next turn summary" })]);
    lock(&agent.defer_replies).push_back("turn 2 reply".to_owned());
    let covered_before2 = handle.header_snapshot().get("turnCoverage").cloned();
    let started2 =
        handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-2", "input": { "prompt": "next turn" } }), "op-2")).await.expect("turn/start");
    assert!(matches!(started2, Reply::Value(_)), "turn/start answers a value");
    settled_turns(&world, &id, &handle, 2, covered_before2).await;

    assert_eq!(lock(&agent.seen_due).last().copied(), Some(Some((256_000, 256_000))), "next turn resumes normal compaction schedule");
    assert!(!handle.live_header().header().contains_key(HELD), "agentSession unset once summary is saved on next turn");
    let records2 = world.rig.store.records(&id);
    let stored = records2.iter().position(|(_, r)| matches!(r, Record::Compacted(_))).expect("Record::Compacted on next turn");
    let left = records2
        .iter()
        .position(|(_, r)| matches!(r, Record::Meta(meta) if matches!(&meta.change, Slot::Inline(change) if change.unset.iter().any(|k| k == HELD))))
        .expect("agentSession unset on next turn");
    assert!(stored < left, "summary must be stored before agentSession is unset");
}

/// Regression: cancelling a turn while `History::compact_mid_turn` is parked on `ProducerMsg::Compacted` (so the
/// compaction future is dropped before `fold_compacted` or any trailing step can run) still commits `Record::Compacted`
/// and the `Record::Meta` unsetting `agentSession` + resetting `lastContextTokens = 0` atomically in one outbox unit,
/// with `Record::Compacted` preceding `Record::Meta`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_turn_cancel_right_after_compaction_commit_leaves_session_unset_atomically() {
    const HELD: &str = mixdog_core_session::session::turn_ops::AGENT_SESSION;
    let compact_cancelled = Arc::new(tokio::sync::Notify::new());
    let agent = Arc::new(Agent { mid_turn_compact_window: Some(256_000), mid_turn_compact_cancelled: Some(compact_cancelled.clone()), ..Agent::default() });
    let header = json!({
        "provider": "outside",
        "model": "default",
        "promptIdentity": {},
        "promptStable": "stable before cancel",
        "contextWindow": 256_000,
        "compactBoundaryTokens": 256_000,
        "lastContextTokens": 210_000,
        HELD: { "agent": "outside", "sessionId": "s-cancel-atomic" },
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
    *lock(&world.rig.compaction.heir_rows) = Some(vec![json!({ "role": "user", "content": "atomic cancel summary" })]);

    // Hold the outbox batch containing Record::Compacted before it finishes committing.
    let (arrived, go) = world.rig.store.hold_record(|record| matches!(record, Record::Compacted(_)));
    start_turn(&id, &handle, "cancel during compaction").await;

    tokio::time::timeout(Duration::from_secs(10), arrived.notified()).await.expect("Record::Compacted batch reached store");
    // Cancel the turn and prove `compact_mid_turn`'s future is dropped before the paused commit is released.
    let cancel = lock(&agent.seen_cancel).clone().expect("turn cancel token captured");
    cancel.cancel();
    tokio::time::timeout(Duration::from_secs(10), compact_cancelled.notified()).await.expect("compact_mid_turn future dropped on cancel before commit release");
    go.send(()).expect("release held compaction batch");
    until(&world, &handle, "interrupted run after compaction cancel", || {
        world.rig.store.records(&id).iter().any(|(_, r)| matches!(r, Record::Run(run) if run.phase != mixdog_store::schema::record::RunPhase::Started))
            && !handle.live_header().header().contains_key(HELD)
    })
    .await;

    let live_header = handle.live_header().header();
    // The stop came before the agent did anything: read against the stored summary, nothing stands behind it and the prompt is
    // handed back.
    let context = world.directory.model_context(&id).read().await.expect("the stored context");
    assert!(context.is_empty(), "{context:?}");
    assert!(!live_header.contains_key(HELD), "agentSession must be unset atomically with Record::Compacted even when cancelled");
    assert_eq!(live_header.get("lastContextTokens"), Some(&json!(210_000)), "the reading is the one of the context that is back");
    assert_eq!(live_header.get("compactionFoldPending"), None, "a compaction handed back with its prompt owes no fold");
    assert_eq!(live_header["compaction"].get("compactCount"), None, "nor is it counted: {}", live_header["compaction"]);

    let records = world.rig.store.records(&id);
    let stored = records.iter().position(|(_, r)| matches!(r, Record::Compacted(_))).expect("Record::Compacted written");
    let left = records
        .iter()
        .position(|(_, r)| {
            matches!(
                r,
                Record::Meta(meta)
                    if matches!(&meta.change, Slot::Inline(change)
                        if change.unset.iter().any(|k| k == HELD)
                            && change.set.get("lastContextTokens") == Some(&json!(0))
                            && change.set.get("compactionFoldPending") == Some(&json!(true))
                            && change.set["compaction"]["compactCount"] == json!(1)
                            && change.set["compaction"]["lastCompactAt"].is_number())
            )
        })
        .expect("atomic Record::Meta unsetting agentSession and resetting lastContextTokens");
    assert!(stored < left, "Record::Compacted ({stored}) must precede paired Record::Meta ({left})");
}

/// A stop while the store holds an agent's summary: the turn's end waits for what comes of the save, then hands the prompt back,
/// and the conversation is the one from before the turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_during_the_save_of_an_agents_summary_ends_the_turn_only_after_it() {
    let returned = Arc::new(tokio::sync::Notify::new());
    let agent = Arc::new(Agent { mid_turn_compact_window: Some(256_000), mid_turn_compact_cancelled: Some(returned.clone()), ..Agent::default() });
    let header = json!({ "provider": "outside", "model": "default", "contextWindow": 256_000, "compactBoundaryTokens": 256_000, "lastContextTokens": 210_000, "lastHandoff": "earlier" });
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
    let internal = |method: &'static str, params: Value| CoreRequest { method: Method(method), params, op: None, ctx: CallContext::internal("test") };
    let said = json!([{ "role": "user", "content": "said before" }, { "role": "assistant", "content": "answered before" }]);
    handle.request(internal("thread/inheritedRows/append", json!({ "messages": said }))).await.expect("the conversation so far");
    let context = || async { format!("{:?}", world.directory.model_context(&id).read().await.expect("the context")) };
    let conversation = context().await;
    let summary: Vec<Value> = ["summary", "of", "more rows than it takes out"].map(|text| json!({ "role": "user", "content": text })).into();
    *lock(&world.rig.compaction.heir_rows) = Some(summary);

    let (arrived, go) = world.rig.store.hold_record(|record| matches!(record, Record::Compacted(_)));
    let started = handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-1", "input": { "prompt": "new work" } }), "op-1")).await;
    let Reply::Value(started) = started.expect("turn/start") else { panic!("turn/start answers a value") };
    tokio::time::timeout(Duration::from_secs(30), arrived.notified()).await.expect("the summary reached the store");
    let turn = mixdog_protocol::TurnId::from(started["turnId"].as_str().expect("turn id"));
    mixdog_core_api::RunControl::interrupt(&*handle, &turn, Some(true)).expect("the stop");
    tokio::time::timeout(Duration::from_secs(30), returned.notified()).await.expect("the agent's run ended with the save still held");
    // The turn's end has every chance to go ahead of the save here; a header write accepted now stands before it only if it did not.
    for _ in 0..1_000 {
        tokio::task::yield_now().await;
    }
    let patch = internal("thread/header/patch", json!({ "threadId": id, "set": { "markedDuringTheSave": true } }));
    let mut marking = Box::pin(handle.request(patch));
    assert!(futures::poll!(&mut marking).is_pending(), "it waits for the save ahead of it");
    // Answered behind the mark, in the order they were asked: the mark is accepted, not only on its way, when the save goes on.
    let behind = internal("thread/header/patch", json!({ "threadId": id, "set": {}, "whileIdle": true }));
    let Reply::Value(standing) = handle.request(behind).await.expect("where the thread stands") else { panic!("a patch answers a value") };
    assert_eq!(standing, json!({ "moved": true }), "the turn has not ended while its summary is being saved");
    go.send(()).expect("the store goes on");
    marking.await.expect("the mark");
    until(&world, &handle, "the stopped turn's end", || true).await;

    let records = world.rig.store.records(&id);
    let header_write = |found: &dyn Fn(&mixdog_store::schema::record::HeaderChange) -> bool| {
        records.iter().position(|(_, record)| matches!(record, Record::Meta(meta) if matches!(&meta.change, Slot::Inline(change) if found(change))))
    };
    let marked = header_write(&|change| change.set.contains_key("markedDuringTheSave")).expect("the mark");
    let ended = header_write(&|change| change.unset.iter().any(|key| key == "lastHandoff")).expect("the turn's end");
    assert!(marked < ended, "the turn ended ahead of the save: {marked} {ended}");
    assert_eq!(records.iter().filter(|(_, record)| matches!(record, Record::Rewind(_))).count(), 1, "the prompt is handed back");
    assert_eq!(context().await, conversation);
}

/// Regression: when `History::compact` returns `Ok(None)` (nothing to compact), same-turn continuation rounds suppress
/// `compaction_due` and `auto_compaction_trigger` rather than retrying on every round.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_turn_compaction_ok_none_suppresses_same_turn_retries() {
    let agent =
        Arc::new(Agent { defer_replies: Mutex::new(VecDeque::from(["round 1 reply".to_owned(), "round 2 final reply".to_owned()])), ..Agent::default() });
    let header = json!({
        "provider": "outside",
        "model": "default",
        "contextWindow": 256_000,
        "compactBoundaryTokens": 256_000,
        "lastContextTokens": 256_000,
    });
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
    write_stop_hook_config(world.workspace.path());
    let (id, handle) = started_thread(&world, header).await;

    // First turn has no prior non-system conversation: `compact()` returns `Ok(None)`, setting `compaction_failed`.
    let covered_before = handle.header_snapshot().get("turnCoverage").cloned();
    start_turn(&id, &handle, "compact").await;
    settled_turns(&world, &id, &handle, 1, covered_before).await;

    let compactions = lock(&agent.compacted).clone();
    assert!(matches!(compactions.first(), Some(Ok(None))), "expected Ok(None) on empty conversation: {compactions:?}");
    assert_eq!(lock(&agent.seen_due).clone(), vec![None, None], "compaction_due must be suppressed immediately after Ok(None) and on continuation round");
}

/// Defect 1: `turn/start` invokes `OutsideAgents::reserve_standby` synchronously inside `RunHostFactory::start`
/// BEFORE the `turn/start` ACK returns, and releases the RAII reservation when the turn ends.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn turn_start_reserves_outside_standby_before_ack_and_releases_on_turn_end() {
    let agent = Arc::new(Agent { hold: true, ..Agent::default() });
    let header = json!({ "provider": "outside", "model": "default" });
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

    let handed = agent.handed.notified();
    start_turn(&id, &handle, "hello").await;
    // Immediately upon `turn/start` ACK — even before `handed` completes — the standby reservation must already be held.
    assert_eq!(agent.reserved_active.load(Ordering::SeqCst), 1, "standby must be reserved before turn/start ACKs");
    assert_eq!(*lock(&agent.reserved_log), vec![(id.clone(), "outside".to_owned())]);

    handed.await;
    let ctx = CallContext::connection(ConnectionId(1), mixdog_protocol::Origin::Local, mixdog_rt::CancellationToken::new());
    handle.stop(mixdog_core_api::thread::Stop { turn: None, restore_prompt: Some(false), submission_id: None, ctx }).await.expect("stop");
    until(&world, &handle, "the stopped turn's end", || true).await;
    assert_eq!(agent.reserved_active.load(Ordering::SeqCst), 0, "RAII standby reservation must drop when turn settles");
}
