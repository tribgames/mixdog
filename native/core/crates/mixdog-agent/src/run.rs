//! The run: send → tool calls → execute → send again, until a turn without
//! tool calls ends it. One `Run` is one ask; the session actor owns it, holds
//! its cancellation token, and reads the transcript back from the sink.
//!
//! Every await point is a cancel-safe wait raced against the run's token, so
//! an abort returns at the next poll: no timer, no graceful-interruption wait.

use std::sync::Arc;

use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::ProviderAdapter;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::ProviderState;
use mixdog_core_api::domain::provider::RequestOptions;
use mixdog_core_api::domain::provider::Usage;
use mixdog_core_api::domain::retry::RetryClass;
use mixdog_core_api::domain::retry::RetryState;
use mixdog_protocol::ThreadId;
use mixdog_protocol::TurnId;
use tokio_util::sync::CancellationToken;
use tokio_util::sync::DropGuard;

use crate::boundary::Baseline;
use crate::boundary::CompactSettings;
use crate::env::DrainRequest;
use crate::env::DrainStage;
use crate::env::Priority;
use crate::env::RunEnv;
use crate::env::RunEvent;
use crate::env::Ticket;
use crate::env::UsageDelta;
use crate::env::or_cancelled;
use crate::limits;
use crate::limits::TurnLimits;
use crate::message::AgentMessage;
use crate::no_tool::NoToolState;
use crate::response::ModelResponse;
use crate::response::Termination;
use crate::response::classify_termination;
use crate::steer;
use crate::tools::RepeatGuards;
use crate::tools::ToolEnv;
use crate::tools::ToolSet;

/// Per-ask settings the host resolves from config and the session route.
#[derive(Clone)]
pub struct RunConfig {
    pub thread_id: ThreadId,
    pub turn_id: TurnId,
    pub model: String,
    /// Base request options; the loop sets `iteration`, `tool_choice` and the
    /// one-shot output override per request.
    pub options: RequestOptions,
    /// Hidden roles may end with text-only or empty turns.
    pub hidden_agent: bool,
    pub agent_mode: bool,
    pub limits: Option<TurnLimits>,
    pub compact: Option<CompactSettings>,
    /// The higher `max_tokens` the route can offer after an output-limit stop.
    pub escalated_max_output_tokens: Option<u32>,
    /// Back-to-back provider continuations without a tool batch before the
    /// current text is accepted as final.
    pub continuation_no_tool_limit: u32,
    /// The user entry this ask starts from: the first model call waits for
    /// its durability ack (while selecting on the token), so memory never runs
    /// ahead of disk.
    pub first_request_after: Option<Ticket>,
    /// The turn's own prompt selects skills (`runAskAgentLoop`: not an injected prompt, not a retry): the last
    /// message is the prompt, prepared before the first request.
    pub select_input_skills: bool,
    /// The route's provider needs the source of a read, not a receipt.
    pub read_body_required: bool,
    /// Whether the model of the route a tool call runs on sees images (`pdfReadModes`), which a call carries to `read`.
    /// Without one every model does.
    pub vision: Option<std::sync::Arc<dyn crate::env::ModelVision>>,
    /// Mid-conversation effort: the route's inputs and the adapter that sets
    /// BuildInputs.effort from the projection of each request.
    pub effort: Option<crate::effort::EffortWiring>,
    /// Auto effort per tool-result step (needs an effort projection and a step judge).
    pub step_auto_effort: Option<crate::step_effort::StepAutoEffort>,
    /// The route's model takes no media input: each request is degraded and
    /// checked (`input-capabilities.mjs`).
    pub text_only: Option<crate::text_only::TextOnlyInput>,
    /// Resolves stored text-attachment references to their text in each request.
    pub attachments: Option<std::sync::Arc<dyn crate::attachments::AttachmentText>>,
    /// Extracts the text a route that takes no native PDF (or no document at all) and every route's Office files
    /// are sent as; used on the routes that are not text-only.
    pub file_text: Option<std::sync::Arc<dyn crate::text_only::MediaText>>,
    /// The admitted slot of an agent job: handed back around each provider request.
    pub slot: Option<std::sync::Arc<dyn crate::env::Yielder>>,
    /// The turn's signal with the reason its source aborted it with (see [`crate::cancel`]): the
    /// host builds it over the run's token (`Cancel::from_token`) and aborts through it. Without
    /// one, a cancelled wait reads as a bare `abort()`.
    pub signal: Option<crate::cancel::Cancel>,
    /// Node `opts.retry529`: `false` surfaces an overload (status 529) instead of retrying it, for a
    /// background call that falls back at once. The provider's own policy is kept otherwise.
    pub retry_529: bool,
    /// Called before each provider attempt of the turn: the host begins the request's set of
    /// provider-excluded tools there (`beginProviderToolExclusions`, `send-phase.mjs`). Whatever
    /// provider the attempt goes to (a route hop included) is covered, because the loop calls it.
    pub request_begin: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
    /// Told each tool the run drops, for the session's later turns.
    pub tool_dropped: Option<ToolDropped>,
    /// `opts.cacheBreakIntent` at the turn's start: the session's one-shot `pendingCacheBreakIntent` (a compaction that ran
    /// between turns), which tags the first send's expected cache break.
    pub cache_break_intent: Option<String>,
    /// The session's folder as it stands now: each tool call starts in it, so a Project switch inside the turn moves the
    /// calls after it (`resolveLiveToolCwd`). Without one the calls use the folder the turn began in.
    pub live_cwd: Option<crate::tools::LiveCwd>,
    /// Where the run reloads the session's history when a rewrite it did not make retired its transcript. Without one such a
    /// request ends the turn.
    pub history: Option<std::sync::Arc<dyn crate::env::StoredHistory>>,
    /// The session's image choices ("continue without", "replace", "new branch without prior context"), read once as the
    /// turn is assembled: a choice made while the turn runs applies from the next turn. They are a projection of the history that
    /// goes on the wire: the transcript itself is never rewritten by them.
    pub image_overlay: Option<ImageOverlayLoad>,
}

/// A tool a run dropped because the provider rejected its schema, and the route it was rejected on.
pub struct DroppedTool {
    pub provider: String,
    pub model: String,
    /// The wire it was rejected on; `None` where the provider has only one.
    pub wire: Option<String>,
    pub name: String,
    pub reason: String,
}

/// Told of a tool the run dropped.
pub type ToolDropped = std::sync::Arc<dyn Fn(&DroppedTool) + Send + Sync>;

/// Reads the session's image overlay; the text is why it could not be read.
pub type ImageOverlayLoad = std::sync::Arc<dyn Fn() -> Result<mixdog_core_api::domain::image_overlay::ImageOverlay, String> + Send + Sync>;

impl RunConfig {
    pub fn new(thread_id: ThreadId, turn_id: TurnId, model: impl Into<String>) -> Self {
        Self {
            thread_id,
            turn_id,
            model: model.into(),
            options: RequestOptions::default(),
            hidden_agent: false,
            agent_mode: false,
            limits: None,
            compact: None,
            escalated_max_output_tokens: None,
            continuation_no_tool_limit: 8,
            first_request_after: None,
            select_input_skills: false,
            read_body_required: false,
            vision: None,
            effort: None,
            step_auto_effort: None,
            text_only: None,
            attachments: None,
            file_text: None,
            slot: None,
            signal: None,
            retry_529: true,
            request_begin: None,
            tool_dropped: None,
            cache_break_intent: None,
            live_cwd: None,
            history: None,
            image_overlay: None,
        }
    }
}

