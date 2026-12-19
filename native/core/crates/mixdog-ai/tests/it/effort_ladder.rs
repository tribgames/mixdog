//! The effort ladder: which efforts a route offers, how a requested one lands on them, and how a refused level
//! steps down.

use std::collections::BTreeSet;

use mixdog_ai::effort::RejectionEntry;
use mixdog_ai::effort::clamp_effort_opts;
use mixdog_ai::effort::coerce_effort_for;
use mixdog_ai::effort::custom_levels;
use mixdog_ai::effort::default_effort_for;
use mixdog_ai::effort::default_effort_from_options;
use mixdog_ai::effort::effort_items_for;
use mixdog_ai::effort::effort_options_for;
use mixdog_ai::effort::nearest_accepted_effort;
use mixdog_ai::effort::normalize_effort_input;
use mixdog_ai::effort::normalize_saved_effort;
use serde_json::Value;
use serde_json::json;

fn set(levels: &[&str]) -> BTreeSet<String> {
    levels.iter().map(|l| (*l).to_owned()).collect()
}

fn refused(levels: &[&str]) -> RejectionEntry {
    RejectionEntry { rejected: levels.iter().map(|l| (*l).to_owned()).collect(), allowed: Vec::new() }
}

#[test]
fn an_effort_input_is_a_known_level_lowercased_or_auto_or_an_error() {
    for (input, level) in
        [(json!(" High "), Some("high")), (json!("xhigh"), Some("xhigh")), (json!("ULTRA"), Some("ultra")), (json!("Persistent"), Some("persistent"))]
    {
        assert_eq!(normalize_effort_input(Some(&input)), Ok(level.map(str::to_owned)), "{input}");
    }
    for blank in [json!(""), json!("  "), json!("auto"), json!("AUTO"), Value::Null] {
        assert_eq!(normalize_effort_input(Some(&blank)), Ok(None), "{blank}");
    }
    assert_eq!(normalize_effort_input(None), Ok(None));
    assert_eq!(
        normalize_effort_input(Some(&json!("turbo"))),
        Err("effort must be one of auto, none, minimal, low, medium, high, xhigh, max, ultra, persistent".to_owned())
    );
}

/// Subscriptions require a declared level; the public API also recognizes documented models by id.
#[test]
fn persistent_is_offered_only_where_the_model_takes_it_and_steps_down_elsewhere() {
    assert_eq!(normalize_saved_effort(Some(&json!("persistent"))).as_deref(), Some("persistent"));
    let listed =
        json!({"id": "gpt-6.3-astra", "reasoningOptions": [{"type": "effort", "values": ["low", "medium", "high", "xhigh", "max", "ultra", "persistent"]}]});
    let sol = json!({"id": "gpt-6.2-sol", "reasoningOptions": [{"type": "effort", "values": ["low", "medium", "high", "xhigh", "max"]}]});
    assert!(effort_options_for("openai", &listed, None).contains(&"persistent".to_owned()));
    let item = effort_items_for("openai", &listed, Some("persistent"), None).pop().unwrap();
    assert_eq!((item.value.as_str(), item.label.as_str(), item.description.as_str()), ("persistent", "Persistent", "current"));
    assert_eq!(coerce_effort_for("openai", &listed, "persistent", None).as_deref(), Some("persistent"));
    assert!(!effort_options_for("openai", &sol, None).contains(&"persistent".to_owned()));
    assert_eq!(coerce_effort_for("openai", &sol, "persistent", None).as_deref(), Some("max"), "steps down to max");
    assert_eq!(coerce_effort_for("openai", &json!({"id": "gpt-5.4"}), "persistent", None).as_deref(), Some("xhigh"));

    let mut roster = listed.clone();
    assert!(!effort_options_for("openai-oauth", &roster, None).contains(&"persistent".to_owned()), "inherited options are not a declaration");
    roster["reasoningLevels"] = listed["reasoningOptions"][0]["values"].clone();
    assert_eq!(effort_items_for("openai-oauth", &roster, None, None).last().unwrap().value, "persistent");
    assert_eq!(coerce_effort_for("openai-oauth", &roster, "persistent", None).as_deref(), Some("persistent"));
    let unlisted = json!({"id": "gpt-6.3-astra", "reasoningLevels": ["high", "max", "ultra"]});
    assert_eq!(effort_options_for("openai-oauth", &unlisted, None), ["high", "max", "ultra"]);
    assert_eq!(coerce_effort_for("openai-oauth", &roster, "persistent", Some(&refused(&["persistent"]))).as_deref(), Some("max"));
    assert_eq!(default_effort_for("openai-oauth", &roster, None).as_deref(), Some("high"));

    // The public API lists no levels: the documented model gains persistent, its dated snapshot too, and nothing else does.
    for id in ["gpt-6.3-astra", "gpt-6.3-astra-2026-11-20"] {
        assert_eq!(effort_options_for("openai", &json!({"id": id}), None).last().map(String::as_str), Some("persistent"), "{id}");
    }
    for id in ["gpt-6.2-astra", "gpt-6.3-astra-healthcare"] {
        assert!(!effort_options_for("openai", &json!({"id": id}), None).contains(&"persistent".to_owned()), "{id}");
    }
    assert!(
        effort_options_for("openai", &json!({"id": "gpt-6.3-astra"}), Some(&refused(&["persistent"]))).iter().all(|l| l != "persistent"),
        "a refusal removes it"
    );

    // Never a default: a model with persistent still defaults to high.
    assert_eq!(default_effort_for("openai", &listed, None).as_deref(), Some("high"));
}

