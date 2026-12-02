//! Writing the conversation summary: batching a long conversation through the
//! summary model, the route plan (which model writes it), and the fork of the
//! session's cached request.
//!
//! The model call itself, the route lookups and the saved request to fork are
//! the host's: [`SummarySender`], [`RouteResolver`] and [`ForkSource`].

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_core_api::domain::provider::Usage;

use super::conversation::chunk;
use super::conversation::code_point_end;
use super::estimate::MessageMeter;
use super::execution_tail::MessageRows;
use super::fresh::FreshContext;
use super::fresh::effective_budget;
use super::fresh::split_fresh_source;
use super::summary::COMPACTION_SYSTEM_PROMPT;
use super::summary::EnforcedSummary;
use super::summary::HandoffMeta;
use super::summary::SUMMARY_INPUT_MAX_UTF16_UNITS;
use super::summary::enforce_compact_summary_schema;
use super::summary::extract_response_text;
use super::summary::fit_compaction_prompt;
use super::summary::fit_generated_handoff_message;
use super::text_utils::extract_text;
use crate::env::CompactError;
use crate::env::CompactRoute;
use crate::message::AgentMessage;
use crate::one_shot::CallShape;
use crate::response::is_output_limit;
use crate::response::stop_text;
use mixdog_core_api::domain::provider::Role;
use mixdog_core_api::domain::provider::StopReason;

/// The output room the window budget keeps for a summary, and the cap an isolated summary request carries on the
/// providers Node's reached (every one but Anthropic's, see `summarize_on_route`).
pub const SUMMARY_OUTPUT_TOKENS: u64 = 4_096;
const COMPACTION_PROMPT_HEADROOM: f64 = 0.85;
const CONTINUED_SUFFIX: &str = "\n[continued in next batch]";
const CONTINUATION_PREFIX: &str = "[continuation of ";
const MIN_CONTINUATION_SLICE_UNITS: usize = 128;
/// Conservative window used when a non-session route's model is missing from
/// the catalog (`context_window == 0`), so compaction still batches safely
/// without borrowing a larger source session's window.
const UNKNOWN_ROUTE_CONTEXT_WINDOW: u64 = 32_768;
/// `HANDOFF_TIMEOUT_MAX_MS` (`session/compact/constants.mjs`): the summary's deadline when the session states none.
pub const HANDOFF_TIMEOUT_MAX_MS: u64 = 300_000;
/// The reason `AbortSignal.timeout` aborts with: the failure of a summary past its deadline.
const SUMMARY_TIMED_OUT: &str = "The operation was aborted due to timeout";

#[derive(Debug)]
pub enum SummaryFailure {
    /// The summary request itself overflowed the model window.
    Overflow(String),
    /// Out of quota, unavailable to the account, or not found: the next
    /// route can still summarize. Set by the sender from the typed error.
    NextRoute(String),
    /// The call was cancelled: the abort propagates, no route is tried after it.
    Aborted,
    Failed(String),
}

/// Node `fallsToNextRoute`: a failure out of quota, unavailable to the account or naming a model
/// that is not found lets the next route still summarize, wherever it arose (the send, or the
/// route's provider init).
pub fn falls_to_next_route(code: Option<&str>, status: Option<u16>, quota: bool) -> bool {
    matches!(code, Some("provider_accounts_exhausted" | "model_not_found")) || matches!(status, Some(429 | 404)) || quota
}

/// A failure of a route step classified by [`falls_to_next_route`].
pub fn route_failure(message: String, code: Option<&str>, status: Option<u16>, quota: bool) -> SummaryFailure {
    if falls_to_next_route(code, status, quota) { SummaryFailure::NextRoute(message) } else { SummaryFailure::Failed(message) }
}

impl From<SummaryFailure> for CompactError {
    fn from(failure: SummaryFailure) -> Self {
        match failure {
            SummaryFailure::Overflow(text) => Self::Overflow(text),
            SummaryFailure::Aborted => Self::Aborted,
            SummaryFailure::NextRoute(text) | SummaryFailure::Failed(text) => Self::Failed(text),
        }
    }
}

/// One summary call: an independent request, never a continuation of the
/// source conversation's effort history, provider state or callbacks.
#[derive(Clone, Debug)]
pub struct SummaryCall {
    pub model: String,
    /// `None`: the model's own output limit.
    pub max_output_tokens: Option<u64>,
    pub fast: bool,
    /// Request kind, effort, 529 retry and cache choice of the step making the call.
    pub shape: CallShape,
}

