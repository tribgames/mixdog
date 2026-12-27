use serde_json::json;

use super::*;

#[test]
fn the_lighter_model_is_the_newest_of_the_subscription_family() {
    let rows = |ids: &[&str]| -> Vec<Value> { ids.iter().map(|id| json!({"id": id, "family": if id.contains("haiku") {"haiku"} else {"opus"}})).collect() };
    let claude = rows(&["claude-haiku-4-5", "claude-opus-4-1", "claude-haiku-3-5", "claude-haiku-4-5-20251001"]);
    assert_eq!(lighter_subscription_model("anthropic-oauth", &claude).as_deref(), Some("claude-haiku-4-5-20251001"));
    let gpt = rows(&["gpt-5.5", "gpt-5.4-luna", "gpt-5.5-luna", "gpt-5.5-luna-mini"]);
    // Same version: the undated alias (shorter id) over a longer one.
    assert_eq!(lighter_subscription_model("openai-oauth", &gpt).as_deref(), Some("gpt-5.5-luna"));
    assert_eq!(lighter_subscription_model("openai", &gpt), None);
    assert_eq!(lighter_subscription_model("anthropic-oauth", &rows(&["claude-opus-4-1"])), None);
}

#[test]
fn candidates_follow_the_main_model_or_the_configured_chain() {
    let none = |_: &str, _: &str| None;
    let main = MainRoute {
        provider: "openai-oauth".into(),
        model: "gpt-5.5".into(),
        effort: Some("high".into()),
        fast: true,
        model_parameters: json!({"a": "1"}),
        account: None,
        catalog_row: None,
    };
    let default = web_search_route_or_default(&[]).unwrap();
    let got = native_web_search_routes(&default, Some(&main), &none).unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!((got[0].source, got[0].key.as_str(), got[0].fast), ("default-web-search-route", "default\nopenai-oauth\ngpt-5.5", true));

    let codex = MainRoute { model: "gpt-5-codex".into(), ..main.clone() };
    assert!(native_web_search_routes(&default, Some(&codex), &none).unwrap().is_empty());
    assert_eq!(
        no_candidate_message(&default, Some(&codex)),
        "default web search route requires the current main model to support native web search (openai-oauth/gpt-5-codex)"
    );
    assert_eq!(
        no_candidate_message_with_reason(
            &default,
            Some(&codex),
            Some(
                "Antigravity (acp-antigravity) is signed out; sign in to Antigravity (acp-antigravity) in Settings, or open /websearch to choose another provider/model"
            )
        ),
        "default web search route cannot run on openai-oauth/gpt-5-codex: Antigravity (acp-antigravity) is signed out; sign in to Antigravity (acp-antigravity) in Settings, or open /websearch to choose another provider/model"
    );

    let chain = web_search_route_or_default(&[&json!({"provider": "gemini", "model": "gemini-2.5-pro",
        "fallbacks": [{"provider": "mixdog-local", "model": "x"}, {"provider": "anthropic", "model": "claude-opus-4-1"}]})])
    .unwrap();
    let got = native_web_search_routes(&chain, None, &none).unwrap();
    assert_eq!(got.iter().map(|c| c.provider.as_str()).collect::<Vec<_>>(), ["gemini", "anthropic"]);
    assert_eq!(
        no_candidate_message(&chain, None),
        "web search route \"gemini/gemini-2.5-pro\" cannot run native web search; open /websearch to choose another provider/model"
    );
}