/// Guard state that outlives one ask (it lives on the session record).
#[derive(Clone, Default, Debug)]
pub struct RunCarry {
    pub repeat: RepeatGuards,
    /// The session's `wireRoute` after a send was rerouted (`sendOnRoute` sets `session.wireRoute`); `None` when
    /// no send of the run changed it.
    pub wire_route: Option<serde_json::Value>,
    /// `session._providerPrefixGuardState`: the fingerprint of the request the session last settled on. In memory only
    /// (a transient session key Node never stores); the host keeps it between turns.
    pub prefix_guard: Option<crate::prefix_guard::Snapshot>,
    /// What the usage-based cache-miss check reads and updates on the session record.
    pub cache: CacheReadings,
    /// The breaks the prefix guard found in this run (the first of each kind in a turn), stored on the record
    /// (`providerPrefixEvents`) with the session's running total (`providerPrefixEventTotal`), so they can be counted
    /// after a restart.
    pub guard_events: Vec<serde_json::Value>,
    pub guard_event_total: u64,
    /// What the session was told its model is not given.
    pub told: ToldNotices,
}

/// The notices of what a model is not given (`toldNotices` of the session record), each shown once and not on every turn that
/// sends the same history.
#[derive(Clone, Default, Debug)]
pub struct ToldNotices(std::sync::Arc<std::sync::Mutex<Told>>);

#[derive(Default, Debug)]
struct Told {
    keys: std::collections::BTreeSet<String>,
    changed: bool,
}

impl ToldNotices {
    fn told(&self) -> std::sync::MutexGuard<'_, Told> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Whether any of `keys` is told for the first time; all of them are told from here on.
    pub(crate) fn first(&self, keys: impl IntoIterator<Item = String>) -> bool {
        let mut told = self.told();
        let fresh = keys.into_iter().map(|key| told.keys.insert(key)).fold(false, |any, new| any | new);
        told.changed |= fresh;
        fresh
    }

    fn from_saved(saved: &serde_json::Map<String, serde_json::Value>) -> Self {
        let keys = saved.get("toldNotices").and_then(serde_json::Value::as_array).into_iter().flatten();
        let keys = keys.filter_map(|key| key.as_str().map(str::to_owned)).collect();
        Self(std::sync::Arc::new(std::sync::Mutex::new(Told { keys, changed: false })))
    }
}

/// The cache diagnostic's measured observation is separate from request timing and from the
/// provider wire fingerprint used to explain a break.
#[derive(Clone, Default, Debug)]
pub struct CacheReadings {
    pub cached_prefix_tokens: Option<f64>,
    pub messages_ttl_ms: Option<i64>,
    pub prefix_baseline: Option<serde_json::Value>,
    pub(crate) observation: Option<crate::cache_observation::Observation>,
    pub changed: bool,
}

impl CacheReadings {
    /// The lifetime of the message-tail breakpoint the session's requests are written with; `None` for a route that
    /// writes none or a tail left unmarked.
    pub(crate) fn messages_ttl(saved: &serde_json::Map<String, serde_json::Value>) -> Option<i64> {
        use mixdog_ai::service::routes::{tail_cache_lifetime_ms, writes_tail_breakpoint};
        let provider = saved.get("provider").and_then(serde_json::Value::as_str).unwrap_or("");
        let strategy = saved.get("providerCacheOpts").and_then(|opts| opts.get("cacheStrategy"));
        let ttl = writes_tail_breakpoint(provider, strategy).then(|| tail_cache_lifetime_ms(provider, strategy)).flatten()?;
        i64::try_from(ttl).ok()
    }

    fn from_saved(saved: &serde_json::Map<String, serde_json::Value>) -> Self {
        Self {
            cached_prefix_tokens: saved.get("lastProviderCachedPrefixTokens").and_then(serde_json::Value::as_f64),
            messages_ttl_ms: Self::messages_ttl(saved),
            prefix_baseline: saved.get("providerPrefixBaseline").filter(|v| v.is_object()).cloned(),
            observation: saved.get("lastProviderCacheObservation").and_then(crate::cache_observation::Observation::read),
            changed: false,
        }
    }
}

impl RunCarry {
    /// The carry a session record holds.
    pub fn from_saved(saved: &serde_json::Map<String, serde_json::Value>) -> Self {
        Self {
            repeat: RepeatGuards::from_saved(saved),
            wire_route: None,
            prefix_guard: None,
            cache: CacheReadings::from_saved(saved),
            guard_events: Vec::new(),
            guard_event_total: saved.get("providerPrefixEventTotal").and_then(serde_json::Value::as_u64).unwrap_or(0),
            told: ToldNotices::from_saved(saved),
        }
    }

    /// The record fields the carry is saved under.
    pub fn to_saved(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut saved = self.repeat.to_saved();
        if let Some(route) = &self.wire_route {
            saved.insert("wireRoute".into(), route.clone());
        }
        if self.cache.changed {
            saved.insert(
                "lastProviderCacheObservation".into(),
                self.cache.observation.as_ref().map_or(serde_json::Value::Null, crate::cache_observation::Observation::saved),
            );
            if let Some(tokens) = self.cache.cached_prefix_tokens {
                saved.insert("lastProviderCachedPrefixTokens".into(), mixdog_js::json_number(tokens));
            }
            if let Some(baseline) = &self.cache.prefix_baseline {
                saved.insert("providerPrefixBaseline".into(), baseline.clone());
            }
        }
        if !self.guard_events.is_empty() {
            saved.insert("providerPrefixEvents".into(), serde_json::Value::Array(self.guard_events.clone()));
            saved.insert("providerPrefixEventTotal".into(), serde_json::json!(self.guard_event_total));
        }
        let told = self.told.told();
        if told.changed {
            saved.insert("toldNotices".into(), serde_json::json!(told.keys));
        }
        saved
    }
}

/// Retry state of the five rows, each advanced only by the decider.
/// All rows share one sequence-wide retry counter so escalating across rows
/// never resets the tightened fallback budget or `MAX_RETRIES_HARD_CAP`.
pub(crate) struct RetryStates {
    request: RetryState,
    midstream: RetryState,
    transport: RetryState,
    connection: RetryState,
    recovery: RetryState,
    sequence_retries: u32,
}

impl RetryStates {
    pub(crate) fn new(model: &str) -> Self {
        Self {
            request: RetryState::new(RetryClass::Request, model),
            midstream: RetryState::new(RetryClass::Midstream, model),
            transport: RetryState::new(RetryClass::Transport, model),
            connection: RetryState::new(RetryClass::Connection, model),
            recovery: RetryState::new(RetryClass::Recovery, model),
            sequence_retries: 0,
        }
    }

    pub(crate) fn get(&self, class: RetryClass) -> &RetryState {
        match class {
            RetryClass::Request => &self.request,
            RetryClass::Midstream => &self.midstream,
            RetryClass::Transport => &self.transport,
            RetryClass::Connection => &self.connection,
            RetryClass::Recovery => &self.recovery,
        }
    }

    pub(crate) fn sequence_retries(&self) -> u32 {
        self.sequence_retries
    }

    pub(crate) fn record_sequence_retry(&mut self) {
        self.sequence_retries = self.sequence_retries.saturating_add(1);
        self.share_sequence_retries();
    }

    pub(crate) fn store(&mut self, state: RetryState) {
        let prev_base = self.get(state.class()).count(None).retries;
        let base_delta = state.count(None).retries.saturating_sub(prev_base);
        self.sequence_retries = self.sequence_retries.max(mixdog_ai::retry::sequence_retries(&state)).max(self.sequence_retries.saturating_add(base_delta));
        match state.class() {
            RetryClass::Request => self.request = state,
            RetryClass::Midstream => self.midstream = state,
            RetryClass::Transport => self.transport = state,
            RetryClass::Connection => self.connection = state,
            RetryClass::Recovery => self.recovery = state,
        }
        self.share_overloads();
        self.share_sequence_retries();
    }

    /// One counter of consecutive overloads per logical send, whether the overload refused the request or ended a
    /// stream (`createAnthropicOverloadTracker`: both paths increment the same object). The count only grows within a
    /// send, so the row that lags takes the other's.
    fn share_overloads(&mut self) {
        let behind = |state: &mut RetryState, to: u32| {
            while state.consecutive_overloads() < to {
                *state = state.after_failure(ErrorKind::Overloaded);
            }
        };
        let target = self.request.consecutive_overloads().max(self.midstream.consecutive_overloads());
        behind(&mut self.request, target);
        behind(&mut self.midstream, target);
    }

