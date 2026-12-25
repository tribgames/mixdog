//! An outside agent's turn from its start to its settlement, stop and watchdog.

use super::*;

/// A turn of a session on an outside agent's route is begun by the loop's own start and handed over where the loop
/// would be entered: the input the agent gets carries the reminders a turn of the loop sends with it, no provider of
/// Mixdog's is asked, and a call the agent makes of the session's tools runs through the turn's own pipeline.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_on_an_outside_agents_route_is_begun_as_the_loops_and_handed_to_the_agent() {
    let call = ToolCall { id: "c1".into(), name: "list".into(), arguments: json!({ "path": "." }), native_type: None };
    let agent = Arc::new(Agent { call: Some(call), ..Agent::default() });
    let (world, id, handle) = on_agents_route(&agent, &[], json!({ "provider": "outside", "model": "default", "tools": [{ "name": "list" }] })).await;

    start_turn(&id, &handle, "what day is it today?").await;
    until(&world, &handle, "the agent's turn", || !lock(&agent.turns).is_empty()).await;

    let (header, input) = lock(&agent.turns)[0].clone();
    assert_eq!(provider_of(&header), "outside");
    let sent = prompt_text(&input);
    assert!(sent.starts_with("what day is it today?"), "{sent}");
    assert!(sent.contains("<system-reminder>\n# Current Time"), "the input carries the turn's reminders: {sent}");
    let results = lock(&agent.results).clone();
    assert_eq!(results.iter().map(|(_, failed)| *failed).collect::<Vec<_>>(), [false], "{results:?}");
    // The call's two approval entry points went where the composition sends a run's approvals, as a call of the loop's do.
    assert_eq!(*lock(&world.asked.0), [id.as_str(), id.as_str()]);
    assert!(lock(&agent.unrun).is_empty() && lock(&agent.loop_turns).is_empty());
    assert!(lock(&world.ledger.0).is_empty(), "no provider of Mixdog's answered the turn");
}

/// A sub-agent's turn on an outside agent's route has the route its header names, as the agents panel reads it, from
/// the moment the agent is handed the turn: the agent makes no model request for the pool to observe one from.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sub_agents_turn_on_an_outside_route_carries_its_route_while_the_agent_runs_it() {
    let liveness = mixdog_services::task_reports::runtime_state::RuntimeLiveness::new();
    LIVENESS.with(|slot| *slot.borrow_mut() = Some(liveness.clone()));
    let agent = Arc::new(Agent { liveness: Some(liveness), ..Agent::default() });
    let header = json!({ "provider": "outside", "model": "gem", "effort": "high", "owner": "agent" });
    let (world, id, handle) = on_agents_route(&agent, &[], header).await;

    start_turn(&id, &handle, "go").await;
    until(&world, &handle, "the agent's turn", || !lock(&agent.turns).is_empty()).await;

    let route = lock(&agent.routes)[0].clone().expect("the turn's route is published");
    assert_eq!((route["provider"].as_str(), route["model"].as_str(), route["effort"].as_str()), (Some("outside"), Some("gem"), Some("high")));
}

/// The result an outside agent's finished turn gave is what the session keeps as its result for its owner, as a turn of
/// the loop keeps its own: an earlier turn's kept result is not read in its place.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_outside_agents_finished_turn_is_the_result_the_session_keeps_for_its_owner() {
    let agent = Arc::new(Agent::default());
    let header = json!({ "provider": "outside", "model": "default", "owner": "agent", "lastHandoff": "an earlier turn's result" });
    let (world, id, handle) = on_agents_route(&agent, &[], header).await;

    start_turn(&id, &handle, "go").await;
    until(&world, &handle, "the agent's turn", || !lock(&agent.turns).is_empty()).await;

    let header = handle.live_header().header();
    assert_eq!(header["lastHandoff"], "done");
    assert!(header["lastHandoffTurn"].as_str().is_some_and(|turn| !turn.is_empty()), "{header:?}");
}

