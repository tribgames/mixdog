//! Background compaction: what stands for the rows that will leave (recaps and the running summary, [`Part::History`]) and
//! the work note, a fork of the session's warm cached request ([`Part::Note`]), written ahead of the trigger, held unapplied, and
//! swapped in at the trigger with the messages that came after them kept. The transcript is never rewritten early: the cache
//! breaks once, at the swap. A part still being written at the trigger is swapped in at the first request after it is done;
//! only a session that has run as far past the trigger as it may waits for it. What a compaction left to be merged is written
//! right after it was stored ([`SummaryPrep::stored`]), and held the same way.

use std::collections::VecDeque;
use std::hash::Hasher;
use std::sync::{Arc, Mutex, PoisonError};

use mixdog_core_api::domain::provider::{Role, Usage};

use super::combined::Joint;
use super::compactor::Handoff;
use super::dropped::Redactor;
use super::history::HeldHistory;
use super::lanes::{CALLS_AT_ONCE, Lanes};
use super::sizes::RESULTS_IN_TURN;
use super::summary_run::spent_together;
use crate::env::{CompactError, Compactor, SummaryRouteUsed, SummarySpend, SummarySpendLog};
use crate::message::AgentMessage;

/// What a session may grow by while its summary is written, in the provider's tokens: it runs past the trigger by what of
/// this its limits allow, and starts the summary ahead by the rest. Writing one took 39 s at the median and 55 s at the 95th
/// percentile (163 live ones, to 12-28); in 50 s of work a session grew by 7,700 at the median, 21,000 at the 90th
/// percentile and 27,900 at the 95th (27,230 stretches, 12-07 to 12-28).
pub const PREP_WRITING_TOKENS: u64 = 25_000;
/// How many requests of the session's own growth ahead of the trigger a summary starts, where that is further.
pub const PREP_LEAD_REQUESTS: u64 = 3;
/// The most tokens before the trigger a summary starts at.
pub const PREP_MAX_LEAD_TOKENS: u64 = 60_000;
/// Per-request prompt growth until the session has measured its own: the 30-day ledger means (Lead 2,843, agents 3,686).
pub const DEFAULT_LEAD_GROWTH_TOKENS: u64 = 3_000;
pub const DEFAULT_AGENT_GROWTH_TOKENS: u64 = 4_000;
/// Growth samples the moving average holds.
const GROWTH_SAMPLES: usize = 8;
/// The most of the trigger a part starts ahead of it.
const PREP_LEAD_SHARE: f64 = 0.25;
/// What a round of recaps reads: [`CALLS_AT_ONCE`] stretches of the usual length.
const ROUND_TOKENS: u64 = CALLS_AT_ONCE as u64 * 2_000;
/// What a session may grow by while a round of recaps is written, a fifth of what it does while a note is.
const ROUND_GROWTH_TOKENS: u64 = 5_000;
/// How much more has to leave before a history written ahead is brought up to it: one stretch.
const HISTORY_BEHIND_TOKENS: u64 = 1_500;
/// The tool results after a note, which it cannot tell of and a compaction so keeps, that still go beside it.
const MOST_RESULTS_AFTER_NOTE: usize = 2 * RESULTS_IN_TURN;
/// Failed summaries after which the session prepares none.
pub const PREP_MAX_FAILURES: u32 = 2;

/// What is written ahead, each on its own.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Part {
    History,
    Note,
}

const PARTS: [Part; 2] = [Part::History, Part::Note];

impl Part {
    fn name(self) -> &'static str {
        match self {
            Self::History => "history",
            Self::Note => "note",
        }
    }
}

/// When the session compacts, in the provider's tokens.
#[derive(Clone, Copy, Debug)]
pub struct PrepLimits {
    pub trigger_tokens: u64,
    /// How far past the trigger requests may leave while a part is written.
    pub overrun_tokens: u64,
}

impl PrepLimits {
    /// How far before the trigger the note of a session that grows by `growth` a request starts, at least a request ahead; and
    /// its history, by as much more as the recaps of `unwritten` tokens take.
    fn lead_tokens(&self, growth: u64, unwritten: u64) -> u64 {
        let rounds = unwritten.div_ceil(ROUND_TOKENS).saturating_sub(1) * ROUND_GROWTH_TOKENS;
        let written_ahead = (PREP_WRITING_TOKENS + rounds).saturating_sub(self.overrun_tokens);
        let most = ((self.trigger_tokens as f64 * PREP_LEAD_SHARE) as u64).min(PREP_MAX_LEAD_TOKENS);
        (growth * PREP_LEAD_REQUESTS).max(written_ahead).min(most).max(growth)
    }
}

