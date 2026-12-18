//! Turns an agent outside the loop runs: what the shared turn start hands it, and what becomes of a turn that began
//! on its route and never reached it.

use std::cell::RefCell;

use super::*;

type TurnSettingsBuilder = Box<dyn FnOnce(Arc<SessionDirectory>) -> Arc<dyn crate::run_host::turn_settings::TurnSettings>>;

thread_local! {
    /// The outside agents the next world of this thread is composed with.
    pub(super) static OUTSIDE: RefCell<Option<Arc<dyn OutsideAgents>>> = const { RefCell::new(None) };
    /// The liveness the next world of this thread is composed with, where a test reads what the pool would.
    pub(super) static LIVENESS: RefCell<Option<Arc<mixdog_services::task_reports::runtime_state::RuntimeLiveness>>> = const { RefCell::new(None) };
    /// Optional process manager used by `HookBus` in the next world (for fast in-memory Stop hook tests).
    pub(super) static HOOK_PROCESSES: RefCell<Option<Arc<dyn mixdog_core_api::domain::process::ProcessManager>>> = const { RefCell::new(None) };
    /// Optional turn-settings host builder for the next world (e.g. a real `LeadSurfaceHost`).
    pub(super) static TURN_SETTINGS: RefCell<Option<TurnSettingsBuilder>> = const { RefCell::new(None) };
}

/// The agent of the route `outside`: it keeps what it is handed, makes `call` of the session's tools and ends the turn.
#[derive(Default)]
struct Agent {
    call: Option<ToolCall>,
    /// Each turn it ran: the header and the input row it was handed.
    turns: Mutex<Vec<(mixdog_store::schema::record::Header, Value)>>,
    /// Woken when it is handed a turn: a wait for that cannot count on the session committing or stepping after it.
    handed: tokio::sync::Notify,
    /// The text of each call's result, and whether it failed.
    results: Mutex<Vec<(String, bool)>>,
    /// Why each turn that never reached it was not run.
    unrun: Mutex<Vec<String>>,
    /// The route of each turn of the loop it was told of.
    loop_turns: Mutex<Vec<String>>,
    /// How many times it gave the change that takes its session out of the header.
    left: Mutex<usize>,
    /// What it says why it cannot run now; `None` for an agent that can.
    refusal: Option<String>,
    /// The refusal is the agent's sign-in not holding.
    signed_out: bool,
    /// The liveness the world is composed with, and the route it held for the thread when each turn was handed over.
    liveness: Option<Arc<mixdog_services::task_reports::runtime_state::RuntimeLiveness>>,
    routes: Mutex<Vec<Option<Value>>>,
    /// What each compaction of the session it made on a prompt `compact` came to.
    compacted: Mutex<Vec<Result<Option<String>, String>>>,
    /// Calls `turn.history.hand_over()` on each turn and records `(hand_over_summarizes, result)`.
    hand_over: bool,
    handed_over: Mutex<Vec<(bool, Result<Option<String>, String>)>>,
    /// It gives nothing and waits for the turn's stop.
    hold: bool,
    waiting_since: Option<i64>,
    /// It ends its turn without a word.
    silent: bool,
    /// The usage it reports for each turn.
    usage: Option<mixdog_core_api::domain::provider::Usage>,
    /// It begins to answer, then goes quiet for hours of this clock.
    stalls: Option<Arc<Moving>>,
    /// Its turn's token fires as it finishes: a stop that lands once the turn is done.
    stopped_as_it_ends: bool,
    /// It asks for the conversation it starts without, as an agent with no session of its own does, and keeps the answer.
    hands_over: bool,
    hands_over_results: Mutex<Vec<Result<Option<String>, String>>>,
    /// Records `turn.history.has_undelivered_summary()` observed at the start of each round.
    seen_undelivered_summary: Mutex<Vec<bool>>,
    /// When true, fails the round immediately after `hands_over` runs (without committing a reply).
    fail_after_hands_over: bool,
    /// Records `turn.history.compaction_due()` observed on each round of a turn.
    seen_due: Mutex<Vec<Option<(u64, u64)>>>,
    /// When set, writes `(contextWindow, lastContextTokens)` to the header on round 1.
    round1_header_usage: Option<(u64, u64)>,
    /// When set, calls `turn.history.auto_compaction_trigger(window)` and `turn.history.compact_mid_turn(Some(window))`.
    mid_turn_compact_window: Option<u64>,
    seen_auto_triggers: Mutex<Vec<Option<u64>>>,
    mid_turn_compacted: Mutex<Vec<Result<Option<String>, String>>>,
    /// Per-round assistant texts deferred into `turn.report.pending_final`, matching ACP's `end_text_close`.
    defer_replies: Mutex<VecDeque<String>>,
    /// Invoked when the second round runs (e.g. to clear a todo completion reminder).
    on_round2: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    /// When true, returns `RunOutcome::Failed` after storing the deferred reply in `pending_final`.
    fail_after_defer: bool,
    /// Captures the turn's cancel token so a hook fixture can cancel the turn deterministically.
    seen_cancel: Mutex<Option<tokio_util::sync::CancellationToken>>,
    /// Optional gate held on round 1 before returning so a test can enqueue durable steers mid-round.
    round1_gate: Option<Arc<tokio::sync::Notify>>,
    /// Optional signal notified once round 1 has reached `round1_gate`.
    round1_ready: Option<Arc<tokio::sync::Notify>>,
    /// When true, round 1 awaits `turn.port.wait_prioritized()` and populates `turn.report.send_now` like ACP send-now.
    round1_wait_send_now: bool,
    /// When true, round 2 cancels the turn before sending the prompt (without invoking `on_prompt_sent`).
    round2_cancel_before_prompt: bool,
    /// Optional signal/gate held in round 2 right before `on_prompt_sent` (while terminal steers are claimed "sending").
    round2_pre_prompt_ready: Option<Arc<tokio::sync::Notify>>,
    round2_pre_prompt_gate: Option<Arc<tokio::sync::Notify>>,
    /// When true, round 2 journals intent, marks exposed, finishes `PossiblySent` and fails the round.
    round2_possibly_sent: bool,
    /// When set, runs `compact_mid_turn` inside `tokio::select!` on `turn.cancel` (matching `runs.rs`) and notifies on cancel.
    mid_turn_compact_cancelled: Option<Arc<tokio::sync::Notify>>,
    /// Active RAII standby reservations held by in-flight turns (`RunHostFactory::start`), plus each reserved `(thread, provider)`.
    reserved_active: Arc<std::sync::atomic::AtomicUsize>,
    reserved_log: Mutex<Vec<(ThreadId, String)>>,
    /// Observed `turn.history.rebuilt_prompt()` results captured right after `compact()`.
    rebuilt_prompts: Mutex<Vec<Result<bool, String>>>,
    /// Its first turn says a line, makes `call` and stores it with its result, then stops on a spent quota; a later turn
    /// (the fallback agent's, taking the work over) makes no call of its own, so a second run of `call` is Mixdog's.
    quota_after_work: bool,
    /// Its first turn opens two calls of its own, stores the second's result before the first's, then stops on a spent
    /// quota, as an agent whose calls overlap stores them.
    overlap_then_quota: bool,
    /// How many times the first turn of a `quota_after_work` agent makes `call` (each with its result) before its quota
    /// stop; 0 is once.
    calls_before_quota: usize,
    /// A `quota_after_work` agent's later turns make `call` too.
    call_again: bool,
    /// Its turns after the first give nothing and wait for the turn's stop.
    holds_fallback: bool,
    /// The round (counted from 1 over every turn it ran) its quota runs out on, after it began the round.
    quota_on_round: Option<usize>,
}

/// When the stand-in agent's spent quota resets.
const QUOTA_RESET_AT: u64 = 1_900_000_000_000;

/// The run outcome of a stand-in agent's turn its spent quota stopped, as an agent's run reports one.
fn quota_stopped(header: &mixdog_store::schema::record::Header) -> RunOutcome {
    RunOutcome::Failed(mixdog_core_session::session::failure_record::quota_turn_error(
        QUOTA_NOTICE.to_owned(),
        provider_of(header),
        "default",
        Some(QUOTA_RESET_AT),
        None,
        Value::Null,
    ))
}

/// What the stand-in agent says when its quota is spent, as the agent of the `antigravity` preset does.
const QUOTA_NOTICE: &str = "Usage Limit Reached\n\nYou have reached your current quota for this period. Your limit will reset in 2 days, 19 hours.";

/// The header key the stand-in agent's own session is kept under.
const AGENT_SESSION: &str = "agentSession";

/// The route provider the world's route facts answer as an agent's, which the stand-in agent serves too.
const AGENT_ROUTE: &str = "acp-agent";

fn provider_of(header: &mixdog_store::schema::record::Header) -> &str {
    header.get("provider").and_then(Value::as_str).unwrap_or_default()
}

#[async_trait]
impl OutsideAgents for Agent {
    fn serves(&self, header: &mixdog_store::schema::record::Header) -> bool {
        matches!(provider_of(header), "outside" | AGENT_ROUTE)
    }

    fn reserve_standby(&self, thread: &ThreadId, header: &mixdog_store::schema::record::Header) -> Option<Box<dyn Send + Sync>> {
        struct DropCount(Arc<std::sync::atomic::AtomicUsize>);
        impl Drop for DropCount {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::SeqCst);
            }
        }
        let provider = header
            .get("pendingRoute")
            .and_then(|route| route.get("provider"))
            .and_then(Value::as_str)
            .filter(|provider| !provider.is_empty())
            .or_else(|| header.get("provider").and_then(Value::as_str).filter(|provider| !provider.is_empty()))?;
        if !matches!(provider, "outside" | AGENT_ROUTE) {
            return None;
        }
        self.reserved_active.fetch_add(1, Ordering::SeqCst);
        lock(&self.reserved_log).push((thread.clone(), provider.to_owned()));
        Some(Box::new(DropCount(self.reserved_active.clone())))
    }

    fn refusal(&self, _: &mixdog_store::schema::record::Header) -> Option<String> {
        self.refusal.clone()
    }

    fn signed_out(&self, _: &mixdog_store::schema::record::Header) -> bool {
        self.signed_out
    }

    fn prompts(&self, _: &Value) -> bool {
        true
    }

    async fn run(&self, turn: OutsideTurn) -> RunOutcome {
        lock(&self.turns).push((turn.header.clone(), turn.input.clone()));
        if let Some(liveness) = &self.liveness {
            lock(&self.routes).push(liveness.request_route(turn.thread.as_str()).map(|route| Value::Object((*route).clone())));
        }
        self.handed.notify_waiters();
        if let Some(now) = self.waiting_since {
            turn.progress.send_modify(|progress| {
                progress.ask_start(now);
                progress.stage_change("requesting", now);
            });
        }
        if let Some(clock) = &self.stalls {
            let now = clock.now_ms();
            turn.progress.send_modify(|progress| {
                progress.ask_start(now);
                progress.stream_delta(mixdog_core_run::run_host::progress::StreamKind::Text, now);
            });
            clock.0.fetch_add(3 * 3_600_000, Ordering::SeqCst);
        }
        if self.hold || (self.holds_fallback && lock(&self.turns).len() > 1) {
            let _ = turn.port.input_durable().await;
            turn.cancel.cancelled().await;
            return RunOutcome::Interrupted;
        }
        // The usage an agent reports for its turn reaches the session as a call's report, and is kept for the turn's end.
        if let Some(usage) = &self.usage {
            let report = mixdog_core_session::session::UsageReport {
                iteration: 1,
                usage: usage.clone(),
                model: "default".to_owned(),
                requested_model: "default".to_owned(),
                delta_tool_calls: 0,
                request_ms: 1_000,
                delta_prompt: 0,
                send_tools: Arc::from(Vec::new()),
                reasoning_tokens: None,
                reasoning_tokens_complete: false,
                outgoing: Arc::from(Vec::new()),
                sent_at_ms: 0,
                input_excludes_cache: false,
                tail_book: None,
            };
            let _ = turn.port.usage(report).await;
            *lock(&turn.report.usage) = Some((usage.clone(), false));
        }
        if self.hand_over {
            let summarizes = turn.history.hand_over_summarizes();
            let handed = turn.history.hand_over().await.map(|o| o.map(|h| h.render_body(true)));
            lock(&self.handed_over).push((summarizes, handed));
        }
        if prompt_text(&turn.input).starts_with("compact") {
            let made = turn.history.compact().await.map(|o| o.map(|h| h.render_body(true)));
            lock(&self.rebuilt_prompts).push(turn.history.rebuilt_prompt().map(|opt| opt.is_some()));
            lock(&self.compacted).push(made);
        }
        lock(&self.seen_due).push(turn.history.compaction_due());
        if let Some((window, used)) = self.round1_header_usage
            && lock(&self.turns).len() == 1
        {
            let mut set = serde_json::Map::new();
            set.insert("contextWindow".into(), json!(window));
            set.insert("lastContextTokens".into(), json!(used));
            set.insert("lastContextTokensStaleAfterCompact".into(), json!(false));
            let _ = turn.port.save_header(mixdog_store::schema::record::HeaderChange { set, unset: Vec::new(), patch: Default::default() }).await;
        }
        *lock(&self.seen_cancel) = Some(turn.cancel.clone());
        if let Some(window) = self.mid_turn_compact_window {
            lock(&self.seen_auto_triggers).push(turn.history.auto_compaction_trigger(window));
            if let Some(cancelled) = &self.mid_turn_compact_cancelled {
                let made = tokio::select! {
                    biased;
                    () = turn.cancel.cancelled() => {
                        cancelled.notify_one();
                        return RunOutcome::Interrupted;
                    }
                    made = turn.history.compact_mid_turn(Some(window)) => made,
                };
                // Cancel can fire after `ProducerMsg::Compacted` wakes the actor but before `saved` parks, letting
                // `compact_mid_turn` return `Err(Cancelled)` in the same poll of the second branch.
                if turn.cancel.is_cancelled() {
                    assert!(made.is_err(), "cancelled mid-turn compaction must not succeed while commit is held: {made:?}");
                    cancelled.notify_one();
                    return RunOutcome::Interrupted;
                }
                lock(&self.mid_turn_compacted).push(made.map(|o| o.map(|h| h.render_body(true))));
            } else {
                let made = turn.history.compact_mid_turn(Some(window)).await;
                lock(&self.mid_turn_compacted).push(made.map(|o| o.map(|h| h.render_body(true))));
            }
        }
        lock(&self.seen_undelivered_summary).push(turn.history.has_undelivered_summary());
        if self.hands_over {
            let handed = turn.history.hand_over().await.map(|o| o.map(|h| h.render_body(true)));
            let summarized = matches!(&handed, Ok(Some(_)));
            lock(&self.hands_over_results).push(handed);
            if self.fail_after_hands_over && summarized {
                return RunOutcome::Failed(mixdog_protocol::TurnError {
                    message: "rebuilt prompt failed after hand_over".into(),
                    data: Value::Null,
                    provider_error: None,
                });
            }
        }
        let commit = |message: AgentMessage| mixdog_core_session::session::ItemCommit {
            iid: new_item_id(),
            role: Some(if message.role() == mixdog_core_api::domain::provider::Role::Tool { "tool" } else { "assistant" }.into()),
            model: true,
            visible: true,
            body: mixdog_agent::message_row::row_of(&message),
            prompt: None,
        };
        let first = lock(&self.turns).len() == 1;
        if self.quota_on_round == Some(lock(&self.turns).len()) {
            let _ = turn.port.input_durable().await;
            return quota_stopped(&turn.header);
        }
        if self.overlap_then_quota && first {
            let _ = turn.port.input_durable().await;
            let own = |id: &str| ToolCall { id: id.into(), name: "shell".into(), arguments: json!({ "command": format!("touch {id}") }), native_type: None };
            let ran = |id: &str| {
                AgentMessage::tool_result(
                    id.to_owned(),
                    mixdog_core_api::domain::provider::Content::Text(format!("{id} ran").into()),
                    mixdog_agent::message::ToolKind::Normal,
                )
            };
            let _ = turn.port.commit_item(commit(AgentMessage::assistant("Working on it.", vec![own("a")]))).await;
            let _ = turn.port.commit_item(commit(AgentMessage::assistant("", vec![own("b")]))).await;
            let _ = turn.port.commit_item(commit(ran("b"))).await;
            let _ = turn.port.commit_item(commit(ran("a"))).await;
            return quota_stopped(&turn.header);
        }
        if self.quota_after_work
            && first
            && let Some(call) = &self.call
        {
            let _ = turn.port.input_durable().await;
            for run in 0..self.calls_before_quota.max(1) {
                let call = ToolCall { id: if run == 0 { call.id.clone() } else { format!("{}-{}", call.id, run + 1) }, ..call.clone() };
                let _ = turn.port.commit_item(commit(AgentMessage::assistant("Working on it.", vec![call.clone()]))).await;
                let handed = turn.calls.call(call.clone()).await;
                let text = handed.message.text();
                lock(&self.results).push((text.clone(), handed.failed));
                let result = AgentMessage::tool_result(
                    call.id.clone(),
                    mixdog_core_api::domain::provider::Content::Text(text.into()),
                    mixdog_agent::message::ToolKind::Normal,
                );
                let _ = turn.port.commit_item(commit(result)).await;
            }
            return quota_stopped(&turn.header);
        }
        if let Some(call) = &self.call
            && (!self.quota_after_work || self.call_again)
        {
            let handed = turn.calls.call(call.clone()).await;
            lock(&self.results).push((handed.message.text(), handed.failed));
        }
        let _ = turn.port.input_durable().await;
        let round = lock(&self.turns).len();
        if round == 2 && self.round2_cancel_before_prompt {
            turn.cancel.cancel();
            return RunOutcome::Interrupted;
        }
        if round == 2
            && let Some(gate) = &self.round2_pre_prompt_gate
        {
            if let Some(ready) = &self.round2_pre_prompt_ready {
                ready.notify_one();
            }
            gate.notified().await;
        }
        if let Some(handoff) = turn.prompt_permit {
            if let Ok(armed) = handoff.permit.try_arm(vec![turn.cancel.clone()]) {
                if armed.journal_intent().await.is_ok() {
                    armed.mark_exposed();
                    if round == 2 && self.round2_possibly_sent {
                        let _ = armed.finish(mixdog_core_session::session::run::DeliveryOutcome::PossiblySent).await;
                        return RunOutcome::Failed(mixdog_protocol::TurnError {
                            message: "agent dropped before ack".into(),
                            data: Value::Null,
                            provider_error: None,
                        });
                    }
                    if let Ok(Ok(claimed)) = armed.finish(mixdog_core_session::session::run::DeliveryOutcome::Flushed).await {
                        (handoff.on_flushed)(claimed).await;
                    }
                } else {
                    armed.finish_detached(mixdog_core_session::session::run::DeliveryOutcome::NotSent);
                }
            }
        }
        if round == 1 && self.round1_wait_send_now {
            if let Some(ready) = &self.round1_ready {
                ready.notify_one();
            }
            let qid = turn.port.wait_prioritized().await;
            if let Some(slot) = &turn.report.send_now {
                *lock(slot) = Some(qid);
            }
            return RunOutcome::Completed(Box::new(mixdog_agent::agent_tool::flow::seams::TurnResult {
                content: String::new(),
                report_content: None,
                termination: None,
                iterations: 1,
                tool_calls_total: 0,
                stop_reason: Some("cancelled".into()),
            }));
        }
        if round == 1
            && let Some(gate) = &self.round1_gate
        {
            if let Some(ready) = &self.round1_ready {
                ready.notify_one();
            }
            gate.notified().await;
        }
        let next_reply = lock(&self.defer_replies).pop_front();
        if let Some(text) = next_reply {
            let on_round2 = if round >= 2 { lock(&self.on_round2).take() } else { None };
            if let Some(callback) = on_round2 {
                callback();
            }
            let commit = mixdog_core_session::session::ItemCommit {
                iid: new_item_id(),
                role: Some("assistant".into()),
                model: true,
                visible: true,
                body: json!({ "role": "assistant", "content": text }),
                prompt: None,
            };
            if let Some(slot) = &turn.report.pending_final {
                *lock(slot) = Some(commit);
            } else {
                let _ = turn.port.commit_final_item(commit).await;
            }
        }
        if self.fail_after_defer {
            return RunOutcome::Failed(mixdog_protocol::TurnError { message: "close failed after defer".into(), data: Value::Null, provider_error: None });
        }
        if self.stopped_as_it_ends {
            turn.cancel.cancel();
        }
        RunOutcome::Completed(Box::new(mixdog_agent::agent_tool::flow::seams::TurnResult {
            content: if self.silent { String::new() } else { "done".into() },
            report_content: None,
            termination: None,
            iterations: 1,
            tool_calls_total: 0,
            stop_reason: None,
        }))
    }

    async fn unrun(&self, _: &ThreadId, why: &str) {
        lock(&self.unrun).push(why.to_owned());
    }

    fn loop_turn(&self, _: &ThreadId, header: &mixdog_store::schema::record::Header) -> Option<mixdog_store::schema::record::HeaderChange> {
        lock(&self.loop_turns).push(provider_of(header).to_owned());
        if !header.contains_key(AGENT_SESSION) {
            return None;
        }
        *lock(&self.left) += 1;
        Some(mixdog_store::schema::record::HeaderChange { set: Default::default(), unset: vec![AGENT_SESSION.to_owned()], patch: Default::default() })
    }
}

/// A world whose route `outside` is `agent`'s, and a session on that route.
async fn on_agents_route(agent: &Arc<Agent>, loop_answers: &[&str], header: Value) -> (World, ThreadId, Arc<mixdog_core_session::session::SessionHandle>) {
    OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent.clone()));
    // The session's tools are the ones its header names, as a stored session's are: a header that names none has none.
    let surfaces = header.get("tools").is_some();
    let world = turn_world_full(scripted(loop_answers), Arc::new(NoMcp), Vec::new(), false, None, None, Arc::new(MockFileService::default()), surfaces).await;
    let (id, handle) = started_thread(&world, header).await;
    (world, id, handle)
}

async fn start_turn(id: &ThreadId, handle: &Arc<mixdog_core_session::session::SessionHandle>, prompt: &str) {
    let started =
        handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-1", "input": { "prompt": prompt } }), "op-1")).await.expect("turn/start");
    assert!(matches!(started, Reply::Value(_)), "turn/start answers a value");
}

async fn until(world: &World, handle: &Arc<mixdog_core_session::session::SessionHandle>, what: &str, reached: impl Fn() -> bool) {
    eventually_on_awaiting(|| what.to_owned(), &[&world.rig.store.committed, handle.stepped()], || (reached() && !handle.turn_busy()).then_some(())).await;
}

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