/// Only the two OpenAI routes have a wire implementation; other providers step down.
#[test]
fn persistent_declared_by_another_provider_is_not_offered() {
    let declared = |id: &str| json!({"id": id, "reasoningOptions": [{"type": "effort", "values": ["low", "medium", "high", "persistent"]}]});
    for provider in ["cursor", "openrouter", "xai"] {
        let row = declared("gpt-6.3-astra");
        let options = effort_options_for(provider, &row, None);
        assert_eq!(options, ["low", "medium", "high"], "{provider}");
        assert!(effort_items_for(provider, &row, None, None).iter().all(|item| item.value != "persistent"), "{provider}");
        assert_eq!(coerce_effort_for(provider, &row, "persistent", None).as_deref(), Some("high"), "{provider}");
    }
    let custom = json!({"id": "astra-proxy", "customReasoning": true, "reasoningLevels": ["high", "persistent"]});
    assert!(!effort_options_for("my-gateway", &custom, None).contains(&"persistent".to_owned()), "a custom row's own list neither");
    assert!(effort_options_for("openai", &declared("gpt-6.3-astra"), None).contains(&"persistent".to_owned()), "the public API keeps it");
}

/// A model whose catalog row has not loaded keeps a saved `persistent` only where its id alone shows it takes it.
#[test]
fn a_cold_row_keeps_persistent_only_where_the_id_shows_the_model_takes_it() {
    let resolve = |provider: &str, model: &str| {
        mixdog_ai::effort::resolve_route_effort(&mixdog_ai::effort::EffortResolveInput {
            provider,
            model,
            route_effort: Some("persistent"),
            ..mixdog_ai::effort::EffortResolveInput::default()
        })
    };
    assert_eq!(resolve("openai", "gpt-6.3-astra").as_deref(), Some("persistent"));
    assert_eq!(resolve("openai", "gpt-5.4").as_deref(), Some("xhigh"), "steps down along the provider's ladder");
    assert_eq!(resolve("openai-oauth", "gpt-6.3-astra"), None, "no known ladder: the route's default runs");
    assert_eq!(resolve("anthropic", "claude-opus-5"), None);
}

#[test]
fn a_saved_effort_that_is_not_a_level_is_no_effort_rather_than_an_error() {
    assert_eq!(normalize_saved_effort(Some(&json!("Medium"))).as_deref(), Some("medium"));
    assert_eq!(normalize_saved_effort(Some(&json!("turbo"))), None);
    assert_eq!(normalize_saved_effort(Some(&json!("auto"))), None);
    assert_eq!(normalize_saved_effort(None), None);
}