#[test]
fn only_a_stated_capacity_refusal_before_output_moves_to_the_next_provider() {
    use mixdog_core_api::domain::provider::DeliveryState;
    let mut e = ProviderError::new(ErrorKind::RateLimited, DeliveryState::Accepted);
    e.status = Some(429);
    assert!(capacity_fallback(&e, false, false));
    assert!(!capacity_fallback(&e, true, false));
    e.exposure.text_emitted = true;
    assert!(!capacity_fallback(&e, false, false));
    let mut auth = ProviderError::new(ErrorKind::Auth, DeliveryState::Accepted);
    auth.status = Some(401);
    assert!(!capacity_fallback(&auth, false, false));
    let transient = ProviderError::new(ErrorKind::Transient, DeliveryState::Ambiguous);
    assert!(!capacity_fallback(&transient, false, false));
    let quota = ProviderError::new(ErrorKind::QuotaExhausted, DeliveryState::Accepted);
    assert!(!capacity_fallback(&quota, false, false) && capacity_fallback(&quota, false, true));
}

#[test]
fn a_null_fallbacks_list_is_refused_like_node() {
    let err = route_chain(&serde_json::json!({"provider": "a", "model": "m", "fallbacks": null})).unwrap_err();
    assert_eq!(err, "route.fallbacks must be an array");
    assert_eq!(route_chain(&serde_json::json!({"provider": "a", "model": "m"})).unwrap().len(), 1);
}

#[test]
fn two_models_of_one_provider_are_a_valid_chain_that_fails_over() {
    let r = |p: &str, m: &str| serde_json::json!({"provider": p, "model": m});
    assert!(validate_route_chain_providers(&[r("anthropic", "fable"), r("anthropic", "opus")], false).is_ok());
    let route = serde_json::json!({"provider": "anthropic", "model": "fable", "fallbacks": [r("anthropic-api", "opus"), r("anthropic", "fable")]});
    assert_eq!(execution_fallbacks(&route).unwrap(), vec![r("anthropic-api", "opus")]);
    let search = serde_json::json!({"provider": "anthropic", "model": "fable", "fallbacks": [r("anthropic", "opus"), r("anthropic-api", "fable")]});
    let none = |_: &str, _: &str| None;
    let got = native_web_search_routes(&search, None, &none).unwrap();
    assert_eq!(got.iter().map(|c| c.model.as_str()).collect::<Vec<_>>(), ["fable", "opus"]);
}

#[test]
fn chain_providers_are_validated_like_node() {
    let r = |p: &str, m: &str| serde_json::json!({"provider": p, "model": m});
    assert!(validate_route_chain_providers(&[r("openai-api", "m"), r("anthropic", "m")], false).is_ok());
    assert_eq!(validate_route_chain_providers(&[r("openai", "m"), r("openai-api", "m")], false).unwrap_err(), "duplicate route \"openai/m\"");
    assert!(validate_route_chain_providers(&[r("openai", "m"), r("openai-api", "m")], true).is_ok());
    assert_eq!(validate_route_chain_providers(&[r("a", " ")], false).unwrap_err(), "route requires provider and model");
    assert_eq!(validate_route_chain_providers(&[r("a", "m"), r("default", "m")], false).unwrap_err(), "follow Main is only allowed as the primary route");
}

#[test]
fn text_is_trimmed_with_js_whitespace() {
    // U+FEFF and U+00A0 are JS whitespace; U+0085 is not (Rust trims it).
    assert_eq!(canonical_route_provider("\u{feff}openai-api\u{a0}"), "openai");
    assert_eq!(canonical_route_provider("\u{85}openai-api"), "\u{85}openai-api");
    assert_eq!(clean(Some(&serde_json::json!("\u{feff} x \u{85}"))), "x \u{85}");
}

#[test]
fn request_cache_lifetimes_follow_the_provider_rules() {
    use CacheLifetime::{Forever, Ms};
    let tail = |messages: &str| serde_json::json!({ "tools": "none", "system": "1h", "tier3": "1h", "messages": messages });
    assert_eq!(request_cache_lifetime("openai-oauth", None, false), Forever);
    assert_eq!(request_cache_lifetime("openai", None, false), Ms(1_800_000));
    assert_eq!(request_cache_lifetime("anthropic", Some(&tail("5m")), false), Ms(300_000));
    assert_eq!(request_cache_lifetime("anthropic-oauth", Some(&tail("1h")), false), Ms(3_600_000));
    assert_eq!(request_cache_lifetime("anthropic", Some(&tail("none")), true), Ms(0));
    assert_eq!(request_cache_lifetime("gemini", None, true), Ms(300_000));
    assert_eq!(request_cache_lifetime("deepseek", None, false), Ms(0));
    assert_eq!(request_cache_lifetime("openrouter", Some(&tail("1h")), true), Ms(3_600_000));
}

