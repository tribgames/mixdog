//! Actor-side atomic operations supporting `thread/undo/preview`, `thread/undo`, `thread/undo/abandon`, and crash recovery.

use mixdog_store::schema::bounded::Digest;
use mixdog_store::schema::bounded::Json;
use mixdog_store::schema::bounded::Text;

use super::super::undo::DurablePendingUndo;
use super::super::undo::PENDING_UNDO_KEY;
use super::super::undo::UndoAbandonBeginOutcome;
use super::super::undo::UndoActivityStamp;
use super::super::undo::UndoActorSnapshot;
use super::super::undo::UndoBeginOutcome;
use super::super::undo::UndoQueuedEntry;
use super::super::undo::UndoRunStop;
use super::super::undo::is_blocking;
use super::super::undo::pending_undo_from_header;
use super::super::undo::undo_error;
use super::super::undo::undo_scope_digest;
use super::*;
use mixdog_protocol::UndoErrorCode;

pub(super) fn map_ack(ack: oneshot::Receiver<Result<(), RunError>>, tx: oneshot::Sender<Result<(), CoreError>>) {
    tokio::spawn(async move {
        let res = match ack.await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(err)) => Err(CoreError::Internal { incident_id: format!("durability failed: {err:?}").into() }),
            Err(_) => Err(CoreError::Internal { incident_id: "durability channel closed".into() }),
        };
        let _ = tx.send(res);
    });
}

/// The header change that keeps `durable` as the pending undo, or unsets it (`None`).
fn pending_undo_change(durable: Option<&DurablePendingUndo>) -> HeaderChange {
    match durable {
        Some(durable) => {
            let mut set = serde_json::Map::new();
            set.insert(PENDING_UNDO_KEY.to_owned(), serde_json::to_value(durable).expect("DurablePendingUndo serializes"));
            HeaderChange { set, ..Default::default() }
        }
        None => HeaderChange { unset: vec![PENDING_UNDO_KEY.to_owned()], ..Default::default() },
    }
}

fn undo_op_ref(op_id: &OpId, result_val: Value) -> Option<OpRef> {
    let id_text = Text::try_from(op_id.as_str().to_owned()).ok()?;
    let method = Text::try_from("thread/undo".to_owned()).ok()?;
    let digest = Digest::try_from(ops::digest(&json!({ "opId": op_id.as_str() }))).ok()?;
    Some(OpRef { id: id_text, method, digest, audience: None, result: Json::try_from(result_val).ok() })
}

impl SessionActor {
    pub(super) fn has_unsaved_history(&self) -> bool {
        self.after_compaction.is_some()
            || (self.run.is_none() && !self.acked.runs.is_empty())
            || self.outbox.records().any(|record| matches!(record, Record::Item(_) | Record::Amend(_)))
            || self.has_unsaved_rewrite()
    }

    /// An accepted change not yet on disk that takes rows out of the history.
    pub(super) fn has_unsaved_rewrite(&self) -> bool {
        self.after_compaction.is_some() || self.outbox.records().any(|record| matches!(record, Record::Rewind(_) | Record::Compacted(_)))
    }

    fn pending_undo_note(&self, value: Option<mixdog_app_protocol::v2::thread::PendingUndoState>) -> Note {
        Note::new("thread/pendingUndo/updated", &ThreadSectionParams { thread_id: self.id.clone(), value })
    }

    /// The header keeps `durable` as the pending undo (`None`: none), told as `thread/pendingUndo/updated`.
    pub(super) fn store_pending_undo(&mut self, durable: Option<DurablePendingUndo>) {
        let meta = Record::Meta(MetaRecord { op: None, change: Slot::Inline(pending_undo_change(durable.as_ref())) });
        let note = self.pending_undo_note(durable.map(|durable| durable.public));
        self.accept_record(meta, Class::Control, Display::None, vec![note], Vec::new());
    }

