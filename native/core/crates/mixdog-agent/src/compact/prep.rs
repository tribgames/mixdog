//! Background compaction: a summary written ahead of the trigger from a fork of the session's warm cached request, held
//! unapplied, and swapped in at the trigger with the messages that came after it kept verbatim. The transcript is never
//! rewritten early: the cache breaks once, at the swap.

use std::collections::VecDeque;
use std::hash::Hasher;
use std::sync::{Arc, Mutex, PoisonError};

use futures::future::BoxFuture;
use mixdog_core_api::domain::provider::{Role, Usage};

use crate::compact::compactor::Handoff;
use crate::env::{CompactError, SummaryRouteUsed, SummarySpend, SummarySpendLog};
use crate::message::AgentMessage;

/// The share of the verbatim messages' allowance a summary starts ahead of the trigger: the rest is for the step that
/// passes it. At a 500,000 limit that is 6,750 tokens, and three requests' growth where that is more. Writing a summary took
/// 42-129 s, 80 s at the median (82 live ones, 12-19 to 12-24), in which a session grew by 9,600 at the median: more than
/// half the compactions wait for the rest of it, and starting further ahead only gives the messages since to a second summary.
pub const PREP_LEAD_SHARE: f64 = 0.75;
/// How many requests of the session's own growth ahead of the trigger a summary starts, where that is further.
pub const PREP_LEAD_REQUESTS: u64 = 3;
/// The most tokens before the trigger a summary starts at.
pub const PREP_MAX_LEAD_TOKENS: u64 = 60_000;
/// Per-request prompt growth until the session has measured its own: the 30-day ledger means (Lead 2,843, agents 3,686).
pub const DEFAULT_LEAD_GROWTH_TOKENS: u64 = 3_000;
pub const DEFAULT_AGENT_GROWTH_TOKENS: u64 = 4_000;
/// Growth samples the moving average holds.
const GROWTH_SAMPLES: usize = 8;
/// The share of the compaction target the verbatim messages after a held summary may take, and the share of the trigger
/// that bounds it where the target is large beside the trigger (a limit set far below the window, many tools).
pub const PREP_TAIL_SHARE: f64 = 0.8;
pub const PREP_TAIL_TRIGGER_SHARE: f64 = 0.15;
/// The share of the compaction target they may take whatever the trigger.
pub const PREP_TAIL_LEAST_SHARE: f64 = 0.4;
/// Failed summaries after which the session prepares none.
pub const PREP_MAX_FAILURES: u32 = 2;

/// The session's sizes a summary ahead is timed by and its verbatim messages are held to.
#[derive(Clone, Copy, Debug)]
pub struct PrepLimits {
    /// The compaction trigger, in the provider's tokens.
    pub trigger_tokens: u64,
    /// The compaction target, in estimated tokens as the transcript is metered.
    pub budget_tokens: u64,
    /// What a compaction keeps word for word, in estimated tokens: the messages after a held summary take their room there.
    pub verbatim_tokens: u64,
    /// The provider's tokens to one estimated token.
    pub token_calibration: f64,
}

impl PrepLimits {
    /// What the verbatim messages after a held summary are planned to take and the most they may, in the provider's tokens.
    fn tail(&self) -> (f64, f64) {
        let budget = self.budget_tokens as f64 * self.token_calibration;
        let verbatim = self.verbatim_tokens as f64 * self.token_calibration;
        let planned = (budget * PREP_TAIL_SHARE).min(self.trigger_tokens as f64 * PREP_TAIL_TRIGGER_SHARE).min(verbatim);
        (planned, planned.max(budget * PREP_TAIL_LEAST_SHARE).min(verbatim))
    }

    /// The most the verbatim messages after a held summary may take, in estimated tokens.
    fn tail_tokens(&self) -> u64 {
        (self.tail().1 / self.token_calibration) as u64
    }

    /// How far before the trigger a summary of a session that grows by `growth` a request starts, in the provider's tokens.
    /// Only as many whole requests ahead as the verbatim messages may take, and at least one: the newest step stands outside
    /// their room, so a summary followed by a single request fits whatever that request's size.
    fn lead_tokens(&self, growth: u64) -> u64 {
        let (planned, most) = self.tail();
        let growth = growth.max(1);
        let fitting = ((most / growth as f64) as u64).max(1) * growth;
        ((planned * PREP_LEAD_SHARE) as u64).max(growth * PREP_LEAD_REQUESTS).min(fitting).min(PREP_MAX_LEAD_TOKENS)
    }
}

/// A held summary taken for the swap.
#[derive(Clone, Debug)]
pub struct PreparedSummary {
    pub text: String,
    pub summary_ms: f64,
    pub route: Option<SummaryRouteUsed>,
    /// Where the verbatim messages start: the request the summarized response answered ended just before it.
    pub anchor: usize,
}

/// What a finished background summary spent, for the run to record as a compaction's own usage.
#[derive(Debug)]
pub struct PrepBill {
    pub usage: Option<Usage>,
    pub input_excludes_cache: bool,
    pub summary_ms: Option<f64>,
    pub spends: Vec<SummarySpend>,
}

/// A settled response, as the decision to start a summary reads it.
pub struct PrepPoint<'a> {
    pub session: &'a str,
    /// The transcript the response answered: everything a summary forked now covers.
    pub messages: &'a [AgentMessage],
    pub provider: &'a str,
    pub model: &'a str,
    /// The prompt the provider just measured.
    pub prompt_tokens: u64,
    pub limits: PrepLimits,
    pub agent_owner: bool,
    /// `Ok` when the fork reads a warm cache of the session's own route in a mode that forks; else the skip reason.
    pub can_prepare: &'a (dyn Fn() -> Result<(), &'static str> + Sync),
    pub tail_tokens: &'a (dyn Fn(&[AgentMessage]) -> u64 + Sync),
}

