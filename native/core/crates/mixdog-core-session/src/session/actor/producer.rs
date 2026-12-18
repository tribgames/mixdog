//! Run producers: committing items, applying producer messages and draining steers.

use super::super::run::AttemptId;
use super::super::run::DeliveryOutcome;
use super::super::run::ExpectedSteerGroup;
use super::super::run::NativeSteerPermit;
use super::super::run::NativeSteerReserveReply;
use super::super::run::PermitControl;
use super::super::run::SteerFinishReply;
use super::super::run::SteerIntentReply;
use super::super::run::SteerPermit;
use super::super::run::SteerReserveReply;
use super::*;

/// Reply sink for [`SessionActor::take_steers`]: either immediate dequeue (`take_steers`) or a
/// reservation whose dequeue commits atomically with its injected transcript rows (`reserve_native_steers`).
pub(in crate::session) enum SteerTakeReply {
    Immediate(oneshot::Sender<Vec<SteerInput>>),
    Reserved(NativeSteerReserveReply),
}

impl SteerTakeReply {
    fn is_closed(&self) -> bool {
        match self {
            Self::Immediate(reply) => reply.is_closed(),
            Self::Reserved(reply) => reply.is_closed(),
        }
    }

    fn send_empty(self) {
        match self {
            Self::Immediate(reply) => {
                let _ = reply.send(Vec::new());
            }
            Self::Reserved(reply) => {
                let _ = reply.send(Ok(None));
            }
        }
    }

    fn send_cancelled(self) {
        match self {
            Self::Immediate(reply) => {
                let _ = reply.send(Vec::new());
            }
            Self::Reserved(reply) => {
                let _ = reply.send(Err(RunError::Cancelled));
            }
        }
    }
}

struct SteeredCandidate {
    identities: Vec<String>,
    qid: QueuedId,
    entry: Value,
    input: SteerInput,
}

struct RestCandidate {
    identities: Vec<String>,
    qid: QueuedId,
    entry: Value,
    delivered: Value,
}

struct TakenSteerCandidates {
    steered: Vec<SteeredCandidate>,
    rest: Vec<RestCandidate>,
    dropped: Vec<QueuedId>,
}

#[derive(Default)]
struct FinishedSteers {
    qids: Vec<String>,
    submissions: Vec<String>,
    injected_ids: Vec<String>,
    suppressed: Vec<String>,
    routines: Vec<(String, super::super::control::RoutineStart)>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SteerAttemptKind {
    External,
    Native,
}

/// Actor-owned state for one in-flight steer-delivery reservation.
pub(super) struct SteerAttempt {
    pub(super) kind: SteerAttemptKind,
    pub(super) turn: TurnId,
    pub(super) qids: Vec<QueuedId>,
    pub(super) delivery_ids: std::collections::HashMap<String, Vec<String>>,
    pub(super) inputs: Vec<SteerInput>,
    pub(super) frozen_rows: Vec<(Vec<QueuedId>, Value, RowFacts)>,
    pub(super) before: Option<Box<(ItemCommit, RowFacts)>>,
    pub(super) chain_metas: Vec<Value>,
    pub(super) identities: Vec<String>,
    pub(super) previously_uncertain: std::collections::HashSet<String>,
    pub(super) intent_journaled: bool,
    pub(super) control: PermitControl,
}

fn steer_entry_of(input: &SteerInput) -> mixdog_agent::env::SteerEntry {
    let content = match &input.content {
        Value::Array(_) => mixdog_agent::message_row::content_from_value(&input.content).expect("a queued prompt's parts decode as a stored row's"),
        other => mixdog_core_api::domain::provider::Content::Text(other.as_str().unwrap_or_default().to_owned().into()),
    };
    mixdog_agent::env::SteerEntry {
        content,
        text: input.text.clone(),
        ids: input.queued_ids.iter().map(|id| id.as_str().to_owned()).collect(),
        submitted_at: input.submitted_at,
        message_id: input.message_id.clone(),
        originals_missing: input.originals_missing,
        transcript_meta: input.transcript_meta.clone(),
        mode: input.mode,
        execution: input.execution.clone(),
    }
}

fn steer_row_body(input: &SteerInput, stage: DrainStage, now_ms: i64) -> Option<Value> {
    let merged = mixdog_agent::steer::normalize(&steer_entry_of(input))?;
    let (message, _) = mixdog_agent::steer::inject(merged, stage, now_ms, || uuid::Uuid::new_v4().to_string());
    Some(mixdog_agent::message_row::row_of(&message))
}

fn cut_gone_card(body: &mut Value, card: Option<String>, exists: impl FnOnce(&str) -> bool) {
    if let Some(card) = card
        && !exists(&card)
        && let Some(transcript) = body.pointer_mut("/meta/transcript").and_then(Value::as_object_mut)
    {
        transcript.shift_remove("cardId");
        transcript.insert("cardCut".into(), Value::Bool(true));
    }
}

impl SteerAttempt {
    /// The ids a delivery of queue entry `qid` names (`deliveryIds`): its own id when the attempt recorded none.
    fn delivery_ids_of(&self, qid: &str) -> Vec<String> {
        self.delivery_ids.get(qid).cloned().unwrap_or_else(|| vec![qid.to_owned()])
    }
}

/// The facts of a steer delivery's rows as read off the actor: the deferred reply that goes first, then each input's row.
type PreparedSteerRows = Result<(Option<Box<(ItemCommit, RowFacts)>>, Vec<(Vec<QueuedId>, Value, RowFacts)>), CoreError>;

/// The rows a steer delivery stores, before their facts are read: each with the card it names when that card left the view.
struct SteerRows {
    rows: Vec<(Vec<QueuedId>, Value, Option<String>)>,
    before: Option<(ItemCommit, Option<String>)>,
}

/// A steer attempt's finish is answered `inputs` once the records it wrote are durable (`durable`), or at once when it wrote
/// none to wait for.
fn answer_steer_finish(reply: SteerFinishReply, durable: Option<oneshot::Receiver<Result<(), RunError>>>, inputs: Vec<SteerInput>) {
    match durable {
        Some(ack_rx) => {
            tokio::spawn(async move {
                let res = match ack_rx.await {
                    Ok(Ok(())) => Ok(inputs),
                    Ok(Err(err)) => Err(err),
                    Err(_) => Err(RunError::Closed),
                };
                let _ = reply.send(res);
            });
        }
        None => {
            let _ = reply.send(Ok(inputs));
        }
    }
}

/// A user prompt whose delivery is uncertain stays queued and held: its dispatch intent (`deliveryIds`), held by a Stop, at
/// `later`. True when the entry changed.
pub(super) fn hold_uncertain_prompt(entry: &mut Value, delivery_ids: impl FnOnce() -> Vec<String>) -> bool {
    let mut changed = false;
    if !super::super::control::is_delivery_uncertain(entry) {
        entry[super::super::control::DISPATCH_INTENT] = json!({ "deliveryIds": delivery_ids() });
        changed = true;
    }
    if !super::super::control::is_held_by_stop(entry) {
        entry[super::super::control::HELD_BY_STOP] = json!(true);
        changed = true;
    }
    if entry.get("priority").and_then(Value::as_str) != Some("later") {
        entry["priority"] = json!("later");
        changed = true;
    }
    changed
}

/// An entry that is no user prompt (a task notification) is never held: it returns to the ordinary queue, its dispatch intent
/// and hold dropped. True when the entry changed.
pub(super) fn release_held_entry(entry: &mut Value) -> bool {
    let Some(obj) = entry.as_object_mut() else { return false };
    let intent = obj.shift_remove(super::super::control::DISPATCH_INTENT).is_some();
    let held = obj.shift_remove(super::super::control::HELD_BY_STOP).is_some();
    intent || held
}

impl SessionActor {
    /// Answers `tx` once everything accepted so far is on disk (`Ok`; a write a failed save held goes again with it), or
    /// once that write fails (`Err`).
    pub(super) fn when_writes_landed(&mut self, tx: oneshot::Sender<Result<(), RunError>>) {
        match self.outbox.last_id().filter(|through| self.outbox.unwritten_through(*through)) {
            None => {
                let _ = tx.send(Ok(()));
            }
            Some(through) => {
                // What a failed barrier held goes again only with a next write: the pump hands it now. A barrier would not
                // wait for it (a view-only entry behind held ones settles at once), so the waiter watches the records.
                self.retry_due |= self.outbox.has_unsaved() || self.outbox.awaits_retry();
                self.writes_landed.push((through, tx));
            }
        }
    }

    pub(super) fn on_producer(&mut self, msg: ProducerMsg) {
        match msg {
            ProducerMsg::EarlyResult { turn, row } => {
                if !self.active(&turn) {
                    return;
                }
                let commit = ItemCommit {
                    iid: mixdog_core_api::ids::ItemId::from("early-result".to_owned()),
                    role: Some("tool".into()),
                    model: true,
                    visible: true,
                    body: row,
                    prompt: None,
                };
                let Ok(Record::Item(record)) = self.item_record(&turn, commit, RowFacts { visible: true, prompt: None }, None) else { return };
                let Some(token) = self.run.as_ref().map(|run| run.token.clone()) else { return };
                let place = self.producers.reserve();
                let (deps, jobs, end) = (self.deps.clone(), self.jobs_tx.clone(), self.end_form(&record));
                let items = move |lane: &mixdog_rt::InLane<mixdog_rt::CpuInteractive>| (deps.transcript.items_as(lane, &record, end), record);
                // A live preview, bounded by its turn: a stopped turn's answer is an error, which still fills the place.
                mixdog_core_base::support::lane_job(self.deps.lanes.cpu, "early-result", &token, items, move |shown| {
                    let _ = jobs.send(JobDone::EarlyShown { place, turn, shown: shown.ok() });
                });
            }
            ProducerMsg::Commit { turn, mut item, turn_final, ack } => {
                if !self.active(&turn) {
                    let _ = ack.send(Err(RunError::NotApplied));
                    return;
                }
                let place = self.producers.reserve();
                let body = std::mem::take(&mut item.body);
                self.with_facts(body, move |read| match read {
                    Ok((body, facts)) => JobDone::CommitFacts { place, turn, item: ItemCommit { body, ..item }, turn_final, facts, ack },
                    Err(error) => JobDone::CommitUnread { place, turn, item, ack, error },
                });
            }
            ProducerMsg::CommitSteerAttempt { turn, attempt_id, items, ack } => {
                let owns_attempt = self.steer_attempts.get(&attempt_id).is_some_and(|attempt| attempt.turn == turn && attempt.kind == SteerAttemptKind::Native);
                if !owns_attempt {
                    let _ = ack.send(Err(RunError::Cancelled));
                    return;
                }
                if !self.active(&turn) || self.end_parked() || self.run.as_ref().is_some_and(|run| run.token.is_cancelled()) {
                    if let Some(attempt) = self.steer_attempts.get(&attempt_id) {
                        let _ = attempt.control.try_revoke_unarmed();
                    }
                    self.finish_steer_attempt(attempt_id, DeliveryOutcome::NotSent, None);
                    let _ = ack.send(Err(RunError::Cancelled));
                    return;
                }
                if items.is_empty() && self.producers.places.is_empty() {
                    self.finish_native_steer_commit(turn, attempt_id, Ok(Vec::new()), ack);
                    return;
                }
                let place = self.producers.reserve();
                if items.is_empty() {
                    self.producers.put(place, PreparedProducer::Job(Box::new(JobDone::SteerCommitFacts { place, turn, attempt_id, prepared: Ok(Vec::new()), ack })));
                    return;
                }
                self.read_commit_items_facts(items, move |prepared| JobDone::SteerCommitFacts { place, turn, attempt_id, prepared, ack });
            }
            other if self.producers.places.is_empty() => self.apply_producer(other),
            other => {
                let place = self.producers.reserve();
                self.producers.put(place, PreparedProducer::Message(Box::new(other)));
            }
        }
    }

    pub(super) fn apply_ready_producers(&mut self) {
        while self.outbox.producer_room() {
            match self.producers.pop() {
                Some(PreparedProducer::Message(msg)) => self.apply_producer(*msg),
                Some(PreparedProducer::Job(job)) => self.apply_job(*job),
                None => break,
            }
        }
    }

    pub(super) fn mark_committing(&mut self, turn: &TurnId, item: &ItemCommit) {
        if item.role.as_deref() != Some("assistant") || !self.active(turn) {
            return;
        }
        self.prompt_committed();
        let marker = self.run.as_mut().and_then(|run| {
            let marker = run
                .journal
                .written()
                .then(|| super::super::turn_draft::DraftWrite::Append { rid: run.turn.as_str().to_owned(), body: json!({ "committed": item.iid.as_str() }) });
            run.journal.message_committed();
            marker
        });
        if let Some(marker) = marker {
            self.accept_view_with(Change::Barrier, Vec::new(), vec![Effect::Draft(marker, None)]);
        }
    }

