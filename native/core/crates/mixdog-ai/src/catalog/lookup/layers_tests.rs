//! The model-metadata lookup over small inline tables: LiteLLM and models.dev rows, a provider's live roster, and the
//! enrichment of listed rows.

use serde_json::Value;
use serde_json::json;

use super::Lookup;
use super::enrich_model;
use super::project_litellm;
use super::project_models_dev;
use crate::catalog::Overlay;
use crate::catalog::rosters::Rosters;

struct Tables {
    litellm: Overlay,
    models_dev: Overlay,
    rosters: Rosters,
}

impl Tables {
    fn new(litellm: Value, models_dev: Value, roster_rows: Vec<Value>) -> Self {
        Self {
            litellm: Overlay::from_projected_litellm(&project_litellm(&litellm)),
            models_dev: Overlay::from_projected_models_dev(&project_models_dev(&models_dev)),
            rosters: Rosters::from_rows([("openai-oauth-models.json".to_owned(), roster_rows)]),
        }
    }

    fn lookup(&self) -> Lookup<'_> {
        Lookup { litellm: &self.litellm, models_dev: &self.models_dev, rosters: &self.rosters }
    }
}

fn close(value: &Value, want: f64) -> bool {
    value.as_f64().is_some_and(|got| (got - want).abs() < 1e-9)
}

fn litellm_table() -> Value {
    json!({
        "openai/gpt-x": {
            "max_input_tokens": 128000, "max_output_tokens": 4096, "mode": "chat",
            "input_cost_per_token": 0.0000025, "output_cost_per_token": 0.00001, "cache_read_input_token_cost": 0.00000125,
            "supports_vision": true, "supports_function_calling": true
        }
    })
}

fn models_dev_table() -> Value {
    json!({
        "openai": { "models": {
            "gpt-m": {
                "name": "GPT M (New)", "tool_call": true, "reasoning": true,
                "limit": { "context": 200000, "output": 8000 },
                "cost": { "input": 1.5, "output": 6.0, "cache_read": 0.15 },
                "modalities": { "input": ["text", "image"] }
            },
            "gpt-big": { "name": "Big", "limit": { "context": 400000, "output": 128000 }, "cost": { "input": 5.0, "output": 20.0 } }
        } }
    })
}

#[test]
fn a_litellm_row_gives_limits_prices_per_million_tokens_and_capabilities() {
    let tables = Tables::new(litellm_table(), json!({}), Vec::new());
    let meta = tables.lookup().lookup("gpt-x", "openai", None).expect("the row is known");
    assert_eq!((meta["contextWindow"].clone(), meta["outputTokens"].clone()), (json!(128000), json!(4096)));
    assert!(close(&meta["inputCostPerM"], 2.5) && close(&meta["outputCostPerM"], 10.0) && close(&meta["cacheReadCostPerM"], 1.25));
    assert_eq!(meta["pricingSource"], "litellm");
    assert_eq!((meta["supportsVision"].clone(), meta["supportsFunctionCalling"].clone()), (json!(true), json!(true)));
    assert_eq!(meta["pricingModel"], "gpt-x");
}

#[test]
fn a_models_dev_row_gives_limits_prices_in_dollars_per_million_and_a_clean_display_name() {
    let tables = Tables::new(json!({}), models_dev_table(), Vec::new());
    let meta = tables.lookup().lookup("gpt-m", "openai", None).expect("the row is known");
    assert_eq!((meta["contextWindow"].clone(), meta["outputTokens"].clone()), (json!(200000), json!(8000)));
    assert!(close(&meta["inputCostPerM"], 1.5) && close(&meta["outputCostPerM"], 6.0) && close(&meta["cacheReadCostPerM"], 0.15));
    assert_eq!(meta["pricingSource"], "models.dev");
    assert_eq!(meta["displayName"], "GPT M", "a marketing tail in brackets is dropped");
    assert_eq!(
        (meta["supportsVision"].clone(), meta["supportsReasoning"].clone(), meta["supportsPromptCaching"].clone()),
        (json!(true), json!(true), json!(true))
    );
}

fn media_of(meta: &serde_json::Map<String, Value>) -> (Option<bool>, Option<bool>) {
    let stated = |key: &str| meta.get(key).and_then(Value::as_bool);
    (stated("supportsAudioInput"), stated("supportsVideoInput"))
}

