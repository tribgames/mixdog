use std::sync::Arc;
use std::sync::Mutex;

use mixdog_protocol::JsonValue;
use sha2::Digest;

// Limits of Node's `cache-layers.mjs` (cache) and `snapshot-store.mjs` (snapshots).
const CACHE_TTL_MS: u64 = 30_000;
const CACHE_MAX_ENTRIES: usize = 200;
const CACHE_MAX_BYTES: usize = 32 * 1024 * 1024;
const SCOPES_IN_MEMORY: usize = 32;
const FILES_PER_SCOPE: usize = 1024;
const PERSIST_DEBOUNCE_MS: u64 = 500;
/// A file larger than this is never cached or trusted by metadata alone (`READ_PREFIX_HASH_BYTES`).
pub const CACHEABLE_BYTES: u64 = 64 * 1024;
const INFINITY_SENTINEL: &str = "__mixdog_Infinity_sentinel__";

/// `hashText`: sha256 hex of the text.
pub fn hash_text(text: &str) -> String {
    format!("{:x}", sha2::Sha256::digest(text.as_bytes()))
}

/// `hashText(buffer)`: sha256 hex of the bytes.
pub fn hash_bytes(bytes: &[u8]) -> String {
    format!("{:x}", sha2::Sha256::digest(bytes))
}

/// The identity of a file's content on disk (`fileVersion`): modification time, change time, size,
/// inode and device. Times are Node's float milliseconds and the file index goes through a JS
/// number, so two stamps are equal exactly when Node's are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FileVersion {
    pub mtime_ms: f64,
    pub size: u64,
    pub ctime_ms: Option<f64>,
    pub ino: Option<f64>,
    pub dev: Option<f64>,
}

/// `sameFileVersion`: every one of the five fields must be present on both sides and equal.
pub fn same_version(a: &FileVersion, b: &FileVersion) -> bool {
    let eq = |x: Option<f64>, y: Option<f64>| matches!((x, y), (Some(x), Some(y)) if x.is_finite() && x == y);
    a.mtime_ms.is_finite() && a.mtime_ms == b.mtime_ms && a.size == b.size && eq(a.ctime_ms, b.ctime_ms) && eq(a.ino, b.ino) && eq(a.dev, b.dev)
}
/// A 1-based inclusive line range; `end: None` runs to the end of the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineRange {
    pub start: u64,
    pub end: Option<u64>,
}

impl LineRange {
    pub const WHOLE: Self = Self { start: 1, end: None };
}

/// `mergeReadRanges`.
pub fn merge_ranges(ranges: &[LineRange]) -> Vec<LineRange> {
    let mut sorted: Vec<LineRange> =
        ranges.iter().map(|r| LineRange { start: r.start.max(1), end: r.end }).filter(|r| r.end.is_none_or(|e| e >= r.start)).collect();
    sorted.sort_by_key(|r| r.start);
    let mut out: Vec<LineRange> = Vec::new();
    for cur in sorted {
        match out.last_mut() {
            Some(top) if top.end.is_none_or(|e| cur.start <= e + 1) => {
                top.end = match (top.end, cur.end) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    _ => None,
                };
            }
            _ => out.push(cur),
        }
    }
    out
}

/// What one session knows about one file.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub version: FileVersion,
    pub ranges: Vec<LineRange>,
    pub source: String,
    pub body_delivered: Option<bool>,
    pub content_hash: Option<String>,
    pub grep_only: bool,
    pub file_line_count: Option<u64>,
    /// Fields this port does not use, kept so a persisted file round-trips.
    pub extra: serde_json::Map<String, JsonValue>,
}

/// `snapshotCoversFullFile`.
pub fn covers_full_file(s: &Snapshot) -> bool {
    s.ranges.iter().any(|r| r.start <= 1 && r.end.is_none())
}

/// `snapshotRangesCoverAllLines`.
fn covers_all_lines(s: &Snapshot, line_count: u64) -> bool {
    if s.ranges.is_empty() {
        return false;
    }
    if line_count == 0 {
        return true;
    }
    let mut ranges: Vec<(u64, u64)> =
        s.ranges.iter().map(|r| (r.start.max(1), r.end.map_or(line_count, |e| e.min(line_count)))).filter(|(a, b)| b >= a).collect();
    ranges.sort();
    let mut covered = 0;
    for (a, b) in ranges {
        if a > covered + 1 {
            break;
        }
        covered = covered.max(b);
    }
    covered >= line_count
}

pub fn is_mutation_source(source: &str) -> bool {
    source == "edit" || source.starts_with("apply_patch_")
}

/// What a caller records (`recordReadSnapshot`'s `meta`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SnapshotMeta {
    pub source: String,
    /// `None` is the whole file.
    pub ranges: Option<Vec<LineRange>>,
    pub replace_existing: bool,
    pub content_hash: Option<String>,
    pub file_line_count: Option<u64>,
    /// The target's identity just before a write, which proves the earlier read still described it.
    pub pre_mutation: Option<FileVersion>,
}

impl SnapshotMeta {
    pub fn new(source: &str) -> Self {
        Self { source: source.to_owned(), ..Self::default() }
    }
}

/// A cached `read` answer.
#[derive(Clone, Debug)]
pub struct CacheHit {
    pub value: String,
    pub meta: Option<SnapshotMeta>,
    pub prefix_hash: String,
}

struct CacheEntry {
    key: String,
    ts: u64,
    expires_at: tokio::time::Instant,
    hit: CacheHit,
    paths: Vec<String>,
    bytes: usize,
}

impl CacheEntry {
    fn is_expired(&self, now_ms: u64, now_mono: tokio::time::Instant) -> bool {
        now_mono >= self.expires_at || now_ms.saturating_sub(self.ts) > CACHE_TTL_MS
    }
}

struct Scope {
    key: String,
    files: Vec<(String, Snapshot)>,
}

/// One unit of persistence, run on the durability lane and never under the state's mutex.
enum Job {
    /// A session's file, read for its first use.
    Load { scope: String, reply: tokio::sync::oneshot::Sender<Option<String>> },
    /// The session's snapshots as they are when the job runs (`persistScopeSync`), with the changes unwritten then.
    Flush { scope: String },
    /// A released session's last content, or its deletion (`releaseReadSnapshotScope`), and the changes it writes.
    Save { scope: String, files: Option<Vec<(String, Snapshot)>>, marks: Vec<u64> },
    /// Forgotten paths leave every persisted file (`deleteReadSnapshotPathEverywhere`).
    SweepBatch { paths: Vec<String>, mark: u64 },
}

/// Where a session's snapshots survive a restart: `read-snapshots/<scope>.json` under the plugin
/// data directory, in Node's format. Calls are blocking; the state makes them only as durability
/// lane jobs. The store also owns Node's 30-day sweep of stale scope files.
pub trait SnapshotPersist: Send + Sync {
    fn load(&self, scope: &str) -> Option<String>;
    /// Every session that has a persisted file.
    fn scopes(&self) -> Vec<String>;
    /// `None` removes the scope's file (an empty scope leaves none behind).
    fn save(&self, scope: &str, json: Option<&str>);
}

/// A store, and the durability lane its calls run on.
#[derive(Clone)]
pub struct Persistence {
    store: Arc<dyn SnapshotPersist>,
    lane: mixdog_rt::DurabilityIo,
}

impl Persistence {
    pub fn new(store: Arc<dyn SnapshotPersist>, lane: mixdog_rt::DurabilityIo) -> Self {
        Self { store, lane }
    }

    async fn run<R: Send + 'static>(&self, work: impl FnOnce(&dyn SnapshotPersist) -> R + Send + 'static) -> Option<R> {
        use mixdog_rt::LaneToken;
        let store = Arc::clone(&self.store);
        let job = self.lane.submit_wait(&tokio_util::sync::CancellationToken::new(), move |_| work(store.as_ref())).await.ok()?;
        job.await.ok()
    }
}

type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

type InvalidationListener = Arc<dyn Fn(&[String]) + Send + Sync>;
type ReleaseListener = Arc<dyn Fn(&str) + Send + Sync>;

