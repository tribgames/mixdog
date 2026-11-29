//! Plumbing shared by the orchestration, state and desktop tool front ends: embedded tool
//! definitions, the one mapping from a port failure to a typed tool error, and the argument
//! readers every front end uses.

use mixdog_core_api::domain::tool::ToolAnnotations;
use mixdog_core_api::domain::tool::ToolError;
use mixdog_core_api::domain::tool::ToolErrorCode;
use mixdog_core_api::domain::tool::ToolGroup;
use mixdog_core_api::domain::tool::ToolOutcome;
use mixdog_core_api::domain::tool::ToolOutput;
use mixdog_core_api::domain::tool::ToolPart;
use mixdog_core_api::domain::tool::ToolSpec;
use serde_json::Value;

/// Builds a [`ToolSpec`] from an embedded definition document (`defs/<tool>.json`: name, title,
/// trigger, description, annotations, inputSchema), generated from the live tool-definition
/// modules. Every hint is the definition's own: a hint it does not state stays unset.
pub(crate) fn spec_from_def(def: &'static str, parallel_safe: bool, exclusive_with: &[&str]) -> ToolSpec {
    let doc: Value = serde_json::from_str(def).expect("embedded tool definition is valid JSON");
    let hints = &doc["annotations"];
    let flag = |key: &str| hints.get(key).and_then(Value::as_bool);
    ToolSpec {
        name: doc["name"].as_str().unwrap_or_default().to_owned(),
        title: doc.get("title").and_then(Value::as_str).map(str::to_owned),
        trigger: doc.get("trigger").and_then(Value::as_str).map(str::to_owned),
        public: doc.get("public") != Some(&Value::Bool(false)),
        aliases: Vec::new(),
        description: doc["description"].as_str().unwrap_or_default().to_owned(),
        input_schema: doc["inputSchema"].clone(),
        annotations: ToolAnnotations {
            title: hints.get("title").and_then(Value::as_str).map(str::to_owned),
            read_only_hint: flag("readOnlyHint"),
            destructive_hint: flag("destructiveHint"),
            idempotent_hint: flag("idempotentHint"),
            open_world_hint: flag("openWorldHint"),
            compressible: flag("compressible"),
            compressible_lossless: flag("compressibleLossless"),
            agent_hidden: flag("agentHidden"),
        },
        parallel_safe,
        exclusive_with: exclusive_with.iter().map(|group| ToolGroup((*group).to_owned())).collect(),
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn the_hints_the_sandbox_reads_are_the_definitions_own() {
        let defs: [&'static str; 22] = [
            include_str!("defs/memory.json"),
            include_str!("defs/recall.json"),
            include_str!("defs/agent.json"),
            include_str!("defs/call_tool.json"),
            include_str!("defs/explore.json"),
            include_str!("defs/load_tool.json"),
            include_str!("defs/media.json"),
            include_str!("defs/office.json"),
            include_str!("defs/session.json"),
            include_str!("defs/setup.json"),
            include_str!("defs/Skill.json"),
            include_str!("defs/tidy.json"),
            include_str!("../state/defs/ask_user.json"),
            include_str!("../state/defs/goal.json"),
            include_str!("../state/defs/handoff_user.json"),
            include_str!("../state/defs/react.json"),
            include_str!("../state/defs/todo.json"),
            include_str!("../desktop/defs/browser.json"),
            include_str!("../desktop/defs/browser_devtools.json"),
            include_str!("../desktop/defs/computer.json"),
            include_str!("../desktop/defs/terminal.json"),
            include_str!("../desktop/defs/visualize.json"),
        ];
        for def in defs {
            let spec = super::spec_from_def(def, false, &[]);
            // Policy flags, as in the Node snapshot (`tool-schemas.json`): the sandbox reads
            // `agentHidden` and `readOnlyHint` from here.
            let (hidden, read_only) = match spec.name.as_str() {
                "load_tool" | "ask_user" | "handoff_user" => (Some(true), Some(true)),
                "call_tool" | "session" | "goal" | "react" | "setup" => (Some(true), Some(false)),
                "Skill" => (Some(false), Some(true)),
                "todo" | "agent" => (Some(false), Some(false)),
                "explore" | "recall" => (None, Some(true)),
                "memory" => (None, Some(false)),
                _ => continue,
            };
            assert_eq!(read_only, spec.annotations.read_only_hint, "{} readOnlyHint", spec.name);
            if let Some(hidden) = hidden {
                assert_eq!(Some(hidden), spec.annotations.agent_hidden, "{} agentHidden", spec.name);
            }
        }
    }

    /// `ask_user` reads read-only but not idempotent, and is hidden from the agent.
    #[test]
    fn ask_user_is_read_only_not_idempotent_and_hidden_from_agents() {
        let ask = super::spec_from_def(include_str!("../state/defs/ask_user.json"), false, &[]);
        assert_eq!((ask.annotations.read_only_hint, ask.annotations.idempotent_hint, ask.annotations.agent_hidden), (Some(true), Some(false), Some(true)));
    }

    #[test]
    fn media_schema_matches_updated_tool_contract() {
        let spec = super::spec_from_def(include_str!("defs/media.json"), true, &[]);
        assert!(!spec.description.contains("Returns final results in this call"));
        let props = spec.input_schema["properties"].as_object().unwrap();
        assert!(props.contains_key("overwrite"));
        assert!(props.contains_key("assetId"));
    }

    #[test]
    fn port_error_display_formats_human_text_without_debug_syntax() {
        use super::PortError;
        assert_eq!(PortError::Failed { capability: "threads".into(), message: "thread not found".into() }.to_string(), "thread not found");
        assert_eq!(PortError::Failed { capability: "threads".into(), message: String::new() }.to_string(), "threads failed");
        assert_eq!(PortError::Unavailable { capability: "update".into(), message: String::new() }.to_string(), "update is unavailable");
        assert_eq!(PortError::NotFound { target: "thread".into(), message: String::new() }.to_string(), "thread not found");
        assert_eq!(PortError::Invalid { field: "threadId".into(), reason: String::new() }.to_string(), "invalid threadId");
        assert_eq!(PortError::Denied("not allowed".into()).to_string(), "not allowed");
        assert_eq!(PortError::Refused { rule: "policy".into(), message: String::new() }.to_string(), "refused by policy");
        assert_eq!(PortError::Cancelled.to_string(), "cancelled");
    }
}
/// A failure reported by a port (the session, agent, catalog, host and service seams a tool
/// front end sits on). Mapped to a typed [`ToolError`] in exactly one place.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum PortError {
    /// The request itself is malformed for the owner of the operation.
    Invalid {
        field: String,
        reason: String,
    },
    /// The caller is not allowed to do this from here (surface, ownership).
    Denied(String),
    /// A rule refuses it.
    Refused {
        rule: String,
        message: String,
    },
    /// A capability is missing on this machine or in this session.
    Unavailable {
        capability: String,
        message: String,
    },
    NotFound {
        target: String,
        message: String,
    },
    /// The operation ran and failed; `capability` names what could not complete it.
    Failed {
        capability: String,
        message: String,
    },
    Cancelled,
}

