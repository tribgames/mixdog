//! Writing the conversation summary: the one request a route is sent for it,
//! the route plan (which model writes it), and the fork of the
//! session's cached request.
//!
//! The model call itself, the route lookups and the saved request to fork are
//! the host's: [`SummarySender`], [`RouteResolver`] and [`ForkSource`].

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_core_api::domain::provider::Usage;

use super::conversation::SummaryTrimPlan;
use super::conversation::trim_summary_history_to_target;
use super::estimate::MessageMeter;
use super::execution_tail::MessageRows;
use super::fresh::FreshContext;
use super::fresh::effective_budget;
use super::fresh::split_fresh_source;
use super::summary::COMPACTION_SYSTEM_PROMPT;
use super::summary::EnforcedSummary;
use super::summary::HandoffMeta;
use super::summary::bound_summary_tokens;
use super::summary::enforce_compact_summary_schema;
use super::summary::enforce_compact_summary_update;
use super::summary::extract_response_text;
use super::summary::fit_compaction_prompt_with_budget;
use super::summary::fit_generated_handoff_message;
use crate::env::CompactError;
use crate::env::CompactRoute;
use crate::env::SummaryRouteUsed;
use crate::env::SummarySpend;
use crate::env::SummarySpendLog;
use crate::message::AgentMessage;
use crate::one_shot::CallShape;
use crate::response::is_output_limit;
use crate::response::stop_text;
use mixdog_core_api::domain::provider::Role;
use mixdog_core_api::domain::provider::StopReason;

/// Minimum output room a warm fork or reduction check reserves for a summary.
pub const SUMMARY_OUTPUT_TOKENS: u64 = 4_096;
/// Ceiling for the output room an isolated summary's input budget leaves free on large windows.
pub const ISOLATED_SUMMARY_MAX_OUTPUT_TOKENS: u64 = 16_384;

/// Output room left free of input for an isolated summary request on a route with `window`
/// tokens and a session compact target of `compact_budget_tokens`.
pub fn isolated_summary_output_tokens(window: u64, compact_budget_tokens: u64) -> u64 {
    let route_share = 256.max((window as f64 * 0.15).floor() as u64);
    let target_ceiling = if compact_budget_tokens > 0 { compact_budget_tokens.max(SUMMARY_OUTPUT_TOKENS) } else { ISOLATED_SUMMARY_MAX_OUTPUT_TOKENS };
    ISOLATED_SUMMARY_MAX_OUTPUT_TOKENS.min(route_share).min(target_ceiling)
}
const COMPACTION_PROMPT_HEADROOM: f64 = 0.85;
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
    matches!(code, Some("provider_accounts_exhausted" | "model_not_found" | "model_not_supported")) || matches!(status, Some(429 | 404 | 410)) || quota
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
    /// Upper bound that only narrows an output limit the provider would already send
    /// (never raises it and never causes a provider to emit a limit it would omit).
    pub max_output_tokens_at_most: Option<u64>,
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
    /// The model the provider reported serving the request; `None` when it named none.
    pub model: Option<String>,
}

/// Enters a billed request in the pass's log as soon as it is answered, under the route and cache policy it was sent
/// with; a request that reported no usage enters nothing.
fn log_spend(
    log: Option<&SummarySpendLog>,
    response: &SummaryResponse,
    route: (&'static str, &str, &str, bool),
    fast: bool,
    effort: Option<&str>,
    cache_strategy: Option<serde_json::Value>,
    started: tokio::time::Instant,
) {
    let (Some(log), Some(usage)) = (log, response.usage.as_ref()) else { return };
    let (step, provider, model, forked) = route;
    log.push(SummarySpend {
        usage: usage.clone(),
        input_excludes_cache: response.input_excludes_cache,
        route: Some(SummaryRouteUsed { step, provider: provider.to_owned(), model: model.to_owned(), forked, stop: response.stop.as_ref().map(stop_text) }),
        fast,
        effort: effort.map(str::to_owned),
        response_model: response.model.clone(),
        cache_strategy,
        duration_ms: Some(elapsed_ms(started)),
    });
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

    /// Provider initialization is deferred until earlier candidates have actually failed.
    fn candidates(&self, step: RouteStep) -> Vec<RouteCandidate<'_>> {
        vec![self.resolve(step)]
    }

    /// Session id for daemon-log attribution; `None` when not bound to a session.
    fn session_id(&self) -> Option<&str> {
        None
    }
}

pub type RouteCandidate<'a> = futures::future::BoxFuture<'a, Result<Option<SummaryRoute>, SummaryFailure>>;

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
    /// The stop of the call that wrote it.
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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum RejectionKind {
    ToolCall,
    OutputLimit,
    UnnaturalStop,
    EmptyOutput,
}

impl RejectionKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::ToolCall => "tool_call",
            Self::OutputLimit => "output_limit",
            Self::UnnaturalStop => "unnatural_stop",
            Self::EmptyOutput => "empty_output",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FailureReason {
    Rejected(RejectionKind),
    Timeout,
    ContextOverflow,
    ProviderUnavailable,
    ProviderError,
    Aborted,
}

impl FailureReason {
    fn from_sender(failure: &SummaryFailure) -> Self {
        match failure {
            SummaryFailure::Overflow(_) => Self::ContextOverflow,
            SummaryFailure::NextRoute(_) => Self::ProviderUnavailable,
            SummaryFailure::Failed(_) => Self::ProviderError,
            SummaryFailure::Aborted => Self::Aborted,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Rejected(RejectionKind::ToolCall) => "rejected:tool_call",
            Self::Rejected(RejectionKind::OutputLimit) => "rejected:output_limit",
            Self::Rejected(RejectionKind::UnnaturalStop) => "rejected:unnatural_stop",
            Self::Rejected(RejectionKind::EmptyOutput) => "rejected:empty_output",
            Self::Timeout => "timeout",
            Self::ContextOverflow => "context_overflow",
            Self::ProviderUnavailable => "provider_unavailable",
            Self::ProviderError => "provider_error",
            Self::Aborted => "aborted",
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum RequestKind {
    Fork,
    Isolated,
}

impl std::fmt::Display for RequestKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Fork => f.write_str("fork"),
            Self::Isolated => f.write_str("isolated"),
        }
    }
}

fn session_label(session: Option<&str>) -> &str {
    session.filter(|s| !s.is_empty()).unwrap_or("unknown")
}

fn route_label(step: &str, provider: Option<&str>, model: &str) -> String {
    let provider = provider.filter(|p| !p.is_empty()).unwrap_or("unknown");
    let model = if model.is_empty() { "unknown" } else { model };
    format!("{step}/{provider}/{model}")
}

struct SummaryRequestLog<'a> {
    session: Option<&'a str>,
    step: &'a str,
    provider: Option<&'a str>,
    model: &'a str,
    request: RequestKind,
    prompt_tokens: u64,
    call_budget: u64,
    input_budget: u64,
    window: Option<u64>,
}

fn log_summary_request(entry: SummaryRequestLog<'_>) {
    match entry.window {
        Some(window) => mixdog_rt::turn_trace!(
            "[compact] summary-request session={} route={} request={} prompt_tokens={} call_budget={} input_budget={} window={}",
            session_label(entry.session),
            route_label(entry.step, entry.provider, entry.model),
            entry.request,
            entry.prompt_tokens,
            entry.call_budget,
            entry.input_budget,
            window,
        ),
        None => mixdog_rt::turn_trace!(
            "[compact] summary-request session={} route={} request={} prompt_tokens={} call_budget={} input_budget={}",
            session_label(entry.session),
            route_label(entry.step, entry.provider, entry.model),
            entry.request,
            entry.prompt_tokens,
            entry.call_budget,
            entry.input_budget,
        ),
    }
}

fn stop_log_class(stop: Option<&StopReason>) -> &'static str {
    match stop {
        None => "unreported",
        Some(StopReason::EndTurn) => "end_turn",
        Some(StopReason::ToolUse) => "tool_use",
        Some(StopReason::MaxTokens) => "max_tokens",
        Some(StopReason::StopSequence) => "stop_sequence",
        Some(StopReason::ContentFilter) => "content_filter",
        Some(StopReason::Refusal) => "refusal",
        Some(StopReason::ContinueTurn) => "end_turn_false",
        Some(StopReason::Other(_)) => "other",
    }
}

