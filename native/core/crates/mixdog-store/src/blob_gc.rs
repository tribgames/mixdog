//! Safe mark-and-sweep reclamation for unreferenced Phase 1 JSON slot blobs (FORMAT.md §4.3).
//!
//! ## Soundness mechanisms
//! - **In-process concurrency (`blob_epoch`)**:
//!   1. Every `BlobStore::put_unlaned` acquires the digest's striped mutex (`PutLockGuard`) across `read_verified` +
//!      `publish`, and records the digest in the active collection's `protected` set (covering both new publications and
//!      dedupe hits whose mtime does not change).
//!   2. Every store writer that publishes slot blobs (`LogWriter::create`, `LogWriter::append`, `log_rewrite::plan_with`,
//!      `log_rewrite::build_with`) holds a `PinGuard` from before its first `put_unlaned` until after the frame/`intent`/
//!      `building` file is durable on disk. A pinned digest is never deleted; dropping a pin while a collection epoch is
//!      active also inserts the digest into that epoch's `protected` set, closing the `put`→`commit` gap with zero
//!      reliance on an age bound.
//!   3. Directory-moving store operations (`log_rewrite`, `log::repair_damage`) hold a `LayoutMutationGuard` that bumps a
//!      monotonic sequence before and after moving files across `sessions/`, `sessions-rewrite/`, and `quarantine/`. A
//!      scan that overlaps any layout mutation aborts and deletes nothing.
//! - **Cross-process writers**: `collect_blobs` requires an [`Ownership`] handle (`daemon-owner.lock`, LR §2.1) and calls
//!   `ownership.revalidate()` before scanning, after scanning, and before every `remove_file`.
//! - **Phase 1 scope**: only single-link (`nlink == 1`) regular files larger than `INLINE_MAX` whose bytes parse strictly
//!   (`deny_unknown_fields`) as a store-exclusive JSON slot schema (`CheckpointState`, non-empty `Vec<ReplacementEntry>`
//!   with object bodies, `HeaderChange`, or `ModelSwitchEntry`) are eligible; of the chosen blobs of a deleted session its
//!   header too. Non-JSON blobs (images, attachments) and untyped JSON slots are left untouched until their owners hold
//!   explicit references.
#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "blob GC file I/O runs only in maintenance lane jobs (lane proof arguments)")]

use std::collections::HashMap;
use std::collections::HashSet;
use std::fs::DirEntry;
use std::fs::File;
use std::fs::FileType;
use std::io;
use std::io::Read;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::OnceLock;
use std::sync::PoisonError;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

use mixdog_core_api::domain::ownership::Ownership;
use mixdog_protocol::INLINE_MAX;
use mixdog_protocol::MAX_BLOB_BYTES;
use mixdog_rt::CancellationToken;
use mixdog_rt::InLane;
use mixdog_rt::MaintenanceIo;

use crate::blobs::blob_root;
use crate::blobs::hex;
use crate::fsio::IoError;
use crate::fsio::IoOp;
use crate::fsio::err;
use crate::log_rewrite::REWRITE_DIR;
use crate::schema::bounded::Digest;
use crate::schema::checkpoint::CheckpointState;
use crate::schema::frame::LOG_FILE_PREFIX;
use crate::schema::migration::COMPLETE_PATH;
use crate::schema::migration::MANIFEST_PATH;
use crate::schema::migration::QUARANTINE_DIR;
use crate::schema::migration::STAGE_DIR;
use crate::schema::record::Header;
use crate::schema::record::HeaderChange;
use crate::schema::record::ModelSwitchEntry;
use crate::schema::record::ReplacementEntry;

/// 32-byte binary SHA-256 digest key.
type Key = [u8; 32];

const STRIPES: usize = 256;
const SCAN_CHUNK: usize = 64 * 1024;
const DIGEST_TOKEN_LEN: usize = 7 + 64; // "sha256:" + 64 lowercase hex
const SCAN_CARRY: usize = DIGEST_TOKEN_LEN - 1;
const MAX_WALK_DEPTH: usize = 32;

#[derive(Default)]
struct Stripe {
    /// Active `PinGuard` counts per digest (held across `put_unlaned` -> log/intent commit).
    pinned: HashMap<Key, u32>,
    /// The collection epoch `protected` belongs to.
    protected_epoch: u64,
    /// Digests touched by `put_unlaned`, `PinGuard::pin`, or `PinGuard::drop` during `protected_epoch`.
    protected: HashSet<Key>,
}

struct EpochState {
    collector: Mutex<()>,
    stripes: Vec<Mutex<Stripe>>,
    next_epoch: AtomicU64,
    active_epoch: AtomicU64,
    layout_active: AtomicU64,
    layout_seq: AtomicU64,
    work_seq: AtomicU64,
}

fn state() -> &'static EpochState {
    static STATE: OnceLock<EpochState> = OnceLock::new();
    STATE.get_or_init(|| EpochState {
        collector: Mutex::new(()),
        stripes: (0..STRIPES).map(|_| Mutex::default()).collect(),
        next_epoch: AtomicU64::new(1),
        active_epoch: AtomicU64::new(0),
        layout_active: AtomicU64::new(0),
        layout_seq: AtomicU64::new(0),
        work_seq: AtomicU64::new(0),
    })
}

fn stripe_index(key: &Key) -> usize {
    usize::from(key[0])
}

