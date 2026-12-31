//! The loop's [`Compactor`]: the rule-only rebuild, with a model-written
//! handoff replacing the conversation when a pass drops enough of it to need
//! one.

use std::sync::Arc;

use super::blob_reads::{BlobReads, with_blobs};
use async_trait::async_trait;
use mixdog_core_api::domain::provider::Usage;
use mixdog_protocol::ProviderId;
use mixdog_protocol::message_class::user_text::UserText;

use super::conversation::Replaceable;
use super::conversation::conversation_summary_input;
use super::conversation::replaceable;
use super::dropped::Redactor;
use super::dropped::dropped_summary;
use super::estimate::MediaMeter;
use super::estimate::MessageMeter;
use super::execution_tail::MessageRows;
use super::execution_tail::TailContext;
use super::execution_tail::least_verbatim_tokens;
use super::file_restore::FileRestorer;
use super::file_restore::RestoreTime;
use super::fresh::AttachmentSeam;
use super::fresh::FreshContext;
use super::fresh::FreshError;
use super::fresh::FreshOptions;
use super::fresh::PlannedFresh;
use super::fresh::antigravity_fresh_replay_limit;
use super::fresh::fresh_context_compact_messages_with_skills;
use super::fresh::fresh_context_compact_messages_with_skills_and_room;
use super::fresh::projected_fresh_replay_bytes;
use super::sizes::CompactSizes;
use super::skills::CurrentSkills;
use super::summary::hold_to_size;
use super::summary_run::ForkSource;
use super::summary_run::Generated;
use super::summary_run::Plan;
use super::summary_run::RouteResolver;
use super::summary_run::RouteStep;
use super::summary_run::SummarizeContext;
use super::summary_run::SummaryMode;
use super::summary_run::elapsed_ms;
use super::summary_run::plan;
use super::summary_run::summarize_on_plan_with_trim_plan;
use super::summary_schema::minimum_valid_schema_summary;
use super::triggers::ToolMediaMeter;
use super::triggers::should_compact_for_request_media;
use crate::boundary::CompactPolicy;
use crate::boundary::CompactSettings;
use crate::env::CompactError;
use crate::env::CompactOutput;
use crate::env::CompactRequest;
use crate::env::CompactTrigger;
use crate::env::Compactor;
use crate::env::SeatedRoute;
use crate::env::SummaryRouteUsed;
use crate::env::SummarySpendLog;
use crate::message::AgentMessage;
use crate::offload::ArtifactStore;

pub use super::summary_run::SUMMARY_OUTPUT_TOKENS;

/// Floor of the post-compact target (`COMPACT_TARGET_MIN_TOKENS`).
const COMPACT_TARGET_MIN_TOKENS: u64 = 4_000;
/// Conversation summarization triggers independently of the post-compact
/// target: once a pass drops 5% of the window, tool results and reasoning
/// included, capped so a large window neither loses tens of thousands of
/// tokens of work unsummarized nor carries as much verbatim dialogue through
/// every compaction.
const CONVERSATION_COMPACT_TRIGGER_RATIO: f64 = 0.05;
const CONVERSATION_COMPACT_TRIGGER_MAX_TOKENS: u64 = 20_000;

pub struct Handoff {
    pub text: String,
    /// Summary-model usage, billed to the turn.
    pub usage: Option<Usage>,
    /// The usage convention of the adapter that sent the summary.
    pub input_excludes_cache: bool,
    /// Whole milliseconds the summary request took (`generated.diagnostics.durationMs`).
    pub summary_ms: f64,
    /// The route that wrote it; `None` for a source that does not say.
    pub route: Option<SummaryRouteUsed>,
}

/// The conversation summary: whether the pass drops enough to need one, and
/// the summary itself.
#[async_trait]
pub trait HandoffSource: Send + Sync {
    /// Whether a pass that drops this much of the conversation needs a summary. Asked only of a conversation that holds
    /// something to summarize.
    fn triggered(&self, dropped_tokens: u64) -> bool;

    /// Cancel-safe. Called only when [`triggered`](Self::triggered). Each billed summary request is entered in `spent`
    /// as it is answered.
    async fn handoff(&self, messages: &[AgentMessage], budget_tokens: u64, spent: Option<&SummarySpendLog>) -> Result<Handoff, CompactError>;

    /// Shortest handoff body every valid summary from this source must include, used to guard ACP
    /// replay-byte previews against futile summary calls. Custom sources with no required scaffold
    /// return `None`.
    fn minimum_handoff_text(&self) -> Option<String> {
        None
    }

