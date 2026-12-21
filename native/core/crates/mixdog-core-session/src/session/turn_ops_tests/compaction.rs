//! Manual and scheduled compactions, gated clears, and what waits behind them.

use super::*;

#[tokio::test(start_paused = true)]
async fn a_manual_compaction_follows_the_session_ops_order() {
    let rig = Rig::new();
    let gate = held(&rig);
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;
    let busy = call(&handle, "thread/compact/start", json!({ "options": { "requireReduction": true } }), "k-1").await.expect("answered");
    assert_eq!(busy, json!({ "changed": false, "reason": "compact skipped: turn in progress" }));
    let side = call(&handle, "thread/compact/start", json!({ "options": { "idleOnly": true } }), "k-1b").await.expect("answered");
    assert_eq!(side, json!({ "changed": false, "reason": "compact skipped: turn in progress" }));
    assert!(super::super::testing::lock(&rig.compaction.calls).is_empty(), "the engine is not reached");
    gate.notify_one();
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;

    *super::super::testing::lock(&rig.compaction.result) = Some(json!({ "skipped": true, "reason": "no reduction" }));
    let skipped = call(&handle, "thread/compact/start", json!({ "options": { "requireReduction": true } }), "k-2").await.expect("answered");
    assert_eq!(skipped, json!({ "skipped": true, "reason": "no reduction" }));
    assert_eq!(*super::super::testing::lock(&rig.compaction.calls), ["compact auto_clear true"]);
    assert!(!handle.cell.header.load().contains_key("pendingGoalReminder"), "a skip marks nothing");

    super::super::testing::lock(&rig.compaction.calls).clear();
    *super::super::testing::lock(&rig.compaction.result) = Some(json!({ "changed": true }));
    let done = call(&handle, "thread/compact/start", json!({ "options": { "recoverAgent": true } }), "k-3").await.expect("answered");
    assert_eq!(done, json!({ "changed": true }));
    assert_eq!(*super::super::testing::lock(&rig.compaction.calls), ["compact manual false", "post manual", "rearm", "recover", "invalidate"]);
    let pending = eventually_on!(&[&handle.cell.stepped], || handle.cell.header.load().get("pendingGoalReminder").cloned()).await;
    assert_eq!((pending["reason"].clone(), pending["revision"].clone()), (json!("compaction"), json!(1)));

    // No result at all is Node's `null`.
    *super::super::testing::lock(&rig.compaction.result) = None;
    assert_eq!(call(&handle, "thread/compact/start", json!({}), "k-4").await.expect("answered"), Value::Null);

    // A user's own compaction asks for the summary whatever the size; the auto-clear and a side question's pass do not.
    call(&handle, "thread/compact/start", json!({ "options": { "idleOnly": true } }), "k-5").await.expect("answered");
    assert_eq!(*super::super::testing::lock(&rig.compaction.summarized), [false, true, true, false]);
}

/// A compaction a user asked for that changed nothing says so in the transcript; the idle auto-clear's does not.
#[tokio::test(start_paused = true)]
async fn a_requested_compaction_that_changed_nothing_tells_the_user() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    let told = || {
        rig.feeds
            .frames(handle.id.as_str())
            .into_iter()
            .filter(|(_, method, params)| method == "item/completed" && params["item"].to_string().contains("Nothing to compact"))
            .count()
    };
    *super::super::testing::lock(&rig.compaction.result) = Some(json!({ "changed": false, "reason": "nothing to compact" }));
    call(&handle, "thread/compact/start", json!({ "options": { "requireReduction": true } }), "k-1").await.expect("answered");
    assert_eq!(told(), 0, "an auto-clear is silent");
    *super::super::testing::lock(&rig.compaction.result) = Some(json!({ "changed": false, "error": "the summary failed" }));
    call(&handle, "thread/compact/start", json!({}), "k-f").await.expect("answered");
    *super::super::testing::lock(&rig.compaction.result) = Some(json!({ "changed": false, "reason": "nothing to compact" }));
    call(&handle, "thread/compact/start", json!({}), "k-2").await.expect("answered");
    eventually_on!(&[&rig.feeds.published], || (told() >= 1).then_some(())).await;
    assert_eq!(told(), 1, "a compaction that failed is not told it had nothing to compact");
}

