//! A session's bulk reads (the range calls a file preview, a visualize pane and a download page through), counted for
//! one summary line when the session ends: per method, the calls answered, the reply bytes, the time spent serving
//! them and the time the method sat idle between a reply handed to the transport and its next request. Method names
//! and numbers only: no call's arguments are kept.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::time::Duration;
use std::time::Instant;

use mixdog_app_protocol::limits::Limits;
use mixdog_app_protocol::rpc::InboundText;
use mixdog_app_protocol::rpc::JsonRpcMessage;
use mixdog_app_protocol::rpc::decode_inbound_text;
use serde::Deserialize;
use serde_json::Value;

/// The calls counted, as the summary names them: a `visualize/command` is named with its action.
const METHODS: [&str; 3] = ["projectFs/previewRange", "visualize/command:paneRange", "transfer/readRange"];
/// Calls a session keeps open at once (here and in `attach::ByteReplies`), far more than a phone has in flight: past it the oldest
/// is forgotten, which costs its reply only its count here and its attachment there (it then goes as the text it is).
pub const MAX_OPEN_CALLS: usize = 64;

#[derive(Clone, Copy, Default)]
struct Tally {
    calls: u64,
    bytes: u64,
    serving: Duration,
    idle: Duration,
    outstanding: u32,
    last_reply: Option<Instant>,
}

#[derive(Default)]
pub struct BulkReads {
    tallies: [Tally; METHODS.len()],
    /// Calls asked and not answered yet: the method's index and when the request arrived.
    open: OpenCalls<(usize, Instant)>,
}

#[derive(Deserialize)]
struct ErrorReply {
    id: Value,
}

/// A message of the phone that the core answers: a request as the core decodes it (`decode_inbound_text`), whose id is a string or
/// an integer. The core decodes any other message with a method as a notification and answers nothing.
pub struct Call {
    /// The id as JSON text, as the reply carries it ([`reply_id`]).
    id: String,
    /// The method as the summary names it: a `visualize/command` with its action.
    named: String,
}

impl Call {
    pub fn read(text: &str) -> Option<Self> {
        let InboundText::Message(JsonRpcMessage::Request(request)) = decode_inbound_text(text, Limits::default().max_inbound_frame_bytes as usize) else {
            return None;
        };
        let action = request.params.as_ref().and_then(|params| params.get("action")).and_then(Value::as_str);
        let named = match (request.method.as_str(), action) {
            ("visualize/command", Some(action)) => format!("{}:{action}", request.method),
            _ => request.method,
        };
        Some(Self { id: serde_json::to_string(&request.id).ok()?, named })
    }

    pub(super) fn id(&self) -> &str {
        &self.id
    }

    pub(super) fn named(&self) -> &str {
        &self.named
    }
}

/// Calls asked and not answered yet, by their id as JSON text, at most [`MAX_OPEN_CALLS`] of them.
pub(super) struct OpenCalls<V> {
    open: HashMap<String, (u64, V)>,
    asked: u64,
}

impl<V> Default for OpenCalls<V> {
    fn default() -> Self {
        Self { open: HashMap::new(), asked: 0 }
    }
}

impl<V> OpenCalls<V> {
    /// Keeps the call `id` open; what it displaced, if anything: the call of the same id, or the oldest one once full.
    pub(super) fn insert(&mut self, id: &str, value: V) -> Option<V> {
        self.asked += 1;
        if let Some(entry) = self.open.get_mut(id) {
            return Some(std::mem::replace(entry, (self.asked, value)).1);
        }
        let oldest = if self.open.len() < MAX_OPEN_CALLS {
            None
        } else {
            let oldest = self.open.iter().min_by_key(|(_, (asked, _))| *asked).map(|(id, _)| id.clone());
            oldest.and_then(|id| self.open.remove(&id)).map(|(_, value)| value)
        };
        self.open.insert(id.to_owned(), (self.asked, value));
        oldest
    }

    pub(super) fn remove(&mut self, id: &str) -> Option<V> {
        self.open.remove(id).map(|(_, value)| value)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.open.is_empty()
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.open.len()
    }
}

/// The method index of a counted call; `None` for any other call.
fn bulk_request(call: &Call) -> Option<usize> {
    METHODS.iter().position(|counted| *counted == call.named)
}

/// The id of a reply. The core writes a result as `{"id":…,"result":…}` and an error as `{"error":…,"id":…}`
/// (mixdog-app-server `frame.rs`); a result can be megabytes, so only its leading id is read.
pub(super) fn reply_id(text: &str) -> Option<String> {
    if let Some(rest) = text.strip_prefix(r#"{"id":"#) {
        return serde_json::Deserializer::from_str(rest).into_iter::<Value>().next()?.ok().map(|id| id.to_string());
    }
    if text.starts_with(r#"{"error":"#) {
        return serde_json::from_str::<ErrorReply>(text).ok().map(|reply| reply.id.to_string());
    }
    None
}

