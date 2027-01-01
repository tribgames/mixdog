//! Stop requests: a busy or idle thread's stop, a turn's stop and takeover, and the prompt it hands back.

use super::*;

impl SessionHandle {
    pub(super) async fn stop_gated(&self, restore_prompt: Option<bool>, ctx: &CallContext) -> Option<Result<Value, CoreError>> {
        if !self.cell.gated.load(std::sync::atomic::Ordering::SeqCst) || restore_prompt == Some(false) {
            return None;
        }
        let queued = self
            .cell
            .queue
            .load()
            .iter()
            .rev()
            .find(|queued| super::super::control::is_editable_entry(&queued.entry) && super::super::pending::is_persons_entry(&queued.entry))
            .cloned()?;
        let raw = super::super::actor::restored_reply(&[super::super::actor::Taken::of(&queued)], None);
        let store = self.deps.attachments.clone();
        // Refused on a full lane: the Stop goes on by the ungated path, never behind a read.
        let hydrated =
            on_lane(self.deps.lanes.io, &mixdog_rt::CancellationToken::new(), move |lane| super::super::restore_hydrate::hydrate(&store, lane, raw)).await;
        let Ok(Ok(restored)) = hydrated else {
            return None;
        };
        let canceller = self.canceller_of(ctx);
        let (tx, rx) = oneshot::channel();
        self.cell.deliver(Ctl::StopQueued { qid: queued.qid.clone(), canceller, reply: tx });
        let (restore_id, wait) = match rx.await {
            Ok(Some(stopped)) => stopped,
            Ok(None) => return None,
            Err(_) => return Some(Err(self.closing())),
        };
        if let Err(error) = self.stop_saved(vec![wait]).await {
            return Some(Err(error));
        }
        let mut reply = stop_reply(None, false);
        reply["restoreText"] = restored["text"].clone();
        if let Some(id) = restore_id {
            reply["restoreId"] = json!(id);
        }
        reply["pastedImages"] = restored["pastedImages"].clone();
        reply["pastedTexts"] = restored["pastedTexts"].clone();
        // The submissions the window named (`submittedIds`), not the queue's own entry ids.
        reply["restoredSubmissionIds"] =
            json!(queued.entry.pointer("/options/clientSubmissionId").and_then(Value::as_str).filter(|id| !id.is_empty()).into_iter().collect::<Vec<_>>());
        for key in ["content", "notice"] {
            if let Some(value) = restored.get(key) {
                reply[key] = value.clone();
            }
        }
        Some(Ok(reply))
    }

    pub(super) async fn stop_busy(&self, submission: Option<String>, ctx: CallContext) -> Result<Value, CoreError> {
        let (tx, rx) = oneshot::channel();
        self.cell.deliver(Ctl::StopBusy(tx));
        let busy = rx.await.map_err(|_| self.closing())?;
        self.busy_reply(busy, submission, ctx).await
    }

    /// [`super::super::SessionDirectory::stop_work`] on this session.
    pub(crate) async fn stop_work(&self, submissions: Vec<String>) -> Result<(), CoreError> {
        let (tx, rx) = oneshot::channel();
        self.cell.deliver(Ctl::StopWork { submissions, reply: tx });
        let waits = rx.await.map_err(|_| self.closing())?;
        self.stop_saved(waits).await
    }

    /// A Stop's answer: success only once every record it appended is durable; a save that failed answers its storage error
    /// (the cancellation fired here and stands).
    pub(super) async fn stop_saved(&self, waits: Vec<super::super::stop::StopWait>) -> Result<(), CoreError> {
        for wait in waits {
            wait.await.map_err(|_| self.closing())??;
        }
        Ok(())
    }

    pub(super) async fn busy_reply(&self, busy: super::super::control::BusyStop, submission: Option<String>, ctx: CallContext) -> Result<Value, CoreError> {
        match busy {
            super::super::control::BusyStop::Stopped(waits) => {
                self.stop_saved(waits).await?;
                Ok(stop_reply(None, true))
            }
            super::super::control::BusyStop::Idle => self.stop_idle(submission, ctx).await,
            super::super::control::BusyStop::Unstoppable(stage) => {
                let mut reply = stop_reply(None, false);
                reply["reason"] = json!("could-not-stop");
                reply["notice"] = json!(format!("Could not stop: the session is busy ({stage}) and that work cannot be cancelled."));
                Ok(reply)
            }
        }
    }

    /// `abort` while nothing runs (`reclaimIdleSubmission`, `abort.mjs:84`): the queued submission the client names is handed
    /// back to its composer (`restoreQueued('', submissionId)`); naming none, or one that is not queued, stops nothing.
    pub(super) async fn stop_idle(&self, submission: Option<String>, ctx: CallContext) -> Result<Value, CoreError> {
        let nothing = || Ok(stop_reply(None, false));
        let Some(submission) = submission.filter(|id| !id.is_empty()) else {
            return nothing();
        };
        let queued = self
            .cell
            .queue
            .load()
            .iter()
            .find(|queued| queued.entry.pointer("/options/clientSubmissionId").and_then(Value::as_str) == Some(submission.as_str()))
            .map(|queued| queued.qid.clone());
        let Some(qid) = queued else {
            return nothing();
        };
        let Reply::Value(restored) = self
            .request(CoreRequest {
                method: Method("thread/queue/delete"),
                params: json!({ "threadId": self.id, "opId": format!("stop:{}", super::super::new_id()), "queuedId": qid, "restore": true }),
                op: None,
                ctx,
            })
            .await?
        else {
            return nothing();
        };
        if restored["count"].as_u64().unwrap_or(0) == 0 {
            return nothing();
        }
        let mut reply = stop_reply(None, false);
        reply["restoreText"] = restored["text"].clone();
        reply["pastedImages"] = restored["pastedImages"].clone();
        reply["pastedTexts"] = restored["pastedTexts"].clone();
        reply["restoredSubmissionIds"] = json!([submission]);
        for key in ["content", "notice"] {
            if let Some(value) = restored.get(key) {
                reply[key] = value.clone();
            }
        }
        Ok(reply)
    }
}

