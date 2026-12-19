//! Route fallbacks off an agent: quota stops, the work handed on, the guards that go with it.

use super::*;

/// A turn on an agent's route whose agent cannot run now (signed out, not installed) is not the agent's: the route hops
/// to its fallback before the turn's first request, as a route whose provider is not available does, with the agent's
/// own refusal as the reason the hop records, and the turn runs on the fallback in the loop.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_on_a_route_whose_agent_cannot_run_hops_to_the_routes_fallback() {
    let refusal = "Test Agent is signed out. Sign in to it in Settings.";
    let agent = Arc::new(Agent { refusal: Some(refusal.to_owned()), ..Agent::default() });
    OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent.clone()));
    let fallback = scripted(&["from the fallback"]);
    let providers = GatedProviders::new(vec![("scripted", fallback.clone() as Arc<dyn ProviderAdapter>)]);
    // The agent's route provider is no provider of Mixdog's: the providers map names the fallback's alone, as the
    // product's settings do.
    let config = json!({
        "default": "lead-route",
        "presets": [{ "id": "lead-route", "provider": "outside", "model": "default", "fallbacks": [{ "provider": "scripted", "model": "m" }] }],
        "providers": { "scripted": { "enabled": true } },
    });
    let world = turn_world_routed(
        fallback.clone(),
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
    let (id, handle) = started_thread(&world, json!({ "provider": "outside", "model": "default", "agent": "lead" })).await;

    start_turn(&id, &handle, "go").await;
    until(&world, &handle, "the fallback's answer", || !lock(&fallback.requests).is_empty()).await;

    let header = handle.live_header().header();
    assert_eq!((provider_of(&header), header["model"].as_str()), ("scripted", Some("m")));
    assert_eq!(header["routeFallbackFailures"][0]["error"], refusal, "the hop's reason is the agent's own");
    let switched = world
        .rig
        .feeds
        .frames(id.as_str())
        .iter()
        .filter(|(_, method, params)| method == "item/completed" && params["item"].to_string().contains("switched to"))
        .count();
    assert_eq!(switched, 1, "the switch is told");
    assert!(lock(&agent.turns).is_empty() && lock(&agent.unrun).is_empty(), "the turn was the loop's");
    assert_eq!(*lock(&agent.loop_turns), ["outside"], "the session left the agent once the hop was made");
}

/// An agent whose quota runs out in the middle of a turn, after it said a line and a call of the session's tools ran,
/// hands the same turn to the route's fallback, of a main session and of a sub-agent's alike: the fallback is sent the
/// turn as it stands, the call and its result with it, after a note of why the model changed; the switch is told, and
/// the call runs once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_out_of_quota_mid_turn_hands_the_turn_with_its_tool_results_to_the_fallback() {
    use mixdog_core_api::domain::provider::Role;

    for header in [
        json!({ "provider": "outside", "model": "default", "agent": "lead", "tools": [{ "name": "list" }] }),
        json!({ "provider": "outside", "model": "default", "agent": "worker", "owner": "agent", "routeFallbackSource": { "preset": "lead-route" }, "tools": [{ "name": "list" }] }),
    ] {
        let call = ToolCall { id: "c1".into(), name: "list".into(), arguments: json!({ "path": "." }), native_type: None };
        let agent = Arc::new(Agent { call: Some(call), quota_after_work: true, ..Agent::default() });
        OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent.clone()));
        let fallback = scripted(&["carried on"]);
        let providers = GatedProviders::new(vec![("scripted", fallback.clone() as Arc<dyn ProviderAdapter>)]);
        let config = json!({
            "default": "lead-route",
            "presets": [{ "id": "lead-route", "provider": "outside", "model": "default", "fallbacks": [{ "provider": "scripted", "model": "m" }] }],
            "providers": { "scripted": { "enabled": true } },
        });
        let world = turn_world_routed(
            fallback.clone(),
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
        let (id, handle) = started_thread(&world, header.clone()).await;

        start_turn(&id, &handle, "review the change").await;
        until(&world, &handle, "the fallback's answer", || !lock(&fallback.requests).is_empty()).await;

        let live = handle.live_header().header();
        assert_eq!((provider_of(&live), live["model"].as_str()), ("scripted", Some("m")), "{header}");
        assert_eq!(live["routeFallbackFailures"][0]["kind"], "quota_exhausted", "{header}");
        assert_eq!(live["routeFallbackFailures"][0]["resetAt"], json!(QUOTA_RESET_AT), "the stop is recorded with its reset: {header}");
        let sent = lock(&fallback.requests)[0].messages.clone();
        let called = sent.iter().position(|m| m.role == Role::Assistant && m.tool_calls.iter().any(|c| c.id == "c1"));
        let answered = sent.iter().position(|m| m.role == Role::Tool && m.tool_call_id.as_deref() == Some("c1"));
        assert!(matches!((called, answered), (Some(c), Some(a)) if c < a), "the call and its result reach the fallback: {sent:?}");
        let last = sent.last().expect("a request");
        assert!(
            last.role == Role::User && format!("{:?}", last.content).contains("do not run again a tool call that already has a result"),
            "the fallback is told why it goes on: {sent:?}"
        );
        assert_eq!(lock(&agent.results).len(), 1, "the call ran once");
        let switched = world
            .rig
            .feeds
            .frames(id.as_str())
            .iter()
            .filter(|(_, method, params)| method == "item/completed" && params["item"].to_string().contains("switched to"))
            .count();
        assert_eq!(switched, 1, "the switch is told: {header}");
    }
}