#[test]
fn the_levels_a_row_declares_win_in_order_options_then_levels_and_only_known_levels_survive_once() {
    let options = json!({"id": "m", "family": "opus", "reasoningOptions": [{"type": "text", "values": ["x"]}, {"type": "Effort", "values": ["Low", "low", "HIGH", "turbo", ""]}], "reasoningLevels": ["medium"]});
    assert_eq!(effort_options_for("anthropic", &options, None), ["low", "high"]);
    let levels = json!({"id": "m", "family": "opus", "reasoningLevels": [" Medium ", "ultra", "bogus"]});
    assert_eq!(effort_options_for("anthropic", &levels, None), ["medium", "ultra"], "declared order is kept, no sorting");
    let empty_option = json!({"id": "m", "reasoningOptions": [{"type": "effort", "values": []}], "reasoningLevels": ["medium"]});
    assert_eq!(effort_options_for("openai", &empty_option, None), ["medium"], "an option with no values leaves the levels the word");
}

#[test]
fn a_row_that_declares_nothing_takes_its_families_ladder_then_its_providers_then_none() {
    let family = |family: &str| effort_options_for("anthropic", &json!({"id": "m", "family": family}), None);
    assert_eq!(family("opus"), ["low", "medium", "high", "xhigh", "max"]);
    assert_eq!(family("Sonnet"), ["low", "medium", "high"]);
    assert!(family("haiku").is_empty(), "a family known to have no effort has an empty ladder");
    assert_eq!(family("gpt-5.5"), ["none", "low", "medium", "high", "xhigh"]);
    assert_eq!(family("gpt-nano"), ["none", "low", "medium", "high"]);
    assert_eq!(family("grok"), ["low", "medium", "high", "xhigh"]);
    let provider = |provider: &str| effort_options_for(provider, &json!({"id": "m"}), None);
    assert_eq!(provider("openai"), ["none", "low", "medium", "high", "xhigh"]);
    assert_eq!(provider("xai"), ["low", "medium", "high", "xhigh"], "xAI cannot turn reasoning off");
    assert_eq!(provider("mimo-oauth"), ["minimal", "low", "medium", "high"]);
    assert_eq!(provider("command-code-oauth"), ["low", "medium", "high"]);
    assert!(provider("somebody-else").is_empty());
    assert_eq!(
        effort_options_for("openai", &json!({"id": "m", "family": "unknown-family"}), None),
        ["none", "low", "medium", "high", "xhigh"],
        "an unknown family falls through to the provider"
    );
}

#[test]
fn deepseeks_documented_models_offer_off_and_three_levels_and_an_unknown_one_nothing() {
    for id in ["deepseek-flash", "deepseek-v4-flash", "deepseek-v4-pro"] {
        assert_eq!(effort_options_for("deepseek", &json!({"id": id}), None), ["none", "low", "high", "max"], "{id}");
    }
    assert!(effort_options_for("deepseek", &json!({"id": "deepseek-v9-preview"}), None).is_empty(), "nothing is inferred for an unknown model");
    let pro = |extra: Value| {
        let mut row = json!({"id": "deepseek-v4-pro"});
        row.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        row
    };
    assert_eq!(effort_options_for("deepseek", &pro(json!({"reasoningLevels": ["high"]})), None), ["high"], "a catalog declaration wins");
    assert!(effort_options_for("deepseek", &pro(json!({"supportsReasoning": false})), None).is_empty(), "a non-reasoning flag wins");
    assert_eq!(effort_options_for("deepseek", &pro(json!({})), Some(&refused(&["max"]))), ["none", "low", "high"]);
}

#[test]
fn a_stored_deepseek_level_the_ladder_lacks_runs_where_deepseek_ran_it_before() {
    let pro = json!({"id": "deepseek-v4-pro"});
    let coerce = |effort: &str| coerce_effort_for("deepseek", &pro, effort, None);
    for kept in ["none", "low", "high", "max"] {
        assert_eq!(coerce(kept).as_deref(), Some(kept), "{kept}");
    }
    for (stored, runs) in [("medium", "high"), ("xhigh", "high"), ("minimal", "low"), ("ultra", "max")] {
        assert_eq!(coerce(stored).as_deref(), Some(runs), "{stored}");
    }
    assert_eq!(coerce_effort_for("deepseek", &pro, "medium", Some(&refused(&["high"]))).as_deref(), Some("low"), "a refused high is not chosen");
}

