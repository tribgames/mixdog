//! What the agent says and thinks, as the turn shows and commits it, and the step the spinner shows.

use super::*;

impl Reply<'_> {
    pub(super) fn agent(&self) -> &str {
        &self.session.preset.id
    }

    /// What the cards of the agent's own tools' calls are named after.
    pub(super) fn cards(&self) -> &str {
        &self.session.preset.tool_prefix
    }

    pub(super) fn meta(&self) -> ItemMeta {
        ItemMeta { turn_id: Some(self.context.turn.clone()), ..ItemMeta::default() }
    }

    /// Tells the spinner the step the turn is at, once per change: it reads as a turn of the loop does. A surface that
    /// is gone has no spinner to tell.
    pub(super) async fn mark(&mut self, mark: CallMark) {
        self.model_time.mark(mark, (self.context.now_ms)());
        self.show_mark(mark).await;
    }

    /// Tells the spinner the step the turn is at, once per change, with no change to the agent's time.
    pub(super) async fn show_mark(&mut self, mark: CallMark) {
        if self.marked != Some(mark) {
            self.marked = Some(mark);
            let _ = self.surface.call_mark(mark).await;
        }
    }

    /// The step after a call ended: another call still runs, or the calls are over and the agent goes on.
    pub(super) async fn mark_after_call(&mut self) {
        let running = self.calls_open();
        self.mark(if running { CallMark::ToolCall } else { CallMark::ToolPhaseCompleted }).await;
    }

    /// A call the agent waits on has not been answered yet: one of a Mixdog tool still runs, or one of its own is open. The
    /// writes of its plans are none: it waits on no answer to a plan.
    pub(super) fn calls_open(&self) -> bool {
        self.running > self.planning || self.calls.values().any(|call| !call.closed)
    }

    /// Calls of Mixdog tools run: the spinner shows them running, or waiting on the user for as long as the session's
    /// `progress` counts an approval wait. Where the only one is a plan's write, the agent waits on none of them: they
    /// are shown, and its time goes on.
    pub(super) async fn calls_progress(&mut self, progress: Option<&watch::Receiver<RunProgress>>) {
        let now = (self.context.now_ms)();
        let waiting = progress.is_some_and(|progress| progress.borrow().snapshot(now).is_some_and(|snapshot| snapshot.awaiting_user));
        let mark = if waiting { CallMark::ToolApproval } else { CallMark::ToolCall };
        if self.calls_open() {
            self.mark(mark).await;
        } else {
            self.show_mark(mark).await;
        }
    }

    /// Waits for `work` of the session's own pipeline on a call. The spinner shows the call running, and waiting on
    /// the user for as long as the pipeline holds an approval open (the session's progress counts that wait).
    pub(super) async fn piped<T>(&mut self, work: impl std::future::Future<Output = T>) -> T {
        self.mark(CallMark::ToolCall).await;
        let mut progress = self.context.progress.as_ref().map(watch::Sender::subscribe);
        tokio::pin!(work);
        loop {
            tokio::select! {
                biased;
                outcome = &mut work => break outcome,
                Some(Ok(())) = async { Some(progress.as_mut()?.changed().await) } => {
                    let now = (self.context.now_ms)();
                    let waiting = progress.as_ref().is_some_and(|progress| progress.borrow().snapshot(now).is_some_and(|snapshot| snapshot.awaiting_user));
                    self.mark(if waiting { CallMark::ToolApproval } else { CallMark::ToolCall }).await;
                }
            }
        }
    }

    /// Tells the turn's owner of a tool result the turn gained.
    pub(super) fn result_told(&self, diff: Option<String>) {
        if let Some(hook) = &self.context.on_tool_result {
            hook(diff);
        }
    }

    pub(super) async fn end_reasoning(&mut self) -> Result<(), RunError> {
        match self.reasoning.take() {
            Some((item, text)) => self.surface.reasoning_completed(item, text).await,
            None => Ok(()),
        }
    }

    pub(super) fn mark_output(&self) {
        if let Some(flag) = &self.context.output_produced {
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// Commits an assistant row of `text` and the `calls` it makes. The row holds what the progress record held of the
    /// reply, and text it holds is the turn's last word so far.
    pub(super) async fn commit_assistant(
        &mut self,
        surface: &dyn TurnSurface,
        item: ItemId,
        text: &str,
        calls: Vec<(String, String, Value)>,
    ) -> Result<(), RunError> {
        self.mark_output();
        self.draft.message_committed();
        let has_calls = !calls.is_empty();
        let has_standalone_text = !text.trim().is_empty() && !has_calls;
        if !text.trim().is_empty() {
            self.last_text = text.to_owned();
            if has_calls && let Some(transcript) = &self.context.transcript {
                transcript.assistant_text(text);
            }
        }
        surface.commit(rows::assistant(item, text, calls)).await?;
        if has_standalone_text {
            self.standalone_text_pending = true;
        }
        Ok(())
    }

    /// Commits the text shown so far as an assistant row of its own.
    pub(super) async fn end_text(&mut self, surface: &dyn TurnSurface) -> Result<(), RunError> {
        self.blank.clear();
        let attached_to_call = std::mem::take(&mut self.text_attached_to_call);
        let Some((item, text)) = self.text.take() else { return Ok(()) };
        self.commit_assistant(surface, item, &text, Vec::new()).await?;
        if attached_to_call {
            self.standalone_text_pending = false;
        }
        Ok(())
    }

    /// Marks any buffered or pending text as a preamble to a model tool call that did not open a card yet.
    pub(super) fn note_call_started_without_card(&mut self) {
        self.standalone_text_pending = false;
        if self.text.is_some() {
            self.text_attached_to_call = true;
        }
    }

    /// Closes trailing text at turn end: plain commit on error/cancel/compact/refusal/cut-short, final commit when the
    /// turn ends here, or deferred into `context.defer_final` when an outer loop still decides whether to continue.
    pub(super) async fn end_text_close(&mut self, surface: &dyn TurnSurface, mode: TextClose) -> Result<(), RunError> {
        self.blank.clear();
        let pending_standalone = std::mem::take(&mut self.standalone_text_pending);
        let attached_to_call = std::mem::take(&mut self.text_attached_to_call);
        let is_refusal = matches!(mode, TextClose::Refusal);
        let Some((item, text)) = self.text.take() else {
            if pending_standalone && !is_refusal {
                self.context.compaction_guard.record_progress();
            }
            return Ok(());
        };
        self.mark_output();
        self.draft.message_committed();
        let counts_as_answer = ((!text.trim().is_empty() && !attached_to_call) || pending_standalone) && !is_refusal;
        if !text.trim().is_empty() {
            self.last_text = text.to_owned();
        }
        let commit = rows::assistant(item, &text, Vec::new());
        if matches!(mode, TextClose::FinalOrDefer)
            && let Some(slot) = &self.context.defer_final
        {
            *slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(commit);
            if counts_as_answer {
                self.context.compaction_guard.record_progress();
            }
            return Ok(());
        }
        let res = match mode {
            TextClose::Plain | TextClose::Refusal => surface.commit(commit.clone()).await,
            TextClose::FinalOrDefer => surface.commit_final(commit.clone()).await,
        };
        if matches!(res, Err(RunError::Cancelled)) {
            if surface.closing().commit(commit).await.is_ok() && counts_as_answer {
                self.context.compaction_guard.record_progress();
            }
            return Err(RunError::Cancelled);
        }
        if res.is_ok() && counts_as_answer {
            self.context.compaction_guard.record_progress();
        }
        res
    }

    /// Writes the turn's progress record of what it streamed since the last one, when that is due or `now`.
    pub(super) async fn write_draft(&mut self, now: bool) -> Result<(), RunError> {
        if !now && self.draft.due().is_none_or(|due| due > tokio::time::Instant::now()) {
            return Ok(());
        }
        match self.draft.take() {
            Some(body) => self.surface.draft(body).await,
            None => Ok(()),
        }
    }

    /// Shows the text held back as a possible notice where `update` shows the agent went on past it; `false` while it
    /// stays held.
    pub(super) async fn went_on(&mut self, update: &Value) -> Result<bool, RunError> {
        let held = self.held.is_some();
        let (calls, reports) = (&self.calls, &self.reports);
        match notice::other(&mut self.held, update, |id| calls.contains_key(id) || reports.contains(id)) {
            Some(released) => self.text(&released).await.map(|()| true),
            None => Ok(!held),
        }
    }

    /// Shows the chunk held back as a possible notice: the agent went on after it, so it is the reply's.
    pub(super) async fn show_held(&mut self) -> Result<(), RunError> {
        match notice::release(&mut self.held) {
            Some(held) => self.text(&held).await,
            None => Ok(()),
        }
    }

    pub(super) fn mark_stream_activity(&self, kind: StreamKind, has_content: bool) {
        let resume = has_content && !self.calls_open();
        self.context.mark(|progress, now| {
            if resume {
                progress.resumed_stream_delta(kind, now);
            } else {
                progress.stream_delta(kind, now);
            }
        });
    }

    /// An item is opened by the first chunk that shows something, so none is left open with nothing to commit.
    pub(super) async fn text(&mut self, chunk: &str) -> Result<(), RunError> {
        self.said.push_str(chunk);
        if self.text.is_none() && chunk.trim().is_empty() {
            self.blank.push_str(chunk);
            return Ok(());
        }
        if !self.calls_open() {
            self.seal_appended();
            self.responded = true;
            self.batch_inline_chars = 0;
        }
        self.mark_output();
        self.mark_stream_activity(StreamKind::Text, !chunk.trim().is_empty());
        self.mark(CallMark::Streaming).await;
        self.note_chunk();
        let shown = match &mut self.text {
            Some((_, text)) => {
                text.push_str(chunk);
                chunk.to_owned()
            }
            None => {
                self.end_reasoning().await?;
                let item = new_item_id();
                self.surface
                    .item_started(ThreadItem::AgentMessage {
                        id: item.clone(),
                        text: MaybeBlob::Inline(String::new()),
                        imported_tool_runs: Vec::new(),
                        meta: self.meta(),
                    })
                    .await?;
                let text = std::mem::take(&mut self.blank) + chunk;
                self.text = Some((item, text.clone()));
                text
            }
        };
        self.draft.text.push_str(&shown);
        let (item, _) = self.text.as_ref().expect("the text item is open");
        self.surface.delta(item.clone(), shown).await?;
        self.write_draft(false).await
    }

    /// A chunk of the agent's output or thought arrived; the turn's first is logged, so the log times the wait for it.
    pub(super) fn note_chunk(&mut self) {
        if self.model_time.chunk() {
            mixdog_rt::turn_trace!("[acp] agent session {} gave the first output of its turn", self.session.session_id);
        }
    }

    pub(super) async fn thought(&mut self, chunk: &str) -> Result<(), RunError> {
        let has_content = !chunk.trim().is_empty();
        if !self.calls_open() && has_content {
            self.seal_appended();
            self.responded = true;
            self.batch_inline_chars = 0;
        }
        self.mark_stream_activity(StreamKind::Reasoning, has_content);
        self.mark(CallMark::Streaming).await;
        self.note_chunk();
        let surface = self.surface.clone();
        self.end_text(surface.as_ref()).await?;
        if self.reasoning.is_none() {
            let item = new_item_id();
            self.surface.item_started(ThreadItem::Reasoning { id: item.clone(), summary: Vec::new(), content: Vec::new(), meta: self.meta() }).await?;
            self.reasoning = Some((item, String::new()));
        }
        let (item, text) = self.reasoning.as_mut().expect("the reasoning item was just opened");
        text.push_str(chunk);
        let item = item.clone();
        self.draft.reasoning.push_str(chunk);
        self.surface.reasoning_delta(item, chunk.to_owned()).await?;
        self.write_draft(false).await
    }

    /// A chunk of the agent's message whose `content` is no text: a picture is kept and shown as a picture's card (or a
    /// textual placeholder when storage is unavailable, never raw base64), and other content shows as the text it reads
    /// as ([`rows::block_text`]).
    pub(super) async fn content_chunk(&mut self, content: Option<&Value>) -> Result<(), RunError> {
        let Some(content) = content.filter(|content| content.get("type").and_then(Value::as_str) != Some("text")) else { return Ok(()) };
        if let Some(picture) = rows::picture(content) {
            let card = format!("picture-{}", self.context.call_ids.next_picture());
            if self.show_picture(picture, "", None, &card).await? {
                return Ok(());
            }
            return match rows::image_fallback_text(content) {
                Some(text) => self.text(&text).await,
                None => Ok(()),
            };
        }
        match rows::block_text(content) {
            Some(text) => self.text(&text).await,
            None => Ok(()),
        }
    }
}
