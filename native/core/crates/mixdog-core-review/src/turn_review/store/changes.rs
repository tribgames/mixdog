//! The per-turn change records (Node `turn-snapshot-store.mjs`, "Per-turn change records"), in the
//! files Node writes: `changes/<hash>.jsonl`, and the previous format's `changes/<hash>.json`, read
//! as it is until the first write migrates it.
//!
//! A `.jsonl` file is one JSON line of records (what a whole write produces) optionally followed by
//! delta lines, each starting on a new line: `{"put":record,"evict":[checkpointIds]}`, the turn's
//! record and the turns its upsert evicts. An upsert appends its one line instead of rewriting the
//! session's history; the file is rewritten whole only once its superseded bytes outgrow the live
//! ones. A line that does not parse (a torn tail, or damage in the middle) is skipped on purpose: it
//! costs that one upsert, where failing the read would hide every other turn too.
//!
//! In memory, only a compact byte-offset [`ChangeIndex`] is cached per session (never parsed patch
//! payloads), so resident memory stays independent of on-disk file size, two or more active
//! sessions do not evict each other, and reading a count or one turn's diff costs in proportion to
//! what is asked.
//!
//! Every writer of a session's file (this process's write chain, and Node or another core through
//! `changes/<hash>.lock`) is held off while a write reads the file's state and lands its line.
#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "blocking file I/O inside ReviewDisk lane jobs")]

use std::collections::HashMap;
use std::io;
use std::io::Read;
use std::io::Seek;
use std::io::SeekFrom;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;

use indexmap::IndexMap;
use indexmap::IndexSet;
use mixdog_js::json_stringify;
use serde_json::Value;
use serde_json::value::RawValue;

use super::super::patch::clean;
use super::super::patch::cmp_change_path;
use super::super::patch::is_truthy;
use super::super::patch::obj_f64;
use super::super::patch::obj_str;
use super::super::ports::BlockingFs;
use super::super::ports::ReadFs;
use super::super::review_diff::Obj;
use super::CHANGE_INDEX_CACHE_BYTES;
use super::CHANGE_INDEX_CACHE_SESSIONS;
use super::CHANGE_RECORD_TTL_MS;
use super::CHANGES_VERSION;
use super::MAX_CHANGE_BYTES_PER_SESSION;
use super::MAX_CHANGE_RECORD_FILES;
use super::Record;
use super::Store;
use super::obj_list;
use super::root_key;
use super::scan::ChangeIndex;
use super::scan::FullParseResult;
use super::scan::RecordIndexMeta;
use super::scan::RecordMeta;
use super::scan::ScanState;
use super::scan::UninterpretableReason;
use super::scan::parse_changes_full_from_file;
use super::scan::record_kind_of;
use super::scan::recovery_has_stored_blobs;
use super::scan::recovery_span_in_slice;
use super::scan::scan_changes_file;
use super::session_hash;

/// A stored record is shared, never copied, between callers.
pub type SharedRecord = Arc<Record>;

/// Below this many superseded bytes the file is never rewritten.
const COMPACT_DEAD_FLOOR_BYTES: usize = 1024 * 1024;

#[cfg(windows)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct WinFileId {
    volume_serial: u32,
    file_index: u64,
    creation_time: u64,
    last_write_time: u64,
}

#[cfg(windows)]
fn win_file_id(file: &std::fs::File) -> Option<WinFileId> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION;
    use windows_sys::Win32::Storage::FileSystem::GetFileInformationByHandle;

    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle() as HANDLE, &mut info) };
    if ok == 0 {
        return None;
    }
    Some(WinFileId {
        volume_serial: info.dwVolumeSerialNumber,
        file_index: ((info.nFileIndexHigh as u64) << 32) | (info.nFileIndexLow as u64),
        creation_time: ((info.ftCreationTime.dwHighDateTime as u64) << 32) | (info.ftCreationTime.dwLowDateTime as u64),
        last_write_time: ((info.ftLastWriteTime.dwHighDateTime as u64) << 32) | (info.ftLastWriteTime.dwLowDateTime as u64),
    })
}

/// File generation identity used to validate cached `ChangeIndex` entries and detect mid-read
/// mutations. Strictly stronger than HEAD's `(path, mtime_ms, size)` stamp on every platform:
/// compares exact OS integer/timestamp fields from handle metadata (`size`, full-precision
/// `SystemTime`, plus `(dev, ino, ctime)` on Unix and NTFS `(volume_serial, file_index,
/// creation_time, last_write_time)` via `GetFileInformationByHandle` on Windows) with no `f64`
/// conversion so comparing an unchanged file against itself cannot disagree.
#[derive(Clone, PartialEq, Eq, Debug)]
struct FileIdentity {
    path: PathBuf,
    size: u64,
    modified: Option<std::time::SystemTime>,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(unix)]
    ctime: (i64, i64),
    #[cfg(windows)]
    win_id: Option<WinFileId>,
}

impl FileIdentity {
    fn from_file(path: &Path, file: &std::fs::File) -> Option<Self> {
        let meta = file.metadata().ok()?;
        #[cfg(unix)]
        let (dev, ino, ctime) = {
            use std::os::unix::fs::MetadataExt;
            (meta.dev(), meta.ino(), (meta.ctime(), meta.ctime_nsec()))
        };
        #[cfg(windows)]
        let win_id = win_file_id(file);
        Some(Self {
            path: path.to_owned(),
            size: meta.len(),
            modified: meta.modified().ok(),
            #[cfg(unix)]
            dev,
            #[cfg(unix)]
            ino,
            #[cfg(unix)]
            ctime,
            #[cfg(windows)]
            win_id,
        })
    }

    /// True iff `self` and `other` refer to the same underlying OS file object (same path plus
    /// matching inode/device on Unix or NTFS volume serial + file index on Windows).
    fn same_underlying_file(&self, other: &Self) -> bool {
        if self.path != other.path {
            return false;
        }
        #[cfg(unix)]
        {
            self.dev == other.dev && self.ino == other.ino
        }
        #[cfg(windows)]
        {
            match (self.win_id, other.win_id) {
                (Some(a), Some(b)) => a.volume_serial == b.volume_serial && a.file_index == b.file_index && a.creation_time == b.creation_time,
                _ => false,
            }
        }
        #[cfg(not(any(unix, windows)))]
        {
            true
        }
    }
}

fn identity_of_path(path: &Path) -> Option<FileIdentity> {
    let file = std::fs::File::open(path).ok()?;
    FileIdentity::from_file(path, &file)
}

#[cfg(test)]
#[derive(Default)]
pub(in crate::turn_review) struct ScanRaceHooks {
    /// Fires right after `File::open(&ctx.jsonl)` returns `NotFound` and before opening `.json`.
    pub after_jsonl_missing: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Fires right after `scan_changes_file` completes and before post-scan identity validation.
    pub after_cold_scan: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Fires right before `read_record_at` inside `load_one_record`.
    pub before_record_read: Option<Arc<dyn Fn() + Send + Sync>>,
}

#[derive(Default)]
pub(super) struct ChangeCache {
    /// Least recently used first.
    order: Vec<String>,
    entries: HashMap<String, (FileIdentity, usize, Arc<ChangeIndex>)>,
    #[cfg(test)]
    race_hooks: ScanRaceHooks,
}

impl ChangeCache {
    pub(super) fn forget(&mut self, id: &str) {
        self.entries.remove(id);
        self.order.retain(|k| k != id);
    }

    /// Returns the cached index ONLY for the exact file generation it was built from. Any other
    /// identity (shrink, growth, replacement, timestamp or inode change) evicts the stale entry
    /// and returns `None` so the caller performs a full rescan.
    fn hit(&mut self, id: &str, identity: &FileIdentity) -> Option<Arc<ChangeIndex>> {
        if self.entries.get(id)?.0 != *identity {
            self.forget(id);
            return None;
        }
        let (_, _, index) = self.entries.get(id)?;
        let index = index.clone();
        self.order.retain(|k| k != id);
        self.order.push(id.to_owned());
        Some(index)
    }

    fn put(&mut self, id: &str, identity: FileIdentity, index: Arc<ChangeIndex>) {
        self.put_bounded(id, identity, index, CHANGE_INDEX_CACHE_SESSIONS, CHANGE_INDEX_CACHE_BYTES);
    }

    fn put_bounded(&mut self, id: &str, identity: FileIdentity, index: Arc<ChangeIndex>, max_sessions: usize, max_bytes: usize) {
        self.forget(id);
        let bytes = index.resident_bytes();
        self.entries.insert(id.to_owned(), (identity, bytes, index));
        self.order.push(id.to_owned());
        // Least recently used first; bounded by session count and by actual index memory bytes
        // (the newest entry always stays; its size scales only with live record count, never content).
        loop {
            let total: usize = self.entries.values().map(|(_, b, _)| *b).sum();
            if self.order.len() > 1 && (self.order.len() > max_sessions || total > max_bytes) {
                let oldest = self.order.remove(0);
                self.entries.remove(&oldest);
            } else {
                break;
            }
        }
    }

    #[cfg(test)]
    pub(super) fn cached_sessions(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub(super) fn resident_bytes(&self) -> usize {
        self.entries.values().map(|(_, b, _)| *b).sum()
    }
}

/// Where one session's changes live, and the cache every read and write of it goes through.
#[derive(Clone)]
struct Ctx {
    id: String,
    jsonl: PathBuf,
    legacy: PathBuf,
    cache: Arc<Mutex<ChangeCache>>,
}

/// How long a writer waits for a session's `changes/<hash>.lock` (`timeoutMs: 30_000` of `changesExclusive`,
/// `turn-snapshot-store.mjs`); a write that cannot take it in that time fails and stores nothing.
pub(crate) const CHANGES_LOCK_WAIT: std::time::Duration = std::time::Duration::from_millis(30_000);

impl Ctx {
    fn cache(&self) -> std::sync::MutexGuard<'_, ChangeCache> {
        self.cache.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[cfg(test)]
    fn fire_after_jsonl_missing(&self) {
        let hook = self.cache().race_hooks.after_jsonl_missing.clone();
        if let Some(h) = hook {
            h();
        }
    }

    #[cfg(test)]
    fn fire_after_cold_scan(&self) {
        let hook = self.cache().race_hooks.after_cold_scan.clone();
        if let Some(h) = hook {
            h();
        }
    }

