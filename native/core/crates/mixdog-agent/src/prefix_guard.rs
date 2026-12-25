//! `provider-prefix-guard.mjs`: the fingerprint of what a provider request carries (each message, the request prefix: provider,
//! model and the tool lists) and how the next request differs from the one the session last settled on. A rewrite intent (a
//! compaction, or a transcript the run rebuilt or took from another writer) accepts a rewritten prefix (an intentional break);
//! outside one a rewritten or shrunk history is an unexpected break, and a changed request prefix is an intentional
//! `request_configuration` break. Every break is handed to the cache-break trace.
//!
//! An unexpected break refuses the send, as Node's guard throws `ProviderPrefixMutationError` after tracing it (the loop,
//! `send.rs` `prepare_prefix_guard`).

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::Mutex;
use std::sync::Weak;

use serde_json::Map;
use serde_json::Value;
use serde_json::json;
use sha2::Digest;
use sha2::Sha256;

use mixdog_core_api::domain::provider::BinarySource;
use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::ContentPart;
use mixdog_core_api::domain::provider::DocumentSource;
use mixdog_core_api::domain::provider::ImageSource;
use mixdog_core_api::domain::provider::Message;
use mixdog_core_api::domain::provider::ProviderReplay;
use mixdog_core_api::domain::provider::ToolCall;
use mixdog_core_api::domain::provider::ToolDefinition;

const COMPACTION_INTENTS: [&str; 4] = ["automatic_compaction", "deferred_body_compaction", "manual_compaction", "post_turn_compaction"];

/// The intent of a rewrite that is no compaction: a repaired transcript, a history reloaded from the store, an attachment
/// moved to a reference, rejected thinking dropped.
pub(crate) const TRANSCRIPT_REBUILD: &str = "transcript_rebuild";

/// Whether a send tagged `intent` carries a history the run rewrote on purpose.
pub(crate) fn is_rewrite_intent(intent: &str) -> bool {
    intent == TRANSCRIPT_REBUILD || COMPACTION_INTENTS.contains(&intent)
}

/// The fingerprint of one request (`snapshot`).
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub message_hashes: Vec<String>,
    pub request_prefix_hash: String,
    pub provider: String,
    pub model: String,
    pub tool_schema_hash: String,
    pub native_tool_schema_hash: String,
    #[doc(hidden)]
    pub settled_cache: SettledCacheLease,
}

impl PartialEq for Snapshot {
    fn eq(&self, other: &Self) -> bool {
        self.message_hashes == other.message_hashes
            && self.request_prefix_hash == other.request_prefix_hash
            && self.provider == other.provider
            && self.model == other.model
            && self.tool_schema_hash == other.tool_schema_hash
            && self.native_tool_schema_hash == other.native_tool_schema_hash
    }
}

/// What the comparison is told about the request (`options`).
pub struct GuardOptions<'a> {
    pub provider: &'a str,
    pub model: &'a str,
    pub intent: Option<&'a str>,
    /// `mutationSource`: the source an unexpected break is told under, when the caller names one.
    pub mutation_source: Option<&'a str>,
}

struct Sha256Writer(Sha256);

impl std::fmt::Write for Sha256Writer {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.0.update(s.as_bytes());
        Ok(())
    }
}

struct DualSha256Writer<'a>(&'a mut Sha256, &'a mut Sha256);

impl std::fmt::Write for DualSha256Writer<'_> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        let bytes = s.as_bytes();
        self.0.update(bytes);
        self.1.update(bytes);
        Ok(())
    }
}

/// Zero-clone `Debug` view of a [`Message`] matching its derived `Debug` format with `message_id: None`,
/// `media_taken: None`, `sent_request_tail: false` and `stored_parts: []` so multi-MB payloads are hashed directly without
/// cloning. The tail's mark says how the text after the message is kept apart from it: the message is the one that was sent.
struct MessageDigestView<'a>(&'a Message);

impl std::fmt::Debug for MessageDigestView<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        const EMPTY_STORED_PARTS: [u32; 0] = [];
        let m = self.0;
        let none_id: Option<&str> = None;
        f.debug_struct("Message")
            .field("role", &m.role)
            .field("content", &m.content)
            .field("cache_tier", &m.cache_tier)
            .field("tool_calls", &m.tool_calls)
            .field("tool_call_id", &m.tool_call_id)
            .field("is_error", &m.is_error)
            .field("scoped_cache_source", &m.scoped_cache_source)
            .field("phase", &m.phase)
            .field("thinking_blocks", &m.thinking_blocks)
            .field("assistant_blocks", &m.assistant_blocks)
            .field("native_tool_search", &m.native_tool_search)
            .field("source", &m.source)
            .field("turn_reminder", &m.turn_reminder)
            .field("account_routing", &m.account_routing)
            .field("served_by", &m.served_by)
            .field("replay_account", &m.replay_account)
            .field("gemini_metadata", &m.gemini_metadata)
            .field("media_taken", &none_id)
            .field("sent_request_tail", &false)
            .field("typed", &m.typed)
            .field("message_id", &none_id)
            .field("stored_parts", &EMPTY_STORED_PARTS)
            .field("provider_replay", &m.provider_replay())
            .finish()
    }
}

