//! Binary records (`binaryRecords`): what the handshake settles for each pair of versions, and what a 2 MiB chunk of
//! incompressible bytes costs on the wire with and without them, sealed by the real E2EE channels.

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use mixdog_app_protocol::limits::Limits;
use mixdog_remote::clients::challenge_flags;
use mixdog_remote::e2ee::{
    Challenge, Channel, ClientHandshakeOptions, E2eeError, MAX_PLAINTEXT_BYTES, Sealed, ServerIdentity, Wire, accept_client_hello, create_client_handshake,
    unpack_plaintext,
};
use mixdog_remote::transport::attach::{self, ByteReplies};
use mixdog_remote::transport::bulk::Call;
use mixdog_remote::transport::consts::{ASSEMBLY_FLOOR_BYTES_PER_SEC, ASSEMBLY_IDLE_MS, MAX_PARTS, PART_BYTES, SLOWEST_PATH_BYTES_PER_SEC};
use mixdog_remote::transport::frame::encode_record;
use mixdog_remote::transport::signal::Media;
use mixdog_remote::transport::split::{Assembly, AssemblyPool, MessageAssembler, RecordFormat, media_record, prepare, prepare_attached, read_media_record};
use serde_json::json;

const CHUNK: usize = 2 * 1024 * 1024;

/// The flags a PC before binary records offered (`challenge_flags` of 1.5.5).
const OLD_PC_FLAGS: [&str; 4] = ["mediaE2ee", "binaryFrames", "deflate", "transportWebrtc"];

/// The PC's channel and the phone's, confirmed, for a PC offering `flags` and a phone that does (`binary_records`) or does not
/// speak binary records.
fn pair(flags: &[&str], binary_records: bool) -> (Channel, Channel, serde_json::Value) {
    let identity = ServerIdentity::generate();
    let challenge = Challenge::create(flags);
    let options = ClientHandshakeOptions { transport: true, binary_records, ..Default::default() };
    let (hello, mut phone) = create_client_handshake(&identity.pairing(), &challenge, options).expect("the phone's hello");
    let pc = accept_client_hello(&identity, &challenge, &hello).expect("the PC accepts the hello");
    let ready = json!({ "type": "e2ee-ready", "version": 1, "transcript": pc.handshake_confirmation() });
    phone.confirm_handshake(&ready).expect("the phone confirms the handshake");
    (pc, phone, hello)
}

fn format_of(channel: &Channel) -> RecordFormat {
    RecordFormat { deflate: channel.compression(), binary: channel.binary_records() }
}

fn incompressible(bytes: usize) -> Vec<u8> {
    let mut out = vec![0u8; bytes];
    rand::fill(&mut out[..]);
    out
}

/// Seals each packed record on `from` and opens it on `to`: the carrier bytes it took, and the opened plaintexts.
fn carry(from: &mut Channel, to: &mut Channel, records: &[Vec<u8>]) -> (usize, Vec<Vec<u8>>) {
    let mut wire = 0;
    let mut opened = Vec::new();
    for record in records {
        let Sealed::Binary(box_bytes) = from.seal_packed(record, true).expect("sealed") else { panic!("a binary box") };
        wire += encode_record(&box_bytes).expect("framed").iter().map(Vec::len).sum::<usize>();
        opened.push(to.open(Wire::Binary(&box_bytes)).expect("opened"));
    }
    (wire, opened)
}

/// One message from `from` to `to`, prepared as `from`'s session makes its records.
fn send(from: &mut Channel, to: &mut Channel, text: &str) -> (usize, Vec<Vec<u8>>) {
    let records = prepare(text, format_of(from), 1).expect("prepared").records;
    carry(from, to, &records)
}

/// Reassembles opened plaintexts into whole messages, as the phone's side of a session in `format` does: the PC's messages, which
/// it assembles up to the relay's frame ceiling.
fn reassemble(format: RecordFormat, opened: &[Vec<u8>]) -> Vec<Vec<u8>> {
    let mut assembler = MessageAssembler::with_format(AssemblyPool::default(), format.binary);
    opened
        .iter()
        .filter_map(|plaintext| match assembler.accept(plaintext, 0).expect("the assembler takes it") {
            Assembly::Complete(bytes) => Some(bytes),
            Assembly::Partial => None,
            Assembly::Wait => panic!("the pool is empty"),
        })
        .collect()
}

