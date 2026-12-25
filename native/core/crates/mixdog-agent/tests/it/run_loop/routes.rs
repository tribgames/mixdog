//! One-shot calls, slots and route hops.

use super::*;

/// A loading tool (named `name`) that answers `text`, as `Skill` answers with a native tool-search payload.
struct Loader(ToolSpec, String);

#[async_trait]
impl Tool for Loader {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    async fn call(&self, _ctx: &ToolContext, _args: JsonValue) -> ToolOutcome {
        Ok(ToolOutput { parts: vec![ToolPart::Text(self.1.clone())], ..ToolOutput::default() })
    }
}

/// Records what the loop sends through the slot: whether each yielded request succeeded.
#[derive(Default)]
struct Slot(Mutex<Vec<bool>>);

#[async_trait]
impl Yielder for Slot {
    async fn run_yielded(&self, task: futures::future::BoxFuture<'_, bool>, _: Option<&mixdog_agent::cancel::Cancel>) -> Result<(), String> {
        let ok = task.await;
        self.0.lock().unwrap().push(ok);
        Ok(())
    }
}

/// A route fallback that reconsiders once, on its second ask: the request after a tool round.
struct ReturnRoute {
    asked: Mutex<u32>,
    switch: Mutex<Option<RouteSwitch>>,
}

#[async_trait]
impl RouteFallback for ReturnRoute {
    async fn advance(&self, error: ProviderError, _: Option<&mixdog_core_api::domain::provider::Usage>) -> RouteDecision {
        RouteDecision::Surface(Box::new(mixdog_agent::env::ChainSurface { error, attempts: Vec::new(), stopped_before: None, skipped_fallbacks: Vec::new() }))
    }
    async fn reconsider(&self, _: Option<&mixdog_core_api::domain::provider::Usage>) -> Result<Option<RouteSwitch>, String> {
        let mut asked = self.asked.lock().unwrap();
        *asked += 1;
        Ok(if *asked == 2 { self.switch.lock().unwrap().take() } else { None })
    }
    fn usage_segments(&self, _: &mixdog_core_api::domain::provider::Usage, _: (&str, &str)) -> Vec<UsageSegment> {
        Vec::new()
    }
}

/// Judges every step at its route's `xhigh`.
struct LadderJudge;

#[async_trait]
impl mixdog_agent::step_effort::StepEffortJudge for LadderJudge {
    async fn judge(&self, _input: mixdog_agent::step_effort::StepInput) -> Option<mixdog_agent::step_effort::StepResult> {
        Some(mixdog_agent::step_effort::StepResult { level: Some("xhigh".into()), effort: Some("high".into()) })
    }
}

/// A capture that records the model of each send and the route changes it was told of.
struct RouteTap(Arc<SideLog>);

impl mixdog_agent::env::SendTap for RouteTap {
    fn begin(&self, request: &ModelRequest) -> Box<dyn mixdog_agent::env::SendTicket> {
        self.0.0.lock().unwrap().push(format!("begin:{}", request.model));
        Box::new(SideTicket(self.0.clone()))
    }
    fn route_changed(&self, provider_name: &str, _: &Arc<dyn ProviderAdapter>) {
        self.0.0.lock().unwrap().push(format!("route:{provider_name}"));
    }
}

/// A compactor that remembers the route it was moved to.
struct Seating {
    inner: Arc<Compactor100>,
    seated: Arc<Mutex<Vec<(String, Option<u64>)>>>,
}

#[async_trait]
impl Compactor for Seating {
    fn estimate_tokens(&self, messages: &[AgentMessage]) -> u64 {
        self.inner.estimate_tokens(messages)
    }
    async fn reduces(&self, request: &CompactRequest<'_>) -> bool {
        self.inner.reduces(request).await
    }
    async fn compact(&self, request: CompactRequest<'_>) -> Result<CompactOutput, CompactError> {
        self.inner.compact(request).await
    }
    fn resized(&self, seated: &mixdog_agent::env::SeatedRoute) -> Option<Arc<dyn Compactor>> {
        self.seated.lock().unwrap().push((seated.header["provider"].as_str().unwrap().to_owned(), seated.settings.context_window));
        Some(Arc::new(Seating { inner: self.inner.clone(), seated: self.seated.clone() }))
    }
}

