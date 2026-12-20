//! Compaction in the loop: markers, send pressure, overflow, attachments, prompt folds and expired history.

use super::*;

/// Counts the new read epochs the loop announces to the tool-result cache (`resetReadStateAfterCompaction`).
#[derive(Default)]
struct Epochs(std::sync::atomic::AtomicUsize);

#[async_trait]
impl ResultReuse for Epochs {
    async fn lookup(&self, _call: &ToolCall, _cwd: &Path, _touch: bool) -> Option<Reused> {
        None
    }
    fn after_compaction(&self) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

fn compact_marker(h: &Harness) -> Vec<CompactEvent> {
    h.observer.events().into_iter().filter_map(|e| if let RunEvent::Compact(c) = e { Some(c) } else { None }).collect()
}

fn three_messages() -> Vec<AgentMessage> {
    vec![AgentMessage::user("a"), AgentMessage::assistant("b", Vec::new()), AgentMessage::user("c")]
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

/// Migrates at the second boundary only: after the first send settled, so the loop holds a guard of the old system prompt.
struct MigrateAfterSendMcp(AtomicU64);

#[async_trait::async_trait]
impl mixdog_agent::env::McpCatalog for MigrateAfterSendMcp {
    async fn refresh(&self) {}

    async fn migrate(&self, _: &[AgentMessage]) -> Result<Option<Vec<AgentMessage>>, String> {
        let boundary = self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok((boundary == 1).then(|| vec![system_message("migrated rules")]))
    }
}

#[tokio::test]
async fn a_compaction_that_replaces_the_transcript_starts_a_new_read_epoch_and_one_that_does_not_keeps_it() {
    for (skip, epochs) in [(false, 1), (true, 0)] {
        let reuse = Arc::new(Epochs::default());
        let mut h = Harness::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
        h.compactor = Some(Arc::new(Compactor100 { skip, ..Default::default() }));
        h.reuse = Some(reuse.clone());
        let mut cfg = config();
        cfg.compact = Some(compact_settings());
        let mut messages: Vec<AgentMessage> = (0..10).map(|i| AgentMessage::user(format!("m{i}"))).collect();
        messages.push(AgentMessage::user("latest"));
        finish(h.run(cfg, vec![], messages)).await;
        assert_eq!(reuse.0.load(std::sync::atomic::Ordering::SeqCst), epochs, "skip = {skip}");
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

/// A summary written in the background is swapped in at the trigger with no summary pass of its own; the compaction shows
/// its record only, no notice of where the summary came from.
#[tokio::test]
async fn a_swapped_in_background_summary_compacts_without_a_notice() {
    let mut h = Harness::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let messages = eleven_messages();
    let prep = Arc::new(mixdog_agent::compact::prep::SummaryPrep::new());
    let held =
        mixdog_agent::compact::compactor::Handoff { text: "HELD SUMMARY".into(), usage: None, input_excludes_cache: false, summary_ms: 1.0, route: None };
    let provider = h.provider.id().as_str().to_owned();
    assert!(prep.idle("t", &messages[..10], &provider, "m", Ok(()), &|| true, move |_| Box::pin(async move { Ok(held) })));
    h.compactor = Some(Arc::new(Compactor100 { prep: Some(prep), ..Default::default() }));
    let mut cfg = config();
    cfg.compact = Some(CompactSettings { precompute: true, ..compact_settings() });
    finish(h.run(cfg, vec![], messages)).await;
    assert!(h.compactor.as_ref().unwrap().requests.lock().unwrap().is_empty(), "the swap writes no summary of its own");
    assert_eq!(wire_dump(&h.provider.requests()[0]), ["User:HELD SUMMARY", "User:latest"]);
    assert_eq!(compact_marker(&h).iter().map(|c| c.status).collect::<Vec<_>>(), [CompactStatus::Compacted]);
    let notices: Vec<_> = h.observer.events().into_iter().filter(|e| matches!(e, RunEvent::Stage(Stage::Notice { .. } | Stage::CodedNotice { .. }))).collect();
    assert!(notices.is_empty(), "{notices:?}");
}

#[tokio::test]
async fn the_compact_marker_carries_the_passes_duration_after_tokens_and_status() {
    // Compacted: the pass's own duration, and the estimate of the new transcript (2 × 100).
    let mut h = Harness::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    h.compactor = Some(Arc::new(Compactor100 { takes: Some((h.clock.clone(), 1_200)), ..Default::default() }));
    let mut cfg = config();
    cfg.compact = Some(compact_settings());
    finish(h.run(cfg, vec![], eleven_messages())).await;
    let events = compact_marker(&h);
    assert_eq!(events.len(), 1);
    assert_eq!((events[0].status, events[0].duration_ms), (CompactStatus::Compacted, 1_200));
    assert_eq!(events[0].after_tokens, 200);

    // Failed: the pressure the pass started from stands for the after count.
    let mut h = Harness::new(vec![]);
    h.compactor = Some(Arc::new(Compactor100 { fail: true, takes: Some((h.clock.clone(), 300)), ..Default::default() }));
    let mut cfg = config();
    cfg.compact = Some(compact_settings());
    assert!(h.run(cfg, vec![], eleven_messages()).run().await.is_err());
    let events = compact_marker(&h);
    assert_eq!(events.len(), 1);
    assert_eq!((events[0].status, events[0].duration_ms), (CompactStatus::Failed, 300));
    assert_eq!(events[0].after_tokens, events[0].pressure_tokens);

    // Skipped (no token reduction): nothing is adopted and, as in Node, no marker is shown.
    let mut h = Harness::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    h.compactor = Some(Arc::new(Compactor100 { skip: true, ..Default::default() }));
    let mut cfg = config();
    cfg.compact = Some(compact_settings());
    finish(h.run(cfg, vec![], eleven_messages())).await;
    assert!(compact_marker(&h).is_empty());
    assert!(h.sink.replaced.lock().unwrap().is_empty());
}

/// `runFreshContextCompact` (`fresh-context.mjs`): a pass that wrote a summary is the session's (`session-local`) whether or
/// not the summary's answer reported usage; only a pass with no summary is the rules'.
#[tokio::test]
async fn the_passes_handoff_source_is_the_written_summary_not_its_usage() {
    for (summary_ms, source) in [(Some(5.0), "session-local"), (None, "rules")] {
        let mut h = Harness::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
        h.compactor = Some(Arc::new(Compactor100 { summary_ms, ..Default::default() }));
        let mut cfg = config();
        cfg.compact = Some(compact_settings());
        finish(h.run(cfg, vec![], eleven_messages())).await;
        let sources: Vec<&str> = h
            .observer
            .events()
            .into_iter()
            .filter_map(|e| match e {
                RunEvent::CompactPass(pass) => match pass.stage {
                    PassStage::Done { handoff_source, .. } => Some(handoff_source),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        assert_eq!(sources, [source], "summary_ms {summary_ms:?}");
    }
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

#[tokio::test]
async fn the_marker_before_count_is_the_providers_last_measured_context_not_the_passes_pressure() {
    // The session's last measured context differs from the pass's own pressure (11 × 100).
    let mut h = Harness::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    h.compactor = Some(Arc::new(Compactor100::default()));
    let mut cfg = config();
    cfg.compact = Some(CompactSettings { last_context_tokens: Some(777), ..compact_settings() });
    finish(h.run(cfg, vec![], eleven_messages())).await;
    let events = compact_marker(&h);
    assert_eq!((events[0].before_tokens, events[0].pressure_tokens), (777, 1_100));

    // No reading: the pass's pressure stands in.
    let mut h = Harness::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    h.compactor = Some(Arc::new(Compactor100::default()));
    let mut cfg = config();
    cfg.compact = Some(compact_settings());
    finish(h.run(cfg, vec![], eleven_messages())).await;
    assert_eq!(compact_marker(&h)[0].before_tokens, 1_100);
}

/// `resolveContextTokensWithSource` over `session.contextPressureBaseline*`: a run's first send has measured nothing, so
/// the session's provider reading prices it. A transcript the estimate puts under the trigger (3 × 100) compacts when
/// the provider measured it over.
#[tokio::test]
async fn a_runs_first_send_is_priced_from_the_sessions_provider_reading() {
    let mut h = Harness::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    h.compactor = Some(Arc::new(Compactor100 { session_reading: Some(1_050), ..Default::default() }));
    let mut cfg = config();
    cfg.compact = Some(compact_settings());
    finish(h.run(cfg, vec![], three_messages())).await;
    let events = compact_marker(&h);
    assert_eq!(events.len(), 1);
    assert_eq!((events[0].status, events[0].pressure_tokens), (CompactStatus::Compacted, 1_050));
    assert_eq!(wire_dump(&h.provider.requests()[0]), ["User:[summary]", "User:c"]);
}

/// Once a send of the run measured the transcript, the run's own reading prices the next send (600 measured, plus the
/// tool result after the reply it paid for), not the session's.
#[tokio::test]
async fn the_runs_own_reading_prices_the_sends_after_its_first() {
    let measured = mixdog_core_api::domain::provider::Usage { input_tokens: 600, ..Default::default() };
    let mut h = Harness::new(vec![
        turn(vec![Step::Event(StreamEvent::Usage(measured)), call("c1", "echo", json!({})), done(StopReason::ToolUse)]),
        turn(vec![text("ok"), done(StopReason::EndTurn)]),
    ]);
    h.compactor = Some(Arc::new(Compactor100 { session_reading: Some(900), ..Default::default() }));
    let mut cfg = config();
    cfg.compact = Some(compact_settings());
    finish(h.run(cfg, vec![Echo::tool()], three_messages())).await;
    assert_eq!(send_pressures(&h), [900, 700]);
    assert!(compact_marker(&h).is_empty());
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

/// A send the run measured re-anchors the session (`recordProviderContextBaseline` drops the mark) while its header may
/// still show the mark: once the preflight voided the run's own reading, the estimate over the trigger (14 × 100)
/// compacts.
#[tokio::test]
async fn a_send_the_run_measured_lifts_the_unanchored_mark() {
    let measured = mixdog_core_api::domain::provider::Usage { input_tokens: 900, ..Default::default() };
    let mut h = Harness::new(vec![
        turn(vec![Step::Event(StreamEvent::Usage(measured)), call("c1", "echo", json!({})), done(StopReason::ToolUse)]),
        turn(vec![text("ok"), done(StopReason::EndTurn)]),
    ]);
    h.compactor = Some(Arc::new(Compactor100 { preflight: true, session_unanchored: true, ..Default::default() }));
    // Steering after the tool batch reads "attached": the preflight rewrites it, which voids the run's own reading.
    h.steer.push(DrainStage::PreSend, "attached");
    let mut cfg = config();
    cfg.compact = Some(compact_settings());
    finish(h.run(cfg, vec![Echo::tool()], eleven_messages())).await;
    let requests = h.provider.requests();
    assert_eq!(requests[0].messages.len(), 11, "the mark holds the first send");
    assert_eq!(*h.compactor.as_ref().unwrap().requests.lock().unwrap(), [(14, CompactTrigger::Auto)]);
    assert_eq!(wire_dump(&requests[1]), ["User:[summary]", "User:referenced"]);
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

/// The generation window covers the same work as the output it is divided into: a Responses stream opens its reasoning item
/// (`OutputStarted`), reasons unseen for 15 s and then answers for 8 s, and its usage counts all of that, so the window is
/// the 23 s from the item's opening, not the 8 s from the first text. A response delivered whole (a non-streaming
/// fallback, or a stream whose every event, its first item's opening included, came in after the whole answer was generated)
/// and a provider whose first streamed token may follow unseen reasoning have no window: their request time stands.
#[tokio::test]
async fn the_generation_window_opens_at_the_first_item_and_only_on_a_timed_stream() {
    let clock = Arc::new(FixedClock(AtomicI64::new(1_000)));
    let usage = || Step::Event(StreamEvent::Usage(mixdog_core_api::domain::provider::Usage { input_tokens: 10, output_tokens: 2_000, ..Default::default() }));
    let streamed = |clock: &Arc<FixedClock>| {
        turn(vec![
            elapse(clock, 2_000),
            Step::Event(StreamEvent::OutputStarted),
            elapse(clock, 15_000),
            text("answer"),
            elapse(clock, 8_000),
            usage(),
            call("c1", "echo", json!({})),
            done(StopReason::ToolUse),
        ])
    };
    let whole = turn(vec![elapse(&clock, 3_000), text("ok"), usage(), done(StopReason::EndTurn)]);
    let arrived_whole = turn(vec![
        elapse(&clock, 6_000),
        Step::Event(StreamEvent::OutputStarted),
        text("answer"),
        usage(),
        call("c2", "echo", json!({})),
        done(StopReason::ToolUse),
    ]);
    let generation = |id: &'static str, script: Vec<Attempt>| {
        let clock = Arc::clone(&clock);
        async move {
            let scripted = Arc::into_inner(Scripted::new(script)).expect("one owner");
            let h = Harness { clock, provider: Arc::new(Scripted { id: ProviderId::from(id), ..scripted }), ..Harness::new(Vec::new()) };
            finish(h.run(config(), vec![Echo::tool()], vec![AgentMessage::user("go")])).await;
            generation_windows(&h)
        }
    };
    // Its body spread over two reads of the wire 5 ms apart: 2,000 tokens in 5 ms is no rate a model decodes at.
    let burst = turn(vec![
        elapse(&clock, 6_000),
        Step::Event(StreamEvent::OutputStarted),
        elapse(&clock, 5),
        text("answer"),
        usage(),
        call("c3", "echo", json!({})),
        done(StopReason::ToolUse),
    ]);
    assert_eq!(generation("openai-oauth", vec![streamed(&clock), arrived_whole, burst, whole]).await, [Some(23_000), None, None, None]);
    assert_eq!(generation("scripted", vec![streamed(&clock), turn(vec![text("ok"), done(StopReason::EndTurn)])]).await, [None, None]);
}

/// A ledger that takes its time over every row: the usage write a send's terminal event waits on.
struct SlowLedger;

#[async_trait]
impl mixdog_ai::registry::accounting::UsageSink for SlowLedger {
    async fn record_queued(&self, _row: mixdog_ai::registry::accounting::UsageRow) -> Result<(), String> {
        tokio::task::yield_now().await;
        Ok(())
    }
}

struct NoPrices;

impl mixdog_ai::registry::accounting::UsagePricing for NoPrices {
    fn price_usage(&self, _: &mixdog_ai::catalog::pricing::UsageArgs) -> mixdog_ai::catalog::pricing::PricedUsage {
        mixdog_ai::catalog::pricing::PricedUsage { input: 0.0, cost_usd: None, rates: Default::default() }
    }
}

/// Through the production accounting wrapper, a response whose every event, its first item's opening included, arrived
/// after it was generated has no generation window: the ledger write its terminal event waits on comes after the wire, and
/// is no wait for output. The consumer's second over what it was handed would read 600 tok/s, a believable rate.
#[tokio::test]
async fn an_accounted_response_that_arrived_whole_has_no_generation_window() {
    let clock = Arc::new(FixedClock(AtomicI64::new(1_000)));
    let usage = Step::Event(StreamEvent::Usage(mixdog_core_api::domain::provider::Usage { input_tokens: 10, output_tokens: 600, ..Default::default() }));
    let whole =
        turn(vec![elapse(&clock, 6_000), Step::Event(StreamEvent::OutputStarted), work(&clock, 1_000), text("answer"), usage, done(StopReason::EndTurn)]);
    let scripted = Arc::into_inner(Scripted::new(vec![whole])).expect("one owner");
    let inner: Arc<dyn ProviderAdapter> = Arc::new(Scripted { id: ProviderId::from("anthropic"), ..scripted });
    let ledger: Arc<dyn mixdog_ai::registry::accounting::UsageSink> = Arc::new(SlowLedger);
    let deps = mixdog_ai::registry::accounted::AccountingDeps::new(Arc::new(NoPrices), Arc::new(move || Some(ledger.clone())));
    let accounted = mixdog_ai::registry::accounted::AccountedAdapter::wrap(inner, "anthropic", Arc::new(deps));
    let h = Harness { clock, ..Harness::with_adapter(accounted) };
    finish(h.run(config(), Vec::new(), vec![AgentMessage::user("go")])).await;
    assert_eq!(generation_windows(&h), [None]);
}

fn generation_windows(h: &Harness) -> Vec<Option<u64>> {
    h.observer.events().into_iter().filter_map(|e| if let RunEvent::Usage { delta, .. } = e { Some(delta.generation_ms) } else { None }).collect()
}

/// The generation window ends with the wire: what the stream hands over after its terminal event is in (the key pool's
/// account change, written to the store first) is no generation.
#[tokio::test]
async fn the_generation_window_ends_when_the_wire_closes() {
    let clock = Arc::new(FixedClock(AtomicI64::new(1_000)));
    let usage = Step::Event(StreamEvent::Usage(mixdog_core_api::domain::provider::Usage { input_tokens: 10, output_tokens: 2_000, ..Default::default() }));
    let store = Arc::clone(&clock);
    let account_write: std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> = Box::pin(async move {
        store.0.fetch_add(5_000, Ordering::Relaxed);
        tokio::task::yield_now().await;
    });
    let changed = mixdog_core_api::domain::provider::AccountStage::Changed { provider: "anthropic".into(), account_id: "k2".into(), at: 7 };
    let script = vec![
        turn(vec![
            elapse(&clock, 500),
            Step::Event(StreamEvent::OutputStarted),
            elapse(&clock, 1_000),
            text("answer"),
            usage,
            call("c1", "echo", json!({})),
            Step::Ledger(account_write, "the account's write"),
            Step::Event(StreamEvent::AccountStage(changed)),
            done(StopReason::ToolUse),
        ]),
        turn(vec![text("ok"), done(StopReason::EndTurn)]),
    ];
    let scripted = Arc::into_inner(Scripted::new(script)).expect("one owner");
    let h = Harness { clock, provider: Arc::new(Scripted { id: ProviderId::from("anthropic"), ..scripted }), ..Harness::new(Vec::new()) };
    finish(h.run(config(), vec![Echo::tool()], vec![AgentMessage::user("go")])).await;
    assert_eq!(generation_windows(&h), [Some(1_000), None]);
}

/// A buffered response cut before its terminal event and carried on from its completed call keeps no window it never
/// waited on the wire through: the consumer's second over it would read 2,000 tok/s.
#[tokio::test]
async fn a_cut_response_carried_on_keeps_no_window_it_never_waited_through() {
    for cut in [true, false] {
        let clock = Arc::new(FixedClock(AtomicI64::new(1_000)));
        let usage = Step::Event(StreamEvent::Usage(mixdog_core_api::domain::provider::Usage { input_tokens: 10, output_tokens: 2_000, ..Default::default() }));
        let mut buffered =
            vec![elapse(&clock, 3_000), Step::Event(StreamEvent::OutputStarted), work(&clock, 1_000), text("x"), usage, call("c1", "echo", json!({}))];
        if cut {
            buffered.push(Step::Fail(ProviderError::transport(TransportFault::TruncatedStream, DeliveryState::Accepted)));
        }
        let script = vec![turn(buffered), turn(vec![text("fin"), done(StopReason::EndTurn)])];
        let scripted = Arc::into_inner(Scripted::new(script)).expect("one owner");
        let h = Harness { clock, provider: Arc::new(Scripted { id: ProviderId::from("anthropic"), ..scripted }), ..Harness::new(Vec::new()) };
        finish(h.run(config(), vec![Echo::tool()], vec![AgentMessage::user("go")])).await;
        assert_eq!(generation_windows(&h), [None, None], "cut: {cut}");
    }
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
async fn a_second_overflow_surfaces_with_the_overflow_text() {
    let overflow = || Attempt::Reject(ProviderError::new(ErrorKind::ContextOverflow, DeliveryState::Accepted));
    let mut h = Harness::new(vec![overflow(), overflow()]);
    h.compactor = Some(Arc::new(Compactor100 { requests: Mutex::new(Vec::new()), ..Default::default() }));
    let mut cfg = config();
    cfg.compact = Some(CompactSettings { auto: true, context_window: Some(100_000), token_calibration: 1.0, ..CompactSettings::default() });
    let messages = vec![AgentMessage::user("a"), AgentMessage::user("b"), AgentMessage::user("c")];
    let failure = h.run(cfg, vec![], messages).run().await.expect_err("overflow");
    assert!(failure.error.to_string().starts_with("agent context overflow (scripted/m, stage=send): latest turn cannot fit target context budget=100000"));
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
async fn a_boundary_without_a_window_leaves_the_overflow_budget_and_window_unknown() {
    // Node: `{provider, compactBoundaryTokens: 10000}` has no `sessionRef.contextWindow`, so the
    // send-stage overflow carries `budgetTokens: sessionRef.contextWindow` as null.
    let overflow = || Attempt::Reject(ProviderError::new(ErrorKind::ContextOverflow, DeliveryState::Accepted));
    let mut h = Harness::new(vec![overflow(), overflow()]);
    h.compactor = Some(Arc::new(Compactor100 { requests: Mutex::new(Vec::new()), ..Default::default() }));
    let mut cfg = config();
    cfg.compact = Some(CompactSettings { auto: true, explicit_boundary: Some(10_000), token_calibration: 1.0, ..CompactSettings::default() });
    let messages = vec![AgentMessage::user("a"), AgentMessage::user("b"), AgentMessage::user("c")];
    let failure = h.run(cfg, vec![], messages).run().await.expect_err("overflow");
    let text = failure.error.to_string();
    assert!(text.contains("stage=send"), "{text}");
    assert!(text.contains("budget=unknown"), "{text}");
    assert!(text.contains("contextWindow=unknown"), "{text}");
}

#[tokio::test]
async fn automatic_compaction_off_still_states_the_window_of_a_send_overflow() {
    // Node's `recoverContextOverflow` states `sessionRef.contextWindow` as the window and the budget
    // with automatic compaction off too; the reserve is the off policy's (none), and nothing compacts.
    let overflow = || Attempt::Reject(ProviderError::new(ErrorKind::ContextOverflow, DeliveryState::Accepted));
    let mut h = Harness::new(vec![overflow()]);
    h.compactor = Some(Arc::new(Compactor100 { requests: Mutex::new(Vec::new()), ..Default::default() }));
    let mut cfg = config();
    cfg.compact = Some(CompactSettings { auto: false, context_window: Some(50_000), token_calibration: 1.0, ..CompactSettings::default() });
    let messages = vec![AgentMessage::user("a"), AgentMessage::user("b"), AgentMessage::user("c")];
    let failure = h.run(cfg, vec![], messages).run().await.expect_err("overflow");
    let text = failure.error.to_string();
    assert!(text.contains("stage=send"), "{text}");
    assert!(text.contains("budget=50000 reserve=unknown contextWindow=50000"), "{text}");
    assert!(h.compactor.as_ref().unwrap().requests.lock().unwrap().is_empty(), "automatic compaction is off");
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

/// An attachment a settled send carried inline that the preflight moves to a reference later (a newer attachment passed the
/// inline share) is a rewrite the prefix guard is told of: the turn is sent with the reference.
#[tokio::test]
async fn an_attachment_referenced_after_it_was_sent_inline_is_sent() {
    let first = Harness::new(vec![turn(vec![text("seen"), done(StopReason::EndTurn)])]);
    let settled = finish(first.run(config(), vec![], vec![AgentMessage::user("attached")])).await;
    let mut h = Harness::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    h.compactor = Some(Arc::new(Compactor100 { preflight: true, ..Default::default() }));
    let mut messages = settled.transcript;
    messages.push(AgentMessage::assistant("seen", Vec::new()));
    messages.push(AgentMessage::user("another"));
    let carry = RunCarry { prefix_guard: settled.carry.prefix_guard, ..RunCarry::default() };
    let run =
        Run::new(h.run_env(), h.cancel.clone(), h.provider.clone(), ToolSet::with_builtins(Vec::new(), Vec::new()), h.tool_env(), config(), messages, carry);
    let output = finish(run).await;
    assert_eq!(output.response.content, "ok");
    assert_eq!(wire_dump(&h.provider.requests()[0]), ["User:referenced", "Assistant:seen", "User:another"]);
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

/// A run with no compaction asks for no fold: a prompt is never rebuilt under a cache the turn holds.
#[tokio::test]
async fn a_turn_that_compacts_nothing_folds_nothing() {
    let mut h = Harness::new(vec![turn(vec![call("c1", "echo", json!({})), done(StopReason::ToolUse)]), turn(vec![text("done"), done(StopReason::EndTurn)])]);
    let folds = Arc::new(FoldMcp::default());
    h.mcp = Some(folds.clone());
    finish(h.run(config(), vec![Echo::tool()], vec![system_message("old rules"), AgentMessage::user("go")])).await;
    assert_eq!(folds.folds(), 0);
    assert!(h.provider.requests().iter().all(|request| wire_dump(request)[0] == "System:old rules"));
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

/// A compaction whose save failed is not folded: the store still holds the old history under the old prompt, so no fold
/// is asked for, and the turn goes on from the compacted transcript it holds, under the prompt it held before.
#[tokio::test]
async fn a_compaction_the_store_did_not_take_is_not_folded() {
    let mut h = Harness::new(vec![turn(vec![text("done"), done(StopReason::EndTurn)])]);
    h.compactor = Some(Arc::new(Compactor100 { keeps_system: true, ..Default::default() }));
    let folds = Arc::new(FoldMcp::default());
    h.mcp = Some(folds.clone());
    h.sink.unstored.store(true, Ordering::Relaxed);
    let mut cfg = config();
    cfg.compact = Some(compact_settings());
    let mut messages = vec![system_message("old rules")];
    messages.extend(eleven_messages());
    finish(h.run(cfg, vec![Echo::tool()], messages)).await;
    assert_eq!(compact_marker(&h).len(), 1);
    assert_eq!(folds.folds(), 0, "no fold is asked for on a history the store does not hold");
    assert_eq!(wire_dump(&h.provider.requests()[0]), ["System:old rules", "User:[summary]", "User:latest"]);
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

/// An expired history that no compaction shrinks is resent as it is, with nothing shown to the user.
#[tokio::test]
async fn an_expired_history_that_cannot_shrink_is_resent_without_a_notice() {
    use mixdog_core_api::domain::cache_tail::{Cold, ColdRequest, TailGateHandle, TailRefusal};
    let expired = TailRefusal::Rebuild(ColdRequest { ticket: 1, cold: Cold::Expired });
    let mut h = Harness::new(vec![Attempt::Reject(ProviderError::tail_refused(expired)), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    h.compactor = Some(Arc::new(Compactor100::default()));
    let mut cfg = config();
    cfg.compact = Some(CompactSettings { agent_owner: true, ..compact_settings() });
    cfg.options.tail_gate = Some(TailGateHandle(Arc::new(OwnsRewrite)));
    cfg.options.tail_generation = Some(1);
    finish(h.run(cfg, vec![Echo::tool()], vec![system_message("rules"), AgentMessage::user("latest")])).await;
    assert!(compact_marker(&h).is_empty());
    let sent = h.provider.requests();
    assert_eq!(sent.len(), 2);
    assert_eq!(wire_dump(&sent[1]), ["System:rules", "User:latest"]);
    assert!(!h.observer.events().iter().any(|e| matches!(e, RunEvent::Stage(Stage::Notice { .. }))));
}

/// Prompt-cache expiry outcomes that resend the transcript unchanged (no sizing, Lead session, automatic compaction
/// off, context below 10% of the compaction trigger, skipped/no-op compaction, or agent-mode's quiet compaction
/// failure) never emit a user-visible `Stage::Notice`.
#[tokio::test]
async fn expired_cache_noop_and_quiet_failure_decisions_emit_no_transcript_notice() {
    use mixdog_core_api::domain::cache_tail::{Cold, ColdRequest, Resolution, TailGateHandle, TailRefusal};
    let expired = || TailRefusal::Rebuild(ColdRequest { ticket: 1, cold: Cold::Expired });
    let four = || vec![system_message("rules"), AgentMessage::user("m0"), AgentMessage::user("m1"), AgentMessage::user("latest")];
    let agent = || CompactSettings { agent_owner: true, ..compact_settings() };
    let cases = [
        ("no sizing", None, None, false, Resolution::NoSizing),
        ("lead session", Some(compact_settings()), Some(Compactor100::default()), false, Resolution::NoSizing),
        ("auto compaction off", Some(CompactSettings { auto: false, ..agent() }), Some(Compactor100::default()), true, Resolution::NoSizing),
        (
            "below 10% of trigger",
            Some(CompactSettings { context_window: Some(10_000), ..agent() }),
            Some(Compactor100::default()),
            true,
            Resolution::Irreducible,
        ),
        ("skipped compaction", Some(agent()), Some(Compactor100 { skip: true, ..Default::default() }), false, Resolution::Irreducible),
        ("quiet compaction failure", Some(agent()), Some(Compactor100 { fail: true, ..Default::default() }), true, Resolution::Failed),
    ];
    for (label, compact, compactor, agent_mode, expected_resolution) in cases {
        // A failed pass leaves its own record of the turn; every other decision runs no pass at all.
        let expected_markers = if matches!(expected_resolution, Resolution::Failed) { vec![CompactStatus::Failed] } else { Vec::new() };
        let mut h = Harness::new(vec![Attempt::Reject(ProviderError::tail_refused(expired())), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
        h.compactor = compactor.map(Arc::new);
        let gate = Arc::new(RecordingOwnsRewrite::default());
        let mut cfg = config();
        cfg.compact = compact;
        cfg.agent_mode = agent_mode;
        cfg.options.tail_gate = Some(TailGateHandle(gate.clone()));
        cfg.options.tail_generation = Some(1);
        finish(h.run(cfg, vec![Echo::tool()], four())).await;
        assert_eq!(*gate.0.lock().unwrap(), vec![expected_resolution], "{label}");
        assert_eq!(compact_marker(&h).iter().map(|e| e.status).collect::<Vec<_>>(), expected_markers, "{label}: unexpected compaction");
        let sent = h.provider.requests();
        assert_eq!(sent.len(), 2, "{label}");
        assert_eq!(wire_dump(&sent[1]), ["System:rules", "User:m0", "User:m1", "User:latest"], "{label}");
        let notices: Vec<_> = h.observer.events().into_iter().filter(|e| matches!(e, RunEvent::Stage(Stage::Notice { .. }))).collect();
        assert!(notices.is_empty(), "{label}: unexpected transcript notice(s): {notices:?}");
    }
}

/// A migration that rewrites the system prompt after a send settled clears the loop's kept prefix guard with the provider state
/// (`markToolSurfaceMigrated`), so the next send is accepted: its system message is compared with nothing, not with the old one
/// (the migration's intent is no compaction intent, so the guard would call it a rewritten prefix).
#[tokio::test]
async fn a_migration_after_a_send_that_rewrites_the_system_prompt_is_not_a_prefix_mutation() {
    let mut h = Harness::new(vec![turn(vec![call("c1", "echo", json!({})), done(StopReason::ToolUse)]), turn(vec![text("done"), done(StopReason::EndTurn)])]);
    h.mcp = Some(Arc::new(MigrateAfterSendMcp(AtomicU64::new(0))));
    let output = finish(h.run(config(), vec![Echo::tool()], vec![system_message("old rules"), AgentMessage::user("go")])).await;
    let sent = h.provider.requests();
    let system = |request: &mixdog_core_api::domain::provider::ModelRequest| {
        request.messages.iter().find(|m| m.role == mixdog_core_api::domain::provider::Role::System).map(|m| format!("{:?}", m.content)).unwrap_or_default()
    };
    assert!(system(&sent[0]).contains("old rules") && system(&sent[1]).contains("migrated rules"), "the second request carries the migrated prompt");
    assert!(output.carry.prefix_guard.is_some(), "the accepted send is the guard's new baseline");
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
        fn not_done_report(&self, _: &str) -> String {
            String::new()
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
    };

    let err = runner.run(plan, None, Some(job)).await.expect_err("worker turn must fail on compaction failure");
    assert!(err.contains(cause), "returned error should name cause: {err}");
    let snapshot = board.get(&task_id, &Scope::default()).expect("task recorded on board");
    assert_eq!(snapshot.status, "failed");
    let task_error = snapshot.error.as_deref().unwrap_or_default();
    assert!(task_error.contains(cause), "task error must keep compaction cause, got: {task_error:?}");
    assert_ne!(task_error, "Compact failed.");
}

/// A compaction pass emits `PassStage::Started` and then one terminal stage (`Done`, `Skipped`, `Failed`), both carrying the
/// transcript as it stood before the pass.
#[tokio::test]
async fn compaction_pass_events_carry_the_pre_pass_transcript_on_started_and_terminal_stages() {
    use mixdog_agent::env::PassStage;

    let collect_passes = |events: Vec<RunEvent>| -> Vec<mixdog_agent::env::CompactPass> {
        events
            .into_iter()
            .filter_map(|event| match event {
                RunEvent::CompactPass(pass) => Some(*pass),
                _ => None,
            })
            .collect()
    };

    // Done { changed: true }
    let mut h = Harness::new(vec![turn(vec![text("done"), done(StopReason::EndTurn)])]);
    h.compactor = Some(Arc::new(Compactor100::default()));
    let mut cfg = config();
    cfg.compact = Some(compact_settings());
    let initial = eleven_messages();
    finish(h.run(cfg.clone(), vec![Echo::tool()], initial.clone())).await;
    let passes = collect_passes(h.observer.events());
    assert_eq!(passes.len(), 2);
    assert!(matches!(passes[0].stage, PassStage::Started));
    assert!(matches!(passes[1].stage, PassStage::Done { changed: true, .. }));
    assert_eq!(passes[0].request.as_ref(), initial.as_slice());
    assert_eq!(passes[1].request.as_ref(), initial.as_slice());

    // Skipped
    let mut h = Harness::new(vec![turn(vec![text("done"), done(StopReason::EndTurn)])]);
    h.compactor = Some(Arc::new(Compactor100 { skip: true, ..Default::default() }));
    finish(h.run(cfg.clone(), vec![Echo::tool()], initial.clone())).await;
    let passes = collect_passes(h.observer.events());
    assert_eq!(passes.len(), 2);
    assert!(matches!(passes[0].stage, PassStage::Started));
    assert!(matches!(passes[1].stage, PassStage::Skipped));
    assert_eq!(passes[0].request.as_ref(), initial.as_slice());
    assert_eq!(passes[1].request.as_ref(), initial.as_slice());

    // Failed
    let mut h = Harness::new(vec![turn(vec![text("never"), done(StopReason::EndTurn)])]);
    h.compactor = Some(Arc::new(Compactor100 { fail: true, ..Default::default() }));
    let _ = h.run(cfg, vec![Echo::tool()], initial.clone()).run().await.expect_err("compaction failure");
    let passes = collect_passes(h.observer.events());
    assert_eq!(passes.len(), 2);
    assert!(matches!(passes[0].stage, PassStage::Started));
    assert!(matches!(passes[1].stage, PassStage::Failed { .. }));
    assert_eq!(passes[0].request.as_ref(), initial.as_slice());
    assert_eq!(passes[1].request.as_ref(), initial.as_slice());
}
