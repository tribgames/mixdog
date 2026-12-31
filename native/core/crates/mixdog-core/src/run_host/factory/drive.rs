//! One turn's drive: setup, the loop run and its outcome.

use super::*;
use mixdog_agent::response::Termination;

pub(super) async fn flush_buffered_switches(switch_bus: Option<&Arc<RouteSwitchBus>>, port: &RunPort) {
    if let Some(bus) = switch_bus {
        stage_switches(port, bus.drain_buffered()).await;
    }
}

async fn stage_switches(port: &RunPort, events: Vec<mixdog_core_run::run_host::route_fallback::RouteSwitchEvent>) {
    let closing = port.closing();
    for event in events {
        let _ = closing.stage("route_switch".to_owned(), Some(event.to_value())).await;
    }
}

async fn post_switch_notice(port: &RunPort, notice: Option<(String, Option<mixdog_agent::env::NoticePayload>)>) {
    let Some((text, payload)) = notice else { return };
    match payload {
        Some(payload) => {
            let _ = port.coded_notice(text, mixdog_agent::env::Tone::Info, payload).await;
        }
        None => {
            let _ = port.notice(text, mixdog_agent::env::Tone::Info).await;
        }
    }
}

fn publish_agent_route(
    liveness: &mixdog_services::task_reports::runtime_state::RuntimeLiveness,
    thread: &ThreadId,
    header: &mixdog_store::schema::record::Header,
) {
    if mixdog_store::agent_mode::is_agent_owner(header) {
        let route = ["provider", "model", "effort", "fast"].into_iter().filter_map(|key| Some((key.to_owned(), header.get(key)?.clone()))).collect();
        liveness.publish_request_route(thread.as_str(), route);
    }
}

/// The end of a turn stopped at a route hop: a watchdog's stop is its stalled failure, any other closes the prompt as stopped.
async fn hop_stopped(signal: &mixdog_agent::cancel::Cancel, port: &RunPort, input_item: &ItemId, input_body: &Value) -> RunOutcome {
    if signal.is_aborted() && is_watchdog_abort(&signal.reason()) {
        return failed(signal.reason(), Value::Null);
    }
    close_stopped_prompt(port, input_item, input_body, signal.close_reason()).await;
    RunOutcome::Interrupted
}

/// What a stop that lands before the model loop needs of the run: the loop closes a stop that lands inside it
/// ([`close_cancelled`]); this closes one that ends the run's setup.
pub(super) struct BeforeLoop {
    pub(super) port: RunPort,
    pub(super) input_item: ItemId,
    pub(super) input_body: Value,
    pub(super) cancel: tokio_util::sync::CancellationToken,
    pub(super) signal: mixdog_agent::cancel::Cancel,
    /// Set once the run reaches its model loop.
    pub(super) asked: Arc<std::sync::atomic::AtomicBool>,
}

impl BeforeLoop {
    pub(super) async fn settle(self, outcome: RunOutcome) -> RunOutcome {
        let reported_failure = matches!(outcome, RunOutcome::Failed(_));
        let reason = self.signal.is_aborted().then(|| self.signal.reason());
        match setup_end(reported_failure, self.asked.load(Ordering::SeqCst), self.cancel.is_cancelled(), reason.as_deref()) {
            SetupEnd::AsReported => outcome,
            SetupEnd::Stalled => failed(reason.unwrap_or_default(), Value::Null),
            SetupEnd::Stopped => {
                // The run's token has fired: what closes the stopped turn is saved on a port whose waits outlive it.
                close_stopped_prompt(&self.port.closing(), &self.input_item, &self.input_body, self.signal.close_reason()).await;
                RunOutcome::Interrupted
            }
        }
    }
}

/// Closes a turn stopped before anything of it reached the conversation, for the stop's reason, on `port`: a user's stop
/// hands the prompt back (the rewind record at its row), and a stop that keeps it writes the interruption line after it.
pub(super) async fn close_stopped_prompt(port: &RunPort, input_item: &ItemId, input_body: &Value, reason: mixdog_agent::interrupt::AbortReason) {
    let Ok(input) = message_of(input_body) else { return };
    let (rewound, following) = stopped_prompt(&input, reason);
    if rewound {
        // A row the thread shows under another id is taken by the actor when the turn closes (`apply_reclaim`).
        if let Err(error) = port.prompt_rewound(input_item.clone()).await {
            tracing::warn!("[session] rewound prompt save failed: {error:?}");
        }
    }
    for message in &following {
        let item = ItemCommit { iid: new_item_id(), role: Some("user".to_owned()), model: true, visible: false, body: row_of(message), prompt: None };
        if let Err(error) = port.commit_item(item).await {
            tracing::warn!("[session] interrupted turn row save failed: {error:?}");
        }
    }
}

/// Where the skills a prompt loaded are stamped: the thread's row of that prompt.
pub(super) struct AppliedSkills {
    pub(super) parts: Arc<dyn RunParts>,
    pub(super) thread: ThreadId,
    /// The turn's input row, which the actor committed, and the message id it carries.
    pub(super) input: (Option<String>, ItemId),
}

/// What `beginTurn` (`tui/session/turn.mjs`) gave the turn, as its assistant rows and its completion take it.
pub(super) struct TurnStamp {
    /// `attemptId` and the route fields of the input row's `meta.transcript`
    /// (`persistedAssistantTranscriptMetadata`: the attempt and `transcriptRouteMetadataFields`).
    pub(super) carried: serde_json::Map<String, Value>,
    /// `rawTranscriptMeta.at`, else the ask's start.
    pub(super) started_at: i64,
    /// The turn's change-record key, which its completion names.
    pub(super) checkpoint_id: Option<String>,
    /// `pickDoneVerb(stats.turns)`.
    pub(super) verb: &'static str,
}

impl TurnStamp {
    pub(super) fn of(input_body: &Value, verb: &'static str, asked_at: i64) -> Option<Self> {
        let transcript = input_body.pointer("/meta/transcript")?.as_object()?;
        let text = |key: &str| transcript.get(key).and_then(Value::as_str).filter(|value| !value.is_empty());
        let carried = ["attemptId", "modelId", "model", "provider", "agent"]
            .into_iter()
            .filter_map(|key| text(key).map(|value| (key.to_owned(), json!(value))))
            .collect();
        Some(Self {
            carried,
            started_at: transcript.get("at").and_then(Value::as_i64).filter(|at| *at != 0).unwrap_or(asked_at),
            checkpoint_id: text("checkpointId").map(str::to_owned),
            verb,
        })
    }
}

/// A task that carries a turn's events to its session (the run's shown events, its commits): a replay's settled signal counts
/// it with the turn (mixdog-ai `replay_bytes::in_run`), so the turn is not settled while an event it sent is still on the way.
pub(super) fn turn_task<F: std::future::Future>(task: F) -> impl std::future::Future<Output = F::Output> {
    #[cfg(feature = "replay-bytes")]
    return mixdog_ai::transport::replay_bytes::in_run(task);
    #[cfg(not(feature = "replay-bytes"))]
    task
}

/// A [`turn_task`]'s wait for the turn's next event: a wait on the turn, parked for a replay's settled signal.
pub(super) fn turn_input<F: std::future::Future>(wait: F) -> impl std::future::Future<Output = F::Output> {
    #[cfg(feature = "replay-bytes")]
    return mixdog_ai::transport::replay_bytes::parked(wait);
    #[cfg(not(feature = "replay-bytes"))]
    wait
}

/// Whether a provider error is one of the runtime's own timeout or stall errors (`armTurnTimeoutOnProviderError`,
/// `turn-reap.mjs`): a code of `PROVIDER_TIMEOUT_CODES`, or Node's `streamStalled` flag. The flag is not a field
/// here; its producers are a stream watchdog's expiry (`timeout_phase`) and a stream cut after it showed text (a
/// truncated stream whose text was emitted).
pub(super) fn provider_timeout_or_stall(error: &mixdog_core_api::domain::provider::ProviderError) -> bool {
    use mixdog_core_api::domain::provider::TransportFault;
    matches!(error.code.as_deref(), Some("ESTREAMSTALL" | "EPROVIDERTIMEOUT" | "EGEMINITIMEOUT"))
        || error.timeout_phase.is_some()
        || (matches!(error.transport, Some(TransportFault::TruncatedStream)) && error.exposure.text_emitted)
}

/// What the progress watchdog of an unattended turn judges by.
pub(super) struct Watched<'a> {
    pub(super) parts: &'a Arc<dyn RunParts>,
    pub(super) thread: &'a ThreadId,
    /// The header the turn runs on: its agent's deadlines.
    pub(super) header: &'a mixdog_store::schema::record::Header,
    pub(super) hidden_agent: bool,
    /// The routed model's first-response budget; none for a turn no provider of Mixdog's answers.
    pub(super) budget: Option<mixdog_core_api::domain::provider::FirstResponseBudget>,
    pub(super) signal: &'a mixdog_agent::cancel::Cancel,
    pub(super) clock: &'a Arc<dyn Clock>,
    pub(super) failures: Option<Arc<dyn mixdog_agent::env::ToolFailureLog>>,
    /// When the ask started: the shells started from then on are the turn's.
    pub(super) asked_at: i64,
}

