//! How a route's context share is resolved: the model's default window, ten-point steps, an explicit token count, and a window
//! the model does not state.

use mixdog_ai::service::admin_route::ContextState;
use mixdog_ai::service::admin_route::resolve_route_context_state;
use mixdog_ai::service::admin_route::window_meta_of;
use serde_json::Value;
use serde_json::json;

fn state(route: Value, meta: Value) -> ContextState {
    let route = route.as_object().cloned().expect("route");
    resolve_route_context_state(&route, window_meta_of(Some(&meta), None))
}

fn of(percent: f64, default_percent: f64, selected: f64, tokens: Option<f64>) -> ContextState {
    ContextState {
        context_percent: Some(percent),
        context_default_percent: Some(default_percent),
        selected_context_window: Some(selected),
        context_tokens: tokens,
    }
}

#[test]
fn a_route_without_a_stated_share_takes_the_models_whole_window() {
    let got = state(json!({ "provider": "anthropic" }), json!({ "contextWindow": 200_000 }));
    assert_eq!(got, of(100.0, 100.0, 200_000.0, None));
}

#[test]
fn a_window_over_the_default_ceiling_defaults_to_the_ceiling_but_may_be_chosen_whole() {
    let meta = json!({ "contextWindow": 1_000_000 });
    assert_eq!(state(json!({ "provider": "anthropic" }), meta.clone()), of(50.0, 50.0, 500_000.0, None));
    assert_eq!(state(json!({ "provider": "anthropic", "contextPercent": 100 }), meta.clone()), of(100.0, 50.0, 1_000_000.0, None));
    assert_eq!(state(json!({ "provider": "local" }), meta), of(100.0, 100.0, 1_000_000.0, None), "a local model has no ceiling");
}

#[test]
fn an_explicit_token_count_is_kept_unless_it_is_the_default_and_never_below_a_tenth_of_the_window() {
    let meta = json!({ "contextWindow": 200_000 });
    let tokens = |n: u64| state(json!({ "provider": "anthropic", "contextTokens": n }), meta.clone());
    assert_eq!(tokens(50_000), of(30.0, 100.0, 50_000.0, Some(50_000.0)));
    assert_eq!(tokens(200_000), of(100.0, 100.0, 200_000.0, None), "the default window is not recorded as a choice");
    assert_eq!(tokens(1_000), of(10.0, 100.0, 20_000.0, Some(20_000.0)));
    assert_eq!(tokens(900_000), of(100.0, 100.0, 200_000.0, None), "capped at the window");
}
