//! The relay envelope and the pure forwarding policy of the legs: binary envelopes, admission, congestion, capacity, oversize notices and refusal attribution.

use std::sync::Arc;
use std::time::{Duration, Instant};

use mixdog_relay::close_codes::{RELAY_BUSY, SLOW_PEER};
use mixdog_relay::legs::envelope::{self, InvalidClientId};
use mixdog_relay::legs::policy::{
    self, Admission, FrameQuery, InflightMeter, LegCharge, MAX_FRAME_BYTES, MAX_INFLIGHT_BYTES, Outbound, PhoneLeg, Pressure, Release, SendFailed,
};

const MEGABYTE: usize = 1024 * 1024;
const ID: &str = "12345678-abcd-4321-abcd-1234567890ab";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn uuid(seed: u32) -> String {
    format!("{seed:08x}-0000-4000-8000-000000000000")
}

/// A socket stand-in for the forwarding policy: records what was handed over and only "flushes" when the test says so.
struct FakePhone {
    open: bool,
    buffered: usize,
    sent: Vec<String>,
    sent_bytes: Vec<usize>,
    closed: Option<(u16, String)>,
    hinted: bool,
    charge: Arc<LegCharge>,
    pending: Option<Release>,
    ceiling: usize,
    refuse: bool,
}

impl FakePhone {
    fn new(meter: &Arc<InflightMeter>, buffered: usize) -> Self {
        Self {
            open: true,
            buffered,
            sent: Vec::new(),
            sent_bytes: Vec::new(),
            closed: None,
            hinted: false,
            charge: LegCharge::new(Arc::clone(meter)),
            pending: None,
            ceiling: MAX_INFLIGHT_BYTES,
            refuse: false,
        }
    }

    fn flush(&mut self) {
        self.buffered = 0;
        if let Some(release) = self.pending.take() {
            release.run();
        }
    }
}

impl PhoneLeg for FakePhone {
    fn is_open(&self) -> bool {
        self.open
    }
    fn buffered_amount(&self) -> usize {
        self.buffered
    }
    fn inflight_ceiling(&self) -> usize {
        self.ceiling
    }
    fn charge(&self) -> &Arc<LegCharge> {
        &self.charge
    }
    fn resync_hinted(&self) -> bool {
        self.hinted
    }
    fn set_resync_hinted(&mut self, hinted: bool) {
        self.hinted = hinted;
    }
    fn send(&mut self, data: Outbound<'_>, release: Option<Release>) -> Result<(), SendFailed> {
        if self.refuse {
            return Err(SendFailed);
        }
        self.sent_bytes.push(data.len());
        self.sent.push(match data {
            Outbound::Text(text) if text.len() < 64 => text.to_owned(),
            Outbound::Text(_) | Outbound::Binary(_) => String::new(),
        });
        self.buffered += data.len();
        if release.is_some() {
            self.pending = release;
        }
        Ok(())
    }
    fn close(&mut self, code: u16, reason: &str) {
        self.closed = Some((code, reason.to_owned()));
    }
}

// ---- envelope ----

#[test]
fn binary_relay_envelopes_preserve_routing_metadata_without_base64() {
    let encoded = envelope::encode_frame(ID, &[0, 1, 2, 255], true, false).unwrap();
    let decoded = envelope::decode_frame(&encoded).expect("decodes");
    assert_eq!(decoded.client_id, ID);
    assert!(decoded.droppable);
    assert!(!decoded.text);
    assert_eq!(decoded.data, &[0, 1, 2, 255]);
}

#[test]
fn envelope_byte_vectors() {
    // The envelope bytes for each flag combination.
    let droppable = envelope::encode_frame(ID, &[0, 1, 2, 255], true, false).unwrap();
    assert_eq!(hex(&droppable), "4d585201012431323334353637382d616263642d343332312d616263642d313233343536373839306162000102ff");
    let text = envelope::encode_frame("abcdefgh", b"hi", false, true).unwrap();
    assert_eq!(hex(&text), "4d585201020861626364656667686869");
    let both = envelope::encode_frame("abcdefgh", &[], true, true).unwrap();
    assert_eq!(hex(&both), "4d58520103086162636465666768");
    assert_eq!(envelope::MAGIC, [0x4d, 0x58, 0x52, 0x01]);
    assert_eq!(envelope::TRANSPORT_MAGIC, [0x4d, 0x58, 0x54, 0x01]);
    assert_eq!(envelope::HEADER_BYTES, 6);
}

