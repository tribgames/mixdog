//! The pure rules of the model list: which providers are available, the order of the picker, which rows are language
//! models, the cached row of a listed model, the provider scope of a request, and a row's hydration with the user's
//! saved per-model settings.

use mixdog_ai::service::admin_models::HydrationFacts;
use mixdog_ai::service::admin_models::developer_option_for_provider;
use mixdog_ai::service::admin_models::hydrate_provider_model_row;
use mixdog_ai::service::admin_models::is_selectable_llm_model;
use mixdog_ai::service::admin_models::model_proxy_client_mode;
use mixdog_ai::service::admin_models::provider_available;
use mixdog_ai::service::admin_models::provider_model_cache_row;
use mixdog_ai::service::admin_route::Obj;
use serde_json::Value;
use serde_json::json;

// availability

#[test]
fn only_the_client_value_of_the_proxy_switch_turns_remote_client_mode_on() {
    let with = |value: Option<&str>| model_proxy_client_mode(&|name: &str| (name == "MIXDOG_MODEL_PROXY").then(|| value.map(str::to_owned)).flatten());
    assert!(with(Some("client")));
    for other in [None, Some(""), Some("Client"), Some("server"), Some("1")] {
        assert!(!with(other), "{other:?}");
    }
}

#[test]
fn a_dev_only_provider_is_available_only_while_its_developer_option_is_on() {
    assert_eq!(developer_option_for_provider("cursor-oauth"), Some("cursorOAuth"));
    assert_eq!(developer_option_for_provider("antigravity-oauth"), Some("antigravityOAuth"));
    assert_eq!(developer_option_for_provider("devin-oauth"), Some("devinOAuth"));
    assert_eq!(developer_option_for_provider("mimo-oauth"), Some("mimoOAuth"));
    assert_eq!(developer_option_for_provider("openai-oauth"), None);

    let on = json!({"cursorOAuth": true});
    assert!(provider_available("cursor-oauth", false, &on));
    // Only a stored `true` counts; a truthy string, a missing key and an unrelated key do not.
    for stored in [json!({}), json!({"cursorOAuth": false}), json!({"cursorOAuth": "true"}), json!({"devinOAuth": true})] {
        assert!(!provider_available("cursor-oauth", false, &stored), "{stored}");
    }
    // An ungated provider needs no option, and remote client mode serves every provider of the PC.
    assert!(provider_available("openai-oauth", false, &json!({})));
    assert!(provider_available("cursor-oauth", true, &json!({})));
}

// which rows are language models

#[test]
fn language_models_are_selectable() {
    for model in [
        json!({"id": "gpt-5"}),
        json!({"id": "claude-sonnet-4-5", "mode": "chat"}),
        json!({"id": "o3", "mode": "responses"}),
        json!({"id": "m", "mode": "Messages"}),
        json!({"id": "legacy", "mode": "completion"}),
        // A word that merely contains a blocked one is not that word.
        json!({"id": "imaginative-8b"}),
        json!({"id": "text-embedded-chat"}),
    ] {
        assert!(is_selectable_llm_model(&model), "{model}");
    }
}

// the cached row

#[test]
fn a_window_beyond_the_default_ceiling_is_offered_as_an_option_not_the_default() {
    // 1M served: half a million is the default, the whole million the largest choice.
    let row = Value::Object(provider_model_cache_row("openai", &json!({"id": "m", "contextWindow": 1_000_000}), false));
    assert_eq!((row["contextWindow"].clone(), row["maxContextWindow"].clone()), (json!(500_000), json!(1_000_000)));
    let acp = Value::Object(provider_model_cache_row("acp-antigravity", &json!({"id": "gemini-4-neon", "contextWindow": 1_048_576}), false));
    assert_eq!((&acp["contextWindow"], &acp["maxContextWindow"]), (&json!(500_000), &json!(1_048_576)));
    // A local model keeps the window it serves.
    let local = Value::Object(provider_model_cache_row("mixdog-local", &json!({"id": "m", "contextWindow": 1_000_000}), false));
    assert_eq!(local["contextWindow"], 1_000_000);
    // Inside the ceiling the window is the default and, with no larger one stated, there is no larger choice.
    let small = Value::Object(provider_model_cache_row("openai", &json!({"id": "m", "contextWindow": 200_000}), false));
    assert_eq!((small["contextWindow"].clone(), small["maxContextWindow"].clone()), (json!(200_000), Value::Null));
    // A stated larger maximum is a choice.
    let larger = Value::Object(provider_model_cache_row("openai", &json!({"id": "m", "contextWindow": 200_000, "maxContextWindow": 400_000}), false));
    assert_eq!((larger["contextWindow"].clone(), larger["maxContextWindow"].clone()), (json!(200_000), json!(400_000)));
}

