//! The project graph a `code_graph` query answers from: one node per indexed source file,
//! built from `mixdog-graph`'s parse (symbols, call sites, tokens, raw imports) and the
//! import edges resolved over the indexed file set.
#![allow(clippy::disallowed_methods, reason = "blocking filesystem reads; the whole call runs on the graph helper's build thread (engine::GraphEngine::query)")]

use std::collections::{HashMap, HashSet};
use std::hash::BuildHasher as _;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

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
use super::store::{DecodedCalls, DecodedEdges, DecodedRecord, DecodedTokens, PackedWords, PersistDelta, StoredAt, StoredCell};
use super::symbols::{CompactCall, CompactCalls, Sym, Symbols, TokenCounts, pack_raw_calls};

mod decoded;
mod dir_snapshot;
mod generation;
mod index;
mod link;
mod measure;
mod parse;
mod source;
mod words;

pub(super) use dir_snapshot::{DirSnapshot, FastVerify, is_ignore_file};
pub(super) use index::SymbolGroup;
use index::{EdgePostings, SymbolIndex, WordPostings};
pub(super) use measure::{Lookups, Runtime};
use measure::{js_str, js_strings};
use source::stamp_of;
pub(super) use source::{Source, has_forced_mismatches};
pub(super) use words::Words;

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
    words: Arc<RwLock<Words>>,
}

impl Drop for Record {
    fn drop(&mut self) {
        let mut words = self.words.write().unwrap_or_else(std::sync::PoisonError::into_inner);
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
        let strings = |items: &Vec<String>| items.capacity() as u64 * 24 + items.iter().map(|s| s.capacity() as u64).sum::<u64>();
        self.parse_error.shrink_to_fit();
        self.package_name.shrink_to_fit();
        self.namespace_name.shrink_to_fit();
        self.go_package_name.shrink_to_fit();
        self.raw_imports.shrink_to_fit();
        self.top_level_types.shrink_to_fit();
        let symbols = self.symbols.heap_bytes();
        self.weight = (std::mem::size_of::<Record>()
            + self.parse_error.capacity()
            + self.package_name.capacity()
            + self.namespace_name.capacity()
            + self.go_package_name.capacity()) as u64
            + symbols
            + strings(&self.raw_imports)
            + strings(&self.top_level_types)
            + 4 * self.tokens.len() as u64
            + self.token_counts.heap_bytes()
            + self.calls.as_ref().map_or(0, CompactCalls::heap_bytes);
        self
    }
}

/// One file in one generation of a graph: the shared record and the generation's own origin (so a
/// read that finds the file changed marks this generation and no other). Forward and reverse import
/// edges live in compact CSR tables on [`Graph`].
pub(super) struct Node {
    /// Relative to the graph's root: of its own, as a folder's graph shares the records of its project's.
    pub rel: String,
    record: Arc<Record>,
    /// Where this file's source is read from when a query needs it: nodes keep no text.
    origin: Arc<Origin>,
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
    words: Arc<RwLock<Words>>,
    /// Where a source that is not what its record was parsed from is reported: the ledger keeps it (surviving the graph's
    /// eviction) until a refresh processes that revision.
    invalid: Option<Arc<Ledger>>,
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
        self.rooted(self.root.clone(), self.canonical_root.clone())
    }

    /// The origin of the graph of `root`, a folder of this one, over the same words.
    fn folder(&self, root: &Path) -> Arc<Self> {
        self.rooted(root.to_path_buf(), mixdog_workspace::pathguard::canonical(root).unwrap_or_else(|_| root.to_path_buf()))
    }

    fn rooted(&self, root: PathBuf, canonical_root: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            root,
            canonical_root,
            stale: AtomicBool::new(false),
            stale_files: Mutex::default(),
            words: self.words.clone(),
            invalid: self.invalid.clone(),
        })
    }

    fn words_read(&self) -> std::sync::RwLockReadGuard<'_, Words> {
        self.words.read().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn words_write(&self) -> std::sync::RwLockWriteGuard<'_, Words> {
        self.words.write().unwrap_or_else(std::sync::PoisonError::into_inner)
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
}

