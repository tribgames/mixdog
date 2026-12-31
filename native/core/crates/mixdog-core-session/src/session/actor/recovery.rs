//! Start-up recovery of stale compaction and crashed runs.

use super::*;

/// The end a crashed turn that stores its end as a record is closed with: the end its messages state, newest first
/// (what it left, then its own stored messages `own`), which no reader shows from a message of such a turn. `None`
/// when none states one.
fn crashed_end(rid: &str, left: &super::super::seams::CrashedRows, own: &[(mixdog_core_api::ids::ItemId, Value)]) -> Option<serde_json::Map<String, Value>> {
    let stated = |iid: &str, body: &Value| {
        let record = ItemRecord {
            iid: text(iid, "itemId").ok()?,
            turn: Some(text(rid, "turnId").ok()?),
            role: body.get("role").and_then(Value::as_str).and_then(|role| text(role, "role").ok()),
            form: Form::Message,
            model: true,
            visible: true,
            archive: None,
            op: None,
            prompt: None,
            refs: Vec::new().try_into().expect("empty list fits"),
            body: Slot::Inline(body.clone()),
        };
        super::super::transcript::restore(&record, body).into_iter().rev().find_map(|restored| match restored {
            super::super::transcript::Restored::Row { row, .. } if row.get("kind").and_then(Value::as_str) == Some("turndone") => Some(row),
            _ => None,
        })
    };
    let stated_left = left.rows.iter().rev().find_map(|row| stated(row.iid.as_str(), &row.body));
    stated_left.or_else(|| own.iter().rev().find_map(|(iid, body)| stated(iid.as_str(), body))).or_else(|| {
        // The restart line an earlier recovery stored before it was cut: the context keeps its text, not its end. A turn that left
        // nothing (its draft had not landed) was cut all the same, and the person is told so.
        let cut = own.iter().any(|(_, body)| {
            body.get("role").and_then(Value::as_str) == Some("user")
                && body.get("content").and_then(Value::as_str).is_some_and(mixdog_protocol::text_class::is_process_restart_status_text)
        });
        (cut || !left.sealed).then(|| {
            let mut row = serde_json::Map::new();
            row.insert("kind".into(), json!("turndone"));
            row.insert("status".into(), json!("cancelled"));
            row.insert("elapsedMs".into(), json!(0));
            row.insert("cause".into(), json!(mixdog_protocol::message_class::RESTART_CAUSE));
            row
        })
    })
}

impl SessionActor {
    /// `normalizeStaleCompactingStage` (`compaction-runner.mjs`): `compacting` is the transient stage written just
    /// before a compaction runs. A session opened with it (the process died, or only part of the pass was saved) is
    /// not compacting: the stage becomes `interrupted` so no surface shows a compaction that never ends. Terminal
    /// stages are the durable record of the last real outcome and stay.
    pub(super) fn normalize_stale_compacting(&mut self) {
        let Some(change) = stale_compacting_change(&self.acked.header, self.deps.clock.now_ms()) else { return };
        let meta = Record::Meta(MetaRecord { op: None, change: Slot::Inline(change) });
        self.accept_record(meta, Class::Control, Display::None, Vec::new(), Vec::new());
    }

