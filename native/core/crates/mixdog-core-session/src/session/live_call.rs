//! The live output of the model call streaming now (`spinner.liveCall`): the runtime's token estimate of the text and
//! reasoning streamed so far (`outputTokens`), told from the next call by its request's start (`startedAt`), published at most
//! every [`PUBLISH_MS`] with its own sample time. A tool call withdraws it until the next call; the call's usage ends it.

use mixdog_js::token_estimate::UNITS_PER_TOKEN;
use mixdog_js::token_estimate::estimate_tokens;
use serde_json::Value;
use serde_json::json;

/// `LIVE_CALL_PUBLISH_MS`.
pub(crate) const PUBLISH_MS: i64 = 250;

struct Call {
    started_at: i64,
    text: String,
    published_at: i64,
}

#[derive(Default)]
pub(crate) struct LiveCall {
    withdrawn: bool,
    call: Option<Call>,
    /// A figure is on the spinner (Node reads `spinner.liveCall`).
    shown: bool,
    /// When the request of the next call started: that call's `startedAt`; a call whose start was not told takes its first
    /// chunk's time.
    requested_at: Option<i64>,
}

impl LiveCall {
    /// A run whose model has the turn from `now`.
    pub(crate) fn requested(now: i64) -> Self {
        Self { requested_at: Some(now), ..Self::default() }
    }

    /// The request of the next call started at `now`.
    pub(crate) fn request(&mut self, now: i64) {
        self.requested_at = Some(now);
    }

    /// `noteLiveCallText`: the figure to publish, when this chunk is due one.
    pub(crate) fn text(&mut self, chunk: &str, now: i64) -> Option<Value> {
        if chunk.is_empty() || self.withdrawn {
            return None;
        }
        let started_at = self.requested_at.unwrap_or(now);
        let call = self.call.get_or_insert_with(|| Call { started_at, text: String::new(), published_at: 0 });
        call.text.push_str(chunk);
        if call.published_at != 0 && now - call.published_at < PUBLISH_MS {
            return None;
        }
        call.published_at = now;
        self.shown = true;
        Some(json!({ "startedAt": call.started_at, "outputTokens": estimate_tokens(&call.text), "at": now }))
    }

    /// `endLiveCall`: whether a figure was shown, so `null` is published.
    pub(crate) fn end(&mut self) -> bool {
        let had = self.call.is_some() || self.shown;
        self.call = None;
        self.shown = false;
        self.requested_at = None;
        had
    }

    /// `withdrawLiveCall`.
    pub(crate) fn withdraw(&mut self) -> bool {
        self.withdrawn = true;
        self.end()
    }

    /// `startNextLiveCall`.
    pub(crate) fn next(&mut self) -> bool {
        self.withdrawn = false;
        self.end()
    }
}

/// The turn's output so far, as one count every surface shows (`spinner.liveOutputTokens`): what its calls streamed (text,
/// reasoning and tool-call arguments, priced by their script), the provider's own live count of the thinking no text shows,
/// and, once a call is billed, its bill when that is higher. It only rises while the turn runs: a bill below what was counted
/// takes nothing back. A failed attempt's replay is counted once: the call counts the most any of its attempts reached, its
/// kept text and the replay that follows it together. A compaction starts it over. Counted in [`UNITS_PER_TOKEN`]ths.
#[derive(Default)]
pub(crate) struct LiveOutput {
    /// The calls that were billed.
    billed: u64,
    /// The calls that ended with no output billed: the bill that comes next covers them.
    unbilled: u64,
    /// The most the streaming call reached before an attempt of it was discarded or its thinking count went down.
    reached: u64,
    /// Text the streaming call's failed attempts kept: the replay streams on after it.
    kept: u64,
    /// What the attempt streaming now streamed.
    attempt: u64,
    /// The provider's count of that attempt's thinking beyond the text it streamed.
    hidden: u64,
    published_at: Option<i64>,
    shown: Option<u64>,
}

impl LiveOutput {
    /// What is not billed yet.
    fn open(&self) -> u64 {
        self.unbilled + self.reached.max(self.kept + self.attempt + self.hidden)
    }

    fn close_call(&mut self) -> u64 {
        let open = self.open();
        (self.unbilled, self.reached, self.kept, self.attempt, self.hidden) = (0, 0, 0, 0, 0);
        open
    }

    fn publish(&mut self, now: i64) -> Option<u64> {
        self.published_at = Some(now);
        let tokens = tokens_of(self.billed + self.open());
        (self.shown != Some(tokens)).then(|| {
            self.shown = Some(tokens);
            tokens
        })
    }

    fn publish_due(&mut self, now: i64) -> Option<u64> {
        if self.published_at.is_some_and(|at| now - at < PUBLISH_MS) {
            return None;
        }
        self.publish(now)
    }

    /// `units` more of the streaming call's output (`mixdog_js::token_estimate::token_units`): the count to publish, when one
    /// is due.
    pub(crate) fn streamed(&mut self, units: u64, now: i64) -> Option<u64> {
        if units == 0 {
            return None;
        }
        self.attempt += units;
        self.publish_due(now)
    }

    /// The provider's count of the streaming attempt's thinking beyond its text, so far: the count to publish, when one is due.
    pub(crate) fn hidden_thinking(&mut self, tokens: u64, now: i64) -> Option<u64> {
        self.hold();
        self.hidden = tokens.saturating_mul(UNITS_PER_TOKEN);
        self.publish_due(now)
    }

    /// What the streaming call counts so far is not taken back.
    fn hold(&mut self) {
        self.reached = self.open() - self.unbilled;
    }

    /// The streaming attempt failed and is not kept, save `kept_units` of its text: its replay is not counted again.
    pub(crate) fn discarded(&mut self, kept_units: u64) {
        self.hold();
        self.kept += kept_units.min(self.attempt);
        (self.attempt, self.hidden) = (0, 0);
    }

    /// A call ended, billed `output_tokens` (0: no output billed, as a report that bills the whole turn later).
    pub(crate) fn call_ended(&mut self, output_tokens: u64, now: i64) -> Option<u64> {
        let open = self.close_call();
        if output_tokens == 0 {
            self.unbilled = open;
        } else {
            self.billed += open.max(output_tokens.saturating_mul(UNITS_PER_TOKEN));
        }
        self.publish(now)
    }

    /// The context was compacted: the count starts over.
    pub(crate) fn reset(&mut self, now: i64) -> Option<u64> {
        self.close_call();
        self.billed = 0;
        self.publish(now)
    }

    /// What the turn's calls put out that no bill covers, in tokens: a call cut before its usage came.
    pub(crate) fn unbilled_tokens(&self) -> u64 {
        tokens_of(self.open())
    }
}

/// `units` in whole tokens, rounded half up.
fn tokens_of(units: u64) -> u64 {
    (units + UNITS_PER_TOKEN / 2) / UNITS_PER_TOKEN
}
