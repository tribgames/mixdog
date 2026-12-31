//! The run observer over progress and the port, the task waits it tracks, and the sensitive failure log.

use crate::run_host::tool_progress::stream_delta_quiet;
use mixdog_core_run::run_host::progress::RunProgress;

use super::*;

/// The open `task wait` calls, and the call ids that settled before any batch opened them (a streamed call's `EarlyResult`
/// can precede `ToolCalls`): a settled id is never opened. Every provider send is a generation: a settlement counts for the
/// send its call was issued in, so an eager call of an earlier send that settles late neither suppresses nor closes the
/// wait of a later send that reuses its id.
#[derive(Default)]
pub(super) struct TaskWaits {
    /// The send now running.
    pub(super) generation: u64,
    /// By call id: the task waited on, and the send the wait was opened in.
    pub(super) open: HashMap<String, (Option<String>, u64)>,
    /// The ids settled before opening, in the current send only.
    pub(super) settled: std::collections::HashSet<String>,
    /// Once the response is final, an omitted eager run can still settle but no longer owns a card.
    batch: Option<std::collections::HashSet<String>>,
}

impl TaskWaits {
    pub(super) fn begin_send(&mut self) {
        self.generation += 1;
        self.settled.clear();
        self.batch = None;
    }

    /// The task of a wait that opens now; `None` for one already open or already settled.
    pub(super) fn open(&mut self, id: &str, task: Option<String>) -> Option<Option<String>> {
        if self.open.contains_key(id) || self.settled.contains(id) {
            return None;
        }
        self.open.insert(id.to_owned(), (task.clone(), self.generation));
        Some(task)
    }

    /// The task of a wait that closes now; a settlement of the current send with no wait open waits for its batch.
    pub(super) fn settle(&mut self, id: &str, generation: u64) -> Option<Option<String>> {
        match self.open.get(id) {
            Some((_, opened)) if *opened == generation => self.open.remove(id).map(|(task, _)| task),
            Some(_) => None,
            None => {
                if generation == self.generation {
                    self.settled.insert(id.to_owned());
                }
                None
            }
        }
    }
}

/// Whether the stream of the current submission announces its chunks (`RunEvent::Chunk`): its text and reasoning deltas then
/// report no progress of their own. Each submission's stream decides it anew, so a provider's way of reporting never outlives
/// the request it came from: a fallback or a model switch to a provider that reports by its deltas has them counted.
#[derive(Default)]
pub(super) struct ChunkReporting(std::sync::atomic::AtomicBool);

impl ChunkReporting {
    pub(super) fn submission_started(&self) {
        self.0.store(false, std::sync::atomic::Ordering::Relaxed);
    }

    pub(super) fn chunk(&self) {
        self.0.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// Like [`Self::delta`], updating `progress` via `send_if_modified` so pure streaming deltas do
    /// not wake `ToolHints` or `TurnLiveness` once the stage is already `streaming`.
    pub(super) fn delta_quiet(&self, progress: &watch::Sender<RunProgress>, clock: &dyn Clock, kind: StreamKind) {
        if !self.0.load(std::sync::atomic::Ordering::Relaxed) {
            stream_delta_quiet(progress, clock, kind);
        }
    }
}

/// A test's notice that the observer handled a settlement of a call (by id), whichever send it belongs to.
#[cfg(any(test, feature = "test-support"))]
pub(super) static SETTLED_HOOKS: std::sync::Mutex<Vec<(String, Arc<tokio::sync::Notify>)>> = std::sync::Mutex::new(Vec::new());

/// The thought the model is at.
pub(super) struct OpenThought {
    thought: Thought,
    /// Its response shows other output already and its words are still to come (`RunEvent::ReasoningHeld`): it ended thinking
    /// as that output began, and stands ahead of it.
    held: bool,
}

impl OpenThought {
    /// Its words go on with `text`: the thought as far as `text` tells of it.
    fn says(&mut self, text: &str, now: i64) -> Thought {
        let Self { thought, held } = self;
        thought.text.push_str(text);
        thought.redacted &= text.trim().is_empty();
        if !*held {
            thought.at = now;
        }
        Thought { id: thought.id.clone(), text: text.to_owned(), started_at: thought.started_at, at: thought.at, redacted: thought.redacted }
    }
}

/// `RunObserver` over progress and the port: stage and stream marks feed the progress cell, shown
/// assistant text becomes `item/started` + `item/agentMessage/delta`.
pub(super) struct PortObserver {
    pub(super) observed: Arc<Mutex<Observed>>,
    pub(super) progress: Arc<ProgressPublisher>,
    pub(super) progress_tx: watch::Sender<RunProgress>,
    pub(super) clock: Arc<dyn Clock>,
    pub(super) out: mpsc::UnboundedSender<Shown>,
    pub(super) streaming: Arc<Mutex<Segments>>,
    /// The Reasoning item the thinking text streams into, until the model moves on to text,
    /// tool calls or its usage report.
    pub(super) reasoning: Mutex<Option<OpenThought>>,
    /// When the model's last output ended or its request started: a thought told of only once it is over began here.
    pub(super) output_at: std::sync::atomic::AtomicI64,
    /// When it was first heard that the model thinks since then (0: not yet): a thought whose words come later began here.
    pub(super) thinks_at: std::sync::atomic::AtomicI64,
    /// The tools of the latest request (`result.lastSendTools`).
    pub(super) last_send_tools: Mutex<Arc<[mixdog_core_api::domain::provider::ToolDefinition]>>,
    pub(super) chunked: ChunkReporting,
    /// The model's thinking streams as progress updates now: the session told so once, not per update.
    pub(super) thinking_updates: std::sync::atomic::AtomicBool,
    /// The turn's live messages, which an early tool notice joins until its result commits.
    pub(super) live: LiveTurnPublisher,
    pub(super) rows: Arc<StoredRows>,
    /// The run's token: once it is cancelled the interruption's record is closed (Node finalizes the interrupted turn in the
    /// abort's own step, so a call that settles after the abort is closed as cancelled).
    pub(super) cancel: tokio_util::sync::CancellationToken,
    /// The session's conversation transcript (`onAssistantText` appends to it, `ask-callbacks.mjs:92`).
    pub(super) transcript: Option<mixdog_core_session::session::transcript_writer::TurnTranscript>,
    /// The turn's provider requests so far (`model_request_<n>`, `tool_batch_<n>`).
    pub(super) requests: std::sync::atomic::AtomicU32,
    /// The tool calls the current request's response streamed, `{ id, name, arguments }`.
    pub(super) streamed_calls: Mutex<Vec<Value>>,
    /// What the names of the current attempt's cards end in ([`Self::card`]).
    pub(super) attempt: Mutex<uuid::Uuid>,
    /// The batch's `task wait` calls not settled yet, by call id, with the task each waits on (`activeTaskWaitCallIds`).
    pub(super) task_waits: Mutex<TaskWaits>,
    /// Writes the run's draft (`checkpoint.schedule`) as the record above changes.
    pub(super) sink: Arc<PortSink>,
    /// The thread's model context, whose sensitive marks a tool batch's execution calls set.
    pub(super) context: mixdog_core_session::session::run::ModelContext,
    pub(super) agent_route: Option<(Arc<mixdog_services::task_reports::runtime_state::RuntimeLiveness>, ThreadId)>,
    /// The turn may end quietly: the thinking of a finished response stays open until the turn goes on or ends.
    pub(super) holds_thinking: bool,
}

impl PortObserver {
    /// The name of the card `card` (`call:<call id>`) beyond its attempt. A provider may give the id of a cut call again, in a
    /// retry or, as no message holds that call, in any later turn; the name of a card, which its row is stored under, is never
    /// another's.
    fn card(&self, card: &str) -> ItemId {
        ItemId::from(format!("{card}:{}", lock(&self.attempt).simple()))
    }