#[tokio::test]
async fn a_one_shot_call_retries_through_the_decider_keeps_its_cap_and_sends_rows_unwrapped() {
    use mixdog_agent::one_shot::CallShape;
    use mixdog_agent::one_shot::OneShot;
    use mixdog_agent::one_shot::OneShotCall;
    let mut transient = ProviderError::new(ErrorKind::Transient, DeliveryState::NotSent);
    transient.message = "blip".into();
    let h = Harness::new(vec![Attempt::Reject(transient), turn(vec![text("SUMMARY"), done(StopReason::EndTurn)])]);
    let one = OneShot::new(&h.run_env(), h.tool_env(), h.provider.clone(), h.cancel.clone());
    let call = OneShotCall { model: "m".into(), max_output_tokens: Some(4096), max_output_tokens_at_most: None, fast: true, shape: CallShape::compaction() };
    // a prompt that the loop would wrap as a synthetic row goes out as written
    let prompt = "[mixdog-runtime] not a real runtime row";
    let out = one.call_prompt(&call, "sys", prompt).await.expect("one shot");
    assert_eq!(out.text, "SUMMARY");
    assert!(!out.tool_call);
    let requests = h.provider.requests();
    assert_eq!(requests.len(), 2, "one retry through the decider");
    for r in &requests {
        assert_eq!(wire_dump(r), vec!["System:sys".to_owned(), format!("User:{prompt}")]);
        assert!(r.tools.is_empty());
        assert_eq!(r.options.max_output_tokens_override, Some(4096), "the cap survives the retry");
        assert_eq!(r.options.effort.as_deref(), Some("low"));
        assert_eq!(r.options.request_kind.as_deref(), Some("compaction"));
        assert!(r.options.fast);
    }
    assert_eq!(h.waiter.0.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_cancelled_one_shot_call_is_an_aborted_summary_failure() {
    use mixdog_agent::compact::summary_run::SummaryCall;
    use mixdog_agent::compact::summary_run::SummaryFailure;
    use mixdog_agent::compact::summary_run::SummarySender;
    use mixdog_agent::one_shot::CallShape;
    use mixdog_agent::one_shot::OneShot;
    let h = Harness::new(vec![turn(vec![text("par"), Step::Hang])]);
    let one = OneShot::new(&h.run_env(), h.tool_env(), h.provider.clone(), h.cancel.clone());
    let call = SummaryCall { model: "m".into(), max_output_tokens: Some(4096), max_output_tokens_at_most: None, fast: false, shape: CallShape::compaction() };
    let task = tokio::spawn(async move { one.send("sys", "prompt", &call).await });
    while h.provider.requests().is_empty() {
        tokio::task::yield_now().await;
    }
    h.cancel.cancel();
    assert!(matches!(task.await.unwrap(), Err(SummaryFailure::Aborted)));
}

/// A summary call runs on a task of its own, never polled inside the run that asked for it: stacked on a lead's compaction, its
/// second send path overflowed a dev build's 2 MiB worker stack. A caller that stops waiting ends it, leaving nothing running.
#[tokio::test]
async fn a_summary_call_runs_on_a_task_of_its_own_and_ends_with_its_caller() {
    use mixdog_agent::compact::summary_run::SummaryCall;
    use mixdog_agent::compact::summary_run::SummarySender;
    use mixdog_agent::one_shot::CallShape;
    use mixdog_agent::one_shot::OneShot;
    /// The task each retry wait of the call runs on.
    #[derive(Default)]
    struct TaskOfWait(Mutex<Vec<Option<tokio::task::Id>>>);
    #[async_trait]
    impl RetryWait for TaskOfWait {
        async fn wait(&self, _delay: Duration) {
            self.0.lock().unwrap().push(tokio::task::try_id());
        }
    }
    let mut transient = ProviderError::new(ErrorKind::Transient, DeliveryState::NotSent);
    transient.message = "blip".into();
    let h = Harness::new(vec![Attempt::Reject(transient), turn(vec![text("par"), Step::Hang])]);
    let waits = Arc::new(TaskOfWait::default());
    let mut env = h.run_env();
    env.waiter = waits.clone();
    let tool_env = h.tool_env();
    let before = Arc::strong_count(&h.provider);
    let one = OneShot::new(&env, tool_env, h.provider.clone(), h.cancel.clone());
    let call = SummaryCall { model: "m".into(), max_output_tokens: None, max_output_tokens_at_most: None, fast: false, shape: CallShape::compaction() };
    let caller = tokio::spawn(async move { one.send("sys", "prompt", &call).await });
    let caller_task = caller.id();
    let reached = tokio::time::timeout(Duration::from_secs(5), async {
        while h.provider.requests().len() < 2 && !caller.is_finished() {
            tokio::task::yield_now().await;
        }
    });
    assert!(reached.await.is_ok(), "no second request within 5 s");
    if caller.is_finished() {
        match caller.await {
            Err(error) if error.is_panic() => std::panic::resume_unwind(error.into_panic()),
            ended => panic!("the call ended before its second request: {:?}", ended.map(|sent| sent.map(|response| response.text))),
        }
    }
    let waited_on = waits.0.lock().unwrap().clone();
    assert_eq!(waited_on.len(), 1, "one retry wait");
    assert!(waited_on[0].is_some_and(|task| task != caller_task), "the call ran on its caller's task {caller_task}: {waited_on:?}");
    caller.abort();
    assert!(caller.await.is_err_and(|error| error.is_cancelled()));
    let ended = tokio::time::timeout(Duration::from_secs(5), async {
        while Arc::strong_count(&h.provider) > before {
            tokio::task::yield_now().await;
        }
    });
    assert!(ended.await.is_ok(), "the call still holds its provider after its caller was dropped");
}

/// The isolated compaction summary sends kind `compaction`, effort `low`, disables all prompt-cache
/// layers while keeping other model parameters, and retries an overload like any transient failure.
#[tokio::test]
async fn a_compaction_call_keeps_its_kind_effort_disables_cache_and_retries_an_overload() {
    use mixdog_agent::one_shot::{CallShape, OneShot};
    let mut parameters = serde_json::Map::new();
    parameters.insert("temperature".into(), json!(0.2));
    parameters.insert("cacheStrategy".into(), json!({ "messages": "1h" }));
    let options = mixdog_core_api::domain::provider::RequestOptions { model_parameters: Some(JsonValue::Object(parameters)), ..Default::default() };
    let h = Harness::new(vec![overloaded(), turn(vec![text("SUMMARY"), done(StopReason::EndTurn)])]);
    let one = OneShot::new(&h.run_env(), h.tool_env(), h.provider.clone(), h.cancel.clone()).with_options(options);
    let mut call = shaped("m", CallShape::compaction());
    call.max_output_tokens = None;
    call.max_output_tokens_at_most = Some(45_000);
    let out = one.call_prompt(&call, "sys", "p").await.expect("retried");
    assert_eq!(out.text, "SUMMARY");
    let requests = h.provider.requests();
    assert_eq!(requests.len(), 2, "the 529 is retried");
    for r in &requests {
        assert_eq!(r.options.request_kind.as_deref(), Some("compaction"));
        assert_eq!(r.options.effort.as_deref(), Some("low"));
        assert_eq!(r.options.max_output_tokens_override, None);
        assert_eq!(r.options.max_output_tokens_at_most, Some(45_000));
        assert_eq!(
            r.options.model_parameters,
            Some(json!({
                "temperature": 0.2,
                "cacheStrategy": { "tools": "none", "system": "none", "tier3": "none", "messages": "none" },
            })),
            "isolated compaction requests write no prompt cache"
        );
    }
}

/// The room supervisor's step: the route's own effort (`low` when it names none), no request kind,
/// no prompt cache, and an overload surfaces at once with no wait.
#[tokio::test]
async fn a_room_supervisor_call_sends_the_routes_effort_without_kind_or_cache_and_surfaces_an_overload() {
    use mixdog_agent::one_shot::{CallShape, OneShot};
    let mut parameters = serde_json::Map::new();
    parameters.insert("temperature".into(), json!(0.2));
    parameters.insert("cacheStrategy".into(), json!({ "messages": "1h" }));
    for (route_effort, want) in [(Some(" high "), "high"), (Some("  "), "low"), (None, "low")] {
        let h = Harness::new(vec![turn(vec![text("{}"), done(StopReason::EndTurn)])]);
        let options = mixdog_core_api::domain::provider::RequestOptions { model_parameters: Some(JsonValue::Object(parameters.clone())), ..Default::default() };
        let one = OneShot::new(&h.run_env(), h.tool_env(), h.provider.clone(), h.cancel.clone()).with_options(options);
        one.call_prompt(&shaped("m", CallShape::room_supervisor(route_effort)), "sys", "p").await.expect("answered");
        let sent = h.provider.requests();
        assert_eq!(sent[0].options.effort.as_deref(), Some(want));
        assert_eq!(sent[0].options.request_kind, None);
        assert_eq!(
            sent[0].options.model_parameters,
            Some(json!({
                "temperature": 0.2,
                "cacheStrategy": { "tools": "none", "system": "none", "tier3": "none", "messages": "none" },
            }))
        );
    }
    let h = Harness::new(vec![overloaded(), turn(vec![text("never"), done(StopReason::EndTurn)])]);
    let one = OneShot::new(&h.run_env(), h.tool_env(), h.provider.clone(), h.cancel.clone());
    let failure = one.call_prompt(&shaped("m", CallShape::room_supervisor(None)), "sys", "p").await.expect_err("surfaced");
    assert!(matches!(failure, AgentError::Provider(ref e) if e.status == Some(529)), "{failure:?}");
    assert_eq!(h.provider.requests().len(), 1, "no retry of a 529");
    assert!(h.waiter.0.lock().unwrap().is_empty(), "and no wait");
}

// ---- the model fallback decision ---------------------------------------------------------------

/// A hop leaves the left model's continuation state and its spent one-shot recoveries behind (`route-fallback.mjs`).
#[tokio::test]
async fn a_switch_drops_the_left_providers_state_and_renews_its_one_shot_recoveries() {
    let mut state = mixdog_core_api::domain::provider::ProviderState::default();
    state.rest.insert("slot".into(), json!({ "id": "resp_1" }));
    let next = Scripted::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let route = PlayRoute::new(
        RouteDecision::Switch(RouteSwitch {
            provider: next.clone(),
            model: "m2".into(),
            notice: "m1 refused — switched to m2.".into(),
            notice_payload: None,
            request: Default::default(),
            effort: None,
            text_only: None,
        }),
        Vec::new(),
    );
    let mut h = Harness::new(vec![turn(vec![
        Step::Event(StreamEvent::ProviderState(state)),
        Step::Fail(ProviderError::new(ErrorKind::Auth, DeliveryState::Accepted)),
    ])]);
    h.route = Some(route);
    finish(h.run(config(), vec![], vec![AgentMessage::user("go")])).await;
    let sent = next.requests();
    assert_eq!(sent.len(), 1);
    assert!(sent[0].options.provider_state.is_none(), "the left provider's continuation state is not carried to the next");
}

#[tokio::test]
async fn a_surface_decision_ends_the_ask_with_the_error_it_carries() {
    let mut error = ProviderError::new(ErrorKind::Auth, DeliveryState::Accepted);
    error.message = "first failed\nEvery model in the fallback chain failed — a/m1: first failed; b/m2: second failed".into();
    let route = PlayRoute::new(
        RouteDecision::Surface(Box::new(ChainSurface {
            error,
            attempts: vec![json!({ "provider": "a" })],
            stopped_before: None,
            skipped_fallbacks: Vec::new(),
        })),
        Vec::new(),
    );
    let mut h = Harness::new(vec![refused()]);
    h.route = Some(route);
    let failure = h.run(config(), vec![], vec![AgentMessage::user("go")]).run().await.expect_err("the chain ran out");
    let AgentError::Provider(surfaced) = &failure.error else { panic!("{:?}", failure.error) };
    assert_eq!(surfaced.kind, ErrorKind::Auth);
    assert_eq!(failure.error.to_string(), "first failed\nEvery model in the fallback chain failed — a/m1: first failed; b/m2: second failed");
}

#[tokio::test]
async fn a_failed_hop_replaces_the_providers_error_with_its_own_text() {
    let route = PlayRoute::new(RouteDecision::Fail("Provider \"gone\" not available".into()), Vec::new());
    let mut h = Harness::new(vec![refused()]);
    h.route = Some(route);
    let failure = h.run(config(), vec![], vec![AgentMessage::user("go")]).run().await.expect_err("the hop failed");
    assert!(matches!(&failure.error, AgentError::RouteFailed(text) if text == "Provider \"gone\" not available"));
    assert_eq!(failure.error.to_string(), "Provider \"gone\" not available");
}

/// A hop onto a route an agent outside the loop serves ends the run with that route, as the hop wrote it, once the switch
/// is told: nothing more is sent on the route left.
#[tokio::test]
async fn a_hop_onto_an_outside_agents_route_ends_the_run_with_that_route() {
    let header = json!({ "provider": "acp-agent", "model": "gem" }).as_object().unwrap().clone();
    let notice = "m1 usage limit reached — switched to gem.".to_owned();
    let route =
        PlayRoute::new(RouteDecision::Outside(Box::new(RouteOutside { header: header.clone(), notice: notice.clone(), notice_payload: None })), Vec::new());
    let mut h = Harness::new(vec![refused()]);
    h.route = Some(route.clone());
    let failure = h.run(config(), vec![], vec![AgentMessage::user("go")]).run().await.expect_err("the run leaves the loop");
    let AgentError::Outside(outside) = &failure.error else { panic!("{:?}", failure.error) };
    assert_eq!((&outside.header, &outside.notice), (&header, &notice));
    assert_eq!(route.asked.lock().unwrap().len(), 1);
    let told = h.observer.events().iter().filter(|e| matches!(e, RunEvent::Stage(Stage::Notice { message, tone: Tone::Info }) if *message == notice)).count();
    assert_eq!(told, 1, "the switch is told once");
}

// ---- the agent lane's slot ---------------------------------------------------------------------

#[tokio::test]
async fn each_provider_request_runs_with_the_slot_handed_back() {
    let slot = Arc::new(Slot::default());
    let h = Harness::new(vec![turn(vec![call("c1", "echo", json!({})), done(StopReason::ToolUse)]), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let mut cfg = config();
    cfg.slot = Some(slot.clone());
    finish(h.run(cfg, vec![Echo::tool()], vec![AgentMessage::user("go")])).await;
    assert_eq!(*slot.0.lock().unwrap(), [true, true], "one yield per request, tool work outside it");
}

#[tokio::test]
async fn a_refused_request_is_reported_to_the_slot_as_failed() {
    let slot = Arc::new(Slot::default());
    let h = Harness::new(vec![refused()]);
    let mut cfg = config();
    cfg.slot = Some(slot.clone());
    let failure = h.run(cfg, vec![], vec![AgentMessage::user("go")]).run().await.expect_err("auth surfaces");
    assert!(matches!(failure.error, AgentError::Provider(_)));
    assert_eq!(*slot.0.lock().unwrap(), [false]);
}

#[tokio::test]
async fn a_cancelled_reacquisition_ends_the_ask_with_the_cancels_text() {
    let h = Harness::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let mut cfg = config();
    let waiting = Arc::new(tokio::sync::Notify::new());
    cfg.slot = Some(Arc::new(Cancelled(waiting.clone())));
    let cancel = h.cancel.clone();
    let task = tokio::spawn(h.run(cfg, vec![], vec![AgentMessage::user("go")]).run());
    // The request is done and the loop is waiting to take its slot back: only now does the turn end.
    waiting.notified().await;
    cancel.cancel();
    let failure = task.await.unwrap().expect_err("the slot was not taken back");
    assert!(matches!(&failure.error, AgentError::Admission(text) if text == mixdog_agent::cancel::ABORTED), "{:?}", failure.error);
}

/// The text of a turn cancelled while it waits to take its slot back is the reason its source
/// aborted the session's controller with (Node's provider-request signal), not a bare abort.
#[tokio::test]
async fn a_turn_cancelled_in_the_slot_wait_reads_its_sources_reason() {
    use mixdog_agent::cancel::{AGENT_TASK_CANCEL, CLI_ABORT, PARENT_ABORTED, abort_session_turn_reason, close_session_reason, runtime_abort_reason};
    let cases = [
        ("job cancel", close_session_reason("sess_w1", AGENT_TASK_CANCEL), "Session \"sess_w1\" closed: closeSession (reason=agent-task-cancel)"),
        ("user stop", runtime_abort_reason("sess_w1", CLI_ABORT), "Session \"sess_w1\" closed: runtime abort (reason=cli-abort)"),
        ("user stop (manager)", abort_session_turn_reason("sess_w1", "user-cancel"), "Session \"sess_w1\" closed: abortSessionTurn (reason=user-cancel)"),
        ("session close", close_session_reason("sess_w1", "cli-agent-close"), "Session \"sess_w1\" closed: closeSession (reason=cli-agent-close)"),
        ("parent signal", PARENT_ABORTED.to_owned(), "parent signal aborted"),
    ];
    for (source, reason, want) in cases {
        let h = Harness::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
        let mut cfg = config();
        let waiting = Arc::new(tokio::sync::Notify::new());
        cfg.slot = Some(Arc::new(Cancelled(waiting.clone())));
        let signal = mixdog_agent::cancel::Cancel::from_token(&h.cancel);
        cfg.signal = Some(signal.clone());
        let task = tokio::spawn(h.run(cfg, vec![], vec![AgentMessage::user("go")]).run());
        waiting.notified().await;
        signal.abort(&reason);
        let failure = task.await.unwrap().expect_err("the slot was not taken back");
        assert!(matches!(&failure.error, AgentError::Admission(text) if text == want), "{source}: {:?}", failure.error);
    }
}
#[tokio::test]
async fn a_quota_hop_sends_the_destination_tuning_and_keeps_prior_work() {
    let mut earlier = AgentMessage::assistant("earlier answer", Vec::new());
    earlier.message.thinking_blocks = Some(json!([{ "type": "thinking", "thinking": "private", "signature": "sig" }]));
    let next = Scripted::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let segments = vec![UsageSegment { provider: "a".into(), model: "m1".into(), usage: Default::default() }];
    let route = PlayRoute::new(
        RouteDecision::Switch(RouteSwitch {
            provider: next.clone(),
            model: "gpt-6.2-sol".into(),
            notice: "m1 refused — switched to m2.".into(),
            notice_payload: None,
            request: mixdog_agent::env::RouteSwitchRequest {
                options: mixdog_core_api::domain::provider::RequestOptions {
                    effort: Some("high".into()),
                    fast: true,
                    model_parameters: Some(json!({ "serviceTier": "ultrafast" })),
                    ..Default::default()
                },
                ..Default::default()
            },
            effort: None,
            text_only: None,
        }),
        segments.clone(),
    );
    let refused = Attempt::Reject(ProviderError::new(ErrorKind::QuotaExhausted, DeliveryState::NotSent));
    let mut h = Harness::new(vec![refused]);
    h.route = Some(route.clone());
    let mut cfg = config();
    cfg.options.effort = Some("medium".into());
    cfg.options.model_parameters = Some(json!({ "verbosity": "low" }));
    cfg.options.model_max_output_tokens = Some(128_000);
    let output = finish(h.run(cfg, vec![], vec![AgentMessage::user("first"), earlier, AgentMessage::user("go")])).await;
    // The next provider got the conversation without the first one's reasoning envelopes.
    let sent = next.requests();
    assert_eq!(sent.len(), 1);
    assert_eq!(h.provider.requests().len(), 1);
    assert_eq!(sent[0].options.model_max_output_tokens, None, "the departing model's output ceiling does not travel");
    assert_eq!(sent[0].model, "gpt-6.2-sol");
    assert_eq!(sent[0].options.effort.as_deref(), Some("high"));
    assert!(sent[0].options.fast);
    assert_eq!(sent[0].options.model_parameters, Some(json!({ "serviceTier": "ultrafast" })));
    assert!(output.transcript.iter().all(|m| m.message.thinking_blocks.is_none()), "replay stripped from the live messages");
    assert!(sent[0].messages.iter().all(|m| m.thinking_blocks.is_none()), "and from the request");
    assert_eq!(output.transcript.iter().find(|m| m.text() == "earlier answer").map(|m| m.text()), Some("earlier answer".to_owned()));
    // The loop told the hop the error and the running usage (none yet), and read the segments at the end.
    assert_eq!(*route.asked.lock().unwrap(), [(ErrorKind::QuotaExhausted, None)]);
    assert_eq!(output.usage_segments, segments);
    assert_eq!(route.current.lock().unwrap().as_ref().map(|c| c.1.as_str()), Some("gpt-6.2-sol"));
    let events = h.observer.events();
    assert!(events.iter().any(|e| matches!(e, RunEvent::Stage(Stage::Notice { message, tone: Tone::Info }) if message == "m1 refused — switched to m2.")));
}
/// A hop that rewrote the session's prompt hands the run the session's system messages: the destination's first request
/// leads with them and not with what the route being left was sent, the conversation after them is kept, and the run's
/// transcript holds them from then on. A hop that hands none keeps the run's own.
#[tokio::test]
async fn a_hop_sends_the_destination_the_system_messages_the_hop_wrote() {
    let system = |text: &str| {
        let mut message = AgentMessage::user(text);
        message.message.role = mixdog_core_api::domain::provider::Role::System;
        message
    };
    for rewritten in [true, false] {
        let next = Scripted::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
        let route = PlayRoute::new(
            RouteDecision::Switch(RouteSwitch {
                provider: next.clone(),
                model: "m2".into(),
                notice: "m1 refused — switched to m2.".into(),
                notice_payload: None,
                request: mixdog_agent::env::RouteSwitchRequest {
                    system: rewritten.then(|| vec![system("rules"), system("roster of the bridge"), system("env")]),
                    ..Default::default()
                },
                effort: None,
                text_only: None,
            }),
            Vec::new(),
        );
        let mut h = Harness::new(vec![Attempt::Reject(ProviderError::new(ErrorKind::QuotaExhausted, DeliveryState::NotSent))]);
        h.route = Some(route);
        let output = finish(h.run(config(), vec![], vec![system("rules"), system("native roster"), AgentMessage::user("go")])).await;
        let sent = next.requests();
        assert_eq!(sent.len(), 1);
        let leading = if rewritten { vec!["System:rules", "System:roster of the bridge", "System:env"] } else { vec!["System:rules", "System:native roster"] };
        let expected: Vec<String> = leading.into_iter().chain(["User:go"]).map(str::to_owned).collect();
        assert_eq!(wire_dump(&sent[0]), expected, "rewritten={rewritten}");
        let kept: Vec<String> =
            output.transcript.iter().filter(|m| m.message.role == mixdog_core_api::domain::provider::Role::System).map(|m| m.text()).collect();
        assert_eq!(kept, expected.iter().filter_map(|line| line.strip_prefix("System:")).collect::<Vec<_>>(), "rewritten={rewritten}");
    }
}

/// A route the session's configured order now prefers is taken before the request that follows a tool round: that request
/// goes to the new route with its own tuning and the work already done, the request before it was not interrupted, and no
/// request was sent to the route being left to learn it.
#[tokio::test]
async fn a_reconsidered_route_takes_the_request_after_a_tool_round() {
    let next = Scripted::new(vec![turn(vec![text("done"), done(StopReason::EndTurn)])]);
    let route = Arc::new(ReturnRoute {
        asked: Mutex::new(0),
        switch: Mutex::new(Some(RouteSwitch {
            provider: next.clone(),
            model: "claude-fable-5-2".into(),
            notice: "available again".into(),
            notice_payload: None,
            request: mixdog_agent::env::RouteSwitchRequest {
                options: mixdog_core_api::domain::provider::RequestOptions { effort: Some("medium".into()), ..Default::default() },
                ..Default::default()
            },
            effort: None,
            text_only: None,
        })),
    });
    let mut h = Harness::new(vec![turn(vec![text("looking"), call("c1", "echo", json!({"a": 1})), done(StopReason::ToolUse)])]);
    h.route = Some(route.clone());
    let mut cfg = config();
    cfg.options.effort = Some("high".into());
    let output = finish(h.run(cfg, vec![Echo::tool()], vec![AgentMessage::user("go")])).await;
    assert_eq!(output.response.content, "done");
    assert_eq!(h.provider.requests().len(), 1, "the route being left was sent the one request before the reconsideration");
    assert_eq!(h.provider.requests()[0].options.effort.as_deref(), Some("high"));
    let sent = next.requests();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].model, "claude-fable-5-2");
    assert_eq!(sent[0].options.effort.as_deref(), Some("medium"));
    assert_eq!(wire_dump(&sent[0]), ["User:go", "Assistant:looking", "Tool:echo:{\"a\":1}"], "the tool round already done is not replayed or lost");
    assert_eq!(*route.asked.lock().unwrap(), 2);
    let events = h.observer.events();
    assert!(events.iter().any(|e| matches!(e, RunEvent::Stage(Stage::Notice { message, tone: Tone::Info }) if message == "available again")));
}

/// A tool whose schema the route left behind rejected is offered again on the route the run moves to: its provider may
/// accept it.
#[tokio::test]
async fn a_tool_the_left_provider_rejected_is_offered_on_the_route_taken() {
    let Attempt::Reject(mut schema) = rejection(ErrorKind::ToolSchemaRejected, None) else { unreachable!() };
    schema.rejected_tool = Some("echo".into());
    let next = Scripted::new(vec![turn(vec![text("done"), done(StopReason::EndTurn)])]);
    let route = Arc::new(ReturnRoute {
        asked: Mutex::new(0),
        switch: Mutex::new(Some(RouteSwitch {
            provider: next.clone(),
            model: "claude-fable-5-2".into(),
            notice: "available again".into(),
            notice_payload: None,
            request: Default::default(),
            effort: None,
            text_only: None,
        })),
    });
    let mut h = Harness::new(vec![Attempt::Reject(schema), turn(vec![call("c1", "shell", json!({})), done(StopReason::ToolUse)])]);
    h.route = Some(route);
    let output = finish(h.run(config(), vec![Echo::tool(), shell()], vec![AgentMessage::user("go")])).await;
    assert_eq!(output.response.content, "done");
    let sent = next.requests();
    let offered: Vec<&str> = sent[0].tools.iter().map(|tool| tool.name.as_str()).collect();
    assert!(offered.contains(&"echo"), "{offered:?}");
}

/// The step judge rates a step on the ladder of the route it was given with: a route the session's order moves the run to
/// before the request after a tool round is sent at its own effort, never at a level the route left behind judged.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_step_judged_on_the_route_left_behind_does_not_reach_the_route_taken() {
    use mixdog_agent::effort::{EffortMode, EffortRoute, EffortSnapshot, EffortWiring};
    let next = Scripted::new(vec![turn(vec![text("done"), done(StopReason::EndTurn)])]);
    let route = Arc::new(ReturnRoute {
        asked: Mutex::new(0),
        switch: Mutex::new(Some(RouteSwitch {
            provider: next.clone(),
            model: "claude-fable-5-2".into(),
            notice: "available again".into(),
            notice_payload: None,
            request: mixdog_agent::env::RouteSwitchRequest {
                options: mixdog_core_api::domain::provider::RequestOptions { effort: Some("medium".into()), ..Default::default() },
                ..Default::default()
            },
            effort: None,
            text_only: None,
        })),
    });
    let mut h = Harness::new(vec![turn(vec![call("c1", "echo", json!({"i": 1})), done(StopReason::ToolUse)])]);
    h.route = Some(route);
    // The step grace never passes: a judgment still held when the request is built would land on it.
    h.waiter = Arc::new(RecordedWait(Mutex::default(), Some(Arc::new(HeldTimer::default()))));
    let adapter = Arc::new(RecordingEffort { provider: h.provider.clone(), seen: Mutex::new(Vec::new()) });
    let seed = EffortSnapshot {
        provider: "openai".into(),
        model: "gpt-6-1".into(),
        mode: EffortMode::Responses,
        initial_effort: "low".into(),
        effort: "low".into(),
        judged: false,
    };
    let mut cfg = config();
    cfg.effort = Some(EffortWiring {
        route: EffortRoute {
            provider: "openai".into(),
            model: "gpt-6.1".into(),
            mode: Some(EffortMode::Responses),
            allowed: ["low", "high"].map(String::from).to_vec(),
            seed: Some(seed),
            wire: Arc::new(|e| Some(e.to_owned())),
        },
        adapter,
    });
    cfg.step_auto_effort = Some(mixdog_agent::step_effort::StepAutoEffort { request: "go".into(), base: "low".into() });
    let mut run = h.run(cfg, vec![Echo::tool()], vec![AgentMessage::user("go")]);
    run.set_step_judge(Arc::new(LadderJudge));
    mixdog_rt::time::timeout(Duration::from_secs(30), finish(run)).await.expect("the run ends");
    let sent = next.requests();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].options.effort.as_deref(), Some("medium"), "the route taken is sent at its own effort");
}

