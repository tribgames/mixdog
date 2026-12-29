//! Application messages above the record layer (`splitRemoteTransportPayload`,
//! `RemoteTransportMessageAssembler`): a payload larger than one record travels as consecutive
//! fragment payloads, each sealed as its own record.
//!
//! A session whose handshake settled `binaryRecords` carries a large message as binary parts
//! instead (`PART_TAG | u32 index | u32 count | bytes of the message's JSON text`), and a media
//! frame as a binary media record (`MEDIA_TAG | u8 id length | id | frame`), and a message whose
//! bytes field goes raw as an attached message (`attach`, `ATTACHED_TAG`), whole or in parts, and a
//! web page's bytes as a page record (`crate::web_page`, `PAGE_TAG`), which the coordinator takes
//! before the assembler. None starts with a byte JSON text can start with, nor with the deflate tag, so a record's packed
//! plaintext tells them apart by its first byte. On such a session a one-record message may arrive between the
//! parts of a large one; parts of two large messages never interleave.

use std::sync::{Arc, Mutex, PoisonError};

use base64::Engine;
use base64::alphabet::URL_SAFE;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use mixdog_app_protocol::limits::Limits;
use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::Value;

use super::TransportError;
use super::attach::{self, ATTACHED_TAG};
use super::consts::{
    ASSEMBLY_FLOOR_BYTES_PER_SEC, ASSEMBLY_IDLE_MS, ASSEMBLY_POOL_BYTES, FRAGMENT_BYTES, MAX_APPLICATION_MESSAGE_BYTES, MAX_FRAGMENTS, MAX_PARTS,
    MAX_RECORD_PLAINTEXT_BYTES, PART_BYTES,
};
use crate::e2ee::{deflates, pack_plaintext, pack_plaintext_fast};

pub const FRAGMENT_TYPE: &str = "transport-fragment";
/// First byte of a binary part of a large message.
pub const PART_TAG: u8 = 0x02;
/// First byte of a binary media record.
pub const MEDIA_TAG: u8 = 0x03;
/// First byte of a web page's data record.
pub const PAGE_TAG: u8 = 0x05;
const PART_HEADER_BYTES: usize = 1 + 4 + 4;
/// How much of an attached message is deflated to see whether the rest is worth it.
const SAMPLE_BYTES: usize = 16 * 1024;
/// Longest media stream id.
const MAX_MEDIA_ID_BYTES: usize = 64;

const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

/// URL-safe base64 without padding, tolerant of non-canonical trailing bits like `atob`.
const URL_NO_PAD: GeneralPurpose = GeneralPurpose::new(
    &URL_SAFE,
    GeneralPurposeConfig::new().with_encode_padding(false).with_decode_padding_mode(DecodePaddingMode::RequireNone).with_decode_allow_trailing_bits(true),
);

fn base64_decode(value: &str, what: &str) -> Result<Vec<u8>, TransportError> {
    let alphabet = !value.is_empty() && value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if !alphabet || value.len() % 4 == 1 {
        return Err(TransportError::invalid(what));
    }
    URL_NO_PAD.decode(value).map_err(|_| TransportError::invalid(what))
}

/// How a session's records carry application messages, fixed by its handshake: `deflate` when both
/// peers inflate, `binary` when both declared `binaryRecords`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RecordFormat {
    pub deflate: bool,
    pub binary: bool,
}

