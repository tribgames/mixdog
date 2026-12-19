//! An agent's compaction: the summary it stores, the session it leaves and the prompt fold.

use super::*;

/// A compaction of a session an agent holds stores the summary before leaving the agent's session behind: a failed
/// summary never drops the agent's session, and once stored the header stops naming the session the summary replaced.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_compaction_stores_the_summary_before_leaving_the_agents_session_behind() {
    const HELD: &str = mixdog_core_session::session::turn_ops::AGENT_SESSION;
    let agent = Arc::new(Agent::default());
    let header = json!({
        "provider": "outside",
        "model": "default",
        "todo": { "phases": [{ "name": "Work", "tasks": [{ "content": "write the report", "status": "in_progress" }] }], "updatedAt": 1 },
        HELD: { "agent": "outside", "sessionId": "s-1" },
    });
    let (world, id, handle) = on_agents_route(&agent, &[], header).await;
    // A first turn gives the session a conversation to compact.
    start_turn(&id, &handle, "go").await;
    until(&world, &handle, "the first turn", || lock(&agent.turns).len() == 1).await;
    *lock(&world.rig.compaction.heir_rows) = Some(vec![json!({ "role": "user", "content": "what was said before" })]);

    let started =
        handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-2", "input": { "prompt": "compact" } }), "op-2")).await.expect("turn/start");
    assert!(matches!(started, Reply::Value(_)), "turn/start answers a value");
    until(&world, &handle, "the compaction", || !lock(&agent.compacted).is_empty()).await;

    let compacted = lock(&agent.compacted).clone();
    assert!(matches!(compacted.as_slice(), [Ok(Some(summary))] if summary.contains("what was said before")), "{compacted:?}");
    // The agent that starts on the summary is told where the work stands, as after a compaction inside a turn.
    assert!(
        matches!(compacted.as_slice(), [Ok(Some(summary))] if summary.contains("<todo_state>") && summary.contains("write the report")),
        "the summary carries the open step list: {compacted:?}"
    );
    assert!(!handle.live_header().header().contains_key(HELD), "the header no longer names the agent's session");
    let records = world.rig.store.records(&id);
    let left = records.iter().position(
        |(_, record)| matches!(record, Record::Meta(meta) if matches!(&meta.change, Slot::Inline(change) if change.unset.iter().any(|key| key == HELD))),
    );
    let stored = records.iter().position(|(_, record)| matches!(record, Record::Compacted(_)));
    let (left, stored) = (left.expect("the write that leaves the agent's session"), stored.expect("the stored summary"));
    assert!(stored < left, "the session was left behind at {left}, before the summary was stored at {stored}");
}

