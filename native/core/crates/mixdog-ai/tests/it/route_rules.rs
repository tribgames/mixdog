//! Route resolution and the saved per-model settings: how a request becomes a route over the user's presets and saved
//! choices, what a selection is allowed to say, how a route's context window is sized, and what the Lead preset keeps.

use mixdog_ai::service::admin_route::ContextState;
use mixdog_ai::service::admin_route::Obj;
use mixdog_ai::service::admin_route::finish_chain_entry;
use mixdog_ai::service::admin_route::is_likely_raw_model_id;
use mixdog_ai::service::admin_route::normalize_workflow_route;
use mixdog_ai::service::admin_route::persist_adopted_model_settings;
use mixdog_ai::service::admin_route::refresh_route_fields;
use mixdog_ai::service::admin_route::required_model_selection;
use mixdog_ai::service::admin_route::resolve_default_provider;
use mixdog_ai::service::admin_route::resolve_route;
use mixdog_ai::service::admin_route::resolve_route_context_state;
use mixdog_ai::service::admin_route::route_model_display;
use mixdog_ai::service::admin_route::save_model_settings;
use mixdog_ai::service::admin_route::start_chain_entry;
use mixdog_ai::service::admin_route::tunes_non_main_model;
use mixdog_ai::service::admin_route::upsert_workflow_preset;
use mixdog_ai::service::admin_route::validate_requested_model_selector;
use serde_json::Value;
use serde_json::json;

fn obj(value: Value) -> Obj {
    value.as_object().cloned().unwrap()
}

fn known(names: &'static [&'static str]) -> impl Fn(&str, &Obj) -> bool {
    move |provider, _| names.contains(&provider)
}

fn lead_config() -> Obj {
    obj(json!({
        "default": "lead",
        "presets": [{"id": "lead", "name": "Lead", "provider": "openai-oauth", "model": "gpt-5", "effort": "high", "fast": true}],
        "modelSettings": {"openai-oauth/gpt-5": {"effort": "low", "fast": false, "modelParameters": {"context": "1m"}, "contextPercent": 60}},
    }))
}

// the default provider

#[test]
fn the_default_provider_is_the_default_presets_when_it_is_known_else_the_built_in_one() {
    let config = lead_config();
    assert_eq!(resolve_default_provider(&config, &known(&["openai-oauth"])), "openai-oauth");
    assert_eq!(resolve_default_provider(&config, &known(&[])), "anthropic-oauth");
    assert_eq!(resolve_default_provider(&Obj::new(), &known(&["openai-oauth"])), "anthropic-oauth");
}

#[test]
fn the_validator_is_asked_about_the_trimmed_preset_provider_with_the_saved_config() {
    let config = obj(json!({"default": "p", "presets": [{"id": "p", "provider": "  box  ", "model": "m"}], "marker": 1}));
    let seen = std::cell::RefCell::new(Vec::new());
    let provider = resolve_default_provider(&config, &|name: &str, cfg: &Obj| {
        seen.borrow_mut().push((name.to_owned(), cfg.get("marker").cloned()));
        true
    });
    assert_eq!(provider, "box");
    assert_eq!(seen.into_inner(), [("box".to_owned(), Some(json!(1)))]);
}

// resolve_route

#[test]
fn a_request_naming_nothing_follows_the_default_preset_with_its_values() {
    let route = resolve_route(&lead_config(), &Obj::new(), &known(&[])).unwrap();
    assert_eq!((route["provider"].clone(), route["model"].clone()), (json!("openai-oauth"), json!("gpt-5")));
    assert_eq!(route["preset"]["id"], "lead");
    // The user's saved choices for the model come before the preset's own values.
    assert_eq!((route["effort"].clone(), route["fast"].clone()), (json!("low"), json!(false)));
    assert_eq!((route["modelParameters"].clone(), route["contextPercent"].clone()), (json!({"context": "1m"}), json!(60)));
    assert_eq!(route["effortAuto"], json!(false), "a config that never turned Auto on resolves an unflagged route to a manual level");
}

#[test]
fn a_model_that_names_a_preset_by_id_or_name_selects_that_preset_in_any_letter_case() {
    let config = obj(json!({"presets": [{"id": "work", "name": "Work Horse", "provider": "anthropic-oauth", "model": "claude-opus-4-5", "fast": true}]}));
    for name in ["work", "WORK", " Work Horse "] {
        let route = resolve_route(&config, &obj(json!({"model": name})), &known(&[])).unwrap();
        assert_eq!(
            (route["provider"].clone(), route["model"].clone(), route["fast"].clone()),
            (json!("anthropic-oauth"), json!("claude-opus-4-5"), json!(true)),
            "{name}"
        );
    }
}

#[test]
fn a_named_provider_and_model_bypass_the_presets_and_start_from_the_saved_settings() {
    let config = lead_config();
    let route = resolve_route(&config, &obj(json!({"provider": "openai-oauth", "model": "gpt-5"})), &known(&[])).unwrap();
    assert_eq!(route["preset"], Value::Null);
    assert_eq!((route["effort"].clone(), route["fast"].clone()), (json!("low"), json!(false)));
    let other = resolve_route(&config, &obj(json!({"provider": "openai-oauth", "model": "gpt-4.1"})), &known(&[])).unwrap();
    assert_eq!((other["effort"].clone(), other["fast"].clone(), other["modelParameters"].clone()), (Value::Null, json!(false), json!({})));
}

#[test]
fn a_model_without_a_provider_runs_on_the_default_provider() {
    let route = resolve_route(&Obj::new(), &obj(json!({"model": "gpt-5"})), &known(&[])).unwrap();
    assert_eq!((route["provider"].clone(), route["model"].clone()), (json!("anthropic-oauth"), json!("gpt-5")));
}

#[test]
fn what_the_request_states_overrides_what_is_saved() {
    let config = lead_config();
    let ask = |extra: Value| {
        let mut request = obj(json!({"provider": "openai-oauth", "model": "gpt-5"}));
        request.extend(obj(extra));
        resolve_route(&config, &request, &known(&[])).unwrap()
    };
    let route = ask(json!({"effort": "HIGH", "fast": true, "effortAuto": false, "modelParameters": {" k ": " v ", "empty": " "}}));
    assert_eq!((route["effort"].clone(), route["fast"].clone(), route["effortAuto"].clone()), (json!("high"), json!(true), json!(false)));
    assert_eq!(route["modelParameters"], json!({"k": "v"}), "keys and values are trimmed and an empty one is dropped");
    assert_eq!(ask(json!({"effort": "auto"}))["effort"], Value::Null, "auto means no fixed effort");
    assert_eq!(ask(json!({"effort": ""}))["effort"], Value::Null);
}

#[test]
fn an_effort_the_product_does_not_know_refuses_the_request() {
    let error = resolve_route(&Obj::new(), &obj(json!({"provider": "p", "model": "m", "effort": "bogus"})), &known(&[])).unwrap_err();
    assert!(error.starts_with("effort must be one of auto, "), "{error}");
}

