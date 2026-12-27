//! The shared ground of the relay: JavaScript-compatible string and JSON rules, the rate limiter, routing ids, close codes, the configuration defaults and the log lines.

use std::collections::BTreeMap;

use mixdog_relay::close_codes as codes;
use mixdog_relay::ids::is_routing_id;
use mixdog_relay::rate_limit::RateLimiter;

// ---- js.rs ----

// ---- rate_limit.rs (the limiter and its cap) ----

#[test]
fn hits_age_out_of_the_window_and_retry_after_names_when() {
    let mut limiter = RateLimiter::new(2, 60_000);
    assert!(limiter.allow_at("k", 0));
    assert_eq!(limiter.retry_after_ms_at("k", 5), 0);
    assert!(limiter.allow_at("k", 10));
    assert!(!limiter.allow_at("k", 20));
    assert_eq!(limiter.retry_after_ms_at("k", 20), 59_980);
    assert_eq!(limiter.retry_after_ms_at("other", 20), 0);
    // A hit counts while stamp > now - window: at 60_000 the first has aged out.
    assert!(!limiter.allow_at("k", 59_999));
    assert!(limiter.allow_at("k", 60_001));
}

// ---- ids.rs ('routing ids share one predicate across store, HTTP, and binary frames') ----

#[test]
fn routing_id_predicate_shared_everywhere() {
    assert!(is_routing_id("12345678-abcd-4321-abcd-1234567890ab"));
    assert!(is_routing_id("12345678")); // a numeric id is the same id as its text
    assert!(is_routing_id("00000001"));
    assert!(!is_routing_id("0000001"));
    assert!(!is_routing_id(""));
    assert!(!is_routing_id("null"));
    assert!(is_routing_id(&"a".repeat(64)));
    assert!(!is_routing_id(&"a".repeat(65)));
    assert!(!is_routing_id("ABCDEF01"));
    assert!(!is_routing_id("12345678\n"));
    assert!(!is_routing_id("1234567\u{e9}"));
}

// ---- close_codes.rs ----

/// Peers act on these numbers and read these reasons, so they are part of the wire contract.
#[test]
fn every_close_a_peer_can_receive_has_its_published_code_and_reason() {
    let published = [
        (codes::MESSAGE_TOO_BIG, 1009, codes::MESSAGE_TOO_BIG_REASON, "Max payload size exceeded"),
        (codes::SUPERSEDED, 4000, codes::SUPERSEDED_REASON, "superseded"),
        (codes::DESKTOP_OFFLINE, 4002, codes::DESKTOP_OFFLINE_REASON, "desktop offline"),
        (codes::REVOKED, 4003, codes::PAIRING_REVOKED_REASON, "pairing revoked"),
        (codes::REVOKED, 4003, codes::DEVICE_REVOKED_REASON, "device revoked"),
        (codes::DESKTOP_REJECTED_CLIENT, 4004, codes::DESKTOP_REJECTED_CLIENT_REASON, "desktop rejected client"),
        (codes::PAIRING_RESCAN_REQUIRED, 4005, codes::PAIRING_RESCAN_REQUIRED_REASON, "pairing rescan required"),
        (codes::SLOW_PEER, 4008, codes::SLOW_CONSUMER_REASON, "slow consumer"),
        (codes::SLOW_PEER, 4008, codes::SLOW_PRODUCER_REASON, "slow producer"),
        (codes::RELAY_BUSY, 4009, codes::RELAY_BUSY_REASON, "relay busy"),
        (codes::DESKTOP_HANDSHAKE_STALLED, 4010, codes::DESKTOP_HANDSHAKE_STALLED_REASON, "desktop leg unresponsive"),
    ];
    for (code, want_code, reason, want_reason) in published {
        assert_eq!((code, reason), (want_code, want_reason));
    }
    assert_eq!(codes::DESKTOP_REJECTED_CLIENT_REASON_MAX, 120);
}

// ---- config.rs ----

fn env(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
}

// ---- logline.rs ----

// ---- the operator tools ----