impl std::fmt::Display for PortError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid { field, reason } if reason.is_empty() => write!(f, "invalid {field}"),
            Self::Invalid { reason, .. } => f.write_str(reason),
            Self::Denied(message)
            | Self::Refused { message, .. }
            | Self::Unavailable { message, .. }
            | Self::NotFound { message, .. }
            | Self::Failed { message, .. }
                if !message.is_empty() =>
            {
                f.write_str(message)
            }
            Self::Denied(_) => f.write_str("permission denied"),
            Self::Refused { rule, .. } => write!(f, "refused by {rule}"),
            Self::Unavailable { capability, .. } => write!(f, "{capability} is unavailable"),
            Self::NotFound { target, .. } => write!(f, "{target} not found"),
            Self::Failed { capability, .. } => write!(f, "{capability} failed"),
            Self::Cancelled => f.write_str("cancelled"),
        }
    }
}

impl std::error::Error for PortError {}

impl From<PortError> for ToolError {
    fn from(error: PortError) -> Self {
        match error {
            PortError::Invalid { field, reason } => invalid(&field, reason),
            PortError::Denied(message) => denied(message),
            PortError::Refused { rule, message } => refused(rule, message),
            PortError::Unavailable { capability, message } => unavailable(capability, message),
            PortError::NotFound { target, message } => ToolError::new(ToolErrorCode::NotFound { target }, message),
            PortError::Failed { capability, message } => action_failed(capability, message),
            PortError::Cancelled => ToolError::new(ToolErrorCode::Cancelled, "cancelled"),
        }
    }
}

