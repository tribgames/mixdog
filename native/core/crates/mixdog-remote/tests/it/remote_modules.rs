//! Behaviour of the relay-facing modules against in-process mocks: identity files (DS-REM-8),
//! leg framing/caps/redial, media windows and crypto, relay push, ICE, and the bridge (LR §9).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use mixdog_remote::bridge::{Bridge, DialError, Dialer, Frame, PhoneSink, ToPhone, UpEvent, Upstream};
use mixdog_remote::identity::{DeviceFiles, Roster, is_owner_only, load_or_create_e2ee_identity, rotate_e2ee_identity};
use mixdog_remote::leg::caps::RelayCaps;
use mixdog_remote::leg::frame::{Payload, decode_binary_frame, encode_binary_frame};
use mixdog_remote::leg::inbound::{Inbound, classify};
use mixdog_remote::leg::redial::Redial;
use mixdog_remote::media::crypto::*;
use mixdog_remote::media::range::{Range, parse_range, window};
use mixdog_remote::push::web::encrypt_web_push_payload;
use mixdog_rt::CancellationToken;
use mixdog_rt::LaneToken;
use serde_json::json;
use tokio::sync::mpsc;

#[test]
fn leg_configs_keep_the_desktop_behavior_and_give_the_hook_leg_its_own() {
    use mixdog_remote::identity::DeviceIdentity;
    use mixdog_remote::leg::{Framing, LegConfig, RelayUrlError, leg_socket_request, validated_relay_url};
    let id = DeviceIdentity { device_id: "abcdef12".into(), device_secret: "0123456789abcdef".into() };
    let desktop = LegConfig::desktop("wss://relay.example".into(), id.clone(), 1024);
    assert_eq!(
        (desktop.path.as_str(), desktop.heartbeat, desktop.stable_reset, desktop.framing),
        ("/desktop", Duration::from_secs(10), Some(Duration::from_secs(30)), Framing::Desktop)
    );
    let hook = LegConfig::hook("wss://relay.example".into(), id.clone(), 1024);
    assert_eq!((hook.path.as_str(), hook.heartbeat, hook.stable_reset, hook.framing), ("/hookleg", Duration::from_secs(25), None, Framing::Raw));
    // Same credential, other path; query and fragment are dropped.
    let (a, auth_a) = leg_socket_request("wss://relay.example/x?y#z", "/desktop", &id).unwrap();
    let (b, auth_b) = leg_socket_request("wss://relay.example/x?y#z", "/hookleg", &id).unwrap();
    assert_eq!((a.as_str(), b.as_str()), ("wss://relay.example/desktop", "wss://relay.example/hookleg"));
    assert_eq!(auth_a, auth_b);
    // Desktop texts keep their periods; the hook texts have none.
    let cases = [
        ("nonsense", "MIXDOG_RELAY_URL is invalid."),
        ("ws://example.com", "MIXDOG_RELAY_URL must use wss://; ws:// is allowed only for loopback development."),
        ("wss://u:p@example.com", "MIXDOG_RELAY_URL must not contain credentials."),
    ];
    for (raw, text) in cases {
        let error: RelayUrlError = validated_relay_url(raw).unwrap_err();
        assert_eq!(error.to_string(), text);
        assert_eq!(error.hook_text(), text.trim_end_matches('.'));
    }
}

#[test]
fn binary_frames_round_trip_and_caps_reset() {
    let id = "0123abcd-ef01";
    let frame = encode_binary_frame(id, b"hi", true, true).unwrap();
    let decoded = decode_binary_frame(&frame).unwrap();
    assert_eq!(decoded.payload, Payload::Text("hi".into()));
    assert!(decoded.droppable);
    assert!(decode_binary_frame(b"junk").is_none());
    let mut caps = RelayCaps::default();
    caps.handle(&json!({"type":"relay-capabilities","binaryFrames":1,"textFrames":1,"maxFrameBytes":1000,"webPush":1,"ice":1}));
    assert!(caps.binary_frames() && caps.web_push() && caps.ice());
    caps.learn_refused_limit(500);
    assert_eq!(caps.frame_limit(), 500);
    caps.reset();
    assert!(!caps.web_push());
    assert!(matches!(classify(json!({"type":"client-open","clientId":"x","browserClientId":"b"})), Inbound::ClientOpen { .. }));
}

#[test]
fn redial_backs_off_and_redials_stalled_handshakes_at_once() {
    let mut redial = Redial::with_share(|| 1.0);
    assert_eq!(redial.after_close(None), Duration::from_secs(1));
    assert_eq!(redial.after_close(None), Duration::from_secs(2));
    redial.on_stable();
    assert_eq!(redial.after_close(Some(4010)), Duration::ZERO);
    assert_eq!(redial.after_close(Some(4010)), Duration::ZERO);
    assert_ne!(redial.after_close(Some(4010)), Duration::ZERO);
}

#[test]
fn media_ranges_windows_and_frames() {
    assert_eq!(parse_range("bytes=10-", 100), Range::Bytes { start: 10, end: 99 });
    assert_eq!(parse_range("bytes=-5", 100), Range::Bytes { start: 95, end: 99 });
    assert_eq!(parse_range("bytes=200-", 100), Range::Unsatisfiable);
    assert_eq!(window(Range::Whole, 10, 1 << 20), Some((0, 9)));
    let key = [7u8; 32];
    let meta = MediaWindowMeta { size: 10, mime: "video/mp4".into(), start: 0, end: 9, version: None };
    let frame = encrypt_media_meta(&key, "a", "original", &meta);
    let mut reader = MediaFrameReader::default();
    let bodies = [reader.push(&frame[..5]).unwrap(), reader.push(&frame[5..]).unwrap()].concat();
    assert_eq!(decrypt_media_meta(&key, "a", "original", 0, &bodies[0]).unwrap(), meta);
    assert!(decrypt_media_meta(&key, "b", "original", 0, &bodies[0]).is_err());
    let seg = encrypt_media_segment(&key, "a", "original", 0, 10, b"0123456789");
    assert_eq!(decrypt_media_segment(&key, "a", "original", 0, 10, &seg[4..]).unwrap(), b"0123456789");
    assert!(decrypt_media_segment(&key, "a", "original", 0, 11, &seg[4..]).is_err());
}

#[test]
fn web_push_payload_is_bounded_and_decryptable_shape() {
    let ua = p256::SecretKey::generate();
    let mut auth = [0u8; 16];
    rand::fill(&mut auth[..]);
    use base64::Engine;
    use p256::elliptic_curve::Generate;
    use p256::elliptic_curve::sec1::ToSec1Point;
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let keys = mixdog_remote::e2ee::WebPushKeys { p256dh: b64.encode(ua.public_key().to_sec1_point(false).as_bytes()), auth: b64.encode(auth) };
    let local = p256::SecretKey::generate();
    let body = encrypt_web_push_payload(&keys, b"hello", [1u8; 16], &local).unwrap();
    assert_eq!(&body[16..20], &4096u32.to_be_bytes());
    assert_eq!(body.len(), 16 + 4 + 1 + 65 + 5 + 1 + 16);
    assert!(encrypt_web_push_payload(&keys, &[0u8; 4000], [1u8; 16], &local).is_err());
}

#[tokio::test]
async fn ice_serves_cache_and_degrades_to_stun() {
    use mixdog_remote::ice::RemoteIceServers;
    let ice = RemoteIceServers::new();
    let issue = json!({"ok":true,"ttlSeconds":7200,"remainingMs":7_200_000,"servers":[
        {"urls":["stun:s.example:3478"]},
        {"urls":["turn:t.example:3478"],"username":"u","credential":"c"}]});
    let first = ice.resolve(|| async { Ok::<_, ()>(Some(issue)) }).await;
    assert_eq!(first.len(), 2);
    let cached = ice.resolve(|| async { Err::<Option<serde_json::Value>, ()>(()) }).await;
    assert_eq!(cached, first);
    ice.invalidate();
    let degraded = ice.resolve(|| async { Err::<Option<serde_json::Value>, ()>(()) }).await;
    assert_eq!(degraded.len(), 1);
    assert_eq!(degraded[0].urls, vec!["stun:s.example:3478".to_owned()]);
}

#[derive(Default)]
struct Fx {
    sent: Vec<serde_json::Value>,
    published: Vec<Option<(String, u64)>>,
    wakes: Vec<u64>,
    /// What a request submitted now is stamped with.
    clock: u64,
}

impl mixdog_remote::pair_code::PairCodeEffects for Fx {
    fn send(&mut self, envelope: serde_json::Value) -> bool {
        self.sent.push(envelope);
        true
    }
    fn publish(&mut self, code: Option<&mixdog_remote::pair_code::PairCodeView>) {
        self.published.push(code.map(|c| (c.code.clone(), c.expires_at)));
    }
    fn wake_at(&mut self, at_ms: u64) {
        self.wakes.push(at_ms);
    }
    fn now_ms(&self) -> u64 {
        self.clock
    }
}

/// `PairCode` with one owner per connection id, each with a lifetime token that a close cancels before its hook runs; the
/// event time of a call is also the clock of its `Fx`.
struct Harness {
    inner: mixdog_remote::pair_code::PairCode,
    owners: std::collections::BTreeMap<u64, mixdog_remote::pair_code::PairOwner>,
}

