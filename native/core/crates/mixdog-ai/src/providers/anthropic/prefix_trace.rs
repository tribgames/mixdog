use std::sync::Mutex;
use std::sync::PoisonError;

use serde_json::Map;
use serde_json::Value;
use serde_json::json;
use sha2::Digest;
use sha2::Sha256;

const HASH_CHARS: usize = 12;
const MAX_SESSIONS: usize = 256;

/// One request's fingerprint. `chain` (the hash after every message) is kept in memory only.
#[derive(Clone, Debug, PartialEq)]
pub struct Fingerprint {
    tools: String,
    tool_choice: Option<String>,
    system: Vec<String>,
    params: Option<String>,
    markers: Vec<String>,
    message_marks: Option<Vec<(u64, String)>>,
    chain: Option<Vec<String>>,
}

struct Entry {
    previous: Option<Fingerprint>,
    current: Fingerprint,
}

/// Sessions in insertion order, the oldest first (`bySession`, a `Map` whose first key is evicted).
static BY_SESSION: Mutex<Vec<(String, Entry)>> = Mutex::new(Vec::new());

fn finish_hash(hasher: Sha256) -> String {
    let digest = hasher.finalize();
    let mut hex = format!("{digest:x}");
    hex.truncate(HASH_CHARS);
    hex
}

fn hash_json_str(hasher: &mut Sha256, text: &str) {
    hasher.update(b"\"");
    let bytes = text.as_bytes();
    let mut start = 0;
    for (i, &b) in bytes.iter().enumerate() {
        let esc: &[u8] = match b {
            b'"' => br#"\""#,
            b'\\' => br#"\\"#,
            0x08 => br#"\b"#,
            0x0c => br#"\f"#,
            b'\n' => br#"\n"#,
            b'\r' => br#"\r"#,
            b'\t' => br#"\t"#,
            0x00..=0x1f => {
                if start < i {
                    hasher.update(&bytes[start..i]);
                }
                const HEX: &[u8; 16] = b"0123456789abcdef";
                hasher.update([b'\\', b'u', b'0', b'0', HEX[(b >> 4) as usize], HEX[(b & 0x0f) as usize]]);
                start = i + 1;
                continue;
            }
            _ => continue,
        };
        if start < i {
            hasher.update(&bytes[start..i]);
        }
        hasher.update(esc);
        start = i + 1;
    }
    if start < bytes.len() {
        hasher.update(&bytes[start..]);
    }
    hasher.update(b"\"");
}

/// Stream `mixdog_js::json_stringify(value)` directly into `hasher` without cloning `value` or allocating a JSON string.
fn hash_json_value(hasher: &mut Sha256, value: &Value) {
    match value {
        Value::Null => hasher.update(b"null"),
        Value::Bool(flag) => hasher.update(if *flag { b"true".as_slice() } else { b"false".as_slice() }),
        Value::Number(number) => {
            let double = number.as_f64().unwrap_or(f64::NAN);
            if double.is_finite() {
                hasher.update(mixdog_js::number_to_string(double).as_bytes());
            } else {
                hasher.update(b"null");
            }
        }
        Value::String(text) => hash_json_str(hasher, text),
        Value::Array(items) => {
            hasher.update(b"[");
            for (at, item) in items.iter().enumerate() {
                if at > 0 {
                    hasher.update(b",");
                }
                hash_json_value(hasher, item);
            }
            hasher.update(b"]");
        }
        Value::Object(map) => {
            hasher.update(b"{");
            for (at, key) in mixdog_js::js_object_keys(map).into_iter().enumerate() {
                if at > 0 {
                    hasher.update(b",");
                }
                hash_json_str(hasher, key);
                hasher.update(b":");
                hash_json_value(hasher, &map[key]);
            }
            hasher.update(b"}");
        }
    }
}

fn hash_block_without_marker(hasher: &mut Sha256, block: &Value) {
    match block {
        Value::Object(map) => {
            hasher.update(b"{");
            let mut written = false;
            for key in mixdog_js::js_object_keys(map) {
                if key == "cache_control" {
                    continue;
                }
                if written {
                    hasher.update(b",");
                }
                written = true;
                hash_json_str(hasher, key);
                hasher.update(b":");
                hash_json_value(hasher, &map[key]);
            }
            hasher.update(b"}");
        }
        other => hash_json_value(hasher, other),
    }
}

