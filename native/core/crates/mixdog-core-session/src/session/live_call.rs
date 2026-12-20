//! The live output of the model call streaming now (`spinner.liveCall`): the runtime's token estimate of the text and
//! reasoning streamed so far (`outputTokens`), told from the next call by its request's start (`startedAt`), published at most
//! every [`PUBLISH_MS`] with its own sample time. A tool call withdraws it until the next call; the call's usage ends it.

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

/// The turn's output so far, as one count every surface shows (`spinner.liveOutputTokens`): the calls that ended at what
/// they were billed, and what was not billed yet estimated from what it streamed (text, reasoning and tool-call arguments,
/// UTF-16 units / 4) until a bill that covers it replaces the estimate, lower or higher. A call billed nothing is billed later
/// with the calls after it (a route that bills a prompt's calls together): its estimate stands until that bill. What a failed
/// attempt streamed leaves the estimate, save the text its recovery kept, which no later call's bill covers. A compaction
/// starts it over.
#[derive(Default)]
pub(crate) struct LiveOutput {
    billed: u64,
    /// Text a failed attempt's recovery kept: no bill of the calls after it covers it.
    kept_units: u64,
    /// What calls billed nothing streamed: the next bill covers it.
    pending_units: u64,
    /// What the attempt streaming now streamed.
    attempt_units: u64,
    published_at: Option<i64>,
    shown: Option<u64>,
}

impl LiveOutput {
    fn tokens(&self) -> u64 {
        self.billed + estimate_units(self.kept_units + self.pending_units + self.attempt_units)
    }

    fn publish(&mut self, now: i64) -> Option<u64> {
        self.published_at = Some(now);
        let tokens = self.tokens();
        (self.shown != Some(tokens)).then(|| {
            self.shown = Some(tokens);
            tokens
        })
    }

    /// `units` more of the streaming call's output: the count to publish, when one is due.
    pub(crate) fn streamed(&mut self, units: u64, now: i64) -> Option<u64> {
        if units == 0 {
            return None;
        }
        self.attempt_units += units;
        if self.published_at.is_some_and(|at| now - at < PUBLISH_MS) {
            return None;
        }
        self.publish(now)
    }

    /// A call ended billed for `output_tokens`: the bill stands for it and for the calls billed nothing before it. A call billed
    /// nothing keeps its estimate for the bill that will cover it.
    pub(crate) fn billed(&mut self, output_tokens: u64, now: i64) -> Option<u64> {
        if output_tokens > 0 {
            self.billed += output_tokens;
            self.pending_units = 0;
        } else {
            self.pending_units += self.attempt_units;
        }
        self.attempt_units = 0;
        self.publish(now)
    }

    /// The attempt streaming now failed and is not kept, save `kept_units` of its text: the rest leaves the estimate.
    pub(crate) fn discarded(&mut self, kept_units: u64, now: i64) -> Option<u64> {
        self.kept_units += kept_units.min(self.attempt_units);
        self.attempt_units = 0;
        self.publish(now)
    }

    /// The context was compacted: the count starts over.
    pub(crate) fn reset(&mut self, now: i64) -> Option<u64> {
        (self.billed, self.kept_units, self.pending_units, self.attempt_units) = (0, 0, 0, 0);
        self.publish(now)
    }
}

/// `Math.round(units / 4)`, half up.
fn estimate_units(units: u64) -> u64 {
    (units + 2) / 4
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

    /// The live count: what each call streamed (text, reasoning, tool arguments) / 4 until its bill replaces it, lower or
    /// higher; the calls before it kept; a call billed nothing keeps its estimate; a compaction starts it over.
    #[test]
    fn the_live_count_takes_each_calls_bill_and_keeps_the_calls_before() {
        let mut out = LiveOutput::default();
        assert_eq!(out.streamed(0, 1000), None);
        assert_eq!(out.streamed(398, 1000), Some(100), "398 units round to 100 tokens");
        assert_eq!(out.streamed(400, 1000 + PUBLISH_MS - 1), None, "one figure per window");
        assert_eq!(out.streamed(2, 1000 + PUBLISH_MS), Some(200));
        assert_eq!(out.billed(150, 1300), Some(150), "the bill replaces the estimate, down as well");
        assert_eq!(out.streamed(40, 1600), Some(160), "the next call counts on top of the billed one");
        assert_eq!(out.billed(0, 1700), None, "a call billed nothing keeps its estimate");
        assert_eq!(out.reset(1800), Some(0));
        assert_eq!(out.streamed(8, 2100), Some(2));
    }

    /// Calls billed nothing (a route that bills a prompt's calls together, at its end) keep their estimates until the bill
    /// that covers them, which replaces them rather than adding to them.
    #[test]
    fn a_bill_for_calls_billed_together_replaces_their_estimates() {
        let mut out = LiveOutput::default();
        assert_eq!(out.streamed(400, 1000), Some(100));
        assert_eq!(out.billed(0, 1100), None, "the handoff is billed later");
        assert_eq!(out.streamed(400, 1400), Some(200));
        assert_eq!(out.billed(130, 1500), Some(130), "the prompt's bill stands for both calls");
    }

    /// A failed attempt that is not kept leaves the estimate, save the text its recovery committed; the replay counts anew.
    #[test]
    fn a_discarded_attempt_leaves_the_estimate() {
        let mut out = LiveOutput::default();
        assert_eq!(out.streamed(80, 1000), Some(20));
        assert_eq!(out.billed(20, 1100), None, "billed as estimated");
        assert_eq!(out.streamed(400, 1400), Some(120));
        assert_eq!(out.discarded(0, 1500), Some(20), "the cut tool input is gone");
        assert_eq!(out.streamed(400, 1800), Some(120), "its replay counts once");
        assert_eq!(out.discarded(40, 1900), Some(30), "the kept text stays");
    }

    /// Text a cut attempt's recovery kept is in no later call's bill: it stays counted when the next call is billed, and the
    /// handoffs a combined bill covers are still replaced by it.
    #[test]
    fn kept_recovery_text_outlives_the_next_calls_bill() {
        let mut out = LiveOutput::default();
        assert_eq!(out.streamed(400, 1000), Some(100));
        assert_eq!(out.discarded(40, 1100), Some(10), "the text before the cut tool input is kept");
        assert_eq!(out.streamed(400, 1400), Some(110));
        assert_eq!(out.billed(150, 1500), Some(160), "the replay's bill covers the replay alone");
        assert_eq!(out.streamed(400, 1800), Some(260));
        assert_eq!(out.billed(0, 1900), None, "a handoff waits for the combined bill");
        assert_eq!(out.billed(70, 2000), Some(230), "which replaces the handoff's estimate, not the kept text");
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