fn log_summary_rejected(
    session: Option<&str>,
    step: &str,
    provider: Option<&str>,
    model: &str,
    request: RequestKind,
    kind: RejectionKind,
    response: &SummaryResponse,
) {
    let stop = stop_log_class(response.stop.as_ref());
    let output_tokens = response.usage.as_ref().map_or(0, |u| u.output_tokens);
    mixdog_rt::turn_trace!(
        "[compact] summary-rejected session={} route={} request={} reason={} stop={} output_tokens={}",
        session_label(session),
        route_label(step, provider, model),
        request,
        kind.as_str(),
        stop,
        output_tokens,
    );
}

fn log_route_fallback(session: Option<&str>, step: &str, provider: Option<&str>, model: &str, request: RequestKind, reason: &str) {
    mixdog_rt::turn_trace!(
        "[compact] route-fallback session={} route={} request={} reason={}",
        session_label(session),
        route_label(step, provider, model),
        request,
        reason,
    );
}

fn rejected(response: &SummaryResponse, why: &str) -> String {
    let stop = response.stop.as_ref().map_or_else(|| "unreported".to_owned(), stop_text);
    let output_tokens = response.usage.as_ref().map_or(0, |u| u.output_tokens);
    format!("compact summary rejected: {why} (stop={stop}, output_tokens={output_tokens}); the conversation and the previous summary are kept")
}

fn accept_isolated_summary(
    response: &SummaryResponse,
    previous: Option<&str>,
    source: &[AgentMessage],
    active_request: Option<&str>,
) -> Result<EnforcedSummary, (RejectionKind, SummaryFailure)> {
    let reject = |kind: RejectionKind, why: &str| (kind, SummaryFailure::NextRoute(rejected(response, why)));
    if response.tool_call {
        return Err(reject(RejectionKind::ToolCall, "the model answered with a tool call"));
    }
    if is_output_limit(response.stop.as_ref()) {
        return Err(reject(RejectionKind::OutputLimit, "the answer was truncated by the output limit"));
    }
    if !natural_summary_stop(response.stop.as_ref()) {
        return Err(reject(RejectionKind::UnnaturalStop, "the answer did not end naturally"));
    }
    let raw = extract_response_text(&response.text);
    if raw.is_empty() {
        // Node's own text for it (`generateFreshHandoffSummary`): recorded as the compaction's error.
        return Err((RejectionKind::EmptyOutput, SummaryFailure::NextRoute("generateFreshHandoffSummary: summary provider returned empty output".into())));
    }
    let tail: Vec<AgentMessage> = active_request.into_iter().map(AgentMessage::user).collect();
    Ok(enforce_compact_summary_update(&raw, previous, source, &tail))
}

/// A fork answer that is a tool call, or empty after a usable stop, has already fallen back to the isolated request.
fn accept_fork_summary(
    response: &SummaryResponse,
    source: &[AgentMessage],
    active_request: Option<&str>,
) -> Result<EnforcedSummary, (RejectionKind, SummaryFailure)> {
    if !usable_fork_stop(response.stop.as_ref()) {
        return Err((RejectionKind::UnnaturalStop, SummaryFailure::Failed(rejected(response, "the answer did not end naturally"))));
    }
    let tail: Vec<AgentMessage> = active_request.into_iter().map(AgentMessage::user).collect();
    Ok(enforce_compact_summary_schema(&extract_response_text(&response.text), source, &tail))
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
    /// The summary model's own input budget: the one request's prompt fits it.
    pub input_budget_tokens: u64,
    /// `None`: the model's own output limit.
    pub max_output_tokens: Option<u64>,
    pub fast: bool,
    /// Active user request passed as orientation, and to schema repair.
    pub active_request: Option<&'a str>,
    /// Deadline of the request; `None` applies no timeout.
    pub call_timeout: Option<std::time::Duration>,
}

type Fit<'a> = dyn Fn(&[AgentMessage], Option<&str>, Option<&str>) -> Option<String> + 'a;

/// The one prompt a summary is written from, and how many of the oldest records it leaves out: the whole history
/// when it fits beside the previous summary, else, only when `trim_oldest`, its longest run of newest records that
/// does. `None`: it does not fit.
fn fit_history(fit: &Fit<'_>, head: &[AgentMessage], previous: Option<&str>, orientation: Option<&str>, trim_oldest: bool) -> Option<(String, usize)> {
    if let Some(prompt) = fit(head, previous, orientation) {
        return Some((prompt, 0));
    }
    if !trim_oldest || head.is_empty() {
        return None;
    }
    // Fewer records fit wherever more do: the earliest start that fits is found by halving.
    let (mut low, mut high) = (1, head.len() - 1);
    let mut best = None;
    while low <= high {
        let mid = low + (high - low) / 2;
        match fit(&head[mid..], previous, orientation) {
            Some(prompt) => {
                best = Some((prompt, mid));
                high = mid - 1;
            }
            None => low = mid + 1,
        }
    }
    best
}

#[derive(Clone, Copy)]
struct WindowBound {
    window: u64,
    calibration: f64,
    output_reserve: u64,
}

struct CallBudgets {
    input_budget: u64,
    call_budget: u64,
    output_budget: u64,
}

fn call_budgets(base_input_budget: u64, budget: u64, window_bound: Option<WindowBound>, max_output_tokens: Option<u64>, previous: Option<&str>) -> CallBudgets {
    let prev_tokens = previous.map_or(0, mixdog_js::token_estimate::estimate_tokens);
    let (input_budget, reserved_output) = match window_bound {
        Some(wb) => {
            let prev_calibrated = ((prev_tokens as f64) * wb.calibration).ceil() as u64;
            let reserve = wb.output_reserve.saturating_add(prev_calibrated);
            let capped_reserve = max_output_tokens.map_or(reserve, |cap| reserve.min(cap));
            let input_budget = ((wb.window.saturating_sub(capped_reserve)) as f64 / wb.calibration).floor() as u64;
            (input_budget, capped_reserve)
        }
        None => {
            let input_budget = base_input_budget.saturating_sub(prev_tokens);
            let output = max_output_tokens.unwrap_or(budget);
            (input_budget, output)
        }
    };
    let call_budget = ((input_budget as f64) * COMPACTION_PROMPT_HEADROOM).floor() as u64;
    let mut output_budget = reserved_output.min(budget);
    if let Some(cap) = max_output_tokens {
        output_budget = output_budget.min(cap);
    }
    CallBudgets { input_budget, call_budget, output_budget }
}

struct IsolatedLog<'a> {
    session: Option<&'a str>,
    step: &'static str,
    spent: Option<&'a SummarySpendLog>,
}

struct IsolatedError {
    failure: SummaryFailure,
    reason: FailureReason,
    /// The history did not fit the route's window, so nothing was sent.
    unsent: bool,
}

impl IsolatedError {
    fn from_sender(failure: SummaryFailure) -> Self {
        let reason = FailureReason::from_sender(&failure);
        Self { failure, reason, unsent: false }
    }

    fn overflow(message: String) -> Self {
        Self { failure: SummaryFailure::Overflow(message), reason: FailureReason::ContextOverflow, unsent: true }
    }
}

/// Writes the handoff summary of `messages` in one request to the summary model: the whole history with the
/// previous summary as the context it updates.
pub async fn generate_fresh_handoff_summary(ctx: &FreshContext<'_>, messages: &[AgentMessage], input: &HandoffInput<'_>) -> Result<Generated, SummaryFailure> {
    let mut spent = Vec::new();
    generate_fresh_handoff_summary_inner(ctx, messages, input, None, false, None, &mut spent, IsolatedLog { session: None, step: "isolated", spent: None })
        .await
        .map_err(|err| err.failure)
}

