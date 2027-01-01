//! Storage failure handling: failing entries, holding or exiting the actor, and telling retained work.

use super::super::seams::RepairRefused;
use super::*;

/// What the person is told when their repair was not made; the damage stays told.
fn repair_refused(refused: RepairRefused) -> CoreError {
    let (code, message) = match refused {
        RepairRefused::ContentsLost => {
            ("REPAIR_NOT_POSSIBLE", "This conversation cannot be repaired. You can still read it, or continue it in a new conversation.")
        }
        RepairRefused::Continued => (
            "REPAIR_CONTINUED",
            "Another conversation continues this one from after the damaged part, so it cannot be repaired. You can continue it in a new conversation.",
        ),
        RepairRefused::Changed => ("REPAIR_CHANGED", "The conversation changed on disk since it was opened. Restart Mixdog, then repair it."),
        RepairRefused::Failed => ("REPAIR_FAILED", "The conversation could not be repaired: its file could not be read or written. Try again."),
    };
    coded("session", code, message)
}

impl SessionActor {
    pub(super) fn fail_entry(&mut self, entry: Entry, error: &CoreError) {
        let stored = entry.stored();
        // A row that will never be written: its result stays with the draft.
        self.draft_results.remove(&entry.id);
        #[cfg(any(test, feature = "test-support"))]
        if let Some(durable) = &entry.durable {
            self.outbox.note_failed(durable, format!("{error:?}"));
        }
        // A queued prompt whose record was not stored is removed and the sender hears a refusal (`drain-enqueue.mjs:64`, a
        // failed durable mirror), so a retry is a new submission: no receipt was kept for it.
        let mut refused = None;
        if let Change::Record { record, .. } = &entry.change
            && let Record::Queue(queue) = &**record
            && queue.action == QueueAction::Enqueue
        {
            refused = Some(coded("session", SUBMIT_REFUSED, "The message could not be saved, so it was not sent."));
        }
        let error = refused.as_ref().unwrap_or(error);
        if !self.removal_withdrawn(entry.id)
            && let Change::Record { record, .. } = &entry.change
            && let Record::Meta(meta) = &**record
            && matches!(&meta.change, Slot::Inline(change) if change.unset.iter().any(|key| key == super::super::turn_loop::HEADER_KEY))
        {
            self.loop_withdrawn = true;
        }
        for effect in entry.effects {
            match effect {
                effect @ (Effect::Reply { .. } | Effect::Kept { .. } | Effect::Stored { .. }) => {
                    let (op, tx) = match effect {
                        Effect::Reply { op, tx, .. } | Effect::Stored { op, tx, .. } => (op, tx),
                        Effect::Kept { tx, .. } => (None, tx),
                        _ => unreachable!("matched above"),
                    };
                    // A failed `session` record: the thread is not created, the seed is abandoned, and the thread ends here: the
                    // actor releases its own slot (the create's caller may be gone, cancelled) and stops once its outbox is empty.
                    self.seed = None;
                    if std::mem::take(&mut self.uncreated)
                        && let Some(directory) = self.ch.directory.upgrade()
                    {
                        directory.release(&self.id, &self.cell);
                    }
                    self.fail_reply(op, tx, error);
                }
                Effect::InputDurable => {
                    if let Some(run) = &mut self.run {
                        run.start_failed = true;
                        run.input.send_replace(InputState::Failed);
                        run.cancel.abort_default();
                    }
                }
                Effect::ItemAck(tx) | Effect::DraftAck(tx) | Effect::MarkAck(tx) => {
                    let _ = tx.send(Err(RunError::NotApplied));
                }
                Effect::PublishApproval { aid, .. } => self.book.forget(aid),
                Effect::Resolved(aid, _) => self.book.unresolve(aid),
                Effect::RecomputePrompts { .. } => {}
                // The failed turn's completion could not be recorded, so its end was not shown and its quota stops
                // unsettled: the Goal still settles, and the failure is reported, not skipped.
                Effect::TurnClosed { turn, settle } => {
                    tracing::error!("the failed turn {} was not recorded, so its end is not shown and its quota is not settled: {error:?}", turn.as_str());
                    self.settle_goal(settle);
                }
                // Its change was never shown: the waiter learns the failure that dropped it.
                Effect::AfterPublish(tx) => {
                    let _ = tx.send(Err(error.clone()));
                }
                Effect::Decided(_) => {}
                // The draft is what recovers the run when its records do not land: it is written still.
                Effect::Draft(write, ack) => self.draft_push(write, ack),
                // A later unit still waiting moved the turn on from here: it is what puts it back, to where this one found it.
                Effect::ChainUndo { before, after } => {
                    let later = self.outbox.effects_mut().find_map(|effect| match effect {
                        Effect::ChainUndo { before, .. } if *before == after => Some(before),
                        _ => None,
                    });
                    match later {
                        Some(later) => *later = before,
                        None => self.cell.turn_chain.undo(before, &after),
                    }
                }
                // The log holds a stored one whatever takes its entry away.
                Effect::RunCompacted(compacted) => {
                    let _ = compacted.ack.send(if stored { Ok(()) } else { Err(RunError::NotApplied) });
                }
                // The row was withdrawn with its unit: it is written when it is delivered again.
                Effect::Transcribe { .. } => {}
                Effect::SteerCommit(undo) => self.undo_steer_commit(*undo),
                // The entry is back in the queue, with the start it runs with.
                Effect::SettleStart(submission, start) => {
                    self.cell.routine_starts.lock().unwrap_or_else(|p| p.into_inner()).insert(submission, *start);
                }
            }
        }
    }

