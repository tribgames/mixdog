//! The model listing against `fixtures/providers/anthropic-models/cases.json`:
//! Node's real `listModels` requests and Node's own normalizers on one roster.

use std::sync::Arc;

use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::ModelListing;
use mixdog_core_api::domain::provider::ProviderAdapter;
use serde_json::Value;
use serde_json::json;

use super::AnthropicAdapter;
use super::AnthropicModel;
use super::CapsLookup;
use super::Flavor;
use super::models::parse_listing;
use super::tests::FixedKey;
use super::tests::Scripted;
use super::tests::ScriptedHttp;
use super::tests::config;
use super::tests::cpu_bulk;

/// No catalog metadata: the state Node's recorder ran in.
fn empty_catalog() -> CapsLookup {
    Arc::new(|_: &str| None)
}

#[tokio::test]
async fn a_listing_is_one_request_and_its_failure_is_the_typed_error() {
    let http = ScriptedHttp::new([Scripted::body(401, r#"{"type":"error","error":{"type":"authentication_error","message":"bad key"}}"#)]);
    let adapter = AnthropicAdapter::api_key(config("https://api.anthropic.com"), http.clone(), Arc::new(FixedKey), cpu_bulk());
    let err = adapter.list_models().await.expect_err("401 surfaces");
    assert_eq!(err.kind, ErrorKind::Auth);
    assert_eq!(http.sent().len(), 1, "no retry, no replay");
    assert!(adapter.models().is_some());
}

fn listed(ids: &[&str]) -> Vec<AnthropicModel> {
    let rows: Vec<Value> = ids.iter().map(|id| json!({ "id": id })).collect();
    parse_listing(&serde_json::to_vec(&json!({ "data": rows })).unwrap(), Flavor::OAuth, &empty_catalog()).expect("listing")
}

// Row normalization

fn rows_of(flavor: Flavor, rows: Value, catalog: &CapsLookup) -> Vec<AnthropicModel> {
    parse_listing(&serde_json::to_vec(&json!({ "data": rows })).unwrap(), flavor, catalog).expect("listing")
}

fn row_of<'a>(models: &'a [AnthropicModel], id: &str) -> &'a AnthropicModel {
    models.iter().find(|m| m.id == id).unwrap_or_else(|| panic!("{id}"))
}

#[test]
fn the_context_window_is_what_the_row_states_then_the_catalog_then_the_generations_default() {
    let catalog: CapsLookup =
        Arc::new(|id: &str| (id == "claude-opus-4-1").then(|| super::ModelCaps { context_window: Some(123_456), ..super::ModelCaps::default() }));
    let rows = json!([
        { "id": "claude-opus-4-1" }, { "id": "claude-opus-4-1-20250805", "max_input_tokens": 321 }, { "id": "claude-sonnet-4-5" },
        { "id": "claude-sonnet-4-6" }, { "id": "claude-opus-4-8" }, { "id": "claude-opus-5" }, { "id": "claude-haiku-4-5" }
    ]);
    let models = rows_of(Flavor::OAuth, rows, &catalog);
    let window = |id: &str| row_of(&models, id).context_window;
    assert_eq!(window("claude-opus-4-1"), 123_456, "the catalog beats the default");
    assert_eq!(window("claude-opus-4-1-20250805"), 321, "the row beats everything");
    assert_eq!(window("claude-sonnet-4-5"), 200_000);
    for long in ["claude-sonnet-4-6", "claude-opus-4-8", "claude-opus-5"] {
        assert_eq!(window(long), 1_000_000, "{long}");
    }
    assert_eq!(window("claude-haiku-4-5"), 200_000);
}

#[test]
fn effort_levels_come_from_the_rows_map_or_from_the_generation_when_the_row_says_only_supported() {
    let levels = |id: &str, effort: Value| {
        let rows = json!([{ "id": id, "capabilities": { "effort": effort } }]);
        let model = rows_of(Flavor::OAuth, rows, &empty_catalog()).remove(0);
        (model.effort_levels.clone(), model.supports_reasoning)
    };
    // An enumerated map is the truth: listed levels only, in display order, flags are not levels.
    assert_eq!(
        levels("claude-x", json!({ "supported": true, "high": { "supported": true }, "low": true, "max": { "supported": false }, "default": "high" })).0,
        ["low", "high"]
    );
    let (listed, reasoning) = levels("claude-x", json!({ "none": { "supported": true }, "xhigh": { "supported": true }, "low": { "supported": true } }));
    assert_eq!(listed, ["none", "low", "xhigh"]);
    assert!(reasoning);
    // Blanket support takes the ladder the id's generation allows.
    assert_eq!(levels("claude-sonnet-4-1", json!(true)).0, ["low", "medium", "high"]);
    assert_eq!(levels("claude-opus-4-5", json!({ "supported": true })).0, ["low", "medium", "high", "max"]);
    assert_eq!(levels("claude-opus-4-7", json!(true)).0, ["low", "medium", "high", "xhigh", "max"]);
    assert_eq!(levels("claude-opus-4-7", json!({ "supported": false })), (Vec::new(), false));
    assert_eq!(levels("claude-opus-4-7", json!([])), (Vec::new(), false));
    assert_eq!(levels("claude-opus-4-7", json!(false)), (Vec::new(), false));
}
