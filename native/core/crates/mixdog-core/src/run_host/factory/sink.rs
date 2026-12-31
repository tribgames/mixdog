//! The run's transcript sink: ordered commits, drafts and their saves.

use super::*;

pub(super) type SinkState = (Arc<Mutex<Segments>>, Arc<Mutex<Observed>>);

pub(super) type SinkServices = (Arc<dyn Clock>, Arc<dyn mixdog_agent::compact::blob_reads::BlobReads>);

/// What the interrupted request had produced that the transcript does not hold yet
/// (`createTurnInterruptionTracker`): the run's observer fills it, the sink empties it when an assistant message commits.
#[derive(Default)]
pub(super) struct Observed {
    pub(super) started: bool,
    pub(super) text: String,
    /// The message in progress has thinking in words.
    pub(super) thought: bool,
    /// What its thoughts gained since the draft's last write.
    pub(super) undrafted_thoughts: Vec<mixdog_core_session::session::turn_draft::DraftThought>,
    /// `markToolPhaseStarted`; a new send (`markProviderSendStarted`) puts it back.
    pub(super) tools: bool,
    /// A send is being prepared (`TranscriptSink::send_prepared`): the draft is out of the tool phase already, for a crash with
    /// the request on the wire; `tools` is until the send is told, for a stop before it.
    pub(super) leaving: bool,
    /// The calls that started as the response streamed, then all the finished response lists.
    pub(super) calls: Vec<mixdog_core_api::domain::provider::ToolCall>,
    /// Results that settled but were not committed in call order (`__earlyNotify`).
    pub(super) results: Vec<AgentMessage>,
    /// How much of the above the run's draft holds (`journalDelta`'s cursor): the lengths of `text` and
    /// `calls`, the phase, and the early results not yet written.
    pub(super) drafted_text: usize,
    pub(super) drafted_calls: usize,
    pub(super) drafted_tools: bool,
    pub(super) undrafted_results: Vec<Value>,
    /// The calls whose result the draft's file may hold and is to give up: each was run again
    /// (`RunObserver::early_result_replaced`).
    pub(super) undrafted_withdrawn: Vec<String>,
}

impl Observed {
    /// `thought`, its text what it said since last told, or nothing as it begins.
    pub(super) fn thinks(&mut self, thought: Thought) {
        self.started = true;
        self.thought |= !thought.text.is_empty();
        match self.undrafted_thoughts.last_mut().filter(|last| last.thought.id == thought.id) {
            Some(last) => last.grow(&thought),
            None => self.undrafted_thoughts.push(mixdog_core_session::session::turn_draft::DraftThought { thought, behind: self.text.len() }),
        }
    }

    /// `call` starts before the message that names it commits.
    pub(super) fn call_starts(&mut self, call: mixdog_core_api::domain::provider::ToolCall) {
        self.started = true;
        match self.calls.iter_mut().find(|held| held.id == call.id) {
            Some(held) => *held = call,
            None => self.calls.push(call),
        }
    }

    /// The response ended with the calls `listed`: one that started and is not among them is no call of the turn.
    pub(super) fn calls_listed(&mut self, listed: &[mixdog_core_api::domain::provider::ToolCall]) {
        self.started = true;
        self.tools = true;
        self.leaving = false;
        let is_listed = |held: &mixdog_core_api::domain::provider::ToolCall| listed.iter().any(|call| call.id == held.id);
        self.drafted_calls = self.calls[..self.drafted_calls].iter().filter(|held| is_listed(held)).count();
        self.calls.retain(is_listed);
        for call in listed {
            if !self.calls.iter().any(|held| held.id == call.id) {
                self.calls.push(call.clone());
            }
        }
    }

    /// `markAssistantMessageCommitted`: the message holds what was drafted of it.
    pub(super) fn message_committed(&mut self) {
        self.text.clear();
        self.thought = false;
        self.undrafted_thoughts.clear();
        self.calls.clear();
        self.drafted_text = 0;
        self.drafted_calls = 0;
    }

    /// What the draft gained since its last write (a `draft` record's body, `RunDraft`), or `None`.
    pub(super) fn undrafted(&mut self) -> Option<Value> {
        let mut body = serde_json::Map::new();
        if self.text.len() > self.drafted_text {
            body.insert("text".into(), json!(self.text[self.drafted_text..]));
            self.drafted_text = self.text.len();
        }
        if !self.undrafted_thoughts.is_empty() {
            body.insert("thoughts".into(), std::mem::take(&mut self.undrafted_thoughts).iter().map(|thought| thought.told()).collect());
        }
        if self.calls.len() > self.drafted_calls {
            let calls = row_of(&AgentMessage::assistant("", self.calls[self.drafted_calls..].to_vec()));
            body.insert("calls".into(), calls.get("toolCalls").cloned().unwrap_or_default());
            self.drafted_calls = self.calls.len();
        }
        if !self.undrafted_withdrawn.is_empty() {
            body.insert("withdrawn".into(), json!(std::mem::take(&mut self.undrafted_withdrawn)));
        }
        if !self.undrafted_results.is_empty() {
            body.insert("results".into(), Value::Array(std::mem::take(&mut self.undrafted_results)));
        }
        let tools = self.tools && !self.leaving;
        if tools != self.drafted_tools {
            body.insert("tools".into(), json!(tools));
            self.drafted_tools = tools;
        }
        (!body.is_empty()).then_some(Value::Object(body))
    }
}