#[test]
fn binary_records_are_settled_only_when_both_peers_declare_them() {
    let new_pc = challenge_flags(true, true, true);
    assert!(new_pc.contains(&"binaryRecords"), "this PC offers binary records with the transport");

    let (pc, phone, hello) = pair(&new_pc, true);
    assert_eq!(hello["binaryRecords"], 1);
    assert!(pc.binary_records() && phone.binary_records(), "a new PC and a new phone settle binary records");

    // A new PC with an old phone: the phone declares nothing, both keep the records of today.
    let (pc, phone, hello) = pair(&new_pc, false);
    assert!(hello.get("binaryRecords").is_none());
    assert!(!pc.binary_records() && !phone.binary_records());
    assert!(pc.transport_enabled() && phone.transport_enabled(), "the transport itself is still settled");

    // An old PC with a new phone: nothing offered, nothing declared; the hello is the one an old phone sends.
    let (pc, phone, hello) = pair(&OLD_PC_FLAGS, true);
    assert!(hello.get("binaryRecords").is_none(), "the phone declares binary records only when they are offered: {hello}");
    assert!(!pc.binary_records() && !phone.binary_records());

    // A declaration the PC never offered, or one without the transport, is refused.
    let identity = ServerIdentity::generate();
    let challenge = Challenge::create(&OLD_PC_FLAGS);
    let (mut hello, _) =
        create_client_handshake(&identity.pairing(), &challenge, ClientHandshakeOptions { transport: true, ..Default::default() }).expect("the phone's hello");
    hello["binaryRecords"] = json!(1);
    assert!(accept_client_hello(&identity, &challenge, &hello).is_err(), "binary records nobody offered");
}

/// A relay between the two that strips or adds `binaryRecords` or `resume` where each end's own flag check passes: stripped from
/// the challenge (the phone declares nothing), stripped from the hello, added to the hello of a phone that did not declare it, or
/// added to an older PC's challenge and stripped from the hello again. The hello's proof covers the challenge and the hello as each
/// end saw them, so the PC refuses the hello and nothing is settled. Untouched, the same exchange settles both.
#[test]
fn a_relay_that_strips_or_adds_binary_records_or_resume_fails_the_hellos_proof() {
    let identity = ServerIdentity::generate();
    let offer = challenge_flags(true, true, true);
    assert!(offer.contains(&"binaryRecords") && offer.contains(&"resume"), "this PC offers both");
    let phone = |challenge: &Challenge, binary_records: bool, resume: bool| {
        let options = ClientHandshakeOptions { transport: true, binary_records, resume, ..Default::default() };
        create_client_handshake(&identity.pairing(), challenge, options).expect("the phone's hello").0
    };
    let refused = |challenge: &Challenge, hello: &serde_json::Value| matches!(accept_client_hello(&identity, challenge, hello), Err(E2eeError::Auth));
    fn edited(challenge: &Challenge, edit: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>)) -> Challenge {
        let mut value = challenge.as_value().clone();
        edit(value.as_object_mut().expect("an object"));
        Challenge::parse(value).expect("still a challenge")
    }
    for flag in ["binaryRecords", "resume"] {
        let challenge = Challenge::create(&offer);
        let hello = phone(
            &edited(&challenge, |map| {
                map.remove(flag);
            }),
            true,
            true,
        );
        assert!(hello.get(flag).is_none(), "{flag}: nothing declared");
        assert!(refused(&challenge, &hello), "{flag} stripped from the challenge");

        let challenge = Challenge::create(&offer);
        let mut hello = phone(&challenge, true, true);
        assert_eq!(hello[flag], 1);
        hello.as_object_mut().expect("an object").remove(flag);
        assert!(refused(&challenge, &hello), "{flag} stripped from the hello");

        let challenge = Challenge::create(&offer);
        let mut hello = phone(&challenge, flag != "binaryRecords", flag != "resume");
        assert!(hello.get(flag).is_none());
        hello[flag] = json!(1);
        assert!(refused(&challenge, &hello), "{flag} added to the hello");

        let older: Vec<&str> = offer.iter().copied().filter(|offered| *offered != flag).collect();
        let challenge = Challenge::create(&older);
        let mut hello = phone(
            &edited(&challenge, |map| {
                map.insert(flag.to_owned(), json!(1));
            }),
            true,
            true,
        );
        assert_eq!(hello[flag], 1);
        hello.as_object_mut().expect("an object").remove(flag);
        assert!(refused(&challenge, &hello), "{flag} added to the challenge, stripped from the hello");
    }
    let challenge = Challenge::create(&offer);
    let options = ClientHandshakeOptions { transport: true, binary_records: true, resume: true, ..Default::default() };
    let (hello, mut phone) = create_client_handshake(&identity.pairing(), &challenge, options).expect("the phone's hello");
    let pc = accept_client_hello(&identity, &challenge, &hello).expect("untouched, accepted");
    phone.confirm_handshake(&json!({ "type": "e2ee-ready", "version": 1, "transcript": pc.handshake_confirmation() })).expect("confirmed");
    assert!(pc.binary_records() && phone.binary_records() && pc.resume_key().is_some() && phone.resume_key().is_some());
}

