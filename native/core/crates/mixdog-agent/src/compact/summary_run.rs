//! Writing the conversation summary: the one request a route is sent for it,
//! the route plan (which model writes it), and the fork of the
//! session's cached request.
//!
//! The model call itself, the route lookups and the saved request to fork are
//! the host's: [`SummarySender`], [`RouteResolver`] and [`ForkSource`].

use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::Usage;

use super::conversation::SummaryTrimPlan;
use super::conversation::trim_summary_history;
use super::estimate::MessageMeter;
use super::execution_tail::MessageRows;
use super::fresh::FreshContext;
use super::fresh::effective_budget;
use super::fresh::split_fresh_source;
use super::summary::COMPACTION_SYSTEM_PROMPT;
use super::summary::EnforcedSummary;
use super::summary::HandoffMeta;
use super::summary::bound_summary_tokens;
use super::summary::build_compaction_prompt_with_budget;
use super::summary::enforce_compact_summary_update;
use super::summary::extract_response_text;
use super::summary::fit_compaction_prompt_with_budget;
use super::summary::fit_generated_handoff_message;
use super::summary_schema::complete_when_cut;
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
/// Appended after the history when an answer was cut off by the output limit.
pub const SHORTER_SUMMARY_REQUEST: &str = "\n\n<shorter-summary>\nYour previous answer hit the output limit before it finished. Write the whole summary again from the start, at most about 2,000 words, with no reasoning or notes before it. Keep every section, above all the user's requests and who made them, the constraints and permissions quoted verbatim, the work in progress and the next step; shorten other details, code and quotations first.\n</shorter-summary>";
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
    /// Refused locally before anything was sent: the route has not had its request.
    NotSent,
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
            SummaryFailure::NotSent => Self::Failed("summary request was refused before it was sent".to_owned()),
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
    /// The model's whole window, which a fork of the session's own cached request must fit: the provider takes it whole
    /// whatever share of it the session chose.
    pub model_window: u64,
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
    NotSent,
}

impl FailureReason {
    fn from_sender(failure: &SummaryFailure) -> Self {
        match failure {
            SummaryFailure::Overflow(_) => Self::ContextOverflow,
            SummaryFailure::NextRoute(_) => Self::ProviderUnavailable,
            SummaryFailure::Failed(_) => Self::ProviderError,
            SummaryFailure::Aborted => Self::Aborted,
            SummaryFailure::NotSent => Self::NotSent,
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
            Self::NotSent => "not_sent",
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

/// A fork answer that is a tool call, empty, or cut off by the output limit has already fallen back.
fn accept_fork_summary(text: &str, source: &[AgentMessage], active_request: Option<&str>) -> EnforcedSummary {
    let previous = source.iter().find(|m| crate::project::is_summary_message(m)).map(AgentMessage::text);
    let tail: Vec<AgentMessage> = active_request.into_iter().map(AgentMessage::user).collect();
    enforce_compact_summary_update(text, previous.as_deref(), source, &tail)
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
    /// The length the summary is asked for ([`super::sizes::CompactSizes::summary`]).
    pub summary_tokens: u64,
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

fn call_budgets(base_input_budget: u64, budget: u64, window_bound: Option<WindowBound>, input: &HandoffInput<'_>, previous: Option<&str>) -> CallBudgets {
    let max_output_tokens = input.max_output_tokens;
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
    let mut output_budget = reserved_output.min(budget).min(input.summary_tokens);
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

/// One isolated summary text block on Antigravity CLI (`PROMPT_TEXT_LIMIT` less its 2-byte separator allowance).
const ANTIGRAVITY_SUMMARY_PROMPT_MAX_BYTES: usize = mixdog_ai::providers::antigravity_cli::host::PROMPT_TEXT_LIMIT - 2;
const EMPTY_HISTORY_PLACEHOLDER: &str = "\n<conversation-history>\n[No additional older messages before the preserved recent tail.]\n</conversation-history>";
const EMPTY_HISTORY_WRAPPER: &str = "\n<conversation-history>\n</conversation-history>";

fn antigravity_prompt_byte_limit(provider: Option<&str>) -> Option<usize> {
    let provider = provider.map(mixdog_js::js_trim)?;
    (provider.eq_ignore_ascii_case(mixdog_ai::providers::antigravity_cli::PROVIDER_ID) || provider.eq_ignore_ascii_case("acp-antigravity-cli"))
        .then_some(ANTIGRAVITY_SUMMARY_PROMPT_MAX_BYTES)
}

fn floor_char_boundary(text: &str, max_bytes: usize) -> usize {
    if max_bytes >= text.len() {
        return text.len();
    }
    let mut idx = max_bytes;
    while idx > 0 && !text.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn compaction_prompt_tokens(meter: &MessageMeter<'_>, prompt: &str) -> u64 {
    let mut sys = AgentMessage::user(COMPACTION_SYSTEM_PROMPT);
    sys.message.role = Role::System;
    meter.messages(&[sys, AgentMessage::user(prompt)])
}

fn scaffold_metrics(meter: &MessageMeter<'_>, carried: Option<&str>, active_request: Option<&str>, output_budget: u64) -> (usize, u64) {
    let empty = build_compaction_prompt_with_budget(&[], carried, active_request, Some(output_budget));
    let scaffold = match empty.strip_suffix(EMPTY_HISTORY_PLACEHOLDER) {
        Some(prefix) => format!("{prefix}{EMPTY_HISTORY_WRAPPER}"),
        None => empty,
    };
    let tokens = compaction_prompt_tokens(meter, &scaffold);
    (scaffold.len(), tokens)
}

fn message_min_line_bytes(msg: &AgentMessage) -> usize {
    // Shortest rendered line is `"1. user"` (7 bytes) plus its `\n` separator.
    const MIN_HEADER_AND_SEP: usize = 8;
    let trimmed_len = |s: &str| {
        let trimmed = mixdog_js::js_trim(s);
        trimmed.len() - trimmed.as_bytes().windows(2).filter(|w| *w == b"\r\n").count()
    };
    let text_bytes = match &msg.message.content {
        Content::Text(text) => trimmed_len(text),
        Content::Parts(_) => trimmed_len(&super::text_utils::extract_text(msg)),
    };
    if text_bytes == 0 { MIN_HEADER_AND_SEP } else { MIN_HEADER_AND_SEP + 2 + text_bytes }
}

fn isolated_output_cap(prompt_tokens: u64, window_bound: Option<WindowBound>, unsent: bool) -> Result<Option<u64>, IsolatedError> {
    let Some(wb) = window_bound else { return Ok(None) };
    // The meter estimates: the prompt is counted with the headroom its own budget was sized by.
    let calibrated = ((prompt_tokens as f64) * wb.calibration / COMPACTION_PROMPT_HEADROOM).ceil() as u64;
    let remaining = wb.window.saturating_sub(calibrated);
    if remaining == 0 {
        return Err(IsolatedError {
            failure: SummaryFailure::Overflow(format!("generateFreshHandoffSummary: calibrated prompt ({calibrated}) fills window ({})", wb.window)),
            reason: FailureReason::ContextOverflow,
            unsent,
        });
    }
    Ok(Some(remaining))
}

struct IsolatedSend<'a> {
    prompt: &'a str,
    prompt_tokens: u64,
    call_budget: u64,
    input_budget: u64,
    window_bound: Option<WindowBound>,
    max_output_tokens_at_most: Option<u64>,
    omitted: Option<(usize, usize)>,
}

async fn send_isolated_prompt(
    input: &HandoffInput<'_>,
    request: IsolatedSend<'_>,
    spent: &mut Vec<ForkSpend>,
    log: &IsolatedLog<'_>,
) -> Result<SummaryResponse, IsolatedError> {
    log_summary_request(SummaryRequestLog {
        session: log.session,
        step: log.step,
        provider: input.provider_name,
        model: input.model,
        request: RequestKind::Isolated,
        prompt_tokens: request.prompt_tokens,
        call_budget: request.call_budget,
        input_budget: request.input_budget,
        window: request.window_bound.map(|wb| wb.window),
    });
    if let Some((omitted, of)) = request.omitted
        && omitted > 0
    {
        mixdog_rt::turn_trace!(
            "[compact] summary-trimmed session={} route={} omitted_records={} of={}",
            session_label(log.session),
            route_label(log.step, input.provider_name, input.model),
            omitted,
            of,
        );
    }
    let call = SummaryCall {
        model: input.model.to_owned(),
        max_output_tokens: input.max_output_tokens,
        max_output_tokens_at_most: request.max_output_tokens_at_most,
        fast: input.fast,
        shape: CallShape::compaction(),
    };
    let call_started = tokio::time::Instant::now();
    let send = input.sender.send(COMPACTION_SYSTEM_PROMPT, request.prompt, &call);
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
        call_started,
    );
    if let Some(call_spend) = ForkSpend::of(&response) {
        spent.push(call_spend);
    }
    Ok(response)
}

fn accept_or_log_rejected(
    response: &SummaryResponse,
    previous: Option<&str>,
    source: &[AgentMessage],
    input: &HandoffInput<'_>,
    log: &IsolatedLog<'_>,
) -> Result<EnforcedSummary, IsolatedError> {
    accept_isolated_summary(response, previous, source, input.active_request).map_err(|(kind, failure)| {
        log_summary_rejected(log.session, log.step, input.provider_name, input.model, RequestKind::Isolated, kind, response);
        IsolatedError { failure, reason: FailureReason::Rejected(kind), unsent: false }
    })
}

fn finalize_isolated_summary(
    meter: &MessageMeter<'_>,
    rows: &dyn MessageRows,
    head: &[AgentMessage],
    accepted: &EnforcedSummary,
    budget: u64,
    input: &HandoffInput<'_>,
) -> Result<String, IsolatedError> {
    let summary = bound_summary_tokens(&accepted.summary, budget);
    fit_generated_handoff_message(meter, rows, head, &summary, budget, &HandoffMeta { provider: input.provider_name, model: input.model }).ok_or_else(
        || IsolatedError {
            failure: SummaryFailure::Failed(format!("generateFreshHandoffSummary: summary cannot fit budget={budget}")),
            reason: FailureReason::ProviderError,
            unsent: false,
        },
    )?;
    Ok(summary)
}

#[derive(Clone, Copy)]
struct FoldLimits {
    token_limit: u64,
    output_budget: u64,
    byte_limit: usize,
}

#[derive(Clone, Copy)]
struct FoldCursor {
    msg_idx: usize,
    byte_offset: usize,
}

struct FoldWindow<'a> {
    prompt: String,
    prompt_tokens: u64,
    scaffold: Option<(usize, u64)>,
    messages: Cow<'a, [AgentMessage]>,
    next_msg_idx: usize,
    next_byte_offset: usize,
}

struct OversizedMessage {
    msg_idx: usize,
    text: String,
    line_overhead_first: usize,
    line_overhead_cont: usize,
}

struct FoldPlanner<'a> {
    meter: &'a MessageMeter<'a>,
    active_head: &'a [AgentMessage],
    msg_min_bytes: Vec<Option<usize>>,
    oversized: Option<OversizedMessage>,
}

fn try_fit_fold_prompt(
    meter: &MessageMeter<'_>,
    items: &[AgentMessage],
    carried: Option<&str>,
    active_request: Option<&str>,
    limits: FoldLimits,
) -> Option<(String, u64)> {
    let prompt = build_compaction_prompt_with_budget(items, carried, active_request, Some(limits.output_budget));
    if prompt.len() > limits.byte_limit {
        return None;
    }
    let tokens = compaction_prompt_tokens(meter, &prompt);
    (tokens <= limits.token_limit).then_some((prompt, tokens))
}

fn sliced_message(base: &AgentMessage, text: &str, continuation: bool) -> AgentMessage {
    let mut msg = base.clone();
    msg.message.content = Content::Text(text.to_owned().into());
    if continuation {
        msg.message.tool_calls.clear();
    }
    msg
}

impl<'a> FoldPlanner<'a> {
    fn new(meter: &'a MessageMeter<'a>, active_head: &'a [AgentMessage]) -> Self {
        Self { meter, active_head, msg_min_bytes: vec![None; active_head.len()], oversized: None }
    }

    fn min_bytes(&mut self, idx: usize) -> usize {
        *self.msg_min_bytes[idx].get_or_insert_with(|| message_min_line_bytes(&self.active_head[idx]))
    }

    fn release_oversized_before(&mut self, msg_idx: usize) {
        if self.oversized.as_ref().is_some_and(|state| state.msg_idx < msg_idx) {
            self.oversized = None;
        }
    }

    fn ensure_oversized(&mut self, msg_idx: usize, output_budget: u64) {
        if self.oversized.as_ref().is_some_and(|state| state.msg_idx == msg_idx) {
            return;
        }
        let msg = &self.active_head[msg_idx];
        let raw = super::text_utils::extract_text(msg);
        let text = mixdog_js::js_trim(&raw).replace("\r\n", "\n");
        let (base_bytes, _) = scaffold_metrics(self.meter, None, None, output_budget);
        let overhead = |continuation: bool| {
            let empty = sliced_message(msg, "", continuation);
            // Non-empty text adds `":\n"` (2 bytes) after `"{n}. {label}"`.
            build_compaction_prompt_with_budget(std::slice::from_ref(&empty), None, None, Some(output_budget)).len().saturating_sub(base_bytes) + 2
        };
        self.oversized = Some(OversizedMessage { msg_idx, text, line_overhead_first: overhead(false), line_overhead_cont: overhead(true) });
    }

    fn slice_oversized(
        &mut self,
        cursor: FoldCursor,
        carried: Option<&str>,
        active_request: Option<&str>,
        scaffold: (usize, u64),
        limits: FoldLimits,
    ) -> Option<FoldWindow<'a>> {
        self.ensure_oversized(cursor.msg_idx, limits.output_budget);
        let state = self.oversized.as_ref().expect("oversized message cached");
        let msg = &self.active_head[cursor.msg_idx];
        let continuation = cursor.byte_offset > 0;
        let full_text = state.text.as_str();
        if cursor.byte_offset >= full_text.len() {
            let empty = sliced_message(msg, "", continuation);
            let (prompt, prompt_tokens) = try_fit_fold_prompt(self.meter, std::slice::from_ref(&empty), carried, active_request, limits)?;
            return Some(FoldWindow {
                prompt,
                prompt_tokens,
                scaffold: Some(scaffold),
                messages: Cow::Owned(vec![empty]),
                next_msg_idx: cursor.msg_idx + 1,
                next_byte_offset: 0,
            });
        }
        let remaining = &full_text[cursor.byte_offset..];
        let line_overhead = if continuation { state.line_overhead_cont } else { state.line_overhead_first };
        let avail_text_bytes = limits.byte_limit.saturating_sub(scaffold.0).saturating_sub(line_overhead);
        let max_end = floor_char_boundary(remaining, remaining.len().min(avail_text_bytes));
        let first_end = remaining.chars().next().map_or(0, char::len_utf8);
        if first_end == 0 || max_end < first_end {
            return None;
        }
        let fit_slice = |end: usize| {
            let slice = sliced_message(msg, &remaining[..end], continuation);
            let (prompt, tokens) = try_fit_fold_prompt(self.meter, std::slice::from_ref(&slice), carried, active_request, limits)?;
            Some((prompt, tokens, slice))
        };
        let (mut best_end, mut best) = if let Some(slice) = fit_slice(max_end) {
            (max_end, slice)
        } else {
            let mut best = fit_slice(first_end)?;
            let mut best_end = first_end;
            let mut lo = first_end + 1;
            let mut hi = max_end - 1;
            while lo <= hi {
                let mid = lo + (hi - lo) / 2;
                let end = floor_char_boundary(remaining, mid);
                if end <= best_end {
                    lo = mid + 1;
                } else if let Some(slice) = fit_slice(end) {
                    best_end = end;
                    best = slice;
                    lo = mid + 1;
                } else {
                    hi = end - 1;
                }
            }
            (best_end, best)
        };
        if best_end < remaining.len() {
            let search_from = floor_char_boundary(remaining, best_end - best_end / 10);
            let tail = &remaining[search_from..best_end];
            if let Some(rel) = tail.rfind('\n').or_else(|| tail.rfind(|c: char| c.is_ascii_whitespace()))
                && rel + 1 < tail.len()
                && let Some(slice) = fit_slice(search_from + rel + 1)
            {
                best_end = search_from + rel + 1;
                best = slice;
            }
        }
        let (prompt, prompt_tokens, slice) = best;
        let next_offset = cursor.byte_offset + best_end;
        let (next_msg_idx, next_byte_offset) = if next_offset >= full_text.len() { (cursor.msg_idx + 1, 0) } else { (cursor.msg_idx, next_offset) };
        Some(FoldWindow { prompt, prompt_tokens, scaffold: Some(scaffold), messages: Cow::Owned(vec![slice]), next_msg_idx, next_byte_offset })
    }

    fn next_window(
        &mut self,
        cursor: FoldCursor,
        carried: Option<&str>,
        active_request: Option<&str>,
        scaffold: (usize, u64),
        limits: FoldLimits,
    ) -> Option<FoldWindow<'a>> {
        if self.active_head.is_empty() {
            let (prompt, prompt_tokens) = try_fit_fold_prompt(self.meter, &[], carried, active_request, limits)?;
            return Some(FoldWindow { prompt, prompt_tokens, scaffold: Some(scaffold), messages: Cow::Borrowed(&[]), next_msg_idx: 0, next_byte_offset: 0 });
        }
        if limits.byte_limit <= scaffold.0 || limits.token_limit < scaffold.1 {
            return None;
        }
        if cursor.byte_offset > 0 {
            return self.slice_oversized(cursor, carried, active_request, scaffold, limits);
        }
        let avail_bytes = limits.byte_limit - scaffold.0;
        let mut sum_bytes = 0usize;
        let mut max_end = cursor.msg_idx;
        while max_end < self.active_head.len() {
            let msg_bytes = self.min_bytes(max_end);
            if max_end > cursor.msg_idx && sum_bytes.saturating_add(msg_bytes) > avail_bytes {
                break;
            }
            sum_bytes = sum_bytes.saturating_add(msg_bytes);
            max_end += 1;
        }
        if max_end == cursor.msg_idx + 1 && sum_bytes > avail_bytes {
            return self.slice_oversized(cursor, carried, active_request, scaffold, limits);
        }
        let fit_window = |end: usize| {
            let messages = &self.active_head[cursor.msg_idx..end];
            let (prompt, prompt_tokens) = try_fit_fold_prompt(self.meter, messages, carried, active_request, limits)?;
            Some(FoldWindow { prompt, prompt_tokens, scaffold: Some(scaffold), messages: Cow::Borrowed(messages), next_msg_idx: end, next_byte_offset: 0 })
        };
        if let Some(window) = fit_window(max_end) {
            return Some(window);
        }
        if max_end == cursor.msg_idx + 1 {
            return self.slice_oversized(cursor, carried, active_request, scaffold, limits);
        }
        let Some(mut best) = fit_window(cursor.msg_idx + 1) else {
            return self.slice_oversized(cursor, carried, active_request, scaffold, limits);
        };
        let mut lo = cursor.msg_idx + 2;
        let mut hi = max_end - 1;
        while lo <= hi {
            let mid = lo + (hi - lo) / 2;
            if let Some(window) = fit_window(mid) {
                best = window;
                lo = mid + 1;
            } else {
                hi = mid - 1;
            }
        }
        Some(best)
    }
}

