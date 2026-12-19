//! The live output of the model call streaming now (`spinner.liveCall`): the runtime's token estimate of the text and
//! reasoning streamed so far (`outputTokens`), and the rate's measure: the reply text after each reply segment's first chunk
//! (`replyTokens`) over the time those segments streamed (`replyMs`). A thinking summary is no measure of the tokens the
//! model thinks, and what the call does between segments (hidden thinking, a tool's arguments, a reconnect) is no reply
//! text, so neither times the rate. Published at most every [`PUBLISH_MS`] with its own sample time. A tool call withdraws
//! it until the next call; the call's usage ends it.

use mixdog_core_api::ids::ItemId;
use mixdog_js::token_estimate::estimate_tokens;
use serde_json::Value;
use serde_json::json;

/// `LIVE_CALL_PUBLISH_MS`.
pub(crate) const PUBLISH_MS: i64 = 250;

struct Call {
    started_at: i64,
    text: String,
    published_at: i64,
    reply: Reply,
}

/// The call's reply segments: those done, summed, and the one streaming.
#[derive(Default)]
struct Reply {
    tokens: u64,
    ms: i64,
    open: Option<Segment>,
}

struct Segment {
    item: ItemId,
    first_at: i64,
    last_at: i64,
    /// The segment's text after its first chunk, whose tokens arrived before its clock starts.
    text: String,
}

impl Reply {
    fn chunk(&mut self, item: &ItemId, chunk: &str, now: i64) {
        match &mut self.open {
            Some(open) if &open.item == item => {
                open.text.push_str(chunk);
                open.last_at = now;
            }
            _ => {
                self.close();
                self.open = Some(Segment { item: item.clone(), first_at: now, last_at: now, text: String::new() });
            }
        }
    }

    fn close(&mut self) {
        if let Some(open) = self.open.take() {
            self.tokens += estimate_tokens(&open.text);
            self.ms += open.last_at - open.first_at;
        }
    }

    fn measure(&self) -> (u64, i64) {
        let open = self.open.as_ref();
        (self.tokens + open.map_or(0, |open| estimate_tokens(&open.text)), self.ms + open.map_or(0, |open| open.last_at - open.first_at))
    }
}

#[derive(Default)]
pub(crate) struct LiveCall {
    withdrawn: bool,
    call: Option<Call>,
    /// A figure is on the spinner (Node reads `spinner.liveCall`).
    shown: bool,
    /// When the request of the next call started: that call's `startedAt`, which tells one call from the next; a call whose
    /// start was not told takes its first chunk's time.
    requested_at: Option<i64>,
}

impl LiveCall {
    /// A run whose model has the turn from `now`.
    pub(crate) fn requested(now: i64) -> Self {
        Self { requested_at: Some(now), ..Self::default() }
    }

    /// The request of the next call started at `now`; a request sent again within the call (a retry) ends its reply segment.
    pub(crate) fn request(&mut self, now: i64) {
        self.requested_at = Some(now);
        if let Some(call) = &mut self.call {
            call.reply.close();
        }
    }