    /// An undo execution or crash recovery ended ([`UndoFlightGuard`]): its waiters go on, the stored turn ends follow an undo
    /// that settled without its cut, and the queue drains unless the undo committed.
    pub(super) fn undo_flight_ended(&mut self) {
        self.undo_in_flight = false;
        self.undo_cancel = None;
        self.undo_abort_starting = false;
        self.publish_flags();
        for tx in self.undo_flight_waiters.drain(..) {
            let _ = tx.send(());
        }
        // If an undo-to-point ended without rewinding history (e.g. NeedsAttention after
        // partial file revert), sync stored TurnEnd.changes for its remaining checkpoints.
        if let Some(durable) = pending_undo_from_header(&self.acked.header)
            && !durable.conversation_cut
            && !durable.checkpoints.is_empty()
            && let Some(inbox) = self.ch.inbox.upgrade()
        {
            let (review, thread) = (self.deps.turn_review.clone(), self.id.clone());
            let checkpoints: Vec<String> = durable.checkpoints.into_iter().map(|cp| cp.checkpoint_id).collect();
            drop(mixdog_rt::spawn("undo-turn-changes-sync", TaskClass::Work, async move {
                for checkpoint_id in checkpoints {
                    let patch = match super::super::turn_snapshot::read_turn_changes_outcome(&review, thread.as_str(), &checkpoint_id).await {
                        super::super::turn_snapshot::TurnChangesOutcome::Ready(changes) => Some(TurnChangesPatch::Checkpoint { checkpoint_id, changes }),
                        super::super::turn_snapshot::TurnChangesOutcome::Missing => Some(TurnChangesPatch::Checkpoint { checkpoint_id, changes: None }),
                        super::super::turn_snapshot::TurnChangesOutcome::Unchanged => None,
                    };
                    if let Some(patch) = patch {
                        let (tx, rx) = oneshot::channel();
                        if inbox.send(Inbox::UpdateTurnEndChanges { patch, tx }).await.is_ok() {
                            let _ = rx.await;
                        }
                    }
                }
            }));
        }
        if !self.deleting && !self.pending_undo_blocking() {
            let committed = self
                .projected
                .sections
                .pending_undo
                .as_ref()
                .and_then(|p| p.receipt.as_ref())
                .is_some_and(|r| r.outcome == mixdog_app_protocol::v2::thread::UndoOutcome::Committed);
            if !committed {
                self.start_next_queued();
            }
            self.try_unload();
        }
    }

    pub(super) fn undo_activity_stamp(&self) -> UndoActivityStamp {
        UndoActivityStamp {
            history_rev: self.acked.history_rev,
            idle_acked_end: self.run.is_none().then_some(self.acked_end),
            runs_begun: self.runs_begun,
            start_seq: self.undo_start_seq,
            turns_closed: self.turns_closed as u64,
            starting: self.starting,
            settling: self.settling,
            running_turn: self.run.as_ref().map(|r| r.turn.clone()),
            queued_qids: self.projected.queue.iter().filter(|q| !mixdog_store::completion_receipts::is_queue_id(&q.qid)).map(|q| q.qid.clone()).collect(),
        }
    }

    /// Publishes the thread's undo scope ([`undo_scope_digest`]) when it moved since the last one published; true when it did.
    pub(super) fn publish_undo_scope(&mut self) -> bool {
        let queued: Vec<(String, String)> = self.projected.queue.iter().map(|q| (q.qid.clone(), Taken::of(q).text)).collect();
        let scope = undo_scope_digest(&self.undo_activity_stamp(), self.acked_end, self.has_unsaved_history(), &queued);
        if scope == self.undo_scope {
            return false;
        }
        self.undo_scope.clone_from(&scope);
        self.accept_view(Change::Section(Section::UndoScope(scope)), Vec::new());
        true
    }

