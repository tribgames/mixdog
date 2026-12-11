//! The project graph a `code_graph` query answers from: one node per indexed source file,
//! built from `mixdog-graph`'s parse (symbols, call sites, tokens, raw imports) and the
//! import edges resolved over the indexed file set.
#![allow(clippy::disallowed_methods, reason = "blocking filesystem reads; the whole call runs on the graph helper's build thread (engine::GraphEngine::query)")]

use std::collections::{HashMap, HashSet};
use std::hash::BuildHasher as _;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use mixdog_graph::calls::CallInfo;
use mixdog_graph::lang::{lang_for, lang_static};
use mixdog_graph::outline;
use mixdog_graph::resolve::{
    GraphIndex, ImportRecord, ObservedInput, build_graph_index_observing, extract_top_level_types, resolve_forward_with_index, resolve_record_imports,
};
use mixdog_graph::scan_lang::{ScanLang, scan_lang_for_path};
use mixdog_graph::{MAX_FILE_BYTES, walk_classified_files_and_dirs};
use rayon::prelude::*;
use sha2::{Digest, Sha256};

use super::cache::{CANCELLED_ERR, GraphCache, Ledger, Receipts, check_cancelled, is_cancelled};
use super::roots::{identity_key, path_key};
use super::store::{DecodedCalls, DecodedRecord, DecodedTokens, PersistDelta};
use super::symbols::{CompactCall, CompactCalls, Sym, Symbols, TokenCounts, pack_raw_calls};

// File versions. A file's *discovery* fingerprint is `(size, mtime_ns)`: a file whose fingerprint equals the one a record
// was made at is not read again (nobody hashes unchanged files). Session writes record a ledger revision (`note_identities`)
// so same-stamp writes are still re-parsed; when a query reads a file's source or targets an explicit file anchor, that
// file's digest is verified against disk and a mismatch re-parses only that file. A disk record written by another lifetime
// of the ledger saw none of this lifetime's notices: its source is read and digested once before the record is reused.