/// Regression: `History::hand_over()` unsets `AGENT_SESSION` atomically with `Record::Compacted` so a
/// failed reopen whose rebuild fails can never leave the header naming the pre-compaction session A;
/// and `has_undelivered_summary()` reports true until a post-compaction reply is recorded.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hand_over_unsets_agent_session_atomically_and_reports_undelivered_summary() {
    const HELD: &str = mixdog_core_session::session::turn_ops::AGENT_SESSION;
    let agent = Arc::new(Agent {
        hands_over: true,
        fail_after_hands_over: true,
        defer_replies: Mutex::new(VecDeque::from(["first reply".to_owned()])),
        ..Agent::default()
    });
    let header = json!({
        "provider": "outside",
        "model": "default",
        HELD: { "agent": "outside", "sessionId": "sess-A" },
    });
    let (world, id, handle) = on_agents_route(&agent, &[], header).await;
    // Turn 1 produces a conversation (user + assistant reply) while `AGENT_SESSION` names `sess-A`.
    start_turn(&id, &handle, "first").await;
    until(&world, &handle, "first turn", || lock(&agent.turns).len() == 1).await;

    // Seed compaction output and run Turn 2 which triggers `hand_over()` then fails before replying.
    *lock(&world.rig.compaction.heir_rows) = Some(vec![json!({
        "role": "user",
        "content": format!("{}compacted summary body", mixdog_agent::compact::fresh::SUMMARY_PREFIX),
        "meta": { "summary": true }
    })]);
    let started =
        handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-2", "input": { "prompt": "second" } }), "op-2")).await.expect("turn/start");
    assert!(matches!(started, Reply::Value(_)), "turn/start answers a value");
    until(&world, &handle, "hand_over turn", || lock(&agent.hands_over_results).len() == 2).await;

    let handed = lock(&agent.hands_over_results).clone();
    assert!(matches!(handed.get(1), Some(Ok(Some(body))) if body.contains("compacted summary body")), "Turn 2 hand_over must summarize Turn 1: {handed:?}");
    assert!(
        !handle.live_header().header().contains_key(HELD),
        "hand_over storing Record::Compacted must atomically unset AGENT_SESSION so stale sess-A cannot be reloaded"
    );

    // Turn 3 starts with the stored summary and no post-compaction reply: `has_undelivered_summary()` must be true.
    let started =
        handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-3", "input": { "prompt": "third" } }), "op-3")).await.expect("turn/start");
    assert!(matches!(started, Reply::Value(_)), "turn/start answers a value");
    until(&world, &handle, "third turn", || lock(&agent.seen_undelivered_summary).len() == 3).await;
    assert_eq!(
        *lock(&agent.seen_undelivered_summary),
        vec![false, false, true],
        "has_undelivered_summary() must report true on the turn after a failed post-compaction hand_over"
    );
}

/// The summary a compaction of an agent's session stores owes the session's rebuilt prompt a fold, which the compaction
/// takes as it stores it: the agent's session that goes on from the summary is opened under the prompt the next turn is
/// asked with, and that turn's start has nothing owed to fold into another.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agents_compaction_leaves_the_prompt_the_next_turn_is_asked_with() {
    let agent = Arc::new(Agent::default());
    let header = json!({ "provider": "outside", "model": "default", "promptIdentity": {}, "promptStable": "stable as written" });
    let (world, id, handle) = on_agents_route(&agent, &[], header).await;
    start_turn(&id, &handle, "go").await;
    until(&world, &handle, "the first turn", || lock(&agent.turns).len() == 1).await;
    // The prompt's sources moved since it was written: a fold of it writes this.
    *lock(&world.rebuilt_prompt) = Some("stable rebuilt".to_owned());
    *lock(&world.rig.compaction.heir_rows) = Some(vec![json!({ "role": "user", "content": "what was said before" })]);

    let started =
        handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-2", "input": { "prompt": "compact" } }), "op-2")).await.expect("turn/start");
    assert!(matches!(started, Reply::Value(_)), "turn/start answers a value");
    until(&world, &handle, "the compaction", || !lock(&agent.compacted).is_empty()).await;
    let compactions = lock(&agent.compacted).clone();
    assert!(matches!(compactions.as_slice(), [Ok(Some(_))]), "{compactions:?}");
    let compacted = handle.live_header().header().as_ref().clone();
    assert_eq!(compacted.get("promptStable"), Some(&json!("stable rebuilt")), "the compaction folded the prompt it owes");
    assert!(compacted.get("compactionFoldPending").is_none(), "no fold is left owed to the next turn's start");

    let started =
        handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-3", "input": { "prompt": "next" } }), "op-3")).await.expect("turn/start");
    assert!(matches!(started, Reply::Value(_)), "turn/start answers a value");
    until(&world, &handle, "the next turn", || lock(&agent.turns).len() == 3).await;
    let (next, _) = lock(&agent.turns)[2].clone();
    assert_eq!(next.get("promptStable"), compacted.get("promptStable"), "the next turn is asked with the prompt the compaction left");
}

