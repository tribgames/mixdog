//! One provider round: build the request, run exactly one attempt, fold its
//! stream, and decide what a failure means.
//!
//! Retrying has a single owner, the [`RetryDecider`](mixdog_core_api::domain::retry::RetryDecider):
//! the loop classifies a failure into a [`RetryClass`] from typed facts, asks
//! for a verdict, stores the returned state as is, and waits through the host's
//! timer. The loop adds only the recoveries that change the request or the
//! transcript (a reactive compaction, a split-call notice, a stream cut kept
//! as shown, partial tool calls kept) and never counts a retry itself.

use std::sync::Arc;

use mixdog_core_api::domain::image_overlay::stable_message_id;
use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::Message;
use mixdog_core_api::domain::provider::ModelRequest;
use mixdog_core_api::domain::provider::ProviderAdapter;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::SendEnd;
use mixdog_core_api::domain::provider::StopReason;
use mixdog_core_api::domain::provider::StreamEvent;
use mixdog_core_api::domain::provider::TransportFault;
use mixdog_core_api::domain::provider::WsPhase;
use mixdog_core_api::domain::retry::JitterSamples;
use mixdog_core_api::domain::retry::RetryClass;
use mixdog_core_api::domain::retry::RetryPolicy;
use mixdog_core_api::domain::retry::RetryState;
use mixdog_core_api::domain::retry::Verdict;

use crate::boundary::CompactPolicy;
use crate::env::PartialToolRecovery;
use crate::env::RetractReason;
use crate::env::Retracted;
use crate::env::RouteDecision;
use crate::env::RouteSwitch;
use crate::env::RunEvent;
use crate::env::Stage;
use crate::env::TextRetraction;
use crate::env::Tone;
use crate::env::or_cancelled;
use crate::message::AgentMessage;
use crate::message::Source;
use crate::repair::ToolCallIds;
use crate::response::ModelResponse;
use crate::response::ResponseBuilder;
use crate::run::AgentError;
use crate::run::ContextOverflow;
use crate::run::RetryStates;
use crate::run::Run;
use crate::text_only::UnreadFile;

#[cfg(test)]
mod stream_gate_tests;
mod tool_cards;

use tool_cards::InFlightToolStart;
use tool_cards::ObservedToolCard;
use tool_cards::provisional_tool_call;
use tool_cards::reconcile_returned_calls;
use tool_cards::record_in_flight_args_delta;
use tool_cards::record_in_flight_id_rename;
use tool_cards::sync_provisional_ids_on_done;

/// Runtime notice for the model after a stream was cut while a tool call's
/// arguments were still streaming: that call never ran, and the same large
/// arguments would likely be cut again.
const TOOL_INPUT_CUT_NOTICE: &str = "[mixdog-runtime] The previous response was cut off in transit while a tool call's arguments were still streaming, so that call never ran. This was a network interruption, not a tool failure; tools remain available. Do not resend the same large arguments in one call: split the content across several smaller tool calls (for example, write the first part, then append or patch the rest), keeping each call well under about 8K tokens of arguments.";

/// What a size refusal names when one part of the request is what is too large.
const ONE_PART: [&str; 9] = ["image", "file", "document", "pdf", "audio", "video", "tool", "tools", "string"];

/// Whether `error` says that the request as a whole is too large. One that names an image, the tools or another single
/// cause, by its code or in words, is not answered by taking other images out.
fn refuses_whole_request(error: &ProviderError) -> bool {
    let whole_code = error
        .code
        .as_deref()
        .is_none_or(|code| matches!(code.to_ascii_lowercase().as_str(), "" | "413" | "request_too_large" | "payload_too_large" | "request_entity_too_large"));
    let names_a_part = || error.message.split(|c: char| !c.is_ascii_alphanumeric()).any(|word| ONE_PART.iter().any(|part| word.eq_ignore_ascii_case(part)));
    error.kind == ErrorKind::RequestTooLarge && error.image_refusal.is_none() && whole_code && !names_a_part()
}

/// The guidance a content-filter replay carries. The `[mixdog-runtime]` prefix keeps it out of the visible transcript.
const CONTENT_FILTER_NOTICE: &str = "[mixdog-runtime] The previous response was stopped by the provider content filter before it completed. Continue the task, but rephrase or avoid the content that likely triggered the filter; do not repeat it verbatim.";

/// The provider's own re-issue of a send (`ProviderAdapter::recover_spent`: the non-streaming request of the
/// Anthropic, Chat Completions and Gemini sends), which a send gets once per run of the provider's ladder.
pub(crate) struct Reissue {
    /// The next attempt is the re-issue.
    pending: bool,
    /// The attempt that just ran was the re-issue.
    ran: bool,
    /// The failure the provider's ladder ended on, which surfaces unless the re-issue reports a terminal refusal.
    /// `None` for the re-issue of a cut stream, whose own failure always surfaces.
    ladder_failure: Option<ProviderError>,
}

pub(crate) enum SendResult {
    Proceed(Box<ModelResponse>),
    /// The transcript or route changed: start the round over.
    RetryRound,
}

/// A failed attempt with what it had produced.
struct Failure {
    error: ProviderError,
    partial: ModelResponse,
    midstream: bool,
    shown_chars: usize,
    reasoning_shown: bool,
    /// The stream marked reasoning under way (`Progress(Reasoning)`) without any of its text: a liveness mark, no shown output.
    reasoning_marked: bool,
    /// At least one provisional or completed tool call was surfaced to the observer on this attempt.
    provisional_tool_shown: bool,
}

/// What an attempt has shown the owner so far.
#[derive(Clone, Copy, Default)]
struct Shown {
    chars: usize,
    reasoning: bool,
    reasoning_marked: bool,
    provisional_tool: bool,
}

/// The tool cards one attempt's stream has shown: an id resolver matching the response builder's `ToolCallIds`, so
/// provisional start events carry the exact resolved call id that `ToolCallDone` will emit once arguments finish
/// streaming; the starts still in flight; and the calls observed done.
struct StreamCards {
    ids: ToolCallIds,
    in_flight: Vec<InFlightToolStart>,
    observed: Vec<ObservedToolCard>,
    done_ids: std::collections::HashSet<String>,
}

fn fail(error: ProviderError, builder: ResponseBuilder, midstream: bool, shown: Shown) -> Result<ModelResponse, Box<Failure>> {
    let mut partial = builder.finish();
    if partial.replay.is_empty()
        && let Some(replay) = &error.partial_replay
    {
        partial.replay.push((**replay).clone());
    }
    if partial.thinking_blocks.is_none() && !error.partial_thinking_blocks.is_empty() {
        partial.thinking_blocks = Some(serde_json::Value::Array(error.partial_thinking_blocks.clone()));
    }
    Err(Box::new(Failure {
        error,
        partial,
        midstream,
        shown_chars: shown.chars,
        reasoning_shown: shown.reasoning,
        reasoning_marked: shown.reasoning_marked,
        provisional_tool_shown: shown.provisional_tool,
    }))
}

fn is_thinking_or_blank_block(block: &serde_json::Value) -> bool {
    match block.get("type").and_then(serde_json::Value::as_str) {
        Some("thinking" | "redacted_thinking" | "reasoning") => true,
        Some("text") => block.get("text").and_then(serde_json::Value::as_str).is_none_or(|t| mixdog_js::js_trim(t).is_empty()),
        _ => false,
    }
}

fn is_thinking_only_replay(items: &serde_json::Value) -> bool {
    match items {
        serde_json::Value::Array(list) => list.iter().all(is_thinking_or_blank_block),
        serde_json::Value::Null => true,
        other => is_thinking_or_blank_block(other),
    }
}

fn strip_thinking_only_replay(response: &mut ModelResponse) {
    response.replay.retain(|envelope| !is_thinking_only_replay(&envelope.items));
    if response.server_blocks.iter().all(is_thinking_or_blank_block) {
        response.server_blocks.clear();
    }
}

/// What a failed attempt showed its owner, and what of it the owner keeps or may withdraw.
struct Exposure {
    reasoning_only: bool,
    exposed: bool,
    kept: bool,
    retractable: bool,
    keep_shown: bool,
}

/// What the session's fallback chain did with a failure.
enum Route {
    /// No chain, or it kept the error as it was.
    Stay,
    /// The request goes to the next model.
    Switched,
    /// The error to surface instead (a chain that ran out names every model tried).
    Surface(Box<ProviderError>),
}

enum Recovery {
    Proceed(Box<ModelResponse>),
    /// Another attempt of the same logical send on the provider's own ladder, in the same round.
    Replay,
    /// Another attempt of the same logical send as the loop's own replay (the connection and recovery rows, withdrawn
    /// output, a cut tool call's arguments, the content-filter replay), in a new round.
    LoopReplay,
    /// The request itself changed (a dropped tool, repaired replay): the old send ended in its failure and the replay is
    /// a new logical send in a new round.
    Rebuilt,
    RetryRound,
}

/// One logical send as the provider's accounting sees it (`RequestOptions.send_group`): the id
/// rides on every attempt the decider replays, and the group must end exactly once. The guard
/// makes that structural: unless it was completed or settled, dropping it settles the group as
/// cancelled, so no exit path leaves a ledger row held open.
pub(crate) struct SendGroup {
    id: String,
    provider: Arc<dyn ProviderAdapter>,
    open: bool,
}

impl SendGroup {
    fn new(provider: Arc<dyn ProviderAdapter>) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Self { id: format!("send-{n}"), provider, open: true }
    }

    /// The send succeeded: the provider already wrote its row.
    fn complete(mut self) {
        self.open = false;
    }

    async fn settle(mut self, end: SendEnd) {
        self.open = false;
        self.provider.settle_send(&self.id, end).await;
    }
}

impl Drop for SendGroup {
    fn drop(&mut self) {
        if !self.open {
            return;
        }
        // Only a dropped future gets here (an explicit exit settled the group). What other sends wait
        // for is let go at once, with no runtime; the async settling runs on the runtime the run was on.
        self.provider.release_send(&self.id);
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let (provider, id) = (Arc::clone(&self.provider), std::mem::take(&mut self.id));
            runtime.spawn(async move { provider.settle_send(&id, SendEnd::Cancelled).await });
        }
    }
}

/// A provider whose run stays open across a tool batch, owned by the stream that handed the batch over (Cursor's agent
/// run): the turn keeps that stream until its next exchange, so the run outlives the tools and ends with the turn.
pub(crate) fn keeps_its_run(provider: &str) -> bool {
    provider.starts_with("cursor-")
}

/// An idle-window expiry of a stream that had started (`stallObserved`).
fn is_stall(error: &ProviderError) -> bool {
    error.timeout_phase == Some(mixdog_core_api::domain::provider::StreamTimeoutPhase::Idle) || error.code.as_deref() == Some("ESTREAMSTALL")
}

/// The facts that end a stream after it started: a transport that gave out, or a stall.
fn is_stream_cut(error: &ProviderError) -> bool {
    is_stall(error)
        || matches!(
            error.transport,
            Some(
                TransportFault::TruncatedStream
                    | TransportFault::Closed
                    | TransportFault::Reset
                    | TransportFault::Tls
                    | TransportFault::H2GoAway { .. }
                    | TransportFault::H2RstStream { .. }
                    | TransportFault::WsClose { .. }
                    | TransportFault::KeepaliveExpired { .. }
                    | TransportFault::Io { .. }
                    | TransportFault::CorruptBody
            )
        )
}

/// `isServerUnavailable`: an overload, or a transient failure that is a timeout or a 408/5xx the server answered. A
/// stall is not one, and neither is a 409/425.
fn server_unavailable(error: &ProviderError) -> bool {
    match error.kind {
        ErrorKind::Overloaded => true,
        ErrorKind::Transient if is_stall(error) => false,
        ErrorKind::Transient => match error.status {
            Some(status) => status == 408 || ((500..600).contains(&status) && status != 525 && status != 526),
            None => true,
        },
        _ => false,
    }
}

fn is_connect_fault(error: &ProviderError) -> bool {
    matches!(error.transport, Some(TransportFault::Connect { .. } | TransportFault::Dns))
}

/// The row that governs a failure first: the request or the stream row, a connect
/// failure included (the provider's own `withRetry` covers it before the loop's
/// outage ladder does, `golden/connect_errors.json`).
fn first_class(midstream: bool) -> RetryClass {
    if midstream { RetryClass::Midstream } else { RetryClass::Request }
}

/// Session-level replay once the provider rows are spent: after a connect failure,
/// or while the server stays unavailable. A transport fault is otherwise final, before the first byte or after the
/// headers alike (`golden/connect_errors.json`: `reset`, `cutRole`, `cutText`), except a provider whose stream ladder
/// leaves a spent cut unmarked ([`RetryPolicy::stream_cut_loop_replay`]), which hands it to the loop's transport row.
fn escalate(class: RetryClass, error: &ProviderError, policy: &RetryPolicy) -> Option<RetryClass> {
    if !matches!(class, RetryClass::Request | RetryClass::Midstream) {
        return None;
    }
    if is_connect_fault(error) {
        Some(RetryClass::Connection)
    } else if error.transport.is_some() {
        let replayed =
            policy.stream_cut_loop_replay && class == RetryClass::Midstream && !error.recovery_exhausted && !error.recovery_terminal && is_stream_cut(error);
        replayed.then_some(RetryClass::Transport)
    } else if server_unavailable(error) {
        Some(RetryClass::Recovery)
    } else {
        None
    }
}

/// Whether this failure is the overload the policy ends the send on (`stopAfterRepeated529`: consecutive overloads
/// reached `overloadFallbackAfter` with no fallback model).
fn repeated_overload_stop(policy: &RetryPolicy, state: &RetryState, error: &ProviderError) -> bool {
    policy.overload.stop_after_repeated
        && policy.overload.fallback_model.is_none()
        && (error.kind == ErrorKind::Overloaded || error.status == Some(529))
        && policy.overload.fallback_after.is_some_and(|after| state.consecutive_overloads() + 1 >= after)
}

/// The provider's retry policy for one request: `retry_529: false` stops an overload retrying, ahead of the overload fallback.
fn request_policy<'a>(provider: &'a dyn ProviderAdapter, model: &str, retry_529: bool) -> std::borrow::Cow<'a, RetryPolicy> {
    let policy = provider.retry_policy_for(model);
    if retry_529 {
        return std::borrow::Cow::Borrowed(policy);
    }
    let mut policy = policy.clone();
    policy.status.retry_529 = false;
    std::borrow::Cow::Owned(policy)
}

/// The one assembly of a send's request: [`wire_request`] with the reminder `tail`'s rules give for `provider` and
/// `model` (`provider` is the live route's when seated by a hop, `None` for the session's own; the reminder is also
/// returned, the turn keeps its text). The loop's sends and the request snapshot both build their request here.
pub fn assemble_request(
    provider: Option<&str>,
    model: &str,
    options: mixdog_core_api::domain::provider::RequestOptions,
    messages: Vec<mixdog_core_api::domain::provider::Message>,
    tail: Option<&dyn crate::env::TailReminder>,
    tools: Vec<mixdog_core_api::domain::provider::ToolDefinition>,
) -> (ModelRequest, Option<String>) {
    let reminder = tail.and_then(|t| t.route_text(provider, model));
    (wire_request(model, options, messages, reminder.as_deref(), tools), reminder)
}

/// The request the loop sends: the projected transcript, the tail reminder when the turn has one
/// (it rides on this request only), the tool definitions and the options. A side question rebuilds
/// the request of the session's next turn through the same function.
pub fn wire_request(
    model: &str,
    options: mixdog_core_api::domain::provider::RequestOptions,
    mut messages: Vec<mixdog_core_api::domain::provider::Message>,
    tail_reminder: Option<&str>,
    tools: Vec<mixdog_core_api::domain::provider::ToolDefinition>,
) -> ModelRequest {
    if let Some(text) = tail_reminder {
        messages.push(tail_reminder_message(text));
    }
    ModelRequest { model: model.to_owned(), messages, tools, options }
}

pub(crate) fn tail_reminder_message(text: &str) -> mixdog_core_api::domain::provider::Message {
    let mut reminder = mixdog_core_api::domain::provider::Message::new(
        mixdog_core_api::domain::provider::Role::User,
        mixdog_core_api::domain::provider::Content::Text(text.to_owned().into()),
    );
    reminder.source = Some(mixdog_core_api::domain::provider::MessageSource::TailReminder);
    reminder
}

/// The messages of a sent request before its tail reminder (the last message when `wire_request` put one): the messages
/// [`without_tail_reminder`] keeps, without a copy.
pub fn kept_messages(request: &ModelRequest) -> &[mixdog_core_api::domain::provider::Message] {
    match request.messages.last() {
        Some(last) if last.source == Some(mixdog_core_api::domain::provider::MessageSource::TailReminder) => &request.messages[..request.messages.len() - 1],
        _ => &request.messages,
    }
}