    /// Shares the single send-sequence retry counter across all five rows so escalating from one row to another
    /// (e.g. `Request` -> `Connection`) carries over the total retries granted so far.
    fn share_sequence_retries(&mut self) {
        let target = self.sequence_retries;
        for state in [&mut self.request, &mut self.midstream, &mut self.transport, &mut self.connection, &mut self.recovery] {
            if mixdog_ai::retry::sequence_retries(state) < target {
                *state = mixdog_ai::retry::with_sequence_retries(state, target);
            }
        }
    }
}

#[derive(Debug)]
pub enum AgentError {
    /// The run's token was cancelled.
    Aborted,
    Provider(Box<ProviderError>),
    ContextOverflow(Box<ContextOverflow>),
    /// The compaction pipeline itself failed (not "the latest turn cannot fit").
    CompactFailed(Box<CompactFailure>),
    /// The model hop itself failed (a provider that is not there, a session closed during the
    /// hop); the text is the error as Node throws it.
    RouteFailed(String),
    /// A model hop moved the session onto a route an agent outside the loop serves: the run ends there, and whoever runs
    /// the turn goes on with it on that agent.
    Outside(Box<crate::env::RouteOutside>),
    /// The request's tools could not be taken (`prepareProviderRequest` throws from the session's tool refresh, the
    /// snapshot or the exposure migration); the text is the error as Node throws it.
    RequestTools(String),
    /// The slot could not be taken back after a provider request: the cancel's own text.
    Admission(String),
    /// A message could not be committed to the transcript.
    Commit(crate::env::CommitError),
    /// `ProviderPrefixMutationError` (provider-prefix-guard.mjs:231-238): a request whose earlier messages are not the ones
    /// the session last sent, outside a compaction. Node refuses the send; the text is the error's `message`, and the
    /// turn shows `Session state changed unexpectedly.` (`err-text.mjs:274`).
    PrefixMutation(String),
}

/// Normalized steering entries paired with their optional host reservation handle until injected.
pub(crate) struct TakenSteering {
    merged: Vec<steer::Merged>,
    batch: Option<Box<dyn crate::env::SteerBatch>>,
}

impl TakenSteering {
    pub(crate) fn is_empty(&self) -> bool {
        self.merged.is_empty()
    }
}

fn steer_commit_error(error: crate::env::SteerCommitError) -> AgentError {
    match error {
        crate::env::SteerCommitError::Aborted => AgentError::Aborted,
        crate::env::SteerCommitError::Commit(error) => AgentError::Commit(error),
    }
}

#[derive(Debug)]
pub struct ContextOverflow {
    pub stage: &'static str,
    pub provider: String,
    pub model: String,
    pub context_window: Option<u64>,
    pub budget_tokens: Option<u64>,
    pub reserve_tokens: Option<u64>,
    pub message_tokens_est: Option<u64>,
    pub cause: Option<String>,
}

#[derive(Debug)]
pub struct CompactFailure {
    pub stage: &'static str,
    pub provider: String,
    pub model: String,
    pub cause: String,
}

fn unknown_or<T: std::fmt::Display>(value: Option<T>) -> String {
    value.map_or_else(|| "unknown".to_owned(), |v| v.to_string())
}

fn target(provider: &str, model: &str) -> String {
    let joined = [provider, model].iter().filter(|part| !part.is_empty()).copied().collect::<Vec<_>>().join("/");
    if joined.is_empty() { "target model".to_owned() } else { joined }
}

impl std::fmt::Display for AgentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Aborted => f.write_str("agent loop aborted"),
            // A transport error has no message of its own: its text is what its kind, delivery and fault say.
            Self::Provider(error) => f.write_str(&mixdog_ai::service::error_text::provider_error_text(error, "agent")),
            Self::RouteFailed(message) | Self::RequestTools(message) | Self::Admission(message) | Self::PrefixMutation(message) => f.write_str(message),
            Self::Commit(error) => write!(f, "{error}"),
            Self::Outside(_) => f.write_str("the turn moved to an agent outside the loop"),
            Self::ContextOverflow(o) => write!(
                f,
                "agent context overflow ({}, stage={}): latest turn cannot fit target context budget={} reserve={} contextWindow={} messageTokensEst={}{}",
                target(&o.provider, &o.model),
                o.stage,
                unknown_or(o.budget_tokens),
                unknown_or(o.reserve_tokens),
                unknown_or(o.context_window),
                unknown_or(o.message_tokens_est),
                o.cause.as_ref().map(|c| format!(": {c}")).unwrap_or_default(),
            ),
            Self::CompactFailed(c) => write!(
                f,
                "agent compact failed ({}, stage={}){}",
                target(&c.provider, &c.model),
                c.stage,
                if c.cause.is_empty() { String::new() } else { format!(": {}", c.cause) },
            ),
        }
    }
}

impl std::error::Error for AgentError {}

/// A run that ended with an error: the transcript as it stands and every
/// answer the turn went on past, for whoever reports the failure.
#[derive(Debug)]
pub struct RunFailure {
    pub error: AgentError,
    pub carried_report: String,
    pub transcript: Vec<AgentMessage>,
    pub carry: RunCarry,
    /// The provider the run stood on when it failed: the one a route switch moved it to, if any.
    pub provider: String,
    /// Fallbacks skipped before the failure surfaced.
    pub skipped_fallbacks: Vec<mixdog_protocol::SkippedFallback>,
    /// Each billed compaction summary request of the turn before it failed.
    pub summaries: Vec<crate::env::SummarySpend>,
    /// The Stop-hook continuations the turn had made, for a route that goes on with it ([`Run::with_stop_continuations`]).
    pub stop_continuations: u32,
}

/// The ask result: the terminal response plus the loop's aggregate usage.
#[derive(Debug)]
pub struct RunOutput {
    pub response: ModelResponse,
    /// The usage convention of the adapter the run ended on (a fallback may have replaced the first), the one the ask's
    /// aggregate is settled by.
    pub input_excludes_cache: bool,
    /// Aggregate over every provider request of the ask.
    pub usage: Usage,
    /// `usage` without the compaction summaries: the ask's chat requests alone.
    pub chat_usage: Usage,
    /// Each billed compaction summary request, in the order they were answered.
    pub summaries: Vec<crate::env::SummarySpend>,
    pub last_turn_usage: Usage,
    pub first_turn_usage: Usage,
    pub iterations: u32,
    pub tool_calls_total: u64,
    pub termination: Option<Termination>,
    pub reaction_completed: bool,
    pub provider_continuations: u32,
    pub transcript: Vec<AgentMessage>,
    pub carry: RunCarry,
    /// Set when a provider changed the session's state during the run; the host
    /// saves it with `RunPort::save_provider_state` (an empty state clears it).
    /// A failed run saves none: Node persists state from a delivered result only.
    pub provider_state: Option<ProviderState>,
    /// `routeUsageSegments`: the turn's usage per model when the route switched mid-turn.
    pub usage_segments: Vec<crate::env::UsageSegment>,
    /// The tail reminder the terminal request carried: the host commits the terminal answer with it as its
    /// `turnReminder` (Node's `turnReminderField`).
    pub last_reminder: Option<String>,
}

