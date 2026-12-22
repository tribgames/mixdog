//! Attached messages: the byte field of a range read, an attachment read and an upload crosses raw on a session that settled binary
//! records, and as the base64 of today on a pair where one end did not; a malformed attachment ends the session; the session's
//! `bulk-reads` line counts what crossed. Driven through a real `TransportSession` and the phone's real channel.

use std::sync::Arc;
use std::sync::Mutex;

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use futures::future::BoxFuture;
use mixdog_remote::clients::challenge_flags;
use mixdog_remote::e2ee::{
    Challenge, Channel, ClientHandshakeOptions, ControlLane, Sealed, ServerIdentity, Wire, accept_client_hello, create_client_handshake,
};
use mixdog_remote::media::{ByteSource, MediaSources, SourceFailure};
use mixdog_remote::transport::attach::{self, ATTACHED_TAG};
use mixdog_remote::transport::bulk::MAX_OPEN_CALLS;
use mixdog_remote::transport::consts::{BOX_HEADER_BYTES, GCM_TAG_BYTES};
use mixdog_remote::transport::control::ack_json;
use mixdog_remote::transport::coordinator::EndReason;
use mixdog_remote::transport::frame::{Message, decode_message, encode_control, encode_record};
use mixdog_remote::transport::receiver::Receiver;
use mixdog_remote::transport::session::{SessionEnv, TransportSession};
use mixdog_remote::transport::split::{Assembly, AssemblyPool, MessageAssembler, PART_TAG, RecordFormat, packs_off_runtime};
use mixdog_remote::webrtc::config::IceServer;
use serde_json::json;

/// The flags a PC before binary records offered (`challenge_flags` of 1.5.5).
const OLD_PC_FLAGS: [&str; 4] = ["mediaE2ee", "binaryFrames", "deflate", "transportWebrtc"];
const CHUNK: usize = 2 * 1024 * 1024;

struct NoSources;

#[async_trait]
impl MediaSources for NoSources {
    async fn gallery(&self, _: &str, _: &str) -> Result<Option<Box<dyn ByteSource>>, SourceFailure> {
        Ok(None)
    }

    async fn download(&self, _: &str, _: &str) -> Option<Box<dyn ByteSource>> {
        None
    }
}

#[derive(Default)]
struct Seen {
    relay: Vec<Vec<u8>>,
    delivered: Vec<String>,
    ended: Vec<String>,
    /// Turns a task beside the session took so far.
    beats: usize,
}

struct Env(Arc<Mutex<Seen>>, tokio::sync::watch::Sender<()>);

impl SessionEnv for Env {
    fn relay_write(&self, _: &str, message: Vec<u8>) -> BoxFuture<'static, bool> {
        self.0.lock().unwrap().relay.push(message);
        self.1.send_replace(());
        Box::pin(async { true })
    }

    fn deliver(&self, _: &str, text: String) -> BoxFuture<'static, ()> {
        self.0.lock().unwrap().delivered.push(text);
        self.1.send_replace(());
        Box::pin(async {})
    }

    fn ended(&self, _: &str, reason: &str) {
        self.0.lock().unwrap().ended.push(reason.to_owned());
        self.1.send_replace(());
    }

    fn resolve_ice(&self) -> BoxFuture<'static, Vec<IceServer>> {
        Box::pin(async { Vec::new() })
    }

    fn ice_in_hand(&self) -> Option<Vec<IceServer>> {
        Some(Vec::new())
    }

    fn live(&self, _: &str) {}

    fn background(&self, _: &str) {}

    fn media_sources(&self) -> Arc<dyn MediaSources> {
        Arc::new(NoSources)
    }

    fn pack_lane(&self) -> mixdog_rt::CpuBulk {
        mixdog_rt::testing::tokens().cpu_bulk
    }
}

/// A confirmed transport session between a PC offering `flags` and a phone that does (`binary_records`) or does not speak binary
/// records, seen from the phone's side.
struct Pair {
    session: Arc<TransportSession>,
    phone: Channel,
    seen: Arc<Mutex<Seen>>,
    changes: tokio::sync::watch::Receiver<()>,
    receiver: Receiver,
    taken: usize,
    binary: bool,
    /// The phone confirmed the handshake: it acknowledges what it reads from then on.
    confirmed: bool,
    /// The packed size of each record opened so far, as it was sealed (before the phone inflated it).
    packed: Vec<usize>,
}

