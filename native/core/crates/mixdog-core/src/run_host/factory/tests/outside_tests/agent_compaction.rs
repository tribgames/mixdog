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

/// The prompt an agent's compaction rebuilt states the settings the turn's message had told: the message is sent without that
/// notice, and what the person typed and any other notice stay.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agents_compaction_sends_the_turns_message_without_its_settings_notice() {
    let agent = Arc::new(Agent::default());
    let header = json!({ "provider": "outside", "model": "default", "promptIdentity": {}, "promptStable": "stable as written" });
    let (world, id, handle) = on_agents_route(&agent, &[], header).await;
    start_turn(&id, &handle, "go").await;
    until(&world, &handle, "the first turn", || lock(&agent.turns).len() == 1).await;
    let mut staged = settings_notice();
    staged["workspaceReroot"] = json!({ "revision": 1, "seen": { "cwd": "/old" }, "target": { "cwd": "/new" } });
    let patch = request("thread/header/patch", json!({ "threadId": id, "set": staged }), "op-patch");
    handle.request(CoreRequest { op: None, ctx: CallContext::internal("test"), ..patch }).await.expect("staged");
    *lock(&world.rebuilt_prompt) = Some("stable rebuilt".to_owned());
    *lock(&world.rig.compaction.heir_rows) = Some(vec![json!({ "role": "user", "content": "what was said before" })]);

    let typed = "compact Settings changed during this conversation;";
    handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-2", "input": { "prompt": typed } }), "op-2")).await.expect("turn/start");
    until(&world, &handle, "the compaction", || !lock(&agent.compacted).is_empty()).await;
    let compactions = lock(&agent.compacted).clone();
    assert!(matches!(compactions.as_slice(), [Ok(Some(_))]), "{compactions:?}");
    assert!(prompt_text(&lock(&agent.turns)[1].1).contains("Added: docx"));
    let sent = lock(&agent.sent_inputs).clone();
    let context = world.directory.model_context(&id).read().await.expect("the stored context");
    let kept = context.iter().map(|(_, row)| row.to_string()).find(|row| row.contains(typed)).expect("the kept input");
    for text in [&sent[0], &kept] {
        assert!(text.contains(typed) && text.contains("The working folder is now /new") && !text.contains("Added: docx"), "{text}");
    }
}

/// The header of a session whose next message tells a setting.
fn settings_notice() -> Value {
    let settings = format!("{}\n\n# Skills\nAdded: docx\n\n</system-reminder>", mixdog_core_prompt::prompt::notice::NOTICE_OPEN);
    json!({ "promptSettingsNotice": { "revision": 1, "content": settings, "record": { "hashes": {}, "texts": {} }, "emitted": ["skills"], "fresh": ["skills"] } })
}

/// An agent that compacted the session and then ran out of quota hands the turn on without the settings notice its message
/// carried: the model that goes on reads it in no copy of the message.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_handed_on_after_a_compaction_carries_no_notice() {
    for next_agent in [false, true] {
        let agent = Arc::new(Agent { quota_on_round: Some(2), ..Agent::default() });
        let fallback = scripted(&["one", "two"]);
        let route = if next_agent { json!([{ "provider": AGENT_ROUTE, "model": "gem" }]) } else { json!([{ "provider": "scripted", "model": "m" }]) };
        let header = json!({ "provider": "outside", "model": "default", "agent": "lead", "promptIdentity": {}, "promptStable": "stable as written" });
        let (world, id, handle) = outside_with_fallbacks(&agent, route, vec![("scripted", fallback.clone() as Arc<dyn ProviderAdapter>)], header).await;
        start_turn(&id, &handle, "go").await;
        until(&world, &handle, "the first turn", || lock(&agent.turns).len() == 1).await;
        let patch = request("thread/header/patch", json!({ "threadId": id, "set": settings_notice() }), "op-patch");
        handle.request(CoreRequest { op: None, ctx: CallContext::internal("test"), ..patch }).await.expect("staged");
        *lock(&world.rebuilt_prompt) = Some("stable rebuilt".to_owned());
        *lock(&world.rig.compaction.heir_rows) = Some(vec![json!({ "role": "user", "content": "what was said before" })]);

        for (turn, prompt) in [(2, "compact this"), (3, "next")] {
            let op = format!("op-{turn}");
            handle.request(request("turn/start", json!({ "threadId": id, "opId": op, "input": { "prompt": prompt } }), &op)).await.expect("turn/start");
            let asked = || lock(&agent.turns).len() + lock(&fallback.requests).len() > turn;
            until(&world, &handle, "the turn that went on", asked).await;
        }
        let first = prompt_text(&lock(&agent.turns)[1].1);
        assert!(first.starts_with("compact this") && first.contains("Added: docx"), "{first}");
        let mut later: Vec<String> = lock(&agent.turns)[2..].iter().map(|(_, input)| input.to_string()).collect();
        later.extend(lock(&fallback.requests).iter().map(|request| format!("{:?}", request.messages)));
        assert!(later.iter().any(|sent| sent.contains("compact this")), "next_agent={next_agent}: {later:?}");
        assert!(
            later.iter().filter(|sent| sent.contains("compact this")).all(|sent| sent.matches("Added: docx").count() <= usize::from(sent.contains("next"))),
            "next_agent={next_agent}: {later:?}"
        );
        let context = world.directory.model_context(&id).read().await.expect("the stored context");
        let kept: Vec<String> = context.iter().map(|(_, row)| row.to_string()).collect();
        assert!(
            kept.iter().any(|row| row.contains("compact this"))
                && kept.iter().filter(|row| row.contains("compact this")).all(|row| !row.contains("Added: docx")),
            "{kept:?}"
        );
    }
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