    #[cfg(test)]
    fn fire_before_record_read(&self) {
        let hook = self.cache().race_hooks.before_record_read.clone();
        if let Some(h) = hook {
            h();
        }
    }
}

type Raw = HashMap<String, Box<RawValue>>;

fn record_of(text: &str) -> Option<(String, Obj)> {
    let Value::Object(record) = serde_json::from_str::<Value>(text).ok()? else { return None };
    let id = record.get("checkpointId")?.as_str()?.to_owned();
    Some((id, record))
}

fn record_bytes(record: &Obj) -> usize {
    json_stringify(&Value::Object(record.clone())).len()
}

/// Strictly parse all live records from a changes file for GC: returns `None` on ANY invalid
/// base line OR any unparsable/half-written delta line so GC fails closed ("unknown means keep")
/// rather than treating a torn tail or concurrent append as having no blob references.
fn parse_changes_records_strict(bytes: &[u8]) -> Option<Vec<Obj>> {
    let cut = bytes.iter().position(|b| *b == b'\n');
    let base: Raw = serde_json::from_slice(&bytes[..cut.unwrap_or(bytes.len())]).ok()?;
    if base.get("version").and_then(|v| v.get().trim().parse::<u64>().ok()) != Some(CHANGES_VERSION) {
        return None;
    }
    let _session_id = base.get("sessionId").and_then(|v| serde_json::from_str::<String>(v.get()).ok())?;
    let raws = base.get("records").and_then(|v| serde_json::from_str::<Vec<Box<RawValue>>>(v.get()).ok())?;
    let mut records: IndexMap<String, Obj> = IndexMap::new();
    for raw in &raws {
        let (id, record) = record_of(raw.get())?;
        records.insert(id, record);
    }
    if let Some(cut) = cut {
        for line in bytes[cut + 1..].split(|b| *b == b'\n') {
            if line.is_empty() {
                continue;
            }
            let item: Raw = serde_json::from_slice(line).ok()?;
            let put = item.get("put")?;
            let (id, record) = record_of(put.get())?;
            let evict = item.get("evict").and_then(|v| serde_json::from_str::<Vec<Value>>(v.get()).ok())?;
            for gone in evict.iter().filter_map(Value::as_str) {
                records.shift_remove(gone);
            }
            records.insert(id, record);
        }
    }
    Some(records.into_values().collect())
}

enum ScanAttempt {
    /// Neither file exists.
    Missing,
    /// A file exists and could not be read: a reader has nothing to show, a writer must not write over it.
    Unreadable,
    Ready {
        path: PathBuf,
        identity: FileIdentity,
        file: std::fs::File,
        index: Arc<ChangeIndex>,
        from_cache: bool,
    },
    Uninterpretable {
        path: PathBuf,
        reason: UninterpretableReason,
    },
    Raced,
}

enum LockedLoad {
    Missing,
    Ready { path: PathBuf, identity: FileIdentity, index: Arc<ChangeIndex> },
    Uninterpretable { path: PathBuf, reason: UninterpretableReason },
}

enum ReadPass<T> {
    Done(T),
    Raced,
}

/// Opens the active changes file for `ctx` and performs one coherent classification/scan attempt.
///
/// Cache hits require exact handle-to-handle `FileIdentity` equality (no path-stat vs handle-stat
/// float comparison). Any mismatch triggers a full rescan; a cold scan re-validates handle
/// identity, path identity, and exact bytes read AFTER scanning and returns `ScanAttempt::Raced`
/// without publishing if the file changed mid-scan.
fn try_load_coherent_scan(ctx: &Ctx, force_rescan: bool) -> ScanAttempt {
    let (path, stored, mut file) = match std::fs::File::open(&ctx.jsonl) {
        Ok(f) => (&ctx.jsonl, true, f),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            #[cfg(test)]
            ctx.fire_after_jsonl_missing();
            match std::fs::File::open(&ctx.legacy) {
                Ok(f) => (&ctx.legacy, false, f),
                // A migration publishes the `.jsonl` before it removes the legacy file, so a legacy file gone
                // after the `.jsonl` was absent means the `.jsonl` is there now.
                Err(e) if e.kind() == io::ErrorKind::NotFound => match std::fs::File::open(&ctx.jsonl) {
                    Ok(f) => (&ctx.jsonl, true, f),
                    Err(e) => {
                        ctx.cache().forget(&ctx.id);
                        return if e.kind() == io::ErrorKind::NotFound { ScanAttempt::Missing } else { ScanAttempt::Unreadable };
                    }
                },
                Err(_) => {
                    ctx.cache().forget(&ctx.id);
                    return ScanAttempt::Unreadable;
                }
            }
        }
        Err(_) => {
            ctx.cache().forget(&ctx.id);
            return ScanAttempt::Unreadable;
        }
    };
    let Some(before) = FileIdentity::from_file(path, &file) else {
        ctx.cache().forget(&ctx.id);
        return ScanAttempt::Unreadable;
    };
    if !force_rescan && let Some(hit) = ctx.cache().hit(&ctx.id, &before) {
        return ScanAttempt::Ready { path: path.to_owned(), identity: before, file, index: hit, from_cache: true };
    }

    let scanned = scan_changes_file(&mut file, &ctx.id, stored);
    #[cfg(test)]
    ctx.fire_after_cold_scan();

    let after_handle = FileIdentity::from_file(path, &file);
    let after_path = identity_of_path(path);
    let identity_unchanged = after_handle.as_ref() == Some(&before) && after_path.as_ref() == Some(&before);
    let coherent = match &scanned {
        Ok(outcome) if matches!(outcome.state, ScanState::Valid(_)) => identity_unchanged && outcome.bytes_read == before.size,
        _ => identity_unchanged,
    };
    if !coherent {
        ctx.cache().forget(&ctx.id);
        return ScanAttempt::Raced;
    }

    let Ok(outcome) = scanned else {
        ctx.cache().forget(&ctx.id);
        return ScanAttempt::Unreadable;
    };
    match outcome.state {
        ScanState::Valid(mut idx) => {
            idx.file_size = before.size;
            let index = Arc::new(idx);
            ctx.cache().put(&ctx.id, before.clone(), index.clone());
            ScanAttempt::Ready { path: path.to_owned(), identity: before, file, index, from_cache: false }
        }
        ScanState::Uninterpretable(reason) => {
            ctx.cache().forget(&ctx.id);
            if before.size == 0 {
                return ScanAttempt::Missing;
            }
            ScanAttempt::Uninterpretable { path: path.to_owned(), reason }
        }
    }
}

/// Loads the changes file while this process already holds `changes/<hash>.lock`. Compliant
/// writers are excluded, so one scan (or one forced rescan if a cached entry raced right before
/// lock acquisition) always terminates coherently; if an unlocked external process mutates the
/// file while we hold the lock, fail safely with an I/O error rather than returning `Missing` and
/// overwriting history.
fn load_coherent_scan_under_lock(ctx: &Ctx) -> io::Result<LockedLoad> {
    for force_rescan in [false, true] {
        match try_load_coherent_scan(ctx, force_rescan) {
            ScanAttempt::Missing => return Ok(LockedLoad::Missing),
            ScanAttempt::Unreadable => return Err(io::Error::other("changes file exists and could not be read")),
            ScanAttempt::Ready { path, identity, index, .. } => return Ok(LockedLoad::Ready { path, identity, index }),
            ScanAttempt::Uninterpretable { path, reason } => return Ok(LockedLoad::Uninterpretable { path, reason }),
            ScanAttempt::Raced => continue,
        }
    }
    Err(io::Error::other("changes file modified concurrently outside lock"))
}

/// Single-pass full parse of the active changes file handle, used only as the structural fallback
/// when an unlocked external mutator races even under `changes/<hash>.lock` (or the lock cannot be
/// acquired). Never publishes an unverified index and never drops a checkpoint that existed throughout.
fn full_parse_single_pass(ctx: &Ctx) -> Option<FullParseResult> {
    let mut file = match std::fs::File::open(&ctx.jsonl) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => std::fs::File::open(&ctx.legacy).ok()?,
        Err(_) => return None,
    };
    parse_changes_full_from_file(&mut file, &ctx.id).ok().flatten()
}

fn read_record_at(file: &mut std::fs::File, meta: &RecordMeta, expected_id: &str) -> Option<Obj> {
    file.seek(SeekFrom::Start(meta.offset)).ok()?;
    let mut buf = vec![0u8; meta.bytes];
    file.read_exact(&mut buf).ok()?;
    let Value::Object(record) = serde_json::from_slice::<Value>(&buf).ok()? else { return None };
    if record.get("checkpointId").and_then(Value::as_str) != Some(expected_id) {
        return None;
    }
    Some(record)
}

fn try_read_index(ctx: &Ctx, force_rescan: bool) -> ReadPass<Option<Arc<ChangeIndex>>> {
    match try_load_coherent_scan(ctx, force_rescan) {
        ScanAttempt::Missing | ScanAttempt::Unreadable | ScanAttempt::Uninterpretable { .. } => ReadPass::Done(None),
        ScanAttempt::Ready { index, .. } => ReadPass::Done(Some(index)),
        ScanAttempt::Raced => ReadPass::Raced,
    }
}

fn try_read_one_record(ctx: &Ctx, checkpoint_id: &str, force_rescan: bool) -> ReadPass<Option<Record>> {
    let (path, identity, mut file, index, from_cache) = match try_load_coherent_scan(ctx, force_rescan) {
        ScanAttempt::Ready { path, identity, file, index, from_cache } => (path, identity, file, index, from_cache),
        ScanAttempt::Missing | ScanAttempt::Unreadable | ScanAttempt::Uninterpretable { .. } => return ReadPass::Done(None),
        ScanAttempt::Raced => return ReadPass::Raced,
    };
    let Some(&meta) = index.records.get(checkpoint_id) else {
        if from_cache && identity_of_path(&path).as_ref() != Some(&identity) {
            ctx.cache().forget(&ctx.id);
            return ReadPass::Raced;
        }
        return ReadPass::Done(None);
    };
    #[cfg(test)]
    ctx.fire_before_record_read();
    let record = read_record_at(&mut file, &meta, checkpoint_id);
    let handle_ok = FileIdentity::from_file(&path, &file).as_ref() == Some(&identity);
    let path_ok = identity_of_path(&path).as_ref() == Some(&identity);
    if handle_ok && path_ok {
        if let Some(record) = record {
            return ReadPass::Done(Some(record));
        }
        if from_cache {
            ctx.cache().forget(&ctx.id);
            return ReadPass::Raced;
        }
        return ReadPass::Done(None);
    }
    ctx.cache().forget(&ctx.id);
    ReadPass::Raced
}

