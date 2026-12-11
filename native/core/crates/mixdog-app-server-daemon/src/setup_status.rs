//! The `setup` tool's `status` readers for `mcp`, `skills`, `plugins` and `hooks`
//! (`SETUP_STATUS_READERS` of `setup-tool/executor.mjs`). The first three ask the services of this
//! workspace the question Node's reader puts to the runtime (`mcpStatus`, `skillsStatus` with
//! `getDisabledSkills`, `pluginsStatus`); `hooks` reads the same `HookStatus` the doctor reads
//! (`hooksStatus`). Each answers the object Node's reader returns, without the `domain` key.

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_core_agents::setup::StatusReader;
use mixdog_core_api::DomainService;
use mixdog_core_api::ids::ThreadId;
use mixdog_mcp::setup_actions::mcp_rows;
use mixdog_mcp::setup_runtime::call;
use mixdog_tools::orch::util::PortError;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::domain_seams::doctor::HooksStatus;
use crate::hook_rule_setup::public_rule;

pub struct ServiceStatus {
    mcp: Arc<dyn DomainService>,
    skills: Arc<dyn DomainService>,
    plugins: Arc<dyn DomainService>,
    hooks: Arc<dyn HooksStatus>,
}

impl ServiceStatus {
    pub fn new(mcp: Arc<dyn DomainService>, skills: Arc<dyn DomainService>, plugins: Arc<dyn DomainService>, hooks: Arc<dyn HooksStatus>) -> Self {
        Self { mcp, skills, plugins, hooks }
    }
}

async fn ask(service: &Arc<dyn DomainService>, method: &'static str, params: Value) -> Result<Value, PortError> {
    call(service.as_ref(), method, params).await.map_err(|message| PortError::Failed { capability: "setup".into(), message })
}

/// `hookStatus(rt)`: the public part of the hooks status, in Node's key order. A key the status
/// does not carry is left out, as `undefined` is by `JSON.stringify`. A configuration that did not load
/// (`loaded: false`) is said to be so, with no switch or rules, which were not read.
fn hook_status(status: &Value) -> Value {
    let mut out = Map::new();
    let copy = |out: &mut Map<String, Value>, key: &str| {
        if let Some(value) = status.get(key) {
            out.insert(key.to_owned(), value.clone());
        }
    };
    if status.get("loaded") == Some(&Value::Bool(false)) {
        out.insert("loaded".to_owned(), Value::Bool(false));
        for key in ["rulesPath", "errors", "note"] {
            copy(&mut out, key);
        }
        return Value::Object(out);
    }
    out.insert("enabled".to_owned(), Value::Bool(status["enabled"] == Value::Bool(true)));
    for key in ["configMode", "rulesPath", "ruleCount"] {
        copy(&mut out, key);
    }
    out.insert("rules".to_owned(), Value::Array(status["rules"].as_array().into_iter().flatten().map(public_rule).collect()));
    for key in ["configuredEvents", "configSources", "errors", "note"] {
        copy(&mut out, key);
    }
    Value::Object(out)
}

#[async_trait]
impl StatusReader for ServiceStatus {
    fn domains(&self) -> &'static [&'static str] {
        &["mcp", "skills", "plugins", "hooks"]
    }

    async fn read(&self, domain: &str, _detail: bool, thread: &ThreadId) -> Result<Value, PortError> {
        match domain {
            // The status of the calling session's runtime (`rt.mcpStatus()` of the runtime the setup tool runs in).
            "mcp" => Ok(mcp_rows(&ask(&self.mcp, "mcp/mcpStatus", json!({"threadId": thread.as_str()})).await?)),
            "skills" => {
                // `{ ...skillsStatus(), disabled: getDisabledSkills().disabled || [] }`: a
                // `disabled` the status carries keeps its place.
                // The session asks about itself: the status is scoped to its folder.
                let params = json!({"threadId": thread.as_str(), "options": {"scoped": true}});
                let Value::Object(mut out) = ask(&self.skills, "skills/skillsStatus", params).await? else { unreachable!("skillsStatus answers an object") };
                let disabled = ask(&self.skills, "skills/getDisabledSkills", json!({})).await?;
                out.insert("disabled".to_owned(), disabled.get("disabled").filter(|list| !list.is_null()).cloned().unwrap_or_else(|| json!([])));
                Ok(Value::Object(out))
            }
            // The rows list the live state of each plugin's MCP servers, read in that runtime's scope.
            "plugins" => ask(&self.plugins, "plugins/pluginsStatus", json!({"threadId": thread.as_str()})).await,
            "hooks" => Ok(hook_status(&self.hooks.status().await)),
            other => Err(PortError::Failed { capability: "setup".into(), message: format!("setup: unknown status domain \"{other}\"") }),
        }
    }
}

