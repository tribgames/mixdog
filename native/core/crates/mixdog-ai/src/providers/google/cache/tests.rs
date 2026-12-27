//! Conformance of the explicit-cache port against `golden.json`, recorded from
//! Node's `GeminiProvider._ensureGeminiCache` (`record_goldens.mjs`).

use std::sync::Arc;

use futures::future::BoxFuture;

use super::layer::Ask;
use super::layer::CacheRuntime;
use super::layer::ExplicitCache;
use super::policy::CacheRequest;
use super::policy::Tuning;
use super::registry::Registry;
use mixdog_core_api::domain::provider::ProviderState;

fn system(case: u64) -> String {
    format!("{}case-{case}", "You are the Lead. ".repeat(1000))
}

/// Runs only the backoff waits: the attempt and total limits never fire, so each failure the transport reports is the
/// attempt's own, and the retry ladder runs to its end.
struct LadderRuntime;

impl CacheRuntime for LadderRuntime {
    fn now_ms(&self) -> u64 {
        0
    }
    fn spawn(&self, task: BoxFuture<'static, ()>) {
        tokio::spawn(task);
    }
    fn spawn_after(&self, _delay_ms: u64, _task: BoxFuture<'static, ()>) {}
    fn deadline(&self, ms: u64) -> BoxFuture<'static, ()> {
        if ms >= 120_000 { Box::pin(futures::future::pending()) } else { Box::pin(futures::future::ready(())) }
    }
}

#[test]
fn provider_state_round_trip_keeps_every_node_key() {
    let node = serde_json::json!({
        "gemini": {
            "cacheName": "cachedContents/a", "cacheCreatedAt": 1, "cacheCreatedAtIter": 2,
            "cacheExpiresAt": 3, "cacheModel": "gemini-2.5-pro", "cacheTokenSize": 4,
            "cachePrefixContentCount": 5, "cachePrefixHash": "h", "cacheCredentialFingerprint": "f"
        },
        "openaiContinuation": {"previousResponseId": "resp_1", "baseLen": 7},
        "xaiResponses": {"previousResponseId": "resp_x"},
        "providerAccountId": "acct-1"
    });
    let state: ProviderState = serde_json::from_value(node.clone()).unwrap();
    assert_eq!(state.rest.len(), 3);
    assert_eq!(serde_json::to_value(&state).unwrap(), node);
    let rest_only: ProviderState = serde_json::from_value(serde_json::json!({"providerAccountId": "a"})).unwrap();
    assert!(rest_only.gemini.is_none());
    assert_eq!(serde_json::to_value(&rest_only).unwrap(), serde_json::json!({"providerAccountId": "a"}));
}

#[tokio::test]
async fn explicit_cache_is_disabled_by_default_and_enabled_only_on_opt_in() {
    use crate::transport::site_probe::TimingOut;

    assert!(Tuning::default().disabled);
    for off in [None, Some(""), Some("0"), Some("false"), Some("off"), Some("no"), Some("auto")] {
        let tuning = Tuning::from_env(|name| (name == "MIXDOG_GEMINI_EXPLICIT_CACHE").then_some(off).flatten().map(str::to_owned));
        assert!(tuning.disabled, "expected disabled for {off:?}");
    }
    for on in ["1", "true", "TRUE", " on ", "yes"] {
        let tuning = Tuning::from_env(|name| (name == "MIXDOG_GEMINI_EXPLICIT_CACHE").then(|| on.to_owned()));
        assert!(!tuning.disabled, "expected enabled for {on:?}");
    }

    let transport = TimingOut::new();
    let cache = ExplicitCache::new(
        "key",
        "https://generativelanguage.googleapis.com",
        transport.clone(),
        Arc::new(LadderRuntime),
        Arc::new(Registry::default()),
        Tuning::default(),
    );
    let system = system(2);
    let contents = vec![serde_json::json!({ "role": "user", "parts": [{ "text": "Hello." }] })];
    let answer = cache
        .ensure(Ask {
            model: "gemini-2.5-pro",
            request: CacheRequest { system_instruction: &system, tools: &[], tool_config: None, contents: &contents },
            state: None,
            iteration: 1,
            fork: false,
        })
        .await;
    assert_eq!(answer, super::layer::Answer { cache_name: None, state: None });
    assert!(transport.seen().is_empty(), "implicit default must not call cachedContents.create");
}
