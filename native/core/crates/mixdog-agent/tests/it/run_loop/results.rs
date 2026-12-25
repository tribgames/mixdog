//! Tool results: failure rows, error classification, offload, cache writes and loop timing.

use super::*;

/// The calls the loop reported to the host's failure log.
#[derive(Default)]
struct FailureLog(Mutex<Vec<mixdog_agent::env::FailedCall>>);

impl mixdog_agent::env::ToolFailureLog for FailureLog {
    fn failed(&self, call: mixdog_agent::env::FailedCall) {
        self.0.lock().unwrap().push(call);
    }

    fn stall_abort(&self, _ctx: serde_json::Map<String, serde_json::Value>) {
        panic!("the agent loop never records a watchdog stop: its host's watchdog does");
    }
}

/// A gate whose surface refuses `blocked` before any call is dispatched.
struct BlockedSurface;

#[async_trait]
impl ToolGate for BlockedSurface {
    async fn check_call(&self, _call_id: &str, _call: &GateCall) -> GateDecision {
        GateDecision::Allow
    }
    fn pre_dispatch_deny(&self, call: &GateCall) -> Option<String> {
        (call.name == "blocked").then(|| "Error: tool \"blocked\" is not available in this session.".to_owned())
    }
}

/// Answers `Error: …` as a normal return, as the delegated-agent and skill tools do.
struct ErrorText(ToolSpec);

#[async_trait]
impl Tool for ErrorText {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    async fn call(&self, _ctx: &ToolContext, _args: JsonValue) -> ToolOutcome {
        Ok(ToolOutput { parts: vec![ToolPart::Text("Error: agent: unknown type \"x\"".into())], ..ToolOutput::default() })
    }
}

/// Answers `Error: …` text the tool itself declares a success (an MCP result without `isError`).
struct ExplicitSuccessText(ToolSpec);

#[async_trait]
impl Tool for ExplicitSuccessText {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    async fn call(&self, _ctx: &ToolContext, _args: JsonValue) -> ToolOutcome {
        Ok(ToolOutput { parts: vec![ToolPart::Text("Error: not a failure".into())], explicit_success: true, ..ToolOutput::default() })
    }
}

/// Answers `loaded` with the follow-up body `BODY` and an empty follow-up, as `Skill` answers.
struct SkillBody(ToolSpec);

#[async_trait]
impl Tool for SkillBody {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    async fn call(&self, _ctx: &ToolContext, _args: JsonValue) -> ToolOutcome {
        let follow_up = |text: &str| FollowUpMessage { text: text.into(), meta: None };
        Ok(ToolOutput { parts: vec![ToolPart::Text("loaded".into())], follow_up_messages: vec![follow_up("BODY"), follow_up("  ")], ..ToolOutput::default() })
    }
}

/// Answers `Error: ` and 100,000 more characters as a normal return.
struct LongErrorText(ToolSpec);

#[async_trait]
impl Tool for LongErrorText {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    async fn call(&self, _ctx: &ToolContext, _args: JsonValue) -> ToolOutcome {
        Ok(ToolOutput { parts: vec![ToolPart::Text(format!("Error: {}", "x".repeat(100_000)))], ..ToolOutput::default() })
    }
}

/// An artifact store whose writes land.
struct Persisting;

#[async_trait]
impl mixdog_agent::offload::ArtifactStore for Persisting {
    async fn persist(&self, content: &str) -> Option<mixdog_agent::offload::Artifact> {
        self.preview(content).await
    }
    async fn preview(&self, content: &str) -> Option<mixdog_agent::offload::Artifact> {
        Some(mixdog_agent::offload::Artifact {
            display_path: "/art/x.txt".into(),
            path: "/art/x.txt".into(),
            lines: content.split('\n').count(),
            sha256: "ab".repeat(32),
        })
    }
}

/// Answers 100,000 characters and notes the model response its call was of.
struct LongOfResponse(ToolSpec, Arc<Mutex<Vec<Option<u64>>>>);

