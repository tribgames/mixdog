//! The agent's own tool calls and plans as its updates report them, and the close of what the turn left open.

use super::*;

pub(super) const MAX_PLAN_ITEMS: usize = mixdog_tools::state::todo::MAX_MIRRORED_ITEMS;

pub(super) const MAX_PLAN_ITEM_CHARS: usize = 200;

/// Clamps and normalizes ACP `plan` items to `mixdog-tools`'s `todo` limits (at most 50 unique non-empty one-line
/// steps, each at most 200 Unicode scalar characters) so mirroring a large/verbose agent plan never fails `todo set`.
pub(super) fn sanitize_plan(arguments: Value) -> (Value, String, bool) {
    let raw_items = arguments.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut seen = HashSet::new();
    let mut items = Vec::with_capacity(raw_items.len().min(MAX_PLAN_ITEMS));
    let mut lines = Vec::with_capacity(raw_items.len().min(MAX_PLAN_ITEMS));
    for item in raw_items {
        if items.len() >= MAX_PLAN_ITEMS {
            break;
        }
        let Some(raw_content) = item.get("content").and_then(Value::as_str) else { continue };
        let collapsed = raw_content.split_whitespace().collect::<Vec<_>>().join(" ");
        if collapsed.is_empty() {
            continue;
        }
        let content = if collapsed.chars().count() > MAX_PLAN_ITEM_CHARS {
            let mut out: String = collapsed.chars().take(MAX_PLAN_ITEM_CHARS - 1).collect();
            out.push('…');
            out
        } else {
            collapsed
        };
        if !seen.insert(content.clone()) {
            continue;
        }
        let status = match item.get("status").and_then(Value::as_str) {
            Some("in_progress") => "in_progress",
            Some("completed") => "completed",
            Some("abandoned") => "abandoned",
            _ => "pending",
        };
        let mark = match status {
            "completed" => "[x]",
            "in_progress" => "[>]",
            "abandoned" => "[-]",
            _ => "[ ]",
        };
        lines.push(format!("{mark} {content}"));
        items.push(json!({ "content": content, "status": status }));
    }
    let is_empty = items.is_empty();
    (json!({ "op": "set", "items": items }), lines.join("\n"), is_empty)
}

pub(super) async fn clear_handed_todo(calls: &HandedCalls, id: &str, tool_name: &str) -> String {
    let view =
        calls.call_by(ToolCall { id: format!("{id}.view"), name: tool_name.to_owned(), arguments: json!({ "op": "view" }), native_type: None }, None).await;
    if view.failed {
        return "todo: empty".to_owned();
    }
    let rendered = view.message.text();
    if rendered.trim() == "todo: empty" {
        return "todo: empty".to_owned();
    }
    let count = rendered
        .lines()
        .filter(|line| {
            let trimmed = line.trim_start();
            trimmed.chars().next().is_some_and(|c| c.is_ascii_digit()) && trimmed.contains(". [")
        })
        .count()
        .min(MAX_PLAN_ITEMS);
    for step in 0..count {
        let rm = calls
            .call_by(
                ToolCall { id: format!("{id}.rm.{step}"), name: tool_name.to_owned(), arguments: json!({ "op": "rm", "index": 1 }), native_type: None },
                None,
            )
            .await;
        if rm.failed {
            break;
        }
    }
    "todo: empty".to_owned()
}

