//! What a released change tells clients: the notes it derives and the frames and cell they are published in.

use super::super::transcript::transcript_rows::texts_unshown;
use mixdog_services::memory::ingest_shape::item_id;
use mixdog_services::memory::ingest_shape::with_item_id;

use super::*;

impl SessionActor {
    pub(super) fn fold_shown_items(&mut self, change: &Change, ordinal: Option<u64>, notes: &mut Vec<Note>) {
        let Change::Record { record, display } = change else { return };
        if !display.has_items() {
            return;
        }
        match &**record {
            Record::Item(row) => {
                for shown in display.iter_shown() {
                    match shown {
                        ShownRef::Item(item, _) => {
                            let folded = match item {
                                ThreadItem::ToolCall { run, .. } => {
                                    run.call_id.as_ref().and_then(|call| self.early_results.remove(call)).and_then(|(_, update)| self.fold_early(&update))
                                }
                                _ => None,
                            };
                            self.track_active_tool(folded.as_ref().unwrap_or(item));
                            if let Some(ordinal) = ordinal
                                && let Some(projected) = self.projected.window.iter_mut().find(|projected| projected.item.id() == item.id())
                            {
                                projected.ordinal = Some(ordinal);
                            }
                        }
                        ShownRef::Update(update) => {
                            if let ThreadItem::ToolCall { run, .. } = update
                                && let Some(call) = &run.call_id
                            {
                                self.early_results.remove(call);
                            }
                            self.track_active_tool(update);
                            if let Some(merged) = self.acked.shown_for(update) {
                                notes.push(item_completed(&self.id, row, &merged, Vec::new()));
                            }
                        }
                    }
                }
            }
            Record::Amend(_) => {
                for shown in display.iter_shown() {
                    match shown {
                        ShownRef::Update(update @ ThreadItem::ToolCall { run, .. }) => {
                            if let Some(call) = &run.call_id {
                                self.early_results.remove(call);
                            }
                            self.track_active_tool(update);
                            if let Some(merged) = self.acked.shown_for(update) {
                                let turn_id = match &*merged {
                                    ThreadItem::ToolCall { meta, .. } => meta.turn_id.clone().unwrap_or_else(|| TurnId::from("")),
                                    _ => TurnId::from(""),
                                };
                                notes.push(Note::new(
                                    "item/completed",
                                    &ItemNotificationParams {
                                        thread_id: self.id.clone(),
                                        turn_id,
                                        item: (*merged).clone(),
                                        room_view: None,
                                        texts: Vec::new(),
                                    },
                                ));
                            }
                        }
                        ShownRef::Update(update @ ThreadItem::TurnEnd { .. }) => {
                            let item = self.acked.shown_for(update).map_or_else(|| update.clone(), |merged| (*merged).clone());
                            let turn_id = match &item {
                                ThreadItem::TurnEnd { meta, .. } => meta.turn_id.clone().unwrap_or_else(|| TurnId::from("")),
                                _ => TurnId::from(""),
                            };
                            notes.push(Note::new(
                                "item/completed",
                                &ItemNotificationParams { thread_id: self.id.clone(), turn_id, item, room_view: None, texts: Vec::new() },
                            ));
                        }
                        _ => continue,
                    }
                }
            }
            _ => {}
        }
    }

    pub(super) fn tell_visible_items(&self, change: &Change, notes: &mut Vec<Note>) {
        if let Change::Record { record, display } = change
            && display.has_items()
            && let Record::Item(row) = &**record
            && row.visible
        {
            let mut texts = texts_unshown(row, display.iter_shown().filter_map(ShownRef::into_item));
            for shown in display.iter_shown() {
                let ShownRef::Item(item, _) = shown else { continue };
                let told = self.acked.window.iter().find(|held| held.item.id() == item.id()).map_or(item, |held| held.item.as_ref());
                notes.push(item_completed(&self.id, row, told, std::mem::take(&mut texts)));
            }
        }
    }

