//! The outbox's way to disk: records handed to the durability task in order, released once acknowledged, and the
//! durability task's answers.

use super::*;

/// The wait before records a full disk refused are saved again.
const DISK_FULL_RETRY: std::time::Duration = std::time::Duration::from_secs(5);

impl SessionActor {
    /// Hands encoded records to the durability task in order, releases what is ready, and
    /// publishes the released frames and the storage state.
    pub(super) fn pump(&mut self) {
        if let Some(error) = self.exit_failed.clone()
            && !self.outbox.is_empty()
        {
            self.fail_all(error);
        }
        if !self.hand_off() {
            return;
        }
        let (notes, header_moved) = self.release_ready();
        self.publish_released(notes, header_moved);
        // A history change that took a loop is stored: the loop is gone with the turn that opened it.
        if !self.loop_removal_pending() {
            self.loop_removed = None;
        }
        self.begin_due_move();
        self.follow_move_hold();
        if !self.starts_gated() {
            // The loop settles before a start the gate held resumes: one nothing holds any more (its work ended while the start
            // waited) closes as of then, and the turn opens a loop of its own rather than joining it.
            let deferred = self.deferred_start.take();
            if deferred.is_some() || (self.drain_held && !self.drain_gated()) {
                self.settle_idle_loop();
            }
            if let Some(start) = deferred {
                self.start_run_with(start);
            } else if !self.drain_gated() && std::mem::take(&mut self.drain_held) {
                self.start_next_queued();
            }
        }
    }

    /// `false` when the durability task is gone and every entry was failed.
    pub(super) fn hand_off(&mut self) -> bool {
        let mut units = Vec::new();
        self.short_of_room = false;
        if !self.draft_fenced() {
            // A lane that is gone is met by the send below, not waited for.
            let room = if self.ch.dur_tx.is_closed() { usize::MAX } else { self.ch.dur_tx.capacity() };
            (units, self.short_of_room) = self.outbox.handoff(room, self.retry_due);
            self.retry_due &= self.short_of_room;
        }
        for unit in units {
            let msg = ToDurability::Append { generation: self.generation, records: unit.records };
            if self.ch.dur_tx.try_send(msg).is_err() {
                self.indeterminate = true;
                tracing::error!(
                    session = self.id.as_str(),
                    generation = self.generation,
                    unsaved = self.outbox.unsaved_records().count(),
                    retained = ?self.save_risk.retained,
                    unknown = ?self.save_risk.unknown,
                    "durability task lost at handoff"
                );
                self.fail_all(CoreError::StorageIndeterminate { scope: "thread".into() });
                return false;
            }
        }
        true
    }