/// One request, whose answer is the summary or the route's failure: nothing is sent again on the route. A history
/// that does not fit the route's window fails before anything is sent, unless `trim_oldest` leaves its oldest
/// records out of the request.
#[allow(clippy::too_many_arguments, reason = "internal isolated summary call wiring")]
async fn generate_fresh_handoff_summary_inner(
    ctx: &FreshContext<'_>,
    messages: &[AgentMessage],
    input: &HandoffInput<'_>,
    window_bound: Option<WindowBound>,
    trim_oldest: bool,
    trim_plan: Option<&SummaryTrimPlan>,
    spent: &mut Vec<ForkSpend>,
    log: IsolatedLog<'_>,
) -> Result<Generated, IsolatedError> {
    let started = tokio::time::Instant::now();
    let meter: &MessageMeter<'_> = ctx.tail.meter;
    let rows: &dyn MessageRows = ctx.tail.rows;
    let budget = effective_budget(input.budget_tokens, input.reserve_tokens).map_err(|e| IsolatedError {
        failure: SummaryFailure::Failed(e.message().to_owned()),
        reason: FailureReason::ProviderError,
        unsent: true,
    })?;
    let base = if input.input_budget_tokens > 0 { input.input_budget_tokens } else { budget };
    let source = split_fresh_source(ctx, messages).await;
    // The summary is what the session compacts to: one over the session's own target is bounded like the handoff.
    let previous = source.previous_summary.as_ref().map(|prev| bound_summary_tokens(&prev.text(), budget));
    let head = source.live;
    if head.is_empty() && previous.is_none() {
        return Err(IsolatedError {
            failure: SummaryFailure::Failed("generateFreshHandoffSummary: no compactable session history".into()),
            reason: FailureReason::ProviderError,
            unsent: true,
        });
    }
    let b = call_budgets(base, budget, window_bound, input.max_output_tokens, previous.as_deref());
    let live_trim_plan = trim_plan.and_then(|plan| plan.remap_for_live(messages.len(), source.live_input_indices.as_deref()));
    let trim_target = b.call_budget;
    let trimmed =
        trim_summary_history_to_target(meter, &head, previous.as_deref(), input.active_request, trim_target, Some(b.output_budget), live_trim_plan.as_ref());
    let active_head = trimmed.messages.as_ref();
    if trimmed.trimmed_records > 0 {
        mixdog_rt::turn_trace!(
            "[compact] summary-input-trimmed session={} route={} trimmed_records={} before_est_tokens={} after_est_tokens={} target_est_tokens={}",
            session_label(log.session),
            route_label(log.step, input.provider_name, input.model),
            trimmed.trimmed_records,
            trimmed.before_tokens,
            trimmed.after_tokens,
            trim_target,
        );
    }
    let fit = |items: &[AgentMessage], prev: Option<&str>, active: Option<&str>| {
        fit_compaction_prompt_with_budget(meter, items, prev, active, b.call_budget, Some(b.output_budget))
    };
    let Some((prompt, omitted)) = fit_history(&fit, active_head, previous.as_deref(), input.active_request, trim_oldest) else {
        return Err(IsolatedError::overflow(format!("generateFreshHandoffSummary: complete source cannot fit call budget={}", b.call_budget)));
    };
    let mut sys = AgentMessage::user(COMPACTION_SYSTEM_PROMPT);
    sys.message.role = Role::System;
    let prompt_tokens = meter.messages(&[sys, AgentMessage::user(&prompt)]);
    let max_output_tokens_at_most = match window_bound {
        Some(wb) => {
            // The meter estimates: the prompt is counted with the headroom its own budget was sized by.
            let calibrated = ((prompt_tokens as f64) * wb.calibration / COMPACTION_PROMPT_HEADROOM).ceil() as u64;
            let remaining = wb.window.saturating_sub(calibrated);
            if remaining == 0 {
                return Err(IsolatedError::overflow(format!("generateFreshHandoffSummary: calibrated prompt ({calibrated}) fills window ({})", wb.window)));
            }
            Some(remaining)
        }
        None => None,
    };
    log_summary_request(SummaryRequestLog {
        session: log.session,
        step: log.step,
        provider: input.provider_name,
        model: input.model,
        request: RequestKind::Isolated,
        prompt_tokens,
        call_budget: b.call_budget,
        input_budget: b.input_budget,
        window: window_bound.map(|wb| wb.window),
    });
    if omitted > 0 {
        mixdog_rt::turn_trace!(
            "[compact] summary-trimmed session={} route={} omitted_records={} of={}",
            session_label(log.session),
            route_label(log.step, input.provider_name, input.model),
            omitted,
            active_head.len(),
        );
    }
    let call = SummaryCall {
        model: input.model.to_owned(),
        max_output_tokens: input.max_output_tokens,
        max_output_tokens_at_most,
        fast: input.fast,
        shape: CallShape::compaction(),
    };
    let send = input.sender.send(COMPACTION_SYSTEM_PROMPT, &prompt, &call);
    let result = match input.call_timeout {
        Some(limit) => match before_deadline(limit, send).await {
            Ok(res) => res,
            Err(timeout_failure) => return Err(IsolatedError { failure: timeout_failure, reason: FailureReason::Timeout, unsent: false }),
        },
        None => send.await,
    };
    let response = result.map_err(IsolatedError::from_sender)?;
    log_spend(
        log.spent,
        &response,
        (log.step, input.provider_name.unwrap_or_default(), input.model, false),
        input.fast,
        Some(call.shape.effort.as_str()),
        Some(crate::one_shot::no_prompt_cache_strategy()),
        started,
    );
    if let Some(call_spend) = ForkSpend::of(&response) {
        spent.push(call_spend);
    }
    let accepted = accept_isolated_summary(&response, previous.as_deref(), &active_head[omitted..], input.active_request).map_err(|(kind, failure)| {
        log_summary_rejected(log.session, log.step, input.provider_name, input.model, RequestKind::Isolated, kind, &response);
        IsolatedError { failure, reason: FailureReason::Rejected(kind), unsent: false }
    })?;
    let summary = bound_summary_tokens(&accepted.summary, budget);
    fit_generated_handoff_message(meter, rows, &head, &summary, budget, &HandoffMeta { provider: input.provider_name, model: input.model }).ok_or_else(
        || IsolatedError {
            failure: SummaryFailure::Failed(format!("generateFreshHandoffSummary: summary cannot fit budget={budget}")),
            reason: FailureReason::ProviderError,
            unsent: false,
        },
    )?;
    Ok(Generated {
        summary,
        repaired: accepted.repaired,
        stop: response.stop.clone(),
        usage: add_usage(None, response.usage.as_ref()),
        input_excludes_cache: response.input_excludes_cache,
        calls: 1,
        mode: "isolated",
        duration_ms: elapsed_ms(started),
        ..Generated::default()
    })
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
    /// The `cacheStrategy` the saved request, so its fork, is sent with.
    pub cache_strategy: Option<serde_json::Value>,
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
        /// The fork reached the route: that was the route's request.
        sent: bool,
        /// What the route said when the fork failed on it.
        message: Option<String>,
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

    fn restated(self, input_excludes_cache: bool) -> Usage {
        restated_usage(self.usage, self.input_excludes_cache, input_excludes_cache)
    }
}

/// `usage`, reported in the `from` convention, as an adapter of the `to` convention would report it: an input that leaves
/// the cache out gains its cache reads and writes, one that counts them loses them.
pub fn restated_usage(mut usage: Usage, from_excludes_cache: bool, to_excludes_cache: bool) -> Usage {
    let cache = usage.cache_read_tokens + usage.cache_write_tokens;
    match (from_excludes_cache, to_excludes_cache) {
        (true, false) => usage.input_tokens += cache,
        (false, true) => usage.input_tokens = usage.input_tokens.saturating_sub(cache),
        _ => {}
    }
    usage
}

/// Summarizes through a fork of the session's cached request. A fork that
/// cannot run, errors, answers with a tool call or yields no summary text falls back, and one that reached the
/// route says so: the route has had its request. A terminal refusal does not fall back.
pub async fn summarize_on_shared_prefix(fork: &dyn ForkSource, route: &SummaryRoute, conversation_input: &[AgentMessage]) -> Result<Forked, SummaryFailure> {
    summarize_on_shared_prefix_inner(fork, route, conversation_input, None, None, None).await
}