    pub(super) fn derived_notes(
        &self,
        change: &Change,
        title_before: &Option<String>,
        queue_before: &[Value],
        browser_approval_resolved: bool,
        notes: &mut Vec<Note>,
    ) {
        let thread = &self.id;
        match change {
            Change::Record { record, .. } => match &**record {
                Record::Run(run) => {
                    if let Some(mut turn) = turn_of(run) {
                        if let Some((_, stop, termination)) =
                            self.completed_reasons.as_ref().filter(|(rid, ..)| run.phase == RunPhase::Completed && rid == run.rid.as_str())
                        {
                            turn.stop_reason = stop.clone();
                            turn.termination_reason = termination.clone();
                        }
                        let method = if run.phase == RunPhase::Started { "turn/started" } else { "turn/completed" };
                        notes.push(Note::new(method, &TurnNotificationParams { thread_id: thread.clone(), turn }));
                        // The runtime changes at both ends: busy with its spinner as the turn begins, idle as it ends. A hidden
                        // input's start is published with the runtime's next change (`RunSlot::hidden`).
                        let hidden_start =
                            run.phase == RunPhase::Started && self.run.as_ref().is_some_and(|slot| slot.hidden && slot.turn.as_str() == run.rid.as_str());
                        if hidden_start {
                            self.runtime_held.store(true, SeqCst);
                        } else {
                            notes.push(self.runtime_note());
                        }
                    }
                }
                // Publish `thread/queue/changed` whenever the visible queue projection changes (including
                // `QueueAction::Update` transitioning an unknown-outcome entry to held); unchanged edits emit nothing.
                Record::Queue(queue) => {
                    if self.acked.queued_rows() != queue_before {
                        notes
                            .push(Note::new("thread/queue/changed", &ThreadQueueChangedParams { thread_id: thread.clone(), queued: self.acked.queued_rows() }));
                    }
                    if matches!(queue.action, QueueAction::Enqueue | QueueAction::Prioritize)
                        && let Some(active) = self.cell.run.load_full()
                    {
                        active.signals.notify_queue_durable();
                    }
                }
                Record::Approval(approval) if approval.phase != ApprovalPhase::Requested && !browser_approval_resolved => {
                    notes.push(self.section_note(&Section::Approvals(self.acked.sections.approvals.clone().unwrap_or_default())));
                }
                Record::Meta(_) | Record::Session(_) => {
                    if let Record::Meta(meta) = &**record
                        && let mixdog_store::schema::blob::Slot::Inline(header) = &meta.change
                    {
                        // `toolMode` is runtime state (Node's `runtime.toolMode`), moved by `thread/setToolMode` in the header.
                        if header.set.contains_key("toolMode") {
                            notes.push(self.runtime_note());
                        }
                        if WORKFLOW_KEYS.iter().any(|key| header.set.contains_key(*key) || header.unset.iter().any(|unset| unset.as_str() == *key)) {
                            notes.push(self.workflow_note());
                        }
                    }
                    if self.acked.sections.title != *title_before
                        && let Some(title) = &self.acked.sections.title
                    {
                        notes.push(Note::new("thread/name/updated", &ThreadNameUpdatedParams { thread_id: thread.clone(), title: title.clone() }));
                    }
                }
                _ => {}
            },
            Change::Section(section) => {
                // A held start is told by the runtime's next note, whatever that one is of: the view then turns busy.
                let figures = matches!(section, Section::Spinner(fields) if fields.keys().all(|key| LIVE_FIGURES.contains(&key.as_str())))
                    && !self.runtime_held.load(SeqCst);
                notes.push(Note { figures, ..self.section_note(section) });
            }
            _ => {}
        }
    }

