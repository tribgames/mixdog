//! Snapshots as Node's `snapshot-store.mjs` persists them: one JSON object per session keyed by path, and the sweep that
//! drops forgotten paths from every persisted session.

use super::*;

pub(super) fn json_escaped_inner(value: &str) -> String {
    let encoded = serde_json::to_string(value).expect("string serializes to JSON");
    encoded[1..encoded.len() - 1].to_owned()
}

#[cfg(windows)]
fn contains_ascii_ci(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.len() > haystack.len() {
        return false;
    }
    let first_lo = needle[0].to_ascii_lowercase();
    let first_hi = needle[0].to_ascii_uppercase();
    let end = haystack.len() - needle.len();
    for i in 0..=end {
        let b = haystack[i];
        if (b == first_lo || b == first_hi) && haystack[i..i + needle.len()].eq_ignore_ascii_case(needle) {
            return true;
        }
    }
    false
}

/// Fast raw-text pre-check before JSON deserialization: returns `false` only when it is impossible
/// for any JSON object key in `text` to match any canonical path in `escaped_paths`.
pub(super) fn may_contain_any_path(text: &str, escaped_paths: &[String]) -> bool {
    if !text.is_ascii() || text.contains("\\u") || text.contains("\\/") {
        return true;
    }
    #[cfg(windows)]
    {
        escaped_paths.iter().any(|needle| needle.is_ascii() && contains_ascii_ci(text.as_bytes(), needle.as_bytes()))
    }
    #[cfg(not(windows))]
    {
        escaped_paths.iter().any(|needle| text.contains(needle.as_str()))
    }
}

pub(super) fn sweep_persisted_paths(store: &dyn SnapshotPersist, paths: &[String]) {
    if paths.is_empty() {
        return;
    }
    let escaped: Vec<String> = paths.iter().map(|p| json_escaped_inner(p)).collect();
    for scope in store.scopes() {
        let Some(text) = store.load(&scope) else { continue };
        if !may_contain_any_path(&text, &escaped) {
            continue;
        }
        let Ok(JsonValue::Object(mut obj)) = serde_json::from_str::<JsonValue>(&text) else { continue };
        // A file persisted by an earlier build holds the key as it was spelled.
        let rows = obj.len();
        obj.retain(|key, _| {
            let canonical = canonical_key(key);
            !paths.iter().any(|target| target == &canonical)
        });
        if obj.len() == rows {
            continue;
        }
        if obj.is_empty() {
            store.save(&scope, None);
        } else if let Ok(json) = serde_json::to_string(&JsonValue::Object(obj)) {
            store.save(&scope, Some(&json));
        }
    }
}

/// A JS number: whole values print without a fraction, as `JSON.stringify` does.
fn number(v: f64) -> JsonValue {
    if v.fract() == 0.0 && v.abs() < 9.007_199_254_740_992e15 { JsonValue::from(v as i64) } else { JsonValue::from(v) }
}

fn range_to_json(r: &LineRange) -> JsonValue {
    serde_json::json!({
        "startLine": r.start,
        "endLine": r.end.map_or_else(|| JsonValue::String(INFINITY_SENTINEL.to_owned()), JsonValue::from),
    })
}

pub(super) fn files_to_json(files: &[(String, Snapshot)]) -> Option<String> {
    if files.is_empty() {
        return None;
    }
    let mut obj = serde_json::Map::new();
    for (path, s) in files {
        let mut o = s.extra.clone();
        o.insert("mtimeMs".into(), number(s.version.mtime_ms));
        o.insert("size".into(), JsonValue::from(s.version.size));
        if let Some(v) = s.version.ctime_ms {
            o.insert("ctimeMs".into(), number(v));
        }
        if let Some(v) = s.version.ino {
            o.insert("ino".into(), number(v));
        }
        if let Some(v) = s.version.dev {
            o.insert("dev".into(), number(v));
        }
        o.insert("ranges".into(), JsonValue::Array(s.ranges.iter().map(range_to_json).collect()));
        o.insert("source".into(), JsonValue::String(s.source.clone()));
        if let Some(v) = s.body_delivered {
            o.insert("bodyDelivered".into(), JsonValue::Bool(v));
        }
        if let Some(v) = &s.content_hash {
            o.insert("contentHash".into(), JsonValue::String(v.clone()));
        }
        o.insert("grepOnly".into(), JsonValue::Bool(s.grep_only));
        if let Some(v) = s.file_line_count {
            o.insert("fileLineCount".into(), JsonValue::from(v));
        }
        obj.insert(path.clone(), JsonValue::Object(o));
    }
    serde_json::to_string(&JsonValue::Object(obj)).ok()
}