/// A user's `/compact` while a turn runs (`scheduleCompactForTurnEnd`): announced and answered `{changed: false, scheduled: true}`,
/// a repeat is told it already is; it runs once, as a manual compaction, after the turn and the follow-up queued behind it, not
/// between them.
#[tokio::test(start_paused = true)]
async fn a_users_compaction_asked_mid_turn_runs_once_after_the_turn_and_its_queued_follow_ups() {
    let rig = Rig::new();
    let gate = Arc::new(tokio::sync::Notify::new());
    // Each run's prompt, with the compaction calls made by the time it started.
    let started: Arc<std::sync::Mutex<Vec<(String, usize)>>> = Arc::default();
    rig.set_script(Arc::new({
        let (gate, started, compaction) = (gate.clone(), started.clone(), rig.compaction.clone());
        move |run| {
            let (gate, started, compaction) = (gate.clone(), started.clone(), compaction.clone());
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let prompt = serde_json::to_value(&run.input.prompt).expect("prompt").as_str().unwrap_or_default().to_owned();
                let first = {
                    let mut started = super::super::testing::lock(&started);
                    started.push((prompt, super::super::testing::lock(&compaction.calls).len()));
                    started.len() == 1
                };
                if first {
                    gate.notified().await;
                }
                RunOutcome::Completed(Default::default())
            })
        }
    }));
    *super::super::testing::lock(&rig.compaction.result) = Some(json!({ "changed": true }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;
    let scheduled = call(&handle, "thread/compact/start", json!({}), "c-1").await.expect("answered");
    assert_eq!(scheduled, json!({ "changed": false, "scheduled": true }));
    turn(&handle, "follow up", "op-2").await;
    let again = call(&handle, "thread/compact/start", json!({}), "c-2").await.expect("answered");
    assert_eq!(again, json!({ "changed": false, "scheduled": true }));
    let notices = |text: &str| {
        rig.feeds
            .frames(handle.id.as_str())
            .iter()
            .filter(|(_, method, params)| method == "item/completed" && params["item"].to_string().contains(text))
            .count()
    };
    assert_eq!(notices("Compact scheduled: runs when the current turn finishes"), 1);
    assert_eq!(notices("Compact already scheduled for turn end"), 1);
    assert!(super::super::testing::lock(&rig.compaction.calls).is_empty(), "nothing compacts while the turn runs");
    gate.notify_one();
    eventually_on!(&[&handle.cell.stepped], || {
        (super::super::testing::lock(&rig.compaction.calls).len() >= 4 && idle(&handle) && !handle.cell.compacting.load(std::sync::atomic::Ordering::SeqCst))
            .then_some(())
    })
    .await;
    assert_eq!(*super::super::testing::lock(&started), [("work".to_owned(), 0), ("follow up".to_owned(), 0)], "the follow-up ran before the compaction");
    // One manual compaction, with the agent recovery the command asks for (`compactCommand`: `{ recoverAgent: true }`).
    assert_eq!(
        *super::super::testing::lock(&rig.compaction.calls),
        ["compact manual false", "post manual", "rearm", "recover", "invalidate"],
        "one manual compaction"
    );
    assert_eq!(*super::super::testing::lock(&rig.compaction.summarized), [true], "queued explicit /compact stays user-requested");
}

#[tokio::test(start_paused = true)]
async fn a_scheduled_compaction_runs_once_the_turn_settles_and_the_next_turn_waits_for_it() {
    let rig = Rig::new();
    let gate = held(&rig);
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;
    call(&handle, "thread/compact/schedule", json!({}), "s-1").await.expect("scheduled");
    assert!(super::super::testing::lock(&rig.compaction.calls).is_empty(), "nothing compacts while the turn runs");

    let hold = Arc::new(tokio::sync::Notify::new());
    *super::super::testing::lock(&rig.compaction.hold) = Some(hold.clone());
    *super::super::testing::lock(&rig.compaction.result) = Some(json!({ "changed": true }));
    gate.notify_one();
    eventually_on!(&[&rig.compaction.called, &handle.cell.stepped], || (!super::super::testing::lock(&rig.compaction.calls).is_empty()).then_some(())).await;
    assert_eq!(*super::super::testing::lock(&rig.compaction.calls), ["compact manual false"]);

    // The turn is admitted at once (`submitToSession` answers while the compaction runs, as the
    // session-send-world recording shows) and queued behind the compaction's gate.
    let next = turn(&handle, "next", "op-2").await;
    assert_eq!(next["kind"], json!("queued"), "{next}");
    assert!(idle(&handle) && handle.cell.queued.load().len() == 1, "the next turn waits for the compaction");
    hold.notify_one();
    eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;
    assert!(handle.cell.queued.load().is_empty(), "the next turn started once the compaction ended");
    assert_eq!(super::super::testing::lock(&rig.compaction.calls)[..2], ["compact manual false", "post manual"]);
    assert_eq!(super::super::testing::lock(&rig.compaction.calls).iter().filter(|call| call.starts_with("compact")).count(), 1, "it ran once");
    gate.notify_one();
}

#[tokio::test(start_paused = true)]
async fn a_held_desktop_model_change_compacts_between_turns() {
    use mixdog_core_ports::ports::route::PRE_SWITCH_COMPACTION;
    let rig = Rig::new();
    let gate = Arc::new(tokio::sync::Notify::new());
    let admitted = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (open, seen) = (gate.clone(), admitted.clone());
    rig.set_script(Arc::new(move |run| {
        let (open, seen) = (open.clone(), seen.clone());
        super::super::testing::lock(&seen).push(run.header.get("pendingRoute").cloned());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            open.notified().await;
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "first", "pre-switch-1").await;
    eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;
    handle
        .request(CoreRequest {
            method: Method("thread/header/patch"),
            params: json!({ "threadId": handle.id, "set": {
                "provider": "old-provider",
                "model": "old-model",
                "pendingRoute": { "provider": "new-provider", "model": "new-model", (PRE_SWITCH_COMPACTION): true },
            }}),
            op: None,
            ctx: CallContext::internal("test"),
        })
        .await
        .expect("the pick was held");
    assert!(super::super::testing::lock(&rig.compaction.calls).is_empty(), "the active turn was left alone");
    let compact = Arc::new(tokio::sync::Notify::new());
    *super::super::testing::lock(&rig.compaction.hold) = Some(compact.clone());
    *super::super::testing::lock(&rig.compaction.result) = Some(json!({ "skipped": true }));
    gate.notify_one();
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    let next = {
        let handle = handle.clone();
        tokio::spawn(async move { turn(&handle, "next", "pre-switch-2").await })
    };
    eventually_on!(&[&rig.compaction.called, &handle.cell.stepped], || (!super::super::testing::lock(&rig.compaction.calls).is_empty()).then_some(())).await;
    assert!(!next.is_finished(), "the next turn waits for the old-route compaction");
    assert_eq!(handle.header_snapshot()["model"], json!("old-model"));
    let status = handle.cell.view.load_full().state.runtime.as_ref().and_then(|r| r.command_status.clone()).expect("command status");
    assert_eq!((&status["verb"], &status["mode"]), (&json!("Compacting conversation"), &json!("compacting")));
    let later = json!({ "provider": "new-provider", "model": "later-model", (PRE_SWITCH_COMPACTION): true });
    handle
        .request(CoreRequest {
            method: Method("thread/header/patch"),
            params: json!({ "threadId": handle.id, "set": { "pendingRoute": later } }),
            op: None,
            ctx: CallContext::internal("test"),
        })
        .await
        .expect("a later pick is held while compaction runs");
    compact.notify_one();
    next.await.expect("the next turn proceeds even when no compaction was applied");
    assert_eq!(*super::super::testing::lock(&rig.compaction.calls), ["compact manual false"]);
    assert_eq!(*super::super::testing::lock(&rig.compaction.summarized), [false], "pre-switch scheduled compaction is automatic");
    assert_eq!(super::super::testing::lock(&admitted)[1].as_ref().unwrap()["model"], "new-model");
    assert_eq!(handle.header_snapshot()["pendingRoute"], later);
    gate.notify_one();
}

/// A prompt queued behind the turn and prioritised while the scheduled compaction runs
/// (`prioritizeQueued` kicks a drain) waits for the compaction like any ask (`afterCompaction`
/// wraps `runner.ask`); it starts once the compaction ended.
#[tokio::test(start_paused = true)]
async fn a_prioritised_queued_prompt_waits_for_the_scheduled_compaction() {
    let rig = Rig::new();
    let gate = held(&rig);
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;
    call(&handle, "thread/compact/schedule", json!({}), "s-1").await.expect("scheduled");
    let answer = turn(&handle, "queued", "op-2").await;
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.queued.load().len() == 1).then_some(())).await;
    let qid = handle.cell.queue.load()[0].qid.clone();
    assert_eq!(answer["queuedId"].as_str(), Some(qid.as_str()), "the prompt is the queued entry");

    let hold = Arc::new(tokio::sync::Notify::new());
    *super::super::testing::lock(&rig.compaction.hold) = Some(hold.clone());
    *super::super::testing::lock(&rig.compaction.result) = Some(json!({ "changed": true }));
    gate.notify_one();
    eventually_on!(&[&rig.compaction.called, &handle.cell.stepped], || (!super::super::testing::lock(&rig.compaction.calls).is_empty()).then_some(())).await;

    let holds = handle.cell.gate_holds.load(std::sync::atomic::Ordering::SeqCst);
    handle.cell.steer(None, mixdog_core_api::ids::QueuedId::from(qid.as_str())).expect("prioritised");
    // The prioritising drain consulted the compaction's gate and was held.
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.gate_holds.load(std::sync::atomic::Ordering::SeqCst) > holds).then_some(())).await;
    assert!(idle(&handle) && handle.cell.queued.load().len() == 1, "the prioritised prompt waits for the compaction");
    hold.notify_one();
    eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;
    assert!(handle.cell.queued.load().is_empty(), "it started once the compaction ended");
    gate.notify_one();
}

