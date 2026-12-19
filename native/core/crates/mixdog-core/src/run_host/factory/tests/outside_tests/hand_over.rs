//! Mid-turn hand-overs between the loop and agents: Stop-hook budgets, summaries and the work carried.

use super::*;

/// The Stop hook's verdicts the next world's turns get: it blocks every stop with a reason.
fn stop_hook_always_blocks() {
    let blocks: Vec<String> = (0..16).map(|_| r#"{"decision":"block","reason":"keep going"}"#.to_owned()).collect();
    HOOK_PROCESSES.with(|slot| *slot.borrow_mut() = Some(Arc::new(ScriptedHookProcesses::new(blocks, None))));
}

fn turn_ended(world: &World, id: &ThreadId) -> bool {
    world.rig.feeds.frames(id.as_str()).iter().any(|(_, method, _)| method == "turn/completed")
}

/// Whether the turn ended on the Stop-hook continuation limit.
fn at_continuation_limit(world: &World, id: &ThreadId) -> bool {
    world.rig.feeds.frames(id.as_str()).iter().any(|(_, method, params)| {
        method == "item/completed"
            && params["item"].pointer("/meta/ext/text").and_then(Value::as_str).is_some_and(|text| text.contains("continuations in this turn"))
    })
}

/// A Stop hook blocked an agent's stop, and the agent's quota ran out in that continuation: the fallback model goes on
/// within the turn's one budget of continuations (its first stop is asked as a continuation), so a hook that always blocks
/// ends the turn at the limit, not that many continuations later.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fallback_model_goes_on_within_the_stop_hook_continuations_an_agent_made() {
    use mixdog_agent::limits::STOP_CONTINUATION_LIMIT;

    stop_hook_always_blocks();
    let agent = Arc::new(Agent { quota_on_round: Some(2), ..Agent::default() });
    let answers: Vec<String> = (1..=12).map(|n| format!("answer {n}")).collect();
    let fallback = scripted(&answers.iter().map(String::as_str).collect::<Vec<_>>());
    let (world, id, handle) = outside_with_fallbacks(
        &agent,
        json!([{ "provider": "scripted", "model": "m" }]),
        vec![("scripted", fallback.clone() as Arc<dyn ProviderAdapter>)],
        json!({ "provider": "outside", "model": "default", "agent": "lead" }),
    )
    .await;
    write_stop_hook_config(world.workspace.path());

    start_turn(&id, &handle, "go").await;
    until(&world, &handle, "the turn's end", || turn_ended(&world, &id)).await;

    assert!(at_continuation_limit(&world, &id), "the turn ends at the continuation limit");
    assert_eq!(lock(&agent.turns).len(), 2, "the agent's round and the continuation its quota stopped");
    assert_eq!(lock(&fallback.requests).len(), STOP_CONTINUATION_LIMIT as usize, "the fallback's answer and the continuations left to the turn");
}

/// A Stop hook blocked an agent's stop, and the agent's quota ran out in that continuation: the agent fallback goes on
/// within the turn's one budget of continuations.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fallback_agent_goes_on_within_the_stop_hook_continuations_an_agent_made() {
    use mixdog_agent::limits::STOP_CONTINUATION_LIMIT;

    stop_hook_always_blocks();
    let agent = Arc::new(Agent { quota_on_round: Some(2), ..Agent::default() });
    let (world, id, handle) = outside_with_fallbacks(
        &agent,
        json!([{ "provider": AGENT_ROUTE, "model": "gem" }]),
        Vec::new(),
        json!({ "provider": "outside", "model": "default", "agent": "lead" }),
    )
    .await;
    write_stop_hook_config(world.workspace.path());

    start_turn(&id, &handle, "go").await;
    until(&world, &handle, "the turn's end", || turn_ended(&world, &id)).await;

    let rounds = lock(&agent.turns).len();
    assert!(at_continuation_limit(&world, &id), "the turn ends at the continuation limit after {rounds} rounds");
    // The first agent's round and the continuation its quota stopped, then the fallback's round and the continuations left.
    assert_eq!(rounds, 2 + STOP_CONTINUATION_LIMIT as usize);
}

