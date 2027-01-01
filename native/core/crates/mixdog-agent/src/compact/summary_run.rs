//! The requests a compaction has text written with: the one an isolated route is sent, the route ladder every such request
//! goes down, and the fork of the session's cached request that writes the work note.
//!
//! The model call itself, the route lookups and the saved request to fork are the host's: [`SummarySender`],
//! [`RouteResolver`] and [`ForkSource`].

use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;

use async_trait::async_trait;
use mixdog_ai::registry::accounting::Errand;
use mixdog_ai::registry::accounting::wall_ms;
use mixdog_core_api::domain::provider::ModelRequest;
use mixdog_core_api::domain::provider::StopReason;
use mixdog_core_api::domain::provider::Usage;
use mixdog_js::token_estimate::estimate_tokens;

use super::combined::Addition;
use super::combined::Combined;
use super::combined::Departing;
use super::combined::Visible;
use super::fresh::antigravity_fresh_replay_limit;
use super::summary::NOTE_REQUEST;
use crate::env::CompactError;
use crate::env::CompactRoute;
use crate::env::SummaryRouteUsed;
use crate::env::SummarySpend;
use crate::env::SummarySpendLog;
use crate::one_shot::CallShape;
use crate::response::is_output_limit;
use crate::response::stop_text;

/// The output room a request leaves free in its route's window: 15% of it, at most this.
const MAX_OUTPUT_TOKENS: u64 = 16_384;
/// The room a fork of the session's request needs for the work note.
const NOTE_OUTPUT_TOKENS: u64 = 4_096;
/// The share of its input budget a prompt is sized to: its tokens are estimated.
const PROMPT_HEADROOM: f64 = 0.85;
/// Appended to a request whose answer was cut off.
pub const SHORTER_REQUEST: &str = "\n\nThe answer was cut off. Start again, shorter. Keep every rule in force and every unfinished item.";
/// The limit on one call when the session states none (`compaction.timeoutMs`): 10 minutes, as a note of a long conversation at
/// a high effort takes more than 5.
pub const HANDOFF_TIMEOUT_MAX_MS: u64 = 600_000;
/// The reason `AbortSignal.timeout` aborts with: the failure of a call past its deadline.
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

/// Whole milliseconds since `started` (a `Date.now()` difference).
pub(crate) fn elapsed_ms(started: tokio::time::Instant) -> f64 {
    started.elapsed().as_millis() as f64
}

/// The saved request of the session that a note can fork: the same provider, model, system prompt, tools and message
/// prefix, with the note's instruction appended as the final user turn.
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
    /// The same fork with [`SHORTER_REQUEST`], after an answer the output limit cut off.
    async fn send_shorter(&self, _route: &SummaryRoute) -> Result<SummaryResponse, SummaryFailure> {
        Err(SummaryFailure::NotSent)
    }
    /// The saved request itself, for what it shows of the conversation; `None` where it cannot be read.
    async fn saved(&self) -> Option<Arc<ModelRequest>> {
        None
    }
    /// The same fork with `prompt` in place of the note's instruction. Cancel-safe.
    async fn send_prompt(&self, _route: &SummaryRoute, _prompt: &str) -> Result<SummaryResponse, SummaryFailure> {
        Err(SummaryFailure::NotSent)
    }
}