impl Pair {
    async fn open(flags: &[&str], binary_records: bool) -> Self {
        let identity = ServerIdentity::generate();
        let challenge = Challenge::create(flags);
        let options = ClientHandshakeOptions { transport: true, binary_records, ..Default::default() };
        let (hello, phone) = create_client_handshake(&identity.pairing(), &challenge, options).expect("the phone's hello");
        let pc = accept_client_hello(&identity, &challenge, &hello).expect("the PC accepts the hello");
        let binary = pc.binary_records();
        let ready = json!({ "type": "e2ee-ready", "version": 1, "transcript": pc.handshake_confirmation() });
        mixdog_rt::testing::tokens();
        let seen = Arc::new(Mutex::new(Seen::default()));
        let (changed, changes) = tokio::sync::watch::channel(());
        let session = TransportSession::open(Arc::new(Env(seen.clone(), changed)), "client-1", "cred-1".to_owned(), challenge.challenge(), pc);
        session.send(&ready.to_string(), false).await.expect("e2ee-ready is sealed");
        let mut pair = Pair { session, phone, seen, changes, receiver: Receiver::new(), taken: 0, binary, confirmed: false, packed: Vec::new() };
        let first = pair.next_records(1).await;
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&first[0]).unwrap(), ready);
        pair.phone.confirm_handshake(&ready).expect("the phone confirms the handshake");
        pair.confirmed = true;
        pair
    }

    /// The next `count` application records the PC wrote, opened (unpacked) by the phone, which acknowledges them so the PC's
    /// window stays open.
    async fn next_records(&mut self, count: usize) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        while out.len() < count {
            let relay = self.seen.lock().unwrap().relay.clone();
            for raw in &relay[self.taken..] {
                if let Message::Record(record) = decode_message(raw).expect("a conforming message") {
                    self.receiver.accept(&record, 0);
                }
            }
            self.taken = relay.len();
            let mut through = None;
            while let Some((sequence, box_bytes)) = self.receiver.next().map(|(s, b)| (s, b.to_vec())) {
                self.packed.push(box_bytes.len() - BOX_HEADER_BYTES - GCM_TAG_BYTES);
                out.push(self.phone.open(Wire::Binary(&box_bytes)).expect("the box opens"));
                self.receiver.commit(sequence, 0).unwrap();
                through = Some(sequence);
            }
            if let Some(through) = through.filter(|_| self.confirmed) {
                let ack = self.phone.seal_control(ack_json(through, &[]).as_bytes(), &ControlLane::Relay).expect("an ack");
                self.session.receive_relay(&encode_control(&ack).unwrap());
            }
            if out.len() < count {
                self.changes.changed().await.unwrap();
            }
        }
        out
    }

    /// The next whole message the PC wrote, as the phone's assembler of this session reads it, with the records it came in.
    async fn next_message(&mut self) -> (Vec<Vec<u8>>, Vec<u8>) {
        let mut assembler = MessageAssembler::with_format(AssemblyPool::default(), self.binary);
        let mut records = Vec::new();
        loop {
            for record in self.next_records(1).await {
                let taken = assembler.accept(&record, 0).expect("the phone takes the record");
                records.push(record);
                if let Assembly::Complete(text) = taken {
                    return (records, text);
                }
            }
        }
    }

    /// One message of the phone, sealed as its session packs it (`packed`: already packed, as an attached message is).
    fn phone_sends(&mut self, plaintext: &[u8], packed: bool) {
        let sealed = if packed { self.phone.seal_packed(plaintext, true) } else { self.phone.seal(plaintext, true) };
        let Sealed::Binary(boxed) = sealed.expect("sealed") else { panic!("a binary box") };
        for message in encode_record(&boxed).unwrap() {
            self.session.receive_relay(&message);
        }
    }

    async fn delivered(&mut self, count: usize) -> Vec<String> {
        self.changes.wait_for(|_| self.seen.lock().unwrap().delivered.len() >= count).await.unwrap();
        self.seen.lock().unwrap().delivered.clone()
    }
}

/// The phone's whole message from its opened records: the record itself, or its parts' bytes joined.
fn whole(records: &[Vec<u8>]) -> Vec<u8> {
    match records {
        [one] => one.clone(),
        parts => parts.iter().flat_map(|part| part[9..].to_vec()).collect(),
    }
}