/// A Stop hook blocked the loop's stop, and the loop's provider ran out in that continuation: the route's agent fallback
/// goes on within the turn's one budget of continuations, so a hook that always blocks ends the turn at the limit.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_fallback_of_the_loop_goes_on_within_the_stop_hook_continuations_the_loop_made() {
    use mixdog_agent::limits::STOP_CONTINUATION_LIMIT;

    stop_hook_always_blocks();
    let agent = Arc::new(Agent::default());
    OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent.clone()));
    let primary = OutFrom::new(vec![answer_events("first answer")], 1);
    let providers = GatedProviders::new(vec![("primary", primary.clone() as Arc<dyn ProviderAdapter>)]);
    let config = json!({
        "default": "lead-route",
        "presets": [{ "id": "lead-route", "provider": "primary", "model": "m1", "fallbacks": [{ "provider": AGENT_ROUTE, "model": "gem" }] }],
        "providers": { "primary": { "enabled": true } },
    });
    let world = turn_world_routed(
        primary,
        Arc::new(NoMcp),
        Vec::new(),
        false,
        None,
        None,
        Arc::new(MockFileService::default()),
        true,
        Arc::new(Fixed),
        Arc::new(Config),
        false,
        None,
        Some(routed(providers, config)),
    )
    .await;
    let (id, handle) = started_thread(&world, json!({ "provider": "primary", "model": "m1", "agent": "lead" })).await;
    write_stop_hook_config(world.workspace.path());

    start_turn(&id, &handle, "go").await;
    until(&world, &handle, "the turn's end", || turn_ended(&world, &id)).await;

    let rounds = lock(&agent.turns).len();
    assert!(at_continuation_limit(&world, &id), "the turn ends at the continuation limit after {rounds} agent rounds");
    // The loop's answer made one continuation, which its provider could not send: the agent's rounds are the rest.
    assert_eq!(rounds, STOP_CONTINUATION_LIMIT as usize);
}

/// A turn that starts on the loop's route and is moved onto the agent's by its own start (a pick held for the turn, a
/// setting that moved) is the agent's from there: a start that then fails tells the agent the turn was not run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_its_own_start_moves_onto_the_agent_tells_the_agent_when_it_then_fails() {
    let agent = Arc::new(Agent::default());
    let (world, id, handle) = on_agents_route(&agent, &[], json!({ "provider": "scripted", "model": "m", "cwd": "not/an/absolute/folder" })).await;
    *lock(&world.live_settings) = json!({ "provider": "outside", "model": "default" }).as_object().expect("a route").clone();

    start_turn(&id, &handle, "go").await;
    until(&world, &handle, "the agent told of the turn it never got", || !lock(&agent.unrun).is_empty()).await;

    let unrun = lock(&agent.unrun).clone();
    assert_eq!(unrun.len(), 1, "{unrun:?}");
    assert!(lock(&agent.turns).is_empty() && lock(&world.ledger.0).is_empty());
}