/// SHA-256 of a file's bytes: the version of what a record was parsed from.
pub(super) fn digest_of(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

#[cfg(test)]
pub(super) fn digest_hex(digest: &[u8; 32]) -> String {
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// The digest a cached record carries; `None` for a record written without one (it is parsed again).
#[cfg(test)]
pub(super) fn digest_from_hex(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (at, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(hex.get(at * 2..at * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

/// What the parse of one file yields. A record is immutable and shared (`Arc`) by every generation of the graph that
/// holds the file unchanged: a refresh carries it over without copying it.
pub(super) struct Record {
    pub rel: String,
    pub lang: &'static str,
    pub scan_lang: Option<ScanLang>,
    /// Why the file is in the graph unindexed (`parseError`): empty for an indexed file. The
    /// only failure is a source that does not decode (the native build's `decode_source_text`).
    pub parse_error: String,
    pub symbols: Symbols,
    pub raw_imports: Vec<String>,
    /// java/kotlin `package` (`packageName`): the import index's package members and the prefix of its FQCNs.
    pub package_name: String,
    /// csharp `namespace` (`namespaceName`): the import index's namespace members.
    pub namespace_name: String,
    /// go `package` clause (`goPackageName`): the resolver does not read it; it is counted in the node's bytes.
    pub go_package_name: String,
    /// java/kotlin `topLevelTypes` word scan: the type names of the import index's FQCNs.
    pub top_level_types: Vec<String>,
    /// Sorted unique identifier tokens, as ids into the graph's word table (`Origin::intern`).
    pub tokens: Box<[u32]>,
    /// Exact `KindRole::Identifier` node counts parallel to `tokens`.
    pub token_counts: TokenCounts,
    /// Compact index-time call sites (12 B/call), sorted by `(callee_word_id, line, col)`;
    /// `None` means no call extraction ran for this file (unknown, not "no calls").
    pub calls: Option<CompactCalls>,
    /// The Node-model bytes of the file's call sites; `None`: no call extraction ran for this file (unknown, not "no
    /// calls").
    pub calls_bytes: Option<u64>,
    /// True when the file contains a `pub use` (Rust) or `export ... from` (JS/TS) re-export
    /// statement; allows `exposing_files` to skip non-barrel importers without reading disk.
    pub has_reexports: bool,
    /// Size and modification time (ns since the epoch) the file had when its bytes were read: the signature a later
    /// inventory is compared with, and the cache's signature for reusing the record.
    pub fingerprint: Option<(u64, u64)>,
    /// SHA-256 of the exact bytes this record was parsed from.
    pub digest: [u8; 32],
    /// The wall clock (ms since the epoch) just before those bytes were read; 0: unknown. A file whose modification time
    /// is well before it was not rewritten since without its stamp changing ([`settled`]).
    pub read_at_ms: u64,
    /// Estimated heap bytes of the record (no source text is held).
    pub weight: u64,
    /// The word table `tokens` and `calls` index into: a record gives its words back when the last generation holding it is gone.
    words: Arc<Mutex<Words>>,
}

impl Drop for Record {
    fn drop(&mut self) {
        let mut words = self.words.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for &id in self.tokens.iter() {
            words.release(id);
        }
        if let Some(calls) = &self.calls {
            for &id in calls.callees() {
                words.release(id);
            }
        }
    }
}

impl Record {
    fn weigh(mut self) -> Self {
        let strings = |items: &[String]| items.iter().map(|s| 24 + s.len() as u64).sum::<u64>();
        self.raw_imports.shrink_to_fit();
        self.top_level_types.shrink_to_fit();
        let symbols = self.symbols.heap_bytes();
        self.weight = (std::mem::size_of::<Record>()
            + self.rel.len()
            + self.parse_error.len()
            + self.package_name.len()
            + self.namespace_name.len()
            + self.go_package_name.len()) as u64
            + symbols
            + strings(&self.raw_imports)
            + strings(&self.top_level_types)
            + 4 * self.tokens.len() as u64
            + self.token_counts.heap_bytes()
            + self.calls.as_ref().map_or(0, CompactCalls::heap_bytes);
        self
    }
}

/// One file in one generation of a graph: the shared record, the generation's own origin (so a read that finds the file
/// changed marks this generation and no other) and the edges linked for this generation.
pub(super) struct Node {
    record: Arc<Record>,
    /// Where this file's source is read from when a query needs it: nodes keep no text.
    origin: Arc<Origin>,
    /// Rels of the indexed files this file imports, in import order.
    pub resolved_imports: Vec<String>,
    /// The runtime caches of the resident graph this node belongs to: a read of its source enters them at once, as
    /// Node's source accessors fill `_sourceTextCache` / `_sourceLinesCache` / `_maskedLinesCache` where they read.
    runtime: OnceLock<Lookups>,
}

impl std::ops::Deref for Node {
    type Target = Record;

    fn deref(&self) -> &Record {
        &self.record
    }
}

fn rel_of(root: &Path, path: &Path) -> Option<String> {
    Some(path.strip_prefix(root).ok()?.to_string_lossy().replace('\\', "/"))
}

/// What a graph's nodes read their source through: the project root, and whether a read found a file no longer as
/// the graph was built from it.
pub(super) struct Origin {
    root: PathBuf,
    /// Canonicalized `root` computed once per project lifetime so `open_source` avoids calling
    /// `canonical(root)` on every file read.
    canonical_root: PathBuf,
    stale: AtomicBool,
    stale_files: Mutex<Vec<String>>,
    /// Shared by every generation of one root: records carry ids into it, so a carried record stays valid.
    words: Arc<Mutex<Words>>,
    /// Where a source that is not what its record was parsed from is reported: the ledger keeps it (surviving the graph's
    /// eviction) until a refresh processes that revision.
    invalid: Option<Arc<Ledger>>,
}

/// Every distinct token in use once, with how many records hold it; a record's tokens are ids into it. A token no record
/// holds any more is removed and its id reused, so the table follows what is live, not what ever was. The texts sit in
/// one string, which is compacted once most of it is texts no longer held; the lookup table holds ids only.
#[derive(Default)]
struct Words {
    text: String,
    /// Where each id's text sits in `text`; empty for a free id.
    spans: Vec<(u32, u32)>,
    refs: Vec<u32>,
    free: Vec<u32>,
    ids: hashbrown::HashTable<u32>,
    hasher: hashbrown::DefaultHashBuilder,
    /// Bytes of `text` no id points at.
    dead: usize,
}

fn word_in<'a>(text: &'a str, spans: &[(u32, u32)], id: u32) -> &'a str {
    let (at, len) = spans[id as usize];
    &text[at as usize..(at + len) as usize]
}

impl Words {
    fn word(&self, id: u32) -> &str {
        word_in(&self.text, &self.spans, id)
    }

    fn id_of(&self, token: &str) -> Option<u32> {
        self.ids.find(self.hasher.hash_one(token), |&id| self.word(id) == token).copied()
    }

    fn acquire(&mut self, token: &str) -> u32 {
        self.acquire_n(token, 1)
    }

    fn acquire_n(&mut self, token: &str, count: u32) -> u32 {
        let hash = self.hasher.hash_one(token);
        if let Some(&id) = self.ids.find(hash, |&id| word_in(&self.text, &self.spans, id) == token) {
            self.refs[id as usize] += count;
            return id;
        }
        let span = (self.text.len() as u32, token.len() as u32);
        self.text.push_str(token);
        let id = match self.free.pop() {
            Some(id) => {
                self.spans[id as usize] = span;
                self.refs[id as usize] = count;
                id
            }
            None => {
                self.spans.push(span);
                self.refs.push(count);
                (self.spans.len() - 1) as u32
            }
        };
        let Self { text, spans, ids, hasher, .. } = self;
        ids.insert_unique(hash, id, |&id| hasher.hash_one(word_in(text, spans, id)));
        id
    }

    fn release(&mut self, id: u32) {
        let refs = &mut self.refs[id as usize];
        if *refs == 0 {
            return;
        }
        *refs -= 1;
        if *refs > 0 {
            return;
        }
        let hash = self.hasher.hash_one(self.word(id));
        if let Ok(entry) = self.ids.find_entry(hash, |&held| held == id) {
            entry.remove();
        }
        self.dead += self.spans[id as usize].1 as usize;
        self.spans[id as usize] = (0, 0);
        self.free.push(id);
        if self.dead > 64 * 1024 && self.dead * 2 > self.text.len() {
            self.compact();
        }
    }

    /// Drops the texts no id holds; ids, and so the lookup table, stay as they are.
    fn compact(&mut self) {
        let mut text = String::with_capacity(self.text.len() - self.dead);
        for span in &mut self.spans {
            if span.1 > 0 {
                let at = text.len() as u32;
                text.push_str(&self.text[span.0 as usize..(span.0 + span.1) as usize]);
                *span = (at, span.1);
            }
        }
        self.text = text;
        self.dead = 0;
    }

    /// Gives back the room the buffers grew into: a generation's records are all interned by now.
    fn settle(&mut self) {
        self.text.shrink_to_fit();
        self.spans.shrink_to_fit();
        self.refs.shrink_to_fit();
        self.free.shrink_to_fit();
    }

    /// Heap held: the texts, the per-id spans and counts, and the lookup table's id slots and control bytes.
    fn heap_bytes(&self) -> u64 {
        (self.text.capacity() + 8 * self.spans.capacity() + 4 * (self.refs.capacity() + self.free.capacity()) + self.ids.allocation_size()) as u64
    }

    /// Bulk-interns `base_words` with precomputed reference counts in one lock acquisition,
    /// returning `(remap, is_identity)` so streamed cold-load records avoid per-file mutex locking
    /// and per-token hashing.
    fn bulk_acquire(&mut self, base_words: &[String], ref_counts: &[u32]) -> (Vec<u32>, bool) {
        let mut remap = vec![u32::MAX; base_words.len()];
        let mut is_identity = true;
        if self.spans.is_empty() {
            let live_count = ref_counts.iter().filter(|&&c| c > 0).count();
            let text_bytes: usize = base_words.iter().zip(ref_counts).filter(|&(_, &c)| c > 0).map(|(w, _)| w.len()).sum();
            self.text.reserve(text_bytes);
            self.spans.reserve(live_count);
            self.refs.reserve(live_count);
            self.ids.reserve(live_count, |_| 0);
            for (old_id, (word, &count)) in base_words.iter().zip(ref_counts).enumerate() {
                if count == 0 {
                    is_identity = false;
                    continue;
                }
                let hash = self.hasher.hash_one(word.as_str());
                let new_id = self.spans.len() as u32;
                let span = (self.text.len() as u32, word.len() as u32);
                self.text.push_str(word);
                self.spans.push(span);
                self.refs.push(count);
                let Self { text, spans, ids, hasher, .. } = self;
                ids.insert_unique(hash, new_id, |&id| hasher.hash_one(word_in(text, spans, id)));
                remap[old_id] = new_id;
                if new_id as usize != old_id {
                    is_identity = false;
                }
            }
            return (remap, is_identity);
        }
        for (old_id, (word, &count)) in base_words.iter().zip(ref_counts).enumerate() {
            if count == 0 {
                is_identity = false;
                continue;
            }
            let new_id = self.acquire(word);
            if count > 1 {
                self.refs[new_id as usize] += count - 1;
            }
            remap[old_id] = new_id;
            if new_id as usize != old_id {
                is_identity = false;
            }
        }
        (remap, is_identity)
    }
}

/// The graph's words as they were when it was taken, by token id: a token no record holds reads as empty.
pub(super) struct WordTable {
    text: String,
    spans: Vec<(u32, u32)>,
}

impl WordTable {
    pub fn get(&self, id: u32) -> &str {
        word_in(&self.text, &self.spans, id)
    }

    pub fn slot_count(&self) -> usize {
        self.spans.len()
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.spans.len()
    }

    #[cfg(test)]
    pub fn iter(&self) -> impl Iterator<Item = &str> {
        (0..self.spans.len() as u32).map(|id| self.get(id))
    }
}

impl Origin {
    fn new(root: &Path, invalid: Option<Arc<Ledger>>) -> Arc<Self> {
        let canonical_root = mixdog_workspace::pathguard::canonical(root).unwrap_or_else(|_| root.to_path_buf());
        Arc::new(Self {
            root: root.to_path_buf(),
            canonical_root,
            stale: AtomicBool::new(false),
            stale_files: Mutex::default(),
            words: Arc::default(),
            invalid,
        })
    }

    /// The origin of the next generation: the same root and words, a stale mark of its own (a read that found a file
    /// changed under an older generation must not condemn this one).
    fn successor(&self) -> Arc<Self> {
        Arc::new(Self {
            root: self.root.clone(),
            canonical_root: self.canonical_root.clone(),
            stale: AtomicBool::new(false),
            stale_files: Mutex::default(),
            words: self.words.clone(),
            invalid: self.invalid.clone(),
        })
    }

    fn words(&self) -> std::sync::MutexGuard<'_, Words> {
        self.words.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn mark_stale(&self, rel: &str) {
        self.stale.store(true, Ordering::SeqCst);
        let mut files = self.stale_files.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !files.iter().any(|seen| seen == rel) {
            files.push(rel.to_owned());
        }
        drop(files);
        self.invalidate(rel);
    }

    /// A source read for `rel` was not what its record was parsed from: a new revision of the file in the ledger, so the
    /// next refresh parses it.
    fn invalidate(&self, rel: &str) {
        let Some(ledger) = &self.invalid else { return };
        match identity_key(&self.root.join(rel)) {
            Ok(identity) => {
                ledger.note(&identity);
            }
            Err(why) => {
                ledger.note(Ledger::UNKNOWN);
                tracing::warn!(target: "code_graph", file = rel, reason = %why, "code_graph: the file has no resolvable identity; every root parses its files again once");
            }
        }
    }

    /// Interns tokens + parallel `token_counts` under an already-locked `Words` table.
    fn intern_tokens_with_counts_locked(words: &mut Words, tokens: &[String], counts: &TokenCounts) -> (Box<[u32]>, TokenCounts) {
        let mut pairs: Vec<(u32, u32)> = tokens.iter().enumerate().map(|(i, tok)| (words.acquire(tok), counts.get(i))).collect();
        pairs.sort_unstable_by_key(|&(id, _)| id);
        let mut ids = Vec::with_capacity(pairs.len());
        let mut raw_counts: Vec<u32> = Vec::with_capacity(pairs.len());
        for (id, cnt) in pairs {
            if ids.last().copied() == Some(id) {
                words.release(id);
                if let Some(last) = raw_counts.last_mut() {
                    *last = (*last).max(cnt);
                }
            } else {
                ids.push(id);
                raw_counts.push(cnt);
            }
        }
        (ids.into_boxed_slice(), TokenCounts::from_counts(&raw_counts))
    }

    /// Interns `.cglog` delta call groups into `CompactCalls` under an already-locked `Words` table.
    fn intern_delta_calls_locked(words: &mut Words, groups: Vec<(String, Vec<CompactCall>)>) -> CompactCalls {
        let total: usize = groups.iter().map(|(_, cs)| cs.len()).sum();
        let mut entries = Vec::with_capacity(total);
        for (name, calls) in groups {
            for mut c in calls {
                c.callee = words.acquire(&name);
                entries.push(c);
            }
        }
        CompactCalls::from_entries(entries)
    }

    /// Interns pre-packed `(callee_name, packed_u64)` calls sorted by `callee_name`, performing
    /// one word-table lookup per unique callee in the file.
    fn intern_packed_calls_locked(words: &mut Words, calls: &[(String, u64)]) -> CompactCalls {
        let mut entries = Vec::with_capacity(calls.len());
        let mut i = 0usize;
        while i < calls.len() {
            let name = calls[i].0.as_str();
            let mut end = i + 1;
            while end < calls.len() && calls[end].0 == name {
                end += 1;
            }
            let callee = words.acquire_n(name, (end - i) as u32);
            for &(_, packed) in &calls[i..end] {
                entries.push((callee, packed));
            }
            i = end;
        }
        CompactCalls::from_packed_entries(entries)
    }

    /// Bulk-interns a snapshot's shared word table with precomputed reference counts.
    fn bulk_intern_base(&self, base_words: &[String], ref_counts: &[u32]) -> (Vec<u32>, bool) {
        self.words().bulk_acquire(base_words, ref_counts)
    }

    /// Looks up one word's current id in a single lock acquisition.
    fn token_id(&self, name: &str) -> Option<u32> {
        self.words().id_of(name)
    }
}

/// A file's source as a query reads it: the text, and its lines once something asks for them.
pub(super) struct Source {
    text: String,
    lines: OnceLock<Vec<String>>,
}

impl Source {
    fn new(text: String) -> Self {
        Self { text, lines: OnceLock::new() }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn lines(&self) -> &[String] {
        self.lines.get_or_init(|| split_lines(&self.text))
    }
}

#[cfg(test)]
thread_local! {
    /// How many of the calling thread's next disk reads of a source act as if the file had changed meanwhile.
    pub(super) static FORCED_MISMATCHES: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(super) fn has_forced_mismatches() -> bool {
    FORCED_MISMATCHES.with(|left| left.get() > 0)
}

#[cfg(not(test))]
pub(super) fn has_forced_mismatches() -> bool {
    false
}

#[cfg(test)]
fn forced_mismatch() -> bool {
    FORCED_MISMATCHES.with(|left| {
        let forced = left.get() > 0;
        left.set(left.get().saturating_sub(1));
        forced
    })
}

#[cfg(not(test))]
fn forced_mismatch() -> bool {
    false
}

pub(super) fn split_lines(text: &str) -> Vec<String> {
    text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l).to_string()).collect()
}

/// Node's runtime caches of a resident graph (graph-model.mjs:150 `GRAPH_RUNTIME_CACHE_KEYS`) as the casing hint and
/// the memory budget see them.
#[derive(Default)]
pub(super) struct Runtime {
    /// `_symbolTokenIndex` keys (`<language|*>|<name>`) in first-lookup order, every name a query has looked up in
    /// this graph, found or not, with the bytes of its entry (the key and its candidate rels).
    pub keys: Vec<(String, u64)>,
    /// Rels whose source a query read, with the bytes of their `_sourceTextCache`, `_sourceLinesCache` and
    /// `_maskedLinesCache` entries.
    pub sources: HashMap<String, u64>,
    /// The graph's token index (symbol-index.mjs `_tokenIndexes`) is built: every query awaits it, and the runtime
    /// cache clear leaves it.
    pub queried: bool,
}

const RUNTIME_CACHE_KEYS: [&str; 6] =
    ["_referenceSearchCache", "_keywordSearchCache", "_maskedLinesCache", "_sourceLinesCache", "_sourceTextCache", "_symbolTokenIndex"];

impl Runtime {
    /// graph-model.mjs:204 `_estimateGraphRetainedBytes` over the runtime caches: each key and its Map
    /// (`_estimateRuntimeCacheBytes`, graph-model.mjs:240).
    pub fn cache_bytes(&self) -> u64 {
        let maps: u64 = RUNTIME_CACHE_KEYS.iter().map(|k| 8 + js_str(k) + 48).sum();
        maps + self.keys.iter().map(|(_, b)| b).sum::<u64>() + self.sources.values().sum::<u64>()
    }

    /// graph-model.mjs:285 `_clearGraphRuntimeCaches`.
    pub fn clear(&mut self) {
        self.keys.clear();
        self.sources.clear();
    }
}

pub(super) type Lookups = std::sync::Arc<std::sync::Mutex<Runtime>>;

/// `_estimateValueBytes` (graph-model.mjs:249) of a string: 16 + 2 per UTF-16 unit.
pub(super) fn js_str(s: &str) -> u64 {
    js_units(s.encode_utf16().count())
}

fn js_units(n: usize) -> u64 {
    16 + 2 * n as u64
}

/// `_estimateValueBytes` of an array of strings.
fn js_strings<'a>(items: impl IntoIterator<Item = &'a str>) -> u64 {
    items.into_iter().map(|s| 8 + js_str(s)).sum::<u64>() + 24
}

/// `_estimateValueBytes` of a JSON value as Node holds it parsed: what [`symbol_bytes`] and [`call_bytes`] count directly.
#[cfg(test)]
fn js_value(value: &serde_json::Value) -> u64 {
    match value {
        serde_json::Value::Null => 0,
        serde_json::Value::Bool(_) => 4,
        serde_json::Value::Number(_) => 8,
        serde_json::Value::String(s) => js_str(s),
        serde_json::Value::Array(items) => 24 + items.iter().map(|v| 8 + js_value(v)).sum::<u64>(),
        serde_json::Value::Object(map) => 48 + map.iter().map(|(k, v)| 8 + js_str(k) + js_value(v)).sum::<u64>(),
    }
}

/// One own property of an object: its slot, its key and its value.
fn field(key: &str, value: u64) -> u64 {
    8 + js_str(key) + value
}

/// `js_value` of a symbol as it serializes (an object of its set members), counted off the symbol itself: a value tree
/// built per symbol only to be measured was most of what indexing a tree allocated.
fn symbol_bytes(symbol: &Sym<'_>) -> u64 {
    let mut bytes = 48
        + field("name", js_str(symbol.name))
        + field("kind", js_str(symbol.kind))
        + field("startLine", 8)
        + field("endLine", 8)
        + field("startCol", 8)
        + field("endCol", 8);
    if symbol.exported {
        bytes += field("exported", 4);
    }
    if !symbol.sig.is_empty() {
        bytes += field("sig", js_str(symbol.sig));
    }
    if !symbol.parent.is_empty() {
        bytes += field("parent", js_str(symbol.parent));
    }
    if !symbol.owner.is_empty() {
        bytes += field("owner", js_str(symbol.owner));
    }
    bytes
}

/// `js_value` of a call as it serializes (the tuple of name, line, column, kind code, receiver and enclosing symbol).
fn call_bytes(call: &CallInfo) -> u64 {
    24 + 6 * 8 + js_str(&call.name) + 3 * 8 + js_str(&call.recv) + js_str(&call.in_symbol)
}

#[cfg(test)]
mod measured_tests {
    use super::*;

    /// The counted sizes are the sizes of the serialized values, member for member.
    #[test]
    fn a_symbol_and_a_call_measure_as_their_serialized_values() {
        let of = |value: serde_json::Value| js_value(&value);
        let mut symbol = mixdog_graph::outline::SymbolInfo {
            name: "읽기".into(),
            kind: "function",
            start_line: 3,
            end_line: 9,
            start_col: 1,
            end_col: 2,
            exported: false,
            sig: String::new(),
            parent: String::new(),
            owner: String::new(),
        };
        assert_eq!(symbol_bytes(&Sym::from(&symbol)), of(serde_json::to_value(&symbol).unwrap()));
        symbol.exported = true;
        symbol.sig = "pub fn 읽기(path: &Path) -> io::Result<String>".into();
        symbol.parent = "Store".into();
        symbol.owner = "crate::Store".into();
        assert_eq!(symbol_bytes(&Sym::from(&symbol)), of(serde_json::to_value(&symbol).unwrap()));
        for (recv, in_symbol, kind) in [("", "", "call"), ("self.store", "Store", "method"), ("", "main", "new")] {
            let call = CallInfo { name: "open😀".into(), line: 12, col: 4, end_col: 9, kind, recv: recv.into(), in_symbol: in_symbol.into() };
            assert_eq!(call_bytes(&call), of(serde_json::to_value(&call).unwrap()));
        }
    }
}

/// The source-cache entries Node keeps for a file it read (`{ fingerprint, text }` and `{ fingerprint, lines }` twice),
/// each with its Map slot and key. The lines are counted off the text (`text.split(/\r?\n/)`: one line per `\n` plus
/// the last, each `\r\n` or `\n` dropped), not split again.
fn source_entry_bytes(rel: &str, text: &str) -> u64 {
    let slot = 24 + js_str(rel);
    let fingerprint = field("fingerprint", js_units(16));
    let text_units = text.encode_utf16().count() as u64;
    let breaks = text.matches('\n').count() as u64;
    let carriage = text.matches("\r\n").count() as u64;
    let lines_units = text_units - breaks - carriage;
    let lines_bytes = 24 + (breaks + 1) * (8 + 16) + 2 * lines_units;
    let text = slot + 48 + fingerprint + field("text", js_str(text));
    let lines = slot + 48 + fingerprint + field("lines", lines_bytes);
    text + 2 * lines
}

/// Node's graph signature (`<sha1 hex>#calls2`) and record schema version.
const SIGNATURE_UNITS: usize = 47;
const SCHEMA_VERSION: &str = "sym-record-v2-unified-kinds";

/// CSR inverted index mapping each dense `word_id` to the sorted slice of `node_idx`es carrying it.
struct TokenIndex {
    offsets: Box<[u32]>,
    postings: Box<[u32]>,
}

impl TokenIndex {
    fn build(nodes: &[Node], slot_count: usize) -> Self {
        let mut counts = vec![0u32; slot_count];
        for node in nodes {
            for &id in node.tokens.iter() {
                if (id as usize) < slot_count {
                    counts[id as usize] += 1;
                }
            }
        }
        let mut offsets = vec![0u32; slot_count + 1];
        let mut total = 0u32;
        for (i, &c) in counts.iter().enumerate() {
            offsets[i] = total;
            total += c;
        }
        offsets[slot_count] = total;
        let mut postings = vec![0u32; total as usize];
        let mut cursor = offsets[..slot_count].to_vec();
        for (node_idx, node) in nodes.iter().enumerate() {
            for &id in node.tokens.iter() {
                let slot = id as usize;
                if slot < slot_count {
                    postings[cursor[slot] as usize] = node_idx as u32;
                    cursor[slot] += 1;
                }
            }
        }
        Self { offsets: offsets.into_boxed_slice(), postings: postings.into_boxed_slice() }
    }

    fn postings(&self, id: u32) -> &[u32] {
        let slot = id as usize;
        if slot + 1 >= self.offsets.len() {
            return &[];
        }
        &self.postings[self.offsets[slot] as usize..self.offsets[slot + 1] as usize]
    }

    fn count(&self, id: usize) -> u32 {
        if id + 1 >= self.offsets.len() {
            return 0;
        }
        self.offsets[id + 1] - self.offsets[id]
    }

    fn heap_bytes(&self) -> u64 {
        (4 * (self.offsets.len() + self.postings.len())) as u64
    }
}

/// CSR reverse call-edge index mapping each dense `callee_word_id` to the sorted slice of
/// `node_idx`es that contain at least one `CompactCall` targeting that callee.
struct CallIndex {
    offsets: Box<[u32]>,
    postings: Box<[u32]>,
}

impl CallIndex {
    fn build(nodes: &[Node], slot_count: usize) -> Self {
        let mut counts = vec![0u32; slot_count];
        for node in nodes {
            let Some(calls) = &node.calls else { continue };
            let mut prev = u32::MAX;
            for &id in calls.callees() {
                if id == prev {
                    continue;
                }
                prev = id;
                if (id as usize) < slot_count {
                    counts[id as usize] += 1;
                }
            }
        }
        let mut offsets = vec![0u32; slot_count + 1];
        let mut total = 0u32;
        for (i, &c) in counts.iter().enumerate() {
            offsets[i] = total;
            total += c;
        }
        offsets[slot_count] = total;
        let mut postings = vec![0u32; total as usize];
        let mut cursor = offsets[..slot_count].to_vec();
        for (node_idx, node) in nodes.iter().enumerate() {
            let Some(calls) = &node.calls else { continue };
            let mut prev = u32::MAX;
            for &id in calls.callees() {
                if id == prev {
                    continue;
                }
                prev = id;
                let slot = id as usize;
                if slot < slot_count {
                    postings[cursor[slot] as usize] = node_idx as u32;
                    cursor[slot] += 1;
                }
            }
        }
        Self { offsets: offsets.into_boxed_slice(), postings: postings.into_boxed_slice() }
    }

    fn postings(&self, id: u32) -> &[u32] {
        let slot = id as usize;
        if slot + 1 >= self.offsets.len() {
            return &[];
        }
        &self.postings[self.offsets[slot] as usize..self.offsets[slot + 1] as usize]
    }

    fn heap_bytes(&self) -> u64 {
        (4 * (self.offsets.len() + self.postings.len())) as u64
    }
}

type FileStamp = (u64, u64);
type IgnoreFileStamp = (PathBuf, Option<FileStamp>);
type PerDirScan = (Vec<PathBuf>, Vec<IgnoreFileStamp>, Option<[u8; 32]>);

fn ignored_names_digest(names: &mut [Vec<u8>]) -> Option<[u8; 32]> {
    if names.is_empty() {
        return None;
    }
    names.sort_unstable();
    let mut hasher = Sha256::new();
    hasher.update((names.len() as u64).to_le_bytes());
    for name in names.iter() {
        hasher.update((name.len() as u64).to_le_bytes());
        hasher.update(name);
    }
    Some(hasher.finalize().into())
}

/// `(abs_dir, rel_dir, ignored_digest)` for one non-ignored directory visited under `root`.
type DirDigestEntry = (PathBuf, String, Option<[u8; 32]>);

/// Snapshot of the non-ignored directory set and ignore files discovered by a full inventory walk,
/// allowing subsequent warm reconciles to verify the entire tree via parallel `read_dir` without
/// re-parsing `.gitignore` globs or allocating/sorting all file entries.
pub(super) struct DirSnapshot {
    /// `(abs_dir, rel_dir, ignored_digest)` for every non-ignored directory visited under `root`
    /// (`""` for root). `ignored_digest` hashes the sorted basenames of classified regular files
    /// (`len <= MAX_FILE_BYTES`) directly inside the directory that were ignored during the walk,
    /// keeping snapshot memory O(visited dirs) regardless of ignored-file count.
    dirs: Box<[DirDigestEntry]>,
    /// All child directory paths (both visited and ignored/excluded) observed directly under `dirs`.
    known_subdirs: HashSet<PathBuf>,
    /// Ignore-rule files (`.gitignore`, `.ignore`, `.rgignore`, `.git/info/exclude`) and their `(size, mtime_ns)`.
    ignore_files: Box<[IgnoreFileStamp]>,
    /// Fast lookup set for ignore-file paths observed inside `dirs`.
    known_ignore_paths: HashSet<PathBuf>,
}

/// Result of synchronous `DirSnapshot::verify` on a warm reconcile.
pub(super) enum FastVerify {
    /// Zero files added, removed, or stamp-changed; structure and ignore rules unchanged.
    Unchanged,
    /// Only existing indexed files changed `(size, mtime_ns)`; structure and ignore rules unchanged.
    Modified(Vec<String>),
    /// New/deleted file, new directory, ignore-file change, or read_dir failure: run full walk.
    FallbackFullWalk,
    /// Cooperative cancellation flag became true while verifying directories.
    Cancelled,
}

impl DirSnapshot {
    fn build(root: &Path, visited_dirs: Vec<PathBuf>, indexed_rels: &HashSet<&str>, cancel: Option<&AtomicBool>) -> Option<Arc<Self>> {
        if is_cancelled(cancel) {
            return None;
        }
        let mut dirs: Vec<(PathBuf, String)> = Vec::with_capacity(visited_dirs.len());
        for dir in visited_dirs {
            let rel = if dir == root {
                String::new()
            } else {
                match rel_of(root, &dir) {
                    Some(r) => r,
                    None => continue,
                }
            };
            dirs.push((dir, rel));
        }
        dirs.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        dirs.dedup_by(|a, b| a.0 == b.0);

        let per_dir: Option<Vec<PerDirScan>> = dirs
            .par_iter()
            .map(|(dir_path, dir_rel)| {
                if is_cancelled(cancel) {
                    return None;
                }
                let rd = std::fs::read_dir(dir_path).ok()?;
                let mut subdirs = Vec::new();
                let mut ignores = Vec::new();
                let mut ignored_names: Vec<Vec<u8>> = Vec::new();
                for entry in rd {
                    if is_cancelled(cancel) {
                        return None;
                    }
                    let entry = entry.ok()?;
                    let ft = entry.file_type().ok()?;
                    if ft.is_symlink() {
                        continue;
                    }
                    let name = entry.file_name();
                    let name_str = name.to_string_lossy();
                    let path = entry.path();
                    if ft.is_dir() {
                        subdirs.push(path);
                        continue;
                    }
                    if !ft.is_file() {
                        continue;
                    }
                    if matches!(name_str.as_ref(), ".gitignore" | ".ignore" | ".rgignore") {
                        let stamp = entry.metadata().ok().and_then(|m| stamp_of(&m));
                        ignores.push((path, stamp));
                        continue;
                    }
                    if Path::new(&name).extension().and_then(|s| s.to_str()).and_then(lang_for).is_none() {
                        continue;
                    }
                    let Ok(meta) = entry.metadata() else { continue };
                    if meta.len() > MAX_FILE_BYTES {
                        continue;
                    }
                    let rel = if dir_rel.is_empty() { name_str.into_owned() } else { format!("{dir_rel}/{name_str}") };
                    if !indexed_rels.contains(rel.as_str()) {
                        ignored_names.push(name.as_encoded_bytes().to_vec());
                    }
                }
                Some((subdirs, ignores, ignored_names_digest(&mut ignored_names)))
            })
            .collect();

        let per_dir = per_dir?;
        if is_cancelled(cancel) {
            return None;
        }
        let mut known_subdirs = HashSet::new();
        let mut ignore_map: HashMap<PathBuf, Option<(u64, u64)>> = HashMap::new();
        let mut dir_entries: Vec<(PathBuf, String, Option<[u8; 32]>)> = Vec::with_capacity(dirs.len());
        for ((dir_path, dir_rel), (subdirs, ignores, ignored_digest)) in dirs.into_iter().zip(per_dir) {
            known_subdirs.extend(subdirs);
            for (p, st) in ignores {
                ignore_map.insert(p, st);
            }
            dir_entries.push((dir_path, dir_rel, ignored_digest));
        }
        // Also watch ancestor `.gitignore`/`.ignore`/`.git/info/exclude` files (and root probes).
        for ancestor in root.ancestors() {
            if is_cancelled(cancel) {
                return None;
            }
            for name in [".gitignore", ".ignore", ".rgignore"] {
                let p = ancestor.join(name);
                ignore_map.entry(p.clone()).or_insert_with(|| std::fs::metadata(&p).ok().and_then(|m| stamp_of(&m)));
            }
            let exclude = ancestor.join(".git").join("info").join("exclude");
            ignore_map.entry(exclude.clone()).or_insert_with(|| std::fs::metadata(&exclude).ok().and_then(|m| stamp_of(&m)));
        }
        let mut ignore_files: Vec<(PathBuf, Option<(u64, u64)>)> = ignore_map.into_iter().collect();
        ignore_files.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let known_ignore_paths: HashSet<PathBuf> = ignore_files.iter().map(|(p, _)| p.clone()).collect();
        Some(Arc::new(Self { dirs: dir_entries.into_boxed_slice(), known_subdirs, ignore_files: ignore_files.into_boxed_slice(), known_ignore_paths }))
    }

    fn verify(&self, base: &Graph, cancel: Option<&AtomicBool>) -> FastVerify {
        use std::sync::atomic::AtomicUsize;

        for (path, prev_stamp) in self.ignore_files.iter() {
            if is_cancelled(cancel) {
                return FastVerify::Cancelled;
            }
            let now = std::fs::metadata(path).ok().and_then(|m| stamp_of(&m));
            if now != *prev_stamp {
                return FastVerify::FallbackFullWalk;
            }
        }
        let fallback = AtomicBool::new(false);
        let seen_indexed = AtomicUsize::new(0);
        let modified: Mutex<Vec<String>> = Mutex::new(Vec::new());

        self.dirs.par_iter().for_each(|(dir_path, dir_rel, expected_ignored)| {
            if fallback.load(Ordering::Relaxed) || is_cancelled(cancel) {
                return;
            }
            let Ok(rd) = std::fs::read_dir(dir_path) else {
                fallback.store(true, Ordering::Relaxed);
                return;
            };
            let mut local_seen = 0usize;
            let mut local_mod: Vec<String> = Vec::new();
            let mut local_ignored: Vec<Vec<u8>> = Vec::new();
            for entry in rd {
                if is_cancelled(cancel) {
                    return;
                }
                let Ok(entry) = entry else {
                    fallback.store(true, Ordering::Relaxed);
                    return;
                };
                let Ok(ft) = entry.file_type() else {
                    fallback.store(true, Ordering::Relaxed);
                    return;
                };
                if ft.is_symlink() {
                    continue;
                }
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                if ft.is_dir() {
                    if !self.known_subdirs.contains(&entry.path()) {
                        fallback.store(true, Ordering::Relaxed);
                        return;
                    }
                    continue;
                }
                if !ft.is_file() {
                    continue;
                }
                if matches!(name_str.as_ref(), ".gitignore" | ".ignore" | ".rgignore") {
                    if !self.known_ignore_paths.contains(&entry.path()) {
                        fallback.store(true, Ordering::Relaxed);
                        return;
                    }
                    continue;
                }
                let Some(lang) = Path::new(&name).extension().and_then(|s| s.to_str()).and_then(lang_for) else {
                    continue;
                };
                let Ok(meta) = entry.metadata() else {
                    fallback.store(true, Ordering::Relaxed);
                    return;
                };
                let rel = if dir_rel.is_empty() { name_str.into_owned() } else { format!("{dir_rel}/{name_str}") };
                if let Some(node) = base.node(&rel) {
                    if meta.len() > MAX_FILE_BYTES {
                        fallback.store(true, Ordering::Relaxed);
                        return;
                    }
                    local_seen += 1;
                    if stamp_of(&meta) != node.fingerprint || node.lang != lang_static(lang) {
                        local_mod.push(rel);
                    }
                } else if meta.len() <= MAX_FILE_BYTES {
                    if expected_ignored.is_none() {
                        fallback.store(true, Ordering::Relaxed);
                        return;
                    }
                    local_ignored.push(name.as_encoded_bytes().to_vec());
                }
            }
            if ignored_names_digest(&mut local_ignored) != *expected_ignored {
                fallback.store(true, Ordering::Relaxed);
                return;
            }
            seen_indexed.fetch_add(local_seen, Ordering::Relaxed);
            if !local_mod.is_empty() {
                modified.lock().unwrap_or_else(std::sync::PoisonError::into_inner).extend(local_mod);
            }
        });

        if is_cancelled(cancel) {
            return FastVerify::Cancelled;
        }
        if fallback.load(Ordering::Relaxed) || seen_indexed.load(Ordering::Relaxed) != base.nodes.len() {
            return FastVerify::FallbackFullWalk;
        }
        let mut modified = modified.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner);
        if modified.is_empty() {
            FastVerify::Unchanged
        } else {
            modified.sort_unstable();
            FastVerify::Modified(modified)
        }
    }

    fn heap_bytes(&self) -> u64 {
        let dirs: u64 =
            self.dirs.iter().map(|(p, r, _)| (std::mem::size_of::<(PathBuf, String, Option<[u8; 32]>)>() + p.as_os_str().len() + r.len()) as u64).sum();
        let subdirs: u64 = self.known_subdirs.iter().map(|p| (24 + p.as_os_str().len()) as u64).sum();
        let ignores: u64 = self.ignore_files.iter().map(|(p, _)| (48 + p.as_os_str().len()) as u64).sum();
        dirs + subdirs + ignores
    }
}

/// One distinct declared symbol name in the graph, referencing its canonical text zero-copy from
/// `nodes[rep_node].symbols.get(rep_sym).name` and its sorted unique declaring `node_idx` slice.
pub(super) struct SymbolGroup {
    pub rep_node: u32,
    pub rep_sym: u32,
    pub start: u32,
    pub len: u32,
}

/// Zero-copy CSR index of declared symbol names -> declaring node indices.
struct SymbolIndex {
    groups: Box<[SymbolGroup]>,
    postings: Box<[u32]>,
    by_name: hashbrown::HashTable<u32>,
    hasher: hashbrown::DefaultHashBuilder,
}

impl SymbolIndex {
    fn build(nodes: &[Node]) -> Self {
        let hasher = hashbrown::DefaultHashBuilder::default();
        let mut by_name: hashbrown::HashTable<u32> = hashbrown::HashTable::new();
        // (rep_node, rep_sym, count, last_node_seen)
        let mut meta: Vec<(u32, u32, u32, u32)> = Vec::new();

        for (node_idx, node) in nodes.iter().enumerate() {
            let n_idx = node_idx as u32;
            for (sym_idx, sym) in node.symbols.iter().enumerate() {
                if sym.name.is_empty() {
                    continue;
                }
                let hash = hasher.hash_one(sym.name);
                if let Some(&gid) = by_name.find(hash, |&g| {
                    let (rn, rs, _, _) = meta[g as usize];
                    nodes[rn as usize].symbols.get(rs as usize).name == sym.name
                }) {
                    let entry = &mut meta[gid as usize];
                    if entry.3 != n_idx {
                        entry.2 += 1;
                        entry.3 = n_idx;
                    }
                } else {
                    let gid = meta.len() as u32;
                    meta.push((n_idx, sym_idx as u32, 1, n_idx));
                    by_name.insert_unique(hash, gid, |&g| {
                        let (rn, rs, _, _) = meta[g as usize];
                        hasher.hash_one(nodes[rn as usize].symbols.get(rs as usize).name)
                    });
                }
            }
        }

        let mut groups = Vec::with_capacity(meta.len());
        let mut total = 0u32;
        for &(rep_node, rep_sym, count, _) in &meta {
            groups.push(SymbolGroup { rep_node, rep_sym, start: total, len: count });
            total += count;
        }
        let mut postings = vec![0u32; total as usize];
        let mut cursor: Vec<u32> = groups.iter().map(|g| g.start).collect();
        let mut last_seen = vec![u32::MAX; meta.len()];

        for (node_idx, node) in nodes.iter().enumerate() {
            let n_idx = node_idx as u32;
            for sym in node.symbols.iter() {
                if sym.name.is_empty() {
                    continue;
                }
                let hash = hasher.hash_one(sym.name);
                if let Some(&gid) = by_name.find(hash, |&g| {
                    let grp = &groups[g as usize];
                    nodes[grp.rep_node as usize].symbols.get(grp.rep_sym as usize).name == sym.name
                }) {
                    let gi = gid as usize;
                    if last_seen[gi] != n_idx {
                        last_seen[gi] = n_idx;
                        postings[cursor[gi] as usize] = n_idx;
                        cursor[gi] += 1;
                    }
                }
            }
        }

        Self { groups: groups.into_boxed_slice(), postings: postings.into_boxed_slice(), by_name, hasher }
    }

    fn postings(&self, nodes: &[Node], name: &str) -> &[u32] {
        let hash = self.hasher.hash_one(name);
        let Some(&gid) = self.by_name.find(hash, |&g| {
            let grp = &self.groups[g as usize];
            nodes[grp.rep_node as usize].symbols.get(grp.rep_sym as usize).name == name
        }) else {
            return &[];
        };
        let grp = &self.groups[gid as usize];
        &self.postings[grp.start as usize..(grp.start + grp.len) as usize]
    }

    fn heap_bytes(&self) -> u64 {
        (std::mem::size_of_val(&*self.groups) + 4 * self.postings.len() + self.by_name.allocation_size()) as u64
    }
}

pub(super) struct Graph {
    pub nodes: Vec<Node>,
    /// Node positions, found by their rel.
    index: hashbrown::HashTable<u32>,
    hasher: hashbrown::DefaultHashBuilder,
    /// By node position: the positions of the other files that import it, in the order of their rels.
    reverse: Vec<Box<[u32]>>,
    /// CSR inverted token index: `word_id -> sorted node indices`.
    token_index: TokenIndex,
    /// CSR reverse call-edge index: `callee_word_id -> sorted calling node indices`.
    call_index: CallIndex,
    /// Zero-copy CSR symbol declaration index: `symbol_name -> sorted declaring node indices`.
    symbol_index: SymbolIndex,
    /// Eligible files that could not be verified in this generation (their bytes changed while they were read): they are
    /// not in the graph, no earlier record of them stands in for them, and the next query reconsiders them.
    pub unverified: Vec<String>,
    /// The hinted files this generation processed, with the revision of each: a verified parse of the file, a reused record
    /// that carried the same receipt, or the file found to contribute no record. A file that could not be verified has none.
    pub receipts: Receipts,
    /// Every file came from the disk cache's copy and none went away: the cache already holds this graph.
    pub unchanged: bool,
    lookups: Lookups,
    /// [`signature_of`] the indexed files when it was built (whole-tree builds only).
    pub signature: u64,
    /// What the import resolver looked at when it linked this graph, with the `(size, mtime)` of each as it was.
    inputs: Arc<Vec<ObservedInput>>,
    /// Non-ignored directory snapshot for fast warm verification (carried across in-place edits
    /// and refreshed in place when an unchanged full walk builds fresher directory evidence).
    dir_snapshot: Mutex<Option<Arc<DirSnapshot>>>,
    /// Reusable file set and resolver index shared across barrel resolution (`exports.rs`) and
    /// incremental relinking; populated during linking or lazily on first demand after a cold disk hit.
    file_set: OnceLock<Arc<HashSet<String>>>,
    graph_index: OnceLock<Arc<GraphIndex>>,
    pub(super) exposing: super::exports::ExposingCache,
    origin: Arc<Origin>,
}

#[cfg(test)]
thread_local! {
    /// How many files the calling thread's parses have read (a refresh on a thread parses few, on that thread).
    pub(super) static PARSED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many project-wide inventory checks (fast or full) the calling thread has run.
    pub(super) static INVENTORIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many full `ignore::WalkBuilder` tree walks the calling thread has run.
    pub(super) static FULL_WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many source-digest verification reads the calling thread has run.
    pub(super) static VERIFIED_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Runs on the reading thread after each read of a file, before its stamp is compared with the one before it.
    pub(super) static AFTER_READ: std::cell::RefCell<Option<Box<dyn FnMut()>>> = const { std::cell::RefCell::new(None) };
    /// Runs on the calling thread just before `stale_resolver_inputs` checks manifest observations.
    pub(super) static BEFORE_RESOLVER_CHECK: std::cell::RefCell<Option<Box<dyn FnMut()>>> = const { std::cell::RefCell::new(None) };
}

/// What one file became in a generation.
enum Slot {
    Node(Node),
    /// Its bytes changed while they were read: it is not in the graph this time.
    Unverified(String),
}

/// One eligible file of an inventory.
pub(super) struct Entry {
    pub path: PathBuf,
    pub rel: String,
    pub lang: &'static str,
    pub stamp: Option<(u64, u64)>,
    /// The file's identity ([`identity_key`]): what hints and receipts name it by. The walker follows no link and lists no
    /// link as a file (`ignore`'s default, `file_type().is_file()` on the entry itself), so every entry is physically under
    /// the root and its identity is the root's identity plus its rel; membership of a hint is this mapping, not a prefix.
    pub identity: String,
}

/// A rel as the session's write notices are compared with it: lower case where the file system is case-blind.
pub(super) fn fold(rel: &str) -> String {
    if cfg!(windows) { rel.to_lowercase() } else { rel.to_owned() }
}

/// One hash over an inventory's rels and fingerprints in order.
pub(super) fn inventory_signature(entries: &[Entry]) -> u64 {
    signature_of(entries.iter().map(|e| (e.rel.as_str(), e.stamp)))
}

fn signature_of<'a>(files: impl Iterator<Item = (&'a str, Option<(u64, u64)>)>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for file in files {
        file.hash(&mut hasher);
    }
    hasher.finish()
}