    pub(super) fn undo_snapshot(&self) -> UndoActorSnapshot {
        let pending_undo = pending_undo_from_header(&self.projected.header).or_else(|| pending_undo_from_header(&self.acked.header));
        let cwd = self.projected.header.get("cwd").and_then(Value::as_str).map(mixdog_js::js_trim).filter(|s| !s.is_empty()).map(str::to_owned);
        // The preview names a prompt of images alone by their captions.
        // A routine is named as its marker row is; what the model alone reads is left unnamed.
        let named = |queued: &Queued| {
            let entry = &queued.entry;
            if let Some(trigger) = entry.pointer("/transcriptMeta/routineTrigger") {
                return ["name", "event"].iter().filter_map(|key| trigger[*key].as_str()).collect::<Vec<_>>().join(" · ");
            }
            if super::super::pending::is_runtime_entry(entry)
                || super::super::goal_lane::is_goal_entry(entry)
                || entry.get("isMeta") == Some(&Value::Bool(true))
                || entry.pointer("/options/kickoff") == Some(&Value::Bool(true))
            {
                return String::new();
            }
            let blank = |text: &str| mixdog_js::js_trim(text).is_empty();
            let typed = Taken::of(queued).text;
            if !blank(&typed) {
                return typed;
            }
            let text = entry
                .pointer("/options/displayText")
                .and_then(Value::as_str)
                .filter(|text| !blank(text))
                .map_or_else(|| message_text(entry["message"].clone()), str::to_owned);
            mixdog_services::task_reports::send::strip_agent_message_envelope(mixdog_services::bots::strip_routine_trigger_header(&text))
        };
        let queued_entries = self.projected.queue.iter().map(|q| UndoQueuedEntry { qid: q.qid.clone(), entry: q.entry.clone(), text: named(q) }).collect();
        UndoActorSnapshot {
            stamp: self.undo_activity_stamp(),
            history_rev: self.acked.history_rev,
            log_id: self.log_id.clone(),
            acked_end: self.acked_end,
            running_turn: self.run.as_ref().map(|r| r.turn.clone()),
            pending_undo,
            undo_in_flight: self.undo_in_flight,
            cwd,
            has_unsaved_history: self.has_unsaved_history(),
            queued_entries,
        }
    }

    pub(super) fn undo_begin(
        &mut self,
        op_id: OpId,
        expected_stamp: UndoActivityStamp,
        fresh: Option<DurablePendingUndo>,
        tx: oneshot::Sender<Result<UndoBeginOutcome, CoreError>>,
    ) {
        // An undo rewrites the history an idle summary would cover.
        self.disarm_idle_prep();
        if self.deleting || self.tombstoned || self.cell.closed.load(SeqCst) {
            let _ = tx.send(Err(CoreError::ThreadClosing { thread_id: self.id.clone() }));
            return;
        }
        let existing = pending_undo_from_header(&self.projected.header).or_else(|| pending_undo_from_header(&self.acked.header));
        if let Some(existing) = existing {
            if existing.public.op_id == op_id
                && !is_blocking(&existing.public)
                && let Some(receipt) = existing.public.receipt
            {
                let _ = tx.send(Ok(UndoBeginOutcome::AlreadySettled(receipt)));
                return;
            }
            if existing.public.op_id == op_id && existing.public.phase == mixdog_app_protocol::v2::thread::PendingUndoPhase::NeedsAttention {
                if self.undo_in_flight {
                    let _ = tx.send(Err(undo_error(UndoErrorCode::UndoPending, "Another undo operation is already in flight on this thread.")));
                    return;
                }
                self.clear_holds += 1;
                self.undo_in_flight = true;
                let cancel = CancellationToken::new();
                self.undo_cancel = Some(cancel.clone());
                self.cell.undo_blocking.store(true, SeqCst);
                let clear_hold = ClearHold::new(self.jobs_tx.clone());
                let flight = UndoFlightGuard::new(self.jobs_tx.clone());
                let _ = tx.send(Ok(UndoBeginOutcome::Retry { durable: existing, cancel, _clear_hold: clear_hold, _flight: flight }));
                return;
            }
            if is_blocking(&existing.public) {
                let _ = tx.send(Err(undo_error(UndoErrorCode::UndoPending, "Another undo operation is already pending on this thread.")));
                return;
            }
        }
        if self.undo_in_flight {
            let _ = tx.send(Err(undo_error(UndoErrorCode::UndoPending, "Another undo operation is already in flight on this thread.")));
            return;
        }

        let Some(durable) = fresh else {
            let _ = tx.send(Ok(UndoBeginOutcome::ScopeChanged));
            return;
        };

        if self.undo_activity_stamp() != expected_stamp || self.has_unsaved_history() {
            let _ = tx.send(Ok(UndoBeginOutcome::ScopeChanged));
            return;
        }

        self.clear_holds += 1;
        self.undo_in_flight = true;
        let cancel = CancellationToken::new();
        self.undo_cancel = Some(cancel.clone());
        self.cell.undo_blocking.store(true, SeqCst);
        let clear_hold = ClearHold::new(self.jobs_tx.clone());
        let flight = UndoFlightGuard::new(self.jobs_tx.clone());

        let meta = Record::Meta(MetaRecord { op: None, change: Slot::Inline(pending_undo_change(Some(&durable))) });
        let note = self.pending_undo_note(Some(durable.public.clone()));
        let (ack_tx, ack_rx) = oneshot::channel();
        self.accept_record(meta, Class::Control, Display::None, vec![note], vec![Effect::MarkAck(ack_tx)]);

        tokio::spawn(async move {
            let res = match ack_rx.await {
                Ok(Ok(())) => Ok(UndoBeginOutcome::Started { durable, cancel, _clear_hold: clear_hold, _flight: flight }),
                Ok(Err(err)) => {
                    drop((clear_hold, flight));
                    Err(CoreError::Internal { incident_id: format!("undo Stopping barrier failed: {err:?}").into() })
                }
                Err(_) => {
                    drop((clear_hold, flight));
                    Err(CoreError::Internal { incident_id: "undo Stopping durability channel closed".into() })
                }
            };
            let _ = tx.send(res);
        });
    }