impl Harness {
    fn new() -> Self {
        Self { inner: mixdog_remote::pair_code::PairCode::new(), owners: Default::default() }
    }
    fn owner(&mut self, id: u64) -> mixdog_remote::pair_code::PairOwner {
        self.owners.entry(id).or_insert_with(|| mixdog_remote::pair_code::PairOwner { id, alive: CancellationToken::new() }).clone()
    }
    fn want(&mut self, fx: &mut Fx, host: &str, now: u64, id: u64) {
        fx.clock = now;
        let owner = self.owner(id);
        self.inner.want(fx, host, now, &owner).unwrap();
    }
    fn renew(&mut self, fx: &mut Fx, host: &str, now: u64) {
        fx.clock = now;
        let owner = self.owner(1);
        self.inner.renew(fx, host, now, &owner).unwrap();
    }
    fn release(&mut self, fx: &mut Fx, id: u64) {
        self.inner.release(fx, id);
    }
    /// The connection ends: its token is cancelled, then the hook runs.
    fn connection_closed(&mut self, fx: &mut Fx, id: u64) {
        self.owner(id).alive.cancel();
        self.inner.connection_closed(fx, id);
    }
    fn on_issued(&mut self, fx: &mut Fx, envelope: &serde_json::Value, now: u64) {
        fx.clock = now;
        self.inner.on_issued(fx, envelope, now);
    }
    fn on_used(&mut self, fx: &mut Fx, envelope: &serde_json::Value) {
        self.inner.on_used(fx, envelope);
    }
    fn on_connected(&mut self, fx: &mut Fx, host: &str, now: u64) {
        fx.clock = now;
        self.inner.on_connected(fx, host, now);
    }
    fn on_tick(&mut self, fx: &mut Fx, now: u64) {
        fx.clock = now;
        self.inner.on_tick(fx, now);
    }
    fn unsupported(&self) -> bool {
        self.inner.unsupported()
    }
}

#[test]
fn a_new_code_request_clears_the_shown_code_until_the_relay_answers() {
    let (mut pc, mut fx) = (Harness::new(), Fx::default());
    pc.want(&mut fx, "PC", 1000, 1);
    let lease = fx.sent[0]["lease"].as_str().unwrap().to_owned();
    pc.on_issued(&mut fx, &json!({"ok":true,"lease":lease,"code":"123456","expiresInMs":300000}), 1000);
    pc.renew(&mut fx, "PC", 2000);
    assert!(pc.inner.current().is_none(), "the old code is not returned while the new one is awaited");
    assert_eq!(fx.published.last(), Some(&None));
    let lease = fx.sent.last().unwrap()["lease"].as_str().unwrap().to_owned();
    pc.on_issued(&mut fx, &json!({"ok":true,"lease":lease,"code":"654321","expiresInMs":300000}), 2500);
    assert_eq!(fx.published.last(), Some(&Some(("654321".into(), 302_500))));
}

#[test]
fn pair_code_is_published_on_change_and_nulled_by_the_ticker_at_expiry() {
    use self::Harness as PairCode;
    let (mut pc, mut fx) = (PairCode::new(), Fx::default());
    pc.want(&mut fx, "PC", 1000, 1);
    let lease = fx.sent[0]["lease"].as_str().unwrap().to_owned();
    pc.want(&mut fx, "PC", 1001, 1);
    assert_eq!(fx.sent.len(), 1, "a request is already outstanding");
    pc.on_issued(&mut fx, &json!({"ok":true,"lease":lease,"code":"123456","expiresInMs":300000}), 1000);
    assert_eq!(fx.published, vec![Some(("123456".into(), 301_000))]);
    assert_eq!(fx.wakes.last(), Some(&271_000), "the renewal lead is the first thing due");
    pc.want(&mut fx, "PC", 299_000, 1);
    pc.on_tick(&mut fx, 300_999);
    assert_eq!(fx.published.len(), 1, "not yet expired");
    pc.on_tick(&mut fx, 301_000);
    assert_eq!(fx.published.last(), Some(&None));
    // renewed, then consumed by its own lease only
    pc.renew(&mut fx, "PC", 301_000);
    let lease = fx.sent.last().unwrap()["lease"].as_str().unwrap().to_owned();
    pc.on_issued(&mut fx, &json!({"ok":true,"lease":lease,"code":"654321","expiresInMs":1000}), 5000);
    pc.on_used(&mut fx, &json!({"lease":"other"}));
    assert_eq!(fx.published.last(), Some(&Some(("654321".into(), 6000))));
    pc.on_used(&mut fx, &json!({"lease":lease}));
    assert_eq!(fx.published.last(), Some(&None));
    // an answer to a lease nobody asked for changes nothing
    let before = fx.published.len();
    pc.on_issued(&mut fx, &json!({"ok":true,"lease":"zzz","code":"111111","expiresInMs":1000}), 5000);
    assert_eq!(fx.published.len(), before);
}

fn requests(fx: &Fx) -> usize {
    fx.sent.iter().filter(|frame| frame["type"] == "pair-code-request").count()
}

/// The relay answers the newest request with `code`.
fn answer(pc: &mut Harness, fx: &mut Fx, code: &str, ttl: u64, now: u64) -> String {
    let lease = fx.sent.iter().rev().find(|frame| frame["type"] == "pair-code-request").unwrap()["lease"].as_str().unwrap().to_owned();
    pc.on_issued(fx, &json!({"ok":true,"lease":lease,"code":code,"expiresInMs":ttl}), now);
    lease
}

fn shown(fx: &Fx) -> Option<String> {
    fx.published.last().cloned().flatten().map(|(code, _)| code)
}

#[test]
fn a_used_code_is_replaced_without_leaving_the_screen_and_a_second_phone_can_pair() {
    use self::Harness as PairCode;
    let (mut pc, mut fx) = (PairCode::new(), Fx::default());
    pc.want(&mut fx, "PC", 0, 1);
    let first = answer(&mut pc, &mut fx, "111111", 300_000, 100);
    pc.on_used(&mut fx, &json!({"lease": first}));
    assert_eq!(shown(&fx), None);
    assert_eq!(fx.wakes.last(), Some(&0), "the replacement is due at once");
    pc.on_tick(&mut fx, 200);
    assert_eq!(requests(&fx), 2);
    let second = answer(&mut pc, &mut fx, "222222", 300_000, 300);
    assert_eq!(shown(&fx).as_deref(), Some("222222"));
    pc.on_used(&mut fx, &json!({"lease": second}));
    pc.on_tick(&mut fx, 400);
    assert_eq!(requests(&fx), 3);
    answer(&mut pc, &mut fx, "333333", 300_000, 500);
    assert_eq!(shown(&fx).as_deref(), Some("333333"));
    assert_eq!(fx.sent.iter().find(|f| f["type"] == "pair-code-request").unwrap()["name"], "PC");
}

#[test]
fn the_next_code_is_asked_before_the_shown_one_expires() {
    use self::Harness as PairCode;
    let (mut pc, mut fx) = (PairCode::new(), Fx::default());
    pc.want(&mut fx, "PC", 0, 1);
    answer(&mut pc, &mut fx, "111111", 300_000, 0);
    assert_eq!(requests(&fx), 1);
    assert_eq!(fx.wakes.last(), Some(&270_000), "the renewal lead is the next thing due, with no further call from the view");
    pc.on_tick(&mut fx, 270_000);
    assert_eq!(requests(&fx), 2);
    assert_eq!(shown(&fx).as_deref(), Some("111111"), "the old code stays up until the new one lands");
    answer(&mut pc, &mut fx, "222222", 300_000, 270_100);
    assert_eq!(shown(&fx).as_deref(), Some("222222"));
    assert!(fx.published.iter().all(Option::is_some), "the screen never showed a gap");
    // The old code's expiry, reached meanwhile, takes nothing away.
    pc.on_tick(&mut fx, 300_000);
    assert_eq!(shown(&fx).as_deref(), Some("222222"));
    // And an open view stays served for ever: each code is replaced ahead of its end.
    pc.on_tick(&mut fx, 540_100);
    assert_eq!(requests(&fx), 3);
    answer(&mut pc, &mut fx, "333333", 300_000, 540_200);
    assert_eq!(shown(&fx).as_deref(), Some("333333"));
    assert!(fx.published.iter().all(Option::is_some), "the screen never showed a gap");
}

#[test]
fn a_silent_relay_ends_as_unsupported_until_a_leg_opens_again() {
    use self::Harness as PairCode;
    let (mut pc, mut fx) = (PairCode::new(), Fx::default());
    pc.want(&mut fx, "PC", 0, 1);
    assert_eq!(fx.wakes.last(), Some(&5_001), "the end of the wait is armed");
    pc.on_tick(&mut fx, 5_000);
    assert!(!pc.unsupported(), "still within the wait");
    pc.on_tick(&mut fx, 5_001);
    assert!(pc.unsupported());
    pc.renew(&mut fx, "PC", 6_000);
    pc.want(&mut fx, "PC", 7_000, 1);
    assert_eq!(requests(&fx), 1, "a relay without codes is not asked again");
    pc.on_connected(&mut fx, "PC", 10_000);
    assert!(!pc.unsupported());
    assert_eq!(requests(&fx), 2);
    pc.on_tick(&mut fx, 15_001);
    assert!(pc.unsupported());
    // A refusal is the same state.
    let (mut pc, mut fx) = (PairCode::new(), Fx::default());
    pc.want(&mut fx, "PC", 0, 1);
    let lease = fx.sent[0]["lease"].as_str().unwrap().to_owned();
    pc.on_issued(&mut fx, &json!({"ok":false,"lease":lease}), 10);
    assert!(pc.unsupported());
}

#[test]
fn a_released_view_is_not_served_any_more() {
    use self::Harness as PairCode;
    let (mut pc, mut fx) = (PairCode::new(), Fx::default());
    pc.want(&mut fx, "PC", 0, 1);
    let lease = answer(&mut pc, &mut fx, "111111", 300_000, 0);
    pc.release(&mut fx, 1);
    assert_eq!(fx.sent.last().unwrap()["type"], "pair-code-clear");
    let (sent, wakes) = (fx.sent.len(), fx.wakes.len());
    pc.on_used(&mut fx, &json!({"lease": lease}));
    pc.on_tick(&mut fx, 10);
    pc.on_tick(&mut fx, 400_000);
    pc.on_connected(&mut fx, "PC", 500_000);
    assert_eq!((fx.sent.len(), fx.wakes.len()), (sent, wakes), "nothing is requested or armed for a view that is gone");
}