impl Reply<'_> {
    /// The result of a call an earlier turn made, which that turn closed as still running: an item of its own that
    /// names the earlier call, so no call id is in two turns.
    pub(super) async fn late_result(&mut self, agent_id: &str, mut earlier: Background) -> Result<(), RunError> {
        self.end_reasoning().await?;
        let surface = self.surface.clone();
        self.end_text(surface.as_ref()).await?;
        let id = self.context.call_ids.issue(self.session, agent_id, self.context.turn.as_str(), self.epoch);
        self.late += 1;
        let (name, arguments) = earlier.tool.late_card(self.cards(), &earlier.id);
        let opened_as_media = name == "media";
        let embed = opened_as_media && earlier.tool.status != "failed";
        let pictures = if embed { earlier.tool.pictures() } else { Vec::new() };
        let prompt_aspect = if embed { earlier.tool.picture_request() } else { (String::new(), None) };
        if embed {
            earlier.tool.drop_pictures();
        }
        self.commit_assistant(surface.as_ref(), new_item_id(), "", vec![(id.clone(), name, arguments)]).await?;
        let (prompt, aspect) = prompt_aspect;
        let (result_text, rest) = self.picture_result_or(agent_id, pictures, &prompt, aspect.as_deref(), earlier.tool.result_text()).await;
        let diff = earlier.tool.diff(&self.differ);
        let is_edit = earlier.tool.status != "failed"
            && !mixdog_agent::limits::is_dry_run_args(&earlier.tool.input)
            && (diff.as_deref().is_some_and(|d| !d.trim().is_empty()) || matches!(earlier.tool.kind.as_str(), "edit" | "delete" | "move"));
        if is_edit {
            self.context.compaction_guard.record_progress();
        }
        self.commit_result(rows::tool_result(new_item_id(), &id, result_text, earlier.tool.status == "failed", diff)).await?;
        self.show_late_pictures(agent_id, rest, &prompt, aspect.as_deref()).await?;
        if !embed {
            self.show_pictures_of(agent_id, &earlier.tool).await?;
        }
        Ok(())
    }

    /// The item and text of the assistant row a new call is made under: the text shown before it, settled, or a new item.
    pub(super) async fn text_before_call(&mut self) -> Result<(ItemId, String), RunError> {
        self.end_reasoning().await?;
        self.blank.clear();
        self.standalone_text_pending = false;
        self.text_attached_to_call = false;
        match self.text.take() {
            Some((item, text)) => {
                self.surface.text_settled(item.clone()).await?;
                Ok((item, text))
            }
            None => Ok((new_item_id(), String::new())),
        }
    }

    /// The call's state after `update`; a call first heard of gets its card: the assistant row that makes it,
    /// under the item of the text shown before it. `None` for an update of no call of this turn.
    pub(super) async fn call(&mut self, update: &Value) -> Result<Option<String>, RunError> {
        let Some(agent_id) = update.get("toolCallId").and_then(Value::as_str).map(str::to_owned) else { return Ok(None) };
        self.context.mark(|progress, now| progress.stream_delta(StreamKind::Tool, now));
        if self.reports.contains(&agent_id) {
            return Ok(None);
        }
        if !self.calls.contains_key(&agent_id) && self.is_mixdog_call(update).await {
            self.reports.insert(agent_id);
            self.note_call_started_without_card();
            return Ok(None);
        }
        self.call_card(update).await
    }

    /// [`Self::call`] for a call that is shown as the agent's own, whatever it is a call of.
    pub(super) async fn call_card(&mut self, update: &Value) -> Result<Option<String>, RunError> {
        let Some(agent_id) = update.get("toolCallId").and_then(Value::as_str).map(str::to_owned) else { return Ok(None) };
        if let Some(call) = self.calls.get_mut(&agent_id) {
            // A call whose result row is stored has a later report that changes its result shown as a result of its own.
            let shown = call.closed.then(|| (call.tool.status.clone(), call.tool.result_text(), call.tool.diff(&self.differ)));
            call.tool.merge(update);
            if let Some(shown) = shown {
                if shown != (call.tool.status.clone(), call.tool.result_text(), call.tool.diff(&self.differ)) {
                    self.result_updated(&agent_id).await?;
                } else {
                    self.show_pictures(&agent_id).await?;
                }
                return Ok(Some(agent_id));
            }
        } else if let Some(ended) = self.session.background_update(&agent_id, update) {
            if ended && let Some(earlier) = self.session.background_shown(&agent_id) {
                self.late_result(&agent_id, earlier).await?;
            }
            return Ok(None);
        } else {
            let mut tool = AgentTool { id: agent_id.clone(), ..AgentTool::default() };
            tool.merge(update);
            let (item, text) = self.text_before_call().await?;
            let id = self.context.call_ids.issue(self.session, &agent_id, self.context.turn.as_str(), self.epoch);
            let (name, arguments) = tool.card(self.cards());
            let opened_as_media = name == "media";
            self.context.mark(|progress, now| progress.tool_call(Some(&name), now));
            // The call is the turn's once its row is stored, and from then on the turn's end gives it a result: a row
            // the session did not take leaves no call to close, so no result is written for a call that is not there.
            let surface = self.surface.clone();
            self.commit_assistant(surface.as_ref(), item, &text, vec![(id.clone(), name, arguments)]).await?;
            self.mark(CallMark::ToolCall).await;
            if !self.calls_open() {
                self.batch_opened();
            }
            self.order.push(agent_id.clone());
            self.calls.insert(agent_id.clone(), Call { id, tool, closed: false, opened_as_media, edit_credited: false });
            self.note_mid_turn_tool_activity();
        }
        let ended = self.calls.get(&agent_id).is_some_and(|call| !call.closed && call.tool.ended());
        if ended {
            let surface = self.surface.clone();
            self.close_call(surface.as_ref(), &agent_id, None).await?;
            self.show_pictures(&agent_id).await?;
            self.mark_after_call().await;
            // The agent ran the call itself: it holds the call's result as it tells of its end.
            self.note_tool_handed();
            if !self.calls_open() {
                self.model_time.resume((self.context.now_ms)());
            }
            self.settle_observing_if_quiet();
        }
        Ok(Some(agent_id))
    }

    /// The result of the call `agent_id` changed after its result row was stored: an item of its own that names the call
    /// shows the new result, as a call has one result row.
    pub(super) async fn result_updated(&mut self, agent_id: &str) -> Result<(), RunError> {
        self.end_reasoning().await?;
        let surface = self.surface.clone();
        self.end_text(surface.as_ref()).await?;
        let cards = self.cards().to_owned();
        let (earlier, tool, name, arguments, pictures, prompt_aspect, diff, newly_credited_diff) = {
            let Some(call) = self.calls.get_mut(agent_id) else { return Ok(()) };
            let (name, arguments) = call.tool.late_card(&cards, &call.id);
            let embed = name == "media" && call.tool.status != "failed";
            let pictures = if embed { call.tool.pictures() } else { Vec::new() };
            let prompt_aspect = if embed { call.tool.picture_request() } else { (String::new(), None) };
            if embed {
                call.tool.drop_pictures();
            }
            let diff = call.tool.diff(&self.differ);
            let newly_credited_diff = !call.edit_credited
                && call.tool.status != "failed"
                && !mixdog_agent::limits::is_dry_run_args(&call.tool.input)
                && diff.as_deref().is_some_and(|d| !d.trim().is_empty());
            if newly_credited_diff {
                call.edit_credited = true;
            }
            (call.id.clone(), call.tool.clone(), name, arguments, pictures, prompt_aspect, diff, newly_credited_diff)
        };
        if newly_credited_diff {
            self.context.compaction_guard.record_progress();
        }
        self.late += 1;
        let id = self.context.call_ids.issue_update(self.session, &earlier, self.late);
        self.commit_assistant(surface.as_ref(), new_item_id(), "", vec![(id.clone(), name, arguments)]).await?;
        let (prompt, aspect) = prompt_aspect;
        let (result_text, rest) = self.picture_result_or(agent_id, pictures, &prompt, aspect.as_deref(), tool.result_text()).await;
        self.commit_result(rows::tool_result(new_item_id(), &id, result_text, tool.status == "failed", diff)).await?;
        self.show_late_pictures(agent_id, rest, &prompt, aspect.as_deref()).await?;
        self.show_pictures(agent_id).await
    }

    /// Stores the result row of a call whose assistant row is stored. A stop of the turn that lands while the row is on
    /// its way refuses it on the turn's own surface; the surface that outlives the turn's token takes it then, so a
    /// stored call is never left without its result.
    pub(super) async fn commit_result(&self, row: ItemCommit) -> Result<(), RunError> {
        if row.visible {
            self.mark_output();
        }
        self.result_told(row.body.get("uiDiff").and_then(Value::as_str).map(str::to_owned));
        if self.context.cancel.is_cancelled() {
            return self.surface.closing().commit(row).await;
        }
        match self.surface.commit(row.clone()).await {
            Err(_) if self.context.cancel.is_cancelled() => self.surface.closing().commit(row).await,
            committed => committed,
        }
    }

    /// Commits the call's tool row: its own result, or `instead` for a call the turn ends before the agent did.
    pub(super) async fn close_call(&mut self, surface: &dyn TurnSurface, agent_id: &str, instead: Option<(&str, bool)>) -> Result<(), RunError> {
        let (call_id, failed, pictures, prompt_aspect, fallback_text, diff, is_edit) = {
            let Some(call) = self.calls.get_mut(agent_id) else { return Ok(()) };
            // Embed `picture_result` directly on this call only when its assistant card was opened as `media`;
            // otherwise let `show_pictures` emit a standalone `media` artifact card once.
            let embed_media = instead.is_none() && call.opened_as_media && call.tool.status != "failed";
            let pictures = if embed_media { call.tool.pictures() } else { Vec::new() };
            let prompt_aspect = if embed_media { call.tool.picture_request() } else { (String::new(), None) };
            if embed_media {
                call.tool.drop_pictures();
            }
            let (text, failed) = match instead {
                Some((text, failed)) => (text.to_owned(), failed),
                None => (call.tool.result_text(), call.tool.status == "failed"),
            };
            let diff = call.tool.diff(&self.differ);
            let is_edit = instead.is_none()
                && !failed
                && !mixdog_agent::limits::is_dry_run_args(&call.tool.input)
                && (diff.as_deref().is_some_and(|d| !d.trim().is_empty()) || matches!(call.tool.kind.as_str(), "edit" | "delete" | "move"));
            if is_edit {
                call.edit_credited = true;
            }
            (call.id.clone(), failed, pictures, prompt_aspect, text, diff, is_edit)
        };
        if is_edit {
            self.context.compaction_guard.record_progress();
        }
        let (prompt, aspect) = prompt_aspect;
        let (result, rest) = self.picture_result_or(agent_id, pictures, &prompt, aspect.as_deref(), fallback_text).await;
        let row = rows::tool_result(new_item_id(), &call_id, result, failed, diff.clone());
        self.result_told(diff);
        surface.commit(row).await?;
        if let Some(call) = self.calls.get_mut(agent_id) {
            call.closed = true;
        }
        self.show_late_pictures(agent_id, rest, &prompt, aspect.as_deref()).await
    }

    pub(super) async fn plan(&mut self, update: &Value) -> Result<(), RunError> {
        self.end_reasoning().await?;
        let surface = self.surface.clone();
        self.end_text(surface.as_ref()).await?;
        let id = self.context.call_ids.issue_plan(self.session, self.context.turn.as_str(), self.epoch);
        let (raw_arguments, _) = rows::plan(update);
        let (arguments, text, is_empty) = sanitize_plan(raw_arguments);
        let name = crate::mcp::STEP_LIST_TOOL;
        self.commit_assistant(surface.as_ref(), new_item_id(), "", vec![(id.clone(), name.to_owned(), arguments.clone())]).await?;
        // The session has one step list, the one its `todo` tool keeps: where the agent is handed that tool, its own
        // plan is written into the same list by the same call, launched beside the turn's other work so it never
        // stalls the turn loop. A session that hands no tools shows the plan as the call's card only.
        match self.context.calls.clone() {
            Some(calls) if !is_empty => {
                let call = ToolCall { id: id.clone(), name: name.to_owned(), arguments, native_type: None };
                let gone = self.session.gone().clone();
                let stop = self.stop.clone();
                let ended = self.launched.clone();
                // The plan is the agent's notice, not a call it waits on: its write takes nothing of the agent's time.
                self.running += 1;
                self.planning += 1;
                self.show_mark(CallMark::ToolCall).await;
                self.launches.push(mixdog_rt::spawn(
                    "acp.handed-plan",
                    TaskClass::Work,
                    mixdog_rt::carry_task_locals(async move {
                        let outcome = tokio::select! {
                            biased;
                            outcome = calls.mirror_plan(call) => Some(outcome),
                            () = gone.cancelled() => None,
                            () = stop.cancelled() => None,
                        };
                        let row = match outcome {
                            Some(written) => rows::tool_message(new_item_id(), &written.message),
                            None => rows::tool_result(new_item_id(), &id, text, false, None),
                        };
                        let _ = ended.send(LaunchedResult { row, skill_bodies: Vec::new(), committed: None, reply: None });
                    }),
                ));
                Ok(())
            }
            Some(calls) => {
                let gone = self.session.gone().clone();
                let stop = self.stop.clone();
                let ended = self.launched.clone();
                self.running += 1;
                self.planning += 1;
                self.show_mark(CallMark::ToolCall).await;
                self.launches.push(mixdog_rt::spawn(
                    "acp.handed-plan",
                    TaskClass::Work,
                    mixdog_rt::carry_task_locals(async move {
                        let cleared = tokio::select! {
                            biased;
                            cleared = clear_handed_todo(&calls, &id, name) => Some(cleared),
                            () = gone.cancelled() => None,
                            () = stop.cancelled() => None,
                        };
                        let result_text = cleared.unwrap_or(text);
                        let row = rows::tool_result(new_item_id(), &id, result_text, false, None);
                        let _ = ended.send(LaunchedResult { row, skill_bodies: Vec::new(), committed: None, reply: None });
                    }),
                ));
                Ok(())
            }
            None => self.commit_result(rows::tool_result(new_item_id(), &id, text, false, None)).await,
        }
    }

    pub(super) async fn update(&mut self, update: &Value, report: Option<(u64, ContextUse)>, is_live: bool) -> Result<(), RunError> {
        let kind = update.get("sessionUpdate").and_then(Value::as_str).unwrap_or_default();
        let chunk = || update.pointer("/content/text").and_then(Value::as_str).filter(|text| !text.is_empty());
        match kind {
            "agent_message_chunk" => match chunk() {
                Some(text) => {
                    let (released, shown) = notice::message(&mut self.held, &self.session.preset.quirks, text);
                    if let Some(released) = released {
                        self.text(&released).await?;
                    }
                    if shown { self.text(text).await } else { Ok(()) }
                }
                None => {
                    let Some(content) = update.get("content").filter(|c| c.get("type").and_then(Value::as_str) != Some("text")) else {
                        return Ok(());
                    };
                    if !self.went_on(update).await? {
                        return Ok(());
                    }
                    self.content_chunk(Some(content)).await
                }
            },
            "agent_thought_chunk" => {
                if !self.went_on(update).await? {
                    return Ok(());
                }
                match notice::thought(update) {
                    Some(text) => self.thought(&text).await,
                    None => Ok(()),
                }
            }
            "tool_call" | "tool_call_update" => {
                self.went_on(update).await?;
                self.call(update).await.map(drop)
            }
            "plan" => {
                self.went_on(update).await?;
                self.plan(update).await
            }
            "usage_update" => self.context_reported(update, report, is_live).await,
            _ => Ok(()),
        }
    }

    /// Surfaces a one-time notice per session for any tools excluded by `Rule::Gemini` schema repair on this session's MCP server.
    pub(super) async fn report_tool_exclusions(&mut self) {
        let fresh = self.session.take_unwarned_exclusions();
        if fresh.is_empty() {
            return;
        }
        let summary = fresh.iter().map(|(name, reason)| format!("{name} ({reason})")).collect::<Vec<_>>().join(", ");
        let tools = fresh.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>().join(", ");
        let payload = mixdog_agent::env::NoticePayload::new("acp-tools-excluded")
            .param("agent", self.session.preset.label.as_str())
            .param("tools", tools)
            .param("count", fresh.len().to_string())
            .detail(summary.as_str());
        let _ = self.surface.coded_notice(format!("Excluded incompatible tool(s) from {}: {summary}.", self.session.preset.label), true, payload).await;
    }

    /// Closes what the reply left open on `surface`; `open_calls` is the result a call still running gets. The
    /// calls it closed that way are returned by the agent's id of each. Every close step is attempted even after an
    /// earlier write failure, and the first error (if any) is returned so normal completion can fail honestly instead
    /// of silently dropping the terminal reply.
    pub(super) async fn close(&mut self, surface: &dyn TurnSurface, open_calls: (&str, bool), text: TextClose) -> Result<Vec<(String, Background)>, RunError> {
        let mut first_err: Option<RunError> = None;
        if let Some((item, text)) = self.reasoning.take()
            && let Err(err) = surface.reasoning_completed(item, text).await
            && first_err.is_none()
        {
            first_err = Some(err);
        }
        let open: Vec<String> = self.order.iter().filter(|id| self.calls.get(*id).is_some_and(|call| !call.closed)).cloned().collect();
        for id in &open {
            if let Err(err) = self.close_call(surface, id, Some(open_calls)).await
                && first_err.is_none()
            {
                first_err = Some(err);
            }
        }
        let text_mode = if first_err.is_some() { TextClose::Plain } else { text };
        if let Err(err) = self.end_text_close(surface, text_mode).await
            && first_err.is_none()
        {
            first_err = Some(err);
        }
        let background =
            open.into_iter().filter_map(|agent_id| self.calls.remove(&agent_id).map(|call| (agent_id, Background { id: call.id, tool: call.tool }))).collect();
        match first_err {
            Some(err) => Err(err),
            None => Ok(background),
        }
    }
}