/// A note written ahead.
#[derive(Clone, Debug)]
pub struct HeldNote {
    pub text: String,
    /// The first message it has not seen: the request the settled response answered ended just before it.
    pub anchor: usize,
    pub route: Option<SummaryRouteUsed>,
}

/// What was written ahead, taken for the swap.
#[derive(Clone, Debug, Default)]
pub struct PreparedSummary {
    pub history: Option<HeldHistory>,
    pub note: Option<HeldNote>,
    pub summary_ms: f64,
}

/// What a finished background summary spent, for the run to record as a compaction's own usage.
#[derive(Debug)]
pub struct PrepBill {
    pub usage: Option<Usage>,
    pub input_excludes_cache: bool,
    pub summary_ms: Option<f64>,
    pub spends: Vec<SummarySpend>,
}

/// The conversation at a settled response, at the trigger or at rest, and the compactor that reads and writes it.
pub struct SwapPoint<'a> {
    pub session: &'a str,
    pub messages: &'a [AgentMessage],
    pub provider: &'a str,
    pub model: &'a str,
    pub limits: PrepLimits,
    pub by: &'a dyn Compactor,
}

/// What a preparation writes by: where its requests are entered as they are answered, the lanes they take, and what joins it to
/// the other part started with it.
#[derive(Default)]
pub struct Preparation {
    pub spent: SummarySpendLog,
    pub lanes: Lanes,
    pub joint: Joint,
}

/// What a part covers: the conversation before the anchor (the leading system messages are rebuilt each turn and take no
/// part), on the session's route then. Any rewrite of those messages, in the run or by an undo, a rewind or an edit outside it,
/// a mark that makes a value in them sensitive, and the memory's switch change the digest.
#[derive(Clone, PartialEq, Eq, Debug)]
struct PrepKey {
    /// Conversation messages before the anchor.
    covered: usize,
    digest: u64,
    provider: String,
    model: String,
}

fn leading_system(messages: &[AgentMessage]) -> usize {
    messages.iter().take_while(|m| m.role() == Role::System).count()
}

/// What the conversation says, as its stored rows give it back: each message's role, text, tool calls and the call it
/// answers. Wire and bookkeeping fields (routing, ids, cache marks) are left out, so the messages a run holds and the same
/// messages rebuilt from their rows at the next send digest alike. With `redactor`, as it shows them; `None` where a row it
/// gives cannot be read back.
pub fn digest(messages: &[AgentMessage], redactor: Option<&dyn Redactor>) -> Option<u64> {
    if let Some(redactor) = redactor {
        let shown = redactor.redact(messages.iter().map(crate::message_row::row_of).collect());
        return digest(&shown.iter().map(crate::message_row::message_of).collect::<Result<Vec<_>, _>>().ok()?, None);
    }
    let mut hasher = std::hash::DefaultHasher::new();
    let mut field = |text: &str| {
        hasher.write(text.as_bytes());
        hasher.write_u8(0);
    };
    for message in messages {
        field(&format!("{:?}", message.role()));
        field(&message.text());
        for call in message.tool_calls() {
            field(&call.id);
            field(&call.name);
            field(&call.arguments.to_string());
        }
        field(message.tool_call_id().unwrap_or(""));
        field("\u{1}");
    }
    Some(hasher.finish())
}

impl PrepKey {
    /// `None` for a conversation that cannot be read: nothing written of it could be told to stand for it.
    fn of(point: &SwapPoint<'_>) -> Option<Self> {
        let leading = leading_system(point.messages);
        Some(Self {
            covered: point.messages.len() - leading,
            digest: point.by.said_digest(&point.messages[leading..])?,
            provider: point.provider.to_owned(),
            model: point.model.to_owned(),
        })
    }