pub struct SummaryResponse {
    pub text: String,
    /// The model answered with a tool call instead of text.
    pub tool_call: bool,
    /// Why the model stopped; `None` when the provider did not say.
    pub stop: Option<StopReason>,
    pub usage: Option<Usage>,
    /// The usage convention of the adapter that sent this request.
    pub input_excludes_cache: bool,
}

/// Sends one summary request (system prompt + user prompt, no tools) with the
/// standard provider recovery. Cancel-safe.
#[async_trait]
pub trait SummarySender: Send + Sync {
    async fn send(&self, system: &str, prompt: &str, call: &SummaryCall) -> Result<SummaryResponse, SummaryFailure>;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RouteStep {
    /// The conversation's own model.
    Session,
    /// The Maintainer's model.
    Maintainer,
    /// The subscription provider's lighter model.
    Lighter,
}

impl RouteStep {
    /// `summaryRoute` (`fresh-context.mjs`): the name the pass records for the step.
    pub fn name(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Maintainer => "maintenance",
            Self::Lighter => "lighter",
        }
    }
}

pub struct SummaryRoute {
    pub step: RouteStep,
    pub provider_name: String,
    pub model: String,
    /// The window the summary request must fit.
    pub context_window: u64,
    /// Provider token-count calibration (see `providerTokenCalibration`).
    pub calibration: f64,
    pub fast: bool,
    /// The route's own effort (the room Maintainer's); `None` where the step names none.
    pub effort: Option<String>,
    pub sender: Arc<dyn SummarySender>,
}

#[async_trait]
pub trait RouteResolver: Send + Sync {
    /// The route of a step; `None` when it is unavailable and the next one runs.
    async fn resolve(&self, step: RouteStep) -> Result<Option<SummaryRoute>, SummaryFailure>;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum SummaryMode {
    #[default]
    Smart,
    Maintainer,
    Session,
}

impl SummaryMode {
    /// The saved `compaction.summaryMode`; the previous release's boolean
    /// `useMaintainer:false` reads as `self`, true or absent as `smart`.
    pub fn normalize(summary_mode: Option<&str>, use_maintainer: Option<bool>) -> Self {
        match summary_mode {
            Some("smart") => Self::Smart,
            Some("maintainer") => Self::Maintainer,
            Some("self") => Self::Session,
            _ if use_maintainer == Some(false) => Self::Session,
            _ => Self::Smart,
        }
    }
}

/// The routes of a summary in the order they are tried; the conversation's own model is always the last step.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Plan {
    /// The conversation's cached request is forked before any route's own request. A fork that writes no summary
    /// leaves the isolated request, which reads no cache, to the routes in their order.
    pub fork_first: bool,
    pub steps: Vec<RouteStep>,
}

pub fn plan(mode: SummaryMode, warm: bool) -> Plan {
    match mode {
        SummaryMode::Maintainer => Plan { fork_first: false, steps: vec![RouteStep::Maintainer, RouteStep::Session] },
        SummaryMode::Smart => Plan { fork_first: warm, steps: vec![RouteStep::Maintainer, RouteStep::Lighter, RouteStep::Session] },
        SummaryMode::Session => Plan { fork_first: false, steps: vec![RouteStep::Session] },
    }
}

#[derive(Default, Clone, Debug)]
pub struct Generated {
    pub summary: String,
    /// A section was completed by the schema repair, as Node's `enforceCompactSummarySchema` does.
    pub repaired: bool,
    /// The stop of the call that wrote it (the last one of a batched run).
    pub stop: Option<StopReason>,
    pub usage: Option<Usage>,
    /// The usage convention of the adapter that sent the summary requests the usage sums.
    pub input_excludes_cache: bool,
    pub calls: u32,
    /// `shared-prefix` or `isolated`.
    pub mode: &'static str,
    pub shared_prefix_fallback: Option<&'static str>,
    /// `diagnostics.durationMs`: whole milliseconds from the start of the request that wrote the summary.
    pub duration_ms: f64,
    /// The provider and model of the route that wrote it (set by [`summarize_on_plan`]).
    pub provider_name: String,
    pub model: String,
}

/// Whole milliseconds since `started` (a `Date.now()` difference).
pub(crate) fn elapsed_ms(started: tokio::time::Instant) -> f64 {
    started.elapsed().as_millis() as f64
}

