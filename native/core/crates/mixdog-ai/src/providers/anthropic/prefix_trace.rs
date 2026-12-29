use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;

use mixdog_core_api::domain::provider::SendIdentity;

use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::sha_feed::ShaFeed;
use crate::sha_feed::hex;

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
    /// Read back from the session record, where they stand for the chain: its hashes at a few places.
    links: Vec<(u64, String)>,
    /// A hash of each top-level body field outside the prompt itself (`model`, `thinking`, `output_config`, `speed`, …).
    settings: Option<Vec<(String, String)>>,
}

struct Entry {
    previous: Option<Arc<Fingerprint>>,
    current: Arc<Fingerprint>,
    /// The fingerprint each send awaiting its answer went out with (its last attempt's), the oldest first. A fork of the
    /// session's request records under the same session with a send of its own, so a send settles with its own print.
    sent: Vec<(SendIdentity, Arc<Fingerprint>)>,
    /// The request the session last settled with reported cache counters, for the next one's miss check.
    settled: Option<(Arc<Fingerprint>, Settled)>,
    /// What the session's last misses were, as [`settle`] told them: kept on its record, which outlives the log.
    losses: Vec<Value>,
}

/// The misses a session record keeps.
const LOSSES_KEPT: usize = 8;

/// Sends of one session kept awaiting their answer: the loop's own plus the forks running beside it.
const SENDS_IN_FLIGHT: usize = 8;

#[derive(Clone, Debug)]
struct Settled {
    at_ms: i64,
    prefix: u64,
    /// A hash: the record names no account.
    account: Option<String>,
    wire: String,
    /// Read back from the session record: the core was started again since.
    restored: bool,
}

impl Settled {
    fn persistable(&self) -> Value {
        json!({ "at": self.at_ms, "prefix": self.prefix, "account": self.account, "wire": self.wire })
    }

    fn from_persisted(value: &Value) -> Option<Self> {
        Some(Self {
            at_ms: value.get("at")?.as_i64()?,
            prefix: value.get("prefix")?.as_u64()?,
            account: value.get("account").and_then(Value::as_str).map(str::to_owned),
            wire: value.get("wire")?.as_str()?.to_owned(),
            restored: true,
        })
    }
}

/// Sessions in insertion order, the oldest first (`bySession`, a `Map` whose first key is evicted).
static BY_SESSION: Mutex<Vec<(String, Entry)>> = Mutex::new(Vec::new());

fn finish_hash(hasher: &mut ShaFeed) -> String {
    let mut hex = hex(&hasher.finish());
    hex.truncate(HASH_CHARS);
    hex
}

/// `Object.entries(map)`: in the order a JavaScript object enumerates its keys.
fn for_each_entry<'a>(map: &'a Map<String, Value>, mut each: impl FnMut(&'a String, &'a Value)) {
    // Only a key that is an array index moves.
    if map.keys().any(|key| key.as_bytes().first().is_some_and(u8::is_ascii_digit)) {
        mixdog_js::js_object_keys(map).into_iter().for_each(|key| each(key, &map[key]));
    } else {
        map.iter().for_each(|(key, value)| each(key, value));
    }
}

/// Stream `mixdog_js::json_stringify(value)` directly into `hasher` without cloning `value` or allocating a JSON string.
/// `serde_json` escapes a string as `JSON.stringify` does.
fn hash_json_value(hasher: &mut ShaFeed, value: &Value) {
    match value {
        Value::Number(number) => {
            // An integer a double holds exactly prints as itself.
            if let Some(whole) = number.as_i64().filter(|whole| whole.unsigned_abs() <= 1 << 53) {
                hasher.json(&whole);
                return;
            }
            let double = number.as_f64().unwrap_or(f64::NAN);
            if double.is_finite() {
                hasher.update(mixdog_js::number_to_string(double));
            } else {
                hasher.update(b"null");
            }
        }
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
        Value::Object(map) => hash_object(hasher, map, &[]),
        plain => hasher.json(plain),
    }
}

/// An object without the fields `left_out`.
fn hash_object(hasher: &mut ShaFeed, map: &Map<String, Value>, left_out: &[&str]) {
    hasher.update(b"{");
    let mut written = false;
    for_each_entry(map, |key, value| {
        if left_out.contains(&key.as_str()) {
            return;
        }
        if written {
            hasher.update(b",");
        }
        written = true;
        hasher.json(key);
        hasher.update(b":");
        hash_json_value(hasher, value);
    });
    hasher.update(b"}");
}

fn hash_block_without_marker(hasher: &mut ShaFeed, block: &Value) {
    match block {
        Value::Object(map) => hash_object(hasher, map, &["cache_control"]),
        other => hash_json_value(hasher, other),
    }
}