    pub(super) fn release_ready(&mut self) -> (Vec<Note>, bool) {
        let mut notes = Vec::new();
        let mut header_moved = false;
        self.releasing = true;
        loop {
            // A turn's terminal record is released once the line has delivered everything stored before it: no state,
            // in a frame or in a snapshot, shows the turn ended without its last output and its end. What is released
            // so far goes out first, then the line; a read still in flight leaves the record for the pump that follows it.
            // It waits for the line as it stood then, not for what is asked of the line meanwhile. A compaction's divider
            // is delivered the same way before anything released after its record (the runtime leaving `compacting`).
            let closing = self.outbox.closes_turn_next();
            if closing.is_some() || self.closing_pending > 0 {
                self.publish_then_read_line(&mut notes);
                // Marked once for each terminal record: one withdrawn since leaves the next turn's its own mark.
                if closing.is_some() && self.closing_pending == 0 && self.close_marked != closing && (self.unit_reading || !self.unit_jobs.is_empty()) {
                    self.close_marked = closing;
                    self.closing_pending += 1;
                    self.unit_jobs.push_back(units::UnitJob::Closing);
                }
                if self.closing_pending > 0 {
                    break;
                }
            }
            // An atomic dequeue+row unit goes out when nothing waits in the line: the unit of the row it stored then
            // follows the frame that takes the entry off the queue before any other frame, so no client holds the entry in
            // neither the queue nor the rows. What is released so far goes out first, then the line; a read in flight holds
            // the dequeue for the pump that follows it.
            if self.outbox.dequeue_unit_next() && self.line_busy() {
                self.publish_then_read_line(&mut notes);
                if self.line_busy() {
                    break;
                }
            }
            let Some(ready) = self.outbox.pop_ready() else { break };
            match ready {
                Ready::Release(entry, ordinal) => {
                    let folded = self.folded_header(&entry.change);
                    header_moved |= self.release(entry, ordinal, folded, &mut notes);
                }
                Ready::Show(entry) => {
                    let folded = self.folded_header(&entry.change);
                    header_moved |= self.release(entry, None, folded, &mut notes);
                }
                Ready::Settle(entry, ordinal) => self.settle(entry, ordinal),
            }
            // A history change is out, and the grants rebased ([`Self::publish_notes`]), before anything released after
            // it: no frame of the new lineage is delivered by a grant of the old one.
            if self.rebase_cut.is_some() {
                fold_room_view(&mut notes);
                self.publish(std::mem::take(&mut notes));
            }
        }
        self.releasing = false;
        // Both states have folded everything accepted, each into a copy of its own header: they say the same again, and hold
        // it once. The usage books waiting for their write are in the projected one alone.
        if self.outbox.is_empty()
            && self.usage_unsaved.is_none()
            && !Arc::ptr_eq(&self.projected.header, &self.acked.header)
            && self.projected.header == self.acked.header
        {
            self.projected.header = self.acked.header.clone();
        }
        if self.outbox.is_empty() {
            self.projected.share_window(&self.acked);
            self.projected.share_prompts(&self.acked);
        }
        if !self.writes_landed.is_empty() {
            let (landed, waiting): (Vec<_>, Vec<_>) =
                std::mem::take(&mut self.writes_landed).into_iter().partition(|(through, _)| !self.outbox.unwritten_through(*through));
            self.writes_landed = waiting;
            for (_, tx) in landed {
                let _ = tx.send(Ok(()));
            }
        }
        (notes, header_moved)
    }

    /// What [`Self::release_ready`] released so far goes out, then the line of unit reads takes its next job.
    pub(super) fn publish_then_read_line(&mut self, notes: &mut Vec<Note>) {
        if !notes.is_empty() {
            fold_room_view(notes);
            self.publish(std::mem::take(notes));
        }
        self.releasing = false;
        self.next_unit_job();
        self.releasing = true;
    }

    pub(super) fn publish_released(&mut self, mut notes: Vec<Note>, header_moved: bool) {
        fold_room_view(&mut notes);
        let storage = self.storage();
        if storage != self.published_storage {
            self.published_storage = storage;
            notes.push(self.storage_note());
        }
        if !notes.is_empty() || header_moved {
            self.publish(notes);
        }
        // The units of the records this release stored go out behind the frames it published.
        self.next_unit_job();
        for released in self.after_publish.drain(..) {
            let _ = released.send(Ok(()));
        }
        self.publish_cell();
        for (tx, value) in self.replies_after_publish.drain(..) {
            let _ = tx.send(Ok(Reply::Value(value)));
        }
    }

    /// An entry shown before it settled (or held by a failed barrier) settles: a record's rows get the ordinal it was written
    /// at, and the effects it still holds run (a held entry ran its own at the failure).
    pub(super) fn settle(&mut self, entry: Entry, ordinal: Option<u64>) {
        self.saved(&entry, ordinal);
        // What [`Self::release`] does at a durable compaction's ordinal: the rows it took out of the context show it.
        if entry.shown && archives_rows(&entry.change, ordinal) {
            self.mark_archived();
        }
        if let Some(ordinal) = ordinal {
            self.stored(&entry.change, entry.unit, ordinal);
        }
        for effect in entry.effects {
            self.effect_done(effect);
        }
    }

