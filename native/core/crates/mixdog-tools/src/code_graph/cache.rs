//! The code graph's on-disk cache: `<dir>/manifest.json` maps a root's key to
//! `{hash, builtAt, bytes, root}`, `<dir>/<hash>.cgidx` holds a sectioned binary snapshot
//! (`store::FORMAT_VERSION`), and `<dir>/<hash>.cglog` holds bounded append-only delta frames for
//! incremental edits until compaction. A build reuses a cached file only while its `(size, mtime_ns)`
//! and digest still match, so a stale entry never answers a query. Legacy v6 `.json` payloads are
//! automatically rebuilt on first load and swept on the next flush.
//!
//! The hash is the first 16 hex characters of SHA-256 over the root's key. The key is the
//! workspace's shared path key (case-insensitive on Windows), the same everywhere. Writes are
//! debounced (250 ms), atomic for snapshots and checksummed-frame appends for deltas, merged into
//! the manifest as it stands, pruned to 24 roots and `MIXDOG_CODE_GRAPH_CACHE_MAX_MB` (default 80,
//! at least 1) oldest first, and followed by a sweep of orphaned payloads and aged temp files.
//!
//! Every file operation here runs on a thread of the graph helper (`engine`): its build, maintenance or flush thread.
#![allow(
    clippy::disallowed_types,
    clippy::disallowed_methods,
    reason = "every std::fs call here runs on a thread of the graph helper, never on an async worker (engine::GraphEngine)"
)]

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::graph::{DirSnapshot, FastVerify, Graph, inventory_signature};
use super::roots::{identity_key, path_key};
use super::store::{self, PersistDelta, StreamedSnapshot};
#[cfg(test)]
use super::symbols::Sym;

/// `CODE_GRAPH_DISK_MAX_ENTRIES`.
const MAX_ENTRIES: usize = 24;
const DEFAULT_MAX_MB: f64 = 80.0;
/// The debounce before a staged graph is written (`_scheduleDiskCodeGraphCacheFlush`).
pub(super) const FLUSH_DELAY: Duration = Duration::from_millis(250);
/// Default freshness window during which a warm verified root skips `try_fast_verify` unless a
/// write notice invalidates it (`MIXDOG_CODE_GRAPH_FRESHNESS_MS`, 0 disables).
pub(super) const DEFAULT_FRESHNESS_WINDOW: Duration = Duration::from_millis(1_500);
/// Error string returned when an in-flight graph operation observes cooperative cancellation.
pub(super) const CANCELLED_ERR: &str = "code_graph: cancelled";

pub(super) fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|flag| flag.load(Ordering::Relaxed))
}

pub(super) fn check_cancelled(cancel: Option<&AtomicBool>) -> Result<(), String> {
    if is_cancelled(cancel) { Err(CANCELLED_ERR.to_owned()) } else { Ok(()) }
}

/// A temp file younger than this may belong to a live writer (`ORPHAN_TMP_MIN_AGE_MS`).
const ORPHAN_TMP_MIN_AGE: Duration = Duration::from_millis(120_000);

/// A `&'static str` for a kind or language read back from disk. The vocabulary is a few dozen
/// words, so each distinct word is leaked once.
pub(super) fn intern(word: &str) -> &'static str {
    static WORDS: OnceLock<Mutex<HashSet<&'static str>>> = OnceLock::new();
    let mut words = WORDS.get_or_init(Mutex::default).lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(known) = words.get(word) {
        return known;
    }
    let leaked: &'static str = Box::leak(word.to_owned().into_boxed_str());
    words.insert(leaked);
    leaked
}

#[cfg(test)]
#[derive(Serialize, Deserialize)]
pub(super) struct CachedSymbol {
    name: String,
    kind: String,
    start_line: u32,
    end_line: u32,
    start_col: u32,
    end_col: u32,
    exported: bool,
    sig: String,
    parent: String,
    #[serde(default)]
    owner: String,
}

#[cfg(test)]
impl CachedSymbol {
    fn of(symbol: Sym<'_>) -> Self {
        Self {
            name: symbol.name.to_owned(),
            kind: symbol.kind.to_owned(),
            start_line: symbol.start_line,
            end_line: symbol.end_line,
            start_col: symbol.start_col,
            end_col: symbol.end_col,
            exported: symbol.exported,
            sig: symbol.sig.to_owned(),
            parent: symbol.parent.to_owned(),
            owner: symbol.owner.to_owned(),
        }
    }

    pub(super) fn view(&self) -> Sym<'_> {
        Sym {
            name: &self.name,
            kind: intern(&self.kind),
            start_line: self.start_line,
            end_line: self.end_line,
            start_col: self.start_col,
            end_col: self.end_col,
            decl_col: 0,
            exported: self.exported,
            sig: &self.sig,
            parent: &self.parent,
            owner: &self.owner,
        }
    }
}

/// One parsed file and the signature it was parsed at (used by cache unit tests).
#[cfg(test)]
#[derive(Serialize, Deserialize)]
pub(super) struct CachedFile {
    pub rel: String,
    pub size: u64,
    pub mtime_ns: u64,
    /// Why the file was not indexed (`parseError`); empty when it was.
    pub(super) parse_error: String,
    pub(super) symbols: Vec<CachedSymbol>,
    pub(super) raw_imports: Vec<String>,
    pub(super) package_name: String,
    pub(super) namespace_name: String,
    pub(super) go_package_name: String,
    pub(super) top_level_types: Vec<String>,
    pub(super) tokens: Vec<String>,
    pub(super) calls_bytes: Option<u64>,
    #[serde(default)]
    pub(super) digest: String,
    #[serde(default)]
    pub(super) read_at_ms: u64,
}

#[derive(Serialize, Deserialize, Clone)]
struct Row {
    hash: String,
    #[serde(rename = "builtAt")]
    built_at: i64,
    bytes: u64,
    /// The root as the graph was built from it, for display: the key itself may be lowercase.
    root: String,
}

enum StagedKind {
    /// A held graph generation, held weakly so staging never pins an evicted graph past the heap
    /// budget. When `delta` is `Some` and a base `.cgidx` snapshot is already on disk, flush
    /// appends one bounded delta frame to `.cglog` instead of rewriting the whole snapshot.
    Graph { weak: Weak<Graph>, epoch: String, receipts: Receipts, delta: Option<PersistDelta> },
    #[cfg(test)]
    StrongGraph { graph: Arc<Graph>, epoch: String, receipts: Receipts },
    #[cfg(test)]
    Files { files: Vec<CachedFile>, epoch: String, receipts: Receipts },
}

struct Staged {
    root: String,
    built_at: i64,
    generation: u64,
    kind: StagedKind,
}

/// The bound on the heap of all held graphs. Node's `CODE_GRAPH_MEMORY_MAX_BYTES` is 48 MiB of its own estimate and it
/// keeps the newest graph past it; this bound is hard. Measured on this repository's tree (10,282 indexed files) a graph
/// weighs about 58 MiB of live heap (~5.7 KiB a file), so the whole tree of ~11,200 files needs ~64 and 160 holds one of
/// up to ~28,000.
const DEFAULT_GRAPH_HEAP_MB: f64 = 160.0;

/// A graph for one call: the generation that was current when its refresh published, shared by whoever holds it. It owns
/// nothing else: no permit, no gate, so a graph the cache did not retain blocks no other root's work.
#[derive(Clone)]
pub(super) struct Lease {
    pub(super) graph: Arc<Graph>,
}

impl Lease {
    /// A graph nobody else shares (one parsed from a single file).
    pub(super) fn alone(graph: Arc<Graph>) -> Self {
        Self { graph }
    }
}

impl std::ops::Deref for Lease {
    type Target = Graph;

    fn deref(&self) -> &Graph {
        &self.graph
    }
}

/// A built graph kept for reuse: Node's `_codeGraphCache` entry.
struct Held {
    key: String,
    graph: Arc<Graph>,
    /// The graph's heap bytes (it holds no source text).
    bytes: u64,
}

/// Where one call's time went in the graph work, for its trace row. Every duration is the calling thread's own for the call
/// that took it (a call's graph work runs on the helper's build thread; its parse workers add nothing here).
#[derive(Clone, Copy, Debug)]
pub struct Timings {
    /// Waiting for the root's refresh turn.
    pub root_wait_ms: u64,
    pub inventory_ms: u64,
    /// Re-opening and digesting the indexed sources before answering.
    pub verify_ms: u64,
    pub resolver_check_ms: u64,
    pub cache_load_ms: u64,
    pub parse_ms: u64,
    pub link_ms: u64,
    /// Assembling the generation (lookups, runtime caches).
    pub assemble_ms: u64,
    /// Publishing: the held budget's decision and the synchronous `heap.note` write.
    pub admission_ms: u64,
    pub reused: usize,
    pub parsed: usize,
    pub omitted: usize,
    pub verified: usize,
    /// Whether the published generation was kept (`None`: the call took no generation).
    pub retained: Option<bool>,
    pub generation: u64,
}

impl Timings {
    const ZERO: Self = Self {
        root_wait_ms: 0,
        inventory_ms: 0,
        verify_ms: 0,
        resolver_check_ms: 0,
        cache_load_ms: 0,
        parse_ms: 0,
        link_ms: 0,
        assemble_ms: 0,
        admission_ms: 0,
        reused: 0,
        parsed: 0,
        omitted: 0,
        verified: 0,
        retained: None,
        generation: 0,
    };
}

impl Default for Timings {
    fn default() -> Self {
        Self::ZERO
    }
}

thread_local! {
    static TIMINGS: std::cell::Cell<Timings> = const { std::cell::Cell::new(Timings::ZERO) };
}

/// Adds to the calling thread's timings.
pub(super) fn note(add: impl FnOnce(&mut Timings)) {
    TIMINGS.with(|cell| {
        let mut timings = cell.get();
        add(&mut timings);
        cell.set(timings);
    });
}

/// The calling thread's timings since the last take, and a fresh start.
pub(super) fn take_timings() -> Timings {
    TIMINGS.with(|cell| cell.replace(Timings::ZERO))
}