#[async_trait]
impl Tool for LongOfResponse {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    async fn call(&self, ctx: &ToolContext, _args: JsonValue) -> ToolOutcome {
        self.1.lock().unwrap().push(ctx.options.response);
        Ok(ToolOutput { parts: vec![ToolPart::Text("x".repeat(100_000))], ..ToolOutput::default() })
    }
}

/// Every report of results cut short, by model response.
#[derive(Default)]
struct CutReports(Mutex<Vec<(u64, Vec<String>)>>);

#[async_trait]
impl ResultReuse for CutReports {
    async fn lookup(&self, _call: &ToolCall, _cwd: &Path, _touch: bool) -> Option<Reused> {
        None
    }
    fn results_cut(&self, response: u64, calls: &[String]) {
        self.0.lock().unwrap().push((response, calls.to_vec()));
    }
}

/// The sends the loop reported to the host's trace.
#[derive(Default)]
struct Sends(Mutex<Vec<ProviderSend>>);

impl mixdog_agent::env::ToolFailureLog for Sends {
    fn failed(&self, _call: mixdog_agent::env::FailedCall) {}
    fn stall_abort(&self, _ctx: serde_json::Map<String, serde_json::Value>) {
        panic!("the agent loop never records a watchdog stop");
    }
    fn provider_send(&self, send: ProviderSend) {
        self.0.lock().unwrap().push(send);
    }
}

// Expected values: `fixtures/agent/leaked-toolcall/record.mjs` (the real agent loop over the route's real decoder).

/// Three refused calls leave the fourth waiting on outcomes that are only recorded after the decision pass; it is
/// decided again once they are, instead of the batch ending without its result.
#[tokio::test]
async fn a_call_waiting_on_refused_earlier_calls_is_decided_again_and_runs() {
    let mut h = Harness::new(vec![
        turn(vec![
            call("c1", "blocked", json!({"n": 1})),
            call("c2", "blocked", json!({"n": 2})),
            call("c3", "blocked", json!({"n": 3})),
            call("c4", "echo", json!({"n": 4})),
            done(StopReason::ToolUse),
        ]),
        turn(vec![text("ok"), done(StopReason::EndTurn)]),
    ]);
    h.gate = Arc::new(BlockedSurface);
    let output = finish(h.run(config(), vec![Echo::tool()], vec![AgentMessage::user("go")])).await;
    let refusal = "Error: tool \"blocked\" is not available in this session.";
    assert_eq!(
        dump(&output.transcript)[2..],
        [
            format!("tool#c1(Error):{refusal}"),
            format!("tool#c2(Error):{refusal}"),
            format!("tool#c3(Error):{refusal}"),
            "tool#c4(Normal):echo:{\"n\":4}".to_owned(),
        ]
    );
}

/// The failure log gets the executed calls that ended as an error: a tool that failed, a tool that returned `Error: …`
/// text; not a call that returned normally, and not a call the surface refused before dispatch.
#[tokio::test]
async fn the_failure_log_gets_the_executed_calls_that_ended_as_errors() {
    let mut h = Harness::new(vec![
        turn(vec![
            call("c1", "boom", json!({})),
            call("c2", "echo", json!({"n": 2})),
            call("c3", "agent", json!({})),
            call("c4", "blocked", json!({})),
            done(StopReason::ToolUse),
        ]),
        turn(vec![text("ok"), done(StopReason::EndTurn)]),
    ]);
    h.gate = Arc::new(BlockedSurface);
    let log = Arc::new(FailureLog::default());
    h.failures = Some(log.clone());
    let mut agent = Echo(Echo::tool().spec().clone());
    agent.0.name = "agent".into();
    finish(h.run(config(), vec![Boom::tool(), Echo::tool(), Arc::new(ErrorText(agent.0))], vec![AgentMessage::user("go")])).await;
    let seen: Vec<(String, String)> = log.0.lock().unwrap().iter().map(|c| (c.tool_name.clone(), c.result_text.clone())).collect();
    assert_eq!(seen, [("boom".to_owned(), "Error: boom".to_owned()), ("agent".to_owned(), "Error: agent: unknown type \"x\"".to_owned())]);
}