pub(super) enum Job {
    /// A row, with whether it is the turn's final assistant reply and its place among the run's shown reports.
    Commit(u64, ItemCommit, bool, Option<RowPlace>),
    /// A reserved native steering batch and its built user rows, ordered behind any earlier row commit.
    Steers {
        seq: u64,
        permit: mixdog_core_session::session::run::NativeSteerPermit,
        items: Vec<ItemCommit>,
        place: Option<RowPlace>,
        done: tokio::sync::oneshot::Sender<Result<(), RunError>>,
    },
    /// A compaction, and where its run waits for what became of it.
    Compact(u64, mixdog_core_session::session::run::Compaction, Box<mixdog_agent::env::CompactPass>, tokio::sync::oneshot::Sender<bool>),
    /// A rewrite that is not a compaction: the model context restarts at these rows, with no divider.
    Rewound(u64, Vec<(ItemId, Value)>),
    Draft(u64, Value),
    /// A cut attempt's shown output settled for display only ([`Jobs::settle`]), with the settle's place among the run's
    /// shown reports.
    Settle(u64, Vec<ShownPart>, Option<RowPlace>),
}

/// A test's hold of a settle on its way to the session, after [`Jobs::settle`] took the attempt's text and before the session
/// has it: the settle of a segment showing `.0` tells `.1` it is held, then waits for `.2`.
#[cfg(any(test, feature = "test-support"))]
pub(super) type SettleHold = (String, Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);

#[cfg(any(test, feature = "test-support"))]
pub(super) static SETTLE_HOLDS: std::sync::Mutex<Vec<SettleHold>> = std::sync::Mutex::new(Vec::new());

#[cfg(any(test, feature = "test-support"))]
async fn settle_held(parts: &[ShownPart]) {
    let hold = {
        let mut holds = SETTLE_HOLDS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let at = holds.iter().position(|(text, ..)| parts.iter().any(|part| matches!(part, ShownPart::Text(_, shown) if shown == text)));
        at.map(|at| holds.remove(at))
    };
    if let Some((_, held, go)) = hold {
        held.notify_one();
        go.notified().await;
    }
}

/// Streamed text is drafted at most this often (each draft write syncs its file); every other change of the draft is
/// written at once (`checkpoint.schedule(true)`).
pub(super) const DRAFT_THROTTLE: std::time::Duration = std::time::Duration::from_secs(1);

/// When the draft was last written, and whether a throttled write is armed.
#[derive(Default)]
pub(super) struct DraftClock {
    pub(super) last: Option<tokio::time::Instant>,
    pub(super) armed: bool,
}

/// `TranscriptSink` over the run's port: commits go to the actor in order on one task, which waits for no save (the actor
/// shows each as it takes it); their saves are told in the same order on another, which `durable` waits for. `Ticket(0)`
/// is the turn's input row, which the actor committed.
pub(super) struct PortSink {
    pub(super) jobs: Jobs,
    /// The last job the actor has taken.
    pub(super) accepted: watch::Receiver<u64>,
    /// The last job whose save has ended, every one before it too.
    pub(super) done: watch::Receiver<u64>,
    pub(super) port: RunPort,
    pub(super) rows: Arc<StoredRows>,
    pub(super) live: LiveTurnPublisher,
    /// The turn's messages, each the one copy the sink holds: the rows registered for it refer to it (`StoredRows::record_turn`).
    pub(super) turn: Mutex<Vec<Arc<AgentMessage>>>,
    /// The segments the shown assistant text belongs to, until its message commits.
    pub(super) streaming: Arc<Mutex<Segments>>,
    pub(super) iids: Mutex<HashMap<String, ItemId>>,
    pub(super) clock: Arc<dyn Clock>,
    pub(super) blobs: Arc<dyn mixdog_agent::compact::blob_reads::BlobReads>,
    /// A worker's turn hook (`onToolResult`): called with each tool result the turn gains.
    pub(super) on_tool_result: Option<Arc<ToolResultCallback>>,
    /// What the turn's input row says of the turn, which its assistant rows repeat; `None` for an input row
    /// without transcript metadata.
    pub(super) stamp: Option<TurnStamp>,
    /// The loop's counters, set by the host just before the turn's terminal reply commits
    /// (`appendAssistantTurnMessage` writes them on that message).
    pub(super) terminal: Mutex<Option<(u32, u64)>>,
    pub(super) applied: AppliedSkills,
    pub(super) drafted: Mutex<DraftClock>,
    /// The job of the last rewrite handed over (`replace`); 0 before any.
    pub(super) rewrite: AtomicU64,
    /// The model context the turn's messages follow, which a stop closes the turn on.
    pub(super) base: Mutex<Base>,
}