fn finish_hex(hasher: Sha256) -> String {
    format!("{:x}", hasher.finalize())
}

#[cfg(test)]
std::thread_local! {
    static TEST_DIGEST_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn reset_test_digest_calls() {
    TEST_DIGEST_CALLS.with(|c| c.set(0));
}

#[cfg(test)]
pub(crate) fn test_digest_calls() -> usize {
    TEST_DIGEST_CALLS.with(std::cell::Cell::get)
}

fn message_digest(m: &Message) -> String {
    #[cfg(test)]
    TEST_DIGEST_CALLS.with(|c| c.set(c.get() + 1));
    let mut writer = Sha256Writer(Sha256::new());
    if m.message_id.is_none() && m.media_taken.is_none() && !m.sent_request_tail && m.stored_parts.is_empty() {
        let _ = write!(&mut writer, "{m:?}");
    } else {
        let _ = write!(&mut writer, "{:?}", MessageDigestView(m));
    }
    finish_hex(writer.0)
}

/// Key-order-sensitive JSON equality (`serde_json`'s `Value::PartialEq` ignores object key order
/// even with `preserve_order`, whereas `Debug` formatting and `json_stringify` depend on key order).
pub(crate) fn json_eq_ordered(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Number(a), Value::Number(b)) => a == b,
        (Value::String(a), Value::String(b)) => a == b,
        (Value::Array(a), Value::Array(b)) => a.len() == b.len() && a.iter().zip(b.iter()).all(|(va, vb)| json_eq_ordered(va, vb)),
        (Value::Object(a), Value::Object(b)) => json_map_eq_ordered(a, b),
        _ => false,
    }
}

pub(crate) fn json_map_eq_ordered(a: &Map<String, Value>, b: &Map<String, Value>) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|((ka, va), (kb, vb))| ka == kb && json_eq_ordered(va, vb))
}

pub(crate) fn opt_json_eq_ordered(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(va), Some(vb)) => json_eq_ordered(va, vb),
        _ => false,
    }
}

pub(crate) fn content_eq_ordered(a: &Content, b: &Content) -> bool {
    match (a, b) {
        (Content::Text(a), Content::Text(b)) => a == b,
        (Content::Parts(a), Content::Parts(b)) => {
            a.len() == b.len()
                && a.iter().zip(b.iter()).all(|(pa, pb)| match (pa, pb) {
                    (ContentPart::Text(ta, ma), ContentPart::Text(tb, mb)) => {
                        ta == tb
                            && match (ma, mb) {
                                (None, None) => true,
                                (Some(ma), Some(mb)) => json_map_eq_ordered(ma, mb),
                                _ => false,
                            }
                    }
                    (ContentPart::Image(ia), ContentPart::Image(ib)) => ia == ib,
                    (
                        ContentPart::File { source: sa, mime_type: ma, filename: fa, text: ta },
                        ContentPart::File { source: sb, mime_type: mb, filename: fb, text: tb },
                    ) => sa == sb && ma == mb && fa == fb && ta == tb,
                    (ContentPart::Document { source: sa, title: ta }, ContentPart::Document { source: sb, title: tb }) => {
                        ta == tb
                            && match (sa, sb) {
                                (DocumentSource::Content(va), DocumentSource::Content(vb)) => json_eq_ordered(va, vb),
                                _ => sa == sb,
                            }
                    }
                    _ => false,
                })
        }
        _ => false,
    }
}

pub(crate) fn tool_calls_eq_ordered(a: &[ToolCall], b: &[ToolCall]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .all(|(ca, cb)| ca.id == cb.id && ca.name == cb.name && ca.native_type == cb.native_type && json_eq_ordered(&ca.arguments, &cb.arguments))
}

pub(crate) fn provider_replay_eq_ordered(a: &[Arc<ProviderReplay>], b: &[Arc<ProviderReplay>]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(ra, rb)| ra.owner == rb.owner && json_eq_ordered(&ra.items, &rb.items))
}

pub(crate) fn approx_json_bytes(value: &Value) -> usize {
    match value {
        Value::Null | Value::Bool(_) => 8,
        Value::Number(_) => 16,
        Value::String(s) => s.len().saturating_add(24),
        Value::Array(items) => items.iter().fold(24usize, |acc, v| acc.saturating_add(approx_json_bytes(v))),
        Value::Object(map) => map.iter().fold(48usize, |acc, (k, v)| acc.saturating_add(k.len()).saturating_add(24).saturating_add(approx_json_bytes(v))),
    }
}