/// The calls whose replies carry bytes, with the reply the core gives them: `field` of `result` holds `bytes` as base64.
fn calls(bytes: &[u8]) -> Vec<(serde_json::Value, String)> {
    let data = STANDARD.encode(bytes);
    vec![
        (
            json!({ "id": 11, "method": "transfer/readRange", "params": { "transferId": "t1", "offset": 0, "length": bytes.len(), "version": "v1" } }),
            json!({ "id": 11, "result": { "transferId": "t1", "offset": 0, "length": bytes.len(), "eof": false, "version": "v1", "data": data } }).to_string(),
        ),
        (
            json!({ "id": 12, "method": "projectFs/previewRange", "params": { "root": "/p", "rel": "a.png", "offset": 0, "length": bytes.len() } }),
            json!({ "id": 12, "result": { "data": data, "mime": "image/png", "offset": 0, "mtimeMs": 1.5, "size": 9_000_000 } }).to_string(),
        ),
        (
            json!({ "id": 13, "method": "visualize/command", "params": { "action": "paneRange", "input": { "sessionId": "s", "tabId": "t", "rel": "v.mp4", "offset": 0, "length": bytes.len() } } }),
            json!({ "id": 13, "result": { "data": data, "mime": "video/mp4", "offset": 0, "mtimeMs": 2, "size": 9_000_000 } }).to_string(),
        ),
        (
            json!({ "id": 14, "method": "blob/read", "params": { "digest": format!("sha256:{}", "a".repeat(64)), "offset": 0, "length": bytes.len() } }),
            json!({ "id": 14, "result": { "bytesB64": data } }).to_string(),
        ),
    ]
}

fn random_bytes(length: usize) -> Vec<u8> {
    let mut out = vec![0u8; length];
    rand::fill(&mut out[..]);
    out
}

/// Bytes deflate shrinks, so a record that was deflated is seen to be.
fn compressible_bytes(length: usize) -> Vec<u8> {
    (0..length).map(|i| (i % 7) as u8).collect()
}

/// Every pair of versions: the new PC and a new phone, the new PC and an old phone, an old PC and a new phone.
fn pairs() -> [(&'static str, Vec<&'static str>, bool); 3] {
    [
        ("the new pair", challenge_flags(true, true, true), true),
        ("a new PC with an old phone", challenge_flags(true, true, true), false),
        ("an old PC with a new phone", OLD_PC_FLAGS.to_vec(), true),
    ]
}

