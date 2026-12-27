use super::super::run::ShownPart;
use super::*;

impl SessionActor {
    /// A run's notice, live-only line or notification (`RunPort::notice`, `usage`, `compact_event`).
    pub(super) fn run_shown(&mut self, turn: TurnId, shown: RunShown) {
        match shown {
            RunShown::Notice { text, tone, notice } => {
                let text = super::super::live_rows::polish_notice_text(&text);
                if text.is_empty() {
                    return;
                }
                self.notice_with(Some(&turn), &text, tone.as_str(), notice.as_ref());
            }
            // A finished thinking row is a record of the turn that is no message of it: it reads the same live, in a
            // snapshot, in any window and after a reload, and the model's context holds none of it.
            RunShown::Reasoning(item) => {
                if let ThreadItem::Reasoning { id, content, .. } = item.as_ref() {
                    // Thinking the run took back (a turn that ended quietly) is no row: its live one ends.
                    if content.iter().all(|text| text.trim().is_empty()) {
                        self.end_unshown(&turn, id.clone(), Some(item.as_ref().clone()));
                    } else {
                        self.show_reasoning(&turn, id.as_str(), content);
                    }
                }
            }
            RunShown::ThoughtDone(thought) if thought.shows() => {
                self.show_stored(Some(&turn), thought.id.as_str(), thought.row());
            }
            RunShown::ThoughtDone(thought) => {
                let item = ThreadItem::Reasoning { id: thought.id.clone(), summary: Vec::new(), content: Vec::new(), meta: Default::default() };
                self.end_unshown(&turn, thought.id, Some(item));
            }
            RunShown::TextSettled(item) => {
                self.settled_texts.push(item.clone());
                // The streamed text as it stands: the live item the deltas built (none when nothing streamed into it). Whether
                // it shows is decided at its show (`Change::Settled`): the run hands its rows and its shown events on apart, so
                // its reply's commit may be ahead of it, and then that commit's row, or its failure, decides. A segment of only
                // whitespace settles as no row, as at the turn's close: a restore drops it.
                if let Some(text) = self
                    .projected
                    .live
                    .iter()
                    .find(|live| live.item.id() == &item)
                    .filter(
                        |live| !matches!(&live.item, ThreadItem::AgentMessage { text: mixdog_protocol::MaybeBlob::Inline(text), .. } if text.trim().is_empty()),
                    )
                    .map(|live| live.item.clone())
                {
                    self.accept_view(Change::Settled { turn, item: text }, Vec::new());
                }
            }
            RunShown::ThoughtSettled(thought) => {
                self.settled_texts.push(thought.id.clone());
                let shown = Self::display_record(Some(&turn), thought.id.as_str(), thought.row()).map(|(_, shown)| shown);
                for shown in shown.into_iter().flatten() {
                    if let Shown::Item(item) = shown {
                        self.accept_view(Change::Settled { turn: turn.clone(), item }, Vec::new());
                    }
                }
            }
            RunShown::DisplaySettled { parts, ack } => {
                // The draft's message ends first, as at an assistant commit (`mark_committing`), written whole without it: the
                // rows after it wait for that write (`Effect::Draft` with its ack), so a recovery never takes the attempt's
                // text into the model's history; a process that dies between them loses the display rows instead. None of it is
                // an answer: a prompt only its text committed is the user's to take back again.
                let marks = self.deps.sensitive.clone();
                let ended = self.run.as_mut().and_then(|run| {
                    run.prompt.shown_settled();
                    run.journal.message_committed();
                    run.journal
                        .written()
                        .then(|| super::super::turn_draft::DraftWrite::Append { rid: run.turn.as_str().to_owned(), body: run.journal.reset(&*marks, &self.id) })
                });
                match ended {
                    Some(ended) => self.accept_view_with(Change::Barrier, Vec::new(), vec![Effect::Draft(ended, Some(ack))]),
                    None => drop(ack.send(Ok(()))),
                }
                self.hold_cut_cards(&turn);
                for part in parts {
                    let (id, said, row) = match part {
                        ShownPart::Text(id, text) => (id.clone(), !text.trim().is_empty(), json!({ "kind": "assistant", "id": id.as_str(), "text": text })),
                        ShownPart::Thought(thought) => (thought.id.clone(), thought.shows(), thought.row()),
                    };
                    // Blank text is no row, as at a settle before a tool call: its item ends with nothing stored, and a client's
                    // live row of it ends on its completion, which folds to no row.
                    if !said {
                        let ended = self.projected.live.iter().find(|live| live.item.id() == &id).map(|live| live.item.clone());
                        self.end_unshown(&turn, id, ended);
                        continue;
                    }
                    self.committed_texts.push(id.clone());
                    self.show_stored(Some(&turn), id.as_str(), row);
                }
            }
            RunShown::Usage(report) => self.shown_usage(turn, report),
            RunShown::Call(mark) => self.shown_call(mark),
            RunShown::Check(check) => {
                if let Some(books) = self.deps.compaction.books(&self.id, &self.projected.header) {
                    let change = super::super::usage_books::check_change(&self.projected.header, &check, &books, self.deps.clock.now_ms() as f64);
                    self.defer_header(change);
                }
            }
            RunShown::Settled(settled) => self.shown_settled(settled),
            RunShown::SummariesSpent(spends) => self.deps.gateway_usage.record_summaries(&self.projected.header, &spends),
            RunShown::SearchUsage(usage) => {
                let note =
                    Note::new("thread/tokenUsage/updated", &mixdog_app_protocol::v2::thread::TokenUsageUpdatedParams { thread_id: self.id.clone(), usage });
                self.accept_view(Change::Barrier, vec![note]);
            }
            RunShown::Stage { stage, detail } => {
                // The attempt failed: its thinking ends here, and the wait before the next attempt is none.
                if stage == "reconnecting" {
                    let now = self.deps.clock.now_ms();
                    if let Some(run) = self.run.as_mut() {
                        run.live.interrupted(now);
                    }
                    self.publish_live(None);
                }
                // The retained spinner takes the stage; the event stays for its readers (the CLI's exec feed).
                if let Some(fields) = super::super::spinner::stage_fields(self.spinner(), &stage, detail.as_ref(), self.deps.clock.now_ms()) {
                    self.patch_spinner(fields);
                }
                let note =
                    Note::new("thread/stage/updated", &mixdog_app_protocol::v2::thread::ThreadStageUpdatedParams { thread_id: self.id.clone(), stage, detail });
                self.accept_view(Change::Barrier, vec![note]);
            }
            RunShown::ModelRequest { request_index, phase, tool_calls } => {
                if matches!(phase, mixdog_app_protocol::v2::thread::ModelRequestPhase::Started) {
                    let now = self.deps.clock.now_ms();
                    if let Some(run) = self.run.as_mut() {
                        run.live_call.request(now);
                        run.live.request(now);
                    }
                }
                let params = mixdog_app_protocol::v2::thread::ModelRequestUpdatedParams {
                    thread_id: self.id.clone(),
                    turn_id: turn.clone(),
                    request_id: format!("model_request_{request_index}"),
                    request_index,
                    phase,
                    duration_ms: None,
                    usage: None,
                    tool_calls,
                };
                self.accept_view(Change::Barrier, vec![Note::new("thread/modelRequest/updated", &params)]);
            }
            RunShown::ToolBatch { request_index, phase, iteration, calls, duration_ms } => {
                let params = mixdog_app_protocol::v2::thread::ToolBatchUpdatedParams {
                    thread_id: self.id.clone(),
                    turn_id: turn.clone(),
                    batch_id: format!("tool_batch_{request_index}"),
                    phase,
                    iteration,
                    calls,
                    duration_ms,
                };
                self.accept_view(Change::Barrier, vec![Note::new("thread/toolBatch/updated", &params)]);
            }
            RunShown::ToolStream => self.stream_heartbeat(),
            RunShown::CompactUsage(report) => {
                let now = self.deps.clock.now_ms();
                let usage = super::super::live_rows::compact_usage_delta(self.id.as_str(), &report, now);
                // `persistIterationMetrics` marks the turn's usage incremental, as for any call.
                self.usage_incremental = true;
                let change = super::super::usage_books::compact_usage_change(&self.projected.header, report.input_excludes_cache, &usage, now as f64);
                self.accept_header(change);
                self.stats.fold_readout(&usage);
                self.publish_stats();
                // A summary call the turn made counts in the turn's speed as it counts in the settled average.
                self.publish_turn_speed();
                let mut usage = usage;
                usage["usageMetricsTurnId"] = self.projected.header.get("usageMetricsTurnId").cloned().unwrap_or(json!(0));
                usage["usageMetricsEpoch"] = self.projected.header.get("usageMetricsEpoch").cloned().unwrap_or(json!(0));
                let note =
                    Note::new("thread/tokenUsage/updated", &mixdog_app_protocol::v2::thread::TokenUsageUpdatedParams { thread_id: self.id.clone(), usage });
                self.accept_view(Change::Barrier, vec![note]);
            }
            RunShown::Pass(pass) => {
                if matches!(pass.stage, mixdog_agent::env::PassStage::Done { changed: true, .. }) {
                    self.context_compacted();
                    let now = self.deps.clock.now_ms();
                    let output = self.run.as_mut().and_then(|run| run.live_output.reset(now));
                    self.publish_live(output);
                }
                if let Some(books) = self.deps.compaction.books(&self.id, &self.projected.header) {
                    let change = super::super::usage_books::pass_change(&self.projected.header, &pass, &books, self.deps.clock.now_ms() as f64);
                    self.accept_header(change);
                }
            }
            RunShown::Compact(event) => {
                // A pass that changed the context writes the compaction record, whose divider is the one row it shows.
                if super::super::live_rows::compact_changed(&event) && !self.agent_mode() {
                    return;
                }
                let label = super::super::live_rows::compact_event_label(&event);
                match event.status {
                    // A pass that changed nothing says nothing happened: no client shows it once the pass has ended.
                    mixdog_agent::env::CompactStatus::Skipped | mixdog_agent::env::CompactStatus::NoChange => return,
                    // A failed pass is told where it failed, as a record of the turn.
                    mixdog_agent::env::CompactStatus::Failed => {
                        let id = new_id();
                        self.show_stored(Some(&turn), &id, json!({ "kind": "statusdone", "id": id, "label": label }));
                        return;
                    }
                    mixdog_agent::env::CompactStatus::Compacted => {}
                }
                let item = super::super::transcript::compact_marker_item(&new_id(), turn.as_str(), label);
                // A pass that changed the context marks where the turn began: the rows above it
                // are what the compaction took (`archiveItemsForCompaction`).
                let before = super::super::live_rows::compact_changed(&event).then(|| self.run.as_ref().map(|run| run.input_item.clone())).flatten();
                self.show_live(turn, item, before);
            }
        }
    }

