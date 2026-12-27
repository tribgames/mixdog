//! The saved per-model settings of a route and the fast setting's rules (`save_model_settings`, `fast_preference_for`,
//! `selection_fast_capable`, `window_meta_of`, `tunes_non_main_model`), over configs and routes written inline.

use mixdog_ai::service::admin_route::Obj;
use mixdog_ai::service::admin_route::save_model_settings;
use serde_json::Value;
use serde_json::json;

fn obj(value: Value) -> Obj {
    value.as_object().expect("an object").clone()
}

fn saved(config: &Obj) -> Value {
    config.get("modelSettings").and_then(|s| s.get("openai/gpt-5")).cloned().expect("settings for openai/gpt-5")
}

fn save(config: Value, route: Value, fast_capable: bool) -> Obj {
    let mut config = obj(config);
    save_model_settings(&mut config, &obj(route), fast_capable);
    config
}

fn number(value: &Value) -> f64 {
    value.as_f64().expect("a number")
}

#[test]
fn a_route_without_effort_clears_the_saved_one_and_leaves_other_models_alone() {
    let config = json!({ "modelSettings": { "openai/gpt-5": { "effort": "low", "fast": true }, "other/m": { "effort": "low" } } });
    let after = save(config, json!({ "provider": "openai", "model": "gpt-5" }), true);
    assert_eq!(saved(&after), json!({ "fast": false }));
    assert_eq!(after["modelSettings"]["other/m"], json!({ "effort": "low" }));
}

#[test]
fn a_context_share_is_saved_only_when_it_differs_from_the_models_default() {
    let route = |percent: Value| json!({ "provider": "openai", "model": "gpt-5", "contextPercent": percent, "contextDefaultPercent": 100 });
    assert_eq!(number(&saved(&save(json!({}), route(json!(50)), true))["contextPercent"]), 50.0);
    assert_eq!(number(&saved(&save(json!({}), route(json!(55)), true))["contextPercent"]), 60.0, "snapped to ten points");
    assert!(saved(&save(json!({}), route(json!(100)), true)).get("contextPercent").is_none(), "the default is not saved");
    assert!(saved(&save(json!({}), route(json!(5)), true)).get("contextPercent").is_none(), "below ten is no share");
}