/// What `spends` come to, in the convention of the first, and that convention.
pub fn spent_together(spends: &[SummarySpend]) -> (Option<Usage>, bool) {
    let excludes_cache = spends.first().is_some_and(|spend| spend.input_excludes_cache);
    let total = spends
        .iter()
        .fold(None, |total, spend| Some(crate::run::add_usage(total, &restated_usage(spend.usage.clone(), spend.input_excludes_cache, excludes_cache))));
    (total, excludes_cache)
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

/// What a prompt may take on a route.
#[derive(Clone, Copy, Debug)]
pub struct Room {
    pub tokens: u64,
    pub bytes: usize,
}

impl Room {
    pub fn holds(&self, system: &str, prompt: &str) -> bool {
        prompt.len() <= self.bytes && estimate_tokens(system) + estimate_tokens(prompt) <= self.tokens
    }
}

/// Why an answer is not taken.
#[derive(Debug)]
pub enum Unread {
    /// It stops before its end: it is asked for once more, shorter.
    Cut,
    Bad(String),
}

/// One text to have written.
pub struct Ask<'a, T> {
    /// What it is, for the log.
    pub what: &'static str,
    pub system: &'a str,
    /// The prompt in a route's room; `None` where it does not fit.
    pub prompt: &'a (dyn Fn(&Room) -> Option<String> + Sync),
    pub read: &'a (dyn Fn(&str) -> Result<T, Unread> + Sync),
}

/// Natural end stops; the chat-shaped wires (openai-chat, cursor, devin) carry their natural end verbatim as `stop`.
fn natural_stop(stop: Option<&StopReason>) -> bool {
    matches!(stop, None | Some(StopReason::EndTurn | StopReason::StopSequence)) || matches!(stop, Some(StopReason::Other(value)) if value == "stop")
}

const REJECTED: &str = "compact summary rejected";
/// Of an answer that was cut off twice.
const TRUNCATED: &str = "the answer was truncated by the output limit";

fn rejected(response: &SummaryResponse, why: &str) -> String {
    let stop = response.stop.as_ref().map_or_else(|| "unreported".to_owned(), stop_text);
    let output_tokens = response.usage.as_ref().map_or(0, |u| u.output_tokens);
    format!("{REJECTED}: {why} (stop={stop}, output_tokens={output_tokens}); the conversation and the previous summary are kept")
}

/// Whether a failure tells of an answer that came and was not taken.
fn is_rejected(failure: &str) -> bool {
    failure.starts_with(REJECTED)
}

/// Whether what failed was asked for and not taken, or is too long for every route: not a route that could not be reached.
pub(super) fn answered(error: &CompactError) -> bool {
    match error {
        CompactError::Overflow(_) => true,
        CompactError::RouteFailed(text, _) | CompactError::Failed(text) => text.contains(REJECTED),
        CompactError::Aborted => false,
    }
}

/// Whether it is too long for the routes, and none of them answered with what is not taken.
pub(super) fn too_long(error: &CompactError) -> bool {
    matches!(error, CompactError::Overflow(text) if !text.contains(REJECTED))
}

/// The text of an answer that is one, read.
fn accepted<T>(response: &SummaryResponse, read: &(dyn Fn(&str) -> Result<T, Unread> + Sync)) -> Result<T, Unread> {
    if response.tool_call {
        return Err(Unread::Bad(rejected(response, "the model answered with a tool call")));
    }
    if is_output_limit(response.stop.as_ref()) {
        return Err(Unread::Cut);
    }
    if !natural_stop(response.stop.as_ref()) {
        return Err(Unread::Bad(rejected(response, "the answer did not end naturally")));
    }
    let text = mixdog_js::js_trim(&response.text);
    if text.is_empty() {
        return Err(Unread::Bad(rejected(response, "the answer is empty")));
    }
    read(text).map_err(|unread| match unread {
        Unread::Bad(why) => Unread::Bad(rejected(response, &why)),
        cut => cut,
    })
}

/// The window, its calibration and the output it keeps free; `None` where the route states none, which then answers for
/// itself.
fn window_of(route: &SummaryRoute, session_window: u64) -> Option<(u64, f64, u64)> {
    let window = match route.context_window {
        0 if route.step == RouteStep::Session => session_window,
        window => window,
    };
    let calibration = if route.calibration > 0.0 && route.calibration.is_finite() { route.calibration } else { 1.0 };
    (window > 0).then(|| (window, calibration, MAX_OUTPUT_TOKENS.min(256.max((window as f64 * 0.15) as u64))))
}