fn try_read_all_records_file_order(ctx: &Ctx, force_rescan: bool) -> ReadPass<Option<(Vec<SharedRecord>, IndexSet<String>)>> {
    let (path, identity, mut file, index, from_cache) = match try_load_coherent_scan(ctx, force_rescan) {
        ScanAttempt::Ready { path, identity, file, index, from_cache } => (path, identity, file, index, from_cache),
        ScanAttempt::Missing | ScanAttempt::Unreadable | ScanAttempt::Uninterpretable { .. } => return ReadPass::Done(None),
        ScanAttempt::Raced => return ReadPass::Raced,
    };
    if index.records.is_empty() {
        if from_cache && identity_of_path(&path).as_ref() != Some(&identity) {
            ctx.cache().forget(&ctx.id);
            return ReadPass::Raced;
        }
        return ReadPass::Done(Some((Vec::new(), index.evicted_no_edits.clone())));
    }
    let mut order: Vec<(usize, &str, RecordMeta)> = index.records.iter().enumerate().map(|(i, (id, meta))| (i, id.as_str(), *meta)).collect();
    order.sort_by_key(|(_, _, meta)| meta.offset);
    let mut slots: Vec<Option<SharedRecord>> = vec![None; order.len()];
    let mut buf: Vec<u8> = Vec::new();
    let mut cur_pos: u64 = u64::MAX;
    let mut ok = true;
    for (slot, expected_id, meta) in order {
        if meta.offset != cur_pos {
            if file.seek(SeekFrom::Start(meta.offset)).is_err() {
                ok = false;
                break;
            }
            cur_pos = meta.offset;
        }
        buf.resize(meta.bytes, 0);
        if file.read_exact(&mut buf).is_err() {
            ok = false;
            break;
        }
        cur_pos += meta.bytes as u64;
        let Ok(Value::Object(record)) = serde_json::from_slice::<Value>(&buf) else {
            ok = false;
            break;
        };
        if record.get("checkpointId").and_then(Value::as_str) != Some(expected_id) {
            ok = false;
            break;
        }
        slots[slot] = Some(Arc::new(record));
    }
    let handle_ok = FileIdentity::from_file(&path, &file).as_ref() == Some(&identity);
    let path_ok = identity_of_path(&path).as_ref() == Some(&identity);
    if handle_ok && path_ok {
        if ok {
            return ReadPass::Done(Some((slots.into_iter().flatten().collect(), index.evicted_no_edits.clone())));
        }
        if from_cache {
            ctx.cache().forget(&ctx.id);
            return ReadPass::Raced;
        }
        return ReadPass::Done(None);
    }
    ctx.cache().forget(&ctx.id);
    ReadPass::Raced
}

fn try_stream_records_matching<S, R, P, V>(ctx: &Ctx, force_rescan: bool, init: &R, predicate: &P, visit: &V) -> ReadPass<S>
where
    R: Fn() -> S,
    P: Fn(&RecordIndexMeta) -> bool,
    V: Fn(&mut S, &Record),
{
    let (path, identity, mut file, index, from_cache) = match try_load_coherent_scan(ctx, force_rescan) {
        ScanAttempt::Ready { path, identity, file, index, from_cache } => (path, identity, file, index, from_cache),
        ScanAttempt::Missing | ScanAttempt::Unreadable | ScanAttempt::Uninterpretable { .. } => return ReadPass::Done(init()),
        ScanAttempt::Raced => return ReadPass::Raced,
    };
    let mut matched: Vec<(usize, &str, RecordMeta)> =
        index.records.iter().enumerate().filter_map(|(i, (id, meta))| predicate(&meta.index_meta()).then_some((i, id.as_str(), *meta))).collect();
    if matched.is_empty() {
        if from_cache && identity_of_path(&path).as_ref() != Some(&identity) {
            ctx.cache().forget(&ctx.id);
            return ReadPass::Raced;
        }
        return ReadPass::Done(init());
    }
    matched.sort_by(|l, r| l.2.created_at.partial_cmp(&r.2.created_at).unwrap_or(std::cmp::Ordering::Equal).then_with(|| l.0.cmp(&r.0)));
    let mut acc = init();
    let mut buf: Vec<u8> = Vec::new();
    let mut cur_pos: u64 = u64::MAX;
    let mut ok = true;
    for (_, expected_id, meta) in matched {
        if meta.offset != cur_pos {
            if file.seek(SeekFrom::Start(meta.offset)).is_err() {
                ok = false;
                break;
            }
            cur_pos = meta.offset;
        }
        buf.resize(meta.bytes, 0);
        if file.read_exact(&mut buf).is_err() {
            ok = false;
            break;
        }
        cur_pos += meta.bytes as u64;
        let Ok(Value::Object(record)) = serde_json::from_slice::<Value>(&buf) else {
            ok = false;
            break;
        };
        if record.get("checkpointId").and_then(Value::as_str) != Some(expected_id) {
            ok = false;
            break;
        }
        visit(&mut acc, &record);
    }
    let handle_ok = FileIdentity::from_file(&path, &file).as_ref() == Some(&identity);
    let path_ok = identity_of_path(&path).as_ref() == Some(&identity);
    if handle_ok && path_ok {
        if ok {
            return ReadPass::Done(acc);
        }
        if from_cache {
            ctx.cache().forget(&ctx.id);
            return ReadPass::Raced;
        }
        return ReadPass::Done(init());
    }
    ctx.cache().forget(&ctx.id);
    ReadPass::Raced
}

fn accumulate_recovery_blobs(seen: &mut HashMap<String, u64>, tr: &crate::turn_review::recovery::TurnRecoveryRecord) {
    for p in &tr.paths {
        if let mixdog_core_api::turn_review::RecoveryPathState::Present { sha256, size, blob_stored: true, .. } = &p.start
            && !sha256.is_empty()
        {
            seen.entry(sha256.clone()).or_insert(*size);
        }
        if let Some(ref rb) = p.reapply_blob
            && !rb.sha256.is_empty()
        {
            seen.entry(rb.sha256.clone()).or_insert(rb.size);
        }
    }
}

fn try_read_session_recovery_blob_bytes(ctx: &Ctx, force_rescan: bool) -> ReadPass<u64> {
    let (path, identity, mut file, index, from_cache) = match try_load_coherent_scan(ctx, force_rescan) {
        ScanAttempt::Ready { path, identity, file, index, from_cache } => (path, identity, file, index, from_cache),
        ScanAttempt::Missing | ScanAttempt::Unreadable | ScanAttempt::Uninterpretable { .. } => return ReadPass::Done(0),
        ScanAttempt::Raced => return ReadPass::Raced,
    };
    if let Some(&cached) = index.cached_recovery_bytes.get() {
        return ReadPass::Done(cached);
    }
    let mut with_blobs: Vec<(usize, &str, RecordMeta)> =
        index.records.iter().enumerate().filter_map(|(i, (id, meta))| meta.has_recovery_blobs.then_some((i, id.as_str(), *meta))).collect();
    if with_blobs.is_empty() {
        if from_cache && identity_of_path(&path).as_ref() != Some(&identity) {
            ctx.cache().forget(&ctx.id);
            return ReadPass::Raced;
        }
        let _ = index.cached_recovery_bytes.set(0);
        return ReadPass::Done(0);
    }
    with_blobs.sort_by(|l, r| l.2.created_at.partial_cmp(&r.2.created_at).unwrap_or(std::cmp::Ordering::Equal).then_with(|| l.0.cmp(&r.0)));
    let mut seen: HashMap<String, u64> = HashMap::new();
    let mut buf: Vec<u8> = Vec::new();
    let mut ok = true;
    for (_, expected_id, meta) in with_blobs {
        let tr = if meta.recovery_len > 0 {
            let start = meta.offset.saturating_add(meta.recovery_rel as u64);
            if file.seek(SeekFrom::Start(start)).is_err() {
                ok = false;
                break;
            }
            buf.resize(meta.recovery_len, 0);
            if file.read_exact(&mut buf).is_err() {
                ok = false;
                break;
            }
            // Through `Value`, as the record's own parse reads it.
            serde_json::from_slice::<Value>(&buf).ok().and_then(|value| serde_json::from_value::<crate::turn_review::recovery::TurnRecoveryRecord>(value).ok())
        } else {
            let Some(record) = read_record_at(&mut file, &meta, expected_id) else {
                ok = false;
                break;
            };
            crate::turn_review::recovery::record_turn_recovery(&record)
        };
        if let Some(tr) = tr {
            accumulate_recovery_blobs(&mut seen, &tr);
        }
    }
    let handle_ok = FileIdentity::from_file(&path, &file).as_ref() == Some(&identity);
    let path_ok = identity_of_path(&path).as_ref() == Some(&identity);
    if handle_ok && path_ok {
        if ok {
            let total = seen.values().copied().fold(0u64, u64::saturating_add);
            let _ = index.cached_recovery_bytes.set(total);
            return ReadPass::Done(total);
        }
        if from_cache {
            ctx.cache().forget(&ctx.id);
            return ReadPass::Raced;
        }
        return ReadPass::Done(0);
    }
    ctx.cache().forget(&ctx.id);
    ReadPass::Raced
}