/// A record rebuilt from a streamed v9 disk record, keeping packed symbols, token counts, compact
/// calls, and remapped word IDs directly without re-packing or per-token mutex locking.
#[allow(clippy::too_many_arguments, reason = "rebuilds one decoded record with pre-interned words")]
fn record_from_decoded(
    rec: DecodedRecord,
    tokens: Box<[u32]>,
    token_counts: TokenCounts,
    calls: Option<CompactCalls>,
    read_at_ms: u64,
    path: &Path,
    lang: &'static str,
    origin: &Origin,
) -> (Record, Vec<String>) {
    let resolved_imports = rec.resolved_imports;
    let record = Record {
        rel: rec.rel,
        lang,
        scan_lang: scan_lang_for_path(path),
        parse_error: rec.parse_error,
        symbols: rec.symbols,
        raw_imports: rec.raw_imports,
        package_name: rec.package_name,
        namespace_name: rec.namespace_name,
        go_package_name: rec.go_package_name,
        top_level_types: rec.top_level_types,
        tokens,
        token_counts,
        calls,
        calls_bytes: rec.calls_bytes,
        has_reexports: rec.has_reexports,
        fingerprint: Some((rec.size, rec.mtime_ns)),
        digest: rec.digest,
        read_at_ms,
        weight: 0,
        words: origin.words.clone(),
    }
    .weigh();
    (record, resolved_imports)
}