    /// A record released unsaved is durable now: its rows get the ordinal it was written at.
    pub(super) fn saved(&mut self, entry: &Entry, ordinal: Option<u64>) {
        let Some(ordinal) = ordinal else { return };
        self.acked_end = self.acked_end.max(ordinal + 1);
        self.context_moved(&entry.change);
        if let Change::Record { display, .. } = &entry.change {
            for item in display.iter_shown().filter_map(ShownRef::into_item) {
                for state in [&mut self.acked, &mut self.projected] {
                    if let Some(row) = state.window.iter_mut().find(|row| row.item.id() == item.id()) {
                        row.ordinal = Some(ordinal);
                    }
                }
            }
        }
    }

    pub(super) fn storage(&self) -> StorageState {
        if self.indeterminate {
            StorageState::Indeterminate
        } else if self.pending {
            StorageState::DurabilityPending
        } else {
            StorageState::Ok
        }
    }

    /// The projected state's header, when it is the one `change` leaves in the acked state: nothing accepted beside it moves
    /// the header.
    fn folded_header(&self, change: &Change) -> Option<Arc<Header>> {
        let meta = matches!(change, Change::Record { record, .. } if matches!(**record, Record::Meta(_)));
        (meta && self.usage_unsaved.is_none() && !self.outbox.changes().any(super::super::state::moves_header)).then(|| self.projected.header.clone())
    }

