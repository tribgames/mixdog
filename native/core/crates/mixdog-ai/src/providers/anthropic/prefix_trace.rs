use std::sync::Mutex;
use std::sync::PoisonError;

use mixdog_core_api::domain::provider::SendIdentity;

use serde_json::Map;
use serde_json::Value;
use serde_json::json;
use sha2::Digest;
use sha2::Sha256;

const HASH_CHARS: usize = 12;
const MAX_SESSIONS: usize = 256;

/// One request's fingerprint. `chain` (the hash after every message) and `settings` are kept in memory only.
#[derive(Clone, Debug, PartialEq)]
pub struct Fingerprint {
    tools: String,
    tool_choice: Option<String>,
    system: Vec<String>,
    params: Option<String>,
    markers: Vec<String>,
    message_marks: Option<Vec<(u64, String)>>,
    chain: Option<Vec<String>>,
    /// A hash of each top-level body field outside the prompt itself (`model`, `thinking`, `output_config`, `speed`, …).
    settings: Option<Vec<(String, String)>>,
}

struct Entry {
    previous: Option<Fingerprint>,
    current: Fingerprint,
    /// The fingerprint each send awaiting its answer went out with (its last attempt's), the oldest first. A fork of the
    /// session's request records under the same session with a send of its own, so a send settles with its own print.
    sent: Vec<(SendIdentity, Fingerprint)>,
    /// The request the session last settled with reported cache counters, for the next one's miss check.
    settled: Option<(Fingerprint, Settled)>,
}

/// Sends of one session kept awaiting their answer: the loop's own plus the forks running beside it.
const SENDS_IN_FLIGHT: usize = 8;

#[derive(Clone, Debug)]
struct Settled {
    at_ms: i64,
    prefix: u64,
    account: Option<String>,
    wire: String,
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

use mixdog_js::truthy;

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
        settings: Some(settings(body)),
    }
}

/// The fields the prompt's own components (`messages`, `system`, `tools`, `tool_choice`) and the per-request knobs that
/// never reach the cached prefix (`max_tokens`, `stream`, `metadata`) leave over.
fn settings(body: &Map<String, Value>) -> Vec<(String, String)> {
    const PROMPT: [&str; 7] = ["messages", "system", "tools", "tool_choice", "max_tokens", "stream", "metadata"];
    body.iter().filter(|(key, _)| !PROMPT.contains(&key.as_str())).map(|(key, value)| (key.clone(), hash(value))).collect()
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
            settings: None,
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
    insert(&mut map, session.to_owned(), Entry { previous: None, current: print, sent: Vec::new(), settled: None });
}

/// `recordAnthropicPrefix(sessionId, fingerprint)`: `print` becomes the session's latest request, the one before it the previous.
pub fn record(session: Option<&str>, print: Fingerprint) {
    record_attempt(session, None, print);
}

/// [`record`] of an attempt of `send`, which [`settle`] later finds by its send.
pub fn record_send(session: Option<&str>, send: &SendIdentity, print: Fingerprint) {
    record_attempt(session, Some(send), print);
}

/// `send`'s attempt was replayed without the body field `key` (a refused fast request resent at standard speed): its
/// recorded print loses that setting, so the request settles as it went out.
pub fn drop_setting(session: Option<&str>, send: &SendIdentity, key: &str) {
    let Some(session) = session.filter(|s| !s.is_empty()) else { return };
    let mut map = sessions();
    let Some((_, entry)) = map.iter_mut().find(|(k, _)| k == session) else { return };
    if let Some((_, print)) = entry.sent.iter_mut().find(|(earlier, _)| earlier.same_send(send)) {
        print.drop_setting(key);
    }
}

impl Fingerprint {
    /// Forgets the body field `key`, which does not go out.
    pub(super) fn drop_setting(&mut self, key: &str) {
        if let Some(settings) = &mut self.settings {
            settings.retain(|(name, _)| name != key);
        }
    }
}

