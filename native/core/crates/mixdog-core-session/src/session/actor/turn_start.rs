use super::*;

fn input_row(
    (iid, turn): (&mixdog_core_api::ids::ItemId, &TurnId),
    op: Option<OpRef>,
    body: Value,
    facts: RowFacts,
    input: &TurnInput,
    has_submitter: bool,
    hidden: bool,
) -> ItemRecord {
    let shown = display_text(input);
    let shown_blank = has_submitter && !facts.visible && facts.prompt.is_none() && !shown.is_empty();
    let listed = facts.visible || shown_blank;
    ItemRecord {
        iid: id(iid.as_str()),
        turn: Some(id(turn.as_str())),
        role: Some(Text::try_from("user").expect("short")),
        form: Form::Message,
        model: true,
        visible: listed && !hidden,
        archive: None,
        op,
        prompt: facts.prompt.or_else(|| shown_blank.then_some(shown)).filter(|_| !hidden).map(Slot::Inline),
        refs: Vec::new().try_into().expect("empty list fits"),
        body: Slot::Inline(body),
    }
}

fn prompt_state(input: &TurnInput, submitter: Option<&Submitter>, wake: bool) -> Arc<PromptState> {
    Arc::new(PromptState::new(PromptFacts {
        text: display_text(input),
        ids: input.options.as_ref().and_then(|options| options.client_submission_id.clone()).filter(|id| !id.is_empty()).into_iter().collect(),
        device: submitter.map(|submitter| submitter.device.clone()).unwrap_or_default(),
        restorable: submitter.is_some_and(|submitter| submitter.restorable) && !wake,
        committed: false,
        shown_commit: None,
        entry: json!({ "message": input.prompt, "options": input.options }),
        user_stopped: false,
        reclaim: None,
    }))
}