fn latest_checkpoint_id_from_metas<'a>(iter: impl Iterator<Item = (&'a str, f64)>) -> Option<String> {
    let mut best: Option<(&'a str, f64)> = None;
    for (cp_id, at) in iter {
        if best.is_none_or(|(_, best_at)| at >= best_at) {
            best = Some((cp_id, at));
        }
    }
    best.map(|(cp_id, _)| cp_id.to_owned())
}

fn created_at(record: &Obj) -> f64 {
    let n = obj_f64(record, "createdAt");
    if n.is_nan() { 0.0 } else { n }
}

fn change_content(record: &Obj) -> String {
    let get = |key: &str| record.get(key).cloned().unwrap_or(Value::Array(Vec::new()));
    let counts = match record.get("counts") {
        Some(v) if is_truthy(v) => v.clone(),
        _ => Value::String(String::new()),
    };
    json_stringify(&Value::Array(vec![
        record.get("kind").cloned().unwrap_or(Value::Null),
        record.get("root").cloned().unwrap_or(Value::Null),
        counts,
        match record.get("agents") {
            Some(v) if is_truthy(v) => v.clone(),
            _ => Value::Array(Vec::new()),
        },
        get("files"),
        get("worktree"),
        get("outside"),
        record.get("recovery").cloned().unwrap_or(Value::Null),
    ]))
}

fn weight(file: &Obj) -> usize {
    ["patch", "viewPatch"].iter().map(|key| file.get(*key).and_then(Value::as_str).map_or(0, str::len)).sum()
}

fn view_patch_weight(file: &Obj) -> usize {
    file.get("viewPatch").and_then(Value::as_str).map_or(0, str::len)
}

fn has_undo_record(record: &Obj) -> bool {
    let has_files = record.get("files").and_then(Value::as_array).is_some_and(|files| {
        files
            .iter()
            .filter_map(Value::as_object)
            .any(|f| f.get("revertable") != Some(&Value::Bool(false)) && f.get("patch").and_then(Value::as_str).is_some_and(|p| !p.is_empty()))
    });
    let has_recovery = crate::turn_review::recovery::record_has_revertable_recovery(record);
    has_files || has_recovery
}

/// True only when `record` positively proves the turn changed no files for `session_id`:
/// no tool files, no worktree/shell files, no outside-root files, and no recovery paths or
/// capture failure. Fails closed on unrecognized shapes or owner mismatches.
fn is_no_edit_record(record: &Obj, session_id: &str) -> bool {
    for key in ["ownerSessionId", "sessionId"] {
        let owner = clean(obj_str(record, key));
        if !owner.is_empty() && owner != session_id {
            return false;
        }
    }
    let array_empty_or_absent = |key: &str| match record.get(key) {
        None | Some(Value::Null) => true,
        Some(Value::Array(a)) => a.is_empty(),
        Some(_) => false,
    };
    if !array_empty_or_absent("files") || !array_empty_or_absent("worktree") || !array_empty_or_absent("outside") {
        return false;
    }
    match record.get("recovery") {
        None | Some(Value::Null) => true,
        Some(_) => crate::turn_review::recovery::record_turn_recovery(record).is_some_and(|tr| tr.paths.is_empty() && tr.capture_error.is_none()),
    }
}

fn drop_view_only_patches(record: &mut Obj, state_live: usize, prior_bytes: usize) -> usize {
    let mut total = (state_live + record_bytes(record)).saturating_sub(prior_bytes);
    if total <= MAX_CHANGE_BYTES_PER_SESSION {
        return total;
    }
    let mut targets: Vec<(&'static str, usize, usize)> = Vec::new();
    for list in ["worktree", "outside"] {
        if let Some(files) = record.get(list).and_then(Value::as_array) {
            for (i, file) in files.iter().enumerate() {
                if let Some(o) = file.as_object() {
                    let is_view_only = list == "worktree" || o.get("patch").and_then(Value::as_str).is_none_or(str::is_empty);
                    let w = if is_view_only { view_patch_weight(o) } else { 0 };
                    if w > 0 {
                        targets.push((list, i, w));
                    }
                }
            }
        }
    }
    targets.sort_by_key(|t| std::cmp::Reverse(t.2));
    let mut stripped = false;
    for (list, i, w) in targets {
        if total <= MAX_CHANGE_BYTES_PER_SESSION {
            break;
        }
        total = total.saturating_sub(w);
        if let Some(file) = record.get_mut(list).and_then(Value::as_array_mut).and_then(|a| a[i].as_object_mut()) {
            file.shift_remove("viewPatch");
            file.insert("patchOmitted".into(), Value::Bool(true));
            stripped = true;
        }
    }
    if stripped { (state_live + record_bytes(record)).saturating_sub(prior_bytes) } else { total }
}

/// What it takes to store `record` (replacing `prior_bytes` of its checkpoint's earlier record)
/// within the session's byte budget: view-only patches (`worktree` / non-revertable `outside`) are
/// dropped first so view-only data never costs an earlier turn its undo record; then view-only
/// older turns and finally oldest undoable turns are evicted; a turn that alone exceeds the budget
/// drops its largest replay patches instead of the whole record.
fn bound_change_record(state: &ChangeIndex, mut record: Obj, prior_bytes: usize) -> (Obj, Vec<(String, usize)>) {
    let keep = obj_str(&record, "checkpointId").to_owned();
    let mut total = drop_view_only_patches(&mut record, state.live, prior_bytes);
    let mut evict = Vec::new();
    if total > MAX_CHANGE_BYTES_PER_SESSION {
        // Evict view-only older turns before any turn that still holds a replayable undo record.
        for only_view_turns in [true, false] {
            for (id, entry) in &state.records {
                if total <= MAX_CHANGE_BYTES_PER_SESSION {
                    break;
                }
                if *id == keep || evict.iter().any(|(gone, _)| gone == id) {
                    continue;
                }
                if only_view_turns && entry.has_undo {
                    continue;
                }
                total = total.saturating_sub(entry.bytes);
                evict.push((id.clone(), entry.bytes));
            }
        }
    }
    if total <= MAX_CHANGE_BYTES_PER_SESSION {
        return (record, evict);
    }
    // Replay patches and display patches share one budget, measured in UTF-8 bytes.
    let mut targets: Vec<(&'static str, usize, usize)> = Vec::new();
    for list in ["files", "worktree", "outside"] {
        if let Some(files) = record.get(list).and_then(Value::as_array) {
            for (i, file) in files.iter().enumerate() {
                if let Some(o) = file.as_object() {
                    let w = weight(o);
                    if w > 0 {
                        targets.push((list, i, w));
                    }
                }
            }
        }
    }
    targets.sort_by_key(|t| std::cmp::Reverse(t.2));
    for (list, i, w) in targets {
        if total <= MAX_CHANGE_BYTES_PER_SESSION {
            break;
        }
        total = total.saturating_sub(w);
        if let Some(file) = record.get_mut(list).and_then(Value::as_array_mut).and_then(|a| a[i].as_object_mut()) {
            file.insert("patch".into(), Value::Null);
            file.shift_remove("patchEncoding");
            file.shift_remove("viewPatch");
            file.insert("revertable".into(), Value::Bool(false));
            if list != "worktree" {
                file.insert("reason".into(), Value::String("change is too large to keep for undo".into()));
            }
            file.insert("patchOmitted".into(), Value::Bool(true));
        }
    }
    (record, evict)
}

#[cfg(test)]
fn whole_file_from_records(session_id: &str, records: &[SharedRecord], evicted_no_edits: &IndexSet<String>) -> String {
    let mut text = format!("{{\"version\":{CHANGES_VERSION},\"sessionId\":{},\"records\":[", json_stringify(&Value::String(session_id.to_owned())));
    for (i, rec) in records.iter().enumerate() {
        if i > 0 {
            text.push(',');
        }
        text.push_str(&json_stringify(&Value::Object((**rec).clone())));
    }
    text.push(']');
    if !evicted_no_edits.is_empty() {
        let ids = Value::Array(evicted_no_edits.iter().cloned().map(Value::String).collect());
        text.push_str(",\"evictedNoEdits\":");
        text.push_str(&json_stringify(&ids));
    }
    text.push('}');
    text
}

/// Compact `records` into a single-line base `.jsonl` document, copying surviving records' raw JSON
/// byte slices directly from `source_path` and recording each record's new byte offset in place.
fn build_compacted_file(
    session_id: &str,
    source_path: Option<&Path>,
    source_stored: bool,
    records: &mut IndexMap<String, RecordMeta>,
    evicted_no_edits: &IndexSet<String>,
    new_id: &str,
    new_line: &str,
) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    out.extend_from_slice(
        format!("{{\"version\":{CHANGES_VERSION},\"sessionId\":{},\"records\":[", json_stringify(&Value::String(session_id.to_owned()))).as_bytes(),
    );
    let mut src_file = match source_path {
        Some(path) if records.len() > usize::from(records.contains_key(new_id)) => Some(std::fs::File::open(path)?),
        _ => None,
    };
    let mut scratch = Vec::new();
    for (i, (rec_id, meta)) in records.iter_mut().enumerate() {
        if i > 0 {
            out.push(b',');
        }
        let new_offset = out.len() as u64;
        if rec_id == new_id {
            out.extend_from_slice(new_line.as_bytes());
            meta.offset = new_offset;
            meta.bytes = new_line.len();
        } else {
            let file = src_file.as_mut().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "missing source changes file during compaction"))?;
            file.seek(SeekFrom::Start(meta.offset))?;
            scratch.resize(meta.bytes, 0);
            file.read_exact(&mut scratch)?;
            if !source_stored || scratch.iter().any(|&b| b == b'\n' || b == b'\r') {
                let parsed: Value = serde_json::from_slice(&scratch).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                let normalized = json_stringify(&parsed);
                out.extend_from_slice(normalized.as_bytes());
                meta.offset = new_offset;
                meta.bytes = normalized.len();
                if meta.has_recovery_blobs {
                    let (rel, len) = recovery_span_in_slice(normalized.as_bytes());
                    meta.recovery_rel = rel;
                    meta.recovery_len = len;
                }
            } else {
                out.extend_from_slice(&scratch);
                meta.offset = new_offset;
            }
        }
    }
    out.push(b']');
    if !evicted_no_edits.is_empty() {
        let ids = Value::Array(evicted_no_edits.iter().cloned().map(Value::String).collect());
        out.extend_from_slice(b",\"evictedNoEdits\":");
        out.extend_from_slice(json_stringify(&ids).as_bytes());
    }
    out.push(b'}');
    Ok(out)
}

fn record_meta_for_line(record: &Obj, line: &str, session_id: &str) -> RecordMeta {
    let parsed_recovery = crate::turn_review::recovery::record_turn_recovery(record);
    let has_recovery_blobs = parsed_recovery.as_ref().is_some_and(recovery_has_stored_blobs);
    let (recovery_rel, recovery_len) = if has_recovery_blobs { recovery_span_in_slice(line.as_bytes()) } else { (0, 0) };
    RecordMeta {
        offset: 0,
        bytes: line.len(),
        created_at: created_at(record),
        kind: record_kind_of(obj_str(record, "kind")),
        has_files: record.get("files").and_then(Value::as_array).is_some_and(|a| !a.is_empty()),
        has_outside: record.get("outside").and_then(Value::as_array).is_some_and(|a| !a.is_empty()),
        has_undo: has_undo_record(record),
        is_no_edit: is_no_edit_record(record, session_id),
        has_recovery_blobs,
        recovery_rel,
        recovery_len,
    }
}

fn quarantine_backup_path(path: &Path, reason: UninterpretableReason, now_ms: f64) -> io::Result<PathBuf> {
    let parent = path.parent().ok_or_else(|| io::Error::other("changes file has no parent directory"))?;
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("changes.jsonl");
    let ts = if now_ms.is_finite() && now_ms > 0.0 { now_ms as u64 } else { 0 };
    let tag = match reason {
        UninterpretableReason::UnsupportedVersion(v) => format!("v{v}"),
        UninterpretableReason::SessionMismatch => "mismatch".to_owned(),
        UninterpretableReason::Damaged => "unreadable".to_owned(),
    };
    let mut candidate = parent.join(format!("{file_name}.{tag}-{ts}.bak"));
    let mut seq: u32 = 1;
    while candidate.exists() {
        candidate = parent.join(format!("{file_name}.{tag}-{ts}-{seq}.bak"));
        seq = seq.saturating_add(1);
    }
    Ok(candidate)
}