fn hash_normalized_content(hasher: &mut Sha256, content: Option<&Value>) {
    match content {
        Some(Value::String(text)) => {
            hasher.update(br#"[{"type":"text","text":"#);
            hash_json_str(hasher, text);
            hasher.update(b"}]");
        }
        Some(Value::Array(blocks)) => {
            hasher.update(b"[");
            for (at, block) in blocks.iter().enumerate() {
                if at > 0 {
                    hasher.update(b",");
                }
                hash_block_without_marker(hasher, block);
            }
            hasher.update(b"]");
        }
        Some(other) if !other.is_null() => hash_json_value(hasher, other),
        _ => hasher.update(b"[]"),
    }
}

/// Stream a message as the cache reads it (markers stripped, string content normalized to one text block) directly into `hasher`.
fn hash_message_without_markers(hasher: &mut Sha256, message: &Value) {
    match message {
        Value::Object(map) => {
            hasher.update(b"{");
            let mut saw_content = false;
            let mut written = false;
            for key in mixdog_js::js_object_keys(map) {
                if written {
                    hasher.update(b",");
                }
                written = true;
                hash_json_str(hasher, key);
                hasher.update(b":");
                if key == "content" {
                    saw_content = true;
                    hash_normalized_content(hasher, Some(&map[key]));
                } else {
                    hash_json_value(hasher, &map[key]);
                }
            }
            if !saw_content {
                if written {
                    hasher.update(b",");
                }
                hasher.update(br#""content":[]"#);
            }
            hasher.update(b"}");
        }
        _ => hasher.update(br#"{"content":[]}"#),
    }
}

fn hash(value: &Value) -> String {
    let mut hasher = Sha256::new();
    hash_json_value(&mut hasher, value);
    finish_hash(hasher)
}

fn hash_without_marker(block: &Value) -> String {
    let mut hasher = Sha256::new();
    hash_block_without_marker(&mut hasher, block);
    finish_hash(hasher)
}

fn hash_params(thinking: Option<&Value>, output_config: Option<&Value>) -> String {
    let mut hasher = Sha256::new();
    hasher.update(br#"{"thinking":"#);
    hash_json_value(&mut hasher, thinking.unwrap_or(&Value::Null));
    hasher.update(br#","output_config":"#);
    hash_json_value(&mut hasher, output_config.unwrap_or(&Value::Null));
    hasher.update(b"}");
    finish_hash(hasher)
}

fn hash_message_link(prev_link: &str, message: &Value) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"[");
    hash_json_str(&mut hasher, prev_link);
    hasher.update(b",");
    hash_message_without_markers(&mut hasher, message);
    hasher.update(b"]");
    finish_hash(hasher)
}

/// JavaScript truthiness of a JSON value.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|n| n != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// `String(value)` of the JSON values a fingerprint holds.
fn js_string(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => mixdog_js::json_stringify(other),
    }
}

fn marker_ttl(marker: &Value) -> String {
    match marker.get("ttl") {
        Some(ttl) if truthy(ttl) => js_string(ttl),
        _ => "5m".into(),
    }
}

/// `anthropicPrefixFingerprint(body)`.
pub fn fingerprint(body: &Map<String, Value>) -> Fingerprint {
    let empty = Vec::new();
    let system = body.get("system").and_then(Value::as_array).unwrap_or(&empty);
    let messages = body.get("messages").and_then(Value::as_array).unwrap_or(&empty);
    let mut markers = Vec::new();
    for (index, block) in system.iter().enumerate() {
        if let Some(marker) = block.get("cache_control").filter(|m| truthy(m)) {
            markers.push(format!("s{index}:{}", marker_ttl(marker)));
        }
    }
    let params = hash_params(body.get("thinking"), body.get("output_config"));
    let mut chain = Vec::with_capacity(messages.len());
    let mut message_marks = Vec::new();
    let mut link = params.clone();
    for (index, message) in messages.iter().enumerate() {
        link = hash_message_link(&link, message);
        chain.push(link.clone());
        let marked =
            message.get("content").and_then(Value::as_array).and_then(|blocks| blocks.iter().find_map(|b| b.get("cache_control").filter(|m| truthy(m))));
        if let Some(marker) = marked {
            markers.push(format!("m{index}:{}", marker_ttl(marker)));
            message_marks.push((index as u64, link.clone()));
        }
    }
    let empty_tools = Value::Array(Vec::new());
    Fingerprint {
        tools: hash(body.get("tools").filter(|t| truthy(t)).unwrap_or(&empty_tools)),
        tool_choice: body.get("tool_choice").map(hash),
        system: system.iter().map(hash_without_marker).collect(),
        params: Some(params),
        markers,
        message_marks: Some(message_marks),
        chain: Some(chain),
    }
}

impl Fingerprint {
    /// `persistableAnthropicPrefix(fingerprint)`: what the session record keeps (hashes only, no chain).
    pub fn persistable(&self) -> Value {
        let mut out = Map::new();
        out.insert("tools".into(), json!(self.tools));
        if let Some(choice) = &self.tool_choice {
            out.insert("toolChoice".into(), json!(choice));
        }
        out.insert("system".into(), json!(self.system));
        out.insert("params".into(), self.params.as_ref().map_or(Value::Null, |p| json!(p)));
        out.insert("markers".into(), json!(self.markers));
        out.insert(
            "messageMarks".into(),
            self.message_marks.as_ref().map_or(Value::Null, |marks| Value::Array(marks.iter().map(|(i, h)| json!({ "i": i, "h": h })).collect())),
        );
        Value::Object(out)
    }

    /// A record's `providerPrefixBaseline` read back; `None` for anything that is not an object.
    fn from_persisted(value: &Value) -> Option<Self> {
        let map = value.as_object()?;
        let strings = |key: &str| map.get(key).and_then(Value::as_array).map(|items| items.iter().map(js_string).collect::<Vec<_>>()).unwrap_or_default();
        Some(Self {
            tools: map.get("tools").map(js_string).unwrap_or_default(),
            tool_choice: map.get("toolChoice").and_then(Value::as_str).map(str::to_owned),
            system: strings("system"),
            params: map.get("params").filter(|p| truthy(p)).map(js_string),
            markers: strings("markers"),
            message_marks: map.get("messageMarks").and_then(Value::as_array).map(|marks| {
                marks.iter().map(|mark| (mark.get("i").and_then(Value::as_u64).unwrap_or(u64::MAX), mark.get("h").map(js_string).unwrap_or_default())).collect()
            }),
            chain: None,
        })
    }
}

fn sessions() -> std::sync::MutexGuard<'static, Vec<(String, Entry)>> {
    BY_SESSION.lock().unwrap_or_else(PoisonError::into_inner)
}

fn insert(map: &mut Vec<(String, Entry)>, key: String, entry: Entry) {
    map.retain(|(k, _)| *k != key);
    map.push((key, entry));
    if map.len() > MAX_SESSIONS {
        map.remove(0);
    }
}

/// `seedAnthropicPrefix(sessionId, fingerprint)`: a restarted process takes the record's fingerprint as the session's latest
/// request. A no-op once the session has one.
pub fn seed(session: &str, persisted: Option<&Value>) {
    let Some(print) = persisted.filter(|_| !session.is_empty()).and_then(Fingerprint::from_persisted) else { return };
    let mut map = sessions();
    if map.iter().any(|(k, _)| k == session) {
        return;
    }
    insert(&mut map, session.to_owned(), Entry { previous: None, current: print });
}

/// `recordAnthropicPrefix(sessionId, fingerprint)`: `print` becomes the session's latest request, the one before it the previous.
pub fn record(session: Option<&str>, print: Fingerprint) {
    let Some(session) = session.filter(|s| !s.is_empty()) else { return };
    let mut map = sessions();
    let previous = map.iter().find(|(k, _)| k == session).map(|(_, entry)| entry.current.clone());
    insert(&mut map, session.to_owned(), Entry { previous, current: print });
}

/// `persistableAnthropicPrefix(latestAnthropicPrefix(sessionId))`.
pub fn latest_persistable(session: &str) -> Option<Value> {
    sessions().iter().find(|(k, _)| k == session).map(|(_, entry)| entry.current.persistable())
}

/// `anthropicPrefixChanges(sessionId)`: `changedBlocks`, `markersChanged` and (when both sides carry the chain's ends)
/// `lostMessageBreakpoints` between the session's last two requests; `None` before it has two.
pub fn changes(session: &str) -> Option<Map<String, Value>> {
    let map = sessions();
    let entry = &map.iter().find(|(k, _)| k == session)?.1;
    let (previous, current) = (entry.previous.as_ref()?, &entry.current);
    let mut changed = Vec::new();
    if previous.tools != current.tools {
        changed.push("tools".to_owned());
    }
    if previous.tool_choice != current.tool_choice {
        changed.push("tool_choice".to_owned());
    }
    for index in 0..previous.system.len().max(current.system.len()) {
        if previous.system.get(index) != current.system.get(index) {
            changed.push(format!("s{index}"));
        }
    }
    if let (Some(a), Some(b)) = (&previous.params, &current.params)
        && a != b
    {
        changed.push("params".into());
    }
    // Message markers move every turn; only the system markers are a layout change.
    let system_markers = |print: &Fingerprint| print.markers.iter().filter(|m| m.starts_with('s')).cloned().collect::<Vec<_>>().join(",");
    let mut out = Map::new();
    out.insert("changedBlocks".into(), json!(if changed.is_empty() { "none".to_owned() } else { changed.join(",") }));
    out.insert("markersChanged".into(), json!(system_markers(previous) != system_markers(current)));
    if let (Some(marks), Some(chain)) = (&previous.message_marks, &current.chain) {
        let lost: Vec<String> =
            marks.iter().filter(|(i, h)| usize::try_from(*i).ok().and_then(|i| chain.get(i)) != Some(h)).map(|(i, _)| format!("m{i}")).collect();
        out.insert("lostMessageBreakpoints".into(), json!(if lost.is_empty() { "none".to_owned() } else { lost.join(",") }));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn legacy_hash(value: &Value) -> String {
        let digest = Sha256::digest(mixdog_js::json_stringify(value).as_bytes());
        let mut hex = format!("{digest:x}");
        hex.truncate(HASH_CHARS);
        hex
    }

    fn legacy_without_marker(block: &Value) -> Value {
        match block {
            Value::Object(map) => Value::Object(map.iter().filter(|(key, _)| *key != "cache_control").map(|(k, v)| (k.clone(), v.clone())).collect()),
            other => other.clone(),
        }
    }

    fn legacy_message_without_markers(message: &Value) -> Value {
        let content = match message.get("content") {
            Some(Value::String(text)) => json!([{ "type": "text", "text": text }]),
            Some(Value::Array(blocks)) => Value::Array(blocks.iter().map(legacy_without_marker).collect()),
            Some(other) if !other.is_null() => other.clone(),
            _ => json!([]),
        };
        let mut out = message.as_object().cloned().unwrap_or_default();
        out.insert("content".into(), content);
        Value::Object(out)
    }

    fn legacy_fingerprint(body: &Map<String, Value>) -> Fingerprint {
        let empty = Vec::new();
        let system = body.get("system").and_then(Value::as_array).unwrap_or(&empty);
        let messages = body.get("messages").and_then(Value::as_array).unwrap_or(&empty);
        let mut markers = Vec::new();
        for (index, block) in system.iter().enumerate() {
            if let Some(marker) = block.get("cache_control").filter(|m| truthy(m)) {
                markers.push(format!("s{index}:{}", marker_ttl(marker)));
            }
        }
        let params = legacy_hash(
            &json!({ "thinking": body.get("thinking").cloned().unwrap_or(Value::Null), "output_config": body.get("output_config").cloned().unwrap_or(Value::Null) }),
        );
        let mut chain = Vec::new();
        let mut message_marks = Vec::new();
        let mut link = params.clone();
        for (index, message) in messages.iter().enumerate() {
            link = legacy_hash(&json!([link, legacy_message_without_markers(message)]));
            chain.push(link.clone());
            let marked =
                message.get("content").and_then(Value::as_array).and_then(|blocks| blocks.iter().find_map(|b| b.get("cache_control").filter(|m| truthy(m))));
            if let Some(marker) = marked {
                markers.push(format!("m{index}:{}", marker_ttl(marker)));
                message_marks.push((index as u64, link.clone()));
            }
        }
        Fingerprint {
            tools: legacy_hash(body.get("tools").filter(|t| truthy(t)).unwrap_or(&json!([]))),
            tool_choice: body.get("tool_choice").map(legacy_hash),
            system: system.iter().map(|block| legacy_hash(&legacy_without_marker(block))).collect(),
            params: Some(params),
            markers,
            message_marks: Some(message_marks),
            chain: Some(chain),
        }
    }

    #[test]
    fn streaming_fingerprint_matches_legacy_stringify_byte_for_byte() {
        let body = json!({
            "tools": [{"name": "bash", "2": "two", "0": "zero", "input_schema": {"type": "object", "n": 1.0, "big": 1e21}}],
            "tool_choice": {"type": "auto"},
            "thinking": {"type": "enabled", "budget_tokens": 1024},
            "output_config": {"effort": "high"},
            "system": [
                {"type": "text", "text": "sys \"quoted\" \\\n\r\t\u{0008}\u{000c}\u{0000}\u{001f} 한국어 🚀", "cache_control": {"type": "ephemeral", "ttl": "1h"}},
                {"type": "text", "text": "plain"},
            ],
            "messages": [
                {"role": "user", "content": "string content with \"escapes\" and \n newlines"},
                {"role": "assistant", "content": [
                    {"type": "text", "text": "marked", "cache_control": {"type": "ephemeral"}},
                    {"type": "tool_use", "id": "t1", "name": "read", "input": {"10": true, "2": false, "a": null}}
                ]},
                {"role": "user", "content": null},
                {"role": "user"},
                {"role": "user", "content": 42},
                "non-object",
            ]
        });
        let map = body.as_object().unwrap();
        let streaming = fingerprint(map);
        let legacy = legacy_fingerprint(map);
        assert_eq!(streaming, legacy);
        assert_eq!(streaming.persistable(), legacy.persistable());
    }
}