pub(crate) fn approx_content_bytes(content: &Content) -> usize {
    match content {
        Content::Text(text) => text.len().saturating_add(24),
        Content::Parts(parts) => parts.iter().fold(24usize, |acc, part| {
            let part_bytes = match part {
                ContentPart::Text(s, meta) => {
                    let meta_bytes = meta.as_ref().map_or(0, |m| {
                        m.iter().fold(0usize, |macc, (k, v)| macc.saturating_add(k.len()).saturating_add(24).saturating_add(approx_json_bytes(v)))
                    });
                    s.len().saturating_add(32).saturating_add(meta_bytes)
                }
                ContentPart::Image(src) => match src {
                    ImageSource::Base64 { data, mime_type, .. } => data.len().saturating_add(mime_type.len()).saturating_add(64),
                    ImageSource::Url(u) | ImageSource::FileId(u) => u.len().saturating_add(32),
                },
                ContentPart::File { source, mime_type, filename, .. } => {
                    let src_len = match source {
                        BinarySource::Base64(s) | BinarySource::AttachmentRef(s) => s.len(),
                    };
                    src_len.saturating_add(mime_type.len()).saturating_add(filename.as_ref().map_or(0, String::len)).saturating_add(64)
                }
                ContentPart::Document { source, title } => {
                    let src_len = match source {
                        DocumentSource::Base64 { media_type, data } => media_type.len().saturating_add(data.len()),
                        DocumentSource::Text { media_type, data } => media_type.as_ref().map_or(0, String::len).saturating_add(data.len()),
                        DocumentSource::Content(v) => approx_json_bytes(v),
                    };
                    src_len.saturating_add(title.as_ref().map_or(0, String::len)).saturating_add(48)
                }
            };
            acc.saturating_add(part_bytes)
        }),
    }
}

pub(crate) fn approx_message_bytes(m: &Message) -> usize {
    std::mem::size_of::<Message>()
        .saturating_add(approx_content_bytes(&m.content))
        .saturating_add(m.tool_calls.iter().fold(0usize, |acc, c| {
            acc.saturating_add(c.id.len())
                .saturating_add(c.name.len())
                .saturating_add(c.native_type.as_ref().map_or(0, String::len))
                .saturating_add(approx_json_bytes(&c.arguments))
                .saturating_add(64)
        }))
        .saturating_add(m.tool_call_id.as_ref().map_or(0, String::len))
        .saturating_add(m.turn_reminder.as_ref().map_or(0, String::len))
        .saturating_add(m.replay_account.as_ref().map_or(0, String::len))
        .saturating_add(m.thinking_blocks.as_ref().map_or(0, approx_json_bytes))
        .saturating_add(m.assistant_blocks.as_ref().map_or(0, approx_json_bytes))
        .saturating_add(m.native_tool_search.as_ref().map_or(0, approx_json_bytes))
        .saturating_add(m.gemini_metadata.as_ref().map_or(0, approx_json_bytes))
        .saturating_add(
            m.provider_replay()
                .iter()
                .fold(0usize, |acc, r| acc.saturating_add(r.owner.as_str().len()).saturating_add(approx_json_bytes(&r.items)).saturating_add(48)),
        )
}

fn same_wire_message(a: &Message, b: &Message) -> bool {
    a.role == b.role
        && a.tool_call_id == b.tool_call_id
        && a.is_error == b.is_error
        && a.cache_tier == b.cache_tier
        && a.scoped_cache_source == b.scoped_cache_source
        && a.phase == b.phase
        && a.source == b.source
        && a.turn_reminder == b.turn_reminder
        && a.account_routing == b.account_routing
        && a.served_by == b.served_by
        && a.replay_account == b.replay_account
        && a.typed == b.typed
        && content_eq_ordered(&a.content, &b.content)
        && tool_calls_eq_ordered(&a.tool_calls, &b.tool_calls)
        && opt_json_eq_ordered(a.thinking_blocks.as_ref(), b.thinking_blocks.as_ref())
        && opt_json_eq_ordered(a.assistant_blocks.as_ref(), b.assistant_blocks.as_ref())
        && opt_json_eq_ordered(a.native_tool_search.as_ref(), b.native_tool_search.as_ref())
        && opt_json_eq_ordered(a.gemini_metadata.as_ref(), b.gemini_metadata.as_ref())
        && provider_replay_eq_ordered(a.provider_replay(), b.provider_replay())
}

const MAX_SETTLED_SNAPSHOT_CACHES: usize = 8;
const MAX_CACHED_MESSAGES_PER_SNAPSHOT: usize = 4_096;
const MAX_SETTLED_SNAPSHOT_CACHE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug)]
struct LeaseInner;

/// Cloneable lease tying a settled [`Snapshot`] to its cached per-message digests.
/// Dropping the last clone unlinks the entry from `SETTLED_SNAPSHOT_CACHES`.
#[derive(Clone, Debug, Default)]
pub struct SettledCacheLease(Option<Arc<LeaseInner>>);