fn lock_stripe(key: &Key) -> MutexGuard<'static, Stripe> {
    state().stripes[stripe_index(key)].lock().unwrap_or_else(PoisonError::into_inner)
}

fn mark_protected(stripe: &mut Stripe, epoch: u64, key: Key) {
    if stripe.protected_epoch != epoch {
        stripe.protected.clear();
        stripe.protected_epoch = epoch;
    }
    stripe.protected.insert(key);
}

/// Held across `BlobStore::put_unlaned` (`read_verified` + `publish`) so a put (new or dedupe) and a
/// collection delete of the same digest never interleave.
pub(crate) struct PutLockGuard {
    _guard: MutexGuard<'static, Stripe>,
}

pub(crate) fn lock_for_put(digest: &Digest) -> PutLockGuard {
    let key = parse_hex_32(hex(digest)).expect("validated digest is 64 lowercase hex");
    let mut guard = lock_stripe(&key);
    let epoch = state().active_epoch.load(Ordering::SeqCst);
    if epoch != 0 {
        mark_protected(&mut guard, epoch, key);
    }
    PutLockGuard { _guard: guard }
}

/// Pins one or more digests from before `put_unlaned` until after the log frame or rewrite `intent`/`building`
/// file referencing them is durable on disk.
#[must_use = "drop only after the referencing record is durable on disk"]
pub(crate) struct PinGuard {
    keys: Vec<Key>,
}

impl PinGuard {
    pub(crate) fn new() -> Self {
        Self { keys: Vec::new() }
    }

    pub(crate) fn pin_one(&mut self, digest: &Digest) {
        let key = parse_hex_32(hex(digest)).expect("validated digest is 64 lowercase hex");
        let mut stripe = lock_stripe(&key);
        *stripe.pinned.entry(key).or_insert(0) += 1;
        let epoch = state().active_epoch.load(Ordering::SeqCst);
        if epoch != 0 {
            mark_protected(&mut stripe, epoch, key);
        }
        drop(stripe);
        self.keys.push(key);
    }
}

pub(crate) fn pin_digests<'a>(digests: impl IntoIterator<Item = &'a Digest>) -> PinGuard {
    let mut guard = PinGuard::new();
    for digest in digests {
        guard.pin_one(digest);
    }
    guard
}

impl Drop for PinGuard {
    fn drop(&mut self) {
        for key in &self.keys {
            let mut stripe = lock_stripe(key);
            let epoch = state().active_epoch.load(Ordering::SeqCst);
            if epoch != 0 {
                mark_protected(&mut stripe, epoch, *key);
            }
            if let Some(count) = stripe.pinned.get_mut(key) {
                *count -= 1;
                if *count == 0 {
                    stripe.pinned.remove(key);
                }
            }
        }
    }
}

/// Held across directory-moving operations (`log_rewrite`, `log::repair_damage`) so a concurrent blob scan
/// detects the move and aborts without deleting anything.
#[must_use = "drop only after the directory move completes"]
pub(crate) struct LayoutMutationGuard;

pub(crate) fn layout_mutation() -> LayoutMutationGuard {
    let s = state();
    s.layout_active.fetch_add(1, Ordering::SeqCst);
    s.layout_seq.fetch_add(1, Ordering::SeqCst);
    LayoutMutationGuard
}

impl Drop for LayoutMutationGuard {
    fn drop(&mut self) {
        let s = state();
        s.layout_seq.fetch_add(1, Ordering::SeqCst);
        s.layout_active.fetch_sub(1, Ordering::SeqCst);
    }
}

fn layout_snapshot_if_idle() -> Option<u64> {
    let s = state();
    let seq1 = s.layout_seq.load(Ordering::SeqCst);
    if s.layout_active.load(Ordering::SeqCst) != 0 {
        return None;
    }
    let seq2 = s.layout_seq.load(Ordering::SeqCst);
    (seq1 == seq2).then_some(seq1)
}

fn layout_unchanged(before: u64) -> bool {
    let s = state();
    s.layout_active.load(Ordering::SeqCst) == 0 && s.layout_seq.load(Ordering::SeqCst) == before
}

/// Records that an operation removed log references (session purge, sensitive rewrite finish, damage repair)
/// so the idle sweep's pacer knows new reclaimable blobs may exist.
pub fn note_reclaimable() {
    state().work_seq.fetch_add(1, Ordering::Release);
}

/// Monotonic count of reference-removing store operations in this process since startup.
pub fn reclaim_work_seq() -> u64 {
    state().work_seq.load(Ordering::Acquire)
}

/// RAII active collection epoch guard.
struct ActiveCollection {
    _collector: MutexGuard<'static, ()>,
    epoch: u64,
}

impl ActiveCollection {
    fn begin() -> Self {
        let s = state();
        let collector = s.collector.lock().unwrap_or_else(PoisonError::into_inner);
        let epoch = s.next_epoch.fetch_add(1, Ordering::SeqCst);
        s.active_epoch.store(epoch, Ordering::SeqCst);
        Self { _collector: collector, epoch }
    }
}

impl Drop for ActiveCollection {
    fn drop(&mut self) {
        state().active_epoch.store(0, Ordering::SeqCst);
    }
}