/// What a fork on `route` may fill, in estimated tokens.
fn fork_window(route: &SummaryRoute) -> u64 {
    (route.model_window as f64 / route.calibration).floor() as u64
}

fn room_on(route: &SummaryRoute, session_window: u64) -> Room {
    let tokens = window_of(route, session_window)
        .map_or(u64::MAX, |(window, calibration, output)| (window.saturating_sub(output) as f64 / calibration * PROMPT_HEADROOM) as u64);
    // One text block of the Antigravity CLI, less its separator.
    let bytes = antigravity_fresh_replay_limit(&route.provider_name).map_or(usize::MAX, |limit| limit - 2);
    Room { tokens, bytes }
}

type Named = (String, String);

fn named(route: &SummaryRoute) -> Named {
    (route.provider_name.clone(), route.model.clone())
}

#[derive(Default)]
struct Books {
    /// Routes that cannot take another request now, and why: out of quota, unavailable, timed out.
    refused: HashMap<Named, String>,
    spends: Vec<SummarySpend>,
    /// The compaction as a task of the shared statistics, which the first request to the Maintainer begins.
    errand: Option<Errand>,
    /// A text one of the Maintainer's models wrote was taken.
    helped: bool,
}

/// One compaction's requests: the routes, the time each may take, and what they spent.
pub struct Writer<'a> {
    pub fork: &'a dyn ForkSource,
    pub resolver: &'a dyn RouteResolver,
    /// The session's window, for its own route where that states none.
    pub context_window: u64,
    /// `handoffTimeoutMs`: the deadline of each request; `None` is [`HANDOFF_TIMEOUT_MAX_MS`].
    pub timeout_ms: Option<u64>,
    /// Where each billed request is entered as it is answered.
    pub spent: Option<&'a SummarySpendLog>,
    books: Mutex<Books>,
}

impl<'a> Writer<'a> {
    pub fn new(
        fork: &'a dyn ForkSource,
        resolver: &'a dyn RouteResolver,
        context_window: u64,
        timeout_ms: Option<u64>,
        spent: Option<&'a SummarySpendLog>,
    ) -> Self {
        Self { fork, resolver, context_window, timeout_ms, spent, books: Mutex::default() }
    }

    fn books(&self) -> std::sync::MutexGuard<'_, Books> {
        self.books.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What all requests spent together, in the convention of the first, and that convention.
    pub fn usage(&self) -> (Option<Usage>, bool) {
        spent_together(&self.books().spends)
    }

    /// The compaction has what it asked for: its task is over, where a model of the Maintainer's wrote some of it.
    pub fn finished(&self) {
        let mut books = self.books();
        if books.helped
            && let Some(errand) = &mut books.errand
        {
            errand.finished = Some(wall_ms());
        }
    }

    fn trace(&self, what: &str, route: &SummaryRoute, event: &str) {
        let session = self.resolver.session_id().filter(|s| !s.is_empty()).unwrap_or("unknown");
        mixdog_rt::turn_trace!("[compact] {what} session={session} route={}/{}/{} {event}", route.step.name(), route.provider_name, route.model);
    }

    async fn timely(&self, send: impl Future<Output = Result<SummaryResponse, SummaryFailure>>) -> Result<SummaryResponse, SummaryFailure> {
        let limit = std::time::Duration::from_millis(self.timeout_ms.filter(|ms| *ms > 0).unwrap_or(HANDOFF_TIMEOUT_MAX_MS));
        mixdog_rt::time::timeout(limit, send).await.unwrap_or_else(|_| Err(SummaryFailure::NextRoute(SUMMARY_TIMED_OUT.to_owned())))
    }