    pub(super) fn section_note(&self, section: &Section) -> Note {
        fn note<T: Serialize>(method: &'static str, thread: &ThreadId, value: T) -> Note {
            Note::new(method, &ThreadSectionParams { thread_id: thread.clone(), value })
        }
        let t = &self.id;
        match section {
            Section::Runtime(_)
            | Section::ProgressHint(_)
            | Section::Spinner(_)
            | Section::SpinnerQuiet(_)
            | Section::Command(_)
            | Section::Toasts(_)
            | Section::ActiveTools(_)
            | Section::SetupChanged(_)
            | Section::TurnLoop(_) => self.runtime_note(),
            Section::Route(_) | Section::TurnEffort(_) => note("thread/route/updated", t, self.acked.route()),
            Section::Context(_) => note("thread/context/updated", t, self.acked.context()),
            Section::Todo(v) => note("thread/todo/updated", t, v),
            Section::Goal(Some(v)) => Note::new("thread/goal/updated", &ThreadValueParams { thread_id: t.clone(), value: v.clone() }),
            Section::Goal(None) => Note::new("thread/goal/cleared", &ThreadIdParams { thread_id: t.clone() }),
            Section::QuotaResume(v) => note("thread/quotaResume/updated", t, v),
            Section::Agents(v) => note("thread/agents/updated", t, v),
            Section::ShellJobs(v) => note("thread/shellJobs/updated", t, v),
            Section::Workspace(v) => note("thread/workspace/updated", t, v),
            Section::Approvals(v) => note("thread/approvals/updated", t, v),
            Section::PromptRestore(v) => note("thread/promptRestore", t, v),
            Section::PendingUndo(v) => note("thread/pendingUndo/updated", t, v),
            Section::UndoScope(v) => note("thread/undoScope/updated", t, v),
            Section::Damage(v) => note("thread/damage/updated", t, v),
            Section::ProviderAccount(v) => note("thread/providerAccount/changed", t, v),
            Section::Remote(v) => note("thread/remote/updated", t, v),
            Section::SetupUiRequest(v) => note("thread/setupUiRequest/updated", t, v),
            Section::RoomView(v) => note("thread/roomView/updated", t, v),
        }
    }

    /// The runtime section with the storage state as it is now, the held start still held (see [`Self::view`]).
    pub(super) fn storage_note(&self) -> Note {
        let mut value = self.acked.runtime(self.storage());
        if self.runtime_held.load(SeqCst) {
            value.busy = false;
            value.spinner = None;
        }
        Note::new("thread/runtime/updated", &ThreadSectionParams { thread_id: self.id.clone(), value })
    }

    /// The workflow section as the header and a staged workflow's published meta give it ([`SessionState::workflow`]).
    pub(super) fn workflow_note(&self) -> Note {
        Note::new("thread/workflow/updated", &ThreadSectionParams { thread_id: self.id.clone(), value: self.acked.workflow() })
    }

    pub(super) fn runtime_note(&self) -> Note {
        self.runtime_held.store(false, SeqCst);
        Note::new("thread/runtime/updated", &ThreadSectionParams { thread_id: self.id.clone(), value: self.acked.runtime(self.storage()) })
    }

