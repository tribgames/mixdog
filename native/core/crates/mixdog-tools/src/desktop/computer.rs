//! `computer`: the in-process front end of the one computer-use backend. The backend validates
//! each action's input against its own contract and reports `InvalidInput`; one call per turn
//! is the tool's scheduling group.

use std::sync::Arc;
use std::sync::LazyLock;

use async_trait::async_trait;
use mixdog_ai::providers::action_input::advertise_action_input_union;
use mixdog_core_api::domain::computer::ComputerAction;
use mixdog_core_api::domain::computer::ComputerError;
use mixdog_core_api::domain::computer::ComputerRequest;
use mixdog_core_api::domain::computer::ComputerSessions;
use mixdog_core_api::domain::tool::Tool;
use mixdog_core_api::domain::tool::ToolContext;
use mixdog_core_api::domain::tool::ToolError;
use mixdog_core_api::domain::tool::ToolOutcome;
use mixdog_core_api::domain::tool::ToolOutput;
use mixdog_core_api::domain::tool::ToolSpec;
use mixdog_protocol::JsonValue;
use serde_json::Map;
use serde_json::Value;

use super::computer_recovery::format_tool_error;
use crate::orch::util::JsStr;
use crate::orch::util::action_failed;
use crate::orch::util::cancelled;
use crate::orch::util::denied;
use crate::orch::util::invalid;
use crate::orch::util::spec_from_def;
use crate::orch::util::unavailable;

/// The request of a call: a known action and its `input` object (absent means empty).
pub fn request(args: &Value) -> Result<ComputerRequest, String> {
    let object = args.as_object().ok_or("computer arguments must be an object")?;
    let name = object.get("action").and_then(Value::as_str).unwrap_or_default().js_trim();
    let action = ComputerAction::from_wire(name).ok_or_else(|| {
        let known: Vec<&str> = ComputerAction::ALL.iter().map(|a| a.wire_name()).collect();
        format!("unknown computer action \"{name}\"; use one of {}", known.join(", "))
    })?;
    // The provider transports that reach the tool: `input` as a JSON-object string, and the input's fields on the argument root
    // beside `action`. Root fields fill in what a nested `input` does not name.
    let nested = match object.get("input") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(o)) => o.clone(),
        Some(Value::String(s)) if s.js_trim_start().starts_with('{') => match serde_json::from_str::<Value>(s.js_trim()) {
            Ok(Value::Object(o)) => o,
            _ => return Err(format!("computer action \"{name}\" input must be an object")),
        },
        Some(_) => return Err(format!("computer action \"{name}\" input must be an object")),
    };
    let mut input = nested;
    for (key, value) in object.iter().filter(|(key, _)| !matches!(key.as_str(), "action" | "input")) {
        input.entry(key.clone()).or_insert_with(|| value.clone());
    }
    let input = Value::Object(input);
    Ok(ComputerRequest { action, input })
}

fn map_error(error: ComputerError, args: &Value) -> ToolError {
    match error {
        ComputerError::Unavailable { reason } => unavailable("computer", reason),
        ComputerError::InvalidInput { reason } => invalid("input", reason),
        ComputerError::Denied => denied("computer: PC access is not approved"),
        ComputerError::Cancelled => cancelled(),
        ComputerError::Failed { code, message } => action_failed("computer", failure_text(&code, &message, args)),
    }
}

/// What the model reads for a failure of the host: Node's `formatComputerToolError` (`Error: …` and what to do next), except for a
/// host reply that is itself the error result (`{"ok":false,…}`), which Node returns as it is.
pub(crate) fn failure_text(code: &str, message: &str, args: &Value) -> String {
    if code == super::computer_backend::REPORTED_CODE { message.to_owned() } else { format_tool_error(message, args) }
}

pub struct ComputerTool {
    spec: ToolSpec,
    sessions: Arc<dyn ComputerSessions>,
}

/// The nested action union, registered under the flat `inputSchema` of `defs/computer.json`: providers that take nested per-action
/// input alternatives (first-party Anthropic, Claude behind Antigravity) are sent it; every other path gets the flat form.
static ADVERTISED_UNION: LazyLock<JsonValue> = LazyLock::new(|| {
    let nested: JsonValue = serde_json::from_str(include_str!("defs/computer.union.json")).expect("embedded computer union is valid JSON");
    advertise_action_input_union(&nested)
});

impl ComputerTool {
    pub fn new(sessions: Arc<dyn ComputerSessions>) -> Self {
        LazyLock::force(&ADVERTISED_UNION);
        Self { spec: spec_from_def(include_str!("defs/computer.json"), false, &["computer"]), sessions }
    }
}

#[async_trait]
impl Tool for ComputerTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn runnable(&self) -> bool {
        self.sessions.available()
    }

    async fn call(&self, ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        let request = request(&args).map_err(|m| invalid("action", m))?;
        // The calling session's own helper state, as Node sends the session id with the request, under this call's own availability
        // decision (a helper placed or removed since the last call or listing is what this one finds).
        let backend = self.sessions.backend_now(ctx.thread_id.as_str()).await;
        // The recovery names its target from the resolved input, whichever shape the call arrived in.
        let resolved = serde_json::json!({ "action": request.action.wire_name(), "input": request.input.clone() });
        let parts =
            backend.run_in_space(request, ctx.options.computer_coordinate_space, ctx.cancel.clone()).await.map_err(|error| map_error(error, &resolved))?;
        Ok(ToolOutput { parts, ..ToolOutput::default() })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Whether `computer` can run is the sessions' answer at the moment of the ask, never one taken at registration.
    #[test]
    fn the_tool_runs_exactly_when_its_sessions_say_they_can_serve() {
        use std::sync::atomic::AtomicBool;
        use std::sync::atomic::Ordering;

        use mixdog_core_api::domain::computer::ComputerBackend;
        use mixdog_core_api::domain::mock::MockComputerBackend;

        struct Toggle(AtomicBool);

        impl ComputerSessions for Toggle {
            fn backend(&self, _: &str) -> Arc<dyn ComputerBackend> {
                Arc::new(MockComputerBackend::default())
            }

            fn available(&self) -> bool {
                self.0.load(Ordering::SeqCst)
            }
        }

        let sessions = Arc::new(Toggle(AtomicBool::new(false)));
        let tool = ComputerTool::new(sessions.clone());
        assert!(!tool.runnable());
        sessions.0.store(true, Ordering::SeqCst);
        assert!(tool.runnable());
        sessions.0.store(false, Ordering::SeqCst);
        assert!(!tool.runnable());
    }

    #[test]
    fn input_sent_as_a_json_object_string_is_read_as_the_object() {
        let r = request(&json!({"action":"act","input":"{\"window_id\":\"w1\",\"steps\":[]}"})).unwrap();
        assert_eq!(r.input, json!({"window_id":"w1","steps":[]}));
        assert!(request(&json!({"action":"act","input":"{broken"})).is_err());
        assert!(request(&json!({"action":"act","input":"text"})).is_err());
    }
}