    fn book(&self, route: &SummaryRoute, response: &SummaryResponse, forked: bool, effort: Option<String>, cache_strategy: Option<serde_json::Value>, ms: f64) {
        let Some(usage) = response.usage.clone() else { return };
        let spend = SummarySpend {
            usage,
            input_excludes_cache: response.input_excludes_cache,
            route: Some(used(route, response, forked)),
            fast: route.fast,
            effort,
            response_model: response.model.clone(),
            cache_strategy,
            duration_ms: Some(ms),
        };
        if let Some(log) = self.spent {
            log.push(spend.clone());
        }
        self.books().spends.push(spend);
    }

    async fn send(&self, what: &'static str, route: &SummaryRoute, system: &str, prompt: &str) -> Result<SummaryResponse, SummaryFailure> {
        let prompt_tokens = estimate_tokens(system) + estimate_tokens(prompt);
        let at_most = window_of(route, self.context_window)
            .map(|(window, calibration, _)| window.saturating_sub((prompt_tokens as f64 * calibration / PROMPT_HEADROOM).ceil() as u64).max(1));
        let task = (route.step == RouteStep::Maintainer).then(|| self.books().errand.get_or_insert_with(|| Errand::begin(false)).id.clone());
        let call = SummaryCall {
            model: route.model.clone(),
            max_output_tokens: None,
            max_output_tokens_at_most: at_most,
            fast: route.fast,
            shape: CallShape { task, ..CallShape::compaction() },
        };
        self.trace(what, route, &format!("request=isolated prompt_tokens={prompt_tokens}"));
        let started = tokio::time::Instant::now();
        let response = self.timely(route.sender.send(system, prompt, &call)).await?;
        self.book(route, &response, false, Some(call.shape.effort.as_str().to_owned()), Some(crate::one_shot::no_prompt_cache_strategy()), elapsed_ms(started));
        Ok(response)
    }

    /// The answer of `route`, asked for a second time, shorter, where the first was cut off.
    async fn ask_on<T>(&self, ask: &Ask<'_, T>, route: &SummaryRoute, prompt: String) -> Result<(T, SummaryRouteUsed), SummaryFailure> {
        let response = self.send(ask.what, route, ask.system, &prompt).await?;
        let (response, read) = match accepted(&response, ask.read) {
            Err(Unread::Cut) => {
                self.trace(ask.what, route, "answer=cut_off");
                let response = self.send(ask.what, route, ask.system, &format!("{prompt}{SHORTER_REQUEST}")).await?;
                let read = accepted(&response, ask.read);
                (response, read)
            }
            read => (response, read),
        };
        match read {
            Ok(read) => Ok((read, used(route, &response, false))),
            Err(Unread::Cut) => Err(SummaryFailure::NextRoute(rejected(&response, TRUNCATED))),
            Err(Unread::Bad(why)) => Err(SummaryFailure::NextRoute(why)),
        }
    }

    /// Has `ask` written by the first of `steps` that can: a route that is out of quota, unavailable or too small for it, times
    /// out, or answers with what is not one, leaves it to the next; a cancellation or any other failure ends it. Where none could,
    /// the last that answered with what is not one is asked once more.
    pub async fn ask<T>(&self, steps: &[RouteStep], ask: &Ask<'_, T>) -> Result<(T, SummaryRouteUsed), CompactError> {
        let (mut failures, mut tried) = (Failures::default(), HashSet::new());
        if let Some(done) = self.ask_after(steps, ask, &mut failures, &mut tried).await? {
            return Ok(done);
        }
        if let Some(route) = failures.misread.take()
            && let Some(prompt) = (ask.prompt)(&room_on(&route, self.context_window))
        {
            self.trace(ask.what, &route, "again");
            match self.ask_on(ask, &route, prompt).await {
                Ok(answer) => {
                    self.books().helped |= route.step == RouteStep::Maintainer;
                    return Ok(answer);
                }
                Err(SummaryFailure::Aborted) => return Err(CompactError::Aborted),
                Err(failure) => {
                    self.refused(&route, &failure);
                    failures.sent(&route, failure);
                }
            }
        }
        Err(failures.into_error())
    }