/// Reason a blob collection pass did not complete.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlobReapSkip {
    /// `<D>/migration/manifest.json` exists without `<D>/migration/complete.json`.
    MigrationIncomplete,
    /// A sensitive log rewrite or damage repair ran concurrently with the scan.
    ConcurrentMutation,
    /// The daemon no longer owns `<D>` (`daemon-owner.lock` fenced).
    OwnershipLost,
    /// Cancellation fired before or during the pass.
    Cancelled,
}

/// Outcome of one [`collect_blobs`] pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BlobReapReport {
    /// Present when the pass skipped or stopped early; `None` means the pass ran to completion.
    pub skipped: Option<BlobReapSkip>,
    /// Unreferenced Phase 1 JSON slot blobs unlinked in this pass.
    pub deleted_files: u64,
    /// Total bytes unlinked in this pass.
    pub deleted_bytes: u64,
    /// What the disk got back for them: the bytes it had given to the files that are gone.
    pub freed_bytes: u64,
    /// Unreferenced files skipped because their OS hard-link count is not 1.
    pub skipped_hardlinked: u64,
    /// Unreferenced files skipped because they are not a Phase 1 strict JSON slot schema.
    pub skipped_non_slot: u64,
    /// Unreferenced candidates skipped because an in-process put/pin touched them during this epoch.
    pub skipped_active: u64,
    /// Distinct digests marked live by the root scan (including `header_blobs`).
    pub live_digests: usize,
}

impl BlobReapReport {
    pub fn skipped(reason: BlobReapSkip) -> Self {
        Self { skipped: Some(reason), ..Self::default() }
    }

