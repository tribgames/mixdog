//! Compaction in the loop: markers, send pressure, overflow, attachments, prompt folds and expired history.

use super::*;

fn compact_marker(h: &Harness) -> Vec<CompactEvent> {
    h.observer.events().into_iter().filter_map(|e| if let RunEvent::Compact(c) = e { Some(c) } else { None }).collect()
}

fn send_pressures(h: &Harness) -> Vec<u64> {
    h.observer.events().into_iter().filter_map(|e| if let RunEvent::ContextPressure { used_tokens, .. } = e { Some(used_tokens) } else { None }).collect()
}

struct BigTool(ToolSpec);

#[async_trait]
impl Tool for BigTool {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    async fn call(&self, _ctx: &ToolContext, _args: JsonValue) -> ToolOutcome {
        Ok(ToolOutput { parts: vec![ToolPart::Text("g".repeat(30_000))], ..ToolOutput::default() })
    }
}

/// Migrates at the first boundary, before the loop has a settled request of its own.
struct MigrateMcp(AtomicU64);

#[async_trait::async_trait]
impl mixdog_agent::env::McpCatalog for MigrateMcp {
    async fn refresh(&self) {}

    async fn migrate(&self, messages: &[AgentMessage]) -> Result<Option<Vec<AgentMessage>>, String> {
        let boundary = self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        assert!(
            messages.iter().any(|m| m.role() == mixdog_core_api::domain::provider::Role::System),
            "the transcript the request is built from carries its system prompt"
        );
        Ok((boundary == 0).then(|| vec![system_message("migrated rules")]))
    }
}

/// Folds the prompt whenever a rewritten transcript asks, and counts how often it was asked.
#[derive(Default)]
struct FoldMcp {
    folds: AtomicU64,
}

