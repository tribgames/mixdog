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
}
