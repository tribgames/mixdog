//! Provider failures: retries through the decider, stalls, notices, overloads, reissues and content filters.

use super::*;

/// A `content_filter` refusal as the Responses decoders type it (`markContentFilter`: code `content_filter`, a policy
/// refusal).
fn content_filtered() -> Attempt {
    let mut error = ProviderError::new(ErrorKind::Policy, DeliveryState::Accepted);
    error.code = Some("content_filter".into());
    error.message = "OpenAI response.incomplete: content_filter".into();
    Attempt::Reject(error)
}

/// A provider with a re-issue of its own (`ProviderAdapter::recover_spent`), scripted: `cut` answers a stream that
/// died after output was shown, `spent` a ladder that ended.
struct Reissuing {
    inner: Arc<Scripted>,
    cut: bool,
    spent: bool,
    reissues: Mutex<VecDeque<Attempt>>,
    reissued: Mutex<Vec<Arc<ModelRequest>>>,
}

impl Reissuing {
    fn new(script: Vec<Attempt>, reissues: Vec<Attempt>, cut: bool, spent: bool) -> Arc<Self> {
        Arc::new(Self { inner: Scripted::new(script), cut, spent, reissues: Mutex::new(reissues.into()), reissued: Mutex::default() })
    }
}

#[async_trait]
impl ProviderAdapter for Reissuing {
    fn id(&self) -> &ProviderId {
        self.inner.id()
    }
    fn codec(&self) -> &dyn WireCodec {
        self.inner.codec()
    }
    fn retry_policy(&self) -> &RetryPolicy {
        self.inner.retry_policy()
    }
    fn keepalive(&self) -> &KeepaliveSchedule {
        self.inner.keepalive()
    }
    async fn attempt(&self, request: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
        self.inner.attempt(request).await
    }
    fn recovers_cut(&self, _request: &ModelRequest, failure: &ProviderError) -> bool {
        self.cut && failure.exposure.text_emitted
    }
    fn recovers_spent(&self, _request: &ModelRequest, _failure: &ProviderError) -> bool {
        self.spent
    }
    async fn recover_spent(&self, request: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
        self.reissued.lock().unwrap().push(request);
        match self.reissues.lock().unwrap().pop_front() {
            Some(Attempt::Stream(steps)) => Ok(Box::new(ScriptedStream(steps.into(), None, Arc::default(), None))),
            Some(Attempt::Reject(error)) => Err(error),
            None => panic!("re-issue script exhausted"),
        }
    }
    async fn settle_send(&self, group: &str, end: mixdog_core_api::domain::provider::SendEnd) {
        self.inner.settle_send(group, end).await;
    }
    fn release_send(&self, group: &str) {
        self.inner.release_send(group);
    }
}

/// A refusal the ladder does not retry (`x-should-retry: false`).
fn final_503(message: &str) -> ProviderError {
    let mut error = ProviderError::new(ErrorKind::Transient, DeliveryState::Accepted);
    error.status = Some(503);
    error.should_retry = Some(false);
    error.message = message.into();
    error
}

