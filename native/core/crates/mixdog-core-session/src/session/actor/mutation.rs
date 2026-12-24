//! Client mutations: header writes, op calls, turn start planning, queue delete, rewind, clear, name, boundary and room rows.

use super::*;

/// The waiter of a retry with an op of its own that joins a pending send ([`Submissions::join`]): the answer the send gets
/// settles the retry's op on the actor before it reaches the retry.
fn joined_waiter(jobs: mpsc::UnboundedSender<JobDone>, req: CoreRequest, tx: Waiter) -> Waiter {
    let (joined, answered) = oneshot::channel();
    tokio::spawn(async move {
        let answer = match answered.await {
            Ok(Ok(Reply::Value(value))) => Some(Ok(value)),
            Ok(Err(error)) => Some(Err(error)),
            Ok(Ok(_)) | Err(_) => None,
        };
        // An actor that is gone answers nothing more: the retry hears the send's answer itself.
        if let Err(mpsc::error::SendError(JobDone::SubmissionJoined { tx, answer: Some(answer), .. })) =
            jobs.send(JobDone::SubmissionJoined { req, tx, answer })
        {
            let _ = tx.send(answer.map(Reply::Value));
        }
    });
    joined
}

/// A title the user gives (a rename, or a new task's draft name) as stored, or why it is refused. The checks in the order Node
/// ran them: `sessionDisplayName` (IPC / remote method), then the host's, then the runtime's.
pub(in crate::session) fn user_title(raw: &str) -> Result<String, CoreError> {
    let refuse = |text: &str| mixdog_core_base::support::failed("thread", text);
    let shown = mixdog_js::js_trim(raw);
    if shown.is_empty() || shown.encode_utf16().count() > 1_024 || shown.chars().any(|c| c <= '\u{1f}' || c == '\u{7f}') {
        return Err(refuse(TITLE_INVALID));
    }
    let title = super::super::session_title::normalize_title(raw);
    if title.is_empty() {
        return Err(refuse(SESSION_TITLE_INVALID));
    }
    Ok(title)
}

/// A name the user gave, with the keys Node's `updateSessionManualTitle` writes (`session-crud.mjs`): no generated, model or
/// retired-home title replaces it.
pub(in crate::session) fn user_titled_keys(set: &mut serde_json::Map<String, Value>, title: String, now: i64) {
    set.insert("title".into(), Value::String(title));
    set.insert("titleLocked".into(), Value::Bool(true));
    set.insert("titleSource".into(), Value::String("user".to_owned()));
    set.insert("titleUpdatedAt".into(), json!(now));
}

/// The header keys a request's `unset` names (none when absent or `null`).
fn unset_keys(params: &Value) -> Result<Vec<String>, CoreError> {
    match params.get("unset") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(value) => serde_json::from_value(value.clone()).map_err(|_| invalid("unset", "a list of header keys")),
    }
}

/// When a plan's request is answered.
#[derive(Clone, Copy)]
enum Answered {
    /// Once its record is released: a failed save answers the failure.
    Released,
    /// Once released, durable or held ([`Effect::Kept`]).
    Kept,
    /// At its record's journal barrier alone ([`Effect::Stored`]).
    Stored,
}

impl SessionActor {
    /// `Inbox::UpdateHeader`: the change is computed here, from a copy of the header as projected
    /// (the actor is the header's only writer), and written as one `meta` record, answered once
    /// durable. A change that sets and unsets nothing writes nothing. `update` is synchronous and
    /// pure by contract (`HeaderUpdates`).
    pub(super) fn update_header(&mut self, update: mixdog_core_ports::ports::threads::HeaderUpdate, tx: Waiter) {
        if !self.outbox.has_room(Class::Normal) {
            let _ = tx.send(Err(CoreError::WindowFull { thread_id: self.id.clone() }));
            return;
        }
        let header = self.projected.header.clone();
        let change = update(&header);
        self.write_header_change(change, tx);
    }

    /// `Inbox::UpdateHeaderAwaiting`: as [`Self::update_header`], over a step that awaits its outside reads here.
    pub(super) async fn update_header_awaiting(&mut self, update: AwaitingHeaderUpdate, tx: Waiter) {
        if !self.outbox.has_room(Class::Normal) {
            let _ = tx.send(Err(CoreError::WindowFull { thread_id: self.id.clone() }));
            return;
        }
        let header = Header::clone(&self.projected.header);
        let change = update(header).await;
        // `updateSessionRoute`: a route move is written once its new figures are read ([`Self::start_route_move`]).
        let unset: Vec<&str> = change.unset.iter().map(String::as_str).collect();
        if self.run.is_none()
            && let Some(next) = self.window_move_of(Some(&change.set), &unset)
        {
            self.start_route_move(MoveApply::Change { change, tx }, next);
            return;
        }
        self.write_header_change(change, tx);
    }

    pub(super) fn write_header_change(&mut self, change: mixdog_store::schema::record::HeaderChange, tx: Waiter) {
        if change.set.is_empty() && change.unset.is_empty() {
            let _ = tx.send(Ok(Reply::Value(json!({}))));
            return;
        }
        let record = Record::Meta(MetaRecord { op: None, change: Slot::Inline(change) });
        let plan =
            Plan { kind: PlanKind::Records(vec![(record, Class::Normal, Display::None, Vec::new())], Vec::new()), value: json!({}), after: None, prompt: None };
        self.apply_plan(plan, None, tx);
    }

    /// `Inbox::StoredPatch`: a `thread/header/patch` whose caller counts it only once its own record is committed (a
    /// worker release). The whole rule of such an operation is here.
    ///
    /// The journal comes first: the change names the log it was decided for (`incarnation`), and a thread whose log is
    /// another one takes nothing of it and answers nothing it remembers of the operation, a cached success included.
    /// Then, by `attempt`:
    /// - a first submission is applied, under its precondition (`expect`: the header values it was decided on); one
    ///   that does not hold fails it, as does a change that would be dropped, so no `Ok` stands for a change that
    ///   was not made;
    /// - a replay is answered by the operation's committed record: this actor's own memory of it while it has one,
    ///   else the journal's record of that operation, with the same method and parameters ([`Self::look_up_stored`]).
    ///   A fence, or a record of other parameters under the id, is a refusal. It is applied, as a first submission
    ///   is, only when the journal is known to hold no record of it;
    /// - a settle is answered the same way and applies nothing.
    ///
    /// While the log holds an append of unknown outcome nothing of this can be told: the answer is
    /// `StorageIndeterminate`, and the caller settles the log first ([`Ctl::Reconcile`]).
    pub(super) fn stored_patch(&mut self, req: CoreRequest, tx: Waiter, attempt: mixdog_core_ports::ports::threads::Attempt) {
        use mixdog_core_ports::ports::threads::Attempt;
        let Some(op) = req.op.clone() else {
            let _ = tx.send(Err(CoreError::OpIdRequired));
            return;
        };
        let decided = req.params.get("incarnation").and_then(Value::as_str).unwrap_or_default();
        if decided != self.log_id {
            let precondition = mixdog_core_api::error::Precondition::Revision { expected: decided.into(), actual: self.log_id.as_str().into() };
            let _ = tx.send(Err(CoreError::PreconditionFailed { precondition }));
            return;
        }
        // The shutdown began: what reaches the actor from here is not applied, so nothing submitted before it can
        // still be written once the thread's stop was asked.
        if self.shutting_down {
            let _ = tx.send(Err(CoreError::CapabilityUnavailable { capability: "session".into(), detail: "the session is shutting down".into() }));
            return;
        }
        if attempt != Attempt::First && (self.indeterminate || !self.save_risk.unknown.is_empty()) {
            let _ = tx.send(Err(CoreError::StorageIndeterminate { scope: "thread".into() }));
            return;
        }
        let digest = ops::replay_key(&req);
        match attempt {
            Attempt::First => {
                if let Admit::New(tx) = self.ops.admit(&op, &digest, tx) {
                    self.apply_stored(req, tx);
                }
            }
            Attempt::Replay => {
                if let Admit::New(tx) = self.ops.admit(&op, &digest, tx) {
                    self.look_up_stored(req, tx, attempt);
                }
            }
            Attempt::Settle => {
                if let Some(tx) = self.ops.settle(&op, &digest, tx) {
                    self.look_up_stored(req, tx, attempt);
                }
            }
        }
    }

    fn apply_stored(&mut self, req: CoreRequest, tx: Waiter) {
        self.storing = true;
        let applied = self.mutation(req, tx);
        self.storing = false;
        if let Err((error, tx)) = applied {
            let _ = tx.send(Err(error));
        }
    }

