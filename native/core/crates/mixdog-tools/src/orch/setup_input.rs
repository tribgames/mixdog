//! The `setup` tool's input validation, ported from `validateSetupInput` (setup-tool/executor.mjs):
//! the action enum, the input schema, the per-action field list and the route / object-argument
//! minimums. The services behind the tool validate their own values after this.

use mixdog_core_api::domain::tool::ToolError;
use serde_json::Map;
use serde_json::Value;

use super::schema::value_error;
use super::util::invalid;

/// `SETUP_ACTION_FIELDS`: action -> space-separated fields, a trailing `?` marking optional ones.
const ACTION_FIELDS: &str = include_str!("defs/setup_fields.json");

const VALIDATION: &str = "[tool-input-validation]";

fn refuse(message: String) -> ToolError {
    invalid("setup", message)
}

fn tagged(message: String) -> ToolError {
    refuse(format!("{VALIDATION} {message}"))
}

/// Each `setup` action with the fields it takes, as `status capabilities` lists them.
pub fn action_fields() -> Map<String, Value> {
    serde_json::from_str(ACTION_FIELDS).expect("embedded action table")
}

/// The `setup` tool's input schema (`defs/setup.json` `inputSchema`): what an owner that validates its own calls
/// is built with.
pub fn input_schema() -> Value {
    let def: Value = serde_json::from_str(include_str!("defs/setup.json")).expect("defs/setup.json is JSON");
    def["inputSchema"].clone()
}

#[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
fn check_route(action: &str, route: &Map<String, Value>) -> Result<(), ToolError> {
    let has = |field: &str| route.contains_key(field);
    if route.is_empty() {
        return Err(refuse("route with at least one of the supported settings is required".to_owned()));
    }
    if action != "set_agent_route" && has("disabled") {
        return Err(refuse("route.disabled is only accepted by set_agent_route".to_owned()));
    }
    if has("fallbacks") && !["set_route", "set_agent_route", "set_web_search_route"].contains(&action) {
        return Err(refuse("route.fallbacks is only accepted by set_route, set_agent_route and set_web_search_route".to_owned()));
    }
    for field in ["contextPercent", "contextTokens", "autoEffort", "account"] {
        if action != "set_route" && action != "set_agent_route" && has(field) {
            return Err(refuse(format!("route.{field} is only accepted by set_route and set_agent_route")));
        }
    }
    Ok(())
}

/// Levenshtein edit distance over characters (for suggesting close action names).
fn edit_distance(a: &str, b: &str) -> usize {
    let b_chars: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b_chars.len()).collect();
    let mut curr = vec![0; b_chars.len() + 1];
    for (i, ac) in a.chars().enumerate() {
        curr[0] = i + 1;
        for (j, &bc) in b_chars.iter().enumerate() {
            let cost = usize::from(ac != bc);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b_chars.len()]
}

fn unknown_action_message(given: &str, names: &[&str]) -> String {
    if given.is_empty() {
        return "action is required; call setup with action:\"status\", domain:\"capabilities\" to list actions".to_owned();
    }
    let query = given.to_lowercase();
    let query_tokens: Vec<&str> = query.split(['_', '-', ' ']).filter(|t| !t.is_empty()).collect();
    let mut scored: Vec<(usize, usize, &str)> = names
        .iter()
        .filter_map(|&name| {
            let lower = name.to_lowercase();
            let dist = edit_distance(&query, &lower);
            let name_tokens: Vec<&str> = lower.split('_').filter(|t| !t.is_empty()).collect();
            let shared = query_tokens.iter().filter(|qt| name_tokens.iter().any(|nt| nt == *qt || nt.contains(*qt) || qt.contains(*nt))).count();
            let contains = lower.contains(&query) || query.contains(&lower);
            let max_dist = (query.chars().count().max(lower.chars().count()) / 2).max(3);
            if contains || shared > 0 || dist <= max_dist {
                let rank = if contains {
                    0
                } else if shared > 0 {
                    1
                } else {
                    2
                };
                // Prefer higher token overlap within rank 1 by inverting `shared`.
                let tie = if rank == 1 { usize::MAX - shared } else { dist };
                Some((rank, tie, name))
            } else {
                None
            }
        })
        .collect();
    scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)).then_with(|| a.2.cmp(b.2)));
    let suggestions: Vec<&str> = scored.into_iter().take(5).map(|(_, _, name)| name).collect();
    if suggestions.is_empty() {
        format!("unknown setup action \"{given}\"; call setup with action:\"status\", domain:\"capabilities\" to list actions")
    } else {
        format!(
            "unknown setup action \"{given}\"; did you mean: {}? Call setup with action:\"status\", domain:\"capabilities\" to list all actions",
            suggestions.join(", ")
        )
    }
}