/// The model context ahead of the turn's latest messages: the context the run began on (the history, the input and the rows
/// the turn committed after it on an earlier route), then the context its last rewrite (`replace`) or reload of the stored
/// history restarted at.
#[derive(Default)]
pub(super) struct Base {
    /// Each row with its item.
    pub(super) rows: Vec<(ItemId, HistoryRow)>,
    /// How many of the turn's messages ([`PortSink::turn`]) the rows already hold.
    pub(super) held: usize,
}

impl Base {
    /// The row of `row` the context holds.
    pub(super) fn body(row: &HistoryRow) -> Value {
        match row {
            HistoryRow::Stored(stored) => Value::Object(stored.to_map()),
            HistoryRow::Message(message) => row_of(message),
        }
    }
}

/// The run's jobs in order, and the draft they take from: what a draft takes from `observed`, and an assistant commit
/// empties of it, is numbered and queued while `observed` is held, so no draft of a message lands after the message's row.
pub(super) struct Jobs {
    /// `markAssistantMessageCommitted` empties it.
    pub(super) observed: Arc<Mutex<Observed>>,
    pub(super) seq: AtomicU64,
    pub(super) tx: mpsc::UnboundedSender<Job>,
    /// The run's shown reports, which each row takes its place among (`None`: a sink that shows nothing).
    pub(super) shown: Option<mpsc::UnboundedSender<Shown>>,
    /// Called once a draft's body is taken, before it is queued.
    #[cfg(any(test, feature = "test-support"))]
    pub(super) taken: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Jobs {
    /// Queues what the draft gained since its last write.
    pub(super) fn draft(&self) {
        let mut observed = lock(&self.observed);
        if let Some(body) = observed.undrafted() {
            #[cfg(any(test, feature = "test-support"))]
            if let Some(taken) = lock(&self.taken).take() {
                taken();
            }
            self.queue(&mut observed, |n| Job::Draft(n, body));
        }
    }

    /// Queues a row of the run (an assistant message's ends its draft), after the seal of the turn's reply if any.
    pub(super) fn row(&self, assistant: bool, turn_final: bool, sealed: Option<Value>, item: ItemCommit) -> u64 {
        let mut observed = lock(&self.observed);
        if assistant {
            observed.message_committed();
        }
        if let Some(sealed) = sealed {
            self.queue(&mut observed, |n| Job::Draft(n, sealed));
        }
        let place = self.place();
        self.queue(&mut observed, |n| Job::Commit(n, item, turn_final, place))
    }

    /// Queues the settle of a cut attempt's shown output for display only (`RunEvent::AttemptDisplaySettled`), which ends the
    /// draft's message as an assistant row does: in the one order of the run's jobs, so the session takes it after every
    /// draft of the attempt and before any of the next.
    pub(super) fn settle(&self, parts: Vec<ShownPart>) -> u64 {
        let mut observed = lock(&self.observed);
        observed.message_committed();
        let place = self.place();
        self.queue(&mut observed, |n| Job::Settle(n, parts, place))
    }

    /// The rows and the shown reports reach the port on two tasks: a row takes its place among the reports here, after every
    /// report the run produced before it ([`row_handover`]). A forwarder already gone drops the place at once.
    fn place(&self) -> Option<RowPlace> {
        self.shown.as_ref().map(|shown| {
            let (reached, place) = tokio::sync::oneshot::channel();
            let _ = shown.send(Shown::Row(reached));
            place
        })
    }

    /// Numbers and queues one job; `_held` is the observed record, held by the caller.
    pub(super) fn queue(&self, _held: &mut Observed, job: impl FnOnce(u64) -> Job) -> u64 {
        let n = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = self.tx.send(job(n));
        n
    }
}

enum SaveWait {
    Queued(Queued),
    Shared(tokio::sync::oneshot::Receiver<Result<(), RunError>>),
}

struct SaveJob {
    seq: u64,
    wait: Result<SaveWait, RunError>,
    label: &'static str,
    is_commit: bool,
    /// Of a compaction: told whether the session holds it.
    told: Option<tokio::sync::oneshot::Sender<bool>>,
}

/// Queues a batch of steers once the turn's last commit is saved: a commit that failed to save fails the batch, and a row
/// place the run's cancel left gone drops it.
async fn queue_steers(
    worker: &RunPort,
    save_status_rx: &mut watch::Receiver<(u64, Option<RunError>)>,
    last_commit_seq: u64,
    (permit, items): (mixdog_core_session::session::run::NativeSteerPermit, Vec<ItemCommit>),
    place: Option<RowPlace>,
    done: tokio::sync::oneshot::Sender<Result<(), RunError>>,
) -> Result<SaveWait, RunError> {
    let handover = row_handover(place).await;
    let queued = match handover {
        Handover::Gone => {
            drop(permit);
            Err(RunError::Cancelled)
        }
        Handover::Reached(_) | Handover::Unplaced => {
            let prior = if last_commit_seq > 0 {
                tokio::select! {
                    biased;
                    () = worker.cancelled() => Err(RunError::Cancelled),
                    res = save_status_rx.wait_for(|(done_n, _)| *done_n >= last_commit_seq) => match res {
                        Ok(state) => state.1.clone().map_or(Ok(()), Err),
                        Err(_) => Err(RunError::Closed),
                    },
                }
            } else {
                Ok(())
            };
            match prior {
                Ok(()) => permit.queue_commit(items).await,
                Err(error) => {
                    drop(permit);
                    Err(error)
                }
            }
        }
    };
    handover.handed();
    // Resolve `done` as soon as the actor settles this batch so cancellation does not stall behind
    // an earlier slow write in `run-commit-saves`, while still preserving FIFO `done_tx` progress.
    match queued {
        Ok(queued) => {
            let waiter = worker.clone();
            let (save_tx, save_rx) = tokio::sync::oneshot::channel();
            drop(mixdog_rt::spawn(
                "run-commit-steer",
                TaskClass::Work,
                turn_task(async move {
                    let saved = waiter.saved(queued).await;
                    let _ = done.send(saved.clone());
                    let _ = save_tx.send(saved);
                }),
            ));
            Ok(SaveWait::Shared(save_rx))
        }
        Err(error) => {
            let _ = done.send(Err(error.clone()));
            Err(error)
        }
    }
}

impl PortSink {
    pub(super) fn spawn(
        port: RunPort,
        rows: Arc<StoredRows>,
        live: LiveTurnPublisher,
        state: SinkState,
        services: SinkServices,
        outputs: (Option<Arc<ToolResultCallback>>, mpsc::UnboundedSender<Shown>),
        initial: (Option<TurnStamp>, AppliedSkills),
    ) -> Arc<Self> {
        let (on_tool_result, shown) = outputs;
        let (streaming, observed) = state;
        let (clock, blobs) = services;
        let (stamp, applied) = initial;
        let (jobs, mut queue) = mpsc::unbounded_channel::<Job>();
        let (accepted_tx, accepted) = watch::channel(0u64);
        let (done_tx, done) = watch::channel(0u64);
        let (save_status_tx, mut save_status_rx) = watch::channel((0u64, None::<RunError>));
        let (saves, mut saving) = mpsc::unbounded_channel::<SaveJob>();
        let worker = port.clone();
        // A row held for its place past the run's cancel is handed over on a port whose send outlives the token: it would have
        // gone before the cancel had the forwarder not held it, and the cancelled run's flush waits for its save.
        let unheld = port.closing();
        // The actor takes each job in order and shows it at once; it orders the writes itself (`outbox.rs`), so nothing here
        // waits for one before handing on the next.
        drop(mixdog_rt::spawn(
            "run-commit",
            TaskClass::Work,
            turn_task(async move {
                let mut last_commit_seq = 0u64;
                while let Some(job) = turn_input(queue.recv()).await {
                    let mut told = None;
                    let (n, queued, failed, is_commit) = match job {
                        Job::Commit(n, item, turn_final, place) => {
                            let handover = row_handover(place).await;
                            let target = handover.port(&worker, &unheld);
                            let queued = if turn_final { target.queue_final_item(item).await } else { target.queue_item(item).await };
                            handover.handed();
                            last_commit_seq = n;
                            (n, queued.map(SaveWait::Queued), "[session] message save failed", true)
                        }
                        Job::Steers { seq: n, permit, items, place, done } => {
                            let wait = queue_steers(&worker, &mut save_status_rx, last_commit_seq, (permit, items), place, done).await;
                            (n, wait, "[session] message save failed", false)
                        }
                        // Its write is the draft's: told once the draft no longer holds the attempt.
                        Job::Settle(n, parts, place) => {
                            #[cfg(any(test, feature = "test-support"))]
                            settle_held(&parts).await;
                            let handover = row_handover(place).await;
                            let queued = handover.port(&worker, &unheld).queue_display_settled(parts).await;
                            handover.handed();
                            (n, queued.map(SaveWait::Queued), "[turn-checkpoint] write failed", false)
                        }
                        Job::Compact(n, compaction, pass, waits) => {
                            told = Some(waits);
                            (n, worker.queue_compacted(compaction, Some(pass)).await.map(SaveWait::Queued), "[session] compaction save failed", false)
                        }
                        Job::Rewound(n, replacement) => {
                            (n, worker.queue_context_rewound(replacement).await.map(SaveWait::Queued), "[session] context save failed", false)
                        }
                        // Node reports a failed checkpoint write and goes on (`[turn-checkpoint] write failed`).
                        Job::Draft(n, body) => (n, worker.queue_draft(body).await.map(SaveWait::Queued), "[turn-checkpoint] write failed", false),
                    };
                    accepted_tx.send_replace(n);
                    let _ = saves.send(SaveJob { seq: n, wait: queued, label: failed, is_commit, told });
                }
            }),
        ));
        let teller = port.clone();
        drop(mixdog_rt::spawn(
            "run-commit-saves",
            TaskClass::Work,
            turn_task(async move {
                let mut commit_err: Option<RunError> = None;
                while let Some(job) = turn_input(saving.recv()).await {
                    // Node logs a failed session save and goes on (`ask-turn-state.mjs:107`, `session-lifecycle.mjs:522`).
                    let saved = match job.wait {
                        Ok(SaveWait::Queued(queued)) => teller.saved(queued).await,
                        Ok(SaveWait::Shared(rx)) => rx.await.unwrap_or(Err(RunError::Closed)),
                        Err(error) => Err(error),
                    };
                    if let Err(ref error) = saved {
                        if job.is_commit {
                            commit_err.get_or_insert_with(|| error.clone());
                        }
                        tracing::warn!("{}: {error:?}", job.label);
                    }
                    if let Some(told) = job.told {
                        let _ = told.send(saved.is_ok());
                    }
                    done_tx.send_replace(job.seq);
                    save_status_tx.send_replace((job.seq, commit_err.clone()));
                }
            }),
        ));
        let jobs = Jobs {
            observed,
            seq: AtomicU64::new(0),
            tx: jobs,
            shown: Some(shown),
            #[cfg(any(test, feature = "test-support"))]
            taken: Mutex::default(),
        };
        Arc::new(Self {
            jobs,
            accepted,
            done,
            port,
            rows,
            live,
            turn: Mutex::new(Vec::new()),
            streaming,
            iids: Mutex::new(HashMap::new()),
            clock,
            blobs,
            on_tool_result,
            stamp,
            terminal: Mutex::new(None),
            applied,
            drafted: Mutex::new(DraftClock::default()),
            rewrite: AtomicU64::new(0),
            base: Mutex::default(),
        })
    }

