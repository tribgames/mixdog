//! The custom-provider rows of the setup snapshot: the status a provider shows by where its key comes from, which rows are
//! listed at all, and what an invalid stored config shows.

use std::collections::HashMap;

use serde_json::{Map, Value, json};

use super::custom_admin::{CustomFacts, custom_provider_rows};

const A: &str = "custom-11111111-1111-4111-8111-111111111111";

#[derive(Default)]
struct World {
    env: HashMap<&'static str, &'static str>,
    stored: Vec<&'static str>,
    fallback: Vec<&'static str>,
    keys: Vec<&'static str>,
}

fn id_of(account: &str) -> &str {
    account.strip_prefix("agent.").and_then(|rest| rest.strip_suffix(".apiKey")).unwrap_or_default()
}

impl CustomFacts for World {
    fn env(&self, name: &str) -> Option<String> {
        self.env.get(name).map(|value| (*value).to_owned())
    }
    fn has_stored_secret(&self, account: &str) -> bool {
        self.stored.contains(&id_of(account))
    }
    fn is_fallback_secret(&self, account: &str) -> bool {
        self.fallback.contains(&id_of(account))
    }
    fn custom_key_ids(&self, _: &str) -> Vec<String> {
        self.keys.iter().map(|key| (*key).to_owned()).collect()
    }
}

fn provider(extra: Value) -> Value {
    let mut config = json!({ "type": "custom", "name": "Alpha", "protocol": "openai-chat", "baseURL": "http://localhost:1234/v1", "schemaVersion": 2, "auth": "key", "enabled": true });
    config.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    config
}

fn rows(world: &World, providers: Vec<(&str, Value)>, check_secrets: bool) -> Vec<Value> {
    let map: Map<String, Value> = providers.into_iter().map(|(id, entry)| (id.to_owned(), entry)).collect();
    custom_provider_rows(world, &map, check_secrets)
}

#[test]
fn additional_keys_are_listed_by_id_only() {
    let world = World { keys: vec!["k1", "k2"], ..World::default() };
    assert_eq!(rows(&world, vec![(A, provider(json!({})))], true)[0]["extraApiKeys"], json!([{ "id": "k1" }, { "id": "k2" }]));
}

#[test]
fn a_stored_config_that_does_not_normalize_is_shown_as_invalid_instead_of_connected() {
    let world = World { stored: vec![A], ..World::default() };
    let row = &rows(&world, vec![(A, provider(json!({ "protocol": "grpc" })))], true)[0];
    assert_eq!(
        (row["status"].clone(), row["detail"].clone(), row["configError"].clone()),
        (json!("Invalid config"), json!("unsupported protocol: grpc"), json!("unsupported protocol: grpc"))
    );
    assert_eq!((row["usable"].clone(), row["ready"].clone(), row["authenticated"].clone()), (json!(false), json!(false), json!(false)));
    assert_eq!(row["models"], json!([]));
}
