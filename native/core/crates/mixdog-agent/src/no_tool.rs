//! Resolution of a provider turn that returned no client tool calls.
//!
//! Such a turn is not automatically the final answer: the provider may have
//! hit its output ceiling, been cut by a safety classifier, declared the turn
//! unfinished, or returned nothing. Each case owns a bounded recovery ladder,
//! and every ladder terminates — an unbounded one turns a deterministic
//! provider state into an infinite loop.

use mixdog_ai::providers::openai::persistent::DEADLINE_REACHED;
use mixdog_ai::providers::openai::persistent::DEADLINE_REASON;
use mixdog_core_api::domain::provider::StopReason;
use mixdog_core_api::domain::provider::ToolCall;

use crate::env::DrainStage;
use crate::env::Priority;
use crate::env::RetractReason;
use crate::env::Retracted;
use crate::env::RunEvent;
use crate::env::Stage;
use crate::env::StopVerdict;
use crate::env::TextRetraction;
use crate::env::Tone;
use crate::env::or_cancelled;
use crate::limits::MAX_OUTPUT_RECOVERY_LIMIT;
use crate::limits::MAX_OUTPUT_RESUME_PROMPT;
use crate::limits::REFUSAL_RECOVERY_PROMPT;
use crate::limits::STOP_CONTINUATION_LIMIT;
use crate::message::AgentMessage;
use crate::message::Source;
use crate::message::ToolKind;
use crate::notice_turn::NoticeTurn;
use crate::response::ModelResponse;
use crate::response::continuation_signal;
use crate::response::ends_turn;
use crate::response::intermediate_message;
use crate::response::is_incomplete;
use crate::response::is_output_limit;
use crate::response::stop_text;
use crate::run::AgentError;
use crate::run::Run;
use crate::todo::TODO_TOOL;

const EMPTY_NUDGE_MAX: u32 = 3;
const MAX_OUTPUT_EXHAUSTED_NOTICE: &str = "[mixdog-runtime] The model hit its output limit and the response stayed truncated after 3 recovery attempts.";
const STREAM_CUT_RESUME_PROMPT: &str = "[mixdog-runtime] The previous response was cut off by a network interruption mid-stream. Resume directly — no apology, no recap. Pick up exactly where the previous text stopped.";

/// What the loop does after a no-tool turn.
pub(crate) enum Outcome {
    /// The recovery appended to the transcript; send again.
    Continue,
    /// The terminal response, aggregated over the turn's segments.
    Break(Box<ModelResponse>),
}

/// Persistent reasoning's deadline ran out: the stop the provider gives a response it ended there.
pub(crate) fn deadline_reached(stop: Option<&StopReason>) -> bool {
    matches!(stop, Some(StopReason::Other(reason)) if reason.eq_ignore_ascii_case(DEADLINE_REASON))
}

/// Per-turn counters of the ladders and the caller-facing text aggregate.
#[derive(Default)]
pub struct NoToolState {
    max_output_recovery_count: u32,
    output_escalation_used: bool,
    refusal_retry_used: bool,
    empty_nudge_streak: u32,
    /// Turn continuations a Stop hook's block has made.
    pub(crate) stop_continuations: u32,
    /// The Stop hooks were asked for the ending the turn is taking (B-5: once for every completed turn).
    pub(crate) stop_asked: bool,
    provider_continuation_count: u32,
    /// Bounds a text-only continuation runaway.
    continuations_since_tool_batch: u32,
    /// Committed-but-unsealed text segments of this user turn.
    parts: Vec<String>,
    /// Segments before this index are answers the turn went on past.
    ended_parts_end: usize,
    /// Answers the turn went on past, one entry per tool boundary that sealed them, each as its
    /// runs of text in order.
    carried_answers: Vec<Vec<(String, Carried)>>,
    /// Indices into `parts` of the answers a completion reminder cut short.
    reminded_parts: Vec<usize>,
    /// The segments before this index of `parts` precede input taken into the turn.
    parts_before_input: usize,
    /// The newest kept answer was followed by nothing but todo bookkeeping.
    report_stands: bool,
    /// Set while nothing but the runtime's notices asked anything of the turn that is still to be answered.
    pub(crate) notice_turn: Option<NoticeTurn>,
    /// [`crate::notice_turn::owes_report`]
    owes_report: bool,
    /// Successful reactions: the input each was left against and whether it
    /// answered that input.
    reactions: Vec<(String, bool)>,
}

