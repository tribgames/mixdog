//! The bytes of one side of a change, and the rules that decide whether they are text.

use mixdog_core_api::turn_review::ReviewContent;

/// Text of one change side: `""` when absent, `None` for binary content (not UTF-8, or holding a
/// NUL byte) and for a side whose bytes were not captured. Node `decodeText` (fatal UTF-8, BOM
/// kept).
pub fn decode_text(content: &ReviewContent) -> Option<&str> {
    match content {
        ReviewContent::Absent => Some(""),
        ReviewContent::Bytes(bytes) | ReviewContent::Symlink(bytes) => {
            let text = std::str::from_utf8(bytes).ok()?;
            if text.contains('\0') { None } else { Some(text) }
        }
        ReviewContent::Omitted { .. } => None,
    }
}

/// True for bytes that get a binary patch instead of a text diff (not UTF-8, or holding a NUL
/// byte); an omitted side counts too, as in Node (its decode throws).
pub fn is_binary_change_content(content: &ReviewContent) -> bool {
    !matches!(content, ReviewContent::Absent) && decode_text(content).is_none()
}

pub fn is_omitted(content: &ReviewContent) -> bool {
    matches!(content, ReviewContent::Omitted { .. })
}

pub fn is_absent(content: &ReviewContent) -> bool {
    matches!(content, ReviewContent::Absent)
}

pub fn is_symlink(content: &ReviewContent) -> bool {
    matches!(content, ReviewContent::Symlink(_))
}

pub fn is_type_change(before: &ReviewContent, after: &ReviewContent) -> bool {
    matches!((before, after), (ReviewContent::Bytes(_), ReviewContent::Symlink(_)) | (ReviewContent::Symlink(_), ReviewContent::Bytes(_)))
}

/// User-facing explanation for an omitted side, keeping legacy wording for binary/oversized.
pub fn omitted_reason_text(reason: Option<&str>) -> String {
    match reason {
        None | Some("" | "binary" | "oversized") => "binary/large file content was not captured".to_owned(),
        Some("unreadable") => "file content could not be read".to_owned(),
        Some("symlink-unreadable") => "symlink target could not be read".to_owned(),
        Some("special-file") => "special file entry cannot be represented for undo".to_owned(),
        Some(other) => other.to_owned(),
    }
}

/// Whether an omitted side's reason denotes binary/oversized content (legacy `binary: true` flag).
pub fn omitted_is_binary_or_large(reason: Option<&str>) -> bool {
    matches!(reason, None | Some("" | "binary" | "oversized"))
}

/// The bytes a side holds; nothing for an absent or omitted one.
pub fn content_len(content: &ReviewContent) -> usize {
    match content {
        ReviewContent::Bytes(bytes) | ReviewContent::Symlink(bytes) => bytes.len(),
        _ => 0,
    }
}

/// `sameContent`: absent equals only absent, an omitted side equals nothing, bytes and symlinks
/// compare by both kind and value.
pub fn same_content(left: &ReviewContent, right: &ReviewContent) -> bool {
    match (left, right) {
        (ReviewContent::Absent, ReviewContent::Absent) => true,
        (ReviewContent::Bytes(a), ReviewContent::Bytes(b)) => a == b,
        (ReviewContent::Symlink(a), ReviewContent::Symlink(b)) => a == b,
        _ => false,
    }
}

/// `text.toString('utf8')`: invalid sequences become U+FFFD.
pub fn lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The bytes of a side for hashing (the line differ's cache key); `None` for absent/omitted.
pub fn raw_bytes(content: &ReviewContent) -> Option<&[u8]> {
    match content {
        ReviewContent::Bytes(bytes) | ReviewContent::Symlink(bytes) => Some(bytes),
        _ => None,
    }
}
