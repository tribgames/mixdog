//! One model call outside any ask, on the loop's own attempt, retry and
//! stream-fold path (`Run::send_provider_request`): the compaction summary and the room
//! supervisor's step, each with its own [`CallShape`].
//!
//! The call is a request of messages with no tools, sent to one route's
//! provider. The decider owns retries (through the host's wait), the stream is
//! folded by the loop's builder, and the call ends with the caller's token. No
//! timer: liveness comes from the provider stack, as for turns.

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_core_api::domain::provider::ProviderAdapter;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::RequestOptions;
use mixdog_core_api::domain::provider::Role;
use mixdog_core_api::domain::provider::StopReason;
use mixdog_core_api::domain::provider::Usage;
use mixdog_core_api::domain::retry::{Decision, JitterSamples, RetryDecider, RetryPolicy, RetryState, Verdict};
use tokio_util::sync::CancellationToken;

use crate::compact::summary_run::SummaryCall;
use crate::compact::summary_run::SummaryFailure;
use crate::compact::summary_run::SummaryResponse;
use crate::compact::summary_run::SummarySender;
use crate::env::AllowAll;
use crate::env::Clock;
use crate::env::DrainRequest;
use crate::env::JitterSource;
use crate::env::NoGuards;
use crate::env::Retracted;
use crate::env::RetryWait;
use crate::env::RunEnv;
use crate::env::RunEvent;
use crate::env::RunObserver;
use crate::env::SteerEntry;
use crate::env::SteerSource;
use crate::env::TextRetraction;
use crate::env::Ticket;
use crate::env::TranscriptSink;
use crate::message::AgentMessage;
use crate::repair::repair_before_send;
use crate::run::AgentError;
use crate::run::Run;
use crate::run::RunCarry;
use crate::run::RunConfig;
use crate::send::SendResult;
use crate::tools::ToolEnv;
use crate::tools::ToolSet;

struct NoSteer;

#[async_trait]
impl SteerSource for NoSteer {
    async fn drain(&self, _request: DrainRequest) -> Vec<SteerEntry> {
        Vec::new()
    }
}

/// A one-shot call commits nothing.
pub(crate) struct DiscardSink;

#[async_trait]
impl TranscriptSink for DiscardSink {
    async fn commit(&self, _message: &AgentMessage) -> Result<Ticket, crate::env::CommitError> {
        Ok(Ticket(0))
    }
    fn replace(&self, _messages: &[AgentMessage], _rewrite: &crate::env::Rewrite) {}
    fn message_id(&self) -> String {
        String::new()
    }
    async fn durable(&self, _ticket: Ticket) {}
}

/// Nothing a one-shot call streams is shown anywhere, so a cut stream's text is withdrawn for free: the cut is
/// replayed by the transport rules like any other, never kept as a partial answer.
struct DiscardObserver;

impl RunObserver for DiscardObserver {
    fn event(&self, _event: RunEvent) {}
    fn can_retract(&self) -> bool {
        true
    }
    fn retract_text(&self, _retraction: TextRetraction) -> Retracted {
        Retracted::Withdrawn
    }
}

/// Every failure is final.
struct SingleAttempt;

impl RetryDecider for SingleAttempt {
    fn verdict(&self, _: &ProviderError, state: &RetryState, _: &RetryPolicy, _: JitterSamples) -> Decision {
        Decision { verdict: Verdict::Surface, next: state.clone() }
    }
}

/// A run outside any session: the host's clock, jitter, retry wait and decider,
/// with steering, compaction, routing fallback, hooks and sinks off.
pub(crate) fn isolated_env(host: &RunEnv) -> RunEnv {
    isolated(Arc::clone(&host.clock), Arc::clone(&host.jitter), Arc::clone(&host.waiter), Arc::clone(&host.decider))
}

/// The run environment of a call outside any run: only what the retry path needs.
pub(crate) fn isolated(clock: Arc<dyn Clock>, jitter: Arc<dyn JitterSource>, waiter: Arc<dyn RetryWait>, decider: Arc<dyn RetryDecider>) -> RunEnv {
    RunEnv {
        clock,
        jitter,
        waiter,
        decider,
        steer: Arc::new(NoSteer),
        observer: Arc::new(DiscardObserver),
        sink: Arc::new(DiscardSink),
        gate: Arc::new(AllowAll),
        guards: Arc::new(NoGuards),
        compactor: None,
        route: None,
        skills: None,
        hooks: None,
        reuse: None,
        reactions: None,
        tail: None,
        mcp: None,
        side: None,
        step_judge: None,
        artifacts: None,
        images: None,
        failures: None,
    }
}