pub(super) fn elapsed_ms(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// The revisions of the hinted files an artifact processed, by file identity ([`identity_key`]).
pub(super) type Receipts = HashMap<String, u64>;

/// The hooks a test pauses the ledger with; each runs once, on the thread that reaches it.
#[cfg(test)]
#[derive(Default)]
pub(super) struct LedgerHooks {
    pub before_note: Option<Box<dyn FnOnce() + Send>>,
    pub under_note: Option<Box<dyn FnOnce() + Send>>,
    pub before_snapshot: Option<Box<dyn FnOnce() + Send>>,
    pub after_snapshot: Option<Box<dyn FnOnce() + Send>>,
}

#[derive(Default)]
struct LedgerState {
    next: u64,
    latest: HashMap<String, u64>,
}

/// The hints: the files a session tool wrote, or whose source was found not to be its record's, so their records must not
/// be reused. A hint is a revision of a canonical file path (its path key), not a message owned by a root: one revision
/// allocator and the latest revision of each path, both behind one lock, so a revision is assigned and visible at once and a
/// repeated write replaces the path's revision. Every root, whenever it is first queried, projects the same ledger; an
/// artifact (a generation, a payload) acknowledges only the exact revisions it processed ([`Receipts`]), and nothing is
/// ever removed from the ledger by acknowledging.
///
/// Revisions are numbers of this lifetime only. A payload outlives the process, so it carries the ledger's `epoch` (random
/// per lifetime) with its receipts, and receipts of another epoch are not trusted: a hinted file of such a payload is parsed.
pub(super) struct Ledger {
    epoch: String,
    /// Monotonic revision of the latest published write; read lock-free by single-flight waiters
    /// so arriving callers never block on a writer holding `state`.
    published_rev: AtomicU64,
    state: Mutex<LedgerState>,
    #[cfg(test)]
    hooks: Mutex<LedgerHooks>,
}

impl Ledger {
    pub(super) fn new() -> Self {
        Self {
            epoch: uuid::Uuid::new_v4().simple().to_string(),
            published_rev: AtomicU64::new(0),
            state: Mutex::default(),
            #[cfg(test)]
            hooks: Mutex::default(),
        }
    }

    /// The one entry a notice whose location is unknown is recorded under: no identity is ever empty, so it names no file.
    /// Every root's snapshot includes it, and an artifact's reuse of any file needs its receipt for it to match.
    pub(super) const UNKNOWN: &'static str = "";

    pub(super) fn epoch(&self) -> &str {
        &self.epoch
    }

    #[cfg(test)]
    fn hook(&self, pick: fn(&mut LedgerHooks) -> &mut Option<Box<dyn FnOnce() + Send>>) {
        let hook = pick(&mut self.hooks.lock().unwrap_or_else(std::sync::PoisonError::into_inner)).take();
        if let Some(hook) = hook {
            hook();
        }
    }

    #[cfg(test)]
    pub(super) fn set_hooks(&self, hooks: LedgerHooks) {
        *self.hooks.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = hooks;
    }

    /// The file at `path` (a path key) has a new revision; returns it.
    pub(super) fn note(&self, path: &str) -> u64 {
        #[cfg(test)]
        self.hook(|h| &mut h.before_note);
        let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        state.next += 1;
        let revision = state.next;
        #[cfg(test)]
        self.hook(|h| &mut h.under_note);
        state.latest.insert(path.to_owned(), revision);
        self.published_rev.store(revision, Ordering::Release);
        revision
    }

    /// Drops every revision of a path under root `key`.
    pub(super) fn forget(&self, key: &str) {
        let prefix = format!("{}/", key.trim_end_matches('/'));
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).latest.retain(|path, _| !path.starts_with(&prefix));
    }

    /// How many paths have a revision.
    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).latest.len()
    }

    /// Latest published ledger revision, read lock-free so callers entering `single_flight`
    /// never block behind a write holding `state`.
    pub(super) fn revision(&self) -> u64 {
        self.published_rev.load(Ordering::Acquire)
    }

    /// The latest revision of every path under root `key` (on a path boundary), by identity, and of [`Self::UNKNOWN`],
    /// together with the monotonic ledger revision observed atomically under the same lock.
    pub(super) fn snapshot_with_rev(&self, key: &str) -> (u64, Receipts) {
        #[cfg(test)]
        self.hook(|h| &mut h.before_snapshot);
        let prefix = format!("{}/", key.trim_end_matches('/'));
        let state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let rev = state.next;
        let seen: Receipts = state
            .latest
            .iter()
            .filter(|(path, _)| path.as_str() == Self::UNKNOWN || path.starts_with(&prefix))
            .map(|(path, revision)| (path.clone(), *revision))
            .collect();
        drop(state);
        #[cfg(test)]
        self.hook(|h| &mut h.after_snapshot);
        (rev, seen)
    }

    /// The latest revision of every path under root `key` (on a path boundary), by identity, and of [`Self::UNKNOWN`]. Non-destructive and no
    /// filesystem access: the identities were resolved when the notices were ingested. The lock is released before the
    /// caller does any work with it.
    pub(super) fn snapshot(&self, key: &str) -> Receipts {
        self.snapshot_with_rev(key).1
    }
}

/// The cache directory as it is stored: `manifest.json`, the payloads its rows name and `heap.note`. A root is removed from
/// it with no graph in memory, so a worktree removed while no graph worker runs is forgotten through it alone.
pub struct DiskCatalog {
    dir: PathBuf,
}

impl DiskCatalog {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    fn manifest_path(&self) -> PathBuf {
        self.dir.join("manifest.json")
    }

    fn note_path(&self) -> PathBuf {
        self.dir.join("heap.note")
    }

    /// The manifest as stored; absent or unparsable reads as empty.
    fn read_manifest(&self) -> BTreeMap<String, Row> {
        std::fs::read(self.manifest_path()).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
    }

    /// The heap notes as stored; absent or unparsable reads as none.
    fn read_notes(&self) -> BTreeMap<String, (u64, u64)> {
        std::fs::read(self.note_path()).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
    }

    fn write_notes(&self, notes: &BTreeMap<String, (u64, u64)>) -> io::Result<()> {
        write_atomic(&self.note_path(), &serde_json::to_vec(notes).unwrap_or_default())
    }

    /// Drops `root` from the directory (`forgetDiskCodeGraphRoot`): its manifest row, its payload and its heap note. Only
    /// this exact root; nested roots are other roots. Returns what was removed and the files that matched but could not be
    /// deleted; never creates the directory. Nothing else may write the directory meanwhile: no graph worker runs.
    pub fn forget(&self, root: &Path) -> (Vec<String>, Vec<PathBuf>) {
        let mut removed = Vec::new();
        // A root with no resolvable identity names no cache entry: it is reported as kept, not matched by its spelling.
        let Ok(key) = identity_key(root) else { return (removed, vec![root.to_path_buf()]) };
        if !self.dir.exists() {
            return (removed, Vec::new());
        }
        let kept = self.forget_row(&key, &mut removed);
        let mut notes = self.read_notes();
        if notes.remove(&key).is_some() {
            let _ = self.write_notes(&notes);
        }
        (removed, kept)
    }

    /// The manifest row of `key` and its payload; the files that could not be deleted.
    fn forget_row(&self, key: &str, removed: &mut Vec<String>) -> Vec<PathBuf> {
        let mut kept = Vec::new();
        let mut manifest = self.read_manifest();
        let mut hashes: HashSet<String> = HashSet::from([hash_of(key)]);
        if let Some(row) = manifest.remove(key) {
            if is_cache_hash(&row.hash) {
                hashes.insert(row.hash);
            }
            removed.push(format!("manifest:{key}"));
            if write_atomic(&self.manifest_path(), &serde_json::to_vec(&manifest).unwrap_or_default()).is_err() {
                kept.push(self.manifest_path());
            }
        }
        for hash in hashes {
            for ext in ["cgidx", "cglog", "json"] {
                let file = self.dir.join(format!("{hash}.{ext}"));
                if !file.exists() {
                    continue;
                }
                match std::fs::remove_file(&file) {
                    Ok(()) => removed.push(file.to_string_lossy().into_owned()),
                    Err(_) => kept.push(file),
                }
            }
        }
        kept
    }
}

/// Per-root single-flight coordinator: one leader reconciles the root while overlapping callers
/// wait on the condvar and adopt the leader's published generation directly when no new ledger
/// write arrived after the leader took its snapshot.
struct RootFlight {
    /// Serialises leaders, `reparse_files`, and `forget` (also held by `#[cfg(test)] hold_root`).
    turn: Arc<Mutex<()>>,
    state: Mutex<FlightState>,
    cv: Condvar,
}

impl Default for RootFlight {
    fn default() -> Self {
        Self { turn: Arc::new(Mutex::new(())), state: Mutex::default(), cv: Condvar::new() }
    }
}

#[derive(Default)]
struct FlightState {
    in_flight: bool,
    completed_flight: u64,
    waiters: usize,
    last: Option<FlightOutcome>,
}

struct FlightOutcome {
    ledger_rev: u64,
    result: Result<Arc<Graph>, String>,
    retained: bool,
    generation: u64,
}

/// Each written path as the ledger names it ([`identity_key`], resolved when the write is noticed), or `None` for a path with
/// no resolvable identity, a change at an unknown location (reported as a `warn` event): what
/// [`GraphCache::note_identities`] takes.
pub fn change_identities(paths: &[String]) -> Vec<Option<String>> {
    paths
        .iter()
        .map(|path| {
            identity_key(Path::new(path))
                .inspect_err(|why| {
                    tracing::warn!(target: "code_graph", path = %path, reason = %why, "code_graph: the written path has no resolvable identity; every root parses its files again once");
                })
                .ok()
        })
        .collect()
}

#[derive(Clone, Copy)]
struct VerifiedStamp {
    instant: Instant,
    #[cfg(test)]
    clock_ms: Option<u64>,
}

pub struct GraphCache {
    catalog: DiskCatalog,
    max_bytes: u64,
    pending: Mutex<HashMap<String, Staged>>,
    /// Built graphs, least recently used first (`_codeGraphCache`): at most `resident_max_entries` and
    /// `graph_heap_max_bytes` of real heap. A generation stays until a newer one of its root replaces it or the budget
    /// evicts it.
    graphs: Arc<Mutex<Vec<Held>>>,
    /// Per held key, when it was last verified against disk; cleared immediately by write notices,
    /// eviction, or `forget`.
    verified_at: Mutex<HashMap<String, VerifiedStamp>>,
    freshness_window: Duration,
    /// One single-flight coordinator per root: overlapping callers adopt the leader's published
    /// generation instead of reconciling sequentially, while different roots proceed independently.
    roots: Mutex<HashMap<String, Arc<RootFlight>>>,
    /// Files whose record must not be reused ([`Ledger`]): the session's own writes and sources found not to be their
    /// record's. The inventory is the authority on what changed; these force a re-read the stamp could not show.
    ledger: Arc<Ledger>,
    /// Numbers the generations published, so a call's row and the background write of its generation name the same one.
    generations: AtomicU64,
    /// Every graph admitted to `graphs`: one the cache evicted while a call still uses it stays
    /// alive and counts against the heap budget at its live size until that call is done.
    tracked: Mutex<Vec<Weak<Graph>>>,
    /// Per key, the last generation the budget declined, while a call still uses it: the next caller of that key takes it
    /// as its base (as it is when still valid) instead of parsing the tree again beside it.
    declined: Mutex<HashMap<String, Weak<Graph>>>,
    /// Each root's last built graph as `(file-set signature, heap bytes)`, kept in `<dir>/heap.note` across restarts:
    /// what a warm asks to know whether the root's current graph would be admitted. Loaded on first use.
    heap_notes: Mutex<Option<BTreeMap<String, (u64, u64)>>>,
    graph_heap_max_bytes: u64,
    #[cfg(test)]
    builds: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    reconciles: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    clock_ms: Option<Arc<AtomicU64>>,
    /// Serialises the commit (merge, write, prune, sweep) within this helper.
    commit: Mutex<()>,
    /// Node's resident graphs (`memory-cache.mjs`), least recently used first: per project root, the indexed
    /// file set's signature, the names looked up in that graph and the graph's own bytes.
    resident: Mutex<Vec<Resident>>,
    resident_max_entries: usize,
    resident_max_bytes: u64,
}

struct Resident {
    root: String,
    signature: u64,
    lookups: super::graph::Lookups,
    base_bytes: u64,
    token_index_bytes: u64,
}

impl Resident {
    /// graph-model.mjs:204 `_estimateGraphRetainedBytes`: the base graph, its token index once a query built it,
    /// and the runtime caches.
    fn retained(&self, runtime: &super::graph::Runtime) -> u64 {
        self.base_bytes + if runtime.queried { self.token_index_bytes } else { 0 } + runtime.cache_bytes()
    }
}

#[cfg(test)]
thread_local! {
    /// Runs inside a prune once every resident is measured and before any is cleared, on the pruning thread.
    static PRUNE_GATE: std::cell::RefCell<Option<Box<dyn FnMut(&[Resident])>>> = std::cell::RefCell::new(None);
}

