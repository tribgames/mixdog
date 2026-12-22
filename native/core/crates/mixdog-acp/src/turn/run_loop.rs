//! One turn's loop: the prompt written, the agent's messages taken, send-now and steering kept track of.

use super::*;

pub(super) struct PendingPromptAck {
    pub(super) armed: mixdog_core_session::session::run::ArmedSteerPermit,
    pub(super) on_flushed: PromptFlushedHook,
}

pub(super) async fn acknowledge_prompt(pending: &mut Option<PendingPromptAck>) {
    let Some(PendingPromptAck { armed, on_flushed }) = pending.take() else {
        return;
    };
    match armed.finish(mixdog_core_session::session::run::DeliveryOutcome::Flushed).await {
        Ok(Ok(inputs)) => on_flushed(inputs).await,
        Ok(Err(error)) => tracing::warn!("[acp] post-prompt continuation commit did not apply: {error:?}"),
        Err(_) => tracing::warn!("[acp] post-prompt continuation commit channel closed"),
    }
}

pub(super) async fn hold_unknown_prompt(pending: &mut Option<PendingPromptAck>) {
    let Some(PendingPromptAck { armed, .. }) = pending.take() else {
        return;
    };
    let _ = armed.finish(mixdog_core_session::session::run::DeliveryOutcome::PossiblySent).await;
}

pub(super) enum SteeringStep {
    Injected,
    Fallback,
    Idle,
}

pub(super) fn spawn_acp_steering(
    session: Arc<AgentSession>,
    steer_port: mixdog_core_session::session::RunPort,
    context: &TurnContext,
    turn_end: CancellationToken,
) -> tokio::task::JoinHandle<SteeringStep> {
    let cancel = context.cancel.clone();
    let now_ms = context.now_ms.clone();
    let tail_reminder = context.tail_reminder.clone();
    let attachments = context.attachments.clone();
    let transcript = context.transcript.clone();
    tokio::spawn(async move {
        use mixdog_core_session::session::run::{DeliveryOutcome, DrainRequest, DrainStage, Priority};
        if !session.steering_supported() || cancel.is_cancelled() || session.gone().is_cancelled() || turn_end.is_cancelled() {
            return SteeringStep::Idle;
        }
        let drain = DrainRequest { stage: DrainStage::PreSend, max_priority: Priority::Next };
        let preview = tokio::select! {
            biased;
            () = turn_end.cancelled() => return SteeringStep::Idle,
            res = steer_port.peek_steers(drain) => match res {
                Ok(preview) => preview,
                Err(_) => return SteeringStep::Idle,
            },
        };
        let Some(first) = preview.first() else {
            return SteeringStep::Idle;
        };
        let fallback_attachments = crate::runs::NoAttachments;
        let attachments_ref: &dyn crate::runs::Attachments = attachments.as_deref().unwrap_or(&fallback_attachments);
        if crate::runs::steer_prompt_blocks(first, (session.images, session.embedded), attachments_ref, None).await.is_none() {
            return SteeringStep::Idle;
        }
        let Some(qid) = first.queued_ids.first().cloned() else {
            return SteeringStep::Idle;
        };
        let Ok(Some(permit)) = steer_port.reserve_steer_by_id(qid.clone(), drain, (now_ms)(), None, turn_end.clone()).await else {
            return SteeringStep::Idle;
        };
        let Some(entry) = permit.inputs().first().cloned() else {
            if let Ok(armed) = permit.try_arm(vec![cancel.clone(), session.gone().clone(), turn_end.clone()]) {
                let _ = armed.finish(DeliveryOutcome::NotSent).await;
            }
            return SteeringStep::Idle;
        };
        let Some(blocks) = crate::runs::steer_prompt_blocks(&entry, (session.images, session.embedded), attachments_ref, tail_reminder.as_deref()).await else {
            if let Ok(armed) = permit.try_arm(vec![cancel.clone(), session.gone().clone(), turn_end.clone()]) {
                let _ = armed.finish(DeliveryOutcome::NotSent).await;
            }
            return SteeringStep::Idle;
        };
        let stable_id = entry.queued_ids.first().map(|id| id.as_str().to_owned()).unwrap_or_else(|| qid.as_str().to_owned());
        let Ok(armed) = permit.try_arm(vec![cancel.clone(), session.gone().clone(), turn_end.clone()]) else {
            return SteeringStep::Idle;
        };
        if armed.journal_intent().await.is_err() {
            let _ = armed.finish(DeliveryOutcome::NotSent).await;
            return SteeringStep::Fallback;
        }
        let carried: Vec<Value> = blocks.iter().filter(|block| block.get("type").and_then(Value::as_str) != Some("text")).cloned().collect();
        match session.send_steering(&stable_id, blocks, armed).await {
            Ok((crate::session::SteeringOutcome::Injected | crate::session::SteeringOutcome::StartedNewTurn, armed)) => {
                session.steered_attachments(carried);
                if let Ok(Ok(claimed)) = armed.finish(DeliveryOutcome::Flushed).await
                    && let Some(transcript) = &transcript
                {
                    for steer in &claimed {
                        if steer.mode == mixdog_agent::env::SteerMode::Prompt
                            && steer.transcript_meta.as_ref().and_then(|m| m.get(mixdog_agent::message_row::TYPED)) == Some(&Value::Bool(true))
                        {
                            transcript.user(&steer.content);
                        }
                    }
                }
                SteeringStep::Injected
            }
            Ok((crate::session::SteeringOutcome::PromptRequired | crate::session::SteeringOutcome::Refused { .. }, armed)) => {
                let _ = armed.finish(DeliveryOutcome::NotSent).await;
                SteeringStep::Fallback
            }
            Err(crate::session::SteeringFault::NotSent | crate::session::SteeringFault::Unknown) => SteeringStep::Fallback,
        }
    })
}