#[test]
fn a_context_choice_is_a_percent_in_ten_point_steps_or_a_token_count_never_both() {
    let config = lead_config();
    let ask = |extra: Value| {
        let mut request = obj(json!({"provider": "openai-oauth", "model": "gpt-5"}));
        request.extend(obj(extra));
        resolve_route(&config, &request, &known(&[])).unwrap()
    };
    let by_percent = ask(json!({"contextPercent": 55}));
    assert_eq!(by_percent["contextPercent"], 60, "55 rounds to the nearest ten, halves upward");
    assert!(by_percent.get("contextTokens").is_none());
    let by_tokens = ask(json!({"contextTokens": 120000.4}));
    assert_eq!(by_tokens["contextTokens"], 120000);
    assert!(by_tokens.get("contextPercent").is_none(), "an explicit token count drops the saved percent");
    for bad in [json!(0), json!(-5), json!("x")] {
        assert!(ask(json!({"contextPercent": bad})).get("contextPercent").is_none(), "an unusable percent is no choice");
    }
    assert_eq!(ask(json!({"contextPercent": 5}))["contextPercent"], 10, "below the range is clamped up");
    assert_eq!(ask(json!({"contextPercent": 500}))["contextPercent"], 100);
}

// saving

fn route_of(value: Value) -> Obj {
    obj(value)
}

#[test]
fn saving_a_route_keeps_its_choices_under_provider_slash_model() {
    let mut config = Obj::new();
    let route = route_of(
        json!({"provider": "openai-oauth", "model": "gpt-5", "effort": "high", "fast": true, "effortAuto": false, "modelParameters": {"context": "1m", " ": "x"}}),
    );
    save_model_settings(&mut config, &route, true);
    assert_eq!(
        config["modelSettings"]["openai-oauth/gpt-5"],
        json!({"effort": "high", "fast": true, "effortAuto": false, "modelParameters": {"context": "1m"}})
    );
}

#[test]
fn fast_is_saved_only_for_a_model_that_can_run_it_and_default_choices_are_not_saved() {
    let mut config =
        obj(json!({"modelSettings": {"p/m": {"effort": "low", "effortAuto": false, "modelParameters": {"a": "b"}, "contextPercent": 40, "contextTokens": 9}}}));
    let route = route_of(json!({"provider": "p", "model": "m", "fast": true, "effortAuto": true, "contextPercent": 50, "contextDefaultPercent": 50}));
    save_model_settings(&mut config, &route, false);
    let saved = &config["modelSettings"]["p/m"];
    assert_eq!(saved["fast"], false, "a model without Fast saves it off");
    assert_eq!(saved["effortAuto"], true, "explicit Auto choice is preserved so the legacy switch never overrides it");
    for gone in ["effort", "modelParameters", "contextPercent", "contextTokens"] {
        assert!(saved.get(gone).is_none(), "{gone}");
    }
}

#[test]
fn effort_auto_and_legacy_conversion_survive_route_resolution_and_workflow_normalization() {
    let known = |_: &str, _: &Obj| true;
    let default_on = obj(json!({ "modules": { "autoEffort": { "enabled": true } } }));
    let switch_off = obj(json!({ "modules": { "autoEffort": { "enabled": false } } }));

    // New route without explicit effortAuto always starts at Manual even when the switch is on.
    let unflagged_on = resolve_route(&default_on, &obj(json!({ "provider": "openai", "model": "gpt-5", "effort": "high" })), &known).unwrap();
    assert_eq!((&unflagged_on["effort"], &unflagged_on["effortAuto"]), (&json!("high"), &json!(false)));
    let unflagged_off = resolve_route(&switch_off, &obj(json!({ "provider": "openai", "model": "gpt-5", "effort": "high" })), &known).unwrap();
    assert_eq!((&unflagged_off["effort"], &unflagged_off["effortAuto"]), (&json!("high"), &json!(false)));
    let saved_unflagged_on_cfg = obj(json!({
        "modules": { "autoEffort": { "enabled": true } },
        "modelSettings": { "openai/gpt-5": { "effort": "high" } }
    }));
    let saved_unflagged_on = resolve_route(&saved_unflagged_on_cfg, &obj(json!({ "provider": "openai", "model": "gpt-5" })), &known).unwrap();
    assert_eq!(saved_unflagged_on["effortAuto"], json!(false), "saved modelSettings without effortAuto stays Manual even when switch is on");

    // Pre-update legacy `autoEffort: true` is converted with the switch: OFF -> Manual, ON -> Auto.
    let legacy_true_off =
        resolve_route(&switch_off, &obj(json!({ "provider": "openai", "model": "gpt-5", "effort": "high", "autoEffort": true })), &known).unwrap();
    assert_eq!(legacy_true_off["effortAuto"], json!(false), "legacy autoEffort: true is Manual when switch is off");
    let legacy_true_on =
        resolve_route(&default_on, &obj(json!({ "provider": "openai", "model": "gpt-5", "effort": "high", "autoEffort": true })), &known).unwrap();
    assert_eq!(legacy_true_on["effortAuto"], json!(true), "legacy autoEffort: true is Auto when switch is on");

    let explicit_off =
        resolve_route(&default_on, &obj(json!({ "provider": "openai", "model": "gpt-5", "effort": "high", "effortAuto": false })), &known).unwrap();
    assert_eq!((&explicit_off["effort"], &explicit_off["effortAuto"]), (&json!("high"), &json!(false)));

    let picked_auto = resolve_route(&switch_off, &obj(json!({ "provider": "openai", "model": "gpt-5", "effort": "auto" })), &known).unwrap();
    assert_eq!((&picked_auto["effort"], &picked_auto["effortAuto"]), (&Value::Null, &json!(true)));

    let unpicked_off = resolve_route(&switch_off, &obj(json!({ "provider": "openai", "model": "gpt-5" })), &known).unwrap();
    assert_eq!(unpicked_off["effortAuto"], json!(false));
    let unpicked_on = resolve_route(&default_on, &obj(json!({ "provider": "openai", "model": "gpt-5" })), &known).unwrap();
    assert_eq!(unpicked_on["effortAuto"], json!(false));

    for (label, flag) in [("auto", true), ("manual", false)] {
        let stored = obj(json!({ "provider": "openai", "model": "gpt-5", "effort": "high", "effortAuto": flag }));
        let chain = start_chain_entry(&default_on, &obj(json!({ "provider": "openai", "model": "gpt-5", "effort": "low" })), &stored, &known).unwrap();
        assert_eq!(chain["effortAuto"], json!(flag), "start_chain_entry preserves {label}");

        let preset_route = obj(json!({ "provider": "openai", "model": "gpt-5", "effort": "high", "effortAuto": flag }));
        let presets = upsert_workflow_preset(&json!([]), "lead", &Value::Object(preset_route)).expect("upsert_workflow_preset");
        assert_eq!(presets[0]["effortAuto"], json!(flag), "upsert_workflow_preset preserves {label}");
    }

    let requested_override = mixdog_ai::service::admin_route::normalize_requested_workflow_route(
        &json!({ "provider": "openai", "model": "gpt-5", "effort": "high" }),
        &json!({ "provider": "openai", "model": "gpt-5", "effort": "medium", "effortAuto": true }),
        true,
    )
    .unwrap()
    .unwrap();
    assert_eq!(requested_override["effortAuto"], json!(false), "route's own explicit effort overrides fallback effortAuto");

    let requested_inherit = mixdog_ai::service::admin_route::normalize_requested_workflow_route(
        &json!({ "provider": "openai", "model": "gpt-5" }),
        &json!({ "provider": "openai", "model": "gpt-5", "effortAuto": true }),
        true,
    )
    .unwrap()
    .unwrap();
    assert_eq!(requested_inherit["effortAuto"], json!(true));

    let requested_auto = mixdog_ai::service::admin_route::normalize_requested_workflow_route(
        &json!({ "provider": "openai", "model": "gpt-5", "effort": "auto" }),
        &json!({ "provider": "openai", "model": "gpt-5", "effortAuto": false }),
        true,
    )
    .unwrap()
    .unwrap();
    assert!(requested_auto.get("effort").is_none());
    assert_eq!(requested_auto["effortAuto"], json!(true));

    let wf_auto = normalize_workflow_route(&json!({ "provider": "openai", "model": "gpt-5", "effortAuto": true }), &json!({}), false).unwrap().unwrap();
    assert_eq!(wf_auto["effortAuto"], json!(true));

    assert!(mixdog_ai::service::admin_route::config_default_auto_effort_with(&default_on, None, true), "turned on, Auto is the default");
    assert!(!mixdog_ai::service::admin_route::config_default_auto_effort_with(&obj(json!({})), None, true), "a fresh config has Auto off");
    assert!(!mixdog_ai::service::admin_route::config_default_auto_effort_with(&default_on, None, false), "unsupported ONNX disables default Auto");
    assert!(
        !mixdog_ai::service::admin_route::config_default_auto_effort_with(&default_on, Some("0"), true),
        "MIXDOG_FEATURE_AUTO_EFFORT=0 disables default Auto"
    );
    assert!(!mixdog_ai::service::admin_route::config_default_auto_effort_with(&default_on, Some("off"), true));
    assert!(
        mixdog_ai::service::admin_route::config_default_auto_effort_with(&switch_off, Some("1"), true),
        "MIXDOG_FEATURE_AUTO_EFFORT=1 enables default Auto"
    );
    assert!(!mixdog_ai::service::admin_route::config_default_auto_effort_with(&switch_off, Some(""), true), "empty env falls back to config");
}