    /// The thread's sensitive marks of `calls`, as they run.
    fn mark_sensitive(&self, calls: &[mixdog_core_api::domain::provider::ToolCall]) {
        let calls: Vec<Value> = calls.iter().map(|call| json!({ "id": call.id, "name": call.name, "arguments": call.arguments })).collect();
        self.context.remember_sensitive(&calls);
    }

    /// Resolves once every report sent so far has been handed to the port.
    pub(super) fn barrier(&self) -> tokio::sync::oneshot::Receiver<()> {
        let (done, reached) = tokio::sync::oneshot::channel();
        let _ = self.out.send(Shown::Barrier(done));
        reached
    }

    /// `visibleToolCalls` keeping `activeTaskWaitCallIds`, and `beginSessionTaskWait` for each: the batch's `task wait` calls
    /// are what the turn now waits on.
    pub(super) fn open_task_waits(&self, calls: &[mixdog_core_api::domain::provider::ToolCall]) {
        let mut waits = lock(&self.task_waits);
        waits.batch = Some(calls.iter().map(|call| call.id.clone()).collect());
        for call in calls.iter().filter(|call| mixdog_protocol::tool_visibility::is_task_wait(&call.name, Some(&call.arguments))) {
            let task = call.arguments.get("task_id").and_then(Value::as_str).map(str::to_owned);
            if let Some(task) = waits.open(&call.id, task) {
                self.progress.task_wait(true, task.as_deref());
            }
        }
        if !waits.open.is_empty() {
            let _ = self.out.send(Shown::Call(mixdog_core_session::session::run::CallMark::TaskWait(true)));
        }
    }

    /// A call's result: a `task wait` among it is over (`refreshTaskWaitSpinner`, the task wait's release).
    /// `generation` is the send the call was issued in; `None` for a result of the send running.
    fn settle_task_wait(&self, waits: &mut TaskWaits, call_id: &str, generation: Option<u64>) {
        let generation = generation.unwrap_or(waits.generation);
        let closed = waits.settle(call_id, generation);
        #[cfg(any(test, feature = "test-support"))]
        SETTLED_HOOKS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|(id, _)| id == call_id)
            .for_each(|(_, signal)| signal.notify_one());
        let Some(task) = closed else { return };
        self.progress.task_wait(false, task.as_deref());
        if waits.open.is_empty() {
            let _ = self.out.send(Shown::Call(mixdog_core_session::session::run::CallMark::TaskWait(false)));
        }
    }

    /// Node's early notice, `recordToolResult`: the interruption keeps it, and the card completes now in the live turn rows, in
    /// completion order, until the call-order result commits. `generation` is the send its call was issued in, `None` for the
    /// send running.
    /// `kept`: the result is the one to keep for its call until the call's row commits; not that of a run the batch
    /// runs again (`early_result_superseded`), which settles the card and is never recovered as the call's result.
    pub(super) fn early_notice(&self, generation: Option<u64>, message: AgentMessage, kept: bool) {
        // Serialize publication with begin_send: a later response may reuse an uncommitted call ID.
        let mut waits = lock(&self.task_waits);
        if let Some(id) = message.tool_call_id() {
            self.settle_task_wait(&mut waits, id, generation);
            if generation.is_some_and(|issued| issued != waits.generation) || waits.batch.as_ref().is_some_and(|batch| !batch.contains(id)) {
                return;
            }
            self.live.early(id, mixdog_agent::compact::execution_tail::MessageRows::row(&*self.rows, &message));
        }
        // The thread's card closes now (`onToolResult`), from the row its result will be stored as.
        let _ = self.out.send(Shown::EarlyResult(row_of(&message)));
        drop(waits);
        if kept && !self.cancel.is_cancelled() {
            {
                let mut observed = lock(&self.observed);
                observed.started = true;
                observed.undrafted_results.push(row_of(&message));
                observed.results.push(message);
            }
            self.sink.draft(true);
        }
    }

    /// One report of model progress of `kind` (`markSessionStreamDelta`).
    pub(super) fn model_progress(&self, kind: ProgressKind) {
        stream_delta_quiet(
            &self.progress_tx,
            self.clock.as_ref(),
            match kind {
                ProgressKind::Semantic => StreamKind::Semantic,
                ProgressKind::Reasoning => StreamKind::Reasoning,
                ProgressKind::Text => StreamKind::Text,
                ProgressKind::Tool => StreamKind::Tool,
            },
        );
        if kind == ProgressKind::Tool {
            self.settle_text();
        }
        // A thinking block that shows no reasoning text (encrypted, redacted, omitted) still takes the model's time.
        if kind == ProgressKind::Reasoning {
            let _ = self.thinks_at.compare_exchange(0, self.clock.now_ms(), Ordering::Relaxed, Ordering::Relaxed);
            let _ = self.out.send(Shown::Call(mixdog_core_session::session::run::CallMark::Thinking));
        }
        let _ = self.out.send(Shown::ToolStream);
    }