/// A route whose row is still cold (its id alone, or none) reports the level DeepSeek's wire sends, not the stored one.
#[test]
fn a_cold_deepseek_row_reports_the_effort_its_wire_sends() {
    let cold = json!({"id": "deepseek-v4-pro"});
    let resolve = |model: &str, meta: Option<&Value>, effort: &str| {
        mixdog_ai::effort::resolve_route_effort(&mixdog_ai::effort::EffortResolveInput {
            provider: "deepseek",
            model,
            route_effort: Some(effort),
            model_meta: meta,
            ..mixdog_ai::effort::EffortResolveInput::default()
        })
    };
    for meta in [Some(&cold), None] {
        assert_eq!(resolve("deepseek-v4-pro", meta, "medium").as_deref(), Some("high"), "{meta:?}");
        assert_eq!(resolve("deepseek-v4-pro", meta, "none").as_deref(), Some("none"), "{meta:?}");
    }
    let unknown = json!({"id": "deepseek-v9-preview"});
    assert_eq!(resolve("deepseek-v9-preview", Some(&unknown), "medium").as_deref(), Some("medium"), "an undocumented model is not coerced");
}

#[test]
fn a_custom_providers_row_is_authoritative_and_gets_no_family_or_provider_ladder() {
    let undeclared = json!({"id": "m", "family": "opus", "customReasoning": true});
    assert!(effort_options_for("openai", &undeclared, None).is_empty());
    let declared = json!({"id": "m", "customReasoning": true, "reasoningOptions": [{"type": "effort", "values": ["high", "low"]}]});
    assert_eq!(effort_options_for("custom-x", &declared, None), ["low", "high"], "ranked weakest first");
    assert_eq!(custom_levels(&declared), Some(vec!["low".to_owned(), "high".to_owned()]));
    assert_eq!(custom_levels(&json!({"id": "m"})), None);
    assert_eq!(custom_levels(&json!({"id": "m", "reasoningLevels": []})), Some(Vec::new()), "an explicit empty list means no reasoning");
}

#[test]
fn what_an_endpoint_refused_is_taken_off_the_ladder_but_only_for_a_row_with_an_id() {
    let row = json!({"id": "m", "family": "opus"});
    assert_eq!(effort_options_for("anthropic", &row, Some(&refused(&["max", "xhigh"]))), ["low", "medium", "high"]);
    assert_eq!(effort_options_for("anthropic", &json!({"family": "opus"}), Some(&refused(&["max"]))).len(), 5, "a row without an id is not filtered");
    let named = RejectionEntry { rejected: Vec::new(), allowed: vec!["low".into(), "medium".into()] };
    assert_eq!(effort_options_for("anthropic", &row, Some(&named)), ["low", "medium"], "a list the endpoint named refuses everything outside it");
    assert_eq!(named.levels(), set(&["none", "minimal", "high", "xhigh", "max", "ultra", "persistent"]));
    assert_eq!(refused(&["high"]).levels(), set(&["high"]));
    assert!(RejectionEntry::default().levels().is_empty());
}