#[test]
fn a_context_percent_other_than_the_models_default_is_saved_and_a_token_count_replaces_it() {
    let mut config = Obj::new();
    save_model_settings(&mut config, &route_of(json!({"provider": "p", "model": "m", "contextPercent": 44, "contextDefaultPercent": 100})), true);
    assert_eq!(config["modelSettings"]["p/m"]["contextPercent"], 40);
    save_model_settings(&mut config, &route_of(json!({"provider": "p", "model": "m", "contextTokens": 123456, "contextPercent": 40})), true);
    let saved = &config["modelSettings"]["p/m"];
    assert_eq!(saved["contextTokens"], 123456);
    assert!(saved.get("contextPercent").is_none());
}

#[test]
fn a_route_without_a_model_saves_nothing() {
    let mut config = Obj::new();
    save_model_settings(&mut config, &route_of(json!({"provider": "p", "model": " "})), true);
    assert!(config.is_empty());
}

// context windows

fn state(route: Value, meta: Value) -> ContextState {
    resolve_route_context_state(&obj(route), Some(&meta))
}

#[test]
fn a_route_without_a_known_window_has_no_context_state() {
    assert_eq!(resolve_route_context_state(&obj(json!({"provider": "openai"})), None), ContextState::default());
    assert_eq!(state(json!({"provider": "openai"}), json!({"contextWindow": 0})), ContextState::default());
}

#[test]
fn the_default_window_is_chosen_unless_a_percent_or_a_token_count_says_otherwise() {
    let meta = json!({"contextWindow": 200_000, "maxContextWindow": 1_000_000});
    let default = state(json!({"provider": "openai"}), meta.clone());
    assert_eq!(
        (default.context_percent, default.context_default_percent, default.selected_context_window, default.context_tokens),
        (Some(20.0), Some(20.0), Some(200_000.0), None)
    );
    let half = state(json!({"provider": "openai", "contextPercent": 50}), meta.clone());
    assert_eq!((half.context_percent, half.selected_context_window, half.context_tokens), (Some(50.0), Some(500_000.0), None));
    let tokens = state(json!({"provider": "openai", "contextTokens": 300_000}), meta.clone());
    assert_eq!((tokens.context_percent, tokens.selected_context_window, tokens.context_tokens), (Some(30.0), Some(300_000.0), Some(300_000.0)));
    // A count equal to the default window is the default, not a custom size.
    let same = state(json!({"provider": "openai", "contextTokens": 200_000}), meta);
    assert_eq!((same.context_percent, same.selected_context_window, same.context_tokens), (Some(20.0), Some(200_000.0), None));
}

#[test]
fn an_acp_route_has_the_provider_default_and_can_select_the_full_window() {
    let meta = json!({"contextWindow": 1_048_576, "maxContextWindow": 1_048_576});
    let provider = state(json!({"provider": "openai"}), meta.clone());
    assert_eq!(provider.selected_context_window, Some(500_000.0));
    for name in ["acp-antigravity", "acp-antigravity-cli", "acp-agent"] {
        let default = state(json!({"provider": name}), meta.clone());
        assert_eq!(default, provider);
        assert_eq!(default.context_default_percent, Some(50.0));
        assert_eq!(state(json!({"provider": name, "contextPercent": 50}), meta.clone()), default);
        assert_eq!(state(json!({"provider": name, "contextPercent": 100}), meta.clone()).selected_context_window, Some(1_048_576.0));
        assert_eq!(state(json!({"provider": name, "contextTokens": 700_000}), meta.clone()).context_tokens, Some(700_000.0));
        assert_eq!(state(json!({"provider": name}), json!({"contextWindow": 256_000})).selected_context_window, Some(256_000.0));
    }
    let config = obj(json!({"modelSettings": {"acp-antigravity/gemini-4-neon": {"contextPercent": 50}}}));
    let mut request = obj(json!({"provider": "acp-antigravity", "model": "gemini-4-neon"}));
    let pick = |request: &Obj| resolve_route_context_state(&resolve_route(&config, request, &|_, _| true).unwrap(), Some(&meta));
    assert_eq!(pick(&request).context_tokens, Some(524_288.0));
    request.insert("contextPercent".into(), json!(50));
    assert_eq!(pick(&request).selected_context_window, Some(500_000.0));
}

#[test]
fn a_token_count_never_selects_less_than_a_tenth_of_the_largest_window() {
    let meta = json!({"contextWindow": 200_000, "maxContextWindow": 1_000_000});
    let tiny = state(json!({"provider": "openai", "contextTokens": 1000}), meta);
    assert_eq!(tiny.selected_context_window, Some(100_000.0));
}

// what a selection may say