    /// The live row `id` ends with nothing stored; `item` is what a client is told it completed as.
    fn end_unshown(&mut self, turn: &TurnId, id: mixdog_protocol::ItemId, item: Option<ThreadItem>) {
        let note = |item| {
            Note::new("item/completed", &ItemNotificationParams { thread_id: self.id.clone(), turn_id: turn.clone(), item, room_view: None, texts: Vec::new() })
        };
        let notes = item.map(note).into_iter().collect();
        self.accept_view(Change::LiveEnded(id), notes);
    }

    /// An agent's report of its context between model calls: the context's reading follows it, and no usage figure moves.
    fn shown_context(&mut self, turn: TurnId, used: u64) {
        let now = self.deps.clock.now_ms();
        self.stats.measured(turn, used, now);
        let set = [("lastContextTokens", json!(used)), ("lastContextTokensUpdatedAt", json!(now)), ("lastContextTokensStaleAfterCompact", json!(false))]
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect();
        self.defer_header(Some(HeaderChange { set, unset: Vec::new(), patch: Default::default() }));
        if let Some(run) = self.run.as_mut() {
            run.journal.context(Some(used));
        }
        self.publish_stats();
    }

    fn shown_usage(&mut self, turn: TurnId, report: super::super::run::UsageReport) {
        let context_only = report.usage.raw.as_ref().filter(|raw| raw.get("context_only") == Some(&Value::Bool(true)));
        if let Some(used) = context_only.and_then(|raw| raw.get("context_tokens")).and_then(Value::as_u64) {
            return self.shown_context(turn, used);
        }
        let now = self.deps.clock.now_ms();
        let output = self.run.as_mut().and_then(|run| {
            run.live.usage(report.usage.output_tokens, now);
            run.live_output.call_ended(report.usage.output_tokens, now)
        });
        self.publish_live(output);
        let usage = super::super::live_rows::usage_delta(self.id.as_str(), &report, now);
        self.usage_incremental = true;
        let books = self.deps.compaction.books(&self.id, &self.projected.header);
        let pressure_usage = mixdog_agent::compact::pressure::with_prompt_cache_evidence(&self.projected.header, &usage, &report.usage);
        let change = super::super::usage_books::usage_change(
            &self.projected.header,
            report.input_excludes_cache,
            &pressure_usage,
            &report.outgoing,
            &report.send_tools,
            books.as_ref(),
            (report.sent_at_ms as f64, now as f64),
        );
        let mut change = super::super::usage_books::with_tail_book(change, report.tail_book.as_ref());
        // A native Antigravity tool handoff ends a send, not the prompt whose occupancy was reported separately.
        // A billed whole-turn steering report on the same turn keeps turn-owned occupancy so subsequent parked handoffs do not clear it.
        let header = &self.projected.header;
        let antigravity = header.get("provider").and_then(Value::as_str) == Some(mixdog_ai::providers::antigravity_cli::PROVIDER_ID);
        let live_occupancy = antigravity
            && header.get("lastContextTokensStaleAfterCompact") != Some(&Value::Bool(true))
            && header.get("lastContextTokens").and_then(Value::as_u64).is_some_and(|tokens| self.stats.has_live_occupancy(&turn, tokens));
        let handoff = live_occupancy && report.delta_tool_calls > 0 && report.delta_prompt == 0 && report.usage == Default::default();
        let turn_occupancy =
            (live_occupancy && usage.get("promptKnown") != Some(&Value::Bool(false)) && mixdog_agent::compact::pressure::counts_a_turn(&report.usage))
                .then(|| mixdog_agent::compact::pressure::measured_context_tokens(&report.usage))
                .flatten()
                .filter(|&tokens| tokens > 0);
        if handoff {
            self.stats.fold_counts(&usage);
            if let Some(change) = &mut change {
                for key in ["lastContextTokens", "lastContextTokensUpdatedAt", "lastContextTokensStaleAfterCompact"] {
                    change.set.shift_remove(key);
                }
            }
        } else if let Some(tokens) = turn_occupancy {
            let _ = self.stats.fold_counts(&usage);
            self.stats.measured(turn, tokens, now);
        } else {
            self.stats.fold(&usage);
        }
        if let (Some(run), Some(reading)) = (self.run.as_mut(), change.as_ref().and_then(|change| change.set.get("lastContextTokens"))) {
            if reading.is_null() {
                run.journal.context(None);
            } else if let Some(tokens) = reading.as_u64() {
                run.journal.context(Some(tokens));
            }
        }
        self.defer_header(change);
        let usage: serde_json::Map<String, Value> =
            usage.as_object().into_iter().flatten().filter(|(key, _)| *key != "sendTools").map(|(key, value)| (key.clone(), value.clone())).collect();
        let note = Note::new(
            "thread/tokenUsage/updated",
            &mixdog_app_protocol::v2::thread::TokenUsageUpdatedParams { thread_id: self.id.clone(), usage: Value::Object(usage) },
        );
        self.accept_view(Change::Barrier, vec![note]);
        self.publish_stats();
        let Some(run) = self.run.as_mut() else { return };
        let had = run.live_call.next();
        let (input, output) = self.stats.tokens();
        let (input, output) = (input.saturating_sub(run.tokens_at_start.0), output.saturating_sub(run.tokens_at_start.1));
        if had {
            self.patch_spinner([("liveCall", Value::Null)]);
        }
        self.patch_spinner([("inputTokens", json!(input)), ("outputTokens", json!(output))]);
        self.publish_turn_speed();
    }

