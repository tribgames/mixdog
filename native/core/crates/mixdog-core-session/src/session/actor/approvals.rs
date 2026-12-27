//! Approval asks of a running turn: their ids, the person's decisions and their resolution.

use mixdog_app_protocol::v2::thread::ThreadApprovals;
use mixdog_core_base::rooms::ids::agent_id_of_home_session;
use mixdog_core_base::rooms::ids::room_member_of_session;
use mixdog_tools::state::ask_user;

use super::super::delegated_host::Answer;
use super::super::delegated_host::CopyFor;
use super::super::delegated_host::Delegated;
use super::*;

impl SessionActor {
    pub(super) fn abort_requests(&mut self, turn: TurnId) {
        self.show_stopping(&turn);
        self.signal_attempts_stop_or_end(&turn);
        if let Some(text) = self.run.as_ref().filter(|run| run.turn == turn).map(|run| format!("Error: {}", run.cancel.reason())) {
            self.handover = None;
            for call in self.book.open_asks().filter_map(|ask| ask.call_id.as_ref()) {
                Arc::make_mut(&mut self.abort_ended).insert(call.as_str().to_owned(), text.clone());
            }
            let now = self.deps.clock.now_ms();
            for aid in self.book.take_run(&turn) {
                let interrupted = ApprovalResolution::Interrupted { at: now };
                self.book.answer(aid, &interrupted);
                self.resolve(aid, &turn, interrupted);
            }
        }
    }

    pub(super) fn decided(&mut self, decision: mixdog_core_api::thread::Decision, arbitrated: Option<oneshot::Sender<Result<bool, CoreError>>>) {
        let device = self.deps.devices.describe(decision.connection);
        let at = self.deps.clock.now_ms();
        let shown = self.cell.shown_approval.load_full();
        let refused = super::super::approval_notification::refuses_remote_allow(decision.origin, shown.as_deref(), &decision.request, &decision.result);
        let outcome = match (!refused).then(|| self.book.validate(&decision.request, &decision.result, device, at)) {
            Some(Ok(Some(mut accepted))) => {
                mixdog_core_base::approvals::word_as_the_persons(&mut accepted.resolution);
                self.resolve(accepted.aid, &accepted.rid, accepted.resolution);
                Ok(true)
            }
            None | Some(Ok(None)) => Ok(false),
            Some(Err(error)) => Err(error),
        };
        match (arbitrated, outcome) {
            (Some(arbitrated), outcome) => {
                let _ = arbitrated.send(outcome);
            }
            (None, Err(error)) => self.deps.server_requests.response_rejected(decision.connection, error),
            (None, Ok(_)) => {}
        }
    }

    /// Re-derives the tool-policy surface from the acked header; runs see the new value on
    /// their next authorize.
    pub(super) fn refresh_surface(&self) {
        let next = self.deps.surfaces.surface(&self.id, &self.acked.header);
        self.surface.send_if_modified(|current| {
            let changed = **current != next;
            if changed {
                *current = Arc::new(next);
            }
            changed
        });
    }

    /// Persists a resolution through the control reserve; applied at its ack.
    pub(super) fn resolve(&mut self, aid: ApprovalId, rid: &TurnId, resolution: ApprovalResolution) {
        let (phase, by_client) = match &resolution {
            ApprovalResolution::TimedOut { .. } => (ApprovalPhase::Expired, None),
            ApprovalResolution::Decided { device, .. } => (ApprovalPhase::Decided, Text::try_from(device.as_str()).ok()),
            _ => (ApprovalPhase::Decided, None),
        };
        let record = Record::Approval(ApprovalRecord {
            aid: id(&aid.0.to_string()),
            rid: id(rid.as_str()),
            phase,
            by_client,
            at: self.deps.clock.now_ms(),
            op: None,
            body: Some(Slot::Inline(serde_json::to_value(&resolution).expect("protocol types serialize"))),
        });
        self.accept_record(record, Class::Control, Display::None, Vec::new(), vec![Effect::Resolved(aid, resolution)]);
    }

    /// A secret answered by taking its page over holds the browser before the waiting call hears of it, until the call's takeover
    /// card is open ([`Self::approval_id`]) or the call is over. A stopped call asks for no takeover, so it holds nothing.
    pub(super) fn hold_handover(&mut self, aid: ApprovalId, resolution: &ApprovalResolution) {
        let Some((turn, ask)) = self.book.open_request(aid) else { return };
        if mixdog_tools::state::handoff::becomes_takeover(&ask.payload, resolution) && self.asks_for(turn, ask) && self.book.awaited(aid) {
            self.handover = Some((turn.clone(), ask.clone()));
            self.publish_takeover();
        }
    }