    /// A tool call began streaming (`onStreamItemStart` → `settleSegmentBeforeToolCall`): the text segment shown before it is
    /// final now, not when the response's row commits, and text after it is a segment of its own (`closeAssistantSegment`).
    pub(super) fn settle_text(&self) {
        if let Some(id) = lock(&self.streaming).close() {
            let _ = self.out.send(Shown::TextSettled(id));
        }
    }

    /// A thought begins. The text shown before it is final now, and text after it is a segment of its own.
    fn begin_thought<'o>(&self, open: &'o mut Option<OpenThought>, started_at: i64, redacted: bool) -> &'o mut OpenThought {
        self.settle_text();
        let thought = Thought { id: new_item_id(), text: String::new(), started_at, at: self.clock.now_ms(), redacted };
        let _ = self.out.send(Shown::Started(thought.begun()));
        lock(&self.observed).thinks(thought.clone());
        open.insert(OpenThought { thought, held: false })
    }

    /// The thought open now says `text`, or one that begins with it.
    pub(super) fn reasoning(&self, text: String) {
        let mut open = lock(&self.reasoning);
        let now = self.clock.now_ms();
        let open = match open.as_mut() {
            Some(open) => open,
            // No word yet: the model thinks, and no thought is shown that could cut the text around it.
            None if text.trim().is_empty() => {
                let mut observed = lock(&self.observed);
                observed.started |= !text.is_empty();
                observed.thought |= !text.is_empty();
                let _ = self.out.send(Shown::Call(mixdog_core_session::session::run::CallMark::Thinking));
                return;
            }
            None => {
                let heard = self.thinks_at.load(Ordering::Relaxed);
                self.begin_thought(&mut open, if heard > 0 { heard } else { now }, false)
            }
        };
        let told = open.says(&text, now);
        let id = told.id.clone();
        lock(&self.observed).thinks(told);
        let _ = self.out.send(Shown::ReasoningDelta(id, text));
    }

    /// The text of the response begins while words of the thought before it may still come: the thought keeps its place ahead of it.
    fn hold_thought(&self) {
        let mut open = lock(&self.reasoning);
        let open = match open.as_mut() {
            Some(open) => open,
            None => self.begin_thought(&mut open, self.output_at.load(Ordering::Relaxed), false),
        };
        if !std::mem::replace(&mut open.held, true) {
            open.thought.at = self.clock.now_ms();
            lock(&self.streaming).thought(open.thought.clone());
        }
    }

    /// A thought came whose words its provider keeps to itself: a line of its own, unless it is part of one open now.
    fn redacted_thought(&self) {
        let mut open = lock(&self.reasoning);
        if open.is_none() {
            self.begin_thought(&mut open, self.output_at.load(Ordering::Relaxed), true);
        }
    }

    /// The model shows output that is no thought: the open thought is over, unless it is held.
    fn moved_on(&self) {
        if !self.thought_held() {
            self.end_reasoning();
        }
        self.output_ended(self.clock.now_ms());
    }

    fn output_ended(&self, now: i64) {
        self.output_at.store(now, Ordering::Relaxed);
        self.thinks_at.store(0, Ordering::Relaxed);
    }

    fn thought_held(&self) -> bool {
        lock(&self.reasoning).as_ref().is_some_and(|open| open.held)
    }

    /// The open thought as it ended.
    fn take_thought(&self) -> Option<Thought> {
        let OpenThought { mut thought, held } = lock(&self.reasoning).take()?;
        let now = self.clock.now_ms();
        self.output_ended(now);
        if !held {
            thought.at = now;
        }
        Some(thought)
    }

    /// The model moved on (text, tool calls, usage) or the run ended: the open Reasoning item is
    /// complete, with all its thinking text. One that came after something its response showed is stored with the response's
    /// message, where it stood; any other is a row ahead of it.
    pub(super) fn end_reasoning(&self) {
        if let Some(thought) = self.take_thought() {
            self.thought_over(thought);
        }
    }

    /// The run ended quietly: the thinking it held shows no row.
    pub(super) fn withdraw_reasoning(&self) {
        if let Some(thought) = self.take_thought() {
            self.thought_over(Thought { text: String::new(), redacted: false, ..thought });
        }
    }

    fn thought_over(&self, thought: Thought) {
        let mut streaming = lock(&self.streaming);
        let _ = self.out.send(if !thought.shows() {
            streaming.withdraw(&thought.id);
            Shown::ThoughtDone(thought)
        } else if streaming.shows() {
            streaming.thought(thought.clone());
            Shown::ThoughtSettled(thought)
        } else {
            Shown::ThoughtDone(thought)
        });
    }

    /// `text` is shown: the reply's own, or an `update`.
    pub(super) fn text(&self, text: String, update: bool) {
        // An empty delta opens no segment: a segment is text shown.
        if text.is_empty() {
            return;
        }
        let mut streaming = lock(&self.streaming);
        // The break an update leaves before the text after it: with a thought or a call between them it parts nothing.
        if update && text.trim().is_empty() && !streaming.is_open() {
            return;
        }
        let (id, opened) = streaming.extend(&text, update);
        drop(streaming);
        if opened {
            let item =
                ThreadItem::AgentMessage { id: id.clone(), text: MaybeBlob::Inline(String::new()), imported_tool_runs: Vec::new(), meta: ItemMeta::default() };
            let _ = self.out.send(Shown::Started(item));
        }
        let _ = self.out.send(Shown::Delta(id, text));
    }
}

impl RunObserver for PortObserver {
    fn context_update(&self, iteration: u32, model: &str, usage: mixdog_core_api::domain::provider::Usage, sent_at_ms: i64) {
        let delta = mixdog_agent::env::UsageDelta { model: model.into(), requested_model: model.into(), sent_at_ms, ..Default::default() };
        let report = Shown::Usage(mixdog_core_session::session::UsageReport::from_event(iteration, usage, delta));
        send_prepared(&self.out, &self.sink.port, report);
    }

    fn local_wait(&self, phase: Option<&'static str>) {
        self.progress.local_wait(phase);
    }

