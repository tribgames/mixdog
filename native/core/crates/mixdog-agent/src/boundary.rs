//! The request boundary: transcript repair, then the pre-send compaction pass
//! until the transcript stops changing. The loop owns when compaction runs and
//! what adopting its result resets; the [`Compactor`](crate::env::Compactor)
//! owns what the new transcript contains.

use mixdog_core_api::domain::cache_tail::Resolution;
use mixdog_core_api::domain::cache_tail::RewriteLease;
use mixdog_core_api::domain::provider::Role;
use mixdog_core_api::domain::provider::ToolDefinition;
use mixdog_core_api::domain::provider::Usage;

use crate::compact::fresh::antigravity_fresh_replay_limit;
use crate::compact::fresh::projected_fresh_replay_bytes;
use crate::compact::triggers::MediaExcess;

use crate::env::Clock;
use crate::env::CompactError;
use crate::env::CompactEvent;
use crate::env::CompactOutput;
use crate::env::CompactPass;
use crate::env::CompactRequest;
use crate::env::CompactStatus;
use crate::env::CompactTrigger;
use crate::env::Compactor;
use crate::env::Dropped;
use crate::env::PassStage;
use crate::env::Rewrite;
use crate::env::RunEvent;
use crate::env::SessionPressure;
use crate::env::Stage;
use crate::env::SummarySpend;
use crate::env::SummarySpendLog;
use crate::env::or_cancelled;
use crate::message::AgentMessage;
use crate::repair::repair_before_send;
use crate::run::AgentError;
use crate::run::CompactFailure;
use crate::run::ContextOverflow;
use crate::run::Run;
use crate::run::add_usage;

mod memo;

pub(crate) use memo::IrreducibleCompactKey;
pub(crate) use memo::PreparedTranscriptKey;
use memo::eval_reduces_memo;

/// The billed summary requests of a pass, whether it succeeded, failed or was dropped on the cancel. A summary source
/// that enters no request has its pass's usage counted as one request on the route it names.
fn summary_spends(spent: &SummarySpendLog, outcome: &Option<Result<CompactOutput, CompactError>>) -> Vec<SummarySpend> {
    let mut spends = spent.take();
    if spends.is_empty()
        && let Some(Ok(output)) = outcome
        && let Some(usage) = &output.usage
    {
        spends.push(SummarySpend {
            usage: usage.clone(),
            input_excludes_cache: output.input_excludes_cache,
            route: output.summary_route.clone(),
            fast: false,
            effort: None,
            response_model: None,
            cache_strategy: None,
            duration_ms: output.summary_ms,
        });
    }
    spends
}

/// How a decided compaction stage ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Ran {
    Changed,
    Unchanged,
    /// Agent mode's one quiet retry of a failed compaction: the send goes on with the transcript as it is.
    QuietFailure,
}

enum BeforeSend {
    Ready,
    Rewritten,
    Rerouted,
}

/// Post-compaction target: this share of the boundary.
const CONTEXT_SHARE_RATIO: f64 = 0.15;
const COMPACT_TARGET_MIN_TOKENS: u64 = 4_000;
const MAX_BUFFER_RATIO: f64 = 0.25;
/// Share of the model's whole window automatic compaction keeps free, whatever window the session chose.
const MODEL_WINDOW_HEADROOM_RATIO: f64 = 0.05;
/// The least headroom automatic compaction keeps free on a model whose window can spare it.
const MODEL_WINDOW_HEADROOM_FLOOR_TOKENS: u64 = 30_000;

/// The highest trigger automatic compaction allows on a model whose whole window is `model_window`: the window less the
/// larger of 5% of it and 30,000 tokens. A window the floor would take half of or more keeps only its 5%.
pub fn model_window_trigger_cap(model_window: u64) -> u64 {
    let share = (model_window as f64 * MODEL_WINDOW_HEADROOM_RATIO).floor() as u64;
    let headroom = if MODEL_WINDOW_HEADROOM_FLOOR_TOKENS.saturating_mul(2) >= model_window { share } else { share.max(MODEL_WINDOW_HEADROOM_FLOOR_TOKENS) };
    model_window.saturating_sub(headroom).max(1)
}

/// The trigger the model's headroom allows ([`model_window_trigger_cap`]), never below the size a compaction leaves
/// (`target_tokens`) plus the gap kept above it: a lower trigger would compact again on every send.
pub fn headroom_trigger_cap(model_window: u64, target_tokens: u64, margin: u64) -> u64 {
    model_window_trigger_cap(model_window).max(target_tokens.saturating_add(margin))
}

/// The share of the trigger a session may run past it while its summary is written.
const OVERRUN_SHARE: f64 = 0.1;

/// How far past `trigger` requests may leave while a summary is written: never into the least headroom of the model.
fn overrun_tokens(trigger: u64, model_window: u64, configured_reserve: u64) -> u64 {
    let most = model_window_trigger_cap(model_window).max(model_window.saturating_sub(MODEL_WINDOW_HEADROOM_FLOOR_TOKENS));
    let room = most.saturating_sub(configured_reserve).saturating_sub(trigger);
    ((trigger as f64 * OVERRUN_SHARE) as u64).min(crate::compact::prep::PREP_WRITING_TOKENS).min(room)
}

/// Told of a rewrite of the transcript the store did not take, which ends the turn.
const REWRITE_UNSTORED: &str = "The compacted conversation could not be saved.";

/// Minimum share of the compaction trigger before an expired cache compacts a session.
const COLD_COMPACT_MIN_CONTEXT_PERCENT: f64 = 10.0;

/// Everything the policy is resolved from; the host reads config and the
/// route's catalog row into it.
#[derive(Clone, Debug, Default)]
pub struct CompactSettings {
    pub auto: bool,
    /// A delegated agent: its trigger keeps the established precedence.
    pub agent_owner: bool,
    /// The session's prompt is rebuilt after a compaction: what a settings notice told is in it.
    pub prompt_rebuilt: bool,
    /// The summary is written in the background near the trigger and swapped in at it (`compaction.precompute`).
    pub precompute: bool,
    /// An idle session's summary is written before its cache expires, for the auto-clear (`compaction.idlePrecompute`).
    pub idle_precompute: bool,
    pub context_window: Option<u64>,
    /// The model's whole window, whatever share of it the session chose; `None` when unknown.
    pub model_window: Option<u64>,
    pub explicit_boundary: Option<u64>,
    /// An explicit limit below the boundary wins as the trigger.
    pub auto_limit: Option<u64>,
    pub buffer_tokens: u64,
    pub buffer_ratio: f64,
    /// Operator headroom (`compaction.reservedTokens`).
    pub configured_reserve_tokens: u64,
    /// Tool-schema share of every request.
    pub request_reserve_tokens: u64,
    pub target_tokens: Option<u64>,
    pub target_ratio: Option<f64>,
    pub target_min_tokens: Option<u64>,
    /// Provider token-count calibration (1.0 when the estimate is exact).
    pub token_calibration: f64,
    /// The session's last measured context footprint when the run starts (`session.lastContextTokens`);
    /// `None` when it has none or it was invalidated.
    pub last_context_tokens: Option<u64>,
    /// `handoffTimeoutMs`'s stated part: how long a pass's summary may take. `None`: the 10-minute default.
    pub handoff_timeout_ms: Option<u64>,
}

/// `session.lastContextTokens` and `lastContextTokensStaleAfterCompact`: the provider's last
/// measured context footprint, which the compact marker shows as its before count.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ContextReading {
    pub tokens: Option<u64>,
    pub stale_after_compact: bool,
}