/// Arms the progress watchdog of an unattended turn, whoever answers it, over `snapshot`, the turn's progress as whoever does
/// its work marks it: a stall stops the turn with its shells reaped and the stop recorded.
pub(super) async fn arm_watchdog(watched: Watched<'_>, snapshot: impl Fn(i64) -> Option<Snapshot> + Send + 'static) -> Option<Watchdog> {
    let Watched { parts, thread, header, hidden_agent, budget, signal, clock, failures, asked_at } = watched;
    let agent = header.get("agent").and_then(Value::as_str).filter(|name| !name.is_empty());
    // `agentWatchdogOverrides`: the agent definition's first-response deadline and the routed
    // model's first-response budget.
    let overrides = Overrides {
        first_transport_timeout_ms: match agent {
            Some(name) => parts.first_response_timeout_ms(name).await,
            None => None,
        },
        provider_first_byte_timeout_ms: budget.map(|b| b.transport_ms),
        provider_first_output_timeout_ms: budget.map(|b| b.semantic_ms),
        ..Overrides::default()
    };
    let kind = AgentKind { name: agent, hidden: hidden_agent, stall_cap_idle_seconds: parts.stall_cap_idle_seconds(agent) };
    let policy = resolve_policy(kind, overrides, &|name: &str| std::env::var(name).ok());
    let (reaper, reaped_thread) = (parts.clone(), thread.clone());
    // The worker-turn registry's stop (`abortOnTimeout`, `agent-watchdog-registry.mjs:30-33`): the reap is armed, then the stop is
    // recorded with what the sweep judged, then the abort.
    let (stall_agent, site) = (agent.map(str::to_owned), StallSite::Registry { registration_id: registration_id() });
    let anchor_ts = clock.now_ms();
    Watchdog::arm(true, policy, signal.clone(), clock.clone(), snapshot, move |snapshot: &Snapshot, message: &str, now: i64| {
        reaper.reap_turn_shells(&reaped_thread, asked_at);
        if let Some(log) = failures {
            log.stall_abort(stall_abort_ctx(reaped_thread.as_str(), stall_agent.as_deref(), &site, &policy, anchor_ts, snapshot, message, now));
        }
    })
}

pub(super) async fn drive_turn(
    parts: Arc<dyn RunParts>,
    liveness: Arc<mixdog_services::task_reports::runtime_state::RuntimeLiveness>,
    search_usage: Arc<mixdog_tools::web::NativeSearchUsageSinks>,
    run: RunStart,
    asked: Arc<std::sync::atomic::AtomicBool>,
) -> RunOutcome {
    // A turn that begins on an outside agent's route and ends before it is that agent's (its start failed or was
    // stopped) leaves what the agent queued for it unanswered: the agent is told the turn was not run.
    // The route is the agent's where the turn starts on it, and where the turn's own start (a pick held for it, a
    // setting that moved) brings the session onto it.
    let agents = parts.outside_agents();
    let thread = run.thread.clone();
    let handover = Arc::new(AgentReach {
        begun: std::sync::atomic::AtomicBool::new(agents.as_ref().is_some_and(|agents| agents.serves(&run.header))),
        reached: std::sync::atomic::AtomicBool::new(false),
    });
    let outcome = drive_boxed(parts, liveness, search_usage, run, asked, handover.clone()).await;
    if let Some(agents) = agents
        && handover.begun.load(Ordering::SeqCst)
        && !handover.reached.load(Ordering::SeqCst)
    {
        let why = match &outcome {
            RunOutcome::Failed(error) => error.message.clone(),
            _ => "the turn was stopped before it started".to_owned(),
        };
        agents.unrun(&thread, &why).await;
    }
    outcome
}

const LEAVE_FAILED: &str = "the agent's session could not be removed from the session";

fn apply_header_change(header: &mut mixdog_store::schema::record::Header, change: mixdog_store::schema::record::HeaderChange) {
    for key in change.unset {
        header.shift_remove(&key);
    }
    header.extend(change.set);
}

/// A turn of the loop begins on `header`: the agent is told, and the session leaves it once its header no longer names
/// the agent's own session (one that stayed would be resumed later without the turns the loop ran meanwhile). A change
/// the store could not write is held by the session and written ahead of every record this turn stores; `Err(())` only
/// for a turn that is no longer the session's.
pub(super) async fn leave_agent(
    agents: &dyn OutsideAgents,
    thread: &ThreadId,
    header: &mixdog_store::schema::record::Header,
    port: &RunPort,
    handover: &AgentReach,
) -> Result<Option<mixdog_store::schema::record::HeaderChange>, ()> {
    let change = agents.loop_turn(thread, header);
    if let Some(change) = &change
        && port.save_header(change.clone()).await.is_err()
    {
        return Err(());
    }
    handover.reached.store(true, Ordering::SeqCst);
    Ok(change)
}

/// How far a turn got towards an outside agent.
pub(super) struct AgentReach {
    /// The turn was on an agent's route at some point of its start.
    pub(super) begun: std::sync::atomic::AtomicBool,
    /// The turn was handed to the agent, or the agent was told a turn of the loop began.
    pub(super) reached: std::sync::atomic::AtomicBool,
}

/// What a run of the loop left of its turn, for the agent a route hop hands the turn to.
struct LeftTurn {
    /// The rows the model context holds ahead of the turn's input.
    ahead: Vec<(ItemId, Value)>,
    /// The turn's input as it was sent.
    input: Value,
    /// The whole model context, the input in its place, when the run added to it; empty when it added nothing.
    taken_over: Vec<(ItemId, Value)>,
    /// Hidden rows already committed after the input before the loop ran (e.g. preloaded skill rows from an earlier ACP hop).
    committed_after_input: Vec<(ItemId, Value)>,
    /// The loop already produced work in this turn (committed at least one row after the turn's input).
    produced: bool,
}

/// The model context as the run left it, read as [`close_cancelled`] reads it: the context the run started from or its last
/// rewrite left ([`Base`]) and the turn's messages after it, each as the body it is stored as.
fn left_turn(sink: &PortSink, rows: &StoredRows, input_item: &ItemId, preloaded_after_input: &[(ItemId, Value)]) -> LeftTurn {
    use mixdog_agent::compact::execution_tail::MessageRows as _;
    let stored = |message: &AgentMessage| match rows.row(message) {
        Value::Null => row_of(message),
        body => body,
    };
    let base = lock(&sink.base);
    let turn = lock(&sink.turn);
    let mut context: Vec<(ItemId, Value)> = base.rows.iter().map(|(iid, row)| (iid.clone(), Base::body(row))).collect();
    let input = stored(&turn[0]);
    let input_msg_id = turn[0].message_id.as_deref();
    // The input is among the rows the run started from, and a rewrite during the run (a replay strip on an earlier hop,
    // or a compaction) holds it among the rows it left.
    let at = context.iter().rposition(|(iid, row)| {
        iid == input_item
            || input_msg_id.is_some_and(|id| message_of(row).ok().and_then(|m| m.message_id).as_deref() == Some(id))
            || (input_msg_id.is_none() && row == &input)
    });
    // Rows an earlier route of the turn produced (its calls, their results, its words) are the turn's work as much as the
    // run's own: the next agent takes them over as work, not as words of the input.
    let carried_work = preloaded_after_input.iter().any(|(_, row)| matches!(row.get("role").and_then(Value::as_str), Some("assistant" | "tool")));
    let produced = turn.len() > 1 || carried_work;
    for message in turn.iter().skip(base.held) {
        context.push((sink.iid_of(message), stored(message)));
    }
    let len = context.len();
    let input = at.map_or(input, |at| context[at].1.clone());
    match at {
        Some(at) if !produced && at + 1 == len => {
            context.truncate(at);
            LeftTurn { ahead: context, input, taken_over: Vec::new(), committed_after_input: Vec::new(), produced: false }
        }
        Some(at)
            if !produced
                && !preloaded_after_input.is_empty()
                && context[at + 1..].len() == preloaded_after_input.len()
                && context[at + 1..].iter().zip(preloaded_after_input.iter()).all(|((iid, row), (piid, prow))| iid == piid || row == prow) =>
        {
            let carried = context[at + 1..].to_vec();
            context.truncate(at);
            LeftTurn { ahead: context, input, taken_over: Vec::new(), committed_after_input: carried, produced: false }
        }
        Some(at) => {
            LeftTurn { ahead: context[..at].to_vec(), input, taken_over: context, committed_after_input: Vec::new(), produced: produced || at + 1 < len }
        }
        None => LeftTurn { ahead: context.clone(), input, taken_over: context, committed_after_input: Vec::new(), produced },
    }
}

/// How a turn a full disk stopped ends, an outside agent's as the loop's own.
pub(super) fn disk_full_stopped(mut data: Value) -> RunOutcome {
    let notice = mixdog_agent::env::NoticePayload::new(mixdog_agent::env::DISK_FULL_STOPPED);
    mixdog_core_session::session::failure_record::attach_failure_notice(&mut data, &notice);
    failed(mixdog_agent::env::CommitError::DiskFull.to_string(), data)
}

