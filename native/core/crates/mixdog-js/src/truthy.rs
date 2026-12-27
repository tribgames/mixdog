//! JavaScript truthiness: of a JSON value, of a number, and of an environment flag's text.

use serde_json::Value;

use crate::text::js_trim;

/// `!!value`: `null`, `false`, `0` and `""` are false, every other value is true.
pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(truthy_number),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// `!!value` of a value that may be missing (`undefined`).
pub fn truthy_opt(value: Option<&Value>) -> bool {
    value.is_some_and(truthy)
}

/// `!!number`: false for `0`, `-0` and `NaN`.
pub fn truthy_number(number: f64) -> bool {
    number != 0.0 && !number.is_nan()
}

/// `envFlag(raw, fallback)`: the trimmed, lower-cased text `1`/`true`/`yes`/`on` is true and `0`/`false`/`off`/`no`
/// false; a missing, empty or unrecognised value keeps `fallback`.
pub fn env_flag(raw: Option<&str>, fallback: bool) -> bool {
    let Some(raw) = raw else { return fallback };
    match js_trim(raw).to_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => true,
        "0" | "false" | "off" | "no" => false,
        _ => fallback,
    }
}
