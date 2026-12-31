//! The conversation a session holds from before an outside agent's turn: what the agent is told, and its compaction.

use super::*;

/// Whether a summary of the turn is stored; held from before one is handed to the store until the turn has taken it.
#[allow(clippy::disallowed_types, reason = "held over one save on purpose: the turn's end waits for what came of it")]
pub(super) type SummaryStored = tokio::sync::Mutex<bool>;

/// The conversation a session holds from before a turn, for an agent that starts without it.
pub struct History {
    pub(super) port: RunPort,
    /// Live reader of the session's model context (all rows since last compaction except `turn_input.0`).
    pub(super) context: mixdog_core_session::session::run::ModelContext,
    pub(super) rows: Vec<(ItemId, Value)>,
    /// Set when reading the live model context failed while preparing a continuation round's history.
    pub(super) rows_error: Option<String>,
    pub(super) input: (ItemId, Value),
    /// The turn's original input row whose id `ModelContext::read` excludes; kept separate from `input` on continuation rounds.
    pub(super) turn_input: (ItemId, Value),
    /// Hidden rows committed right after `input` before handoff (e.g. sourced preloaded skill bodies) that must be
    /// preserved in a fresh-session compaction replacement for replay and future skill-update detection.
    pub(super) after_input: Vec<(ItemId, Value)>,
    /// The model context as a run of the loop left it when a route hop handed the turn to the agent, the turn's input in
    /// its place: what the loop did of the turn, which the agent is told with the rest. Empty for a turn the agent runs
    /// from its start, or one the loop added nothing to.
    pub(super) taken_over: Vec<(ItemId, Value)>,
    /// How many rows the session's model context holds ahead of the turn's input: the rows before the turn, or the
    /// summary a compaction of this turn stored in their place.
    pub(super) held: Arc<std::sync::atomic::AtomicUsize>,
    /// When the session's context was last compacted, by its header.
    pub(super) compacted_at: Option<f64>,
    pub(super) budget_tokens: u64,
    pub(super) compact_settings: Option<mixdog_agent::boundary::CompactSettings>,
    pub(super) is_continuation: bool,
    pub(super) clock: Arc<dyn Clock>,
    /// The session's reading of the agent's context and the trigger it reached, when it reached it.
    pub(super) due: Option<(u64, u64)>,
    /// Set once automatic compaction fails in this turn so continuation rounds of the same turn do not storm.
    pub(super) compaction_failed: Arc<std::sync::atomic::AtomicBool>,
    pub(super) compacted: Arc<SummaryStored>,
    /// The session's prompt is rebuilt after a compaction: the turn's input goes on without its settings notice.
    pub(super) prompt_rebuilt: bool,
    /// Where the prompt fold a stored summary owes is taken, as a run of the loop takes its compaction's.
    pub(super) fold: Arc<dyn mixdog_agent::env::McpCatalog>,
    /// The system messages of the session's prompt as the fold of the last summary this history stored left them,
    /// or the error if rebuilding the prompt/tools after storing the compaction failed.
    pub(super) rebuilt: Mutex<Result<Option<Vec<AgentMessage>>, String>>,
    /// The turn's calls, which take the tools a fold leaves.
    pub(super) calls: Arc<HandedCalls>,
    /// The session's folder as it stands now.
    pub(super) live_cwd: Option<mixdog_agent::tools::LiveCwd>,
}

/// The turn's `input` as a compaction that rebuilds the prompt keeps it: without its settings notice. The runtime's text comes out
/// where the input has it, with what a round added around it.
pub(super) fn without_settings_notice(mut input: Value) -> Value {
    let Some(suffix) = input.pointer("/meta/runtimeUserContext/suffix").and_then(Value::as_str).filter(|suffix| !suffix.is_empty()).map(str::to_owned) else {
        return input;
    };
    let kept = mixdog_agent::compact::fresh::without_settings_notice(&suffix);
    if kept == suffix {
        return input;
    }
    let drop_from = |text: &mut Value| {
        let Some(at) = text.as_str().and_then(|text| text.rfind(&suffix)) else { return false };
        let whole = text.as_str().unwrap_or_default();
        *text = Value::String(format!("{}{kept}{}", &whole[..at], &whole[at + suffix.len()..]));
        true
    };
    match &mut input["content"] {
        Value::Array(parts) => {
            let at = parts.iter_mut().rposition(|part| part.get_mut("text").is_some_and(drop_from));
            if let Some(at) = at.filter(|at| parts[*at]["text"] == "" && parts.len() > 1) {
                parts.remove(at);
            }
        }
        content => {
            drop_from(content);
        }
    }
    input["meta"]["runtimeUserContext"]["suffix"] = json!(kept);
    input
}