    /// `noteLiveCallText`: the figure to publish, when this chunk is due one. `reply` is the reply item the chunk streams
    /// into; a reasoning chunk has none and ends the reply segment before it.
    pub(crate) fn text(&mut self, chunk: &str, reply: Option<&ItemId>, now: i64) -> Option<Value> {
        if chunk.is_empty() || self.withdrawn {
            return None;
        }
        let started_at = self.requested_at.unwrap_or(now);
        let call = self.call.get_or_insert_with(|| Call { started_at, text: String::new(), published_at: 0, reply: Reply::default() });
        call.text.push_str(chunk);
        match reply {
            Some(item) => call.reply.chunk(item, chunk, now),
            None => call.reply.close(),
        }
        if call.published_at != 0 && now - call.published_at < PUBLISH_MS {
            return None;
        }
        call.published_at = now;
        self.shown = true;
        let (reply_tokens, reply_ms) = call.reply.measure();
        Some(json!({
            "startedAt": call.started_at,
            "outputTokens": estimate_tokens(&call.text),
            "replyTokens": reply_tokens,
            "replyMs": reply_ms,
            "at": now,
        }))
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

#[cfg(test)]
mod tests {
    use super::*;

    /// turn-live-call.test.mjs: one sample per window, a tool call withdraws the figure until the next call.
    #[test]
    fn figures_are_sampled_and_withdrawn_as_node_samples_them() {
        let mut live = LiveCall::default();
        let reply = ItemId::from("a1".to_owned());
        assert_eq!(
            live.text("Hello ", Some(&reply), 1000),
            Some(json!({ "startedAt": 1000, "outputTokens": estimate_tokens("Hello "), "replyTokens": 0, "replyMs": 0, "at": 1000 }))
        );
        assert_eq!(live.text("there, ", Some(&reply), 1000 + PUBLISH_MS - 1), None);
        assert_eq!(
            live.text("friend.", Some(&reply), 1000 + PUBLISH_MS).map(|v| v["outputTokens"].clone()),
            Some(json!(estimate_tokens("Hello there, friend.")))
        );
        assert!(live.withdraw());
        assert_eq!(live.text("late text", Some(&reply), 5000), None);
        assert!(!live.next());
        assert_eq!(live.text("next", Some(&reply), 6000).map(|v| v["startedAt"].clone()), Some(json!(6000)));
        assert!(live.next());
        assert!(!live.next());
    }

    /// A call is told by its request's start; a call whose request start was not told is told by its first chunk.
    #[test]
    fn a_call_is_told_by_its_requests_start() {
        let mut live = LiveCall::requested(500);
        assert_eq!(live.text("Hello ", None, 1000).map(|v| v["startedAt"].clone()), Some(json!(500)));
        assert!(live.next());
        live.request(2000);
        assert_eq!(live.text("again", None, 2600).map(|v| v["startedAt"].clone()), Some(json!(2000)));
        assert!(live.next());
        assert_eq!(live.text("untold", None, 4000).map(|v| v["startedAt"].clone()), Some(json!(4000)), "a usage report ends the told start");
    }

    /// A call that thinks in summary bursts, replies, pauses, and replies again in a new segment: the rate's measure is the
    /// reply text after each segment's first chunk over the time the segments streamed, not the wait for the first token,
    /// the hidden thinking between summary bursts, or the pause between the segments.
    #[test]
    fn the_rate_is_measured_over_the_reply_segments_alone() {
        let mut live = LiveCall::requested(0);
        assert_eq!(live.text("Planning the change.", None, 2000).map(|v| (v["replyTokens"].clone(), v["replyMs"].clone())), Some((json!(0), json!(0))));
        live.text("Checking the callers.", None, 8000);
        let first = ItemId::from("a1".to_owned());
        let word = "word ";
        live.text(word, Some(&first), 12_000);
        let mut figure = None;
        for k in 1..=24 {
            figure = live.text(word, Some(&first), 12_000 + 250 * k).or(figure);
        }
        let streamed = |count: usize| json!(estimate_tokens(&word.repeat(count)));
        let figure = figure.expect("published");
        assert_eq!((figure["replyTokens"].clone(), figure["replyMs"].clone()), (streamed(24), json!(6000)));
        // The reply goes on in another segment after 20 s of something else (a reconnect, a tool's arguments, thinking).
        let second = ItemId::from("a2".to_owned());
        live.text("More reasoning.", None, 26_000);
        live.text(word, Some(&second), 38_000);
        let figure = live.text(word, Some(&second), 39_000).expect("published");
        assert_eq!(figure["replyMs"], json!(7000));
        assert_eq!(figure["replyTokens"].as_u64(), Some(streamed(24).as_u64().unwrap() + streamed(1).as_u64().unwrap()));
        // A retry sends the request again: the reply goes on in the same item, timed afresh from its first chunk.
        live.request(40_000);
        live.text(word, Some(&second), 45_000);
        let figure = live.text(word, Some(&second), 46_000).expect("published");
        assert_eq!(figure["replyMs"], json!(8000));
        assert_eq!(figure["replyTokens"].as_u64(), Some(streamed(24).as_u64().unwrap() + 2 * streamed(1).as_u64().unwrap()));
    }
}