    /// The journal's record of the stored patch's operation, which this actor does not remember (it was loaded since,
    /// or never had it): read before the inbox is taken again, so nothing is applied between the question and its
    /// answer ([`super::super::seams::ThreadStore::committed_op`]).
    fn look_up_stored(&mut self, req: CoreRequest, tx: Waiter, attempt: mixdog_core_ports::ports::threads::Attempt) {
        self.submission_lookup = Some(req.params.clone());
        let (store, thread, jobs) = (self.deps.store.clone(), self.id.clone(), self.jobs_tx.clone());
        let op = req.op.as_ref().map(|op| op.as_str().to_owned()).unwrap_or_default();
        mixdog_core_base::support::lane_job(
            self.deps.lanes.io,
            "stored-patch-record",
            // Never cancelled: the patch waits on this answer, and the actor holds its inbox until it comes.
            &CancellationToken::new(),
            move |lane| store.committed_op(lane, &thread, &op),
            move |found| {
                let found = found.and_then(|found| found);
                let _ = jobs.send(JobDone::StoredLooked { req, tx, attempt, found });
            },
        );
    }

    pub(super) fn stored_looked(
        &mut self,
        req: CoreRequest,
        tx: Waiter,
        attempt: mixdog_core_ports::ports::threads::Attempt,
        found: Result<Option<super::super::seams::StoredOp>, CoreError>,
    ) {
        use mixdog_core_ports::ports::threads::Attempt;
        use mixdog_store::schema::record::OpState;
        self.submission_lookup = None;
        let op = req.op.clone().expect("a stored patch has an op");
        let admitted = attempt == Attempt::Replay;
        let answer = match found {
            // The record cannot be read for: neither committed nor absent.
            Err(error) => Err(CoreError::StorageIndeterminate { scope: format!("thread-op: {error:?}").into() }),
            Ok(Some(stored)) if stored.state == OpState::Fenced => Err(CoreError::OpFenced { op_id: op.clone() }),
            Ok(Some(stored)) if stored.state != OpState::Applied || stored.method != req.method.as_str() || stored.digest != ops::digest(&req.params) => {
                Err(CoreError::OpIdConflict { op_id: op.clone() })
            }
            Ok(Some(stored)) => Ok(stored.result.unwrap_or_else(|| json!({}))),
            Ok(None) if attempt == Attempt::Settle => Ok(json!({ "absent": true })),
            Ok(None) => return self.apply_stored(req, tx),
        };
        match answer {
            Ok(value) => {
                if admitted {
                    self.ops.applied(&op, &value);
                }
                let _ = tx.send(Ok(Reply::Value(value)));
            }
            Err(error) => {
                if admitted {
                    self.ops.failed(&op, &error);
                }
                let _ = tx.send(Err(error));
            }
        }
    }

    /// The thread scope's op store (P §9.2): `Await` answers once a running execution of the op
    /// has settled; `Record` appends an `op` record (rejection, fence, external state), answered
    /// once durable.
    pub(super) fn op_call(&mut self, call: super::super::thread_ops::OpCall, tx: Waiter) {
        use super::super::thread_ops::OpCall;
        match call {
            OpCall::Await(op) => {
                if let Some(tx) = self.ops.wait_for(&op, tx) {
                    let _ = tx.send(Ok(Reply::Value(Value::Null)));
                }
            }
            OpCall::Record { op, state, detail } => {
                if !self.outbox.has_room(Class::Normal) {
                    let _ = tx.send(Err(CoreError::WindowFull { thread_id: self.id.clone() }));
                    return;
                }
                if state == mixdog_store::schema::record::OpState::Fenced
                    && let Err(error) = self.ops.fence(&OpId::from(op.id.as_str().to_owned()))
                {
                    let _ = tx.send(Err(error));
                    return;
                }
                let record =
                    Record::Op(mixdog_store::schema::record::OpRecord { op: *op, state, at: self.deps.clock.now_ms(), detail: detail.map(Slot::Inline) });
                let plan = Plan {
                    kind: PlanKind::Records(vec![(record, Class::Normal, Display::None, Vec::new())], Vec::new()),
                    value: json!({}),
                    after: None,
                    prompt: None,
                };
                self.apply_plan(plan, None, tx);
            }
        }
    }

    pub(super) fn op_ref(&self, req: &CoreRequest, result: Option<&Value>) -> Result<Option<OpRef>, CoreError> {
        let Some(op) = &req.op else {
            return Ok(None);
        };
        Ok(Some(OpRef {
            id: text(op.as_str(), "opId")?,
            method: text(req.method.as_str(), "method")?,
            digest: Digest::try_from(ops::digest(&req.params)).expect("digest is well formed"),
            audience: Some(Digest::try_from(mixdog_core_base::ops::replay_audience(&req.ctx).as_str().to_owned()).expect("audience digest is well formed")),
            result: result.and_then(|value| Json::try_from(value.clone()).ok()),
        }))
    }