struct Reparsed {
    origin: Arc<Origin>,
    nodes: Vec<Node>,
    unverified: Vec<String>,
    raw_imports_changed: bool,
    meta_changed: bool,
    upserted_rels: Vec<String>,
    removed_rels: Vec<String>,
    reparsed_indices: Vec<usize>,
}

impl ImportRecord for Node {
    fn rel(&self) -> &str {
        &self.rel
    }

    fn lang(&self) -> &str {
        self.lang
    }

    fn raw_imports(&self) -> &[String] {
        &self.raw_imports
    }

    fn package_name(&self) -> &str {
        &self.package_name
    }

    fn namespace_name(&self) -> &str {
        &self.namespace_name
    }

    fn top_level_types(&self) -> &[String] {
        &self.top_level_types
    }

    /// The graph's reverse edges come from `resolved_imports` (`Graph::assemble`), so `importedBy` is not kept.
    fn set_edges(&mut self, resolved_imports: Vec<String>, _imported_by: Vec<String>) {
        self.resolved_imports = resolved_imports;
    }
}

/// What a generation processed of the hints: a file with a node was parsed now or vouched for by its artifact's
/// receipt; a file with no entry in the inventory contributes no record; an unverified one earns nothing.
fn processed_hints(hints: &Receipts, nodes: &[Node], entries: &[Entry]) -> Receipts {
    let in_graph: HashSet<&str> = nodes.iter().map(|node| node.rel.as_str()).collect();
    let in_inventory: HashSet<&str> = entries.iter().map(|entry| entry.identity.as_str()).collect();
    let with_node: HashSet<&str> = entries.iter().filter(|entry| in_graph.contains(entry.rel.as_str())).map(|entry| entry.identity.as_str()).collect();
    hints
        .iter()
        .filter(|(id, _)| with_node.contains(id.as_str()) || !in_inventory.contains(id.as_str()))
        .map(|(id, revision)| (id.clone(), *revision))
        .collect()
}

/// The import edges Node's graph takes from the `mixdog-graph` binary's records: forward-only
/// resolution (the graph builds its own compact reverse index in `Graph::assemble`), returning
/// the reusable `(file_set, GraphIndex, ObservedInput)` triple.
fn link_with_index(root: &Path, nodes: &mut [Node]) -> (Arc<HashSet<String>>, Arc<GraphIndex>, Vec<ObservedInput>) {
    let files = Arc::new(nodes.iter().map(|n| n.rel.clone()).collect::<HashSet<String>>());
    let (index, inputs) = resolve_forward_with_index(nodes, root, &files);
    (files, Arc::new(index), inputs)
}

#[cfg(test)]
thread_local! {
    /// Runs on the building thread after each link pass, before its inputs are checked.
    pub(super) static AFTER_LINK: std::cell::RefCell<Option<Box<dyn FnMut()>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
mod bound_tests {
    use super::*;

    /// Released words leave the table and the text; the words still held keep their ids through a compaction.
    #[test]
    fn the_word_table_keeps_held_words_through_compaction() {
        let mut words = Words::default();
        let ids: Vec<u32> = (0..20_000).map(|n| words.acquire(&format!("token_{n:06}"))).collect();
        assert_eq!(words.acquire("token_000007"), ids[7], "a held word is found, not added");
        for (n, id) in ids.iter().enumerate().filter(|(n, _)| n % 4 != 0) {
            words.release(*id);
            if n == 7 {
                words.release(*id);
            }
        }
        assert!(words.text.len() <= 20_000 * 12 / 2, "compacted: {} bytes", words.text.len());
        for (n, id) in ids.iter().enumerate() {
            let held = n % 4 == 0;
            assert_eq!(words.id_of(&format!("token_{n:06}")), held.then_some(*id));
            assert_eq!(words.word(*id), if held { format!("token_{n:06}") } else { String::new() });
        }
        let again = words.acquire("fresh");
        assert!(ids.contains(&again), "a freed id is reused");
        assert_eq!((words.word(again), words.id_of("fresh")), ("fresh", Some(again)));
    }
}

/// `(size, mtime_ns)` of a file, from one metadata call.
fn stamp_of(meta: &std::fs::Metadata) -> Option<(u64, u64)> {
    let nanos = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos();
    Some((meta.len(), u64::try_from(nanos).ok()?))
}

#[inline]
fn is_regular_file_meta(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return false;
        }
    }
    meta.is_file()
}

/// Open a source within `canonical_root` with minimal syscalls; refuse non-normal components,
/// symlinks/reparse points, and raced links by checking the open handle directly.
fn open_source_raw(canonical_root: &Path, rel: &Path) -> Option<(mixdog_fsio::File, PathBuf)> {
    let mut path = canonical_root.to_path_buf();
    for component in rel.components() {
        let std::path::Component::Normal(name) = component else { return None };
        path.push(name);
    }
    let mut options = mixdog_fsio::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(&mixdog_fsio::Unlaned, &path).ok()?;
    Some((file, path))
}

fn source_here(file: &mixdog_fsio::File, path: &Path) -> bool {
    use mixdog_workspace::ident::{handle_path, is_current_regular_leaf, names_equal};
    let file = file.as_std();
    handle_path(file).is_ok_and(|p| names_equal(p.as_os_str(), path.as_os_str())) && is_current_regular_leaf(file, path)
}

impl Node {
    /// The file's source, read from disk for an answer. The file must still be as
    /// the graph was built from it; when it is not, the graph is marked stale (the caller builds again) and the read
    /// is empty.
    pub fn read(&self) -> Arc<Source> {
        let source = self.load();
        self.note_read(&source.text);
        source
    }

    fn load(&self) -> Arc<Source> {
        if self.fingerprint.is_none() || !self.parse_error.is_empty() {
            return Arc::new(Source::new(String::new()));
        }
        let Some(bytes) = self.verified_source() else { return Arc::new(Source::new(String::new())) };
        self.source_from_verified(bytes)
    }

    /// The digest is an identity for parsed bytes, not an access check. Even a cache hit
    /// must still open the current regular file and prove that it holds that digest.
    fn verified_source(&self) -> Option<Vec<u8>> {
        self.verify_source(true)
    }

    fn verify_source(&self, for_body: bool) -> Option<Vec<u8>> {
        let mut bytes = Vec::new();
        self.verify_source_into(&mut bytes, for_body).then_some(bytes)
    }

    fn verify_source_into(&self, bytes: &mut Vec<u8>, for_body: bool) -> bool {
        #[cfg(test)]
        VERIFIED_READS.with(|n| n.set(n.get() + 1));
        bytes.clear();
        // The size the record was parsed at: a read into a growing buffer would hold up to twice the text.
        if let Some((size, _)) = self.fingerprint {
            bytes.reserve_exact(size.min(MAX_FILE_BYTES) as usize);
        }
        let mut read = || -> Option<bool> {
            let (file, path) = open_source_raw(&self.origin.canonical_root, Path::new(&self.rel))?;
            if !is_regular_file_meta(&file.metadata(&mixdog_fsio::Unlaned).ok()?) {
                return Some(false);
            }
            (&file).take(MAX_FILE_BYTES + 1).read_to_end(bytes).ok()?;
            Some(bytes.len() as u64 <= MAX_FILE_BYTES && source_here(&file, &path) && digest_of(bytes) == self.digest && (!for_body || !forced_mismatch()))
        };
        let current = read().unwrap_or(false);
        if !current {
            self.origin.mark_stale(&self.rel);
        }
        current
    }

    fn source_from_verified(&self, bytes: Vec<u8>) -> Arc<Source> {
        Arc::new(Source::new(String::from_utf8(bytes).unwrap_or_default()))
    }

    /// Full call sites of the file (`None`: no call extraction ran for it), extracted from its
    /// verified source on demand (used by single-file `callees` for full receiver text and by
    /// `ENCLOSING_OVERFLOW` fallback).
    pub fn calls(&self) -> Option<Arc<Vec<CallInfo>>> {
        self.calls_with_source().map(|(calls, _)| calls)
    }

    /// Like [`calls`](Self::calls), returning the already-verified [`Source`] alongside the call sites.
    pub fn calls_with_source(&self) -> Option<(Arc<Vec<CallInfo>>, Arc<Source>)> {
        self.calls_bytes?;
        self.fingerprint?;
        let bytes = self.verified_source()?;
        let source = self.source_from_verified(bytes);
        let calls = self.calls_from_verified(&source)?;
        Some((calls, source))
    }

    /// Extracts full `CallInfo`s from an already-verified [`Source`].
    pub fn calls_from_verified(&self, source: &Source) -> Option<Arc<Vec<CallInfo>>> {
        self.calls_bytes?;
        self.fingerprint?;
        if source.text().is_empty() && self.fingerprint.is_some_and(|(size, _)| size > 0) {
            return None;
        }
        let calls = Arc::new(self.scan_lang.and_then(|scan| outline::extract(source.text(), self.lang, scan).calls).unwrap_or_default());
        Some(calls)
    }

    /// Compact index-time call sites for this file (`None` when no call extraction ran).
    pub fn compact_calls(&self) -> Option<&CompactCalls> {
        self.calls.as_ref()
    }

    /// Exact count of `KindRole::Identifier` AST nodes matching `id` in this file, in O(log T).
    pub fn ident_count_by_id(&self, id: u32) -> u32 {
        self.tokens.binary_search(&id).map_or(0, |pos| self.token_counts.get(pos))
    }

    /// A query read this file: its source-cache entries enter the resident graph's runtime caches now (again after a
    /// prune cleared them), so a prune running meanwhile measures them where Node's would.
    fn note_read(&self, text: &str) {
        let Some(runtime) = self.runtime.get() else { return };
        let mut runtime = runtime.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !runtime.sources.contains_key(&self.rel) {
            runtime.sources.insert(self.rel.clone(), source_entry_bytes(&self.rel, text));
        }
    }

    /// Heap bytes of the parsed data (no source text is held).
    fn heap_bytes(&self) -> u64 {
        let strings = |items: &[String]| items.iter().map(|s| 24 + s.len() as u64).sum::<u64>();
        std::mem::size_of::<Node>() as u64 + self.record.weight + strings(&self.resolved_imports)
    }

    /// A node of this generation over a record.
    fn of(record: Arc<Record>, origin: &Arc<Origin>) -> Node {
        Node { record, origin: origin.clone(), resolved_imports: Vec::new(), runtime: OnceLock::new() }
    }

    pub fn has_token(&self, name: &str) -> bool {
        let id = self.origin.words().id_of(name);
        id.is_some_and(|id| self.tokens.binary_search(&id).is_ok())
    }

    pub fn has_token_id(&self, id: u32) -> bool {
        self.tokens.binary_search(&id).is_ok()
    }
}
impl Graph {
    /// The tokens still held by some record, as text.
    #[cfg(test)]
    pub(super) fn live_words(&self) -> Vec<String> {
        self.word_table().iter().filter(|w| !w.is_empty()).map(str::to_owned).collect()
    }

    /// The project root the graph was built over.
    pub fn root(&self) -> &Path {
        &self.origin.root
    }

    fn position(&self, rel: &str) -> Option<usize> {
        self.index.find(self.hasher.hash_one(rel), |&at| self.nodes[at as usize].rel == rel).map(|&at| at as usize)
    }

    pub fn node_index(&self, rel: &str) -> Option<usize> {
        self.position(rel)
    }

    pub fn node(&self, rel: &str) -> Option<&Node> {
        self.position(rel).map(|at| &self.nodes[at])
    }

    pub fn dependents(&self, rel: &str) -> Vec<String> {
        self.position(rel).map(|at| self.reverse[at].iter().map(|&from| self.nodes[from as usize].rel.clone()).collect()).unwrap_or_default()
    }

    /// Sorted indices of nodes that directly import `rel`.
    pub fn dependent_indices(&self, rel: &str) -> &[u32] {
        self.position(rel).map_or(&[], |at| &self.reverse[at])
    }

