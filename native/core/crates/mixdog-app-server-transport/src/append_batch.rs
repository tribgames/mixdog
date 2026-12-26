//! A thread's text appends coalesced on the writer, for a peer that announced `feedRanges` (a phone, on the native client or the
//! web one). An append is an `item/agentMessage/delta` or `item/reasoning/textDelta` frame, and the `thread/frame` the core
//! publishes behind it (9 ms later) is what lets the phone show it: the run of consecutive appends of one item on one lane, with
//! the frame marks between them, is one append and the last of those marks. The first append after a quiet spell is written at
//! once, with its mark, and opens a window of [`BATCH_MS`]; what follows of that item within the window is held and leaves when
//! the window ends as one append
//! (`feed.from..=feed.seq`, the deltas joined) and one mark, which opens the next window. Any other frame (a different item's
//! append, a completion, a tool, an approval, a mark that shows such a frame, a frame of no feed) is never held: what is held
//! leaves before it, in order, and the window starts again. The writer writes one frame at a time and waits for the socket to take
//! it (back-pressure); a lane that lags or goes, and the connection's close, drop what is held (clear on disconnect).

use bytes::Bytes;
use serde_json::Value;
use tokio::time::Duration;
use tokio::time::Instant;

/// `REMOTE_STREAM_BATCH_MS`.
pub const BATCH_MS: u64 = 90;

const DELTAS: [&str; 2] = ["item/agentMessage/delta", "item/reasoning/textDelta"];
const MARK: &[u8] = b"thread/frame";

/// A frame for the socket and what it holds until the socket has taken it.
pub(crate) type Out<T> = (Bytes, Vec<T>);

struct Window {
    lane: u64,
    item: String,
    due: Instant,
    /// Something of the lane left that no mark has shown yet: the next mark leaves at once.
    unshown: bool,
}

struct Held<T> {
    frame: Value,
    from: u64,
    seq: u64,
    delta: String,
    holds: Vec<T>,
    /// The mark behind the appends; one between two of them is only a position of the range.
    mark: Option<(Bytes, u64, T)>,
}

pub(crate) struct Appends<T> {
    window: Option<Window>,
    held: Option<Held<T>>,
}

impl<T> Default for Appends<T> {
    fn default() -> Self {
        Self { window: None, held: None }
    }
}

enum Kind {
    Append {
        item: String,
        seq: u64,
        delta: String,
        value: Value,
    },
    /// A frame mark; `streaming`: it shows no change of the rows.
    Mark {
        seq: u64,
        streaming: bool,
    },
    Other,
}

fn kind_of(frame: &[u8]) -> Kind {
    if method_of(frame) == Some(MARK) {
        return mark_of(frame).unwrap_or(Kind::Other);
    }
    append_of(frame).unwrap_or(Kind::Other)
}

fn mark_of(frame: &[u8]) -> Option<Kind> {
    let value: Value = serde_json::from_slice(frame).ok()?;
    let streaming = value.get("params")?.get("structureChanged")? == &Value::Bool(false);
    Some(Kind::Mark { seq: value.get("feed")?.get("seq")?.as_u64()?, streaming })
}

fn append_of(frame: &[u8]) -> Option<Kind> {
    // Only a frame that names an append is parsed.
    let named = method_of(frame)?;
    if !DELTAS.iter().any(|delta| delta.as_bytes() == named) {
        return None;
    }
    let value: Value = serde_json::from_slice(frame).ok()?;
    if value.get("id").is_some() {
        return None;
    }
    let params = value.get("params")?;
    let item = params.get("itemId")?.as_str()?.to_owned();
    let delta = params.get("delta")?.as_str()?.to_owned();
    let feed = value.get("feed")?;
    if feed.get("from").is_some() {
        return None;
    }
    let seq = feed.get("seq")?.as_u64()?;
    Some(Kind::Append { item, seq, delta, value })
}

/// The notification's method, read from the frame's head without parsing it.
pub(crate) fn method_of(frame: &[u8]) -> Option<&[u8]> {
    const KEY: &[u8] = br#""method":""#;
    let head = &frame[..frame.len().min(512)];
    let at = head.windows(KEY.len()).position(|window| window == KEY)? + KEY.len();
    let rest = &head[at..];
    Some(&rest[..rest.iter().position(|byte| *byte == b'"')?])
}

impl<T> Held<T> {
    /// The last position it stands for.
    fn end(&self) -> u64 {
        self.mark.as_ref().map_or(self.seq, |(_, seq, _)| *seq)
    }