/// A turn on the route of an agent that is already known signed out, with no fallback, fails with the kind of a provider's
/// authentication failure, so the transcript offers the sign-in.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_on_a_signed_out_agent_fails_as_an_authentication_failure() {
    let agent = Arc::new(Agent { refusal: Some("Test Agent is signed out. Sign in to it in Settings.".to_owned()), signed_out: true, ..Agent::default() });
    let (world, id, handle) = on_agents_route(&agent, &[], json!({ "provider": "outside", "model": "default" })).await;

    start_turn(&id, &handle, "go").await;
    until(&world, &handle, "the failure", || world.rig.feeds.frames(id.as_str()).iter().any(|(_, _, params)| params.to_string().contains(r#""kind":"auth""#)))
        .await;
    assert!(lock(&agent.turns).is_empty(), "the agent ran nothing");
}

/// A session whose first turn failed on another provider left only an unanswered failed user row ahead of the next
/// turn: moving the route to an outside agent does not summarize it, sends no compaction request, and emits no divider.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_whose_first_turn_failed_on_another_provider_is_not_summarized_on_hand_over() {
    let agent = Arc::new(Agent { hand_over: true, ..Agent::default() });
    OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent.clone()));
    let mut refusal = ProviderError::new(mixdog_core_api::domain::provider::ErrorKind::InvalidRequest, DeliveryState::NotSent);
    refusal.message = "quota exhausted".to_owned();
    let failing: Arc<dyn ProviderAdapter> = Arc::new(Refusing {
        id: ProviderId::from("scripted"),
        policy: RetryPolicy::codex_default(),
        keepalive: KeepaliveSchedule::SPEC,
        codec: MockCodec,
        error: refusal,
    });
    let world = turn_world_full(failing, Arc::new(NoMcp), Vec::new(), false, None, None, Arc::new(MockFileService::default()), false).await;
    let (id, handle) = started_thread(&world, json!({ "provider": "scripted", "model": "m", "owner": "agent" })).await;

    start_turn(&id, &handle, "audit the renderer").await;
    until(&world, &handle, "the failed first turn", || world.rig.store.records(&id).iter().any(|(_, record)| matches!(record, Record::Amend(_)))).await;

    *lock(&world.rig.compaction.heir_rows) = Some(vec![json!({ "role": "user", "content": "should never summarize" })]);
    *lock(&world.live_settings) = json!({ "provider": "outside", "model": "default" }).as_object().expect("a route").clone();
    let started = handle
        .request(request("turn/start", json!({ "threadId": id, "opId": "op-2", "input": { "prompt": "audit the renderer" } }), "op-2"))
        .await
        .expect("turn/start");
    assert!(matches!(started, Reply::Value(_)), "turn/start answers a value");
    until(&world, &handle, "the agent's turn", || !lock(&agent.turns).is_empty()).await;

    assert_eq!(*lock(&agent.handed_over), [(false, Ok(None))]);
    assert!(lock(&world.rig.compaction.heir_asked).is_empty(), "no compaction request is made");
    let compactions = world.rig.store.records(&id).into_iter().filter(|(_, record)| matches!(record, Record::Compacted(_))).count();
    assert_eq!(compactions, 0, "no compaction record is written");
    let dividers = world
        .rig
        .feeds
        .frames(id.as_str())
        .iter()
        .filter(|(_, method, params)| method == "item/completed" && params["item"]["type"] == "contextCompaction")
        .count();
    assert_eq!(dividers, 0, "no live compaction divider is emitted");
}

/// A fresh session holding only `SessionStart` hook rows (even when the hook context contains a closing reminder tag
/// followed by its synthetic `context-ack`) is not summarized when handed over to an outside agent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_with_only_session_start_hook_rows_is_not_summarized_on_hand_over() {
    let agent = Arc::new(Agent { hand_over: true, ..Agent::default() });
    let (world, id, handle) = on_agents_route(&agent, &[], json!({ "provider": "outside", "model": "default" })).await;
    let rows: Vec<Value> = mixdog_core_session::session::lifecycle_hooks::session_start_rows(&["note with </system-reminder> inside".to_owned()])
        .expect("session start rows")
        .into_iter()
        .map(|body| json!({ "body": body, "visible": false }))
        .collect();
    handle
        .request(CoreRequest {
            method: Method("thread/roomRows/commit"),
            params: json!({ "rows": rows }),
            op: None,
            ctx: CallContext::internal("session-start-hook"),
        })
        .await
        .expect("commit session start rows");
    *lock(&world.rig.compaction.heir_rows) = Some(vec![json!({ "role": "user", "content": "should never summarize" })]);

    start_turn(&id, &handle, "hello").await;
    until(&world, &handle, "the agent's turn", || !lock(&agent.turns).is_empty()).await;

    assert_eq!(*lock(&agent.handed_over), [(false, Ok(None))]);
    assert!(lock(&world.rig.compaction.heir_asked).is_empty(), "no compaction request is made");
    let compactions = world.rig.store.records(&id).into_iter().filter(|(_, record)| matches!(record, Record::Compacted(_))).count();
    assert_eq!(compactions, 0, "no compaction record is written");
    let dividers = world
        .rig
        .feeds
        .frames(id.as_str())
        .iter()
        .filter(|(_, method, params)| method == "item/completed" && params["item"]["type"] == "contextCompaction")
        .count();
    assert_eq!(dividers, 0, "no live compaction divider is emitted");
}