/// One application message made ready to seal: each record's packed plaintext, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prepared {
    pub records: Vec<Vec<u8>>,
    /// The message's numeric `id`, for the calls a session end leaves ambiguous.
    pub call_id: Option<u64>,
    /// One-record messages sent after it may be sealed ahead of it: between its parts when it is large, or ahead of it whole when
    /// it is an attached message of one record (its bytes are bulk, admitted as a large message's parts are). The invariant: a
    /// message keeps its place unless it declares that it settles nothing but its own call, and the only such message is a reply
    /// the PC attached. The PC attaches only the replies of the byte-range reads `attach::REPLY_FIELDS` lists, and listing a read
    /// there declares that the phone hands its bytes to the call's own waiter and that nothing else reads them or waits for them.
    /// Every other message keeps its place, a large reply of any other method included: the transport cannot see what a later
    /// message builds on (`terminal/attach` answers a relay caller with a replay cut that the output notifications after it
    /// continue; a reply opening a subscription comes before that feed's notifications), and a method it does not know is no
    /// exception. A call or a notification never is overtaken.
    pub overtakable: bool,
}

#[derive(Deserialize)]
struct Head {
    #[serde(default)]
    id: Option<Value>,
    #[serde(default)]
    method: Option<IgnoredAny>,
}

fn call_id(id: Option<&Value>) -> Option<u64> {
    let number = id?.as_f64()?;
    (number >= 0.0 && number.fract() == 0.0 && number <= MAX_SAFE_INTEGER as f64).then_some(number as u64)
}

/// The records of one application message, given as its JSON text, packed for `format`: the text itself when it fits
/// one record, otherwise its fragments under `id` (unique per session and direction), or its binary parts. Refuses
/// BEFORE anything is sealed when the message exceeds the relay's frame ceiling, so a refusal never consumes a sequence.
pub fn prepare(text: &str, format: RecordFormat, id: u64) -> Result<Prepared, TransportError> {
    let (call_id, _) = read_head(text);
    let bytes = text.as_bytes();
    let packing = |_| TransportError::invalid("payload");
    if !format.binary || bytes.len() <= MAX_RECORD_PLAINTEXT_BYTES {
        let records =
            split_payload(text, id)?.iter().map(|piece| pack_plaintext(piece.as_bytes(), format.deflate)).collect::<Result<Vec<_>, _>>().map_err(packing)?;
        return Ok(Prepared { records, call_id, overtakable: false });
    }
    if bytes.len() > MAX_APPLICATION_MESSAGE_BYTES {
        return Err(TransportError::invalid("message size"));
    }
    let records = (0..bytes.len().div_ceil(PART_BYTES))
        .map(|index| pack_plaintext_fast(&part(bytes, index), format.deflate))
        .collect::<Result<Vec<_>, _>>()
        .map_err(packing)?;
    Ok(Prepared { records, call_id, overtakable: false })
}

/// Whether [`prepare`] of a text of `len` bytes compresses or splits it: work that grows with the message, done off the runtime.
pub fn packs_off_runtime(len: usize, format: RecordFormat) -> bool {
    len > MAX_RECORD_PLAINTEXT_BYTES || deflates(len, format.deflate)
}

/// Whether an attached message is worth deflating: a sample from its middle loses a tenth. Text does; a picture, a video or an
/// archive loses next to nothing, and deflating all of it would only take time.
fn attachment_shrinks(message: &[u8]) -> bool {
    let from = message.len().saturating_sub(SAMPLE_BYTES) / 2;
    let sample = &message[from..message.len().min(from + SAMPLE_BYTES)];
    pack_plaintext_fast(sample, true).is_ok_and(|packed| packed.len() <= sample.len() / 10 * 9)
}

/// The records of an attached message (`attach::lift`) on a binary-record session: the message itself when it fits one record,
/// otherwise its parts, as [`prepare`] makes them of a message's text. With `deflate` they are deflated when the message shrinks
/// ([`attachment_shrinks`]): work for the bulk CPU lane, the look included. Its call id is its head's, and it may be overtaken when its head is a reply ([`Prepared::overtakable`]).
pub fn prepare_attached(message: Vec<u8>, deflate: bool) -> Result<Prepared, TransportError> {
    let (call_id, overtakable) = read_head(attach::head(&message)?);
    if message.len() > MAX_APPLICATION_MESSAGE_BYTES {
        return Err(TransportError::invalid("message size"));
    }
    let deflate = deflate && attachment_shrinks(&message);
    let records = if message.len() <= MAX_RECORD_PLAINTEXT_BYTES {
        vec![message]
    } else {
        (0..message.len().div_ceil(PART_BYTES)).map(|index| part(&message, index)).collect()
    };
    if !deflate {
        return Ok(Prepared { records, call_id, overtakable });
    }
    let records = records.iter().map(|record| pack_plaintext_fast(record, true)).collect::<Result<_, _>>().map_err(|_| TransportError::invalid("payload"))?;
    Ok(Prepared { records, call_id, overtakable })
}

