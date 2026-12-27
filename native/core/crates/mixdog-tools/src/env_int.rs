//! The numeric settings read from environment variables (output caps and the like), read as Node's `positiveEnvInt` reads them.

/// `positiveEnvInt`: `parseInt(value, 10)` when it is finite and above 0, else `fallback`. `parseInt` reads the leading
/// (optionally signed) digits after leading white space; a value past the double range is Infinity, not finite.
pub fn positive_env_int(value: Option<&str>, fallback: usize) -> usize {
    let Some(value) = value else { return fallback };
    let text = mixdog_js::js_trim_start(value);
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
    let number: f64 = match digits[..end].parse() {
        Ok(number) => number,
        Err(_) => return fallback,
    };
    if negative || !number.is_finite() || number <= 0.0 {
        return fallback;
    }
    // `Buffer.byteLength(text) <= max` for any text a usize can measure.
    if number >= usize::MAX as f64 { usize::MAX } else { number as usize }
}
