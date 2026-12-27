//! The wire contracts of the live view and the transport: which signals a phone or the desktop may send and how a refusal
//! reads, the transport states a stream may move between, the carrier framing of records, and the redial schedule.

use std::time::Duration;

use mixdog_remote::leg::redial::{RETRY_MAX, RETRY_MIN, Redial};
use mixdog_remote::transport::consts::CHUNK_BYTES;
use mixdog_remote::transport::consts::{FRAGMENT_BYTES, MAX_RECORD_PLAINTEXT_BYTES};
use mixdog_remote::transport::frame::{Message, decode_message, encode_control, encode_record};
use mixdog_remote::transport::path::RttEstimate;
use mixdog_remote::transport::split::{Assembly, AssemblyPool, MessageAssembler, split_payload};
use mixdog_remote::webrtc::signal::ClientSignal;
use serde_json::{Value, json};

fn source() -> Value {
    json!({ "kind": "browser", "sessionId": "session-1" })
}

fn ready() -> Value {
    json!({ "type": "ready", "v": 1, "source": source(), "receiveCodecs": ["video/VP8"] })
}

fn refusal(value: &Value) -> String {
    ClientSignal::parse(value).expect_err("the signal is refused")
}

#[test]
fn a_phone_signal_with_a_wrong_version_type_codec_or_limit_is_refused_naming_the_field() {
    let edit = |change: &dyn Fn(&mut Value)| {
        let mut signal = ready();
        change(&mut signal);
        refusal(&signal)
    };
    assert_eq!(edit(&|s| s["v"] = json!(2)), "remote webrtc version is invalid.");
    assert_eq!(edit(&|s| s["type"] = json!("hello")), "remote webrtc signal type is invalid.");
    assert_eq!(edit(&|s| s["source"] = json!({ "kind": "tab" })), "remote webrtc source is invalid.");
    assert_eq!(edit(&|s| s["source"]["sessionId"] = json!("has space")), "remote webrtc session id is invalid.");
    assert_eq!(edit(&|s| s["receiveCodecs"] = json!("video/VP8")), "remote webrtc receive codecs is invalid.");
    assert_eq!(edit(&|s| s["receiveCodecs"] = json!(["audio/opus"])), "remote webrtc receive codec is invalid.");
    assert_eq!(edit(&|s| s["receiveCodecs"] = json!(vec!["video/VP8"; 33])), "remote webrtc receive codecs is invalid.");
    assert_eq!(edit(&|s| s["videoLimit"] = json!({ "maxWidth": 63, "maxHeight": 720 })), "remote webrtc video limit width is invalid.");
    assert_eq!(refusal(&json!("ready")), "remote webrtc signal is invalid.");
}

/// A box the framing accepts: the application magic, a sequence, filler.
fn app_box(sequence: u64, len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    out[..4].copy_from_slice(&[0x4d, 0x58, 0x45, 0x01]);
    out[4..12].copy_from_slice(&sequence.to_be_bytes());
    out
}

#[test]
fn framing_refuses_what_a_conforming_peer_cannot_produce() {
    assert!(encode_record(&[0u8; 10]).is_err(), "not a box");
    assert!(encode_record(&app_box(0, 100)).is_err(), "sequence zero");
    assert!(decode_message(&[0x4d, 0x58, 0x54, 0x01]).is_err(), "no kind");
    assert!(decode_message(&[0x00, 0x58, 0x54, 0x01, 1, 0, 0]).is_err(), "wrong magic");
    let mut unknown = encode_record(&app_box(1, 100)).expect("encodes").remove(0);
    unknown[4] = 9;
    assert!(decode_message(&unknown).is_err(), "unknown kind");
    let mut chunk = encode_record(&app_box(1, CHUNK_BYTES + 50)).expect("encodes").remove(0);
    chunk[13..17].copy_from_slice(&5u32.to_be_bytes());
    assert!(decode_message(&chunk).is_err(), "an index past the count");
    let mut short = encode_record(&app_box(1, CHUNK_BYTES + 50)).expect("encodes").remove(1);
    short.pop();
    assert!(decode_message(&short).is_err(), "a chunk shorter than its place in the record");
    let mut control = vec![0u8; 60];
    control[..4].copy_from_slice(&[0x4d, 0x58, 0x43, 0x01]);
    let carried = encode_control(&control).expect("a control box");
    assert_eq!(decode_message(&carried), Ok(Message::Control { box_bytes: control }));
    assert!(encode_control(&app_box(1, 60)).is_err(), "an application box is not a control box");
}