    pub(super) fn undo_abandon_begin(&mut self, op_id: OpId, tx: oneshot::Sender<Result<UndoAbandonBeginOutcome, CoreError>>) {
        if self.deleting || self.tombstoned || self.cell.closed.load(SeqCst) {
            let _ = tx.send(Err(CoreError::ThreadClosing { thread_id: self.id.clone() }));
            return;
        }
        let existing = pending_undo_from_header(&self.projected.header).or_else(|| pending_undo_from_header(&self.acked.header));
        if self.undo_in_flight {
            if existing.as_ref().is_some_and(|e| e.public.op_id == op_id && !e.conversation_cut) {
                if let Some(cancel) = &self.undo_cancel {
                    cancel.cancel();
                }
                let (wait_tx, wait_rx) = oneshot::channel();
                self.undo_flight_waiters.push(wait_tx);
                let _ = tx.send(Ok(UndoAbandonBeginOutcome::WaitFlight(wait_rx)));
                return;
            }
            let _ = tx.send(Err(undo_error(UndoErrorCode::UndoPending, "Another undo operation is currently in flight on this thread.")));
            return;
        }
        let Some(existing) = existing else {
            let _ = tx.send(Ok(UndoAbandonBeginOutcome::NotPending));
            return;
        };
        if existing.public.op_id != op_id {
            if is_blocking(&existing.public) {
                let _ = tx.send(Err(undo_error(UndoErrorCode::UndoPending, "Another undo operation is pending on this thread.")));
            } else {
                let _ = tx.send(Ok(UndoAbandonBeginOutcome::NotPending));
            }
            return;
        }
        if !is_blocking(&existing.public) {
            if let Some(receipt) = existing.public.receipt {
                let _ = tx.send(Ok(UndoAbandonBeginOutcome::AlreadySettled(receipt)));
            } else {
                let _ = tx.send(Ok(UndoAbandonBeginOutcome::NotPending));
            }
            return;
        }
        if existing.conversation_cut && existing.public.phase != mixdog_app_protocol::v2::thread::PendingUndoPhase::NeedsAttention {
            let _ = tx.send(Err(undo_error(
                UndoErrorCode::UndoAlreadyCut,
                "Cannot abandon an undo after conversation history has been cut; retry to finish settlement.",
            )));
            return;
        }

        self.clear_holds += 1;
        self.undo_in_flight = true;
        self.undo_cancel = None;
        self.cell.undo_blocking.store(true, SeqCst);
        let clear_hold = ClearHold::new(self.jobs_tx.clone());
        let flight = UndoFlightGuard::new(self.jobs_tx.clone());
        let _ = tx.send(Ok(UndoAbandonBeginOutcome::Claimed { durable: existing, _clear_hold: clear_hold, _flight: flight }));
    }

