//! Run producers: committing items and applying producer messages; the steer drains are in [`steer`].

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
use mixdog_services::memory::ingest_shape::conversation_row;
use mixdog_services::memory::ingest_shape::with_item_id;

use super::*;

mod steer;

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
    let mut row = mixdog_agent::message_row::row_of(&message);
    mixdog_agent::message_row::keep_file_fields(&mut row, &mut input.content.as_array().cloned().unwrap_or_default());
    Some(row)
}

/// What storing `record` owes the watched transcript: a reply, and a message taken into a turn under way (the turn writes
/// only its own prompt). Whether memory keeps it is read off its line, as a turn's prompt is.
pub(super) fn transcribed(record: &Record) -> Vec<Effect> {
    let Record::Item(ItemRecord { iid, role, model, body: Slot::Inline(body), .. }) = record else { return Vec::new() };
    let row = if mixdog_protocol::message_class::meta_source(body) == Some("steering") {
        body.clone()
    } else if *model && role.as_ref().is_some_and(|role| role.as_str() == "assistant") {
        let Some(said) = conversation_row(body) else { return Vec::new() };
        said
    } else {
        return Vec::new();
    };
    vec![Effect::Transcribe { row: with_item_id(row, iid.as_str()) }]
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
    /// A log that takes no write never takes them: nothing is waited for.
    pub(super) fn when_writes_landed(&mut self, tx: oneshot::Sender<Result<(), RunError>>) {
        if self.acked.takes_no_write() {
            let _ = tx.send(Ok(()));
            return;
        }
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
                if self.turn_closed_to_commits(&turn) {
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
                    self.producers
                        .put(place, PreparedProducer::Job(Box::new(JobDone::SteerCommitFacts { place, turn, attempt_id, prepared: Ok(Vec::new()), ack })));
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
            ProducerMsg::Section(Section::ShellJobs(strip)) => {
                let unreported = super::super::goal_lane::shell_ended_unreported(self.projected.sections.shell_jobs.as_ref(), &strip);
                self.accept_view(Change::Section(Section::ShellJobs(strip)), Vec::new());
                if unreported && self.goal_active() {
                    self.schedule_goal_continuation();
                }
            }
            ProducerMsg::Section(section) => {
                // The run goes on with another model: its calls are not the ones shown so far.
                if matches!(&section, Section::Route(route) if route.session_model.is_some()) {
                    self.pass_cards();
                }
                self.accept_view(Change::Section(section), Vec::new());
            }
            ProducerMsg::ItemStarted { turn, mut item } => {
                if !self.active(&turn) {
                    return;
                }
                if let ThreadItem::Reasoning { meta, .. } = &mut item {
                    meta.at.get_or_insert(self.deps.clock.now_ms());
                    if super::super::run::Thought::redacted_in(meta)
                        && let Some(run) = self.run.as_mut()
                    {
                        run.live.thought_line();
                    }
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
                    &ItemNotificationParams { thread_id: self.id.clone(), turn_id: turn.clone(), item: item.clone(), room_view: None, texts: Vec::new() },
                );
                self.accept_view(Change::ItemStarted { turn, item, name: None }, vec![note]);
            }
            ProducerMsg::Delta { item, text, method, params } => {
                // Text or reasoning: visible output (`isVisibleStreamProgress`).
                self.visible_progress();
                self.stream_heartbeat();
                let now = self.deps.clock.now_ms();
                // Whitespace is not output (`onTextDelta` marks the prompt committed only for text that trims to something).
                if matches!(method, "item/agentMessage/delta" | "item/reasoning/textDelta") && !mixdog_js::js_trim(&text).is_empty() {
                    let said = method == "item/agentMessage/delta";
                    if said {
                        self.prompt_shown();
                    }
                    // The retry says or thinks something first: its calls come below that, and none takes a card above it. A
                    // text begins again where those cards stood, which clients place it after.
                    if self.pass_cards()
                        && said
                        && let Some(live) = self.projected.live.iter().find(|live| *live.item.id() == item).cloned()
                    {
                        let begun = ItemNotificationParams {
                            thread_id: self.id.clone(),
                            turn_id: live.turn.clone(),
                            item: live.item.clone(),
                            room_view: None,
                            texts: Vec::new(),
                        };
                        self.accept_view(Change::ItemStarted { turn: live.turn, item: live.item, name: None }, vec![Note::new("item/started", &begun)]);
                    }
                }
                let mut figure = None;
                let mut output = None;
                if let Some(run) = self.run.as_mut() {
                    match method {
                        "item/agentMessage/delta" => run.live.text(&text, now),
                        "item/reasoning/textDelta" => run.live.reasoning(&text, now),
                        _ => {}
                    }
                    // `onTextDelta` / `onReasoningDelta`: the text joins the call's live figure after it is appended.
                    if matches!(method, "item/agentMessage/delta" | "item/reasoning/textDelta") {
                        figure = run.live_call.text(&text, now);
                        output = run.live_output.streamed(mixdog_js::token_estimate::token_units(&text), now);
                    }
                }
                let note = Note { method, params, positioned: None, figures: false };
                self.accept_view(Change::Delta { item, text }, vec![note]);
                if let Some(figure) = figure {
                    self.patch_spinner([("liveCall", figure)]);
                }
                self.publish_live(output);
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
            ProducerMsg::Header { turn, change, untitled_only, ack } => {
                if !self.active(&turn) {
                    let _ = ack.send(Err(RunError::NotApplied));
                    return;
                }
                let header = &self.projected.header;
                if untitled_only && super::super::session_title::keeps_title(header) {
                    drop(ack.send(Ok(())));
                    return;
                }
                let set: serde_json::Map<String, Value> = change.set.into_iter().filter(|(key, value)| header.get(key) != Some(value)).collect();
                let unset: Vec<String> = change.unset.into_iter().filter(|key| header.contains_key(key)).collect();
                if set.is_empty() && unset.is_empty() {
                    drop(ack.send(Ok(())));
                    return;
                }
                let record = Record::Meta(MetaRecord { op: None, change: Slot::Inline(HeaderChange { set, unset, ..Default::default() }) });
                self.accept_record(record, Class::Normal, Display::None, Vec::new(), vec![Effect::ItemAck(ack)]);
            }
            ProducerMsg::Compacted { turn, compaction, header, pass, ack } => {
                self.accept_compacted(turn, compaction, header, pass, ack);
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
                if let Some(run) = &self.run {
                    run.notice.take();
                }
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
                // A compaction the turn made leaves with it.
                if let Some(before) = self.run.as_ref().and_then(|run| run.before_compaction.clone()) {
                    // A figure still waiting for its write is of the context that leaves.
                    self.save_usage();
                    let change = super::super::usage_books::uncount_compactions(&before, &self.projected.header);
                    trailing.push(Record::Meta(MetaRecord { op: None, change: Slot::Inline(change) }));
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

    fn accept_compacted(
        &mut self,
        turn: TurnId,
        compaction: super::super::run::Compaction,
        header: Option<super::super::run::DeferredHeader>,
        pass: Option<Box<mixdog_agent::env::CompactPass>>,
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
        let kept = |item: &str| compaction.replacement.iter().find(|(iid, _)| iid.as_str() == item).cloned();
        let ack = match self.run.as_ref().filter(|run| run.turn == turn) {
            Some(run) => Effect::RunCompacted(Box::new(super::super::outbox::RunCompacted {
                turn: turn.clone(),
                last: run.last_model.as_ref().and_then(|last| kept(last.iid.as_str())),
                input: kept(run.input_item.as_str()).map(|(_, body)| body),
                before: self.projected.header.clone(),
                own_pass: pass.is_some(),
                retried: false,
                ack,
            })),
            // A manual compaction's commit awaits its save (`commitCompaction`): a failed save fails it, as a close's mark.
            None => Effect::MarkAck(ack),
        };
        // The reset, the replacement and the header are one unit: a commit refused for a failed save leaves
        // none of them to be written later.
        self.outbox.begin_unit(false);
        // A compaction that changed the context drops the provider continuation
        // (`compaction-runner.mjs:701`).
        if let Some(reset) = self.provider_state_change(None) {
            self.accept_record(reset, Class::Normal, Display::None, Vec::new(), Vec::new());
        }
        // A caller that states the header (the manual compaction's `compactionRecord`) writes it with
        // the compaction, `compactCount` included (`compaction-runner.mjs:505`). A run's compaction is counted here, with its
        // time and context reading: a turn started after a crash would compact again what holds none.
        let (cid, at) = (new_id(), compaction.at);
        // An agent-mode session compacts silently: no divider, live or in its archive (`divider = !isAgentModeSession`,
        // `compaction-archive-capture.mjs:798`; `ask-turn-loop-options.mjs:202`). A compaction the session tool
        // scheduled runs after the turn with no host listening (`session.compact()`, `compaction-gate.mjs`): it shows
        // nothing live either.
        let silent = self.agent_mode();
        let shown_live = !silent && !(turn.as_str().is_empty() && self.after_compaction.is_some());
        // The divider shows live where the compaction happened (`compactionDivider`), as it reads from its record:
        // the divider alone.
        let divider = super::super::transcript::divider_item(&cid, Some(at));
        let note = Note::new(
            "item/completed",
            &ItemNotificationParams { thread_id: self.id.clone(), turn_id: turn.clone(), item: divider.clone(), room_view: None, texts: Vec::new() },
        );
        let record = Record::Compacted(CompactedRecord {
            cid: id(&cid),
            summary_iid: None,
            op: None,
            at: Some(at),
            dropped_count: Some(compaction.dropped_count),
            dropped: compaction.dropped.map(|d| CompactedDropped { message_ids: d.message_ids, call_ids: d.call_ids }),
            silent: silent.then_some(true),
            replacement: Slot::Inline(compaction.replacement.into_iter().map(|(iid, body)| ReplacementEntry { iid: iid.as_str().to_owned(), body }).collect()),
        });
        // The header is computed after the replacement is in, as Node stamps `committedAt` after the transcript and
        // provider-state mutations (`compaction-runner.mjs:695-749`); its record follows the compaction's, and the
        // caller's ack rides the last record, so the header is durable when the commit answers.
        // A turn's compaction owes its session's rebuilt prompt a fold: marked in the compaction's unit, so the rewritten history is never stored without it, and cleared by the
        // fold the run takes next. A turn that ends or a process that stops in between leaves it to the next turn start.
        let folds = self.projected.header.get("promptIdentity").is_some_and(Value::is_object);
        // A prompt that is never rebuilt says nothing of what the notices the compaction took had told.
        if !folds {
            for change in super::super::reminders::retell_notices(&self.projected.header).collect::<Vec<_>>() {
                self.accept_record(Record::Meta(MetaRecord { op: None, change: Slot::Inline(change) }), Class::Normal, Display::None, Vec::new(), Vec::new());
            }
        }
        let of_run = !turn.as_str().is_empty();
        let (compaction_ack, header_ack) = if of_run || header.is_some() { (Vec::new(), vec![ack]) } else { (vec![ack], Vec::new()) };
        let (display, notes) = if shown_live { (Display::Items(vec![Shown::Item(divider)]), vec![note]) } else { (Display::None, Vec::new()) };
        self.accept_record(record, Class::Normal, display, notes, compaction_ack);
        let stated = header.map(|header| header(&self.projected.header));
        let change = if of_run { Some(self.run_compaction_change(at, pass.as_deref(), stated, folds)) } else { stated };
        if let Some(change) = change {
            self.accept_record(Record::Meta(MetaRecord { op: None, change: Slot::Inline(change) }), Class::Normal, Display::None, Vec::new(), header_ack);
        }
        self.outbox.end_unit();
    }

    /// What a run's compaction writes into the header with its rows: its count, time and context reading, what its caller
    /// states, and the prompt's fold it owes.
    fn run_compaction_change(&self, at: i64, pass: Option<&mixdog_agent::env::CompactPass>, stated: Option<HeaderChange>, folds: bool) -> HeaderChange {
        let header = &self.projected.header;
        let books = pass.and_then(|pass| Some((pass, self.deps.compaction.books(&self.id, header)?)));
        let mut change = books.and_then(|(pass, books)| super::super::usage_books::pass_change(header, pass, &books, at as f64)).unwrap_or_default();
        super::super::usage_books::count_compaction(header, &mut change, at, pass.is_none());
        if let Some(stated) = stated {
            change.set.extend(stated.set);
            change.unset.extend(stated.unset);
            change.patch.extend(stated.patch);
        }
        if folds {
            change.set.insert("compactionFoldPending".to_owned(), Value::Bool(true));
        }
        change
    }
}