#[test]
fn a_requested_effort_the_route_offers_is_kept_and_one_it_does_not_lands_on_the_nearest_lower_it_does() {
    let opus = json!({"id": "m", "family": "opus"});
    assert_eq!(coerce_effort_for("anthropic", &opus, "high", None).as_deref(), Some("high"));
    assert_eq!(coerce_effort_for("anthropic", &opus, "ultra", None).as_deref(), Some("max"));
    assert_eq!(coerce_effort_for("anthropic", &opus, "minimal", None).as_deref(), Some("low"), "minimal looks up before it gives up");
    assert_eq!(coerce_effort_for("anthropic", &opus, "none", None), None, "none is never replaced by a real level");
    let sonnet = json!({"id": "m", "family": "sonnet"});
    assert_eq!(coerce_effort_for("anthropic", &sonnet, "max", None).as_deref(), Some("high"));
    assert_eq!(coerce_effort_for("anthropic", &sonnet, "xhigh", None).as_deref(), Some("high"));
    assert_eq!(coerce_effort_for("anthropic", &json!({"id": "m", "family": "haiku"}), "low", None), None);
    assert_eq!(coerce_effort_for("anthropic", &opus, "", None), None);
    assert_eq!(coerce_effort_for("anthropic", &opus, "high", Some(&refused(&["high"]))).as_deref(), Some("medium"));
    assert_eq!(coerce_effort_for("anthropic", &opus, "turbo", None), None);
}

#[test]
fn a_custom_rows_effort_snaps_down_to_what_it_declares_and_never_up() {
    let row = json!({"id": "m", "customReasoning": true, "reasoningLevels": ["low", "high"]});
    assert_eq!(coerce_effort_for("custom-x", &row, "medium", None).as_deref(), Some("low"));
    assert_eq!(coerce_effort_for("custom-x", &row, "max", None).as_deref(), Some("high"));
    assert_eq!(coerce_effort_for("custom-x", &row, "high", None).as_deref(), Some("high"));
    assert_eq!(coerce_effort_for("custom-x", &row, "none", None), None);
    assert_eq!(
        coerce_effort_for("custom-x", &json!({"id": "m", "customReasoning": true, "reasoningLevels": ["medium"]}), "low", None),
        None,
        "nothing at or below the request"
    );
}

#[test]
fn the_picker_lists_each_level_with_its_label_and_marks_the_current_one() {
    let items = effort_items_for("anthropic", &json!({"id": "m", "family": "opus"}), Some("high"), None);
    let shown: Vec<(&str, &str, &str)> = items.iter().map(|i| (i.value.as_str(), i.label.as_str(), i.description.as_str())).collect();
    assert_eq!(shown, [("low", "Low", ""), ("medium", "Medium", ""), ("high", "High", "current"), ("xhigh", "Extra High", ""), ("max", "Max", "")]);
    let none_active = effort_items_for("openai", &json!({"id": "m"}), None, None);
    assert_eq!(none_active[0].label, "None");
    assert!(none_active.iter().all(|i| i.description.is_empty()));
}

#[test]
fn a_refused_level_steps_down_to_the_nearest_open_lower_level() {
    assert_eq!(nearest_accepted_effort("high", &set(&["high"]), false), Some("medium"));
    assert_eq!(nearest_accepted_effort("high", &set(&["high", "medium"]), false), Some("low"));
    assert_eq!(nearest_accepted_effort("xhigh", &set(&["xhigh", "high", "medium", "low", "minimal"]), false), Some("none"));
    assert_eq!(nearest_accepted_effort("low", &set(&["low", "minimal", "none"]), false), None, "nothing lower is open");
    assert_eq!(nearest_accepted_effort("turbo", &set(&[]), true), None, "not a level");
}

#[test]
fn when_the_accepted_levels_are_known_a_level_with_nothing_lower_open_steps_up_to_the_lowest_open_one() {
    assert_eq!(nearest_accepted_effort("low", &set(&["none", "minimal", "low", "xhigh", "max", "ultra"]), true), Some("medium"));
    assert_eq!(nearest_accepted_effort("none", &set(&["none"]), true), Some("minimal"));
    assert_eq!(nearest_accepted_effort("none", &set(&["none"]), false), None);
}