/// A real earlier conversation handed over to an outside agent is summarized once and shows as a compaction does: by
/// one divider, with no hand-over notice beside it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_real_earlier_conversation_hands_over_with_one_compaction_divider() {
    let agent = Arc::new(Agent { hand_over: true, ..Agent::default() });
    let (world, id, handle) = on_agents_route(&agent, &["first answer"], json!({ "provider": "scripted", "model": "m" })).await;

    start_turn(&id, &handle, "first question").await;
    until(&world, &handle, "the first turn's answer", || !lock(&world.ledger.0).is_empty()).await;

    *lock(&world.rig.compaction.heir_rows) = Some(vec![json!({ "role": "user", "content": "summary of turn 1" })]);
    *lock(&world.live_settings) = json!({ "provider": "outside", "model": "default" }).as_object().expect("a route").clone();
    let started =
        handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-2", "input": { "prompt": "continue" } }), "op-2")).await.expect("turn/start");
    assert!(matches!(started, Reply::Value(_)), "turn/start answers a value");
    until(&world, &handle, "the agent's hand-over turn", || !lock(&agent.turns).is_empty()).await;

    let handed = lock(&agent.handed_over).clone();
    assert!(matches!(handed.as_slice(), [(true, Ok(Some(summary)))] if summary.contains("summary of turn 1")), "{handed:?}");
    assert_eq!(lock(&world.rig.compaction.heir_asked).len(), 1, "the compactor runs once");
    let records = world.rig.store.records(&id);
    let hand_over_compaction = records.iter().find_map(|(_, record)| match record {
        Record::Compacted(compacted)
            if matches!(&compacted.replacement, Slot::Inline(rows) if rows.iter().any(|row| row.body["content"] == "summary of turn 1")) =>
        {
            Some(compacted)
        }
        _ => None,
    });
    let hand_over_compaction = hand_over_compaction.expect("the hand-over summary is stored as a compaction");
    assert_eq!(hand_over_compaction.silent, None, "the hand-over compaction keeps its divider");
    let dividers = world
        .rig
        .feeds
        .frames(id.as_str())
        .iter()
        .filter(|(_, method, params)| method == "item/completed" && params["item"]["type"] == "contextCompaction")
        .count();
    assert_eq!(dividers, 1, "the hand-over shows one compaction divider");
}

/// A world whose route `primary`, sent on by `primary`, falls back to the agent's route [`AGENT_ROUTE`], and a session
/// on `primary` with `header`'s fields.
async fn falling_back_to_the_agent(
    agent: &Arc<Agent>,
    primary: Arc<OutFrom>,
    header: Value,
) -> (World, ThreadId, Arc<mixdog_core_session::session::SessionHandle>) {
    OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent.clone()));
    let providers = GatedProviders::new(vec![("primary", primary.clone() as Arc<dyn ProviderAdapter>)]);
    let config = json!({
        "default": "lead-route",
        "presets": [{ "id": "lead-route", "provider": "primary", "model": "m1", "fallbacks": [{ "provider": AGENT_ROUTE, "model": "gem" }] }],
        "providers": { "primary": { "enabled": true } },
    });
    let world = turn_world_routed(
        primary,
        Arc::new(NoMcp),
        Vec::new(),
        false,
        None,
        None,
        Arc::new(MockFileService::default()),
        false,
        Arc::new(Fixed),
        Arc::new(Config),
        false,
        None,
        Some(routed(providers, config)),
    )
    .await;
    let (id, handle) = started_thread(&world, header).await;
    (world, id, handle)
}