/// Whether `rows`, rows a compaction was handed, hold the call `id` as the assistant's and its result as a tool's.
fn holds_call_and_result(rows: &[Value], id: &str) -> bool {
    let names = |row: &Value| row.to_string().contains(&format!("\"{id}\""));
    rows.iter().any(|row| row["role"] == "assistant" && names(row)) && rows.iter().any(|row| row["role"] == "tool" && names(row))
}

/// An agent whose calls overlap stores the second call's result before the first's. When its quota then runs out, the
/// fallback is sent each call with the result it had right after it: both as they ran, neither made up nor dropped.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn overlapping_calls_reach_the_fallback_each_with_the_result_it_had() {
    use mixdog_core_api::domain::provider::Role;

    let agent = Arc::new(Agent { overlap_then_quota: true, ..Agent::default() });
    let fallback = scripted(&["carried on"]);
    let (world, id, handle) = outside_with_fallbacks(
        &agent,
        json!([{ "provider": "scripted", "model": "m" }]),
        vec![("scripted", fallback.clone() as Arc<dyn ProviderAdapter>)],
        json!({ "provider": "outside", "model": "default", "agent": "lead" }),
    )
    .await;

    start_turn(&id, &handle, "touch both files").await;
    until(&world, &handle, "the fallback's answer", || !lock(&fallback.requests).is_empty()).await;

    let sent = lock(&fallback.requests)[0].messages.clone();
    for call in ["a", "b"] {
        let called = sent.iter().position(|m| m.role == Role::Assistant && m.tool_calls.iter().any(|c| c.id == call)).expect("the call is sent");
        let block: Vec<_> = sent[called + 1..].iter().take_while(|m| m.role == Role::Tool).collect();
        let answered: Vec<_> = block.iter().filter(|m| m.tool_call_id.as_deref() == Some(call)).collect();
        assert_eq!(answered.len(), 1, "call {call} is answered right after it: {sent:?}");
        assert!(format!("{:?}", answered[0].content).contains(&format!("{call} ran")), "call {call} keeps its own result: {sent:?}");
        assert_eq!(sent.iter().filter(|m| m.role == Role::Tool && m.tool_call_id.as_deref() == Some(call)).count(), 1, "{sent:?}");
    }
}