    fn request_started(&self, provider: &str, request: &mixdog_core_api::domain::provider::ModelRequest, effort: Option<&str>) {
        if let Some((liveness, thread)) = &self.agent_route {
            let route = serde_json::Map::from_iter([
                ("provider".into(), serde_json::json!(provider)),
                ("model".into(), serde_json::json!(request.model)),
                ("effort".into(), serde_json::json!(effort)),
                ("fast".into(), serde_json::json!(request.options.fast)),
                ("modelParameters".into(), serde_json::json!(request.options.model_parameters)),
            ]);
            liveness.publish_request_route(thread.as_str(), route);
        }
    }

    fn event(&self, event: RunEvent) {
        if let (RunEvent::AssistantText { text, .. }, Some(transcript)) = (&event, &self.transcript) {
            transcript.assistant_text(text);
        }
        match event {
            RunEvent::Stage(Stage::Connecting) => {
                lock(&self.observed).tools = false;
                self.progress.stage("connecting");
            }
            RunEvent::Stage(Stage::Streaming) => {
                self.progress.stage("streaming");
                let _ = self.out.send(Shown::Stage("streaming".to_owned(), None));
                let _ = self.out.send(Shown::Call(mixdog_core_session::session::run::CallMark::Streaming));
            }
            RunEvent::Stage(Stage::Requesting) => {
                self.progress.stage("requesting");
                let _ = self.out.send(Shown::Stage("requesting".to_owned(), None));
            }
            RunEvent::ProviderSendStarted => {
                self.end_reasoning();
                // Updates still open are of a response that left no message (cut at its token limit): the next one's text is a
                // row of its own after them.
                if lock(&self.streaming).updates {
                    self.settle_text();
                }
                {
                    let mut observed = lock(&self.observed);
                    observed.tools = false;
                    observed.leaving = false;
                }
                self.sink.draft(true);
                let index = self.requests.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                lock(&self.streamed_calls).clear();
                *lock(&self.attempt) = uuid::Uuid::new_v4();
                lock(&self.task_waits).begin_send();
                let _ = self.out.send(Shown::ModelRequest(index, mixdog_app_protocol::v2::thread::ModelRequestPhase::Started, None));
            }
            // A tool block opens (`onStreamItemStart`): the text before it is a finished segment.
            RunEvent::ItemStart(kind) => {
                if kind == mixdog_core_api::domain::provider::ItemKind::Tool {
                    self.settle_text();
                }
            }
            RunEvent::ToolCallObserved { call, provisional, replaces } => {
                // A stream that reports no tool progress settles the text at the call's start/end; text after the call shows
                // after its card.
                self.moved_on();
                self.thinking_updates.store(false, std::sync::atomic::Ordering::Relaxed);
                self.settle_text();
                let item = observe_tool_call(&mut lock(&self.streamed_calls), &mut lock(&self.streaming), &call, provisional, replaces.as_deref());
                if let Some(mut item) = item {
                    if let ThreadItem::ToolCall { id, .. } = &mut item {
                        *id = self.card(id.as_str());
                    }
                    let _ = self.out.send(Shown::Started(item));
                }
            }
            // The session shows it on the call's provisional card (`provisional_tool_item`), if one is shown.
            RunEvent::ToolCallArgsPreview { id, preview } => {
                let _ = self.out.send(Shown::ToolArgs(self.card(&format!("call:{id}")), preview));
            }
            RunEvent::ToolArgsStreamed(units) => {
                self.thinking_updates.store(false, std::sync::atomic::Ordering::Relaxed);
                let _ = self.out.send(Shown::Call(mixdog_core_session::session::run::CallMark::ToolArgs(units)));
            }
            RunEvent::ThinkingTokens(tokens) => {
                let _ = self.out.send(Shown::Call(mixdog_core_session::session::run::CallMark::ThinkingTokens(tokens)));
            }
            RunEvent::AttemptCallsCut => {
                let _ = self.out.send(Shown::Call(mixdog_core_session::session::run::CallMark::AttemptCallsCut));
            }
            RunEvent::AttemptDiscarded { kept_units } => {
                let _ = self.out.send(Shown::Call(mixdog_core_session::session::run::CallMark::AttemptDiscarded(kept_units)));
            }
            RunEvent::ToolPhase(phase) => {
                let index = self.requests.load(std::sync::atomic::Ordering::Relaxed).max(1);
                let completed = matches!(phase, mixdog_agent::env::ToolPhase::Completed { .. });
                let _ = self.out.send(match phase {
                    mixdog_agent::env::ToolPhase::Started => Shown::ToolBatch(index, mixdog_app_protocol::v2::thread::ToolBatchPhase::Started, None),
                    mixdog_agent::env::ToolPhase::Completed { iteration, calls, elapsed_ms } => Shown::ToolBatch(
                        index,
                        mixdog_app_protocol::v2::thread::ToolBatchPhase::Completed,
                        Some((iteration, u32::try_from(calls).unwrap_or(u32::MAX), elapsed_ms)),
                    ),
                });
                // `onToolPhaseCompleted`: the spinner goes back to `requesting`.
                if completed {
                    let _ = self.out.send(Shown::Call(mixdog_core_session::session::run::CallMark::ToolPhaseCompleted));
                }
            }
            RunEvent::Stage(Stage::WaitingOnProvider) => stream_delta_quiet(&self.progress_tx, self.clock.as_ref(), StreamKind::Keepalive),
            RunEvent::Stage(Stage::ApprovalWait { waiting }) => {
                if waiting {
                    let _ = self.out.send(Shown::Call(mixdog_core_session::session::run::CallMark::ToolApproval));
                }
                self.progress.approval_wait(waiting);
            }
            RunEvent::TextDelta(text) => {
                self.moved_on();
                if self.thinking_updates.swap(false, std::sync::atomic::Ordering::Relaxed) {
                    let _ = self.out.send(Shown::Call(mixdog_core_session::session::run::CallMark::ThinkingUpdates(false)));
                    // The reply's own text is a row of its own after its updates: the last row of a turn is its answer.
                    self.settle_text();
                }
                self.chunked.delta_quiet(&self.progress_tx, self.clock.as_ref(), StreamKind::Text);
                if !text.is_empty() {
                    let mut observed = lock(&self.observed);
                    observed.started = true;
                    observed.text.push_str(&text);
                }
                self.sink.draft(false);
                self.text(text, false);
            }
            // `relayProgressUpdate`: shown as the reply's text is; the reply's own text does not hold it.
            // An interrupted request keeps it as text it had shown (Node relays it through the callback its interruption
            // snapshot records).
            RunEvent::ProgressDelta(text) => {
                self.moved_on();
                // Updates are the model's thinking shown as it goes: their time is thinking time until other output follows.
                if !self.thinking_updates.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    let _ = self.out.send(Shown::Call(mixdog_core_session::session::run::CallMark::ThinkingUpdates(true)));
                    // The reply's own text ahead of them is a row of its own: no update is part of an answer.
                    self.settle_text();
                }
                self.chunked.delta_quiet(&self.progress_tx, self.clock.as_ref(), StreamKind::Text);
                if !text.is_empty() {
                    let mut observed = lock(&self.observed);
                    observed.started = true;
                    observed.text.push_str(&text);
                }
                self.sink.draft(false);
                self.text(text, true);
            }
            RunEvent::ReasoningDelta(text) => {
                self.chunked.delta_quiet(&self.progress_tx, self.clock.as_ref(), StreamKind::Reasoning);
                self.reasoning(text);
                self.sink.draft(false);
            }
            RunEvent::ReasoningHeld(true) => self.hold_thought(),
            RunEvent::ReasoningHeld(false) => {
                if self.thought_held() {
                    self.end_reasoning();
                }
            }
            RunEvent::ReasoningRedacted => {
                self.redacted_thought();
                self.sink.draft(false);
            }
            RunEvent::AttemptDisplaySettled => {
                // The reasoning still open goes with the settle, stored behind the end of the draft's message as its text is.
                let open = self.take_thought();
                let parts = {
                    let mut streaming = lock(&self.streaming);
                    if let Some(thought) = open {
                        streaming.thought(thought);
                    }
                    streaming.drain_display()
                };
                self.sink.jobs.settle(parts);
                *lock(&self.attempt) = uuid::Uuid::new_v4();
            }
            RunEvent::Stage(Stage::Notice { message, tone }) => {
                let _ = self.out.send(Shown::Notice(message, tone, None));
            }
            RunEvent::Stage(Stage::CodedNotice { message, tone, notice }) => {
                let _ = self.out.send(Shown::Notice(message, tone, Some(notice)));
            }
            RunEvent::Usage { iteration, usage, delta } => {
                if !self.holds_thinking || self.thought_held() {
                    self.end_reasoning();
                }
                self.thinking_updates.store(false, std::sync::atomic::Ordering::Relaxed);
                // The request's completion, with the calls its response streamed, before its usage (Node observes each call as
                // it streams, then the usage that completes the request).
                let calls = std::mem::take(&mut *lock(&self.streamed_calls));
                let index = self.requests.load(std::sync::atomic::Ordering::Relaxed).max(1);
                let _ = self.out.send(Shown::ModelRequest(
                    index,
                    mixdog_app_protocol::v2::thread::ModelRequestPhase::Completed,
                    (!calls.is_empty()).then_some(calls),
                ));
                *lock(&self.last_send_tools) = delta.send_tools.clone();
                let report = Shown::Usage(mixdog_core_session::session::UsageReport::from_event(iteration, usage, delta));
                send_prepared(&self.out, &self.sink.port, report);
            }
            RunEvent::Compact(event) => {
                let _ = self.out.send(Shown::Compact(event));
            }
            // Written with the rows it left (`PortSink::compacted`).
            RunEvent::CompactPass(pass) if matches!(pass.stage, mixdog_agent::env::PassStage::Done { changed: true, .. }) => {}
            RunEvent::CompactPass(pass) => {
                send_prepared(&self.out, &self.sink.port, Shown::Pass(pass));
            }
            RunEvent::CompactUsage { iteration, usage, reasoning_tokens, reasoning_tokens_complete, input_excludes_cache, request_ms } => {
                let _ = self.out.send(Shown::CompactUsage(mixdog_core_session::session::CompactUsageReport {
                    iteration,
                    usage,
                    reasoning_tokens,
                    reasoning_tokens_complete,
                    input_excludes_cache,
                    request_ms,
                }));
            }
            RunEvent::ToolStream(kind) => self.model_progress(kind),
            RunEvent::Transport => stream_delta_quiet(&self.progress_tx, self.clock.as_ref(), StreamKind::Transport),
            RunEvent::Boundary { submission, attempt, boundary } => self.progress.boundary(submission, attempt, boundary),
            RunEvent::SubmissionStarted { id } => {
                // No thinking row spans two attempts: a replay's reasoning is an item of its own, and its thinking time counts
                // from the attempt's start.
                self.end_reasoning();
                self.output_ended(self.clock.now_ms());
                self.thinking_updates.store(false, std::sync::atomic::Ordering::Relaxed);
                let _ = self.out.send(Shown::Call(mixdog_core_session::session::run::CallMark::Attempt));
                self.chunked.submission_started();
                self.progress.submission_started(id);
            }
            RunEvent::Chunk(kind) => {
                self.chunked.chunk();
                match kind {
                    Some(kind) => self.model_progress(kind),
                    // A chunk that reports no kind is transport health (`onStreamDelta('transport')`).
                    None => stream_delta_quiet(&self.progress_tx, self.clock.as_ref(), StreamKind::Transport),
                }
            }
            // Node's syncContextDisplayFields (context-state.mjs:116): the window the status shows and the compaction trigger, once known (> 0).
            // A send that compacts nothing also records its check (`compactTelemetry(ctx, 'pre_send_check')`).
            // The context section is the route's window choice (`runtime.contextPercent`, exact `contextTokens` only for a
            // non-default window), never the usage reading: usage reaches clients as `thread/tokenUsage/updated`.
            RunEvent::ContextPressure { will_compact, trigger_tokens, boundary_tokens, context_window, messages, tools, reactive, .. } => {
                let positive = |tokens: u64| i64::try_from(tokens).ok().filter(|tokens| *tokens > 0);
                let window = context_window.and_then(positive);
                let context = mixdog_app_protocol::v2::thread::ThreadContext {
                    context_window: window,
                    display_context_window: window,
                    auto_compact_token_limit: positive(trigger_tokens),
                    compact_boundary_tokens: positive(boundary_tokens),
                    ..Default::default()
                };
                let _ = self.out.send(Shown::Section(mixdog_core_ports::ports::threads::Section::Context(context)));
                if !will_compact {
                    let check = Shown::Check(mixdog_core_session::session::run::SendCheck { messages, tools, reactive });
                    send_prepared(&self.out, &self.sink.port, check);
                }
            }
            // The pool's `onStageChange('reconnecting', { message })` before it retries on the next account: the
            // client's status (`applyStageChange`: the spinner's mode and verb), never a transcript notice.
            // A provider ladder's `emitProviderRetryStage` before its wait: the client's status, as Node raises it.
            RunEvent::Stage(Stage::Reconnecting { payload: Some(payload), .. }) => {
                // The retry's time reaches the run's status, and the wait until then is the schedule's, not silence.
                if let Some(retry_at) = payload.get("retryAt").and_then(Value::as_i64) {
                    self.progress.retry_scheduled(retry_at);
                }
                let _ = self.out.send(Shown::Stage("reconnecting".to_owned(), Some(payload)));
            }
            RunEvent::Stage(Stage::AccountSwitching { message, retry_at }) => {
                let mut payload = serde_json::json!({ "message": message });
                if let Some(retry_at) = retry_at {
                    self.progress.retry_scheduled(retry_at);
                    payload["retryAt"] = retry_at.into();
                }
                let _ = self.out.send(Shown::Stage("reconnecting".to_owned(), Some(payload)));
            }
            // `applyStageChange('account-changed')`: the selection change is thread state, never a transcript item.
            RunEvent::Stage(Stage::AccountChanged { provider, account_id, at }) => {
                let change = mixdog_app_protocol::v2::thread::ProviderAccountChange { provider, account_id, at };
                let _ = self.out.send(Shown::Section(mixdog_core_ports::ports::threads::Section::ProviderAccount(change)));
            }
            RunEvent::Stage(Stage::ModelThinking) => {
                let _ = self.out.send(Shown::Stage("model_thinking".to_owned(), None));
            }
            // The pass shows as the spinner's `compacting`; the next send's `requesting` or the turn's end takes it off, a skipped or failed pass included.
            RunEvent::Stage(Stage::Compacting) => {
                // The summary has a limit of its own, longer than a silent agent is given.
                self.progress.local_wait(Some("preparing"));
                let _ = self.out.send(Shown::Stage("compacting".to_owned(), None));
            }
            RunEvent::Stage(Stage::ModelFallback { model }) => {
                let route = mixdog_app_protocol::v2::thread::ThreadRoute { session_model: Some(model), ..Default::default() };
                let _ = self.out.send(Shown::Section(mixdog_core_ports::ports::threads::Section::Route(route)));
            }
            RunEvent::TurnEffort(effort) => {
                let _ = self.out.send(Shown::Section(mixdog_core_ports::ports::threads::Section::TurnEffort(effort)));
            }
            // On the loop's own task, before the assistant turn carrying the calls is committed (its encode reads the marks).
            RunEvent::ExecutionCalls(calls) => self.mark_sensitive(&calls),
            RunEvent::ToolCalls { calls, .. } => {
                lock(&self.observed).calls_listed(&calls);
                self.sink.draft(true);
                self.end_reasoning();
                let _ = self.out.send(Shown::Call(mixdog_core_session::session::run::CallMark::ToolCall));
                self.progress.stage("tool_running");
                for call in &calls {
                    self.progress.tool_call(Some(&call.name));
                }
                self.open_task_waits(&calls);
            }
            RunEvent::ToolResult { call_id, .. } => self.settle_task_wait(&mut lock(&self.task_waits), &call_id, None),
            RunEvent::EarlyResult(message) => self.early_notice(None, message, true),
            _ => {}
        }
    }

    fn send_generation(&self) -> u64 {
        lock(&self.task_waits).generation
    }

    fn streamed_call_starts(&self, call: &mixdog_core_api::domain::provider::ToolCall, execution: &mixdog_core_api::domain::provider::ToolCall) -> bool {
        if !self.sink.port.call_starts() {
            return false;
        }
        // The draft and the row a cut turn is closed with read the marks.
        self.mark_sensitive(std::slice::from_ref(execution));
        lock(&self.observed).call_starts(call.clone());
        self.sink.draft(true);
        true
    }

    fn early_result_of(&self, generation: u64, message: AgentMessage) {
        self.early_notice(Some(generation), message, true);
    }

    fn early_result_superseded(&self, generation: u64, message: AgentMessage) {
        self.early_notice(Some(generation), message, false);
    }

    fn handed_on(&self, answer: AgentMessage) {
        let mut observed = lock(&self.observed);
        observed.results.retain(|early| early.tool_call_id() != answer.tool_call_id());
        observed.results.push(answer);
    }

    /// The draft holds the result of a call's last execution: what an earlier run of `call_id` left there is taken back
    /// (from the file too, when it reached it), and `result` takes its place.
    fn early_result_replaced(&self, _generation: u64, call_id: &str, result: Option<AgentMessage>) {
        if self.cancel.is_cancelled() {
            return;
        }
        {
            let mut observed = lock(&self.observed);
            let (held, unwritten) = (observed.results.len(), observed.undrafted_results.len());
            observed.results.retain(|early| early.tool_call_id() != Some(call_id));
            observed.undrafted_results.retain(|early| early.get("toolCallId").and_then(Value::as_str) != Some(call_id));
            // Held and no longer waiting to be written: the file has it.
            if held != observed.results.len() && unwritten == observed.undrafted_results.len() {
                observed.undrafted_withdrawn.push(call_id.to_owned());
            }
            if let Some(message) = result {
                observed.started = true;
                observed.undrafted_results.push(row_of(&message));
                observed.results.push(message);
            }
        }
        self.sink.draft(true);
    }

    fn can_retract(&self) -> bool {
        false
    }

    fn retract_text(&self, _retraction: TextRetraction) -> Retracted {
        Retracted::Refused
    }
}