/// A world whose session starts on the stand-in agent's route `outside` with `fallbacks` as its chain, over `providers`.
async fn outside_with_fallbacks(
    agent: &Arc<Agent>,
    fallbacks: Value,
    providers: Vec<(&'static str, Arc<dyn ProviderAdapter>)>,
    header: Value,
) -> (World, ThreadId, Arc<mixdog_core_session::session::SessionHandle>) {
    outside_with_fallbacks_over(agent, fallbacks, providers, header, None).await
}

/// [`outside_with_fallbacks`] whose session's tools are `pool`'s (the world's default pool for `None`).
async fn outside_with_fallbacks_over(
    agent: &Arc<Agent>,
    fallbacks: Value,
    providers: Vec<(&'static str, Arc<dyn ProviderAdapter>)>,
    header: Value,
    pool: Option<Vec<Arc<dyn Tool>>>,
) -> (World, ThreadId, Arc<mixdog_core_session::session::SessionHandle>) {
    OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent.clone()));
    let enabled: serde_json::Map<String, Value> = providers.iter().map(|(name, _)| ((*name).to_owned(), json!({ "enabled": true }))).collect();
    let config = json!({
        "default": "lead-route",
        "presets": [{ "id": "lead-route", "provider": "outside", "model": "default", "fallbacks": fallbacks }],
        "providers": enabled,
    });
    let first = providers.first().map_or_else(|| scripted(&[]) as Arc<dyn ProviderAdapter>, |(_, provider)| provider.clone());
    let world = turn_world_routed(
        first,
        Arc::new(NoMcp),
        Vec::new(),
        false,
        None,
        pool,
        Arc::new(MockFileService::default()),
        true,
        Arc::new(Fixed),
        Arc::new(Config),
        false,
        None,
        Some(routed(GatedProviders::new(providers), config)),
    )
    .await;
    let (id, handle) = started_thread(&world, header).await;
    (world, id, handle)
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

/// A turn started with `sub` as its submission, which a stop can name.
async fn start_stoppable_turn(id: &ThreadId, handle: &Arc<mixdog_core_session::session::SessionHandle>, prompt: &str, sub: &str) {
    let input = json!({ "prompt": prompt, "options": { "clientSubmissionId": sub } });
    let started = handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-1", "input": input }), "op-1")).await.expect("turn/start");
    assert!(matches!(started, Reply::Value(_)), "turn/start answers a value");
}

/// The user's stop of the turn of submission `sub`, its prompt handed back if the turn did nothing.
async fn stop_turn(handle: &Arc<mixdog_core_session::session::SessionHandle>, sub: &str) {
    let ctx = CallContext::connection(ConnectionId(1), mixdog_protocol::Origin::Local, mixdog_rt::CancellationToken::new());
    handle.stop(mixdog_core_api::thread::Stop { turn: None, restore_prompt: Some(true), submission_id: Some(sub.to_owned()), ctx }).await.expect("stop");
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

/// The loop's provider of the route `primary` whose accounts are all out from its `from`th request on (counted from 0):
/// that request is refused before anything is sent, as an account rotation with no account left refuses it.
struct OutFrom {
    inner: Arc<ArmedRefusal>,
    from: usize,
    sent: std::sync::atomic::AtomicUsize,
}

impl OutFrom {
    fn new(rounds: Vec<Vec<StreamEvent>>, from: usize) -> Arc<Self> {
        Self::named("primary", rounds, from)
    }

    fn named(id: &str, rounds: Vec<Vec<StreamEvent>>, from: usize) -> Arc<Self> {
        let script = Arc::new(Scripted {
            id: ProviderId::from(id),
            policy: RetryPolicy::codex_default(),
            keepalive: KeepaliveSchedule::SPEC,
            codec: MockCodec,
            script: Mutex::new(rounds.into()),
            requests: Mutex::new(Vec::new()),
            fail_first: std::sync::atomic::AtomicBool::new(false),
        });
        Arc::new(Self { inner: ArmedRefusal::new(script), from, sent: std::sync::atomic::AtomicUsize::new(0) })
    }
}

#[async_trait]
impl ProviderAdapter for OutFrom {
    fn release_send(&self, group: &str) {
        self.inner.release_send(group);
    }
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
        if self.sent.fetch_add(1, Ordering::SeqCst) >= self.from {
            let mut out = ProviderError::new(mixdog_core_api::domain::provider::ErrorKind::QuotaExhausted, DeliveryState::NotSent);
            out.message = "OpenAI OAuth quota/rate limit hit: All connected accounts have exhausted their quota.".into();
            *lock(&self.inner.refusal) = Some(out);
        }
        self.inner.attempt(request).await
    }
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

/// Outside-agent turns preload explicit skills (`$demo-skill`), record `appliedSkills` on the input row, commit the
/// hidden skill context/body rows, and include the loaded `<skill>` body in the prompt handed to the agent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_turn_preloads_explicit_skills_records_applied_and_places_body() {
    struct MockSkillTool(ToolSpec);
    #[async_trait]
    impl Tool for MockSkillTool {
        fn spec(&self) -> &ToolSpec {
            &self.0
        }
        async fn call(&self, _: &ToolContext, args: JsonValue) -> ToolOutcome {
            let name = args["name"].as_str().unwrap_or_default();
            Ok(ToolOutput {
                parts: vec![ToolPart::Text(format!("Loaded skill: {name}"))],
                follow_up_messages: vec![mixdog_core_api::domain::tool::FollowUpMessage {
                    text: format!("<skill>\n<name>{name}</name>\nFollow demo-skill rules.\n</skill>"),
                    meta: None,
                }],
                ..ToolOutput::default()
            })
        }
    }
    let skill_tool: Arc<dyn Tool> = Arc::new(MockSkillTool(ToolSpec {
        name: "Skill".into(),
        title: None,
        trigger: None,
        public: true,
        aliases: Vec::new(),
        description: "Skill".into(),
        input_schema: json!({ "type": "object" }),
        annotations: ToolAnnotations::default(),
        parallel_safe: true,
        exclusive_with: Vec::new(),
    }));
    let agent = Arc::new(Agent::default());
    OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent.clone()));
    let world =
        turn_world_full(scripted(&[]), Arc::new(NoMcp), Vec::new(), false, None, Some(vec![skill_tool]), Arc::new(MockFileService::default()), true).await;
    let header = json!({
        "provider": "outside",
        "model": "default",
        "tools": [{ "name": "Skill" }],
        "availableSkills": ["demo-skill"],
    });
    let (id, handle) = started_thread(&world, header).await;

    start_turn(&id, &handle, "please use $demo-skill here today").await;
    until(&world, &handle, "the agent's turn with preloaded skill", || !lock(&agent.turns).is_empty()).await;

    let sent = prompt_text(&lock(&agent.turns)[0].1);
    assert!(sent.contains("<skill>\n<name>demo-skill</name>\nFollow demo-skill rules.\n</skill>"), "{sent}");
    let records = world.rig.store.records(&id);
    let has_skill_row = records.iter().any(|(_, record)| {
        matches!(
            record,
            Record::Item(item)
                if matches!(
                    &item.body,
                    Slot::Inline(body)
                        if body.get("meta").and_then(Value::as_str) == Some("skill")
                            || body.pointer("/meta/source").and_then(Value::as_str) == Some("skill")
                )
        )
    });
    assert!(has_skill_row, "loaded skill body must be persisted as a sourced skill row: {records:?}");
    let has_applied = records.iter().any(|(_, record)| {
        matches!(
            record,
            Record::Amend(amend)
                if matches!(&amend.body, Slot::Inline(body) if body.pointer("/meta/transcript/appliedSkills") == Some(&json!(["demo-skill"])))
        )
    });
    assert!(has_applied, "input row must record appliedSkills: {records:?}");
    // Defect caught: the skill stamp was built from the prompt as typed and replaced the row the turn had already
    // saved with its reminders, so the stored prompt differed from the one the agent was sent.
    assert!(sent.contains("# Current Time"), "{sent}");
    let stored = records
        .iter()
        .rev()
        .find_map(|(_, record)| match record {
            Record::Amend(amend) => match &amend.body {
                Slot::Inline(body) if body.pointer("/meta/transcript/appliedSkills").is_some() => Some(body.to_string()),
                _ => None,
            },
            _ => None,
        })
        .expect("the skill stamp");
    assert!(stored.contains("# Current Time"), "the stored input row keeps the turn's reminders: {stored}");
}

/// The completion reminder `TodoGuards` builds for the first time a turn ends with the one open item "finish migration".
const FINISH_MIGRATION_REMINDER: &str = "<system-reminder>\nYou ended the turn with 1 open todo item(s):\n- finish migration\nContinue them. Mark finished steps done; drop a step only if its requirement was withdrawn or is covered elsewhere; leave blocked steps open.\n(Reminder 1/3)\n</system-reminder>";

/// Outside-agent turns run the Todo completion audit (`guards.completion_reminder`) when unfinished todos remain at
/// turn completion, injecting a continuation round until the agent finishes or the guard stops reminding.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_turn_runs_completion_reminder_on_incomplete_todos() {
    use mixdog_tools::state::todo::{TodoList, TodoPhase, TodoStatus, TodoTask};

    let call = ToolCall { id: "c1".into(), name: "list".into(), arguments: json!({ "path": "." }), native_type: None };
    let agent = Arc::new(Agent { call: Some(call), ..Agent::default() });
    let header = json!({ "provider": "outside", "model": "default", "tools": [{ "name": "list" }], "todoCheck": { "userWait": true } });
    let (world, id, handle) = on_agents_route(&agent, &[], header).await;
    let pending = TodoList {
        phases: vec![TodoPhase {
            name: "Work".to_owned(),
            tasks: vec![TodoTask { content: "finish migration".to_owned(), status: TodoStatus::Pending, note: None }],
        }],
        updated_at_ms: 1,
    };
    *lock(&world.rig.todos.0) = pending;

    assert!(world.directory.queue_channel_notification(&id, "job complete".into()).await);
    until(&world, &handle, "notification while awaiting approval", || !lock(&agent.turns).is_empty()).await;
    assert_eq!(lock(&agent.turns).len(), 1, "a notification cannot end a user wait");

    start_turn(&id, &handle, "do the work").await;
    until(&world, &handle, "completion reminder continuation", || lock(&agent.turns).len() >= 2).await;

    assert_eq!(lock(&agent.turns).len(), 3, "listing files should not rearm the reminder");
    assert!(lock(&agent.results).iter().all(|(_, failed)| !failed));
    let reminder = prompt_text(&lock(&agent.turns)[2].1);
    assert!(reminder.contains(FINISH_MIGRATION_REMINDER), "expected todo completion reminder: {reminder}");
}

/// Outside-agent turns attach matching `TailReminder` rules (such as `claude-opus-5-5` with non-English language) ONLY
/// to the outgoing prompt handed to the agent and never persist the tail reminder onto the stored user row.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_turn_appends_tail_reminder_only_to_outgoing_prompt() {
    let agent = Arc::new(Agent::default());
    let header = json!({
        "provider": "outside",
        "model": "claude-opus-5-5",
        "responseLanguage": { "id": "ko", "name": "Korean" },
    });
    let (world, id, handle) = on_agents_route(&agent, &[], header).await;

    start_turn(&id, &handle, "analyze this").await;
    until(&world, &handle, "tail reminder turn", || !lock(&agent.turns).is_empty()).await;

    let sent = prompt_text(&lock(&agent.turns)[0].1);
    assert!(sent.contains("Write all user-facing text in Korean"), "tail reminder must be attached to outgoing prompt: {sent}");
    let stored_has_tail = world.rig.store.records(&id).iter().any(|(_, record)| match record {
        Record::Item(item) => matches!(&item.body, Slot::Inline(body) if body.to_string().contains("Write all user-facing text in Korean")),
        Record::Amend(amend) => matches!(&amend.body, Slot::Inline(body) if body.to_string().contains("Write all user-facing text in Korean")),
        _ => false,
    });
    assert!(!stored_has_tail, "tail reminder must never be persisted into stored transcript rows");
}

/// A failed `reconcile_turn` during continuation header refresh must fail/stop the continuation instead of
/// falling back to the stale pre-session header (which would otherwise cause `runs.rs` to kill the live ACP process).
#[tokio::test]
async fn outside_turn_continuation_header_refresh_failure_propagates_error_without_stale_fallback() {
    struct RefreshParts {
        result: Mutex<Option<Result<mixdog_store::schema::record::Header, TurnError>>>,
        seen_probe: Mutex<Option<mixdog_store::schema::record::Header>>,
    }

    #[async_trait]
    impl RunParts for RefreshParts {
        async fn assemble(&self, _: AssembleInput<'_>) -> Result<Assembled, TurnError> {
            unreachable!("not used in refresh_continuation_header test")
        }

        async fn reconcile_turn(
            &self,
            _: &ThreadId,
            header: mixdog_store::schema::record::Header,
            _: bool,
        ) -> Result<mixdog_store::schema::record::Header, TurnError> {
            *lock(&self.seen_probe) = Some(header);
            lock(&self.result).take().expect("configured result")
        }
    }

    let mut stale = mixdog_store::schema::record::Header::new();
    stale.insert("provider".into(), json!("outside"));
    stale.insert("pendingRoute".into(), json!({ "provider": "outside", "model": "default" }));

    // 1. Reconcile error must propagate as RunOutcome::Failed and never return the stale header.
    let failing = RefreshParts {
        result: Mutex::new(Some(Err(TurnError {
            message: "failed to read persisted session header".into(),
            data: json!({ "reason": "store_unavailable" }),
            provider_error: None,
        }))),
        seen_probe: Mutex::new(None),
    };
    let cancel = tokio_util::sync::CancellationToken::new();
    let outcome = super::super::outside::refresh_continuation_header(&failing, &ThreadId::from("thr_refresh"), &stale, &cancel).await;
    match outcome {
        Err(RunOutcome::Failed(err)) => {
            assert_eq!(err.message, "failed to read persisted session header");
            assert_eq!(err.data, json!({ "reason": "store_unavailable" }));
        }
        other => panic!("expected RunOutcome::Failed on reconcile error, got {other:?}"),
    }
    let probe = lock(&failing.seen_probe).clone().expect("probe passed to reconcile_turn");
    assert!(!probe.contains_key("pendingRoute"), "pendingRoute must be stripped before reconciling continuation");

    // 2. Successful reconcile returns the refreshed header containing the persisted agentSession.
    let mut refreshed = stale.clone();
    refreshed.shift_remove("pendingRoute");
    refreshed.insert(AGENT_SESSION.into(), json!({ "agent": "antigravity", "sessionId": "sess-live" }));
    let succeeding = RefreshParts { result: Mutex::new(Some(Ok(refreshed))), seen_probe: Mutex::new(None) };
    let ok = super::super::outside::refresh_continuation_header(&succeeding, &ThreadId::from("thr_refresh"), &stale, &cancel).await.expect("refreshed header");
    assert_eq!(ok.get(AGENT_SESSION).and_then(|v| v.get("sessionId")), Some(&json!("sess-live")));

    // 3. Cancellation interrupts cleanly instead of returning a stale header.
    cancel.cancel();
    let cancelled = RefreshParts { result: Mutex::new(None), seen_probe: Mutex::new(None) };
    let interrupted = super::super::outside::refresh_continuation_header(&cancelled, &ThreadId::from("thr_refresh"), &stale, &cancel).await;
    assert!(matches!(interrupted, Err(RunOutcome::Interrupted)), "expected Interrupted, got {interrupted:?}");
}

/// `ConfigSeams` mirroring `run_seams::compact_settings_with` by populating `CompactSettings` from the session header.
struct HeaderCompactConfig;

impl crate::run_host::host_seams::ConfigSeams for HeaderCompactConfig {
    fn hidden_agent(&self, agent: Option<&str>) -> bool {
        crate::run_host::host_seams::ConfigSeams::hidden_agent(&Config, agent)
    }
    fn synced_compaction(&self, header: &mixdog_store::schema::record::Header, install: bool) -> Option<Value> {
        crate::run_host::host_seams::ConfigSeams::synced_compaction(&Config, header, install)
    }
    fn route_config(&self, header: &mixdog_store::schema::record::Header) -> mixdog_app_protocol::v2::thread::ThreadRoute {
        crate::run_host::host_seams::ConfigSeams::route_config(&Config, header)
    }
    fn settings_changes(&self, _: &ThreadId) -> Option<mixdog_core_session::session::turn_ops::SettingsFeed> {
        None
    }
    fn run_settings(&self, thread: &ThreadId, header: &mixdog_store::schema::record::Header) -> crate::run_host::assemble::RunSettings {
        let mut settings = crate::run_host::host_seams::ConfigSeams::run_settings(&Config, thread, header);
        let u64_of = |key: &str| header.get(key).and_then(Value::as_u64);
        settings.compact = Some(mixdog_agent::boundary::CompactSettings {
            auto: true,
            context_window: u64_of("contextWindow"),
            explicit_boundary: u64_of("compactBoundaryTokens"),
            auto_limit: u64_of("autoCompactTokenLimit"),
            last_context_tokens: u64_of("lastContextTokens").filter(|&n| n > 0 && header.get("lastContextTokensStaleAfterCompact") != Some(&Value::Bool(true))),
            token_calibration: 1.0,
            ..Default::default()
        });
        settings
    }
    fn stored_instruction_files(&self) -> Option<Value> {
        None
    }
    fn response_language(&self) -> Option<(String, String)> {
        None
    }
}

/// Continuation rounds inside `drive_outside` must compute `History::compaction_due()` from the refreshed session
/// header instead of passing `due: None`, so context pressure accumulated during round 1 triggers compaction before
/// round 2 runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_turn_continuation_round_computes_compaction_due_from_refreshed_header() {
    use mixdog_tools::state::todo::{TodoList, TodoPhase, TodoStatus, TodoTask};

    let agent = Arc::new(Agent { round1_header_usage: Some((256_000, 256_000)), ..Agent::default() });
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
        Arc::new(Fixed),
        Arc::new(HeaderCompactConfig),
        false,
        None,
    )
    .await;
    let (id, handle) = started_thread(&world, json!({ "provider": "outside", "model": "default" })).await;
    *lock(&world.rig.todos.0) = TodoList {
        phases: vec![TodoPhase {
            name: "Work".to_owned(),
            tasks: vec![TodoTask { content: "finish task".to_owned(), status: TodoStatus::Pending, note: None }],
        }],
        updated_at_ms: 1,
    };

    start_turn(&id, &handle, "do the work").await;
    until(&world, &handle, "continuation round with compaction due", || lock(&agent.turns).len() >= 2).await;

    let seen_due = lock(&agent.seen_due).clone();
    assert!(seen_due.len() >= 2, "expected at least 2 rounds, got {seen_due:?}");
    assert_eq!(seen_due[0], None, "round 1 starts with no prior usage");
    assert_eq!(seen_due[1], Some((256_000, 256_000)), "round 2 must receive compaction_due from refreshed header");
}

/// `History::auto_compaction_trigger` clamps a stale 1M `compactBoundaryTokens` to the live capped `effective_window`,
/// and `History::compact_mid_turn` summarizes live `ModelContext` rows, stores the compaction replacement first, then
/// leaves `agentSession` behind and resets `lastContextTokens` to 0.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_turn_mid_turn_compaction_compacts_live_context_and_clamps_stale_boundary() {
    const HELD: &str = mixdog_core_session::session::turn_ops::AGENT_SESSION;
    let agent = Arc::new(Agent { mid_turn_compact_window: Some(256_000), ..Agent::default() });
    let header = json!({
        "provider": "outside",
        "model": "default",
        "contextWindow": 1_048_576,
        "compactBoundaryTokens": 1_048_576,
        "lastContextTokens": 210_000,
        "todo": { "phases": [{ "name": "Work", "tasks": [
            { "content": "map the modules", "status": "completed" },
            { "content": "write the report", "status": "in_progress" },
        ] }], "updatedAt": 1 },
        HELD: { "agent": "outside", "sessionId": "s-mid" },
    });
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
        Arc::new(Fixed),
        Arc::new(HeaderCompactConfig),
        false,
        None,
    )
    .await;
    let (id, handle) = started_thread(&world, header).await;
    *lock(&world.rig.compaction.heir_rows) = Some(vec![json!({ "role": "user", "content": "mid-turn summary body" })]);

    start_turn(&id, &handle, "long turn work").await;
    until(&world, &handle, "mid-turn compaction", || !lock(&agent.mid_turn_compacted).is_empty()).await;

    let triggers = lock(&agent.seen_auto_triggers).clone();
    assert_eq!(triggers, vec![Some(256_000)], "stale 1M explicit boundary must be clamped to effective_window=256k");

    let compacted = lock(&agent.mid_turn_compacted).clone();
    assert!(matches!(compacted.as_slice(), [Ok(Some(summary))] if summary.contains("mid-turn summary body")), "expected mid-turn summary, got {compacted:?}");
    // The agent that goes on is told where the work stands, as a provider's request is after a compaction: without
    // the step list it plans the task anew after every rollover.
    assert!(
        matches!(compacted.as_slice(), [Ok(Some(summary))] if summary.contains("<todo_state>") && summary.contains("write the report")),
        "the summary carries the open step list: {compacted:?}"
    );
    let live_header = handle.live_header().header();
    assert!(!live_header.contains_key(HELD), "agentSession must be unset on mid-turn compaction");
    assert_eq!(live_header.get("lastContextTokens"), Some(&json!(0)), "lastContextTokens must be reset to 0");

    let records = world.rig.store.records(&id);
    let left = records.iter().position(
        |(_, record)| matches!(record, Record::Meta(meta) if matches!(&meta.change, Slot::Inline(change) if change.unset.iter().any(|key| key == HELD))),
    );
    let stored = records.iter().position(|(_, record)| matches!(record, Record::Compacted(_)));
    let (left, stored) = (left.expect("agentSession unset write"), stored.expect("Record::Compacted write"));
    assert!(stored < left, "Record::Compacted must be committed before agentSession is unset");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_turn_marks_turn_final_only_when_outer_loop_ends() {
    use mixdog_tools::state::todo::{TodoList, TodoPhase, TodoStatus, TodoTask};

    let agent =
        Arc::new(Agent { defer_replies: Mutex::new(VecDeque::from(["first round reply".to_owned(), "final round reply".to_owned()])), ..Agent::default() });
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
        Arc::new(Fixed),
        Arc::new(HeaderCompactConfig),
        false,
        None,
    )
    .await;
    let todos = world.rig.todos.clone();
    *lock(&agent.on_round2) = Some(Box::new(move || {
        *lock(&todos.0) = TodoList::default();
    }));
    *lock(&world.rig.todos.0) = TodoList {
        phases: vec![TodoPhase {
            name: "Work".to_owned(),
            tasks: vec![TodoTask { content: "finish task".to_owned(), status: TodoStatus::Pending, note: None }],
        }],
        updated_at_ms: 1,
    };
    let (id, handle) = started_thread(&world, json!({ "provider": "outside", "model": "default" })).await;
    let covered_before = handle.header_snapshot().get("turnCoverage").cloned();
    start_turn(&id, &handle, "do the work").await;
    settled_turns(&world, &id, &handle, 1, covered_before).await;

    let assistant_frames: Vec<(String, Option<Value>)> = world
        .rig
        .feeds
        .frames(id.as_str())
        .into_iter()
        .filter(|(_, method, params)| method == "item/completed" && params["item"]["type"] == "agentMessage")
        .map(|(_, _, params)| {
            let text = params["item"]["text"].as_str().unwrap_or_default().to_owned();
            let turn_final = params["item"].pointer("/meta/ext/turnFinal").cloned();
            (text, turn_final)
        })
        .collect();
    assert_eq!(
        assistant_frames,
        vec![("first round reply".to_owned(), None), ("final round reply".to_owned(), Some(json!(true)))],
        "continued outside round commits unmarked; only the ending round commits turnFinal"
    );
    // A room reads a member's answer through the reply its turn's end names: an end that names none is an empty answer.
    let end_names_reply =
        world.rig.store.records(&id).iter().any(|(_, record)| serde_json::to_value(record).is_ok_and(|stored| stored.to_string().contains("finalAssistantId")));
    assert!(end_names_reply, "the end of an outside agent's turn names its final reply");
}

/// In-memory `ProcessManager` that returns scripted stdout lines for `HookBus` Stop hooks without spawning OS shells.
struct ScriptedHookProcesses {
    outputs: Mutex<VecDeque<String>>,
    on_spawn: Option<Arc<dyn Fn() + Send + Sync>>,
    next_pid: std::sync::atomic::AtomicU32,
    events: Mutex<std::collections::HashMap<mixdog_protocol::ids::ProcessHandle, Vec<mixdog_core_api::domain::process::ProcessEvent>>>,
}

impl ScriptedHookProcesses {
    fn new(outputs: impl IntoIterator<Item = String>, on_spawn: Option<Arc<dyn Fn() + Send + Sync>>) -> Self {
        Self { outputs: Mutex::new(outputs.into_iter().collect()), on_spawn, next_pid: std::sync::atomic::AtomicU32::new(100), events: Mutex::default() }
    }
}

#[async_trait]
impl mixdog_core_api::domain::process::ProcessManager for ScriptedHookProcesses {
    async fn spawn(
        &self,
        request: mixdog_core_api::domain::process::SpawnRequest,
    ) -> Result<mixdog_core_api::domain::process::SpawnedProcess, mixdog_core_api::domain::process::ProcessError> {
        use mixdog_core_api::domain::process::{ExitStatus, OutputStream, ProcessEvent, ProcessExit, SpawnedProcess};
        if let Some(cb) = &self.on_spawn {
            cb();
        }
        let pid = self.next_pid.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let out = lock(&self.outputs).pop_front().unwrap_or_default();
        let mut seq = 0u64;
        let mut evs = Vec::new();
        if !out.is_empty() {
            seq += 1;
            evs.push(ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: out.into_bytes() });
        }
        seq += 1;
        evs.push(ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
        lock(&self.events).insert(request.handle.clone(), evs);
        Ok(SpawnedProcess { handle: request.handle, pid })
    }

    fn subscribe_holding(
        &self,
        handle: &mixdog_protocol::ids::ProcessHandle,
        from_seq: Option<u64>,
    ) -> Result<
        Box<dyn mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent>>,
        mixdog_core_api::domain::process::ProcessError,
    > {
        self.subscribe(handle, from_seq)
    }

    fn subscribe(
        &self,
        handle: &mixdog_protocol::ids::ProcessHandle,
        from_seq: Option<u64>,
    ) -> Result<
        Box<dyn mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent>>,
        mixdog_core_api::domain::process::ProcessError,
    > {
        let evs = lock(&self.events).get(handle).cloned().ok_or(mixdog_core_api::domain::process::ProcessError::UnknownHandle)?;
        let from = from_seq.unwrap_or(0) as usize;
        Ok(Box::new(mixdog_core_api::domain::mock::VecSource::new(evs.into_iter().skip(from))))
    }

    async fn write_stdin(&self, _: &mixdog_protocol::ids::ProcessHandle, _: Vec<u8>) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
        Ok(())
    }

    fn close_stdin(&self, _: &mixdog_protocol::ids::ProcessHandle) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
        Ok(())
    }

    fn resize_pty(
        &self,
        _: &mixdog_protocol::ids::ProcessHandle,
        _: mixdog_core_api::domain::process::PtySize,
    ) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
        Ok(())
    }

    fn kill(&self, _: &mixdog_protocol::ids::ProcessHandle) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
        Ok(())
    }

    fn list(&self) -> Vec<mixdog_core_api::domain::process::ProcessInfo> {
        Vec::new()
    }
}