    /// C2 mutations of a thread (P §7.2): each answers once its records are durable.
    pub(super) fn mutation(&mut self, req: CoreRequest, tx: Waiter) -> Result<(), (CoreError, Waiter)> {
        let fail = |error: CoreError, tx: Waiter, ops: &mut OpTable| {
            if let Some(op) = &req.op {
                ops.failed(op, &error);
            }
            Err((error, tx))
        };
        // `turn/takeover` is decided whole in one step, and writes on the control reserve as a Stop does.
        if req.method.as_str() == "turn/takeover" {
            if self.pending_undo_blocking() {
                return fail(undo_pending(), tx, &mut self.ops);
            }
            self.take_over(req, tx);
            return Ok(());
        }
        if !self.outbox.has_room(Class::Normal) {
            let error = CoreError::WindowFull { thread_id: self.id.clone() };
            return fail(error, tx, &mut self.ops);
        }
        // `afterCompaction`: a clear, rewind or compaction waits for the scheduled compaction. A turn
        // is admitted at once (`submitToSession` answers `true`) and queued; its ask waits on the gate.
        if let Some(after) = &mut self.after_compaction
            && matches!(req.method.as_str(), "thread/clear" | "thread/rewind" | "thread/compact/start")
        {
            after.waiting.push(Waiting::Request(req, tx));
            #[cfg(any(test, feature = "test-support"))]
            self.cell.gate_holds.fetch_add(1, SeqCst);
            return Ok(());
        }
        // The `/goal` route (`goalControl`): the Goal runtime answers; no record of its own.
        if matches!(req.method.as_str(), "thread/goal/set" | "thread/goal/clear" | "thread/goal/control") {
            let request = match super::super::goal_lane::control_request(req.method.as_str(), &req.params) {
                Ok(request) => request,
                Err(error) => return fail(error, tx, &mut self.ops),
            };
            let (goals, thread, op) = (self.deps.goals.clone(), self.id.clone(), req.op.clone());
            self.goal_call(Box::pin(async move {
                let result = goals.goal_control(&thread, request).await;
                JobDone::GoalControlled { op, tx, result }
            }));
            return Ok(());
        }
        // `thread/roomView/set {roomView}`: the room runner's activity with no row of its own (a speaker starts, the supervisor
        // is choosing, an approval comes or goes, a turn ends with no row). It takes its turn in this queue, behind the room's
        // earlier posts, so a view can never be published ahead of a row it follows.
        if req.method.as_str() == "thread/roomView/set" {
            let changed =
                if matches!(req.ctx.caller, Caller::Connection(_)) { Err(invalid("method", "an internal method")) } else { self.room_view_change(&req.params) };
            return match changed {
                Ok(change) => {
                    if let Some(change) = change {
                        self.accept_view(change, Vec::new());
                    }
                    let _ = tx.send(Ok(Reply::Value(json!({}))));
                    Ok(())
                }
                Err(error) => fail(error, tx, &mut self.ops),
            };
        }
        if super::super::turn_ops::is_actor_method(req.method.as_str()) {
            return self.turn_op(req, tx);
        }
        // A conditional header patch (`expect`): the read-modify-write of a caller that computed
        // its change from the header, decided here against the header as projected.
        if req.method.as_str() == "thread/header/patch" {
            let superseded = |actual: &str| {
                let expected = "the header the change was decided on".into();
                CoreError::PreconditionFailed { precondition: mixdog_core_api::error::Precondition::Revision { expected, actual: actual.into() } }
            };
            // A patch fenced on where the thread stands (an owner close's stamp for an idle thread, `whileIdle`; a
            // job's cancel for the turn it submitted, `whileTurn`): decided here, where the thread's turns start and
            // end, so it lands on a thread that stands elsewhere in no order of the two.
            let at_work = self.run.is_some() || self.starting || self.deferred_start.is_some() || self.queue_holds_work();
            let moved = match req.params.get("whileTurn").and_then(Value::as_str) {
                Some(turn) => self.run.as_ref().is_none_or(|run| run.turn.as_str() != turn),
                None => req.params.get("whileIdle") == Some(&Value::Bool(true)) && at_work,
            };
            if moved {
                let _ = tx.send(Ok(Reply::Value(json!({ "moved": true }))));
                return Ok(());
            }
            if let Some(current) = self.header_conflict(&req.params) {
                // A stored patch that is not applied is not answered `Ok`: a reply carrying `conflict` is no receipt.
                if self.storing {
                    return fail(superseded("the header holds another value"), tx, &mut self.ops);
                }
                let _ = tx.send(Ok(Reply::Value(json!({ "conflict": current }))));
                return Ok(());
            }
            // A save issued for an ownership generation (`saveSessionAsync(session, { expectedGeneration })`): dropped
            // when the header it would land on is past that generation (`_dropsAgainst`, `store.mjs:149-153`).
            let expected = req.params.get("expectedGeneration").and_then(Value::as_f64);
            if super::super::close::drops_against(&self.projected.header, expected) {
                if self.storing {
                    return fail(superseded("the session is past the generation the change was issued for"), tx, &mut self.ops);
                }
                let _ = tx.send(Ok(Reply::Value(json!({ "dropped": true }))));
                return Ok(());
            }
        }
        // `restoreQueued` of an entry that is not queued (it started, or was taken) answers
        // `count: 0` and the composer's own text, not an error.
        if req.method.as_str() == "thread/queue/delete" {
            if self.pending_undo_blocking() {
                return fail(undo_pending(), tx, &mut self.ops);
            }
            if let Some(reply) = self.restore_miss(&req) {
                self.answer_op(&req, tx, reply);
                return Ok(());
            }
        }
        // A retried submission joins the original (`drain-enqueue.mjs:37`): an idempotent success, not a second prompt. Its
        // receipt is the first committed acceptance of the id: the actor's own, a pending send's answer (joined, success or
        // failure), else the store's index, read before anything after it is taken in.
        let tx = if req.method.as_str() == "turn/start"
            && let Ok(params) = parse::<TurnStartParams>(&req.params, "TurnStartParams")
            && shows_text(&params.input)
            && let Some(id) = submission_id(&params.input).map(str::to_owned)
        {
            if let Some(answer) = self.submissions.answers.get(&id).cloned() {
                self.answer_op(&req, tx, answer);
                return Ok(());
            }
            let jobs = &self.jobs_tx;
            let joined = |waiter: Waiter| if req.op.is_some() { joined_waiter(jobs.clone(), req.clone(), waiter) } else { waiter };
            let Some(tx) = self.submissions.join(&id, tx, joined) else { return Ok(()) };
            if self.submission_looked.as_deref() != Some(id.as_str()) {
                self.look_up_submission(id, req, tx);
                return Ok(());
            }
            self.submissions.admit(&id, tx, self.jobs_tx.downgrade())
        } else {
            tx
        };
        let result = match req.method.as_str() {
            "turn/start" => self.turn_start(&req),
            "thread/queue/delete" => self.queue_delete(&req),
            "thread/rewind" => self.rewind(&req),
            "thread/clear" => self.clear(&req),
            "thread/name/set" => self.name_set(&req),
            "thread/header/patch" => self.header_patch(&req),
            "thread/boundary/record" => self.boundary_record(&req),
            "thread/reactions/apply" => self.reactions_apply(&req),
            "thread/roomRows/commit" => self.room_rows_commit(&req),
            "thread/inheritedContext/commit" => self.inherited_context_commit(&req),
            _ => Err(invalid("method", "a session-actor method")),
        };
        // Node's own header changes and `inheritFrom`'s carried rows (`target.messages.push`) mutate the session in memory and
        // never refuse on a failed save; a client's change answers the failure. The rows of a room post or an import are kept
        // by the store for the next write, and their request hears the failure. A lifecycle
        // write (a close's tombstone, a generation bump) is Node's durable lifecycle barrier (`session-close.mjs:138`), whose failure its caller hears.
        let lifecycle = req.params.get("set").and_then(Value::as_object).is_some_and(|set| set.contains_key("closed") || set.contains_key("generation"));
        // A patch its caller counts only once stored (a worker release) is answered by its own record's barrier.
        let stored = self.storing;
        let kept = req.op.is_none()
            && !stored
            && !lifecycle
            && !matches!(req.ctx.caller, Caller::Connection(_))
            // The removal of a refused carry's own mark hears its failure and is tried again: a held one would leave the heir marked
            // (the mark is this core's, Node has none) until some later write.
            && req.ctx.caller != Caller::Internal("inheritance-unmark")
            && (req.method.as_str() == "thread/header/patch" || (req.method.as_str() == "thread/roomRows/commit" && req.ctx.caller == Caller::Internal("inheritance")));
        match result {
            Ok(plan) => {
                // The plan's records are one unit, written together. Rows stored as a conversation (an inheritance, a room
                // post, an import) are kept for the next write when theirs fails, as Node's recorder keeps them.
                self.outbox.begin_unit(req.method.as_str() == "thread/roomRows/commit" && !kept);
                let answered = if stored {
                    Answered::Stored
                } else if kept {
                    Answered::Kept
                } else {
                    Answered::Released
                };
                self.apply_plan_answered(plan, req.op.clone(), tx, answered);
                if req.method.as_str() == "thread/inheritedContext/commit" {
                    // The calls it brought stand at the count kept, so the compaction that takes them counts past them.
                    self.calls_entered = true;
                }
                if req.method.as_str() == "thread/header/patch" {
                    let mut keys: Vec<String> =
                        req.params.get("expect").and_then(Value::as_object).map(|expect| expect.keys().cloned().collect()).unwrap_or_default();
                    if req.params.get("expectedGeneration").and_then(Value::as_f64).is_some() {
                        keys.extend(["generation".to_owned(), "closed".to_owned()]);
                    }
                    if !keys.is_empty()
                        && let Some(entry) = self.outbox.last_mut()
                    {
                        entry.effects.push(Effect::Decided(keys));
                    }
                }
                self.outbox.end_unit();
                Ok(())
            }
            Err(error) => fail(error, tx, &mut self.ops),
        }
    }

    /// A request answered here rather than by a plan of its own (a hand-back that found nothing queued, a send a receipt
    /// answers): its receipt is stored under its operation as a plan's is, so the op settles with the answer its caller gets
    /// and a repeat or `op/status` reads it back, in this process or after a restart. A request without an op is answered at once.
    pub(super) fn answer_op(&mut self, req: &CoreRequest, tx: Waiter, value: Value) {
        use mixdog_store::schema::record::OpRecord;
        use mixdog_store::schema::record::OpState;
        match self.op_ref(req, Some(&value)) {
            Ok(None) => drop(tx.send(Ok(Reply::Value(value)))),
            Ok(Some(op_ref)) => {
                let record = Record::Op(OpRecord { op: op_ref, state: OpState::Applied, at: self.deps.clock.now_ms(), detail: None });
                self.accept_record(record, Class::Normal, Display::None, Vec::new(), vec![Effect::Reply { op: req.op.clone(), tx: Some(tx), value }]);
            }
            Err(error) => self.fail_op(req, tx, error),
        }
    }

    pub(super) fn fail_op(&mut self, req: &CoreRequest, tx: Waiter, error: CoreError) {
        if let Some(op) = &req.op {
            self.ops.failed(op, &error);
        }
        let _ = tx.send(Err(error));
    }

    /// The answer of the pending send a retry with an op of its own joined ([`JobDone::SubmissionJoined`]).
    pub(super) fn submission_joined(&mut self, req: CoreRequest, tx: Waiter, answer: Option<Result<Value, CoreError>>) {
        match answer {
            Some(Ok(value)) => self.answer_op(&req, tx, value),
            Some(Err(error)) => self.fail_op(&req, tx, error),
            // The send's waiter was dropped: the retry hears the drop, as the send's caller does.
            None => {
                if let Some(op) = &req.op {
                    self.ops.failed(op, &CoreError::ThreadClosing { thread_id: self.id.clone() });
                }
            }
        }
    }

    fn apply_plan(&mut self, plan: Plan, op: Option<OpId>, tx: Waiter) {
        self.apply_plan_answered(plan, op, tx, Answered::Released);
    }