/// Who asked for the work of the turn whose input row is `body` ([`TURN_REQUESTER`](super::super::reads::TURN_REQUESTER)): a
/// person's typed prompt, a routine's fire and a person's Retry from a connection are the user's; a prompt with no source and
/// typed by nobody is another session's (a send or create, a hand-off, a worker's start). The runtime's continuations (a quota
/// auto-resume, a completion's wake, a Goal's continuation, an untyped steer) are the requester of the work they continue,
/// `inherited`: the newest admitted turn's.
fn requester_of(body: &Value, wake: bool, inherited: &'static str) -> &'static str {
    use super::super::reads::{REQUESTED_BY_SESSION, REQUESTED_BY_USER};
    if continues(body, wake) {
        inherited
    } else if retried_by(body).is_some() || is_users(body) {
        REQUESTED_BY_USER
    } else {
        REQUESTED_BY_SESSION
    }
}

fn retried_by(body: &Value) -> Option<&str> {
    body.pointer("/meta/transcript")?.get(super::super::quota_lane::RETRIED_BY)?.as_str()
}

fn is_users(body: &Value) -> bool {
    mixdog_protocol::message_class::is_typed(body) || body.pointer("/meta/transcript/routineTrigger").is_some_and(Value::is_object)
}

fn continues(body: &Value, wake: bool) -> bool {
    if let Some(by) = retried_by(body) {
        return by != super::super::quota_lane::RETRIED_BY_USER;
    }
    wake || (!is_users(body) && mixdog_protocol::message_class::meta_source(body).is_some_and(|source| !source.is_empty()))
}

/// Whether the runtime started the turn whose stored input row is `body`, to go on with the work of the turn before it
/// ([`requester_of`]): nobody asked for anything new.
pub fn continues_work(body: &Value) -> bool {
    continues(body, false)
}

/// The routine `trigger` names, on `thread`; a stored entry without its marker is held as a webhook's, whose text no one vouches for.
fn restored_routine(thread: &ThreadId, trigger: Option<&Value>) -> super::super::seams::RestoredRoutine {
    use mixdog_services::bots::RoutineKind;
    let text = |key: &str| trigger.and_then(|trigger| trigger[key].as_str()).unwrap_or_default();
    super::super::seams::RestoredRoutine {
        kind: if text("kind") == "schedule" { RoutineKind::Schedule } else { RoutineKind::Webhook },
        agent_id: mixdog_core_base::rooms::ids::agent_id_of_home_session(thread.as_str()).unwrap_or_default(),
        name: text("name").to_owned(),
    }
}

struct TurnLaunch {
    turn: TurnId,
    admitted_pick: Option<Value>,
    input: TurnInput,
    input_iid: mixdog_core_api::ids::ItemId,
    input_body: Value,
    input_rx: watch::Receiver<InputState>,
    token: CancellationToken,
    cancel: mixdog_agent::cancel::Cancel,
    shown: Arc<watch::Sender<bool>>,
    review: super::super::turn_snapshot::TurnSnapshot,
    agent_turn: Option<super::super::seams::AgentTurn>,
    skill_selection: Option<String>,
    goal_reminder: Option<super::super::goal_reminder::GoalReminder>,
    notice: super::super::prompt_notice::CarriedNotice,
    unattended: bool,
    restored_routine: Option<super::super::seams::RestoredRoutine>,
}

struct TurnTask {
    warm: super::super::turn_warm::WarmNote,
    hooks: Arc<dyn super::super::lifecycle_hooks::LifecycleHooks>,
    thread: ThreadId,
    /// The header as the turn began: the state's allocation, held and not copied.
    header: Arc<mixdog_store::schema::record::Header>,
    review: super::super::turn_snapshot::TurnSnapshot,
    cancel: mixdog_agent::cancel::Cancel,
    ctl: mpsc::Sender<Ctl>,
    inbox: mpsc::WeakSender<Inbox>,
    turn: TurnId,
}

impl TurnTask {
    async fn run(
        self,
        admission: impl std::future::Future<Output = Result<Box<dyn Send>, mixdog_scm::error::ScmFailure>>,
        future: impl std::future::Future<Output = RunOutcome>,
    ) {
        let Self { warm, hooks, thread, header, review, cancel, ctl, inbox, turn } = self;
        let warm = warm.begin().await;
        let (outcome, admitted) = match admission.await {
            Ok(guard) => (future.await, Some(guard)),
            Err(failure) => {
                // It holds the run's mark, which must be gone before the next turn can begin.
                drop(future);
                let outcome = match failure {
                    mixdog_scm::error::ScmFailure::Cancelled => RunOutcome::Interrupted,
                    failure => {
                        let message = super::super::worktree::thrown_message(&failure);
                        RunOutcome::Failed(TurnError { message, data: json!({}), provider_error: None })
                    }
                };
                (outcome, None)
            }
        };
        let failure = match &outcome {
            RunOutcome::Completed(_) => None,
            RunOutcome::Failed(error) => Some(mixdog_mcp::hooks::stop_failure_type(&error.message)),
            RunOutcome::Interrupted => Some("unknown"),
        };
        if let Some(error_type) = failure {
            tokio::spawn(async move { hooks.stop_failure(&thread, &header, error_type).await });
        }
        let changes = review
            .finish_with_late(
                &cancel,
                Some(Box::new(move |checkpoint_id, changes| {
                    if let Some(inbox) = inbox.upgrade() {
                        drop(mixdog_rt::spawn("turn-end-changes-late", TaskClass::Work, async move {
                            let (tx, _rx) = oneshot::channel();
                            let _ = inbox
                                .send(Inbox::UpdateTurnEndChanges { patch: TurnChangesPatch::Checkpoint { checkpoint_id, changes: Some(changes) }, tx })
                                .await;
                        }));
                    }
                })),
            )
            .await;
        drop(warm);
        let _ = ctl.send(Ctl::RunEnded { turn, outcome, changes }).await;
        drop(admitted);
    }
}

impl SessionActor {
    /// The run's input row and `run{started}` (appended after it, so it is durable only after
    /// its input, FORMAT.md §5.2), then the run task.
    pub(super) fn start_run(
        &mut self,
        input: TurnInput,
        originals_missing: u32,
        op_ref: Option<OpRef>,
        reply: Option<Effect>,
        prompt: Option<String>,
        typed: bool,
    ) {
        let mut body = self.deps.transcript.user_message(&input, originals_missing);
        if typed {
            pending::record_typed(&mut body);
        }
        self.start_prompt(input, body, op_ref, reply, prompt);
    }

    pub(super) fn start_prompt(&mut self, input: TurnInput, mut body: Value, op_ref: Option<OpRef>, reply: Option<Effect>, prompt: Option<String>) {
        // Stamped at its admission: a turn that waits (a save, a compaction) was still sent now.
        if let Some(meta) = body.pointer_mut("/meta/transcript").and_then(Value::as_object_mut) {
            meta.entry("at").or_insert_with(|| json!(self.deps.clock.now_ms()));
        }
        // A direct start's identity is allocated here, at its admission, not when its input row is read.
        let submissions = submission_id(&input).map(str::to_owned).into_iter().collect();
        let work = self.work_of(new_id(), Vec::new(), submissions, &input, false);
        self.start_run_with(DeferredStart { input, body, op_ref, reply, prompt, wake: false, retried: false, work });
    }

    /// [`Self::start_run`] over an input row already built. `wake`: a completion wake, which
    /// continues the turn that launched the worker (`ask('', {continueTurn: true})`).
    pub(super) fn start_run_with(&mut self, start: DeferredStart) {
        let DeferredStart { input, mut body, op_ref, reply, prompt, wake, retried: _, work } = start;
        // A turn ran: the thread keeps `idleEvictMs` from here on (`arm_idle_evict`).
        self.only_read = false;
        if !work.qids.is_empty() {
            self.restored_queue = false;
        }
        // Work a user Stop froze never runs, whichever stage resumes it (a deferred start released, a provenance read back): it
        // finishes its disposition instead.
        if let Some(sid) = self.stop_or_latched(&work) {
            return self.finish_stopped_start(work, reply, &sid);
        }
        if self.core_stops() {
            return self.refuse_at_core_stop(reply);
        }
        // Queued work whose entries left the queue while deferred (e.g. deleted or handed back to the composer) never starts.
        if self.left_queue(&work) {
            self.submitter = None;
            self.forget_retry();
            self.refuse_start(reply, &left_queue_refusal());
            self.start_next_queued();
            return;
        }
        // A turn is starting: the idle summary's timer starts nothing.
        self.disarm_idle_prep();
        // A guess of the next message is of the conversation this turn moves on from.
        let (cancel_side, stale_waiters) = self.side_asks.turn_starts();
        if cancel_side {
            self.deps.side.cancel(&self.id);
        }
        for (op, tx) in stale_waiters {
            self.effect_done(Effect::Reply { op, tx: Some(tx), value: json!({ "text": "" }) });
        }
        if self.admitted_pick.as_ref().is_none_or(|(id, _)| id != &work.id) {
            self.admitted_pick = Some((work.id.clone(), self.acked.header.get("pendingRoute").cloned()));
        }
        // A kickoff (a runtime's own turn) reaches the model only: no user bubble (`submission.mjs:17-20`, `suppressDisplay`), however
        // it starts (a submit, or a Stop's requeue drained from the queue).
        if input.options.as_ref().and_then(|options| options.kickoff) == Some(true) {
            self.retry_hidden = true;
        }
        // Every turn waits here for the previous turn to land: records a failed barrier left unsaved are written again
        // first (the fresh save), and the turn starts once they land and is refused if they do not.
        if self.starts_gated() {
            #[cfg(any(test, feature = "test-support"))]
            self.ledger(format!("run:deferred:{}", work.id));
            self.promote_resumed_tools();
            let unsaved = self.outbox.has_unsaved();
            self.retry_due = unsaved;
            self.deferred_start = Some(DeferredStart { input, body, op_ref, reply, prompt, wake, retried: unsaved, work });
            return;
        }
        // Compact before a held Desktop pick takes effect, using the still-seated route.
        // Reuse the scheduled-compaction gate, so no other turn or second idle clear can
        // start on the old route while the summary is in flight.
        let cleared = std::mem::take(&mut self.idle_cleared);
        let pre_switch_compacted = self.pre_switch_compacted.as_ref() == Some(&work.id);
        use turn_ops::RouteSwitchCompaction;
        let pick = self.admitted_pick.as_ref().and_then(|(_, pick)| pick.as_ref());
        let switch = if cleared || pre_switch_compacted { RouteSwitchCompaction::NotNeeded } else { self.route_switch_compaction(pick) };
        if switch == RouteSwitchCompaction::Compact {
            self.pre_switch_compacted = Some(work.id.clone());
            self.deferred_start = Some(DeferredStart { input, body, op_ref, reply, prompt, wake, retried: false, work });
            self.run_scheduled_compaction(false);
            return;
        }
        // An idle clear here would still ask on the quota-blocked route the pick is escaping.
        if !cleared
            && !pre_switch_compacted
            && switch != RouteSwitchCompaction::QuotaBlocked
            && let Some(gate) = self.idle_gate(&input, wake)
        {
            self.deferred_start = Some(DeferredStart { input, body, op_ref, reply, prompt, wake, retried: false, work });
            self.check_idle_clear(gate);
            return;
        }
        // Past the auto-clear, which swapped in any summary written for it: one still held is of no use to this turn. A bot's
        // chat keeps it: its schedules run turns that clear nothing, and the summary still serves the clear after them.
        if !self.is_bot_home() {
            self.deps.compaction.drop_idle_prep(&self.id);
        }
        if self.retry_provenance.is_none()
            && let Some(options) = input.options.as_ref()
            && (options.retry_failed_turn == Some(true) || options.retry_turn_id.is_some())
        {
            let retry_turn_id = options.retry_turn_id.clone().filter(|id| !id.is_empty());
            self.read_retry_provenance(DeferredStart { input, body, op_ref, reply, prompt, wake, retried: false, work }, retry_turn_id);
            return;
        }
        // A worker's turn (`SessionTurns`): its input row carries the handoff content and the
        // submission it answers, as `askSession` stamps them (`askTurns.started` submissionIds).
        let agent = self.claim_agent(wake, work.submissions.first().map_or("", String::as_str), &mut body);
        // A routine fire's queued turn (`routine-home-turn.mjs`): its input row carries the
        // fire's content, the submission and the marker row's trigger; it starts "committed".
        let routine = self.claim_routine(wake, &input, &mut body);
        // `stampTurnHop(session, transcriptMeta)` (`ask-turn-execute.mjs:171`): the turn takes the
        // hop and bot chain of the submission that starts it; a wake carries none.
        self.cell.turn_chain.stamp(body.pointer("/meta/transcript"));
        // The input row's facts read the prompt-attachment store first; no other turn starts
        // meanwhile.
        self.pre_switch_compacted = None;
        let admitted_pick = self.admitted_pick.take().and_then(|(_, pick)| pick);
        self.starting = true;
        self.undo_start_seq += 1;
        self.starting_wake = wake;
        #[cfg(any(test, feature = "test-support"))]
        self.cell.start_fence("read");
        self.runs_begun += 1;
        self.pending_work = Some(work.clone());
        self.with_facts(body, move |read| match read {
            Ok((body, facts)) => {
                JobDone::InputFacts(Box::new(InputStart { work, admitted_pick, input, body, facts, op_ref, reply, prompt, wake, agent, routine }))
            }
            Err(error) => JobDone::InputUnread { reply, error },
        });
    }

    fn read_retry_provenance(&mut self, start: DeferredStart, retry_turn_id: Option<String>) {
        let DeferredStart { input, mut body, op_ref, reply, prompt, wake, retried: _, work } = start;
        let context = ModelContext {
            store: self.deps.store.clone(),
            sensitive: self.deps.sensitive.clone(),
            lanes: self.deps.lanes,
            thread: self.id.clone(),
            input: mixdog_core_api::ids::ItemId::from(String::new()),
        };
        let jobs = self.jobs_tx.clone();
        self.starting = true;
        self.undo_start_seq += 1;
        self.starting_wake = wake;
        self.pending_work = Some(work.clone());
        #[cfg(any(test, feature = "test-support"))]
        let cell = self.cell.clone();
        tokio::spawn(async move {
            #[cfg(any(test, feature = "test-support"))]
            cell.start_fence("retry");
            let messages: Vec<Value> = context.read().await.map(|rows| rows.into_iter().map(|(_, m)| m).collect()).unwrap_or_default();
            let provenance = super::super::quota_lane::failed_provenance(&messages, retry_turn_id.as_deref());
            let prior = super::super::quota_lane::retained_retry_input(&messages)
                .filter(|retained| Some(retained.message_id.as_str()) == retry_turn_id.as_deref())
                .map(|retained| retained.prior());
            if retry_turn_id.is_none()
                && let Some(trigger) = super::super::failed_prompt::repeated_routine_trigger(&messages, &body["content"])
            {
                body["meta"]["transcript"]["routineTrigger"] = trigger;
            }
            let _ = jobs.send(JobDone::RetryProvenance(Box::new(RetryWait { input, body, op_ref, reply, prompt, wake, provenance, prior, work })));
        });
    }

    /// Queued work none of whose entries is still in the queue (deleted, or handed back to the composer).
    fn left_queue(&self, work: &WorkRef) -> bool {
        !work.qids.is_empty() && work.qids.iter().all(|qid| !self.projected.queue.iter().any(|q| q.qid == *qid))
    }

    /// A start that does not run takes the retry facts it would have carried along.
    pub(super) fn forget_retry(&mut self) {
        self.retry_provenance = None;
        self.retry_prior = None;
        self.retry_hidden = false;
    }

    /// A worker turn of submission `submission` waits to start, and it is a wake ([`TurnKind::Wake`]).
    pub(super) fn waiting_wake(&self, submission: Option<&str>) -> bool {
        let waiting = self.cell.agent_starts.lock().unwrap_or_else(|p| p.into_inner());
        submission.and_then(|submission| waiting.get(submission)).is_some_and(|start| start.turn.kind == TurnKind::Wake)
    }

    /// The worker turn of `submission` this run is: a completion wake takes a worker's wake start, whose input row is the
    /// completions; any other run takes any other start, whose content is its input row's.
    fn claim_agent(&self, wake: bool, submission: &str, body: &mut Value) -> Option<super::super::control::AgentStart> {
        let agent = {
            let mut waiting = self.cell.agent_starts.lock().unwrap_or_else(|p| p.into_inner());
            match waiting.get(submission) {
                Some(start) if (start.turn.kind == TurnKind::Wake) == wake => waiting.remove(submission),
                _ => None,
            }
        }?;
        if !wake {
            body["content"] = agent.content.clone();
        }
        let submission = &agent.turn.hooks.submission_id;
        if !submission.is_empty() {
            body["meta"]["transcript"]["submissionIds"] = json!([submission]);
        }
        Some(agent)
    }

    fn claim_routine(&self, wake: bool, input: &TurnInput, body: &mut Value) -> Option<super::super::control::RoutineStart> {
        if wake {
            return None;
        }
        let submission = input.options.as_ref().and_then(|options| options.client_submission_id.clone()).unwrap_or_default();
        let routine = self.cell.routine_starts.lock().unwrap_or_else(|p| p.into_inner()).remove(&submission)?;
        // Parts the start took in are the same content with its files stored and placed; the fire's own still holds their bytes.
        if !(routine.content.is_array() && body["content"].is_array()) {
            body["content"] = routine.content.clone();
        }
        body["meta"]["transcript"]["submissionIds"] = json!([submission]);
        if let Some(trigger) = &routine.trigger {
            body["meta"]["transcript"]["routineTrigger"] = trigger.clone();
        }
        for (key, value) in &routine.meta {
            body["meta"]["transcript"][key] = value.clone();
        }
        if let Some(sender) = routine.sender {
            body["meta"]["transcript"]["sender"] = json!(sender);
        }
        if let Some(agent) = &routine.from_agent {
            body["meta"]["transcript"]["fromAgent"] = json!(agent);
        }
        if let Some(hop) = routine.hop {
            body["meta"]["transcript"]["hop"] = json!(hop);
        }
        if !routine.bot_chain.is_empty() {
            body["meta"]["transcript"]["botChain"] = json!(routine.bot_chain);
        }
        if let Some(room_row) = &routine.room_row {
            body["meta"]["transcript"]["roomRow"] = json!(room_row);
        }
        Some(routine)
    }

    /// A turn that does not start: its waiter hears why (never a dropped reply), and the sends that joined it hear the drop.
    /// The start's end is a busy change (`updateEntryBusy`'s `onBusyChange`): the idle clock starts over.
    pub(super) fn refuse_start(&mut self, reply: Option<Effect>, error: &CoreError) {
        if let Some(Effect::Reply { op, tx, .. }) = reply {
            self.fail_reply(op, tx, error);
        }
        self.try_unload();
    }

    /// The core stops: the turn never starts. What it would have taken from the queue is still there for the next start.
    fn refuse_at_core_stop(&mut self, reply: Option<Effect>) {
        self.pending_work = None;
        self.submitter = None;
        self.forget_retry();
        self.wake_undo_idle_waiters();
        self.refuse_start(reply, &CoreError::ThreadClosing { thread_id: self.id.clone() });
    }

    fn stamp_input_meta(&self, body: &mut Value, input: &TurnInput, submitter: Option<&Submitter>) {
        let route = super::super::live_end::route_meta(
            self.acked.header.get("provider").and_then(Value::as_str).unwrap_or_default(),
            self.acked.header.get("model").and_then(Value::as_str).unwrap_or_default(),
        );
        let workflow = self.acked.header.get("workflow");
        let route_agent = ["name", "id"]
            .into_iter()
            .find_map(|key| workflow.and_then(|w| w.get(key)).and_then(Value::as_str).filter(|name| !name.is_empty()))
            .map(|name| mixdog_js::js_trim(name).to_owned())
            .unwrap_or_default();
        if let Some(meta) = body.pointer_mut("/meta/transcript").and_then(Value::as_object_mut) {
            meta.entry("at").or_insert_with(|| json!(self.deps.clock.now_ms()));
            if let Some(submission) = submission_id(input) {
                meta.entry("clientSubmissionId").or_insert_with(|| json!(submission));
            }
            if let Some(submitter) = submitter.filter(|submitter| !submitter.device.is_empty()) {
                meta.entry("device").or_insert_with(|| json!(submitter.device));
            }
            meta.entry("attemptId").or_insert_with(|| json!(new_id()));
            for (key, value) in route {
                meta.entry(key).or_insert(value);
            }
            if !route_agent.is_empty() {
                meta.entry("agent").or_insert_with(|| json!(route_agent));
            }
            persisted_user_order(meta);
        }
    }

    fn mint_transcript_epoch(&mut self) {
        let named = self.projected.header.get("transcriptEpoch").and_then(Value::as_str).is_some();
        if !named || self.transcript_rewritten {
            self.transcript_rewritten = false;
            let mut set = serde_json::Map::new();
            set.insert("transcriptEpoch".into(), json!(new_id()));
            let meta = Record::Meta(MetaRecord { op: None, change: Slot::Inline(HeaderChange { set, ..Default::default() }) });
            self.accept_record(meta, Class::Normal, Display::None, Vec::new(), Vec::new());
        }
    }

    fn record_goal_reminder(&mut self, shown: Option<Goal>) -> Option<super::super::goal_reminder::GoalReminder> {
        let (goal_reminder, change) = super::super::goal_reminder::snapshot(
            &self.projected.header,
            shown,
            &mixdog_core_ports::ports::todo_list::list_of(&self.projected.header),
            self.deps.clock.now_ms(),
        );
        if !change.set.is_empty() || !change.unset.is_empty() {
            let meta = Record::Meta(MetaRecord { op: None, change: Slot::Inline(change) });
            self.accept_record(meta, Class::Normal, Display::None, Vec::new(), Vec::new());
        }
        goal_reminder
    }

    /// Stores who asked for the work of `turn`, and the turn whose work it goes on with, if any
    /// ([`TURN_REQUESTER`](super::super::reads::TURN_REQUESTER)).
    /// `run`: the routine whose limits the turn has.
    fn store_requester(&mut self, turn: &str, requester: &'static str, of: Option<&str>, run: Option<Value>) {
        let mut asked = json!({ "turnId": turn, "requester": requester });
        if let Some(of) = of {
            asked[super::super::reads::CONTINUES] = json!(of);
        }
        if let Some(run) = run {
            asked[pending::UNATTENDED_RUN] = run;
        }
        let mut set = serde_json::Map::new();
        set.insert(super::super::reads::TURN_REQUESTER.into(), asked);
        self.accept_header(Some(HeaderChange { set, ..Default::default() }));
    }

    /// The input row of a turn only notices started is nobody's words: whoever had read the session up to it has read it too.
    fn read_notice(&mut self, input: &Value) {
        use mixdog_agent::notice_turn::{NoticeTurn, owes_report};
        if NoticeTurn::started_by([input], owes_report(&self.projected.header)).is_some()
            && let Some(cursor) = self.read_past(1)
        {
            let set = serde_json::Map::from_iter([(super::super::thread_settings::READ_STATE.to_owned(), cursor)]);
            self.accept_header(Some(HeaderChange { set, ..Default::default() }));
        }
    }

    /// The session's read cursor moved over `rows` counted messages that hold nothing to read: what was read stays read, and
    /// what was unread stays so by as many. Nobody read anything, so its revision stays. `None` for a session nobody has read, and
    /// for one whose row lists the messages that arrived, which such rows are not.
    pub(super) fn read_past(&self, rows: u64) -> Option<Value> {
        use super::super::thread_settings;
        if mixdog_store::agent_mode::wants_incoming_tail(self.id.as_str()) {
            return None;
        }
        thread_settings::read_past(self.projected.header.get(thread_settings::READ_STATE)?.as_object()?, rows).map(Value::Object)
    }

    /// A person took part in the work of the newest admitted turn, `turn` (a typed steer it took): from now on that work, and
    /// what continues it, is the user's. Another turn's record, and a session that stored none (the user's already), are left
    /// as they are.
    pub(super) fn requested_by_user(&mut self, turn: &str) {
        let (stored, requester) = super::super::reads::turn_requester(&self.projected.header);
        if stored == Some(turn) && requester != super::super::reads::REQUESTED_BY_USER {
            let of = super::super::reads::continued_turn(&self.projected.header).map(str::to_owned);
            let run = super::super::reads::turn_run(&self.projected.header).cloned();
            self.store_requester(turn, super::super::reads::REQUESTED_BY_USER, of.as_deref(), run);
        }
    }

    fn stamp_retry(&mut self, body: &mut Value) {
        if let Some(Some(provenance)) = self.retry_provenance.take() {
            body["meta"]["provenance"] = provenance;
        }
        if let Some(prior) = self.retry_prior.take() {
            body["meta"]["transcript"]["messageId"] = json!(prior.message_id);
            body["meta"]["transcript"]["previousCompletions"] = Value::Array(prior.completions);
            for (key, value) in prior.reminders {
                body["meta"][key.as_str()] = value;
            }
            if prior.typed {
                pending::record_typed(body);
            }
        }
    }

    /// The route a turn admitted with `pick` runs on: the pick, as the turn's start switches the session to it
    /// (`apply_admitted`), else the session's own.
    fn admitted_route(&self, pick: Option<&Value>) -> serde_json::Map<String, Value> {
        use mixdog_agent::agent_tool::flow::seams::pick_route;
        use mixdog_agent::agent_tool::flow::seams::shown_route;
        pick.and_then(pick_route).unwrap_or_else(|| shown_route(&self.acked.header, Some(None)))
    }

    fn announce_turn_start(&mut self, turn: &TurnId, input_body: &Value, prompt: Option<String>, admitted_pick: Option<&Value>) {
        if let Some(run) = self.run.as_mut() {
            let body = run.journal.open(run.loop_started_at);
            let rid = run.turn.as_str().to_owned();
            self.draft_push(super::super::turn_draft::DraftWrite::Append { rid, body }, None);
        }
        let mut submission_ids: Vec<String> = input_body
            .pointer("/meta/transcript/submissionIds")
            .and_then(Value::as_array)
            .map(|ids| ids.iter().filter_map(Value::as_str).filter(|id| !id.is_empty()).map(str::to_owned).collect())
            .unwrap_or_default();
        // A drained queue entry's input row carries no `submissionIds`; its run's work still names the submission.
        for id in self.run.iter().flat_map(|run| run.work.submissions.iter()) {
            if !id.is_empty() && !submission_ids.contains(id) {
                submission_ids.push(id.clone());
            }
        }
        let taken = self.run.as_ref().map(|run| run.work.qids.clone()).unwrap_or_default();
        self.hold_taken_sends(&taken);
        let route = self.admitted_route(admitted_pick);
        let start = TurnStart { turn_id: turn.as_str().to_owned(), started_at_ms: self.deps.clock.now_ms(), submission_ids, route };
        for listener in self.cell.turn_listeners() {
            listener.turn_started(start.clone());
        }
        if let Some(prompt) = prompt {
            self.persist_prompt(prompt);
        }
    }

    /// The rows owed to the thread land before the turn takes its prompt ([`TurnStarts::before_turn`](super::super::TurnStarts)).
    pub(super) fn post_owed(&mut self, start: Box<InputStart>) {
        // A person's send that waits for this start is not held back: what is owed then follows its turn.
        let sending = start.reply.is_some() && mixdog_protocol::message_class::is_typed(&start.body);
        let owed = if sending { None } else { self.deps.turn_starts.before_turn(&self.id) };
        let Some(owed) = owed else { return self.read_reminder_goal(start) };
        let token = CancellationToken::new();
        self.owed_post = Some(token.clone());
        let jobs = self.jobs_tx.clone();
        tokio::spawn(async move {
            tokio::select! {
                () = token.cancelled() => {}
                () = owed => {}
            }
            let _ = jobs.send(JobDone::OwedPosted(start));
        });
    }

    /// Ends the wait of [`Self::post_owed`]: the start goes on to where it is refused.
    pub(super) fn end_owed_post(&mut self) {
        if let Some(token) = self.owed_post.take() {
            token.cancel();
        }
    }

    /// The start under way never runs, as [`Self::start_run_read`] and the start gate decide it, or a close waits for its end.
    pub(super) fn start_ended(&self) -> bool {
        self.deleting
            || self.cell.closed.load(SeqCst)
            || !self.closed_acks.is_empty()
            || self.core_stops()
            || self.pending_undo_blocking()
            || self.undo_abort_starting
            || self.pending_work.as_ref().is_some_and(|work| self.start_stopped(work) || self.left_queue(work))
    }

    fn start_stopped(&self, work: &WorkRef) -> bool {
        work.identities().iter().any(|identity| self.stopped_identity(identity))
    }

    pub(super) fn owed_posted(&mut self, start: Box<InputStart>) {
        if self.owed_post.take().is_some() {
            return self.read_reminder_goal(start);
        }
        if !self.deleting && !self.start_stopped(&start.work) && (self.tombstoned || self.cell.closed.load(SeqCst)) {
            self.starting = false;
            return self.refuse_at_core_stop(start.reply);
        }
        self.pending_work = None;
        self.start_run_read(*start, None);
    }

    /// `snapshotPendingGoalReminder` reads the Goal at request preparation, after the earlier Goal calls of this thread.
    fn read_reminder_goal(&mut self, start: Box<InputStart>) {
        let (goals, thread) = (self.deps.goals.clone(), self.id.clone());
        self.goal_call(Box::pin(async move {
            let goal = goals.stored_goal(&thread).await.ok().flatten();
            JobDone::ReminderGoal(start, goal)
        }));
    }

    /// [`Self::start_run_with`] once the input row's facts are read.
    pub(super) fn start_run_read(&mut self, start: InputStart, shown: Option<Goal>) {
        self.starting = false;
        // The turn takes what completions are queued at its boundaries; one left when it ends is handed on again.
        self.cell.wake_handoff.store(0, SeqCst);
        let submitter = self.submitter.take();
        // A delete closed the thread meanwhile: the turn never starts, and its waiter hears so.
        if self.deleting {
            self.pending_work = None;
            self.wake_undo_idle_waiters();
            self.refuse_start(start.reply, &CoreError::ThreadClosing { thread_id: self.id.clone() });
            return;
        }
        // An undo claimed the thread while this turn was `starting`: abort it cleanly and wake the undo.
        if self.pending_undo_blocking() || self.undo_abort_starting {
            self.undo_abort_starting = false;
            self.pending_work = None;
            self.forget_retry();
            self.wake_undo_idle_waiters();
            self.refuse_start(start.reply, &undo_cancelled());
            return;
        }
        // A Stop froze this start while its row was read: the late read finishes the cancellation and never runs the model.
        if let Some(sid) = self.stop_or_latched(&start.work) {
            self.pending_work = None;
            self.wake_undo_idle_waiters();
            return self.finish_stopped_start(start.work, start.reply, &sid);
        }
        // Queued work whose entries left the queue while its row was read (e.g. deleted or handed back) never starts.
        if self.left_queue(&start.work) {
            self.pending_work = None;
            self.forget_retry();
            self.wake_undo_idle_waiters();
            self.refuse_start(start.reply, &left_queue_refusal());
            self.start_next_queued();
            return;
        }
        // Honour `starts_gated()` if a non-undo gate (clear, compaction, move, prune, unsaved barrier) opened while reading facts.
        if self.starts_gated() {
            return self.defer_gated_start(start, submitter);
        }
        #[cfg(any(test, feature = "test-support"))]
        self.cell.start_fence("check");
        // The start gate (`StopLatches`): the run's work is registered as running under the lock a latch from outside the actor
        // takes, so a latch either came first (the start is refused here and never runs) or sees this run and aborts it through
        // the run's own cancel, created here and handed to the run below. Nothing between this point and the spawn yields.
        let turn = TurnId::from(new_id());
        let token = CancellationToken::new();
        let cancel = mixdog_agent::cancel::Cancel::from_token_with_parent_tools(&token, self.cell.parent_tools_snapshot());
        if !self.cell.stop_latches.begin(&self.id, &turn, &start.work.identities(), &cancel) {
            return match self.stop_or_latched(&start.work) {
                Some(sid) => self.finish_stopped_start(start.work, start.reply, &sid),
                None => self.refuse_at_core_stop(start.reply),
            };
        }
        #[cfg(any(test, feature = "test-support"))]
        self.cell.start_fence("gate");
        let InputStart { work, admitted_pick, input, mut body, facts, op_ref, reply, prompt, wake, agent, routine } = start;
        // Any new non-retry turn (user, agent/internal, wake, or a manually resumed Goal step)
        // supersedes a quota-stopped turn; retries finish their own resume entry via `finish_resume`.
        let is_retry = input.options.as_ref().is_some_and(|options| options.retry_failed_turn == Some(true) || options.retry_turn_id.is_some());
        if !is_retry {
            self.supersede_quota_resume();
        }
        let goal_reminder = self.record_goal_reminder(shown);
        // `bumpUsageMetricsTurnId` (`whileTurnDispatched`): the turn's usage counts under a new id.
        self.usage_incremental = false;
        let mut op_ref = op_ref;
        let value = json!({ "kind": "started", "turnId": turn });
        if let Some(op) = &mut op_ref {
            op.result = Json::try_from(value.clone()).ok();
        }
        let input_iid = mixdog_core_api::ids::ItemId::from(new_id());
        // Every turn (including a completion wake) gets its own distinct checkpoint so every
        // `turndone` independently seals and fixes its own change card. A start that names a
        // submission id uses it; any other turn (including a wake) uses its input item id.
        // Wake turns do not pre-stamp `meta.transcript.checkpointId` before `review.start`, so a
        // wake blocked before its review begins leaves no orphan `checkpointId` on its end row.
        let checkpoint = super::super::window::derive_turn_checkpoint_id(submission_id(&input), input_iid.as_str()).unwrap_or("").to_owned();
        if !wake
            && !checkpoint.is_empty()
            && let Some(meta) = body.pointer_mut("/meta/transcript").and_then(Value::as_object_mut)
        {
            meta.insert("checkpointId".into(), Value::String(checkpoint.clone()));
        }
        self.stamp_input_meta(&mut body, &input, submitter.as_ref());
        self.sync_turn_chain();
        self.mint_transcript_epoch();
        let review = super::super::turn_snapshot::TurnSnapshot::new(self.deps.turn_review.clone(), self.id.as_str(), &checkpoint);
        self.stamp_retry(&mut body);
        let input_body = body.clone();
        // A generated retry has no prompt row, but publishes busy immediately like any new attempt.
        let hold_runtime = std::mem::take(&mut self.retry_hidden);
        let hidden = hold_runtime || input_body.pointer("/meta/transcript/retryContinuation") == Some(&Value::Bool(true));
        let prompt = if hidden { None } else { prompt };
        let answer = match reply {
            Some(Effect::Reply { op, tx, .. }) => Some(Effect::Reply { op, tx, value }),
            _ => None,
        };
        let (row_effects, answer): (Vec<Effect>, _) = if hidden { (answer.into_iter().collect(), None) } else { (Vec::new(), answer) };
        let input_display = if hidden { Display::None } else { self.row_display(Some("user"), &input_body) };
        let mut input_row = input_row((&input_iid, &turn), op_ref, body, facts, &input, submitter.is_some(), hidden);
        input_row.visible &= !self.card_stands(&input_body);
        let last_model = Some(input_row.clone());
        // `applyTurnContextMeta`: the turn starts with the window figures the live provider's rows give the model now.
        let window = self.deps.route_change.turn_window(&self.projected.header);
        if !window.set.is_empty() || !window.unset.is_empty() {
            self.accept_header(Some(window));
        }
        // The input row and the turn's start are one unit, so one revision shows both (`drain.mjs` `presentBatch` then `runTurn`'s
        // `set({ busy, spinner })`, one flush): a client never holds the accepted prompt's row with the session idle. The start
        // shows once durable (its waiter hears a failure), so the row shows with it, and a refused start withdraws both.
        self.outbox.begin_unit(false);
        // The turn stores its end as a record of its own, and is marked so before a row of it is projected.
        self.starting_end = Some((turn.clone(), TurnEndForm::Display));
        // Dequeue queued work (drained user prompts and completion wakes) in the same atomic outbox unit as its
        // input row and start record, so a crash or failed write leaves it queued instead of dropping it.
        // A queued routine whose start record is gone (the thread was loaded again) runs as one from what its entry holds.
        let stored = work
            .qids
            .iter()
            .find_map(|qid| self.projected.queue.iter().find(|q| q.qid == *qid))
            .filter(|q| routine.is_none() && super::super::pending::is_routine_entry(&q.entry))
            .map(|q| q.entry.clone());
        // The wake for a run's work and the runtime's retry of a run's turn carry the run on their row, live or restored.
        let restored = match input_body["meta"]["transcript"].get(pending::UNATTENDED_RUN) {
            Some(run) => Some(restored_routine(&self.id, Some(run))),
            None => stored.as_ref().map(|entry| restored_routine(&self.id, entry.pointer("/transcriptMeta/routineTrigger"))),
        };
        let fired = || routine.as_ref()?.trigger.as_ref().map(|trigger| restored_routine(&self.id, Some(trigger)));
        let run = restored.clone().or_else(fired).map(|run| json!(mixdog_services::bots::live::UnattendedRun { kind: run.kind, name: run.name }));
        for qid in &work.qids {
            if self.projected.queue.iter().any(|q| q.qid == *qid) {
                self.accept_record(dequeue(qid), Class::Control, Display::None, Vec::new(), Vec::new());
            }
        }
        self.accept_record(Record::Item(input_row), Class::Normal, input_display, Vec::new(), row_effects);
        // `startUsageMetricsTurn` goes out with the turn's first save (the user message's), not the debounce: a process
        // killed before that save keeps neither.
        self.accept_header(super::super::usage_books::turn_started(&self.projected.header));
        // Who asked for the turn's work goes out with its start, so a reopen reads it for the turn's answer and a continuation
        // admitted after it inherits it.
        let (before, inherited) = super::super::reads::turn_requester(&self.projected.header);
        let requester = requester_of(&input_body, wake, inherited);
        // The first turn of the work; the turn itself where none before it is known.
        let first =
            continues(&input_body, wake).then(|| super::super::reads::continued_turn(&self.projected.header).or(before).unwrap_or(turn.as_str()).to_owned());
        self.store_requester(turn.as_str(), requester, first.as_deref(), run);
        self.read_notice(&input_body);
        self.goal_retried_by_user = false;
        let started = Record::Run(RunRecord {
            rid: id(turn.as_str()),
            phase: RunPhase::Started,
            attribution: None,
            attempt: None,
            end: Some(TurnEndForm::Display),
            at: Some(self.deps.clock.now_ms()),
            op: None,
            detail: None,
        });
        let mut effects = vec![Effect::InputDurable];
        effects.extend(answer);
        let (input_tx, input_rx) = watch::channel(InputState::Pending);
        // A registration for the turn's life, not a job in flight.
        let jobs = self.jobs_tx.downgrade();
        let marks = self.deps.sensitive.on_marked(
            &self.id,
            Box::new(move || {
                if let Some(jobs) = jobs.upgrade() {
                    let _ = jobs.send(JobDone::SensitiveMarked);
                }
            }),
        );
        let caller_watchdog = agent.as_ref().is_some_and(|start| start.turn.caller_watchdog);
        let (agent_turn, agent) = match agent {
            Some(start) => (Some(start.turn.clone()), Some((start.turn.hooks.on_terminal_result.clone(), start.done))),
            None => (None, None),
        };
        let notice = super::super::prompt_notice::CarriedNotice::default();
        // Where the entry keeps no selection, none: its text is not trusted.
        let mut skill_selection = stored.map(|entry| entry[super::super::pending::SKILL_SELECTION].as_str().unwrap_or_default().to_owned());
        let agent = match routine {
            Some(routine) => {
                skill_selection = routine.skill_selection;
                (routine.on_start)();
                Some((None, routine.done))
            }
            None => agent,
        };
        let unattended = (agent.is_some() && !caller_watchdog) || restored.is_some() || super::super::goal_lane::automatic(&input_body);
        let prompt_state = prompt_state(&input, submitter.as_ref(), wake);
        // The run is the busy session's running work, which a confirmed stop's abort cancels.
        let core_abort = self.abort_with_core(&cancel);
        let shown = Arc::new(watch::channel(false).0);
        #[cfg(any(test, feature = "test-support"))]
        self.ledger(format!("run:admitted:{}", work.id));
        self.reset_wake_state();
        self.deps.builtin_skills.refresh();
        self.agent_idle_at = None;
        let started_at = self.deps.clock.now_ms();
        let opening = self.turn_loop.is_none();
        let loop_started_at = self.join_loop(&turn, started_at);
        self.run = Some(RunSlot {
            journal: Default::default(),
            prompt: prompt_state.clone(),
            turn: turn.clone(),
            work,
            injected: Vec::new(),
            sends: Vec::new(),
            stop: None,
            interrupt_end: None,
            provider: self.acked.header.get("provider").and_then(Value::as_str).unwrap_or_default().to_owned(),
            route_meta: super::super::live_end::route_meta(
                self.acked.header.get("provider").and_then(Value::as_str).unwrap_or_default(),
                self.acked.header.get("model").and_then(Value::as_str).unwrap_or_default(),
            ),
            input_item: input_iid.clone(),
            automatic: super::super::goal_lane::automatic(&input_body),
            // Such a turn of a session that owes a report is one only check-ins started.
            check_in: mixdog_agent::notice_turn::NoticeTurn::started_by([&input_body], true).is_some(),
            wake,
            hidden: hold_runtime,
            tool_calls: 0,
            cancel: cancel.clone(),
            token: token.clone(),
            input: input_tx,
            start_failed: false,
            goal_reminder: goal_reminder.as_ref().map(|reminder| reminder.revision),
            notice: notice.clone(),
            agent,
            joined: Vec::new(),
            _marks: marks,
            last_model,
            typed_input: None,
            before_compaction: None,
            started_at,
            loop_started_at,
            paused: Default::default(),
            transcript: input_body.pointer("/meta/transcript").cloned().unwrap_or(Value::Null),
            review: review.clone(),
            live: super::super::live_end::LiveCounts::requested(started_at),
            verb: super::super::live_end::done_verb(self.turns_closed),
            live_call: super::super::live_call::LiveCall::requested(started_at),
            live_output: Default::default(),
            tokens_at_start: self.stats.tokens(),
            speed_at_start: self.stats.speed_sums(),
            shown: shown.clone(),
            _core_abort: core_abort,
        });
        mixdog_rt::uses::task_started(turn.as_str(), first, &checkpoint);
        self.sync_wake_pending();
        // `onGoalTurnStarted`: the turn takes the Goal's open clock segment.
        let (goals, thread) = (self.deps.goals.clone(), self.id.clone());
        self.goal_call(Box::pin(async move { JobDone::GoalSeen(goals.turn_started(&thread).await.ok()) }));
        // `heavyRuntimeWarmupArm()` (`turn-open.mjs:22`): the runtime's first turn arms the warm;
        // `setActiveTurnCount(+1)` wakes the parked warmups.
        self.turn_prewarm_armed = !std::mem::replace(&mut self.first_turn_prewarm_done, true);
        self.deps.code_graph_prewarm.wake();
        // A worker starts no sub-agents of its own.
        if !super::super::close::is_worker(&self.acked.header) {
            self.deps.deletion.agent_turn_under_way(self.id.as_str());
        }
        // `beginBrowserTurn`: the browser host keeps the session's pages out of reclaim while the turn is live.
        self.deps.snapshots.turn_begun(&self.id);
        self.cell.publish_run(Some(Arc::new(ActiveRun {
            turn: turn.clone(),
            cancel: cancel.clone(),
            steers: Default::default(),
            prompt: prompt_state,
            unsaved_messages: Default::default(),
            signals: Arc::default(),
            admitted_pick: admitted_pick.clone(),
            pick_taken: Default::default(),
        })));
        self.cell.note_route();
        // Told once the run reads as running: whoever finds the turn counted on its row finds it running, so no
        // listing takes the row for the settled outcome of a turn that has only begun.
        self.deps.turn_starts.turn_started(&self.id, &turn);
        // After both: a close's hide of this session is conditional on the run and the release that just changed.
        super::super::archive_trees::restore_at_turn_start(&self.deps, &self.id, &self.projected.header);
        self.accept_record(started, Class::Control, Display::None, Vec::new(), effects);
        // A loop the turn opened shows behind the start that makes the session busy: no runtime of it reads idle with the row.
        if opening {
            let holds = self.loop_holds();
            self.write_loop(Some(&holds));
        }
        self.starting_end = None;
        self.outbox.end_unit();
        // The running turn's loop start, the one its end is stamped with ([`super::super::turn_loop`]), beside the spinner's own start.
        if let Some(started_at) = self.run.as_ref().map(|run| run.loop_started_at) {
            self.patch_spinner([(super::super::turn_loop::LOOP_STARTED_AT, json!(started_at))]);
        }
        self.announce_turn_start(&turn, &input_body, prompt, admitted_pick.as_ref());
        self.spawn_turn_run(TurnLaunch {
            turn,
            admitted_pick,
            input,
            input_iid,
            input_body,
            input_rx,
            token,
            cancel,
            shown,
            review,
            agent_turn,
            skill_selection,
            goal_reminder,
            notice,
            unattended,
            restored_routine: restored,
        });
    }

    /// A start a gate closed on while its row was read waits in `deferred_start`, with its agent or routine start parked for
    /// its submission, until the gate opens.
    fn defer_gated_start(&mut self, start: InputStart, submitter: Option<Submitter>) {
        let InputStart { work, admitted_pick, input, body, op_ref, reply, prompt, wake, agent, routine, .. } = start;
        if let Some(agent) = agent {
            let sub = agent.turn.hooks.submission_id.clone();
            self.cell.agent_starts.lock().unwrap_or_else(|p| p.into_inner()).insert(sub, agent);
        }
        if let Some(routine) = routine
            && let Some(sub) = input.options.as_ref().and_then(|o| o.client_submission_id.clone())
        {
            self.cell.routine_starts.lock().unwrap_or_else(|p| p.into_inner()).insert(sub, routine);
        }
        if admitted_pick.is_some() {
            self.admitted_pick = Some((work.id.clone(), admitted_pick));
        }
        self.submitter = submitter;
        self.pending_work = None;
        let unsaved = self.outbox.has_unsaved();
        self.retry_due = unsaved;
        self.deferred_start = Some(DeferredStart { input, body, op_ref, reply, prompt, wake, retried: unsaved, work });
        self.wake_undo_idle_waiters();
    }

    /// Wires `RunPort`, workspace admission, `RunStart`, and `TurnTask` for an admitted turn and spawns `session-run`.
    fn spawn_turn_run(&mut self, launch: TurnLaunch) {
        let TurnLaunch {
            turn,
            admitted_pick,
            input,
            input_iid,
            input_body,
            input_rx,
            token,
            cancel,
            shown,
            review,
            agent_turn,
            skill_selection,
            goal_reminder,
            notice,
            unattended,
            restored_routine,
        } = launch;
        // `noteTurnForCacheWarm` (`ask-session.mjs:313`) runs in the run's task, below.
        let model_context = ModelContext {
            store: self.deps.store.clone(),
            sensitive: self.deps.sensitive.clone(),
            lanes: self.deps.lanes,
            thread: self.id.clone(),
            input: input_iid.clone(),
        };
        let warm = super::super::turn_warm::WarmNote {
            port: self.deps.warm.clone(),
            thread: self.id.clone(),
            input: super::super::turn_warm::warm_input(input.options.as_ref(), &input_body),
            ready: input_rx.clone(),
            context: model_context.clone(),
            cancel: token.clone(),
        };
        // The run's handle for a replay's settled signal, given to the port before the run is spawned (its tools' waits count on it).
        #[cfg(feature = "replay-settled")]
        let replay_run = mixdog_ai::transport::replay_bytes::Run::default();
        let port = RunPort {
            thread: self.id.clone(),
            turn: turn.clone(),
            tx: self.ch.prod_tx.clone(),
            input: input_rx,
            cancel: token.clone(),
            ctl: self.cell.ctl_tx.clone(),
            provider: self.acked.header.get(PROVIDER_STATE).and_then(|state| serde_json::from_value(state.clone()).ok()),
            call_epoch: self.call_epoch.clone(),
            disk_full: self.disk_full.clone(),
            meters: self.deps.compaction.clone(),
            meters_provider: {
                let cell = self.cell.clone();
                Arc::new(move || cell.header.load().get("provider").and_then(Value::as_str).unwrap_or_default().to_owned())
            },
            shown,
            titles: self.deps.titles.clone(),
            signals: self.cell.run.load_full().map(|active| active.signals.clone()).unwrap_or_default(),
            prompt: self.run.as_ref().expect("the admitted turn's run").prompt.clone(),
            #[cfg(feature = "replay-settled")]
            replay_run: replay_run.clone(),
        };
        // A session takes moved settings gates at its next turn start (today's
        // `stageToolAvailability`).
        self.refresh_surface();
        // `admitTurnWorkspace` follows the session's live cwd, the one its header carries. The admitted turn then passes the
        // workspace gate (`prepareTurnWorkspace`) with its submission id and `promptContentText(prompt)`; `turn/start` carries
        // no `confirmLarge`.
        let admission = {
            let (admission, thread, token) = (self.deps.turn_admission.clone(), self.id.clone(), token.clone());
            let cell = self.cell.clone();
            let cwd: super::super::worktree::Cwd = Arc::new(move || cell.header.load().get("cwd").and_then(Value::as_str).unwrap_or_default().to_owned());
            let start = super::super::worktree::TurnStart {
                submission_id: submission_id(&input).unwrap_or_default().to_owned(),
                prompt: super::super::pending::content_text(input_body.get("content").unwrap_or(&Value::Null)),
                confirm_large: false,
            };
            async move {
                let admitted = admission.admit(thread.as_str(), cwd, &token).await?;
                admission.prepare(thread.as_str(), start, &token).await?;
                Ok::<_, mixdog_scm::error::ScmFailure>(admitted)
            }
        };
        let mut run_header = Header::clone(&self.acked.header);
        match admitted_pick {
            Some(pick) => {
                run_header.insert("pendingRoute".into(), pick);
            }
            None => {
                run_header.shift_remove("pendingRoute");
            }
        }
        let future = self.deps.runs.start(RunStart {
            prefix_guard: self.prefix_guard.clone(),
            cache_tail: self.deps.cache_tail.clone(),
            agent_turn,
            lifecycle: self.deps.lifecycle.clone(),
            skill_selection,
            goal_reminder,
            notice,
            unattended,
            restored_routine,
            verb: super::super::live_end::done_verb(self.turns_closed),
            thread: self.id.clone(),
            turn: turn.clone(),
            input,
            input_item: input_iid.clone(),
            input_body,
            header: run_header,
            port,
            context: model_context,
            surface: self.surface.subscribe(),
            progress: self.cell.progress.clone(),
            turn_messages: self.cell.turn_messages.clone(),
            cancel: token,
            signal: cancel.clone(),
            review: review.clone(),
            transcripts: self.deps.transcripts.clone(),
        });
        let ctl = self.cell.ctl_tx.clone();
        let task = TurnTask {
            warm,
            hooks: self.deps.lifecycle.clone(),
            thread: self.id.clone(),
            header: self.acked.header.clone(),
            review,
            cancel: cancel.clone(),
            ctl,
            inbox: self.ch.inbox.clone(),
            turn,
        };
        let run = task.run(admission, future);
        // A replay's settled signal counts the turn busy until it ends, except while it waits on the model or the user.
        #[cfg(feature = "replay-settled")]
        let run = mixdog_ai::transport::replay_bytes::in_run_as(replay_run, run);
        mixdog_rt::spawn("session-run", TaskClass::Work, run);
    }
}