    /// Applies a released entry to the acked state; `true` when it changed the stored header. The view (`thread/read`, a
    /// snapshot's summary) is published then even when no note carries the change: Node's rows read the live session
    /// (`session-catalog.mjs`), as after a compaction that shows nothing live. `folded`: [`Self::folded_header`], from a
    /// caller whose projected state holds what the outbox does.
    pub(super) fn release(&mut self, mut entry: Entry, ordinal: Option<u64>, folded: Option<Arc<Header>>, notes: &mut Vec<Note>) -> bool {
        let first_note = notes.len();
        // The workspace shown carries the Project move of the header as released, whatever was accepted since it was read: a
        // move whose record is not released, or whose save failed, is never shown.
        if let Change::Section(Section::Workspace(workspace)) = &mut entry.change {
            *workspace = super::super::thread_settings::with_project_move(workspace.take(), &self.acked.header);
        }
        let title = self.acked.sections.title.clone();
        let prompts = self.acked.prompt_history.clone();
        let queue_rows = self.acked.queued_rows();
        let asked = |acked: &SessionState| acked.sections.approvals.as_ref().and_then(|approvals| approvals.handoff_questions.clone());
        let asked_before = asked(&self.acked);
        // A settled segment shows only when no record or row holds it now (`Change::Settled`): its note is told then.
        // A positioned subscription is sent no row by it: the text is its reply's record's, which reaches it as that
        // record's unit, and until then it holds the text as it streamed. A thought's end is told it by this row alone.
        if let Change::Settled { turn, item } = &entry.change
            && !self.acked.holds_text(item.id())
        {
            let told = ItemNotificationParams { thread_id: self.id.clone(), turn_id: turn.clone(), item: item.clone(), room_view: None, texts: Vec::new() };
            let note = Note::new("item/completed", &told);
            notes.push(if matches!(item, ThreadItem::Reasoning { .. }) { note } else { note.of_record(self.acked.history_rev, &self.id, turn) });
        }
        let header_before = self.acked.header.clone();
        let browser_approval_resolved = matches!(
            &entry.change,
            Change::Record { record, .. }
                if matches!(
                    &**record,
                    Record::Approval(approval)
                        if approval.phase != ApprovalPhase::Requested
                            && self.acked.approvals.get(approval.aid.as_str()).is_some_and(|row| row.browser)
                )
        );
        if let Change::Record { record, .. } = &entry.change
            && let Record::Rewind(rewind) = &**record
        {
            self.rebase_cut = Some(self.rebase_cut.map_or(rewind.to_ordinal, |cut| cut.min(rewind.to_ordinal)));
            // The stored tail a positioned snapshot carries ends where the history now ends.
            self.tail.retain(|unit| unit.ordinal < rewind.to_ordinal);
            // A record committed and not yet sent that the rewind removed is no occurrence of the new lineage.
            self.unit_jobs.retain(|job| !matches!(job, units::UnitJob::Unit(unit) if unit.ordinal >= rewind.to_ordinal));
        }
        // An earlier result can still be in the outbox when the withdrawal is queued.
        if let Change::LiveEnded(id) = &entry.change
            && let Some(ThreadItem::ToolCall { run, .. }) = self.acked.live.iter().find(|live| live.item.id() == id).map(|live| &live.item)
            && let Some(call_id) = run.call_id.as_deref()
        {
            self.early_results.remove(call_id);
            Arc::make_mut(&mut self.calls).released(call_id);
        }
        let dequeues = matches!(
            &entry.change,
            Change::Record { record, .. }
                if matches!(&**record, Record::WorkStop(_) | Record::Queue(QueueRecord { action: QueueAction::Dequeue, .. }))
        );
        let queued: Vec<(String, String)> =
            if dequeues { self.acked.queue.iter().map(|q| q.qid.clone()).zip(submissions_of(&self.acked.queue)).collect() } else { Vec::new() };
        self.acked.apply_folded(&entry.change, ordinal, folded);
        self.let_go_of_unrun(queued);
        if let Change::Archived(ordinals) = &entry.change {
            self.share_archived_with_tail(ordinals);
        }
        // A room member's handed-off questions moved: its room is published again once this view
        // is out (`noteMemberRows`).
        if asked(&self.acked) != asked_before && mixdog_core_base::rooms::ids::room_member_of_session(self.id.as_str()).is_some() {
            self.room_questions_moved = true;
        }
        // A room member's approval resolved: its room stops showing it once this view is out.
        if let Change::Record { record, .. } = &entry.change
            && let Record::Approval(approval) = &**record
            && approval.phase != ApprovalPhase::Requested
            && mixdog_core_base::rooms::ids::room_member_of_session(self.id.as_str()).is_some()
        {
            self.room_approvals_resolved.push(approval.aid.as_str().to_owned());
        }
        if let Some(ordinal) = ordinal {
            self.acked_end = self.acked_end.max(ordinal + 1);
            self.context_moved(&entry.change);
        }
        if let Change::EarlyResult { row, update } = &entry.change {
            self.early_result(row, update.clone(), notes);
            if let Some(turn) = self.running(row) {
                self.call_ended(turn, update, false);
            }
        }
        self.fold_shown_items(&entry.change, ordinal, notes);
        let header_moved = matches!(&entry.change, Change::Record { record, .. } if matches!(**record, Record::Meta(_) | Record::Session(_)));
        let queue_moved = matches!(&entry.change, Change::Record { record, .. } if matches!(**record, Record::Queue(_) | Record::WorkStop(_)));
        if header_moved {
            self.publish_live_header();
            self.refresh_surface();
            // `sessionRecords.onChange`: this session's stored record changed.
            let figures = matches!(
                &entry.change,
                Change::Record { record, .. }
                    if matches!(&**record, Record::Meta(MetaRecord { change: Slot::Inline(change), .. }) if super::super::usage_books::figures_alone(change))
            );
            if figures {
                self.deps.agent_signals.session_figures(self.id.as_str());
            } else {
                self.deps.agent_signals.session_record(self.id.as_str());
            }
            self.sync_wake_pending();
        } else if !Arc::ptr_eq(&header_before, &self.acked.header) {
            // A fold of its own changed the header (a completion's receipt, a Stop's `stoppedWork` and `owedStops`): the cell
            // is the acked header for its readers, and would otherwise keep the map from before for good.
            self.publish_live_header();
            self.sync_wake_pending();
        } else if queue_moved {
            self.sync_wake_pending();
        }
        notes.extend(entry.notes);
        self.tell_visible_items(&entry.change, notes);
        // A note that tells a record's rows is, for a positioned subscription, the feed moving on and no row: the record
        // reaches it as its unit, once stored and by its grant alone ([`Self::stored`]).
        if matches!(&entry.change, Change::Record { .. } | Change::EarlyResult { .. } | Change::Archived(_) | Change::Card(_)) {
            let lineage = self.acked.history_rev;
            for note in notes[first_note..].iter_mut().filter(|note| note.method == "item/completed" && note.positioned.is_none()) {
                *note = note.clone().of_record(lineage, &self.id, &TurnId::from(""));
            }
        }
        if let Some(ordinal) = ordinal {
            self.stored(&entry.change, entry.unit, ordinal);
        }
        self.derived_notes(&entry.change, &title, &queue_rows, browser_approval_resolved, notes);
        // The list is replaced whole when an entry moves it: the same list is no change, with nothing compared.
        if !Arc::ptr_eq(&prompts, &self.acked.prompt_history)
            && let Some(change) = prompt_history::change(&prompts, &self.acked.prompt_history)
        {
            notes.push(Note::new("thread/promptHistory/updated", &ThreadSectionParams { thread_id: self.id.clone(), value: change }));
        }
        // A durable compaction that took rows out of the context: the rows in view show it, as a reopened window does.
        if archives_rows(&entry.change, ordinal) {
            self.mark_archived();
        }
        for effect in entry.effects {
            self.effect_done(effect);
        }
        header_moved
    }