/// What a run that failed on its own reports: its error, with the report it carried and the fallbacks it skipped.
fn run_failed(failure: mixdog_agent::run::RunFailure) -> RunOutcome {
    let data = if failure.carried_report.is_empty() { Value::Null } else { json!({ "carriedReport": failure.carried_report }) };
    let data = mixdog_core_session::session::failure_record::with_skipped_fallbacks(data, failure.skipped_fallbacks);
    // A provider's refusal keeps what `turnFailureRecord` reads off it: kind, status, code, retry advice and
    // reset (`provider_turn_error`), named for the provider the run ended on; any other failure is its message.
    if let AgentError::Provider(error) = &failure.error {
        return RunOutcome::Failed(provider_turn_error(error, &failure.provider, data));
    }
    // The guard's refusal reads as `Session state changed unexpectedly.` (`err-text.mjs:274`, by its code).
    if matches!(failure.error, AgentError::PrefixMutation(_)) {
        return failed("Session state changed unexpectedly.".to_owned(), data);
    }
    if matches!(failure.error, AgentError::CompactFailed(_)) {
        let mut fields = match data {
            Value::Object(fields) => fields,
            _ => serde_json::Map::new(),
        };
        fields.insert("failureReason".into(), Value::String(mixdog_agent::agent_tool::flow::worker_turns::COMPACT_FAILED_FAILURE.into()));
        return failed(failure.error.to_string(), Value::Object(fields));
    }
    if matches!(failure.error, AgentError::Commit(mixdog_agent::env::CommitError::DiskFull)) {
        return disk_full_stopped(data);
    }
    failed(failure.error.to_string(), data)
}

/// The messages a run starts from, registered with `sink`.
fn starting_messages(
    sink: &PortSink,
    header: &mixdog_store::schema::record::Header,
    stored: impl Iterator<Item = (ItemId, Value)>,
    (input_item, input, input_body): (&ItemId, AgentMessage, Value),
    committed_after_input: Vec<(ItemId, Value)>,
) -> Result<Vec<AgentMessage>, Box<RunOutcome>> {
    // A stored row the codec cannot read fails the turn: dropping it would change the context. The row becomes the
    // message's own `stored` and the turn's registered body at once (one copy, shared).
    let unreadable = |(error, body): (String, Value)| Box::new(failed(format!("the model context holds a row this build cannot read: {error}"), body));
    // The system messages are the header's prompt fields, in Node's order and tiers (WP-PROMPT).
    let mut messages = system_messages(header);
    // The context the run starts from with the item each message is, for the rewrite a cancelled turn ends with: the stored
    // rows, the input and the rows the turn committed after it on an earlier route (its work included), each message as
    // its stored row (shared with the message), read back into the message only if the turn is cancelled, so the turn
    // holds no second copy of the conversation. The sink keeps it, and a rewrite of the context replaces it.
    let mut history: Vec<(ItemId, HistoryRow)> = Vec::new();
    let mut leading = true;
    for (iid, body) in stored {
        let message = mixdog_agent::message_row::message_of_owned(body).map_err(unreadable)?;
        if leading && is_stale_system_row(&message) {
            continue;
        }
        leading = false;
        let row = sink.hold(&iid, &message);
        history.push((iid, row));
        messages.push(message);
    }
    if let Some(id) = &input.message_id {
        lock(&sink.iids).insert(id.clone(), input_item.clone());
    }
    history.push((input_item.clone(), HistoryRow::of_row(&input_body, &input)));
    sink.rows.record(&input, input_body);
    sink.seed(&input);
    messages.push(input);
    for (iid, body) in committed_after_input {
        let message = mixdog_agent::message_row::message_of_owned(body).map_err(unreadable)?;
        let row = sink.hold(&iid, &message);
        history.push((iid, row));
        messages.push(message);
    }
    sink.restart(history);
    Ok(messages)
}

#[inline(never)]
fn drive_boxed(
    parts: Arc<dyn RunParts>,
    liveness: Arc<mixdog_services::task_reports::runtime_state::RuntimeLiveness>,
    search_usage: Arc<mixdog_tools::web::NativeSearchUsageSinks>,
    run: RunStart,
    asked: Arc<std::sync::atomic::AtomicBool>,
    handover: Arc<AgentReach>,
) -> Pin<Box<dyn Future<Output = RunOutcome> + Send>> {
    Box::pin(drive(parts, liveness, search_usage, run, asked, handover))
}

#[inline(never)]
fn drive_outside_boxed(outside: Outside) -> Pin<Box<dyn Future<Output = super::outside::OutsideOutcome> + Send>> {
    Box::pin(drive_outside(outside))
}

#[inline(never)]
fn run_agent_boxed(run: Run) -> Pin<Box<dyn Future<Output = Result<mixdog_agent::run::RunOutput, mixdog_agent::run::RunFailure>> + Send>> {
    Box::pin(run.run())
}

struct DriveContext {
    turn_context: String,
    turn_transcript: Option<mixdog_core_session::session::transcript_writer::TurnTranscript>,
    injected: bool,
    request: String,
    generation: u64,
    tool_progress: Arc<dyn mixdog_core_api::domain::tool::ProgressSink>,
    notify: Option<mixdog_core_api::domain::tool::ToolNotify>,
    on_tool_result: Option<Arc<ToolResultCallback>>,
    skill_selection: Option<String>,
    slot: Option<Arc<dyn mixdog_agent::env::Yielder>>,
    outside: Option<Arc<dyn OutsideAgents>>,
    // Dropped ahead of the run's port and progress: the thread stops reading as live before they go.
    _live: super::super::turn_liveness::TurnLiveness,
    parts: Arc<dyn RunParts>,
    liveness: Arc<mixdog_services::task_reports::runtime_state::RuntimeLiveness>,
    search_usage: Arc<mixdog_tools::web::NativeSearchUsageSinks>,
    prefix_guard: Arc<mixdog_core_session::session::PrefixGuardSlot>,
    thread: ThreadId,
    turn: TurnId,
    port: RunPort,
    context: mixdog_core_session::session::run::ModelContext,
    surface: watch::Receiver<Arc<SessionSurface>>,
    progress: watch::Sender<mixdog_core_run::run_host::progress::RunProgress>,
    turn_messages: watch::Sender<Arc<Vec<mixdog_core_session::session::transcript::LiveRow>>>,
    cancel: tokio_util::sync::CancellationToken,
    signal: mixdog_agent::cancel::Cancel,
    review: mixdog_core_session::session::turn_snapshot::TurnSnapshot,
    unattended: bool,
    verb: &'static str,
    input_item: ItemId,
    asked: Arc<std::sync::atomic::AtomicBool>,
    handover: Arc<AgentReach>,
    compaction_guard: mixdog_agent::limits::CompactionGuard,
}

struct LoopState {
    header: mixdog_store::schema::record::Header,
    input_body: Value,
    stored_ids: Vec<ItemId>,
    prior: Vec<Value>,
    goal_reminder: Option<mixdog_core_session::session::goal_reminder::GoalReminder>,
    carried_notice: mixdog_core_session::session::prompt_notice::CarriedNotice,
    hints: ToolHints,
    rebound: bool,
    rebind_owed: bool,
    preflight_loop: Option<super::PreflightLoop>,
    agent_refusal: Option<String>,
    already_carried: bool,
    committed_after_input: Vec<(ItemId, Value)>,
    carried_guards: Option<Arc<dyn TurnGuards>>,
    switch_notice: Option<(String, Option<mixdog_agent::env::NoticePayload>)>,
    /// The Stop-hook continuations the turn already made on an earlier route.
    stop_continuations: u32,
}

enum NextPhase {
    Outside(Box<Outside>),
    Loop(Box<LoopState>),
}

/// Where the turn's first phase runs, as its preflight decided.
enum Start {
    Outside(Arc<dyn OutsideAgents>, mixdog_store::schema::record::Header),
    Loop { header: mixdog_store::schema::record::Header, preflight: Option<super::PreflightLoop>, agent_refusal: Option<String> },
}

enum PhaseOutcome {
    Done(RunOutcome),
    Next(NextPhase),
}

type PreparedDrive = Pin<Box<dyn Future<Output = Result<(DriveContext, NextPhase), RunOutcome>> + Send>>;

/// What a phase of the turn hands an outside agent's run, beside the turn's own [`DriveContext`].
struct OutsideStart {
    header: mixdog_store::schema::record::Header,
    hints: ToolHints,
    input_body: Value,
    stored_ids: Vec<ItemId>,
    prior: Vec<Value>,
    goal_reminder: Option<mixdog_core_session::session::goal_reminder::GoalReminder>,
    notice: mixdog_core_session::session::prompt_notice::CarriedNotice,
    rebound: bool,
    rebind_owed: bool,
    taken_over: Option<Vec<(ItemId, Value)>>,
    loop_produced: bool,
    guards: Option<Arc<dyn TurnGuards>>,
    committed_after_input: Vec<(ItemId, Value)>,
    already_carried: bool,
    stop_continuations: u32,
}

