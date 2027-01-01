//! The loop's [`Compactor`]: the rebuild by rules, or, when a pass drops enough of the conversation to need it, beside what
//! is written for the rows that leave: recaps and the running summary ([`super::history`]) and the work note.

use std::collections::HashMap;
use std::sync::Arc;

use super::blob_reads::{BlobReads, with_blobs};
use async_trait::async_trait;
use mixdog_core_api::domain::provider::Role;
use mixdog_core_api::domain::provider::Usage;
use mixdog_js::token_estimate::estimate_tokens;
use mixdog_protocol::ProviderId;
use mixdog_protocol::message_class::user_text::UserText;

use super::combined::Joint;
use super::conversation::Places;
use super::conversation::Replaceable;
use super::conversation::is_row;
use super::conversation::material;
use super::conversation::note_records;
use super::conversation::replaceable;
use super::dropped::Redactor;
use super::dropped::dropped_summary;
use super::estimate::MediaMeter;
use super::estimate::MessageMeter;
use super::execution_tail::MessageRows;
use super::execution_tail::TailContext;
use super::execution_tail::results_in;
use super::execution_tail::standing;
use super::execution_tail::verbatim_from;
use super::file_restore::FileRestorer;
use super::file_restore::RestoreTime;
use super::fresh::AttachmentSeam;
use super::fresh::Beside;
use super::fresh::FreshContext;
use super::fresh::FreshError;
use super::fresh::FreshOptions;
use super::fresh::FreshResult;
use super::fresh::Source_;
use super::fresh::Turn;
use super::fresh::antigravity_fresh_replay_limit;
use super::fresh::effective_budget;
use super::fresh::fresh_context_compact_messages_restoring;
use super::fresh::live_from;
use super::fresh::projected_fresh_replay_bytes;
use super::fresh::sanitized;
use super::fresh::split_fresh_source;
use super::history::Covered;
use super::history::HeldHistory;
use super::history::Material;
use super::history::Recipe;
use super::history::expected_recaps;
use super::history::expected_tokens;
use super::history::held_tokens;
use super::kept::Kept;
use super::lanes::Lanes;
use super::prep::Part;
use super::prep::Preparation;
use super::prep::PreparedSummary;
use super::recap::RecapRow;
use super::recap::RecapStore;
use super::running::RuleEntry;
use super::running::RunningSummary;
use super::sizes::CompactSizes;
use super::sizes::RESULTS_AFTER_ANSWER;
use super::sizes::RESULTS_IN_TURN;
use super::sizes::Shares;
use super::sizes::VERBATIM_TURNS;
use super::sizes::estimated;
use super::skills::CurrentSkills;
use super::summary::NOTE_SYSTEM;
use super::summary::isolated_note_request;
use super::summary_run::Ask;
use super::summary_run::ForkSource;
use super::summary_run::Plan;
use super::summary_run::Room;
use super::summary_run::RouteResolver;
use super::summary_run::RouteStep;
use super::summary_run::SummaryMode;
use super::summary_run::Writer;
use super::summary_run::answered;
use super::summary_run::elapsed_ms;
use super::summary_run::plan;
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

/// What the work note is expected to take before it is written.
const NOTE_TOKENS: u64 = 1_300;
/// Floor of the post-compact target (`COMPACT_TARGET_MIN_TOKENS`).
const COMPACT_TARGET_MIN_TOKENS: u64 = 4_000;
/// Conversation summarization triggers independently of the post-compact
/// target: once a pass drops 5% of the window, tool results and reasoning
/// included, capped so a large window neither loses tens of thousands of
/// tokens of work unsummarized nor carries as much verbatim dialogue through
/// every compaction.
const CONVERSATION_COMPACT_TRIGGER_RATIO: f64 = 0.05;
const CONVERSATION_COMPACT_TRIGGER_MAX_TOKENS: u64 = 20_000;

/// What was written for the messages that leave, and what writing it took.
#[derive(Clone, Debug)]
pub struct Handoff {
    /// The running summary and the recaps where those were asked for, and the note where that was.
    pub kept: Kept,
    /// A part of the history could not be written.
    pub failed: bool,
    /// Of a history written ahead: what it stands for.
    pub covers: Option<Covered>,
    /// Summary-model usage, billed to the turn.
    pub usage: Option<Usage>,
    /// The usage convention of the adapter that sent the first request.
    pub input_excludes_cache: bool,
    /// Whole milliseconds the writing took (`generated.diagnostics.durationMs`).
    pub summary_ms: f64,
    /// The route that wrote the note; `None` for a source that does not say, or without one.
    pub route: Option<SummaryRouteUsed>,
}