/// Move an unreadable or unknown-version changes file aside under a distinct non-colliding `.bak`
/// name in the same directory before writing a new file, and log the preservation.
fn quarantine_uninterpretable_file(path: &Path, reason: UninterpretableReason, now_ms: f64) -> io::Result<PathBuf> {
    let candidate = quarantine_backup_path(path, reason, now_ms)?;
    std::fs::rename(path, &candidate)?;
    let reason_desc = match reason {
        UninterpretableReason::UnsupportedVersion(v) => format!("unsupported format version {v}"),
        UninterpretableReason::SessionMismatch => "sessionId mismatch".to_owned(),
        UninterpretableReason::Damaged => "unreadable/corrupt content".to_owned(),
    };
    eprintln!("[turn-review] preserved unreadable change history ({reason_desc}): moved {} to {}", path.display(), candidate.display());
    Ok(candidate)
}

/// Copy a damaged-base changes file to a quarantine `.bak` path before compacting it from salvaged
/// delta lines so the original bytes are preserved without dropping the live file mid-rewrite.
fn backup_damaged_base_file(path: &Path, now_ms: f64) -> io::Result<PathBuf> {
    let candidate = quarantine_backup_path(path, UninterpretableReason::Damaged, now_ms)?;
    std::fs::copy(path, &candidate)?;
    eprintln!("[turn-review] preserved damaged-base change history before compaction: copied {} to {}", path.display(), candidate.display());
    Ok(candidate)
}

/// Store one turn's `record` (replacing `prior_bytes` of its checkpoint's earlier one) and evict
/// `evict`: appended to the file, or the file rewritten when it holds no valid state yet or its
/// dead bytes outgrew the live ones. The cached index follows this process's own verified write
/// under the session's cross-process lock, so the next read rescans nothing.
#[allow(clippy::too_many_arguments)]
fn store_change_record(
    fs: &dyn BlockingFs,
    ctx: &Ctx,
    existing_path: Option<&Path>,
    existing_identity: Option<&FileIdentity>,
    state: &ChangeIndex,
    record: Obj,
    prior_bytes: usize,
    evict: Vec<(String, usize)>,
    remove_legacy: bool,
    now_ms: f64,
) -> io::Result<SharedRecord> {
    let id = obj_str(&record, "checkpointId").to_owned();
    let line = json_stringify(&Value::Object(record.clone()));
    let rec_bytes = line.len();
    let evicted_bytes: usize = evict.iter().map(|(_, size)| *size).fold(0usize, usize::saturating_add);
    let live = state.live.saturating_sub(prior_bytes.saturating_add(evicted_bytes)).saturating_add(rec_bytes);
    let dead = state.dead.saturating_add(prior_bytes).saturating_add(evicted_bytes);
    let new_meta = record_meta_for_line(&record, &line, &ctx.id);
    let stored: SharedRecord = Arc::new(record);
    let mut records = state.records.clone();
    let mut evicted_no_edits = state.evicted_no_edits.clone();
    let mut newly_evicted_no_edits: Vec<String> = Vec::new();
    for (gone, _) in &evict {
        if let Some(old) = records.shift_remove(gone)
            && old.is_no_edit
        {
            evicted_no_edits.insert(gone.clone());
            newly_evicted_no_edits.push(gone.clone());
        }
    }
    evicted_no_edits.shift_remove(&id);
    records.insert(id.clone(), new_meta);
    ctx.cache().forget(&ctx.id);
    if !state.stored || dead > (live / 2).max(COMPACT_DEAD_FLOOR_BYTES) {
        let out = build_compacted_file(&ctx.id, existing_path, state.stored, &mut records, &evicted_no_edits, &id, &line)?;
        if state.damaged_base
            && let Some(path) = existing_path
        {
            backup_damaged_base_file(path, now_ms)?;
        }
        fs.write_atomic(&ctx.jsonl, &out, false, true)?;
        // The previous format's file is superseded only when migrating/compacting readable history;
        // if an uninterpretable or damaged-base `.jsonl` was backed up, leave any legacy file intact.
        if remove_legacy && (!state.damaged_base || existing_path == Some(ctx.legacy.as_path())) {
            fs.remove(&ctx.legacy)?;
        }
        if let Some(after_id) = identity_of_path(&ctx.jsonl)
            && after_id.size == out.len() as u64
        {
            let new_live = records.values().map(|m| m.bytes).fold(0usize, usize::saturating_add);
            let next = ChangeIndex {
                records,
                evicted_no_edits,
                live: new_live,
                dead: 0,
                stored: true,
                damaged_base: false,
                file_size: after_id.size,
                cached_recovery_bytes: std::sync::OnceLock::new(),
            };
            ctx.cache().put(&ctx.id, after_id, Arc::new(next));
        }
        return Ok(stored);
    }
    // One line, one write: the record and its evictions become visible together or (a torn last
    // line is skipped on read) not at all. The line is read back, and an upsert that cannot show
    // its whole line in the file fails (and cuts it away) instead of reporting success.
    let ids = Value::Array(evict.iter().map(|(gone, _)| Value::String(gone.clone())).collect());
    const PUT_PREFIX: &str = "\n{\"put\":";
    let text = if newly_evicted_no_edits.is_empty() {
        format!("{PUT_PREFIX}{line},\"evict\":{}}}", json_stringify(&ids))
    } else {
        let no_edit_ids = Value::Array(newly_evicted_no_edits.into_iter().map(Value::String).collect());
        format!("{PUT_PREFIX}{line},\"evictNoEdits\":{},\"evict\":{}}}", json_stringify(&no_edit_ids), json_stringify(&ids))
    };
    let done = fs.append_verified(&ctx.jsonl, text.as_bytes())?;
    // Advance the cached index in place ONLY for this process's own verified append to the exact
    // same underlying file generation; any discrepancy leaves the cache empty for a full rescan.
    if done.prior_size == state.file_size
        && done.stamp.size == state.file_size + text.len() as u64
        && let Some(prev_id) = existing_identity
        && let Some(after_id) = identity_of_path(&ctx.jsonl)
        && after_id.size == done.stamp.size
        && prev_id.same_underlying_file(&after_id)
    {
        if let Some(entry) = records.get_mut(&id) {
            entry.offset = done.prior_size + PUT_PREFIX.len() as u64;
        }
        let next = ChangeIndex {
            records,
            evicted_no_edits,
            live,
            dead,
            stored: true,
            damaged_base: false,
            file_size: after_id.size,
            cached_recovery_bytes: std::sync::OnceLock::new(),
        };
        ctx.cache().put(&ctx.id, after_id, Arc::new(next));
    }
    Ok(stored)
}

/// The record the next freeze of a turn stores: every file `applied`; a file the user had already
/// undone and that the new net diff no longer contains keeps its `reverted` entry, so Reapply
/// survives a re-seal.
fn candidate_of(prior: Option<&Obj>, checkpoint_id: &str, next: &Obj) -> Obj {
    let mut files: Vec<Obj> = obj_list(next, "files")
        .into_iter()
        .map(|mut file| {
            file.insert("state".into(), Value::String("applied".into()));
            file
        })
        .collect();
    let present: Vec<String> = files.iter().map(|f| root_key(obj_str(f, "path"))).collect();
    for file in prior.map(|p| obj_list(p, "files")).unwrap_or_default() {
        if obj_str(&file, "state") == "reverted" && !present.contains(&root_key(obj_str(&file, "path"))) {
            files.push(file);
        }
    }
    files.sort_by(|l, r| cmp_change_path(obj_str(l, "path"), obj_str(r, "path")));
    let kind = match clean(obj_str(next, "kind")) {
        "" => "git",
        other => other,
    };
    let mut candidate = Obj::new();
    candidate.insert("checkpointId".into(), Value::String(checkpoint_id.to_owned()));
    candidate.insert("kind".into(), Value::String(kind.to_owned()));
    candidate.insert("root".into(), Value::String(clean(obj_str(next, "root")).to_owned()));
    candidate.insert("agents".into(), Value::Array(next.get("agents").and_then(Value::as_array).cloned().unwrap_or_default()));
    // `own`: each file's patch is the session's own tool writes (first before to last after,
    // raw bytes) and its counts their summed deltas; an older record without it holds the net
    // worktree diff and counts.
    if !clean(obj_str(next, "counts")).is_empty() {
        candidate.insert("counts".into(), Value::String(clean(obj_str(next, "counts")).to_owned()));
    }
    candidate.insert("files".into(), Value::Array(files.iter().cloned().map(Value::Object).collect()));
    // View-only worktree changes outside file tools (shell commands or concurrent external edits):
    // kept out of `files` so Undo/Reapply stays scoped to replayable tool edits.
    let owned_keys: Vec<String> = files.iter().flat_map(|f| [obj_str(f, "path"), obj_str(f, "oldPath")]).filter(|p| !p.is_empty()).map(root_key).collect();
    let mut worktree: Vec<Obj> = obj_list(next, "worktree")
        .into_iter()
        .filter(|f| {
            let p = obj_str(f, "path");
            let o = obj_str(f, "oldPath");
            !p.is_empty() && !owned_keys.contains(&root_key(p)) && (o.is_empty() || !owned_keys.contains(&root_key(o)))
        })
        .collect();
    worktree.sort_by(|l, r| cmp_change_path(obj_str(l, "path"), obj_str(r, "path")));
    if !worktree.is_empty() {
        candidate.insert("worktree".into(), Value::Array(worktree.into_iter().map(Value::Object).collect()));
    }
    // View-only edits outside the root of a Git turn: never undone or replayed, listed only by
    // the session review.
    let outside = next.get("outside").and_then(Value::as_array).cloned().unwrap_or_default();
    if !outside.is_empty() {
        candidate.insert("outside".into(), Value::Array(outside));
    }
    // State-comparison turn recovery record (preserving reverted states across a re-seal).
    if let Some(mut next_rec) = crate::turn_review::recovery::record_turn_recovery(next) {
        if let Some(prior_rec) = prior.and_then(crate::turn_review::recovery::record_turn_recovery) {
            for prior_entry in prior_rec.paths {
                if prior_entry.state == "reverted" {
                    let key = root_key(&prior_entry.rel_path);
                    if let Some(cur) = next_rec.paths.iter_mut().find(|p| root_key(&p.rel_path) == key) {
                        cur.state = "reverted".to_owned();
                        if cur.reapply_blob.is_none() {
                            cur.reapply_blob = prior_entry.reapply_blob;
                        }
                    } else {
                        next_rec.paths.push(prior_entry);
                    }
                }
            }
        }
        candidate.insert("recovery".into(), crate::turn_review::recovery::turn_recovery_to_value(&next_rec));
    } else if let Some(prior_val) = prior.and_then(|p| p.get("recovery")) {
        candidate.insert("recovery".into(), prior_val.clone());
    }
    candidate
}