    /// Resolves a token string to its current dense word ID in one lock acquisition.
    pub fn token_id(&self, name: &str) -> Option<u32> {
        self.origin.token_id(name)
    }

    /// Sorted node indices whose tokens contain `name` (O(1) lookup via CSR `TokenIndex`).
    pub fn token_postings(&self, name: &str) -> &[u32] {
        self.origin.token_id(name).map_or(&[], |id| self.token_index.postings(id))
    }

    /// Sorted node indices that contain at least one `CompactCall` targeting `word_id`.
    pub fn calling_postings_by_id(&self, id: u32) -> &[u32] {
        self.call_index.postings(id)
    }

    fn current_dir_snapshot(&self) -> Option<Arc<DirSnapshot>> {
        self.dir_snapshot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    /// Adopts a freshly built directory snapshot when a full walk confirms this generation's
    /// indexed file set is unchanged, so subsequent warm calls verify against current evidence.
    pub(super) fn adopt_dir_snapshot(&self, dir_snapshot: Option<Arc<DirSnapshot>>) {
        if self.unverified.is_empty() && dir_snapshot.is_some() {
            *self.dir_snapshot.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = dir_snapshot;
        }
    }

    /// Runs synchronous `DirSnapshot::verify` against disk when this generation carries a snapshot.
    pub(super) fn verify_dir_snapshot(&self, cancel: Option<&AtomicBool>) -> Option<FastVerify> {
        let snap = self.current_dir_snapshot()?;
        #[cfg(test)]
        INVENTORIES.with(|n| n.set(n.get() + 1));
        let started = std::time::Instant::now();
        let res = snap.verify(self, cancel);
        super::cache::note(|t| t.inventory_ms += super::cache::elapsed_ms(started));
        Some(res)
    }

    #[cfg(test)]
    pub(super) fn has_dir_snapshot(&self) -> bool {
        self.current_dir_snapshot().is_some()
    }

    #[cfg(test)]
    pub(super) fn dir_snapshot_heap_bytes(&self) -> u64 {
        self.current_dir_snapshot().map_or(0, |s| s.heap_bytes())
    }

    /// Maps a ledger file identity (`<base_key>/<folded_rel>`) to the exact indexed `rel`, if present.
    pub(super) fn rel_for_identity(&self, base_key: &str, identity: &str) -> Option<&str> {
        let tail = identity.strip_prefix(base_key)?.strip_prefix('/')?;
        if let Some(node) = self.node(tail) {
            return Some(node.rel.as_str());
        }
        if cfg!(windows) { self.nodes.iter().find(|n| fold(&n.rel) == tail).map(|n| n.rel.as_str()) } else { None }
    }

    /// Sorted node indices that declare a native symbol named `name` (O(1) lookup via CSR `SymbolIndex`).
    pub fn declaring_postings(&self, name: &str) -> &[u32] {
        self.symbol_index.postings(&self.nodes, name)
    }

    /// Nodes declaring a native symbol named `name`, optionally filtered by `language`.
    pub fn declaring_nodes<'a>(&'a self, name: &str, language: Option<&'a str>) -> impl Iterator<Item = &'a Node> {
        let postings = self.declaring_postings(name);
        postings.iter().map(|&idx| &self.nodes[idx as usize]).filter(move |n| language.is_none_or(|l| n.lang == l))
    }

    /// Distinct declared symbol groups and their flat declaring-node postings slice.
    pub fn symbol_groups(&self) -> (&[SymbolGroup], &[u32]) {
        (&self.symbol_index.groups, &self.symbol_index.postings)
    }

    /// Resolver observations captured when this generation's import edges were linked.
    pub(super) fn observed_inputs(&self) -> &[ObservedInput] {
        &self.inputs
    }

    /// Reusable set of indexed relative paths for this generation.
    pub(super) fn file_set(&self) -> &Arc<HashSet<String>> {
        self.file_set.get_or_init(|| Arc::new(self.nodes.iter().map(|n| n.rel.clone()).collect()))
    }

    /// Reusable import resolver index for this generation (populated during linking or built once
    /// on first demand after a cold disk cache hit).
    pub(super) fn graph_index(&self) -> &Arc<GraphIndex> {
        self.graph_index.get_or_init(|| {
            let files = self.file_set();
            let (index, _) = build_graph_index_observing(&self.nodes, self.root(), files);
            Arc::new(index)
        })
    }

    /// Candidate files of a name: the ones whose tokens contain it (O(matches) via CSR `TokenIndex`).
    pub fn token_candidates<'a>(&'a self, name: &'a str, language: Option<&'a str>) -> impl Iterator<Item = &'a Node> {
        let key = format!("{}|{name}", language.unwrap_or("*"));
        let postings = self.token_postings(name);
        let mut runtime = self.lookups.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !runtime.keys.iter().any(|(k, _)| *k == key) {
            let rels =
                js_strings(postings.iter().map(|&idx| &self.nodes[idx as usize]).filter(|n| language.is_none_or(|l| n.lang == l)).map(|n| n.rel.as_str()));
            let bytes = 24 + js_str(&key) + rels;
            runtime.keys.push((key, bytes));
        }
        drop(runtime);
        postings.iter().map(|&idx| &self.nodes[idx as usize]).filter(move |n| language.is_none_or(|l| n.lang == l))
    }

    /// Node `_formatNoSymbolMatches`: up to three other spellings of `symbol`, differing only in
    /// case, that a query has looked up in this graph.
    pub fn casing_variants(&self, symbol: &str) -> Vec<String> {
        let lower = symbol.to_lowercase();
        let mut out: Vec<String> = Vec::new();
        if self.nodes.is_empty() {
            return out;
        }
        for (key, _) in self.lookups.lock().unwrap_or_else(std::sync::PoisonError::into_inner).keys.iter() {
            let Some((_, name)) = key.split_once('|') else { continue };
            if name != symbol && name.to_lowercase() == lower && !out.iter().any(|n| n == name) {
                out.push(name.to_owned());
                if out.len() >= 3 {
                    break;
                }
            }
        }
        out
    }

    /// The whole project under `root`, minus the nested project roots in `excluded` (a federated
    /// child never re-indexes a sibling that owns its own graph).
    ///
    /// Files whose size and modification time match the cache's copy are not parsed again; a
    /// whole-tree build that changed anything is staged for the cache's next flush.
    #[cfg(test)]
    pub fn build(root: &Path, excluded: &[PathBuf], cache: &GraphCache) -> Result<Arc<Graph>, String> {
        // The hints before the inventory, as a refresh takes them (`GraphCache::reconcile`).
        let key = identity_key(root)?;
        let hints = if excluded.is_empty() { cache.ledger().snapshot(&key) } else { Receipts::new() };
        let (entries, dir_snapshot) = Self::inventory_with_snapshot(root, &key, excluded, None)?;
        let (graph, _) = Self::generation(root, &key, &entries, None, &hints, excluded.is_empty().then_some(cache), dir_snapshot, None)?;
        if excluded.is_empty() && !graph.unchanged {
            cache.stage_graph(root, key, graph.clone(), graph.receipts.clone());
        }
        Ok(graph)
    }

    /// The first generation of a scoped build of `root` over `entries`, every file parsed (as [`build`](Self::build) of a scope):
    /// the scope has no disk copy to start from.
    pub(super) fn scoped(
        root: &Path,
        key: &str,
        entries: &[Entry],
        dir_snapshot: Option<Arc<DirSnapshot>>,
        cancel: Option<&AtomicBool>,
    ) -> Result<Arc<Graph>, String> {
        Self::generation(root, key, entries, None, &Receipts::new(), None, dir_snapshot, cancel).map(|(g, _)| g)
    }

    /// Returns the eligible files of `root` with their fingerprints alongside a [`DirSnapshot`] of the non-ignored
    /// directory tree for fast verification on subsequent warm reconciles.
    pub(super) fn inventory_with_snapshot(
        root: &Path,
        key: &str,
        excluded: &[PathBuf],
        cancel: Option<&AtomicBool>,
    ) -> Result<(Vec<Entry>, Option<Arc<DirSnapshot>>), String> {
        check_cancelled(cancel)?;
        #[cfg(test)]
        {
            INVENTORIES.with(|n| n.set(n.get() + 1));
            FULL_WALKS.with(|n| n.set(n.get() + 1));
        }
        let started = std::time::Instant::now();
        let res = indexed_files_with_snapshot(root, key, excluded, cancel);
        super::cache::note(|t| t.inventory_ms += super::cache::elapsed_ms(started));
        res
    }

    /// The first generation of `root`'s graph over `entries`, streamed from the v9 disk store where
    /// records still match and are vouched for by `hints`.
    pub(super) fn first(
        root: &Path,
        key: &str,
        entries: &[Entry],
        hints: &Receipts,
        cache: &GraphCache,
        dir_snapshot: Option<Arc<DirSnapshot>>,
        cancel: Option<&AtomicBool>,
    ) -> Result<(Arc<Graph>, Option<PersistDelta>), String> {
        Self::generation(root, key, entries, None, hints, Some(cache), dir_snapshot, cancel)
    }

    /// The next generation over `entries`: carries unchanged records, re-parses only modified or
    /// hinted files, incrementally re-links when possible, and returns a [`PersistDelta`] for
    /// append-only delta persistence.
    pub(super) fn refreshed(
        &self,
        key: &str,
        entries: &[Entry],
        hints: &Receipts,
        cache: &GraphCache,
        dir_snapshot: Option<Arc<DirSnapshot>>,
        cancel: Option<&AtomicBool>,
    ) -> Result<(Arc<Graph>, Option<PersistDelta>), String> {
        Self::generation(&self.origin.root, key, entries, Some(self), hints, Some(cache), dir_snapshot, cancel)
    }

    #[allow(clippy::too_many_arguments, reason = "central generation builder")]
    fn generation(
        root: &Path,
        key: &str,
        entries: &[Entry],
        base: Option<&Graph>,
        hints: &Receipts,
        cache: Option<&GraphCache>,
        dir_snapshot: Option<Arc<DirSnapshot>>,
        cancel: Option<&AtomicBool>,
    ) -> Result<(Arc<Graph>, Option<PersistDelta>), String> {
        use std::sync::atomic::AtomicUsize;
        check_cancelled(cancel)?;
        let origin = match (base, cache) {
            (Some(base), _) => base.origin.successor(),
            (None, Some(cache)) => Origin::new(root, Some(cache.ledger())),
            (None, None) => Origin::new(root, None),
        };
        let vouched = |entry: &Entry, receipts: &Receipts| {
            [entry.identity.as_str(), Ledger::UNKNOWN].iter().all(|id| hints.get(*id).is_none_or(|revision| receipts.get(*id) == Some(revision)))
        };

        let mut nodes: Vec<Node> = Vec::with_capacity(entries.len());
        let mut unverified: Vec<String> = Vec::new();
        let mut persisted_inputs: Option<Vec<ObservedInput>> = None;
        let mut carried_files_count = 0usize;
        let mut from_disk_count = 0usize;
        let mut parsed_count = 0usize;
        let mut verified_count = 0usize;
        let mut whole_set_cached = false;
        let mut previous_total = 0usize;

        // Tracking for incremental relink & PersistDelta when refreshing an in-memory base.
        let mut upserted_rels: Vec<String> = Vec::new();
        let mut removed_rels: Vec<String> = Vec::new();
        let mut reparsed_indices: Vec<usize> = Vec::new();
        let mut added_or_removed = false;
        let mut meta_changed = false;
        let mut raw_imports_changed = false;

        if let Some(base) = base {
            // Fast incremental refresh from in-memory `base`.
            let old: HashMap<&str, &Node> = base.nodes.iter().map(|n| (n.rel.as_str(), n)).collect();
            let new_rels: HashSet<&str> = entries.iter().map(|e| e.rel.as_str()).collect();
            for node in &base.nodes {
                if !new_rels.contains(node.rel.as_str()) {
                    removed_rels.push(node.rel.clone());
                    added_or_removed = true;
                }
            }
            let started = std::time::Instant::now();
            let mut to_parse: Vec<usize> = Vec::new();
            let mut slots: Vec<Option<Slot>> = (0..entries.len()).map(|_| None).collect();
            for (idx, entry) in entries.iter().enumerate() {
                if let Some(&node) = old.get(entry.rel.as_str())
                    && entry.stamp.is_some()
                    && node.lang == entry.lang
                    && node.fingerprint == entry.stamp
                    && vouched(entry, &base.receipts)
                {
                    carried_files_count += 1;
                    let mut carried = Node::of(node.record.clone(), &origin);
                    carried.resolved_imports = node.resolved_imports.clone();
                    slots[idx] = Some(Slot::Node(carried));
                } else {
                    if !old.contains_key(entry.rel.as_str()) {
                        added_or_removed = true;
                    }
                    to_parse.push(idx);
                }
            }
            let parse_one = |&idx: &usize| -> Result<(usize, Slot), String> {
                check_cancelled(cancel)?;
                let entry = &entries[idx];
                match parse_record(root, &entry.path, entry.lang, &origin)? {
                    Some(record) => Ok((idx, Slot::Node(Node::of(Arc::new(record), &origin)))),
                    None => Ok((idx, Slot::Unverified(entry.rel.clone()))),
                }
            };
            let parsed_slots: Vec<(usize, Slot)> = if to_parse.len() > 32 {
                to_parse.par_iter().map(parse_one).collect::<Result<Vec<_>, _>>()?
            } else {
                to_parse.iter().map(parse_one).collect::<Result<Vec<_>, _>>()?
            };
            check_cancelled(cancel)?;
            parsed_count = to_parse.len();
            for (idx, slot) in parsed_slots {
                slots[idx] = Some(slot);
            }
            for (idx, slot) in slots.into_iter().enumerate() {
                let Some(slot) = slot else { continue };
                match slot {
                    Slot::Node(mut node) => {
                        if let Some(prev) = old.get(node.rel.as_str()) {
                            if !Arc::ptr_eq(&node.record, &prev.record) {
                                upserted_rels.push(node.rel.clone());
                                if node.lang != prev.lang
                                    || node.package_name != prev.package_name
                                    || node.namespace_name != prev.namespace_name
                                    || node.top_level_types != prev.top_level_types
                                {
                                    meta_changed = true;
                                }
                                if node.raw_imports != prev.raw_imports {
                                    raw_imports_changed = true;
                                } else {
                                    node.resolved_imports = prev.resolved_imports.clone();
                                }
                                reparsed_indices.push(nodes.len());
                            }
                        } else {
                            upserted_rels.push(node.rel.clone());
                            added_or_removed = true;
                            reparsed_indices.push(nodes.len());
                        }
                        nodes.push(node);
                    }
                    Slot::Unverified(rel) => {
                        if old.contains_key(rel.as_str()) {
                            removed_rels.push(rel.clone());
                        }
                        added_or_removed = true;
                        unverified.push(rel);
                    }
                }
                let _ = idx;
            }
            super::cache::note(|t| {
                t.parse_ms += super::cache::elapsed_ms(started);
                t.reused += carried_files_count;
                t.parsed += parsed_count;
                t.omitted += unverified.len();
            });
        } else {
            // Cold load from streamed v8 disk store (or fresh build when no cache).
            let streamed = match cache {
                Some(cache) => {
                    let started = std::time::Instant::now();
                    let stamps: HashMap<&str, (u64, u64)> = entries.iter().filter_map(|e| e.stamp.map(|st| (e.rel.as_str(), st))).collect();
                    let snap = cache.stream_snapshot(
                        root,
                        Some(&|rel: &str, size: u64, mtime_ns: u64, has_digest: bool| {
                            has_digest && stamps.get(rel).is_some_and(|&(es, em)| es == size && em == mtime_ns)
                        }),
                    );
                    super::cache::note(|t| t.cache_load_ms += super::cache::elapsed_ms(started));
                    snap
                }
                None => None,
            };

            let started = std::time::Instant::now();
            if let Some(mut snap) = streamed {
                whole_set_cached = snap.total_files > 0;
                previous_total = snap.total_files;
                persisted_inputs = snap.persisted_inputs.take();

                let mut fast_disk: Vec<(usize, DecodedRecord)> = Vec::with_capacity(snap.records.len());
                let mut verify_disk: Vec<(usize, DecodedRecord)> = Vec::new();
                let mut to_parse: Vec<usize> = Vec::new();

                for (idx, entry) in entries.iter().enumerate() {
                    let hit = if vouched(entry, &snap.receipts) {
                        snap.records.remove(&entry.rel).filter(|rec| Some((rec.size, rec.mtime_ns)) == entry.stamp && rec.has_digest)
                    } else {
                        None
                    };
                    match hit {
                        Some(rec) if snap.foreign && !settled_stamp(rec.read_at_ms, rec.mtime_ns) => verify_disk.push((idx, rec)),
                        Some(rec) => fast_disk.push((idx, rec)),
                        None => to_parse.push(idx),
                    }
                }

                // Count live references to `snap.base_words` across fast_disk Base records (both
                // token IDs and compact call callee IDs), then bulk-intern them in one lock.
                let mut ref_counts = vec![0u32; snap.base_words.len()];
                for (_, rec) in &fast_disk {
                    if let DecodedTokens::Base(ids) = &rec.tokens {
                        for &id in ids.iter() {
                            if (id as usize) < ref_counts.len() {
                                ref_counts[id as usize] += 1;
                            }
                        }
                    }
                    if let DecodedCalls::Base(calls) = &rec.calls {
                        for &id in calls.callees() {
                            if (id as usize) < ref_counts.len() {
                                ref_counts[id as usize] += 1;
                            }
                        }
                    }
                }
                let (remap, is_identity) = origin.bulk_intern_base(&snap.base_words, &ref_counts);

                let mut slots: Vec<Option<Slot>> = (0..entries.len()).map(|_| None).collect();
                for (idx, mut rec) in fast_disk {
                    let entry = &entries[idx];
                    let old_counts = std::mem::take(&mut rec.token_counts);
                    let (tokens, token_counts) = match std::mem::replace(&mut rec.tokens, DecodedTokens::Base(Box::new([]))) {
                        DecodedTokens::Base(ids) => {
                            if is_identity {
                                (ids, old_counts)
                            } else {
                                let mut pairs: Vec<(u32, u32)> = ids.iter().enumerate().map(|(i, &id)| (remap[id as usize], old_counts.get(i))).collect();
                                pairs.sort_unstable_by_key(|&(id, _)| id);
                                let new_ids: Box<[u32]> = pairs.iter().map(|&(id, _)| id).collect();
                                let raw_counts: Vec<u32> = pairs.iter().map(|&(_, c)| c).collect();
                                (new_ids, TokenCounts::from_counts(&raw_counts))
                            }
                        }
                        DecodedTokens::Delta(toks) => {
                            let mut words = origin.words();
                            Origin::intern_tokens_with_counts_locked(&mut words, &toks, &old_counts)
                        }
                    };
                    let calls = match std::mem::replace(&mut rec.calls, DecodedCalls::None) {
                        DecodedCalls::None => None,
                        DecodedCalls::Base(mut compact) => {
                            if !is_identity {
                                compact.remap_callees(&remap);
                            }
                            Some(compact)
                        }
                        DecodedCalls::Delta(groups) => {
                            let mut words = origin.words();
                            Some(Origin::intern_delta_calls_locked(&mut words, groups))
                        }
                    };
                    let read_at_ms = rec.read_at_ms;
                    let (record, resolved_imports) = record_from_decoded(rec, tokens, token_counts, calls, read_at_ms, &entry.path, entry.lang, &origin);
                    let mut node = Node::of(Arc::new(record), &origin);
                    node.resolved_imports = resolved_imports;
                    slots[idx] = Some(Slot::Node(node));
                    from_disk_count += 1;
                }

                let base_words = &snap.base_words;
                let (v_reused, v_parsed, v_checked) = (AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0));
                let verify_one = |(idx, rec): (usize, DecodedRecord)| -> Result<(usize, Slot), String> {
                    check_cancelled(cancel)?;
                    let entry = &entries[idx];
                    v_checked.fetch_add(1, Ordering::Relaxed);
                    match verified_from_decoded(root, entry, rec, base_words, &origin)? {
                        Some((record, resolved_imports, true)) => {
                            v_reused.fetch_add(1, Ordering::Relaxed);
                            let mut node = Node::of(Arc::new(record), &origin);
                            node.resolved_imports = resolved_imports;
                            Ok((idx, Slot::Node(node)))
                        }
                        Some((record, _, false)) => {
                            v_parsed.fetch_add(1, Ordering::Relaxed);
                            Ok((idx, Slot::Node(Node::of(Arc::new(record), &origin))))
                        }
                        None => Ok((idx, Slot::Unverified(entry.rel.clone()))),
                    }
                };
                let verified_slots: Vec<(usize, Slot)> = if verify_disk.len() > 32 {
                    verify_disk.into_par_iter().map(verify_one).collect::<Result<Vec<_>, _>>()?
                } else {
                    verify_disk.into_iter().map(verify_one).collect::<Result<Vec<_>, _>>()?
                };
                check_cancelled(cancel)?;
                for (idx, slot) in verified_slots {
                    slots[idx] = Some(slot);
                }
                from_disk_count += v_reused.load(Ordering::Relaxed);
                parsed_count += v_parsed.load(Ordering::Relaxed);
                verified_count += v_checked.load(Ordering::Relaxed);

                let parse_one = |&idx: &usize| -> Result<(usize, Slot), String> {
                    check_cancelled(cancel)?;
                    let entry = &entries[idx];
                    match parse_record(root, &entry.path, entry.lang, &origin)? {
                        Some(record) => Ok((idx, Slot::Node(Node::of(Arc::new(record), &origin)))),
                        None => Ok((idx, Slot::Unverified(entry.rel.clone()))),
                    }
                };
                let parsed_slots: Vec<(usize, Slot)> = if to_parse.len() > 32 {
                    to_parse.par_iter().map(parse_one).collect::<Result<Vec<_>, _>>()?
                } else {
                    to_parse.iter().map(parse_one).collect::<Result<Vec<_>, _>>()?
                };
                check_cancelled(cancel)?;
                parsed_count += to_parse.len();
                for (idx, slot) in parsed_slots {
                    slots[idx] = Some(slot);
                }

                for slot in slots.into_iter().flatten() {
                    match slot {
                        Slot::Node(node) => nodes.push(node),
                        Slot::Unverified(rel) => unverified.push(rel),
                    }
                }
            } else {
                // Fresh cold build with no disk cache: schedule largest files first across the whole
                // tree so heavy files start immediately (zero tail stragglers), in source-byte-bounded
                // batches (16 * MAX_FILE_BYTES = 32 MiB of source text) so transient un-interned
                // `ParsedFile` heap stays bounded on very large repos, interning each batch under
                // one `Words` lock acquisition.
                if entries.len() > 32 {
                    const BATCH_SOURCE_BYTES: u64 = 16 * MAX_FILE_BYTES;
                    let mut order: Vec<usize> = (0..entries.len()).collect();
                    order.sort_unstable_by_key(|&i| std::cmp::Reverse(entries[i].stamp.map_or(0, |(size, _)| size)));
                    let mut slots: Vec<Option<Slot>> = (0..entries.len()).map(|_| None).collect();
                    let mut start = 0usize;
                    while start < order.len() {
                        check_cancelled(cancel)?;
                        let mut end = start;
                        let mut batch_bytes = 0u64;
                        while end < order.len() {
                            let sz = entries[order[end]].stamp.map_or(0, |(size, _)| size);
                            if end > start && batch_bytes.saturating_add(sz) > BATCH_SOURCE_BYTES {
                                break;
                            }
                            batch_bytes = batch_bytes.saturating_add(sz);
                            end += 1;
                        }
                        let parsed: Vec<(usize, Result<Option<ParsedFile>, String>)> = order[start..end]
                            .par_iter()
                            .map(|&i| {
                                if is_cancelled(cancel) {
                                    return (i, Err(CANCELLED_ERR.to_owned()));
                                }
                                let entry = &entries[i];
                                (i, parse_file_unlocked(root, &origin.canonical_root, &entry.path, entry.lang))
                            })
                            .collect();
                        check_cancelled(cancel)?;
                        let mut words = origin.words();
                        for (i, res) in parsed {
                            match res? {
                                Some(pf) => {
                                    let record = finish_parsed_file(pf, &mut words, &origin.words);
                                    slots[i] = Some(Slot::Node(Node::of(Arc::new(record), &origin)));
                                }
                                None => slots[i] = Some(Slot::Unverified(entries[i].rel.clone())),
                            }
                        }
                        start = end;
                    }
                    for slot in slots.into_iter().flatten() {
                        match slot {
                            Slot::Node(node) => nodes.push(node),
                            Slot::Unverified(rel) => unverified.push(rel),
                        }
                    }
                } else {
                    for entry in entries {
                        check_cancelled(cancel)?;
                        match parse_record(root, &entry.path, entry.lang, &origin)? {
                            Some(record) => nodes.push(Node::of(Arc::new(record), &origin)),
                            None => unverified.push(entry.rel.clone()),
                        }
                    }
                }
                parsed_count = entries.len();
            }

            super::cache::note(|t| {
                t.parse_ms += super::cache::elapsed_ms(started);
                t.reused += from_disk_count;
                t.parsed += parsed_count;
                t.omitted += unverified.len();
                t.verified += verified_count;
            });
        }

        check_cancelled(cancel)?;
        origin.words().settle();
        let kept = nodes.len();
        let receipts = processed_hints(hints, &nodes, entries);
        let unchanged = whole_set_cached && from_disk_count == kept && previous_total == kept && unverified.is_empty();

        // Determine whether import linking can be skipped or done incrementally.
        let mut carried_file_set: Option<Arc<HashSet<String>>> = None;
        let mut carried_graph_index: Option<Arc<GraphIndex>> = None;
        let mut links_valid = false;
        let inputs: Arc<Vec<ObservedInput>> = if let Some(base) = base
            && !added_or_removed
            && !meta_changed
            && unverified.is_empty()
            && base.resolver_inputs_current()
        {
            if raw_imports_changed {
                let started = std::time::Instant::now();
                let fs = base.file_set().clone();
                let gi = base.graph_index().clone();
                for &idx in &reparsed_indices {
                    check_cancelled(cancel)?;
                    let resolved = resolve_record_imports(&nodes[idx], &fs, &gi);
                    nodes[idx].resolved_imports = resolved;
                }
                super::cache::note(|t| t.link_ms += super::cache::elapsed_ms(started));
                carried_file_set = Some(fs);
                carried_graph_index = Some(gi);
            } else {
                carried_file_set = base.file_set.get().cloned();
                carried_graph_index = base.graph_index.get().cloned();
            }
            links_valid = true;
            base.inputs.clone()
        } else if unchanged
            && let Some(disk_inputs) = persisted_inputs
            && disk_inputs.iter().all(ObservedInput::is_current)
        {
            // Cold disk hit with coherent persisted edges and verified manifest observations:
            // skip full linking completely (GraphIndex is built lazily only if needed).
            links_valid = true;
            Arc::new(disk_inputs)
        } else {
            let started = std::time::Instant::now();
            let (fs, gi, linked_inputs) = link_stable_with_index(root, &mut nodes, cancel)?;
            super::cache::note(|t| t.link_ms += super::cache::elapsed_ms(started));
            carried_file_set = Some(fs);
            carried_graph_index = Some(gi);
            Arc::new(linked_inputs)
        };

        check_cancelled(cancel)?;

        let started = std::time::Instant::now();
        let mut graph = Self::assemble(nodes, origin);
        graph.unverified = unverified;
        graph.unchanged = unchanged;
        graph.inputs = inputs;
        graph.dir_snapshot = Mutex::new(if graph.unverified.is_empty() { dir_snapshot } else { None });
        if let Some(fs) = carried_file_set {
            let _ = graph.file_set.set(fs);
        }
        if let Some(gi) = carried_graph_index {
            let _ = graph.graph_index.set(gi);
        }
        graph.signature = inventory_signature(entries);
        graph.receipts = receipts;
        if let Some(cache) = cache {
            graph.attach_lookups(key, base, cache);
        }
        super::cache::note(|t| t.assemble_ms += super::cache::elapsed_ms(started));
        let delta = base.map(|_| PersistDelta { upserted_rels, removed_rels, links_valid });
        Ok((Arc::new(graph), delta))
    }

    fn attach_lookups(&mut self, key: &str, base: Option<&Graph>, cache: &GraphCache) {
        let carried_lookups = base.and_then(|b| cache.carry_lookups(key, b.signature, self.signature));
        let lookups = match carried_lookups {
            Some(lookups) => lookups,
            None => {
                let measured = || (self.base_bytes(key, self.unchanged), self.token_index_bytes());
                let lookups = cache.lookups_for(key, self.signature, measured);
                // The query starts: it awaits the graph's token index (symbol-index.mjs `_ensureTokenIndex`), which a
                // prune from here on counts.
                lookups.lock().unwrap_or_else(std::sync::PoisonError::into_inner).queried = true;
                lookups
            }
        };
        for node in &self.nodes {
            let _ = node.runtime.set(lookups.clone());
        }
        self.lookups = lookups;
    }

    /// What a reader of the answer is told when files could not be verified: how many and which first.
    pub fn incomplete_note(&self) -> String {
        format!(
            "graph incomplete: {} file(s) changed while they were being read and are not in it this time (first: {}); anything about them is unknown, not absent",
            self.unverified.len(),
            self.unverified.iter().take(5).cloned().collect::<Vec<_>>().join(", ")
        )
    }

    /// Whether files had to be left out of this generation.
    pub fn incomplete(&self) -> bool {
        !self.unverified.is_empty()
    }

    /// The import edges are still what the resolver would make: none of the files and directories it looked at has
    /// changed since, and no read found a source file changed.
    pub fn is_fresh(&self) -> bool {
        self.unverified.is_empty() && !self.origin.stale.load(Ordering::SeqCst) && self.resolver_inputs_current()
    }

    pub(super) fn stale_resolver_inputs(&self) -> Vec<PathBuf> {
        #[cfg(test)]
        BEFORE_RESOLVER_CHECK.with(|hook| {
            if let Some(hook) = hook.borrow_mut().as_mut() {
                hook();
            }
        });
        let started = std::time::Instant::now();
        // Each input is a read of a manifest or a directory on disk, independent of the others.
        let stale: Vec<PathBuf> = self.inputs.par_iter().filter(|input| !input.is_current()).map(|input| input.path().to_path_buf()).collect();
        super::cache::note(|t| t.resolver_check_ms += super::cache::elapsed_ms(started));
        stale
    }

    pub(super) fn resolver_inputs_current(&self) -> bool {
        self.stale_resolver_inputs().is_empty()
    }

    /// Verifies only the named anchor nodes against disk so explicit file-anchored queries
    /// detect same-stamp rewrites without reading or hashing the rest of the project.
    pub(super) fn verify_nodes(&self, rels: &[String]) -> bool {
        if rels.is_empty() {
            return true;
        }
        let started = std::time::Instant::now();
        let mut bytes = Vec::new();
        let mut current = true;
        let mut verified = 0usize;
        let mut seen = HashSet::new();
        for rel in rels {
            if !seen.insert(rel.as_str()) {
                continue;
            }
            if let Some(node) = self.node(rel) {
                current &= node.verify_source_into(&mut bytes, false);
                verified += 1;
            }
        }
        super::cache::note(|t| {
            t.verify_ms += super::cache::elapsed_ms(started);
            t.verified += verified;
        });
        current
    }

    /// The relative paths whose source reads did not match this generation's digest.
    pub fn stale_files(&self) -> Vec<String> {
        self.origin.stale_files.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    /// The graph's words, by token id: a copy of the table's two buffers, read without holding its lock.
    pub fn word_table(&self) -> WordTable {
        let words = self.origin.words();
        WordTable { text: words.text.clone(), spans: words.spans.clone() }
    }

    /// A query read a source file that no longer matches the graph.
    pub fn source_stale(&self) -> bool {
        self.origin.stale.load(Ordering::SeqCst)
    }

    /// Heap bytes of the graph's parsed data; source text is read on demand and not part of it.
    pub fn base_heap_bytes(&self) -> u64 {
        self.nodes.iter().map(Node::heap_bytes).sum::<u64>()
            + self.origin.words().heap_bytes()
            + self.index.allocation_size() as u64
            + self.reverse.iter().map(|importers| 16 + 4 * importers.len() as u64).sum::<u64>()
            + self.token_index.heap_bytes()
            + self.call_index.heap_bytes()
            + self.symbol_index.heap_bytes()
            + self.current_dir_snapshot().map_or(0, |s| s.heap_bytes())
    }

    /// graph-model.mjs:167 `_estimateGraphBaseBytes` of the graph Node holds for this file set: the object
    /// build.mjs:704 assembles (nodes shaped as build-file-infos.mjs:150 `assembleGraphNodes`), or, for a set
    /// loaded unchanged from the cache, the one graph-model.mjs:72 `_deserializeGraph` returns (no call sites, the
    /// `_callsHydration` marker, `truncated` only when set, empty token lists absent).
    fn base_bytes(&self, root_key: &str, from_disk: bool) -> u64 {
        let root_units = root_key.encode_utf16().count();
        let abs = |rel: &str| js_units(root_units + 1 + rel.encode_utf16().count());
        let mut imported_by: HashMap<&str, Vec<&str>> = HashMap::with_capacity(self.nodes.len());
        for node in &self.nodes {
            for target in &node.resolved_imports {
                let sources = imported_by.entry(target.as_str()).or_default();
                if sources.last().copied() != Some(node.rel.as_str()) && !sources.contains(&node.rel.as_str()) {
                    sources.push(node.rel.as_str());
                }
            }
        }
        let words = self.word_table();
        let mut nodes = 48 + 24 * self.nodes.len() as u64;
        for node in &self.nodes {
            let symbols = 24 + node.symbols.iter().map(|s| 8 + symbol_bytes(&s)).sum::<u64>();
            let calls = match (node.calls_bytes, from_disk) {
                (Some(bytes), false) => bytes,
                _ => 0,
            };
            let tokens = if from_disk && node.tokens.is_empty() { 0 } else { js_strings(node.tokens.iter().map(|id| words.get(*id))) };
            let resolved = node.resolved_imports.iter().map(|r| 8 + abs(r)).sum::<u64>() + 24;
            let object = 48
                + field("abs", abs(&node.rel))
                + field("rel", js_str(&node.rel))
                + field("lang", js_str(node.lang))
                + field("fingerprint", js_units(16))
                + field("parseError", js_str(&node.parse_error))
                + field("rawImports", js_strings(node.raw_imports.iter().map(String::as_str)))
                + field("resolvedImportsRel", js_strings(node.resolved_imports.iter().map(String::as_str)))
                + field("resolvedImports", resolved)
                + field("importedBy", js_strings(imported_by.get(node.rel.as_str()).into_iter().flatten().copied()))
                + field("packageName", js_str(&node.package_name))
                + field("namespaceName", js_str(&node.namespace_name))
                + field("goPackageName", js_str(&node.go_package_name))
                + field("topLevelTypes", js_strings(node.top_level_types.iter().map(String::as_str)))
                + field("tokenSymbols", tokens)
                + field("symbols", symbols)
                + field("calls", calls);
            nodes += js_str(&node.rel) + object;
        }
        let reverse_bytes: u64 = 48 + imported_by.iter().map(|(t, set)| 24 + js_str(t) + 48 + set.iter().map(|s| 16 + js_str(s)).sum::<u64>()).sum::<u64>();
        let mut bytes = 48
            + field("cwd", js_units(root_units))
            + field("nodes", nodes)
            + field("reverse", reverse_bytes)
            + field("schemaVersion", js_str(SCHEMA_VERSION))
            + field("builtAt", 8)
            + field("signature", js_units(SIGNATURE_UNITS))
            + field("_symbolTokenIndexDirty", 4);
        if !from_disk {
            bytes += field("truncated", 4);
        }
        if from_disk {
            bytes += field("_callsHydration", js_str("pending"));
        }
        bytes
    }

    /// symbol-index.mjs:73 `_buildTokenIndex`'s byte count: per token its first file as a bare ordinal, a second
    /// file turning it into an array, each further file one more item; 16 per node. Computed directly from
    /// `self.token_index` in O(unique words) without hashing token strings.
    fn token_index_bytes(&self) -> u64 {
        let words = self.word_table();
        let mut bytes = 48 + 2 * 24 + 16 * self.nodes.len() as u64;
        for id in 0..words.slot_count() {
            let count = self.token_index.count(id) as u64;
            if count == 0 {
                continue;
            }
            let token = words.get(id as u32);
            bytes += 24 + js_str(token) + 8;
            if count >= 2 {
                bytes += (24 + 2 * 16 - 8) + (count - 2) * 16;
            }
        }
        bytes
    }

    /// A small explicit set of files on their own, rooted at `root`, without walking the project
    /// or linking edges. Returns `Ok(None)` when any file is outside `root`, unsupported, or over
    /// `MAX_FILE_BYTES`, so the caller can fall back to the full graph.
    pub(super) fn build_files(root: &Path, files: &[PathBuf], cancel: Option<&AtomicBool>) -> Result<Option<Graph>, String> {
        check_cancelled(cancel)?;
        if files.is_empty() {
            return Ok(None);
        }
        let mut targets: Vec<(PathBuf, String, &'static str)> = Vec::with_capacity(files.len());
        let mut seen = HashSet::new();
        for file in files {
            check_cancelled(cancel)?;
            let Some(lang) = file.extension().and_then(|s| s.to_str()).and_then(lang_for).map(lang_static) else {
                return Ok(None);
            };
            let meta = match std::fs::metadata(file) {
                Ok(meta) => meta,
                Err(_) => return Ok(None),
            };
            if !meta.is_file() || meta.len() > MAX_FILE_BYTES {
                return Ok(None);
            }
            let (path, rel) = match file.strip_prefix(root) {
                Ok(relative) => (file.clone(), relative.to_string_lossy().replace('\\', "/")),
                Err(_) => {
                    let rel = super::dispatch::display_rel(file, root);
                    if rel.is_empty() || Path::new(&rel).is_absolute() {
                        return Ok(None);
                    }
                    (root.join(&rel), rel)
                }
            };
            if seen.insert(rel.clone()) {
                targets.push((path, rel, lang));
            }
        }
        let origin = Origin::new(root, None);
        let started = std::time::Instant::now();
        let parse_one = |(path, rel, lang): &(PathBuf, String, &'static str)| -> Result<Slot, String> {
            check_cancelled(cancel)?;
            match parse_record(root, path, lang, &origin)? {
                Some(record) => Ok(Slot::Node(Node::of(Arc::new(record), &origin))),
                None => Ok(Slot::Unverified(rel.clone())),
            }
        };
        let made: Vec<Slot> = if targets.len() > 4 {
            targets.par_iter().map(parse_one).collect::<Result<Vec<_>, _>>()?
        } else {
            targets.iter().map(parse_one).collect::<Result<Vec<_>, _>>()?
        };
        check_cancelled(cancel)?;
        let mut nodes = Vec::with_capacity(made.len());
        let mut unverified = Vec::new();
        for slot in made {
            match slot {
                Slot::Node(node) => nodes.push(node),
                Slot::Unverified(rel) => unverified.push(rel),
            }
        }
        super::cache::note(|t| {
            t.parse_ms += super::cache::elapsed_ms(started);
            t.parsed += nodes.len();
            t.omitted += unverified.len();
        });
        origin.words().settle();
        let mut graph = Self::assemble(nodes, origin);
        graph.unverified = unverified;
        Ok(Some(graph))
    }

    fn reparse_nodes(&self, target_set: &HashSet<&str>, carry_imports: bool, cancel: Option<&AtomicBool>) -> Result<Reparsed, String> {
        check_cancelled(cancel)?;
        let origin = self.origin.successor();
        let started = std::time::Instant::now();
        let mut nodes = Vec::with_capacity(self.nodes.len());
        let mut unverified: Vec<String> = self.unverified.iter().filter(|rel| !target_set.contains(rel.as_str())).cloned().collect();
        let mut raw_imports_changed = false;
        let mut meta_changed = false;
        let mut upserted_rels = Vec::new();
        let mut removed_rels = Vec::new();
        let mut reparsed_indices = Vec::new();
        let (mut reused, mut parsed, mut omitted) = (0usize, 0usize, 0usize);

        for node in &self.nodes {
            if !target_set.contains(node.rel.as_str()) {
                let mut carried = Node::of(node.record.clone(), &origin);
                if carry_imports {
                    carried.resolved_imports = node.resolved_imports.clone();
                }
                nodes.push(carried);
                reused += 1;
                continue;
            }
            check_cancelled(cancel)?;
            let path = self.origin.root.join(&node.rel);
            let eligible = std::fs::symlink_metadata(&path).ok().is_some_and(|m| m.is_file() && m.len() <= MAX_FILE_BYTES);
            if !eligible {
                meta_changed = true;
                removed_rels.push(node.rel.clone());
                continue;
            }
            parsed += 1;
            match parse_record(&self.origin.root, &path, node.lang, &origin)? {
                Some(record) => {
                    if carry_imports {
                        if record.package_name != node.package_name
                            || record.namespace_name != node.namespace_name
                            || record.top_level_types != node.top_level_types
                        {
                            meta_changed = true;
                        }
                        if record.raw_imports != node.raw_imports {
                            raw_imports_changed = true;
                        }
                    }
                    let mut updated = Node::of(Arc::new(record), &origin);
                    if carry_imports {
                        updated.resolved_imports = node.resolved_imports.clone();
                    }
                    upserted_rels.push(node.rel.clone());
                    reparsed_indices.push(nodes.len());
                    nodes.push(updated);
                }
                None => {
                    unverified.push(node.rel.clone());
                    removed_rels.push(node.rel.clone());
                    meta_changed = true;
                    omitted += 1;
                }
            }
        }
        check_cancelled(cancel)?;
        super::cache::note(|t| {
            t.parse_ms += super::cache::elapsed_ms(started);
            t.reused += reused;
            t.parsed += parsed;
            t.omitted += omitted;
        });
        origin.words().settle();
        Ok(Reparsed { origin, nodes, unverified, raw_imports_changed, meta_changed, upserted_rels, removed_rels, reparsed_indices })
    }

    /// Re-parses only `rels` against the current generation, carrying over every other node's
    /// record and edges without walking the tree. Incrementally re-links only `rels` when only
    /// `raw_imports` changed, and re-links everything only when package/namespace/types/membership
    /// or manifests changed.
    pub(super) fn reparse_subset(
        &self,
        key: &str,
        rels: &[String],
        hints: &Receipts,
        force_relink: bool,
        cache: Option<&GraphCache>,
        cancel: Option<&AtomicBool>,
    ) -> Result<(Arc<Graph>, PersistDelta), String> {
        let target_set: HashSet<&str> = rels.iter().map(String::as_str).collect();
        let Reparsed { origin, mut nodes, unverified, raw_imports_changed, meta_changed, upserted_rels, removed_rels, reparsed_indices } =
            self.reparse_nodes(&target_set, true, cancel)?;

        let carried_file_set: Option<Arc<HashSet<String>>>;
        let carried_graph_index: Option<Arc<GraphIndex>>;
        let mut links_valid = false;
        let inputs = if meta_changed || force_relink || !self.resolver_inputs_current() {
            let linking = std::time::Instant::now();
            let (fs, gi, linked) = link_stable_with_index(&self.origin.root, &mut nodes, cancel)?;
            super::cache::note(|t| t.link_ms += super::cache::elapsed_ms(linking));
            carried_file_set = Some(fs);
            carried_graph_index = Some(gi);
            Arc::new(linked)
        } else {
            if raw_imports_changed {
                let linking = std::time::Instant::now();
                let fs = self.file_set().clone();
                let gi = self.graph_index().clone();
                for &idx in &reparsed_indices {
                    check_cancelled(cancel)?;
                    nodes[idx].resolved_imports = resolve_record_imports(&nodes[idx], &fs, &gi);
                }
                super::cache::note(|t| t.link_ms += super::cache::elapsed_ms(linking));
                carried_file_set = Some(fs);
                carried_graph_index = Some(gi);
            } else {
                carried_file_set = self.file_set.get().cloned();
                carried_graph_index = self.graph_index.get().cloned();
            }
            links_valid = true;
            self.inputs.clone()
        };

        check_cancelled(cancel)?;
        let base_key = key.trim_end_matches('/');
        let mut receipts = self.receipts.clone();
        for rel in &target_set {
            let id = format!("{base_key}/{}", fold(rel));
            if unverified.iter().any(|u| u == rel) {
                receipts.remove(&id);
            } else if let Some(&rev) = hints.get(&id) {
                receipts.insert(id, rev);
            }
        }
        let signature = signature_of(nodes.iter().map(|n| (n.rel.as_str(), n.fingerprint)));

        let assembling = std::time::Instant::now();
        let keep_snapshot = removed_rels.is_empty() && unverified.is_empty();
        let mut graph = Self::assemble(nodes, origin);
        graph.unverified = unverified;
        graph.unchanged = false;
        graph.inputs = inputs;
        graph.dir_snapshot = Mutex::new(if keep_snapshot { self.current_dir_snapshot() } else { None });
        if let Some(fs) = carried_file_set {
            let _ = graph.file_set.set(fs);
        }
        if let Some(gi) = carried_graph_index {
            let _ = graph.graph_index.set(gi);
        }
        graph.signature = signature;
        graph.receipts = receipts;
        if let Some(cache) = cache {
            graph.attach_lookups(key, Some(self), cache);
        }
        super::cache::note(|t| t.assemble_ms += super::cache::elapsed_ms(assembling));
        Ok((Arc::new(graph), PersistDelta { upserted_rels, removed_rels, links_valid }))
    }

    /// Re-parses only `rels` on a standalone (`build_files`) graph without linking or caching.
    pub(super) fn reparse_subset_standalone(&self, rels: &[String], cancel: Option<&AtomicBool>) -> Result<Arc<Graph>, String> {
        let target_set: HashSet<&str> = rels.iter().map(String::as_str).collect();
        let Reparsed { origin, nodes, unverified, .. } = self.reparse_nodes(&target_set, false, cancel)?;
        let mut graph = Self::assemble(nodes, origin);
        graph.unverified = unverified;
        Ok(Arc::new(graph))
    }

    /// A view of this graph with persistently unstable files omitted into `unverified`, so the
    /// query can still answer for the rest of the project with a completeness warning.
    pub(super) fn without_unverified(&self, drop_rels: &HashSet<String>) -> Arc<Graph> {
        let origin = self.origin.successor();
        let mut nodes = Vec::with_capacity(self.nodes.len());
        for node in &self.nodes {
            if drop_rels.contains(&node.rel) {
                continue;
            }
            let mut carried = Node::of(node.record.clone(), &origin);
            carried.resolved_imports = node.resolved_imports.clone();
            let _ = carried.runtime.set(self.lookups.clone());
            nodes.push(carried);
        }
        let mut unverified = self.unverified.clone();
        let mut added: Vec<String> = drop_rels.iter().filter(|rel| !unverified.contains(*rel)).cloned().collect();
        added.sort();
        unverified.extend(added);
        let mut graph = Self::assemble(nodes, origin);
        graph.unverified = unverified;
        graph.inputs = self.inputs.clone();
        graph.signature = self.signature;
        graph.receipts = self.receipts.clone();
        graph.lookups = self.lookups.clone();
        Arc::new(graph)
    }

    fn assemble(nodes: Vec<Node>, origin: Arc<Origin>) -> Graph {
        let hasher = hashbrown::DefaultHashBuilder::default();
        let mut index = hashbrown::HashTable::with_capacity(nodes.len());
        for (at, node) in nodes.iter().enumerate() {
            index.insert_unique(hasher.hash_one(node.rel.as_str()), at as u32, |&at| hasher.hash_one(nodes[at as usize].rel.as_str()));
        }
        let position = |rel: &str| index.find(hasher.hash_one(rel), |&at| nodes[at as usize].rel == rel).copied();
        let mut importers: Vec<Vec<u32>> = vec![Vec::new(); nodes.len()];
        for (from, node) in nodes.iter().enumerate() {
            for target in &node.resolved_imports {
                if *target != node.rel
                    && let Some(to) = position(target)
                {
                    importers[to as usize].push(from as u32);
                }
            }
        }
        let reverse = importers
            .into_iter()
            .map(|mut from| {
                from.sort_unstable_by(|a, b| nodes[*a as usize].rel.cmp(&nodes[*b as usize].rel));
                from.dedup();
                from.into_boxed_slice()
            })
            .collect();
        let slot_count = origin.words().spans.len();
        let token_index = TokenIndex::build(&nodes, slot_count);
        let call_index = CallIndex::build(&nodes, slot_count);
        let symbol_index = SymbolIndex::build(&nodes);
        Graph {
            nodes,
            index,
            hasher,
            reverse,
            token_index,
            call_index,
            symbol_index,
            unverified: Vec::new(),
            receipts: Receipts::new(),
            unchanged: false,
            lookups: Lookups::default(),
            signature: 0,
            inputs: Arc::default(),
            dir_snapshot: Mutex::new(None),
            file_set: OnceLock::new(),
            graph_index: OnceLock::new(),
            exposing: super::exports::ExposingCache::default(),
            origin,
        }
    }
}
/// The eligible files of a graph over `root`, sorted, each with its fingerprint, plus a
/// [`DirSnapshot`] of the non-ignored directory tree for fast warm verification. Prunes `.git`
/// and any excluded nested project roots during traversal.
fn indexed_files_with_snapshot(
    root: &Path,
    key: &str,
    excluded: &[PathBuf],
    cancel: Option<&AtomicBool>,
) -> Result<(Vec<Entry>, Option<Arc<DirSnapshot>>), String> {
    check_cancelled(cancel)?;
    let base = key.trim_end_matches('/');
    let prefixes: Vec<String> = excluded.iter().map(|path| path_key(path)).collect();
    let skip_dir = |dir: &Path| {
        if is_cancelled(cancel) {
            return true;
        }
        if dir.file_name().is_some_and(|n| n == ".git") {
            return true;
        }
        if prefixes.is_empty() {
            return false;
        }
        let dir_key = path_key(dir);
        prefixes.iter().any(|prefix| dir_key == *prefix || dir_key.starts_with(&format!("{prefix}/")))
    };
    let (mut candidates, visited_dirs) = walk_classified_files_and_dirs(
        root,
        |p| if is_cancelled(cancel) { None } else { p.extension().and_then(|s| s.to_str()).and_then(lang_for) },
        skip_dir,
    )?;
    check_cancelled(cancel)?;
    candidates.par_sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let entries: Vec<Entry> = candidates
        .into_iter()
        .filter_map(|(path, lang, meta)| {
            if meta.len() > MAX_FILE_BYTES {
                return None;
            }
            let rel = rel_of(root, &path)?;
            let identity = format!("{base}/{}", fold(&rel));
            Some(Entry { path, rel, lang: lang_static(lang), stamp: stamp_of(&meta), identity })
        })
        .collect();
    check_cancelled(cancel)?;
    let indexed_rels: HashSet<&str> = entries.iter().map(|e| e.rel.as_str()).collect();
    let snapshot = DirSnapshot::build(root, visited_dirs, &indexed_rels, cancel);
    check_cancelled(cancel)?;
    Ok((entries, snapshot))
}
/// The bytes of a file and the fingerprint they were read at, from one observation: the metadata before and after the read
/// must agree with each other and with the length read. `None`: the file changed while it was being read, the bytes may be
/// a mixture and are discarded.
fn read_observed(canonical_root: &Path, rel: &Path) -> Option<(Vec<u8>, (u64, u64))> {
    let (file, path) = open_source_raw(canonical_root, rel)?;
    let before_meta = file.metadata(&mixdog_fsio::Unlaned).ok()?;
    if !is_regular_file_meta(&before_meta) {
        return None;
    }
    let before = stamp_of(&before_meta)?;
    if before.0 > MAX_FILE_BYTES {
        return None;
    }
    let mut bytes = Vec::with_capacity(before.0 as usize);
    (&file).take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes).ok()?;
    #[cfg(test)]
    AFTER_READ.with(|hook| {
        if let Some(hook) = hook.borrow_mut().as_mut() {
            hook();
        }
    });
    let after = stamp_of(&file.metadata(&mixdog_fsio::Unlaned).ok()?)?;
    (before == after && before.0 == bytes.len() as u64 && before.0 <= MAX_FILE_BYTES && source_here(&file, &path)).then_some((bytes, before))
}
fn relative_to<'a>(root: &Path, path: &'a Path) -> Result<&'a Path, String> {
    path.strip_prefix(root).map_err(|e| format!("path is outside graph root ({}): {e}", path.display()))
}