/// Whether a request marks the provider's prompt-cache layers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PromptCache {
    /// The route's own policy, from the request options the call was built with.
    #[default]
    Route,
    /// No layer is marked (Node `NO_PROMPT_CACHE`): a request nothing will read again.
    Off,
}

/// The parts of a request that differ between the steps that make one-shot calls.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallShape {
    /// The usage-ledger source (`requestKind`); `None` sends none.
    pub request_kind: Option<String>,
    pub effort: String,
    /// `false` surfaces an overload at once instead of retrying it (Node `retry529: false`).
    pub retry_529: bool,
    pub prompt_cache: PromptCache,
    /// The request is submitted once and its first failure surfaces.
    pub single_attempt: bool,
}

impl CallShape {
    /// The isolated compaction summary: kind `compaction`, effort `low`, 529 retry enabled, and no prompt cache.
    pub fn compaction() -> Self {
        Self { request_kind: Some("compaction".to_owned()), effort: "low".to_owned(), retry_529: true, prompt_cache: PromptCache::Off, single_attempt: false }
    }

    /// The room supervisor's step (`room-supervisor-completion.mjs`): no request kind, the route's
    /// own effort trimmed (`low` when it names none), no 529 retry and no prompt cache.
    pub fn room_supervisor(route_effort: Option<&str>) -> Self {
        let effort = route_effort.map(str::trim).filter(|e| !e.is_empty()).unwrap_or("low");
        Self { request_kind: None, effort: effort.to_owned(), retry_529: false, prompt_cache: PromptCache::Off, single_attempt: false }
    }
}

/// What one call asks for.
#[derive(Clone, Debug)]
pub struct OneShotCall {
    pub model: String,
    /// The output cap of this request, kept on every retry of it; `None` leaves the model's own limit.
    pub max_output_tokens: Option<u32>,
    /// Upper bound that only narrows an output limit the provider would already send.
    pub max_output_tokens_at_most: Option<u32>,
    pub fast: bool,
    pub shape: CallShape,
}

/// The `cacheStrategy` of a request sent with [`PromptCache::Off`] (`NO_PROMPT_CACHE`): every cache layer unmarked.
pub fn no_prompt_cache_strategy() -> serde_json::Value {
    serde_json::json!({ "tools": "none", "system": "none", "tier3": "none", "messages": "none" })
}

/// `model_parameters` with every cache layer unmarked; other parameters stay.
fn without_prompt_cache(parameters: Option<serde_json::Value>) -> Option<serde_json::Value> {
    let mut parameters = match parameters {
        Some(serde_json::Value::Object(map)) => map,
        _ => serde_json::Map::new(),
    };
    parameters.insert("cacheStrategy".to_owned(), no_prompt_cache_strategy());
    Some(serde_json::Value::Object(parameters))
}

/// The folded answer.
#[derive(Clone, Debug)]
pub struct OneShotOutput {
    pub text: String,
    /// The model answered with a tool call instead of text.
    pub tool_call: bool,
    pub stop: Option<StopReason>,
    /// The stream broke after text and the answer is what arrived: not a finished answer.
    pub cut: bool,
    pub usage: Usage,
    /// The model the provider reported serving the call; empty when it named none.
    pub model: String,
}

/// A route's provider plus the host plumbing a call needs. Cheap to clone.
#[derive(Clone)]
pub struct OneShot {
    env: RunEnv,
    tool_env: ToolEnv,
    provider: Arc<dyn ProviderAdapter>,
    cancel: CancellationToken,
    options: RequestOptions,
}

impl OneShot {
    /// `host` supplies the clock, jitter, retry wait and decider; everything
    /// else of a run (steering, compaction, routing fallback, hooks, sinks) is
    /// off. `cancel` ends every call of this value. `tool_env` is only the
    /// run's identity: no tool is offered.
    pub fn new(host: &RunEnv, tool_env: ToolEnv, provider: Arc<dyn ProviderAdapter>, cancel: CancellationToken) -> Self {
        Self { env: isolated_env(host), tool_env, provider, cancel, options: RequestOptions::default() }
    }