#[tokio::test(start_paused = true)]
async fn a_task_report_under_the_compactions_gate_waits_and_is_not_lost() {
    use mixdog_agent::agent_tool::flow::seams::OwnerNotify;
    use std::sync::atomic::Ordering::SeqCst;
    let rig = Rig::new();
    let gate = held(&rig);
    let directory = Arc::new(SessionDirectory::new(rig.deps()));
    let handle = start_thread(&directory).await;
    turn(&handle, "work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;
    call(&handle, "thread/compact/schedule", json!({}), "s-1").await.expect("scheduled");
    let hold = Arc::new(tokio::sync::Notify::new());
    *super::super::testing::lock(&rig.compaction.hold) = Some(hold.clone());
    *super::super::testing::lock(&rig.compaction.result) = Some(json!({ "changed": true }));
    gate.notify_one();
    eventually_on!(&[&rig.compaction.called, &handle.cell.stepped], || (!super::super::testing::lock(&rig.compaction.calls).is_empty() && idle(&handle))
        .then_some(()))
    .await;

    let holds = handle.cell.gate_holds.load(SeqCst);
    let report = "<task-notification>\n<task-id>t1</task-id>\n<status>completed</status>\n<summary>Agent \"rev\" completed</summary>\n<result>\nall done\n</result>\n</task-notification>";
    let meta = json!({ "execution_surface": "agent", "execution_id": "t1", "status": "completed" });
    assert!(
        super::super::agent_registry::flow::SessionCompletions::new(directory.clone()).notify(handle.id.as_str(), report, &meta),
        "the live session takes the report"
    );
    // The report's wake consulted the compaction's gate and was held.
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.gate_holds.load(SeqCst) > holds).then_some(())).await;
    assert!(idle(&handle) && handle.cell.queued.load().len() == 1, "the report is queued and starts no turn");
    hold.notify_one();
    eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;
    assert!(handle.cell.queued.load().is_empty(), "the report's turn took it once the compaction ended");
    gate.notify_one();
}

#[tokio::test(start_paused = true)]
async fn callers_held_by_a_running_compaction_are_answered_when_the_session_is_deleted() {
    use std::sync::atomic::Ordering::SeqCst;
    let rig = Rig::new();
    rig.store.listed.store(true, SeqCst);
    let gate = held(&rig);
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;
    call(&handle, "thread/compact/schedule", json!({}), "s-1").await.expect("scheduled");
    let hold = Arc::new(tokio::sync::Notify::new());
    *super::super::testing::lock(&rig.compaction.hold) = Some(hold.clone());
    gate.notify_one();
    eventually_on!(&[&rig.compaction.called, &handle.cell.stepped], || (!super::super::testing::lock(&rig.compaction.calls).is_empty() && idle(&handle))
        .then_some(()))
    .await;

    let queued = call(&handle, "turn/start", json!({ "input": { "prompt": "next" } }), "h-1").await.expect("admitted");
    assert_eq!(queued["kind"], json!("queued"), "a turn is queued behind the gate, not held: {queued}");
    let mut held_calls = Vec::new();
    for (method, params, op) in [("thread/clear", json!({}), "h-2"), ("thread/compact/start", json!({}), "h-3")] {
        let holds = handle.cell.gate_holds.load(SeqCst);
        let caller = handle.clone();
        held_calls.push((method, tokio::spawn(async move { call(&caller, method, params, op).await })));
        eventually_on!(&[&handle.cell.stepped], || (handle.cell.gate_holds.load(SeqCst) > holds).then_some(())).await;
    }
    let deleted = handle.request(request("thread/delete", json!({ "threadId": handle.id, "opId": "op-del" }), "op-del")).await.expect("thread/delete");
    assert!(matches!(deleted, Reply::Value(Value::Bool(true))), "the delete is not held by the compaction: {deleted:?}");
    for (method, held) in held_calls {
        let answer = super::super::testing::awaiting(|| format!("the {method} the gate held to be answered after the delete"), held).await.expect("joined");
        assert!(matches!(&answer, Err(CoreError::ThreadClosing { .. })), "{method}: the deleted session is closed to it: {answer:?}");
    }
}