fn sep_prefix(path: &str) -> String {
    if path.ends_with(['/', '\\']) { path.to_owned() } else { format!("{path}/") }
}

/// `canonicalCachePath`: the key a path is remembered under. Windows names a file in any case, so the same file under
/// a differently cased spelling is one entry.
pub(super) fn canonical_key(path: &str) -> String {
    if cfg!(windows) { path.to_lowercase() } else { path.to_owned() }
}

fn next_snapshot(identity: FileVersion, meta: &SnapshotMeta, prior: Option<&Snapshot>) -> Snapshot {
    let mutation = is_mutation_source(&meta.source);
    let incoming = meta.ranges.clone().unwrap_or_else(|| vec![LineRange::WHOLE]);
    let fresh_large = identity.size > CACHEABLE_BYTES && !mutation;
    let replace = meta.replace_existing || fresh_large;
    let existing = if replace { None } else { prior };
    let same_file = existing.filter(|e| same_version(&identity, &e.version));
    let undelivered_mutation = same_file.is_some_and(|e| is_mutation_source(&e.source) && e.body_delivered != Some(true));
    let retained: Vec<LineRange> = match same_file {
        Some(e) if !undelivered_mutation => e.ranges.clone(),
        _ => Vec::new(),
    };
    let mut next = Snapshot {
        version: identity,
        ranges: merge_ranges(&[retained, incoming].concat()),
        source: meta.source.clone(),
        body_delivered: None,
        content_hash: meta.content_hash.clone(),
        grep_only: false,
        file_line_count: None,
        extra: serde_json::Map::new(),
    };
    if next.content_hash.is_none() {
        next.content_hash = same_file.and_then(|e| e.content_hash.clone());
    }
    let incoming_is_grep = meta.source == "grep";
    next.grep_only = incoming_is_grep && same_file.is_none_or(|e| e.grep_only);
    let prior_for_delivery = if fresh_large { None } else { prior };
    if let Some(delivered) = resolve_body_delivered(&next, meta, prior_for_delivery, &identity, incoming_is_grep) {
        next.body_delivered = Some(delivered);
    }
    if let Some(count) = meta.file_line_count {
        next.file_line_count = Some(count);
    } else if let Some(count) = same_file.and_then(|e| e.file_line_count) {
        next.file_line_count = Some(count);
    }
    next
}

