//! `shared/values.mjs`.

use mixdog_js::{js_trim, js_words, json_parse, json_stringify, slice_utf16, to_number_of, value_to_string};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

/// `plainObject`: a non-null object that is not an array.
pub fn plain_object(value: &Value) -> bool {
    value.is_object()
}

pub use mixdog_js::truthy;

/// `clone`: `JSON.parse(JSON.stringify(value))`, so a number comes back as V8 prints it, and an object lists its
/// integer-like keys first. Null stays null.
pub fn clone(value: &Value) -> Value {
    if value.is_null() {
        return Value::Null;
    }
    json_parse(&json_stringify(value)).expect("JSON.stringify output parses")
}

/// `stableValue`: every object's keys in the order `Array.prototype.sort` gives them (UTF-16 code units).
pub fn stable_value(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(stable_value).collect()),
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            let mut sorted = Map::new();
            for key in keys {
                sorted.insert(key.clone(), stable_value(&map[key]));
            }
            Value::Object(sorted)
        }
        other => other.clone(),
    }
}

/// `sha256(value)` as lower-case hex.
pub fn sha256(value: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(value.as_ref()))
}

/// `clamp(value, minimum, maximum)` for a number: `Math.min(maximum, Math.max(minimum, Number(value) || 0))`.
pub fn clamp(value: f64, minimum: f64, maximum: f64) -> f64 {
    let number = if value.is_nan() || value == 0.0 { 0.0 } else { value };
    mixdog_js::math::min(maximum, mixdog_js::math::max(minimum, number))
}

/// [`clamp`] of a value that may be absent or of any type (`Number(value)`).
pub fn clamp_of(value: Option<&Value>, minimum: f64, maximum: f64) -> f64 {
    clamp(to_number_of(value), minimum, maximum)
}

/// `compact(value, maximum)` for a text: trimmed, every white-space run one space, cut to `maximum` UTF-16 units.
pub fn compact(value: &str, maximum: usize) -> String {
    let words: Vec<&str> = js_words(js_trim(value)).collect();
    slice_utf16(&words.join(" "), maximum)
}

/// [`compact`] of a value of any type: `String(value || '')`.
pub fn compact_value(value: &Value, maximum: usize) -> String {
    if truthy(value) { compact(&value_to_string(value), maximum) } else { String::new() }
}