#[tokio::test]
async fn a_transient_failure_is_retried_through_the_decider_and_the_host_wait() {
    let reset = ProviderError::transport(TransportFault::Reset, DeliveryState::Ambiguous);
    let h = Harness::new(vec![Attempt::Reject(reset), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let output = finish(h.run(config(), vec![], vec![AgentMessage::user("go")])).await;
    assert_eq!(output.response.content, "ok");
    // request row: exponential 200 ms, symmetric jitter drawn at 0.5 → unchanged
    assert_eq!(*h.waiter.0.lock().unwrap(), [Duration::from_millis(200)]);
    let reconnecting = h
        .observer
        .events()
        .into_iter()
        .filter_map(|e| match e {
            RunEvent::Stage(Stage::Reconnecting { attempt, max, .. }) => Some((attempt, max)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(reconnecting, [(1, 4)]);
    assert_eq!(h.provider.requests().len(), 2);
}

/// The provider's own `requesting` stages (`onStageChange('requesting')`) reach the run's observer where the provider
/// raises them: once before a send's first attempt, before every attempt, or from inside an attempt.
#[tokio::test]
async fn the_loop_raises_the_requesting_stage_where_the_provider_does() {
    use mixdog_core_api::domain::provider::SendStages;
    let stage_order = |stages: SendStages, raises_requesting: bool| async move {
        let reset = ProviderError::transport(TransportFault::Reset, DeliveryState::Ambiguous);
        let script = vec![Attempt::Reject(reset), turn(vec![text("ok"), done(StopReason::EndTurn)])];
        let h = Harness { provider: Scripted::staged(script, stages, raises_requesting), ..Harness::new(Vec::new()) };
        finish(h.run(config(), vec![], vec![AgentMessage::user("go")])).await;
        h.observer
            .events()
            .into_iter()
            .filter_map(|e| match e {
                RunEvent::Stage(Stage::Requesting) => Some("requesting"),
                RunEvent::Stage(Stage::Reconnecting { .. }) => Some("reconnecting"),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let plain = SendStages::default();
    assert_eq!(stage_order(plain, false).await, ["reconnecting"], "a provider that raises none");
    assert_eq!(stage_order(SendStages { preparing: 1, ..plain }, false).await, ["requesting", "reconnecting"], "once before the first attempt");
    assert_eq!(stage_order(SendStages { each_attempt: true, ..plain }, false).await, ["requesting", "reconnecting", "requesting"], "before every attempt");
    assert_eq!(stage_order(plain, true).await, ["requesting", "reconnecting"], "raised from inside the attempt, once");
}

/// The stage is delivered when the request goes out: an attempt that raised `requesting` and is still holding its
/// response (the API route reads the first output before it returns) has already shown it to the run's observer, which
/// starts the liveness clock then and not when the attempt ends.
#[tokio::test]
async fn requesting_reaches_the_run_while_the_attempt_still_holds_the_response() {
    let script = vec![turn(vec![text("ok"), done(StopReason::EndTurn)])];
    let h = Harness { provider: Scripted::staged(script, Default::default(), true), ..Harness::new(Vec::new()) };
    *h.provider.hold.lock().unwrap() = Some(h.observer.on_requesting());
    finish(h.run(config(), vec![], vec![AgentMessage::user("go")])).await;
}

/// A stream issued again after it opened (a mid-stream retry) raises the provider's once-per-ladder `requesting` again,
/// as Node's stream loop does for each issue (anthropic.mjs:300); a refused request's retry does not.
#[tokio::test]
async fn a_reissued_stream_raises_requesting_again() {
    let stages = |script: Vec<Attempt>| async move {
        let h = Harness { provider: Scripted::staged(script, Default::default(), true), ..Harness::new(Vec::new()) };
        finish(h.run(config(), vec![], vec![AgentMessage::user("go")])).await;
        h.observer
            .events()
            .into_iter()
            .filter_map(|e| match e {
                RunEvent::Stage(Stage::Requesting) => Some("requesting"),
                RunEvent::Stage(Stage::Reconnecting { .. }) => Some("reconnecting"),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let reset = || ProviderError::transport(TransportFault::Reset, DeliveryState::Ambiguous);
    let ok = || turn(vec![text("ok"), done(StopReason::EndTurn)]);
    assert_eq!(stages(vec![Attempt::Stream(vec![Step::Fail(reset())]), ok()]).await, ["requesting", "reconnecting", "requesting"]);
    assert_eq!(stages(vec![Attempt::Reject(reset()), ok()]).await, ["requesting", "reconnecting"]);
}

#[tokio::test]
async fn a_deterministic_refusal_surfaces_without_a_wait() {
    let h = Harness::new(vec![Attempt::Reject(ProviderError::new(ErrorKind::Auth, DeliveryState::Accepted))]);
    let failure = h.run(config(), vec![], vec![AgentMessage::user("go")]).run().await.expect_err("auth surfaces");
    assert!(matches!(failure.error, AgentError::Provider(_)));
    assert!(h.waiter.0.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn websocket_connection_limit_and_handshake_share_one_budget_in_agent_and_fork() {
    use mixdog_ai::providers::openai::scripted::{self, Dialed, ScriptedDial, Wire};
    use mixdog_ai::providers::openai::switch::TransportMode;

    for fork in [false, true] {
        let limit = || Dialed::Socket {
            frames: vec![
                r#"{"type":"response.created","response":{"id":"expired"}}"#.into(),
                r#"{"type":"error","status":400,"error":{"code":"websocket_connection_limit_reached"}}"#.into(),
            ],
            close: (1000, String::new()),
        };
        let dial = ScriptedDial::with(vec![
            Dialed::Rejected { status: 503, body: "{}".into() },
            limit(),
            Dialed::Socket { frames: vec![], close: (1011, "interrupted".into()) },
            Dialed::Rejected { status: 502, body: "{}".into() },
            limit(),
            limit(),
        ]);
        let provider = scripted::adapter(dial.clone(), mixdog_rt::testing::tokens().cpu_bulk, TransportMode::WsDelta);
        let error = if fork {
            let mut request = ModelRequest {
                model: "m".into(),
                messages: vec![mixdog_core_api::domain::provider::Message::new(
                    mixdog_core_api::domain::provider::Role::User,
                    mixdog_core_api::domain::provider::Content::Text("go".into()),
                )],
                tools: vec![],
                options: Default::default(),
            };
            request.options.transport_scope = Some("t#compact:fork".into());
            mixdog_agent::fork::send_forked(&provider, request, &CancellationToken::new()).await.unwrap_err()
        } else {
            let h = Harness::with_adapter(provider);
            let failure = h.run(config(), vec![], vec![AgentMessage::user("go")]).run().await.expect_err("one spent budget");
            let AgentError::Provider(error) = failure.error else { panic!("a provider failure") };
            assert!(h.waiter.0.lock().unwrap().is_empty(), "no second retry ladder in the agent");
            *error
        };
        assert_eq!(error.code.as_deref(), Some("websocket_connection_limit_reached"));
        assert!(error.recovery_exhausted);
        assert_eq!(error.should_retry, Some(false));
        assert_eq!(
            dial.wire().iter().filter(|event| matches!(event, Wire::Upgrade { .. })).count(),
            6,
            "one initial exchange plus five retries, shared across both failure phases"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn websocket_connection_limit_continues_the_agent_without_consulting_fallback() {
    use mixdog_ai::providers::openai::scripted::{self, Dialed, ScriptedDial, Wire};
    use mixdog_ai::providers::openai::switch::TransportMode;

    let dial = ScriptedDial::with(vec![
        Dialed::Rejected { status: 503, body: "{}".into() },
        Dialed::Socket {
            frames: vec![r#"{"type":"error","status":400,"error":{"code":"websocket_connection_limit_reached"}}"#.into()],
            close: (1000, String::new()),
        },
        Dialed::Socket {
            frames: vec![r#"{"type":"response.completed","response":{"id":"continued","status":"completed","output":[{"type":"message","id":"msg","role":"assistant","content":[{"type":"output_text","text":"continued"}]}],"usage":{"input_tokens":1,"output_tokens":1}}}"#.into()],
            close: (1000, String::new()),
        },
    ]);
    let route = PlayRoute::new(RouteDecision::Fail("fallback must not be entered".into()), Vec::new());
    let mut h = Harness::with_adapter(scripted::adapter(dial.clone(), mixdog_rt::testing::tokens().cpu_bulk, TransportMode::WsDelta));
    h.route = Some(route.clone());
    let output = finish(h.run(config(), vec![], vec![AgentMessage::user("go")])).await;
    assert_eq!(output.response.content, "continued");
    assert!(route.asked.lock().unwrap().is_empty());
    assert!(h.waiter.0.lock().unwrap().is_empty(), "the provider owns the backoff; the agent adds no second wait");
    assert_eq!(dial.wire().iter().filter(|event| matches!(event, Wire::Upgrade { .. })).count(), 3);
}

#[tokio::test]
async fn parsed_tool_calls_survive_a_cut_stream() {
    let cut = ProviderError::transport(TransportFault::TruncatedStream, DeliveryState::Accepted);
    let h = Harness::new(vec![turn(vec![text("x"), call("c1", "echo", json!({})), Step::Fail(cut)]), turn(vec![text("fin"), done(StopReason::EndTurn)])]);
    let output = finish(h.run(config(), vec![Echo::tool()], vec![AgentMessage::user("go")])).await;
    assert_eq!(dump(&output.transcript), ["user:go", "assistant[echo#c1]:x", "tool#c1(Normal):echo:{}"]);
    assert!(h.waiter.0.lock().unwrap().is_empty(), "continued, not replayed");
}

/// A stalled stream is a cut stream (`isStreamCut` reads `stallObserved`): text already shown to an owner that cannot
/// withdraw it is kept and continued, not failed with a timeout.
#[tokio::test]
async fn a_stalled_stream_after_shown_text_continues_from_the_shown_text() {
    let mut h = Harness::new(vec![turn(vec![text("part"), Step::Fail(idle_stall(true))]), turn(vec![text(" rest"), done(StopReason::EndTurn)])]);
    h.observer = Observer::new(Retracted::Refused);
    Arc::get_mut(&mut h.observer).unwrap().reset_channel = false;
    let output = finish(h.run(config(), vec![], vec![AgentMessage::user("go")])).await;
    assert!(output.response.content.starts_with("part"), "{}", output.response.content);
}

/// A stall is not "server unavailable": once the provider's rows are spent the loop does not add recovery laps.
#[tokio::test(start_paused = true)]
async fn a_spent_stall_ladder_surfaces_without_recovery_laps() {
    let h = Harness::new((0..6).map(|_| turn(vec![Step::Fail(idle_stall(false))])).collect());
    let failure = h.run(config(), vec![], vec![AgentMessage::user("go")]).run().await.expect_err("the stall surfaces");
    assert!(matches!(failure.error, AgentError::Provider(_)));
    assert!(h.waiter.0.lock().unwrap().iter().all(|wait| *wait < Duration::from_secs(15)), "no 15 s recovery lap");
}

/// `stopAfterRepeated529`: the repeated-overload stop is the provider's verdict that recovery is over, so the loop adds
/// no recovery lap after it and the send surfaces.
#[tokio::test(start_paused = true)]
async fn repeated_overloads_under_the_stop_rule_surface_without_a_recovery_lap() {
    let mut policy = RetryPolicy::codex_default();
    policy.overload.fallback_after = Some(3);
    policy.overload.stop_after_repeated = true;
    let overloaded = || {
        let mut error = ProviderError::new(ErrorKind::Overloaded, DeliveryState::Accepted);
        error.status = Some(529);
        Attempt::Reject(error)
    };
    let script = vec![overloaded(), overloaded(), overloaded(), turn(vec![text("late"), done(StopReason::EndTurn)])];
    let (h, provider) = judged(script, policy);
    let failure = h.run(config(), vec![], vec![AgentMessage::user("go")]).run().await.expect_err("the send ends on the third overload");
    assert!(matches!(failure.error, AgentError::Provider(_)));
    assert_eq!(provider.requests().len(), 3);
}

/// A `notice` the provider raises from inside its attempt (the model it moved to) reaches the run's observer as a
/// transcript notice.
#[tokio::test]
async fn a_notice_raised_inside_an_attempt_reaches_the_observer_as_a_notice() {
    let provider = Scripted::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let payload = serde_json::json!({ "tone": "info", "message": "claude-a is no longer offered — continuing on claude-b" });
    provider.raised.lock().unwrap().push(("notice", payload));
    let h = Harness { provider, ..Harness::new(Vec::new()) };
    finish(h.run(config(), vec![], vec![AgentMessage::user("go")])).await;
    let seen: Vec<_> = h
        .observer
        .events()
        .into_iter()
        .filter_map(|e| match e {
            RunEvent::Stage(Stage::Notice { message, tone }) => Some((message, tone)),
            _ => None,
        })
        .collect();
    assert_eq!(seen, vec![("claude-a is no longer offered — continuing on claude-b".to_owned(), Tone::Info)]);
}

/// A coded provider notice raised via `raise_coded_notice_once` inside an attempt reaches the observer as
/// `Stage::CodedNotice` with its code, params, and English fallback.
#[tokio::test]
async fn a_coded_notice_raised_inside_an_attempt_reaches_the_observer_as_coded_notice() {
    let provider = Scripted::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let payload = serde_json::json!({
        "tone": "info",
        "message": "claude-a is no longer offered — continuing on claude-b",
        "code": "provider-model-substituted",
        "params": { "from": "claude-a", "to": "claude-b" },
    });
    provider.raised.lock().unwrap().push(("notice", payload));
    let h = Harness { provider, ..Harness::new(Vec::new()) };
    finish(h.run(config(), vec![], vec![AgentMessage::user("go")])).await;
    let seen: Vec<_> = h
        .observer
        .events()
        .into_iter()
        .filter_map(|e| match e {
            RunEvent::Stage(Stage::CodedNotice { message, tone, notice }) => Some((message, tone, notice)),
            _ => None,
        })
        .collect();
    assert_eq!(
        seen,
        vec![(
            "claude-a is no longer offered — continuing on claude-b".to_owned(),
            Tone::Info,
            mixdog_agent::env::NoticePayload::new("provider-model-substituted").param("from", "claude-a").param("to", "claude-b"),
        )]
    );
}

/// History a model is not given is told once for the session: the next turn's send raises the same notice and nobody sees it,
/// also after the session was saved and read back. Another model's is told.
#[tokio::test]
async fn what_the_history_loses_is_told_once_for_a_model_and_not_again_on_the_next_turn() {
    let left_out = |model: &str, scope: &str| {
        serde_json::json!({
            "tone": "warn",
            "message": format!("left out for {model}"),
            "code": "provider-images-not-sent",
            "params": { "count": "2", "model": model, "scope": scope, "kinds": "image,audio", "reason": "unsupported" },
        })
    };
    let mut header = serde_json::Map::new();
    for (raised, shown) in
        [(left_out("deaf", "history"), 1), (left_out("deaf", "history"), 0), (left_out("other", "history"), 1), (left_out("deaf", "message"), 1)]
    {
        let provider = Scripted::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
        provider.raised.lock().unwrap().push(("notice", raised.clone()));
        let h = Harness { provider, ..Harness::new(Vec::new()) };
        let carry = RunCarry::from_saved(&header);
        let tools = ToolSet::new(Vec::new());
        let run = Run::new(h.run_env(), h.cancel.clone(), h.provider.clone(), tools, h.tool_env(), config(), vec![AgentMessage::user("go")], carry);
        let output = finish(run).await;
        let seen = h.observer.events().into_iter().filter(|event| matches!(event, RunEvent::Stage(Stage::CodedNotice { .. }))).count();
        assert_eq!(seen, shown, "{raised}");
        header.extend(output.carry.to_saved());
    }
}

/// The count belongs to the logical send: a send that returns a recovered partial turn (a completed call, then a cut)
/// ends it, and the next request's one overload is the first, not the third.
#[tokio::test(start_paused = true)]
async fn a_recovered_partial_turn_ends_the_overload_count_of_its_send() {
    let mut policy = RetryPolicy::codex_default();
    policy.overload.fallback_after = Some(3);
    policy.overload.stop_after_repeated = true;
    let overloaded = || {
        let mut error = ProviderError::new(ErrorKind::Overloaded, DeliveryState::Accepted);
        error.status = Some(529);
        error
    };
    let script = vec![
        Attempt::Reject(overloaded()),
        Attempt::Reject(overloaded()),
        turn(vec![call("c1", "echo", json!({})), Step::Fail(truncated())]),
        Attempt::Reject(overloaded()),
        turn(vec![text("done"), done(StopReason::EndTurn)]),
    ];
    let (h, provider) = judged(script, policy);
    finish(h.run(config(), vec![Arc::new(Marked(true, false))], vec![AgentMessage::user("go")])).await;
    assert_eq!(provider.requests().len(), 5, "the next request's overload is retried, not counted as the third");
}

/// The response head a provider reports from inside its attempt (`onStreamDelta('transport')`) reaches the run as
/// transport health, which is what moves the agent watchdog from its first-transport window to its first-output one.
#[tokio::test]
async fn a_transport_mark_raised_inside_an_attempt_reaches_the_observer_as_transport_health() {
    let provider = Scripted::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    provider.raised.lock().unwrap().push(("transport", serde_json::Value::Null));
    let h = Harness { provider, ..Harness::new(Vec::new()) };
    finish(h.run(config(), vec![], vec![AgentMessage::user("go")])).await;
    let events = h.observer.events();
    assert_eq!(events.iter().filter(|e| matches!(e, RunEvent::Transport)).count(), 1);
    assert!(!events.iter().any(|e| matches!(e, RunEvent::Stage(Stage::WaitingOnProvider))), "a transport mark is no keepalive stage");
}

/// A stage the provider raises while its stream is open (a resumed WebSocket's retry, an attempt's start) reaches the run when it
/// is raised, before the output that follows it, not at the end of the stream; so does the transport mark.
#[tokio::test]
async fn stages_raised_inside_an_open_stream_reach_the_observer_before_its_output() {
    let payload = json!({ "attempt": 1, "max": 2, "waitMs": 1500, "message": "Connection interrupted · retry 1/2 in 1.5s" });
    let h = Harness::new(vec![turn(vec![
        Step::Raise("reconnecting", Some(payload.clone())),
        Step::Raise("requesting", None),
        Step::Raise("transport", None),
        text("ok"),
        done(StopReason::EndTurn),
    ])]);
    finish(h.run(config(), vec![], vec![AgentMessage::user("go")])).await;
    let events = h.observer.events();
    let at = |wanted: &dyn Fn(&RunEvent) -> bool| events.iter().position(wanted).expect("the event was observed");
    let reconnecting = at(&|e| matches!(e, RunEvent::Stage(Stage::Reconnecting { payload: Some(p), attempt: 1, max: 2, .. }) if *p == payload));
    let requesting = at(&|e| matches!(e, RunEvent::Stage(Stage::Requesting)));
    let transport = at(&|e| matches!(e, RunEvent::Transport));
    let text_at = at(&|e| matches!(e, RunEvent::TextDelta(_)));
    assert!(reconnecting < text_at && requesting < text_at && transport < text_at, "{events:?}");
}

/// One counter of consecutive overloads serves the refusals of the request and the errors of the stream
/// (`createAnthropicOverloadTracker`): two refused requests and an overload in the stream are the third.
#[tokio::test(start_paused = true)]
async fn overloads_of_the_request_and_of_the_stream_share_one_counter() {
    let mut policy = RetryPolicy::codex_default();
    policy.overload.fallback_after = Some(3);
    policy.overload.stop_after_repeated = true;
    let overloaded = || {
        let mut error = ProviderError::new(ErrorKind::Overloaded, DeliveryState::Accepted);
        error.status = Some(529);
        error
    };
    let script = vec![
        Attempt::Reject(overloaded()),
        Attempt::Reject(overloaded()),
        turn(vec![Step::Fail(overloaded())]),
        turn(vec![text("late"), done(StopReason::EndTurn)]),
    ];
    let (h, provider) = judged(script, policy);
    let failure = h.run(config(), vec![], vec![AgentMessage::user("go")]).run().await.expect_err("the stream's overload is the third");
    assert!(matches!(failure.error, AgentError::Provider(_)));
    assert_eq!(provider.requests().len(), 3, "no fourth request goes out");
}

/// Reasoning already delivered to the surface cannot be regenerated behind the user's back either.
#[tokio::test(start_paused = true)]
async fn a_stall_after_reasoning_is_not_replayed_if_the_owner_refuses_the_reset() {
    let h = {
        let mut h = Harness::new(vec![
            turn(vec![Step::Event(StreamEvent::ReasoningDelta("thinking".into())), Step::Fail(idle_stall(true))]),
            turn(vec![text("ok"), done(StopReason::EndTurn)]),
        ]);
        h.observer = Observer::new(Retracted::Refused);
        h
    };
    let failure = h.run(config(), vec![], vec![AgentMessage::user("go")]).run().await.expect_err("reasoning is still visible");
    assert!(matches!(failure.error, AgentError::Provider(_)));
    assert_eq!(h.provider.requests().len(), 1);
}

// ---------------------------------------------------------------------------
// Provider recoveries the loop drives: the content-filter replay and the provider's own re-issue of a send
// ---------------------------------------------------------------------------

/// B-11 (a decided difference from Node): a server that stays unavailable is sent to once on the request row's ladder
/// (4 retries), then once per recovery lap on 15, 30 and 60 s, and the stages count the whole run as one n/N.
#[tokio::test]
async fn a_persistent_5xx_sends_once_per_recovery_lap_and_counts_one_run() {
    let mut error = ProviderError::new(ErrorKind::Transient, DeliveryState::NotSent);
    error.status = Some(503);
    error.message = "unavailable".into();
    let h = Harness::with_policy((0..8).map(|_| Attempt::Reject(error.clone())).collect(), RetryPolicy::codex_default());
    let failure = h.run(config(), vec![], vec![AgentMessage::user("go")]).run().await.expect_err("the outage surfaces");
    assert!(matches!(&failure.error, AgentError::Provider(e) if e.status == Some(503)), "{}", failure.error);
    assert_eq!(h.provider.requests().len(), 8, "1 send + 4 retries + 3 recovery laps of one send");
    let waits = h.waiter.0.lock().unwrap().clone();
    assert_eq!(waits.len(), 7);
    assert_eq!(waits[4..], [Duration::from_secs(15), Duration::from_secs(30), Duration::from_secs(60)]);
    let stages: Vec<(u32, u32)> = h
        .observer
        .events()
        .into_iter()
        .filter_map(|e| match e {
            RunEvent::Stage(Stage::Reconnecting { attempt, max, .. }) => Some((attempt, max)),
            _ => None,
        })
        .collect();
    assert_eq!(stages, (1..=7).map(|n| (n, 7)).collect::<Vec<_>>());
}

/// `isReplayableContentFilter` + `contentFilterNotice` (`send-with-recovery.mjs:352-366, 464-475`): on a provider that
/// opted in, a content-filter stop is replayed after the transport ladder's wait with the guidance notice appended
/// once, and the notice is part of the transcript under the `content-filter-recovery` source.
#[tokio::test]
async fn a_content_filter_stop_is_replayed_with_the_guidance_notice_on_an_opted_in_provider() {
    let mut policy = RetryPolicy::codex_default();
    policy.content_filter_retryable = true;
    let (h, provider) = judged(vec![content_filtered(), content_filtered(), turn(vec![text("ok"), done(StopReason::EndTurn)])], policy);
    let output = finish(h.run(config(), vec![], vec![AgentMessage::user("go")])).await;
    const NOTICE: &str = "[mixdog-runtime] The previous response was stopped by the provider content filter before it completed. Continue the task, but rephrase or avoid the content that likely triggered the filter; do not repeat it verbatim.";
    let requests = provider.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(wire_dump(&requests[0]), ["User:go"]);
    // `appendRecoveryNotice`: a repeated stop keeps the single notice already at the tail.
    let second = wire_dump(&requests[1]);
    assert_eq!(second.len(), 2);
    assert!(second[1].starts_with("User:") && second[1].contains(NOTICE), "{second:?}");
    assert_eq!(wire_dump(&requests[2]), wire_dump(&requests[1]));
    let notices: Vec<&AgentMessage> = output.transcript.iter().filter(|m| m.source == Some(Source::ContentFilterRecovery)).collect();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].text(), NOTICE);
    // `TRANSPORT_RETRY_BACKOFF_MS`: 5 s, then 15 s (the jitter's midpoint sample adds nothing).
    assert_eq!(*h.waiter.0.lock().unwrap(), [Duration::from_secs(5), Duration::from_secs(15)]);
    let stages: Vec<(u32, u32)> = h
        .observer
        .events()
        .into_iter()
        .filter_map(|e| match e {
            RunEvent::Stage(Stage::Reconnecting { attempt, max, .. }) => Some((attempt, max)),
            _ => None,
        })
        .collect();
    assert_eq!(stages, [(1, 3), (2, 3)], "attempt n of TRANSPORT_RETRY_MAX");
}

/// The replay is bounded by `TRANSPORT_RETRY_MAX` (3), and a provider that did not opt in surfaces the stop at once.
#[tokio::test]
async fn a_content_filter_stop_surfaces_past_the_transport_budget_and_without_the_opt_in() {
    let mut policy = RetryPolicy::codex_default();
    policy.content_filter_retryable = true;
    let (h, provider) = judged((0..4).map(|_| content_filtered()).collect(), policy);
    let failure = h.run(config(), vec![], vec![AgentMessage::user("go")]).run().await.expect_err("the budget is spent");
    assert!(matches!(&failure.error, AgentError::Provider(e) if e.code.as_deref() == Some("content_filter")));
    assert_eq!(provider.requests().len(), 4, "the first send and three replays");

    let (h, provider) = judged(vec![content_filtered()], RetryPolicy::codex_default());
    let failure = h.run(config(), vec![], vec![AgentMessage::user("go")]).run().await.expect_err("no opt-in");
    assert!(matches!(failure.error, AgentError::Provider(_)));
    assert_eq!(provider.requests().len(), 1);
    assert!(h.waiter.0.lock().unwrap().is_empty());
}

/// `decideStreamError` -> `recoverNonStreaming` (anthropic-midstream-recovery.mjs:176-178, anthropic-recovery-guards.mjs):
/// a stream that dies after text was shown is answered by the provider's re-issue once the owner withdrew the text, in
/// place of another streaming attempt, with no wait.
#[tokio::test]
async fn a_stream_that_dies_after_shown_text_is_reissued_by_the_provider_once_the_text_is_withdrawn() {
    let provider = Reissuing::new(vec![turn(vec![text("par"), Step::Fail(truncated())])], vec![whole("whole answer")], true, false);
    let h = Harness::with_adapter(provider.clone());
    let output = finish(h.run(config(), vec![], vec![AgentMessage::user("go")])).await;
    assert_eq!(output.response.content, "whole answer");
    assert_eq!(provider.inner.requests().len(), 1, "no second streaming attempt");
    let reissued = provider.reissued.lock().unwrap().clone();
    assert_eq!(reissued.len(), 1);
    assert_eq!(wire_dump(&reissued[0]), wire_dump(&provider.inner.requests()[0]), "the same request");
    assert_eq!(reissued[0].options.send_group, provider.inner.requests()[0].options.send_group, "one logical send");
    assert!(h.waiter.0.lock().unwrap().is_empty(), "the re-issue follows at once");
}

/// No acknowledgement, no re-issue (`refuseReplay`): the failure takes the loop's ordinary path, and a provider without
/// the re-issue is retried as a stream.
#[tokio::test]
async fn a_dead_stream_is_not_reissued_without_the_withdrawal_or_by_a_provider_that_has_none() {
    let provider = Reissuing::new(vec![turn(vec![text("par"), Step::Fail(truncated())])], vec![], true, false);
    let mut h = Harness::with_adapter(provider.clone());
    h.observer = Observer::new(Retracted::Refused);
    let _ = h.run(config(), vec![], vec![AgentMessage::user("go")]).run().await;
    assert!(provider.reissued.lock().unwrap().is_empty());

    let provider =
        Reissuing::new(vec![turn(vec![text("par"), Step::Fail(truncated())]), turn(vec![text("again"), done(StopReason::EndTurn)])], vec![], false, false);
    let h = Harness::with_adapter(provider.clone());
    let output = finish(h.run(config(), vec![], vec![AgentMessage::user("go")])).await;
    assert_eq!(output.response.content, "again");
    assert!(provider.reissued.lock().unwrap().is_empty());
    assert_eq!(provider.inner.requests().len(), 2);
}

/// `recoverCompatNonStreaming` (openai-compat-chat-send.mjs:227-236): when the provider's ladder ends, its re-issue
/// runs once; its answer is the turn.
#[tokio::test]
async fn a_send_whose_ladder_ended_is_reissued_once_and_its_answer_is_the_turn() {
    let provider = Reissuing::new(vec![Attempt::Reject(final_503("ladder"))], vec![whole("recovered")], false, true);
    let h = Harness::with_adapter(provider.clone());
    let output = finish(h.run(config(), vec![], vec![AgentMessage::user("go")])).await;
    assert_eq!(output.response.content, "recovered");
    assert_eq!((provider.inner.requests().len(), provider.reissued.lock().unwrap().len()), (1, 1));
}

/// A first-byte timeout past the policy's retries is the provider's terminal verdict (`providerRecoveryTerminal`): the
/// send ends there with the two requests it made, and the non-streaming re-issue that an ordinary exhaustion still gets
/// once is never made (`canFallbackNonStreaming`).
#[tokio::test]
async fn a_terminal_first_byte_verdict_ends_the_send_without_the_non_streaming_reissue() {
    let first_byte = |terminal: bool| {
        let mut error = ProviderError::new(ErrorKind::Transient, DeliveryState::Ambiguous);
        error.timed_out = true;
        error.timeout_phase = Some(mixdog_core_api::domain::provider::StreamTimeoutPhase::Headers);
        error.message = "first byte timed out".into();
        error.recovery_exhausted = terminal;
        error.recovery_terminal = terminal;
        error.should_retry = terminal.then_some(false);
        Attempt::Reject(error)
    };
    let provider = Reissuing::new(vec![first_byte(false), first_byte(true)], vec![whole("recovered")], false, true);
    let h = Harness::with_adapter(provider.clone());
    let failure = h.run(config(), vec![], vec![AgentMessage::user("go")]).run().await.expect_err("the terminal timeout surfaces");
    assert!(matches!(&failure.error, AgentError::Provider(e) if e.recovery_terminal), "{}", failure.error);
    assert_eq!((provider.inner.requests().len(), provider.reissued.lock().unwrap().len()), (2, 0), "two sends, no re-issue");
}

/// `if (!recovered) throw streamErr`: a re-issue that fails too is dropped and the ladder's own failure surfaces.
#[tokio::test]
async fn a_failed_reissue_surfaces_the_ladders_failure() {
    let provider = Reissuing::new(vec![Attempt::Reject(final_503("ladder"))], vec![Attempt::Reject(final_503("re-issue"))], false, true);
    let h = Harness::with_adapter(provider.clone());
    let failure = h.run(config(), vec![], vec![AgentMessage::user("go")]).run().await.expect_err("both failed");
    assert!(matches!(&failure.error, AgentError::Provider(e) if e.message == "ladder"), "{}", failure.error);
    assert_eq!((provider.inner.requests().len(), provider.reissued.lock().unwrap().len()), (1, 1), "the re-issue runs once");
}

#[tokio::test]
async fn a_terminal_unary_refusal_replaces_the_cut_stream_error_without_losing_usage() {
    use mixdog_ai::admission::{Admission, LaneKey};
    use mixdog_ai::broker::{AttemptSink, ModelBroker, SendError, SendRequest};
    use mixdog_core_api::domain::provider::Usage;

    #[derive(Default)]
    struct Bills(Vec<(Usage, Option<String>)>);
    impl AttemptSink for Bills {
        fn event(&mut self, event: StreamEvent) {
            assert!(matches!(event, StreamEvent::Usage(_)), "unexpected output: {event:?}");
        }
        fn discard(&mut self) {}
        fn abandoned(&mut self, usage: &Usage, model: Option<&str>) {
            self.0.push((usage.clone(), model.map(str::to_owned)));
        }
    }

    for (kind, status, unary_input) in [(ErrorKind::Policy, None, Some(13)), (ErrorKind::Permission, Some(403), None)] {
        let stream_usage = Usage { input_tokens: 11, ..Usage::default() };
        let mut cut = truncated();
        cut.should_retry = Some(false);
        cut.partial_usage = Some(Box::new(stream_usage.clone()));
        cut.partial_model = Some("served-model".into());
        let mut unary = ProviderError::new(kind, DeliveryState::Accepted);
        unary.status = status;
        unary.recovery_terminal = true;
        unary.partial_usage = unary_input.map(|input_tokens| Box::new(Usage { input_tokens, ..Usage::default() }));
        let provider = || {
            Reissuing::new(
                vec![turn(vec![Step::Event(StreamEvent::Usage(stream_usage.clone())), Step::Fail(cut.clone())])],
                vec![Attempt::Reject(unary.clone())],
                false,
                true,
            )
        };
        let check = |error: &ProviderError| {
            assert_eq!((error.kind, error.status, error.transport.as_ref()), (kind, status, None));
            assert_eq!(error.partial_usage.as_deref().map(|usage| usage.input_tokens), unary_input);
        };

        let agent = provider();
        let h = Harness::with_adapter(agent.clone());
        let failure = h.run(config(), vec![], vec![AgentMessage::user("go")]).run().await.expect_err("unary refused");
        let AgentError::Provider(error) = &failure.error else { panic!("{}", failure.error) };
        check(error);
        assert_eq!((agent.inner.requests().len(), agent.reissued.lock().unwrap().len()), (1, 1));

        let remote = provider();
        let admission = Arc::new(Admission::new());
        let lane = admission.lane(&LaneKey::new("scripted".into(), "default"), Default::default());
        let broker = ModelBroker::new(admission, Arc::new(mixdog_ai::retry::StandardRetryDecider));
        let mut request = (*agent.inner.requests()[0]).clone();
        request.options.send_group = None;
        let request = SendRequest { request: Arc::new(request), lane, admission: Default::default() };
        let mut bills = Bills::default();
        let failure = broker.send(remote.as_ref(), request, &mut bills, &CancellationToken::new()).await.expect_err("unary refused");
        let SendError::Provider(error) = &failure else { panic!("{failure:?}") };
        check(error);
        assert_eq!(bills.0, [(stream_usage, Some("served-model".into()))]);
        assert_eq!((remote.inner.requests().len(), remote.reissued.lock().unwrap().len()), (1, 1));
    }
}

#[tokio::test]
async fn a_summary_cut_by_a_broken_stream_is_not_an_answer_and_a_later_attempt_is() {
    use mixdog_agent::compact::summary_run::SummaryCall;
    use mixdog_agent::compact::summary_run::SummaryFailure;
    use mixdog_agent::compact::summary_run::SummarySender;
    use mixdog_agent::one_shot::CallShape;
    use mixdog_agent::one_shot::OneShot;
    let call = SummaryCall { model: "m".into(), max_output_tokens: None, max_output_tokens_at_most: None, fast: false, shape: CallShape::compaction() };
    // text, then the stream dies on every attempt: a one-shot call withdraws the cut text and replays it on the provider's
    // ladder (every attempt cut again here), so the script covers the whole ladder and the compaction still has no summary
    let h = Harness::new((0..40).map(|_| turn(vec![text("## Goal\n- par"), Step::Fail(truncated())])).collect());
    let one = OneShot::new(&h.run_env(), h.tool_env(), h.provider.clone(), h.cancel.clone());
    let lost = one.send("sys", "prompt", &call).await;
    assert!(matches!(lost, Err(SummaryFailure::Failed(_))), "a cut summary is never stored: {:?}", lost.map(|r| r.text));
    // the same cut followed by a successful attempt: the whole answer is the summary
    let h = Harness::new(vec![turn(vec![text("## Goal\n- par"), Step::Fail(truncated())]), turn(vec![text("whole summary"), done(StopReason::EndTurn)])]);
    let one = OneShot::new(&h.run_env(), h.tool_env(), h.provider.clone(), h.cancel.clone());
    let kept = one.send("sys", "prompt", &call).await.expect("the later attempt");
    assert_eq!(kept.text, "whole summary");
}

#[tokio::test(start_paused = true)]
async fn websocket_close_1000_uses_owner_retraction_without_refilling_the_send_budget() {
    use mixdog_ai::providers::openai::scripted::{self, Dialed, ScriptedDial, Wire};
    use mixdog_ai::providers::openai::switch::TransportMode;

    for (reasoning, reset_channel, ack, failures, succeeds, waits) in [
        (false, true, Retracted::Withdrawn, 1, true, 1),
        (false, true, Retracted::Refused, 1, false, 0),
        (false, false, Retracted::Refused, 1, true, 0),
        (true, false, Retracted::Refused, 1, true, 1),
        (false, true, Retracted::Withdrawn, 4, false, 3),
        (true, false, Retracted::Refused, 4, false, 3),
    ] {
        let delta = if reasoning {
            r#"{"type":"response.reasoning_summary_text.delta","delta":"thinking"}"#
        } else {
            r#"{"type":"response.output_text.delta","output_index":0,"item_id":"msg","delta":"visible"}"#
        };
        let mut script: Vec<_> = (0..failures)
            .map(|_| Dialed::Socket {
                frames: vec![r#"{"type":"response.created","response":{"id":"cut"}}"#.into(), delta.into()],
                close: (1000, String::new()),
            })
            .collect();
        script.push(Dialed::Socket {
            frames: vec![r#"{"type":"response.completed","response":{"id":"continued","status":"completed","output":[{"type":"message","id":"msg","role":"assistant","content":[{"type":"output_text","text":"continued"}]}],"usage":{"input_tokens":1,"output_tokens":1}}}"#.into()],
            close: (1000, String::new()),
        });
        let dial = ScriptedDial::with(script);
        let mut h = Harness::with_adapter(scripted::adapter(dial.clone(), mixdog_rt::testing::tokens().cpu_bulk, TransportMode::WsDelta));
        h.observer = Observer::new(ack);
        Arc::get_mut(&mut h.observer).unwrap().reset_channel = reset_channel;
        let route = PlayRoute::new(RouteDecision::Fail("fallback must not be entered".into()), Vec::new());
        if succeeds {
            h.route = Some(route.clone());
        }
        let result = h.run(config(), vec![], vec![AgentMessage::user("go")]).run().await;
        if succeeds {
            let output = result.unwrap_or_else(|e| {
                panic!(
                    "Node's owner recovery continues this close (reasoning {reasoning}, reset channel {reset_channel}, {ack:?}, {failures} failures): {:?}",
                    e.error
                )
            });
            // Text shown with no way to withdraw it is kept, and the next response continues it.
            let kept = if !reasoning && !reset_channel { "visible" } else { "" };
            assert_eq!(output.response.content, format!("{kept}continued"));
            assert!(route.asked.lock().unwrap().is_empty());
        } else {
            let failure = result.expect_err("a refused text reset or spent outer budget ends replay");
            let AgentError::Provider(error) = failure.error else { panic!("the close must surface") };
            assert_eq!(error.transport, Some(TransportFault::WsClose { code: Some(1000) }));
        }
        let upgrades = dial.wire().iter().filter(|event| matches!(event, Wire::Upgrade { .. })).count();
        assert_eq!(upgrades, failures + usize::from(succeeds), "every owner replay opens a fresh socket");
        assert_eq!(
            *h.waiter.0.lock().unwrap(),
            [5, 15, 30][..waits].iter().map(|s| Duration::from_secs(*s)).collect::<Vec<_>>(),
            "Node's bounded outer transport ladder, not another five-retry send ladder"
        );
    }
}