/// How a run of carried text stands in the caller's report.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Carried {
    Kept,
    /// A completion reminder cut it short and a tool call other than `todo` followed: a later
    /// answer replaces it.
    Cut,
    /// Only `todo` calls followed it, so the answer after them continues it; `reminded` says a completion reminder cut it
    /// short. Once another tool call or new input follows, a `reminded` run is [`Self::Cut`] and any other is no answer.
    Todo {
        reminded: bool,
    },
}

impl Carried {
    /// The run once something other than a `todo` call followed it; `None` for no answer.
    fn past_boundary(self) -> Option<Self> {
        match self {
            Self::Todo { reminded: true } => Some(Self::Cut),
            Self::Todo { reminded: false } => None,
            kept_or_cut => Some(kept_or_cut),
        }
    }
}

fn push_run(runs: &mut Vec<(String, Carried)>, text: &str, carried: Carried) {
    match runs.last_mut() {
        Some((run, flag)) if *flag == carried => run.push_str(text),
        _ => runs.push((text.to_owned(), carried)),
    }
}

pub(crate) fn join_reports<S: AsRef<str>>(parts: &[S]) -> String {
    parts.iter().map(|part| mixdog_js::js_trim(part.as_ref())).filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n\n")
}

impl Run {
    /// The run goes on a turn whose Stop hooks already made `made` continuations on another route: its own are counted
    /// on from there, within the turn's one budget.
    pub fn with_stop_continuations(mut self, made: u32) -> Self {
        self.no_tool.stop_continuations = made;
        self
    }

    /// What the turn's input says of it ([`NoticeTurn::started_by`]); `owes`: the session owes a report
    /// ([`crate::notice_turn::owes_report`]).
    pub fn with_notice_turn(mut self, turn: Option<NoticeTurn>, owes: bool) -> Self {
        (self.no_tool.notice_turn, self.no_tool.owes_report) = (turn, owes);
        self
    }
}

impl NoToolState {
    /// Input taken into the turn is new work: its outcome is the turn's, not
    /// the kept answer's.
    pub(crate) fn note_new_input(&mut self) {
        self.report_stands = false;
        self.end_todo_runs();
        self.parts_before_input = self.parts.len();
    }

    /// Something other than a `todo` call followed the carried runs: what only `todo` calls
    /// followed is no longer part of the next answer.
    fn end_todo_runs(&mut self) {
        for runs in &mut self.carried_answers {
            runs.retain_mut(|(_, carried)| match carried.past_boundary() {
                Some(next) => {
                    *carried = next;
                    true
                }
                None => false,
            });
        }
    }

    fn reset_output_limit(&mut self) {
        self.max_output_recovery_count = 0;
        self.output_escalation_used = false;
    }

    /// A turn that produced tool calls is never an empty contract violation,
    /// and it is real progress: a later output-limit cut starts a fresh ladder.
    pub(crate) fn note_tool_call_turn(&mut self) {
        self.empty_nudge_streak = 0;
        self.reset_output_limit();
    }

    pub(crate) fn report_stands(&self) -> bool {
        self.report_stands
    }

    pub(crate) fn provider_continuations(&self) -> u32 {
        self.provider_continuation_count
    }

    /// Every answer the turn went on past, for a turn that fails after them.
    pub(crate) fn ended_report(&self) -> String {
        // Every ended answer, the reminded ones too: a failed turn has no later answer to replace them.
        let mut all = self.carried(true);
        all.push(self.parts[..self.ended_parts_end.min(self.parts.len())].join(""));
        join_reports(&all)
    }

    /// The text each tool boundary sealed, its runs joined as they were written; `reminded` keeps
    /// the runs a completion reminder cut short.
    fn carried(&self, reminded: bool) -> Vec<String> {
        self.carried_answers
            .iter()
            .map(|runs| runs.iter().filter(|(_, carried)| reminded || *carried != Carried::Cut).map(|(text, _)| text.as_str()).collect())
            .collect()
    }