    /// The anchor in the conversation of `point`, when it still holds the covered part unchanged; else why not.
    fn anchor_in(&self, point: &SwapPoint<'_>) -> Result<usize, &'static str> {
        if self.provider != point.provider || self.model != point.model {
            return Err("swap_unsupported");
        }
        let leading = leading_system(point.messages);
        let anchor = leading + self.covered;
        if anchor > point.messages.len() || point.by.said_digest(&point.messages[leading..anchor]) != Some(self.digest) {
            return Err("prefix_changed");
        }
        Ok(anchor)
    }
}

/// Whether the messages from `anchor` on answer a tool call made before it: the swap would split the pair.
fn splits_tool_pair(messages: &[AgentMessage], anchor: usize) -> bool {
    let (head, tail) = messages.split_at(anchor.min(messages.len()));
    let called_before: std::collections::HashSet<&str> = head.iter().flat_map(|m| m.tool_calls().iter().map(|call| call.id.as_str())).collect();
    tail.iter().filter_map(AgentMessage::tool_call_id).any(|id| called_before.contains(id))
}

type Outcome = Arc<Mutex<Option<Result<Handoff, CompactError>>>>;

struct Job {
    key: PrepKey,
    /// Of a history: what had to leave when it was started.
    unwritten: u64,
    /// Of a note: started again from a newer anchor because more results followed the first than go beside it.
    reprepared: bool,
    /// Written while the session sat idle, for its auto-clear.
    idle: bool,
    /// It stands for the idle session's summary: written as one, or held for the trigger when that one was due.
    resting: bool,
    /// Of a history: started with a note whose fork may be writing for it.
    joined: bool,
    /// Its session unloaded while at rest: the summary waits for the session's next load ([`SummaryPrep::unload`]).
    kept: bool,
    outcome: Outcome,
    done: tokio::sync::watch::Receiver<bool>,
    /// Told once someone waits for it.
    waited: tokio::sync::watch::Sender<bool>,
    task: tokio::task::AbortHandle,
    ready: Option<Handoff>,
}

impl Job {
    /// Where the messages it has not seen start in the conversation of `point`, when it still goes with it.
    fn anchor(&self, part: Part, point: &SwapPoint<'_>) -> Result<usize, &'static str> {
        let anchor = self.key.anchor_in(point)?;
        match part {
            Part::Note if point.by.results_in(&point.messages[anchor..]) > MOST_RESULTS_AFTER_NOTE => Err("results_outgrown"),
            Part::Note if splits_tool_pair(point.messages, anchor) => Err("splits_tool_pair"),
            _ => Ok(anchor),
        }
    }
}

#[derive(Default)]
struct Slot {
    job: Option<Job>,
    failures: u32,
}

#[derive(Default)]
struct State {
    history: Slot,
    note: Slot,
    growth: VecDeque<u64>,
    last_prompt: Option<u64>,
    /// Told as each job that was let go in flight has ended and billed.
    ending: Vec<tokio::sync::watch::Receiver<bool>>,
    /// The last compaction reached no model.
    unreached: bool,
    waiting: Option<Waiting>,
}

/// A compaction that reached no model waits for the next occasion: another route of the session, or so much more in it.
struct Waiting {
    provider: String,
    model: String,
    until: u64,
}

/// Where a closed session's summary spend goes: the usage ledger, as its runs' summary spend does.
pub type SpendRecorder = Box<dyn Fn(Vec<SummarySpend>) + Send + Sync>;

/// What ended jobs spent: held for the session's next run to bill, or, once the session closed, handed to its recorder
/// as each job ends.
#[derive(Default)]
struct BillSink {
    pending: Mutex<(Vec<PrepBill>, Option<SpendRecorder>)>,
}

impl BillSink {
    fn push(&self, bill: PrepBill) {
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        match &pending.1 {
            Some(record) => record(bill.spends),
            None => pending.0.push(bill),
        }
    }

    fn take(&self) -> Vec<PrepBill> {
        std::mem::take(&mut self.pending.lock().unwrap_or_else(PoisonError::into_inner).0)
    }

    fn is_empty(&self) -> bool {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner).0.is_empty()
    }

    fn closed(&self) -> bool {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner).1.is_some()
    }

    /// The session closed: what waits is recorded now, and what a job still ending spends is recorded when it ends.
    fn close(&self, record: SpendRecorder) {
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        for bill in std::mem::take(&mut pending.0) {
            record(bill.spends);
        }
        pending.1 = Some(record);
    }

    /// The session is loaded and writes summaries again: its runs bill them.
    fn reopen(&self) {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner).1 = None;
    }
}

type Bills = Arc<BillSink>;

/// One session's background compaction: of each part at most one in flight or held, its failures, and the session's prompt
/// growth.
#[derive(Default)]
pub struct SummaryPrep {
    state: Mutex<State>,
    bills: Bills,
    lanes: Lanes,
}

fn held_history(handoff: Handoff) -> Option<HeldHistory> {
    Some(HeldHistory { covers: handoff.covers?, kept: handoff.kept })
}