/// The reading and the trigger of a context that reached the session's compaction trigger: the pressure a provider's
/// session reads before a request is the prompt its provider last measured, and an agent's is what the agent last
/// reported it holds.
pub(super) fn due(policy: Option<&mixdog_agent::boundary::CompactPolicy>, context_tokens: Option<u64>) -> Option<(u64, u64)> {
    let (policy, used) = policy.zip(context_tokens)?;
    let trigger = policy.trigger_tokens.max(1);
    (used >= trigger).then_some((used, trigger))
}

fn header_positive_u64(header: &Header, key: &str) -> Option<u64> {
    let n = header.get(key).and_then(Value::as_f64)?.floor();
    (n.is_finite() && n >= 1.0).then_some(n as u64)
}

pub(super) fn header_compacted_at(header: &Header) -> Option<f64> {
    header.get("compaction")?.get("lastCompactAt")?.as_f64()
}

pub(super) fn header_context_tokens(header: &Header) -> Option<u64> {
    if header.get("lastContextTokensStaleAfterCompact") == Some(&Value::Bool(true)) {
        return None;
    }
    header_positive_u64(header, "lastContextTokens")
}

fn resolve_policy_for_window(
    settings: Option<&mixdog_agent::boundary::CompactSettings>,
    effective_window: Option<u64>,
) -> Option<mixdog_agent::boundary::CompactPolicy> {
    let mut settings = settings?.clone();
    if let Some(window) = effective_window.filter(|window| *window > 0) {
        settings.context_window = Some(window);
        if let Some(boundary) = settings.explicit_boundary.as_mut() {
            *boundary = (*boundary).min(window);
        }
    }
    mixdog_agent::boundary::CompactPolicy::resolve(&settings).filter(|policy| policy.boundary_tokens > 0)
}

pub(super) fn header_window_policy(
    settings: Option<&mixdog_agent::boundary::CompactSettings>,
    header: &Header,
) -> Option<mixdog_agent::boundary::CompactPolicy> {
    let mut settings = settings?.clone();
    if let Some(window) = header_positive_u64(header, "contextWindow") {
        settings.context_window = Some(window);
    }
    if let Some(boundary) = header_positive_u64(header, "compactBoundaryTokens") {
        settings.explicit_boundary = Some(boundary);
    }
    if let Some(limit) = header_positive_u64(header, "autoCompactTokenLimit") {
        settings.auto_limit = Some(limit);
    }
    mixdog_agent::boundary::CompactPolicy::resolve(&settings).filter(|policy| policy.boundary_tokens > 0)
}

impl History {
    /// A row produced by a model or tool in an earlier turn, excluding synthetic context acks.
    fn is_reply(row: &Value) -> bool {
        match row.get("role").and_then(Value::as_str) {
            Some("assistant") => row.pointer("/meta/source").and_then(Value::as_str) != Some("context-ack"),
            Some("tool") => true,
            _ => false,
        }
    }

    /// A user row of a turn that failed with no reply recorded after it.
    fn is_unanswered_failed_user(rows: &[&Value], index: usize) -> bool {
        let row = rows[index];
        row.get("role").and_then(Value::as_str) == Some("user")
            && row.pointer("/meta/transcript/completion/status").and_then(Value::as_str) == Some("failed")
            && !rows[index + 1..].iter().any(|later| Self::is_reply(later))
    }