/// The request at the trigger, as the swap reads it; for [`SummaryPrep::idle`], the conversation at rest.
pub struct SwapPoint<'a> {
    pub session: &'a str,
    pub messages: &'a [AgentMessage],
    pub provider: &'a str,
    pub model: &'a str,
    pub limits: PrepLimits,
    pub tail_tokens: &'a (dyn Fn(&[AgentMessage]) -> u64 + Sync),
}

/// What the summary covers: the conversation before the anchor (the leading system messages are rebuilt each turn and
/// take no part), on the route that wrote the cache it read. Any rewrite of those messages, in the run or by an undo, a
/// rewind or an edit outside it, changes the digest.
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
/// messages rebuilt from their rows at the next send digest alike.
fn digest(messages: &[AgentMessage]) -> u64 {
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
    hasher.finish()
}

impl PrepKey {
    fn of(messages: &[AgentMessage], provider: &str, model: &str) -> Self {
        let leading = leading_system(messages);
        Self { covered: messages.len() - leading, digest: digest(&messages[leading..]), provider: provider.to_owned(), model: model.to_owned() }
    }

    /// The anchor in `messages`, when they still hold the covered conversation unchanged; else why not.
    fn anchor_in(&self, messages: &[AgentMessage], provider: &str, model: &str) -> Result<usize, &'static str> {
        if self.provider != provider || self.model != model {
            return Err("swap_unsupported");
        }
        let leading = leading_system(messages);
        let anchor = leading + self.covered;
        if anchor > messages.len() || digest(&messages[leading..anchor]) != self.digest {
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

/// The background summary of `messages` by `writer`, the compactor pinned to the request settled when it was decided on
/// ([`crate::env::Compactor::pin_summary`]). No writer, or no warm fork left to it, writes nothing and is no failure.
pub async fn written_by(
    writer: Option<Arc<dyn crate::env::Compactor>>,
    messages: Vec<AgentMessage>,
    budget_tokens: u64,
    spent: Arc<SummarySpendLog>,
) -> Result<Handoff, CompactError> {
    let Some(writer) = writer else { return Err(CompactError::Aborted) };
    writer.prepare_summary(&messages, budget_tokens, Some(&spent)).await.unwrap_or(Err(CompactError::Aborted))
}

struct Job {
    key: PrepKey,
    /// Started again from a newer anchor because the messages after the first outgrew their share.
    reprepared: bool,
    /// Written while the session sat idle, for its auto-clear.
    idle: bool,
    /// It stands for the idle session's summary: written as one, or held for the trigger when that one was due.
    resting: bool,
    /// Its session unloaded while at rest: the summary waits for the session's next load ([`SummaryPrep::unload`]).
    kept: bool,
    outcome: Outcome,
    done: tokio::sync::watch::Receiver<bool>,
    task: tokio::task::AbortHandle,
    ready: Option<Handoff>,
}

#[derive(Default)]
struct State {
    job: Option<Job>,
    failures: u32,
    growth: VecDeque<u64>,
    last_prompt: Option<u64>,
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

/// One session's background summary: at most one in flight or held, the session's prompt growth, and its failures.
#[derive(Default)]
pub struct SummaryPrep {
    state: Mutex<State>,
    bills: Bills,
}

fn trace(session: &str, event: &str, reason: &str) {
    mixdog_rt::turn_trace!("[compact] prep session={} event={} reason={}", if session.is_empty() { "none" } else { session }, event, reason);
}

fn bill_of(handoff: Option<&Handoff>, spent: &SummarySpendLog) -> PrepBill {
    let mut spends = spent.take();
    if spends.is_empty()
        && let Some(handoff) = handoff
        && let Some(usage) = &handoff.usage
    {
        spends.push(SummarySpend {
            usage: usage.clone(),
            input_excludes_cache: handoff.input_excludes_cache,
            route: handoff.route.clone(),
            fast: false,
            effort: None,
            response_model: None,
            cache_strategy: None,
            duration_ms: Some(handoff.summary_ms),
        });
    }
    // A summary that never came back still spent what its requests reported: those requests are the usage.
    let reported = || spends.iter().fold(None, |total, spend| Some(crate::run::add_usage(total, &spend.usage)));
    PrepBill {
        usage: handoff.and_then(|h| h.usage.clone()).or_else(reported),
        input_excludes_cache: handoff.map_or_else(|| spends.first().is_some_and(|spend| spend.input_excludes_cache), |h| h.input_excludes_cache),
        summary_ms: handoff.map(|h| h.summary_ms),
        spends,
    }
}

/// Bills a job once its task has ended, however it ended (returned, or aborted and dropped): what the summary reported
/// when it came back, else what its answered requests reported. A job that reported nothing bills nothing.
struct BillOnEnd {
    spent: Arc<SummarySpendLog>,
    bills: Bills,
    written: Option<PrepBill>,
}

impl Drop for BillOnEnd {
    fn drop(&mut self) {
        let bill = self.written.take().unwrap_or_else(|| bill_of(None, &self.spent));
        if bill.usage.is_some() || !bill.spends.is_empty() {
            self.bills.push(bill);
        }
    }
}

impl State {
    /// Takes in a finished job's outcome: a summary is held, a failure counted. A summary written clears the count: only
    /// failures in a row stop the session's summaries.
    fn poll(&mut self, session: &str) {
        let Some(job) = self.job.as_mut() else { return };
        if job.ready.is_some() || !*job.done.borrow() {
            return;
        }
        let outcome = job.outcome.lock().unwrap_or_else(PoisonError::into_inner).take();
        match outcome {
            Some(Ok(handoff)) => {
                self.failures = 0;
                job.ready = Some(handoff);
            }
            Some(Err(CompactError::Aborted)) | None => self.job = None,
            Some(Err(error)) => {
                self.failures += 1;
                trace(session, "failed", &format!("{error:?}"));
                self.job = None;
            }
        }
    }

    /// Lets the job go; one in flight is stopped, and bills what it spent once its task has ended.
    fn discard(&mut self, session: &str, reason: &str) {
        self.poll(session);
        if let Some(job) = self.job.take() {
            job.task.abort();
            trace(session, "discarded", reason);
        }
    }

    /// Where the verbatim messages of `point` start under the job's summary, when it covers them and they fit beside it;
    /// else the job is let go (or none is held) and `None`.
    fn fitting(&mut self, point: &SwapPoint<'_>) -> Option<usize> {
        let job = self.job.as_ref()?;
        let refused = match job.key.anchor_in(point.messages, point.provider, point.model) {
            Err(reason) => Err(reason),
            Ok(anchor) if (point.tail_tokens)(&point.messages[anchor..]) > point.limits.tail_tokens() => Err("tail_outgrown"),
            Ok(anchor) if splits_tool_pair(point.messages, anchor) => Err("splits_tool_pair"),
            Ok(anchor) => Ok(anchor),
        };
        refused.map_err(|reason| self.discard(point.session, reason)).ok()
    }

    #[allow(clippy::too_many_arguments, reason = "the job's own facts and where it bills")]
    fn start(
        &mut self,
        session: &str,
        key: PrepKey,
        reprepared: bool,
        idle: bool,
        bills: Bills,
        start: impl FnOnce(Arc<SummarySpendLog>) -> BoxFuture<'static, Result<Handoff, CompactError>>,
    ) {
        bills.reopen();
        let spent = Arc::new(SummarySpendLog::default());
        let outcome: Outcome = Arc::default();
        let (done_tx, done) = tokio::sync::watch::channel(false);
        let written = start(spent.clone());
        let held = outcome.clone();
        // Made before the task, so a task aborted before its first poll still bills when its future is dropped.
        let ended = BillOnEnd { spent, bills, written: None };
        let task = tokio::spawn(async move {
            let mut ended = ended;
            let result = written.await;
            ended.written = Some(bill_of(result.as_ref().ok(), &ended.spent));
            *held.lock().unwrap_or_else(PoisonError::into_inner) = Some(result);
            drop(ended);
            let _ = done_tx.send(true);
        })
        .abort_handle();
        self.job = Some(Job { key, reprepared, idle, resting: idle, kept: false, outcome, done, task, ready: None });
        trace(
            session,
            "started",
            if idle {
                "idle_before_expiry"
            } else if reprepared {
                "tail_outgrown"
            } else {
                "lead"
            },
        );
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

    /// Right after a settled response: records the growth, takes in a finished summary, discards a held one the
    /// conversation no longer matches, and starts one when the room left to the trigger is within the lead. A summary held for
    /// the trigger whose verbatim messages outgrew their share is written once more from this newer anchor; one written for a
    /// rest is only let go. `start` writes the summary of `point.messages` into the log it is given. `true` when a summary
    /// started.
    pub fn settled(&self, point: &PrepPoint<'_>, start: impl FnOnce(Arc<SummarySpendLog>) -> BoxFuture<'static, Result<Handoff, CompactError>>) -> bool {
        let mut state = self.state();
        state.poll(point.session);
        state.observe(point.prompt_tokens);
        let mut reprepared = false;
        if let Some(job) = &state.job {
            match job.key.anchor_in(point.messages, point.provider, point.model) {
                Err(reason) => state.discard(point.session, reason),
                Ok(anchor) => {
                    let outgrown = job.ready.is_some() && (point.tail_tokens)(&point.messages[anchor..]) > point.limits.tail_tokens();
                    if !outgrown || job.reprepared {
                        return false;
                    }
                    reprepared = !job.idle;
                    state.discard(point.session, "tail_outgrown");
                }
            }
        }
        if state.failures >= PREP_MAX_FAILURES {
            return false;
        }
        let room = point.limits.trigger_tokens.saturating_sub(point.prompt_tokens);
        let lead = point.limits.lead_tokens(state.growth_tokens(point.agent_owner));
        if !reprepared && (room == 0 || room > lead) {
            return false;
        }
        if let Err(reason) = (point.can_prepare)() {
            trace(point.session, "skipped", reason);
            return false;
        }
        let key = PrepKey::of(point.messages, point.provider, point.model);
        state.start(point.session, key, reprepared, false, self.bills.clone(), start);
        true
    }

    /// The session sits idle and its cache is about to expire: the summary of its whole conversation is written on the
    /// still-warm cache and held for the idle auto-clear to swap in at the next send. One already written or held that still
    /// fits there stands for it, and nothing starts; nor does it after the failure cap, or when `can_prepare` gives a skip
    /// reason. `still_idle` is asked under the lock a turn start's [`Self::drop_idle`] takes: a turn that began first gets
    /// no fork. `true` when a summary started.
    pub fn idle(
        &self,
        point: &SwapPoint<'_>,
        can_prepare: Result<(), &'static str>,
        still_idle: &dyn Fn() -> bool,
        start: impl FnOnce(Arc<SummarySpendLog>) -> BoxFuture<'static, Result<Handoff, CompactError>>,
    ) -> bool {
        let mut state = self.state();
        state.poll(point.session);
        if !still_idle() {
            return false;
        }
        if state.fitting(point).is_some() {
            if let Some(job) = state.job.as_mut() {
                job.resting = true;
            }
            return false;
        }
        if state.failures >= PREP_MAX_FAILURES {
            return false;
        }
        if let Err(reason) = can_prepare {
            trace(point.session, "skipped", reason);
            return false;
        }
        let key = PrepKey::of(point.messages, point.provider, point.model);
        state.start(point.session, key, false, true, self.bills.clone(), start);
        true
    }

    /// The rest is over, or no summary is to be held for it any more: one written for the idle auto-clear is let go, as is
    /// one an unload kept for it. Any other started for the trigger stays, and stands for no rest.
    pub fn drop_idle(&self, session: &str) {
        let mut state = self.state();
        if state.job.as_ref().is_some_and(|job| job.idle || job.kept) {
            state.discard(session, "returned");
        } else if let Some(job) = state.job.as_mut() {
            job.resting = false;
        }
    }

    /// The held summary for the request at the trigger, waiting for one still being written (it started before any the
    /// blocking pass could start now) only when it would fit. `None`, with the summary discarded, when the conversation it
    /// covers changed, the route is another, the verbatim messages outgrew their share or would split a tool call from its
    /// result. A summary held while the cache expired is still taken: it needs no cache.
    pub async fn take(&self, point: &SwapPoint<'_>) -> Option<PreparedSummary> {
        let waiting = {
            let mut state = self.state();
            state.poll(point.session);
            state.fitting(point)?;
            let job = state.job.as_ref()?;
            (job.ready.is_none()).then(|| job.done.clone())
        };
        if let Some(mut done) = waiting {
            let _ = done.wait_for(|done| *done).await;
        }
        let mut state = self.state();
        state.poll(point.session);
        let anchor = state.fitting(point)?;
        let handoff = state.job.take_if(|job| job.ready.is_some())?.ready?;
        trace(point.session, "swapped", "trigger");
        Some(PreparedSummary { text: handoff.text, summary_ms: handoff.summary_ms, route: handoff.route, anchor })
    }

    /// What finished summaries spent since the last call.
    pub fn bills(&self, session: &str) -> Vec<PrepBill> {
        self.state().poll(session);
        self.bills.take()
    }

    /// The session unloads while it rests: the summary that stands for its idle auto-clear, or is still being written,
    /// outlives the unload for the next message to swap in; any other is stopped.
    pub fn unload(&self, session: &str) {
        let mut state = self.state();
        state.poll(session);
        match state.job.as_mut().filter(|job| job.resting) {
            Some(job) => job.kept = true,
            None => state.discard(session, "closed"),
        }
    }

    /// The session closed or was deleted: its summary is stopped, and what its jobs spent, now or as a stopped one ends,
    /// goes to `record` instead of waiting for a run that may never come. `true` when a summary [`Self::unload`] kept is
    /// still held.
    pub fn close(&self, session: &str, record: SpendRecorder) -> bool {
        let kept = {
            let mut state = self.state();
            state.poll(session);
            let kept = state.job.as_ref().is_some_and(|job| job.kept);
            if !kept {
                state.discard(session, "closed");
            }
            kept
        };
        self.bills.close(record);
        kept
    }

    /// The session closed, its transcript was rewritten (undo, rewind, compaction) or its route moved: any summary in
    /// flight is stopped and any held one let go.
    pub fn cancel(&self, session: &str, reason: &str) {
        self.state().discard(session, reason);
    }

    /// Summaries ahead of the trigger are switched off: any held or being written is let go, except one that stands for the
    /// session's rest, which has a switch of its own.
    pub fn cancel_for_trigger(&self, session: &str, reason: &str) {
        let mut state = self.state();
        if state.job.as_ref().is_some_and(|job| !job.resting) {
            state.discard(session, reason);
        }
    }

    /// A summary is being written or held.
    pub fn holds(&self) -> bool {
        self.state().job.is_some()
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
mod tests {
    use super::*;

    fn conversation(turns: usize) -> Vec<AgentMessage> {
        use mixdog_core_api::domain::provider::{Content, Message};
        let mut messages = vec![AgentMessage::new(Message::new(Role::System, Content::Text("rules".to_owned().into())))];
        for i in 0..turns {
            messages.push(AgentMessage::user(format!("q{i}")));
            messages.push(AgentMessage::assistant(format!("a{i}"), Vec::new()));
        }
        messages
    }

    fn handoff(text: &str) -> Handoff {
        Handoff {
            text: text.into(),
            usage: Some(Usage { input_tokens: 10, output_tokens: 5, ..Usage::default() }),
            input_excludes_cache: false,
            summary_ms: 7.0,
            route: None,
        }
    }

    const LIMITS: PrepLimits = PrepLimits { trigger_tokens: 170_000, budget_tokens: 25_000, verbatim_tokens: 25_000, token_calibration: 1.0 };

    fn point<'a>(
        messages: &'a [AgentMessage],
        prompt: u64,
        can: &'a (dyn Fn() -> Result<(), &'static str> + Sync),
        tail: &'a (dyn Fn(&[AgentMessage]) -> u64 + Sync),
    ) -> PrepPoint<'a> {
        PrepPoint {
            session: "s",
            messages,
            provider: "p",
            model: "m",
            prompt_tokens: prompt,
            limits: LIMITS,
            agent_owner: false,
            can_prepare: can,
            tail_tokens: tail,
        }
    }

    fn swap<'a>(messages: &'a [AgentMessage], provider: &'a str, tail: &'a (dyn Fn(&[AgentMessage]) -> u64 + Sync)) -> SwapPoint<'a> {
        SwapPoint { session: "s", messages, provider, model: "m", limits: LIMITS, tail_tokens: tail }
    }

    fn written(text: &'static str) -> impl FnOnce(Arc<SummarySpendLog>) -> BoxFuture<'static, Result<Handoff, CompactError>> {
        move |_| Box::pin(async move { Ok(handoff(text)) })
    }

    const WARM: &(dyn Fn() -> Result<(), &'static str> + Sync) = &|| Ok(());
    const SMALL: &(dyn Fn(&[AgentMessage]) -> u64 + Sync) = &|m: &[AgentMessage]| m.len() as u64 * 100;

    /// Only a summary request that failed counts toward the cap, and a summary written clears the count: no fork left to
    /// write one is no failure, and failures apart from each other never stop the session's summaries.
    #[tokio::test]
    async fn only_failures_in_a_row_stop_the_summaries() {
        let messages = conversation(3);
        let failing = || -> BoxFuture<'static, Result<Handoff, CompactError>> { Box::pin(async { Err(CompactError::Failed("no".into())) }) };
        let prep = SummaryPrep::new();
        for _ in 0..3 {
            assert!(prep.settled(&point(&messages, 165_000, WARM, SMALL), |spent| Box::pin(written_by(None, Vec::new(), 1, spent))));
            prep.take(&swap(&messages, "p", SMALL)).await;
        }
        for outcome in [false, true, false] {
            let start = move |_: Arc<SummarySpendLog>| -> BoxFuture<'static, Result<Handoff, CompactError>> {
                if outcome { Box::pin(async { Ok(handoff("ok")) }) } else { failing() }
            };
            assert!(prep.settled(&point(&messages, 165_000, WARM, SMALL), start));
            prep.take(&swap(&messages, "p", SMALL)).await;
        }
        assert!(prep.settled(&point(&messages, 165_000, WARM, SMALL), written("s")), "one failure since the last summary");
    }

    /// Whatever ends a summary, its spend reaches the bills with its usage: one finished but let go before anyone took it
    /// in, and one stopped in flight for the requests it got answers to.
    #[tokio::test]
    async fn every_summary_spend_is_billed_however_it_ends() {
        let messages = conversation(3);
        let prep = SummaryPrep::new();
        assert!(prep.settled(&point(&messages, 165_000, WARM, SMALL), written("held")));
        while !prep.state().job.as_ref().is_some_and(|job| *job.done.borrow()) {
            tokio::task::yield_now().await;
        }
        prep.cancel("s", "closed");
        let finished = prep.bills("s");
        assert_eq!(finished.len(), 1);
        assert_eq!(finished[0].usage.as_ref().map(|usage| usage.output_tokens), Some(5), "the finished summary's usage");

        let answered = Usage { input_tokens: 40, output_tokens: 3, ..Usage::default() };
        let spend = SummarySpend {
            usage: answered.clone(),
            input_excludes_cache: false,
            route: None,
            fast: false,
            effort: None,
            response_model: None,
            cache_strategy: None,
            duration_ms: None,
        };
        assert!(prep.settled(&point(&messages, 165_000, WARM, SMALL), move |spent| {
            spent.push(spend);
            Box::pin(futures::future::pending())
        }));
        prep.cancel("s", "closed");
        // Billed once the stopped task has ended, not read while it may still be writing.
        while !prep.unbilled() {
            tokio::task::yield_now().await;
        }
        let stopped = prep.bills("s");
        assert_eq!(stopped.len(), 1);
        assert_eq!(stopped[0].usage, Some(answered), "what the answered request reported");
        assert!(!prep.unbilled());
    }

    /// A closed session's spend is recorded at the close, and a summary stopped there is recorded once its task ends: none
    /// waits for a next run.
    #[tokio::test]
    async fn a_closed_sessions_summary_spend_is_recorded_at_the_close() {
        let messages = conversation(3);
        let prep = SummaryPrep::new();
        assert!(prep.settled(&point(&messages, 165_000, WARM, SMALL), written("held")));
        while !prep.unbilled() {
            tokio::task::yield_now().await;
        }
        let answered = Usage { input_tokens: 40, output_tokens: 3, ..Usage::default() };
        let spend = SummarySpend {
            usage: answered.clone(),
            input_excludes_cache: false,
            route: None,
            fast: false,
            effort: None,
            response_model: None,
            cache_strategy: None,
            duration_ms: None,
        };
        prep.take(&swap(&messages, "p", SMALL)).await.expect("held");
        assert!(prep.settled(&point(&messages, 165_000, WARM, SMALL), move |spent| {
            spent.push(spend);
            Box::pin(futures::future::pending())
        }));
        let recorded: Arc<Mutex<Vec<Usage>>> = Arc::default();
        let into = recorded.clone();
        prep.close("s", Box::new(move |spends| into.lock().unwrap().extend(spends.into_iter().map(|spend| spend.usage))));
        assert_eq!(recorded.lock().unwrap().len(), 1, "the written summary's spend, at the close");
        while recorded.lock().unwrap().len() < 2 {
            tokio::task::yield_now().await;
        }
        assert_eq!(recorded.lock().unwrap()[1], answered, "the stopped summary's, once its task ended");
        assert!(!prep.unbilled() && prep.bills("s").is_empty(), "nothing left for a next run");
    }

    /// The swap decides on the messages at hand before waiting: a summary whose verbatim messages would not fit is let go
    /// at once, not waited for.
    #[tokio::test]
    async fn a_summary_that_would_not_fit_is_not_waited_for() {
        let messages = conversation(3);
        let prep = SummaryPrep::new();
        assert!(prep.settled(&point(&messages, 165_000, WARM, SMALL), |_| Box::pin(futures::future::pending())));
        let big: &(dyn Fn(&[AgentMessage]) -> u64 + Sync) = &|m: &[AgentMessage]| m.len() as u64 * 6_000;
        let taken = tokio::time::timeout(std::time::Duration::from_secs(5), prep.take(&swap(&conversation(6), "p", big))).await;
        assert!(matches!(taken, Ok(None)), "declined without waiting on the summary in flight");
        assert!(!prep.holds());
    }

    /// A summary written over the messages a run holds is swapped in over the same messages rebuilt from their stored rows,
    /// as the auto-clear at the next send reads them.
    #[tokio::test]
    async fn a_summary_written_in_a_run_swaps_in_over_the_rows_rebuilt_at_the_next_send() {
        use crate::message::ToolKind;
        use crate::message_row::{message_of, row_of};
        use mixdog_core_api::domain::provider::ToolCall;
        let call = ToolCall { id: "c1".into(), name: "read".into(), arguments: serde_json::json!({ "path": "a.rs", "lines": 20 }), native_type: None };
        let mut held = conversation(2);
        held.push(AgentMessage::user("read it"));
        held.push(AgentMessage::assistant("reading", vec![call]));
        held.push(AgentMessage::tool_text("c1", "fn main() {}", ToolKind::Normal));
        held.push(AgentMessage::assistant("done", Vec::new()));
        let rebuilt: Vec<AgentMessage> = held.iter().map(|message| message_of(&row_of(message)).expect("a stored row")).collect();
        let prep = SummaryPrep::new();
        assert!(prep.settled(&point(&held, 165_000, WARM, SMALL), written("in the run")));
        let taken = prep.take(&swap(&rebuilt, "p", SMALL)).await.expect("the rebuilt conversation is the one summarized");
        assert_eq!(taken.anchor, rebuilt.len());
    }

    /// The digest is of what the conversation says: provider-side fields a message gains or loses on its way through
    /// the store leave it alone, an edit of its text does not.
    #[test]
    fn the_digest_survives_bookkeeping_fields_but_not_an_edit() {
        let messages = conversation(2);
        let mut rebuilt = messages.clone();
        rebuilt[1].message.message_id = Some("itm_1".into());
        rebuilt[2].message.message_id = Some("itm_2".into());
        assert_eq!(digest(&messages), digest(&rebuilt));
        let edited = [&messages[..3], &[AgentMessage::user("q1 edited")][..]].concat();
        assert_ne!(digest(&messages[..4]), digest(&edited));
    }

    /// A summary written while the session sat idle is held, one at a time, and swapped in whole at the next send; a
    /// skip reason starts none, and a return before expiry lets go of it but not of one started for the trigger.
    #[tokio::test]
    async fn an_idle_summary_is_held_for_the_next_send_and_a_return_drops_it() {
        let messages = conversation(3);
        let prep = SummaryPrep::new();
        let idle = &|| true;
        let here = swap(&messages, "p", SMALL);
        assert!(!prep.idle(&here, Err("cold_cache"), idle, written("s")));
        assert!(!prep.idle(&here, Ok(()), &|| false, written("s")), "a turn began first");
        assert!(!prep.holds());
        assert!(prep.idle(&here, Ok(()), idle, written("idle")));
        assert!(!prep.idle(&here, Ok(()), idle, written("again")), "one at a time");
        let taken = prep.take(&here).await.expect("swapped at the next send");
        assert_eq!((taken.text.as_str(), taken.anchor), ("idle", messages.len()), "the whole conversation, no tail");

        assert!(prep.idle(&here, Ok(()), idle, written("idle")));
        prep.drop_idle("s");
        assert!(!prep.holds(), "the user came back before expiry");
        assert!(prep.settled(&point(&messages, 165_000, WARM, SMALL), written("trigger")));
        prep.drop_idle("s");
        assert!(prep.holds(), "a summary for the trigger stays");
    }

    /// The summary held for the trigger when the idle one was due stands for it across an unload, and is swapped in after
    /// it; one no rest asked for, or whose rest was called off, stays for the trigger and is stopped there.
    #[tokio::test]
    async fn a_resting_sessions_summary_outlives_its_unload() {
        let messages = conversation(3);
        let here = swap(&messages, "p", SMALL);
        for (rested, called_off) in [(true, false), (true, true), (false, false)] {
            let prep = SummaryPrep::new();
            assert!(prep.settled(&point(&messages, 165_000, WARM, SMALL), written("trigger")));
            if rested {
                assert!(!prep.idle(&here, Ok(()), &|| true, written("idle")), "one is enough");
            }
            if called_off {
                prep.drop_idle("s");
                assert!(prep.holds(), "still the trigger's");
            }
            prep.unload("s");
            let kept = rested && !called_off;
            assert_eq!(prep.close("s", Box::new(|_| {})), kept, "rested {rested}, called off {called_off}");
            assert_eq!(prep.take(&here).await.map(|taken| taken.text).as_deref(), kept.then_some("trigger"));
        }
    }

    /// A held summary the rest could not swap in (what follows it outgrew its share) is not kept for it: the whole
    /// conversation is summarized instead.
    #[tokio::test]
    async fn a_held_summary_that_no_longer_fits_is_not_kept_for_the_rest() {
        let messages = conversation(3);
        let later = conversation(6);
        let big: &(dyn Fn(&[AgentMessage]) -> u64 + Sync) = &|m: &[AgentMessage]| m.len() as u64 * 6_000;
        let prep = SummaryPrep::new();
        assert!(prep.settled(&point(&messages, 165_000, WARM, SMALL), written("trigger")));
        assert!(prep.idle(&swap(&later, "p", big), Ok(()), &|| true, written("idle")));
        let taken = prep.take(&swap(&later, "p", big)).await.expect("the rest's own");
        assert_eq!((taken.text.as_str(), taken.anchor), ("idle", later.len()));
    }

    /// A rest's summary held over later turns that outgrow it is let go, and nothing is written in its place until the trigger
    /// is near: only a summary started for the trigger is written once more from a newer anchor.
    #[tokio::test]
    async fn an_outgrown_rest_summary_is_not_written_again_far_from_the_trigger() {
        let messages = conversation(3);
        let later = conversation(8);
        let big: &(dyn Fn(&[AgentMessage]) -> u64 + Sync) = &|m: &[AgentMessage]| m.len() as u64 * 6_000;
        for (prompt, starts) in [(50_000, false), (165_000, true)] {
            let prep = SummaryPrep::new();
            assert!(prep.idle(&swap(&messages, "p", big), Ok(()), &|| true, written("idle")));
            while !prep.unbilled() {
                tokio::task::yield_now().await;
            }
            assert!(!prep.settled(&point(&messages, prompt, WARM, big), written("none")), "it still fits");
            assert_eq!(prep.settled(&point(&later, prompt, WARM, big), written("trigger")), starts, "at {prompt}");
            assert_eq!(prep.holds(), starts, "at {prompt}");
        }
    }

    /// The limits of a session on a `window` of a model of `model` tokens, compacted at `limit` when it set one.
    fn limits(window: u64, model: u64, limit: Option<u64>, request_reserve_tokens: u64, token_calibration: f64) -> PrepLimits {
        crate::boundary::CompactPolicy::resolve(&crate::boundary::CompactSettings {
            auto: true,
            context_window: Some(window),
            model_window: Some(model),
            auto_limit: limit,
            request_reserve_tokens,
            token_calibration,
            ..Default::default()
        })
        .expect("a window")
        .prep_limits()
    }

    /// A slowly growing session starts its summary three quarters of the verbatim messages' allowance before the trigger, and
    /// not a token earlier.
    #[tokio::test]
    async fn a_summary_starts_at_the_computed_lead_and_not_earlier() {
        let messages = conversation(3);
        let at = |prompt| point(&messages, prompt, WARM, SMALL);
        assert!(!SummaryPrep::new().settled(&at(170_000 - 15_001), written("s")), "too early");
        assert!(SummaryPrep::new().settled(&at(170_000 - 15_000), written("s")));
        let prep = SummaryPrep::new();
        assert!(prep.settled(&at(165_000), written("s")));
        assert!(!prep.settled(&at(165_000), written("again")), "one job at a time");
        assert!(!SummaryPrep::new().settled(&at(170_000), written("s")), "past the trigger the blocking pass runs");
    }

    /// Whatever the limit, the calibration and the growth: a summary that starts still fits when the session goes on growing
    /// as it did, one starts at least a request ahead, and none starts later than three requests ahead where one started there still fitted 40% of the target and the
    /// allowance.
    #[test]
    fn a_steadily_growing_session_keeps_its_summary_at_every_limit() {
        let sizes = [
            (32_000, 32_000, None),
            (64_000, 64_000, None),
            (128_000, 128_000, None),
            (200_000, 200_000, None),
            (500_000, 1_000_000, None),
            (1_000_000, 1_000_000, None),
            (1_000_000, 1_000_000, Some(100_000)),
            (1_000_000, 1_000_000, Some(200_000)),
        ];
        for (window, model, limit) in sizes {
            for calibration in [1.0, 1.15, 1.4] {
                for reserve in [0, 8_000] {
                    let limits = limits(window, model, limit, reserve, calibration);
                    for growth in (500..=60_000).step_by(500) {
                        let at = format!("{window} {limit:?} x{calibration} reserve {reserve} growth {growth}");
                        let kept = |lead: u64| (lead.div_ceil(growth) * growth) as f64 / calibration;
                        let lead = limits.lead_tokens(growth);
                        assert!(lead <= growth || kept(lead) <= limits.tail_tokens() as f64 + 1.0, "{at}: {lead} is thrown away");
                        assert!(lead >= growth, "{at}: {lead} starts none");
                        let three = (growth * 3).min(60_000);
                        if kept(three) <= (limits.budget_tokens as f64 * 0.4).min(limits.verbatim_tokens as f64) {
                            assert!(lead >= three, "{at}: {lead} is later than {three}");
                        }
                    }
                }
            }
        }
    }

    /// The prompts among `prompts` a summary started at, each swapped in by a compaction before the next prompt.
    async fn starts(prompts: &[u64], limits: PrepLimits) -> Vec<u64> {
        let messages = conversation(3);
        let prep = SummaryPrep::new();
        let mut started = Vec::new();
        for (i, prompt) in prompts.iter().enumerate() {
            if prep.settled(&PrepPoint { limits, ..point(&messages, *prompt, WARM, SMALL) }, written("s")) {
                started.push(*prompt);
            }
            if prompts.get(i + 1).is_some_and(|next| next < prompt) {
                prep.take(&swap(&messages, "p", SMALL)).await.expect("held for the compaction");
            }
        }
        started
    }

    /// The session grows by 1,000-3,000 a request: its summary starts where the messages after it still fit their room.
    #[tokio::test]
    async fn a_slowly_growing_session_starts_its_summary_well_before_the_trigger() {
        let prompts = [458_454, 458_754, 461_156, 467_304, 474_447, 477_824, 479_616, 481_310, 482_510, 484_169, 485_180, 486_623, 492_054, 496_712];
        assert_eq!(starts(&prompts, limits(500_000, 1_000_000, None, 0, 1.4)).await, [496_712], "the first request within 6,750 of the trigger");
    }

    /// On a small limit the lead shrinks with it: a compacted session starts nothing until it nears the trigger again, and
    /// each compaction gets one summary. One whose every request outgrows the allowance starts its own a request ahead.
    #[tokio::test]
    async fn a_small_limit_starts_one_summary_near_each_trigger() {
        let small = limits(64_000, 64_000, None, 0, 1.4);
        assert_eq!(small.trigger_tokens, 34_000);
        let cycle: Vec<u64> = (12..34).map(|k| k * 1_000).collect();
        assert_eq!(starts(&[&cycle[..], &cycle[..]].concat(), small).await, [32_000, 32_000]);
        assert_eq!(starts(&[10_000, 18_000, 26_000, 33_000], small).await, [26_000]);
    }

    /// The allowance and what it is held against are one unit: a bound taken from the provider-counted trigger was 40% too
    /// wide for estimated messages. It is the allowance of any compaction, however early the summary started.
    #[tokio::test]
    async fn the_messages_after_a_summary_get_the_allowance_of_any_compaction() {
        for (limits, most) in [
            (limits(500_000, 1_000_000, None, 0, 1.4), 6_428),
            (limits(200_000, 200_000, None, 0, 1.0), 9_000),
            (limits(1_000_000, 1_000_000, Some(200_000), 0, 1.4), 6_428),
            (limits(64_000, 64_000, None, 15_000, 1.4), 2_057),
        ] {
            for (tail, fits) in [(most, true), (most + 2, false)] {
                let messages = conversation(3);
                let prep = SummaryPrep::new();
                let tokens = move |_: &[AgentMessage]| tail;
                let here = SwapPoint { limits, ..swap(&messages, "p", &tokens) };
                assert!(prep.idle(&here, Ok(()), &|| true, written("held")));
                let taken = prep.take(&here).await;
                assert_eq!(taken.is_some(), fits, "{tail} after a summary under {limits:?}");
            }
        }
    }

    /// A cold cache (or a mode that does not fork) starts nothing; two failures stop the session's summaries.
    #[tokio::test]
    async fn a_cold_cache_skips_and_failures_cap() {
        let messages = conversation(3);
        assert!(!SummaryPrep::new().settled(&point(&messages, 165_000, &|| Err("cold_cache"), SMALL), written("s")));
        let prep = SummaryPrep::new();
        for _ in 0..PREP_MAX_FAILURES {
            assert!(prep.settled(&point(&messages, 165_000, WARM, SMALL), |_| Box::pin(async { Err(CompactError::Failed("no".into())) })));
            prep.take(&swap(&messages, "p", SMALL)).await;
        }
        assert!(!prep.settled(&point(&messages, 165_000, WARM, SMALL), written("s")), "stopped after two failures");
        assert!(prep.bills("s").is_empty(), "failures that reported no usage bill nothing");
        assert!(!prep.unbilled(), "so a closed session's entry is let go");
    }

    /// The held summary is taken with the messages since its anchor; a rewrite of what it covers or another route
    /// discards it.
    #[tokio::test]
    async fn the_swap_takes_the_held_summary_and_a_changed_prefix_or_route_discards_it() {
        let messages = conversation(3);
        let prep = SummaryPrep::new();
        assert!(prep.settled(&point(&messages, 165_000, WARM, SMALL), written("held")));
        let mut later = messages.clone();
        later.push(AgentMessage::assistant("reply", Vec::new()));
        later.push(AgentMessage::user("next"));
        let taken = prep.take(&swap(&later, "p", SMALL)).await.expect("held");
        assert_eq!((taken.text.as_str(), taken.anchor), ("held", messages.len()));
        assert!(!prep.holds(), "taken once");
        assert_eq!(prep.bills("s").len(), 1, "billed when written");

        assert!(prep.settled(&point(&messages, 165_000, WARM, SMALL), written("held")));
        let mut edited = later.clone();
        edited[1] = AgentMessage::user("edited");
        assert!(prep.take(&swap(&edited, "p", SMALL)).await.is_none(), "prefix_changed");
        assert!(prep.settled(&point(&messages, 165_000, WARM, SMALL), written("held")));
        assert!(prep.take(&swap(&later, "other", SMALL)).await.is_none(), "swap_unsupported");
        assert!(!prep.holds());
    }

    /// Verbatim messages past their share have the summary written once more from a newer anchor; past it again the swap
    /// declines and the blocking pass runs.
    #[tokio::test]
    async fn a_tail_too_long_reprepares_once() {
        let messages = conversation(3);
        let big: &(dyn Fn(&[AgentMessage]) -> u64 + Sync) = &|m: &[AgentMessage]| m.len() as u64 * 6_000;
        let prep = SummaryPrep::new();
        assert!(prep.settled(&point(&messages, 165_000, WARM, big), written("first")));
        while !prep.state().job.as_ref().is_some_and(|job| *job.done.borrow()) {
            tokio::task::yield_now().await;
        }
        assert!(prep.settled(&point(&conversation(5), 166_000, WARM, big), written("second")), "re-prepared from the newer anchor");
        assert!(!prep.settled(&point(&conversation(7), 167_000, WARM, big), written("third")), "only once");
        assert!(prep.take(&swap(&conversation(9), "p", big)).await.is_none(), "too long at the trigger: the blocking pass");
    }

    /// A tool result after the anchor whose call came before it cannot be split from it.
    #[test]
    fn a_split_tool_pair_is_found() {
        use crate::message::ToolKind;
        use mixdog_core_api::domain::provider::ToolCall;
        let call = ToolCall { id: "c1".into(), name: "read".into(), arguments: serde_json::json!({}), native_type: None };
        let messages = vec![AgentMessage::user("go"), AgentMessage::assistant("", vec![call]), AgentMessage::tool_text("c1", "ok", ToolKind::Normal)];
        assert!(splits_tool_pair(&messages, 2));
        assert!(!splits_tool_pair(&messages, 1));
        assert!(!splits_tool_pair(&messages, 3));
    }

    /// A close stops the summary being written.
    #[tokio::test]
    async fn a_close_cancels_the_summary_in_flight() {
        let messages = conversation(3);
        let prep = SummaryPrep::new();
        assert!(prep.settled(&point(&messages, 165_000, WARM, SMALL), |_| Box::pin(futures::future::pending())));
        prep.cancel("s", "closed");
        assert!(!prep.holds());
        assert!(prep.take(&swap(&messages, "p", SMALL)).await.is_none());
    }
}