/// The request as the side-question store keeps it (`captureSideQuestionRequest` takes the
/// messages before `sendWithRecovery` adds the reminder to its own copy): without the tail
/// reminder `wire_request` put last. A fork or a cache warm adds the reminder of its own moment.
pub fn without_tail_reminder(request: &ModelRequest) -> ModelRequest {
    let mut kept = request.clone();
    if kept.messages.last().is_some_and(|m| m.source == Some(mixdog_core_api::domain::provider::MessageSource::TailReminder)) {
        kept.messages.pop();
    }
    kept
}

/// `withTailReminder` over a kept request: its messages plus the reminder `text` (when the rules
/// give one) as the last, ephemeral message; the same message `wire_request` builds.
pub fn with_tail_reminder(request: &ModelRequest, text: Option<&str>) -> ModelRequest {
    let mut sent = request.clone();
    if let Some(text) = text {
        sent.messages.push(tail_reminder_message(text));
    }
    sent
}

impl Run {
    fn build_request(&mut self) -> ModelRequest {
        let mut options = self.config.options.clone();
        if let Some(transport) = &mut self.question_transport {
            options.transport_scope = transport.scope_for(&self.provider);
        }
        // One identity per send, shared by its attempts: the run's options would hand every send of the run the same one.
        options.send_identity = self.send_identity.clone();
        options.send_identity.turn_cancel = Some(self.provider_turn.token().clone());
        options.provider_state = self.provider_state.clone();
        options.may_end_empty = self.no_tool.notice_turn.is_some();
        let provider = Arc::clone(&self.provider);
        options.send_group = Some(self.send_group.get_or_insert_with(|| SendGroup::new(provider)).id.clone());
        // The output-limit escalation is one-shot: this attempt alone carries it.
        options.max_output_tokens_override = self.max_output_override.take().or(options.max_output_tokens_override);
        // A failed reduction's leave is the request it was decided for: this one, and no later one.
        options.tail_unreduced = self.config.options.tail_unreduced.take();
        options.front_held = self.env.mcp.is_some() && !self.front_renewed;
        if let Some(wiring) = &self.config.effort {
            options.effort_projection = wiring.carried(&self.messages);
        }
        let messages = if self.unprojected { self.messages.iter().map(AgentMessage::wire).collect() } else { crate::project::project_for_wire(&self.messages) };
        let messages = self.with_image_choices(messages);
        // The tail reminder rides on this request only; the assistant turn it
        // produces keeps its text.
        let (request, reminder) =
            assemble_request(self.route_provider.as_deref(), &self.model, options, messages, self.env.tail.as_deref(), self.request_tools());
        self.last_reminder = reminder;
        request
    }

    /// `messages` as the session's image choices project them: an image the person chose to continue without is left out, a
    /// replaced one is the file chosen, and a new context starts where it was started. The transcript (`self.messages`) is not
    /// touched, so the choice survives restart, forks and every later turn, and can be undone. A history the choices cannot
    /// project into a request the wire can represent, or choices that cannot be read, leave the projection undone and the send
    /// is refused before anything goes out ([`Self::image_choices_refusal`]).
    fn with_image_choices(&mut self, messages: Vec<Message>) -> Vec<Message> {
        self.image_choices_refusal = None;
        let Some(load) = self.config.image_overlay.clone() else { return messages };
        // Every message is sent under the id its image choices are kept by ([`stable_message_id`]), so a refusal names an image
        // by the same id a later choice is saved under.
        let mut messages = messages;
        for (index, message) in messages.iter_mut().enumerate() {
            message.message_id.get_or_insert_with(|| stable_message_id(None, index));
        }
        let overlay = match load() {
            Ok(overlay) => overlay,
            Err(_) => {
                self.image_choices_refusal = Some(
                    "Nothing was sent. The image choices saved for this conversation could not be read. Start again from your last message, leaving out the earlier conversation, to make them again."
                        .to_owned(),
                );
                return messages;
            }
        };
        if overlay.is_empty() {
            return messages;
        }
        let mut ids: Vec<String> = messages.iter().map(|m| m.message_id.clone().expect("stamped above")).collect();
        let mut projected = messages.clone();
        match overlay.apply(&mut ids, &mut projected) {
            Ok(()) => projected,
            Err(_) => {
                self.image_choices_refusal = Some(
                    "Nothing was sent. Leaving out the images you chose would leave an instruction message with nothing in it. Put one of them back and try again."
                        .to_owned(),
                );
                messages
            }
        }
    }

    /// Sends the transcript, recovering from failures. The returned response
    /// is whole; a retry never leaks a dead attempt's output.
    pub(crate) async fn send_provider_request(&mut self) -> Result<SendResult, AgentError> {
        let result = self.send_attempts().await;
        // sideQuestion.settle(response) on a proceed, discard() on anything else.
        if let Some(ticket) = self.side_ticket.take() {
            match &result {
                Ok(SendResult::Proceed(response)) => ticket.settle(response),
                _ => ticket.discard(),
            }
        }
        // Whatever left the group open ended without a success: a surfaced failure (a recovered
        // partial, a route switch, an error), or the user's abort. Settled before any other send.
        let end = match &result {
            Err(AgentError::Aborted | AgentError::Admission(_)) => SendEnd::Cancelled,
            _ => SendEnd::Surfaced,
        };
        if let Some(group) = self.send_group.take() {
            group.settle(end).await;
        }
        result
    }

    /// `session=… turn=… send=… attempt=…`: whose line of the turn's trace this is.
    pub(crate) fn trace_identity(&self) -> String {
        format!("session={} turn={} send={} attempt={}", self.config.thread_id.as_str(), self.config.turn_id.as_str(), self.sends, self.exchanges)
    }

    /// One line of the turn's trace in the daemon log, so one turn's wait can be followed through its sends and attempts.
    pub(crate) fn trace(&self, phase: &str, detail: std::fmt::Arguments<'_>) {
        mixdog_rt::turn_trace!("[turn] {} phase={phase} {detail}", self.trace_identity());
    }

    /// A failed exchange already left its executor lease suspended. Do not reacquire it for the sleep.
    async fn retry_wait(&self, delay: std::time::Duration) -> Result<(), AgentError> {
        or_cancelled(&self.cancel, self.env.waiter.wait(delay)).await.ok_or(AgentError::Aborted)
    }

    /// A retry of this send was scheduled on the ladder `state` now stands at. Every ladder's retries count against one outage
    /// clock, started by the send's first scheduled retry and ended with the send; the status payload says when the retry runs
    /// (`retryAt`), since when the send has been failing, and whether the failure came after output the user saw (a replay
    /// that withdrew it) or before any; the turn's trace gets the same.
    fn scheduled(&mut self, payload: &mut serde_json::Value, state: &RetryState, delay: std::time::Duration, reason: &str, replay_safe: bool) {
        let now = self.env.clock.now_ms();
        let since = *self.outage_since_ms.get_or_insert(now);
        if let Some(object) = payload.as_object_mut() {
            object.insert("outageStartedAt".into(), serde_json::json!(since));
            object.insert("afterOutput".into(), serde_json::json!(!replay_safe));
        }
        let delay_ms = i64::try_from(delay.as_millis()).unwrap_or(i64::MAX);
        self.trace(
            "retry-scheduled",
            format_args!(
                "ladder={:?} retries={} delay_ms={delay_ms} retry_at={} reason={reason} after_output={} outage_ms={}",
                state.class(),
                state.count(None).retries,
                now.saturating_add(delay_ms),
                !replay_safe,
                now - since
            ),
        );
    }

    async fn send_attempts(&mut self) -> Result<SendResult, AgentError> {
        self.sends += 1;
        self.exchanges = 0;
        self.outage_since_ms = None;
        self.request_started_ms = self.env.clock.now_ms();
        self.send_started_ms = self.request_started_ms;
        self.send_identity = Default::default();
        self.reissue = None;
        self.emit(RunEvent::ProviderSendStarted);
        // A new logical request: nothing the previous one owned is current.
        self.emit(RunEvent::SubmissionStarted { id: mixdog_core_api::domain::provider::next_submission_id() });
        self.mark_unsaved = true;
        loop {
            self.throw_if_aborted()?;
            // Calls a dead attempt started are dropped with it.
            self.env.observer.local_wait(Some("preparing"));
            self.drop_eager();
            self.served_model = None;
            let request = Arc::new(self.build_request());
            if let Some(message) = self.image_choices_refusal.take() {
                let mut error = ProviderError::new(ErrorKind::InvalidRequest, DeliveryState::NotSent);
                error.message = message;
                return Err(AgentError::Provider(Box::new(error)));
            }
            self.prepare_prefix_guard(&request)?;
            // A restarted process compares its first request with the last prefix fingerprint the record kept.
            mixdog_ai::providers::anthropic::prefix_trace::seed(self.config.thread_id.as_str(), self.carry.cache.prefix_baseline.as_ref());
            self.last_request = Some(request.clone());
            if self.side_ticket.is_none()
                && let Some(tap) = &self.env.side
            {
                self.side_ticket = Some(tap.begin_shared(&request));
            }
            if let Some(begin) = &self.config.request_begin {
                begin();
            }
            self.exchanges += 1;
            let failure = match mixdog_rt::node_log::provider_work(self.trace_identity(), "preparing", self.attempt_once_boxed(request)).await? {
                Ok(response) => {
                    // A completed send ends the outage the budgets covered.
                    self.retry = RetryStates::new(&self.model);
                    self.settle_prefix(&response);
                    // The re-issue of a spent ladder answered: the provider's line (`recoverCompatNonStreaming`).
                    if let Some(Reissue { ran: true, ladder_failure: Some(failure), .. }) = self.reissue.take()
                        && let Some(line) = self.provider.recovery_line(&self.model, &failure)
                    {
                        mixdog_rt::node_stderr!("{line}");
                    }
                    if let Some(group) = self.send_group.take() {
                        group.complete();
                    }
                    return Ok(SendResult::Proceed(Box::new(response)));
                }
                Err(failure) => failure,
            };
            if let Some(refusal) = failure.error.tail_refusal {
                use mixdog_core_api::domain::cache_tail::{Claimed, TailRefusal};
                if let Some(ticket) = self.side_ticket.take() {
                    ticket.discard();
                }
                if refusal == TailRefusal::AccountMoved {
                    self.renew_front().await?;
                    self.readmitting = true;
                    continue;
                }
                let Some(gate) = self.config.options.tail_gate.clone() else { return Err(AgentError::Provider(Box::new(failure.error))) };
                let wait = match refusal {
                    TailRefusal::Rebuild(cold) => match gate.claim(cold) {
                        Claimed::Owner(lease) => {
                            // A failed reduction hands back the leave of this request, which the next build carries.
                            self.config.options.tail_unreduced = self.cold_pass(lease).await?;
                            if self.inject_compaction_limit_model_notice().await? {
                                self.model_notice_injected_this_iteration = true;
                                self.config.options.tail_unreduced = None;
                                self.until_saved().await?;
                            }
                            None
                        }
                        Claimed::Wait(ticket) => Some(ticket),
                        Claimed::Stale => None,
                    },
                    // Another caller owns the rewrite of this history: its outcome decides this attempt too.
                    TailRefusal::Wait(ticket) => Some(ticket),
                    TailRefusal::Stale => {
                        let Some(history) = self.config.history.clone() else { return Err(AgentError::Provider(Box::new(failure.error))) };
                        let reloaded = or_cancelled(&self.cancel, history.reload()).await.ok_or(AgentError::Aborted)?;
                        match reloaded {
                            Ok((conversation, generation)) if Some(generation) != self.config.options.tail_generation => {
                                self.adopt_reloaded(conversation, generation);
                                // A compaction made outside this run: its fold is taken with the rewritten transcript too.
                                self.fold_compacted().await?;
                            }
                            _ => return Err(AgentError::Provider(Box::new(failure.error))),
                        }
                        None
                    }
                    // Only optional attempts are skipped; a turn's is never. An owner on another host that could not be
                    // reached judged nothing, and nothing was sent: the failure is the turn's.
                    TailRefusal::Skip(_) | TailRefusal::Unjudged | TailRefusal::AccountMoved => return Err(AgentError::Provider(Box::new(failure.error))),
                };
                if let Some(ticket) = wait
                    && or_cancelled(&self.cancel, gate.0.wait_for(ticket)).await.is_none()
                {
                    return Err(AgentError::Aborted);
                }
                self.readmitting = true;
                continue;
            }
            self.attempt_kept_units = 0;
            let recovery = mixdog_rt::node_log::provider_work(self.trace_identity(), "recovering", self.recover_boxed(*failure)).await?;
            if !matches!(recovery, Recovery::Proceed(_)) {
                self.emit(RunEvent::AttemptDiscarded { kept_units: self.attempt_kept_units });
            }
            match recovery {
                Recovery::Proceed(response) => {
                    // The send returned its (recovered) turn to the loop: the budgets and the overload count belong to
                    // this logical send and end with it, as with a completed one.
                    self.retry = RetryStates::new(&self.model);
                    self.settle_prefix(&response);
                    return Ok(SendResult::Proceed(response));
                }
                Recovery::Replay => continue,
                Recovery::LoopReplay => {
                    self.begin_replay_round();
                    continue;
                }
                Recovery::Rebuilt => {
                    if let Some(group) = self.send_group.take() {
                        group.settle(SendEnd::Surfaced).await;
                    }
                    self.begin_replay_round();
                    continue;
                }
                Recovery::RetryRound => return Ok(SendResult::RetryRound),
            }
        }
    }

    /// A replay run as a new round restarts the `loop` row's marks after the failed round's wait and notice, so the
    /// row of the send that settles times that round alone. `request_started_ms`, which the usage and cache figures read,
    /// is left as it is.
    fn begin_replay_round(&mut self) {
        let now = self.env.clock.now_ms();
        self.iteration_started_ms = now;
        self.send_started_ms = now;
    }

    /// `projectProviderRequest`'s prefix guard: the request's fingerprint against the one the session last settled on; a
    /// break is traced once per turn (`cacheBreakTracer`), and an unexpected one refuses the send as Node's guard throws
    /// (`ProviderPrefixMutationError`, traced first). The tail reminder rides the request alone and is not part of it.
    fn prepare_prefix_guard(&mut self, request: &ModelRequest) -> Result<(), AgentError> {
        let messages = match request.messages.split_last() {
            Some((last, rest)) if last.source == Some(mixdog_core_api::domain::provider::MessageSource::TailReminder) => rest,
            _ => &request.messages[..],
        };
        let provider = self.provider.id().as_str().to_owned();
        if self.prefix_guard_cache.is_empty()
            && let Some(prev) = self.carry.prefix_guard.as_ref()
        {
            self.prefix_guard_cache.seed_from_settled(prev);
        }
        let next = crate::prefix_guard::snapshot_with_cache(
            &mut self.prefix_guard_cache,
            messages,
            &request.tools,
            &request.options.hosted_tools,
            &provider,
            &self.model,
        );
        let intent = self.cache_break_intent.clone();
        let options = crate::prefix_guard::GuardOptions { provider: &provider, model: &self.model, intent: intent.as_deref(), mutation_source: None };
        let mut refused = None;
        if let Some(details) = crate::prefix_guard::compare(self.carry.prefix_guard.as_ref(), &next, &options) {
            if details.get("classification").and_then(serde_json::Value::as_str) == Some("unexpected") {
                refused = Some(match details.get("reason").and_then(serde_json::Value::as_str) {
                    Some("history_shrink") => "provider message history shrank outside compaction",
                    _ => "provider message prefix changed outside compaction",
                });
            }
            if self.cache_break_keys.insert(crate::prefix_guard::trace_key(&details)) {
                let mut record = serde_json::Map::new();
                record.insert("sessionId".into(), serde_json::json!(self.config.thread_id.as_str()));
                record.insert("iteration".into(), serde_json::json!(self.iterations + 1));
                record.insert("intentionalTransition".into(), intent.map_or(serde_json::Value::Null, serde_json::Value::String));
                record.extend(details);
                self.keep_prefix_event(&record);
                if let Some(log) = &self.env.failures {
                    log.cache_break(record);
                }
            }
        }
        if let Some(message) = refused {
            return Err(AgentError::PrefixMutation(message.to_owned()));
        }
        self.guard_candidate = Some(next);
        Ok(())
    }