    pub fn completed(&self) -> bool {
        self.skipped.is_none()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum BlobReapError {
    #[error("blob scan failed: {0}")]
    Scan(#[from] IoError),
}

/// Runs one mark-and-sweep collection pass over `data` on the maintenance lane.
///
/// Any scan error returns `Err` and deletes nothing. Ownership loss, incomplete migration,
/// concurrent rewrite/repair, or cancellation stops safely and returns `Ok(report)` with
/// `report.skipped = Some(...)` (leaving any remaining unreferenced blobs for the next pass).
pub fn collect_blobs(
    _lane: &InLane<MaintenanceIo>,
    data: &Path,
    ownership: &dyn Ownership,
    cancel: &CancellationToken,
) -> Result<BlobReapReport, BlobReapError> {
    collect_blobs_inner(data, ownership, cancel, &mut NoopHooks)
}

/// [`collect_blobs`] of `chosen` alone, digests as 64 lowercase hex: what a deleted session held out of line. Every other
/// blob stays, referenced or not.
pub fn collect_chosen_blobs(
    _lane: &InLane<MaintenanceIo>,
    data: &Path,
    ownership: &dyn Ownership,
    chosen: &HashSet<String>,
    cancel: &CancellationToken,
) -> Result<BlobReapReport, BlobReapError> {
    let chosen = chosen.iter().filter_map(|digest| parse_hex_32(digest)).collect();
    collect_blobs_of(data, ownership, cancel, Some(&chosen), &mut NoopHooks)
}

#[cfg(test)]
pub(crate) fn collect_blobs_for_test(data: &Path) -> Result<BlobReapReport, BlobReapError> {
    let ownership = mixdog_core_api::domain::mock::MockOwnership::default();
    collect_blobs_inner(data, &ownership, &CancellationToken::new(), &mut NoopHooks)
}

trait Hooks {
    fn on_scan_file(&mut self) {}
    fn before_entry_type(&mut self, _path: &Path) {}
    fn after_scan(&mut self) {}
    fn before_delete(&mut self, _hex: &str) {}
}

struct NoopHooks;
impl Hooks for NoopHooks {}

fn collect_blobs_inner(data: &Path, ownership: &dyn Ownership, cancel: &CancellationToken, hooks: &mut dyn Hooks) -> Result<BlobReapReport, BlobReapError> {
    collect_blobs_of(data, ownership, cancel, None, hooks)
}

fn collect_blobs_of(
    data: &Path,
    ownership: &dyn Ownership,
    cancel: &CancellationToken,
    chosen: Option<&HashSet<Key>>,
    hooks: &mut dyn Hooks,
) -> Result<BlobReapReport, BlobReapError> {
    if cancel.is_cancelled() {
        return Ok(BlobReapReport::skipped(BlobReapSkip::Cancelled));
    }
    if ownership.revalidate().is_err() {
        return Ok(BlobReapReport::skipped(BlobReapSkip::OwnershipLost));
    }
    if migration_incomplete(data)? {
        return Ok(BlobReapReport::skipped(BlobReapSkip::MigrationIncomplete));
    }

    let collection = ActiveCollection::begin();

    let Some(layout_before) = layout_snapshot_if_idle() else {
        return Ok(BlobReapReport::skipped(BlobReapSkip::ConcurrentMutation));
    };

    let mut marks = Marks::default();
    if let Some(skip) = scan_all_roots(data, cancel, &mut marks, hooks)? {
        return Ok(BlobReapReport::skipped(skip));
    }
    if let Some(skip) = trace_checkpoint_header_blobs(data, cancel, &mut marks)? {
        return Ok(BlobReapReport::skipped(skip));
    }

    if !layout_unchanged(layout_before) {
        return Ok(BlobReapReport::skipped(BlobReapSkip::ConcurrentMutation));
    }
    if let Some(skip) = interrupted(ownership, cancel) {
        return Ok(BlobReapReport::skipped(skip));
    }

    hooks.after_scan();

    let mut report = BlobReapReport { live_digests: marks.live.len(), ..BlobReapReport::default() };
    sweep_blobs(data, collection.epoch, &marks.live, chosen, ownership, cancel, hooks, &mut report)?;
    Ok(report)
}

fn migration_incomplete(data: &Path) -> Result<bool, IoError> {
    let manifest = data.join(MANIFEST_PATH);
    match std::fs::symlink_metadata(&manifest) {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(err(IoOp::Read, &manifest)(e)),
    }
    let complete = data.join(COMPLETE_PATH);
    match std::fs::symlink_metadata(&complete) {
        Ok(_) => Ok(false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(err(IoOp::Read, &complete)(e)),
    }
}

#[derive(Default)]
struct Marks {
    live: HashSet<Key>,
    checkpoint_candidates: HashSet<Key>,
}

/// Scans the explicit set of log roots under `<D>`:
/// 1. `<D>/sessions` — stored sessions (`<id>/log.*`)
/// 2. `<D>/sessions-rewrite` — mid-rewrite folders (`intent`, `old/`, `new/`, `building/`)
/// 3. `<D>/migration/stage` — migration-staged logs
/// 4. `<D>/quarantine` — quarantined damaged tails and moved logs
/// 5. `<D>/sessions-backup*` — top-level operator copies of `sessions/` placed directly beside `sessions/`
///
/// Non-root directories under `<D>` (e.g. `turn-worktree-snapshots-v1`, `turn-snapshots`, `read-snapshots`,
/// `backups`, `deploy-backups`, `skill-backups`) are never stat'd or walked and cannot fail a pass.
/// Any symlink, junction, or non-regular entry encountered inside a scanned root aborts the pass with `Err`
/// so no unreachable subtree can cause live blobs to look unreferenced.
fn scan_all_roots(data: &Path, cancel: &CancellationToken, marks: &mut Marks, hooks: &mut dyn Hooks) -> Result<Option<BlobReapSkip>, IoError> {
    if let Some(skip) = scan_sessions_root(&data.join("sessions"), cancel, marks, hooks)? {
        return Ok(Some(skip));
    }
    if let Some(skip) = scan_tree_optional(&data.join(REWRITE_DIR), FileFilter::LogsAndIntent, cancel, marks, hooks, 0)? {
        return Ok(Some(skip));
    }
    if let Some(skip) = scan_tree_optional(&data.join(STAGE_DIR), FileFilter::LogsOnly, cancel, marks, hooks, 0)? {
        return Ok(Some(skip));
    }
    if let Some(skip) = scan_tree_optional(&data.join(QUARANTINE_DIR), FileFilter::AllRegularFiles, cancel, marks, hooks, 0)? {
        return Ok(Some(skip));
    }
    // Check the directory name before any metadata call so non-root entries can never fail the pass.
    let entries = std::fs::read_dir(data).map_err(err(IoOp::List, data))?;
    for entry in entries {
        if cancel.is_cancelled() {
            return Ok(Some(BlobReapSkip::Cancelled));
        }
        let entry = entry.map_err(err(IoOp::List, data))?;
        let name = entry.file_name();
        if !is_sessions_backup_dir_name(&name.to_string_lossy()) {
            continue;
        }
        if let Some(skip) = scan_tree_optional(&entry.path(), FileFilter::LogsAndIntent, cancel, marks, hooks, 0)? {
            return Ok(Some(skip));
        }
    }
    Ok(None)
}

fn is_sessions_backup_dir_name(name: &str) -> bool {
    name.len() >= "sessions-backup".len() && name[.."sessions-backup".len()].eq_ignore_ascii_case("sessions-backup")
}

fn unexpected_entry_err(path: &Path, reason: &'static str) -> IoError {
    err(IoOp::Read, path)(io::Error::new(io::ErrorKind::InvalidData, reason))
}

/// The listed entry's own file type (no second stat), `None` for a transient `publish_file` `.tmp-*` file that
/// vanished between listing and inspection, which cannot fail the pass.
fn listed_type(entry: &DirEntry, path: &Path, hooks: &mut dyn Hooks) -> Result<Option<FileType>, IoError> {
    hooks.before_entry_type(path);
    match entry.file_type() {
        Ok(ft) => Ok(Some(ft)),
        Err(e) if e.kind() == io::ErrorKind::NotFound && crate::fsio::is_tmp_name(&entry.file_name().to_string_lossy()) => Ok(None),
        Err(e) => Err(err(IoOp::Read, path)(e)),
    }
}

/// Scans the regular file `entry` when `filter` takes its name.
fn scan_if_matching(entry: &DirEntry, path: &Path, filter: FileFilter, marks: &mut Marks, hooks: &mut dyn Hooks) -> Result<(), IoError> {
    if filter.matches(&entry.file_name().to_string_lossy()) {
        mixdog_rt::job_progress();
        hooks.on_scan_file();
        scan_file(path, marks)?;
    }
    Ok(())
}

fn scan_sessions_root(root: &Path, cancel: &CancellationToken, marks: &mut Marks, hooks: &mut dyn Hooks) -> Result<Option<BlobReapSkip>, IoError> {
    let root_meta = match std::fs::symlink_metadata(root) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(err(IoOp::Read, root)(e)),
    };
    let root_ft = root_meta.file_type();
    if root_ft.is_symlink() || !root_ft.is_dir() {
        return Err(unexpected_entry_err(root, "sessions root must be a regular directory"));
    }

    let entries = std::fs::read_dir(root).map_err(err(IoOp::List, root))?;
    for entry in entries {
        if cancel.is_cancelled() {
            return Ok(Some(BlobReapSkip::Cancelled));
        }
        let entry = entry.map_err(err(IoOp::List, root))?;
        let path = entry.path();
        let Some(ft) = listed_type(&entry, &path, hooks)? else { continue };
        if ft.is_symlink() || (!ft.is_dir() && !ft.is_file()) {
            return Err(unexpected_entry_err(&path, "unexpected symlink, junction, or special entry under sessions root"));
        }
        if ft.is_file() {
            scan_if_matching(&entry, &path, FileFilter::LogsOnly, marks, hooks)?;
            continue;
        }
        let sub = std::fs::read_dir(&path).map_err(err(IoOp::List, &path))?;
        for item in sub {
            if cancel.is_cancelled() {
                return Ok(Some(BlobReapSkip::Cancelled));
            }
            let item = item.map_err(err(IoOp::List, &path))?;
            let item_path = item.path();
            let Some(item_ft) = listed_type(&item, &item_path, hooks)? else { continue };
            if item_ft.is_symlink() || !item_ft.is_file() {
                return Err(unexpected_entry_err(&item_path, "unexpected non-file entry inside session folder"));
            }
            scan_if_matching(&item, &item_path, FileFilter::LogsOnly, marks, hooks)?;
        }
    }
    Ok(None)
}

#[derive(Clone, Copy)]
enum FileFilter {
    LogsOnly,
    LogsAndIntent,
    AllRegularFiles,
}

impl FileFilter {
    fn matches(self, name: &str) -> bool {
        match self {
            FileFilter::LogsOnly => is_log_file_name(name),
            FileFilter::LogsAndIntent => name == "intent" || is_log_file_name(name),
            FileFilter::AllRegularFiles => true,
        }
    }
}

fn is_log_file_name(name: &str) -> bool {
    name.starts_with(LOG_FILE_PREFIX)
}

fn scan_tree_optional(
    root: &Path,
    filter: FileFilter,
    cancel: &CancellationToken,
    marks: &mut Marks,
    hooks: &mut dyn Hooks,
    depth: usize,
) -> Result<Option<BlobReapSkip>, IoError> {
    match std::fs::symlink_metadata(root) {
        Ok(meta) if !meta.file_type().is_symlink() && meta.file_type().is_dir() => scan_tree_dir(root, filter, cancel, marks, hooks, depth),
        Ok(_) => Err(unexpected_entry_err(root, "scanned root must be a regular directory")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(err(IoOp::Read, root)(e)),
    }
}

fn scan_tree_dir(
    dir: &Path,
    filter: FileFilter,
    cancel: &CancellationToken,
    marks: &mut Marks,
    hooks: &mut dyn Hooks,
    depth: usize,
) -> Result<Option<BlobReapSkip>, IoError> {
    if depth > MAX_WALK_DEPTH {
        return Err(err(IoOp::List, dir)(io::Error::new(io::ErrorKind::InvalidData, "directory nesting exceeded scan depth limit")));
    }
    let entries = std::fs::read_dir(dir).map_err(err(IoOp::List, dir))?;
    for entry in entries {
        if cancel.is_cancelled() {
            return Ok(Some(BlobReapSkip::Cancelled));
        }
        let entry = entry.map_err(err(IoOp::List, dir))?;
        let path = entry.path();
        let Some(ft) = listed_type(&entry, &path, hooks)? else { continue };
        if ft.is_symlink() || (!ft.is_dir() && !ft.is_file()) {
            return Err(unexpected_entry_err(&path, "unexpected symlink, junction, or special entry under scanned root"));
        }
        if ft.is_file() {
            scan_if_matching(&entry, &path, filter, marks, hooks)?;
        } else if let Some(skip) = scan_tree_dir(&path, filter, cancel, marks, hooks, depth + 1)? {
            return Ok(Some(skip));
        }
    }
    Ok(None)
}

/// Streams `path` in fixed-size chunks, recording every `sha256:<64 lowercase hex>` into `marks.live`
/// and every digest appearing on a line that mentions `checkpoint` into `marks.checkpoint_candidates`.
fn scan_file(path: &Path, marks: &mut Marks) -> Result<(), IoError> {
    let mut file = File::open(path).map_err(err(IoOp::Open, path))?;
    let mut buf = vec![0u8; SCAN_CARRY + SCAN_CHUNK];
    let mut carry = 0usize;
    let mut line_has_checkpoint = false;
    let mut line_digests: Vec<Key> = Vec::new();

    loop {
        let read = file.read(&mut buf[carry..]).map_err(err(IoOp::Read, path))?;
        let valid = carry + read;
        if read == 0 {
            if valid > 0 {
                scan_segment(&buf[..valid], marks, &mut line_has_checkpoint, &mut line_digests);
            }
            flush_line(marks, &mut line_has_checkpoint, &mut line_digests);
            return Ok(());
        }

        let mut start = 0usize;
        while let Some(rel_nl) = buf[start..valid].iter().position(|&b| b == b'\n') {
            let end = start + rel_nl;
            scan_segment(&buf[start..end], marks, &mut line_has_checkpoint, &mut line_digests);
            flush_line(marks, &mut line_has_checkpoint, &mut line_digests);
            start = end + 1;
        }

        let tail_len = valid - start;
        if tail_len > SCAN_CARRY {
            // Scan all windows that start at or before `tail_len - DIGEST_TOKEN_LEN`; keep the final
            // `SCAN_CARRY` (70) bytes for the next read so no 71-byte token is split across reads.
            let safe_end = valid - SCAN_CARRY;
            // Include the overlap bytes in the slice so tokens starting up to `safe_end - 1` can read
            // their full 71 bytes, while advancing only to `safe_end`.
            scan_segment_prefix(&buf[start..valid], safe_end - start, marks, &mut line_has_checkpoint, &mut line_digests);
            buf.copy_within(safe_end..valid, 0);
            carry = SCAN_CARRY;
        } else {
            if start > 0 && tail_len > 0 {
                buf.copy_within(start..valid, 0);
            }
            carry = tail_len;
        }
    }
}

fn flush_line(marks: &mut Marks, line_has_checkpoint: &mut bool, line_digests: &mut Vec<Key>) {
    if *line_has_checkpoint {
        for key in line_digests.drain(..) {
            marks.checkpoint_candidates.insert(key);
        }
        *line_has_checkpoint = false;
    } else {
        line_digests.clear();
    }
}

fn scan_segment(seg: &[u8], marks: &mut Marks, line_has_checkpoint: &mut bool, line_digests: &mut Vec<Key>) {
    scan_segment_prefix(seg, seg.len(), marks, line_has_checkpoint, line_digests);
}

/// Scans `seg` for `checkpoint` and `sha256:<64 hex>` starting at offsets `< scan_limit`.
fn scan_segment_prefix(seg: &[u8], scan_limit: usize, marks: &mut Marks, line_has_checkpoint: &mut bool, line_digests: &mut Vec<Key>) {
    const CHECKPOINT: &[u8] = b"checkpoint";

    if !*line_has_checkpoint && seg.len() >= CHECKPOINT.len() {
        let max_cp = scan_limit.min(seg.len() - CHECKPOINT.len() + 1);
        if seg[..max_cp + CHECKPOINT.len() - 1].windows(CHECKPOINT.len()).any(|w| w == CHECKPOINT) {
            *line_has_checkpoint = true;
            for key in line_digests.drain(..) {
                marks.checkpoint_candidates.insert(key);
            }
        }
    }

    for key in digest_tokens(seg, scan_limit) {
        marks.live.insert(key);
        if *line_has_checkpoint {
            marks.checkpoint_candidates.insert(key);
        } else {
            line_digests.push(key);
        }
    }
}

/// The `sha256:<64 lowercase hex>` digests in `seg` that start at offsets `< scan_limit`.
fn digest_tokens(seg: &[u8], scan_limit: usize) -> impl Iterator<Item = Key> + '_ {
    const PREFIX: &[u8] = b"sha256:";
    let max_pos = if seg.len() < DIGEST_TOKEN_LEN { 0 } else { scan_limit.min(seg.len() - DIGEST_TOKEN_LEN + 1) };
    let mut i = 0usize;
    std::iter::from_fn(move || {
        while i < max_pos {
            let rel = seg[i..max_pos].iter().position(|&b| b == b's')?;
            i += rel;
            if seg[i..].starts_with(PREFIX)
                && let Some(key) = parse_hex_32_bytes(&seg[i + PREFIX.len()..i + DIGEST_TOKEN_LEN])
            {
                i += DIGEST_TOKEN_LEN;
                return Some(key);
            }
            i += 1;
        }
        None
    })
}

/// Traces `CheckpointState::header_blobs` (and any `sha256:<64 hex>` inside out-of-line checkpoint state blobs)
/// into `marks.live`.
fn trace_checkpoint_header_blobs(data: &Path, cancel: &CancellationToken, marks: &mut Marks) -> Result<Option<BlobReapSkip>, IoError> {
    let blob_root = blob_root(data);
    let mut visited: HashSet<Key> = marks.checkpoint_candidates.clone();
    let mut queue: Vec<Key> = marks.checkpoint_candidates.iter().copied().collect();

    while let Some(key) = queue.pop() {
        if cancel.is_cancelled() {
            return Ok(Some(BlobReapSkip::Cancelled));
        }
        mixdog_rt::job_progress();
        let hex_name = encode_hex_32(&key);
        let path = blob_root.join(&hex_name[..2]).join(&hex_name);
        let mut file = match File::open(&path) {
            Ok(f) => f,
            // A non-existent candidate is either a chat text mention of `sha256:` on a line containing
            // "checkpoint", or an already-lost blob (FORMAT.md §4.5).
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(err(IoOp::Open, &path)(e)),
        };
        let meta = file.metadata().map_err(err(IoOp::Read, &path))?;
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_BLOB_BYTES {
            continue;
        }
        let mut first = [0u8; 1];
        file.read_exact(&mut first).map_err(err(IoOp::Read, &path))?;
        if first[0] != b'{' {
            continue;
        }
        let mut bytes = Vec::with_capacity(meta.len() as usize);
        bytes.push(first[0]);
        file.take(MAX_BLOB_BYTES).read_to_end(&mut bytes).map_err(err(IoOp::Read, &path))?;

        if let Ok(state) = serde_json::from_slice::<CheckpointState>(&bytes) {
            for blob in state.header_blobs.values() {
                if let Some(child) = parse_hex_32(hex(&blob.descriptor().digest)) {
                    marks.live.insert(child);
                    if visited.insert(child) {
                        queue.push(child);
                    }
                }
            }
            // Also record any `sha256:<64 hex>` inside the checkpoint state's header values.
            scan_raw_digests(&bytes, &mut marks.live);
        } else if bytes.windows(b"header_blobs".len()).any(|w| w == b"header_blobs") {
            // Even a damaged checkpoint state blob protects any digests readable inside it.
            scan_raw_digests(&bytes, &mut marks.live);
        }
    }
    Ok(None)
}

fn scan_raw_digests(bytes: &[u8], out: &mut HashSet<Key>) {
    out.extend(digest_tokens(bytes, bytes.len()));
}

/// Returns `true` iff `bytes` is provably a Phase 1 out-of-line JSON slot blob written by
/// `encode::encode_record` (`> INLINE_MAX`, compact JSON, strict `deny_unknown_fields` store schema).
pub(crate) fn is_reclaimable_slot_blob(bytes: &[u8]) -> bool {
    if bytes.len() <= INLINE_MAX || bytes.len() as u64 > MAX_BLOB_BYTES {
        return false;
    }
    match (bytes.first().copied(), bytes.last().copied()) {
        (Some(b'['), Some(b']')) => {
            serde_json::from_slice::<Vec<ReplacementEntry>>(bytes).is_ok_and(|entries| !entries.is_empty() && entries.iter().all(|e| e.body.is_object()))
        }
        (Some(b'{'), Some(b'}')) => {
            serde_json::from_slice::<CheckpointState>(bytes).is_ok()
                || serde_json::from_slice::<HeaderChange>(bytes).is_ok()
                || serde_json::from_slice::<ModelSwitchEntry>(bytes).is_ok()
        }
        _ => false,
    }
}

/// Non-hex tombstone prefix in `<D>/blobs/sha256/<ab>/`: renaming a reclaimed blob out of its
/// digest name before unlinking frees the digest filename immediately on Windows even if another
/// open handle keeps the tombstone in delete-pending state.
const TOMBSTONE_PREFIX: &str = ".gc-";
const TOMBSTONE_LEN: usize = TOMBSTONE_PREFIX.len() + 16;

fn is_tombstone_name(name: &str) -> bool {
    name.len() == TOMBSTONE_LEN && name.starts_with(TOMBSTONE_PREFIX) && name.as_bytes()[TOMBSTONE_PREFIX.len()..].iter().all(|b| b.is_ascii_hexdigit())
}

fn tombstone_path(shard_path: &Path) -> PathBuf {
    shard_path.join(format!("{TOMBSTONE_PREFIX}{:016x}", rand::random::<u64>()))
}

#[allow(clippy::too_many_arguments, reason = "one pass's marks, its bounds and its report are independent inputs")]
fn sweep_blobs(
    data: &Path,
    epoch: u64,
    live: &HashSet<Key>,
    chosen: Option<&HashSet<Key>>,
    ownership: &dyn Ownership,
    cancel: &CancellationToken,
    hooks: &mut dyn Hooks,
    report: &mut BlobReapReport,
) -> Result<(), IoError> {
    let blob_root = blob_root(data);
    if mixdog_statefile::link_below(&mixdog_fsio::Unlaned, data, &blob_root).is_some() {
        return Ok(());
    }
    let shards = match std::fs::read_dir(&blob_root) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(err(IoOp::List, &blob_root)(e)),
    };

    let mut inspected = 0u64;
    for shard in shards {
        if cancel.is_cancelled() {
            report.skipped = Some(BlobReapSkip::Cancelled);
            return Ok(());
        }
        let shard = shard.map_err(err(IoOp::List, &blob_root))?;
        let shard_name = shard.file_name();
        let shard_str = shard_name.to_string_lossy();
        if shard_str.len() != 2 || !shard_str.bytes().all(is_lower_hex) {
            continue;
        }
        let shard_path = shard.path();
        let Ok(shard_meta) = std::fs::symlink_metadata(&shard_path) else { continue };
        if !shard_meta.is_dir() {
            continue;
        }
        let entries = match std::fs::read_dir(&shard_path) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(err(IoOp::List, &shard_path)(e)),
        };

        for entry in entries {
            inspected += 1;
            if inspected.is_multiple_of(64) {
                mixdog_rt::job_progress();
            }
            if cancel.is_cancelled() {
                report.skipped = Some(BlobReapSkip::Cancelled);
                return Ok(());
            }
            let entry = entry.map_err(err(IoOp::List, &shard_path))?;
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if is_tombstone_name(&name_str) {
                if ownership.revalidate().is_err() {
                    report.skipped = Some(BlobReapSkip::OwnershipLost);
                    return Ok(());
                }
                let _ = std::fs::remove_file(entry.path());
                continue;
            }
            if !name_str.starts_with(shard_str.as_ref()) {
                continue;
            }
            let Some(key) = parse_hex_32(&name_str) else { continue };
            if live.contains(&key) || chosen.is_some_and(|chosen| !chosen.contains(&key)) {
                continue;
            }
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
            if !meta.file_type().is_file() {
                continue;
            }
            let len = meta.len();
            if len <= INLINE_MAX as u64 || len > MAX_BLOB_BYTES {
                report.skipped_non_slot += 1;
                continue;
            }

            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if meta.nlink() != 1 {
                    report.skipped_hardlinked += 1;
                    continue;
                }
            }

            let Some((reclaimable, disk_bytes)) = inspect_candidate(&path, &meta, chosen.is_some(), report) else {
                continue;
            };
            if !reclaimable {
                report.skipped_non_slot += 1;
                continue;
            }

            if let Some(skip) = interrupted(ownership, cancel) {
                report.skipped = Some(skip);
                return Ok(());
            }
            hooks.before_delete(&name_str);
            if let Some(skip) = interrupted(ownership, cancel) {
                report.skipped = Some(skip);
                return Ok(());
            }

            let stripe = lock_stripe(&key);
            if stripe.pinned.contains_key(&key) || (stripe.protected_epoch == epoch && stripe.protected.contains(&key)) {
                report.skipped_active += 1;
                continue;
            }
            // Rename out of the digest name before unlinking so on Windows an open handle on the
            // old inode leaves only the non-hex tombstone delete-pending and an immediate put of
            // the same digest never hits `ERROR_ACCESS_DENIED`.
            let tomb = tombstone_path(&shard_path);
            match std::fs::rename(&path, &tomb) {
                Ok(()) => {
                    if std::fs::remove_file(&tomb).is_ok() {
                        report.freed_bytes += disk_bytes;
                    }
                    report.deleted_files += 1;
                    report.deleted_bytes += len;
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(_) => {
                    // Leave transiently locked or inaccessible files intact at the digest path for the next pass.
                }
            }
        }
    }
    Ok(())
}

/// Why a pass must stop now: the daemon lost `<D>`, or cancellation fired.
fn interrupted(ownership: &dyn Ownership, cancel: &CancellationToken) -> Option<BlobReapSkip> {
    if ownership.revalidate().is_err() {
        return Some(BlobReapSkip::OwnershipLost);
    }
    cancel.is_cancelled().then_some(BlobReapSkip::Cancelled)
}

/// Opens `path`, verifies link count == 1 on Windows, peeks the leading byte, and classifies the blob: whether it goes, and
/// the bytes the disk gives it. `chosen`: a session's log named it as its own slot, so it is a slot whatever its value; the
/// `session` record's is the session's opaque header, which no strict schema tells from another JSON object.
/// Returns `None` if the file was skipped (vanished, unreadable, or hard-linked) so the caller should
/// not count it under `skipped_non_slot`. The file handle is dropped before returning.
fn inspect_candidate(path: &Path, meta: &std::fs::Metadata, chosen: bool, report: &mut BlobReapReport) -> Option<(bool, u64)> {
    let mut file = File::open(path).ok()?;
    #[cfg(windows)]
    let disk_bytes = match windows_links_and_disk_bytes(&file) {
        Some((1, bytes)) => bytes,
        _ => {
            report.skipped_hardlinked += 1;
            return None;
        }
    };
    #[cfg(unix)]
    let disk_bytes = {
        use std::os::unix::fs::MetadataExt;
        let _ = report;
        meta.blocks() * 512
    };

    let mut first = [0u8; 1];
    file.read_exact(&mut first).ok()?;
    if first[0] != b'{' && first[0] != b'[' {
        return Some((false, disk_bytes));
    }
    let mut bytes = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0).min(MAX_BLOB_BYTES as usize + 1));
    bytes.push(first[0]);
    file.take(MAX_BLOB_BYTES).read_to_end(&mut bytes).ok()?;
    let is_slot = is_reclaimable_slot_blob(&bytes) || (chosen && serde_json::from_slice::<Header>(&bytes).is_ok());
    Some((is_slot, disk_bytes))
}