    /// The turn's own segments before `upto`, without the answers a completion reminder cut short,
    /// then `tail`; `None` when no answer was cut short.
    fn report_after_reminded(&self, upto: usize, tail: &str) -> Option<String> {
        if self.reminded_parts.is_empty() {
            return None;
        }
        let kept: String =
            self.parts[..upto].iter().enumerate().filter(|(index, _)| !self.reminded_parts.contains(index)).map(|(_, part)| part.as_str()).collect();
        Some(format!("{kept}{tail}"))
    }

    pub(crate) fn finalize(&self, response: ModelResponse) -> ModelResponse {
        let answered = {
            let own = response.report_content.as_deref().unwrap_or(&response.content);
            !mixdog_js::js_trim(own).is_empty()
        };
        self.finalize_as(response, answered)
    }

    /// `answered`: the response carries an answer of the agent's own, not only a runtime notice.
    fn finalize_as(&self, mut response: ModelResponse, answered: bool) -> ModelResponse {
        let own = response.report_content.clone().unwrap_or_else(|| response.content.clone());
        let earlier = join_reports(&self.carried(!answered));
        if earlier.is_empty() {
            return response;
        }
        response.report_content = Some(join_reports(&[earlier, own]));
        response
    }
}

impl Run {
    async fn commit_intermediate(&mut self, response: &ModelResponse) -> Result<bool, AgentError> {
        match intermediate_message(response) {
            Some(mut message) => {
                message.turn_reminder = self.last_reminder.clone();
                self.push(message).await?;
                Ok(true)
            }
            None => Ok(false),
        }
    }

    pub(crate) fn record_segment(&mut self, text: &str, committed: bool) {
        self.no_tool.parts.push(if committed { format!("{}\n\n", mixdog_js::js_trim_end(text)) } else { text.to_owned() });
        self.emit(RunEvent::AssistantText { text: text.to_owned(), committed });
    }

    async fn keep_ended_answer(&mut self, response: &ModelResponse, has_content: bool) -> Result<bool, AgentError> {
        if !self.commit_intermediate(response).await? || !has_content {
            return Ok(false);
        }
        self.record_segment(&response.content, true);
        self.no_tool.ended_parts_end = self.no_tool.parts.len();
        self.compaction_guard.record_progress();
        Ok(true)
    }

    /// `notice`: the terminal text is the runtime's notice, no answer of the model's: an earlier report a completion reminder
    /// cut short stands, and the notice follows it.
    fn finish_turn(&mut self, response: ModelResponse, notice: bool) -> ModelResponse {
        let answered = !notice && response.has_content();
        if answered {
            self.compaction_guard.record_progress();
        }
        let finalize = |state: &NoToolState, response| if notice { state.finalize_as(response, false) } else { state.finalize(response) };
        if self.no_tool.parts.is_empty() {
            return finalize(&self.no_tool, response);
        }
        let terminal = response.content.clone();
        let attempts = self.no_tool.max_output_recovery_count;
        // The lead's report has the last answer only: an answer a completion reminder cut short is
        // left out once this one answers (`content` keeps every segment for the transcript).
        let report_content = if answered { self.no_tool.report_after_reminded(self.no_tool.parts.len(), &terminal) } else { None };
        let aggregated = ModelResponse {
            content: format!("{}{terminal}", self.no_tool.parts.join("")),
            report_content,
            history_content: Some(terminal),
            max_output_recovery_attempts: (attempts > 0).then_some(attempts),
            ..response
        };
        finalize(&self.no_tool, aggregated)
    }