    /// A caller with no run around it (the compaction summary of a session between turns): the
    /// retry path's clock, jitter, wait and decider are the process's.
    pub fn standalone(
        clock: Arc<dyn Clock>,
        jitter: Arc<dyn JitterSource>,
        waiter: Arc<dyn RetryWait>,
        decider: Arc<dyn RetryDecider>,
        tool_env: ToolEnv,
        provider: Arc<dyn ProviderAdapter>,
        cancel: CancellationToken,
    ) -> Self {
        Self { env: isolated(clock, jitter, waiter, decider), tool_env, provider, cancel, options: RequestOptions::default() }
    }

    /// The session facts a request carries (session id, transport scope,
    /// parent, thread); effort, tool choice and the projection are reset per
    /// call.
    pub fn with_options(mut self, options: RequestOptions) -> Self {
        self.options = options;
        self
    }

    fn independent_options(&self, call: &OneShotCall) -> RequestOptions {
        RequestOptions {
            effort: Some(call.shape.effort.clone()),
            effort_projection: None,
            tool_choice: None,
            hosted_tools: Vec::new(),
            shared_cache_prefix_count: None,
            provider_state: None,
            fast: call.fast,
            request_kind: call.shape.request_kind.clone(),
            model_parameters: match call.shape.prompt_cache {
                PromptCache::Route => self.options.model_parameters.clone(),
                PromptCache::Off => without_prompt_cache(self.options.model_parameters.clone()),
            },
            max_output_tokens_override: call.max_output_tokens,
            max_output_tokens_at_most: call.max_output_tokens_at_most,
            single_attempt: call.shape.single_attempt,
            ..self.options.clone()
        }
    }

    /// Sends `messages` (system and user rows, as given on the wire).
    pub async fn call(&self, call: &OneShotCall, mut messages: Vec<AgentMessage>) -> Result<OneShotOutput, AgentError> {
        // This path skips the request boundary, which repairs the loop's
        // transcript; the adapters do not pair tool calls themselves.
        repair_before_send(&mut messages);
        let mut config = RunConfig::new(self.tool_env.thread_id.clone(), self.tool_env.turn_id.clone(), call.model.clone());
        config.options = self.independent_options(call);
        config.retry_529 = call.shape.retry_529;
        let mut env = self.env.clone();
        if call.shape.single_attempt {
            env.decider = Arc::new(SingleAttempt);
        }
        let mut run = Run::new(
            env,
            self.cancel.clone(),
            Arc::clone(&self.provider),
            ToolSet::new(Vec::new()),
            self.tool_env.clone(),
            config,
            messages,
            RunCarry::default(),
        );
        run.unprojected = true;
        loop {
            // No route fallback or compaction is configured, so a round never
            // restarts; the arm only keeps the match total.
            match run.send_provider_request().await? {
                SendResult::Proceed(response) => {
                    return Ok(OneShotOutput {
                        tool_call: !response.tool_calls.is_empty(),
                        text: response.content,
                        stop: response.stop,
                        cut: response.stream_cut || response.truncated,
                        usage: response.usage,
                        model: response.model,
                    });
                }
                SendResult::RetryRound => continue,
            }
        }
    }

    /// A system prompt and one user prompt, the shape of a summary request.
    pub async fn call_prompt(&self, call: &OneShotCall, system: &str, prompt: &str) -> Result<OneShotOutput, AgentError> {
        let mut system_row = AgentMessage::user(system);
        system_row.message.role = Role::System;
        self.call(call, vec![system_row, AgentMessage::user(prompt)]).await
    }
}

/// Runs `work` on a task of its own and waits for it. A model call made from inside a run (its compaction's summary) is
/// otherwise polled on top of that run's own frames: a second whole send path stacked on the first overflowed a dev
/// build's 2 MiB worker stack. The task runs under what the send path reads from the caller's task (its task-locals and
/// span, `mixdog_ai::task_context`). Dropping the wait aborts the task and retires what of it counted for the caller's turn,
/// so a dropped caller leaves nothing running; a panic in it is the caller's. `None`: the task was cancelled without its
/// caller (its runtime shutting down).
pub async fn on_own_task<F>(name: &'static str, work: F) -> Option<F::Output>
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    let (work, _caller) = mixdog_ai::task_context::carry(work);
    let handle = mixdog_rt::spawn(name, mixdog_rt::TaskClass::Work, work);
    let _abort = crate::tools::AbortOnDrop::new(handle.abort_handle());
    match handle.await {
        Ok(output) => Some(output),
        Err(error) if error.is_panic() => std::panic::resume_unwind(error.into_panic()),
        Err(_) => None,
    }
}

