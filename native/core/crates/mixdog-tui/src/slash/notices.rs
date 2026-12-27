//! The notice texts and small value helpers the commands share (`app-format.mjs`'s `workflowDisplayName`,
//! `workflowSwitchNotice`, `modelSwitchNotice`, `outputStyleNotice` of `route-pickers/output-style-picker.mjs`, `themeNotice`
//! of `theme-effort-pickers.mjs`, `projectNameFromPath` of `session/labels.mjs`).

use mixdog_js::{js_trim, value_to_string};
use serde_json::Value;

pub use mixdog_js::truthy;

/// `a || b || ...` over the members `keys` of `value`, as the text of the first truthy one.
pub fn first_truthy_text(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().filter_map(|key| value.get(*key)).find(|member| truthy(member)).map(value_text)
}

/// `String(value)` of a value that may be absent: `Null` is the empty text here only where the caller means "absent".
pub fn value_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => value_to_string(other),
    }
}

/// `workflowDisplayName(workflow)`: the trimmed name or id, else `Default`.
pub fn workflow_display_name(workflow: &Value) -> String {
    let text = first_truthy_text(workflow, &["name", "id"]).unwrap_or_default();
    let text = js_trim(&text);
    if text.is_empty() { "Default".to_owned() } else { text.to_owned() }
}

/// `workflowSwitchNotice(workflow)`.
pub fn workflow_switch_notice(_workflow: &Value) -> String {
    "Workflow saved \u{b7} new sessions".to_owned()
}

/// `modelSwitchNotice()`.
pub fn model_switch_notice() -> String {
    "Model saved \u{b7} new sessions".to_owned()
}

/// `outputStyleNotice(result)`.
pub fn output_style_notice(result: &Value) -> String {
    let current = result.get("current").cloned().unwrap_or(Value::Null);
    let label = first_truthy_text(&current, &["label", "id"]).or_else(|| first_truthy_text(result, &["configured"])).unwrap_or_else(|| "Default".to_owned());
    if result.get("appliedToCurrentSession") == Some(&Value::Bool(false)) {
        format!("Output style set to {label}. Use /clear to apply to this chat.")
    } else {
        format!("Output style set to {label}.")
    }
}

/// `themeNotice(applied)`.
pub fn theme_notice(applied: &Value) -> String {
    format!("Theme set to {}", first_truthy_text(applied, &["label", "id"]).unwrap_or_else(|| "default".to_owned()))
}

/// `projectNameFromPath(value)`: the last path segment, `(current)` for none.
pub fn project_name_from_path(value: &str) -> String {
    let text = value.trim_end_matches(['\\', '/']);
    let last = text.rsplit(['\\', '/']).next().unwrap_or("");
    if !last.is_empty() {
        last.to_owned()
    } else if !text.is_empty() {
        text.to_owned()
    } else {
        "(current)".to_owned()
    }
}