/// A finished turn of an outside agent that committed no text keeps an empty result, as a turn of the loop does: the
/// owner reads that turn's empty result, not an earlier turn's kept result or rows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_outside_agents_finished_turn_without_text_keeps_an_empty_result_for_its_owner() {
    let agent = Arc::new(Agent { silent: true, ..Agent::default() });
    let header = json!({ "provider": "outside", "model": "default", "owner": "agent", "lastHandoff": "an earlier turn's result" });
    let (world, id, handle) = on_agents_route(&agent, &[], header).await;
    start_turn(&id, &handle, "go").await;
    until(&world, &handle, "the agent's turn", || !lock(&agent.turns).is_empty()).await;
    let header = handle.live_header().header();
    assert_eq!(header.get("lastHandoff"), Some(&json!("")), "{header:?}");
    assert!(header["lastHandoffTurn"].as_str().is_some_and(|turn| !turn.is_empty()), "{header:?}");
}

/// A check-in's turn an outside agent ended without a word leaves the result before it, unless the agent named no end; the same
/// end of a task's result, in a session somebody waits for, is an empty result as any other turn's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_outside_agents_silent_end_of_a_check_in_keeps_the_result_before_it() {
    use mixdog_tools::exec::TaskNotifier;

    let bots = json!({ "agentId": "ann", "sessionId": "sess_home_ann" });
    for (stops, notice, origin, kept) in
        [(Some("end_turn"), "task-1:check-in:5", Value::Null, "serving"), (Some("end_turn"), "task-1", bots, ""), (None, "task-1:check-in:5", Value::Null, "")]
    {
        let agent = Arc::new(Agent { silent: true, stops, ..Agent::default() });
        let header = json!({ "provider": "outside", "model": "default", "lastHandoff": "serving", "taskOrigin": origin });
        let (world, id, handle) = on_agents_route(&agent, &[], header).await;
        world.directory.finished(&id, "shell", notice, "completed", "task-1 wrote no output".into()).await;
        until(&world, &handle, "the agent's turn", || !lock(&agent.turns).is_empty()).await;
        assert_eq!(handle.live_header().header()["lastHandoff"], kept, "{stops:?} {notice}");
    }
}

/// The asks the world's sessions recorded where the statusline footer reads a route's spend, every one written.
async fn recorded_asks(world: &World) -> Vec<Value> {
    world.gateway.flush_final().await;
    let written = crate::run_host::fixture_fs::read_to_string(world.gateway.store_path()).unwrap_or_default();
    written.lines().filter(|line| !line.trim().is_empty()).map(|line| serde_json::from_str(line).expect("an event")).collect()
}

/// The ask of an outside agent's finished turn is settled as a finished turn of the loop settles its own
/// (`settleAskTurn`): the usage the agent reported for it, which reached the session as a call's report, is counted once
/// in the session's totals, and the ask is recorded where the statusline footer reads a route's spend, over the
/// conversation as the request saw it: the system messages, then the prompt.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_outside_agents_finished_turn_settles_its_ask_with_the_usage_the_agent_reported() {
    let usage = mixdog_core_api::domain::provider::Usage { input_tokens: 1_200, output_tokens: 300, ..Default::default() };
    let agent = Arc::new(Agent { usage: Some(usage), ..Agent::default() });
    let header = json!({ "provider": "outside", "model": "default", "promptBase": "The session's rules." });
    let (world, id, handle) = on_agents_route(&agent, &[], header).await;

    start_turn(&id, &handle, "go").await;
    until(&world, &handle, "the agent's turn", || !lock(&agent.turns).is_empty()).await;

    let header = handle.live_header().header();
    let totals = (header.get("totalInputTokens").and_then(Value::as_f64), header.get("totalOutputTokens").and_then(Value::as_f64));
    assert_eq!(totals, (Some(1_200.0), Some(300.0)), "counted once: {header:?}");
    let asks = recorded_asks(&world).await;
    assert_eq!(asks.len(), 1, "{asks:?}");
    let ask = &asks[0];
    assert_eq!((ask["provider"].as_str(), ask["inputTokens"].as_f64(), ask["outputTokens"].as_f64()), (Some("outside"), Some(1_200.0), Some(300.0)), "{ask}");
    let system = system_messages(&header).len();
    assert!(system > 0, "the session has a system prompt: {header:?}");
    assert_eq!(ask["messageCount"].as_u64(), Some(system as u64 + 1), "{ask}");
}

