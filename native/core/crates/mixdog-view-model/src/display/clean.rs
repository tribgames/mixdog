//! `runtime/shared/clean.mjs`: the input normalizers every surface shares.

use mixdog_js::js_trim;
use mixdog_js::js_words;
use mixdog_js::value_to_string;
use serde_json::Value;

/// `clean(value)`: any value as a trimmed string; `null` and `undefined` (`None`) are empty.
pub fn clean(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(value) => js_trim(&value_to_string(value)).to_owned(),
    }
}

/// `cleanString(value)`: only a string counts (trimmed); anything else is empty.
pub fn clean_string(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => js_trim(text).to_owned(),
        _ => String::new(),
    }
}

/// `oneLine(value)`: every whitespace run (newlines included) collapsed into one space, trimmed.
pub fn one_line(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(value) => js_words(&value_to_string(value)).collect::<Vec<_>>().join(" "),
    }
}
