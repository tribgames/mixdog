//! The agent's context as it reports it and as the turn estimates it, and the mid-turn compaction that reading triggers.

use super::*;

/// What a tool answer adds to the agent's context: the session's token estimate of its text blocks, as a provider
/// session's pre-send pass prices what was appended since its last reading.
pub(super) fn answer_tokens(answer: &Value, chars_per_token: Option<f64>) -> u64 {
    let blocks = answer.get("content").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    crate::mcp::blocks_inline_tokens(blocks, chars_per_token)
}

/// The cost reported by a `usage_update` when given in USD.
pub(crate) fn cost_of(update: &Value) -> Option<UsdTicks> {
    let cost = update.get("cost")?.as_object()?;
    if let Some(currency) = cost.get("currency").and_then(Value::as_str)
        && !currency.eq_ignore_ascii_case("usd")
    {
        return None;
    }
    UsdTicks::from_usd(cost.get("amount").and_then(Value::as_f64)?)
}

impl Reply<'_> {
    /// The agent reported its context or cost: the window it names is the session's, and any reported cost is kept. `report` is
    /// the reading as the session routed it; a null `update` is a report owed from before the turn. The reading is the turn's to
    /// acknowledge ([`Self::acknowledge`]) once the surface took what it changed.
    pub(super) async fn context_reported(&mut self, update: &Value, report: Option<(u64, ContextUse)>, is_live: bool) -> Result<(), RunError> {
        let cost_changed = match cost_of(update) {
            Some(cost) => {
                let changed = self.cost != Some(cost);
                self.cost = Some(cost);
                changed
            }
            None => false,
        };
        if let Some((count, mut context)) = report {
            let active_model = self.session.models().current;
            context.size = self.session.preset.quirks.effective_context_window_for(&self.context.model, active_model.as_deref(), context.size);
            if self.window != Some(context.size) {
                self.window = Some(context.size);
                self.surface.window(context.size, self.context.selected_window).await?;
            }
            let occupancy_changed = self.occupancy != Some(context.used) && context.used > 0;
            let first_live = is_live && context.used > 0 && !self.saw_live_usage;
            if is_live && context.used > 0 {
                let duplicate = !first_live && self.occupancy == Some(context.used);
                if !duplicate {
                    // The first report may follow the call that already counted its response.
                    if !first_live || self.responded {
                        self.context.compaction_guard.record_round();
                    }
                    let dropped = matches!(self.occupancy, Some(prev) if context.used < prev);
                    match self.step_usage {
                        StepUsage::Awaiting { tools_handed, .. } => {
                            // Clears the sealed prior-batch estimate in full so estimation error never ratchets, while
                            // preserving current-batch `appended` answers not included in this step's usage.
                            self.step_usage = if tools_handed { StepUsage::Idle } else { StepUsage::Received };
                        }
                        StepUsage::Idle | StepUsage::Received => {
                            if !self.calls_open() {
                                self.appended = 0;
                                self.step_usage = StepUsage::Received;
                            }
                        }
                    }
                    if !self.calls_open() || dropped {
                        self.batch_inline_chars = 0;
                    }
                }
                self.saw_live_usage = true;
            }
            if occupancy_changed || cost_changed {
                if context.used > 0 {
                    self.occupancy = Some(context.used);
                }
                let usage = TurnUsage {
                    context: Some(context),
                    cost: self.cost,
                    model: self.context.model.clone(),
                    started_at_ms: (self.context.now_ms)(),
                    ..TurnUsage::default()
                };
                self.surface.context_update(usage).await?;
            }
            self.seen_context = Some((count, context));
            let effective = self.context.selected_window.effective(context.size);
            if !self.replying
                && let Some(cfg) = &self.context.mid_turn_compaction
                && let Some(trigger) = (cfg.trigger)(effective)
            {
                let projected = context.used.saturating_add(self.pending_appended()).saturating_add(self.withheld_tokens());
                if first_live && cfg.after_rollover && context.used >= trigger {
                    self.mid_turn_disabled = true;
                    if matches!(
                        self.mid_turn_compact,
                        Some(
                            MidTurnCompact::Armed { .. } | MidTurnCompact::Observing { .. } | MidTurnCompact::Confirmed { .. } | MidTurnCompact::Trigger { .. }
                        )
                    ) {
                        self.mid_turn_compact = None;
                    }
                }
                if is_live && !self.mid_turn_disabled && projected >= trigger {
                    let projected_only = context.used < trigger;
                    let due = crate::runs::Due { used: if projected_only { projected } else { context.used }, trigger };
                    self.mid_turn_compact = Some(match self.mid_turn_compact {
                        Some(MidTurnCompact::Withdrawn) => MidTurnCompact::Withdrawn,
                        Some(MidTurnCompact::Cancelling { .. }) => MidTurnCompact::Cancelling { due, effective_window: effective },
                        Some(MidTurnCompact::Trigger { .. }) => MidTurnCompact::Trigger { due, effective_window: effective },
                        _ if projected_only || !self.is_quiet() => MidTurnCompact::Trigger { due, effective_window: effective },
                        Some(MidTurnCompact::Observing { .. } | MidTurnCompact::Confirmed { .. }) => {
                            MidTurnCompact::Confirmed { due, effective_window: effective }
                        }
                        _ => MidTurnCompact::Armed { due, effective_window: effective },
                    });
                } else if is_live && context.used > 0 && projected < trigger {
                    match self.mid_turn_compact {
                        Some(
                            MidTurnCompact::Armed { .. } | MidTurnCompact::Observing { .. } | MidTurnCompact::Confirmed { .. } | MidTurnCompact::Trigger { .. },
                        ) => {
                            // The agent compacted its own context before the prompt was cancelled: nothing is left to compact.
                            self.mid_turn_compact = None;
                        }
                        Some(MidTurnCompact::Cancelling { .. }) => {
                            // A below-trigger reading arrived before Mixdog's rollover began: withdraw the rollover.
                            self.mid_turn_compact = Some(MidTurnCompact::Withdrawn);
                        }
                        _ => {}
                    }
                }
            }
        } else if cost_changed {
            let usage = TurnUsage { cost: self.cost, model: self.context.model.clone(), started_at_ms: (self.context.now_ms)(), ..TurnUsage::default() };
            self.surface.context_update(usage).await?;
        }
        Ok(())
    }

    /// Marks the readings of its context this turn handed to its surface as told; each was told after all before it, and those
    /// after the last stay owed to a later turn.
    pub(super) fn acknowledge(&self) {
        if let Some((count, _)) = self.seen_context {
            self.session.mark_context_reported(count);
        }
    }

    pub(super) fn effective_context_window(&self) -> Option<u64> {
        let active_model = self.session.models().current;
        let known_window = self.window.or_else(|| self.session.context_use().map(|ctx| ctx.size));
        crate::runs::resolve_effective_context_window(
            &self.session.preset.quirks,
            &self.context.model,
            active_model.as_deref(),
            known_window,
            self.context.selected_window,
        )
    }

    pub(super) fn chars_per_token(&self) -> Option<f64> {
        self.session.preset.quirks.chars_per_token()
    }

    pub(super) fn answer_tokens(&self, answer: &Value) -> u64 {
        answer_tokens(answer, self.chars_per_token())
    }

    pub(super) fn answer_batch_inline_chars(&self, name: &str, answer: &Value) -> usize {
        if mixdog_agent::offload::aggregate_excluded(name) { 0 } else { crate::mcp::answer_inline_u16_chars(answer) }
    }

    #[cfg(test)]
    pub(super) fn record_batch_inline_chars(&mut self, name: &str, answer: &Value) {
        let chars = self.answer_batch_inline_chars(name, answer);
        self.batch_inline_chars = self.batch_inline_chars.saturating_add(chars);
    }

    /// Keeps `answer`, the result of a call of the Mixdog tool `tool_name`, from the agent for the rollover's continuation.
    pub(super) fn withhold(&mut self, tool_name: &str, answer: &Value) {
        let content = answer.get("content").and_then(Value::as_array).cloned().unwrap_or_default();
        let is_error = answer.get("isError").and_then(Value::as_bool).unwrap_or(false);
        self.withheld_tool_results.push(WithheldToolResult { tool_name: tool_name.to_owned(), is_error, content });
    }

    pub(super) fn pending_appended(&self) -> u64 {
        match self.step_usage {
            StepUsage::Awaiting { sealed, .. } => sealed.saturating_add(self.appended),
            StepUsage::Idle | StepUsage::Received => self.appended,
        }
    }

    pub(super) fn withheld_tokens(&self) -> u64 {
        let cpt = self.chars_per_token();
        self.withheld_tool_results.iter().map(|r| crate::mcp::blocks_inline_tokens(&r.content, cpt)).sum()
    }

    pub(super) fn seal_appended(&mut self) {
        match self.step_usage {
            StepUsage::Idle => {
                self.step_usage = StepUsage::Awaiting { sealed: std::mem::take(&mut self.appended), tools_handed: false };
            }
            StepUsage::Received => {
                if self.appended > 0 {
                    self.step_usage = StepUsage::Awaiting { sealed: std::mem::take(&mut self.appended), tools_handed: false };
                }
            }
            StepUsage::Awaiting { sealed, tools_handed } => {
                if tools_handed || self.appended > 0 {
                    self.step_usage = StepUsage::Awaiting { sealed: sealed.saturating_add(std::mem::take(&mut self.appended)), tools_handed: false };
                }
            }
        }
    }

    /// A call opens with no other open. An agent that reports its context does so once per response, and those reports are
    /// the compaction guard's rounds; for one that does not, a round is a call after new output. A call that follows
    /// neither may be a sibling of calls already answered.
    pub(super) fn batch_opened(&mut self) {
        self.seal_appended();
        if std::mem::take(&mut self.responded) && !self.saw_live_usage {
            self.context.compaction_guard.record_round();
        }
    }

    pub(super) fn note_tool_handed(&mut self) {
        self.step_usage = match self.step_usage {
            StepUsage::Awaiting { sealed, .. } => StepUsage::Awaiting { sealed, tools_handed: true },
            StepUsage::Idle | StepUsage::Received => StepUsage::Idle,
        };
    }

    /// Decides the compaction before the agent's next request rather than after it: that request holds the context last
    /// read, the answers handed to it since, and the `handing` tokens of the answer about to be handed. Once that
    /// reaches the session's trigger the turn rolls over at its next quiet point.
    pub(super) fn next_request_due(&mut self, handing: u64) {
        if self.replying || self.mid_turn_disabled || !matches!(self.mid_turn_compact, None | Some(MidTurnCompact::Confirmed { .. })) {
            return;
        }
        let (Some(used), Some((_, context)), Some(compaction)) = (self.occupancy, self.seen_context, self.context.mid_turn_compaction.as_ref()) else {
            return;
        };
        if compaction.after_rollover && !self.saw_live_usage {
            return;
        }
        let effective = self.context.selected_window.effective(context.size);
        let Some(trigger) = (compaction.trigger)(effective) else { return };
        let next = used.saturating_add(self.pending_appended()).saturating_add(handing);
        if next >= trigger {
            self.mid_turn_compact = Some(MidTurnCompact::Trigger { due: crate::runs::Due { used: next, trigger }, effective_window: effective });
        }
    }

    pub(super) fn note_mid_turn_tool_activity(&mut self) {
        self.mid_turn_compact = match self.mid_turn_compact {
            Some(MidTurnCompact::Armed { due, effective_window }) => Some(MidTurnCompact::Observing { due, effective_window, settled: false }),
            Some(MidTurnCompact::Confirmed { due, effective_window } | MidTurnCompact::Observing { due, effective_window, settled: true }) => {
                Some(MidTurnCompact::Trigger { due, effective_window })
            }
            other => other,
        };
    }

    pub(super) fn settle_observing_if_quiet(&mut self) {
        if self.is_quiet()
            && let Some(MidTurnCompact::Observing { due, effective_window, settled: false }) = self.mid_turn_compact
        {
            self.mid_turn_compact = Some(MidTurnCompact::Observing { due, effective_window, settled: true });
        }
    }

    /// Sends the rollover's `session/cancel` at a quiet point: what the agent sends from here answers the cancel.
    pub(super) fn cancel_for_rollover(&mut self, due: crate::runs::Due, effective_window: u64) {
        self.mid_turn_compact = Some(MidTurnCompact::Cancelling { due, effective_window });
        self.session.tell("session/cancel", json!({ "sessionId": self.session.session_id }));
    }

    pub(super) fn is_quiet(&self) -> bool {
        !self.calls_open() && !self.session.has_open_background_calls()
    }
}
