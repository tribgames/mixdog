//! The provider setup snapshot: one row per API provider, OAuth provider and the local provider, with the status and the
//! source of the credential each shows.

use std::collections::HashMap;

use serde_json::{Value, json};

use super::custom_admin::CustomFacts;
use super::provider_setup::{KeychainStatus, SetupOptions, SetupWorld, provider_setup};

#[derive(Default)]
struct Fake {
    /// Provider id -> the variable its key was read from.
    resolved: HashMap<&'static str, &'static str>,
    key_present: Vec<&'static str>,
    stored: Vec<&'static str>,
    keychain_state: &'static str,
    local: Option<Value>,
}

impl CustomFacts for Fake {
    fn env(&self, _: &str) -> Option<String> {
        None
    }
    fn has_stored_secret(&self, account: &str) -> bool {
        self.stored.iter().any(|id| account == format!("agent.{id}.apiKey"))
    }
    fn is_fallback_secret(&self, _: &str) -> bool {
        false
    }
    fn custom_key_ids(&self, _: &str) -> Vec<String> {
        Vec::new()
    }
}

impl SetupWorld for Fake {
    fn resolved_env_name(&self, id: &str) -> Option<String> {
        self.resolved.get(id).map(|name| (*name).to_owned())
    }
    fn has_agent_api_key(&self, id: &str) -> bool {
        self.key_present.contains(&id)
    }
    fn keychain_status(&self) -> KeychainStatus {
        KeychainStatus { state: self.keychain_state.to_owned(), fallback: false, unsafe_store: None }
    }
    fn oauth_available(&self, _: &str) -> bool {
        true
    }
    fn oauth_describe(&self, id: &str) -> Value {
        let detail = if id == "anthropic-oauth" { "Mixdog OAuth credentials" } else { "Mixdog token store" };
        json!({ "authenticated": false, "usable": false, "refreshable": false, "reauthRequired": false, "status": "Not Set", "detail": detail })
    }
    fn vertex_adc(&self, _: Option<&str>) -> Option<Value> {
        Some(json!({ "state": "missing", "message": "No gcloud login found. Run `gcloud auth application-default login`." }))
    }
    fn probe_vertex_metadata(&self) {}
    fn vertex_env_location(&self) -> Option<String> {
        None
    }
    fn vertex_key_project(&self) -> Option<String> {
        None
    }
    fn local_status(&self) -> Option<Value> {
        self.local.clone()
    }
}

fn setup(world: &Fake, config: Value) -> Value {
    provider_setup(world, &config, SetupOptions { check_secrets: true, detect_local: true })
}

fn api<'a>(snapshot: &'a Value, id: &str) -> &'a Value {
    snapshot["api"].as_array().unwrap().iter().find(|row| row["id"] == id).unwrap_or_else(|| panic!("no api row {id}"))
}

#[test]
fn a_key_stored_in_the_keychain_enables_its_provider_even_when_the_config_does_not() {
    let world = Fake { stored: vec!["openai"], key_present: vec!["openai"], ..Fake::default() };
    let snapshot = setup(&world, json!({}));
    let row = api(&snapshot, "openai");
    assert_eq!((row["enabled"].clone(), row["authenticated"].clone(), row["stored"].clone()), (json!(true), json!(true), json!(true)));
    assert_eq!((row["status"].clone(), row["detail"].clone(), row["credentialSource"].clone()), (json!("Set"), json!("stored in keychain"), json!("keychain")));
}