#[test]
fn a_valid_selection_comes_back_trimmed_with_only_what_it_stated() {
    let selection = json!({"model": " gpt-5 ", "provider": " openai-oauth ", "effort": " high ", "fast": true, "contextPercent": 50, "onlyIfEmpty": true});
    let checked = required_model_selection(&selection).unwrap();
    assert_eq!(
        Value::Object(checked),
        json!({"provider": "openai-oauth", "model": "gpt-5", "effort": "high", "fast": true, "contextPercent": 50, "onlyIfEmpty": true})
    );
    let plain = required_model_selection(&json!({"provider": "p", "model": "m", "onlyIfEmpty": false})).unwrap();
    assert!(!plain.contains_key("onlyIfEmpty"), "only a true flag is kept");
}

#[test]
fn a_selection_that_is_malformed_is_refused_with_the_field_named() {
    let refuse = |selection: Value| required_model_selection(&selection).unwrap_err();
    assert_eq!(refuse(json!("x")), "model selection is invalid.");
    assert_eq!(refuse(json!({"provider": "p", "model": "m", "extra": 1})), "model selection contains an unsupported field.");
    assert_eq!(refuse(json!({})), "selection.provider must be a string.");
    assert_eq!(refuse(json!({"provider": "  ", "model": "m"})), "selection.provider is invalid.");
    assert_eq!(refuse(json!({"provider": "p"})), "selection.model must be a string.");
    assert_eq!(refuse(json!({"provider": "p", "model": "m".repeat(513)})), "selection.model is invalid.");
    assert_eq!(refuse(json!({"provider": "p", "model": "m", "fast": "yes"})), "selection.fast must be a boolean.");
    assert_eq!(refuse(json!({"provider": "p", "model": "m", "autoEffort": 1})), "selection.autoEffort must be a boolean.");
    assert_eq!(refuse(json!({"provider": "p", "model": "m", "effort": 3})), "selection.effort must be a string.");
    assert_eq!(refuse(json!({"provider": "p", "model": "m", "onlyIfEmpty": "x"})), "selection.onlyIfEmpty must be a boolean.");
    assert_eq!(refuse(json!({"provider": "p", "model": "m", "modelParameters": {"a": 1}})), "selection.modelParameters must be a string map.");
    for tokens in [json!(0), json!(1.5), json!("9")] {
        assert_eq!(refuse(json!({"provider": "p", "model": "m", "contextTokens": tokens})), "selection.contextTokens must be a positive integer.");
    }
    for percent in [json!(5), json!(55), json!(110)] {
        assert_eq!(
            refuse(json!({"provider": "p", "model": "m", "contextPercent": percent})),
            "selection.contextPercent must be a 10-point percentage from 10 to 100."
        );
    }
}

#[test]
fn fallbacks_are_checked_as_leaf_selections_and_capped() {
    let ok = required_model_selection(&json!({"provider": "p", "model": "m", "fallbacks": [{"provider": " q ", "model": "n"}]})).unwrap();
    assert_eq!(ok["fallbacks"], json!([{"provider": "q", "model": "n"}]));
    let nested = json!({"provider": "p", "model": "m", "fallbacks": [{"provider": "q", "model": "n", "fallbacks": []}]});
    assert_eq!(required_model_selection(&nested).unwrap_err(), "fallback selections must be leaf selections.");
    let many = json!({"provider": "p", "model": "m", "fallbacks": (0..17).map(|i| json!({"provider": format!("p{i}"), "model": "m"})).collect::<Vec<_>>()});
    assert_eq!(required_model_selection(&many).unwrap_err(), "selection.fallbacks must be an array of model selections.");
    assert_eq!(
        required_model_selection(&json!({"provider": "p", "model": "m", "fallbacks": [{"provider": "q"}]})).unwrap_err(),
        "selection.model must be a string."
    );
}

#[test]
fn a_free_form_sentence_is_not_a_model_selector_but_an_id_or_a_preset_is() {
    for id in ["gpt-5", "claude-opus-4.5", "~router/auto", "vendor/model:free", "a@b+c_d"] {
        assert!(is_likely_raw_model_id(Some(&json!(id))), "{id}");
    }
    for text in ["", "make it faster", "-leading", "über", "x\u{3000}y"] {
        assert!(!is_likely_raw_model_id(Some(&json!(text))), "{text}");
    }
    assert!(!is_likely_raw_model_id(Some(&json!("a".repeat(161)))));
    assert!(is_likely_raw_model_id(Some(&json!("a".repeat(160)))));
    assert!(!is_likely_raw_model_id(None));

    let config = obj(json!({"presets": [{"id": "work", "name": "Work notes", "provider": "p", "model": "m"}]}));
    assert!(validate_requested_model_selector(&config, &obj(json!({"model": "Work Notes"}))).is_ok(), "a preset may be a sentence");
    assert!(validate_requested_model_selector(&config, &obj(json!({"model": "gpt-5"}))).is_ok());
    assert!(validate_requested_model_selector(&config, &obj(json!({}))).is_ok(), "no model is no selector to judge");
    assert_eq!(
        validate_requested_model_selector(&config, &obj(json!({"model": "make it faster please"}))).unwrap_err(),
        "Invalid model selector \"make it faster please\". Use a preset or a model id; free-form text cannot be used as a model."
    );
}

// workflow routes

#[test]
fn a_workflow_route_is_normalized_to_the_choices_it_states() {
    let route = json!({"provider": "openai-oauth", "model": "gpt-5", "effort": "HIGH", "fast": true, "effortAuto": false, "contextPercent": 55, "modelParameters": {"a": "b"}});
    let got = normalize_workflow_route(&route, &json!({}), false).unwrap().unwrap();
    assert_eq!(
        got,
        json!({"provider": "openai-oauth", "model": "gpt-5", "effort": "high", "fast": true, "effortAuto": false, "modelParameters": {"a": "b"}, "contextPercent": 60})
    );
}

#[test]
fn a_workflow_route_takes_what_it_lacks_from_the_fallback_and_is_dropped_when_it_names_no_model() {
    let got = normalize_workflow_route(&json!({"model": "gpt-5"}), &json!({"provider": "openai-oauth", "fast": false}), false).unwrap().unwrap();
    assert_eq!(got, json!({"provider": "openai-oauth", "model": "gpt-5", "fast": false}));
    assert_eq!(normalize_workflow_route(&json!({"provider": "openai-oauth"}), &json!({}), false).unwrap(), None);
    assert_eq!(normalize_workflow_route(&json!({"provider": "p", "model": "two words"}), &json!({}), false).unwrap(), None);
    assert!(normalize_workflow_route(&json!({"provider": "p", "model": "m", "effort": "bogus"}), &json!({}), false).is_err());
}