/// memory-cache.mjs:26 `_pruneCodeGraphMemoryCache` over residents ordered oldest first: past the byte budget the
/// oldest graphs first lose their runtime caches (the lookups among them), then graphs other than the newest leave;
/// past the entry budget the oldest leave. Returns the retained bytes left, as Node's `totalRetainedBytes`.
///
/// Node measures and evicts in one stretch of its single thread; here every resident's runtime caches stay locked from
/// the first measure to the last clear, so a query on another thread waits instead of filling them in between.
fn prune_resident(all: &mut Vec<Resident>, max_entries: usize, max_bytes: u64) -> u64 {
    let mut total;
    let mut rows: Vec<u64>;
    {
        let mut runtimes: Vec<_> = all.iter().map(|r| r.lookups.lock().unwrap_or_else(std::sync::PoisonError::into_inner)).collect();
        rows = all.iter().zip(&runtimes).map(|(r, runtime)| r.retained(runtime)).collect();
        total = rows.iter().sum::<u64>();
        #[cfg(test)]
        PRUNE_GATE.with(|gate| {
            if let Some(gate) = gate.borrow_mut().as_mut() {
                gate(all);
            }
        });
        for ((r, runtime), row) in all.iter().zip(runtimes.iter_mut()).zip(rows.iter_mut()) {
            if total <= max_bytes {
                break;
            }
            runtime.clear();
            let after = r.retained(runtime);
            total -= row.saturating_sub(after);
            *row = after;
        }
    }
    let newest = all.len().saturating_sub(1);
    let keep: Vec<bool> = rows
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let keep = total <= max_bytes || index == newest;
            if !keep {
                total -= row;
            }
            keep
        })
        .collect();
    let mut kept = keep.iter();
    all.retain(|_| kept.next() == Some(&true));
    let mut kept = keep.iter();
    rows.retain(|_| kept.next() == Some(&true));
    let excess = all.len().saturating_sub(max_entries);
    all.drain(..excess);
    total - rows.drain(..excess).sum::<u64>()
}