/// A finished turn the agent reported no usage for has no ask to settle: the session's reading of its context and its
/// totals stay as they were, and no ask is recorded for the statusline.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_outside_agents_turn_that_reported_no_usage_settles_nothing() {
    let agent = Arc::new(Agent::default());
    let header = json!({ "provider": "outside", "model": "default", "lastContextTokens": 5_000 });
    let (world, id, handle) = on_agents_route(&agent, &[], header).await;

    start_turn(&id, &handle, "go").await;
    until(&world, &handle, "the agent's turn", || !lock(&agent.turns).is_empty()).await;

    let header = handle.live_header().header();
    assert_eq!(header.get("lastContextTokens").and_then(Value::as_f64), Some(5_000.0), "{header:?}");
    assert!(!header.contains_key("totalInputTokens") && !header.contains_key("totalOutputTokens"), "{header:?}");
    assert!(recorded_asks(&world).await.is_empty());
}

/// A stop whose token fires as an outside agent's turn finishes takes nothing from the finished turn: its result is kept
/// for its owner and its ask is settled with the usage the agent reported.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_landing_as_an_outside_agents_turn_finishes_keeps_its_settlement() {
    let usage = mixdog_core_api::domain::provider::Usage { input_tokens: 1_200, output_tokens: 300, ..Default::default() };
    let agent = Arc::new(Agent { usage: Some(usage), stopped_as_it_ends: true, ..Agent::default() });
    let (world, id, handle) = on_agents_route(&agent, &[], json!({ "provider": "outside", "model": "default", "owner": "agent" })).await;

    start_turn(&id, &handle, "go").await;
    until(&world, &handle, "the agent's turn", || !lock(&agent.turns).is_empty()).await;

    let header = handle.live_header().header();
    assert_eq!(header["lastHandoff"], "done", "{header:?}");
    assert_eq!(recorded_asks(&world).await.len(), 1, "the finished ask is settled");
}

struct NoRelease;

impl mixdog_core_session::session::agent_registry::RuntimeRelease for NoRelease {
    fn release(&self, _: &ThreadId, _: &str) {}
}

/// An unattended turn (a sub-agent's) on an agent's route whose agent goes quiet after it began to answer is stopped as a
/// stalled turn of the loop is: the watchdog reads the progress the agent's turn marks, and the turn fails with its
/// sentence.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stalled_unattended_turn_on_an_agents_route_is_stopped_by_the_watchdog() {
    use mixdog_agent::agent_tool::flow::seams::{ToolResultMessage, TurnHooks, TurnKind, TurnRequest, TurnSessions};
    let clock = Arc::new(Moving(AtomicI64::new(1_700_000_000_000)));
    let agent = Arc::new(Agent { hold: true, stalls: Some(clock.clone()), ..Agent::default() });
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
        clock,
        Arc::new(Config),
        false,
        None,
    )
    .await;
    let (id, _handle) = started_thread(&world, json!({ "provider": "outside", "model": "default" })).await;
    let turns = mixdog_core_session::session::agent_registry::SessionTurns::new(world.directory.clone(), Arc::new(NoRelease));
    let request = TurnRequest {
        kind: TurnKind::Spawn,
        session_id: id.as_str().to_owned(),
        prompt: "go".to_owned(),
        attachments: Vec::new(),
        context: None,
        cwd: String::new(),
        skill_selection: None,
        hooks: TurnHooks {
            submission_id: "sub-1".into(),
            notify: Arc::new(|_, _| true),
            on_tool_result: Arc::new(|_: &ToolResultMessage| {}),
            on_terminal_result: None,
            on_submitted: None,
            on_stage: None,
            parent_task_id: None,
        },
        slot: None,
        cancel: None,
    };
    let ended = mixdog_core_session::session::testing::awaiting(|| "the stalled turn's end".to_owned(), turns.run_turn(request)).await;
    let error = ended.err().expect("the stalled turn fails");
    assert!(mixdog_agent::agent_tool::watchdog::is_watchdog_abort(&error.message), "{}", error.message);
    assert_eq!(lock(&agent.turns).len(), 1, "the agent ran the turn");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_turn_shows_the_current_request_wait_on_the_live_spinner() {
    let since = Fixed.now_ms();
    let agent = Arc::new(Agent { hold: true, waiting_since: Some(since), ..Agent::default() });
    let (world, id, handle) = on_agents_route(&agent, &[], json!({ "provider": "outside", "model": "default" })).await;
    start_stoppable_turn(&id, &handle, "go", "waiting").await;
    let response = eventually_on_awaiting(
        || "the outside request phase on the live spinner".to_owned(),
        &[handle.stepped()],
        || {
            let frames = world.rig.feeds.frames(id.as_str());
            frames
                .iter()
                .filter(|(_, method, _)| method == "thread/runtime/updated")
                .find_map(|(_, _, params)| params["value"]["spinner"].get("response").cloned())
        },
    )
    .await;
    stop_turn(&handle, "waiting").await;
    until(&world, &handle, "outside turn stopped", || true).await;
    assert_eq!(response, json!({ "phase": "waiting", "since": since }));
}