    fn apply_plan_answered(&mut self, plan: Plan, op: Option<OpId>, tx: Waiter, answered: Answered) {
        let reply = match answered {
            Answered::Released => Effect::Reply { op, tx: Some(tx), value: plan.value },
            Answered::Kept => Effect::Kept { tx: Some(tx), value: plan.value },
            Answered::Stored => Effect::Stored { op, tx: Some(tx), value: plan.value },
        };
        match plan.kind {
            PlanKind::StartRun(input, originals_missing, op_ref, typed) => {
                self.start_run(input, originals_missing, op_ref, Some(reply), plan.prompt, typed);
            }
            PlanKind::StartWake(batch, op_ref, submission) => self.start_completion(batch, op_ref, Some(reply), Some(submission)),
            PlanKind::Records(records, extra) => self.apply_records(records, extra, reply, plan.after, plan.prompt, None),
            PlanKind::Removal(records, extra, removed) => self.apply_records(records, extra, reply, plan.after, plan.prompt, Some(&removed)),
        }
    }

    /// A plan's records, then the open loop as the turns it removes leave it ([`Self::remove_turns_loop`]), then its view changes.
    fn apply_records(
        &mut self,
        records: Vec<(Record, Class, Display, Vec<Note>)>,
        extra: Vec<Change>,
        reply: Effect,
        after: Option<bool>,
        prompt: Option<String>,
        removed: Option<&Removed>,
    ) {
        let last = records.len().saturating_sub(1);
        let mut reply = Some(reply);
        for (index, (record, class, display, notes)) in records.into_iter().enumerate() {
            let mut effects = Vec::new();
            if index == last {
                effects.extend(reply.take());
                effects.extend(after.map(|publish| Effect::RecomputePrompts { publish }));
            }
            self.accept_record(record, class, display, notes, effects);
        }
        if let Some(removed) = removed {
            self.remove_turns_loop(&|turn| removed.takes(turn));
        }
        for change in extra {
            self.accept_view(change, Vec::new());
        }
        if let Some(prompt) = prompt {
            self.persist_prompt(prompt);
        }
    }

    pub(super) fn turn_start(&mut self, req: &CoreRequest) -> Result<Plan, CoreError> {
        if self.pending_undo_blocking() {
            return Err(undo_pending());
        }
        let mut params: TurnStartParams = parse(&req.params, "TurnStartParams")?;
        mixdog_app_protocol::boundary::validate::normalize::turn_input(&mut params.input);
        // An owner's retry of a submission a user Stop froze is not a new user action: it never runs that work again.
        if let Some(submission) = submission_id(&params.input)
            && self.stopped_identity(&mixdog_store::work_stops::submission(submission))
        {
            return Err(coded("session", TURN_STOPPED, "This message was stopped; send it again to run it."));
        }
        let user_prompt = matches!(req.ctx.caller, Caller::Connection(_)).then(|| display_text(&params.input));
        if user_prompt.is_some() && params.input.options.as_ref().is_some_and(|o| o.context.is_some() || o.attachment_sizes.is_some() || o.queue_only.is_some())
        {
            return Err(invalid("input.options", "context, attachmentSizes and queueOnly are host-only options"));
        }
        // `submission` (`submission.mjs:10`): a prompt that shows nothing is not a submission. Node answers `false`
        // before the session is touched; the wire answers a refusal with this code.
        if user_prompt.is_some() && !shows_text(&params.input) {
            return Err(coded("session", SUBMIT_REFUSED, "The message is empty."));
        }
        // A deleted bot's chat is kept to read, never to talk to (`submitToSession` asks `sessionMetadata.isRetired`: the
        // retirement stamp, `retiredAt` here).
        if self.projected.header.get("retiredAt").and_then(Value::as_f64).is_some_and(|at| at > 0.0) {
            return Err(coded("session", SUBMIT_REFUSED, "This bot was deleted."));
        }
        // The core holds new turn starts (`hold{on}`): Node's work gate refuses a client's send (`callRefusal`: `HOLD_ALLOWED_CALLS` lets
        // only reads, stops and answers through; `routes.mjs:168-172`, 503), so nothing is queued under a hold. An in-core start waited
        // the hold out before it was admitted (`SessionHandle::turn_start`, Node's `daemonWorkGate.deferring`), so one the hold
        // reached since starts, as Node's admitted start counts as running work. Once the drain commit dropped the hold, a start is
        // refused as admission refuses one.
        match self.core_hold() {
            StartHold::Closed(drain_reason) => return Err(CoreError::ServerShuttingDown { drain_reason }),
            StartHold::Held if matches!(req.ctx.caller, Caller::Connection(_)) => {
                return Err(mixdog_core_base::support::failed("session", turn_ops::HOLD_REFUSAL));
            }
            StartHold::Held | StartHold::Open => {}
        }
        self.clear_settled_pending_undo(&req.ctx.caller);
        // The device that sent a user prompt rides it (`transcriptMeta.device`, stamped by the host in Node).
        let submitter = match req.ctx.caller {
            Caller::Connection(connection) => Some(Submitter {
                device: self.deps.devices.describe(connection).device,
                restorable: params.input.options.as_ref().and_then(|options| options.kickoff) != Some(true),
            }),
            _ => None,
        };
        // A person's own submission, from a client's composer: no sender inside the core (a room, a `session` tool, a schedule,
        // a worker), and no runtime's kickoff a client sends.
        let typed = matches!(req.ctx.caller, Caller::Connection(_)) && params.input.options.as_ref().and_then(|options| options.kickoff) != Some(true);
        if user_prompt.is_some() {
            // `cancelQuotaResumeOnUserInput`: new user input supersedes the stopped turn.
            self.supersede_quota_resume();
            self.archive_goal_on_user_input();
            // The user's new turn starts the quiet check-ins of the session's background shells over from the shortest wait.
            self.deps.wakes.user_prompt(&self.id);
        }
        // A turn starting or still settling, or the scheduled compaction's gate, holds the
        // next one back: it is queued and starts after. A previous turn that is not saved yet holds it too, but as a
        // start that waits for the save ([`Self::start_run_with`]), not as a queued prompt.
        // The originals the acceptance found missing (`SessionHandle::turn_start`): a message built now drops them; a queued
        // entry keeps the submission as it was sent and records them beside it.
        let missing = super::super::staged_originals::missing_of(&req.params);
        // The message of an accepted takeover is the next turn: a submission arriving before it started queues behind it.
        let reserved = self.reserved_successor().is_some();
        let idle = !self.turn_busy() && !self.compaction_held() && !self.compacting() && self.clear_holds == 0 && !self.move_held() && !reserved;
        // A worker's wake (`TurnKind::Wake`) runs on the completions queued for it, never on its empty prompt, and only now: a turn
        // that runs or holds the session takes them itself.
        if user_prompt.is_none()
            && let Some(submission) = submission_id(&params.input).filter(|submission| self.waiting_wake(Some(submission)))
        {
            self.cell.wake_handoff.store(0, SeqCst);
            let batch = self.impending_wake_batch();
            if !idle || batch.is_empty() {
                return Err(coded("session", WAKE_TAKEN, "Another turn of the agent session takes the completions this wake was for."));
            }
            let (op_ref, submission) = (self.op_ref(req, None)?, submission.to_owned());
            return Ok(Plan { kind: PlanKind::StartWake(batch, op_ref, submission), value: json!({ "kind": "started" }), after: None, prompt: None });
        }
        if idle {
            if params.input.options.as_ref().is_some_and(|options| options.queue_only == Some(true)) {
                return Err(coded("session", mixdog_protocol::thread::QUEUE_ONLY_IDLE, "The session has no running turn to queue behind."));
            }
            let value = json!({ "kind": "started" });
            let op_ref = self.op_ref(req, None)?;
            self.submitter = submitter;
            let originals_missing = super::super::staged_originals::drop_missing(&mut params.input, &missing);
            if typed {
                self.deps.turn_starts.person_typed(&self.id);
            }
            return Ok(Plan { kind: PlanKind::StartRun(params.input, originals_missing, op_ref, typed), value, after: None, prompt: user_prompt });
        }
        let qid = new_id();
        let value = json!({ "kind": "queued", "queuedId": qid });
        let mut entry = self.queue_entry(&params.input);
        // The entry's `transcriptMeta` (`pending-messages`; read by `mergeSteeringMetadata`,
        // `steering.mjs:62`): the hop and bot chain a host submitter gave this submission. Only a
        // host submission has them (`SubmitOptions` refuses `hop`), registered under its id.
        let host_meta = params.input.options.as_ref().and_then(|o| o.client_submission_id.as_deref()).and_then(|submission| {
            let starts = self.cell.routine_starts.lock().unwrap_or_else(|p| p.into_inner());
            let start = starts.get(submission)?;
            let mut meta = start.meta.clone();
            if let Some(sender) = start.sender {
                meta.entry("sender").or_insert_with(|| json!(sender));
            }
            if let Some(agent) = &start.from_agent {
                meta.entry("fromAgent").or_insert_with(|| json!(agent));
            }
            if let Some(hop) = start.hop {
                meta.insert("hop".into(), json!(hop));
            }
            if !start.bot_chain.is_empty() {
                meta.insert("botChain".into(), json!(start.bot_chain));
            }
            (!meta.is_empty()).then_some(Value::Object(meta))
        });
        if let Some(meta) = host_meta {
            entry["transcriptMeta"] = meta;
        }
        super::super::staged_originals::record_missing(&mut entry, &missing);
        super::super::pending::record_wait(&mut entry, super::super::pending::waited_route(&req.params).as_ref());
        if let Some(submitter) = &submitter {
            with_submitter(&mut entry, submitter);
        }
        if typed {
            entry[mixdog_agent::message_row::TYPED] = json!(true);
        }
        entry["queuedAtOrdinal"] = json!(self.acked_end);
        if let Some(run) = &self.run {
            entry["queuedDuringTurn"] = json!(run.turn.as_str());
        }
        let record = Record::Queue(QueueRecord {
            qid: id(&qid),
            action: QueueAction::Enqueue,
            reason: None,
            op: self.op_ref(req, Some(&value))?,
            entry: Some(Slot::Inline(entry.clone())),
        });
        let display = Display::Queued(self.deps.transcript.queued(&qid, &entry));
        let records = vec![(record, Class::Normal, display, Vec::new())];
        // New input deliverable to the running turn ends its passive `task wait` / shell hold;
        // `later` prompts wait for the turn to end.
        if within_priority(&entry, Priority::Next) && !self.waits_for_route(&entry, self.projected.queue.len()) {
            self.deps.wakes.user_input(&self.id);
        }
        if typed {
            self.deps.turn_starts.person_typed(&self.id);
        }
        Ok(Plan { kind: PlanKind::Records(records, Vec::new()), value, after: None, prompt: user_prompt })
    }