    /// The turn's speed so far (`spinner.turnSpeed`): the output its calls were billed over their request time, the calls
    /// the settled average counts, a compaction's summary call included.
    fn publish_turn_speed(&mut self) {
        let Some(run) = self.run.as_ref() else { return };
        let (speed_tokens, speed_ms) = self.stats.speed_sums();
        let (speed_tokens, speed_ms) = (speed_tokens - run.speed_at_start.0, speed_ms - run.speed_at_start.1);
        if speed_tokens > 0.0 && speed_ms > 0.0 {
            self.patch_spinner([("turnSpeed", json!({ "outputTokens": speed_tokens, "ms": speed_ms }))]);
        }
    }

    fn shown_settled(&mut self, settled: super::super::run::Settled) {
        let books = self.deps.compaction.books(&self.id, &self.projected.header);
        let now = self.deps.clock.now_ms();
        let change = super::super::usage_books::settled_change(&self.projected.header, &settled, self.usage_incremental, books.as_ref(), now as f64);
        self.accept_header(change);
        let (estimated_tokens, turn_effort) = super::super::usage_books::gateway_facts(&self.projected.header, &settled, books.as_ref());
        // The log reads an input by its provider's name, whichever way the ask's adapter counts the cache.
        let excludes = !super::super::gateway_usage::event::is_inclusive(self.projected.header.get("provider"));
        let usage = mixdog_agent::compact::summary_run::restated_usage(settled.chat_usage.clone(), settled.input_excludes_cache, excludes);
        self.deps.gateway_usage.record_ask(&super::super::gateway_usage::Ask {
            header: &self.projected.header,
            usage: &usage,
            response_model: &settled.response_model,
            tool_calls_total: settled.tool_calls_total,
            message_count: settled.transcript.len(),
            estimated_tokens,
            turn_effort,
            duration_ms: (now - settled.asked_at_ms) as f64,
            transport_timing: None,
        });
    }