#[test]
fn two_views_hold_independently_and_the_last_connection_dropping_ends_the_hold() {
    use self::Harness as PairCode;
    let (mut pc, mut fx) = (PairCode::new(), Fx::default());
    pc.want(&mut fx, "PC", 0, 1);
    pc.want(&mut fx, "PC", 10, 2);
    assert_eq!(requests(&fx), 1, "the second view joins the code in hand");
    answer(&mut pc, &mut fx, "111111", 300_000, 20);
    // One view released, the other's connection untouched: still served.
    pc.release(&mut fx, 1);
    assert_eq!(shown(&fx).as_deref(), Some("111111"));
    assert!(fx.sent.iter().all(|frame| frame["type"] != "pair-code-clear"));
    pc.on_tick(&mut fx, 270_100);
    assert_eq!(requests(&fx), 2, "still renewed for the view that remains");
    // A release by a connection that holds nothing changes nothing.
    pc.release(&mut fx, 9);
    assert_eq!(shown(&fx).as_deref(), Some("111111"));
    // The remaining view's connection drops without a release: the hold ends and the code is withdrawn.
    pc.connection_closed(&mut fx, 2);
    assert_eq!(shown(&fx), None);
    assert_eq!(fx.sent.last().unwrap()["type"], "pair-code-clear");
    let (sent, wakes) = (fx.sent.len(), fx.wakes.len());
    pc.on_tick(&mut fx, 400_000);
    pc.on_connected(&mut fx, "PC", 500_000);
    assert_eq!((fx.sent.len(), fx.wakes.len()), (sent, wakes), "no more codes are minted");
    // The same view reconnecting takes a new hold and is served again.
    pc.want(&mut fx, "PC", 600_000, 3);
    assert_eq!(requests(&fx), 3);
    answer(&mut pc, &mut fx, "222222", 300_000, 600_100);
    assert_eq!(shown(&fx).as_deref(), Some("222222"));
}

#[test]
fn the_last_connection_closing_clears_the_code_and_a_late_issuance_is_ignored() {
    use mixdog_remote::pair_code::NotHeld;
    let (mut h, mut fx) = (Harness::new(), Fx::default());
    let (a, b) = (h.owner(1), h.owner(2));
    h.inner.want(&mut fx, "PC", 0, &a).unwrap();
    h.inner.want(&mut fx, "PC", 0, &b).unwrap();
    let late = fx.sent[0]["lease"].as_str().unwrap().to_owned();
    // The first owner closes while the request is still out; the second stays: its code is still served.
    h.connection_closed(&mut fx, 1);
    assert!(fx.sent.iter().all(|frame| frame["type"] != "pair-code-clear"));
    // The last owner closes: the pending request is dropped and withdrawn, so its answer changes nothing.
    h.connection_closed(&mut fx, 2);
    assert_eq!(fx.sent.last().unwrap()["type"], "pair-code-clear");
    h.on_issued(&mut fx, &json!({"ok":true,"lease":late,"code":"999999","expiresInMs":300000}), 10);
    assert!(fx.published.is_empty(), "a late issuance is not shown");
    // A connection that has already closed cannot take a hold.
    let (sent, wakes) = (fx.sent.len(), fx.wakes.len());
    assert_eq!(h.inner.want(&mut fx, "PC", 20, &a), Err(NotHeld));
    assert_eq!((fx.sent.len(), fx.wakes.len(), fx.published.len()), (sent, wakes, 0));
}

#[test]
fn an_ended_owners_late_renew_does_not_touch_a_surviving_owners_code() {
    use mixdog_remote::pair_code::NotHeld;
    let (mut h, mut fx) = (Harness::new(), Fx::default());
    let (a, b) = (h.owner(1), h.owner(2));
    h.inner.want(&mut fx, "PC", 0, &a).unwrap();
    h.inner.want(&mut fx, "PC", 0, &b).unwrap();
    answer(&mut h, &mut fx, "111111", 300_000, 10);
    h.connection_closed(&mut fx, 1);
    let before = (fx.sent.len(), fx.wakes.len(), fx.published.len());
    assert_eq!(h.inner.renew(&mut fx, "PC", 20, &a), Err(NotHeld), "its connection has closed");
    let stranger = h.owner(7);
    assert_eq!(h.inner.renew(&mut fx, "PC", 20, &stranger), Err(NotHeld), "it holds nothing");
    assert_eq!((fx.sent.len(), fx.wakes.len(), fx.published.len()), before);
    assert_eq!(shown(&fx).as_deref(), Some("111111"));
    // An owner whose connection has ended counts for nothing even before its close hook ran.
    b.alive.cancel();
    h.on_tick(&mut fx, 270_100);
    assert_eq!(requests(&fx), 1, "no renewal for a view that is gone");
    h.connection_closed(&mut fx, 2);
    assert_eq!(shown(&fx), None);
}

#[test]
fn a_request_is_stamped_when_it_is_sent_so_it_gets_its_full_response_timeout() {
    let (mut h, mut fx) = (Harness::new(), Fx::default());
    let a = h.owner(1);
    // The caller's own `now` is long stale (taken before a slow startup); the clock at submission is what counts.
    fx.clock = 50_000;
    h.inner.want(&mut fx, "PC", 0, &a).unwrap();
    assert_eq!(fx.wakes.last(), Some(&55_001));
    h.on_tick(&mut fx, 55_000);
    assert!(!h.unsupported(), "the wait is not over at its full length");
    h.on_tick(&mut fx, 55_001);
    assert!(h.unsupported());
}

/// What a recording `PairCodeEffects` saw, shared with the test.
#[derive(Default)]
struct Seen {
    sent: Vec<serde_json::Value>,
    published: Vec<Option<(String, u64)>>,
}

struct SeenFx(Arc<Mutex<Seen>>);

impl mixdog_remote::pair_code::PairCodeEffects for SeenFx {
    fn send(&mut self, envelope: serde_json::Value) -> bool {
        self.0.lock().unwrap().sent.push(envelope);
        true
    }
    fn publish(&mut self, code: Option<&mixdog_remote::pair_code::PairCodeView>) {
        self.0.lock().unwrap().published.push(code.map(|c| (c.code.clone(), c.expires_at)));
    }
    fn wake_at(&mut self, _: u64) {}
}

fn owner_of(id: u64) -> mixdog_remote::pair_code::PairOwner {
    mixdog_remote::pair_code::PairOwner { id, alive: CancellationToken::new() }
}

fn frames(seen: &Arc<Mutex<Seen>>) -> Vec<String> {
    seen.lock().unwrap().sent.iter().map(|frame| frame["type"].as_str().unwrap().to_owned()).collect()
}

type Startup = tokio::sync::oneshot::Receiver<Result<(), mixdog_remote::access::runtime::RemoteError>>;

async fn startup_of(rx: Startup) -> Result<(), mixdog_remote::access::runtime::RemoteError> {
    rx.await.unwrap()
}

#[derive(Default)]
struct Recorded(Mutex<Vec<(mixdog_protocol::SectionName, Option<String>, serde_json::Value)>>);

impl mixdog_core_api::state::StatePublisher for Recorded {
    fn publish(&self, section: mixdog_protocol::SectionName, key: Option<String>, change: mixdog_core_api::state::SectionChange) {
        let mixdog_core_api::state::SectionChange::Set(bytes) = change else { panic!("inline expected") };
        self.0.lock().unwrap().push((section, key, serde_json::from_slice(&bytes).unwrap()));
    }
}

// ---- bridge (LR §9) ----

struct MockUp {
    peer: String,
    to_core: mpsc::UnboundedSender<Frame>,
    from_core: mpsc::UnboundedReceiver<UpEvent>,
    closed: mpsc::UnboundedSender<(String, u16)>,
}

#[async_trait]
impl Upstream for MockUp {
    async fn send(&mut self, frame: Frame) -> Result<(), DialError> {
        self.to_core.send(frame).map_err(|_| DialError)
    }
    async fn recv(&mut self) -> Option<UpEvent> {
        self.from_core.recv().await
    }
    async fn close(&mut self, code: u16) {
        let _ = self.closed.send((self.peer.clone(), code));
    }
}

type CoreEnd = (mpsc::UnboundedReceiver<Frame>, mpsc::UnboundedSender<UpEvent>);

struct MockDialer {
    cores: mpsc::UnboundedSender<CoreEnd>,
    closed: mpsc::UnboundedSender<(String, u16)>,
    fail: bool,
}

#[async_trait]
impl Dialer for MockDialer {
    async fn dial(&self, peer: &str) -> Result<Box<dyn Upstream>, DialError> {
        if self.fail {
            return Err(DialError);
        }
        let (to_core, core_rx) = mpsc::unbounded_channel();
        let (core_tx, from_core) = mpsc::unbounded_channel();
        let _ = self.cores.send((core_rx, core_tx));
        Ok(Box::new(MockUp { peer: peer.to_owned(), to_core, from_core, closed: self.closed.clone() }))
    }
}

struct MockDialerEvents {
    cores: mpsc::UnboundedReceiver<CoreEnd>,
    closed: mpsc::UnboundedReceiver<(String, u16)>,
}

struct Collect(mpsc::UnboundedSender<ToPhone>);

#[async_trait]
impl PhoneSink for Collect {
    async fn deliver(&self, message: ToPhone) {
        let _ = self.0.send(message);
    }
}

fn mock_dialer(fail: bool) -> (Arc<MockDialer>, MockDialerEvents) {
    let (cores_tx, cores) = mpsc::unbounded_channel();
    let (closed_tx, closed) = mpsc::unbounded_channel();
    (Arc::new(MockDialer { cores: cores_tx, closed: closed_tx, fail }), MockDialerEvents { cores, closed })
}

fn rig(fail: bool) -> (Bridge, MockDialerEvents, mpsc::UnboundedReceiver<ToPhone>) {
    let (dialer, events) = mock_dialer(fail);
    let (tx, rx) = mpsc::unbounded_channel();
    (Bridge::new(dialer, Arc::new(Collect(tx))), events, rx)
}

#[tokio::test]
async fn bridge_tells_the_phone_when_the_core_is_unreachable() {
    let (bridge, _dialer, mut phone) = rig(true);
    bridge.client_open_as("p", 0);
    let ToPhone::Close { code, .. } = phone.recv().await.unwrap() else { panic!("expected close") };
    assert_eq!(code, 1013);
}

/// A core socket whose send never completes, and that reports its send entry and closes.
struct Blocked {
    sending: Arc<tokio::sync::Notify>,
    closed: mpsc::UnboundedSender<()>,
}

