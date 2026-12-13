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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn values_are_truthy_as_javascript_reads_them() {
        let cases = [
            (json!(null), false),
            (json!(false), false),
            (json!(true), true),
            (json!(0), false),
            (json!(-0.0), false),
            (json!(0.0), false),
            (json!(1), true),
            (json!(-1), true),
            (json!(0.5), true),
            (json!(1e-300), true),
            (json!(f64::MAX), true),
            (json!(u64::MAX), true),
            (json!(i64::MIN), true),
            (json!(""), false),
            (json!(" "), true),
            (json!("0"), true),
            (json!("false"), true),
            (json!("\u{feff}"), true),
            (json!("é"), true),
            (json!([]), true),
            (json!([0]), true),
            (json!({}), true),
        ];
        for (value, expected) in cases {
            assert_eq!(truthy(&value), expected, "{value}");
            assert_eq!(truthy_opt(Some(&value)), expected, "{value}");
        }
        assert!(!truthy_opt(None));
    }

    #[test]
    fn numbers_are_truthy_unless_zero_or_nan() {
        let cases = [
            (0.0, false),
            (-0.0, false),
            (f64::NAN, false),
            (1.0, true),
            (-1.0, true),
            (f64::MIN_POSITIVE, true),
            (f64::INFINITY, true),
            (f64::NEG_INFINITY, true),
        ];
        for (number, expected) in cases {
            assert_eq!(truthy_number(number), expected, "{number}");
        }
    }

    #[test]
    fn an_env_flag_flips_its_fallback_only_for_the_documented_words() {
        let cases = [
            (None, None),
            (Some(""), None),
            (Some("   "), None),
            (Some("1"), Some(true)),
            (Some("true"), Some(true)),
            (Some(" TRUE "), Some(true)),
            (Some("Yes"), Some(true)),
            (Some("on"), Some(true)),
            (Some("\u{feff}on\u{3000}"), Some(true)),
            (Some("\t0\n"), Some(false)),
            (Some("FALSE"), Some(false)),
            (Some("off"), Some(false)),
            (Some("No"), Some(false)),
            (Some("2"), None),
            (Some("-1"), None),
            (Some("enabled"), None),
            (Some("tru"), None),
            (Some("on\u{85}"), None),
            (Some("ön"), None),
        ];
        for (raw, flips) in cases {
            for fallback in [false, true] {
                assert_eq!(env_flag(raw, fallback), flips.unwrap_or(fallback), "{raw:?} {fallback}");
            }
        }
    }
}