/// A main session's first request, refused before anything was sent because every account of its route is out, moves
/// to the route's fallback on an agent outside the loop as it would to a provider's: the session is written onto the
/// agent's route with the failure recorded, the switch is told once, and the agent runs the turn on the input as the loop
/// sent it, to the turn's end.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_every_account_refuses_hands_the_turn_to_the_routes_agent_fallback() {
    let agent = Arc::new(Agent::default());
    let (world, id, handle) =
        falling_back_to_the_agent(&agent, OutFrom::new(Vec::new(), 0), json!({ "provider": "primary", "model": "m1", "agent": "lead" })).await;

    start_turn(&id, &handle, "review the change today").await;
    until(&world, &handle, "the agent's turn", || !lock(&agent.turns).is_empty()).await;

    let (header, input) = lock(&agent.turns)[0].clone();
    assert_eq!((provider_of(&header), header["model"].as_str()), (AGENT_ROUTE, Some("gem")));
    let sent = prompt_text(&input);
    assert!(sent.starts_with("review the change today"), "{sent}");
    assert_eq!(sent.matches("# Current Time").count(), 1, "the input carries the turn's reminders once: {sent}");
    let header = handle.live_header().header();
    assert_eq!(provider_of(&header), AGENT_ROUTE);
    assert_eq!(header["routeFallbackFailures"][0]["kind"], "quota_exhausted", "{header:?}");
    assert_eq!(header["lastHandoff"], "done", "the agent's answer is the turn's result");
    let switched = world
        .rig
        .feeds
        .frames(id.as_str())
        .iter()
        .filter(|(_, method, params)| method == "item/completed" && params["item"].to_string().contains("switched to"))
        .count();
    assert_eq!(switched, 1, "the switch is told once");
}

/// A sub-agent's route that runs out after the turn's first tool round hands the rest of the turn to its fallback on an
/// agent outside the loop: the conversation reaches the agent as the session's own compaction summarizes it, made of the
/// turn as the loop left it (its input, the call and the call's result), and the agent runs the turn there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sub_agents_route_running_out_mid_turn_hands_what_was_done_to_the_agent_fallback() {
    let agent = Arc::new(Agent { hands_over: true, ..Agent::default() });
    let round = vec![
        StreamEvent::ToolCallDone(ToolCall { id: "c1".into(), name: "list".into(), arguments: json!({ "path": "." }), native_type: None }),
        StreamEvent::Completed { stop: Some(StopReason::ToolUse), pricing_model: None, request_ms: None },
    ];
    let header = json!({ "provider": "primary", "model": "m1", "agent": "reviewer", "owner": "agent", "routeFallbackSource": { "preset": "lead-route" } });
    let (world, id, handle) = falling_back_to_the_agent(&agent, OutFrom::new(vec![round], 1), header).await;
    *lock(&world.rig.compaction.heir_rows) = Some(vec![json!({ "role": "user", "content": "a review was asked for; the files were listed" })]);

    start_turn(&id, &handle, "review the change").await;
    until(&world, &handle, "the agent's turn", || !lock(&agent.turns).is_empty()).await;

    let seen = lock(&world.rig.compaction.heir_seen).clone();
    let roles: Vec<&str> = seen.first().into_iter().flatten().map(|row| row["role"].as_str().unwrap_or_default()).collect();
    assert_eq!(roles, ["user", "assistant", "tool"], "{seen:?}");
    assert!(prompt_text(&seen[0][0]).starts_with("review the change"), "{seen:?}");
    let handed = lock(&agent.hands_over_results).clone();
    assert!(matches!(handed.as_slice(), [Ok(Some(summary))] if summary.contains("the files were listed")), "{handed:?}");
    let (header, _) = lock(&agent.turns)[0].clone();
    assert_eq!((provider_of(&header), header["owner"].as_str()), (AGENT_ROUTE, Some("agent")));
}