fn record_attempt(session: Option<&str>, send: Option<&SendIdentity>, print: Fingerprint) {
    let Some(session) = session.filter(|s| !s.is_empty()) else { return };
    let mut map = sessions();
    let (previous, mut sent, settled) = map
        .iter_mut()
        .find(|(k, _)| k == session)
        .map(|(_, entry)| (Some(entry.current.clone()), std::mem::take(&mut entry.sent), entry.settled.take()))
        .unwrap_or_default();
    if let Some(send) = send {
        sent.retain(|(earlier, _)| !earlier.same_send(send));
        sent.push((send.clone(), print.clone()));
        if sent.len() > SENDS_IN_FLIGHT {
            sent.remove(0);
        }
    }
    insert(&mut map, session.to_owned(), Entry { previous, current: print, sent, settled });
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

/// Whether a cache read falls short of the prefix the session had cached: under half of it, and by at least 4096 tokens.
pub fn read_short_of(read: u64, cached_prefix: u64) -> bool {
    read < cached_prefix.div_ceil(2) && cached_prefix.saturating_sub(read) >= 4096
}

/// Whether a cache read broke the prefix the previous request cached, for the `[cache-miss]` line: more than 5% of it
/// missing, and at least 2,000 tokens. Looser than [`read_short_of`], so a partial break (one changed tool schema) is named.
fn read_broke(read: u64, cached_prefix: u64) -> bool {
    let missing = cached_prefix.saturating_sub(read);
    missing >= 2_000 && u128::from(missing) * 20 > u128::from(cached_prefix)
}

/// What an answered request's usage and route said, for [`settle`].
pub struct Served<'a> {
    /// When the request was dispatched.
    pub at_ms: i64,
    pub read: Option<u64>,
    pub written: Option<u64>,
    /// The roster account it went out on; compared, never logged.
    pub account: Option<&'a str>,
    pub wire: &'a str,
    /// The session announced a change of its prefix (a compaction, a route switch): a miss is expected.
    pub expected_change: bool,
}

/// The shortest TTL of a fingerprint's breakpoints in milliseconds: the time the whole cached prefix is kept unread. Later
/// breakpoints never outlive earlier ones, so it is the last breakpoint's. `None` with no breakpoint or an unknown TTL.
fn prefix_ttl_ms(print: &Fingerprint) -> Option<i64> {
    print
        .markers
        .iter()
        .map(|marker| {
            let ttl = marker.split_once(':').map_or("", |(_, ttl)| ttl);
            let (count, unit_ms) =
                [('h', 3_600_000), ('m', 60_000), ('s', 1_000)].into_iter().find_map(|(unit, unit_ms)| ttl.strip_suffix(unit).map(|count| (count, unit_ms)))?;
            count.parse::<i64>().ok().map(|count| count.saturating_mul(unit_ms))
        })
        .collect::<Option<Vec<_>>>()?
        .into_iter()
        .min()
}

/// Settles `send` (the fingerprint its last attempt recorded) with its usage. When the previous settled send's cached prefix
/// (read plus written) should still be warm (inside its breakpoints' TTL, no announced change) and this read falls short of
/// it, returns the one-line summary of what changed between the two requests: hashes and positions only, never content or
/// identities. The send becomes the baseline once it reports both counters; a send that recorded nothing settles nothing.
pub fn settle(session: &str, send: &SendIdentity, served: Served<'_>) -> Option<String> {
    let mut map = sessions();
    let entry = &mut map.iter_mut().find(|(k, _)| k == session)?.1;
    let at = entry.sent.iter().position(|(earlier, _)| earlier.same_send(send))?;
    let (_, sent) = entry.sent.remove(at);
    let account = served.account.filter(|account| !account.is_empty());
    let summary = entry.settled.as_ref().and_then(|(old, settled)| {
        let ttl = prefix_ttl_ms(old)?;
        let idle = served.at_ms.saturating_sub(settled.at_ms);
        let read = served.read?;
        if served.expected_change || idle < 0 || idle >= ttl || !read_broke(read, settled.prefix) {
            return None;
        }
        let mut changed = differences(old, &sent);
        if settled.account.as_deref() != account {
            changed.push("account".into());
        }
        if settled.wire != served.wire {
            changed.push("wire".into());
        }
        Some(format!(
            "read={read} expected={} idle_ms={idle} ttl_ms={ttl} changed={} markers={}>{} history={}",
            settled.prefix,
            if changed.is_empty() { "none".to_owned() } else { changed.join(",") },
            old.markers.join(","),
            sent.markers.join(","),
            history(old, &sent),
        ))
    });
    if let (Some(read), Some(written)) = (served.read, served.written) {
        let settled = Settled { at_ms: served.at_ms, prefix: read.saturating_add(written), account: account.map(str::to_owned), wire: served.wire.to_owned() };
        entry.settled = Some((sent, settled));
    }
    summary
}

