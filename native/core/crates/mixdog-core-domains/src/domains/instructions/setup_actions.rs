//! The setup tool's harness text actions (`list_harness_texts`, `read_harness_text`, `save_harness_text`): the texts
//! Settings → Harness configuration edits, read and saved through this service's own methods, so the write, its
//! revision check and its announcement are the settings surface's. A save must name the revision it was made against;
//! one made against a text that has moved on is refused (`INSTRUCTION_FILE_CONFLICT`) and nothing is written.

use async_trait::async_trait;
use mixdog_core_api::CoreError;
use mixdog_core_ports::ports::setup_actions::SetupActions;
use mixdog_core_ports::ports::setup_actions::SetupCall;
use mixdog_tools::orch::util::PortError;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use super::BUILTIN_AGENT_FILES;

pub const ACTIONS: &[&str] = &["list_harness_texts", "read_harness_text", "save_harness_text"];
/// What a listed text shows; its body is read with `read_harness_text`.
const ROW_KEYS: [&str; 7] = ["group", "id", "label", "modified", "custom", "problem", "revision"];

/// One `instructions/*` method, as a caller outside the service makes it (a mutation is an operation of its own).
#[async_trait]
pub trait InstructionCalls: Send + Sync {
    async fn call(&self, method: &'static str, params: Value) -> Result<Value, CoreError>;
}

pub struct HarnessTextSetup<C> {
    instructions: C,
}

fn failed(message: impl Into<String>) -> PortError {
    PortError::Failed { capability: "setup".into(), message: message.into() }
}

fn refused(error: CoreError) -> PortError {
    match error {
        CoreError::DomainError { message: Some(message), .. } => failed(message.to_string()),
        other => failed(other.to_string()),
    }
}

/// `harnessText.<key>` as trimmed text; `None` when absent, not text or blank.
fn field<'a>(text: &'a Value, key: &str) -> Option<&'a str> {
    text.get(key).and_then(Value::as_str).map(mixdog_js::js_trim).filter(|value| !value.is_empty())
}

fn required<'a>(text: &'a Value, key: &str) -> Result<&'a str, PortError> {
    field(text, key).ok_or_else(|| failed(format!("harnessText.{key} is required")))
}

fn row(state: &Value) -> Value {
    let picked: Map<String, Value> = ROW_KEYS.iter().filter_map(|key| state.get(*key).map(|value| ((*key).to_owned(), value.clone()))).collect();
    Value::Object(picked)
}

impl<C: InstructionCalls> HarnessTextSetup<C> {
    pub fn new(instructions: C) -> Self {
        Self { instructions }
    }

    async fn call(&self, method: &'static str, params: Value) -> Result<Value, PortError> {
        self.instructions.call(method, params).await.map_err(refused)
    }

    /// Every listed text, and in `role` the built-in agents' own files the list leaves out (Mixy's `MIXY.md` among them).
    async fn list(&self, text: &Value) -> Result<Value, PortError> {
        let group = field(text, "group");
        let params = group.map_or_else(|| json!({}), |group| json!({ "group": group }));
        let listed = self.call("instructions/listInstructionFiles", params).await?;
        let mut rows: Vec<Value> = listed.as_array().map(|states| states.iter().map(row).collect()).unwrap_or_default();
        if group.is_none_or(|group| group == "role") {
            for (id, _, _) in BUILTIN_AGENT_FILES {
                rows.push(row(&self.call("instructions/getInstructionFile", json!({ "group": "role", "id": id })).await?));
            }
        }
        Ok(json!({ "texts": rows }))
    }

    async fn save(&self, text: &Value) -> Result<Value, PortError> {
        let (group, id) = (required(text, "group")?, required(text, "id")?);
        let expected = field(text, "expectedRevision")
            .ok_or_else(|| failed("harnessText.expectedRevision is required: read the text with read_harness_text and save against its revision"))?;
        let body = text.get("body").and_then(Value::as_str).ok_or_else(|| failed("harnessText.body is required"))?;
        let input = json!({ "group": group, "id": id, "body": body, "expectedRevision": expected });
        let saved = self.call("instructions/saveInstructionFile", json!({ "input": input })).await?;
        Ok(row(&saved))
    }
}

#[async_trait]
impl<C: InstructionCalls> SetupActions for HarnessTextSetup<C> {
    fn actions(&self) -> &'static [&'static str] {
        ACTIONS
    }

    async fn run(&self, call: &SetupCall<'_>) -> Result<Value, PortError> {
        let text = call.args.get("harnessText").cloned().unwrap_or_else(|| json!({}));
        match call.action {
            "list_harness_texts" => self.list(&text).await,
            "read_harness_text" => {
                let (group, id) = (required(&text, "group")?, required(&text, "id")?);
                self.call("instructions/getInstructionFile", json!({ "group": group, "id": id })).await
            }
            "save_harness_text" => self.save(&text).await,
            other => Err(PortError::Unavailable { capability: format!("setup.{other}"), message: format!("setup {other} is not a harness text action") }),
        }
    }
}