    fn effective_rows(&self) -> std::borrow::Cow<'_, [(ItemId, Value)]> {
        if !self.taken_over.is_empty() {
            std::borrow::Cow::Borrowed(&self.taken_over)
        } else if self.is_continuation {
            std::borrow::Cow::Owned(self.splice_turn_input(&self.rows))
        } else {
            std::borrow::Cow::Borrowed(&self.rows)
        }
    }

    /// The session holds a conversation from before the turn, or a run of the loop left part of the turn done.
    pub fn holds_conversation(&self) -> bool {
        if self.rows_error.is_some() {
            return false;
        }
        if !self.taken_over.is_empty() {
            return true;
        }
        use mixdog_core_ports::ports::route::is_summary_anchor;
        use mixdog_core_session::session::route_session::has_user_conversation;
        let rows = self.effective_rows();
        let user = rows.iter().any(|(_, row)| has_user_conversation(std::slice::from_ref(row)));
        let reply = rows.iter().any(|(_, row)| Self::is_reply(row) || is_summary_anchor(row));
        user && reply
    }

    /// The rows the agent is told: the conversation before the turn, or all a run of the loop left of it.
    fn told_rows(&self) -> &[(ItemId, Value)] {
        if self.taken_over.is_empty() { &self.rows } else { &self.taken_over }
    }

    /// The summary an earlier compaction left standing for the conversation, handed over as it stands; none once a run
    /// of the loop did part of the turn, which a summary is made of.
    fn standing(&self) -> Option<Result<mixdog_agent::compact::fresh::Handoff, String>> {
        if self.rows_error.is_some() || !self.taken_over.is_empty() {
            return None;
        }
        let rows = self.effective_rows();
        Self::standing_summary(&rows.iter().map(|(_, row)| row).collect::<Vec<_>>(), self.compacted_at)
    }

    /// The summary an earlier compaction left in `rows`, where they hold nothing the user said since: the structured
    /// handoff an agent is handed as it stands. `None` for rows that hold a conversation, or no summary. A request the
    /// compaction of `compacted_at` kept beside its summary was said before it, and is part of what it left.
    pub(super) fn standing_summary(rows: &[&Value], compacted_at: Option<f64>) -> Option<Result<mixdog_agent::compact::fresh::Handoff, String>> {
        use mixdog_core_ports::ports::route::is_summary_anchor;
        use mixdog_core_session::session::route_session::has_user_conversation;
        let summarized = rows.iter().any(|row| is_summary_anchor(row));
        let kept =
            |row: &Value| row.pointer("/meta/transcript/at").and_then(Value::as_f64).zip(compacted_at).is_some_and(|(said, compacted)| said <= compacted);
        let conversation = rows
            .iter()
            .enumerate()
            .any(|(i, row)| !Self::is_unanswered_failed_user(rows, i) && !kept(row) && has_user_conversation(std::slice::from_ref(*row)));
        (summarized && !conversation).then(|| {
            Self::handoff_of(
                rows.iter()
                    .enumerate()
                    .filter(|&(i, row)| row.get("role").and_then(Value::as_str) != Some("system") && !Self::is_unanswered_failed_user(rows, i))
                    .map(|(_, row)| *row),
            )
        })
    }

    /// Decodes `rows` into a structured [`mixdog_agent::compact::fresh::Handoff`] so archive-pointer
    /// filtering happens by message structure once the target ACP session's reachability is known.
    fn handoff_of<'a>(rows: impl IntoIterator<Item = &'a Value>) -> Result<mixdog_agent::compact::fresh::Handoff, String> {
        let mut decoded = Vec::new();
        for row in rows {
            let message = message_of(row).map_err(|error| format!("the summary holds a row this build cannot read: {error}"))?;
            decoded.push(message);
        }
        Ok(mixdog_agent::compact::fresh::Handoff::from_messages(decoded))
    }

    /// `rows` as the text an agent reads: each row that says something or calls a tool, under who said it.
    #[cfg(test)]
    pub(super) fn told<'a>(rows: impl IntoIterator<Item = &'a Value>) -> Result<String, String> {
        Self::handoff_of(rows).map(|handoff| handoff.render_body(true))
    }

    /// Summarizes the conversation with the session's own compactor, makes the result the session's stored context, and
    /// returns it as a structured handoff for the agent: what a run of the loop did of the turn before a route hop
    /// handed it over is in it. A context that holds only the summary of an earlier compaction is handed over as it
    /// stands; `None` for a session with neither. A summary that cannot be made, or stored, is the error.
    pub async fn hand_over(&self) -> Result<Option<mixdog_agent::compact::fresh::Handoff>, String> {
        if let Some(error) = &self.rows_error {
            return Err(error.clone());
        }
        if let Some(summary) = self.standing() {
            return summary.map(Some);
        }
        if !self.holds_conversation() {
            return Ok(None);
        }
        if self.is_continuation {
            let live = self.splice_turn_input(&self.rows);
            return self.compact_live_rows(&live, self.budget_tokens).await;
        }
        let summary = self.summarize(true).await?;
        Ok(Some(self.with_compaction_reminder(summary).await))
    }

    /// Whether [`Self::hand_over`] has a summary to make: a conversation with no earlier summary standing for it.
    pub fn hand_over_summarizes(&self) -> bool {
        self.rows_error.is_none() && self.standing().is_none() && self.holds_conversation()
    }

    /// Whether the session holds a standing stored summary that has not yet received any post-compaction reply,
    /// so a stale `AGENT_SESSION` header must never skip it by reopening an older pre-compaction session.
    pub fn has_undelivered_summary(&self) -> bool {
        if self.rows_error.is_some() || !self.taken_over.is_empty() {
            return false;
        }
        let effective = self.effective_rows();
        let rows: Vec<&Value> = effective.iter().map(|(_, row)| row).collect();
        let Some(anchor_pos) = rows.iter().rposition(|row| mixdog_core_ports::ports::route::is_summary_anchor(row)) else {
            return false;
        };
        let kept =
            |row: &Value| row.pointer("/meta/transcript/at").and_then(Value::as_f64).zip(self.compacted_at).is_some_and(|(said, compacted)| said <= compacted);
        let replied_since = rows[anchor_pos + 1..].iter().any(|row| !kept(row) && Self::is_reply(row));
        !replied_since && Self::standing_summary(&rows, self.compacted_at).is_some()
    }

    /// The system messages of the session's prompt as the last summary this history stored rebuilt them, which the next
    /// turn is asked with; `Ok(None)` while it stored none or the session's prompt is never rebuilt; `Err` when
    /// rebuilding the prompt or tools failed after storing the compaction so no request may go out under stale rules.
    pub fn rebuilt_prompt(&self) -> Result<Option<Vec<AgentMessage>>, String> {
        lock(&self.rebuilt).clone()
    }

    /// The turn's `input` as it is sent behind a summary: without its settings notice where the summary's fold rebuilt the prompt.
    pub fn sent_input(&self, input: Value) -> Value {
        if matches!(&*lock(&self.rebuilt), Ok(Some(_))) { without_settings_notice(input) } else { input }
    }

    /// The session's folder as it stands now, which a workspace move during the turn changed; `None` where the turn
    /// does not read it.
    pub fn live_cwd(&self) -> Option<mixdog_core_api::domain::common::AbsPath> {
        self.live_cwd.as_ref().and_then(|live| live())
    }

    /// The agent's context reached the session's compaction trigger: the reading and the trigger.
    pub fn compaction_due(&self) -> Option<(u64, u64)> {
        if self.compaction_failed.load(Ordering::SeqCst) {
            return None;
        }
        self.due
    }

    /// The session's automatic compaction trigger (in tokens) when running under `effective_window`, or `None` when
    /// automatic compaction is off.
    pub fn auto_compaction_trigger(&self, effective_window: u64) -> Option<u64> {
        if self.compaction_failed.load(Ordering::SeqCst) {
            return None;
        }
        resolve_policy_for_window(self.compact_settings.as_ref(), Some(effective_window)).map(|policy| policy.trigger_tokens.max(1))
    }

    /// The session's automatic compaction, for a context the agent holds: the stored conversation is summarized as
    /// [`Self::hand_over`] summarizes it, whatever it holds since an earlier summary (the agent's own turns are in it),
    /// the summary is stored as the session's context, and only then does the header stop naming the agent's session.
    /// `None` for a session whose stored context is empty; an error leaves the agent's session intact.
    pub async fn compact(&self) -> Result<Option<mixdog_agent::compact::fresh::Handoff>, String> {
        if let Some(error) = &self.rows_error {
            self.compaction_failed.store(true, Ordering::SeqCst);
            return Err(error.clone());
        }
        if self.is_continuation {
            let live = self.splice_turn_input(&self.rows);
            return self.compact_live_rows(&live, self.budget_tokens).await;
        }
        if self.told_rows().iter().all(|(_, row)| row.get("role").and_then(Value::as_str) == Some("system")) {
            self.compaction_failed.store(true, Ordering::SeqCst);
            return Ok(None);
        }
        let summary = match self.summarize(true).await {
            Ok(summary) => summary,
            Err(err) => {
                self.compaction_failed.store(true, Ordering::SeqCst);
                return Err(err);
            }
        };
        Ok(Some(self.with_compaction_reminder(summary).await))
    }

    /// `summary` with what a compaction before a provider's send gives the request it keeps: the session's Goal and its
    /// open step list, which the summary took the tool results of. The agent that goes on reads them with the summary.
    async fn with_compaction_reminder(&self, summary: mixdog_agent::compact::fresh::Handoff) -> mixdog_agent::compact::fresh::Handoff {
        match self.port.compaction_goal_reminder(false).await.ok().flatten() {
            Some(reminder) => {
                let _ = self.port.acknowledge_goal_reminder(reminder.revision).await;
                summary.with_reminder(reminder.content)
            }
            None => summary,
        }
    }

    /// Compacts the live in-progress conversation mid-turn (including this turn's input and every assistant/tool row
    /// committed during the turn), stores Mixdog's summary as the session's context, then leaves the agent's session
    /// behind, and returns the summary as a structured handoff for the fresh agent session.
    pub async fn compact_mid_turn(&self, effective_window: Option<u64>) -> Result<Option<mixdog_agent::compact::fresh::Handoff>, String> {
        let live_rows = match self.context.read().await {
            Ok(rows) => rows,
            Err(error) => {
                self.compaction_failed.store(true, Ordering::SeqCst);
                return Err(format!("the live conversation could not be read for mid-turn compaction: {error:?}"));
            }
        };
        let full = self.splice_turn_input(&live_rows);
        let budget = resolve_policy_for_window(self.compact_settings.as_ref(), effective_window)
            .map(|policy| policy.target_budget())
            .unwrap_or(self.budget_tokens)
            .max(super::super::super::inheritance_fit::MIN_COMPACT_BUDGET_TOKENS);
        self.compact_live_rows(&full, budget).await
    }

    fn splice_turn_input(&self, live_rows: &[(ItemId, Value)]) -> Vec<(ItemId, Value)> {
        if live_rows.iter().any(|(id, _)| *id == self.turn_input.0) {
            return live_rows.to_vec();
        }
        let at = self.held.load(Ordering::SeqCst).min(live_rows.len());
        let mut full = Vec::with_capacity(live_rows.len() + 1);
        full.extend_from_slice(&live_rows[..at]);
        full.push(self.turn_input.clone());
        full.extend_from_slice(&live_rows[at..]);
        full
    }

    async fn compact_live_rows(&self, full: &[(ItemId, Value)], budget_tokens: u64) -> Result<Option<mixdog_agent::compact::fresh::Handoff>, String> {
        if full.iter().all(|(_, row)| row.get("role").and_then(Value::as_str) == Some("system")) {
            self.compaction_failed.store(true, Ordering::SeqCst);
            return Ok(None);
        }
        let summary = match self.summarize_rows(full, &self.turn_input, budget_tokens, true, true).await {
            Ok(summary) => summary,
            Err(err) => {
                self.compaction_failed.store(true, Ordering::SeqCst);
                return Err(err);
            }
        };
        Ok(Some(self.with_compaction_reminder(summary).await))
    }

    /// Summarizes the stored conversation with the session's own compactor, stores the result as the session's
    /// context and returns it as a structured handoff.
    async fn summarize(&self, leave_agent_session: bool) -> Result<mixdog_agent::compact::fresh::Handoff, String> {
        self.summarize_rows(self.told_rows(), &self.input, self.budget_tokens, false, leave_agent_session).await
    }

    async fn summarize_rows(
        &self,
        told: &[(ItemId, Value)],
        anchor_input: &(ItemId, Value),
        budget_tokens: u64,
        include_input_in_text: bool,
        leave_agent_session: bool,
    ) -> Result<mixdog_agent::compact::fresh::Handoff, String> {
        let rows: Vec<Value> = told.iter().map(|(_, row)| row.clone()).collect();
        let began = self.clock.now_ms();
        let compacted = self.port.compact_for_heir(&rows, budget_tokens).await.map_err(|error| error.to_string())?;
        let summarized = self.clock.now_ms();
        let message_id = |row: &Value| message_of(row).ok().and_then(|message| message.message_id);
        let non_system: Vec<Value> = compacted
            .ok_or_else(|| "this session has no compaction to summarize it with".to_owned())?
            .into_iter()
            .filter(|row| row.get("role").and_then(Value::as_str) != Some("system"))
            .collect();
        let input_id = message_id(&anchor_input.1);
        let input_pos = non_system.iter().position(|row| match &input_id {
            Some(id) => message_id(row).as_deref() == Some(id.as_str()),
            None => (include_input_in_text || !self.taken_over.is_empty()) && row == &anchor_input.1,
        });
        // Rows from before the turn stay ahead of `anchor_input`; retained tool/reply rows from this turn stay after it.
        let (before, after): (Vec<Value>, Vec<Value>) = match input_pos {
            Some(pos) => (non_system[..pos].to_vec(), non_system[pos + 1..].to_vec()),
            None => {
                let after_input = told
                    .iter()
                    .position(|(item, row)| item == &anchor_input.0 || input_id.as_deref().is_some_and(|id| message_id(row).as_deref() == Some(id)))
                    .map(|pos| &told[pos + 1..])
                    .unwrap_or(&[]);
                let after_ids: std::collections::HashSet<String> = after_input.iter().filter_map(|(_, row)| message_id(row)).collect();
                let after_calls: std::collections::HashSet<String> = after_input
                    .iter()
                    .filter_map(|(_, row)| message_of(row).ok())
                    .flat_map(|m| m.tool_calls().iter().map(|c| c.id.clone()).chain(m.tool_call_id().map(str::to_owned)).collect::<Vec<_>>())
                    .collect();
                let split = non_system.iter().position(|row| {
                    message_id(row).is_some_and(|id| after_ids.contains(&id))
                        || message_of(row).ok().is_some_and(|m| {
                            m.tool_calls().iter().any(|c| after_calls.contains(&c.id)) || m.tool_call_id().is_some_and(|id| after_calls.contains(id))
                        })
                });
                match split {
                    Some(pos) => (non_system[..pos].to_vec(), non_system[pos..].to_vec()),
                    None => (non_system.clone(), Vec::new()),
                }
            }
        };
        let handoff = if include_input_in_text { Self::handoff_of(non_system.iter())? } else { Self::handoff_of(before.iter().chain(after.iter()))? };
        let mut replacement = Vec::with_capacity(before.len() + 1 + after.len() + self.after_input.len());
        let item_of: HashMap<String, ItemId> = told.iter().filter_map(|(item, row)| Some((message_id(row)?, item.clone()))).collect();
        let mut present_ids: std::collections::HashSet<ItemId> = std::collections::HashSet::new();
        let push_rows = |out: &mut Vec<(ItemId, Value)>, present: &mut std::collections::HashSet<ItemId>, slice: &[Value]| {
            for row in slice {
                let id = message_id(row);
                let item_id = id.as_ref().and_then(|id| item_of.get(id)).cloned().unwrap_or_else(new_item_id);
                present.insert(item_id.clone());
                out.push((item_id, row.clone()));
            }
        };
        push_rows(&mut replacement, &mut present_ids, &before);
        present_ids.insert(anchor_input.0.clone());
        let kept_input = anchor_input.1.clone();
        let kept_input = if self.prompt_rebuilt { without_settings_notice(kept_input) } else { kept_input };
        replacement.push((anchor_input.0.clone(), kept_input));
        push_rows(&mut replacement, &mut present_ids, &after);
        for (iid, body) in &self.after_input {
            if present_ids.insert(iid.clone()) {
                replacement.push((iid.clone(), body.clone()));
            }
        }
        let kept_count = if include_input_in_text || !self.taken_over.is_empty() { replacement.len() } else { before.len() + after.len() };
        let now_ms = self.clock.now_ms();
        let compaction = Compaction { replacement, at: now_ms, dropped_count: rows.len().saturating_sub(kept_count) as u64, dropped: None };
        // The agent's session is left in the unit of Record::Compacted, so a cancel after queueing can never pair the
        // summary with the old agent session; the session states the count, time and reading there itself.
        let unset = if leave_agent_session { vec![mixdog_core_session::session::turn_ops::AGENT_SESSION.to_owned()] } else { Vec::new() };
        let header_change = mixdog_store::schema::record::HeaderChange { unset, ..Default::default() };
        let mut compacted = self.compacted.clone().lock_owned().await;
        if self.port.is_cancelled() {
            return Err("the turn was stopped before the summary was stored".to_owned());
        }
        // The calls the summary takes out leave the session's context: the ids of the calls that enter it from here on
        // are told apart from theirs.
        self.port.calls_left(self.port.call_epoch() + 1);
        let (port, held, before) = (self.port.clone(), self.held.clone(), before.len());
        // On its own, as a stop drops this future: what is handed over is taken when it is stored.
        let stored = mixdog_rt::spawn(
            "run-outside-summary",
            mixdog_rt::TaskClass::Work,
            mixdog_rt::carry_task_locals(async move {
                port.compacted_with_header(compaction, header_change).await?;
                held.store(before, Ordering::SeqCst);
                *compacted = true;
                Ok::<_, RunError>(())
            }),
        );
        stored.await.unwrap_or(Err(RunError::Closed)).map_err(|error| format!("the summary could not be stored: {error:?}"))?;
        let stored = self.clock.now_ms();
        // The write marked the prompt fold it owes. Taken now, the agent's session that goes on from the summary is
        // opened under the prompt the next turn is asked with; one that fails stays owed to the next turn start and
        // is surfaced via `rebuilt_prompt()` so the turn fails without sending a request under pre-compaction rules.
        match self.fold.fold_compacted().await {
            Ok(Some(system)) => {
                // The fold may have moved the session's tools, which an agent's session opened from here is listed: the
                // turn's calls run on the same tools, as a request of the loop's takes the tools of its header.
                match self.fold.tools().await {
                    Ok(Some(tools)) => {
                        self.calls.adopt_tools(tools);
                        *lock(&self.rebuilt) = Ok(Some(system));
                    }
                    Ok(None) => {
                        *lock(&self.rebuilt) = Ok(Some(system));
                    }
                    Err(error) => {
                        tracing::warn!("[session] the tools a compaction's fold left could not be read: {error}");
                        *lock(&self.rebuilt) = Err(format!("The tools a compaction's fold left could not be read: {error}"));
                    }
                }
            }
            Ok(None) => {
                *lock(&self.rebuilt) = Ok(None);
            }
            Err(error) => {
                tracing::warn!("[session] the prompt a compaction owes could not be rebuilt: {error}");
                *lock(&self.rebuilt) = Err(format!("The system prompt could not be rebuilt after compaction: {error}"));
            }
        }
        mixdog_rt::turn_trace!(
            "[session] handover compaction of {} rows: summary {}ms, store {}ms, prompt fold {}ms",
            rows.len(),
            summarized - began,
            stored - summarized,
            self.clock.now_ms() - stored
        );
        Ok(handoff)
    }
}
