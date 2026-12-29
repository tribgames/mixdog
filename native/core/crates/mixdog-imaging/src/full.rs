//! The mark of a picture prepared as large as its model reads one. A stored picture without it is sent as pictures were before
//! there were such: fitted into the box every model takes. The mark is in the bytes, so it holds for as long as they do, and
//! no picture sent before can carry it. PNG (a text chunk behind the header) and JPEG (a comment behind the application
//! segments) take one.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

const PNG: [u8; 23] = *b"\0\0\0\x0btEXtmixdog\0full\xeapHx";
const JPEG: [u8; 15] = *b"\xff\xfe\0\x0dmixdog:full";

/// What the mark adds to the token estimate of a picture at most (32 characters of base64): one yet to be marked leaves room for it.
pub(crate) const MARK_TOKENS: u64 = 4;

/// Where the mark of these bytes stands or belongs.
fn place(bytes: &[u8]) -> Option<(usize, &'static [u8])> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") && bytes.len() > 33 {
        return Some((33, &PNG));
    }
    if !bytes.starts_with(&[0xff, 0xd8]) {
        return None;
    }
    let mut at = 2;
    while let Some(&[0xff, 0xe0..=0xef, high, low]) = bytes.get(at..at + 4) {
        at += 2 + usize::from(u16::from_be_bytes([high, low]));
    }
    (at < bytes.len()).then_some((at, &JPEG))
}

pub fn is_full(bytes: &[u8]) -> bool {
    place(bytes).is_some_and(|(at, mark)| bytes[at..].starts_with(mark))
}

/// [`is_full`] of a picture in base64, by its head alone.
pub fn is_full_base64(data: &str) -> bool {
    const HEAD: usize = 256 * 1024;
    STANDARD.decode(&data.as_bytes()[..data.len().min(HEAD)]).is_ok_and(|head| is_full(&head))
}

/// The picture with the mark; `None` for a format that takes none.
pub fn mark_full(mut bytes: Vec<u8>) -> Option<Vec<u8>> {
    let (at, mark) = place(&bytes)?;
    if !bytes[at..].starts_with(mark) {
        bytes.splice(at..at, mark.iter().copied());
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Format, Raster, ResizeOptions, encode::encode_in_format};

    #[test]
    fn a_marked_picture_decodes_as_before_and_a_resize_into_its_own_box_leaves_it() {
        let raster = Raster { width: 2000, height: 1200, has_alpha: false, data: vec![90; 2000 * 1200 * 3] };
        for format in [Format::Png, Format::Jpeg] {
            let plain = encode_in_format(&raster, format).unwrap();
            let marked = mark_full(plain.clone()).expect("takes a mark");
            assert!(is_full(&marked) && !is_full(&plain));
            assert!(is_full_base64(&STANDARD.encode(&marked)) && !is_full_base64(&STANDARD.encode(&plain)));
            assert_eq!(mark_full(marked.clone()), Some(marked.clone()));
            assert_eq!(crate::decode(&marked, u64::MAX).unwrap().raster.data, crate::decode(&plain, u64::MAX).unwrap().raster.data);
            let fit = |profile| crate::resize_image_buffer(&marked, "png", ResizeOptions { profile, ..ResizeOptions::default() }).unwrap().unwrap();
            assert_eq!(fit(crate::Profile::ClaudeHigh).data, marked);
            assert!(!is_full(&fit(crate::Profile::Anthropic).data));
        }
        assert_eq!(mark_full(b"GIF89a".to_vec()), None);
    }
}
