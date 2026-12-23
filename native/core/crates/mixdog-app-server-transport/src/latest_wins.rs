//! The app feed's state frames, of which a phone that was away needs only the last: a conversation's list row
//! (`thread/summary/updated`, whole in every frame) and a section's value. Everything else of the feed (a conversation started,
//! deleted, unlisted, archived) is an event and is always written. A frame written after others were left out stands for their
//! positions too (`feed.from..=feed.seq`), so the phone's position has no gap.
//!
//! A section's value can be 256 KiB, so no value is built: the feed and the position are read off the frame's end and the method off
//! its head, where the feed's one producer puts them (`{"method":…,"params":…,"feed":{"id":…,"epoch":…,"seq":…}}`), and of the
//! params only the names that say what the frame tells. A frame of another shape is one of another feed.

use std::collections::BTreeMap;

use bytes::Bytes;
use mixdog_app_protocol::v2::feed::APP_FEED_ID;
use serde_json::from_slice;
use serde_json::from_str;
use serde_json::value::RawValue;

const ROW: &[u8] = b"thread/summary/updated";
const FEED: &[u8] = br#","feed":{"id":""#;
const END: &[u8] = b"}}";
/// More than a stamp takes.
const STAMP_BYTES: usize = 256;

/// What the writer keeps of an app feed frame while it waits.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Told {
    seq: u64,
    /// The state it tells; none for an event.
    state: Option<State>,
}

#[derive(Debug, PartialEq, Eq)]
struct State {
    of: Of,
    /// Told whole: the frames of that state before it say nothing more. A section's patch does not.
    whole: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Of {
    Row(String),
    Section(String, Option<String>),
}

#[cfg(test)]
thread_local! {
    static READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The frames whose params were read on this thread.
#[cfg(test)]
pub(crate) fn reads() -> usize {
    READS.get()
}

/// `frame` when it is one of the app feed; of any other only the last bytes are looked at.
pub(crate) fn told(frame: &[u8]) -> Option<Told> {
    let (seq, rest) = app_stamp(frame)?;
    #[cfg(test)]
    READS.set(READS.get() + 1);
    Some(Told { seq, state: state_of(rest) })
}

/// The position of an app feed frame, and what comes before its stamp.
fn app_stamp(frame: &[u8]) -> Option<(u64, &[u8])> {
    let tail = &frame[frame.len().saturating_sub(STAMP_BYTES)..];
    // A quote inside a text is escaped, so the last match is the frame's own stamp.
    let at = tail.windows(FEED.len()).rposition(|window| window == FEED)?;
    let epoch = tail[at + FEED.len()..].strip_prefix(APP_FEED_ID.as_bytes())?.strip_prefix(br#"","epoch":""#)?;
    let seq = epoch[epoch.iter().position(|byte| *byte == b'"')?..].strip_prefix(br#"","seq":"#)?.strip_suffix(END)?;
    Some((std::str::from_utf8(seq).ok()?.parse().ok()?, &frame[..frame.len() - tail.len() + at]))
}

/// The state told by `{"method":…,"params":…`; none for an event.
fn state_of(frame: &[u8]) -> Option<State> {
    let method = frame.strip_prefix(br#"{"method":""#)?;
    let (method, params) = method.split_at(method.iter().position(|byte| *byte == b'"')?);
    let params: BTreeMap<&str, &RawValue> = from_slice(params.strip_prefix(br#"","params":"#)?).ok()?;
    if method == ROW {
        let thread: BTreeMap<&str, &RawValue> = from_str(params.get("thread")?.get()).ok()?;
        return Some(State { of: Of::Row(from_str(thread.get("id")?.get()).ok()?), whole: true });
    }
    let section = from_str(params.get("section")?.get()).ok()?;
    let key = params.get("key").and_then(|key| from_str(key.get()).ok()).flatten();
    Some(State { of: Of::Section(section, key), whole: !params.contains_key("patch") })
}

impl Told {
    pub(crate) fn seq(&self) -> u64 {
        self.seq
    }

    /// It may leave out frames before it.
    pub(crate) fn whole(&self) -> bool {
        self.state.as_ref().is_some_and(|state| state.whole)
    }

    /// Whether `earlier` says nothing once this frame is written.
    pub(crate) fn replaces(&self, earlier: &Told) -> bool {
        matches!((&self.state, &earlier.state), (Some(state), Some(earlier)) if state.whole && state.of == earlier.of)
    }
}

/// The app feed's `frame` as it stands for the positions from `first` on: `from` joins its stamp, which ends it.
pub(crate) fn covering(frame: &[u8], first: u64) -> Bytes {
    debug_assert!(frame.ends_with(END), "an app feed frame ends with its stamp");
    let (rest, end) = frame.split_at(frame.len() - END.len());
    Bytes::from([rest, format!(r#","from":{first}"#).as_bytes(), end].concat())
}