    /// Open-time recovery: a run without a terminal record is interrupted, and so are its
    /// approvals (P §5.2, §8.2; Codex daemon recovery).
    pub(super) fn recover(&mut self) {
        let at = self.deps.clock.now_ms();
        let approvals: Vec<(String, String)> = self.acked.approvals.iter().map(|(aid, row)| (aid.clone(), row.rid.clone())).collect();
        for (aid, rid) in approvals {
            if let Ok(aid) = aid.parse() {
                self.resolve(ApprovalId(aid), &TurnId::from(rid), ApprovalResolution::Interrupted { at });
            }
        }
        let runs: Vec<(String, super::super::turn_draft::RunDraft)> = self.acked.runs.iter().map(|(rid, draft)| (rid.clone(), draft.clone())).collect();
        // A draft whose run ended (a kill between the end record and the draft's removal) goes.
        self.draft_push(super::super::turn_draft::DraftWrite::Sweep { open: runs.iter().map(|(rid, _)| rid.clone()).collect() }, None);
        if runs.is_empty() {
            return;
        }
        // What each run leaves is read from the model context (`replayCheckpoint`); no turn starts before it is
        // committed.
        self.recovering = true;
        let (store, lanes, thread, runs_host, jobs) = (self.deps.store.clone(), self.deps.lanes, self.id.clone(), self.deps.runs.clone(), self.jobs_tx.clone());
        // The runs that store their end as a record of their own: recovery writes that record.
        // One whose end a recovery cut short already stored (a kill between the end and the terminal record) has it.
        let ended: std::collections::HashSet<&str> = self
            .acked
            .window
            .iter()
            .filter_map(|row| match row.item.as_ref() {
                ThreadItem::TurnEnd { meta, .. } => meta.turn_id.as_ref().map(|turn| turn.as_str()),
                _ => None,
            })
            .collect();
        let marked: std::collections::HashSet<String> = self.acked.turn_ends.keys().filter(|rid| !ended.contains(rid.as_str())).cloned().collect();
        let header = self.acked.header.clone();
        let transcripts = self.deps.transcripts.clone();
        self.record_transcript_cwd();
        let written_to = self.projected.header.clone();
        drop(mixdog_rt::spawn("session-recover", TaskClass::Work, async move {
            let context = super::super::run::read_context(&store, &lanes, &thread).await;
            let mut ended = Vec::new();
            for (rid, draft) in runs {
                let context_tokens = draft.context_tokens;
                // The kill may have landed between a stored message and its transcript line.
                if let (Some(transcripts), Some(input)) = (&transcripts, &draft.input) {
                    let held = context.as_deref().unwrap_or_default();
                    super::publication::resume_crashed_turn(transcripts, &store, lanes.io, &thread, &written_to, input, held).await;
                }
                let loop_started_at = draft.loop_started_at;
                // The run's own stored messages: what the context holds after its input row.
                let own: Vec<(mixdog_core_api::ids::ItemId, Value)> = match (&context, &draft.input) {
                    (Ok(context), Some(input)) if marked.contains(&rid) => {
                        context.iter().skip_while(|(iid, _)| iid.as_str() != input).skip(1).cloned().collect()
                    }
                    _ => Vec::new(),
                };
                let input = context.as_ref().ok().and_then(|rows| rows.iter().find(|(iid, _)| draft.input.as_deref() == Some(iid.as_str())));
                let told = input.map(|(_, row)| super::super::reminders::told_by(row, &header, None)).unwrap_or_default();
                let crashed = match &context {
                    Ok(context) => {
                        let run = super::super::seams::CrashedRun {
                            context: context.clone(),
                            input: draft.input.clone().map(mixdog_core_api::ids::ItemId::from),
                            draft,
                        };
                        let host = runs_host.clone();
                        lanes.cpu.submit(&CancellationToken::new(), move |_| host.crashed(run)).ok()
                    }
                    Err(error) => {
                        tracing::error!("session {}: the crashed turn {rid} was not finalized, its model context is unreadable: {error:?}", thread.as_str());
                        None
                    }
                };
                // A recovery that could not run closes the run without what it left ([`SessionActor::close_unfinalized`]).
                match crashed {
                    Some(job) => match job.await {
                        Ok(rows) => {
                            let end = marked.contains(&rid).then(|| crashed_end(&rid, &rows, &own)).flatten().map(|mut end| {
                                // The end closes a turn of the loop its draft names ([`SessionActor::recovered`] stamps it whole).
                                if let Some(at) = loop_started_at {
                                    end.insert(super::super::turn_loop::LOOP_STARTED_AT.into(), json!(at));
                                }
                                end
                            });
                            ended.push((rid, super::super::seams::CrashedRows { context_tokens, ..rows }, end, told));
                        }
                        Err(error) => {
                            tracing::error!(
                                "session {}: the crashed turn {rid} was not finalized, it is closed without what it left: {error:?}",
                                thread.as_str()
                            )
                        }
                    },
                    None => tracing::error!("session {}: the crashed turn {rid} was not finalized, it is closed without what it left", thread.as_str()),
                }
            }
            let _ = jobs.send(JobDone::Recovered(ended));
        }));
    }

