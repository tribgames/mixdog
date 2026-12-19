//! The agent's permission requests: the user's approval, and the option the agent is answered with.

use super::*;

/// The option the agent is answered with for how the user's approval ended, by the options' kinds. The agent's
/// lasting option writes a rule into the agent's own settings, so it is the answer only to the user's own lasting
/// approval; every other approval is for this one call, and what the user wants remembered for the session Mixdog
/// remembers itself. `lasting_asked`: the agent offered no option for one call, and the user was asked for the
/// lasting one in so many words.
pub fn chosen_option(resolution: &ApprovalResolution, options: &[(String, String)], lasting_asked: bool) -> Option<String> {
    let of = |kind: &str| options.iter().find(|(_, k)| k == kind).map(|(id, _)| id.clone());
    match resolution {
        ApprovalResolution::Decided { decision, .. } if decision.approved => {
            let lasting = lasting_asked || decision.remember == Some(ApprovalRemember::Always);
            if lasting { of("allow_always").or_else(|| of("allow_once")) } else { of("allow_once") }
        }
        // A session with nobody to ask refuses, as it refuses Mixdog's own calls.
        ApprovalResolution::Decided { .. } | ApprovalResolution::Unavailable { .. } => rejection(options),
        _ => None,
    }
}

/// The agent's option that refuses a call: for this one call where it offers that, else the only refusal it offers.
pub(crate) fn rejection(options: &[(String, String)]) -> Option<String> {
    let of = |kind: &str| options.iter().find(|(_, k)| k == kind).map(|(id, _)| id.clone());
    of("reject_once").or_else(|| of("reject_always"))
}

/// The options of a permission request: each one's id and kind.
pub(super) fn options_of(params: &Value) -> Vec<(String, String)> {
    params
        .get("options")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|option| Some((option.get("optionId")?.as_str()?.to_owned(), option.get("kind").and_then(Value::as_str).unwrap_or_default().to_owned())))
        .collect()
}

pub(crate) fn outcome(option: Option<String>) -> Value {
    match option {
        Some(option) => json!({ "outcome": { "outcome": "selected", "optionId": option } }),
        None => json!({ "outcome": { "outcome": "cancelled" } }),
    }
}

pub(super) async fn handle_permission_request(
    reply: &mut Reply<'_>,
    session: &Arc<AgentSession>,
    context: &TurnContext,
    id: Value,
    params: Value,
) -> Result<Option<Ended>, RunError> {
    // A session that is gone or a turn that is cancelled while its question is open drops the pending
    // permission future (releasing any held approval request) and answers cancelled.
    let answered = tokio::select! {
        biased;
        () = context.cancel.cancelled() => Err(Ended::Stopped),
        () = session.gone().cancelled() => Err(Ended::Gone),
        answered = Box::pin(reply.permission(&params)) => Ok(answered),
    };
    match answered {
        // A shared server goes on with its other sessions: its question is not left without an answer.
        Err(end) => {
            context.mark(|progress, now| progress.approval_wait(false, now));
            session.refuse(id);
            Ok(Some(end))
        }
        Ok(Ok(_)) if context.cancel.is_cancelled() => {
            session.refuse(id);
            Ok(Some(Ended::Stopped))
        }
        // The answer goes in behind what was written to the agent before it; one still waiting there when the turn is
        // stopped goes in cancelled: no approval reaches the agent after the turn's stop. An input that takes nothing any
        // more ends the turn as its session's end.
        Ok(Ok(answer)) => Ok((!session.answer_permission(id, answer, &context.cancel)).then_some(Ended::Gone)),
        Ok(Err(error)) => {
            session.refuse(id);
            Err(error)
        }
    }
}

