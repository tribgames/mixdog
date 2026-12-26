//! Run end: outcome handling, closing a turn as failed or done, and amending the last row.

use super::super::run::Thought;
use super::*;

impl SessionActor {
    /// `completeTurn`'s `observeThird`: a session whose title work is done reads nothing; any other reads its model
    /// context only up to its third exchange, once the session holds the turn this end completes.
    fn observe_third_title(&mut self) {
        let Some(titles) = self.deps.titles.clone() else { return };
        let Some(session) = titles.third_due(self.id.as_str(), &self.projected.header) else { return };
        #[cfg(any(test, feature = "test-support"))]
        self.ledger(format!("title:read:{}", self.id.as_str()));
        let (store, lanes, thread) = (self.deps.store.clone(), self.deps.lanes, self.id.clone());
        drop(mixdog_rt::spawn("session-title", mixdog_rt::TaskClass::Work, async move {
            let read =
                super::super::run::fold_context_until(&store, &lanes, &thread, 0, |held: &mut Vec<Value>, rows: Vec<(mixdog_core_api::ids::ItemId, Value)>| {
                    crate::session::session_title::gather_exchanges(held, rows.into_iter().map(|(_, body)| body))
                });
            match read.await {
                Ok(messages) => {
                    titles.turn_completed(crate::session::session_title::TitleSession { messages, ..session });
                }
                Err(error) => tracing::warn!(thread = %thread, "[session-title] the exchanges were not read: {error:?}"),
            }
        }));
    }

    /// The end [`Self::run_ended`] parked behind the save of the prompt row it hands back, once the pump made that row durable
    /// or failed it: taken in that same pass. Whether it was.
    pub(super) fn take_landed_end(&mut self) -> bool {
        let landed = self.producers.places.is_empty() && self.end_parked() && self.run.as_ref().is_some_and(|run| *run.input.borrow() != InputState::Pending);
        if landed && let Some((turn, outcome, changes)) = self.ended_run.take() {
            self.run_ended(turn, outcome, changes);
        }
        landed
    }