/// How many names the file has, and the bytes the disk gives it.
#[cfg(windows)]
fn windows_links_and_disk_bytes(file: &File) -> Option<(u32, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::FILE_STANDARD_INFO;
    use windows_sys::Win32::Storage::FileSystem::FileStandardInfo;
    use windows_sys::Win32::Storage::FileSystem::GetFileInformationByHandleEx;

    let mut info = FILE_STANDARD_INFO::default();
    let size = u32::try_from(std::mem::size_of::<FILE_STANDARD_INFO>()).ok()?;
    // SAFETY: `file` is a valid open file handle for the duration of the call, and `info` is an out struct of the size told.
    let ok = unsafe { GetFileInformationByHandleEx(file.as_raw_handle() as _, FileStandardInfo, std::ptr::from_mut(&mut info).cast(), size) };
    (ok != 0).then(|| (info.NumberOfLinks, u64::try_from(info.AllocationSize).unwrap_or(0)))
}

fn is_lower_hex(b: u8) -> bool {
    b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    }
}

fn parse_hex_32(s: &str) -> Option<Key> {
    parse_hex_32_bytes(s.as_bytes())
}

fn parse_hex_32_bytes(bytes: &[u8]) -> Option<Key> {
    if bytes.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for i in 0..32 {
        let hi = hex_nibble(bytes[2 * i])?;
        let lo = hex_nibble(bytes[2 * i + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Some(out)
}

fn encode_hex_32(key: &Key) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for &b in key {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0xf) as usize] as char);
    }
    out
}

#[cfg(test)]
#[path = "blob_gc_tests.rs"]
mod tests;