pub struct Run {
    pub(crate) env: RunEnv,
    pub(crate) cancel: CancellationToken,
    pub(crate) provider_turn: DropGuard,
    pub(crate) provider: Arc<dyn ProviderAdapter>,
    pub(crate) tools: ToolSet,
    pub(crate) tool_env: ToolEnv,
    /// What the calls of the step under way report through, over `tool_env`'s sink.
    pub(crate) step: crate::execution::Step,
    pub(crate) config: RunConfig,
    pub(crate) model: String,
    /// The provider of the route a switch seated the run on; `None` while it stands on the session's own route.
    pub(crate) route_provider: Option<String>,
    pub(crate) messages: Vec<AgentMessage>,
    pub(crate) iterations: u32,
    pub(crate) tool_calls_total: u64,
    pub(crate) turn_limit_noticed: bool,
    pub(crate) turn_limit_ended: bool,
    pub(crate) last_usage: Option<Usage>,
    /// `last_usage` over the chat requests alone.
    pub(crate) chat_usage: Option<Usage>,
    pub(crate) summaries: Vec<crate::env::SummarySpend>,
    pub(crate) first_turn_usage: Option<Usage>,
    pub(crate) response: Option<ModelResponse>,
    pub(crate) last_streamed_chars: usize,
    /// What a failed attempt's recovery committed of its text (`mixdog_js::token_estimate::token_units`): the rest of what it
    /// streamed is not kept.
    pub(crate) attempt_kept_units: u64,
    pub(crate) context_overflow_retry_used: bool,
    pub(crate) size_refusal_retry_used: bool,
    pub(crate) reactive_overflow_error: Option<ProviderError>,
    pub(crate) retry: RetryStates,
    /// The logical sends of this run so far, and the exchanges of the current one: the `send` and `attempt` of each line of
    /// the turn's trace.
    pub(crate) sends: u64,
    pub(crate) exchanges: u32,
    /// When the current logical send first failed: one outage clock over every retry ladder (the provider's request and
    /// stream rows, the loop's transport, connection and recovery rows), ended by the send's success.
    pub(crate) outage_since_ms: Option<i64>,
    pub(crate) max_output_override: Option<u32>,
    pub(crate) tool_batch_just_completed: bool,
    /// The prompts whose skills are prepared before the next request: the content, whether it is the turn's own
    /// prompt, the message it is and the ticket of its commit (the stamp lands on a durable row).
    pub(crate) pending_skill_prompts: Vec<(Content, bool, AgentMessage, Option<Ticket>)>,
    /// The turn's skill-update notices were appended (`appendSkillUpdateNotices`, once a turn).
    pub(crate) skill_updates_checked: bool,
    /// The latest message pushed since the last send: the next request waits until it is durable, so a
    /// request never leaves before the rows it carries (a restart resends what the store holds).
    pub(crate) unsaved: Option<Ticket>,
    /// The current send's mark (`RunEvent::ProviderSendStarted`) was handed over and no attempt has waited for it yet.
    pub(crate) mark_unsaved: bool,
    pub(crate) baseline: Option<Baseline>,
    /// A send of this run was measured, or the run compacted: either drops the session's
    /// `contextPressureUnanchoredAfterRestart`, whose report may not have reached its header yet.
    pub(crate) reanchored: bool,
    /// The request the latest send settled on, and when its send began (`requestStartedAt`).
    pub(crate) last_request: Option<Arc<mixdog_core_api::domain::provider::ModelRequest>>,
    /// The transcript the latest pre-send check reported (`ContextPressure.messages`): the round's usage report shares it
    /// when the transcript it sent is still equal to it, instead of copying the transcript a second time.
    pub(crate) checked_transcript: Option<Arc<[AgentMessage]>>,
    pub(crate) request_started_ms: i64,
    /// Start of the attempt whose usage may be used by the cache diagnostic.
    pub(crate) cache_attempt_started_ms: i64,
    pub(crate) cache_dispatches: crate::cache_observation::Dispatches,
    /// When the iteration in progress began (`round.iterT0`), and when its send began (`sent.sendStartedAt`), as the `loop`
    /// row measures them: a replay Node's loop runs as a new round restarts both (`Recovery::LoopReplay`, `Rebuilt`).
    pub(crate) iteration_started_ms: i64,
    pub(crate) send_started_ms: i64,
    /// When the run's last tool batch ended (`state.lastToolBatchEndedAt`); `None` before its first.
    pub(crate) last_tool_batch_ended_ms: Option<i64>,
    /// The logical send in flight (`RequestOptions.send_group`); settled when it ends unsuccessfully.
    pub(crate) send_group: Option<crate::send::SendGroup>,
    pub(crate) question_transport: Option<crate::explorer::QuestionTransport>,
    /// The identity of the send in flight (`RequestOptions.send_identity`): a new one for each send, the same for its attempts.
    pub(crate) send_identity: mixdog_core_api::domain::provider::SendIdentity,
    /// The send's capture, opened by its first attempt and ended by the send.
    pub(crate) side_ticket: Option<Box<dyn crate::env::SendTicket>>,
    /// `opts.cacheBreakIntent`: the one-shot tag of the next completed send's expected cache break.
    pub(crate) cache_break_intent: Option<String>,
    /// `prefixGuardCandidate`: the fingerprint of the request in flight, the session's once it completes.
    pub(crate) guard_candidate: Option<crate::prefix_guard::Snapshot>,
    /// Cached per-message prefix-guard digests reused across attempts and turns.
    pub(crate) prefix_guard_cache: crate::prefix_guard::SnapshotCache,
    /// Fingerprint of `(compactor, messages)` last prepared via `Compactor::prepare`.
    pub(crate) prepared_transcript: Option<crate::boundary::PreparedTranscriptKey>,
    /// Memoized "cannot reduce" check for the current transcript and compaction inputs.
    pub(crate) irreducible_compact: Option<crate::boundary::IrreducibleCompactKey>,
    /// `cacheBreakTraceKeys`: the breaks this turn already traced.
    pub(crate) cache_break_keys: std::collections::HashSet<String>,
    /// The provider's last measured context footprint (`session.lastContextTokens`).
    pub(crate) context: crate::boundary::ContextReading,
    pub(crate) no_tool: NoToolState,
    pub(crate) carry: RunCarry,
    /// Shared repeat guards used by concurrent [`crate::handed::HandedCalls`] lanes so skip/record mutate under one lock.
    pub(crate) shared_repeat: Option<Arc<std::sync::Mutex<crate::tools::RepeatGuards>>>,
    pub(crate) quiet_compact_retry_used: bool,
    pub(crate) compaction_guard: crate::limits::CompactionGuard,
    pub(crate) model_notice_injected_this_iteration: bool,
    pub(crate) eager: std::collections::HashMap<String, tokio::task::JoinHandle<crate::tools::Executed>>,
    /// What each streamed call and the batch tell each other about the call's group retry and its place at the file lock.
    pub(crate) eager_settles: std::collections::HashMap<String, crate::batch::SettleSlot>,
    /// Whether a streamed edit's ambiguous settlement may be acted on now (`crate::batch::settle_gate`).
    pub(crate) settle_gate: tokio::sync::watch::Sender<bool>,
    /// The calls started while the response streams, in call order: what a later conflicting call waits for.
    pub(crate) eager_started: Vec<crate::batch::EagerStarted>,
    /// The ordering barriers of the turn's started calls (eager-dispatch/barriers.mjs).
    pub(crate) barriers: crate::barriers::Barriers,
    /// The ids of the complete calls the stream of the request in flight handed over ([`Run::stream_dispatched`]).
    pub(crate) streamed_ids: std::collections::HashSet<String>,
    /// The tail reminder the request in flight carries.
    pub(crate) last_reminder: Option<String>,
    /// Tools the provider rejected the schema of: name → why a call is refused.
    pub(crate) dropped_tools: std::collections::HashMap<String, String>,
    /// Why the request just built cannot be sent because of the session's image choices (see `with_image_choices`).
    pub(crate) image_choices_refusal: Option<String>,
    /// The tool surface frozen for the requests of this run (`fixedProviderToolSurface`): the first request
    /// takes the session's tools, later ones keep its eager prefix and adopt changed MCP definitions.
    pub(crate) fixed_surface: Option<Arc<[mixdog_core_api::domain::provider::ToolDefinition]>>,
    /// The tools of the latest request whose usage was told, one allocation for everything that is told them (the frozen
    /// surface itself while the request carried it unchanged).
    pub(crate) sent_tools: Arc<[mixdog_core_api::domain::provider::ToolDefinition]>,
    /// The provider's own re-issue of this send ([`crate::send::Reissue`]), from the failure that asked for it until
    /// the send completes or its ladder starts over.
    pub(crate) reissue: Option<crate::send::Reissue>,
    /// The cache owner refused this send's attempt before anything was requested: the attempt that follows is that same
    /// first attempt, admitted, and announces nothing again.
    pub(crate) readmitting: bool,
    pub(crate) replay_repair_used: bool,
    pub(crate) tool_schema_drop_used: bool,
    pub(crate) step_effort: Option<crate::step_effort::PendingStep>,
    pub(crate) auto_effort_steps: u32,
    /// A one-shot call: messages go to the wire as given, with no synthetic-row
    /// envelope (a provider-level send, not a loop request).
    pub(crate) unprojected: bool,
    /// The run's calls are an outside agent's ([`crate::handed`]): its model does not read the session's rows.
    pub(crate) outside: bool,
    /// When the agent outside must have the answer to the call the run makes now ([`crate::handed`]); its calls carry it.
    pub(crate) answer_by: crate::tools::AnswerBy,
    /// The number of the model response whose calls run now ([`crate::batch::next_response`]); a new one once its batch is over.
    pub(crate) response_number: u64,
    /// A full disk kept a call of the step under way from running: the turn ends with that step's results.
    pub(crate) disk_stop: Arc<std::sync::atomic::AtomicBool>,
    /// Pointer coordinate convention override for handed calls (`None` asks `self.provider.computer_coordinate_space` on the resolved model).
    pub(crate) computer_coordinate_space: Option<mixdog_core_api::domain::computer::CoordinateSpace>,
    /// Handed calls from non-steerable outside agents ignore queued `UserInput` wakes on passive tool waits.
    pub(crate) ignore_user_input_wake: bool,
    /// The one handed call the run makes mirrors an outside agent's plan.
    pub(crate) mirrored_plan: bool,
    /// The way to the background of the one handed call the run makes, which its caller holds too.
    pub(crate) background: Option<mixdog_core_api::domain::tool::CallBackground>,
    /// Concrete model id last reported by [`StreamEvent::ServedModel`] on the active attempt/turn (e.g. a Devin router assignment).
    pub(crate) served_model: Option<String>,
    /// The session's provider state as the run last saw it: the host's value at
    /// the start (`config.options.provider_state`), then each report of a provider.
    pub(crate) provider_state: Option<ProviderState>,
    pub(crate) provider_state_changed: bool,
    /// Fallbacks skipped when the chain surfaced a failure.
    pub(crate) skipped_fallbacks: Vec<mixdog_protocol::SkippedFallback>,
    /// How many times calls have left the session's transcript: the ids of the calls that enter it say so
    /// ([`crate::repair::ToolCallIds::in_session`]). The session's count, the transcript's and the run's own, whichever
    /// is highest.
    pub(crate) call_epoch: u64,
    /// The stream of the last exchange, kept while its provider's run waits for the batch's results
    /// ([`crate::send::keeps_its_run`]): the next exchange writes them back on that run, and the run ends with this turn.
    pub(crate) open_run: std::sync::Mutex<Option<Box<dyn mixdog_core_api::domain::provider::ModelStream>>>,
}