#[cfg(test)]
mod tests {
    use mixdog_core_api::CoreError;
    use mixdog_core_api::CoreRequest;
    use mixdog_core_api::Reply;
    use mixdog_core_api::ids::ConnectionId;
    use mixdog_core_api::ids::Method;
    use mixdog_core_api::service::Admit;

    use super::*;

    /// A service that answers each method with the status the case recorded for it.
    struct Canned(Value);

    #[async_trait]
    impl DomainService for Canned {
        fn methods(&self) -> &'static [&'static str] {
            &["mcp/mcpStatus", "skills/skillsStatus", "skills/getDisabledSkills", "plugins/pluginsStatus"]
        }

        async fn call(&self, request: CoreRequest) -> Result<Reply, CoreError> {
            let key = request.method.0.rsplit('/').next().unwrap();
            Ok(Reply::Value(self.0[key].clone()))
        }

        fn notify(&self, _method: Method, _params: Value, _from: ConnectionId) -> Admit {
            Admit::Accepted
        }
    }

    struct Hooks(Value);

    #[async_trait]
    impl HooksStatus for Hooks {
        async fn status(&self) -> Value {
            self.0.clone()
        }
    }

    fn reader(runtime: Value, hooks: Value) -> ServiceStatus {
        let service: Arc<dyn DomainService> = Arc::new(Canned(runtime));
        ServiceStatus::new(service.clone(), service.clone(), service, Arc::new(Hooks(hooks)))
    }

    #[tokio::test]
    async fn the_skills_status_carries_the_disabled_list_and_an_absent_one_is_empty() {
        let thread = ThreadId::from("t1");
        let with = reader(json!({ "skillsStatus": { "count": 2 }, "getDisabledSkills": { "disabled": ["beta"] } }), Value::Null);
        assert_eq!(with.read("skills", false, &thread).await.unwrap().to_string(), r#"{"count":2,"disabled":["beta"]}"#);
        let without = reader(json!({ "skillsStatus": { "count": 2 }, "getDisabledSkills": { "disabled": null } }), Value::Null);
        assert_eq!(without.read("skills", false, &thread).await.unwrap().to_string(), r#"{"count":2,"disabled":[]}"#);
    }

    #[tokio::test]
    async fn the_plugins_status_is_the_runtimes_answer_as_it_is() {
        let rows = json!({ "plugins": [{ "id": "plug-a", "enabled": true }] });
        let status = reader(json!({ "pluginsStatus": rows }), Value::Null);
        assert_eq!(status.read("plugins", false, &ThreadId::from("t1")).await.unwrap(), rows);
    }

    #[tokio::test]
    async fn the_hooks_status_keeps_its_public_keys_in_order_and_leaves_out_those_it_does_not_carry() {
        let hooks = json!({ "enabled": true, "configMode": "file", "ruleCount": 0, "rules": [], "configuredEvents": ["PreToolUse"], "secret": "x" });
        let status = reader(Value::Null, hooks);
        let answer = status.read("hooks", false, &ThreadId::from("t1")).await.unwrap();
        assert_eq!(answer.to_string(), r#"{"enabled":true,"configMode":"file","ruleCount":0,"rules":[],"configuredEvents":["PreToolUse"]}"#);
        let off = reader(Value::Null, json!({ "enabled": "yes" }));
        assert_eq!(
            off.read("hooks", false, &ThreadId::from("t1")).await.unwrap().to_string(),
            r#"{"enabled":false,"rules":[]}"#,
            "only `true` enables, and rules default to none"
        );
    }

    /// A hooks configuration that did not load is said to be so: before, it read as switched off with no rules.
    #[tokio::test]
    async fn a_hooks_configuration_that_did_not_load_is_not_read_as_switched_off() {
        let hooks = json!({ "loaded": false, "rulesPath": "/d/hooks.json", "errors": [{ "file": "/d/hooks.json", "effect": "unread", "error": "not valid JSON" }], "note": "n" });
        let answer = reader(Value::Null, hooks).read("hooks", false, &ThreadId::from("t1")).await.unwrap();
        assert_eq!(answer["loaded"], false);
        assert!(answer.get("enabled").is_none() && answer.get("rules").is_none(), "{answer}");
        assert_eq!(answer["errors"][0]["file"], "/d/hooks.json");
    }

    #[tokio::test]
    async fn an_unknown_status_domain_is_refused_by_name() {
        let refused = reader(Value::Null, Value::Null).read("weather", false, &ThreadId::from("t1")).await;
        assert!(matches!(refused, Err(PortError::Failed { message, .. }) if message == "setup: unknown status domain \"weather\""));
    }
}