fn trace(session: &str, part: Part, event: &str, reason: &str) {
    let session = if session.is_empty() { "none" } else { session };
    mixdog_rt::turn_trace!("[compact] prep session={session} part={} event={event} reason={reason}", part.name());
}

fn bill_of(handoff: Option<&Handoff>, spent: &SummarySpendLog) -> PrepBill {
    let spends = handoff.map_or_else(
        || spent.take(),
        |handoff| spent.take_or(handoff.usage.as_ref(), handoff.input_excludes_cache, handoff.route.as_ref(), Some(handoff.summary_ms)),
    );
    // A summary that never came back still spent what its requests reported: those requests are the usage.
    let (usage, input_excludes_cache) = spent_together(&spends);
    PrepBill { usage, input_excludes_cache, summary_ms: handoff.map(|h| h.summary_ms), spends }
}

/// Bills a job once its task has ended, however it ended (returned, or aborted and dropped): what the summary reported
/// when it came back, else what its answered requests reported. A job that reported nothing bills nothing. `done` is told after.
struct BillOnEnd {
    by: Arc<Preparation>,
    bills: Bills,
    written: Option<PrepBill>,
    done: tokio::sync::watch::Sender<bool>,
}

impl Drop for BillOnEnd {
    fn drop(&mut self) {
        let bill = self.written.take().unwrap_or_else(|| bill_of(None, &self.by.spent));
        if bill.usage.is_some() || !bill.spends.is_empty() {
            self.bills.push(bill);
        }
        self.done.send_replace(true);
    }
}

/// What a job is started for.
struct Start {
    part: Part,
    /// The history it goes on from.
    ahead: Option<HeldHistory>,
    unwritten: u64,
    reprepared: bool,
    idle: bool,
    joint: Option<Joint>,
}

impl Start {
    fn of(part: Part) -> Self {
        Self { part, ahead: None, unwritten: 0, reprepared: false, idle: false, joint: None }
    }
}

impl State {
    fn slot(&mut self, part: Part) -> &mut Slot {
        match part {
            Part::History => &mut self.history,
            Part::Note => &mut self.note,
        }
    }

    fn jobs(&mut self) -> impl Iterator<Item = &mut Job> {
        [&mut self.history, &mut self.note].into_iter().filter_map(|slot| slot.job.as_mut())
    }

    /// Takes in what finished jobs wrote: it is held, a failure counted, of a part of it too. A part written whole clears its
    /// count: only failures in a row stop it.
    fn poll(&mut self, session: &str) {
        for part in PARTS {
            let slot = self.slot(part);
            let Some(job) = slot.job.as_mut() else { continue };
            if job.ready.is_some() || !*job.done.borrow() {
                continue;
            }
            let outcome = job.outcome.lock().unwrap_or_else(PoisonError::into_inner).take();
            match outcome {
                Some(Ok(handoff)) => {
                    if handoff.failed {
                        slot.failures += 1;
                        trace(session, part, "failed", "in_part");
                    } else {
                        slot.failures = 0;
                    }
                    job.ready = Some(handoff);
                }
                Some(Err(CompactError::Aborted)) | None => slot.job = None,
                Some(Err(error)) => {
                    slot.failures += 1;
                    trace(session, part, "failed", &format!("{error:?}"));
                    slot.job = None;
                }
            }
        }
    }

    /// Lets a job go; one in flight is stopped, and bills what it spent once its task has ended.
    fn discard(&mut self, session: &str, part: Part, reason: &str) {
        self.poll(session);
        if let Some(job) = self.slot(part).job.take() {
            job.task.abort();
            self.still_ending();
            if !*job.done.borrow() {
                self.ending.push(job.done);
            }
            trace(session, part, "discarded", reason);
        }
    }

    /// Whether a job that was let go has not ended yet.
    fn still_ending(&mut self) -> bool {
        self.ending.retain(|done| !*done.borrow());
        !self.ending.is_empty()
    }

    fn discard_where(&mut self, session: &str, reason: &str, which: impl Fn(&Job) -> bool) {
        self.poll(session);
        for part in PARTS {
            if self.slot(part).job.as_ref().is_some_and(&which) {
                self.discard(session, part, reason);
            }
        }
    }

    /// Where what a part has not seen starts in the conversation of `point`; a job that no longer goes with it is let go.
    fn fitting(&mut self, part: Part, point: &SwapPoint<'_>) -> Option<usize> {
        let anchor = self.slot(part).job.as_ref()?.anchor(part, point);
        anchor.map_err(|reason| self.discard(point.session, part, reason)).ok()
    }