#[async_trait]
impl Upstream for Blocked {
    async fn send(&mut self, _: Frame) -> Result<(), DialError> {
        self.sending.notify_one();
        std::future::pending().await
    }
    async fn recv(&mut self) -> Option<UpEvent> {
        std::future::pending().await
    }
    async fn close(&mut self, _: u16) {
        let _ = self.closed.send(());
    }
}

struct BlockedDialer {
    dialed: mpsc::UnboundedSender<()>,
    sending: Arc<tokio::sync::Notify>,
    closed: mpsc::UnboundedSender<()>,
}

#[async_trait]
impl Dialer for BlockedDialer {
    async fn dial(&self, _: &str) -> Result<Box<dyn Upstream>, DialError> {
        let _ = self.dialed.send(());
        Ok(Box::new(Blocked { sending: self.sending.clone(), closed: self.closed.clone() }))
    }
}

/// A target whose dial never finishes: nothing leaves a peer's queue.
struct Stuck;

#[async_trait]
impl Dialer for Stuck {
    async fn dial(&self, _peer: &str) -> Result<Box<dyn Upstream>, DialError> {
        std::future::pending().await
    }
}

fn stuck_bridge(budget: u64) -> Bridge {
    let (tx, _phone) = mpsc::unbounded_channel();
    Bridge::with_frame_budget(Arc::new(Stuck), Arc::new(Collect(tx)), budget)
}

/// The budget check: a phone past 256 frames, past the byte budget, or a phone that takes
/// all of them past 512 frames or twice the budget, is refused at once, never parked behind the queue.
#[tokio::test]
async fn a_phone_over_its_frame_budget_is_refused_not_waited_for() {
    let bridge = stuck_bridge(1 << 20);
    bridge.client_open_as("p1", 0);
    for _ in 0..256 {
        assert!(bridge.from_phone("p1", 0, Frame::Text("x".into())), "within the budget");
    }
    assert!(!bridge.from_phone("p1", 0, Frame::Text("x".into())), "one past 256 frames is refused");
    assert!(bridge.from_phone("nobody", 0, Frame::Text("x".into())), "a peer with no bridge is dropped, not a backlog");

    // Bytes: one peer's budget, then all peers' twice that.
    let bridge = stuck_bridge(100);
    for id in ["a", "b", "c"] {
        bridge.client_open_as(id, 0);
    }
    assert!(bridge.from_phone("a", 0, Frame::Binary(vec![0; 60])));
    assert!(!bridge.from_phone("a", 0, Frame::Binary(vec![0; 41])), "past one peer's byte budget");
    assert!(bridge.from_phone("a", 0, Frame::Binary(vec![0; 40])));
    assert!(bridge.from_phone("b", 0, Frame::Binary(vec![0; 100])));
    assert!(!bridge.from_phone("c", 0, Frame::Binary(vec![0; 1])), "all peers together are at twice the budget");

    // Frames: 512 over all peers.
    let bridge = stuck_bridge(1 << 20);
    for id in ["a", "b", "c"] {
        bridge.client_open_as(id, 0);
    }
    for _ in 0..256 {
        assert!(bridge.from_phone("a", 0, Frame::Text("x".into())));
        assert!(bridge.from_phone("b", 0, Frame::Text("x".into())));
    }
    assert!(!bridge.from_phone("c", 0, Frame::Text("x".into())), "a third peer is refused at 512 frames in all");
}

/// Many phones delivering at once never take more than the 512 frames all together may hold: the last places are won by exactly as
/// many deliveries as there are places.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_deliveries_never_pass_the_total_frame_budget() {
    let bridge = Arc::new(stuck_bridge(1 << 20));
    let ids: Vec<String> = (0..8).map(|n| format!("p{n}")).collect();
    for id in &ids {
        bridge.client_open_as(id, 0);
    }
    let admitted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let workers: Vec<_> = ids
        .into_iter()
        .map(|id| {
            let (bridge, admitted) = (bridge.clone(), admitted.clone());
            std::thread::spawn(move || {
                for _ in 0..200 {
                    if bridge.from_phone(&id, 0, Frame::Text("x".into())) {
                        admitted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                }
            })
        })
        .collect();
    for worker in workers {
        worker.join().unwrap();
    }
    assert_eq!(admitted.load(std::sync::atomic::Ordering::SeqCst), 512, "exactly the 512 places, never one more");
}

struct SlowFor(&'static str, mpsc::UnboundedSender<ToPhone>);

#[async_trait]
impl PhoneSink for SlowFor {
    async fn deliver(&self, message: ToPhone) {
        if matches!(&message, ToPhone::Frame { peer_id, .. } if peer_id == self.0) {
            std::future::pending::<()>().await;
        }
        let _ = self.1.send(message);
    }
}

fn on_lane<R: Send + 'static>(job: impl FnOnce(&mixdog_rt::InLane<mixdog_rt::DurabilityIo>) -> R + Send + 'static) -> R {
    let out = Arc::new(Mutex::new(None));
    let slot = out.clone();
    mixdog_rt::testing::tokens()
        .durability_io
        .submit(&CancellationToken::new(), move |lane| {
            *slot.lock().unwrap() = Some(job(lane));
        })
        .unwrap();
    out.lock().unwrap().take().unwrap()
}
#[tokio::test]
async fn identity_files_are_owner_only_and_rotation_changes_them() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    let (first, second, device_a, device_b, owner_only, queued) = on_lane(move |lane| {
        let first = load_or_create_e2ee_identity(lane, &path).unwrap();
        let again = load_or_create_e2ee_identity(lane, &path).unwrap();
        assert_eq!(first.server_public_key, again.server_public_key);
        let owner_only = is_owner_only(&path.join("e2ee.json")).unwrap();
        // A readable-by-others copy is tightened on the next read, never served as is.
        assert!(load_or_create_e2ee_identity(lane, &path).is_ok());
        let second = rotate_e2ee_identity(lane, &path).unwrap();
        let files = DeviceFiles::new(&path);
        let device_a = files.load_or_create(lane).unwrap();
        let device_b = files.rotate(lane).unwrap();
        let queued = files.load_queue(lane).unwrap();
        (first.server_public_key, second.server_public_key, device_a, device_b, owner_only, queued)
    });
    assert!(owner_only);
    assert_ne!(first, second);
    assert_ne!(device_a.device_id, device_b.device_id);
    assert_eq!(queued, vec![device_a]);
}
#[tokio::test]
async fn a_named_device_file_is_kept_apart_from_the_desktop_registration() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    let (desktop, hook, hook_again, owner_only) = on_lane(move |lane| {
        let desktop = DeviceFiles::new(&path).load_or_create(lane).unwrap();
        let hook_files = DeviceFiles::at(&path, "relay-hook-device.json");
        let hook = hook_files.load_or_create(lane).unwrap();
        let hook_again = DeviceFiles::at(&path, "relay-hook-device.json").load_or_create(lane).unwrap();
        let owner_only = is_owner_only(&path.join("relay-hook-device.json")).unwrap();
        // The desktop file is untouched by the other registration.
        assert_eq!(DeviceFiles::new(&path).load_or_create(lane).unwrap(), desktop);
        (desktop, hook, hook_again, owner_only)
    });
    assert_ne!(desktop, hook);
    assert_eq!(hook, hook_again);
    assert!(owner_only);
}
#[tokio::test]
async fn roster_owes_access_keys_and_survives_reload() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    let key = mixdog_remote::e2ee::generate_claim_key_pair().public_key;
    on_lane(move |lane| {
        let mut roster = Roster::load(lane, &path).unwrap();
        roster.set_controller_key(lane, "c1", &key).unwrap();
        roster.queue_revoke(lane, "c1").unwrap();
        let reloaded = Roster::load(lane, &path).unwrap();
        assert_eq!(reloaded.pending(), vec!["c1".to_owned()]);
        assert_eq!(reloaded.owed_access().keys, vec![key]);
        assert!(!reloaded.repair_required());
    });
}

/// Credential ids as the relay issues them, for the device-book tests.
mod book {
    use mixdog_remote::identity::ClientInfo;
    use serde_json::json;

    pub const X: &str = "0000000a";
    pub const Y: &str = "0000000b";
    pub const GONE: &str = "0000000c";
    pub const LATE: &str = "0000000d";
    pub const STRANGER: &str = "0000000e";
    pub const NEWCOMER: &str = "0000000f";

    /// A row of the relay's listing.
    pub fn listed(id: &str) -> ClientInfo {
        ClientInfo {
            id: id.into(),
            name: String::new(),
            platform: String::new(),
            browser: String::new(),
            created_at: 0,
            last_seen_at: 0,
            online: false,
            pending_removal: false,
        }
    }

    /// The roster an earlier version wrote: the devices it listed, those whose unpair it queued, and the controller keys delivered.
    #[allow(clippy::disallowed_methods, reason = "Test-only fixture written before the roster is loaded.")]
    pub fn earlier_roster(path: &std::path::Path, ids: &[&str], pending: &[&str], controller_keys: &[(&str, String)]) {
        let row = |id: &&str| json!({ "id": id, "name": "", "platform": "", "browser": "", "createdAt": 0, "lastSeenAt": 0 });
        let keys: serde_json::Map<String, serde_json::Value> = controller_keys.iter().map(|(id, key)| ((*id).to_owned(), json!(key))).collect();
        let roster = json!({ "clients": ids.iter().map(row).collect::<Vec<_>>(), "pendingRevokes": pending, "controllerKeys": keys, "repairRequired": false });
        std::fs::write(path.join("clients.json"), roster.to_string()).unwrap();
    }

    /// A device key's public half and the credential id it is approved under.
    pub fn device_key() -> (String, String) {
        let key = mixdog_remote::e2ee::generate_claim_key_pair().public_key;
        let id = mixdog_remote::e2ee::device_key_id(&key).unwrap();
        (key, id)
    }

    /// Puts a directory where `name` is written, so that its reads and writes fail; the file it held is kept aside for [`unblock`].
    #[allow(clippy::disallowed_methods, reason = "Test-only fault.")]
    pub fn block(path: &std::path::Path, name: &str) {
        let file = path.join(name);
        if file.exists() {
            std::fs::rename(&file, path.join("aside")).unwrap();
        }
        std::fs::create_dir(&file).unwrap();
    }