    /// The model context restarts at `rows`, which hold every message the turn has committed so far.
    pub(super) fn restart(&self, rows: Vec<(ItemId, HistoryRow)>) {
        let held = lock(&self.turn).len();
        *lock(&self.base) = Base { rows, held };
    }

    /// `messages` as the model context to restart at: the context itself, and the rows the session is handed.
    fn rewritten(&self, messages: &[AgentMessage]) -> (Base, Vec<(ItemId, Value)>) {
        // The run's leading system messages are the header's prompt (`system_messages`, put before the stored rows by `drive`),
        // not context rows: the next turn's request carries one system set, as `adoptCompactedTranscript` leaves one.
        let turn = lock(&self.turn);
        let (first, held) = (turn.first().cloned(), turn.len());
        drop(turn);
        let mut rows = Vec::new();
        let replacement = messages
            .iter()
            .skip_while(|m| m.role() == Role::System)
            .map(|m| {
                let iid = if m.message_id.is_none() && first.as_deref() == Some(m) { self.applied.input.1.clone() } else { self.iid_of(m) };
                let row = row_of(m);
                rows.push((iid.clone(), HistoryRow::of_row(&row, m)));
                (iid, row)
            })
            .collect();
        (Base { rows, held }, replacement)
    }

    /// A message of the context the run starts from, registered under its item and stored body.
    pub(super) fn hold(&self, iid: &ItemId, message: &AgentMessage) -> HistoryRow {
        if let Some(id) = &message.message_id {
            lock(&self.iids).insert(id.clone(), iid.clone());
        }
        self.rows.record_stored(message);
        HistoryRow::held(message)
    }