#[allow(clippy::disallowed_methods, reason = "Test-only fixture setup: Stop hooks configuration file.")]
fn write_stop_hook_config(workspace: &std::path::Path) {
    let data = workspace.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let config = json!({
        "hooks": {
            "Stop": [{"hooks": [{"type": "command", "command": "mock-stop", "timeout": 10}]}]
        }
    });
    std::fs::write(data.join("hooks.json"), config.to_string()).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_failed_outcome_flushes_pending_final_unmarked() {
    let agent = Arc::new(Agent { defer_replies: Mutex::new(VecDeque::from(["reply before failure".to_owned()])), fail_after_defer: true, ..Agent::default() });
    let (world, id, handle) = on_agents_route(&agent, &[], json!({ "provider": "outside", "model": "default" })).await;
    start_turn(&id, &handle, "go").await;
    until(&world, &handle, "failed run", || {
        world.rig.store.records(&id).iter().any(|(_, r)| matches!(r, Record::Run(run) if run.phase != mixdog_store::schema::record::RunPhase::Started))
    })
    .await;

    let assistant_frames: Vec<(String, Option<Value>)> = world
        .rig
        .feeds
        .frames(id.as_str())
        .into_iter()
        .filter(|(_, method, params)| method == "item/completed" && params["item"]["type"] == "agentMessage")
        .map(|(_, _, params)| {
            let text = params["item"]["text"].as_str().unwrap_or_default().to_owned();
            let turn_final = params["item"].pointer("/meta/ext/turnFinal").cloned();
            (text, turn_final)
        })
        .collect();
    assert_eq!(assistant_frames, vec![("reply before failure".to_owned(), None)], "Failed outcome must flush pending_final once unmarked");
    let run_phases: Vec<_> = world
        .rig
        .store
        .records(&id)
        .into_iter()
        .filter_map(|(_, r)| match r {
            Record::Run(run) if run.phase != mixdog_store::schema::record::RunPhase::Started => Some(run.phase),
            _ => None,
        })
        .collect();
    assert_eq!(run_phases, vec![mixdog_store::schema::record::RunPhase::Failed]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn flush_pending_final_on_cancelled_port_persists_reply_unmarked_and_reports_cancelled() {
    use mixdog_core_session::session::run::{ItemCommit, RunError};

    for turn_final in [false, true] {
        let rig = mixdog_core_session::session::testing::Rig::new();
        let done = Arc::new(tokio::sync::Notify::new());
        let seen_err = Arc::new(Mutex::new(None));
        rig.set_script(Arc::new({
            let (done, seen_err) = (done.clone(), seen_err.clone());
            move |run| {
                let (done, seen_err) = (done.clone(), seen_err.clone());
                Box::pin(async move {
                    run.port.input_durable().await.expect("input durable");
                    let end_port = run.port.closing();
                    let report = super::super::outside::OutsideReport {
                        pending_final: Some(Arc::new(Mutex::new(Some(ItemCommit {
                            iid: new_item_id(),
                            role: Some("assistant".into()),
                            model: true,
                            visible: true,
                            body: json!({ "role": "assistant", "content": format!("reply final={turn_final}") }),
                            prompt: None,
                        })))),
                        ..Default::default()
                    };
                    // Cancel fires right before flush_pending_final sends on `run.port`.
                    run.cancel.cancel();
                    let res = super::super::outside::flush_pending_final(&run.port, &end_port, &report, turn_final).await;
                    *lock(&seen_err) = Some(res);
                    done.notify_one();
                    RunOutcome::Interrupted
                })
            }
        }));
        let directory = SessionDirectory::new(rig.deps());
        let reply =
            directory.request(request("thread/start", json!({ "opId": "op-s", "kind": "task", "projectPath": "/ws" }), "op-s")).await.expect("thread/start");
        let Reply::Subscribe(sub) = reply else { panic!("subscribe") };
        let id = ThreadId::from(sub.result["thread"]["id"].as_str().unwrap());
        let handle = directory.handle(&id).expect("handle");
        handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-1", "input": { "prompt": "go" } }), "op-1")).await.expect("turn/start");
        done.notified().await;
        eventually_on_awaiting(|| "turn idle".to_owned(), &[handle.stepped()], || (!handle.turn_busy()).then_some(())).await;

        assert_eq!(*lock(&seen_err), Some(Err(RunError::Cancelled)), "turn_final={turn_final}");
        let assistant_frames: Vec<(String, Option<Value>)> = rig
            .feeds
            .frames(id.as_str())
            .into_iter()
            .filter(|(_, method, params)| method == "item/completed" && params["item"]["type"] == "agentMessage")
            .map(|(_, _, params)| (params["item"]["text"].as_str().unwrap_or_default().to_owned(), params["item"].pointer("/meta/ext/turnFinal").cloned()))
            .collect();
        assert_eq!(
            assistant_frames,
            vec![(format!("reply final={turn_final}"), None)],
            "cancelled flush must persist the reply exactly once unmarked (turn_final={turn_final})"
        );
        directory.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_cancel_during_stop_hook_preserves_reply_and_ends_interrupted() {
    let agent = Arc::new(Agent { defer_replies: Mutex::new(VecDeque::from(["reply before hook cancel".to_owned()])), ..Agent::default() });
    let cancel_agent = agent.clone();
    HOOK_PROCESSES.with(|slot| {
        *slot.borrow_mut() = Some(Arc::new(ScriptedHookProcesses::new(
            [String::new()],
            Some(Arc::new(move || {
                if let Some(cancel) = lock(&cancel_agent.seen_cancel).clone() {
                    cancel.cancel();
                }
            })),
        )));
    });
    let (world, id, handle) = on_agents_route(&agent, &[], json!({ "provider": "outside", "model": "default" })).await;
    write_stop_hook_config(world.workspace.path());
    start_turn(&id, &handle, "go").await;
    until(&world, &handle, "interrupted run", || {
        world.rig.store.records(&id).iter().any(|(_, r)| matches!(r, Record::Run(run) if run.phase != mixdog_store::schema::record::RunPhase::Started))
    })
    .await;

    let assistant_frames: Vec<(String, Option<Value>)> = world
        .rig
        .feeds
        .frames(id.as_str())
        .into_iter()
        .filter(|(_, method, params)| method == "item/completed" && params["item"]["type"] == "agentMessage")
        .map(|(_, _, params)| (params["item"]["text"].as_str().unwrap_or_default().to_owned(), params["item"].pointer("/meta/ext/turnFinal").cloned()))
        .collect();
    assert_eq!(assistant_frames, vec![("reply before hook cancel".to_owned(), None)]);
    let run_phases: Vec<_> = world
        .rig
        .store
        .records(&id)
        .into_iter()
        .filter_map(|(_, r)| match r {
            Record::Run(run) if run.phase != mixdog_store::schema::record::RunPhase::Started => Some(run.phase),
            _ => None,
        })
        .collect();
    assert_eq!(run_phases, vec![mixdog_store::schema::record::RunPhase::Interrupted]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_steer_flushes_pending_final_atomically_ahead_of_claimed_steer() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let ready = Arc::new(tokio::sync::Notify::new());
    let agent = Arc::new(Agent {
        defer_replies: Mutex::new(VecDeque::from(["round 1 reply".to_owned(), "round 2 final".to_owned()])),
        round1_gate: Some(gate.clone()),
        round1_ready: Some(ready.clone()),
        ..Agent::default()
    });
    let (world, id, handle) = on_agents_route(&agent, &[], json!({ "provider": "outside", "model": "default" })).await;
    let covered_before = handle.header_snapshot().get("turnCoverage").cloned();
    start_turn(&id, &handle, "first prompt").await;
    ready.notified().await;

    // Enqueue a steer while round 1 is active and wait for it to be durable and acked in the actor's queue
    // (without requiring `!handle.turn_busy()`, since round 1 is held open on `gate`).
    let queued = handle
        .request(request("turn/start", json!({ "threadId": id, "opId": "op-steer", "input": { "prompt": "steered follow-up" } }), "op-steer"))
        .await
        .expect("queued steer");
    assert!(matches!(queued, Reply::Value(ref v) if v["kind"] == "queued"), "{queued:?}");
    eventually_on_awaiting(
        || "durable queued steer".to_owned(),
        &[&world.rig.store.committed, handle.stepped()],
        || {
            world
                .rig
                .feeds
                .frames(id.as_str())
                .iter()
                .any(|(_, m, p)| m == "thread/queue/changed" && p["queued"].as_array().is_some_and(|q| !q.is_empty()))
                .then_some(())
        },
    )
    .await;
    gate.notify_one();
    settled_turns(&world, &id, &handle, 1, covered_before).await;

    let completed: Vec<(String, String, Option<Value>)> = world
        .rig
        .feeds
        .frames(id.as_str())
        .into_iter()
        .filter(|(_, method, _)| method == "item/completed")
        .filter_map(|(_, _, params)| {
            let kind = params["item"]["type"].as_str()?.to_owned();
            let text = params["item"]["text"]
                .as_str()
                .or_else(|| params["item"]["content"].as_array().and_then(|arr| arr.first()).and_then(|p| p["text"].as_str()))
                .unwrap_or_default()
                .to_owned();
            let turn_final = params["item"].pointer("/meta/ext/turnFinal").cloned();
            Some((kind, text, turn_final))
        })
        .collect();
    let r1 = completed.iter().position(|(k, t, _)| k == "agentMessage" && t == "round 1 reply").expect("round 1 reply");
    let steer = completed.iter().position(|(k, t, _)| k == "userMessage" && t == "steered follow-up").expect("steer row");
    let r2 = completed.iter().position(|(k, t, _)| k == "agentMessage" && t == "round 2 final").expect("round 2 reply");
    assert!(r1 < steer && steer < r2, "expected round 1 reply -> steer -> round 2 final, got {completed:?}");
    assert_eq!(completed[r1].2, None, "continued round 1 reply must be unmarked");
    assert_eq!(completed[r2].2, Some(json!(true)), "ending round 2 reply must be marked turnFinal");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_stop_hook_notices_follow_unmarked_reply() {
    fn notice_text(p: &Value) -> Option<&str> {
        (p["item"]["type"] == "statusRow" && p["item"]["kind"] == "notice").then(|| p["item"].pointer("/meta/ext/text").and_then(Value::as_str)).flatten()
    }

    // 1. StopVerdict::Ignored (block without reason): reply (unmarked) precedes the warning notice.
    {
        let agent = Arc::new(Agent { defer_replies: Mutex::new(VecDeque::from(["reply before ignored stop".to_owned()])), ..Agent::default() });
        HOOK_PROCESSES.with(|slot| {
            *slot.borrow_mut() = Some(Arc::new(ScriptedHookProcesses::new([r#"{"decision":"block"}"#.to_owned()], None)));
        });
        let (world, id, handle) = on_agents_route(&agent, &[], json!({ "provider": "outside", "model": "default" })).await;
        write_stop_hook_config(world.workspace.path());
        let covered_before = handle.header_snapshot().get("turnCoverage").cloned();
        start_turn(&id, &handle, "go").await;
        settled_turns(&world, &id, &handle, 1, covered_before).await;

        let frames = world.rig.feeds.frames(id.as_str());
        let reply_pos = frames
            .iter()
            .position(|(_, m, p)| m == "item/completed" && p["item"]["type"] == "agentMessage" && p["item"]["text"] == "reply before ignored stop")
            .expect("assistant reply");
        let notice_pos = frames
            .iter()
            .position(|(_, m, p)| m == "item/completed" && notice_text(p).is_some_and(|t| t.contains("without a reason")))
            .expect("StopVerdict::Ignored warning notice");
        assert!(reply_pos < notice_pos, "StopVerdict::Ignored warning must follow the reply: {frames:?}");
        assert_eq!(frames[reply_pos].2["item"].pointer("/meta/ext/turnFinal"), None, "reply followed by notice must be unmarked");
    }

    // 2. STOP_CONTINUATION_LIMIT (9 blocks with reason): final round's reply (unmarked) precedes the limit notice.
    {
        let replies: VecDeque<String> = (1..=9).map(|i| format!("round {i} reply")).collect();
        let hook_outputs: Vec<String> = (1..=9).map(|_| r#"{"decision":"block","reason":"keep going"}"#.to_owned()).collect();
        let agent = Arc::new(Agent { defer_replies: Mutex::new(replies), ..Agent::default() });
        HOOK_PROCESSES.with(|slot| {
            *slot.borrow_mut() = Some(Arc::new(ScriptedHookProcesses::new(hook_outputs, None)));
        });
        let (world, id, handle) = on_agents_route(&agent, &[], json!({ "provider": "outside", "model": "default" })).await;
        write_stop_hook_config(world.workspace.path());
        let covered_before = handle.header_snapshot().get("turnCoverage").cloned();
        start_turn(&id, &handle, "go").await;
        settled_turns(&world, &id, &handle, 1, covered_before).await;

        let frames = world.rig.feeds.frames(id.as_str());
        let reply9_pos = frames
            .iter()
            .position(|(_, m, p)| m == "item/completed" && p["item"]["type"] == "agentMessage" && p["item"]["text"] == "round 9 reply")
            .expect("round 9 reply");
        let limit_notice_pos = frames
            .iter()
            .position(|(_, m, p)| m == "item/completed" && notice_text(p).is_some_and(|t| t.contains("continuations in this turn")))
            .expect("Stop continuation limit notice");
        assert!(reply9_pos < limit_notice_pos, "Stop continuation limit notice must follow round 9 reply: {frames:?}");
        assert!(
            !frames.iter().any(|(_, m, p)| m == "item/completed" && p["item"].pointer("/meta/ext/turnFinal") == Some(&json!(true))),
            "no reply may be marked turnFinal when followed by the continuation-limit notice"
        );
    }
}

/// Regression: when `History::compact_mid_turn` fails (no summary route succeeds), `agentSession` and
/// `lastContextTokens` remain untouched, no `Record::Compacted` is written, continuation rounds within the same turn
/// see compaction suppressed (no storm), the held final reply is still saved once as `turnFinal`, and the next turn
/// follows the normal compaction schedule.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_turn_failed_compaction_keeps_agent_session_and_suppresses_same_turn_storm() {
    use mixdog_tools::state::todo::{TodoList, TodoPhase, TodoStatus, TodoTask};

    const HELD: &str = mixdog_core_session::session::turn_ops::AGENT_SESSION;
    let agent = Arc::new(Agent {
        mid_turn_compact_window: Some(256_000),
        defer_replies: Mutex::new(VecDeque::from(["round 1 kept reply".to_owned(), "round 2 final reply".to_owned()])),
        ..Agent::default()
    });
    let header = json!({
        "provider": "outside",
        "model": "default",
        "contextWindow": 256_000,
        "compactBoundaryTokens": 256_000,
        "lastContextTokens": 256_000,
        HELD: { "agent": "outside", "sessionId": "s-keep" },
    });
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
        Arc::new(Fixed),
        Arc::new(HeaderCompactConfig),
        false,
        None,
    )
    .await;
    let todos = world.rig.todos.clone();
    *lock(&agent.on_round2) = Some(Box::new(move || {
        *lock(&todos.0) = TodoList::default();
    }));
    *lock(&world.rig.todos.0) = TodoList {
        phases: vec![TodoPhase {
            name: "Work".to_owned(),
            tasks: vec![TodoTask { content: "finish work".to_owned(), status: TodoStatus::Pending, note: None }],
        }],
        updated_at_ms: 1,
    };
    let (id, handle) = started_thread(&world, header).await;
    // No compactor / summary route available -> compact_for_heir returns Ok(None) -> compact_mid_turn returns Err.
    *lock(&world.rig.compaction.heir_rows) = None;

    let covered_before = handle.header_snapshot().get("turnCoverage").cloned();
    start_turn(&id, &handle, "long work").await;
    settled_turns(&world, &id, &handle, 1, covered_before).await;

    // Round 1 saw trigger and failed; Round 2 (same turn continuation) saw both due and auto_compaction_trigger suppressed.
    let seen_due = lock(&agent.seen_due).clone();
    assert_eq!(seen_due, vec![Some((256_000, 256_000)), None], "same-turn continuation must suppress compaction_due after failure");
    let seen_triggers = lock(&agent.seen_auto_triggers).clone();
    assert_eq!(seen_triggers, vec![Some(256_000), None], "same-turn continuation must suppress auto_compaction_trigger after failure");
    let compacted = lock(&agent.mid_turn_compacted).clone();
    assert!(compacted.iter().all(Result::is_err), "compaction failed on every attempt: {compacted:?}");

    // Old agentSession and lastContextTokens stayed intact; no Record::Compacted or agentSession unset was written.
    let live_header = handle.live_header().header();
    assert_eq!(live_header.get(HELD).and_then(|v| v.get("sessionId")), Some(&json!("s-keep")), "agentSession must be kept on failure");
    assert_eq!(live_header.get("lastContextTokens"), Some(&json!(256_000)), "lastContextTokens must not be reset on failure");
    let records = world.rig.store.records(&id);
    assert!(!records.iter().any(|(_, r)| matches!(r, Record::Compacted(_))), "no Record::Compacted on failure");
    assert!(
        !records.iter().any(|(_, r)| matches!(r, Record::Meta(meta) if matches!(&meta.change, Slot::Inline(change) if change.unset.iter().any(|k| k == HELD)))),
        "agentSession must not be unset on failure"
    );

    // Final reply was still saved once with turnFinal on the last round.
    let finals: Vec<String> = world
        .rig
        .feeds
        .frames(id.as_str())
        .into_iter()
        .filter_map(|(_, m, p)| {
            (m == "item/completed" && p["item"]["type"] == "agentMessage" && p["item"].pointer("/meta/ext/turnFinal") == Some(&json!(true)))
                .then(|| p["item"]["text"].as_str().unwrap_or_default().to_owned())
        })
        .collect();
    assert_eq!(finals, vec!["round 2 final reply".to_owned()], "held final reply must be saved once with turnFinal");

    // Next turn follows the normal schedule: once a summary route succeeds, Record::Compacted is saved before agentSession is unset.
    *lock(&world.rig.compaction.heir_rows) = Some(vec![json!({ "role": "user", "content": "next turn summary" })]);
    lock(&agent.defer_replies).push_back("turn 2 reply".to_owned());
    let covered_before2 = handle.header_snapshot().get("turnCoverage").cloned();
    let started2 =
        handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-2", "input": { "prompt": "next turn" } }), "op-2")).await.expect("turn/start");
    assert!(matches!(started2, Reply::Value(_)), "turn/start answers a value");
    settled_turns(&world, &id, &handle, 2, covered_before2).await;

    assert_eq!(lock(&agent.seen_due).last().copied(), Some(Some((256_000, 256_000))), "next turn resumes normal compaction schedule");
    assert!(!handle.live_header().header().contains_key(HELD), "agentSession unset once summary is saved on next turn");
    let records2 = world.rig.store.records(&id);
    let stored = records2.iter().position(|(_, r)| matches!(r, Record::Compacted(_))).expect("Record::Compacted on next turn");
    let left = records2
        .iter()
        .position(|(_, r)| matches!(r, Record::Meta(meta) if matches!(&meta.change, Slot::Inline(change) if change.unset.iter().any(|k| k == HELD))))
        .expect("agentSession unset on next turn");
    assert!(stored < left, "summary must be stored before agentSession is unset");
}

/// Regression: cancelling a turn while `History::compact_mid_turn` is parked on `ProducerMsg::Compacted` (so the
/// compaction future is dropped before `fold_compacted` or any trailing step can run) still commits `Record::Compacted`
/// and the `Record::Meta` unsetting `agentSession` + resetting `lastContextTokens = 0` atomically in one outbox unit,
/// with `Record::Compacted` preceding `Record::Meta`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_turn_cancel_right_after_compaction_commit_leaves_session_unset_atomically() {
    const HELD: &str = mixdog_core_session::session::turn_ops::AGENT_SESSION;
    let compact_cancelled = Arc::new(tokio::sync::Notify::new());
    let agent = Arc::new(Agent { mid_turn_compact_window: Some(256_000), mid_turn_compact_cancelled: Some(compact_cancelled.clone()), ..Agent::default() });
    let header = json!({
        "provider": "outside",
        "model": "default",
        "promptIdentity": {},
        "promptStable": "stable before cancel",
        "contextWindow": 256_000,
        "compactBoundaryTokens": 256_000,
        "lastContextTokens": 210_000,
        HELD: { "agent": "outside", "sessionId": "s-cancel-atomic" },
    });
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
        Arc::new(Fixed),
        Arc::new(HeaderCompactConfig),
        false,
        None,
    )
    .await;
    let (id, handle) = started_thread(&world, header).await;
    *lock(&world.rig.compaction.heir_rows) = Some(vec![json!({ "role": "user", "content": "atomic cancel summary" })]);

    // Hold the outbox batch containing Record::Compacted before it finishes committing.
    let (arrived, go) = world.rig.store.hold_record(|record| matches!(record, Record::Compacted(_)));
    start_turn(&id, &handle, "cancel during compaction").await;

    tokio::time::timeout(Duration::from_secs(10), arrived.notified()).await.expect("Record::Compacted batch reached store");
    // Cancel the turn and prove `compact_mid_turn`'s future is dropped before the paused commit is released.
    let cancel = lock(&agent.seen_cancel).clone().expect("turn cancel token captured");
    cancel.cancel();
    tokio::time::timeout(Duration::from_secs(10), compact_cancelled.notified()).await.expect("compact_mid_turn future dropped on cancel before commit release");
    go.send(()).expect("release held compaction batch");
    until(&world, &handle, "interrupted run after compaction cancel", || {
        world.rig.store.records(&id).iter().any(|(_, r)| matches!(r, Record::Run(run) if run.phase != mixdog_store::schema::record::RunPhase::Started))
            && !handle.live_header().header().contains_key(HELD)
    })
    .await;

    let live_header = handle.live_header().header();
    assert!(!live_header.contains_key(HELD), "agentSession must be unset atomically with Record::Compacted even when cancelled");
    assert_eq!(live_header.get("lastContextTokens"), Some(&json!(0)), "lastContextTokens must be reset atomically with Record::Compacted");
    assert_eq!(
        live_header.get("compactionFoldPending"),
        Some(&json!(true)),
        "compactionFoldPending must still be marked atomically when promptIdentity is present"
    );

    let records = world.rig.store.records(&id);
    let stored = records.iter().position(|(_, r)| matches!(r, Record::Compacted(_))).expect("Record::Compacted written");
    let left = records
        .iter()
        .position(|(_, r)| {
            matches!(
                r,
                Record::Meta(meta)
                    if matches!(&meta.change, Slot::Inline(change)
                        if change.unset.iter().any(|k| k == HELD)
                            && change.set.get("lastContextTokens") == Some(&json!(0)))
            )
        })
        .expect("atomic Record::Meta unsetting agentSession and resetting lastContextTokens");
    assert!(stored < left, "Record::Compacted ({stored}) must precede paired Record::Meta ({left})");
}

/// Regression: when `History::compact` returns `Ok(None)` (nothing to compact), same-turn continuation rounds suppress
/// `compaction_due` and `auto_compaction_trigger` rather than retrying on every round.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_turn_compaction_ok_none_suppresses_same_turn_retries() {
    use mixdog_tools::state::todo::{TodoList, TodoPhase, TodoStatus, TodoTask};

    let agent =
        Arc::new(Agent { defer_replies: Mutex::new(VecDeque::from(["round 1 reply".to_owned(), "round 2 final reply".to_owned()])), ..Agent::default() });
    let header = json!({
        "provider": "outside",
        "model": "default",
        "contextWindow": 256_000,
        "compactBoundaryTokens": 256_000,
        "lastContextTokens": 256_000,
    });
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
        Arc::new(Fixed),
        Arc::new(HeaderCompactConfig),
        false,
        None,
    )
    .await;
    let todos = world.rig.todos.clone();
    *lock(&agent.on_round2) = Some(Box::new(move || {
        *lock(&todos.0) = TodoList::default();
    }));
    *lock(&world.rig.todos.0) = TodoList {
        phases: vec![TodoPhase {
            name: "Work".to_owned(),
            tasks: vec![TodoTask { content: "finish work".to_owned(), status: TodoStatus::Pending, note: None }],
        }],
        updated_at_ms: 1,
    };
    let (id, handle) = started_thread(&world, header).await;

    // First turn has no prior non-system conversation: `compact()` returns `Ok(None)`, setting `compaction_failed`.
    let covered_before = handle.header_snapshot().get("turnCoverage").cloned();
    start_turn(&id, &handle, "compact").await;
    settled_turns(&world, &id, &handle, 1, covered_before).await;

    let compactions = lock(&agent.compacted).clone();
    assert!(matches!(compactions.first(), Some(Ok(None))), "expected Ok(None) on empty conversation: {compactions:?}");
    assert_eq!(lock(&agent.seen_due).clone(), vec![None, None], "compaction_due must be suppressed immediately after Ok(None) and on continuation round");
}

/// Defect 1: `turn/start` invokes `OutsideAgents::reserve_standby` synchronously inside `RunHostFactory::start`
/// BEFORE the `turn/start` ACK returns, and releases the RAII reservation when the turn ends.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn turn_start_reserves_outside_standby_before_ack_and_releases_on_turn_end() {
    let agent = Arc::new(Agent { hold: true, ..Agent::default() });
    let header = json!({ "provider": "outside", "model": "default" });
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
        Arc::new(Fixed),
        Arc::new(HeaderCompactConfig),
        false,
        None,
    )
    .await;
    let (id, handle) = started_thread(&world, header).await;

    let handed = agent.handed.notified();
    start_turn(&id, &handle, "hello").await;
    // Immediately upon `turn/start` ACK — even before `handed` completes — the standby reservation must already be held.
    assert_eq!(agent.reserved_active.load(Ordering::SeqCst), 1, "standby must be reserved before turn/start ACKs");
    assert_eq!(*lock(&agent.reserved_log), vec![(id.clone(), "outside".to_owned())]);

    handed.await;
    let ctx = CallContext::connection(ConnectionId(1), mixdog_protocol::Origin::Local, mixdog_rt::CancellationToken::new());
    handle.stop(mixdog_core_api::thread::Stop { turn: None, restore_prompt: Some(false), submission_id: None, ctx }).await.expect("stop");
    until(&world, &handle, "the stopped turn's end", || true).await;
    assert_eq!(agent.reserved_active.load(Ordering::SeqCst), 0, "RAII standby reservation must drop when turn settles");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_terminal_drain_distinguishes_task_notifications_from_user_steers() {
    use mixdog_agent::agent_tool::flow::seams::OwnerNotify as _;

    // 1. Mixed background-completion notification + user steer drained together at Terminal drain:
    // the agent must receive them as distinct, clearly labeled blocks rather than one plain user string.
    {
        let gate = Arc::new(tokio::sync::Notify::new());
        let ready = Arc::new(tokio::sync::Notify::new());
        let agent = Arc::new(Agent {
            defer_replies: Mutex::new(VecDeque::from(["round 1 reply".to_owned(), "round 2 final".to_owned()])),
            round1_gate: Some(gate.clone()),
            round1_ready: Some(ready.clone()),
            ..Agent::default()
        });
        let (world, id, handle) = on_agents_route(&agent, &[], json!({ "provider": "outside", "model": "default" })).await;
        let covered_before = handle.header_snapshot().get("turnCoverage").cloned();
        start_turn(&id, &handle, "first prompt").await;
        ready.notified().await;

        let notice = "<task-notification>\n<task-id>bg_7</task-id>\n<status>completed</status>\n<summary>worker finished</summary>\n</task-notification>";
        let meta = json!({ "execution_surface": "agent", "execution_id": "bg_7", "status": "completed" });
        assert!(mixdog_core_session::session::agent_registry::flow::SessionCompletions::new(world.directory.clone()).notify(id.as_str(), notice, &meta));
        let queued = handle
            .request(request("turn/start", json!({ "threadId": id, "opId": "op-steer-mixed", "input": { "prompt": "also check the logs" } }), "op-steer-mixed"))
            .await
            .expect("queued steer");
        assert!(matches!(queued, Reply::Value(ref v) if v["kind"] == "queued"), "{queued:?}");
        eventually_on_awaiting(
            || "durable notification + steer queued".to_owned(),
            &[&world.rig.store.committed, handle.stepped()],
            || {
                let (queued, unacked) = handle.queue_durable_counts();
                (queued >= 2 && unacked == 0).then_some(())
            },
        )
        .await;
        gate.notify_one();
        settled_turns(&world, &id, &handle, 1, covered_before).await;

        let turns = lock(&agent.turns).clone();
        assert_eq!(turns.len(), 2, "expected initial round + terminal-drained continuation round: {turns:?}");
        let round2_input = &turns[1].1;
        let parts = round2_input["content"].as_array().expect("mixed notification + steer must be distinct content blocks, not one joined string");
        let texts: Vec<&str> = parts.iter().filter_map(|p| p.get("text").and_then(Value::as_str)).collect();
        let notif_block = texts.iter().copied().find(|t| t.contains("<task-id>bg_7</task-id>")).expect("notification block");
        let user_block = texts.iter().copied().find(|t| t.contains("also check the logs")).expect("user steer block");
        assert_ne!(notif_block, user_block, "notification and user steer must not be concatenated into one block");
        assert!(
            notif_block.contains("[Background task notification — from the runtime, not the user]"),
            "notification must be labeled as runtime: {notif_block}"
        );
        assert!(!notif_block.contains("[User message received while you were working]"), "notification must not be labeled as user speech: {notif_block}");
        assert!(user_block.contains("[User message received while you were working]"), "user steer must be labeled as user speech: {user_block}");
        assert!(!user_block.contains("[Background task notification"), "user steer must not carry notification label: {user_block}");
    }

    // 2. Notification-only Terminal drain: carries `meta.source = "task-notification"` and runtime label, never plain user speech.
    {
        let gate = Arc::new(tokio::sync::Notify::new());
        let ready = Arc::new(tokio::sync::Notify::new());
        let agent = Arc::new(Agent {
            defer_replies: Mutex::new(VecDeque::from(["round 1 reply".to_owned(), "round 2 final".to_owned()])),
            round1_gate: Some(gate.clone()),
            round1_ready: Some(ready.clone()),
            ..Agent::default()
        });
        let (world, id, handle) = on_agents_route(&agent, &[], json!({ "provider": "outside", "model": "default" })).await;
        let covered_before = handle.header_snapshot().get("turnCoverage").cloned();
        start_turn(&id, &handle, "first prompt").await;
        ready.notified().await;

        let notice = "<task-notification>\n<task-id>bg_8</task-id>\n<status>completed</status>\n<summary>only notification</summary>\n</task-notification>";
        let meta = json!({ "execution_surface": "agent", "execution_id": "bg_8", "status": "completed" });
        assert!(mixdog_core_session::session::agent_registry::flow::SessionCompletions::new(world.directory.clone()).notify(id.as_str(), notice, &meta));
        eventually_on_awaiting(
            || "durable notification queued".to_owned(),
            &[&world.rig.store.committed, handle.stepped()],
            || {
                let (queued, unacked) = handle.queue_durable_counts();
                (queued >= 1 && unacked == 0).then_some(())
            },
        )
        .await;
        gate.notify_one();
        settled_turns(&world, &id, &handle, 1, covered_before).await;

        let turns = lock(&agent.turns).clone();
        assert_eq!(turns.len(), 2, "expected initial round + notification continuation round: {turns:?}");
        let round2_input = &turns[1].1;
        assert_eq!(round2_input.pointer("/meta/source").and_then(Value::as_str), Some("task-notification"));
        let parts = round2_input["content"].as_array().expect("notification-only input carries structured block");
        let notif_block = parts[0]["text"].as_str().expect("notification text");
        assert!(notif_block.contains("[Background task notification — from the runtime, not the user]"), "{notif_block}");
        assert!(notif_block.contains("<task-id>bg_8</task-id>"), "{notif_block}");
        assert!(!notif_block.contains("[User message received while you were working]"), "{notif_block}");
    }
}

/// Finding 1b / 6 regression: a Terminal-drain batch mixing a typed user steer, a background-task notification,
/// and a runtime meta prompt (`SteerMode::Prompt` without `TYPED`, e.g. Goal deadline warning) labels each
/// truthfully and omits `[delivery: ...]` on ordinary deliveries while preserving it on uncertain redeliveries.
#[test]
fn outside_terminal_drain_distinguishes_user_steers_notifications_and_meta_prompts() {
    use mixdog_agent::env::SteerMode;
    use mixdog_core_api::ids::QueuedId;
    use mixdog_core_session::session::SteerInput;

    let steers = vec![
        SteerInput {
            queued_ids: vec![QueuedId::from("q-typed-user")],
            content: json!("also check the logs"),
            text: None,
            mode: SteerMode::Prompt,
            execution: None,
            submitted_at: None,
            message_id: None,
            originals_missing: 0,
            transcript_meta: Some(json!({ mixdog_agent::message_row::TYPED: true })),
            redelivery: false,
        },
        SteerInput {
            queued_ids: vec![QueuedId::from("q-bg-notif")],
            content: json!("<task-notification><task-id>bg_11</task-id></task-notification>"),
            text: None,
            mode: SteerMode::TaskNotification,
            execution: Some(json!({ "execution_id": "bg_11" })),
            submitted_at: None,
            message_id: None,
            originals_missing: 0,
            transcript_meta: None,
            redelivery: false,
        },
        SteerInput {
            queued_ids: vec![QueuedId::from("q-goal-meta")],
            content: json!("<goal_deadline>deadline approaching</goal_deadline>"),
            text: None,
            mode: SteerMode::Prompt,
            execution: None,
            submitted_at: None,
            message_id: None,
            originals_missing: 0,
            transcript_meta: None,
            redelivery: false,
        },
    ];
    let out = super::outside::input_from_steers(&steers, &[]);
    let parts = out["content"].as_array().expect("mixed batch emits distinct blocks");
    assert_eq!(parts.len(), 3, "{parts:?}");
    let user = parts[0]["text"].as_str().expect("user block");
    let notif = parts[1]["text"].as_str().expect("notification block");
    let meta = parts[2]["text"].as_str().expect("meta prompt block");

    assert!(!user.contains("[delivery:"), "ordinary delivery must not add delivery tag: {user}");
    assert!(user.contains("[User message received while you were working]\nalso check the logs"), "{user}");
    assert!(!user.contains("[Runtime notice") && !user.contains("[Background task notification"), "{user}");

    assert!(!notif.contains("[delivery:"), "notification must not add delivery tag: {notif}");
    assert!(notif.contains("[Background task notification — from the runtime, not the user]"), "{notif}");
    assert!(notif.contains("<task-id>bg_11</task-id>"), "{notif}");
    assert!(!notif.contains("[User message received while you were working]"), "{notif}");

    assert!(!meta.contains("[delivery:"), "meta prompt must not add delivery tag: {meta}");
    assert!(meta.contains("[Runtime notice — from the runtime, not the user]"), "{meta}");
    assert!(meta.contains("<goal_deadline>deadline approaching</goal_deadline>"), "{meta}");
    assert!(!meta.contains("[User message received while you were working]"), "meta prompt must not be labeled as user speech: {meta}");
}

/// Finding 3 regression: stopping a turn after round 1 completes and Terminal drain peeks queued steers —
/// before the continuation prompt is actually sent (e.g. during header refresh or pre-prompt setup) —
/// must leave those steers queued across the interrupted turn (neither dequeued nor recorded before
/// `RunPhase::Interrupted`) so a subsequent turn still delivers them, while flushing round 1's reply unmarked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_terminal_drain_keeps_steers_queued_when_stopped_before_prompt_send() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let ready = Arc::new(tokio::sync::Notify::new());
    let agent = Arc::new(Agent {
        defer_replies: Mutex::new(VecDeque::from(["round 1 reply".to_owned(), "turn 2 reply".to_owned()])),
        round1_gate: Some(gate.clone()),
        round1_ready: Some(ready.clone()),
        round2_cancel_before_prompt: true,
        ..Agent::default()
    });
    let (world, id, handle) = on_agents_route(&agent, &[], json!({ "provider": "outside", "model": "default" })).await;
    start_turn(&id, &handle, "first prompt").await;
    ready.notified().await;

    let queued = handle
        .request(request(
            "turn/start",
            json!({ "threadId": id, "opId": "op-terminal-stop", "input": { "prompt": "survive pre-prompt cancel" } }),
            "op-terminal-stop",
        ))
        .await
        .expect("queued steer");
    assert!(matches!(queued, Reply::Value(ref v) if v["kind"] == "queued"), "{queued:?}");
    eventually_on_awaiting(
        || "durable queued steer".to_owned(),
        &[&world.rig.store.committed, handle.stepped()],
        || {
            world
                .rig
                .feeds
                .frames(id.as_str())
                .iter()
                .any(|(_, m, p)| m == "thread/queue/changed" && p["queued"].as_array().is_some_and(|q| !q.is_empty()))
                .then_some(())
        },
    )
    .await;

    gate.notify_one();
    // Turn 1 interrupts in round 2 before prompt send; the steer stays queued and drives Turn 2 to completion.
    until(&world, &handle, "interrupted turn 1 followed by surviving turn 2", || {
        let frames = world.rig.feeds.frames(id.as_str());
        frames.iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "interrupted")
            && frames.iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "completed")
    })
    .await;

    let records = world.rig.store.records(&id);
    let interrupted_idx = records
        .iter()
        .position(|(_, r)| matches!(r, Record::Run(run) if run.phase == mixdog_store::schema::record::RunPhase::Interrupted))
        .expect("turn 1 interrupted record");
    let round1_reply_idx = records
        .iter()
        .position(|(_, r)| matches!(r, Record::Item(item) if format!("{:?}", item.body).contains("round 1 reply")))
        .expect("round 1 reply flushed before turn 1 ended");
    assert!(round1_reply_idx < interrupted_idx, "round 1 reply must be preserved before turn 1 interrupts");

    let dequeue_idx =
        records.iter().position(|(_, r)| matches!(r, Record::Queue(q) if q.entry.is_none())).expect("surviving steer eventually dequeued for turn 2");
    assert!(
        dequeue_idx > interrupted_idx,
        "unsent terminal steer must NOT be dequeued before turn 1 interrupts (dequeue={dequeue_idx}, interrupted={interrupted_idx})"
    );

    let steer_item_idx = records
        .iter()
        .position(|(_, r)| matches!(r, Record::Item(item) if format!("{:?}", item.body).contains("survive pre-prompt cancel")))
        .expect("surviving steer recorded for turn 2");
    assert!(
        steer_item_idx > interrupted_idx,
        "unsent terminal steer must NOT be recorded in transcript before turn 1 interrupts (item={steer_item_idx}, interrupted={interrupted_idx})"
    );
    assert!(
        records.iter().any(|(_, r)| matches!(r, Record::Item(item) if format!("{:?}", item.body).contains("turn 2 reply"))),
        "surviving steer must complete in turn 2"
    );
}

/// Between-turn `hand_over()` attaches the compaction Goal/todo reminder when it summarizes a
/// prior conversation, matching `compact()` and `compact_mid_turn()`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn between_turn_hand_over_carries_compaction_goal_and_todo_reminder() {
    let agent = Arc::new(Agent { hand_over: true, ..Agent::default() });
    let header = json!({
        "provider": "scripted",
        "model": "m",
        "todo": { "phases": [{ "name": "Work", "tasks": [{ "content": "write the report", "status": "in_progress" }] }], "updatedAt": 1 },
    });
    let (world, id, handle) = on_agents_route(&agent, &["first answer"], header).await;

    start_turn(&id, &handle, "first question").await;
    until(&world, &handle, "the first turn's answer", || !lock(&world.ledger.0).is_empty()).await;

    *lock(&world.rig.compaction.heir_rows) = Some(vec![json!({ "role": "user", "content": "summary of turn 1" })]);
    *lock(&world.live_settings) = json!({ "provider": "outside", "model": "default" }).as_object().expect("a route").clone();
    let started =
        handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-2", "input": { "prompt": "continue" } }), "op-2")).await.expect("turn/start");
    assert!(matches!(started, Reply::Value(_)), "turn/start answers a value");
    until(&world, &handle, "the agent's hand-over turn", || !lock(&agent.turns).is_empty()).await;

    let handed = lock(&agent.handed_over).clone();
    assert!(
        matches!(handed.as_slice(), [(true, Ok(Some(summary)))] if summary.contains("summary of turn 1") && summary.contains("<todo_state>") && summary.contains("write the report")),
        "between-turn hand_over must carry the compaction todo reminder: {handed:?}"
    );
}

/// Finding 2 regression: once Terminal steering claims a queued entry as "sending" for the
/// continuation prompt, `thread/queue/delete` (both composer restore and plain delete) must not
/// return or remove it while delivery is in flight, and the continuation prompt commits it once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_terminal_sending_steer_cannot_be_restored_or_deleted_while_in_flight() {
    let r1_gate = Arc::new(tokio::sync::Notify::new());
    let r1_ready = Arc::new(tokio::sync::Notify::new());
    let r2_gate = Arc::new(tokio::sync::Notify::new());
    let r2_ready = Arc::new(tokio::sync::Notify::new());
    let agent = Arc::new(Agent {
        defer_replies: Mutex::new(VecDeque::from(["round 1 reply".to_owned(), "round 2 reply".to_owned()])),
        round1_gate: Some(r1_gate.clone()),
        round1_ready: Some(r1_ready.clone()),
        round2_pre_prompt_ready: Some(r2_ready.clone()),
        round2_pre_prompt_gate: Some(r2_gate.clone()),
        ..Agent::default()
    });
    let (world, id, handle) = on_agents_route(&agent, &[], json!({ "provider": "outside", "model": "default" })).await;
    start_turn(&id, &handle, "first prompt").await;
    r1_ready.notified().await;

    let queued = handle
        .request(request(
            "turn/start",
            json!({
                "threadId": id,
                "opId": "op-sending-steer",
                "input": { "prompt": "in-flight terminal steer", "options": { "clientSubmissionId": "sub-sending-1" } }
            }),
            "op-sending-steer",
        ))
        .await
        .expect("queued steer");
    assert!(matches!(queued, Reply::Value(ref v) if v["kind"] == "queued"), "{queued:?}");
    eventually_on_awaiting(
        || "durable queued steer before round 1 ends".to_owned(),
        &[&world.rig.store.committed, handle.stepped()],
        || (handle.queue_durable_counts().0 == 1).then_some(()),
    )
    .await;
    let qid = world
        .rig
        .store
        .records(&id)
        .into_iter()
        .find_map(|(_, r)| match r {
            Record::Queue(q) if q.action == mixdog_store::schema::record::QueueAction::Enqueue => Some(q.qid.as_str().to_owned()),
            _ => None,
        })
        .expect("durable queue id");

    // Round 1 finishes -> outside.rs claims the steer as "sending" and pauses inside Round 2 before `on_prompt_sent`.
    r1_gate.notify_one();
    r2_ready.notified().await;

    // While claimed "sending", restoring all queued items or restoring/deleting by qid must not return or remove it.
    let restore_all = handle
        .request(request("thread/queue/delete", json!({ "threadId": id, "opId": "op-restore-all", "restore": true, "currentText": "" }), "op-restore-all"))
        .await
        .expect("restore all returns empty reply");
    assert!(
        matches!(restore_all, Reply::Value(ref v) if v["count"] == 0 && v["text"] == "" && v["ids"].as_array().is_some_and(Vec::is_empty)),
        "sending steer must not be returned to composer by restore-all: {restore_all:?}"
    );
    let restore_one = handle
        .request(request(
            "thread/queue/delete",
            json!({ "threadId": id, "opId": "op-restore-one", "queuedId": qid, "restore": true, "currentText": "" }),
            "op-restore-one",
        ))
        .await
        .expect("restore by id returns empty reply");
    assert!(
        matches!(restore_one, Reply::Value(ref v) if v["count"] == 0 && v["text"] == "" && v["ids"].as_array().is_some_and(Vec::is_empty)),
        "sending steer must not be returned to composer by id: {restore_one:?}"
    );
    let delete_one = handle
        .request(request("thread/queue/delete", json!({ "threadId": id, "opId": "op-delete-one", "queuedId": qid, "restore": false }), "op-delete-one"))
        .await;
    assert!(
        matches!(delete_one, Err(mixdog_core_api::error::CoreError::QueuedEntryNotFound { .. })),
        "plain delete of a sending steer must be refused as not found: {delete_one:?}"
    );

    // Allow Round 2 to invoke `on_prompt_sent` and complete.
    r2_gate.notify_one();
    until(&world, &handle, "turn 1 completes after round 2", || {
        world.rig.feeds.frames(id.as_str()).iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "completed")
    })
    .await;

    let turns = lock(&agent.turns).clone();
    assert_eq!(turns.len(), 2, "round 1 + round 2 continuation: {turns:?}");
    let round2_input = turns[1].1.to_string();
    assert!(!round2_input.contains("[delivery:"), "ordinary first delivery must not add delivery tag: {round2_input}");
    assert!(round2_input.contains("in-flight terminal steer"), "{round2_input}");

    let records = world.rig.store.records(&id);
    let cancelled_dequeues = records
        .iter()
        .filter(|(_, r)| {
            matches!(
                r,
                Record::Queue(q)
                    if q.qid.as_str() == qid
                        && q.action == mixdog_store::schema::record::QueueAction::Dequeue
                        && q.reason == Some(mixdog_store::schema::record::DequeueReason::Cancelled)
            )
        })
        .count();
    assert_eq!(cancelled_dequeues, 0, "sending steer must never be cancelled-dequeued");
    let steer_rows = records
        .iter()
        .filter(|(_, r)| {
            matches!(
                r,
                Record::Item(item)
                    if matches!(&item.body, Slot::Inline(body) if body["role"] == "user" && body["content"] == "in-flight terminal steer")
            )
        })
        .count();
    assert_eq!(steer_rows, 1, "in-flight steer must commit to transcript exactly once");
    assert_eq!(handle.queue_durable_counts(), (0, 0), "queue must be empty after commit");
}

