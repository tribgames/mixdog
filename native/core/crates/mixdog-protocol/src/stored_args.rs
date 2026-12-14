use sha2::Digest;
use sha2::Sha256;

use crate::JsonValue;

const LIMIT: usize = 10_000;
const PREVIEW_HEAD: usize = 360;
const PREVIEW_TAIL: usize = 160;
const MAX_DEPTH: usize = 6;

pub fn is_long_key(key: &str) -> bool {
    key.eq_ignore_ascii_case("command") || key.eq_ignore_ascii_case("script")
}

fn head_units(value: &str, units: usize) -> &str {
    let mut used = 0;
    for (at, ch) in value.char_indices() {
        used += ch.len_utf16();
        if used > units {
            return &value[..at];
        }
    }
    value
}

fn tail_units(value: &str, units: usize) -> &str {
    let mut used = 0;
    for (at, ch) in value.char_indices().rev() {
        used += ch.len_utf16();
        if used > units {
            return &value[at + ch.len_utf8()..];
        }
    }
    value
}

fn compact_string(value: &str, key: &str) -> String {
    let length = value.encode_utf16().count();
    if !is_long_key(key) || length <= LIMIT {
        return value.to_owned();
    }
    let digest = Sha256::digest(value.as_bytes());
    let hash: String = digest.iter().take(8).map(|byte| format!("{byte:02x}")).collect();
    let head = head_units(value, PREVIEW_HEAD).replace("\r\n", "\n");
    let tail = tail_units(value, PREVIEW_TAIL).replace("\r\n", "\n");
    format!("[mixdog compacted {key}: {length} chars, sha256:{hash}; do not copy]\n{head}\n... [middle omitted from stored tool-call args] ...\n{tail}")
}

fn compact_value(value: &JsonValue, key: &str, depth: usize) -> JsonValue {
    match value {
        JsonValue::String(text) => JsonValue::String(compact_string(text, key)),
        JsonValue::Array(items) if depth >= MAX_DEPTH => JsonValue::String(format!("[{} items]", items.len())),
        JsonValue::Object(_) if depth >= MAX_DEPTH => JsonValue::String("{...}".to_owned()),
        JsonValue::Array(items) => JsonValue::Array(items.iter().map(|item| compact_value(item, key, depth + 1)).collect()),
        JsonValue::Object(map) => JsonValue::Object(map.iter().map(|(k, v)| (k.clone(), compact_value(v, k, depth + 1))).collect()),
        other => other.clone(),
    }
}

pub fn for_history(value: &JsonValue) -> JsonValue {
    compact_value(value, "", 0)
}