    /// The models `steps` can ask now.
    pub async fn names(&self, steps: &[RouteStep]) -> Vec<String> {
        let mut names = Vec::new();
        for candidate in steps.iter().flat_map(|&step| self.resolver.candidates(step)) {
            if let Ok(Some(route)) = candidate.await {
                names.push(format!("{}/{}", route.provider_name, route.model));
            }
        }
        names
    }

    /// `None` where none of `steps` could; why is in `failures`.
    async fn ask_after<T>(
        &self,
        steps: &[RouteStep],
        ask: &Ask<'_, T>,
        failures: &mut Failures,
        tried: &mut HashSet<Named>,
    ) -> Result<Option<(T, SummaryRouteUsed)>, CompactError> {
        let candidates = steps.iter().flat_map(|&step| self.resolver.candidates(step));
        for candidate in candidates {
            let route = match candidate.await {
                Ok(Some(route)) => route,
                Ok(None) => continue,
                Err(error @ SummaryFailure::NextRoute(_)) => {
                    failures.unsent = Some(error.into());
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            if !tried.insert(named(&route)) {
                continue;
            }
            if let Some(why) = self.books().refused.get(&named(&route)) {
                failures.unsent.get_or_insert_with(|| on_route(SummaryFailure::NextRoute(why.clone()), &route));
                continue;
            }
            let Some(prompt) = (ask.prompt)(&room_on(&route, self.context_window)) else {
                self.trace(ask.what, &route, "skipped=window");
                failures.unsent = Some(CompactError::Overflow(format!("compact {} does not fit {}/{}", ask.what, route.provider_name, route.model)));
                continue;
            };
            match self.ask_on(ask, &route, prompt).await {
                Ok(answer) => {
                    self.books().helped |= route.step == RouteStep::Maintainer;
                    return Ok(Some(answer));
                }
                Err(SummaryFailure::Aborted) => return Err(CompactError::Aborted),
                Err(failure @ (SummaryFailure::NextRoute(_) | SummaryFailure::Overflow(_))) => {
                    self.trace(ask.what, &route, "fallback");
                    self.refused(&route, &failure);
                    let misread = matches!(&failure, SummaryFailure::NextRoute(text) if is_rejected(text) && !text.contains(TRUNCATED));
                    failures.sent(&route, failure);
                    if misread {
                        failures.misread = Some(route);
                    }
                }
                Err(failure) => return Err(on_route(failure, &route)),
            }
        }
        Ok(None)
    }

    /// A route that is out of quota, unavailable or timed out is asked nothing more; one that answered with what is not taken is.
    fn refused(&self, route: &SummaryRoute, failure: &SummaryFailure) {
        if let SummaryFailure::NextRoute(text) = failure
            && !is_rejected(text)
        {
            self.books().refused.insert(named(route), text.clone());
        }
    }

    /// The work note: `isolated` on the plan's routes, and by a fork of the session's cached request while it is warm, ahead of
    /// them or, where the plan does not fork first, of the session's own. A fork too large or not answered with a note leaves
    /// its route the request of its own, which is neither.
    pub async fn note(&self, plan: &Plan, isolated: &Ask<'_, String>) -> Result<(String, SummaryRouteUsed), CompactError> {
        let (mut failures, mut tried) = (Failures::default(), HashSet::new());
        let fork_at = if plan.fork_first { Some(0) } else { plan.steps.iter().position(|step| *step == RouteStep::Session).filter(|_| self.fork.warm()) };
        let (ahead, steps) = plan.steps.split_at(fork_at.unwrap_or(0));
        if let Some(done) = self.ask_after(ahead, isolated, &mut failures, &mut tried).await? {
            return Ok(done);
        }
        if fork_at.is_some() {
            match self.resolver.resolve(RouteStep::Session).await {
                Ok(Some(route)) => match self.fork_on(&route).await {
                    Ok(done) => return Ok(done),
                    Err(SummaryFailure::Aborted) => return Err(CompactError::Aborted),
                    // Nothing was sent: the route still has its own request.
                    Err(SummaryFailure::NotSent) => {}
                    Err(failure) => {
                        self.trace("note", &route, "request=fork fallback");
                        self.refused(&route, &failure);
                        failures.sent(&route, failure);
                    }
                },
                Ok(None) => {}
                Err(error @ SummaryFailure::NextRoute(_)) => failures.unsent = Some(error.into()),
                Err(error) => return Err(error.into()),
            }
        }
        self.ask_after(steps, isolated, &mut failures, &mut tried).await?.ok_or_else(|| failures.into_error())
    }

    /// The note by the plan's `steps` alone, the fork of the session's request having failed.
    pub async fn note_without_fork(&self, steps: &[RouteStep], isolated: &Ask<'_, String>) -> Result<(String, SummaryRouteUsed), CompactError> {
        let mut failures = Failures::default();
        self.ask_after(steps, isolated, &mut failures, &mut HashSet::new()).await?.ok_or_else(|| failures.into_error())
    }

    /// What the saved request shows of the last compaction.
    pub async fn visible(&self) -> Option<Visible> {
        Visible::of(&*self.fork.saved().await?)
    }

    /// The route on which one fork can write the note and the addition of `departing`, and what it is sent; `None` where the session's
    /// own is another one or has no room.
    async fn combined_on(&self, departing: &Departing) -> Option<(SummaryRoute, ForkRequest, String)> {
        let route = self.resolver.resolve(RouteStep::Session).await.ok()??;
        let (request, prompt) = (self.forked_on(&route)?, departing.request());
        // The saved request was measured with the note's own instruction behind it.
        let tokens = (request.prompt_tokens + estimate_tokens(&prompt)).saturating_sub(estimate_tokens(NOTE_REQUEST));
        (tokens + NOTE_OUTPUT_TOKENS + departing.most <= fork_window(&route)).then_some((route, ForkRequest { prompt_tokens: tokens, ..request }, prompt))
    }

    /// Whether one fork can write the note and the addition of `departing`.
    pub async fn combines(&self, departing: &Departing) -> bool {
        self.combined_on(departing).await.is_some()
    }

    /// The note by one fork of the session's request that writes the addition of `combined` beside it, which goes to who waits for
    /// it. An answer without a note, or a fork that was not sent, is no failure of the route: the note is asked for by itself.
    pub async fn combined(&self, combined: Combined) -> Result<Option<(String, SummaryRouteUsed)>, CompactError> {
        let Combined { departing, answer } = combined;
        let Some((route, request, prompt)) = self.combined_on(&departing).await else { return Ok(None) };
        self.trace("note", &route, &format!("request=fork combined={} prompt_tokens={}", departing.recaps.len(), request.prompt_tokens));
        let started = tokio::time::Instant::now();
        let response = match self.timely(self.fork.send_prompt(&route, &prompt)).await {
            Ok(response) => response,
            Err(SummaryFailure::Aborted) => return Err(CompactError::Aborted),
            Err(SummaryFailure::NotSent) => return Ok(None),
            Err(failure) => {
                self.trace("note", &route, "request=fork fallback");
                self.refused(&route, &failure);
                return Err(on_route(failure, &route));
            }
        };
        self.book(&route, &response, true, None, request.cache_strategy, elapsed_ms(started));
        let whole = natural_stop(response.stop.as_ref()) || is_output_limit(response.stop.as_ref());
        if response.tool_call || !whole {
            self.trace("note", &route, "combined=refused the answer is none");
            return Ok(None);
        }
        let (note, addition) = departing.read(&response.text);
        match addition {
            Ok(addition) => {
                self.trace("note", &route, if addition == Addition::Nothing { "combined=nothing_new" } else { "combined=taken" });
                // A history let go meanwhile has no use for it.
                let _ = answer.send(addition);
            }
            Err(why) => self.trace("note", &route, &format!("combined=refused {why}")),
        }
        if note.is_none() {
            self.trace("note", &route, "combined=without_note");
        }
        Ok(note.map(|note| (note, used(&route, &response, true))))
    }

    /// The session's saved request where `route` can fork it.
    fn forked_on(&self, route: &SummaryRoute) -> Option<ForkRequest> {
        self.fork.request().filter(|request| (&request.provider_name, &request.model) == (&route.provider_name, &route.model))
    }

    async fn fork_on(&self, route: &SummaryRoute) -> Result<(String, SummaryRouteUsed), SummaryFailure> {
        let Some(request) = self.forked_on(route) else { return Err(SummaryFailure::NotSent) };
        if request.prompt_tokens + NOTE_OUTPUT_TOKENS > fork_window(route) {
            self.trace("note", route, "request=fork skipped=window");
            return Err(SummaryFailure::NotSent);
        }
        let read = |text: &str| Ok(text.to_owned());
        for shorter in [false, true] {
            self.trace("note", route, &format!("request=fork prompt_tokens={}", request.prompt_tokens));
            let started = tokio::time::Instant::now();
            let response = self.timely(async { if shorter { self.fork.send_shorter(route).await } else { self.fork.send(route).await } }).await?;
            self.book(route, &response, true, None, request.cache_strategy.clone(), elapsed_ms(started));
            match accepted(&response, &read) {
                Ok(text) => return Ok((text, used(route, &response, true))),
                Err(Unread::Cut) => self.trace("note", route, "request=fork answer=cut_off"),
                Err(Unread::Bad(why)) => return Err(SummaryFailure::NextRoute(why)),
            }
        }
        Err(SummaryFailure::NextRoute(format!("{REJECTED}: {TRUNCATED}")))
    }
}

fn used(route: &SummaryRoute, response: &SummaryResponse, forked: bool) -> SummaryRouteUsed {
    SummaryRouteUsed {
        step: route.step.name(),
        provider: route.provider_name.clone(),
        model: route.model.clone(),
        forked,
        stop: response.stop.as_ref().map(stop_text),
    }
}

/// `error.compactRoute`: a failure on a resolved route names that route.
fn on_route(failure: SummaryFailure, route: &SummaryRoute) -> CompactError {
    match failure {
        SummaryFailure::NextRoute(text) | SummaryFailure::Failed(text) => {
            CompactError::RouteFailed(text, CompactRoute { provider: route.provider_name.clone(), model: route.model.clone() })
        }
        other => other.into(),
    }
}

/// The failures of a request on its way down the routes. The first failure of a request that was sent names the error; later
/// ones are only listed after it, by the route they failed on.
#[derive(Default)]
struct Failures {
    first: Option<CompactError>,
    later: Vec<String>,
    unsent: Option<CompactError>,
    /// The last route that answered with what was not taken.
    misread: Option<SummaryRoute>,
}

impl Failures {
    fn sent(&mut self, route: &SummaryRoute, failure: SummaryFailure) {
        let error = on_route(failure, route);
        if self.first.is_none() {
            self.first = Some(error);
            return;
        }
        let (CompactError::RouteFailed(text, _) | CompactError::Overflow(text) | CompactError::Failed(text)) = error else { return };
        self.later.push(format!("{}/{}: {text}", route.provider_name, route.model));
    }

    fn into_error(self) -> CompactError {
        let note = if self.later.is_empty() { String::new() } else { format!(" (later routes also failed: {})", self.later.join("; ")) };
        match self.first {
            Some(CompactError::Overflow(text)) => CompactError::Overflow(text + &note),
            Some(CompactError::Failed(text)) => CompactError::Failed(text + &note),
            Some(CompactError::RouteFailed(text, route)) => CompactError::RouteFailed(text + &note, route),
            Some(CompactError::Aborted) => CompactError::Aborted,
            None => self.unsent.unwrap_or_else(|| CompactError::Failed("compact summary route unavailable".into())),
        }
    }
}