// the provider scope of a request

// hydration

#[derive(Default)]
struct Facts {
    fast: bool,
    ultrafast: bool,
    auto_by_mode: bool,
    auto_custom: bool,
}

impl HydrationFacts for Facts {
    fn fast_capable(&self, _: &str, _: &Value) -> bool {
        self.fast
    }
    fn ultrafast_capable(&self, _: &str, _: &Value) -> bool {
        self.ultrafast
    }
    fn effort_items(&self, _: &str, _: &Value) -> Value {
        json!([{"value": "low"}, {"value": "high"}])
    }
    fn effort_configuration_mode(&self, _: &str, _: &str, _: &Value) -> bool {
        self.auto_by_mode
    }
    fn custom_auto_effort_capable(&self, _: &str, _: Option<&Value>, _: &Value) -> bool {
        self.auto_custom
    }
    fn provider_config(&self, _: &str) -> Obj {
        Obj::new()
    }
}

fn config(value: Value) -> Obj {
    value.as_object().cloned().unwrap()
}

#[test]
fn a_row_carries_the_users_saved_settings_for_its_model() {
    let cfg = config(json!({
        "providers": {"custom-x": {"name": "  My Box  ", "protocol": "openai-chat"}},
        "modelSettings": {"custom-x/m1": {
            "alias": "  Quick  ", "fast": true, "effort": "high", "effortAuto": false, "modelParameters": {"context": "1m"},
            "contextPercent": 50, "contextTokens": 0, "hidden": true, "favorite": true,
        }},
    }));
    let row = json!({"id": "m1", "provider": "custom-x", "display": "m1", "providerName": "stale"});
    let out = hydrate_provider_model_row(&cfg, &row, &Facts { fast: true, auto_custom: true, ..Facts::default() });
    assert_eq!(out["providerName"], "My Box", "a custom provider shows its configured name, trimmed");
    assert_eq!((out["display"].clone(), out["displayAlias"].clone()), (json!("Quick"), json!("Quick")));
    assert_eq!(out["effortOptions"], json!([{"value": "low"}, {"value": "high"}]));
    assert_eq!((out["fastCapable"].clone(), out["fastPreferred"].clone(), out["savedFast"].clone()), (json!(true), json!(true), json!(true)));
    assert_eq!((out["savedEffort"].clone(), out["savedEffortAuto"].clone(), out["autoEffortCapable"].clone()), (json!("high"), json!(false), json!(true)));
    assert_eq!(out["savedModelParameters"], json!({"context": "1m"}));
    assert_eq!(out["savedContextPercent"], 50);
    assert!(out.get("savedContextTokens").is_none(), "a zero is no saved choice");
    assert_eq!((out["savedHidden"].clone(), out["favorite"].clone()), (json!(true), json!(true)));
    let cfg = config(json!({ "modelSettings": { "acp-antigravity/gemini-4-neon": { "contextPercent": 50 } } }));
    let row = Value::Object(provider_model_cache_row("acp-antigravity", &json!({ "id": "gemini-4-neon", "contextWindow": 1_048_576 }), false));
    let out = hydrate_provider_model_row(&cfg, &row, &Facts::default());
    assert_eq!(out["savedContextTokens"], 524_288);
}

// a partial catalog