    /// Ends [`block`]: the file is back as it was.
    #[allow(clippy::disallowed_methods, reason = "Test-only fault, undone.")]
    pub fn unblock(path: &std::path::Path, name: &str) {
        std::fs::remove_dir(path.join(name)).unwrap();
        if path.join("aside").exists() {
            std::fs::rename(path.join("aside"), path.join(name)).unwrap();
        }
    }
}

/// The device book an upgrade makes from an earlier version's roster: its devices (not one whose unpair is queued) are paired with
/// no key; a credential it does not hold waits for the relay's first listing, which adds what it names this once, and is unpaired
/// after it. A key binds once and for good, across a reload, and a second key is refused and recorded; an unpair forgets the device
/// whatever the relay confirms, and no listing brings it back; a rotation leaves nothing paired.
#[tokio::test]
async fn the_device_book_binds_each_key_once_and_an_unpair_or_rotation_ends_it() {
    use book::*;
    use mixdog_remote::identity::roster::{Binding, DeviceCheck};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    earlier_roster(&path, &[X, Y, GONE], &[GONE], &[]);
    let key_of = || mixdog_remote::e2ee::generate_claim_key_pair().public_key;
    let (key, other) = (key_of(), key_of());
    on_lane(move |lane| {
        let mut roster = Roster::load_with(lane, &path, true).unwrap();
        assert_eq!(roster.device_check(X), DeviceCheck::Unbound, "paired before device keys");
        assert_eq!(roster.device_check(GONE), DeviceCheck::Unpaired, "its unpair is queued");
        assert_eq!(roster.device_check(LATE), DeviceCheck::NotListedYet, "the roster may have missed it");
        assert_eq!(roster.device_check(""), DeviceCheck::Unpaired);
        assert_eq!(roster.remember(lane, &[listed(X), listed(LATE), listed(GONE)]).unwrap(), [LATE], "taken in once");
        assert_eq!(roster.device_check(LATE), DeviceCheck::Unbound, "the first listing names it");
        assert_eq!(roster.device_check(GONE), DeviceCheck::Unpaired, "a listing does not undo an unpair");
        assert!(roster.remember(lane, &[listed(X), listed(STRANGER)]).unwrap().is_empty());
        assert_eq!(roster.device_check(STRANGER), DeviceCheck::Unpaired, "only the first listing adds devices");
        assert_eq!(roster.device_check(Y), DeviceCheck::Unbound, "a later listing removes none");

        assert_eq!(roster.bind_device(lane, X, &key, 5).unwrap(), Binding::Secured { earlier: true });
        assert_eq!(roster.bind_device(lane, X, &key, 6).unwrap(), Binding::Bound, "the same key again");
        assert_eq!(roster.bind_device(lane, X, &other, 7).unwrap(), Binding::Taken { recorded: true }, "another key");
        assert_eq!(roster.bind_device(lane, STRANGER, &other, 8).unwrap(), Binding::Refused, "not a paired device");
        let mut roster = Roster::load_with(lane, &path, true).unwrap();
        assert_eq!(roster.device_check(X), DeviceCheck::Bound(key.clone()), "the binding outlives a reload");
        let security = roster.security();
        let shown = &security[X];
        assert_eq!((shown.state, shown.secured_at, shown.refused_at), ("secured", Some(5), Some(7)), "secured, and the refusal kept");
        assert_eq!(security[Y].state, "open");
        assert_eq!(roster.device_check(STRANGER), DeviceCheck::Unpaired, "the first listing stays taken in");

        roster.queue_revoke(lane, X).unwrap();
        let revocation = roster.revocation(X).unwrap();
        roster.applied(lane, X, revocation).unwrap();
        assert_eq!(roster.pending(), [String::from(GONE)], "the relay confirmed it: nothing of it is queued");
        assert_eq!(roster.device_check(X), DeviceCheck::Unpaired, "unpaired, the relay's confirmation or not");
        assert_eq!(roster.bind_device(lane, X, &key, 9).unwrap(), Binding::Refused, "its old key binds nothing");
        assert!(roster.remember(lane, &[listed(X), listed(Y)]).unwrap().is_empty());
        assert_eq!(roster.device_check(X), DeviceCheck::Unpaired, "a listing that names it again pairs nothing");
        assert_eq!(roster.device_check(Y), DeviceCheck::Unbound, "the other device is untouched");

        roster.clear(lane).unwrap();
        for id in [X, Y, LATE] {
            assert_eq!(roster.device_check(id), DeviceCheck::Unpaired, "nothing is paired after a rotation");
        }
    });
}

/// An approval here pairs nothing by itself: the credential is approved, with the digest of the secret sealed to its claimant, until
/// the key whose id it is binds (the hello that presents the secret: `clients/table.rs`). An approval of an unpaired credential, an
/// id the relay can put in another phone's claim, leaves it refused as unpaired by every other check and its unpair queued; the
/// confirmation withdraws the unpair and binds the key. A device already paired keeps how it is taken; a rotation ends an approval.
#[tokio::test]
async fn an_approval_is_final_only_once_its_device_key_confirms_it() {
    use book::*;
    use mixdog_remote::e2ee::approval_secret;
    use mixdog_remote::identity::roster::{Binding, DeviceCheck};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    earlier_roster(&path, &[X], &[], &[]);
    let (key, approved) = device_key();
    let (other, _) = device_key();
    on_lane(move |lane| {
        let mut roster = Roster::load_with(lane, &path, true).unwrap();
        roster.remember(lane, &[listed(X)]).unwrap();
        // Paired here once, then unpaired, its unpair not confirmed by the relay.
        let (_, first) = approval_secret();
        roster.approved(lane, &approved, &first, 1).unwrap();
        assert_eq!(roster.bind_device(lane, &approved, &key, 2).unwrap(), Binding::Secured { earlier: false });
        roster.queue_revoke(lane, &approved).unwrap();
        assert_eq!(roster.device_check(&approved), DeviceCheck::Unpaired);

        // The user approves a claim the relay put that id in.
        let (_, digest) = approval_secret();
        roster.approved(lane, &approved, &digest, 3).unwrap();
        assert_eq!(roster.device_check(&approved), DeviceCheck::Approved(vec![digest.clone()]), "only its secret can confirm it");
        assert_eq!(roster.pending(), [approved.clone()], "its unpair is still queued");
        let reloaded = Roster::load_with(lane, &path, true).unwrap();
        assert_eq!(reloaded.device_check(&approved), DeviceCheck::Approved(vec![digest.clone()]), "written before it was sent");
        assert_eq!(roster.bind_device(lane, &approved, &other, 4).unwrap(), Binding::Taken { recorded: true }, "no other key binds it");

        // The phone that opened that approval confirms it.
        assert_eq!(roster.bind_device(lane, &approved, &key, 5).unwrap(), Binding::Secured { earlier: false });
        assert_eq!(roster.device_check(&approved), DeviceCheck::Bound(key.clone()));
        assert!(roster.pending().is_empty() && roster.revocation(&approved).is_none(), "the unpair is withdrawn");
        assert_eq!(Roster::load_with(lane, &path, true).unwrap().device_check(&approved), DeviceCheck::Bound(key.clone()), "and written");

        let (_, again) = approval_secret();
        roster.approved(lane, &approved, &again, 6).unwrap();
        assert_eq!(roster.device_check(&approved), DeviceCheck::Bound(key.clone()), "approving a paired device again keeps its key");
        roster.approved(lane, X, &again, 7).unwrap();
        assert_eq!(roster.device_check(X), DeviceCheck::Unbound, "and keeps a device paired before device keys as it is");

        let (_, pending) = device_key();
        roster.approved(lane, &pending, &again, 8).unwrap();
        roster.clear(lane).unwrap();
        assert_eq!(roster.device_check(&pending), DeviceCheck::Unpaired, "a rotation ends an approval not confirmed yet");
    });
}

/// A rollback to an earlier version leaves the device book alone (that version never touches its file); the roster it rewrote is
/// taken in once this version runs again: a device it paired meanwhile is a device paired before device keys, one it no longer lists
/// is unpaired, a key bound before stays bound, and a device this version unpaired stays unpaired even though the earlier version's
/// roster names it again.
#[tokio::test]
async fn a_rollback_keeps_the_device_book_and_its_roster_is_taken_in_once() {
    use book::*;
    use mixdog_remote::identity::roster::{Binding, DeviceCheck};
    let (kept, dropped, former) = (X, Y, GONE);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    earlier_roster(&path, &[kept, dropped, former], &[], &[]);
    let key = mixdog_remote::e2ee::generate_claim_key_pair().public_key;
    let book = path.join("devices.json");
    on_lane(move |lane| {
        let mut roster = Roster::load_with(lane, &path, true).unwrap();
        roster.remember(lane, &[listed(kept), listed(dropped), listed(former)]).unwrap();
        assert_eq!(roster.bind_device(lane, kept, &key, 1).unwrap(), Binding::Secured { earlier: true });
        roster.queue_revoke(lane, former).unwrap();
        let revocation = roster.revocation(former).unwrap();
        roster.applied(lane, former, revocation).unwrap();
        let written: serde_json::Value = serde_json::from_slice(&std::fs::read(path.join("clients.json")).unwrap()).unwrap();
        assert_eq!(written["deviceBook"], true, "this version marks the roster it writes");
        let book_before = std::fs::read(&book).unwrap();

        // The earlier version: its listing names `former` again (a relay that lists an unpaired credential), no longer names
        // `dropped`, and names `newcomer`, which it paired; it writes the roster without the mark and never opens the book.
        earlier_roster(&path, &[kept, former, NEWCOMER], &[], &[]);
        assert_eq!(std::fs::read(&book).unwrap(), book_before);

        let mut roster = Roster::load_with(lane, &path, true).unwrap();
        assert_eq!(roster.device_check(kept), DeviceCheck::Bound(key.clone()), "its key stays bound across the rollback");
        assert_eq!(roster.device_check(former), DeviceCheck::Unpaired, "unpaired here, whatever the earlier roster names");
        assert_eq!(roster.device_check(dropped), DeviceCheck::Unpaired, "unpaired while rolled back");
        assert_eq!(roster.device_check(NEWCOMER), DeviceCheck::Unbound, "paired while rolled back, before device keys");
        assert!(roster.remember(lane, &[listed(kept), listed(former), listed(NEWCOMER), listed(dropped)]).unwrap().is_empty());
        assert_eq!(roster.device_check(dropped), DeviceCheck::Unpaired, "and no listing after brings one back");
        let reloaded = Roster::load_with(lane, &path, true).unwrap();
        assert_eq!(reloaded.device_check(NEWCOMER), DeviceCheck::Unbound, "taken in once and written");
    });
}