/// A queued entry restored after a restart:
/// - An ordinary queued entry (never dispatched before crash) runs automatically with the user's words
///   unchanged (no `[delivery: ...]` tag and no `meta.deliveryIds`).
/// - An entry whose dispatch was already in flight before the crash (`dispatchIntent` present) is held
///   uncertain on restart and carries `[delivery: <id> — ignore if already received]` (matching
///   `clientSubmissionId` when present, else `qid`) only when the user explicitly resends it, while
///   keeping the stored user transcript row free of the tag text.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_restored_queue_entry_after_restart_carries_delivery_tag() {
    for (case_name, submission_id, prompt_text) in
        [("with-submission-id", Some("sub-restart-tag-1"), "survive restart with submission id"), ("fallback-qid", None, "survive restart with qid")]
    {
        let gate = Arc::new(tokio::sync::Notify::new());
        let ready = Arc::new(tokio::sync::Notify::new());
        let agent1 = Arc::new(Agent { round1_gate: Some(gate.clone()), round1_ready: Some(ready.clone()), ..Agent::default() });
        let (world1, id, handle1) = on_agents_route(&agent1, &[], json!({ "provider": "outside", "model": "default" })).await;
        start_turn(&id, &handle1, "initial prompt").await;
        ready.notified().await;

        let input = match submission_id {
            Some(sub) => json!({ "prompt": prompt_text, "options": { "clientSubmissionId": sub } }),
            None => json!({ "prompt": prompt_text }),
        };
        let queued = handle1
            .request(request("turn/start", json!({ "threadId": id, "opId": format!("op-q-{case_name}"), "input": input }), &format!("op-q-{case_name}")))
            .await
            .expect("queued steer");
        assert!(matches!(queued, Reply::Value(ref v) if v["kind"] == "queued"), "{case_name}: {queued:?}");
        eventually_on_awaiting(
            || format!("{case_name}: durable queued steer"),
            &[&world1.rig.store.committed, handle1.stepped()],
            || (handle1.queue_durable_counts().0 == 1).then_some(()),
        )
        .await;

        // Snapshot durable records right at the simulated crash point (turn 1 running, steer durably queued, no dequeue).
        let on_disk = world1.rig.store.records(&id);
        let (qid_id, queued_entry) = on_disk
            .iter()
            .find_map(|(_, r)| match r {
                Record::Queue(q) if q.action == mixdog_store::schema::record::QueueAction::Enqueue => {
                    let Slot::Inline(entry) = q.entry.as_ref()? else { return None };
                    Some((q.qid.clone(), entry.clone()))
                }
                _ => None,
            })
            .expect("durable queue entry");
        let qid = qid_id.as_str().to_owned();
        assert!(
            !on_disk.iter().any(|(_, r)| matches!(r, Record::Queue(q) if q.action == mixdog_store::schema::record::QueueAction::Dequeue)),
            "{case_name}: steer must still be queued at crash point"
        );

        gate.notify_one();
        world1.directory.shutdown().await;

        // (a) Ordinary queued entry (never dispatched before crash): auto-runs after restart with exact user words
        // and no `[delivery: ...]` tag.
        {
            let agent2 = Arc::new(Agent::default());
            OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent2.clone()));
            let world2 = turn_world_full(scripted(&[]), Arc::new(NoMcp), Vec::new(), false, None, None, Arc::new(MockFileService::default()), false).await;
            for (_, record) in &on_disk {
                world2.rig.store.append_record(&id, record.clone());
            }
            let handle2 = world2.directory.open_handle(&id, &CallContext::internal("test")).await.expect("open_handle");
            eventually_on_awaiting(|| format!("{case_name}: crash recovery completes (ordinary)"), &[handle2.stepped()], || handle2.recovered().then_some(()))
                .await;
            let resumed = handle2
                .request(request("thread/resume", json!({ "threadId": id, "window": { "lastItems": 32 } }), &format!("op-resume-ord-{case_name}")))
                .await
                .expect("thread/resume");
            assert!(matches!(resumed, Reply::Subscribe(_)), "{case_name}: {resumed:?}");

            until(&world2, &handle2, &format!("{case_name}: ordinary restarted queue entry completes"), || {
                !lock(&agent2.turns).is_empty()
                    && world2.rig.feeds.frames(id.as_str()).iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "completed")
            })
            .await;

            let turns = lock(&agent2.turns).clone();
            assert_eq!(turns.len(), 1, "{case_name}: expected restored ordinary entry to run once: {turns:?}");
            assert_eq!(
                turns[0].1["content"].as_str(),
                Some(prompt_text),
                "{case_name}: ordinary restored entry must send user's words unchanged without delivery tag: {:?}",
                turns[0].1
            );
            assert!(turns[0].1.pointer("/meta/deliveryIds").is_none(), "{case_name}: ordinary outgoing prompt must not carry meta.deliveryIds");
            let stored_row = world2
                .rig
                .store
                .records(&id)
                .into_iter()
                .find_map(|(_, r)| match r {
                    Record::Item(item) => match item.body {
                        Slot::Inline(body) if body["role"] == "user" && body["content"].as_str() == Some(prompt_text) => Some(body),
                        _ => None,
                    },
                    _ => None,
                })
                .expect("stored user transcript row for ordinary restored entry");
            assert!(stored_row.pointer("/meta/deliveryIds").is_none(), "{case_name}: ordinary stored row must not carry meta.deliveryIds: {stored_row}");
            world2.directory.shutdown().await;
        }

        // (b) Crash-uncertain entry (`dispatchIntent` durably journaled before crash): held on restart and carries
        // `[delivery: <expected_id> — ignore if already received]` only when explicitly resent by the user.
        {
            let expected_id = submission_id.unwrap_or(qid.as_str());
            let expected_tag = format!("[delivery: {expected_id} — ignore if already received]");
            let mut uncertain_entry = queued_entry;
            uncertain_entry["dispatchIntent"] = json!({ "deliveryIds": [expected_id] });

            let agent3 = Arc::new(Agent::default());
            OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent3.clone()));
            let world3 = turn_world_full(scripted(&[]), Arc::new(NoMcp), Vec::new(), false, None, None, Arc::new(MockFileService::default()), false).await;
            for (_, record) in &on_disk {
                world3.rig.store.append_record(&id, record.clone());
            }
            world3.rig.store.append_record(
                &id,
                Record::Queue(mixdog_store::schema::record::QueueRecord {
                    qid: qid_id.clone(),
                    action: mixdog_store::schema::record::QueueAction::Update,
                    reason: None,
                    op: None,
                    entry: Some(Slot::Inline(uncertain_entry)),
                }),
            );
            let handle3 = world3.directory.open_handle(&id, &CallContext::internal("test")).await.expect("open_handle");
            eventually_on_awaiting(|| format!("{case_name}: crash recovery completes (uncertain)"), &[handle3.stepped()], || handle3.recovered().then_some(()))
                .await;
            let resumed = handle3
                .request(request("thread/resume", json!({ "threadId": id, "window": { "lastItems": 32 } }), &format!("op-resume-unc-{case_name}")))
                .await
                .expect("thread/resume");
            assert!(matches!(resumed, Reply::Subscribe(_)), "{case_name}: {resumed:?}");
            assert!(lock(&agent3.turns).is_empty(), "{case_name}: crash-uncertain entry must stay held on restart");

            mixdog_core_api::RunControl::steer(handle3.as_ref(), None, json!({ "queuedId": qid }), OpId::from(format!("op-resend-{case_name}")))
                .expect("explicit user resend");
            until(&world3, &handle3, &format!("{case_name}: resent uncertain entry completes"), || {
                !lock(&agent3.turns).is_empty()
                    && world3.rig.feeds.frames(id.as_str()).iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "completed")
            })
            .await;

            let turns = lock(&agent3.turns).clone();
            assert_eq!(turns.len(), 1, "{case_name}: expected resent uncertain entry to run once: {turns:?}");
            let outgoing_content = turns[0].1["content"].as_str().expect("outgoing prompt string");
            assert_eq!(
                outgoing_content,
                format!("{expected_tag}\n{prompt_text}"),
                "{case_name}: resent uncertain outgoing prompt must carry {expected_tag} and prompt text, got: {outgoing_content}"
            );
            assert!(
                turns[0].1.pointer("/meta/deliveryIds").is_none(),
                "{case_name}: outgoing prompt strips meta.deliveryIds after prepending tag so ACP does not double-tag: {:?}",
                turns[0].1
            );
            let stored_row = world3
                .rig
                .store
                .records(&id)
                .into_iter()
                .find_map(|(_, r)| match r {
                    Record::Item(item) => match item.body {
                        Slot::Inline(body) if body["role"] == "user" && body["content"].as_str() == Some(prompt_text) => Some(body),
                        _ => None,
                    },
                    _ => None,
                })
                .expect("stored user transcript row for resent uncertain entry");
            assert_eq!(
                stored_row.pointer("/meta/deliveryIds"),
                Some(&json!([expected_id])),
                "{case_name}: stored row for uncertain resend must carry meta.deliveryIds matching {expected_id}"
            );
            world3.directory.shutdown().await;
        }
    }
}

