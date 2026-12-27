//! The kind a thinking block's signature names in its cleartext header: base64 protobuf, the envelope in field 2, its header
//! in field 1, the kind in the header's field 8.

use base64::Engine as _;
use base64::alphabet;
use base64::engine::DecodePaddingMode;
use base64::engine::GeneralPurpose;
use base64::engine::GeneralPurposeConfig;

const BASE64: GeneralPurpose = GeneralPurpose::new(&alphabet::STANDARD, GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent));

const ENVELOPE: u64 = 2;
const HEADER: u64 = 1;
const KIND: u64 = 8;

fn varint(message: &mut &[u8]) -> Option<u64> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let (byte, rest) = message.split_first()?;
        *message = rest;
        let bits = u64::from(byte & 0x7f);
        if shift == 63 && bits > 1 {
            return None;
        }
        value |= bits << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

/// The bytes of the length-delimited field `wanted`; `None` when `message` has none or is malformed up to it.
fn field(mut message: &[u8], wanted: u64) -> Option<&[u8]> {
    while !message.is_empty() {
        let tag = varint(&mut message)?;
        match tag & 7 {
            0 => {
                varint(&mut message)?;
            }
            1 => message = message.get(8..)?,
            2 => {
                let len = usize::try_from(varint(&mut message)?).ok()?;
                let value = message.get(..len)?;
                if tag >> 3 == wanted {
                    return Some(value);
                }
                message = &message[len..];
            }
            5 => message = message.get(4..)?,
            _ => return None,
        }
    }
    None
}

/// Whether the block signed so is a note the model wrote to the user, not its reasoning; `None` when the signature names no
/// kind: none, one cut short, or one of another form.
pub(super) fn narrates(signature: &str) -> Option<bool> {
    let bytes = BASE64.decode(signature).ok()?;
    let kind = field(field(field(&bytes, ENVELOPE)?, HEADER)?, KIND)?;
    Some(kind == b"narration")
}

/// A signature whose header names `kind`, followed by `sealed` bytes of the envelope.
#[cfg(test)]
pub(super) fn signed(kind: &str, sealed: usize) -> String {
    fn delimited(field: u8, bytes: &[u8]) -> Vec<u8> {
        let mut out = vec![(field << 3) | 2];
        let mut len = bytes.len();
        while len >= 0x80 {
            out.push((len & 0x7f) as u8 | 0x80);
            len >>= 7;
        }
        out.push(len as u8);
        out.extend_from_slice(bytes);
        out
    }
    let header = [&[0x08, 0x01][..], &delimited(6, b"claude-x"), &delimited(8, kind.as_bytes())].concat();
    let envelope = [delimited(1, &header), delimited(5, &vec![7; sealed])].concat();
    BASE64.encode([&[0x08, 0x02][..], &delimited(2, &envelope)].concat())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_signature_names_its_blocks_kind() {
        assert_eq!(narrates(&signed("narration", 20_000)), Some(true), "of any length");
        for kind in ["thinking", "narrations", "Narration", "narratio", ""] {
            assert_eq!(narrates(&signed(kind, 32)), Some(false), "{kind:?}");
        }
    }

    #[test]
    fn a_signature_that_cannot_be_read_names_no_kind() {
        let whole = signed("narration", 300);
        for cut in 0..whole.trim_end_matches('=').len() {
            assert_eq!(narrates(&whole[..cut]), None, "cut at {cut}");
        }
        let encoded = |bytes: &[u8]| BASE64.encode(bytes);
        for malformed in [
            "sig-1".to_owned(),
            "서명".to_owned(),
            encoded(&[0xff; 32]),
            encoded(&[0x12, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01]),
            encoded(&[0x13, 0x00]),
            encoded(&[0x11, 0x00]),
            encoded(&[0x15, 0x00]),
            encoded(b"narration"),
        ] {
            assert_eq!(narrates(&malformed), None, "{malformed}");
        }
        for byte in 0..=u8::MAX {
            let _ = narrates(&encoded(&[byte, 0x80, byte, 0x7f, byte]));
        }
    }
}