impl BulkReads {
    /// A call of the phone ([`Call::read`]), handed on to the core at `at`.
    pub fn request(&mut self, call: &Call, at: Instant) {
        let Some(method) = bulk_request(call) else { return };
        let tally = &mut self.tallies[method];
        if tally.outstanding == 0
            && let Some(last) = tally.last_reply
        {
            tally.idle += at.saturating_duration_since(last);
        }
        tally.outstanding += 1;
        if let Some((displaced, _)) = self.open.insert(&call.id, (method, at)) {
            self.tallies[displaced].outstanding -= 1;
        }
    }

    /// A message for the phone, handed to the transport at `at` as `bytes` bytes: its JSON text, or the attached message that
    /// carries its bytes raw (`attach`).
    pub fn reply(&mut self, text: &str, bytes: usize, at: Instant) {
        if self.open.is_empty() {
            return;
        }
        let Some((method, asked)) = reply_id(text).and_then(|id| self.open.remove(&id)) else { return };
        let tally = &mut self.tallies[method];
        tally.calls += 1;
        tally.bytes += bytes as u64;
        tally.serving += at.saturating_duration_since(asked);
        tally.outstanding -= 1;
        tally.last_reply = Some(at);
    }

    /// `bulk-reads <method>=calls:…,bytes:…,serve-ms:…,idle-ms:…` for each method that answered a call; `None` when none did.
    pub fn summary(&self) -> Option<String> {
        let mut line = String::from("bulk-reads");
        for (name, tally) in METHODS.iter().zip(&self.tallies).filter(|(_, tally)| tally.calls > 0) {
            let _ =
                write!(line, " {name}=calls:{},bytes:{},serve-ms:{},idle-ms:{}", tally.calls, tally.bytes, tally.serving.as_millis(), tally.idle.as_millis());
        }
        self.tallies.iter().any(|tally| tally.calls > 0).then_some(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(start: Instant, at: u64) -> Instant {
        start + Duration::from_millis(at)
    }

    impl BulkReads {
        /// A message of the phone, as the session hands it on.
        fn asked(&mut self, text: &str, at: Instant) {
            if let Some(call) = Call::read(text) {
                self.request(&call, at);
            }
        }
    }

    #[test]
    fn sequential_range_calls_split_serving_from_the_wait_for_the_next_request() {
        let start = Instant::now();
        let mut reads = BulkReads::default();
        let reply = format!(r#"{{"id":1,"result":{{"data":"{}"}}}}"#, "A".repeat(100));
        reads.asked(r#"{"id":1,"method":"transfer/readRange","params":{"offset":0}}"#, ms(start, 0));
        reads.reply(&reply, reply.len(), ms(start, 40));
        reads.asked(r#"{"method":"transfer/readRange","id":2,"params":{"offset":2}}"#, ms(start, 340));
        reads.reply(&reply.replacen("\"id\":1", "\"id\":2", 1), reply.len(), ms(start, 400));
        let bytes = 2 * reply.len();
        assert_eq!(reads.summary().as_deref(), Some(format!("bulk-reads transfer/readRange=calls:2,bytes:{bytes},serve-ms:100,idle-ms:300").as_str()));
    }

    #[test]
    fn each_counted_method_has_its_own_tally_and_error_replies_count() {
        let start = Instant::now();
        let mut reads = BulkReads::default();
        reads.asked(r#"{"id":"p","method":"projectFs/previewRange","params":{"offset":0,"length":4}}"#, ms(start, 0));
        reads.asked(r#"{"id":7,"method":"visualize/command","params":{"action":"paneRange","input":{}}}"#, ms(start, 5));
        reads.asked(r#"{"id":8,"method":"visualize/command","params":{"action":"state","input":{}}}"#, ms(start, 5));
        let error = r#"{"error":{"code":-1,"message":"m"},"id":"p"}"#;
        reads.reply(error, error.len(), ms(start, 20));
        reads.reply(r#"{"id":7,"result":"abcd"}"#, 24, ms(start, 25));
        reads.reply(r#"{"id":8,"result":[]}"#, 20, ms(start, 30));
        assert_eq!(
            reads.summary().as_deref(),
            Some(
                format!(
                    "bulk-reads projectFs/previewRange=calls:1,bytes:{},serve-ms:20,idle-ms:0 visualize/command:paneRange=calls:1,bytes:24,serve-ms:20,idle-ms:0",
                    error.len()
                )
                .as_str()
            )
        );
    }

    #[test]
    fn overlapping_calls_are_never_idle_and_other_traffic_is_not_counted() {
        let start = Instant::now();
        let mut reads = BulkReads::default();
        reads.asked(r#"{"id":1,"method":"transfer/readRange","params":{}}"#, ms(start, 0));
        reads.asked(r#"{"id":2,"method":"transfer/readRange","params":{}}"#, ms(start, 10));
        reads.reply(r#"{"method":"process/outputDelta","params":{"id":1}}"#, 50, ms(start, 15));
        reads.reply(r#"{"id":1,"result":1}"#, 19, ms(start, 20));
        reads.asked(r#"{"id":3,"method":"transfer/readRange","params":{}}"#, ms(start, 50));
        reads.reply(r#"{"id":2,"result":2}"#, 19, ms(start, 60));
        reads.reply(r#"{"id":3,"result":3}"#, 19, ms(start, 70));
        assert_eq!(reads.summary().as_deref(), Some("bulk-reads transfer/readRange=calls:3,bytes:57,serve-ms:90,idle-ms:0"));
    }

    #[test]
    fn a_session_without_bulk_reads_writes_no_summary() {
        let start = Instant::now();
        let mut reads = BulkReads::default();
        reads.asked(r#"{"id":1,"method":"projectFs/list","params":{}}"#, start);
        reads.reply(r#"{"id":1,"result":[]}"#, 20, start);
        assert_eq!(reads.summary(), None);
    }

    /// A call is a message the core decodes as a request: an id it takes (a string, an integer within i64) and nothing it refuses
    /// as a request's (a `trace` that is not one). Any other message with a method is a notification to the core, answered never.
    #[test]
    fn a_call_is_a_message_the_core_answers() {
        for (text, call) in [
            (r#"{"id":1,"method":"transfer/readRange"}"#, Some(("1", "transfer/readRange"))),
            (r#"{"id":-9223372036854775808,"method":"m"}"#, Some(("-9223372036854775808", "m"))),
            (r#"{"id":"a\"b","method":"m","params":{}}"#, Some((r#""a\"b""#, "m"))),
            (r#"{"id":"\ud800","method":"m"}"#, Some(("\"\u{FFFD}\"", "m"))),
            (r#"{"id":7,"method":"visualize/command","params":{"action":"paneRange"}}"#, Some(("7", "visualize/command:paneRange"))),
            (r#"{"id":1.5,"method":"transfer/readRange"}"#, None),
            (r#"{"id":1e3,"method":"transfer/readRange"}"#, None),
            (r#"{"id":9223372036854775808,"method":"transfer/readRange"}"#, None),
            (r#"{"id":null,"method":"transfer/readRange"}"#, None),
            (r#"{"id":{},"method":"transfer/readRange"}"#, None),
            (r#"{"id":[1],"method":"transfer/readRange"}"#, None),
            (r#"{"id":true,"method":"transfer/readRange"}"#, None),
            (r#"{"id":1,"method":"transfer/readRange","trace":5}"#, None),
            (r#"{"method":"transfer/readRange"}"#, None),
            (r#"{"id":1,"result":{}}"#, None),
            ("not JSON", None),
        ] {
            let read = Call::read(text);
            assert_eq!(read.as_ref().map(|call| (call.id(), call.named())), call, "{text}");
        }
    }

    /// However many calls the phone leaves unanswered, at most `MAX_OPEN_CALLS` are kept: the oldest goes first, and its reply is
    /// not counted. A message the core answers never takes no place at all.
    #[test]
    fn open_calls_are_bounded_and_only_calls_the_core_answers_take_a_place() {
        let start = Instant::now();
        let mut reads = BulkReads::default();
        for n in 0..10 * MAX_OPEN_CALLS {
            reads.asked(&format!(r#"{{"id":{n}.5,"method":"transfer/readRange"}}"#), start);
            reads.asked(&format!(r#"{{"id":{{"n":{n}}},"method":"transfer/readRange"}}"#), start);
        }
        assert_eq!(reads.open.len(), 0);
        for id in 0..=MAX_OPEN_CALLS {
            reads.asked(&format!(r#"{{"id":{id},"method":"transfer/readRange"}}"#), start);
        }
        assert_eq!((reads.open.len(), reads.tallies[2].outstanding as usize), (MAX_OPEN_CALLS, MAX_OPEN_CALLS));
        reads.reply(r#"{"id":0,"result":1}"#, 19, start);
        assert_eq!(reads.summary(), None, "the oldest call was forgotten");
        reads.reply(r#"{"id":1,"result":1}"#, 19, start);
        assert_eq!(reads.summary().as_deref(), Some("bulk-reads transfer/readRange=calls:1,bytes:19,serve-ms:0,idle-ms:0"));
    }
}