    /// A break the prefix guard found is kept on the session record (`providerPrefixEvents`, the first of a turn, and the
    /// session's running total) and written to the core's log: the cache-break trace is off in a shipped build, and these
    /// are what the user's records are counted from afterwards.
    fn keep_prefix_event(&mut self, record: &serde_json::Map<String, serde_json::Value>) {
        const KEPT: usize = 32;
        let mut event = record.clone();
        event.shift_remove("sessionId");
        event.insert("at".into(), serde_json::json!(self.env.clock.now_ms()));
        tracing::warn!("[prefix-guard] session={} {}", self.config.thread_id.as_str(), serde_json::Value::Object(event.clone()));
        self.carry.guard_event_total += 1;
        if self.carry.guard_events.len() < KEPT {
            self.carry.guard_events.push(serde_json::Value::Object(event));
        }
    }

    /// `settleSendResult` for a completed send: the request becomes the session's prefix baseline, the usage-based cache
    /// miss check runs (`traceActualCacheMiss`), and the one-shot intent is spent.
    fn settle_prefix(&mut self, response: &ModelResponse) {
        let had_previous_guard = self.carry.prefix_guard.is_some();
        self.carry.prefix_guard = self.guard_candidate.take();
        if let Some(guard) = self.carry.prefix_guard.as_mut() {
            guard.settled_cache = self.prefix_guard_cache.remember_settled();
        }
        self.trace_actual_cache_miss(response, had_previous_guard);
        self.cache_break_intent = None;
    }

    fn trace_actual_cache_miss(&mut self, response: &ModelResponse, had_previous_guard: bool) {
        use crate::cache_observation::{self, Request};
        use mixdog_core_api::domain::cache_tail::Counters;

        let provider = self.provider.id().as_str().to_owned();
        let cache = &mut self.carry.cache;
        if !cache_observation::is_anthropic(&provider) {
            cache.changed |= cache.observation.take().is_some();
            return;
        }
        let usage = &response.usage;
        let counters = Counters::of_usage(usage);
        let sent_on = self.send_identity.account();
        let account = response
            .account_routing
            .as_ref()
            .filter(|routing| routing.provider == provider)
            .map(|routing| routing.account_id.as_str())
            .or_else(|| sent_on.as_ref().map(|sent| sent.account.as_str()));
        let pinned_wire = self.last_request.as_ref().and_then(|request| request.options.wire_pin.as_ref()).map(|pin| pin.wire.as_str());
        let wire = match self.send_identity.wire() {
            Some(wire) => wire,
            None => pinned_wire.unwrap_or("messages"),
        };
        let thread = self.config.thread_id.as_str();
        let fingerprint = mixdog_ai::providers::anthropic::prefix_trace::latest_persistable(thread);
        let dispatch = self.cache_dispatches.latest();
        let request = Request {
            dispatched_at: dispatch.as_ref().map_or(self.cache_attempt_started_ms, |dispatch| dispatch.at),
            ttl_ms: dispatch.as_ref().map(|dispatch| dispatch.ttl_ms).or(cache.messages_ttl_ms),
            wire,
            serving_model: if response.model.is_empty() { &self.model } else { &response.model },
            account,
            admitted_route: dispatch.as_ref().map(|dispatch| dispatch.route.as_str()),
            changed_intentionally: self.cache_break_intent.is_some(),
            prefix: self.carry.prefix_guard.as_ref(),
            wire_prefix: fingerprint.as_ref(),
        };
        // Always on, unlike the trace below: the daemon log names what changed when a warm prefix came back cold.
        let served = mixdog_ai::providers::anthropic::prefix_trace::Served {
            at_ms: request.dispatched_at,
            read: counters.read,
            written: counters.created,
            account,
            wire,
            expected_change: request.changed_intentionally,
        };
        if let Some(summary) = mixdog_ai::providers::anthropic::prefix_trace::settle(thread, &self.send_identity, served) {
            mixdog_rt::node_stderr!("[cache-miss] session={thread} provider={provider} model={} {summary}", self.model);
        }
        let had_observation = cache.observation.is_some();
        let miss = cache_observation::settle(&mut cache.observation, request, counters);
        cache.changed |= had_observation && cache.observation.is_none();
        if let Some(miss) = miss
            && let Some(log) = &self.env.failures
        {
            let mut record = serde_json::Map::new();
            record.insert("sessionId".into(), serde_json::json!(thread));
            record.insert("iteration".into(), serde_json::json!(self.iterations + 1));
            record.insert("classification".into(), serde_json::json!("unexpected"));
            record.insert("reason".into(), serde_json::json!("actual_cache_miss"));
            record.insert("source".into(), serde_json::json!("provider_usage"));
            record.insert("provider".into(), serde_json::json!(provider));
            record.insert("model".into(), serde_json::json!(self.model));
            record.insert("actualCacheMiss".into(), serde_json::json!(true));
            record.insert("cachedTokens".into(), serde_json::json!(miss.read));
            if cache_observation::has_prompt(usage)
                && let Some(written) = counters.created
            {
                record.insert("promptTokens".into(), serde_json::json!(usage.input_tokens.saturating_add(miss.read).saturating_add(written)));
            }
            record.insert("previousCachedPrefixTokens".into(), serde_json::json!(miss.previous_prefix));
            record.insert("idleMs".into(), serde_json::json!(miss.idle_ms));
            record.insert("missingPrefixGuardBaseline".into(), serde_json::json!(!had_previous_guard));
            // These wire details compare adjacent requests, not necessarily the last measured observation.
            if let Some(changes) = mixdog_ai::providers::anthropic::prefix_trace::changes(thread) {
                record.extend(changes);
            }
            log.cache_break(record);
        }
        if let (Some(read), Some(written)) = (counters.read, counters.created) {
            cache.cached_prefix_tokens = Some(read.saturating_add(written) as f64);
            cache.changed = true;
            if let Some(fingerprint) = fingerprint {
                cache.prefix_baseline = Some(fingerprint);
            }
        }
    }

    #[inline(never)]
    #[allow(clippy::type_complexity, reason = "the boxed attempt future keeps the send loop's own future small")]
    fn attempt_once_boxed(
        &mut self,
        request: Arc<ModelRequest>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Result<ModelResponse, Box<Failure>>, AgentError>> + Send + '_>> {
        Box::pin(self.attempt_once(request))
    }