    /// A submission as the queue entry it waits as (`entry-shape.mjs`), before what its submitter adds.
    fn queue_entry(&self, input: &TurnInput) -> Value {
        let mut entry = json!({
            "message": input.prompt,
            "enqueuedAt": self.deps.clock.now_ms(),
        });
        if let Some(options) = &input.options {
            // The entry's priority is its own top-level field, as Node's queue entries carry it
            // (`within_priority`); the options keep the rest.
            let mut options = options.clone();
            options.queue_only = None;
            if let Some(priority) = options.priority.take() {
                entry["priority"] = serde_json::to_value(priority).expect("protocol types serialize");
            }
            // Likewise the follow-up's `context` (`entry-shape.mjs:32`); the drain gives it back to the turn it starts.
            if let Some(context) = options.context.take() {
                entry["context"] = Value::String(context);
            }
            entry["options"] = serde_json::to_value(&options).expect("protocol types serialize");
        }
        // `defaultQueuePriority` (`queue-helpers.mjs:28`): a user prompt that names none queues at `next`.
        if entry.get("priority").is_none() {
            entry["priority"] = json!("next");
        }
        entry
    }

    /// Queued entries available for untargeted restore (excluding entries reserved in-flight or
    /// marked delivery-uncertain by a durable dispatch intent).
    fn deletable_queue(&self) -> Vec<super::super::state::Queued> {
        self.projected
            .queue
            .iter()
            .filter(|q| !self.sending_steers.contains_key(&q.qid) && !super::super::control::is_delivery_uncertain(&q.entry))
            .cloned()
            .collect()
    }

    /// Queued entries available when the user explicitly names a `queued_id` to remove or restore:
    /// allows removing held unknown-outcome entries once no longer in-flight while still excluding
    /// in-flight or unheld uncertain entries.
    fn deletable_queue_for(&self, named: bool) -> Vec<super::super::state::Queued> {
        if !named {
            return self.deletable_queue();
        }
        self.projected
            .queue
            .iter()
            .filter(|q| {
                !self.sending_steers.contains_key(&q.qid)
                    && (!super::super::control::is_delivery_uncertain(&q.entry) || super::super::control::is_held_by_stop(&q.entry))
            })
            .cloned()
            .collect()
    }

    /// The `restoreQueued` reply of a hand-back whose entry is not in the queue; `None` for any
    /// other request (a malformed one fails in [`Self::queue_delete`]).
    fn restore_miss(&self, req: &CoreRequest) -> Option<Value> {
        let params: ThreadQueueDeleteParams = parse(&req.params, "ThreadQueueDeleteParams").ok()?;
        let deletable = self.deletable_queue_for(params.queued_id.is_some());
        let taken = restore_taken(&deletable, params.queued_id.as_ref().map(QueuedId::as_str));
        (params.restore && taken.is_empty()).then(|| restored_reply(&[], params.current_text.as_deref()))
    }

    fn queue_delete(&mut self, req: &CoreRequest) -> Result<Plan, CoreError> {
        if self.pending_undo_blocking() {
            return Err(undo_pending());
        }
        let params: ThreadQueueDeleteParams = parse(&req.params, "ThreadQueueDeleteParams")?;
        // A hand-back without an id takes every queued entry back, as `restoreQueued('', '')` does; a delete
        // names its entry.
        let wanted = match (&params.queued_id, params.restore) {
            (Some(qid), _) => Some(qid.as_str()),
            (None, true) => None,
            (None, false) => return Err(invalid("queuedId", "a queued entry id")),
        };
        let deletable = self.deletable_queue_for(wanted.is_some());
        let queued = restore_taken(&deletable, wanted);
        if queued.is_empty() {
            let queued_id = params.queued_id.clone().ok_or_else(|| invalid("queuedId", "a queued entry id"))?;
            return Err(CoreError::QueuedEntryNotFound { thread_id: self.id.clone(), queued_id });
        }
        let taken: Vec<Taken> = queued.iter().map(Taken::of).collect();
        // A hand-back answers Node's `restoreQueued` reply; a plain delete answers `{}`.
        let value = if params.restore { restored_reply(&taken, params.current_text.as_deref()) } else { json!({}) };
        let mut records = Vec::new();
        for (index, entry) in queued.iter().enumerate() {
            // The op's result rides the first record only.
            let op = if index == 0 { self.op_ref(req, Some(&value))? } else { None };
            let record =
                Record::Queue(QueueRecord { qid: id(&entry.qid), action: QueueAction::Dequeue, reason: Some(DequeueReason::Cancelled), op, entry: None });
            records.push((record, Class::Normal, Display::None, Vec::new()));
        }
        let mut extra = Vec::new();
        if params.restore {
            let device = match req.ctx.caller {
                Caller::Connection(connection) => self.deps.devices.describe(connection).device,
                Caller::Internal(name) => name.to_owned(),
            };
            let present = |text: &&String| !mixdog_js::js_trim(text).is_empty();
            let text = taken.iter().map(|entry| &entry.text).filter(present).cloned().collect::<Vec<_>>().join("\n");
            extra.push(Change::Section(Section::PromptRestore(Some(prompt_restore(submissions_of(&queued), text, device, self.deps.clock.now_ms())))));
            extra.extend(taken.into_iter().map(|entry| Change::PromptWithout(entry.text)));
        }
        Ok(Plan { kind: PlanKind::Records(records, extra), value, after: None, prompt: None })
    }

    pub(super) fn history_reset(&self, reason: HistoryResetReason, from: Option<mixdog_core_api::ids::ItemId>) -> Note {
        Note::new(
            "thread/historyReset",
            &ThreadHistoryResetParams {
                thread_id: self.id.clone(),
                reason,
                // A rewind target is inside the window, so the rows older than the window
                // stay; a clear starts an empty lineage.
                has_older: reason == HistoryResetReason::Rewind && self.acked.has_older,
                from_item_id: from,
            },
        )
    }

    /// One `meta` record setting the keys of `set` that differ from the header, or `None` when all agree.
    fn header_set_change(&self, set: serde_json::Map<String, Value>) -> Option<Record> {
        let set: serde_json::Map<String, Value> = set.into_iter().filter(|(key, value)| self.projected.header.get(key) != Some(value)).collect();
        (!set.is_empty()).then(|| Record::Meta(MetaRecord { op: None, change: Slot::Inline(HeaderChange { set, ..Default::default() }) }))
    }