    pub(super) fn undo_stop_running_turn(&mut self, tx: oneshot::Sender<Result<UndoRunStop, CoreError>>) {
        if let Some(deferred) = self.deferred_start.take() {
            self.refuse_start(deferred.reply, &undo_cancelled());
        }
        let mut in_flight_tools = self.cell.detached_tools_snapshot();
        if self.run.is_none() && !self.starting && !self.settling {
            if in_flight_tools.is_empty() {
                let _ = tx.send(Ok(UndoRunStop::AlreadyIdle));
            } else {
                let (wait_tx, wait_rx) = oneshot::channel();
                let _ = wait_tx.send(());
                let _ = tx.send(Ok(UndoRunStop::Waiting { turn: TurnId::from(""), settled: wait_rx, in_flight_tools }));
            }
            return;
        }
        if self.starting {
            self.undo_abort_starting = true;
        }
        let turn = if let Some(run) = &self.run {
            let turn = run.turn.clone();
            if !in_flight_tools.iter().any(|(t, _)| t == &turn) {
                in_flight_tools.push((turn.clone(), run.cancel.in_flight_tools().clone()));
            }
            let at = self.deps.clock.now_ms();
            for aid in self.book.take_run(&turn) {
                let interrupted = ApprovalResolution::Interrupted { at };
                self.book.answer(aid, &interrupted);
                self.resolve(aid, &turn, interrupted);
            }
            let abort = mixdog_agent::cancel::Abort::runtime_abort(self.id.as_str(), super::super::undo_work::UNDO_CANCEL_REASON);
            let _ = self.cell.abort_first(&turn, &abort);
            let _ = self.cell.ctl_tx.try_send(Ctl::Abort { turn: turn.clone() });
            self.signal_attempts_stop_or_end(&turn);
            turn
        } else {
            self.settling_turn.clone().unwrap_or_else(|| TurnId::from(""))
        };
        let (wait_tx, wait_rx) = oneshot::channel();
        self.undo_idle_waiters.push(wait_tx);
        let _ = tx.send(Ok(UndoRunStop::Waiting { turn, settled: wait_rx, in_flight_tools }));
    }

    pub(super) fn undo_persist_state(
        &mut self,
        durable: Option<DurablePendingUndo>,
        op_result: Option<(OpId, Value)>,
        expected_op_id: Option<OpId>,
        tx: oneshot::Sender<Result<(), CoreError>>,
    ) {
        if let Some(expected) = expected_op_id {
            let current_op_id = pending_undo_from_header(&self.projected.header).map(|d| d.public.op_id);
            if current_op_id.as_ref() != Some(&expected) {
                let _ = tx.send(Ok(()));
                return;
            }
        }
        let mut change = pending_undo_change(durable.as_ref());
        if let Some(kept) = durable.as_ref().filter(|d| super::super::undo::retained_undo(d)) {
            // The next turn can clear the receipt before the separate recovery store acknowledges it.
            let mut ids = super::super::undo::retained_undo_ids(&self.projected.header);
            let id = kept.public.op_id.as_str();
            if !ids.iter().any(|prior| prior == id) {
                ids.push(id.to_owned());
            }
            change.set.insert(super::super::undo::RETAINED_UNDO_KEY.into(), json!(ids));
        }
        let op = op_result.and_then(|(op_id, val)| undo_op_ref(&op_id, val));
        let note = self.pending_undo_note(durable.map(|d| d.public));
        let meta = Record::Meta(MetaRecord { op, change: Slot::Inline(change) });
        self.accept_record(meta, Class::Control, Display::None, vec![note], vec![Effect::AfterPublish(tx)]);
    }