/// Regression (3): when rebuilding the system prompt fails after `OutsideHistory::compact` stores the
/// compaction, the stored compaction remains intact (`Record::Compacted` written, fold still pending)
/// and `rebuilt_prompt()` surfaces `Err` so the ACP handoff fails the turn without sending a request
/// under pre-compaction rules.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agents_compaction_fold_failure_surfaces_rebuilt_prompt_error() {
    let agent = Arc::new(Agent::default());
    let header = json!({ "provider": "outside", "model": "default", "promptIdentity": {}, "promptStable": "stable as written" });
    let (world, id, handle) = on_agents_route(&agent, &[], header).await;
    start_turn(&id, &handle, "go").await;
    until(&world, &handle, "the first turn", || lock(&agent.turns).len() == 1).await;

    *lock(&world.fold_error) = Some("the prompt could not be composed".to_owned());
    *lock(&world.rig.compaction.heir_rows) = Some(vec![json!({ "role": "user", "content": "what was said before" })]);

    let started =
        handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-2", "input": { "prompt": "compact" } }), "op-2")).await.expect("turn/start");
    assert!(matches!(started, Reply::Value(_)), "turn/start answers a value");
    until(&world, &handle, "the compaction", || !lock(&agent.compacted).is_empty()).await;
    let compactions = lock(&agent.compacted).clone();
    assert!(matches!(compactions.as_slice(), [Ok(Some(_))]), "compaction itself stored: {compactions:?}");
    let rebuilt = lock(&agent.rebuilt_prompts).clone();
    assert!(
        matches!(rebuilt.as_slice(), [Err(msg)] if msg.contains("the prompt could not be composed")),
        "rebuilt_prompt must surface fold failure: {rebuilt:?}"
    );
    let compacted = handle.live_header().header().as_ref().clone();
    assert_eq!(compacted.get("promptStable"), Some(&json!("stable as written")), "pre-compaction prompt was not overwritten");
    assert_eq!(compacted.get("compactionFoldPending"), Some(&json!(true)), "fold stays owed to the next turn start");
}

/// The fold a compaction of an agent's session takes can move the session's tools, which the agent's session that goes
/// on from the summary is listed: the turn's calls run on the same tools, so a call of a tool the fold added runs in that
/// turn, as one of the loop's request after its compaction would.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_an_agents_compaction_folds_in_runs_in_the_same_turn() {
    let call = ToolCall { id: "c1".into(), name: "list".into(), arguments: json!({ "path": "." }), native_type: None };
    let agent = Arc::new(Agent { call: Some(call), ..Agent::default() });
    let header = json!({ "provider": "outside", "model": "default", "promptIdentity": {}, "promptStable": "stable as written", "tools": [{ "name": "edit" }] });
    let (world, id, handle) = on_agents_route(&agent, &[], header).await;
    start_turn(&id, &handle, "go").await;
    until(&world, &handle, "the first turn", || lock(&agent.results).len() == 1).await;
    let results = lock(&agent.results).clone();
    assert!(results[0].1, "a tool the session does not hold does not run: {results:?}");
    *lock(&world.rebuilt_prompt) = Some("stable rebuilt".to_owned());
    *lock(&world.folded_tools) = Some(json!([{ "name": "edit" }, { "name": "list" }]));
    *lock(&world.rig.compaction.heir_rows) = Some(vec![json!({ "role": "user", "content": "what was said before" })]);

    let started =
        handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-2", "input": { "prompt": "compact" } }), "op-2")).await.expect("turn/start");
    assert!(matches!(started, Reply::Value(_)), "turn/start answers a value");
    until(&world, &handle, "the compacting turn", || lock(&agent.results).len() == 2).await;
    let compactions = lock(&agent.compacted).clone();
    assert!(matches!(compactions.as_slice(), [Ok(Some(_))]), "{compactions:?}");
    let (text, failed) = lock(&agent.results)[1].clone();
    assert!(!failed, "the call of the tool the fold added ran: {text}");
}