    /// The run's draft changed (`checkpoint.schedule`): written now when `now` (a boundary) or when the last write is
    /// older than [`DRAFT_THROTTLE`], else once that much time has passed.
    pub(super) fn draft(self: &Arc<Self>, now: bool) {
        let wait = {
            let mut clock = lock(&self.drafted);
            let at = tokio::time::Instant::now();
            match clock.last {
                Some(last) if !now && at < last + DRAFT_THROTTLE => {
                    if std::mem::replace(&mut clock.armed, true) {
                        return;
                    }
                    last + DRAFT_THROTTLE - at
                }
                _ => {
                    clock.last = Some(at);
                    drop(clock);
                    self.write_draft();
                    return;
                }
            }
        };
        let sink = self.clone();
        drop(tokio::spawn(async move {
            mixdog_rt::time::sleep(wait).await;
            {
                let mut clock = lock(&sink.drafted);
                clock.armed = false;
                clock.last = Some(tokio::time::Instant::now());
            }
            sink.write_draft();
        }));
    }

    /// Queues what the draft gained since its last write, in order with the run's rows.
    pub(super) fn write_draft(&self) {
        self.jobs.draft();
    }

    /// What Node's loop and turn commit write on an assistant row besides its content: its id, time and
    /// route (`attachAssistantTranscriptMetadata`, `persistedAssistantTranscriptMetadata`), the tool-call
    /// message's `createdAt`, and on the terminal reply the loop's counters and the turn's completion
    /// (`appendAssistantTurnMessage`, `attachAssistantTranscriptCompletion`).
    pub(super) fn stamp_assistant(&self, row: &mut Value, message: &AgentMessage, terminal: Option<(u32, u64)>) {
        let Some(stamp) = &self.stamp else { return };
        let Some(object) = row.as_object_mut() else { return };
        let now = self.clock.now_ms();
        if !message.tool_calls().is_empty() {
            object.insert("createdAt".into(), json!(now));
        }
        if let Some((iterations, tool_calls_total)) = terminal {
            object.insert("iterations".into(), json!(iterations));
            object.insert("toolCallsTotal".into(), json!(tool_calls_total));
        }
        let meta = object.entry("meta").or_insert_with(|| json!({}));
        if !meta.is_object() {
            *meta = json!({});
        }
        let transcript = meta.as_object_mut().expect("meta is an object").entry("transcript").or_insert_with(|| json!({}));
        if !transcript.is_object() {
            *transcript = json!({});
        }
        let transcript = transcript.as_object_mut().expect("transcript is an object");
        transcript.entry("messageId").or_insert_with(|| json!(self.message_id()));
        transcript.entry("at").or_insert_with(|| json!(now));
        for (key, value) in &stamp.carried {
            transcript.entry(key.clone()).or_insert_with(|| value.clone());
        }
        if terminal.is_some() && !mixdog_js::js_trim(&message.text()).is_empty() {
            let mut completion = json!({ "status": "done", "verb": stamp.verb, "elapsedMs": (now - stamp.started_at).max(0) });
            if let Some(checkpoint) = &stamp.checkpoint_id {
                completion["checkpointId"] = json!(checkpoint);
            }
            transcript.entry("completion").or_insert(completion);
        }
        // Node's key order: the tool-call message opens with `role, createdAt` (`buildToolCallAssistantMessage`), the
        // terminal reply puts its `meta` right after `content` (`appendAssistantTurnMessage`).
        let lead: &[&str] = if !message.tool_calls().is_empty() {
            &["role", "createdAt"]
        } else if terminal.is_some() {
            &["role", "content", "meta"]
        } else {
            &[]
        };
        if !lead.is_empty() {
            let mut ordered = serde_json::Map::new();
            for key in lead {
                if let Some(value) = object.shift_remove(*key) {
                    ordered.insert((*key).into(), value);
                }
            }
            ordered.append(object);
            *object = ordered;
        }
    }