/// The prompt components that differ between two requests: `tools`, `tool_choice`, each system block `s<i>`, `markers`
/// (the system breakpoints or the message breakpoints' TTLs), and each body setting by name (`model`, `thinking`,
/// `output_config`, `speed`, …; `params` when either side has no names).
fn differences(old: &Fingerprint, new: &Fingerprint) -> Vec<String> {
    let mut changed = Vec::new();
    if old.tools != new.tools {
        changed.push("tools".to_owned());
    }
    if old.tool_choice != new.tool_choice {
        changed.push("tool_choice".to_owned());
    }
    for index in 0..old.system.len().max(new.system.len()) {
        if old.system.get(index) != new.system.get(index) {
            changed.push(format!("s{index}"));
        }
    }
    // The message breakpoint moves with the tail every turn; only its TTL is part of the layout.
    let layout = |print: &Fingerprint| {
        let mut ttls: Vec<&str> = print.markers.iter().filter(|m| m.starts_with('m')).map(|m| m.split_once(':').map_or("", |(_, ttl)| ttl)).collect();
        ttls.sort_unstable();
        ttls.dedup();
        (print.markers.iter().filter(|m| m.starts_with('s')).cloned().collect::<Vec<_>>(), ttls.into_iter().map(str::to_owned).collect::<Vec<_>>())
    };
    if layout(old) != layout(new) {
        changed.push("markers".to_owned());
    }
    match (&old.settings, &new.settings) {
        (Some(before), Some(after)) => {
            let value = |list: &[(String, String)], key: &str| list.iter().find(|(k, _)| k == key).map(|(_, hash)| hash.clone());
            let mut keys: Vec<&str> = Vec::new();
            for (key, _) in before.iter().chain(after) {
                if !keys.contains(&key.as_str()) {
                    keys.push(key);
                }
            }
            for key in keys {
                if value(before, key) != value(after, key) {
                    changed.push(key.to_owned());
                }
            }
        }
        _ if old.params != new.params => changed.push("params".to_owned()),
        _ => {}
    }
    changed
}