    /// Minimum available ACP replay room (bytes for `\n\n{handoff}`) required before an automatic
    /// compaction (`active_turn = true` or `CompactTrigger::AutoClear`) runs another paid summary
    /// after a prior completed handoff overflowed on this route. `None` when no overflow marker applies.
    fn acp_handoff_room_floor(&self) -> Option<usize> {
        None
    }

    /// Records that a completed ACP handoff overflowed the replay byte limit when only
    /// `available_room_bytes` remained for `\n\n{handoff}`.
    fn record_acp_handoff_overflow(&self, _available_room_bytes: usize) {}

    /// Clears any recorded completed-handoff-overflow marker after an actual successful compaction.
    fn clear_acp_handoff_overflow(&self) {}

    /// This source for the route the run moved to: its window-derived budgets from the route's compaction settings, and
    /// whatever it resolves from the session's route following the seated provider; `None` when it follows nothing.
    fn resized(&self, seated: &SeatedRoute) -> Option<Arc<dyn HandoffSource>> {
        let _ = seated;
        None
    }

    /// The session's background summary; `None` for a source that holds none.
    fn summary_prep(&self) -> Option<Arc<super::prep::SummaryPrep>> {
        None
    }

    /// `Ok` when a summary written now would fork the session's warm cached request (a mode that forks, a warm cache);
    /// else the skip reason.
    fn can_prepare(&self) -> Result<(), &'static str> {
        Err(crate::env::SWAP_UNSUPPORTED)
    }

    /// This summary with the request it forks taken now: a background summary written later forks the request settled
    /// when it was decided on, not whichever the session sent since. `None`: no background summary is written.
    fn pinned(&self) -> Option<Arc<dyn HandoffSource>> {
        None
    }

    /// The summary written by a fork of the session's warm cached request only, never a route's own request; `None` when
    /// no fork can write it. Cancel-safe.
    async fn prepared_handoff(&self, messages: &[AgentMessage], budget_tokens: u64, spent: Option<&SummarySpendLog>) -> Option<Result<Handoff, CompactError>> {
        let _ = (messages, budget_tokens, spent);
        None
    }
}

/// Session facts the rebuild is sized by.
#[derive(Clone, Debug, Default)]
pub struct CompactorConfig {
    pub reserve_tokens: u64,
    /// The hard budget the soft target may widen toward.
    pub max_budget_tokens: u64,
    pub context_window: u64,
    /// Provider token-count calibration (1.0 when the estimate is exact).
    pub token_calibration: f64,
    pub handoff_token_cap: Option<u64>,
    pub sizes: CompactSizes,
    /// The size restored files and skills may fill the rebuilt conversation up to; `None` leaves them the soft target.
    pub restore_ceiling: Option<u64>,
    /// [`CompactSettings::prompt_rebuilt`].
    pub prompt_rebuilt: bool,
}

impl CompactorConfig {
    /// The policy `settings` resolve to with `auto` forced on, and the sizing a compactor takes from it: a manual or
    /// auto-clear compaction needs the same numbers while automatic compaction is off. `None` when no boundary is known.
    fn sized_by(settings: &CompactSettings) -> Option<(CompactPolicy, Self)> {
        let policy = CompactPolicy::resolve(&CompactSettings { auto: true, ..settings.clone() })?;
        let context_window = policy.context_window.unwrap_or(policy.boundary_tokens);
        let max_budget_tokens = 1.max((context_window as f64 / policy.token_calibration).floor() as u64);
        let config = Self {
            reserve_tokens: policy.reserve_tokens,
            max_budget_tokens,
            context_window,
            token_calibration: policy.token_calibration,
            handoff_token_cap: None,
            sizes: CompactSizes::of(settings.agent_owner),
            restore_ceiling: Some(policy.restore_ceiling()),
            prompt_rebuilt: settings.prompt_rebuilt,
        };
        Some((policy, config))
    }
}

/// Everything a pass reads the transcript through.
#[derive(Clone)]
pub struct FreshParts {
    pub media: Arc<dyn MediaMeter>,
    pub replay_owner: ProviderId,
    pub rows: Arc<dyn MessageRows>,
    /// Where the dropped execution is stored; a preview only computes the reference.
    pub archive: Arc<dyn ArtifactStore>,
    pub attachments: Arc<dyn AttachmentSeam>,
    /// The session's sensitive-value redaction, applied before a dropped row's visibility is judged.
    pub redactor: Arc<dyn Redactor>,
    /// The attachment store the transcript reads user text from.
    pub blobs: Arc<dyn BlobReads>,
    pub skills: Option<Arc<dyn CurrentSkills>>,
    pub file_restore: Option<Arc<dyn FileRestorer>>,
}