#[test]
fn both_catalogues_state_audio_and_video_input_and_a_silent_row_stays_unknown() {
    let litellm = json!({
        "openai/heard": { "mode": "chat", "supports_audio_input": true, "supports_video_input": false },
        "openai/quiet": { "mode": "chat", "supports_vision": true }
    });
    let models_dev = json!({ "google": { "models": {
        "gemini-4-neon": { "modalities": { "input": ["text", "image", "video", "audio"] } },
        "seeing": { "modalities": { "input": ["text", "video"] } }
    } } });
    let tables = Tables::new(litellm, models_dev, Vec::new());
    let media = |model: &str, provider: &str| media_of(&tables.lookup().lookup(model, provider, None).expect("known"));
    assert_eq!(media("heard", "openai"), (Some(true), Some(false)));
    assert_eq!(media("quiet", "openai"), (None, None), "vision says nothing of either");
    assert_eq!(media("seeing", "gemini"), (Some(false), Some(true)));
    assert_eq!(media("gemini-4-neon", "antigravity-oauth"), (Some(true), Some(true)), "a row Google serves takes the Gemini model's");
}

/// The signed-in account's saved list outranks the catalogue at a send, `false` included; once a fresh row that states nothing
/// is at hand, the saved one no longer speaks, so a catalogue that changed its mind is heard.
#[test]
fn a_saved_roster_row_states_audio_until_a_fresh_row_is_there() {
    let models_dev = json!({ "openai": { "models": { "gpt-a": { "modalities": { "input": ["text", "audio"] } } } } });
    let tables = Tables::new(json!({}), models_dev, vec![json!({ "id": "gpt-a", "supportsAudioInput": false })]);
    let lookup = tables.lookup();
    assert_eq!(media_of(&lookup.lookup("gpt-a", "openai-oauth", None).unwrap()).0, Some(false));
    let fresh = |row: Value| enrich_model(&lookup, &row)["supportsAudioInput"].clone();
    assert_eq!(fresh(json!({ "id": "gpt-a", "provider": "openai-oauth" })), json!(true));
    assert_eq!(fresh(json!({ "id": "gpt-a", "provider": "openai-oauth", "supportsAudioInput": false })), json!(false));
}

#[test]
fn a_model_no_table_knows_has_no_metadata() {
    let tables = Tables::new(litellm_table(), models_dev_table(), Vec::new());
    assert!(tables.lookup().lookup("nonexistent-model", "openai", None).is_none());
}

#[test]
fn a_subscription_route_is_priced_from_the_catalog_but_sized_by_its_own_roster() {
    let roster = vec![json!({ "id": "gpt-big", "contextWindow": 272000 })];
    let tables = Tables::new(json!({}), models_dev_table(), roster);
    let meta = tables.lookup().lookup("gpt-big", "openai-oauth", None).expect("known");
    assert_eq!(meta["contextWindow"], 272000, "the roster's window wins over the catalog's 400000");
    assert!(close(&meta["inputCostPerM"], 5.0) && close(&meta["outputCostPerM"], 20.0), "the price is the catalog's");
}

/// Off the Gemini wire a lookup resolves as v1.5.0 did: an Anthropic roster row's ladder overlays the catalog's
/// (`mergeModelMetadata`: a roster's non-empty `reasoningOptions` wins) though only the catalog states its own, and a dated
/// id reads the first row of its aliases (`getProviderCachedModelSync`) though its own row comes later.
#[test]
fn an_anthropic_roster_ladder_resolves_as_v1_5_0() {
    let effort = |values: &[&str]| json!([{ "type": "effort", "values": values }]);
    let tables = Tables {
        litellm: Overlay::from_projected_litellm(&project_litellm(&json!({}))),
        models_dev: Overlay::from_projected_models_dev(&project_models_dev(&json!({ "anthropic": { "models": {
            "claude-x": { "reasoning": true, "reasoning_options": effort(&["low", "medium", "high", "xhigh", "max"]) }
        } } }))),
        rosters: Rosters::from_rows([(
            "anthropic-oauth-models.json".to_owned(),
            vec![
                json!({ "id": "claude-x", "reasoningOptions": effort(&["low", "high"]) }),
                json!({ "id": "claude-x-20260101", "reasoningOptions": effort(&["low", "medium"]), "effortsStated": true }),
            ],
        )]),
    };
    let lookup = tables.lookup();
    for provider in ["anthropic", "anthropic-oauth"] {
        for model in ["claude-x", "claude-x-20260101"] {
            let meta = lookup.lookup(model, provider, None).expect(model);
            assert_eq!(meta["reasoningOptions"], effort(&["low", "high"]), "{provider} {model}");
        }
    }
}