/// A user's stop that keeps the prompt of an outside agent's turn that produced nothing closes it as the loop closes such
/// a turn: the prompt stays, followed by the interruption line.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_outside_agents_stopped_turn_that_keeps_its_prompt_is_followed_by_the_interruption_line() {
    let agent = Arc::new(Agent { hold: true, ..Agent::default() });
    let (world, id, handle) = on_agents_route(&agent, &[], json!({ "provider": "outside", "model": "default" })).await;
    let input = json!({ "prompt": "keep it", "options": { "clientSubmissionId": "sub-1" } });
    let started = handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-1", "input": input }), "op-1")).await.expect("turn/start");
    assert!(matches!(started, Reply::Value(_)), "turn/start answers a value");
    eventually_on_awaiting(
        || "the agent's turn".to_owned(),
        &[&world.rig.store.committed, handle.stepped(), &agent.handed],
        || (!lock(&agent.turns).is_empty()).then_some(()),
    )
    .await;

    let ctx = CallContext::connection(ConnectionId(1), mixdog_protocol::Origin::Local, mixdog_rt::CancellationToken::new());
    let stopped = handle
        .stop(mixdog_core_api::thread::Stop { turn: None, restore_prompt: Some(false), submission_id: Some("sub-1".to_owned()), ctx })
        .await
        .expect("stop");
    assert_eq!(stopped["restoreText"], json!(""), "the prompt is kept: {stopped}");
    until(&world, &handle, "the stopped turn's end", || true).await;

    let records = world.rig.store.records(&id);
    assert!(!records.iter().any(|(_, record)| matches!(record, Record::Rewind(_))), "the prompt stays: {records:?}");
    assert!(format!("{records:?}").contains("[Request interrupted]"), "the interruption line follows the prompt: {records:?}");
}