/// ``reasoningUsage(usage)``: the generation tokens the provider reported, ``None`` when it reported
/// none (missing is not zero), and whether the figure is complete. A reported count wins; otherwise
/// the provider's raw usage is searched under the names providers use.
pub(crate) fn reasoning_usage(usage: &Usage) -> (Option<u64>, bool) {
    let count = |v: &mixdog_protocol::JsonValue| v.as_u64().or_else(|| v.as_f64().filter(|f| *f >= 0.0 && f.fract() == 0.0).map(|f| f as u64));
    let found = if usage.reasoning_tokens.is_some() {
        usage.reasoning_tokens
    } else {
        usage.raw.as_ref().and_then(|raw| {
            [
                &["output_tokens_details", "reasoning_tokens"][..],
                &["output_tokens_details", "thinking_tokens"],
                &["completion_tokens_details", "reasoning_tokens"],
                &["completion_tokens_details", "thinking_tokens"],
                &["thinking_tokens"],
                &["thinkingTokens"],
                &["thoughtsTokenCount"],
                &["thoughts_token_count"],
            ]
            .iter()
            .find_map(|path| path.iter().try_fold(raw, |v, key| v.get(*key)).and_then(count))
        })
    };
    // A carried figure keeps its completeness (`reasoningTokensComplete !== false`); one found in
    // the raw usage is complete.
    (found, found.is_some() && !(usage.reasoning_tokens.is_some() && usage.reasoning_incomplete))
}

pub(crate) fn add_usage(total: Option<Usage>, next: &Usage) -> Usage {
    let Some(mut total) = total else {
        return next.clone();
    };
    total.input_tokens += next.input_tokens;
    total.output_tokens += next.output_tokens;
    total.cache_read_tokens += next.cache_read_tokens;
    total.cache_write_tokens += next.cache_write_tokens;
    total.cache_write_1h_tokens += next.cache_write_1h_tokens;
    total.combine_reasoning(next);
    total.raw = next.raw.clone().or(total.raw);
    total
}

impl Run {
    #[allow(clippy::too_many_arguments, reason = "the run's independent collaborators, each supplied by the caller")]
    pub fn new(
        env: RunEnv,
        cancel: CancellationToken,
        provider: Arc<dyn ProviderAdapter>,
        tools: ToolSet,
        tool_env: ToolEnv,
        config: RunConfig,
        messages: Vec<AgentMessage>,
        carry: RunCarry,
    ) -> Self {
        let model = config.model.clone();
        let retry = RetryStates::new(&model);
        let provider_state = config.options.provider_state.clone();
        let cache_break_intent = config.cache_break_intent.clone();
        let context = crate::boundary::ContextReading { tokens: config.compact.as_ref().and_then(|c| c.last_context_tokens), stale_after_compact: false };
        let call_epoch = env.sink.call_epoch().max(crate::repair::ToolCallIds::epoch_in(&messages));
        // The transcript can say more than the session kept (a rewrite whose save failed before a restart, a copied
        // conversation): the session counts no lower from here on.
        if call_epoch > env.sink.call_epoch() {
            env.sink.calls_left(call_epoch);
        }
        Self {
            call_epoch,
            open_run: std::sync::Mutex::new(None),
            provider_state,
            provider_state_changed: false,
            step: crate::execution::Step::over(&tool_env.progress, &cancel),
            env,
            provider_turn: cancel.child_token().drop_guard(),
            cancel,
            provider,
            tools,
            tool_env,
            model,
            route_provider: None,
            messages,
            config,
            iterations: 0,
            tool_calls_total: 0,
            turn_limit_noticed: false,
            turn_limit_ended: false,
            last_usage: None,
            chat_usage: None,
            summaries: Vec::new(),
            first_turn_usage: None,
            response: None,
            last_streamed_chars: 0,
            attempt_kept_units: 0,
            context_overflow_retry_used: false,
            size_refusal_retry_used: false,
            reactive_overflow_error: None,
            retry,
            sends: 0,
            exchanges: 0,
            outage_since_ms: None,
            max_output_override: None,
            tool_batch_just_completed: false,
            pending_skill_prompts: Vec::new(),
            skill_updates_checked: false,
            unsaved: None,
            mark_unsaved: false,
            context,
            baseline: None,
            reanchored: false,
            last_request: None,
            checked_transcript: None,
            request_started_ms: 0,
            cache_attempt_started_ms: 0,
            cache_dispatches: Default::default(),
            iteration_started_ms: 0,
            send_started_ms: 0,
            last_tool_batch_ended_ms: None,
            send_group: None,
            question_transport: None,
            send_identity: Default::default(),
            side_ticket: None,
            cache_break_intent,
            guard_candidate: None,
            prefix_guard_cache: crate::prefix_guard::SnapshotCache::default(),
            prepared_transcript: None,
            irreducible_compact: None,
            cache_break_keys: std::collections::HashSet::new(),
            no_tool: NoToolState::default(),
            carry,
            shared_repeat: None,
            quiet_compact_retry_used: false,
            compaction_guard: crate::limits::CompactionGuard::default(),
            model_notice_injected_this_iteration: false,
            eager: std::collections::HashMap::new(),
            eager_settles: std::collections::HashMap::new(),
            settle_gate: tokio::sync::watch::Sender::new(true),
            eager_started: Vec::new(),
            barriers: crate::barriers::Barriers::default(),
            streamed_ids: std::collections::HashSet::new(),
            last_reminder: None,
            dropped_tools: std::collections::HashMap::new(),
            image_choices_refusal: None,
            fixed_surface: None,
            sent_tools: Default::default(),
            reissue: None,
            readmitting: false,
            replay_repair_used: false,
            tool_schema_drop_used: false,
            step_effort: None,
            auto_effort_steps: 0,
            unprojected: false,
            outside: false,
            answer_by: Default::default(),
            response_number: crate::batch::next_response(),
            disk_stop: Arc::default(),
            computer_coordinate_space: None,
            ignore_user_input_wake: false,
            mirrored_plan: false,
            background: None,
            served_model: None,
            skipped_fallbacks: Vec::new(),
        }
    }

