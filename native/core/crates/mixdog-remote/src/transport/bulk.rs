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