impl FreshParts {
    fn for_seated(self: &Arc<Self>, seated: &SeatedRoute) -> Arc<Self> {
        match seated.header.get("provider").and_then(serde_json::Value::as_str).map(mixdog_js::js_trim).filter(|p| !p.is_empty()) {
            Some(provider) if provider != self.replay_owner.as_str() => {
                let mut next = (**self).clone();
                next.replay_owner = ProviderId::from(provider);
                Arc::new(next)
            }
            _ => Arc::clone(self),
        }
    }

    fn meter(&self) -> MessageMeter<'_> {
        MessageMeter { media: &*self.media, replay_owner: &self.replay_owner }
    }

    fn replay_meter<'a>(&'a self, trigger: &'a CompactTrigger) -> MessageMeter<'a> {
        match trigger {
            CompactTrigger::Heir(provider) => MessageMeter { media: &*self.media, replay_owner: provider },
            _ => self.meter(),
        }
    }

    fn context<'a>(&'a self, meter: &'a MessageMeter<'a>, preview: bool) -> FreshContext<'a> {
        FreshContext {
            tail: TailContext { meter, rows: &*self.rows, archive: &*self.archive, redactor: &*self.redactor, preview },
            attachments: &*self.attachments,
        }
    }
}

/// The values the always-arming media trigger is judged from.
pub struct TriggerSeams {
    pub tool_media: Arc<dyn ToolMediaMeter>,
    /// The provider takes PDFs natively (false: they lower to text).
    pub native_pdf: bool,
}

pub struct FreshCompactor {
    pub parts: Arc<FreshParts>,
    pub triggers: Option<TriggerSeams>,
    pub summary: Option<Arc<dyn HandoffSource>>,
    pub config: CompactorConfig,
}

/// What a session's compactor is wired from: the route's compaction settings, the transcript
/// seams, and the summary's fork source and route resolver.
pub struct SessionCompactor {
    /// The settings the loop's policy is resolved from; `auto` is not read (see
    /// [`FreshCompactor::for_session`]).
    pub settings: CompactSettings,
    pub parts: Arc<FreshParts>,
    pub triggers: TriggerSeams,
    pub fork: Arc<dyn ForkSource>,
    pub resolver: Arc<dyn RouteResolver>,
    /// `normalizeCompactionSummaryMode(config.compaction)`.
    pub summary_mode: SummaryMode,
    /// `session.compaction.conversationThresholdTokens`.
    pub conversation_threshold_tokens: Option<u64>,
}

fn failure(error: FreshError) -> CompactError {
    CompactError::Failed(error.message().to_owned())
}

fn enforces_acp_handoff_room_floor(request: &CompactRequest<'_>) -> bool {
    request.active_turn || matches!(request.trigger, CompactTrigger::AutoClear | CompactTrigger::CacheExpired)
}

impl FreshCompactor {
    /// A session's compactor, sized by the policy the settings resolve to with `auto` forced
    /// on, because a manual or auto-clear compaction needs the same numbers while automatic
    /// compaction is off. The reserve is the policy's, the window is the session's (else the
    /// boundary), and the hard budget is the window in the provider's calibrated tokens.
    /// `None` when the session knows no boundary: a forced compaction then fails with
    /// "no context window is available".
    pub fn for_session(session: SessionCompactor) -> Option<Arc<Self>> {
        let (summary, config) = PlannedHandoff::for_session(&session)?;
        Some(Arc::new(Self { parts: session.parts, triggers: Some(session.triggers), summary: Some(Arc::new(summary)), config }))
    }

    async fn dropped_by(&self, before: &[AgentMessage], after: &[AgentMessage]) -> Result<(u64, Option<crate::env::Dropped>), CompactError> {
        if after == before {
            return Ok((0, None));
        }
        let (before, after) = (before.to_vec(), after.to_vec());
        let (rows, redactor) = (Arc::clone(&self.parts.rows), Arc::clone(&self.parts.redactor));
        with_blobs(&*self.parts.blobs, move |blobs| dropped_summary(&before, &after, &*rows, &*redactor, &mut UserText::new(blobs)))
            .await
            .map_err(|unavailable| CompactError::Failed(unavailable.to_string()))
    }

    fn options(&self, request: &CompactRequest<'_>, handoff_text: String, preview: bool, preview_summary: bool, time: &RestoreTime) -> FreshOptions {
        FreshOptions {
            reserve_tokens: self.config.reserve_tokens,
            max_budget_tokens: self.config.max_budget_tokens,
            context_window: self.config.context_window,
            handoff_token_cap: self.config.handoff_token_cap,
            handoff_text,
            active_turn: request.active_turn,
            reference_latest_attachments: request.reference_latest_attachments,
            force: true,
            preview,
            preview_summary,
            require_reduction: request.require_reduction,
            latest_user_prefix: request.latest_user_prefix.to_owned(),
            tail_reminder: request.tail_reminder.map(str::to_owned),
            token_calibration: self.config.token_calibration,
            sizes: self.config.sizes,
            restore_ceiling: self.config.restore_ceiling,
            prompt_rebuilt: self.config.prompt_rebuilt,
            restore_time: time.clone(),
            summary_ends: None,
        }
    }

