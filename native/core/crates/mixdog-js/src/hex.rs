//! Hexadecimal text of bytes, as `Buffer#toString('hex')` writes it and `parseInt(digit, 16)` reads a digit.

/// Two lower-case hexadecimal digits per byte.
pub fn hex_encode(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from(DIGITS[usize::from(byte >> 4)]));
        out.push(char::from(DIGITS[usize::from(byte & 15)]));
    }
    out
}

/// The value of one ASCII hexadecimal digit of either case.
pub fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_are_written_as_two_lower_case_digits_each() {
        let cases: [(&[u8], &str); 5] =
            [(&[], ""), (&[0], "00"), (&[0x0f, 0xf0, 0xff], "0ff0ff"), (&[0xab, 0x01, 0x7f, 0x80], "ab017f80"), ("é".as_bytes(), "c3a9")];
        for (bytes, expected) in cases {
            assert_eq!(hex_encode(bytes), expected, "{bytes:?}");
        }
        let all: Vec<u8> = (0..=255).collect();
        let written = hex_encode(&all);
        assert_eq!(written.len(), 512);
        assert!(all.iter().all(|byte| written[usize::from(*byte) * 2..usize::from(*byte) * 2 + 2] == format!("{byte:02x}")));
    }

    #[test]
    fn a_digit_is_read_in_either_case_and_nothing_else_is_a_digit() {
        let cases = [
            (b'0', Some(0)),
            (b'9', Some(9)),
            (b'a', Some(10)),
            (b'f', Some(15)),
            (b'A', Some(10)),
            (b'F', Some(15)),
            (b'g', None),
            (b'G', None),
            (b' ', None),
            (b'-', None),
            (b'+', None),
            (0xc3, None),
            (0xff, None),
            (0, None),
        ];
        for (byte, expected) in cases {
            assert_eq!(hex_digit(byte), expected, "{byte:#x}");
        }
        for byte in 0..=255u8 {
            assert_eq!(hex_digit(byte), char::from(byte).to_digit(16).map(|digit| digit as u8), "{byte:#x}");
        }
    }
}