impl DriveContext {
    fn outside(&self, agents: Arc<dyn OutsideAgents>, start: OutsideStart) -> Box<Outside> {
        let OutsideStart {
            header,
            hints,
            input_body,
            stored_ids,
            prior,
            goal_reminder,
            notice,
            rebound,
            rebind_owed,
            taken_over,
            loop_produced,
            guards,
            committed_after_input,
            already_carried,
            stop_continuations,
        } = start;
        Box::new(Outside {
            parts: self.parts.clone(),
            agents,
            thread: self.thread.clone(),
            turn: self.turn.clone(),
            header,
            port: self.port.clone(),
            context: self.context.clone(),
            surface: self.surface.clone(),
            progress: self.progress.clone(),
            tool_progress: self.tool_progress.clone(),
            hints,
            cancel: self.cancel.clone(),
            signal: self.signal.clone(),
            review: self.review.clone(),
            input_body,
            input_item: self.input_item.clone(),
            stored_ids,
            prior,
            injected: self.injected,
            goal_reminder,
            notice,
            transcript: self.turn_transcript.clone(),
            turn_context: self.turn_context.clone(),
            unattended: self.unattended,
            generation: self.generation,
            request: self.request.clone(),
            asked: self.asked.clone(),
            handover: self.handover.clone(),
            rebound,
            rebind_owed,
            slot: self.slot.clone(),
            notify: self.notify.clone(),
            on_tool_result: self.on_tool_result.clone(),
            taken_over,
            loop_produced,
            guards,
            skill_selection: self.skill_selection.clone(),
            committed_after_input,
            already_carried,
            compaction_guard: self.compaction_guard.clone(),
            stop_continuations,
        })
    }

    fn fresh_hints(&self) -> ToolHints {
        ToolHints::start(self.progress.subscribe(), self.port.clone())
    }
}

#[inline(never)]
fn prepare_drive_boxed(
    parts: Arc<dyn RunParts>,
    liveness: Arc<mixdog_services::task_reports::runtime_state::RuntimeLiveness>,
    search_usage: Arc<mixdog_tools::web::NativeSearchUsageSinks>,
    run: RunStart,
    asked: Arc<std::sync::atomic::AtomicBool>,
    handover: Arc<AgentReach>,
) -> PreparedDrive {
    Box::pin(prepare_drive(parts, liveness, search_usage, run, asked, handover))
}

#[inline(never)]
fn handle_outside_outcome_boxed<'a>(ctx: &'a DriveContext, outcome: super::outside::OutsideOutcome) -> Pin<Box<dyn Future<Output = PhaseOutcome> + Send + 'a>> {
    Box::pin(handle_outside_outcome(ctx, outcome))
}

#[inline(never)]
fn drive_loop_boxed<'a>(ctx: &'a DriveContext, state: LoopState) -> Pin<Box<dyn Future<Output = PhaseOutcome> + Send + 'a>> {
    Box::pin(drive_loop(ctx, state))
}

async fn drive(
    parts: Arc<dyn RunParts>,
    liveness: Arc<mixdog_services::task_reports::runtime_state::RuntimeLiveness>,
    search_usage: Arc<mixdog_tools::web::NativeSearchUsageSinks>,
    run: RunStart,
    asked: Arc<std::sync::atomic::AtomicBool>,
    handover: Arc<AgentReach>,
) -> RunOutcome {
    let (ctx, mut phase) = match prepare_drive_boxed(parts, liveness, search_usage, run, asked, handover).await {
        Ok(prepared) => prepared,
        Err(outcome) => return outcome,
    };
    loop {
        phase = match phase {
            NextPhase::Outside(outside_run) => {
                let outcome = drive_outside_boxed(*outside_run).await;
                match handle_outside_outcome_boxed(&ctx, outcome).await {
                    PhaseOutcome::Done(done) => return done,
                    PhaseOutcome::Next(next) => next,
                }
            }
            NextPhase::Loop(state) => match drive_loop_boxed(&ctx, *state).await {
                PhaseOutcome::Done(done) => return done,
                PhaseOutcome::Next(next) => next,
            },
        };
    }
}