/// A write of the device book or the roster that fails leaves memory saying what the files say, so a start finds the devices the
/// PC last showed: a reset whose roster cannot be written beside an earlier version's roster (a start would take its devices back
/// in from that roster, but for the book naming them), an unpair whose book cannot be written, and a confirmation that must withdraw
/// a queued unpair while the roster cannot be written (the device stays approved, its unpair queued).
#[tokio::test]
async fn a_failed_write_leaves_memory_and_disk_with_the_same_devices() {
    use book::*;
    use mixdog_remote::e2ee::approval_secret;
    use mixdog_remote::identity::roster::DeviceCheck;
    let fresh = || {
        let dir = tempfile::tempdir().unwrap();
        earlier_roster(dir.path(), &[X, Y], &[], &[]);
        dir
    };
    let (reset, unpair, confirm) = (fresh(), fresh(), fresh());
    let (reset_path, unpair_path, confirm_path) = (reset.path().to_path_buf(), unpair.path().to_path_buf(), confirm.path().to_path_buf());
    let (key, approved) = device_key();
    on_lane(move |lane| {
        let mut roster = Roster::load_with(lane, &reset_path, true).unwrap();
        block(&reset_path, "clients.json");
        assert!(roster.clear(lane).is_err());
        unblock(&reset_path, "clients.json");
        assert_eq!(roster.device_check(Y), DeviceCheck::Unpaired, "the book's part of the reset is in force");
        assert_eq!(Roster::load_with(lane, &reset_path, true).unwrap().device_check(Y), DeviceCheck::Unpaired, "and a start finds it");

        let mut roster = Roster::load_with(lane, &unpair_path, true).unwrap();
        block(&unpair_path, "devices.json");
        assert!(roster.queue_revoke(lane, Y).is_err());
        unblock(&unpair_path, "devices.json");
        assert_eq!(roster.device_check(Y), DeviceCheck::Unbound, "the unpair not written is not in force");
        assert_eq!(Roster::load_with(lane, &unpair_path, true).unwrap().device_check(Y), DeviceCheck::Unbound, "nor on disk");

        let mut roster = Roster::load_with(lane, &confirm_path, true).unwrap();
        let (_, digest) = approval_secret();
        roster.queue_revoke(lane, &approved).unwrap();
        roster.approved(lane, &approved, &digest, 1).unwrap();
        block(&confirm_path, "clients.json");
        assert!(roster.bind_device(lane, &approved, &key, 2).is_err());
        unblock(&confirm_path, "clients.json");
        let approval = DeviceCheck::Approved(vec![digest.clone()]);
        assert_eq!((roster.device_check(&approved), roster.pending()), (approval.clone(), vec![approved.clone()]), "still approved, unpair queued");
        let reloaded = Roster::load_with(lane, &confirm_path, true).unwrap();
        assert_eq!((reloaded.device_check(&approved), reloaded.pending()), (approval, vec![approved.clone()]), "as on disk");
    });
}

/// The device book is never made again from the relay's roster in place of one it cannot read or no longer has: a book that cannot
/// be read fails the load and is not written over (its binding is there once it can be read); one that is damaged, or gone from
/// beside a roster this version wrote, pairs nothing (a device it held unpaired is not paired again, a bound one not opened to the
/// pairing secret) and asks for the pairing reset.
#[tokio::test]
async fn a_book_that_cannot_be_read_or_is_lost_is_not_made_again_from_the_relays_roster() {
    use book::*;
    use mixdog_remote::identity::roster::DeviceCheck;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    earlier_roster(&path, &[X, Y, GONE], &[], &[]);
    let key = mixdog_remote::e2ee::generate_claim_key_pair().public_key;
    on_lane(move |lane| {
        let mut roster = Roster::load_with(lane, &path, true).unwrap();
        roster.remember(lane, &[listed(X), listed(Y), listed(GONE)]).unwrap();
        roster.bind_device(lane, X, &key, 1).unwrap();
        roster.queue_revoke(lane, GONE).unwrap();
        let revocation = roster.revocation(GONE).unwrap();
        roster.applied(lane, GONE, revocation).unwrap();
        // The relay still lists the unpaired device; the roster this version writes keeps its listing.
        roster.remember(lane, &[listed(X), listed(Y), listed(GONE)]).unwrap();
        let book = std::fs::read(path.join("devices.json")).unwrap();

        block(&path, "devices.json");
        assert!(Roster::load_with(lane, &path, true).is_err(), "a book that cannot be read fails the load");
        unblock(&path, "devices.json");
        assert_eq!(std::fs::read(path.join("devices.json")).unwrap(), book, "and nothing was written over it");
        let roster = Roster::load_with(lane, &path, true).unwrap();
        assert_eq!(roster.device_check(X), DeviceCheck::Bound(key.clone()), "its binding is there");
        assert!(!roster.repair_required());

        std::fs::remove_file(path.join("devices.json")).unwrap();
        let lost = Roster::load_with(lane, &path, true).unwrap();
        for id in [X, Y, GONE] {
            assert_eq!(lost.device_check(id), DeviceCheck::Unpaired, "a lost book pairs nothing from the relay's roster");
        }
        assert!(lost.repair_required(), "and asks for the pairing reset");

        std::fs::write(path.join("devices.json"), b"{ not json").unwrap();
        let damaged = Roster::load_with(lane, &path, true).unwrap();
        assert_eq!(damaged.device_check(X), DeviceCheck::Unpaired, "a damaged book pairs nothing either");
        assert!(damaged.repair_required());
        assert!(path.join("devices.json.corrupt").exists(), "its bytes are kept aside");
    });
}

/// Every lost or damaged book ends in the pairing reset, whatever the roster beside it says: one lost after a rollback to an earlier
/// version rewrote the roster without this version's mark (the next start must not take that roster for an upgrade's), and a file
/// that is no book this version wrote (`{}`, every member missing), which would otherwise wait for the relay's first listing again.
#[tokio::test]
async fn a_book_lost_after_a_rollback_or_left_empty_reaches_the_pairing_reset_too() {
    use book::*;
    use mixdog_remote::identity::roster::DeviceCheck;
    let (rolled, emptied) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (rolled_path, emptied_path, _keep) = (rolled.path().to_path_buf(), emptied.path().to_path_buf(), (rolled, emptied));
    let key = mixdog_remote::e2ee::generate_claim_key_pair().public_key;
    on_lane(move |lane| {
        earlier_roster(&rolled_path, &[X, Y], &[], &[]);
        let mut roster = Roster::load_with(lane, &rolled_path, true).unwrap();
        roster.remember(lane, &[listed(X), listed(Y)]).unwrap();
        roster.bind_device(lane, X, &key, 1).unwrap();
        roster.queue_revoke(lane, Y).unwrap();
        // Rolled back: the earlier version rewrites the roster without the mark (its relay still lists both); the book is lost.
        earlier_roster(&rolled_path, &[X, Y], &[], &[]);
        std::fs::remove_file(rolled_path.join("devices.json")).unwrap();
        let lost = Roster::load_with(lane, &rolled_path, true).unwrap();
        assert_eq!(lost.device_check(X), DeviceCheck::Unpaired, "a bound device is not opened to the pairing secret");
        assert_eq!(lost.device_check(Y), DeviceCheck::Unpaired, "an unpaired one is not paired again");
        assert!(lost.repair_required(), "the pairing reset follows");

        earlier_roster(&emptied_path, &[X], &[], &[]);
        Roster::load_with(lane, &emptied_path, true).unwrap().remember(lane, &[listed(X)]).unwrap();
        std::fs::write(emptied_path.join("devices.json"), b"{}").unwrap();
        let mut damaged = Roster::load_with(lane, &emptied_path, true).unwrap();
        assert!(damaged.repair_required(), "a book with none of its members is damaged");
        assert!(emptied_path.join("devices.json.corrupt").exists(), "and kept aside");
        assert!(damaged.remember(lane, &[listed(X), listed(STRANGER)]).unwrap().is_empty(), "no listing is believed again");
        assert_eq!(damaged.device_check(STRANGER), DeviceCheck::Unpaired);
    });
}

/// An unpair whose book is written but whose roster cannot be is in force: the device is unpaired, its revocation queued and its
/// controller key owed in memory, and a start, which finds neither in the roster, queues them again from the book.
#[tokio::test]
async fn an_unpair_the_book_holds_is_in_force_when_the_roster_after_it_cannot_be_written() {
    use book::*;
    use mixdog_remote::identity::roster::DeviceCheck;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    let key = mixdog_remote::e2ee::generate_claim_key_pair().public_key;
    earlier_roster(&path, &[X, Y], &[], &[(Y, key.clone())]);
    on_lane(move |lane| {
        let mut roster = Roster::load_with(lane, &path, true).unwrap();
        roster.remember(lane, &[listed(X), listed(Y)]).unwrap();
        block(&path, "clients.json");
        roster.queue_revoke(lane, Y).expect("in force: the book holds it");
        unblock(&path, "clients.json");
        assert_eq!(roster.device_check(Y), DeviceCheck::Unpaired);
        assert_eq!((roster.pending(), roster.revocation(Y).is_some()), (vec![Y.to_owned()], true), "its revocation is queued");
        assert_eq!(roster.owed_access().keys, [key.clone()], "its controller key is owed");

        let reloaded = Roster::load_with(lane, &path, true).unwrap();
        assert_eq!(reloaded.device_check(Y), DeviceCheck::Unpaired, "a start finds it unpaired");
        assert_eq!((reloaded.pending(), reloaded.revocation(Y).is_some()), (vec![Y.to_owned()], true), "and queues its revocation again");
        assert_eq!(reloaded.owed_access().keys, [key], "and owes its key");
        assert_eq!(reloaded.device_check(X), DeviceCheck::Unbound, "the other device is untouched");
    });
}