/// A clear a gate released, a prompt queued behind it: the clear completes first (its copy holds the conversation, the thread is
/// emptied) and only then the queued prompt's turn starts, on the emptied thread.
#[tokio::test(start_paused = true)]
async fn a_prompt_queued_behind_a_gated_clear_runs_after_the_clear_on_the_emptied_thread() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let (handle, hold, log) = compacting_after_work(&rig, &directory).await;
    let ids = || -> std::collections::BTreeSet<String> { rig.store.log_ids().iter().map(|id| id.as_str().to_owned()).collect() };
    let before = ids();

    let clearing = {
        let handle = handle.clone();
        tokio::spawn(async move { call(&handle, "thread/clear", json!({}), "c-1").await })
    };
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert!(!clearing.is_finished(), "the clear waits for the compaction");
    assert_eq!(ids(), before, "no copy is made while the compaction runs");
    let queued = turn(&handle, "after", "op-2").await;
    assert_eq!(queued["kind"], "queued", "{queued}");

    hold.notify_one();
    super::super::testing::awaiting(|| "the clear to be answered after the compaction".to_owned(), clearing).await.expect("joined").expect("the clear ran");
    eventually_on!(&[&handle.cell.stepped], || (super::super::testing::lock(&log).len() == 2 && idle(&handle) && handle.cell.queued.load().is_empty())
        .then_some(()))
    .await;
    assert_eq!(super::super::testing::lock(&log)[1].0, "after", "the queued prompt's turn started after the clear");

    // The copy holds the conversation the clear took, and not the prompt that ran after it.
    let copies: Vec<String> = ids().difference(&before).cloned().collect();
    let [copy] = copies.as_slice() else { panic!("one copy of the cleared conversation: {copies:?}") };
    let read = CoreRequest {
        method: Method("thread/modelMessages/list"),
        params: json!({ "threadId": copy, "start": 0 }),
        op: None,
        ctx: CallContext::internal("test"),
    };
    let Reply::Value(listed) = directory.request(read).await.expect("the copy's conversation") else { panic!("a value") };
    let said: Vec<&str> =
        listed["messages"].as_array().expect("messages").iter().filter(|m| m["role"] == "user").filter_map(|m| m["content"].as_str()).collect();
    assert_eq!(said, ["work"], "the copy holds what was said before the clear: {listed}");
    // The thread was emptied before that turn: only its prompt is on it.
    let users: Vec<String> = super::super::tests::rows(&handle).into_iter().filter(|(role, _)| *role == "user").map(|(_, text)| text).collect();
    assert_eq!(users, ["after"], "the turn ran on the emptied thread");
}

/// A clear the caller cancels after the gate released its plan leaves no hold on the thread's turns: the prompt queued behind
/// it still starts.
#[tokio::test(start_paused = true)]
async fn a_gated_clear_cancelled_after_its_plan_was_released_does_not_hold_the_threads_turns() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let (handle, hold, log) = compacting_after_work(&rig, &directory).await;
    let cancel = CancellationToken::new();
    let clearing = {
        let (handle, cancel) = (handle.clone(), cancel.clone());
        tokio::spawn(async move {
            let params = json!({ "threadId": handle.id, "opId": "c-1" });
            let ctx = CallContext::connection(ConnectionId(1), mixdog_protocol::Origin::Local, cancel);
            handle.request(CoreRequest { method: Method("thread/clear"), params, op: Some(OpId::from("c-1")), ctx }).await
        })
    };
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert!(!clearing.is_finished(), "the clear waits for the compaction");
    let queued = turn(&handle, "after", "op-2").await;
    assert_eq!(queued["kind"], "queued", "{queued}");
    // Another submit holds the submit order, so the released clear stops there, after its plan and before any change.
    let order = handle.submits.enter(&CancellationToken::new()).await.expect("the submit order");
    hold.notify_one();
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    assert!(!clearing.is_finished(), "the clear waits for the submit order");
    assert_eq!(super::super::testing::lock(&log).len(), 1, "the queued prompt waits behind the released clear");

    cancel.cancel();
    let answer = super::super::testing::awaiting(|| "the cancelled clear to be answered".to_owned(), clearing).await.expect("joined");
    assert!(answer.is_err(), "the cancelled clear is not applied: {answer:?}");
    drop(order);
    eventually_on!(&[&handle.cell.stepped], || (super::super::testing::lock(&log).len() == 2 && idle(&handle)).then_some(())).await;
    assert_eq!(super::super::testing::lock(&log)[1].0, "after", "the queued prompt started once the cancelled clear ended");
}

#[tokio::test(start_paused = true)]
async fn a_stop_while_the_compaction_holds_a_prompt_hands_it_back_and_it_never_runs() {
    use std::sync::atomic::Ordering::SeqCst;
    let rig = Rig::new();
    rig.store.listed.store(true, SeqCst);
    let gate = held(&rig);
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;
    call(&handle, "thread/compact/schedule", json!({}), "s-1").await.expect("scheduled");
    let hold = Arc::new(tokio::sync::Notify::new());
    *super::super::testing::lock(&rig.compaction.hold) = Some(hold.clone());
    gate.notify_one();
    eventually_on!(&[&rig.compaction.called, &handle.cell.stepped], || (!super::super::testing::lock(&rig.compaction.calls).is_empty() && idle(&handle))
        .then_some(()))
    .await;

    let input = json!({ "input": { "prompt": "next", "options": { "clientSubmissionId": "window-7" } } });
    let queued = call(&handle, "turn/start", input, "h-1").await.expect("admitted");
    assert_eq!(queued["kind"], json!("queued"), "{queued}");
    eventually_on!(&[&handle.cell.stepped], || handle.cell.gated.load(SeqCst).then_some(())).await;
    let stopped = handle.stop(Stop { turn: None, restore_prompt: None, submission_id: None, ctx: CallContext::internal("test") }).await.expect("stop");
    assert_eq!(
        (&stopped["aborted"], &stopped["restoreText"], &stopped["restoredSubmissionIds"]),
        (&json!(false), &json!("next"), &json!(["window-7"])),
        "{stopped}"
    );
    // The reply came after the Stop's record was durable: the submission is terminal on disk, its queue copy gone.
    let header = rig.store.stored_header(&handle.id).expect("header");
    let sid = mixdog_store::work_stops::stopped(&header, &mixdog_store::work_stops::submission("window-7")).expect("the handed-back prompt is stopped on disk");
    assert!(handle.cell.queued.load().is_empty(), "the handed-back prompt left the queue");
    let ledger = || handle.cell.stop_ledger.lock().unwrap().clone();
    assert!(ledger().contains(&format!("stop:durable:{sid}")), "{:?}", ledger());
    let passes = handle.cell.drain_passes.load(SeqCst);
    hold.notify_one();
    // Fence: the compaction ended and the drain after it decided its next start (none).
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.drain_passes.load(SeqCst) > passes
        && !handle.cell.gated.load(SeqCst)
        && idle(&handle)
        && !handle.cell.busy.load(SeqCst))
    .then_some(()))
    .await;
    assert!(idle(&handle) && handle.cell.queued.load().is_empty(), "the handed-back prompt never runs");
    // The reply carried it to the canceller: nothing more is owed.
    eventually_on!(&[&handle.cell.stepped], || mixdog_store::work_stops::owed(&rig.store.stored_header(&handle.id)?).is_empty().then_some(())).await;
    gate.notify_one();
}