    fn append(&mut self, seq: u64, delta: &str, hold: T) {
        self.pass_mark();
        self.seq = seq;
        self.delta.push_str(delta);
        self.holds.push(hold);
    }

    /// The mark held is not the last: its position joins the range.
    fn pass_mark(&mut self) {
        if let Some((_, seq, hold)) = self.mark.take() {
            self.seq = seq;
            self.holds.push(hold);
        }
    }
}

impl<T> Appends<T> {
    /// When what is held leaves. A window with nothing held needs no waking: the next frame finds it ended ([`fire`](Self::fire)).
    pub(crate) fn due(&self) -> Option<Instant> {
        self.window.as_ref().filter(|_| self.held.is_some()).map(|window| window.due)
    }

    /// The window ended by `now`: what it holds leaves and opens the next window; with nothing held it closes.
    pub(crate) fn fire(&mut self, now: Instant) -> Vec<Out<T>> {
        if self.window.as_ref().is_none_or(|window| window.due > now) {
            return Vec::new();
        }
        let out = self.release(now);
        if out.is_empty() {
            self.window = None;
        }
        out
    }

    /// `frame` of `lane` (none for a connection frame) is next in write order at `now`: what leaves, in order (nothing while it is
    /// held). The caller has fired the window first.
    pub(crate) fn admit(&mut self, lane: Option<u64>, frame: Bytes, hold: T, now: Instant) -> Vec<Out<T>> {
        let kind = if lane.is_some() { kind_of(&frame) } else { Kind::Other };
        let open = self.window.as_ref().filter(|window| Some(window.lane) == lane);
        let mut opened = None;
        let mut shows = false;
        match kind {
            Kind::Append { item, seq, delta, value } => {
                if open.is_some_and(|window| window.item == item) {
                    match self.held.as_mut() {
                        Some(held) if held.end() + 1 == seq => {
                            held.append(seq, &delta, hold);
                            return Vec::new();
                        }
                        Some(_) => {}
                        None => {
                            self.held = Some(Held { frame: value, from: seq, seq, delta, holds: vec![hold], mark: None });
                            return Vec::new();
                        }
                    }
                }
                // A quiet spell's first append (or another item's, or one after a gap) goes at once and opens a window.
                opened = lane.map(|lane| Window { lane, item, due: now + Duration::from_millis(BATCH_MS), unshown: true });
            }
            Kind::Mark { seq, streaming } => {
                if streaming
                    && open.is_some_and(|window| !window.unshown)
                    && let Some(held) = self.held.as_mut()
                    && held.end() + 1 == seq
                {
                    held.pass_mark();
                    held.mark = Some((frame, seq, hold));
                    return Vec::new();
                }
                shows = true;
            }
            Kind::Other => {}
        }
        let mut out = self.release(now);
        out.push((frame, vec![hold]));
        if opened.is_some() {
            self.window = opened;
        } else if let Some(window) = self.window.as_mut().filter(|window| Some(window.lane) == lane) {
            window.unshown = !shows;
        }
        out
    }

    /// What is held leaves at `now`, and the window starts again.
    fn release(&mut self, now: Instant) -> Vec<Out<T>> {
        let Some(mut held) = self.held.take() else { return Vec::new() };
        let mark = held.mark.take().map(|(frame, _, hold)| (frame, vec![hold]));
        if let Some(window) = self.window.as_mut() {
            window.due = now + Duration::from_millis(BATCH_MS);
            window.unshown = mark.is_none();
        }
        std::iter::once(merged(held)).chain(mark).collect()
    }

    /// `lane` lagged or went: what it holds is dropped (its recovery snapshot replaces it).
    pub(crate) fn drop_lane(&mut self, lane: u64) {
        if self.window.as_ref().is_some_and(|window| window.lane == lane) {
            self.window = None;
            self.held = None;
        }
    }

    /// The connection went: nothing held survives it.
    pub(crate) fn clear(&mut self) {
        self.window = None;
        self.held = None;
    }
}