    /// The input row and the context before it: known ids, and the turn's first live message.
    pub(super) fn seed(&self, input: &AgentMessage) {
        let mut turn = lock(&self.turn);
        turn.push(Arc::new(input.clone()));
        self.live.publish(&turn, &*self.rows);
    }

    pub(super) fn iid_of(&self, message: &AgentMessage) -> ItemId {
        match &message.message_id {
            Some(id) => lock(&self.iids).entry(id.clone()).or_insert_with(new_item_id).clone(),
            None => new_item_id(),
        }
    }

    /// Every queued commit is durable (or failed).
    pub(super) async fn flush(&self) {
        let last = self.jobs.seq.load(Ordering::SeqCst);
        let mut done = self.done.clone();
        let _ = done.wait_for(|d| *d >= last).await;
    }

    async fn classify_user_row(&self, lane_row: Value) -> Result<(Value, bool, Option<String>), CommitError> {
        // The facts read the attachment store (paste line counts, offloaded prompt bodies): the
        // read runs on the store's lane and this task awaits its answer.
        let read = with_blobs_if_read(&*self.blobs, move |blobs| {
            let mut classified = lane_row.clone();
            let facts = row_facts(&mut classified, &mut UserText::new(blobs));
            (classified, facts)
        })
        .await;
        // A read that never ran is an error of the commit, with the lane's reason: nothing is queued.
        let (row, facts) = read.map_err(CommitError::StoreUnavailable)?;
        let (visible, prompt) = facts.map_or((true, None), |facts| (facts.visible, facts.prompt));
        Ok((row, visible, prompt))
    }
}

#[async_trait]
impl crate::run_host::steer::SteerCommitter for PortSink {
    async fn commit_steers(
        &self,
        permit: mixdog_core_session::session::run::NativeSteerPermit,
        mut sent: Vec<Value>,
        messages: Vec<AgentMessage>,
    ) -> Result<Option<Ticket>, mixdog_agent::env::SteerCommitError> {
        use mixdog_agent::env::SteerCommitError;
        if self.port.is_cancelled() {
            return Err(SteerCommitError::Aborted);
        }
        let mut prepared = Vec::with_capacity(messages.len());
        for message in messages {
            let mut row = row_of(&message);
            mixdog_agent::message_row::keep_file_fields(&mut row, &mut sent);
            let (mut row, visible, prompt) = tokio::select! {
                biased;
                () = self.port.cancelled() => return Err(SteerCommitError::Aborted),
                read = self.classify_user_row(row) => read.map_err(SteerCommitError::Commit)?,
            };
            with_shown(&mut row, serde_json::Map::new());
            prepared.push((message, row, visible, prompt));
        }
        self.write_draft();
        let mut items = Vec::with_capacity(prepared.len());
        let mut recorded = Vec::with_capacity(prepared.len());
        for (message, row, visible, prompt) in prepared {
            let item = ItemCommit { iid: self.iid_of(&message), role: Some("user".to_owned()), model: true, visible, body: row.clone(), prompt };
            items.push(item);
            recorded.push((message, row));
        }
        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        let seq = {
            let mut observed = lock(&self.jobs.observed);
            let place = self.jobs.place();
            self.jobs.queue(&mut observed, |seq| Job::Steers { seq, permit, items, place, done: done_tx })
        };
        // Await `done_rx` without cancelling: `run-commit` and the actor settle `Cancelled` if aborted before
        // the commit point, and `Ok(())` if the unit already entered durability and landed.
        match done_rx.await {
            Ok(Ok(())) => {
                if !recorded.is_empty() {
                    let held_rows: Vec<Arc<AgentMessage>> = recorded
                        .into_iter()
                        .map(|(message, row)| {
                            let held = Arc::new(message);
                            self.rows.record_turn(held.clone(), row);
                            held
                        })
                        .collect();
                    let mut turn = lock(&self.turn);
                    turn.extend(held_rows);
                    self.live.publish_stored(&turn, &self.rows);
                }
                Ok(Some(Ticket(seq)))
            }
            Ok(Err(RunError::Cancelled)) => Err(SteerCommitError::Aborted),
            Ok(Err(RunError::Closed)) | Err(_) if self.port.is_cancelled() => Err(SteerCommitError::Aborted),
            Ok(Err(RunError::DiskFull)) => Err(SteerCommitError::Commit(CommitError::DiskFull)),
            Ok(Err(RunError::NotApplied | RunError::Closed)) | Err(_) => Err(SteerCommitError::Commit(CommitError::NotApplied)),
        }
    }
}

/// The compacted record's identities from the loop's report.
pub(super) fn dropped_of(dropped: &mixdog_agent::env::Dropped) -> mixdog_core_session::session::run::Dropped {
    mixdog_core_session::session::run::Dropped { message_ids: dropped.message_ids.clone(), call_ids: dropped.call_ids.clone() }
}

#[async_trait]
impl TranscriptSink for PortSink {
    async fn commit(&self, message: &AgentMessage) -> Result<Ticket, CommitError> {
        // A save writes the throttled draft first (the transcript snapshot hook's `flushNow`): a crash at the row's write
        // leaves what streamed of it.
        self.write_draft();
        let mut row = row_of(message);
        let mut terminal = None;
        if message.role() == Role::Assistant {
            terminal = lock(&self.terminal).take();
            self.stamp_assistant(&mut row, message, terminal);
        }
        // Node hides a row by what it is: a user row the transcript shows nothing for (a hook or
        // skill note, internal text) is not visible; a card or cancel line is written into its meta.
        // and the row that counts for prompt history carries its display text.
        let (row, visible, prompt) = if message.role() == Role::User { self.classify_user_row(row).await? } else { (row, true, None) };
        // The segments the reply was shown as: its row names them, so the transcript shows the same rows, live and on reload.
        let (shown, named) = if message.role() == Role::Assistant {
            let mut streaming = lock(&self.streaming);
            streaming.answered(&message.text());
            streaming.take()
        } else {
            Default::default()
        };
        let mut row = row;
        with_shown(&mut row, named);
        let held = Arc::new(message.clone());
        self.rows.record_turn(held.clone(), row.clone());
        if message.role() == Role::Tool {
            // The authoritative result is in the transcript now: an early notice of it is no longer pending
            // (`recordToolResult` deletes it), and one the draft has not taken yet is not drafted behind its call's row.
            if let Some(id) = message.tool_call_id() {
                let mut observed = lock(&self.jobs.observed);
                observed.results.retain(|early| early.tool_call_id() != Some(id));
                observed.undrafted_results.retain(|early| early.get("toolCallId").and_then(Value::as_str) != Some(id));
            }
            if let Some(hook) = &self.on_tool_result {
                hook(&mixdog_agent::agent_tool::flow::seams::ToolResultMessage { ui_diff: message.ui_diff.clone() });
            }
        }
        {
            let mut turn = lock(&self.turn);
            turn.push(held);
            self.live.publish_stored(&turn, &self.rows);
        }
        // The shown item is the message's item: a later rewrite of the context names it by this id.
        if let (Some(id), Some(iid)) = (&message.message_id, &shown) {
            lock(&self.iids).insert(id.clone(), iid.clone());
        }
        let role = match message.role() {
            Role::System => "system",
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
            Role::Developer => "developer",
        };
        // The turn's final reply seals its draft first (`sealed` checkpoint), durable before the row is sent: a turn whose
        // reply row then fails to land is still recovered finished.
        let turn_final = terminal.is_some();
        let sealed = turn_final.then(|| json!({ "sealed": row.clone() }));
        let item = ItemCommit { iid: shown.unwrap_or_else(|| self.iid_of(message)), role: Some(role.to_owned()), model: true, visible, body: row, prompt };
        Ok(Ticket(self.jobs.row(message.role() == Role::Assistant, turn_final, sealed, item)))
    }