    /// `stampTurnHop` / `raiseTurnHop` set `session.turnHop` and `session.turnBotChain`, which the session's
    /// next save writes: the turn's hop and bot chain, as the in-memory turn state holds them now.
    pub(super) fn sync_turn_chain(&mut self) {
        let mut set = serde_json::Map::new();
        set.insert("turnHop".into(), json!(self.cell.turn_chain.hop()));
        set.insert("turnBotChain".into(), json!(self.cell.turn_chain.bots()));
        if let Some(record) = self.header_set_change(set) {
            self.accept_record(record, Class::Normal, Display::None, Vec::new(), Vec::new());
        }
    }

    /// The `meta` record that makes the header's `providerState` `state` (`None` deletes the
    /// key), or `None` when it already is.
    pub(super) fn provider_state_change(&self, state: Option<Value>) -> Option<Record> {
        if self.projected.header.get(PROVIDER_STATE) == state.as_ref() {
            return None;
        }
        let mut change = HeaderChange::default();
        match state {
            Some(state) => {
                change.set.insert(PROVIDER_STATE.into(), state);
            }
            None => change.unset.push(PROVIDER_STATE.into()),
        }
        Some(Record::Meta(MetaRecord { op: None, change: Slot::Inline(change) }))
    }

    /// The `meta` record that takes the external agent's session out of the header, or `None` when it holds none.
    pub(super) fn agent_session_reset(&self) -> Option<Record> {
        let key = crate::session::turn_ops::AGENT_SESSION;
        self.projected
            .header
            .contains_key(key)
            .then(|| Record::Meta(MetaRecord { op: None, change: Slot::Inline(HeaderChange { unset: vec![key.into()], ..Default::default() }) }))
    }

    /// What [`Inbox::ForkPlan`] answers.
    pub(super) fn fork_plan(&self, idle: bool) -> Result<ForkSource, CoreError> {
        // The fork is a conversation of its own: the external agent's session, any pending undo and the open turn loop stay the
        // source's.
        let mut header = Header::clone(&self.acked.header);
        header.shift_remove(crate::session::turn_ops::AGENT_SESSION);
        header.shift_remove(super::super::undo::PENDING_UNDO_KEY);
        header.shift_remove(super::super::undo::RETAINED_UNDO_KEY);
        header.shift_remove(super::super::turn_loop::HEADER_KEY);
        self.history_revision(idle).map(|revision| ForkSource {
            revision,
            header,
            active_input: self.run.as_ref().map(|run| run.input_item.clone()),
            cut: None,
            _hold: None,
        })
    }

    /// The idle plan of a clear the gate held, answered at its release: no turn starts until its hold is dropped.
    pub(super) fn held_plan(&mut self) -> Result<ForkSource, CoreError> {
        let plan = self.fork_plan(true)?;
        self.clear_holds += 1;
        Ok(ForkSource { _hold: Some(ClearHold(self.jobs_tx.clone())), ..plan })
    }

    pub(super) fn history_revision(&self, idle: bool) -> Result<HistoryRevision, CoreError> {
        if idle && self.pending_undo_blocking() {
            return Err(undo_pending());
        }
        if idle && (self.run.is_some() || self.starting || self.carrying()) {
            return Err(CoreError::PreconditionFailed {
                precondition: mixdog_core_api::error::Precondition::Revision { expected: "idle".into(), actual: "running".into() },
            });
        }
        if self.has_unsaved_history() {
            return Err(history_conflict());
        }
        Ok(HistoryRevision { log_id: self.log_id.clone(), end: self.acked_end, revision: self.acked.history_rev })
    }

    pub(super) fn before_rewind(&self, cut: usize) -> Option<mixdog_core_api::ids::ItemId> {
        let previous = self.acked.window.get(cut.checked_sub(1)?)?;
        Some(match previous.item.as_ref() {
            ThreadItem::UserMessage { client_submission_id: Some(id), .. } if !id.is_empty() => mixdog_core_api::ids::ItemId::from(id.as_str()),
            item => item.id().clone(),
        })
    }