/// The folder a turn's message told stays in it through the agent's compaction, and is told by no later turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_an_agents_compaction_keeps_in_the_message_is_told_once() {
    let agent = Arc::new(Agent::default());
    let (world, id, handle) = on_agents_route(&agent, &[], json!({ "provider": "outside", "model": "default" })).await;
    start_turn(&id, &handle, "go").await;
    until(&world, &handle, "the first turn", || lock(&agent.turns).len() == 1).await;
    let staged = json!({ "workspaceReroot": { "revision": 1, "seen": { "cwd": "/old" }, "target": { "cwd": "/new" } } });
    let patch = request("thread/header/patch", json!({ "threadId": id, "set": staged }), "op-patch");
    handle.request(CoreRequest { op: None, ctx: CallContext::internal("test"), ..patch }).await.expect("staged");
    *lock(&world.rig.compaction.heir_rows) = Some(vec![json!({ "role": "user", "content": "what was said before" })]);
    for (turn, prompt) in [(2, "compact"), (3, "next"), (4, "last")] {
        let op = format!("op-{turn}");
        handle.request(request("turn/start", json!({ "threadId": id, "opId": op, "input": { "prompt": prompt } }), &op)).await.expect("turn/start");
        until(&world, &handle, "the turn", || lock(&agent.turns).len() == turn).await;
    }
    let told: Vec<bool> = lock(&agent.turns)[1..].iter().map(|(_, input)| prompt_text(input).contains("The working folder is now /new")).collect();
    assert_eq!(told, [true, false, false]);
}

/// An agent's compaction the disk refused fails: the agent's session stands, no divider shows, and the next one works.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agents_compaction_the_disk_refused_leaves_the_session_as_it_was() {
    const HELD: &str = mixdog_core_session::session::turn_ops::AGENT_SESSION;
    let agent = Arc::new(Agent::default());
    let header = json!({ "provider": "outside", "model": "default", HELD: { "agent": "outside", "sessionId": "s-1" } });
    let (world, id, handle) = on_agents_route(&agent, &[], header).await;
    start_turn(&id, &handle, "go").await;
    until(&world, &handle, "the first turn", || lock(&agent.turns).len() == 1).await;
    *lock(&world.rig.compaction.heir_rows) = Some(vec![json!({ "role": "user", "content": "what was said before" })]);
    *lock(&agent.disk_full) = Some(world.rig.store.failing.clone());
    for (turn, stored) in [(2, false), (3, true)] {
        let op = format!("op-{turn}");
        handle.request(request("turn/start", json!({ "threadId": id, "opId": op, "input": { "prompt": "compact" } }), &op)).await.expect("turn/start");
        until(&world, &handle, "the compaction", || lock(&agent.compacted).len() == turn - 1).await;
        let made = lock(&agent.compacted).last().cloned().expect("made");
        assert_eq!(made.is_ok(), stored, "{made:?}");
        assert_eq!(handle.live_header().header().contains_key(HELD), !stored);
        let shown = world.rig.feeds.frames(id.as_str()).iter().filter(|(_, _, params)| params["item"]["type"] == "contextCompaction").count();
        assert_eq!(shown, usize::from(stored));
        *lock(&world.rig.store.failing) = None;
    }
}