/// Each converted reply crosses raw on a binary-record session: an attached message whose bytes are the range's own and whose head is
/// the reply with the field emptied, deflated only when those bytes shrink; on a mixed pair it is the reply of today, base64 and all,
/// deflated. Either way the phone reads the same reply, and the session's `bulk-reads` line counts the bytes it carried. Whether a
/// record was deflated is read from the size it was sealed at, which the phone's opening (it inflates) hides.
#[tokio::test(flavor = "multi_thread")]
async fn each_reply_that_carries_bytes_crosses_raw_on_a_binary_record_session_and_as_today_on_a_mixed_pair() {
    for (name, flags, binary_phone) in pairs() {
        for (bytes, shrinks) in [(compressible_bytes(5), false), (compressible_bytes(CHUNK), true), (random_bytes(CHUNK), false)] {
            let size = bytes.len();
            let mut pair = Pair::open(&flags, binary_phone).await;
            assert_eq!(pair.binary, name == "the new pair", "{name}");
            let mut counted = 0;
            for (index, (call, reply)) in calls(&bytes).into_iter().enumerate() {
                pair.phone_sends(call.to_string().as_bytes(), false);
                let delivered = pair.delivered(index + 1).await;
                assert_eq!(delivered.last(), Some(&call.to_string()), "{name}: the call reaches the core as sent");
                pair.session.send(&reply, false).await.expect("the reply is sealed");
                let (records, read) = pair.next_message().await;
                assert_eq!(read, reply.as_bytes(), "{name}, {size} B: the phone reads the reply the core gave");
                let packed = &pair.packed[pair.packed.len() - records.len()..];
                let message = whole(&records);
                let crossed = if pair.binary {
                    assert!(
                        records.iter().all(|record| record[0] == ATTACHED_TAG || record[0] == PART_TAG),
                        "{name}: every record is the attached message or a part of it"
                    );
                    let opened: Vec<usize> = records.iter().map(Vec::len).collect();
                    if shrinks {
                        // In all: a last part under 512 bytes stays as it is.
                        assert!(packed.iter().sum::<usize>() * 10 < opened.iter().sum::<usize>(), "{name}: sealed deflated: {packed:?}");
                    } else {
                        assert_eq!(packed, opened, "{name}, {size} B: sealed as they are");
                    }
                    assert_eq!(message[0], ATTACHED_TAG, "{name}: an attached message");
                    assert_eq!(&message[message.len() - size..], &bytes[..], "{name}: the bytes cross as they are");
                    let head = attach::head(&message).expect("a head");
                    assert!(head.len() < 300 && head.contains(r#":"""#), "{name}: the head holds the field emptied: {head}");
                    message.len()
                } else {
                    assert!(records.iter().all(|record| record[0] != ATTACHED_TAG), "{name}: no attached message");
                    if size == CHUNK {
                        let fragment: serde_json::Value = serde_json::from_slice(&records[0]).expect("a fragment of today");
                        assert_eq!(fragment["type"], "transport-fragment");
                        assert!(
                            records.iter().zip(packed).all(|(record, packed)| *packed < record.len()),
                            "{name}: the fragments of the same bytes were sealed deflated"
                        );
                    }
                    reply.len()
                };
                // `blob/read` is not one of the range reads the line counts.
                if call["method"] != "blob/read" {
                    counted += crossed;
                }
            }
            let summary = pair.session.bulk_summary().expect("range reads were answered");
            let bytes_counted: usize = summary
                .split_whitespace()
                .skip(1)
                .map(|tally| tally.split("bytes:").nth(1).unwrap().split(',').next().unwrap().parse::<usize>().unwrap())
                .sum();
            assert_eq!(bytes_counted, counted, "{name}, {size} B: {summary}");
            pair.session.close(EndReason::SessionEnded);
        }
    }
}

/// The phone's `blob/put` crosses raw as an attached message on a binary-record session and reaches the core as the very text an
/// old phone sends; on a mixed pair the phone sends that text itself.
#[tokio::test(flavor = "multi_thread")]
async fn an_upload_crosses_raw_on_a_binary_record_session_and_reaches_the_core_as_the_text_of_today() {
    for (name, flags, binary_phone) in pairs() {
        let mut pair = Pair::open(&flags, binary_phone).await;
        let bytes = random_bytes(190_000);
        let text = json!({ "id": 21, "method": "blob/put", "params": { "digest": format!("sha256:{}", "b".repeat(64)), "offset": 0, "bytesB64": STANDARD.encode(&bytes) } })
            .to_string();
        if pair.binary {
            let message = attach::lift(&text, "params", "bytesB64").expect("an attached upload");
            assert_eq!(&message[message.len() - bytes.len()..], &bytes[..]);
            pair.phone_sends(&message, true);
        } else {
            pair.phone_sends(text.as_bytes(), false);
        }
        assert_eq!(pair.delivered(1).await, [text], "{name}");
        assert!(pair.seen.lock().unwrap().ended.is_empty(), "{name}");
        pair.session.close(EndReason::SessionEnded);
    }
}

/// What a session keeps of the phone's byte-range calls is bounded, and only for calls the core answers. A call whose id is not a
/// string or an integer, or whose message is otherwise no request (a malformed `trace`), is read by the core as a notification and
/// answered never: however many of them come, none takes a place, so an earlier call's reply still crosses attached. Past
/// `MAX_OPEN_CALLS` calls still open the oldest is forgotten: its reply crosses as the text it is and is not counted, while the
/// newest one's crosses attached.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_keeps_a_bounded_number_of_open_calls_and_only_those_the_core_answers() {
    let call = |id: serde_json::Value| json!({ "id": id, "method": "transfer/readRange", "params": { "transferId": "t1", "offset": 0, "length": 5, "version": "v1" } });
    let mut pair = Pair::open(&challenge_flags(true, true, true), true).await;
    let mut calls = vec![call(json!(0))];
    for n in 0..2 * MAX_OPEN_CALLS {
        calls.push(match n % 6 {
            0 => call(json!(n as f64 + 0.5)),
            1 => call(json!(u64::MAX - n as u64)),
            2 => call(json!({ "n": n })),
            3 => call(json!([n])),
            4 => call(json!(n % 2 == 0)),
            _ => {
                let mut message = call(json!(1_000 + n));
                message["trace"] = json!(n);
                message
            }
        });
    }
    for message in &calls {
        pair.phone_sends(message.to_string().as_bytes(), false);
    }
    pair.delivered(calls.len()).await;
    assert!(crosses_attached(&mut pair, 0).await, "calls the core never answers took no place");

    let more: Vec<_> = (100..=100 + MAX_OPEN_CALLS).map(|id| call(json!(id))).collect();
    for message in &more {
        pair.phone_sends(message.to_string().as_bytes(), false);
    }
    pair.delivered(calls.len() + more.len()).await;
    assert!(!crosses_attached(&mut pair, 100).await, "the oldest of more than {MAX_OPEN_CALLS} open calls was forgotten");
    assert!(crosses_attached(&mut pair, 100 + MAX_OPEN_CALLS).await, "the newest is still kept");
    let summary = pair.session.bulk_summary().expect("range reads were answered");
    assert!(summary.contains("transfer/readRange=calls:2,"), "{summary}");
    pair.session.close(EndReason::SessionEnded);
}

/// The core answers the range read `id` with five bytes; whether the reply reached the phone as an attached message.
async fn crosses_attached(pair: &mut Pair, id: usize) -> bool {
    let data = STANDARD.encode(compressible_bytes(5));
    let reply = json!({ "id": id, "result": { "transferId": "t1", "offset": 0, "eof": false, "version": "v1", "data": data } }).to_string();
    pair.session.send(&reply, false).await.expect("the reply is sealed");
    let (records, read) = pair.next_message().await;
    assert_eq!(read, reply.as_bytes(), "the phone reads the reply the core gave");
    records.iter().any(|record| record[0] == ATTACHED_TAG)
}

/// An attached message that is not one ends the session before anything reaches the core, as a malformed part does.
#[tokio::test(flavor = "multi_thread")]
async fn a_malformed_attachment_from_the_phone_ends_the_session() {
    let good = attach::lift(r#"{"id":1,"method":"blob/put","params":{"bytesB64":"AQID"}}"#, "params", "bytesB64").expect("attached");
    for (what, message) in malformed(&good) {
        let mut pair = Pair::open(&challenge_flags(true, true, true), true).await;
        pair.phone_sends(&message, true);
        pair.changes.wait_for(|_| !pair.seen.lock().unwrap().ended.is_empty()).await.unwrap();
        assert!(pair.seen.lock().unwrap().delivered.is_empty(), "{what}: nothing reached the core");
        assert_eq!(pair.seen.lock().unwrap().ended, ["protocol-error"], "{what}");
    }
}

/// Attached messages a conforming end never writes, each made from `good` (`ATTACHED_TAG | 15 | params.bytesB64 | u32 | head |
/// bytes`).
fn malformed(good: &[u8]) -> Vec<(&'static str, Vec<u8>)> {
    let head_at = 2 + 15 + 4;
    let head_length = u32::from_be_bytes(good[17..21].try_into().unwrap()) as usize;
    let with_head = |head: &str| {
        let mut out = good[..17].to_vec();
        out.extend_from_slice(&(head.len() as u32).to_be_bytes());
        out.extend_from_slice(head.as_bytes());
        out.extend_from_slice(&good[head_at + head_length..]);
        out
    };
    let with_path = |path: &[u8]| {
        let mut out = vec![ATTACHED_TAG, path.len() as u8];
        out.extend_from_slice(path);
        out.extend_from_slice(&good[17..]);
        out
    };
    vec![
        ("a header cut short", good[..10].to_vec()),
        ("no bytes", good[..head_at + head_length].to_vec()),
        ("a head longer than the message", {
            let mut out = good.to_vec();
            out[17..21].copy_from_slice(&(good.len() as u32).to_be_bytes());
            out
        }),
        ("a path with no dot", with_path(b"paramsbytesB64")),
        ("a path with two dots", with_path(b"params.bytes.B64")),
        ("a path that is not a name", with_path(b"params.bytes-b64")),
        ("a path over 64 bytes", with_path(format!("params.{}", "b".repeat(60)).as_bytes())),
        ("a head that is not JSON", with_head(r#"{"id":1,"params":{"bytesB64":""}"#)),
        ("a head that is not UTF-8", {
            let mut out = good.to_vec();
            out[head_at + 2] = 0xff;
            out
        }),
        ("a field that is not empty", with_head(r#"{"id":1,"method":"blob/put","params":{"bytesB64":"AA"}}"#)),
        ("a field that is absent", with_head(r#"{"id":1,"method":"blob/put","params":{"other":""}}"#)),
        ("a field named twice", with_head(r#"{"id":1,"method":"blob/put","params":{"bytesB64":"","bytesB64":""}}"#)),
        ("a member named twice", with_head(r#"{"id":1,"method":"blob/put","params":{"bytesB64":""},"params":{"bytesB64":""}}"#)),
        ("a field written with an escape", with_head(r#"{"id":1,"method":"blob/put","params":{"bytesB64":"\u0041"}}"#)),
        ("a head with data after its object", with_head(r#"{"id":1,"method":"blob/put","params":{"bytesB64":""}} {}"#)),
        ("a member that is not an object", with_head(r#"{"id":1,"method":"blob/put","params":""}"#)),
    ]
}

/// A reply keeps its place unless its call is one of the byte-range reads, which declare that their reply settles nothing but
/// their call: a `process/outputDelta` sent behind a large `transfer/readRange` reply reaches the phone first, and one sent behind
/// a large `terminal/attach` reply (a relay caller's replay cut, which that output continues) or behind the reply of a method the
/// PC does not know reaches it after.
#[tokio::test(flavor = "multi_thread")]
async fn a_reply_is_overtaken_only_when_its_call_is_a_byte_range_read() {
    let data = STANDARD.encode(random_bytes(6 * 1024 * 1024));
    let delta = json!({ "method": "process/outputDelta", "params": { "tabId": "t1", "delta": "$ " } }).to_string();
    for (call, reply, overtaken) in [
        (
            json!({ "id": 11, "method": "transfer/readRange", "params": { "transferId": "t1", "offset": 0, "length": 1, "version": "v1" } }),
            json!({ "id": 11, "result": { "transferId": "t1", "offset": 0, "eof": false, "version": "v1", "data": data } }),
            true,
        ),
        (
            json!({ "id": 12, "method": "terminal/attach", "params": { "tabId": "t1" } }),
            json!({ "id": 12, "result": { "tabId": "t1", "replay": data, "replayCut": { "stream": 3, "offset": 40 } } }),
            false,
        ),
        (json!({ "id": 13, "method": "future/read", "params": {} }), json!({ "id": 13, "result": { "data": data } }), false),
    ] {
        let mut pair = Pair::open(&challenge_flags(true, true, true), true).await;
        pair.phone_sends(call.to_string().as_bytes(), false);
        pair.delivered(1).await;
        let reply = reply.to_string();
        let sent = pair.session.send(&reply, false);
        let behind = pair.session.send(&delta, false);
        let mut assembler = MessageAssembler::with_format(AssemblyPool::default(), true);
        let mut read = Vec::new();
        while read.len() < 2 {
            for record in pair.next_records(1).await {
                if let Assembly::Complete(text) = assembler.accept(&record, 0).expect("the phone takes the record") {
                    read.push(String::from_utf8(text).expect("text"));
                }
            }
        }
        sent.await.expect("the reply is sealed");
        behind.await.expect("the delta is sealed");
        let expected = if overtaken { [delta.clone(), reply] } else { [reply, delta.clone()] };
        assert!(read == expected, "{}: the delta {} the reply", call["method"], if overtaken { "overtakes" } else { "keeps behind" });
        pair.session.close(EndReason::SessionEnded);
    }
}

/// A large reply the PC does not attach is packed (deflated, split) on the bulk CPU lane, never on the runtime, and the message sent
/// after it still follows it. The runtime has one thread and the bulk CPU lane is held full: while it is held
/// the runtime runs another task freely and not one record of the reply (or of the message behind it) is written, which work done
/// on the runtime would have done within its first turns; once the lane is free both arrive, in order.
#[test]
fn a_large_reply_is_packed_on_the_blocking_pool_and_keeps_its_place() {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime");
    runtime.block_on(async {
        for binary_phone in [true, false] {
            let mut pair = Pair::open(&challenge_flags(true, true, true), binary_phone).await;
            let reply = json!({ "id": 3, "result": { "text": "x".repeat(4 * 1024 * 1024) } }).to_string();
            let delta = r#"{"method":"thread/delta","params":{}}"#;
            assert!(packs_off_runtime(reply.len(), RecordFormat { deflate: true, binary: pair.binary }), "the reply is deflated");
            let held = mixdog_rt::testing::hold_full(mixdog_rt::LaneKind::CpuBulk);
            let seen = pair.seen.clone();
            let beating = tokio::spawn(async move {
                loop {
                    seen.lock().unwrap().beats += 1;
                    tokio::task::yield_now().await;
                }
            });
            let records = |pair: &Pair| pair.seen.lock().unwrap().relay.iter().filter(|raw| matches!(decode_message(raw), Ok(Message::Record(_)))).count();
            let written = records(&pair);
            let sent = pair.session.send(&reply, false);
            let behind = pair.session.send(delta, false);
            held.met_by_a_submit().await;
            let beats = pair.seen.lock().unwrap().beats;
            while pair.seen.lock().unwrap().beats < beats + 1_000 {
                tokio::task::yield_now().await;
            }
            assert_eq!(records(&pair), written, "binary {binary_phone}: nothing was packed on the runtime");
            drop(held);
            let mut assembler = MessageAssembler::with_format(AssemblyPool::default(), pair.binary);
            let mut read = Vec::new();
            while read.len() < 2 {
                for record in pair.next_records(1).await {
                    if let Assembly::Complete(text) = assembler.accept(&record, 0).expect("the phone takes the record") {
                        read.push(String::from_utf8(text).expect("text"));
                    }
                }
            }
            assert!(read == [reply.clone(), delta.to_owned()], "binary {binary_phone}: the message sent after the reply follows it");
            sent.await.expect("the reply is sealed");
            behind.await.expect("the delta is sealed");
            beating.abort();
            pair.session.close(EndReason::SessionEnded);
        }
    });
}

/// An attached reply is sampled and deflated on the bulk CPU lane, and no message sent after it waits for that: with the reply at
/// the lane, held full, the delta sent behind it reaches the phone, and the reply once the lane is free. The runtime has one
/// thread: a lane is held full only for the jobs of the thread that holds it.
#[tokio::test]
async fn a_message_sent_after_an_attached_reply_does_not_wait_for_its_packing() {
    let mut pair = Pair::open(&challenge_flags(true, true, true), true).await;
    let (call, reply) = calls(&compressible_bytes(CHUNK)).swap_remove(0);
    let delta = r#"{"method":"thread/delta","params":{}}"#;
    pair.phone_sends(call.to_string().as_bytes(), false);
    pair.delivered(1).await;
    let held = mixdog_rt::testing::hold_full(mixdog_rt::LaneKind::CpuBulk);
    let sent = pair.session.send(&reply, false);
    held.met_by_a_submit().await;
    pair.session.send(delta, false).await.expect("the delta is sealed");
    assert_eq!(pair.next_message().await.1, delta.as_bytes());
    drop(held);
    assert_eq!(pair.next_message().await.1, reply.as_bytes());
    sent.await.expect("the reply is sealed");
    pair.session.close(EndReason::SessionEnded);
}

/// The PC assembles nothing of a phone's messages: the largest a conforming phone sends is what its core takes (a `blob/put` of
/// `maxBlobPutChunkBytes`, inside `maxInboundFrameBytes`), and that fits one record. So the first part of a 64 MiB message
/// (`0x02 | u32 0 | u32 256 | 256 KiB`) ends its session at once with nothing reserved, and so does the same from a second
/// connection of the same credential (`cred-1`, as every pair here); the parts that follow are taken by no one. The largest upload
/// a phone sends, attached or as text, is delivered on a third connection all the while.
#[tokio::test(flavor = "multi_thread")]
async fn the_pc_refuses_a_phone_message_in_parts_and_delivers_the_largest_a_phone_sends() {
    use mixdog_app_protocol::limits::Limits;
    use mixdog_remote::transport::consts::MAX_RECORD_PLAINTEXT_BYTES;
    let limits = Limits::default();
    assert!(limits.max_inbound_frame_bytes as usize <= MAX_RECORD_PLAINTEXT_BYTES, "a phone's largest message fits one record");
    let part = |index: u32| [&[PART_TAG][..], &index.to_be_bytes(), &256u32.to_be_bytes(), &vec![b'x'; 256 * 1024]].concat();
    let flags = challenge_flags(true, true, true);
    let mut first = Pair::open(&flags, true).await;
    let mut second = Pair::open(&flags, true).await;
    let mut other = Pair::open(&flags, true).await;
    for pair in [&mut first, &mut second] {
        pair.phone_sends(&part(0), true);
        pair.changes.wait_for(|_| !pair.seen.lock().unwrap().ended.is_empty()).await.unwrap();
        pair.phone_sends(&part(1), true);
        assert_eq!(pair.seen.lock().unwrap().ended, ["protocol-error"]);
        assert!(pair.seen.lock().unwrap().delivered.is_empty(), "nothing of it reached the core");
    }
    let bytes = random_bytes(limits.max_blob_put_chunk_bytes as usize);
    let upload = json!({ "id": 21, "method": "blob/put", "params": { "digest": format!("sha256:{}", "d".repeat(64)), "offset": 0, "bytesB64": STANDARD.encode(&bytes) } })
        .to_string();
    assert!(upload.len() <= limits.max_inbound_frame_bytes as usize, "the largest upload is one frame the core takes");
    other.phone_sends(&attach::lift(&upload, "params", "bytesB64").expect("attached"), true);
    other.phone_sends(upload.as_bytes(), false);
    assert_eq!(other.delivered(2).await, [upload.clone(), upload]);
    assert!(other.seen.lock().unwrap().ended.is_empty());
    other.session.close(EndReason::SessionEnded);
}

/// The fastest of three runs of `work`, in milliseconds, and its result.
fn timed<T>(mut work: impl FnMut() -> T) -> (f64, T) {
    let mut best = f64::MAX;
    let mut result = None;
    for _ in 0..3 {
        let start = std::time::Instant::now();
        let value = work();
        best = best.min(start.elapsed().as_secs_f64() * 1000.0);
        result = Some(value);
    }
    (best, result.expect("ran"))
}

/// Carrier bytes of `records` once sealed by `channel` and framed.
fn wire_bytes(channel: &mut Channel, records: &[Vec<u8>]) -> usize {
    records
        .iter()
        .map(|record| {
            let Sealed::Binary(boxed) = channel.seal_packed(record, true).expect("sealed") else { panic!("a binary box") };
            encode_record(&boxed).expect("framed").iter().map(Vec::len).sum::<usize>()
        })
        .sum()
}

/// What a 2 MiB range costs the transport, as the base64 parts of before and as an attached message: wire bytes, and the PC's
/// milliseconds to make the records of a reply (`prepare`, or `lift` and `prepare_attached`) and to read an upload's (unpack and
/// reassemble, the splice included). The core's own base64 of the bytes is the same either way and not counted. A measurement:
/// run by name with `--run-ignored only`; it prints and asserts only round trips.
#[test]
#[ignore = "a measurement that prints timings"]
fn what_a_two_mebibyte_range_costs_as_base64_parts_and_as_an_attached_message() {
    use mixdog_remote::e2ee::{MAX_PLAINTEXT_BYTES, unpack_plaintext};
    use mixdog_remote::transport::split::{RecordFormat, prepare, prepare_attached};
    let identity = ServerIdentity::generate();
    let challenge = Challenge::create(&challenge_flags(true, true, true));
    let options = ClientHandshakeOptions { transport: true, binary_records: true, ..Default::default() };
    let (hello, mut phone) = create_client_handshake(&identity.pairing(), &challenge, options).expect("the phone's hello");
    let mut pc = accept_client_hello(&identity, &challenge, &hello).expect("accepted");
    phone.confirm_handshake(&json!({ "type": "e2ee-ready", "version": 1, "transcript": pc.handshake_confirmation() })).expect("confirmed");
    let format = RecordFormat { deflate: true, binary: true };
    let bytes = random_bytes(CHUNK);
    let data = STANDARD.encode(&bytes);
    let reply = json!({ "id": 4, "result": { "data": data, "mime": "application/octet-stream", "offset": 0, "mtimeMs": 1, "size": CHUNK } }).to_string();
    let upload =
        json!({ "id": 5, "method": "blob/put", "params": { "digest": format!("sha256:{}", "c".repeat(64)), "offset": 0, "bytesB64": data } }).to_string();
    let read = |records: &[Vec<u8>]| {
        let mut assembler = MessageAssembler::with_format(AssemblyPool::default(), true);
        let mut out = None;
        for record in records {
            if let Assembly::Complete(text) = assembler.accept(&unpack_plaintext(record, MAX_PLAINTEXT_BYTES).expect("unpacked"), 0).expect("taken") {
                out = Some(text);
            }
        }
        out.expect("whole")
    };
    for (name, text, member, field) in [("PC -> phone (reply)", &reply, "result", "data"), ("phone -> PC (upload)", &upload, "params", "bytesB64")] {
        let (base64_ms, base64_records) = timed(|| prepare(text, format, 1).expect("prepared").records);
        let (attached_ms, attached_records) = timed(|| prepare_attached(attach::lift(text, member, field).expect("lifted"), false).expect("prepared").records);
        let (base64_read_ms, base64_text) = timed(|| read(&base64_records));
        let (attached_read_ms, attached_text) = timed(|| read(&attached_records));
        assert_eq!((base64_text.as_slice(), attached_text.as_slice()), (text.as_bytes(), text.as_bytes()));
        let (base64_wire, attached_wire) = (wire_bytes(&mut pc, &base64_records), wire_bytes(&mut pc, &attached_records));
        eprintln!(
            "{name}: base64 parts {base64_wire} B, make {base64_ms:.1} ms, read {base64_read_ms:.1} ms; attached {attached_wire} B, make {attached_ms:.1} ms, read {attached_read_ms:.1} ms"
        );
    }
}

/// The format both ends write, byte for byte (`renderer/remote-transport-binary-records.test.mjs` holds the same vector): the reply
/// `{"id":1,"result":{"data":"AQID"}}` with its bytes attached.
#[test]
fn the_attached_message_is_the_same_bytes_on_both_ends() {
    let text = r#"{"id":1,"result":{"data":"AQID"}}"#;
    let head = r#"{"id":1,"result":{"data":""}}"#;
    let vector = [&[ATTACHED_TAG, 11][..], b"result.data", &(head.len() as u32).to_be_bytes(), head.as_bytes(), &[1, 2, 3]].concat();
    assert_eq!(attach::lift(text, "result", "data").as_deref(), Some(&vector[..]));
    assert_eq!(attach::head(&vector).unwrap(), head);
    assert_eq!(attach::splice(&vector).unwrap(), text.as_bytes());
    // Nothing to attach: an empty string, another type, a string with escapes or not base64, a field elsewhere.
    for text in [
        r#"{"id":1,"result":{"data":""}}"#,
        r#"{"id":1,"result":{"data":null}}"#,
        r#"{"id":1,"result":{"data":"AQ\/D"}}"#,
        r#"{"id":1,"result":{"data":"not base64!"}}"#,
        r#"{"id":1,"result":{"other":"AQID"}}"#,
        r#"{"id":1,"error":{"code":-1,"message":"m"}}"#,
    ] {
        assert_eq!(attach::lift(text, "result", "data"), None, "{text}");
    }
}
