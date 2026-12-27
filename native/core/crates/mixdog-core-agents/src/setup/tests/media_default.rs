//! `set_media_default`: the checks against the lane catalog and the account roster, and the pin it writes.

use std::sync::Mutex;

use serde_json::Value;
use serde_json::json;

use super::*;
use crate::setup::media_default::ProviderAccounts;

struct Catalog {
    lanes: Value,
    pins: Mutex<Vec<Value>>,
}

#[async_trait]
impl DomainCalls for Catalog {
    async fn call(&self, method: &'static str, params: Value) -> Result<Value, CoreError> {
        match method {
            "media/listMediaLanes" => Ok(self.lanes.clone()),
            "media/setMediaPin" => {
                self.pins.lock().unwrap().push(params["input"].clone());
                Ok(json!({ "pinned": true }))
            }
            other => panic!("unexpected domain call {other}"),
        }
    }
}

struct Roster;

#[async_trait]
impl ProviderAccounts for Roster {
    async fn accounts(&self, provider: &str) -> Result<Value, String> {
        assert_eq!(provider, "openai");
        Ok(json!({ "accounts": [{ "id": "acc-1" }] }))
    }
}

fn setup() -> (MediaDefaultSetup, Arc<Catalog>) {
    let lanes = json!([
        { "id": "oa", "label": "OpenAI", "authenticated": true, "authType": "oauth", "authProvider": "openai",
          "image": { "models": [{ "id": "img-1" }] } },
        { "id": "key", "label": "Keyed", "authenticated": true, "authType": "apiKey", "image": { "models": [] } },
        { "id": "out", "label": "Signed out", "authenticated": false, "image": { "models": [] } },
        { "id": "broken", "label": "Broken", "authenticated": true, "catalogError": "catalog is down" },
        { "id": "dreamina", "label": "Dreamina", "authenticated": true, "authType": "connector", "authProvider": "dreamina",
          "image": { "models": [{ "id": "seedream" }] }, "video": { "models": [{ "id": "seedance" }] } },
        { "id": "dreamina-out", "label": "Dreamina", "authenticated": false, "authType": "connector", "authProvider": "dreamina" },
    ]);
    let catalog = Arc::new(Catalog { lanes, pins: Mutex::default() });
    (MediaDefaultSetup::new(catalog.clone(), Arc::new(Roster)), catalog)
}

async fn run(setup: &MediaDefaultSetup, args: Value) -> Result<Value, String> {
    let thread = ThreadId::from("sess_1");
    setup.run(&SetupCall { action: "set_media_default", args: &args, thread: &thread }).await.map_err(|error| message(&error))
}

#[tokio::test]
async fn connector_credit_lanes_cannot_be_pinned_by_an_agent() {
    let (setup, catalog) = setup();
    let expected = "Dreamina spends connector credits and cannot be pinned by an agent; only the user can pin it in Settings (Extensions → Media generation).";
    assert_eq!(run(&setup, json!({ "kind": "image", "lane": "dreamina" })).await.unwrap_err(), expected);
    assert_eq!(run(&setup, json!({ "kind": "video", "lane": "dreamina", "model": "seedance" })).await.unwrap_err(), expected);
    assert_eq!(run(&setup, json!({ "kind": "image", "lane": "dreamina-out" })).await.unwrap_err(), expected);
    assert!(catalog.pins.lock().unwrap().is_empty(), "refused connector pin must write nothing");

    // Non-connector lanes and clearing to Auto still work.
    run(&setup, json!({ "kind": "image", "lane": "oa" })).await.unwrap();
    run(&setup, json!({ "kind": "image", "lane": "" })).await.unwrap();
    assert_eq!(*catalog.pins.lock().unwrap(), vec![json!({ "kind": "image", "lane": "oa" }), json!({ "kind": "image", "lane": "" })]);
}