    /// The crashed runs end: what each left is committed, then its end (`recoverTurnCheckpoint`: the record names
    /// the turn it covers, is stamped as used, and drops the provider continuation, `turn-checkpoint.mjs:545-554`).
    pub(super) fn recovered(&mut self, ended: Vec<super::RecoveredRun>) {
        let at = self.deps.clock.now_ms();
        // The recovery is one unit, written whole or failed whole: a failed save shows nothing of it (the open is served the
        // log as it stands), and its runs are closed without it ([`Self::recovery_ended`]).
        let first = self.outbox.next_id();
        self.outbox.begin_unit(false);
        // A finalized run drops the provider continuation; one given up drops it too ([`Self::close_unfinalized`]).
        if !ended.is_empty()
            && let Some(reset) = self.provider_state_change(None)
        {
            self.accept_record(reset, Class::Control, Display::None, Vec::new(), Vec::new());
        }
        // A queued entry the crashed run already took (a steered row naming it) was delivered: its dequeue did not land
        // before the kill, and it goes now rather than run twice (`restoreLeadSteeringFromDisk`'s delivered submissions,
        // `steering.mjs:241`).
        let delivered: std::collections::HashSet<String> = ended
            .iter()
            .flat_map(|(_, left, ..)| &left.rows)
            .filter(|item| item.role.as_deref() == Some("user"))
            .flat_map(|item| {
                let meta = item.body.get("meta");
                let ids =
                    |at: Option<&Value>| at.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect::<Vec<_>>();
                let mut out = ids(meta.and_then(|m| m.get("submissionIds")));
                out.extend(ids(meta.and_then(|m| m.pointer("/transcript/submissionIds"))));
                out.extend(meta.and_then(|m| m.pointer("/transcript/checkpointId")).and_then(Value::as_str).map(str::to_owned));
                out
            })
            .collect();
        let taken: Vec<String> = self
            .projected
            .queue
            .iter()
            .filter(|q| {
                delivered.contains(&q.qid) || q.entry.pointer("/options/clientSubmissionId").and_then(Value::as_str).is_some_and(|id| delivered.contains(id))
            })
            .map(|q| q.qid.clone())
            .collect();
        for qid in taken {
            self.accept_record(dequeue(&qid), Class::Control, Display::None, Vec::new(), Vec::new());
        }
        for (rid, left, end, told) in ended {
            let turn = TurnId::from(rid.clone());
            for item in left.rows {
                let display = self.row_display(item.role.as_deref(), &item.body);
                match self.item_record(&turn, item, RowFacts { visible: true, prompt: None }, None) {
                    Ok(record) => {
                        let effects = super::producer::transcribed(&record);
                        self.accept_record(record, Class::Normal, display, Vec::new(), effects);
                    }
                    Err(error) => tracing::error!("session {}: a row of the crashed turn {rid} was not committed: {error:?}", self.id.as_str()),
                }
            }
            if let Some(replacement) = left.context {
                let record = Record::Compacted(CompactedRecord {
                    cid: id(&new_id()),
                    summary_iid: None,
                    op: None,
                    at: Some(at),
                    dropped_count: Some(0),
                    dropped: None,
                    silent: Some(true),
                    replacement: Slot::Inline(replacement.into_iter().map(|(iid, body)| ReplacementEntry { iid: iid.as_str().to_owned(), body }).collect()),
                });
                self.accept_record(record, Class::Normal, Display::None, Vec::new(), Vec::new());
            }
            if let Some(change) = super::super::reminders::acknowledge(&self.projected.header, &told, at) {
                self.accept_record(Record::Meta(MetaRecord { op: None, change: Slot::Inline(change) }), Class::Normal, Display::None, Vec::new(), Vec::new());
            }
            // The turn's end, where a turn that closes writes it: after what the run left, before its terminal record.
            if let Some(mut end) = end {
                end.insert("id".into(), json!(new_id()));
                // The end closes a turn of the loop the header keeps, else of the one its draft names (the header's record of it
                // did not land), else of a loop of its own from the turn's start (a draft written before loops were recorded).
                if self.turn_loop.is_none() {
                    let own_start = || Some(end.get("at")?.as_i64()? - end.get("elapsedMs")?.as_i64()?);
                    let started_at = end.get(super::super::turn_loop::LOOP_STARTED_AT).and_then(Value::as_i64).or_else(own_start).unwrap_or(at).min(at);
                    self.turn_loop = Some(super::super::turn_loop::OpenLoop::opened(&rid, started_at));
                }
                let loop_end = self.close_loop(&turn, at);
                self.stamp_end(&mut end, loop_end);
                // The header lets go of the loop ahead of the end that closes it: a kill between the two leaves the end to the next
                // open, which closes the loop its draft names; the other order leaves an end stored under a loop still kept open.
                self.end_stored(loop_end);
                let _ = self.store_end(&turn, end, Vec::new());
            }
            let record = Record::Run(RunRecord {
                rid: id(&rid),
                phase: if left.sealed { RunPhase::Completed } else { RunPhase::Interrupted },
                attribution: None,
                attempt: None,
                end: None,
                at: Some(at),
                op: None,
                detail: None,
            });
            self.accept_record(record, Class::Control, Display::None, Vec::new(), Vec::new());
            let mut set = serde_json::Map::new();
            set.insert("turnCoverage".into(), json!(rid));
            set.insert("updatedAt".into(), json!(at));
            set.insert("lastUsedAt".into(), json!(at));
            if let Some(tokens) = left.context_tokens {
                set.insert("lastContextTokens".into(), json!(tokens));
            }
            let meta = Record::Meta(MetaRecord { op: None, change: Slot::Inline(HeaderChange { set, ..Default::default() }) });
            let end = self.accept_record_entry(meta, Class::Control, Display::None, Vec::new(), Vec::new());
            self.remove_draft_when_durable(&rid, Some(end));
        }
        self.close_unfinalized();
        self.write_loop_closing();
        self.outbox.end_unit();
        // The recovery's records are durable (or failed) before the session is served: its last entry carries the ack, which a
        // failed save fails rather than holds (a held recovery would be served unsaved).
        let (ack, durable) = oneshot::channel();
        match self.outbox.last_durable_mut(first) {
            Some(entry) => {
                entry.effects.push(Effect::MarkAck(ack));
                let jobs = self.jobs_tx.clone();
                tokio::spawn(async move {
                    let done = durable.await.unwrap_or(Err(RunError::NotApplied));
                    let _ = jobs.send(JobDone::RecoveryDone(done));
                });
            }
            None => self.recovery_ended(),
        }
    }