    #[inline(never)]
    fn recover_boxed(&mut self, failure: Failure) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Recovery, AgentError>> + Send + '_>> {
        Box::pin(self.recover(failure))
    }

    #[inline(never)]
    #[allow(clippy::type_complexity, reason = "the boxed exchange future keeps the caller's own future small")]
    fn exchange_boxed(
        &mut self,
        request: Arc<ModelRequest>,
        builder: ResponseBuilder,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Result<ModelResponse, Box<Failure>>, AgentError>> + Send + '_>> {
        Box::pin(self.exchange(request, builder))
    }

    /// Exactly one attempt: admission, the stream, its fold.
    /// The provider request is I/O: an agent job's slot goes back to the pool for its length.
    async fn attempt_once(&mut self, request: Arc<ModelRequest>) -> Result<Result<ModelResponse, Box<Failure>>, AgentError> {
        let epoch = self.call_epoch();
        let builder = ResponseBuilder::new(&self.model, ToolCallIds::new(&self.messages).in_session(epoch)).asked_of(self.provider.id().as_str(), &self.model);
        let request = match self.prepare_request(request).await? {
            Ok(request) => request,
            Err(error) => return Ok(fail(*error, builder, false, Shown::default())),
        };
        // The mark of this send, written while the request was built, is stored before the request leaves.
        if std::mem::take(&mut self.mark_unsaved) {
            or_cancelled(&self.cancel, self.env.sink.drafted()).await.ok_or(AgentError::Aborted)?;
        }
        let Some(slot) = self.config.slot.clone() else { return self.exchange_boxed(request, builder).await };
        let mut settled = None;
        let turn = self.config.signal.clone().unwrap_or_else(|| crate::cancel::Cancel::from_token(&self.cancel));
        let observer = self.env.observer.clone();
        let queued = std::sync::atomic::AtomicBool::new(false);
        let label = self.trace_identity();
        let waiting = || {
            queued.store(true, std::sync::atomic::Ordering::Relaxed);
            observer.local_wait(Some("resource_wait"));
            mixdog_rt::turn_trace!("[turn] {label} phase=executor-capacity-queued");
        };
        let yielded = slot
            .run_yielded_reporting(
                Box::pin(async {
                    let result = self.exchange(request, builder).await;
                    let ok = matches!(result, Ok(Ok(_)));
                    settled = Some(result);
                    ok
                }),
                Some(&turn),
                &waiting,
            )
            .await;
        if queued.into_inner() {
            observer.local_wait(None);
            self.trace(if yielded.is_ok() { "executor-capacity-granted" } else { "executor-capacity-cancelled" }, format_args!(""));
        }
        match yielded {
            Ok(()) => settled.expect("the request ran"),
            Err(reason) => Err(AgentError::Admission(reason)),
        }
    }

    /// The request as every attempt sends it: stored text attachments become their text (the saved messages keep the
    /// reference), and a text-only route degrades and checks it.
    async fn prepare_request(&mut self, request: Arc<ModelRequest>) -> Result<Result<Arc<ModelRequest>, Box<ProviderError>>, AgentError> {
        let mut unread = Vec::new();
        let request = match self.config.attachments.clone() {
            Some(resolver) => {
                let mut built = (*request).clone();
                let messages = std::mem::take(&mut built.messages);
                let resolved =
                    or_cancelled(&self.cancel, crate::attachments::resolve_text_attachments(messages, resolver.as_ref())).await.ok_or(AgentError::Aborted)?;
                let resolved = match resolved {
                    // A text-only route reads and lowers its stored files itself.
                    Ok(messages) if self.config.text_only.is_none() => {
                        // The engine this request goes to says what it takes as a document (a gateway's Messages
                        // engine differs from its Chat wire).
                        let support = self.provider.media_support(&request).await;
                        let resolved = or_cancelled(
                            &self.cancel,
                            crate::attachments::resolve_media_attachments(messages, resolver.as_ref(), support.native_pdf, &mut unread),
                        )
                        .await
                        .ok_or(AgentError::Aborted)?;
                        // `preparePdfTextForProvider`, and the text of an Office file, for every provider.
                        match (resolved, self.config.file_text.clone()) {
                            (Ok(messages), Some(media)) => {
                                let prepared = or_cancelled(&self.cancel, media.prepare_for_route(messages, support)).await.ok_or(AgentError::Aborted)?;
                                unread.extend(media.take_unread());
                                prepared
                            }
                            (resolved, _) => resolved,
                        }
                    }
                    other => other,
                };
                match resolved {
                    Ok(messages) => {
                        built.messages = messages;
                        Arc::new(built)
                    }
                    Err(error) => return Ok(Err(error)),
                }
            }
            None => request,
        };
        let request = match self.config.text_only.clone() {
            Some(text_only) => {
                let built = (*request).clone();
                let prepared = or_cancelled(&self.cancel, crate::text_only::prepare_text_only_request(&text_only, built)).await.ok_or(AgentError::Aborted)?;
                unread.extend(text_only.media.take_unread());
                match prepared {
                    Ok(done) => Arc::new(done),
                    Err(error) => return Ok(Err(error)),
                }
            }
            None => request,
        };
        self.tell_unread(unread);
        Ok(Ok(request))
    }

    /// The provider's own `requesting` stages (`onStageChange`): those it raises before a send's first attempt and
    /// before every attempt, here; those it raises from inside the attempt, once the attempt is over.
    fn show_attempt_stages(&mut self, stages: &mixdog_core_api::domain::provider::SendStages) {
        let first_attempt = self.retry.get(RetryClass::Request).count(None).retries == 0 && self.retry.get(RetryClass::Midstream).count(None).retries == 0;
        if !std::mem::take(&mut self.readmitting) {
            if first_attempt {
                for _ in 0..stages.preparing {
                    self.emit(RunEvent::Stage(Stage::Requesting));
                }
            }
            if stages.each_attempt {
                self.emit(RunEvent::Stage(Stage::Requesting));
            }
        }
        if stages.model_thinking {
            self.emit(RunEvent::Stage(Stage::ModelThinking));
        }
    }

    /// The attempt's request going out, told to the observer with the effort it carries: the route's projection over the
    /// transcript when the run has effort wiring, the request's own otherwise.
    async fn start_attempt(
        &self,
        provider: &dyn ProviderAdapter,
        request: Arc<ModelRequest>,
        reissued: bool,
    ) -> Result<Box<dyn mixdog_core_api::domain::provider::ModelStream>, ProviderError> {
        let wiring = self.config.effort.as_ref();
        let projection = wiring.and_then(|wiring| wiring.route.project(&self.messages));
        let effort = if wiring.is_some() {
            projection.as_ref().map(|p| p.updates.last_key_value().map_or(p.initial_effort.as_str(), |(_, e)| e.as_str()))
        } else {
            request.options.effort_projection.as_ref().map(|p| p.updates.last_key_value().map_or(p.initial_effort.as_str(), |(_, e)| e.as_str()))
        };
        self.env.observer.request_started(provider.id().as_str(), &request, effort.or(request.options.effort.as_deref()));
        match wiring {
            // The provider's re-issue carries the same projection as a normal attempt.
            _ if reissued => {
                let mut request = Arc::unwrap_or_clone(request);
                if wiring.is_some() {
                    request.options.effort_projection = projection.map(Into::into);
                }
                provider.recover_spent(Arc::new(request)).await
            }
            Some(wiring) => wiring.adapter.attempt_with(request, projection).await,
            None => provider.attempt(request).await,
        }
    }

    /// The provider request and the fold of its stream.
    async fn exchange(&mut self, request: Arc<ModelRequest>, mut builder: ResponseBuilder) -> Result<Result<ModelResponse, Box<Failure>>, AgentError> {
        let provider = Arc::clone(&self.provider);
        self.trace("request-prepared", format_args!("provider={} model={} messages={}", provider.id().as_str(), self.model, request.messages.len()));
        let stages = provider.send_stages_of(&request);
        self.show_attempt_stages(&stages);
        let reissued = self.reissue.as_mut().is_some_and(|reissue| {
            reissue.ran = std::mem::take(&mut reissue.pending);
            reissue.ran
        });
        let identity = request.options.send_identity.clone();
        self.cache_attempt_started_ms = self.env.clock.now_ms();
        self.cache_dispatches = Default::default();
        let request = if crate::cache_observation::is_anthropic(provider.id().as_str())
            && let Some(gate) = request.options.tail_gate.clone()
        {
            let mut request = Arc::unwrap_or_clone(request);
            request.options.tail_gate = Some(self.cache_dispatches.observe(gate));
            Arc::new(request)
        } else {
            request
        };
        // This exchange is a submission of its own, for a provider outside the driver as for one inside it: the run's record of
        // an earlier submission's attempt stops being current before any provider work begins.
        self.emit(RunEvent::SubmissionStarted { id: identity.begin_submission() });
        let deliver = |stage: &'static str, payload: Option<serde_json::Value>| self.deliver_raised(stage, payload);
        let send = self.start_attempt(provider.as_ref(), request, reissued);
        let attempt = identity.deliver_stages(or_cancelled(&self.cancel, send), deliver).await;
        // The attempt continued the waiting run or left it: the turn holds it no longer.
        *self.open_run.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        let mut stream = match attempt {
            None => return Err(AgentError::Aborted),
            Some(Err(error)) => {
                identity.observe(mixdog_core_api::domain::provider::Boundary::AttemptFailed);
                identity.deliver_pending(|stage, payload| self.deliver_raised(stage, payload));
                self.show_notices(&error);
                return Ok(fail(error, builder, false, Shown::default()));
            }
            Some(Ok(stream)) => stream,
        };
        self.emit(RunEvent::Stage(Stage::Streaming));
        let mut shown = Shown::default();
        let mut cards = StreamCards {
            ids: ToolCallIds::new(&self.messages).in_session(self.call_epoch()),
            in_flight: Vec::new(),
            observed: Vec::new(),
            done_ids: std::collections::HashSet::new(),
        };
        let gate = WireGate::arm(&self.settle_gate, &mut *stream);
        let mut streamed_step = crate::batch::StepCalls::default();
        let steer = self.env.steer.clone();
        let mut send_now = std::pin::pin!(steer.wait_for_send_now());
        let preemptible = provider.id().as_str() == mixdog_ai::providers::antigravity_cli::PROVIDER_ID;
        let turn_cancel = self.cancel.clone();
        loop {
            let watch = preemptible && !builder.completed() && builder.so_far().tool_calls.is_empty();
            let mut pending = std::pin::pin!(async {
                if !watch {
                    return stream.next().await;
                }
                tokio::select! {
                    biased;
                    () = turn_cancel.cancelled() => None,
                    () = &mut send_now => None,
                    next = stream.next() => next,
                }
            });
            // The stages an open stream raises (a WebSocket resume's retry) are delivered with each poll that raised them,
            // as an attempt's are.
            let ready = std::future::poll_fn(|cx| {
                let polled = std::future::Future::poll(pending.as_mut(), cx);
                identity.deliver_pending(|stage, payload| self.deliver_raised(stage, payload));
                std::task::Poll::Ready(polled)
            })
            .await;
            let next = match ready {
                std::task::Poll::Ready(next) => next,
                std::task::Poll::Pending => {
                    gate.open_while_waiting(builder.completed());
                    let next = identity
                        .deliver_stages(or_cancelled(&self.cancel, pending), |stage, payload| self.deliver_raised(stage, payload))
                        .await
                        .ok_or(AgentError::Aborted)?;
                    gate.close();
                    next
                }
            };
            if watch && self.cancel.is_cancelled() {
                gate.close();
                return Err(AgentError::Aborted);
            }
            let event = match next {
                None => break,
                Some(Err(error)) => {
                    identity.observe(mixdog_core_api::domain::provider::Boundary::AttemptFailed);
                    identity.deliver_pending(|stage, payload| self.deliver_raised(stage, payload));
                    self.show_notices(&error);
                    // The stream is issued anew by the retry: the provider's once-per-ladder `requesting` is raised again.
                    identity.reissue();
                    return Ok(fail(error, builder, true, shown));
                }
                Some(Ok(event)) => event,
            };
            if let StreamEvent::Usage(usage) = &event
                && usage.is_context_only()
            {
                self.env.observer.context_update(self.iterations, &self.model, usage.clone(), self.send_started_ms);
                continue;
            }
            // The boundaries the stream's events are: a whole protocol payload, and the first output among them. An adapter that
            // publishes its own has already moved the attempt; the same boundary is then a no-op.
            if is_protocol_payload(&event) {
                identity.observe(mixdog_core_api::domain::provider::Boundary::FirstProtocolPayload);
            }
            if is_semantic_output(&event) {
                identity.observe(mixdog_core_api::domain::provider::Boundary::FirstSemanticOutput);
            }
            identity.deliver_pending(|stage, payload| self.deliver_raised(stage, payload));
            self.show_stream_event(&event, &mut shown, &mut cards);
            let raw_done_id = match &event {
                StreamEvent::ToolCallDone(call) => Some(call.id.clone()),
                _ => None,
            };
            let is_returned_calls = matches!(&event, StreamEvent::ReturnedCalls(_));
            builder.push(event);
            if let Some(raw_id) = raw_done_id
                && self.observe_done_call(&raw_id, &builder, &mut cards, &mut streamed_step, &identity).await
            {
                shown.provisional_tool = true;
            }
            if is_returned_calls && self.observe_returned_calls(&builder, &mut cards) {
                shown.provisional_tool = true;
            }
        }
        if !builder.completed() {
            // A stream may only end with its terminal event.
            let mut error = ProviderError::transport(TransportFault::TruncatedStream, stream.delivery());
            error.exposure.text_emitted = shown.chars > 0;
            return Ok(fail(error, builder, true, shown));
        }
        self.last_streamed_chars = shown.chars;
        if keeps_its_run(provider.id().as_str()) {
            *self.open_run.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(stream);
        }
        Ok(Ok(builder.finish()))
    }

    /// What the owner is shown of one stream event, and what it changes of the run's provider state and route.
    fn show_stream_event(&mut self, event: &StreamEvent, shown: &mut Shown, cards: &mut StreamCards) {
        if let StreamEvent::ChunkProgress(kind) = event {
            self.emit(RunEvent::Chunk(*kind));
        }
        if let StreamEvent::Progress(kind) = event {
            self.emit(RunEvent::ToolStream(*kind));
        }
        if let StreamEvent::ItemStart { kind, .. } = event {
            self.emit(RunEvent::ItemStart(*kind));
        }
        match event {
            StreamEvent::TextDelta(text) => {
                shown.chars += mixdog_js::utf16_len(text);
                self.emit(RunEvent::TextDelta(text.clone()));
            }
            StreamEvent::ReasoningDelta(text) => {
                shown.reasoning = true;
                self.emit(RunEvent::ReasoningDelta(text.clone()));
            }
            // Thinking updates: shown, but no part of the turn's content, so they expose like reasoning, not like text.
            StreamEvent::ProgressDelta(text) => {
                shown.reasoning = true;
                self.emit(RunEvent::ProgressDelta(text.clone()));
            }
            StreamEvent::ThinkingTokens(tokens) => self.emit(RunEvent::ThinkingTokens(*tokens)),
            StreamEvent::Progress(mixdog_core_api::domain::provider::ProgressKind::Reasoning) => shown.reasoning_marked = true,
            // Informational only: never progress, never death.
            StreamEvent::ProviderKeepalive => {
                self.emit(RunEvent::Stage(Stage::WaitingOnProvider));
            }
            // The provider changed the session's state; later requests of
            // the turn (a replay included) carry it, and the host persists it.
            StreamEvent::ProviderState(state) => {
                self.provider_state = Some(state.clone());
                self.provider_state_changed = true;
            }
            StreamEvent::ServedModel(model) => {
                self.served_model = (!model.is_empty()).then(|| model.clone());
            }
            // `onStageChange('notice', { tone, message })`: shown in the transcript, nothing else.
            StreamEvent::Notice { message, warn, notice } => self.show_notice(message, *warn, notice.clone()),
            // The account pool's `onStageChange`, in the order the pool raised it.
            StreamEvent::AccountStage(stage) => self.emit(RunEvent::Stage(match stage {
                mixdog_core_api::domain::provider::AccountStage::Switching { message } => Stage::AccountSwitching { message: message.clone() },
                mixdog_core_api::domain::provider::AccountStage::Changed { provider, account_id, at } => {
                    Stage::AccountChanged { provider: provider.clone(), account_id: account_id.clone(), at: *at }
                }
            })),
            // `sendOnRoute`'s reroute: a session whose pin named this provider and model takes the new route; the
            // turn's later sends read it, and the host saves it with the carry.
            StreamEvent::WireRerouted(route) => {
                let new = mixdog_core_api::domain::provider::WirePin::from_route(route);
                if let (Some(pin), Some(new)) = (&self.config.options.wire_pin, new)
                    && pin.provider == new.provider
                    && pin.model == new.model
                {
                    self.config.options.wire_pin = Some(new);
                    self.carry.wire_route = Some(route.clone());
                }
            }
            StreamEvent::ToolCallStart { id, name } => {
                if let Some(provisional) = provisional_tool_call(&mut cards.ids, &mut cards.in_flight, id, name) {
                    shown.provisional_tool = true;
                    self.emit(RunEvent::ToolCallObserved { call: provisional, provisional: true, replaces: None });
                }
            }
            StreamEvent::ToolCallIdRenamed { from, to } => {
                record_in_flight_id_rename(&mut cards.in_flight, from, to);
            }
            StreamEvent::ToolCallArgsDelta { id, delta } => {
                if !delta.is_empty() {
                    self.emit(RunEvent::ToolArgsStreamed(mixdog_js::token_estimate::token_units(delta)));
                }
                if let Some((call_id, preview)) = record_in_flight_args_delta(&mut cards.in_flight, id, delta) {
                    self.emit(RunEvent::ToolCallArgsPreview { id: call_id, preview });
                }
            }
            _ => {}
        }
    }

    /// A streamed call whose arguments finished (`raw_id` as the provider named it): its card is shown final, and the call
    /// may start at once. Returns whether a card was shown.
    async fn observe_done_call(
        &mut self,
        raw_id: &str,
        builder: &ResponseBuilder,
        cards: &mut StreamCards,
        streamed_step: &mut crate::batch::StepCalls,
        identity: &mixdog_core_api::domain::provider::SendIdentity,
    ) -> bool {
        let Some(call) = builder.so_far().tool_calls.last().cloned() else { return false };
        let observed = sync_provisional_ids_on_done(&mut cards.ids, &mut cards.in_flight, raw_id, &call);
        if !observed.call.id.is_empty() {
            cards.done_ids.insert(observed.call.id.clone());
            cards.observed.push(ObservedToolCard {
                resolved_id: observed.call.id.clone(),
                name: observed.call.name.clone(),
                arguments: observed.call.arguments.clone(),
            });
        }
        if !call.id.is_empty() {
            self.streamed_ids.insert(call.id.clone());
        }
        self.emit(RunEvent::ToolCallObserved { call: observed.call, provisional: false, replaces: observed.replaces });
        let started_in = self.live_cwd();
        // Starting the call is this run's own work while the response stays unread: not the provider's silence.
        // Defer eager `computer` execution (direct or projected through `call_tool`) only when the provider
        // may resolve an alias/router to a different coordinate space and the served model is not yet known.
        let _local = identity.local_work();
        let streamed = &builder.so_far().tool_calls;
        let k = streamed.len() - 1;
        if streamed_step.len() + 1 == streamed.len() {
            self.push_step_call(streamed_step, &streamed[k]);
        } else {
            *streamed_step = self.step_calls(streamed);
        }
        let awaiting_served_space = streamed_step.projected_name(k) == Some("computer")
            && self.computer_coordinate_space.is_none()
            && self.served_model.is_none()
            && self.provider.served_model_may_change_coordinate_space(&self.model);
        if !awaiting_served_space {
            self.try_eager(&call, &started_in, streamed_step, k, crate::batch::Decided::default(), None).await;
        }
        true
    }

    /// The provider's final list of the response's calls: cards for the calls the stream never finished are shown final.
    /// Returns whether any card was shown.
    fn observe_returned_calls(&mut self, builder: &ResponseBuilder, cards: &mut StreamCards) -> bool {
        let final_calls = builder.so_far().tool_calls.clone();
        self.give_up_unlisted(&final_calls);
        let mut any = false;
        for observed in reconcile_returned_calls(&mut cards.in_flight, &mut cards.observed, &mut cards.done_ids, &final_calls) {
            if !observed.call.id.is_empty() {
                self.streamed_ids.insert(observed.call.id.clone());
            }
            any = true;
            self.emit(RunEvent::ToolCallObserved { call: observed.call, provisional: false, replaces: observed.replaces });
        }
        any
    }

    /// What the run shows of a stage the provider raised from inside its attempt or its stream. `requesting` is the request
    /// going out; `transport` the response's bytes arriving (health, never a stage); `notice` a transcript notice; and
    /// `reconnecting` a retry the provider ladders itself (a resumed WebSocket), which no verdict of the loop's decider
    /// shows because the loop never sees that failure.
    fn deliver_raised(&self, stage: &'static str, payload: Option<serde_json::Value>) {
        match (stage, payload) {
            ("preparing", _) => self.env.observer.local_wait(Some("preparing")),
            ("requesting", _) => self.emit(RunEvent::Stage(Stage::Requesting)),
            ("transport", _) => self.emit(RunEvent::Transport),
            ("boundary", Some(payload)) => {
                if let Some((submission, attempt, boundary)) = mixdog_core_api::domain::provider::decode_boundary(&payload) {
                    self.emit(RunEvent::Boundary { submission, attempt, boundary });
                }
            }
            ("notice", Some(payload)) => {
                if let Some(message) = payload.get("message").and_then(serde_json::Value::as_str) {
                    let notice = payload.get("code").and_then(serde_json::Value::as_str).map(|code| {
                        let mut structured = crate::env::NoticePayload::new(code);
                        if let Some(params) = payload.get("params").and_then(serde_json::Value::as_object) {
                            for (k, v) in params {
                                if let Some(val) = v.as_str() {
                                    structured = structured.param(k, val);
                                }
                            }
                        }
                        if let Some(detail) = payload.get("detail").and_then(serde_json::Value::as_str) {
                            structured = structured.detail(detail);
                        }
                        structured
                    });
                    if notice.as_ref().is_some_and(|notice| self.already_told(notice)) {
                        return;
                    }
                    self.show_notice(message, payload.get("tone").and_then(serde_json::Value::as_str) == Some("warn"), notice);
                }
            }
            ("reconnecting", Some(payload)) => {
                let number = |key: &str| payload.get(key).and_then(serde_json::Value::as_u64).unwrap_or(0);
                self.emit(RunEvent::Stage(Stage::Reconnecting {
                    attempt: u32::try_from(number("attempt")).unwrap_or(u32::MAX),
                    max: u32::try_from(number("max")).unwrap_or(u32::MAX),
                    delay: std::time::Duration::from_millis(number("waitMs")),
                    reason: mixdog_core_api::domain::retry::RetryReason::Other,
                    payload: Some(payload),
                }));
            }
            _ => {}
        }
    }

    /// Whether the session knows already that the model is not given what `notice` names. What a message being sent loses is
    /// told every time, and counts as told for the requests that send the message again as history.
    fn already_told(&self, notice: &crate::env::NoticePayload) -> bool {
        if notice.code != mixdog_ai::registry::egress::IMAGES_NOT_SENT {
            return false;
        }
        let param = |key: &str| notice.params.get(key).map_or("", String::as_str);
        let route = format!("{}/{}/{}", self.provider.id().as_str(), param("model"), param("reason"));
        let fresh = self.carry.told.first(param("kinds").split(',').map(|kind| format!("{route}/{kind}")));
        !fresh && param("scope") == "history"
    }

    /// Tells the user of the attached files the model gets no content of, each once.
    fn tell_unread(&self, unread: Vec<UnreadFile>) {
        for file in unread {
            if !self.carry.told.first([format!("unread/{}/{}", file.reason, file.name)]) {
                continue;
            }
            let why = match file.reason {
                UnreadFile::MISSING => "its stored copy is gone",
                UnreadFile::TIMEOUT => "reading it took too long",
                UnreadFile::CONVERSION if !file.detail.is_empty() => file.detail.as_str(),
                _ => "no text could be read from it",
            };
            let text = format!("The model was not given the content of {}: {}.", file.name, why.trim_end_matches('.'));
            let notice =
                crate::env::NoticePayload::new("attachment-not-read").param("file", &file.name).param("reason", file.reason).detail(file.detail.clone());
            self.show_notice(&text, true, Some(notice));
        }
    }

    fn show_notice(&self, message: &str, warn: bool, notice: Option<crate::env::NoticePayload>) {
        let tone = if warn { Tone::Warn } else { Tone::Info };
        let stage = match notice {
            Some(notice) => Stage::CodedNotice { message: message.to_owned(), tone, notice },
            None => Stage::Notice { message: message.to_owned(), tone },
        };
        self.emit(RunEvent::Stage(stage));
    }

    /// The notices a failed request raised before it failed (`ProviderError::notices`).
    fn show_notices(&self, error: &ProviderError) {
        for notice in &error.notices {
            self.show_notice(&notice.message, notice.warn, notice.notice.clone());
        }
    }

    /// The daemon log's line for an attempt that failed on its transport.
    fn log_attempt_error(&self, error: &ProviderError, midstream: bool, shown_chars: usize, reasoning_shown: bool) {
        if let Some(fault) = &error.transport {
            mixdog_rt::node_stderr!(
                "[attempt-error] session={} provider={} model={} phase={} code={} delivery={:?} fault={fault:?} connection={} text_emitted={} shown_chars={shown_chars} reasoning_shown={reasoning_shown} tool_input_cut={} tool_dispatched={}",
                self.config.thread_id.as_str(),
                self.provider.id().as_str(),
                self.model,
                if midstream { "stream" } else { "request" },
                error.code.as_deref().filter(|code| !code.is_empty()).unwrap_or("-"),
                error.delivery,
                error.connection.map_or_else(|| "-".to_owned(), |c| format!("{}/{}", c.protocol, c.id)),
                error.exposure.text_emitted,
                error.exposure.tool_input_cut,
                error.exposure.tool_dispatched,
            );
        }
    }

    fn exposure(&self, error: &ProviderError, partial: &ModelResponse, shown_chars: usize, reasoning_shown: bool) -> Exposure {
        // A provider's exposure flag also covers reasoning text; what the owner saw as text is `shown_chars`.
        let reasoning_only = shown_chars == 0 && reasoning_shown;
        let text_shown = shown_chars > 0 || (error.exposure.text_emitted && !reasoning_only);
        let exposed = text_shown || reasoning_shown;
        // What an owner that cannot withdraw keeps of the attempt: shown text with more than whitespace in it. Blank text,
        // progress and reasoning are shown and kept by no one: the attempt is settled for display and replayed.
        let kept = text_shown && partial.has_content();
        // Withdrawing shown text makes a replay safe; it is asked only once a
        // replay is decided. A dispatched tool call can never be replayed.
        let retractable = exposed && !error.exposure.tool_dispatched && self.eager.is_empty() && partial.tool_calls.is_empty();
        // With no reset channel, shown output is never withdrawn: kept text before a cut call is committed and the call alone
        // is replayed, and an attempt that kept nothing is replayed after its output settles for display.
        let keep_shown = retractable && (!kept || error.exposure.tool_input_cut) && !self.env.observer.can_retract();
        Exposure { reasoning_only, exposed, kept, retractable, keep_shown }
    }

    async fn recover(&mut self, fail: Failure) -> Result<Recovery, AgentError> {
        let Failure { mut error, mut partial, midstream, shown_chars, reasoning_shown, reasoning_marked, provisional_tool_shown } = fail;
        self.log_attempt_error(&error, midstream, shown_chars, reasoning_shown);
        // A terminal unary refusal is the answer, not another failed way to get the stream's answer. The send group
        // settles the unary error's usage; opening the unary attempt already moved the stream's bill to abandoned usage.
        let mut reissue_failed = false;
        if let Some(reissue) = self.reissue.as_mut()
            && std::mem::take(&mut reissue.ran)
        {
            if reissue.ladder_failure.is_some() && error.recovery_terminal {
                error.recovery_exhausted = true;
                return Err(AgentError::Provider(Box::new(error)));
            }
            if let Some(ladder) = reissue.ladder_failure.clone() {
                error = ladder;
            }
            error.recovery_exhausted = true;
            reissue_failed = true;
        }
        let input_cut = error.exposure.tool_input_cut;
        let recoverable = !partial.tool_calls.is_empty() && (!input_cut || partial.tool_calls.iter().all(|c| self.stream_dispatched(&c.id)));
        if is_stream_cut(&error) && recoverable {
            self.emit(RunEvent::PartialToolRecovery(PartialToolRecovery {
                iteration: self.iterations + 1,
                tool_calls: partial.tool_calls.len(),
                dropped_incomplete_input: input_cut,
                partial_content_len: mixdog_js::utf16_len(&partial.content),
            }));
            let recovery_notice = input_cut.then(|| AgentMessage::sourced(Source::StreamCutRecovery, TOOL_INPUT_CUT_NOTICE));
            return Ok(Recovery::Proceed(Box::new(ModelResponse { stop: Some(StopReason::ToolUse), recovery_notice, ..partial })));
        }
        let Exposure { reasoning_only, exposed, kept, retractable, keep_shown } = self.exposure(&error, &partial, shown_chars, reasoning_shown);
        // An attempt that kept nothing is dead whatever follows (a wait and its replay, a stop in the wait, an ended ladder,
        // another route): what it showed settles now, so no draft or uncommitted provisional tool card outlives the decision.
        let settle_provisional_tools = provisional_tool_shown && !kept && partial.tool_calls.is_empty() && self.eager.is_empty();
        if (keep_shown && !kept) || settle_provisional_tools {
            self.emit(RunEvent::AttemptDisplaySettled);
        }
        // First-party Responses marks a failure after visible reasoning
        // terminal even when the UI could retract it. Keep the usage and
        // original error, without another sample on this or another route.
        if error.recovery_terminal && error.unsafe_to_retry && matches!(self.provider.id().as_str(), "openai" | "openai-oauth") {
            return Err(AgentError::Provider(Box::new(error)));
        }
        let replay_safe = !error.exposure.text_emitted && !error.exposure.tool_dispatched && shown_chars == 0 && !reasoning_shown;
        if error.kind == ErrorKind::ContextOverflow {
            return self.on_context_overflow(error, replay_safe).await;
        }
        if replay_safe && self.sends_smaller(&error) {
            return Ok(Recovery::RetryRound);
        }
        if self.content_filter_replayable(&error) {
            return self.replay_after_content_filter(error, &partial, replay_safe, shown_chars, reasoning_shown).await;
        }
        if replay_safe && let Some(recovery) = self.request_changing_recovery(&error) {
            return Ok(recovery);
        }
        let sequence_cap = mixdog_ai::retry::effective_sequence_cap(self.env.decider.as_ref(), &self.model);
        if midstream && self.retry.sequence_retries() < sequence_cap && self.reissue_cut_stream(&error, &partial, shown_chars, reasoning_shown) {
            self.retry.record_sequence_retry();
            return Ok(Recovery::Replay);
        }
        if kept
            && is_stream_cut(&error)
            && partial.tool_calls.is_empty()
            && self.eager.is_empty()
            && !error.exposure.tool_input_cut
            && !error.exposure.tool_dispatched
            && !self.env.observer.can_retract()
        {
            strip_thinking_only_replay(&mut partial);
            return Ok(Recovery::Proceed(Box::new(ModelResponse { stop: None, truncated: true, stream_cut: true, tool_calls: Vec::new(), ..partial })));
        }
        let ws_owner_replay = error.ws_phase == Some(WsPhase::Stream) && !error.recovery_exhausted && (exposed || error.exposure.tool_input_cut);
        let mut decide_on = error.clone();
        // A call already running cannot be replayed.
        decide_on.exposure.tool_dispatched |= !self.eager.is_empty();
        if retractable {
            decide_on.exposure.text_emitted = false;
            // The adapter marks any shown output unsafe; the owner's withdrawal (asked once the replay is decided) is what
            // makes the owner's replay of a socket closed mid-response safe.
            if keep_shown || reasoning_only || ws_owner_replay {
                decide_on.unsafe_to_retry = false;
            }
        }
        // An adapter marks a send unsafe once reasoning started, text of it or not; a mark alone showed the owner nothing, so
        // the attempt takes the route of one that showed nothing.
        if reasoning_marked && !exposed && partial.tool_calls.is_empty() {
            decide_on.unsafe_to_retry = false;
        }
        let split_notice = decide_on.exposure.tool_input_cut;
        decide_on.exposure.tool_input_cut = false;

        let mut class = if ws_owner_replay || retractable || split_notice { RetryClass::Transport } else { first_class(midstream) };
        let initial_class = class;
        let mut spent: Vec<RetryState> = Vec::new();
        let provider = Arc::clone(&self.provider);
        let policy = request_policy(provider.as_ref(), &self.model, self.config.retry_529);
        // A failure the provider's own recovery ended on has no step left on the provider's rows: the loop's outage
        // and recovery ladders take it, or it surfaces (`providerRecoveryEnded`).
        let mut ended = false;
        if reissue_failed {
            match escalate(class, &decide_on, &policy) {
                Some(next) => class = next,
                None => ended = true,
            }
        }
        let mut sequence_total = self.retry.sequence_retries();
        let committed = loop {
            if ended {
                break None;
            }
            let current = mixdog_ai::retry::with_sequence_retries(self.retry.get(class), sequence_total).at_elapsed(self.send_identity.elapsed());
            let decision =
                self.env.decider.verdict(&decide_on, &current, &policy, JitterSamples { step: self.env.jitter.draw(), advice: self.env.jitter.draw() });
            // The provider's ladder ended on this failure: its re-issue of the send runs once before the loop's own
            // ladders (`recoverCompatNonStreaming`, `_recoverGeminiNonStreaming`), only while sequence budget remains.
            if matches!(decision.verdict, Verdict::Exhausted | Verdict::Surface)
                && class == first_class(midstream)
                && sequence_total < sequence_cap
                && self.reissues_spent(&error, &partial, midstream, replay_safe)
            {
                for state in spent {
                    self.retry.store(state);
                }
                self.retry.store(decision.next);
                self.retry.record_sequence_retry();
                if provider.send_stages(&self.model).before_recovery {
                    self.emit(RunEvent::Stage(Stage::Requesting));
                }
                self.reissue = Some(Reissue { pending: true, ran: false, ladder_failure: Some(error) });
                return Ok(Recovery::Replay);
            }
            match decision.verdict {
                Verdict::Retry { delay, reason, .. } => {
                    break Some((decision.next, Some((delay, reason)), None));
                }
                Verdict::Fallback { model } => break Some((decision.next, None, Some(model))),
                Verdict::Exhausted => {
                    let stopped = repeated_overload_stop(&policy, self.retry.get(class), &decide_on);
                    sequence_total = sequence_total.max(mixdog_ai::retry::sequence_retries(&decision.next));
                    spent.push(decision.next);
                    // The repeated-overload stop is the provider's verdict that recovery is over (`isProviderRecoveryTerminal`).
                    if stopped {
                        break None;
                    }
                    match escalate(class, &decide_on, &policy) {
                        Some(next) => class = next,
                        None => break None,
                    }
                }
                Verdict::Surface => break None,
            }
        };
        for state in spent {
            self.retry.store(state);
        }
        let Some((next, wait, fallback)) = committed else {
            return if replay_safe { self.surface(error).await } else { Err(AgentError::Provider(Box::new(error))) };
        };
        // Where the owner has no reset channel, what it keeps of the shown output is not withdrawn at all; a channel that
        // exists and refuses ends the send.
        if retractable && !keep_shown && self.retraction(shown_chars, reasoning_shown) != Retracted::Withdrawn {
            return Err(AgentError::Provider(Box::new(error)));
        }
        self.retry.store(next.clone());
        // Escalation changes which retry schedule applies. It does not refill the provider schedules.
        let cut_replay = next.class() == RetryClass::Transport && initial_class != RetryClass::Transport;
        let loop_replay = matches!(next.class(), RetryClass::Connection | RetryClass::Recovery) || cut_replay;
        if let Some(model) = fallback {
            self.model = model.clone();
            self.retry = RetryStates::new(&model);
            self.emit(RunEvent::Stage(Stage::ModelFallback { model }));
        }
        if let Some((delay, reason)) = wait {
            let (used, max) = self.retry_count(&next, &decide_on, &policy, midstream, sequence_cap);
            let mut payload = mixdog_ai::retry::stage::reconnecting(&decide_on, used, max, delay, u64::try_from(self.env.clock.now_ms()).unwrap_or(0));
            self.scheduled(&mut payload, &next, delay, &format!("{reason:?}"), replay_safe);
            self.emit(RunEvent::Stage(Stage::Reconnecting { attempt: used, max, delay, reason, payload: Some(payload) }));
            self.retry_wait(delay).await?;
        }
        if keep_shown && kept {
            self.commit_kept(partial, provisional_tool_shown && !error.exposure.tool_dispatched).await?;
        }
        if split_notice {
            // A notice already at the tail is not repeated.
            let tail_is_notice = self.messages.last().is_some_and(|m| m.source == Some(Source::StreamCutRecovery));
            if !tail_is_notice {
                self.push(AgentMessage::sourced(Source::StreamCutRecovery, TOOL_INPUT_CUT_NOTICE)).await?;
            }
        }
        Ok(if loop_replay || retractable || split_notice { Recovery::LoopReplay } else { Recovery::Replay })
    }

    /// The `n/N` a scheduled retry shows. A failure that goes on to the recovery ladder counts its provider row and the
    /// recovery laps as one run (B-11: the user reads one rising n/N); any other wait counts its own row. `N` stays within
    /// the sequence cap the earlier retries left.
    fn retry_count(&self, next: &RetryState, decide_on: &ProviderError, policy: &RetryPolicy, midstream: bool, sequence_cap: u32) -> (u32, u32) {
        let row_max = |class| mixdog_ai::retry::effective_row_max_retries(self.env.decider.as_ref(), policy, class, &self.model);
        let first = first_class(midstream);
        let recovery_max = row_max(RetryClass::Recovery);
        let (used, raw_max) = match escalate(first, decide_on, policy) {
            Some(RetryClass::Recovery) if next.class() != RetryClass::Transport && recovery_max > 0 => (
                self.retry.get(first).count(None).retries + self.retry.get(RetryClass::Recovery).count(None).retries,
                row_max(first).saturating_add(recovery_max),
            ),
            _ => (next.count(None).retries, row_max(next.class())),
        };
        let prior = self.retry.sequence_retries().saturating_sub(used.max(1));
        (used, raw_max.min(sequence_cap.saturating_sub(prior)).max(used.max(1)))
    }

    /// Kept text from the dead attempt commits as its own finished segment; the cards it showed (`cards_shown`, none
    /// dispatched) settle for display unless a started call holds them.
    async fn commit_kept(&mut self, mut partial: ModelResponse, cards_shown: bool) -> Result<(), AgentError> {
        strip_thinking_only_replay(&mut partial);
        let text = partial.content.clone();
        let cards_shown = cards_shown && self.eager.is_empty();
        if let Some(mut message) = crate::response::intermediate_message(&partial) {
            if cards_shown {
                self.emit(RunEvent::AttemptCallsCut);
            }
            message.turn_reminder = self.last_reminder.clone();
            self.push(message).await?;
            self.attempt_kept_units = mixdog_js::token_estimate::token_units(&text);
            self.record_segment(&text, true);
            if partial.tool_calls.is_empty() && !mixdog_js::js_trim(&text).is_empty() {
                self.compaction_guard.record_progress();
            }
        }
        if cards_shown {
            self.emit(RunEvent::AttemptDisplaySettled);
        }
        Ok(())
    }

    /// Whether the provider re-issues this send now that its ladder ended on `error` (`canFallbackNonStreaming`): once
    /// per run of the ladder, with nothing shown and no tool call started. A ladder that goes by the connection
    /// re-issues only a stream that opened.
    fn reissues_spent(&self, error: &ProviderError, partial: &ModelResponse, midstream: bool, replay_safe: bool) -> bool {
        self.reissue.is_none()
            && !error.recovery_terminal
            && replay_safe
            && !error.exposure.tool_input_cut
            && self.eager.is_empty()
            && partial.tool_calls.is_empty()
            && (midstream || !self.provider.send_stages(&self.model).ladder_by_connection)
            && self.last_request.as_ref().is_some_and(|request| self.provider.recovers_spent(request, error))
    }

    /// The provider's answer to a stream that died mid-response (`decideStreamError`,
    /// anthropic-midstream-recovery.mjs): the request is repeated without streaming, after the owner withdrew whatever
    /// text or thinking the dead stream had shown (`recoverNonStreaming`: no acknowledgement, no re-issue). Never past
    /// a tool call. `true` when the next attempt is the re-issue.
    fn reissue_cut_stream(&mut self, error: &ProviderError, partial: &ModelResponse, shown_chars: usize, reasoning_shown: bool) -> bool {
        let tool_work = error.exposure.tool_dispatched || error.exposure.tool_input_cut || !self.eager.is_empty() || !partial.tool_calls.is_empty();
        if self.reissue.is_some() || tool_work {
            return false;
        }
        let exposed = error.exposure.text_emitted || shown_chars > 0 || reasoning_shown;
        let mut seen = error.clone();
        seen.exposure.text_emitted = exposed;
        if !self.last_request.as_ref().is_some_and(|request| self.provider.recovers_cut(request, &seen)) {
            return false;
        }
        if exposed {
            let withdrawn = self.env.observer.can_retract()
                && self.env.observer.retract_text(TextRetraction { chars: shown_chars, reasoning: reasoning_shown, reason: RetractReason::StreamingFallback })
                    == Retracted::Withdrawn;
            if !withdrawn {
                return false;
            }
        }
        self.reissue = Some(Reissue { pending: true, ran: false, ladder_failure: None });
        true
    }

    /// A `content_filter` refusal on a provider that opted in
    /// (`retryPolicy.contentFilterRetryable`).
    fn content_filter_replayable(&self, error: &ProviderError) -> bool {
        self.provider.retry_policy_for(&self.model).content_filter_retryable
            && error.code.as_deref().is_some_and(|code| code.trim().eq_ignore_ascii_case("content_filter"))
    }

    /// The content-filter replay: under the transport row's budget and wait, and
    /// only when nothing reached the user or what did was withdrawn, the send is replayed with a guidance notice for
    /// the model (`contentFilterNotice`); otherwise the refusal surfaces.
    async fn replay_after_content_filter(
        &mut self,
        error: ProviderError,
        partial: &ModelResponse,
        replay_safe: bool,
        shown_chars: usize,
        reasoning_shown: bool,
    ) -> Result<Recovery, AgentError> {
        let provider = Arc::clone(&self.provider);
        let policy = request_policy(provider.as_ref(), &self.model, self.config.retry_529);
        // The refusal itself is deterministic to the decider; the transport row is asked for its next step as for any
        // failure it covers (`transportRetryWaitMs`: the server's advice, else the ladder's jittered step).
        let mut covered = ProviderError::new(ErrorKind::Transient, error.delivery);
        covered.retry_after = error.retry_after;
        let decision = self.env.decider.verdict(
            &covered,
            &self.retry.get(RetryClass::Transport).at_elapsed(self.send_identity.elapsed()),
            &policy,
            JitterSamples { step: self.env.jitter.draw(), advice: self.env.jitter.draw() },
        );
        let Verdict::Retry { delay, .. } = decision.verdict else {
            return self.surface(error).await;
        };
        if !replay_safe {
            // `retractExposedTextForReplay`: never past a tool call, and only with the owner's acknowledgement.
            let tool_work = error.exposure.tool_dispatched || !self.eager.is_empty() || !partial.tool_calls.is_empty();
            let exposed = shown_chars > 0 || reasoning_shown;
            if tool_work || !exposed || self.retraction(shown_chars, reasoning_shown) != Retracted::Withdrawn {
                return self.surface(error).await;
            }
        }
        let next = decision.next;
        let attempt = next.count(None).retries;
        self.retry.store(next);
        let sequence_cap = mixdog_ai::retry::effective_sequence_cap(self.env.decider.as_ref(), &self.model);
        let row_max = mixdog_ai::retry::effective_row_max_retries(self.env.decider.as_ref(), &policy, RetryClass::Transport, &self.model);
        let prior = self.retry.sequence_retries().saturating_sub(attempt.max(1));
        let max = row_max.min(sequence_cap.saturating_sub(prior)).max(attempt.max(1));
        // `emitLoopReconnectProgress`: the replay about to run, of the transport budget.
        let mut payload = mixdog_ai::retry::stage::reconnecting(&error, attempt, max, delay, u64::try_from(self.env.clock.now_ms()).unwrap_or(0));
        let state = self.retry.get(RetryClass::Transport).clone();
        self.scheduled(&mut payload, &state, delay, "content_filter", replay_safe);
        self.emit(RunEvent::Stage(Stage::Reconnecting {
            attempt,
            max,
            delay,
            reason: mixdog_core_api::domain::retry::RetryReason::Other,
            payload: Some(payload),
        }));
        self.retry_wait(delay).await?;
        // `appendRecoveryNotice`: a repeated refusal keeps the single notice already at the tail.
        let tail_is_notice = self.messages.last().is_some_and(|m| m.source == Some(Source::ContentFilterRecovery));
        if !tail_is_notice {
            self.push(AgentMessage::sourced(Source::ContentFilterRecovery, CONTENT_FILTER_NOTICE)).await?;
        }
        // `scheduleTransportReplay`: the loop's replay, a new round.
        Ok(Recovery::LoopReplay)
    }

    /// A request refused for its size is made again once, when the preflight of the new round takes old media out of it.
    fn sends_smaller(&mut self, error: &ProviderError) -> bool {
        if !refuses_whole_request(error) || self.size_refusal_retry_used {
            return false;
        }
        self.size_refusal_retry_used = self.env.compactor.as_ref().is_some_and(|compactor| compactor.refused_for_size(&self.messages));
        self.size_refusal_retry_used
    }

    /// The typed rejections a changed request can clear, each tried once.
    fn request_changing_recovery(&mut self, error: &ProviderError) -> Option<Recovery> {
        match error.kind {
            // The provider named a tool whose schema it rejects: the run drops
            // it (with a notice) and the turn is rebuilt without it, once.
            // Nothing was generated, and the same body would fail again.
            ErrorKind::ToolSchemaRejected if !self.tool_schema_drop_used && self.drop_rejected_tool(error) => {
                self.tool_schema_drop_used = true;
                Some(Recovery::Rebuilt)
            }
            // The latest assistant turn carries reasoning replay the API will
            // not take back: drop it from that turn, in place, once.
            ErrorKind::ReplayRejected if error.code.as_deref() == Some(mixdog_ai::providers::ENCRYPTED_REASONING_REFUSED) => {
                self.repair_reasoning_replay().then_some(Recovery::Rebuilt)
            }
            ErrorKind::ReplayRejected if !self.replay_repair_used && self.repair_thinking_replay() => {
                self.replay_repair_used = true;
                Some(Recovery::Rebuilt)
            }
            // An image the provider refuses is not retried without it. The failure surfaces as the provider's own, distinct
            // from a request that was never sent.
            _ => None,
        }
    }
    fn retraction(&self, chars: usize, reasoning: bool) -> Retracted {
        self.env.observer.retract_text(TextRetraction { chars, reasoning, reason: RetractReason::TransportRetraction })
    }

    /// The session's fallback chain takes the next model for a failure no
    /// retry covers. `true` when the route changed.
    async fn try_route(&mut self, error: &ProviderError) -> Result<Route, AgentError> {
        let Some(route) = self.env.route.clone() else {
            return Ok(Route::Stay);
        };
        let running = self.last_usage.clone();
        let decision = or_cancelled(&self.cancel, route.advance(error.clone(), running.as_ref())).await.ok_or(AgentError::Aborted)?;
        let switch = match decision {
            RouteDecision::Switch(switch) => switch,
            RouteDecision::Outside(outside) => {
                if self.model_notice_injected_this_iteration {
                    self.compaction_guard.restore_model_notice();
                    self.model_notice_injected_this_iteration = false;
                }
                self.show_notice(&outside.notice, false, outside.notice_payload.clone());
                return Err(AgentError::Outside(outside));
            }
            // The error as given: after a chain that ran out it names every model tried.
            RouteDecision::Surface(surface) => {
                self.skipped_fallbacks = surface.skipped_fallbacks;
                return Ok(Route::Surface(Box::new(surface.error)));
            }
            RouteDecision::Fail(message) => return Err(AgentError::RouteFailed(message)),
        };
        self.seat_route(switch);
        Ok(Route::Switched)
    }

    /// The order the session is configured with may now prefer another route than the one it stands on: asked before a
    /// request is built, so nothing is on the wire to interrupt and no failed send is needed to learn it.
    pub(crate) async fn reconsider_route(&mut self) -> Result<(), AgentError> {
        let Some(route) = self.env.route.clone() else {
            return Ok(());
        };
        let running = self.last_usage.clone();
        let switch = or_cancelled(&self.cancel, route.reconsider(running.as_ref())).await.ok_or(AgentError::Aborted)?.map_err(AgentError::RouteFailed)?;
        if let Some(switch) = switch {
            self.seat_route(switch);
        }
        Ok(())
    }

    /// The run takes the route its session was just written to: what a hop and a reconsidered route both do to the run.
    fn seat_route(&mut self, switch: RouteSwitch) {
        // The new provider takes no other provider's replay state.
        self.strip_replay_for_new_route();
        // A switch onto the route the run already stands on (a preflight one, which the run was assembled on) keeps the judge.
        if self.provider.id() != switch.provider.id() || self.model != switch.model {
            self.leave_step_judge();
        }
        if let Some(system) = switch.request.system {
            let leading = self.messages.iter().take_while(|m| m.message.role == mixdog_core_api::domain::provider::Role::System).count();
            self.messages.splice(..leading, system);
        }
        self.carry.cache.messages_ttl_ms = crate::run::CacheReadings::messages_ttl(&switch.request.header);
        self.provider = switch.provider;
        let named = switch.request.header.get("provider").and_then(|provider| provider.as_str()).map(|name| name.trim().to_owned());
        let route_provider = named.filter(|name| !name.is_empty()).unwrap_or_else(|| self.provider.id().as_str().to_owned());
        // The requests captured for the session's side questions and compaction forks from here on are on the destination.
        if let Some(tap) = &self.env.side {
            tap.route_changed(&route_provider, &self.provider);
        }
        // The tail reminder's provider-scoped rules are judged against the route that now serves the requests.
        self.route_provider = Some(route_provider);
        // The departing provider owns nothing of the new route's work.
        self.emit(RunEvent::SubmissionStarted { id: mixdog_core_api::domain::provider::next_submission_id() });
        self.fixed_surface = None;
        let next = switch.request.options;
        let options = &mut self.config.options;
        options.effort = next.effort;
        options.effort_projection = None;
        options.fast = next.fast;
        options.model_parameters = next.model_parameters;
        options.account_pin = next.account_pin;
        // The adapter's own per-model output ceiling belongs to the destination model, never the departing one.
        options.model_max_output_tokens = next.model_max_output_tokens;
        // The prompt cache key and scope are the session's, whatever route it stands on: only the wire identity follows the
        // provider (a Codex session names its stored wire id).
        options.wire_pin = next.wire_pin;
        if next.thread.is_some() {
            options.thread = next.thread;
            options.session_id = next.session_id;
            options.parent_session_id = next.parent_session_id;
            options.cache_session_id = next.cache_session_id;
        }
        self.config.escalated_max_output_tokens = switch.request.escalated_max_output_tokens;
        let mut compact = switch.request.compact;
        if let (Some(next), Some(old)) = (compact.as_mut(), self.config.compact.as_ref()) {
            // The tool reserve is turn input, not one of the destination's window settings.
            next.request_reserve_tokens = old.request_reserve_tokens;
        }
        self.config.compact = compact;
        // Every consumer of the compaction sizing follows the destination: the loop's policy above, the compactor's budgets
        // and summary route, and the cache-tail gate's sizing key. A consumer the destination gives no settings keeps what
        // it had.
        if let Some(settings) = self.config.compact.as_ref() {
            let seated = crate::env::SeatedRoute { header: switch.request.header, settings: settings.clone() };
            if let Some(resized) = self.env.compactor.as_ref().and_then(|compactor| compactor.resized(&seated)) {
                self.env.compactor = Some(resized);
            }
            if let Some(gate_for) = switch.request.tail_gate {
                self.config.options.tail_gate = Some(gate_for(Some(settings)));
            }
        }
        self.context = Default::default();
        self.config.effort = switch.effort;
        self.config.text_only = switch.text_only;
        self.model = switch.model;
        self.retry = RetryStates::new(&self.model);
        self.context_overflow_retry_used = false;
        self.size_refusal_retry_used = false;
        self.reactive_overflow_error = None;
        // The one-shot recoveries the left model spent, and the tools its provider refused, belong to its requests; the next
        // model's first request gets its own, and the left provider's continuation state is not the next one's.
        self.replay_repair_used = false;
        self.tool_schema_drop_used = false;
        self.dropped_tools.clear();
        self.provider_state = None;
        self.provider_state_changed = true;
        self.baseline = None;
        self.carry.prefix_guard = None;
        self.carry.cache.changed |= self.carry.cache.observation.take().is_some();
        self.cache_break_keys.clear();
        self.show_notice(&switch.notice, false, switch.notice_payload);
    }

    /// A failure no retry covers ends the ask unless the route changes.
    async fn surface(&mut self, error: ProviderError) -> Result<Recovery, AgentError> {
        match self.try_route(&error).await? {
            Route::Switched => Ok(Recovery::RetryRound),
            Route::Surface(error) => Err(AgentError::Provider(error)),
            Route::Stay => Err(AgentError::Provider(Box::new(error))),
        }
    }

    /// A context-window refusal is deterministic. Compacting and re-sending
    /// once is allowed when nothing reached the user; a second overflow, or
    /// one after output was shown, surfaces.
    async fn on_context_overflow(&mut self, error: ProviderError, replay_safe: bool) -> Result<Recovery, AgentError> {
        let policy = self.config.compact.as_ref().and_then(CompactPolicy::resolve);
        if !self.context_overflow_retry_used
            && !self.compaction_guard.is_stopped()
            && policy.is_some()
            && replay_safe
            && (self.env.compactor.is_some() || crate::compact::fresh::antigravity_fresh_replay_limit(self.provider.id().as_str()).is_none())
        {
            self.context_overflow_retry_used = true;
            self.reactive_overflow_error = Some(error);
            return Ok(Recovery::RetryRound);
        }
        self.finish_context_overflow(error).await?;
        Ok(Recovery::RetryRound)
    }

    /// Surfaces an unrecovered context overflow unless a fallback route takes over (`Ok(())`).
    pub(crate) async fn finish_context_overflow(&mut self, error: ProviderError) -> Result<(), AgentError> {
        let (policy, context_window) = {
            let settings = self.config.compact.as_ref();
            (settings.and_then(CompactPolicy::resolve), settings.and_then(|s| s.context_window).filter(|window| *window > 0))
        };
        if self.compaction_guard.is_stopped() {
            self.emit_compaction_stop_notice();
        }
        if let Some(compactor) = self.env.compactor.clone() {
            self.prepare_compactor(compactor.as_ref()).await;
        }
        let estimate = self.env.compactor.as_ref().map(|c| c.estimate_tokens(&self.messages));
        let overflow = AgentError::ContextOverflow(Box::new(ContextOverflow {
            stage: "send",
            provider: self.provider.id().to_string(),
            model: self.model.clone(),
            context_window,
            budget_tokens: context_window,
            reserve_tokens: policy.as_ref().map(|p| p.reserve_tokens),
            message_tokens_est: estimate,
            cause: Some(error.message.clone()),
        }));
        match self.try_route(&error).await? {
            Route::Switched => Ok(()),
            // A chain that ran out names every model tried: that error replaces the overflow.
            Route::Surface(annotated) if annotated.message != error.message => Err(AgentError::Provider(annotated)),
            Route::Surface(_) | Route::Stay => Err(overflow),
        }
    }
}