/// What a pass has written.
#[derive(Clone, Copy)]
pub struct Work<'a> {
    /// The conversation since the previous summary, which a note is written from where no fork writes it.
    pub live: &'a [AgentMessage],
    pub previous: &'a Kept,
    /// The rows that leave the verbatim part.
    pub material: &'a Material,
    pub shares: Shares,
    pub recaps: Option<&'a dyn RecapStore>,
    /// What the session marked sensitive goes into no request.
    pub redactor: &'a dyn Redactor,
    pub lanes: &'a Lanes,
    pub history: bool,
    pub note: bool,
    /// Written ahead: the note by a fork of the session's warm cached request or not at all, and of the history what fails is
    /// left to be written.
    pub forked_only: bool,
    /// The conversation goes on as it is where no model is reached ([`super::history::Recipe::may_wait`]): then nothing stands in
    /// for what was to be written.
    pub may_wait: bool,
    /// Each billed request is entered here as it is answered.
    pub spent: Option<&'a SummarySpendLog>,
    /// Of a part written ahead: what joins it to the other one.
    pub joint: Option<&'a Joint>,
}

/// Writes what stands for the messages that leave, and says whether a pass drops enough to need it.
#[async_trait]
pub trait HandoffSource: Send + Sync {
    /// Whether a pass that drops this much of the conversation needs it written. Asked only of a conversation that holds
    /// something to write from.
    fn triggered(&self, dropped_tokens: u64) -> bool;

    /// Cancel-safe.
    async fn write(&self, work: Work<'_>) -> Result<Handoff, CompactError>;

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

    /// The session's background writing; `None` for a source that holds none.
    fn summary_prep(&self) -> Option<Arc<super::prep::SummaryPrep>> {
        None
    }

    /// `Ok` when a note written now would fork the session's warm cached request (a mode that forks, a warm cache);
    /// else the skip reason.
    fn can_prepare(&self) -> Result<(), &'static str> {
        Err(crate::env::SWAP_UNSUPPORTED)
    }

    /// Whether the fork that writes the note may write the addition of the first merge beside it.
    fn combines(&self) -> bool {
        false
    }

    /// Whether [`Self::combines`] is expected of it once the session has sent its next request.
    fn will_combine(&self) -> bool {
        false
    }

    /// This source with the request it forks taken now: a note written later in the background forks the request settled
    /// when it was decided on, not whichever the session sent since. `None`: nothing is written ahead.
    fn pinned(&self) -> Option<Arc<dyn HandoffSource>> {
        None
    }
}

/// The stored item of each message id of the session.
#[async_trait]
pub trait ItemIds: Send + Sync {
    async fn item_ids(&self) -> HashMap<String, String>;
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
    /// The memory's recaps; `None` while it is off, for the app or for this conversation.
    pub recaps: Option<Arc<dyn RecapStore>>,
    pub ids: Option<Arc<dyn ItemIds>>,
}

/// The conversation as a pass reads it.
struct Read {
    source: Source_,
    previous: Kept,
    shares: Shares,
    /// The rows that leave, and where in `source.live` the messages kept word for word start.
    material: Material,
    /// The rows before the verbatim part, those a history written ahead covers among them.
    covers: Covered,
    /// How many messages before the verbatim part stay as they are ([`Kept::apart`]).
    apart: usize,
    verbatim_from: usize,
    unseen_from: Option<usize>,
    results: usize,
    /// [`Beside::turns`] and [`Beside::begun_by`].
    turns: Vec<Turn>,
    begun_by: Option<RecapRow>,
}

/// A history written ahead, as a pass reads the conversation with it.
enum Ahead<'a> {
    /// In place of its rows.
    SwappedIn(&'a HeldHistory),
    /// To go on from, up to the newest turns.
    Extended(&'a HeldHistory),
}

impl Ahead<'_> {
    /// What of it still stands for the first rows of `all`, the whole conversation's, on top of `previous`, and where the
    /// newest turns start beside it: at `from`, or earlier, down to `earliest`, where that keeps rows it does not hold.
    fn fitted(self, (all, places): &(Material, Places), previous: &Kept, from: usize, earliest: impl FnOnce() -> usize) -> Option<(HeldHistory, usize)> {
        let (history, swapped_in) = match self {
            Self::SwappedIn(history) => (history, true),
            Self::Extended(history) => (history, false),
        };
        // The newest turns stay whatever was written of them.
        let before_from = |places: &[usize]| places.iter().take_while(|place| **place < from).count();
        let leaving = (before_from(&places.rows), before_from(&places.answers));
        let history = Some(history).filter(|history| history.matches(all, previous))?.clone().up_to(leaving, all)?;
        let behind = |places: &[usize], covered: usize| covered.checked_sub(1).map_or(0, |last| places[last] + 1);
        let behind = behind(&places.rows, history.covers.rows).max(behind(&places.answers, history.covers.answers));
        // More of them than have to are kept, as long as they fit, rather than recapped at the last moment.
        let from = if swapped_in && earliest() <= behind { behind } else { from };
        Some((history, from))
    }
}

impl Read {
    fn beside(&self, kept: Kept) -> Beside {
        let kept = Kept { apart: self.apart, ..kept };
        let recaps_most = self.shares.recaps_most(estimate_tokens(&kept.running.history));
        let (turns, begun_by) = (self.turns.clone(), self.begun_by.clone());
        let (verbatim_from, results, unseen_from) = (self.verbatim_from, self.results, self.unseen_from);
        Beside { kept, recaps_most, verbatim_from, results, unseen_from, turns, begun_by, tight: false }
    }