/// A stopped turn of an outside agent that added nothing after its prompt closes as a stopped turn of the loop that
/// produced nothing: the prompt's row leaves the conversation, a prompt no composer takes back (a kickoff) included.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_outside_agents_stopped_turn_that_produced_nothing_takes_its_prompt_out_of_the_conversation() {
    let agent = Arc::new(Agent { hold: true, ..Agent::default() });
    let (world, id, handle) = on_agents_route(&agent, &[], json!({ "provider": "outside", "model": "default" })).await;
    let input = json!({ "prompt": "greet the user", "options": { "clientSubmissionId": "sub-k", "kickoff": true } });
    let started = handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-1", "input": input }), "op-1")).await.expect("turn/start");
    assert!(matches!(started, Reply::Value(_)), "turn/start answers a value");
    eventually_on_awaiting(
        || "the agent's turn".to_owned(),
        &[&world.rig.store.committed, handle.stepped(), &agent.handed],
        || (!lock(&agent.turns).is_empty()).then_some(()),
    )
    .await;

    let ctx = CallContext::connection(ConnectionId(1), mixdog_protocol::Origin::Local, mixdog_rt::CancellationToken::new());
    let stopped = handle
        .stop(mixdog_core_api::thread::Stop { turn: None, restore_prompt: Some(true), submission_id: Some("sub-k".to_owned()), ctx })
        .await
        .expect("stop");
    assert_eq!(stopped["restoreText"], json!(""), "no composer takes a kickoff back: {stopped}");
    until(&world, &handle, "the stopped turn's end", || true).await;

    let records = world.rig.store.records(&id);
    assert!(records.iter().any(|(_, record)| matches!(record, Record::Rewind(_))), "the prompt's row is rewound: {records:?}");
}

/// A turn that begins on an outside agent's route and fails before it is handed over is a failed turn, and the agent is
/// told it was not run, so nothing the agent queued for it waits for another turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_that_fails_before_it_reaches_its_agent_tells_the_agent_it_was_not_run() {
    let agent = Arc::new(Agent::default());
    let (world, id, handle) = on_agents_route(&agent, &[], json!({ "provider": "outside", "model": "default", "cwd": "not/an/absolute/folder" })).await;

    start_turn(&id, &handle, "go").await;
    until(&world, &handle, "the agent told of the turn it never got", || !lock(&agent.unrun).is_empty()).await;

    let unrun = lock(&agent.unrun).clone();
    assert_eq!(unrun.len(), 1, "{unrun:?}");
    assert!(unrun[0].contains("working directory"), "{unrun:?}");
    assert!(lock(&agent.turns).is_empty(), "a turn whose start failed reaches no agent");
}

/// A turn start that moves the session off the agent's route (a pick held for the turn, a setting that moved) runs the
/// turn in the loop, on the route the header then names; the agent is told a turn of the loop began.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_start_that_moves_the_session_off_the_agents_route_runs_the_turn_in_the_loop() {
    let agent = Arc::new(Agent::default());
    let (world, id, handle) = on_agents_route(&agent, &["from the loop"], json!({ "provider": "outside", "model": "default" })).await;
    *lock(&world.live_settings) = json!({ "provider": "scripted", "model": "m" }).as_object().expect("a route").clone();

    start_turn(&id, &handle, "go").await;
    until(&world, &handle, "the loop's answer", || !lock(&world.ledger.0).is_empty()).await;

    assert_eq!(*lock(&agent.loop_turns), ["scripted"]);
    assert!(lock(&agent.turns).is_empty() && lock(&agent.unrun).is_empty(), "the moved turn is the loop's alone");
    assert_eq!(provider_of(&handle.live_header().header()), "scripted");
}

/// A session that leaves the agent for the loop has left once its header no longer names the agent's own session: the
/// loop's turn is asked on a header without it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_leaves_the_agent_only_once_its_header_no_longer_names_the_agents_session() {
    let agent = Arc::new(Agent::default());
    let header = json!({ "provider": "outside", "model": "default", AGENT_SESSION: { "agent": "outside", "sessionId": "s-1" } });
    let (world, id, handle) = on_agents_route(&agent, &["from the loop"], header).await;
    *lock(&world.live_settings) = json!({ "provider": "scripted", "model": "m" }).as_object().expect("a route").clone();
    start_turn(&id, &handle, "go").await;
    until(&world, &handle, "the loop's answer", || !lock(&world.ledger.0).is_empty()).await;
    assert_eq!(*lock(&agent.left), 1, "the turn began on a header that named the agent's session");
    assert!(!handle.live_header().header().contains_key(AGENT_SESSION), "the header no longer names the agent's session");
    assert!(lock(&agent.unrun).is_empty(), "the turn ran");
}