#[test]
fn a_workflow_chain_keeps_its_fallbacks_and_strict_mode_refuses_a_repeated_provider() {
    let chain = json!({"provider": "openai-oauth", "model": "gpt-5", "fallbacks": [{"provider": "anthropic-oauth", "model": "claude-opus-4-5"}]});
    let got = normalize_workflow_route(&chain, &json!({}), true).unwrap().unwrap();
    assert_eq!(got["fallbacks"], json!([{"provider": "anthropic-oauth", "model": "claude-opus-4-5"}]));
    let repeated = json!({"provider": "openai-oauth", "model": "gpt-5", "fallbacks": [{"provider": "openai-oauth", "model": "gpt-5"}]});
    assert_eq!(normalize_workflow_route(&repeated, &json!({}), true).unwrap_err(), "duplicate route \"openai-oauth/gpt-5\"");
    assert!(normalize_workflow_route(&repeated, &json!({}), false).unwrap().is_some());
}

#[test]
fn a_workflow_slot_has_one_preset_that_a_new_route_replaces() {
    let route = json!({"provider": "openai-oauth", "model": "gpt-5", "effort": "high", "fast": true});
    let existing = json!([{"id": "keep"}, {"id": "workflow-lead", "name": "x"}, {"id": "other", "name": "WORKFLOW LEAD"}]);
    let got = upsert_workflow_preset(&existing, "lead", &route).unwrap();
    assert_eq!(
        got,
        json!([
            {"id": "keep"},
            {"id": "workflow-lead", "name": "WORKFLOW LEAD", "type": "agent", "provider": "openai-oauth", "model": "gpt-5", "effort": "high", "fast": true, "tools": "full"},
        ])
    );
    assert_eq!(upsert_workflow_preset(&existing, "lead", &json!({"provider": "p"})).unwrap(), existing, "a route that names no model changes nothing");
    let plain = upsert_workflow_preset(&json!(null), "scout", &json!({"provider": "p", "model": "m"})).unwrap();
    assert_eq!(plain, json!([{"id": "workflow-scout", "name": "WORKFLOW SCOUT", "type": "agent", "provider": "p", "model": "m", "tools": "full"}]));
    let standard = upsert_workflow_preset(&json!(null), "lead", &json!({"provider": "p", "model": "m", "fast": false})).unwrap();
    assert_eq!(standard[0]["fast"], false, "an explicit Standard of the Lead is written");
    let scout = upsert_workflow_preset(&json!(null), "scout", &json!({"provider": "p", "model": "m", "fast": false})).unwrap();
    assert!(scout[0].get("fast").is_none(), "another slot keeps its shape");
}

// the Lead route

#[test]
fn re_tuning_the_live_model_is_not_a_main_model_choice() {
    let live = obj(json!({"provider": "p", "model": "side"}));
    let main = obj(json!({"provider": "p", "model": "main"}));
    assert!(tunes_non_main_model(&live, &obj(json!({"provider": "p", "model": "side"})), &main));
    assert!(!tunes_non_main_model(&live, &obj(json!({"provider": "p", "model": "main"})), &main));
    assert!(!tunes_non_main_model(&live, &obj(json!({"provider": "p", "model": "other"})), &main));
}

#[test]
fn an_adopted_model_becomes_the_lead_unless_the_selection_keeps_the_main_model() {
    let live = obj(json!({"provider": "openai-oauth", "model": "gpt-5"}));
    let route = obj(json!({"provider": "openai-oauth", "model": "gpt-5", "effort": "high"}));
    let is_known = known(&["openai-oauth"]);

    let mut kept = Obj::new();
    assert_eq!(persist_adopted_model_settings(&mut kept, &live, &route, Some(true), &is_known).unwrap(), None);
    assert!(kept.is_empty());

    let mut written = Obj::new();
    let lead = persist_adopted_model_settings(&mut written, &live, &route, Some(false), &is_known).unwrap().unwrap();
    assert_eq!(lead["model"], "gpt-5");
    assert_eq!(written["default"], "workflow-lead");
    assert_eq!(written["presets"][0]["id"], "workflow-lead");

    // With no instruction, re-tuning a live model that is not the Main model leaves the Lead alone.
    let mut main_is_other = obj(json!({"default": "lead", "presets": [{"id": "lead", "provider": "openai-oauth", "model": "main-model"}]}));
    assert_eq!(persist_adopted_model_settings(&mut main_is_other, &live, &route, None, &is_known).unwrap(), None);
    assert_eq!(main_is_other["default"], "lead");
    // ... while adopting the Main model itself writes the Lead.
    let main_route = obj(json!({"provider": "openai-oauth", "model": "main-model"}));
    let live_main = main_route.clone();
    assert!(persist_adopted_model_settings(&mut main_is_other, &live_main, &main_route, None, &is_known).unwrap().is_some());
    assert_eq!(main_is_other["default"], "workflow-lead");
}

// chain entries

#[test]
fn a_chain_entry_inherits_the_stored_choices_of_the_same_model_only() {
    let is_known = known(&[]);
    let stored = obj(
        json!({"provider": "openai-oauth", "model": "gpt-5", "effort": "high", "fast": true, "effortAuto": false, "modelParameters": {"a": "b"}, "contextPercent": 40}),
    );
    let same = start_chain_entry(&Obj::new(), &obj(json!({"provider": "openai-oauth", "model": "gpt-5"})), &stored, &is_known).unwrap();
    assert_eq!((same["effort"].clone(), same["fast"].clone(), same["effortAuto"].clone()), (json!("high"), json!(true), json!(false)));
    assert_eq!((same["modelParameters"].clone(), same["contextPercent"].clone()), (json!({"a": "b"}), json!(40)));
    let other = start_chain_entry(&Obj::new(), &obj(json!({"provider": "openai-oauth", "model": "gpt-4.1"})), &stored, &is_known).unwrap();
    assert_eq!(
        (other["effort"].clone(), other["fast"].clone(), other["effortAuto"].clone(), other["modelParameters"].clone()),
        (Value::Null, json!(false), json!(false), json!({}))
    );
    assert!(other.get("contextPercent").is_none());
    // A stated choice beats the stored one.
    let stated =
        start_chain_entry(&Obj::new(), &obj(json!({"provider": "openai-oauth", "model": "gpt-5", "fast": false, "contextTokens": 90000})), &stored, &is_known)
            .unwrap();
    assert_eq!((stated["fast"].clone(), stated["contextTokens"].clone()), (json!(false), json!(90000)));
    assert!(stated.get("contextPercent").is_none());
}

#[test]
fn a_chain_entry_may_run_fast_only_where_the_model_row_says_so_and_unknown_rows_are_not_a_no() {
    let selected = || obj(json!({"provider": "openai-oauth", "model": "gpt-5", "fast": true}));
    let resolved = json!({"id": "gpt-5", "provider": "openai-oauth", "display": "GPT-5"});
    let no_fast = finish_chain_entry(selected(), Some(&resolved), Some(&resolved), |_| false, |_| Some(false));
    assert_eq!(no_fast["fast"], false);
    let fast = finish_chain_entry(selected(), Some(&resolved), Some(&resolved), |_| true, |_| Some(false));
    assert_eq!(fast["fast"], true);
    // A row that says nothing beyond its id and provider is a placeholder: Fast is not asked of the catalog.
    let placeholder = json!({"id": "gpt-5", "provider": "openai-oauth"});
    let unknown = finish_chain_entry(selected(), Some(&placeholder), Some(&placeholder), |_| panic!("not asked"), |_| None);
    assert_eq!(unknown["fast"], true);
}

