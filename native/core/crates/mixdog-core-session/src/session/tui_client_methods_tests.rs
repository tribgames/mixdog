//! The terminal client's methods (`tui_client_methods.rs`): the hint rules replay `setProgressHint` of Node's notice surface
//! (`src/tui/session/notice-surface.mjs`), whose outputs were recorded by running its body on the inputs below; the snapshot and the
//! service run over recording stand-ins of the reads and of the thread's sections.

use std::sync::Arc;
use std::sync::Mutex;

use async_trait::async_trait;
use mixdog_core_agents::setup::DomainCalls;
use mixdog_core_api::CoreError;
use serde_json::Value;
use serde_json::json;

use super::tui_client_methods::*;

/// Every read answers its own method and params, except the ones in `failing` (an error) and `empty` (`null`).
#[derive(Default)]
struct Reads {
    calls: Mutex<Vec<&'static str>>,
    failing: Vec<&'static str>,
    empty: Vec<&'static str>,
}

#[async_trait]
impl DomainCalls for Reads {
    async fn call(&self, method: &'static str, params: Value) -> Result<Value, CoreError> {
        self.calls.lock().unwrap().push(method);
        if self.failing.contains(&method) {
            return Err(CoreError::InvalidParams { path: "params".into(), expected: "a failing read".into() });
        }
        if self.empty.contains(&method) {
            return Ok(Value::Null);
        }
        Ok(json!({ "method": method, "params": params }))
    }
}

/// The snapshot's reads over `domains`, with `route` the stored web-search route (none is a failing read).
fn settings_reads(domains: &Arc<Reads>, route: Option<Value>) -> SettingsReads {
    SettingsReads::new(domains.clone(), move || route.clone().ok_or_else(|| CoreError::InvalidParams { path: "route".into(), expected: "a route".into() }))
}

#[tokio::test]
async fn the_snapshot_holds_every_row_of_the_settings_picker() {
    let reads = settings_reads(&Arc::new(Reads::default()), Some(json!({ "provider": "default" })));
    let snapshot = settings_snapshot(&reads, &json!({ "threadId": "t1" })).await;
    let mut got: Vec<&str> = snapshot.as_object().unwrap().keys().map(String::as_str).collect();
    got.sort_unstable();
    let mut expected = vec![
        "autoClear",
        "channelWorker",
        "channels",
        "compaction",
        "mcp",
        "outputStyle",
        "plugins",
        "profile",
        "recap",
        "sessionTitles",
        "skills",
        "systemShell",
        "toolModules",
        "updateSettings",
        "voice",
        "webSearchRoute",
    ];
    expected.sort_unstable();
    assert_eq!(got, expected);
    assert_eq!(snapshot["webSearchRoute"], json!({ "provider": "default" }));
    assert_eq!(snapshot["voice"], json!({ "enabled": false }), "the status read answers no `enabled`: off");
    assert_eq!(snapshot["systemShell"]["method"], "config/getSystemShell");
    assert_eq!(snapshot["systemShell"]["params"], json!({ "threadId": "t1" }));
    assert_eq!(snapshot["channels"]["params"], json!({ "options": { "includeStatus": false }, "threadId": "t1" }));
}

#[tokio::test]
async fn a_failing_read_is_null_in_its_place_and_the_others_stand() {
    let domains = Arc::new(Reads { failing: vec!["config/getRecapSettings", "skills/skillsStatus"], ..Reads::default() });
    let snapshot = settings_snapshot(&settings_reads(&domains, None), &json!({})).await;
    assert_eq!(snapshot["recap"], Value::Null);
    assert_eq!(snapshot["skills"], Value::Null);
    assert_eq!(snapshot["webSearchRoute"], Value::Null, "no route is null too");
    assert_eq!(snapshot["profile"]["method"], "config/getProfile");
}