/// An agent out of quota mid-turn whose route's fallback is another agent hands that agent the turn's work as work:
/// the call and its result reach the compaction that tells the next agent of the turn, not the words of its input, and
/// the call runs once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_out_of_quota_mid_turn_hands_its_work_to_an_agent_fallback_as_work() {
    let call = ToolCall { id: "c1".into(), name: "list".into(), arguments: json!({ "path": "." }), native_type: None };
    let agent = Arc::new(Agent { call: Some(call), quota_after_work: true, hands_over: true, ..Agent::default() });
    let (world, id, handle) = outside_with_fallbacks(
        &agent,
        json!([{ "provider": AGENT_ROUTE, "model": "gem" }]),
        Vec::new(),
        json!({ "provider": "outside", "model": "default", "agent": "lead", "tools": [{ "name": "list" }] }),
    )
    .await;
    *lock(&world.rig.compaction.heir_rows) = Some(vec![json!({ "role": "user", "content": "the files were listed" })]);

    start_turn(&id, &handle, "review the change").await;
    until(&world, &handle, "the fallback agent's turn", || lock(&agent.turns).len() == 2).await;

    let seen = lock(&world.rig.compaction.heir_seen).clone();
    assert!(seen.iter().any(|rows| holds_call_and_result(rows, "c1")), "the call and its result are taken over: {seen:?}");
    let (header, input) = lock(&agent.turns)[1].clone();
    assert_eq!(provider_of(&header), AGENT_ROUTE);
    assert!(!input.to_string().contains("\"c1\"") && !prompt_text(&input).contains("Working on it."), "the work is not the input's words: {input}");
    assert_eq!(lock(&agent.results).len(), 1, "the call ran once");
}

/// An agent out of quota mid-turn whose fallback is a provider that is out too, and then another agent: the work the
/// first agent did reaches the last as work, through the loop that never sent anything.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chained_fallback_after_an_agents_spent_quota_carries_its_work_as_work() {
    let call = ToolCall { id: "c1".into(), name: "list".into(), arguments: json!({ "path": "." }), native_type: None };
    let agent = Arc::new(Agent { call: Some(call), quota_after_work: true, hands_over: true, ..Agent::default() });
    let secondary = OutFrom::named("secondary", Vec::new(), 0);
    let (world, id, handle) = outside_with_fallbacks(
        &agent,
        json!([{ "provider": "secondary", "model": "m2" }, { "provider": AGENT_ROUTE, "model": "gem" }]),
        vec![("secondary", secondary as Arc<dyn ProviderAdapter>)],
        json!({ "provider": "outside", "model": "default", "agent": "lead", "tools": [{ "name": "list" }] }),
    )
    .await;
    *lock(&world.rig.compaction.heir_rows) = Some(vec![json!({ "role": "user", "content": "the files were listed" })]);

    start_turn(&id, &handle, "review the change").await;
    until(&world, &handle, "the last agent's turn", || lock(&agent.turns).len() == 2).await;

    let seen = lock(&world.rig.compaction.heir_seen).clone();
    assert!(seen.iter().any(|rows| holds_call_and_result(rows, "c1")), "the call and its result are taken over: {seen:?}");
    let (header, input) = lock(&agent.turns)[1].clone();
    assert_eq!(provider_of(&header), AGENT_ROUTE);
    assert!(!input.to_string().contains("\"c1\"") && !prompt_text(&input).contains("Working on it."), "the work is not the input's words: {input}");
    assert_eq!(lock(&agent.results).len(), 1, "the call ran once");
}

/// A sub-agent out of quota mid-turn with no fallback ends its turn as that quota stop: the failure the user and the
/// parent read is the agent's notice with its reset, never a refusal.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_out_of_quota_mid_turn_with_no_fallback_fails_as_the_quota_stop_with_its_reset() {
    let call = ToolCall { id: "c1".into(), name: "list".into(), arguments: json!({ "path": "." }), native_type: None };
    let agent = Arc::new(Agent { call: Some(call), quota_after_work: true, ..Agent::default() });
    let header = json!({ "provider": "outside", "model": "default", "agent": "worker", "owner": "agent", "routeFallbackSource": { "preset": "lead-route" }, "tools": [{ "name": "list" }] });
    let (world, id, handle) = outside_with_fallbacks(&agent, json!([]), Vec::new(), header).await;

    start_turn(&id, &handle, "review the change").await;
    until(&world, &handle, "the failed turn", || {
        world.rig.feeds.frames(id.as_str()).iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "failed")
    })
    .await;

    let frames = world.rig.feeds.frames(id.as_str());
    let (_, _, completed) = frames.iter().find(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "failed").expect("the failed turn");
    let error = completed["turn"]["error"].to_string();
    assert!(error.contains("Your limit will reset in 2 days, 19 hours."), "the quota stop with its reset: {error}");
    assert!(!error.to_lowercase().contains("safety"), "{error}");
    assert_eq!(lock(&agent.results).len(), 1, "the call ran once");
}