fn json_escaped_inner(value: &str) -> String {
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
fn may_contain_any_path(text: &str, escaped_paths: &[String]) -> bool {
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

fn sweep_persisted_paths(store: &dyn SnapshotPersist, paths: &[String]) {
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

/// `cachePathsOverlap` after path normalization (`/` separators): equal, or one holds the other.
fn paths_overlap(a: &str, b: &str) -> bool {
    let (a, b) = (canonical_key(a), canonical_key(b));
    let (a, b) = (a.as_str(), b.as_str());
    a == b || a.starts_with(&sep_prefix(b)) || b.starts_with(&sep_prefix(a))
}

/// `resolveBodyDelivered`: whether the session has been given this file's body.
fn resolve_body_delivered(next: &Snapshot, meta: &SnapshotMeta, prior: Option<&Snapshot>, identity: &FileVersion, incoming_is_grep: bool) -> Option<bool> {
    if is_mutation_source(&meta.source) {
        let prior_paged_full = prior.and_then(|p| p.file_line_count.filter(|c| *c > 0).map(|c| covers_all_lines(p, c))).unwrap_or(false);
        let prior_current = match (prior, meta.pre_mutation.as_ref()) {
            (Some(p), Some(pre)) => same_version(pre, &p.version),
            _ => false,
        };
        let prior_ranges_are_reads = prior.is_none_or(|p| !is_mutation_source(&p.source));
        return Some(
            prior_current
                && prior
                    .is_some_and(|p| !p.grep_only && (p.body_delivered == Some(true) || (prior_ranges_are_reads && (covers_full_file(p) || prior_paged_full)))),
        );
    }
    if !incoming_is_grep && covers_full_file(next) {
        return Some(true);
    }
    if prior.is_some_and(|p| p.body_delivered == Some(true) && same_version(identity, &p.version)) {
        return Some(true);
    }
    None
}

// ---- Node's persisted format ----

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

fn files_to_json(files: &[(String, Snapshot)]) -> Option<String> {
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
const MAX_RANGES_PER_ENTRY: usize = 4096;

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

fn files_from_json(text: &str) -> Vec<(String, Snapshot)> {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn version(mtime: f64, size: u64) -> FileVersion {
        FileVersion { mtime_ms: mtime, size, ctime_ms: Some(mtime), ino: Some(7.0), dev: Some(3.0) }
    }

    /// A store that keeps its files in memory.
    #[derive(Default)]
    struct Memory(Mutex<Vec<(String, String)>>);

    impl SnapshotPersist for Memory {
        fn load(&self, scope: &str) -> Option<String> {
            self.0.lock().unwrap().iter().find(|(s, _)| s == scope).map(|(_, j)| j.clone())
        }
        fn scopes(&self) -> Vec<String> {
            self.0.lock().unwrap().iter().map(|(s, _)| s.clone()).collect()
        }
        fn save(&self, scope: &str, json: Option<&str>) {
            let mut files = self.0.lock().unwrap();
            files.retain(|(s, _)| s != scope);
            if let Some(json) = json {
                files.push((scope.to_owned(), json.to_owned()));
            }
        }
    }

    #[test]
    fn ranges_merge_across_adjacent_lines_and_keep_an_open_end() {
        let merged = merge_ranges(&[LineRange { start: 5, end: Some(7) }, LineRange { start: 1, end: Some(4) }, LineRange { start: 10, end: None }]);
        assert_eq!(merged, vec![LineRange { start: 1, end: Some(7) }, LineRange { start: 10, end: None }]);
    }

    #[test]
    fn a_file_is_the_same_version_only_when_all_five_identity_fields_agree() {
        let base = version(5.0, 10);
        assert!(same_version(&base, &base));
        for changed in [
            FileVersion { mtime_ms: 6.0, ..base },
            FileVersion { size: 11, ..base },
            FileVersion { ctime_ms: Some(6.0), ..base },
            FileVersion { ino: Some(8.0), ..base },
            FileVersion { dev: Some(4.0), ..base },
            FileVersion { ctime_ms: None, ..base },
        ] {
            assert!(!same_version(&base, &changed), "{changed:?}");
        }
        // A stamp missing a field (a legacy persisted file) is never the same as anything.
        let legacy = FileVersion { ino: None, ..base };
        assert!(!same_version(&legacy, &legacy));
    }

    /// A file written by an earlier build holds its keys as spelled; loaded, they are canonical like every other key, and
    /// two spellings of one file are one row.
    #[test]
    fn persisted_keys_are_canonical_when_loaded() {
        let text = r#"{"C:/P/A.txt":{"mtimeMs":1,"size":2},"c:/p/a.txt":{"mtimeMs":3,"size":4}}"#;
        let rows = files_from_json(text);
        let want = if cfg!(windows) { 1 } else { 2 };
        assert_eq!(rows.len(), want);
        assert_eq!(rows[0].0, canonical_key(if cfg!(windows) { "c:/p/a.txt" } else { "C:/P/A.txt" }));
    }

    /// A store whose save of a held session signals its arrival and waits for its release.
    #[derive(Default)]
    struct Gated {
        files: Memory,
        gates: Mutex<Vec<(String, Arc<tokio::sync::Notify>, std::sync::mpsc::Receiver<()>)>>,
    }

    impl Gated {
        fn hold(&self, scope: &str) -> (Arc<tokio::sync::Notify>, std::sync::mpsc::Sender<()>) {
            let (arrived, (go, wait)) = (Arc::new(tokio::sync::Notify::new()), std::sync::mpsc::channel());
            self.gates.lock().unwrap().push((scope.to_owned(), arrived.clone(), wait));
            (arrived, go)
        }
    }

    impl SnapshotPersist for Gated {
        fn load(&self, scope: &str) -> Option<String> {
            self.files.load(scope)
        }
        fn scopes(&self) -> Vec<String> {
            self.files.scopes()
        }
        fn save(&self, scope: &str, json: Option<&str>) {
            let gate = {
                let mut gates = self.gates.lock().unwrap();
                gates.iter().position(|(s, _, _)| s == scope).map(|at| gates.remove(at))
            };
            if let Some((_, arrived, wait)) = gate {
                arrived.notify_one();
                let _ = wait.recv();
            }
            self.files.save(scope, json);
        }
    }

    /// `isValidPersistedSnapshotEntry`: an entry shaped otherwise than the store writes it is dropped whole; missing identity fields are not
    /// malformed ones.
    #[test]
    fn a_malformed_persisted_entry_is_dropped_whole() {
        let many = serde_json::to_string(&vec![0; MAX_RANGES_PER_ENTRY + 1]).unwrap();
        let kept = r#"{"mtimeMs":1,"size":2,"contentHash":"AbC1","ranges":[],"rangeHash":null,"grepOnly":false}"#;
        let bare = r#"{"mtimeMs":1,"size":2}"#;
        let dropped = [
            r#"{"mtimeMs":1}"#.to_owned(),
            r#"{"mtimeMs":1,"size":-1}"#.to_owned(),
            r#"{"mtimeMs":1,"size":2,"ctimeMs":null}"#.to_owned(),
            r#"{"mtimeMs":1,"size":2,"ino":"7"}"#.to_owned(),
            r#"{"mtimeMs":1,"size":2,"contentHash":"xyz"}"#.to_owned(),
            r#"{"mtimeMs":1,"size":2,"contentHash":5}"#.to_owned(),
            format!(r#"{{"mtimeMs":1,"size":2,"contentHash":"{}"}}"#, "a".repeat(129)),
            format!(r#"{{"mtimeMs":1,"size":2,"ranges":{many}}}"#),
            format!(r#"{{"mtimeMs":1,"size":2,"rangeHashes":{many}}}"#),
            r#"{"mtimeMs":1,"size":2,"rangeHash":3}"#.to_owned(),
            r#"{"mtimeMs":1,"size":2,"grepOnly":"yes"}"#.to_owned(),
        ];
        let text = |entries: &[&str]| format!("{{{}}}", entries.iter().enumerate().map(|(i, e)| format!("\"/f{i}\":{e}")).collect::<Vec<_>>().join(","));
        assert_eq!(files_from_json(&text(&[kept, bare])).len(), 2);
        for entry in &dropped {
            assert!(files_from_json(&text(&[entry])).is_empty(), "{entry}");
        }
    }

    /// `loadScopeFromDisk`: a row whose path key is empty is dropped, the others stay.
    #[test]
    fn a_persisted_row_with_an_empty_path_is_dropped() {
        let files = files_from_json(r#"{"":{"mtimeMs":1,"size":2},"/a":{"mtimeMs":1,"size":2}}"#);
        assert_eq!(files.iter().map(|(path, _)| path.as_str()).collect::<Vec<_>>(), ["/a"]);
    }

    /// Node: deleting the known keys one by one from `{mtimeMs, x, y, size}` leaves `x` before `y`.
    #[test]
    fn the_unknown_keys_of_a_persisted_entry_stay_in_their_stored_order() {
        let files = files_from_json(r#"{"/a":{"mtimeMs":1,"x":1,"y":2,"size":1}}"#);
        assert_eq!(serde_json::to_string(&files[0].1.extra).unwrap(), r#"{"x":1,"y":2}"#);
    }

    const DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(30);
    /// A state whose flush timer is short enough to wait out.
    fn persistent(store: Arc<dyn SnapshotPersist>) -> ReadState {
        let lane = mixdog_rt::testing::tokens().durability_io;
        ReadState::build(Some(Persistence::new(store, lane)), Arc::new(now_ms), DEBOUNCE)
    }
    #[test]
    fn a_full_read_then_a_partial_one_still_covers_the_file_and_a_mutation_inherits_delivery() {
        let state = ReadState::default();
        let v = version(1.0, 10);
        state.record(Some("s"), "/a", Some(v), SnapshotMeta::new("read"));
        state.record(Some("s"), "/a", Some(v), SnapshotMeta { ranges: Some(vec![LineRange { start: 2, end: Some(2) }]), ..SnapshotMeta::new("read") });
        let snap = state.snapshot(Some("s"), "/a").unwrap();
        assert!(covers_full_file(&snap));
        let after = version(2.0, 11);
        state.record(Some("s"), "/a", Some(after), SnapshotMeta { replace_existing: true, pre_mutation: Some(v), ..SnapshotMeta::new("edit") });
        assert_eq!(state.snapshot(Some("s"), "/a").unwrap().body_delivered, Some(true));
        assert!(state.snapshot(None, "/a").is_none());
        assert!(state.snapshot(Some("other"), "/a").is_none());
    }
    /// Node's `canonicalCachePath` lowercases the key on Windows: one file under two spellings is one snapshot.
    #[test]
    fn a_snapshot_is_found_under_any_case_of_its_path_exactly_on_windows() {
        let state = ReadState::default();
        state.record(Some("s"), "C:/P/A.txt", Some(version(1.0, 10)), SnapshotMeta::new("read"));
        assert_eq!(state.snapshot(Some("s"), "c:/p/a.txt").is_some(), cfg!(windows));
        assert!(state.snapshot(Some("s"), "C:/P/A.txt").is_some());
    }
    #[test]
    fn a_mutation_of_an_unread_or_changed_file_delivers_no_body() {
        let state = ReadState::default();
        let v = version(1.0, 10);
        state.record(Some("s"), "/a", Some(version(2.0, 11)), SnapshotMeta { replace_existing: true, pre_mutation: Some(v), ..SnapshotMeta::new("edit") });
        assert_eq!(state.snapshot(Some("s"), "/a").unwrap().body_delivered, Some(false));
        state.record(Some("s"), "/b", Some(v), SnapshotMeta::new("read"));
        // The file changed under the session before the edit: the earlier read proves nothing.
        state.record(
            Some("s"),
            "/b",
            Some(version(9.0, 12)),
            SnapshotMeta { replace_existing: true, pre_mutation: Some(version(8.0, 10)), ..SnapshotMeta::new("edit") },
        );
        assert_eq!(state.snapshot(Some("s"), "/b").unwrap().body_delivered, Some(false));
    }
    #[test]
    fn a_new_cached_answer_drops_the_expired_ones_it_would_sit_beside() {
        let now = Arc::new(std::sync::atomic::AtomicU64::new(1_000));
        let clock = Arc::clone(&now);
        let state = ReadState::with_clock(None, Arc::new(move || clock.load(std::sync::atomic::Ordering::SeqCst)));
        state.cache_set("old", "0123456789".to_owned(), &["/d/a"], None, String::new());
        now.store(1_000 + 30_001, std::sync::atomic::Ordering::SeqCst);
        state.cache_set("new", "abc".to_owned(), &["/d/b"], None, String::new());
        let inner = state.shared.lock();
        assert_eq!((inner.cache.len(), inner.cache_bytes), (1, 3));
    }
    #[test]
    fn cached_answers_expire_after_30_seconds_and_die_with_their_path() {
        let now = Arc::new(std::sync::atomic::AtomicU64::new(1_000));
        let clock = Arc::clone(&now);
        let state = ReadState::with_clock(None, Arc::new(move || clock.load(std::sync::atomic::Ordering::SeqCst)));
        state.cache_set("k", "body".to_owned(), &["/d/a"], None, String::new());
        state.cache_set("j", "other".to_owned(), &["/d/b"], None, String::new());
        assert!(state.cache_get("k").is_some());
        state.invalidate(&["/d/a"]);
        assert!(state.cache_get("k").is_none());
        assert!(state.cache_get("j").is_some());
        now.store(1_000 + 30_001, std::sync::atomic::Ordering::SeqCst);
        assert!(state.cache_get("j").is_none());
    }
    #[test]
    fn snapshots_round_trip_through_node_s_file_format() {
        let state = ReadState::default();
        state.record(Some("s"), "/a", Some(version(1.5, 10)), SnapshotMeta { content_hash: Some("ab".to_owned()), ..SnapshotMeta::new("read") });
        let files = state.shared.lock().scopes[0].files.clone();
        let text = files_to_json(&files).unwrap();
        assert!(text.contains(INFINITY_SENTINEL));
        assert_eq!(files_from_json(&text), files);
    }
    /// 33 sessions, the first one touched earliest: it is released when the 33rd arrives.
    fn fill_past_the_scope_cap(state: &ReadState) {
        state.record(Some("s0"), "/x", Some(version(1.0, 1)), SnapshotMeta::new("read"));
        for i in 1..=SCOPES_IN_MEMORY {
            state.record(Some(&format!("s{i}")), "/y", Some(version(1.0, 1)), SnapshotMeta::new("read"));
        }
    }
    #[tokio::test(start_paused = true)]
    async fn a_released_session_keeps_what_its_release_saved_when_its_flush_timer_would_have_fired() {
        let store = Arc::new(Memory::default());
        let state = persistent(store.clone());
        fill_past_the_scope_cap(&state);
        // s0's debounce timer would fire during this wait; the release cancelled it.
        mixdog_rt::time::sleep(DEBOUNCE * 4).await;
        state.settle().await;
        assert!(state.shared.lock().timers.iter().all(|(s, _)| s != "s0"), "the release cancelled the flush timer");
        let saved = store.load("s0").expect("the released session's file survives its cancelled flush");
        assert!(saved.contains("\"/x\""));
    }
    #[tokio::test]
    async fn a_released_session_loads_back_what_it_saved_in_the_order_it_was_asked() {
        let store = Arc::new(Memory::default());
        let state = persistent(store.clone());
        fill_past_the_scope_cap(&state);
        state.ensure_scope("s0").await;
        assert!(state.snapshot(Some("s0"), "/x").is_some());
    }
    #[tokio::test(start_paused = true)]
    async fn a_deleted_session_loses_its_file_and_its_pending_flush() {
        let store = Arc::new(Memory::default());
        let state = persistent(store.clone());
        state.record(Some("gone"), "/x", Some(version(1.0, 1)), SnapshotMeta::new("read"));
        state.forget_session("gone");
        mixdog_rt::time::sleep(DEBOUNCE * 4).await;
        state.settle().await;
        assert!(store.load("gone").is_none());
        assert!(state.snapshot(Some("gone"), "/x").is_none());
    }
    /// `session-close.mjs:releaseSessionReadCaches`: a closing session's snapshots leave memory
    /// and their last content is saved, where a deleted session's file goes.
    #[tokio::test(start_paused = true)]
    async fn a_closed_session_leaves_memory_but_keeps_its_file() {
        let store = Arc::new(Memory::default());
        let state = persistent(store.clone());
        state.record(Some("closed"), "/x", Some(version(1.0, 1)), SnapshotMeta::new("read"));
        state.release_session("closed");
        mixdog_rt::time::sleep(DEBOUNCE * 4).await;
        state.settle().await;
        assert!(state.shared.lock().scopes.iter().all(|s| s.key != "closed"), "gone from memory");
        assert!(store.load("closed").unwrap().contains("\"/x\""), "its file is what a resume reads");
    }
    #[tokio::test]
    async fn the_exit_drain_writes_every_session_that_is_still_waiting() {
        let store = Arc::new(Memory::default());
        let state = persistent(store.clone());
        state.record(Some("a"), "/x", Some(version(1.0, 1)), SnapshotMeta::new("read"));
        assert!(store.load("a").is_none(), "not before the debounce");
        state.flush_all().await;
        assert!(store.load("a").unwrap().contains("\"/x\""));
    }
    const HELD: std::time::Duration = std::time::Duration::from_secs(10);
    /// The replay's barrier on the snapshots: a change made before it holds it until written, a change made after it, held at
    /// the store, does not.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_barrier_waits_for_the_changes_before_it_and_not_the_later_ones() {
        use futures::FutureExt;
        let store = Arc::new(Gated::default());
        let state = persistent(store.clone());
        let (before_arrived, before_go) = store.hold("before");
        let (after_arrived, after_go) = store.hold("after");
        state.record(Some("before"), "/x", Some(version(1.0, 1)), SnapshotMeta::new("read"));
        let mark = state.marks().accepted();
        state.flush_pending();
        tokio::time::timeout(HELD, before_arrived.notified()).await.expect("the earlier session's write did not start within 10 s");
        let mut settled = Box::pin(state.marks().reached(mark));
        assert!(settled.as_mut().now_or_never().is_none(), "the change from before the barrier is still unwritten");

        state.record(Some("after"), "/y", Some(version(1.0, 1)), SnapshotMeta::new("read"));
        state.flush_pending();
        before_go.send(()).expect("the write waits");
        tokio::time::timeout(HELD, after_arrived.notified()).await.expect("the later session's write did not start within 10 s");
        let answer = tokio::time::timeout(HELD, settled).await.expect("the barrier did not answer within 10 s although the earlier change was written");
        assert_eq!(answer, Ok(()));
        assert_eq!(state.marks().committed(), mark, "the later change was still unwritten when the barrier answered");
        after_go.send(()).expect("the write waits");
        state.settle().await;
    }
    /// A store whose every call asks the state a question: if the state made the call while
    /// holding its mutex, the question would never be answered.
    struct Asking {
        state: std::sync::OnceLock<Arc<ReadState>>,
        files: Mutex<Vec<(String, String)>>,
        asked: std::sync::atomic::AtomicUsize,
    }
    impl Asking {
        fn ask(&self) {
            let state = self.state.get().expect("set before use");
            let _ = state.snapshot(Some("probe"), "/p");
            self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }
    impl SnapshotPersist for Asking {
        fn load(&self, scope: &str) -> Option<String> {
            self.ask();
            self.files.lock().unwrap().iter().find(|(s, _)| s == scope).map(|(_, j)| j.clone())
        }
        fn scopes(&self) -> Vec<String> {
            self.ask();
            self.files.lock().unwrap().iter().map(|(s, _)| s.clone()).collect()
        }
        fn save(&self, scope: &str, json: Option<&str>) {
            self.ask();
            let mut files = self.files.lock().unwrap();
            files.retain(|(s, _)| s != scope);
            if let Some(json) = json {
                files.push((scope.to_owned(), json.to_owned()));
            }
        }
    }
    /// The one thread of a current-thread runtime would hang if a store call ran under the mutex.
    #[tokio::test]
    async fn persistence_runs_outside_the_state_mutex() {
        let store = Arc::new(Asking { state: std::sync::OnceLock::new(), files: Mutex::new(Vec::new()), asked: std::sync::atomic::AtomicUsize::new(0) });
        let state = Arc::new(persistent(store.clone()));
        store.state.set(Arc::clone(&state)).ok();
        fill_past_the_scope_cap(&state);
        state.ensure_scope("s0").await;
        state.forget_path("/x");
        state.forget_session("s1");
        state.flush_all().await;
        assert!(store.asked.load(std::sync::atomic::Ordering::SeqCst) >= 4);
    }
    #[tokio::test]
    async fn forgetting_a_path_rewrites_every_persisted_session_file_and_removes_an_emptied_one() {
        let one = ReadState::default();
        one.record(Some("a"), "/x", Some(version(1.0, 1)), SnapshotMeta::new("read"));
        one.record(Some("a"), "/y", Some(version(1.0, 1)), SnapshotMeta::new("read"));
        one.record(Some("b"), "/x", Some(version(1.0, 1)), SnapshotMeta::new("read"));
        let files: Vec<(String, String)> = one.shared.lock().scopes.iter().map(|s| (s.key.clone(), files_to_json(&s.files).unwrap())).collect();
        let disk = Arc::new(Memory(Mutex::new(files)));
        // A fresh process: nothing in memory, both sessions on disk.
        let state = persistent(disk.clone());
        state.forget_path("/x");
        state.settle().await;
        let left = disk.0.lock().unwrap().clone();
        assert_eq!(left.len(), 1, "session b had only /x and its file is gone");
        assert_eq!(left[0].0, "a");
        assert!(!left[0].1.contains("\"/x\"") && left[0].1.contains("\"/y\""));
    }
    /// Node: `delete obj["/a"]` on `{"/a":…,"/b":…,"/c":…}` leaves `/b` before `/c`.
    #[tokio::test]
    async fn forgetting_a_path_keeps_the_survivors_in_their_persisted_order() {
        let stored = r#"{"/a":{"mtimeMs":1,"size":1},"/b":{"mtimeMs":2,"size":2},"/c":{"mtimeMs":3,"size":3}}"#;
        let disk = Arc::new(Memory(Mutex::new(vec![("a".to_owned(), stored.to_owned())])));
        let state = persistent(disk.clone());
        state.forget_path("/a");
        state.settle().await;
        let left = disk.0.lock().unwrap().clone();
        assert_eq!(left, [("a".to_owned(), r#"{"/b":{"mtimeMs":2,"size":2},"/c":{"mtimeMs":3,"size":3}}"#.to_owned())]);
    }

    struct CountingPersist {
        files: Mutex<Vec<(String, String)>>,
        scopes_calls: std::sync::atomic::AtomicUsize,
        saved_scopes: Mutex<Vec<String>>,
    }

    impl SnapshotPersist for CountingPersist {
        fn load(&self, scope: &str) -> Option<String> {
            self.files.lock().unwrap().iter().find(|(s, _)| s == scope).map(|(_, j)| j.clone())
        }
        fn scopes(&self) -> Vec<String> {
            self.scopes_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.files.lock().unwrap().iter().map(|(s, _)| s.clone()).collect()
        }
        fn save(&self, scope: &str, json: Option<&str>) {
            self.saved_scopes.lock().unwrap().push(scope.to_owned());
            let mut files = self.files.lock().unwrap();
            files.retain(|(s, _)| s != scope);
            if let Some(json) = json {
                files.push((scope.to_owned(), json.to_owned()));
            }
        }
    }

    #[tokio::test]
    async fn batched_sweep_skips_untouched_persisted_files_without_rewriting() {
        let untouched = r#"{"/keep/one.rs":{"mtimeMs":1,"size":10}}"#.to_owned();
        let partial = r#"{"/del/a.rs":{"mtimeMs":1,"size":10},"/keep/two.rs":{"mtimeMs":2,"size":20}}"#.to_owned();
        let emptied = r#"{"/del/b.rs":{"mtimeMs":1,"size":10}}"#.to_owned();
        let store = Arc::new(CountingPersist {
            files: Mutex::new(vec![("untouched".to_owned(), untouched.clone()), ("partial".to_owned(), partial), ("emptied".to_owned(), emptied)]),
            scopes_calls: std::sync::atomic::AtomicUsize::new(0),
            saved_scopes: Mutex::new(Vec::new()),
        });
        let state = persistent(store.clone());
        state.forget_paths(&["/del/a.rs", "/del/b.rs"]);
        state.settle().await;

        assert_eq!(store.scopes_calls.load(std::sync::atomic::Ordering::SeqCst), 1, "batched forget_paths must scan persisted scopes once");
        let saved = store.saved_scopes.lock().unwrap().clone();
        assert!(!saved.iter().any(|s| s == "untouched"), "untouched persisted session must not be rewritten: {saved:?}");
        assert!(saved.iter().any(|s| s == "partial") && saved.iter().any(|s| s == "emptied"), "{saved:?}");
        let files = store.files.lock().unwrap().clone();
        assert_eq!(files.len(), 2);
        assert_eq!(files.iter().find(|(s, _)| s == "untouched").map(|(_, j)| j.as_str()), Some(untouched.as_str()));
        assert_eq!(files.iter().find(|(s, _)| s == "partial").map(|(_, j)| j.as_str()), Some(r#"{"/keep/two.rs":{"mtimeMs":2,"size":20}}"#));
        assert!(files.iter().all(|(s, _)| s != "emptied"));
    }

    #[tokio::test]
    async fn sweep_does_not_skip_persisted_files_with_unicode_case_folding_characters() {
        // Kelvin sign (U+212A) folds to ASCII 'k' under `to_lowercase()` on Windows.
        let persisted = "{\"/dir/\u{212a}ey.txt\":{\"mtimeMs\":1,\"size\":10}}".to_owned();
        let escaped = vec![json_escaped_inner("/dir/key.txt")];
        assert!(may_contain_any_path(&persisted, &escaped), "non-ASCII persisted content must take the conservative full JSON-parse path");
        let store = Arc::new(CountingPersist {
            files: Mutex::new(vec![("kelvin".to_owned(), persisted.clone())]),
            scopes_calls: std::sync::atomic::AtomicUsize::new(0),
            saved_scopes: Mutex::new(Vec::new()),
        });
        let state = persistent(store.clone());
        state.forget_paths(&["/dir/key.txt"]);
        state.settle().await;
        let files = store.files.lock().unwrap().clone();
        if cfg!(windows) {
            assert!(files.is_empty(), "Windows sweep must fold U+212A to 'k' and remove the entry: {files:?}");
        } else {
            assert_eq!(files.len(), 1, "Unix paths remain distinct bytes");
        }
    }
}

/// libuv's `mtimeMs`: seconds times 1000 plus the nanoseconds over 1e6.
fn epoch_ms(t: std::time::SystemTime) -> f64 {
    match t.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_secs() as f64 * 1e3 + f64::from(d.subsec_nanos()) / 1e6,
        Err(e) => -(e.duration().as_secs() as f64 * 1e3 + f64::from(e.duration().subsec_nanos()) / 1e6),
    }
}
impl FileVersion {
    pub fn of(stat: &mixdog_core_api::domain::fs::FileStat) -> Option<Self> {
        Some(Self {
            mtime_ms: epoch_ms(stat.modified?),
            size: stat.len,
            ctime_ms: stat.ctime.map(epoch_ms),
            ino: Some(stat.inode as f64),
            dev: Some(stat.device as f64),
        })
    }
}
#[derive(Default)]
struct Inner {
    cache: Vec<CacheEntry>,
    cache_bytes: usize,
    cache_expiry_armed: bool,
    cache_expiry_deadline: Option<tokio::time::Instant>,
    scopes: Vec<Scope>,
    hydrated: Vec<String>,
    /// Sessions with a flush timer pending, each with its generation: releasing a session cancels
    /// its timer (`persistPending`), and a timer that finds a newer generation does nothing.
    timers: Vec<(String, u64)>,
    next_timer: u64,
    /// Persistence work in the order it was asked for, run one at a time on the durability lane.
    outbox: std::collections::VecDeque<Job>,
    draining: bool,
    /// Per session, the numbers ([`Shared::marks`]) of its changes no write has taken yet: the next flush or save of the
    /// session takes them all.
    unwritten: Vec<(String, Vec<u64>)>,
}
impl Inner {
    fn take_unwritten(&mut self, scope: &str) -> Vec<u64> {
        match self.unwritten.iter().position(|(s, _)| s == scope) {
            Some(at) => self.unwritten.swap_remove(at).1,
            None => Vec::new(),
        }
    }
}
struct Shared {
    inner: Mutex<Inner>,
    clock: Clock,
    persist: Option<Persistence>,
    /// How long a change waits before its session is written.
    debounce: std::time::Duration,
    /// Signalled when the outbox has been emptied.
    idle: tokio::sync::Notify,
    /// `registerCacheInvalidationListener`: told the paths of every invalidation.
    watchers: Mutex<Vec<InvalidationListener>>,
    /// `registerSessionPurgeHook`: told the id of every session that is closed or deleted.
    releases: Mutex<Vec<ReleaseListener>>,
    /// Every change owed to the store (a session's change, a release, a path sweep) numbered as it is made, reported once
    /// the write that carries it ran.
    marks: mixdog_rt::WriteMarks,
    cache_expiry_wake: Arc<tokio::sync::Notify>,
}
impl Drop for Shared {
    fn drop(&mut self) {
        self.cache_expiry_wake.notify_one();
    }
}
pub struct ReadState {
    shared: Arc<Shared>,
    views: super::view::ViewStore,
}
impl Default for ReadState {
    fn default() -> Self {
        Self::new(None)
    }
}
fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}
impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Queues persistence work and makes sure one drain task is running. With no store the work
    /// is dropped (a load answers nothing).
    fn enqueue(self: &Arc<Self>, inner: &mut Inner, job: Job) {
        if self.persist.is_none() {
            match job {
                Job::Load { reply, .. } => {
                    let _ = reply.send(None);
                }
                Job::Save { marks, .. } => marks.into_iter().for_each(|mark| self.marks.withdrawn(mark)),
                Job::SweepBatch { mark, .. } => self.marks.withdrawn(mark),
                Job::Flush { .. } => {}
            }
            return;
        }
        inner.outbox.push_back(job);
        self.kick(inner);
    }

    fn kick(self: &Arc<Self>, inner: &mut Inner) {
        if inner.draining || inner.outbox.is_empty() {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else { return };
        inner.draining = true;
        let shared = Arc::clone(self);
        handle.spawn(async move { shared.drain().await });
    }

    /// Runs the outbox front to back, one job at a time, the lock held only to take a job.
    async fn drain(self: Arc<Self>) {
        let Some(persist) = self.persist.clone() else { return };
        loop {
            let job = {
                let mut inner = self.lock();
                match inner.outbox.pop_front() {
                    Some(job) => job,
                    None => {
                        inner.draining = false;
                        drop(inner);
                        self.idle.notify_waiters();
                        return;
                    }
                }
            };
            match job {
                Job::Load { scope, reply } => {
                    let text = persist.run(move |store| store.load(&scope)).await.flatten();
                    let _ = reply.send(text);
                }
                Job::Flush { scope } => {
                    let (files, marks) = {
                        let mut inner = self.lock();
                        let files = inner.scopes.iter().find(|s| s.key == scope).map(|s| s.files.clone());
                        (files, inner.take_unwritten(&scope))
                    };
                    // A session released since the flush was asked for has its own save queued, with its changes.
                    match files {
                        Some(files) => {
                            let ran = persist
                                .run(move |store| {
                                    let json = files_to_json(&files);
                                    store.save(&scope, json.as_deref())
                                })
                                .await;
                            self.report(&marks, ran);
                        }
                        None => marks.into_iter().for_each(|mark| self.marks.withdrawn(mark)),
                    }
                }
                Job::Save { scope, files, marks } => {
                    let ran = persist
                        .run(move |store| {
                            let json = files.as_deref().and_then(files_to_json);
                            store.save(&scope, json.as_deref())
                        })
                        .await;
                    self.report(&marks, ran);
                }
                Job::SweepBatch { paths, mark } => {
                    let ran = persist.run(move |store| sweep_persisted_paths(store, &paths)).await;
                    self.report(&[mark], ran);
                }
            }
        }
    }

    /// The write carrying `marks` ran (`Some`), or its lane did not run it.
    fn report(&self, marks: &[u64], ran: Option<()>) {
        for &mark in marks {
            match ran {
                Some(()) => self.marks.written(mark),
                None => self.marks.failed(mark, "the durability lane did not run the write"),
            }
        }
    }

    /// `releaseReadSnapshotScope`: the session's flush is cancelled, it leaves memory, and its last
    /// content (or, for a deleted session, nothing) is queued to be written.
    fn release(self: &Arc<Self>, inner: &mut Inner, released: Scope, delete: bool) {
        let key = released.key;
        inner.timers.retain(|(s, _)| *s != key);
        inner.outbox.retain(|job| !matches!(job, Job::Flush { scope } if *scope == key));
        inner.hydrated.retain(|k| *k != key);
        let files = (!delete).then_some(released.files);
        let mut marks = inner.take_unwritten(&key);
        marks.push(self.marks.accept());
        self.enqueue(inner, Job::Save { scope: key, files, marks });
    }

    /// Scope access order: the used scope moves to the end; past 32 the oldest is released.
    fn touch<'a>(self: &Arc<Self>, inner: &'a mut Inner, scope: &str) -> &'a mut Scope {
        match inner.scopes.iter().position(|s| s.key == scope) {
            Some(at) => {
                let s = inner.scopes.remove(at);
                inner.scopes.push(s);
            }
            None => {
                inner.hydrated.push(scope.to_owned());
                inner.scopes.push(Scope { key: scope.to_owned(), files: Vec::new() });
                self.prune(inner, scope);
            }
        }
        inner.scopes.last_mut().expect("just pushed")
    }

    fn prune(self: &Arc<Self>, inner: &mut Inner, protected: &str) {
        while inner.scopes.len() > SCOPES_IN_MEMORY {
            let Some(at) = inner.scopes.iter().position(|s| s.key != protected) else { break };
            let released = inner.scopes.remove(at);
            self.release(inner, released, false);
        }
    }

    /// `scheduleScopePersist`: one flush per session, 500 ms after the first change.
    fn schedule_persist(self: &Arc<Self>, scope: &str) {
        if self.persist.is_none() {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else { return };
        let generation = {
            let mut inner = self.lock();
            let mark = self.marks.accept();
            match inner.unwritten.iter_mut().find(|(s, _)| s == scope) {
                Some((_, marks)) => marks.push(mark),
                None => inner.unwritten.push((scope.to_owned(), vec![mark])),
            }
            if inner.timers.iter().any(|(s, _)| s == scope) {
                return;
            }
            inner.next_timer += 1;
            let generation = inner.next_timer;
            inner.timers.push((scope.to_owned(), generation));
            generation
        };
        let (shared, scope) = (Arc::clone(self), scope.to_owned());
        handle.spawn(async move {
            mixdog_rt::time::sleep(shared.debounce).await;
            let mut inner = shared.lock();
            // Only the timer that is still the session's own fires; a release cancelled the rest.
            if inner.timers.iter().any(|(s, g)| *s == scope && *g == generation) {
                inner.timers.retain(|(s, _)| *s != scope);
                shared.enqueue(&mut inner, Job::Flush { scope });
            }
        });
    }

    fn arm_cache_expiry(self: &Arc<Self>, inner: &mut Inner) {
        let Some(earliest) = inner.cache.iter().map(|e| e.expires_at).min() else {
            return;
        };
        if inner.cache_expiry_armed {
            if inner.cache_expiry_deadline.is_none_or(|armed| earliest < armed) {
                inner.cache_expiry_deadline = Some(earliest);
                self.cache_expiry_wake.notify_one();
            }
            return;
        }
        let handle = if self.persist.is_some() {
            None
        } else {
            let Ok(handle) = tokio::runtime::Handle::try_current() else { return };
            Some(handle)
        };
        inner.cache_expiry_armed = true;
        inner.cache_expiry_deadline = Some(earliest);
        let weak = Arc::downgrade(self);
        let wake = Arc::clone(&self.cache_expiry_wake);
        let task = async move {
            loop {
                let Some(shared) = weak.upgrade() else { return };
                let now_ms = (shared.clock)();
                let now_mono = tokio::time::Instant::now();
                let target = {
                    let mut inner = shared.lock();
                    inner.cache.retain(|e| !e.is_expired(now_ms, now_mono));
                    inner.cache_bytes = inner.cache.iter().map(|e| e.bytes).sum();
                    match inner.cache.iter().map(|e| e.expires_at).min() {
                        None => {
                            inner.cache.shrink_to_fit();
                            inner.cache_expiry_armed = false;
                            inner.cache_expiry_deadline = None;
                            None
                        }
                        Some(next) => {
                            inner.cache_expiry_deadline = Some(next);
                            Some(next)
                        }
                    }
                };
                drop(shared);
                let Some(target) = target else { return };
                tokio::select! {
                    () = mixdog_rt::time::sleep_until(target) => {}
                    () = wake.notified() => {}
                }
            }
        };
        match handle {
            Some(handle) => {
                handle.spawn(task);
            }
            None => {
                mixdog_rt::spawn("fs.read-cache-expiry", mixdog_rt::TaskClass::Work, task);
            }
        }
    }
}
impl ReadState {
    pub fn new(persist: Option<Persistence>) -> Self {
        Self::with_clock(persist, Arc::new(now_ms))
    }

    /// A state on a given clock (milliseconds), so a cache lifetime can be tested.
    pub fn with_clock(persist: Option<Persistence>, clock: Clock) -> Self {
        Self::build(persist, clock, std::time::Duration::from_millis(PERSIST_DEBOUNCE_MS))
    }

    fn build(persist: Option<Persistence>, clock: Clock, debounce: std::time::Duration) -> Self {
        let marks = mixdog_rt::WriteMarks::new("the read-state snapshots");
        Self {
            shared: Arc::new(Shared {
                inner: Mutex::new(Inner::default()),
                clock,
                persist,
                debounce,
                idle: tokio::sync::Notify::new(),
                watchers: Mutex::new(Vec::new()),
                releases: Mutex::new(Vec::new()),
                marks,
                cache_expiry_wake: Arc::new(tokio::sync::Notify::new()),
            }),
            views: super::view::ViewStore::default(),
        }
    }

    /// The sessions' line views, which `read` issues and `edit` takes line numbers from.
    pub(crate) fn views(&self) -> &super::view::ViewStore {
        &self.views
    }

    /// A result answering a call of model response `response` reached session `scope` cut short, as an offload preview:
    /// the rows that response's results showed are not rows `edit` takes line numbers from.
    pub fn withhold_results(&self, scope: &str, response: u64, calls: &[String]) {
        self.views.withhold(scope, response, calls);
    }

    /// The line-edit setting: on, `read` and `edit` results name their view and `edit` takes line ranges of one.
    pub fn set_line_edits(&self, on: bool) {
        self.views.set_enabled(on);
    }

    /// The changes' numbers: a barrier takes `accepted()` when it arrives, calls [`Self::flush_pending`], and waits for
    /// `reached` of it.
    pub fn marks(&self) -> &mixdog_rt::WriteMarks {
        &self.shared.marks
    }

    /// `registerCacheInvalidationListener(fn)`: `fn` runs with the paths of every `invalidate` (an edit, a patch, a
    /// tidy write, a rejected cached read), after the cached answers are dropped.
    pub fn on_invalidated(&self, listener: InvalidationListener) {
        self.shared.watchers.lock().unwrap_or_else(|e| e.into_inner()).push(listener);
    }

    /// Brings a session's persisted snapshots into memory on its first use (`readFilesForScope`'s
    /// lazy hydration), through the same ordered queue as every write.
    pub async fn ensure_scope(&self, scope: &str) {
        if self.shared.persist.is_none() {
            return;
        }
        let reply = {
            let mut inner = self.shared.lock();
            if inner.hydrated.iter().any(|s| s == scope) {
                return;
            }
            let (tx, rx) = tokio::sync::oneshot::channel();
            self.shared.enqueue(&mut inner, Job::Load { scope: scope.to_owned(), reply: tx });
            rx
        };
        let loaded = reply.await.ok().flatten();
        let mut inner = self.shared.lock();
        if inner.hydrated.iter().any(|s| s == scope) {
            return;
        }
        inner.hydrated.push(scope.to_owned());
        if inner.scopes.iter().all(|s| s.key != scope) {
            let files = loaded.map(|text| files_from_json(&text)).unwrap_or_default();
            inner.scopes.push(Scope { key: scope.to_owned(), files });
            self.shared.prune(&mut inner, scope);
        }
    }

    /// Waits until every queued persistence job has run.
    pub async fn settle(&self) {
        loop {
            let notified = self.shared.idle.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let mut inner = self.shared.lock();
                if inner.outbox.is_empty() && !inner.draining {
                    return;
                }
                self.shared.kick(&mut inner);
            }
            notified.await;
        }
    }

    /// Every session waiting on its flush timer is queued to be written now.
    pub fn flush_pending(&self) {
        let mut inner = self.shared.lock();
        let pending: Vec<String> = inner.timers.drain(..).map(|(s, _)| s).collect();
        for scope in pending {
            self.shared.enqueue(&mut inner, Job::Flush { scope });
        }
    }

    /// The exit drain (`flushAllScopesSync`): every pending flush runs now, and the queue is emptied.
    pub async fn flush_all(&self) {
        self.flush_pending();
        self.settle().await;
    }

    /// `getReadSnapshot`.
    pub fn snapshot(&self, scope: Option<&str>, path: &str) -> Option<Snapshot> {
        let scope = scope?;
        let path = canonical_key(path);
        let mut inner = self.shared.lock();
        let s = self.shared.touch(&mut inner, scope);
        s.files.iter().find(|(p, _)| *p == path).map(|(_, snap)| snap.clone())
    }

    /// `recordReadSnapshot`.
    pub fn record(&self, scope: Option<&str>, path: &str, version: Option<FileVersion>, meta: SnapshotMeta) {
        let Some(scope) = scope else { return };
        let Some(identity) = version else { return };
        let path = canonical_key(path);
        let path = path.as_str();
        {
            let mut inner = self.shared.lock();
            let files = &mut self.shared.touch(&mut inner, scope).files;
            let prior = files.iter().find(|(p, _)| p == path).map(|(_, s)| s.clone());
            let next = next_snapshot(identity, &meta, prior.as_ref());
            // The session keeps its newest file last; past the cap the oldest goes.
            files.retain(|(p, _)| p != path);
            files.push((path.to_owned(), next));
            while files.len() > FILES_PER_SCOPE {
                files.remove(0);
            }
        }
        self.shared.schedule_persist(scope);
    }

    /// `releaseReadSnapshotScope(scope, { deletePersisted: true })`: a deleted session forgets its
    /// snapshots, in memory and in the store (the `read_cache` purge hook).
    pub fn forget_session(&self, scope: &str) {
        self.views.forget_scope(scope);
        self.forget_snapshots(scope);
        self.notify_released(scope);
    }

    /// `registerSessionPurgeHook` / `releaseSessionReadCaches`: `listener` runs with the id of every session that is deleted
    /// ([`forget_session`](Self::forget_session)) or closed ([`release_session`](Self::release_session)), the two points at which Node
    /// drops everything a session cached (`clearReadDedupSession` beside `releaseReadSnapshotScope`).
    pub fn on_released(&self, listener: Arc<dyn Fn(&str) + Send + Sync>) {
        self.shared.releases.lock().unwrap_or_else(|e| e.into_inner()).push(listener);
    }

    fn notify_released(&self, scope: &str) {
        let listeners: Vec<_> = self.shared.releases.lock().unwrap_or_else(|e| e.into_inner()).clone();
        for listener in listeners {
            listener(scope);
        }
    }

    /// `releaseReadSnapshotScope(scope, { deletePersisted: true, persist: false })`: the snapshots of a session whose context was
    /// compacted away leave memory and the store (`resetReadStateAfterCompaction`). The session itself goes on.
    pub fn forget_snapshots(&self, scope: &str) {
        let mut inner = self.shared.lock();
        match inner.scopes.iter().position(|s| s.key == scope) {
            Some(at) => {
                let released = inner.scopes.remove(at);
                self.shared.release(&mut inner, released, true);
            }
            None => {
                inner.timers.retain(|(s, _)| s != scope);
                inner.outbox.retain(|job| !matches!(job, Job::Flush { scope: s } if s == scope));
                inner.hydrated.retain(|k| k != scope);
                let mut marks = inner.take_unwritten(scope);
                marks.push(self.shared.marks.accept());
                self.shared.enqueue(&mut inner, Job::Save { scope: scope.to_owned(), files: None, marks });
            }
        }
    }

    /// `releaseReadSnapshotScope(scope)` of a closing session (`session-close.mjs:releaseSessionReadCaches`):
    /// its snapshots leave memory and their last content is written, so a resumed session reads
    /// them back. (`forget_session` is the deleted session's: the stored copy goes too.) Its line views stay, for the
    /// session's next turn: the store's own budget bounds them.
    pub fn release_session(&self, scope: &str) {
        {
            let mut inner = self.shared.lock();
            match inner.scopes.iter().position(|s| s.key == scope) {
                Some(at) => {
                    let released = inner.scopes.remove(at);
                    self.shared.release(&mut inner, released, false);
                }
                None => {
                    inner.timers.retain(|(s, _)| s != scope);
                    inner.outbox.retain(|job| !matches!(job, Job::Flush { scope: s } if s == scope));
                    inner.hydrated.retain(|k| k != scope);
                    // A session out of memory was saved when it left, with its changes.
                    for mark in inner.take_unwritten(scope) {
                        self.shared.marks.withdrawn(mark);
                    }
                }
            }
        }
        self.notify_released(scope);
    }

    /// `clearReadSnapshotForPath`: the path's cached answers and every session's snapshot of it,
    /// in memory and in every persisted file.
    pub fn forget_path(&self, path: &str) {
        self.forget_paths(&[path]);
    }

    /// Batched [`forget_path`](Self::forget_path): invalidates all `paths` and queues one sweep
    /// across persisted session files.
    pub fn forget_paths(&self, paths: &[&str]) {
        if paths.is_empty() {
            return;
        }
        self.invalidate(paths);
        self.sweep_paths(paths);
    }

    /// `forget_paths` for a caller that already invalidated the paths (and so signalled them).
    pub(super) fn sweep_paths(&self, paths: &[&str]) {
        if paths.is_empty() {
            return;
        }
        let canonical: Vec<String> = paths.iter().map(|p| canonical_key(p)).collect();
        let touched: Vec<String> = {
            let mut inner = self.shared.lock();
            let mut touched = Vec::new();
            for s in &mut inner.scopes {
                let before = s.files.len();
                s.files.retain(|(p, _)| !canonical.iter().any(|target| target == p));
                if s.files.len() != before {
                    touched.push(s.key.clone());
                }
            }
            let mark = self.shared.marks.accept();
            self.shared.enqueue(&mut inner, Job::SweepBatch { paths: canonical, mark });
            touched
        };
        for key in touched {
            self.shared.schedule_persist(&key);
        }
    }

    /// `invalidateBuiltinResultCache(paths)`: cached answers about these paths (or inside, or
    /// holding them) are dropped.
    pub fn invalidate(&self, paths: &[&str]) {
        self.drop_cached(paths);
        let watchers: Vec<_> = self.shared.watchers.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if watchers.is_empty() {
            return;
        }
        let paths: Vec<String> = paths.iter().map(|p| (*p).to_owned()).collect();
        for watcher in watchers {
            watcher(&paths);
        }
    }

    /// The dropping half of [`invalidate`](Self::invalidate), for a caller whose invalidation was already announced.
    pub(super) fn drop_cached(&self, paths: &[&str]) {
        let mut inner = self.shared.lock();
        let before = inner.cache.len();
        inner.cache.retain(|e| !e.paths.iter().any(|p| paths.iter().any(|a| paths_overlap(p, a))));
        if inner.cache.len() != before {
            inner.cache_bytes = inner.cache.iter().map(|e| e.bytes).sum();
        }
    }

    /// `cacheGetEntry`: a live entry, expiring those past 30 s.
    pub fn cache_get(&self, key: &str) -> Option<CacheHit> {
        let now = (self.shared.clock)();
        let now_mono = tokio::time::Instant::now();
        let mut inner = self.shared.lock();
        let at = inner.cache.iter().position(|e| e.key == key)?;
        if inner.cache[at].is_expired(now, now_mono) {
            let gone = inner.cache.remove(at);
            inner.cache_bytes = inner.cache_bytes.saturating_sub(gone.bytes);
            return None;
        }
        Some(inner.cache[at].hit.clone())
    }

    /// `cacheSet`: replace in place, refuse an entry as large as the whole budget, evict oldest.
    pub fn cache_set(&self, key: &str, value: String, paths: &[&str], meta: Option<SnapshotMeta>, prefix_hash: String) {
        let bytes = value.len();
        if bytes >= CACHE_MAX_BYTES {
            return;
        }
        let now = (self.shared.clock)();
        let now_mono = tokio::time::Instant::now();
        let mut inner = self.shared.lock();
        inner.cache.retain(|e| e.key != key && !e.is_expired(now, now_mono));
        inner.cache_bytes = inner.cache.iter().map(|e| e.bytes).sum();
        inner.cache.push(CacheEntry {
            key: key.to_owned(),
            ts: now,
            expires_at: now_mono + std::time::Duration::from_millis(CACHE_TTL_MS + 1),
            hit: CacheHit { value, meta, prefix_hash },
            paths: paths.iter().map(|p| (*p).to_owned()).collect(),
            bytes,
        });
        inner.cache_bytes += bytes;
        while inner.cache.len() > CACHE_MAX_ENTRIES || inner.cache_bytes > CACHE_MAX_BYTES {
            if inner.cache.len() < 2 || inner.cache[0].key == key {
                break;
            }
            let gone = inner.cache.remove(0);
            inner.cache_bytes = inner.cache_bytes.saturating_sub(gone.bytes);
        }
        self.shared.arm_cache_expiry(&mut inner);
    }
}

#[cfg(test)]
mod cache_expiry_tests {
    use std::time::Duration;

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn expired_read_cache_payloads_leave_memory_on_expiry() {
        let start = tokio::time::Instant::now();
        let clock: Clock = Arc::new(move || 1_000 + start.elapsed().as_millis() as u64);
        let state = ReadState::with_clock(None, clock);
        state.cache_set("k1", "x".repeat(4096), &["/a"], None, "hash".into());
        {
            let inner = state.shared.lock();
            assert_eq!(inner.cache.len(), 1);
            assert_eq!(inner.cache_bytes, 4096);
        }
        tokio::time::advance(Duration::from_millis(CACHE_TTL_MS + 1)).await;
        for _ in 0..8 {
            tokio::task::yield_now().await;
            if state.shared.lock().cache.is_empty() {
                break;
            }
        }
        let inner = state.shared.lock();
        assert!(inner.cache.is_empty(), "expired read-cache payload stayed until next read");
        assert_eq!(inner.cache_bytes, 0);
    }

    #[tokio::test(start_paused = true)]
    async fn monotonic_read_cache_expiry_survives_frozen_or_backward_wall_clock() {
        let wall = Arc::new(std::sync::atomic::AtomicU64::new(50_000));
        let clock_ref = Arc::clone(&wall);
        let clock: Clock = Arc::new(move || clock_ref.load(std::sync::atomic::Ordering::SeqCst));
        let state = ReadState::with_clock(None, clock);
        state.cache_set("k1", "a".repeat(1024), &["/a"], None, "h1".into());
        tokio::time::advance(Duration::from_millis(200)).await;
        // Step wall clock backward before inserting second entry.
        wall.store(40_000, std::sync::atomic::Ordering::SeqCst);
        state.cache_set("k2", "b".repeat(2048), &["/b"], None, "h2".into());

        tokio::time::advance(Duration::from_millis(CACHE_TTL_MS - 199)).await;
        for _ in 0..8 {
            tokio::task::yield_now().await;
            if state.shared.lock().cache.len() == 1 {
                break;
            }
        }
        assert_eq!(state.shared.lock().cache.len(), 1, "first entry should expire monotonically");
        assert_eq!(state.shared.lock().cache[0].key, "k2");

        tokio::time::advance(Duration::from_millis(200)).await;
        for _ in 0..8 {
            tokio::task::yield_now().await;
            if state.shared.lock().cache.is_empty() {
                break;
            }
        }
        let inner = state.shared.lock();
        assert!(inner.cache.is_empty(), "second entry must also expire without premature disarm");
        assert_eq!(inner.cache_bytes, 0);
    }
}