/// Natural end stops for an isolated summary; refused, empty, or output-limit-truncated answers fail this route.
/// The chat-shaped wires (openai-chat, cursor, devin) carry their natural end verbatim as `stop`.
fn natural_summary_stop(stop: Option<&StopReason>) -> bool {
    matches!(stop, None | Some(StopReason::EndTurn | StopReason::StopSequence)) || matches!(stop, Some(StopReason::Other(value)) if value == "stop")
}

/// On the warm-fork path, a length-limited answer can still supply a handoff (repaired if it has text,
/// or falling back to an isolated request as `"empty"` when it has none).
fn usable_fork_stop(stop: Option<&StopReason>) -> bool {
    natural_summary_stop(stop) || is_output_limit(stop)
}

fn accept_isolated_summary(response: &SummaryResponse, source: &[AgentMessage], active_request: Option<&str>) -> Result<EnforcedSummary, SummaryFailure> {
    let stop = response.stop.as_ref().map_or_else(|| "unreported".to_owned(), stop_text);
    let output_tokens = response.usage.as_ref().map_or(0, |u| u.output_tokens);
    let reject = |why: &str| {
        SummaryFailure::NextRoute(format!(
            "compact summary rejected: {why} (stop={stop}, output_tokens={output_tokens}); the conversation and the previous summary are kept"
        ))
    };
    if response.tool_call {
        return Err(reject("the model answered with a tool call"));
    }
    if is_output_limit(response.stop.as_ref()) {
        return Err(reject("the answer was truncated by the output limit"));
    }
    if !natural_summary_stop(response.stop.as_ref()) {
        return Err(reject("the answer did not end naturally"));
    }
    let raw = extract_response_text(&response.text);
    if raw.is_empty() {
        // Node's own text for it (`generateFreshHandoffSummary`): recorded as the compaction's error.
        return Err(SummaryFailure::NextRoute("generateFreshHandoffSummary: summary provider returned empty output".into()));
    }
    let tail: Vec<AgentMessage> = active_request.into_iter().map(AgentMessage::user).collect();
    Ok(enforce_compact_summary_schema(&raw, source, &tail))
}

fn accept_fork_summary(response: &SummaryResponse, source: &[AgentMessage], active_request: Option<&str>) -> Result<EnforcedSummary, SummaryFailure> {
    let stop = response.stop.as_ref().map_or_else(|| "unreported".to_owned(), stop_text);
    let output_tokens = response.usage.as_ref().map_or(0, |u| u.output_tokens);
    let reject = |why: &str| {
        SummaryFailure::Failed(format!(
            "compact summary rejected: {why} (stop={stop}, output_tokens={output_tokens}); the conversation and the previous summary are kept"
        ))
    };
    if response.tool_call {
        return Err(reject("the model answered with a tool call"));
    }
    if !usable_fork_stop(response.stop.as_ref()) {
        return Err(reject("the answer did not end naturally"));
    }
    let raw = extract_response_text(&response.text);
    if raw.is_empty() {
        return Err(SummaryFailure::Failed("generateFreshHandoffSummary: summary provider returned empty output".into()));
    }
    let tail: Vec<AgentMessage> = active_request.into_iter().map(AgentMessage::user).collect();
    Ok(enforce_compact_summary_schema(&raw, source, &tail))
}

fn add_usage(total: Option<Usage>, add: Option<&Usage>) -> Option<Usage> {
    let Some(add) = add else { return total };
    let first = total.is_none();
    let mut total = total.unwrap_or_default();
    total.input_tokens += add.input_tokens;
    total.output_tokens += add.output_tokens;
    total.cache_read_tokens += add.cache_read_tokens;
    total.cache_write_tokens += add.cache_write_tokens;
    total.cache_write_1h_tokens += add.cache_write_1h_tokens;
    if first {
        // The first figure is the aggregate so far, not a combination with nothing.
        total.reasoning_tokens = add.reasoning_tokens;
        total.reasoning_incomplete = add.reasoning_incomplete;
    } else {
        total.combine_reasoning(add);
    }
    Some(total)
}

fn merge_prior_spend(done: &mut Generated, prior: Vec<ForkSpend>) {
    if prior.is_empty() {
        return;
    }
    if done.usage.is_none() {
        done.input_excludes_cache = prior[0].input_excludes_cache;
    }
    let target = done.input_excludes_cache;
    let mut total = done.usage.take();
    for spend in prior {
        let restated = spend.restated(target);
        total = add_usage(total, Some(&restated));
    }
    done.usage = total;
}