    /// Starts a part by `point.by`, pinned to the request settled now, whatever the session sends before the job runs. `false`
    /// where it writes nothing ahead.
    fn start(&mut self, point: &SwapPoint<'_>, (bills, lanes): (&Bills, &Lanes), start: Start) -> bool {
        let Start { part, ahead, unwritten, reprepared, idle, joint } = start;
        let joined = part == Part::History && joint.is_some();
        let (Some(writer), Some(key)) = (point.by.pin_summary(), PrepKey::of(point)) else {
            trace(point.session, part, "skipped", "swap_unsupported");
            return false;
        };
        bills.reopen();
        let messages = point.messages.to_vec();
        let (waited, is_waited) = tokio::sync::watch::channel(false);
        let by = Arc::new(Preparation { spent: SummarySpendLog::default(), lanes: lanes.preparing(is_waited), joint: joint.unwrap_or_default() });
        let outcome: Outcome = Arc::default();
        let (done_tx, done) = tokio::sync::watch::channel(false);
        let held = outcome.clone();
        // Made before the task, so a task aborted before its first poll still bills when its future is dropped.
        let ended = BillOnEnd { by, bills: bills.clone(), written: None, done: done_tx };
        let task = tokio::spawn(async move {
            let mut ended = ended;
            // No warm fork left to it is no failure.
            let written = writer.prepare_summary(part, &messages, ahead.as_ref(), &ended.by).await.unwrap_or(Err(CompactError::Aborted));
            ended.written = Some(bill_of(written.as_ref().ok(), &ended.by.spent));
            *held.lock().unwrap_or_else(PoisonError::into_inner) = Some(written);
        })
        .abort_handle();
        self.slot(part).job = Some(Job { key, unwritten, reprepared, idle, resting: idle, joined, kept: false, outcome, done, waited, task, ready: None });
        let why = match (idle, reprepared) {
            (true, _) => "idle_before_expiry",
            (_, true) => "results_outgrown",
            _ => "lead",
        };
        trace(point.session, part, "started", why);
        true
    }

    /// Starts the parts that are due together: the fork that writes the note can then write the addition of the history's merge.
    fn start_all(&mut self, point: &SwapPoint<'_>, with: (&Bills, &Lanes), (mut history, mut note): (Option<Start>, Option<Start>)) -> bool {
        if let (Some(history), Some(note)) = (&mut history, &mut note) {
            let (offers, offered) = Joint::halves();
            (history.joint, note.joint) = (Some(offers), Some(offered));
        }
        let mut started = false;
        for start in [history, note].into_iter().flatten() {
            started |= self.start(point, with, start);
        }
        started
    }

    /// The history is started once the room left to the trigger is within its lead, and brought up to what has to leave since,
    /// not before that is due either; a conversation whose rows all stay needs none, unless recaps it holds have to be merged.
    fn history_due(&mut self, point: &SwapPoint<'_>, room: u64, growth: u64) -> Option<Start> {
        let part = Part::History;
        let held = self.fitting(part, point).is_some();
        if room > PREP_MAX_LEAD_TOKENS.max(growth) || self.history.failures >= PREP_MAX_FAILURES {
            return None;
        }
        let unwritten = point.by.unwritten_tokens(point.messages);
        let mut ahead = None;
        if held {
            let behind = |job: &mut Job| {
                job.ready.is_some() && unwritten >= job.unwritten + HISTORY_BEHIND_TOKENS && room <= point.limits.lead_tokens(growth, unwritten - job.unwritten)
            };
            ahead = self.history.job.take_if(behind)?.ready.and_then(held_history);
        } else if (unwritten == 0 && !point.by.merge_due(point.messages)) || room == 0 || room > point.limits.lead_tokens(growth, unwritten) {
            return None;
        }
        Some(Start { ahead, unwritten, ..Start::of(part) })
    }