/// Mid-turn tool-only hand-over through the real compactor (no stubbed `heir_rows`) summarizes the tool call, hands
/// the agent the tool call name/args and labeled result, and stores the compacted transcript with the turn's input
/// ahead of the retained loop tool rows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mid_turn_tool_only_hand_over_uses_real_compactor_and_keeps_input_before_loop_tool_rows() {
    let agent = Arc::new(Agent { hands_over: true, ..Agent::default() });
    OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent.clone()));
    let round = vec![
        StreamEvent::ToolCallDone(ToolCall { id: "c1".into(), name: "list".into(), arguments: json!({ "path": "." }), native_type: None }),
        StreamEvent::Completed { stop: Some(StopReason::ToolUse), pricing_model: None, request_ms: None },
    ];
    let primary = OutFrom::new(vec![round], 1);
    let providers = GatedProviders::new(vec![("primary", primary.clone() as Arc<dyn ProviderAdapter>)]);
    let config = json!({
        "default": "lead-route",
        "presets": [{ "id": "lead-route", "provider": "primary", "model": "m1", "fallbacks": [{ "provider": AGENT_ROUTE, "model": "gem" }] }],
        "providers": { "primary": { "enabled": true } },
    });
    let world = turn_world_routed(
        primary,
        Arc::new(NoMcp),
        Vec::new(),
        false,
        None,
        None,
        Arc::new(MockFileService::default()),
        false,
        Arc::new(Fixed),
        Arc::new(Windowed { auto: false }),
        true,
        None,
        Some(routed(providers, config)),
    )
    .await;
    let header = json!({ "provider": "primary", "model": "m1", "agent": "reviewer", "owner": "agent", "routeFallbackSource": { "preset": "lead-route" } });
    let (id, handle) = started_thread(&world, header).await;

    start_turn(&id, &handle, "review the change").await;
    until(&world, &handle, "the agent's turn", || !lock(&agent.turns).is_empty()).await;

    let handed = lock(&agent.hands_over_results).clone();
    let summary = match handed.as_slice() {
        [Ok(Some(summary))] => summary.as_str(),
        other => panic!("expected real-compactor hand-over summary: {other:?}"),
    };
    assert!(summary.contains(mixdog_agent::compact::fresh::SUMMARY_PREFIX), "{summary}");
    assert!(summary.contains("acp-agent|gem|"), "summary came from the real compactor: {summary}");
    assert!(summary.contains("[tool call] list({\"path\":\".\"})"), "tool call preserved: {summary}");
    assert!(summary.contains("## Tool result (list)"), "tool result labeled with call name: {summary}");

    let records = world.rig.store.records(&id);
    let replacement = records
        .iter()
        .rev()
        .find_map(|(_, record)| match record {
            Record::Compacted(compacted) => match &compacted.replacement {
                Slot::Inline(entries) => Some(entries.clone()),
                _ => None,
            },
            _ => None,
        })
        .expect("compacted record stored");
    let user_pos = replacement.iter().position(|entry| prompt_text(&entry.body).starts_with("review the change")).expect("turn input kept");
    let call_pos =
        replacement.iter().position(|entry| entry.body["role"] == "assistant" && entry.body.to_string().contains("\"list\"")).expect("loop tool-call row kept");
    let tool_pos = replacement.iter().position(|entry| entry.body["role"] == "tool").expect("loop tool-result row kept");
    assert!(user_pos < call_pos && call_pos < tool_pos, "input must precede loop tool rows: {replacement:?}");
}

/// Chained fallback (provider A -> provider B -> ACP agent) on a fresh session does not treat the turn's own input as
/// prior conversation even though the first hop called `sink.replace` and raised `base.held`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chained_fallback_on_fresh_session_treats_turn_as_having_no_prior_conversation() {
    let agent = Arc::new(Agent { hands_over: true, ..Agent::default() });
    OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent.clone()));
    let primary = OutFrom::named("primary", Vec::new(), 0);
    let secondary = OutFrom::named("secondary", Vec::new(), 0);
    let providers =
        GatedProviders::new(vec![("primary", primary.clone() as Arc<dyn ProviderAdapter>), ("secondary", secondary.clone() as Arc<dyn ProviderAdapter>)]);
    let config = json!({
        "default": "lead-route",
        "presets": [{
            "id": "lead-route",
            "provider": "primary",
            "model": "m1",
            "fallbacks": [
                { "provider": "secondary", "model": "m2" },
                { "provider": AGENT_ROUTE, "model": "gem" },
            ],
        }],
        "providers": { "primary": { "enabled": true }, "secondary": { "enabled": true } },
    });
    let world = turn_world_routed(
        primary,
        Arc::new(NoMcp),
        Vec::new(),
        false,
        None,
        None,
        Arc::new(MockFileService::default()),
        false,
        Arc::new(Fixed),
        Arc::new(Config),
        false,
        None,
        Some(routed(providers, config)),
    )
    .await;
    let (id, handle) = started_thread(&world, json!({ "provider": "primary", "model": "m1", "agent": "lead" })).await;

    start_turn(&id, &handle, "fresh chained turn").await;
    until(&world, &handle, "the agent's turn", || !lock(&agent.turns).is_empty()).await;

    assert_eq!(*lock(&agent.hands_over_results), [Ok(None)], "fresh session has no prior conversation to summarize");
    assert!(lock(&world.rig.compaction.heir_seen).is_empty(), "fresh session must not invoke compactor");
    let records = world.rig.store.records(&id);
    assert!(
        !records.iter().any(|(_, record)| matches!(record, Record::Compacted(c) if c.silent != Some(true) || c.dropped_count != Some(0))),
        "no spurious compaction record: {records:?}"
    );
}