#[test]
fn a_chain_entry_clamps_effort_auto_on_non_auto_capable_rows_and_keeps_placeholder_requests() {
    let selected = |auto: bool| obj(json!({"provider": "grok-oauth", "model": "grok-4.7", "effortAuto": auto}));
    let resolved = json!({"id": "grok-4.7", "provider": "grok-oauth", "display": "Grok 4.7"});
    let clamped = finish_chain_entry(selected(true), Some(&resolved), Some(&resolved), |_| false, |_| Some(false));
    assert_eq!(clamped["effortAuto"], false);
    let capable = finish_chain_entry(selected(true), Some(&resolved), Some(&resolved), |_| false, |_| Some(true));
    assert_eq!(capable["effortAuto"], true);
    let capable_off = finish_chain_entry(selected(false), Some(&resolved), Some(&resolved), |_| false, |_| Some(true));
    assert_eq!(capable_off["effortAuto"], false);
    // Even a named row keeps requested Auto while its effort facts are pending (`None`).
    let pending_named_on = finish_chain_entry(selected(true), Some(&resolved), Some(&resolved), |_| false, |_| None);
    assert_eq!(pending_named_on["effortAuto"], true);
    let pending_named_off = finish_chain_entry(selected(false), Some(&resolved), Some(&resolved), |_| false, |_| None);
    assert_eq!(pending_named_off["effortAuto"], false);
    let placeholder = json!({"id": "grok-4.7", "provider": "grok-oauth"});
    let unknown_on = finish_chain_entry(selected(true), Some(&placeholder), Some(&placeholder), |_| panic!("not asked"), |_| None);
    assert_eq!(unknown_on["effortAuto"], true);
    let unknown_off = finish_chain_entry(selected(false), Some(&placeholder), Some(&placeholder), |_| panic!("not asked"), |_| None);
    assert_eq!(unknown_off["effortAuto"], false);
}

#[test]
fn a_chain_entrys_token_count_is_clamped_to_the_models_window() {
    let meta = json!({"id": "m", "provider": "openai", "contextWindow": 200_000, "maxContextWindow": 400_000});
    let selected = obj(json!({"provider": "openai", "model": "m", "contextTokens": 900_000}));
    let out = finish_chain_entry(selected, Some(&meta), Some(&meta), |_| false, |_| Some(false));
    assert_eq!(out["contextTokens"], 400_000);
}

// display and refresh

#[test]
fn a_routes_display_name_prefers_the_users_alias_then_the_catalogs_names() {
    let route = obj(json!({"provider": "p", "model": "m1", "modelDisplay": "stale"}));
    let config = obj(json!({"modelSettings": {"p/m1": {"alias": " Mine "}}}));
    assert_eq!(route_model_display(&config, &route, Some(&json!({"display": "D"}))), "Mine");
    assert_eq!(route_model_display(&Obj::new(), &route, Some(&json!({"display": "D", "displayName": "DN", "name": "N"}))), "D");
    assert_eq!(route_model_display(&Obj::new(), &route, Some(&json!({"displayName": "DN"}))), "DN");
    assert_eq!(route_model_display(&Obj::new(), &route, Some(&json!({"name": "N"}))), "N");
    assert_eq!(route_model_display(&Obj::new(), &route, Some(&json!({"name": "m1"}))), "stale", "a name equal to the model id says nothing new");
    assert_eq!(route_model_display(&Obj::new(), &route, None), "stale");
}

#[test]
fn refreshing_a_route_against_its_model_row_clamps_fast_and_sizes_the_context() {
    let meta = json!({"id": "gpt-5", "provider": "openai-oauth", "display": "GPT-5", "contextWindow": 400_000});
    let target = obj(json!({"provider": "openai-oauth", "model": "gpt-5", "fast": true, "contextPercent": 50}));
    let fast_no = |_: &str, _: &Value, _: Option<&str>, _: &Value| false;
    let route = refresh_route_fields(&Obj::new(), &target, Some(&meta), "openai-oauth", None, &fast_no, &|_, _| None);
    assert_eq!((route["fast"].clone(), route["fastCapable"].clone()), (json!(false), json!(false)));
    assert_eq!(route["modelDisplay"], "GPT-5");
    assert_eq!(
        (route["contextDefaultPercent"].clone(), route["contextPercent"].clone(), route["selectedContextWindow"].clone()),
        (json!(100), json!(50), json!(200_000))
    );

    // A row that is not resolved yet keeps the request as stated.
    let unresolved =
        refresh_route_fields(&Obj::new(), &obj(json!({"provider": "p", "model": "m", "fast": true, "effort": "high"})), None, "p", None, &fast_no, &|_, _| {
            None
        });
    assert_eq!((unresolved["fast"].clone(), unresolved["effectiveEffort"].clone()), (json!(true), json!("high")));
}

#[test]
fn fresh_routes_across_provider_families_resolve_to_high_while_explicit_levels_stay() {
    let fast_no = |_: &str, _: &Value, _: Option<&str>, _: &Value| false;
    let refresh =
        |target: Value, meta: Value, provider: &str| refresh_route_fields(&Obj::new(), &obj(target), Some(&meta), provider, None, &fast_no, &|_, _| None);

    // GPT subscription with catalog defaultEffort "low": fresh route resolves effectiveEffort to "high" without rewriting effort.
    let gpt_sub = refresh(
        json!({"provider": "openai-oauth", "model": "gpt-6.2-sol", "effort": null}),
        json!({"id": "gpt-6.2-sol", "provider": "openai-oauth", "display": "GPT-6.2 Sol", "defaultEffort": "low", "reasoningLevels": ["low", "medium", "high", "xhigh"]}),
        "openai-oauth",
    );
    assert_eq!(gpt_sub["effectiveEffort"], "high");
    assert_eq!(gpt_sub["effort"], Value::Null, "stored route effort is not rewritten");

    // GPT API key
    let gpt_api = refresh(
        json!({"provider": "openai", "model": "gpt-5.4"}),
        json!({"id": "gpt-5.4", "provider": "openai", "display": "GPT-5.4", "reasoningLevels": ["none", "low", "medium", "high", "xhigh"]}),
        "openai",
    );
    assert_eq!(gpt_api["effectiveEffort"], "high");

    // Claude (Sonnet supports high; Haiku has no effort ladder)
    let claude = refresh(
        json!({"provider": "anthropic-oauth", "model": "claude-sonnet-4-6"}),
        json!({"id": "claude-sonnet-4-6", "provider": "anthropic-oauth", "display": "Claude Sonnet 4.6", "family": "sonnet"}),
        "anthropic-oauth",
    );
    assert_eq!(claude["effectiveEffort"], "high");
    let haiku = refresh(
        json!({"provider": "anthropic-oauth", "model": "claude-haiku-4-5"}),
        json!({"id": "claude-haiku-4-5", "provider": "anthropic-oauth", "display": "Claude Haiku 4.5", "family": "haiku"}),
        "anthropic-oauth",
    );
    assert_eq!(haiku["effectiveEffort"], Value::Null);

    // Gemini
    let gemini = refresh(
        json!({"provider": "google", "model": "gemini-3.8-flash"}),
        json!({"id": "gemini-3.8-flash", "provider": "google", "display": "Gemini 3.8 Flash", "reasoningOptions": [{"type": "effort", "values": ["minimal", "low", "medium", "high"]}]}),
        "google",
    );
    assert_eq!(gemini["effectiveEffort"], "high");

    // Model without high clamps to nearest supported level
    let clamped = refresh(
        json!({"provider": "openai-oauth", "model": "mini"}),
        json!({"id": "mini", "provider": "openai-oauth", "display": "Mini", "defaultEffort": "low", "reasoningLevels": ["low", "medium"]}),
        "openai-oauth",
    );
    assert_eq!(clamped["effectiveEffort"], "medium");

    // Explicit user level and shipped preset level are preserved
    let explicit = refresh(
        json!({"provider": "openai-oauth", "model": "gpt-6.2-sol", "effort": "low"}),
        json!({"id": "gpt-6.2-sol", "provider": "openai-oauth", "display": "GPT-6.2 Sol", "reasoningLevels": ["low", "medium", "high", "xhigh"]}),
        "openai-oauth",
    );
    assert_eq!(explicit["effectiveEffort"], "low");

    let preset = refresh(
        json!({"provider": "anthropic-oauth", "model": "claude-sonnet-4-6", "preset": {"id": "sonnet-mid", "effort": "medium"}}),
        json!({"id": "claude-sonnet-4-6", "provider": "anthropic-oauth", "display": "Claude Sonnet 4.6", "family": "sonnet"}),
        "anthropic-oauth",
    );
    assert_eq!(preset["effectiveEffort"], "medium");
}