    pub(super) fn recovery_ended(&mut self) {
        let crashed = std::mem::replace(&mut self.recovering, false);
        if let Some(ready) = self.opened.take() {
            // A recovery whose save failed left its runs open: they are closed now, ahead of anything the session takes next, of
            // the loop the header still keeps (the failed recovery's close of it was undone with it).
            if !self.projected.runs.is_empty() {
                self.turn_loop = super::super::turn_loop::kept(&self.projected.header, self.projected.window.iter().map(|row| row.item.as_ref()));
            }
            self.close_unfinalized();
            self.write_closing_stored();
            // No turn's end asks for the session-search copy of a crashed run.
            if crashed {
                let ack = self.ingest_when_durable();
                self.outbox.push(None, Change::Barrier, Vec::new(), vec![Effect::ItemAck(ack)]);
            }
            // The crashed runs are finalized: an owed Stop outcome is finished, never its work run.
            self.recover_stops();
            // Resume or abandon any durable in-flight undo from disk evidence before normal work resumes.
            self.recover_pending_undo();
            let _ = ready.send(());
            // The end of `createLocalSessionRuntime` (`local-session-runtime.mjs`): the opened thread's lane reads its Goal,
            // and an active one continues once the thread is idle, with no client needed (Goal recovery's materialize).
            // Record-only cold opens skip this so `goal_scheduled` cannot block immediate cold release; promotion runs it.
            if self.cell.opened_for_use.load(SeqCst) {
                self.refresh_goal();
                self.schedule_goal_continuation();
            }
            // Delivery-uncertain user prompts left behind by a crash stay held in the queue (never auto-replayed)
            // so restart/reconnect cannot duplicate a prompt whose outcome is unknown; the user may send it
            // again or remove it. Task notifications and other non-user entries are never held.
            let hold_uncertain: Vec<(String, Value)> = self
                .projected
                .queue
                .iter()
                .filter_map(|q| {
                    let mut entry = q.entry.clone();
                    let changed = if super::super::control::is_user_prompt_entry(&entry) {
                        if !super::super::control::is_delivery_uncertain(&entry) {
                            return None;
                        }
                        super::producer::hold_uncertain_prompt(&mut entry, Vec::new)
                    } else {
                        super::producer::release_held_entry(&mut entry)
                    };
                    changed.then(|| (q.qid.clone(), entry))
                })
                .collect();
            if !hold_uncertain.is_empty() {
                self.write_queue_updates(hold_uncertain, false);
            }
        }
        self.receipts_due();
    }