/// ACP send-now (`turn/steer` -> `prioritize`): when two messages are queued behind a running ACP turn and the
/// user prioritizes the second entry, round 1 cancels and sets `report.send_now = Some(second_qid)`, round 2
/// sends ONLY the prioritized entry alone (never bundling the earlier queued entry), and the earlier entry
/// follows on the next round.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_send_now_sends_only_prioritized_entry_alone() {
    let r1_ready = Arc::new(tokio::sync::Notify::new());
    let agent = Arc::new(Agent {
        round1_ready: Some(r1_ready.clone()),
        round1_wait_send_now: true,
        defer_replies: Mutex::new(VecDeque::from(["round 2 reply".to_owned(), "round 3 reply".to_owned()])),
        ..Agent::default()
    });
    let (world, id, handle) = on_agents_route(&agent, &[], json!({ "provider": "outside", "model": "default" })).await;
    start_turn(&id, &handle, "running turn").await;
    r1_ready.notified().await;

    for (op, text) in [("op-sn-q1", "first queued"), ("op-sn-q2", "second send now")] {
        let queued = handle.request(request("turn/start", json!({ "threadId": id, "opId": op, "input": { "prompt": text } }), op)).await.expect("queued");
        assert!(matches!(queued, Reply::Value(ref v) if v["kind"] == "queued"), "{queued:?}");
    }
    eventually_on_awaiting(
        || "both messages durably queued".to_owned(),
        &[&world.rig.store.committed, handle.stepped()],
        || (handle.queue_durable_counts().0 == 2).then_some(()),
    )
    .await;
    let second_qid = world
        .rig
        .store
        .records(&id)
        .into_iter()
        .filter_map(|(_, r)| match r {
            Record::Queue(q) if q.action == mixdog_store::schema::record::QueueAction::Enqueue => Some((q.qid.as_str().to_owned(), q.entry)),
            _ => None,
        })
        .find_map(|(qid, entry)| match entry {
            Some(Slot::Inline(v)) if v["message"] == "second send now" => Some(qid),
            _ => None,
        })
        .expect("second qid");

    mixdog_core_api::RunControl::steer(handle.as_ref(), None, json!({ "queuedId": second_qid }), OpId::from("op-sn-go")).expect("prioritize");

    until(&world, &handle, "all rounds complete after send-now", || {
        world.rig.feeds.frames(id.as_str()).iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "completed")
    })
    .await;

    let turns = lock(&agent.turns).clone();
    assert_eq!(turns.len(), 3, "round 1 (cancelled) + round 2 (send-now alone) + round 3 (remaining queued): {turns:?}");
    let round2 = turns[1].1.to_string();
    assert!(round2.contains("second send now"), "round 2 must carry prioritized entry: {round2}");
    assert!(!round2.contains("first queued"), "send-now round 2 must send prioritized entry ALONE: {round2}");
    let round3 = turns[2].1.to_string();
    assert!(round3.contains("first queued"), "round 3 delivers the remaining queued entry: {round3}");
}

/// Turn-end ACP steer delivery: a long typed user message (32 KiB) is NEVER truncated for the agent, in a mixed batch or
/// alone, while shown whole in the transcript. The labels of the batch's parts are owned by
/// `outside_terminal_drain_distinguishes_user_steers_notifications_and_meta_prompts`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_terminal_steer_preserves_long_message_and_labels_runtime_notices() {
    use mixdog_agent::env::SteerMode;
    use mixdog_core_session::session::SteerInput;

    let long_text = format!("HEAD-{}TAIL", "x".repeat(32 * 1024));
    let mut typed_meta = serde_json::Map::new();
    typed_meta.insert(mixdog_agent::message_row::TYPED.to_owned(), json!(true));
    let steers = vec![
        SteerInput {
            mode: SteerMode::Prompt,
            content: json!(long_text.clone()),
            text: None,
            queued_ids: vec![mixdog_core_api::ids::QueuedId::from("q-long")],
            execution: None,
            submitted_at: None,
            message_id: None,
            originals_missing: 0,
            transcript_meta: Some(Value::Object(typed_meta)),
            redelivery: false,
        },
        SteerInput {
            mode: SteerMode::Prompt,
            content: json!("runtime status notice"),
            text: None,
            queued_ids: vec![mixdog_core_api::ids::QueuedId::from("q-notice")],
            execution: None,
            submitted_at: None,
            message_id: None,
            originals_missing: 0,
            transcript_meta: None,
            redelivery: false,
        },
        SteerInput {
            mode: SteerMode::TaskNotification,
            content: json!("background job finished"),
            text: None,
            queued_ids: vec![mixdog_core_api::ids::QueuedId::from("q-task")],
            execution: None,
            submitted_at: None,
            message_id: None,
            originals_missing: 0,
            transcript_meta: None,
            redelivery: false,
        },
    ];
    let formatted = super::super::outside::input_from_steers(&steers, &[]);
    let parts = formatted["content"].as_array().expect("labelled mixed parts array");
    assert_eq!(parts.len(), 3, "{parts:?}");
    let user_part = parts[0]["text"].as_str().expect("user part");
    assert!(user_part.contains(&long_text), "32 KiB user message must never be truncated");

    // End-to-end delivery through outside.rs for the 32 KiB user message.
    let r1_gate = Arc::new(tokio::sync::Notify::new());
    let r1_ready = Arc::new(tokio::sync::Notify::new());
    let agent = Arc::new(Agent {
        defer_replies: Mutex::new(VecDeque::from(["r1".to_owned(), "r2".to_owned()])),
        round1_gate: Some(r1_gate.clone()),
        round1_ready: Some(r1_ready.clone()),
        ..Agent::default()
    });
    let (world, id, handle) = on_agents_route(&agent, &[], json!({ "provider": "outside", "model": "default" })).await;
    start_turn(&id, &handle, "first").await;
    r1_ready.notified().await;

    handle
        .request(request("turn/start", json!({ "threadId": id, "opId": "op-long", "input": { "prompt": long_text } }), "op-long"))
        .await
        .expect("queue long message");
    eventually_on_awaiting(
        || "long message durably queued".to_owned(),
        &[&world.rig.store.committed, handle.stepped()],
        || (handle.queue_durable_counts().0 == 1).then_some(()),
    )
    .await;
    r1_gate.notify_one();
    until(&world, &handle, "turn completes with full 32 KiB continuation", || {
        world.rig.feeds.frames(id.as_str()).iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "completed")
    })
    .await;

    let turns = lock(&agent.turns).clone();
    assert_eq!(turns.len(), 2);
    let sent_text = turns[1].1["content"].as_str().expect("round 2 prompt string");
    assert!(sent_text.contains(&long_text), "agent must receive full 32 KiB message without truncation");
    let stored = world.rig.store.records(&id).into_iter().find_map(|(_, r)| match r {
        Record::Item(item) => match item.body {
            Slot::Inline(body) if body["role"] == "user" && body["content"].as_str() == Some(long_text.as_str()) => Some(body),
            _ => None,
        },
        _ => None,
    });
    assert!(stored.is_some(), "transcript must also hold the full 32 KiB user message");
}

/// Finding 6 regression: `[delivery: <id> — ignore if already received]` must NOT be added to ordinary
/// queued deliveries (the agent sees the user's words unchanged), and MUST be added only on a user resend
/// of a delivery-uncertain entry.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_delivery_tag_omitted_on_ordinary_delivery_and_kept_on_uncertain_resend() {
    let r1_gate = Arc::new(tokio::sync::Notify::new());
    let r1_ready = Arc::new(tokio::sync::Notify::new());
    let agent = Arc::new(Agent {
        defer_replies: Mutex::new(VecDeque::from(["r1 reply".to_owned(), "r2 reply".to_owned(), "r3 reply".to_owned()])),
        round1_gate: Some(r1_gate.clone()),
        round1_ready: Some(r1_ready.clone()),
        round2_possibly_sent: true,
        ..Agent::default()
    });
    let (world, id, handle) = on_agents_route(&agent, &[], json!({ "provider": "outside", "model": "default" })).await;
    start_turn(&id, &handle, "turn one").await;
    r1_ready.notified().await;

    handle
        .request(request(
            "turn/start",
            json!({
                "threadId": id,
                "opId": "op-f6-q",
                "input": { "prompt": "exact user words", "options": { "clientSubmissionId": "sub-f6-1" } }
            }),
            "op-f6-q",
        ))
        .await
        .expect("queue follow-up");
    eventually_on_awaiting(
        || "follow-up queued".to_owned(),
        &[&world.rig.store.committed, handle.stepped()],
        || (handle.queue_durable_counts() == (1, 0)).then_some(()),
    )
    .await;
    r1_gate.notify_one();

    // Round 2 receives ordinary first delivery WITHOUT `[delivery: ...]`, then simulates drop (`PossiblySent`)
    // leaving the entry uncertain and held.
    until(&world, &handle, "turn 1 fails after round 2 PossiblySent", || {
        world.rig.feeds.frames(id.as_str()).iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "failed")
    })
    .await;
    let first_attempt = lock(&agent.turns)[1].1.clone();
    assert_eq!(first_attempt["content"], json!("exact user words"), "ordinary delivery must send user's words unchanged: {first_attempt}");

    let qid = world
        .rig
        .store
        .records(&id)
        .into_iter()
        .find_map(|(_, r)| match r {
            Record::Queue(q) if q.action == mixdog_store::schema::record::QueueAction::Enqueue => Some(q.qid.as_str().to_owned()),
            _ => None,
        })
        .expect("queued id");

    // User explicitly resends the uncertain entry: this resend MUST include `[delivery: sub-f6-1 — ignore if already received]`.
    mixdog_core_api::RunControl::steer(handle.as_ref(), None, json!({ "queuedId": qid }), OpId::from("op-f6-resend")).expect("resend");
    until(&world, &handle, "resend turn completes", || world.rig.feeds.frames(id.as_str()).iter().filter(|(_, m, _)| m == "turn/completed").count() >= 2).await;
    let resend_input = lock(&agent.turns)[2].1.clone();
    assert_eq!(
        resend_input["content"],
        json!("[delivery: sub-f6-1 — ignore if already received]\nexact user words"),
        "user resend of uncertain entry must keep delivery tag: {resend_input}"
    );
}

