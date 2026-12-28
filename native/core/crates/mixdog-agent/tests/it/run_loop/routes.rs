//! One-shot calls, slots and route hops.

use super::*;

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

// ---- the model fallback decision ---------------------------------------------------------------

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
    cfg.options.effort_auto = true;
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
    assert!(!sent[0].options.effort_auto, "the next route's own effort");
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

/// The switch of a preflight carries the request the run was assembled with: who chose its effort is not lost where the
/// destination takes no changes of effort.
#[tokio::test]
async fn a_preflight_route_keeps_who_chose_its_effort() {
    for effort_auto in [true, false] {
        let mut h = Harness::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
        let mut cfg = config();
        (cfg.options.effort, cfg.options.effort_auto) = (Some("high".into()), effort_auto);
        h.route = Some(Arc::new(ReturnRoute {
            // Its next ask is the one that switches: the first of the run.
            asked: Mutex::new(1),
            switch: Mutex::new(Some(RouteSwitch {
                provider: h.provider.clone(),
                model: "m".into(),
                notice: "switched to m".into(),
                notice_payload: None,
                request: mixdog_agent::env::RouteSwitchRequest { options: cfg.options.clone(), ..Default::default() },
                effort: None,
                text_only: None,
            })),
        }));
        finish(h.run(cfg, vec![], vec![AgentMessage::user("go")])).await;
        let sent = h.provider.requests();
        assert_eq!((sent[0].options.effort.as_deref(), sent[0].options.effort_auto), (Some("high"), effort_auto));
    }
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