#[test]
fn the_desktop_redials_with_a_doubling_delay_at_once_after_a_stalled_handshake_and_resets_once_a_leg_holds() {
    let mut redial = Redial::with_share(|| 1.0);
    let delays: Vec<_> = (0..7).map(|_| redial.after_close(None)).collect();
    assert_eq!(delays, [1, 2, 4, 8, 16, 30, 30].map(Duration::from_secs));
    assert_eq!(RETRY_MAX, Duration::from_secs(30));
    redial.on_open();
    assert_eq!(redial.after_close(None), RETRY_MIN, "an open after ordinary drops restarts the backoff");

    let mut stalled = Redial::with_share(|| 1.0);
    assert_eq!(stalled.after_close(Some(4010)), Duration::ZERO);
    assert_eq!(stalled.after_close(Some(4010)), Duration::ZERO);
    assert_eq!(stalled.after_close(Some(4010)), RETRY_MIN, "the third stalled close backs off");
    stalled.on_open();
    assert_eq!(stalled.after_close(None), RETRY_MIN * 2, "an open does not reset while stalled closes are counted");
    stalled.on_stable();
    assert_eq!(stalled.after_close(Some(4010)), Duration::ZERO, "a leg that held clears the count");
}

#[test]
fn a_message_over_one_record_travels_as_fragments_and_is_reassembled_byte_for_byte() {
    let short = r#"{"jsonrpc":"2.0"}"#;
    assert_eq!(split_payload(short, 1).expect("fits"), [short]);

    let body = format!(r#"{{"text":"{}"}}"#, "é€".repeat(MAX_RECORD_PLAINTEXT_BYTES / 4));
    assert!(body.len() > MAX_RECORD_PLAINTEXT_BYTES);
    let parts = split_payload(&body, 5).expect("splits");
    assert_eq!(parts.len(), body.len().div_ceil(FRAGMENT_BYTES));
    assert!(parts.len() >= 2 && parts[0].contains(r#""id":5"#) && parts[0].contains(r#""index":0"#));
    let pool = AssemblyPool::default();
    let mut assembler = MessageAssembler::new(pool.clone());
    for (index, part) in parts.iter().enumerate() {
        let got = assembler.accept(part.as_bytes(), 0).expect("accepted");
        if index + 1 < parts.len() {
            assert_eq!(got, Assembly::Partial);
            assert!(pool.used_bytes() > 0, "the pool is held while a message assembles");
        } else {
            assert_eq!(got, Assembly::Complete(body.clone().into_bytes()));
        }
    }
    assert_eq!(pool.used_bytes(), 0, "the reservation is released on completion");
    assert_eq!(assembler.accept(short.as_bytes(), 0), Ok(Assembly::Complete(short.as_bytes().to_vec())));
}

#[test]
fn fragments_out_of_order_or_interleaved_with_a_whole_message_end_the_assembly_and_free_the_pool() {
    let body = format!(r#"{{"text":"{}"}}"#, "x".repeat(MAX_RECORD_PLAINTEXT_BYTES + 10));
    let parts = split_payload(&body, 1).expect("splits");
    let pool = AssemblyPool::default();
    let mut assembler = MessageAssembler::new(pool.clone());
    assert!(assembler.accept(parts[1].as_bytes(), 0).is_err(), "a message cannot begin at fragment 1");
    assert_eq!(assembler.accept(parts[0].as_bytes(), 0), Ok(Assembly::Partial));
    assert!(assembler.accept(br#"{"jsonrpc":"2.0"}"#, 1).is_err(), "a whole message inside a fragmented one");
    assert!(assembler.accept(parts[0].as_bytes(), 2).is_err(), "the same fragment twice");
    assembler.close();
    assert_eq!(pool.used_bytes(), 0);

    let full = AssemblyPool::new(10);
    let mut waiting = MessageAssembler::new(full);
    assert_eq!(waiting.accept(parts[0].as_bytes(), 0), Ok(Assembly::Wait), "a full pool makes the first fragment wait");
    assert_eq!(waiting.pending_bytes(), 0);
}