fn normalized_bare_tool_name(name: &str) -> String {
    let trimmed = mixdog_js::js_trim(name);
    let lower = trimmed.to_lowercase();
    let raw = lower.strip_prefix("functions.").unwrap_or(&lower);
    let tool = raw
        .strip_prefix("mcp__")
        .and_then(|rest| {
            let from = rest.chars().next()?.len_utf8();
            let at = from + rest[from..].find("__")?;
            Some(&rest[at + 2..]).filter(|tool| !tool.is_empty())
        })
        .unwrap_or(raw);
    tool.replace('-', "_")
}

fn parsed_tool_args_object(args: &Value) -> Option<Value> {
    match args {
        Value::String(text) => serde_json::from_str::<Value>(text).ok().filter(Value::is_object),
        Value::Object(map) => Some(match map.get("input") {
            Some(input) if input.is_object() => input.clone(),
            _ => Value::Object(map.clone()),
        }),
        _ => None,
    }
}

/// Whether `args` hold a non-empty string at `key`.
fn says(args: Option<&Value>, key: &str) -> bool {
    args.and_then(|args| args.get(key)).and_then(Value::as_str).is_some_and(|text| !mixdog_js::js_trim(text).is_empty())
}

/// Whether a call of `tool` whose card is named by its action (`task`, `agent`) does not say it.
fn lacks_action(tool: &str, args: Option<&Value>) -> bool {
    matches!(tool, "task" | "agent") && !says(args, "action") && !says(args, "type")
}