struct AntigravityFoldRun<'a> {
    meter: &'a MessageMeter<'a>,
    rows: &'a dyn MessageRows,
    head: &'a [AgentMessage],
    active_head: &'a [AgentMessage],
    input: &'a HandoffInput<'a>,
    initial_budgets: CallBudgets,
    budget: u64,
    base: u64,
    window_bound: Option<WindowBound>,
    trim_oldest: bool,
    prompt_byte_limit: usize,
    started: tokio::time::Instant,
}

#[derive(Clone, Copy)]
struct RetryCeilings {
    byte_limit: usize,
    token_limit: u64,
    scaffold_bytes: usize,
    scaffold_tokens: u64,
}

async fn generate_antigravity_folded_summary(
    run: AntigravityFoldRun<'_>,
    previous: Option<String>,
    spent: &mut Vec<ForkSpend>,
    log: IsolatedLog<'_>,
) -> Result<Generated, IsolatedError> {
    let mut fast_whole = if !run.trim_oldest {
        let whole =
            build_compaction_prompt_with_budget(run.active_head, previous.as_deref(), run.input.active_request, Some(run.initial_budgets.output_budget));
        let whole_tokens = compaction_prompt_tokens(run.meter, &whole);
        if whole_tokens > run.initial_budgets.call_budget {
            return Err(IsolatedError::overflow(format!(
                "generateFreshHandoffSummary: complete source cannot fit call budget={}",
                run.initial_budgets.call_budget
            )));
        }
        (whole.len() <= run.prompt_byte_limit).then_some((whole, whole_tokens))
    } else {
        None
    };

    let mut planner = FoldPlanner::new(run.meter, run.active_head);
    let mut retry_ceilings: Option<RetryCeilings> = None;
    let mut carried = previous;
    let mut cursor = FoldCursor { msg_idx: 0, byte_offset: 0 };
    let mut calls = 0u32;
    let mut total_usage: Option<Usage> = None;
    let mut usage_excludes_cache = false;
    let mut last_overflow: Option<IsolatedError> = None;

    loop {
        let (window, window_call_budget, window_input_budget, window_output_budget, window_active) = if let Some((prompt, prompt_tokens)) = fast_whole.take() {
            (
                FoldWindow {
                    prompt,
                    prompt_tokens,
                    scaffold: None,
                    messages: Cow::Borrowed(run.active_head),
                    next_msg_idx: run.active_head.len(),
                    next_byte_offset: 0,
                },
                run.initial_budgets.call_budget,
                run.initial_budgets.input_budget,
                run.initial_budgets.output_budget,
                run.input.active_request,
            )
        } else {
            let wb = call_budgets(run.base, run.budget, run.window_bound, run.input, carried.as_deref());
            let full_scaffold = scaffold_metrics(run.meter, carried.as_deref(), run.input.active_request, wb.output_budget);
            let limits_for = |ceilings: Option<RetryCeilings>| FoldLimits {
                token_limit: ceilings.map_or(wb.call_budget, |rc| wb.call_budget.min(rc.token_limit)),
                output_budget: wb.output_budget,
                byte_limit: ceilings.map_or(run.prompt_byte_limit, |rc| run.prompt_byte_limit.min(rc.byte_limit)),
            };
            let mut plan_for = |limits: FoldLimits, allow_omit_active: bool| {
                planner.next_window(cursor, carried.as_deref(), run.input.active_request, full_scaffold, limits).map(|w| (w, run.input.active_request)).or_else(
                    || {
                        if !allow_omit_active {
                            return None;
                        }
                        // Orientation stays verbatim outside the summary; omit it only when needed to keep full carried instructions.
                        run.input.active_request.filter(|s| !mixdog_js::js_trim(s).is_empty())?;
                        let without_active = scaffold_metrics(run.meter, carried.as_deref(), None, wb.output_budget);
                        planner.next_window(cursor, carried.as_deref(), None, without_active, limits).map(|w| (w, None))
                    },
                )
            };
            let mut limits = limits_for(retry_ceilings);
            let mut planned = plan_for(limits, retry_ceilings.is_none() || last_overflow.is_some());
            if last_overflow.is_none()
                && let Some(rc) = retry_ceilings
            {
                let scaffold_grew = full_scaffold.0 > rc.scaffold_bytes || full_scaffold.1 > rc.scaffold_tokens;
                let starved = planned.is_none() || (scaffold_grew && cursor.byte_offset == 0 && planned.as_ref().is_some_and(|(w, _)| w.next_byte_offset > 0));
                if starved {
                    retry_ceilings = None;
                    limits = limits_for(None);
                    planned = plan_for(limits, true);
                }
            }
            let Some((window, active_used)) = planned else {
                return Err(last_overflow.unwrap_or_else(|| IsolatedError {
                    failure: SummaryFailure::Overflow(format!(
                        "generateFreshHandoffSummary: fold window cannot fit call budget={} byte_limit={}",
                        limits.token_limit, limits.byte_limit
                    )),
                    reason: FailureReason::ContextOverflow,
                    unsent: calls == 0,
                }));
            };
            (window, limits.token_limit, wb.input_budget, wb.output_budget, active_used)
        };

        let max_output_tokens_at_most = isolated_output_cap(window.prompt_tokens, run.window_bound, calls == 0)?;
        calls += 1;
        let send = IsolatedSend {
            prompt: &window.prompt,
            prompt_tokens: window.prompt_tokens,
            call_budget: window_call_budget,
            input_budget: window_input_budget,
            window_bound: run.window_bound,
            max_output_tokens_at_most,
            omitted: None,
        };
        let response = match send_isolated_prompt(run.input, send, spent, &log).await {
            Ok(response) => response,
            Err(err) if matches!(err.failure, SummaryFailure::Overflow(_)) => {
                let (scaffold_bytes, scaffold_tokens) =
                    window.scaffold.unwrap_or_else(|| scaffold_metrics(run.meter, carried.as_deref(), window_active, window_output_budget));
                let sent_conv_bytes = window.prompt.len().saturating_sub(scaffold_bytes);
                let sent_conv_tokens = window.prompt_tokens.saturating_sub(scaffold_tokens);
                let next_conv_bytes = sent_conv_bytes / 2;
                let next_conv_tokens = sent_conv_tokens / 2;
                if next_conv_bytes == 0 || next_conv_tokens == 0 {
                    return Err(err);
                }
                let next_byte_limit = scaffold_bytes.saturating_add(next_conv_bytes);
                let next_token_limit = scaffold_tokens.saturating_add(next_conv_tokens);
                if next_byte_limit >= window.prompt.len() && next_token_limit >= window.prompt_tokens {
                    return Err(err);
                }
                let capped_bytes = retry_ceilings.map_or(run.prompt_byte_limit, |rc| rc.byte_limit).min(next_byte_limit);
                let capped_tokens = window_call_budget.min(next_token_limit);
                retry_ceilings = Some(RetryCeilings { byte_limit: capped_bytes, token_limit: capped_tokens, scaffold_bytes, scaffold_tokens });
                last_overflow = Some(err);
                continue;
            }
            Err(err) => return Err(err),
        };
        last_overflow = None;

        if let Some(ref usage) = response.usage {
            if total_usage.is_none() {
                usage_excludes_cache = response.input_excludes_cache;
                total_usage = add_usage(None, Some(usage));
            } else {
                let restated = restated_usage(usage.clone(), response.input_excludes_cache, usage_excludes_cache);
                total_usage = add_usage(total_usage, Some(&restated));
            }
        }

        let accepted = accept_or_log_rejected(&response, carried.as_deref(), window.messages.as_ref(), run.input, &log)?;
        cursor = FoldCursor { msg_idx: window.next_msg_idx, byte_offset: window.next_byte_offset };
        planner.release_oversized_before(cursor.msg_idx);
        if cursor.msg_idx >= run.active_head.len() {
            let summary = finalize_isolated_summary(run.meter, run.rows, run.head, &accepted, run.budget, run.input)?;
            let input_excludes_cache = if total_usage.is_some() { usage_excludes_cache } else { response.input_excludes_cache };
            return Ok(Generated {
                summary,
                repaired: accepted.repaired,
                stop: response.stop,
                usage: total_usage,
                input_excludes_cache,
                calls,
                mode: "isolated",
                duration_ms: elapsed_ms(run.started),
                ..Generated::default()
            });
        }
        carried = Some(bound_summary_tokens(&accepted.summary, run.budget));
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

/// Isolated summary on a route: one request by default, or sequential window folding on Antigravity CLI when the
/// prompt exceeds its single-block byte cap. It reads no cached prefix, so the old tool results in
/// `trim_plan` go to it cut. A history that does not fit the route's token window fails before anything is sent, unless
/// `trim_oldest` cuts more recent ones too and then leaves out the oldest records.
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
    let b = call_budgets(base, budget, window_bound, input, previous.as_deref());
    let live_trim_plan = trim_plan.and_then(|plan| plan.remap_for_live(messages.len(), source.live_input_indices.as_deref()));
    let trim_target = trim_oldest.then_some(b.call_budget);
    let trimmed = trim_summary_history(meter, &head, previous.as_deref(), input.active_request, trim_target, Some(b.output_budget), live_trim_plan.as_ref());
    let active_head = trimmed.messages.as_ref();
    if trimmed.trimmed_records > 0 {
        mixdog_rt::turn_trace!(
            "[compact] summary-input-trimmed session={} route={} trimmed_records={} before_est_tokens={} after_est_tokens={} call_budget={}",
            session_label(log.session),
            route_label(log.step, input.provider_name, input.model),
            trimmed.trimmed_records,
            trimmed.before_tokens,
            trimmed.after_tokens,
            b.call_budget,
        );
    }
    if let Some(prompt_byte_limit) = antigravity_prompt_byte_limit(input.provider_name) {
        return generate_antigravity_folded_summary(
            AntigravityFoldRun {
                meter,
                rows,
                head: &head,
                active_head,
                input,
                initial_budgets: b,
                budget,
                base,
                window_bound,
                trim_oldest,
                prompt_byte_limit,
                started,
            },
            previous,
            spent,
            log,
        )
        .await;
    }
    let fit = |items: &[AgentMessage], prev: Option<&str>, active: Option<&str>| {
        fit_compaction_prompt_with_budget(meter, items, prev, active, b.call_budget, Some(b.output_budget))
    };
    let Some((prompt, omitted)) = fit_history(&fit, active_head, previous.as_deref(), input.active_request, trim_oldest) else {
        return Err(IsolatedError::overflow(format!("generateFreshHandoffSummary: complete source cannot fit call budget={}", b.call_budget)));
    };
    let prompt_tokens = compaction_prompt_tokens(meter, &prompt);
    let max_output_tokens_at_most = isolated_output_cap(prompt_tokens, window_bound, true)?;
    let send = IsolatedSend {
        prompt: &prompt,
        prompt_tokens,
        call_budget: b.call_budget,
        input_budget: b.input_budget,
        window_bound,
        max_output_tokens_at_most,
        omitted: Some((omitted, active_head.len())),
    };
    let first = send_isolated_prompt(input, send, spent, &log).await?;
    let (response, accepted, usage, calls) = match accept_or_log_rejected(&first, previous.as_deref(), &active_head[omitted..], input, &log) {
        Ok(accepted) => {
            let usage = add_usage(None, first.usage.as_ref());
            (first, accepted, usage, 1)
        }
        // An answer cut off by the output limit is asked for once more, shorter, with the same prompt ahead of the request.
        Err(err) if err.reason == FailureReason::Rejected(RejectionKind::OutputLimit) => {
            let shorter = format!("{prompt}{SHORTER_SUMMARY_REQUEST}");
            let shorter_tokens = compaction_prompt_tokens(meter, &shorter);
            let Ok(max_output_tokens_at_most) = isolated_output_cap(shorter_tokens, window_bound, false) else { return Err(err) };
            let retry = IsolatedSend {
                prompt: &shorter,
                prompt_tokens: shorter_tokens,
                call_budget: b.call_budget,
                input_budget: b.input_budget,
                window_bound,
                max_output_tokens_at_most,
                omitted: None,
            };
            let second = send_isolated_prompt(input, retry, spent, &log).await?;
            let accepted = accept_or_log_rejected(&second, previous.as_deref(), &active_head[omitted..], input, &log)?;
            let usage = add_usage(add_usage(None, first.usage.as_ref()), second.usage.as_ref());
            (second, accepted, usage, 2)
        }
        Err(err) => return Err(err),
    };
    let summary = finalize_isolated_summary(meter, rows, &head, &accepted, budget, input)?;
    Ok(Generated {
        summary,
        repaired: accepted.repaired,
        stop: response.stop,
        usage,
        input_excludes_cache: response.input_excludes_cache,
        calls,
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
    /// The same fork asking for a shorter summary ([`SHORTER_SUMMARY_REQUEST`]), after an answer the output limit cut off.
    async fn send_shorter(&self, _route: &SummaryRoute) -> Result<SummaryResponse, SummaryFailure> {
        Err(SummaryFailure::NotSent)
    }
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
/// route says so: the route has had its request. A terminal refusal does not fall back. An answer cut off by the output
/// limit with a section missing is asked for once more, shorter, on the same cached request.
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
    let window = (route.model_window as f64 / route.calibration).floor() as u64;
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
        window: Some(route.model_window),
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
            let sent = !matches!(error, SummaryFailure::NotSent);
            let message = match error {
                SummaryFailure::NextRoute(text) | SummaryFailure::Failed(text) | SummaryFailure::Overflow(text) => Some(text),
                SummaryFailure::Aborted | SummaryFailure::NotSent => None,
            };
            return Ok(Forked::Fallback { reason: "error", spent: None, sent, message });
        }
    };
    let log_answer = |response: &SummaryResponse| {
        log_spend(spent, response, (route.step.name(), &route.provider_name, &route.model, true), route.fast, None, request.cache_strategy.clone(), started);
    };
    let log_rejected = |kind: RejectionKind, response: &SummaryResponse| {
        log_summary_rejected(session, route.step.name(), Some(&route.provider_name), &route.model, RequestKind::Fork, kind, response);
    };
    log_answer(&response);
    let mut response = response;
    let mut calls = 1;
    let mut text = extract_response_text(&response.text);
    if is_output_limit(response.stop.as_ref()) && !response.tool_call {
        text = match complete_when_cut(&text) {
            Some(complete) => complete,
            None => {
                log_rejected(RejectionKind::OutputLimit, &response);
                let shorter = match fork.send_shorter(route).await {
                    Ok(shorter) => shorter,
                    Err(SummaryFailure::Aborted) => return Err(SummaryFailure::Aborted),
                    Err(_) => return Ok(fork_fallback(session, route, RejectionKind::OutputLimit, "output_limit", &response)),
                };
                log_answer(&shorter);
                calls = 2;
                let usage = add_usage(add_usage(None, response.usage.as_ref()), shorter.usage.as_ref());
                response = SummaryResponse { usage, ..shorter };
                let text = extract_response_text(&response.text);
                if is_output_limit(response.stop.as_ref()) {
                    let Some(complete) = complete_when_cut(&text) else {
                        log_rejected(RejectionKind::OutputLimit, &response);
                        return Ok(fork_fallback(session, route, RejectionKind::OutputLimit, "output_limit", &response));
                    };
                    complete
                } else {
                    text
                }
            }
        };
    }
    if !response.tool_call && !is_output_limit(response.stop.as_ref()) && !natural_summary_stop(response.stop.as_ref()) {
        log_rejected(RejectionKind::UnnaturalStop, &response);
        return Err(SummaryFailure::Failed(rejected(&response, "the answer did not end naturally")));
    }
    for (rejected, kind, reason) in [(response.tool_call, RejectionKind::ToolCall, "tool_call"), (text.is_empty(), RejectionKind::EmptyOutput, "empty")] {
        if rejected {
            log_rejected(kind, &response);
            return Ok(fork_fallback(session, route, kind, reason, &response));
        }
    }
    let accepted = accept_fork_summary(&text, conversation_input, active_request);
    Ok(Forked::Generated(Generated {
        summary: accepted.summary,
        repaired: accepted.repaired,
        stop: response.stop,
        usage: response.usage,
        input_excludes_cache: response.input_excludes_cache,
        calls,
        mode: "shared-prefix",
        shared_prefix_fallback: None,
        duration_ms: elapsed_ms(started),
        ..Generated::default()
    }))
}

/// The route had its request in a fork that wrote no summary to accept.
fn fork_fallback(session: Option<&str>, route: &SummaryRoute, kind: RejectionKind, reason: &'static str, response: &SummaryResponse) -> Forked {
    log_route_fallback(session, route.step.name(), Some(&route.provider_name), &route.model, RequestKind::Fork, FailureReason::Rejected(kind).as_str());
    Forked::Fallback { reason, spent: ForkSpend::of(response), sent: true, message: None }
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
    /// The length the summary is asked for ([`super::sizes::CompactSizes::summary`]).
    pub summary_tokens: u64,
    /// What the summary is written from (`conversation_summary_input`).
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
            summary_tokens: cx.summary_tokens,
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
/// summary from every record, each untouched route whose window was too small is tried in
/// order with more recent read/grep bodies trimmed to its budget and then its oldest records omitted.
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
    let mut failures = RouteFailures::default();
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
                        failures.record_sent(&route, unanswered(&not_forked, &route));
                    }
                    unforked_reason = Some(not_forked.reason);
                }
                Err((reason, error)) if matches!(error, SummaryFailure::NextRoute(_) | SummaryFailure::Overflow(_)) => {
                    log_route_fallback(session, route.step.name(), Some(&route.provider_name), &route.model, RequestKind::Fork, reason.as_str());
                    tried.insert((route.provider_name.clone(), route.model.clone()));
                    failures.record_sent(&route, on_route(error, &route));
                    unforked_reason = Some("timeout");
                }
                Err((_, error)) => return Err(on_route(error, &route)),
            },
            Ok(None) => {}
            Err(error) if matches!(error, SummaryFailure::NextRoute(_)) => {
                log_route_fallback(session, RouteStep::Session.name(), None, "unresolved", RequestKind::Fork, FailureReason::ProviderUnavailable.as_str());
                failures.unresolved = Some(error.into());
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
                failures.unresolved = Some(error.into());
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
                        failures.record_sent(&route, unanswered(&not_forked, &route));
                        continue;
                    }
                    not_forked.reason
                }
                Err((reason, error)) if matches!(error, SummaryFailure::NextRoute(_) | SummaryFailure::Overflow(_)) => {
                    log_route_fallback(session, route.step.name(), Some(&route.provider_name), &route.model, RequestKind::Fork, reason.as_str());
                    failures.record_sent(&route, on_route(error, &route));
                    continue;
                }
                Err((_, error)) => return Err(on_route(error, &route)),
            }
        } else {
            "cold_cache"
        };
        match isolated_on_route(cx, &route, reason, false, trim_plan, &mut route_spend, session).await {
            Ok(done) => return Ok(written(route, done, prior_spend)),
            Err(err) if matches!(err.failure, SummaryFailure::NextRoute(_) | SummaryFailure::Overflow(_)) => {
                prior_spend.extend(route_spend);
                log_route_fallback(session, route.step.name(), Some(&route.provider_name), &route.model, RequestKind::Isolated, err.reason.as_str());
                let unfit = err.unsent && matches!(err.failure, SummaryFailure::Overflow(_));
                failures.record_isolated(err.unsent, &route, on_route(err.failure, &route));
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
                failures.record_isolated(err.unsent, &route, on_route(err.failure, &route));
            }
            Err(err) => return Err(on_route(err.failure, &route)),
        }
    }
    Err(failures.into_error())
}