    /// Today's `rewindToItem`: the target is a user row; it and everything after it leave the
    /// lineage, and its text goes back to the composer (and out of the Up-arrow list).
    pub(super) fn rewind(&mut self, req: &CoreRequest) -> Result<Plan, CoreError> {
        self.disarm_idle_prep();
        if self.pending_undo_blocking() {
            return Err(undo_pending());
        }
        self.clear_settled_pending_undo_force();
        let _: ThreadRewindParams = parse(&req.params, "ThreadRewindParams")?;
        self.history_revision(true)?;
        // The target as the stored history resolved it (the handle's read, however old the prompt), valid for the
        // revision it was read at.
        let target = req.params.get("target").filter(|target| target.is_object()).ok_or_else(|| invalid("target", "a stored rewind target"))?;
        if target.get("revision").and_then(Value::as_u64) != Some(self.acked.history_rev) {
            return Err(history_conflict());
        }
        let ordinal = target.get("ordinal").and_then(Value::as_u64).ok_or_else(|| invalid("target", "a stored rewind target"))?;
        let text = target.get("text").and_then(Value::as_str).unwrap_or_default().to_owned();
        let previous = target.get("previous").and_then(Value::as_str).map(mixdog_core_api::ids::ItemId::from);
        // What the whole lineage loses, not what of it is in view.
        let value = json!({ "text": text, "removed": target.get("removed"), "messages": target.get("messages") });
        let record = Record::Rewind(RewindRecord { to_ordinal: ordinal, reason: RewindReason::Rewind, op: self.op_ref(req, Some(&value))? });
        // The turns it takes, the stored history's beyond the rows in view included: every cleanup of what a turn leaves goes by
        // these (its cards, the user's invocations of skills, the loop it opened).
        let mut taken = self.turns_from(ordinal);
        taken.extend(target.get("turns").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned));
        let cut = |turn: Option<&str>| turn.is_some_and(|turn| taken.contains(turn));
        let cards = self.owner_opens_after_rewind(ordinal, &cut);
        self.transcript_rewritten = true;
        // The saved request carried the truncated transcript (`session-crud.mjs:475`).
        self.deps.side.forget(&self.id, crate::session::turn_ops::SideEnd::Transcript);
        let note = self.history_reset(HistoryResetReason::Rewind, previous);
        let mut records = vec![(record, Class::Normal, Display::None, vec![note])];
        // The provider continuation is keyed on the truncated prefix (`session-crud.mjs:473`).
        if let Some(reset) = self.provider_state_change(None) {
            records.push((reset, Class::Normal, Display::None, Vec::new()));
        }
        // An external agent's session still holds the turns that were removed.
        if let Some(reset) = self.agent_session_reset() {
            records.push((reset, Class::Normal, Display::None, Vec::new()));
        }
        records.extend(cards.into_iter().map(|(record, display)| (record, Class::Normal, display, Vec::new())));
        let extra = vec![Change::PromptWithout(text)];
        let grants = self.skill_grants_after_rewind(&cut);
        records.extend(grants.map(|record| (record, Class::Normal, Display::None, Vec::new())));
        Ok(Plan { kind: PlanKind::Removal(records, extra, Removed::Turns(taken)), value, after: Some(false), prompt: None })
    }

    pub(super) fn clear(&mut self, req: &CoreRequest) -> Result<Plan, CoreError> {
        if self.pending_undo_blocking() {
            return Err(undo_pending());
        }
        self.clear_settled_pending_undo_force();
        let _: ThreadOpParams = parse(&req.params, "ThreadOpParams")?;
        let value = json!({});
        let to_ordinal = self.acked.lineage_start;
        let record = Record::Rewind(RewindRecord { to_ordinal, reason: RewindReason::Clear, op: self.op_ref(req, Some(&value))? });
        self.transcript_rewritten = true;
        // The saved request carried the cleared transcript (`session-crud.mjs:345`).
        self.deps.side.forget(&self.id, crate::session::turn_ops::SideEnd::Transcript);
        let note = self.history_reset(HistoryResetReason::Clear, None);
        let mut records = vec![(record, Class::Normal, Display::None, vec![note])];
        // A cleared session starts without provider state (`session-crud.mjs:137`), and with its
        // environment reset (`resetSessionBp3Environment`), in one header change.
        let mut change = self.deps.route_change.environment_reset(&self.projected.header);
        // An external agent's session still holds the cleared conversation; the cards of work it launched go with it (the
        // copy a clear keeps records them), and so do the user's invocations of skills reserved for them.
        for key in [
            PROVIDER_STATE,
            crate::session::turn_ops::AGENT_SESSION,
            crate::session::owner_opens::VISUAL_OPENS_KEY,
            crate::session::skill_grants::USER_INVOKED_KEY,
        ] {
            if self.projected.header.contains_key(key) {
                change.set.shift_remove(key);
                if !change.unset.iter().any(|unset| unset == key) {
                    change.unset.push(key.into());
                }
            }
        }
        // The clear's own facts (`clearSessionMessages`, `session-crud.mjs`): its stage and when it happened. The
        // session-life mark reads `lastClearAt` (`sessionLifeMark`), so what was granted to the cleared conversation
        // ends with it.
        let now = self.deps.clock.now_ms();
        let mut compaction =
            change.set.get("compaction").or_else(|| self.projected.header.get("compaction")).and_then(Value::as_object).cloned().unwrap_or_default();
        compaction.insert("lastStage".into(), json!("auto_clear"));
        compaction.insert("lastCheckedAt".into(), json!(now));
        compaction.insert("lastClearAt".into(), json!(now));
        compaction.insert("lastClearCompactError".into(), Value::Null);
        change.set.insert("compaction".into(), Value::Object(compaction));
        change.unset.retain(|key| key != "compaction");
        let reset = Record::Meta(MetaRecord { op: None, change: Slot::Inline(change) });
        records.push((reset, Class::Normal, Display::None, Vec::new()));
        // `supersedeQuotaResume`: a cleared session's wait goes.
        self.supersede_quota_resume();
        // A cleared session starts with no toasts (`emptySessionPatch`), and none of the old ones expires (`beginTuiReset`, `session-reset.mjs:50`).
        self.cancel_toast_timers();
        let extra = vec![Change::Section(Section::Toasts(Vec::new())), Change::Section(Section::ActiveTools(None))];
        // Every turn goes, those older than the window in view included.
        Ok(Plan { kind: PlanKind::Removal(records, extra, Removed::All), value, after: Some(true), prompt: None })
    }

    fn name_set(&mut self, req: &CoreRequest) -> Result<Plan, CoreError> {
        let params: ThreadNameSetParams = parse(&req.params, "ThreadNameSetParams")?;
        // `updateSessionManualTitle` (`session-crud.mjs:103-115`) writes nothing and answers `false` for a closed session, a
        // title that is empty once normalized, and the title the user already gave; the desktop host turns that `false` into
        // `Session is not available.` (`session-host-lifecycle.ts:228`), the text the window shows.
        let refuse = |text: &str| mixdog_core_base::support::failed("thread", text);
        let title = user_title(&params.title)?;
        let header = &self.projected.header;
        let user_titled = header.get("title").and_then(Value::as_str) == Some(title.as_str())
            && header.get("titleLocked") == Some(&Value::Bool(true))
            && header.get("titleSource").and_then(Value::as_str) == Some("user");
        if header.get("closed") == Some(&Value::Bool(true)) || user_titled {
            return Err(refuse(SESSION_NOT_AVAILABLE));
        }
        let value = json!({});
        let mut set = serde_json::Map::new();
        user_titled_keys(&mut set, title, self.deps.clock.now_ms());
        let record = Record::Meta(MetaRecord { op: self.op_ref(req, Some(&value))?, change: Slot::Inline(HeaderChange { set, ..Default::default() }) });
        Ok(Plan { kind: PlanKind::Records(vec![(record, Class::Normal, Display::None, Vec::new())], Vec::new()), value, after: None, prompt: None })
    }

    /// After every step: what an archive preparation of this thread judged (its activity, favorite and tree links, its turn,
    /// queue and approvals) moved, so a preparation holding it is void ([`super::super::archive_trees::RetentionMark::moved`]).
    pub(super) fn note_retention_facts(&mut self) {
        let header = self.cell.header.load();
        let facts = super::super::archive_trees::RetentionFacts {
            activity: super::super::sub_agent_retention::activity_at(&header),
            favorite: header.get("favoriteAt").cloned(),
            owner: header.get("ownerSessionId").cloned(),
            parent: header.get("parentSessionId").cloned(),
            busy: self.turn_busy() || self.turn_pending() || self.compactions > 0,
            queued: self.queue_holds_work(),
            approvals: !self.projected.approvals.is_empty(),
        };
        // The first step only records them: the thread's open or create answers after it, so no preparation held it before.
        if let Some(seen) = self.retention_seen.replace(facts.clone())
            && seen != facts
        {
            self.cell.retention.moved();
        }
    }

    /// The projected values of the keys a patch expects (`expect`: key to the value it was
    /// computed from, `null` for absent) when any of them has moved; `None` when the patch
    /// stands. A patch without `expect` always stands.
    fn header_conflict(&self, params: &Value) -> Option<Value> {
        let expect = params.get("expect")?.as_object()?;
        let current: serde_json::Map<String, Value> =
            expect.keys().map(|key| (key.clone(), self.projected.header.get(key).cloned().unwrap_or(Value::Null))).collect();
        (current != *expect).then_some(Value::Object(current))
    }

    /// `thread/header/patch {set, unset}`: the core's own header writes (held routes, worker
    /// rows), one `meta` record answered once durable. Internal callers only: a connection
    /// never writes header keys directly.
    pub(super) fn header_patch(&mut self, req: &CoreRequest) -> Result<Plan, CoreError> {
        if matches!(req.ctx.caller, Caller::Connection(_)) {
            return Err(invalid("method", "an internal method"));
        }
        let set = match req.params.get("set") {
            None | Some(Value::Null) => serde_json::Map::new(),
            Some(Value::Object(set)) => set.clone(),
            Some(_) => return Err(invalid("set", "an object of header keys")),
        };
        let unset = unset_keys(&req.params)?;
        let value = json!({});
        let record = Record::Meta(MetaRecord { op: self.op_ref(req, Some(&value))?, change: Slot::Inline(HeaderChange { set, unset, ..Default::default() }) });
        Ok(Plan { kind: PlanKind::Records(vec![(record, Class::Normal, Display::None, Vec::new())], Vec::new()), value, after: None, prompt: None })
    }

    /// `thread/boundary/record {anchor, entry, turn?, item?}`: a display-only model-switch
    /// boundary on an already stored row (option (a): no stored row is rewritten), answered once
    /// durable. `item` is the row it shows after the anchor's (`live_model_switch`). Internal
    /// callers only.
    fn boundary_record(&mut self, req: &CoreRequest) -> Result<Plan, CoreError> {
        if matches!(req.ctx.caller, Caller::Connection(_)) {
            return Err(invalid("method", "an internal method"));
        }
        let anchor: Anchor = req
            .params
            .get("anchor")
            .and_then(|anchor| serde_json::from_value(anchor.clone()).ok())
            .ok_or_else(|| invalid("anchor", "{iid, ordinal} of a stored row"))?;
        if anchor.ordinal >= self.acked_end {
            return Err(invalid("anchor", "a row stored before the boundary"));
        }
        let entry: ModelSwitchEntry =
            req.params.get("entry").and_then(|entry| serde_json::from_value(entry.clone()).ok()).ok_or_else(|| invalid("entry", "{provider, modelId, at}"))?;
        let item = match req.params.get("item") {
            None | Some(Value::Null) => None,
            Some(item) => Some(serde_json::from_value::<ThreadItem>(item.clone()).map_err(|_| invalid("item", "a thread item"))?),
        };
        let turn = TurnId::from(req.params.get("turn").and_then(Value::as_str).unwrap_or_default());
        let notes = item
            .iter()
            .map(|item| {
                Note::new(
                    "item/completed",
                    &ItemNotificationParams { thread_id: self.id.clone(), turn_id: turn.clone(), item: item.clone(), room_view: None, texts: Vec::new() },
                )
            })
            .collect();
        let display = match item {
            Some(item) => Display::Items(vec![Shown::Item(item)]),
            None => Display::None,
        };
        let value = json!({});
        let record = Record::ModelSwitch(ModelSwitchRecord { anchor, op: self.op_ref(req, Some(&value))?, entry: Slot::Inline(entry) });
        Ok(Plan { kind: PlanKind::Records(vec![(record, Class::Normal, display, notes)], Vec::new()), value, after: None, prompt: None })
    }

    /// `thread/reactions/apply {iid, refs, body, turn, items}`: a bot's reaction stored on a
    /// user message, as an amend of that row's body (`meta.transcript.reactions`); `items` are the
    /// row's items re-shown with it, merged into the view and published as `item/completed`.
    /// Internal callers only (the handle's `thread/reactions/set` computes the body).
    fn reactions_apply(&mut self, req: &CoreRequest) -> Result<Plan, CoreError> {
        if matches!(req.ctx.caller, Caller::Connection(_)) {
            return Err(invalid("method", "an internal method"));
        }
        let field = |name: &str| req.params.get(name).cloned().unwrap_or(Value::Null);
        let iid = text(req.params.get("iid").and_then(Value::as_str).unwrap_or_default(), "iid")?;
        let refs: Refs = serde_json::from_value(field("refs")).map_err(|_| invalid("refs", "the row's blob digests"))?;
        let body = field("body");
        if !body.is_object() {
            return Err(invalid("body", "the amended message"));
        }
        let items: Vec<ThreadItem> = serde_json::from_value(field("items")).map_err(|_| invalid("items", "the row's thread items"))?;
        let turn = TurnId::from(req.params.get("turn").and_then(Value::as_str).unwrap_or_default());
        // A positioned subscription that holds the record is sent it as its page reads once the amend is stored
        // (`units.rs`): these notes carry it no row.
        let notes = items
            .iter()
            .map(|item| {
                Note::new(
                    "item/completed",
                    &ItemNotificationParams { thread_id: self.id.clone(), turn_id: turn.clone(), item: item.clone(), room_view: None, texts: Vec::new() },
                )
            })
            .collect();
        let display = Display::Items(items.into_iter().map(Shown::Update).collect());
        let value = json!({});
        let record = Record::Amend(AmendRecord { iid, op: self.op_ref(req, Some(&value))?, refs, body: Slot::Inline(body) });
        Ok(Plan { kind: PlanKind::Records(vec![(record, Class::Normal, display, notes)], Vec::new()), value, after: None, prompt: None })
    }

    /// `thread/roomRows/commit {messages}`: a room post's new rows (the handle's
    /// `thread/roomRows/append` drops the ones already held), each a model row of no turn shown
    /// live as it lands, then `updatedAt`; answers `{added}` once durable. Internal callers
    /// only.
    fn room_rows_commit(&mut self, req: &CoreRequest) -> Result<Plan, CoreError> {
        if matches!(req.ctx.caller, Caller::Connection(_)) {
            return Err(invalid("method", "an internal method"));
        }
        // An inheritance is decided on an heir that is empty and idle, and its rows are fitted (a compactor pass of seconds)
        // before they come here: a heir that runs a turn now, or took a conversation row since (the user's send, another
        // carry), takes none of them, and the carry hears why.
        if let Some(seen) = req.params.get("conversationRows").and_then(Value::as_u64)
            && (self.turn_busy() || self.conversation_rows != seen)
        {
            return Err(mixdog_core_base::support::failed("inheritance", super::super::inheritance::HELD_CONVERSATION));
        }
        // Each row as the handle read its facts: `{body, visible, prompt}`.
        let rows = req.params.get("rows").and_then(Value::as_array).cloned().unwrap_or_default();
        let mut records = Vec::with_capacity(rows.len() + 1);
        // The highest count a call among the rows entered its own session at ([`Self::calls_copied`]).
        let mut copied_epoch = 0;
        for mut row in rows {
            let body = row.get_mut("body").map(Value::take).unwrap_or(Value::Null);
            for call in body.get("toolCalls").and_then(Value::as_array).into_iter().flatten() {
                let id = call.get("id").and_then(Value::as_str).unwrap_or_default();
                copied_epoch = copied_epoch.max(mixdog_protocol::tool_call_ids::epoch_of(id));
            }
            let role = body.get("role").and_then(Value::as_str).map(|role| text(role, "role")).transpose()?;
            let prompt = row.get("prompt").and_then(Value::as_str).map(|prompt| Slot::Inline(prompt.to_owned()));
            let row = ItemRecord {
                iid: text(&new_id(), "itemId")?,
                turn: None,
                role,
                form: Form::Message,
                model: true,
                visible: row.get("visible") != Some(&Value::Bool(false)),
                archive: None,
                op: None,
                prompt,
                refs: Vec::new().try_into().expect("empty list fits"),
                body: Slot::Inline(body),
            };
            records.push((Record::Item(row), Class::Normal, Display::None, Vec::new()));
        }
        let value = json!({ "added": records.len() });
        // Header keys stored with the rows (an inheritance's `inheritedFromSessionId` and title: Node saves them with the
        // carried messages in one save).
        let mut set = match req.params.get("set") {
            Some(Value::Object(set)) => set.clone(),
            _ => serde_json::Map::new(),
        };
        set.insert("updatedAt".into(), json!(self.deps.clock.now_ms()));
        if let Some(epoch) = self.calls_copied(copied_epoch) {
            set.insert(mixdog_protocol::tool_call_ids::CALL_EPOCH_KEY.into(), json!(epoch));
        }
        // And the keys the same save drops (an inheritance's copy-in-progress marks: the heir stops inheriting with the
        // write that gives it the rows).
        let unset = unset_keys(&req.params)?;
        let meta = Record::Meta(MetaRecord { op: None, change: Slot::Inline(HeaderChange { set, unset, ..Default::default() }) });
        records.push((meta, Class::Normal, Display::None, Vec::new()));
        // The room's activity as it stands with these rows rides the same plan: released behind the last of them, so the
        // pass publishes them as one revision (`fold_room_view`).
        let view = self.room_view_change(&req.params)?;
        // A row's prompt joins the prompt history as it is applied.
        Ok(Plan { kind: PlanKind::Records(records, view.into_iter().collect()), value, after: None, prompt: None })
    }

    /// `thread/inheritedContext/commit {replacement, set, unset, conversationRows}`: what a fork's model is told from here on. The rows it
    /// shows are its base's and stay as they are, so no divider is listed. Internal callers only.
    fn inherited_context_commit(&mut self, req: &CoreRequest) -> Result<Plan, CoreError> {
        if matches!(req.ctx.caller, Caller::Connection(_)) {
            return Err(invalid("method", "an internal method"));
        }
        // As in [`Self::room_rows_commit`]: the context was fitted before it came here.
        if self.turn_busy() || req.params.get("conversationRows").and_then(Value::as_u64) != Some(self.conversation_rows) {
            return Err(mixdog_core_base::support::failed("inheritance", super::super::inheritance::HELD_CONVERSATION));
        }
        let rows = req.params.get("replacement").and_then(Value::as_array).cloned().unwrap_or_default();
        let mut replacement = Vec::with_capacity(rows.len());
        let mut copied_epoch = 0;
        for mut row in rows {
            let body = row.get_mut("body").map(Value::take).unwrap_or(Value::Null);
            for call in body.get("toolCalls").and_then(Value::as_array).into_iter().flatten() {
                copied_epoch = copied_epoch.max(mixdog_protocol::tool_call_ids::epoch_of(call.get("id").and_then(Value::as_str).unwrap_or_default()));
            }
            let iid = row.get("iid").and_then(Value::as_str).map_or_else(new_id, str::to_owned);
            replacement.push(mixdog_store::schema::record::ReplacementEntry { iid, body });
        }
        let value = json!({ "added": replacement.len() });
        let at = self.deps.clock.now_ms();
        let mut set = match req.params.get("set") {
            Some(Value::Object(set)) => set.clone(),
            _ => serde_json::Map::new(),
        };
        set.insert("updatedAt".into(), json!(at));
        if let Some(epoch) = self.calls_copied(copied_epoch) {
            set.insert(mixdog_protocol::tool_call_ids::CALL_EPOCH_KEY.into(), json!(epoch));
        }
        let unset = unset_keys(&req.params)?;
        self.transcript_rewritten = true;
        // The calls that leave with the old context come back in this one.
        self.calls_entered = false;
        let context = Record::Compacted(mixdog_store::schema::record::CompactedRecord {
            cid: text(&new_id(), "cid")?,
            summary_iid: None,
            op: None,
            at: Some(at),
            dropped_count: Some(0),
            dropped: None,
            silent: Some(true),
            replacement: Slot::Inline(replacement),
        });
        let meta = Record::Meta(MetaRecord { op: None, change: Slot::Inline(HeaderChange { set, unset, ..Default::default() }) });
        let records = [context, meta].into_iter().map(|record| (record, Class::Normal, Display::None, Vec::new())).collect();
        Ok(Plan { kind: PlanKind::Records(records, Vec::new()), value, after: None, prompt: None })
    }

    /// The change a `roomView` param asks of the thread's room view (`null` clears it): none when the param is absent or the
    /// view already stands.
    fn room_view_change(&self, params: &Value) -> Result<Option<Change>, CoreError> {
        let Some(view) = params.get("roomView") else { return Ok(None) };
        let view: Option<mixdog_app_protocol::v2::thread::ThreadRoomView> =
            serde_json::from_value(view.clone()).map_err(|_| invalid("roomView", "a room view or null"))?;
        Ok((self.projected.sections.room_view != view).then_some(Change::Section(Section::RoomView(view))))
    }
}
