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
    /// The next world's reports are prepared by its rig, where a test holds them (`TestCompaction::prepare_held`).
    pub(super) static RIG_METERS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Where the next world's calls go on in the background.
    pub(super) static BACKGROUND: RefCell<Option<mixdog_agent::tools::ToolBackground>> = const { RefCell::new(None) };
}

/// A generation that asks to go on in the background as it starts, and never ends.
struct KeptGeneration(ToolSpec);

#[async_trait]
impl Tool for KeptGeneration {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    async fn call(&self, ctx: &ToolContext, _: JsonValue) -> ToolOutcome {
        let background = ctx.options.background.as_ref().expect("the call has a way to the background");
        background.go_on(mixdog_core_api::domain::tool::BackgroundAsk::AtOnce);
        std::future::pending().await
    }
}

/// An outside agent's calls go on by their own ask alone, never on new user input, yet the generations of its turn are
/// one set as the loop's are.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_generations_of_an_outside_agents_turn_are_one_set() {
    let hub = mixdog_tools::exec::WakeHub::new();
    let board = mixdog_agent::agent_tool::board::JobBoard::of_tool_calls(Arc::new(Fixed), None);
    BACKGROUND.with(|slot| *slot.borrow_mut() = Some(mixdog_agent::tools::ToolBackground { wake: Some(hub.clone()), on_input: true, calls: board.clone() }));
    let arguments = json!({ "action": "generate", "kind": "image", "prompt": "a fox" });
    let call = ToolCall { id: "c1".into(), name: "media".into(), arguments, native_type: None };
    let agent = Arc::new(Agent { call: Some(call), ..Agent::default() });
    let header = json!({ "provider": "outside", "model": "default", "agent": "lead", "tools": [{ "name": "media" }] });
    let mut spec = named("media").spec().clone();
    spec.annotations = ToolAnnotations::default();
    let pool: Vec<Arc<dyn Tool>> = vec![Arc::new(KeptGeneration(spec))];
    let (world, id, handle) = outside_with_fallbacks_over(&agent, json!([]), Vec::new(), header, Some(pool)).await;

    start_turn(&id, &handle, "draw").await;
    until(&world, &handle, "the call's answer", || !lock(&agent.results).is_empty()).await;

    let running = board.running_of(id.as_str());
    assert_eq!(running.len(), 1, "{:?}", lock(&agent.results));
    assert!(hub.gather_waits(&running[0].0), "the generation is in no set");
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
    /// The store stops taking writes as it begins to compact.
    disk_full: Mutex<Option<Arc<Mutex<Option<Arc<str>>>>>>,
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
    /// The input as it is sent behind that summary.
    sent_inputs: Mutex<Vec<String>>,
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
    /// The stop reason its finished turns report.
    stops: Option<&'static str>,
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
            let _ = turn.port.input_durable().await;
            if let Some(failing) = lock(&self.disk_full).take() {
                *lock(&failing) = Some("disk full".into());
            }
            let made = turn.history.compact().await.map(|o| o.map(|h| h.render_body(true)));
            lock(&self.rebuilt_prompts).push(turn.history.rebuilt_prompt().map(|opt| opt.is_some()));
            lock(&self.sent_inputs).push(prompt_text(&turn.history.sent_input(turn.input.clone())));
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
            stop_reason: self.stops.map(str::to_owned),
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

/// The loop's provider of the route `primary` whose accounts are all out from its `from`th request on (counted from 0):
/// that request is refused before anything is sent, as an account rotation with no account left refuses it.
struct OutFrom {
    inner: Arc<ArmedRefusal>,
    from: usize,
    sent: std::sync::atomic::AtomicUsize,
    /// Run as its second request arrives.
    on_second: Mutex<Option<Box<dyn FnOnce() + Send>>>,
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
        Arc::new(Self { inner: ArmedRefusal::new(script), from, sent: std::sync::atomic::AtomicUsize::new(0), on_second: Mutex::default() })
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
        if history_reply(&request).is_some() {
            return self.inner.attempt(request).await;
        }
        let sent = self.sent.fetch_add(1, Ordering::SeqCst);
        if let Some(run) = lock(&self.on_second).take_if(|_| sent == 1) {
            run();
        }
        if sent >= self.from {
            let mut out = ProviderError::new(mixdog_core_api::domain::provider::ErrorKind::QuotaExhausted, DeliveryState::NotSent);
            out.message = "OpenAI OAuth quota/rate limit hit: All connected accounts have exhausted their quota.".into();
            *lock(&self.inner.refusal) = Some(out);
        }
        self.inner.attempt(request).await
    }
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

/// A Stop hook that blocks the end of the next world's turn once; its config is [`write_stop_hook_config`]'s.
fn block_one_stop() {
    let block = r#"{"decision":"block","reason":"keep going"}"#.to_owned();
    HOOK_PROCESSES.with(|slot| *slot.borrow_mut() = Some(Arc::new(ScriptedHookProcesses::new([block], None))));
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

mod acp_room;
mod agent_compaction;
mod compaction_guard;
mod hand_over;
mod pending_final;
mod quota_fallback;
mod rounds;
mod steers;
mod turn_lifecycle;
mod vision;

/// An outside agent's turns reach the session search like any other: each message once and in order.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_outside_agents_turns_are_searchable() {
    let data = tempfile::tempdir().expect("data dir");
    let threads = search_store(data.path()).await;
    let replies = VecDeque::from(["first reply".to_owned(), "second reply".to_owned()]);
    let agent = Arc::new(Agent { defer_replies: Mutex::new(replies), ..Agent::default() });
    OUTSIDE.with(|slot| *slot.borrow_mut() = Some(agent));
    let files = Arc::new(MockFileService::default());
    let store = Some(threads.clone() as Arc<dyn mixdog_core_session::session::ThreadStore>);
    let world =
        turn_world_routed(scripted(&[]), Arc::new(NoMcp), Vec::new(), false, store, None, files, true, Arc::new(Fixed), Arc::new(Config), false, None, None)
            .await;
    let (id, handle) = started_thread(&world, json!({ "provider": "outside", "model": "default" })).await;
    for (op, prompt) in [("op-1", "first"), ("op-2", "second")] {
        handle.request(request("turn/start", json!({ "threadId": id, "opId": op, "input": { "prompt": prompt } }), op)).await.expect("turn/start");
        eventually_on_awaiting(|| "the turn's end".to_owned(), &[handle.stepped()], || (!handle.turn_busy()).then_some(())).await;
    }
    searched(&threads, &id, &["first", "first reply", "second", "second reply"]).await;
}