/// Only an id an unpair can name is ever taken in: from an earlier version's roster (listed, or a controller key's), or from the
/// relay's first listing. Every device the book holds can be removed again.
#[tokio::test]
async fn an_id_no_unpair_could_name_is_never_taken_in() {
    use book::*;
    use mixdog_remote::identity::roster::DeviceCheck;
    const MALFORMED: &str = "Not A Credential!";
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    let controller = mixdog_remote::e2ee::generate_claim_key_pair().public_key;
    earlier_roster(&path, &[X, MALFORMED], &[], &[("also not one", controller)]);
    on_lane(move |lane| {
        let mut roster = Roster::load_with(lane, &path, true).unwrap();
        assert_eq!(roster.device_check(X), DeviceCheck::Unbound);
        for id in [MALFORMED, "also not one"] {
            assert_eq!(roster.device_check(id), DeviceCheck::NotListedYet, "not taken in from the roster");
        }
        assert_eq!(roster.remember(lane, &[listed(X), listed("zz-not-hex")]).unwrap(), Vec::<String>::new(), "nor from the first listing");
        assert_eq!(roster.device_check("zz-not-hex"), DeviceCheck::Unpaired);
        assert_eq!(roster.list().iter().map(|row| row.id.as_str()).collect::<Vec<_>>(), [X], "only what the book holds is listed");
    });
    let rows = mixdog_remote::clients::parse_client_list(&json!([{ "id": "0000000a" }, { "id": "Not A Credential!" }, { "id": "" }]));
    assert_eq!(rows.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(), ["0000000a", "Not A Credential!"], "parsed as 1.5.5 parses it");
    let kept: Vec<&str> = rows.iter().map(|row| row.id.as_str()).filter(|id| mixdog_remote::clients::is_credential_id(id)).collect();
    assert_eq!(kept, ["0000000a"], "what a runtime with device keys on keeps of the relay's listing");
}

/// A device upgraded from an earlier version that never wrote a roster (its E2EE identity says phones may be paired) waits for the
/// relay's first listing, which takes it in, rather than being refused for good; a new install, which has paired nothing, takes no
/// device from any listing, and says so on disk before an identity exists to say otherwise.
#[tokio::test]
async fn an_upgrade_without_a_roster_takes_in_the_first_listing_and_a_new_install_none() {
    use book::*;
    use mixdog_remote::identity::roster::DeviceCheck;
    let (upgraded, fresh) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (upgraded, fresh_path, _keep) = (upgraded.path().to_path_buf(), fresh.path().to_path_buf(), (upgraded, fresh));
    on_lane(move |lane| {
        load_or_create_e2ee_identity(lane, &upgraded).unwrap();
        let mut roster = Roster::load_with(lane, &upgraded, true).unwrap();
        assert_eq!(roster.device_check(X), DeviceCheck::NotListedYet, "not refused before the relay's listing");
        assert_eq!(roster.remember(lane, &[listed(X)]).unwrap(), [X], "taken in from it");
        assert_eq!(Roster::load_with(lane, &upgraded, true).unwrap().device_check(X), DeviceCheck::Unbound);

        let mut roster = Roster::load_with(lane, &fresh_path, true).unwrap();
        assert_eq!(roster.device_check(X), DeviceCheck::Unpaired, "a new install has paired nothing");
        load_or_create_e2ee_identity(lane, &fresh_path).unwrap();
        let mut reloaded = Roster::load_with(lane, &fresh_path, true).unwrap();
        assert!(reloaded.remember(lane, &[listed(X)]).unwrap().is_empty(), "once its identity exists too");
        assert!(roster.remember(lane, &[listed(X)]).unwrap().is_empty());
        assert_eq!(reloaded.device_check(X), DeviceCheck::Unpaired);
    });
}

/// The paired-device list is the book's: a device the relay leaves out of its listing is still shown (with no name), one whose
/// unpair is queued is shown as being removed, and one the relay lists that is not paired here is not shown.
#[tokio::test]
async fn the_paired_device_list_shows_what_the_book_holds_whatever_the_relay_lists() {
    use book::*;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    earlier_roster(&path, &[X, Y, GONE], &[], &[]);
    on_lane(move |lane| {
        let mut roster = Roster::load_with(lane, &path, true).unwrap();
        let named = |id: &str, name: &str| mixdog_remote::identity::ClientInfo { name: name.into(), ..listed(id) };
        roster.remember(lane, &[named(X, "Pixel"), named(Y, "iPad"), named(GONE, "Old")]).unwrap();
        roster.queue_revoke(lane, GONE).unwrap();
        // The relay hides Y, still paired here, and lists a stranger.
        roster.remember(lane, &[named(X, "Pixel"), named(GONE, "Old"), named(STRANGER, "Relay's own")]).unwrap();
        let shown: Vec<(String, String, bool)> = roster.list().into_iter().map(|row| (row.id, row.name, row.pending_removal)).collect();
        assert_eq!(shown, [(X.to_owned(), "Pixel".to_owned(), false), (GONE.to_owned(), "Old".to_owned(), true), (Y.to_owned(), String::new(), false)]);
    });
}
#[test]
fn remote_section_publishes_the_whole_value_at_start_and_on_every_change() {
    use mixdog_remote::pair_code::PairCodeView;
    use mixdog_remote::section::{RemoteSection, RemoteSectionValue};
    let recorded = Arc::new(Recorded::default());
    let section = RemoteSection::new(recorded.clone(), RemoteSectionValue::default());
    {
        let log = recorded.0.lock().unwrap();
        assert_eq!(log.len(), 1, "first publish at startup");
        assert_eq!(log[0].0, mixdog_protocol::SectionName::Remote);
        assert_eq!(log[0].2["pairCode"], serde_json::Value::Null);
        for member in ["info", "settings", "claims", "clients", "controllerKeys", "owedKeys", "pairCode"] {
            assert!(log[0].2.get(member).is_some(), "{member} missing from the whole value");
        }
    }
    section.update(|v| v.settings = json!({"enabled": true}));
    section.set_pair_code(Some(&PairCodeView { code: "123456".into(), expires_at: 9000 }));
    section.set_pair_code(Some(&PairCodeView { code: "123456".into(), expires_at: 9000 }));
    section.set_pair_code(None);
    let log = recorded.0.lock().unwrap();
    assert_eq!(log.len(), 4, "an unchanged value is not republished");
    assert_eq!(log[2].2["pairCode"], json!({"code":"123456","expiresAt":9000}));
    assert_eq!(log[2].2["settings"], json!({"enabled": true}), "a pair-code change carries the rest of the section");
    assert_eq!(log[3].2["pairCode"], serde_json::Value::Null);
}
async fn next_event<T>(what: &str, rx: &mut mpsc::UnboundedReceiver<T>) -> T {
    mixdog_rt::time::timeout(Duration::from_secs(5), rx.recv()).await.unwrap_or_else(|_| panic!("{what}")).unwrap_or_else(|| panic!("{what}: channel closed"))
}
#[tokio::test(start_paused = true)]
async fn bridge_is_byte_transparent_and_forwards_core_close() {
    let (bridge, mut dialer, mut phone) = rig(false);
    bridge.client_open_as("p1", 0);
    let frames = [Frame::Text("{\"a\":1} \u{1F600}".into()), Frame::Binary(vec![0, 255, 1]), Frame::Text(String::new())];
    for frame in &frames {
        assert!(bridge.from_phone("p1", 0, frame.clone()));
    }
    let (mut core_rx, core_tx) = next_event("core dialed", &mut dialer.cores).await;
    for frame in &frames {
        assert_eq!(&next_event("core received frame", &mut core_rx).await, frame);
        core_tx.send(UpEvent::Frame(frame.clone())).unwrap();
        assert_eq!(next_event("phone received frame", &mut phone).await, ToPhone::Frame { peer_id: "p1".into(), generation: 0, frame: frame.clone() });
    }
    core_tx.send(UpEvent::Closed { code: 4002, reason: "version".into() }).unwrap();
    assert_eq!(
        next_event("phone received close", &mut phone).await,
        ToPhone::Close { peer_id: "p1".into(), generation: 0, code: 4002, reason: "version".into() }
    );
}
#[tokio::test(start_paused = true)]
async fn bridge_closes_on_client_close_revoke_leg_loss_and_target_change() {
    let (bridge, mut dialer, mut phone) = rig(false);
    // Keep core ends alive so `MockUp::recv()` stays open until the bridge closes the socket.
    let mut live_cores = Vec::new();
    for id in ["a", "b", "c"] {
        bridge.client_open_as(id, 0);
    }
    for _ in 0..3 {
        live_cores.push(next_event("core dialed", &mut dialer.cores).await);
    }
    assert!(bridge.close_peer("a", 0));
    let (closed_peer, _) = next_event("peer a closed", &mut dialer.closed).await;
    assert_eq!(closed_peer, "a");
    assert_eq!(bridge.peer_count(), 2);
    bridge.close_all();
    let mut remaining = [next_event("remaining peer 1 closed", &mut dialer.closed).await.0, next_event("remaining peer 2 closed", &mut dialer.closed).await.0];
    remaining.sort();
    assert_eq!(remaining, ["b", "c"]);
    assert_eq!(bridge.peer_count(), 0);
    bridge.client_open_as("d", 0);
    live_cores.push(next_event("peer d dialed", &mut dialer.cores).await);
    let (other, _, _) = rig(false);
    drop(other);
    let (failing, _failing_events) = mock_dialer(true);
    bridge.set_target(failing);
    let (closed_peer, _) = next_event("peer d closed on target change", &mut dialer.closed).await;
    assert_eq!(closed_peer, "d");
    assert_eq!(bridge.peer_count(), 0);
    bridge.client_open_as("e", 0);
    let ToPhone::Close { peer_id, code, .. } = next_event("peer e refused", &mut phone).await else { panic!("expected close") };
    assert_eq!((peer_id.as_str(), code), ("e", 1013));
}
/// A socket blocked in its send is closed when the peer is reopened, and nothing it later does can close the replacement: the old
/// open is no longer the peer's, which is what a sink checks before it acts on a close.
#[tokio::test(start_paused = true)]
async fn a_blocked_old_socket_is_closed_on_reopen_and_its_open_is_no_longer_current() {
    let (dialed_tx, mut dialed) = mpsc::unbounded_channel();
    let sending = Arc::new(tokio::sync::Notify::new());
    let (closed_tx, mut closed) = mpsc::unbounded_channel();
    let (tx, mut phone) = mpsc::unbounded_channel();
    let bridge = Bridge::new(Arc::new(BlockedDialer { dialed: dialed_tx, sending: sending.clone(), closed: closed_tx }), Arc::new(Collect(tx)));
    bridge.client_open_as("p1", 0);
    next_event("initial open dialed", &mut dialed).await;
    assert!(bridge.from_phone("p1", 0, Frame::Text("x".into())));
    mixdog_rt::time::timeout(Duration::from_secs(5), sending.notified()).await.expect("blocked send entered");
    assert!(bridge.is_current("p1", 0));
    bridge.client_open_as("p1", 1);
    next_event("the blocked send did not keep the old socket open", &mut closed).await;
    next_event("replacement open dialed", &mut dialed).await;
    assert!(closed.try_recv().is_err(), "only the old socket was closed");
    assert!(!bridge.is_current("p1", 0) && bridge.is_current("p1", 1));
    assert!(phone.try_recv().is_err(), "the retired open reported nothing to the phone");
}
/// A frame the core has taken frees its place: a phone that keeps up is never refused.
#[tokio::test(start_paused = true)]
async fn the_budget_is_freed_as_the_core_takes_frames() {
    let (bridge, mut dialer, _phone) = rig(false);
    bridge.client_open_as("p1", 0);
    let (mut core_rx, _core_tx) = next_event("core dialed", &mut dialer.cores).await;
    for _ in 0..3 {
        for _ in 0..200 {
            assert!(bridge.from_phone("p1", 0, Frame::Text("x".into())));
        }
        for _ in 0..200 {
            next_event("core took frame", &mut core_rx).await;
        }
    }
}
#[tokio::test(start_paused = true)]
async fn a_stalled_phone_does_not_delay_another() {
    let (dialer, mut events) = mock_dialer(false);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let bridge = Bridge::new(dialer, Arc::new(SlowFor("slow", tx)));
    bridge.client_open_as("slow", 0);
    let (_, slow_tx) = next_event("slow peer dialed", &mut events.cores).await;
    bridge.client_open_as("fast", 0);
    let (_, fast_tx) = next_event("fast peer dialed", &mut events.cores).await;
    for _ in 0..3 {
        slow_tx.send(UpEvent::Frame(Frame::Text("x".into()))).unwrap();
    }
    fast_tx.send(UpEvent::Frame(Frame::Text("y".into()))).unwrap();
    let got = mixdog_rt::time::timeout(Duration::from_secs(2), rx.recv()).await.unwrap().unwrap();
    assert_eq!(got, ToPhone::Frame { peer_id: "fast".into(), generation: 0, frame: Frame::Text("y".into()) });
}