#[test]
fn configured_provider_effort_wins_over_high_default_in_route_state() {
    let fast_no = |_: &str, _: &Value, _: Option<&str>, _: &Value| false;
    let config = obj(json!({ "providers": { "xai": { "reasoningEffort": "low" } } }));
    let meta = json!({ "id": "grok-4.3", "provider": "xai", "display": "Grok 4.3", "reasoningLevels": ["low", "medium", "high", "xhigh"] });

    // No route effort: configured provider effort wins over the high default.
    let from_provider =
        refresh_route_fields(&config, &obj(json!({ "provider": "xai", "model": "grok-4.3" })), Some(&meta), "xai", None, &fast_no, &|_, _| None);
    assert_eq!(from_provider["effectiveEffort"], "low");

    // Explicit route effort still wins over provider effort.
    let explicit = refresh_route_fields(
        &config,
        &obj(json!({ "provider": "xai", "model": "grok-4.3", "effort": "xhigh" })),
        Some(&meta),
        "xai",
        None,
        &fast_no,
        &|_, _| None,
    );
    assert_eq!(explicit["effectiveEffort"], "xhigh");
}

#[test]
fn non_reasoning_xai_model_shows_no_effort_instead_of_provider_ladder() {
    let fast_no = |_: &str, _: &Value, _: Option<&str>, _: &Value| false;
    let config = obj(json!({ "providers": { "xai": { "reasoningEffort": "low" } } }));
    let meta = json!({
        "id": "grok-4-fast-non-reasoning",
        "provider": "xai",
        "display": "Grok 4 Fast Non-Reasoning",
        "supportsReasoning": false
    });
    let route =
        refresh_route_fields(&config, &obj(json!({ "provider": "xai", "model": "grok-4-fast-non-reasoning" })), Some(&meta), "xai", None, &fast_no, &|_, _| {
            None
        });
    assert_eq!(route["effectiveEffort"], Value::Null);
    assert_eq!(route["effortOptions"], json!([]));

    // Even when a cached row lacks `supportsReasoning: false`, the xAI no-effort id list blocks fallback to the provider ladder.
    let bare_xai = json!({ "id": "grok-4-fast-non-reasoning", "provider": "xai", "display": "Grok 4 Fast Non-Reasoning" });
    let bare_route = refresh_route_fields(
        &Obj::new(),
        &obj(json!({ "provider": "xai", "model": "grok-4-fast-non-reasoning" })),
        Some(&bare_xai),
        "xai",
        None,
        &fast_no,
        &|_, _| None,
    );
    assert_eq!(bare_route["effectiveEffort"], Value::Null);
    assert_eq!(bare_route["effortOptions"], json!([]));
}

#[test]
fn stored_high_rejection_steps_down_route_state_and_picker_together() {
    let fast_no = |_: &str, _: &Value, _: Option<&str>, _: &Value| false;
    let meta = json!({ "id": "gpt-5.4", "provider": "openai", "display": "GPT-5.4", "reasoningLevels": ["low", "medium", "high", "xhigh"] });
    let rejected = mixdog_ai::effort::RejectionEntry { rejected: vec!["high".into()], allowed: Vec::new() };
    let route = refresh_route_fields(
        &Obj::new(),
        &obj(json!({ "provider": "openai", "model": "gpt-5.4" })),
        Some(&meta),
        "openai",
        Some(&rejected),
        &fast_no,
        &|_, _| None,
    );
    assert_eq!(route["effectiveEffort"], "medium");
    let options: Vec<&str> = route["effortOptions"].as_array().unwrap().iter().filter_map(|o| o["value"].as_str()).collect();
    assert!(!options.contains(&"high"), "rejected high must be omitted from effortOptions: {options:?}");
    assert!(options.contains(&"medium"));
}

#[test]
fn cursor_fast_route_without_effort_preserves_fast_when_high_has_no_fast_variant() {
    let cursor_fast = |_: &str, meta: &Value, effort: Option<&str>, params: &Value| -> bool {
        if let Some(variants) = meta.get("parameterVariants").and_then(Value::as_array) {
            let selected = effort.unwrap_or("");
            let empty = serde_json::Map::new();
            let parameters = params.as_object().unwrap_or(&empty);
            return variants.iter().any(|v| {
                v.get("fast").and_then(Value::as_str) == Some("true")
                    && (selected.is_empty() || v.get("effort").and_then(Value::as_str).is_none_or(|e| e.is_empty() || e == selected))
                    && parameters.iter().all(|(k, val)| v.get(k).is_none_or(|vv| vv == val))
            });
        }
        let fast_efforts: Vec<&str> = meta.get("fastEfforts").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
        effort.is_none_or(|e| fast_efforts.is_empty() || fast_efforts.contains(&e))
    };

    // Case 1: fastEfforts offers Fast at medium only (not at high).
    let meta = json!({
        "id": "cursor-model",
        "provider": "cursor-oauth",
        "display": "Cursor Model",
        "fastCapable": true,
        "reasoningLevels": ["low", "medium", "high"],
        "fastEfforts": ["medium"]
    });
    let route = refresh_route_fields(
        &Obj::new(),
        &obj(json!({ "provider": "cursor-oauth", "model": "cursor-model", "fast": true })),
        Some(&meta),
        "cursor-oauth",
        None,
        &cursor_fast,
        &|_, _| None,
    );
    assert_eq!(route["fast"], true, "Fast must not be dropped when high has no fast variant");
    assert_eq!(route["fastCapable"], true);
    assert_eq!(route["effectiveEffort"], "medium");

    // Case 2: parameterVariants offers Fast only without an effort field while Standard offers high.
    let effortless_fast = json!({
        "id": "cursor-effortless-fast",
        "provider": "cursor-oauth",
        "display": "Cursor Effortless Fast",
        "fastCapable": true,
        "reasoningLevels": ["low", "high"],
        "parameterVariants": [
            { "fast": "true" },
            { "fast": "false", "effort": "low" },
            { "fast": "false", "effort": "high" }
        ]
    });
    let route2 = refresh_route_fields(
        &Obj::new(),
        &obj(json!({ "provider": "cursor-oauth", "model": "cursor-effortless-fast", "fast": true })),
        Some(&effortless_fast),
        "cursor-oauth",
        None,
        &cursor_fast,
        &|_, _| None,
    );
    assert_eq!(route2["fast"], true, "effortless Fast variant must stay enabled");
    assert_eq!(route2["fastCapable"], true);
    assert_eq!(route2["effectiveEffort"], Value::Null, "no incompatible high effort injected into effortless Fast variant");
}