#[test]
fn a_request_whose_level_was_refused_is_stepped_down_and_every_effort_field_follows() {
    let entry = refused(&["high"]);
    let opts = json!({"effort": "high", "temperature": 0.2, "xaiReasoningEffort": "high", "deepseekReasoningEffort": "high"});
    assert_eq!(
        clamp_effort_opts(&opts, None, None, Some(&entry)),
        json!({"effort": "medium", "temperature": 0.2, "xaiReasoningEffort": "medium", "deepseekReasoningEffort": "medium"}),
        "a provider's own effort field present in the request moves with it, an absent one is not invented"
    );
    let untouched = json!({"effort": "low"});
    assert_eq!(clamp_effort_opts(&untouched, None, None, Some(&entry)), untouched, "an accepted level stays");
    assert_eq!(clamp_effort_opts(&untouched, None, None, None), untouched);
    let none = json!({"model": "m"});
    assert_eq!(
        clamp_effort_opts(&none, Some(&json!("high")), None, Some(&entry)),
        json!({"model": "m", "effort": "medium"}),
        "the configured effort stands in when the request names none"
    );
    assert_eq!(clamp_effort_opts(&json!({"effort": "bogus"}), None, None, Some(&entry)), json!({"effort": "bogus"}));
}

#[test]
fn a_wire_that_accepts_only_some_levels_steps_a_level_it_does_not_accept_down_but_leaves_foreign_levels() {
    let opts = json!({"effort": "high"});
    assert_eq!(clamp_effort_opts(&opts, None, Some(&["low", "high"]), Some(&refused(&["high"]))), json!({"effort": "low"}));
    assert_eq!(
        clamp_effort_opts(&opts, None, Some(&["low", "medium"]), Some(&refused(&["high"]))),
        opts,
        "a level outside the wire's ladder is not this clamp's to change"
    );
    let named = RejectionEntry { rejected: Vec::new(), allowed: vec!["medium".into()] };
    assert_eq!(
        clamp_effort_opts(&json!({"effort": "low"}), None, None, Some(&named)),
        json!({"effort": "medium"}),
        "with the endpoint's list known the step may go up"
    );
    assert_eq!(
        clamp_effort_opts(&json!({"effort": "low"}), None, None, Some(&refused(&["low", "minimal", "none"]))),
        json!({"effort": "low"}),
        "no list, nothing lower: left as asked"
    );
}

#[test]
fn default_effort_picks_high_clamped_to_nearest_supported_level_and_ignores_catalog_default() {
    let gpt_sub = json!({ "id": "gpt-6.2-sol", "defaultEffort": "low", "reasoningLevels": ["low", "medium", "high", "xhigh"] });
    assert_eq!(default_effort_for("openai-oauth", &gpt_sub, None).as_deref(), Some("high"));

    let gpt_api = json!({ "id": "gpt-5.4", "reasoningLevels": ["none", "low", "medium", "high", "xhigh"] });
    assert_eq!(default_effort_for("openai", &gpt_api, None).as_deref(), Some("high"));

    let claude = json!({ "id": "claude-sonnet-4-6", "family": "sonnet" });
    assert_eq!(default_effort_for("anthropic-oauth", &claude, None).as_deref(), Some("high"));

    let opus47 = json!({ "id": "claude-opus-4-7-20260101", "family": "opus" });
    assert_eq!(default_effort_for("anthropic-oauth", &opus47, None).as_deref(), Some("xhigh"));
    assert_eq!(default_effort_for("anthropic", &opus47, Some(&refused(&["xhigh"]))).as_deref(), Some("high"));
    let opus48 = json!({ "id": "claude-opus-4-8", "family": "opus" });
    assert_eq!(default_effort_for("anthropic-oauth", &opus48, None).as_deref(), Some("high"));

    let haiku = json!({ "id": "claude-haiku-4-5", "family": "haiku" });
    assert_eq!(default_effort_for("anthropic-oauth", &haiku, None), None);

    let gemini = json!({ "id": "gemini-3.8-flash", "reasoningOptions": [{"type": "effort", "values": ["minimal", "low", "medium", "high"]}] });
    assert_eq!(default_effort_for("google", &gemini, None).as_deref(), Some("high"));

    assert_eq!(default_effort_from_options(&["low", "medium"]).as_deref(), Some("medium"));
    assert_eq!(default_effort_from_options(&["xhigh", "max"]).as_deref(), Some("xhigh"));
    assert_eq!(default_effort_from_options(&["medium", "xhigh"]).as_deref(), Some("medium"), "distance tie breaks lower");
    assert_eq!(default_effort_from_options(&["none", "low"]).as_deref(), Some("low"));
    assert_eq!(default_effort_from_options::<&str>(&[]), None);
}