/// The session tool's `compact` (`workspace-tools.mjs:268`, `turn-settle.mjs:118`): the request only
/// marks the thread while its turn runs; the turn's completion runs one manual compaction.
#[tokio::test(start_paused = true)]
async fn a_scheduled_compaction_runs_once_the_turn_completes() {
    let rig = Rig::new();
    let gate = held(&rig);
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;
    *super::super::testing::lock(&rig.compaction.result) = Some(json!({ "changed": true }));
    let scheduled = call(&handle, "thread/compact/start", json!({ "options": { "afterTurn": true } }), "k-1").await.expect("answered");
    assert_eq!(scheduled, Value::Null);
    assert!(super::super::testing::lock(&rig.compaction.calls).is_empty(), "nothing runs while the turn does");
    gate.notify_one();
    eventually_on!(&[&handle.cell.stepped], || (super::super::testing::lock(&rig.compaction.calls).len() >= 4).then_some(())).await;
    assert_eq!(*super::super::testing::lock(&rig.compaction.calls), ["compact manual false", "post manual", "rearm", "invalidate"]);
}

/// A compaction, manual or the idle auto-clear, publishes `commandBusy` and a `commandStatus` whose `startedAt` is when it began
/// (`withCommandStatus`, `performAutoClear`), which the working indicator counts from; both end with the compaction.
#[tokio::test(start_paused = true)]
async fn a_running_compaction_publishes_its_command_status_from_its_start() {
    for (options, verb, mode) in [
        (json!({}), "Compacting conversation", "compacting"),
        (json!({ "options": { "requireReduction": true } }), "Auto-clearing idle conversation", "auto-clear"),
    ] {
        let rig = Rig::new();
        let directory = SessionDirectory::new(rig.deps());
        let handle = start_thread(&directory).await;
        let hold = Arc::new(tokio::sync::Notify::new());
        *super::super::testing::lock(&rig.compaction.hold) = Some(hold.clone());
        let mut compacting = {
            let handle = handle.clone();
            tokio::spawn(async move { call(&handle, "thread/compact/start", options, "c-1").await })
        };
        let runtime = || handle.cell.view.load_full().state.runtime.clone();
        let shown = eventually_on_until!(&[&handle.cell.stepped], || runtime().filter(|runtime| runtime.command_busy), &mut compacting).await;
        let status = shown.command_status.expect("a running compaction shows its status");
        assert_eq!((status["active"].clone(), status["verb"].clone(), status["mode"].clone()), (json!(true), json!(verb), json!(mode)));
        let started = status["startedAt"].as_i64().expect("the start, epoch ms");
        mixdog_rt::time::sleep(std::time::Duration::from_secs(5)).await;
        assert_eq!(runtime().and_then(|runtime| runtime.command_status).expect("still running")["startedAt"], json!(started), "the clock does not restart");
        hold.notify_one();
        compacting.await.expect("joined").expect("compacted");
        eventually_on!(&[&handle.cell.stepped], || runtime().filter(|runtime| !runtime.command_busy && runtime.command_status.is_none()).map(|_| ())).await;
    }
}

/// The idle auto-clear's status belongs to the wait that blocks the turn (`performAutoClear`'s `finally`): once the wait gives
/// up at its bound and the turn goes on, `commandBusy` and `commandStatus` are released and the slow compaction is aborted, so
/// it never commits beside the turn.
#[tokio::test(start_paused = true)]
async fn an_auto_clear_that_outlasts_its_wait_releases_the_command_status_and_is_aborted_when_the_turn_goes_on() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    // The thread has history before the clear is armed: a zero window would clear the first turn's own start too.
    turn(&handle, "first", "op-0").await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    *super::super::testing::lock(&rig.compaction.route) = mixdog_app_protocol::v2::thread::ThreadRoute {
        auto_clear: Some(json!({ "enabled": true, "idleMs": 0, "minContextPercent": 0 })),
        ..Default::default()
    };
    let hold = Arc::new(tokio::sync::Notify::new());
    *super::super::testing::lock(&rig.compaction.hold) = Some(hold.clone());
    turn(&handle, "work", "op-1").await;
    // The paused clock runs on to the wait's bound whenever the session is idle, so the status is read from the feed, in order.
    let published = || -> Vec<Value> {
        let runtimes = rig.feeds.frames(handle.id.as_str()).into_iter().filter(|(_, method, _)| method == "thread/runtime/updated");
        runtimes.map(|(_, _, params)| params["value"].clone()).skip_while(|value| value["commandBusy"] != json!(true)).collect()
    };
    eventually_on!(&[&handle.cell.stepped], || (published().len() >= 2).then_some(())).await;
    let frames = published();
    let status = &frames[0]["commandStatus"];
    assert_eq!((status["mode"].clone(), status["verb"].clone()), (json!("auto-clear"), json!("Auto-clearing idle conversation")));
    assert!(status["startedAt"].as_i64().is_some_and(|at| at > 0));
    assert_eq!((frames[1]["commandBusy"].clone(), frames[1]["commandStatus"].clone()), (json!(false), Value::Null), "the wait gave up and released the status");
    let cancel = super::super::testing::lock(&rig.compaction.cancels)[0].clone();
    assert!(cancel.is_aborted(), "the given-up compaction is aborted as the turn takes over");
    assert_eq!(*super::super::testing::lock(&rig.compaction.calls), ["compact auto_clear true"], "no second compaction started");
    let notices: Vec<_> = rig
        .feeds
        .frames(handle.id.as_str())
        .into_iter()
        .filter(|(_, method, params)| method == "item/completed" && params["item"]["type"] == "statusRow" && params["item"]["kind"] == "notice")
        .collect();
    assert!(notices.is_empty(), "a timed-out idle auto-clear emits no transcript notice: {notices:?}");
    *super::super::testing::lock(&rig.compaction.hold) = None;
    hold.notify_one();
}