async fn summarize_on_shared_prefix_inner(
    fork: &dyn ForkSource,
    route: &SummaryRoute,
    conversation_input: &[AgentMessage],
    active_request: Option<&str>,
    session: Option<&str>,
    spent: Option<&SummarySpendLog>,
) -> Result<Forked, SummaryFailure> {
    let Some(request) = fork.request() else {
        return Ok(Forked::Fallback { reason: "no_settled_request", spent: None, sent: false, message: None });
    };
    if request.provider_name != route.provider_name || request.model != route.model {
        return Ok(Forked::Fallback { reason: "different_route", spent: None, sent: false, message: None });
    }
    let started = tokio::time::Instant::now();
    let window = (route.context_window as f64 / route.calibration).floor() as u64;
    if request.prompt_tokens + SUMMARY_OUTPUT_TOKENS > window {
        log_route_fallback(session, route.step.name(), Some(&route.provider_name), &route.model, RequestKind::Fork, "fork:window");
        return Ok(Forked::Fallback { reason: "window", spent: None, sent: false, message: None });
    }
    let fork_budget = window.saturating_sub(SUMMARY_OUTPUT_TOKENS);
    log_summary_request(SummaryRequestLog {
        session,
        step: route.step.name(),
        provider: Some(&route.provider_name),
        model: &route.model,
        request: RequestKind::Fork,
        prompt_tokens: request.prompt_tokens,
        call_budget: fork_budget,
        input_budget: fork_budget,
        window: Some(route.context_window),
    });
    let response = match fork.send(route).await {
        Ok(response) => response,
        Err(SummaryFailure::Aborted) => return Err(SummaryFailure::Aborted),
        Err(error) => {
            log_route_fallback(
                session,
                route.step.name(),
                Some(&route.provider_name),
                &route.model,
                RequestKind::Fork,
                FailureReason::from_sender(&error).as_str(),
            );
            let message = match error {
                SummaryFailure::NextRoute(text) | SummaryFailure::Failed(text) | SummaryFailure::Overflow(text) => Some(text),
                SummaryFailure::Aborted => None,
            };
            return Ok(Forked::Fallback { reason: "error", spent: None, sent: true, message });
        }
    };
    log_spend(spent, &response, (route.step.name(), &route.provider_name, &route.model, true), route.fast, None, request.cache_strategy.clone(), started);
    let fall_back = |kind: RejectionKind, reason: &'static str| -> Result<Forked, SummaryFailure> {
        log_summary_rejected(session, route.step.name(), Some(&route.provider_name), &route.model, RequestKind::Fork, kind, &response);
        log_route_fallback(session, route.step.name(), Some(&route.provider_name), &route.model, RequestKind::Fork, FailureReason::Rejected(kind).as_str());
        Ok(Forked::Fallback { reason, spent: ForkSpend::of(&response), sent: true, message: None })
    };
    if response.tool_call {
        return fall_back(RejectionKind::ToolCall, "tool_call");
    }
    if usable_fork_stop(response.stop.as_ref()) && extract_response_text(&response.text).is_empty() {
        return fall_back(RejectionKind::EmptyOutput, "empty");
    }
    let accepted = accept_fork_summary(&response, conversation_input, active_request).map_err(|(kind, failure)| {
        log_summary_rejected(session, route.step.name(), Some(&route.provider_name), &route.model, RequestKind::Fork, kind, &response);
        failure
    })?;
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
    /// The active user request passed as orientation in the isolated request.
    pub active_request: Option<&'a str>,
    /// `handoffTimeoutMs`: per-call deadline for the fork and the isolated request;
    /// `None` is [`HANDOFF_TIMEOUT_MAX_MS`].
    pub timeout_ms: Option<u64>,
    /// Where each billed request is entered as it is answered; `None` keeps none.
    pub spent: Option<&'a SummarySpendLog>,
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
    sent: bool,
    message: Option<String>,
}

fn deadline(cx: &SummarizeContext<'_>) -> std::time::Duration {
    std::time::Duration::from_millis(cx.timeout_ms.filter(|ms| *ms > 0).unwrap_or(HANDOFF_TIMEOUT_MAX_MS))
}

async fn fork_on_route(
    cx: &SummarizeContext<'_>,
    route: &SummaryRoute,
    session: Option<&str>,
) -> Result<Result<Generated, Unforked>, (FailureReason, SummaryFailure)> {
    match before_deadline(deadline(cx), summarize_on_shared_prefix_inner(cx.fork, route, cx.conversation_input, cx.active_request, session, cx.spent)).await {
        Err(timeout_failure) => Err((FailureReason::Timeout, timeout_failure)),
        Ok(Err(failure)) => Err((FailureReason::from_sender(&failure), failure)),
        Ok(Ok(Forked::Generated(done))) => Ok(Ok(done)),
        Ok(Ok(Forked::Fallback { reason, spent, sent, message })) => Ok(Err(Unforked { reason, spent, sent, message })),
    }
}

fn route_window_bound(cx: &SummarizeContext<'_>, route: &SummaryRoute) -> Option<WindowBound> {
    let window = if route.context_window > 0 {
        route.context_window
    } else if route.step == RouteStep::Session && cx.context_window > 0 {
        cx.context_window
    } else {
        return None;
    };
    let calibration = if route.calibration > 0.0 && route.calibration.is_finite() { route.calibration } else { 1.0 };
    let output_reserve = isolated_summary_output_tokens(window, cx.compact_budget_tokens);
    Some(WindowBound { window, calibration, output_reserve })
}

/// A route with no window to go by is sent the whole history and answers for itself: no window is assumed for it.
const UNSTATED_WINDOW_INPUT_TOKENS: u64 = u64::MAX >> 8;