    /// Sets the effort judge after construction (tests; hosts set RunEnv).
    pub fn set_step_judge(&mut self, judge: Arc<dyn crate::step_effort::StepEffortJudge>) {
        self.env.step_judge = Some(judge);
    }

    pub fn with_compaction_limit(mut self, limit: u32) -> Self {
        self.compaction_guard = crate::limits::CompactionGuard::new(limit);
        self
    }

    pub fn with_compaction_guard(mut self, guard: crate::limits::CompactionGuard) -> Self {
        self.compaction_guard = guard;
        self
    }

    pub(crate) fn with_shared_repeat(mut self, repeat: Arc<std::sync::Mutex<crate::tools::RepeatGuards>>) -> Self {
        self.shared_repeat = Some(repeat);
        self
    }

    pub(crate) fn with_repeat<R>(&mut self, f: impl FnOnce(&mut crate::tools::RepeatGuards) -> R) -> R {
        if let Some(shared) = &self.shared_repeat {
            let mut guard = shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            f(&mut guard)
        } else {
            f(&mut self.carry.repeat)
        }
    }

    pub(crate) fn with_repeat_ref<R>(&self, f: impl FnOnce(&crate::tools::RepeatGuards) -> R) -> R {
        if let Some(shared) = &self.shared_repeat {
            let guard = shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            f(&guard)
        } else {
            f(&self.carry.repeat)
        }
    }

    /// Sets the artifact store after construction (tests; hosts set `RunEnv`).
    pub fn set_artifact_store(&mut self, store: Arc<dyn crate::offload::ArtifactStore>) {
        self.env.artifacts = Some(store);
    }

    pub(crate) fn emit(&self, event: RunEvent) {
        self.env.observer.event(event);
    }

    pub(crate) fn throw_if_aborted(&self) -> Result<(), AgentError> {
        if self.cancel.is_cancelled() { Err(AgentError::Aborted) } else { Ok(()) }
    }

    /// Appends to the model context and queues the message for durability.
    pub(crate) async fn push(&mut self, mut message: AgentMessage) -> Result<Ticket, AgentError> {
        // An assistant message is stored under an id; the message the run keeps is the one stored, so it has that id from
        // here on. Given only to the row, the same message was addressed by its place while its run lasted and by the id
        // once read back, and an image choice saved under the first no longer found it.
        if message.role() == mixdog_core_api::domain::provider::Role::Assistant && message.message_id.is_none() {
            message.message_id = Some(self.env.sink.message_id()).filter(|id| !id.is_empty());
        }
        let ticket = self.env.sink.commit(&message).await.map_err(AgentError::Commit)?;
        self.messages.push(message);
        self.unsaved = Some(ticket);
        Ok(ticket)
    }

    /// Takes the host's queued input for this boundary and appends it to the
    /// transcript. Returns whether anything was injected.
    pub(crate) async fn drain_steering(&mut self, stage: DrainStage, max_priority: Priority) -> Result<bool, AgentError> {
        let merged = self.take_steering(stage, max_priority).await?;
        if merged.is_empty() {
            return Ok(false);
        }
        self.inject_steering(merged, stage).await?;
        Ok(true)
    }

    /// The normalized entries a drain yields; nothing is appended yet, so the
    /// terminal boundary can commit the ended answer first. Dropping the handle
    /// without injecting releases any underlying host reservation.
    pub(crate) async fn take_steering(&self, stage: DrainStage, max_priority: Priority) -> Result<TakenSteering, AgentError> {
        let drained = or_cancelled(&self.cancel, self.env.steer.take(DrainRequest { stage, max_priority })).await.ok_or(AgentError::Aborted)?;
        let merged: Vec<steer::Merged> = drained.entries.iter().filter_map(steer::normalize).collect();
        if merged.is_empty() {
            if let Some(batch) = drained.batch {
                batch.commit(Vec::new()).await.map_err(steer_commit_error)?;
            }
            return Ok(TakenSteering { merged, batch: None });
        }
        Ok(TakenSteering { merged, batch: drained.batch })
    }

    pub(crate) async fn inject_steering(&mut self, taken: TakenSteering, stage: DrainStage) -> Result<(), AgentError> {
        if let Some(turn) = self.no_tool.notice_turn
            && !taken.merged.iter().all(|entry| entry.task_notification && turn.keeps(entry.execution.as_ref().and_then(|execution| execution.get("id"))))
        {
            self.no_tool.notice_turn = None;
        }
        if let Some(batch) = taken.batch {
            let mut prepared = Vec::with_capacity(taken.merged.len());
            let mut messages = Vec::with_capacity(taken.merged.len());
            for entry in taken.merged {
                let now = self.env.clock.now_ms();
                let sink = Arc::clone(&self.env.sink);
                let prompt = (!entry.task_notification).then(|| entry.content.clone());
                let (message, event) = steer::inject(entry, stage, now, move || sink.message_id());
                messages.push(message.clone());
                prepared.push((message, prompt, event));
            }
            let ticket = batch.commit(messages).await.map_err(steer_commit_error)?;
            if let Some(ticket) = ticket {
                self.unsaved = Some(ticket);
            }
            for (message, prompt, event) in prepared {
                let queued = prompt.as_ref().map(|_| message.clone());
                self.messages.push(message);
                self.note_injected_steering(prompt.zip(queued), ticket, event);
            }
        } else {
            for entry in taken.merged {
                let now = self.env.clock.now_ms();
                let sink = Arc::clone(&self.env.sink);
                let prompt = (!entry.task_notification).then(|| entry.content.clone());
                let (message, event) = steer::inject(entry, stage, now, move || sink.message_id());
                let queued = prompt.as_ref().map(|_| message.clone());
                let ticket = self.push(message).await?;
                self.note_injected_steering(prompt.zip(queued), Some(ticket), event);
            }
        }
        // Input taken into the turn at any boundary is new work to answer.
        self.no_tool.note_new_input();
        Ok(())
    }

    fn note_injected_steering(
        &mut self,
        prompt: Option<(mixdog_core_api::domain::provider::Content, AgentMessage)>,
        ticket: Option<Ticket>,
        event: crate::env::SteerInjected,
    ) {
        if let Some((content, queued)) = prompt {
            if queued.typed {
                self.env.guards.note_user_input();
            }
            self.pending_skill_prompts.push((content, false, queued, ticket));
        }
        self.emit(RunEvent::SteerInjected(event));
    }

    /// The loop. Completion, cancellation and terminal failures end it.
    #[allow(clippy::result_large_err, reason = "Preserve the canonical structured provider/tool/run failure by value without boxing or changing this API")]
    pub async fn run(mut self) -> Result<RunOutput, RunFailure> {
        // An explicit request asks for a current answer: the account pool re-measures quota it recorded as exhausted
        // instead of refusing from the old reading, once per loop entry and not per provider round.
        self.provider.begin_loop();
        let seeded = self.config.effort.as_ref().and_then(|wiring| wiring.route.seed.as_ref()).map(|seed| seed.effort.clone());
        self.emit(RunEvent::TurnEffort(seeded));
        match self.drive_boxed().await {
            Ok(()) => Ok(self.finish()),
            Err(error) => Err(RunFailure {
                error,
                carried_report: self.no_tool.ended_report(),
                provider: self.provider.id().as_str().to_owned(),
                transcript: self.messages,
                carry: self.carry,
                skipped_fallbacks: self.skipped_fallbacks,
                summaries: self.summaries,
                stop_continuations: self.no_tool.stop_continuations,
            }),
        }
    }