fn hash_normalized_content(hasher: &mut ShaFeed, content: Option<&Value>) {
    match content {
        Some(Value::String(text)) => {
            hasher.update(br#"[{"type":"text","text":"#);
            hasher.json(text);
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
fn hash_message_without_markers(hasher: &mut ShaFeed, message: &Value) {
    match message {
        Value::Object(map) => {
            hasher.update(b"{");
            let mut saw_content = false;
            let mut written = false;
            for_each_entry(map, |key, value| {
                if written {
                    hasher.update(b",");
                }
                written = true;
                hasher.json(key);
                hasher.update(b":");
                if key == "content" {
                    saw_content = true;
                    hash_normalized_content(hasher, Some(value));
                } else {
                    hash_json_value(hasher, value);
                }
            });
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
    let mut hasher = ShaFeed::default();
    hash_json_value(&mut hasher, value);
    finish_hash(&mut hasher)
}

fn hash_without_marker(block: &Value) -> String {
    let mut hasher = ShaFeed::default();
    hash_block_without_marker(&mut hasher, block);
    finish_hash(&mut hasher)
}

fn hash_params(thinking: Option<&Value>, output_config: Option<&Value>) -> String {
    let mut hasher = ShaFeed::default();
    hasher.update(br#"{"thinking":"#);
    hash_json_value(&mut hasher, thinking.unwrap_or(&Value::Null));
    hasher.update(br#","output_config":"#);
    hash_json_value(&mut hasher, output_config.unwrap_or(&Value::Null));
    hasher.update(b"}");
    finish_hash(&mut hasher)
}

fn hash_message_link(hasher: &mut ShaFeed, prev_link: &str, message: &Value) -> String {
    hasher.update(b"[");
    hasher.json(prev_link);
    hasher.update(b",");
    hash_message_without_markers(hasher, message);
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
    let mut hasher = ShaFeed::default();
    for (index, message) in messages.iter().enumerate() {
        link = hash_message_link(&mut hasher, &link, message);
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
        links: Vec::new(),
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
        if let Some(chain) = &self.chain {
            let places = (0..).map(|power| (1usize << power) - 1).take_while(|at| *at < chain.len());
            out.insert("links".into(), places.map(|at| json!({ "i": at, "h": chain[at] })).collect());
        }
        Value::Object(out)
    }

    /// A record's `providerPrefixBaseline` read back; `None` for anything that is not an object.
    fn from_persisted(value: &Value) -> Option<Self> {
        let map = value.as_object()?;
        let strings = |key: &str| map.get(key).and_then(Value::as_array).map(|items| items.iter().map(js_string).collect::<Vec<_>>()).unwrap_or_default();
        let hashes = |key: &str| {
            map.get(key).and_then(Value::as_array).map(|marks| {
                marks.iter().map(|mark| (mark.get("i").and_then(Value::as_u64).unwrap_or(u64::MAX), mark.get("h").map(js_string).unwrap_or_default())).collect()
            })
        };
        Some(Self {
            tools: map.get("tools").map(js_string).unwrap_or_default(),
            tool_choice: map.get("toolChoice").and_then(Value::as_str).map(str::to_owned),
            system: strings("system"),
            params: map.get("params").filter(|p| truthy(p)).map(js_string),
            markers: strings("markers"),
            message_marks: hashes("messageMarks"),
            chain: None,
            links: hashes("links").unwrap_or_default(),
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
    let Some((persisted, print)) = persisted.filter(|_| !session.is_empty()).and_then(|saved| Some((saved, Arc::new(Fingerprint::from_persisted(saved)?))))
    else {
        return;
    };
    let mut map = sessions();
    if map.iter().any(|(k, _)| k == session) {
        return;
    }
    let settled = persisted.get("settled").and_then(Settled::from_persisted).map(|settled| (print.clone(), settled));
    let losses = persisted.get("losses").and_then(Value::as_array).cloned().unwrap_or_default();
    insert(&mut map, session.to_owned(), Entry { previous: None, current: print, sent: Vec::new(), settled, losses });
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
        Arc::make_mut(print).drop_setting(key);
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
    let print = Arc::new(print);
    let mut map = sessions();
    let (previous, mut sent, settled, losses) = map
        .iter_mut()
        .find(|(k, _)| k == session)
        .map(|(_, entry)| (Some(entry.current.clone()), std::mem::take(&mut entry.sent), entry.settled.take(), std::mem::take(&mut entry.losses)))
        .unwrap_or_default();
    if let Some(send) = send {
        sent.retain(|(earlier, _)| !earlier.same_send(send));
        sent.push((send.clone(), print.clone()));
        if sent.len() > SENDS_IN_FLIGHT {
            sent.remove(0);
        }
    }
    insert(&mut map, session.to_owned(), Entry { previous, current: print, sent, settled, losses });
}

/// What the session record keeps: the request the session last settled with and what it was answered, which the miss check of a
/// restarted process compares with (before one settled, the latest request), and the last misses it told.
pub fn latest_persistable(session: &str) -> Option<Value> {
    let map = sessions();
    let entry = &map.iter().find(|(k, _)| k == session)?.1;
    let mut out = entry.settled.as_ref().map_or(&entry.current, |(print, _)| print).persistable();
    if let Some((_, settled)) = &entry.settled {
        out["settled"] = settled.persistable();
    }
    if !entry.losses.is_empty() {
        out["losses"] = json!(entry.losses);
    }
    Some(out)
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
    let account = served.account.filter(|account| !account.is_empty()).map(|account| hash(&json!(account)));
    let loss = entry.settled.as_ref().and_then(|(old, settled)| {
        let ttl = prefix_ttl_ms(old)?;
        let idle = served.at_ms.saturating_sub(settled.at_ms);
        let read = served.read?;
        if served.expected_change || idle < 0 || idle >= ttl || !read_broke(read, settled.prefix) {
            return None;
        }
        let mut changed = differences(old, &sent);
        if settled.account != account {
            changed.push("account".into());
        }
        if settled.wire != served.wire {
            changed.push("wire".into());
        }
        let changed = if changed.is_empty() { "none".to_owned() } else { changed.join(",") };
        let (expected, restarted, history) = (settled.prefix, settled.restored, history(old, &sent));
        let summary = format!(
            "read={read} expected={expected} idle_ms={idle} ttl_ms={ttl} changed={changed} markers={}>{} history={history} restarted={restarted}",
            old.markers.join(","),
            sent.markers.join(","),
        );
        let kept = json!({
            "at": served.at_ms, "read": read, "expected": expected, "idleMs": idle, "changed": changed, "history": history, "restarted": restarted,
        });
        Some((summary, kept))
    });
    let summary = loss.map(|(summary, kept)| {
        if entry.losses.len() >= LOSSES_KEPT {
            entry.losses.remove(0);
        }
        entry.losses.push(kept);
        summary
    });
    if let (Some(read), Some(written)) = (served.read, served.written) {
        let settled = Settled { at_ms: served.at_ms, prefix: read.saturating_add(written), account, wire: served.wire.to_owned(), restored: false };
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
/// (message `i` of the earlier `n` differs), `shorter` (fewer messages than before), or, of a fingerprint read back from the
/// session record, `m<i>..m<j>` (the first that differs is among these) and `unknown` where it kept no link.
fn history(old: &Fingerprint, new: &Fingerprint) -> String {
    let Some(after) = &new.chain else { return "unknown".into() };
    let Some(before) = &old.chain else {
        let mut links: Vec<&(u64, String)> = old.links.iter().chain(old.message_marks.iter().flatten()).collect();
        links.sort_unstable();
        let mut from = 0;
        for (at, link) in &links {
            if usize::try_from(*at).ok().and_then(|at| after.get(at)) != Some(link) {
                return format!("m{from}..m{at}");
            }
            from = at + 1;
        }
        return if links.is_empty() { "unknown" } else { "same" }.into();
    };
    match before.iter().zip(after).position(|(a, b)| a != b) {
        Some(index) => format!("m{index}/{}", before.len()),
        None if after.len() < before.len() => "shorter".into(),
        None => "same".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(texts: &[&str]) -> Map<String, Value> {
        let messages: Vec<Value> = texts
            .iter()
            .enumerate()
            .map(|(at, text)| {
                let mut block = json!({ "type": "text", "text": text });
                if at + 1 == texts.len() {
                    block["cache_control"] = json!({ "type": "ephemeral", "ttl": "1h" });
                }
                json!({ "role": "user", "content": [block] })
            })
            .collect();
        json!({ "model": "m", "messages": messages }).as_object().cloned().expect("a body")
    }

    fn send(session: &str, texts: &[&str], at_ms: i64, read: u64, account: &str) -> Option<String> {
        let send = SendIdentity::default();
        record_send(Some(session), &send, fingerprint(&body(texts)));
        let served = Served { at_ms, read: Some(read), written: Some(50_000), account: Some(account), wire: "messages", expected_change: false };
        settle(session, &send, served)
    }

    /// What the core of before the restart kept on the record is what the first request after it is compared with.
    #[test]
    fn a_miss_after_a_restart_is_told_and_kept_on_the_record() {
        assert_eq!(send("before", &["a", "b", "c"], 0, 0, "one"), None);
        assert_eq!(send("before", &["a", "b", "c", "d"], 1_000, 50_000, "one"), None);
        let record = latest_persistable("before").expect("a record");
        assert!(!record.to_string().contains("one"), "names no account");
        // A side question running beside it, not answered yet, is not what those counters belong to.
        record_send(Some("before"), &SendIdentity::default(), fingerprint(&body(&["aside"])));
        assert_eq!(latest_persistable("before"), Some(record.clone()));

        seed("warm", Some(&record));
        assert_eq!(send("warm", &["a", "b", "c", "d", "e"], 2_000, 100_000, "one"), None);

        seed("cold", Some(&record));
        let told = send("cold", &["a", "x", "c", "d", "e"], 2_000, 0, "two").expect("a miss");
        assert!(told.contains("changed=account") && told.contains("history=m1..m1 restarted=true"), "{told}");
        let kept = latest_persistable("cold").expect("a record");
        assert_eq!(kept["losses"].as_array().map(Vec::len), Some(1));
        seed("cold again", Some(&kept));
        for step in 0..20 {
            send("cold again", &["a", &step.to_string()], 3_000 + step, 0, "one");
        }
        assert_eq!(latest_persistable("cold again").expect("a record")["losses"].as_array().map(Vec::len), Some(LOSSES_KEPT));
    }
}