/// A bulk record of a web page: a data record or an attached `head`, deflated as an attached message is. It keeps its place.
pub fn prepare_page(record: Vec<u8>, deflate: bool) -> Result<Prepared, TransportError> {
    let record =
        if deflate && attachment_shrinks(&record) { pack_plaintext_fast(&record, true).map_err(|_| TransportError::invalid("payload"))? } else { record };
    Ok(Prepared { records: vec![record], call_id: None, overtakable: false })
}

/// A message's call id, and whether it is a reply.
fn read_head(text: &str) -> (Option<u64>, bool) {
    let head = serde_json::from_str::<Head>(text).ok();
    let answer = head.as_ref().and_then(|head| head.id.as_ref()).filter(|id| !id.is_null());
    (call_id(answer), head.as_ref().is_some_and(|head| answer.is_some() && head.method.is_none()))
}

/// Binary part `index` of a large message's `bytes`.
fn part(bytes: &[u8], index: usize) -> Vec<u8> {
    let count = bytes.len().div_ceil(PART_BYTES) as u32;
    let data = &bytes[index * PART_BYTES..bytes.len().min((index + 1) * PART_BYTES)];
    let mut part = Vec::with_capacity(PART_HEADER_BYTES + data.len());
    part.push(PART_TAG);
    part.extend_from_slice(&(index as u32).to_be_bytes());
    part.extend_from_slice(&count.to_be_bytes());
    part.extend_from_slice(data);
    part
}

/// The record of one media frame on a binary-record session. Never deflated: the frame is ciphertext.
pub fn media_record(id: &str, frame: &[u8]) -> Vec<u8> {
    let mut record = Vec::with_capacity(2 + id.len() + frame.len());
    record.push(MEDIA_TAG);
    record.push(id.len() as u8);
    record.extend_from_slice(id.as_bytes());
    record.extend_from_slice(frame);
    record
}

/// A binary media record's stream id and frame; `None` for a record that is not one. A media record whose header is cut short or
/// whose id is not a media id (1 to 64 of `A-Za-z0-9_-`, as `signal::read_media` takes it) is refused.
pub fn read_media_record(plaintext: &[u8]) -> Result<Option<(&str, &[u8])>, TransportError> {
    let Some((&MEDIA_TAG, rest)) = plaintext.split_first() else { return Ok(None) };
    let refused = || TransportError::invalid("media record");
    let (&length, rest) = rest.split_first().ok_or_else(refused)?;
    let (id, frame) = rest.split_at_checked(length as usize).ok_or_else(refused)?;
    if !(1..=MAX_MEDIA_ID_BYTES).contains(&id.len()) || !id.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_') {
        return Err(TransportError::invalid("media id"));
    }
    Ok(Some((std::str::from_utf8(id).map_err(|_| refused())?, frame)))
}

/// The payloads to seal for one application message, given as its JSON text: the text itself
/// when it fits one record, otherwise its fragments under `id` (unique per session and
/// direction). Refuses BEFORE anything is sealed when the message exceeds the relay's frame
/// ceiling, so a refusal never consumes a sequence.
pub fn split_payload(text: &str, id: u64) -> Result<Vec<String>, TransportError> {
    let bytes = text.as_bytes();
    if bytes.len() <= MAX_RECORD_PLAINTEXT_BYTES {
        return Ok(vec![text.to_owned()]);
    }
    if bytes.len() > MAX_APPLICATION_MESSAGE_BYTES {
        return Err(TransportError::invalid("message size"));
    }
    if !(1..=MAX_SAFE_INTEGER).contains(&id) {
        return Err(TransportError::invalid("fragment id"));
    }
    Ok((0..bytes.len().div_ceil(FRAGMENT_BYTES)).map(|index| fragment(bytes, id, index)).collect())
}