    /// All of it to be written.
    fn work<'a>(&'a self, parts: &'a FreshParts, lanes: &'a Lanes, spent: Option<&'a SummarySpendLog>) -> Work<'a> {
        Work {
            live: &self.source.live,
            previous: &self.previous,
            material: &self.material,
            shares: self.shares,
            recaps: parts.recaps.as_deref(),
            redactor: &*parts.redactor,
            lanes,
            history: true,
            note: true,
            forked_only: false,
            may_wait: false,
            spent,
            joint: None,
        }
    }

    /// What the recaps would take unmerged, those of the rows that leave among them.
    fn grown(&self) -> u64 {
        self.previous.recaps.iter().map(expected_tokens).sum::<u64>() + expected_recaps(self.material.tokens())
    }

    /// What is left of the previous parts once the pass has merged what it has no room for. The rules stay whole. Measured only:
    /// the history is cut where the pass condenses it; a merge leaves it as it is.
    fn merged(&self) -> Kept {
        let mut kept = self.previous.clone();
        let mut left = self.grown();
        let history = estimate_tokens(&kept.running.history);
        let adds = left > self.shares.recaps_most(history);
        if adds {
            let leaving = kept.recaps.iter().take_while(|held| {
                let leaves = left > self.shares.recaps_left();
                left = left.saturating_sub(expected_tokens(held));
                leaves
            });
            let leaving = leaving.count();
            kept.recaps.drain(..leaving);
        }
        if self.shares.history_over(history, adds) {
            let text = &mut kept.running.history;
            text.truncate(text.floor_char_boundary((text.len() as u64 * self.shares.history / history) as usize));
        }
        kept
    }