    /// The turn ends at its persistent deadline, whatever it left open: no completion reminder, queued input, Stop hook or
    /// recovery sends again. Calls the response made are the step the deadline let finish (some may already run, started
    /// as they streamed): they run as any batch does, their results go with the next turn's request, renewed after them,
    /// and the turn then says it stopped. The statement is the runtime's: it answers nothing, so a report stands before it.
    pub(crate) async fn end_at_deadline(&mut self, response: ModelResponse) -> Result<(), AgentError> {
        let (ended, notice) = if response.tool_calls.is_empty() {
            let own = response.content.strip_suffix(DEADLINE_REACHED).unwrap_or(&response.content);
            let notice = mixdog_js::js_trim(own).is_empty();
            (response, notice)
        } else {
            self.run_tool_phase(response.clone()).await?;
            self.until_saved().await?;
            // The calls' message holds the response's replay, reasoning and blocks: the statement is text alone, or history
            // would hold the calls twice.
            let statement = ModelResponse {
                content: DEADLINE_REACHED.to_owned(),
                reasoning: String::new(),
                tool_calls: Vec::new(),
                replay: Vec::new(),
                thinking_blocks: None,
                server_blocks: Vec::new(),
                ..response
            };
            (statement, true)
        };
        let ended = self.finish_turn(ended, notice);
        if !self.no_tool.stop_asked {
            self.hold_stop(None).await?;
        }
        self.response = Some(ended);
        Ok(())
    }

    pub(crate) async fn resolve_no_tool(&mut self, response: ModelResponse) -> Result<Outcome, AgentError> {
        let has_content = response.has_content();
        let output_limit = is_output_limit(response.stop.as_ref());
        if output_limit || (has_content && response.stream_cut) {
            return self.resolve_output_limit(response, has_content).await;
        }
        if response.stop == Some(StopReason::Refusal) {
            return self.resolve_refusal(response, has_content).await;
        }
        // Structural only: no lexical or progress-text heuristic is consulted.
        if continuation_signal(response.stop.as_ref()).is_some() && self.resume_continuation(&response, has_content).await? {
            return Ok(Outcome::Continue);
        }
        // Hidden roles define a different output contract: a text-only or
        // empty terminal turn is the correct shape for them. Nor does a turn
        // whose kept answer only todo bookkeeping followed: that answer is its
        // reply. Nor does one that only notices started: nobody waits for it.
        let unasked = self.no_tool.notice_turn.is_some() && ends_turn(response.stop.as_ref());
        if !has_content && !self.config.hidden_agent && !self.reaction_answers_latest() && !self.no_tool.report_stands && !unasked {
            return self.nudge_empty_turn(response).await;
        }
        // Pending-input rule: queued user input is folded into the turn
        // before terminal completion. Commit the terminal text first.
        let merged = self.take_steering(DrainStage::Terminal, Priority::Next).await?;
        if !merged.is_empty() {
            self.keep_ended_answer(&response, has_content).await?;
            // What was asked so far is answered: where only notices follow, nobody waits for more.
            if ends_turn(response.stop.as_ref()) {
                self.no_tool.notice_turn = Some(NoticeTurn::after_answer(self.no_tool.owes_report));
            }
            self.inject_steering(merged, DrainStage::Terminal).await?;
            self.no_tool.empty_nudge_streak = 0;
            self.no_tool.reset_output_limit();
            return Ok(Outcome::Continue);
        }
        let completion = or_cancelled(&self.cancel, self.env.guards.completion_reminder(self.turn_limit_noticed)).await.ok_or(AgentError::Aborted)?;
        if let Some(reminder) = completion {
            // Every segment since the previous ended answer is this answer (an output cut splits one).
            let from = self.no_tool.ended_parts_end;
            if self.keep_ended_answer(&response, has_content).await? {
                self.no_tool.report_stands = true;
                let to = self.no_tool.parts.len();
                self.no_tool.reminded_parts.extend(from..to);
            }
            self.push(AgentMessage::user(reminder)).await?;
            return Ok(Outcome::Continue);
        }
        if self.hold_stop(Some((&response, has_content))).await? {
            return Ok(Outcome::Continue);
        }
        Ok(Outcome::Break(Box::new(self.finish_turn(response, false))))
    }