/// Finding 7 regression:
/// (a) A failed model-context read on a continuation round must surface as `Err` from `hand_over()`
///     rather than empty history that silently skips the stored summary;
/// (b) A continuation-round `hand_over()` compaction must NOT store the unsent queued entry into
///     `Record::Compacted.replacement` before its prompt is sent, nor record it twice under two item ids.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_continuation_handoff_surfaces_context_read_error_and_does_not_store_unsent_queued_entry() {
    // (a) Failed context read surfaces as Err from hand_over() on continuation round.
    {
        let r1_gate = Arc::new(tokio::sync::Notify::new());
        let r1_ready = Arc::new(tokio::sync::Notify::new());
        let agent = Arc::new(Agent {
            hand_over: true,
            defer_replies: Mutex::new(VecDeque::from(["round 1 answer".to_owned(), "round 2 answer".to_owned()])),
            round1_gate: Some(r1_gate.clone()),
            round1_ready: Some(r1_ready.clone()),
            ..Agent::default()
        });
        let (world, id, handle) = on_agents_route(&agent, &[], json!({ "provider": "outside", "model": "default" })).await;
        *lock(&world.rig.compaction.heir_rows) = Some(vec![json!({ "role": "user", "content": "summary of round 1" })]);
        start_turn(&id, &handle, "first question").await;
        r1_ready.notified().await;

        handle
            .request(request("turn/start", json!({ "threadId": id, "opId": "op-f7a-q", "input": { "prompt": "queued next" } }), "op-f7a-q"))
            .await
            .expect("queue");
        eventually_on_awaiting(
            || "f7a queued".to_owned(),
            &[&world.rig.store.committed, handle.stepped()],
            || (handle.queue_durable_counts() == (1, 0)).then_some(()),
        )
        .await;
        world.rig.store.fail_context.store(true, Ordering::SeqCst);
        r1_gate.notify_one();

        until(&world, &handle, "f7a turn completes", || {
            world.rig.feeds.frames(id.as_str()).iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "completed")
        })
        .await;
        let handed = lock(&agent.handed_over).clone();
        assert_eq!(handed.len(), 2, "round 1 and round 2 hand_over observations: {handed:?}");
        assert!(
            matches!(&handed[1].1, Err(err) if err.contains("could not be read")),
            "failed context read must surface as context-read Err from hand_over(), not Ok(None): {:?}",
            handed[1]
        );
    }

    // (b) Continuation hand_over() must not store the unsent queued entry in Compaction.replacement
    //     or record it twice under two item ids.
    {
        let r1_gate = Arc::new(tokio::sync::Notify::new());
        let r1_ready = Arc::new(tokio::sync::Notify::new());
        let agent = Arc::new(Agent {
            hand_over: true,
            defer_replies: Mutex::new(VecDeque::from(["round 1 answer".to_owned(), "round 2 answer".to_owned()])),
            round1_gate: Some(r1_gate.clone()),
            round1_ready: Some(r1_ready.clone()),
            ..Agent::default()
        });
        let (world, id, handle) = on_agents_route(&agent, &[], json!({ "provider": "outside", "model": "default" })).await;
        *lock(&world.rig.compaction.heir_rows) = Some(vec![json!({ "role": "user", "content": "summary of round 1" })]);
        start_turn(&id, &handle, "first question").await;
        r1_ready.notified().await;

        handle
            .request(request("turn/start", json!({ "threadId": id, "opId": "op-f7b-q", "input": { "prompt": "queued continuation payload" } }), "op-f7b-q"))
            .await
            .expect("queue");
        eventually_on_awaiting(
            || "f7b queued".to_owned(),
            &[&world.rig.store.committed, handle.stepped()],
            || (handle.queue_durable_counts() == (1, 0)).then_some(()),
        )
        .await;
        r1_gate.notify_one();

        until(&world, &handle, "f7b turn completes", || {
            world.rig.feeds.frames(id.as_str()).iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "completed")
        })
        .await;

        let handed = lock(&agent.handed_over).clone();
        assert!(matches!(&handed[1].1, Ok(Some(_))), "continuation hand_over must produce a summary: {handed:?}");

        let records = world.rig.store.records(&id);
        let compacted_contains_queued = records.iter().any(|(_, r)| match r {
            Record::Compacted(c) => match &c.replacement {
                Slot::Inline(entries) => entries.iter().any(|entry| entry.body.to_string().contains("queued continuation payload")),
                Slot::Blob(_) => false,
            },
            _ => false,
        });
        assert!(!compacted_contains_queued, "unsent queued entry must never be stored in Record::Compacted.replacement before send");

        let queued_item_ids: Vec<String> = records
            .iter()
            .filter_map(|(_, r)| match r {
                Record::Item(item) => match &item.body {
                    Slot::Inline(body) if body["role"] == "user" && body["content"] == "queued continuation payload" => Some(item.iid.as_str().to_owned()),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        assert_eq!(queued_item_ids.len(), 1, "queued entry must be recorded exactly once under one ItemId: {queued_item_ids:?}");
    }
}

/// Defect caught: `outside.rs` previously drove `read` image-vs-OCR vision from the static catalog `BoundVision`
/// while ACP image delivery checked `promptCapabilities.image`, causing `IMAGE_OMITTED_UNSUPPORTED` on mismatch.
/// `OutsideSessionVision` prefers live `OutsideAgents::supports_images`, then live/persisted `acpSession.images`,
/// and falls back to the catalog `ModelVision` only when neither is present.
#[test]
fn outside_session_vision_prefers_acp_prompt_capabilities_over_catalog_fallback() {
    use mixdog_agent::env::ModelVision;

    struct ConstVision(bool);
    impl ModelVision for ConstVision {
        fn sees_images(&self, _provider: &str, _model: &str) -> bool {
            self.0
        }
    }

    struct VisionAgent(Option<bool>);
    #[async_trait]
    impl OutsideAgents for VisionAgent {
        fn serves(&self, _header: &mixdog_store::schema::record::Header) -> bool {
            true
        }
        fn supports_images(&self, _thread: &ThreadId, _header: &mixdog_store::schema::record::Header) -> Option<bool> {
            self.0
        }
        fn prompts(&self, _input: &Value) -> bool {
            true
        }
        async fn run(&self, _turn: OutsideTurn) -> RunOutcome {
            RunOutcome::Interrupted
        }
        async fn unrun(&self, _thread: &ThreadId, _why: &str) {}
        fn loop_turn(&self, _thread: &ThreadId, _header: &mixdog_store::schema::record::Header) -> Option<mixdog_store::schema::record::HeaderChange> {
            None
        }
    }

    struct LiveHeaderParts(Mutex<Option<mixdog_store::schema::record::Header>>);
    #[async_trait]
    impl RunParts for LiveHeaderParts {
        async fn assemble(&self, _: AssembleInput<'_>) -> Result<Assembled, TurnError> {
            unreachable!("not called")
        }
        async fn reconcile_turn(
            &self,
            _: &ThreadId,
            header: mixdog_store::schema::record::Header,
            _: bool,
        ) -> Result<mixdog_store::schema::record::Header, TurnError> {
            Ok(header)
        }
        fn live_header(&self, _: &ThreadId) -> Option<mixdog_store::schema::record::Header> {
            lock(&self.0).clone()
        }
    }

    let thread = ThreadId::from("thr-vision");
    let parts = Arc::new(LiveHeaderParts(Mutex::new(None)));

    // 1. Live `OutsideAgents::supports_images(false)` overrides a catalog fallback that says `true`.
    let v = super::super::outside::OutsideSessionVision {
        agents: Arc::new(VisionAgent(Some(false))),
        parts: parts.clone(),
        thread: thread.clone(),
        header: mixdog_store::schema::record::Header::new(),
        fallback: Arc::new(ConstVision(true)),
    };
    assert!(!v.sees_images("antigravity", "gemini-2.5-pro"));

    // 2. When `supports_images` is `None`, live `header["acpSession"]["images"]` (written when ACP opens)
    //    overrides the catalog fallback dynamically.
    let v_live = super::super::outside::OutsideSessionVision {
        agents: Arc::new(VisionAgent(None)),
        parts: parts.clone(),
        thread: thread.clone(),
        header: mixdog_store::schema::record::Header::new(),
        fallback: Arc::new(ConstVision(true)),
    };
    assert!(v_live.sees_images("antigravity", "gemini-2.5-pro"), "falls back to catalog when no ACP capability yet");
    let mut live_hdr = mixdog_store::schema::record::Header::new();
    live_hdr
        .insert(mixdog_core_session::session::turn_ops::AGENT_SESSION.to_owned(), json!({ "agent": "antigravity-cli", "sessionId": "s1", "images": false }));
    *lock(&parts.0) = Some(live_hdr);
    assert!(!v_live.sees_images("antigravity", "gemini-2.5-pro"), "live acpSession.images=false must override catalog=true");

    // 3. `acpSession.images=true` overrides catalog=false.
    let mut live_hdr_true = mixdog_store::schema::record::Header::new();
    live_hdr_true
        .insert(mixdog_core_session::session::turn_ops::AGENT_SESSION.to_owned(), json!({ "agent": "antigravity-cli", "sessionId": "s1", "images": true }));
    *lock(&parts.0) = Some(live_hdr_true);
    let v_true = super::super::outside::OutsideSessionVision {
        agents: Arc::new(VisionAgent(None)),
        parts: parts.clone(),
        thread,
        header: mixdog_store::schema::record::Header::new(),
        fallback: Arc::new(ConstVision(false)),
    };
    assert!(v_true.sees_images("antigravity", "gpt-oss"), "live acpSession.images=true must override catalog=false");
}

/// Regression (#527 follow-up): after a manual compaction on an outside (ACP) route, the first turn folds the prompt
/// once and consumes `pendingCacheBreakIntent`; a later prompt-settings edit only stages the settings notice while
/// keeping both the prompt blocks and the ACP agent session.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn manual_compaction_on_outside_route_consumes_intent_and_later_settings_edit_keeps_prompt_and_session() {
    use std::collections::HashSet;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicUsize;

    use mixdog_agent::env::Clock;
    use mixdog_core_ports::ports::route::{LiveRoute, Route};
    use mixdog_core_ports::ports::threads::ThreadState as _;
    use mixdog_core_prompt::prompt::blocks::SystemBlocks;
    use mixdog_core_prompt::prompt::notice::OwnedSections;
    use mixdog_core_session::session::agent_registry::{LiveSessions, Row};
    use mixdog_core_session::session::thread_state::SessionThreads;
    use mixdog_core_session::session::thread_switches::{SurfaceFailure, WorkflowSurface, WorkflowTarget};
    use mixdog_mcp::hub::ScopeReleased;
    use mixdog_mcp::mcp_glue::McpScopes;
    use mixdog_store::schema::record::Header;
    use mixdog_tools::policy::ConnectorPermissions;

    use crate::run_host::prompt_rebuild::{PromptRebuild, RebuildRequest};
    use crate::run_host::prompt_session::SessionPrompt;
    use crate::run_host::session_tools::{SessionMcp, SkillsListed};
    use crate::run_host::surface_host::{FeatureDenied, LeadSurfaceHost, SurfaceGeneration, SurfaceSources};
    use crate::run_host::tool_surface::SurfaceHost as ToolSurfaceHost;

    const HELD: &str = mixdog_core_session::session::turn_ops::AGENT_SESSION;

    struct OneClock;
    impl Clock for OneClock {
        fn now_ms(&self) -> i64 {
            1
        }
    }

    struct EmptyMcp;
    impl SessionMcp for EmptyMcp {
        fn tools(&self, _: Option<&str>, _: &std::path::Path) -> Vec<Arc<dyn Tool>> {
            Vec::new()
        }
    }

    struct EmptySkills;
    #[async_trait]
    impl SkillsListed for EmptySkills {
        async fn any_for(&self, _: &std::path::Path) -> Result<bool, String> {
            Ok(false)
        }
    }

    struct OpenScopes;
    #[async_trait]
    impl McpScopes for OpenScopes {
        async fn open(&self, _: &str, _: &str, _: &std::path::Path) -> Result<(), ScopeReleased> {
            Ok(())
        }
        fn start(&self, _: &str, _: &str, _: &std::path::Path) -> Result<(), ScopeReleased> {
            Ok(())
        }
        fn release(&self, _: &str) {}
        fn start_runtime(&self, _: &std::path::Path) -> Result<String, ScopeReleased> {
            Ok(String::new())
        }
    }

    struct EmptyRoutes;
    impl LiveRoute for EmptyRoutes {
        fn route(&self, _: &ThreadId) -> Route {
            Route::new()
        }
        fn adopt_held(&self, _: &ThreadId, _: &Route) {}
    }

    struct EmptyGates;
    #[async_trait]
    impl FeatureDenied for EmptyGates {
        async fn denied(&self, _: Option<&Header>) -> Result<Vec<String>, String> {
            Ok(Vec::new())
        }
    }

    struct EmptyConnectors;
    #[async_trait]
    impl ConnectorPermissions for EmptyConnectors {
        fn needs_approval(&self, _: &str, _: &str) -> bool {
            false
        }
        fn disabled(&self, _: &str, _: &str) -> bool {
            false
        }
        fn project_disabled(&self, _: &ThreadId, _: &str) -> bool {
            false
        }
        async fn allow_always(&self, _: &str, _: &str) -> bool {
            false
        }
    }

    struct EmptyToolHost;
    impl ToolSurfaceHost for EmptyToolHost {
        fn bridge_tools(&self) -> Vec<Value> {
            Vec::new()
        }
        fn mcp_server_instructions(&self, _: Option<&str>) -> Value {
            json!({})
        }
        fn defined(&self, _: &str) -> bool {
            true
        }
    }

    struct EmptyLive;
    impl LiveSessions for EmptyLive {
        fn while_idle(&self, _: &str, at: &mut dyn FnMut() -> bool) -> bool {
            at()
        }
        fn loaded(&self) -> Vec<String> {
            Vec::new()
        }
        fn header(&self, _: &str) -> Option<Row> {
            None
        }
        fn running(&self, _: &str) -> bool {
            false
        }
        fn has_live_work(&self, _: &str) -> bool {
            false
        }
        fn runtime_stage(&self, _: &str) -> Option<String> {
            None
        }
    }

    struct PlainWorkflow;
    #[async_trait]
    impl WorkflowSurface for PlainWorkflow {
        async fn target(&self, _: &Header, _: &str, _: Option<&str>) -> Result<WorkflowTarget, SurfaceFailure> {
            Ok(WorkflowTarget {
                summary: Value::Null,
                orchestration_mode: String::new(),
                pack_context: String::new(),
                orchestration_context: String::new(),
                agent_catalog_context: String::new(),
                contact_catalog_context: String::new(),
            })
        }
        async fn live_denied_tools(&self, _: &Header, _: &Value) -> Result<Vec<String>, SurfaceFailure> {
            Ok(Vec::new())
        }
        async fn internal_tools(&self, _: &Header) -> Result<Vec<Value>, SurfaceFailure> {
            Ok(Vec::new())
        }
        async fn orchestration_instructions(&self, _: &str) -> Result<String, SurfaceFailure> {
            Ok(String::new())
        }
    }

    struct PromptState {
        core: String,
        skills: String,
        core_memory: String,
    }

    struct LivePrompt {
        state: Arc<Mutex<PromptState>>,
        rebuilds: Arc<AtomicUsize>,
    }

    impl LivePrompt {
        fn current_sections(&self) -> OwnedSections {
            let state = lock(&self.state);
            OwnedSections { skills: state.skills.clone(), core_memory: state.core_memory.clone(), ..OwnedSections::default() }
        }
    }

    #[async_trait]
    impl PromptRebuild for LivePrompt {
        async fn sections(&self, _: &RebuildRequest) -> Result<Option<OwnedSections>, String> {
            Ok(Some(self.current_sections()))
        }

        async fn rebuild(&self, _: RebuildRequest) -> Result<SessionPrompt, String> {
            self.rebuilds.fetch_add(1, Ordering::SeqCst);
            let (core, skills, sections) = {
                let state = lock(&self.state);
                let sections = OwnedSections { skills: state.skills.clone(), core_memory: state.core_memory.clone(), ..OwnedSections::default() };
                (state.core.clone(), state.skills.clone(), sections)
            };
            Ok(SessionPrompt {
                blocks: SystemBlocks {
                    base: Some("base".into()),
                    stable: Some("stable".into()),
                    core: Some(format!("{core}\n{skills}")),
                    env: Some("env".into()),
                    ..SystemBlocks::default()
                },
                environment_tail: String::new(),
                prompt_identity: json!({}),
                prompt_settings: sections.record(),
                sections,
                response_language: Value::Null,
                profile_revision: String::new(),
                has_project_instructions: false,
            })
        }
    }

    struct TurnSeen {
        header: Header,
        input: Value,
        session_id: String,
        replaced: bool,
    }

    #[derive(Default)]
    struct AcpSessionAgent {
        next_session: AtomicUsize,
        turns: Mutex<Vec<TurnSeen>>,
    }

    #[async_trait]
    impl OutsideAgents for AcpSessionAgent {
        fn serves(&self, header: &Header) -> bool {
            provider_of(header) == "outside"
        }

        fn prompts(&self, _: &Value) -> bool {
            true
        }

        async fn run(&self, turn: OutsideTurn) -> RunOutcome {
            let prompt_blocks = SystemBlocks::from_header(&turn.header).node_messages();
            let existing = turn
                .header
                .get(HELD)
                .filter(|held| held.get("promptBlocks") == Some(&Value::Array(prompt_blocks.clone())))
                .and_then(|held| held.get("sessionId"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let (session_id, replaced) = match existing {
                Some(session_id) => (session_id, false),
                None => {
                    let id = format!("acp-{}", self.next_session.fetch_add(1, Ordering::SeqCst) + 1);
                    let mut set = serde_json::Map::new();
                    set.insert(HELD.to_owned(), json!({ "agent": "outside", "sessionId": id, "promptBlocks": prompt_blocks }));
                    let _ = turn.port.save_header(mixdog_store::schema::record::HeaderChange { set, unset: Vec::new(), patch: Default::default() }).await;
                    (id, true)
                }
            };
            lock(&self.turns).push(TurnSeen { header: turn.header.clone(), input: turn.input.clone(), session_id, replaced });
            let _ = turn.port.input_durable().await;
            RunOutcome::Completed(Box::new(mixdog_agent::agent_tool::flow::seams::TurnResult {
                content: "done".into(),
                report_content: None,
                termination: None,
                iterations: 1,
                tool_calls_total: 0,
                stop_reason: None,
            }))
        }

        async fn unrun(&self, _: &ThreadId, _: &str) {}

        fn loop_turn(&self, _: &ThreadId, _: &Header) -> Option<mixdog_store::schema::record::HeaderChange> {
            None
        }
    }

    let prompt_state = Arc::new(Mutex::new(PromptState { core: "core v0".into(), skills: "- alpha: first skill".into(), core_memory: "remember me".into() }));
    let rebuilds = Arc::new(AtomicUsize::new(0));
    let live_prompt = Arc::new(LivePrompt { state: prompt_state.clone(), rebuilds: rebuilds.clone() });
    let agent = Arc::new(AcpSessionAgent::default());

    OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent.clone()));
    TURN_SETTINGS.with(|slot| {
        let prompt = live_prompt.clone();
        *slot.borrow_mut() = Some(Box::new(move |directory| {
            let threads = Arc::new(SessionThreads::new(directory));
            let sources = SurfaceSources {
                mode: String::new(),
                pool: Vec::new(),
                agent_tools: HashSet::new(),
                mcp: Arc::new(EmptyMcp),
                scopes: Arc::new(OpenScopes),
                cwd: PathBuf::new(),
                routes: Arc::new(EmptyRoutes),
                feature_denied: Arc::new(EmptyGates),
                connectors: Arc::new(EmptyConnectors),
                orchestration_mode: Arc::new(String::new),
                hidden_agent: Arc::new(|_| false),
                prompt,
                skills: Arc::new(EmptySkills),
                tool_host: Arc::new(EmptyToolHost),
                clock: Arc::new(OneClock),
                threads: threads.clone(),
                messages: threads,
                live: Arc::new(EmptyLive),
                workflow: Arc::new(PlainWorkflow),
                config_revision: Arc::new(|| 1),
                surface_generation: SurfaceGeneration::default(),
            };
            Arc::new(LeadSurfaceHost::new(sources).expect("empty pool is accepted"))
        }));
    });

    let world = turn_world_full(scripted(&[]), Arc::new(NoMcp), Vec::new(), false, None, None, Arc::new(MockFileService::default()), true).await;
    let initial_sections = live_prompt.current_sections();
    let header = json!({
        "provider": "outside",
        "model": "default",
        "promptIdentity": {},
        "bp3EnvSplit": true,
        "promptBase": "base",
        "promptStable": "stable",
        "bp3CoreContext": "core v0\n- alpha: first skill",
        "promptEnv": "env",
        "promptSettings": initial_sections.record(),
        "tools": [],
        "lastProviderSendAt": 1,
        "providerCacheOpts": { "cacheStrategy": { "messages": "1h" } },
    });
    let (id, handle) = started_thread(&world, header).await;

    // Turn 1 establishes a conversation on the ACP route.
    let r1 = handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-1", "input": { "prompt": "first" } }), "op-1")).await.expect("turn 1");
    assert!(matches!(r1, Reply::Value(_)));
    until(&world, &handle, "turn 1", || lock(&agent.turns).len() == 1).await;

    // Simulate a manual compaction on the ACP session (`manual_compaction.rs`): marks fold pending + manual_compaction
    // intent and drops the pre-compaction ACP session; prompt sources also moved so the next turn folds once.
    lock(&prompt_state).core = "core v1".into();
    let threads = SessionThreads::new(world.directory.clone());
    let mut set = serde_json::Map::new();
    set.insert("pendingCacheBreakIntent".into(), json!("manual_compaction"));
    set.insert("promptFoldPending".into(), json!(true));
    set.insert("compactionFoldPending".into(), json!(true));
    set.insert("promptSettingsRecheck".into(), json!("compact"));
    threads.patch_header(&id, set, vec![HELD.into(), "promptSettingsTold".into(), "promptSettingsNotice".into()]).await.expect("manual compaction marks");
    rebuilds.store(0, Ordering::SeqCst);

    // Turn 2 (first ACP turn after manual compaction): folds once, opens a fresh ACP session, and consumes the intent.
    let r2 = handle
        .request(request("turn/start", json!({ "threadId": id, "opId": "op-2", "input": { "prompt": "after compaction" } }), "op-2"))
        .await
        .expect("turn 2");
    assert!(matches!(r2, Reply::Value(_)));
    until(&world, &handle, "turn 2", || lock(&agent.turns).len() == 2).await;

    let (turn2_blocks, turn2_session_id) = {
        let turns = lock(&agent.turns);
        let turn2 = &turns[1];
        assert!(
            turn2.header.get("bp3CoreContext").and_then(Value::as_str).is_some_and(|text| text.contains("core v1")),
            "first turn after manual compaction folds the prompt once: {:?}",
            turn2.header.get("bp3CoreContext")
        );
        assert!(turn2.header.get("pendingCacheBreakIntent").is_none(), "assemble_outside must consume pendingCacheBreakIntent from the turn header");
        assert!(turn2.replaced, "first turn after manual compaction opens a fresh ACP session");
        (SystemBlocks::from_header(&turn2.header).node_messages(), turn2.session_id.clone())
    };
    assert_eq!(rebuilds.load(Ordering::SeqCst), 1, "first turn after manual compaction rebuilds the prompt once");
    assert!(
        handle.live_header().header().get("pendingCacheBreakIntent").is_none(),
        "first outside turn after manual compaction must clear pendingCacheBreakIntent from the live session header"
    );

    // Edit prompt settings (add a skill) before Turn 3.
    lock(&prompt_state).skills = "- alpha: first skill\n- beta: second skill".into();

    // Turn 3: must NOT re-fold the prompt or replace the ACP session; must only stage and carry the settings notice.
    let r3 = handle
        .request(request("turn/start", json!({ "threadId": id, "opId": "op-3", "input": { "prompt": "after skill edit" } }), "op-3"))
        .await
        .expect("turn 3");
    assert!(matches!(r3, Reply::Value(_)));
    until(&world, &handle, "turn 3", || lock(&agent.turns).len() == 3).await;

    assert_eq!(rebuilds.load(Ordering::SeqCst), 1, "later outside turn after settings edit must not re-fold the prompt");
    let turns = lock(&agent.turns);
    let turn3 = &turns[2];
    assert_eq!(SystemBlocks::from_header(&turn3.header).node_messages(), turn2_blocks, "later outside turn must keep the prompt blocks unchanged");
    assert_eq!(turn3.session_id, turn2_session_id, "later outside turn must keep the ACP session");
    assert!(!turn3.replaced, "later outside turn must not replace the ACP session");
    let turn3_text = prompt_text(&turn3.input);
    assert!(
        turn3_text.contains("Settings changed during this conversation") && turn3_text.contains("beta"),
        "later outside turn must carry the staged prompt-settings notice: {turn3_text}"
    );
    assert!(handle.live_header().header().get("pendingCacheBreakIntent").is_none());
    assert_eq!(
        handle.live_header().header().get(HELD).and_then(|held| held.get("sessionId")),
        Some(&json!(turn2_session_id)),
        "live header keeps the ACP session"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_compaction_guard_trips_on_no_progress_without_suppressing_reminders_or_stop_hooks() {
    use mixdog_agent::limits::{COMPACTION_LIMIT_MODEL_NOTICE, DEFAULT_MAX_NO_PROGRESS_COMPACTIONS};
    use mixdog_tools::state::todo::{TodoList, TodoPhase, TodoStatus, TodoTask};

    #[derive(Default)]
    struct TrippingOutsideAgent {
        turns: Mutex<Vec<Value>>,
        observed_stopped: Mutex<Vec<bool>>,
    }

    #[async_trait]
    impl OutsideAgents for TrippingOutsideAgent {
        fn serves(&self, header: &mixdog_store::schema::record::Header) -> bool {
            provider_of(header) == "outside"
        }

        fn prompts(&self, _: &Value) -> bool {
            true
        }

        async fn run(&self, turn: OutsideTurn) -> RunOutcome {
            let round = {
                let mut turns = lock(&self.turns);
                turns.push(turn.input.clone());
                turns.len()
            };
            let _ = turn.port.input_durable().await;
            if round == 1 {
                for _ in 0..DEFAULT_MAX_NO_PROGRESS_COMPACTIONS.saturating_sub(1) {
                    assert!(!turn.compaction_guard.record_compaction());
                }
                assert!(turn.compaction_guard.record_compaction(), "default outside guard must trip at limit");
                assert!(turn.compaction_guard.take_stop_notice().is_some(), "stop notice must fire once on trip");
                assert!(turn.compaction_guard.take_stop_notice().is_none());
            } else {
                assert!(turn.compaction_guard.take_stop_notice().is_none(), "shared guard must not re-emit notice");
            }
            lock(&self.observed_stopped).push(turn.compaction_guard.is_stopped());
            RunOutcome::Completed(Box::new(mixdog_agent::agent_tool::flow::seams::TurnResult {
                content: String::new(),
                report_content: None,
                termination: None,
                iterations: 1,
                tool_calls_total: 0,
                stop_reason: None,
            }))
        }

        async fn unrun(&self, _: &ThreadId, _: &str) {}

        fn loop_turn(&self, _: &ThreadId, _: &mixdog_store::schema::record::Header) -> Option<mixdog_store::schema::record::HeaderChange> {
            None
        }
    }

    let agent = Arc::new(TrippingOutsideAgent::default());
    OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent.clone()));
    HOOK_PROCESSES.with(|slot| {
        *slot.borrow_mut() = Some(Arc::new(ScriptedHookProcesses::new([r#"{"decision":"block","reason":"keep going"}"#.to_owned(), "{}".to_owned()], None)));
    });
    let world = turn_world_full(scripted(&[]), Arc::new(NoMcp), Vec::new(), false, None, None, Arc::new(MockFileService::default()), false).await;
    let (id, handle) = started_thread(&world, json!({ "provider": "outside", "model": "default" })).await;
    write_stop_hook_config(world.workspace.path());
    *lock(&world.rig.todos.0) = TodoList {
        phases: vec![TodoPhase {
            name: "Work".to_owned(),
            tasks: vec![TodoTask { content: "finish migration".to_owned(), status: TodoStatus::Pending, note: None }],
        }],
        updated_at_ms: 1,
    };

    let covered_before = handle.header_snapshot().get("turnCoverage").cloned();
    start_turn(&id, &handle, "go").await;
    settled_turns(&world, &id, &handle, 1, covered_before).await;

    let turns = lock(&agent.turns);
    assert!(turns.len() >= 3, "tripped guard must not suppress completion reminder or Stop hook: {turns:?}");
    assert!(!prompt_text(&turns[0]).contains(COMPACTION_LIMIT_MODEL_NOTICE), "must not inject model notice before guard trips: {:?}", turns[0]);
    assert_eq!(
        prompt_text(&turns[1]).matches(COMPACTION_LIMIT_MODEL_NOTICE).count(),
        1,
        "next outside round after trip must carry the advisory model notice once: {:?}",
        turns[1]
    );
    for (idx, turn) in turns.iter().enumerate().skip(2) {
        assert!(!prompt_text(turn).contains(COMPACTION_LIMIT_MODEL_NOTICE), "outside round {idx} must not repeat the advisory model notice: {turn:?}");
    }
    assert!(turns.iter().skip(1).any(|t| prompt_text(t).contains(FINISH_MIGRATION_REMINDER)), "expected todo completion reminder round: {turns:?}");
    assert!(turns.iter().skip(1).any(|t| prompt_text(t).contains("keep going")), "expected Stop hook Continue round: {turns:?}");
    assert!(lock(&agent.observed_stopped).iter().all(|stopped| *stopped), "tripped state must persist across outer continuation rounds");
    let frames = world.rig.feeds.frames(id.as_str());
    let shown_as_user = frames
        .iter()
        .any(|(_, m, p)| m == "item/completed" && p["item"]["type"] == "userMessage" && p["item"].to_string().contains(COMPACTION_LIMIT_MODEL_NOTICE));
    assert!(!shown_as_user, "advisory model notice must never render as a visible user message");
    let has_cannot_continue = frames.iter().any(|(_, m, p)| {
        m == "item/completed"
            && p["item"]["type"] == "statusRow"
            && p["item"]["kind"] == "notice"
            && p["item"].pointer("/meta/ext/code").and_then(Value::as_str) == Some("stop-hook-cannot-continue")
    });
    assert!(!has_cannot_continue, "tripped guard must never emit stop-hook-cannot-continue");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_compaction_guard_resets_across_rounds_when_agent_answers() {
    use std::sync::atomic::AtomicUsize;

    use mixdog_agent::limits::DEFAULT_MAX_NO_PROGRESS_COMPACTIONS;

    #[derive(Default)]
    struct AnsweringOutsideAgent {
        turns: Mutex<Vec<Value>>,
        total_compactions: AtomicUsize,
    }

    #[async_trait]
    impl OutsideAgents for AnsweringOutsideAgent {
        fn serves(&self, header: &mixdog_store::schema::record::Header) -> bool {
            provider_of(header) == "outside"
        }

        fn prompts(&self, _: &Value) -> bool {
            true
        }

        async fn run(&self, turn: OutsideTurn) -> RunOutcome {
            let round = {
                let mut turns = lock(&self.turns);
                turns.push(turn.input.clone());
                turns.len()
            };
            let _ = turn.port.input_durable().await;
            assert_eq!(turn.compaction_guard.consecutive_no_progress(), 0, "prior round answer must have reset streak before round {round}");
            for _ in 0..DEFAULT_MAX_NO_PROGRESS_COMPACTIONS.saturating_sub(1) {
                assert!(!turn.compaction_guard.record_compaction(), "round {round} must stay below limit");
                self.total_compactions.fetch_add(1, Ordering::SeqCst);
            }
            assert!(!turn.compaction_guard.is_stopped());
            assert!(turn.compaction_guard.take_stop_notice().is_none());
            RunOutcome::Completed(Box::new(mixdog_agent::agent_tool::flow::seams::TurnResult {
                content: format!("round {round} progress answer"),
                report_content: None,
                termination: None,
                iterations: 1,
                tool_calls_total: 0,
                stop_reason: None,
            }))
        }

        async fn unrun(&self, _: &ThreadId, _: &str) {}

        fn loop_turn(&self, _: &ThreadId, _: &mixdog_store::schema::record::Header) -> Option<mixdog_store::schema::record::HeaderChange> {
            None
        }
    }

    let agent = Arc::new(AnsweringOutsideAgent::default());
    OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent.clone()));
    HOOK_PROCESSES.with(|slot| {
        *slot.borrow_mut() = Some(Arc::new(ScriptedHookProcesses::new(
            [
                r#"{"decision":"block","reason":"next 1"}"#.to_owned(),
                r#"{"decision":"block","reason":"next 2"}"#.to_owned(),
                r#"{"decision":"block","reason":"next 3"}"#.to_owned(),
                r#"{"decision":"block","reason":"next 4"}"#.to_owned(),
                "{}".to_owned(),
            ],
            None,
        )));
    });
    let world = turn_world_full(scripted(&[]), Arc::new(NoMcp), Vec::new(), false, None, None, Arc::new(MockFileService::default()), false).await;
    let (id, handle) = started_thread(&world, json!({ "provider": "outside", "model": "default" })).await;
    write_stop_hook_config(world.workspace.path());

    let covered_before = handle.header_snapshot().get("turnCoverage").cloned();
    start_turn(&id, &handle, "go").await;
    settled_turns(&world, &id, &handle, 1, covered_before).await;

    assert_eq!(lock(&agent.turns).len(), 5);
    assert_eq!(
        agent.total_compactions.load(Ordering::SeqCst),
        5 * DEFAULT_MAX_NO_PROGRESS_COMPACTIONS.saturating_sub(1) as usize,
        "delivered answers across outer rounds must allow unbounded compactions"
    );
}

/// Defect caught (item 4): native <-> outside route handoffs inside one logical turn previously
/// constructed a fresh `CompactionGuard` on each side instead of sharing one turn-lifetime guard.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compaction_guard_is_shared_across_native_and_outside_route_handoffs() {
    use mixdog_agent::limits::DEFAULT_MAX_NO_PROGRESS_COMPACTIONS;

    struct SmallAutoWindow {
        auto_limit: u64,
        target_tokens: u64,
    }

    #[async_trait]
    impl crate::run_host::host_seams::ConfigSeams for SmallAutoWindow {
        fn hidden_agent(&self, agent: Option<&str>) -> bool {
            crate::run_host::host_seams::ConfigSeams::hidden_agent(&Config, agent)
        }
        fn synced_compaction(&self, header: &mixdog_store::schema::record::Header, install: bool) -> Option<Value> {
            crate::run_host::host_seams::ConfigSeams::synced_compaction(&Config, header, install)
        }
        fn route_config(&self, header: &mixdog_store::schema::record::Header) -> mixdog_app_protocol::v2::thread::ThreadRoute {
            crate::run_host::host_seams::ConfigSeams::route_config(&Config, header)
        }
        fn settings_changes(&self, _: &ThreadId) -> Option<mixdog_core_session::session::turn_ops::SettingsFeed> {
            None
        }
        fn run_settings(&self, thread: &ThreadId, header: &mixdog_store::schema::record::Header) -> crate::run_host::assemble::RunSettings {
            let mut settings = crate::run_host::host_seams::ConfigSeams::run_settings(&Config, thread, header);
            settings.compact = Some(mixdog_agent::boundary::CompactSettings {
                auto: true,
                agent_owner: crate::run_host::compaction_world::is_agent_owner(header),
                context_window: Some(100_000),
                auto_limit: Some(self.auto_limit),
                target_tokens: Some(self.target_tokens),
                token_calibration: 1.0,
                last_context_tokens: header.get("lastContextTokens").and_then(Value::as_u64),
                ..Default::default()
            });
            settings
        }
        fn stored_instruction_files(&self) -> Option<Value> {
            None
        }
        fn response_language(&self) -> Option<(String, String)> {
            None
        }
    }

    // Part 1 (native -> outside): automatic compaction on the native loop advances the shared guard
    // and the fallback outside agent inherits that non-zero no-progress streak.
    {
        #[derive(Default)]
        struct ObservingOutsideAgent {
            observed_streaks: Mutex<Vec<u32>>,
        }

        #[async_trait]
        impl OutsideAgents for ObservingOutsideAgent {
            fn serves(&self, header: &mixdog_store::schema::record::Header) -> bool {
                provider_of(header) == AGENT_ROUTE
            }
            fn prompts(&self, _: &Value) -> bool {
                true
            }
            async fn run(&self, turn: OutsideTurn) -> RunOutcome {
                let _ = turn.port.input_durable().await;
                lock(&self.observed_streaks).push(turn.compaction_guard.consecutive_no_progress());
                RunOutcome::Completed(Box::new(mixdog_agent::agent_tool::flow::seams::TurnResult {
                    content: "finished on outside".into(),
                    report_content: None,
                    termination: None,
                    iterations: 1,
                    tool_calls_total: 0,
                    stop_reason: Some("end_turn".into()),
                }))
            }
            async fn unrun(&self, _: &ThreadId, _: &str) {}
            fn loop_turn(&self, _: &ThreadId, _: &mixdog_store::schema::record::Header) -> Option<mixdog_store::schema::record::HeaderChange> {
                None
            }
        }

        let agent = Arc::new(ObservingOutsideAgent::default());
        OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent.clone()));
        let round = |id: &str| {
            vec![
                StreamEvent::ToolCallDone(ToolCall { id: id.into(), name: "grep".into(), arguments: json!({}), native_type: None }),
                StreamEvent::Completed { stop: Some(StopReason::ToolUse), pricing_model: None, request_ms: None },
            ]
        };
        let primary = OutFrom::new(vec![round("c1"), round("c2"), round("c3")], 3);
        let providers = GatedProviders::new(vec![("primary", primary.clone() as Arc<dyn ProviderAdapter>)]);
        let config = json!({
            "default": "lead-route",
            "presets": [{ "id": "lead-route", "provider": "primary", "model": "m1", "fallbacks": [{ "provider": AGENT_ROUTE, "model": "gem" }] }],
            "providers": { "primary": { "enabled": true } },
        });
        let pool = vec![Arc::new(Says(named_spec("grep"), "alpha beta gamma ".repeat(600))) as Arc<dyn Tool>, named("Skill")];
        let world = turn_world_routed(
            primary,
            Arc::new(NoMcp),
            Vec::new(),
            false,
            None,
            Some(pool),
            Arc::new(MockFileService::default()),
            true,
            Arc::new(Fixed),
            Arc::new(SmallAutoWindow { auto_limit: 500, target_tokens: 400 }),
            false,
            None,
            Some(routed(providers, config)),
        )
        .await;
        let header = json!({
            "provider": "primary",
            "model": "m1",
            "agent": "reviewer",
            "owner": "agent",
            "tools": [{ "name": "grep" }],
            "routeFallbackSource": { "preset": "lead-route" }
        });
        let (id, handle) = started_thread(&world, header).await;

        let covered_before = handle.header_snapshot().get("turnCoverage").cloned();
        start_turn(&id, &handle, "inspect the codebase").await;
        settled_turns(&world, &id, &handle, 1, covered_before).await;

        let streaks = lock(&agent.observed_streaks).clone();
        assert_eq!(streaks.len(), 1, "outside fallback must run once: {streaks:?}");
        assert!(streaks[0] >= 1, "outside fallback must inherit native no-progress compaction count, got {streaks:?}");
    }

    // Part 2 (outside -> native): tripping the guard during the outside phase carries over as stopped
    // across `SwitchLoop` so the fallback native loop does not run automatic compaction.
    {
        #[derive(Default)]
        struct TrippingThenSwitchingOutsideAgent {
            ran: Mutex<usize>,
        }

        #[async_trait]
        impl OutsideAgents for TrippingThenSwitchingOutsideAgent {
            fn serves(&self, header: &mixdog_store::schema::record::Header) -> bool {
                provider_of(header) == "outside"
            }
            fn prompts(&self, _: &Value) -> bool {
                true
            }
            async fn run(&self, turn: OutsideTurn) -> RunOutcome {
                *lock(&self.ran) += 1;
                let _ = turn.port.input_durable().await;
                for _ in 0..DEFAULT_MAX_NO_PROGRESS_COMPACTIONS {
                    turn.compaction_guard.record_compaction();
                }
                assert!(turn.compaction_guard.is_stopped());
                RunOutcome::Failed(TurnError {
                    message: "account auth failed on outside agent".into(),
                    data: json!({ "reason": "acpAgentAccount" }),
                    provider_error: None,
                })
            }
            async fn unrun(&self, _: &ThreadId, _: &str) {}
            fn loop_turn(&self, _: &ThreadId, _: &mixdog_store::schema::record::Header) -> Option<mixdog_store::schema::record::HeaderChange> {
                None
            }
        }

        let agent = Arc::new(TrippingThenSwitchingOutsideAgent::default());
        OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent.clone()));
        let round = |id: &str| {
            vec![
                StreamEvent::ToolCallDone(ToolCall { id: id.into(), name: "grep".into(), arguments: json!({}), native_type: None }),
                StreamEvent::Completed { stop: Some(StopReason::ToolUse), pricing_model: None, request_ms: None },
            ]
        };
        let fallback = scripted_rounds(vec![
            round("c1"),
            round("c2"),
            vec![
                StreamEvent::TextDelta("done on native".into()),
                StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None },
            ],
        ]);
        let providers = GatedProviders::new(vec![("scripted", fallback.clone() as Arc<dyn ProviderAdapter>)]);
        let config = json!({
            "default": "lead-route",
            "presets": [{ "id": "lead-route", "provider": "outside", "model": "default", "fallbacks": [{ "provider": "scripted", "model": "m" }] }],
            "providers": { "scripted": { "enabled": true } },
        });
        let marker = "UNIQUE_UNCOMPACTED_GREP_MARKER";
        let pool = vec![Arc::new(Says(named_spec("grep"), format!("{marker} {}", "alpha beta gamma ".repeat(600)))) as Arc<dyn Tool>, named("Skill")];
        let world = turn_world_routed(
            fallback.clone(),
            Arc::new(NoMcp),
            Vec::new(),
            false,
            None,
            Some(pool),
            Arc::new(MockFileService::default()),
            true,
            Arc::new(Fixed),
            Arc::new(SmallAutoWindow { auto_limit: 500, target_tokens: 400 }),
            false,
            None,
            Some(routed(providers, config)),
        )
        .await;
        let (id, handle) = started_thread(&world, json!({ "provider": "outside", "model": "default", "agent": "lead", "tools": [{ "name": "grep" }] })).await;

        let covered_before = handle.header_snapshot().get("turnCoverage").cloned();
        start_turn(&id, &handle, "go").await;
        settled_turns(&world, &id, &handle, 1, covered_before).await;

        assert_eq!(*lock(&agent.ran), 1);
        let requests = lock(&fallback.requests).clone();
        assert_eq!(requests.len(), 3, "fallback native loop must run all 3 rounds");
        assert!(requests.iter().all(|req| req.options.tool_choice.is_none() && !req.tools.is_empty()), "carried trip must leave tools enabled");
        let notice_count = |req: &mixdog_core_api::domain::provider::ModelRequest| -> usize {
            req.messages
                .iter()
                .filter(|m| match &m.content {
                    mixdog_core_api::domain::provider::Content::Text(t) => t.contains(mixdog_agent::limits::COMPACTION_LIMIT_MODEL_NOTICE),
                    _ => false,
                })
                .count()
        };
        assert_eq!(notice_count(&requests[0]), 1, "first native request after outside trip must carry the advisory model notice once");
        assert_eq!(notice_count(&requests[1]), 1, "later native requests must not duplicate the advisory model notice");
        assert_eq!(notice_count(&requests[2]), 1, "later native requests must not duplicate the advisory model notice");
        let last_dump = format!("{:?}", requests.last().unwrap().messages);
        assert!(last_dump.contains(marker), "stopped guard carried from outside must keep native from compacting away grep results");
        let notices: Vec<_> = world
            .rig
            .feeds
            .frames(id.as_str())
            .into_iter()
            .filter(|(_, method, params)| {
                method == "item/completed"
                    && params["item"]["type"] == "statusRow"
                    && params["item"]["kind"] == "notice"
                    && params["item"].pointer("/meta/ext/code").and_then(Value::as_str) == Some("compaction-limit-reached")
            })
            .collect();
        assert_eq!(notices.len(), 1, "tripped guard carried to native must emit compaction-limit-reached once: {notices:?}");
    }

    // Part 3 (outside refusal alignment): a Completed round whose stop_reason is "refusal" with non-empty
    // refusal text must NOT reset the guard across outer Stop-hook continuation rounds.
    {
        #[derive(Default)]
        struct RefusingOutsideAgent {
            observed_streaks: Mutex<Vec<u32>>,
        }

        #[async_trait]
        impl OutsideAgents for RefusingOutsideAgent {
            fn serves(&self, header: &mixdog_store::schema::record::Header) -> bool {
                provider_of(header) == "outside"
            }
            fn prompts(&self, _: &Value) -> bool {
                true
            }
            async fn run(&self, turn: OutsideTurn) -> RunOutcome {
                let _ = turn.port.input_durable().await;
                let streak_before = turn.compaction_guard.consecutive_no_progress();
                lock(&self.observed_streaks).push(streak_before);
                if streak_before == 0 {
                    turn.compaction_guard.record_compaction();
                    turn.compaction_guard.record_compaction();
                }
                RunOutcome::Completed(Box::new(mixdog_agent::agent_tool::flow::seams::TurnResult {
                    content: "I cannot comply with that request.".into(),
                    report_content: None,
                    termination: None,
                    iterations: 1,
                    tool_calls_total: 0,
                    stop_reason: Some("refusal".into()),
                }))
            }
            async fn unrun(&self, _: &ThreadId, _: &str) {}
            fn loop_turn(&self, _: &ThreadId, _: &mixdog_store::schema::record::Header) -> Option<mixdog_store::schema::record::HeaderChange> {
                None
            }
        }

        let agent = Arc::new(RefusingOutsideAgent::default());
        OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent.clone()));
        HOOK_PROCESSES.with(|slot| {
            *slot.borrow_mut() =
                Some(Arc::new(ScriptedHookProcesses::new([r#"{"decision":"block","reason":"retry once"}"#.to_owned(), "{}".to_owned()], None)));
        });
        let world = turn_world_full(scripted(&[]), Arc::new(NoMcp), Vec::new(), false, None, None, Arc::new(MockFileService::default()), false).await;
        let (id, handle) = started_thread(&world, json!({ "provider": "outside", "model": "default" })).await;
        write_stop_hook_config(world.workspace.path());

        let covered_before = handle.header_snapshot().get("turnCoverage").cloned();
        start_turn(&id, &handle, "go").await;
        settled_turns(&world, &id, &handle, 1, covered_before).await;

        assert_eq!(*lock(&agent.observed_streaks), vec![0, 2], "refusal completion must not reset the guard across outer rounds");
    }
}

/// Defect caught (P2 review): across a native compaction-guard trip + failed send + outside hop
/// (through the real `FreshCompactor` heir summary) and across outside -> outside -> native
/// pre-output fail-back, the continuing route must deliver `COMPACTION_LIMIT_MODEL_NOTICE`
/// exactly once (neither zero nor two).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compaction_guard_delivers_model_notice_once_across_native_failed_send_outside_hop_and_failback() {
    use mixdog_agent::limits::{COMPACTION_LIMIT_MODEL_NOTICE, DEFAULT_MAX_NO_PROGRESS_COMPACTIONS};

    struct SmallAutoWindow {
        auto_limit: u64,
        target_tokens: u64,
    }

    #[async_trait]
    impl crate::run_host::host_seams::ConfigSeams for SmallAutoWindow {
        fn hidden_agent(&self, agent: Option<&str>) -> bool {
            crate::run_host::host_seams::ConfigSeams::hidden_agent(&Config, agent)
        }
        fn synced_compaction(&self, header: &mixdog_store::schema::record::Header, install: bool) -> Option<Value> {
            crate::run_host::host_seams::ConfigSeams::synced_compaction(&Config, header, install)
        }
        fn route_config(&self, header: &mixdog_store::schema::record::Header) -> mixdog_app_protocol::v2::thread::ThreadRoute {
            crate::run_host::host_seams::ConfigSeams::route_config(&Config, header)
        }
        fn settings_changes(&self, _: &ThreadId) -> Option<mixdog_core_session::session::turn_ops::SettingsFeed> {
            None
        }
        fn run_settings(&self, thread: &ThreadId, header: &mixdog_store::schema::record::Header) -> crate::run_host::assemble::RunSettings {
            let mut settings = crate::run_host::host_seams::ConfigSeams::run_settings(&Config, thread, header);
            settings.compact = Some(mixdog_agent::boundary::CompactSettings {
                auto: true,
                agent_owner: crate::run_host::compaction_world::is_agent_owner(header),
                context_window: Some(100_000),
                auto_limit: Some(self.auto_limit),
                target_tokens: Some(self.target_tokens),
                token_calibration: 1.0,
                last_context_tokens: header.get("lastContextTokens").and_then(Value::as_u64),
                ..Default::default()
            });
            settings
        }
        fn stored_instruction_files(&self) -> Option<Value> {
            None
        }
        fn response_language(&self) -> Option<(String, String)> {
            None
        }
    }

    // Part 1 (native trip + failed send -> outside hop with REAL FreshCompactor):
    // Native runs 3 no-progress compactions (tripping the guard) and commits the Hook notice row,
    // then the 4th send fails and hops to the outside agent. Real `FreshCompactor` drops the
    // `[mixdog-runtime]` Hook row from the heir summary (neither verbatim nor summarized), and the
    // re-armed latch delivers the notice once on `turn.input` so the outside model sees 1 copy total.
    {
        #[derive(Default)]
        struct HandoverObservingOutsideAgent {
            seen_inputs: Mutex<Vec<String>>,
            seen_handoff_leads: Mutex<Vec<String>>,
            seen_stopped: Mutex<Vec<bool>>,
            seen_remaining_notice: Mutex<Vec<Option<&'static str>>>,
        }

        #[async_trait]
        impl OutsideAgents for HandoverObservingOutsideAgent {
            fn serves(&self, header: &mixdog_store::schema::record::Header) -> bool {
                provider_of(header) == AGENT_ROUTE
            }
            fn prompts(&self, _: &Value) -> bool {
                true
            }
            async fn run(&self, turn: OutsideTurn) -> RunOutcome {
                let _ = turn.port.input_durable().await;
                let handoff = turn.history.hand_over().await.expect("real compactor hand_over").expect("taken_over produces a handoff");
                lock(&self.seen_handoff_leads).push(handoff.render_lead(true));
                lock(&self.seen_inputs).push(prompt_text(&turn.input));
                lock(&self.seen_stopped).push(turn.compaction_guard.is_stopped());
                lock(&self.seen_remaining_notice).push(turn.compaction_guard.take_model_notice());
                RunOutcome::Completed(Box::new(mixdog_agent::agent_tool::flow::seams::TurnResult {
                    content: "answered after outside handoff".into(),
                    report_content: None,
                    termination: None,
                    iterations: 1,
                    tool_calls_total: 0,
                    stop_reason: Some("end_turn".into()),
                }))
            }
            async fn unrun(&self, _: &ThreadId, _: &str) {}
            fn loop_turn(&self, _: &ThreadId, _: &mixdog_store::schema::record::Header) -> Option<mixdog_store::schema::record::HeaderChange> {
                None
            }
        }

        let agent = Arc::new(HandoverObservingOutsideAgent::default());
        OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent.clone()));
        let round = |id: &str| {
            vec![
                StreamEvent::ToolCallDone(ToolCall { id: id.into(), name: "grep".into(), arguments: json!({}), native_type: None }),
                StreamEvent::Completed { stop: Some(StopReason::ToolUse), pricing_model: None, request_ms: None },
            ]
        };
        // Round 1's lone execution group stays retained verbatim (`reduces == false`), so 4 tool rounds
        // trigger 3 automatic no-progress compactions (tripping DEFAULT_MAX_NO_PROGRESS_COMPACTIONS = 3)
        // right before request index 4, which OutFrom refuses so the turn hops to AGENT_ROUTE.
        let primary = OutFrom::new(vec![round("c1"), round("c2"), round("c3"), round("c4")], 4);
        let providers = GatedProviders::new(vec![("primary", primary.clone() as Arc<dyn ProviderAdapter>)]);
        let config = json!({
            "default": "lead-route",
            "presets": [{ "id": "lead-route", "provider": "primary", "model": "m1", "fallbacks": [{ "provider": AGENT_ROUTE, "model": "gem" }] }],
            "providers": { "primary": { "enabled": true } },
        });
        let pool = vec![Arc::new(Says(named_spec("grep"), "alpha beta gamma ".repeat(600))) as Arc<dyn Tool>, named("Skill")];
        let world = turn_world_routed(
            primary,
            Arc::new(NoMcp),
            Vec::new(),
            false,
            None,
            Some(pool),
            Arc::new(MockFileService::default()),
            true,
            Arc::new(Fixed),
            Arc::new(SmallAutoWindow { auto_limit: 500, target_tokens: 400 }),
            true,
            None,
            Some(routed(providers, config)),
        )
        .await;
        let header = json!({
            "provider": "primary",
            "model": "m1",
            "agent": "reviewer",
            "owner": "agent",
            "tools": [{ "name": "grep" }],
            "routeFallbackSource": { "preset": "lead-route" }
        });
        let (id, handle) = started_thread(&world, header).await;

        let covered_before = handle.header_snapshot().get("turnCoverage").cloned();
        start_turn(&id, &handle, "inspect the codebase").await;
        settled_turns(&world, &id, &handle, 1, covered_before).await;

        assert_eq!(*lock(&agent.seen_stopped), vec![true], "guard must have tripped on native before outside hop");
        assert_eq!(*lock(&agent.seen_remaining_notice), vec![None], "latch must be consumed for outside round 1");
        let leads = lock(&agent.seen_handoff_leads).clone();
        let inputs = lock(&agent.seen_inputs).clone();
        assert_eq!(leads.len(), 1);
        assert_eq!(inputs.len(), 1);
        assert_eq!(
            leads[0].matches(COMPACTION_LIMIT_MODEL_NOTICE).count(),
            0,
            "real FreshCompactor heir summary drops the committed [mixdog-runtime] Hook row: {}",
            leads[0]
        );
        assert_eq!(
            inputs[0].matches(COMPACTION_LIMIT_MODEL_NOTICE).count(),
            1,
            "outside prompt input must carry the advisory model notice once: {}",
            inputs[0]
        );
        let combined = format!("{}\n\n{}", leads[0], inputs[0]);
        assert_eq!(
            combined.matches(COMPACTION_LIMIT_MODEL_NOTICE).count(),
            1,
            "outside model must receive exactly one copy of the instruction (not 0 and not 2): {combined}"
        );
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
            .expect("hand_over must store Record::Compacted");
        assert!(
            replacement.iter().all(|entry| !entry.body.to_string().contains(COMPACTION_LIMIT_MODEL_NOTICE)),
            "compacted replacement stored by hand_over must not retain a duplicate model-notice row: {replacement:?}"
        );
    }

    // Part 2 (native trip + failed send -> outside hop -> outside fails before output):
    // Because native already produced work (`loop_produced == true`), outside does NOT fail back
    // to a native fallback route (preventing any re-entry over the native-committed transcript).
    {
        #[derive(Default)]
        struct FailingOutsideAfterNative {
            seen_inputs: Mutex<Vec<String>>,
        }

        #[async_trait]
        impl OutsideAgents for FailingOutsideAfterNative {
            fn serves(&self, header: &mixdog_store::schema::record::Header) -> bool {
                provider_of(header) == AGENT_ROUTE
            }
            fn prompts(&self, _: &Value) -> bool {
                true
            }
            async fn run(&self, turn: OutsideTurn) -> RunOutcome {
                let _ = turn.port.input_durable().await;
                lock(&self.seen_inputs).push(prompt_text(&turn.input));
                RunOutcome::Failed(TurnError {
                    message: "account auth failed on outside agent".into(),
                    data: json!({ "reason": "acpAgentAccount" }),
                    provider_error: None,
                })
            }
            async fn unrun(&self, _: &ThreadId, _: &str) {}
            fn loop_turn(&self, _: &ThreadId, _: &mixdog_store::schema::record::Header) -> Option<mixdog_store::schema::record::HeaderChange> {
                None
            }
        }

        let agent = Arc::new(FailingOutsideAfterNative::default());
        OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent.clone()));
        let round = |id: &str| {
            vec![
                StreamEvent::ToolCallDone(ToolCall { id: id.into(), name: "grep".into(), arguments: json!({}), native_type: None }),
                StreamEvent::Completed { stop: Some(StopReason::ToolUse), pricing_model: None, request_ms: None },
            ]
        };
        let primary = OutFrom::new(vec![round("c1"), round("c2"), round("c3"), round("c4")], 4);
        let fallback_native = scripted_rounds(vec![vec![
            StreamEvent::TextDelta("should not run".into()),
            StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None },
        ]]);
        let providers = GatedProviders::new(vec![
            ("primary", primary.clone() as Arc<dyn ProviderAdapter>),
            ("fallback_native", fallback_native.clone() as Arc<dyn ProviderAdapter>),
        ]);
        let config = json!({
            "default": "lead-route",
            "presets": [{
                "id": "lead-route",
                "provider": "primary",
                "model": "m1",
                "fallbacks": [
                    { "provider": AGENT_ROUTE, "model": "gem" },
                    { "provider": "fallback_native", "model": "m2" }
                ]
            }],
            "providers": { "primary": { "enabled": true }, "fallback_native": { "enabled": true } },
        });
        let pool = vec![Arc::new(Says(named_spec("grep"), "alpha beta gamma ".repeat(600))) as Arc<dyn Tool>, named("Skill")];
        let world = turn_world_routed(
            primary,
            Arc::new(NoMcp),
            Vec::new(),
            false,
            None,
            Some(pool),
            Arc::new(MockFileService::default()),
            true,
            Arc::new(Fixed),
            Arc::new(SmallAutoWindow { auto_limit: 500, target_tokens: 400 }),
            false,
            None,
            Some(routed(providers, config)),
        )
        .await;
        let header = json!({
            "provider": "primary",
            "model": "m1",
            "agent": "reviewer",
            "owner": "agent",
            "tools": [{ "name": "grep" }],
            "routeFallbackSource": { "preset": "lead-route" }
        });
        let (id, handle) = started_thread(&world, header).await;

        start_turn(&id, &handle, "inspect the codebase").await;
        until(&world, &handle, "failed turn after outside failure", || {
            world.rig.feeds.frames(id.as_str()).iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "failed")
        })
        .await;

        let inputs = lock(&agent.seen_inputs).clone();
        assert_eq!(inputs.len(), 1);
        assert_eq!(inputs[0].matches(COMPACTION_LIMIT_MODEL_NOTICE).count(), 1);
        assert!(lock(&fallback_native.requests).is_empty(), "outside failure after native produced work must not fail back to a second native loop");
    }

    // Part 3 (outside A trips before output -> SwitchOutside to outside B which consumes the notice
    // onto in-memory prompt_input -> outside B fails before output -> SwitchLoop fail-back to native):
    // Because outside B never committed a notice row, `outside.rs` restores the latch and the native
    // fallback receives exactly one copy of the instruction (not 0 and not 2).
    {
        #[derive(Default)]
        struct ChainedOutsideAgents {
            b_inputs: Mutex<Vec<String>>,
        }

        #[async_trait]
        impl OutsideAgents for ChainedOutsideAgents {
            fn serves(&self, header: &mixdog_store::schema::record::Header) -> bool {
                matches!(provider_of(header), "outside" | AGENT_ROUTE)
            }
            fn prompts(&self, _: &Value) -> bool {
                true
            }
            async fn run(&self, turn: OutsideTurn) -> RunOutcome {
                let _ = turn.port.input_durable().await;
                if provider_of(&turn.header) == "outside" {
                    for _ in 0..DEFAULT_MAX_NO_PROGRESS_COMPACTIONS {
                        turn.compaction_guard.record_compaction();
                    }
                    assert!(turn.compaction_guard.is_stopped());
                } else {
                    lock(&self.b_inputs).push(prompt_text(&turn.input));
                }
                RunOutcome::Failed(TurnError {
                    message: "account auth failed on outside agent".into(),
                    data: json!({ "reason": "acpAgentAccount" }),
                    provider_error: None,
                })
            }
            async fn unrun(&self, _: &ThreadId, _: &str) {}
            fn loop_turn(&self, _: &ThreadId, _: &mixdog_store::schema::record::Header) -> Option<mixdog_store::schema::record::HeaderChange> {
                None
            }
        }

        let agent = Arc::new(ChainedOutsideAgents::default());
        OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent.clone()));
        let round = |id: &str| {
            vec![
                StreamEvent::ToolCallDone(ToolCall { id: id.into(), name: "grep".into(), arguments: json!({}), native_type: None }),
                StreamEvent::Completed { stop: Some(StopReason::ToolUse), pricing_model: None, request_ms: None },
            ]
        };
        let fallback_native = scripted_rounds(vec![
            round("c1"),
            vec![
                StreamEvent::TextDelta("done on native after fail-back".into()),
                StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None },
            ],
        ]);
        let providers = GatedProviders::new(vec![("scripted", fallback_native.clone() as Arc<dyn ProviderAdapter>)]);
        let config = json!({
            "default": "lead-route",
            "presets": [{
                "id": "lead-route",
                "provider": "outside",
                "model": "default",
                "fallbacks": [
                    { "provider": AGENT_ROUTE, "model": "default" },
                    { "provider": "scripted", "model": "m" }
                ]
            }],
            "providers": { "scripted": { "enabled": true } },
        });
        let pool = vec![Arc::new(Says(named_spec("grep"), "small".into())) as Arc<dyn Tool>, named("Skill")];
        let world = turn_world_routed(
            fallback_native.clone(),
            Arc::new(NoMcp),
            Vec::new(),
            false,
            None,
            Some(pool),
            Arc::new(MockFileService::default()),
            true,
            Arc::new(Fixed),
            Arc::new(SmallAutoWindow { auto_limit: 500, target_tokens: 400 }),
            false,
            None,
            Some(routed(providers, config)),
        )
        .await;
        let (id, handle) = started_thread(&world, json!({ "provider": "outside", "model": "default", "agent": "lead", "tools": [{ "name": "grep" }] })).await;

        let covered_before = handle.header_snapshot().get("turnCoverage").cloned();
        start_turn(&id, &handle, "go").await;
        settled_turns(&world, &id, &handle, 1, covered_before).await;

        let b_inputs = lock(&agent.b_inputs).clone();
        assert_eq!(b_inputs.len(), 1);
        assert_eq!(
            b_inputs[0].matches(COMPACTION_LIMIT_MODEL_NOTICE).count(),
            1,
            "outside_b must receive the advisory notice once on prompt_input: {}",
            b_inputs[0]
        );
        let requests = lock(&fallback_native.requests).clone();
        assert_eq!(requests.len(), 2, "native fallback must run both rounds");
        let notice_count = |req: &mixdog_core_api::domain::provider::ModelRequest| -> usize {
            req.messages
                .iter()
                .filter(|m| match &m.content {
                    mixdog_core_api::domain::provider::Content::Text(t) => t.contains(COMPACTION_LIMIT_MODEL_NOTICE),
                    _ => false,
                })
                .count()
        };
        assert_eq!(notice_count(&requests[0]), 1, "native fail-back request 0 must carry exactly one copy of the instruction");
        assert_eq!(notice_count(&requests[1]), 1, "native fail-back request 1 must still carry exactly one copy (no duplicate)");
    }
}