    fn apply_producer(&mut self, msg: ProducerMsg) {
        match msg {
            // In its place among the run's messages: what the run handed over before it is accepted by now.
            ProducerMsg::WritesLanded { ack } => self.when_writes_landed(ack),
            ProducerMsg::Section(Section::Context(context)) => self.on_context_section(context),
            // Node publishes a route value only when it changed (`local-session-runtime.mjs` `publishChanged`).
            ProducerMsg::Section(Section::TurnEffort(effort)) if effort == self.acked.route().turn_effort => {}
            // A read started before this publish may have seen the workspace it replaces: its answer is no longer the latest.
            ProducerMsg::Section(section @ Section::Workspace(_)) => {
                self.live_workspace_reads += 1;
                self.accept_view(Change::Section(section), Vec::new());
            }
            ProducerMsg::Section(section) => self.accept_view(Change::Section(section), Vec::new()),
            ProducerMsg::ItemStarted { turn, item } => {
                if !self.active(&turn) {
                    return;
                }
                if let ThreadItem::ToolCall { run, .. } = &item {
                    self.visible_progress();
                    // An uncommitted provisional ToolCallStart must not lock out prompt reclamation if the turn is
                    // stopped before any output or tool call actually commits.
                    if run.live != Some(true) || run.result.is_some() {
                        self.prompt_committed();
                    }
                }
                let note = Note::new(
                    "item/started",
                    &ItemNotificationParams { thread_id: self.id.clone(), turn_id: turn.clone(), item: item.clone(), room_view: None },
                );
                self.accept_view(Change::ItemStarted { turn, item }, vec![note]);
            }
            ProducerMsg::Delta { item, text, method, params } => {
                // Text or reasoning: visible output (`isVisibleStreamProgress`).
                self.visible_progress();
                self.stream_heartbeat();
                let now = self.deps.clock.now_ms();
                // Whitespace is not output (`onTextDelta` marks the prompt committed only for text that trims to something).
                if method == "item/agentMessage/delta" && !mixdog_js::js_trim(&text).is_empty() {
                    self.prompt_shown();
                }
                let mut figure = None;
                if let Some(run) = self.run.as_mut() {
                    match method {
                        "item/agentMessage/delta" => run.live.text(&text, now),
                        "item/reasoning/textDelta" => run.live.reasoning(&text, now),
                        _ => {}
                    }
                    // `onTextDelta` / `onReasoningDelta`: the text joins the call's live figure after it is appended.
                    if matches!(method, "item/agentMessage/delta" | "item/reasoning/textDelta") {
                        figure = run.live_call.text(&text, now);
                    }
                }
                let note = Note { method, params, positioned: None };
                self.accept_view(Change::Delta { item, text }, vec![note]);
                if let Some(figure) = figure {
                    self.patch_spinner([("liveCall", figure)]);
                }
            }
            ProducerMsg::ToolArgs { turn, item, preview } => self.on_tool_args(&turn, item, preview),
            ProducerMsg::Shown { turn, shown } => {
                if self.active(&turn) {
                    self.run_shown(turn, shown);
                }
            }
            ProducerMsg::EarlyResult { .. } | ProducerMsg::Commit { .. } | ProducerMsg::CommitSteerAttempt { .. } => {
                unreachable!("rows enter in their prepared place")
            }
            ProducerMsg::Draft { turn, body, ack } => {
                if !self.active(&turn) {
                    let _ = ack.send(Err(RunError::NotApplied));
                    return;
                }
                let marks = self.deps.sensitive.clone();
                let written = self.run.as_mut().and_then(|run| run.journal.chunk(&body, &*marks, &self.id));
                let Some((body, whole)) = written else {
                    let _ = ack.send(Ok(()));
                    return;
                };
                let rid = turn.as_str().to_owned();
                let write = if whole {
                    super::super::turn_draft::DraftWrite::Replace { rid, body }
                } else {
                    super::super::turn_draft::DraftWrite::Append { rid, body }
                };
                self.accept_view_with(Change::Barrier, Vec::new(), vec![Effect::Draft(write, Some(ack))]);
            }
            ProducerMsg::AppliedSkills { turn, names, ack } => {
                let input = self.run.as_ref().filter(|_| self.active(&turn)).and_then(|run| run.last_model.clone());
                let Some(input) = input else {
                    let _ = ack.send(Err(RunError::NotApplied));
                    return;
                };
                match Self::amend_transcript(&input, "appliedSkills", json!(names)) {
                    Some((record, amended)) => {
                        if let Some(run) = self.run.as_mut() {
                            if let Some(typed) = run.typed_input.as_ref().filter(|typed| typed.iid == amended.iid)
                                && let Some((_, typed)) = Self::amend_transcript(typed, "appliedSkills", json!(names))
                            {
                                run.typed_input = Some(typed);
                            }
                            run.last_model = Some(amended);
                        }
                        self.accept_record(record, Class::Normal, Display::None, Vec::new(), vec![Effect::ItemAck(ack)]);
                    }
                    None => drop(ack.send(Err(RunError::NotApplied))),
                }
            }
            ProducerMsg::AmendInput { turn, item, body, ack } => {
                if !self.active(&turn) {
                    let _ = ack.send(Err(RunError::NotApplied));
                    return;
                }
                let mut refs = Vec::new().try_into().expect("empty list fits");
                if let Some(run) = self.run.as_mut()
                    && let Some(last) = run.last_model.as_mut().filter(|last| last.iid.as_str() == item.as_str())
                {
                    refs = last.refs.clone();
                    if run.typed_input.is_none() {
                        run.typed_input = Some(last.clone());
                    }
                    last.body = Slot::Inline(body.clone());
                }
                let record = Record::Amend(AmendRecord { iid: id(item.as_str()), op: None, refs, body: Slot::Inline(body) });
                self.accept_record(record, Class::Normal, Display::None, Vec::new(), vec![Effect::ItemAck(ack)]);
            }
            ProducerMsg::ProviderState { turn, state, ack } => {
                if !self.active(&turn) {
                    let _ = ack.send(Err(RunError::NotApplied));
                    return;
                }
                let value = state.map(|state| serde_json::to_value(state).expect("provider state serializes"));
                match self.provider_state_change(value) {
                    Some(record) => self.accept_record(record, Class::Normal, Display::None, Vec::new(), vec![Effect::ItemAck(ack)]),
                    None => drop(ack.send(Ok(()))),
                }
            }
            ProducerMsg::GoalReminder { turn, preview, reply } => self.compaction_reminder_asked(turn, preview, reply),
            ProducerMsg::GoalReminderAcknowledged { revision } => self.compaction_reminder_acknowledged(revision),
            ProducerMsg::ProviderPressure { turn, messages, tools, reply } => {
                let books = self.active(&turn).then(|| self.deps.compaction.books(&self.id, &self.projected.header)).flatten();
                let _ = reply
                    .send(books.map(|books| super::super::usage_books::send_pressure(&self.projected.header, &messages, &tools, &books)).unwrap_or_default());
            }
            ProducerMsg::Header { turn, change, ack } => {
                if !self.active(&turn) {
                    let _ = ack.send(Err(RunError::NotApplied));
                    return;
                }
                let header = &self.projected.header;
                let set: serde_json::Map<String, Value> = change.set.into_iter().filter(|(key, value)| header.get(key) != Some(value)).collect();
                let unset: Vec<String> = change.unset.into_iter().filter(|key| header.contains_key(key)).collect();
                if set.is_empty() && unset.is_empty() {
                    drop(ack.send(Ok(())));
                    return;
                }
                let record = Record::Meta(MetaRecord { op: None, change: Slot::Inline(HeaderChange { set, unset, ..Default::default() }) });
                self.accept_record(record, Class::Normal, Display::None, Vec::new(), vec![Effect::ItemAck(ack)]);
            }
            ProducerMsg::Compacted { turn, compaction, header, ack } => {
                self.accept_compacted(turn, compaction, header, ack);
            }
            ProducerMsg::ContextRewound { turn, replacement, unchanged, ack } => {
                if !self.active(&turn) {
                    let _ = ack.send(Err(RunError::NotApplied));
                    return;
                }
                // The reset, the replacement and the count it leaves are one unit, as a compaction's are.
                self.outbox.begin_unit(false);
                if !unchanged {
                    self.transcript_rewritten = true;
                    // The provider continuation described the rows that left.
                    if let Some(reset) = self.provider_state_change(None) {
                        self.accept_record(reset, Class::Normal, Display::None, Vec::new(), Vec::new());
                    }
                }
                // Nothing leaves the transcript (`dropped_count: 0`, no identities) and no divider
                // is shown, live or restored (`silent`): only the model context restarts.
                let record = Record::Compacted(CompactedRecord {
                    cid: id(&new_id()),
                    summary_iid: None,
                    op: None,
                    at: Some(self.deps.clock.now_ms()),
                    dropped_count: Some(0),
                    dropped: None,
                    silent: Some(true),
                    replacement: Slot::Inline(replacement.into_iter().map(|(iid, body)| ReplacementEntry { iid: iid.as_str().to_owned(), body }).collect()),
                });
                self.accept_record(record, Class::Normal, Display::None, Vec::new(), vec![Effect::ItemAck(ack)]);
                self.outbox.end_unit();
            }
            ProducerMsg::PromptRewound { turn, item, ack } => {
                if !self.active(&turn) {
                    let _ = ack.send(Err(RunError::NotApplied));
                    return;
                }
                // The thread's own rewind (`rewind`), at the prompt's row: it, and every row after it, leave. A prompt that shows no
                // row (a kickoff) is the acked hidden one; the row before it is the newest shown row older than it.
                let window = &self.acked.window;
                let found = match window.iter().position(|row| row.item.id() == &item) {
                    Some(index) => window[index].ordinal,
                    None => self.acked.hidden_prompt.as_ref().filter(|(iid, _)| iid.as_str() == item.as_str()).map(|&(_, ordinal)| ordinal),
                };
                let Some(ordinal) = found else {
                    let _ = ack.send(Err(RunError::NotApplied));
                    return;
                };
                let cut = window.iter().position(|row| row.ordinal.is_some_and(|o| o >= ordinal));
                // A hidden prompt with no shown row after it takes no row from the screen: Node's store never held one, so its
                // rows are not replaced (no `structureRevision`).
                let note = cut.map(|cut| self.history_reset(HistoryResetReason::Rewind, self.before_rewind(cut)));
                let taken = self.turns_from(ordinal);
                let record = Record::Rewind(RewindRecord { to_ordinal: ordinal, reason: RewindReason::Rewind, op: None });
                self.transcript_rewritten = true;
                self.deps.side.forget(&self.id, crate::session::turn_ops::SideEnd::Transcript);
                let notes: Vec<Note> = note.into_iter().collect();
                let mut trailing: Vec<Record> = Vec::new();
                // The provider continuation described the rows that left.
                if let Some(reset) = self.provider_state_change(None) {
                    trailing.push(reset);
                }
                // An external agent's session may already hold the rewound prompt.
                if let Some(reset) = self.agent_session_reset() {
                    trailing.push(reset);
                }
                // The rewind and the loop the run's own turn opened, which leaves with that turn, are one unit.
                self.outbox.begin_unit(false);
                if trailing.is_empty() {
                    self.accept_record(record, Class::Normal, Display::None, notes, vec![Effect::ItemAck(ack)]);
                } else {
                    self.accept_record(record, Class::Normal, Display::None, notes, Vec::new());
                    let last = trailing.len() - 1;
                    let mut ack = Some(ack);
                    for (idx, reset) in trailing.into_iter().enumerate() {
                        let effects = if idx == last { ack.take().map(Effect::ItemAck).into_iter().collect() } else { Vec::new() };
                        self.accept_record(reset, Class::Normal, Display::None, Vec::new(), effects);
                    }
                }
                self.remove_turns_loop(&|turn| taken.contains(turn));
                self.outbox.end_unit();
                self.reshow_owner_opens(ordinal, &|turn| turn.is_some_and(|turn| taken.contains(turn)));
            }
            ProducerMsg::TakeSteers { turn, request, reply } => {
                self.take_steers(turn, request, SteerTakeReply::Immediate(reply), std::collections::HashMap::new());
            }
            ProducerMsg::ReserveNativeSteers { turn, request, reply } => {
                self.take_steers(turn, request, SteerTakeReply::Reserved(reply), std::collections::HashMap::new());
            }
            ProducerMsg::PeekSteers { turn, request, reply } => {
                self.peek_steers(turn, request, reply);
            }
            ProducerMsg::CanSendNow { turn, qid, interrupt, reply } => {
                self.can_send_now(turn, &qid, interrupt, reply);
            }
            ProducerMsg::ReserveSteers { turn, request, only_qid, expected, now_ms, before, cancel, reply } => {
                self.prepare_reserve_steers(turn, request, only_qid, expected, now_ms, before, cancel, reply);
            }
            ProducerMsg::CompleteReserveSteers { turn, request, only_qid, expected, now_ms, cancel, prepared, reply } => {
                self.complete_reserve_steers(turn, request, only_qid, expected, now_ms, cancel, prepared, reply);
            }
            ProducerMsg::JournalSteerIntent { attempt_id, reply } => {
                self.journal_steer_intent(attempt_id, reply);
            }
            ProducerMsg::FinishSteerAttempt { attempt_id, outcome, reply } => {
                self.finish_steer_attempt(attempt_id, outcome, reply);
            }
            ProducerMsg::ConsumeSteers { turn, request, qids, now_ms, before, cancel, gate, reply } => {
                self.prepare_consume_steers(turn, request, qids, now_ms, before, cancel, gate, reply);
            }
            ProducerMsg::FinishConsumeSteers { turn, request, qids, now_ms, cancel, gate, prepared, reply } => {
                self.finish_consume_steers(turn, request, qids, now_ms, cancel, gate, prepared, reply);
            }
        }
    }