    /// The note is started once the room left to the trigger is within its lead, or with the `history` whose merge its fork can
    /// write. One held for the trigger that more results followed than go beside it is written once more from this newer anchor;
    /// one written for a rest is only let go.
    fn note_due(&mut self, point: &SwapPoint<'_>, room: u64, growth: u64, history: Option<&Start>) -> Option<Start> {
        let part = Part::Note;
        let mut reprepared = false;
        if let Some(job) = &self.note.job {
            match job.key.anchor_in(point) {
                Err(reason) => self.discard(point.session, part, reason),
                Ok(anchor) => {
                    let outgrown = job.ready.is_some() && point.by.results_in(&point.messages[anchor..]) > RESULTS_IN_TURN;
                    if !outgrown || job.reprepared {
                        return None;
                    }
                    reprepared = !job.idle;
                    self.discard(point.session, part, "results_outgrown");
                }
            }
        }
        let combines = || history.is_some_and(|history| point.by.merges_ahead(point.messages, history.ahead.as_ref()));
        let early = || room == 0 || (room > point.limits.lead_tokens(growth, 0) && !combines());
        if self.note.failures >= PREP_MAX_FAILURES || (!reprepared && early()) {
            return None;
        }
        if let Err(reason) = point.by.can_prepare_summary() {
            trace(point.session, part, "skipped", reason);
            return None;
        }
        Some(Start { reprepared, ..Start::of(part) })
    }

    fn growth_tokens(&self, agent_owner: bool) -> u64 {
        if self.growth.is_empty() {
            return if agent_owner { DEFAULT_AGENT_GROWTH_TOKENS } else { DEFAULT_LEAD_GROWTH_TOKENS };
        }
        self.growth.iter().sum::<u64>() / self.growth.len() as u64
    }

    fn observe(&mut self, prompt: u64) {
        if let Some(previous) = self.last_prompt
            && prompt > previous
        {
            if self.growth.len() == GROWTH_SAMPLES {
                self.growth.pop_front();
            }
            self.growth.push_back(prompt - previous);
        }
        self.last_prompt = Some(prompt);
    }
}