#[allow(clippy::result_large_err, reason = "the run's outcome, moved out once")]
async fn prepare_drive(
    parts: Arc<dyn RunParts>,
    liveness: Arc<mixdog_services::task_reports::runtime_state::RuntimeLiveness>,
    search_usage: Arc<mixdog_tools::web::NativeSearchUsageSinks>,
    run: RunStart,
    asked: Arc<std::sync::atomic::AtomicBool>,
    handover: Arc<AgentReach>,
) -> Result<(DriveContext, NextPhase), RunOutcome> {
    let RunStart {
        prefix_guard,
        cache_tail,
        thread,
        turn,
        input_body,
        header,
        port,
        context,
        surface,
        progress,
        turn_messages,
        cancel,
        signal,
        review,
        agent_turn,
        unattended,
        verb,
        skill_selection: routine_selection,
        input: submitted,
        input_item,
        goal_reminder,
        notice: carried_notice,
        transcripts,
        lifecycle,
    } = run;
    // whileTurnDispatched and the runtime entry (`runtime-state.mjs`): the run is live from here to the end of the drive.
    let _live = super::super::turn_liveness::TurnLiveness::begin(&liveness, &thread, &header, progress.subscribe(), cancel.clone());
    // The turn's own context (`options.context`: an agent spawn's or send's `context` argument).
    // A queued follow-up carries it in its submission options (`drain.mjs` `turnOptionsForBatch`).
    let own_context = agent_turn
        .as_ref()
        .and_then(|turn| turn.context.as_ref())
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| submitted.options.as_ref().and_then(|options| options.context.clone()));
    let (slot, skill_selection, on_tool_result, notify) = match agent_turn {
        Some(turn) => {
            let hook = turn.hooks.notify;
            let notify = mixdog_core_api::domain::tool::ToolNotify(Arc::new(move |text, meta| hook(text, meta)));
            (turn.slot, turn.skill_selection, Some(turn.hooks.on_tool_result), Some(notify))
        }
        None => (None, routine_selection, None, None),
    };
    parts.reset_turn_shells(&thread);
    let hints = ToolHints::start(progress.subscribe(), port.clone());
    let tool_progress = RunToolProgress::new(progress.clone());
    // The generation of the history the rows are, read as one load with them: a rewrite commits its rows and moves the
    // generation in one step of the session, and none can start while this turn runs.
    let generation = cache_tail.generation(thread.as_str(), header.get("cacheTailBook"));
    let mut stored = match context.read().await {
        Ok(stored) => stored,
        Err(error) => return Err(failed(format!("model context unreadable: {error:?}"), Value::Null)),
    };
    let request = prompt_text(&input_body);
    // A failed-turn retry starts without the stale copy of its prompt (`prepareAskTurn`). The
    // context is restarted durably (the chained provider state re-baselines with it), at the rows
    // that remain and this run's input, so the next turn reads the prompt once.
    let stale = match failed_turn_rewind::rewound(&mut stored, submitted.options.as_ref(), &request) {
        Ok(stale) => stale,
        Err(text) => return Err(failed(text, Value::Null)),
    };
    if !stale.is_empty() {
        let mut restart = stored.clone();
        restart.push((input_item.clone(), input_body.clone()));
        if port.context_rewound(restart).await.is_err() {
            return Err(failed("the failed prompt could not be removed from the model context", Value::Null));
        }
    }
    // The rows' bodies are read where they are, not copied: the context since the last compaction can be tens of MB, and a
    // copy held for the whole run was one of the turn's several (Codex keeps one shared history). The ids are rejoined only
    // for the rare rewrites below.
    let (mut stored_ids, mut prior): (Vec<ItemId>, Vec<Value>) = stored.into_iter().unzip();
    let injected = is_injected(&input_body);
    // Node's `await reconcileTurnSettings()` of the turn preparation: a gate that moved since the last turn
    // reaches this one through the header, before the request is assembled.
    let header = match parts.reconcile_turn(&thread, header, mixdog_core_session::session::thread_settings::has_conversation_messages(&prior)).await {
        Ok(header) => header,
        Err(error) => return Err(RunOutcome::Failed(error)),
    };
    if parts.outside_agents().is_some_and(|agents| agents.serves(&header)) {
        handover.begun.store(true, Ordering::SeqCst);
    }
    // A prefix that moved under the stored conversation (a rebuilt prompt) leaves the thinking it stored bound to the old
    // one (`markToolSurfaceMigrated` with the transcript). The fold records that owed in the header, in the write that moves
    // the prefix; the rows are rebound and written with this turn's input below, and only then is the debt cleared, so a turn
    // that fails first (or a restart) leaves it to the next turn.
    let rebind_owed = header.get("thinkingRebindPending") == Some(&Value::Bool(true));
    let mut rebound = false;
    if rebind_owed {
        let (rows, changed, closing) = super::super::thinking_binding::rebind_to_changed_prefix_at(&prior);
        if changed {
            if let Some(at) = closing {
                stored_ids.insert(at, ItemId::from(uuid::Uuid::now_v7().to_string()));
            }
            prior = rows;
            rebound = true;
        }
    }
    // `refreshSessionBp3Environment` (`ask-turn-execute.mjs`): the first turn of a session whose prompt has not
    // taken its `# Session` block yet adds it, and the session records that it did.
    let mut header = header;
    if header.get("sessionStartMetaInjected") != Some(&Value::Bool(true)) && !mixdog_core_session::session::route_session::has_user_conversation(&prior) {
        let patch = super::super::prompt_session::refresh_environment(&header, &mixdog_core_prompt::prompt::blocks::SystemBlocks::from_header(&header));
        apply_header_change(&mut header, patch.change.clone());
        if port.save_header(patch.change).await.is_err() {
            return Err(failed("the session's prompt could not be saved", Value::Null));
        }
    }
    // `ensureSessionTranscriptWriter(); transcript.appendUser(prompt)` (`turn-prepare.mjs:162-163`): the prompt as submitted,
    // before the turn's reminders ride it.
    // The session's record names the folder its transcript is written in before the writer opens, so a delete finds the file.
    if let Some(recorded) = transcripts.as_ref().and_then(|files| files.cwds_to_record(&header)) {
        let key = mixdog_core_session::session::transcript_writer::TRANSCRIPT_CWDS;
        let mut set = serde_json::Map::new();
        set.insert(key.to_owned(), Value::from(recorded.clone()));
        if port.save_header(mixdog_store::schema::record::HeaderChange { set, unset: Vec::new(), patch: Default::default() }).await.is_err() {
            return Err(failed("the session's transcript folder could not be saved", Value::Null));
        }
        header.insert(key.to_owned(), Value::from(recorded));
    }
    let turn_transcript = transcripts.as_ref().and_then(|files| files.turn(thread.as_str(), &header, &prior));
    if let Some(transcript) = &turn_transcript {
        transcript.prompt(&input_body);
    }
    // `dispatchPromptSubmit` (`turn-prepare.mjs:185-208`), after the prompt row and before the model is asked: a handler's
    // block refuses the turn (`prompt blocked by hook: <reason>`), a hook failure decides nothing, and the context the
    // handlers add joins the turn's own as the context this turn carries. The wait ends with the turn (`turn.awaitTurn`):
    // a turn stopped meanwhile ends as stopped: in the loop, or by `BeforeLoop` when a later setup wait ends with the fired token.
    let submitted_prompt = input_body.get("content").cloned().unwrap_or(Value::Null);
    let verdict = tokio::select! {
        verdict = lifecycle.prompt_submit(&thread, &header, &submitted_prompt) => verdict,
        () = cancel.cancelled() => Default::default(),
    };
    if verdict.blocked {
        // The refusal throws before `askSession` (`turn-run.mjs` `runTurn`): `session.messages` never takes the prompt and
        // keeps a retry's stale copy, so the model context restarts at the rows it held before this turn.
        let mut stored = rejoined(&stored_ids, &prior);
        stored.extend(stale);
        if let Err(error) = port.context_restored(stored).await {
            tracing::warn!("[session] the refused prompt could not be removed from the model context: {error:?}");
        }
        return Err(failed(
            format!("{} {}", mixdog_core_session::session::search_backfill::REFUSED_PROMPT, verdict.reason.as_deref().unwrap_or_default()),
            Value::Null,
        ));
    }
    let turn_context = super::super::lifecycle_hooks::turn_context(own_context.as_deref(), &verdict.context);
    let compaction_guard = mixdog_agent::limits::CompactionGuard::default();
    let outside = parts.outside_agents();
    let start = match parts.preflight_turn(&thread, &turn, &header, &cancel).await {
        Ok(super::PreflightTurn::Cancelled { switch_events }) => {
            stage_switches(&port, switch_events).await;
            return Err(RunOutcome::Interrupted);
        }
        Ok(super::PreflightTurn::Outside { header: next_header, notice, switch_events, leave_old_agent }) => {
            stage_switches(&port, switch_events).await;
            let Some(agents) = outside.clone() else {
                return Err(failed("the selected route requires an outside agent host", Value::Null));
            };
            let mut next_header = next_header;
            if leave_old_agent {
                let closing = port.closing();
                match leave_agent(agents.as_ref(), &thread, &header, &closing, &handover).await {
                    Ok(Some(change)) => apply_header_change(&mut next_header, change),
                    Ok(None) => {}
                    Err(()) => return Err(failed(LEAVE_FAILED, Value::Null)),
                }
                if cancel.is_cancelled() || signal.is_aborted() {
                    return Err(hop_stopped(&signal, &closing, &input_item, &input_body).await);
                }
            }
            post_switch_notice(&port, notice).await;
            Start::Outside(agents, next_header)
        }
        Ok(super::PreflightTurn::Loop(landed)) => Start::Loop { header, preflight: Some(*landed), agent_refusal: None },
        Ok(super::PreflightTurn::Continue) => {
            let agents = outside.clone().filter(|agents| agents.serves(&header));
            let agent_refusal = agents.as_ref().and_then(|agents| agents.refusal(&header));
            match agents {
                Some(agents) if agent_refusal.is_none() => Start::Outside(agents, header),
                _ => Start::Loop { header, preflight: None, agent_refusal },
            }
        }
        Err(error) => return Err(RunOutcome::Failed(error)),
    };
    let ctx = DriveContext {
        parts,
        liveness,
        search_usage,
        prefix_guard,
        thread,
        turn,
        port,
        context,
        surface,
        progress,
        tool_progress,
        turn_messages,
        cancel,
        signal,
        review,
        unattended,
        verb,
        input_item,
        asked,
        handover,
        compaction_guard,
        outside,
        slot,
        skill_selection,
        on_tool_result,
        notify,
        generation,
        request,
        injected,
        turn_transcript,
        turn_context,
        _live,
    };
    let phase = match start {
        Start::Outside(agents, header) => {
            publish_agent_route(&ctx.liveness, &ctx.thread, &header);
            NextPhase::Outside(ctx.outside(
                agents,
                OutsideStart {
                    header,
                    hints,
                    input_body,
                    stored_ids,
                    prior,
                    goal_reminder,
                    notice: carried_notice,
                    rebound,
                    rebind_owed,
                    taken_over: None,
                    loop_produced: false,
                    guards: None,
                    committed_after_input: Vec::new(),
                    already_carried: false,
                    stop_continuations: 0,
                },
            ))
        }
        Start::Loop { header, preflight, agent_refusal } => NextPhase::Loop(Box::new(LoopState {
            header,
            input_body,
            stored_ids,
            prior,
            goal_reminder,
            carried_notice,
            hints,
            rebound,
            rebind_owed,
            preflight_loop: preflight,
            agent_refusal,
            already_carried: false,
            committed_after_input: Vec::new(),
            carried_guards: None,
            switch_notice: None,
            stop_continuations: 0,
        })),
    };
    Ok((ctx, phase))
}

async fn handle_outside_outcome(ctx: &DriveContext, outcome: super::outside::OutsideOutcome) -> PhaseOutcome {
    match outcome {
        super::outside::OutsideOutcome::Done(outcome) => PhaseOutcome::Done(outcome),
        super::outside::OutsideOutcome::SwitchOutside { header: mut next_header, notice, switch_bus, state } => {
            let closing = ctx.port.closing();
            let Some(agents) = ctx.outside.clone() else {
                flush_buffered_switches(switch_bus.as_ref(), &closing).await;
                return PhaseOutcome::Done(failed("the selected route requires an outside agent host", Value::Null));
            };
            let left = leave_agent(agents.as_ref(), &ctx.thread, &state.old_header, &closing, &ctx.handover).await;
            flush_buffered_switches(switch_bus.as_ref(), &closing).await;
            match left {
                Ok(Some(change)) => apply_header_change(&mut next_header, change),
                Ok(None) => {}
                Err(()) => return PhaseOutcome::Done(failed(LEAVE_FAILED, Value::Null)),
            }
            if ctx.cancel.is_cancelled() || ctx.signal.is_aborted() {
                return PhaseOutcome::Done(hop_stopped(&ctx.signal, &closing, &ctx.input_item, &state.input_body).await);
            }
            post_switch_notice(&ctx.port, notice).await;
            publish_agent_route(&ctx.liveness, &ctx.thread, &next_header);
            PhaseOutcome::Next(NextPhase::Outside(ctx.outside(
                agents,
                OutsideStart {
                    header: next_header,
                    hints: ctx.fresh_hints(),
                    input_body: state.input_body,
                    stored_ids: state.stored_ids,
                    prior: state.prior,
                    goal_reminder: state.goal_reminder,
                    notice: state.notice,
                    rebound: false,
                    rebind_owed: false,
                    loop_produced: state.taken_over.is_some(),
                    taken_over: state.taken_over,
                    guards: Some(state.guards),
                    committed_after_input: state.committed_after_input,
                    already_carried: true,
                    stop_continuations: state.stop_continuations,
                },
            )))
        }
        super::outside::OutsideOutcome::SwitchLoop { preflight, notice, state } => {
            if ctx.cancel.is_cancelled() || ctx.signal.is_aborted() {
                let closing = ctx.port.closing();
                if let Some(agents) = &ctx.outside
                    && preflight.leave_old_agent
                {
                    let _ = leave_agent(agents.as_ref(), &ctx.thread, &state.old_header, &closing, &ctx.handover).await;
                }
                flush_buffered_switches(Some(&preflight.switch_bus), &closing).await;
                return PhaseOutcome::Done(hop_stopped(&ctx.signal, &closing, &ctx.input_item, &state.input_body).await);
            }
            PhaseOutcome::Next(NextPhase::Loop(Box::new(LoopState {
                header: state.old_header,
                input_body: state.input_body,
                stored_ids: state.stored_ids,
                prior: state.prior,
                goal_reminder: state.goal_reminder,
                carried_notice: state.notice,
                hints: ctx.fresh_hints(),
                rebound: false,
                rebind_owed: false,
                preflight_loop: Some(*preflight),
                agent_refusal: None,
                already_carried: true,
                committed_after_input: state.committed_after_input,
                carried_guards: Some(state.guards),
                switch_notice: notice,
                stop_continuations: state.stop_continuations,
            })))
        }
    }
}