    pub(crate) async fn hold_stop(&mut self, ended: Option<(&ModelResponse, bool)>) -> Result<bool, AgentError> {
        let Some(hooks) = self.env.hooks.clone() else { return Ok(false) };
        let active = self.no_tool.stop_continuations > 0;
        let verdict = or_cancelled(&self.cancel, hooks.on_stop(active)).await.ok_or(AgentError::Aborted)?;
        // The hooks learn what became of their verdict before anything else can end the turn.
        let continued = matches!(verdict, StopVerdict::Continue(_)) && ended.is_some() && self.no_tool.stop_continuations < STOP_CONTINUATION_LIMIT;
        hooks.stop_settled(continued);
        let (warning, notice) = match (verdict, ended) {
            (StopVerdict::Proceed, _) => {
                self.no_tool.stop_asked = true;
                return Ok(false);
            }
            (StopVerdict::Ignored { message, notice }, _) => (message, notice),
            (StopVerdict::Continue(reason), None) => (
                format!("A Stop hook blocked the stop of a turn that cannot go on; it is ignored: {reason}"),
                crate::env::NoticePayload::new("stop-hook-cannot-continue").detail(reason),
            ),
            (StopVerdict::Continue(_), Some(_)) if self.no_tool.stop_continuations >= STOP_CONTINUATION_LIMIT => (
                format!("A Stop hook blocked the stop again after {STOP_CONTINUATION_LIMIT} continuations in this turn; the turn ends."),
                crate::env::NoticePayload::new("stop-hook-limit-reached").param("limit", STOP_CONTINUATION_LIMIT.to_string()),
            ),
            (StopVerdict::Continue(reason), Some((response, has_content))) => {
                self.no_tool.stop_continuations += 1;
                if self.keep_ended_answer(response, has_content).await? {
                    self.no_tool.report_stands = true;
                }
                self.push(AgentMessage::sourced(Source::Hook, format!("<system-reminder>\nStop hook: {reason}\n</system-reminder>"))).await?;
                return Ok(true);
            }
        };
        self.no_tool.stop_asked = true;
        self.emit(RunEvent::Stage(Stage::CodedNotice { message: warning, tone: Tone::Warn, notice }));
        Ok(false)
    }

    async fn resolve_output_limit(&mut self, response: ModelResponse, has_content: bool) -> Result<Outcome, AgentError> {
        if !self.no_tool.output_escalation_used && is_output_limit(response.stop.as_ref()) {
            self.no_tool.output_escalation_used = true;
            if let Some(limit) = self.config.escalated_max_output_tokens.filter(|l| *l > 0)
                && self.withdraw_streamed_text()
            {
                self.max_output_override = Some(limit);
                return Ok(Outcome::Continue);
            }
        }
        if has_content {
            self.record_segment(&response.content, false);
        }
        if self.no_tool.max_output_recovery_count < MAX_OUTPUT_RECOVERY_LIMIT {
            // The partial assistant turn must be visible to the model so it
            // can resume at the exact cutoff; an empty cut has no output to
            // keep.
            if has_content && self.commit_intermediate(&response).await? {
                self.compaction_guard.record_progress();
            }
            self.no_tool.max_output_recovery_count += 1;
            let attempt = self.no_tool.max_output_recovery_count;
            let prompt = if response.stream_cut {
                AgentMessage::sourced(Source::StreamCutRecovery, STREAM_CUT_RESUME_PROMPT)
            } else {
                AgentMessage::sourced(Source::MaxOutputRecovery, MAX_OUTPUT_RESUME_PROMPT)
            };
            self.push(prompt.with_attempt(attempt)).await?;
            return Ok(Outcome::Continue);
        }
        if has_content {
            self.compaction_guard.record_progress();
        }
        let terminal = if has_content { format!("{}\n\n{MAX_OUTPUT_EXHAUSTED_NOTICE}", response.content) } else { MAX_OUTPUT_EXHAUSTED_NOTICE.to_owned() };
        let parts = &self.no_tool.parts;
        let upto = parts.len() - usize::from(has_content);
        let earlier = parts[..upto].join("");
        let gap = if !earlier.is_empty() && !has_content { "\n\n" } else { "" };
        let attempts = self.no_tool.max_output_recovery_count;
        // The notice is the runtime's, not an answer: it replaces a reminded answer only when text
        // of the agent's own followed that answer, in this cut or an earlier one.
        let after_reminded = self.no_tool.reminded_parts.iter().max().map_or(0, |last| last + 1).min(upto);
        let answered = has_content || parts[after_reminded..upto].iter().any(|part| !mixdog_js::js_trim(part).is_empty());
        let report_content = if answered { self.no_tool.report_after_reminded(upto, &format!("{gap}{terminal}")) } else { None };
        let ended = ModelResponse {
            content: format!("{earlier}{gap}{terminal}"),
            report_content,
            history_content: Some(terminal),
            max_output_recovery_attempts: Some(attempts),
            ..response
        };
        Ok(Outcome::Break(Box::new(self.no_tool.finalize_as(ended, answered))))
    }