/// Regression (#599): real manual `/compact` (`thread/compact/start` via `HostManualCompaction` -> `SessionCompactors`
/// -> `FreshCompactor`) targeting `acp-antigravity` commits a sendable fresh replay for reducible over-limit Korean
/// history and rejects mandatory irreducible multibyte input before any summary call without mutating persisted state.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn manual_compaction_enforces_acp_replay_byte_limit_on_oversized_multibyte_history() {
    use mixdog_agent::message::content_text;
    use mixdog_agent::project::project_for_wire;
    use mixdog_ai::providers::antigravity_cli::PROVIDER_ID as ACP_ANTIGRAVITY;
    use mixdog_ai::providers::antigravity_cli::host::{PROMPT_TEXT_LIMIT, fresh_prompt_text_bytes};

    const SUMMARY: &str = "## Goal\n- HANDOFF_SUMMARY_599\n\n## Constraints & Preferences\n- (none)\n\n## User Messages\n- (none)\n\n## Progress\n### Done\n- done\n\n### In Progress\n- (none)\n\n### Blocked\n- (none)\n\n## Key Decisions\n- (none)\n\n## Next Steps\n- (none)\n\n## Critical Context\n- (none)\n\n## Relevant Files\n- (none)";

    fn done(text: &str) -> Vec<StreamEvent> {
        vec![StreamEvent::TextDelta(text.to_owned()), StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None }]
    }

    async fn run_turn(world: &World, id: &ThreadId, handle: &Arc<mixdog_core_session::session::SessionHandle>, op: &str, prompt: &str, count: usize) {
        let covered = handle.header_snapshot().get("turnCoverage").cloned();
        let started =
            handle.request(request("turn/start", json!({ "threadId": id, "opId": op, "input": { "prompt": prompt } }), op)).await.expect("turn/start");
        assert!(matches!(started, Reply::Value(_)));
        settled_turns(world, id, handle, count, covered).await;
    }

    async fn setup(prompts: [&str; 2]) -> (World, Arc<Scripted>, ThreadId, Arc<mixdog_core_session::session::SessionHandle>) {
        // Extra summary replies cover ACP folded summarization on reducible history and avoid script exhaustion on unfixed paths.
        let provider = Arc::new(Scripted {
            id: ProviderId::from(ACP_ANTIGRAVITY),
            policy: RetryPolicy::codex_default(),
            keepalive: KeepaliveSchedule::SPEC,
            codec: MockCodec,
            script: Mutex::new(VecDeque::from([done("ok"), done("ok"), done(SUMMARY), done(SUMMARY), done(SUMMARY), done(SUMMARY)])),
            requests: Mutex::new(Vec::new()),
            fail_first: std::sync::atomic::AtomicBool::new(false),
        });
        let world = turn_world_at(
            provider.clone(),
            Arc::new(NoMcp),
            Vec::new(),
            false,
            None,
            None,
            Arc::new(MockFileService::default()),
            false,
            Arc::new(Fixed),
            Arc::new(HeaderCompactConfig),
            true,
            None,
        )
        .await;
        world.registry.init_providers(json!({ ACP_ANTIGRAVITY: { "enabled": true } }).as_object().expect("providers")).await.expect("init acp-antigravity");
        let (id, handle) = started_thread(&world, json!({ "provider": ACP_ANTIGRAVITY, "model": "m", "contextWindow": 200_000 })).await;
        run_turn(&world, &id, &handle, "op-1", prompts[0], 1).await;
        run_turn(&world, &id, &handle, "op-2", prompts[1], 2).await;
        (world, provider, id, handle)
    }

    // 52,000 Korean chars = 156,000 UTF-8 bytes (~78k estimated tokens < 200k window, yet > 150,000-byte ACP prompt limit).
    let oversized_korean = "가나다라".repeat(13_000);

    // Reducible over-limit Korean history commits a sendable fresh replay that keeps summary + latest input under the host limit.
    {
        let earlier = format!("이전 대화 기록 {oversized_korean}");
        let (world, provider, id, handle) = setup([earlier.as_str(), "최신 요청을 유지해줘 KEEP_USER_599"]).await;

        let before_rows = world.directory.model_context(&id).read().await.expect("pre-compact model context");
        assert_eq!(before_rows, world.rig.store.model_context(&id));
        let before_messages: Vec<_> = before_rows.iter().map(|(_, row)| message_of(row).expect("valid row")).collect();
        assert!(fresh_prompt_text_bytes(&project_for_wire(&before_messages)) > PROMPT_TEXT_LIMIT);
        let calls_before = lock(&provider.requests).len();
        assert_eq!(calls_before, 2);

        let Reply::Value(reply) = handle
            .request(request("thread/compact/start", json!({ "threadId": id, "opId": "op-compact-ok" }), "op-compact-ok"))
            .await
            .expect("thread/compact/start")
        else {
            panic!("thread/compact/start must reply with a value");
        };

        assert_eq!(reply["changed"], json!(true), "reducible over-limit Korean history must compact: {reply}");
        assert!(reply.get("error").is_none_or(Value::is_null), "reducible compaction must not error: {reply}");
        assert_eq!(reply["freshContext"], json!(true), "reducible compaction must report freshContext=true: {reply}");
        assert!(lock(&provider.requests).len() > calls_before, "reducible manual compact must run summarization");

        assert!(world.rig.store.records(&id).iter().any(|(_, r)| matches!(r, Record::Compacted(_))), "must persist Record::Compacted");
        let after_rows = world.directory.model_context(&id).read().await.expect("post-compact model context");
        assert_eq!(after_rows, world.rig.store.model_context(&id));
        let after_messages: Vec<_> = after_rows.iter().map(|(_, row)| message_of(row).expect("valid row")).collect();
        assert!(after_messages.iter().any(|m| m.text().contains("HANDOFF_SUMMARY_599")), "persisted context must contain summary");
        assert!(after_messages.iter().any(|m| m.role() == Role::User && m.text().contains("KEEP_USER_599")), "persisted context must keep latest user input");
        assert!(fresh_prompt_text_bytes(&project_for_wire(&after_messages)) <= PROMPT_TEXT_LIMIT);

        let header = handle.live_header().header();
        assert_eq!(header.get("compaction").and_then(|c| c.get("lastChanged")), Some(&json!(true)));
        assert_eq!(header.get("pendingCacheBreakIntent"), Some(&json!("manual_compaction")));

        {
            let mut script = lock(&provider.script);
            script.clear();
            script.push_back(done("ok"));
        }
        run_turn(&world, &id, &handle, "op-3", "다음 작업을 이어서 진행해줘 NEXT_USER_599", 3).await;
        let next_req = lock(&provider.requests).last().cloned().expect("next turn request");
        let next_bytes = fresh_prompt_text_bytes(&next_req.messages);
        assert!(next_bytes <= PROMPT_TEXT_LIMIT, "persisted context with next user prompt must fit {PROMPT_TEXT_LIMIT}-byte ACP limit, got {next_bytes}");
        assert!(next_req.messages.iter().any(|m| content_text(&m.content).contains("HANDOFF_SUMMARY_599")));
        assert!(next_req.messages.iter().any(|m| m.role == Role::User && content_text(&m.content).contains("KEEP_USER_599")));
        assert!(next_req.messages.iter().any(|m| m.role == Role::User && content_text(&m.content).contains("NEXT_USER_599")));
    }

    // Mandatory irreducible multibyte input rejects before any summary call and preserves persisted state untouched.
    {
        let mandatory_input = format!("MANDATORY_INPUT_599 {oversized_korean}");
        let (world, provider, id, handle) = setup(["이전 대화 맥락", mandatory_input.as_str()]).await;

        let before_rows = world.directory.model_context(&id).read().await.expect("pre-compact model context");
        let before_store_rows = world.rig.store.model_context(&id);
        assert_eq!(before_rows, before_store_rows);
        let before_messages: Vec<_> = before_rows.iter().map(|(_, row)| message_of(row).expect("valid row")).collect();
        assert!(before_messages.iter().any(|m| m.role() == Role::User && m.text().contains("MANDATORY_INPUT_599")));
        let before_projected = project_for_wire(&before_messages);
        assert!(fresh_prompt_text_bytes(&before_projected) > PROMPT_TEXT_LIMIT);
        assert!(
            before_projected.iter().rfind(|m| m.role == Role::User).is_some_and(|m| fresh_prompt_text_bytes(std::slice::from_ref(m)) > PROMPT_TEXT_LIMIT),
            "mandatory user input alone must exceed {PROMPT_TEXT_LIMIT}-byte ACP prompt limit"
        );
        let calls_before = lock(&provider.requests).len();
        assert_eq!(calls_before, 2);

        let Reply::Value(reply) = handle
            .request(request("thread/compact/start", json!({ "threadId": id, "opId": "op-compact-reject" }), "op-compact-reject"))
            .await
            .expect("thread/compact/start")
        else {
            panic!("thread/compact/start must reply with a value");
        };

        assert_eq!(lock(&provider.requests).len(), calls_before, "mandatory irreducible input must reject before any summary call");
        assert_eq!(reply["changed"], json!(false), "mandatory irreducible input must not apply compaction: {reply}");
        let error = reply.get("error").and_then(Value::as_str).expect("rejection must surface an error");
        assert!(
            error.contains("Antigravity CLI fresh replay") && error.contains(&PROMPT_TEXT_LIMIT.to_string()),
            "rejection must cite the ACP fresh replay byte limit: {reply}"
        );
        assert_eq!(reply["freshContext"], json!(false), "rejected compaction must report freshContext=false: {reply}");

        assert!(world.rig.store.records(&id).iter().all(|(_, r)| !matches!(r, Record::Compacted(_))), "rejected compaction must not persist Record::Compacted");
        let after_rows = world.directory.model_context(&id).read().await.expect("post-rejection model context");
        assert_eq!(after_rows, before_rows, "rejected compaction must preserve persisted model_context untouched");
        assert_eq!(world.rig.store.model_context(&id), before_store_rows, "rejected compaction must preserve stored context untouched");

        let header = handle.live_header().header();
        assert_eq!(header.get("compaction").and_then(|c| c.get("lastChanged")), Some(&json!(false)));
        assert_eq!(header.get("compaction").and_then(|c| c.get("lastStage")), Some(&json!("manual_failed")));
        assert_eq!(header.get("compaction").and_then(|c| c.get("lastError")), Some(&json!(error)));
        assert!(header.get("pendingCacheBreakIntent").is_none(), "rejected compaction must not arm pendingCacheBreakIntent");
    }
}