/// Runs one turn on `session` and reports it to `surface`.
pub async fn run(session: &Arc<AgentSession>, surface: Arc<dyn TurnSurface>, ask: Ask, context: TurnContext) -> TurnEnd {
    // Keep the turn loop's state machine off the caller's stack so concurrent turns on one runtime thread
    // (shared-server sessions, tests) never accumulate per-turn frames on the stack.
    Box::pin(run_inner(session, surface, ask, context)).await
}

pub(super) async fn run_inner(session: &Arc<AgentSession>, surface: Arc<dyn TurnSurface>, ask: Ask, mut context: TurnContext) -> TurnEnd {
    let record = context.record.take();
    let started_at_ms = (context.now_ms)();
    let (waiting, stream, owed) = session.attach_reported(matches!(ask, Ask::Prompt(_)));
    let queued: VecDeque<Incoming> = waiting.into();
    let (launched, mut launched_rows) = tokio::sync::mpsc::unbounded_channel();
    let stop = CancellationToken::new();
    let progress_rx = context.progress.as_ref().map(watch::Sender::subscribe);
    context.mark(|progress, now| progress.ask_start(now));
    let replying = matches!(ask, Ask::Reply);
    let prompt_handoff = context.prompt_permit.take();
    let mut reply = Reply {
        replying,
        cwd: session.cwd.as_path().to_string_lossy().into_owned(),
        epoch: surface.call_epoch(),
        model_time: ModelTime::starting(started_at_ms),
        stop: stop.clone(),
        tools_digest: session.served_tools_digest(),
        ..Reply::new(session, surface.clone(), &context, launched)
    };
    // A "send now" not yet honoured outlives the round: a compaction segment ends with it still valid, and every signal is
    // checked against the queue before it cancels anything.
    let _turn_end_guard = reply.turn_end.clone().drop_guard();
    let mut pending_prompt_ack = None;
    let prompt = match ask {
        Ask::Prompt(blocks) => match send_prompt(&reply, blocks, prompt_handoff, record, &mut pending_prompt_ack).await {
            Ok(prompt) => prompt,
            Err(end) => {
                session.detach(stream, Vec::new()).await;
                context.mark(|progress, now| progress.settle("done", now, false));
                return end;
            }
        },
        Ask::Reply => None,
    };
    if tell_owed(&mut reply, owed).await.is_err() {
        hold_unknown_prompt(&mut pending_prompt_ack).await;
        reply.acknowledge();
        session.cancel(prompt);
        let closing = surface.closing();
        reply.launches_ended(closing.as_ref(), &stop, &mut launched_rows).await;
        let _ = reply.close(closing.as_ref(), ("Cancelled", true), TextClose::Plain).await;
        session.detach(stream, Vec::new()).await;
        context.mark(|progress, now| progress.settle("done", now, false));
        return TurnEnd::Interrupted;
    }
    let mut turn = TurnLoop {
        prompt,
        replying,
        backlog: !replying && !queued.is_empty(),
        queued,
        stream,
        launched_rows,
        progress_rx,
        stop,
        taken_over: reply.taken_over.clone(),
        pending_prompt_ack,
        send_now_cancelling: None,
        steering_fallback: false,
        steering_check_needed: session.steering_supported() && !replying && prompt.is_some(),
        in_flight_steering: None,
    };
    let ended = loop {
        turn.poll_steering(&reply).await;
        if let Err(err) = turn.drain_launched(&mut reply).await {
            break Ended::Surface(err);
        }
        if reply.is_quiet()
            && turn.send_now_cancelling.is_none()
            && let Some(MidTurnCompact::Trigger { due, effective_window }) = reply.mid_turn_compact
        {
            reply.cancel_for_rollover(due, effective_window);
        }
        if turn.backlog && turn.queued.is_empty() {
            turn.backlog = false;
            if let Err(err) = reply.end_reasoning().await {
                break Ended::Surface(err);
            }
            if let Err(err) = reply.end_text(surface.as_ref()).await {
                break Ended::Surface(err);
            }
        }
        let incoming = match turn.next_incoming(&mut reply).await {
            Next::Incoming(incoming) => incoming,
            Next::End(ended) => break ended,
            Next::Again => continue,
        };
        match turn.take(&mut reply, incoming).await {
            Ok(None) => {}
            Ok(Some(ended)) => break ended,
            Err(err) => break Ended::Surface(err),
        }
    };
    reply.turn_end.cancel();
    let TurnLoop { queued, stream, mut launched_rows, mut pending_prompt_ack, in_flight_steering, .. } = turn;
    if let Some(handle) = in_flight_steering {
        let _ = handle.await;
    }
    // Any prompt written to stdin that ended without an agent acknowledgement or update has an unknown
    // outcome: hold it in the queue instead of dequeuing as delivered or auto-resending.
    hold_unknown_prompt(&mut pending_prompt_ack).await;
    // The agent's time ends as its answer to the prompt arrives, or the turn stops: what the turn settles after it is not
    // the agent's.
    let answered_at = (context.now_ms)();
    let rollover = matches!(ended, Ended::Compact(..) | Ended::CompactionWithdrawn(..));
    if !rollover
        && matches!(reply.mid_turn_compact, Some(MidTurnCompact::Cancelling { .. } | MidTurnCompact::Withdrawn))
        && let Some(compaction) = &context.mid_turn_compaction
    {
        compaction.left_behind.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    refuse_leftovers(session, queued, if rollover { COMPACTED } else { "Cancelled" });
    reply.acknowledge();
    let end = Box::pin(finish_turn(&mut reply, ended, prompt, stream, &mut launched_rows, started_at_ms, answered_at)).await;
    if !matches!(end, TurnEnd::CompactNeeded { .. } | TurnEnd::CompactionWithdrawn { .. } | TurnEnd::ContextOverflow { .. }) {
        context.settle_progress(&end);
    }
    end
}

/// Writes the turn's prompt into the agent's input. `Ok(Some(id))`: the agent holds it, and the session is recorded with
/// the conversation (`record`); `Ok(None)`: the agent's input closed while it was written, and the turn reads what the
/// agent sent before it ended; `Err`: the turn ends with this before it reads anything.
pub(super) async fn send_prompt(
    reply: &Reply<'_>,
    blocks: Vec<Value>,
    handoff: Option<PromptSteerHandoff>,
    record: Option<HeaderChange>,
    pending_prompt_ack: &mut Option<PendingPromptAck>,
) -> Result<Option<u64>, TurnEnd> {
    let (session, context) = (reply.session, reply.context);
    // The prompt is the turn's request: the watchdog times the agent's first answer from its send, as it times a
    // provider's from the request's start.
    context.mark(|progress, now| progress.stage_change("requesting", now));
    let sent = if let Some((permit, on_flushed)) = handoff.and_then(PromptSteerHandoff::take) {
        let Ok(armed) = permit.try_arm(vec![context.cancel.clone(), session.gone().clone(), reply.turn_end.clone()]) else {
            return Err(TurnEnd::Interrupted);
        };
        if let Err(err) = armed.journal_intent().await {
            armed.finish_detached(mixdog_core_session::session::run::DeliveryOutcome::NotSent);
            return Err(match err {
                RunError::Cancelled => TurnEnd::Interrupted,
                _ => crate::runs::save_failed_end("The continuation prompt's dispatch intent", &err),
            });
        }
        let sent = tokio::select! {
            biased;
            () = context.cancel.cancelled() => None,
            sent = session.prompt_with_permit(blocks, armed) => Some(sent),
        };
        match sent {
            Some(Ok((id, armed))) => {
                *pending_prompt_ack = Some(PendingPromptAck { armed, on_flushed });
                Some(Ok(id))
            }
            Some(Err(err)) => Some(Err(err)),
            None => None,
        }
    } else {
        tokio::select! {
            biased;
            () = context.cancel.cancelled() => None,
            sent = session.prompt(blocks) => Some(sent),
        }
    };
    match sent {
        Some(Ok(id)) => {
            // Written, the prompt is the agent's: what is left to wait for is its first answer.
            mixdog_rt::turn_trace!("[acp] agent session {} holds the turn's prompt", session.session_id);
            session.mark_handoff_sent();
            context.mark(|progress, now| progress.request_written(now));
            // The agent holds the prompt: its session is the conversation's from here. A record that cannot be
            // saved leaves the conversation naming no session, and the next turn hands it over again.
            if let Some(change) = record {
                let on = if context.cancel.is_cancelled() { reply.surface.closing() } else { reply.surface.clone() };
                if let Err(error) = on.save_header(change).await {
                    tracing::warn!("[acp] the agent's session could not be saved with the conversation: {error:?}");
                }
            }
            Ok(Some(id))
        }
        // The process ended, or its input closed, while the prompt was written: it may have read the prompt and
        // written to it before it ended. The session is ended (on a shared server it alone leaves it), and the
        // turn reads what was sent of it up to its end and fails as one whose agent exited.
        Some(Err(_)) => {
            session.end();
            Ok(None)
        }
        // The turn was stopped while the prompt was still going into the agent's input: how much of it the agent
        // holds is unknown.
        None => {
            session.end();
            Err(TurnEnd::Interrupted)
        }
    }
}

/// Delivers, in the order the agent made them, its reports of its context that no turn told and the queue does not hold
/// (those dropped with what a cancel or an unread end let go). One the queue holds is told in its place there, and one made
/// since the attach is in the stream, behind what the agent sent before it. Those a stop leaves untold stay owed.
pub(super) async fn tell_owed(reply: &mut Reply<'_>, owed: Vec<(u64, ContextUse)>) -> Result<(), RunError> {
    for report in owed {
        if reply.context.cancel.is_cancelled() {
            break;
        }
        reply.context_reported(&Value::Null, Some(report), false).await?;
    }
    Ok(())
}

/// Answers what the turn left unread in its queue: the agent's questions are refused, its calls of Mixdog tools refused
/// with `reason`.
pub(super) fn refuse_leftovers(session: &AgentSession, queued: VecDeque<Incoming>, reason: &'static str) {
    for leftover in queued {
        match leftover {
            Incoming::Request { id, .. } => {
                session.refuse(id);
            }
            Incoming::Tool(ask) => {
                ask.refuse(reason);
            }
            _ => {}
        }
    }
}

/// What the turn loop does after one wait: take this message, end with this, or look again.
pub(super) enum Next {
    Incoming(Incoming),
    End(Ended),
    Again,
}

/// What one turn's loop reads besides its [`Reply`]: the agent's messages and its launched calls' ends, and the send-now
/// and steering it keeps track of.
pub(super) struct TurnLoop {
    /// The prompt's request id: `None` for a reply the agent began on its own, or a prompt whose writing failed.
    pub(super) prompt: Option<u64>,
    pub(super) replying: bool,
    /// What the agent sent on its own before a prompt's turn began is shown first, as rows of its own: it is no part of
    /// the answer to the prompt.
    pub(super) backlog: bool,
    pub(super) queued: VecDeque<Incoming>,
    pub(super) stream: tokio::sync::mpsc::UnboundedReceiver<Incoming>,
    pub(super) launched_rows: tokio::sync::mpsc::UnboundedReceiver<LaunchedResult>,
    pub(super) progress_rx: Option<watch::Receiver<RunProgress>>,
    pub(super) stop: CancellationToken,
    pub(super) taken_over: CancellationToken,
    pub(super) pending_prompt_ack: Option<PendingPromptAck>,
    pub(super) send_now_cancelling: Option<mixdog_core_api::ids::QueuedId>,
    pub(super) steering_fallback: bool,
    pub(super) steering_check_needed: bool,
    pub(super) in_flight_steering: Option<tokio::task::JoinHandle<SteeringStep>>,
}

impl TurnLoop {
    /// Whether a send-now may cancel the prompt: a prompt's turn not cancelling for one already, nor for a rollover.
    pub(super) fn may_send_now(&self, reply: &Reply<'_>) -> bool {
        self.send_now_cancelling.is_none() && self.prompt.is_some() && !self.replying && reply.mid_turn_compact.is_none()
    }

    /// Cancels the prompt for the queued entry `qid`, which the outer loop then sends alone.
    pub(super) fn send_now(&mut self, session: &AgentSession, qid: mixdog_core_api::ids::QueuedId) {
        self.send_now_cancelling = Some(qid);
        self.taken_over.cancel();
        self.stop.cancel();
        session.tell("session/cancel", json!({ "sessionId": session.session_id }));
    }

    pub(super) fn steering_ended(&mut self, step: SteeringStep) {
        match step {
            SteeringStep::Injected => self.steering_check_needed = true,
            SteeringStep::Fallback => self.steering_fallback = true,
            SteeringStep::Idle => {}
        }
    }

    /// Takes a finished steering, a send-now the queue holds, and starts a steering that is due.
    pub(super) async fn poll_steering(&mut self, reply: &Reply<'_>) {
        let (session, context) = (reply.session, reply.context);
        if self.in_flight_steering.as_ref().is_some_and(tokio::task::JoinHandle::is_finished)
            && let Some(handle) = self.in_flight_steering.take()
        {
            self.steering_ended(handle.await.unwrap_or(SteeringStep::Idle));
        }
        if self.may_send_now(reply)
            && let Some(port) = context.steer_port.as_ref()
        {
            while let Some(qid) = port.take_prioritized() {
                if port.can_send_now(&qid).await {
                    self.send_now(session, qid);
                    break;
                }
            }
        }
        if self.in_flight_steering.is_none()
            && self.steering_check_needed
            && !self.backlog
            && self.may_send_now(reply)
            && session.steering_supported()
            && !self.steering_fallback
            && !context.cancel.is_cancelled()
            && !session.gone().is_cancelled()
        {
            self.steering_check_needed = false;
            if let Some(steer_port) = context.steer_port.as_ref() {
                self.in_flight_steering = Some(spawn_acp_steering(session.clone(), steer_port.clone(), context, reply.turn_end.clone()));
            }
        }
    }

    /// Takes the ends of the launched calls that already arrived.
    pub(super) async fn drain_launched(&mut self, reply: &mut Reply<'_>) -> Result<(), RunError> {
        while let Ok(row) = self.launched_rows.try_recv() {
            reply.settle_launched(row).await?;
        }
        Ok(())
    }

    /// The next message to take: the queue's first, or else what arrives while the turn waits.
    pub(super) async fn next_incoming(&mut self, reply: &mut Reply<'_>) -> Next {
        let (session, context) = (reply.session, reply.context);
        if let Some(incoming) = self.queued.pop_front() {
            return Next::Incoming(incoming);
        }
        if context.cancel.is_cancelled() {
            return Next::End(Ended::Stopped);
        }
        // A reply the agent began on its own is shown as far as it has arrived, once its launched tools finish.
        if self.replying && reply.running == 0 {
            return match self.stream.try_recv() {
                Ok(incoming) => Next::Incoming(incoming),
                Err(_) => Next::End(Ended::Agent(None)),
            };
        }
        // What streamed since the last progress record is written once it is due, whether or not more arrives.
        let due = reply.draft.due();
        let running = reply.running > 0;
        let watch_send_now = self.may_send_now(reply);
        let watch_steering = watch_send_now && !self.backlog && !self.steering_check_needed && session.steering_supported() && !self.steering_fallback;
        match (!running && !self.replying).then(|| context.calls.as_ref().and_then(|c| c.slot())).flatten() {
            Some(slot) => self.wait_yielded(reply, slot, due, watch_send_now, watch_steering).await,
            None => self.wait(reply, due, running, watch_send_now, watch_steering).await,
        }
    }

    /// Waits with the session's execution slot yielded to other work while nothing of the turn runs.
    pub(super) async fn wait_yielded(
        &mut self,
        reply: &mut Reply<'_>,
        slot: Arc<dyn mixdog_agent::env::Yielder>,
        due: Option<tokio::time::Instant>,
        watch_send_now: bool,
        watch_steering: bool,
    ) -> Next {
        enum IdleEvent {
            Incoming(Incoming),
            Ended(Ended),
            WriteDraft,
            Prioritized(mixdog_core_api::ids::QueuedId),
            CheckSteering,
            SteeringDone(SteeringStep),
        }
        let (session, context) = (reply.session, reply.context);
        let mut idle: Option<IdleEvent> = None;
        let idle_slot = &mut idle;
        let cancel = &context.cancel;
        let steer_port = context.steer_port.as_ref();
        let steering_handle = &mut self.in_flight_steering;
        let stream = &mut self.stream;
        let yielded = slot
            .run_yielded(
                Box::pin(async {
                    tokio::select! {
                        biased;
                        () = cancel.cancelled() => {
                            *idle_slot = Some(IdleEvent::Ended(Ended::Stopped));
                            false
                        }
                        qid = async {
                            if watch_send_now && let Some(port) = steer_port {
                                port.wait_prioritized().await
                            } else {
                                std::future::pending().await
                            }
                        } => {
                            *idle_slot = Some(IdleEvent::Prioritized(qid));
                            true
                        }
                        done = async {
                            if let Some(handle) = steering_handle.as_mut() {
                                handle.await
                            } else {
                                std::future::pending().await
                            }
                        } => {
                            *steering_handle = None;
                            *idle_slot = Some(IdleEvent::SteeringDone(done.unwrap_or(SteeringStep::Idle)));
                            true
                        }
                        () = async {
                            if watch_steering && let Some(port) = steer_port {
                                port.queue_durable_notified().await;
                            } else {
                                std::future::pending::<()>().await;
                            }
                        } => {
                            *idle_slot = Some(IdleEvent::CheckSteering);
                            true
                        }
                        next = stream.recv() => match next {
                            Some(incoming) => {
                                *idle_slot = Some(IdleEvent::Incoming(incoming));
                                true
                            }
                            None => {
                                *idle_slot = Some(IdleEvent::Ended(Ended::Gone));
                                false
                            }
                        },
                        () = until(due) => {
                            *idle_slot = Some(IdleEvent::WriteDraft);
                            true
                        }
                    }
                }),
                None,
            )
            .await;
        if yielded.is_err() {
            return Next::End(Ended::Stopped);
        }
        match idle {
            Some(IdleEvent::Incoming(incoming)) => Next::Incoming(incoming),
            Some(IdleEvent::Ended(ended)) => Next::End(ended),
            Some(IdleEvent::WriteDraft) => match reply.write_draft(true).await {
                Ok(()) => Next::Again,
                Err(err) => Next::End(Ended::Surface(err)),
            },
            Some(IdleEvent::Prioritized(qid)) => {
                if let Some(port) = context.steer_port.as_ref()
                    && port.can_send_now(&qid).await
                {
                    self.send_now(session, qid);
                }
                Next::Again
            }
            Some(IdleEvent::CheckSteering) => {
                self.steering_check_needed = true;
                Next::Again
            }
            Some(IdleEvent::SteeringDone(step)) => {
                self.steering_ended(step);
                Next::Again
            }
            None => Next::End(Ended::Stopped),
        }
    }

    /// Waits holding the session's execution slot: a launched call runs, or the turn is a reply the agent began.
    pub(super) async fn wait(
        &mut self,
        reply: &mut Reply<'_>,
        due: Option<tokio::time::Instant>,
        running: bool,
        watch_send_now: bool,
        watch_steering: bool,
    ) -> Next {
        let (session, context) = (reply.session, reply.context);
        let steer_port = context.steer_port.as_ref();
        let (stream, launched_rows, progress_rx, steering) = (&mut self.stream, &mut self.launched_rows, &mut self.progress_rx, &mut self.in_flight_steering);
        tokio::select! {
            biased;
            () = context.cancel.cancelled() => Next::End(Ended::Stopped),
            qid = async {
                if watch_send_now && let Some(port) = steer_port {
                    port.wait_prioritized().await
                } else {
                    std::future::pending().await
                }
            } => {
                if let Some(port) = steer_port
                    && port.can_send_now(&qid).await
                {
                    self.send_now(session, qid);
                }
                Next::Again
            }
            done = async {
                if let Some(handle) = steering.as_mut() {
                    handle.await
                } else {
                    std::future::pending().await
                }
            } => {
                self.in_flight_steering = None;
                self.steering_ended(done.unwrap_or(SteeringStep::Idle));
                Next::Again
            }
            () = async {
                if watch_steering && let Some(port) = steer_port {
                    port.queue_durable_notified().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {
                self.steering_check_needed = true;
                Next::Again
            }
            Some(row) = launched_rows.recv() => match reply.settle_launched(row).await {
                Ok(()) => Next::Again,
                Err(err) => Next::End(Ended::Surface(err)),
            },
            Some(Ok(())) = async {
                if running {
                    Some(progress_rx.as_mut()?.changed().await)
                } else {
                    std::future::pending().await
                }
            } => {
                reply.calls_progress(self.progress_rx.as_ref()).await;
                Next::Again
            }
            next = stream.recv() => match next {
                Some(incoming) => Next::Incoming(incoming),
                None => Next::End(Ended::Gone),
            },
            () = until(due) => match reply.write_draft(true).await {
                Ok(()) => Next::Again,
                Err(err) => Next::End(Ended::Surface(err)),
            },
        }
    }

    /// Takes one message of the agent; `Some` ends the turn with it.
    pub(super) async fn take(&mut self, reply: &mut Reply<'_>, incoming: Incoming) -> Result<Option<Ended>, RunError> {
        let (session, context) = (reply.session, reply.context);
        match incoming {
            Incoming::Notification { method, params, report } if method == "session/update" => {
                if !self.backlog {
                    acknowledge_prompt(&mut self.pending_prompt_ack).await;
                }
                let update = params.get("update").unwrap_or(&Value::Null);
                // What the agent says once its prompt is cancelled for a compaction or send-now is its answer to
                // the cancel ("The request was cancelled by the client."), no part of the turn: it is neither shown
                // nor stored.
                let acknowledges_cancel = (self.send_now_cancelling.is_some()
                    || matches!(reply.mid_turn_compact, Some(MidTurnCompact::Cancelling { .. } | MidTurnCompact::Withdrawn)))
                    && matches!(update.get("sessionUpdate").and_then(Value::as_str), Some("agent_message_chunk" | "agent_thought_chunk"));
                // A stopped turn tells no more readings: it acknowledges the prefix it told, and a reading it reads after the
                // stop stays in `Routing::owed`, which holds every routed reading no turn acknowledged, for a later turn to
                // tell. Its cost is this turn's.
                let report = report.filter(|_| !context.cancel.is_cancelled());
                if !acknowledges_cancel {
                    Box::pin(reply.update(update, report, !self.backlog)).await?;
                }
                Ok(None)
            }
            Incoming::Request { id, params, .. } => {
                acknowledge_prompt(&mut self.pending_prompt_ack).await;
                if self.send_now_cancelling.is_some() || matches!(reply.mid_turn_compact, Some(MidTurnCompact::Cancelling { .. } | MidTurnCompact::Withdrawn)) {
                    session.refuse(id);
                    return Ok(None);
                }
                Box::pin(handle_permission_request(reply, session, context, id, params)).await
            }
            Incoming::Response { id, result } if Some(id) == self.prompt => {
                if result.is_ok() {
                    acknowledge_prompt(&mut self.pending_prompt_ack).await;
                }
                if let Some(qid) = self.send_now_cancelling.take() {
                    return Ok(Some(Ended::SendNow(qid, result.ok())));
                }
                let cancelled = matches!(&result, Ok(answer) if answer.get("stopReason").and_then(Value::as_str) == Some("cancelled"));
                Ok(Some(match reply.mid_turn_compact {
                    Some(MidTurnCompact::Cancelling { due, effective_window }) if cancelled => {
                        Ended::Compact(due, effective_window, result.unwrap_or_default())
                    }
                    Some(MidTurnCompact::Withdrawn) if cancelled => Ended::CompactionWithdrawn(result.unwrap_or_default()),
                    _ => Ended::Agent(Some(result)),
                }))
            }
            Incoming::Tool(ask) => {
                if context.cancel.is_cancelled() {
                    ask.refuse("Cancelled");
                    return Ok(Some(Ended::Stopped));
                }
                acknowledge_prompt(&mut self.pending_prompt_ack).await;
                if self.send_now_cancelling.is_some() {
                    ask.refuse("Cancelled");
                    return Ok(None);
                }
                match reply.mid_turn_compact {
                    Some(MidTurnCompact::Cancelling { .. } | MidTurnCompact::Withdrawn) => {
                        reply.note_call_started_without_card();
                        ask.refuse(COMPACTED);
                    }
                    Some(
                        MidTurnCompact::Trigger { due, effective_window }
                        | MidTurnCompact::Confirmed { due, effective_window }
                        | MidTurnCompact::Observing { due, effective_window, settled: true },
                    ) if reply.is_quiet() => {
                        reply.note_call_started_without_card();
                        reply.cancel_for_rollover(due, effective_window);
                        ask.refuse(COMPACTED);
                    }
                    _ => {
                        if let Some(MidTurnCompact::Armed { due, effective_window }) = reply.mid_turn_compact {
                            reply.mid_turn_compact = Some(MidTurnCompact::Observing { due, effective_window, settled: false });
                        }
                        let handed = Box::pin(reply.handed(ask)).await;
                        // A call the session's loss ended ends the turn with it. A report of its context the agent wrote
                        // before it exited and not yet read is not told, here or by a later turn: the process's end can be
                        // known before all it wrote is routed, and a new process is a new session. The meter keeps the
                        // last reading told.
                        if session.gone().is_cancelled() {
                            return Ok(Some(Ended::Gone));
                        }
                        handed?;
                    }
                }
                Ok(None)
            }
            _ => Ok(None),
        }
    }
}