    /// What the session's takeover holds, for the gates to read.
    pub(super) fn publish_takeover(&self) {
        let mut takeover = super::super::secret_input::takeover_hold(self.book.open_requests());
        if !takeover.held
            && let Some((_, ask)) = self.handover.as_ref().filter(|(turn, ask)| self.asks_for(turn, ask))
        {
            takeover = super::super::secret_input::handover_hold(ask);
        }
        if **self.cell.takeover.load() != takeover {
            self.cell.takeover.store(Arc::new(takeover));
        }
    }

    /// The running turn's clock stops while it waits on the person (an approval, a question it asked), and its spinner shows the
    /// waits it leaves out. A request of an earlier run, or of a call that left the run and goes on past it, blocks no run. True
    /// when it changed the spinner.
    pub(super) fn follow_person_wait(&mut self) -> bool {
        let Some(run) = self.run.as_ref() else { return false };
        let detached = &self.detached;
        let waiting = self.book.waits_on(|rid, ask| *rid == run.turn && !ask.call_id.as_ref().is_some_and(|call| detached.contains(call.as_str())));
        if waiting == run.paused.since.is_some() {
            return false;
        }
        let now = self.deps.clock.now_ms();
        let Some(run) = self.run.as_mut() else { return false };
        if waiting {
            run.paused.since = Some(now);
        } else {
            run.paused.close(now);
        }
        let paused = run.paused;
        mixdog_rt::uses::task_waits(run.turn.as_str(), waiting);
        self.patch_spinner([(super::super::spinner::PAUSED_MS, json!(paused.total)), (super::super::spinner::PAUSED_SINCE, json!(paused.since.unwrap_or(0)))]);
        true
    }

    /// The id comes from the durable allocator off the actor, and a sub-agent's surface (`approvalSurface`, read by the
    /// queue's `delegationSurface`) from its record and the agents' names; the request continues in [`Self::approval_id`].
    /// Only a request of a delegated kind looks its surface up: a question's card never carries one, so it does not wait on it.
    pub(super) fn request_approval(&mut self, turn: TurnId, ask: ApprovalAsk, reply: oneshot::Sender<ApprovalResolution>) {
        let ids = self.deps.approval_ids.clone();
        let jobs = self.jobs_tx.clone();
        let lookup = super::super::room_approval::is_delegated(&ask).then(|| (self.ch.directory.clone(), self.deps.agent_names.clone(), self.id.clone()));
        tokio::spawn(async move {
            let result = ids.next().await;
            let lookup = lookup.and_then(|(directory, names, thread)| Some((directory.upgrade()?.outer()?, names, thread)));
            let surface = match lookup {
                Some((directory, names, thread)) => super::super::delegation::approval_surface(thread.as_str(), &directory, &*names).await,
                None => None,
            };
            let _ = jobs.send(JobDone::ApprovalId { turn, ask, reply, result, surface });
        });
    }

    /// An allocator failure fails the ask like a cancelled one: no request was shown. So does a stop that came meanwhile.
    pub(super) fn approval_id(
        &mut self,
        turn: TurnId,
        ask: ApprovalAsk,
        reply: oneshot::Sender<ApprovalResolution>,
        result: Result<ApprovalId, CoreError>,
        surface: Option<super::super::delegation::ApprovalSurface>,
    ) {
        self.handover.take_if(|(_, held)| held.call_id == ask.call_id);
        let aid = match result {
            Ok(aid) if self.asks_for(&turn, &ask) && !reply.is_closed() => aid,
            _ => {
                let _ = reply.send(ApprovalResolution::Cancelled { at: self.deps.clock.now_ms() });
                return;
            }
        };
        // A sub-agent's request is shown where Node's `approvalSurface` puts it, the delegation's root (its own surface, a room
        // seat's log), however many of the ancestors between are loaded: `lineage` reaches only the loaded parents.
        let lineage = match &surface {
            Some(root) => Lineage {
                surface: super::super::delegation::room_log_surface(&root.session_id).unwrap_or_else(|| ThreadId::from(root.session_id.as_str())),
                chain: self.lineage.chain.clone(),
            },
            None => self.lineage.clone(),
        };
        let request = ApprovalBook::request(aid, &self.id, &lineage, ask, self.deps.clock.now_ms());
        let mut params = request_params(&request, &turn);
        // Browser approvals use their own card (`params.request`, `BrowserApprovalHost`) and carry no tool card.
        if request.ask.kind != ApprovalKind::Browser {
            // Node's card of the request (`state.toolApproval`, `normalizeToolApprovalRequest` of the hook request:
            // `room_approval.rs` `tool_approval`), which the phone shows as Node's did.
            params["card"] = super::super::room_approval::tool_approval(&request);
            params["card"]["id"] = json!(super::super::room_approval::card_id(&request.id.0.to_string()));
            if let Some(surface) = &surface {
                super::super::room_approval::delegate_card(&mut params["card"], surface);
            }
        }
        let method = request.ask.kind.method();
        let pending = PendingServerRequest {
            id: aid.request_id(),
            method,
            thread: self.id.clone(),
            surface: lineage.surface.clone(),
            order: aid.0,
            frame: request_frame(&request, params.clone()),
        };
        let question = super::super::room_approval::is_question(&request.ask).then(|| params["card"].clone());
        let mut persisted_params = params;
        strip_ephemeral_approval_media(&mut persisted_params);
        let record = Record::Approval(ApprovalRecord {
            aid: id(&aid.0.to_string()),
            rid: id(turn.as_str()),
            phase: ApprovalPhase::Requested,
            by_client: None,
            at: self.deps.clock.now_ms(),
            op: None,
            body: Some(Slot::Inline(json!({ "method": method.as_str(), "params": persisted_params }))),
        });
        self.book.insert(request, turn, Some(reply));
        self.accept_record(record, Class::Control, Display::None, Vec::new(), vec![Effect::PublishApproval { aid, request: pending, question }]);
    }