/// `MAX_RANGES_PER_ENTRY` (`snapshot-store.mjs`).
pub(super) const MAX_RANGES_PER_ENTRY: usize = 4096;

/// `isValidPersistedSnapshotEntry`: an entry that is not shaped as the store writes it is dropped whole, so the file is read again
/// before it is edited. The identity fields may be missing (the entry then never takes the stat fast path) but not malformed.
fn persisted_entry_is_valid(o: &serde_json::Map<String, JsonValue>) -> bool {
    let finite = |v: &JsonValue| v.as_f64().is_some_and(f64::is_finite);
    if !o.get("mtimeMs").is_some_and(finite) || !o.get("size").is_some_and(|v| finite(v) && v.as_f64().is_some_and(|n| n >= 0.0)) {
        return false;
    }
    if ["ctimeMs", "ino", "dev"].iter().any(|field| o.get(*field).is_some_and(|v| !finite(v))) {
        return false;
    }
    let hash_ok = match o.get("contentHash") {
        None | Some(JsonValue::Null) => true,
        Some(JsonValue::String(hash)) => (1..=128).contains(&hash.len()) && hash.bytes().all(|b| b.is_ascii_hexdigit()),
        Some(_) => false,
    };
    let list_ok = |field: &str| match o.get(field) {
        None => true,
        Some(JsonValue::Array(rows)) => rows.len() <= MAX_RANGES_PER_ENTRY,
        Some(_) => false,
    };
    let range_hash_ok = matches!(o.get("rangeHash"), None | Some(JsonValue::Null | JsonValue::String(_)));
    let grep_only_ok = matches!(o.get("grepOnly"), None | Some(JsonValue::Bool(_)));
    hash_ok && list_ok("ranges") && list_ok("rangeHashes") && range_hash_ok && grep_only_ok
}

pub(super) fn files_from_json(text: &str) -> Vec<(String, Snapshot)> {
    let Ok(JsonValue::Object(obj)) = serde_json::from_str::<JsonValue>(text) else { return Vec::new() };
    let mut out = Vec::new();
    for (path, entry) in obj {
        // `loadScopeFromDisk`: a row with no path is dropped.
        if path.is_empty() {
            continue;
        }
        let JsonValue::Object(mut o) = entry else { continue };
        if !persisted_entry_is_valid(&o) {
            continue;
        }
        let (Some(mtime_ms), Some(size)) = (o.shift_remove("mtimeMs").and_then(|v| v.as_f64()), o.shift_remove("size").and_then(|v| v.as_u64())) else {
            continue;
        };
        let ranges = match o.shift_remove("ranges") {
            Some(JsonValue::Array(rows)) => rows
                .iter()
                .filter_map(|r| {
                    let start = r.get("startLine")?.as_u64()?;
                    let end = match r.get("endLine")? {
                        JsonValue::String(s) if s == INFINITY_SENTINEL => None,
                        other => Some(other.as_u64()?),
                    };
                    Some(LineRange { start, end })
                })
                .collect(),
            _ => Vec::new(),
        };
        let version = FileVersion {
            mtime_ms,
            size,
            ctime_ms: o.shift_remove("ctimeMs").and_then(|v| v.as_f64()),
            ino: o.shift_remove("ino").and_then(|v| v.as_f64()),
            dev: o.shift_remove("dev").and_then(|v| v.as_f64()),
        };
        let source = o.shift_remove("source").and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default();
        let body_delivered = o.shift_remove("bodyDelivered").and_then(|v| v.as_bool());
        let content_hash = o.shift_remove("contentHash").and_then(|v| v.as_str().map(str::to_owned));
        let grep_only = o.shift_remove("grepOnly").and_then(|v| v.as_bool()).unwrap_or(false);
        let file_line_count = o.shift_remove("fileLineCount").and_then(|v| v.as_u64());
        // A key is canonical from the moment it enters the state, whichever build wrote the file; two spellings of one
        // file keep the later row.
        let path = canonical_key(&path);
        out.retain(|(known, _): &(String, Snapshot)| *known != path);
        out.push((path, Snapshot { version, ranges, source, body_delivered, content_hash, grep_only, file_line_count, extra: o }));
    }
    out
}
