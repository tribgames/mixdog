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

#[cfg(test)]
mod tests {
    use super::*;

    /// `positiveEnvInt`: `parseInt(value, 10)` when finite and positive, else the fallback.
    #[test]
    fn an_output_cap_reads_its_variable_as_parse_int_does() {
        let read = |value: Option<&str>| positive_env_int(value, 10 * 1024);
        assert_eq!(read(Some("512")), 512);
        assert_eq!(read(Some("  512bytes")), 512);
        assert_eq!(read(Some("+7")), 7);
        assert_eq!(read(Some("1e3")), 1);
        for fallback in [None, Some(""), Some("0"), Some("-5"), Some("abc"), Some("0x200")] {
            assert_eq!(read(fallback), 10 * 1024, "{fallback:?}");
        }
        assert_eq!(read(Some(&"9".repeat(400))), 10 * 1024, "Infinity is not finite");
    }
}