impl SessionHandle {
    /// [`ThreadHandle::stop`] without the agent's own jobs following it.
    pub(super) async fn stop_turn(&self, request: Stop) -> Result<Value, CoreError> {
        let Stop { turn: named, restore_prompt, submission_id, ctx } = request;
        // A room log runs no turn: its Stop is the room's (`session-host.ts` `abortSession` → `agentRooms.stop`).
        if let Some(room) = mixdog_core_base::rooms::ids::room_id_of_session(self.id.as_str())
            && let Some(stopped) = self.deps.room_members.stop_room(&room)
        {
            // Success only once every member stop the room owes is durable.
            stopped.saved.await?;
            return Ok(stop_reply(None, stopped.stopped));
        }
        let named_turn = named.is_some();
        let run = match (named, self.cell.run.load_full()) {
            (Some(turn), Some(run)) if run.turn == turn => run,
            (Some(turn), _) => return Err(CoreError::TurnNotActive { thread_id: self.id.clone(), turn_id: Some(turn) }),
            (None, Some(run)) => run,
            (None, None) => {
                if let Some(reply) = self.stop_gated(restore_prompt, &ctx).await {
                    return reply;
                }
                return self.stop_busy(submission_id, ctx).await;
            }
        };
        let canceller = self.canceller_of(&ctx);
        let facts = run.prompt.snapshot();
        let steering = self.cell.queue.load().iter().any(|queued| super::super::control::is_steering_entry(&queued.entry));
        let (restored, unreadable) = if stop::wants_restore(&facts, restore_prompt, &canceller, steering) && facts.has_attachments() {
            self.read_handback(&facts).await
        } else {
            (None, None)
        };
        #[cfg(any(test, feature = "test-support"))]
        run.prompt.paused().await;
        let (tx, rx) = oneshot::channel();
        let stop = Ctl::StopRun { turn: run.turn.clone(), named: named_turn, restore_prompt, canceller, unreadable: unreadable.is_some(), reply: tx };
        self.cell.deliver(stop);
        let (decision, waits, restore_id) = match rx.await.map_err(|_| self.closing())? {
            super::super::control::RunStop::Decided(decision, waits, restore_id) => (decision, waits, restore_id),
            super::super::control::RunStop::NotActive => return Err(CoreError::TurnNotActive { thread_id: self.id.clone(), turn_id: Some(run.turn.clone()) }),
            super::super::control::RunStop::Busy(busy) => return self.busy_reply(busy, submission_id, ctx).await,
        };
        self.stop_saved(waits).await?;
        Ok(run_stop_reply(&run.turn, &decision, restore_id, restored.as_ref(), unreadable, &facts))
    }

    /// `turn/takeover`: handed whole to the thread's own task, which alone reads the turn that runs and the queue, decides,
    /// and answers the receipt (`SessionActor::take_over`). Nothing is stopped here: a room log, which runs no turn, is
    /// refused there like any thread that runs none, with no member work touched.
    pub(super) async fn takeover(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        let params: mixdog_app_protocol::v2::thread::TurnTakeoverParams = serde_json::from_value(req.params.clone())
            .map_err(|_| CoreError::InvalidParams { path: "params".into(), expected: "TurnTakeoverParams".into() })?;
        // A repeat of an operation this thread's task no longer remembers (the core restarted, or the thread was loaded again)
        // is answered the receipt stored for it, and never decided again. The task that started the named turn has been
        // there since, and remembers every operation it took: only a turn it does not run can be from before it. The
        // question is the op index's alone: what it holds no row of was never answered, and no log is read to learn so.
        let remembered = self.cell.run.load().as_ref().is_some_and(|run| run.turn == params.turn_id);
        if !remembered && let Some(op) = req.op.clone() {
            let (store, thread, key) = (self.deps.store.clone(), self.id.clone(), op.as_str().to_owned());
            let stored = on_lane_wait(self.deps.lanes.io, &req.ctx.cancel, move |lane| store.thread_op(lane, &thread, &key)).await??;
            if let Some(stored) = stored {
                return stored_receipt(stored, &req, op);
            }
        }
        self.to_actor(req).await
    }

    pub(in crate::session) fn canceller_of(&self, ctx: &CallContext) -> String {
        match &ctx.caller {
            Caller::Connection(connection) => self.deps.devices.describe(*connection).device,
            Caller::Internal(_) => String::new(),
        }
    }

    pub(super) async fn read_handback(&self, facts: &stop::Facts) -> (Option<Value>, Option<String>) {
        // Only a restorable prompt is read back: a person's.
        let raw = super::super::actor::restored_reply(&[super::super::actor::Taken::of_prompt(String::new(), &facts.entry)], None);
        let store = self.deps.attachments.clone();
        // Refused on a full lane: the turn is stopped at once and the reply says its attachments were not read back.
        let read = on_lane(self.deps.lanes.io, &mixdog_rt::CancellationToken::new(), move |lane| {
            let mut raw = raw;
            if let Some(texts) = raw.get_mut("pastedTexts") {
                super::super::restore_hydrate::materialize_texts(&store, lane, texts)?;
            }
            super::super::restore_hydrate::hydrate(&store, lane, raw)
        })
        .await;
        match read {
            Ok(Ok(hydrated)) => (Some(hydrated), None),
            Ok(Err(error)) | Err(error) => (None, Some(error.to_string())),
        }
    }
}