    #[inline(never)]
    fn drive_boxed(&mut self) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), AgentError>> + Send + '_>> {
        Box::pin(self.drive())
    }

    #[inline(never)]
    fn send_provider_request_boxed(&mut self) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<crate::send::SendResult, AgentError>> + Send + '_>> {
        Box::pin(self.send_provider_request())
    }

    async fn drive(&mut self) -> Result<(), AgentError> {
        loop {
            self.begin_iteration().await?;
            self.until_saved().await?;
            let response = match self.send_provider_request_boxed().await? {
                crate::send::SendResult::RetryRound => continue,
                crate::send::SendResult::Proceed(response) => *response,
            };
            self.settle_send(&response)?;
            // A turn that said something to the user is one with an answer, whoever started it.
            if response.has_content() {
                self.no_tool.notice_turn = None;
            }
            self.consider_summary_prep();
            if crate::no_tool::deadline_reached(response.stop.as_ref()) {
                return self.end_at_deadline(response).await;
            }
            // A turn without client tool calls is not automatically the final
            // answer: each case owns a bounded recovery ladder.
            if response.tool_calls.is_empty() {
                match self.resolve_no_tool(response).await? {
                    crate::no_tool::Outcome::Continue => continue,
                    crate::no_tool::Outcome::Break(response) => {
                        // Every completed turn asks the Stop hooks once (B-5); the normal finish already did.
                        if !self.no_tool.stop_asked {
                            self.hold_stop(None).await?;
                        }
                        self.response = Some(*response);
                        return Ok(());
                    }
                }
            }
            self.run_tool_phase(response).await?;
            // A capped turn that kept calling tools after it was told to reply
            // ends here with no reply, keeping the answers it went past.
            if self.turn_limit_ended {
                self.until_saved().await?;
                let response = self.response.take().unwrap_or_default();
                let ended = ModelResponse { content: String::new(), tool_calls: Vec::new(), ..response };
                self.response = Some(self.no_tool.finalize(ended));
                if !self.no_tool.stop_asked {
                    self.hold_stop(None).await?;
                }
                return Ok(());
            }
        }
    }

    /// Opens an iteration: steering after a tool batch, explicit skill
    /// selection, the request boundary and the per-request options.
    async fn begin_iteration(&mut self) -> Result<(), AgentError> {
        self.iteration_started_ms = self.env.clock.now_ms();
        self.throw_if_aborted()?;
        if let Some(ticket) = self.config.first_request_after.take() {
            self.until_durable(ticket).await?;
        }
        if self.tool_batch_just_completed {
            self.drain_steering(DrainStage::PreSend, Priority::Next).await?;
            self.tool_batch_just_completed = false;
        }
        if std::mem::take(&mut self.config.select_input_skills)
            && let Some(input) = self.messages.last()
        {
            self.pending_skill_prompts.insert(0, (input.message.content.clone(), true, input.clone(), None));
        }
        if let Some(skills) = self.env.skills.clone() {
            for (content, initial, message, ticket) in std::mem::take(&mut self.pending_skill_prompts) {
                let before = self.messages.len();
                let applied = skills.select(&content, initial, message.typed, &mut self.messages).await;
                let added: Vec<AgentMessage> = self.messages[before..].to_vec();
                for added in &added {
                    self.env.sink.commit(added).await.map_err(AgentError::Commit)?;
                }
                if !applied.is_empty() {
                    if let Some(ticket) = ticket {
                        self.until_durable(ticket).await?;
                    }
                    self.env.sink.skills_applied(&message, &applied).await;
                }
                self.throw_if_aborted()?;
            }
            if !std::mem::replace(&mut self.skill_updates_checked, true) {
                for notice in skills.update_notices(&self.messages).await {
                    self.messages.push(notice.clone());
                    self.env.sink.commit(&notice).await.map_err(AgentError::Commit)?;
                }
                self.throw_if_aborted()?;
            }
        } else {
            self.pending_skill_prompts.clear();
        }
        self.reconsider_route().await?;
        self.prepare_request_boundary().await?;
        self.apply_step_effort().await?;
        self.options_for_next_request();
        self.model_notice_injected_this_iteration |= self.inject_compaction_limit_model_notice().await?;
        Ok(())
    }

    fn options_for_next_request(&mut self) {
        let next = self.iterations + 1;
        let options = &mut self.config.options;
        options.iteration = next;
        // A capped turn told to reply may only answer.
        options.tool_choice = self.turn_limit_noticed.then(|| "none".to_owned());
    }

    /// Folds a completed send into the state: usage, baselines, budgets.
    fn settle_send(&mut self, response: &ModelResponse) -> Result<(), AgentError> {
        self.context_overflow_retry_used = false;
        self.size_refusal_retry_used = false;
        self.reactive_overflow_error = None;
        self.model_notice_injected_this_iteration = false;
        self.iterations += 1;
        self.compaction_guard.record_round();
        let model = if response.model.is_empty() { self.model.clone() } else { response.model.clone() };
        if let Some(log) = &self.env.failures {
            let sent_at = self.send_started_ms;
            log.provider_send(crate::env::ProviderSend {
                iteration: self.iterations,
                send_ms: self.env.clock.now_ms() - sent_at,
                pre_send_ms: sent_at - self.iteration_started_ms,
                tool_resume_ms: self.last_tool_batch_ended_ms.map(|ended| sent_at - ended),
                message_count: self.messages.len(),
            });
            log.request_usage(crate::env::RequestUsage {
                iteration: self.iterations,
                provider: self.provider.id().to_string(),
                model: model.clone(),
                requested_model: self.model.clone(),
                source_type: self.config.options.request_kind.clone(),
                usage: response.usage.clone(),
            });
        }
        let had_usage = self.last_usage.is_some();
        self.last_usage = Some(add_usage(self.last_usage.take(), &response.usage));
        self.chat_usage = Some(add_usage(self.chat_usage.take(), &response.usage));
        if !had_usage {
            self.first_turn_usage = self.last_usage.clone();
        }
        let input_excludes_cache = self.input_excludes_cache();
        if crate::cache_observation::is_anthropic(self.provider.id().as_str()) && !crate::cache_observation::has_prompt(&response.usage) {
            self.baseline = None;
            self.context = crate::boundary::ContextReading { tokens: None, stale_after_compact: true };
        } else {
            self.record_baseline(&response.usage, input_excludes_cache);
            self.context.measure(&response.usage, input_excludes_cache);
        }
        self.throw_if_aborted()?;
        let (reasoning_tokens, reasoning_tokens_complete) = reasoning_usage(&response.usage);
        let delta = UsageDelta {
            model,
            requested_model: self.model.clone(),
            delta_tool_calls: response.tool_calls.len() as u64,
            request_ms: response.request_ms.unwrap_or_else(|| (self.env.clock.now_ms() - self.request_started_ms).max(0) as u64),
            delta_prompt: crate::boundary::prompt_tokens(&response.usage, input_excludes_cache),
            input_excludes_cache,
            send_tools: self.sent_tools(),
            reasoning_tokens,
            reasoning_tokens_complete,
            outgoing: self.outgoing_transcript(),
            sent_at_ms: self.request_started_ms,
            tail_book: self.config.options.tail_gate.as_ref().and_then(|gate| gate.0.snapshot()),
        };
        self.emit(RunEvent::Usage { iteration: self.iterations, usage: response.usage.clone(), delta });
        self.served_model = (!response.model.is_empty()).then(|| response.model.clone());
        self.response = Some(response.clone());
        Ok(())
    }

    /// The tools of the latest request, as one allocation its usage's listeners share: the frozen surface when the request
    /// carried it unchanged, else the snapshot already taken of the same tools, else a new one. Taken when a usage is told,
    /// so a request that yields none (a schema rejection retried) copies nothing.
    fn sent_tools(&mut self) -> Arc<[mixdog_core_api::domain::provider::ToolDefinition]> {
        let Some(request) = &self.last_request else { return Default::default() };
        match &self.fixed_surface {
            Some(surface) if **surface == *request.tools => self.sent_tools = surface.clone(),
            _ if *self.sent_tools == *request.tools => {}
            _ => self.sent_tools = request.tools.clone().into(),
        }
        self.sent_tools.clone()
    }

    /// `providerInputExcludesCache` of the adapter the run sends through now: a fallback replaces `self.provider`, so the
    /// convention is read where each usage is produced and travels with it.
    pub(crate) fn input_excludes_cache(&self) -> bool {
        mixdog_ai::registry::accounted::adapter_input_excludes_cache(&*self.provider)
    }

    fn finish(self) -> RunOutput {
        let input_excludes_cache = self.input_excludes_cache();
        let reaction_answers = self.reaction_answers_latest();
        let report_stands = self.no_tool.report_stands();
        let unasked = self.no_tool.notice_turn.is_some();
        let response = self.response.unwrap_or_default();
        let last_turn_usage = response.usage.clone();
        let usage = self.last_usage.unwrap_or_else(|| last_turn_usage.clone());
        let chat_usage = self.chat_usage.unwrap_or_else(|| last_turn_usage.clone());
        let first_turn_usage = self.first_turn_usage.clone().unwrap_or_else(|| last_turn_usage.clone());
        let usage_segments =
            self.env.route.as_ref().map(|route| route.usage_segments(&usage, (&self.provider.id().to_string(), &self.model))).unwrap_or_default();
        let mut termination = classify_termination(&response, self.config.hidden_agent);
        // A reaction-only turn is a successful completion, never an empty
        // finish; so is an empty end after a kept answer only todo bookkeeping
        // followed, and one of a turn nobody asked anything.
        let mut reaction_completed = false;
        if termination == Some(Termination::Empty) && (reaction_answers || report_stands) {
            reaction_completed = reaction_answers;
            termination = None;
        } else if unasked
            && crate::response::ends_turn(response.stop.as_ref())
            && !response.has_content()
            && matches!(termination, None | Some(Termination::Empty))
        {
            let answered = response.report_content.as_deref().is_some_and(|report| !mixdog_js::js_trim(report).is_empty());
            termination = (!answered).then_some(Termination::Quiet);
        }
        RunOutput {
            input_excludes_cache,
            reaction_completed,
            termination,
            usage,
            chat_usage,
            summaries: self.summaries,
            last_turn_usage,
            first_turn_usage,
            iterations: self.iterations,
            tool_calls_total: self.tool_calls_total,
            provider_continuations: self.no_tool.provider_continuations(),
            transcript: self.messages,
            carry: self.carry,
            provider_state: self.provider_state_changed.then_some(self.provider_state).flatten(),
            usage_segments,
            last_reminder: self.last_reminder,
            response,
        }
    }

    pub(crate) fn turn_limits(&self) -> Option<&TurnLimits> {
        self.config.limits.as_ref()
    }

    /// Settles the caps after a tool batch: `overrun` (the batch came after
    /// the turn was told to reply) ends the turn; otherwise a reached cap
    /// tells the model once to reply.
    pub(crate) async fn settle_turn_limits(&mut self, overrun: bool) -> Result<(), AgentError> {
        if overrun {
            self.turn_limit_ended = true;
            return Ok(());
        }
        if self.turn_limit_noticed {
            return Ok(());
        }
        let now = self.env.clock.now_ms();
        let rounds = self.iterations - self.question_transport.as_ref().map_or(0, |t| t.sibling_steps);
        let notice = limits::notice_if_reached(self.turn_limits(), self.tool_calls_total, u64::from(rounds), now);
        if let Some(notice) = notice {
            self.turn_limit_noticed = true;
            self.push(notice).await?;
        }
        Ok(())
    }

    pub(crate) async fn until_durable(&self, ticket: Ticket) -> Result<(), AgentError> {
        or_cancelled(&self.cancel, self.env.sink.durable(ticket)).await.ok_or(AgentError::Aborted)
    }

    /// The rows pushed since the last send are on disk.
    pub(crate) async fn until_saved(&mut self) -> Result<(), AgentError> {
        match self.unsaved.take() {
            Some(ticket) => self.until_durable(ticket).await,
            None => Ok(()),
        }
    }
}

