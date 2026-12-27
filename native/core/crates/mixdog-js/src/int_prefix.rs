//! The leading integer of a text, as `parseInt(text, 10)` reads it.

use crate::text::js_trim_start;

/// `parseInt(text, 10)` as an integer: leading white space, an optional sign, then the ASCII digits up to the first other
/// character. `None` for no digits (`NaN`) and for a run of digits past `i64`.
pub fn parse_int_prefix(text: &str) -> Option<i64> {
    let trimmed = js_trim_start(text);
    let (sign, digits) = match trimmed.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, trimmed.strip_prefix('+').unwrap_or(trimmed)),
    };
    digits[..leading_digits(digits)].parse::<i64>().ok().map(|n| sign * n)
}

/// The length of the run of ASCII digits `text` starts with.
pub fn leading_digits(text: &str) -> usize {
    text.bytes().take_while(u8::is_ascii_digit).count()
}