/// Checks `args` against the `setup` contract; `schema` is the tool's input schema.
#[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
pub fn validate(args: &Value, schema: &Value) -> Result<(), ToolError> {
    let table = action_fields();
    let given = args.get("action").and_then(Value::as_str).map(mixdog_js::js_trim).unwrap_or_default();
    let Some(fields) = table.get(given).and_then(Value::as_str) else {
        let names: Vec<&str> = table.keys().map(String::as_str).collect();
        return Err(refuse(unknown_action_message(given, &names)));
    };
    let action = given;
    if action == "connect_connector" && args.get("connector").and_then(Value::as_str).is_some_and(|c| mixdog_js::js_trim(c).to_lowercase() == "github") {
        return Err(refuse("GitHub uses the signed-in GitHub CLI; no connector needed. Use gh in the shell or Settings → Git.".to_owned()));
    }
    let empty = Map::new();
    let object = args.as_object().unwrap_or(&empty);
    let mut checked = object.clone();
    checked.insert("action".to_owned(), Value::String(action.to_owned()));
    if let Some(error) = value_error(&Value::Object(checked), schema, "setup") {
        return Err(tagged(error));
    }
    let fields: Vec<&str> = fields.split(' ').filter(|f| !f.is_empty()).collect();
    let allowed: Vec<&str> = fields.iter().map(|f| f.trim_end_matches('?')).collect();
    let extras: Vec<&str> = object.keys().map(String::as_str).filter(|k| *k != "action" && !allowed.contains(k)).collect();
    if !extras.is_empty() {
        return Err(tagged(format!("setup.{action} does not accept field(s): {}", extras.join(", "))));
    }
    if let Some(missing) = fields.iter().find(|f| !f.ends_with('?') && !object.contains_key(**f)) {
        return Err(tagged(format!("{missing} is required for setup.{action}")));
    }
    if let Some(route) = object.get("route").and_then(Value::as_object) {
        check_route(action, route)?;
    }
    for field in ["desktop", "appearance", "webhook", "compaction", "providerAccount", "worktree", "networkProxy", "notifications"] {
        if object.get(field).and_then(Value::as_object).is_some_and(Map::is_empty) {
            return Err(refuse(format!("{field} requires at least one setting")));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::Value;
    use serde_json::json;

    use super::*;

    fn refusal(args: Value) -> String {
        let def: Value = serde_json::from_str(include_str!("defs/setup.json")).unwrap();
        validate(&args, &def["inputSchema"]).expect_err("the input is refused").message_for_model
    }

    #[test]
    fn a_setup_call_with_a_missing_wrong_or_surplus_field_is_refused_with_the_rule_it_broke() {
        for (args, want) in [
            (json!({"action": "install_local_model"}), "[tool-input-validation] modelId is required for setup.install_local_model"),
            (json!({"action": "install_local_model", "modelId": 12}), "[tool-input-validation] setup.modelId must be a string"),
            (
                json!({"action": "start_local_installation", "modelId": "m1", "phase": " model "}),
                "[tool-input-validation] setup.phase must be one of: runtime, model",
            ),
            (json!({"action": "set_local_idle_ttl", "idleTtlSeconds": 86401}), "[tool-input-validation] setup.idleTtlSeconds must be at most 86400"),
            (
                json!({"action": "inspect_hf_model", "contextWindow": 100, "repository": "owner/name"}),
                "[tool-input-validation] setup.contextWindow must be at least 16384",
            ),
            (
                json!({"action": "register_hf_model", "licenseAccepted": "yes", "previewId": "x"}),
                "[tool-input-validation] setup.licenseAccepted must be a boolean",
            ),
            (json!({"action": "register_hf_model", "licenseAccepted": true}), "[tool-input-validation] previewId is required for setup.register_hf_model"),
            (json!({"action": "set_heartbeat_interval", "minutes": "5"}), "[tool-input-validation] setup.minutes must be one of: 30, 60, 120, 240"),
            (json!({"action": "set_memory_enabled"}), "[tool-input-validation] enabled is required for setup.set_memory_enabled"),
            (json!({"action": "status", "bogus": 1}), "[tool-input-validation] setup does not accept field(s): bogus"),
            (json!({"action": "open"}), "[tool-input-validation] target is required for setup.open"),
            (json!({"action": "set_workflow", "route": {"x": 1}}), "[tool-input-validation] setup.route does not accept field(s): x"),
            (
                json!({"action": "set_web_search_route", "route": {"contextPercent": 5}}),
                "[tool-input-validation] setup.route.contextPercent must be at least 10",
            ),
        ] {
            assert_eq!(refusal(args.clone()), want, "{args}");
        }
    }

    #[test]
    fn a_route_or_settings_object_must_hold_a_setting_the_action_accepts() {
        for (args, want) in [
            (json!({"action": "set_route", "route": {}}), "route with at least one of the supported settings is required"),
            (json!({"action": "set_route", "route": {"disabled": true}}), "route.disabled is only accepted by set_agent_route"),
            (json!({"action": "set_compaction", "compaction": {}}), "compaction requires at least one setting"),
        ] {
            assert_eq!(refusal(args.clone()), want, "{args}");
        }
    }

    #[test]
    fn a_valid_setup_call_passes_validation() {
        let def: Value = serde_json::from_str(include_str!("defs/setup.json")).unwrap();
        for args in [json!({"action": "install_local_model", "modelId": " m1 "}), json!({"action": "status"})] {
            assert!(validate(&args, &def["inputSchema"]).is_ok(), "{args}");
        }
    }

    /// The notification values reach the action, which refuses one out of range with the accepted range: the schema's own
    /// refusal could only say "must match the required format".
    #[test]
    fn notification_values_are_left_to_the_action_that_names_the_accepted_range() {
        let def: Value = serde_json::from_str(include_str!("defs/setup.json")).unwrap();
        for notifications in [json!({"quietHours": {"start": "25:00"}}), json!({"quietHours": {"end": "7am"}}), json!({"events": {"typing": true}})] {
            let args = json!({"action": "set_notification_preferences", "name": "pc", "notifications": notifications});
            assert!(validate(&args, &def["inputSchema"]).is_ok(), "{args}");
        }
    }

    /// The route pin and the account usage cap are settings the tool takes.
    #[test]
    fn a_route_account_pin_and_an_account_usage_cap_are_accepted() {
        let def: Value = serde_json::from_str(include_str!("defs/setup.json")).unwrap();
        for args in [
            json!({"action": "set_route", "route": {"provider": "openai-oauth", "model": "gpt-5", "account": "acct-b"}}),
            json!({"action": "set_agent_route", "agent": "worker", "route": {"account": null}}),
            json!({"action": "set_provider_account", "name": "openai-oauth", "providerAccount": {"usageCap": {"id": "acct-b", "percent": 80}}}),
            json!({"action": "set_provider_account", "name": "openai-oauth", "providerAccount": {"usageCap": {"id": "acct-b", "percent": null}}}),
        ] {
            assert!(validate(&args, &def["inputSchema"]).is_ok(), "{args}");
        }
        assert!(validate(&json!({"action": "set_route", "route": {"account": 3}}), &def["inputSchema"]).is_err());
    }

    #[test]
    fn every_action_in_setup_fields_validates_with_minimal_arguments_against_reduced_schema() {
        let def: Value = serde_json::from_str(include_str!("defs/setup.json")).unwrap();
        let schema = &def["inputSchema"];
        let table: Map<String, Value> = serde_json::from_str(ACTION_FIELDS).unwrap();
        let sample = |action: &str, field: &str| -> Value {
            match field {
                "target" => json!("workflow"),
                "route" => json!({"provider": "openai", "model": "gpt-5"}),
                "agent" => json!("lead"),
                "workflow" | "style" | "provider" | "model" | "name" | "modelId" | "jobId" | "query" | "repository" | "previewId" | "confirmationToken"
                | "command" | "source" | "sessionId" | "projectPath" | "tool" | "lane" => json!("sample"),
                "profile" => json!({"language": "en"}),
                "autoclear" => json!({"enabled": true}),
                "enabled" | "licenseAccepted" => json!(true),
                "instructionFiles" => json!("all"),
                "autoEffortBase" => json!("medium"),
                "phase" => json!("runtime"),
                "operation" => json!("verify"),
                "minutes" => json!(60),
                "providerAccount" => json!({"auto": true}),
                "server" => json!({"name": "srv", "type": "http", "url": "https://example.test"}),
                "skills" | "projects" | "botOrder" => json!([]),
                "kind" => json!(if action == "set_media_default" { "image" } else { "skills" }),
                "connector" => json!("gmail"),
                "worktree" => json!({"newTaskDefault": "branch"}),
                "networkProxy" => json!({"mode": "system"}),
                "actionKind" => json!("comment"),
                "permissionMode" => json!("ask"),
                "permission" => json!("auto"),
                "definitionKind" => json!("agent"),
                "localContextWindow" => json!(32768),
                "mode" => json!("balanced"),
                "definition" => json!({"name": "helper", "body": "be helpful"}),
                "harnessText" => json!({"group": "role", "id": "lead"}),
                "automationKind" => json!("schedule"),
                "entry" => json!({"name": "daily", "time": "0 9 * * *", "instructions": "check"}),
                "webhook" => json!({"enabled": false}),
                "desktop" => json!({"keepAwake": false}),
                "appearance" => json!({"theme": "dark"}),
                "project" => json!({"path": "/tmp/project"}),
                "activityRailPins" => json!(["sessions"]),
                "hookRule" => json!({"action": "ask"}),
                "ruleIndex" => json!(0),
                "vocabulary" => json!(["Mixdog"]),
                "notifications" => json!({"scope": "bots"}),
                other => panic!("add minimal sample for required setup field `{other}` (action `{action}`)"),
            }
        };
        for (action, spec) in &table {
            let mut args = Map::new();
            args.insert("action".into(), json!(action));
            for token in spec.as_str().unwrap().split(' ').filter(|t| !t.is_empty()) {
                if !token.ends_with('?') {
                    args.insert(token.into(), sample(action, token));
                }
            }
            let value = Value::Object(args);
            assert!(validate(&value, schema).is_ok(), "action `{action}` failed minimal validation with {value}: {:?}", validate(&value, schema));
        }
    }

    #[test]
    fn unknown_action_suggests_closest_matches_instead_of_listing_all_actions() {
        let msg = refusal(json!({"action": "set_mcp_enable"}));
        assert!(msg.contains("set_mcp_enable"), "{msg}");
        assert!(msg.contains("set_mcp_enabled"), "{msg}");
        assert!(!msg.contains("revoke_linked_device"), "must not dump all 89 actions: {msg}");
        assert!(msg.len() < 300, "error should stay compact, got {} bytes: {msg}", msg.len());
        let empty = refusal(json!({"action": ""}));
        assert!(empty.contains("capabilities"), "{empty}");
    }
}