/// The bodies of the rows `id`'s model context holds, and of the rows its transcript shows.
fn context_and_transcript(world: &World, id: &ThreadId) -> (Vec<Value>, Vec<Value>) {
    let context = world.rig.store.model_context(id).into_iter().map(|(_, row)| row).collect();
    let shown = world
        .rig
        .store
        .records(id)
        .into_iter()
        .filter_map(|(_, record)| match record {
            Record::Item(item) => match item.body {
                Slot::Inline(body) => Some(body),
                _ => None,
            },
            _ => None,
        })
        .collect();
    (context, shown)
}

/// A session tool that fails every call the same way, and how many times it ran.
struct AlwaysFails(ToolSpec, Arc<std::sync::atomic::AtomicUsize>);

#[async_trait]
impl Tool for AlwaysFails {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    async fn call(&self, _: &ToolContext, _: JsonValue) -> ToolOutcome {
        self.1.fetch_add(1, Ordering::SeqCst);
        Ok(ToolOutput { parts: vec![ToolPart::Text("Error: the file is missing".into())], ..ToolOutput::default() })
    }
}

/// The tool `probe`, which always fails, and the count of its runs.
fn always_failing_probe() -> (Arc<dyn Tool>, Arc<std::sync::atomic::AtomicUsize>) {
    let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let spec = ToolSpec {
        name: "probe".into(),
        title: None,
        trigger: None,
        public: true,
        aliases: Vec::new(),
        description: "probe".into(),
        input_schema: json!({ "type": "object" }),
        annotations: ToolAnnotations { read_only_hint: Some(true), idempotent_hint: Some(true), ..ToolAnnotations::default() },
        parallel_safe: true,
        exclusive_with: Vec::new(),
    };
    (Arc::new(AlwaysFails(spec, runs.clone())), runs)
}

fn probe_call(id: &str) -> ToolCall {
    ToolCall { id: id.into(), name: "probe".into(), arguments: json!({ "path": "missing" }), native_type: None }
}

fn probe_session() -> Value {
    json!({ "provider": "outside", "model": "default", "agent": "lead", "tools": [{ "name": "list" }, { "name": "probe" }] })
}

/// A provider whose first answer streams and then waits for `held` before it ends, so a stop lands while it answers.
fn held_answer(held: &Arc<tokio::sync::Notify>) -> Arc<HeldScripted> {
    Arc::new(HeldScripted(Arc::into_inner(scripted(&["looking"])).expect("one owner"), held.clone(), 0))
}