#[cfg(test)]
thread_local! {
    /// How many of the calling thread's next disk reads of a source act as if the file had changed meanwhile.
    pub(super) static FORCED_MISMATCHES: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Lazily populated, evictable import resolver state (`file_set` and [`GraphIndex`]) together
/// with their accounted heap bytes so cache admission and budget pruning see and can clear them.
#[derive(Clone, Default)]
pub(super) struct ResolverCache {
    pub(super) file_set: Option<Arc<HashSet<String>>>,
    pub(super) file_set_bytes: u64,
    pub(super) graph_index: Option<Arc<GraphIndex>>,
    pub(super) graph_index_bytes: u64,
}

fn hash_set_strings_bytes(set: &HashSet<String>) -> u64 {
    let table = (set.capacity() * (std::mem::size_of::<String>() + 1)) as u64;
    let texts: u64 = set.iter().map(|s| s.capacity() as u64).sum();
    std::mem::size_of::<HashSet<String>>() as u64 + table + texts
}

pub(super) fn observed_inputs_heap_bytes(inputs: &[ObservedInput]) -> u64 {
    inputs.iter().map(|input| (std::mem::size_of::<ObservedInput>() + input.path().as_os_str().len()) as u64).sum()
}

/// Estimates the heap footprint of a [`GraphIndex`] built over `nodes` and `inputs` from the
/// exact per-language index structures populated by `mixdog-graph`'s `build_graph_index`.
fn estimate_graph_index_bytes(nodes: &[Node], inputs: &[ObservedInput]) -> u64 {
    const MAP_ENTRY_OVERHEAD: u64 = (std::mem::size_of::<(String, Vec<String>)>() + 1) as u64;
    const STR_HDR: u64 = std::mem::size_of::<String>() as u64;
    let mut bytes = std::mem::size_of::<GraphIndex>() as u64;
    let mut java_pkgs: HashSet<&str> = HashSet::new();
    let mut cs_ns: HashSet<&str> = HashSet::new();
    let mut go_dirs: HashSet<&str> = HashSet::new();
    let mut swift_keys: HashSet<&str> = HashSet::new();
    let mut objc_names: HashSet<&str> = HashSet::new();
    for node in nodes {
        let rel = node.rel.as_str();
        let val_bytes = STR_HDR + rel.len() as u64;
        match node.lang {
            "java" | "kotlin" => {
                let pkg = node.package_name.as_str();
                if !pkg.is_empty() {
                    if java_pkgs.insert(pkg) {
                        bytes += MAP_ENTRY_OVERHEAD + pkg.len() as u64;
                    }
                    bytes += val_bytes;
                }
                for ty in &node.top_level_types {
                    let fqcn_len = if pkg.is_empty() { ty.len() } else { pkg.len() + 1 + ty.len() };
                    bytes += MAP_ENTRY_OVERHEAD + fqcn_len as u64 + val_bytes;
                }
            }
            "csharp" if !node.namespace_name.is_empty() => {
                let ns = node.namespace_name.as_str();
                if cs_ns.insert(ns) {
                    bytes += MAP_ENTRY_OVERHEAD + ns.len() as u64;
                }
                bytes += val_bytes;
            }
            "go" => {
                let dir = rel.rsplit_once('/').map_or("", |(d, _)| d);
                if go_dirs.insert(dir) {
                    bytes += MAP_ENTRY_OVERHEAD + dir.len() as u64;
                }
                bytes += val_bytes;
            }
            "elixir" => {
                let lower = rel.to_ascii_lowercase();
                if (lower.starts_with("lib/") || lower.contains("/lib/")) && (lower.ends_with(".ex") || lower.ends_with(".exs")) {
                    bytes += MAP_ENTRY_OVERHEAD + rel.len() as u64 + val_bytes;
                }
            }
            "swift" => {
                let base = rel.rsplit('/').next().unwrap_or(rel);
                let stem = base.rsplit_once('.').map_or(base, |(s, _)| s);
                if !stem.is_empty() {
                    if swift_keys.insert(stem) {
                        bytes += MAP_ENTRY_OVERHEAD + stem.len() as u64;
                    }
                    bytes += val_bytes;
                }
                if let Some(after) = rel.split("/Sources/").nth(1).or_else(|| rel.strip_prefix("Sources/"))
                    && let Some(module) = after.split('/').next().filter(|m| !m.is_empty())
                {
                    if swift_keys.insert(module) {
                        bytes += MAP_ENTRY_OVERHEAD + module.len() as u64;
                    }
                    bytes += val_bytes;
                }
            }
            "scala" => {
                if rel.ends_with(".scala") || rel.ends_with(".sc") {
                    bytes += MAP_ENTRY_OVERHEAD + rel.len() as u64 + val_bytes;
                }
            }
            "objc" | "c" => {
                let name = rel.rsplit('/').next().unwrap_or(rel);
                if name.ends_with(".h") || name.ends_with(".m") || name.ends_with(".mm") {
                    if objc_names.insert(name) {
                        bytes += MAP_ENTRY_OVERHEAD + name.len() as u64;
                    }
                    bytes += val_bytes;
                    if let Some((parent, _)) = rel.rsplit_once('/') {
                        let dir = parent.rsplit('/').next().unwrap_or(parent);
                        bytes += MAP_ENTRY_OVERHEAD + (dir.len() + 1 + name.len()) as u64 + val_bytes;
                    }
                }
            }
            _ => {}
        }
    }
    for input in inputs {
        if let Some(file_name) = input.path().file_name().and_then(|n| n.to_str())
            && matches!(file_name, "Cargo.toml" | "package.json" | "tsconfig.json" | "jsconfig.json" | "tsconfig.base.json" | "pubspec.yaml" | "composer.json")
        {
            bytes += 128 + input.path().as_os_str().len() as u64;
        }
    }
    bytes
}

pub(super) struct Graph {
    pub nodes: Vec<Node>,
    /// Node positions, found by their rel.
    index: hashbrown::HashTable<u32>,
    hasher: hashbrown::DefaultHashBuilder,
    /// CSR forward import edges: node position -> imported node indices in import order.
    forward: Arc<EdgePostings>,
    /// Sorted node indices that had resolved imports before `without_unverified` omitted all of
    /// their targets; empty on normal graphs (zero heap allocation).
    omitted_import_sources: Box<[u32]>,
    /// CSR reverse import edges: node position -> importing node indices ordered by importer rel.
    reverse: Arc<EdgePostings>,
    /// CSR inverted token index: `word_id -> sorted node indices`.
    token_index: WordPostings,
    /// CSR reverse call-edge index: `callee_word_id -> sorted calling node indices`.
    call_index: WordPostings,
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
    pub(super) stored: StoredCell,
    lookups: Lookups,
    /// [`signature_of`] the indexed files when it was built (whole-tree builds only).
    pub signature: u64,
    /// What the import resolver looked at when it linked this graph, with the `(size, mtime)` of each as it was.
    inputs: Arc<Vec<ObservedInput>>,
    inputs_bytes: u64,
    /// Non-ignored directory snapshot for fast warm verification (carried across in-place edits
    /// and refreshed in place when an unchanged full walk builds fresher directory evidence).
    dir_snapshot: Mutex<Option<Arc<DirSnapshot>>>,
    /// Lazily populated file set and resolver index shared across barrel resolution (`exports.rs`)
    /// and incremental relinking; accounted in heap bytes and clearable under budget pressure.
    resolver: Mutex<ResolverCache>,
    pub(super) exposing: super::exports::ExposingCache,
    /// Its folders answered for as a cwd of their own ([`Graph::within`]), by their path in it. A generation starts with
    /// its predecessor's, which stand while the files of the folder do.
    views: Mutex<Vec<(String, Arc<Graph>)>>,
    /// [`note_considered`](Self::note_considered).
    considered: std::sync::atomic::AtomicU64,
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

#[cfg(test)]
thread_local! {
    /// Runs on the building thread after each link pass, before its inputs are checked.
    pub(super) static AFTER_LINK: std::cell::RefCell<Option<Box<dyn FnMut()>>> = const { std::cell::RefCell::new(None) };
}

impl Node {
    /// Compact index-time call sites for this file (`None` when no call extraction ran).
    pub fn compact_calls(&self) -> Option<&CompactCalls> {
        self.calls.as_ref()
    }

    /// Exact count of `KindRole::Identifier` AST nodes matching `id` in this file, in O(log T).
    pub fn ident_count_by_id(&self, id: u32) -> u32 {
        self.tokens.binary_search(&id).map_or(0, |pos| self.token_counts.get(pos))
    }

    /// A node of this generation over a record.
    fn of(rel: String, record: Arc<Record>, origin: &Arc<Origin>) -> Node {
        Node { rel, record, origin: origin.clone(), runtime: OnceLock::new() }
    }

    /// This file in another generation, unchanged.
    fn carried(&self, origin: &Arc<Origin>) -> Node {
        Node::of(self.rel.clone(), self.record.clone(), origin)
    }

    pub fn has_token(&self, name: &str) -> bool {
        let id = self.origin.words_read().id_of(name);
        id.is_some_and(|id| self.tokens.binary_search(&id).is_ok())
    }

    pub fn has_token_id(&self, id: u32) -> bool {
        self.tokens.binary_search(&id).is_ok()
    }
}
impl Graph {
    /// Borrows the live word table under a shared read lock without cloning its buffers.
    pub(super) fn with_words<R>(&self, f: impl FnOnce(&Words) -> R) -> R {
        let words = self.origin.words_read();
        f(&words)
    }

    /// The project root the graph was built over.
    pub fn root(&self) -> &Path {
        &self.origin.root
    }

    pub fn node_index(&self, rel: &str) -> Option<usize> {
        self.index.find(self.hasher.hash_one(rel), |&at| self.nodes[at as usize].rel == rel).map(|&at| at as usize)
    }

    pub fn node(&self, rel: &str) -> Option<&Node> {
        self.node_index(rel).map(|at| &self.nodes[at])
    }

    /// Rels of the indexed files `rel` imports, in import order.
    pub fn imports(&self, rel: &str) -> Vec<String> {
        self.node_index(rel).map(|at| self.forward.slice(at).iter().map(|&to| self.nodes[to as usize].rel.clone()).collect()).unwrap_or_default()
    }

    /// Indices of indexed nodes imported by `node_idx`, in import order.
    pub fn import_indices_of(&self, node_idx: usize) -> &[u32] {
        self.forward.slice(node_idx)
    }

    /// True when `node_idx` resolved at least one import, including imports whose targets were
    /// later omitted as persistently unverified (`without_unverified`).
    pub fn has_resolved_imports(&self, node_idx: usize) -> bool {
        !self.forward.slice(node_idx).is_empty() || self.omitted_import_sources.binary_search(&(node_idx as u32)).is_ok()
    }

    /// Relative paths of indexed nodes imported by `node_idx`, in import order.
    pub fn import_rels_of(&self, node_idx: usize) -> impl ExactSizeIterator<Item = &str> + '_ {
        self.forward.slice(node_idx).iter().map(|&to| self.nodes[to as usize].rel.as_str())
    }

    pub fn dependents(&self, rel: &str) -> Vec<String> {
        self.node_index(rel).map(|at| self.reverse.slice(at).iter().map(|&from| self.nodes[from as usize].rel.clone()).collect()).unwrap_or_default()
    }

    /// Sorted indices of nodes that directly import `rel`.
    pub fn dependent_indices(&self, rel: &str) -> &[u32] {
        self.node_index(rel).map_or(&[], |at| self.reverse.slice(at))
    }

    /// Resolves a token string to its current dense word ID in one lock acquisition.
    pub fn token_id(&self, name: &str) -> Option<u32> {
        self.origin.words_read().id_of(name)
    }

    /// Sorted node indices that contain at least one `CompactCall` targeting `word_id`.
    pub fn calling_postings_by_id(&self, id: u32) -> impl ExactSizeIterator<Item = u32> + '_ {
        self.call_index.postings(id)
    }

    #[cfg(test)]
    pub(super) fn posting_payloads(&self) -> [(usize, usize); 2] {
        [self.token_index.payload(), self.call_index.payload()]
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

    /// Lazily populated, evictable set of indexed relative paths for this generation.
    pub(super) fn file_set(&self) -> Arc<HashSet<String>> {
        if let Some(fs) = self.resolver.lock().unwrap_or_else(std::sync::PoisonError::into_inner).file_set.clone() {
            return fs;
        }
        let mut set = HashSet::with_capacity(self.nodes.len());
        for node in &self.nodes {
            set.insert(node.rel.clone());
        }
        let bytes = hash_set_strings_bytes(&set);
        let built = Arc::new(set);
        let mut cache = self.resolver.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = cache.file_set.clone() {
            return existing;
        }
        cache.file_set = Some(built.clone());
        cache.file_set_bytes = bytes;
        built
    }

    /// Lazily populated, evictable import resolver index for this generation (built once on first
    /// demand for barrel re-export resolution or incremental import edits).
    pub(super) fn graph_index(&self) -> Arc<GraphIndex> {
        if let Some(gi) = self.resolver.lock().unwrap_or_else(std::sync::PoisonError::into_inner).graph_index.clone() {
            return gi;
        }
        let files = self.file_set();
        let (index, _) = build_graph_index_observing(&self.nodes, self.root(), &files);
        let bytes = estimate_graph_index_bytes(&self.nodes, &self.inputs);
        let built = Arc::new(index);
        let mut cache = self.resolver.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = cache.graph_index.clone() {
            return existing;
        }
        cache.graph_index = Some(built.clone());
        cache.graph_index_bytes = bytes;
        built
    }

    pub(super) fn cached_resolver(&self) -> ResolverCache {
        self.resolver.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    pub(super) fn resolver_heap_bytes(&self) -> u64 {
        let cache = self.resolver.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        cache.file_set_bytes + cache.graph_index_bytes
    }

    fn views(&self) -> std::sync::MutexGuard<'_, Vec<(String, Arc<Graph>)>> {
        self.views.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Heap bytes of rebuildable auxiliary caches (`file_set`, `graph_index`, `exposing`, the views).
    pub(super) fn aux_heap_bytes(&self) -> u64 {
        let views: u64 = self.views().iter().map(|(_, view)| view.own_heap_bytes() + view.aux_heap_bytes()).sum();
        self.resolver_heap_bytes() + self.exposing.heap_bytes() + views
    }

    /// Clears rebuildable auxiliary caches (`file_set`, `graph_index`, `exposing`, the views) to reclaim
    /// retained memory under budget pressure without evicting the core graph.
    pub(super) fn clear_aux_caches(&self) {
        {
            let mut cache = self.resolver.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            cache.file_set = None;
            cache.file_set_bytes = 0;
            cache.graph_index = None;
            cache.graph_index_bytes = 0;
        }
        self.exposing.clear();
        self.views().clear();
    }

    /// Every hint up to ledger revision `rev` was looked at: the ones naming a file of this graph are in its records, the
    /// others changed nothing it holds.
    pub(super) fn note_considered(&self, rev: u64) {
        self.considered.fetch_max(rev, Ordering::SeqCst);
    }

    /// Whether the hint of `revision` for `identity` needs nothing more of this graph.
    pub(super) fn has_processed(&self, identity: &str, revision: u64) -> bool {
        revision <= self.considered.load(Ordering::SeqCst) || self.receipts.get(identity) == Some(&revision)
    }

    /// Candidate files of a name: the ones whose tokens contain it (O(matches) via CSR `TokenIndex`).
    pub fn token_candidates<'a>(&'a self, name: &'a str, language: Option<&'a str>) -> impl Iterator<Item = &'a Node> {
        let key = format!("{}|{name}", language.unwrap_or("*"));
        let candidates = self
            .token_id(name)
            .into_iter()
            .flat_map(|id| self.token_index.postings(id))
            .map(|idx| &self.nodes[idx as usize])
            .filter(move |n| language.is_none_or(|l| n.lang == l));
        let mut runtime = self.lookups.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !runtime.keys.iter().any(|(k, _)| *k == key) {
            let rels = js_strings(candidates.clone().map(|n| n.rel.as_str()));
            let bytes = 24 + js_str(&key) + rels;
            runtime.keys.push((key, bytes));
        }
        drop(runtime);
        candidates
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

    /// A query read a source file that no longer matches the graph.
    pub fn source_stale(&self) -> bool {
        self.origin.stale.load(Ordering::SeqCst)
    }

    /// Heap bytes of the graph's core parsed data, indexes, directory snapshot, and resolver
    /// observations (excluding rebuildable lazy resolver and re-export caches).
    pub(super) fn core_heap_bytes(&self) -> u64 {
        self.own_heap_bytes() + self.nodes.iter().map(|n| n.record.weight).sum::<u64>() + self.origin.words_read().heap_bytes()
    }

    /// [`core_heap_bytes`](Self::core_heap_bytes) without the records and the words, which a view shares with its project's graph.
    fn own_heap_bytes(&self) -> u64 {
        (self.nodes.capacity() * std::mem::size_of::<Node>()) as u64
            + self.nodes.iter().map(|n| n.rel.capacity() as u64).sum::<u64>()
            + self.index.allocation_size() as u64
            + self.forward.heap_bytes()
            + std::mem::size_of_val(&*self.omitted_import_sources) as u64
            + self.reverse.heap_bytes()
            + self.token_index.heap_bytes()
            + self.call_index.heap_bytes()
            + self.symbol_index.heap_bytes()
            + self.current_dir_snapshot().map_or(0, |s| s.heap_bytes())
            + self.inputs_bytes
    }

    /// Live heap bytes of the graph including its lazily populated resolver and re-export caches;
    /// source text is read on demand and not part of it.
    pub fn base_heap_bytes(&self) -> u64 {
        self.core_heap_bytes() + self.aux_heap_bytes()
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