/// The facts after which the next route can still summarize (Node
/// `fallsToNextRoute`): out of quota or unavailable to the account, or the
/// model not found.
fn falls_to_next_route(error: &ProviderError) -> bool {
    crate::compact::summary_run::falls_to_next_route(error.code.as_deref(), error.status, error.kind.is_quota())
}

fn summary_failure(error: AgentError) -> SummaryFailure {
    match error {
        AgentError::Aborted => SummaryFailure::Aborted,
        AgentError::Provider(e) => {
            // The compaction's failure names this cause to the user: the sentence any provider failure reads as, never its body.
            let text = mixdog_ai::service::error_text::provider_cause_text(&e);
            if falls_to_next_route(&e) { SummaryFailure::NextRoute(text) } else { SummaryFailure::Failed(text) }
        }
        AgentError::ContextOverflow(o) => {
            let text = o.cause.clone().unwrap_or_else(|| AgentError::ContextOverflow(o).to_string());
            SummaryFailure::Overflow(text)
        }
        other => SummaryFailure::Failed(other.to_string()),
    }
}

#[async_trait]
impl SummarySender for OneShot {
    async fn send(&self, system: &str, prompt: &str, call: &SummaryCall) -> Result<SummaryResponse, SummaryFailure> {
        let request = OneShotCall {
            model: call.model.clone(),
            max_output_tokens: call.max_output_tokens.map(|n| u32::try_from(n).unwrap_or(u32::MAX)),
            max_output_tokens_at_most: call.max_output_tokens_at_most.map(|n| u32::try_from(n).unwrap_or(u32::MAX)),
            fast: call.fast,
            shape: call.shape.clone(),
        };
        // Off the stack of the run whose compaction asks for it; its cancel is this value's token, or the caller's drop.
        let one = self.clone();
        let (system, prompt) = (system.to_owned(), prompt.to_owned());
        let out = on_own_task("agent.summary", async move { one.call_prompt(&request, &system, &prompt).await })
            .await
            .unwrap_or(Err(AgentError::Aborted))
            .inspect_err(|error| {
                if call.shape.request_kind.as_deref() == Some("compaction")
                    && let AgentError::Provider(error) = error
                {
                    mixdog_ai::service::error_text::trace_compaction_error(
                        self.tool_env.thread_id.as_str(),
                        self.provider.id().as_str(),
                        &call.model,
                        "isolated",
                        error,
                    );
                }
            })
            .map_err(summary_failure)?;
        if out.cut {
            // Reached only when the retraction was refused; a summary the stream broke in is never an answer.
            return Err(SummaryFailure::Failed(
                "compact summary rejected: the answer was cut by a broken stream; the conversation and the previous summary are kept".into(),
            ));
        }
        let reported = out.usage != Usage::default();
        Ok(SummaryResponse {
            text: out.text,
            tool_call: out.tool_call,
            stop: out.stop,
            usage: reported.then_some(out.usage),
            input_excludes_cache: mixdog_ai::registry::accounted::adapter_input_excludes_cache(&*self.provider),
            model: (!out.model.is_empty()).then_some(out.model),
        })
    }
}

#[cfg(test)]
mod tests {
    use mixdog_ai::service::error_text::{ErrorView, PresentOptions, present_error_text};
    use mixdog_core_api::domain::provider::{DeliveryState, ErrorKind};

    use super::*;
    use crate::run::CompactFailure;

    #[test]
    fn an_unsupported_summary_model_can_be_replaced_by_the_next_route() {
        let mut error = ProviderError::new(ErrorKind::InvalidRequest, DeliveryState::NotProcessed);
        error.status = Some(400);
        error.code = Some("model_not_supported".into());
        assert!(matches!(summary_failure(AgentError::Provider(Box::new(error))), SummaryFailure::NextRoute(_)));
    }