fn number(record: &Obj, key: &str) -> f64 {
    let n = obj_f64(record, key);
    if n.is_nan() { 0.0 } else { n }
}

fn upsert_sync(fs: &dyn BlockingFs, ctx: &Ctx, checkpoint_id: &str, next: &Obj, now: f64) -> io::Result<(Record, bool, Vec<Record>)> {
    let mut remove_legacy = true;
    let existing = match load_coherent_scan_under_lock(ctx)? {
        LockedLoad::Ready { path, identity, index } => Some((path, identity, index)),
        LockedLoad::Missing => None,
        LockedLoad::Uninterpretable { path, reason } => {
            // Never overwrite unreadable or unknown-version history: move it aside under a
            // distinct `.bak` name before writing a fresh file, and leave any legacy file intact.
            quarantine_uninterpretable_file(&path, reason, now)?;
            ctx.cache().forget(&ctx.id);
            remove_legacy = false;
            None
        }
    };
    let state = existing.as_ref().map(|(_, _, idx)| idx.clone()).unwrap_or_default();
    let existing_path = existing.as_ref().map(|(p, _, _)| p.as_path());
    let existing_identity = existing.as_ref().map(|(_, id, _)| id);
    let prior_meta = state.records.get(checkpoint_id).copied();
    let prior_record = match (existing_path, prior_meta) {
        (Some(path), Some(meta)) => std::fs::File::open(path).ok().and_then(|mut f| read_record_at(&mut f, &meta, checkpoint_id)),
        _ => None,
    };
    let candidate = candidate_of(prior_record.as_ref(), checkpoint_id, next);
    if let Some(prior) = &prior_record
        && change_content(prior) == change_content(&candidate)
    {
        return Ok((prior.clone(), false, Vec::new()));
    }
    let mut record = candidate;
    record.insert("revision".into(), mixdog_js::json_number(prior_record.as_ref().map_or(0.0, |p| number(p, "revision")) + 1.0));
    let created = prior_record.as_ref().map_or(0.0, |p| number(p, "createdAt"));
    record.insert("createdAt".into(), mixdog_js::json_number(if created != 0.0 { created } else { now }));
    record.insert("updatedAt".into(), mixdog_js::json_number(now));
    let prior_bytes = prior_meta.map_or(0, |e| e.bytes);
    let (record, evict) = bound_change_record(&state, record, prior_bytes);
    let evicted_records: Vec<Record> = if evict.is_empty() {
        Vec::new()
    } else if let Some(path) = existing_path
        && let Ok(mut file) = std::fs::File::open(path)
    {
        evict.iter().filter_map(|(id, _)| state.records.get(id).and_then(|meta| read_record_at(&mut file, meta, id))).collect()
    } else {
        Vec::new()
    };
    let stored = store_change_record(fs, ctx, existing_path, existing_identity, &state, record, prior_bytes, evict, remove_legacy, now)?;
    Ok(((*stored).clone(), true, evicted_records))
}

fn update_sync(fs: &dyn BlockingFs, ctx: &Ctx, checkpoint_id: &str, mutate: impl FnOnce(&Record) -> Option<Vec<Obj>>, now: f64) -> io::Result<Option<Record>> {
    let LockedLoad::Ready { path, identity, index: state } = load_coherent_scan_under_lock(ctx)? else { return Ok(None) };
    let Some(&prior_meta) = state.records.get(checkpoint_id) else { return Ok(None) };
    let Some(prior_record) = std::fs::File::open(&path).ok().and_then(|mut f| read_record_at(&mut f, &prior_meta, checkpoint_id)) else {
        return Ok(None);
    };
    let Some(files) = mutate(&prior_record) else { return Ok(Some(prior_record)) };
    let mut record = prior_record;
    record.insert("files".into(), Value::Array(files.into_iter().map(Value::Object).collect()));
    record.insert("revision".into(), mixdog_js::json_number(number(&record, "revision") + 1.0));
    record.insert("updatedAt".into(), mixdog_js::json_number(now));
    let stored = store_change_record(fs, ctx, Some(&path), Some(&identity), &state, record, prior_meta.bytes, Vec::new(), true, now)?;
    Ok(Some((*stored).clone()))
}

fn update_record_sync(fs: &dyn BlockingFs, ctx: &Ctx, checkpoint_id: &str, mutate: impl FnOnce(&mut Obj) -> bool, now: f64) -> io::Result<Option<Record>> {
    let LockedLoad::Ready { path, identity, index: state } = load_coherent_scan_under_lock(ctx)? else { return Ok(None) };
    let Some(&prior_meta) = state.records.get(checkpoint_id) else { return Ok(None) };
    let Some(mut record) = std::fs::File::open(&path).ok().and_then(|mut f| read_record_at(&mut f, &prior_meta, checkpoint_id)) else {
        return Ok(None);
    };
    if !mutate(&mut record) {
        return Ok(Some(record));
    }
    record.insert("revision".into(), mixdog_js::json_number(number(&record, "revision") + 1.0));
    record.insert("updatedAt".into(), mixdog_js::json_number(now));
    let stored = store_change_record(fs, ctx, Some(&path), Some(&identity), &state, record, prior_meta.bytes, Vec::new(), true, now)?;
    Ok(Some((*stored).clone()))
}

fn clear_sync(fs: &dyn BlockingFs, ctx: &Ctx) -> io::Result<usize> {
    let count = match load_coherent_scan_under_lock(ctx) {
        Ok(LockedLoad::Ready { index, .. }) => index.records.len(),
        Ok(LockedLoad::Missing | LockedLoad::Uninterpretable { .. }) | Err(_) => 0,
    };
    let removed = fs.remove(&ctx.jsonl).and_then(|()| fs.remove(&ctx.legacy));
    ctx.cache().forget(&ctx.id);
    removed?;
    Ok(count)
}

impl Store {
    fn changes_ctx(&self, id: &str) -> Ctx {
        Ctx { id: id.to_owned(), jsonl: self.changes_path(id), legacy: self.legacy_changes_path(id), cache: self.cache.clone() }
    }