/// The tail lives as long as the strategy the requests are written with says, whatever route carries it; without one,
/// as long as the codec's default tail on a direct route, and nothing names a lifetime for a gateway.
#[test]
fn the_tail_lifetime_is_the_written_strategys() {
    let tail = |messages: &str| serde_json::json!({ "tools": "none", "system": "1h", "tier3": "1h", "messages": messages });
    for provider in ["anthropic", "anthropic-oauth", "openrouter", "vertex-ai"] {
        assert_eq!(tail_cache_lifetime_ms(provider, Some(&tail("1h"))), Some(3_600_000), "{provider}");
        assert_eq!(tail_cache_lifetime_ms(provider, Some(&tail("5m"))), Some(300_000), "{provider}");
        assert_eq!(tail_cache_lifetime_ms(provider, Some(&tail("none"))), None, "{provider}");
    }
    assert_eq!(tail_cache_lifetime_ms("anthropic-oauth", None), Some(300_000));
    assert_eq!(tail_cache_lifetime_ms("openrouter", None), None);
    // A longer tail never follows a shorter layer: the codec writes it at 5m.
    assert_eq!(tail_cache_lifetime_ms("openrouter", Some(&serde_json::json!({ "system": "5m", "messages": "1h" }))), Some(300_000));
    assert_eq!(tail_cache_lifetime_ms("openai", Some(&tail("1h"))), Some(1_800_000));
    // A strategy a user set on a route whose codec writes no Anthropic breakpoint names no tail.
    for provider in ["xai", "gemini", "openai-oauth", "mimo-oauth"] {
        assert!(!writes_tail_breakpoint(provider, Some(&tail("1h"))), "{provider}");
        assert_eq!(tail_cache_lifetime_ms(provider, Some(&tail("1h"))), None, "{provider}");
    }
    assert!(writes_tail_breakpoint("custom-gw", Some(&tail("1h"))));
}

/// Every route's prefix runs out: as its breakpoints were written, at 24 h without a request where the provider caches by
/// itself, and at once where nothing is cached.
#[test]
fn no_routes_prefix_outlives_the_longest_documented_lifetime() {
    let layers = |system: &str, messages: &str| serde_json::json!({ "tools": "none", "system": system, "tier3": system, "messages": messages });
    assert_eq!(prefix_cache_lifetime_ms("anthropic-oauth", Some(&layers("1h", "5m")), false), 3_600_000);
    assert_eq!(prefix_cache_lifetime_ms("anthropic", Some(&layers("none", "none")), false), 0);
    for provider in ["openai", "openai-oauth", "xai", "gemini", "deepseek", "openrouter", "local", "acp-antigravity"] {
        assert_eq!(prefix_cache_lifetime_ms(provider, None, false), 86_400_000, "{provider}");
        assert_eq!(prefix_cache_lifetime_ms(provider, None, true), 0, "{provider}");
    }
}

#[test]
fn the_cache_is_warm_inside_its_lifetime_less_a_margin() {
    let sent = 1_000_000;
    assert!(!compaction_cache_warm(None, sent));
    assert!(compaction_cache_warm(Some((CacheLifetime::Forever, sent)), u64::MAX / 2));
    let five = CacheLifetime::Ms(300_000);
    assert!(compaction_cache_warm(Some((five, sent)), sent + 269_999));
    assert!(!compaction_cache_warm(Some((five, sent)), sent + 270_000));
    // A short lifetime keeps the 30 s floor margin.
    assert!(!compaction_cache_warm(Some((CacheLifetime::Ms(40_000), sent)), sent + 10_000));
}