    /// The escalation discards the cut response, so what it already put on
    /// the live stream must be withdrawn; text the owner cannot withdraw would
    /// be shown twice, so that case does not escalate.
    fn withdraw_streamed_text(&self) -> bool {
        let chars = self.last_streamed_chars;
        if chars == 0 {
            return true;
        }
        self.env.observer.retract_text(TextRetraction { chars, reasoning: false, reason: RetractReason::OutputLimitEscalation }) == Retracted::Withdrawn
    }

    /// One context-changing retry after a safety-classifier stop.
    async fn resolve_refusal(&mut self, response: ModelResponse, has_content: bool) -> Result<Outcome, AgentError> {
        if self.no_tool.refusal_retry_used {
            return Ok(Outcome::Break(Box::new(self.no_tool.finalize(response))));
        }
        self.no_tool.refusal_retry_used = true;
        // Harmless narration before the classifier ended the turn is kept, but
        // never mistaken for a successful completion.
        if has_content && self.commit_intermediate(&response).await? {
            self.record_segment(&response.content, true);
        }
        self.push(AgentMessage::sourced(Source::RefusalRecovery, REFUSAL_RECOVERY_PROMPT).with_attempt(1)).await?;
        Ok(Outcome::Continue)
    }

    /// Structured provider continuations (`pause_turn`): honored, but they
    /// must not sustain an unbounded text-only loop. The text is mid-turn
    /// output: committed exactly once, sampling resumes in the same turn.
    async fn resume_continuation(&mut self, response: &ModelResponse, has_content: bool) -> Result<bool, AgentError> {
        if self.no_tool.continuations_since_tool_batch >= self.config.continuation_no_tool_limit.max(1) {
            return Ok(false);
        }
        if !self.commit_intermediate(response).await? {
            return Ok(false);
        }
        if has_content {
            self.record_segment(&response.content, true);
            self.compaction_guard.record_progress();
        }
        self.no_tool.provider_continuation_count += 1;
        self.no_tool.continuations_since_tool_batch += 1;
        self.no_tool.empty_nudge_streak = 0;
        self.no_tool.reset_output_limit();
        Ok(true)
    }

    async fn nudge_empty_turn(&mut self, response: ModelResponse) -> Result<Outcome, AgentError> {
        self.no_tool.empty_nudge_streak += 1;
        let streak = self.no_tool.empty_nudge_streak;
        if streak > EMPTY_NUDGE_MAX {
            return Ok(Outcome::Break(Box::new(self.no_tool.finalize(response))));
        }
        let text = match response.stop.as_ref().filter(|stop| is_incomplete(Some(stop))) {
            Some(stop) => format!(
                "[mixdog-runtime] Empty incomplete turn (stopReason={}). Return the remaining final handoff; use tools only for required evidence still missing.",
                stop_text(stop)
            ),
            None => format!(
                "[mixdog-runtime] Empty response ({streak}/{EMPTY_NUDGE_MAX}). Return final text, or use tools only for required evidence still missing."
            ),
        };
        self.push(AgentMessage::user(text)).await?;
        Ok(Outcome::Continue)
    }