pub struct HandoffInput<'a> {
    pub sender: &'a dyn SummarySender,
    pub model: &'a str,
    pub provider_name: Option<&'a str>,
    pub budget_tokens: u64,
    pub reserve_tokens: u64,
    /// The summary model's own input budget, split into batches when the
    /// conversation is larger.
    pub input_budget_tokens: u64,
    /// `None`: the model's own output limit.
    pub max_output_tokens: Option<u64>,
    pub fast: bool,
    /// Active user request passed as orientation in the first batch only,
    /// and to schema repair on every batch.
    pub active_request: Option<&'a str>,
    /// Per-call deadline for each batch request; `None` applies no timeout.
    pub call_timeout: Option<std::time::Duration>,
}

type Fit<'a> = dyn Fn(&[AgentMessage], Option<&str>, Option<&str>) -> Option<String> + 'a;

/// The largest complete next batch that fits beside the previous summary.
/// Each call advances the source cursor, so a failed input cannot loop.
fn fit_next_batch(fit: &Fit<'_>, head: &[AgentMessage], offset: usize, previous: Option<&str>, orientation: Option<&str>) -> (Option<String>, usize) {
    let all = fit(&head[offset..], previous, orientation);
    if all.is_some() {
        return (all, head.len());
    }
    let (mut low, mut high, mut end) = (offset + 1, head.len(), offset);
    let mut prompt = None;
    while low <= high {
        let mid = (low + high) / 2;
        match fit(&head[offset..mid], previous, orientation) {
            Some(candidate) => {
                prompt = Some(candidate);
                end = mid;
                low = mid + 1;
            }
            None => {
                if mid == 0 {
                    break;
                }
                high = mid - 1;
            }
        }
    }
    (prompt, end)
}

fn continuation_header(text: &str) -> String {
    if let Some(first_line) = text.lines().next() {
        if first_line.starts_with(CONTINUATION_PREFIX) {
            return format!("{first_line}\n");
        }
        if let Some(inner) = first_line.strip_prefix("[tool call: ").and_then(|s| s.strip_suffix(']')) {
            return format!("[continuation of tool call: {inner}]\n");
        }
    }
    "[continuation of previous record]\n".to_owned()
}

fn message_with_role(role: Role, text: String) -> AgentMessage {
    if role == Role::User { AgentMessage::user(text) } else { AgentMessage::assistant(text, Vec::new()) }
}

/// Splits one record that cannot fit whole into a fitting prefix piece (for
/// this batch) and a continuation-labelled remainder (for the next batch).
/// Returns `None` when even a minimal slice cannot fit on this route.
fn fit_split_record(fit: &Fit<'_>, record: &AgentMessage, previous: Option<&str>, orientation: Option<&str>) -> Option<(AgentMessage, AgentMessage, String)> {
    let role = record.role();
    let full_text = extract_text(record);
    let (existing_header, body) = if full_text.starts_with(CONTINUATION_PREFIX)
        && let Some(nl) = full_text.find('\n')
    {
        (&full_text[..=nl], &full_text[nl + 1..])
    } else {
        ("", full_text.as_str())
    };
    let units: Vec<u16> = body.encode_utf16().collect();
    if units.len() <= MIN_CONTINUATION_SLICE_UNITS {
        return None;
    }
    let build_piece = |cut: usize| -> AgentMessage {
        let slice = String::from_utf16_lossy(&units[..cut]);
        message_with_role(role, format!("{existing_header}{slice}{CONTINUED_SUFFIX}"))
    };
    let mut best: Option<(usize, AgentMessage, String)> = None;
    let mut lo = MIN_CONTINUATION_SLICE_UNITS;
    let mut hi = units.len() - 1;
    while lo <= hi {
        let mid = (lo + hi) / 2;
        let snapped = code_point_end(&units, mid);
        if snapped < MIN_CONTINUATION_SLICE_UNITS {
            lo = mid + 1;
            continue;
        }
        let piece = build_piece(snapped);
        if let Some(prompt) = fit(std::slice::from_ref(&piece), previous, orientation) {
            best = Some((snapped, piece, prompt));
            lo = mid + 1;
        } else {
            if mid == 0 {
                break;
            }
            hi = mid - 1;
        }
    }
    let (mut cut, mut piece, mut prompt) = best?;
    let line_floor = (cut * 4 / 5).max(MIN_CONTINUATION_SLICE_UNITS);
    if let Some(pos) = units[..cut].iter().rposition(|&u| u == b'\n' as u16)
        && pos + 1 >= line_floor
    {
        let lined_piece = build_piece(pos + 1);
        if let Some(lined_prompt) = fit(std::slice::from_ref(&lined_piece), previous, orientation) {
            cut = pos + 1;
            piece = lined_piece;
            prompt = lined_prompt;
        }
    }
    let next_header = continuation_header(&full_text);
    let remainder = message_with_role(role, format!("{next_header}{}", String::from_utf16_lossy(&units[cut..])));
    Some((piece, remainder, prompt))
}