/// The whole prompt of a call (Node's `promptTokens`): its input, plus the cache reads and writes when the provider's input
/// leaves them out.
pub fn prompt_tokens(usage: &Usage, input_excludes_cache: bool) -> u64 {
    if input_excludes_cache { usage.input_tokens + usage.cache_read_tokens + usage.cache_write_tokens } else { usage.input_tokens }
}

impl ContextReading {
    /// `compactDisplayBeforeTokens`: the live reading, else the pass's own `fallback`.
    pub fn display_before(&self, fallback: u64) -> u64 {
        match self.tokens.filter(|t| *t > 0) {
            Some(tokens) if !self.stale_after_compact => tokens,
            _ => fallback,
        }
    }

    /// `recordLastContextTokens` for one model call: the prompt the call measured (a provider whose
    /// input leaves the cache out, `input_excludes_cache`, has its cache reads and writes added back);
    /// no prompt leaves the window unknown until the next measured call.
    pub fn measure(&mut self, usage: &Usage, input_excludes_cache: bool) {
        use crate::compact::pressure::ContextSize;
        *self = match crate::compact::pressure::context_size(usage, input_excludes_cache) {
            ContextSize::Prompt(tokens) | ContextSize::Occupancy(tokens) => Self { tokens: Some(tokens), stale_after_compact: false },
            ContextSize::Unknown => Self { tokens: None, stale_after_compact: true },
        };
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CompactPolicy {
    pub boundary_tokens: u64,
    pub trigger_tokens: u64,
    /// How far past the trigger requests may leave while the session's summary is still being written.
    pub overrun_tokens: u64,
    pub reserve_tokens: u64,
    pub request_reserve_tokens: u64,
    pub configured_reserve_tokens: u64,
    pub target_tokens: u64,
    /// The reserve cannot leave any post-compact headroom: compact once only.
    pub single_shot: bool,
    /// The session's window; `None` when it states none (Node's `policy.contextWindow` is null then,
    /// and each consumer falls back to the boundary itself).
    pub context_window: Option<u64>,
    pub token_calibration: f64,
    pub sizes: crate::compact::sizes::CompactSizes,
}

fn positive(value: Option<u64>) -> Option<u64> {
    value.filter(|v| *v > 0)
}

impl CompactPolicy {
    /// `None` when automatic compaction is off or no boundary is known.
    pub fn resolve(s: &CompactSettings) -> Option<Self> {
        if !s.auto {
            return None;
        }
        let window = positive(s.context_window);
        let boundary = match (positive(s.explicit_boundary), window) {
            (Some(explicit), Some(window)) => explicit.min(window),
            (Some(explicit), None) => explicit,
            (None, Some(window)) => window,
            (None, None) => positive(s.auto_limit)?,
        };
        let calibration = if s.token_calibration > 0.0 { s.token_calibration } else { 1.0 };
        let cap = (boundary as f64 * MAX_BUFFER_RATIO).floor() as u64;
        let buffer = if s.buffer_tokens > 0 { s.buffer_tokens.min(cap) } else { ((boundary as f64 * s.buffer_ratio.max(0.0)).floor() as u64).min(cap) };
        let explicit_limit = positive(s.auto_limit).filter(|limit| *limit < boundary);
        let policy_trigger = explicit_limit.unwrap_or_else(|| boundary.saturating_sub(buffer).max(1));
        let configured = s.configured_reserve_tokens;
        let reserve = s.request_reserve_tokens + configured;
        let target = match positive(s.target_tokens) {
            Some(explicit) => explicit.clamp(1, boundary),
            None => {
                let min_target = boundary.min(positive(s.target_min_tokens).unwrap_or(COMPACT_TARGET_MIN_TOKENS));
                let ratio = s.target_ratio.filter(|r| *r > 0.0).map(|r| if r > 1.0 { r / 100.0 } else { r }).unwrap_or(CONTEXT_SHARE_RATIO);
                let by_ratio = ((boundary as f64 * ratio).floor() as u64).max(1);
                min_target.max(by_ratio).clamp(1, boundary)
            }
        };
        let legacy_target = (target + reserve).clamp(1, boundary);
        // Main sessions must not compact into their own next trigger: keep a
        // 1%-of-boundary (up to 1,024) gap above the post-compact target.
        let margin = ((boundary as f64 * 0.01).floor() as u64).clamp(1, 1_024);
        // A chosen window that reaches into the model's headroom compacts before it: the provider still needs room for the
        // request's output and reserve there.
        // A stated model window below the session's own is stale: the session's window is the least the model takes.
        let model_window = positive(s.model_window).map(|model| model.max(window.unwrap_or(0)));
        let headroom_cap = model_window.map(|model| headroom_trigger_cap(model, target, margin));
        let policy_trigger = headroom_cap.map_or(policy_trigger, |cap| policy_trigger.min(cap));
        let single_shot = reserve >= policy_trigger;
        let base_trigger =
            if !single_shot && !s.agent_owner && explicit_limit.is_none() { policy_trigger.max(boundary.min(legacy_target + margin)) } else { policy_trigger };
        let base_trigger = headroom_cap.map_or(base_trigger, |cap| base_trigger.min(cap));
        let trigger = base_trigger.saturating_sub(configured).max(1);
        Some(Self {
            boundary_tokens: boundary,
            trigger_tokens: trigger,
            overrun_tokens: if single_shot { 0 } else { overrun_tokens(trigger, model_window.unwrap_or(boundary), configured) },
            reserve_tokens: reserve,
            request_reserve_tokens: s.request_reserve_tokens.min(reserve),
            configured_reserve_tokens: configured,
            target_tokens: target,
            single_shot,
            context_window: window,
            token_calibration: calibration,
            sizes: crate::compact::sizes::CompactSizes::of(s.agent_owner),
        })
    }

    fn raw(&self, value: u64) -> u64 {
        ((value as f64 / self.token_calibration).floor() as u64).max(1)
    }

    /// The raw budget handed to the compactor.
    pub fn target_budget(&self) -> u64 {
        let raw_boundary = self.raw(self.boundary_tokens);
        let raw_target = self.raw(self.target_tokens).min(raw_boundary).saturating_sub(self.request_reserve_tokens).max(1);
        let raw_trigger = if self.trigger_tokens > 0 { raw_boundary.min(self.raw(self.trigger_tokens)) } else { 0 };
        let single = self.single_shot || (raw_trigger > 0 && self.reserve_tokens >= raw_trigger);
        let legacy = (raw_target + self.reserve_tokens).clamp(1, raw_boundary);
        if single || raw_trigger == 0 {
            return legacy;
        }
        legacy.min(raw_trigger - 1).max(1)
    }

    /// The size, in estimated tokens, up to which a compaction may fill the conversation with restored files and skills: with
    /// the request's own share, half of what starts the next compaction, whatever the window and the limit set in it.
    pub(crate) fn restore_ceiling(&self) -> u64 {
        (self.raw(self.trigger_tokens) / 2).saturating_sub(self.request_reserve_tokens)
    }

    /// What a summary written ahead is timed and sized by.
    pub(crate) fn prep_limits(&self) -> crate::compact::prep::PrepLimits {
        crate::compact::prep::PrepLimits {
            trigger_tokens: self.trigger_tokens,
            budget_tokens: self.target_budget(),
            verbatim_tokens: crate::compact::sizes::in_window(
                self.sizes.recent_work,
                self.context_window.unwrap_or(self.boundary_tokens),
                self.token_calibration,
            ),
            overrun_tokens: self.overrun_tokens,
            token_calibration: self.token_calibration,
        }
    }

    /// Provider-visible estimate: request/schema reserve included, operator
    /// headroom not.
    fn estimate_with_reserve(&self, message_tokens: u64) -> u64 {
        ((message_tokens + self.request_reserve_tokens) as f64 * self.token_calibration).round() as u64
    }
}

/// A provider reading that still describes a prefix of the transcript:
/// actual usage plus an estimate for what was appended after it.
#[derive(Clone, Copy, Debug)]
pub struct Baseline {
    tokens: u64,
    output_tokens: u64,
    /// Messages in the transcript when the request was sent.
    count: usize,
}

impl Baseline {
    /// The provider's reading of the request just sent over a transcript of `count` messages: its prompt and the reply
    /// it billed, or the occupancy it measured, which holds both. `None` when the record reads as no size.
    fn of(usage: &Usage, input_excludes_cache: bool, count: usize) -> Option<Self> {
        use crate::compact::pressure::ContextSize;
        match crate::compact::pressure::context_size(usage, input_excludes_cache) {
            ContextSize::Prompt(prompt) => Some(Self { tokens: prompt + usage.output_tokens, output_tokens: usage.output_tokens, count }),
            ContextSize::Occupancy(tokens) => Some(Self { tokens, output_tokens: 0, count }),
            ContextSize::Unknown => None,
        }
    }

    /// The reading and the message count it covers. The assistant reply that
    /// followed the request is covered by its output usage; a continuation
    /// that appended no assistant message has its output removed instead.
    fn coverage(&self, messages: &[AgentMessage]) -> Option<(u64, usize)> {
        if self.count > messages.len() {
            return None;
        }
        match messages[self.count..].iter().position(|m| m.role() == Role::Assistant) {
            Some(offset) => Some((self.tokens, self.count + offset + 1)),
            None => Some((self.tokens.saturating_sub(self.output_tokens), self.count)),
        }
    }
}

/// A deferred or MCP definition: the part of the surface that changes while a run is going.
fn is_dynamic_tool(tool: &ToolDefinition) -> bool {
    tool.defer_loading || tool.name.starts_with("mcp__")
}

/// `adoptDynamicToolChanges` (`request-boundary.mjs:25`): the first request takes the candidate whole; later
/// ones keep the frozen surface's eager prefix and adopt additions (at the end), schema updates (in place) and
/// removals of its deferred / MCP definitions. An unchanged dynamic part leaves the surface as it was: `None`. Of the
/// frozen surface only the definitions the new one keeps are copied.
pub(crate) fn adopt_dynamic_tool_changes(fixed: Option<&[ToolDefinition]>, candidate: Vec<ToolDefinition>) -> Option<Vec<ToolDefinition>> {
    let Some(fixed) = fixed else {
        return Some(candidate);
    };
    if candidate.iter().filter(|t| is_dynamic_tool(t)).eq(fixed.iter().filter(|t| is_dynamic_tool(t))) {
        return None;
    }
    // `new Map(...)`: a name keeps the position of its first definition and the value of its last.
    let mut replacements: Vec<(String, ToolDefinition)> = Vec::new();
    for tool in candidate.into_iter().filter(is_dynamic_tool) {
        match replacements.iter_mut().find(|(name, _)| *name == tool.name) {
            Some(slot) => slot.1 = tool,
            None => replacements.push((tool.name.clone(), tool)),
        }
    }
    let mut merged = Vec::with_capacity(fixed.len());
    for tool in fixed {
        if !is_dynamic_tool(tool) {
            merged.push(tool.clone());
        } else if let Some(at) = replacements.iter().position(|(name, _)| *name == tool.name) {
            merged.push(replacements.remove(at).1);
        }
    }
    merged.extend(replacements.into_iter().map(|(_, tool)| tool));
    Some(merged)
}

impl Run {
    /// The run's frozen surface is given up: the next boundary takes the session's tools whole.
    pub(crate) fn unfreeze_surface(&mut self) {
        self.fixed_surface = None;
    }

    /// The tools the session offers now, less those the provider rejected the schema of.
    fn candidate_tools(&self) -> Vec<ToolDefinition> {
        self.tools.definitions().into_iter().filter(|t| !self.dropped_tools.contains_key(&t.name)).collect()
    }

    /// The tools the request carries: the frozen surface once the boundary has taken it.
    pub(crate) fn request_tools(&self) -> Vec<ToolDefinition> {
        self.fixed_surface.as_ref().map_or_else(|| self.candidate_tools(), |surface| surface.to_vec())
    }
}

impl Run {
    /// Records the provider's reading of the request just sent.
    pub(crate) fn record_baseline(&mut self, usage: &Usage, input_excludes_cache: bool) {
        let Some(baseline) = Baseline::of(usage, input_excludes_cache, self.messages.len()) else { return };
        self.baseline = Some(baseline);
        // `recordProviderContextBaseline` drops the session's unanchored mark.
        self.reanchored = true;
    }

    /// `compactionTelemetryPressureTokens`: the run's own provider reading plus the growth after it, else the session's
    /// (`session`), else the whole-transcript estimate.
    fn pressure_tokens(&self, policy: &CompactPolicy, compactor: &dyn Compactor, reactive: bool, session: Option<u64>) -> u64 {
        let base = match self.baseline.and_then(|b| b.coverage(&self.messages)) {
            Some((tokens, count)) => {
                let growth = compactor.estimate_tokens(&self.messages[count..]);
                tokens + (growth as f64 * policy.token_calibration).round() as u64
            }
            None => session.unwrap_or_else(|| policy.estimate_with_reserve(compactor.estimate_tokens(&self.messages))),
        };
        if reactive { base.max(policy.trigger_tokens.max(1)) } else { base }
    }

    /// Once per request, before the transcript is repaired: a migrated session takes a new tool snapshot,
    /// provider state and rewritten system prompt, then the request's tools are the frozen surface with
    /// MCP changes adopted.
    async fn adopt_request_tool_surface(&mut self) -> Result<(), AgentError> {
        let mut candidate = None;
        if let Some(mcp) = self.env.mcp.clone() {
            if let Some(system) = mcp.migrate(&self.messages).await.map_err(AgentError::RequestTools)? {
                let leading = self.messages.iter().take_while(|m| m.message.role == Role::System).count();
                self.messages.splice(..leading, system);
                self.fixed_surface = None;
                self.provider_state = None;
                self.baseline = None;
                self.carry.prefix_guard = None;
                self.cache_break_intent = Some("tool_surface_bridge_migration".to_owned());
            }
            mcp.refresh().await;
            if let Some(live) = mcp.tools().await.map_err(AgentError::RequestTools)? {
                self.tools = live;
            }
            candidate = Some(mcp.snapshot(self.candidate_tools(), &self.messages).await.map_err(AgentError::RequestTools)?);
        }
        let candidate = candidate.unwrap_or_else(|| self.candidate_tools());
        // An unchanged dynamic part leaves the surface, and the allocation its holders share, as it was.
        if let Some(surface) = adopt_dynamic_tool_changes(self.fixed_surface.as_deref(), candidate) {
            self.fixed_surface = Some(surface.into());
        }
        Ok(())
    }

    pub(crate) async fn prepare_compactor(&mut self, compactor: &dyn Compactor) {
        let key = PreparedTranscriptKey::of(compactor, &self.messages);
        if self.prepared_transcript.as_ref() == Some(&key) {
            return;
        }
        compactor.prepare(&self.messages).await;
        self.prepared_transcript = Some(key);
    }

    fn pending_tail_reminder(&self) -> Option<String> {
        self.env.tail.as_deref().and_then(|tail| tail.route_text(self.route_provider.as_deref(), &self.model))
    }

    async fn compactor_reduces(&mut self, compactor: &dyn Compactor, budget_tokens: u64, trigger: CompactTrigger, tail_reminder: Option<&str>) -> bool {
        eval_reduces_memo(&mut self.irreducible_compact, &mut self.prepared_transcript, compactor, &self.messages, budget_tokens, trigger, tail_reminder).await
    }

    /// Repairs the transcript, then runs the compaction pass until the
    /// transcript stops changing (a changed transcript ends the request
    /// attempt: repair the new history and take one fresh snapshot).
    pub(crate) async fn prepare_request_boundary(&mut self) -> Result<(), AgentError> {
        self.adopt_request_tool_surface().await?;
        // A soft compact target may remain above an explicit trigger: never
        // compact the same input twice before a provider attempt.
        let mut compact_attempted = false;
        loop {
            if repair_before_send(&mut self.messages) {
                self.forget_transcript_readings();
                self.rewrote_transcript();
                self.calls_leave();
                self.env.sink.replace(&self.messages, &Rewrite::default());
            }
            if let Some(compactor) = self.env.compactor.clone() {
                let pre_key = PreparedTranscriptKey::of(compactor.as_ref(), &self.messages);
                if let Some(preflight) = compactor.preflight_attachments(&self.messages).await {
                    let mut messages = preflight.messages;
                    // The thinking behind a rewritten message was signed over what it held.
                    crate::recovery::rebind_thinking(&self.messages, &mut messages, crate::recovery::RoundEnd::Continue);
                    self.messages = messages;
                    self.forget_transcript_readings();
                    // The continuation was built on the inline prefix: a kept anchor would skip the rewritten
                    // messages and leave the server holding the full attachment.
                    self.provider_state = None;
                    self.provider_state_changed = true;
                    self.rewrote_transcript();
                    self.env.sink.replace(&self.messages, &Rewrite::default());
                } else {
                    self.prepared_transcript = Some(pre_key);
                }
            }
            match self.pre_send_compact_pass(compact_attempted).await? {
                BeforeSend::Ready => return Ok(()),
                BeforeSend::Rewritten => {
                    compact_attempted = true;
                    // A route the host held back to keep the old transcript's cache costs nothing now: the compacted one
                    // is written anew wherever it goes. A move needs the new route's own tools and pressure check.
                    if self.reconsider_after_rewrite().await? {
                        self.adopt_request_tool_surface().await?;
                        compact_attempted = false;
                    }
                }
                BeforeSend::Rerouted => {
                    self.adopt_request_tool_surface().await?;
                    compact_attempted = false;
                }
            }
        }
    }

    /// The route reconsidered for a request whose transcript was just rewritten; `true` when the run moved.
    async fn reconsider_after_rewrite(&mut self) -> Result<bool, AgentError> {
        let Some(route) = self.env.route.clone() else {
            return Ok(false);
        };
        route.cache_broke();
        let before = (self.provider.id().clone(), self.model.clone());
        self.reconsider_route().await?;
        Ok(before != (self.provider.id().clone(), self.model.clone()))
    }

    async fn session_pressure_for(&self, compactor: &dyn Compactor, tools: &[ToolDefinition]) -> SessionPressure {
        match self.baseline {
            Some(_) => SessionPressure::default(),
            None => match compactor.session_pressure(&self.messages, tools).await {
                answer if answer.unanchored && self.reanchored => SessionPressure::default(),
                answer => answer,
            },
        }
    }

    /// The proactive/reactive compaction decision and execution before each
    /// provider request. A new route needs its own tools and pressure check.
    async fn pre_send_compact_pass(&mut self, skip_proactive: bool) -> Result<BeforeSend, AgentError> {
        let Some(compactor) = self.env.compactor.clone() else {
            return Ok(BeforeSend::Ready);
        };
        let Some(policy) = self.config.compact.as_ref().and_then(CompactPolicy::resolve) else {
            return Ok(self.uncompacted(compactor.as_ref(), !skip_proactive && compactor.request_media(&self.messages)));
        };
        let overflow = self.reactive_overflow_error.take();
        let reactive = overflow.is_some();
        // The boundary took this transcript's key just now; only a preflight that rewrote it left none.
        if self.prepared_transcript.is_none() {
            self.prepare_compactor(compactor.as_ref()).await;
        }
        let tools = self.request_tools();
        let session = self.session_pressure_for(compactor.as_ref(), &tools).await;
        let pressure = self.pressure_tokens(&policy, compactor.as_ref(), reactive, session.tokens);
        let trigger = policy.trigger_tokens.max(1);
        // Tool-result media arms a pass whatever the pressure.
        let media_pressure = compactor.request_media(&self.messages);
        let over =
            !session.unanchored && !(policy.single_shot && session.single_shot_consumed) && self.ordinary_pressure_over_trigger(pressure, trigger, &session);
        let guard_stopped = self.compaction_guard.is_stopped();
        let mut should =
            !skip_proactive && !guard_stopped && (reactive || media_pressure || (over && !self.runs_on_past_trigger(compactor.as_ref(), &policy, pressure)));
        let budget = if should { policy.target_budget() } else { policy.boundary_tokens };
        let trigger_kind = if reactive { CompactTrigger::Reactive } else { CompactTrigger::Auto };
        // A proactive pass never replaces the transcript with an equal-sized
        // or larger one; media pressure compacts to drop bytes, not tokens.
        let require_reduction = !reactive && !media_pressure;
        let tail_reminder = should.then(|| self.pending_tail_reminder()).flatten();
        if should && require_reduction {
            should = self.compactor_reduces(compactor.as_ref(), budget, trigger_kind.clone(), tail_reminder.as_deref()).await;
        }
        let checked: std::sync::Arc<[AgentMessage]> = if should { std::sync::Arc::from(Vec::new()) } else { std::sync::Arc::from(self.messages.as_slice()) };
        self.checked_transcript = (!should).then(|| checked.clone());
        self.emit(RunEvent::ContextPressure {
            used_tokens: pressure,
            trigger_tokens: policy.trigger_tokens,
            boundary_tokens: policy.boundary_tokens,
            context_window: policy.context_window,
            will_compact: should,
            messages: checked,
            tools,
            reactive,
        });
        if guard_stopped {
            if reactive || media_pressure || over {
                self.emit_compaction_stop_notice();
            }
            if let Some(error) = overflow {
                self.finish_context_overflow(error).await?;
                return Ok(BeforeSend::Rerouted);
            }
            return Ok(self.uncompacted(compactor.as_ref(), !skip_proactive && media_pressure));
        }
        if !should {
            return Ok(BeforeSend::Ready);
        }
        // A summary request leaves as any other: behind the rows it carries.
        self.until_saved().await?;
        // The wait on a held summary still being written is the compaction's own time: it shows as compacting.
        self.emit(RunEvent::Stage(Stage::Compacting));
        // A held summary replaces a proactive pass's own; an overflow or media pass must drop what it names now.
        let prepared = if reactive || media_pressure { None } else { self.take_prepared(compactor.as_ref(), &policy).await? };
        let result = self
            .run_compaction(
                compactor.clone(),
                &policy,
                trigger_kind.clone(),
                pressure,
                budget,
                reactive,
                require_reduction,
                true,
                tail_reminder.as_deref(),
                prepared,
            )
            .await;
        if let Some(error) = overflow
            && antigravity_fresh_replay_limit(self.provider.id().as_str()).is_some()
            && matches!(result, Ok(Ran::Unchanged) | Err(AgentError::CompactFailed(_) | AgentError::ContextOverflow(_)))
        {
            self.finish_context_overflow(error).await?;
            return Ok(BeforeSend::Rerouted);
        }
        let ran = result?;
        if ran == Ran::Unchanged && require_reduction && compactor.can_memoize_irreducible() {
            self.irreducible_compact = Some(IrreducibleCompactKey::of(compactor.as_ref(), &self.messages, budget, trigger_kind, tail_reminder.as_deref()));
        }
        Ok(if ran == Ran::Changed { BeforeSend::Rewritten } else { self.uncompacted(compactor.as_ref(), media_pressure) })
    }

    /// No compaction changed the transcript: with more media than the route takes, the next preflight takes the old out.
    fn uncompacted(&self, compactor: &dyn Compactor, media_pressure: bool) -> BeforeSend {
        if media_pressure && compactor.cut_media(&self.messages, MediaExcess::Stated) { BeforeSend::Rewritten } else { BeforeSend::Ready }
    }

    /// The loop's answer to the cache owner's cold decision for the attempt it refused: a delegated agent session
    /// with automatic compaction on and context at least 10% of its compaction trigger is compacted when a smaller
    /// valid transcript exists, else it goes out unchanged without emitting a user-visible transcript notice. `lease`
    /// is the claimed rewrite: resolved with the outcome, or, on a cancelled or surfaced failure (or this future
    /// dropped), released undecided so a waiter takes it over. A failed reduction returns the leave of the request it
    /// was decided for: only this run holds it.
    pub(crate) async fn cold_pass(&mut self, lease: RewriteLease) -> Result<Option<mixdog_core_api::domain::cache_tail::Unreduced>, AgentError> {
        let resolution = self.cold_compaction().await?;
        Ok(lease.resolve(resolution))
    }

    fn ordinary_pressure_over_trigger(&self, pressure: u64, trigger: u64, session: &SessionPressure) -> bool {
        let estimate_only = session.tokens.is_none() && self.baseline.is_none();
        let measured_below = estimate_only && session.reading_count == Some(self.messages.len()) && session.reading.is_some_and(|reading| reading < trigger);
        !measured_below && pressure >= trigger
    }

    async fn cold_compaction(&mut self) -> Result<Resolution, AgentError> {
        // Only delegated agent sessions compact on an expired cache inside a turn (Lead sessions use idle auto-clear
        // before submit or wake), and only when automatic compaction is on.
        let sized = self
            .env
            .compactor
            .clone()
            .zip(self.config.compact.clone())
            .filter(|(_, settings)| settings.agent_owner)
            .and_then(|(compactor, settings)| CompactPolicy::resolve(&settings).map(|policy| (compactor, policy)));
        let Some((compactor, policy)) = sized else {
            return Ok(Resolution::NoSizing);
        };
        if self.compaction_guard.is_stopped() {
            // Permit this request unchanged without recording an Irreducible verdict about the transcript.
            return Ok(Resolution::Failed);
        }
        self.prepare_compactor(compactor.as_ref()).await;
        let tools = self.request_tools();
        let session = self.session_pressure_for(compactor.as_ref(), &tools).await;
        let ordinary_pressure = self.pressure_tokens(&policy, compactor.as_ref(), false, session.tokens);
        let estimated = policy.estimate_with_reserve(compactor.estimate_tokens(&self.messages));
        let measured = self.context.tokens.filter(|_| !self.context.stale_after_compact).unwrap_or(0);
        let pressure = ordinary_pressure.max(estimated).max(measured);
        let trigger = policy.trigger_tokens.max(1);
        if (pressure as f64 / trigger as f64) * 100.0 < COLD_COMPACT_MIN_CONTEXT_PERCENT {
            return Ok(Resolution::Irreducible);
        }
        let budget = policy.target_budget();
        let tail_reminder = self.pending_tail_reminder();
        if !self.compactor_reduces(compactor.as_ref(), budget, CompactTrigger::CacheExpired, tail_reminder.as_deref()).await {
            return Ok(Resolution::Irreducible);
        }
        let counts_against_guard = self.ordinary_pressure_over_trigger(ordinary_pressure, trigger, &session);
        // A summary held while the cache expired needs no cache: it is swapped in as this compaction.
        self.emit(RunEvent::Stage(Stage::Compacting));
        let prepared = self.take_prepared(compactor.as_ref(), &policy).await?;
        match self
            .run_compaction(
                compactor,
                &policy,
                CompactTrigger::CacheExpired,
                pressure,
                budget,
                false,
                true,
                counts_against_guard,
                tail_reminder.as_deref(),
                prepared,
            )
            .await?
        {
            Ran::Changed => Ok(Resolution::Compacted),
            Ran::Unchanged => Ok(Resolution::Irreducible),
            Ran::QuietFailure => {
                tracing::warn!(session = self.config.thread_id.as_str(), "prompt cache expired and compaction failed; resending transcript unchanged");
                Ok(Resolution::Failed)
            }
        }
    }

    /// One decided compaction stage: its events, the pass, and the adoption of a changed transcript.
    #[allow(clippy::too_many_arguments, reason = "the decided pass's own figures, each reported on its events")]
    async fn run_compaction(
        &mut self,
        compactor: std::sync::Arc<dyn Compactor>,
        policy: &CompactPolicy,
        trigger_kind: CompactTrigger,
        pressure: u64,
        budget: u64,
        reactive: bool,
        require_reduction: bool,
        counts_against_guard: bool,
        tail_reminder: Option<&str>,
        prepared: Option<crate::compact::prep::PreparedSummary>,
    ) -> Result<Ran, AgentError> {
        let request_tools = self.tools.definitions();
        let pre_pass: std::sync::Arc<[AgentMessage]> = std::sync::Arc::from(self.messages.as_slice());
        let make_pass = |request: std::sync::Arc<[AgentMessage]>, tools, stage: PassStage| {
            RunEvent::CompactPass(Box::new(CompactPass { request, tools, reactive, trigger: trigger_kind.clone(), stage }))
        };
        self.emit(make_pass(pre_pass.clone(), request_tools.clone(), PassStage::Started));
        let acp_limit = antigravity_fresh_replay_limit(self.provider.id().as_str());
        let before = self.messages.len();
        let started = self.env.clock.now_ms();
        let before_tokens = self.context.display_before(pressure);
        let duration = |clock: &dyn Clock| (clock.now_ms() - started).max(0) as u64;
        let event = |status: CompactStatus, after: usize, after_tokens: u64, duration_ms: u64, dropped_count: u64, dropped: Option<Dropped>| CompactEvent {
            dropped_count,
            dropped,
            trigger: trigger_kind.clone(),
            status,
            before_tokens,
            duration_ms,
            after_tokens,
            before_messages: before,
            after_messages: after,
            pressure_tokens: pressure,
            trigger_tokens: policy.trigger_tokens,
            boundary_tokens: policy.boundary_tokens,
            target_budget_tokens: budget,
        };
        let spent = SummarySpendLog::default();
        let request = || CompactRequest {
            messages: &self.messages,
            budget_tokens: budget,
            trigger: trigger_kind.clone(),
            require_reduction,
            reference_latest_attachments: reactive,
            active_turn: true,
            latest_user_prefix: "",
            tail_reminder,
            spent: Some(&spent),
        };
        let mut outcome = None;
        if let Some(prepared) = &prepared {
            match or_cancelled(&self.cancel, compactor.compact_prepared(request(), prepared)).await {
                Some(Ok(output)) if !output.skipped => outcome = Some(Some(Ok(output))),
                // A swap that fails or reduces nothing leaves the pass to write its own summary.
                Some(Ok(_)) => mixdog_rt::turn_trace!("[compact] prep session={} event=discarded reason=no_reduction", self.config.thread_id.as_str()),
                Some(Err(CompactError::Failed(reason) | CompactError::Overflow(reason) | CompactError::RouteFailed(reason, _))) => {
                    mixdog_rt::turn_trace!("[compact] prep session={} event=discarded reason={}", self.config.thread_id.as_str(), reason);
                }
                cancelled => outcome = Some(cancelled),
            }
        }
        let outcome = match outcome {
            Some(outcome) => outcome,
            None => or_cancelled(&self.cancel, compactor.compact(request())).await,
        };
        self.summaries.extend(summary_spends(&spent, &outcome));
        let output = match outcome.ok_or(AgentError::Aborted)? {
            Ok(output) => output,
            Err(CompactError::Aborted) => return Err(AgentError::Aborted),
            Err(error) => {
                let (CompactError::Overflow(message) | CompactError::Failed(message) | CompactError::RouteFailed(message, _)) = &error else {
                    return Err(AgentError::Aborted);
                };
                let failed = make_pass(pre_pass, request_tools, PassStage::Failed { message: message.clone(), duration_ms: duration(&*self.env.clock) });
                let compact = event(CompactStatus::Failed, before, pressure, duration(&*self.env.clock), 0, None);
                self.report_failed_pass(failed, compact, counts_against_guard);
                // Agent mode retries a failed compaction quietly once per
                // turn: the context is still under the model's boundary and
                // the next send's pass compacts again.
                if !(reactive && acp_limit.is_some())
                    && self.config.agent_mode
                    && !self.quiet_compact_retry_used
                    && matches!(error, CompactError::Failed(_) | CompactError::RouteFailed(..))
                {
                    self.quiet_compact_retry_used = true;
                    return Ok(Ran::QuietFailure);
                }
                return Err(self.compact_error(error, policy, budget, pressure));
            }
        };
        if let Some(usage) = &output.usage {
            self.record_compact_usage(usage, output.input_excludes_cache, output.summary_ms);
        }
        if output.skipped {
            self.emit(make_pass(pre_pass, request_tools, PassStage::Skipped));
            if counts_against_guard {
                self.charge_compaction_guard();
            }
            return Ok(Ran::Unchanged);
        }
        let handoff_source = if output.summarized() { "session-local" } else { "rules" };
        let changed = output.messages != self.messages;
        if changed && let Some(limit) = acp_limit {
            let bytes = projected_fresh_replay_bytes(&output.messages, tail_reminder);
            if bytes > limit {
                let message = format!(
                    "Antigravity CLI fresh replay requires {bytes} bytes (limit {limit}) with the active request reminder; refusing to commit an over-limit compaction."
                );
                let failed = make_pass(pre_pass, request_tools, PassStage::Failed { message: message.clone(), duration_ms: duration(&*self.env.clock) });
                let compact = event(CompactStatus::Failed, before, pressure, duration(&*self.env.clock), 0, None);
                self.report_failed_pass(failed, compact, counts_against_guard);
                return Err(self.compact_error(CompactError::Failed(message), policy, budget, pressure));
            }
        }
        let rewrite = Rewrite { dropped_count: output.dropped_count, dropped: output.dropped, compaction: true };
        // A fold that fails after the adoption fails the turn only once the compaction's own record is out: the session
        // counts the compaction, and the fold its write left owed is the next turn start's.
        let mut folded = Ok(());
        if changed {
            compactor.prepare(&output.messages).await;
        } else {
            self.prepare_compactor(compactor.as_ref()).await;
        }
        // The gauge's scale: the compacted transcript's estimate plus the request reserve (the provider
        // baseline died with the old transcript).
        let after_tokens = policy.estimate_with_reserve(compactor.estimate_tokens(&output.messages));
        // Omit `after` when nothing changed (`pass_change` only reads `after` when `changed` is true).
        let after = if changed { output.messages.clone() } else { Vec::new() };
        let done = Box::new(CompactPass {
            request: pre_pass.clone(),
            tools: request_tools.clone(),
            reactive,
            trigger: trigger_kind.clone(),
            stage: PassStage::Done { changed, handoff_source, after_tokens, duration_ms: duration(&*self.env.clock), after },
        });
        if changed {
            self.throw_if_aborted()?;
            self.calls_leave();
            if !self.env.sink.compacted(&output.messages, &rewrite, done.clone()).await {
                self.throw_if_aborted()?;
                let message = REWRITE_UNSTORED.to_owned();
                let failed = make_pass(pre_pass, request_tools, PassStage::Failed { message: message.clone(), duration_ms: duration(&*self.env.clock) });
                let compact = event(CompactStatus::Failed, before, pressure, duration(&*self.env.clock), 0, None);
                self.report_failed_pass(failed, compact, counts_against_guard);
                return Err(AgentError::RequestTools(message));
            }
            self.adopt_compacted(output.messages);
            compactor.adopted(&self.messages).await;
            folded = match self.throw_if_aborted() {
                Ok(()) => self.fold_compacted().await,
                stopped => stopped,
            };
        }
        let status = if changed { CompactStatus::Compacted } else { CompactStatus::NoChange };
        if counts_against_guard {
            self.compaction_guard.record_compaction();
        }
        self.emit(RunEvent::CompactPass(done));
        self.emit(RunEvent::Compact(event(status, self.messages.len(), after_tokens, duration(&*self.env.clock), rewrite.dropped_count, rewrite.dropped)));
        if counts_against_guard {
            self.emit_compaction_stop_notice();
        }
        folded?;
        Ok(if changed { Ran::Changed } else { Ran::Unchanged })
    }

    /// A failed pass's events, charged to the no-progress guard when the pass counts against it.
    fn report_failed_pass(&mut self, pass: RunEvent, compact: CompactEvent, counts_against_guard: bool) {
        self.emit(pass);
        self.emit(RunEvent::Compact(compact));
        if counts_against_guard {
            self.charge_compaction_guard();
        }
    }

    /// A pass that counts against the no-progress guard, and the guard's stop notice once it trips.
    fn charge_compaction_guard(&mut self) {
        self.compaction_guard.record_compaction();
        self.emit_compaction_stop_notice();
    }

    pub(crate) fn emit_compaction_stop_notice(&self) {
        if let Some(notice) = self.compaction_guard.take_stop_notice() {
            self.emit(RunEvent::Stage(Stage::CodedNotice { message: notice.user_message(), tone: crate::env::Tone::Warn, notice: notice.notice_payload() }));
        }
    }

    pub(crate) async fn inject_compaction_limit_model_notice(&mut self) -> Result<bool, AgentError> {
        self.throw_if_aborted()?;
        let Some(text) = self.compaction_guard.take_model_notice() else {
            return Ok(false);
        };
        self.push(crate::message::AgentMessage::sourced(crate::message::Source::Hook, text)).await?;
        Ok(true)
    }

    /// The history another writer compacted is taken ([`Self::adopt_reloaded`]), and its fold with it. A fold is taken only on
    /// rows the store holds, and after them: a restart between the two finds the rewritten history with its fold still marked
    /// owed, never the folded prompt over the old history.
    pub(crate) async fn fold_reloaded(&mut self) -> Result<(), AgentError> {
        if !or_cancelled(&self.cancel, self.env.sink.replaced()).await.ok_or(AgentError::Aborted)? {
            return Err(AgentError::RequestTools(REWRITE_UNSTORED.to_owned()));
        }
        self.fold_compacted().await
    }

    /// The prompt fold a rewritten transcript owes, taken now: the request that follows writes the conversation anew, so
    /// the rebuilt system text and tools cost no cache the turn still holds, and none is left for a later turn start to
    /// break. The transcript's thinking is already unbound (`rebind_thinking`).
    async fn fold_compacted(&mut self) -> Result<(), AgentError> {
        if let Some(mcp) = self.env.mcp.clone()
            && let Some(system) = mcp.fold_compacted().await.map_err(AgentError::RequestTools)?
        {
            let leading = self.messages.iter().take_while(|m| m.message.role == Role::System).count();
            // Compared with the set this run sends, not with what the store held: a fold another writer made first is
            // taken too.
            if !self.messages[..leading].iter().map(|m| &m.message).eq(system.iter().map(|m| &m.message)) {
                self.messages.splice(..leading, system);
                self.carry.prefix_guard = None;
            }
        }
        // The rewritten transcript is a cold point whether or not the prompt moved: the run's tools are frozen anew for it.
        self.unfreeze_surface();
        self.adopt_request_tool_surface().await
    }

    /// Right after a settled response, while the cache it read is just written: a summary of the conversation it answered
    /// starts in the background when the room left to the trigger is within the session's lead. It is held unapplied.
    pub(crate) fn consider_summary_prep(&mut self) {
        let Some(compactor) = self.env.compactor.clone() else { return };
        let Some(prep) = compactor.summary_prep() else { return };
        if !self.precompute_on(&prep) {
            return;
        }
        let Some(settings) = self.config.compact.clone() else { return };
        let Some(policy) = CompactPolicy::resolve(&settings) else { return };
        let Some(prompt) = self.context.tokens.filter(|_| !self.context.stale_after_compact) else { return };
        if self.compaction_guard.is_stopped() {
            return;
        }
        let budget = policy.target_budget();
        let provider = self.provider.id().as_str().to_owned();
        let estimating = compactor.clone();
        let tail_tokens = move |messages: &[AgentMessage]| estimating.held_tokens(messages);
        let checking = compactor.clone();
        let can_prepare = move || checking.can_prepare_summary();
        let point = crate::compact::prep::PrepPoint {
            session: self.config.thread_id.as_str(),
            messages: &self.messages,
            provider: &provider,
            model: &self.model,
            prompt_tokens: prompt,
            limits: policy.prep_limits(),
            agent_owner: settings.agent_owner,
            can_prepare: &can_prepare,
            tail_tokens: &tail_tokens,
        };
        let snapshot = &self.messages;
        prep.settled(&point, |spent| {
            // The request just settled is the one the summary forks, whatever the loop sends before the job runs.
            let (writer, messages) = (compactor.pin_summary(), snapshot.clone());
            Box::pin(crate::compact::prep::written_by(writer, messages, budget, spent))
        });
    }

    /// Whether summaries ahead are on (`compaction.precompute`). Switched off since one started, the summary written or
    /// held is let go (one written for the session's rest only with that switch off too), and what it spent is billed (now, or
    /// as a stopped one ends); either way what waits is billed.
    fn precompute_on(&mut self, prep: &crate::compact::prep::SummaryPrep) -> bool {
        let (on, resting) = self.config.compact.as_ref().map_or((false, false), |settings| (settings.precompute, settings.idle_precompute));
        if !on && resting {
            prep.cancel_for_trigger(self.config.thread_id.as_str(), "precompute_off");
        } else if !on {
            prep.cancel(self.config.thread_id.as_str(), "precompute_off");
        }
        self.bill_prepared(prep);
        on
    }

    /// What the session's background summaries spent since the run last asked, recorded as compactions' own usage.
    fn bill_prepared(&mut self, prep: &crate::compact::prep::SummaryPrep) {
        for bill in prep.bills(self.config.thread_id.as_str()) {
            if let Some(usage) = &bill.usage {
                self.record_compact_usage(usage, bill.input_excludes_cache, bill.summary_ms);
            }
            self.summaries.extend(bill.spends);
        }
    }

    /// Whether this request leaves uncompacted past the trigger, its summary being written meanwhile.
    fn runs_on_past_trigger(&mut self, compactor: &dyn Compactor, policy: &CompactPolicy, pressure: u64) -> bool {
        let Some(prep) = compactor.summary_prep() else { return false };
        if !self.precompute_on(&prep) {
            return false;
        }
        let tail_tokens = |messages: &[AgentMessage]| compactor.held_tokens(messages);
        prep.runs_on(&self.swap_point(policy, &tail_tokens), pressure)
    }

    fn swap_point<'a>(&'a self, policy: &CompactPolicy, tail_tokens: &'a (dyn Fn(&[AgentMessage]) -> u64 + Sync)) -> crate::compact::prep::SwapPoint<'a> {
        crate::compact::prep::SwapPoint {
            session: self.config.thread_id.as_str(),
            messages: &self.messages,
            provider: self.provider.id().as_str(),
            model: &self.model,
            limits: policy.prep_limits(),
            tail_tokens,
        }
    }

    /// The session's held summary for this request, waiting for one still being written; `None` when none fits it.
    async fn take_prepared(&mut self, compactor: &dyn Compactor, policy: &CompactPolicy) -> Result<Option<crate::compact::prep::PreparedSummary>, AgentError> {
        let Some(prep) = compactor.summary_prep() else { return Ok(None) };
        if !self.precompute_on(&prep) {
            return Ok(None);
        }
        let tail_tokens = |messages: &[AgentMessage]| compactor.held_tokens(messages);
        let taken = or_cancelled(&self.cancel, prep.take(&self.swap_point(policy, &tail_tokens))).await.ok_or(AgentError::Aborted)?;
        self.bill_prepared(&prep);
        Ok(taken)
    }

    /// A compaction's own model usage goes to the host and into the run's aggregate, with the summary request's time.
    fn record_compact_usage(&mut self, usage: &Usage, input_excludes_cache: bool, summary_ms: Option<f64>) {
        let (reasoning_tokens, reasoning_tokens_complete) = crate::run::reasoning_usage(usage);
        self.emit(RunEvent::CompactUsage {
            iteration: self.iterations + 1,
            usage: usage.clone(),
            reasoning_tokens,
            reasoning_tokens_complete,
            input_excludes_cache,
            request_ms: summary_ms.filter(|ms| ms.is_finite() && *ms > 0.0).map_or(0, |ms| ms.round() as u64),
        });
        self.last_usage = Some(add_usage(self.last_usage.take(), usage));
        if self.first_turn_usage.is_none() {
            self.first_turn_usage = Some(usage.clone());
        }
    }

    /// How many times calls have left the session's transcript, for the round about to be sent.
    pub(crate) fn call_epoch(&mut self) -> u64 {
        self.call_epoch = self.call_epoch.max(self.env.sink.call_epoch());
        self.call_epoch
    }

    /// Calls are about to leave the transcript (a compaction, a repair that drops a turn): the calls that enter from
    /// here on are told apart from them by the count, and the session is told it before the rewrite.
    fn calls_leave(&mut self) {
        self.call_epoch = self.call_epoch() + 1;
        self.env.sink.calls_left(self.call_epoch);
    }

    /// Replaces the live transcript by the one the store took and resets everything keyed to the old
    /// transcript shape.
    fn adopt_compacted(&mut self, compacted: Vec<AgentMessage>) {
        self.messages = compacted;
        self.reset_transcript_keyed_state();
        // The next send intentionally starts a new transcript shape: a tagged break, not an unexplained mismatch.
        self.cache_break_intent = Some("automatic_compaction".to_owned());
        // The cache owner's evidence belongs to the retired history; the rebuilt base's first write is this compaction's.
        if let Some(gate) = &self.config.options.tail_gate {
            // The compacted transcript is the history of the generation the rewrite opened.
            self.config.options.tail_generation = Some(gate.0.rebuilt());
        }
        // Compaction starts a new loop epoch: iteration indices count from the
        // compacted transcript.
        self.iterations = 0;
    }

    /// The store's history replaces the run's transcript, which a rewrite this run did not make retired: what the old
    /// transcript keyed is reset as after a compaction, and the run's requests carry the generation of the reloaded
    /// history. The store already holds the rewrite; the rows it kept from this run (appended since the rewrite's
    /// snapshot) still carry thinking signed over the history that left, which is unbound here as a compaction of the
    /// run's own unbinds it, and only that is written.
    pub(crate) fn adopt_reloaded(&mut self, mut conversation: Vec<AgentMessage>, generation: u64) {
        let leading = self.messages.iter().take_while(|m| m.role() == Role::System).count();
        let rebound = crate::recovery::rebind_thinking(&self.messages[leading..], &mut conversation, crate::recovery::RoundEnd::Continue);
        self.messages.truncate(leading);
        self.messages.extend(conversation);
        if rebound {
            self.env.sink.replace(&self.messages, &Rewrite::default());
        }
        self.reset_transcript_keyed_state();
        self.rewrote_transcript();
        self.config.options.tail_generation = Some(generation);
    }

    /// The history the next request carries is one the run rewrote, or took from another writer that rewrote it: the send is
    /// tagged so the prefix guard reads the changed history as that rewrite, never as a mutation. A rewrite the send is
    /// already tagged with (a compaction) keeps its tag.
    pub(crate) fn rewrote_transcript(&mut self) {
        if !self.cache_break_intent.as_deref().is_some_and(crate::prefix_guard::is_rewrite_intent) {
            self.cache_break_intent = Some(crate::prefix_guard::TRANSCRIPT_REBUILD.to_owned());
        }
    }

    /// Provider readings describe the old transcript shape.
    fn forget_transcript_readings(&mut self) {
        self.baseline = None;
        self.prepared_transcript = None;
        self.irreducible_compact = None;
    }

    /// Resets everything keyed to a retired transcript, after a compaction or a reload of another writer's rewrite.
    fn reset_transcript_keyed_state(&mut self) {
        // Provider readings and the request in flight described the old shape.
        self.forget_transcript_readings();
        // The actor clears the saved continuation with the rewrite; the loop
        // must also stop replaying anchors into the replaced transcript.
        self.provider_state = None;
        self.provider_state_changed = true;
        self.context.stale_after_compact = true;
        // `invalidateProviderContextBaseline` drops the session's unanchored mark with its reading.
        self.reanchored = true;
        // Receipts point at tool results compaction just removed from context.
        // Cached read results and the read snapshots would answer a read with a body or a receipt the model no longer holds.
        if let Some(reuse) = &self.env.reuse {
            reuse.after_compaction();
        }
    }

    fn compact_error(&self, error: CompactError, policy: &CompactPolicy, budget: u64, pressure: u64) -> AgentError {
        let provider = self.provider.id().to_string();
        match error {
            CompactError::Aborted => AgentError::Aborted,
            CompactError::Overflow(cause) => AgentError::ContextOverflow(Box::new(ContextOverflow {
                stage: "pre_send",
                provider,
                model: self.model.clone(),
                context_window: policy.context_window,
                budget_tokens: Some(budget),
                reserve_tokens: Some(policy.reserve_tokens),
                message_tokens_est: Some(pressure),
                cause: Some(cause),
            })),
            CompactError::Failed(cause) => {
                AgentError::CompactFailed(Box::new(CompactFailure { stage: "pre_send", provider, model: self.model.clone(), cause }))
            }
            // `agentCompactFailedError`: the route that failed, not necessarily the conversation's.
            CompactError::RouteFailed(cause, route) => {
                AgentError::CompactFailed(Box::new(CompactFailure { stage: "pre_send", provider: route.provider, model: route.model, cause }))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The run's own reading and the baseline its pressure grows from are the context's size, never a turn's sum: a
    /// batch of a turn reads the occupancy the provider measured, the batch that ends the turn reads it too whatever
    /// the turn was billed, a call of one prompt reads that prompt, and a run cut before it reported reads nothing
    /// and keeps what it had.
    #[test]
    fn the_runs_reading_of_a_turns_summed_usage_is_the_measured_occupancy() {
        let batch = Usage { output_tokens: 134, raw: Some(serde_json::json!({ "input_tokens_known": false, "context_tokens": 8_000 })), ..Usage::default() };
        let ended = Usage {
            input_tokens: 37_108,
            cache_read_tokens: 19_933,
            output_tokens: 377,
            raw: Some(serde_json::json!({ "input_tokens_known": true, "input_tokens_scope": "turn", "context_tokens": 9_000 })),
            ..Usage::default()
        };
        let unmeasured = Usage { raw: Some(serde_json::json!({ "input_tokens_scope": "turn", "context_tokens": null })), ..ended.clone() };
        let one_prompt = Usage { input_tokens: 700, output_tokens: 30, ..Usage::default() };
        // A call of several hops bills their sum; the context it was sent with is the first hop's prompt.
        let hops = Usage {
            input_tokens: 1_000,
            cache_read_tokens: 900,
            output_tokens: 50,
            raw: Some(serde_json::json!({ "initialPromptTokenCount": 300, "initialCachedContentTokenCount": 400 })),
            ..Usage::default()
        };
        assert_eq!(Baseline::of(&hops, false, 0).map(|baseline| baseline.tokens), Some(350), "the first hop's prompt and the reply");
        let one_hop = Usage { raw: Some(serde_json::json!({ "initialPromptTokenCount": 1_000 })), ..hops.clone() };
        assert_eq!(Baseline::of(&one_hop, false, 0).map(|baseline| baseline.tokens), Some(1_050), "a call of one hop is its own prompt");
        // `(the record, the in-run reading, the pressure the baseline gives a transcript nothing was appended to)`
        for (usage, reading, pressure) in [
            (&batch, Some(8_000), Some(8_000)),
            (&ended, Some(9_000), Some(9_000)),
            (&unmeasured, None, None),
            (&one_prompt, Some(700), Some(700)),
            (&hops, Some(300), Some(300)),
            (&Usage::default(), None, None),
        ] {
            let mut context = ContextReading { tokens: Some(1), stale_after_compact: false };
            context.measure(usage, false);
            assert_eq!(context.tokens, reading, "{usage:?}");
            let baseline = Baseline::of(usage, false, 0);
            assert_eq!(baseline.and_then(|baseline| baseline.coverage(&[])).map(|(tokens, _)| tokens), pressure, "{usage:?}");
        }
        // A turn that ends on a tool call, the run going on: the next send grows from the batch's occupancy.
        assert_eq!(Baseline::of(&batch, false, 3).map(|baseline| (baseline.tokens, baseline.count)), Some((8_000, 3)));
    }
}