    /// Only a compaction pass writes a compaction record (and its divider, which an agent-mode session never shows). Node
    /// splices any other rewrite into `state.messages` in place (`route-fallback.mjs:161` for a route's replay strip): the
    /// context restarts silently.
    fn replace(&self, messages: &[AgentMessage], _: &mixdog_agent::env::Rewrite) {
        let (base, replacement) = self.rewritten(messages);
        *lock(&self.base) = base;
        let job = self.jobs.queue(&mut lock(&self.jobs.observed), |n| Job::Rewound(n, replacement));
        self.rewrite.store(job, Ordering::SeqCst);
    }

    async fn compacted(&self, messages: &[AgentMessage], rewrite: &mixdog_agent::env::Rewrite, pass: Box<mixdog_agent::env::CompactPass>) -> bool {
        self.port.prepare_report(&pass.request).await;
        if let mixdog_agent::env::PassStage::Done { after, .. } = &pass.stage {
            self.port.prepare_report(after).await;
        }
        // What the pass reported so far, its start among it, is older than what is written with the rows.
        if let Some(shown) = &self.jobs.shown {
            let (done, reached) = tokio::sync::oneshot::channel();
            let _ = shown.send(Shown::Barrier(done));
            let _ = reached.await;
        }
        let (base, replacement) = self.rewritten(messages);
        let compaction = mixdog_core_session::session::run::Compaction {
            replacement,
            at: self.clock.now_ms(),
            dropped_count: rewrite.dropped_count,
            dropped: rewrite.dropped.as_ref().map(dropped_of),
        };
        let (told, stored) = tokio::sync::oneshot::channel();
        self.jobs.queue(&mut lock(&self.jobs.observed), |n| Job::Compact(n, compaction, pass, told));
        let stored = stored.await.unwrap_or(false);
        if stored {
            *lock(&self.base) = base;
        }
        stored
    }