    async fn read_job<R: Send + 'static>(&self, job: impl FnOnce(&dyn ReadFs) -> R + Send + 'static) -> io::Result<R> {
        let slot: Arc<Mutex<Option<R>>> = Arc::new(Mutex::new(None));
        let put = slot.clone();
        self.disk.blocking_read(Box::new(move |fs| *put.lock().unwrap_or_else(|e| e.into_inner()) = Some(job(fs)))).await?;
        let taken = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        taken.ok_or_else(|| io::Error::other("file job did not run"))
    }

    /// Runs `job` with every other writer of the session's changes files held off: the file lock
    /// `changes/<hash>.lock`, the one Node takes.
    async fn locked_job<R: Send + 'static>(&self, id: &str, job: impl FnOnce(&dyn BlockingFs) -> R + Send + 'static) -> io::Result<R> {
        let slot: Arc<Mutex<Option<R>>> = Arc::new(Mutex::new(None));
        let put = slot.clone();
        let lock = self.changes_root().join(session_hash(id));
        self.disk.blocking(Some((&lock, CHANGES_LOCK_WAIT)), Box::new(move |fs| *put.lock().unwrap_or_else(|e| e.into_inner()) = Some(job(fs)))).await?;
        let taken = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        taken.ok_or_else(|| io::Error::other("file job did not run"))
    }

    async fn prepare_changes_dir(&self) -> io::Result<bool> {
        self.disk.create_dir_all(&self.changes_root()).await?;
        let sweep = {
            let mut done = self.sweep_done.lock().unwrap_or_else(|e| e.into_inner());
            let first = !done.1;
            done.1 = true;
            first
        };
        if sweep {
            self.sweep_directory(&self.changes_root(), CHANGE_RECORD_TTL_MS, MAX_CHANGE_RECORD_FILES).await;
        }
        Ok(sweep)
    }

    /// Delete one session's change records (both formats); the number of turns they held.
    pub(super) async fn clear_change_records(&self, id: &str) -> io::Result<usize> {
        self.disk.create_dir_all(&self.changes_root()).await?;
        let ctx = self.changes_ctx(id);
        self.locked_job(id, move |fs| clear_sync(fs, &ctx)).await?
    }

    /// Upsert one turn's frozen changes and return both the stored record and any evicted turn
    /// records (plus whether a directory retention sweep ran) so callers can clean recovery assets
    /// tied to evicted checkpoints.
    pub async fn upsert_turn_change_record_with_evictions(&self, session_id: &str, next: &Obj) -> io::Result<(Option<Record>, Vec<Record>, bool)> {
        let id = clean(session_id).to_owned();
        let checkpoint_id = clean(obj_str(next, "checkpointId")).to_owned();
        if id.is_empty() || checkpoint_id.is_empty() {
            return Ok((None, Vec::new(), false));
        }
        let guard = self.chained(&format!("changes:{id}")).await;
        let result = async {
            let swept = self.prepare_changes_dir().await?;
            let (ctx, next, now) = (self.changes_ctx(&id), next.clone(), self.disk.now_ms());
            let (stored, wrote, evicted) = self.locked_job(&id, move |fs| upsert_sync(fs, &ctx, &checkpoint_id, &next, now)).await??;
            if wrote {
                // Any new turn record (Git or not) starts the history again.
                self.end_cleared_history(&id).await;
            }
            Ok((Some(stored), evicted, swept))
        }
        .await;
        drop(guard);
        result
    }

    /// Upsert one turn's frozen changes. Every file of the new freeze is `applied`; a file the
    /// user had already undone and that the new net diff no longer contains keeps its `reverted`
    /// entry, so Reapply survives a re-seal. The revision bumps only when the record actually
    /// changed. Resolves to the stored record.
    pub async fn upsert_turn_change_record(&self, session_id: &str, next: &Obj) -> io::Result<Option<Record>> {
        let (stored, _, _) = self.upsert_turn_change_record_with_evictions(session_id, next).await?;
        Ok(stored)
    }

    /// Collect all live recovery blob SHA-256 digests referenced by retained change records across
    /// every session on disk. Fail-closed: returns `None` if the directory cannot be listed, a
    /// concurrent temp rewrite is present, or any manifest file cannot be read or strictly parsed,
    /// so GC never treats an unknown/unreadable manifest as an empty live set.
    pub(crate) async fn collect_live_recovery_blobs(&self) -> Option<std::collections::HashSet<String>> {
        let changes_dir = self.changes_root();
        let res = self
            .read_job(move |fs| {
                let mut live_blobs = std::collections::HashSet::new();
                let entries = fs.list(&changes_dir).ok()?;
                for (name, is_file, _) in entries {
                    if !is_file || name.ends_with(".lock") {
                        continue;
                    }
                    if name.ends_with(".tmp") || name.contains(".tmp-") {
                        return None;
                    }
                    if !name.ends_with(".jsonl") && !name.ends_with(".json") {
                        continue;
                    }
                    let path = changes_dir.join(&name);
                    let bytes = fs.read(&path).ok()??;
                    let records = parse_changes_records_strict(&bytes)?;
                    for rec in records {
                        for sha in crate::turn_review::recovery::record_recovery_blob_digests(&rec)? {
                            live_blobs.insert(sha);
                        }
                    }
                }
                Some(live_blobs)
            })
            .await;
        res.ok().flatten()
    }

    /// Apply `mutate(record)` (returning the next files, or `None` for no change) and bump the
    /// revision. Serialized with every other write of the session.
    pub async fn update_turn_change_record(
        &self,
        session_id: &str,
        checkpoint_id: &str,
        mutate: impl FnOnce(&Record) -> Option<Vec<Obj>> + Send + 'static,
    ) -> io::Result<Option<Record>> {
        let id = clean(session_id).to_owned();
        let key = clean(checkpoint_id).to_owned();
        if id.is_empty() || key.is_empty() {
            return Ok(None);
        }
        let guard = self.chained(&format!("changes:{id}")).await;
        let result = async {
            self.prepare_changes_dir().await?;
            let (ctx, now) = (self.changes_ctx(&id), self.disk.now_ms());
            self.locked_job(&id, move |fs| update_sync(fs, &ctx, &key, mutate, now)).await?
        }
        .await;
        drop(guard);
        result
    }

    /// Apply `mutate(record)` (returning `true` when the record changed) and bump the revision.
    /// Serialized with every other write of the session.
    pub async fn update_turn_change_record_obj(
        &self,
        session_id: &str,
        checkpoint_id: &str,
        mutate: impl FnOnce(&mut Obj) -> bool + Send + 'static,
    ) -> io::Result<Option<Record>> {
        let id = clean(session_id).to_owned();
        let key = clean(checkpoint_id).to_owned();
        if id.is_empty() || key.is_empty() {
            return Ok(None);
        }
        let guard = self.chained(&format!("changes:{id}")).await;
        let result = async {
            self.prepare_changes_dir().await?;
            let (ctx, now) = (self.changes_ctx(&id), self.disk.now_ms());
            self.locked_job(&id, move |fs| update_record_sync(fs, &ctx, &key, mutate, now)).await?
        }
        .await;
        drop(guard);
        result
    }

    /// Executes a change-record read with structural termination (no arbitrary retry cap):
    /// 1. Unlocked fast path on the interactive lane: tries the cached index (if any) and, if that
    ///    raced or missed, one unlocked cold scan + read. For an unchanged file this always ends
    ///    in one pass because `FileIdentity` compares exact OS handle metadata against itself.
    /// 2. If a concurrent writer mutated the file mid-read, escalates once to `changes/<hash>.lock`
    ///    where compliant writers (this process, other cores, Node) are serialized out.
    /// 3. If the lock cannot be acquired or an unlocked external mutator races even under the lock,
    ///    falls back to one single-pass full parse of the open file handle without publishing an
    ///    unverified index — never returning a missing record for a checkpoint that existed throughout.
    async fn coherent_read<T, Indexed, Fallback>(&self, id: &str, indexed: Indexed, fallback: Fallback) -> T
    where
        T: Send + 'static,
        Indexed: Fn(&Ctx, bool) -> ReadPass<T> + Clone + Send + 'static,
        Fallback: Fn(&Ctx) -> T + Send + Sync + 'static,
    {
        let ctx = self.changes_ctx(id);
        let ctx1 = ctx.clone();
        let idx1 = indexed.clone();
        let stage1 = self
            .read_job(move |_fs| match idx1(&ctx1, false) {
                ReadPass::Done(v) => ReadPass::Done(v),
                ReadPass::Raced => idx1(&ctx1, true),
            })
            .await;
        if let Ok(ReadPass::Done(v)) = stage1 {
            return v;
        }

        let ctx2 = ctx.clone();
        let idx2 = indexed;
        if let Ok(ReadPass::Done(v)) = self.locked_job(id, move |_fs| idx2(&ctx2, false)).await {
            return v;
        }

        let ctx3 = ctx.clone();
        let fb = Arc::new(fallback);
        let fb_job = fb.clone();
        self.read_job(move |_fs| {
            ctx3.cache().forget(&ctx3.id);
            fb_job(&ctx3)
        })
        .await
        .unwrap_or_else(|_| fb(&ctx))
    }

    /// One turn's change record by its exact checkpoint id; never a fallback.
    pub async fn load_turn_change_record(&self, session_id: &str, checkpoint_id: &str) -> Option<Record> {
        let id = clean(session_id);
        let key = clean(checkpoint_id);
        if id.is_empty() || key.is_empty() {
            return None;
        }
        let key_idx = key.to_owned();
        let key_fb = key.to_owned();
        self.coherent_read(
            id,
            move |ctx, force| try_read_one_record(ctx, &key_idx, force),
            move |ctx| full_parse_single_pass(ctx).and_then(|mut parsed| parsed.records.shift_remove(&key_fb).map(|(rec, _)| rec)),
        )
        .await
    }

    /// True when `checkpoint_id` was previously stored with no file edits for `session_id` and
    /// later evicted under the session's byte budget.
    pub async fn is_evicted_no_edit_checkpoint(&self, session_id: &str, checkpoint_id: &str) -> bool {
        let id = clean(session_id);
        let key = clean(checkpoint_id);
        if id.is_empty() || key.is_empty() {
            return false;
        }
        let key_idx = key.to_owned();
        let key_fb = key.to_owned();
        self.coherent_read(
            id,
            move |ctx, force| match try_read_index(ctx, force) {
                ReadPass::Done(idx) => ReadPass::Done(idx.is_some_and(|s| s.evicted_no_edits.contains(&key_idx))),
                ReadPass::Raced => ReadPass::Raced,
            },
            move |ctx| full_parse_single_pass(ctx).is_some_and(|p| p.evicted_no_edits.contains(&key_fb)),
        )
        .await
    }

    /// Every retained turn's change record of a session, oldest first.
    pub async fn load_turn_change_records(&self, session_id: &str) -> Arc<Vec<SharedRecord>> {
        let id = clean(session_id);
        if id.is_empty() {
            return Arc::new(Vec::new());
        }
        let mut records: Vec<SharedRecord> = self
            .coherent_read(
                id,
                |ctx, force| match try_read_all_records_file_order(ctx, force) {
                    ReadPass::Done(opt) => ReadPass::Done(opt.map(|(recs, _)| recs).unwrap_or_default()),
                    ReadPass::Raced => ReadPass::Raced,
                },
                |ctx| full_parse_single_pass(ctx).map(|p| p.records.into_values().map(|(r, _)| Arc::new(r)).collect()).unwrap_or_default(),
            )
            .await;
        records.sort_by(|l, r| created_at(l).partial_cmp(&created_at(r)).unwrap_or(std::cmp::Ordering::Equal));
        Arc::new(records)
    }

    /// The records as the one document of the previous format (file order).
    #[cfg(test)]
    pub(in crate::turn_review) async fn changes_document(&self, session_id: &str) -> Option<String> {
        let id = clean(session_id).to_owned();
        let (records, evicted_no_edits) = self
            .coherent_read(&id, try_read_all_records_file_order, |ctx| {
                full_parse_single_pass(ctx).map(|p| (p.records.into_values().map(|(r, _)| Arc::new(r)).collect(), p.evicted_no_edits))
            })
            .await?;
        Some(whole_file_from_records(&id, &records, &evicted_no_edits))
    }

    /// How many turn records the session retains; parses nothing once indexed.
    pub async fn count_turn_change_records(&self, session_id: &str) -> usize {
        let id = clean(session_id);
        if id.is_empty() {
            return 0;
        }
        self.coherent_read(
            id,
            |ctx, force| match try_read_index(ctx, force) {
                ReadPass::Done(idx) => ReadPass::Done(idx.map_or(0, |s| s.records.len())),
                ReadPass::Raced => ReadPass::Raced,
            },
            |ctx| full_parse_single_pass(ctx).map_or(0, |p| p.records.len()),
        )
        .await
    }

    /// Checkpoint id of the newest retained turn record (matching `load_turn_change_records().last()`),
    /// answered directly from the cached index with zero record reads.
    pub async fn latest_turn_change_checkpoint_id(&self, session_id: &str) -> Option<String> {
        let id = clean(session_id);
        if id.is_empty() {
            return None;
        }
        self.coherent_read(
            id,
            |ctx, force| match try_read_index(ctx, force) {
                ReadPass::Done(idx) => {
                    ReadPass::Done(idx.and_then(|s| latest_checkpoint_id_from_metas(s.records.iter().map(|(k, m)| (k.as_str(), m.created_at)))))
                }
                ReadPass::Raced => ReadPass::Raced,
            },
            |ctx| full_parse_single_pass(ctx).and_then(|p| latest_checkpoint_id_from_metas(p.records.iter().map(|(k, (_, m))| (k.as_str(), m.created_at)))),
        )
        .await
    }

    /// Total unique stored recovery blob bytes referenced by the session's retained change records,
    /// served from the index cache without reading or parsing patch payloads.
    pub async fn session_recovery_blob_bytes(&self, session_id: &str) -> u64 {
        let id = clean(session_id);
        if id.is_empty() {
            return 0;
        }
        self.coherent_read(id, try_read_session_recovery_blob_bytes, |ctx| {
            let Some(parsed) = full_parse_single_pass(ctx) else { return 0 };
            let mut recs: Vec<(usize, Obj, f64)> =
                parsed.records.into_values().enumerate().filter(|(_, (_, m))| m.has_recovery_blobs).map(|(i, (r, m))| (i, r, m.created_at)).collect();
            recs.sort_by(|l, r| l.2.partial_cmp(&r.2).unwrap_or(std::cmp::Ordering::Equal).then_with(|| l.0.cmp(&r.0)));
            let mut seen: HashMap<String, u64> = HashMap::new();
            for (_, rec, _) in recs {
                if let Some(tr) = crate::turn_review::recovery::record_turn_recovery(&rec) {
                    accumulate_recovery_blobs(&mut seen, &tr);
                }
            }
            seen.values().copied().fold(0u64, u64::saturating_add)
        })
        .await
    }

    /// Stream retained change records matching `predicate` in `createdAt`-sorted order (tie-broken by
    /// file order), reading one record at a time without materializing the session's full history.
    pub(in crate::turn_review) async fn stream_turn_change_records_where<S, R, P, V>(&self, session_id: &str, init: R, predicate: P, visit: V) -> S
    where
        S: Send + 'static,
        R: Fn() -> S + Send + Sync + 'static,
        P: Fn(&RecordIndexMeta) -> bool + Send + Sync + 'static,
        V: Fn(&mut S, &Record) + Send + Sync + 'static,
    {
        let id = clean(session_id);
        if id.is_empty() {
            return init();
        }
        let init = Arc::new(init);
        let predicate = Arc::new(predicate);
        let visit = Arc::new(visit);
        let (init_idx, pred_idx, visit_idx) = (init.clone(), predicate.clone(), visit.clone());
        self.coherent_read(
            id,
            move |ctx, force| try_stream_records_matching(ctx, force, init_idx.as_ref(), pred_idx.as_ref(), visit_idx.as_ref()),
            move |ctx| {
                let mut acc = init();
                let Some(parsed) = full_parse_single_pass(ctx) else { return acc };
                let mut matched: Vec<(usize, Obj, f64)> =
                    parsed.records.into_values().enumerate().filter(|(_, (_, m))| predicate(&m.index_meta())).map(|(i, (r, m))| (i, r, m.created_at)).collect();
                matched.sort_by(|l, r| l.2.partial_cmp(&r.2).unwrap_or(std::cmp::Ordering::Equal).then_with(|| l.0.cmp(&r.0)));
                for (_, rec, _) in matched {
                    visit(&mut acc, &rec);
                }
                acc
            },
        )
        .await
    }

    #[cfg(test)]
    pub(in crate::turn_review) fn cached_index_stats(&self) -> (usize, usize) {
        let cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        (cache.cached_sessions(), cache.resident_bytes())
    }

    #[cfg(test)]
    pub(in crate::turn_review) fn scan_transient_stats(path: &Path, session_id: &str) -> io::Result<(usize, usize)> {
        let mut file = std::fs::File::open(path)?;
        let outcome = scan_changes_file(&mut file, session_id, true)?;
        Ok((outcome.peak_line_buf_bytes, outcome.max_record_bytes))
    }

    #[cfg(test)]
    pub(in crate::turn_review) fn set_scan_race_hooks(&self, hooks: ScanRaceHooks) {
        self.cache.lock().unwrap_or_else(|e| e.into_inner()).race_hooks = hooks;
    }

    /// Reference full-parse of a changes file (matching HEAD's `parse_changes` plus `evictedNoEdits`
    /// / `evictNoEdits` support) for parity tests comparing the streaming indexer against full parse.
    #[cfg(test)]
    pub(in crate::turn_review) fn full_parse_reference(bytes: &[u8], session_id: &str) -> io::Result<Option<(Vec<Record>, Vec<String>, usize, usize)>> {
        let cut = bytes.iter().position(|b| *b == b'\n');
        let base: Raw = serde_json::from_slice(&bytes[..cut.unwrap_or(bytes.len())]).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        if base.get("version").and_then(|v| v.get().trim().parse::<u64>().ok()) != Some(CHANGES_VERSION) {
            return Ok(None);
        }
        if base.get("sessionId").and_then(|v| serde_json::from_str::<String>(v.get()).ok()).as_deref() != Some(session_id) {
            return Ok(None);
        }
        let Some(raws) = base.get("records").and_then(|v| serde_json::from_str::<Vec<Box<RawValue>>>(v.get()).ok()) else {
            return Ok(None);
        };
        let mut records: IndexMap<String, (Obj, usize, bool)> = IndexMap::new();
        for raw in &raws {
            if let Some((id, record)) = record_of(raw.get()) {
                let no_edit = is_no_edit_record(&record, session_id);
                records.insert(id, (record, raw.get().len(), no_edit));
            }
        }
        let mut evicted_no_edits: IndexSet<String> = IndexSet::new();
        if let Some(evicted) = base.get("evictedNoEdits").and_then(|v| serde_json::from_str::<Vec<Value>>(v.get()).ok()) {
            for gone in evicted.iter().filter_map(Value::as_str) {
                if !gone.is_empty() && !records.contains_key(gone) {
                    evicted_no_edits.insert(gone.to_owned());
                }
            }
        }
        let mut live: usize = records.values().map(|(_, b, _)| *b).fold(0usize, usize::saturating_add);
        let mut dead: usize = 0;
        if let Some(cut) = cut {
            for line in bytes[cut + 1..].split(|b| *b == b'\n') {
                if line.is_empty() {
                    continue;
                }
                let Ok(item) = serde_json::from_slice::<Raw>(line) else { continue };
                let Some(put) = item.get("put") else { continue };
                let Some((id, record)) = record_of(put.get()) else { continue };
                let Some(evict) = item.get("evict").and_then(|v| serde_json::from_str::<Vec<Value>>(v.get()).ok()) else { continue };
                for gone in evict.iter().filter_map(Value::as_str) {
                    if let Some((_, old_bytes, old_no_edit)) = records.shift_remove(gone) {
                        live = live.saturating_sub(old_bytes);
                        dead = dead.saturating_add(old_bytes);
                        if old_no_edit {
                            evicted_no_edits.insert(gone.to_owned());
                        }
                    }
                }
                if let Some(list) = item.get("evictNoEdits").and_then(|v| serde_json::from_str::<Vec<Value>>(v.get()).ok()) {
                    for gone in list.iter().filter_map(Value::as_str) {
                        if !gone.is_empty() && !records.contains_key(gone) {
                            evicted_no_edits.insert(gone.to_owned());
                        }
                    }
                }
                if let Some((_, old_bytes, _)) = records.get(&id) {
                    live = live.saturating_sub(*old_bytes);
                    dead = dead.saturating_add(*old_bytes);
                }
                let put_bytes = put.get().len();
                live = live.saturating_add(put_bytes);
                evicted_no_edits.shift_remove(&id);
                let no_edit = is_no_edit_record(&record, session_id);
                records.insert(id, (record, put_bytes, no_edit));
            }
        }
        let mut out: Vec<Record> = records.into_values().map(|(r, _, _)| r).collect();
        out.sort_by(|l, r| created_at(l).partial_cmp(&created_at(r)).unwrap_or(std::cmp::Ordering::Equal));
        Ok(Some((out, evicted_no_edits.into_iter().collect(), live, dead)))
    }
}