/// One attempt's hold on the settle gate (`crate::batch::settle_gate`): the gate is open only while a pending `next` waits
/// for the wire. It is opened between polls of `next`, and closed by the stream itself inside the poll in which the wire's
/// terminal event arrives, before that `next` goes on to the ledger's write: both run on the exchange's task, so a waiter
/// never finds it open from the instant the response ended, whether the `next` that ends it began on the wire or not.
struct WireGate {
    gate: tokio::sync::watch::Sender<bool>,
    wire_left: Arc<std::sync::atomic::AtomicBool>,
}

impl WireGate {
    /// Closes `gate` and has `stream` close it again when its wire's terminal event arrives.
    fn arm(gate: &tokio::sync::watch::Sender<bool>, stream: &mut dyn mixdog_core_api::domain::provider::ModelStream) -> Self {
        gate.send_replace(false);
        let wire_left = Arc::new(std::sync::atomic::AtomicBool::new(false));
        {
            let (gate, left) = (gate.clone(), Arc::clone(&wire_left));
            stream.on_wire_left(Arc::new(move || {
                left.store(true, std::sync::atomic::Ordering::Release);
                gate.send_replace(false);
            }));
        }
        Self { gate: gate.clone(), wire_left }
    }

    /// A `next` waits with every byte received handled: the gate opens while the response is still open.
    fn open_while_waiting(&self, completed: bool) {
        if !completed && !self.wire_left.load(std::sync::atomic::Ordering::Acquire) {
            self.gate.send_replace(true);
        }
    }