    /// A summary route refused with a 429 fails the compaction naming that route and the provider's cause in the words any
    /// provider failure is shown with, the retry wait and the provider's own message included; the refusal's body never
    /// reaches the turn.
    #[test]
    fn a_summary_route_429_names_the_route_and_the_providers_cause() {
        let mut refusal = ProviderError::new(ErrorKind::RateLimited, DeliveryState::NotProcessed);
        refusal.status = Some(429);
        refusal.retry_after = Some(std::time::Duration::from_secs(90));
        refusal.message = r#"OpenAI 429: {"error":{"message":"Rate limit reached for gpt-5-mini","type":"requests"}}"#.into();
        let cause = match summary_failure(AgentError::Provider(Box::new(refusal))) {
            SummaryFailure::NextRoute(text) => text,
            other => panic!("a 429 falls to the next route: {other:?}"),
        };
        assert_eq!(cause, "Provider is rate-limited (retry in 90s): Rate limit reached for gpt-5-mini");
        let shown = turn_text(cause);
        assert_eq!(shown, "Compact failed on OpenAI OAuth gpt-5-mini: Provider is rate-limited (retry in 90s): Rate limit reached for gpt-5-mini");
        assert!(!shown.contains('{') && !shown.contains("OpenAI 429"));
    }

    /// An agent's plain usage-limit notice is the provider's own message, not a body: its reset time reaches the compaction's
    /// failure.
    #[test]
    fn a_summary_route_plain_usage_limit_notice_keeps_its_reset_time() {
        let mut refusal = ProviderError::new(ErrorKind::QuotaExhausted, DeliveryState::NotProcessed);
        refusal.message = "Usage Limit Reached\n\nYou have reached your current quota for this period. Your limit will reset in 3 days, 8 hours.".into();
        let cause = match summary_failure(AgentError::Provider(Box::new(refusal))) {
            SummaryFailure::NextRoute(text) => text,
            other => panic!("a spent quota falls to the next route: {other:?}"),
        };
        let shown = turn_text(cause);
        assert!(shown.starts_with("Compact failed on OpenAI OAuth gpt-5-mini: "), "{shown}");
        assert!(
            shown.ends_with(": Usage Limit Reached You have reached your current quota for this period. Your limit will reset in 3 days, 8 hours."),
            "{shown}"
        );
    }

    /// The turn's text of a compaction that failed on the `openai-oauth`/`gpt-5-mini` summary route with `cause`.
    fn turn_text(cause: String) -> String {
        let failed =
            AgentError::CompactFailed(Box::new(CompactFailure { stage: "pre_send", provider: "openai-oauth".into(), model: "gpt-5-mini".into(), cause }));
        present_error_text(&ErrorView::object(failed.to_string()), &PresentOptions { surface: "turn".into(), ..PresentOptions::default() })
    }

    fn refused(kind: ErrorKind, status: u16, message: &str) -> String {
        let mut refusal = ProviderError::new(kind, DeliveryState::NotProcessed);
        refusal.status = Some(status);
        refusal.message = message.into();
        match summary_failure(AgentError::Provider(Box::new(refusal))) {
            SummaryFailure::NextRoute(text) | SummaryFailure::Failed(text) => text,
            other => panic!("a refusal fails the route: {other:?}"),
        }
    }

    /// A gateway's HTML denial page is no structured message: the compaction's cause is the typed sentence alone.
    #[test]
    fn a_summary_route_403_html_body_never_reaches_the_compaction_failure() {
        let cause = refused(ErrorKind::Permission, 403, "OpenAI 403: <html><body><h1>Access denied</h1><p>Ray ID: 8f2c token=abc</p></body></html>");
        assert_eq!(cause, "Access denied by the provider.");
        let shown = turn_text(cause);
        assert_eq!(shown, "Compact failed on OpenAI OAuth gpt-5-mini: Access denied by the provider.");
        assert!(!shown.contains("<html") && !shown.contains("Ray ID"));
    }

    /// A size refusal on a summary route still names the route: the size sentence is the cause, not the whole failure.
    #[test]
    fn a_summary_route_413_names_the_route() {
        let cause = refused(ErrorKind::RequestTooLarge, 413, "OpenAI 413: <html>Request Entity Too Large</html>");
        assert!(!cause.contains('<'), "{cause}");
        assert_eq!(turn_text(cause.clone()), format!("Compact failed on OpenAI OAuth gpt-5-mini: {cause}"));
    }
}