#[test]
fn the_encoder_and_decoder_refuse_malformed_envelopes() {
    assert_eq!(envelope::encode_frame("", b"x", false, false), Err(InvalidClientId));
    assert_eq!(envelope::encode_frame(&"a".repeat(65), b"x", false, false), Err(InvalidClientId));
    assert!(envelope::encode_frame(&"a".repeat(64), b"x", false, false).is_ok());
    assert_eq!(InvalidClientId.to_string(), "clientId is invalid.");
    let good = envelope::encode_frame("abcdefgh", b"x", false, false).unwrap();
    // Too short for a header and one id byte, another magic, an id length of 0 or 65, an id longer than the frame.
    assert_eq!(envelope::decode_frame(&good[..6]), None);
    let mut wrong_magic = good.clone();
    wrong_magic[3] = 2;
    assert_eq!(envelope::decode_frame(&wrong_magic), None);
    let mut zero = good.clone();
    zero[5] = 0;
    assert_eq!(envelope::decode_frame(&zero), None);
    let mut long = good.clone();
    long[5] = 65;
    assert_eq!(envelope::decode_frame(&long), None);
    let mut past = good.clone();
    past[5] = 40;
    assert_eq!(envelope::decode_frame(&past), None);
    // An id that is not UTF-8 is not a routing id.
    let mut bad_utf8 = good.clone();
    bad_utf8[6] = 0xff;
    assert_eq!(envelope::decode_frame(&bad_utf8), None);
    // An id of upper-case hex is not a routing id either.
    assert_eq!(envelope::decode_frame(&envelope::encode_frame("ABCDEFGH", b"x", false, false).unwrap()), None);
}

// ---- admission ----

#[test]
fn frame_admission_bounds_every_leg_without_stalling_its_neighbours() {
    let query = |queued, size, droppable, inflight| FrameQuery { queued, size, budget: 8 * MEGABYTE, droppable, inflight, ..FrameQuery::default() };
    // An idle leg may always take one frame of any supported size.
    assert_eq!(policy::admit_frame(&query(0, MAX_FRAME_BYTES, false, 0)), Admission::Send);
    // A leg that is not draining does not get another one, and the decision is taken BEFORE the enqueue.
    assert_eq!(policy::admit_frame(&query(7 * MEGABYTE, 2 * MEGABYTE, false, 0)), Admission::Slow);
    assert_eq!(policy::admit_frame(&query(7 * MEGABYTE, 2 * MEGABYTE, true, 0)), Admission::Drop);
    assert_eq!(policy::admit_frame(&query(0, 2 * MEGABYTE, false, MAX_INFLIGHT_BYTES)), Admission::Busy);
    assert_eq!(policy::admit_frame(&query(0, 2 * MEGABYTE, true, MAX_INFLIGHT_BYTES)), Admission::Drop);
    // The box ceiling is decided before the leg budget.
    assert_eq!(policy::admit_frame(&query(7 * MEGABYTE, 2 * MEGABYTE, false, MAX_INFLIGHT_BYTES)), Admission::Busy);
    assert_eq!(Admission::Slow.close(), Some((SLOW_PEER, "slow consumer")));
    assert_eq!(Admission::Busy.close(), Some((RELAY_BUSY, "relay busy")));
    assert_eq!(Admission::Send.close(), None);
    assert_eq!(Admission::Drop.close(), None);
}