    /// A zero-write rebuild; `summarize` lays it out beside a summary with this handoff text, leaving at least
    /// `handoff_room` bytes for it in a byte-limited replay.
    async fn preview(
        &self,
        ctx: &FreshContext<'_>,
        request: &CompactRequest<'_>,
        summarize: bool,
        handoff_text: String,
        handoff_room: Option<usize>,
        time: &RestoreTime,
    ) -> Result<PlannedFresh, FreshError> {
        fresh_context_compact_messages_with_skills_and_room(
            ctx,
            request.messages,
            request.budget_tokens,
            &self.options(request, handoff_text, true, summarize, time),
            self.parts.skills.as_deref(),
            self.parts.file_restore.as_deref(),
            handoff_room,
        )
        .await
    }

    /// Whether `planned` no longer holds so much of `before` that a summary has to stand in for it; with `before` unread the
    /// summary decides, its own read of the store failing the pass.
    async fn drops_enough(
        ctx: &FreshContext<'_>,
        source: &dyn HandoffSource,
        before: Option<&Replaceable>,
        planned: &Result<PlannedFresh, FreshError>,
        keeps_summary: bool,
    ) -> bool {
        let Some(before) = before else { return true };
        let Ok(planned) = planned else { return false };
        let Ok(after) = replaceable(ctx, &planned.result.messages).await else { return true };
        let kept = after.conversation + if keeps_summary { after.summary } else { 0 };
        source.triggered((before.summary + before.conversation).saturating_sub(kept))
    }

    /// Decides whether the pass needs a summary, and previews the pass. The measure is what the finished rebuild no longer
    /// holds of the conversation, so whatever a step takes counts (the tail, unbound reasoning, a byte limit): beside a
    /// summary, which the dialogue moves into, or by rules alone, which can cut more tool rounds. Below the threshold an ACP
    /// conversation is still promoted when only a summarized rebuild fits the byte limit.
    async fn plan_preview(&self, request: &CompactRequest<'_>, meter: &MessageMeter<'_>, time: &RestoreTime) -> (bool, Result<PlannedFresh, FreshError>) {
        let ctx = self.parts.context(meter, true);
        let by_rules = || self.preview(&ctx, request, false, String::new(), None, time);
        let Some(source) = self.summary.as_deref() else { return (false, by_rules().await) };
        let before = replaceable(&ctx, request.messages).await.ok();
        if before.as_ref().is_some_and(|before| !before.readable) {
            return (false, by_rules().await);
        }
        let byte_limited = antigravity_fresh_replay_limit(meter.replay_owner.as_str()).is_some();
        let summarized = self.preview(&ctx, request, true, String::new(), None, time).await;
        if !Self::drops_enough(&ctx, source, before.as_ref(), &summarized, false).await {
            let ruled = by_rules().await;
            // A live or restored session can send just the suffix. Only the wire can tell us it needs a full replay.
            let speculative = request.active_turn && request.require_reduction && request.trigger != CompactTrigger::Reactive;
            let promoted = byte_limited && !speculative && matches!(ruled, Err(FreshError::LatestTurnExceeds(_)));
            if !promoted && !Self::drops_enough(&ctx, source, before.as_ref(), &ruled, true).await {
                // Where neither fits, the error names the smaller rebuild.
                return (false, if ruled.is_err() && summarized.is_err() { summarized } else { ruled });
            }
        }
        if !byte_limited {
            return (true, summarized);
        }
        let handoff_room = if enforces_acp_handoff_room_floor(request) { source.acp_handoff_room_floor() } else { None };
        (true, self.preview(&ctx, request, true, source.minimum_handoff_text().unwrap_or_default(), handoff_room, time).await)
    }

    async fn prepare_checked(&self, messages: &[AgentMessage]) -> bool {
        if messages.iter().any(|m| matches!(m.message.content, mixdog_core_api::domain::provider::Content::Parts(_))) {
            self.parts.media.prepare(messages).await.is_ok()
        } else {
            true
        }
    }
}

#[async_trait]
impl Compactor for FreshCompactor {
    fn resized(&self, seated: &SeatedRoute) -> Option<Arc<dyn Compactor>> {
        let (_, config) = CompactorConfig::sized_by(&seated.settings)?;
        Some(Arc::new(Self {
            parts: self.parts.for_seated(seated),
            triggers: self.triggers.as_ref().map(|t| TriggerSeams { tool_media: t.tool_media.clone(), native_pdf: t.native_pdf }),
            summary: self.summary.as_ref().map(|summary| summary.resized(seated).unwrap_or_else(|| summary.clone())),
            config: CompactorConfig { handoff_token_cap: self.config.handoff_token_cap, ..config },
        }))
    }

