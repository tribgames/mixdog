//! The `shared` prompt cache scope: a request whose calls are each
//! a new session and share one prefix is keyed on that prefix, not on its session, so a
//! key-prefix provider does not scatter the identical prefix across a fresh server-side lane
//! per call.
//!
//! Two callers take it: the explorer and the one-shot maintenance roles, which session
//! lifecycle and title completion send through.

/// The scope value every key-prefix provider reads (`RequestOptions.prompt_cache_scope`).
pub const SHARED: &str = "shared";

/// Whether a hidden maintenance role can take more than one model request within its turn
/// (exposes tools and can loop) or always finishes in a single request (tool-free).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MaintenanceLoop {
    /// Tool-free (`schemaAllowedTools: []` or `toolSchemaProfile: "none"`): finishes in one
    /// request, so writing a message-tail breakpoint would never be read again (`messages: "none"`).
    SingleRequest,
    /// Exposes tools (non-empty `schemaAllowedTools`, or a non-`"none"` `toolSchemaProfile`):
    /// can loop over several requests within the turn (`messages: "5m"`).
    ToolLoop,
}

/// Classifies a hidden role from its declarative traits and resolved tool allowlist, never from
/// role names. Returns `None` when `kind` is not `"maintenance"`.
///
/// `schema_allowed_tools`: `Some(tools)` when an explicit allowlist is present (on the session
/// header or hidden-agent definition); empty means tool-free, non-empty means the role can loop.
/// `None` falls back to `tool_schema_profile` (`"none"` is tool-free; `"read"`, `"full"`, or
/// absent exposes tools, matching `agent_dispatch::schema_allowed_tools`).
pub fn maintenance_loop(kind: Option<&str>, tool_schema_profile: Option<&str>, schema_allowed_tools: Option<&[String]>) -> Option<MaintenanceLoop> {
    if kind != Some("maintenance") {
        return None;
    }
    let has_tools = match schema_allowed_tools {
        Some(tools) => tools.iter().any(|name| !name.trim().is_empty()),
        None => tool_schema_profile != Some("none"),
    };
    Some(if has_tools { MaintenanceLoop::ToolLoop } else { MaintenanceLoop::SingleRequest })
}

/// The scope a hidden maintenance role's requests carry.
pub fn one_shot_scope(kind: Option<&str>) -> Option<String> {
    (kind == Some("maintenance")).then(|| SHARED.to_owned())
}

/// The breakpoints of a session-less loop whose system prompt and tool schemas are the same bytes on every
/// call (the explorers). Its readers are the parallel explorers of a fan-out and the next calls minutes
/// later, so the prefix is written once on the 5m tier and no 1h write is paid; only an explicit-breakpoint
/// provider has a strategy to state.
pub fn shared_prefix_strategy(provider: &str) -> Option<serde_json::Value> {
    matches!(provider, "anthropic" | "anthropic-oauth").then(|| serde_json::json!({ "tools": "none", "system": "5m", "tier3": "none", "messages": "5m" }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shared_prefix_strategy_is_stated_for_explicit_breakpoint_providers_only() {
        let strategy = serde_json::json!({ "tools": "none", "system": "5m", "tier3": "none", "messages": "5m" });
        assert_eq!(shared_prefix_strategy("anthropic-oauth"), Some(strategy.clone()));
        assert_eq!(shared_prefix_strategy("anthropic"), Some(strategy));
        assert_eq!(shared_prefix_strategy("openai-oauth"), None);
    }

    #[test]
    fn maintenance_roles_are_classified_by_whether_they_have_tools() {
        let read_only = vec!["read".to_owned()];
        let empty: Vec<String> = Vec::new();
        assert_eq!(maintenance_loop(Some("maintenance"), Some("none"), None), Some(MaintenanceLoop::SingleRequest));
        assert_eq!(maintenance_loop(Some("maintenance"), Some("read"), Some(&empty)), Some(MaintenanceLoop::SingleRequest));
        assert_eq!(maintenance_loop(Some("maintenance"), Some("none"), Some(&read_only)), Some(MaintenanceLoop::ToolLoop));
        assert_eq!(maintenance_loop(Some("maintenance"), Some("read"), None), Some(MaintenanceLoop::ToolLoop));
        assert_eq!(maintenance_loop(Some("maintenance"), Some("full"), None), Some(MaintenanceLoop::ToolLoop));
        assert_eq!(maintenance_loop(Some("maintenance"), None, None), Some(MaintenanceLoop::ToolLoop));
        assert_eq!(maintenance_loop(Some("worker"), Some("none"), None), None);
        assert_eq!(maintenance_loop(None, None, None), None);
        assert_eq!(one_shot_scope(Some("maintenance")).as_deref(), Some("shared"));
        assert_eq!(one_shot_scope(Some("worker")), None);
        assert_eq!(one_shot_scope(None), None);
    }

    /// The shipped roles (`src/defaults/agents.json`): both shipped maintenance roles are tool-free
    /// (`SingleRequest`), while the explorer takes the shared scope on its own path.
    #[test]
    fn the_shipped_roles_that_qualify_are_the_lifecycle_and_title_agents() {
        #[allow(clippy::disallowed_methods)] // test fixture loading
        let raw = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../../src/defaults/agents.json")).unwrap();
        let roles: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let classified: Vec<(&str, MaintenanceLoop)> = roles["agents"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|r| {
                let allowed = r
                    .get("schemaAllowedTools")
                    .and_then(serde_json::Value::as_array)
                    .map(|items| items.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect::<Vec<_>>());
                maintenance_loop(r["kind"].as_str(), r["toolSchemaProfile"].as_str(), allowed.as_deref()).map(|mode| (r["agent"].as_str().unwrap(), mode))
            })
            .collect();
        assert_eq!(classified, [("cycle1-agent", MaintenanceLoop::SingleRequest), ("title-agent", MaintenanceLoop::SingleRequest)]);
    }
}