    /// `drainPendingSteering` for a run's boundary. A queued Goal entry is delivered only while
    /// its Goal still wants it (`canDeliverSteeringEntry`); the check reads the Goal runtime, so
    /// the drain waits for it and comes back here with `checked` (a Goal entry's queue id -> due).
    pub(super) fn take_steers(
        &mut self,
        turn: TurnId,
        request: DrainRequest,
        reply: SteerTakeReply,
        checked: std::collections::HashMap<String, bool>,
    ) {
        if !self.active(&turn) {
            reply.send_empty();
            return;
        }
        if reply.is_closed() || self.run.as_ref().is_some_and(|run| run.token.is_cancelled()) {
            reply.send_cancelled();
            return;
        }
        let max_priority = request.max_priority;
        // The Goal reads come before anything is taken: a drain that waits for them has claimed, raised and dequeued nothing, and
        // decides what it takes when it comes back. Only a terminal boundary takes a Goal entry (one is no notification, so the
        // rest it sits in never holds only notifications), and no steered or host prompt is one.
        if request.stage == DrainStage::Terminal && !self.route_held() {
            let unchecked: Vec<(String, Value)> = self
                .durable_rest(&self.drain_rest(&[], max_priority))
                .into_iter()
                .filter(|(qid, entry)| super::super::goal_lane::is_goal_entry(entry) && !checked.contains_key(qid.as_str()))
                .map(|(qid, entry)| (qid.as_str().to_owned(), entry))
                .collect();
            if !unchecked.is_empty() {
                self.check_steer_goals(turn, request, reply, checked, unchecked);
                return;
            }
        }
        let mut steered: Vec<SteeredCandidate> = Vec::new();
        let mut dropped: Vec<QueuedId> = Vec::new();
        // The steered entries first, then the host's own queued prompts (`drainPendingSteering`, `session-flow/steering.mjs:204`):
        // every typed prompt within the drain's priority is its own input at every boundary, never merged.
        // Every boundary takes the most urgent first, and of one priority the queue's order (a later promotion sits ahead of
        // an earlier one: `prioritizeQueued` puts it at the front; `dequeueQueueBatch`).
        for qid in self.steer_candidates(None) {
            // Eligibility reads the accepted queue the order was chosen from: a promotion still being saved counts at both. An entry
            // whose enqueue is not durable yet waits. No boundary injects work a user Stop froze.
            let Some(entry) = self.eligible_steer_entry(&qid, max_priority) else {
                continue;
            };
            let delivered = if super::super::goal_lane::is_goal_entry(&entry) { Ok(self.late_delivery(&entry)) } else { self.deliverable_entry(&entry) };
            let delivered = match delivered {
                Ok(delivered) => delivered,
                Err(why) => {
                    self.refuse_queued(qid.as_str(), &entry, &why);
                    self.steer_marked.retain(|marked| marked.as_str() != qid.as_str());
                    continue;
                }
            };
            let Some(identities) = self.steer_claim_identities(qid.as_str(), &entry) else {
                continue;
            };
            let input = pending::steered(qid.clone(), &delivered);
            steered.push(SteeredCandidate { identities, qid, entry, input });
        }
        let steered_qids: Vec<QueuedId> = steered.iter().map(|candidate| candidate.qid.clone()).collect();
        let mut rest_candidates: Vec<RestCandidate> = Vec::new();
        // `if (turn.session?.heldRoute) return out;` (`ask-turn-steering-drain.mjs:48`).
        if !self.route_held() {
            let rest = self.drain_rest(&steered_qids, max_priority);
            if Self::rest_deliverable_at_stage(request.stage, &rest) {
                let durable = self.durable_rest(&rest);
                // A Goal entry its Goal no longer wants is dequeued and never delivered.
                let (deliver, gone): (Vec<_>, Vec<_>) =
                    durable.into_iter().partition(|(qid, entry)| !super::super::goal_lane::is_goal_entry(entry) || checked.get(qid.as_str()) == Some(&true));
                dropped.extend(gone.into_iter().map(|(qid, _)| qid));
                // A stale user entry is delivered under its late-delivery header (`hydratePendingMessages`).
                let mut refused: Vec<(QueuedId, Value, String)> = Vec::new();
                let deliver: Vec<(QueuedId, Value, Value)> = deliver
                    .into_iter()
                    .filter_map(|(qid, entry)| {
                        if super::super::goal_lane::is_goal_entry(&entry) {
                            return Some((qid, entry.clone(), entry));
                        }
                        match self.deliverable_entry(&entry) {
                            Ok(delivered) => Some((qid, entry, delivered)),
                            Err(why) => {
                                refused.push((qid, entry, why));
                                None
                            }
                        }
                    })
                    .collect();
                for (qid, entry, why) in refused {
                    self.refuse_queued(qid.as_str(), &entry, &why);
                }
                for (qid, entry, delivered) in deliver {
                    let Some(identities) = self.steer_claim_identities(qid.as_str(), &delivered) else {
                        continue;
                    };
                    rest_candidates.push(RestCandidate { identities, qid, entry, delivered });
                }
            }
        }
        // The start gate: claim all candidates under the lock a latch from outside the actor takes; a latched one is not injected.
        let steered_count = steered.len();
        let all_identities: Vec<Vec<String>> = steered.iter().map(|c| c.identities.clone()).chain(rest_candidates.iter().map(|c| c.identities.clone())).collect();
        let (surviving, added) = self.cell.stop_latches.claim_surviving(&self.id, &turn, &all_identities);
        match reply {
            SteerTakeReply::Immediate(reply) => {
                let mut taken: Vec<QueuedId> = Vec::new();
                let mut out: Vec<SteerInput> = Vec::new();
                let mut deliver: Vec<(QueuedId, Value)> = Vec::new();
                for &idx in &surviving {
                    if idx < steered_count {
                        let candidate = &steered[idx];
                        // `raiseTurnHop(opts.session, merged.transcriptMeta)` (`steering.mjs:145`): a
                        // bot's message at a higher hop makes the running turn bot-descended at that hop.
                        self.cell.turn_chain.raise(pending::steered_meta(&candidate.entry).as_ref());
                        out.push(candidate.input.clone());
                        taken.push(candidate.qid.clone());
                    } else {
                        let candidate = &rest_candidates[idx - steered_count];
                        deliver.push((candidate.qid.clone(), candidate.delivered.clone()));
                    }
                }
                self.steer_marked.retain(|qid| !taken.contains(qid));
                self.sync_turn_chain();
                if !deliver.is_empty() {
                    let groups = pending::groups(&deliver);
                    // Nothing that carries content is released back to the queue.
                    if !groups.is_empty() {
                        for meta in pending::group_metas(&deliver) {
                            self.cell.turn_chain.raise(Some(&meta));
                        }
                        self.sync_turn_chain();
                        taken.extend(deliver.into_iter().map(|(qid, _)| qid));
                        out.extend(groups);
                    }
                }
                self.finish_steers(&turn, &taken, &dropped);
                let _ = reply.send(out);
            }
            SteerTakeReply::Reserved(reply) => {
                let candidates = TakenSteerCandidates { steered, rest: rest_candidates, dropped };
                self.reserve_taken_steers(turn, candidates, surviving, added, reply);
            }
        }
    }

    fn reserve_taken_steers(
        &mut self,
        turn: TurnId,
        candidates: TakenSteerCandidates,
        surviving: Vec<usize>,
        added: Vec<String>,
        reply: NativeSteerReserveReply,
    ) {
        let TakenSteerCandidates { steered, rest, mut dropped } = candidates;
        let steered_count = steered.len();
        let mut claimed_qids: Vec<QueuedId> = Vec::new();
        let mut out: Vec<SteerInput> = Vec::new();
        let mut chain_metas: Vec<Value> = Vec::new();
        let mut delivery_ids: std::collections::HashMap<String, Vec<String>> = std::collections::HashMap::new();
        let mut previously_uncertain: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut kept_id_set: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut kept_rest: Vec<(QueuedId, Value)> = Vec::new();
        for &idx in &surviving {
            if idx < steered_count {
                let candidate = &steered[idx];
                if mixdog_agent::steer::normalize(&steer_entry_of(&candidate.input)).is_none() {
                    dropped.push(candidate.qid.clone());
                    continue;
                }
                claimed_qids.push(candidate.qid.clone());
                kept_id_set.extend(candidate.identities.iter().cloned());
                delivery_ids.insert(candidate.qid.as_str().to_owned(), candidate.input.queued_ids.iter().map(|id| id.as_str().to_owned()).collect());
                if super::super::control::is_delivery_uncertain(&candidate.entry) {
                    previously_uncertain.insert(candidate.qid.as_str().to_owned());
                }
                if let Some(meta) = pending::steered_meta(&candidate.entry) {
                    chain_metas.push(meta);
                }
                out.push(candidate.input.clone());
            } else {
                let candidate = &rest[idx - steered_count];
                let single = pending::groups(std::slice::from_ref(&(candidate.qid.clone(), candidate.delivered.clone())));
                let non_empty: Vec<SteerInput> = single.into_iter().filter(|input| mixdog_agent::steer::normalize(&steer_entry_of(input)).is_some()).collect();
                if non_empty.is_empty() {
                    dropped.push(candidate.qid.clone());
                    continue;
                }
                claimed_qids.push(candidate.qid.clone());
                kept_id_set.extend(candidate.identities.iter().cloned());
                delivery_ids.insert(
                    candidate.qid.as_str().to_owned(),
                    pending::delivery_ids_of(candidate.qid.clone(), &candidate.delivered).into_iter().map(|id| id.as_str().to_owned()).collect(),
                );
                if super::super::control::is_delivery_uncertain(&candidate.entry) {
                    previously_uncertain.insert(candidate.qid.as_str().to_owned());
                }
                kept_rest.push((candidate.qid.clone(), candidate.delivered.clone()));
                out.extend(non_empty);
            }
        }
        if !kept_rest.is_empty() {
            chain_metas.extend(pending::group_metas(&kept_rest));
        }
        if !dropped.is_empty() {
            self.steer_marked.retain(|qid| !dropped.contains(qid));
            self.finish_steers(&turn, &[], &dropped);
        }
        let (kept_identities, unclaim_now): (Vec<String>, Vec<String>) = added.into_iter().partition(|id| kept_id_set.contains(id));
        if !unclaim_now.is_empty() {
            self.cell.stop_latches.unclaim(&self.id, &turn, &unclaim_now);
        }
        if claimed_qids.is_empty() {
            self.sync_wake_pending();
            let _ = reply.send(Ok(None));
            return;
        }
        let attempt_id = AttemptId(self.next_steer_attempt);
        self.next_steer_attempt = self.next_steer_attempt.wrapping_add(1).max(1);
        for qid in &claimed_qids {
            self.sending_steers.insert(qid.as_str().to_owned(), attempt_id);
        }
        let cancel = self.run.as_ref().filter(|run| run.turn == turn).map(|run| run.token.clone()).expect("active turn");
        let (permit, control) = SteerPermit::new_in_actor(attempt_id, self.ch.prod_tx.clone(), out.clone());
        self.steer_attempts.insert(
            attempt_id,
            SteerAttempt {
                kind: SteerAttemptKind::Native,
                turn: turn.clone(),
                qids: claimed_qids,
                delivery_ids,
                inputs: out,
                frozen_rows: Vec::new(),
                before: None,
                chain_metas,
                identities: kept_identities,
                previously_uncertain,
                intent_journaled: false,
                control,
            },
        );
        self.sync_wake_pending();
        if let Err(Ok(Some(permit))) = reply.send(Ok(Some(NativeSteerPermit::new_in_actor(permit, turn, cancel)))) {
            permit.disarm_in_actor();
            self.finish_steer_attempt(attempt_id, DeliveryOutcome::NotSent, None);
        }
    }

    fn fail_native_steer_commit(&mut self, attempt_id: AttemptId, attempt: SteerAttempt, ack: oneshot::Sender<Result<(), RunError>>, error: RunError) {
        let _ = attempt.control.try_revoke_unarmed();
        self.steer_attempts.insert(attempt_id, attempt);
        self.finish_steer_attempt(attempt_id, DeliveryOutcome::NotSent, None);
        let _ = ack.send(Err(error));
    }