impl SummaryPrep {
    pub fn new() -> Self {
        Self::default()
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Right after a settled response that measured `prompt_tokens`: records the growth, takes in what is finished, lets go
    /// what the conversation no longer matches, and starts what is due. `true` when anything was.
    pub fn settled(&self, point: &SwapPoint<'_>, prompt_tokens: u64, agent_owner: bool) -> bool {
        let mut state = self.state();
        state.poll(point.session);
        state.observe(prompt_tokens);
        let growth = state.growth_tokens(agent_owner);
        let room = point.limits.trigger_tokens.saturating_sub(prompt_tokens);
        let history = state.history_due(point, room, growth);
        let note = state.note_due(point, room, growth, history.as_ref());
        state.start_all(point, (&self.bills, &self.lanes), (history, note))
    }

    /// A compaction was stored, and the session goes on with the conversation of `point`: the merge it left is started, however
    /// far the trigger is. Only here, so once for a compaction: one that is stopped or lost waits for the lead, as does one whose
    /// addition the next note's fork can write, as long as nothing else merges what that is shown. `true` when it was.
    pub fn stored(&self, point: &SwapPoint<'_>) -> bool {
        let mut state = self.state();
        let part = Part::History;
        let due = || point.by.merge_due(point.messages) && !point.by.leaves_merge(point.messages);
        if state.fitting(part, point).is_some() || state.history.failures >= PREP_MAX_FAILURES || !due() {
            return false;
        }
        let unwritten = point.by.unwritten_tokens(point.messages);
        state.start(point, (&self.bills, &self.lanes), Start { unwritten, ..Start::of(part) })
    }

    /// The session sits idle and its cache is about to expire: its whole conversation is written for the idle auto-clear to
    /// swap in at the next send, the note on the still-warm cache. A part already written or held that still goes with it stands
    /// for it, and is not started, but a history that much has to leave after since goes on from there; nor is it after the failure cap, or a note no fork can write. `still_idle` is asked under
    /// the lock a turn start's [`Self::drop_idle`] takes: a turn that began first gets no request. `true` when a part started.
    pub fn idle(&self, point: &SwapPoint<'_>, still_idle: &dyn Fn() -> bool) -> bool {
        let mut state = self.state();
        state.poll(point.session);
        if !still_idle() {
            return false;
        }
        let unwritten = point.by.unwritten_tokens(point.messages);
        let mut started = false;
        let mut due = (None, None);
        for part in PARTS {
            if state.fitting(part, point).is_some() {
                let going = state.slot(part).failures < PREP_MAX_FAILURES;
                let behind =
                    |job: &mut Job| going && part == Part::History && !job.idle && job.ready.is_some() && unwritten >= job.unwritten + HISTORY_BEHIND_TOKENS;
                if let Some(ahead) = state.slot(part).job.take_if(behind) {
                    let ahead = ahead.ready.and_then(held_history);
                    started |= state.start(point, (&self.bills, &self.lanes), Start { ahead, unwritten, ..Start::of(part) });
                }
                if let Some(job) = state.slot(part).job.as_mut() {
                    job.resting = true;
                }
                continue;
            }
            if state.slot(part).failures >= PREP_MAX_FAILURES || (part == Part::History && unwritten == 0 && !point.by.merge_due(point.messages)) {
                continue;
            }
            if part == Part::Note
                && let Err(reason) = point.by.can_prepare_summary()
            {
                trace(point.session, part, "skipped", reason);
                continue;
            }
            let start = Some(Start { unwritten, idle: true, ..Start::of(part) });
            match part {
                Part::History => due.0 = start,
                Part::Note => due.1 = start,
            }
        }
        state.start_all(point, (&self.bills, &self.lanes), due) || started
    }

    /// The rest is over, or no summary is to be held for it any more: what was written for the idle auto-clear is let go, as is
    /// what an unload kept for it. Anything started for the trigger stays, and stands for no rest.
    pub fn drop_idle(&self, session: &str) {
        let mut state = self.state();
        state.discard_where(session, "returned", |job| job.idle || job.kept);
        for job in state.jobs() {
            job.resting = false;
        }
    }

    /// Whether a request of `pressure` tokens may leave past the trigger: a part is still being written, would be swapped in as
    /// the conversation stands, and the session has room left to run on in.
    pub fn runs_on(&self, point: &SwapPoint<'_>, pressure: u64) -> bool {
        if pressure >= point.limits.trigger_tokens.saturating_add(point.limits.overrun_tokens) {
            return false;
        }
        let mut state = self.state();
        state.poll(point.session);
        PARTS.into_iter().filter(|part| state.fitting(*part, point).is_some()).count() > 0 && state.jobs().any(|job| job.ready.is_none())
    }

    /// What is held for the request at the trigger, waiting for a part still being written (it started before any the
    /// blocking pass could start now) only when it would go with the conversation. A part whose conversation changed, or that was
    /// written on another route, is let go. What was held while the cache expired is still taken: it needs no cache.
    pub async fn take(&self, point: &SwapPoint<'_>) -> Option<PreparedSummary> {
        self.take_parts(&PARTS, point).await
    }

    /// [`Self::take`] of the history alone, for a compaction that has its note written anew: one still being written does not wait
    /// for the note it was started with, which is let go.
    pub async fn take_history(&self, point: &SwapPoint<'_>) -> Option<PreparedSummary> {
        {
            let mut state = self.state();
            state.poll(point.session);
            let unready = |job: &Option<Job>| job.as_ref().is_some_and(|job| job.ready.is_none());
            if unready(&state.history.job) && unready(&state.note.job) && state.history.job.as_ref().is_some_and(|job| job.joined) {
                state.discard(point.session, Part::Note, "not_waited_for");
            }
        }
        self.take_parts(&[Part::History], point).await
    }

    async fn take_parts(&self, parts: &[Part], point: &SwapPoint<'_>) -> Option<PreparedSummary> {
        let waiting: Vec<_> = {
            let mut state = self.state();
            state.poll(point.session);
            let mut waiting = Vec::new();
            for part in parts {
                state.fitting(*part, point);
                if let Some(job) = state.slot(*part).job.as_ref().filter(|job| job.ready.is_none()) {
                    job.waited.send_replace(true);
                    waiting.push(job.done.clone());
                }
            }
            waiting
        };
        for mut done in waiting {
            let _ = done.wait_for(|done| *done).await;
        }
        let mut state = self.state();
        state.poll(point.session);
        let mut taken = PreparedSummary::default();
        for &part in parts {
            let Some(anchor) = state.fitting(part, point) else { continue };
            let Some(handoff) = state.slot(part).job.take_if(|job| job.ready.is_some()).and_then(|job| job.ready) else { continue };
            trace(point.session, part, "swapped", "trigger");
            // They were written side by side.
            taken.summary_ms = taken.summary_ms.max(handoff.summary_ms);
            match part {
                Part::History => taken.history = held_history(handoff),
                Part::Note => taken.note = Some(HeldNote { text: handoff.kept.note, anchor, route: handoff.route }),
            }
        }
        (taken.history.is_some() || taken.note.is_some()).then_some(taken)
    }

    /// A compaction of the session begins, or ended because it reached no model.
    pub fn set_unreached(&self, unreached: bool) {
        self.state().unreached = unreached;
    }

    /// What a compaction needs is written, or it needed nothing written: none waits any more.
    pub fn written(&self) {
        self.state().waiting = None;
    }

    /// Whether the last compaction failed because no model was reached.
    pub fn unreached(&self) -> bool {
        self.state().unreached
    }

    /// The next compaction nobody asked for waits until the conversation, of `pressure` tokens now, has grown by half the room left
    /// to `limit`, at least by a request and at most by what one grows by while a summary is written. At the limit none waits.
    pub fn wait(&self, point: &SwapPoint<'_>, pressure: u64, limit: u64) {
        let more = (limit.saturating_sub(pressure) / 2).clamp(DEFAULT_LEAD_GROWTH_TOKENS, PREP_WRITING_TOKENS);
        let (provider, model) = (point.provider.to_owned(), point.model.to_owned());
        self.state().waiting = Some(Waiting { provider, model, until: pressure.saturating_add(more).min(limit) });
    }

    pub fn waits(&self, point: &SwapPoint<'_>, pressure: u64) -> bool {
        let of = |waiting: &Waiting| waiting.provider == point.provider && waiting.model == point.model && pressure < waiting.until;
        self.state().waiting.as_ref().is_some_and(of)
    }

    /// The lanes of the session's compactions, which its preparations take too.
    pub fn lanes(&self) -> Lanes {
        self.lanes.clone()
    }

    /// What is still being written is stopped, and gives its lanes back: a compaction that does not take it does not wait behind
    /// it, and one that was stopped waits for it no more.
    pub fn make_way(&self, session: &str, reason: &str) {
        self.state().discard_where(session, reason, |job| job.ready.is_none());
    }

    /// The app ends: everything is let go, and has ended and billed what it spent when this returns, what was let go before
    /// too.
    pub async fn stop(&self, session: &str) {
        let ending = {
            let mut state = self.state();
            state.discard_where(session, "closed", |_| true);
            std::mem::take(&mut state.ending)
        };
        for mut done in ending {
            let _ = done.wait_for(|done| *done).await;
        }
    }

    /// What finished summaries spent since the last call.
    pub fn bills(&self, session: &str) -> Vec<PrepBill> {
        self.state().poll(session);
        self.bills.take()
    }

    /// The session unloads while it rests: what stands for its idle auto-clear, or is still being written for it,
    /// outlives the unload for the next message to swap in; anything else is stopped.
    pub fn unload(&self, session: &str) {
        let mut state = self.state();
        state.discard_where(session, "closed", |job| !job.resting);
        for job in state.jobs() {
            job.kept = true;
        }
    }

    /// The session closed or was deleted: its writing is stopped, and what its jobs spent, now or as a stopped one ends,
    /// goes to `record` instead of waiting for a run that may never come. `true` when something [`Self::unload`] kept is
    /// still held.
    pub fn close(&self, session: &str, record: SpendRecorder) -> bool {
        let kept = {
            let mut state = self.state();
            state.discard_where(session, "closed", |job| !job.kept);
            state.jobs().next().is_some()
        };
        self.bills.close(record);
        kept
    }

    /// The session closed, its transcript was rewritten (undo, rewind, compaction) or its route moved: whatever is in
    /// flight is stopped and whatever is held let go, and no compaction waits for what the one before it did not reach.
    pub fn cancel(&self, session: &str, reason: &str) {
        let mut state = self.state();
        state.discard_where(session, reason, |_| true);
        state.waiting = None;
    }

    /// Writing ahead of the trigger is switched off: whatever is held or being written is let go, except what stands for the
    /// session's rest where that is still `resting`, which has a switch of its own.
    pub fn switched_off(&self, session: &str, resting: bool) {
        self.state().discard_where(session, "precompute_off", |job| !(resting && job.resting));
    }

    /// Something that was let go is still ending, its spend not billed yet.
    pub fn ending(&self) -> bool {
        self.state().still_ending()
    }

    /// Something is being written or held.
    pub fn holds(&self) -> bool {
        self.state().jobs().next().is_some()
    }

    /// The session closed and no summary started since: its spend goes to the recorder it closed with.
    pub fn closed(&self) -> bool {
        self.bills.closed()
    }

    /// Spend no run has billed yet: the session keeps it for its next run.
    pub fn unbilled(&self) -> bool {
        !self.bills.is_empty()
    }
}

#[cfg(test)]
mod tests;