    pub(super) fn effect_done(&mut self, effect: Effect) {
        match effect {
            // A stored receipt's entry is withdrawn by a failed barrier, never held: it comes here at its record's ordinal.
            Effect::Kept { tx, value } => self.effect_done(Effect::Reply { op: None, tx, value }),
            Effect::Stored { op, tx, value } => self.effect_done(Effect::Reply { op, tx, value }),
            Effect::Reply { op, tx, value } => {
                // The first reply of a created thread is its `session` record's: the thread exists.
                self.uncreated = false;
                if let Some(seed) = self.seed.take() {
                    seed.keep();
                }
                if let Some(op) = &op {
                    self.ops.applied(op, &value);
                }
                // A change released by the pump is answered once its view is published (`replies_after_publish`).
                match tx {
                    Some(tx) if self.releasing => self.replies_after_publish.push((tx, value)),
                    Some(tx) => {
                        let _ = tx.send(Ok(Reply::Value(value)));
                    }
                    None => {}
                }
            }
            Effect::InputDurable => {
                if let Some(run) = &self.run {
                    run.input.send_replace(InputState::Durable);
                }
            }
            Effect::ItemAck(tx) | Effect::DraftAck(tx) | Effect::MarkAck(tx) => {
                let _ = tx.send(Ok(()));
            }
            // A stop that came while the request was being saved closes it: its card is never shown.
            Effect::PublishApproval { aid, .. } if self.book.open_request(aid).is_some_and(|(turn, ask)| !self.asks_for(turn, ask)) => {}
            Effect::PublishApproval { aid, request, question } => {
                self.deps.server_requests.publish(request);
                if let Some(card) = question.filter(|_| self.book.open_request(aid).is_some()) {
                    self.hand_question(aid, card);
                }
                // `approveToolRequest` sets the spinner's `tool-approval` before `requestToolApproval` (turn.mjs:295-296): the
                // request's frame shows that mode, however the run's mark and this effect reached the actor.
                if self.run.is_some() && self.spinner().is_some_and(|spinner| spinner.get("mode").and_then(Value::as_str) != Some("tool-approval")) {
                    self.patch_spinner([("mode", json!("tool-approval"))]);
                }
                // `set({ toolApproval })` flushes immediately (`draft-store.mjs:69-71`).
                let mark = super::super::phone_frame::Mark { immediate: true, ..Default::default() };
                let flushed = self.frames.mark(mark, tokio::time::Instant::now());
                self.publish_frame(flushed);
            }
            Effect::Resolved(aid, resolution) => {
                self.hold_handover(aid, &resolution);
                self.settle_question(aid, &resolution);
                let waiter = self.book.close(aid);
                // The call fills a takeover's value as soon as it is told: the takeover's hold is let go before that, here and
                // on the desktop, which hears of the end ahead of the fill.
                self.publish_takeover();
                self.deps.server_requests.resolved(&aid.request_id(), resolved_frame(&self.id, aid, &resolution));
                if let Some(waiter) = waiter {
                    let _ = waiter.send(resolution);
                }
            }
            Effect::RecomputePrompts { publish } => self.recompute_prompts(publish),
            // The failed end is in the acked window, where the settlement reads it; the Goal settles after.
            Effect::TurnClosed { turn, settle } => {
                self.begin_quota_settlement(&turn);
                self.settle_goal(settle);
            }
            Effect::AfterPublish(tx) => self.after_publish.push(tx),
            Effect::Decided(_) => {}
            Effect::Draft(write, ack) => self.draft_push(write, ack),
            Effect::ChainUndo { .. } => {}
            Effect::RunCompacted(compacted) => {
                let super::super::outbox::RunCompacted { turn, last, input, before, own_pass, ack, .. } = *compacted;
                if let Some(run) = self.run.as_mut().filter(|run| run.turn == turn) {
                    // The turn's end is recorded on the row as the compaction left it, and acknowledges what the input still tells.
                    if let Some((iid, body)) = last
                        && let Some(held) = run.last_model.as_mut().filter(|held| held.iid.as_str() == iid.as_str())
                    {
                        held.body = Slot::Inline(body);
                    }
                    run.notice.carry(super::super::reminders::still_told(run.notice.take(), input.as_ref()));
                    run.before_compaction.get_or_insert(before);
                }
                if own_pass {
                    self.context_compacted();
                    let now = self.deps.clock.now_ms();
                    let output = self.run.as_mut().and_then(|run| run.live_output.reset(now));
                    self.publish_live(output);
                }
                let _ = ack.send(Ok(()));
            }
            Effect::Transcribe { row } => self.transcribe(row),
            Effect::SteerCommit(commit) => self.complete_steer_commit(*commit),
            Effect::SettleStart(_, start) => {
                let _ = start.done.send(crate::session::RunOutcome::Interrupted);
            }
        }
    }

    /// The session's record names the folder its transcript is written in, so a delete finds the file.
    pub(super) fn record_transcript_cwd(&mut self) {
        if let Some(cwds) = self.deps.transcripts.as_ref().and_then(|files| files.cwds_to_record(&self.projected.header)) {
            let key = super::super::transcript_writer::TRANSCRIPT_CWDS;
            let set = serde_json::Map::from_iter([(key.to_owned(), Value::from(cwds))]);
            self.accept_header(Some(HeaderChange { set, ..Default::default() }));
        }
    }