/// A batch whose calls fail and succeed in turn answers every call, each with its own result, in call order, and the
/// next request goes out.
#[tokio::test]
async fn a_batch_with_failed_and_succeeded_calls_answers_each_in_call_order() {
    let h = Harness::new(vec![
        turn(vec![call("c1", "boom", json!({})), call("c2", "echo", json!({"n": 2})), call("c3", "boom", json!({})), done(StopReason::ToolUse)]),
        turn(vec![text("ok"), done(StopReason::EndTurn)]),
    ]);
    let output = finish(h.run(config(), vec![Boom::tool(), Echo::tool()], vec![AgentMessage::user("go")])).await;
    let rows: Vec<(String, String)> = output.transcript.iter().filter_map(|m| m.tool_call_id().map(|id| (id.to_owned(), m.text()))).collect();
    assert_eq!(
        rows,
        [("c1".to_owned(), "Error: boom".to_owned()), ("c2".to_owned(), "echo:{\"n\":2}".to_owned()), ("c3".to_owned(), "Error: boom".to_owned()),]
    );
    assert_eq!(output.response.content, "ok");
}

/// `classifyToolReturn`: a tool's own `explicitSuccess` keeps text that starts `Error:` a normal result: not an error to
/// the provider, nothing in the failure log.
#[tokio::test]
async fn an_explicit_success_is_not_classified_by_its_wording() {
    let mut h = Harness::new(vec![turn(vec![call("c1", "agent", json!({})), done(StopReason::ToolUse)]), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let log = Arc::new(FailureLog::default());
    h.failures = Some(log.clone());
    let mut agent = Echo(Echo::tool().spec().clone());
    agent.0.name = "agent".into();
    let output = finish(h.run(config(), vec![Arc::new(ExplicitSuccessText(agent.0))], vec![AgentMessage::user("go")])).await;
    assert_eq!(dump(&output.transcript)[2..3], ["tool#c1(Normal):Error: not a failure".to_owned()]);
    assert!(log.0.lock().unwrap().is_empty());
}

/// A tool that answers `Error: …` instead of failing has failed: its failures count toward the repeat-failure guard, and
/// the fourth identical call is not run.
#[tokio::test]
async fn a_tool_answering_error_text_counts_toward_the_repeat_failure_guard() {
    let round = |id: &str| turn(vec![call(id, "agent", json!({"type": "x"})), done(StopReason::ToolUse)]);
    let h = Harness::new(vec![round("c1"), round("c2"), round("c3"), round("c4"), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let mut agent = Echo(Echo::tool().spec().clone());
    agent.0.name = "agent".into();
    let output = finish(h.run(config(), vec![Arc::new(ErrorText(agent.0))], vec![AgentMessage::user("go")])).await;
    let fourth = output.transcript.iter().find(|m| m.tool_call_id() == Some("c4")).expect("the fourth call is answered");
    assert!(fourth.text().starts_with("[repeat-failure-guard]"), "{}", fourth.text());
}

/// `flushNewMessages` and `isValidNewMessage`: two Skill calls of one batch that inject the same body add it once, and
/// an empty follow-up adds no message.
#[tokio::test]
async fn a_skill_body_already_in_the_messages_is_not_added_again() {
    let h = Harness::new(vec![
        turn(vec![call("c1", "skill", json!({"n": 1})), call("c2", "skill", json!({"n": 2})), done(StopReason::ToolUse)]),
        turn(vec![text("ok"), done(StopReason::EndTurn)]),
    ]);
    let mut skill = Echo(Echo::tool().spec().clone());
    skill.0.name = "skill".into();
    let output = finish(h.run(config(), vec![Arc::new(SkillBody(skill.0))], vec![AgentMessage::user("go")])).await;
    let injected: Vec<String> = output.transcript.iter().filter(|m| m.source == Some(Source::Skill)).map(AgentMessage::text).collect();
    assert_eq!(injected, ["BODY".to_owned()]);
}

/// Node: `execute-call.mjs:17-20`, `finalize.mjs:238`; recorded as the tool-failures scenario "a returned error that is offloaded".
#[tokio::test]
async fn an_offloaded_returned_error_keeps_its_failure_row() {
    let mut h = Harness::new(vec![turn(vec![call("c1", "big", json!({})), done(StopReason::ToolUse)]), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let log = Arc::new(FailureLog::default());
    h.failures = Some(log.clone());
    h.artifacts = Some(Arc::new(Persisting));
    let mut big = Echo(Echo::tool().spec().clone());
    big.0.name = "big".into();
    let output = finish(h.run(config(), vec![Arc::new(LongErrorText(big.0))], vec![AgentMessage::user("go")])).await;
    let result = &output.transcript[2];
    assert!(result.text().starts_with("[tool output offloaded: big → /art/x.txt"), "{}", result.text());
    assert_eq!(result.tool_kind, Some(ToolKind::Error));
    let seen: Vec<String> = log.0.lock().unwrap().iter().map(|c| c.result_text.clone()).collect();
    assert_eq!(seen, [result.text()]);
    // The message the turn sent is the one the next turn reads back from its stored row: a result whose kind became an
    // error says so itself, or the next request's prefix differs from the sent one and the prefix guard refuses the turn
    // (`Session state changed unexpectedly.`).
    assert!(result.message.is_error, "a returned error is an error message");
    let stored = mixdog_agent::message_row::message_of(&mixdog_agent::message_row::row_of(result)).unwrap();
    assert_eq!(format!("{:?}", stored.message), format!("{:?}", result.message));
}

/// The response reported cut short is the one the offloaded call was of, streamed ahead of the batch or run by it, not the
/// response the loop has moved on to by the time it offloads.
#[tokio::test]
async fn a_response_whose_result_is_offloaded_is_reported_cut_short_and_one_delivered_whole_is_not() {
    for (name, streamed, cut) in [("big", true, true), ("big", false, true), ("echo", false, false)] {
        // A small call beside it, delivered whole: it is no call the report names.
        let of = |id: &str, name: &str| ToolCall { id: id.into(), name: name.into(), arguments: json!({ "p": id }), native_type: None };
        let both = vec![of("c1", name), of("c2", "echo")];
        let handed: Vec<Step> = if streamed {
            both.into_iter().map(|call| Step::Event(StreamEvent::ToolCallDone(call))).collect()
        } else {
            vec![Step::Event(StreamEvent::ReturnedCalls(both))]
        };
        let mut reply = handed;
        reply.push(done(StopReason::ToolUse));
        let mut h = Harness::new(vec![turn(reply), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
        let cuts = Arc::new(Cuts::default());
        h.reuse = Some(cuts.clone());
        h.artifacts = Some(Arc::new(Persisting));
        let mut big = Echo(Echo::tool().spec().clone());
        big.0.name = "big".into();
        let called = Arc::new(Mutex::new(Vec::new()));
        finish(h.run(config(), vec![Arc::new(LongOfResponse(big.0, called.clone())), Echo::tool()], vec![AgentMessage::user("go")])).await;
        let reported: Vec<Option<u64>> = cuts.0.lock().unwrap().iter().copied().map(Some).collect();
        let expected = if cut { called.lock().unwrap().clone() } else { Vec::new() };
        assert_eq!(reported, expected, "{name} streamed={streamed}");
        assert_eq!(reported.len(), usize::from(cut), "{name} streamed={streamed}");
    }
}

/// Answers `body` and notes the tool results its call was told the model has.
struct TellsSeen(ToolSpec, String, Arc<Mutex<Vec<Option<Vec<String>>>>>);

#[async_trait]
impl Tool for TellsSeen {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    async fn call(&self, ctx: &ToolContext, _args: JsonValue) -> ToolOutcome {
        self.2.lock().unwrap().push(ctx.options.seen_results.as_ref().map(|seen| seen.iter().map(ToString::to_string).collect()));
        Ok(ToolOutput { parts: vec![ToolPart::Text(self.1.clone())], ..ToolOutput::default() })
    }
}

/// A read is told the results of earlier responses that are in the context whole: none of its own response, none left as
/// a preview. No other tool is told.
#[tokio::test]
async fn a_read_is_told_the_whole_results_the_model_has() {
    let mut h = Harness::new(vec![
        turn(vec![call("c1", "read", json!({"n": 1})), call("c2", "read", json!({"n": 2})), done(StopReason::ToolUse)]),
        turn(vec![call("c3", "big", json!({})), done(StopReason::ToolUse)]),
        turn(vec![call("c4", "read", json!({"n": 4})), done(StopReason::ToolUse)]),
        turn(vec![text("ok"), done(StopReason::EndTurn)]),
    ]);
    h.artifacts = Some(Arc::new(Persisting));
    let (read, big) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::new())));
    let named = |name: &str, body: String, seen: &Arc<Mutex<Vec<Option<Vec<String>>>>>| -> Arc<dyn Tool> {
        let mut spec = Echo::tool().spec().clone();
        spec.name = name.into();
        Arc::new(TellsSeen(spec, body, seen.clone()))
    };
    let tools = vec![named("read", "rows".into(), &read), named("big", "x".repeat(100_000), &big)];
    finish(h.run(config(), tools, vec![AgentMessage::user("go")])).await;
    let whole = Some(vec!["rows".to_owned(), "rows".to_owned()]);
    assert_eq!(*read.lock().unwrap(), [Some(Vec::new()), Some(Vec::new()), whole]);
    assert_eq!(*big.lock().unwrap(), [None]);
}

/// A batch the turn's cancel ends reports every call of the batch cut short, the finished one and the one still running.
#[tokio::test]
async fn a_cancelled_batch_reports_all_its_calls_cut_short() {
    let mut h = Harness::new(vec![turn(vec![call("c1", "echo", json!({})), call("c2", "hang", json!({})), done(StopReason::ToolUse)])]);
    let cuts = Arc::new(CutReports::default());
    h.reuse = Some(cuts.clone());
    let run = h.run(config(), vec![Echo::tool(), Hang::tool()], vec![AgentMessage::user("go")]);
    let cancel = h.cancel.clone();
    let sink = h.sink.clone();
    let task = tokio::spawn(run.run());
    while sink.committed.lock().unwrap().is_empty() {
        tokio::task::yield_now().await;
    }
    tokio::task::yield_now().await;
    cancel.cancel();
    let failure = task.await.unwrap().expect_err("aborted");
    assert!(matches!(failure.error, AgentError::Aborted));
    let reports = cuts.0.lock().unwrap().clone();
    assert!(reports.iter().any(|(_, calls)| calls == &["c1".to_owned(), "c2".to_owned()]), "{reports:?}");
}

/// A failed call's stored assistant turn gets its full command text back, so the model retries its own draft; a call that
/// succeeded keeps the stored marker.
#[tokio::test]
async fn a_failed_call_keeps_its_full_command_in_the_stored_turn_and_a_succeeded_one_its_marker() {
    let long = format!("{}{}", "a".repeat(400), "z".repeat(10_000));
    let h = Harness::new(vec![
        turn(vec![call("c1", "boom", json!({ "command": long })), call("c2", "echo", json!({ "command": long })), done(StopReason::ToolUse)]),
        turn(vec![text("ok"), done(StopReason::EndTurn)]),
    ]);
    let output = finish(h.run(config(), vec![Boom::tool(), Echo::tool()], vec![AgentMessage::user("go")])).await;
    let assistant = output.transcript.iter().find(|m| m.tool_calls().iter().any(|c| c.id == "c1")).expect("the assistant turn");
    let command = |id: &str| assistant.tool_calls().iter().find(|c| c.id == id).unwrap().arguments["command"].as_str().unwrap().to_owned();
    assert_eq!(command("c1"), long, "the failed call's draft is restored");
    assert!(command("c2").starts_with("[mixdog compacted command:"), "{}", command("c2"));
}

/// `postProcessCompleted` (`finalize.mjs:170-177`) runs per call in call order: a call's failure row and its cache write
/// come before the next call's, and an error call is not cached (`writeCaches` takes only a normal result, `:262-266`).
#[tokio::test]
async fn each_calls_failure_row_and_cache_write_come_in_call_order() {
    let mut h = Harness::new(vec![
        turn(vec![call("c1", "echo", json!({"n": 1})), call("c2", "agent", json!({})), call("c3", "echo", json!({"n": 3})), done(StopReason::ToolUse)]),
        turn(vec![text("ok"), done(StopReason::EndTurn)]),
    ]);
    let steps = Arc::new(Steps::default());
    h.reuse = Some(steps.clone());
    h.failures = Some(steps.clone());
    let mut agent = Echo(Echo::tool().spec().clone());
    agent.0.name = "agent".into();
    finish(h.run(config(), vec![Echo::tool(), Arc::new(ErrorText(agent.0))], vec![AgentMessage::user("go")])).await;
    assert_eq!(*steps.0.lock().unwrap(), ["stored c1", "failed agent", "stored c3"]);
}

/// `traceProviderSend` (`settleSendResult`): every completed send reports its iteration, the transcript's length then, and
/// from the second send on the time since the run's tool batch ended (on a still clock every span is 0).
#[tokio::test]
async fn every_completed_send_reports_its_loop_timing() {
    let mut h =
        Harness::new(vec![turn(vec![call("c1", "echo", json!({"n": 1})), done(StopReason::ToolUse)]), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let sends = Arc::new(Sends::default());
    h.failures = Some(sends.clone());
    finish(h.run(config(), vec![Echo::tool()], vec![AgentMessage::user("go")])).await;
    let sent = |iteration, tool_resume_ms, message_count| ProviderSend { iteration, send_ms: 0, pre_send_ms: 0, tool_resume_ms, message_count };
    assert_eq!(*sends.0.lock().unwrap(), [sent(1, None, 1), sent(2, Some(0), 3)]);
}

/// Node: a retry on the provider's own ladder stays inside `provider.send`; `beginIteration` and `sendProviderRequest` restart `iterT0` and `sendStartedAt`.
#[tokio::test]
async fn a_replayed_sends_loop_row_times_the_round_that_settled_it() {
    let clock = Arc::new(FixedClock(AtomicI64::new(1_000)));
    let mut schema = ProviderError::new(ErrorKind::ToolSchemaRejected, DeliveryState::Accepted);
    schema.status = Some(400);
    schema.message = "bad request".into();
    schema.rejected_tool = Some("echo".into());
    let mut h = Harness {
        clock: clock.clone(),
        ..Harness::new(vec![
            turn(vec![elapse(&clock, 3), Step::Fail(ProviderError::transport(TransportFault::Reset, DeliveryState::Ambiguous))]),
            turn(vec![elapse(&clock, 4), call("c1", "echo", json!({"n": 1})), done(StopReason::ToolUse)]),
            turn(vec![elapse(&clock, 6), Step::Fail(schema)]),
            turn(vec![elapse(&clock, 5), text("ok"), done(StopReason::EndTurn)]),
        ])
    };
    let sends = Arc::new(Sends::default());
    h.failures = Some(sends.clone());
    finish(h.run(config(), vec![Echo::tool()], vec![AgentMessage::user("go")])).await;
    assert_eq!(h.provider.requests().len(), 4);
    assert_eq!(
        *sends.0.lock().unwrap(),
        [
            // Both attempts of the first send, from the iteration's start.
            ProviderSend { iteration: 1, send_ms: 7, pre_send_ms: 0, tool_resume_ms: None, message_count: 1 },
            // The rebuilt round alone: it began when the refused one ended, 6 ms after the tool batch.
            ProviderSend { iteration: 2, send_ms: 5, pre_send_ms: 0, tool_resume_ms: Some(6), message_count: 3 },
        ]
    );
}