    pub(super) fn on_durability(&mut self, msg: FromDurability) {
        match msg {
            FromDurability::Acked { generation, ordinals } => self.durability_acked(generation, ordinals),
            FromDurability::Failed { generation, entries, error } => self.durability_failed(generation, entries, error),
            FromDurability::Pending(pending) => self.pending = pending,
            FromDurability::Retried(result) => self.durability_retried(result),
            FromDurability::Redacted => {}
            FromDurability::Repaired(result) => self.repair_ended(result),
        }
    }

    pub(super) fn durability_acked(&mut self, generation: u64, ordinals: Vec<(u64, u64)>) {
        if generation != self.generation {
            return;
        }
        self.indeterminate = false;
        let owed = self.save_risk.outstanding();
        self.save_risk.acked(&ordinals);
        for &(id, ordinal) in &ordinals {
            self.outbox.acked(id, ordinal);
            if let Some((rid, call)) = self.draft_results.remove(&id) {
                let journal = match self.run.as_mut().filter(|run| run.turn.as_str() == rid) {
                    Some(run) => Some(&mut run.journal),
                    None => self.ended_drafts.get_mut(&rid).map(|(journal, _)| journal),
                };
                if let Some(journal) = journal {
                    journal.result_landed(&call);
                }
            }
        }
        if owed {
            tracing::info!(
                session = self.id.as_str(),
                generation,
                records = ordinals.len(),
                ?ordinals,
                unsaved = self.save_risk.retained.len(),
                "a commit was acknowledged while earlier records were unsaved"
            );
        }
        if !self.outbox.has_failed_writes() {
            self.disk_full.store(false, SeqCst);
            self.save_retry_at = None;
            for rid in std::mem::take(&mut self.drafts_after_save) {
                self.ended_drafts.remove(&rid);
                self.draft_push(super::super::turn_draft::DraftWrite::Remove { rid }, None);
            }
        }
        self.settle_save_notice(owed);
    }