    /// A barrier failed. Node keeps the session in memory and saves it whole again (`turn-durability.mjs`): here a
    /// change a client asked for answers the failure and is not applied (RL §6.1), and every other record the barrier
    /// carried is released unsaved: its rows stay shown and the run goes on, and it is written again, before any
    /// later record, with the next record or turn. A turn that waited for it is refused.
    /// The units retained on a write rolled back cleanly (`retain`: a room post, an import) are kept in their place,
    /// unreleased: their requests hear the failure now and they go with the next write. A unit is failed or held whole.
    /// `attempted`: the entries the failed write carried. A run's compaction is answered by the write that carried it alone: one
    /// behind a write of unknown outcome goes with the next, once; any other not stored is refused, and never written.
    pub(super) fn hold_failed(&mut self, error: &CoreError, cause: Arc<str>, retain: bool, attempted: &[u64]) {
        for (_, tx) in self.writes_landed.drain(..) {
            let _ = tx.send(Err(RunError::NotApplied));
        }
        self.generation += 1;
        self.save_failure = cause;
        // What only the lane's room kept back meets the failure as what was handed on does: nothing else would wake it.
        if std::mem::take(&mut self.short_of_room) {
            self.outbox.handoff(usize::MAX, true);
            self.retry_due = false;
        }
        let compactions = if retain { Vec::new() } else { self.outbox.compactions_outside(attempted) };
        let waits: std::collections::HashSet<u64> = compactions.into_iter().filter(|id| self.outbox.compaction_waits(*id)).collect();
        let retained: std::collections::HashSet<u64> = if retain { self.outbox.handed_retained().into_iter().collect() } else { Default::default() };
        for id in &retained {
            self.outbox.keep(*id);
        }
        self.tell_retained(&retained, error);
        let mut notes = Vec::new();
        let mut header_moved = false;
        let handed: Vec<u64> = self.outbox.handed();
        // A turn whose start was not saved does not run: no provider call is made while the session cannot be saved,
        // and its input row goes with it, as Node's ask is refused before it touches the session.
        let refused: Vec<String> = handed
            .iter()
            .filter_map(|id| self.outbox.get(*id))
            .filter(|entry| !entry.held && entry.effects.iter().any(|effect| matches!(effect, Effect::InputDurable)))
            .filter_map(|entry| match &entry.change {
                Change::Record { record, .. } => match &**record {
                    Record::Run(run) => Some(run.rid.as_str().to_owned()),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        // A unit one of whose records is answered with the failure fails whole: none of it is written later behind its
        // caller's back (a manual compaction's replacement after its commit was refused).
        let asked: std::collections::HashSet<u64> = handed
            .iter()
            .filter(|id| {
                self.outbox.get(**id).is_some_and(|entry| {
                    !entry.held
                        && (answers_a_client(entry)
                            || ((retain || !attempted.contains(*id)) && entry.effects.iter().any(|effect| matches!(effect, Effect::RunCompacted(_))))
                            || entry.effects.iter().any(|effect| matches!(effect, Effect::InputDurable))
                            || matches!(&entry.change, Change::Record { record, .. } if matches!(&**record, Record::Item(row) if row.turn.as_ref().is_some_and(|turn| refused.iter().any(|rid| rid == turn.as_str())))))
                })
            })
            .filter_map(|id| self.outbox.unit_of(*id))
            .collect();
        for id in handed {
            if self.outbox.unit_of(id).is_some_and(|unit| asked.contains(&unit)) {
                let gone = self.outbox.remove(id).into_iter().chain(self.outbox.remove_needing(id));
                for entry in gone.collect::<Vec<_>>() {
                    self.fail_entry(entry, error);
                }
                continue;
            }
            if let Some((unshown, effects)) = self.outbox.hold(id) {
                // The replies of what is released unsaved are sent once its view is published, as the pump's are.
                self.releasing = true;
                match unshown {
                    Some(mut entry) => {
                        entry.effects = effects;
                        // The projected state still holds what this failure withdraws, until it is rebuilt below.
                        header_moved |= self.release(entry, None, None, &mut notes);
                    }
                    // Shown already (the show rule): it stays shown, and settles now as a held entry does.
                    None => {
                        for effect in effects {
                            self.effect_done(effect);
                        }
                    }
                }
                self.releasing = false;
            }
        }
        // A close's mark or a toast waiting behind the failed barrier was part of the save that threw in Node (`closeSession`
        // answers `false`, the notice posting rejects): its caller hears the failure. So does a run waiting for its compaction.
        for id in self.outbox.waiting(|effect| matches!(effect, Effect::MarkAck(_) | Effect::AfterPublish(_) | Effect::RunCompacted(_))) {
            if !waits.contains(&id) {
                self.fail_unit(id, error);
            }
        }
        // A record encoded already and not handed on goes with what is held: its encoding, which hands the held ones, is past.
        // One behind a record still encoding or a draft step goes once that is done.
        self.retry_due |= self.outbox.encoded_behind_held();
        self.rebuild_projected();
        self.loop_as_stored();
        if !notes.is_empty() || header_moved {
            self.publish(notes);
        }
        // A turn waiting for the barrier that failed gets the one fresh save `awaitPreviousTurnDurable` makes.
        if let Some(start) = self.deferred_start.as_mut()
            && !start.retried
        {
            start.retried = true;
            self.retry_due = true;
        } else if let Some(start) = self.deferred_start.take() {
            self.submitter = None;
            // What waited behind the refused start drains once starts are free again.
            self.drain_held |= self.queue_holds_work();
            let refusal = coded(
                "session",
                TURN_NOT_DURABLE,
                format!("Session {}: the previous turn is not saved to disk, so the next turn cannot start ({})", self.id.as_str(), self.save_failure),
            );
            if let Some(Effect::Reply { op, tx, .. }) = start.reply {
                self.fail_reply(op, tx, &refusal);
            }
        }
    }

    /// The unit of entry `id` fails whole, with every entry that stands on one of its entries.
    pub(super) fn fail_unit(&mut self, id: u64, error: &CoreError) {
        for entry in self.outbox.remove_unit(id) {
            let gone = entry.id;
            self.fail_entry(entry, error);
            for dependent in self.outbox.remove_needing(gone) {
                self.fail_entry(dependent, error);
            }
        }
    }

    /// A reply answers `error`: its op fails with it, and its waiter, if any, hears it.
    pub(super) fn fail_reply(&mut self, op: Option<OpId>, tx: Option<Waiter>, error: &CoreError) {
        if let Some(op) = &op {
            self.ops.failed(op, error);
        }
        if let Some(tx) = tx {
            let _ = tx.send(Err(error.clone()));
        }
    }

    /// A barrier failed: nothing after the acked state is applied (RL §6.1). A conditional header patch behind the
    /// record that failed was decided against a header that never landed: its caller hears `conflict` with the header
    /// as it holds and computes it again, as Node's write accepted behind a failed one runs on what that one did.
    pub(super) fn fail_all(&mut self, error: CoreError) {
        for (index, entry) in self.outbox.fail_all().into_iter().enumerate() {
            let decided = entry.effects.iter().find_map(|effect| match effect {
                Effect::Decided(keys) => Some(keys.clone()),
                _ => None,
            });
            match decided {
                Some(keys) if index > 0 => {
                    let current: serde_json::Map<String, Value> =
                        keys.into_iter().map(|key| (key.clone(), self.acked.header.get(&key).cloned().unwrap_or(Value::Null))).collect();
                    for effect in entry.effects {
                        if let Effect::Reply { tx: Some(tx), .. } = effect {
                            let _ = tx.send(Ok(Reply::Value(json!({ "conflict": current }))));
                        }
                    }
                }
                _ => self.fail_entry(entry, &error),
            }
        }
        self.generation += 1;
        self.projected = self.acked.clone();
        self.loop_as_stored();
    }

    /// A write failed while the thread is closed. The close rule (Node's `finishClose`: a close whose barrier did not land
    /// leaves the runtime intact and answers `false`): a close that has not completed is undone. A delete still waiting for
    /// its turn or its mark stays closed and holds what failed for its mark's write, which carries it first; any other close
    /// (a delete whose mark failed, one that gave up) reopens the thread while it is still the directory's, and the session
    /// stays open with everything unwritten held in accept order. False: the directory let the thread go (its shutdown, or a
    /// create that failed), so there is no session left to keep it in ([`Self::exit_unwritten`]).
    pub(super) fn close_undone(&mut self) -> bool {
        if self.delete_closed.is_some() || self.delete_mark.is_some() {
            return true;
        }
        let Some(directory) = self.ch.directory.upgrade() else { return false };
        let Some(rearmed) = directory.reopen(&self.id, &self.cell) else {
            return false;
        };
        if let Some(gate) = rearmed {
            self.resumed_tools = Some(gate);
            // A start already past the handle's wait (its facts being read, deferred, queued) has no later use to
            // promote the gate for it.
            if self.pending_work.is_some() || self.deferred_start.is_some() || self.pending_retry.is_some() || self.queue_holds_work() {
                self.promote_resumed_tools();
            }
        }
        tracing::warn!("session {}: its close failed on a write; it stays open with its unwritten records held", self.id.as_str());
        self.deleting = false;
        self.arm_idle_evict();
        true
    }

    /// Shutdown's write failed (Node's exit drain: `[session-store] drain save failed`, after which the process exits): what
    /// is not on disk goes with the process, and nothing more is written, so the log keeps a prefix of what was accepted. A
    /// run whose end did not land keeps its draft, which the next open recovers, as Node's turn checkpoint is kept when
    /// its close fails.
    pub(super) fn exit_unwritten(&mut self, error: CoreError, cause: &str) {
        let unwritten = self.outbox.unsaved_records().count();
        if self.shutting_down {
            mixdog_rt::node_stderr!("[session-store] drain save failed: {cause}");
        }
        tracing::error!("session {}: it ends with {unwritten} records not written ({error:?})", self.id.as_str());
        self.exit_failed = Some(error.clone());
        self.fail_all(error);
    }

    /// What the clients are told of the log's damage; `None` once it takes writes.
    pub(super) fn tell_damage(&mut self, damage: Option<mixdog_app_protocol::v2::thread::ThreadDamage>) {
        self.acked.sections.damage = damage;
        self.projected.sections.damage = damage;
        let note = self.section_note(&Section::Damage(damage));
        self.publish(vec![note]);
    }

    /// A read of the model context met damage of the log, which takes writes all the same. Every open for use reads the context
    /// whole (`image_gate_run`), so nothing is kept for the next one.
    pub(super) fn context_unreadable(&mut self) {
        if self.acked.sections.damage.is_some() {
            return;
        }
        self.acked.context_damaged = true;
        let told = self.acked.context_damage_told();
        self.tell_damage(Some(told));
        // The read may be of a context a compaction or a rewind has replaced since.
        self.check_context();
    }

    /// A stored compaction or rewind may leave a context that reads again.
    pub(super) fn context_moved(&mut self, change: &Change) {
        if self.acked.context_damaged && matches!(change, Change::Record { record, .. } if matches!(&**record, Record::Compacted(_) | Record::Rewind(_))) {
            self.check_context();
        }
    }

    /// Reads the context of a thread whose log was found damaged; no other thread is read for it. One that meets damage tells
    /// it itself ([`Self::context_unreadable`]).
    fn check_context(&mut self) {
        self.context_checks += 1;
        let (check, jobs, store, lanes, id) = (self.context_checks, self.jobs_tx.clone(), self.deps.store.clone(), self.deps.lanes, self.id.clone());
        tokio::spawn(async move {
            let read = super::super::run::fold_context(&store, &lanes, &id, 0, |(): &mut (), _| {}).await;
            let _ = jobs.send(JobDone::ContextChecked { check, reads: read.is_ok() });
        });
    }

    pub(super) fn context_checked(&mut self, check: u64, reads: bool) {
        if check != self.context_checks || !reads || self.tombstoned || self.cell.closed.load(SeqCst) {
            return;
        }
        if std::mem::take(&mut self.acked.context_damaged) {
            self.tell_damage(None);
        }
    }

    /// The user's repair of the damaged log. A thread that takes writes answers as one repaired; one whose repair is under way
    /// answers with it.
    pub(super) fn repair_requested(&mut self, tx: Waiter) {
        if self.deleting || self.tombstoned || self.shutting_down || self.cell.closed.load(SeqCst) {
            let _ = tx.send(Err(CoreError::ThreadClosing { thread_id: self.id.clone() }));
            return;
        }
        let Some(damage) = self.acked.sections.damage else {
            let _ = tx.send(Ok(Reply::Value(self.repaired_reply())));
            return;
        };
        if !damage.repairable {
            let _ = tx.send(Err(repair_refused(RepairRefused::ContentsLost)));
            return;
        }
        if self.repairs.is_empty() && self.ch.dur_tx.try_send(ToDurability::Repair { kept_end: self.acked_end }).is_err() {
            let _ = tx.send(Err(repair_refused(RepairRefused::Failed)));
            return;
        }
        self.repairs.push(tx);
    }

    /// The repair ended. Repaired, the thread goes on in place: what it holds is what the log holds up to the cut. The header
    /// says when and where the log was cut, and the transcript keeps a line there, behind what the open's recovery could not
    /// store while the log took no write.
    pub(super) fn repair_ended(&mut self, result: Result<Option<u64>, RepairRefused>) {
        let waiting = std::mem::take(&mut self.repairs);
        let cut = match result {
            Ok(cut) => cut,
            Err(refused) => {
                for tx in waiting {
                    let _ = tx.send(Err(repair_refused(refused)));
                }
                return;
            }
        };
        self.tell_damage(None);
        self.retry_due |= self.outbox.has_unsaved() || self.outbox.awaits_retry();
        // Older damage of the context, which the damage at the log's end hid.
        self.check_context();
        let Some(cut) = cut else {
            for tx in waiting {
                let _ = tx.send(Ok(Reply::Value(self.repaired_reply())));
            }
            return;
        };
        let at = self.deps.clock.now_ms();
        let mut set = serde_json::Map::new();
        set.insert("repairedAt".into(), json!(at));
        set.insert("repairCutOrdinal".into(), json!(cut));
        self.outbox.begin_unit(false);
        self.accept_record(
            Record::Meta(MetaRecord { op: None, change: Slot::Inline(HeaderChange { set, ..Default::default() }) }),
            Class::Control,
            Display::None,
            Vec::new(),
            Vec::new(),
        );
        let value = self.repaired_reply();
        let id = new_id();
        let row = json!({ "kind": "repaired", "id": id, "label": "Conversation repaired", "at": at });
        let told = waiting.into_iter().map(|tx| Effect::Kept { tx: Some(tx), value: value.clone() }).collect();
        if let Err(told) = self.show_stored_then(None, &id, row, told) {
            for effect in told {
                self.effect_done(effect);
            }
        }
        self.outbox.end_unit();
    }

    /// The answer of a repair: the newest message from before the last cut.
    fn repaired_reply(&self) -> Value {
        let cut = self.projected.header.get("repairCutOrdinal").and_then(Value::as_u64);
        json!({ "repaired": true, "keptUntil": self.acked.newest_message_at(cut) })
    }

    /// The requests of the kept units hear the failure now, once.
    fn tell_retained(&mut self, retained: &std::collections::HashSet<u64>, error: &CoreError) {
        for id in retained.iter().copied() {
            let Some(entry) = self.outbox.get_mut(id) else { continue };
            let (told, kept): (Vec<Effect>, Vec<Effect>) =
                std::mem::take(&mut entry.effects).into_iter().partition(|effect| matches!(effect, Effect::Reply { .. } | Effect::Kept { .. }));
            entry.effects = kept;
            for effect in told {
                // Node keeps what a change of its own did in memory when the save fails: that reply is the answer, not the failure.
                if let Effect::Kept { tx, value } = effect {
                    self.effect_done(Effect::Reply { op: None, tx, value });
                } else if let Effect::Reply { op, tx, .. } = effect {
                    self.fail_reply(op, tx, error);
                }
            }
        }
    }
}