#[test]
fn enrichment_adds_the_catalogs_facts_to_a_listed_row_and_keeps_the_rows_own_limits() {
    let tables = Tables::new(litellm_table(), models_dev_table(), Vec::new());
    let lookup = tables.lookup();
    let enriched = enrich_model(&lookup, &json!({ "id": "gpt-m", "provider": "openai", "contextWindow": 99000 }));
    assert_eq!(enriched["contextWindow"], 99000, "a provider-stated window stays");
    assert_eq!(enriched["outputTokens"], 8000);
    assert_eq!(enriched["display"], "GPT M");
    assert!(close(&enriched["inputCostPerM"], 1.5));
    assert_eq!(enriched["pricingProvider"], "openai");
    let unknown = json!({ "id": "mystery", "provider": "openai" });
    assert_eq!(enrich_model(&lookup, &unknown), unknown, "an unknown row comes back as it was");
    let nameless = json!({ "provider": "openai" });
    assert_eq!(enrich_model(&lookup, &nameless), nameless);
}

#[test]
fn antigravity_acp_cold_fallback_matches_families_and_keeps_legacy_oauth_cap() {
    let tables = Tables::new(json!({}), json!({}), Vec::new());
    let lookup = tables.lookup();
    for (model, want) in [
        ("gemini-4-carbon", 1_048_576),
        ("gemini-4-argon", 1_048_576),
        ("gemini-4-hydrogen", 1_048_576),
        ("gemini-4-neon", 1_048_576),
        ("gemini-4-neon-high", 1_048_576),
        ("gemini-3.8-flash", 1_048_576),
        ("claude-opus-5-5", 1_000_000),
        ("claude-opus-5.5", 1_000_000),
        ("claude-sonnet-5-5", 1_000_000),
        ("claude-sonnet-5.5", 1_000_000),
        ("claude-haiku-4-5", 200_000),
        ("gpt-oss-120b-medium", 131_072),
        ("gemini-nano-banana-3", 131_072),
    ] {
        assert_eq!(super::guess_context_window(model, "acp-antigravity"), Some(want), "{model}");
        let meta = lookup.lookup(model, "acp-antigravity", None).expect("known Antigravity ACP cold fallback");
        assert_eq!(meta["contextWindow"], json!(want), "{model}");
        let cold_enriched = enrich_model(&lookup, &json!({ "id": model, "provider": "acp-antigravity" }));
        assert_eq!(cold_enriched["contextWindow"], json!(want), "cold enriched {model}");
        assert!(cold_enriched.get("maxContextWindow").is_none(), "cold fallback does not fabricate maxContextWindow for {model}");
    }
    let oss = lookup.lookup("gpt-oss-120b-medium", "acp-antigravity-cli", None).expect("known gpt-oss fallback");
    assert_eq!(oss["contextWindow"], json!(131_072));
    assert_eq!(super::guess_context_window("gpt-oss-120b-medium", "acp-antigravity-cli"), Some(131_072));
    assert_eq!(super::guess_context_window("default", "acp-antigravity"), None);
    assert_eq!(super::guess_context_window("custom-model-v1", "acp-antigravity"), None);

    // Legacy antigravity-oauth retains its existing cap unchanged.
    assert_eq!(super::guess_context_window("gemini-4-neon", "antigravity-oauth"), Some(256_000));
    let oauth_enriched =
        enrich_model(&lookup, &json!({ "id": "gemini-4-neon", "provider": "antigravity-oauth", "contextWindow": 1_048_576, "maxContextWindow": 1_048_576 }));
    assert_eq!(oauth_enriched["contextWindow"], json!(256_000));
    assert_eq!(oauth_enriched["maxContextWindow"], json!(256_000));
}