/// The PC's rule of what a later message may overtake (`Prepared::overtakable`): only a reply it attached, which answers one of the
/// byte-range reads and so settles nothing but its own call. A message given as text keeps its place whatever it is: a reply of
/// any method (a `terminal/attach` replay cut, one the transport does not know, an error, one that opens a subscription), a call or
/// a notification; so does an attached call (the phone's upload). The call id is read as before.
#[test]
fn only_a_reply_attached_for_a_byte_range_read_may_be_overtaken() {
    let binary = RecordFormat { deflate: false, binary: true };
    let big = "x".repeat(2 * 1024 * 1024);
    for text in [
        format!(r#"{{"id":1,"result":{{"data":"{big}"}}}}"#),
        format!(r#"{{"id":1,"result":{{"tabId":"t1","replay":"{big}","replayCut":{{"stream":3,"offset":40}}}}}}"#),
        format!(r#"{{"id":1,"result":["{big}"]}}"#),
        format!(r#"{{"id":1,"error":{{"code":-1,"message":"{big}"}}}}"#),
        format!(r#"{{"id":1,"result":{{"thread":{{"title":"{big}"}},"subscription":{{"id":"s"}}}}}}"#),
        format!(r#"{{"id":1,"method":"host/state/set","params":{{"data":"{big}"}}}}"#),
        format!(r#"{{"method":"thread/updated","params":{{"data":"{big}"}}}}"#),
    ] {
        let prepared = prepare(&text, binary, 1).expect("prepared");
        assert!(prepared.records.len() > 1 && !prepared.overtakable, "a large message that keeps its place: {}", &text[..48]);
        assert_eq!(prepared.call_id, text.starts_with(r#"{"id":1,"#).then_some(1));
    }
    let data = STANDARD.encode(vec![7u8; 2 * 1024 * 1024]);
    for (text, member, field, overtakable) in [
        (format!(r#"{{"id":1,"result":{{"offset":0,"data":"{data}"}}}}"#), "result", "data", true),
        (format!(r#"{{"id":1,"result":{{"bytesB64":"{data}"}}}}"#), "result", "bytesB64", true),
        (format!(r#"{{"id":1,"method":"blob/put","params":{{"bytesB64":"{data}"}}}}"#), "params", "bytesB64", false),
    ] {
        let prepared = prepare_attached(attach::lift(&text, member, field).expect("lifted"), true).expect("prepared");
        assert!(prepared.records.len() > 1, "a large message");
        assert_eq!((prepared.overtakable, prepared.call_id), (overtakable, Some(1)), "{}", &text[..40]);
    }
}

/// The PC attaches a reply only when its call is one of the file reads that declare their reply settles nothing but their
/// call; the reply of any other call, `terminal/attach` and a method it does not know among them, stays text and keeps its place.
#[test]
fn the_pc_attaches_only_the_replies_of_the_byte_range_reads() {
    let mut replies = ByteReplies::default();
    for (method, params, attached) in [
        ("transfer/readRange", json!({ "transferId": "t1" }), Some("data")),
        ("projectFs/previewRange", json!({ "rel": "a.png" }), Some("data")),
        ("projectFs/previewFile", json!({ "rel": "a.html", "page": {} }), Some("data")),
        ("visualize/command", json!({ "action": "paneRange" }), Some("data")),
        ("visualize/command", json!({ "action": "paneFile" }), Some("data")),
        ("visualize/command", json!({ "action": "paneAssets" }), Some("data")),
        ("blob/read", json!({ "digest": "d" }), Some("bytesB64")),
        ("terminal/attach", json!({ "tabId": "t1" }), None),
        ("visualize/command", json!({ "action": "open" }), None),
        ("future/read", json!({}), None),
    ] {
        replies.request(&Call::read(&json!({ "id": 5, "method": method, "params": params }).to_string()).expect("a call"));
        assert_eq!(replies.take(r#"{"id":5,"result":{"data":"AQID"}}"#), attached, "{method} {params}");
    }
}

/// What the receiving assembler of a binary-record session refuses (and the session ends on): a part header cut short, a part
/// count outside 2..=256, a first part that is not part 0, parts of a second large message or out of order between those of the
/// first, a part other than the last shorter or longer than 256 KiB, and a last part longer than that (it would outgrow the
/// reservation its count made). Each refusal frees what the message reserved. A media record cut short or with an id that is
/// not a media id is refused too.
#[test]
fn the_binary_record_parsers_refuse_malformed_parts_and_media_records() {
    let part = |index: u32, count: u32, bytes: usize| {
        let mut part = vec![0x02];
        part.extend_from_slice(&index.to_be_bytes());
        part.extend_from_slice(&count.to_be_bytes());
        part.extend(std::iter::repeat_n(b'x', bytes));
        part
    };
    let max_parts = MAX_PARTS as u32;
    assert_eq!(max_parts, 256);
    let cases: Vec<(&str, Vec<Vec<u8>>)> = vec![
        ("a header cut short", vec![vec![0x02, 0, 0, 0, 0, 0, 0, 2]]),
        ("one part", vec![part(0, 1, PART_BYTES)]),
        ("no parts", vec![part(0, 0, PART_BYTES)]),
        ("more parts than a message may have", vec![part(0, max_parts + 1, PART_BYTES)]),
        ("a first part that is not part 0", vec![part(1, 3, PART_BYTES)]),
        ("a part skipped", vec![part(0, 3, PART_BYTES), part(2, 3, 10)]),
        ("a part again", vec![part(0, 3, PART_BYTES), part(0, 3, PART_BYTES)]),
        ("a second message's parts interleaved", vec![part(0, 3, PART_BYTES), part(0, 4, PART_BYTES)]),
        ("a short part before the last", vec![part(0, 3, PART_BYTES - 1)]),
        ("a long part before the last", vec![part(0, 3, PART_BYTES + 1)]),
        ("an empty last part", vec![part(0, 5, PART_BYTES), part(1, 5, PART_BYTES), part(2, 5, PART_BYTES), part(3, 5, PART_BYTES), part(4, 5, 0)]),
        (
            "an oversize last part",
            vec![part(0, 5, PART_BYTES), part(1, 5, PART_BYTES), part(2, 5, PART_BYTES), part(3, 5, PART_BYTES), part(4, 5, PART_BYTES + 1)],
        ),
    ];
    for (name, parts) in cases {
        let pool = AssemblyPool::default();
        let mut assembler = MessageAssembler::with_format(pool.clone(), true);
        let (last, before) = parts.split_last().expect("a part");
        for earlier in before {
            assert_eq!(assembler.accept(earlier, 0).expect("taken"), Assembly::Partial, "{name}");
        }
        assert!(assembler.accept(last, 0).is_err(), "{name} is refused");
        assert_eq!((assembler.reserved_bytes(), pool.used_bytes()), (0, 0), "{name}: what it reserved is freed");
    }
    // Exactly 256 KiB last, and a one-record message between parts, are what a conforming sender makes.
    let mut assembler = MessageAssembler::with_format(AssemblyPool::default(), true);
    assert_eq!(assembler.accept(&part(0, 5, PART_BYTES), 0).unwrap(), Assembly::Partial);
    assert_eq!(assembler.accept(br#"{"method":"between"}"#, 0).unwrap(), Assembly::Complete(br#"{"method":"between"}"#.to_vec()));
    for index in 1..4 {
        assert_eq!(assembler.accept(&part(index, 5, PART_BYTES), 0).unwrap(), Assembly::Partial);
    }
    assert!(matches!(assembler.accept(&part(4, 5, PART_BYTES), 0).unwrap(), Assembly::Complete(bytes) if bytes.len() == 5 * PART_BYTES));

    let media = |id: &[u8], declared: u8| {
        let mut record = vec![0x03, declared];
        record.extend_from_slice(id);
        record.extend_from_slice(b"frame");
        record
    };
    assert_eq!(read_media_record(&media(b"m1", 2)).ok(), Some(Some(("m1", b"frame".as_slice()))));
    assert_eq!(read_media_record(&media(&[b'a'; 64], 64)).ok().flatten().map(|(id, _)| id.len()), Some(64), "the longest media id");
    assert_eq!(read_media_record(br#"{"m":1}"#).ok(), Some(None), "not a media record");
    for (name, record) in [
        ("no id length", vec![0x03]),
        ("an id longer than the record", media(b"m1", 200)),
        ("an empty id", media(b"", 0)),
        ("an id over the cap", media(&[b'a'; 65], 65)),
        ("an id that is not a token", media(b"m 1", 3)),
        ("an id that is not UTF-8", media(&[0xff, 0xfe], 2)),
    ] {
        assert!(read_media_record(&record).is_err(), "{name} is refused");
    }
}

/// Honest slow senders of a 64 MiB message, the assembly clock checked every 500 ms as the session's tick does. On the slowest
/// supported path (a 256 KiB part every 5.24 s) the message assembles in 23 min with the phone backgrounded for 59 s halfway;
/// at exactly half that rate it still assembles, in 44.6 min, the longest any sender can hold the room; a little
/// slower ends before its last part.
#[test]
fn a_large_message_assembles_at_any_rate_down_to_half_the_slowest_supported_path() {
    let part = |index: usize| {
        let mut part = vec![0x02];
        part.extend_from_slice(&(index as u32).to_be_bytes());
        part.extend_from_slice(&(MAX_PARTS as u32).to_be_bytes());
        part.resize(9 + PART_BYTES, b'x');
        part
    };
    let slowest = (PART_BYTES as u64 * 1_000).div_ceil(SLOWEST_PATH_BYTES_PER_SEC);
    let floor = (PART_BYTES as u64 * 1_000).div_ceil(ASSEMBLY_FLOOR_BYTES_PER_SEC);
    assert_eq!((slowest, floor), (5_243, 10_486));
    let longest_hold = ASSEMBLY_IDLE_MS + (MAX_PARTS * PART_BYTES) as u64 * 1_000 / ASSEMBLY_FLOOR_BYTES_PER_SEC;
    for (name, gap, pause, completes) in
        [("the slowest path, paused 59 s halfway", slowest, 59_000, true), ("half the slowest path", floor, 0, true), ("a little slower", 11_000, 0, false)]
    {
        let pool = AssemblyPool::default();
        let mut assembler = MessageAssembler::with_format(pool.clone(), true);
        let began = 1_000;
        let mut at = began;
        let mut outcome = None;
        'parts: for index in 0..MAX_PARTS {
            if index > 0 {
                let next = at + if index == MAX_PARTS / 2 { gap.max(pause) } else { gap };
                while at < next {
                    at = (at + 500).min(next);
                    if assembler.stalled(at) {
                        outcome = Some(Err(index));
                        break 'parts;
                    }
                }
            }
            match assembler.accept(&part(index), at).expect("a conforming part") {
                Assembly::Partial => {}
                Assembly::Complete(bytes) => outcome = Some(Ok(bytes.len())),
                Assembly::Wait => panic!("{name}: the pool had room"),
            }
        }
        assert!(at - began <= longest_hold, "{name}: held the room {} ms", at - began);
        match outcome {
            Some(Ok(bytes)) if completes => assert_eq!(bytes, MAX_PARTS * PART_BYTES, "{name}"),
            Some(Err(index)) if !completes => {
                assert!(index > 1 && index < MAX_PARTS, "{name}: ended at part {index}");
                assembler.close();
                assert_eq!(pool.used_bytes(), 0, "{name}: its room is freed");
            }
            other => panic!("{name}: {other:?}"),
        }
    }
}

/// A mixed pair carries the PC's large messages in the fragments of today, and every message of the phone in one record. The PC
/// assembles nothing of a phone's (`AssemblyPool::for_phones`, what every session uses): the largest message a conforming phone of
/// any version sends is a `blob/put` of `maxBlobPutChunkBytes`, one frame its core takes, and that is one record, taken whole. A
/// larger one, which only a phone that does not conform would send, comes in fragments, and the first of them is refused (its
/// session ends with `protocol-error`) with nothing reserved.
#[test]
fn each_mixed_pair_carries_the_pcs_large_messages_in_fragments_and_the_phones_in_one_record() {
    let text = format!(r#"{{"id":4,"result":{{"data":"{}"}}}}"#, STANDARD.encode(incompressible(CHUNK)));
    let limits = Limits::default();
    let upload = json!({ "id": 21, "method": "blob/put", "params": { "digest": format!("sha256:{}", "d".repeat(64)), "offset": 0, "bytesB64": STANDARD.encode(incompressible(limits.max_blob_put_chunk_bytes as usize)) } })
        .to_string();
    assert!(upload.len() <= limits.max_inbound_frame_bytes as usize, "the largest upload is one frame the core takes");
    for flags in [challenge_flags(true, true, true), OLD_PC_FLAGS.to_vec()] {
        // Only the new PC with an old phone, and the old PC with a new phone, are mixed; the new pair is covered below.
        let binary_phone = !flags.contains(&"binaryRecords");
        let (mut pc, mut phone, _) = pair(&flags, binary_phone);
        let format = format_of(&pc);
        assert_eq!(format, RecordFormat { deflate: true, binary: false });
        let prepared = prepare(&text, format, 1).expect("prepared");
        assert!(prepared.records.len() > 1 && !prepared.overtakable, "fragments, and nothing overtakes them");
        let (_, opened) = carry(&mut pc, &mut phone, &prepared.records);
        let fragment: serde_json::Value = serde_json::from_slice(&opened[0]).expect("a fragment is JSON");
        assert_eq!(fragment["type"], "transport-fragment", "the phone reads the fragments it reads today");
        // The phone's assembler is the one of today: it reassembles the PC's message byte for byte.
        assert_eq!(reassemble(RecordFormat::default(), &opened), [text.as_bytes().to_vec()]);

        // The phone's largest message reaches the PC as it reads a phone's: whole, in one record.
        let pool = AssemblyPool::for_phones();
        let mut pc_reads = MessageAssembler::with_format(pool.clone(), format.binary);
        let (_, opened) = send(&mut phone, &mut pc, &upload);
        assert_eq!(opened.len(), 1, "one record");
        assert_eq!(pc_reads.accept(&opened[0], 0).expect("taken"), Assembly::Complete(upload.as_bytes().to_vec()));
        // A larger one is refused at its first fragment.
        let (_, opened) = send(&mut phone, &mut pc, &text);
        assert!(opened.len() > 1, "fragments");
        assert!(pc_reads.accept(&opened[0], 0).is_err(), "the first fragment of a phone's large message is refused");
        assert_eq!((pc_reads.reserved_bytes(), pool.used_bytes()), (0, 0), "nothing was reserved");
    }
}

/// A 2 MiB chunk of incompressible bytes inside a reply (the base64 a range read answers with) costs about its own size on
/// the wire as binary parts, where fragments carried it base64-encoded a second time. Only the PC sends such a message: a phone's
/// largest fits one record (above).
#[test]
fn a_two_mebibyte_chunk_in_a_reply_costs_its_own_size_as_parts_and_far_more_as_fragments() {
    let text = format!(r#"{{"id":4,"result":{{"data":"{}"}}}}"#, STANDARD.encode(incompressible(CHUNK)));
    let (mut new_pc, mut new_phone, _) = pair(&challenge_flags(true, true, true), true);
    let (mut old_pc, mut old_phone, _) = pair(&challenge_flags(true, true, true), false);
    let (binary, legacy) = (send(&mut new_pc, &mut new_phone, &text), send(&mut old_pc, &mut old_phone, &text));
    assert_eq!(reassemble(RecordFormat { deflate: true, binary: true }, &binary.1), [text.as_bytes().to_vec()]);
    let (parts, fragments) = (binary.0, legacy.0);
    eprintln!("2 MiB chunk in a reply: parts {parts} wire bytes, fragments {fragments} wire bytes");
    assert!(parts * 10 <= CHUNK * 11, "parts take {parts} bytes for a {CHUNK}-byte chunk");
    assert!(parts * 23 <= fragments * 20, "parts take {parts} bytes, fragments {fragments}");
}

/// The media lane's 64 KiB frames of a 2 MiB window: a binary media record carries each frame as it is and is never deflated;
/// the `chunk` message of today carries it in base64.
#[test]
fn a_two_mebibyte_media_window_costs_its_own_size_as_media_records() {
    let (mut new_pc, mut new_phone, _) = pair(&challenge_flags(true, true, true), true);
    let (mut old_pc, mut old_phone, _) = pair(&challenge_flags(true, true, true), false);
    let frames: Vec<Vec<u8>> = (0..CHUNK / (64 * 1024)).map(|_| incompressible(4 + 12 + 64 * 1024 + 16)).collect();
    let raw: usize = frames.iter().map(Vec::len).sum();
    let records: Vec<Vec<u8>> = frames.iter().map(|frame| media_record("m1", frame)).collect();
    let (binary, opened) = carry(&mut new_pc, &mut new_phone, &records);
    for (frame, plaintext) in frames.iter().zip(&opened) {
        assert_eq!(read_media_record(plaintext).ok(), Some(Some(("m1", frame.as_slice()))), "the phone reads the frame as it was sealed");
    }
    let chunks: Vec<Vec<u8>> = frames
        .iter()
        .flat_map(|frame| {
            let message = Media::Chunk { id: "m1".to_owned(), frame: URL_SAFE_NO_PAD.encode(frame) }.to_json().to_string();
            prepare(&message, format_of(&old_pc), 1).expect("a chunk message").records
        })
        .collect();
    let (legacy, _) = carry(&mut old_pc, &mut old_phone, &chunks);
    eprintln!("2 MiB media window: media records {binary} wire bytes, chunk messages {legacy} wire bytes, frames {raw} bytes");
    assert!(binary <= raw + frames.len() * 128, "media records take {binary} bytes for {raw} bytes of frames");
    assert!(binary < legacy, "media records take {binary} bytes, chunk messages {legacy}");
}

/// A message of `bytes` JSON text that deflate's matches shrink, as a long reply of transcript entries.
fn compressible(bytes: usize) -> String {
    const WORDS: [&str; 16] =
        ["the", "session", "reply", "file", "range", "tool", "result", "assistant", "turn", "phone", "stream", "delta", "path", "line", "error", "value"];
    let mut entries = Vec::new();
    let mut length = 0;
    for seq in 0.. {
        let text: Vec<&str> = (0..40).map(|_| WORDS[rand::random_range(0..WORDS.len())]).collect();
        let entry = json!({ "seq": seq, "role": "assistant", "at": 1_765_500_000_000u64 + seq * 997, "text": text.join(" ") });
        length += entry.to_string().len() + 1;
        entries.push(entry);
        if length >= bytes {
            break;
        }
    }
    json!({ "id": 4, "result": { "entries": entries } }).to_string()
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

fn flate2_at(level: u32) -> impl Fn(&[u8]) -> Vec<u8> {
    move |body| {
        use std::io::Write;
        let mut encoder = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::new(level));
        encoder.write_all(body).and_then(|()| encoder.finish()).expect("deflated")
    }
}

fn huffman_only(body: &[u8]) -> Vec<u8> {
    let config = zlib_rs::DeflateConfig { level: 1, window_bits: -15, strategy: zlib_rs::Strategy::HuffmanOnly, ..Default::default() };
    let mut out = vec![0u8; zlib_rs::compress_bound(body.len())];
    let (deflated, code) = zlib_rs::compress_slice(&mut out, body, config);
    assert_eq!(code, zlib_rs::ReturnCode::Ok);
    deflated.to_vec()
}

fn inflate(deflated: &[u8]) -> Vec<u8> {
    use std::io::Read;
    let mut out = Vec::new();
    flate2::read::DeflateDecoder::new(deflated).read_to_end(&mut out).expect("inflated");
    out
}

/// What each deflate setting costs for the 256 KiB parts of a 2 MiB chunk in a reply, and of a compressible reply of the
/// same size: bytes after deflate, milliseconds to deflate and to inflate them, beside the records `prepare` makes of it as
/// fragments (base64url of the text, deflate 6) and as parts. A measurement: run by name with `--run-ignored only`; it
/// prints and asserts only round trips.
#[test]
#[ignore = "a measurement that prints timings"]
fn deflate_settings_for_the_parts_of_a_large_message() {
    let chunk = format!(r#"{{"id":4,"result":{{"data":"{}"}}}}"#, STANDARD.encode(incompressible(CHUNK)));
    let transcript = compressible(chunk.len());
    let settings: [(&str, Box<dyn Fn(&[u8]) -> Vec<u8>>); 5] = [
        ("level 1 (fast)", Box::new(flate2_at(1))),
        ("level 2", Box::new(flate2_at(2))),
        ("level 3", Box::new(flate2_at(3))),
        ("level 6 (default)", Box::new(flate2_at(6))),
        ("Huffman only", Box::new(huffman_only)),
    ];
    for (name, text) in [("2 MiB chunk in base64", &chunk), ("compressible JSON", &transcript)] {
        for (records_of, binary) in [("fragments", false), ("parts", true)] {
            let format = RecordFormat { deflate: true, binary };
            let (pack_ms, records) = timed(|| prepare(text, format, 1).expect("prepared").records);
            let bytes: usize = records.iter().map(Vec::len).sum();
            let (open_ms, whole) = timed(|| {
                let opened: Vec<Vec<u8>> = records.iter().map(|record| unpack_plaintext(record, MAX_PLAINTEXT_BYTES).expect("unpacked")).collect();
                reassemble(format, &opened)
            });
            assert_eq!(whole, [text.as_bytes().to_vec()]);
            eprintln!("{name}, {} B: {records_of} as sent: {bytes} B, prepare {pack_ms:.1} ms, unpack and reassemble {open_ms:.1} ms", text.len());
        }
        for (setting, deflate) in &settings {
            let parts: Vec<&[u8]> = text.as_bytes().chunks(PART_BYTES).collect();
            let (deflate_ms, deflated) = timed(|| parts.iter().map(|part| deflate(part)).collect::<Vec<_>>());
            let (inflate_ms, inflated) = timed(|| deflated.iter().map(|part| inflate(part)).collect::<Vec<_>>());
            assert_eq!(inflated.concat(), text.as_bytes());
            let bytes: usize = deflated.iter().map(|part| part.len() + 1).sum();
            eprintln!("{name}: parts, {setting}: {bytes} B, deflate {deflate_ms:.1} ms, inflate {inflate_ms:.1} ms");
        }
    }
}