const ACP_CONCISE_SUMMARY_599: &str = "## Goal\n- OK599\n## Constraints\n- b\n## User Messages\n- c\n## Progress\n- d\n## Key Decisions\n- e\n## Next Steps\n- f\n## Critical Context\n- g\n## Relevant Files\n- h";

struct AcpIdleConfig(Value);

impl crate::run_host::host_seams::ConfigSeams for AcpIdleConfig {
    fn hidden_agent(&self, agent: Option<&str>) -> bool {
        HeaderCompactConfig.hidden_agent(agent)
    }
    fn synced_compaction(&self, header: &mixdog_store::schema::record::Header, install: bool) -> Option<Value> {
        HeaderCompactConfig.synced_compaction(header, install)
    }
    fn route_config(&self, header: &mixdog_store::schema::record::Header) -> mixdog_app_protocol::v2::thread::ThreadRoute {
        let mut route = HeaderCompactConfig.route_config(header);
        route.auto_clear = Some(self.0.clone());
        route
    }
    fn settings_changes(&self, thread: &ThreadId) -> Option<mixdog_core_session::session::turn_ops::SettingsFeed> {
        HeaderCompactConfig.settings_changes(thread)
    }
    fn run_settings(&self, thread: &ThreadId, header: &mixdog_store::schema::record::Header) -> crate::run_host::assemble::RunSettings {
        let mut settings = HeaderCompactConfig.run_settings(thread, header);
        if let Some(compact) = settings.compact.as_mut() {
            compact.auto = false;
        }
        settings
    }
    fn stored_instruction_files(&self) -> Option<Value> {
        HeaderCompactConfig.stored_instruction_files()
    }
    fn response_language(&self) -> Option<(String, String)> {
        HeaderCompactConfig.response_language()
    }
}

fn acp_text_done(text: &str) -> Vec<StreamEvent> {
    vec![StreamEvent::TextDelta(text.to_owned()), StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None }]
}

async fn start_thread_with_op(world: &World, op: &str, header: Value) -> (ThreadId, Arc<mixdog_core_session::session::SessionHandle>) {
    let reply = world
        .directory
        .request(request("thread/start", json!({ "opId": op, "kind": "task", "projectPath": world.workspace.path() }), op))
        .await
        .expect("thread/start");
    let Reply::Subscribe(subscribe) = reply else { panic!("thread/start subscribes") };
    let id = ThreadId::from(subscribe.result["thread"]["id"].as_str().expect("thread id"));
    let handle = world.directory.handle(&id).expect("loaded");
    handle
        .request(CoreRequest {
            method: Method("thread/header/patch"),
            params: json!({ "threadId": id, "set": header }),
            op: None,
            ctx: CallContext::internal("test"),
        })
        .await
        .expect("route");
    (id, handle)
}

async fn run_settled_turn(world: &World, id: &ThreadId, handle: &Arc<mixdog_core_session::session::SessionHandle>, op: &str, prompt: &str, count: usize) {
    let covered = handle.header_snapshot().get("turnCoverage").cloned();
    let started = handle.request(request("turn/start", json!({ "threadId": id, "opId": op, "input": { "prompt": prompt } }), op)).await.expect("turn/start");
    assert!(matches!(started, Reply::Value(_)));
    settled_turns(world, id, handle, count, covered).await;
}

struct AcpArmedIdleOverflowFixture {
    clock: Arc<Moving>,
    world: World,
    provider: Arc<Scripted>,
    id: ThreadId,
    handle: Arc<mixdog_core_session::session::SessionHandle>,
    tight_prompt: String,
    overflowing_summary: String,
}

async fn setup_acp_armed_idle_overflow_fixture() -> AcpArmedIdleOverflowFixture {
    use std::sync::atomic::{AtomicI64, Ordering};

    use mixdog_agent::project::project_for_wire;
    use mixdog_ai::providers::antigravity_cli::PROVIDER_ID as ACP_ANTIGRAVITY;
    use mixdog_ai::providers::antigravity_cli::host::{PROMPT_TEXT_LIMIT, fresh_prompt_text_bytes};

    async fn setup_world(
        clock: Arc<Moving>,
        script: Vec<Vec<StreamEvent>>,
        auto_clear: Value,
    ) -> (World, Arc<Scripted>, ThreadId, Arc<mixdog_core_session::session::SessionHandle>) {
        let provider = Arc::new(Scripted {
            id: ProviderId::from(ACP_ANTIGRAVITY),
            policy: RetryPolicy::codex_default(),
            keepalive: KeepaliveSchedule::SPEC,
            codec: MockCodec,
            script: Mutex::new(VecDeque::from(script)),
            requests: Mutex::new(Vec::new()),
            fail_first: std::sync::atomic::AtomicBool::new(false),
        });
        let world = turn_world_at(
            provider.clone(),
            Arc::new(NoMcp),
            Vec::new(),
            false,
            None,
            None,
            Arc::new(MockFileService::default()),
            false,
            clock,
            Arc::new(AcpIdleConfig(auto_clear)),
            true,
            None,
        )
        .await;
        world.registry.init_providers(json!({ ACP_ANTIGRAVITY: { "enabled": true } }).as_object().expect("providers")).await.expect("init acp-antigravity");
        let (id, handle) = started_thread(&world, json!({ "provider": ACP_ANTIGRAVITY, "model": "m", "contextWindow": 1_048_576 })).await;
        (world, provider, id, handle)
    }

    let older_user = format!("이전 대화: {}", "기록".repeat(2_000));
    let base_latest = "요청: ".to_owned();
    let auto_clear = json!({ "enabled": true, "idleMs": 300_000, "minContextPercent": 0 });

    let base_header_bytes = {
        let probe_clock = Arc::new(Moving(AtomicI64::new(1_700_000_000_000)));
        let (world, _, id, handle) =
            setup_world(probe_clock, vec![acp_text_done("ok"), acp_text_done("ok"), acp_text_done(ACP_CONCISE_SUMMARY_599)], auto_clear.clone()).await;
        run_settled_turn(&world, &id, &handle, "op-p1", &older_user, 1).await;
        run_settled_turn(&world, &id, &handle, "op-p2", &base_latest, 2).await;
        let Reply::Value(reply) =
            handle.request(request("thread/compact/start", json!({ "threadId": id, "opId": "op-p-compact" }), "op-p-compact")).await.expect("probe compact")
        else {
            panic!("probe compact must reply with a value");
        };
        assert_eq!(reply["changed"], json!(true), "probe compact must succeed: {reply}");
        let rows = world.directory.model_context(&id).read().await.expect("probe model context");
        let messages: Vec<_> = rows.iter().map(|(_, row)| message_of(row).expect("valid row")).collect();
        fresh_prompt_text_bytes(&project_for_wire(&messages)) - (2 + ACP_CONCISE_SUMMARY_599.len())
    };

    let tight_prompt = format!("{base_latest}{}", "x".repeat(PROMPT_TEXT_LIMIT - 180 - base_header_bytes));
    let overflowing_summary = format!("{ACP_CONCISE_SUMMARY_599}\n- {}", "y".repeat(300));
    let clock = Arc::new(Moving(AtomicI64::new(1_700_000_000_000)));
    let (world, provider, id, handle) = setup_world(clock.clone(), vec![acp_text_done("ok"), acp_text_done("ok")], auto_clear).await;
    run_settled_turn(&world, &id, &handle, "op-1", &older_user, 1).await;
    run_settled_turn(&world, &id, &handle, "op-2", &tight_prompt, 2).await;
    assert_eq!(lock(&provider.requests).len(), 2);

    // First idle auto-clear pays for one overflowing ACP summary, records the room floor, and still lets Turn 3 complete.
    clock.0.fetch_add(10 * 60_000, Ordering::SeqCst);
    lock(&provider.script).extend([acp_text_done(&overflowing_summary), acp_text_done("turn-3-ok")]);
    run_settled_turn(&world, &id, &handle, "op-3", &tight_prompt, 3).await;
    assert_eq!(lock(&provider.requests).len(), 4, "first idle auto-clear runs one overflowing summary plus Turn 3");
    assert!(world.rig.store.records(&id).iter().all(|(_, r)| !matches!(r, Record::Compacted(_))));

    AcpArmedIdleOverflowFixture { clock, world, provider, id, handle, tight_prompt, overflowing_summary }
}

/// Regression (#599 P1): an idle auto-clear before submission runs through `HostManualCompaction` (`active_turn: false`)
/// and must enforce the completed-handoff room floor after an ACP handoff overflow without repeating the expensive summary,
/// blocking live sends, preventing explicit manual `/compact`, or adding active-turn continuation text.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn idle_auto_clear_enforces_acp_completed_handoff_room_floor_without_blocking_manual_or_live_sends() {
    use std::sync::atomic::Ordering;

    use mixdog_agent::message::{Source, content_text};
    use mixdog_agent::project::project_for_wire;
    use mixdog_ai::providers::antigravity_cli::host::{PROMPT_TEXT_LIMIT, fresh_prompt_text_bytes};

    let AcpArmedIdleOverflowFixture { clock, world, provider, id, handle, tight_prompt, .. } = setup_acp_armed_idle_overflow_fixture().await;

    // Second idle auto-clear on equally tight history makes zero summary calls and does not block Turn 4.
    clock.0.fetch_add(10 * 60_000, Ordering::SeqCst);
    lock(&provider.script).push_back(acp_text_done("turn-4-ok"));
    run_settled_turn(&world, &id, &handle, "op-4", &tight_prompt, 4).await;
    assert_eq!(lock(&provider.requests).len(), 5, "second idle auto-clear must make zero summary calls");
    assert!(world.rig.store.records(&id).iter().all(|(_, r)| !matches!(r, Record::Compacted(_))));

    // Explicit manual `/compact` stays allowed on the same tight history, emits no continuation text, and commits.
    let calls_before_manual = lock(&provider.requests).len();
    lock(&provider.script).extend(std::iter::repeat_with(|| acp_text_done(ACP_CONCISE_SUMMARY_599)).take(8));
    let Reply::Value(reply) =
        handle.request(request("thread/compact/start", json!({ "threadId": id, "opId": "op-manual" }), "op-manual")).await.expect("manual compact")
    else {
        panic!("manual compact must reply with a value");
    };
    assert_eq!(reply["changed"], json!(true), "true manual /compact must remain allowed: {reply}");
    assert_eq!(reply["freshContext"], json!(true), "manual /compact must report freshContext=true: {reply}");
    assert!(lock(&provider.requests).len() > calls_before_manual, "manual /compact must run summarization");
    assert!(world.rig.store.records(&id).iter().any(|(_, r)| matches!(r, Record::Compacted(_))));

    let after_rows = world.directory.model_context(&id).read().await.expect("post-compact model context");
    let after_messages: Vec<_> = after_rows.iter().map(|(_, row)| message_of(row).expect("valid row")).collect();
    assert!(after_messages.iter().any(|m| m.text().contains("OK599")));
    assert!(after_messages.iter().all(|m| m.source != Some(Source::ActiveTurnContinuation)));
    assert!(fresh_prompt_text_bytes(&project_for_wire(&after_messages)) <= PROMPT_TEXT_LIMIT);

    let calls_after_manual = lock(&provider.requests).len();
    {
        let mut script = lock(&provider.script);
        script.clear();
        script.push_back(acp_text_done("turn-5-ok"));
    }
    run_settled_turn(&world, &id, &handle, "op-5", "다음 작업 NEXT_599", 5).await;
    assert_eq!(lock(&provider.requests).len(), calls_after_manual + 1);
    let next_req = lock(&provider.requests).last().cloned().expect("next turn request");
    assert!(next_req.messages.iter().any(|m| content_text(&m.content).contains("OK599")));
    assert!(next_req.messages.iter().any(|m| m.role == Role::User && content_text(&m.content).contains("NEXT_599")));
}

/// Regression (#599 copy-only heir): copying an ACP source via `thread/fork` (`compact: true`) into a non-ACP heir
/// must judge the compacted copy against the heir's route/token budget instead of the source's 150,000-byte ACP limit.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acp_source_compacted_copy_to_non_acp_heir_allows_over_acp_byte_limit_when_within_token_budget() {
    use mixdog_agent::project::project_for_wire;
    use mixdog_ai::providers::antigravity_cli::PROVIDER_ID as ACP_ANTIGRAVITY;
    use mixdog_ai::providers::antigravity_cli::host::{PROMPT_TEXT_LIMIT, fresh_prompt_text_bytes};

    const SUMMARY_BASE: &str = "## Goal\n- HANDOFF_HEIR_599\n## Constraints\n- b\n## User Messages\n- c\n## Progress\n- d\n## Key Decisions\n- e\n## Next Steps\n- f\n## Critical Context\n- g\n## Relevant Files\n- h";

    let provider = Arc::new(Scripted {
        id: ProviderId::from(ACP_ANTIGRAVITY),
        policy: RetryPolicy::codex_default(),
        keepalive: KeepaliveSchedule::SPEC,
        codec: MockCodec,
        script: Mutex::new(VecDeque::from([acp_text_done("ok"), acp_text_done("ok")])),
        requests: Mutex::new(Vec::new()),
        fail_first: std::sync::atomic::AtomicBool::new(false),
    });
    let world = turn_world_at(
        provider.clone(),
        Arc::new(NoMcp),
        Vec::new(),
        false,
        None,
        None,
        Arc::new(MockFileService::default()),
        false,
        Arc::new(Fixed),
        Arc::new(HeaderCompactConfig),
        true,
        None,
    )
    .await;
    world.registry.init_providers(json!({ ACP_ANTIGRAVITY: { "enabled": true } }).as_object().expect("providers")).await.expect("init acp-antigravity");

    let (source_id, source_handle) =
        start_thread_with_op(&world, "op-start-source", json!({ "provider": ACP_ANTIGRAVITY, "model": "m", "contextWindow": 1_048_576 })).await;
    let (heir_id, _heir_handle) =
        start_thread_with_op(&world, "op-start-heir", json!({ "provider": "openai", "model": "gpt-5", "contextWindow": 1_048_576 })).await;
    *lock(&world.rig.inherit.budget) = Some(200_000);
    *lock(&world.rig.inherit.basis) = Some((200_000, 60_000, true));

    // Retained latest prompt fits under the 150,000-byte ACP limit (~145 KB), while the summarized handoff (~7.6 KB)
    // pushes the combined compacted copy past 150,000 bytes (~51k tokens << 200k non-ACP heir budget).
    let older_user = format!("이전 대화 맥락: {}", "기록".repeat(2_000));
    let retained_prompt = format!("최신 요청 KEEP_HEIR_599 {}", "word ".repeat(29_000));
    let long_summary = format!("{SUMMARY_BASE}\n- {}", "note ".repeat(1_500));
    run_settled_turn(&world, &source_id, &source_handle, "op-1", &older_user, 1).await;
    run_settled_turn(&world, &source_id, &source_handle, "op-2", &retained_prompt, 2).await;

    let before_source_rows = world.directory.model_context(&source_id).read().await.expect("source model context before fork");
    let before_source_messages: Vec<_> = before_source_rows.iter().map(|(_, row)| message_of(row).expect("valid source row")).collect();
    let latest_projected = project_for_wire(&before_source_messages);
    assert!(
        latest_projected.iter().rfind(|m| m.role == Role::User).is_some_and(|m| fresh_prompt_text_bytes(std::slice::from_ref(m)) < PROMPT_TEXT_LIMIT),
        "retained source request alone must stay under {PROMPT_TEXT_LIMIT} bytes so overflow comes from handoff + retained request"
    );
    assert_eq!(lock(&provider.requests).len(), 2);

    lock(&provider.script).extend(std::iter::repeat_with(|| acp_text_done(&long_summary)).take(4));
    let Reply::Value(fork) = source_handle
        .request(request(
            "thread/fork",
            json!({ "threadId": source_id, "intoThreadId": heir_id, "compact": true, "opId": "op-fork-non-acp" }),
            "op-fork-non-acp",
        ))
        .await
        .expect("compacted copy from ACP source to non-ACP heir within token budget must succeed")
    else {
        panic!("thread/fork must reply with a value");
    };

    assert_eq!(fork["compacted"], json!(true), "non-ACP heir copy must report compacted=true: {fork}");
    assert_eq!(fork["provider"], json!("openai"), "heir must keep its non-ACP route: {fork}");
    assert!(lock(&provider.requests).len() > 2, "compacted copy must run summarization");

    let heir_rows = world.directory.model_context(&heir_id).read().await.expect("heir model context");
    assert_eq!(heir_rows, world.rig.store.model_context(&heir_id));
    let heir_messages: Vec<_> = heir_rows.iter().map(|(_, row)| message_of(row).expect("valid heir row")).collect();
    assert!(heir_messages.iter().any(|m| m.text().contains("HANDOFF_HEIR_599")), "heir must receive the summarized handoff");
    assert!(heir_messages.iter().any(|m| m.role() == Role::User && m.text().contains("KEEP_HEIR_599")), "heir must retain the latest user request");
    let heir_acp_bytes = fresh_prompt_text_bytes(&project_for_wire(&heir_messages));
    assert!(
        heir_acp_bytes > PROMPT_TEXT_LIMIT,
        "summarized handoff + retained request must exceed ACP {PROMPT_TEXT_LIMIT}-byte cap ({heir_acp_bytes} bytes) yet succeed for non-ACP heir"
    );

    assert_eq!(
        world.directory.model_context(&source_id).read().await.expect("source model context after fork"),
        before_source_rows,
        "copy-only heir compaction must leave source model_context untouched"
    );
    assert!(
        world.rig.store.records(&source_id).iter().all(|(_, r)| !matches!(r, Record::Compacted(_))),
        "copy-only heir compaction must not commit Record::Compacted to source"
    );
}

/// Regression (#599 copy-only heir): a successful compacted copy via `thread/fork` (`compact: true`) does not commit to
/// the source thread and must not clear the source's previously recorded ACP failed-room guard (`acp_handoff_overflow`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compacted_copy_for_heir_preserves_acp_source_failed_room_guard() {
    use std::sync::atomic::Ordering;

    use mixdog_ai::providers::antigravity_cli::PROVIDER_ID as ACP_ANTIGRAVITY;

    let AcpArmedIdleOverflowFixture { clock, world, provider, id: source_id, handle: source_handle, tight_prompt, overflowing_summary } =
        setup_acp_armed_idle_overflow_fixture().await;
    let (heir_id, _heir_handle) =
        start_thread_with_op(&world, "op-start-heir", json!({ "provider": ACP_ANTIGRAVITY, "model": "m", "contextWindow": 1_048_576 })).await;
    *lock(&world.rig.inherit.budget) = Some(200_000);
    *lock(&world.rig.inherit.basis) = Some((200_000, 100_000, true));

    let source_rows_before_copy = world.directory.model_context(&source_id).read().await.expect("source model context before copy");

    // A successful compacted copy into an heir must leave the source transcript untouched and preserve its failed-room guard.
    lock(&provider.script).extend(std::iter::repeat_with(|| acp_text_done(ACP_CONCISE_SUMMARY_599)).take(8));
    let Reply::Value(fork) = source_handle
        .request(request("thread/fork", json!({ "threadId": source_id, "intoThreadId": heir_id, "compact": true, "opId": "op-fork-copy" }), "op-fork-copy"))
        .await
        .expect("compacted copy for heir must succeed")
    else {
        panic!("thread/fork must reply with a value");
    };
    assert_eq!(fork["compacted"], json!(true), "copy for heir must report compacted=true: {fork}");
    let calls_after_copy = lock(&provider.requests).len();
    assert!(calls_after_copy > 4, "compacted copy must run summarization");
    let heir_rows = world.directory.model_context(&heir_id).read().await.expect("heir model context");
    assert_eq!(heir_rows, world.rig.store.model_context(&heir_id));
    let heir_messages: Vec<_> = heir_rows.iter().map(|(_, row)| message_of(row).expect("valid heir row")).collect();
    assert!(heir_messages.iter().any(|m| m.text().contains("OK599")), "heir must receive the concise handoff summary");
    assert_eq!(
        world.directory.model_context(&source_id).read().await.expect("source model context after copy"),
        source_rows_before_copy,
        "copy-only heir compaction must leave source model_context untouched"
    );
    assert!(
        world.rig.store.records(&source_id).iter().all(|(_, r)| !matches!(r, Record::Compacted(_))),
        "copy-only heir compaction must not commit Record::Compacted to source"
    );

    // Supply enough overflowing summary replies for multi-leg folded ACP summarization on an unfixed path plus live
    // Turn 4 so the red run reaches the guard assertion instead of exhausting the script.
    {
        let mut script = lock(&provider.script);
        script.clear();
        script.extend(std::iter::repeat_with(|| acp_text_done(&overflowing_summary)).take(8));
        script.push_back(acp_text_done("turn-4-ok"));
    }
    clock.0.fetch_add(10 * 60_000, Ordering::SeqCst);
    run_settled_turn(&world, &source_id, &source_handle, "op-4", &tight_prompt, 4).await;
    assert_eq!(
        lock(&provider.requests).len(),
        calls_after_copy + 1,
        "a successful compacted copy for an heir must not clear the source's previous failed-room guard"
    );
    let last_req = lock(&provider.requests).last().cloned().expect("turn 4 request");
    assert_ne!(last_req.options.request_kind.as_deref(), Some("compaction"), "the only post-copy call must be live Turn 4");
    assert!(world.rig.store.records(&source_id).iter().all(|(_, r)| !matches!(r, Record::Compacted(_))));
}