    /// The stored `row` goes to the transcript; for a message a session with no writer gets one seeded from what the context
    /// holds before the row. A reply finds the writer of its turn's prompt.
    fn transcribe(&mut self, row: Value) {
        let Some(transcripts) = self.deps.transcripts.clone() else { return };
        if transcripts.append(self.id.as_str(), &self.projected.header, &row) || row["role"] == "assistant" {
            return;
        }
        self.record_transcript_cwd();
        let header = self.projected.header.clone();
        let (store, lanes, thread) = (self.deps.store.clone(), self.deps.lanes, self.id.clone());
        drop(mixdog_rt::spawn("session-transcript-resume", TaskClass::Work, async move {
            let context = super::super::run::read_context(&store, &lanes, &thread).await.unwrap_or_default();
            let at = context.iter().position(|(iid, _)| Some(iid.as_str()) == item_id(&row)).unwrap_or(0);
            let (ids, prior): (Vec<_>, Vec<Value>) = context.into_iter().take(at).unzip();
            transcripts.resume(thread.as_str(), &header, &prior, &ids, vec![row]);
        }));
    }

    pub(super) fn rebuild_projected(&mut self) {
        let mut projected = self.acked.clone();
        for change in self.outbox.changes() {
            projected.apply(change, None);
        }
        projected.sections.workspace = super::super::thread_settings::with_project_move(projected.sections.workspace.take(), &projected.header);
        self.projected = projected;
    }

    /// A step began (a replay's settled signal, `replay_settled.rs`).
    pub(super) fn stepping(&self) {
        #[cfg(feature = "replay-settled")]
        if let Some(lane) = &self.ch.settled {
            lane.stepping();
        }
    }

    /// A step ended (a replay's settled signal): idle when it left nothing in flight, every record acknowledged by the store, every
    /// job reported (the actor holds the only strong sender left: a job waiting on the clock or a registration holds a weak one).
    pub(super) fn stepped(&self) {
        #[cfg(feature = "replay-settled")]
        if let Some(lane) = &self.ch.settled {
            let left = if !self.outbox.is_empty() {
                Some("a record not yet acknowledged by its store")
            } else if self.jobs_tx.strong_count() > 1 {
                Some("a job in flight")
            } else if !self.jobs_rx.is_empty() {
                Some("a job's answer not yet taken")
            } else {
                None
            };
            lane.stepped(left);
        }
    }

    pub(super) fn publish(&mut self, notes: Vec<Note>) {
        let now = tokio::time::Instant::now();
        let mut out = Vec::with_capacity(notes.len() + 1);
        // `settleTurn` flushes after the turn's close was set (`publishTurnClose`, turn.mjs:605-664: the idle runtime among
        // it), so the runtime note the close put right behind the completion goes in the completion's frame, not in one of its own.
        // That frame goes out there, before anything the chain changes next (`flushEmit`): what the same release holds after it (the
        // next turn's start, whose rows a positioned subscription gets as their unit behind the release) waits for a frame of its own.
        let mut settling = false;
        for note in notes {
            let Some(mut mark) = super::super::phone_frame::mark_of(&note) else {
                out.push(note);
                continue;
            };
            if settling && note.method != "thread/runtime/updated" {
                settling = false;
                let flushed = self.frames.flush();
                self.push_frame(flushed, &mut out);
            }
            let closes = settling;
            settling = std::mem::take(&mut mark.now);
            self.frames.mark(mark, now);
            out.push(note);
            if closes {
                let flushed = self.frames.flush();
                self.push_frame(flushed, &mut out);
            }
        }
        if settling {
            let flushed = self.frames.flush();
            self.push_frame(flushed, &mut out);
        }
        self.publish_notes(out);
    }

    pub(super) fn publish_frame(&mut self, flushed: Option<bool>) {
        let mut notes = Vec::new();
        self.push_frame(flushed, &mut notes);
        if !notes.is_empty() {
            self.publish_notes(notes);
        }
    }