/// The failures of a summary's route ladder. The first failure of a sent request names the run's error; later sent
/// failures are only listed after it, by the route they failed on.
#[derive(Default)]
struct RouteFailures {
    sent: Option<CompactError>,
    later: Vec<String>,
    unresolved: Option<CompactError>,
    unsent: Option<CompactError>,
}

impl RouteFailures {
    fn record_sent(&mut self, route: &SummaryRoute, error: CompactError) {
        if self.sent.is_none() {
            self.sent = Some(error);
            return;
        }
        let text = match error {
            CompactError::RouteFailed(text, _) | CompactError::Overflow(text) | CompactError::Failed(text) => text,
            CompactError::Aborted => "aborted".into(),
        };
        self.later.push(format!("{}/{}: {text}", route.provider_name, route.model));
    }

    /// An isolated summary's failure: one never sent is kept apart from the sent ones.
    fn record_isolated(&mut self, unsent: bool, route: &SummaryRoute, error: CompactError) {
        if unsent {
            self.unsent = Some(error);
        } else {
            self.record_sent(route, error);
        }
    }

    fn into_error(self) -> CompactError {
        let first_sent = self.sent.map(|error| with_later_failures(error, &self.later));
        first_sent.or(self.unresolved).or(self.unsent).unwrap_or_else(|| CompactError::Failed("compact summary route unavailable".into()))
    }
}