/// After a quota hop the run's request capture and its compactor are on the destination: the send that follows is captured
/// as a send on the destination's provider, and the compactor is told the route (provider and window) it now serves.
#[tokio::test]
async fn a_quota_hop_moves_the_request_capture_and_the_compactor_to_the_destination() {
    let log = Arc::new(SideLog::default());
    let seated = Arc::new(Mutex::new(Vec::new()));
    let next = Scripted::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let route = PlayRoute::new(
        RouteDecision::Switch(RouteSwitch {
            provider: next.clone(),
            model: "gpt-6.2-sol".into(),
            notice: "m refused — switched to gpt-6.2-sol.".into(),
            notice_payload: None,
            request: mixdog_agent::env::RouteSwitchRequest {
                compact: Some(mixdog_agent::boundary::CompactSettings {
                    auto: true,
                    context_window: Some(640_000),
                    token_calibration: 1.0,
                    ..Default::default()
                }),
                header: json!({ "provider": "openai-oauth", "model": "gpt-6.2-sol" }).as_object().unwrap().clone(),
                ..Default::default()
            },
            effort: None,
            text_only: None,
        }),
        Vec::new(),
    );
    let mut h = Harness::new(vec![Attempt::Reject(ProviderError::new(ErrorKind::QuotaExhausted, DeliveryState::NotSent))]);
    h.route = Some(route);
    h.side = Some(Arc::new(RouteTap(log.clone())));
    h.real_compactor = Some(Arc::new(Seating { inner: Arc::new(Compactor100::default()), seated: seated.clone() }));
    finish(h.run(config(), vec![], vec![AgentMessage::user("go")])).await;
    assert_eq!(*log.0.lock().unwrap(), ["begin:m", "route:openai-oauth", "discard", "begin:gpt-6.2-sol", "settle:ok"]);
    assert_eq!(*seated.lock().unwrap(), [("openai-oauth".to_owned(), Some(640_000))]);
}
/// After a hop the tail reminder's provider-scoped rules are judged against the route that serves the request, not the
/// provider the session started on.
#[tokio::test]
async fn a_hop_judges_provider_scoped_tail_rules_against_the_destination_provider() {
    use mixdog_core_api::domain::provider::MessageSource;

    let next = Scripted::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let route = PlayRoute::new(
        RouteDecision::Switch(RouteSwitch {
            provider: next.clone(),
            model: "gpt-6.2-sol".into(),
            notice: "m refused — switched to gpt-6.2-sol.".into(),
            notice_payload: None,
            request: mixdog_agent::env::RouteSwitchRequest {
                header: json!({ "provider": "openai-oauth", "model": "gpt-6.2-sol" }).as_object().unwrap().clone(),
                ..Default::default()
            },
            effort: None,
            text_only: None,
        }),
        Vec::new(),
    );
    let mut h = Harness::new(vec![Attempt::Reject(ProviderError::new(ErrorKind::QuotaExhausted, DeliveryState::NotSent))]);
    h.route = Some(route);
    h.tail = Some(Arc::new(mixdog_agent::tail_rules::DynamicTailReminder {
        context: mixdog_agent::tail_rules::TailContext { provider: "anthropic-oauth".into(), language: None, role: mixdog_agent::tail_rules::TailRole::Lead },
        rules: vec![
            mixdog_agent::tail_rules::OwnedTailRule {
                id: "openai-only".into(),
                provider: vec!["openai-oauth".into()],
                model: vec!["gpt-6.2-sol".into()],
                text: "Hop nudge.".into(),
                ..Default::default()
            },
            mixdog_agent::tail_rules::OwnedTailRule {
                id: "anthropic-only".into(),
                provider: vec!["anthropic-oauth".into()],
                text: "Source leak.".into(),
                ..Default::default()
            },
        ],
    }));
    finish(h.run(config(), vec![], vec![AgentMessage::user("go")])).await;
    let sent = next.requests()[0].clone();
    let reminder = sent.messages.last().expect("a request");
    assert_eq!(reminder.source, Some(MessageSource::TailReminder), "{:?}", sent.messages);
    assert_eq!(reminder.content, Content::Text("<system-reminder>Hop nudge.</system-reminder>".into()));
}

