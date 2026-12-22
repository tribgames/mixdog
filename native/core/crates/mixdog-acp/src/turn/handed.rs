//! The calls the agent hands to Mixdog's tools: their cards, their answers, and their ends.

use super::*;

impl Reply<'_> {
    /// `call` (a `tool_call`, a `tool_call_update` or a permission request's `toolCall`) is the agent's call of a tool
    /// of this session's Mixdog server: the session shows that call itself, and its pipeline asks the user what it must.
    /// Told by the agent's structured fields alone, each compared whole: `_meta.mcp.server` with the server's name and
    /// `_meta.mcp.tool` with a tool the server lists, else `rawInput.ServerName` and `rawInput.ToolName` so, else the
    /// call's `name` with the name the agent gives such a tool. What the call's title or any other text says decides
    /// nothing.
    pub(super) async fn is_mixdog_call(&mut self, call: &Value) -> bool {
        let Some(handed) = self.session.handed.clone() else { return false };
        let server_and_tool = |server: &str, tool: &str| {
            call.pointer(server)
                .and_then(Value::as_str)
                .map(|server| (server == crate::mcp::SERVER_NAME).then(|| call.pointer(tool).and_then(Value::as_str).unwrap_or_default().to_owned()))
        };
        let named = server_and_tool("/_meta/mcp/server", "/_meta/mcp/tool").or_else(|| server_and_tool("/rawInput/ServerName", "/rawInput/ToolName"));
        let name = call.get("name").and_then(Value::as_str);
        let format = self.session.preset.quirks.mcp_tool_name.as_deref();
        let mcp_prefix = format!("mcp_{}_", crate::mcp::SERVER_NAME);
        let is_listed = |listed: &[String]| match &named {
            // The agent names the server: that name alone decides (accepting both bare and `mcp_mixdog_`-prefixed names).
            Some(tool) => tool.as_ref().is_some_and(|tool| {
                let bare = tool.strip_prefix(&mcp_prefix).unwrap_or(tool.as_str());
                listed.iter().any(|entry| entry == tool || entry == bare)
            }),
            None => match (name, format) {
                (Some(name), Some(format)) => listed.iter().any(|tool| format.replace("{server}", crate::mcp::SERVER_NAME).replace("{tool}", tool) == name),
                _ => false,
            },
        };
        // The server's listing is read only for a call that names the server: the agent's own tools cost no read.
        let names_server = match (&named, name, format) {
            (Some(tool), ..) => tool.is_some(),
            (None, Some(name), Some(format)) => {
                let server = format.replace("{server}", crate::mcp::SERVER_NAME);
                name.starts_with(server.split("{tool}").next().unwrap_or_default())
            }
            _ => false,
        };
        if !names_server {
            return false;
        }
        let current_digest = self.session.served_tools_digest();
        if self.tools_digest != current_digest {
            self.tools_digest = current_digest;
            self.listed = None;
        }
        if self.listed.as_deref().is_some_and(is_listed) {
            return true;
        }
        // The session's surface may have moved since it was last read: a name it does not hold is looked for once more.
        let definitions = tokio::select! {
            biased;
            () = self.context.cancel.cancelled() => return false,
            () = self.session.gone().cancelled() => return false,
            definitions = handed.tools.definitions(&handed.thread) => definitions,
        };
        let Ok(tools) = definitions else { return false };
        let listed: Vec<String> = tools.into_iter().map(|tool| tool.name).collect();
        let found = is_listed(&listed);
        self.listed = Some(listed);
        found
    }

    /// Opens the card of the agent's call of the Mixdog tool `name` with `arguments`: the assistant row that makes it,
    /// under the item of the text shown before it. Returns the call's id in the rows.
    pub(super) async fn open_handed(&mut self, name: &str, arguments: &Value) -> Result<String, RunError> {
        let (item, text) = self.text_before_call().await?;
        self.handed += 1;
        let id = self.context.call_ids.issue_handed(self.session, self.context.turn.as_str(), self.epoch);
        self.context.mark(|progress, now| progress.tool_call(Some(name), now));
        let surface = self.surface.clone();
        self.commit_assistant(surface.as_ref(), item, &text, vec![(id.clone(), name.to_owned(), arguments.clone())]).await?;
        Ok(id)
    }

    pub(super) async fn fit_answer(&mut self, name: &str, answer: &mut Value) {
        let max_bytes = self.session.preset.quirks.max_inline_text_bytes.filter(|b| *b > 0);
        let artifacts = self.context.calls.as_ref().and_then(|calls| calls.artifacts());
        crate::mcp::enforce_answer_runtime_budget(answer, name, self.batch_inline_chars, max_bytes, artifacts.as_deref()).await;
    }

    pub(super) fn send_fitted_answer(&mut self, answer_tx: tokio::sync::oneshot::Sender<Value>, name: &str, answer: Value) -> bool {
        let sent = answer_tx.send(answer).is_ok();
        if !sent {
            tracing::warn!("[acp] {} gave up its call of {} before it was answered; the call's row holds its answer", self.agent(), name);
        } else if !self.calls_open() {
            self.model_time.resume((self.context.now_ms)());
        }
        sent
    }

    /// Sends a plain tool call answer to the agent: once the last of its open calls is answered, the agent has the
    /// turn back.
    pub(super) async fn send_answer(&mut self, answer_tx: tokio::sync::oneshot::Sender<Value>, name: &str, arguments: &Value, mut answer: Value) -> bool {
        let budget_name = budget_tool_name(name, arguments);
        self.fit_answer(budget_name, &mut answer).await;
        let inline_chars = self.answer_batch_inline_chars(budget_name, &answer);
        let sent = self.send_fitted_answer(answer_tx, name, answer);
        if sent {
            self.batch_inline_chars = self.batch_inline_chars.saturating_add(inline_chars);
        }
        sent
    }

    /// A call the agent made of a Mixdog tool through the session's server: shown as that tool's call and run through
    /// Mixdog's pipeline as a task beside the turn's other work ([`Launch`]), so the agent's other calls run beside it
    /// and its reports and questions are taken meanwhile. A call of a tool the session's surface does not hold is
    /// refused, and the same call made again while it goes on is answered with its task: neither has a card, and
    /// neither runs.
    pub(super) fn active_pending_user_input_task(&mut self, handed: &Handover) -> Option<String> {
        let tasks = handed.tools.tasks();
        self.pending_user_input_tasks.retain(|task| tasks.get(task, &Scope::default()).is_some_and(|row| !row.is_terminal()));
        self.pending_user_input_tasks.first().cloned()
    }

    pub(super) async fn handed(&mut self, ask: ToolAsk) -> Result<(), RunError> {
        // The agent waits on the call from its receipt: the lookup of the tool and the commit of its row are the turn's.
        let received = (self.context.now_ms)();
        let Some(handed) = self.session.handed.clone() else {
            ask.refuse("This session hands out no tools.");
            return Ok(());
        };
        if let Some(task) = self.active_pending_user_input_task(&handed) {
            self.note_call_started_without_card();
            ask.refuse(&crate::mcp::pending_user_input_refusal(&task));
            return Ok(());
        }
        if let Some(ex) = self.session.excluded_tools().into_iter().find(|ex| ex.name == ask.name) {
            let why = format!("{} is excluded from this session because its schema is incompatible ({}).", ask.name, ex.reason);
            ask.refuse(&why);
            return Ok(());
        }
        // The agent is handed the session's surface as it is now, and nothing beyond it.
        let definitions = tokio::select! {
            biased;
            () = self.context.cancel.cancelled() => {
                ask.refuse("Cancelled");
                return Ok(());
            }
            () = self.session.gone().cancelled() => {
                ask.refuse("The agent's session ended before this call did.");
                return Ok(());
            }
            definitions = handed.tools.definitions(&handed.thread) => definitions,
        };
        match definitions {
            Ok(tools) => {
                let Some(tool) = tools.iter().find(|tool| tool.name == ask.name) else {
                    let why = format!("{} is not a tool of this session.", ask.name);
                    ask.refuse(&why);
                    return Ok(());
                };
                if let Err(reason) = crate::mcp::check_tool_schema_for_gemini(tool) {
                    let why = format!("{} is excluded from this session because its schema is incompatible ({reason}).", ask.name);
                    ask.refuse(&why);
                    return Ok(());
                }
            }
            Err(message) => {
                ask.refuse(&message);
                return Ok(());
            }
        }
        let due = Due::of(self.session.preset.quirks.mcp_call_deadline, ask.received);
        let running = |task: &str| handed.tools.tasks().get(task, &Scope::default()).is_some_and(|row| !row.is_terminal());
        if let Some(task) = self.session.kept_call(&ask.name, &ask.arguments, running) {
            self.model_time.mark(CallMark::ToolCall, received);
            let text = if is_user_input_tool(&ask.name, &ask.arguments) {
                crate::mcp::kept_again_user_input(budget_tool_name(&ask.name, &ask.arguments), &task)
            } else {
                crate::mcp::kept_again(&ask.name, &task)
            };
            let base = crate::mcp::result_text(text, false);
            self.send_answer(ask.answer, &ask.name, &ask.arguments, base).await;
            return Ok(());
        }
        let id = match self.open_handed(&ask.name, &ask.arguments).await {
            Ok(id) => id,
            Err(error) => {
                ask.refuse("The session stopped taking this turn's work; the call was not run.");
                return Err(error);
            }
        };
        let Some(calls) = self.context.calls.clone() else {
            let outcome = crate::mcp::unrun(&id, "This turn runs no Mixdog tools.");
            let stored = self.commit_result(rows::tool_message(new_item_id(), &outcome.message)).await;
            let budget_name = budget_tool_name(&ask.name, &ask.arguments);
            let answer =
                crate::mcp::rendered(&outcome, budget_name, image_output_for(self.session, self.context.fit.as_ref()), &crate::runs::NoAttachments, None).await;
            if stored.is_err() {
                let _ = ask.answer.send(answer);
                return stored;
            }
            self.send_answer(ask.answer, &ask.name, &ask.arguments, answer).await;
            return Ok(());
        };
        let launch = Launch {
            ask,
            id,
            handover: handed,
            calls,
            session: self.session.clone(),
            coordinate_space: computer_coordinate_space(self.session, &self.context.model),
            attachments: self.context.attachments.clone(),
            cwd: self.cwd.clone(),
            stop: self.stop.clone(),
            taken_over: self.taken_over.clone(),
            release: self.release.clone(),
            ended: self.launched.clone(),
            fit: self.context.fit.clone(),
            compaction_guard: self.context.compaction_guard.clone(),
        };
        if !self.calls_open() {
            self.seal_appended();
        }
        self.running += 1;
        self.model_time.mark(CallMark::ToolCall, received);
        self.show_mark(CallMark::ToolCall).await;
        self.launches.push(mixdog_rt::spawn("acp.handed-call", TaskClass::Work, mixdog_rt::carry_task_locals(launch.run(due))));
        Ok(())
    }

    /// A call of a Mixdog tool ended: store its result row and deliver its answer (with ready steers once no sibling
    /// calls remain in flight), or return the ask when this completion reaches a quiet mid-turn compaction point so
    /// the caller can send `session/cancel` before refusing the MCP answer.
    pub(super) async fn launch_ended(&mut self, finished: LaunchedResult) -> Result<Option<ToolAsk>, RunError> {
        self.running -= 1;
        // Only a plan's write ends with no answer for the agent.
        if finished.reply.is_none() {
            self.planning -= 1;
        }
        self.context.mark(|progress, now| progress.tool_call(None, now));
        let mut stored = self.commit_result(finished.row).await;
        if stored.is_ok() {
            if let Some((task, committed)) = finished.committed {
                self.pending_user_input_tasks.push(task);
                let _ = committed.send(());
            }
            for body in finished.skill_bodies {
                if let Err(err) = self.commit_result(rows::skill_body(new_item_id(), body)).await {
                    stored = Err(err);
                    break;
                }
            }
        }
        self.mark_after_call().await;
        let Some(reply) = finished.reply else {
            self.settle_observing_if_quiet();
            return stored.map(|()| None);
        };
        if stored.is_err() || reply.aborted {
            if reply.ask.answer.send(reply.answer).is_err() {
                tracing::warn!("[acp] {} gave up its call of {} before it was answered; the call's row holds its answer", self.agent(), reply.ask.name);
            }
            return stored.map(|()| None);
        }
        let mut answer = reply.answer;
        if self.is_quiet() {
            // If occupancy is already in the rollover zone before this answer, withhold the real answer instead of
            // shrinking it against zero remaining headroom.
            self.next_request_due(0);
            if matches!(self.mid_turn_compact, Some(MidTurnCompact::Trigger { .. })) {
                self.withhold(&reply.ask.name, &answer);
                return Ok(Some(reply.ask));
            }
        }
        let budget_name = budget_tool_name(&reply.ask.name, &reply.ask.arguments);
        self.fit_answer(budget_name, &mut answer).await;
        let handing = self.answer_tokens(&answer);
        self.next_request_due(handing);
        if self.is_quiet() && matches!(self.mid_turn_compact, Some(MidTurnCompact::Trigger { .. })) {
            self.withhold(&reply.ask.name, &answer);
            return Ok(Some(reply.ask));
        }
        let inline_chars = self.answer_batch_inline_chars(budget_name, &answer);
        let sent = self.send_fitted_answer(reply.ask.answer, &reply.ask.name, answer);
        if sent {
            self.appended += handing;
            self.note_tool_handed();
            self.batch_inline_chars = self.batch_inline_chars.saturating_add(inline_chars);
        }
        self.settle_observing_if_quiet();
        Ok(None)
    }

    pub(super) async fn join_launches(&mut self) {
        for launch in std::mem::take(&mut self.launches) {
            let _ = launch.await;
        }
    }

    /// Ends the calls of Mixdog tools still running as `end` tells them to (the turn's stop, or its release of them),
    /// stores their result rows on `surface`, and sends their answers.
    pub(super) async fn launches_ended(
        &mut self,
        surface: &dyn TurnSurface,
        end: &CancellationToken,
        rows: &mut tokio::sync::mpsc::UnboundedReceiver<LaunchedResult>,
    ) {
        if self.context.calls.as_ref().is_some_and(|calls| calls.taken_over()) {
            self.taken_over.cancel();
        }
        end.cancel();
        self.join_launches().await;
        while let Ok(finished) = rows.try_recv() {
            self.running = self.running.saturating_sub(1);
            self.result_told(finished.row.body.get("uiDiff").and_then(Value::as_str).map(str::to_owned));
            if surface.commit(finished.row).await.is_ok()
                && let Some((_, committed)) = finished.committed
            {
                let _ = committed.send(());
            }
            for body in finished.skill_bodies {
                let _ = surface.commit(rows::skill_body(new_item_id(), body)).await;
            }
            match finished.reply {
                Some(reply) => {
                    let _ = reply.ask.answer.send(reply.answer);
                }
                None => self.planning = self.planning.saturating_sub(1),
            }
        }
    }

    /// One launched call's end, as [`Reply::launch_ended`] takes it; a call it hands back is refused as compacted, the
    /// rollover it waited for begun.
    pub(super) async fn settle_launched(&mut self, row: LaunchedResult) -> Result<(), RunError> {
        if let Some(ask) = Box::pin(self.launch_ended(row)).await? {
            if let Some(MidTurnCompact::Trigger { due, effective_window }) = self.mid_turn_compact {
                self.cancel_for_rollover(due, effective_window);
            }
            ask.refuse(COMPACTED);
        }
        Ok(())
    }
}