    fn estimate_tokens(&self, messages: &[AgentMessage]) -> u64 {
        let meter = self.parts.meter();
        let tokens = meter.compact_messages(messages);
        // The transcript estimate prices every PDF as a native document; a provider that takes PDFs as text sends at most the extraction budget.
        match &self.triggers {
            Some(triggers) if !triggers.native_pdf => tokens.saturating_sub(meter.text_pdf_discount(messages)),
            _ => tokens,
        }
    }

    fn held_tokens(&self, messages: &[AgentMessage]) -> u64 {
        let meter = self.parts.meter();
        least_verbatim_tokens(&self.parts.context(&meter, true).tail, messages)
    }

    async fn prepare(&self, messages: &[AgentMessage]) {
        let _ = self.prepare_checked(messages).await;
    }

    fn can_memoize_irreducible(&self) -> bool {
        true
    }

    /// Compares like-for-like local estimates using the actual rules; no
    /// model call and no archive write. A summary reserves its output ceiling
    /// instead of assuming a compression ratio.
    async fn reduces(&self, request: &CompactRequest<'_>) -> bool {
        self.reduces_checked(request).await.unwrap_or(false)
    }

    async fn reduces_checked(&self, request: &CompactRequest<'_>) -> Result<bool, ()> {
        let prepared = self.prepare_checked(request.messages).await;
        let meter = self.parts.replay_meter(&request.trigger);
        let max_replay_bytes = antigravity_fresh_replay_limit(meter.replay_owner.as_str());
        let (summary_triggered, outcome) = self.plan_preview(request, &meter, &RestoreTime::default()).await;
        match outcome {
            Ok(planned) => {
                let reserve = if summary_triggered { SUMMARY_OUTPUT_TOKENS.saturating_sub(planned.summary_body_tokens) } else { 0 };
                let after = meter.compact_messages(&planned.result.messages) + reserve;
                let token_reduces = after < meter.compact_messages(request.messages);
                let byte_reduces = max_replay_bytes.is_some_and(|limit| {
                    projected_fresh_replay_bytes(request.messages, request.tail_reminder) > limit
                        && projected_fresh_replay_bytes(&planned.result.messages, request.tail_reminder) <= limit
                });
                let reduces = token_reduces || byte_reduces;
                if !reduces && !prepared {
                    return Err(());
                }
                Ok(reduces)
            }
            Err(FreshError::LatestTurnExceeds(_)) if prepared => Ok(false),
            Err(_) => Err(()),
        }
    }

    async fn summary_reduces(&self, request: &CompactRequest<'_>) -> bool {
        let meter = self.parts.replay_meter(&request.trigger);
        let planned = self.preview(&self.parts.context(&meter, true), request, true, String::new(), None, &RestoreTime::default()).await;
        planned.is_ok_and(|planned| {
            let after = meter.compact_messages(&planned.result.messages) + SUMMARY_OUTPUT_TOKENS.saturating_sub(planned.summary_body_tokens);
            after < meter.compact_messages(request.messages)
        })
    }

    async fn preflight_attachments(&self, messages: &[AgentMessage]) -> Option<crate::compact::fresh::Preflight> {
        self.prepare(messages).await;
        let native_pdf = self.triggers.as_ref().is_none_or(|t| t.native_pdf);
        self.parts.attachments.preflight(messages, self.config.context_window, native_pdf).await
    }

    fn request_media(&self, messages: &[AgentMessage]) -> bool {
        let limit = self.parts.attachments.media_limit(self.config.context_window);
        self.triggers.as_ref().is_some_and(|t| should_compact_for_request_media(messages, t.native_pdf, &*t.tool_media, &*self.parts.attachments, limit))
    }