/// Parsed file ready for bulk word-table interning without holding `Words` during tree-sitter parsing.
struct ParsedFile {
    rel: String,
    lang: &'static str,
    scan_lang: Option<ScanLang>,
    parse_error: String,
    symbols: Symbols,
    raw_imports: Vec<String>,
    package_name: String,
    namespace_name: String,
    go_package_name: String,
    top_level_types: Vec<String>,
    tokens: Vec<String>,
    token_ident_counts: Vec<u32>,
    calls: Option<Vec<(String, u64)>>,
    calls_bytes: Option<u64>,
    has_reexports: bool,
    fingerprint: (u64, u64),
    digest: [u8; 32],
    read_at_ms: u64,
}

fn parse_file_unlocked(root: &Path, canonical_root: &Path, path: &Path, lang: &'static str) -> Result<Option<ParsedFile>, String> {
    #[cfg(test)]
    PARSED.with(|n| n.set(n.get() + 1));
    let relative = relative_to(root, path)?;
    let read_at_ms = wall_ms();
    let Some((bytes, fingerprint)) = read_observed(canonical_root, relative) else { return Ok(None) };
    let digest = digest_of(&bytes);
    Ok(Some(parsed_file_of(relative, path, bytes, digest, fingerprint, read_at_ms, lang)))
}

