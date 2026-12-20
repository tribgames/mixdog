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

/// The turn's output so far, as one count every surface shows (`spinner.liveOutputTokens`): an estimate of everything its
/// calls streamed (text, reasoning and tool-call arguments, UTF-16 units / 4, rounded), so it only rises while the turn runs.
/// No bill moves it: one above or below the estimate would jump the figure or take it back, and the billed output has its
/// own fields. A failed attempt's replay is counted once: the call counts the most any of its attempts reached, its kept
/// text and the replay that follows it together. A compaction starts it over.
#[derive(Default)]
pub(crate) struct LiveOutput {
    /// The calls that ended.
    ended: u64,
    /// The most the streaming call's discarded attempts reached.
    reached: u64,
    /// Text the streaming call's failed attempts kept: the replay streams on after it.
    kept: u64,
    /// What the attempt streaming now streamed.
    attempt: u64,
    published_at: Option<i64>,
    shown: Option<u64>,
}

impl LiveOutput {
    fn call_units(&self) -> u64 {
        self.reached.max(self.kept + self.attempt)
    }

    fn publish(&mut self, now: i64) -> Option<u64> {
        self.published_at = Some(now);
        let tokens = estimate_units(self.ended + self.call_units());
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
        self.attempt += units;
        if self.published_at.is_some_and(|at| now - at < PUBLISH_MS) {
            return None;
        }
        self.publish(now)
    }

    /// The streaming attempt failed and is not kept, save `kept_units` of its text: its replay is not counted again.
    pub(crate) fn discarded(&mut self, kept_units: u64) {
        self.reached = self.call_units();
        self.kept += kept_units.min(self.attempt);
        self.attempt = 0;
    }

    /// A call ended: what it streamed since the last figure is published.
    pub(crate) fn call_ended(&mut self, now: i64) -> Option<u64> {
        self.ended += self.call_units();
        (self.reached, self.kept, self.attempt) = (0, 0, 0);
        self.publish(now)
    }

    /// The context was compacted: the count starts over.
    pub(crate) fn reset(&mut self, now: i64) -> Option<u64> {
        (self.ended, self.reached, self.kept, self.attempt) = (0, 0, 0, 0);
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

    /// The live count: what the turn's calls streamed (text, reasoning, tool arguments) / 4, rounded half up, one figure per
    /// window, the rest when a call ends; a compaction starts it over.
    #[test]
    fn the_live_count_estimates_what_the_calls_streamed() {
        let mut out = LiveOutput::default();
        assert_eq!(out.streamed(0, 1000), None);
        assert_eq!(out.streamed(398, 1000), Some(100), "398 units round to 100 tokens");
        assert_eq!(out.streamed(400, 1000 + PUBLISH_MS - 1), None, "one figure per window");
        assert_eq!(out.streamed(2, 1000 + PUBLISH_MS), Some(200));
        assert_eq!(out.streamed(5, 1300), None);
        assert_eq!(out.call_ended(1300), Some(201), "805 units: the call's end publishes what the window held");
        assert_eq!(out.call_ended(1400), None, "nothing new");
        assert_eq!(out.streamed(1, 1700), Some(202), "806 units round half up");
        assert_eq!(out.reset(1800), Some(0));
        assert_eq!(out.streamed(8, 2100), Some(2));
    }

    /// A discarded attempt's replay holds the figure until it passes what was counted; text a failed attempt kept counts
    /// with the replay that streams on after it; a later call counts on top.
    #[test]
    fn a_replayed_attempt_is_counted_once_and_never_lowers_the_count() {
        let mut out = LiveOutput::default();
        assert_eq!(out.streamed(400, 1000), Some(100));
        out.discarded(0);
        assert_eq!(out.streamed(200, 1400), None, "the replay holds the figure");
        assert_eq!(out.streamed(240, 1700), Some(110), "and passes it");
        out.discarded(40);
        assert_eq!(out.streamed(400, 2000), None, "kept 40 and a replay of 400 reach the 440 counted");
        assert_eq!(out.streamed(4, 2300), Some(111));
        out.discarded(0);
        assert_eq!(out.call_ended(2400), None, "a call that ended on a hold counts what it reached");
        assert_eq!(out.streamed(4, 2700), Some(112), "the next call counts on top");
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