    async fn compact(&self, request: CompactRequest<'_>) -> Result<CompactOutput, CompactError> {
        self.prepare(request.messages).await;
        let started = tokio::time::Instant::now();
        let meter = self.parts.replay_meter(&request.trigger);
        let max_replay_bytes = antigravity_fresh_replay_limit(meter.replay_owner.as_str());
        let copy = matches!(request.trigger, CompactTrigger::Heir(_));
        let restore_time = RestoreTime::default();
        let should_summarize = if self.summary.is_some() {
            let (summarize, preview) = self.plan_preview(&request, &meter, &restore_time).await;
            preview.map_err(failure)?;
            summarize
        } else {
            false
        };
        let mut usage = None;
        let mut input_excludes_cache = false;
        let mut summary_ms = None;
        let mut summary_route = None;
        let mut handoff_text = String::new();
        if should_summarize && let Some(summary) = self.summary.as_ref() {
            let handoff = summary.handoff(request.messages, request.budget_tokens, request.spent).await?;
            handoff_text = handoff.text;
            usage = handoff.usage;
            input_excludes_cache = handoff.input_excludes_cache;
            summary_ms = Some(handoff.summary_ms);
            summary_route = handoff.route;
        }
        let ctx = self.parts.context(&meter, false);
        let options = self.options(&request, handoff_text, false, false, &restore_time);
        let result = match fresh_context_compact_messages_with_skills(
            &ctx,
            request.messages,
            request.budget_tokens,
            &options,
            self.parts.skills.as_deref(),
            self.parts.file_restore.as_deref(),
        )
        .await
        {
            Ok(result) => result,
            Err(FreshError::HandoffReplayOverflow { message, available_room_bytes }) => {
                if !copy && let Some(summary) = self.summary.as_ref() {
                    summary.record_acp_handoff_overflow(available_room_bytes);
                }
                return Err(CompactError::Failed(message));
            }
            Err(error) => return Err(failure(error)),
        };
        // A generated summary can differ from its prediction: an automatic
        // result is never equal-sized or larger than the original.
        let reduces = !request.require_reduction
            || meter.compact_messages(&result.messages) < meter.compact_messages(request.messages)
            || max_replay_bytes.is_some_and(|limit| {
                projected_fresh_replay_bytes(request.messages, request.tail_reminder) > limit
                    && projected_fresh_replay_bytes(&result.messages, request.tail_reminder) <= limit
            });
        let pipeline_ms = elapsed_ms(started);
        let (messages, dropped_count, dropped, skipped) = if reduces {
            let (dropped_count, dropped) = self.dropped_by(request.messages, &result.messages).await?;
            (result.messages, dropped_count, dropped, false)
        } else {
            (request.messages.to_vec(), 0, None, true)
        };
        if !copy
            && !skipped
            && messages != request.messages
            && let Some(summary) = self.summary.as_ref()
        {
            summary.clear_acp_handoff_overflow();
        }
        Ok(CompactOutput { messages, usage, input_excludes_cache, dropped_count, dropped, skipped, pipeline_ms, summary_ms, summary_route })
    }

    async fn adopted(&self, messages: &[AgentMessage]) {
        let Some(skills) = &self.parts.skills else { return };
        for body in crate::skill_update::latest_skill_bodies(messages) {
            if let Err(error) = skills.activate(&body.name, &body.body).await {
                tracing::warn!(skill = %body.name, %error, "could not activate compacted skill dependencies");
            }
        }
    }

    fn summary_prep(&self) -> Option<Arc<super::prep::SummaryPrep>> {
        self.summary.as_ref()?.summary_prep()
    }

    fn can_prepare_summary(&self) -> Result<(), &'static str> {
        // A byte-limited replay is planned whole: a held summary could not be swapped in.
        if antigravity_fresh_replay_limit(self.parts.replay_meter(&CompactTrigger::Auto).replay_owner.as_str()).is_some() {
            return Err(crate::env::SWAP_UNSUPPORTED);
        }
        self.summary.as_ref().map_or(Err(crate::env::SWAP_UNSUPPORTED), |summary| summary.can_prepare())
    }

    fn pin_summary(&self) -> Option<Arc<dyn Compactor>> {
        let summary = self.summary.as_ref()?.pinned()?;
        Some(Arc::new(FreshCompactor { parts: self.parts.clone(), triggers: None, summary: Some(summary), config: self.config.clone() }))
    }

    async fn prepare_summary(&self, messages: &[AgentMessage], budget_tokens: u64, spent: Option<&SummarySpendLog>) -> Option<Result<Handoff, CompactError>> {
        self.prepare(messages).await;
        self.summary.as_ref()?.prepared_handoff(messages, budget_tokens, spent).await
    }

    /// The held summary over the conversation before its anchor, laid out as a compaction now would be: the messages since
    /// are all kept, in the allowance every compaction has. A byte-limited replay is planned whole, so compacts as usual.
    async fn compact_prepared(&self, request: CompactRequest<'_>, prepared: &super::prep::PreparedSummary) -> Result<CompactOutput, CompactError> {
        let meter = self.parts.replay_meter(&request.trigger);
        if antigravity_fresh_replay_limit(meter.replay_owner.as_str()).is_some() || prepared.anchor > request.messages.len() {
            return Err(CompactError::Failed(crate::env::SWAP_UNSUPPORTED.to_owned()));
        }
        self.prepare(request.messages).await;
        let started = tokio::time::Instant::now();
        let ctx = self.parts.context(&meter, false);
        let options =
            FreshOptions { summary_ends: Some(prepared.anchor), ..self.options(&request, prepared.text.clone(), false, false, &RestoreTime::default()) };
        let result = fresh_context_compact_messages_with_skills(
            &ctx,
            request.messages,
            request.budget_tokens,
            &options,
            self.parts.skills.as_deref(),
            self.parts.file_restore.as_deref(),
        )
        .await
        .map_err(failure)?;
        let reduces = !request.require_reduction || meter.compact_messages(&result.messages) < meter.compact_messages(request.messages);
        let pipeline_ms = elapsed_ms(started);
        if !reduces {
            return Ok(CompactOutput {
                messages: request.messages.to_vec(),
                usage: None,
                input_excludes_cache: false,
                dropped_count: 0,
                dropped: None,
                skipped: true,
                pipeline_ms,
                summary_ms: None,
                summary_route: None,
            });
        }
        let (dropped_count, dropped) = self.dropped_by(request.messages, &result.messages).await?;
        // The summary's usage was billed when it was written.
        Ok(CompactOutput {
            messages: result.messages,
            usage: None,
            input_excludes_cache: false,
            dropped_count,
            dropped,
            skipped: false,
            pipeline_ms,
            summary_ms: Some(prepared.summary_ms),
            summary_route: prepared.route.clone(),
        })
    }
}