/// Where the message history stopped matching: `same` (the earlier request's messages are this one's first), `m<i>/<n>`
/// (message `i` of the earlier `n` differs), `shorter` (fewer messages than before), or `unknown` (a fingerprint read back
/// from the session record carries no chain).
fn history(old: &Fingerprint, new: &Fingerprint) -> String {
    let (Some(before), Some(after)) = (&old.chain, &new.chain) else { return "unknown".into() };
    match before.iter().zip(after).position(|(a, b)| a != b) {
        Some(index) => format!("m{index}/{}", before.len()),
        None if after.len() < before.len() => "shorter".into(),
        None => "same".into(),
    }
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
            settings: Some(settings(body)),
        }
    }

    /// A body with a `1h` breakpoint on both system blocks and on its last message.
    fn marked_body(tier3: &str, messages: &[&str], extra: Value) -> Map<String, Value> {
        let mut turns: Vec<Value> = messages
            .iter()
            .enumerate()
            .map(|(i, text)| {
                let role = if i % 2 == 0 { "user" } else { "assistant" };
                json!({ "role": role, "content": [{ "type": "text", "text": text }] })
            })
            .collect();
        if let Some(last) = turns.last_mut() {
            last["content"][0]["cache_control"] = json!({ "type": "ephemeral", "ttl": "1h" });
        }
        let marker = json!({ "type": "ephemeral", "ttl": "1h" });
        let mut body = json!({
            "model": "claude-x",
            "max_tokens": 1000,
            "tools": [{ "name": "read" }],
            "system": [{ "type": "text", "text": "base", "cache_control": marker }, { "type": "text", "text": tier3, "cache_control": marker }],
            "thinking": { "type": "adaptive" },
            "messages": turns,
        });
        body.as_object_mut().unwrap().extend(extra.as_object().cloned().unwrap_or_default());
        body.as_object().unwrap().clone()
    }

    fn served(at_ms: i64, read: u64, written: u64, account: &str) -> Served<'_> {
        Served { at_ms, read: Some(read), written: Some(written), account: Some(account), wire: "messages", expected_change: false }
    }

    /// A send of its own that went out with `body`.
    fn send(session: &str, body: &Map<String, Value>) -> SendIdentity {
        let send = SendIdentity::default();
        record_send(Some(session), &send, fingerprint(body));
        send
    }

    /// A read far below the previous request's cached prefix inside its TTL is a miss, reported with the components that
    /// changed (system block, body setting) and where the history stopped matching; nothing of the prompt's text is in it.
    #[test]
    fn a_cold_read_inside_the_ttl_reports_what_changed_and_where() {
        let session = "miss-detect-changed";
        let first = send(session, &marked_body("tier3 v1", &["secret question", "answer"], json!({})));
        assert_eq!(settle(session, &first, served(0, 1_000, 50_000, "acct-1")), None, "no baseline yet");

        let second = send(session, &marked_body("tier3 v2", &["secret question", "answer", "next"], json!({ "speed": "fast" })));
        let line = settle(session, &second, served(60_000, 0, 52_000, "acct-1")).expect("a miss");
        assert_eq!(line, "read=0 expected=51000 idle_ms=60000 ttl_ms=3600000 changed=s1,speed markers=s0:1h,s1:1h,m1:1h>s0:1h,s1:1h,m2:1h history=same");
        assert!(!line.contains("secret") && !line.contains("tier3") && !line.contains("acct"), "{line}");

        // The cold request became the baseline: the same prefix read back warm is no miss.
        let third = send(session, &marked_body("tier3 v2", &["secret question", "answer", "next", "more"], json!({ "speed": "fast" })));
        assert_eq!(settle(session, &third, served(120_000, 52_000, 900, "acct-1")), None);
        assert_eq!(settle(session, &third, served(130_000, 0, 52_000, "acct-1")), None, "a send settles once");
        assert_eq!(settle(session, &SendIdentity::default(), served(130_000, 0, 52_000, "acct-1")), None, "a send that recorded nothing");
    }

    /// A fork of the session's request (a side question, a background summary) recorded while the loop's send is in flight
    /// is not what that send settles with, and never becomes the baseline: the miss names the loop's own change.
    #[test]
    fn a_fork_recorded_mid_send_is_neither_diffed_nor_kept_as_the_baseline() {
        let session = "miss-detect-fork";
        let first = send(session, &marked_body("t", &["a", "b", "c"], json!({})));
        settle(session, &first, served(0, 40_000, 2_000, "acct-1"));
        let second = send(session, &marked_body("t2", &["a", "X"], json!({})));
        let _fork = send(session, &marked_body("t", &["a", "b", "c", "d", "e", "side question"], json!({ "model": "claude-fork" })));
        // The loop's retry of its send, recorded after the fork, replaces that send's print.
        record_send(Some(session), &second, fingerprint(&marked_body("t2", &["a", "b", "c", "d", "e"], json!({}))));
        let line = settle(session, &second, served(1_000, 0, 44_000, "acct-1")).expect("a miss");
        assert!(line.contains(" changed=s1 ") && line.ends_with("m2:1h>s0:1h,s1:1h,m4:1h history=same"), "{line}");

        let third = send(session, &marked_body("t2", &["a", "b", "c", "d", "e", "f", "g"], json!({})));
        let line = settle(session, &third, served(2_000, 0, 46_000, "acct-1")).expect("a miss");
        assert!(line.contains(" expected=44000 ") && line.contains(" changed=none ") && line.contains(" markers=s0:1h,s1:1h,m4:1h>"), "{line}");
    }

    /// A history rewrite and an account change are named; a model or thinking change is named by its field.
    #[test]
    fn the_summary_names_a_history_rewrite_the_account_and_the_model() {
        let session = "miss-detect-history";
        let first = send(session, &marked_body("t", &["a", "b", "c"], json!({})));
        settle(session, &first, served(0, 40_000, 2_000, "acct-1"));
        let second = send(session, &marked_body("t", &["a", "B", "c", "d"], json!({ "model": "claude-y", "thinking": { "type": "disabled" } })));
        let line = settle(session, &second, served(1_000, 11_000, 30_000, "acct-2")).expect("a miss");
        assert!(line.contains(" changed=model,thinking,account ") && line.ends_with(" history=m0/3"), "{line}");

        let session = "miss-detect-rewrite";
        let first = send(session, &marked_body("t", &["a", "b", "c"], json!({})));
        settle(session, &first, served(0, 40_000, 2_000, "acct-1"));
        let second = send(session, &marked_body("t", &["a", "B", "c", "d"], json!({})));
        let line = settle(session, &second, served(1_000, 11_000, 30_000, "acct-1")).expect("a miss");
        assert!(line.contains(" changed=none ") && line.ends_with(" history=m1/3"), "{line}");
    }

    /// No miss: a read near the cached prefix, a gap of at least the TTL, an announced change, a small shortfall, or
    /// usage without a read count; the warm read still becomes the next baseline.
    #[test]
    fn an_expected_or_small_shortfall_is_no_miss() {
        let session = "miss-detect-expected";
        let next = |messages: &[&str]| send(session, &marked_body("t", messages, json!({})));
        let s = next(&["a"]);
        settle(session, &s, served(0, 0, 50_000, "acct-1"));
        let s = next(&["a", "b"]);
        assert_eq!(settle(session, &s, served(1_000, 50_000, 500, "acct-1")), None, "warm");
        let s = next(&["a", "b", "c"]);
        assert_eq!(settle(session, &s, served(1_000 + 3_600_000, 0, 51_000, "acct-1")), None, "the TTL ran out");
        let s = next(&["a", "b", "c", "d"]);
        let announced = Served { expected_change: true, ..served(2_000 + 3_600_000, 0, 51_000, "acct-1") };
        assert_eq!(settle(session, &s, announced), None, "a compaction or route switch was announced");
        let s = next(&["a", "b", "c", "d", "e"]);
        let unreported = Served { read: None, ..served(3_000 + 3_600_000, 0, 51_000, "acct-1") };
        assert_eq!(settle(session, &s, unreported), None);
        assert!(!read_short_of(4_000, 7_000), "under 4096 tokens short");
        assert!(read_short_of(11_000, 51_000));
        assert_eq!(prefix_ttl_ms(&fingerprint(&marked_body("t", &[], json!({})))), Some(3_600_000));
    }

    /// A partial break (more than 5% and at least 2,000 tokens of the cached prefix unread) is logged, with each part that
    /// changed named: a tool schema, a breakpoint's TTL, the speed. A 5% or 1,999-token shortfall is not, and a fast
    /// request replayed at standard speed settles as it went out.
    #[test]
    fn a_partial_break_is_logged_with_the_part_that_changed() {
        assert!(read_broke(40_000, 50_000) && !read_short_of(40_000, 50_000), "a fifth unread");
        assert!(!read_broke(47_500, 50_000), "exactly 5% unread");
        assert!(read_broke(47_499, 50_000));
        assert!(!read_broke(8_001, 10_000), "1,999 tokens unread");
        assert!(read_broke(8_000, 10_000));

        let session = "miss-detect-partial";
        let base = send(session, &marked_body("t", &["a", "b"], json!({})));
        settle(session, &base, served(0, 0, 50_000, "acct-1"));
        let tools = send(session, &marked_body("t", &["a", "b", "c"], json!({ "tools": [{ "name": "read", "description": "v2" }] })));
        let line = settle(session, &tools, served(1_000, 40_000, 10_500, "acct-1")).expect("a partial miss");
        assert!(line.starts_with("read=40000 expected=50000 ") && line.contains(" changed=tools "), "{line}");

        let mut five_minutes = marked_body("t", &["a", "b", "c", "d"], json!({ "tools": [{ "name": "read", "description": "v2" }] }));
        five_minutes["system"][1]["cache_control"] = json!({ "type": "ephemeral" });
        let markers = send(session, &five_minutes);
        let line = settle(session, &markers, served(2_000, 45_000, 6_000, "acct-1")).expect("a partial miss");
        assert!(line.contains(" changed=markers markers=s0:1h,s1:1h,m2:1h>s0:1h,s1:5m,m3:1h "), "{line}");

        let mut fast = five_minutes.clone();
        fast.insert("speed".into(), json!("fast"));
        let replayed = send(session, &fast);
        drop_setting(Some(session), &replayed, "speed");
        assert_eq!(settle(session, &replayed, served(3_000, 51_000, 1_000, "acct-1")), None, "warm, and no speed recorded");
        let faster = send(session, &fast);
        let line = settle(session, &faster, served(4_000, 0, 52_000, "acct-1")).expect("a miss");
        assert!(line.contains(" changed=speed "), "{line}");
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