    /// `thread/frame`: one of Node's publications of the session's state (`phone_frame.rs`). None once a delete closed the thread:
    /// Node's host dropped a deleted session's subscription and projection (`forgetDeletedSession`, `session-host-lifecycle.ts` at
    /// b6f10295a), so the turn the delete stopped published no further state to a phone.
    pub(super) fn push_frame(&mut self, flushed: Option<bool>, notes: &mut Vec<Note>) {
        let Some(structure_changed) = flushed else { return };
        if self.deleting {
            return;
        }
        let previews = self.tool_args_shown();
        let structure_changed = structure_changed || !previews.is_empty();
        notes.extend(previews);
        let params = mixdog_app_protocol::v2::thread::ThreadFrameParams { thread_id: self.id.clone(), structure_changed };
        notes.push(Note::new(FRAME_NOTE, &params));
    }

    /// The provisional cards whose streamed arguments changed since the last frame, each as its `item/started` with a bounded
    /// preview of them for input. Display only: the card the session keeps, stores and replays has none of them. A card whose
    /// own start is still in the outbox waits for it: told first, it would stand above the text released before it.
    pub(super) fn tool_args_shown(&mut self) -> Vec<Note> {
        let (live, told) = (&self.projected.live, &self.acked.live);
        let changed = self.tool_args.take_changed(|item| provisional_card(live, item).is_some(), |item| previewed_card(live, told, item).is_some());
        changed
            .into_iter()
            .filter_map(|(item, preview)| {
                let card = provisional_card(told, &item)?;
                let mut shown = card.item.clone();
                if let ThreadItem::ToolCall { input, .. } = &mut shown {
                    *input = preview;
                }
                let params = ItemNotificationParams { thread_id: self.id.clone(), turn_id: card.turn.clone(), item: shown, room_view: None, texts: Vec::new() };
                Some(Note::new("item/started", &params))
            })
            .collect()
    }

    /// What a started call shows of its streaming arguments, for its card while it is a provisional one the session shows.
    pub(super) fn on_tool_args(&mut self, turn: &TurnId, item: mixdog_core_api::ids::ItemId, preview: Value) {
        let item = self.projected.live.iter().find(|live| live.name.as_ref() == Some(&item)).map_or(item, |live| live.item.id().clone());
        if !self.active(turn) || provisional_card(&self.projected.live, &item).is_none() {
            return;
        }
        self.tool_args.set(item, preview);
        self.frames.mark(super::super::phone_frame::Mark::default(), tokio::time::Instant::now());
    }

    /// The view's items, each provisional card with the preview of its streaming arguments for input: a snapshot taken
    /// now shows what the last frame told.
    pub(super) fn items_with_previews(&self) -> Option<Arc<[Arc<ThreadItem>]>> {
        if self.tool_args.is_empty() {
            return None;
        }
        let items = SessionView::items_of(&self.acked);
        Some(
            items
                .iter()
                .map(|item| match self.tool_args.current(item.id()) {
                    Some(preview) if previewed_card(&self.projected.live, &self.acked.live, item.id()).is_some() => {
                        let mut shown = (**item).clone();
                        if let ThreadItem::ToolCall { input, .. } = &mut shown {
                            *input = preview.clone();
                        }
                        Arc::new(shown)
                    }
                    _ => item.clone(),
                })
                .collect(),
        )
    }