impl Reply<'_> {
    /// `session/request_permission`: the session's permissions' answer as the agent's option, or the user's, asked on
    /// the session's approval card. A tool the user approved for the rest of the session is answered without a card.
    pub(super) async fn permission(&mut self, params: &Value) -> Result<Value, RunError> {
        let request = params.get("toolCall").cloned().unwrap_or(Value::Null);
        let options = options_of(params);
        let once = options.iter().find(|(_, kind)| kind == "allow_once").map(|(id, _)| id.clone());
        let lasting = options.iter().find(|(_, kind)| kind == "allow_always").map(|(id, _)| id.clone());
        // Every call of a Mixdog tool is asked about by that tool's own pipeline, which asks the user what it must: the
        // agent's question about the tool is answered yes for good, which grants nothing that pipeline does not judge
        // again, and the agent stops asking.
        if (lasting.is_some() || once.is_some()) && self.is_mixdog_call(&request).await {
            if let Some(id) = request.get("toolCallId").and_then(Value::as_str) {
                self.reports.insert(id.to_owned());
            }
            return Ok(outcome(lasting.or(once)));
        }
        if let Some(handed) = self.session.handed.clone()
            && self.active_pending_user_input_task(&handed).is_some()
        {
            self.note_call_started_without_card();
            return Ok(outcome(rejection(&options)));
        }
        if let Some(id) = request.get("toolCallId").and_then(Value::as_str) {
            // The question is the user's to answer: the call gets its card.
            self.reports.remove(id);
        }
        let Some(agent_id) = Box::pin(self.call_card(&request)).await? else { return Ok(outcome(None)) };
        let call = &self.calls[&agent_id];
        let name = call.tool.name(self.cards());
        let key = call.tool.grant_key(self.agent());
        // Work of a kind Mixdog has a tool for (a read, an edit, a command) is judged first, as a call of that tool is
        // in this session: its surface, its PreToolUse hooks and its human gate, on every file the call touches. In
        // non-bot sessions where plain tool calls pass unless a hook or surface stops them, unclassified agent tools
        // (e.g. external MCP resources) go through the same session gate instead of forcing an approval card. What
        // they allow or refuse is answered so, for this one call; what they would ask the user about is asked on the
        // call's card, and so is what they would run only changed, as the agent's call cannot be.
        let mut remembered = true;
        if let Some(calls) = self.context.calls.clone() {
            let (id, shown) = (call.id.clone(), if call.tool.title.is_empty() { name.clone() } else { call.tool.title.clone() });
            let judged = match call.tool.as_session_call() {
                Some((tool, arguments)) => self.piped(Box::pin(calls.judge(&id, tool, &arguments))).await,
                None => {
                    let tool = call.tool.outside_policy_name(self.agent());
                    let arguments = call.tool.outside_arguments();
                    self.piped(Box::pin(calls.judge_outside(&id, &tool, &arguments))).await
                }
            };
            match judged {
                Judged::Allowed => {
                    // Only auto-approve one-call options; lasting-only requests still ask on the card.
                    if let Some(allow) = once.clone() {
                        self.mark(CallMark::ToolCall).await;
                        return Ok(outcome(Some(allow)));
                    }
                }
                Judged::Refused(refusal) => {
                    self.mark(CallMark::ToolCall).await;
                    let payload = mixdog_agent::env::NoticePayload::new("acp-call-refused")
                        .param("agent", self.session.preset.label.as_str())
                        .param("call", shown.as_str())
                        .detail(refusal.as_str());
                    let _ = self
                        .surface
                        .coded_notice(format!("{}'s call \"{shown}\" was not allowed in this session: {refusal}", self.session.preset.label), true, payload)
                        .await;
                    return Ok(outcome(rejection(&options)));
                }
                Judged::Cancelled => return Ok(outcome(None)),
                Judged::Asks => {}
                Judged::Changed => remembered = false,
            }
        }
        // What the user approved for the rest of the session answers, for this one call, what would otherwise be asked
        // on a card: the approval is remembered under the policy's key of the action, and covers what that key covers.
        let granted = |key: &mixdog_tools::policy::GrantKey| self.session.grants.lock().unwrap_or_else(std::sync::PoisonError::into_inner).contains(key);
        if remembered && once.is_some() && key.as_ref().is_some_and(granted) {
            return Ok(outcome(once));
        }
        let call = &self.calls[&agent_id];
        let always = lasting.is_some();
        // The agent offers no approval for one call: the user is asked for the lasting one, and told that it is.
        let lasting_only = once.is_none() && always;
        // The card's wording is the client's: the agent and whether its call has a title are data here.
        let title = Some(call.tool.title.clone()).filter(|title| !title.is_empty());
        let shown = title.clone().unwrap_or_else(|| name.clone());
        let preset = &self.session.preset;
        let ask = ApprovalAsk {
            kind: ApprovalKind::Tool,
            call_id: Some(ToolCallId::from(call.id.clone())),
            tool: Some(name.clone()),
            action_kind: None,
            reason: title.clone(),
            payload: json!({
                "name": name,
                "args": call.tool.arguments(),
                "cwd": self.cwd,
                "kind": "approval",
                "reason": title,
                "agent": { "id": preset.id, "label": preset.label },
                "untitled": title.is_none(),
                "lastingOnly": lasting_only,
            }),
            // "Session" is Mixdog's to remember, offered for what the policy remembers; "Always" is the agent's own
            // lasting rule, offered where the agent offers it.
            remember: [(key.is_some() && !lasting_only).then_some(ApprovalRemember::Session), always.then_some(ApprovalRemember::Always)]
                .into_iter()
                .flatten()
                .collect(),
            expires_after: None,
        };
        // The wait reads as the loop's approval wait does: the spinner's mark, and a counted wait of the progress.
        self.mark(CallMark::ToolApproval).await;
        self.context.mark(|progress, now| progress.approval_wait(true, now));
        let resolution = self.surface.approve(ask).await;
        self.context.mark(|progress, now| progress.approval_wait(false, now));
        // Answered, the call runs or is refused: the agent's next report of it tells which.
        self.mark(CallMark::ToolCall).await;
        if let (ApprovalResolution::Decided { decision, .. }, Some(key)) = (&resolution, key)
            && decision.approved
            && matches!(decision.remember, Some(ApprovalRemember::Session | ApprovalRemember::Agent | ApprovalRemember::Always))
        {
            self.session.grants.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(key);
        }
        if matches!(resolution, ApprovalResolution::Unavailable { .. }) {
            let notice = format!("{}'s call \"{shown}\" was not allowed: this session has nobody to approve it.", self.session.preset.label);
            let payload =
                mixdog_agent::env::NoticePayload::new("acp-call-no-approver").param("agent", self.session.preset.label.as_str()).param("call", shown.as_str());
            let _ = self.surface.coded_notice(notice, true, payload).await;
        }
        Ok(outcome(chosen_option(&resolution, &options, lasting_only)))
    }
}