/// Writes the handoff summary of `messages`, feeding the history through the
/// summary model in budget-fitting batches; each call carries the running
/// summary as its previous-summary context.
pub async fn generate_fresh_handoff_summary(ctx: &FreshContext<'_>, messages: &[AgentMessage], input: &HandoffInput<'_>) -> Result<Generated, SummaryFailure> {
    let mut spent = Vec::new();
    generate_fresh_handoff_summary_inner(ctx, messages, input, &mut spent).await
}

async fn generate_fresh_handoff_summary_inner(
    ctx: &FreshContext<'_>,
    messages: &[AgentMessage],
    input: &HandoffInput<'_>,
    spent: &mut Vec<ForkSpend>,
) -> Result<Generated, SummaryFailure> {
    let started = tokio::time::Instant::now();
    let meter: &MessageMeter<'_> = ctx.tail.meter;
    let rows: &dyn MessageRows = ctx.tail.rows;
    let budget = effective_budget(input.budget_tokens, input.reserve_tokens).map_err(|e| SummaryFailure::Failed(e.message().to_owned()))?;
    let source = split_fresh_source(ctx, messages).await;
    let mut head = source.live.clone();
    let mut previous: Option<String> = source.previous_summary.as_ref().map(AgentMessage::text);
    if head.is_empty() && previous.is_none() {
        return Err(SummaryFailure::Failed("generateFreshHandoffSummary: no compactable session history".into()));
    }
    let base = if input.input_budget_tokens > 0 { input.input_budget_tokens } else { budget };
    let call_budget = ((base as f64 * COMPACTION_PROMPT_HEADROOM).floor() as u64).max(1);
    let fit = |items: &[AgentMessage], prev: Option<&str>, active: Option<&str>| {
        fit_compaction_prompt(meter, items, prev, active, call_budget, SUMMARY_INPUT_MAX_UTF16_UNITS)
    };
    if let Some(prev) = previous.as_deref()
        && fit(&[], Some(prev), input.active_request).is_none()
    {
        let mut chunks = chunk(Role::Assistant, prev);
        chunks.extend(head);
        head = chunks;
        previous = None;
    }
    let call = SummaryCall { model: input.model.to_owned(), max_output_tokens: input.max_output_tokens, fast: input.fast, shape: CallShape::compaction() };
    let mut run = Generated { mode: "isolated", ..Generated::default() };
    let mut offset: usize = 0;
    loop {
        let orientation = (run.calls == 0).then_some(input.active_request).flatten();
        let (prompt, end) = fit_next_batch(&fit, &head, offset, previous.as_deref(), orientation);
        let (prompt, next_offset, remainder, sent_slice): (String, usize, Option<AgentMessage>, Vec<AgentMessage>) =
            if let Some(prompt) = prompt.filter(|_| !(end == offset && offset < head.len())) {
                let slice = head[offset..end].to_vec();
                (prompt, end, None, slice)
            } else if offset < head.len()
                && let Some((piece, remainder, prompt)) = fit_split_record(&fit, &head[offset], previous.as_deref(), orientation)
            {
                (prompt, offset, Some(remainder), vec![piece])
            } else {
                return Err(SummaryFailure::Overflow(format!("generateFreshHandoffSummary: complete source cannot fit call budget={call_budget}")));
            };
        let send = input.sender.send(COMPACTION_SYSTEM_PROMPT, &prompt, &call);
        let response = match input.call_timeout {
            Some(limit) => before_deadline(limit, send).await??,
            None => send.await?,
        };
        if let Some(call_spend) = ForkSpend::of(&response) {
            spent.push(call_spend);
        }
        let accepted = accept_isolated_summary(&response, &sent_slice, input.active_request)?;
        run.summary = accepted.summary;
        run.repaired |= accepted.repaired;
        run.stop = response.stop.clone();
        run.usage = add_usage(run.usage, response.usage.as_ref());
        run.input_excludes_cache = response.input_excludes_cache;
        run.calls += 1;
        previous = Some(run.summary.clone());
        if let Some(remainder) = remainder {
            head[offset] = remainder;
        } else {
            offset = next_offset;
        }
        if offset >= head.len() {
            break;
        }
    }
    let message =
        fit_generated_handoff_message(meter, rows, &source.live, &run.summary, budget, &HandoffMeta { provider: input.provider_name, model: input.model })
            .ok_or_else(|| SummaryFailure::Failed(format!("generateFreshHandoffSummary: summary cannot fit budget={budget}")))?;
    drop(message);
    run.duration_ms = elapsed_ms(started);
    Ok(run)
}