    pub(super) fn durability_failed(&mut self, generation: u64, entries: Vec<u64>, error: super::super::seams::BarrierError) {
        if generation != self.generation {
            return;
        }
        let (units, kinds) = self.outbox.batch_summary(&entries);
        let (outcome, stage, said) = match &error {
            super::super::seams::BarrierError::Failed { io_kind, cause } => ("not_applied", io_kind.clone(), cause.clone()),
            super::super::seams::BarrierError::Indeterminate { io_kind, cause } => ("unknown", io_kind.clone(), cause.clone()),
        };
        tracing::warn!(
            session = self.id.as_str(),
            generation,
            ?units,
            ?entries,
            records = kinds.len(),
            ?kinds,
            stage = &*stage,
            outcome,
            cause = &*said,
            "a commit failed"
        );
        let retain = matches!(error, super::super::seams::BarrierError::Failed { .. });
        let damaged = (&*stage == "storeDamaged").then(|| {
            if &*said == super::super::store::BODIES_LOST { super::super::seams::LogDamage::Contents } else { super::super::seams::LogDamage::Frames }
        });
        if !retain {
            self.save_risk.unknown.extend(self.outbox.attempted_conversation(&entries));
        }
        let (error, cause) = match error {
            super::super::seams::BarrierError::Failed { io_kind, cause } => (CoreError::BarrierFailed { scope: "thread".into(), io_kind }, cause),
            super::super::seams::BarrierError::Indeterminate { cause, .. } => {
                self.indeterminate = true;
                (CoreError::StorageIndeterminate { scope: "thread".into() }, cause)
            }
        };
        if self.cell.closed.load(SeqCst) && !self.close_undone() {
            self.exit_unwritten(error, &cause);
            return;
        }
        if std::mem::take(&mut self.unload_due) {
            tracing::warn!("session {}: its close failed on a write; it stays open with its unwritten records held", self.id.as_str());
            self.unload_owed = true;
            self.answer_idle();
        }
        self.answer_closes();
        // Told before the runs hear that their rows are kept: one that goes on from that sees it. A later failure of another
        // cause met the same records first, so it is what keeps them now.
        let full = &*stage == mixdog_store::log::DISK_FULL;
        self.disk_full.store(full, SeqCst);
        self.hold_failed(&error, cause, retain, &entries);
        // Found by this write: the open did not meet it.
        if let Some(damaged) = damaged.filter(|_| !self.acked.takes_no_write()) {
            self.acked.context_damaged = false;
            let told = self.acked.damage_told(&self.id, damaged);
            self.tell_damage(Some(told));
        }
        self.save_risk.retained.extend(self.outbox.unsaved_conversation());
        let waits = full && self.outbox.has_failed_writes();
        self.disk_full.store(waits, SeqCst);
        self.save_retry_at = waits.then(|| tokio::time::Instant::now() + DISK_FULL_RETRY);
        tracing::warn!(
            session = self.id.as_str(),
            generation,
            unsaved = self.outbox.unsaved_records().count(),
            unknown = self.save_risk.unknown.len(),
            "records left unsaved by the failed commit"
        );
        // A damaged log is told by the conversation's own `damage`, where it can be acted on.
        if damaged.is_none() && self.save_risk.outstanding() {
            self.deps.notices.save_failed(self.id.as_str());
        }
    }

    pub(super) fn durability_retried(&mut self, result: Result<(), super::super::seams::BarrierError>) {
        self.indeterminate = result.is_err();
        for told in self.reconciles.drain(..) {
            let _ = told.send(result.as_ref().map(|_| ()).map_err(|_| CoreError::StorageIndeterminate { scope: "thread".into() }));
        }
        match &result {
            Ok(()) => {
                let owed = self.save_risk.outstanding();
                tracing::info!(
                    session = self.id.as_str(),
                    reconciled = ?self.save_risk.unknown,
                    unsaved = self.save_risk.retained.len(),
                    "the log's unknown outcome was reconciled"
                );
                self.save_risk.unknown.clear();
                self.settle_save_notice(owed);
            }
            Err(error) => {
                tracing::warn!(session = self.id.as_str(), ?error, "the log's unknown outcome could not be reconciled");
                if self.outbox.is_empty() && std::mem::take(&mut self.unload_due) {
                    if self.cell.closed.load(SeqCst) {
                        self.close_undone();
                    }
                    self.unload_owed = true;
                    self.answer_closes();
                    self.answer_idle();
                }
            }
        }
    }
}