impl Drop for LeaseInner {
    fn drop(&mut self) {
        let removed = {
            let mut caches = SETTLED_SNAPSHOT_CACHES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            caches.iter().position(|entry| std::ptr::eq(entry.lease.as_ptr(), self)).and_then(|index| caches.remove(index))
        };
        drop(removed);
    }
}

struct SettledSnapshotEntry {
    lease: Weak<LeaseInner>,
    entries: Arc<[(Arc<Message>, String, usize)]>,
    approx_bytes: usize,
}

static SETTLED_SNAPSHOT_CACHES: LazyLock<Mutex<VecDeque<SettledSnapshotEntry>>> = LazyLock::new(|| Mutex::new(VecDeque::new()));

fn insert_settled_snapshot(
    caches: &mut VecDeque<SettledSnapshotEntry>,
    entry: SettledSnapshotEntry,
    max_entries: usize,
    max_bytes: usize,
) -> (bool, Vec<SettledSnapshotEntry>) {
    let mut evicted = Vec::new();
    if entry.entries.is_empty() || entry.approx_bytes > max_bytes {
        return (false, evicted);
    }
    caches.push_front(entry);
    let mut total_bytes = caches.iter().fold(0usize, |acc, c| acc.saturating_add(c.approx_bytes));
    while caches.len() > max_entries || (caches.len() > 1 && total_bytes > max_bytes) {
        if let Some(popped) = caches.pop_back() {
            total_bytes = total_bytes.saturating_sub(popped.approx_bytes);
            evicted.push(popped);
        } else {
            break;
        }
    }
    (true, evicted)
}

/// Per-message digest cache carried across request attempts so unchanged prefix messages
/// reuse their SHA-256 digests without re-running `Debug` formatting or hashing.
#[derive(Clone, Default)]
pub struct SnapshotCache {
    entries: Vec<(Arc<Message>, String, usize)>,
    approx_bytes: usize,
}

impl SnapshotCache {
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn entry_weak(&self, index: usize) -> Option<Weak<Message>> {
        self.entries.get(index).map(|(msg, _, _)| Arc::downgrade(msg))
    }

    pub(crate) fn seed_from_settled(&mut self, previous: &Snapshot) {
        let Some(lease) = previous.settled_cache.0.as_ref() else {
            return;
        };
        let found = {
            let caches = SETTLED_SNAPSHOT_CACHES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            caches.iter().find(|entry| std::ptr::eq(entry.lease.as_ptr(), Arc::as_ptr(lease))).map(|entry| (Arc::clone(&entry.entries), entry.approx_bytes))
        };
        if let Some((entries, approx_bytes)) = found {
            self.entries = entries.as_ref().to_vec();
            self.approx_bytes = approx_bytes;
        }
    }

    pub(crate) fn remember_settled(&self) -> SettledCacheLease {
        if self.entries.is_empty() || self.entries.len() > MAX_CACHED_MESSAGES_PER_SNAPSHOT || self.approx_bytes > MAX_SETTLED_SNAPSHOT_CACHE_BYTES {
            return SettledCacheLease::default();
        }
        let lease = Arc::new(LeaseInner);
        let snapshot = SettledSnapshotEntry { lease: Arc::downgrade(&lease), entries: Arc::from(self.entries.as_slice()), approx_bytes: self.approx_bytes };
        let (inserted, evicted) = {
            let mut caches = SETTLED_SNAPSHOT_CACHES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            insert_settled_snapshot(&mut caches, snapshot, MAX_SETTLED_SNAPSHOT_CACHES, MAX_SETTLED_SNAPSHOT_CACHE_BYTES)
        };
        drop(evicted);
        if inserted { SettledCacheLease(Some(lease)) } else { SettledCacheLease::default() }
    }
}

fn is_anthropic(provider: &str) -> bool {
    provider.eq_ignore_ascii_case("anthropic") || provider.eq_ignore_ascii_case("anthropic-oauth")
}

fn snapshot_with_hashes<N: std::fmt::Debug>(message_hashes: Vec<String>, tools: &[ToolDefinition], native: &[N], provider: &str, model: &str) -> Snapshot {
    let anthropic = is_anthropic(provider);
    let relevant: Vec<&ToolDefinition> = tools.iter().filter(|tool| !anthropic || !tool.defer_loading).collect();
    let mut prefix_hasher = Sha256::new();
    prefix_hasher.update(provider.as_bytes());
    prefix_hasher.update(b"\0");
    prefix_hasher.update(model.as_bytes());
    prefix_hasher.update(b"\0");

    let mut tools_hasher = Sha256::new();
    let _ = write!(&mut DualSha256Writer(&mut prefix_hasher, &mut tools_hasher), "{relevant:?}");
    prefix_hasher.update(b"\0");

    let mut native_hasher = Sha256::new();
    let _ = write!(&mut DualSha256Writer(&mut prefix_hasher, &mut native_hasher), "{native:?}");

    Snapshot {
        message_hashes,
        request_prefix_hash: finish_hex(prefix_hasher),
        provider: provider.to_owned(),
        model: model.to_owned(),
        tool_schema_hash: finish_hex(tools_hasher),
        native_tool_schema_hash: finish_hex(native_hasher),
        settled_cache: SettledCacheLease::default(),
    }
}