/// The saved request of the session that a summary can fork: the same
/// provider, model, system prompt, tools and message prefix, with the summary
/// instruction appended as the final user turn.
pub struct ForkRequest {
    pub provider_name: String,
    pub model: String,
    /// Tokens of the forked messages plus the tool-schema reserve.
    pub prompt_tokens: u64,
    pub shared_prefix_messages: usize,
}

#[async_trait]
pub trait ForkSource: Send + Sync {
    /// Whether the session's last settled request is still inside the cache
    /// lifetime it used (with a safety margin); no forkable request = cold.
    fn warm(&self) -> bool;
    fn request(&self) -> Option<ForkRequest>;
    /// Sends the forked request on `route`. Cancel-safe.
    async fn send(&self, route: &SummaryRoute) -> Result<SummaryResponse, SummaryFailure>;
}

pub enum Forked {
    Generated(Generated),
    /// Why the isolated request runs instead, and what the fork spent when it ran.
    Fallback {
        reason: &'static str,
        spent: Option<ForkSpend>,
    },
}

/// The usage of a fork that ran and wrote no summary, in the convention of the adapter that sent it.
#[derive(Clone, Debug)]
pub struct ForkSpend {
    pub usage: Usage,
    pub input_excludes_cache: bool,
}

impl ForkSpend {
    fn of(response: &SummaryResponse) -> Option<Self> {
        response.usage.clone().map(|usage| Self { usage, input_excludes_cache: response.input_excludes_cache })
    }

    /// The usage as an adapter of the other convention would report it: an input that leaves the cache out gains its
    /// cache reads and writes, one that counts them loses them.
    fn restated(self, input_excludes_cache: bool) -> Usage {
        let mut usage = self.usage;
        let cache = usage.cache_read_tokens + usage.cache_write_tokens;
        match (self.input_excludes_cache, input_excludes_cache) {
            (true, false) => usage.input_tokens += cache,
            (false, true) => usage.input_tokens = usage.input_tokens.saturating_sub(cache),
            _ => {}
        }
        usage
    }
}

/// Summarizes through a fork of the session's cached request. A fork that
/// cannot run, errors, answers with a tool call or yields no summary text falls back. A terminal refusal does not.
pub async fn summarize_on_shared_prefix(fork: &dyn ForkSource, route: &SummaryRoute, conversation_input: &[AgentMessage]) -> Result<Forked, SummaryFailure> {
    summarize_on_shared_prefix_inner(fork, route, conversation_input, None).await
}

async fn summarize_on_shared_prefix_inner(
    fork: &dyn ForkSource,
    route: &SummaryRoute,
    conversation_input: &[AgentMessage],
    active_request: Option<&str>,
) -> Result<Forked, SummaryFailure> {
    let Some(request) = fork.request() else {
        return Ok(Forked::Fallback { reason: "no_settled_request", spent: None });
    };
    if request.provider_name != route.provider_name || request.model != route.model {
        return Ok(Forked::Fallback { reason: "different_route", spent: None });
    }
    let started = tokio::time::Instant::now();
    let window = (route.context_window as f64 / route.calibration).floor() as u64;
    if request.prompt_tokens + SUMMARY_OUTPUT_TOKENS > window {
        return Ok(Forked::Fallback { reason: "window", spent: None });
    }
    let response = match fork.send(route).await {
        Ok(response) => response,
        Err(SummaryFailure::Aborted) => return Err(SummaryFailure::Aborted),
        Err(_) => return Ok(Forked::Fallback { reason: "error", spent: None }),
    };
    if response.tool_call {
        return Ok(Forked::Fallback { reason: "tool_call", spent: ForkSpend::of(&response) });
    }
    if usable_fork_stop(response.stop.as_ref()) && extract_response_text(&response.text).is_empty() {
        return Ok(Forked::Fallback { reason: "empty", spent: ForkSpend::of(&response) });
    }
    let accepted = accept_fork_summary(&response, conversation_input, active_request)?;
    Ok(Forked::Generated(Generated {
        summary: accepted.summary,
        repaired: accepted.repaired,
        stop: response.stop,
        usage: response.usage,
        input_excludes_cache: response.input_excludes_cache,
        calls: 1,
        mode: "shared-prefix",
        shared_prefix_fallback: None,
        duration_ms: elapsed_ms(started),
        ..Generated::default()
    }))
}