/// The held appends as one frame: the first one's frame with every delta joined, standing for `from..=seq`.
fn merged<T>(held: Held<T>) -> Out<T> {
    let Held { mut frame, from, seq, delta, holds, .. } = held;
    if from == seq {
        // One append held: it leaves as it came.
        return (Bytes::from(serde_json::to_vec(&frame).expect("a frame serializes")), holds);
    }
    frame["params"]["delta"] = Value::String(delta);
    frame["feed"]["seq"] = Value::from(seq);
    frame["feed"]["from"] = Value::from(from);
    (Bytes::from(serde_json::to_vec(&frame).expect("a frame serializes")), holds)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn frame(method: &str, params: Value, seq: u64) -> Bytes {
        Bytes::from(json!({ "method": method, "params": params, "feed": { "id": "thread:t", "epoch": "e", "seq": seq } }).to_string())
    }

    fn delta(item: &str, seq: u64, text: &str) -> Bytes {
        frame(DELTAS[0], json!({ "threadId": "t", "turnId": "u", "itemId": item, "delta": text }), seq)
    }

    fn mark(seq: u64) -> Bytes {
        frame("thread/frame", json!({ "threadId": "t", "structureChanged": false }), seq)
    }

    fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    /// What left, a frame a line: its positions, then its text or its method.
    fn told(out: &[Out<u64>]) -> Vec<String> {
        out.iter()
            .map(|(frame, _)| {
                let frame: Value = serde_json::from_slice(frame).unwrap();
                let at = frame["feed"].get("from").map_or_else(|| frame["feed"]["seq"].to_string(), |from| format!("{from}-{}", frame["feed"]["seq"]));
                let what = frame["params"]["delta"].as_str().or(frame["method"].as_str()).unwrap_or("response");
                format!("{at} {what}")
            })
            .collect()
    }

    fn holds(out: Vec<Out<u64>>) -> Vec<u64> {
        out.into_iter().flat_map(|(_, holds)| holds).collect()
    }

    /// A reply as the core streams it, a text and its mark every 30 ms: the first text and its mark leave at once, then one append
    /// and one mark a window, and every position is told once, in order.
    #[test]
    fn a_reply_leaves_as_one_append_and_one_mark_a_window_after_its_first_text() {
        let t = Instant::now();
        let mut appends = Appends::<u64>::default();
        let mut left = Vec::new();
        let mut held = Vec::new();
        for n in 0..10u64 {
            let at = t + ms(30 * n);
            for (frame, seq) in [(delta("a", 2 * n + 1, &n.to_string()), 2 * n + 1), (mark(2 * n + 2), 2 * n + 2)] {
                for out in [appends.fire(at), appends.admit(Some(1), frame, seq, at)] {
                    left.extend(told(&out));
                    held.extend(holds(out));
                }
            }
        }
        assert_eq!(left, ["1 0", "2 thread/frame", "3-5 12", "6 thread/frame", "7-11 345", "12 thread/frame", "13-17 678", "18 thread/frame"]);
        assert_eq!(told(&appends.fire(t + ms(360))), ["19 9", "20 thread/frame"], "the last text, at its window's end");
        assert_eq!(held, (1..=18).collect::<Vec<_>>(), "a frame that leaves holds what it stands for");
        assert_eq!(appends.due(), None, "nothing is held after the last text: nothing wakes the writer");
        assert!(appends.fire(t + ms(450)).is_empty());
        assert_eq!(told(&appends.admit(Some(1), delta("a", 21, "x"), 21, t + ms(450))), ["21 x"], "the window ended: the next text leaves at once");
    }

    #[test]
    fn a_thought_streams_as_a_reply_does() {
        let t = Instant::now();
        let thought = |seq: u64, text: &str| frame(DELTAS[1], json!({ "threadId": "t", "itemId": "r", "delta": text }), seq);
        let mut appends = Appends::<u64>::default();
        assert_eq!(told(&appends.admit(Some(1), thought(1, "x"), 1, t)), ["1 x"]);
        assert_eq!(told(&appends.admit(Some(1), mark(2), 2, t)), ["2 thread/frame"]);
        assert!(appends.admit(Some(1), thought(3, "y"), 3, t + ms(10)).is_empty());
        assert!(appends.admit(Some(1), thought(4, "z"), 4, t + ms(20)).is_empty());
        assert_eq!(told(&appends.admit(Some(1), delta("a", 5, "Hello"), 5, t + ms(30))), ["3-4 yz", "5 Hello"], "the reply waits for no thought");
    }

    /// The mark of a text that left goes at once, with what was held meanwhile: a text sent is a text shown.
    #[test]
    fn a_mark_that_shows_a_text_already_sent_is_not_held() {
        let t = Instant::now();
        let mut appends = Appends::<u64>::default();
        assert_eq!(told(&appends.admit(Some(1), delta("a", 1, "x"), 1, t)), ["1 x"]);
        assert!(appends.admit(Some(1), delta("a", 2, "y"), 2, t + ms(4)).is_empty());
        assert_eq!(told(&appends.admit(Some(1), mark(3), 3, t + ms(9))), ["2 y", "3 thread/frame"]);
        // A window that ends between a text and its mark lets the text go; the mark follows it at once.
        assert!(appends.admit(Some(1), delta("a", 4, "z"), 4, t + ms(95)).is_empty());
        assert_eq!(appends.due(), Some(t + ms(99)), "the window started again at what left");
        assert_eq!(told(&appends.fire(t + ms(99))), ["4 z"]);
        assert_eq!(told(&appends.admit(Some(1), mark(5), 5, t + ms(104))), ["5 thread/frame"]);
    }

    /// The end of the reply, a tool, an approval on no feed, an error, a mark that shows a change of the rows, another item's text:
    /// each leaves the moment it comes, behind everything held before it, and so does the mark that shows it.
    #[test]
    fn nothing_but_a_replys_own_text_is_held() {
        let methods = ["item/completed", "item/started", "thread/runtime/updated", "error", "turn/completed"];
        let mut critical: Vec<(Option<u64>, Bytes, String)> =
            methods.iter().map(|method| (Some(1), frame(method, json!({}), 5), format!("5 {method}"))).collect();
        critical.push((None, Bytes::from_static(br#"{"id":7,"method":"approval/request","params":{}}"#), "null approval/request".into()));
        critical.push((Some(2), mark(40), "40 thread/frame".into()));
        critical.push((Some(1), frame("thread/frame", json!({ "threadId": "t", "structureChanged": true }), 5), "5 thread/frame".into()));
        critical.push((Some(1), delta("b", 5, "first"), "5 first".into()));
        for (lane, frame, said) in critical {
            let t = Instant::now();
            let mut appends = Appends::<u64>::default();
            appends.admit(Some(1), delta("a", 1, "x"), 1, t);
            appends.admit(Some(1), mark(2), 2, t);
            assert!(appends.admit(Some(1), delta("a", 3, "y"), 3, t).is_empty());
            assert!(appends.admit(Some(1), mark(4), 4, t).is_empty());
            assert_eq!(told(&appends.admit(lane, frame, 5, t + ms(1))), ["3 y".to_owned(), "4 thread/frame".to_owned(), said.clone()]);
            if lane == Some(1) && !said.ends_with("thread/frame") {
                assert_eq!(told(&appends.admit(lane, mark(6), 6, t + ms(2))), ["6 thread/frame"], "{said} is shown at once");
            }
        }
    }

    /// Marks with no text between them, and a text that does not continue the positions held.
    #[test]
    fn every_position_is_told_once_whatever_the_order_of_texts_and_marks() {
        let t = Instant::now();
        let mut appends = Appends::<u64>::default();
        appends.admit(Some(1), delta("a", 1, "x"), 1, t);
        appends.admit(Some(1), mark(2), 2, t);
        for (frame, seq) in [(delta("a", 3, "y"), 3), (mark(4), 4), (mark(5), 5)] {
            assert!(appends.admit(Some(1), frame, seq, t).is_empty());
        }
        let out = appends.fire(t + ms(90));
        assert_eq!(told(&out), ["3-4 y", "5 thread/frame"]);
        assert_eq!(holds(out), [3, 4, 5]);
        assert!(appends.admit(Some(1), delta("a", 6, "z"), 6, t + ms(91)).is_empty());
        assert_eq!(told(&appends.admit(Some(1), delta("a", 9, "gap"), 9, t + ms(92))), ["6 z", "9 gap"]);
    }

    #[test]
    fn a_lagged_lane_and_a_closed_connection_drop_what_is_held() {
        let t = Instant::now();
        let mut appends = Appends::<u64>::default();
        appends.admit(Some(1), delta("a", 1, "x"), 1, t);
        appends.admit(Some(1), delta("a", 2, "y"), 2, t);
        appends.drop_lane(2);
        assert!(appends.due().is_some(), "another lane's lag leaves the window");
        appends.drop_lane(1);
        assert!(appends.due().is_none() && appends.fire(t + ms(1_000)).is_empty());
        appends.admit(Some(1), delta("a", 3, "x"), 3, t);
        appends.admit(Some(1), delta("a", 4, "y"), 4, t);
        appends.clear();
        assert!(appends.fire(t + ms(1_000)).is_empty());
    }
}