fn with_later_failures(error: CompactError, later: &[String]) -> CompactError {
    if later.is_empty() {
        return error;
    }
    let note = format!(" (later routes also failed: {})", later.join("; "));
    match error {
        CompactError::Overflow(text) => CompactError::Overflow(text + &note),
        CompactError::Failed(text) => CompactError::Failed(text + &note),
        CompactError::RouteFailed(text, route) => CompactError::RouteFailed(text + &note, route),
        CompactError::Aborted => CompactError::Aborted,
    }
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

    /// A warm fork of `prompt_tokens` on `p`/`m` that answers with a summary; counts its sends.
    struct WarmFork {
        prompt_tokens: u64,
        sends: std::sync::atomic::AtomicUsize,
    }
    #[async_trait]
    impl ForkSource for WarmFork {
        fn warm(&self) -> bool {
            true
        }
        fn request(&self) -> Option<ForkRequest> {
            Some(ForkRequest {
                provider_name: "p".into(),
                model: "m".into(),
                prompt_tokens: self.prompt_tokens,
                shared_prefix_messages: 1,
                cache_strategy: None,
            })
        }
        async fn send(&self, _: &SummaryRoute) -> Result<SummaryResponse, SummaryFailure> {
            self.sends.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let StepReply::Ok(response) = ok_response(valid_summary("forked"), self.prompt_tokens, 500) else { unreachable!() };
            Ok(response)
        }
    }

    /// The fork of the session's own request fits the model's whole window, not the share the session chose: compaction
    /// fires when the chosen window is full, and the provider still takes the fork while the model has room.
    #[tokio::test]
    async fn a_fork_runs_while_the_models_window_has_room_and_falls_back_once_it_is_full() {
        let route = SummaryRoute {
            model_window: 200_000,
            ..RouteEntry { step: RouteStep::Session, provider: "p", model: "m", context_window: 100_000, sender: Arc::new(QueueSender::new(vec![])) }.route()
        };
        let input = [AgentMessage::user("go")];
        let full_choice = WarmFork { prompt_tokens: 120_000, sends: Default::default() };
        let forked = summarize_on_shared_prefix(&full_choice, &route, &input).await.expect("no abort");
        assert!(!matches!(forked, Forked::Fallback { reason: "window", .. }), "the chosen window is full, the model's is not");
        assert_eq!(full_choice.sends.load(std::sync::atomic::Ordering::SeqCst), 1, "the fork went out");
        let full_model = WarmFork { prompt_tokens: 200_000 - SUMMARY_OUTPUT_TOKENS + 1, sends: Default::default() };
        let forked = summarize_on_shared_prefix(&full_model, &route, &input).await.expect("no abort");
        assert!(matches!(forked, Forked::Fallback { reason: "window", sent: false, .. }), "the model's window cannot take it");
        assert_eq!(full_model.sends.load(std::sync::atomic::Ordering::SeqCst), 0);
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
                model_window: self.context_window,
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
            let mut replies = vec![StepReply::Ok(bad_response)];
            if expected_reject == "output_limit" {
                // A cut-off answer is asked for once more, shorter; cut off again, it fails the route.
                replies.push(StepReply::Ok(SummaryResponse {
                    text: "SECRET_TRUNCATED_SUMMARY".into(),
                    tool_call: false,
                    stop: Some(StopReason::MaxTokens),
                    usage: None,
                    input_excludes_cache: false,
                    model: None,
                }));
            }
            let cheap = Arc::new(QueueSender::new(replies));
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
                summary_tokens: 6_000,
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
                    model_window: 1_000_000,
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
            summary_tokens: 6_000,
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
            summary_tokens: 6_000,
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
                RouteEntry { step: RouteStep::Maintainer, provider: "p-cheap", model: "cheap-m", context_window: 4_000, sender: cheap.clone() },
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

    fn truncated_response(marker: &str) -> StepReply {
        StepReply::Ok(SummaryResponse {
            text: valid_summary(marker),
            tool_call: false,
            stop: Some(StopReason::MaxTokens),
            usage: Some(Usage { input_tokens: 400, output_tokens: 99, ..Usage::default() }),
            input_excludes_cache: false,
            model: None,
        })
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
        let session = Arc::new(QueueSender::new(vec![StepReply::Err(SummaryFailure::Overflow("prompt is too long".into()))]));
        let resolver = StaticResolver {
            session: Some("sess-once"),
            routes: vec![RouteEntry { step: RouteStep::Session, provider: "p-main", model: "main-m", context_window: 20_000, sender: session.clone() }],
        };

        let outcome = summarize_on_plan(&plan_context(&fresh, &resolver, &messages), &plan(SummaryMode::Session, false)).await;

        assert!(outcome.is_err());
        assert_eq!(session.prompts().len(), 1);
    }

    #[tokio::test]
    async fn a_summary_cut_off_by_the_output_limit_is_asked_for_once_more_shorter() {
        let owner = ProviderId::from("test");
        let meter = MessageMeter { media: &NoMedia, replay_owner: &owner };
        let fresh = FreshContext {
            tail: TailContext { meter: &meter, rows: &RawRows, archive: &NoArchive, redactor: &NoRedaction, preview: true },
            attachments: &NoAttachments,
        };
        let messages = six_records();
        let route = |sender: Arc<QueueSender>| StaticResolver {
            session: Some("sess-shorter"),
            routes: vec![RouteEntry { step: RouteStep::Session, provider: "p-main", model: "main-m", context_window: 20_000, sender }],
        };

        let recovered = Arc::new(QueueSender::new(vec![truncated_response("CUT_SHORT"), ok_response(valid_summary("SHORTER"), 400, 50)]));
        let resolver = route(recovered.clone());
        let (_, got) =
            summarize_on_plan(&plan_context(&fresh, &resolver, &messages), &plan(SummaryMode::Session, false)).await.expect("the shorter answer is kept");
        let prompts = recovered.prompts();
        assert_eq!(prompts.len(), 2);
        assert_eq!(prompts[1], format!("{}{SHORTER_SUMMARY_REQUEST}", prompts[0]), "the retry keeps the first prompt as its prefix");
        assert!(SHORTER_SUMMARY_REQUEST.contains("2,000 words"));
        assert!(got.summary.contains("SHORTER") && !got.summary.contains("CUT_SHORT"));
        assert_eq!((got.calls, got.usage.as_ref().map(|u| u.output_tokens)), (2, Some(149)), "both requests are counted");

        let still_cut = Arc::new(QueueSender::new(vec![truncated_response("CUT_SHORT"), truncated_response("CUT_AGAIN")]));
        let resolver = route(still_cut.clone());
        let outcome = summarize_on_plan(&plan_context(&fresh, &resolver, &messages), &plan(SummaryMode::Session, false)).await;
        assert!(outcome.is_err(), "a second cut-off answer fails the route");
        assert_eq!(still_cut.prompts().len(), 2, "the shorter request is sent once");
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
                RouteEntry { step: RouteStep::Session, provider: "p-main", model: "main-m", context_window: 4_000, sender: session.clone() },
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
                RouteEntry { step: RouteStep::Maintainer, provider: "p-cheap", model: "cheap-m", context_window: 4_000, sender: maint.clone() },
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
                RouteEntry { step: RouteStep::Maintainer, provider: "p-cheap", model: "cheap-m", context_window: 4_000, sender: maint.clone() },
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

    struct HangingSender;

    #[async_trait]
    impl SummarySender for HangingSender {
        async fn send(&self, _: &str, _: &str, _: &SummaryCall) -> Result<SummaryResponse, SummaryFailure> {
            std::future::pending().await
        }
    }

    #[tokio::test]
    async fn a_maintainer_timeout_is_reported_over_a_later_route_overflow() {
        let owner = ProviderId::from("test");
        let meter = MessageMeter { media: &NoMedia, replay_owner: &owner };
        let fresh = FreshContext {
            tail: TailContext { meter: &meter, rows: &RawRows, archive: &NoArchive, redactor: &NoRedaction, preview: true },
            attachments: &NoAttachments,
        };
        let messages = six_records();
        let session = Arc::new(QueueSender::new(vec![StepReply::Err(SummaryFailure::Overflow("prompt is too long".into()))]));
        let resolver = StaticResolver {
            session: Some("sess-timeout-first"),
            routes: vec![
                RouteEntry { step: RouteStep::Maintainer, provider: "p-maint", model: "maint-m", context_window: 20_000, sender: Arc::new(HangingSender) },
                RouteEntry { step: RouteStep::Session, provider: "p-main", model: "main-m", context_window: 20_000, sender: session.clone() },
            ],
        };
        let cx = SummarizeContext { timeout_ms: Some(20), ..plan_context(&fresh, &resolver, &messages) };

        let err = summarize_on_plan(&cx, &plan(SummaryMode::Maintainer, false)).await.expect_err("both routes fail");

        assert_eq!(session.prompts().len(), 1);
        match err {
            CompactError::RouteFailed(message, route) => {
                assert!(message.starts_with(SUMMARY_TIMED_OUT), "unexpected message: {message}");
                assert!(message.contains("p-main/main-m: prompt is too long"), "later failure listed: {message}");
                assert_eq!(route.model, "maint-m");
            }
            other => panic!("expected maintainer timeout, got {other:?}"),
        }
    }

    const ANTIGRAVITY_TEST_PROMPT_TEXT_LIMIT: usize = mixdog_ai::providers::antigravity_cli::host::PROMPT_TEXT_LIMIT;

    struct AntigravityFoldSender {
        max_prompt_bytes: usize,
        fail_on_call: Option<(usize, fn() -> SummaryFailure)>,
        prompts: Mutex<Vec<String>>,
        accepted: Mutex<usize>,
    }

    impl AntigravityFoldSender {
        fn new(max_prompt_bytes: usize, fail_on_call: Option<(usize, fn() -> SummaryFailure)>) -> Self {
            Self { max_prompt_bytes, fail_on_call, prompts: Mutex::new(Vec::new()), accepted: Mutex::new(0) }
        }

        fn prompts(&self) -> Vec<String> {
            self.prompts.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl SummarySender for AntigravityFoldSender {
        async fn send(&self, _: &str, prompt: &str, _: &SummaryCall) -> Result<SummaryResponse, SummaryFailure> {
            let attempt = {
                let mut prompts = self.prompts.lock().unwrap();
                prompts.push(prompt.to_owned());
                prompts.len()
            };
            if prompt.len() + 2 > self.max_prompt_bytes {
                return Err(SummaryFailure::Overflow(format!(
                    "Antigravity CLI replay requires {} bytes (limit {}). Nothing was sent.",
                    prompt.len() + 2,
                    self.max_prompt_bytes
                )));
            }
            if let Some((target, make_err)) = self.fail_on_call
                && attempt == target
            {
                return Err(make_err());
            }
            let step = {
                let mut accepted = self.accepted.lock().unwrap();
                *accepted += 1;
                *accepted
            };
            Ok(SummaryResponse {
                text: valid_summary(&format!("FOLD_STEP_{step}")),
                tool_call: false,
                stop: Some(StopReason::EndTurn),
                usage: Some(Usage {
                    input_tokens: 1_000 * step as u64,
                    output_tokens: 100 * step as u64,
                    cache_read_tokens: 10 * step as u64,
                    ..Usage::default()
                }),
                input_excludes_cache: false,
                model: None,
            })
        }
    }

    fn antigravity_large_messages(count: usize, tag_prefix: &str) -> Vec<AgentMessage> {
        (0..count).map(|i| AgentMessage::user(format!("{tag_prefix}_{i:02} {}", "alpha beta gamma ".repeat(700)))).collect()
    }

    fn antigravity_context<'a>(
        fresh: &'a FreshContext<'a>,
        resolver: &'a StaticResolver,
        messages: &'a [AgentMessage],
        spent: Option<&'a SummarySpendLog>,
    ) -> SummarizeContext<'a> {
        SummarizeContext {
            fresh,
            fork: &ColdFork,
            resolver,
            reserve_tokens: 0,
            compact_budget_tokens: 100_000,
            hard_budget_tokens: 500_000,
            context_window: 500_000,
            summary_tokens: 6_000,
            conversation_input: messages,
            active_request: None,
            timeout_ms: None,
            spent,
        }
    }

    #[tokio::test]
    async fn standalone_antigravity_large_history_and_oversized_text_fold_preserving_prior_summary_tail_and_accounting() {
        let owner = ProviderId::from("acp-antigravity");
        let meter = MessageMeter { media: &NoMedia, replay_owner: &owner };
        let fresh = FreshContext {
            tail: TailContext { meter: &meter, rows: &RawRows, archive: &NoArchive, redactor: &NoRedaction, preview: true },
            attachments: &NoAttachments,
        };
        let mut messages = vec![crate::compact::fresh::make_summary_message(valid_summary("PRIOR_ANCHOR_FACT"))];
        messages.extend(antigravity_large_messages(6, "EARLY_MSG"));
        messages.push(AgentMessage::user(format!("OVERSIZED_HEAD {} OVERSIZED_MID {} OVERSIZED_TAIL", "기록".repeat(20_000), "데이터".repeat(16_000),)));
        for i in 0..6 {
            let suffix = if i == 5 { " FINAL_TAIL_MARKER" } else { "" };
            messages.push(AgentMessage::user(format!("TAIL_MSG_{i:02} {}{suffix}", "delta epsilon zeta ".repeat(620))));
        }

        let sender = Arc::new(AntigravityFoldSender::new(ANTIGRAVITY_TEST_PROMPT_TEXT_LIMIT, None));
        let resolver = StaticResolver {
            session: Some("sess-agy-fold"),
            routes: vec![RouteEntry {
                step: RouteStep::Session,
                provider: "acp-antigravity",
                model: "gemini-4-neon",
                context_window: 500_000,
                sender: sender.clone(),
            }],
        };
        let spent = SummarySpendLog::default();
        let cx = antigravity_context(&fresh, &resolver, &messages, Some(&spent));

        let (step, got) =
            summarize_on_plan(&cx, &plan(SummaryMode::Session, false)).await.expect("standalone antigravity folds large history and oversized single text");

        assert_eq!(step, RouteStep::Session);
        assert_eq!(got.mode, "isolated");
        let prompts = sender.prompts();
        assert!(prompts.len() >= 3, "expected multi-window folding, got {} calls", prompts.len());
        assert_eq!(got.calls as usize, prompts.len());
        for (idx, prompt) in prompts.iter().enumerate() {
            assert!(
                prompt.len() + 2 <= ANTIGRAVITY_TEST_PROMPT_TEXT_LIMIT,
                "fold window {idx} exceeded 150000-byte ACP text limit: {} bytes",
                prompt.len() + 2
            );
        }
        assert!(prompts[0].contains("<previous-summary>") && prompts[0].contains("PRIOR_ANCHOR_FACT"), "first fold window must carry the prior summary");
        for (idx, prompt) in prompts.iter().enumerate().skip(1) {
            let carried = format!("FOLD_STEP_{idx}");
            assert!(prompt.contains("<previous-summary>") && prompt.contains(&carried), "fold window {} must carry previous fold output {carried}", idx + 1);
        }

        let mut prev_pos = 0usize;
        for marker in ["EARLY_MSG_00", "EARLY_MSG_05", "OVERSIZED_HEAD", "OVERSIZED_MID", "OVERSIZED_TAIL", "TAIL_MSG_00", "FINAL_TAIL_MARKER"] {
            let pos =
                prompts.iter().position(|p| p.contains(marker)).unwrap_or_else(|| panic!("missing marker {marker} across {} fold prompts", prompts.len()));
            assert!(pos >= prev_pos, "marker {marker} appeared out of order (window {pos} < {prev_pos})");
            prev_pos = pos;
        }
        assert!(prompts.last().expect("final fold prompt").contains("FINAL_TAIL_MARKER"));
        assert_eq!(got.summary, valid_summary(&format!("FOLD_STEP_{}", prompts.len())));

        let n = prompts.len() as u64;
        let tri = n * (n + 1) / 2;
        let usage = got.usage.expect("accumulated fold usage");
        assert_eq!((usage.input_tokens, usage.output_tokens, usage.cache_read_tokens), (1_000 * tri, 100 * tri, 10 * tri));
        let spend_rows = spent.take();
        assert_eq!(spend_rows.len(), prompts.len());
        for (idx, row) in spend_rows.iter().enumerate() {
            let step_num = (idx + 1) as u64;
            let route = row.route.as_ref().expect("spend route");
            assert_eq!((route.step, route.provider.as_str(), route.model.as_str(), route.forked), ("session", "acp-antigravity", "gemini-4-neon", false));
            assert_eq!((row.usage.input_tokens, row.usage.output_tokens, row.usage.cache_read_tokens), (1_000 * step_num, 100 * step_num, 10 * step_num));
        }
    }

    #[tokio::test]
    async fn standalone_antigravity_fold_cancellation_stops_immediately_and_keeps_completed_spend() {
        let owner = ProviderId::from("acp-antigravity");
        let meter = MessageMeter { media: &NoMedia, replay_owner: &owner };
        let fresh = FreshContext {
            tail: TailContext { meter: &meter, rows: &RawRows, archive: &NoArchive, redactor: &NoRedaction, preview: true },
            attachments: &NoAttachments,
        };
        let messages = antigravity_large_messages(28, "CANCEL_MSG");
        let agy = Arc::new(AntigravityFoldSender::new(ANTIGRAVITY_TEST_PROMPT_TEXT_LIMIT, Some((2, || SummaryFailure::Aborted))));
        let fallback = Arc::new(QueueSender::new(vec![ok_response(valid_summary("MUST_NOT_RUN"), 1, 1)]));
        let resolver = StaticResolver {
            session: Some("sess-agy-cancel"),
            routes: vec![
                RouteEntry { step: RouteStep::Maintainer, provider: "acp-antigravity", model: "gemini-4-neon", context_window: 500_000, sender: agy.clone() },
                RouteEntry { step: RouteStep::Session, provider: "anthropic", model: "claude-opus-4-6", context_window: 1_000_000, sender: fallback.clone() },
            ],
        };
        let spent = SummarySpendLog::default();
        let cx = antigravity_context(&fresh, &resolver, &messages, Some(&spent));

        let err = summarize_on_plan(&cx, &plan(SummaryMode::Maintainer, false)).await.expect_err("mid-fold cancellation aborts");

        assert!(matches!(err, CompactError::Aborted), "expected CompactError::Aborted, got {err:?}");
        let prompts = agy.prompts();
        assert_eq!(prompts.len(), 2, "cancellation on window 2 must not start remaining fold windows");
        assert!(prompts.iter().all(|p| p.len() + 2 <= ANTIGRAVITY_TEST_PROMPT_TEXT_LIMIT));
        assert!(fallback.prompts().is_empty(), "aborted fold must not fall back to another route");
        let spend_rows = spent.take();
        assert_eq!(spend_rows.len(), 1, "completed fold window before cancellation must remain billed");
        assert_eq!((spend_rows[0].usage.input_tokens, spend_rows[0].usage.output_tokens), (1_000, 100));
    }

    #[tokio::test]
    async fn standalone_antigravity_mid_fold_fallback_preserves_other_provider_single_call_and_spend() {
        let owner = ProviderId::from("acp-antigravity");
        let meter = MessageMeter { media: &NoMedia, replay_owner: &owner };
        let fresh = FreshContext {
            tail: TailContext { meter: &meter, rows: &RawRows, archive: &NoArchive, redactor: &NoRedaction, preview: true },
            attachments: &NoAttachments,
        };
        let messages = antigravity_large_messages(22, "FALLBACK_MSG");
        let agy = Arc::new(AntigravityFoldSender::new(ANTIGRAVITY_TEST_PROMPT_TEXT_LIMIT, Some((2, || SummaryFailure::NextRoute("quota exhausted".into())))));
        let fallback = Arc::new(QueueSender::new(vec![ok_response(valid_summary("ANTHROPIC_SINGLE_CALL"), 5_000, 300)]));
        let resolver = StaticResolver {
            session: Some("sess-agy-fallback"),
            routes: vec![
                RouteEntry { step: RouteStep::Maintainer, provider: "acp-antigravity", model: "gemini-4-neon", context_window: 500_000, sender: agy.clone() },
                RouteEntry { step: RouteStep::Session, provider: "anthropic", model: "claude-opus-4-6", context_window: 1_000_000, sender: fallback.clone() },
            ],
        };
        let spent = SummarySpendLog::default();
        let cx = antigravity_context(&fresh, &resolver, &messages, Some(&spent));

        let (step, got) = summarize_on_plan(&cx, &plan(SummaryMode::Maintainer, false)).await.expect("fallback route recovers");

        assert_eq!(step, RouteStep::Session);
        assert_eq!(got.summary, valid_summary("ANTHROPIC_SINGLE_CALL"));
        let agy_prompts = agy.prompts();
        assert_eq!(agy_prompts.len(), 2, "antigravity stops folding on NextRoute");
        assert!(agy_prompts.iter().all(|p| p.len() + 2 <= ANTIGRAVITY_TEST_PROMPT_TEXT_LIMIT));
        let fallback_prompts = fallback.prompts();
        assert_eq!(fallback_prompts.len(), 1, "non-antigravity route must keep single-call behavior");
        assert!(fallback_prompts[0].len() + 2 > ANTIGRAVITY_TEST_PROMPT_TEXT_LIMIT);
        assert!(fallback_prompts[0].contains("FALLBACK_MSG_00") && fallback_prompts[0].contains("FALLBACK_MSG_21"));
        let usage = got.usage.expect("merged usage across failed fold window and fallback");
        assert_eq!((usage.input_tokens, usage.output_tokens, usage.cache_read_tokens), (6_000, 400, 10));
        let spend_rows = spent.take();
        assert_eq!(spend_rows.len(), 2);
        assert_eq!(spend_rows[0].route.as_ref().expect("antigravity spend route").provider, "acp-antigravity");
        assert_eq!(spend_rows[1].route.as_ref().expect("anthropic spend route").provider, "anthropic");
    }

    #[tokio::test]
    async fn standalone_antigravity_preserves_prior_summary_over_48kb_when_smaller_windows_fit() {
        let owner = ProviderId::from("acp-antigravity");
        let meter = MessageMeter { media: &NoMedia, replay_owner: &owner };
        let fresh = FreshContext {
            tail: TailContext { meter: &meter, rows: &RawRows, archive: &NoArchive, redactor: &NoRedaction, preview: true },
            attachments: &NoAttachments,
        };
        let long_instruction = format!("PRIOR_BULLET_HEAD {} PRIOR_BULLET_TAIL", "keep this user instruction verbatim ".repeat(1_450));
        assert!(long_instruction.len() > 50_000);
        let prior = format!(
            "## Goal\n- keep prior\n\n## Constraints & Preferences\n- (none)\n\n## User Messages\n- {long_instruction}\n\n## Progress\n### Done\n- (none)\n\n### In Progress\n- (none)\n\n### Blocked\n- (none)\n\n## Key Decisions\n- (none)\n\n## Next Steps\n- (none)\n\n## Critical Context\n- (none)\n\n## Relevant Files\n- (none)"
        );
        let mut messages = vec![crate::compact::fresh::make_summary_message(prior)];
        messages.extend(antigravity_large_messages(15, "PRIOR_HIST"));

        let sender = Arc::new(AntigravityFoldSender::new(ANTIGRAVITY_TEST_PROMPT_TEXT_LIMIT, None));
        let resolver = StaticResolver {
            session: Some("sess-agy-large-prior"),
            routes: vec![RouteEntry {
                step: RouteStep::Session,
                provider: "acp-antigravity",
                model: "gemini-4-neon",
                context_window: 500_000,
                sender: sender.clone(),
            }],
        };
        let cx = antigravity_context(&fresh, &resolver, &messages, None);

        let (step, _) = summarize_on_plan(&cx, &plan(SummaryMode::Session, false)).await.expect("full >48KB prior summary fits across smaller history windows");

        assert_eq!(step, RouteStep::Session);
        let prompts = sender.prompts();
        assert!(prompts.len() >= 2, "expected multi-window fold, got {}", prompts.len());
        assert!(prompts.iter().all(|p| p.len() + 2 <= ANTIGRAVITY_TEST_PROMPT_TEXT_LIMIT));
        assert!(
            prompts[0].contains("PRIOR_BULLET_HEAD") && prompts[0].contains("PRIOR_BULLET_TAIL"),
            "full >48KB prior user-message bullet must be preserved verbatim"
        );
        assert!(!prompts[0].contains("earlier user message condensed]"), "prior user instruction must not be condensed when smaller history windows fit");
        assert!(prompts[0].contains("PRIOR_HIST_00") && prompts.last().expect("final prompt").contains("PRIOR_HIST_14"));
    }

    struct TokenCapFoldSender {
        max_tokens: u64,
        first_reply: Option<String>,
        accepted_prompts: Mutex<Vec<String>>,
    }

    impl TokenCapFoldSender {
        fn new(max_tokens: u64) -> Self {
            Self { max_tokens, first_reply: None, accepted_prompts: Mutex::new(Vec::new()) }
        }

        fn with_first_reply(max_tokens: u64, first_reply: String) -> Self {
            Self { max_tokens, first_reply: Some(first_reply), accepted_prompts: Mutex::new(Vec::new()) }
        }

        fn accepted_prompts(&self) -> Vec<String> {
            self.accepted_prompts.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl SummarySender for TokenCapFoldSender {
        async fn send(&self, _: &str, prompt: &str, _: &SummaryCall) -> Result<SummaryResponse, SummaryFailure> {
            let owner = ProviderId::from("acp-antigravity");
            let meter = MessageMeter { media: &NoMedia, replay_owner: &owner };
            let tokens = compaction_prompt_tokens(&meter, prompt);
            if prompt.len() + 2 > ANTIGRAVITY_TEST_PROMPT_TEXT_LIMIT || tokens > self.max_tokens {
                return Err(SummaryFailure::Overflow(format!("prompt tokens {tokens} exceed runtime cap {}", self.max_tokens)));
            }
            let step = {
                let mut accepted = self.accepted_prompts.lock().unwrap();
                accepted.push(prompt.to_owned());
                accepted.len()
            };
            let text = if step == 1 {
                self.first_reply.clone().unwrap_or_else(|| valid_summary(&format!("KR_FOLD_{step}")))
            } else {
                valid_summary(&format!("KR_FOLD_{step}"))
            };
            Ok(SummaryResponse {
                text,
                tool_call: false,
                stop: Some(StopReason::EndTurn),
                usage: Some(Usage { input_tokens: tokens, output_tokens: 100, ..Usage::default() }),
                input_excludes_cache: false,
                model: None,
            })
        }
    }

    #[tokio::test]
    async fn standalone_antigravity_overflow_halving_budgets_actual_korean_carry_and_orientation_without_stranding() {
        let owner = ProviderId::from("acp-antigravity");
        let meter = MessageMeter { media: &NoMedia, replay_owner: &owner };
        let fresh = FreshContext {
            tail: TailContext { meter: &meter, rows: &RawRows, archive: &NoArchive, redactor: &NoRedaction, preview: true },
            attachments: &NoAttachments,
        };
        let korean_carry = format!("KOREAN_CARRY_START {} KOREAN_CARRY_END", "한글지시사항".repeat(280));
        let prior = format!(
            "## Goal\n- korean carry\n\n## Constraints & Preferences\n- (none)\n\n## User Messages\n- {korean_carry}\n\n## Progress\n### Done\n- (none)\n\n### In Progress\n- (none)\n\n### Blocked\n- (none)\n\n## Key Decisions\n- (none)\n\n## Next Steps\n- (none)\n\n## Critical Context\n- (none)\n\n## Relevant Files\n- (none)"
        );
        let active_request = format!("KOREAN_ACTIVE_START {} KOREAN_ACTIVE_END", "현재요청맥락".repeat(200));
        let (_, scaffold_tokens) = scaffold_metrics(&meter, Some(prior.as_str()), Some(active_request.as_str()), 16_384);
        assert!(scaffold_tokens > 4_096 && scaffold_tokens < 6_500, "unexpected Korean scaffold tokens: {scaffold_tokens}");
        let mut messages = vec![crate::compact::fresh::make_summary_message(prior)];
        for i in 0..10 {
            messages.push(AgentMessage::user(format!("KR_CONV_{i:02} {}", "대화내용기록".repeat(60))));
        }

        let sender = Arc::new(TokenCapFoldSender::new(7_500));
        let resolver = StaticResolver {
            session: Some("sess-agy-kr-overflow"),
            routes: vec![RouteEntry {
                step: RouteStep::Session,
                provider: "acp-antigravity",
                model: "gemini-4-neon",
                context_window: 500_000,
                sender: sender.clone(),
            }],
        };
        let mut cx = antigravity_context(&fresh, &resolver, &messages, None);
        cx.active_request = Some(active_request.as_str());

        let (step, _) =
            summarize_on_plan(&cx, &plan(SummaryMode::Session, false)).await.expect("overflow halving budgets actual Korean scaffold without stranding");

        assert_eq!(step, RouteStep::Session);
        let accepted = sender.accepted_prompts();
        assert!(accepted.len() >= 2, "expected halved multi-window fold, got {}", accepted.len());
        for prompt in &accepted {
            assert!(prompt.len() + 2 <= ANTIGRAVITY_TEST_PROMPT_TEXT_LIMIT);
            assert!(compaction_prompt_tokens(&meter, prompt) <= 7_500);
        }
        assert!(
            accepted[0].contains("KOREAN_CARRY_START") && accepted[0].contains("KOREAN_CARRY_END"),
            "first accepted window must keep full Korean carried summary"
        );
        assert!(
            accepted[0].contains("KOREAN_ACTIVE_START") && accepted[0].contains("KOREAN_ACTIVE_END"),
            "first accepted window must keep full Korean orientation when it fits"
        );
        assert!(accepted[0].contains("KR_CONV_00") && accepted.last().expect("final window").contains("KR_CONV_09"));
    }

    #[test]
    fn standalone_antigravity_fold_planner_bounds_work_linearly_for_large_tail_and_oversized_text() {
        let owner = ProviderId::from("acp-antigravity");
        let meter = MessageMeter { media: &NoMedia, replay_owner: &owner };
        let limits = FoldLimits { token_limit: 400_000, output_budget: 16_384, byte_limit: ANTIGRAVITY_SUMMARY_PROMPT_MAX_BYTES };
        let scaffold = scaffold_metrics(&meter, None, None, limits.output_budget);

        let messages = antigravity_large_messages(60, "LINEAR_MSG");
        let mut planner = FoldPlanner::new(&meter, &messages);
        let first = planner.next_window(FoldCursor { msg_idx: 0, byte_offset: 0 }, None, None, scaffold, limits).expect("window 1");
        assert!(first.prompt.len() <= limits.byte_limit);
        assert!(first.next_msg_idx < 20, "window 1 should pack only its byte budget, got {}", first.next_msg_idx);
        assert!(
            planner.msg_min_bytes[first.next_msg_idx + 1..].iter().all(Option::is_none),
            "planner must not scan or render messages beyond the byte-bounded window"
        );
        let mut cursor = FoldCursor { msg_idx: first.next_msg_idx, byte_offset: first.next_byte_offset };
        let mut windows = vec![first.prompt];
        while cursor.msg_idx < messages.len() {
            let next = planner.next_window(cursor, None, None, scaffold, limits).expect("next window");
            assert!(next.prompt.len() <= limits.byte_limit);
            assert!(next.next_msg_idx > cursor.msg_idx);
            windows.push(next.prompt);
            cursor = FoldCursor { msg_idx: next.next_msg_idx, byte_offset: next.next_byte_offset };
        }
        assert!(windows[0].contains("LINEAR_MSG_00") && windows.last().expect("final window").contains("LINEAR_MSG_59"));

        let big_body = format!("BIG_START\n{}\nBIG_END", "라인데이터payload0123456789\n".repeat(18_000));
        let single = vec![AgentMessage::user(big_body.clone())];
        let mut single_planner = FoldPlanner::new(&meter, &single);
        let mut s_cursor = FoldCursor { msg_idx: 0, byte_offset: 0 };
        let mut slices = Vec::new();
        let mut cached_ptr: Option<*const u8> = None;
        while s_cursor.msg_idx < single.len() {
            let next = single_planner.next_window(s_cursor, None, None, scaffold, limits).expect("oversized slice");
            assert!(next.prompt.len() <= limits.byte_limit);
            let ptr = single_planner.oversized.as_ref().expect("oversized cached").text.as_ptr();
            match cached_ptr {
                None => cached_ptr = Some(ptr),
                Some(prev) => assert_eq!(ptr, prev, "oversized text must be extracted and normalized only once"),
            }
            slices.push(next.messages[0].text());
            s_cursor = FoldCursor { msg_idx: next.next_msg_idx, byte_offset: next.next_byte_offset };
        }
        single_planner.release_oversized_before(s_cursor.msg_idx);
        assert!(single_planner.oversized.is_none());
        assert!(slices.len() >= 4, "expected multiple slices for ~594KB text, got {}", slices.len());
        assert_eq!(slices.concat(), big_body);
    }

    #[tokio::test]
    async fn standalone_antigravity_growing_carry_after_overflow_retry_uses_remaining_provider_budget() {
        let owner = ProviderId::from("acp-antigravity");
        let meter = MessageMeter { media: &NoMedia, replay_owner: &owner };
        let fresh = FreshContext {
            tail: TailContext { meter: &meter, rows: &RawRows, archive: &NoArchive, redactor: &NoRedaction, preview: true },
            attachments: &NoAttachments,
        };
        let messages: Vec<AgentMessage> = (0..16).map(|i| AgentMessage::user(format!("GROW_MSG_{i:02} {}", "alpha beta gamma ".repeat(280)))).collect();
        let grown_summary = format!(
            "## Goal\n- grown carry\n\n## Constraints & Preferences\n- (none)\n\n## User Messages\n- GROWN_CARRY_START {} GROWN_CARRY_END\n\n## Progress\n### Done\n- (none)\n\n### In Progress\n- (none)\n\n### Blocked\n- (none)\n\n## Key Decisions\n- (none)\n\n## Next Steps\n- (none)\n\n## Critical Context\n- (none)\n\n## Relevant Files\n- (none)",
            "성장요약".repeat(1_300)
        );
        let (_, grown_scaffold_tokens) = scaffold_metrics(&meter, Some(grown_summary.as_str()), None, 16_384);
        assert!(grown_scaffold_tokens > 8_500 && grown_scaffold_tokens < 10_000, "unexpected grown scaffold tokens: {grown_scaffold_tokens}");

        let sender = Arc::new(TokenCapFoldSender::with_first_reply(12_000, grown_summary));
        let resolver = StaticResolver {
            session: Some("sess-agy-grow-carry"),
            routes: vec![RouteEntry {
                step: RouteStep::Session,
                provider: "acp-antigravity",
                model: "gemini-4-neon",
                context_window: 500_000,
                sender: sender.clone(),
            }],
        };
        let cx = antigravity_context(&fresh, &resolver, &messages, None);

        let (step, _) =
            summarize_on_plan(&cx, &plan(SummaryMode::Session, false)).await.expect("growing carry after overflow retry uses remaining provider budget");

        assert_eq!(step, RouteStep::Session);
        let accepted = sender.accepted_prompts();
        assert!(accepted.len() >= 3, "expected multi-window fold with grown carry, got {}", accepted.len());
        for prompt in &accepted {
            assert!(prompt.len() + 2 <= ANTIGRAVITY_TEST_PROMPT_TEXT_LIMIT);
            assert!(compaction_prompt_tokens(&meter, prompt) <= 12_000);
        }
        assert!(
            accepted[1].contains("GROWN_CARRY_START") && accepted[1].contains("GROWN_CARRY_END"),
            "window 2 must preserve the grown summary from window 1 verbatim"
        );
        assert!(
            compaction_prompt_tokens(&meter, &accepted[1]) > compaction_prompt_tokens(&meter, &accepted[0]),
            "window 2 must be able to exceed window 1's halved retry ceiling when provider budget permits"
        );
        assert!(accepted[0].contains("GROW_MSG_00") && accepted.last().expect("final window").contains("GROW_MSG_15"));
    }

    /// A warm fork of the session's `p-main`/`main-m` request whose send fails with `failure`; counts its sends.
    struct FailingFork {
        failure: fn() -> SummaryFailure,
        sends: std::sync::atomic::AtomicUsize,
    }

    impl FailingFork {
        fn new(failure: fn() -> SummaryFailure) -> Self {
            Self { failure, sends: Default::default() }
        }

        fn sends(&self) -> usize {
            self.sends.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl ForkSource for FailingFork {
        fn warm(&self) -> bool {
            true
        }
        fn request(&self) -> Option<ForkRequest> {
            Some(ForkRequest { provider_name: "p-main".into(), model: "main-m".into(), prompt_tokens: 1_000, shared_prefix_messages: 1, cache_strategy: None })
        }
        async fn send(&self, _: &SummaryRoute) -> Result<SummaryResponse, SummaryFailure> {
            self.sends.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err((self.failure)())
        }
    }

    /// A warm fork whose answers the output limit cuts off (`true`) or lets end; counts the requests for a shorter one.
    struct CutFork {
        answers: Mutex<VecDeque<(String, bool)>>,
        shorter: std::sync::atomic::AtomicUsize,
    }

    impl CutFork {
        fn new(answers: Vec<(String, bool)>) -> Self {
            Self { answers: Mutex::new(answers.into()), shorter: Default::default() }
        }

        fn answer(&self) -> SummaryResponse {
            let (text, cut) = self.answers.lock().unwrap().pop_front().expect("an answer");
            let StepReply::Ok(response) = ok_response(text, 1_000, 500) else { unreachable!() };
            SummaryResponse { stop: Some(if cut { StopReason::MaxTokens } else { StopReason::EndTurn }), ..response }
        }
    }

    #[async_trait]
    impl ForkSource for CutFork {
        fn warm(&self) -> bool {
            true
        }
        fn request(&self) -> Option<ForkRequest> {
            Some(ForkRequest { provider_name: "p-main".into(), model: "main-m".into(), prompt_tokens: 1_000, shared_prefix_messages: 1, cache_strategy: None })
        }
        async fn send(&self, _: &SummaryRoute) -> Result<SummaryResponse, SummaryFailure> {
            Ok(self.answer())
        }
        async fn send_shorter(&self, _: &SummaryRoute) -> Result<SummaryResponse, SummaryFailure> {
            self.shorter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(self.answer())
        }
    }

    /// The end of a summary is its open work and next steps: an answer cut before them is asked for once more, shorter, and
    /// never accepted with a section missing.
    #[tokio::test]
    async fn a_fork_answer_cut_by_the_output_limit_is_kept_only_when_every_section_is_there() {
        let input = [AgentMessage::user("go")];
        let route = main_route(Arc::new(QueueSender::new(vec![]))).route();
        let whole = valid_summary("ALL");
        let missing = whole.split("## Next Steps").next().expect("a head").to_owned();
        let in_last_line = format!("{whole}\n- src/half");
        let short = || (valid_summary("SHORT"), false);
        let files_first = |end: &str| {
            let (before, rest) = whole.split_once("## Next Steps").expect("next steps");
            format!("{before}## Relevant Files\n- src/a.rs\n\n## Next Steps{}{end}", rest.split("## Relevant Files").next().expect("the rest"))
        };
        let swapped =
            files_first("").replace("## Next Steps\n- (none)\n\n## Critical Context\n- (none)", "## Critical Context\n- (none)\n\n## Next Steps\n- (none)");

        for (answers, shorter, summary) in [
            (vec![(in_last_line, true)], 0, Some(whole.clone())),
            (vec![(missing.clone(), true), short()], 1, Some(valid_summary("SHORT"))),
            (vec![(missing.clone(), true), (missing, true)], 1, None),
            (vec![(files_first("- the core ru"), true), short()], 1, Some(valid_summary("SHORT"))),
            (vec![(format!("{swapped}\n- then push the br"), true), short()], 1, Some(valid_summary("SHORT"))),
            (vec![(format!("{whole}\n```\nsrc/a.rs\nsrc/half"), true), short()], 1, Some(valid_summary("SHORT"))),
            (vec![(format!("{whole}\n\n## Permissions\n- user: never pu"), true), short()], 1, Some(valid_summary("SHORT"))),
        ] {
            let fork = CutFork::new(answers);
            match summarize_on_shared_prefix(&fork, &route, &input).await.expect("no abort") {
                Forked::Generated(got) => {
                    assert_eq!(Some(got.summary), summary);
                    assert_eq!(got.calls as usize, 1 + shorter);
                    assert_eq!(got.usage.expect("usage").output_tokens as usize, 500 * (1 + shorter), "both answers are paid for");
                }
                Forked::Fallback { reason, sent, .. } => assert_eq!((reason, sent, summary), ("output_limit", true, None)),
            }
            assert_eq!(fork.shorter.load(std::sync::atomic::Ordering::SeqCst), shorter);
        }
    }

    const PROVIDER_DENIED: &str = "Access denied by the provider.";

    fn provider_denied() -> SummaryFailure {
        SummaryFailure::Failed(PROVIDER_DENIED.into())
    }

    fn main_route(sender: Arc<dyn SummarySender>) -> RouteEntry {
        RouteEntry { step: RouteStep::Session, provider: "p-main", model: "main-m", context_window: 20_000, sender }
    }

    async fn session_plan_with(fork: &FailingFork, session: Arc<QueueSender>) -> Result<(RouteStep, Generated), CompactError> {
        let owner = ProviderId::from("test");
        let meter = MessageMeter { media: &NoMedia, replay_owner: &owner };
        let fresh = FreshContext {
            tail: TailContext { meter: &meter, rows: &RawRows, archive: &NoArchive, redactor: &NoRedaction, preview: true },
            attachments: &NoAttachments,
        };
        let messages = six_records();
        let resolver = StaticResolver { session: Some("sess-fork"), routes: vec![main_route(session)] };
        let cx = SummarizeContext { fork, ..plan_context(&fresh, &resolver, &messages) };
        summarize_on_plan(&cx, &plan(SummaryMode::Session, true)).await
    }

    #[tokio::test]
    async fn a_session_fork_refused_before_it_was_sent_is_followed_by_the_isolated_request_on_that_route() {
        let session = Arc::new(QueueSender::new(vec![ok_response(valid_summary("ISOLATED_AFTER_UNSENT_FORK"), 400, 50)]));
        let fork = FailingFork::new(|| SummaryFailure::NotSent);

        let (step, got) = session_plan_with(&fork, session.clone()).await.expect("the isolated request summarizes");

        assert_eq!(step, RouteStep::Session);
        assert_eq!(got.summary, valid_summary("ISOLATED_AFTER_UNSENT_FORK"));
        assert_eq!((got.mode, got.shared_prefix_fallback), ("isolated", Some("error")));
        assert_eq!((fork.sends(), session.prompts().len()), (1, 1));
    }

    #[tokio::test]
    async fn a_session_fork_the_provider_failed_was_that_routes_request_and_no_isolated_one_follows_on_it() {
        let session = Arc::new(QueueSender::new(vec![]));
        let fork = FailingFork::new(provider_denied);

        let err = session_plan_with(&fork, session.clone()).await.expect_err("the route had its request");

        assert_eq!((fork.sends(), session.prompts().len()), (1, 0));
        match err {
            CompactError::RouteFailed(message, route) => assert_eq!((message.as_str(), route.model.as_str()), (PROVIDER_DENIED, "main-m")),
            other => panic!("expected the fork's route failure, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_cancelled_session_fork_aborts_without_an_isolated_request() {
        let session = Arc::new(QueueSender::new(vec![]));
        let fork = FailingFork::new(|| SummaryFailure::Aborted);

        let err = session_plan_with(&fork, session.clone()).await.expect_err("the cancellation propagates");

        assert!(matches!(err, CompactError::Aborted), "expected CompactError::Aborted, got {err:?}");
        assert_eq!((fork.sends(), session.prompts().len()), (1, 0));
    }

    #[tokio::test]
    async fn a_smart_fork_first_refused_before_it_was_sent_leaves_the_session_route_to_the_isolated_fallback() {
        let owner = ProviderId::from("test");
        let meter = MessageMeter { media: &NoMedia, replay_owner: &owner };
        let fresh = FreshContext {
            tail: TailContext { meter: &meter, rows: &RawRows, archive: &NoArchive, redactor: &NoRedaction, preview: true },
            attachments: &NoAttachments,
        };
        let messages = six_records();
        let maint = Arc::new(QueueSender::new(vec![StepReply::Err(SummaryFailure::NextRoute("quota exhausted".into()))]));
        let session = Arc::new(QueueSender::new(vec![ok_response(valid_summary("SESSION_AFTER_UNSENT_FORK"), 400, 50)]));
        let resolver = StaticResolver {
            session: Some("sess-smart-unsent-fork"),
            routes: vec![
                RouteEntry { step: RouteStep::Maintainer, provider: "p-cheap", model: "cheap-m", context_window: 20_000, sender: maint.clone() },
                main_route(session.clone()),
            ],
        };
        let fork = FailingFork::new(|| SummaryFailure::NotSent);
        let cx = SummarizeContext { fork: &fork, ..plan_context(&fresh, &resolver, &messages) };
        let smart = plan(SummaryMode::Smart, true);
        assert!(smart.fork_first);

        let (step, got) = summarize_on_plan(&cx, &smart).await.expect("the session route summarizes");

        assert_eq!(step, RouteStep::Session);
        assert_eq!(got.summary, valid_summary("SESSION_AFTER_UNSENT_FORK"));
        assert_eq!((got.mode, got.shared_prefix_fallback), ("isolated", Some("error")));
        assert_eq!((fork.sends(), maint.prompts().len(), session.prompts().len()), (1, 1, 1));
    }
}
