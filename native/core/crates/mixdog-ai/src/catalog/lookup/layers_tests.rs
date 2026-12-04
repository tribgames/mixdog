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
        Lookup { litellm: &self.litellm, models_dev: &self.models_dev, rosters: &self.rosters, stepfun_base_url: None }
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

#[test]
fn stepfun_metadata_and_prices_follow_the_saved_route() {
    let tables = Tables::new(
        json!({}),
        json!({
            "stepfun": { "models": { "step-5": { "id": "step-5", "cost": { "input": 1.0, "output": 2.0 } } } },
            "stepfun-ai": { "models": { "step-5": { "id": "step-5", "cost": { "input": 3.0, "output": 4.0 } } } },
            "stepfun-step-plan": { "models": { "step-5": { "id": "step-5", "limit": { "context": 1000 } } } },
            "stepfun-ai-step-plan": { "models": { "step-5": { "id": "step-5", "limit": { "context": 2000 } } } }
        }),
        Vec::new(),
    );
    for (base, input, context) in [
        ("https://api.stepfun.com/v1", Some(1.0), 0),
        ("https://api.stepfun.ai/v1", Some(3.0), 0),
        ("https://api.stepfun.com/step_plan/v1", None, 1000),
        ("https://api.stepfun.ai/step_plan/v1", None, 2000),
    ] {
        let lookup = Lookup { litellm: &tables.litellm, models_dev: &tables.models_dev, rosters: &tables.rosters, stepfun_base_url: Some(base.to_owned()) };
        let meta = lookup.lookup("step-5", "stepfun", None).unwrap();
        match input {
            Some(input) => assert!(close(&meta["inputCostPerM"], input)),
            None => assert_eq!(meta["inputCostPerM"], Value::Null),
        }
        if context > 0 {
            assert_eq!(meta["contextWindow"], context);
        } else {
            assert_eq!(meta["contextWindow"], Value::Null);
        }
    }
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
fn antigravity_and_gemini_4_context_windows_are_capped_accurately() {
    let tables = Tables::new(json!({}), json!({}), Vec::new());
    let lookup = tables.lookup();
    for model in ["gemini-4-neon", "gemini-4-neon-high", "gemini-4-argon", "gemini-4-hydrogen", "claude-opus-5.5"] {
        let meta = lookup.lookup(model, "acp-antigravity", None).expect("known Antigravity ACP cap");
        assert_eq!(meta["contextWindow"], json!(256_000), "{model}");
        let enriched = enrich_model(&lookup, &json!({ "id": model, "provider": "acp-antigravity", "contextWindow": 1_048_576, "maxContextWindow": 1_048_576 }));
        assert_eq!(enriched["contextWindow"], json!(256_000), "enriched {model} capped below 1M");
        assert_eq!(enriched["maxContextWindow"], json!(256_000), "enriched {model} maxContextWindow capped consistently");
    }
    let oss = lookup.lookup("gpt-oss-120b-medium", "acp-antigravity-cli", None).expect("known gpt-oss cap");
    assert_eq!(oss["contextWindow"], json!(128_000));
    assert_eq!(super::guess_context_window("gemini-4-neon", "gemini"), Some(256_000));
    assert_eq!(super::guess_context_window("gpt-oss-120b-medium", "acp-antigravity-cli"), Some(128_000));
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
    for provider in ["gemini", "antigravity-oauth", "acp-antigravity"] {
        let meta = lookup.lookup("gemini-4-neon", provider, None).expect("priced neon");
        assert_eq!(meta["contextWindow"], json!(256_000), "{provider}");
        assert!(close(&meta["inputCostPerM"], 3.0), "{provider}: {meta:?}");
        assert!(close(&meta["outputCostPerM"], 15.0), "{provider}: {meta:?}");
        assert!(close(&meta["cacheReadCostPerM"], 0.3), "{provider}: {meta:?}");
        assert_eq!(meta["pricingSource"], json!("litellm"), "{provider}");
    }
}