#[allow(clippy::too_many_arguments, reason = "one file's parsed fields before word-table interning")]
fn parsed_file_of(relative: &Path, path: &Path, bytes: Vec<u8>, digest: [u8; 32], fingerprint: (u64, u64), read_at_ms: u64, lang: &'static str) -> ParsedFile {
    let rel = relative.to_string_lossy().replace('\\', "/");
    let (text, parse_error) = match String::from_utf8(bytes) {
        Ok(text) => (text, String::new()),
        Err(_) => (String::new(), "unsupported source encoding; file not indexed".to_string()),
    };
    let scan_lang = scan_lang_for_path(path);
    let extraction = match (scan_lang, parse_error.is_empty()) {
        (Some(scan), true) => outline::extract(&text, lang, scan),
        _ => outline::Extraction::default(),
    };
    let raw_calls = if parse_error.is_empty() { extraction.calls } else { None };
    let calls_bytes = raw_calls.as_ref().map(|calls| 24 + calls.iter().map(|c| 8 + call_bytes(c)).sum::<u64>());
    let calls = raw_calls.as_deref().map(|cs| pack_raw_calls(&extraction.symbols, cs));
    let has_reexports = parse_error.is_empty() && super::exports::text_has_reexports(lang, &text);
    let top_level_types = extract_top_level_types(&text, lang);
    let symbols = Symbols::from_extraction(&extraction.symbols, &extraction.symbol_decl_cols);
    ParsedFile {
        rel,
        lang,
        scan_lang,
        parse_error,
        symbols,
        raw_imports: extraction.imports,
        package_name: extraction.package_name,
        namespace_name: extraction.namespace_name,
        go_package_name: extraction.go_package_name,
        top_level_types,
        tokens: extraction.tokens,
        token_ident_counts: extraction.token_ident_counts,
        calls,
        calls_bytes,
        has_reexports,
        fingerprint,
        digest,
        read_at_ms,
    }
}