/// `snapshot(messages, { tools, nativeTools }, options)`: each message's digest, and the request prefix's. An Anthropic
/// request leaves its deferred tools out of the prefix (they load later without moving the cache).
/// The digests cover what a provider is sent (the values' `Debug` form): the core's wire values are not Node's JSON, so a
/// digest is compared with the core's own digests only. A message's id and the stored places of its parts are no part of
/// any wire body and are left out, as Node's `messageDigest` leaves `meta.transcript.messageId` out: a message the run
/// made has no id until its row is stored, so the same message read back from its row would look rewritten.
pub fn snapshot<N: std::fmt::Debug>(messages: &[Message], tools: &[ToolDefinition], native: &[N], provider: &str, model: &str) -> Snapshot {
    let message_hashes = messages.iter().map(message_digest).collect();
    snapshot_with_hashes(message_hashes, tools, native, provider, model)
}

/// Same fingerprint as [`snapshot`], reusing per-message digests from `cache` for indices whose
/// wire message is unchanged and updating `cache` to reflect `messages`.
pub fn snapshot_with_cache<N: std::fmt::Debug>(
    cache: &mut SnapshotCache,
    messages: &[Message],
    tools: &[ToolDefinition],
    native: &[N],
    provider: &str,
    model: &str,
) -> Snapshot {
    let mut next_entries = Vec::with_capacity(messages.len());
    let mut message_hashes = Vec::with_capacity(messages.len());
    let mut next_bytes = 0usize;
    for (i, message) in messages.iter().enumerate() {
        if let Some((cached_msg, cached_hash, cached_bytes)) = cache.entries.get(i)
            && same_wire_message(cached_msg, message)
        {
            next_bytes = next_bytes.saturating_add(*cached_bytes);
            next_entries.push((Arc::clone(cached_msg), cached_hash.clone(), *cached_bytes));
            message_hashes.push(cached_hash.clone());
        } else {
            let digest = message_digest(message);
            let bytes = approx_message_bytes(message).saturating_add(digest.len());
            next_bytes = next_bytes.saturating_add(bytes);
            next_entries.push((Arc::new(message.clone()), digest.clone(), bytes));
            message_hashes.push(digest);
        }
    }
    cache.entries = next_entries;
    cache.approx_bytes = next_bytes;
    snapshot_with_hashes(message_hashes, tools, native, provider, model)
}

fn first_changed_message_index(previous: &[String], next: &[String]) -> Option<usize> {
    let limit = previous.len().min(next.len());
    (0..limit).find(|&i| previous[i] != next[i]).or((next.len() < previous.len()).then_some(next.len()))
}

fn request_prefix_change_reason(previous: &Snapshot, next: &Snapshot) -> &'static str {
    if previous.provider != next.provider {
        "provider_changed"
    } else if previous.model != next.model {
        "model_changed"
    } else if previous.tool_schema_hash != next.tool_schema_hash {
        "tool_schema_changed"
    } else if previous.native_tool_schema_hash != next.native_tool_schema_hash {
        "native_tool_schema_changed"
    } else {
        "request_properties_changed"
    }
}

fn text_or_null(value: Option<&str>) -> Value {
    value.filter(|v| !v.is_empty()).map_or(Value::Null, |v| json!(v))
}