/// The route the loop phase is assembled on, as the turn's start or the hop that led here left it.
struct LoopRoute {
    header: mixdog_store::schema::record::Header,
    preflight: Option<super::PreflightLoop>,
    agent_refusal: Option<String>,
    guards: Option<Arc<dyn TurnGuards>>,
    switch_notice: Option<(String, Option<mixdog_agent::env::NoticePayload>)>,
}

/// Assembles the loop's run on its route. A route that hops off an agent leaves it once the hop is made: with no fallback
/// the turn fails, and the session keeps the agent's own session for the turn the agent can run.
#[allow(clippy::result_large_err, reason = "the run's outcome, moved out once")]
async fn assemble_on_route(
    ctx: &DriveContext,
    route: LoopRoute,
    prior: &[Value],
    switch_bus: Option<&Arc<RouteSwitchBus>>,
    input_body: &Value,
) -> Result<Assembled, PhaseOutcome> {
    let LoopRoute { mut header, preflight, agent_refusal, guards, switch_notice } = route;
    let port = &ctx.port;
    let leave_after_assemble = preflight.as_ref().map_or_else(|| agent_refusal.is_some(), |p| p.leave_old_agent);
    if let Some(agents) = &ctx.outside
        && !leave_after_assemble
    {
        match leave_agent(agents.as_ref(), &ctx.thread, &header, port, &ctx.handover).await {
            Ok(Some(change)) => apply_header_change(&mut header, change),
            Ok(None) => {}
            Err(()) => {
                flush_buffered_switches(switch_bus, port).await;
                return Err(PhaseOutcome::Done(failed(LEAVE_FAILED, Value::Null)));
            }
        }
    }
    let assemble_input = AssembleInput {
        thread: &ctx.thread,
        turn: &ctx.turn,
        header: &header,
        surface: ctx.surface.borrow().clone(),
        port,
        surface_rx: ctx.surface.clone(),
        slot: ctx.slot.clone(),
        skill_selection: ctx.skill_selection.clone(),
        prior,
        generation: ctx.generation,
        request: &ctx.request,
        injected: ctx.injected,
        cancel: &ctx.cancel,
        unattended: ctx.unattended,
        notify: ctx.notify.clone(),
        progress: ctx.tool_progress.clone(),
        agent_refusal: agent_refusal.as_deref(),
        guards,
    };
    let landed_leave = preflight.as_ref().is_some_and(|p| p.landed && p.leave_old_agent);
    let assembled = match preflight {
        Some(preflight) => ctx.parts.assemble_preflight(assemble_input, preflight).await,
        None => ctx.parts.assemble(assemble_input).await,
    };
    let mut assembled = match assembled {
        Ok(assembled) => assembled,
        Err(error) => {
            let closing = port.closing();
            if let Some(agents) = &ctx.outside
                && landed_leave
            {
                let _ = leave_agent(agents.as_ref(), &ctx.thread, &header, &closing, &ctx.handover).await;
            }
            flush_buffered_switches(switch_bus, &closing).await;
            return Err(PhaseOutcome::Done(RunOutcome::Failed(error)));
        }
    };
    if let Some(agents) = &ctx.outside
        && leave_after_assemble
    {
        let closing = port.closing();
        match leave_agent(agents.as_ref(), &ctx.thread, &header, &closing, &ctx.handover).await {
            Ok(Some(change)) => apply_header_change(&mut assembled.header, change),
            Ok(None) => {}
            Err(()) => {
                flush_buffered_switches(switch_bus, &closing).await;
                return Err(PhaseOutcome::Done(failed(LEAVE_FAILED, Value::Null)));
            }
        }
        if ctx.cancel.is_cancelled() || ctx.signal.is_aborted() {
            flush_buffered_switches(switch_bus, &closing).await;
            return Err(PhaseOutcome::Done(hop_stopped(&ctx.signal, &closing, &ctx.input_item, input_body).await));
        }
    }
    post_switch_notice(port, switch_notice).await;
    Ok(assembled)
}