#[cfg(test)]
mod cache_tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use super::ChangeCache;
    use super::ChangeIndex;
    use super::FileIdentity;
    use super::RecordMeta;

    fn id_of(name: &str, size: u64) -> FileIdentity {
        FileIdentity {
            path: PathBuf::from(name),
            size,
            modified: None,
            #[cfg(unix)]
            dev: 1,
            #[cfg(unix)]
            ino: 1,
            #[cfg(unix)]
            ctime: (0, 0),
            #[cfg(windows)]
            win_id: None,
        }
    }

    fn index_with(file_size: u64, turns: usize) -> Arc<ChangeIndex> {
        let mut idx = ChangeIndex { stored: true, file_size, ..ChangeIndex::default() };
        for i in 0..turns {
            idx.records.insert(
                format!("cp-{i:04}"),
                RecordMeta {
                    offset: (i * 1024) as u64,
                    bytes: 512,
                    created_at: i as f64,
                    kind: super::super::scan::RecordKind::Git,
                    has_files: true,
                    has_outside: false,
                    has_undo: true,
                    is_no_edit: false,
                    has_recovery_blobs: false,
                    recovery_rel: 0,
                    recovery_len: 0,
                },
            );
        }
        Arc::new(idx)
    }

    /// Two large sessions (50 MB and 40 MB on disk) keep their compact indexes simultaneously
    /// without evicting each other, and resident memory stays independent of on-disk size.
    #[test]
    fn two_large_sessions_stay_in_the_index_cache_without_thrashing() {
        let mut cache = ChangeCache::default();
        let id_a = id_of("a.jsonl", 50 * 1024 * 1024);
        let id_b = id_of("b.jsonl", 40 * 1024 * 1024);
        cache.put("a", id_a.clone(), index_with(50 * 1024 * 1024, 400));
        cache.put("b", id_b.clone(), index_with(40 * 1024 * 1024, 700));
        assert_eq!(cache.cached_sessions(), 2);
        assert!(cache.resident_bytes() < 512 * 1024, "index memory must stay tiny regardless of 90 MB on disk, got {}", cache.resident_bytes());
        assert!(cache.hit("a", &id_a).is_some());
        assert!(cache.hit("b", &id_b).is_some());
    }

    /// Pure LRU eviction bounds session count and resident index memory without any timer.
    #[test]
    fn index_cache_evicts_least_recently_used_under_session_and_byte_caps() {
        let mut cache = ChangeCache::default();
        let id_a = id_of("a.jsonl", 100);
        let id_b = id_of("b.jsonl", 100);
        let id_c = id_of("c.jsonl", 100);
        cache.put_bounded("a", id_a.clone(), index_with(100, 10), 2, 1024 * 1024);
        cache.put_bounded("b", id_b.clone(), index_with(100, 10), 2, 1024 * 1024);
        // Touch `a` so `b` becomes least recently used.
        assert!(cache.hit("a", &id_a).is_some());
        cache.put_bounded("c", id_c.clone(), index_with(100, 10), 2, 1024 * 1024);
        assert_eq!(cache.order, ["a", "c"]);
        assert!(cache.hit("b", &id_b).is_none());
    }

    /// Any identity change (including pure file growth without a known locked append) is a cache miss.
    #[test]
    fn index_cache_misses_on_any_identity_change() {
        let mut cache = ChangeCache::default();
        let gen1 = id_of("a.jsonl", 1000);
        let gen2_longer = id_of("a.jsonl", 2000);
        cache.put("a", gen1.clone(), index_with(1000, 5));
        assert!(cache.hit("a", &gen1).is_some());
        assert!(cache.hit("a", &gen2_longer).is_none());
        assert_eq!(cache.cached_sessions(), 0, "stale generation must be evicted on miss");
    }
}