/// `prepareProviderPrefixGuard(previous, …)` over the next request's snapshot: the break it makes, as the details handed to
/// `onCacheBreak`; `None` when the request continues the previous one (or there is none).
pub fn compare(previous: Option<&Snapshot>, next: &Snapshot, options: &GuardOptions<'_>) -> Option<Map<String, Value>> {
    let previous = previous?;
    let (previous_hashes, next_hashes) = (&previous.message_hashes, &next.message_hashes);
    let changed = first_changed_message_index(previous_hashes, next_hashes);
    let request_prefix_changed = previous.request_prefix_hash != next.request_prefix_hash;
    let base = |classification: &str, reason: &str, source: Value, index: Option<usize>, previous_hash: Value, next_hash: Value, prefix_changed: bool| {
        let mut details = Map::new();
        details.insert("classification".into(), json!(classification));
        details.insert("reason".into(), json!(reason));
        details.insert("source".into(), source);
        details.insert("provider".into(), text_or_null(Some(options.provider)));
        details.insert("model".into(), text_or_null(Some(options.model)));
        details.insert("index".into(), index.map_or(Value::Null, |i| json!(i)));
        details.insert("previousCount".into(), json!(previous_hashes.len()));
        details.insert("nextCount".into(), json!(next_hashes.len()));
        details.insert("previousHash".into(), previous_hash);
        details.insert("nextHash".into(), next_hash);
        details.insert("previousRequestPrefixHash".into(), json!(previous.request_prefix_hash));
        details.insert("nextRequestPrefixHash".into(), json!(next.request_prefix_hash));
        details.insert("requestPrefixChanged".into(), json!(prefix_changed));
        details
    };
    let hash_at = |hashes: &[String], index: Option<usize>| index.and_then(|i| hashes.get(i)).map_or(Value::Null, |h| json!(h));
    if let Some(intent) = options.intent.filter(|intent| is_rewrite_intent(intent)) {
        if changed.is_none() && !request_prefix_changed {
            return None;
        }
        return Some(base(
            "intentional",
            intent,
            json!(if intent == TRANSCRIPT_REBUILD { TRANSCRIPT_REBUILD } else { "compaction" }),
            changed,
            hash_at(previous_hashes, changed),
            hash_at(next_hashes, changed),
            request_prefix_changed,
        ));
    }
    let mutation = |kind: &str, index: usize, previous_hash: Value, next_hash: Value| {
        let mut details = base("unexpected", kind, text_or_null(options.mutation_source), Some(index), previous_hash, next_hash, request_prefix_changed);
        // `mutationDetails` names the kind beside the reason.
        details.insert("kind".into(), json!(kind));
        details
    };
    if next_hashes.len() < previous_hashes.len() {
        let index = next_hashes.len();
        return Some(mutation("history_shrink", index, hash_at(previous_hashes, Some(index)), Value::Null));
    }
    if let Some(index) = changed {
        return Some(mutation("message_prefix", index, hash_at(previous_hashes, Some(index)), hash_at(next_hashes, Some(index))));
    }
    if request_prefix_changed {
        return Some(base("intentional", request_prefix_change_reason(previous, next), json!("request_configuration"), None, Value::Null, Value::Null, true));
    }
    None
}

/// The key one break is traced under once per turn (`cacheBreakTracer`).
pub fn trace_key(details: &Map<String, Value>) -> String {
    let part = |key: &str| match details.get(key) {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    };
    ["classification", "reason", "index", "previousHash", "nextHash", "previousRequestPrefixHash", "nextRequestPrefixHash"].map(part).join("|")
}

#[cfg(test)]
mod tests {
    use mixdog_core_api::domain::provider::Content;
    use mixdog_core_api::domain::provider::Role;

    use super::*;

    /// The turn that sent a message it had just made knows it by its place (`#2`); the next turn reads it back from its
    /// stored row under the id the row was given. The provider is sent the same message both times.
    #[test]
    fn a_message_read_back_under_its_stored_id_is_the_message_that_was_sent() {
        let sent_as = |id: &str, text: &str| {
            let mut message = Message::new(Role::Assistant, Content::Text(text.into()));
            message.message_id = Some(id.into());
            snapshot::<()>(&[message], &[], &[], "anthropic", "m")
        };
        let options = GuardOptions { provider: "anthropic", model: "m", intent: None, mutation_source: None };
        assert_eq!(compare(Some(&sent_as("#2", "looking")), &sent_as("msg_1", "looking"), &options), None);
        let rewritten = compare(Some(&sent_as("#2", "looking")), &sent_as("#2", "looked"), &options).expect("another text is another message");
        assert_eq!(rewritten["reason"], "message_prefix");
    }

    #[test]
    fn zero_clone_message_digest_matches_derived_debug_with_id_and_stored_parts_stripped() {
        let mut message = Message::new(Role::Assistant, Content::Text("payload".into()));
        message.is_error = true;
        message.tool_call_id = Some("call_1".into());
        message.turn_reminder = Some("remind".into());
        message.replay_account = Some("acct-1".into());
        message.sent_request_tail = true;
        message.typed = true;
        message.thinking_blocks = Some(json!([{"type": "thinking", "thinking": "x"}]));
        message.assistant_blocks = Some(json!([{"type": "text", "text": "y"}]));
        message.gemini_metadata = Some(json!({"textParts": ["z"]}));
        message.message_id = Some("msg_99".into());
        message.stored_parts = vec![0, 2];
        message.media_taken = Some(json!({"route": "openai/m", "files": []}));

        let mut stripped = message.clone();
        stripped.media_taken = None;
        stripped.message_id = None;
        stripped.sent_request_tail = false;
        stripped.stored_parts = Vec::new();
        let expected_debug = format!("{stripped:?}");
        let view_debug = format!("{:?}", MessageDigestView(&message));
        assert_eq!(view_debug, expected_debug, "MessageDigestView must stay aligned with Message's derived Debug");
        assert_eq!(message_digest(&message), format!("{:x}", Sha256::digest(expected_debug.as_bytes())));
    }