    fn call_epoch(&self) -> u64 {
        self.port.call_epoch()
    }

    fn calls_left(&self, epoch: u64) {
        self.port.calls_left(epoch);
    }

    fn message_id(&self) -> String {
        format!("msg_{}", uuid::Uuid::new_v4().simple())
    }

    async fn skills_applied(&self, message: &AgentMessage, names: &[String]) {
        let applied = &self.applied;
        let item = if message.message_id == applied.input.0 { applied.input.1.clone() } else { self.iid_of(message) };
        // Node schedules the save and goes on; a stamp that cannot be stored never fails the turn.
        if let Err(error) = applied.parts.record_applied_skills(&applied.thread, &item, names).await {
            tracing::warn!("[session] applied skills save failed: {}", error.message);
        }
    }

    /// Waits for the save to end, with no bound of its own (a cancelled run stops waiting, `Run::until_durable`). A refused
    /// row does not fail the running turn: Node gates only the next turn's open on durability (`turn-durability.mjs`).
    async fn durable(&self, ticket: Ticket) {
        if ticket.0 == 0 {
            let _ = self.port.input_durable().await;
            return;
        }
        let mut done = self.done.clone();
        let _ = done.wait_for(|d| *d >= ticket.0).await;
    }

    /// The actor has taken the job of `ticket`: what the run reports from here reaches it after. The input row it holds already.
    async fn accepted(&self, ticket: Ticket) {
        let mut accepted = self.accepted.clone();
        let _ = accepted.wait_for(|a| *a >= ticket.0).await;
    }

    fn send_prepared(&self) {
        lock(&self.jobs.observed).leaving = true;
        self.write_draft();
    }

    /// The jobs queued so far, the draft queued for the send's mark among them, have run: each ends once its
    /// write is durable or has failed (`RunPort::draft`, `commit_item`).
    async fn drafted(&self) {
        let queued = self.jobs.seq.load(Ordering::SeqCst);
        let mut done = self.done.clone();
        let _ = done.wait_for(|d| *d >= queued).await;
    }

    /// The last rewrite is on disk. Its job's ack does not say so (a failed save acks the record it keeps in memory): once
    /// the actor has taken the job, the session is asked whether everything it accepted has landed. A run that rewrote
    /// nothing has nothing unstored.
    async fn replaced(&self) -> bool {
        let job = self.rewrite.load(Ordering::SeqCst);
        if job == 0 {
            return true;
        }
        let mut accepted = self.accepted.clone();
        accepted.wait_for(|a| *a >= job).await.is_ok() && self.port.writes_landed().await.is_ok()
    }

    fn disk_full(&self) -> bool {
        self.port.disk_full()
    }

    async fn still_full(&self) -> bool {
        self.port.still_full().await
    }
}