/// For a model with a tail reminder, the request a run sends carries the transcript, then the reminder as the last message
/// (marked as the tail reminder), the run's tools and the run's model.
#[tokio::test]
async fn the_request_a_run_sends_carries_the_tail_reminder_last_for_a_model_with_one() {
    use mixdog_core_api::domain::provider::{MessageSource, Role};

    let tail_context = mixdog_agent::tail_rules::TailContext {
        provider: "anthropic-oauth".into(),
        language: Some(mixdog_agent::tail_rules::TailLanguage { id: "ko".into(), name: "Korean".into() }),
        role: mixdog_agent::tail_rules::TailRole::Lead,
    };
    let h = Harness::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]).with_tail(tail_context);
    let mut cfg = config();
    cfg.model = "claude-opus-5-5".into();
    finish(h.run(cfg, vec![Echo::tool()], vec![AgentMessage::user("hi")])).await;
    let sent = h.provider.requests()[0].clone();
    assert_eq!(sent.model, "claude-opus-5-5");
    let [.., prompt, reminder] = sent.messages.as_slice() else { panic!("the prompt and the reminder: {:?}", sent.messages) };
    assert_eq!((prompt.role, &prompt.content), (Role::User, &Content::Text("hi".into())), "{:?}", sent.messages);
    assert_eq!(reminder.role, Role::User);
    assert_eq!(reminder.content, Content::Text("<system-reminder>Write all user-facing text in Korean.</system-reminder>".into()));
    assert_eq!(reminder.source, Some(MessageSource::TailReminder));
    assert_eq!(sent.tools.iter().map(|tool| tool.name.as_str()).collect::<Vec<_>>(), ["echo"]);
}