    #[test]
    fn snapshot_with_cache_reuses_unchanged_prefix_and_detects_modifications() {
        let mut cache = SnapshotCache::default();
        let mut msgs = vec![
            Message::new(Role::User, Content::Text("m0".into())),
            Message::new(Role::Assistant, Content::Text("m1".into())),
            Message::new(Role::User, Content::Text("m2".into())),
        ];

        TEST_DIGEST_CALLS.with(|c| c.set(0));
        let s1 = snapshot_with_cache::<()>(&mut cache, &msgs, &[], &[], "anthropic", "m");
        assert_eq!(TEST_DIGEST_CALLS.with(std::cell::Cell::get), 3);
        assert_eq!(s1, snapshot::<()>(&msgs, &[], &[], "anthropic", "m"));

        // Appending one message hashes only the new message.
        msgs.push(Message::new(Role::Assistant, Content::Text("m3".into())));
        TEST_DIGEST_CALLS.with(|c| c.set(0));
        let s2 = snapshot_with_cache::<()>(&mut cache, &msgs, &[], &[], "anthropic", "m");
        assert_eq!(TEST_DIGEST_CALLS.with(std::cell::Cell::get), 1);
        assert_eq!(s2, snapshot::<()>(&msgs, &[], &[], "anthropic", "m"));

        // Non-wire metadata (`message_id`), and the mark of a request's last message, do not invalidate cached digests.
        msgs[1].message_id = Some("stored-1".into());
        msgs[2].sent_request_tail = true;
        TEST_DIGEST_CALLS.with(|c| c.set(0));
        let s3 = snapshot_with_cache::<()>(&mut cache, &msgs, &[], &[], "anthropic", "m");
        assert_eq!(TEST_DIGEST_CALLS.with(std::cell::Cell::get), 0);
        assert_eq!(s3, snapshot::<()>(&msgs, &[], &[], "anthropic", "m"));

        // Modifying earlier wire fields recomputes only the modified indices and matches fresh `snapshot`.
        msgs[1].content = Content::Text("m1-edited".into());
        msgs[2].typed = true;
        TEST_DIGEST_CALLS.with(|c| c.set(0));
        let s4 = snapshot_with_cache::<()>(&mut cache, &msgs, &[], &[], "anthropic", "m");
        assert_eq!(TEST_DIGEST_CALLS.with(std::cell::Cell::get), 2);
        assert_eq!(s4, snapshot::<()>(&msgs, &[], &[], "anthropic", "m"));

        let options = GuardOptions { provider: "anthropic", model: "m", intent: None, mutation_source: None };
        let diff = compare(Some(&s3), &s4, &options).expect("modified prefix must be detected");
        assert_eq!(diff["reason"], "message_prefix");
        assert_eq!(diff["index"], 1);
    }

    #[test]
    fn reordered_json_keys_invalidate_snapshot_cache_and_match_fresh_snapshot() {
        let mut args_ab = Map::new();
        args_ab.insert("alpha".into(), json!(1));
        args_ab.insert("beta".into(), json!(2));
        let mut args_ba = Map::new();
        args_ba.insert("beta".into(), json!(2));
        args_ba.insert("alpha".into(), json!(1));
        let val_ab = Value::Object(args_ab);
        let val_ba = Value::Object(args_ba);
        assert_eq!(val_ab, val_ba, "serde_json::Value::PartialEq ignores object key order");

        let mut assistant = Message::new(Role::Assistant, Content::Text("calling".into()));
        assistant.tool_calls = vec![ToolCall { id: "c1".into(), name: "read".into(), arguments: val_ab, native_type: None }];
        let mut msgs = vec![Message::new(Role::User, Content::Text("go".into())), assistant];

        let mut cache = SnapshotCache::default();
        TEST_DIGEST_CALLS.with(|c| c.set(0));
        let s1 = snapshot_with_cache::<()>(&mut cache, &msgs, &[], &[], "anthropic", "m");
        assert_eq!(TEST_DIGEST_CALLS.with(std::cell::Cell::get), 2);
        assert_eq!(s1, snapshot::<()>(&msgs, &[], &[], "anthropic", "m"));

        msgs[1].tool_calls[0].arguments = val_ba;
        TEST_DIGEST_CALLS.with(|c| c.set(0));
        let s2 = snapshot_with_cache::<()>(&mut cache, &msgs, &[], &[], "anthropic", "m");
        assert_eq!(TEST_DIGEST_CALLS.with(std::cell::Cell::get), 1, "reordered JSON keys must trigger digest recomputation");
        assert_eq!(s2, snapshot::<()>(&msgs, &[], &[], "anthropic", "m"));
        assert_ne!(s1.message_hashes[1], s2.message_hashes[1]);
    }