/// Fragment `index` of a large message's `bytes` under `id`.
fn fragment(bytes: &[u8], id: u64, index: usize) -> String {
    let count = bytes.len().div_ceil(FRAGMENT_BYTES);
    let data = URL_NO_PAD.encode(&bytes[index * FRAGMENT_BYTES..bytes.len().min((index + 1) * FRAGMENT_BYTES)]);
    format!(r#"{{"type":"{FRAGMENT_TYPE}","id":{id},"index":{index},"count":{count},"data":"{data}"}}"#)
}

/// Process-wide accounting of large-message assembly in serialized bytes, and the largest message it assembles. Cloning shares it.
#[derive(Clone, Debug)]
pub struct AssemblyPool {
    inner: Arc<Mutex<(usize, usize)>>,
    largest: usize,
}

impl Default for AssemblyPool {
    fn default() -> Self {
        Self::new(ASSEMBLY_POOL_BYTES)
    }
}

impl AssemblyPool {
    /// A pool of `capacity` bytes for messages up to the relay's frame ceiling: what a receiver of the PC's replies assembles.
    pub fn new(capacity: usize) -> Self {
        Self { inner: Arc::new(Mutex::new((0, capacity))), largest: MAX_APPLICATION_MESSAGE_BYTES }
    }

    /// What the PC assembles of its phones' messages: none. A phone's message is delivered to a core, which closes the connection
    /// on a text frame over its `maxInboundFrameBytes` (256 KiB), so no conforming phone sends a larger one; its largest call, a
    /// `blob/put` chunk, is sized to fit that as base64 and crosses smaller still when attached. That fits one record (1 MiB), so a
    /// conforming phone sends nothing in pieces: a first piece is refused before anything is reserved, and no device, over
    /// however many connections, holds any of this pool. Every other device's largest message needs none of it.
    pub fn for_phones() -> Self {
        Self { inner: Arc::new(Mutex::new((0, 0))), largest: Limits::default().max_inbound_frame_bytes as usize }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, (usize, usize)> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn try_reserve(&self, bytes: usize) -> bool {
        let mut state = self.lock();
        if state.0 + bytes > state.1 {
            return false;
        }
        state.0 += bytes;
        true
    }

    pub fn release(&self, bytes: usize) {
        let mut state = self.lock();
        state.0 = state.0.saturating_sub(bytes);
    }

    pub fn used_bytes(&self) -> usize {
        self.lock().0
    }
}

/// What `accept` made of one opened payload.
#[derive(Debug, PartialEq, Eq)]
pub enum Assembly {
    /// A whole message: its JSON bytes, byte for byte as sent.
    Complete(Vec<u8>),
    /// A fragment was kept; more are coming.
    Partial,
    /// The first fragment of a large message found the pool full. Nothing was kept: the caller
    /// holds this payload and offers it again later, pulling no further record meanwhile.
    Wait,
}

struct Partial {
    id: u64,
    count: u64,
    next: u64,
    parts: Vec<Vec<u8>>,
    bytes: usize,
    /// When its reservation was made.
    began: u64,
    at: u64,
}

/// Turns the opened, in-order record payloads of ONE session back into application messages with
/// relay-equivalent serialized-bytes semantics (one large message at a time, reserved from the
/// pool at its first fragment, released on completion, failure or `close`).
pub struct MessageAssembler {
    pool: AssemblyPool,
    partial: Option<Partial>,
    reserved: usize,
    /// When the first piece of the next large message first found the pool full.
    waiting_since: Option<u64>,
    /// The session speaks binary records: parts instead of fragments, and one-record messages
    /// between them.
    binary: bool,
}

impl MessageAssembler {
    pub fn new(pool: AssemblyPool) -> Self {
        Self::with_format(pool, false)
    }

    /// The assembler of a session whose handshake settled (`binary`) or refused binary records.
    pub fn with_format(pool: AssemblyPool, binary: bool) -> Self {
        Self { pool, partial: None, reserved: 0, waiting_since: None, binary }
    }

    pub fn accept(&mut self, plaintext: &[u8], now: u64) -> Result<Assembly, TransportError> {
        if self.binary {
            // A whole message is handed on as it came: whoever reads it parses it, once. An attached one is handed on as the
            // JSON text it stands for.
            return match plaintext.first() {
                Some(&PART_TAG) => match self.accept_part(plaintext, now)? {
                    Assembly::Complete(message) if message.first() == Some(&ATTACHED_TAG) => attach::splice(&message).map(Assembly::Complete),
                    other => Ok(other),
                },
                Some(&ATTACHED_TAG) => attach::splice(plaintext).map(Assembly::Complete),
                _ => Ok(Assembly::Complete(plaintext.to_vec())),
            };
        }
        let value: Value = serde_json::from_slice(plaintext).map_err(|_| TransportError::invalid("payload"))?;
        let is_fragment = value.get("type").and_then(Value::as_str) == Some(FRAGMENT_TYPE);
        if !is_fragment {
            if self.partial.is_some() {
                return Err(TransportError::invalid("message interleaved with a fragmented one"));
            }
            return Ok(Assembly::Complete(plaintext.to_vec()));
        }
        let number = |key: &str, what: &str| {
            value.get(key).and_then(Value::as_u64).filter(|n| (1..=MAX_SAFE_INTEGER).contains(n)).ok_or_else(|| TransportError::invalid(what))
        };
        let id = number("id", "fragment id")?;
        let count = number("count", "fragment count")?;
        if count < 2 || count as usize > MAX_FRAGMENTS {
            return Err(TransportError::invalid("fragment count"));
        }
        let index = value.get("index").and_then(Value::as_u64).ok_or_else(|| TransportError::invalid("fragment index"))?;
        let data = value
            .get("data")
            .and_then(Value::as_str)
            .filter(|data| data.len() <= (FRAGMENT_BYTES * 4).div_ceil(3))
            .ok_or_else(|| TransportError::invalid("fragment data"))?;
        if !self.begin(id, count, index, FRAGMENT_BYTES, now)? {
            return Ok(Assembly::Wait);
        }
        let taken = base64_decode(data, "fragment data").and_then(|bytes| self.take(id, count, index, bytes, FRAGMENT_BYTES, now));
        self.settled(taken)
    }

    fn accept_part(&mut self, plaintext: &[u8], now: u64) -> Result<Assembly, TransportError> {
        if plaintext.len() < PART_HEADER_BYTES {
            return Err(TransportError::invalid("part header"));
        }
        let word = |at: usize| u64::from(u32::from_be_bytes(plaintext[at..at + 4].try_into().expect("4 bytes")));
        let (index, count) = (word(1), word(5));
        if count < 2 || count as usize > MAX_PARTS {
            return Err(TransportError::invalid("part count"));
        }
        if !self.begin(0, count, index, PART_BYTES, now)? {
            return Ok(Assembly::Wait);
        }
        let taken = self.take(0, count, index, plaintext[PART_HEADER_BYTES..].to_vec(), PART_BYTES, now);
        self.settled(taken)
    }

    /// Opens the large message a first piece starts, reserving its declared size: false when the
    /// pool is full (nothing kept). A count that only a message larger than the pool takes can mean is refused.
    fn begin(&mut self, id: u64, count: u64, index: u64, unit: usize, now: u64) -> Result<bool, TransportError> {
        if self.partial.is_some() {
            return Ok(true);
        }
        if index != 0 {
            return Err(TransportError::invalid("fragment order"));
        }
        // The smallest message of `count` pieces is one byte past `count - 1` whole ones.
        if (count as usize - 1) * unit >= self.pool.largest {
            return Err(TransportError::invalid("message size"));
        }
        let declared = count as usize * unit;
        if !self.pool.try_reserve(declared) {
            self.waiting_since.get_or_insert(now);
            return Ok(false);
        }
        self.waiting_since = None;
        self.reserved = declared;
        self.partial = Some(Partial { id, count, next: 0, parts: Vec::new(), bytes: 0, began: now, at: now });
        Ok(true)
    }

    fn settled(&mut self, taken: Result<Assembly, TransportError>) -> Result<Assembly, TransportError> {
        if taken.is_err() {
            self.close();
        }
        taken
    }

    fn take(&mut self, id: u64, count: u64, index: u64, bytes: Vec<u8>, unit: usize, now: u64) -> Result<Assembly, TransportError> {
        let partial = self.partial.as_mut().expect("partial set above");
        if partial.id != id || partial.count != count || index != partial.next {
            return Err(TransportError::invalid("fragment order"));
        }
        let last = partial.next == count - 1;
        // A last piece longer than the others would outgrow the reservation its count made.
        let fits = if last { !bytes.is_empty() && bytes.len() <= unit } else { bytes.len() == unit };
        if !fits {
            return Err(TransportError::invalid("fragment length"));
        }
        partial.bytes += bytes.len();
        partial.parts.push(bytes);
        partial.next += 1;
        partial.at = now;
        if !last {
            return Ok(Assembly::Partial);
        }
        let done = self.partial.take().expect("partial set above");
        if done.bytes <= MAX_RECORD_PLAINTEXT_BYTES {
            return Err(TransportError::invalid("fragmented message size"));
        }
        if done.bytes > MAX_APPLICATION_MESSAGE_BYTES {
            return Err(TransportError::invalid("message size"));
        }
        let whole = done.parts.concat();
        self.free();
        if !self.binary {
            serde_json::from_slice::<Value>(&whole).map_err(|_| TransportError::invalid("payload"))?;
        }
        Ok(Assembly::Complete(whole))
    }

    /// A large message got no piece for `ASSEMBLY_IDLE_MS`, arrives slower than `ASSEMBLY_FLOOR_BYTES_PER_SEC` once that much
    /// slack is spent, or its first piece has waited `ASSEMBLY_IDLE_MS` for pool space: end the session. The clocks are the
    /// message's own: a session kept without a carrier is no exception, and a resume does not restart them.
    pub fn stalled(&self, now: u64) -> bool {
        let Some(partial) = &self.partial else {
            return self.waiting_since.is_some_and(|since| now.saturating_sub(since) >= ASSEMBLY_IDLE_MS);
        };
        let earned = partial.bytes as u64 * 1_000 / ASSEMBLY_FLOOR_BYTES_PER_SEC;
        now.saturating_sub(partial.at) >= ASSEMBLY_IDLE_MS || now.saturating_sub(partial.began) >= ASSEMBLY_IDLE_MS + earned
    }

    /// Whether a large message is assembling or waiting for pool space: [`Self::stalled`] has a clock to watch.
    pub fn assembling(&self) -> bool {
        self.partial.is_some() || self.waiting_since.is_some()
    }

    /// The session ended: drop the partial message and free its reservation.
    pub fn close(&mut self) {
        self.partial = None;
        self.waiting_since = None;
        self.free();
    }

    fn free(&mut self) {
        self.pool.release(self.reserved);
        self.reserved = 0;
    }

    pub fn pending_bytes(&self) -> usize {
        self.partial.as_ref().map_or(0, |partial| partial.bytes)
    }

    pub fn reserved_bytes(&self) -> usize {
        self.reserved
    }
}