// Model text of an error is the tool's existing wording without the `Error:` lead-in: the
// pipeline marks failure with the typed code, not with a prefix.

pub(crate) fn invalid(field: &str, reason: impl Into<String>) -> ToolError {
    let reason = reason.into();
    ToolError::new(ToolErrorCode::InvalidArgs { field: field.to_owned(), reason: reason.clone() }, reason)
}

pub(crate) fn denied(message: impl Into<String>) -> ToolError {
    ToolError::new(ToolErrorCode::PermissionDenied, message)
}

pub(crate) fn refused(rule: impl Into<String>, message: impl Into<String>) -> ToolError {
    ToolError::new(ToolErrorCode::DeniedByPolicy { rule: rule.into() }, message)
}

pub(crate) fn unavailable(capability: impl Into<String>, message: impl Into<String>) -> ToolError {
    let message = message.into();
    ToolError::new(ToolErrorCode::Unavailable { capability: capability.into(), reason: message.clone() }, message)
}

/// An operation that ran and failed for a reason of its own (not a core defect, not a missing
/// capability), with the existing wording.
pub(crate) fn action_failed(_capability: impl Into<String>, message: impl Into<String>) -> ToolError {
    let message = message.into();
    ToolError::new(ToolErrorCode::Failed { reason: message.clone() }, message)
}

pub(crate) fn not_found(target: &str, message: impl Into<String>) -> ToolError {
    ToolError::new(ToolErrorCode::NotFound { target: target.to_owned() }, message)
}

pub(crate) fn cancelled() -> ToolError {
    ToolError::new(ToolErrorCode::Cancelled, "cancelled")
}

pub(crate) fn text_output(text: impl Into<String>) -> ToolOutput {
    ToolOutput { parts: vec![ToolPart::Text(text.into())], ..ToolOutput::default() }
}

#[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
pub(crate) fn text(text: impl Into<String>) -> ToolOutcome {
    Ok(text_output(text))
}

/// The JavaScript string operations a port must not do with Rust's `str::trim` (which trims a
/// different set of characters) or `chars().count()` (code points, not UTF-16 units).
pub(crate) trait JsStr {
    fn js_trim(&self) -> &str;
    fn js_trim_start(&self) -> &str;
    /// `value.length`.
    fn js_len(&self) -> usize;
}

impl JsStr for str {
    fn js_trim(&self) -> &str {
        mixdog_js::js_trim(self)
    }

    fn js_trim_start(&self) -> &str {
        mixdog_js::js_trim_start(self)
    }

    fn js_len(&self) -> usize {
        mixdog_js::utf16_len(self)
    }
}

/// JS `String(value ?? '').trim()` for the scalar shapes a schema-validated argument takes.
pub(crate) fn clean(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => mixdog_js::js_trim(s).to_owned(),
        Some(other) => mixdog_js::js_trim(&other.to_string()).to_owned(),
    }
}

pub(crate) fn field(args: &Value, key: &str) -> String {
    clean(args.get(key))
}

/// Whitespace runs collapsed to one space and trimmed (JS `\s+` → ' ').
pub(crate) fn one_line(value: &str) -> String {
    value.split(mixdog_js::is_js_space).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ")
}

/// Pretty JSON with two-space indent, as `JSON.stringify(value, null, 2)`.
pub(crate) fn pretty<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string_pretty(value).expect("in-memory values serialize")
}

pub(crate) fn compact<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string(value).expect("in-memory values serialize")
}