    /// The `next` that waited returned.
    fn close(&self) {
        self.gate.send_replace(false);
    }
}

/// A decoded protocol record of the response, output or not (a role-only delta, a usage-only chunk). Keepalives and the
/// facts an adapter queues about the request itself (a served-model announcement, session state) are not.
fn is_protocol_payload(event: &StreamEvent) -> bool {
    !matches!(
        event,
        StreamEvent::ProviderKeepalive
            | StreamEvent::Notice { .. }
            | StreamEvent::ServedModel(_)
            | StreamEvent::ProviderState(_)
            | StreamEvent::ProviderMetadata(_)
            | StreamEvent::ResponseId(_)
            | StreamEvent::AccountRouting(_)
            | StreamEvent::AccountStage(_)
            | StreamEvent::WireRerouted(_)
            | StreamEvent::ThinkingBlocks(_)
            | StreamEvent::ReturnedCalls(_)
            | StreamEvent::ToolCallIdRenamed { .. }
    )
}

/// Text, reasoning or tool-protocol output; headers, comments, usage-only metadata and pings are not.
fn is_semantic_output(event: &StreamEvent) -> bool {
    use mixdog_core_api::domain::provider::ProgressKind;
    matches!(
        event,
        StreamEvent::TextDelta(_)
            | StreamEvent::ReasoningDelta(_)
            | StreamEvent::ProgressDelta(_)
            | StreamEvent::ToolCallStart { .. }
            | StreamEvent::ToolCallArgsDelta { .. }
            | StreamEvent::ToolCallDone(_)
            | StreamEvent::Progress(ProgressKind::Text | ProgressKind::Reasoning | ProgressKind::Tool)
            | StreamEvent::ChunkProgress(Some(ProgressKind::Text | ProgressKind::Reasoning | ProgressKind::Tool))
    )
}

#[cfg(test)]
mod retry_escalation_tests {
    use std::sync::Arc;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    use async_trait::async_trait;
    use mixdog_ai::retry::FallbackAwareRetryDecider;
    use mixdog_ai::retry::FallbackRetryBudget;
    use mixdog_ai::retry::MAX_RETRIES_HARD_CAP;
    use mixdog_ai::retry::StandardRetryDecider;
    use mixdog_core_api::domain::keepalive::KeepaliveSchedule;
    use mixdog_core_api::domain::mock::MockApprovalGate;
    use mixdog_core_api::domain::mock::MockCodec;
    use mixdog_core_api::domain::mock::MockFileService;
    use mixdog_core_api::domain::mock::MockProcessManager;
    use mixdog_core_api::domain::mock::MockProgress;
    use mixdog_core_api::domain::provider::DeliveryState;
    use mixdog_core_api::domain::provider::ModelRequest;
    use mixdog_core_api::domain::provider::ModelStream;
    use mixdog_core_api::domain::provider::ProviderAdapter;
    use mixdog_core_api::domain::provider::ProviderError;
    use mixdog_core_api::domain::provider::TransportFault;
    use mixdog_core_api::domain::provider::WireCodec;
    use mixdog_core_api::domain::retry::RetryDecider;
    use mixdog_core_api::domain::retry::RetryPolicy;
    use mixdog_core_api::domain::tool::SurfaceKind;
    use mixdog_core_api::domain::tool::ToolIo;
    use mixdog_protocol::ProviderId;
    use mixdog_protocol::ThreadId;
    use mixdog_protocol::TurnId;
    use tokio_util::sync::CancellationToken;

