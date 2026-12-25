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

#[cfg(test)]
mod tests {
    use super::*;

    /// turn-live-call.test.mjs: one sample per window, a tool call withdraws the figure until the next call.
    #[test]
    fn figures_are_sampled_and_withdrawn_as_node_samples_them() {
        let mut live = LiveCall::default();
        assert_eq!(live.text("Hello ", 1000), Some(json!({ "startedAt": 1000, "outputTokens": estimate_tokens("Hello "), "at": 1000 })));
        assert_eq!(live.text("there, ", 1000 + PUBLISH_MS - 1), None);
        assert_eq!(live.text("friend.", 1000 + PUBLISH_MS).map(|v| v["outputTokens"].clone()), Some(json!(estimate_tokens("Hello there, friend."))));
        assert!(live.withdraw());
        assert_eq!(live.text("late text", 5000), None);
        assert!(!live.next());
        assert_eq!(live.text("next", 6000).map(|v| v["startedAt"].clone()), Some(json!(6000)));
        assert!(live.next());
        assert!(!live.next());
    }

    /// Units of `chars` ASCII characters, a quarter token each.
    fn ascii(chars: usize) -> u64 {
        mixdog_js::token_estimate::token_units(&"a".repeat(chars))
    }

    /// The live count: what the turn's calls streamed (text, reasoning, tool arguments) by its script, rounded half up, one
    /// figure per window, the rest when a call ends; a compaction starts it over.
    #[test]
    fn the_live_count_estimates_what_the_calls_streamed() {
        let mut out = LiveOutput::default();
        assert_eq!(out.streamed(0, 1000), None);
        assert_eq!(out.streamed(ascii(398), 1000), Some(100), "99.5 round to 100");
        assert_eq!(out.streamed(ascii(400), 1000 + PUBLISH_MS - 1), None, "one figure per window");
        assert_eq!(out.streamed(ascii(2), 1000 + PUBLISH_MS), Some(200));
        assert_eq!(out.streamed(ascii(5), 1300), None);
        assert_eq!(out.call_ended(10, 1300), Some(201), "the call's end publishes what the window held");
        assert_eq!(out.call_ended(0, 1400), None, "nothing new");
        assert_eq!(out.streamed(ascii(1), 1700), Some(202), "201.5 round half up");
        assert_eq!(out.streamed(mixdog_js::token_estimate::token_units(&"한".repeat(100)), 2000), Some(352), "Hangul weighs 1.5 each");
        assert_eq!(out.reset(2100), Some(0));
        assert_eq!(out.streamed(ascii(8), 2400), Some(2));
    }

    /// A call's bill is taken when it is higher than what the call was counted, and a lower one takes nothing back; a report
    /// that bills no output leaves its call to the bill that covers it.
    #[test]
    fn a_calls_bill_raises_the_count_and_never_lowers_it() {
        let mut out = LiveOutput::default();
        assert_eq!(out.streamed(ascii(400), 1000), Some(100));
        assert_eq!(out.unbilled_tokens(), 100);
        assert_eq!(out.call_ended(3_752, 1100), Some(3_752));
        assert_eq!(out.unbilled_tokens(), 0);
        assert_eq!(out.streamed(ascii(400), 1400), Some(3_852), "the next call counts on top of the bill");
        assert_eq!(out.call_ended(60, 1500), None, "a lower bill holds the figure");
        assert_eq!(out.streamed(ascii(200), 1800), Some(3_902));
        assert_eq!(out.call_ended(0, 1900), None);
        assert_eq!(out.streamed(ascii(200), 2200), Some(3_952));
        assert_eq!(out.unbilled_tokens(), 100);
        assert_eq!(out.call_ended(130, 2300), Some(3_982), "one bill for the two calls");
    }

    /// The provider's count of hidden thinking rises with the call's text and arguments; what it gives up to the block's own
    /// text holds the figure until that text passes it, and a replayed attempt's is counted once.
    #[test]
    fn hidden_thinking_counts_once_beside_the_text() {
        let mut out = LiveOutput::default();
        assert_eq!(out.hidden_thinking(150, 1000), Some(150));
        assert_eq!(out.hidden_thinking(400, 1100), None, "one figure per window");
        assert_eq!(out.hidden_thinking(500, 1300), Some(500));
        assert_eq!(out.hidden_thinking(460, 1600), None, "40 tokens of its text arrive");
        assert_eq!(out.streamed(ascii(160), 1900), None, "and are not counted twice");
        assert_eq!(out.streamed(ascii(40), 2200), Some(510));
        out.discarded(0);
        assert_eq!(out.hidden_thinking(300, 2500), None, "the replay holds the figure");
        assert_eq!(out.hidden_thinking(600, 2800), Some(600));
        assert_eq!(out.call_ended(900, 2900), Some(900));
        assert_eq!(out.hidden_thinking(50, 3200), Some(950), "the next call counts on top");
    }

    /// A discarded attempt's hidden thinking is no part of what the replay counts, whether the attempt is discarded here or the
    /// count is taken back by the stream that retried beneath it: the figure holds, and rises only past what it reached.
    #[test]
    fn a_discarded_attempts_hidden_thinking_is_not_added_to_the_replay() {
        for beneath in [false, true] {
            let mut out = LiveOutput::default();
            assert_eq!(out.hidden_thinking(500, 1000), Some(500));
            if beneath {
                assert_eq!(out.hidden_thinking(0, 1300), None, "the figure holds");
            } else {
                out.discarded(0);
            }
            assert_eq!(out.streamed(ascii(400), 1600), None);
            assert_eq!(out.streamed(ascii(1640), 1900), Some(510));
            assert_eq!(out.call_ended(90, 2000), None, "a lower bill takes nothing back");
        }
    }

    /// A discarded attempt's replay holds the figure until it passes what was counted; text a failed attempt kept counts
    /// with the replay that streams on after it; a later call counts on top.
    #[test]
    fn a_replayed_attempt_is_counted_once_and_never_lowers_the_count() {
        let mut out = LiveOutput::default();
        assert_eq!(out.streamed(ascii(400), 1000), Some(100));
        out.discarded(0);
        assert_eq!(out.streamed(ascii(200), 1400), None, "the replay holds the figure");
        assert_eq!(out.streamed(ascii(240), 1700), Some(110), "and passes it");
        out.discarded(ascii(40));
        assert_eq!(out.streamed(ascii(400), 2000), None, "kept 10 and a replay of 100 reach the 110 counted");
        assert_eq!(out.streamed(ascii(4), 2300), Some(111));
        out.discarded(0);
        assert_eq!(out.call_ended(1, 2400), None, "a call that ended on a hold counts what it reached");
        assert_eq!(out.streamed(ascii(4), 2700), Some(112), "the next call counts on top");
    }

    /// A call is told by its request's start; a call whose request start was not told is told by its first chunk.
    #[test]
    fn a_call_is_told_by_its_requests_start() {
        let mut live = LiveCall::requested(500);
        assert_eq!(live.text("Hello ", 1000).map(|v| v["startedAt"].clone()), Some(json!(500)));
        assert!(live.next());
        live.request(2000);
        assert_eq!(live.text("again", 2600).map(|v| v["startedAt"].clone()), Some(json!(2000)));
        assert!(live.next());
        assert_eq!(live.text("untold", 4000).map(|v| v["startedAt"].clone()), Some(json!(4000)), "a usage report ends the told start");
    }
}