/// Stopping an ACP fallback turn after an earlier hop already completed tool work does not rewind the turn's prompt.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stopping_acp_fallback_after_earlier_hop_and_tool_round_does_not_rewind_prompt() {
    let agent = Arc::new(Agent { hold: true, hands_over: true, ..Agent::default() });
    OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent.clone()));
    let round = vec![
        StreamEvent::ToolCallDone(ToolCall { id: "c1".into(), name: "list".into(), arguments: json!({ "path": "." }), native_type: None }),
        StreamEvent::Completed { stop: Some(StopReason::ToolUse), pricing_model: None, request_ms: None },
    ];
    let primary = OutFrom::named("primary", Vec::new(), 0);
    let secondary = OutFrom::named("secondary", vec![round], 1);
    let providers =
        GatedProviders::new(vec![("primary", primary.clone() as Arc<dyn ProviderAdapter>), ("secondary", secondary.clone() as Arc<dyn ProviderAdapter>)]);
    let config = json!({
        "default": "lead-route",
        "presets": [{
            "id": "lead-route",
            "provider": "primary",
            "model": "m1",
            "fallbacks": [
                { "provider": "secondary", "model": "m2" },
                { "provider": AGENT_ROUTE, "model": "gem" },
            ],
        }],
        "providers": { "primary": { "enabled": true }, "secondary": { "enabled": true } },
    });
    let world = turn_world_routed(
        primary,
        Arc::new(NoMcp),
        Vec::new(),
        false,
        None,
        None,
        Arc::new(MockFileService::default()),
        false,
        Arc::new(Fixed),
        Arc::new(Config),
        false,
        None,
        Some(routed(providers, config)),
    )
    .await;
    let (id, handle) = started_thread(&world, json!({ "provider": "primary", "model": "m1", "agent": "lead" })).await;
    let input = json!({ "prompt": "run then stop", "options": { "clientSubmissionId": "sub-chain" } });
    let started = handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-1", "input": input }), "op-1")).await.expect("turn/start");
    assert!(matches!(started, Reply::Value(_)), "turn/start answers a value");
    eventually_on_awaiting(
        || "the agent's turn".to_owned(),
        &[&world.rig.store.committed, handle.stepped(), &agent.handed],
        || (!lock(&agent.turns).is_empty()).then_some(()),
    )
    .await;

    let ctx = CallContext::connection(ConnectionId(1), mixdog_protocol::Origin::Local, mixdog_rt::CancellationToken::new());
    handle
        .stop(mixdog_core_api::thread::Stop { turn: None, restore_prompt: Some(true), submission_id: Some("sub-chain".to_owned()), ctx })
        .await
        .expect("stop");
    until(&world, &handle, "the stopped turn's end", || true).await;

    let records = world.rig.store.records(&id);
    assert!(!records.iter().any(|(_, record)| matches!(record, Record::Rewind(_))), "work was performed so prompt must not rewind: {records:?}");
}