// Cases of Node's recording of the Anthropic ordering, kept here as tracked inputs: the shipped suite checks the product's own
// answer to each.
const VERSION_ORDER: &[(&str, &str, i64)] = &[
    ("claude-haiku-4-5", "claude-haiku-4-5", 0),
    ("claude-haiku-4-5", "claude-opus-4-1", 1),
    ("claude-haiku-4-5", "CLAUDE-HAIKU-4-5", -1),
    ("claude-haiku-3-5", "claude-haiku-4", -1),
    ("claude-haiku-3-5", "claude-haiku-10-1", -1),
    ("claude-haiku-4-5-20251001", "claude-haiku-4-5-20251001", 0),
    ("claude-haiku-4-5-20251001", "not-claude", 1),
    ("claude-haiku-4", "claude-haiku-3-5", 1),
    ("claude-haiku-4", "claude-sonnet-4-5", -1),
    ("claude-opus-4-1", "claude-haiku-4-5", -1),
    ("claude-opus-4-1", "claude-opus-4-1", 0),
    ("claude-opus-4-1", "CLAUDE-HAIKU-4-5", -1),
    ("claude-sonnet-4-5", "claude-haiku-4", 1),
    ("claude-sonnet-4-5", "claude-haiku-10-1", -1),
    ("not-claude", "claude-haiku-4-5-20251001", -1),
    ("not-claude", "not-claude", 0),
    ("claude-haiku-10-1", "claude-haiku-3-5", 1),
    ("claude-haiku-10-1", "claude-sonnet-4-5", 1),
    ("CLAUDE-HAIKU-4-5", "claude-haiku-4-5", 1),
    ("CLAUDE-HAIKU-4-5", "claude-opus-4-1", 1),
    ("CLAUDE-HAIKU-4-5", "CLAUDE-HAIKU-4-5", 0),
];

#[test]
fn claude_versions_order_numerically_and_an_id_that_is_none_comes_first() {
    for (a, b, want) in VERSION_ORDER {
        assert_eq!(compare_anthropic_version(a, b) as i64, *want, "{a} {b}");
    }
}

#[test]
fn pick_quick_web_search_model_uses_rule_not_catalog_order() {
    let cases: &[(&str, &[&str], &str)] = &[
        ("acp-antigravity", &["gemini-3-pro", "gemini-2.5-flash", "gemini-3-flash-preview", "gemini-3.5-flash-lite", "gemini-3-flash"], "gemini-3-flash"),
        ("gemini", &["gemini-2.5-pro", "gemini-2.5-flash-lite", "gemini-2.5-flash-preview", "gemini-2.5-flash"], "gemini-2.5-flash"),
        ("openai-oauth", &["gpt-5.2", "gpt-5-mini", "gpt-5.2-nano", "gpt-5.2-mini-preview", "gpt-5.2-mini"], "gpt-5.2-mini"),
        ("anthropic-oauth", &["claude-opus-4-6", "claude-sonnet-4-5", "claude-haiku-3-5", "claude-haiku-4-5-20251001", "claude-haiku-4-5"], "claude-haiku-4-5"),
        ("xai", &["grok-4", "grok-3-fast", "grok-4.1-fast"], "grok-4.1-fast"),
    ];
    for (provider, ids, want) in cases {
        let forward: Vec<String> = ids.iter().map(|id| (*id).to_owned()).collect();
        let mut reversed = forward.clone();
        reversed.reverse();
        assert_eq!(pick_quick_web_search_model(provider, &forward).as_deref(), Some(*want), "{provider} forward");
        assert_eq!(pick_quick_web_search_model(provider, &reversed).as_deref(), Some(*want), "{provider} reversed");
    }
}