#[derive(Clone, Debug, Default)]
pub struct SummaryConfig {
    pub mode: SummaryMode,
    pub reserve_tokens: u64,
    pub context_window: u64,
    /// Provider token-count calibration (1.0 when the estimate is exact).
    pub token_calibration: f64,
    /// `compaction.conversationThresholdTokens`, when the operator set one.
    pub conversation_threshold_tokens: Option<u64>,
    /// `handoffTimeoutMs`: the deadline of the summary on each route.
    pub timeout_ms: Option<u64>,
    pub sizes: CompactSizes,
}

/// The conversation summary through the route plan: a fork of the cached
/// request while it is warm, else the Maintainer, a lighter model, and the
/// conversation's own model last.
pub struct PlannedHandoff {
    pub parts: Arc<FreshParts>,
    pub fork: Arc<dyn ForkSource>,
    pub resolver: Arc<dyn RouteResolver>,
    pub config: SummaryConfig,
}

impl PlannedHandoff {
    /// The session's summary and the compactor's sizing, as [`FreshCompactor::for_session`] wires them.
    pub fn for_session(session: &SessionCompactor) -> Option<(Self, CompactorConfig)> {
        let (policy, config) = CompactorConfig::sized_by(&session.settings)?;
        let summary = PlannedHandoff {
            parts: session.parts.clone(),
            fork: session.fork.clone(),
            resolver: session.resolver.clone(),
            config: SummaryConfig {
                mode: session.summary_mode,
                reserve_tokens: policy.reserve_tokens,
                context_window: config.context_window,
                token_calibration: policy.token_calibration,
                conversation_threshold_tokens: session.conversation_threshold_tokens,
                timeout_ms: session.settings.handoff_timeout_ms,
                sizes: config.sizes,
            },
        };
        Some((summary, config))
    }

    /// This plan with the summary budgets and replay meter of the route the run moved to.
    /// The fork source and the route resolver are the caller's to replace.
    pub fn sized(&self, seated: &SeatedRoute) -> Option<Self> {
        let (policy, config) = CompactorConfig::sized_by(&seated.settings)?;
        Some(Self {
            parts: self.parts.for_seated(seated),
            fork: self.fork.clone(),
            resolver: self.resolver.clone(),
            config: SummaryConfig {
                reserve_tokens: policy.reserve_tokens,
                context_window: config.context_window,
                token_calibration: policy.token_calibration,
                timeout_ms: seated.settings.handoff_timeout_ms,
                sizes: config.sizes,
                ..self.config.clone()
            },
        })
    }

    fn calibration(&self) -> f64 {
        if self.config.token_calibration > 0.0 { self.config.token_calibration } else { 1.0 }
    }

    fn threshold(&self) -> u64 {
        let window = self.config.context_window;
        self.config.conversation_threshold_tokens.filter(|t| *t > 0).unwrap_or_else(|| {
            window
                .min(COMPACT_TARGET_MIN_TOKENS)
                .max(((window as f64 * CONVERSATION_COMPACT_TRIGGER_RATIO).ceil() as u64).min(CONVERSATION_COMPACT_TRIGGER_MAX_TOKENS))
        })
    }
}