    #[test]
    fn settled_snapshot_cache_enforces_byte_budget_and_skips_oversized_entries() {
        let make_entry = |tag: &str, approx_bytes: usize| {
            let msg = Arc::new(Message::new(Role::User, Content::Text(tag.into())));
            let weak_msg = Arc::downgrade(&msg);
            let lease = Arc::new(LeaseInner);
            let entry =
                SettledSnapshotEntry { lease: Arc::downgrade(&lease), entries: Arc::from(vec![(msg, format!("hash-{tag}"), approx_bytes)]), approx_bytes };
            (lease, weak_msg, entry)
        };

        let mut caches = VecDeque::new();
        let (_huge_lease, huge_msg, huge_entry) = make_entry("huge", 2_000);
        let (inserted, evicted) = insert_settled_snapshot(&mut caches, huge_entry, 8, 1_000);
        drop(evicted);
        assert!(!inserted);
        assert!(caches.is_empty());
        assert!(huge_msg.upgrade().is_none(), "oversized entry must not retain messages");

        let (l1, w1, e1) = make_entry("s1", 400);
        let (l2, w2, e2) = make_entry("s2", 400);
        let (l3, w3, e3) = make_entry("s3", 400);
        assert!(insert_settled_snapshot(&mut caches, e1, 8, 1_000).0);
        assert!(insert_settled_snapshot(&mut caches, e2, 8, 1_000).0);
        let (inserted, evicted) = insert_settled_snapshot(&mut caches, e3, 8, 1_000);
        drop(evicted);
        assert!(inserted);
        assert_eq!(caches.len(), 2);
        let total: usize = caches.iter().map(|c| c.approx_bytes).sum();
        assert!(total <= 1_000, "retained bytes {total} exceeded budget");
        assert_eq!(caches[0].entries[0].1, "hash-s3");
        assert_eq!(caches[1].entries[0].1, "hash-s2");
        assert!(w1.upgrade().is_none(), "evicted entry must drop its Arc<Message> even while its lease handle still lives");
        assert!(w2.upgrade().is_some());
        assert!(w3.upgrade().is_some());
        drop(l1);

        let (_l4, w4, e4) = make_entry("s4", 400);
        let (inserted, evicted) = insert_settled_snapshot(&mut caches, e4, 2, 10_000);
        drop(evicted);
        assert!(inserted);
        assert_eq!(caches.len(), 2);
        assert!(w2.upgrade().is_none());
        assert!(w3.upgrade().is_some());
        assert!(w4.upgrade().is_some());
        drop((l2, l3));
    }

    #[test]
    fn settled_snapshot_lease_seeds_while_held_unlinks_on_last_drop_and_ignores_equality() {
        let mut msgs = vec![Message::new(Role::User, Content::Text("lease-m0".into())), Message::new(Role::Assistant, Content::Text("lease-m1".into()))];
        let mut cache = SnapshotCache::default();
        TEST_DIGEST_CALLS.with(|c| c.set(0));
        let mut settled = snapshot_with_cache::<()>(&mut cache, &msgs, &[], &[], "anthropic", "m");
        assert_eq!(TEST_DIGEST_CALLS.with(std::cell::Cell::get), 2);
        let weak_m0 = Arc::downgrade(&cache.entries[0].0);
        let weak_m1 = Arc::downgrade(&cache.entries[1].0);

        settled.settled_cache = cache.remember_settled();
        drop(cache);
        assert!(weak_m0.upgrade().is_some() && weak_m1.upgrade().is_some(), "settled lease keeps cached messages live");

        // Lease is excluded from Snapshot fingerprint equality.
        let unleased = snapshot::<()>(&msgs, &[], &[], "anthropic", "m");
        assert_eq!(settled, unleased);

        // An unleased snapshot with identical hashes must not seed from another lease.
        let mut unseeded = SnapshotCache::default();
        unseeded.seed_from_settled(&unleased);
        assert!(unseeded.is_empty());

        // Cloning the snapshot keeps the lease alive across drops and seeds cross-turn digest reuse.
        let cloned = settled.clone();
        drop(settled);
        assert!(weak_m0.upgrade().is_some() && weak_m1.upgrade().is_some(), "cloned snapshot still owns the lease");

        msgs.push(Message::new(Role::User, Content::Text("lease-m2".into())));
        let mut next_cache = SnapshotCache::default();
        next_cache.seed_from_settled(&cloned);
        TEST_DIGEST_CALLS.with(|c| c.set(0));
        let next = snapshot_with_cache::<()>(&mut next_cache, &msgs, &[], &[], "anthropic", "m");
        assert_eq!(TEST_DIGEST_CALLS.with(std::cell::Cell::get), 1, "seeded turn digests only the newly appended message");
        assert_eq!(next, snapshot::<()>(&msgs, &[], &[], "anthropic", "m"));
        drop(next_cache);

        // Dropping the last snapshot clone unlinks the settled entry and releases its Arc<Message> immediately.
        drop(cloned);
        assert!(weak_m0.upgrade().is_none() && weak_m1.upgrade().is_none(), "last lease drop must release settled message bodies");
    }
}