fn observe_tool_call(
    streamed_calls: &mut Vec<Value>,
    streaming: &mut Segments,
    call: &mixdog_core_api::domain::provider::ToolCall,
    provisional: bool,
    replaces: Option<&str>,
) -> Option<ThreadItem> {
    if !provisional {
        let already_seen = record_observed_call(streamed_calls, call, replaces);
        if !already_seen {
            streaming.called();
        }
    }
    provisional_tool_item(call, provisional, replaces)
}

/// Builds a provisional live `ThreadItem::ToolCall` for a streamed call (`ToolCallStart` or `ToolCallDone`).
/// Hidden control tools and `task wait` calls (including `mcp__*__` and `call_tool` envelopes), a skill call that names no
/// skill yet and a task or agent call that names no action yet are excluded so they never flash a card that disappears.
fn provisional_tool_item(call: &mixdog_core_api::domain::provider::ToolCall, provisional_start: bool, replaces: Option<&str>) -> Option<ThreadItem> {
    let call_id = call.id.as_str();
    let name = call.name.trim();
    if call_id.trim().is_empty() || name.is_empty() {
        return None;
    }
    let bare = normalized_bare_tool_name(name);
    // A skill call names its skill only with its arguments: the session then tells the card of a user's skill from a built-in
    // one's load, which has none (`skill_card`).
    let skill = mixdog_protocol::tool_visibility::is_skill_tool_name(&bare);
    if mixdog_protocol::tool_visibility::is_hidden_control_tool_name(&bare)
        || (skill && (provisional_start || !mixdog_protocol::tool_visibility::is_skill_tool_name(name)))
    {
        return None;
    }
    if provisional_start && matches!(bare.as_str(), "task" | "agent" | "call_tool") {
        return None;
    }
    if !provisional_start {
        if mixdog_protocol::tool_visibility::is_task_wait(&bare, Some(&call.arguments)) {
            return None;
        }
        // A task, agent or bridge envelope whose arguments do not say what it does (a decoder's invalid-arguments stand-in), at
        // its own level or as a bridged call's target, is never resolved into a call to show.
        let parsed = parsed_tool_args_object(&call.arguments);
        if lacks_action(&bare, parsed.as_ref()) || (bare == "call_tool" && !says(parsed.as_ref(), "name")) {
            return None;
        }
        if bare == "call_tool"
            && let Some(parsed) = parsed
            && let Some(target) = parsed.get("name").and_then(Value::as_str).map(mixdog_js::js_trim).filter(|t| !t.is_empty())
        {
            let target_bare = normalized_bare_tool_name(target);
            let inner = match parsed.get("arguments") {
                Some(Value::String(text)) => serde_json::from_str::<Value>(text).ok().filter(Value::is_object),
                Some(inner @ Value::Object(_)) => Some(inner.clone()),
                _ => None,
            };
            if mixdog_protocol::tool_visibility::is_hidden_control_tool_name(&target_bare)
                || (mixdog_protocol::tool_visibility::is_skill_tool_name(&target_bare) && !mixdog_protocol::tool_visibility::is_skill_tool_name(target))
                || mixdog_protocol::tool_visibility::is_task_wait(&target_bare, inner.as_ref())
                || lacks_action(&target_bare, inner.as_ref())
            {
                return None;
            }
        }
    }
    let card_id = replaces.filter(|id| !id.trim().is_empty()).unwrap_or(call_id);
    let mut meta = ItemMeta::default();
    if provisional_start {
        meta.ext.insert("inputStreaming".into(), Value::Bool(true));
    }
    Some(ThreadItem::ToolCall {
        id: ItemId::from(format!("call:{card_id}")),
        name: name.to_owned(),
        // Until the call is committed its card shows only its masked subject; the stored call carries the whole input.
        input: if provisional_start { serde_json::json!({}) } else { mixdog_agent::tool_args_preview::subject_of_arguments(name, &call.arguments) },
        output: None,
        run: Box::new(mixdog_protocol::ToolRun {
            call_id: Some(call_id.to_owned()),
            count: Some(1),
            completed_count: Some(0),
            live: Some(true),
            ..Default::default()
        }),
        meta,
    })
}