#[test]
fn antigravity_acp_provider_supplied_limits_are_authoritative_through_enrichment() {
    let tables = Tables {
        litellm: Overlay::from_projected_litellm(&project_litellm(&json!({}))),
        models_dev: Overlay::from_projected_models_dev(&project_models_dev(&json!({}))),
        rosters: Rosters::from_rows([("acp-antigravity-models.json".to_owned(), vec![json!({ "id": "gemini-4-neon", "contextWindow": 256_000 })])]),
    };
    let lookup = tables.lookup();

    // Full 1M and larger-than-fallback supplied limits survive uncapped.
    for (model, window) in [("gemini-4-neon", 1_048_576), ("gemini-4-neon", 2_000_000), ("claude-opus-5-5", 1_000_000), ("gpt-oss-120b-medium", 262_144)] {
        let enriched = enrich_model(&lookup, &json!({ "id": model, "provider": "acp-antigravity", "contextWindow": window, "maxContextWindow": window }));
        assert_eq!(enriched["contextWindow"], json!(window), "{model}");
        assert_eq!(enriched["maxContextWindow"], json!(window), "{model} maxContextWindow");
    }

    // Smaller supplied window survives without inflating maxContextWindow to the cold fallback.
    let smaller = enrich_model(&lookup, &json!({ "id": "gemini-4-neon", "provider": "acp-antigravity", "contextWindow": 512_000 }));
    assert_eq!(smaller["contextWindow"], json!(512_000));
    assert!(smaller.get("maxContextWindow").is_none());

    // Distinct supplied contextWindow and maxContextWindow both survive.
    let split = enrich_model(&lookup, &json!({ "id": "gemini-4-neon", "provider": "acp-antigravity", "contextWindow": 256_000, "maxContextWindow": 512_000 }));
    assert_eq!(split["contextWindow"], json!(256_000));
    assert_eq!(split["maxContextWindow"], json!(512_000));

    // Unknown models with provider-supplied windows stay untouched.
    let custom =
        enrich_model(&lookup, &json!({ "id": "custom-model-v1", "provider": "acp-antigravity", "contextWindow": 400_000, "maxContextWindow": 400_000 }));
    assert_eq!(custom["contextWindow"], json!(400_000));
    assert_eq!(custom["maxContextWindow"], json!(400_000));
}

/// The Gemini API serves the window its own model list reports: Antigravity's cap is not that provider's.
#[test]
fn the_gemini_api_keeps_the_context_window_its_model_list_reports() {
    let tables = Tables::new(json!({}), json!({}), Vec::new());
    let lookup = tables.lookup();
    for model in ["gemini-4-carbon", "gemini-4-neon", "gemini-4-argon"] {
        let listed = json!({ "id": model, "provider": "gemini", "contextWindow": 1_048_576, "maxContextWindow": 1_048_576 });
        let enriched = enrich_model(&lookup, &listed);
        assert_eq!(enriched["contextWindow"], json!(1_048_576), "{model}");
        assert_eq!(enriched["maxContextWindow"], json!(1_048_576), "{model}");
    }
    assert_eq!(super::guess_context_window("gemini-4-carbon", "gemini"), None);
}

#[test]
fn capability_only_override_keeps_litellm_rates_and_capped_limits() {
    let litellm = json!({
        "gemini/gemini-4-neon": {
            "litellm_provider": "gemini",
            "mode": "chat",
            "max_input_tokens": 1_048_576,
            "input_cost_per_token": 0.000003,
            "output_cost_per_token": 0.000015,
            "cache_read_input_token_cost": 0.0000003
        }
    });
    let tables = Tables::new(litellm, json!({}), Vec::new());
    let lookup = tables.lookup();
    for (provider, window) in [("gemini", 1_048_576), ("antigravity-oauth", 256_000), ("acp-antigravity", 1_048_576)] {
        let meta = lookup.lookup("gemini-4-neon", provider, None).expect("priced neon");
        assert_eq!(meta["contextWindow"], json!(window), "{provider}");
        assert!(close(&meta["inputCostPerM"], 3.0), "{provider}: {meta:?}");
        assert!(close(&meta["outputCostPerM"], 15.0), "{provider}: {meta:?}");
        assert!(close(&meta["cacheReadCostPerM"], 0.3), "{provider}: {meta:?}");
        assert_eq!(meta["pricingSource"], json!("litellm"), "{provider}");
    }
    let supplied =
        enrich_model(&lookup, &json!({ "id": "gemini-4-neon", "provider": "acp-antigravity", "contextWindow": 512_000, "maxContextWindow": 512_000 }));
    assert_eq!(supplied["contextWindow"], json!(512_000));
    assert_eq!(supplied["maxContextWindow"], json!(512_000));
    assert!(close(&supplied["inputCostPerM"], 3.0) && close(&supplied["outputCostPerM"], 15.0) && close(&supplied["cacheReadCostPerM"], 0.3));
}