pub struct SummarizeContext<'a> {
    pub fresh: &'a FreshContext<'a>,
    pub fork: &'a dyn ForkSource,
    pub resolver: &'a dyn RouteResolver,
    pub reserve_tokens: u64,
    /// The soft target and the hard window the rebuilt conversation must fit.
    pub compact_budget_tokens: u64,
    pub hard_budget_tokens: u64,
    /// The session's window, bounding the summary's output.
    pub context_window: u64,
    /// What the summary is written from (`conversation_compaction_input`).
    pub conversation_input: &'a [AgentMessage],
    /// The active user request passed as orientation in the first isolated batch.
    pub active_request: Option<&'a str>,
    /// `handoffTimeoutMs`: per-call deadline for the fork and each isolated batch request;
    /// `None` is [`HANDOFF_TIMEOUT_MAX_MS`].
    pub timeout_ms: Option<u64>,
}

/// `future` under one per-call summary deadline (`AbortSignal.timeout`): past it this route fails
/// with `NextRoute` so the next route can still summarize; it is not a cancellation.
async fn before_deadline<T>(limit: std::time::Duration, future: impl std::future::Future<Output = T>) -> Result<T, SummaryFailure> {
    mixdog_rt::time::timeout(limit, future).await.map_err(|_| SummaryFailure::NextRoute(SUMMARY_TIMED_OUT.to_owned()))
}

/// Why no fork wrote the summary, and what a fork that ran spent.
#[derive(Clone)]
struct Unforked {
    reason: &'static str,
    spent: Option<ForkSpend>,
}

fn deadline(cx: &SummarizeContext<'_>) -> std::time::Duration {
    std::time::Duration::from_millis(cx.timeout_ms.filter(|ms| *ms > 0).unwrap_or(HANDOFF_TIMEOUT_MAX_MS))
}

async fn fork_on_route(cx: &SummarizeContext<'_>, route: &SummaryRoute) -> Result<Result<Generated, Unforked>, SummaryFailure> {
    Ok(match before_deadline(deadline(cx), summarize_on_shared_prefix_inner(cx.fork, route, cx.conversation_input, cx.active_request)).await?? {
        Forked::Generated(done) => Ok(done),
        Forked::Fallback { reason, spent } => Err(Unforked { reason, spent }),
    })
}

async fn isolated_on_route(
    cx: &SummarizeContext<'_>,
    route: &SummaryRoute,
    unforked_reason: &'static str,
    route_spend: &mut Vec<ForkSpend>,
) -> Result<Generated, SummaryFailure> {
    let window = if route.context_window > 0 {
        route.context_window
    } else if route.step == RouteStep::Session && cx.context_window > 0 {
        cx.context_window
    } else {
        UNKNOWN_ROUTE_CONTEXT_WINDOW
    };
    let calibration = if route.calibration > 0.0 && route.calibration.is_finite() { route.calibration } else { 1.0 };
    let output_reserve = SUMMARY_OUTPUT_TOKENS.min(256.max((window as f64 * 0.15).floor() as u64));
    // What Node sent on the wire: its `maxOutputTokens` reached every provider that reads that key (OpenAI,
    // compat, Gemini, Devin) but never the Anthropic providers, which read only `maxOutputTokensOverride`; there the
    // summary had the model's own output limit, and a cap of the reserve's size would cut a summary that re-emits
    // the previous one.
    let anthropic = route.provider_name.eq_ignore_ascii_case("anthropic") || route.provider_name.eq_ignore_ascii_case("anthropic-oauth");
    let output_cap = (!anthropic).then_some(output_reserve);
    let input_budget = ((window.saturating_sub(output_reserve)) as f64 / calibration).floor() as u64;
    if input_budget == 0 {
        return Err(SummaryFailure::Overflow(format!(
            "compact summary route {}/{} window ({window}) cannot fit output reserve ({output_reserve})",
            route.provider_name, route.model
        )));
    }
    let generated = generate_fresh_handoff_summary_inner(
        cx.fresh,
        cx.conversation_input,
        &HandoffInput {
            sender: &*route.sender,
            model: &route.model,
            provider_name: Some(&route.provider_name),
            budget_tokens: cx.compact_budget_tokens.max(cx.hard_budget_tokens),
            reserve_tokens: cx.reserve_tokens,
            input_budget_tokens: input_budget,
            max_output_tokens: output_cap,
            fast: route.fast,
            active_request: cx.active_request,
            call_timeout: Some(deadline(cx)),
        },
        route_spend,
    )
    .await?;
    Ok(Generated { mode: "isolated", shared_prefix_fallback: Some(unforked_reason), ..generated })
}