#[test]
fn manual_thinking_claude_models_get_no_default_effort_while_explicit_effort_stays() {
    let fast_no = |_: &str, _: &Value, _: Option<&str>, _: &Value| false;

    for (model, family) in [
        ("claude-sonnet-4", "sonnet"),
        ("claude-sonnet-4-5", "sonnet"),
        ("claude-opus-4-1", "opus"),
        ("claude-opus-4-5", "opus"),
        ("claude-3-7-sonnet", "sonnet"),
    ] {
        // Authoritative Anthropic ladder row (empty adaptive levels, manual thinking enabled).
        let mut ladder = mixdog_ai::effort::anthropic_ladder_row(model, Vec::new());
        ladder["manualThinking"] = json!(true);
        let unchosen = refresh_route_fields(
            &Obj::new(),
            &obj(json!({ "provider": "anthropic-oauth", "model": model })),
            Some(&ladder),
            "anthropic-oauth",
            None,
            &fast_no,
            &|_, _| None,
        );
        assert_eq!(unchosen["effectiveEffort"], Value::Null, "{model} must get no default effort from authoritative ladder");
        assert_eq!(unchosen["effortOptions"], json!([]), "{model} must show no effort options");

        // Even a raw catalog row with empty reasoningOptions and supportsReasoning: true must not fall back to the family ladder.
        let raw_row = json!({
            "id": model,
            "provider": "anthropic-oauth",
            "family": family,
            "supportsReasoning": true,
            "reasoningOptions": []
        });
        let raw_unchosen = refresh_route_fields(
            &Obj::new(),
            &obj(json!({ "provider": "anthropic-oauth", "model": model })),
            Some(&raw_row),
            "anthropic-oauth",
            None,
            &fast_no,
            &|_, _| None,
        );
        assert_eq!(raw_unchosen["effectiveEffort"], Value::Null, "{model} raw row must not fall back to family ladder");
        assert_eq!(raw_unchosen["effortOptions"], json!([]));

        // Explicit user effort on a manual-thinking Claude still works as before.
        let explicit = refresh_route_fields(
            &Obj::new(),
            &obj(json!({ "provider": "anthropic-oauth", "model": model, "effort": "high" })),
            Some(&ladder),
            "anthropic-oauth",
            None,
            &fast_no,
            &|_, _| None,
        );
        assert_eq!(explicit["effectiveEffort"], "high", "explicit user effort on {model} must be preserved");
    }
}

#[test]
fn gemini_budget_only_models_get_no_default_effort_while_explicit_user_level_stays() {
    let fast_no = |_: &str, _: &Value, _: Option<&str>, _: &Value| false;

    for (provider, model) in [("gemini", "gemini-2.5-pro"), ("vertex-ai", "gemini-2.5-flash"), ("antigravity-oauth", "gemini-2.5-flash-lite")] {
        let meta = json!({
            "id": model,
            "provider": provider,
            "display": model,
            "reasoningOptions": [{ "type": "effort", "values": ["minimal", "low", "medium", "high"] }]
        });
        // Unchosen: effectiveEffort is null (nothing sent; keeps dynamic thinking), picker still offers levels.
        let unchosen =
            refresh_route_fields(&Obj::new(), &obj(json!({ "provider": provider, "model": model })), Some(&meta), provider, None, &fast_no, &|_, _| None);
        assert_eq!(unchosen["effectiveEffort"], Value::Null, "{provider}/{model} must not default to fixed high budget");
        let options: Vec<&str> = unchosen["effortOptions"].as_array().unwrap().iter().filter_map(|o| o["value"].as_str()).collect();
        assert_eq!(options, vec!["minimal", "low", "medium", "high"]);

        // Explicit user choice still resolves and maps to its thinkingBudget.
        let explicit = refresh_route_fields(
            &Obj::new(),
            &obj(json!({ "provider": provider, "model": model, "effort": "medium" })),
            Some(&meta),
            provider,
            None,
            &fast_no,
            &|_, _| None,
        );
        assert_eq!(explicit["effectiveEffort"], "medium");
    }
}

/// An account pin is the primary model's: a saved route keeps it there, drops it from every fallback, a cleared pin
/// (`null`) saves nothing, and a route without one is saved exactly as before.
#[test]
fn an_account_pin_is_saved_on_the_primary_only() {
    let none = json!({});
    let pinned = json!({ "provider": "openai-oauth", "model": "gpt-5", "account": "acct-b",
        "fallbacks": [{ "provider": "anthropic-oauth", "model": "claude-opus-4", "account": "acct-x" }] });
    let saved = normalize_workflow_route(&pinned, &none, false).unwrap().unwrap();
    assert_eq!(saved["account"], "acct-b");
    assert!(saved["fallbacks"][0].get("account").is_none(), "a fallback has no pin");
    let cleared = normalize_workflow_route(&json!({ "provider": "openai-oauth", "model": "gpt-5", "account": null }), &none, false).unwrap().unwrap();
    assert_eq!(cleared, json!({ "provider": "openai-oauth", "model": "gpt-5" }));
    assert!(required_model_selection(&json!({ "provider": "p", "model": "m", "account": 7 })).is_err());
    assert_eq!(required_model_selection(&json!({ "provider": "p", "model": "m", "account": null })).unwrap()["account"], Value::Null);
    // The Lead preset's pin travels with the route it resolves to; an explicit `null` drops it.
    let config = obj(
        json!({ "default": "workflow-lead", "presets": [{ "id": "workflow-lead", "name": "Lead", "provider": "openai-oauth", "model": "gpt-5", "account": "acct-b" }] }),
    );
    let lead = resolve_route(&config, &Obj::new(), &known(&["openai-oauth"])).unwrap();
    assert_eq!(lead["account"], "acct-b");
    let auto = resolve_route(&config, &obj(json!({ "account": null })), &known(&["openai-oauth"])).unwrap();
    assert!(auto.get("account").is_none());
}