#[test]
fn a_congested_phone_is_dropped_hinted_or_cut_and_its_sibling_is_untouched() {
    let meter = InflightMeter::new();
    let mut congested = FakePhone::new(&meter, 8 * MEGABYTE);
    let mut healthy = FakePhone::new(&meter, 0);
    let frame = "x".repeat(2 * MEGABYTE);
    let before = meter.bytes();
    // A droppable push to a congested leg is dropped with one resync hint...
    assert!(!policy::send_to_phone(&mut congested, Outbound::Text(&frame), true, Pressure::Cut));
    assert_eq!(congested.sent, vec![r#"{"resync":1}"#.to_owned()]);
    assert_eq!(congested.closed, None);
    // ...once per congestion window...
    assert!(!policy::send_to_phone(&mut congested, Outbound::Text(&frame), true, Pressure::Cut));
    assert_eq!(congested.sent.len(), 1);
    // ...a critical one cuts that leg instead of queueing past its budget...
    assert!(!policy::send_to_phone(&mut congested, Outbound::Text(&frame), false, Pressure::Cut));
    assert_eq!(congested.closed, Some((4008, "slow consumer".to_owned())));
    // ...and neither outcome touches the sibling leg.
    assert!(policy::send_to_phone(&mut healthy, Outbound::Text(&frame), false, Pressure::Cut));
    assert_eq!(healthy.sent_bytes, vec![frame.len()]);
    assert_eq!(healthy.closed, None);
    assert_eq!(meter.bytes(), before + frame.len());
    healthy.flush();
    assert_eq!(meter.bytes(), before);
    assert_eq!(healthy.charge.pending_bytes(), 0);
}

#[test]
fn a_failed_send_releases_its_charge_and_a_gone_leg_takes_its_charge_with_it() {
    let meter = InflightMeter::new();
    let mut phone = FakePhone::new(&meter, 0);
    phone.refuse = true;
    // The frame is handed over and released when the socket throws; the answer is still true.
    assert!(policy::send_to_phone(&mut phone, Outbound::Text("abcd"), false, Pressure::Cut));
    assert_eq!(meter.bytes(), 0);
    phone.refuse = false;
    assert!(policy::send_to_phone(&mut phone, Outbound::Text("abcd"), false, Pressure::Cut));
    assert_eq!(meter.bytes(), 4);
    let stale = phone.pending.take().expect("a release is pending");
    phone.charge.release_all();
    assert_eq!(meter.bytes(), 0);
    // The release of a frame the dead leg never flushed is a no-op: the counter cannot drift.
    let other = LegCharge::new(Arc::clone(&meter)).charge(10);
    stale.run();
    assert_eq!(meter.bytes(), 10);
    other.run();
    other.run();
    assert_eq!(meter.bytes(), 0);
}

// ---- capacity and ceilings ----

// ---- attribution and oversize notices ----

fn notice_of(raw: &[u8], binary: bool) -> serde_json::Value {
    mixdog_relay::js::parse(&policy::desktop_oversize_notice(8192, 4096, raw, binary)).expect("a notice is JSON")
}

#[test]
fn a_nested_client_id_in_the_payload_never_attributes_a_refusal() {
    // A payload is attacker-shaped bytes; this one carries a `clientId` field of its own, which a prefix search would route.
    let nested = r#"{\"clientId\":\"aaaaaaaa\"}"#;
    let pad = "y".repeat(8192);
    let first = format!(r#"{{"type":"frame","clientId":"{ID}","data":"{nested}{pad}"}}"#);
    assert_eq!(policy::routed_client_id(first.as_bytes()).as_deref(), Some(ID));
    let hostile = format!(r#"{{"type":"frame","data":"{nested}{pad}","clientId":"{ID}"}}"#);
    let named = policy::routed_client_id(hostile.as_bytes());
    assert_eq!(named.as_deref(), Some(ID));
    assert_ne!(named.as_deref(), Some("aaaaaaaa"));
    assert_eq!(notice_of(hostile.as_bytes(), false)["clientId"], ID);
}

#[test]
fn a_refusal_names_the_client_the_router_itself_would_have_used() {
    let decoy = uuid(0xdec0);
    // Two top-level `clientId` keys: JSON routing keeps the LAST one.
    let hostile = format!(r#"{{"type":"frame","clientId":"{decoy}","clientId":"{ID}","data":"{}"}}"#, "y".repeat(8192));
    assert_eq!(policy::routed_client_id(hostile.as_bytes()).as_deref(), Some(ID));
    assert_ne!(policy::routed_client_id(hostile.as_bytes()).as_deref(), Some(decoy.as_str()));
    let deliverable = format!(r#"{{"type":"frame","clientId":"{decoy}","clientId":"{ID}","data":"ok"}}"#);
    assert_eq!(policy::routed_client_id(deliverable.as_bytes()).as_deref(), Some(ID));
}

#[test]
fn no_padding_length_lets_a_decoy_id_outrank_the_routed_id() {
    let decoy = uuid(0xdec0);
    for padding in [0usize, 600, 4 * 1024, 64 * 1024, 512 * 1024] {
        let frame = format!(r#"{{"type":"frame","clientId":"{decoy}","pad":"{}","clientId":"{ID}","data":"{}"}}"#, "p".repeat(padding), "y".repeat(8192));
        let named = policy::routed_client_id(frame.as_bytes());
        assert_eq!(named.as_deref(), Some(ID), "padding {padding}");
        assert_ne!(named.as_deref(), Some(decoy.as_str()));
    }
    // The authoritative key behind a payload no bounded prefix could hold.
    let trailing = format!(r#"{{"type":"frame","data":"{}","clientId":"{ID}"}}"#, "y".repeat(256 * 1024));
    assert_eq!(policy::routed_client_id(trailing.as_bytes()).as_deref(), Some(ID));
    let data = "y".repeat(8192);
    // A last key the relay could never route with names nobody, never the key that lost.
    let unroutable = format!(r#"{{"type":"frame","clientId":"{ID}","clientId":42,"data":"{data}"}}"#);
    assert_eq!(policy::routed_client_id(unroutable.as_bytes()), None);
    // An escape JSON does not define makes the parser reject the WHOLE frame, so it routes nowhere.
    let bad_escape = format!(r#"{{"type":"frame","pad":"\q","clientId":"{ID}","data":"{data}"}}"#);
    assert_eq!(policy::routed_client_id(bad_escape.as_bytes()), None);
    // Same for a `\u` the parser would refuse: four hex digits or nothing.
    let short_unicode = format!(r#"{{"type":"frame","pad":"\u01","clientId":"{ID}","data":"{data}"}}"#);
    assert_eq!(policy::routed_client_id(short_unicode.as_bytes()), None);
    // A legal escape is still walked through.
    let legal = format!(r#"{{"type":"frame","pad":"A\n\"","clientId":"{ID}","data":"{data}"}}"#);
    assert_eq!(policy::routed_client_id(legal.as_bytes()).as_deref(), Some(ID));
    // A frame that is not one whole JSON object is delivered to nobody, so it is attributed to nobody.
    let truncated = format!(r#"{{"type":"frame","clientId":"{ID}","data":"{data}"#);
    assert_eq!(policy::routed_client_id(truncated.as_bytes()), None);
}

#[test]
fn only_a_whole_json_object_with_a_routing_id_string_is_attributed() {
    let id = |value: &str| format!(r#"{{"clientId":{value}}}"#);
    assert_eq!(policy::routed_client_id(id(&format!("\"{ID}\"")).as_bytes()).as_deref(), Some(ID));
    for value in ["12345678", "null", "true", "[\"12345678\"]", "{}", "\"0000001\"", "\"ABCDEFGH\""] {
        assert_eq!(policy::routed_client_id(id(value).as_bytes()), None, "{value}");
    }
    assert_eq!(policy::routed_client_id(format!("[{{\"clientId\":\"{ID}\"}}]").as_bytes()), None);
    assert_eq!(policy::routed_client_id(format!("\"{ID}\"").as_bytes()), None);
    assert_eq!(policy::routed_client_id(format!("{{\"clientId\":\"{ID}\"}} x").as_bytes()), None);
    assert_eq!(policy::routed_client_id(b""), None);
    assert_eq!(policy::routed_client_id(&[0xff, 0xfe]), None);
    // A frame with whitespace around the object is still the router's frame.
    assert_eq!(policy::routed_client_id(format!(" \n{{\"clientId\":\"{ID}\"}}\t").as_bytes()).as_deref(), Some(ID));
    // Escaped characters inside the id spell the same id.
    assert_eq!(policy::routed_client_id(br#"{"clientId":"abc\u0064ef01"}"#).as_deref(), Some("abcdef01"));
}

#[test]
fn attribution_costs_one_pass_over_the_frame_whatever_shape_it_is() {
    // What attribution must never do is let the SHAPE of a frame buy more work than its bytes did: a search per string is
    // quadratic on millions of short keys (8 MiB of them stalled a relay for over a minute). The bound is loose for an
    // unoptimised build and still far below a quadratic walk; the cost must also track size, not shape.
    let size = 8 * MEGABYTE;
    let decoy = uuid(0xdec0);
    let repeat_to = |unit: &str, total: usize| unit.repeat((total / unit.len()).max(1));
    let shapes: Vec<(&str, String)> = vec![
        ("payload-string", format!(r#"{{"type":"frame","clientId":"{ID}","data":"{}"}}"#, repeat_to("y", size))),
        ("numeric-token", format!(r#"{{"type":"frame","clientId":"{ID}","n":{}}}"#, repeat_to("9", size))),
        ("many-eight-byte-keys", format!(r#"{{"clientId":"{decoy}",{}"clientId":"{ID}","data":"x"}}"#, repeat_to("\"kkkkkkkk\":1,", size))),
        ("many-client-ids", format!(r#"{{"type":"frame",{}"clientId":"{ID}","data":"x"}}"#, repeat_to(&format!("\"clientId\":\"{decoy}\","), size))),
    ];
    let mut timings = Vec::new();
    for (shape, text) in &shapes {
        assert!(text.len() >= size, "{shape} is not a full-size frame");
        let started = Instant::now();
        let named = policy::routed_client_id(text.as_bytes());
        let elapsed = started.elapsed();
        assert_eq!(named.as_deref(), Some(ID), "{shape} named the wrong client");
        assert!(elapsed < Duration::from_secs(20), "{shape} took {elapsed:?}");
        timings.push((*shape, elapsed));
    }
    // The same crafted shape four times as large: one pass costs what the frame weighs.
    let big = format!(r#"{{"clientId":"{decoy}",{}"clientId":"{ID}","data":"x"}}"#, repeat_to("\"kkkkkkkk\":1,", 4 * size));
    let started = Instant::now();
    assert_eq!(policy::routed_client_id(big.as_bytes()).as_deref(), Some(ID));
    let largest = started.elapsed();
    let base = timings.iter().find(|(shape, _)| *shape == "many-eight-byte-keys").map(|(_, t)| *t).unwrap();
    assert!(largest < base.max(Duration::from_millis(50)) * 40, "cost grew from {base:?} to {largest:?} for four times the bytes");
}