    fn shown_call(&mut self, mark: super::super::run::CallMark) {
        match mark {
            super::super::run::CallMark::Streaming => {
                let thinking = self.spinner().and_then(|spinner| spinner.get("thinking")).and_then(Value::as_bool) == Some(true);
                let mode = if thinking { "thinking" } else { "responding" };
                if self.spinner().and_then(|spinner| spinner.get("mode")).and_then(Value::as_str) != Some(mode) {
                    self.patch_spinner([("mode", json!(mode))]);
                }
            }
            super::super::run::CallMark::ToolCall => {
                let now = self.deps.clock.now_ms();
                if self.run.as_mut().is_some_and(|run| {
                    run.live.output(now);
                    run.live_call.withdraw()
                }) {
                    self.patch_spinner([("liveCall", Value::Null)]);
                }
                self.patch_spinner([("mode", json!("tool-use"))]);
                self.publish_live(None);
            }
            super::super::run::CallMark::Thinking => {
                let now = self.deps.clock.now_ms();
                if let Some(run) = self.run.as_mut() {
                    run.live.thinking(now);
                }
                self.publish_live(None);
            }
            super::super::run::CallMark::ThinkingUpdates(on) => {
                let now = self.deps.clock.now_ms();
                if let Some(run) = self.run.as_mut() {
                    run.live.thinking_updates(on, now);
                }
                self.publish_live(None);
            }
            super::super::run::CallMark::ToolArgs(units) => {
                let now = self.deps.clock.now_ms();
                let output = self.run.as_mut().and_then(|run| {
                    run.live.output(now);
                    run.live_output.streamed(units, now)
                });
                self.publish_live(output);
            }
            super::super::run::CallMark::ThinkingTokens(tokens) => {
                let now = self.deps.clock.now_ms();
                let output = self.run.as_mut().and_then(|run| run.live_output.hidden_thinking(tokens, now));
                self.publish_live(output);
            }
            super::super::run::CallMark::Attempt => {
                let now = self.deps.clock.now_ms();
                if let Some(run) = self.run.as_mut() {
                    run.live.request(now);
                }
                self.publish_live(None);
            }
            super::super::run::CallMark::AttemptCallsCut => {
                if let Some(turn) = self.run.as_ref().map(|run| run.turn.clone()) {
                    self.hold_cut_cards(&turn);
                    self.cut_text_due = true;
                }
            }
            super::super::run::CallMark::AttemptDiscarded(kept_units) => {
                if let Some(run) = self.run.as_mut() {
                    run.live_output.discarded(kept_units);
                }
            }
            super::super::run::CallMark::TaskWait(waiting) => {
                let mode = self.spinner().and_then(|spinner| spinner.get("mode")).and_then(Value::as_str);
                if waiting && mode != Some("task-wait") {
                    self.patch_spinner([("mode", json!("task-wait"))]);
                } else if !waiting && mode == Some("task-wait") {
                    self.patch_spinner([("mode", json!("tool-use"))]);
                }
            }
            super::super::run::CallMark::ToolApproval => {
                // The wait on the person is no thought.
                let now = self.deps.clock.now_ms();
                if let Some(run) = self.run.as_mut() {
                    run.live.output(now);
                }
                if self.spinner().and_then(|spinner| spinner.get("mode")).and_then(Value::as_str) != Some("tool-approval") {
                    self.patch_spinner([("mode", json!("tool-approval"))]);
                }
                self.publish_live(None);
            }
            super::super::run::CallMark::ToolPhaseCompleted => {
                // The model takes the turn back: what it streams next is a new call, started now, as a call after a usage report
                // is from its request. A run whose model reports its usage once, at the turn's end (an agent outside the loop),
                // has no report in between. A thinking block of that call counts from here, not from before the tools ran.
                let now = self.deps.clock.now_ms();
                let had = self.run.as_mut().is_some_and(|run| {
                    let had = run.live_call.next();
                    run.live_call.request(now);
                    run.live.request(now);
                    had
                });
                if had {
                    self.patch_spinner([("liveCall", Value::Null)]);
                }
                let mode = self.spinner().and_then(|spinner| spinner.get("mode")).and_then(Value::as_str);
                if mode.is_some_and(|mode| mode != "requesting") {
                    self.patch_spinner([("mode", json!("requesting"))]);
                }
                self.publish_live(None);
            }
        }
    }
}