    /// Atomically dequeues a reserved native steer attempt's entries and commits the caller-built
    /// transcript rows (plus any raised turn chain) in one outbox unit guarded by [`Effect::MarkAck`].
    pub(super) fn finish_native_steer_commit(
        &mut self,
        turn: TurnId,
        attempt_id: AttemptId,
        prepared: Result<Vec<(ItemCommit, RowFacts)>, CoreError>,
        ack: oneshot::Sender<Result<(), RunError>>,
    ) {
        if self.steer_attempts.get(&attempt_id).is_none_or(|attempt| attempt.turn != turn || attempt.kind != SteerAttemptKind::Native) {
            let _ = ack.send(Err(RunError::Cancelled));
            return;
        }
        let Some(attempt) = self.steer_attempts.remove(&attempt_id) else {
            let _ = ack.send(Err(RunError::Cancelled));
            return;
        };
        if !self.active(&turn) || self.end_parked() || self.run.as_ref().is_some_and(|run| run.token.is_cancelled()) || !attempt.control.try_revoke_unarmed() {
            self.fail_native_steer_commit(attempt_id, attempt, ack, RunError::Cancelled);
            return;
        }
        let prepared = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                tracing::warn!(thread = %self.id, "steered rows were not committed: facts could not be read ({error:?})");
                self.fail_native_steer_commit(attempt_id, attempt, ack, RunError::NotApplied);
                return;
            }
        };
        let mut records = Vec::with_capacity(prepared.len());
        for (item, facts) in prepared {
            let role = item.role.clone();
            let count_model = item.model && matches!(role.as_deref(), Some("user" | "assistant"));
            match self.item_record(&attempt.turn, item, facts, None) {
                Ok(record) => records.push((record, role, count_model)),
                Err(_) => {
                    self.fail_native_steer_commit(attempt_id, attempt, ack, RunError::NotApplied);
                    return;
                }
            }
        }
        for qid in &attempt.qids {
            if self.sending_steers.get(qid.as_str()).is_some_and(|owner| *owner == attempt_id) {
                self.sending_steers.remove(qid.as_str());
            }
        }
        let chain_before = self.cell.turn_chain.snapshot();
        for meta in &attempt.chain_metas {
            self.cell.turn_chain.raise(Some(meta));
        }
        let removed_steer_marked: Vec<QueuedId> = self.steer_marked.iter().filter(|qid| attempt.qids.contains(qid)).cloned().collect();
        self.steer_marked.retain(|qid| !attempt.qids.contains(qid));
        let first = self.outbox.next_id();
        self.outbox.begin_unit(false);
        let mut delta = self.finish_steers_recorded(&attempt.turn, &attempt.qids, &[], true);
        let last_model_before = self.run.as_ref().filter(|r| r.turn == attempt.turn).and_then(|r| r.last_model.clone());
        let mut last_model_after_iid = None;
        let mut unsaved_messages = 0u64;
        for (record, role, count_model) in records {
            let display = match &record {
                Record::Item(row) => match &row.body {
                    Slot::Inline(body) => self.row_display(role.as_deref(), body),
                    Slot::Blob(_) => Display::None,
                },
                _ => Display::None,
            };
            if count_model {
                unsaved_messages += 1;
            }
            if let (Record::Item(row), Some(run)) = (&record, self.run.as_mut().filter(|r| r.turn == attempt.turn))
                && row.model
            {
                last_model_after_iid = Some(row.iid.as_str().to_owned());
                run.last_model = Some(row.clone());
            }
            self.accept_record(record, Class::Normal, display, Vec::new(), Vec::new());
        }
        delta.suppressed.retain(|key| self.suppressed.contains(key));
        let steer_effect = super::super::outbox::SteerCommitEffect {
            turn: attempt.turn.clone(),
            qids: delta.qids,
            submissions: delta.submissions,
            injected_ids: delta.injected_ids,
            steer_marked: removed_steer_marked,
            identities: attempt.identities,
            unsaved_messages,
            last_model_before,
            last_model_after_iid,
            suppressed: delta.suppressed,
            routines: delta.routines,
        };
        self.commit_turn_chain(first, chain_before);
        if let Some(entry) = self.outbox.last_durable_mut(first) {
            entry.effects.push(Effect::SteerCommit(Box::new(steer_effect)));
            entry.effects.push(Effect::MarkAck(ack));
        } else {
            self.complete_steer_commit(steer_effect);
            let _ = ack.send(Ok(()));
        }
        self.outbox.end_unit();
    }

    pub(super) fn complete_steer_commit(&mut self, commit: super::super::outbox::SteerCommitEffect) {
        if commit.unsaved_messages > 0
            && let Some(active) = self.cell.run.load().as_ref().filter(|active| active.turn == commit.turn)
        {
            active.unsaved_messages.fetch_add(commit.unsaved_messages, SeqCst);
        }
        if let Some(run) = self.run.as_mut().filter(|r| r.turn == commit.turn) {
            for (_, start) in commit.routines {
                (start.on_start)();
                run.joined.push(start.done);
            }
        }
    }

    pub(super) fn undo_steer_commit(&mut self, undo: super::super::outbox::SteerCommitEffect) {
        self.cell.stop_latches.unclaim(&self.id, &undo.turn, &undo.identities);
        if let Some(run) = self.run.as_mut().filter(|r| r.turn == undo.turn) {
            run.work.qids.retain(|qid| !undo.qids.contains(qid));
            run.work.submissions.retain(|sub| !undo.submissions.contains(sub));
            run.injected.retain(|unit| !undo.injected_ids.contains(&unit.id));
            if let Some(after_iid) = undo.last_model_after_iid.as_deref()
                && run.last_model.as_ref().is_some_and(|row| row.iid.as_str() == after_iid)
            {
                run.last_model = undo.last_model_before.clone();
            }
        }
        if let Some(after_iid) = undo.last_model_after_iid.as_deref() {
            for effect in self.outbox.effects_mut() {
                if let Effect::SteerCommit(later) = effect
                    && later.turn == undo.turn
                    && later.last_model_before.as_ref().is_some_and(|row| row.iid.as_str() == after_iid)
                {
                    later.last_model_before = undo.last_model_before.clone();
                }
            }
        }
        if self.active(&undo.turn) {
            for qid in undo.steer_marked {
                if !self.steer_marked.contains(&qid) {
                    self.steer_marked.push(qid);
                }
            }
        }
        for key in undo.suppressed {
            self.suppressed.remove(&key);
        }
        if !undo.routines.is_empty() {
            let mut starts = self.cell.routine_starts.lock().unwrap_or_else(|p| p.into_inner());
            for (submission, start) in undo.routines {
                if !submission.is_empty() {
                    starts.entry(submission).or_insert(start);
                }
            }
        }
    }

    fn queued_matches_filter(q: &super::super::state::Queued, filter: Option<&[QueuedId]>) -> bool {
        let Some(qids) = filter else { return true };
        let sub = q.entry.pointer("/options/clientSubmissionId").and_then(Value::as_str).filter(|id| !id.is_empty());
        qids.iter().any(|wanted| wanted.as_str() == q.qid || sub == Some(wanted.as_str()))
    }

    fn steer_candidates(&self, filter: Option<&[QueuedId]>) -> Vec<QueuedId> {
        let host_prompts: Vec<QueuedId> = self
            .projected
            .queue
            .iter()
            .filter(|q| {
                Self::queued_matches_filter(q, filter)
                    && !self.steer_marked.iter().any(|s| s.as_str() == q.qid)
                    && !completions::is_notification(&q.entry)
                    && !super::super::goal_lane::is_goal_entry(&q.entry)
                    && !pending::is_slash_entry(&q.entry)
            })
            .map(|q| QueuedId::from(q.qid.as_str()))
            .collect();
        let mut candidates: Vec<QueuedId> = self
            .steer_marked
            .iter()
            .filter(|qid| {
                filter.is_none() || self.projected.queue.iter().find(|q| q.qid == qid.as_str()).is_some_and(|q| Self::queued_matches_filter(q, filter))
            })
            .cloned()
            .chain(host_prompts)
            .collect();
        let position = |qid: &QueuedId| self.projected.queue.iter().position(|q| q.qid == qid.as_str());
        candidates.sort_by_key(|qid| (position(qid).map_or(u8::MAX, |at| priority_rank(&self.projected.queue[at].entry)), position(qid)));
        candidates
    }

    fn eligible_steer_entry(&self, qid: &QueuedId, max_priority: Priority) -> Option<Value> {
        self.projected
            .queue
            .iter()
            .find(|q| {
                q.qid == qid.as_str()
                    && !self.sending_steers.contains_key(q.qid.as_str())
                    && !self.queued_stopped(q)
                    && !super::super::control::is_held_by_stop(&q.entry)
                    && within_priority(&q.entry, max_priority)
            })
            .filter(|q| self.acked.queue.iter().any(|acked| acked.qid == q.qid))
            .map(|q| q.entry.clone())
    }

    fn preview_steers(&self, request: DrainRequest, filter: Option<&[QueuedId]>, respect_latches: bool) -> Vec<SteerInput> {
        let max_priority = request.max_priority;
        let mut taken: Vec<QueuedId> = Vec::new();
        let mut out: Vec<SteerInput> = Vec::new();
        for qid in self.steer_candidates(filter) {
            let Some(entry) = self.eligible_steer_entry(&qid, max_priority) else {
                continue;
            };
            let Ok(delivered) = (if super::super::goal_lane::is_goal_entry(&entry) { Ok(self.late_delivery(&entry)) } else { self.deliverable_entry(&entry) })
            else {
                continue;
            };
            if respect_latches && !self.can_claim_steer(qid.as_str(), &entry) {
                continue;
            }
            out.push(pending::steered(qid.clone(), &delivered));
            taken.push(qid);
        }
        if !self.route_held() {
            let rest: Vec<_> = self.drain_rest(&taken, max_priority).into_iter().filter(|q| Self::queued_matches_filter(q, filter)).collect();
            if Self::rest_deliverable_at_stage(request.stage, &rest) {
                let deliver: Vec<(QueuedId, Value)> = self
                    .durable_rest(&rest)
                    .into_iter()
                    .filter_map(|(qid, entry)| {
                        if super::super::goal_lane::is_goal_entry(&entry) {
                            return None;
                        }
                        let delivered = self.deliverable_entry(&entry).ok()?;
                        (!respect_latches || self.can_claim_steer(qid.as_str(), &delivered)).then_some((qid, delivered))
                    })
                    .collect();
                out.extend(pending::groups(&deliver));
            }
        }
        out
    }

    fn peek_steers(&mut self, turn: TurnId, request: DrainRequest, reply: oneshot::Sender<Vec<SteerInput>>) {
        if !self.active(&turn) || reply.is_closed() || self.run.as_ref().is_some_and(|run| run.token.is_cancelled()) {
            let _ = reply.send(Vec::new());
            return;
        }
        let preview = self.preview_steers(request, None, true);
        if preview.is_empty() {
            self.sync_wake_pending();
        }
        let _ = reply.send(preview);
    }

    fn can_send_now(&mut self, turn: TurnId, qid: &QueuedId, interrupt: bool, reply: oneshot::Sender<bool>) {
        let valid = self.active(&turn)
            && !self.run.as_ref().is_some_and(|run| run.token.is_cancelled())
            && self.projected.queue.iter().find(|q| q.qid == qid.as_str()).is_some_and(|q| {
                !self.sending_steers.contains_key(q.qid.as_str())
                    && !self.queued_stopped(q)
                    && !super::super::control::is_held_by_stop(&q.entry)
                    && super::super::control::is_prioritizable_entry(&q.entry)
                    && q.entry.get("priority").and_then(Value::as_str) == Some("now")
                    && self.can_claim_steer(q.qid.as_str(), &q.entry)
            });
        let accepted = valid && (!interrupt || (!reply.is_closed() && self.interrupt_for_priority(&turn, qid)));
        let _ = reply.send(accepted);
    }

    fn matches_expected_groups(actual: &[SteerInput], expected: &[ExpectedSteerGroup]) -> bool {
        actual.len() == expected.len()
            && actual.iter().zip(expected.iter()).all(|(a, e)| a.queued_ids == e.queued_ids && a.mode == e.mode && a.content == e.content)
    }

    /// Revokes every unarmed permit for `turn` (settling `NotSent` synchronously) and signals every
    /// armed writer for `turn` to finish or abort. Never settles an armed attempt directly.
    pub(super) fn signal_attempts_stop_or_end(&mut self, turn: &TurnId) {
        let ids: Vec<AttemptId> = self.steer_attempts.iter().filter_map(|(&id, a)| (a.turn == *turn).then_some(id)).collect();
        self.revoke_unarmed(ids);
    }

    /// Revokes every unarmed permit and signals every armed writer on session shutdown.
    pub(super) fn signal_all_attempts_stop_or_end(&mut self) {
        let ids: Vec<AttemptId> = self.steer_attempts.keys().copied().collect();
        self.revoke_unarmed(ids);
    }

    /// Each attempt of `ids` whose permit is not armed yet is revoked and settles `NotSent`; an armed one finishes by itself.
    fn revoke_unarmed(&mut self, ids: Vec<AttemptId>) {
        for id in ids {
            let revoked = self.steer_attempts.get(&id).is_some_and(|a| a.control.try_revoke_unarmed());
            if revoked {
                self.finish_steer_attempt(id, DeliveryOutcome::NotSent, None);
            }
        }
    }

    pub(super) fn is_native_steer_attempt(&self, attempt_id: AttemptId) -> bool {
        self.steer_attempts.get(&attempt_id).is_some_and(|attempt| attempt.kind == SteerAttemptKind::Native)
    }

    /// Cancels a native reservation synchronously (including one already marked `Settled` by a
    /// concurrent `Drop` whose `FinishSteerAttempt` is still queued) without starting the next
    /// queued entry before the caller records its durable `WorkStop`.
    pub(super) fn cancel_native_steer_attempt_for_stop(&mut self, attempt_id: AttemptId) {
        if let Some(attempt) = self.steer_attempts.get(&attempt_id).filter(|attempt| attempt.kind == SteerAttemptKind::Native) {
            let _ = attempt.control.try_revoke_unarmed();
            self.finish_steer_attempt_inner(attempt_id, DeliveryOutcome::NotSent, None, false);
        }
    }

    fn unseen_card(&self, body: &Value) -> Option<String> {
        body.pointer(CARD_ID)
            .and_then(Value::as_str)
            .filter(|card| !self.projected.window.iter().any(|row| row.item.id().as_str() == *card))
            .map(str::to_owned)
    }

    fn read_commit_items_facts(
        &self,
        items: Vec<ItemCommit>,
        done: impl FnOnce(Result<Vec<(ItemCommit, RowFacts)>, CoreError>) -> JobDone + Send + 'static,
    ) {
        let (store, records, thread, jobs) = (self.deps.attachments.clone(), self.deps.store.clone(), self.id.clone(), self.jobs_tx.clone());
        let rows: Vec<(ItemCommit, Option<String>)> = items
            .into_iter()
            .map(|item| {
                let card = self.unseen_card(&item.body);
                (item, card)
            })
            .collect();
        mixdog_core_base::support::lane_job(
            self.deps.lanes.io,
            "row-facts",
            // Never cancelled: the job fills a reserved place in `self.producers` even if the turn cancels.
            &CancellationToken::new(),
            move |lane| {
                rows.into_iter()
                    .map(|(mut item, card)| {
                        let facts = store.facts(lane, &mut item.body);
                        cut_gone_card(&mut item.body, card, |card| matches!(records.history_row(lane, &thread, card), Ok(Some(_))));
                        (item, facts)
                    })
                    .collect()
            },
            move |read| drop(jobs.send(done(read))),
        );
    }

    /// The rows a steer delivery of `preview` stores, and the reply `before` it, for their facts to be read.
    fn steer_rows(&self, preview: Vec<SteerInput>, stage: DrainStage, now_ms: i64, before: Option<Box<ItemCommit>>) -> SteerRows {
        let rows = preview
            .into_iter()
            .filter_map(|input| {
                let body = steer_row_body(&input, stage, now_ms)?;
                let card = self.unseen_card(&body);
                Some((input.queued_ids, body, card))
            })
            .collect();
        let before = before.map(|item| {
            let card = self.unseen_card(&item.body);
            (*item, card)
        });
        SteerRows { rows, before }
    }

    /// Reads the facts of a steer delivery's rows on the io lane (`job`), then hands them to the actor in the run's line as
    /// `done(read)` (`task` waits for room when the line is full). A row whose card is gone from the stored history too shows itself.
    fn read_steer_facts(
        &self,
        job: &'static str,
        task: &'static str,
        rows: SteerRows,
        cancel: &CancellationToken,
        done: impl FnOnce(PreparedSteerRows) -> ProducerMsg + Send + 'static,
    ) {
        let SteerRows { rows, before } = rows;
        let (store, records, thread, prod_tx) = (self.deps.attachments.clone(), self.deps.store.clone(), self.id.clone(), self.ch.prod_tx.clone());
        mixdog_core_base::support::lane_job(
            self.deps.lanes.io,
            job,
            cancel,
            move |lane| {
                let exists = |card: &str| matches!(records.history_row(lane, &thread, card), Ok(Some(_)));
                let before_prepared = before.map(|(mut item, card)| {
                    let facts = store.facts(lane, &mut item.body);
                    cut_gone_card(&mut item.body, card, exists);
                    Box::new((item, facts))
                });
                let rows = rows
                    .into_iter()
                    .map(|(queued_ids, mut body, card)| {
                        let facts = store.facts(lane, &mut body);
                        cut_gone_card(&mut body, card, exists);
                        (queued_ids, body, facts)
                    })
                    .collect::<Vec<_>>();
                (before_prepared, rows)
            },
            move |read| {
                let msg = done(read);
                if let Err(tokio::sync::mpsc::error::TrySendError::Full(msg)) = prod_tx.try_send(msg) {
                    drop(mixdog_rt::spawn(task, mixdog_rt::TaskClass::Work, async move {
                        let _ = prod_tx.send(msg).await;
                    }));
                }
            },
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_reserve_steers(
        &mut self,
        turn: TurnId,
        request: DrainRequest,
        only_qid: Option<QueuedId>,
        expected: Option<Vec<ExpectedSteerGroup>>,
        now_ms: i64,
        before: Option<Box<ItemCommit>>,
        cancel: CancellationToken,
        reply: SteerReserveReply,
    ) {
        if !self.active(&turn) {
            let _ = reply.send(Ok(None));
            return;
        }
        if reply.is_closed() || cancel.is_cancelled() || self.run.as_ref().is_some_and(|run| run.token.is_cancelled()) {
            let _ = reply.send(Err(RunError::Cancelled));
            return;
        }
        let filter_qids: Option<Vec<QueuedId>> = only_qid
            .as_ref()
            .map(|q| vec![q.clone()])
            .or_else(|| expected.as_ref().map(|groups| groups.iter().flat_map(|g| g.queued_ids.iter().cloned()).collect()));
        if filter_qids.as_ref().is_some_and(Vec::is_empty) {
            self.sync_wake_pending();
            let _ = reply.send(Ok(None));
            return;
        }
        let preview = self.preview_steers(request, filter_qids.as_deref(), true);
        if preview.is_empty() || expected.as_deref().is_some_and(|exp| !Self::matches_expected_groups(&preview, exp)) {
            self.sync_wake_pending();
            let _ = reply.send(Ok(None));
            return;
        }
        let rows = self.steer_rows(preview, request.stage, now_ms, before);
        if rows.rows.is_empty() && rows.before.is_none() {
            self.complete_reserve_steers(turn, request, only_qid, expected, now_ms, cancel, Ok((None, Vec::new())), reply);
            return;
        }
        let job_cancel = cancel.clone();
        self.read_steer_facts("steer-reserve-facts", "session.reserve-steers", rows, &job_cancel, move |read| ProducerMsg::CompleteReserveSteers {
            turn,
            request,
            only_qid,
            expected,
            now_ms,
            cancel,
            prepared: read,
            reply,
        });
    }

    /// Single atomic reservation transition: validates turn, cancel, route, Stop latches, and exact groups,
    /// freezes qids/inputs/rows/before, installs `qid -> AttemptId`, and constructs the one-use [`SteerPermit`]
    /// inside the actor before replying. If `reply.send` fails, settles `NotSent` synchronously before returning.
    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    fn complete_reserve_steers(
        &mut self,
        turn: TurnId,
        request: DrainRequest,
        only_qid: Option<QueuedId>,
        expected: Option<Vec<ExpectedSteerGroup>>,
        now_ms: i64,
        cancel: CancellationToken,
        prepared: Result<(Option<Box<(ItemCommit, RowFacts)>>, Vec<(Vec<QueuedId>, Value, RowFacts)>), CoreError>,
        reply: SteerReserveReply,
    ) {
        if !self.active(&turn) {
            let _ = reply.send(Ok(None));
            return;
        }
        if reply.is_closed() || cancel.is_cancelled() || self.run.as_ref().is_some_and(|run| run.token.is_cancelled()) {
            let _ = reply.send(Err(RunError::Cancelled));
            return;
        }
        let (prepared_before, mut prepared): (Option<Box<(ItemCommit, RowFacts)>>, std::collections::HashMap<Vec<QueuedId>, (Value, RowFacts)>) = match prepared
        {
            Ok((before, rows)) => (before, rows.into_iter().map(|(ids, body, facts)| (ids, (body, facts))).collect()),
            Err(error) => {
                tracing::warn!(thread = %self.id, "steered reservation aborted: facts could not be read ({error:?})");
                let _ = reply.send(Err(RunError::NotApplied));
                return;
            }
        };
        let filter_qids: Option<Vec<QueuedId>> = only_qid
            .as_ref()
            .map(|q| vec![q.clone()])
            .or_else(|| expected.as_ref().map(|groups| groups.iter().flat_map(|g| g.queued_ids.iter().cloned()).collect()));
        let filter = filter_qids.as_deref();
        let max_priority = request.max_priority;
        let mut candidate_steered: Vec<(Vec<String>, QueuedId, Value, SteerInput)> = Vec::new();
        for qid in self.steer_candidates(filter) {
            let Some(entry) = self.eligible_steer_entry(&qid, max_priority) else {
                continue;
            };
            let delivered = if super::super::goal_lane::is_goal_entry(&entry) { Ok(self.late_delivery(&entry)) } else { self.deliverable_entry(&entry) };
            let Ok(delivered) = delivered else {
                continue;
            };
            let steered = pending::steered(qid.clone(), &delivered);
            if !prepared.contains_key(&steered.queued_ids) && steer_row_body(&steered, request.stage, now_ms).is_some() {
                continue;
            }
            let Some(identities) = self.steer_claim_identities(qid.as_str(), &entry) else {
                continue;
            };
            candidate_steered.push((identities, qid, entry, steered));
        }
        let steered_qids: Vec<QueuedId> = candidate_steered.iter().map(|(_, qid, _, _)| qid.clone()).collect();
        let mut candidate_rest: Vec<(Vec<String>, QueuedId, Value)> = Vec::new();
        if !self.route_held() {
            let rest: Vec<_> = self.drain_rest(&steered_qids, max_priority).into_iter().filter(|q| Self::queued_matches_filter(q, filter)).collect();
            if Self::rest_deliverable_at_stage(request.stage, &rest) {
                for (qid, entry) in self.durable_rest(&rest) {
                    if super::super::goal_lane::is_goal_entry(&entry) {
                        continue;
                    }
                    let Ok(delivered) = self.deliverable_entry(&entry) else {
                        continue;
                    };
                    let single = pending::groups(std::slice::from_ref(&(qid.clone(), delivered.clone())));
                    if !single.iter().all(|input| prepared.contains_key(&input.queued_ids) || steer_row_body(input, request.stage, now_ms).is_none()) {
                        continue;
                    }
                    let Some(identities) = self.steer_claim_identities(qid.as_str(), &entry) else {
                        continue;
                    };
                    candidate_rest.push((identities, qid, delivered));
                }
            }
        }
        if candidate_steered.is_empty() && candidate_rest.is_empty() {
            self.sync_wake_pending();
            let _ = reply.send(Ok(None));
            return;
        }
        let steered_count = candidate_steered.len();
        let all_identities: Vec<Vec<String>> =
            candidate_steered.iter().map(|(ids, _, _, _)| ids.clone()).chain(candidate_rest.iter().map(|(ids, _, _)| ids.clone())).collect();
        let (surviving, added) = self.cell.stop_latches.claim_surviving(&self.id, &turn, &all_identities);
        if surviving.is_empty() {
            self.sync_wake_pending();
            let _ = reply.send(Ok(None));
            return;
        }
        let mut out: Vec<SteerInput> = Vec::new();
        let mut claimed_qids: Vec<QueuedId> = Vec::new();
        let mut rest_pairs: Vec<(QueuedId, Value)> = Vec::new();
        let mut chain_metas: Vec<Value> = Vec::new();
        let mut delivery_ids: std::collections::HashMap<String, Vec<String>> = std::collections::HashMap::new();
        let mut previously_uncertain: std::collections::HashSet<String> = std::collections::HashSet::new();
        for &idx in &surviving {
            if idx < steered_count {
                let (_, qid, entry, steered) = &candidate_steered[idx];
                claimed_qids.push(qid.clone());
                delivery_ids.insert(qid.as_str().to_owned(), steered.queued_ids.iter().map(|id| id.as_str().to_owned()).collect());
                if super::super::control::is_delivery_uncertain(entry) {
                    previously_uncertain.insert(qid.as_str().to_owned());
                }
                if let Some(meta) = pending::steered_meta(entry) {
                    chain_metas.push(meta);
                }
                out.push(steered.clone());
            } else {
                let (_, qid, entry) = &candidate_rest[idx - steered_count];
                claimed_qids.push(qid.clone());
                let ids: Vec<String> = pending::delivery_ids_of(qid.clone(), entry).into_iter().map(|id| id.as_str().to_owned()).collect();
                delivery_ids.insert(qid.as_str().to_owned(), ids);
                if super::super::control::is_delivery_uncertain(entry) {
                    previously_uncertain.insert(qid.as_str().to_owned());
                }
                rest_pairs.push((qid.clone(), entry.clone()));
            }
        }
        if !rest_pairs.is_empty() {
            chain_metas.extend(pending::group_metas(&rest_pairs));
            out.extend(pending::groups(&rest_pairs));
        }
        let stale = out.is_empty() || expected.as_deref().is_some_and(|exp| !Self::matches_expected_groups(&out, exp));
        if stale {
            self.cell.stop_latches.unclaim(&self.id, &turn, &added);
            self.sync_wake_pending();
            let _ = reply.send(Ok(None));
            return;
        }
        let mut frozen_rows: Vec<(Vec<QueuedId>, Value, RowFacts)> = Vec::with_capacity(out.len());
        for input in &out {
            if let Some((body, facts)) = prepared.remove(&input.queued_ids) {
                frozen_rows.push((input.queued_ids.clone(), body, facts));
            } else if steer_row_body(input, request.stage, now_ms).is_some() {
                // Prepared facts did not cover this exact input (entry mutated concurrently): treat as stale.
                self.cell.stop_latches.unclaim(&self.id, &turn, &added);
                self.sync_wake_pending();
                let _ = reply.send(Ok(None));
                return;
            }
        }
        let attempt_id = AttemptId(self.next_steer_attempt);
        self.next_steer_attempt = self.next_steer_attempt.wrapping_add(1).max(1);
        for qid in &claimed_qids {
            self.sending_steers.insert(qid.as_str().to_owned(), attempt_id);
        }
        let (permit, control) = SteerPermit::new_in_actor(attempt_id, self.ch.prod_tx.clone(), out.clone());
        self.steer_attempts.insert(
            attempt_id,
            SteerAttempt {
                kind: SteerAttemptKind::External,
                turn,
                qids: claimed_qids,
                delivery_ids,
                inputs: out,
                frozen_rows,
                before: prepared_before,
                chain_metas,
                identities: added,
                previously_uncertain,
                intent_journaled: false,
                control,
            },
        );
        self.sync_wake_pending();
        if let Err(Ok(Some(permit))) = reply.send(Ok(Some(permit))) {
            permit.disarm_in_actor();
            self.finish_steer_attempt(attempt_id, DeliveryOutcome::NotSent, None);
        }
    }

    /// Durably journals a dispatch intent (`dispatchIntent: { deliveryIds }`) on each queued entry of
    /// `attempt_id` before steer bytes are exposed to the wire or stdin.
    fn journal_steer_intent(&mut self, attempt_id: AttemptId, reply: SteerIntentReply) {
        let Some(attempt) = self.steer_attempts.get_mut(&attempt_id) else {
            let _ = reply.send(Err(RunError::NotApplied));
            return;
        };
        if attempt.kind == SteerAttemptKind::Native {
            let _ = reply.send(Err(RunError::NotApplied));
            return;
        }
        let mut updates: Vec<(String, Value)> = Vec::with_capacity(attempt.qids.len());
        for qid in &attempt.qids {
            if let Some(q) = self.projected.queue.iter().find(|q| q.qid == qid.as_str())
                && super::super::control::is_user_prompt_entry(&q.entry)
            {
                let mut entry = q.entry.clone();
                entry[super::super::control::DISPATCH_INTENT] = json!({ "deliveryIds": attempt.delivery_ids_of(qid.as_str()) });
                updates.push((qid.as_str().to_owned(), entry));
            }
        }
        attempt.intent_journaled = true;
        if updates.is_empty() {
            let _ = reply.send(Ok(None));
            return;
        }
        let durable = self.write_queue_updates(updates, true);
        let _ = reply.send(Ok(durable));
    }

    /// The queue entries `updates` rewrites, as one unit of control records; with `ack`, the receiver the unit's last durable
    /// record answers once written.
    pub(super) fn write_queue_updates(&mut self, updates: Vec<(String, Value)>, ack: bool) -> Option<oneshot::Receiver<Result<(), RunError>>> {
        let first = self.outbox.next_id();
        self.outbox.begin_unit(false);
        for (qid, entry) in updates {
            let display = Display::Queued(self.deps.transcript.queued(&qid, &entry));
            let record = Record::Queue(QueueRecord { qid: id(&qid), action: QueueAction::Update, reason: None, op: None, entry: Some(Slot::Inline(entry)) });
            self.accept_record(record, Class::Control, display, Vec::new(), Vec::new());
        }
        let durable = if ack && let Some(entry) = self.outbox.last_durable_mut(first) {
            let (ack_tx, ack_rx) = oneshot::channel();
            entry.effects.push(Effect::MarkAck(ack_tx));
            Some(ack_rx)
        } else {
            None
        };
        self.outbox.end_unit();
        durable
    }

    /// The reply a steer delivery commits ahead of its rows, as the run's own commit of it would be.
    fn commit_steer_before(&mut self, turn: &TurnId, before: (ItemCommit, RowFacts)) {
        let (mut item, facts) = before;
        let is_assistant = item.role.as_deref() == Some("assistant");
        if is_assistant {
            self.stamp_provisional_tool_identities(&mut item.body);
        }
        let display = self.row_display(item.role.as_deref(), &item.body);
        if item.model
            && matches!(item.role.as_deref(), Some("user" | "assistant"))
            && self.active(turn)
            && let Some(active) = self.cell.run.load().as_ref()
        {
            active.unsaved_messages.fetch_add(1, SeqCst);
        }
        if let Ok(record) = self.item_record(turn, item, facts, None) {
            if let (Record::Item(row), Some(run)) = (&record, self.run.as_mut().filter(|r| &r.turn == turn))
                && row.model
            {
                run.last_model = Some(row.clone());
            }
            self.accept_record(record, Class::Normal, display, Vec::new(), Vec::new());
            if is_assistant && self.active(turn) {
                self.withdraw_live_tool_calls(turn);
            }
        }
    }

    /// A steered input's user row, committed to `turn`.
    fn commit_steer_row(&mut self, turn: &TurnId, body: Value, facts: RowFacts) {
        let item =
            ItemCommit { iid: mixdog_core_api::ids::ItemId::from(new_id()), role: Some("user".to_owned()), model: true, visible: true, body, prompt: None };
        let display = self.row_display(item.role.as_deref(), &item.body);
        if self.active(turn)
            && let Some(active) = self.cell.run.load().as_ref()
        {
            active.unsaved_messages.fetch_add(1, SeqCst);
        }
        if let Ok(record) = self.item_record(turn, item, facts, None) {
            if let (Record::Item(row), Some(run)) = (&record, self.run.as_mut().filter(|r| &r.turn == turn))
                && row.model
            {
                run.last_model = Some(row.clone());
            }
            self.accept_record(record, Class::Normal, display, Vec::new(), Vec::new());
        }
    }

    /// Single terminal transition for a steer reservation. A stale or duplicate finish is a no-op and
    /// cannot touch a newer attempt.
    pub(super) fn finish_steer_attempt(&mut self, attempt_id: AttemptId, outcome: DeliveryOutcome, reply: Option<SteerFinishReply>) {
        self.finish_steer_attempt_inner(attempt_id, outcome, reply, true);
    }

    fn finish_steer_attempt_inner(&mut self, attempt_id: AttemptId, outcome: DeliveryOutcome, reply: Option<SteerFinishReply>, start_next: bool) {
        let Some(attempt) = self.steer_attempts.get(&attempt_id) else {
            if let Some(reply) = reply {
                let _ = reply.send(Ok(Vec::new()));
            }
            return;
        };
        if attempt.kind == SteerAttemptKind::Native && !matches!(outcome, DeliveryOutcome::NotSent) {
            if let Some(reply) = reply {
                let _ = reply.send(Err(RunError::NotApplied));
            }
            return;
        }
        let Some(attempt) = self.steer_attempts.remove(&attempt_id) else { return };
        for qid in &attempt.qids {
            if self.sending_steers.get(qid.as_str()).is_some_and(|owner| *owner == attempt_id) {
                self.sending_steers.remove(qid.as_str());
            }
        }
        match outcome {
            DeliveryOutcome::Flushed => {
                // Commit exactly the frozen qids, rows, and optional deferred assistant reply to the original turn
                // regardless of current route (`pendingRoute`) or whether the turn is still running.
                let chain_before = self.cell.turn_chain.snapshot();
                for meta in &attempt.chain_metas {
                    self.cell.turn_chain.raise(Some(meta));
                }
                self.steer_marked.retain(|qid| !attempt.qids.contains(qid));
                if let Some(before) = attempt.before.as_ref() {
                    self.note_committed_texts(&before.0);
                    self.mark_committing(&attempt.turn, &before.0);
                }
                let first = self.outbox.next_id();
                self.outbox.begin_unit(false);
                if let Some(before) = attempt.before {
                    self.commit_steer_before(&attempt.turn, *before);
                }
                self.finish_steers(&attempt.turn, &attempt.qids, &[]);
                for (_, body, facts) in attempt.frozen_rows {
                    self.commit_steer_row(&attempt.turn, body, facts);
                }
                self.commit_turn_chain(first, chain_before);
                let durable = if reply.is_some()
                    && let Some(entry) = self.outbox.last_durable_mut(first)
                {
                    let (ack_tx, ack_rx) = oneshot::channel();
                    entry.effects.push(Effect::MarkAck(ack_tx));
                    Some(ack_rx)
                } else {
                    None
                };
                self.outbox.end_unit();
                if !self.active(&attempt.turn) && self.sending_steers.is_empty() {
                    self.try_unload();
                }
                if let Some(reply) = reply {
                    answer_steer_finish(reply, durable, attempt.inputs);
                }
            }
            DeliveryOutcome::NotSent => {
                self.cell.stop_latches.unclaim(&self.id, &attempt.turn, &attempt.identities);
                // Proven pre-exposure failure: clear any dispatch intent written by THIS attempt for ordinary
                // entries, and re-hold previously-uncertain user prompts so a failed resend never leaves them
                // unheld at priority `now`.
                let updates: Vec<(String, Value)> = attempt
                    .qids
                    .iter()
                    .filter_map(|qid| {
                        let q = self.projected.queue.iter().find(|q| q.qid == qid.as_str())?;
                        if attempt.previously_uncertain.contains(qid.as_str()) && super::super::control::is_user_prompt_entry(&q.entry) {
                            let mut entry = q.entry.clone();
                            hold_uncertain_prompt(&mut entry, || attempt.delivery_ids_of(qid.as_str())).then(|| (qid.as_str().to_owned(), entry))
                        } else if attempt.intent_journaled && super::super::control::is_delivery_uncertain(&q.entry) {
                            let mut entry = q.entry.clone();
                            if let Some(obj) = entry.as_object_mut() {
                                obj.shift_remove(super::super::control::DISPATCH_INTENT);
                            }
                            Some((qid.as_str().to_owned(), entry))
                        } else {
                            None
                        }
                    })
                    .collect();
                let durable = if updates.is_empty() { None } else { self.write_queue_updates(updates, reply.is_some()) };
                let active = self.active(&attempt.turn);
                self.steer_marked
                    .retain(|qid| !attempt.previously_uncertain.contains(qid.as_str()) && (active || self.sending_steers.contains_key(qid.as_str())));
                self.sync_wake_pending();
                if start_next && self.run.is_none() {
                    self.start_next_queued();
                    self.try_unload();
                }
                if let Some(reply) = reply {
                    answer_steer_finish(reply, durable, Vec::new());
                }
            }
            DeliveryOutcome::PossiblySent => {
                self.cell.stop_latches.unclaim(&self.id, &attempt.turn, &attempt.identities);
                // Keep the durable `dispatchIntent` and mark user prompts held (`HELD_BY_STOP` + `priority: "later"`)
                // so they are neither dequeued as delivered nor auto-resent on turn end, restart, or reconnect; the
                // user may send them again (preserving deliveryIds) or remove them. Non-user entries (task
                // notifications) are never held and return to the ordinary queue.
                let ensures: Vec<(String, Value)> = attempt
                    .qids
                    .iter()
                    .filter_map(|qid| {
                        let q = self.projected.queue.iter().find(|q| q.qid == qid.as_str())?;
                        let mut entry = q.entry.clone();
                        let changed = if super::super::control::is_user_prompt_entry(&entry) {
                            hold_uncertain_prompt(&mut entry, || attempt.delivery_ids_of(qid.as_str()))
                        } else {
                            release_held_entry(&mut entry)
                        };
                        changed.then(|| (qid.as_str().to_owned(), entry))
                    })
                    .collect();
                let durable = if ensures.is_empty() { None } else { self.write_queue_updates(ensures, reply.is_some()) };
                let active = self.active(&attempt.turn);
                self.steer_marked.retain(|qid| !attempt.qids.contains(qid) && (active || self.sending_steers.contains_key(qid.as_str())));
                self.sync_wake_pending();
                if self.run.is_none() {
                    self.start_next_queued();
                    self.try_unload();
                }
                if let Some(reply) = reply {
                    answer_steer_finish(reply, durable, Vec::new());
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_consume_steers(
        &mut self,
        turn: TurnId,
        request: DrainRequest,
        qids: Vec<QueuedId>,
        now_ms: i64,
        before: Option<Box<ItemCommit>>,
        cancel: CancellationToken,
        gate: Arc<super::super::run::SteerConsumeGate>,
        reply: super::super::run::SteerConsumeReply,
    ) {
        if !self.active(&turn) {
            let _ = reply.send(Ok((Vec::new(), None)));
            return;
        }
        if qids.is_empty() {
            self.sync_wake_pending();
            let _ = reply.send(Ok((Vec::new(), None)));
            return;
        }
        if reply.is_closed() || cancel.is_cancelled() || !gate.is_pending() || self.run.as_ref().is_some_and(|run| run.token.is_cancelled()) {
            let _ = reply.send(Err(RunError::Cancelled));
            return;
        }
        let preview = self.preview_steers(request, Some(&qids), true);
        if preview.is_empty() {
            self.sync_wake_pending();
            let _ = reply.send(Ok((Vec::new(), None)));
            return;
        }
        let rows = self.steer_rows(preview, request.stage, now_ms, before);
        if rows.rows.is_empty() && rows.before.is_none() {
            self.finish_consume_steers(turn, request, qids, now_ms, cancel, gate, Ok((None, Vec::new())), reply);
            return;
        }
        let job_cancel = cancel.clone();
        self.read_steer_facts("steer-facts", "session.consume-steers", rows, &job_cancel, move |read| ProducerMsg::FinishConsumeSteers {
            turn,
            request,
            qids,
            now_ms,
            cancel,
            gate,
            prepared: read,
            reply,
        });
    }

    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    fn finish_consume_steers(
        &mut self,
        turn: TurnId,
        request: DrainRequest,
        qids: Vec<QueuedId>,
        now_ms: i64,
        cancel: CancellationToken,
        gate: Arc<super::super::run::SteerConsumeGate>,
        prepared: Result<(Option<Box<(ItemCommit, RowFacts)>>, Vec<(Vec<QueuedId>, Value, RowFacts)>), CoreError>,
        reply: super::super::run::SteerConsumeReply,
    ) {
        if !self.active(&turn) {
            let _ = reply.send(Ok((Vec::new(), None)));
            return;
        }
        if qids.is_empty() {
            self.sync_wake_pending();
            let _ = reply.send(Ok((Vec::new(), None)));
            return;
        }
        let cancelled = || reply.is_closed() || cancel.is_cancelled() || self.run.as_ref().is_some_and(|run| run.token.is_cancelled());
        if cancelled() || !gate.is_pending() {
            let _ = reply.send(Err(RunError::Cancelled));
            return;
        }
        let (prepared_before, mut prepared): (Option<Box<(ItemCommit, RowFacts)>>, std::collections::HashMap<Vec<QueuedId>, (Value, RowFacts)>) = match prepared
        {
            Ok((before, rows)) => (before, rows.into_iter().map(|(ids, body, facts)| (ids, (body, facts))).collect()),
            Err(error) => {
                tracing::warn!(thread = %self.id, "steered rows were not committed: facts could not be read ({error:?})");
                let _ = reply.send(Err(RunError::NotApplied));
                return;
            }
        };
        // Cross the commit point atomically after re-checking cancellation right before mutating state or outbox:
        // checking both before and after `try_commit` ensures a concurrent cancel cannot race past `PENDING`.
        if cancelled() || !gate.try_commit() || cancelled() {
            let _ = reply.send(Err(RunError::Cancelled));
            return;
        }
        let max_priority = request.max_priority;
        let mut candidate_steered: Vec<(Vec<String>, QueuedId, Value, SteerInput)> = Vec::new();
        for qid in self.steer_candidates(Some(&qids)) {
            let Some(entry) = self.eligible_steer_entry(&qid, max_priority) else {
                continue;
            };
            let delivered = if super::super::goal_lane::is_goal_entry(&entry) { Ok(self.late_delivery(&entry)) } else { self.deliverable_entry(&entry) };
            let delivered = match delivered {
                Ok(delivered) => delivered,
                Err(why) => {
                    self.refuse_queued(qid.as_str(), &entry, &why);
                    self.steer_marked.retain(|marked| marked.as_str() != qid.as_str());
                    continue;
                }
            };
            let steered = pending::steered(qid.clone(), &delivered);
            if !prepared.contains_key(&steered.queued_ids) && steer_row_body(&steered, request.stage, now_ms).is_some() {
                continue;
            }
            let Some(identities) = self.steer_claim_identities(qid.as_str(), &entry) else {
                continue;
            };
            candidate_steered.push((identities, qid, entry, steered));
        }
        let steered_qids: Vec<QueuedId> = candidate_steered.iter().map(|(_, qid, _, _)| qid.clone()).collect();
        let mut candidate_rest: Vec<(Vec<String>, QueuedId, Value)> = Vec::new();
        if !self.route_held() {
            let rest: Vec<_> = self.drain_rest(&steered_qids, max_priority).into_iter().filter(|q| Self::queued_matches_filter(q, Some(&qids))).collect();
            if Self::rest_deliverable_at_stage(request.stage, &rest) {
                let durable = self.durable_rest(&rest);
                let mut refused: Vec<(QueuedId, Value, String)> = Vec::new();
                let deliverable: Vec<(QueuedId, Value)> = durable
                    .into_iter()
                    .filter_map(|(qid, entry)| {
                        if super::super::goal_lane::is_goal_entry(&entry) {
                            return None;
                        }
                        match self.deliverable_entry(&entry) {
                            Ok(delivered) => Some((qid, delivered)),
                            Err(why) => {
                                refused.push((qid, entry, why));
                                None
                            }
                        }
                    })
                    .collect();
                for (qid, entry, why) in refused {
                    self.refuse_queued(qid.as_str(), &entry, &why);
                }
                for (qid, entry) in deliverable {
                    let single = pending::groups(std::slice::from_ref(&(qid.clone(), entry.clone())));
                    if !single.iter().all(|input| prepared.contains_key(&input.queued_ids) || steer_row_body(input, request.stage, now_ms).is_none()) {
                        continue;
                    }
                    let Some(identities) = self.steer_claim_identities(qid.as_str(), &entry) else {
                        continue;
                    };
                    candidate_rest.push((identities, qid, entry));
                }
            }
        }
        if candidate_steered.is_empty() && candidate_rest.is_empty() {
            self.sync_wake_pending();
            let _ = reply.send(Ok((Vec::new(), None)));
            return;
        }
        let steered_count = candidate_steered.len();
        let all_identities: Vec<Vec<String>> =
            candidate_steered.iter().map(|(ids, _, _, _)| ids.clone()).chain(candidate_rest.iter().map(|(ids, _, _)| ids.clone())).collect();
        let (surviving, added) = self.cell.stop_latches.claim_surviving(&self.id, &turn, &all_identities);
        if surviving.is_empty() {
            self.sync_wake_pending();
            let _ = reply.send(Ok((Vec::new(), None)));
            return;
        }
        let mut delivered_out: Vec<SteerInput> = Vec::new();
        let mut delivered_rest: Vec<(QueuedId, Value)> = Vec::new();
        for &idx in &surviving {
            if idx < steered_count {
                delivered_out.push(candidate_steered[idx].3.clone());
            } else {
                let (_, qid, entry) = &candidate_rest[idx - steered_count];
                delivered_rest.push((qid.clone(), entry.clone()));
            }
        }
        if !delivered_rest.is_empty() {
            delivered_out.extend(pending::groups(&delivered_rest));
        }
        if delivered_out.is_empty() {
            self.cell.stop_latches.unclaim(&self.id, &turn, &added);
            self.sync_wake_pending();
            let _ = reply.send(Ok((Vec::new(), None)));
            return;
        }
        let chain_before = self.cell.turn_chain.snapshot();
        let mut taken: Vec<QueuedId> = Vec::new();
        for &idx in &surviving {
            if idx < steered_count {
                let (_, qid, entry, _) = &candidate_steered[idx];
                self.cell.turn_chain.raise(pending::steered_meta(entry).as_ref());
                taken.push(qid.clone());
            }
        }
        self.steer_marked.retain(|qid| !taken.contains(qid));
        if !delivered_rest.is_empty() {
            for meta in pending::group_metas(&delivered_rest) {
                self.cell.turn_chain.raise(Some(&meta));
            }
            taken.extend(delivered_rest.into_iter().map(|(qid, _)| qid));
        }
        let out = delivered_out;
        if let Some(before) = prepared_before.as_ref() {
            self.note_committed_texts(&before.0);
            self.mark_committing(&turn, &before.0);
        }
        // Commit any deferred assistant reply, all dequeue records, steer transcript rows and the turn chain they move in one
        // atomic outbox unit so a crash can never leave a submission dequeued without its transcript row or out of order with the reply.
        let first = self.outbox.next_id();
        self.outbox.begin_unit(false);
        if let Some(before) = prepared_before {
            self.commit_steer_before(&turn, *before);
        }
        self.finish_steers(&turn, &taken, &[]);
        for input in &out {
            let Some((body, facts)) = prepared.remove(&input.queued_ids) else {
                continue;
            };
            self.commit_steer_row(&turn, body, facts);
        }
        self.commit_turn_chain(first, chain_before);
        let (ack_tx, ack_rx) = oneshot::channel();
        let durable = if let Some(entry) = self.outbox.last_durable_mut(first) {
            // Use `MarkAck` (a client-answering durability effect) so recoverable journal write failures
            // roll back the unit and return `Err(RunError::NotApplied)` instead of releasing `Ok(())`.
            entry.effects.push(Effect::MarkAck(ack_tx));
            Some(ack_rx)
        } else {
            None
        };
        self.outbox.end_unit();
        if !self.active(&turn) && self.sending_steers.is_empty() {
            self.try_unload();
        }
        let _ = reply.send(Ok((out, durable)));
    }

    /// The turn's hop and bot chain, moved from `before` by the messages of the unit begun at `first`, go with them: the header's
    /// record of them is in that unit, and a failure that withdraws the unit puts them back ([`Effect::ChainUndo`]).
    fn commit_turn_chain(&mut self, first: u64, before: super::super::delegation::TurnChain) {
        self.sync_turn_chain();
        let after = self.cell.turn_chain.snapshot();
        if after != before
            && let Some(entry) = self.outbox.last_durable_mut(first)
        {
            entry.effects.push(Effect::ChainUndo { before, after });
        }
    }

    fn finish_steers(&mut self, turn: &TurnId, taken: &[QueuedId], dropped: &[QueuedId]) {
        let _ = self.finish_steers_recorded(turn, taken, dropped, false);
    }

    fn finish_steers_recorded(&mut self, turn: &TurnId, taken: &[QueuedId], dropped: &[QueuedId], defer_routines: bool) -> FinishedSteers {
        let mut delta = FinishedSteers::default();
        for qid in taken {
            // A completion the listener already showed comes back as the turn's row
            // with no row of its own (`suppressDisplay`); so does a notice the Goal lane queued
            // for the model alone, which has no execution to name: its queue id stands for it.
            if let Some(q) = self.acked.queue.iter().find(|q| q.qid == qid.as_str()) {
                // A host submission steered in settles with this turn (`turnSettlements.set(epoch, ...)`,
                // `steering.mjs:219`).
                let submission = q.entry.pointer("/options/clientSubmissionId").and_then(Value::as_str).unwrap_or_default();
                // Whatever a boundary injects (a prompt, a completion, a Goal notice) is the running turn's own work from here: its
                // identities join the run's, so a Stop of the run, or a targeted Stop of one of them, finds it.
                if let Some(run) = self.run.as_mut().filter(|r| &r.turn == turn) {
                    let qid_str = qid.as_str().to_owned();
                    run.work.qids.push(qid_str.clone());
                    delta.qids.push(qid_str.clone());
                    if !submission.is_empty() && !run.work.submissions.iter().any(|owned| owned == submission) {
                        run.work.submissions.push(submission.to_owned());
                        delta.submissions.push(submission.to_owned());
                    }
                    let submissions = Some(submission.to_owned()).filter(|id| !id.is_empty()).into_iter().collect();
                    run.injected.push(WorkRef { id: qid_str.clone(), qids: vec![qid_str.clone()], submissions, handback: None });
                    delta.injected_ids.push(qid_str);
                }
                let joined = self.cell.routine_starts.lock().unwrap_or_else(|p| p.into_inner()).remove(submission);
                if let Some(start) = joined {
                    if defer_routines {
                        delta.routines.push((submission.to_owned(), start));
                    } else if let Some(run) = self.run.as_mut().filter(|r| &r.turn == turn) {
                        (start.on_start)();
                        run.joined.push(start.done);
                    }
                }
                let suppressed_key = suppressed_execution(&q.entry)
                    .or_else(|| (q.entry.get("suppressDisplay") == Some(&Value::Bool(true))).then(|| qid.as_str().to_owned()));
                if let Some(key) = suppressed_key
                    && self.suppressed.insert(key.clone())
                {
                    delta.suppressed.push(key);
                }
            }
        }
        for qid in taken.iter().chain(dropped) {
            self.sending_steers.remove(qid.as_str());
            self.accept_record(dequeue(qid.as_str()), Class::Control, Display::None, Vec::new(), Vec::new());
        }
        self.sync_wake_pending();
        delta
    }

    /// Whether `rest` (the non-steered queue entries within priority) is eligible for delivery at `stage`
    /// (`stage === 'terminal' || pendingQueueHoldsOnlyNotifications(sessionId)`). Shared by `take_steers`,
    /// `preview_steers`, `finish_consume_steers`, and the notification wake check so a wake fires if and only if the
    /// `PreSend` boundary will deliver it.
    fn rest_deliverable_at_stage(stage: DrainStage, rest: &[&super::super::state::Queued]) -> bool {
        !rest.is_empty() && (stage == DrainStage::Terminal || rest.iter().all(|q| completions::is_notification(&q.entry)))
    }

    /// Whether a queued entry is a user message (as opposed to a task notification, Goal entry, slash command,
    /// pending resume, or runtime meta prompt such as a Goal deadline warning).
    fn is_user_wake_entry(entry: &Value) -> bool {
        !completions::is_notification(entry)
            && !super::super::goal_lane::is_goal_entry(entry)
            && !pending::is_slash_entry(entry)
            && entry.get("isMeta") != Some(&Value::Bool(true))
            && entry.get("mode").and_then(Value::as_str) != Some("pending-resume")
    }

    /// What a `PreSend` drain at `Priority::Next` will deliver to the running turn right now:
    /// `(has_deliverable_user_prompt, deliverable_wakes)` where `deliverable_wakes` lists durable non-user entries
    /// (runtime meta prompts such as Goal deadline warnings, and non-channel unreceipted completion notifications) in
    /// queue order as `(qid, task_id)`. Driven by [`Self::preview_steers`] so waits end if and only if the drain will
    /// take the entry at this step.
    pub(super) fn presend_deliverables(&self) -> (bool, Vec<(String, Option<String>)>) {
        if self.run.as_ref().is_none_or(|run| run.token.is_cancelled()) {
            return (false, Vec::new());
        }
        let route_held = self.projected.header.get("pendingRoute").is_some_and(Value::is_object);
        let preview = self.preview_steers(DrainRequest { stage: DrainStage::PreSend, max_priority: Priority::Next }, None, true);
        let mut has_user_prompt = false;
        let mut out = Vec::new();
        for input in preview {
            let Some(queued) = self.acked.queue.iter().find(|q| Self::queued_matches_filter(q, Some(&input.queued_ids))) else {
                continue;
            };
            match input.mode {
                super::super::run::SteerMode::Prompt => {
                    if Self::is_user_wake_entry(&queued.entry) {
                        has_user_prompt = true;
                    } else {
                        out.push((queued.qid.clone(), None));
                    }
                }
                super::super::run::SteerMode::TaskNotification => {
                    if route_held
                        || completions::is_channel(&queued.entry)
                        || queued.entry.get("notificationKind").and_then(Value::as_str) != Some(completions::KIND)
                        || mixdog_store::completion_receipts::contains(&self.projected.header, &queued.qid)
                    {
                        continue;
                    }
                    let task_id = input
                        .execution
                        .as_ref()
                        .and_then(|e| e.get("id"))
                        .and_then(Value::as_str)
                        .map(mixdog_js::js_trim)
                        .filter(|id| !id.is_empty())
                        .map(str::to_owned);
                    out.push((queued.qid.clone(), task_id));
                }
            }
        }
        (has_user_prompt, out)
    }

    /// Refreshes the session's wake snapshot (`ControlCell::wake` and `WakeHub::user_pending`) from the current queue
    /// and what the next `PreSend` drain will take.
    fn refresh_wake_state(&self) -> (bool, Vec<(String, Option<String>)>) {
        let user_pending = self.projected.queue.iter().any(|q| {
            !self.queued_stopped(q)
                && !self.sending_steers.contains_key(&q.qid)
                && within_priority(&q.entry, Priority::Next)
                && Self::is_user_wake_entry(&q.entry)
        });
        let (deliverable_user, deliverable) = self.presend_deliverables();
        let user_wake = user_pending || deliverable_user;
        self.deps.wakes.sync_pending(&self.id, user_wake);
        let mut wake = self.cell.wake.lock().unwrap_or_else(|e| e.into_inner());
        wake.user_pending = user_wake;
        wake.notifications = deliverable.clone();
        wake.consumed.retain(|qid| self.projected.queue.iter().any(|q| q.qid == *qid));
        let super::super::control::SessionWake { consumed, broadcasted, .. } = &mut *wake;
        broadcasted.retain(|qid| consumed.contains(qid) || deliverable.iter().any(|(id, _)| id == qid));
        drop(wake);
        (user_wake, deliverable)
    }

    fn signal_notification_wake(&self, qid: &str, task_id: Option<&str>) {
        {
            let mut wake = self.cell.wake.lock().unwrap_or_else(|e| e.into_inner());
            if task_id.is_some_and(|id| wake.acknowledged_tasks.contains(id)) || !wake.broadcasted.insert(qid.to_owned()) {
                return;
            }
        }
        if self.deps.wakes.notification(&self.id, task_id) > 0 {
            self.cell.wake.lock().unwrap_or_else(|e| e.into_inner()).consumed.insert(qid.to_owned());
        }
    }

    /// Releases passive waits of the running turn once a queued completion notification is durable and deliverable to it.
    pub(super) fn wake_queued_notification(&self, qid: &str, _task_id: Option<&str>) {
        let (_user_pending, deliverable) = self.refresh_wake_state();
        if let Some((_, task_id)) = deliverable.iter().find(|(id, _)| id == qid) {
            self.signal_notification_wake(qid, task_id.as_deref());
        }
    }

    /// The waits' gate as the queue stands now: a user message deliverable to the running turn (`now`/`next`) keeps a
    /// `task wait` from starting until it is delivered or gone (`later` messages wait for the turn to end); deliverable
    /// non-user entries (meta prompts and completion notifications) are kept in sync with the queue and signal active
    /// waits whenever a newly deliverable entry can now be taken by `PreSend`.
    pub(super) fn sync_wake_pending(&self) {
        let (_user_pending, deliverable) = self.refresh_wake_state();
        for (qid, task_id) in &deliverable {
            self.signal_notification_wake(qid, task_id.as_deref());
        }
    }

    /// Clears wake state at a turn boundary so nothing carries over between turns.
    pub(super) fn reset_wake_state(&self) {
        self.deps.wakes.reset(&self.id);
        self.cell.wake.lock().unwrap_or_else(|e| e.into_inner()).reset();
    }

    /// The queue a drain leaves past what it took (`taken`): not steered, not claimed by a wake, within the drain's priority
    /// (entries beyond it wait for the turn to end), most urgent first.
    fn drain_rest(&self, taken: &[QueuedId], max_priority: Priority) -> Vec<&super::super::state::Queued> {
        let mut rest: Vec<&super::super::state::Queued> = self
            .projected
            .queue
            .iter()
            .filter(|q| {
                !taken.iter().any(|t| t.as_str() == q.qid)
                    && !self.steer_marked.iter().any(|s| s.as_str() == q.qid)
                    && !self.sending_steers.contains_key(q.qid.as_str())
                    && !self.queued_stopped(q)
                    && !super::super::control::is_held_by_stop(&q.entry)
                    && within_priority(&q.entry, max_priority)
                    && !pending::is_slash_entry(&q.entry)
            })
            .collect();
        rest.sort_by_key(|q| priority_rank(&q.entry));
        rest
    }

    /// The durable entries of `rest`, as the acknowledged queue holds them: memory never runs ahead of disk.
    fn durable_rest(&self, rest: &[&super::super::state::Queued]) -> Vec<(QueuedId, Value)> {
        rest.iter().filter_map(|q| self.acked.queue.iter().find(|a| a.qid == q.qid).map(|a| (QueuedId::from(a.qid.as_str()), a.entry.clone()))).collect()
    }

    fn accept_compacted(
        &mut self,
        turn: TurnId,
        compaction: super::super::run::Compaction,
        header: Option<super::super::run::DeferredHeader>,
        ack: oneshot::Sender<Result<(), RunError>>,
    ) {
        // An empty turn id is no turn: a manual compaction's commit (`commit_compaction`).
        if !turn.as_str().is_empty() && !self.active(&turn) {
            let _ = ack.send(Err(RunError::NotApplied));
            return;
        }
        self.transcript_rewritten = true;
        // Older debounced usage updates must land before the compaction's header reset so run settlement cannot restore stale token counts.
        self.save_usage();
        // The reset, the replacement and the header are one unit: a manual commit refused for a failed save leaves
        // none of them to be written later.
        self.outbox.begin_unit(false);
        // A compaction that changed the context drops the provider continuation
        // (`compaction-runner.mjs:701`).
        if let Some(reset) = self.provider_state_change(None) {
            self.accept_record(reset, Class::Normal, Display::None, Vec::new(), Vec::new());
        }
        // A caller that states the header (the manual compaction's `compactionRecord`) writes it with
        // the compaction, `compactCount` included (`compaction-runner.mjs:505`). The pre-send pass states
        // none: its count is the telemetry's (`rememberCompactTelemetry`, `compact-policy.mjs:877`), written
        // once by the pass's own `pass_change`.
        let cid = new_id();
        // An agent-mode session compacts silently: no divider, live or in its archive (`divider = !isAgentModeSession`,
        // `compaction-archive-capture.mjs:798`; `ask-turn-loop-options.mjs:202`). A compaction the session tool
        // scheduled runs after the turn with no host listening (`session.compact()`, `compaction-gate.mjs`): it shows
        // nothing live either.
        let silent = self.agent_mode();
        let shown_live = !silent && !(turn.as_str().is_empty() && self.after_compaction.is_some());
        // The divider shows live where the compaction happened (`compactionDivider`), as it reads from its record:
        // the divider alone.
        let divider = super::super::transcript::divider_item(&cid, Some(compaction.at));
        let note =
            Note::new("item/completed", &ItemNotificationParams { thread_id: self.id.clone(), turn_id: turn.clone(), item: divider.clone(), room_view: None });
        let record = Record::Compacted(CompactedRecord {
            cid: id(&cid),
            summary_iid: None,
            op: None,
            at: Some(compaction.at),
            dropped_count: Some(compaction.dropped_count),
            dropped: compaction.dropped.map(|d| CompactedDropped { message_ids: d.message_ids, call_ids: d.call_ids }),
            silent: silent.then_some(true),
            replacement: Slot::Inline(compaction.replacement.into_iter().map(|(iid, body)| ReplacementEntry { iid: iid.as_str().to_owned(), body }).collect()),
        });
        // The header is computed after the replacement is in, as Node stamps `committedAt` after the transcript and
        // provider-state mutations (`compaction-runner.mjs:695-749`); its record follows the compaction's, and the
        // caller's ack rides the last record, so the header is durable when the commit answers.
        // A turn's compaction owes its session's rebuilt prompt a fold: marked in the compaction's unit (merged into
        // any caller-supplied header change), so the rewritten history is never stored without it, and cleared by the
        // fold the run takes next. A turn that ends or a process that stops in between leaves it to the next turn start.
        let folds = self.projected.header.get("promptIdentity").is_some_and(Value::is_object);
        let header: Option<super::super::run::DeferredHeader> = match header {
            Some(header) if !turn.as_str().is_empty() && folds => Some(Box::new(move |current| {
                let mut change = header(current);
                change.set.entry("compactionFoldPending".to_owned()).or_insert(Value::Bool(true));
                change
            })),
            Some(header) => Some(header),
            None => folds.then(|| -> super::super::run::DeferredHeader {
                Box::new(|_| HeaderChange { set: [("compactionFoldPending".to_owned(), Value::Bool(true))].into_iter().collect(), ..Default::default() })
            }),
        };
        // A manual compaction's commit awaits its save (`commitCompaction`): a failed save fails it, as a close's mark.
        let ack = if turn.as_str().is_empty() { Effect::MarkAck(ack) } else { Effect::ItemAck(ack) };
        let (compaction_ack, header_ack) = if header.is_some() { (Vec::new(), vec![ack]) } else { (vec![ack], Vec::new()) };
        let (display, notes) = if shown_live { (Display::Items(vec![Shown::Item(divider)]), vec![note]) } else { (Display::None, Vec::new()) };
        self.accept_record(record, Class::Normal, display, notes, compaction_ack);
        if let Some(header) = header {
            let change = header(&self.projected.header);
            self.accept_record(Record::Meta(MetaRecord { op: None, change: Slot::Inline(change) }), Class::Normal, Display::None, Vec::new(), header_ack);
        }
        self.outbox.end_unit();
    }
}
