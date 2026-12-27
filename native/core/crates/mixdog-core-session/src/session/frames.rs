//! Thread-feed frames. A notification's params are encoded once (on cpu-interactive for record
//! bodies, inline for schema-bounded values, in the run task for deltas, RL §5.6); the frame is
//! assembled at publish time by splicing the params between the method and the feed stamp, so
//! seqs are assigned only to frames that are actually published and are contiguous by
//! construction.

use bytes::Bytes;
use mixdog_app_protocol::v2::thread::ThreadTranscriptChangedParams;
use mixdog_app_protocol::v2::thread::TranscriptChange;
use mixdog_core_api::feed::FeedFrame;
use mixdog_core_api::feed::FeedPosition;
use mixdog_core_api::ids::FeedEpoch;
use mixdog_core_api::ids::FeedId;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_api::ids::TurnId;
use serde::Serialize;

/// One notification awaiting its seq.
#[derive(Clone, Debug)]
pub(crate) struct Note {
    pub method: &'static str,
    pub params: Bytes,
    /// What a positioned subscription gets in its place, as its method and params; `method` and `params` are then what
    /// every other one gets. For a note that tells a settled row: a `thread/transcript/changed` with no row
    /// ([`Note::of_record`]).
    pub positioned: Option<(&'static str, Bytes)>,
    /// It changes the spinner's live figures alone (`LIVE_FIGURES`).
    pub figures: bool,
}

/// The method of a positioned transcript frame.
pub(crate) const TRANSCRIPT_CHANGED: &str = "thread/transcript/changed";

impl Note {
    pub fn new<T: Serialize>(method: &'static str, params: &T) -> Self {
        Self { method, params: encode(params), positioned: None, figures: false }
    }

    /// The note of a record's rows: a positioned subscription is told the feed moved and is sent no row by it. The
    /// record reaches it as its unit, by its grant ([`unit_frame`]).
    pub fn of_record(mut self, lineage: u64, thread: &ThreadId, turn: &TurnId) -> Self {
        let params = ThreadTranscriptChangedParams {
            thread_id: thread.clone(),
            lineage,
            turn_id: Some(turn.clone()).filter(|turn| !turn.as_str().is_empty()),
            change: None,
            at_feed_position: None,
            room_view: None,
        };
        self.positioned = Some((TRANSCRIPT_CHANGED, encode(&params)));
        self
    }

    /// Both forms with `roomView` set to `view` (encoded JSON): what an event carries beside the transcript reaches a
    /// positioned subscription too. Neither form holds a `roomView` before ([`ItemNotificationParams`] and
    /// [`ThreadTranscriptChangedParams`] leave an unset one out).
    ///
    /// [`ItemNotificationParams`]: mixdog_app_protocol::v2::thread::ItemNotificationParams
    pub fn with_room_view(&mut self, view: &[u8]) {
        self.params = with_member(&self.params, "roomView", view);
        if let Some((_, params)) = &mut self.positioned {
            *params = with_member(params, "roomView", view);
        }
    }
}

/// `object` (encoded JSON, no member `key` in it) with `key` set to `value` (encoded JSON) after its members: a note that
/// gains a member is not decoded and encoded again whole.
fn with_member(object: &[u8], key: &str, value: &[u8]) -> Bytes {
    let body = object.strip_suffix(b"}").expect("params are a JSON object");
    let mut out = Vec::with_capacity(object.len() + key.len() + value.len() + 4);
    out.extend_from_slice(body);
    if body != b"{" {
        out.push(b',');
    }
    serde_json::to_writer(&mut out, key).expect("string serializes");
    out.push(b':');
    out.extend_from_slice(value);
    out.push(b'}');
    Bytes::from(out)
}

/// The frame of a stored record's unit for a subscription whose grant holds it: `thread/transcript/changed` with
/// `change`, standing at `at`, which it does not advance.
pub(crate) fn unit_frame(thread: &ThreadId, lineage: u64, change: TranscriptChange, feed: &FeedId, at: &FeedPosition) -> Bytes {
    let params = ThreadTranscriptChangedParams {
        thread_id: thread.clone(),
        lineage,
        turn_id: None,
        change: Some(change),
        at_feed_position: Some(mixdog_app_protocol::v2::feed::FeedPosition { epoch: at.epoch.clone(), seq: at.seq }),
        room_view: None,
    };
    frame_of(TRANSCRIPT_CHANGED, &encode(&params), feed, &at.epoch, at.seq)
}

/// Compact JSON of a value whose types always serialize.
pub(crate) fn encode<T: Serialize>(value: &T) -> Bytes {
    Bytes::from(serde_json::to_vec(value).expect("protocol types serialize"))
}

/// `{"method":…,"params":…,"feed":{"id":…,"epoch":…,"seq":…}}` (`JsonRpcNotification`).
pub(crate) fn frame(note: &Note, feed: &FeedId, epoch: &FeedEpoch, seq: u64) -> Bytes {
    frame_of(note.method, &note.params, feed, epoch, seq)
}

/// The frame of `note` in every form a subscription may get it.
pub(crate) fn feed_frame(note: &Note, feed: &FeedId, epoch: &FeedEpoch, seq: u64) -> FeedFrame {
    let positioned = note.positioned.as_ref().map(|(method, params)| frame_of(method, params, feed, epoch, seq));
    FeedFrame { positioned, ..FeedFrame::new(seq, frame(note, feed, epoch, seq)) }
}

fn frame_of(method: &str, params: &Bytes, feed: &FeedId, epoch: &FeedEpoch, seq: u64) -> Bytes {
    // The frame's own length: a buffer that has to grow doubles, and the frame then holds twice its bytes for as long as
    // a ring or a lane keeps it (a thread's feed id and epoch alone are longer than a fixed allowance).
    const PUNCTUATION_AND_SEQ: usize = 100;
    let mut out = Vec::with_capacity(params.len() + method.len() + feed.as_str().len() + epoch.as_str().len() + PUNCTUATION_AND_SEQ);
    out.extend_from_slice(b"{\"method\":");
    serde_json::to_writer(&mut out, method).expect("string serializes");
    out.extend_from_slice(b",\"params\":");
    out.extend_from_slice(params);
    out.extend_from_slice(b",\"feed\":{\"id\":");
    serde_json::to_writer(&mut out, feed.as_str()).expect("string serializes");
    out.extend_from_slice(b",\"epoch\":");
    serde_json::to_writer(&mut out, epoch.as_str()).expect("string serializes");
    out.extend_from_slice(b",\"seq\":");
    out.extend_from_slice(seq.to_string().as_bytes());
    out.extend_from_slice(b"}}");
    Bytes::from(out)
}