    use crate::AgentError;
    use crate::Run;
    use crate::RunCarry;
    use crate::RunConfig;
    use crate::env::AllowAll;
    use crate::env::Clock;
    use crate::env::CommitError;
    use crate::env::DrainRequest;
    use crate::env::JitterSource;
    use crate::env::NoGuards;
    use crate::env::Retracted;
    use crate::env::RetryWait;
    use crate::env::Rewrite;
    use crate::env::RunEnv;
    use crate::env::RunEvent;
    use crate::env::RunObserver;
    use crate::env::SteerEntry;
    use crate::env::SteerSource;
    use crate::env::TextRetraction;
    use crate::env::Ticket;
    use crate::env::TranscriptSink;
    use crate::message::AgentMessage;
    use crate::tools::ToolEnv;
    use crate::tools::ToolSet;

    struct FixedClock;
    impl Clock for FixedClock {
        fn now_ms(&self) -> i64 {
            1_000
        }
    }

    struct HalfJitter;
    impl JitterSource for HalfJitter {
        fn draw(&self) -> f64 {
            0.5
        }
    }

    #[derive(Default)]
    struct RecordingWait {
        delays: Mutex<Vec<Duration>>,
    }

    #[async_trait]
    impl RetryWait for RecordingWait {
        async fn wait(&self, delay: Duration) {
            self.delays.lock().unwrap().push(delay);
        }
    }

    struct EmptySteer;
    #[async_trait]
    impl SteerSource for EmptySteer {
        async fn drain(&self, _request: DrainRequest) -> Vec<SteerEntry> {
            Vec::new()
        }
    }

    struct NullSink;
    #[async_trait]
    impl TranscriptSink for NullSink {
        async fn commit(&self, _message: &AgentMessage) -> Result<Ticket, CommitError> {
            Ok(Ticket(1))
        }
        fn replace(&self, _messages: &[AgentMessage], _rewrite: &Rewrite) {}
        fn message_id(&self) -> String {
            "m1".to_owned()
        }
        async fn durable(&self, _ticket: Ticket) {}
    }

    #[derive(Default)]
    struct RecordingObserver {
        events: Mutex<Vec<RunEvent>>,
    }

    impl RunObserver for RecordingObserver {
        fn event(&self, event: RunEvent) {
            self.events.lock().unwrap().push(event);
        }
        fn can_retract(&self) -> bool {
            false
        }
        fn retract_text(&self, _retraction: TextRetraction) -> Retracted {
            Retracted::Refused
        }
    }

    struct FailingProvider {
        id: ProviderId,
        codec: MockCodec,
        policy: RetryPolicy,
        keepalive: KeepaliveSchedule,
        error: ProviderError,
        recovers_spent: bool,
        attempts: AtomicUsize,
        reissues: AtomicUsize,
    }

    #[async_trait]
    impl ProviderAdapter for FailingProvider {
        fn id(&self) -> &ProviderId {
            &self.id
        }
        fn codec(&self) -> &dyn WireCodec {
            &self.codec
        }
        fn retry_policy(&self) -> &RetryPolicy {
            &self.policy
        }
        fn keepalive(&self) -> &KeepaliveSchedule {
            &self.keepalive
        }
        async fn attempt(&self, _request: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
            self.attempts.fetch_add(1, Ordering::SeqCst);
            Err(self.error.clone())
        }
        fn recovers_spent(&self, _request: &ModelRequest, failure: &ProviderError) -> bool {
            self.recovers_spent && !failure.recovery_terminal
        }
        async fn recover_spent(&self, _request: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
            self.reissues.fetch_add(1, Ordering::SeqCst);
            Err(self.error.clone())
        }
        fn release_send(&self, _group: &str) {}
    }

    struct FailureRunOutcome {
        attempts: usize,
        reissues: usize,
        delays: Vec<Duration>,
        reconnecting: Vec<(u32, u32, Option<serde_json::Value>)>,
    }