#[tokio::test]
async fn a_later_loader_keeps_its_receipt_and_only_registers_new_or_changed_schemas() {
    for (name, definition, want_update) in [("Skill", "original", false), ("load_tool", "original", false), ("load_tool", "revised", true)] {
        let loader = |name: &str, description| {
            let mut spec = Echo::tool().spec().clone();
            spec.name = name.into();
            Arc::new(Loader(
                spec,
                json!({"nativeToolSearch": {
                    "provider": "openai", "toolReferences": ["linked"],
                    "openaiTools": [{"type":"function","name":"linked","description":description}],
                    "summary": "Loaded linked"
                }})
                .to_string(),
            ))
        };
        let h = Harness::new(vec![
            turn(vec![call("first", "Skill", json!({"name":"alpha"})), done(StopReason::ToolUse)]),
            turn(vec![call("repeat", name, json!({"name":"linked"})), done(StopReason::ToolUse)]),
            turn(vec![text("ok"), done(StopReason::EndTurn)]),
        ]);
        let mut tools: Vec<Arc<dyn Tool>> = vec![loader("Skill", "original")];
        if name != "Skill" {
            tools.push(loader(name, definition));
        }
        finish(h.run(config(), tools, vec![AgentMessage::user("go")])).await;
        let requests = h.provider.requests();
        let messages = &requests.last().unwrap().messages;
        let first = messages.iter().find(|m| m.tool_call_id.as_deref() == Some("first")).unwrap();
        let repeat = messages.iter().find(|m| m.tool_call_id.as_deref() == Some("repeat")).unwrap();
        assert_eq!(first.native_tool_search.as_ref().unwrap()["openaiTools"][0]["description"], "original");
        assert_eq!(repeat.content, Content::Text("Loaded linked".into()));
        if want_update {
            assert_eq!(repeat.native_tool_search.as_ref().unwrap()["openaiTools"][0]["description"], "revised");
        } else {
            assert!(repeat.native_tool_search.is_none(), "{name} repeated an identical schema");
        }
    }
}