/// Mid-turn hand-over reuses the turn's existing `TodoGuards` instead of calling `start_turn` a second time, preserving
/// both `todoCheck` mutation counts and any todo list finished during the loop half.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mid_turn_hand_over_preserves_todo_guards_and_finished_todo_list() {
    use mixdog_tools::state::todo::{TodoList, TodoPhase, TodoStatus, TodoStore, TodoTask};

    // Part 1: mutation count recorded during the loop half survives hand-over into saved `todoCheck`.
    let agent = Arc::new(Agent::default());
    OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent.clone()));
    let edit_round = vec![
        StreamEvent::ToolCallDone(ToolCall { id: "e1".into(), name: "edit".into(), arguments: json!({}), native_type: None }),
        StreamEvent::Completed { stop: Some(StopReason::ToolUse), pricing_model: None, request_ms: None },
    ];
    let primary = OutFrom::new(vec![edit_round], 1);
    let providers = GatedProviders::new(vec![("primary", primary.clone() as Arc<dyn ProviderAdapter>)]);
    let config = json!({
        "default": "lead-route",
        "presets": [{ "id": "lead-route", "provider": "primary", "model": "m1", "fallbacks": [{ "provider": AGENT_ROUTE, "model": "gem" }] }],
        "providers": { "primary": { "enabled": true } },
    });
    let world = turn_world_routed(
        primary,
        Arc::new(NoMcp),
        Vec::new(),
        false,
        None,
        Some(vec![named("list"), named("edit")]),
        Arc::new(MockFileService::default()),
        true,
        Arc::new(Fixed),
        Arc::new(Config),
        false,
        None,
        Some(routed(providers, config.clone())),
    )
    .await;
    let (id, handle) =
        started_thread(&world, json!({ "provider": "primary", "model": "m1", "agent": "lead", "tools": [{ "name": "list" }, { "name": "edit" }] })).await;
    start_turn(&id, &handle, "edit then hand over").await;
    until(&world, &handle, "the agent's turn", || !lock(&agent.turns).is_empty()).await;
    assert_eq!(handle.live_header().header()["todoCheck"]["staleMutations"], json!(1), "{:?}", handle.live_header().header()["todoCheck"]);

    // Part 2: a todo list finished during the loop half is not cleared by a second `start_turn(true)` on hand-over.
    struct FinishTodo(ToolSpec, Arc<std::sync::OnceLock<Arc<mixdog_core_session::session::testing::TestTodos>>>);
    #[async_trait]
    impl Tool for FinishTodo {
        fn spec(&self) -> &ToolSpec {
            &self.0
        }
        async fn call(&self, _: &ToolContext, _: JsonValue) -> ToolOutcome {
            let todos = self.1.get().expect("todo store wired");
            let done = TodoList {
                phases: vec![TodoPhase {
                    name: "Work".to_owned(),
                    tasks: vec![TodoTask { content: "done step".to_owned(), status: TodoStatus::Completed, note: None }],
                }],
                updated_at_ms: 1,
            };
            *lock(&todos.0) = done;
            Ok(ToolOutput { parts: vec![ToolPart::Text("finished".into())], ..ToolOutput::default() })
        }
    }
    let finish_slot = Arc::new(std::sync::OnceLock::new());
    let finish_tool: Arc<dyn Tool> = Arc::new(FinishTodo(
        ToolSpec {
            name: "finish_todo".into(),
            title: None,
            trigger: None,
            public: true,
            aliases: Vec::new(),
            description: "finish_todo".into(),
            input_schema: json!({ "type": "object" }),
            annotations: ToolAnnotations::default(),
            parallel_safe: true,
            exclusive_with: Vec::new(),
        },
        finish_slot.clone(),
    ));
    let agent = Arc::new(Agent::default());
    OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent.clone()));
    let finish_round = vec![
        StreamEvent::ToolCallDone(ToolCall { id: "f1".into(), name: "finish_todo".into(), arguments: json!({}), native_type: None }),
        StreamEvent::Completed { stop: Some(StopReason::ToolUse), pricing_model: None, request_ms: None },
    ];
    let primary = OutFrom::new(vec![finish_round], 1);
    let providers = GatedProviders::new(vec![("primary", primary.clone() as Arc<dyn ProviderAdapter>)]);
    let world = turn_world_routed(
        primary,
        Arc::new(NoMcp),
        Vec::new(),
        false,
        None,
        Some(vec![named("list"), finish_tool]),
        Arc::new(MockFileService::default()),
        true,
        Arc::new(Fixed),
        Arc::new(Config),
        false,
        None,
        Some(routed(providers, config)),
    )
    .await;
    let (id, handle) =
        started_thread(&world, json!({ "provider": "primary", "model": "m1", "agent": "lead", "tools": [{ "name": "list" }, { "name": "finish_todo" }] }))
            .await;
    let _ = finish_slot.set(world.rig.todos.clone());
    start_turn(&id, &handle, "finish todos then hand over").await;
    until(&world, &handle, "the agent's turn", || !lock(&agent.turns).is_empty()).await;
    let remaining = world.rig.todos.read(&id).await;
    assert_eq!(remaining.phases.len(), 1, "finished todo list must not be cleared on mid-turn hand-over: {remaining:?}");
}