fn finish_parsed_file(pf: ParsedFile, words: &mut Words, words_arc: &Arc<Mutex<Words>>) -> Record {
    let raw_counts = TokenCounts::from_counts(&pf.token_ident_counts);
    let (tokens, token_counts) = Origin::intern_tokens_with_counts_locked(words, &pf.tokens, &raw_counts);
    let calls = pf.calls.as_deref().map(|cs| Origin::intern_packed_calls_locked(words, cs));
    Record {
        rel: pf.rel,
        lang: pf.lang,
        scan_lang: pf.scan_lang,
        parse_error: pf.parse_error,
        symbols: pf.symbols,
        raw_imports: pf.raw_imports,
        package_name: pf.package_name,
        namespace_name: pf.namespace_name,
        go_package_name: pf.go_package_name,
        top_level_types: pf.top_level_types,
        tokens,
        token_counts,
        calls,
        calls_bytes: pf.calls_bytes,
        has_reexports: pf.has_reexports,
        fingerprint: Some(pf.fingerprint),
        digest: pf.digest,
        read_at_ms: pf.read_at_ms,
        weight: 0,
        words: words_arc.clone(),
    }
    .weigh()
}

/// Parses one file and drops its text: only what the graph keeps survives. `None`: the file could not be verified.
fn parse_record(root: &Path, path: &Path, lang: &'static str, origin: &Origin) -> Result<Option<Record>, String> {
    let Some(pf) = parse_file_unlocked(root, &origin.canonical_root, path, lang)? else { return Ok(None) };
    let mut words = origin.words();
    Ok(Some(finish_parsed_file(pf, &mut words, &origin.words)))
}

/// The coarsest step a file system's modification time takes (FAT's two seconds).
const STAMP_STEP_MS: u64 = 2_000;

fn wall_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| u64::try_from(since.as_millis()).unwrap_or(0))
}

/// The cached file's stamp can only be the stamp of the bytes it was parsed from: it was last modified more than a step
/// of the file system's clock before those bytes were read, so any rewrite since moved the modification time on. A
/// record another lifetime wrote then stands on its stamp alone, as an index of git's does.
fn settled_stamp(read_at_ms: u64, mtime_ns: u64) -> bool {
    read_at_ms > 0 && (mtime_ns / 1_000_000).saturating_add(STAMP_STEP_MS) < read_at_ms
}

/// The record of a cached file another lifetime of the ledger wrote, whose stamp may be the stamp of other bytes (a rewrite
/// inside the clock's granularity that no notice of this lifetime covers): the source is read once, and the record stands
/// when those bytes are the ones it was parsed from; otherwise the bytes read are parsed (`false`). `None`: the source could
/// not be verified.
fn verified_from_decoded(
    root: &Path,
    entry: &Entry,
    mut rec: DecodedRecord,
    base_words: &[String],
    origin: &Origin,
) -> Result<Option<(Record, Vec<String>, bool)>, String> {
    #[cfg(test)]
    VERIFIED_READS.with(|n| n.set(n.get() + 1));
    let relative = relative_to(root, &entry.path)?;
    let read_at_ms = wall_ms();
    let Some((bytes, fingerprint)) = read_observed(&origin.canonical_root, relative) else { return Ok(None) };
    let read = digest_of(&bytes);
    if read == rec.digest && Some(fingerprint) == entry.stamp {
        let old_counts = std::mem::take(&mut rec.token_counts);
        let (tokens, token_counts, calls) = {
            let mut words = origin.words();
            let (tokens, token_counts) = match std::mem::replace(&mut rec.tokens, DecodedTokens::Base(Box::new([]))) {
                DecodedTokens::Base(ids) => {
                    let mut pairs: Vec<(u32, u32)> =
                        ids.iter().enumerate().map(|(i, &id)| (words.acquire(&base_words[id as usize]), old_counts.get(i))).collect();
                    pairs.sort_unstable_by_key(|&(id, _)| id);
                    let mut out_ids = Vec::with_capacity(pairs.len());
                    let mut out_cnt: Vec<u32> = Vec::with_capacity(pairs.len());
                    for (id, cnt) in pairs {
                        if out_ids.last().copied() == Some(id) {
                            words.release(id);
                            if let Some(last) = out_cnt.last_mut() {
                                *last = (*last).max(cnt);
                            }
                        } else {
                            out_ids.push(id);
                            out_cnt.push(cnt);
                        }
                    }
                    (out_ids.into_boxed_slice(), TokenCounts::from_counts(&out_cnt))
                }
                DecodedTokens::Delta(toks) => Origin::intern_tokens_with_counts_locked(&mut words, &toks, &old_counts),
            };
            let calls = match std::mem::replace(&mut rec.calls, DecodedCalls::None) {
                DecodedCalls::None => None,
                DecodedCalls::Base(compact) => {
                    let entries: Vec<CompactCall> = compact
                        .iter()
                        .map(|mut c| {
                            c.callee = words.acquire(&base_words[c.callee as usize]);
                            c
                        })
                        .collect();
                    Some(CompactCalls::from_entries(entries))
                }
                DecodedCalls::Delta(groups) => Some(Origin::intern_delta_calls_locked(&mut words, groups)),
            };
            (tokens, token_counts, calls)
        };
        let (record, resolved_imports) = record_from_decoded(rec, tokens, token_counts, calls, read_at_ms, &entry.path, entry.lang, origin);
        return Ok(Some((record, resolved_imports, true)));
    }
    #[cfg(test)]
    PARSED.with(|n| n.set(n.get() + 1));
    let pf = parsed_file_of(relative, &entry.path, bytes, read, fingerprint, read_at_ms, entry.lang);
    let mut words = origin.words();
    Ok(Some((finish_parsed_file(pf, &mut words, &origin.words), Vec::new(), false)))
}
type LinkedIndex = (Arc<HashSet<String>>, Arc<GraphIndex>, Vec<ObservedInput>);

/// Links, and links again while a file the resolver looked at changed after (or while) it was looked at: the edges
/// are only kept with inputs whose stamps are the ones they were made from.
fn link_stable_with_index(root: &Path, nodes: &mut [Node], cancel: Option<&AtomicBool>) -> Result<LinkedIndex, String> {
    for _ in 0..3 {
        check_cancelled(cancel)?;
        let (files, index, mut inputs) = link_with_index(root, nodes);
        check_cancelled(cancel)?;
        #[cfg(test)]
        AFTER_LINK.with(|hook| {
            if let Some(hook) = hook.borrow_mut().as_mut() {
                hook();
            }
        });
        inputs.sort();
        inputs.dedup();
        inputs.shrink_to_fit();
        if inputs.iter().all(ObservedInput::is_current) {
            return Ok((files, index, inputs));
        }
    }
    Err("code_graph: the project's manifests kept changing while its imports were linked".to_owned())
}