/// A runtime that never starts (the tests give `pair_code_after` the startup it waits for), over a recording pair-code effects.
fn pair_runtime(dir: &std::path::Path) -> (mixdog_remote::access::runtime::RemoteRuntime, Arc<Mutex<Seen>>) {
    use mixdog_remote::access::runtime::{LegLink, RemoteRuntime, RuntimeConfig};
    use mixdog_remote::access::settings::AccessSettings;
    use mixdog_remote::registry::DeviceRegistry;
    use mixdog_remote::section::{RemoteSection, RemoteSectionValue};
    let seen = Arc::new(Mutex::new(Seen::default()));
    let cfg = RuntimeConfig {
        dir: dir.to_path_buf(),
        relay_url: Some("ws://127.0.0.1:9".to_owned()),
        app_version: None,
        durability: mixdog_rt::testing::tokens().durability_io,
        cpu_bulk: mixdog_rt::testing::tokens().cpu_bulk,
        dialer: Arc::new(crate::common::NoDial),
        registry: Arc::new(DeviceRegistry::default()),
        section: Arc::new(RemoteSection::new(Arc::new(crate::common::Silent), RemoteSectionValue::default())),
        settings: Arc::new(AccessSettings::new(dir.to_path_buf(), Arc::new(|| "PC".to_owned()))),
        link: LegLink::default(),
        events: Arc::new(crate::common::Quiet),
    };
    let handle = seen.clone();
    (RemoteRuntime::new(cfg, Box::new(move |_| Box::new(SeenFx(handle)))), seen)
}
#[tokio::test]
async fn closing_the_connection_during_startup_leaves_no_hold_whether_startup_succeeds_or_fails() {
    use mixdog_remote::access::runtime::RemoteError;
    let dir = tempfile::tempdir().unwrap();
    let (rt, seen) = pair_runtime(dir.path());
    for outcome in [Ok(()), Err(RemoteError::Failed("no leg".into()))] {
        let (first, second) = (owner_of(1), owner_of(2));
        let (tx, rx) = tokio::sync::oneshot::channel();
        let mut ensure = Box::pin(rt.pair_code_after("ensure", Some(first.clone()), startup_of(rx)));
        assert!(futures::poll!(ensure.as_mut()).is_pending(), "startup is suspended");
        assert_eq!(frames(&seen).last().map(String::as_str), Some("pair-code-request"), "the hold was taken before startup");
        // The connection closes (its token first, then the hook) while startup is still running.
        first.alive.cancel();
        rt.connection_closed(first.id);
        assert_eq!(frames(&seen).last().map(String::as_str), Some("pair-code-clear"));
        let after_close = frames(&seen);
        tx.send(outcome.clone()).unwrap();
        assert_eq!(ensure.await.is_ok(), outcome.is_ok());
        assert_eq!(frames(&seen), after_close, "finishing startup mints nothing");
        assert!(seen.lock().unwrap().published.is_empty());
        // The ended owner cannot renew, and a reconnecting view takes a new hold under a new connection.
        assert!(rt.pair_code_after("renew", Some(first), async { Ok(()) }).await.is_err());
        assert_eq!(frames(&seen), after_close);
        rt.pair_code_after("ensure", Some(second.clone()), async { Ok(()) }).await.unwrap();
        assert_eq!(frames(&seen).last().map(String::as_str), Some("pair-code-request"));
        rt.connection_closed(second.id);
        seen.lock().unwrap().sent.clear();
    }
}
#[tokio::test]
async fn a_failed_startup_leaves_the_hold_of_a_view_that_is_still_open() {
    use mixdog_remote::access::runtime::RemoteError;
    let dir = tempfile::tempdir().unwrap();
    let (rt, seen) = pair_runtime(dir.path());
    let owner = owner_of(1);
    let failed = rt.pair_code_after("ensure", Some(owner.clone()), async { Err(RemoteError::Failed("no leg".into())) }).await;
    assert!(failed.is_err());
    assert_eq!(frames(&seen), ["pair-code-request"], "nothing is taken back or asked again");
    // The hold is still the view's own: it can renew, and its close ends it.
    rt.pair_code_after("renew", Some(owner.clone()), async { Ok(()) }).await.unwrap();
    owner.alive.cancel();
    rt.connection_closed(owner.id);
    assert_eq!(frames(&seen).last().map(String::as_str), Some("pair-code-clear"));
}
#[tokio::test]
async fn an_acquisition_after_the_connection_closed_or_without_a_connection_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (rt, seen) = pair_runtime(dir.path());
    let closed = owner_of(1);
    closed.alive.cancel();
    assert!(rt.pair_code_after("ensure", Some(closed.clone()), async { Ok(()) }).await.is_err());
    assert!(rt.pair_code_after("renew", Some(closed), async { Ok(()) }).await.is_err());
    for action in ["ensure", "renew", "release"] {
        assert!(rt.pair_code_after(action, None, async { Ok(()) }).await.is_err(), "{action} needs a connection");
    }
    assert!(frames(&seen).is_empty() && seen.lock().unwrap().published.is_empty(), "nothing was created");
}
#[tokio::test]
async fn a_release_during_startup_is_not_undone_by_the_startup_finishing() {
    let dir = tempfile::tempdir().unwrap();
    let (rt, seen) = pair_runtime(dir.path());
    let owner = owner_of(1);
    let (tx, rx) = tokio::sync::oneshot::channel();
    let mut ensure = Box::pin(rt.pair_code_after("ensure", Some(owner.clone()), startup_of(rx)));
    assert!(futures::poll!(ensure.as_mut()).is_pending());
    // A release waits for no startup: this one would fail it if it ran.
    rt.pair_code_after("release", Some(owner.clone()), async { Err(mixdog_remote::access::runtime::RemoteError::Failed("startup ran".into())) }).await.unwrap();
    assert_eq!(frames(&seen), ["pair-code-request", "pair-code-clear"]);
    tx.send(Ok(())).unwrap();
    ensure.await.unwrap();
    assert_eq!(frames(&seen), ["pair-code-request", "pair-code-clear"], "the owner's connection is open, and still nothing is reacquired");
}
#[tokio::test]
async fn a_second_owner_keeps_the_code_served_until_it_too_closes() {
    let dir = tempfile::tempdir().unwrap();
    let (rt, seen) = pair_runtime(dir.path());
    let (a, b) = (owner_of(1), owner_of(2));
    rt.pair_code_after("ensure", Some(a.clone()), async { Ok(()) }).await.unwrap();
    rt.pair_code_after("ensure", Some(b.clone()), async { Ok(()) }).await.unwrap();
    assert_eq!(frames(&seen), ["pair-code-request"], "the second view joins the request in flight");
    a.alive.cancel();
    rt.connection_closed(a.id);
    assert_eq!(frames(&seen), ["pair-code-request"], "served for the second owner");
    rt.pair_code_after("renew", Some(b.clone()), async { Ok(()) }).await.unwrap();
    assert_eq!(frames(&seen), ["pair-code-request", "pair-code-request"], "the survivor can still renew");
    b.alive.cancel();
    rt.connection_closed(b.id);
    assert_eq!(frames(&seen), ["pair-code-request", "pair-code-request", "pair-code-clear"]);
}