impl Run {
    /// The transcript the round's request carried, for its usage report: the pre-send check's copy when it still equals
    /// the transcript (comparing allocates nothing), else a copy of it.
    fn outgoing_transcript(&mut self) -> Arc<[AgentMessage]> {
        match self.checked_transcript.take() {
            Some(checked) if *checked == *self.messages => checked,
            _ => Arc::from(self.messages.as_slice()),
        }
    }
}

#[cfg(test)]
mod tail_ttl_tests {
    use super::CacheReadings;
    use serde_json::json;

    fn header(provider: &str, messages: Option<&str>) -> serde_json::Map<String, serde_json::Value> {
        let mut header = serde_json::Map::new();
        header.insert("provider".into(), json!(provider));
        if let Some(messages) = messages {
            header.insert("providerCacheOpts".into(), json!({ "cacheStrategy": { "tools": "none", "system": "1h", "tier3": "1h", "messages": messages } }));
        }
        header
    }

    /// Six minutes after the last send, against the lifetime the tail is written with.
    fn expired_at_six_minutes(header: &serde_json::Map<String, serde_json::Value>) -> bool {
        CacheReadings::messages_ttl(header).is_some_and(|ttl| 6 * 60_000 > ttl)
    }

    #[test]
    fn the_expired_tail_rule_reads_the_strategy_the_requests_are_written_with() {
        assert!(!expired_at_six_minutes(&header("openrouter", Some("1h"))), "an OpenRouter Claude tail of an hour is alive");
        assert!(!expired_at_six_minutes(&header("anthropic-oauth", Some("1h"))));
        assert!(expired_at_six_minutes(&header("openrouter", Some("5m"))), "a route left at 5 minutes has expired");
        assert!(expired_at_six_minutes(&header("anthropic", Some("5m"))));
        assert_eq!(CacheReadings::messages_ttl(&header("anthropic", Some("none"))), None);
        assert_eq!(CacheReadings::messages_ttl(&header("openrouter", None)), None, "a gateway without a stamped strategy writes no tail");
        assert_eq!(CacheReadings::messages_ttl(&header("openai", Some("1h"))), None, "OpenAI writes no tail breakpoint");
    }
}

#[cfg(test)]
mod retry_states_tests {
    use mixdog_core_api::domain::provider::{DeliveryState, ProviderError, TransportFault};
    use mixdog_core_api::domain::retry::{JitterSamples, RetryClass, RetryDecider, RetryPolicy, Verdict};

    use super::RetryStates;

    #[test]
    fn storing_request_retries_carries_sequence_count_to_connection_without_changing_row_base() {
        let mut states = RetryStates::new("m");
        let policy = RetryPolicy::codex_default();
        let error = ProviderError::transport(TransportFault::Connect { os_code: None }, DeliveryState::NotSent);
        let samples = JitterSamples { step: 0.5, advice: 0.5 };

        let decision = mixdog_ai::retry::StandardRetryDecider.verdict(&error, states.get(RetryClass::Request), &policy, samples);
        assert!(matches!(decision.verdict, Verdict::Retry { .. }));
        states.store(decision.next);

        assert_eq!(states.sequence_retries(), 1);
        assert_eq!(states.get(RetryClass::Request).count(None).retries, 1);
        assert_eq!(states.get(RetryClass::Connection).count(None).retries, 0);
        assert_eq!(mixdog_ai::retry::sequence_retries(states.get(RetryClass::Connection)), 1);
    }
}
