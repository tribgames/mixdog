//! The settings every provider admission lane opens with: no concurrency gate on normal traffic, a queue bound the
//! environment sets, and rate-limit cooldown only on Anthropic's lanes.

use mixdog_ai::admission::LaneKey;
use mixdog_ai::admission::provider_lane_settings;
use mixdog_protocol::ProviderId;

fn lane(provider: &str) -> LaneKey {
    LaneKey::new(ProviderId::from(provider), "default")
}

#[test]
fn only_the_anthropic_lanes_cool_down_after_a_rate_limit() {
    let settings = provider_lane_settings(None);
    for provider in ["anthropic", "anthropic-oauth", "Anthropic"] {
        assert!(settings(&lane(provider)).adaptive, "{provider}");
    }
    for provider in ["openai", "openai-oauth", "google", "grok-oauth", "anthropic-proxy"] {
        assert!(!settings(&lane(provider)).adaptive, "{provider}");
    }
}