#[allow(clippy::too_many_arguments, reason = "internal isolated route call wiring")]
async fn isolated_on_route(
    cx: &SummarizeContext<'_>,
    route: &SummaryRoute,
    unforked_reason: &'static str,
    trim_oldest: bool,
    trim_plan: Option<&SummaryTrimPlan>,
    route_spend: &mut Vec<ForkSpend>,
    session: Option<&str>,
) -> Result<Generated, IsolatedError> {
    let wb = route_window_bound(cx, route);
    // The reserve sizes the input; the request carries the room its actual prompt leaves in `window`
    // as a narrow-only ceiling so no wire's own output limit can push prompt + limit past `window`.
    let input_budget = match wb {
        Some(wb) => ((wb.window.saturating_sub(wb.output_reserve)) as f64 / wb.calibration).floor() as u64,
        // What to leave out is decided against a window: a route that states none takes no part in it.
        None if trim_oldest => 0,
        None => UNSTATED_WINDOW_INPUT_TOKENS,
    };
    if input_budget == 0 {
        return Err(IsolatedError::overflow(format!(
            "compact summary route {}/{} window ({}) cannot fit output reserve ({})",
            route.provider_name,
            route.model,
            wb.map_or(0, |wb| wb.window),
            wb.map_or(0, |wb| wb.output_reserve)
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
            max_output_tokens: None,
            fast: route.fast,
            active_request: cx.active_request,
            call_timeout: Some(deadline(cx)),
        },
        wb,
        trim_oldest,
        trim_plan,
        route_spend,
        IsolatedLog { session, step: route.step.name(), spent: cx.spent },
    )
    .await?;
    Ok(Generated { mode: "isolated", shared_prefix_fallback: Some(unforked_reason), ..generated })
}

/// What the plan wrote on `route`, with what the requests before it spent.
fn written(route: SummaryRoute, mut done: Generated, prior_spend: Vec<ForkSpend>) -> (RouteStep, Generated) {
    merge_prior_spend(&mut done, prior_spend);
    (route.step, Generated { provider_name: route.provider_name, model: route.model, ..done })
}

/// Tries the plan's fork, then its routes in order, each with one request. A route that is out of
/// quota, unavailable, timed out, overflowing, or returns a refused/empty/truncated
/// isolated answer fails that route and falls to the next distinct route;
/// cancellation and non-route failures end the compaction immediately. When no route writes a
/// summary from the whole history, each untouched route whose window was too small is tried in
/// order with older read/grep bodies trimmed to its budget and then its oldest records omitted.
pub async fn summarize_on_plan(cx: &SummarizeContext<'_>, plan: &Plan) -> Result<(RouteStep, Generated), CompactError> {
    summarize_on_plan_with_trim_plan(cx, plan, None).await
}

pub(crate) async fn summarize_on_plan_with_trim_plan(
    cx: &SummarizeContext<'_>,
    plan: &Plan,
    trim_plan: Option<&SummaryTrimPlan>,
) -> Result<(RouteStep, Generated), CompactError> {
    let warm = cx.fork.warm();
    let session = cx.resolver.session_id();
    let mut tried: HashSet<(String, String)> = HashSet::new();
    let mut sent_failure: Option<CompactError> = None;
    let mut unsent_failure: Option<CompactError> = None;
    let mut prior_spend: Vec<ForkSpend> = Vec::new();
    // The routes the whole history did not fit, so were sent nothing, in the order tried.
    let mut overflowed: Vec<(SummaryRoute, &'static str)> = Vec::new();
    let unanswered = |not_forked: &Unforked, route: &SummaryRoute| {
        CompactError::RouteFailed(
            not_forked.message.clone().unwrap_or_else(|| format!("compact summary rejected: {}", not_forked.reason)),
            CompactRoute { provider: route.provider_name.clone(), model: route.model.clone() },
        )
    };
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
            Ok(Some(route)) => match fork_on_route(cx, &route, session).await {
                Ok(Ok(done)) => return Ok(written(route, done, prior_spend)),
                Ok(Err(not_forked)) => {
                    if let Some(spent) = not_forked.spent.clone() {
                        prior_spend.push(spent);
                    }
                    if not_forked.sent {
                        tried.insert((route.provider_name.clone(), route.model.clone()));
                        sent_failure = Some(unanswered(&not_forked, &route));
                    }
                    unforked_reason = Some(not_forked.reason);
                }
                Err((reason, error)) if matches!(error, SummaryFailure::NextRoute(_) | SummaryFailure::Overflow(_)) => {
                    log_route_fallback(session, route.step.name(), Some(&route.provider_name), &route.model, RequestKind::Fork, reason.as_str());
                    tried.insert((route.provider_name.clone(), route.model.clone()));
                    sent_failure = Some(on_route(error, &route));
                    unforked_reason = Some("timeout");
                }
                Err((_, error)) => return Err(on_route(error, &route)),
            },
            Ok(None) => {}
            Err(error) if matches!(error, SummaryFailure::NextRoute(_)) => {
                log_route_fallback(session, RouteStep::Session.name(), None, "unresolved", RequestKind::Fork, FailureReason::ProviderUnavailable.as_str());
                sent_failure = Some(error.into());
            }
            Err(error) => return Err(error.into()),
        }
    }
    let candidates = plan.steps.iter().flat_map(|&step| std::iter::repeat(step).zip(cx.resolver.candidates(step)));
    for (step, candidate) in candidates {
        let route = match candidate.await {
            Ok(route) => route,
            Err(error) if matches!(error, SummaryFailure::NextRoute(_)) => {
                log_route_fallback(session, step.name(), None, "unresolved", RequestKind::Isolated, FailureReason::ProviderUnavailable.as_str());
                sent_failure = Some(error.into());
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
            match fork_on_route(cx, &route, session).await {
                Ok(Ok(done)) => return Ok(written(route, done, prior_spend)),
                Ok(Err(not_forked)) => {
                    if let Some(spent) = not_forked.spent.clone() {
                        prior_spend.push(spent);
                    }
                    if not_forked.sent {
                        sent_failure = Some(unanswered(&not_forked, &route));
                        continue;
                    }
                    not_forked.reason
                }
                Err((reason, error)) if matches!(error, SummaryFailure::NextRoute(_) | SummaryFailure::Overflow(_)) => {
                    log_route_fallback(session, route.step.name(), Some(&route.provider_name), &route.model, RequestKind::Fork, reason.as_str());
                    sent_failure = Some(on_route(error, &route));
                    continue;
                }
                Err((_, error)) => return Err(on_route(error, &route)),
            }
        } else {
            "cold_cache"
        };
        match isolated_on_route(cx, &route, reason, false, None, &mut route_spend, session).await {
            Ok(done) => return Ok(written(route, done, prior_spend)),
            Err(err) if matches!(err.failure, SummaryFailure::NextRoute(_) | SummaryFailure::Overflow(_)) => {
                prior_spend.extend(route_spend);
                log_route_fallback(session, route.step.name(), Some(&route.provider_name), &route.model, RequestKind::Isolated, err.reason.as_str());
                let unfit = err.unsent && matches!(err.failure, SummaryFailure::Overflow(_));
                if err.unsent {
                    unsent_failure = Some(on_route(err.failure, &route));
                } else {
                    sent_failure = Some(on_route(err.failure, &route));
                }
                if unfit {
                    overflowed.push((route, reason));
                }
            }
            Err(err) => return Err(on_route(err.failure, &route)),
        }
    }
    // When no route wrote the whole history, try each untouched route whose window was too small:
    // its older read and grep bodies trimmed down to the route's budget first, then its oldest records.
    for (route, reason) in overflowed {
        let mut route_spend: Vec<ForkSpend> = Vec::new();
        match isolated_on_route(cx, &route, reason, true, trim_plan, &mut route_spend, session).await {
            Ok(done) => return Ok(written(route, done, prior_spend)),
            Err(err) if matches!(err.failure, SummaryFailure::NextRoute(_) | SummaryFailure::Overflow(_)) => {
                prior_spend.extend(route_spend);
                log_route_fallback(session, route.step.name(), Some(&route.provider_name), &route.model, RequestKind::Isolated, err.reason.as_str());
                if err.unsent {
                    unsent_failure = Some(on_route(err.failure, &route));
                } else {
                    sent_failure = Some(on_route(err.failure, &route));
                }
            }
            Err(err) => return Err(on_route(err.failure, &route)),
        }
    }
    Err(sent_failure.or(unsent_failure).unwrap_or_else(|| CompactError::Failed("compact summary route unavailable".into())))
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use mixdog_core_api::domain::provider::ContentPart;
    use mixdog_protocol::ProviderId;
    use serde_json::Value;

    use super::*;
    use crate::compact::dropped::Redactor;
    use crate::compact::estimate::MediaMeter;
    use crate::compact::estimate::PartMeter;
    use crate::compact::execution_tail::TailContext;
    use crate::compact::fresh::AttachmentSeam;
    use crate::compact::text_utils::extract_text;
    use crate::offload::Artifact;
    use crate::offload::ArtifactStore;

    struct NoMedia;
    #[async_trait]
    impl MediaMeter for NoMedia {
        fn part(&self, _: &ContentPart) -> PartMeter {
            PartMeter { text: String::new(), tokens: 0 }
        }
    }

    struct RawRows;
    impl MessageRows for RawRows {
        fn row(&self, message: &AgentMessage) -> Value {
            serde_json::json!({ "role": format!("{:?}", message.role()), "content": extract_text(message) })
        }
    }

    struct NoArchive;
    #[async_trait]
    impl ArtifactStore for NoArchive {
        async fn persist(&self, _: &str) -> Option<Artifact> {
            None
        }
        async fn preview(&self, _: &str) -> Option<Artifact> {
            None
        }
    }

    struct NoRedaction;
    impl Redactor for NoRedaction {
        fn redact(&self, rows: Vec<Value>) -> Vec<Value> {
            rows
        }
    }

    struct NoAttachments;
    #[async_trait]
    impl AttachmentSeam for NoAttachments {
        async fn reference_media(&self, message: &AgentMessage) -> AgentMessage {
            message.clone()
        }
        fn has_referencable_media(&self, _: &AgentMessage) -> bool {
            false
        }
        fn attachment_tokens(&self, _: &AgentMessage) -> u64 {
            0
        }
    }

    struct ColdFork;
    #[async_trait]
    impl ForkSource for ColdFork {
        fn warm(&self) -> bool {
            false
        }
        fn request(&self) -> Option<ForkRequest> {
            None
        }
        async fn send(&self, _: &SummaryRoute) -> Result<SummaryResponse, SummaryFailure> {
            unreachable!("cold fork is never sent")
        }
    }

    enum StepReply {
        Ok(SummaryResponse),
        Err(SummaryFailure),
    }

    struct QueueSender {
        replies: Mutex<VecDeque<StepReply>>,
        prompts: Mutex<Vec<String>>,
    }

    impl QueueSender {
        fn new(replies: Vec<StepReply>) -> Self {
            Self { replies: Mutex::new(replies.into()), prompts: Mutex::new(Vec::new()) }
        }

        fn prompts(&self) -> Vec<String> {
            self.prompts.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl SummarySender for QueueSender {
        async fn send(&self, _: &str, prompt: &str, _: &SummaryCall) -> Result<SummaryResponse, SummaryFailure> {
            self.prompts.lock().unwrap().push(prompt.to_owned());
            match self.replies.lock().unwrap().pop_front().expect("queued reply") {
                StepReply::Ok(resp) => Ok(resp),
                StepReply::Err(err) => Err(err),
            }
        }
    }

    struct RouteEntry {
        step: RouteStep,
        provider: &'static str,
        model: &'static str,
        context_window: u64,
        sender: Arc<dyn SummarySender>,
    }

    struct StaticResolver {
        session: Option<&'static str>,
        routes: Vec<RouteEntry>,
    }

    impl RouteEntry {
        fn route(&self) -> SummaryRoute {
            SummaryRoute {
                step: self.step,
                provider_name: self.provider.into(),
                model: self.model.into(),
                context_window: self.context_window,
                calibration: 1.0,
                fast: false,
                effort: None,
                sender: self.sender.clone(),
            }
        }
    }

    #[async_trait]
    impl RouteResolver for StaticResolver {
        fn session_id(&self) -> Option<&str> {
            self.session
        }

        async fn resolve(&self, step: RouteStep) -> Result<Option<SummaryRoute>, SummaryFailure> {
            Ok(self.routes.iter().find(|r| r.step == step).map(RouteEntry::route))
        }

        fn candidates(&self, step: RouteStep) -> Vec<RouteCandidate<'_>> {
            self.routes.iter().filter(|r| r.step == step).map(|r| Box::pin(async move { Ok(Some(r.route())) }) as RouteCandidate<'_>).collect()
        }
    }

    fn valid_summary(marker: &str) -> String {
        format!(
            "## Goal\n- {marker}\n\n## Constraints & Preferences\n- (none)\n\n## User Messages\n- (none)\n\n## Progress\n### Done\n- {marker}\n\n### In Progress\n- (none)\n\n### Blocked\n- (none)\n\n## Key Decisions\n- (none)\n\n## Next Steps\n- (none)\n\n## Critical Context\n- (none)\n\n## Relevant Files\n- (none)"
        )
    }

    fn ok_response(text: String, input_tokens: u64, output_tokens: u64) -> StepReply {
        StepReply::Ok(SummaryResponse {
            text,
            tool_call: false,
            stop: Some(StopReason::EndTurn),
            usage: Some(Usage { input_tokens, output_tokens, ..Usage::default() }),
            input_excludes_cache: false,
            model: None,
        })
    }

    fn padded_message(tag: &str) -> AgentMessage {
        // ~900 estimated tokens.
        AgentMessage::user(format!("{tag} {}", "payload ".repeat(450)))
    }

    fn trace_lines(captured: &Arc<Mutex<Vec<(mixdog_rt::node_log::Origin, mixdog_rt::node_log::Channel, String)>>>) -> Vec<String> {
        captured.lock().unwrap().iter().map(|(_, _, line)| line.clone()).collect()
    }

    #[tokio::test]
    async fn every_rejection_kind_logs_its_reason_without_prompt_or_summary_text() {
        let owner = ProviderId::from("test");
        let meter = MessageMeter { media: &NoMedia, replay_owner: &owner };
        let fresh = FreshContext {
            tail: TailContext { meter: &meter, rows: &RawRows, archive: &NoArchive, redactor: &NoRedaction, preview: true },
            attachments: &NoAttachments,
        };
        let messages = vec![AgentMessage::user("SECRET_USER_PROMPT_DO_NOT_LOG")];

        let cases: [(&str, &str, SummaryResponse, &str); 5] = [
            (
                "tool_call",
                "end_turn",
                SummaryResponse {
                    text: "SECRET_TOOL_SUMMARY".into(),
                    tool_call: true,
                    stop: Some(StopReason::EndTurn),
                    usage: Some(Usage { input_tokens: 10, output_tokens: 5, ..Usage::default() }),
                    input_excludes_cache: false,
                    model: None,
                },
                "rejected:tool_call",
            ),
            (
                "output_limit",
                "max_tokens",
                SummaryResponse {
                    text: "SECRET_TRUNCATED_SUMMARY".into(),
                    tool_call: false,
                    stop: Some(StopReason::MaxTokens),
                    usage: Some(Usage { input_tokens: 10, output_tokens: 99, ..Usage::default() }),
                    input_excludes_cache: false,
                    model: None,
                },
                "rejected:output_limit",
            ),
            (
                "unnatural_stop",
                "refusal",
                SummaryResponse {
                    text: "SECRET_REFUSAL_SUMMARY".into(),
                    tool_call: false,
                    stop: Some(StopReason::Refusal),
                    usage: Some(Usage { input_tokens: 10, output_tokens: 12, ..Usage::default() }),
                    input_excludes_cache: false,
                    model: None,
                },
                "rejected:unnatural_stop",
            ),
            (
                "unnatural_stop",
                "other",
                SummaryResponse {
                    text: "SECRET_OTHER_STOP_SUMMARY".into(),
                    tool_call: false,
                    stop: Some(StopReason::Other("PROVIDER_SECRET_STOP_TEXT".into())),
                    usage: Some(Usage { input_tokens: 10, output_tokens: 7, ..Usage::default() }),
                    input_excludes_cache: false,
                    model: None,
                },
                "rejected:unnatural_stop",
            ),
            (
                "empty_output",
                "end_turn",
                SummaryResponse {
                    text: "   \n\t  ".into(),
                    tool_call: false,
                    stop: Some(StopReason::EndTurn),
                    usage: Some(Usage { input_tokens: 10, output_tokens: 0, ..Usage::default() }),
                    input_excludes_cache: false,
                    model: None,
                },
                "rejected:empty_output",
            ),
        ];

        for (expected_reject, expected_stop, bad_response, expected_fallback) in cases {
            let (captured, _guard) = mixdog_rt::node_log::capture_trace();
            let cheap = Arc::new(QueueSender::new(vec![StepReply::Ok(bad_response)]));
            let session = Arc::new(QueueSender::new(vec![ok_response(valid_summary("RECOVERED_SUMMARY"), 20, 10)]));
            let resolver = StaticResolver {
                session: Some("sess-reject-check"),
                routes: vec![
                    RouteEntry { step: RouteStep::Maintainer, provider: "prov-a", model: "mod-a", context_window: 20_000, sender: cheap },
                    RouteEntry { step: RouteStep::Session, provider: "prov-b", model: "mod-b", context_window: 20_000, sender: session },
                ],
            };
            let cx = SummarizeContext {
                fresh: &fresh,
                fork: &ColdFork,
                resolver: &resolver,
                reserve_tokens: 0,
                compact_budget_tokens: 4_000,
                hard_budget_tokens: 20_000,
                context_window: 20_000,
                conversation_input: &messages,
                active_request: None,
                timeout_ms: None,
                spent: None,
            };

            let (step, _) = summarize_on_plan(&cx, &plan(SummaryMode::Maintainer, false)).await.expect("session recovers");
            assert_eq!(step, RouteStep::Session);

            let lines = trace_lines(&captured);
            assert!(
                lines.iter().any(|l| {
                    l.contains("[compact] summary-rejected")
                        && l.contains("session=sess-reject-check")
                        && l.contains("route=maintenance/prov-a/mod-a")
                        && l.contains("request=isolated")
                        && l.contains(&format!("reason={expected_reject}"))
                        && l.contains(&format!("stop={expected_stop}"))
                }),
                "missing summary-rejected for {expected_reject} (stop={expected_stop}): {lines:#?}"
            );
            assert!(
                lines.iter().any(|l| {
                    l.contains("[compact] route-fallback")
                        && l.contains("session=sess-reject-check")
                        && l.contains("route=maintenance/prov-a/mod-a")
                        && l.contains("request=isolated")
                        && l.contains(&format!("reason={expected_fallback}"))
                }),
                "missing route-fallback for {expected_fallback}: {lines:#?}"
            );
            for line in &lines {
                for leaked in [
                    "SECRET_USER_PROMPT_DO_NOT_LOG",
                    "SECRET_TOOL_SUMMARY",
                    "SECRET_TRUNCATED_SUMMARY",
                    "SECRET_REFUSAL_SUMMARY",
                    "SECRET_OTHER_STOP_SUMMARY",
                    "PROVIDER_SECRET_STOP_TEXT",
                    "RECOVERED_SUMMARY",
                ] {
                    assert!(!line.contains(leaked), "daemon log leaked text ({leaked}): {line}");
                }
            }
        }
    }

    #[tokio::test]
    async fn large_backlog_several_times_160k_units_summarizes_in_one_call_on_large_window() {
        let (captured, _guard) = mixdog_rt::node_log::capture_trace();
        let owner = ProviderId::from("test");
        let meter = MessageMeter { media: &NoMedia, replay_owner: &owner };
        let fresh = FreshContext {
            tail: TailContext { meter: &meter, rows: &RawRows, archive: &NoArchive, redactor: &NoRedaction, preview: true },
            attachments: &NoAttachments,
        };
        // 30 messages * ~18,000 UTF-16 units = ~540,000 UTF-16 units (>3x the removed 160k ceiling),
        // ~135,000 estimated tokens — fits well inside a 1M-window route (input_budget=702_582, call_budget=597_194 at cal=1.4).
        let messages: Vec<AgentMessage> = (0..30).map(|i| AgentMessage::user(format!("BACKLOG_ITEM_{i:02} {}", "alpha beta gamma ".repeat(1_050)))).collect();
        let session = Arc::new(QueueSender::new(vec![ok_response(valid_summary("SINGLE_CALL_LARGE_SUMMARY"), 140_000, 1_500)]));

        struct CalibratedResolver {
            sender: Arc<dyn SummarySender>,
        }
        #[async_trait]
        impl RouteResolver for CalibratedResolver {
            fn session_id(&self) -> Option<&str> {
                Some("sess-large-1m")
            }
            async fn resolve(&self, step: RouteStep) -> Result<Option<SummaryRoute>, SummaryFailure> {
                if step != RouteStep::Session {
                    return Ok(None);
                }
                Ok(Some(SummaryRoute {
                    step,
                    provider_name: "anthropic".into(),
                    model: "claude-opus-4-6".into(),
                    context_window: 1_000_000,
                    calibration: 1.4,
                    fast: false,
                    effort: None,
                    sender: self.sender.clone(),
                }))
            }
        }

        let resolver = CalibratedResolver { sender: session.clone() };
        let cx = SummarizeContext {
            fresh: &fresh,
            fork: &ColdFork,
            resolver: &resolver,
            reserve_tokens: 0,
            compact_budget_tokens: 100_000,
            hard_budget_tokens: 714_285,
            context_window: 1_000_000,
            conversation_input: &messages,
            active_request: None,
            timeout_ms: None,
            spent: None,
        };

        let (step, got) = summarize_on_plan(&cx, &plan(SummaryMode::Session, false)).await.expect("one call summarizes whole backlog");
        assert_eq!(step, RouteStep::Session);
        assert_eq!(got.calls, 1);
        let prompts = session.prompts();
        assert_eq!(prompts.len(), 1, "expected one call for ~540k UTF-16 units on 1M window, got {}", prompts.len());
        let composed_units = mixdog_js::utf16_len(COMPACTION_SYSTEM_PROMPT) + mixdog_js::utf16_len(&prompts[0]);
        assert!(composed_units > 3 * 160_000, "prompt should exceed 3x 160k UTF-16 units: {composed_units}");
        assert!(prompts[0].contains("BACKLOG_ITEM_00") && prompts[0].contains("BACKLOG_ITEM_29"));

        let lines = trace_lines(&captured);
        let req_line = lines
            .iter()
            .find(|l| {
                l.contains("[compact] summary-request")
                    && l.contains("session=sess-large-1m")
                    && l.contains("route=session/anthropic/claude-opus-4-6")
                    && l.contains("request=isolated")
                    && l.contains("prompt_tokens=")
                    && l.contains("call_budget=597194")
                    && l.contains("input_budget=702582")
                    && l.contains("window=1000000")
            })
            .unwrap_or_else(|| panic!("expected summary-request line with token estimate and route budget: {lines:#?}"));
        assert!(!req_line.contains("BACKLOG_ITEM_00") && !req_line.contains("SINGLE_CALL_LARGE_SUMMARY"));
    }

    fn plan_context<'a>(fresh: &'a FreshContext<'a>, resolver: &'a StaticResolver, messages: &'a [AgentMessage]) -> SummarizeContext<'a> {
        SummarizeContext {
            fresh,
            fork: &ColdFork,
            resolver,
            reserve_tokens: 0,
            compact_budget_tokens: 2_000,
            hard_budget_tokens: 20_000,
            context_window: 20_000,
            conversation_input: messages,
            active_request: None,
            timeout_ms: None,
            spent: None,
        }
    }

    fn six_records() -> Vec<AgentMessage> {
        ["MSG_ONE", "MSG_TWO", "MSG_THREE", "MSG_FOUR", "MSG_FIVE", "MSG_SIX"].into_iter().map(padded_message).collect()
    }

    #[tokio::test]
    async fn a_route_too_small_for_the_history_is_sent_nothing_and_the_next_route_summarizes_it_in_one_request() {
        let owner = ProviderId::from("test");
        let meter = MessageMeter { media: &NoMedia, replay_owner: &owner };
        let fresh = FreshContext {
            tail: TailContext { meter: &meter, rows: &RawRows, archive: &NoArchive, redactor: &NoRedaction, preview: true },
            attachments: &NoAttachments,
        };
        let messages = six_records();
        let cheap = Arc::new(QueueSender::new(vec![]));
        let session = Arc::new(QueueSender::new(vec![ok_response(valid_summary("WHOLE_HISTORY_SUMMARY"), 400, 50)]));
        let resolver = StaticResolver {
            session: Some("sess-skip-small"),
            routes: vec![
                RouteEntry { step: RouteStep::Maintainer, provider: "p-cheap", model: "cheap-m", context_window: 3_000, sender: cheap.clone() },
                RouteEntry { step: RouteStep::Session, provider: "p-main", model: "main-m", context_window: 20_000, sender: session.clone() },
            ],
        };

        let (step, got) =
            summarize_on_plan(&plan_context(&fresh, &resolver, &messages), &plan(SummaryMode::Maintainer, false)).await.expect("session summarizes");

        assert_eq!(step, RouteStep::Session);
        assert_eq!(got.summary, valid_summary("WHOLE_HISTORY_SUMMARY"));
        assert_eq!(cheap.prompts().len(), 0);
        let prompts = session.prompts();
        assert_eq!(prompts.len(), 1);
        assert!(prompts[0].contains("MSG_ONE") && prompts[0].contains("MSG_SIX"), "the one request carries the whole history");
    }

    #[tokio::test]
    async fn when_no_route_holds_the_history_the_first_summarizes_its_newest_records_in_one_request() {
        let owner = ProviderId::from("test");
        let meter = MessageMeter { media: &NoMedia, replay_owner: &owner };
        let fresh = FreshContext {
            tail: TailContext { meter: &meter, rows: &RawRows, archive: &NoArchive, redactor: &NoRedaction, preview: true },
            attachments: &NoAttachments,
        };
        let messages = six_records();
        let cheap = Arc::new(QueueSender::new(vec![ok_response(valid_summary("NEWEST_PART_SUMMARY"), 400, 50)]));
        let session = Arc::new(QueueSender::new(vec![]));
        let resolver = StaticResolver {
            session: Some("sess-trim"),
            routes: vec![
                RouteEntry { step: RouteStep::Maintainer, provider: "p-cheap", model: "cheap-m", context_window: 3_000, sender: cheap.clone() },
                RouteEntry { step: RouteStep::Session, provider: "p-main", model: "main-m", context_window: 4_000, sender: session.clone() },
            ],
        };

        let (step, got) =
            summarize_on_plan(&plan_context(&fresh, &resolver, &messages), &plan(SummaryMode::Maintainer, false)).await.expect("first route summarizes");

        assert_eq!(step, RouteStep::Maintainer);
        assert_eq!(got.summary, valid_summary("NEWEST_PART_SUMMARY"));
        assert_eq!(session.prompts().len(), 0);
        let prompts = cheap.prompts();
        assert_eq!(prompts.len(), 1);
        assert!(prompts[0].contains("MSG_SIX"), "the newest record is summarized");
        assert!(!prompts[0].contains("MSG_ONE"), "the oldest record is what is left out");
    }

    #[tokio::test]
    async fn a_route_that_answers_with_a_failure_is_not_sent_a_second_request() {
        let owner = ProviderId::from("test");
        let meter = MessageMeter { media: &NoMedia, replay_owner: &owner };
        let fresh = FreshContext {
            tail: TailContext { meter: &meter, rows: &RawRows, archive: &NoArchive, redactor: &NoRedaction, preview: true },
            attachments: &NoAttachments,
        };
        let messages = six_records();
        let truncated = StepReply::Ok(SummaryResponse {
            text: valid_summary("CUT_SHORT"),
            tool_call: false,
            stop: Some(StopReason::MaxTokens),
            usage: Some(Usage { input_tokens: 400, output_tokens: 99, ..Usage::default() }),
            input_excludes_cache: false,
            model: None,
        });
        for reply in [truncated, StepReply::Err(SummaryFailure::Overflow("prompt is too long".into()))] {
            let session = Arc::new(QueueSender::new(vec![reply]));
            let resolver = StaticResolver {
                session: Some("sess-once"),
                routes: vec![RouteEntry { step: RouteStep::Session, provider: "p-main", model: "main-m", context_window: 20_000, sender: session.clone() }],
            };

            let outcome = summarize_on_plan(&plan_context(&fresh, &resolver, &messages), &plan(SummaryMode::Session, false)).await;

            assert!(outcome.is_err());
            assert_eq!(session.prompts().len(), 1);
        }
    }

    #[tokio::test]
    async fn a_maintainer_quota_stop_uses_the_configured_alternative_before_the_session() {
        let owner = ProviderId::from("test");
        let meter = MessageMeter { media: &NoMedia, replay_owner: &owner };
        let fresh = FreshContext {
            tail: TailContext { meter: &meter, rows: &RawRows, archive: &NoArchive, redactor: &NoRedaction, preview: true },
            attachments: &NoAttachments,
        };
        let messages = six_records();
        let primary = Arc::new(QueueSender::new(vec![StepReply::Err(SummaryFailure::NextRoute("quota".into()))]));
        let fallback = Arc::new(QueueSender::new(vec![ok_response(valid_summary("ALTERNATIVE"), 400, 50)]));
        let resolver = StaticResolver {
            session: None,
            routes: vec![
                RouteEntry { step: RouteStep::Maintainer, provider: "p", model: "first", context_window: 20_000, sender: primary.clone() },
                RouteEntry { step: RouteStep::Maintainer, provider: "p", model: "next", context_window: 40_000, sender: fallback.clone() },
                RouteEntry { step: RouteStep::Session, provider: "s", model: "main", context_window: 40_000, sender: Arc::new(QueueSender::new(vec![])) },
            ],
        };
        let (step, got) = summarize_on_plan(&plan_context(&fresh, &resolver, &messages), &plan(SummaryMode::Smart, false)).await.unwrap();
        assert_eq!(step, RouteStep::Maintainer);
        assert_eq!(got.summary, valid_summary("ALTERNATIVE"));
        assert_eq!((primary.prompts().len(), fallback.prompts().len()), (1, 1));
    }

    #[tokio::test]
    async fn when_a_wider_route_fails_a_smaller_untouched_route_summarizes_the_trimmed_history() {
        let owner = ProviderId::from("test");
        let meter = MessageMeter { media: &NoMedia, replay_owner: &owner };
        let fresh = FreshContext {
            tail: TailContext { meter: &meter, rows: &RawRows, archive: &NoArchive, redactor: &NoRedaction, preview: true },
            attachments: &NoAttachments,
        };
        let messages = six_records();
        let maint = Arc::new(QueueSender::new(vec![StepReply::Err(SummaryFailure::NextRoute(
            "The plan limit is reached and credit use is off. Turn on credit use or wait for the limit to reset.".into(),
        ))]));
        let session = Arc::new(QueueSender::new(vec![ok_response(valid_summary("SESSION_TRIMMED_FALLBACK"), 400, 50)]));
        let resolver = StaticResolver {
            session: Some("sess-fallback-trimmed"),
            routes: vec![
                RouteEntry { step: RouteStep::Maintainer, provider: "p-wide", model: "wide-m", context_window: 20_000, sender: maint.clone() },
                RouteEntry { step: RouteStep::Session, provider: "p-main", model: "main-m", context_window: 3_000, sender: session.clone() },
            ],
        };

        let (step, got) =
            summarize_on_plan(&plan_context(&fresh, &resolver, &messages), &plan(SummaryMode::Maintainer, false)).await.expect("session recovers with trim");

        assert_eq!(step, RouteStep::Session);
        assert_eq!(got.summary, valid_summary("SESSION_TRIMMED_FALLBACK"));
        assert_eq!((maint.prompts().len(), session.prompts().len()), (1, 1));
        assert!(session.prompts()[0].contains("MSG_SIX"));
        assert!(!session.prompts()[0].contains("MSG_ONE"));
    }

    #[tokio::test]
    async fn when_no_route_holds_the_history_a_trimmed_route_failure_falls_back_to_the_next_route() {
        let owner = ProviderId::from("test");
        let meter = MessageMeter { media: &NoMedia, replay_owner: &owner };
        let fresh = FreshContext {
            tail: TailContext { meter: &meter, rows: &RawRows, archive: &NoArchive, redactor: &NoRedaction, preview: true },
            attachments: &NoAttachments,
        };
        let messages = six_records();
        let maint = Arc::new(QueueSender::new(vec![StepReply::Err(SummaryFailure::NextRoute(
            "The plan limit is reached and credit use is off. Turn on credit use or wait for the limit to reset.".into(),
        ))]));
        let session = Arc::new(QueueSender::new(vec![ok_response(valid_summary("NEXT_TRIMMED_SUMMARY"), 400, 50)]));
        let resolver = StaticResolver {
            session: Some("sess-trim-fallback"),
            routes: vec![
                RouteEntry { step: RouteStep::Maintainer, provider: "p-cheap", model: "cheap-m", context_window: 3_000, sender: maint.clone() },
                RouteEntry { step: RouteStep::Session, provider: "p-main", model: "main-m", context_window: 4_000, sender: session.clone() },
            ],
        };

        let (step, got) =
            summarize_on_plan(&plan_context(&fresh, &resolver, &messages), &plan(SummaryMode::Maintainer, false)).await.expect("next route recovers with trim");

        assert_eq!(step, RouteStep::Session);
        assert_eq!(got.summary, valid_summary("NEXT_TRIMMED_SUMMARY"));
        assert_eq!((maint.prompts().len(), session.prompts().len()), (1, 1));
        assert!(session.prompts()[0].contains("MSG_SIX"));
        assert!(!session.prompts()[0].contains("MSG_ONE"));
    }

    #[tokio::test]
    async fn when_trimmed_fallback_overflows_locally_prior_quota_failure_is_preserved() {
        let owner = ProviderId::from("test");
        let meter = MessageMeter { media: &NoMedia, replay_owner: &owner };
        let fresh = FreshContext {
            tail: TailContext { meter: &meter, rows: &RawRows, archive: &NoArchive, redactor: &NoRedaction, preview: true },
            attachments: &NoAttachments,
        };
        let messages = six_records();
        let maint = Arc::new(QueueSender::new(vec![StepReply::Err(SummaryFailure::NextRoute(
            "The plan limit is reached and credit use is off. Turn on credit use or wait for the limit to reset.".into(),
        ))]));
        let session = Arc::new(QueueSender::new(vec![ok_response(valid_summary("NEVER_SENT"), 400, 50)]));
        let resolver = StaticResolver {
            session: Some("sess-preserve-quota"),
            routes: vec![
                RouteEntry { step: RouteStep::Maintainer, provider: "p-cheap", model: "cheap-m", context_window: 3_000, sender: maint.clone() },
                RouteEntry { step: RouteStep::Session, provider: "p-tiny", model: "tiny-m", context_window: 100, sender: session.clone() },
            ],
        };

        let err = summarize_on_plan(&plan_context(&fresh, &resolver, &messages), &plan(SummaryMode::Maintainer, false)).await.expect_err("both routes fail");

        assert_eq!((maint.prompts().len(), session.prompts().len()), (1, 0));
        match err {
            CompactError::RouteFailed(message, route) => {
                assert!(message.contains("plan limit is reached"), "unexpected message: {message}");
                assert_eq!(route.model, "cheap-m");
            }
            other => panic!("expected maintainer RouteFailed, got {other:?}"),
        }
    }
}