async fn drive_loop(ctx: &DriveContext, state: LoopState) -> PhaseOutcome {
    let DriveContext {
        parts,
        liveness,
        search_usage,
        prefix_guard,
        thread,
        turn,
        port,
        context,
        surface,
        progress,
        turn_messages,
        cancel,
        signal,
        review,
        unattended,
        verb,
        input_item,
        asked,
        compaction_guard,
        on_tool_result,
        injected,
        turn_transcript,
        turn_context,
        ..
    } = ctx;
    let unattended = *unattended;
    let verb = *verb;
    let injected = *injected;
    let LoopState {
        header,
        input_body,
        stored_ids,
        prior,
        goal_reminder,
        carried_notice,
        hints,
        rebound,
        rebind_owed,
        preflight_loop,
        agent_refusal,
        already_carried,
        committed_after_input,
        carried_guards,
        switch_notice,
        stop_continuations,
    } = state;
    let quiet_changes = progress.subscribe();
    let watched = progress.subscribe();
    let switch_bus = preflight_loop.as_ref().map(|p| p.switch_bus.clone());
    let route = LoopRoute { header, preflight: preflight_loop, agent_refusal, guards: carried_guards, switch_notice };
    let assembled = match assemble_on_route(ctx, route, &prior, switch_bus.as_ref(), &input_body).await {
        Ok(assembled) => assembled,
        Err(done) => return done,
    };
    // From here the turn is on the header it was assembled on: a preflight fallback landed it on another route.
    let Assembled {
        header,
        provider,
        tools,
        tool_env,
        gate,
        worktree,
        mut config,
        clock,
        decider,
        guards,
        compactor,
        route,
        skills,
        hooks,
        reuse,
        reactions,
        reaction_scope: _reaction_scope,
        rows,
        tail,
        side,
        step_judge,
        artifacts,
        images,
        failures,
        blobs,
        carry,
    } = assembled;
    // The actor incarnation's guard: the request its last completed turn settled on, on this lineage (a route switch or a
    // rewrite names a new one); a replacement actor holds none.
    let mut carry = carry;
    carry.prefix_guard = prefix_guard.for_header(&header);
    let failures = failures.map(|inner| Arc::new(SensitiveFailures { inner, context: context.clone() }) as Arc<dyn mixdog_agent::env::ToolFailureLog>);
    // The turn's tools publish each edit's card diff to the same review (`registerEditToolUiDiff`).
    let mut tool_env = tool_env;
    tool_env.review = Some(review.api());
    // The turn's workspace is final: take the baseline in the background; no tool runs before it.
    review.start(&worktree);
    let pictures = RunPictures {
        parts: parts.clone(),
        thread: thread.clone(),
        provider: provider.id().as_str().to_owned(),
        model: config.model.clone(),
        cancel: cancel.clone(),
    };
    let (input_body, retried) = if already_carried {
        let mut input_body = input_body;
        stamp_outgoing_effort(&mut input_body, &config);
        (input_body, false)
    } else {
        let input_body = pictures.size_input(port, input_item, input_body).await;
        let carried = carry_turn(Carry {
            parts,
            thread,
            header: &header,
            port,
            stored_ids: &stored_ids,
            prior: &prior,
            input_item,
            input_body,
            injected,
            turn_context,
            goal_reminder: goal_reminder.as_ref(),
            notice: &carried_notice,
            hidden_agent: config.hidden_agent,
            config: Some(&config),
            clock: &clock,
            blobs: &blobs,
            rebound,
            rebind_owed,
        })
        .await;
        match carried {
            Ok(carried) => carried,
            Err(outcome) => {
                flush_buffered_switches(switch_bus.as_ref(), port).await;
                return PhaseOutcome::Done(outcome);
            }
        }
    };
    let input = match message_of(&input_body) {
        Ok(input) => input,
        Err(error) => {
            flush_buffered_switches(switch_bus.as_ref(), port).await;
            return PhaseOutcome::Done(failed(format!("the turn's input row is not a model message: {error}"), input_body));
        }
    };
    let live = LiveTurnPublisher::new(turn_messages.clone());
    let streaming = Arc::new(Mutex::new(Segments::default()));
    let stamp = TurnStamp::of(&input_body, verb, clock.now_ms());
    let observed = Arc::new(Mutex::new(Observed::default()));
    let applied = AppliedSkills { parts: parts.clone(), thread: thread.clone(), input: (input.message_id.clone(), input_item.clone()) };
    let (shown_tx, shown_rx) = mpsc::unbounded_channel::<Shown>();
    let sink = PortSink::spawn(
        port.clone(),
        rows.clone(),
        live.clone(),
        (streaming.clone(), observed.clone()),
        (clock.clone(), blobs),
        (on_tool_result.clone(), shown_tx.clone()),
        (stamp, applied),
    );
    let input_text = input.text();
    let preloaded_after_input = committed_after_input.clone();
    let agent = mixdog_store::agent_mode::is_agent_owner(&header);
    let input_rows = std::iter::once(&input_body).chain(committed_after_input.iter().map(|(_, row)| row));
    let owes_report = mixdog_agent::notice_turn::owes_report(&header);
    let notice_turn = mixdog_agent::notice_turn::NoticeTurn::started_by(input_rows, owes_report);
    let started = starting_messages(&sink, &header, stored_ids.into_iter().zip(prior), (input_item, input, input_body), committed_after_input);
    let messages = match started {
        Ok(messages) => messages,
        Err(outcome) => {
            flush_buffered_switches(switch_bus.as_ref(), port).await;
            return PhaseOutcome::Done(*outcome);
        }
    };

    let progress_pub = Arc::new(ProgressPublisher::new(progress.clone(), clock.clone()));
    progress_pub.ask_start();
    let asked_at = clock.now_ms();
    // The progress watchdog judges the model work from the ask on, and only a run no person is
    // attached to (Node arms it per worker turn once the ask has started).
    let watchdog = if unattended {
        // The assembled route's model and parameters: the provider is the one the assembly chose, which a preflight fallback
        // moved off the header this turn started from.
        let budget = provider.first_response_budget(&config.model, config.options.model_parameters.as_ref().filter(|parameters| parameters.is_object()));
        let watched_turn =
            Watched { parts, thread, header: &header, hidden_agent: config.hidden_agent, budget, signal, clock: &clock, failures: failures.clone(), asked_at };
        arm_watchdog(watched_turn, move |now| watched.borrow().snapshot(now)).await
    } else {
        None
    };
    let warn_ms = (!unattended).then(|| {
        mixdog_agent::agent_tool::watchdog::stall_warn_ms(AgentKind { name: Some("lead"), ..AgentKind::default() }, &|name: &str| std::env::var(name).ok())
            as f64
    });
    let quiet_watch = QuietWatch::start(quiet_changes, port.clone(), clock.clone(), Arc::new(TimerWait), warn_ms);
    flush_buffered_switches(switch_bus.as_ref(), port).await;
    if let Some(bus) = &switch_bus {
        bus.attach(shown_tx.clone());
    }
    let forwarder = spawn_forwarder(port.clone(), shown_rx, cancel.clone());
    // `registerNativeWebSearchUsageSink(session.id, options.onNativeWebSearchUsage)` (`turn-run.mjs`): from the first send to the
    // ask's end the newest entry of this thread's session hears every search the turn runs, in the order the other reports reach the port.
    let search_tx = shown_tx.clone();
    let hears_search = search_usage.register(
        thread.as_str(),
        Arc::new(move |delta| {
            let _ = search_tx.send(Shown::SearchUsage(delta));
        }),
    );
    let agent_route = agent.then(|| (liveness.clone(), thread.clone()));
    let observer = Arc::new(PortObserver {
        observed: observed.clone(),
        progress: progress_pub.clone(),
        progress_tx: progress.clone(),
        clock: clock.clone(),
        out: shown_tx,
        streaming,
        reasoning: Mutex::new(None),
        output_at: clock.now_ms().into(),
        thinks_at: Default::default(),
        last_send_tools: Mutex::new(Default::default()),
        chunked: Default::default(),
        thinking_updates: Default::default(),
        live: live.clone(),
        rows: rows.clone(),
        cancel: cancel.clone(),
        requests: std::sync::atomic::AtomicU32::new(0),
        streamed_calls: Mutex::new(Vec::new()),
        attempt: Mutex::new(uuid::Uuid::new_v4()),
        task_waits: Mutex::default(),
        context: context.clone(),
        sink: sink.clone(),
        transcript: turn_transcript.clone(),
        agent_route,
        holds_thinking: notice_turn.is_some(),
    });
    let closing = observer.clone();

    config.thread_id = thread.clone();
    config.turn_id = turn.clone();
    config.signal = Some(signal.clone());
    config.first_request_after = Some(Ticket(0));
    config.select_input_skills = !injected && !retried && !already_carried;
    // Only the gate's refusal (a stale request) reloads the history: a run without one has nothing to reload for.
    config.history = config
        .options
        .tail_gate
        .clone()
        .map(|gate| Arc::new(ReloadedHistory { sink: sink.clone(), context: context.clone(), gate }) as Arc<dyn mixdog_agent::env::StoredHistory>);
    let gate: Arc<dyn ToolGate> = Arc::new(ReviewGate::new(
        review.clone(),
        gate(GateContext { observer: observer.clone(), cancel: cancel.clone(), guards: guards.clone(), approvals: Arc::new(port.clone()) }),
    ));
    let skills = skills.map(|build| build(SkillContext { gate: gate.clone(), env: tool_env.clone(), cancel: cancel.clone() }));
    let guard_state = guards.clone();
    let env = RunEnv {
        clock,
        jitter: Arc::new(RandomJitter),
        waiter: Arc::new(TimerWait),
        decider,
        steer: Arc::new(SteerQueue::new(port.clone(), sink.clone(), pictures)),
        observer,
        sink: sink.clone(),
        gate,
        guards,
        compactor: compactor
            .map(|inner| Arc::new(super::super::goal_reminder_compactor::GoalReminderCompactor::new(inner, port.clone())) as Arc<dyn Compactor>),
        route,
        skills,
        hooks,
        reuse,
        reactions,
        tail,
        mcp: Some(Arc::new(ThreadMcp { parts: parts.clone(), thread: thread.clone(), surface: surface.clone() })),
        side,
        step_judge,
        artifacts,
        images,
        failures,
    };
    // The loop closes a stop from here on (`close_cancelled`); one that ended the setup above is `BeforeLoop`'s.
    asked.store(true, Ordering::SeqCst);
    // Node's `_api_call_with_interrupt` spans `agentLoop`: an abort inside reads "during call".
    progress_pub.model_loop(true);
    let result = run_agent_boxed(
        Run::new(env, cancel.clone(), provider, tools, tool_env, config, messages, carry)
            .with_compaction_guard(compaction_guard.clone())
            .with_stop_continuations(stop_continuations)
            .with_notice_turn(notice_turn, owes_report),
    )
    .await;
    progress_pub.model_loop(false);
    // `releaseWebSearchUsage?.()` after `askSession`.
    drop(hears_search);
    // The model work is over: the watchdog, which judges only that, stops here.
    drop(watchdog);
    let quiet = matches!(&result, Ok(output) if output.termination == Some(Termination::Quiet));
    if quiet {
        closing.withdraw_reasoning();
    } else {
        closing.end_reasoning();
    }
    // No hint is published once the run's outcome is on its way: the run owns the runtime section.
    hints.finish().await;
    quiet_watch.finish().await;
    let end_port = port.closing();
    let saved = record_run_end(ctx, &result, guard_state.as_ref(), &end_port).await;
    let end = RunEnd { sink, rows, observed, closing, switch_bus, progress: progress_pub, end_port, asked_at };
    match result {
        Ok(output) => end.completed(ctx, output, forwarder).await,
        Err(failure) => {
            let left = LoopLeft { saved, guards: guard_state, preloaded_after_input, input_text, goal_reminder, notice: carried_notice };
            end.failed(ctx, failure, forwarder, left).await
        }
    }
}

/// Saves what the run leaves, whenever its token fires, before or after now (Node saves after the abort,
/// `finalizeCancelledTurn`, and settles a finished ask whatever a later stop does), and returns the header change saved.
/// The guard state that outlives one ask lives on the session record (`session.todoCheck`, `session._repeat*`).
async fn record_run_end(
    ctx: &DriveContext,
    result: &Result<mixdog_agent::run::RunOutput, mixdog_agent::run::RunFailure>,
    guards: &dyn TurnGuards,
    end_port: &RunPort,
) -> mixdog_store::schema::record::HeaderChange {
    // The run's billed summary requests reach the usage log however it ended: a cancelled or failed turn settles nothing.
    let spends = match result {
        Ok(output) => output.summaries.clone(),
        Err(failure) => failure.summaries.clone(),
    };
    let _ = end_port.summaries_spent(spends).await;
    let carry = match result {
        Ok(output) => &output.carry,
        Err(failure) => &failure.carry,
    };
    let mut set = carry.to_saved();
    if let Some(check) = guards.saved() {
        set.insert("todoCheck".into(), check);
    }
    // The turn's result as its owner gets it, whether or not its last reply has text: what the stored readers return. A quiet
    // end leaves the one before it. A turn that did not finish leaves none, so they fall back to its rows.
    let mut unset = Vec::new();
    match result {
        Ok(output) if output.termination == Some(Termination::Quiet) => {}
        Ok(output) => {
            let report = output.response.report_content.as_deref().unwrap_or(&output.response.content);
            set.insert("lastHandoff".into(), Value::String(ctx.context.redact_text(report)));
            set.insert("lastHandoffTurn".into(), Value::String(ctx.turn.as_str().to_owned()));
        }
        Err(_) => unset.extend(["lastHandoff".to_owned(), "lastHandoffTurn".to_owned()]),
    }
    let saved = mixdog_store::schema::record::HeaderChange { set, unset, patch: Default::default() };
    let _ = end_port.save_header(saved.clone()).await;
    let kept = match result {
        Ok(output) => output.carry.prefix_guard.clone(),
        Err(_) => None,
    };
    ctx.prefix_guard.keep(kept);
    saved
}