/// An idle clear given up for the turn does not commit a summary that finishes only after the turn took over, even once that
/// turn ended: the takeover aborted it, and the commit is refused where the session decides it.
#[tokio::test(start_paused = true)]
async fn an_auto_clear_given_up_for_the_turn_does_not_commit_a_summary_that_finishes_later() {
    use super::super::testing::lock;
    type Commit = std::pin::Pin<Box<dyn std::future::Future<Output = Result<Option<Value>, mixdog_core_api::CoreError>> + Send>>;
    let rig = Rig::new();
    let directory = Arc::new(SessionDirectory::new(rig.deps()));
    let handle = start_thread(&directory).await;
    turn(&handle, "first", "op-0").await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    *lock(&rig.compaction.route) = mixdog_app_protocol::v2::thread::ThreadRoute {
        auto_clear: Some(json!({ "enabled": true, "idleMs": 0, "minContextPercent": 0 })),
        ..Default::default()
    };
    let hold = Arc::new(tokio::sync::Notify::new());
    *lock(&rig.compaction.hold) = Some(hold.clone());
    let outcome = Arc::new(std::sync::Mutex::new(None));
    let (dir, engine, seen) = (directory.clone(), rig.compaction.clone(), outcome.clone());
    *lock(&rig.compaction.commits) = Some(Arc::new(move |thread: mixdog_core_api::ids::ThreadId| -> Commit {
        let (directory, engine, seen) = (dir.clone(), engine.clone(), seen.clone());
        Box::pin(async move {
            let snapshot = directory.model_context(&thread).read().await?.into_iter().map(|(iid, _)| iid).collect();
            let summary = (mixdog_core_api::ids::ItemId::from("msum".to_owned()), json!({ "role": "user", "content": "[summary] late" }));
            let compaction = super::super::run::Compaction { replacement: vec![summary], at: 9_000, dropped_count: 1, dropped: None };
            let cancel = lock(&engine.cancels)[0].clone();
            *lock(&seen) = Some(directory.commit_compaction_unless_aborted(&thread, snapshot, compaction, None, Some(cancel)).await?);
            Ok(Some(json!({ "changed": false })))
        })
    }));
    turn(&handle, "work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || lock(&rig.compaction.cancels).first().is_some_and(|cancel| cancel.is_aborted()).then_some(())).await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    *lock(&rig.compaction.hold) = None;
    hold.notify_one();
    let committed = eventually_on!(&[&handle.cell.stepped], || lock(&outcome).take()).await;
    assert_eq!(committed, super::super::turn_ops::CompactionCommit::Moved, "the aborted compaction's summary is not applied");
    let context = directory.model_context(&handle.id).read().await.expect("context");
    assert!(context.iter().all(|(iid, _)| iid.as_str() != "msum"), "the turn's history stays");
}

/// A manual compaction admitted while the idle clear's meter is read owns the status: the clear does not run beside it (its
/// compaction would be a second owner of the one status), and the manual one's status stays until its own end.
#[tokio::test(start_paused = true)]
async fn a_manual_compaction_admitted_during_the_idle_clears_meter_read_keeps_the_status_and_no_clear_runs() {
    use std::sync::atomic::Ordering::SeqCst;
    let rig = Rig::new();
    let gauge = Arc::new(HeldGauge::default());
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.context_status = gauge.clone();
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;
    turn(&handle, "first", "op-0").await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    *super::super::testing::lock(&rig.compaction.route) = mixdog_app_protocol::v2::thread::ThreadRoute {
        auto_clear: Some(json!({ "enabled": true, "idleMs": 0, "minContextPercent": 0 })),
        ..Default::default()
    };
    gauge.armed.store(true, SeqCst);
    // The start waits on the meter, and so does its answer.
    let starting = {
        let handle = handle.clone();
        tokio::spawn(async move { turn(&handle, "work", "op-1").await })
    };
    eventually_on!(&[&gauge.called], || (gauge.asked.load(SeqCst) > 0).then_some(())).await;

    let hold = Arc::new(tokio::sync::Notify::new());
    *super::super::testing::lock(&rig.compaction.hold) = Some(hold.clone());
    let mut manual = {
        let handle = handle.clone();
        tokio::spawn(async move { call(&handle, "thread/compact/start", json!({}), "m-1").await })
    };
    eventually_on_until!(&[&rig.compaction.called], || (!super::super::testing::lock(&rig.compaction.calls).is_empty()).then_some(()), &mut manual).await;
    gauge.armed.store(false, SeqCst);
    gauge.go.notify_one();
    starting.await.expect("joined");
    let completed = || rig.feeds.frames(handle.id.as_str()).iter().filter(|(_, method, _)| method == "turn/completed").count();
    eventually_on!(&[&handle.cell.stepped], || (completed() == 2).then_some(())).await;

    assert_eq!(*super::super::testing::lock(&rig.compaction.calls), ["compact manual false"], "no clear ran beside the manual compaction");
    let runtime = handle.cell.view.load_full().state.runtime.clone().expect("a runtime");
    assert_eq!((runtime.command_busy, runtime.command_status.map(|status| status["mode"].clone())), (true, Some(json!("compacting"))), "its status stands");
    *super::super::testing::lock(&rig.compaction.hold) = None;
    hold.notify_one();
    manual.await.expect("joined").expect("compacted");
    let runtime = || handle.cell.view.load_full().state.runtime.clone();
    eventually_on!(&[&handle.cell.stepped], || runtime().filter(|runtime| !runtime.command_busy && runtime.command_status.is_none()).map(|_| ())).await;
}

/// `retryBlocked`: a compaction running owns the session first (`commandBusy` /
/// `autoClearRunning`); the retry is refused and runs once the compaction ended.
#[tokio::test(start_paused = true)]
async fn a_retry_waits_for_a_running_compaction() {
    let rig = Rig::new();
    let (handle, key, seen) = quota_failed_thread(&rig, false).await;
    let hold = Arc::new(tokio::sync::Notify::new());
    *super::super::testing::lock(&rig.compaction.hold) = Some(hold.clone());
    let mut compacting = {
        let handle = handle.clone();
        tokio::spawn(async move { call(&handle, "thread/compact/start", json!({}), "c-1").await })
    };
    eventually_on_until!(&[&rig.compaction.called], || (!super::super::testing::lock(&rig.compaction.calls).is_empty()).then_some(()), &mut compacting).await;
    assert_eq!(call(&handle, "turn/retryFailed", json!({ "turnKey": key }), "r-1").await.expect("answered"), json!(false));
    hold.notify_one();
    compacting.await.expect("joined").expect("compacted");
    assert_eq!(super::super::testing::lock(&seen).len(), 1, "the refused retry started nothing");
    retry_when_settled(&handle, &key, "r-2c").await;
    eventually_on!(&[&handle.cell.stepped], || (super::super::testing::lock(&seen).len() == 2).then_some(())).await;
}

#[tokio::test(start_paused = true)]
async fn a_retry_waits_on_the_scheduled_compactions_gate() {
    use std::sync::atomic::Ordering::SeqCst;
    let rig = Rig::new();
    let gate = Arc::new(tokio::sync::Notify::new());
    let seen: Arc<std::sync::Mutex<Vec<Option<bool>>>> = Arc::default();
    let (open, log) = (gate.clone(), seen.clone());
    rig.set_script(Arc::new(move |run| {
        let (open, log) = (open.clone(), log.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let first = {
                let mut seen = super::super::testing::lock(&log);
                seen.push(run.input.options.as_ref().and_then(|options| options.retry_failed_turn));
                seen.len() == 1
            };
            if !first {
                return RunOutcome::Completed(Default::default());
            }
            open.notified().await;
            RunOutcome::Failed(super::super::testing::quota_error(5000))
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_routed_thread(&directory).await;
    turn(&handle, "write the report", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;
    call(&handle, "thread/compact/schedule", json!({}), "s-1").await.expect("scheduled");
    assert_eq!(
        call(&handle, "turn/retryFailed", json!({ "turnKey": "attempt:any" }), "r-1").await.expect("answered"),
        json!(false),
        "scheduled: the turn owns the session"
    );

    let hold = Arc::new(tokio::sync::Notify::new());
    *super::super::testing::lock(&rig.compaction.hold) = Some(hold.clone());
    *super::super::testing::lock(&rig.compaction.result) = Some(json!({ "changed": true }));
    gate.notify_one();
    let id = handle.id.as_str().to_owned();
    let key = eventually_on!(&[&rig.quota_changed, &handle.cell.stepped], || rig.quota.entry(&id).map(|entry| entry.turn_key)).await;
    eventually_on!(&[&rig.compaction.called, &handle.cell.stepped], || (!super::super::testing::lock(&rig.compaction.calls).is_empty()
        && !handle.cell.busy.load(SeqCst))
    .then_some(()))
    .await;

    let holds = handle.cell.gate_holds.load(SeqCst);
    assert_eq!(call(&handle, "turn/retryFailed", json!({ "turnKey": key }), "r-2").await.expect("answered"), json!(true), "running: the retry is admitted");
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.gate_holds.load(SeqCst) > holds).then_some(())).await;
    assert_eq!(super::super::testing::lock(&seen).len(), 1, "the admitted retry waits for the compaction");
    assert_eq!(call(&handle, "turn/retryFailed", json!({ "turnKey": key }), "r-3").await.expect("answered"), json!(false), "the held retry owns the session");
    hold.notify_one();
    eventually_on!(&[&handle.cell.stepped], || (super::super::testing::lock(&seen).len() == 2).then_some(())).await;
    assert_eq!(super::super::testing::lock(&seen)[1], Some(true), "the retry turn ran once the compaction ended");
    assert_eq!(super::super::testing::lock(&rig.compaction.calls).iter().filter(|call| call.starts_with("compact")).count(), 1);
}

/// A manual compaction runs under the session's abort signal (`getSessionAbortSignal`): the runtime's shutdown aborts it with
/// Node's `runtime close` text, so a compaction in flight does not outlive the session.
#[tokio::test(start_paused = true)]
async fn a_shutdown_aborts_the_compaction_in_flight() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    let hold = Arc::new(tokio::sync::Notify::new());
    *super::super::testing::lock(&rig.compaction.hold) = Some(hold);
    let mut compacting = {
        let handle = handle.clone();
        tokio::spawn(async move { call(&handle, "thread/compact/start", json!({}), "c-1").await })
    };
    eventually_on_until!(&[&rig.compaction.called], || (!super::super::testing::lock(&rig.compaction.calls).is_empty()).then_some(()), &mut compacting).await;
    let cancel = super::super::testing::lock(&rig.compaction.cancels)[0].clone();
    assert!(!cancel.is_aborted(), "a running compaction is not aborted");
    directory.shutdown().await;
    assert!(cancel.is_aborted(), "the shutdown aborted the compaction's signal");
    assert_eq!(cancel.reason(), format!("Session \"{}\" closed: runtime close (reason=cli-exit)", handle.id.as_str()));
}

#[tokio::test(start_paused = true)]
async fn a_manual_compactions_result_is_committed_only_to_the_context_it_was_planned_on() {
    use super::super::run::Compaction;
    use super::super::turn_ops::CompactionCommit;
    use mixdog_core_api::ids::ItemId;

    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "first", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    let planned = directory.model_context(&handle.id).read().await.expect("context");
    assert!(!planned.is_empty());
    let snapshot: Vec<ItemId> = planned.iter().map(|(iid, _)| iid.clone()).collect();
    let summary = (ItemId::from("sum1".to_owned()), json!({ "role": "user", "content": "summary" }));
    let compaction = || Compaction { replacement: vec![summary.clone()], at: 5, dropped_count: 1, dropped: None };

    // A context that moved (the planned rows are not its start): nothing is applied.
    let moved = vec![ItemId::from("not-a-row".to_owned())];
    assert_eq!(directory.commit_compaction(&handle.id, moved, compaction(), None).await.expect("answered"), CompactionCommit::Moved);
    assert_eq!(directory.model_context(&handle.id).read().await.expect("context").len(), planned.len());

    // A turn that runs refuses it.
    let gate = held(&rig);
    turn(&handle, "second", "op-2").await;
    eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;
    assert_eq!(directory.commit_compaction(&handle.id, snapshot.clone(), compaction(), None).await.expect("answered"), CompactionCommit::Moved);
    gate.notify_one();
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;

    // The turn that finished meanwhile appended its rows: they follow the compacted ones.
    assert_eq!(directory.commit_compaction(&handle.id, snapshot, compaction(), None).await.expect("answered"), CompactionCommit::Applied);
    let after = directory.model_context(&handle.id).read().await.expect("context");
    assert_eq!(after.first().map(|(iid, _)| iid.as_str()), Some("sum1"));
    assert!(after.len() >= 2, "the second turn's rows follow the summary: {after:?}");
    assert!(after.iter().skip(1).all(|(iid, _)| iid.as_str() != "sum1"));
}

/// A commit that carries the header writes it with the compaction, in the record that counts it:
/// the caller's `compaction.compactCount` stands (it is not counted twice), and a commit that
/// carries none leaves the count to the pass's telemetry.
#[tokio::test(start_paused = true)]
async fn a_manual_compaction_commit_writes_the_header_it_carries_without_counting_twice() {
    use super::super::run::Compaction;
    use mixdog_core_api::ids::ItemId;
    use mixdog_store::schema::record::HeaderChange;

    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "first", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    let compaction = |id: &str| Compaction {
        replacement: vec![(ItemId::from(id.to_owned()), json!({ "role": "user", "content": "summary" }))],
        at: 5,
        dropped_count: 1,
        dropped: None,
    };
    let snapshot_of = |rows: Vec<(ItemId, Value)>| rows.into_iter().map(|(iid, _)| iid).collect::<Vec<_>>();

    let snapshot = snapshot_of(directory.model_context(&handle.id).read().await.expect("context"));
    let mut set = serde_json::Map::new();
    set.insert("compaction".into(), json!({ "compactCount": 7, "lastStage": "manual" }));
    set.insert("lastContextTokens".into(), json!(0));
    let carried = HeaderChange { set, unset: Vec::new(), patch: Default::default() };
    // The commit computes the header from the thread's header and the rows appended since the snapshot (none here).
    let header: super::super::turn_ops::CompactionHeader = Box::new(move |_, appended| {
        assert!(appended.is_empty());
        carried
    });
    let applied = directory.commit_compaction(&handle.id, snapshot, compaction("sum1"), Some(header)).await.expect("answered");
    assert_eq!(applied, super::super::turn_ops::CompactionCommit::Applied);
    eventually_on!(&[&handle.cell.stepped], || (handle.live_header().header().get("compaction")?.get("compactCount") == Some(&json!(7))).then_some(())).await;
    let header = handle.live_header().header();
    assert_eq!(header["compaction"]["lastStage"], json!("manual"));
    assert_eq!(header["lastContextTokens"], json!(0));

    // Nothing carried: the pre-send pass's own telemetry counts the compaction (`rememberCompactTelemetry`), not the commit.
    let snapshot = snapshot_of(directory.model_context(&handle.id).read().await.expect("context"));
    let applied = directory.commit_compaction(&handle.id, snapshot, compaction("sum2"), None).await.expect("answered");
    assert_eq!(applied, super::super::turn_ops::CompactionCommit::Applied);
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    assert_eq!(handle.live_header().header()["compaction"]["compactCount"], json!(7));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_manual_compactions_header_follows_the_reset_and_the_replacement_and_is_durable_before_the_answer() {
    use super::super::run::Compaction;
    use mixdog_core_api::ids::ItemId;
    use mixdog_core_api::ids::ThreadId;
    use mixdog_store::schema::blob::Slot;
    use mixdog_store::schema::record::HeaderChange;
    use mixdog_store::schema::record::Record;

    let rig = Rig::new();
    let id = ThreadId::from("sess_order");
    let creator = SessionDirectory::new(rig.deps());
    creator.create_with_id(id.clone(), json!({ "cwd": "/ws" }).as_object().cloned().expect("object"), json!({})).await.expect("create");
    let seeded = rig.store.records(&id).len();
    rig.store.seed(
        &id,
        vec![
            serde_json::from_value(json!({ "k": "meta", "change": { "inline": { "set": { "providerState": { "id": "resp_1" } }, "unset": [] } } }))
                .expect("meta record"),
        ],
    );
    let directory = SessionDirectory::new(rig.deps());
    directory.open_handle(&id, &CallContext::internal("test")).await.expect("open");

    let seen: Arc<std::sync::Mutex<Vec<bool>>> = Arc::default();
    let log = seen.clone();
    let mut set = serde_json::Map::new();
    set.insert("compaction".into(), json!({ "compactCount": 1, "lastStage": "manual" }));
    let header: super::super::turn_ops::CompactionHeader = Box::new(move |current, _| {
        log.lock().expect("log").push(current.contains_key("providerState"));
        HeaderChange { set, unset: Vec::new(), patch: Default::default() }
    });
    let (release, go) = std::sync::mpsc::channel();
    let arrived = Arc::new(tokio::sync::Notify::new());
    *super::super::testing::lock(&rig.store.header_gate) = Some((arrived.clone(), go));

    let compaction = Compaction {
        replacement: vec![(ItemId::from("sum1".to_owned()), json!({ "role": "user", "content": "summary" }))],
        at: 5,
        dropped_count: 0,
        dropped: None,
    };
    let mut commit = Box::pin(directory.commit_compaction(&id, Vec::new(), compaction, Some(header)));
    tokio::select! {
        () = arrived.notified() => {}
        answered = &mut commit => panic!("answered before the header was durable: {answered:?}"),
    }
    // The header's batch is at the gate (`header_gate`'s arrival signal): one poll, no clock, and the commit is still pending.
    assert!(futures::poll!(&mut commit).is_pending(), "the commit answered while the header was held");
    release.send(()).expect("release");
    assert_eq!(commit.await.expect("answered"), super::super::turn_ops::CompactionCommit::Applied);

    assert_eq!(*seen.lock().expect("log"), vec![false], "the header is evaluated once, after the provider reset");
    let order: Vec<&str> = rig
        .store
        .records(&id)
        .into_iter()
        .skip(seeded + 1)
        .filter_map(|(_, record)| match record {
            Record::Meta(meta) => match meta.change {
                Slot::Inline(change) if change.unset.iter().any(|key| key == "providerState") => Some("reset"),
                Slot::Inline(change) if change.set.contains_key("compaction") => Some("header"),
                _ => None,
            },
            Record::Compacted(_) => Some("replacement"),
            _ => None,
        })
        .collect();
    assert_eq!(order, vec!["reset", "replacement", "header"]);
    let context = directory.model_context(&id).read().await.expect("context");
    assert_eq!(context.iter().map(|(iid, _)| iid.as_str()).collect::<Vec<_>>(), vec!["sum1"]);
}
