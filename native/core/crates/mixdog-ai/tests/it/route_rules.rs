//! Route resolution and the saved per-model settings: how a request becomes a route over the user's presets and saved
//! choices, what a selection is allowed to say, how a route's context window is sized, and what the Lead preset keeps.

use mixdog_ai::service::admin_route::ContextState;
use mixdog_ai::service::admin_route::Obj;
use mixdog_ai::service::admin_route::is_likely_raw_model_id;
use mixdog_ai::service::admin_route::normalize_workflow_route;
use mixdog_ai::service::admin_route::persist_adopted_model_settings;
use mixdog_ai::service::admin_route::refresh_route_fields;
use mixdog_ai::service::admin_route::required_model_selection;
use mixdog_ai::service::admin_route::resolve_default_provider;
use mixdog_ai::service::admin_route::resolve_route;
use mixdog_ai::service::admin_route::resolve_route_context_state;
use mixdog_ai::service::admin_route::save_model_settings;
use mixdog_ai::service::admin_route::start_chain_entry;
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

// context windows

fn state(route: Value, meta: Value) -> ContextState {
    resolve_route_context_state(&obj(route), Some(&meta))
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

// display and refresh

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