/// The pieces of a finished loop run its outcome is settled with.
struct RunEnd {
    sink: Arc<PortSink>,
    rows: Arc<StoredRows>,
    observed: Arc<Mutex<Observed>>,
    closing: Arc<PortObserver>,
    switch_bus: Option<Arc<RouteSwitchBus>>,
    progress: Arc<ProgressPublisher>,
    end_port: RunPort,
    asked_at: i64,
}

/// What a failed loop run hands the outside agent a route hop moved the turn onto.
struct LoopLeft {
    saved: mixdog_store::schema::record::HeaderChange,
    guards: Arc<dyn TurnGuards>,
    preloaded_after_input: Vec<(ItemId, Value)>,
    input_text: String,
    goal_reminder: Option<mixdog_core_session::session::goal_reminder::GoalReminder>,
    notice: mixdog_core_session::session::prompt_notice::CarriedNotice,
}

impl RunEnd {
    /// Waits until what the run produced is forwarded and its media preparations are done ([`Preparation`]); a cancelled
    /// run's forwarder is gone already, and this answers at once.
    async fn drain(&self, ctx: &DriveContext, forwarder: tokio::task::JoinHandle<()>) {
        self.sink.flush().await;
        let _ = self.closing.barrier().await;
        if ctx.cancel.is_cancelled() {
            let _ = forwarder.await;
        }
        flush_buffered_switches(self.switch_bus.as_ref(), &ctx.port).await;
    }

    async fn completed(self, ctx: &DriveContext, output: mixdog_agent::run::RunOutput, forwarder: tokio::task::JoinHandle<()>) -> PhaseOutcome {
        let sink = &self.sink;
        // The loop ends on the terminal answer without committing it (Node's turn commit does):
        // history keeps only the terminal segment.
        let mut terminal = output.response.clone();
        if let Some(segment) = &output.response.history_content {
            terminal.content.clone_from(segment);
        }
        let mut transcript = output.transcript.clone();
        let quiet = output.termination == Some(Termination::Quiet);
        // A quiet end leaves no row, whatever it reasoned.
        if let Some(mut message) = mixdog_agent::response::intermediate_message(&terminal).filter(|_| !quiet) {
            message.message_id = Some(sink.message_id());
            message.turn_reminder.clone_from(&output.last_reminder);
            *lock(&sink.terminal) = Some((output.iterations, output.tool_calls_total));
            if let Err(error) = sink.commit(&message).await {
                self.drain(ctx, forwarder).await;
                sink.live.clear();
                self.progress.error();
                return PhaseOutcome::Done(failed(error.to_string(), Value::Null));
            }
            transcript.push(message);
        }
        // `settleAskTurn`: the ask's usage and transcript reach the header once every call's report
        // has (the port's lane keeps their order).
        self.drain(ctx, forwarder).await;
        let settled = mixdog_core_session::session::run::Settled {
            transcript,
            usage: output.usage.clone(),
            chat_usage: output.chat_usage.clone(),
            last_turn_usage: output.last_turn_usage.clone(),
            tool_calls_total: output.tool_calls_total,
            send_tools: lock(&self.closing.last_send_tools).clone(),
            response_model: output.response.model.clone(),
            asked_at_ms: self.asked_at,
            input_excludes_cache: output.input_excludes_cache,
        };
        let _ = self.end_port.settled(settled).await;
        // `transcript.appendFinalAssistant(result)` (`turn-settle.mjs:44`): `historyContent ?? content`.
        if let Some(turn_transcript) = &ctx.turn_transcript {
            turn_transcript.final_text(output.response.history_content.as_deref().unwrap_or(&output.response.content));
        }
        // The `Stop` hook is not asked here: the agent loop asks it when the model ends its turn, so a block can
        // continue the turn (owner-approved difference from Node's `completeTurn`).
        sink.live.clear();
        self.progress.done(!quiet && output.response.content.trim().is_empty());
        if let Some(state) = output.provider_state.clone() {
            let _ = self.end_port.save_provider_state(Some(state)).await;
        }
        PhaseOutcome::Done(RunOutcome::Completed(Box::new(mixdog_agent::agent_tool::flow::seams::TurnResult {
            content: output.response.content.clone(),
            report_content: output.response.report_content.clone(),
            termination: output.termination,
            iterations: output.iterations,
            tool_calls_total: output.tool_calls_total,
            stop_reason: output.response.stop.as_ref().map(super::super::message_row::stop_name),
        })))
    }

    async fn failed(self, ctx: &DriveContext, failure: mixdog_agent::run::RunFailure, forwarder: tokio::task::JoinHandle<()>, left: LoopLeft) -> PhaseOutcome {
        let signal = &ctx.signal;
        self.drain(ctx, forwarder).await;
        self.sink.live.clear();
        // The watchdog's abort is a stalled failure, not a user's interrupt: its sentence is
        // the error, and the partial output the sink just flushed goes to the owner.
        if signal.is_aborted() && is_watchdog_abort(&signal.reason()) {
            // The turn has unwound: sweep what it registered while stopping (`reapTurnShellJobs`).
            ctx.parts.reap_turn_shells(&ctx.thread, self.asked_at);
            close_failed(&self.end_port, &self.sink, &self.rows, &self.observed, mixdog_agent::agent_tool::watchdog::WATCHDOG_STOP_ERROR).await;
            self.progress.error();
            return PhaseOutcome::Done(failed(signal.reason(), Value::Null));
        }
        if matches!(failure.error, AgentError::Aborted) || ctx.cancel.is_cancelled() {
            self.progress.cancelling();
            close_cancelled(&self.end_port, &self.sink, &self.rows, (&ctx.input_item, &left.input_text), &self.observed, signal.close_reason()).await;
            return PhaseOutcome::Done(RunOutcome::Interrupted);
        }
        // A route hop moved the session onto an outside agent's route: the turn goes on on that agent, from what the run
        // left of it, as a provider's fallback goes on from it.
        if let AgentError::Outside(moved) = &failure.error
            && let Some(agents) = ctx.outside.clone().filter(|agents| agents.serves(&moved.header))
        {
            // The header as the run left it: a compaction ahead of the hop is counted on it since.
            let _ = self.end_port.writes_landed().await;
            let mut header = ctx.parts.live_header(&ctx.thread).filter(|live| agents.serves(live)).unwrap_or_else(|| moved.header.clone());
            apply_header_change(&mut header, left.saved);
            publish_agent_route(&ctx.liveness, &ctx.thread, &header);
            let turn_left = left_turn(&self.sink, &self.rows, &ctx.input_item, &left.preloaded_after_input);
            let (stored_ids, prior) = turn_left.ahead.into_iter().unzip();
            return PhaseOutcome::Next(NextPhase::Outside(ctx.outside(
                agents,
                OutsideStart {
                    header,
                    hints: ctx.fresh_hints(),
                    input_body: turn_left.input,
                    stored_ids,
                    prior,
                    goal_reminder: left.goal_reminder,
                    notice: left.notice,
                    rebound: false,
                    rebind_owed: false,
                    taken_over: Some(turn_left.taken_over),
                    loop_produced: turn_left.produced,
                    guards: Some(left.guards),
                    committed_after_input: turn_left.committed_after_input,
                    already_carried: true,
                    stop_continuations: failure.stop_continuations,
                },
            )));
        }
        // The turn's terminal error: a provider timeout or stall that ended it (a retry the turn recovered from never
        // reaches here) stops its shell work, while nothing else stopped the turn first
        // (`armTurnTimeoutOnProviderError` then `reapTurnShellJobs`, `ask-session.mjs`).
        if !signal.is_aborted() && matches!(&failure.error, AgentError::Provider(error) if provider_timeout_or_stall(error)) {
            ctx.parts.reap_turn_shells(&ctx.thread, self.asked_at);
        }
        // The response failed with calls it streamed already started: the run cancelled those still running.
        let call_started = !lock(&self.observed).calls.is_empty();
        if call_started {
            close_failed(&self.end_port, &self.sink, &self.rows, &self.observed, mixdog_agent::interrupt::INTERRUPTED_TOOL_RESULT).await;
        }
        self.progress.error();
        PhaseOutcome::Done(run_failed(failure))
    }
}