/// Tries the plan's fork, then its routes in order. A route that is out of
/// quota, unavailable, timed out, overflowing, or returns a refused/empty/truncated
/// isolated answer fails that route and falls to the next distinct route;
/// cancellation and non-route failures end the compaction immediately.
pub async fn summarize_on_plan(cx: &SummarizeContext<'_>, plan: &Plan) -> Result<(RouteStep, Generated), CompactError> {
    let warm = cx.fork.warm();
    let mut tried: HashSet<(String, String)> = HashSet::new();
    let mut failure: Option<CompactError> = None;
    let mut prior_spend: Vec<ForkSpend> = Vec::new();
    // `error.compactRoute`: a failure on a resolved route names that route.
    let on_route = |error: SummaryFailure, route: &SummaryRoute| match error {
        SummaryFailure::NextRoute(text) | SummaryFailure::Failed(text) => {
            CompactError::RouteFailed(text, CompactRoute { provider: route.provider_name.clone(), model: route.model.clone() })
        }
        other => other.into(),
    };
    let mut unforked_reason: Option<&'static str> = None;
    if plan.fork_first {
        match cx.resolver.resolve(RouteStep::Session).await {
            Ok(Some(route)) => match fork_on_route(cx, &route).await {
                Ok(Ok(done)) => return Ok((route.step, Generated { provider_name: route.provider_name, model: route.model, ..done })),
                Ok(Err(not_forked)) => {
                    if let Some(spent) = not_forked.spent {
                        prior_spend.push(spent);
                    }
                    unforked_reason = Some(not_forked.reason);
                }
                Err(error) if matches!(error, SummaryFailure::NextRoute(_) | SummaryFailure::Overflow(_)) => {
                    tried.insert((route.provider_name.clone(), route.model.clone()));
                    failure = Some(on_route(error, &route));
                    unforked_reason = Some("timeout");
                }
                Err(error) => return Err(on_route(error, &route)),
            },
            Ok(None) => {}
            Err(error) if matches!(error, SummaryFailure::NextRoute(_)) => {
                failure = Some(error.into());
            }
            Err(error) => return Err(error.into()),
        }
    }
    for step in &plan.steps {
        let route = match cx.resolver.resolve(*step).await {
            Ok(route) => route,
            Err(error) if matches!(error, SummaryFailure::NextRoute(_)) => {
                failure = Some(error.into());
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        let Some(route) = route else { continue };
        if !tried.insert((route.provider_name.clone(), route.model.clone())) {
            continue;
        }
        let mut route_spend: Vec<ForkSpend> = Vec::new();
        let reason = if let Some(reason) = unforked_reason {
            reason
        } else if warm {
            match fork_on_route(cx, &route).await {
                Ok(Ok(mut done)) => {
                    merge_prior_spend(&mut done, prior_spend);
                    return Ok((route.step, Generated { provider_name: route.provider_name, model: route.model, ..done }));
                }
                Ok(Err(not_forked)) => {
                    if let Some(spent) = not_forked.spent {
                        prior_spend.push(spent);
                    }
                    not_forked.reason
                }
                Err(error) if matches!(error, SummaryFailure::NextRoute(_) | SummaryFailure::Overflow(_)) => {
                    failure = Some(on_route(error, &route));
                    continue;
                }
                Err(error) => return Err(on_route(error, &route)),
            }
        } else {
            "cold_cache"
        };
        match isolated_on_route(cx, &route, reason, &mut route_spend).await {
            Ok(mut done) => {
                merge_prior_spend(&mut done, prior_spend);
                return Ok((route.step, Generated { provider_name: route.provider_name, model: route.model, ..done }));
            }
            Err(error) if matches!(error, SummaryFailure::NextRoute(_) | SummaryFailure::Overflow(_)) => {
                prior_spend.extend(route_spend);
                failure = Some(on_route(error, &route));
            }
            Err(error) => return Err(on_route(error, &route)),
        }
    }
    Err(failure.unwrap_or_else(|| CompactError::Failed("compact summary route unavailable".into())))
}