    fn recover_pending_undo(&mut self) {
        let retained = super::super::undo::outstanding_retained_undos(&self.acked.header);
        if !retained.is_empty() {
            let id = self.id.clone();
            let deps = self.deps.clone();
            let inbox = self.ch.inbox.upgrade();
            drop(mixdog_rt::spawn("session-undo-retained", mixdog_rt::TaskClass::Work, async move {
                super::super::undo::record_retained_undos(&id, &deps, retained, inbox.as_ref()).await;
            }));
        }
        let Some(durable) = super::super::undo::pending_undo_from_header(&self.acked.header) else {
            return;
        };
        if !super::super::undo::is_blocking(&durable.public) {
            if durable.files_prepared {
                let is_committed = matches!(durable.public.receipt.as_ref().map(|r| &r.outcome), Some(mixdog_app_protocol::v2::thread::UndoOutcome::Committed));
                let skip_abandoned_kept = matches!(
                    durable.public.receipt.as_ref().map(|r| &r.outcome),
                    Some(mixdog_app_protocol::v2::thread::UndoOutcome::Abandoned { paths, .. }) if !paths.is_empty()
                );
                let skip_preserved = durable.preserve_op_dir || durable.public.receipt.as_ref().is_some_and(|r| r.files_state_unknown);
                if !skip_preserved
                    && !skip_abandoned_kept
                    && let Some(inbox) = self.ch.inbox.upgrade()
                {
                    let target = if is_committed {
                        mixdog_core_api::turn_review::UndoReclaimTarget::Committed
                    } else {
                        mixdog_core_api::turn_review::UndoReclaimTarget::Restored
                    };
                    super::super::undo::spawn_settled_reclaim(self.id.clone(), self.deps.clone(), inbox, durable, target);
                }
            }
            return;
        }
        if durable.public.phase == mixdog_app_protocol::v2::thread::PendingUndoPhase::NeedsAttention {
            return;
        }
        let Some(inbox) = self.ch.inbox.upgrade() else {
            return;
        };
        self.clear_holds += 1;
        self.undo_in_flight = true;
        let cancel = CancellationToken::new();
        self.undo_cancel = Some(cancel.clone());
        self.cell.undo_blocking.store(true, SeqCst);
        let clear_hold = ClearHold::new(self.jobs_tx.clone());
        let flight = UndoFlightGuard::new(self.jobs_tx.clone());
        super::super::undo::spawn_recovery(self.id.clone(), self.deps.clone(), self.ch.directory.clone(), inbox, durable, clear_hold, flight, cancel);
    }

    /// The crashed runs this open did not finalize (their context unreadable, their finalization or the recovery's save failed)
    /// end where the log stands, their drafts given up: no run of this process is any of them, and no later open finalizes
    /// them behind what the session writes after. Each close is accepted ahead of anything the session takes next; one a
    /// failed save holds is written again before it.
    fn close_unfinalized(&mut self) {
        let open: Vec<String> = self.projected.runs.keys().cloned().collect();
        // What a run given up saved of the provider continuation may cover output only its draft held.
        if !open.is_empty()
            && let Some(reset) = self.provider_state_change(None)
        {
            self.accept_record(reset, Class::Control, Display::None, Vec::new(), Vec::new());
        }
        let at = self.deps.clock.now_ms();
        for rid in open {
            let record = Record::Run(RunRecord {
                rid: id(&rid),
                phase: RunPhase::Interrupted,
                attribution: None,
                attempt: None,
                end: None,
                at: Some(at),
                op: None,
                detail: None,
            });
            let close = self.accept_record_entry(record, Class::Control, Display::None, Vec::new(), Vec::new());
            self.remove_draft_when_durable(&rid, Some(close));
            // A run given up ends its turn with no end row: the loop it was of closes as such a turn's does.
            let _ = self.close_loop(&TurnId::from(rid), at);
        }
    }
}