/// An agent out of quota after a call of the session's tools hands the turn, the call and its result with it, to its
/// fallback model, which the user stops while it answers: before the run's first rewrite of the context, and after one
/// (the fallback is out too and the loop moves to the next model). The context the stop leaves holds the agent's call
/// and result, as the transcript shows them, for the turn that goes on from it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fallback_model_stopped_after_an_agents_quota_stop_keeps_the_agents_work_in_the_model_context() {
    for rewrites in [false, true] {
        let call = ToolCall { id: "c1".into(), name: "list".into(), arguments: json!({ "path": "." }), native_type: None };
        let agent = Arc::new(Agent { call: Some(call), quota_after_work: true, ..Agent::default() });
        let held = Arc::new(tokio::sync::Notify::new());
        let fallback = held_answer(&held);
        let mut chain = vec![json!({ "provider": "scripted", "model": "m" })];
        let mut providers: Vec<(&'static str, Arc<dyn ProviderAdapter>)> = vec![("scripted", fallback.clone() as Arc<dyn ProviderAdapter>)];
        if rewrites {
            chain.insert(0, json!({ "provider": "secondary", "model": "m2" }));
            providers.insert(0, ("secondary", OutFrom::named("secondary", Vec::new(), 0) as Arc<dyn ProviderAdapter>));
        }
        let (world, id, handle) = outside_with_fallbacks(
            &agent,
            Value::Array(chain),
            providers,
            json!({ "provider": "outside", "model": "default", "agent": "lead", "tools": [{ "name": "list" }] }),
        )
        .await;
        let rewound = || world.rig.store.records(&id).iter().filter(|(_, record)| matches!(record, Record::Compacted(c) if c.silent == Some(true))).count();

        start_stoppable_turn(&id, &handle, "review the change", "sub-quota").await;
        eventually_on_awaiting(
            || format!("the fallback's answer (rewrites: {rewrites})"),
            &[&world.rig.store.committed, handle.stepped()],
            || (!lock(&fallback.0.requests).is_empty() && (rewound() > 0) == rewrites).then_some(()),
        )
        .await;
        stop_turn(&handle, "sub-quota").await;
        until(&world, &handle, "the stopped turn's end", || true).await;

        let (context, shown) = context_and_transcript(&world, &id);
        assert!(holds_call_and_result(&shown, "c1"), "the transcript shows the agent's call and result (rewrites: {rewrites}): {shown:?}");
        assert!(holds_call_and_result(&context, "c1"), "the model context keeps the agent's call and result (rewrites: {rewrites}): {context:?}");
    }
}

/// An agent out of quota after a call of the session's tools hands the turn to an agent fallback, which the user stops:
/// the context the stop leaves holds the first agent's call and result, as the transcript shows them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fallback_agent_stopped_after_an_agents_quota_stop_keeps_the_agents_work_in_the_model_context() {
    let call = ToolCall { id: "c1".into(), name: "list".into(), arguments: json!({ "path": "." }), native_type: None };
    let agent = Arc::new(Agent { call: Some(call), quota_after_work: true, holds_fallback: true, ..Agent::default() });
    let (world, id, handle) = outside_with_fallbacks(
        &agent,
        json!([{ "provider": AGENT_ROUTE, "model": "gem" }]),
        Vec::new(),
        json!({ "provider": "outside", "model": "default", "agent": "lead", "tools": [{ "name": "list" }] }),
    )
    .await;

    start_stoppable_turn(&id, &handle, "review the change", "sub-quota").await;
    eventually_on_awaiting(
        || "the fallback agent's turn".to_owned(),
        &[&world.rig.store.committed, handle.stepped(), &agent.handed],
        || (lock(&agent.turns).len() == 2).then_some(()),
    )
    .await;
    stop_turn(&handle, "sub-quota").await;
    until(&world, &handle, "the stopped turn's end", || true).await;

    let (context, shown) = context_and_transcript(&world, &id);
    assert!(holds_call_and_result(&shown, "c1"), "the transcript shows the agent's call and result: {shown:?}");
    assert!(holds_call_and_result(&context, "c1"), "the model context keeps the agent's call and result: {context:?}");
}