    async fn run_failures(policy: RetryPolicy, decider: Arc<dyn RetryDecider>, error: ProviderError, recovers_spent: bool) -> FailureRunOutcome {
        let waiter = Arc::new(RecordingWait::default());
        let observer = Arc::new(RecordingObserver::default());
        let provider = Arc::new(FailingProvider {
            id: ProviderId::from("test-provider"),
            codec: MockCodec,
            policy,
            keepalive: KeepaliveSchedule::SPEC,
            error,
            recovers_spent,
            attempts: AtomicUsize::new(0),
            reissues: AtomicUsize::new(0),
        });
        let env = RunEnv {
            clock: Arc::new(FixedClock),
            jitter: Arc::new(HalfJitter),
            waiter: waiter.clone(),
            decider,
            steer: Arc::new(EmptySteer),
            observer: observer.clone(),
            sink: Arc::new(NullSink),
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
        };
        let tokens = mixdog_rt::testing::tokens();
        let tool_env = ToolEnv {
            thread_id: ThreadId::from("t-retry"),
            turn_id: TurnId::from("r-retry"),
            cwd: mixdog_core_api::domain::common::AbsPath::new(std::env::temp_dir()).expect("temp cwd"),
            surface: SurfaceKind::Lead,
            io: ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
            approvals: Arc::new(MockApprovalGate::default()),
            files: Arc::new(MockFileService::default()),
            processes: Arc::new(MockProcessManager::default()),
            progress: Arc::new(MockProgress::default()),
            deadline_of: None,
            notify: None,
            review: None,
            background: None,
        };
        let config = RunConfig::new(ThreadId::from("t-retry"), TurnId::from("r-retry"), "test-model");
        let run = Run::new(
            env,
            CancellationToken::new(),
            provider.clone(),
            ToolSet::with_builtins(Vec::new(), Vec::new()),
            tool_env,
            config,
            vec![AgentMessage::user("go")],
            RunCarry::default(),
        );
        let failure = run.run().await.expect_err("failures should surface once exhausted");
        assert!(matches!(failure.error, AgentError::Provider(_)));
        let reconnecting = observer
            .events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|event| match event {
                RunEvent::Stage(crate::env::Stage::Reconnecting { attempt, max, payload, .. }) => Some((*attempt, *max, payload.clone())),
                _ => None,
            })
            .collect();
        FailureRunOutcome {
            attempts: provider.attempts.load(Ordering::SeqCst),
            reissues: provider.reissues.load(Ordering::SeqCst),
            delays: waiter.delays.lock().unwrap().clone(),
            reconnecting,
        }
    }

    async fn run_connect_failures(policy: RetryPolicy, decider: Arc<dyn RetryDecider>) -> (usize, Vec<Duration>) {
        let error = ProviderError::transport(TransportFault::Connect { os_code: None }, DeliveryState::NotSent);
        let out = run_failures(policy, decider, error, false).await;
        (out.attempts, out.delays)
    }

    #[tokio::test]
    async fn request_to_connection_escalation_enforces_tightened_fallback_budget() {
        // Default FallbackRetryBudget allows 1 retry total; Request spends it, so escalating to Connection must grant 0 more.
        let decider = Arc::new(FallbackAwareRetryDecider::new(Arc::new(|| true)));
        let (attempts, delays) = run_connect_failures(RetryPolicy::codex_default(), decider).await;
        assert_eq!(delays.len(), 1, "expected 1 total retry across Request -> Connection, got {delays:?}");
        assert_eq!(attempts, 2, "expected 1 initial send + 1 retry");

        // With budget=2 and request.max_retries=1, Request spends 1 retry and Connection carries over the count to spend at most 1 more.
        let mut policy = RetryPolicy::codex_default();
        policy.request.schedule.max_retries = 1;
        let decider =
            Arc::new(FallbackAwareRetryDecider::with_budget(Arc::new(|| true), FallbackRetryBudget { max_retries: 2, ..FallbackRetryBudget::default() }));
        let (attempts, delays) = run_connect_failures(policy, decider).await;
        assert_eq!(delays.len(), 2, "expected 1 Request retry + 1 Connection retry, got {delays:?}");
        assert_eq!(delays, vec![Duration::from_millis(200), Duration::from_secs(2)]);
        assert_eq!(attempts, 3, "expected 1 initial send + 2 retries total across escalation");
    }

    #[tokio::test]
    async fn request_to_connection_escalation_never_exceeds_hard_cap() {
        // codex_default configures 4 Request retries + 13 Connection retries (17 uncapped);
        // sharing sequence retries caps the entire escalation sequence at MAX_RETRIES_HARD_CAP (12).
        let (attempts, delays) = run_connect_failures(RetryPolicy::codex_default(), Arc::new(StandardRetryDecider)).await;
        assert_eq!(delays.len(), MAX_RETRIES_HARD_CAP as usize, "total retries across Request -> Connection must stop at hard cap");
        assert_eq!(attempts, MAX_RETRIES_HARD_CAP as usize + 1, "initial send plus hard-capped retries");
        // First 4 retries are Request (200/400/800/1600ms), remaining 8 are Connection (5/10/20/40/60/60/60/60s).
        let connection_waits: Vec<Duration> = delays.into_iter().filter(|d| *d >= Duration::from_secs(5)).collect();
        assert_eq!(
            connection_waits,
            vec![
                Duration::from_secs(5),
                Duration::from_secs(10),
                Duration::from_secs(20),
                Duration::from_secs(40),
                Duration::from_secs(60),
                Duration::from_secs(60),
                Duration::from_secs(60),
                Duration::from_secs(60),
            ]
        );
    }

    #[tokio::test]
    async fn compat_recovery_respects_tightened_fallback_budget_and_hard_cap() {
        let connect = ProviderError::transport(TransportFault::Connect { os_code: None }, DeliveryState::NotSent);

        // Tightened fallback budget (1 retry): Request spends the 1 retry, so compat recovery must not issue an uncounted 3rd send.
        let out = run_failures(RetryPolicy::codex_default(), Arc::new(FallbackAwareRetryDecider::new(Arc::new(|| true))), connect.clone(), true).await;
        assert_eq!(out.reissues, 0, "compat recovery must not run once tightened budget is spent");
        assert_eq!(out.attempts + out.reissues, 2, "expected 1 initial send + 1 retry only");

        // Tightened fallback budget (2 retries) with request.max_retries=1: Request spends 1, compat recovery spends the 2nd,
        // and Connection escalation must see the sequence budget exhausted (3 total sends, never 4).
        let mut req_one = RetryPolicy::codex_default();
        req_one.request.schedule.max_retries = 1;
        let out = run_failures(
            req_one,
            Arc::new(FallbackAwareRetryDecider::with_budget(Arc::new(|| true), FallbackRetryBudget { max_retries: 2, ..FallbackRetryBudget::default() })),
            connect.clone(),
            true,
        )
        .await;
        assert_eq!(out.reissues, 1, "compat recovery may run once while sequence budget remains");
        assert_eq!(out.attempts, 2, "1 initial send + 1 request retry; connection escalation must not add another send");
        assert_eq!(out.attempts + out.reissues, 3, "total sends must stay within 1 initial + 2 retries");

        // Hard cap (12 retries) on xAI (configured for 14 request retries): compat recovery must not issue a 13th retry.
        let xai = mixdog_ai::providers::compat::retry::xai();
        let out = run_failures(xai, Arc::new(StandardRetryDecider), connect.clone(), true).await;
        assert_eq!(out.reissues, 0, "compat recovery must not run once MAX_RETRIES_HARD_CAP is spent");
        assert_eq!(out.attempts + out.reissues, MAX_RETRIES_HARD_CAP as usize + 1);

        // Hard cap (12 retries) on codex_default (4 Request + 1 compat recovery + 7 Connection = 12 retries = 13 total sends).
        let out = run_failures(RetryPolicy::codex_default(), Arc::new(StandardRetryDecider), connect, true).await;
        assert_eq!(out.reissues, 1, "compat recovery runs once when within hard cap");
        assert_eq!(out.attempts + out.reissues, MAX_RETRIES_HARD_CAP as usize + 1, "compat recovery counts toward hard cap");
    }

    #[tokio::test]
    async fn reconnect_progress_reports_effective_capped_max() {
        let connect = ProviderError::transport(TransportFault::Connect { os_code: None }, DeliveryState::NotSent);
        let mut unavailable = ProviderError::new(mixdog_core_api::domain::provider::ErrorKind::Transient, DeliveryState::NotSent);
        unavailable.status = Some(503);

        // Tightened fallback budget (max_retries=1, skip_recovery=true) on codex_default (request=4, recovery=3):
        // Reconnecting must report retry 1/1, never max=4 or max=7.
        for error in [connect.clone(), unavailable] {
            let out = run_failures(RetryPolicy::codex_default(), Arc::new(FallbackAwareRetryDecider::new(Arc::new(|| true))), error, false).await;
            assert_eq!(out.reconnecting.len(), 1);
            let (attempt, max, payload) = &out.reconnecting[0];
            assert_eq!((*attempt, *max), (1, 1), "stage must report tightened max=1, not uncapped row max");
            let payload = payload.as_ref().expect("reconnecting payload");
            assert_eq!(payload["attempt"], serde_json::json!(1));
            assert_eq!(payload["max"], serde_json::json!(1));
            assert!(payload["message"].as_str().unwrap().contains("· retry 1/1"), "{}", payload["message"]);
        }

        // xAI configures 14 request retries, hard-capped at 12: Reconnecting must report retry 1/12..=12/12.
        let xai = mixdog_ai::providers::compat::retry::xai();
        let out = run_failures(xai, Arc::new(StandardRetryDecider), connect.clone(), false).await;
        assert_eq!(out.reconnecting.len(), MAX_RETRIES_HARD_CAP as usize);
        let pairs: Vec<(u32, u32)> = out.reconnecting.iter().map(|(a, m, _)| (*a, *m)).collect();
        assert_eq!(pairs, (1..=MAX_RETRIES_HARD_CAP).map(|a| (a, MAX_RETRIES_HARD_CAP)).collect::<Vec<_>>());
        let first_payload = out.reconnecting[0].2.as_ref().unwrap();
        assert_eq!(first_payload["attempt"], serde_json::json!(1));
        assert_eq!(first_payload["max"], serde_json::json!(MAX_RETRIES_HARD_CAP));
        assert!(first_payload["message"].as_str().unwrap().contains(&format!("· retry 1/{MAX_RETRIES_HARD_CAP}")), "{}", first_payload["message"]);

        // Request (4) -> Connection (13 uncapped, 8 remaining under 12 hard cap): Connection reports max=8, not 13.
        let out = run_failures(RetryPolicy::codex_default(), Arc::new(StandardRetryDecider), connect, false).await;
        let pairs: Vec<(u32, u32)> = out.reconnecting.iter().map(|(a, m, _)| (*a, *m)).collect();
        let mut expected: Vec<(u32, u32)> = (1..=4).map(|a| (a, 4)).collect();
        expected.extend((1..=8).map(|a| (a, 8)));
        assert_eq!(pairs, expected);
    }

    #[tokio::test]
    async fn computer_uses_served_model_space_and_never_runs_eagerly_before_served_model_is_known() {
        use std::collections::VecDeque;
        use std::sync::atomic::AtomicU64;

        use mixdog_core_api::domain::computer::CoordinateSpace;
        use mixdog_core_api::domain::provider::{StopReason, StreamEvent, ToolCall};
        use mixdog_core_api::domain::tool::{Tool, ToolAnnotations, ToolContext, ToolOutcome, ToolOutput, ToolPart, ToolSpec};
        use serde_json::{Value, json};

        struct FixedClock;
        impl Clock for FixedClock {
            fn now_ms(&self) -> i64 {
                1_000
            }
        }
        struct HalfJitter;
        impl JitterSource for HalfJitter {
            fn draw(&self) -> f64 {
                0.5
            }
        }
        struct InstantWait;
        #[async_trait]
        impl RetryWait for InstantWait {
            async fn wait(&self, _delay: Duration) {}
        }
        struct EmptySteer;
        #[async_trait]
        impl SteerSource for EmptySteer {
            async fn drain(&self, _request: DrainRequest) -> Vec<SteerEntry> {
                Vec::new()
            }
        }
        #[derive(Default)]
        struct NoopObserver;
        impl RunObserver for NoopObserver {
            fn event(&self, _event: RunEvent) {}
            fn can_retract(&self) -> bool {
                false
            }
            fn retract_text(&self, _retraction: TextRetraction) -> Retracted {
                Retracted::Refused
            }
        }
        #[derive(Default)]
        struct NoopSink(AtomicU64);
        #[async_trait]
        impl TranscriptSink for NoopSink {
            async fn commit(&self, _message: &AgentMessage) -> Result<Ticket, CommitError> {
                Ok(Ticket(self.0.fetch_add(1, Ordering::Relaxed) + 1))
            }
            fn replace(&self, _messages: &[AgentMessage], _rewrite: &Rewrite) {}
            fn message_id(&self) -> String {
                format!("m{}", self.0.fetch_add(1, Ordering::Relaxed) + 1)
            }
            async fn durable(&self, _ticket: Ticket) {}
        }
        struct YieldingStream {
            events: VecDeque<StreamEvent>,
            completed_yielded: Arc<std::sync::atomic::AtomicBool>,
        }
        #[async_trait]
        impl ModelStream for YieldingStream {
            async fn next(&mut self) -> Option<Result<StreamEvent, ProviderError>> {
                for _ in 0..8 {
                    tokio::task::yield_now().await;
                }
                let next = self.events.pop_front();
                if matches!(next, Some(StreamEvent::Completed { .. })) {
                    self.completed_yielded.store(true, Ordering::SeqCst);
                }
                next.map(Ok)
            }
            fn delivery(&self) -> mixdog_core_api::domain::provider::DeliveryState {
                mixdog_core_api::domain::provider::DeliveryState::Accepted
            }
            fn on_wire_left(&mut self, _left: Arc<dyn Fn() + Send + Sync>) {}
        }
        struct AliasProvider {
            id: ProviderId,
            codec: MockCodec,
            policy: RetryPolicy,
            keepalive: KeepaliveSchedule,
            may_change_space: bool,
            attempts: Mutex<VecDeque<Vec<StreamEvent>>>,
            completed_yielded: Arc<std::sync::atomic::AtomicBool>,
        }
        #[async_trait]
        impl ProviderAdapter for AliasProvider {
            fn id(&self) -> &ProviderId {
                &self.id
            }
            fn codec(&self) -> &dyn WireCodec {
                &self.codec
            }
            fn retry_policy(&self) -> &RetryPolicy {
                &self.policy
            }
            fn keepalive(&self) -> &KeepaliveSchedule {
                &self.keepalive
            }
            fn served_model_may_change_coordinate_space(&self, _model: &str) -> bool {
                self.may_change_space
            }
            async fn attempt(&self, _request: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
                let events = self.attempts.lock().unwrap().pop_front().expect("scripted attempt");
                Ok(Box::new(YieldingStream { events: events.into(), completed_yielded: self.completed_yielded.clone() }))
            }
            fn release_send(&self, _group: &str) {}
        }
        struct RecordingComputer {
            spec: ToolSpec,
            spaces: Arc<Mutex<Vec<(CoordinateSpace, bool)>>>,
            completed_yielded: Arc<std::sync::atomic::AtomicBool>,
        }
        #[async_trait]
        impl Tool for RecordingComputer {
            fn spec(&self) -> &ToolSpec {
                &self.spec
            }
            async fn call(&self, ctx: &ToolContext, _arguments: Value) -> ToolOutcome {
                self.spaces.lock().unwrap().push((ctx.options.computer_coordinate_space, self.completed_yielded.load(Ordering::SeqCst)));
                Ok(ToolOutput { parts: vec![ToolPart::Text("ok".into())], ..ToolOutput::default() })
            }
        }
        struct BridgeCallTool {
            spec: ToolSpec,
        }
        impl mixdog_core_api::domain::tool::CallProjection for BridgeCallTool {
            fn project(&self, _thread: &ThreadId, arguments: &Value) -> Result<(String, Value), String> {
                let name = arguments.get("name").and_then(Value::as_str).ok_or_else(|| "missing name".to_owned())?;
                let args = arguments.get("arguments").cloned().unwrap_or_else(|| json!({}));
                Ok((name.to_owned(), args))
            }
        }
        #[async_trait]
        impl Tool for BridgeCallTool {
            fn spec(&self) -> &ToolSpec {
                &self.spec
            }
            fn projection(&self) -> Option<&dyn mixdog_core_api::domain::tool::CallProjection> {
                Some(self)
            }
            async fn call(&self, _ctx: &ToolContext, _arguments: Value) -> ToolOutcome {
                panic!("call_tool should be projected to its target before execution");
            }
        }

        let run_case = |requested_model: &'static str, may_change_space: bool, attempt_1: Vec<StreamEvent>| async move {
            let spaces = Arc::new(Mutex::new(Vec::new()));
            let completed_yielded = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let computer_tool: Arc<dyn Tool> = Arc::new(RecordingComputer {
                spec: ToolSpec {
                    name: "computer".into(),
                    title: None,
                    trigger: None,
                    public: true,
                    aliases: Vec::new(),
                    description: "computer".into(),
                    input_schema: json!({"type":"object"}),
                    annotations: ToolAnnotations { read_only_hint: Some(true), ..Default::default() },
                    parallel_safe: true,
                    exclusive_with: Vec::new(),
                },
                spaces: spaces.clone(),
                completed_yielded: completed_yielded.clone(),
            });
            let bridge_tool: Arc<dyn Tool> = Arc::new(BridgeCallTool {
                spec: ToolSpec {
                    name: "call_tool".into(),
                    title: None,
                    trigger: None,
                    public: true,
                    aliases: Vec::new(),
                    description: "bridge call".into(),
                    input_schema: json!({"type":"object"}),
                    annotations: ToolAnnotations::default(),
                    parallel_safe: true,
                    exclusive_with: Vec::new(),
                },
            });
            let provider = Arc::new(AliasProvider {
                id: ProviderId::from(if may_change_space { "openrouter" } else { "anthropic" }),
                codec: MockCodec,
                policy: RetryPolicy::codex_default(),
                keepalive: KeepaliveSchedule::SPEC,
                may_change_space,
                attempts: Mutex::new(
                    vec![
                        attempt_1,
                        vec![
                            StreamEvent::TextDelta("done".into()),
                            StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None },
                        ],
                    ]
                    .into(),
                ),
                completed_yielded,
            });
            let env = RunEnv {
                clock: Arc::new(FixedClock),
                jitter: Arc::new(HalfJitter),
                waiter: Arc::new(InstantWait),
                decider: Arc::new(mixdog_ai::retry::StandardRetryDecider),
                steer: Arc::new(EmptySteer),
                observer: Arc::new(NoopObserver),
                sink: Arc::new(NoopSink::default()),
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
            };
            let tokens = mixdog_rt::testing::tokens();
            let tool_env = ToolEnv {
                thread_id: ThreadId::from("t-space"),
                turn_id: TurnId::from("r-space"),
                cwd: mixdog_core_api::domain::common::AbsPath::new(std::env::temp_dir()).expect("temp cwd"),
                surface: SurfaceKind::Lead,
                io: ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
                approvals: Arc::new(MockApprovalGate::default()),
                files: Arc::new(MockFileService::default()),
                processes: Arc::new(MockProcessManager::default()),
                progress: Arc::new(MockProgress::default()),
                deadline_of: None,
                notify: None,
                review: None,
                background: None,
            };
            let config = RunConfig::new(ThreadId::from("t-space"), TurnId::from("r-space"), requested_model);
            let run = Run::new(
                env,
                CancellationToken::new(),
                provider,
                ToolSet::with_builtins(vec![computer_tool, bridge_tool], Vec::new()),
                tool_env,
                config,
                vec![AgentMessage::user("capture")],
                RunCarry::default(),
            );
            run.run().await.expect("run completes");
            spaces.lock().unwrap().clone()
        };

        let call = ToolCall { id: "call_comp".into(), name: "computer".into(), arguments: json!({"action":"capture"}), native_type: None };
        let bridged_call = ToolCall {
            id: "call_bridge".into(),
            name: "call_tool".into(),
            arguments: json!({"name": "computer", "arguments": {"action": "capture"}}),
            native_type: None,
        };

        // Case 1: Alias provider publishes ServedModel before ToolCallDone -> computer runs eagerly in Normalized1000.
        let spaces_before = run_case(
            "auto",
            true,
            vec![
                StreamEvent::ServedModel("google/gemini-2.5-pro".into()),
                StreamEvent::ToolCallDone(call.clone()),
                StreamEvent::Completed { stop: Some(StopReason::ToolUse), pricing_model: None, request_ms: None },
            ],
        )
        .await;
        assert_eq!(spaces_before, vec![(CoordinateSpace::Normalized1000, false)]);

        // Case 2: Alias provider sends ToolCallDone before ServedModel -> eager start is deferred so computer does NOT run
        // in alias's FramePixels, and runs in Normalized1000 once the response reports ServedModel.
        let spaces_late = run_case(
            "auto",
            true,
            vec![
                StreamEvent::ToolCallDone(call.clone()),
                StreamEvent::ServedModel("google/gemini-2.5-pro".into()),
                StreamEvent::Completed { stop: Some(StopReason::ToolUse), pricing_model: None, request_ms: None },
            ],
        )
        .await;
        assert_eq!(spaces_late, vec![(CoordinateSpace::Normalized1000, true)]);

        // Case 3: Bridge session `call_tool { name: "computer" }` before ServedModel is projected and deferred identically,
        // while `ServedModel` before `call_tool` keeps eager start in Normalized1000.
        let bridged_late = run_case(
            "auto",
            true,
            vec![
                StreamEvent::ToolCallDone(bridged_call.clone()),
                StreamEvent::ServedModel("google/gemini-2.5-pro".into()),
                StreamEvent::Completed { stop: Some(StopReason::ToolUse), pricing_model: None, request_ms: None },
            ],
        )
        .await;
        assert_eq!(bridged_late, vec![(CoordinateSpace::Normalized1000, true)]);

        let bridged_before = run_case(
            "auto",
            true,
            vec![
                StreamEvent::ServedModel("google/gemini-2.5-pro".into()),
                StreamEvent::ToolCallDone(bridged_call.clone()),
                StreamEvent::Completed { stop: Some(StopReason::ToolUse), pricing_model: None, request_ms: None },
            ],
        )
        .await;
        assert_eq!(bridged_before, vec![(CoordinateSpace::Normalized1000, false)]);

        // Case 4: Native single-family provider (served_model_may_change_coordinate_space == false) with no ServedModel event
        // keeps eager start for both direct `computer` and bridged `call_tool`.
        let native_direct = run_case(
            "claude-sonnet-4-6",
            false,
            vec![StreamEvent::ToolCallDone(call), StreamEvent::Completed { stop: Some(StopReason::ToolUse), pricing_model: None, request_ms: None }],
        )
        .await;
        assert_eq!(native_direct, vec![(CoordinateSpace::FramePixels, false)]);

        let native_gemini_bridged = run_case(
            "gemini-2.5-pro",
            false,
            vec![StreamEvent::ToolCallDone(bridged_call), StreamEvent::Completed { stop: Some(StopReason::ToolUse), pricing_model: None, request_ms: None }],
        )
        .await;
        assert_eq!(native_gemini_bridged, vec![(CoordinateSpace::Normalized1000, false)]);
    }

    #[tokio::test]
    async fn cross_turn_run_reuses_prefix_digests_through_carry_snapshot_and_releases_on_drop() {
        use std::collections::VecDeque;

        use mixdog_core_api::domain::provider::Content;
        use mixdog_core_api::domain::provider::Message;
        use mixdog_core_api::domain::provider::Role;
        use mixdog_core_api::domain::provider::StopReason;
        use mixdog_core_api::domain::provider::StreamEvent;

        struct SimpleStream(VecDeque<StreamEvent>);

        #[async_trait]
        impl ModelStream for SimpleStream {
            async fn next(&mut self) -> Option<Result<StreamEvent, ProviderError>> {
                self.0.pop_front().map(Ok)
            }
            fn delivery(&self) -> DeliveryState {
                DeliveryState::Accepted
            }
            fn on_wire_left(&mut self, _left: Arc<dyn Fn() + Send + Sync>) {}
        }

        struct OkProvider {
            id: ProviderId,
            codec: MockCodec,
            policy: RetryPolicy,
            keepalive: KeepaliveSchedule,
        }

        #[async_trait]
        impl ProviderAdapter for OkProvider {
            fn id(&self) -> &ProviderId {
                &self.id
            }
            fn codec(&self) -> &dyn WireCodec {
                &self.codec
            }
            fn retry_policy(&self) -> &RetryPolicy {
                &self.policy
            }
            fn keepalive(&self) -> &KeepaliveSchedule {
                &self.keepalive
            }
            async fn attempt(&self, _request: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
                Ok(Box::new(SimpleStream(
                    vec![
                        StreamEvent::TextDelta("ok".into()),
                        StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None },
                    ]
                    .into(),
                )))
            }
            fn release_send(&self, _group: &str) {}
        }

        let make_run = |messages: Vec<AgentMessage>, carry: RunCarry| {
            let provider = Arc::new(OkProvider {
                id: ProviderId::from("anthropic"),
                codec: MockCodec,
                policy: RetryPolicy::codex_default(),
                keepalive: KeepaliveSchedule::SPEC,
            });
            let env = RunEnv {
                clock: Arc::new(FixedClock),
                jitter: Arc::new(HalfJitter),
                waiter: Arc::new(RecordingWait::default()),
                decider: Arc::new(StandardRetryDecider),
                steer: Arc::new(EmptySteer),
                observer: Arc::new(RecordingObserver::default()),
                sink: Arc::new(NullSink),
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
            };
            let tokens = mixdog_rt::testing::tokens();
            let tool_env = ToolEnv {
                thread_id: ThreadId::from("t-prefix"),
                turn_id: TurnId::from("r-prefix"),
                cwd: mixdog_core_api::domain::common::AbsPath::new(std::env::temp_dir()).expect("temp cwd"),
                surface: SurfaceKind::Lead,
                io: ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
                approvals: Arc::new(MockApprovalGate::default()),
                files: Arc::new(MockFileService::default()),
                processes: Arc::new(MockProcessManager::default()),
                progress: Arc::new(MockProgress::default()),
                deadline_of: None,
                notify: None,
                review: None,
                background: None,
            };
            let config = RunConfig::new(ThreadId::from("t-prefix"), TurnId::from("r-prefix"), "claude-sonnet-4-6");
            Run::new(env, CancellationToken::new(), provider, ToolSet::with_builtins(Vec::new(), Vec::new()), tool_env, config, messages, carry)
        };

        let body = format!("standalone-carry-prefix-body: {}", "item ".repeat(120));
        let turn1_messages = vec![
            AgentMessage::new(Message::new(Role::System, Content::Text("rules".into()))),
            AgentMessage::new(Message::new(Role::User, Content::Text(body.as_str().into()))),
        ];
        crate::prefix_guard::reset_test_digest_calls();
        let out1 = make_run(turn1_messages, RunCarry::default()).run().await.expect("turn 1 completes");
        assert_eq!(crate::prefix_guard::test_digest_calls(), 2, "turn 1 digests both prefix messages");

        let turn2_messages = vec![
            AgentMessage::new(Message::new(Role::System, Content::Text("rules".into()))),
            AgentMessage::new(Message::new(Role::User, Content::Text(body.as_str().into()))),
            AgentMessage::assistant("ok", Vec::new()),
            AgentMessage::user("follow-up"),
        ];
        let carry2 = RunCarry { prefix_guard: out1.carry.prefix_guard.clone(), ..RunCarry::default() };
        drop(out1);
        crate::prefix_guard::reset_test_digest_calls();
        let out2 = make_run(turn2_messages, carry2).run().await.expect("turn 2 completes");
        assert_eq!(crate::prefix_guard::test_digest_calls(), 2, "turn 2 carrying previous Snapshot reuses settled prefix digests and hashes only new messages");

        let guard2 = out2.carry.prefix_guard.clone().expect("turn 2 settled guard");
        drop(out2);
        let mut probe = crate::prefix_guard::SnapshotCache::default();
        probe.seed_from_settled(&guard2);
        let weak_msg = probe.entry_weak(1).expect("settled message cached while Snapshot lives");
        drop(probe);
        assert!(weak_msg.upgrade().is_some(), "held settled Snapshot retains cached Arc<Message>");

        drop(guard2);
        assert!(weak_msg.upgrade().is_none(), "dropping last settled Snapshot releases Arc<Message> immediately");
    }
}