/// A loader whose result carries schemas is told settled, while the rest of its batch still runs, with the summary its record
/// gets: the transcript tells a built-in skill's load by that text, so no other text may reach it first.
#[tokio::test]
async fn a_loaders_early_result_is_the_summary_its_record_gets() {
    let mut spec = Echo::tool().spec().clone();
    spec.name = "Skill".into();
    let skill = Arc::new(Loader(
        spec,
        json!({"nativeToolSearch": {
            "provider": "openai", "toolReferences": ["linked"],
            "openaiTools": [{"type":"function","name":"linked","description":"d"}],
            "summary": "Loaded built-in skill: pdf"
        }})
        .to_string(),
    ));
    let h = Harness::new(vec![
        turn(vec![call("s1", "Skill", json!({"name":"pdf"})), call("e1", "echo", json!({})), done(StopReason::ToolUse)]),
        turn(vec![text("ok"), done(StopReason::EndTurn)]),
    ]);
    let tools: Vec<Arc<dyn Tool>> = vec![skill, Echo::tool()];
    finish(h.run(config(), tools, vec![AgentMessage::user("go")])).await;
    let told = h.observer.events().into_iter().find_map(|event| match event {
        RunEvent::EarlyResult(message) if message.tool_call_id() == Some("s1") => Some(message),
        _ => None,
    });
    let told = told.expect("the load is told as it settles").message;
    assert_eq!(told.content, Content::Text("Loaded built-in skill: pdf".into()));
    let requests = h.provider.requests();
    let committed = requests.last().unwrap().messages.iter().find(|m| m.tool_call_id.as_deref() == Some("s1")).unwrap();
    assert_eq!(committed.content, told.content);
    assert_eq!(committed.native_tool_search.as_ref().unwrap()["openaiTools"][0]["name"], "linked");
}