    /// A tool batch ran with `calls`, which the model sent with the text `said`; its result
    /// messages start at `results_from`. `wraps_up`: the turn is at its end or was told to reply now, so the note about the
    /// todo list, which says to keep working, waits for a later turn.
    pub(crate) async fn note_tool_batch_completed(&mut self, calls: &[ToolCall], said: &str, results_from: usize, wraps_up: bool) -> Result<(), AgentError> {
        self.no_tool.continuations_since_tool_batch = 0;
        let results = self.messages[results_from..].to_vec();
        let (execution, _, _) = self.execution_view(calls);
        or_cancelled(&self.cancel, self.env.guards.note_tool_batch(&execution, &results)).await.ok_or(AgentError::Aborted)?;
        if !wraps_up && self.tools.get(TODO_TOOL).is_some() {
            let note = or_cancelled(&self.cancel, self.env.guards.stale_note(&execution, &results)).await.ok_or(AgentError::Aborted)?;
            if let Some(note) = note {
                self.push(AgentMessage::sourced(Source::Hook, note)).await?;
            }
        }
        let todo_only = calls.iter().all(|call| call.name == TODO_TOOL);
        if !todo_only {
            self.no_tool.end_todo_runs();
        }
        let end = self.no_tool.ended_parts_end.min(self.no_tool.parts.len());
        let before_input = self.no_tool.parts_before_input;
        // One entry per run of segments with the same flag, so the order of the answers holds.
        let mut runs: Vec<(String, Carried)> = Vec::new();
        for (index, part) in self.no_tool.parts.iter().enumerate() {
            let reminded = self.no_tool.reminded_parts.contains(&index);
            let carried = if index < end && !reminded { Carried::Kept } else { Carried::Todo { reminded } };
            let carried = if todo_only && index >= before_input { Some(carried) } else { carried.past_boundary() };
            if let Some(carried) = carried {
                push_run(&mut runs, part, carried);
            }
        }
        if todo_only && !mixdog_js::js_trim(said).is_empty() {
            push_run(&mut runs, &format!("{}\n\n", mixdog_js::js_trim_end(said)), Carried::Todo { reminded: false });
        }
        if !runs.is_empty() {
            self.no_tool.carried_answers.push(runs);
        }
        self.no_tool.reminded_parts.clear();
        self.no_tool.ended_parts_end = 0;
        self.no_tool.parts_before_input = 0;
        if !todo_only {
            self.no_tool.report_stands = false;
        }
        // The UI sealed its streaming row at a tool boundary; earlier
        // committed parts must not re-prepend at terminal.
        self.no_tool.parts.clear();
        let edited = execution.iter().any(|call| {
            self.messages[results_from..].iter().any(|m| {
                m.tool_call_id() == Some(call.id.as_str())
                    && m.tool_kind == Some(ToolKind::Normal)
                    && crate::limits::is_committed_file_edit(&call.name, &call.arguments, m.ui_diff.as_deref(), Some(&m.text()))
            })
        });
        if edited {
            self.compaction_guard.record_progress();
        }
        self.note_batch_reactions(calls, results_from);
        Ok(())
    }

    fn latest_input(&self) -> Option<&AgentMessage> {
        let reactions = self.env.reactions.as_ref()?;
        self.messages.iter().rev().find(|m| reactions.is_reactable(m) || reactions.room_row(m).is_some())
    }

    fn latest_input_id(&self) -> String {
        self.latest_input().and_then(|m| m.message_id.clone()).unwrap_or_default()
    }

    /// A reaction exempts the input only while no newer input arrived since it
    /// landed and it answered that input.
    pub(crate) fn reaction_answers_latest(&self) -> bool {
        let id = self.latest_input_id();
        self.no_tool.reactions.iter().any(|(input, answered)| *answered && *input == id)
    }

    /// What this batch's react calls hit, from the target each recorded. Every
    /// record is consumed; a success that recorded none exempts nothing.
    fn note_batch_reactions(&mut self, calls: &[ToolCall], results_from: usize) {
        let Some(reactions) = self.env.reactions.clone() else {
            return;
        };
        let input_id = self.latest_input_id();
        let input_row = self.latest_input().and_then(|m| reactions.room_row(m));
        let mut hits = Vec::new();
        for call in calls.iter().filter(|c| reactions.is_reaction_call(c)) {
            let target = reactions.take_target(&call.id);
            let succeeded = self.messages[results_from..].iter().any(|m| m.tool_call_id() == Some(call.id.as_str()) && m.tool_kind == Some(ToolKind::Normal));
            let Some(target) = target.filter(|_| succeeded) else {
                continue;
            };
            let answered =
                if target.room { input_row.as_deref() == Some(target.message_id.as_str()) } else { !input_id.is_empty() && target.message_id == input_id };
            hits.push((input_id.clone(), answered));
        }
        self.no_tool.reactions.extend(hits);
    }
}