/// Inserts or updates a streamed call in `calls` by non-empty `call.id` or `replaces` id, returning
/// `true` when an existing entry was replaced in place so `Segments::called()` and `thread/modelRequest/updated`
/// never double-count reconciled calls.
fn record_observed_call(calls: &mut Vec<Value>, call: &mixdog_core_api::domain::provider::ToolCall, replaces: Option<&str>) -> bool {
    let entry = serde_json::json!({ "id": call.id, "name": call.name, "arguments": call.arguments });
    let old_id = replaces.filter(|id| !id.is_empty() && *id != call.id.as_str());
    if !call.id.is_empty()
        && let Some(existing) = calls.iter_mut().find(|existing| existing.get("id").and_then(Value::as_str) == Some(call.id.as_str()))
    {
        *existing = entry;
        if let Some(old_id) = old_id {
            calls.retain(|existing| existing.get("id").and_then(Value::as_str) != Some(old_id));
        }
        true
    } else if let Some(old_id) = old_id
        && let Some(existing) = calls.iter_mut().find(|existing| existing.get("id").and_then(Value::as_str) == Some(old_id))
    {
        *existing = entry;
        true
    } else {
        calls.push(entry);
        false
    }
}

#[cfg(test)]
mod thought_tests {
    #![allow(unsafe_code, reason = "the counting allocator wraps the system allocator")]

    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

    use super::*;