    /// `delegateToHandoffs`: the question `card` is shown, under its id, in every chat that handed this session work; an answer given
    /// there is decided here as one of the card itself.
    pub(super) fn hand_question(&self, aid: ApprovalId, card: Value) {
        let id = card["id"].as_str().unwrap_or_default().to_owned();
        let own = self.id.as_str();
        let agent = agent_id_of_home_session(own).or_else(|| room_member_of_session(own).map(|member| member.agent_id));
        let shown = card.clone();
        let copy_for: CopyFor = Arc::new(move |chat, title| {
            let mut copy = shown.clone();
            copy["chain"] = json!([]);
            copy["surfaceSessionId"] = json!(chat);
            copy["handoff"] = json!({ "title": title });
            if let Some(agent) = &agent {
                copy["handoff"]["agentId"] = json!(agent);
            }
            copy
        });
        let (directory, thread) = (self.ch.directory.clone(), self.id.clone());
        let answer: Answer = Arc::new(move |decision| {
            let handle = directory.upgrade().and_then(|directory| directory.outer()).and_then(|directory| directory.handle(&thread));
            Box::pin(async move {
                let Some(handle) = handle else { return Ok(false) };
                handle.decide_arbitrated(mixdog_core_api::thread::Decision { request: aid.request_id(), ..decision }).await
            })
        });
        let session_id = self.id.as_str().to_owned();
        self.deps.runtime_hooks.question_asked(Delegated { id, session_id, request: card, answer }, copy_for);
    }

    /// Shows the questions of the sessions this chat handed work to as they are now.
    pub(super) fn show_handed_questions(&mut self) {
        let Some(questions) = self.deps.runtime_hooks.shown_questions(&self.id, self.runtime) else { return };
        let shown = self.projected.sections.approvals.as_ref().and_then(|approvals| approvals.handoff_questions.as_deref()).unwrap_or_default();
        if questions != shown {
            let approvals = ThreadApprovals { handoff_questions: Some(questions), ..ThreadApprovals::default() };
            self.accept_view(Change::Section(Section::Approvals(approvals)), Vec::new());
        }
    }

    /// `withdrawDelegatedApproval`: the copies of question `aid` leave with the text its call returned, kept as their record; a call
    /// that was stopped returned none.
    pub(super) fn settle_question(&self, aid: ApprovalId, resolution: &ApprovalResolution) {
        let Some(request) = self.book.request_of(aid).filter(|request| super::super::room_approval::is_question(&request.ask)) else { return };
        let mut result = match resolution {
            ApprovalResolution::Decided { decision, device, .. } => json!({ "approved": decision.approved, "device": device }),
            _ => json!({ "approved": false, "device": "" }),
        };
        if !matches!(resolution, ApprovalResolution::Cancelled { .. } | ApprovalResolution::Interrupted { .. })
            && let Ok(questions) = ask_user::validate_questions(&request.ask.payload)
        {
            result["record"] = json!(ask_user::result_text(&questions, resolution));
        }
        self.deps.runtime_hooks.question_settled(&super::super::room_approval::card_id(&aid.0.to_string()), &result);
    }
}