/// The same call failed three times on an agent before its quota ran out: the fallback model that makes it a fourth time
/// is answered by the repeat-failure guard, as the agent would have been, and the call does not run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_that_failed_three_times_on_an_agent_is_guarded_on_its_fallback_model() {
    use mixdog_core_api::domain::provider::Role;

    let (probe, runs) = always_failing_probe();
    let agent = Arc::new(Agent { call: Some(probe_call("p1")), quota_after_work: true, calls_before_quota: 3, ..Agent::default() });
    let fallback = scripted_rounds(vec![vec![StreamEvent::ToolCallDone(probe_call("p4")), tool_use()], answer_events("done")]);
    let (world, id, handle) = outside_with_fallbacks_over(
        &agent,
        json!([{ "provider": "scripted", "model": "m" }]),
        vec![("scripted", fallback.clone() as Arc<dyn ProviderAdapter>)],
        probe_session(),
        Some(vec![named("list"), probe]),
    )
    .await;

    start_turn(&id, &handle, "check the file").await;
    until(&world, &handle, "the fallback's answer", || lock(&fallback.requests).len() == 2).await;

    assert_eq!(runs.load(Ordering::SeqCst), 3, "the fourth identical call does not run");
    let sent = lock(&fallback.requests)[1].messages.clone();
    let answered = sent.iter().find(|m| m.role == Role::Tool && m.tool_call_id.as_deref() == Some("p4")).expect("the fourth call is answered");
    assert!(format!("{:?}", answered.content).contains("[repeat-failure-guard]"), "{answered:?}");
}

/// The same call failed three times on an agent before its quota ran out: the agent fallback that makes it a fourth time
/// is answered by the repeat-failure guard, and the call does not run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_that_failed_three_times_on_an_agent_is_guarded_on_its_fallback_agent() {
    let (probe, runs) = always_failing_probe();
    let agent = Arc::new(Agent { call: Some(probe_call("p1")), quota_after_work: true, calls_before_quota: 3, call_again: true, ..Agent::default() });
    let (world, id, handle) = outside_with_fallbacks_over(
        &agent,
        json!([{ "provider": AGENT_ROUTE, "model": "gem" }]),
        Vec::new(),
        probe_session(),
        Some(vec![named("list"), probe]),
    )
    .await;

    start_turn(&id, &handle, "check the file").await;
    until(&world, &handle, "the fallback agent's turn", || lock(&agent.turns).len() == 2).await;

    assert_eq!(runs.load(Ordering::SeqCst), 3, "the fourth identical call does not run");
    let results = lock(&agent.results).clone();
    assert_eq!(results.len(), 4, "{results:?}");
    assert!(results[3].0.contains("[repeat-failure-guard]"), "{results:?}");
}

/// The repeat-failure guards an agent left as its quota ran out are on the session's record before its fallback model
/// answers: a process that dies then reopens the session with them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_repeat_failure_guards_of_an_agents_quota_stop_outlive_a_process_death_before_the_fallback_ends() {
    let (probe, _runs) = always_failing_probe();
    let agent = Arc::new(Agent { call: Some(probe_call("p1")), quota_after_work: true, calls_before_quota: 3, ..Agent::default() });
    let held = Arc::new(tokio::sync::Notify::new());
    let fallback = held_answer(&held);
    let (world, id, handle) = outside_with_fallbacks_over(
        &agent,
        json!([{ "provider": "scripted", "model": "m" }]),
        vec![("scripted", fallback.clone() as Arc<dyn ProviderAdapter>)],
        probe_session(),
        Some(vec![named("list"), probe]),
    )
    .await;

    start_turn(&id, &handle, "check the file").await;
    eventually_on_awaiting(
        || "the fallback's answer".to_owned(),
        &[&world.rig.store.committed, handle.stepped()],
        || (!lock(&fallback.0.requests).is_empty()).then_some(()),
    )
    .await;
    // The process dies here: the next one opens what is on disk.
    let on_disk = world.rig.store.records(&id);
    held.notify_one();
    world.directory.shutdown().await;

    let reopened = turn_world_full(scripted(&[]), Arc::new(NoMcp), Vec::new(), false, None, None, Arc::new(MockFileService::default()), false).await;
    for (_, record) in &on_disk {
        reopened.rig.store.append_record(&id, record.clone());
    }
    let handle = reopened.directory.open_handle(&id, &CallContext::internal("test")).await.expect("open_handle");
    eventually_on_awaiting(|| "crash recovery".to_owned(), &[handle.stepped()], || handle.recovered().then_some(())).await;
    let header = handle.header_snapshot();
    assert_eq!(header.get("_repeatFailGuard").and_then(|guard| guard.get("count")), Some(&json!(3)), "{:?}", header.get("_repeatFailGuard"));
    reopened.directory.shutdown().await;
}