    thread_local! {
        static BYTES: Cell<usize> = const { Cell::new(0) };
    }

    fn add(bytes: usize) {
        let _ = BYTES.try_with(|sum| sum.set(sum.get() + bytes));
    }

    struct Counting;

    // SAFETY: every request goes to `System` with the caller's layout and its answer is returned unchanged; the counter only observes.
    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            add(layout.size());
            // SAFETY: the caller upholds `GlobalAlloc::alloc`'s contract, which `System` shares.
            unsafe { System.alloc(layout) }
        }
        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            add(layout.size());
            // SAFETY: the caller upholds `GlobalAlloc::alloc_zeroed`'s contract, which `System` shares.
            unsafe { System.alloc_zeroed(layout) }
        }
        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            add(new_size);
            // SAFETY: the caller upholds `GlobalAlloc::realloc`'s contract, which `System` shares.
            unsafe { System.realloc(ptr, layout, new_size) }
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            // SAFETY: the caller upholds `GlobalAlloc::dealloc`'s contract, which `System` shares.
            unsafe { System.dealloc(ptr, layout) }
        }
    }

    #[global_allocator]
    static COUNTING: Counting = Counting;

    #[test]
    fn a_delta_costs_its_own_length_however_long_the_thought_is() {
        const LONG: usize = 1024 * 1024;
        let mut text = String::with_capacity(LONG + 1024);
        text.push_str(&"w".repeat(LONG));
        let thought = Thought { id: ItemId::from("thought"), text, started_at: 1, at: 2, redacted: false };
        let mut open = OpenThought { thought, held: false };
        let before = BYTES.with(Cell::get);
        let told = open.says(" more", 3);
        let took = BYTES.with(Cell::get) - before;
        assert!(took < 1024, "a delta of five bytes allocated {took}");
        assert_eq!(told, Thought { id: ItemId::from("thought"), text: " more".into(), started_at: 1, at: 3, redacted: false });
        assert_eq!((open.thought.text.len(), open.thought.at), (LONG + 5, 3));

        open.held = true;
        assert_eq!(open.says("", 9).at, 3, "a held thought ended where it was held");
        let mut kept = OpenThought { thought: Thought { text: String::new(), redacted: true, ..told }, held: false };
        assert!(kept.says(" ", 4).redacted);
        assert!(!kept.says("words", 5).redacted);
        assert!(!kept.says(" ", 6).redacted);
    }
}

#[cfg(test)]
mod provisional_tool_tests {
    use mixdog_core_api::domain::provider::ToolCall;
    use serde_json::json;

    use super::*;

    #[test]
    fn a_completed_call_not_yet_committed_shows_only_its_masked_subject() {
        let call = |name: &str, arguments: Value| ToolCall { id: "c1".into(), name: name.into(), arguments, native_type: None };
        let input_of = |item: Option<ThreadItem>| match item.expect("a card") {
            ThreadItem::ToolCall { input, .. } => input,
            _ => panic!("tool call"),
        };
        let write = call("write", json!({ "path": "a.rs", "content": "API_KEY=s3cr3t body" }));
        assert_eq!(input_of(provisional_tool_item(&write, false, None)), json!({ "path": "a.rs" }));
        let shell = call("shell", json!({ "command": "curl -H X-Token:ghp_abcdefghijklmnop1234 x" }));
        assert!(!input_of(provisional_tool_item(&shell, false, None)).to_string().contains("ghp_"));
        assert_eq!(input_of(provisional_tool_item(&call("deploy", json!({ "token": "s3cr3t" })), false, None)), json!({}));
    }
}

/// The run's failure log with each failed call's arguments through the thread's sensitive projection and its result text
/// with the thread's values replaced: the log is a file (`history/tool-failures.jsonl`), so a failed sensitive fill's
/// value goes there as its marker, also where the tool's error repeats it. Node summarizes the arguments as they are
/// (`agent-trace-format.mjs:526`, `summarizeToolArgs`) and takes the error line from the result text as it is, and so
/// writes the value to disk: fixed on both sides (`redactSensitiveToolCall(sessionId, { arguments: toolArgs })`,
/// `redactSensitiveText(sessionId, resultText)`, `node-fix-sensitive-side-writes.patch`).
pub(super) struct SensitiveFailures {
    pub(super) inner: Arc<dyn mixdog_agent::env::ToolFailureLog>,
    pub(super) context: mixdog_core_session::session::run::ModelContext,
}

impl mixdog_agent::env::ToolFailureLog for SensitiveFailures {
    fn failed(&self, mut call: mixdog_agent::env::FailedCall) {
        call.tool_args = self.context.redact_arguments(&call.tool_args);
        call.result_text = self.context.redact_text(&call.result_text);
        self.inner.failed(call);
    }

    fn stall_abort(&self, ctx: serde_json::Map<String, Value>) {
        self.inner.stall_abort(ctx);
    }

    /// The `batch` row holds each call's id, tool name and array lengths, no argument: passed on as it is. Without this the
    /// trait's no-op would drop the row.
    fn batch(&self, batch: &mixdog_agent::env::ToolBatch) {
        self.inner.batch(batch);
    }

    /// The `tool` row (and, for an error call, its failure row) holds the call's arguments and result: the arguments go through
    /// the thread's projection and a text result has the thread's values replaced, as `traceAgentTool` does
    /// (`agent-trace-format.mjs`: `redactSensitiveText` only when `resultText` is a string).
    fn tool(&self, mut call: mixdog_agent::env::TracedCall) {
        call.tool_args = self.context.redact_arguments(&call.tool_args);
        call.result_text = self.context.redact_text(&call.result_text);
        if let Value::String(text) = &call.result {
            call.result = Value::String(self.context.redact_text(text));
        }
        self.inner.tool(call);
    }

    /// The `cache_break` row holds the prompt's cache facts, no call's text: passed on as it is.
    fn cache_break(&self, record: serde_json::Map<String, Value>) {
        self.inner.cache_break(record);
    }

    /// The `loop` row holds no call's arguments or text: passed on as it is.
    fn provider_send(&self, send: mixdog_agent::env::ProviderSend) {
        self.inner.provider_send(send);
    }

    /// The `usage_raw` row holds token counts and the provider's usage object, no call's text: passed on as it is.
    fn request_usage(&self, usage: mixdog_agent::env::RequestUsage) {
        self.inner.request_usage(usage);
    }
}