#[async_trait]
impl HandoffSource for PlannedHandoff {
    fn minimum_handoff_text(&self) -> Option<String> {
        Some(minimum_valid_schema_summary())
    }

    fn resized(&self, seated: &SeatedRoute) -> Option<Arc<dyn HandoffSource>> {
        Some(Arc::new(self.sized(seated)?))
    }

    fn triggered(&self, dropped_tokens: u64) -> bool {
        // A threshold of 1 asks for a summary whatever the size, so also where the rebuild keeps every message.
        ((dropped_tokens as f64 * self.calibration()).ceil() as u64).max(1) >= self.threshold()
    }

    async fn handoff(&self, messages: &[AgentMessage], budget_tokens: u64, spent: Option<&SummarySpendLog>) -> Result<Handoff, CompactError> {
        let (step, generated) = self.summarize_logged(messages, budget_tokens, spent).await?;
        Ok(handoff_of(step, generated))
    }

    fn can_prepare(&self) -> Result<(), &'static str> {
        if self.config.mode == SummaryMode::Maintainer {
            return Err("maintainer_mode");
        }
        // A route whose requests leave no forkable cached request.
        if self.fork.request().is_none() {
            return Err(crate::env::SWAP_UNSUPPORTED);
        }
        if !self.fork.warm() {
            return Err("cold_cache");
        }
        Ok(())
    }

    async fn prepared_handoff(&self, messages: &[AgentMessage], budget_tokens: u64, spent: Option<&SummarySpendLog>) -> Option<Result<Handoff, CompactError>> {
        if self.can_prepare().is_err() {
            return None;
        }
        let forked_only = Plan { fork_first: true, steps: Vec::new() };
        Some(self.summarize_on(messages, budget_tokens, spent, forked_only).await.map(|(step, generated)| handoff_of(step, generated)))
    }

    fn pinned(&self) -> Option<Arc<dyn HandoffSource>> {
        Some(Arc::new(PlannedHandoff { parts: self.parts.clone(), fork: self.fork.clone(), resolver: self.resolver.clone(), config: self.config.clone() }))
    }
}

fn handoff_of(step: RouteStep, generated: Generated) -> Handoff {
    let route = SummaryRouteUsed {
        step: step.name(),
        forked: generated.mode == "shared-prefix",
        provider: generated.provider_name,
        model: generated.model,
        stop: generated.stop.as_ref().map(crate::response::stop_text),
    };
    Handoff {
        text: generated.summary,
        usage: generated.usage,
        input_excludes_cache: generated.input_excludes_cache,
        summary_ms: generated.duration_ms,
        route: Some(route),
    }
}

impl PlannedHandoff {
    /// The summary on the route plan of the session's mode and cache warmth: the step whose route
    /// wrote it, and the run (fork or isolated request, and why a fork fell back).
    pub async fn summarize(&self, messages: &[AgentMessage], budget_tokens: u64) -> Result<(RouteStep, Generated), CompactError> {
        self.summarize_logged(messages, budget_tokens, None).await
    }

    /// [`Self::summarize`] entering each billed request in `spent` as it is answered.
    pub async fn summarize_logged(
        &self,
        messages: &[AgentMessage],
        budget_tokens: u64,
        spent: Option<&SummarySpendLog>,
    ) -> Result<(RouteStep, Generated), CompactError> {
        self.summarize_on(messages, budget_tokens, spent, plan(self.config.mode, self.fork.warm())).await
    }

    async fn summarize_on(
        &self,
        messages: &[AgentMessage],
        budget_tokens: u64,
        spent: Option<&SummarySpendLog>,
        route_plan: Plan,
    ) -> Result<(RouteStep, Generated), CompactError> {
        let meter = self.parts.meter();
        let ctx = self.parts.context(&meter, false);
        let input = conversation_summary_input(&ctx, messages).await?;
        let hard = 1.max((self.config.context_window as f64 / self.calibration()).floor() as u64);
        let cx = SummarizeContext {
            fresh: &ctx,
            fork: &*self.fork,
            resolver: &*self.resolver,
            reserve_tokens: self.config.reserve_tokens,
            compact_budget_tokens: budget_tokens,
            hard_budget_tokens: hard,
            context_window: self.config.context_window,
            summary_tokens: self.config.sizes.summary,
            conversation_input: &input.messages,
            active_request: input.active_request.as_deref(),
            timeout_ms: self.config.timeout_ms,
            spent,
        };
        let (step, generated) = summarize_on_plan_with_trim_plan(&cx, &route_plan, input.trim_plan.as_ref()).await?;
        let most = (self.config.sizes.summary as f64 / self.calibration()) as u64;
        Ok((step, Generated { summary: hold_to_size(&generated.summary, most), ..generated }))
    }
}
