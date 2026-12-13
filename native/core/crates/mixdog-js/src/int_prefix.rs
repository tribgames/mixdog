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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_leading_integer_is_read_as_parse_int_reads_it() {
        let cases = [
            ("", None),
            ("   ", None),
            ("42", Some(42)),
            ("  42abc", Some(42)),
            ("\u{feff}\u{3000}7", Some(7)),
            ("\u{85}7", None),
            ("+5", Some(5)),
            ("-5", Some(-5)),
            ("-0", Some(0)),
            ("007", Some(7)),
            ("+-5", None),
            ("--5", None),
            ("- 5", None),
            ("+", None),
            ("12.5", Some(12)),
            ("0x1A", Some(0)),
            ("1e3", Some(1)),
            ("\u{663}", None),
            ("9223372036854775807", Some(i64::MAX)),
            ("-9223372036854775807", Some(-i64::MAX)),
            ("9223372036854775808", None),
            ("-9223372036854775808", None),
        ];
        for (text, expected) in cases {
            assert_eq!(parse_int_prefix(text), expected, "{text:?}");
        }
    }

    #[test]
    fn only_ascii_digits_count_toward_the_leading_run() {
        let cases = [("", 0), ("abc", 0), (" 1", 0), ("123abc", 3), ("12\u{e9}", 2), ("\u{661}\u{662}", 0), ("-1", 0), ("0009", 4)];
        for (text, expected) in cases {
            assert_eq!(leading_digits(text), expected, "{text:?}");
        }
    }
}