impl FoldMcp {
    fn folds(&self) -> u64 {
        self.folds.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[async_trait::async_trait]
impl mixdog_agent::env::McpCatalog for FoldMcp {
    async fn refresh(&self) {}

    async fn fold_compacted(&self) -> Result<Option<Vec<AgentMessage>>, String> {
        let made = self.folds.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        Ok(Some(vec![system_message(&format!("folded rules {made}"))]))
    }
}

/// The store's history after a compaction another actor made: its summary, then the rows this run appended since that
/// compaction's snapshot, one of them with thinking signed over the history that left.
struct AppendedSince;

#[async_trait]
impl StoredHistory for AppendedSince {
    async fn reload(&self) -> Result<(Vec<AgentMessage>, u64), String> {
        let signed = json!({
            "role": "assistant", "content": "step",
            "thinkingBlocks": [{ "type": "thinking", "thinking": "t", "signature": "sig" }],
        });
        let signed = mixdog_agent::message_row::message_of_owned(signed).map_err(|(error, _)| error)?;
        Ok((vec![AgentMessage::user("compacted: go"), signed, AgentMessage::user("more")], 3))
    }
}

/// A cache owner that offers this run the rewrite of its expired history.
struct OwnsRewrite;

impl mixdog_core_api::domain::cache_tail::TailGate for OwnsRewrite {
    fn admit<'a>(
        &'a self,
        _: mixdog_core_api::domain::cache_tail::Admission<'a>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = mixdog_core_api::domain::cache_tail::Verdict> + Send + 'a>> {
        unreachable!("the scripted provider asks no gate")
    }
    fn settle(&self, _: &mixdog_core_api::domain::cache_tail::Permit, _: Option<mixdog_core_api::domain::cache_tail::Counters>) {}
    fn claim(&self, _: mixdog_core_api::domain::cache_tail::ColdRequest) -> mixdog_core_api::domain::cache_tail::Claim {
        mixdog_core_api::domain::cache_tail::Claim::Owner
    }
    fn resolve(&self, _: u64, _: mixdog_core_api::domain::cache_tail::Resolution) -> Option<mixdog_core_api::domain::cache_tail::Unreduced> {
        None
    }
    fn rebuilt(&self) -> u64 {
        2
    }
    fn snapshot(&self) -> Option<serde_json::Value> {
        None
    }
    fn generation(&self) -> u64 {
        2
    }
    fn wait_for(&self, _: u64) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        unreachable!("the run owns the rewrite")
    }
}

#[tokio::test]
async fn compaction_runs_at_the_request_boundary_and_resets_the_epoch() {
    let mut h = Harness::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    h.compactor = Some(Arc::new(Compactor100 { requests: Mutex::new(Vec::new()), ..Default::default() }));
    let mut cfg = config();
    cfg.compact = Some(CompactSettings { auto: true, context_window: Some(1_000), token_calibration: 1.0, ..CompactSettings::default() });
    // 11 messages × 100 estimated tokens + 0 reserve ≥ the 1,000-token trigger
    let mut messages: Vec<AgentMessage> = (0..10).map(|i| AgentMessage::user(format!("m{i}"))).collect();
    messages.push(AgentMessage::user("latest"));
    let output = finish(h.run(cfg, vec![], messages)).await;
    let compactor = h.compactor.as_ref().unwrap();
    assert_eq!(*compactor.requests.lock().unwrap(), [(11, CompactTrigger::Auto)]);
    assert_eq!(wire_dump(&h.provider.requests()[0]), ["User:[summary]", "User:latest"]);
    assert_eq!(output.iterations, 1);
    // The sink is told what the pass took out, as the compactor reported it (10 of 11 left).
    let replaced = h.sink.replaced.lock().unwrap();
    assert_eq!(replaced.len(), 1);
    assert_eq!(
        replaced[0].1,
        Rewrite { dropped_count: 10, dropped: Some(Dropped { message_ids: vec!["gone".into()], call_ids: vec!["call-gone".into()] }), compaction: true }
    );
    drop(replaced);
    let compact_events: Vec<_> = h
        .observer
        .events()
        .into_iter()
        .filter_map(|e| match e {
            RunEvent::Compact(c) => Some((c.status.changed(), c.before_messages, c.after_messages)),
            _ => None,
        })
        .collect();
    assert_eq!(compact_events, [(true, 11, 2)]);
}

/// What is typed while a compaction runs goes with the request right after it, behind what the compaction kept.
#[tokio::test]
async fn a_message_typed_during_a_compaction_goes_with_the_request_after_it() {
    let mut h = Harness::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    h.compactor = Some(Arc::new(Compactor100 { typed: Some((h.steer.clone(), "one more thing")), ..Default::default() }));
    let mut cfg = config();
    cfg.compact = Some(compact_settings());
    finish(h.run(cfg, vec![], eleven_messages())).await;
    assert_eq!(h.provider.requests().len(), 1);
    assert_eq!(wire_dump(&h.provider.requests()[0]), ["User:[summary]", "User:latest", "User:one more thing"]);
    assert_eq!(h.compactor.as_ref().unwrap().requests.lock().unwrap().len(), 1, "it asks for no second compaction");
}

/// The note of `messages` written, or being written, at rest by `compactor`.
fn written_at_rest(compactor: &Compactor100, messages: &[AgentMessage], provider: &str) {
    let point = mixdog_agent::compact::prep::SwapPoint {
        session: "t",
        messages,
        provider,
        model: "m",
        limits: mixdog_agent::compact::prep::PrepLimits { trigger_tokens: 100_000, overrun_tokens: 0 },
        by: compactor,
    };
    assert!(compactor.prep.as_ref().expect("a slot").idle(&point, &|| true));
}

/// A request a little past the trigger leaves as it is while its note is still being written; the first one past that room
/// waits for the note and carries it, with everything that came meanwhile.
#[tokio::test]
async fn a_request_leaves_past_the_trigger_while_the_summary_is_written() {
    let mut h = Harness::new(vec![turn(vec![call("c1", "echo", json!({})), done(StopReason::ToolUse)]), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let messages = eleven_messages();
    let held = Arc::new(tokio::sync::Notify::new());
    let compactor = Arc::new(Compactor100 { prep: Some(Arc::default()), held: Some(held.clone()), ..Default::default() });
    written_at_rest(&compactor, &messages[..10], h.provider.id().as_str());
    h.compactor = Some(compactor);
    let provider = h.provider.clone();
    tokio::spawn(async move {
        while provider.requests().is_empty() {
            tokio::task::yield_now().await;
        }
        held.notify_one();
    });
    let mut cfg = config();
    // The trigger is at 1,050 tokens and the room past it 105: 11 messages are in it, the 13 of the next request are not.
    cfg.compact = Some(CompactSettings { precompute: true, context_window: Some(1_050), model_window: Some(100_000), ..compact_settings() });
    let run = finish(h.run(cfg, vec![Echo::tool()], messages));
    tokio::time::timeout(Duration::from_secs(30), run).await.expect("the first request does not wait for the note it lets go on");
    let sent = h.provider.requests();
    assert_eq!(sent[0].messages.len(), 11);
    assert_eq!(wire_dump(&sent[1])[..2], ["User:HELD NOTE", "User:latest"]);
    assert_eq!(sent[1].messages.len(), 4, "the call made meanwhile and its result are kept");
    assert!(h.compactor.as_ref().unwrap().requests.lock().unwrap().is_empty(), "nothing is written again");
    assert_eq!(compact_marker(&h).len(), 1);
}

/// What was written in the background is swapped in at the trigger with no pass of its own; the compaction shows its record
/// only, no notice of where it came from.
#[tokio::test]
async fn a_swapped_in_background_summary_compacts_without_a_notice() {
    let mut h = Harness::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let messages = eleven_messages();
    let compactor = Arc::new(Compactor100 { prep: Some(Arc::default()), ..Default::default() });
    written_at_rest(&compactor, &messages[..10], h.provider.id().as_str());
    h.compactor = Some(compactor);
    let mut cfg = config();
    cfg.compact = Some(CompactSettings { precompute: true, ..compact_settings() });
    finish(h.run(cfg, vec![], messages)).await;
    assert!(h.compactor.as_ref().unwrap().requests.lock().unwrap().is_empty(), "the swap writes nothing of its own");
    assert_eq!(wire_dump(&h.provider.requests()[0]), ["User:HELD NOTE", "User:latest"]);
    assert_eq!(compact_marker(&h).iter().map(|c| c.status).collect::<Vec<_>>(), [CompactStatus::Compacted]);
    let notices: Vec<_> = h.observer.events().into_iter().filter(|e| matches!(e, RunEvent::Stage(Stage::Notice { .. } | Stage::CodedNotice { .. }))).collect();
    assert!(notices.is_empty(), "{notices:?}");
}

/// A compaction that reaches no model, with what was written ahead or without, leaves the conversation as it is: the turn goes on,
/// and its next requests pay for no other, but for those at the limit.
#[tokio::test]
async fn a_compaction_that_reaches_no_model_is_not_tried_again_on_every_request() {
    for (swaps, window, tried) in [(false, 10_000, 1), (true, 10_000, 1), (false, 1_400, 3)] {
        let step = |id: &str| turn(vec![call(id, "echo", json!({})), done(StopReason::ToolUse)]);
        let mut h = Harness::new(vec![step("c1"), step("c2"), step("c3"), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
        let messages = eleven_messages();
        let compactor = Arc::new(Compactor100 { prep: Some(Arc::default()), unreached: true, ..Default::default() });
        if swaps {
            written_at_rest(&compactor, &messages[..10], h.provider.id().as_str());
        }
        h.compactor = Some(compactor);
        let mut cfg = config();
        cfg.compact = Some(CompactSettings { precompute: true, context_window: Some(window), auto_limit: Some(1_000), ..compact_settings() });
        finish(h.run(cfg, vec![Echo::tool()], messages)).await;
        assert_eq!(h.provider.requests().iter().map(|sent| sent.messages.len()).collect::<Vec<_>>(), [11, 13, 15, 17]);
        assert_eq!(h.compactor.as_ref().unwrap().requests.lock().unwrap().len(), tried, "swaps={swaps} window={window}");
        assert!(compact_marker(&h).len() == tried && compact_marker(&h).iter().all(|c| c.status == CompactStatus::Failed));
    }
}

/// The merge a compaction left is started once the run has stored it, unless writing ahead is off.
#[tokio::test]
async fn a_stored_compaction_starts_the_merge_it_left() {
    for (merge_due, precompute) in [(true, true), (false, true), (true, false)] {
        let mut h = Harness::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
        let compactor = Arc::new(Compactor100 { prep: Some(Arc::default()), merge_due, ..Default::default() });
        h.compactor = Some(compactor.clone());
        let mut cfg = config();
        cfg.compact = Some(CompactSettings { precompute, ..compact_settings() });
        finish(h.run(cfg, vec![], eleven_messages())).await;
        assert_eq!(compactor.requests.lock().unwrap().len(), 1);
        assert_eq!(compactor.prep.as_ref().unwrap().holds(), merge_due && precompute, "{merge_due} {precompute}");
    }
}

/// What a swap that failed had already spent is booked once, with its own route, beside the pass that replaced it.
#[tokio::test]
async fn a_failed_swap_books_what_it_spent() {
    let mut h = Harness::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let messages = eleven_messages();
    let route = mixdog_agent::env::SummaryRouteUsed { step: "maintenance", provider: "p2".into(), model: "m2".into(), forked: false, stop: None };
    let spend = mixdog_agent::env::SummarySpend {
        usage: mixdog_core_api::domain::provider::Usage { input_tokens: 5, cache_read_tokens: 1000, ..Default::default() },
        input_excludes_cache: true,
        route: Some(route),
        fast: false,
        effort: None,
        response_model: None,
        cache_strategy: None,
        duration_ms: Some(5.0),
    };
    let compactor = Arc::new(Compactor100 { prep: Some(Arc::default()), swap_spends: Some(spend.clone()), ..Default::default() });
    written_at_rest(&compactor, &messages[..10], h.provider.id().as_str());
    h.compactor = Some(compactor);
    let mut cfg = config();
    cfg.compact = Some(CompactSettings { precompute: true, ..compact_settings() });
    let output = finish(h.run(cfg, vec![], messages)).await;
    assert_eq!(h.compactor.as_ref().unwrap().requests.lock().unwrap().len(), 1, "the pass writes its own");
    assert_eq!(output.summaries, [spend]);
    let booked = h.observer.events().into_iter().filter(|e| matches!(e, RunEvent::CompactUsage { .. })).count();
    assert_eq!(booked, 1);
}

/// The summary may be sent by another adapter than the conversation's (a Maintainer route): its usage is reported with
/// the convention of the adapter that sent it, whichever way the conversation's own adapter reads its input, and with the
/// summary request's time, which the session's speed divides its output by.
#[tokio::test]
async fn a_summary_sent_by_another_adapter_reports_its_usage_by_that_adapters_convention() {
    for excludes in [true, false] {
        let mut h = Harness::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
        let usage = mixdog_core_api::domain::provider::Usage { input_tokens: 5, cache_read_tokens: 1000, ..Default::default() };
        h.compactor = Some(Arc::new(Compactor100 { summary_ms: Some(5.0), summary_usage: Some((usage, excludes)), ..Default::default() }));
        let mut cfg = config();
        cfg.compact = Some(compact_settings());
        finish(h.run(cfg, vec![], eleven_messages())).await;
        let reported: Vec<(bool, u64)> = h
            .observer
            .events()
            .into_iter()
            .filter_map(|e| match e {
                RunEvent::CompactUsage { input_excludes_cache, request_ms, .. } => Some((input_excludes_cache, request_ms)),
                _ => None,
            })
            .collect();
        assert_eq!(reported, [(excludes, 5)]);
    }
}

/// A summary may run on another route under another cache policy: the run keeps its spend, with that route, apart from
/// the chat requests, and the aggregate still holds both.
#[tokio::test]
async fn a_summarys_spend_is_kept_apart_from_the_chat_usage_with_the_route_that_wrote_it() {
    use mixdog_core_api::domain::provider::Usage;
    let chat = Usage { input_tokens: 7, output_tokens: 3, cache_read_tokens: 900, ..Default::default() };
    let mut h = Harness::new(vec![turn(vec![Step::Event(StreamEvent::Usage(chat.clone())), text("ok"), done(StopReason::EndTurn)])]);
    let summary = Usage { input_tokens: 5_000, output_tokens: 400, ..Default::default() };
    let route =
        mixdog_agent::env::SummaryRouteUsed { step: "maintenance", provider: "anthropic-oauth".into(), model: "small".into(), forked: false, stop: None };
    h.compactor = Some(Arc::new(Compactor100 {
        summary_ms: Some(5.0),
        summary_usage: Some((summary.clone(), true)),
        summary_route: Some(route.clone()),
        ..Default::default()
    }));
    let mut cfg = config();
    cfg.compact = Some(compact_settings());
    let output = finish(h.run(cfg, vec![], eleven_messages())).await;
    assert_eq!(output.summaries.iter().map(|s| (s.usage.clone(), s.route.clone(), s.input_excludes_cache)).collect::<Vec<_>>(), [(summary, Some(route), true)]);
    let tokens = |u: &Usage| (u.input_tokens, u.output_tokens, u.cache_read_tokens, u.cache_write_tokens);
    assert_eq!(tokens(&output.chat_usage), (7, 3, 900, 0));
    assert_eq!(tokens(&output.usage), (7 + 5_000, 3 + 400, 900, 0));
}

/// `shouldCompactForSession` on a session marked `contextPressureUnanchoredAfterRestart`: neither its reading (1 200) nor
/// the estimate (11 × 100) over the trigger arms a proactive pass before a provider send re-anchors it.
#[tokio::test]
async fn an_unanchored_sessions_pressure_arms_no_proactive_pass() {
    for reading in [Some(1_200), None] {
        let mut h = Harness::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
        h.compactor = Some(Arc::new(Compactor100 { session_reading: reading, session_unanchored: true, ..Default::default() }));
        let mut cfg = config();
        cfg.compact = Some(compact_settings());
        finish(h.run(cfg, vec![], eleven_messages())).await;
        assert!(compact_marker(&h).is_empty(), "{reading:?}");
        assert_eq!(h.provider.requests()[0].messages.len(), 11, "{reading:?}");
        if let Some(reading) = reading {
            assert_eq!(send_pressures(&h), [reading]);
        }
    }
}

/// `shouldCompactForSession`: a one-shot policy (a reserve at the trigger) that already took its pass arms no more.
#[tokio::test]
async fn a_consumed_single_shot_policy_arms_no_proactive_pass() {
    for consumed in [false, true] {
        let mut h = Harness::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
        h.compactor = Some(Arc::new(Compactor100 { session_single_shot_consumed: consumed, ..Default::default() }));
        let mut cfg = config();
        cfg.compact = Some(CompactSettings { configured_reserve_tokens: 2_000, ..compact_settings() });
        finish(h.run(cfg, vec![], eleven_messages())).await;
        assert_eq!(compact_marker(&h).is_empty(), consumed, "{consumed}");
    }
}

/// `providerReadingBelowTrigger`: a transcript the provider measured under the trigger and nothing was appended to is not
/// compacted on the estimate (11 × 100) of the same transcript; one message more is.
#[tokio::test]
async fn a_provider_reading_below_the_trigger_outranks_the_estimate_of_the_same_transcript() {
    for count in [11, 10] {
        let mut h = Harness::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
        h.compactor = Some(Arc::new(Compactor100 { session_last_reading: Some((500, count)), ..Default::default() }));
        let mut cfg = config();
        cfg.compact = Some(compact_settings());
        finish(h.run(cfg, vec![], eleven_messages())).await;
        assert_eq!(compact_marker(&h).is_empty(), count == 11, "{count}");
    }
}

#[tokio::test]
async fn a_calls_usage_event_carries_what_nodes_usage_delta_needs() {
    let reported = mixdog_core_api::domain::provider::Usage {
        input_tokens: 120,
        output_tokens: 30,
        raw: Some(json!({ "output_tokens_details": { "reasoning_tokens": 9 } })),
        ..Default::default()
    };
    let h = Harness::new(vec![
        turn(vec![Step::Event(StreamEvent::Usage(reported)), call("c1", "echo", json!({})), call("c2", "echo", json!({})), done(StopReason::ToolUse)]),
        turn(vec![
            Step::Event(StreamEvent::Usage(mixdog_core_api::domain::provider::Usage { input_tokens: 5, ..Default::default() })),
            text("ok"),
            done(StopReason::EndTurn),
        ]),
    ]);
    finish(h.run(config(), vec![Echo::tool()], vec![AgentMessage::user("go")])).await;
    let deltas: Vec<UsageDelta> =
        h.observer.events().into_iter().filter_map(|e| if let RunEvent::Usage { delta, .. } = e { Some(delta) } else { None }).collect();
    assert_eq!(deltas.len(), 2);
    assert_eq!((deltas[0].delta_tool_calls, deltas[0].delta_prompt), (2, 120));
    assert_eq!(deltas[0].requested_model, deltas[0].model);
    // The raw provider usage names the reasoning tokens; a reply that names none reports none.
    assert_eq!((deltas[0].reasoning_tokens, deltas[0].reasoning_tokens_complete), (Some(9), true));
    assert_eq!((deltas[1].reasoning_tokens, deltas[1].reasoning_tokens_complete), (None, false));
    assert_eq!(deltas[1].delta_tool_calls, 0);
    let sent: Vec<&str> = deltas[0].send_tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(sent, ["echo"]);
}

#[tokio::test]
async fn a_usage_event_reports_the_ledgers_time_and_each_reasoning_figure_as_nodes_does() {
    let usage = |reasoning, raw| mixdog_core_api::domain::provider::Usage { input_tokens: 10, reasoning_tokens: reasoning, raw, ..Default::default() };
    let timed = |ms| Step::Event(StreamEvent::Completed { stop: Some(StopReason::ToolUse), pricing_model: None, request_ms: Some(ms) });
    let h = Harness::new(vec![
        // A reported zero stays 0 and wins over the raw usage; the ledger's time is used.
        turn(vec![Step::Event(StreamEvent::Usage(usage(Some(0), Some(json!({ "thinking_tokens": 7 }))))), call("c1", "echo", json!({})), timed(750)]),
        // A missing figure falls back to the raw usage; an untimed send falls back to the loop's clock.
        turn(vec![
            Step::Event(StreamEvent::Usage(usage(None, Some(json!({ "thoughtsTokenCount": 4 }))))),
            call("c2", "echo", json!({})),
            done(StopReason::ToolUse),
        ]),
        // A reported figure is a count even when 0, so none and a raw zero differ from missing.
        turn(vec![Step::Event(StreamEvent::Usage(usage(None, Some(json!({ "thinking_tokens": 0 }))))), text("ok"), done(StopReason::EndTurn)]),
    ]);
    finish(h.run(config(), vec![Echo::tool()], vec![AgentMessage::user("go")])).await;
    let deltas: Vec<UsageDelta> =
        h.observer.events().into_iter().filter_map(|e| if let RunEvent::Usage { delta, .. } = e { Some(delta) } else { None }).collect();
    assert_eq!(deltas.len(), 3);
    assert_eq!((deltas[0].reasoning_tokens, deltas[0].reasoning_tokens_complete, deltas[0].request_ms), (Some(0), true, 750));
    assert_eq!((deltas[1].reasoning_tokens, deltas[1].reasoning_tokens_complete, deltas[1].request_ms), (Some(4), true, 0));
    assert_eq!((deltas[2].reasoning_tokens, deltas[2].reasoning_tokens_complete), (Some(0), true));
}

#[tokio::test]
async fn a_context_overflow_compacts_reactively_and_replays_once() {
    let mut h = Harness::new(vec![
        Attempt::Reject(ProviderError::new(ErrorKind::ContextOverflow, DeliveryState::Accepted)),
        turn(vec![text("ok"), done(StopReason::EndTurn)]),
    ]);
    h.compactor = Some(Arc::new(Compactor100 { requests: Mutex::new(Vec::new()), ..Default::default() }));
    let mut cfg = config();
    cfg.compact = Some(CompactSettings { auto: true, context_window: Some(100_000), token_calibration: 1.0, ..CompactSettings::default() });
    let messages = vec![AgentMessage::user("a"), AgentMessage::assistant("b", Vec::new()), AgentMessage::user("c")];
    let output = finish(h.run(cfg, vec![], messages)).await;
    assert_eq!(output.response.content, "ok");
    let compactor = h.compactor.as_ref().unwrap();
    assert_eq!(*compactor.requests.lock().unwrap(), [(3, CompactTrigger::Reactive)]);
    assert_eq!(wire_dump(&h.provider.requests()[1]), ["User:[summary]", "User:c"]);
}

#[tokio::test]
async fn non_acp_agent_keeps_its_quiet_retry_after_a_reactive_summary_failure() {
    let mut h = Harness::new(vec![
        Attempt::Reject(ProviderError::new(ErrorKind::ContextOverflow, DeliveryState::NotSent)),
        turn(vec![text("ok"), done(StopReason::EndTurn)]),
    ]);
    h.compactor = Some(Arc::new(Compactor100 { fail: true, ..Default::default() }));
    let mut cfg = config();
    cfg.agent_mode = true;
    cfg.compact = Some(CompactSettings { auto: true, context_window: Some(100_000), ..CompactSettings::default() });
    let output = finish(h.run(cfg, vec![], vec![AgentMessage::user("go")])).await;
    assert_eq!(output.response.content, "ok");
    assert_eq!(h.provider.requests().len(), 2);
    assert_eq!(*h.compactor.as_ref().unwrap().requests.lock().unwrap(), [(1, CompactTrigger::Reactive)]);
}

#[tokio::test]
async fn a_compacted_context_does_not_reuse_the_old_prompt_on_an_overflow_retry() {
    let mut h = Harness::new(vec![
        Attempt::Reject(ProviderError::new(ErrorKind::ContextOverflow, DeliveryState::Accepted)),
        turn(vec![text("ok"), done(StopReason::EndTurn)]),
    ]);
    h.compactor = Some(Arc::new(Compactor100::default()));
    let mut cfg = config();
    cfg.compact = Some(CompactSettings { last_context_tokens: Some(777), ..compact_settings() });
    finish(h.run(cfg, vec![], eleven_messages())).await;
    let events = compact_marker(&h);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].before_tokens, 777);
    assert_eq!(events[1].trigger, CompactTrigger::Reactive);
    assert_eq!(events[1].before_tokens, events[1].pressure_tokens);
    assert_eq!(events[1].before_tokens, 1_000);
}

#[tokio::test]
async fn an_oversized_result_is_stored_and_replaced_by_a_pointer_in_the_transcript() {
    let mut h = Harness::new(vec![turn(vec![call("c1", "grep", json!({})), done(StopReason::ToolUse)]), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let mut spec = Echo::tool().spec().clone();
    spec.name = "grep".into();
    let artifacts = Arc::new(Artifacts(Mutex::new(Vec::new())));
    let reuse = Arc::new(Stored::default());
    h.reuse = Some(reuse.clone());
    let mut run = h.run(config(), vec![Arc::new(BigTool(spec))], vec![AgentMessage::user("go")]);
    run.set_artifact_store(artifacts.clone());
    let output = finish(run).await;
    let result = output.transcript[2].text();
    assert!(result.starts_with("[tool output offloaded: grep → /art/r.txt (29 KB, 1 lines)]"), "{}", &result[..80]);
    assert_eq!(artifacts.0.lock().unwrap()[0].len(), 30_000);
    assert!(reuse.0.lock().unwrap().is_empty(), "the transcript preview is not a full result");
}
/// `preflightAttachments` runs before every send whether or not automatic compaction is on, and
/// its rewrite is the transcript a retried turn starts from (issue #150).
#[tokio::test]
async fn the_attachment_preflight_rewrites_the_transcript_with_compaction_off() {
    let mut h = Harness::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    h.compactor = Some(Arc::new(Compactor100 { preflight: true, ..Default::default() }));
    let mut cfg = config();
    cfg.compact = None;
    // A continuation anchored on the inline prefix: the rewrite must not be skipped by it.
    cfg.options.provider_state = Some(mixdog_core_api::domain::provider::ProviderState::default());
    let output = finish(h.run(cfg, vec![], vec![AgentMessage::user("attached")])).await;
    let request = &h.provider.requests()[0];
    assert_eq!(request.options.provider_state, None, "preflight clears the continuation");
    assert_eq!(output.provider_state, None);
    assert!(request.messages.iter().any(|m| m.content == Content::Text("referenced".into())));
    assert!(!request.messages.iter().any(|m| m.content == Content::Text("attached".into())));
    assert_eq!(output.transcript[0].message.content, Content::Text("referenced".into()));
    let replaced = h.sink.replaced.lock().unwrap();
    assert_eq!(replaced.len(), 1, "the rewrite is persisted once");
    assert_eq!(replaced[0].0[0].message.content, Content::Text("referenced".into()));
    assert_eq!(replaced[0].1, Rewrite::default());
}

fn too_large(code: &str, message: &str) -> Attempt {
    let mut error = ProviderError::new(ErrorKind::RequestTooLarge, DeliveryState::Accepted);
    (error.code, error.message) = (Some(code.into()), message.into());
    Attempt::Reject(error)
}

/// A gateway that takes less than the provider behind it: the request goes again without the old media, once.
#[tokio::test]
async fn a_request_refused_for_its_size_is_sent_again_smaller_once() {
    let refusal = || too_large("request_too_large", "Request exceeds the maximum size");
    let of_the_count = too_large("invalid_request_error", "messages: too much media: 0 document pages + 101 images > 100");
    let ok = || turn(vec![text("ok"), done(StopReason::EndTurn)]);
    for refused in [refusal(), of_the_count] {
        let mut h = Harness::new(vec![refused, ok()]);
        h.compactor = Some(Arc::new(Compactor100 { shrinks: true, ..Default::default() }));
        let output = finish(h.run(config(), vec![], vec![AgentMessage::user("attached")])).await;
        assert_eq!(output.response.content, "ok");
        assert_eq!(h.provider.requests().iter().map(|request| wire_dump(request)).collect::<Vec<_>>(), [["User:attached"], ["User:referenced"]]);
    }

    let mut h = Harness::new(vec![refusal(), refusal(), ok()]);
    h.compactor = Some(Arc::new(Compactor100 { shrinks: true, ..Default::default() }));
    let failure = h.run(config(), vec![], vec![AgentMessage::user("attached")]).run().await.expect_err("refused twice");
    assert!(matches!(&failure.error, AgentError::Provider(error) if error.kind == ErrorKind::RequestTooLarge), "{}", failure.error);
    assert_eq!(h.provider.requests().len(), 2);
}

/// A sub-agent's compaction failed quietly, or none runs: a request over the media its route takes goes without the old media.
#[tokio::test]
async fn media_over_the_limit_is_taken_out_when_no_compaction_answers_it() {
    let settings = CompactSettings { auto: true, context_window: Some(100_000), token_calibration: 1.0, ..CompactSettings::default() };
    let quiet = RunConfig { agent_mode: true, compact: Some(settings), ..config() };
    for (cfg, passes) in [(quiet, 1), (RunConfig { compact: None, ..config() }, 0)] {
        let mut h = Harness::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
        let compactor = Arc::new(Compactor100 { request_media: true, fail: true, shrinks: true, ..Default::default() });
        h.compactor = Some(compactor.clone());
        finish(h.run(cfg, vec![], vec![AgentMessage::user("attached")])).await;
        assert_eq!(compactor.requests.lock().unwrap().len(), passes);
        assert_eq!(wire_dump(&h.provider.requests()[0]), ["User:referenced"]);
    }
}

#[tokio::test]
async fn a_size_refusal_nothing_can_be_taken_out_for_is_told_at_once() {
    let cases = [
        (too_large("request_too_large", "Request exceeds the maximum size"), false),
        (too_large("image_too_large", "Payload too large"), true),
        (too_large("413", "messages.3: image exceeds 5 MB maximum"), true),
        (too_large("request_too_large", "Cursor resource_exhausted: tool catalog exceeds the size limit"), true),
        (too_large("string_above_max_length", "too long"), true),
    ];
    for (refusal, shrinks) in cases {
        let mut h = Harness::new(vec![refusal, turn(vec![text("ok"), done(StopReason::EndTurn)])]);
        h.compactor = Some(Arc::new(Compactor100 { shrinks, ..Default::default() }));
        h.run(config(), vec![], vec![AgentMessage::user("attached")]).run().await.expect_err("refused");
        assert_eq!(h.provider.requests().len(), 1);
    }
}

/// An attachment a settled send carried inline that the preflight moves to a reference later (a newer attachment passed a
/// request limit) is a rewrite the prefix guard is told of: the turn is sent with the reference, and without the thinking that
/// was signed over the attachment.
#[tokio::test]
async fn an_attachment_referenced_after_it_was_sent_inline_is_sent() {
    let first = Harness::new(vec![turn(vec![text("seen"), done(StopReason::EndTurn)])]);
    let settled = finish(first.run(config(), vec![], vec![AgentMessage::user("attached")])).await;
    let mut h = Harness::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    h.compactor = Some(Arc::new(Compactor100 { preflight: true, ..Default::default() }));
    let mut messages = settled.transcript;
    let mut seen = AgentMessage::assistant("seen", Vec::new());
    seen.message.thinking_blocks = Some(json!([{ "type": "thinking", "thinking": "t", "signature": "sig" }]));
    messages.push(seen);
    messages.push(AgentMessage::user("another"));
    let carry = RunCarry { prefix_guard: settled.carry.prefix_guard, ..RunCarry::default() };
    let run =
        Run::new(h.run_env(), h.cancel.clone(), h.provider.clone(), ToolSet::with_builtins(Vec::new(), Vec::new()), h.tool_env(), config(), messages, carry);
    let output = finish(run).await;
    assert_eq!(output.response.content, "ok");
    assert_eq!(wire_dump(&h.provider.requests()[0]), ["User:referenced", "Assistant:seen", "User:another"]);
    assert!(h.provider.requests()[0].messages.iter().all(|message| message.thinking_blocks.is_none()));
}

/// Media pressure compacts without requiring the transcript to shrink.
#[tokio::test]
async fn request_media_arms_a_compaction_that_need_not_reduce() {
    let mut h = Harness::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    h.compactor = Some(Arc::new(Compactor100 { request_media: true, ..Default::default() }));
    let mut cfg = config();
    cfg.compact = Some(CompactSettings { auto: true, context_window: Some(100_000), token_calibration: 1.0, ..CompactSettings::default() });
    // Two messages: reduces would refuse, but media pressure skips that check.
    let messages = vec![AgentMessage::user("a"), AgentMessage::user("b")];
    finish(h.run(cfg, vec![], messages)).await;
    assert_eq!(*h.compactor.as_ref().unwrap().requests.lock().unwrap(), [(2, CompactTrigger::Auto)]);
}

/// `migrateToolExposureAtBoundary` runs at every request boundary (`request-boundary.mjs:67`); a migration replaces the
/// working transcript's system prompt, and the provider state of the old surface is not sent again.
#[tokio::test]
async fn the_exposure_migration_runs_at_every_request_boundary() {
    let mut h = Harness::new(vec![turn(vec![call("c1", "echo", json!({})), done(StopReason::ToolUse)]), turn(vec![text("done"), done(StopReason::EndTurn)])]);
    let boundaries = Arc::new(MigrateMcp(AtomicU64::new(0)));
    h.mcp = Some(boundaries.clone());
    finish(h.run(config(), vec![Echo::tool()], vec![system_message("old rules"), AgentMessage::user("go")])).await;
    assert_eq!(boundaries.0.load(std::sync::atomic::Ordering::SeqCst), 2);
    let sent = h.provider.requests();
    let first_system = |request: &mixdog_core_api::domain::provider::ModelRequest| {
        request.messages.iter().find(|m| m.role == mixdog_core_api::domain::provider::Role::System).map(|m| format!("{:?}", m.content))
    };
    assert!(first_system(&sent[0]).unwrap().contains("migrated rules"), "the first request is built from the migrated prompt");
    assert!(first_system(&sent[1]).unwrap().contains("migrated rules"));
}

/// The prompt fold a compaction owes lands in the request that follows the compaction, which writes the conversation anew
/// anyway: that request carries the rebuilt system text with the compacted history, the fold is asked for once, and the
/// turn's next request keeps every message the folded one sent.
#[tokio::test]
async fn a_compactions_prompt_fold_lands_in_the_request_that_follows_it() {
    let mut h = Harness::new(vec![turn(vec![call("c1", "echo", json!({})), done(StopReason::ToolUse)]), turn(vec![text("done"), done(StopReason::EndTurn)])]);
    h.compactor = Some(Arc::new(Compactor100::default()));
    let folds = Arc::new(FoldMcp::default());
    h.mcp = Some(folds.clone());
    let mut cfg = config();
    cfg.compact = Some(compact_settings());
    let mut messages = vec![system_message("old rules")];
    messages.extend(eleven_messages());
    finish(h.run(cfg, vec![Echo::tool()], messages)).await;
    assert_eq!(compact_marker(&h).len(), 1, "one compaction, before the turn's first request");
    assert_eq!(folds.folds(), 1, "one fold, with the compaction");
    let sent = h.provider.requests();
    assert_eq!(sent.len(), 2);
    assert_eq!(wire_dump(&sent[0]), ["System:folded rules 1", "User:[summary]", "User:latest"], "the compacted history goes out under the folded prompt");
    let (first, second) = (wire_dump(&sent[0]), wire_dump(&sent[1]));
    assert_eq!(second[..first.len()], first[..], "the next request keeps what the folded one sent");
}

/// A fold that fails after the compaction was adopted fails the turn with the compaction's own record out: the rewrite
/// reached the store, and the pass ended as a changed one, which is what the session counts the compaction and resets
/// its reading by.
#[tokio::test]
async fn a_fold_that_fails_after_a_compaction_leaves_the_compactions_record() {
    let mut h = Harness::new(vec![turn(vec![text("never"), done(StopReason::EndTurn)])]);
    h.compactor = Some(Arc::new(Compactor100::default()));
    h.mcp = Some(Arc::new(FailingFoldMcp));
    let mut cfg = config();
    cfg.compact = Some(compact_settings());
    let mut messages = vec![system_message("old rules")];
    messages.extend(eleven_messages());
    let failure = h.run(cfg, vec![Echo::tool()], messages).run().await.expect_err("the fold failed");
    assert!(matches!(&failure.error, AgentError::RequestTools(text) if text.contains("could not be composed")), "{:?}", failure.error);
    assert!(h.provider.requests().is_empty(), "nothing is sent under the prompt the fold did not rebuild");
    let replaced = h.sink.replaced.lock().unwrap();
    assert_eq!(replaced.iter().filter(|(_, rewrite)| rewrite.compaction).count(), 1, "the compacted history is the store's");
    let events = h.observer.events();
    let ended_changed =
        |event: &RunEvent| matches!(event, RunEvent::CompactPass(pass) if matches!(pass.stage, mixdog_agent::env::PassStage::Done { changed: true, .. }));
    assert_eq!(events.iter().filter(|event| ended_changed(event)).count(), 1, "the pass ends as a changed one");
    let marked = compact_marker(&h);
    assert_eq!(marked.len(), 1);
    assert!(matches!(marked[0].status, mixdog_agent::env::CompactStatus::Compacted));
}

/// A compaction whose save failed ends the turn: the store still holds the old history under the old prompt, so no fold is
/// asked for, and the compacted transcript, which may lack what only a rebuilt prompt says, is not sent under the old one.
#[tokio::test]
async fn a_compaction_the_store_did_not_take_ends_the_turn() {
    let mut h = Harness::new(vec![turn(vec![text("never"), done(StopReason::EndTurn)])]);
    h.compactor = Some(Arc::new(Compactor100 { keeps_system: true, ..Default::default() }));
    let folds = Arc::new(FoldMcp::default());
    h.mcp = Some(folds.clone());
    h.sink.unstored.store(true, Ordering::Relaxed);
    let mut cfg = config();
    cfg.compact = Some(compact_settings());
    let mut messages = vec![system_message("old rules")];
    messages.extend(eleven_messages());
    let failure = h.run(cfg, vec![Echo::tool()], messages).run().await.expect_err("the save failed");
    assert!(matches!(&failure.error, AgentError::RequestTools(text) if text.contains("could not be saved")), "{:?}", failure.error);
    assert_eq!(compact_marker(&h).len(), 1);
    assert_eq!(folds.folds(), 0, "no fold is asked for on a history the store does not hold");
    assert!(h.provider.requests().is_empty());
}

/// A stale request reloads a history compacted elsewhere, inside the send loop. The request that follows carries that
/// compaction's fold, asked for once, and none of the thinking the appended rows held under the old history; the
/// unbound rows are written, as a silent rewrite and no compaction.
#[tokio::test]
async fn a_reloaded_history_is_sent_folded_with_the_thinking_of_its_appended_rows_unbound() {
    use mixdog_core_api::domain::cache_tail::{TailGateHandle, TailRefusal};
    let mut h = Harness::new(vec![Attempt::Reject(ProviderError::tail_refused(TailRefusal::Stale)), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let folds = Arc::new(FoldMcp::default());
    h.mcp = Some(folds.clone());
    let mut config = config();
    config.options.tail_gate = Some(TailGateHandle(Arc::new(NoBook)));
    config.options.tail_generation = Some(1);
    config.history = Some(Arc::new(AppendedSince));
    finish(h.run(config, vec![Echo::tool()], vec![system_message("old rules"), AgentMessage::user("go")])).await;
    assert_eq!(folds.folds(), 1, "one fold, with the reloaded history");
    let sent = h.provider.requests();
    assert_eq!(wire_dump(&sent[0])[0], "System:old rules");
    assert_eq!(wire_dump(&sent[1]), ["System:folded rules 1", "User:compacted: go", "Assistant:step", "User:more"]);
    assert!(sent[1].messages.iter().all(|message| message.thinking_blocks.is_none()), "no thinking signed over the history that left");
    let replaced = h.sink.replaced.lock().unwrap();
    assert_eq!(replaced.len(), 1, "the unbound rows are stored");
    assert!(!replaced[0].1.compaction, "as a silent rewrite: the compaction is the other actor's");
    assert!(replaced[0].0.iter().all(|message| message.message.thinking_blocks.is_none()));
}

/// The rewrite of an expired history is made inside the send loop for a delegated agent session: its fold lands in the
/// request that follows it, once.
#[tokio::test]
async fn the_rewrite_of_an_expired_history_is_sent_under_its_fold() {
    use mixdog_core_api::domain::cache_tail::{Cold, ColdRequest, TailGateHandle, TailRefusal};
    let expired = TailRefusal::Rebuild(ColdRequest { ticket: 1, cold: Cold::Expired });
    let mut h = Harness::new(vec![Attempt::Reject(ProviderError::tail_refused(expired)), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    h.compactor = Some(Arc::new(Compactor100::default()));
    let folds = Arc::new(FoldMcp::default());
    h.mcp = Some(folds.clone());
    let mut cfg = config();
    cfg.compact = Some(CompactSettings { agent_owner: true, ..compact_settings() });
    cfg.options.tail_gate = Some(TailGateHandle(Arc::new(OwnsRewrite)));
    cfg.options.tail_generation = Some(1);
    let messages = vec![system_message("old rules"), AgentMessage::user("m0"), AgentMessage::user("m1"), AgentMessage::user("latest")];
    finish(h.run(cfg, vec![Echo::tool()], messages)).await;
    assert_eq!(compact_marker(&h).len(), 1, "one compaction, after the refused request");
    assert_eq!(folds.folds(), 1, "one fold, with it");
    let sent = h.provider.requests();
    assert_eq!(wire_dump(&sent[0])[0], "System:old rules", "the refused request was built before the rewrite");
    assert_eq!(wire_dump(&sent[1])[..2], ["System:folded rules 1", "User:[summary]"]);
}

/// A worker turn whose compactor fails keeps the compaction cause on its background task error (never the bare `"Compact failed."`).
#[tokio::test]
async fn a_worker_turn_whose_compactor_fails_keeps_the_cause_on_the_task() {
    use mixdog_agent::agent_tool::board::{JobBoard, JobMeta, JobOwner, NewJob};
    use mixdog_agent::agent_tool::error_text::PresentedErrorText;
    use mixdog_agent::agent_tool::flow::early::EarlyNotice;
    use mixdog_agent::agent_tool::flow::reconcile::JobHandle;
    use mixdog_agent::agent_tool::flow::seams::{
        AssistantText, OwnerNotify, ReviewHandle, StoppedShellJobs, SubagentEvents, TurnError, TurnKind, TurnRequest, TurnResult, TurnReviews, TurnSessions,
        WorkerInbox,
    };
    use mixdog_agent::agent_tool::flow::turn::{TurnPlan, TurnRunner};
    use mixdog_agent::agent_tool::flow::worker_turns::{Claim, TurnOwner};
    use mixdog_agent::agent_tool::scope::Scope;

    struct FailingCompactor(&'static str);
    #[async_trait]
    impl Compactor for FailingCompactor {
        fn estimate_tokens(&self, messages: &[AgentMessage]) -> u64 {
            messages.len() as u64 * 100
        }
        async fn reduces(&self, request: &CompactRequest<'_>) -> bool {
            request.messages.len() > 2
        }
        async fn compact(&self, _: CompactRequest<'_>) -> Result<CompactOutput, CompactError> {
            Err(CompactError::Failed(self.0.into()))
        }
    }

    struct ScriptedWorkerTurn(&'static str);
    #[async_trait]
    impl TurnSessions for ScriptedWorkerTurn {
        async fn message_count(&self, _: &str) -> usize {
            0
        }
        async fn assistant_texts(&self, _: &str, _: usize) -> Vec<AssistantText> {
            Vec::new()
        }
        fn take_stopped_shell_jobs(&self, _: &str) -> StoppedShellJobs {
            StoppedShellJobs::default()
        }
        async fn run_turn(&self, _: TurnRequest) -> Result<TurnResult, TurnError> {
            let mut h = Harness::new(vec![]);
            h.real_compactor = Some(Arc::new(FailingCompactor(self.0)));
            let mut cfg = config();
            cfg.compact = Some(compact_settings());
            match h.run(cfg, vec![], eleven_messages()).run().await {
                Ok(_) => unreachable!("compactor always fails"),
                Err(failure) => Err(TurnError::new(failure.error.to_string())),
            }
        }
        fn unload_runtime(&self, _: &str, _: &str) {}
    }

    struct NoOwner;
    impl TurnOwner for NoOwner {
        fn claim(&self, _: &str, _: Option<Arc<JobHandle>>) -> Claim {
            Claim::custom("sub-1".into(), Box::new(|_| {}))
        }
        fn observe(&self, _: &str) -> bool {
            true
        }
    }
    struct NoReview;
    impl ReviewHandle for NoReview {
        fn complete(&self, _: Vec<String>) {}
    }
    impl TurnReviews for NoReview {
        fn begin(&self, _: &str, _: &str, _: &str, _: &str) -> Box<dyn ReviewHandle> {
            Box::new(NoReview)
        }
    }
    struct NoEvents;
    impl SubagentEvents for NoEvents {
        fn start(&self, _: &str, _: &str, _: &str) {}
        fn stop(&self, _: &str, _: &str, _: &str, _: &str) {}
    }
    struct NoInbox;
    impl WorkerInbox for NoInbox {
        fn enqueue_completion(&self, _: &str, _: &str, _: &serde_json::Value) -> bool {
            false
        }
    }
    struct NoNotify;
    impl OwnerNotify for NoNotify {
        fn notify(&self, _: &str, _: &str, _: &serde_json::Value) -> bool {
            false
        }
    }

    let cause = "summary route returned HTTP 502 upstream";
    let clock: Arc<dyn Clock> = Arc::new(FixedClock(AtomicI64::new(1_700_000_000_000)));
    let board = JobBoard::new(clock.clone(), None, None);
    board.set_error_text(Arc::new(PresentedErrorText));
    let task_id = board
        .register(NewJob {
            task_id: Some("task_compact_fail".into()),
            operation: "spawn".into(),
            owner: JobOwner { caller_session_id: Some("lead".into()), owner_session_id: Some("lead".into()), host_pid: None },
            meta: JobMeta { tag: Some("w1".into()), session_id: Some("sess_w1".into()), agent: Some("worker".into()), ..JobMeta::default() },
            ..NewJob::default()
        })
        .unwrap();
    let job = Arc::new(JobHandle::new(board.clone(), task_id.clone(), "spawn".into(), None));
    let runner = TurnRunner::new(
        Arc::new(ScriptedWorkerTurn(cause)),
        Arc::new(NoOwner),
        Arc::new(NoReview),
        Arc::new(NoEvents),
        Arc::new(NoInbox),
        Arc::new(EarlyNotice::new(Arc::new(NoNotify), clock)),
    );
    let plan = TurnPlan {
        kind: TurnKind::Spawn,
        session_id: "sess_w1".into(),
        parent_session_id: Some("lead".into()),
        session_owner_id: Some("lead".into()),
        tag: "w1".into(),
        agent: "worker".into(),
        identity: serde_json::Map::new(),
        prompt: "do work".into(),
        attachments: Vec::new(),
        context: None,
        cwd: "/work".into(),
        skill_selection: None,
        canonical: true,
        isolated: false,
        starting: Default::default(),
    };

    let err = runner.run(plan, None, Some(job)).await.expect_err("worker turn must fail on compaction failure");
    assert!(err.contains(cause), "returned error should name cause: {err}");
    let snapshot = board.get(&task_id, &Scope::default()).expect("task recorded on board");
    assert_eq!(snapshot.status, "failed");
    let task_error = snapshot.error.as_deref().unwrap_or_default();
    assert!(task_error.contains(cause), "task error must keep compaction cause, got: {task_error:?}");
    assert_ne!(task_error, "Compact failed.");
}