#[test]
fn thinking_level_parameter_acts_as_explicit_choice_for_resolution_and_route_state() {
    let meta = json!({
        "id": "gemini-3-flash-preview",
        "provider": "gemini",
        "reasoningOptions": [{ "type": "effort", "values": ["minimal", "low", "medium", "high"] }]
    });
    let params = json!({ "thinkingLevel": "low" });
    let resolved = mixdog_ai::effort::resolve_route_effort(&mixdog_ai::effort::EffortResolveInput {
        provider: "gemini",
        model: "gemini-3-flash-preview",
        model_meta: Some(&meta),
        model_parameters: Some(&params),
        ..mixdog_ai::effort::EffortResolveInput::default()
    });
    assert_eq!(resolved.as_deref(), Some("low"), "saved thinkingLevel is an explicit choice, not overridden by default high");

    let config = serde_json::Map::new();
    let target = json!({
        "provider": "gemini",
        "model": "gemini-3-flash-preview",
        "modelParameters": { "thinkingLevel": "low" }
    })
    .as_object()
    .cloned()
    .unwrap();
    let refreshed = mixdog_ai::service::admin_route::refresh_route_fields(&config, &target, Some(&meta), "gemini", None, &|_, _, _, _| false, &|_, _| None);
    assert_eq!(refreshed["effectiveEffort"], json!("low"), "route state must display Low to match what Google sends");
}

#[test]
fn web_search_model_row_ignores_main_saved_effort_and_matches_search_sender() {
    struct StubFacts;
    impl mixdog_ai::service::admin_models::HydrationFacts for StubFacts {
        fn fast_capable(&self, _: &str, _: &Value) -> bool {
            false
        }
        fn ultrafast_capable(&self, _: &str, _: &Value) -> bool {
            false
        }
        fn effort_items(&self, provider: &str, row: &Value) -> Value {
            Value::Array(
                mixdog_ai::effort::effort_items_for(provider, row, None, None)
                    .into_iter()
                    .map(|item| json!({ "value": item.value, "label": item.label, "description": item.description }))
                    .collect(),
            )
        }
        fn effort_configuration_mode(&self, _: &str, _: &str, _: &Value) -> bool {
            false
        }
        fn custom_auto_effort_capable(&self, _: &str, _: Option<&Value>, _: &Value) -> bool {
            false
        }
        fn provider_config(&self, _: &str) -> serde_json::Map<String, Value> {
            serde_json::Map::new()
        }
    }

    let cfg = json!({
        "modelSettings": {
            "openai/gpt-5": { "effort": "low" }
        }
    })
    .as_object()
    .cloned()
    .unwrap();
    let row = json!({
        "provider": "openai",
        "id": "gpt-5",
        "reasoningLevels": ["low", "medium", "high"]
    });
    let main_row = mixdog_ai::service::admin_models::hydrate_provider_model_row(&cfg, &row, &StubFacts);
    assert_eq!(main_row["savedEffort"], json!("low"));
    assert_eq!(main_row["resolvedEffort"], json!("high"), "the default a route with no effort sends; the saved choice stays beside it");

    let search_row = mixdog_ai::service::admin_models::hydrate_web_search_model_row(&cfg, &row, &StubFacts);
    assert_eq!(search_row["savedEffort"], Value::Null, "web search row must not inherit Main savedEffort");
    assert_eq!(search_row["resolvedEffort"], json!("high"), "web search row must resolve to high matching search sender");

    let cfg_with_provider = json!({
        "modelSettings": { "openai/gpt-5": { "effort": "low" } },
        "providers": { "openai": { "reasoningEffort": "medium" } }
    })
    .as_object()
    .cloned()
    .unwrap();
    let search_provider_row = mixdog_ai::service::admin_models::hydrate_web_search_model_row(&cfg_with_provider, &row, &StubFacts);
    assert_eq!(search_provider_row["resolvedEffort"], json!("medium"), "web search row still honors provider reasoningEffort");
}