    /// What the pass is expected to write beside [`Self::merged`]: a merge adds to the history up to the most it takes.
    fn to_write(&self) -> u64 {
        let (kept, grown) = (self.merged(), self.grown());
        let recaps: u64 = kept.recaps.iter().map(|held| held_tokens(&held.recap)).sum();
        let most = self.shares.recaps_most(estimate_tokens(&self.previous.running.history));
        let history = if grown > most { self.shares.history_most().saturating_sub(estimate_tokens(&kept.running.history)) } else { 0 };
        (grown.min(most) + NOTE_TOKENS + history).saturating_sub(recaps + estimate_tokens(&kept.note))
    }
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

/// The room a byte-limited replay has to leave for what is written, where no one asked for the pass.
fn room_floor(request: &CompactRequest<'_>, source: &dyn HandoffSource, meter: &MessageMeter<'_>) -> Option<usize> {
    antigravity_fresh_replay_limit(meter.replay_owner.as_str())?;
    let unasked = request.active_turn || matches!(request.trigger, CompactTrigger::AutoClear | CompactTrigger::CacheExpired);
    if unasked { source.acp_handoff_room_floor() } else { None }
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

    fn options(&self, request: &CompactRequest<'_>, beside: Option<Beside>, preview: bool, time: &RestoreTime) -> FreshOptions {
        FreshOptions {
            reserve_tokens: self.config.reserve_tokens,
            max_budget_tokens: self.config.max_budget_tokens,
            context_window: self.config.context_window,
            beside,
            active_turn: request.active_turn,
            reference_latest_attachments: request.reference_latest_attachments,
            force: true,
            preview,
            require_reduction: request.require_reduction,
            latest_user_prefix: request.latest_user_prefix.to_owned(),
            tail_reminder: request.tail_reminder.map(str::to_owned),
            token_calibration: self.config.token_calibration,
            sizes: self.config.sizes,
            restore_ceiling: self.config.restore_ceiling,
            prompt_rebuilt: self.config.prompt_rebuilt,
            restore_time: time.clone(),
        }
    }

    /// The conversation of `messages` as a pass reads it: the newest turns within their share, and the rows before them; `ahead`
    /// stands for the first of those as long as it matches them. `note_from`: the first message a note written ahead has not seen.
    async fn read(
        &self,
        ctx: &FreshContext<'_>,
        request: &CompactRequest<'_>,
        ahead: Option<Ahead<'_>>,
        note_from: Option<usize>,
        time: &RestoreTime,
    ) -> Result<Read, CompactError> {
        let messages = request.messages;
        let base = sanitized(messages);
        let mut source = split_fresh_source(ctx, &base).await;
        crate::project::mark_answered_steers(&mut source.live);
        let live = super::text_utils::with_referenced_text(ctx.attachments, source.live.clone()).await?;
        // What the summary holds was written before a value was marked sensitive: it goes no further than the mark.
        let mut previous = match &source.previous_summary {
            Some(summary) => {
                let shown = ctx.tail.redactor.redact(vec![crate::message_row::row_of(summary)]);
                let shown = shown.first().and_then(|row| crate::message_row::message_of(row).ok());
                Kept::of(&shown.ok_or_else(|| CompactError::Failed("compact: the previous summary cannot be read".into()))?)
            }
            None => Kept::default(),
        };
        let shares = self.shares(ctx, request, &previous.running.rules, source.live.len(), time).await;
        let newest = |most: usize| verbatim_from(&ctx.tail, &live, shares.verbatim, most);
        let mut from = newest(VERBATIM_TURNS);
        let ids = match &self.parts.ids {
            Some(ids) if !ctx.tail.preview => ids.item_ids().await,
            _ => HashMap::new(),
        };
        let standing = standing(&live);
        let before = previous.clone();
        let read = |until: usize| material(&live, until, &standing, before.apart, &ids, ctx.tail.redactor);
        let mut covered = Covered::default();
        if let Some(ahead) = ahead {
            match ahead.fitted(&read(live.len()), &before, from, || newest(usize::MAX)) {
                Some((history, verbatim_from)) => {
                    (covered, from) = (history.covers, verbatim_from);
                    previous = Kept { note: std::mem::take(&mut previous.note), ..history.kept };
                }
                None => mixdog_rt::turn_trace!("[compact] prep event=discarded reason=rows_changed"),
            }
        }
        let material = read(from).0;
        let covers = material.whole(&before);
        let material = material.after(&covered);
        let apart = |from: usize| standing.iter().filter(|at| **at < from && is_row(&live[**at])).count();
        let (turns, begun_by) = self.turns(ctx, &live, from, &standing, &ids, &apart);
        let apart = apart(from);
        let newest_step = live.iter().rposition(|m| m.role() == Role::Assistant).filter(|at| !live[*at].tool_calls().is_empty());
        let unseen_from = note_from.map(|at| live_from(&source.live, messages, at)).or(newest_step);
        let in_turn = request.active_turn || live.last().is_some_and(|m| m.role() == Role::Tool);
        let results = if in_turn { RESULTS_IN_TURN } else { RESULTS_AFTER_ANSWER };
        Ok(Read { source, previous, shares, material, covers, apart, verbatim_from: from, unseen_from, results, turns, begun_by })
    }

    /// The turns from `from` on as they would leave one after the other, and what the message that began a steered request says.
    fn turns(
        &self,
        ctx: &FreshContext<'_>,
        live: &[AgentMessage],
        from: usize,
        standing: &[usize],
        ids: &HashMap<String, String>,
        apart: &dyn Fn(usize) -> usize,
    ) -> (Vec<Turn>, Option<RecapRow>) {
        let (all, places) = material(live, live.len(), &[], 0, ids, ctx.tail.redactor);
        let rows = places.rows.into_iter().zip(all.rows);
        let (said, answers): (Vec<_>, Vec<_>) = (rows.filter(|(_, row)| row.user).collect(), places.answers.into_iter().zip(all.answers).collect());
        let ends: Vec<usize> = said.iter().map(|(at, _)| *at).filter(|at| *at > from).chain((from < live.len()).then_some(live.len())).collect();
        let begun_by = match standing {
            [begun_by, _] => said.iter().find(|(at, _)| at == begun_by).map(|(_, row)| row.clone()),
            _ => None,
        };
        let mut leaving: Vec<(usize, RecapRow)> = said.into_iter().filter(|(at, _)| !standing.contains(at)).collect();
        leaving.extend(answers.into_iter().map(|(at, (_, row))| (at, row)));
        leaving.retain(|(at, _)| *at >= from);
        leaving.sort_by_key(|(at, _)| *at);
        let turns = ends.into_iter().map(|end| {
            let rest = leaving.split_off(leaving.partition_point(|(at, _)| *at < end));
            let said = std::mem::replace(&mut leaving, rest).into_iter().map(|(_, row)| row).collect();
            Turn { said, verbatim_from: end, apart: apart(end) }
        });
        (turns.collect(), begun_by)
    }

    /// The parts' shares beside what every rebuild holds, as one of `live` messages with nothing else in it measures it: the protected
    /// context, the rules in force, the request in progress with what goes with it, and what nothing has read yet.
    async fn shares(&self, ctx: &FreshContext<'_>, request: &CompactRequest<'_>, rules: &[RuleEntry], live: usize, time: &RestoreTime) -> Shares {
        let meter = ctx.tail.meter;
        let running = RunningSummary { rules: rules.to_vec(), history: String::new() };
        let alone = Beside { kept: Kept { running, ..Kept::default() }, verbatim_from: live, ..Beside::default() };
        let held = self.preview(&self.parts.context(meter, true), request, Some(alone), None, time).await;
        let held = held.map(|held| held.messages).ok();
        let mandatory = held.as_ref().map_or(u64::MAX, |held| meter.compact_messages(held));
        let widest = effective_budget(self.config.max_budget_tokens.max(1), self.config.reserve_tokens).unwrap_or(0);
        let mut room = Shares::room(mandatory, self.config.restore_ceiling.unwrap_or(widest).min(widest), widest);
        if let Some(limit) = antigravity_fresh_replay_limit(meter.replay_owner.as_str()) {
            let taken = held.map_or(limit, |held| projected_fresh_replay_bytes(&held, request.tail_reminder));
            // No text has less than four bytes a token.
            room = room.min(limit.saturating_sub(taken) as u64 / 4);
        }
        Shares::within(room, self.config.token_calibration)
    }

    /// Whether `messages` can still go out as they are.
    fn still_fits(&self, meter: &MessageMeter<'_>, messages: &[AgentMessage]) -> bool {
        effective_budget(self.config.max_budget_tokens.max(1), self.config.reserve_tokens).is_ok_and(|widest| meter.compact_messages(messages) <= widest)
    }

    /// A zero-write rebuild beside `beside`, leaving at least `handoff_room` bytes for what is written in a byte-limited
    /// replay; by rules without one.
    async fn preview(
        &self,
        ctx: &FreshContext<'_>,
        request: &CompactRequest<'_>,
        beside: Option<Beside>,
        handoff_room: Option<usize>,
        time: &RestoreTime,
    ) -> Result<FreshResult, FreshError> {
        fresh_context_compact_messages_restoring(
            ctx,
            request.messages,
            request.budget_tokens,
            &self.options(request, beside, true, time),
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
        planned: &Result<FreshResult, FreshError>,
        keeps_summary: bool,
    ) -> bool {
        let Some(before) = before else { return true };
        let Ok(planned) = planned else { return false };
        let Ok(after) = replaceable(ctx, &planned.messages).await else { return true };
        let kept = after.conversation + if keeps_summary { after.summary } else { 0 };
        source.triggered((before.summary + before.conversation).saturating_sub(kept))
    }

    /// Decides whether the pass needs a summary, and previews the pass. The measure is what the finished rebuild no longer
    /// holds of the conversation, so whatever a step takes counts (the tail, unbound reasoning, a byte limit): beside a
    /// summary, which the dialogue moves into, or by rules alone, which can cut more tool rounds. Below the threshold an ACP
    /// conversation is still promoted when only a summarized rebuild fits the byte limit.
    async fn plan_preview(
        &self,
        request: &CompactRequest<'_>,
        meter: &MessageMeter<'_>,
        read: &Read,
        time: &RestoreTime,
    ) -> (bool, Result<FreshResult, FreshError>) {
        let ctx = self.parts.context(meter, true);
        let by_rules = || self.preview(&ctx, request, None, None, time);
        let beside = || Some(read.beside(read.merged()));
        let Some(source) = self.summary.as_deref() else { return (false, by_rules().await) };
        let before = replaceable(&ctx, request.messages).await.ok();
        if before.as_ref().is_some_and(|before| !before.readable) {
            return (false, by_rules().await);
        }
        let byte_limited = antigravity_fresh_replay_limit(meter.replay_owner.as_str()).is_some();
        let summarized = self.preview(&ctx, request, beside(), None, time).await;
        if !Self::drops_enough(&ctx, source, before.as_ref(), &summarized, false).await {
            let ruled = by_rules().await;
            // A live or restored session can send just the suffix. Only the wire can tell us it needs a full replay.
            let speculative = request.active_turn && request.require_reduction && request.trigger != CompactTrigger::Reactive;
            let promoted = if byte_limited {
                !speculative && matches!(ruled, Err(FreshError::LatestTurnExceeds(_)))
            } else {
                // Rules leave the stored parts as large as they are; only a merge brings them down.
                ruled.is_err() && summarized.is_ok()
            };
            if !promoted && !Self::drops_enough(&ctx, source, before.as_ref(), &ruled, true).await {
                // Where neither fits, the error names the smaller rebuild.
                return (false, if ruled.is_err() && summarized.is_err() { summarized } else { ruled });
            }
        }
        if !byte_limited {
            return (true, summarized);
        }
        let handoff_room = room_floor(request, source, meter);
        (true, self.preview(&ctx, request, beside(), handoff_room, time).await)
    }

    /// Whether the pass fits beside the note written ahead, asked before the rest is paid for.
    async fn preview_noted(
        &self,
        ctx: &FreshContext<'_>,
        request: &CompactRequest<'_>,
        source: &dyn HandoffSource,
        read: &Read,
        note: &str,
        time: &RestoreTime,
    ) -> Result<(), FreshError> {
        let handoff_room = room_floor(request, source, ctx.tail.meter);
        let kept = Kept { note: note.to_owned(), ..read.merged() };
        self.preview(ctx, request, Some(read.beside(kept)), handoff_room, time).await.map(drop)
    }

    /// One pass: what `prepared` holds is used as far as it still matches, and the rest is written now.
    async fn pass(&self, request: CompactRequest<'_>, prepared: Option<&PreparedSummary>) -> Result<CompactOutput, CompactError> {
        self.prepare(request.messages).await;
        let started = tokio::time::Instant::now();
        let meter = self.parts.replay_meter(&request.trigger);
        let max_replay_bytes = antigravity_fresh_replay_limit(meter.replay_owner.as_str());
        let copy = matches!(request.trigger, CompactTrigger::Heir(_));
        if !copy && let Some(prep) = self.summary_prep() {
            prep.set_unreached(false);
        }
        let restore_time = RestoreTime::default();
        let ctx = self.parts.context(&meter, false);
        let mut beside = None;
        let mut written = None;
        if let Some(summary) = self.summary.as_ref() {
            let note = prepared.and_then(|prepared| prepared.note.as_ref()).filter(|note| note.anchor <= request.messages.len());
            let ahead = prepared.and_then(|prepared| prepared.history.as_ref());
            let ahead = ahead.map(Ahead::SwappedIn);
            let read = self.read(&ctx, &request, ahead, note.map(|note| note.anchor), &restore_time).await?;
            let summarize = match note {
                Some(note) => {
                    self.preview_noted(&ctx, &request, summary.as_ref(), &read, &note.text, &restore_time).await.map_err(failure)?;
                    true
                }
                None => {
                    let (summarize, preview) = self.plan_preview(&request, &meter, &read, &restore_time).await;
                    preview.map_err(failure)?;
                    summarize
                }
            };
            if summarize {
                let prep = summary.summary_prep();
                if !copy && let Some(prep) = &prep {
                    prep.make_way("", "not_waited_for");
                }
                let lanes = prep.as_ref().map(|prep| prep.lanes()).unwrap_or_default();
                let may_wait = request.trigger != CompactTrigger::Reactive && self.still_fits(&meter, request.messages);
                let work = Work { note: note.is_none(), may_wait, ..read.work(&self.parts, &lanes, request.spent) };
                let handoff = summary.write(work).await;
                if let Some(prep) = prep.filter(|_| !copy) {
                    match &handoff {
                        Ok(_) => prep.written(),
                        Err(error) => prep.set_unreached(may_wait && !answered(error) && !matches!(error, CompactError::Aborted)),
                    }
                }
                let mut handoff = handoff?;
                if let Some(note) = note {
                    handoff.kept.note.clone_from(&note.text);
                    handoff.route.clone_from(&note.route);
                }
                beside = Some(read.beside(std::mem::take(&mut handoff.kept)));
                written = Some(handoff);
            }
        }
        let result = match fresh_context_compact_messages_restoring(
            &ctx,
            request.messages,
            request.budget_tokens,
            &self.options(&request, beside, false, &restore_time),
            self.parts.skills.as_deref(),
            self.parts.file_restore.as_deref(),
            None,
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
        // What was written can differ from its prediction: an automatic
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
            if let Some(prep) = summary.summary_prep() {
                prep.written();
            }
        }
        // What was written ahead was billed as it was written; its time is the summary's all the same.
        let ahead_ms = prepared.map_or(0.0, |prepared| prepared.summary_ms);
        let (usage, input_excludes_cache) = written.as_ref().map_or((None, false), |handoff| (handoff.usage.clone(), handoff.input_excludes_cache));
        let summary_ms = written.as_ref().map(|handoff| handoff.summary_ms + ahead_ms);
        let summary_route = written.and_then(|handoff| handoff.route);
        Ok(CompactOutput { messages, usage, input_excludes_cache, dropped_count, dropped, skipped, pipeline_ms, summary_ms, summary_route })
    }

    /// Whether a history of `messages`, going on from `ahead`, merges recaps of their summary, and the summary shows both those and
    /// what they are added to.
    fn merges_shown(&self, messages: &[AgentMessage], ahead: Option<&HeldHistory>) -> bool {
        let Some(summary) = messages.iter().rfind(|m| crate::project::is_summary_message(m)) else { return false };
        let (kept, full) = (Kept::of(summary), Shares::within(u64::MAX, self.config.token_calibration).unwaited());
        let first = |kept: &Kept| kept.recaps.first().filter(|held| held.unread.is_empty() && held.unmade.is_empty()).map(|held| held.recap.text.clone());
        let shown = first(&kept).filter(|text| !text.is_empty() && kept.running != RunningSummary::default());
        if shown.is_none() || ahead.is_some_and(|ahead| ahead.kept.running.history != kept.running.history || first(&ahead.kept) != shown) {
            return false;
        }
        let recaps = kept.recaps.iter().map(expected_tokens).sum::<u64>() + expected_recaps(self.unwritten_tokens(messages));
        recaps > full.recaps && !full.history_over(estimate_tokens(&kept.running.history), true)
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
            config,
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

    fn results_in(&self, messages: &[AgentMessage]) -> usize {
        results_in(messages)
    }

    fn unwritten_tokens(&self, messages: &[AgentMessage]) -> u64 {
        let live = &messages[messages.iter().rposition(crate::project::is_summary_message).map_or(0, |at| at + 1)..];
        let meter = self.parts.meter();
        let room = estimated(Shares::FULL.verbatim, self.config.token_calibration);
        let from = verbatim_from(&self.parts.context(&meter, true).tail, live, room, VERBATIM_TURNS);
        live[..from].iter().filter(|m| is_row(m)).map(|m| estimate_tokens(&m.text())).sum()
    }

    /// Judged by the full shares: beside smaller ones nothing stands above them.
    fn merge_due(&self, messages: &[AgentMessage]) -> bool {
        let Some(summary) = messages.iter().rfind(|m| crate::project::is_summary_message(m)) else { return false };
        let (kept, full) = (Kept::of(summary), Shares::within(u64::MAX, self.config.token_calibration).unwaited());
        let recaps: u64 = kept.recaps.iter().map(|held| held_tokens(&held.recap)).sum();
        recaps > full.recaps || full.history_over(estimate_tokens(&kept.running.history), false)
    }

    fn merges_ahead(&self, messages: &[AgentMessage], ahead: Option<&HeldHistory>) -> bool {
        self.summary.as_ref().is_some_and(|summary| summary.combines()) && self.merges_shown(messages, ahead)
    }

    fn leaves_merge(&self, messages: &[AgentMessage]) -> bool {
        self.summary.as_ref().is_some_and(|summary| summary.will_combine()) && self.merges_shown(messages, None)
    }

    fn said_digest(&self, messages: &[AgentMessage]) -> Option<u64> {
        // What was written with the memory's recaps does not stand for a conversation without it, nor the other way.
        super::prep::digest(messages, Some(&*self.parts.redactor)).map(|digest| digest ^ u64::from(self.parts.recaps.is_some()))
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
        let ctx = self.parts.context(&meter, true);
        let time = RestoreTime::default();
        let Ok(read) = self.read(&ctx, request, None, None, &time).await else { return Err(()) };
        let (summary_triggered, outcome) = self.plan_preview(request, &meter, &read, &time).await;
        match outcome {
            Ok(planned) => {
                let after = meter.compact_messages(&planned.messages) + if summary_triggered { read.to_write() } else { 0 };
                let token_reduces = after < meter.compact_messages(request.messages);
                let byte_reduces = max_replay_bytes.is_some_and(|limit| {
                    projected_fresh_replay_bytes(request.messages, request.tail_reminder) > limit
                        && projected_fresh_replay_bytes(&planned.messages, request.tail_reminder) <= limit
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
        let ctx = self.parts.context(&meter, true);
        let time = RestoreTime::default();
        let Ok(read) = self.read(&ctx, request, None, None, &time).await else { return false };
        let planned = self.preview(&ctx, request, Some(read.beside(read.merged())), None, &time).await;
        planned.is_ok_and(|planned| meter.compact_messages(&planned.messages) + read.to_write() < meter.compact_messages(request.messages))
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
        self.pass(request, None).await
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
        self.summary.as_ref().map_or(Err(crate::env::SWAP_UNSUPPORTED), |summary| summary.can_prepare())
    }

    fn pin_summary(&self) -> Option<Arc<dyn Compactor>> {
        let summary = self.summary.as_ref()?.pinned()?;
        Some(Arc::new(FreshCompactor { parts: self.parts.clone(), triggers: None, summary: Some(summary), config: self.config.clone() }))
    }

    async fn prepare_summary(
        &self,
        part: Part,
        messages: &[AgentMessage],
        ahead: Option<&HeldHistory>,
        by: &Preparation,
    ) -> Option<Result<Handoff, CompactError>> {
        let summary = self.summary.as_ref()?;
        if part == Part::Note && summary.can_prepare().is_err() {
            return None;
        }
        self.prepare(messages).await;
        let meter = self.parts.meter();
        let ctx = self.parts.context(&meter, false);
        // The prefix and the reminder of the request that will compact are not known yet.
        let request = CompactRequest {
            messages,
            budget_tokens: self.config.max_budget_tokens.max(1),
            trigger: CompactTrigger::Auto,
            require_reduction: false,
            reference_latest_attachments: false,
            active_turn: false,
            latest_user_prefix: "",
            tail_reminder: None,
            spent: None,
        };
        let read = match self.read(&ctx, &request, ahead.map(Ahead::Extended), None, &RestoreTime::default()).await {
            Ok(read) => read,
            Err(error) => return Some(Err(error)),
        };
        let covers = (part == Part::History).then_some(read.covers);
        let written = Work { history: part == Part::History, note: part == Part::Note, ..read.work(&self.parts, &by.lanes, Some(&by.spent)) };
        let work = Work { forked_only: true, joint: Some(&by.joint), ..written };
        Some(summary.write(work).await.map(|handoff| Handoff { covers, ..handoff }))
    }

    async fn compact_prepared(&self, request: CompactRequest<'_>, prepared: &PreparedSummary) -> Result<CompactOutput, CompactError> {
        self.pass(request, Some(prepared)).await
    }
}

#[derive(Clone, Debug, Default)]
pub struct SummaryConfig {
    pub mode: SummaryMode,
    /// The fork that writes the note never writes the addition of a merge beside it.
    pub note_alone: bool,
    pub context_window: u64,
    /// Provider token-count calibration (1.0 when the estimate is exact).
    pub token_calibration: f64,
    /// `compaction.conversationThresholdTokens`, when the operator set one.
    pub conversation_threshold_tokens: Option<u64>,
    /// `handoffTimeoutMs`: the deadline of each request.
    pub timeout_ms: Option<u64>,
}

/// The writing through the route plan: the note by a fork of the cached request while it is warm; recaps, merges and a note no
/// fork writes by the Maintainer, a lighter model, and the conversation's own model last.
pub struct PlannedHandoff {
    pub fork: Arc<dyn ForkSource>,
    pub resolver: Arc<dyn RouteResolver>,
    pub config: SummaryConfig,
}

impl PlannedHandoff {
    /// The session's summary and the compactor's sizing, as [`FreshCompactor::for_session`] wires them.
    pub fn for_session(session: &SessionCompactor) -> Option<(Self, CompactorConfig)> {
        let (policy, config) = CompactorConfig::sized_by(&session.settings)?;
        let summary = PlannedHandoff {
            fork: session.fork.clone(),
            resolver: session.resolver.clone(),
            config: SummaryConfig {
                mode: session.summary_mode,
                note_alone: false,
                context_window: config.context_window,
                token_calibration: policy.token_calibration,
                conversation_threshold_tokens: session.conversation_threshold_tokens,
                timeout_ms: session.settings.handoff_timeout_ms,
            },
        };
        Some((summary, config))
    }

    /// This plan with the summary budgets of the route the run moved to.
    /// The fork source and the route resolver are the caller's to replace.
    pub fn sized(&self, seated: &SeatedRoute) -> Option<Self> {
        let (policy, config) = CompactorConfig::sized_by(&seated.settings)?;
        Some(Self {
            fork: self.fork.clone(),
            resolver: self.resolver.clone(),
            config: SummaryConfig {
                context_window: config.context_window,
                token_calibration: policy.token_calibration,
                timeout_ms: seated.settings.handoff_timeout_ms,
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
    fn resized(&self, seated: &SeatedRoute) -> Option<Arc<dyn HandoffSource>> {
        Some(Arc::new(self.sized(seated)?))
    }

    fn triggered(&self, dropped_tokens: u64) -> bool {
        // A threshold of 1 asks for a summary whatever the size, so also where the rebuild keeps every message.
        ((dropped_tokens as f64 * self.calibration()).ceil() as u64).max(1) >= self.threshold()
    }

    async fn write(&self, work: Work<'_>) -> Result<Handoff, CompactError> {
        let started = tokio::time::Instant::now();
        let writer = Writer::new(&*self.fork, &*self.resolver, self.config.context_window, self.config.timeout_ms, work.spent);
        let steps = plan(self.config.mode, false).steps;
        // The memory's own model is the Maintainer's.
        let recap_steps: Vec<RouteStep> = work.recaps.map(|_| RouteStep::Maintainer).into_iter().chain(steps.iter().copied()).collect();
        let lanes = work.lanes.clone();
        let both = (work.history && work.note && self.combines()).then(Joint::whole);
        let joint = work.joint.or(both.as_ref());
        if !self.combines()
            && let Some(joint) = joint
        {
            joint.part();
        }
        let recipe = Recipe {
            writer: &writer,
            recap_steps: &recap_steps,
            merge_steps: &steps,
            store: work.recaps,
            shares: work.shares,
            lanes,
            ahead: work.forked_only,
            may_wait: work.may_wait,
            joint,
        };
        let note = async {
            if !work.note {
                return Ok(None);
            }
            let _lane = work.lanes.enter().await;
            let route_plan = if work.forked_only { Plan { fork_first: true, steps: Vec::new() } } else { plan(self.config.mode, self.fork.warm()) };
            let records = std::sync::OnceLock::new();
            let isolated = Ask {
                what: "note",
                system: NOTE_SYSTEM,
                prompt: &|room: &Room| isolated_note_request(room, &work.previous.note, records.get_or_init(|| note_records(work.live, work.redactor))),
                read: &|text: &str| Ok(text.to_owned()),
            };
            let offered = match joint {
                Some(joint) => joint.offered().await,
                None => None,
            };
            let combined = match offered {
                Some(combined) => writer.combined(combined).await,
                None => Ok(None),
            };
            let written = match combined {
                Ok(Some(written)) => Ok(written),
                Ok(None) => writer.note(&route_plan, &isolated).await,
                Err(error) if work.forked_only || matches!(error, CompactError::Aborted) => Err(error),
                Err(_) => writer.note_without_fork(&route_plan.steps, &isolated).await,
            };
            match written {
                Ok(written) => Ok(Some(written)),
                // Written ahead, the compaction still can.
                Err(error) if work.forked_only || matches!(error, CompactError::Aborted) || (work.may_wait && !answered(&error)) => Err(error),
                Err(error) => {
                    mixdog_rt::turn_trace!("[compact] note failed, the earlier one stays: {error:?}");
                    Ok(None)
                }
            }
        };
        let history = async { if work.history { recipe.write(work.previous, work.material).await } else { Ok((Kept::default(), false)) } };
        let (note, (mut kept, failed)) = tokio::try_join!(note, history)?;
        writer.finished();
        let (usage, input_excludes_cache) = writer.usage();
        let earlier = || if work.note { work.previous.note.clone() } else { String::new() };
        let (note, route) = note.map_or_else(|| (earlier(), None), |(note, route)| (note, Some(route)));
        kept.note = note;
        Ok(Handoff { kept, failed, covers: None, usage, input_excludes_cache, summary_ms: elapsed_ms(started), route })
    }

    fn combines(&self) -> bool {
        !self.config.note_alone && self.config.mode == SummaryMode::Smart && self.fork.warm()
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

    fn pinned(&self) -> Option<Arc<dyn HandoffSource>> {
        Some(Arc::new(PlannedHandoff { fork: self.fork.clone(), resolver: self.resolver.clone(), config: self.config.clone() }))
    }
}