    pub(super) fn undo_append_work_stop(&mut self, sid: String, body: Value, tx: oneshot::Sender<Result<(), CoreError>>) {
        let record = Record::WorkStop(mixdog_store::schema::record::WorkStopRecord {
            sid: id(&sid),
            phase: mixdog_store::schema::record::WorkStopPhase::Stopped,
            at: Some(self.deps.clock.now_ms()),
            body: Some(Slot::Inline(body)),
        });
        let (ack_tx, ack_rx) = oneshot::channel();
        self.accept_record(record, Class::Control, Display::None, Vec::new(), vec![Effect::MarkAck(ack_tx)]);
        map_ack(ack_rx, tx);
    }

    pub(super) fn undo_commit_cut(&mut self, durable: DurablePendingUndo, skip_rewind: bool, tx: oneshot::Sender<Result<(), CoreError>>) {
        self.undo_cut_epoch += 1;
        self.cut_goal_wait();
        if let Some(deferred) = self.deferred_start.take() {
            self.refuse_start(deferred.reply, &undo_cancelled());
        }
        self.pending_retry = None;
        self.drain_held = false;
        self.pre_switch_compacted = None;
        self.compact_scheduled = false;
        self.manual_compact_due = false;
        self.owe_compaction(false, Vec::new());

        let (ack_tx, ack_rx) = oneshot::channel();
        self.outbox.begin_unit(false);
        if !skip_rewind {
            let record = Record::Rewind(RewindRecord { to_ordinal: durable.cut_ordinal, reason: RewindReason::Rewind, op: None });
            self.transcript_rewritten = true;
            self.deps.side.forget(&self.id, crate::session::turn_ops::SideEnd::Transcript);
            let previous = durable.previous_iid.as_deref().map(mixdog_core_api::ids::ItemId::from);
            let note = self.history_reset(HistoryResetReason::Rewind, previous);
            self.accept_record(record, Class::Normal, Display::None, vec![note], Vec::new());
            if let Some(reset) = self.provider_state_change(None) {
                self.accept_record(reset, Class::Normal, Display::None, Vec::new(), Vec::new());
            }
            if let Some(reset) = self.agent_session_reset() {
                self.accept_record(reset, Class::Normal, Display::None, Vec::new(), Vec::new());
            }
            for change in super::super::reminders::retell(&self.projected.header).collect::<Vec<_>>() {
                self.accept_record(Record::Meta(MetaRecord { op: None, change: Slot::Inline(change) }), Class::Normal, Display::None, Vec::new(), Vec::new());
            }
            let taken = &durable.affected_turns;
            self.reshow_owner_opens(durable.cut_ordinal, &|turn| turn.is_some_and(|turn| taken.iter().any(|taken| taken == turn)));
        }
        // Drop queued entries matching the same predicate the confirmed preview showed.
        let drop_qids: Vec<String> = self
            .projected
            .queue
            .iter()
            .filter(|q| super::super::undo::is_discarded_queued_entry(&q.qid, &q.entry, &durable.affected_turns, durable.cut_ordinal))
            .map(|q| q.qid.clone())
            .collect();
        for qid in drop_qids {
            let record =
                Record::Queue(QueueRecord { qid: id(&qid), action: QueueAction::Dequeue, reason: Some(DequeueReason::Cancelled), op: None, entry: None });
            self.accept_record(record, Class::Normal, Display::None, Vec::new(), Vec::new());
        }
        self.remove_turns_loop(&|turn| durable.affected_turns.iter().any(|taken| taken == turn));
        let op = durable.public.receipt.as_ref().and_then(|receipt| serde_json::to_value(receipt).ok()).and_then(|val| undo_op_ref(&durable.public.op_id, val));
        let meta = Record::Meta(MetaRecord { op, change: Slot::Inline(pending_undo_change(Some(&durable))) });
        let note = self.pending_undo_note(Some(durable.public.clone()));
        let mut effects = vec![Effect::MarkAck(ack_tx)];
        if !skip_rewind {
            effects.push(Effect::RecomputePrompts { publish: false });
        }
        self.accept_record(meta, Class::Normal, Display::None, vec![note], effects);
        if !skip_rewind {
            self.accept_view(Change::PromptWithout(durable.target_text), Vec::new());
        }
        self.outbox.end_unit();
        map_ack(ack_rx, tx);
    }
}