    pub(super) fn run_ended(&mut self, turn: TurnId, outcome: RunOutcome, changes: Option<mixdog_protocol::TurnEndChanges>) {
        // The run's task is over: it runs nothing more a latch would have to abort.
        // Ending run latches does not settle an active steer attempt; unarmed permits are revoked
        // atomically and armed writers are signaled to finish or abort.
        self.cell.stop_latches.end(&self.id, &turn);
        self.signal_attempts_stop_or_end(&turn);
        self.arm_rest();
        self.arm_agent_idle();
        // The loop reads the control lane before the producer lane, so the end can overtake output the
        // run sent before it (a delta has no ack). Node's stream callback arms the warm
        // (`ask-callbacks.mjs:55`) synchronously, before the turn settles (`turn-settle.mjs`), so what the run
        // said is applied first. A row whose facts are being read is accepted before anything after it, the end included:
        // the end waits for it ([`Self::ended_run`]), so the close's entries are accepted behind the row's and the row is
        // applied to its own turn, never dropped as a late commit nor overtaken by the close's settle.
        while self.producers.places.len() < self.ch.prod_rx.max_capacity()
            && let Ok(msg) = self.ch.prod_rx.try_recv()
        {
            self.on_producer(msg);
        }
        if !self.producers.places.is_empty() && self.active(&turn) {
            #[cfg(any(test, feature = "test-support"))]
            self.ledger(format!("run:end-parked:{}", turn.as_str()));
            self.ended_run = Some((turn, outcome, changes));
            return;
        }
        // A Stop that hands the prompt back takes the prompt's row out of the session, which only a durable row can be: a run that
        // ended before its input's save landed closes once that save lands (or fails, and the row is withdrawn), so the prompt the
        // composer gets back is never also left committed.
        if matches!(outcome, RunOutcome::Interrupted)
            && self.run.as_ref().is_some_and(|run| run.turn == turn && *run.input.borrow() == InputState::Pending && run.prompt.snapshot().reclaim.is_some())
        {
            self.ended_run = Some((turn, outcome, changes));
            return;
        }
        let Some(mut slot) = self.run.take_if(|run| run.turn == turn) else {
            return;
        };
        self.cell.retain_detached_tools(turn.clone(), slot.cancel.in_flight_tools().clone());
        self.reset_wake_state();
        // A first title still waiting on the turn's output is released by its settling.
        slot.shown.send_replace(true);
        // The turn's terminal save writes the books still waiting, before its end.
        self.save_usage();
        // `onTurnSettled`: the run host's final result as it is, for a finished turn only.
        let turn_outcome = TurnOutcome {
            turn_id: turn.as_str().to_owned(),
            done: matches!(outcome, RunOutcome::Completed(_)),
            result: match &outcome {
                RunOutcome::Completed(result) => Some((**result).clone()),
                _ => None,
            },
            stalled: matches!(&outcome, RunOutcome::Failed(error) if mixdog_agent::agent_tool::watchdog::is_watchdog_abort(&error.message)),
            compact_failed: matches!(
                &outcome,
                RunOutcome::Failed(error)
                    if error.data.get("failureReason").and_then(Value::as_str)
                        == Some(mixdog_agent::agent_tool::flow::worker_turns::COMPACT_FAILED_FAILURE)
            ),
            queued: self.queue_starts_unasked(),
            submissions: slot.work.submissions.clone(),
        };
        // A worker's turn hears the final result first (`onTerminalResult`), then its outcome.
        // The outcome follows once the turn settled, as `askSession` returns after `runTurn`.
        if let Some((terminal, done)) = slot.agent {
            if let (Some(terminal), RunOutcome::Completed(result)) = (terminal, &outcome) {
                terminal(result);
            }
            self.agent_done.push((done, outcome.clone()));
        }
        for done in slot.joined {
            self.agent_done.push((done, outcome.clone()));
        }
        // The worker row's final status and finish land while the run still reads live: no listing sees the run gone and the
        // row running, or ended at the turn before.
        for listener in self.cell.turn_listeners() {
            listener.turn_ending(&turn_outcome);
        }
        self.deps.turn_starts.turn_ending(&self.id);
        let committed_messages = self.cell.run.load().as_ref().map_or(0, |active| active.unsaved_messages.load(SeqCst));
        self.cell.publish_run(None);
        // askSession's `_evictTerminalSessionRuntime`, once the turn has unwound.
        self.cell.progress.send_modify(|progress| progress.evict_terminal());
        // A stop that handed the prompt back (`reclaimInFlightPrompt`): it leaves the prompt history, another device's
        // composer is told, and the cancelled turn shows no end.
        let reclaimed = slot.prompt.take_reclaim().filter(|_| matches!(outcome, RunOutcome::Interrupted));
        // `settleStreamingTailAtClose` (`turn-stream.mjs`): the text the turn showed stays when it closes. Each live text of the
        // turn is settled as the turn's settles are (`Change::Settled`, decided at its show): a commit of it shown before it
        // owns the row, and one still pending, failed or never made leaves it to this one. Accepted before the turn's end
        // (whose fold drops the live items, and whose `turn/completed` clears a client's live text), so it is told first. A
        // stop that handed the prompt back takes the turn's rows with it (`reclaimInFlightPrompt`): nothing is settled then.
        // A text no record of the turn holds (the reply a failed turn streamed in part) is stored as a record of its
        // own that is no message: it reads the same live, in a snapshot, in any window and after a reload, and the
        // model's context holds none of it. So is a thought: a stopped run no longer tells the end of the one it was at.
        let (settled, committed) = (std::mem::take(&mut self.settled_texts), std::mem::take(&mut self.committed_texts));
        if reclaimed.is_none() {
            // What settled, was shown so, and that no commit followed: each ahead of what is still open, as it was shown.
            let uncommitted = settled.iter().filter(|id| !committed.contains(id));
            let mut shown: Vec<ThreadItem> =
                uncommitted.filter_map(|id| self.projected.window.iter().find(|row| row.item.id() == id)).map(|row| (*row.item).clone()).collect();
            let open = self.projected.live.iter().filter(|live| {
                live.turn == turn
                    && match &live.item {
                        ThreadItem::AgentMessage { text: mixdog_protocol::MaybeBlob::Inline(text), .. } => !text.trim().is_empty(),
                        ThreadItem::Reasoning { content, meta, .. } => Thought::redacted_in(meta) || content.iter().any(|text| !text.trim().is_empty()),
                        _ => false,
                    }
            });
            shown.extend(open.map(|live| live.item.clone()));
            for item in shown {
                // A text whose commit was accepted is that record's: the settle shows it only if the record is never written.
                if committed.contains(item.id()) {
                    self.accept_view(Change::Settled { turn: turn.clone(), item }, Vec::new());
                    continue;
                }
                match &item {
                    ThreadItem::AgentMessage { id, text: mixdog_protocol::MaybeBlob::Inline(text), .. } => {
                        self.show_stored(Some(&turn), id.as_str(), json!({ "kind": "assistant", "id": id.as_str(), "text": text }));
                    }
                    ThreadItem::Reasoning { id, content, meta, .. } => {
                        let now = self.deps.clock.now_ms();
                        let (started_at, at) = match meta.ext.get("startedAt").and_then(Value::as_i64) {
                            Some(started) => (started, meta.at.unwrap_or(now)),
                            // One still open states when it began as its time.
                            None => (meta.at.unwrap_or(now), now),
                        };
                        let text = content.concat();
                        let redacted = text.is_empty() && Thought::redacted_in(meta);
                        let ended = Thought { id: id.clone(), text, started_at, at, redacted };
                        self.show_stored(Some(&turn), ended.id.as_str(), ended.row());
                    }
                    _ => {}
                }
            }
        }
        self.withdraw_live_tool_calls(&turn);
        if let Some(reclaim) = &reclaimed {
            let (sid, row) = (slot.stop.clone(), slot.input_item.clone());
            self.apply_reclaim(reclaim, sid.as_deref(), &row);
        }
        // The display fields the turn waited to publish (`on_context_section`), a stopped turn's too: Node's phone shows them set
        // once a stopped turn closed (every Stop case of the phone's Stop recordings ends on `displayContextWindow` =
        // `autoCompactTokenLimit` = `compactBoundaryTokens` = the window; `completeTurn`'s `syncContextStats`, turn.mjs:530,835).
        if let Some(held) = self.held_display.take() {
            self.accept_view(Change::Section(Section::Context(held)), Vec::new());
        }
        // `setActiveTurnCount(-1)`: the parked warmups re-check.
        self.turn_prewarm_armed = false;
        self.deps.code_graph_prewarm.wake();
        self.deps.code_graph_prewarm.turn_settled();
        // An ended turn has no working messages left (`liveTurnMessages` ends with the turn).
        self.cell.turn_messages.send_replace(Default::default());
        self.steer_marked.retain(|qid| self.sending_steers.contains_key(qid.as_str()));
        self.abort_ended = Default::default();
        // Every row the turn took a queued copy into is committed by now: an id still held is of a row that never showed.
        self.suppressed.clear();
        // `settleTurn`'s `releaseWorkspace()`: every settled turn, whatever its outcome, starts
        // the removal of the snapshots it made, without waiting for it.
        if !matches!(outcome, RunOutcome::Completed(_)) {
            self.deps.snapshots.turn_aborted(&self.id);
        }
        self.deps.snapshots.turn_settled(&self.id);
        // `upsertLeadSession`: the workspace released, the lead's pool row goes idle; the pool lists a worker as ended, its run gone.
        self.deps.turn_starts.turn_settled(&self.id);
        self.side_asks.turn_ended(matches!(outcome, RunOutcome::Completed(_)));
        let prep_saved = self.arm_idle_prep();
        // `completeTurn`'s `setSession(mgr.getSession(...))` (`turn-settle.mjs:38`) re-installs the session through
        // `adoptSession`, whose `syncSessionCompaction` drops the resolved buffer the pre-send checks wrote and
        // follows the saved settings: a completed turn only.
        if matches!(outcome, RunOutcome::Completed(_)) {
            self.sync_compaction();
        }
        {
            let provider = slot.provider.as_str();
            match &outcome {
                RunOutcome::Completed(_) => {
                    self.deps.notices.turn_completed(provider);
                    self.observe_third_title();
                }
                RunOutcome::Failed(error) => self.deps.notices.turn_failed(provider, error.provider_error.as_ref().map(|detail| detail.kind.as_str())),
                RunOutcome::Interrupted => {}
            }
        }
        for listener in self.cell.turn_listeners() {
            listener.turn_settled(turn_outcome.clone());
        }
        let at = self.deps.clock.now_ms();
        let resolution = match outcome {
            RunOutcome::Interrupted => ApprovalResolution::Interrupted { at },
            _ => ApprovalResolution::Cancelled { at },
        };
        // A call the run let go of goes on past it with its approvals, unless the run was stopped, which stopped the call too.
        let detached = &self.detached;
        let stopped = slot.token.is_cancelled();
        let stays =
            |ask: &mixdog_core_api::domain::approval::ApprovalAsk| !stopped && ask.call_id.as_ref().is_some_and(|call| detached.contains(call.as_str()));
        self.handover.take_if(|(held, ask)| *held == turn && !stays(ask));
        for aid in self.book.take_run_but(&turn, stays) {
            self.resolve(aid, &turn, resolution.clone());
        }
        // `onGoalTurnSettled` (`turnOutcome`): the Goal runtime closes the turn's clock segment
        // and reads its outcome.
        let (status, error) = match &outcome {
            RunOutcome::Completed(_) => ("done", None),
            RunOutcome::Interrupted => ("cancelled", None),
            RunOutcome::Failed(error) => ("failed", Some(error)),
        };
        let taken_over = slot.interrupt_end == Some(InterruptEnd::Message);
        // The user's stop of a turn the core's stop was already ending is still the user's.
        let core_stopped = slot.cancel.close_reason() == mixdog_agent::interrupt::AbortReason::CoreStop;
        self.core_stopping |= core_stopped;
        let goes_on = matches!(outcome, RunOutcome::Interrupted) && (taken_over || (core_stopped && slot.stop.is_none()));
        let settle = super::super::goal_lane::settle_detail(status, error, slot.automatic, slot.tool_calls, goes_on);
        // The next turn waits for the settlement, as Node's queue drains after `runTurn` returns.
        self.settling = true;
        self.settling_turn = Some(turn.clone());
        self.settling_wake = slot.wake;
        if slot.start_failed {
            self.skip_drain_after_settle = true;
        } else if !self.shutting_down {
            let user_cancel = matches!(
                slot.cancel.close_reason(),
                mixdog_agent::interrupt::AbortReason::CliAbort
                    | mixdog_agent::interrupt::AbortReason::UserCancel
                    | mixdog_agent::interrupt::AbortReason::TurnAbort
                    | mixdog_agent::interrupt::AbortReason::UserCancelKeepPrompt
                    | mixdog_agent::interrupt::AbortReason::Unnamed
            );
            if matches!(outcome, RunOutcome::Interrupted) && slot.interrupt_end.is_none() && user_cancel {
                let _ = self.hold_user_later_prompts();
            } else if matches!(outcome, RunOutcome::Failed(_) | RunOutcome::Interrupted) {
                self.rehold_uncertain_prompts();
            }
        }
        // Stamp the turn's review checkpoint when its input row did not pre-stamp one (notably a
        // completion wake, which only receives a `checkpointId` once `review.start` actually ran).
        if slot.transcript.get("checkpointId").is_none()
            && let Some(checkpoint) = slot.review.checkpoint()
        {
            slot.transcript["checkpointId"] = json!(checkpoint);
        }
        let late = slot
            .transcript
            .get("checkpointId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|cp| !cp.is_empty())
            .and_then(|cp| self.late_turn_changes.remove(cp))
            .flatten();
        if self.run.is_none() {
            self.late_turn_changes.clear();
        }
        let changes = changes.or(late);
        // A wait on the person the run ended in (its requests were just taken) closes with it.
        let ended_at = self.deps.clock.now_ms();
        slot.paused.close(ended_at);
        mixdog_rt::uses::task_ended(turn.as_str(), ended_at, matches!(outcome, RunOutcome::Completed(_)));
        slot.live.unbilled(slot.live_output.unbilled_tokens());
        for (_, hold) in slot.sends {
            hold.end_at(u64::try_from(ended_at).unwrap_or_default());
        }
        let turn_loop = self.close_loop(&turn, ended_at);
        let quiet = matches!(&outcome, RunOutcome::Completed(result) if result.termination == Some(mixdog_agent::response::Termination::Quiet));
        match error {
            Some(error) => {
                // `transcriptMeta` carries the turn's `completionVerb` (`beginTurn`), which the failure's end and completion name.
                let mut transcript = slot.transcript.clone();
                transcript["completionVerb"] = json!(slot.verb);
                let failed = FailedClose {
                    refused: slot.start_failed,
                    error,
                    start_provider: &slot.provider,
                    route_meta: &slot.route_meta,
                    last: slot
                        .typed_input
                        .as_ref()
                        .filter(|typed| slot.last_model.as_ref().is_some_and(|last| last.iid == typed.iid))
                        .or(slot.last_model.as_ref()),
                    started_at: slot.started_at,
                    paused_ms: slot.paused.total,
                    turn_loop,
                    transcript: &transcript,
                    live: &mut slot.live,
                    changes: changes.as_ref(),
                };
                self.close_failed(&turn, failed, settle);
            }
            None => {
                let ended = match &outcome {
                    RunOutcome::Completed(result) => Some(("done", result.content.as_str())),
                    RunOutcome::Interrupted => Some(("cancelled", "")),
                    RunOutcome::Failed(_) => None,
                };
                // `completeTurn`: a refusal is told to the user before the turn's end row.
                if matches!(&outcome, RunOutcome::Completed(result) if result.termination == Some(mixdog_agent::response::Termination::Refusal)) {
                    self.run_shown(
                        turn.clone(),
                        RunShown::Notice {
                            text: REFUSAL_NOTICE.to_owned(),
                            tone: mixdog_agent::env::Tone::Warn,
                            notice: Some(mixdog_agent::env::NoticePayload::new("safety-refusal")),
                        },
                    );
                }
                if let Some((status, result)) = ended {
                    let done = DoneClose {
                        reclaimed: reclaimed.is_some() || slot.start_failed,
                        interrupt_end: slot.interrupt_end.filter(|_| matches!(outcome, RunOutcome::Interrupted)),
                        status,
                        verb: slot.verb,
                        result,
                        quiet,
                        route_meta: &slot.route_meta,
                        last: slot.last_model.as_ref(),
                        started_at: slot.started_at,
                        paused_ms: slot.paused.total,
                        turn_loop,
                        transcript: &slot.transcript,
                        live: &mut slot.live,
                        changes: changes.as_ref(),
                    };
                    self.close_done(&turn, done);
                }
                // A quiet end has no reply to record the completion on: the message its last request ended with has it, so the
                // turn does not read as still open and a later message is kept out of what was sent.
                if quiet && let Some(mut last) = slot.last_model.clone() {
                    if let Slot::Inline(body) = &mut last.body {
                        mixdog_agent::interrupt::mark_sent_request_tail(body);
                    }
                    let elapsed = (ended_at - slot.started_at - slot.paused.total).max(0);
                    let mut completion = json!({ "status": "done", "verb": slot.verb, "elapsedMs": elapsed });
                    if let Some(checkpoint) = slot.transcript.get("checkpointId") {
                        completion["checkpointId"] = checkpoint.clone();
                    }
                    self.amend_last_with(&last, completion);
                }
                self.settle_goal(settle);
            }
        }
        // An end the turn stored carries the settlement of the loop it closed; with none stored, a row of its own does.
        self.show_loop_closing();
        // `acknowledgePendingGoalReminder`: only an accepted turn clears the marker it carried.
        if let (RunOutcome::Completed(_), Some(revision)) = (&outcome, slot.goal_reminder)
            && let Some(change) = super::super::goal_reminder::acknowledge(&self.projected.header, revision, self.deps.clock.now_ms())
        {
            let meta = Record::Meta(MetaRecord { op: None, change: Slot::Inline(change) });
            self.accept_record(meta, Class::Normal, Display::None, Vec::new(), Vec::new());
        }
        // The reminders the turn carried (`ask-turn-settle.mjs:148-164`: deferred delta, workflow, settings, orchestration
        // mode, working folder, setup): only an accepted turn tells them; a failed or interrupted one leaves them
        // pending for the next turn.
        let carried = slot.notice.take();
        if matches!(outcome, RunOutcome::Completed(_))
            && let Some(change) = super::super::reminders::acknowledge(&self.projected.header, &carried, self.deps.clock.now_ms())
        {
            let meta = Record::Meta(MetaRecord { op: None, change: Slot::Inline(change) });
            self.accept_record(meta, Class::Normal, Display::None, Vec::new(), Vec::new());
        }
        if !slot.start_failed {
            if let RunOutcome::Completed(result) = &outcome {
                let termination = result.termination.and_then(|termination| match termination {
                    mixdog_agent::response::Termination::Refusal => Some("refusal"),
                    mixdog_agent::response::Termination::Truncated => Some("truncated"),
                    mixdog_agent::response::Termination::Empty => Some("empty"),
                    mixdog_agent::response::Termination::Quiet => None,
                });
                self.completed_reasons = Some((turn.as_str().to_owned(), result.stop_reason.clone(), termination.map(str::to_owned)));
            }
            let (phase, detail) = match outcome {
                RunOutcome::Completed(_) => (RunPhase::Completed, None),
                RunOutcome::Interrupted => (RunPhase::Interrupted, None),
                // The record is read back, forked and restored, and its error is the one `turn/completed` carries: its
                // message is masked as the failure record's `errorDetails` is (`safeErrorDetails`, `turn-failure.mjs`).
                RunOutcome::Failed(mut error) => {
                    error.message = mixdog_ai::service::error_text::safe_error_details(&error.message);
                    (RunPhase::Failed, Some(Slot::Inline(serde_json::to_value(&error).expect("protocol types serialize"))))
                }
            };
            let completed = phase == RunPhase::Completed;
            let record = Record::Run(RunRecord { rid: id(turn.as_str()), phase, attribution: None, attempt: None, end: None, at: Some(at), op: None, detail });
            // The settle's stamps are accepted before the record that ends the turn: Node writes the session record before it
            // reports the turn finished, so a list read after `turn/completed` already shows the stamped activity.
            let mut set = turn_end_stamps(&turn, phase, at, quiet);
            if quiet && let Some(cursor) = self.read_past(committed_messages) {
                set.insert(super::super::thread_settings::READ_STATE.into(), cursor);
            }
            let meta = Record::Meta(MetaRecord { op: None, change: Slot::Inline(HeaderChange { set, ..Default::default() }) });
            self.coverage = Some(self.accept_record_entry(meta, Class::Control, Display::None, Vec::new(), Vec::new()));
            // `clearTurnCheckpoint` once the terminal save landed: the draft goes with nothing left to recover. Until it goes,
            // a value marked meanwhile is taken out of it, as while the run streamed.
            if slot.journal.written() {
                let marks = std::mem::replace(&mut slot._marks, Box::new(()));
                self.ended_drafts.insert(turn.as_str().to_owned(), (std::mem::take(&mut slot.journal), marks));
            }
            let mut effects: Vec<Effect> = prep_saved.map(Effect::ItemAck).into_iter().collect();
            if completed {
                effects.push(Effect::ItemAck(self.ingest_when_durable()));
            }
            self.accept_record(record, Class::Control, Display::None, Vec::new(), effects);
            self.remove_draft_when_durable(turn.as_str(), None);
        }
        // The stopped run's close (its end, the hand-back's rewind) is accepted: the Stop's owed outcome progresses behind it. A run
        // whose output committed before it ended hands nothing back after all.
        if let Some(sid) = slot.stop.take() {
            if reclaimed.is_some() {
                self.stop_rewound(&sid);
            } else {
                self.stop_unowed(&sid);
            }
        }
        if self.deleting {
            self.delete_turn_ended();
        }
        self.run_deferred_prune();
        // The queue moves on, and the thread may unload, once the settlement is back
        // (`JobDone::GoalSettled`).
    }

    /// `attachFailedTurnCompletion(session.messages, completion)` (`ask-turn-failure.mjs:176-177`,
    /// `ask-turn-settle.mjs:85-96`): a failed turn's end is recorded on the last message of the conversation, its
    /// tool result, last reply or the prompt itself, as `meta.transcript.completion` (an amend of that row's body), so
    /// a retry finds the failed turn's identity and provenance (`failedTurnMessage`, `cache-warm.mjs:508-527`). A quiet end is
    /// recorded there too. Not for a system message.
    fn amend_last_with(&mut self, last: &ItemRecord, completion: Value) {
        if let Slot::Inline(body) = &last.body
            && body.pointer("/meta/backgroundPending").and_then(Value::as_bool) == Some(true)
            && let Some(call) = body.get("toolCallId").and_then(Value::as_str)
        {
            self.detached_failures.insert(call.to_owned(), (last.clone(), completion.clone()));
        }
        if let Some((record, _)) = Self::amend_transcript(last, "completion", completion) {
            self.accept_record(record, Class::Normal, Display::None, Vec::new(), Vec::new());
        }
    }

    /// The amend that sets `meta.transcript.<key>` on row `last`, and the amended row. `None` for a system message
    /// or a body not held inline.
    pub(super) fn amend_transcript(last: &ItemRecord, key: &str, value: Value) -> Option<(Record, ItemRecord)> {
        let Slot::Inline(body) = &last.body else { return None };
        if body.get("role").and_then(Value::as_str) == Some("system") {
            return None;
        }
        let mut next = body.clone();
        let message = next.as_object_mut()?;
        let meta = message.entry("meta").or_insert_with(|| json!({}));
        if !meta.is_object() {
            *meta = json!({});
        }
        let transcript = meta.as_object_mut().expect("meta is an object").entry("transcript").or_insert_with(|| json!({}));
        if !transcript.is_object() {
            *transcript = json!({});
        }
        transcript.as_object_mut().expect("transcript is an object").insert(key.into(), value);
        let amended = ItemRecord { body: Slot::Inline(next.clone()), ..last.clone() };
        let record = Record::Amend(AmendRecord { iid: last.iid.clone(), op: None, refs: last.refs.clone(), body: Slot::Inline(next) });
        Some((record, amended))
    }

    /// A failed turn's close (`failTurn`, `publishTurnClose`, `settleTurn`): the completion is recorded on the last
    /// message (`attachFailedTurnCompletion`, `ask-turn-settle.mjs:84`), the turn's end is stored as a record of the
    /// turn, built from what the run showed (`turnDoneItem`, `turn.mjs:573`), then `beginQuotaSettlement` reads that
    /// end, then the Goal settles (`turn.mjs:644-688`). Both settlements run when the end is released; if its record
    /// cannot be written, no end is shown and only the Goal settles (see [`Self::fail_entry`]). A failure record that
    /// cannot be built (a typed `MalformedFacts`) shows no end and settles no quota; the Goal still settles.
    pub(super) fn close_failed(&mut self, turn: &TurnId, failed: FailedClose<'_>, settle: Value) {
        self.clear_active_tools();
        let now = self.deps.clock.now_ms();
        failed.live.close(now);
        self.turns_closed += 1;
        self.publish_stats();
        // `session.provider || raw.provider`, `session.model || raw.modelId` (`failedTurnCompletion`).
        let header = |key: &str| self.projected.header.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
        let raw = |key: &str| failed.transcript.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
        let provider = header("provider").or_else(|| raw("provider")).unwrap_or_default();
        let model = header("model").or_else(|| raw("modelId")).unwrap_or_default();
        let facts = super::super::failure_record::Facts {
            raw: failed.transcript,
            started_at: failed.started_at,
            paused_ms: failed.paused_ms,
            now,
            attempt_id: new_id(),
            route: super::super::failure_record::Route { provider: &provider, model: &model },
        };
        // The live end is built on the route the turn started with, the durable completion on the session's route now:
        // a quota stop names `route.provider`/`route.model` by model id (`routeMeta.model` is its display name).
        let model_id = failed.route_meta.get("modelId").or_else(|| failed.route_meta.get("model")).and_then(Value::as_str).unwrap_or_default();
        let live_route = super::super::failure_record::Route { provider: failed.start_provider, model: model_id };
        let records =
            (super::super::failure_record::failure_record(failed.error, &live_route), super::super::failure_record::failure_record(failed.error, &facts.route));
        let (mut live_record, mut record) = match records {
            (Ok(live), Ok(record)) => (live, record),
            (Err(malformed), _) | (_, Err(malformed)) => {
                tracing::error!("the failed turn {} shows no end and settles no quota: {malformed}", turn.as_str());
                return self.settle_goal(settle);
            }
        };
        let pin = header("account");
        super::super::failure_record::name_pinned_account(&mut live_record, &provider, pin.as_deref());
        super::super::failure_record::name_pinned_account(&mut record, &provider, pin.as_deref());
        super::super::failure_record::log_failure("ask-error", self.id.as_str(), turn.as_str(), failed.error, &facts.route);
        // `failTurn` (`turn.mjs:570`): the failure's text is a toast of the transcript's owner, besides the end.
        let detail = live_record.get("detail").and_then(Value::as_str).map(super::super::live_rows::polish_notice_text).unwrap_or_default();
        let failure_notice = failed
            .error
            .data
            .get(super::super::failure_record::FAILURE_NOTICE_KEY)
            .and_then(|v| serde_json::from_value::<mixdog_agent::env::NoticePayload>(v.clone()).ok());
        self.push_toast_with(&detail, "error", Some("transcript"), failure_notice.as_ref(), Vec::new());
        // A refused start left nothing of the turn in the log: it stores no end, and settles no quota on one.
        if failed.refused {
            return self.settle_goal(settle);
        }
        let mut row = super::super::live_end::live_end_row(failed.live, &facts, failed.route_meta, "failed", None, &live_record, failed.changes, &new_id());
        self.stamp_end(&mut row, failed.turn_loop);
        // The completion on the last message is what a retry reads; the turn's end is the record written here. The two
        // are one unit: an end is stored only with the completion it stands on.
        self.outbox.begin_unit(false);
        if let Some(last) = failed.last {
            self.amend_last_with(last, super::super::failure_record::failed_completion(&record, &facts));
        }
        let stored = self.store_end(turn, row, vec![Effect::TurnClosed { turn: turn.clone(), settle }]);
        self.end_stored(failed.turn_loop);
        self.outbox.end_unit();
        if let Err(effects) = stored {
            // No end is shown, so no quota settles on it: the Goal still settles, as when the end's record fails.
            for effect in effects {
                if let Effect::TurnClosed { settle, .. } = effect {
                    self.settle_goal(settle);
                }
            }
        }
    }

    /// What a stop that handed the prompt back changes besides the turn's rows (`reclaimInFlightPrompt`): the text leaves
    /// the prompt history, and when another device cancelled, the device that sent the prompt gets it through
    /// `thread/promptRestore` (the canceller's reply never carries it).
    /// `sid`: the Stop that owes the hand-back; `row`: the stopped turn's input row.
    fn apply_reclaim(&mut self, reclaim: &super::super::stop::Reclaim, sid: Option<&str>, row: &mixdog_core_api::ids::ItemId) {
        if reclaim.text.is_empty() {
            return;
        }
        self.accept_view(Change::PromptWithout(reclaim.text.clone()), Vec::new());
        // The prompt's row, and every row after it, leave the transcript (`reclaimInFlightPrompt` removes the turn's prompt),
        // by the thread's own rewind as `PromptRewound` does, at the turn's own input row (a crash recovery finishes the same one).
        self.rewind_row(row.as_str());
        // Another device's prompt is published in the session state for it, under the id and `at` its Stop's record stores.
        if let Some(device) = &reclaim.handoff {
            match sid.and_then(|sid| self.stops.owed(sid)).map(|owed| owed.restore.clone()) {
                Some(restore) => self.show_restore(&restore),
                None => {
                    let restore = prompt_restore(reclaim.ids.clone(), reclaim.text.clone(), device.clone(), self.deps.clock.now_ms());
                    self.accept_view(Change::Section(Section::PromptRestore(Some(restore))), Vec::new());
                }
            }
        }
    }

    /// A finished or stopped turn's close (`publishTurnClose`): the turn's end is stored as a record of the turn, built
    /// from what the run showed (`turnDoneItem`, `turn.mjs:573`), unless a turn that finished normally did nothing
    /// (`isNoOpTurn`). A quiet end is stored too, as one no text answers: whoever waits for the turn's answer waits no more. No
    /// message of the turn shows an end of its own, live or read back
    /// ([`Self::submit_encode`]): this record is the turn's one end. A `done` end takes the verb its reply's completion records
    /// (`pickDoneVerb`, stamped when the reply committed), else the turn's own; a `cancelled` end has no reply.
    /// `reclaimed` (the stopped turn's prompt handed back to the composer, `abort.mjs:65`) suppresses the end, as in Node.
    pub(super) fn close_done(&mut self, turn: &TurnId, done: DoneClose<'_>) {
        self.clear_active_tools();
        let now = self.deps.clock.now_ms();
        done.live.close(now);
        let finished = done.status == "done";
        if finished && !done.quiet && done.live.is_no_op(done.result) {
            return;
        }
        self.turns_closed += 1;
        self.publish_stats();
        if done.reclaimed {
            return;
        }
        let reply = done.last.filter(|_| finished).and_then(|last| {
            let Slot::Inline(body) = &last.body else { return None };
            if body.get("role").and_then(Value::as_str) != Some("assistant") {
                return None;
            }
            let completion = body.pointer("/meta/transcript/completion")?;
            let answer = super::super::transcript::transcript_rows::answer_id(last.iid.as_str(), body).map(str::to_owned);
            Some((answer, completion.get("verb").and_then(Value::as_str).map(str::to_owned)))
        });
        let mut raw = done.transcript.clone();
        raw["completionVerb"] = json!(reply.as_ref().and_then(|(_, verb)| verb.as_deref()).unwrap_or(done.verb));
        let facts = super::super::failure_record::Facts {
            raw: &raw,
            started_at: done.started_at,
            paused_ms: done.paused_ms,
            now,
            attempt_id: new_id(),
            route: super::super::failure_record::Route { provider: "", model: "" },
        };
        let mut row = super::super::live_end::live_end_row(
            done.live,
            &facts,
            done.route_meta,
            done.status,
            reply.as_ref().and_then(|(answer, _)| answer.as_deref()),
            &serde_json::Map::new(),
            done.changes,
            &new_id(),
        );
        if done.quiet {
            row.insert("reacted".into(), json!(true));
        }
        // A turn the user's message took over says so on its end, live and read back alike, whatever its input row shows.
        if done.interrupt_end == Some(InterruptEnd::Message) {
            row.insert("cause".into(), json!(MESSAGE_CAUSE));
        }
        self.stamp_end(&mut row, done.turn_loop);
        self.outbox.begin_unit(false);
        let _ = self.store_end(turn, row, Vec::new());
        self.end_stored(done.turn_loop);
        self.outbox.end_unit();
    }

    /// Today's `terminalSave.then(() => ingestSessionTurn(session))`: once the completed turn's
    /// terminal record is durable, its model context goes to the session-search copy. A failed
    /// save ingests nothing.
    pub(super) fn ingest_when_durable(&self) -> oneshot::Sender<Result<(), RunError>> {
        let (tx, rx) = oneshot::channel();
        let context = ModelContext {
            store: self.deps.store.clone(),
            sensitive: self.deps.sensitive.clone(),
            lanes: self.deps.lanes,
            thread: self.id.clone(),
            input: mixdog_core_api::ids::ItemId::from(String::new()),
        };
        let header = self.projected.header.clone();
        let search = self.deps.search.clone();
        tokio::spawn(async move {
            if !matches!(rx.await, Ok(Ok(()))) {
                return;
            }
            if let Ok(rows) = context.read().await {
                search.ingest_turn(&context.thread, &header, super::super::search_backfill::search_messages(rows));
            }
        });
        tx
    }

    /// What `hasResumeInput` and `scheduleQuotaResume` read of the session now; the transcript
    /// is the shown one (rows show once durable).
    pub(super) fn resume_check(&self) -> super::super::quota_lane::ResumeCheck {
        let route = |key: &str| self.projected.header.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        super::super::quota_lane::ResumeCheck {
            session_id: self.id.as_str().to_owned(),
            items: super::super::quota_lane::transcript_rows(self.acked.window.iter().map(|row| row.item.as_ref())),
            context: ModelContext {
                store: self.deps.store.clone(),
                sensitive: self.deps.sensitive.clone(),
                lanes: self.deps.lanes,
                thread: self.id.clone(),
                input: mixdog_core_api::ids::ItemId::from(String::new()),
            },
            goal_id: self.projected.sections.goal.as_ref().and_then(|goal| goal.get("id")).and_then(Value::as_str).unwrap_or_default().to_owned(),
            quota: self.deps.quota.goals.clone(),
            route_provider: route("provider"),
            route_model: route("model"),
        }
    }
}

/// The header stamps a turn's end accepts before its run record. The last quiet end and the last other one are told apart, so
/// a client that marks a session whose work ended leaves out one with nothing to read, and only that one.
fn turn_end_stamps(turn: &TurnId, phase: RunPhase, at: i64, quiet: bool) -> serde_json::Map<String, Value> {
    let mut set = serde_json::Map::new();
    set.insert(if quiet { "quietEndedAt" } else { "newsEndedAt" }.into(), json!(at));
    if phase == RunPhase::Completed {
        // `ask-turn-settle.mjs:132-139`: the completed turn stamps the record's activity,
        // and from this turn on an owner close of the session is recorded on it
        // (`resumableAfterReap`).
        set.insert("updatedAt".into(), json!(at));
        set.insert("lastUsedAt".into(), json!(at));
        set.insert("closeProvenance".into(), json!(1));
        set.insert("lastTurnCompletedAt".into(), json!(at));
        // `session.turnCoverage = turnToken` (`ask-turn-settle.mjs`). The loop's last iteration and
        // the session's tool-call total are written by each model call (`persistIterationMetrics`).
        set.insert("turnCoverage".into(), json!(turn.as_str()));
        return set;
    }
    // A cancelled or failed turn is finalized too: `session.turnCoverage = turnCheckpointToken`
    // (`ask-turn-failure.mjs:185`), and nothing else of the settle's stamps.
    set.insert("turnCoverage".into(), json!(turn.as_str()));
    // A cancelled turn is finalized through the close snapshot (`finalizeCancelledTurn` ->
    // `prepareCloseSnapshot`, `ask-turn-failure.mjs:129`), which stamps the record's activity
    // (`ask-turn-state.mjs:256-257`): a Stopped thread's row has `activityAt` = `updatedAt`.
    if phase == RunPhase::Interrupted {
        set.insert("updatedAt".into(), json!(at));
        set.insert("lastUsedAt".into(), json!(at));
    }
    set
}

#[cfg(test)]
mod turn_end_stamps_tests {
    use super::*;

    /// A completed turn stamps its activity, close provenance and coverage; a stopped one its coverage and activity; a
    /// failed one its coverage alone.
    #[test]
    fn each_outcome_stamps_its_own_fields() {
        let turn = TurnId::from("turn-1".to_owned());
        assert_eq!(
            Value::Object(turn_end_stamps(&turn, RunPhase::Completed, 7, false)),
            json!({ "newsEndedAt": 7, "updatedAt": 7, "lastUsedAt": 7, "closeProvenance": 1, "lastTurnCompletedAt": 7, "turnCoverage": "turn-1" })
        );
        assert_eq!(
            Value::Object(turn_end_stamps(&turn, RunPhase::Interrupted, 7, false)),
            json!({ "newsEndedAt": 7, "turnCoverage": "turn-1", "updatedAt": 7, "lastUsedAt": 7 })
        );
        assert_eq!(Value::Object(turn_end_stamps(&turn, RunPhase::Failed, 7, false)), json!({ "newsEndedAt": 7, "turnCoverage": "turn-1" }));
        let quiet = turn_end_stamps(&turn, RunPhase::Completed, 7, true);
        assert_eq!((quiet.get("quietEndedAt"), quiet.get("newsEndedAt")), (Some(&json!(7)), None));
    }
}