    pub(super) fn publish_notes(&mut self, mut notes: Vec<Note>) {
        // A deleted session leaves its viewers before its turn is stopped (`deleteSessionLocked`
        // drops the projection first): the stopped turn's rows reach no client.
        if self.deleting {
            notes.retain(|note| !(note.method.starts_with("item/") || note.method.starts_with("turn/")));
        }
        let start = self.seq + 1;
        let frames: Vec<FeedFrame> = notes
            .iter()
            .enumerate()
            .map(|(i, note)| {
                let seq = start + i as u64;
                super::super::frames::feed_frame(note, &self.feed_id, &self.epoch, seq)
            })
            .collect();
        self.seq += frames.len() as u64;
        let now = self.deps.clock.now_ms();
        let streaming_only = !notes.is_empty() && notes.iter().all(|note| note.figures || STREAMING_NOTES.contains(&note.method));
        // The view shows the header's list row, and no frame tells of a header that moved: it is shown at once.
        let header_shown = self.shown_row.as_ref().is_some_and(|(of, ..)| std::ptr::eq(of.as_ptr(), Arc::as_ptr(&self.acked.header)));
        if streaming_only
            && header_shown
            && self.feed.defers()
            && self.deferred_frames + frames.len() <= VIEW_DEFER_FRAMES
            && (!self.feed.followed() || now.saturating_sub(self.view_built_ms) < VIEW_DEFER_MS)
        {
            self.deferred_frames += frames.len();
            // Before the text is out: a client that read it finds it in the view it asks for next.
            if notes.iter().any(|note| note.method != FRAME_NOTE) {
                self.cell.view_behind.store(true, SeqCst);
            }
            // The actor is the feed's only producer and assigns contiguous seqs.
            let _ = self.feed.publish_deferred(&frames);
        } else {
            let view = self.swap_view();
            // The actor is the feed's only producer and assigns contiguous seqs.
            let _ = self.feed.publish(&frames, Some(view));
            // The history change is out: no frame of the new lineage is delivered by a grant of the old one.
            if let Some(cut) = self.rebase_cut.take() {
                self.rebase_grants(cut);
            }
        }
        let resolved = std::mem::take(&mut self.room_approvals_resolved);
        let moved = std::mem::take(&mut self.room_questions_moved);
        if let Some(member) = mixdog_core_base::rooms::ids::room_member_of_session(self.id.as_str()) {
            for approval in &resolved {
                self.deps.room_members.approval_resolved(&member.room_id, approval);
            }
            if moved {
                self.deps.room_members.questions_moved(&member.room_id);
            }
        }
    }
}

/// The lines of the turn of input row `input` that a kill left unwritten. The stored history says what the turn holds:
/// a compaction of the turn takes its messages out of the context.
pub(super) async fn resume_crashed_turn(
    transcripts: &super::super::transcript_writer::TranscriptFiles,
    store: &std::sync::Arc<dyn super::super::seams::ThreadStore>,
    lane: mixdog_rt::InteractiveIo,
    thread: &ThreadId,
    header: &mixdog_store::schema::record::Header,
    input: &str,
    context: &[(mixdog_core_api::ids::ItemId, Value)],
) {
    let (history, of) = (store.clone(), thread.clone());
    let read = mixdog_core_base::support::on_lane_wait(lane, &mixdog_rt::CancellationToken::new(), move |lane| history.history_rows(lane, &of)).await;
    let Ok(Ok((_, rows))) = read else {
        tracing::warn!("session {}: the crashed turn's history could not be read, its transcript lines are not written", thread.as_str());
        return;
    };
    let Some(at) = rows.iter().position(|row| row.iid.as_str() == input) else { return };
    let body = |row: &ItemRecord| match &row.body {
        Slot::Inline(body) => Some(body.clone()),
        // Only the context's read loads a body stored apart.
        Slot::Blob(_) => context.iter().find(|(iid, _)| iid.as_str() == row.iid.as_str()).map(|(_, body)| body.clone()),
    };
    let (ids, prior): (Vec<_>, Vec<Value>) =
        rows[..at].iter().filter_map(|row| Some((mixdog_core_api::ids::ItemId::from(row.iid.as_str().to_owned()), body(row)?))).unzip();
    let owed = rows[at..]
        .iter()
        .enumerate()
        .filter_map(|(index, row)| {
            let body = body(row)?;
            let owed = match row.role.as_ref().map(|role| role.as_str()) {
                Some("user") => index == 0 || mixdog_protocol::message_class::meta_source(&body) == Some("steering"),
                Some("assistant") => row.model,
                _ => false,
            };
            owed.then(|| with_item_id(body, row.iid.as_str()))
        })
        .collect();
    transcripts.resume(thread.as_str(), header, &prior, &ids, owed);
}