/// `<first 16 hex of SHA-256(key)>`.
fn hash_of(key: &str) -> String {
    let digest = Sha256::digest(key.as_bytes());
    digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

fn is_cache_hash(value: &str) -> bool {
    (8..=64).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A temp name of [`write_atomic`]: `<name>.mixdog-tmp-<16 hex>`.
pub fn is_tmp_name(name: &str) -> bool {
    name.rsplit_once(".mixdog-tmp-").is_some_and(|(_, hex)| (16..=24).contains(&hex.len()) && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// A writer that refuses bytes past `left`, so a payload over its budget is abandoned as it is written, never stored.
struct Limited<'a, W: io::Write> {
    inner: W,
    left: u64,
    over: &'a std::cell::Cell<bool>,
}

impl<W: io::Write> io::Write for Limited<'_, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.len() as u64 > self.left {
            self.over.set(true);
            return Err(io::Error::other("payload over its budget"));
        }
        // Only what the inner writer took is spent: a partial write leaves the rest of the request to the retry.
        let written = self.inner.write(buf)?;
        self.left -= written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Streams `fill` into a temp file and renames it over `path`; returns the bytes written, or `None` (nothing stored)
/// when it would pass `limit`.
fn write_atomic_with(path: &Path, limit: u64, fill: impl FnOnce(&mut dyn io::Write) -> io::Result<()>) -> io::Result<Option<u64>> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = path.with_file_name(format!("{name}.mixdog-tmp-{}", &uuid::Uuid::new_v4().simple().to_string()[..16]));
    let over = std::cell::Cell::new(false);
    let written = (|| {
        let file = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        let mut out = Limited { inner: io::BufWriter::new(file), left: limit, over: &over };
        fill(&mut out)?;
        let file = out.inner.into_inner().map_err(io::IntoInnerError::into_error)?;
        file.sync_all()?;
        let len = file.metadata()?.len();
        drop(file);
        std::fs::rename(&tmp, path)?;
        Ok(Some(len))
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    match written {
        Err(_) if over.get() => Ok(None),
        other => other,
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomic_with(path, u64::MAX, |out| io::Write::write_all(out, bytes)).map(|_| ())
}

/// A whole `.cgidx` snapshot written over `idx_path` (the `.cglog` it compacts removed): `(total, written)` bytes, or `None`
/// when it would pass `limit`.
fn write_snapshot(idx_path: &Path, log_path: &Path, limit: u64, fill: impl FnOnce(&mut dyn io::Write) -> io::Result<()>) -> io::Result<Option<(u64, u64)>> {
    let bytes = write_atomic_with(idx_path, limit, fill)?;
    if bytes.is_some() {
        let _ = std::fs::remove_file(log_path);
    }
    Ok(bytes.map(|bytes| (bytes, bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(rel: &str, text: &str) -> CachedFile {
        CachedFile {
            rel: rel.to_owned(),
            size: text.len() as u64,
            mtime_ns: 5,
            parse_error: String::new(),
            symbols: Vec::new(),
            // Stands in for a payload of `text`'s size.
            raw_imports: vec![text.to_owned()],
            package_name: String::new(),
            namespace_name: String::new(),
            go_package_name: String::new(),
            top_level_types: Vec::new(),
            tokens: vec!["a".to_owned()],
            calls_bytes: None,
            digest: String::new(),
            read_at_ms: 0,
        }
    }

    /// A writer that takes three bytes at most per call.
    struct Trickle(Vec<u8>);

    impl io::Write for Trickle {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let taken = buf.len().min(3);
            self.0.extend_from_slice(&buf[..taken]);
            Ok(taken)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_partial_write_spends_only_the_bytes_the_writer_took() {
        let over = std::cell::Cell::new(false);
        let mut out = Limited { inner: Trickle(Vec::new()), left: 10, over: &over };
        io::Write::write_all(&mut out, &[7; 10]).unwrap();
        assert!(!over.get(), "ten bytes fit a limit of ten however the writer split them");
        assert_eq!(out.inner.0.len(), 10);
    }

    fn root(base: &Path, name: &str) -> PathBuf {
        let root = base.join(name);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn a_staged_root_is_written_listed_loaded_and_forgotten() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = GraphCache::new(tmp.path().join("cache"));
        let proj = root(tmp.path(), "Proj");
        assert!(cache.roots().is_empty());
        cache.stage(&proj, vec![file("a.mjs", "export const a = 1;")]);
        assert!(cache.load(&proj).is_none(), "nothing is readable before the flush");
        cache.flush().unwrap();
        assert_eq!(cache.roots(), vec![proj.clone()], "the root is listed as it was built");
        let loaded = cache.load(&proj).unwrap();
        assert_eq!(loaded["a.mjs"].raw_imports, ["export const a = 1;"]);
        assert_eq!((loaded["a.mjs"].size, loaded["a.mjs"].mtime_ns), (19, 5));
        let (removed, kept) = cache.forget(&proj);
        assert!(kept.is_empty() && removed.len() == 2, "{removed:?}");
        assert!(cache.roots().is_empty() && cache.load(&proj).is_none());
    }

    #[test]
    fn one_key_names_a_root_however_its_case_and_separators_are_written() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = GraphCache::new(tmp.path().join("cache"));
        let proj = root(tmp.path(), "Proj");
        cache.stage(&proj, vec![file("a.mjs", "x")]);
        cache.flush().unwrap();
        let spelled = PathBuf::from(format!("{}/", proj.to_string_lossy().replace('\\', "/")));
        assert!(cache.load(&spelled).is_some());
        let shouted = PathBuf::from(proj.to_string_lossy().to_uppercase());
        // Only a filesystem that finds the shouted spelling (Windows, a default macOS volume) names the same root by it.
        assert_eq!(cache.load(&shouted).is_some(), shouted.exists());
    }

    #[test]
    fn the_budget_drops_the_oldest_builds_and_the_sweep_removes_their_payloads() {
        let tmp = tempfile::tempdir().unwrap();
        let big = "x".repeat(600 * 1024);
        let clock = Arc::new(AtomicU64::new(1_000));
        let cache = GraphCache::new(tmp.path().join("cache")).with_max_bytes(1024 * 1024).with_clock(clock.clone());
        let roots: Vec<PathBuf> = (0..3).map(|n| root(tmp.path(), &format!("r{n}"))).collect();
        for r in &roots {
            cache.stage(r, vec![file("a.mjs", &big)]);
            cache.flush().unwrap();
            clock.fetch_add(10, Ordering::SeqCst);
        }
        let listed = cache.roots();
        assert_eq!(listed, vec![roots[2].clone()], "only the newest fits 1 MB");
        let payloads = std::fs::read_dir(tmp.path().join("cache")).unwrap().flatten().filter(|e| e.file_name().to_string_lossy() != "manifest.json").count();
        assert_eq!(payloads, 1, "evicted payloads are swept");
    }

    /// A payload over the disk budget is abandoned as it is written: it is not stored, and does not push the roots
    /// already cached out of the budget (writing it and pruning afterwards would).
    #[test]
    fn a_payload_over_the_disk_budget_is_never_stored_and_evicts_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = GraphCache::new(tmp.path().join("cache")).with_max_bytes(1024 * 1024);
        let (small, big) = (root(tmp.path(), "small"), root(tmp.path(), "big"));
        cache.stage(&small, vec![file("a.mjs", "x")]);
        cache.flush().unwrap();
        cache.stage(&big, vec![file("a.mjs", &"y".repeat(2 * 1024 * 1024))]);
        cache.flush().unwrap();
        assert_eq!(cache.roots(), vec![small.clone()]);
        assert!(cache.load(&big).is_none() && cache.load(&small).is_some());
        let files: Vec<_> = std::fs::read_dir(tmp.path().join("cache")).unwrap().flatten().collect();
        assert_eq!(files.len(), 2, "manifest and the small payload only: {files:?}");
    }

    #[test]
    fn a_damaged_manifest_or_payload_reads_as_no_cache_and_orphans_are_swept() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("cache");
        let cache = GraphCache::new(dir.clone());
        let proj = root(tmp.path(), "p");
        cache.stage(&proj, vec![file("a.mjs", "x")]);
        cache.flush().unwrap();
        std::fs::write(dir.join(format!("{}.cgidx", hash_of(&identity_key(&proj).unwrap()))), "{ torn").unwrap();
        assert!(cache.load(&proj).is_none(), "a torn payload is not trusted");
        std::fs::write(dir.join("0123456789abcdef.cgidx"), "{}").unwrap();
        std::fs::write(dir.join("0123456789abcdef.json"), "{}").unwrap();
        std::fs::write(dir.join("manifest.json"), "{ torn").unwrap();
        assert!(cache.roots().is_empty(), "a torn manifest lists nothing");
        let other = root(tmp.path(), "q");
        cache.stage(&other, vec![file("a.mjs", "y")]);
        cache.flush().unwrap();
        assert!(!dir.join("0123456789abcdef.cgidx").exists(), "an unreferenced payload is swept");
        assert!(!dir.join("0123456789abcdef.json").exists(), "a legacy json payload is swept");
    }

    /// Two calls on one resident graph: a prune (the end of one call) and a query of another call that starts on the
    /// graph (its token index built) while the prune has measured and not yet cleared. As on Node's single thread the
    /// query cannot change what the prune measured: it waits, the prune's accounting stays whole, and the bytes it
    /// reports are the residents' as it leaves them.
    #[test]
    fn a_query_starting_on_a_graph_while_it_is_pruned_waits_for_the_prune() {
        let tmp = tempfile::tempdir().unwrap();
        let mut cache = GraphCache::new(tmp.path().join("cache"));
        let old = cache.lookups_for("old", 1, || (100, 5_000));
        cache.lookups_for("new", 2, || (2_000, 0));
        cache.resident_max_bytes = 1_000;
        let gate_old = old.clone();
        let query = Arc::new(Mutex::new(None));
        let seen = query.clone();
        PRUNE_GATE.with(|gate| {
            *gate.borrow_mut() = Some(Box::new(move |_: &[Resident]| {
                let lookups = gate_old.clone();
                // The other call, on a thread of its own: it takes the graph's runtime caches if it can.
                let started = std::thread::spawn(move || match lookups.try_lock() {
                    Ok(mut runtime) => {
                        runtime.queried = true;
                        true
                    }
                    Err(_) => false,
                })
                .join()
                .unwrap();
                *seen.lock().unwrap() = Some(started);
            }));
        });
        let total = {
            let mut all = cache.resident.lock().unwrap();
            let total = prune_resident(&mut all, cache.resident_max_entries, cache.resident_max_bytes);
            let left: u64 = all.iter().map(|r| r.retained(&r.lookups.lock().unwrap())).sum();
            assert_eq!(total, left, "the bytes reported are the residents' as the prune left them");
            assert_eq!(all.iter().map(|r| r.root.as_str()).collect::<Vec<_>>(), ["new"]);
            total
        };
        PRUNE_GATE.with(|gate| *gate.borrow_mut() = None);
        assert_eq!(*query.lock().unwrap(), Some(false), "the query waited for the prune");
        assert!(!old.lock().unwrap().queried, "nothing reached the graph's caches during the prune");
        assert!(total > cache.resident_max_bytes, "the newest graph stays over the budget");
        // The query goes on once the prune is done.
        old.lock().unwrap().queried = true;
    }

    /// `constants.mjs:26`: `MIXDOG_CODE_GRAPH_CACHE_MAX_MB || 80` megabytes of disk cache.
    #[test]
    fn the_disk_cache_default_is_eighty_megabytes() {
        if std::env::var_os("MIXDOG_CODE_GRAPH_CACHE_MAX_MB").is_none() {
            assert_eq!(GraphCache::new(PathBuf::from("unused")).max_bytes, 80 * 1024 * 1024);
        }
    }
    /// The cleanup of a removed worktree's root (`cache-cleanups.mjs`, `code-graph`: `forgetCodeGraphStateRoot` and
    /// `forgetDiskCodeGraphRoot`): its resident graph, manifest row and payload go; another root keeps all of its own.
    #[test]
    fn a_removed_roots_cache_is_forgotten_with_its_resident_graph_and_no_other_roots() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = GraphCache::new(tmp.path().join("cache"));
        let (gone, stays) = (root(tmp.path(), "Gone"), root(tmp.path(), "Stays"));
        for proj in [&gone, &stays] {
            cache.stage(proj, vec![file("a.mjs", "export const a = 1;")]);
            cache.lookups_for(&identity_key(proj).unwrap(), 1, || (10, 0));
        }
        cache.flush().unwrap();
        let (removed, kept) = cache.forget(&gone);
        assert!(kept.is_empty(), "{kept:?}");
        assert!(removed.iter().any(|name| name.starts_with("resident-graph:")) && removed.iter().any(|name| name.starts_with("manifest:")), "{removed:?}");
        assert_eq!(cache.roots(), vec![stays.clone()]);
        assert!(cache.load(&gone).is_none() && cache.load(&stays).is_some());
        let resident: Vec<String> = cache.resident.lock().unwrap().iter().map(|entry| entry.root.clone()).collect();
        assert_eq!(resident, [identity_key(&stays).unwrap()]);
        // Nothing left to forget: nothing removed, nothing kept.
        assert_eq!(cache.forget(&gone), (Vec::new(), Vec::new()));
    }

    /// A root whose write fails stays staged and the roots beside it are written still; the flush says it failed, and the next
    /// one writes the root once it can.
    #[test]
    fn a_failed_write_keeps_its_root_staged_and_the_others_are_written() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("cache");
        let cache = GraphCache::new(dir.clone());
        let (blocked, free) = (root(tmp.path(), "Blocked"), root(tmp.path(), "Free"));
        // A folder where the blocked root's payload goes: the rename over it fails.
        let blocker = dir.join(format!("{}.cgidx", hash_of(&identity_key(&blocked).unwrap())));
        std::fs::create_dir_all(&blocker).unwrap();
        for proj in [&blocked, &free] {
            cache.stage(proj, vec![file("a.mjs", "export const a = 1;")]);
        }
        assert!(cache.flush().is_err());
        assert!(cache.load(&free).is_some() && cache.load(&blocked).is_none());
        assert!(cache.flush().is_err(), "the failed root is still staged: the next flush writes it again and fails again");
        std::fs::remove_dir(&blocker).unwrap();
        cache.flush().unwrap();
        assert!(cache.load(&blocked).is_some() && cache.load(&free).is_some() && !cache.has_pending());
    }
}

/// The held key of `key`'s root scoped to leave out `excluded`, whatever their order.
fn scoped_key(key: &str, excluded: &[PathBuf]) -> String {
    let mut paths: Vec<String> = excluded.iter().map(|path| path.to_string_lossy().into_owned()).collect();
    paths.sort();
    paths.dedup();
    let mut held = format!("{key}\u{0}scoped");
    for path in paths {
        held.push('\u{0}');
        held.push_str(&path);
    }
    held
}

/// `Math.max(min, Math.floor(Number(process.env[name]) || fallback))`.
fn env_count(name: &str, fallback: f64, min: f64) -> f64 {
    let parsed = std::env::var(name).ok().map(|raw| mixdog_js::string_to_number(&raw)).filter(|n| *n != 0.0 && !n.is_nan()).unwrap_or(fallback);
    parsed.max(min)
}

fn default_freshness_window() -> Duration {
    match std::env::var("MIXDOG_CODE_GRAPH_FRESHNESS_MS") {
        Ok(raw) => match raw.trim().parse::<u64>() {
            Ok(ms) => Duration::from_millis(ms),
            Err(_) => DEFAULT_FRESHNESS_WINDOW,
        },
        Err(_) => DEFAULT_FRESHNESS_WINDOW,
    }
}

use mixdog_rt::time::now_ms;

/// Whether `base` acknowledges every hint in `hints` at its revision.
fn acknowledges(base: &Graph, hints: &Receipts) -> bool {
    hints.iter().all(|(identity, revision)| base.receipts.get(identity) == Some(revision))
}

/// What [`GraphCache::warm`] found the held generation needs.
enum Warm {
    Current(Arc<Graph>),
    Reparse { base: Arc<Graph>, to_reparse: Vec<String>, resolver_ok: bool },
    Walk,
}

impl GraphCache {
    /// A cache under `dir` (created on the first write).
    pub fn new(dir: PathBuf) -> Self {
        let mb = std::env::var("MIXDOG_CODE_GRAPH_CACHE_MAX_MB").ok().and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| *v > 0.0).unwrap_or(DEFAULT_MAX_MB);
        Self {
            catalog: DiskCatalog::new(dir),
            max_bytes: ((mb * 1024.0 * 1024.0).floor() as u64).max(1024 * 1024),
            pending: Mutex::default(),
            graphs: Arc::default(),
            verified_at: Mutex::default(),
            freshness_window: default_freshness_window(),
            roots: Mutex::default(),
            ledger: Arc::new(Ledger::new()),
            generations: AtomicU64::new(0),
            tracked: Mutex::default(),
            declined: Mutex::default(),
            heap_notes: Mutex::new(None),
            graph_heap_max_bytes: (env_count("MIXDOG_CODE_GRAPH_HEAP_MAX_MB", DEFAULT_GRAPH_HEAP_MB, 1.0) * 1024.0 * 1024.0).floor() as u64,
            #[cfg(test)]
            builds: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            reconciles: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            clock_ms: None,
            commit: Mutex::new(()),
            resident: Mutex::default(),
            // `CODE_GRAPH_MEMORY_MAX_ENTRIES` and `CODE_GRAPH_MEMORY_MAX_BYTES`.
            resident_max_entries: env_count("MIXDOG_CODE_GRAPH_MEMORY_MAX_ENTRIES", 6.0, 1.0).floor().max(1.0) as usize,
            resident_max_bytes: (env_count("MIXDOG_CODE_GRAPH_MEMORY_MAX_MB", 48.0, 0.0) * 1024.0 * 1024.0).floor().max(1024.0 * 1024.0) as u64,
        }
    }

    /// The runtime caches of `root`'s resident graph: kept while the graph stays resident over the indexed file set it
    /// was built for (Node's `_touchCodeGraphCache`: the root becomes the newest); a graph built over a changed set, or
    /// after its root was evicted, starts with none and is measured (`measure`: base and token index bytes) as Node's
    /// `_setCodeGraphCache` adds it, then the residents are pruned.
    pub(super) fn lookups_for(&self, root: &str, signature: u64, measure: impl FnOnce() -> (u64, u64)) -> super::graph::Lookups {
        let mut all = self.resident.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let kept = all.iter().position(|r| r.root == root).map(|at| all.remove(at));
        if let Some(entry) = kept.filter(|r| r.signature == signature) {
            let lookups = entry.lookups.clone();
            all.push(entry);
            return lookups;
        }
        let (base_bytes, token_index_bytes) = measure();
        let lookups = super::graph::Lookups::default();
        all.push(Resident { root: root.to_owned(), signature, lookups: lookups.clone(), base_bytes, token_index_bytes });
        prune_resident(&mut all, self.resident_max_entries, self.resident_max_bytes);
        lookups
    }

    /// The next generation of `root` takes over its resident entry: the names looked up in the previous one stay known.
    pub(super) fn carry_lookups(&self, root: &str, from: u64, to: u64) -> Option<super::graph::Lookups> {
        let mut all = self.resident.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let resident = all.iter_mut().find(|r| r.root == root && r.signature == from)?;
        resident.signature = to;
        Some(resident.lookups.clone())
    }

    /// dispatch.mjs:377: every call ends with the resident graphs pruned, the runtime caches it filled counted.
    pub(super) fn prune_after_call(&self) {
        let mut all = self.resident.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        prune_resident(&mut all, self.resident_max_entries, self.resident_max_bytes);
        drop(all);
        self.prune_graphs(&mut self.graphs.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
    }

    /// Refreshes live heap estimates, trims rebuildable auxiliary caches (`file_set`, `graph_index`,
    /// `exposing`) before evicting graphs when trimming alone satisfies the budget, and drops the
    /// oldest while the heap budget or entry count is exceeded. A dropped graph a call still uses
    /// keeps counting (`retired_bytes`) at its live size, so the budget holds for what is alive,
    /// not for what is listed.
    fn prune_graphs(&self, all: &mut Vec<Held>) {
        while all.len() > self.resident_max_entries {
            let evicted = all.remove(0);
            if Arc::strong_count(&evicted.graph) > 1 {
                evicted.graph.clear_aux_caches();
            }
            self.verified_at.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&evicted.key);
        }
        let mut trimmed_aux = false;
        while !all.is_empty() {
            let mut total = self.retired_bytes(all);
            let mut reclaimable = 0u64;
            for held in all.iter_mut() {
                let core = held.graph.core_heap_bytes();
                let aux = held.graph.aux_heap_bytes();
                held.bytes = core + aux;
                total += held.bytes;
                reclaimable += aux;
            }
            if total <= self.graph_heap_max_bytes {
                break;
            }
            if !trimmed_aux && reclaimable > 0 && total.saturating_sub(reclaimable) <= self.graph_heap_max_bytes {
                let mut remaining = total;
                for held in all.iter_mut() {
                    if remaining <= self.graph_heap_max_bytes {
                        break;
                    }
                    if held.graph.aux_heap_bytes() > 0 {
                        let before = held.bytes;
                        held.graph.clear_aux_caches();
                        let after = held.graph.base_heap_bytes();
                        held.bytes = after;
                        remaining = remaining.saturating_sub(before.saturating_sub(after));
                    }
                }
                trimmed_aux = true;
                continue;
            }
            let evicted = all.remove(0);
            if Arc::strong_count(&evicted.graph) > 1 {
                evicted.graph.clear_aux_caches();
            }
            self.verified_at.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&evicted.key);
            trimmed_aux = false;
        }
    }

    /// Live heap bytes of admitted graphs no longer in `all` that are still alive in an active call.
    fn retired_bytes(&self, all: &[Held]) -> u64 {
        let retired: Vec<Arc<Graph>> = {
            let mut tracked = self.tracked.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            tracked.retain(|graph| graph.strong_count() > 0);
            tracked.iter().filter(|graph| !all.iter().any(|h| std::ptr::eq(Arc::as_ptr(&h.graph), graph.as_ptr()))).filter_map(Weak::upgrade).collect()
        };
        retired.iter().map(|g| g.base_heap_bytes()).sum()
    }

    /// The one admission rule: a graph of `bytes` is kept when it fits the heap budget beside every graph still
    /// alive that is not in `all`. Holding a built graph and warming a root both ask it.
    fn admits(&self, bytes: u64, all: &[Held]) -> bool {
        bytes + self.retired_bytes(all) <= self.graph_heap_max_bytes
    }

    /// Wakes single-flight waiters so cancelled callers exit promptly instead of waiting for the
    /// in-flight leader to finish.
    pub(super) fn wake_waiters(&self) {
        let flights: Vec<Arc<RootFlight>> = self.roots.lock().unwrap_or_else(std::sync::PoisonError::into_inner).values().cloned().collect();
        for flight in flights {
            let _state = flight.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            flight.cv.notify_all();
        }
    }

    /// Runs `work` under single-flight coordination for `flight`: at most one leader reconciles the
    /// root at a time, while concurrent callers sleep on `flight.cv` and directly adopt the leader's
    /// published generation whenever no newer ledger revision arrived after the leader took its
    /// snapshot. If a write arrived after the leader's snapshot, the waiter loops to lead a fresh
    /// reconcile so no write is ever missed.
    fn single_flight(
        &self,
        flight: &Arc<RootFlight>,
        cancel: Option<&AtomicBool>,
        mut work: impl FnMut() -> (u64, Result<Arc<Graph>, String>, bool, u64),
    ) -> Result<Arc<Graph>, String> {
        check_cancelled(cancel)?;
        struct LeaderGuard<'a> {
            flight: &'a RootFlight,
            armed: bool,
        }
        impl Drop for LeaderGuard<'_> {
            fn drop(&mut self) {
                if !self.armed {
                    return;
                }
                let mut state = self.flight.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                state.in_flight = false;
                state.completed_flight += 1;
                state.last = None;
                self.flight.cv.notify_all();
            }
        }

        let mut arrival_rev = self.ledger.revision();
        loop {
            check_cancelled(cancel)?;
            let mut state = flight.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.in_flight {
                if is_cancelled(cancel) {
                    return Err(CANCELLED_ERR.to_owned());
                }
                let target = state.completed_flight + 1;
                state.waiters += 1;
                #[cfg(test)]
                flight.cv.notify_all();
                let waited = Instant::now();
                let mut cancelled_while_waiting = false;
                while state.completed_flight < target {
                    if is_cancelled(cancel) {
                        cancelled_while_waiting = true;
                        break;
                    }
                    state = flight.cv.wait(state).unwrap_or_else(std::sync::PoisonError::into_inner);
                }
                note(|t| t.root_wait_ms += elapsed_ms(waited));
                state.waiters -= 1;
                if cancelled_while_waiting {
                    if state.waiters == 0 {
                        state.last = None;
                    }
                    return Err(CANCELLED_ERR.to_owned());
                }
                let adopted = state
                    .last
                    .as_ref()
                    .filter(|outcome| outcome.ledger_rev >= arrival_rev)
                    .map(|outcome| (outcome.result.clone(), outcome.retained, outcome.generation));
                if state.waiters == 0 {
                    state.last = None;
                }
                drop(state);
                if let Some((result, retained, generation)) = adopted {
                    note(|t| {
                        t.retained = Some(retained);
                        if generation != 0 {
                            t.generation = generation;
                        }
                    });
                    return result;
                }
                arrival_rev = self.ledger.revision();
                continue;
            }
            state.in_flight = true;
            let waited = Instant::now();
            #[cfg(test)]
            flight.cv.notify_all();
            drop(state);

            let mut guard = LeaderGuard { flight, armed: true };
            let _turn = flight.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            note(|t| t.root_wait_ms += elapsed_ms(waited));
            if is_cancelled(cancel) {
                return Err(CANCELLED_ERR.to_owned());
            }
            let (ledger_rev, result, retained, generation) = work();
            drop(_turn);

            let mut state = flight.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.armed = false;
            state.in_flight = false;
            state.completed_flight += 1;
            if state.waiters > 0 && !(result.is_err() && is_cancelled(cancel)) {
                state.last = Some(FlightOutcome { ledger_rev, result: result.clone(), retained, generation });
            } else {
                state.last = None;
            }
            flight.cv.notify_all();
            return result;
        }
    }

    /// The graph of `root` as its tree is now. Before answering, the held generation is reconciled with the current
    /// eligible files and resolver inputs, whoever changed them: files added or changed are parsed, files gone or no longer
    /// eligible are left out, the links are made again over the result, and the new generation replaces the old in one
    /// step. A file that did not change keeps its parse. Nothing drops a graph because a file changed. The refresh is
    /// single-flight per root with waiter adoption (callers arriving during a reconcile adopt the generation the leader
    /// publishes instead of reconciling again sequentially); other roots proceed independently, and persistence happens
    /// after the call, outside this turn.
    #[cfg(test)]
    pub(super) fn graph(&self, root: &Path, excluded: &[PathBuf]) -> Result<Lease, String> {
        self.graph_with_cancel(root, excluded, None)
    }

    pub(super) fn graph_with_cancel(&self, root: &Path, excluded: &[PathBuf], cancel: Option<&AtomicBool>) -> Result<Lease, String> {
        check_cancelled(cancel)?;
        let key = identity_key(root)?;
        if !excluded.is_empty() {
            let held = scoped_key(&key, excluded);
            let flight = self.root_flight(&held);
            return self.single_flight(&flight, cancel, || self.reconcile_scoped(root, &key, &held, excluded, cancel)).map(|graph| Lease { graph });
        }
        let flight = self.root_flight(&key);
        self.single_flight(&flight, cancel, || self.reconcile(root, &key, cancel)).map(|graph| Lease { graph })
    }

    /// Re-parses only `rels` (and/or re-links manifests when `force_relink` is set) against the
    /// current generation, without walking the project tree or hashing untouched files.
    pub(super) fn reparse_files(
        &self,
        root: &Path,
        excluded: &[PathBuf],
        from: &Arc<Graph>,
        rels: &[String],
        force_relink: bool,
        cancel: Option<&AtomicBool>,
    ) -> Result<Lease, String> {
        check_cancelled(cancel)?;
        let key = identity_key(root)?;
        let held = if excluded.is_empty() { key.clone() } else { scoped_key(&key, excluded) };
        let flight = self.root_flight(&held);
        let waited = Instant::now();
        let _turn = flight.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        note(|t| t.root_wait_ms += elapsed_ms(waited));
        check_cancelled(cancel)?;
        let hints = self.ledger.snapshot(&key);
        let base = self.current(&held).unwrap_or_else(|| from.clone());
        let base_key = key.trim_end_matches('/');
        if !Arc::ptr_eq(&base, from)
            && !force_relink
            && !base.source_stale()
            && base.resolver_inputs_current()
            && rels.iter().all(|rel| {
                let id = format!("{base_key}/{}", super::graph::fold(rel));
                hints.get(&id).is_some_and(|rev| base.receipts.get(&id) == Some(rev))
            })
        {
            note(|t| t.retained = Some(true));
            return Ok(Lease { graph: base });
        }
        let (graph, delta) = base.reparse_subset(&key, rels, &hints, force_relink, excluded.is_empty().then_some(self), cancel)?;
        check_cancelled(cancel)?;
        drop(base);
        self.verified_at.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&held);
        let generation = if excluded.is_empty() { self.generations.fetch_add(1, Ordering::SeqCst) + 1 } else { 0 };
        let admitting = Instant::now();
        let kept = self.hold_with(held, graph.clone(), excluded.is_empty());
        note(|t| {
            t.admission_ms += elapsed_ms(admitting);
            t.retained = Some(kept);
            if generation != 0 {
                t.generation = generation;
            }
        });
        if excluded.is_empty() && kept && !graph.unchanged {
            self.stage_held(root, &key, &graph, generation, Some(delta));
        }
        Ok(Lease { graph })
    }

    /// Publishes a newly built or incrementally refreshed whole-root generation.
    fn publish_whole(
        &self,
        root: &Path,
        key: &str,
        base: Option<Arc<Graph>>,
        built: Result<(Arc<Graph>, Option<PersistDelta>), String>,
    ) -> (Result<Arc<Graph>, String>, bool, u64) {
        let (graph, delta) = match built {
            Ok(pair) => pair,
            Err(err) => return (Err(err), false, 0),
        };
        // The old generation no longer counts against the budget the new one is admitted under (unless a call still uses it).
        drop(base);
        let generation = self.generations.fetch_add(1, Ordering::SeqCst) + 1;
        let admitting = Instant::now();
        let kept = self.hold(key.to_owned(), graph.clone());
        note(|t| {
            t.admission_ms += elapsed_ms(admitting);
            t.retained = Some(kept);
            t.generation = generation;
        });
        if kept {
            // Only a generation the cache keeps is queued for the disk: what is staged stays alive until it is written, so
            // staging a graph over the budget would keep it in memory beside the budget.
            if !graph.unchanged {
                self.stage_held(root, key, &graph, generation, delta);
            }
        } else {
            tracing::info!(
                target: "code_graph",
                root = %root.display(),
                generation,
                bytes = graph.base_heap_bytes(),
                budget = self.graph_heap_max_bytes,
                "code_graph generation not retained: over the held budget (an estimate); it serves this query and is rebuilt on the next"
            );
        }
        (Ok(graph), kept, generation)
    }

    /// Overrides how long a warm root may skip directory re-verification between queries when no
    /// write notice has arrived. `Duration::ZERO` disables the freshness window.
    #[cfg(test)]
    pub fn with_freshness_window(mut self, window: Duration) -> Self {
        self.freshness_window = window;
        self
    }

    fn now_stamp(&self) -> VerifiedStamp {
        VerifiedStamp {
            instant: Instant::now(),
            #[cfg(test)]
            clock_ms: self.clock_ms.as_ref().map(|clock| clock.load(Ordering::SeqCst)),
        }
    }

    fn stamp_elapsed(&self, stamp: VerifiedStamp) -> Duration {
        #[cfg(test)]
        if let (Some(clock), Some(then)) = (&self.clock_ms, stamp.clock_ms) {
            return Duration::from_millis(clock.load(Ordering::SeqCst).saturating_sub(then));
        }
        stamp.instant.elapsed()
    }

    /// True when `base` for `held_key` was verified within [`Self::freshness_window`], is complete
    /// and not source-stale, and already acknowledges every hint in `hints`.
    fn is_within_freshness_window(&self, held_key: &str, base: &Graph, hints: &Receipts) -> bool {
        if self.freshness_window.is_zero() || base.incomplete() || base.source_stale() || !acknowledges(base, hints) {
            return false;
        }
        let verified = self.verified_at.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        verified.get(held_key).is_some_and(|&stamp| self.stamp_elapsed(stamp) < self.freshness_window)
    }

    /// Records that `held_key` was verified against disk at `started` for `ledger_rev`, unless a
    /// newer write notice arrived in the ledger meanwhile.
    fn record_verified(&self, held_key: &str, started: VerifiedStamp, ledger_rev: u64) {
        if self.freshness_window.is_zero() {
            return;
        }
        let mut verified = self.verified_at.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.ledger.revision() == ledger_rev {
            verified.insert(held_key.to_owned(), started);
        }
    }

    /// Immediately clears the freshness timestamp for any root (and its scoped builds) affected by
    /// `identity`, including nested roots when an ancestor directory file (e.g. `.gitignore` or a
    /// workspace manifest) changes.
    fn invalidate_freshness(&self, identity: &str) {
        let mut verified = self.verified_at.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if identity == Ledger::UNKNOWN {
            verified.clear();
            return;
        }
        let parent = identity.rsplit_once('/').map(|(dir, _)| dir);
        verified.retain(|held_key, _| {
            let root_key = held_key.split('\u{0}').next().unwrap_or(held_key);
            let root = root_key.trim_end_matches('/');
            let inside_root = identity == root || identity.strip_prefix(root).is_some_and(|rest| rest.starts_with('/'));
            let ancestor_of_root = parent.is_some_and(|dir| {
                if dir.is_empty() {
                    identity.starts_with('/') && root.starts_with('/')
                } else {
                    root.strip_prefix(dir).is_some_and(|rest| rest.starts_with('/'))
                }
            });
            !(inside_root || ancestor_of_root)
        });
    }

    /// Attempts fast synchronous directory verification on an existing in-memory `base` graph.
    /// Returns `Ok(Some((rels_to_reparse, resolver_ok)))` when structure and ignore rules are
    /// unchanged (avoiding a full `ignore::WalkBuilder` walk), `Ok(None)` when a full walk is
    /// needed, or `Err` when cancelled.
    fn try_fast_verify(&self, base: &Graph, key: &str, hints: &Receipts, cancel: Option<&AtomicBool>) -> Result<Option<(Vec<String>, bool)>, String> {
        check_cancelled(cancel)?;
        if base.incomplete() || base.source_stale() {
            return Ok(None);
        }
        let mut to_reparse = match base.verify_dir_snapshot(cancel) {
            None | Some(FastVerify::FallbackFullWalk) => return Ok(None),
            Some(FastVerify::Cancelled) => return Err(CANCELLED_ERR.to_owned()),
            Some(FastVerify::Unchanged) => Vec::new(),
            Some(FastVerify::Modified(rels)) => rels,
        };
        let base_key = key.trim_end_matches('/');
        for (identity, rev) in hints {
            if base.receipts.get(identity) == Some(rev) {
                continue;
            }
            if identity == Ledger::UNKNOWN {
                return Ok(None);
            }
            let Some(rel) = base.rel_for_identity(base_key, identity) else {
                return Ok(None);
            };
            if !to_reparse.iter().any(|r| r == rel) {
                to_reparse.push(rel.to_owned());
            }
        }
        check_cancelled(cancel)?;
        let resolver_ok = base.resolver_inputs_current();
        Ok(Some((to_reparse, resolver_ok)))
    }

    /// What the held generation of `held` needs before it answers, without walking the tree: nothing (it is current), a
    /// reparse of some files, or the full walk.
    fn warm(&self, held: &str, key: &str, hints: &Receipts, started: VerifiedStamp, ledger_rev: u64, cancel: Option<&AtomicBool>) -> Result<Warm, String> {
        let Some(base) = self.current(held) else { return Ok(Warm::Walk) };
        if self.is_within_freshness_window(held, &base, hints) {
            note(|t| t.retained = Some(true));
            return Ok(Warm::Current(base));
        }
        match self.try_fast_verify(&base, key, hints, cancel)? {
            None => Ok(Warm::Walk),
            Some((to_reparse, true)) if to_reparse.is_empty() => {
                self.record_verified(held, started, ledger_rev);
                note(|t| t.retained = Some(true));
                Ok(Warm::Current(base))
            }
            Some((to_reparse, resolver_ok)) => {
                #[cfg(test)]
                self.builds.fetch_add(1, Ordering::SeqCst);
                Ok(Warm::Reparse { base, to_reparse, resolver_ok })
            }
        }
    }

    /// One refresh, inside the root's turn: the inventory of the tree, the base chosen once, the generation made over it
    /// and published. Returns `(ledger_rev, result, retained, generation)`.
    fn reconcile(&self, root: &Path, key: &str, cancel: Option<&AtomicBool>) -> (u64, Result<Arc<Graph>, String>, bool, u64) {
        #[cfg(test)]
        self.reconciles.fetch_add(1, Ordering::SeqCst);
        // The hints before the inventory: a write noted after this snapshot is not acknowledged by this refresh, and one
        // noted before it has its bytes in the inventory that follows.
        let (ledger_rev, hints) = self.ledger.snapshot_with_rev(key);
        if is_cancelled(cancel) {
            return (ledger_rev, Err(CANCELLED_ERR.to_owned()), false, 0);
        }
        let started = self.now_stamp();
        match self.warm(key, key, &hints, started, ledger_rev, cancel) {
            Err(err) => return (ledger_rev, Err(err), false, 0),
            Ok(Warm::Current(base)) => return (ledger_rev, Ok(base), true, 0),
            Ok(Warm::Reparse { base, to_reparse, resolver_ok }) => {
                let built = base.reparse_subset(key, &to_reparse, &hints, !resolver_ok, Some(self), cancel).map(|(g, d)| (g, Some(d)));
                let (res, retained, generation) = self.publish_whole(root, key, Some(base), built);
                if retained && res.as_ref().is_ok_and(|g| !g.incomplete()) {
                    self.record_verified(key, started, ledger_rev);
                }
                return (ledger_rev, res, retained, generation);
            }
            Ok(Warm::Walk) => {}
        }
        let (entries, dir_snapshot) = match Graph::inventory_with_snapshot(root, key, &[], cancel) {
            Ok(pair) => pair,
            Err(err) => return (ledger_rev, Err(err), false, 0),
        };
        let (res, retained, generation) = self.reconcile_over_meta(root, key, hints, entries, dir_snapshot, cancel);
        if retained && res.as_ref().is_ok_and(|g| !g.incomplete()) {
            self.record_verified(key, started, ledger_rev);
        }
        (ledger_rev, res, retained, generation)
    }

    /// [`reconcile`](Self::reconcile) over an inventory taken after `hints` were: a warm's, which measured the tree with it.
    fn reconcile_over_meta(
        &self,
        root: &Path,
        key: &str,
        hints: Receipts,
        entries: Vec<super::graph::Entry>,
        dir_snapshot: Option<Arc<DirSnapshot>>,
        cancel: Option<&AtomicBool>,
    ) -> (Result<Arc<Graph>, String>, bool, u64) {
        if is_cancelled(cancel) {
            return (Err(CANCELLED_ERR.to_owned()), false, 0);
        }
        let signature = inventory_signature(&entries);
        let base = self.current(key);
        if let Some(base) = &base
            && base.signature == signature
            && acknowledges(base, &hints)
            && base.is_fresh()
        {
            base.adopt_dir_snapshot(dir_snapshot);
            note(|t| t.retained = Some(true));
            return (Ok(base.clone()), true, 0);
        }
        #[cfg(test)]
        self.builds.fetch_add(1, Ordering::SeqCst);
        let built = match &base {
            Some(base) => base.refreshed(key, &entries, &hints, self, dir_snapshot, cancel),
            None => Graph::first(root, key, &entries, &hints, self, dir_snapshot, cancel),
        };
        self.publish_whole(root, key, base, built)
    }

    /// [`reconcile`](Self::reconcile) of a scoped build (`root` minus its nested project roots `excluded`), held in memory
    /// under `held` and never written to the disk (the disk copy is the whole root's): the next call over the same scope
    /// refreshes it as a whole root's generation is refreshed, by the same fingerprints, hints and resolver inputs, instead
    /// of parsing every file again.
    fn reconcile_scoped(
        &self,
        root: &Path,
        key: &str,
        held: &str,
        excluded: &[PathBuf],
        cancel: Option<&AtomicBool>,
    ) -> (u64, Result<Arc<Graph>, String>, bool, u64) {
        #[cfg(test)]
        self.reconciles.fetch_add(1, Ordering::SeqCst);
        let (ledger_rev, hints) = self.ledger.snapshot_with_rev(key);
        if is_cancelled(cancel) {
            return (ledger_rev, Err(CANCELLED_ERR.to_owned()), false, 0);
        }
        let started = self.now_stamp();
        match self.warm(held, key, &hints, started, ledger_rev, cancel) {
            Err(err) => return (ledger_rev, Err(err), false, 0),
            Ok(Warm::Current(base)) => return (ledger_rev, Ok(base), true, 0),
            Ok(Warm::Reparse { base, to_reparse, resolver_ok }) => {
                let graph = match base.reparse_subset(key, &to_reparse, &hints, !resolver_ok, None, cancel) {
                    Ok((g, _)) => g,
                    Err(err) => return (ledger_rev, Err(err), false, 0),
                };
                drop(base);
                return self.keep_scoped(held, graph, started, ledger_rev);
            }
            Ok(Warm::Walk) => {}
        }
        let (entries, dir_snapshot) = match Graph::inventory_with_snapshot(root, key, excluded, cancel) {
            Ok(pair) => pair,
            Err(err) => return (ledger_rev, Err(err), false, 0),
        };
        if is_cancelled(cancel) {
            return (ledger_rev, Err(CANCELLED_ERR.to_owned()), false, 0);
        }
        let signature = inventory_signature(&entries);
        let base = self.current(held);
        if let Some(base) = &base
            && base.signature == signature
            && acknowledges(base, &hints)
            && base.is_fresh()
        {
            base.adopt_dir_snapshot(dir_snapshot);
            self.record_verified(held, started, ledger_rev);
            note(|t| t.retained = Some(true));
            return (ledger_rev, Ok(base.clone()), true, 0);
        }
        #[cfg(test)]
        self.builds.fetch_add(1, Ordering::SeqCst);
        let graph = match &base {
            Some(base) => match base.refreshed(key, &entries, &hints, self, dir_snapshot, cancel) {
                Ok((g, _)) => g,
                Err(err) => return (ledger_rev, Err(err), false, 0),
            },
            None => match Graph::scoped(root, key, &entries, dir_snapshot, cancel) {
                Ok(g) => g,
                Err(err) => return (ledger_rev, Err(err), false, 0),
            },
        };
        drop(base);
        self.keep_scoped(held, graph, started, ledger_rev)
    }

    /// Holds a scoped build's new generation under `held` (never staged for the disk), verified as of `started` when kept whole.
    fn keep_scoped(&self, held: &str, graph: Arc<Graph>, started: VerifiedStamp, ledger_rev: u64) -> (u64, Result<Arc<Graph>, String>, bool, u64) {
        let kept = self.hold_with(held.to_owned(), graph.clone(), false);
        if kept && !graph.incomplete() {
            self.record_verified(held, started, ledger_rev);
        }
        note(|t| t.retained = Some(kept));
        (ledger_rev, Ok(graph), kept, 0)
    }

    pub(super) fn ledger(&self) -> Arc<Ledger> {
        self.ledger.clone()
    }

    fn root_flight(&self, key: &str) -> Arc<RootFlight> {
        self.roots.lock().unwrap_or_else(std::sync::PoisonError::into_inner).entry(key.to_owned()).or_insert_with(|| Arc::new(RootFlight::default())).clone()
    }

    /// The warm of a project: loads its graph only when the same admission rule that would keep it says it is kept.
    /// What the rule needs is a graph's weight, which only a built graph has: the note of the root's last build
    /// (kept across restarts) gives it for the files the root has now, and no note for the current files means no
    /// speculative work: the first foreground query builds and records.
    #[cfg(test)]
    pub(super) fn prewarm(&self, root: &Path) {
        self.prewarm_with_cancel(root, None);
    }

    pub(super) fn prewarm_with_cancel(&self, root: &Path, cancel: Option<&AtomicBool>) {
        if is_cancelled(cancel) {
            return;
        }
        let Ok(key) = identity_key(root) else { return };
        // The hints before the inventory, as a refresh takes them: the warm's refresh is made over this inventory, not a second walk.
        let (ledger_rev, hints) = self.ledger.snapshot_with_rev(&key);
        let started = self.now_stamp();
        let Ok((entries, dir_snapshot)) = Graph::inventory_with_snapshot(root, &key, &[], cancel) else { return };
        if is_cancelled(cancel) {
            return;
        }
        let signature = inventory_signature(&entries);
        let Some((noted, bytes)) = self.heap_note(&key) else { return };
        let admitted = noted == signature && self.admits(bytes, &self.graphs.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        if admitted {
            let flight = self.root_flight(&key);
            let _turn = flight.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if is_cancelled(cancel) {
                return;
            }
            let (res, retained, _) = self.reconcile_over_meta(root, &key, hints, entries, dir_snapshot, cancel);
            if retained && res.as_ref().is_ok_and(|g| !g.incomplete()) {
                self.record_verified(&key, started, ledger_rev);
            }
        }
    }

    /// `(signature, heap bytes)` of `key`'s last built graph.
    fn heap_note(&self, key: &str) -> Option<(u64, u64)> {
        let mut notes = self.heap_notes.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        notes.get_or_insert_with(|| self.catalog.read_notes()).get(key).copied()
    }

    /// Notes what `key`'s graph over the files of `signature` weighs.
    fn record_heap(&self, key: &str, signature: u64, bytes: u64) {
        self.heap_note(key);
        let mut notes = self.heap_notes.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(notes) = notes.as_mut() else { return };
        if notes.insert(key.to_owned(), (signature, bytes)) == Some((signature, bytes)) {
            return;
        }
        while notes.len() > MAX_ENTRIES * 4 {
            notes.pop_first();
        }
        if std::fs::create_dir_all(&self.catalog.dir).is_ok() {
            let _ = self.catalog.write_notes(notes);
        }
    }

    /// Files the session's own tools wrote (`ReadState`'s invalidation signal): a hint that their records must be parsed
    /// again, a new revision of each path in the [`Ledger`], which every root, queried before or after, projects. The
    /// inventory decides what else changed; a hint covers what the clock's granularity cannot show.
    ///
    /// Each path is identified by its link-resolved location ([`identity_key`]) outside the ledger's lock. A path that
    /// cannot be resolved has no identity to key a hint by, and none is invented from its spelling: the change is at an
    /// unknown location, so it is a new revision of [`Ledger::UNKNOWN`], which every root projects and which keeps any
    /// record from being reused unverified until a refresh has processed it. It is also reported (a `warn` event).
    #[cfg(test)]
    pub(super) fn note_changed(&self, paths: &[String]) {
        self.note_identities(change_identities(paths).iter().map(Option::as_deref));
    }

    /// Write notices resolved when they were made ([`change_identities`]), in their order: a new revision of each identity,
    /// and of [`Ledger::UNKNOWN`] for each without one. Clears affected freshness timestamps immediately so the next query
    /// always verifies against disk.
    pub(super) fn note_identities<'a>(&self, identities: impl IntoIterator<Item = Option<&'a str>>) {
        for identity in identities {
            let id = identity.unwrap_or(Ledger::UNKNOWN);
            self.ledger.note(id);
            self.invalidate_freshness(id);
        }
    }

    /// [`note_changed`](Self::note_changed) returning the paths it could not identify, with why.
    #[cfg(test)]
    pub(super) fn note_resolved(&self, paths: &[String]) -> Vec<(String, String)> {
        let mut unresolved = Vec::new();
        for path in paths {
            match identity_key(Path::new(path)) {
                Ok(identity) => {
                    self.ledger.note(&identity);
                    self.invalidate_freshness(&identity);
                }
                Err(why) => {
                    self.ledger.note(Ledger::UNKNOWN);
                    self.invalidate_freshness(Ledger::UNKNOWN);
                    unresolved.push((path.clone(), why));
                }
            }
        }
        unresolved
    }

    /// The generation held for `key` (now the newest), else the declined one a call still uses.
    fn current(&self, key: &str) -> Option<Arc<Graph>> {
        let mut all = self.graphs.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(at) = all.iter().position(|h| h.key == key) {
            let entry = all.remove(at);
            let graph = entry.graph.clone();
            all.push(entry);
            return Some(graph);
        }
        drop(all);
        let mut declined = self.declined.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let graph = declined.get(key).and_then(Weak::upgrade);
        if graph.is_none() {
            declined.remove(key);
        }
        graph
    }

    /// Publishes `graph` as its root's generation, replacing the previous one in one step under the lock; `false` when it
    /// does not fit the heap budget beside the graphs still alive (it serves the call that made it and is not kept: the
    /// answer is the same, only the next call starts from the disk cache). What it weighs is noted for the warm.
    fn hold(&self, key: String, graph: Arc<Graph>) -> bool {
        self.hold_with(key, graph, true)
    }

    /// [`hold`](Self::hold); `noted`: its weight is noted for the warm (a whole root's, which a warm loads; not a scope's).
    fn hold_with(&self, key: String, graph: Arc<Graph>, noted: bool) -> bool {
        let core_bytes = graph.core_heap_bytes();
        if noted {
            self.record_heap(&key, graph.signature, core_bytes);
        }
        let mut bytes = core_bytes + graph.aux_heap_bytes();
        let weak = Arc::downgrade(&graph);
        let mut all = self.graphs.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        all.retain(|h| h.key != key);
        if !self.admits(bytes, &all) && graph.aux_heap_bytes() > 0 {
            graph.clear_aux_caches();
            bytes = graph.base_heap_bytes();
        }
        let kept = self.admits(bytes, &all) && {
            all.push(Held { key: key.clone(), bytes, graph });
            self.prune_graphs(&mut all);
            // The newest is the last to go, so it is gone only when it could not stay beside graphs still in use.
            all.last().is_some_and(|h| std::ptr::eq(Arc::as_ptr(&h.graph), weak.as_ptr()))
        };
        let mut declined = self.declined.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if kept {
            declined.remove(&key);
            self.tracked.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(weak);
        } else {
            declined.insert(key, weak);
        }
        kept
    }

    #[cfg(test)]
    fn with_max_bytes(mut self, max_bytes: u64) -> Self {
        self.max_bytes = max_bytes;
        self
    }

    #[cfg(test)]
    pub(super) fn set_max_bytes(&mut self, max_bytes: u64) {
        self.max_bytes = max_bytes;
    }

    /// Drops what is staged, as a write that never happened leaves it.
    #[cfg(test)]
    pub(super) fn discard_staged(&self) {
        self.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clear();
    }

    #[cfg(test)]
    pub(super) fn with_graph_budget(mut self, entries: usize, heap_bytes: u64) -> Self {
        self.resident_max_entries = entries;
        self.graph_heap_max_bytes = heap_bytes;
        self
    }

    /// Drops every held generation, as the budget's eviction would.
    #[cfg(test)]
    pub(super) fn evict_all(&self) {
        self.graphs.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clear();
        self.verified_at.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clear();
    }

    /// Takes a root's refresh turn, as a refresh in progress would.
    #[cfg(test)]
    pub(super) fn hold_root(&self, root: &Path) -> Arc<Mutex<()>> {
        self.root_flight(&identity_key(root).unwrap()).turn.clone()
    }

    #[cfg(test)]
    pub(super) fn with_clock(mut self, clock_ms: Arc<AtomicU64>) -> Self {
        self.clock_ms = Some(clock_ms);
        self
    }

    #[cfg(test)]
    pub(super) fn wait_root_flight(&self, root: &Path, expected_waiters: usize) {
        let flight = self.root_flight(&identity_key(root).unwrap());
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut state = flight.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        while !state.in_flight || state.waiters < expected_waiters {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                panic!(
                    "root flight for {} did not reach in_flight=true with {expected_waiters} waiter(s) (in_flight={}, waiters={})",
                    root.display(),
                    state.in_flight,
                    state.waiters
                );
            };
            let (guard, timeout) = flight.cv.wait_timeout(state, remaining).unwrap_or_else(std::sync::PoisonError::into_inner);
            state = guard;
            if timeout.timed_out() && (!state.in_flight || state.waiters < expected_waiters) {
                panic!(
                    "root flight for {} did not reach in_flight=true with {expected_waiters} waiter(s) (in_flight={}, waiters={})",
                    root.display(),
                    state.in_flight,
                    state.waiters
                );
            }
        }
    }

    fn current_ms(&self) -> i64 {
        #[cfg(test)]
        if let Some(clock) = &self.clock_ms {
            return clock.load(Ordering::SeqCst) as i64;
        }
        now_ms()
    }

    #[cfg(test)]
    pub(super) fn builds(&self) -> usize {
        self.builds.load(Ordering::SeqCst)
    }

    #[cfg(test)]
    pub(super) fn reconciles(&self) -> usize {
        self.reconciles.load(Ordering::SeqCst)
    }

    #[cfg(test)]
    pub(super) fn held_roots(&self) -> Vec<String> {
        self.graphs.lock().unwrap().iter().map(|h| h.key.clone()).collect()
    }

    #[cfg(test)]
    pub(super) fn tracked_roots(&self) -> usize {
        self.roots.lock().unwrap().len()
    }

    #[cfg(test)]
    pub(super) fn ledger_len(&self) -> usize {
        self.ledger.len()
    }

    /// The roots with a cached graph (`listCachedCodeGraphRoots`), as they were built. Reads the
    /// manifest only: nothing is initialised, pruned or loaded.
    pub fn roots(&self) -> Vec<PathBuf> {
        self.catalog.read_manifest().into_values().filter(|row| !row.root.is_empty()).map(|row| PathBuf::from(row.root)).collect()
    }

    /// Streams `root`'s `.cgidx` snapshot and optional `.cglog` overlay, decoding only records
    /// accepted by `want_file` (or all live records when `None`).
    pub(super) fn stream_snapshot(&self, root: &Path, want_file: Option<store::FileFilter<'_>>) -> Option<StreamedSnapshot> {
        let key = identity_key(root).ok()?;
        let row = self.catalog.read_manifest().remove(&key)?;
        if !is_cache_hash(&row.hash) {
            return None;
        }
        let idx_path = self.catalog.dir.join(format!("{}.cgidx", row.hash));
        let log_path = self.catalog.dir.join(format!("{}.cglog", row.hash));
        store::stream_snapshot(&idx_path, &log_path, &key, self.ledger.epoch(), want_file)
    }

    /// The cached files of `root`, by rel, or none when there is no valid entry (unit tests).
    #[cfg(test)]
    pub(super) fn load(&self, root: &Path) -> Option<HashMap<String, CachedFile>> {
        let streamed = self.stream_snapshot(root, None)?;
        let mut files = HashMap::with_capacity(streamed.records.len());
        for (rel, rec) in streamed.records {
            let tokens = match rec.tokens {
                store::DecodedTokens::Base(ids) => ids.iter().map(|&id| streamed.base_words.get(id as usize).to_owned()).collect(),
                store::DecodedTokens::Delta(toks) => toks,
            };
            let digest = if rec.has_digest { super::graph::digest_hex(&rec.digest) } else { String::new() };
            files.insert(
                rel.clone(),
                CachedFile {
                    rel,
                    size: rec.size,
                    mtime_ns: rec.mtime_ns,
                    parse_error: rec.parse_error,
                    symbols: rec.symbols.iter().map(CachedSymbol::of).collect(),
                    raw_imports: rec.raw_imports,
                    package_name: rec.package_name,
                    namespace_name: rec.namespace_name,
                    go_package_name: rec.go_package_name,
                    top_level_types: rec.top_level_types,
                    tokens,
                    calls_bytes: rec.calls_bytes,
                    digest,
                    read_at_ms: rec.read_at_ms,
                },
            );
        }
        Some(files)
    }

    /// Queues synthetic `CachedFile` records for unit tests.
    #[cfg(test)]
    pub(super) fn stage(&self, root: &Path, files: Vec<CachedFile>) {
        self.stage_files(root, identity_key(root).unwrap(), files, Receipts::new());
    }

    #[cfg(test)]
    pub(super) fn stage_files(&self, root: &Path, key: String, files: Vec<CachedFile>, receipts: Receipts) {
        let staged = Staged {
            root: root.to_string_lossy().into_owned(),
            built_at: self.current_ms(),
            generation: 0,
            kind: StagedKind::Files { files, epoch: self.ledger.epoch().to_owned(), receipts },
        };
        self.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(key, staged);
    }

    /// Queues a built `Graph` (test helper for `Graph::build`).
    #[cfg(test)]
    pub(super) fn stage_graph(&self, root: &Path, key: String, graph: Arc<Graph>, receipts: Receipts) {
        let staged = Staged {
            root: root.to_string_lossy().into_owned(),
            built_at: self.current_ms(),
            generation: 0,
            kind: StagedKind::StrongGraph { graph, epoch: self.ledger.epoch().to_owned(), receipts },
        };
        self.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(key, staged);
    }

    /// Queues a generation the cache keeps without keeping it alive, coalescing consecutive
    /// incremental deltas that arrive before the debounced flush runs.
    fn stage_held(&self, root: &Path, key: &str, graph: &Arc<Graph>, generation: u64, delta: Option<PersistDelta>) {
        let key = key.to_owned();
        let weak = Arc::downgrade(graph);
        let epoch = self.ledger.epoch().to_owned();
        let receipts = graph.receipts.clone();
        let mut pending = self.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let merged_delta = match (pending.get(&key), delta) {
            (Some(Staged { kind: StagedKind::Graph { delta: Some(prev), .. }, .. }), Some(next)) => {
                let mut combined = prev.clone();
                combined.merge(&next);
                Some(combined)
            }
            (Some(Staged { kind: StagedKind::Graph { delta: None, .. }, .. }), _) => None,
            (_, d) => d,
        };
        pending.insert(
            key,
            Staged {
                root: root.to_string_lossy().into_owned(),
                built_at: self.current_ms(),
                generation,
                kind: StagedKind::Graph { weak, epoch, receipts, delta: merged_delta },
            },
        );
    }

    pub(super) fn has_pending(&self) -> bool {
        !self.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_empty()
    }

    /// Writes what is staged: appends a bounded `.cglog` delta frame when a base `.cgidx` snapshot
    /// already exists and the delta fits compaction thresholds, else streams a fresh `.cgidx`
    /// snapshot atomically and removes any compacted `.cglog`. Merges into the manifest as it
    /// stands, prunes, and sweeps orphans.
    pub fn flush(&self) -> io::Result<()> {
        // Queue for the commit before taking what is staged: a flush waiting its turn must not hold staged graphs.
        let _commit = self.commit.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let staged = std::mem::take(&mut *self.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        if staged.is_empty() {
            return Ok(());
        }
        if let Err(error) = std::fs::create_dir_all(&self.catalog.dir) {
            self.restage(staged);
            return Err(error);
        }
        let mut manifest = self.catalog.read_manifest();
        let (mut failure, mut unwritten, mut written) = (None, Vec::new(), Vec::new());
        for (key, entry) in staged {
            let hash = hash_of(&key);
            let idx_path = self.catalog.dir.join(format!("{hash}.cgidx"));
            let log_path = self.catalog.dir.join(format!("{hash}.cglog"));
            let writing = Instant::now();
            let outcome: io::Result<Option<(u64, u64)>> = match &entry.kind {
                StagedKind::Graph { weak, epoch, receipts, delta } => {
                    let Some(graph) = weak.upgrade() else {
                        continue;
                    };
                    // Append an incremental delta frame when a committed base `.cgidx` exists and
                    // `existing_log_len + frame_len <= base_len` (and total fits `self.max_bytes`).
                    // This single doubling rule bounds amortized write, space, and cold-read
                    // amplification to <= 2x without separate frame-count or file-ratio cutoffs.
                    let base_bytes = manifest
                        .get(&key)
                        .filter(|row| row.hash == hash)
                        .and_then(|_| std::fs::metadata(&idx_path).ok())
                        .map(|m| m.len())
                        .filter(|&len| len > 0);
                    let mut appended: Option<io::Result<Option<(u64, u64)>>> = None;
                    if let (Some(base_len), Some(delta)) = (base_bytes, delta.as_ref())
                        && delta.changed_count() > 0
                    {
                        let existing_log_len = std::fs::metadata(&log_path).map(|m| m.len()).unwrap_or(0);
                        let max_frame_len =
                            base_len.saturating_sub(existing_log_len).min(self.max_bytes.saturating_sub(base_len.saturating_add(existing_log_len)));
                        if let Ok(Some(frame)) = store::encode_delta_frame(&graph, delta, &key, epoch, receipts, max_frame_len) {
                            let frame_len = frame.len() as u64;
                            let total_len = base_len.saturating_add(existing_log_len).saturating_add(frame_len);
                            appended = Some((|| {
                                let mut file = std::fs::OpenOptions::new().create(true).append(true).open(&log_path)?;
                                file.write_all(&frame)?;
                                file.sync_all()?;
                                Ok(Some((total_len, frame_len)))
                            })());
                        }
                    }
                    match appended {
                        Some(res) => res,
                        None => write_snapshot(&idx_path, &log_path, self.max_bytes, |out| store::write_graph_snapshot(&graph, &key, epoch, receipts, out)),
                    }
                }
                #[cfg(test)]
                StagedKind::StrongGraph { graph, epoch, receipts } => {
                    write_snapshot(&idx_path, &log_path, self.max_bytes, |out| store::write_graph_snapshot(graph, &key, epoch, receipts, out))
                }
                #[cfg(test)]
                StagedKind::Files { files, epoch, receipts } => {
                    write_snapshot(&idx_path, &log_path, self.max_bytes, |out| store::write_cached_files_snapshot(files, &key, epoch, receipts, out))
                }
            };
            match outcome {
                // A payload over the disk budget would be evicted by the prune below at once: it is not written.
                Ok(None) => {}
                Ok(Some((total_bytes, written_bytes))) => {
                    tracing::info!(
                        target: "code_graph",
                        event = "persist",
                        root = %entry.root,
                        generation = entry.generation,
                        bytes = written_bytes,
                        total_bytes,
                        persist_ms = elapsed_ms(writing),
                        "code_graph generation persisted"
                    );
                    manifest.insert(key.clone(), Row { hash, built_at: entry.built_at, bytes: total_bytes, root: entry.root.clone() });
                    written.push((key, entry));
                }
                Err(error) => {
                    failure = failure.or(Some(error));
                    unwritten.push((key, entry));
                }
            }
        }
        self.prune(&mut manifest);
        match serde_json::to_vec(&manifest).map_err(io::Error::other).and_then(|bytes| write_atomic(&self.catalog.manifest_path(), &bytes)) {
            Ok(()) => self.sweep(&manifest),
            // No row names the payloads just written: they stay staged with the ones that failed.
            Err(error) => {
                failure = failure.or(Some(error));
                unwritten.append(&mut written);
            }
        }
        self.restage(unwritten);
        failure.map_or(Ok(()), Err)
    }

    /// Puts back what a flush took and did not store, behind any newer staging of the same root.
    fn restage(&self, entries: impl IntoIterator<Item = (String, Staged)>) {
        let mut pending = self.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for (key, entry) in entries {
            pending.entry(key).or_insert(entry);
        }
    }

    /// `_pruneCodeGraphManifestForBudget`: rows whose payload is gone drop out, then the oldest
    /// builds go until both the entry count and the byte budget hold.
    fn prune(&self, manifest: &mut BTreeMap<String, Row>) {
        let mut rows: Vec<(String, Row, u64)> = manifest
            .iter()
            .filter(|(key, row)| !key.is_empty() && is_cache_hash(&row.hash))
            .filter_map(|(key, row)| {
                let idx_size = std::fs::metadata(self.catalog.dir.join(format!("{}.cgidx", row.hash))).ok()?.len();
                let log_size = std::fs::metadata(self.catalog.dir.join(format!("{}.cglog", row.hash))).map(|m| m.len()).unwrap_or(0);
                Some((key.clone(), row.clone(), idx_size.saturating_add(log_size)))
            })
            .collect();
        rows.sort_by(|a, b| a.1.built_at.cmp(&b.1.built_at).then_with(|| a.0.cmp(&b.0)));
        let mut total: u64 = rows.iter().map(|r| r.2).sum();
        let mut kept = rows.len();
        let mut evicted: HashSet<String> = HashSet::new();
        for (key, _, size) in &rows {
            if kept <= MAX_ENTRIES {
                break;
            }
            evicted.insert(key.clone());
            total -= size;
            kept -= 1;
        }
        for (key, _, size) in &rows {
            if total <= self.max_bytes {
                break;
            }
            if evicted.insert(key.clone()) {
                total -= size;
            }
        }
        *manifest = rows.into_iter().filter(|(key, _, _)| !evicted.contains(key)).map(|(key, row, _)| (key, row)).collect();
    }

    /// Removes payloads no manifest row references (including legacy v6 `.json` payloads) and temp
    /// files aged past the guard.
    fn sweep(&self, manifest: &BTreeMap<String, Row>) {
        let valid: HashSet<&str> = manifest.values().map(|row| row.hash.as_str()).collect();
        let Ok(entries) = std::fs::read_dir(&self.catalog.dir) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let orphan = if name == "manifest.json" || name == "heap.note" {
                false
            } else if let Some(hash) = name.strip_suffix(".cgidx").or_else(|| name.strip_suffix(".cglog")) {
                !valid.contains(hash)
            } else if name.ends_with(".json") {
                true
            } else {
                is_tmp_name(&name)
                    && entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > ORPHAN_TMP_MIN_AGE)
            };
            if orphan {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    /// Drops `root` from the cache (`forgetCodeGraphStateRoot`, `forgetDiskCodeGraphRoot`): its resident
    /// graph, the staged copy, the manifest row and its payload. Only this exact root; nested roots are
    /// other roots. Returns what was removed and the files that matched but could not be deleted. Never
    /// creates the directory. It takes the root's refresh turn, so a refresh in progress does not stage the root
    /// again behind it, and the commit, so a write in progress does not put its row back.
    pub fn forget(&self, root: &Path) -> (Vec<String>, Vec<PathBuf>) {
        let mut removed = Vec::new();
        // A root with no resolvable identity names no cache entry: it is reported as kept, not matched by its spelling.
        let Ok(key) = identity_key(root) else { return (removed, vec![root.to_path_buf()]) };
        let kept = {
            let flight = self.root_flight(&key);
            let _turn = flight.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            flight.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).last = None;
            self.forget_in_memory(&key, &mut removed);
            if self.catalog.dir.exists() {
                let _commit = self.commit.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                self.catalog.forget_row(&key, &mut removed)
            } else {
                Vec::new()
            }
        };
        self.release_turns(&key);
        (removed, kept)
    }

    /// Drops the refresh turns of `key` and of its scoped builds that nothing holds or waits for. A turn is handed out only
    /// under the map's lock, so one the map alone holds cannot be taken meanwhile; one a refresh holds or waits for stays, so the
    /// root's next caller queues behind that refresh instead of beside it.
    fn release_turns(&self, key: &str) {
        let scoped = format!("{key}\u{0}");
        self.roots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|held, flight| (held != key && !held.starts_with(&scoped)) || Arc::strong_count(flight) > 1 || Arc::strong_count(&flight.turn) > 1);
    }

    fn forget_in_memory(&self, key: &str, removed: &mut Vec<String>) {
        self.ledger.forget(key);
        let scoped = format!("{key}\u{0}");
        // The root's scoped builds go with it.
        let other_root = |held: &str| held != key && !held.starts_with(&scoped);
        {
            let mut resident = self.resident.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let before = resident.len();
            resident.retain(|entry| path_key(Path::new(&entry.root)) != key);
            if resident.len() != before {
                removed.push(format!("resident-graph:{key}"));
            }
        }
        self.graphs.lock().unwrap_or_else(std::sync::PoisonError::into_inner).retain(|h| other_root(&h.key));
        self.verified_at.lock().unwrap_or_else(std::sync::PoisonError::into_inner).retain(|held, _| other_root(held));
        self.declined.lock().unwrap_or_else(std::sync::PoisonError::into_inner).retain(|held, _| other_root(held));
        if self.heap_note(key).is_some() {
            let mut notes = self.heap_notes.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(notes) = notes.as_mut() {
                notes.remove(key);
                if self.catalog.dir.exists() {
                    let _ = self.catalog.write_notes(notes);
                }
            }
        }
        if self.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(key).is_some() {
            removed.push(format!("pending:{key}"));
        }
    }
}
