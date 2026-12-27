//! `src/tui/transcript-tool-failures.mjs`: which fully failed tool batches the transcript hides. A hook or approval denial
//! is user-actionable and stays visible; a batch that failed all over with nothing to read is hidden.

use std::sync::LazyLock;

use mixdog_js::{JsRegex, js_trim, to_number_of, value_to_string};
use mixdog_view_model::tool_primitives::parse_tool_args;
use serde_json::Value;

use crate::tool_cards::truthy;

/// The denial the orchestrator writes at the START of a result: `Error: tool "<name>" denied by hook[: ...]`, or
/// `Error: tool "<name>" was not approved: <reason>` when a person said no. Matching the phrase anywhere would hide
/// ordinary results that merely contain it.
static HOOK_DENIAL: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r#"^Error:\s*tool\s*"[^"]*"\s*(?:denied by hook|was not approved)\b"#, "im"));
/// The not-approved denial's instruction to the model, not shown to the user.
static NOT_APPROVED_INSTRUCTION: LazyLock<JsRegex> = LazyLock::new(|| {
    JsRegex::new_static(
        r"\s*Do not retry it or reach the same result another way(?: unless the user asks for it again after this refusal)?; report it\.\s*$",
        "",
    )
});
static APPROVAL_UNAVAILABLE: LazyLock<JsRegex> =
    LazyLock::new(|| JsRegex::new_static(r"denied by hook:\s*approval required but no approval UI is available", "i"));
static ERROR_PREFIX: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r#"^Error:\s*tool\s*"[^"]*"\s*"#, "i"));
static TERMINAL_STATUS: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^(failed|error|timeout|cancelled|canceled|killed)$", ""));

/// `Math.max` and `Math.min`: a NaN stays NaN.
fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() { f64::NAN } else { a.max(b) }
}

fn js_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() { f64::NAN } else { a.min(b) }
}

fn is_tool(item: &Value) -> bool {
    item.get("kind").and_then(Value::as_str) == Some("tool")
}

/// `toolItemResultText(item)`: the result and the raw result when it differs, joined and trimmed.
pub fn tool_item_result_text(item: &Value) -> String {
    let present = |key: &str| item.get(key).filter(|value| !value.is_null());
    let mut chunks: Vec<String> = Vec::new();
    let result = present("result");
    if let Some(result) = result {
        chunks.push(value_to_string(result));
    }
    if let Some(raw) = present("rawResult")
        && Some(raw) != result
    {
        chunks.push(value_to_string(raw));
    }
    js_trim(&chunks.join("\n")).to_owned()
}

fn is_hook_approval_denial_result(text: &str) -> bool {
    let value = js_trim(text);
    !value.is_empty() && (HOOK_DENIAL.is_match(value) || APPROVAL_UNAVAILABLE.is_match(value))
}

/// `isHookApprovalDenialToolItem(item)`: a genuine denial is always an ERROR result, so a successful result whose body only
/// contains the phrase (a read of the hook source) is not one.
pub fn is_hook_approval_denial_tool_item(item: &Value) -> bool {
    is_tool(item) && truthy(item.get("isError")) && is_hook_approval_denial_result(&tool_item_result_text(item))
}

/// `formatHookDenialDetail(text)`: the denial without the orchestrator's `Error: tool "name"` prefix and its instruction to
/// the model, for a compact line.
pub fn format_hook_denial_detail(text: &str) -> String {
    let raw = js_trim(text);
    if raw.is_empty() {
        return String::new();
    }
    let without_prefix = match ERROR_PREFIX.find(raw) {
        Some(range) => &raw[range.end..],
        None => raw,
    };
    let without_instruction = match NOT_APPROVED_INSTRUCTION.find(without_prefix) {
        Some(range) => &without_prefix[..range.start],
        None => without_prefix,
    };
    let stripped = js_trim(without_instruction);
    if stripped.is_empty() { raw.to_owned() } else { stripped.to_owned() }
}

/// `isFullyFailedToolBatch(item)`: every call of the batch finished and every one failed. A task call whose status is
/// terminal reports the task, not a failed call.
pub fn is_fully_failed_tool_batch(item: &Value) -> bool {
    if !is_tool(item) {
        return false;
    }
    let args = parse_tool_args(item.get("args").unwrap_or(&Value::Null));
    let has_task_id = truthy(args.get("task_id")) || truthy(args.get("taskId"));
    let status_value = args.get("status");
    let status = if truthy(status_value) { value_to_string(status_value.unwrap_or(&Value::Null)) } else { String::new() };
    if has_task_id && TERMINAL_STATUS.is_match(&mixdog_js::js_to_lowercase(&status)) {
        return false;
    }
    let number_or_one = |value: Option<&Value>| if truthy(value) { to_number_of(value) } else { 1.0 };
    let count = js_max(1.0, number_or_one(item.get("count")));
    let completed = item.get("completedCount");
    let completed_number = if truthy(completed) {
        to_number_of(completed)
    } else if item.get("result").is_none_or(Value::is_null) {
        0.0
    } else {
        count
    };
    let done = js_max(0.0, js_min(count, completed_number));
    let explicit = to_number_of(item.get("errorCount"));
    let mut failed = if truthy(item.get("isError")) { count } else { 0.0 };
    if explicit.is_finite() {
        failed = js_max(0.0, js_min(count, explicit.floor()));
    }
    done >= count && failed >= count
}

/// `shouldSuppressFullyFailedToolItem(item)`: hides an all-failed internal tool card, except a hook or approval denial and
/// one whose result body the user can expand and inspect.
pub fn should_suppress_fully_failed_tool_item(item: &Value) -> bool {
    is_fully_failed_tool_batch(item) && !is_hook_approval_denial_tool_item(item) && tool_item_result_text(item).is_empty()
}
