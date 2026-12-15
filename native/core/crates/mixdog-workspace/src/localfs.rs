#![allow(
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "blocking file bodies run only as lane jobs (`on`) or on a stream's own producer thread (`streamed`); the service never calls them on an async thread"
)]
//! The real [`FileService`] (DS §4.2) for the agent tools and the tidy write host, over absolute
//! paths on the local disk.
//!
//! Writes are Node's `atomicWrite` (`atomic-write.mjs`): a `wx` temp file beside the target, fsync,
//! rename into place with the Windows retry ladder, directory fsync, write *through* a leaf symlink,
//! the target's mode kept. Batches are `apply_patch`'s rollback (`rollback-state.mjs`): a pre-image
//! of every path, an in-place restore on failure. Walks and text search are ripgrep's own
//! `ignore`/`grep` crates, which is what Node's resident search server runs, and as there they run
//! outside the core: [`LocalFileService`] hands them to its [`Searches`], the core's being the
//! search helper process (`mixdog-search-host`), which runs this module's engine ([`Served`]).
//! Their producers run on threads of their own rather than as lane jobs: a producer waits whenever
//! its consumer's queue is full, mid-file included, and may sit in an OS call nothing can interrupt,
//! neither of which a pooled lane job may do (its lease, its slot); see [`Streamed`].
//!
//! Project text saves (`projectFs/writeText`) are not this service: they keep the in-place rewrite
//! and recovery journal of [`crate::fsops`].

use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs;
use std::fs::File;
use std::fs::OpenOptions;
use std::io;
use std::io::Read;
use std::io::Seek;
use std::io::SeekFrom;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::Condvar;
use std::sync::LazyLock;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::OnceLock;
use std::sync::PoisonError;
use std::time::Duration;

use crate::ident::StatVersion;
use crate::ident::handle_path;
use crate::ident::names_equal;
use crate::ident::stat_version;
use crate::ident::stat_with_version;
use crate::ident::{handle_stat_with_version, regular_leaf, stat_leaf_with_version};
use crate::lanes::counted;
use crate::pathguard::canonical;
use crate::pathguard::lexical;
use async_trait::async_trait;
use grep::matcher::Matcher;
use grep::printer::StandardBuilder;
use grep::searcher::BinaryDetection;
use grep::searcher::Searcher;
use grep::searcher::SearcherBuilder;
use grep::searcher::Sink;
use grep::searcher::SinkFinish;
use grep::searcher::SinkMatch;
use ignore::WalkBuilder;
use ignore::overrides::OverrideBuilder;
use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::common::EventSource;
use mixdog_core_api::domain::fs::DirEntry;
use mixdog_core_api::domain::fs::EntryKind;
use mixdog_core_api::domain::fs::FileBytes;
use mixdog_core_api::domain::fs::FileService;
use mixdog_core_api::domain::fs::FileStat;
use mixdog_core_api::domain::fs::FsError;
use mixdog_core_api::domain::fs::FsErrorKind;
use mixdog_core_api::domain::fs::FsStep;
use mixdog_core_api::domain::fs::LocatorStat;
use mixdog_core_api::domain::fs::ReadRange;
use mixdog_core_api::domain::fs::SearchClass;
use mixdog_core_api::domain::fs::SearchMatch;
use mixdog_core_api::domain::fs::SearchRequest;
use mixdog_core_api::domain::fs::VersionedReader;
use mixdog_core_api::domain::fs::WalkEntry;
use mixdog_core_api::domain::fs::WalkRequest;
use mixdog_core_api::domain::fs::WritePrecondition;
use mixdog_core_api::domain::fs::WriteRequest;
use mixdog_rt::DurabilityIo;
use mixdog_rt::InteractiveIo;
use mixdog_rt::LaneToken;
use mixdog_rt::MaintenanceIo;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU8;
#[cfg(test)]
use std::sync::atomic::AtomicU64;
#[cfg(any(test, feature = "replay-controls"))]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::time::Instant;
use tokio::sync::Notify;
use tokio::sync::mpsc;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

/// Node: `WINDOWS_RENAME_RETRY_BACKOFFS_MS`.
const RENAME_BACKOFFS_MS: [u64; 8] = [25, 50, 100, 200, 400, 800, 1200, 1600];
/// Windows `ERROR_SHARING_VIOLATION`, Node's `EBUSY`.
const SHARING_VIOLATION: i32 = 32;

/// The agent tools' file service. Stateless apart from the write locks and where its walks and text searches run
/// ([`Searches`]): construct one and share it.
pub struct LocalFileService {
    locks: Arc<PathLocks>,
    searches: Arc<dyn Searches>,
}

/// Where a [`LocalFileService`]'s walks and text searches run: in the core, the search helper process
/// (`mixdog-search-host`), which runs them on this module's engine ([`served_walk`], [`served_search`]); in a test,
/// that engine in the test's own process ([`LocalFileService::new`]).
pub trait Searches: Send + Sync {
    /// [`FileService::walk`].
    fn walk(&self, request: WalkRequest) -> Box<dyn EventSource<Result<DirEntry, FsError>>>;
    /// [`FileService::walk_stamped`].
    fn walk_stamped(&self, request: WalkRequest) -> Box<dyn EventSource<Result<WalkEntry, FsError>>> {
        Box::new(UnstampedSearchWalk(self.walk(request)))
    }
    /// [`FileService::search_text`], or [`FileService::search_summary`] when `summary`.
    fn search(&self, request: SearchRequest, summary: bool) -> Box<dyn EventSource<Result<SearchMatch, FsError>>>;
}

struct UnstampedSearchWalk(Box<dyn EventSource<Result<DirEntry, FsError>>>);

#[async_trait]
impl EventSource<Result<WalkEntry, FsError>> for UnstampedSearchWalk {
    async fn next(&mut self) -> Option<Result<WalkEntry, FsError>> {
        self.0.next().await.map(|item| item.map(|DirEntry { path, kind }| WalkEntry { path, kind, modified: None }))
    }

    async fn close(&mut self) {
        self.0.close().await;
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Default for LocalFileService {
    fn default() -> Self {
        Self::new()
    }
}

impl LocalFileService {
    pub fn with_searches(searches: Arc<dyn Searches>) -> Self {
        Self { locks: Arc::new(PathLocks::default()), searches }
    }

    /// A test's service: its walks and searches run on this module's engine in this process.
    #[cfg(any(test, feature = "test-support"))]
    pub fn new() -> Self {
        Self::with_searches(Arc::new(InProcess))
    }
}

/// A test's [`Searches`]: the engine, in the test's own process.
#[cfg(any(test, feature = "test-support"))]
struct InProcess;

#[cfg(any(test, feature = "test-support"))]
impl Searches for InProcess {
    fn walk(&self, request: WalkRequest) -> Box<dyn EventSource<Result<DirEntry, FsError>>> {
        Box::new(walk_stream::<DirEntry>(&request))
    }

    fn walk_stamped(&self, request: WalkRequest) -> Box<dyn EventSource<Result<WalkEntry, FsError>>> {
        Box::new(walk_stream::<WalkEntry>(&request))
    }

    fn search(&self, request: SearchRequest, summary: bool) -> Box<dyn EventSource<Result<SearchMatch, FsError>>> {
        Box::new(search_stream(&request, summary))
    }
}

/// The files being written right now, one entry per resolved file, so writers of different files
/// never wait on each other (the mutex only guards this list; waiting is for the same file alone).
/// Across processes the version check before the rename is the guard (as in Node).
#[derive(Default)]
struct PathLocks {
    held: Mutex<Vec<LockKey>>,
    released: Condvar,
    #[cfg(test)]
    waiters: AtomicUsize,
    #[cfg(test)]
    waiter_entered: Condvar,
}

/// A file as the file system names it: its resolved directory and leaf name, with the directory's
/// own case rule. Two spellings of one file, or `foo` and `FOO` in a case-insensitive directory,
/// are the same key whether or not the file exists yet.
#[derive(Clone, Debug)]
struct LockKey {
    dir: PathBuf,
    leaf: OsString,
}

impl LockKey {
    fn same(&self, other: &Self) -> bool {
        // Node's key is the whole resolved path, lowercased on win32 only
        // (`path-locks.mjs:5-7`, `advisory-lock.mjs:47`).
        names_equal(self.dir.join(&self.leaf).as_os_str(), other.dir.join(&other.leaf).as_os_str())
    }
}

/// The locks of one operation; released on drop.
struct Held {
    locks: Arc<PathLocks>,
    keys: Vec<LockKey>,
}

impl PathLocks {
    /// Takes every key at once or waits: a batch holds nothing while it waits, so two batches cannot
    /// deadlock.
    fn acquire(self: &Arc<Self>, keys: impl IntoIterator<Item = LockKey>) -> Held {
        let mut unique: Vec<LockKey> = Vec::new();
        for key in keys {
            if !unique.iter().any(|k| k.same(&key)) {
                unique.push(key);
            }
        }
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        while unique.iter().any(|k| held.iter().any(|h| h.same(k))) {
            #[cfg(test)]
            {
                self.waiters.fetch_add(1, Ordering::SeqCst);
                self.waiter_entered.notify_all();
            }
            held = self.released.wait(held).unwrap_or_else(|e| e.into_inner());
            #[cfg(test)]
            self.waiters.fetch_sub(1, Ordering::SeqCst);
        }
        held.extend(unique.iter().cloned());
        drop(held);
        Held { locks: self.clone(), keys: unique }
    }

    #[cfg(test)]
    fn wait_for_waiters(&self, expected: usize) {
        let held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        let (_held, timed_out) = self
            .waiter_entered
            .wait_timeout_while(held, Duration::from_secs(5), |_| self.waiters.load(Ordering::SeqCst) < expected)
            .unwrap_or_else(|e| e.into_inner());
        assert!(!timed_out.timed_out(), "path lock did not reach {expected} waiter(s)");
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.held.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let mut held = self.locks.held.lock().unwrap_or_else(|e| e.into_inner());
        held.retain(|h| !self.keys.iter().any(|k| k.same(h)));
        drop(held);
        self.locks.released.notify_all();
    }
}

/// Where a write lands, resolved once: every step of the write (lock, precondition, temp file,
/// rename, restore) uses [`Resolved::path`], never the caller's spelling, so a link retargeted
/// after this point cannot redirect it.
#[derive(Debug)]
struct Resolved {
    path: PathBuf,
    key: LockKey,
}

/// Node: the write target is [`canonical_lock_target`]: resolved through junctions, symlinks (a
/// leaf symlink is written through) and `..`, names in the case the file system stores. A parent
/// that does not exist is kept as given, so the write fails with `NotFound` before it touches
/// anything.
#[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
fn resolve_write(path: &Path) -> Result<Resolved, FsError> {
    let full = canonical_lock_target(path);
    let (Some(dir), Some(leaf)) = (full.parent(), full.file_name()) else {
        return Ok(Resolved { path: full.clone(), key: LockKey { dir: full, leaf: OsString::new() } });
    };
    let (dir, leaf) = (dir.to_path_buf(), leaf.to_owned());
    Ok(Resolved { path: full, key: LockKey { dir, leaf } })
}

/// Node `canonicalLockTarget` (`advisory-lock.mjs:17`): the deepest existing component (the target
/// itself when present, so a leaf symlink shares its referent's lock) is resolved, and components
/// not created yet are appended as given.
fn canonical_lock_target(path: &Path) -> PathBuf {
    let resolved = lexical(path);
    let mut tail: Vec<OsString> = Vec::new();
    let mut dir = resolved.clone();
    loop {
        if let Ok(real) = canonical(&dir) {
            return tail.iter().rev().fold(real, |acc, part| acc.join(part));
        }
        let (Some(parent), Some(name)) = (dir.parent().map(Path::to_path_buf), dir.file_name().map(OsString::from)) else {
            return resolved;
        };
        tail.push(name);
        dir = parent;
    }
}

fn io_error(error: &io::Error, path: &Path) -> FsError {
    let kind = match error.kind() {
        io::ErrorKind::NotFound => FsErrorKind::NotFound,
        io::ErrorKind::PermissionDenied => FsErrorKind::PermissionDenied,
        io::ErrorKind::AlreadyExists => FsErrorKind::AlreadyExists,
        io::ErrorKind::NotADirectory => FsErrorKind::NotADirectory,
        io::ErrorKind::IsADirectory => FsErrorKind::IsADirectory,
        _ => FsErrorKind::Io { os_code: error.raw_os_error() },
    };
    FsError::new(kind, AbsPath::new(path))
}

fn plain(kind: FsErrorKind, path: &Path) -> FsError {
    FsError::new(kind, AbsPath::new(path))
}

fn entry_kind(file_type: fs::FileType) -> EntryKind {
    if file_type.is_symlink() {
        EntryKind::Symlink
    } else if file_type.is_dir() {
        EntryKind::Dir
    } else if file_type.is_file() {
        EntryKind::File
    } else {
        EntryKind::Special
    }
}

/// Runs `job` on `lane`; dropping the future cancels a job that has not started.
#[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
async fn on<L, R, F>(lane: L, job: F) -> Result<R, FsError>
where
    L: LaneToken,
    R: Send + 'static,
    F: FnOnce() -> R + Send + 'static,
{
    let cancel = CancellationToken::new();
    let _guard = cancel.clone().drop_guard();
    let job = counted(job);
    let handle = lane.submit(&cancel, move |_| job()).map_err(|_| FsError::new(FsErrorKind::Io { os_code: None }, None))?;
    handle.await.map_err(|_| FsError::new(FsErrorKind::Io { os_code: None }, None))
}

/// [`on`] for a read: a lane that holds its far bound of jobs is waited for, in order, where a write is refused.
#[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
async fn on_read<R, F>(lane: InteractiveIo, job: F) -> Result<R, FsError>
where
    R: Send + 'static,
    F: FnOnce() -> R + Send + 'static,
{
    let cancel = CancellationToken::new();
    let _guard = cancel.clone().drop_guard();
    let job = counted(job);
    let handle = lane.submit_wait(&cancel, move |_| job()).await.map_err(|_| FsError::new(FsErrorKind::Io { os_code: None }, None))?;
    handle.await.map_err(|_| FsError::new(FsErrorKind::Io { os_code: None }, None))
}

enum Expect {
    Nothing,
    /// `wx`: the target must still be absent right before the rename.
    Absent,
    /// The target must still be this version (mtime, ctime, size, inode, device: Node's `fileVersion`).
    Version(StatVersion),
    /// Keep the verified original open until the last name/version check.
    EditVersion {
        version: StatVersion,
        original: File,
    },
}

#[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
fn current_content(path: &Path) -> Result<Option<Vec<u8>>, FsError> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io_error(&e, path)),
    }
}

fn precondition_failed(path: &Path) -> FsError {
    match current_content(path) {
        Ok(actual) => plain(FsErrorKind::PreconditionFailed { actual }, path),
        Err(e) => e,
    }
}

fn changed_edit(path: &Path) -> FsError {
    plain(FsErrorKind::PreconditionFailed { actual: None }, path)
}

fn checked_name(target: &Path, version: StatVersion) -> bool {
    target.parent().is_some_and(|parent| canonical(parent).is_ok_and(|real| names_equal(real.as_os_str(), parent.as_os_str())))
        && stat_leaf_with_version(target).is_ok_and(|(meta, seen)| regular_leaf(&meta) && seen == version)
}

fn checked_handle(target: &Path, file: &File, expected: StatVersion) -> bool {
    // Only supported hosts can prove the location of the held handle.
    handle_path(file).is_ok_and(|path| names_equal(path.as_os_str(), target.as_os_str()))
        && handle_stat_with_version(file).is_ok_and(|(meta, seen)| regular_leaf(&meta) && seen == expected)
        && checked_name(target, expected)
}

#[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
fn evaluate_edit(target: &Path, stat: &FileStat, expected: &[u8]) -> Result<Expect, FsError> {
    let (meta, version) =
        stat_leaf_with_version(target).map_err(|e| if e.kind() == io::ErrorKind::NotFound { changed_edit(target) } else { io_error(&e, target) })?;
    if !regular_leaf(&meta) || stat_from_version(&meta, &version) != *stat || !checked_name(target, version) {
        return Err(changed_edit(target));
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let mut original = options.open(target).map_err(|e| if checked_name(target, version) { io_error(&e, target) } else { changed_edit(target) })?;
    if !checked_handle(target, &original, version) {
        return Err(changed_edit(target));
    }
    let mut actual = Vec::new();
    (&mut original).take(version.size.saturating_add(1)).read_to_end(&mut actual).map_err(|e| io_error(&e, target))?;
    if !checked_handle(target, &original, version) {
        return Err(changed_edit(target));
    }
    if actual.as_slice() != expected {
        return Err(plain(FsErrorKind::PreconditionFailed { actual: Some(actual) }, target));
    }
    Ok(Expect::EditVersion { version, original })
}

/// Checks the caller's compare-and-set condition and returns what must still hold at the rename.
#[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
fn evaluate(target: &Path, precondition: &WritePrecondition) -> Result<Expect, FsError> {
    if let WritePrecondition::FileEquals { stat, bytes } = precondition {
        return evaluate_edit(target, stat, bytes);
    }
    let existing = match fs::metadata(target) {
        Ok(meta) => Some(meta),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(io_error(&e, target)),
    };
    if let Some(meta) = &existing {
        if meta.is_dir() {
            return Err(plain(FsErrorKind::IsADirectory, target));
        }
        if !meta.is_file() {
            return Err(plain(FsErrorKind::Special, target));
        }
    }
    match (precondition, existing) {
        (WritePrecondition::Unconditional, _) => Ok(Expect::Nothing),
        (WritePrecondition::Absent, None) => Ok(Expect::Absent),
        (WritePrecondition::Absent, Some(_)) => Err(precondition_failed(target)),
        (WritePrecondition::ContentEquals(_), None) => Err(plain(FsErrorKind::PreconditionFailed { actual: None }, target)),
        (WritePrecondition::ContentEquals(expected), Some(_)) => {
            // Version first, content second: a change in between fails the check at the rename.
            let (meta, version) = stat_with_version(target).map_err(|e| io_error(&e, target))?;
            if !meta.is_file() {
                return Err(plain(FsErrorKind::PreconditionFailed { actual: None }, target));
            }
            let actual = fs::read(target).map_err(|e| io_error(&e, target))?;
            if &actual == expected { Ok(Expect::Version(version)) } else { Err(plain(FsErrorKind::PreconditionFailed { actual: Some(actual) }, target)) }
        }
        (WritePrecondition::FileEquals { .. }, _) => unreachable!("checked on the opened file above"),
    }
}

/// Filesystems that refuse fsync answer with one of these; durability is best-effort there.
fn sync_tolerated(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::PermissionDenied | io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput)
}

fn sync(file: &File) -> io::Result<()> {
    match file.sync_all() {
        Err(e) if sync_tolerated(&e) => Ok(()),
        other => other,
    }
}

fn temp_name(target: &Path) -> PathBuf {
    let id = uuid::Uuid::new_v4().simple().to_string();
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    // No leading dot: sync-drive folders refuse dot-prefixed names (Node).
    target.with_file_name(format!("{name}.mixdog-tmp-{}", &id[..8]))
}

/// Mode of the temp file: `mode` when given, else the existing target's, else 0o644 (Node). A given mode is the file's
/// from its creation: the umask can only take bits away, and the open handle gets the exact mode before any byte.
fn create_temp(tmp: &Path, existing: Option<&fs::Metadata>, mode: Option<u32>) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(mode.map_or_else(|| existing.map_or(0o644, |m| m.mode() & 0o777), |mode| mode & 0o7777));
    }
    #[cfg(not(unix))]
    let _ = existing;
    let file = options.open(tmp)?;
    #[cfg(unix)]
    if let Some(mode) = mode {
        use std::os::unix::fs::PermissionsExt;
        if let Err(e) = file.set_permissions(fs::Permissions::from_mode(mode & 0o7777)) {
            drop(file);
            let _ = fs::remove_file(tmp);
            return Err(e);
        }
    }
    #[cfg(not(unix))]
    let _ = mode;
    Ok(file)
}

/// Removes an empty `wx` placeholder; another writer's content is never deleted (Node). An error means an empty
/// file may still sit at `target`.
fn cleanup_empty_placeholder(target: &Path) -> io::Result<()> {
    match fs::metadata(target) {
        Ok(meta) if meta.len() == 0 => match fs::remove_file(target) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        },
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// The cleanup of a write cancelled before its rename: the temp file and a create's placeholder are removed, and
/// whatever could not be removed is named in the answer, since it is still on disk.
fn cancelled_write(target: &Path, tmp: &Path, placeholder: bool) -> FsError {
    let mut left = Vec::new();
    if let Err(e) = fs::remove_file(tmp)
        && e.kind() != io::ErrorKind::NotFound
    {
        left.push(AbsPath::new(tmp).expect("a resolved target is absolute"));
    }
    if placeholder && cleanup_empty_placeholder(target).is_err() {
        left.push(AbsPath::new(target).expect("a resolved target is absolute"));
    }
    plain(FsErrorKind::Cancelled { left }, target)
}

/// Deterministic points inside [`atomic_write`] for the tests: a hook set on the test's thread runs just before the
/// cancellation check that precedes the rename, and just after the rename.
#[cfg(test)]
mod publish_barrier {
    use std::cell::RefCell;
    use std::path::Path;

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    pub(super) enum Stage {
        BeforeRename,
        Renamed,
    }

    type Hook = Box<dyn FnMut(Stage, &Path, &Path)>;

    thread_local! {
        static HOOK: RefCell<Option<Hook>> = RefCell::new(None);
    }

    /// Runs `hook(stage, target, tmp)` at every barrier on this thread until the guard drops.
    pub(super) fn set(hook: impl FnMut(Stage, &Path, &Path) + 'static) -> Guard {
        HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
        Guard
    }

    pub(super) struct Guard;

    impl Drop for Guard {
        fn drop(&mut self) {
            HOOK.with(|slot| *slot.borrow_mut() = None);
        }
    }

    pub(super) fn reach(stage: Stage, target: &Path, tmp: &Path) {
        let taken = HOOK.with(|slot| slot.borrow_mut().take());
        if let Some(mut hook) = taken {
            hook(stage, target, tmp);
            HOOK.with(|slot| {
                let mut slot = slot.borrow_mut();
                if slot.is_none() {
                    *slot = Some(hook);
                }
            });
        }
    }
}

/// Test sleeper for [`publish_temp`]'s rename backoff loop: records delays instead of sleeping.
#[cfg(test)]
mod publish_sleep {
    use std::cell::RefCell;
    use std::time::Duration;

    type Hook = Box<dyn FnMut(Duration)>;

    thread_local! {
        static HOOK: RefCell<Option<Hook>> = RefCell::new(None);
    }

    pub(super) fn set(hook: impl FnMut(Duration) + 'static) -> Guard {
        HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
        Guard
    }

    pub(super) struct Guard;

    impl Drop for Guard {
        fn drop(&mut self) {
            HOOK.with(|slot| *slot.borrow_mut() = None);
        }
    }

    pub(super) fn sleep(delay: Duration) -> bool {
        let taken = HOOK.with(|slot| slot.borrow_mut().take());
        if let Some(mut hook) = taken {
            hook(delay);
            HOOK.with(|slot| {
                let mut slot = slot.borrow_mut();
                if slot.is_none() {
                    *slot = Some(hook);
                }
            });
            true
        } else {
            false
        }
    }
}

/// Makes the rename itself durable across power loss; unsupported on Windows (Node: best effort).
fn sync_directory(target: &Path) {
    if let Some(dir) = target.parent()
        && let Ok(handle) = File::open(dir)
    {
        let _ = handle.sync_all();
    }
}

/// Node: `writeRestoredFile` + chmod. The restore is published by rename, as the batch replaced the file: a read-only
/// file cannot be opened for writing, and a truncating open leaves a torn file when the write fails.
fn restore_in_place(path: &Path, content: &[u8], mode: Option<u32>) -> io::Result<()> {
    let tmp = temp_name(path);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    // Private from the first byte: the staging file has the file's own permissions, never the default ones.
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(mode.map_or(0o600, |mode| mode & 0o7777));
    }
    #[cfg(not(unix))]
    let _ = mode;
    // A name that exists is not ours: the failed open returns before anything is removed.
    let mut file = options.open(&tmp)?;
    let staged = (|| -> io::Result<()> {
        file.write_all(content)?;
        sync(&file)?;
        #[cfg(unix)]
        if let Some(mode) = mode {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&tmp, fs::Permissions::from_mode(mode & 0o7777))?;
        }
        Ok(())
    })()
    .and_then(|()| {
        drop(file);
        fs::rename(&tmp, path)
    });
    if staged.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    staged
}

struct PreImage {
    target: PathBuf,
    /// `None`: the file did not exist.
    content: Option<Vec<u8>>,
    mode: Option<u32>,
}

#[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
fn pre_image(target: &Path) -> Result<PreImage, FsError> {
    match fs::metadata(target) {
        Ok(meta) if meta.is_file() => {
            #[cfg(unix)]
            let mode = {
                use std::os::unix::fs::MetadataExt;
                Some(meta.mode())
            };
            #[cfg(not(unix))]
            let mode = None;
            let content = fs::read(target).map_err(|e| io_error(&e, target))?;
            Ok(PreImage { target: target.to_path_buf(), content: Some(content), mode })
        }
        Ok(meta) if meta.is_dir() => Err(plain(FsErrorKind::IsADirectory, target)),
        Ok(_) => Err(plain(FsErrorKind::Special, target)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(PreImage { target: target.to_path_buf(), content: None, mode: None }),
        Err(e) => Err(io_error(&e, target)),
    }
}

fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(from)?;
    if meta.file_type().is_symlink() {
        let target = fs::read_link(from)?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, to)?;
        #[cfg(windows)]
        if fs::metadata(from).is_ok_and(|m| m.is_dir()) {
            std::os::windows::fs::symlink_dir(target, to)?;
        } else {
            std::os::windows::fs::symlink_file(target, to)?;
        }
    } else if meta.is_dir() {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
    } else {
        fs::copy(from, to)?;
    }
    Ok(())
}

fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// The service's rename. Without `overwrite` it never replaces `to`, and a move it cannot make that way (another volume,
/// a filesystem or system without an exclusive rename) fails before anything moves.
#[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
fn rename_path(f: &Path, t: &Path, overwrite: bool) -> Result<(), FsError> {
    if !exists(f) {
        return Err(plain(FsErrorKind::NotFound, f));
    }
    if !overwrite {
        if exists(t) {
            return Err(plain(FsErrorKind::AlreadyExists, t));
        }
        return rename_no_replace(f, t).map_err(|e| match e.kind() {
            io::ErrorKind::AlreadyExists => io_error(&e, t),
            _ if crosses_devices(&e) => plain(FsErrorKind::NoExclusiveMove { other_volume: true }, f),
            _ if no_exclusive_rename(&e) => plain(FsErrorKind::NoExclusiveMove { other_volume: false }, f),
            _ => io_error(&e, f),
        });
    }
    match fs::rename(f, t) {
        Ok(()) => Ok(()),
        Err(e) if crosses_devices(&e) => copy_tree(f, t).and_then(|()| remove_any(f)).map_err(|e| io_error(&e, f)),
        Err(e) => Err(io_error(&e, f)),
    }
}

/// A test's stand-in for the system's exclusive rename: the next one on the test's thread answers as it says.
#[cfg(test)]
mod rename_seam {
    use std::cell::RefCell;
    use std::io;
    use std::path::Path;

    type Answer = Box<dyn FnOnce(&Path, &Path) -> io::Result<()>>;

    thread_local! {
        static ANSWER: RefCell<Option<Answer>> = RefCell::new(None);
    }

    pub(super) fn set(answer: impl FnOnce(&Path, &Path) -> io::Result<()> + 'static) {
        ANSWER.with(|slot| *slot.borrow_mut() = Some(Box::new(answer)));
    }

    pub(super) fn take() -> Option<Answer> {
        ANSWER.with(|slot| slot.borrow_mut().take())
    }
}

/// A rename that fails with `AlreadyExists` when `to` exists, the check and the rename being one step. Where the system
/// or the filesystem has no such rename it fails, and nothing moves.
fn rename_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(test)]
    if let Some(answer) = rename_seam::take() {
        return answer(from, to);
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let wide = |p: &Path| p.as_os_str().encode_wide().chain(std::iter::once(0)).collect::<Vec<u16>>();
        let (from, to) = (wide(from), wide(to));
        // Without MOVEFILE_REPLACE_EXISTING an existing `to` fails the move.
        // SAFETY: both buffers are NUL-terminated wide strings that outlive the call.
        if unsafe { windows_sys::Win32::Storage::FileSystem::MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(any(all(target_os = "linux", target_env = "gnu"), target_os = "macos"))]
    {
        use std::os::unix::ffi::OsStrExt;
        let c_path = |p: &Path| std::ffi::CString::new(p.as_os_str().as_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput));
        let (f, t) = (c_path(from)?, c_path(to)?);
        // A filesystem without an exclusive rename answers EINVAL (Linux) or ENOTSUP (macOS).
        // SAFETY (both calls): `f` and `t` are NUL-terminated C strings that outlive the call.
        #[cfg(target_os = "linux")]
        let renamed = unsafe { libc::renameat2(libc::AT_FDCWD, f.as_ptr(), libc::AT_FDCWD, t.as_ptr(), libc::RENAME_NOREPLACE) };
        #[cfg(target_os = "macos")]
        let renamed = unsafe { libc::renamex_np(f.as_ptr(), t.as_ptr(), libc::RENAME_EXCL) };
        if renamed == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
    }
    #[cfg(not(any(windows, all(target_os = "linux", target_env = "gnu"), target_os = "macos")))]
    {
        let _ = (from, to);
        Err(io::Error::new(io::ErrorKind::Unsupported, "this system has no rename that never replaces"))
    }
}

/// How [`rename_no_replace`] answers where the system or the filesystem has no rename that refuses to replace.
fn no_exclusive_rename(error: &io::Error) -> bool {
    #[cfg(target_os = "linux")]
    if matches!(error.raw_os_error(), Some(libc::EINVAL | libc::ENOSYS)) {
        return true;
    }
    #[cfg(target_os = "macos")]
    if error.raw_os_error() == Some(libc::ENOTSUP) {
        return true;
    }
    error.kind() == io::ErrorKind::Unsupported
}

/// `EXDEV` / `ERROR_NOT_SAME_DEVICE`.
fn crosses_devices(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(18) if cfg!(unix)) || matches!(error.raw_os_error(), Some(17) if cfg!(windows))
}

fn remove_any(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.is_dir() {
        fs::remove_dir_all(path)
    } else if meta.file_type().is_symlink() && fs::metadata(path).is_ok_and(|m| m.is_dir()) {
        // A directory symlink or junction is removed as a directory entry, never followed.
        fs::remove_dir(path)
    } else {
        fs::remove_file(path)
    }
}

/// A file opened for its search, as the search server opens it (`File::open`, serve_search/matching.rs:228). On Unix a
/// FIFO, a socket or a terminal is opened non-blocking and each of its reads waits with `poll` beside the reading
/// thread's cancel ([`unix_io`], [`cancel_io::current`]), so a cancel ends a read no writer would ever answer; any other
/// file reads as `std` reads it.
fn open_to_search(path: &Path) -> io::Result<Box<dyn Read + Send>> {
    #[cfg(unix)]
    return Ok(Box::new(unix_io::open(path, cancel_io::current())?));
    #[cfg(not(unix))]
    Ok(Box::new(File::open(path)?))
}

/// Node's name for a content search's request (`requestKind`, native-search-client.mjs:57-62), which a refusal for a
/// volume of given-up reads names ([`FsErrorKind::CancelStalled`]).
const CONTENT: &str = "content";

fn volume_of(path: &Path) -> String {
    #[cfg(windows)]
    {
        use std::path::Component;
        use std::path::Prefix;
        let Some(Component::Prefix(prefix)) = path.components().next() else { return String::new() };
        match prefix.kind() {
            Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => format!("{}:", char::from(drive).to_ascii_uppercase()),
            Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
                format!(r"\\{}\{}", server.to_string_lossy(), share.to_string_lossy()).to_lowercase()
            }
            Prefix::DeviceNS(device) => format!(r"\\.\{}", device.to_string_lossy()).to_lowercase(),
            Prefix::Verbatim(name) => format!(r"\\?\{}", name.to_string_lossy()).to_lowercase(),
        }
    }
    #[cfg(unix)]
    return unix_io::volume_of(path);
    #[cfg(not(any(windows, unix)))]
    {
        let _ = path;
        String::new()
    }
}

static KNOWN: LazyLock<Mutex<std::collections::HashMap<PathBuf, Known>>> = LazyLock::new(Default::default);
const KNOWN_ROOTS: usize = 4_096;
const KNOWN_FRESH: Duration = Duration::from_secs(5);

struct Known {
    volume: String,
    at: Instant,
    fixed: bool,
}

/// The volume `root` is admitted by: the one its last search found it on, else the one its text tells ([`volume_of`]).
fn known_volume(root: &Path) -> String {
    locked(&KNOWN).get(root).map_or_else(|| volume_of(root), |known| known.volume.clone())
}

/// The volume a search of `root` found within [`KNOWN_FRESH`].
#[cfg_attr(not(windows), allow(dead_code))]
fn fresh_volume(root: &Path) -> Option<String> {
    locked(&KNOWN).get(root).filter(|known| known.at.elapsed() < KNOWN_FRESH).map(|known| known.volume.clone())
}

fn remember_volume(root: &Path, (volume, fixed): (&str, bool)) {
    let mut known = locked(&KNOWN);
    if known.len() >= KNOWN_ROOTS && !known.contains_key(root) {
        known.clear();
    }
    known.insert(root.to_path_buf(), Known { volume: volume.to_owned(), at: Instant::now(), fixed });
}

fn telling(root: &Path) -> String {
    format!("telling {}", root.to_string_lossy())
}

/// `root`'s volume by the filesystem's identity and whether it is fixed by the text ([`Known`]): [`volume_id`] on
/// Windows; on Unix the device of the mount its canonical path lies under ([`unix_io::tell`]).
#[cfg_attr(not(feature = "replay-controls"), allow(dead_code))]
fn root_volume_id(root: &Path) -> Option<(String, bool)> {
    #[cfg(windows)]
    return volume_id(root);
    #[cfg(unix)]
    return unix_io::tell(root, unix_io::mount_table()).ok().map(|told| (told.volume, told.fixed)).filter(|(v, _)| !v.is_empty());
    #[cfg(not(any(windows, unix)))]
    {
        let _ = root;
        None
    }
}

/// The volume `path` lies on by the filesystem's own identity, on Windows: the volume GUID of the volume mount point
/// `GetVolumePathNameW` finds for it, which follows junctions and mounted folders (`C:\x\j\a`, `j` a junction to a
/// folder of D:, is on D:'s volume); a network share by its `\\server\share` (a mapped drive by the share it maps, a
/// `subst` drive by the folder it stands for). `None` when it cannot be told (a path no volume answers for). It reads
/// on the volumes the path passes through, so only a producer calls it, as its first call ([`Volumes::start`]). With
/// it, whether the volume is fixed by the path's text ([`Known`]): its volume mount point is the root of the drive or
/// share the text names, found without a `subst` or mapped drive's step.
#[cfg(windows)]
fn volume_id(path: &Path) -> Option<(String, bool)> {
    use std::os::windows::ffi::OsStrExt as _;
    use windows_sys::Win32::Storage::FileSystem::GetVolumeNameForVolumeMountPointW;
    use windows_sys::Win32::Storage::FileSystem::GetVolumePathNameW;
    use windows_sys::Win32::Storage::FileSystem::QueryDosDeviceW;
    let wide = |s: &std::ffi::OsStr| s.encode_wide().chain(Some(0)).collect::<Vec<u16>>();
    let text = |buf: &[u16]| String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(buf.len())]);
    let mut resolved = path.to_path_buf();
    // A `subst` drive stands for a folder, which may be on another such drive: a few steps at most.
    for step in 0..4 {
        let name = wide(resolved.as_os_str());
        let mut point = vec![0u16; 32_768];
        // SAFETY: `name` is NUL-terminated and `point` holds the length given.
        if unsafe { GetVolumePathNameW(name.as_ptr(), point.as_mut_ptr(), point.len() as u32) } == 0 {
            return None;
        }
        let point = text(&point);
        let fixed = step == 0 && own_root(path, &point);
        let mut guid = [0u16; 64];
        // SAFETY: the mount point is NUL-terminated and `guid` holds the length given.
        if unsafe { GetVolumeNameForVolumeMountPointW(wide(point.as_ref()).as_ptr(), guid.as_mut_ptr(), guid.len() as u32) } != 0 {
            return Some((text(&guid).to_ascii_lowercase(), fixed));
        }
        let bare = point.strip_prefix(r"\\?\").unwrap_or(&point);
        let Some(drive) = bare.get(..2).filter(|d| d.ends_with(':') && d.as_bytes()[0].is_ascii_alphabetic()) else {
            return Some((share_key(&point), fixed));
        };
        let mut target = vec![0u16; 32_768];
        // SAFETY: the drive name is NUL-terminated and `target` holds the length given.
        if unsafe { QueryDosDeviceW(wide(drive.as_ref()).as_ptr(), target.as_mut_ptr(), target.len() as u32) } == 0 {
            return Some((drive.to_ascii_lowercase(), false));
        }
        let target = text(&target);
        if let Some(share) = redirected_share(&target) {
            return Some((share, false));
        }
        let Some(folder) = target.strip_prefix(r"\??\") else { return Some((target.to_ascii_lowercase(), false)) };
        let rest: PathBuf = resolved.components().filter(|c| matches!(c, std::path::Component::Normal(_))).collect();
        resolved = PathBuf::from(folder).join(rest);
    }
    None
}

/// Whether `point`, the volume mount point `GetVolumePathNameW` found for `path`, is the root of the drive or share
/// `path`'s text names ([`volume_of`]): `C:\` for `C:\x`, `\\server\share\` for `\\server\share\x`.
#[cfg(windows)]
fn own_root(path: &Path, point: &str) -> bool {
    let point = point.strip_prefix(r"\\?\UNC\").map_or_else(|| point.strip_prefix(r"\\?\").unwrap_or(point).to_owned(), |rest| format!(r"\\{rest}"));
    point.trim_end_matches('\\').eq_ignore_ascii_case(&volume_of(path))
}

/// A network volume mount point as a key: `\\?\UNC\server\share\` and `\\server\share\` as `\\server\share\`,
/// lowercased.
#[cfg_attr(not(windows), allow(dead_code))]
fn share_key(point: &str) -> String {
    let point = point.strip_prefix(r"\\?\UNC\").map_or_else(|| point.to_owned(), |rest| format!(r"\\{rest}"));
    let mut key = point.to_lowercase();
    if !key.ends_with('\\') {
        key.push('\\');
    }
    key
}

/// The share a mapped drive's device target names (`QueryDosDeviceW`): `\Device\LanmanRedirector\;Z:0000…\srv\share`
/// or `\Device\Mup\;LanmanRedirector\;Z:0000…\srv\share\sub` is `\\srv\share\` ([`share_key`]); `None` for a target
/// that is not a redirected drive.
#[cfg_attr(not(windows), allow(dead_code))]
fn redirected_share(target: &str) -> Option<String> {
    let parts: Vec<&str> = target.split('\\').collect();
    let drive = parts.iter().rposition(|part| part.starts_with(';') && part.contains(':'))?;
    let (server, share) = (parts.get(drive + 1)?, parts.get(drive + 2)?);
    (!server.is_empty() && !share.is_empty()).then(|| share_key(&format!(r"\\{server}\{share}")))
}

/// The matcher Node's resident search server compiles (serve_search/matching.rs `CompiledMatcher`).
#[derive(Clone)]
enum Compiled {
    Rust(grep::regex::RegexMatcher),
    Pcre2(grep::pcre2::RegexMatcher),
}

/// Node's server's `build_matcher` (serve_search/matching.rs:11-40): PCRE2 when the request asks for it, else the Rust
/// engine on `\n`-terminated lines; a multi-line search drops the terminator and lets `.` match a line break
/// (`--multiline-dotall`). The error is the parser's own text.
fn compile(request: &SearchRequest) -> Result<Compiled, String> {
    if request.pcre2 {
        return grep::pcre2::RegexMatcherBuilder::new()
            .caseless(!request.case_sensitive)
            .fixed_strings(!request.regex)
            .multi_line(true)
            .dotall(request.multiline)
            .utf(true)
            .ucp(true)
            .jit_if_available(true)
            .build(&request.pattern)
            .map(Compiled::Pcre2)
            .map_err(|error| error.to_string());
    }
    let mut builder = grep::regex::RegexMatcherBuilder::new();
    builder.case_insensitive(!request.case_sensitive).fixed_strings(!request.regex).multi_line(true).dot_matches_new_line(request.multiline);
    if !request.multiline {
        builder.line_terminator(Some(b'\n'));
    }
    builder.build(&request.pattern).map(Compiled::Rust).map_err(|error| error.to_string())
}

/// The request's globs, then the resident search server's implicit `.git` exclusions
/// (`serve_search/keys.rs`, `prune_globs`): kept unless the root is itself inside a `.git` directory.
fn overrides_for(root: &Path, mut globs: Vec<String>) -> Result<ignore::overrides::Override, ignore::Error> {
    if !root.components().any(|c| c.as_os_str() == ".git") {
        globs.push("!**/.git".to_owned());
        globs.push("!**/.git/**".to_owned());
    }
    let mut overrides = OverrideBuilder::new(root);
    for glob in &globs {
        overrides.add(glob)?;
    }
    overrides.build()
}

/// The include globs as one matcher (`None`: no include, every file stays), in the override's glob syntax.
fn include_matcher(root: &Path, globs: &[String]) -> Result<Option<ignore::gitignore::Gitignore>, ignore::Error> {
    if globs.is_empty() {
        return Ok(None);
    }
    let mut matcher = ignore::gitignore::GitignoreBuilder::new(root);
    for glob in globs {
        matcher.add_line(None, glob)?;
    }
    matcher.build().map(Some)
}

fn invalid_pattern(error: &ignore::Error, root: &Path) -> FsError {
    plain(FsErrorKind::InvalidPattern { message: error.to_string() }, root)
}

/// Node: `apply_ignore_rules` (`--no-ignore` turns off all four sources; `--no-require-git` honours them outside a
/// repository).
fn ignore_rules(builder: &mut WalkBuilder, respect_ignore: bool, require_git: bool) {
    if !respect_ignore {
        builder.ignore(false).git_ignore(false).git_global(false).git_exclude(false);
    } else if !require_git {
        builder.require_git(false);
    }
}

/// The search server's `max_columns` (serve_search/matching.rs:276-277, `.max_columns(500)` with
/// `.max_columns_preview(true)`).
const MAX_COLUMNS: u64 = 500;

/// What the printer writes, shared with the sink that reads each match's line back.
#[derive(Clone, Default)]
struct Printed(Rc<RefCell<Vec<u8>>>);

impl Write for Printed {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Match before the printer clips long lines. A source line remains one paging unit even with several matches.
fn matched_parts<M: Matcher>(searcher: &Searcher, matcher: &M, found: &SinkMatch<'_>) -> io::Result<Vec<(u64, u64, String)>> {
    let range = found.bytes_range_in_buffer();
    let buffer = found.buffer();
    let end = if searcher.multi_line_with_matcher(matcher) { buffer.len() } else { range.end - usize::from(found.bytes().ends_with(b"\n")) };
    let mut rows = Vec::<(u64, u64, String)>::new();
    let mut line = found.line_number().unwrap_or(0);
    let mut start = range.start;
    let mut cursor = start;
    matcher
        .find_iter_at(&buffer[..end], range.start, |m| {
            if m.start() >= range.end {
                return false;
            }
            if m.is_empty() {
                return true;
            }
            for gap in buffer[cursor..m.start()].split_inclusive(|byte| *byte == b'\n') {
                cursor += gap.len();
                if gap.ends_with(b"\n") {
                    line += 1;
                    start = cursor;
                }
            }
            for part in buffer[cursor..m.end().min(range.end)].split_inclusive(|byte| *byte == b'\n') {
                let text = part.strip_suffix(b"\n").unwrap_or(part);
                if !text.is_empty() {
                    if rows.last().is_none_or(|row| row.0 != line) {
                        rows.push((line, (cursor - start) as u64 + 1, String::new()));
                    }
                    let row = &mut rows.last_mut().expect("the current row").2;
                    if row.len() <= MAX_COLUMNS as usize {
                        if !row.is_empty() {
                            row.push('\t');
                        }
                        let room = (MAX_COLUMNS as usize).saturating_sub(row.len());
                        let clipped = &text[..text.len().min(room)];
                        let complete = match std::str::from_utf8(clipped) {
                            Err(error) if text.len() > room && error.error_len().is_none() => &clipped[..error.valid_up_to()],
                            _ => clipped,
                        };
                        row.push_str(&String::from_utf8_lossy(complete));
                        if text.len() > room {
                            row.push_str(" [... omitted end of long line]");
                        }
                    }
                }
                cursor += part.len();
                if part.ends_with(b"\n") {
                    line += 1;
                    start = cursor;
                }
            }
            true
        })
        .map_err(|error| io::Error::other(error.to_string()))?;
    Ok(rows)
}

/// Count a line once in line mode. Multiline lookarounds need the searcher's full input, but only matches
/// starting inside the reported block belong to this count.
fn match_count<M: Matcher>(searcher: &Searcher, matcher: &M, found: &SinkMatch<'_>, check: impl Fn() -> io::Result<()>) -> io::Result<u64> {
    check()?;
    if !searcher.multi_line_with_matcher(matcher) {
        return Ok(1);
    }
    let range = found.bytes_range_in_buffer();
    let buffer = found.buffer();
    let mut count = 0;
    let mut cancelled = Ok(());
    matcher
        .find_iter_at(buffer, range.start, |m| {
            if m.start() >= range.end {
                return false;
            }
            cancelled = check();
            if cancelled.is_err() {
                return false;
            }
            count += 1;
            true
        })
        .map_err(|error| io::Error::other(error.to_string()))?;
    cancelled?;
    Ok(count)
}

/// One item per printed line, printed by the printer Node's search server prints with: grep-printer's standard printer
/// built as serve_search builds it (matching.rs:271-278: no heading, no path, `max_columns(500)` with preview, no
/// colour), fed by the same searcher, so a long line's trigger and preview are the crate's own; a multi-line match is a
/// line each. The column is the first match's byte start (1 on a match's later lines). Stops the file when the request's
/// match budget is spent or the stream is closed.
struct Collect<'a, P, M> {
    /// The printer's sink, and what it writes.
    printer: P,
    printed: Printed,
    matcher: &'a M,
    path: &'a AbsPath,
    /// Where its items go, with the request's budget ([`Turn`]).
    turn: &'a mut dyn Turn,
    how: How,
    /// Matches queued from this file.
    sent: usize,
    /// The stream was closed under the sink.
    closed: bool,
    /// Binary detection quit this file.
    binary: bool,
}

impl<P: Sink<Error = io::Error>, M: Matcher> Sink for Collect<'_, P, M> {
    type Error = io::Error;

    fn begin(&mut self, searcher: &Searcher) -> Result<bool, io::Error> {
        self.printer.begin(searcher)
    }

    fn binary_data(&mut self, searcher: &Searcher, binary_byte_offset: u64) -> Result<bool, io::Error> {
        self.binary = true;
        self.printer.binary_data(searcher, binary_byte_offset)
    }

    fn finish(&mut self, searcher: &Searcher, finish: &SinkFinish) -> Result<(), io::Error> {
        self.printer.finish(searcher, finish)
    }

    fn matched(&mut self, searcher: &Searcher, found: &SinkMatch<'_>) -> Result<bool, io::Error> {
        // Nothing of the match is built before its file's turn: a reader waiting for it holds no item.
        self.turn.wait()?;
        if *self.turn.left() == Some(0) {
            return Ok(false);
        }
        let printed = if self.how.only_matching {
            matched_parts(searcher, self.matcher, found)?
        } else {
            self.printer.matched(searcher, found)?;
            let column = self.matcher.find(found.bytes()).ok().flatten().map_or(0, |m| m.start()) as u64 + 1;
            let first = found.line_number().unwrap_or(0);
            (first..)
                .zip(String::from_utf8_lossy(&self.printed.0.take()).lines())
                .map(|(line, row)| (line, if line == first { column } else { 1 }, row.split_once(':').map_or(row, |(_, text)| text).to_owned()))
                .collect()
        };
        let mut count = match_count(searcher, self.matcher, found, || Ok(()))?;
        for (line, column, text) in printed {
            if !self.turn.emit(SearchMatch { path: self.path.clone(), line, column, text, count }) {
                self.closed = true;
                return Ok(false);
            }
            count = 0;
            self.sent += 1;
            let left = self.turn.left();
            if let Some(left) = left.as_mut() {
                *left -= 1;
            }
            if *left == Some(0) {
                break;
            }
        }
        Ok(*self.turn.left() != Some(0) && !self.how.first_per_file)
    }
}

/// Where a file's items go: the stream's queue, at once ([`Queue`]), or, for a file a parallel search's reader
/// searches, the queue from its turn to be delivered on ([`Lane`]).
trait Turn {
    /// Waits for the file's turn; an error (the stop, the deadline, the search's end) ends the file's search.
    fn wait(&mut self) -> io::Result<()>;
    /// The request's budget, spent per printed line (after [`Turn::wait`]).
    fn left(&mut self) -> &mut Option<usize>;
    /// Queues an item (after [`Turn::wait`]); `false` once the stream takes no more.
    fn emit(&mut self, item: SearchMatch) -> bool;
}

/// The scan's own file: its items go to the queue at once.
struct Queue<'a> {
    out: &'a Out<SearchMatch>,
    left: &'a mut Option<usize>,
    found: &'a dyn Fn(),
}

impl Turn for Queue<'_> {
    fn wait(&mut self) -> io::Result<()> {
        Ok(())
    }

    fn left(&mut self) -> &mut Option<usize> {
        self.left
    }

    fn emit(&mut self, item: SearchMatch) -> bool {
        let matched = item.line > 0 || item.count > 0;
        let queued = self.out.send(Ok(item));
        if queued && matched {
            (self.found)();
        }
        queued
    }
}

/// Keep only the file's total; the producer sends it after a successful scan, so a failed file emits no partial row.
struct Summarize<'a, M> {
    matcher: &'a M,
    ctl: &'a Control,
    first_per_file: bool,
    count: Option<u64>,
    binary: bool,
}

impl<M: Matcher> Sink for Summarize<'_, M> {
    type Error = io::Error;

    fn binary_data(&mut self, _searcher: &Searcher, _binary_byte_offset: u64) -> Result<bool, io::Error> {
        self.binary = true;
        Ok(true)
    }

    fn matched(&mut self, searcher: &Searcher, found: &SinkMatch<'_>) -> Result<bool, io::Error> {
        if self.first_per_file {
            // One block of a multiline search may hold many matches: the first is the one counted.
            self.count = Some(1);
            return Ok(false);
        }
        *self.count.get_or_insert(0) += match_count(searcher, self.matcher, found, || self.ctl.check())?;
        Ok(true)
    }
}

/// Items a stream holds ahead of its consumer, the capacity of its queue; the producer waits while it is full.
pub const QUEUE: usize = 256;

/// The bytes of items a stream holds ahead of its consumer ([`Weigh`]: a match's text and path, an entry's path): the
/// producer waits to queue an item that would take the queue past this. An item larger than this alone waits for an
/// empty queue, so the queue holds at most `QUEUE_BYTES`, or one item when one is larger; a long line's preview (its
/// first 500 grapheme clusters, as the printer writes it) is kept whole, as Node's server prints it.
///
/// What one search holds is bounded by the searcher's heap limit ([`search_heap_bytes`], 32 MiB): a line longer than
/// its buffer can take fails the file's search, as in Node's server (a 100 MB line is such a line: the file answers a
/// read failure, and its buffer stopped growing at the limit). A match's preview is part of its line, so it is at most
/// that too; the producer holds the buffer, the printer's copy of the line it prints and the item it builds from it,
/// beside a queue of `QUEUE_BYTES` or that one item.
pub const QUEUE_BYTES: usize = 1 << 20;

/// What a queued item weighs against [`QUEUE_BYTES`].
trait Weigh {
    fn weight(&self) -> usize;
}

impl Weigh for SearchMatch {
    fn weight(&self) -> usize {
        self.text.len() + self.path.as_path().as_os_str().len()
    }
}

impl Weigh for DirEntry {
    fn weight(&self) -> usize {
        self.path.as_path().as_os_str().len()
    }
}

impl Weigh for WalkEntry {
    fn weight(&self) -> usize {
        self.path.as_path().as_os_str().len()
    }
}

impl<T: Weigh> Weigh for Result<T, FsError> {
    fn weight(&self) -> usize {
        match self {
            Ok(item) => item.weight(),
            Err(error) => error.path.as_ref().map_or(0, |p| p.as_path().as_os_str().len()),
        }
    }
}

/// How long a producer its stream let go of may take to end before it is given up ([`Producers::give_up`]): Node's
/// `CANCEL_GRACE_MS` (native-search-client.mjs:28), after which its client ends the search server whose search did not
/// stop (`armNativeCancellationWatchdog`, :501-520); `MIXDOG_SEARCH_CANCEL_GRACE_MS` replaces it as there
/// ([`cancel_grace`]).
const CLOSE_GRACE: Duration = Duration::from_secs(1);

/// The bytes one read of a searched file asks for: the stop and the deadline are checked before each, as Node's search
/// server checks them before each read of its 64 KiB chunks (`serve_search/matching.rs`, `CancellableReader`).
const READ_CHUNK: usize = 64 * 1024;

/// The walks Node does not send to its search server (`WalkRequest::server` `None`: the listing, read's same-name scan)
/// that run at once, process-wide; the rest wait for one to end. Node runs those in its own process, unbounded; this
/// bounds the threads they take.
pub const MAX_LOCAL_PRODUCERS: usize = 64;

/// The given-up producer threads one volume may hold ([`Producers::give_up`]). Once a volume holds this many, a stream
/// that would read on it is answered with Node's answer to a request whose server was ended for a cancel that did not
/// take ([`FsErrorKind::CancelStalled`]): at once when made or admitted, starting no thread, when its root's volume is
/// fixed by its text, else by its producer once it told that volume afresh ([`Stuck::admission`]), or by its producer
/// before a call that would read on it. Node gives that answer too, after its client ended the stuck server
/// (native-search-client.mjs:501-520); here it comes sooner, without the wait. The count falls as the stuck reads
/// return. The searches already reading on the volume when it reached this many may still be given up: the threads one
/// volume holds never pass [`SchedulerConfig::max_stranded_per_volume`].
pub const MAX_STUCK_PER_VOLUME: usize = 8;

/// The given-up producer threads the process may hold over every volume: three volumes' worth. Once it holds this many,
/// a stream is refused with the same answer whatever volume it would read on, one with fewer than
/// [`MAX_STUCK_PER_VOLUME`] included (a volume at its own bound refuses it anyway), at the same points; the count falls
/// as the stuck reads return. The threads the process holds never pass [`SchedulerConfig::max_stranded_total`]
/// (23 + 8 + 1 + 64 = 96 with the defaults). At 24 stranded threads every search is refused: this protects the process,
/// and Node's server would be dead in that state.
pub const MAX_STUCK_TOTAL: usize = 3 * MAX_STUCK_PER_VOLUME;

/// A producer's state, changed only under [`Producers`]' lock, so each start, release, give-up and end is counted once.
const WAITING: u8 = 0;
const RUNNING: u8 = 1;
const RELEASED: u8 = 2;
const ENDED: u8 = 3;
const STALLED: u8 = 4;

/// What a stream stands for: the search-server request class it is admitted as (`None`: a walk Node does not send to
/// its server, [`SchedulerConfig::local`]), its root and the volume it is admitted by ([`known_volume`]), and Node's
/// name for its request's kind (`requestKind`, native-search-client.mjs:57-62: `content`, `file inventory`, `fuzzy`).
struct Origin {
    server: Option<SearchClass>,
    root: PathBuf,
    volume: String,
    search: &'static str,
}

impl Origin {
    fn new(server: Option<SearchClass>, root: &Path, search: &'static str) -> Self {
        Self { server, root: root.to_path_buf(), volume: known_volume(root), search }
    }
}

/// One volume's given-up producer threads: each holds a clone of `marks` until it ends ([`Ticket::stuck`]), so their
/// number is the clones alive besides this one. `last`: Node's name for the request of the latest one given up, which
/// the volume's refusals name, as Node's names the request whose cancel stalled.
struct Volume {
    marks: Arc<()>,
    last: &'static str,
}

impl Volume {
    fn stuck(&self) -> usize {
        Arc::strong_count(&self.marks) - 1
    }
}

/// `mutex`'s value, a poisoned lock taken as it is.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn class_index(class: SearchClass) -> usize {
    match class {
        SearchClass::Interactive => 0,
        SearchClass::Fuzzy => 1,
        SearchClass::Bulk => 2,
    }
}

/// When a search's deadline passes.
#[derive(Clone, Copy, Default)]
struct Deadline {
    /// The soft deadline ([`SearchRequest::deadline`]).
    at: Option<Instant>,
    /// A replay's scripted deadline ([`deadline_script`]): it passes once this many files with matches were searched,
    /// or when the search ends, whichever comes first.
    #[cfg(feature = "replay-controls")]
    after_files: Option<usize>,
}

/// What a stream's queue holds, reserved by its producer ([`Control::reserve`]) and given back by its consumer
/// ([`Control::taken`]).
#[derive(Default)]
struct Queued {
    items: usize,
    bytes: usize,
}

/// What a stream and its producer thread share.
struct Control {
    /// Set by `close` and by dropping the stream ([`Control::halt`]): the producer ends at its next check.
    stop: AtomicBool,
    /// The items in the queue and their bytes ([`QUEUE`], [`QUEUE_BYTES`]); a served stream's until its consumer in the
    /// other process has taken them ([`Served`]).
    queued: Mutex<Queued>,
    /// Notified when an item leaves the queue and when the stream stops.
    room: Condvar,
    deadline: Deadline,
    /// Files searched that had matches (for [`Deadline::after_files`]).
    #[cfg(feature = "replay-controls")]
    files_with_lines: AtomicUsize,
    /// The producer is inside one file's search. A deadline that passes now is reported by the file's next read; a read
    /// that never returns leaves the stream unanswered, as Node's server, stuck in a file, never answers.
    in_file: AtomicBool,
    /// A text search's link to the thread making its blocking calls ([`IoLink`]), woken by [`Control::halt`].
    link: OnceLock<Arc<IoLink>>,
    /// A text search's files read on several threads ([`Window`]), ended by [`Control::halt`].
    window: OnceLock<Arc<Window>>,
    /// The search hands, or handed, its walk over to read on several threads ([`Parallel::start`]): set before the
    /// window is, so a stream that ends meanwhile lets go of the threads in flight ([`Streamed::next`]).
    parallel: AtomicBool,
    /// A test's deadline, passed when it says ([`pause::expire`]).
    #[cfg(test)]
    forced: AtomicBool,
    /// A test's deadline of the stream's own wait, passed when it says ([`pause::expire_stream`]).
    #[cfg(test)]
    stream_forced: (AtomicBool, tokio::sync::Notify),
    #[cfg(test)]
    parked: AtomicUsize,
}

impl Control {
    fn new(deadline: Deadline) -> Self {
        Self {
            stop: AtomicBool::new(false),
            queued: Mutex::new(Queued::default()),
            room: Condvar::new(),
            deadline,
            #[cfg(feature = "replay-controls")]
            files_with_lines: AtomicUsize::new(0),
            in_file: AtomicBool::new(false),
            link: OnceLock::new(),
            window: OnceLock::new(),
            parallel: AtomicBool::new(false),
            #[cfg(test)]
            forced: AtomicBool::new(false),
            #[cfg(test)]
            stream_forced: (AtomicBool::new(false), tokio::sync::Notify::new()),
            #[cfg(test)]
            parked: AtomicUsize::new(0),
        }
    }

    /// Ends once the deadline `at` has passed for the stream waiting on its producer.
    async fn passes(&self, at: Instant) {
        #[cfg(test)]
        {
            let told = self.stream_forced.1.notified();
            let mut told = std::pin::pin!(told);
            told.as_mut().enable();
            if self.stream_forced.0.load(Ordering::SeqCst) {
                return;
            }
            tokio::select! {
                () = &mut told => {}
                () = tokio::time::sleep_until(at.into()) => {}
            }
        }
        #[cfg(not(test))]
        tokio::time::sleep_until(at.into()).await;
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    fn check(&self) -> io::Result<()> {
        if self.stopped() {
            return Err(io::Error::other(Halt::Stopped));
        }
        if self.expired() {
            return Err(io::Error::other(Halt::Deadline));
        }
        Ok(())
    }

    /// Stops the producer, waking it if it waits for room in the queue or for a blocking call's answer.
    fn halt(&self) {
        self.stop.store(true, Ordering::SeqCst);
        {
            let _queued = locked(&self.queued);
            self.room.notify_all();
        }
        if let Some(link) = self.link.get() {
            link.wake();
        }
        if let Some(window) = self.window.get() {
            window.stop();
        }
    }

    /// Takes a place and `weight` bytes of the queue, waiting while it holds [`QUEUE`] items or the bytes would take it
    /// past [`QUEUE_BYTES`] (an item larger than that waits for an empty queue); `false` once the stream is stopped.
    fn reserve(&self, weight: usize) -> bool {
        let mut queued = locked(&self.queued);
        loop {
            if self.stopped() {
                return false;
            }
            if queued.items < QUEUE && (queued.bytes == 0 || queued.bytes + weight <= QUEUE_BYTES) {
                queued.items += 1;
                queued.bytes += weight;
                return true;
            }
            #[cfg(test)]
            self.parked.fetch_add(1, Ordering::SeqCst);
            queued = self.room.wait(queued).unwrap_or_else(PoisonError::into_inner);
            #[cfg(test)]
            self.parked.fetch_sub(1, Ordering::SeqCst);
        }
    }

    /// The consumer took an item of `weight` bytes off the queue.
    fn taken(&self, weight: usize) {
        let mut queued = locked(&self.queued);
        // A stream that is one error ([`one_item`]) queued it without reserving it.
        queued.items = queued.items.saturating_sub(1);
        queued.bytes = queued.bytes.saturating_sub(weight);
        self.room.notify_all();
    }

    fn expired(&self) -> bool {
        #[cfg(test)]
        if self.forced.load(Ordering::SeqCst) {
            return true;
        }
        #[cfg(feature = "replay-controls")]
        if self.deadline.after_files.is_some_and(|n| self.files_with_lines.load(Ordering::SeqCst) >= n) {
            return true;
        }
        self.deadline.at.is_some_and(|at| Instant::now() >= at)
    }

    /// The check after the search's last file (Node's `handle_content_search` checks its deadline once more).
    fn expired_at_end(&self) -> bool {
        #[cfg(feature = "replay-controls")]
        if self.deadline.after_files.is_some() {
            return true;
        }
        self.expired()
    }

    /// A searched file had matches.
    fn file_with_lines(&self) {
        #[cfg(feature = "replay-controls")]
        self.files_with_lines.fetch_add(1, Ordering::SeqCst);
    }
}

/// The producer's end of a stream.
struct Out<T> {
    tx: mpsc::Sender<Result<T, FsError>>,
    ctl: Arc<Control>,
}

impl<T> Clone for Out<T> {
    fn clone(&self) -> Self {
        Self { tx: self.tx.clone(), ctl: self.ctl.clone() }
    }
}

impl<T: Weigh> Out<T> {
    /// Queues `item`, waiting while the queue is full, in items or in bytes; `false` once the stream is stopped or gone.
    fn send(&self, item: Result<T, FsError>) -> bool {
        self.ctl.reserve(item.weight()) && !self.ctl.stopped() && self.tx.blocking_send(item).is_ok()
    }
}

fn timed_out(path: Option<AbsPath>) -> FsError {
    FsError::new(FsErrorKind::TimedOut, path)
}

/// The search's walk, one entry at a time: a file to search, another entry (`None`), or a walk error.
type Listing = Box<dyn Iterator<Item = Result<Option<PathBuf>, FsError>> + Send>;
/// Opens a file for its search.
type Opener = Box<dyn Fn(&Path) -> io::Result<Box<dyn Read + Send>> + Send>;

/// What a text search asks of the thread making its blocking calls ([`serve`]).
enum Ask {
    /// The walk's next entry.
    Next,
    /// Open this file (the previous one is closed).
    Open(PathBuf),
    /// Read at most this many bytes of the open file.
    Read(usize),
    /// Walk the rest of the tree into this window ([`walk_into`]) if every call reads on the root's volume, searching
    /// its files with this reader while it has no other.
    Parallel(Arc<Window>, Box<dyn ReadFiles>),
}

/// That thread's answer; a read's bytes are in [`IoState::bytes`].
enum Answer {
    Next(Option<Result<Option<PathBuf>, FsError>>),
    Open(io::Result<()>),
    Read(io::Result<usize>),
    /// It walks into the window from now on.
    Parallel(bool),
}

#[derive(Default)]
struct IoState {
    asked: Option<Ask>,
    answer: Option<Answer>,
    /// The bytes of the last read, handed over.
    bytes: Vec<u8>,
    /// The scan has ended: the serving thread ends at its next turn, and drops a late answer.
    done: bool,
}

#[derive(Default)]
struct IoLink {
    state: Mutex<IoState>,
    changed: Condvar,
}

impl IoLink {
    /// Asks the serving thread and waits for its answer, with the state still locked so a read's bytes can be taken;
    /// `None` once the stream is stopped (the serving thread may still be in its call).
    fn ask(&self, ctl: &Control, ask: Ask) -> Option<(Answer, MutexGuard<'_, IoState>)> {
        let mut state = locked(&self.state);
        state.asked = Some(ask);
        self.changed.notify_all();
        loop {
            if let Some(answer) = state.answer.take() {
                return Some((answer, state));
            }
            if ctl.stopped() {
                return None;
            }
            state = self.changed.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// The serving thread's next ask; `None` once the scan has ended.
    fn next_ask(&self) -> Option<Ask> {
        let mut state = locked(&self.state);
        loop {
            if state.done {
                return None;
            }
            if let Some(ask) = state.asked.take() {
                return Some(ask);
            }
            state = self.changed.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Hands `answer`, and a read's `bytes`, to the scan; `false` once the scan has ended.
    fn answer(&self, answer: Answer, bytes: &[u8]) -> bool {
        let mut state = locked(&self.state);
        if state.done {
            return false;
        }
        state.bytes.clear();
        state.bytes.extend_from_slice(bytes);
        state.answer = Some(answer);
        self.changed.notify_all();
        true
    }

    /// The scan has ended, done or stopped: its buffer is freed, and the serving thread ends at its next turn.
    fn finish(&self) {
        let mut state = locked(&self.state);
        state.done = true;
        state.bytes = Vec::new();
        state.asked = None;
        state.answer = None;
        self.changed.notify_all();
    }

    /// Wakes a scan waiting for an answer: its stream stopped.
    fn wake(&self) {
        let _state = locked(&self.state);
        self.changed.notify_all();
    }
}

fn charged(mounts: Option<&[(PathBuf, String)]>, root_volume: &str, path: &Path) -> String {
    match mounts {
        Some(mounts) => mounts
            .iter()
            .filter(|(point, _)| path.starts_with(point))
            .max_by_key(|(point, _)| point.components().count())
            .map_or_else(|| root_volume.to_owned(), |(_, volume)| volume.clone()),
        None => format!("unknown mount {}", path.to_string_lossy()),
    }
}

/// The mount points a walk may read on below its root, each with its volume, `None` when the table cannot be read
/// ([`charged`]): Unix, the kernel's table ([`unix_io::mount_table`]); elsewhere none, as a walk follows no junction,
/// mounted folder or link (Node's walk does not either).
type MountTable = Box<dyn Fn() -> Option<Vec<(PathBuf, String)>> + Send>;

fn mount_table() -> MountTable {
    #[cfg(unix)]
    return Box::new(unix_io::mount_table);
    #[cfg(not(unix))]
    Box::new(|| Some(Vec::new()))
}

/// A searched file as the scan reads it: through the serving thread, at most [`READ_CHUNK`] bytes at a time, each read
/// after a check of the stop and the deadline.
struct Linked<'a> {
    link: &'a IoLink,
    ctl: &'a Control,
}

/// A text search's scan ([`Searching`]), on a thread of its own. Its end, however it ends, ends the serving thread's
/// wait ([`IoLink::finish`]).
struct Scan {
    searcher: Searcher,
    left: Option<usize>,
    how: How,
    link: Arc<IoLink>,
    /// How it reads on several threads once the tree proves large; `None`: never.
    parallel: Option<Parallel>,
    #[cfg(feature = "count-jobs")]
    root: PathBuf,
    #[cfg(feature = "count-jobs")]
    _live: probe::Live,
}

impl Drop for Scan {
    fn drop(&mut self) {
        self.link.finish();
    }
}

/// A producer that has not started, with its end of the queue and the end `close` waits for.
struct Waiting<T> {
    producer: Box<dyn Produce<T>>,
    out: Out<T>,
    done: oneshot::Sender<()>,
}

/// A queue holding one item.
fn one_item<T>(item: Result<T, FsError>) -> mpsc::Receiver<Result<T, FsError>> {
    let (tx, rx) = mpsc::channel(1);
    let _ = tx.try_send(item);
    rx
}

/// The blocking OS call of an abandoned producer thread, cancelled until the thread ends ([`Producers::release`]).
///
/// A producer checks its stop between entries, before each read and at each item it queues; what it cannot check is a
/// blocking OS call in progress: a directory read, an open or a read on a dead network share, a pipe (for a text search
/// these are all on the stream's thread, [`IoLink`]). Node's client ends such a search by ending its whole search server
/// CANCEL_GRACE_MS after its cancel (native-search-client.mjs:501), which ends the stuck threads with their process. A
/// thread cannot be ended from outside its process, so its call is cancelled where the OS can cancel one thread's call:
/// on Windows `CancelSynchronousIo` on the thread's handle (the call fails with ERROR_OPERATION_ABORTED); on Unix, with
/// no signal, a read of a FIFO, a socket or a terminal, which waits with `poll` beside the thread's [`Interrupt`] (a pipe
/// this writes to: [`unix_io`]). The producer then finds its stop set and ends, which frees its slot.
///
/// A cancel that reaches a Windows thread before it enters its call is lost (`CancelSynchronousIo` cancels only an
/// operation in progress), so it is repeated: at once, then after 1 ms and at doubling intervals up to 1 s, until the
/// thread ends or the cancel grace has passed (on Unix the interrupt stays fired, so a repeat changes nothing). A thread
/// still running then is given up ([`Producers::give_up`]): its slot is free, nothing cancels it any more, and it ends by
/// itself if its call ever returns. That is what remains uncancellable: on Windows an operation whose driver does not
/// support cancellation (`CancelSynchronousIo` then returns ERROR_NOT_FOUND, or the operation completes normally), on
/// Unix a directory read and any read of a regular file or block device (a file on an NFS share mounted `hard` whose
/// server is gone, a hung disk: Linux `TASK_UNINTERRUPTIBLE`). Node's client ends its server's process (SIGTERM) and
/// starts a new one; the stuck thread lingers with its process until that call returns, as a given-up thread lingers here
/// ([`ProducerCounts::stalled`]), at most [`SchedulerConfig::stuck_per_volume`] per volume.
mod cancel_io {
    use std::sync::Arc;
    use std::sync::Condvar;
    use std::sync::LazyLock;
    use std::sync::Mutex;
    use std::sync::PoisonError;
    use std::sync::atomic::Ordering;
    use std::thread::JoinHandle;
    use std::time::Duration;
    use std::time::Instant;

    use super::Producers;
    use super::RELEASED;
    use super::Ticket;

    const FIRST_RETRY: Duration = Duration::from_millis(1);
    const LAST_RETRY: Duration = Duration::from_secs(1);

    /// A stream thread's interrupt: on Unix the pipe its pollable reads wait on beside their descriptor, entered as the
    /// thread's own ([`enter`], [`current`]); on Windows nothing (the thread's handle is cancelled).
    #[cfg(unix)]
    pub(super) use super::unix_io::Cancel as Interrupt;

    #[cfg(not(unix))]
    pub(super) struct Interrupt;

    #[cfg(not(unix))]
    impl Interrupt {
        pub(super) fn new() -> std::io::Result<Self> {
            Ok(Self)
        }
    }

    #[cfg(unix)]
    thread_local! {
        static CURRENT: std::cell::RefCell<Option<Arc<Interrupt>>> = const { std::cell::RefCell::new(None) };
    }

    /// Makes `interrupt` the current thread's, for the files it opens to search ([`super::open_to_search`]).
    pub(super) fn enter(interrupt: Option<Arc<Interrupt>>) {
        #[cfg(unix)]
        CURRENT.with(|current| *current.borrow_mut() = interrupt);
        #[cfg(not(unix))]
        drop(interrupt);
    }

    /// The current thread's interrupt.
    #[cfg(unix)]
    pub(super) fn current() -> Option<Arc<Interrupt>> {
        CURRENT.with(|current| current.borrow().clone())
    }

    #[cfg(windows)]
    fn cancel(thread: &JoinHandle<()>, _: Option<&Interrupt>) {
        use std::os::windows::io::AsRawHandle as _;
        // SAFETY: the handle stays open while `thread` is held. A thread with no synchronous I/O in progress makes the
        // call fail with ERROR_NOT_FOUND, which changes nothing.
        unsafe { windows_sys::Win32::System::IO::CancelSynchronousIo(thread.as_raw_handle()) };
    }

    /// Fires the thread's interrupt: a read waiting with `poll` ends.
    #[cfg(unix)]
    fn cancel(_: &JoinHandle<()>, interrupt: Option<&Interrupt>) {
        if let Some(interrupt) = interrupt {
            interrupt.fire();
        }
    }

    #[cfg(not(any(windows, unix)))]
    fn cancel(_: &JoinHandle<()>, _: Option<&Interrupt>) {}

    struct Abandoned {
        /// Held, not detached, while it is cancelled: its handle stays valid for `CancelSynchronousIo` until then.
        thread: JoinHandle<()>,
        interrupt: Option<Arc<Interrupt>>,
        ticket: Arc<Ticket>,
        producers: Arc<Producers>,
        /// When the cancel grace has passed.
        give_up_at: Instant,
    }
    impl Abandoned {
        fn running(&self) -> bool {
            self.ticket.state.load(Ordering::SeqCst) == RELEASED
        }
    }
    /// What the canceller cancels: abandoned producers, and the reader threads of searches that have their answer
    /// ([`readers_until_ended`]).
    #[derive(Default)]
    struct Calls {
        abandoned: Vec<Abandoned>,
        answered: Vec<Arc<Ticket>>,
    }
    impl Calls {
        fn len(&self) -> usize {
            self.abandoned.len() + self.answered.len()
        }
    }
    struct Canceller {
        calls: Mutex<Calls>,
        added: Condvar,
    }
    static CANCELLER: LazyLock<Arc<Canceller>> = LazyLock::new(|| {
        let canceller = Arc::new(Canceller { calls: Mutex::new(Calls::default()), added: Condvar::new() });
        let running = canceller.clone();
        // Without this thread nothing is cancelled or given up but by `close`: the others end when their calls return.
        let _ = std::thread::Builder::new().name("mixdog-fs-cancel".into()).spawn(move || running.run());
        canceller
    });
    /// Cancels `thread`'s blocking call now and again until its producer ends, or gives it up once `producers`' cancel
    /// grace has passed.
    pub(super) fn until_ended(thread: JoinHandle<()>, interrupt: Option<Arc<Interrupt>>, ticket: Arc<Ticket>, producers: Arc<Producers>) {
        cancel(&thread, interrupt.as_deref());
        cancel_readers(&ticket);
        let give_up_at = Instant::now() + producers.config.grace;
        let canceller = &*CANCELLER;
        canceller.calls.lock().unwrap_or_else(PoisonError::into_inner).abandoned.push(Abandoned { thread, interrupt, ticket, producers, give_up_at });
        canceller.added.notify_one();
    }
    /// Cancels the blocking calls of `ticket`'s reader threads now and again until they end: its search has its answer
    /// ([`super::deliver`]), so what they read is no longer wanted, and the slot they hold is freed as soon as they
    /// return. One its stream lets go of meanwhile is cancelled and given up with its producer ([`until_ended`]).
    pub(super) fn readers_until_ended(ticket: Arc<Ticket>) {
        if ticket.readers.lock().unwrap_or_else(PoisonError::into_inner).is_empty() {
            return;
        }
        cancel_readers(&ticket);
        let canceller = &*CANCELLER;
        canceller.calls.lock().unwrap_or_else(PoisonError::into_inner).answered.push(ticket);
        canceller.added.notify_one();
    }
    impl Canceller {
        fn run(&self) {
            let mut calls = self.calls.lock().unwrap_or_else(PoisonError::into_inner);
            let mut retry = FIRST_RETRY;
            loop {
                let now = Instant::now();
                for a in calls.abandoned.iter().filter(|a| a.running() && a.give_up_at <= now) {
                    a.producers.give_up(&a.ticket);
                }
                // An ended or given-up thread is let go of: a given-up one is detached and runs on alone.
                calls.abandoned.retain(Abandoned::running);
                // A given-up reader, as a given-up producer, is cancelled no more.
                calls.answered.retain(|ticket| ticket.readers.lock().unwrap_or_else(PoisonError::into_inner).iter().any(|reader| reader.mark.is_none()));
                let next = calls.abandoned.iter().map(|a| a.give_up_at).min();
                if next.is_none() && calls.answered.is_empty() {
                    calls = self.added.wait(calls).unwrap_or_else(PoisonError::into_inner);
                    retry = FIRST_RETRY;
                    continue;
                }
                let before = calls.len();
                let wait = next.map_or(retry, |next| retry.min(next.saturating_duration_since(now)));
                calls = self.added.wait_timeout(calls, wait).unwrap_or_else(PoisonError::into_inner).0;
                retry = if calls.len() > before { FIRST_RETRY } else { (retry * 2).min(LAST_RETRY) };
                for a in calls.abandoned.iter().filter(|a| a.running()) {
                    cancel(&a.thread, a.interrupt.as_deref());
                    cancel_readers(&a.ticket);
                }
                for ticket in &calls.answered {
                    cancel_readers(ticket);
                }
            }
        }
    }
    /// Cancels the blocking calls of the threads `ticket`'s search reads files on besides its own ([`super::Parallel`]),
    /// as its own thread's.
    fn cancel_readers(ticket: &Ticket) {
        for reader in ticket.readers.lock().unwrap_or_else(PoisonError::into_inner).iter() {
            if let Some(thread) = &reader.thread {
                cancel(thread, reader.interrupt.as_deref());
            }
        }
    }
}

#[cfg(unix)]
mod unix_io;

mod tree;

/// Test-only pause points: the interleavings a test forces, each a hook run where the product reaches the point
/// ([`pause::at`]), scoped by the search's root; and a deadline a test passes when it says ([`pause::expire`]).
#[cfg(test)]
mod pause {
    use std::path::Path;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::Mutex;
    use std::sync::PoisonError;
    use std::sync::Weak;
    use std::sync::atomic::Ordering;

    use super::Control;

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    pub(super) enum Point {
        /// [`super::Producers::give_up`], right after it took the ticket's scheduler, its locks held.
        GiveUpOwnerTaken,
        /// A reader's end that found no scheduler, before it takes the readers' notes ([`super::ReaderEnd`]).
        ReaderEndUnowned,
        /// A reader thread before it takes its next file ([`super::Reader::run`]).
        ReaderTake,
        /// [`super::serve`] took [`super::Ask::Parallel`] and has not answered it.
        ServeParallel,
        /// [`super::serve`] is about to walk into the window ([`super::walk_into`]).
        Walk,
        /// [`super::Parallel::start`] ended the window of an ask not answered `Parallel(true)`.
        StartAskFailed,
        /// [`super::Parallel::start`] has its ask's `Parallel(true)` and has not published the window.
        StartHanded,
        /// [`super::deliver`] has the next file (the hook's path) and has not read the deadline for its turn.
        DeliverEntry,
        /// [`super::deliver`] gave the next file (the hook's path) its turn.
        Granted,
        /// [`super::deliver`] found the next file (the hook's path) with no reader, before it looks for places.
        Regrow,
        /// [`super::settle`], before it queues a file's outcome.
        BeforeSettle,
    }

    type Hook = Arc<dyn Fn(&Path) + Send + Sync>;

    static HOOKS: Mutex<Vec<(PathBuf, Point, Hook)>> = Mutex::new(Vec::new());
    static CONTROLS: Mutex<Vec<(PathBuf, Weak<Control>)>> = Mutex::new(Vec::new());

    /// Runs the hook set for `point` over `root`, if one is, with `at` (a file, or the root).
    pub(super) fn at(root: &Path, point: Point, at: &Path) {
        let hook = HOOKS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|(scope, set, _)| *set == point && root.starts_with(scope))
            .map(|(_, _, hook)| hook.clone());
        if let Some(hook) = hook {
            hook(at);
        }
    }

    /// Runs `hook` at `point` for the searches under `scope`.
    pub(super) fn set(scope: &Path, point: Point, hook: impl Fn(&Path) + Send + Sync + 'static) {
        HOOKS.lock().unwrap_or_else(PoisonError::into_inner).push((scope.to_path_buf(), point, Arc::new(hook)));
    }

    /// Removes the hooks under `scope`.
    pub(super) fn clear(scope: &Path) {
        HOOKS.lock().unwrap_or_else(PoisonError::into_inner).retain(|(set, _, _)| !set.starts_with(scope));
    }

    /// A stream of a search of `root` ([`super::streamed`]), whose deadline [`expire`] can pass.
    pub(super) fn control(root: &Path, ctl: &Arc<Control>) {
        let mut controls = CONTROLS.lock().unwrap_or_else(PoisonError::into_inner);
        controls.retain(|(_, ctl)| ctl.strong_count() > 0);
        controls.push((root.to_path_buf(), Arc::downgrade(ctl)));
    }

    /// Passes the deadline of every search under `scope` now.
    pub(super) fn expire(scope: &Path) {
        for (_, ctl) in CONTROLS.lock().unwrap_or_else(PoisonError::into_inner).iter().filter(|(root, _)| root.starts_with(scope)) {
            if let Some(ctl) = ctl.upgrade() {
                ctl.forced.store(true, Ordering::SeqCst);
            }
        }
    }

    /// Passes the deadline the stream of every search under `scope` waits out itself, now: the answer of a producer
    /// that does not answer.
    pub(super) fn expire_stream(scope: &Path) {
        for (_, ctl) in CONTROLS.lock().unwrap_or_else(PoisonError::into_inner).iter().filter(|(root, _)| root.starts_with(scope)) {
            if let Some(ctl) = ctl.upgrade() {
                ctl.stream_forced.0.store(true, Ordering::SeqCst);
                ctl.stream_forced.1.notify_waiters();
            }
        }
    }

    /// Number of producers under `scope` currently parked on a full queue.
    pub(super) fn parked(scope: &Path) -> usize {
        CONTROLS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(root, _)| root.starts_with(scope))
            .filter_map(|(_, ctl)| ctl.upgrade())
            .map(|ctl| ctl.parked.load(Ordering::SeqCst))
            .sum()
    }
}

/// What a test can observe of the text searches: per search root, the matches produced and the searches whose
/// producer is still alive.
#[cfg(feature = "count-jobs")]
pub mod probe {
    use std::collections::HashMap;
    use std::path::Path;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::sync::PoisonError;

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct SearchProbe {
        pub found: u64,
        pub live: u64,
    }

    static ROOTS: Mutex<Option<HashMap<PathBuf, SearchProbe>>> = Mutex::new(None);

    fn with<R>(root: &Path, f: impl FnOnce(&mut SearchProbe) -> R) -> R {
        let mut roots = ROOTS.lock().unwrap_or_else(PoisonError::into_inner);
        f(roots.get_or_insert_with(HashMap::new).entry(root.to_path_buf()).or_default())
    }

    pub fn search(root: &Path) -> SearchProbe {
        with(root, |p| *p)
    }

    /// The searches whose producer is alive, over every root under `scope`.
    pub fn live_under(scope: &Path) -> u64 {
        let roots = ROOTS.lock().unwrap_or_else(PoisonError::into_inner);
        roots.as_ref().map_or(0, |roots| roots.iter().filter(|(root, _)| root.starts_with(scope)).map(|(_, p)| p.live).sum())
    }

    pub(super) fn found(root: &Path) {
        with(root, |p| p.found += 1);
    }

    pub(super) struct Live(PathBuf);

    impl Live {
        pub(super) fn new(root: &Path) -> Self {
            with(root, |p| p.live += 1);
            Self(root.to_path_buf())
        }
    }

    impl Drop for Live {
        fn drop(&mut self) {
            with(&self.0, |p| p.live -= 1);
            ENDED.notify_waiters();
        }
    }

    /// Notified each time a search's scan ends and each time a producer's threads have all ended (a test hook: the
    /// scheduler is told nothing of a given-up producer's end).
    static ENDED: std::sync::LazyLock<tokio::sync::Notify> = std::sync::LazyLock::new(tokio::sync::Notify::new);

    /// Notified each time a search's scan ends and each time a producer's threads have all ended.
    pub fn changed() -> &'static tokio::sync::Notify {
        &ENDED
    }

    pub(super) fn ended() {
        ENDED.notify_waiters();
    }

    /// The streams with a producer made so far (refused ones included), and the order they answered in, each by its
    /// number (its place among those made): at its refusal, or when its producer's threads ended, under the scheduler's
    /// lock, which is when Node's server writes a search's answer (before the next one it dispatches can end).
    static STREAMS: Mutex<(u64, Vec<u64>)> = Mutex::new((0, Vec::new()));

    /// Notified each time a stream is made.
    static MADE: std::sync::LazyLock<tokio::sync::Notify> = std::sync::LazyLock::new(tokio::sync::Notify::new);

    /// The streams made so far: the next one made is this number.
    pub fn streams_made() -> u64 {
        STREAMS.lock().unwrap_or_else(PoisonError::into_inner).0
    }

    /// The streams, by number, in the order they answered.
    pub fn answer_order() -> Vec<u64> {
        STREAMS.lock().unwrap_or_else(PoisonError::into_inner).1.clone()
    }

    /// Notified each time a stream is made.
    pub fn made() -> &'static tokio::sync::Notify {
        &MADE
    }

    pub(super) fn stream_made() -> u64 {
        let number = {
            let mut streams = STREAMS.lock().unwrap_or_else(PoisonError::into_inner);
            streams.0 += 1;
            streams.0 - 1
        };
        MADE.notify_waiters();
        number
    }

    pub(super) fn answered(number: u64) {
        STREAMS.lock().unwrap_or_else(PoisonError::into_inner).1.push(number);
    }
}

/// Search deadlines a replay scripts instead of a clock, for the searches whose root lies under a scripted scope. The
/// rest of the deadline's handling is the production one.
#[cfg(feature = "replay-controls")]
pub mod deadline_script {
    use std::path::Path;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::sync::PoisonError;

    /// The scopes [`unstick`] released, and its signal.
    static UNSTUCK: (Mutex<Vec<PathBuf>>, std::sync::Condvar) = (Mutex::new(Vec::new()), std::sync::Condvar::new());

    /// Ends the held calls of the searches under `scope` ([`Script::Stuck`]), and of every later one under it.
    pub fn unstick(scope: &Path) {
        UNSTUCK.0.lock().unwrap_or_else(PoisonError::into_inner).push(scope.to_path_buf());
        UNSTUCK.1.notify_all();
    }

    /// A search held in a call that ignores its cancel ([`Script::Stuck`]).
    pub(super) struct Held {
        pub(super) root: PathBuf,
    }

    /// A search that queues nothing and ends when stopped, holding the search it stands for until then.
    pub(super) struct Silent {
        pub(super) _search: Box<dyn Send>,
    }

    #[derive(Clone, Copy, Debug)]
    pub enum Script {
        /// The soft deadline passes once this many files with matches were searched, or when the search ends (a
        /// deadline that passed during its last file).
        AfterFiles(usize),
        /// The soft deadline never passes: every search of the recording answered before its own, however long the
        /// replay's machine takes to reach the same point.
        Unpassed,
        /// The search never answers: it queues nothing and ends only when stopped (a server stuck past every deadline).
        Silent,
        /// Every slot is taken and the queue is full: a walk or search that stands for a search-server request is refused
        /// ([`super::Producers::enqueue`], [`super::FsErrorKind::Saturated`]).
        QueueFull,
        /// The search is held in a call that ignores its cancel (a read on a dead mount) until [`unstick`] releases the
        /// searches under its scope: it is given up once its stream let go of it and the grace has passed.
        Stuck,
    }
    /// A batch oplock held on a file, as a recorder's `lib/oplock-holder.ps1` holds it: another handle's open of the
    /// file for its data breaks the oplock and waits, as the break is never acknowledged, until this is dropped.
    #[cfg(windows)]
    pub struct OplockHold {
        file: windows_sys::Win32::Foundation::HANDLE,
        event: windows_sys::Win32::Foundation::HANDLE,
        /// The request's OVERLAPPED, written by the system until the request completes.
        overlapped: Box<windows_sys::Win32::System::IO::OVERLAPPED>,
    }
    #[cfg(windows)]
    impl OplockHold {
        pub fn new(path: &Path) -> std::io::Result<Self> {
            use std::os::windows::ffi::OsStrExt as _;
            use windows_sys::Win32::Foundation::CloseHandle;
            use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
            use windows_sys::Win32::Storage::FileSystem::CreateFileW;
            use windows_sys::Win32::System::IO::DeviceIoControl;
            use windows_sys::Win32::System::Threading::CreateEventW;
            const GENERIC_READ: u32 = 0x8000_0000;
            const SHARE_ALL: u32 = 7;
            const OPEN_EXISTING: u32 = 3;
            const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
            const FSCTL_REQUEST_BATCH_OPLOCK: u32 = 0x0009_0008;
            const ERROR_IO_PENDING: i32 = 997;
            let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
            // SAFETY: `wide` is a NUL-terminated path; the handle returned is owned here.
            let file =
                unsafe { CreateFileW(wide.as_ptr(), GENERIC_READ, SHARE_ALL, std::ptr::null(), OPEN_EXISTING, FILE_FLAG_OVERLAPPED, std::ptr::null_mut()) };
            if file == INVALID_HANDLE_VALUE {
                return Err(std::io::Error::last_os_error());
            }
            // SAFETY: a manual-reset event, unnamed; the handle is owned here.
            let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
            // SAFETY: OVERLAPPED is plain data; zeroed is its initial state.
            let mut overlapped: Box<windows_sys::Win32::System::IO::OVERLAPPED> = Box::new(unsafe { std::mem::zeroed() });
            overlapped.hEvent = event;
            // SAFETY: `file` is open for overlapped I/O; the OVERLAPPED lives in a box this keeps until the request ends.
            let done = unsafe {
                DeviceIoControl(file, FSCTL_REQUEST_BATCH_OPLOCK, std::ptr::null(), 0, std::ptr::null_mut(), 0, std::ptr::null_mut(), &mut *overlapped)
            };
            let error = std::io::Error::last_os_error();
            if done != 0 || error.raw_os_error() != Some(ERROR_IO_PENDING) {
                // SAFETY: both handles are owned here; a request that is not pending holds no reference to the OVERLAPPED.
                unsafe {
                    CloseHandle(file);
                    CloseHandle(event);
                }
                return Err(std::io::Error::other(format!("no batch oplock on {}: {error}", path.display())));
            }
            Ok(Self { file, event, overlapped })
        }

        /// Waits at most `limit` for the oplock's break: another handle's open of the file, now waiting.
        pub fn wait_broken(&self, limit: std::time::Duration) -> bool {
            let ms = u32::try_from(limit.as_millis()).unwrap_or(u32::MAX - 1);
            // SAFETY: `event` is open.
            unsafe { windows_sys::Win32::System::Threading::WaitForSingleObject(self.event, ms) == 0 }
        }
    }
    #[cfg(windows)]
    impl Drop for OplockHold {
        fn drop(&mut self) {
            use windows_sys::Win32::Foundation::CloseHandle;
            // SAFETY: the handles are owned here. Closing the file ends the request (it completes, setting the event), so
            // the OVERLAPPED is freed only once the system is done with it; one not done within 10 s is leaked instead.
            unsafe {
                CloseHandle(self.file);
                let ended = windows_sys::Win32::System::Threading::WaitForSingleObject(self.event, 10_000) == 0;
                CloseHandle(self.event);
                if !ended {
                    std::mem::forget(std::mem::replace(&mut self.overlapped, Box::new(std::mem::zeroed())));
                }
            }
        }
    }
    impl super::Produce<mixdog_core_api::domain::fs::SearchMatch> for Held {
        fn run(self: Box<Self>, _out: super::Out<mixdog_core_api::domain::fs::SearchMatch>, hold: super::Hold) {
            // Its root's volume told as a search tells it, so its give-up charges that volume.
            let volumes = super::Volumes::shared(&self.root);
            let mut volumes = super::locked(&volumes);
            volumes.bind(&hold);
            let _ = volumes.start();
            drop(volumes);
            let mut unstuck = UNSTUCK.0.lock().unwrap_or_else(PoisonError::into_inner);
            while !unstuck.iter().any(|scope| self.root.starts_with(scope)) {
                unstuck = UNSTUCK.1.wait(unstuck).unwrap_or_else(PoisonError::into_inner);
            }
        }
    }
    static SCRIPTS: Mutex<Vec<(PathBuf, Script)>> = Mutex::new(Vec::new());
    /// Scripts the searches under `scope` (`None` removes the script).
    pub fn set(scope: &Path, script: Option<Script>) {
        let mut scripts = SCRIPTS.lock().unwrap_or_else(PoisonError::into_inner);
        scripts.retain(|(s, _)| s != scope);
        if let Some(script) = script {
            scripts.push((scope.to_path_buf(), script));
        }
    }
    pub(super) fn for_root(root: &Path) -> Option<Script> {
        let scripts = SCRIPTS.lock().unwrap_or_else(PoisonError::into_inner);
        scripts.iter().find(|(scope, _)| root.starts_with(scope)).map(|(_, script)| *script)
    }
    pub(super) fn queue_full(root: &Path) -> bool {
        matches!(for_root(root), Some(Script::QueueFull))
    }
    impl super::Produce<mixdog_core_api::domain::fs::SearchMatch> for Silent {
        fn run(self: Box<Self>, out: super::Out<mixdog_core_api::domain::fs::SearchMatch>, _hold: super::Hold) {
            while !out.ctl.stopped() {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            // The search it stands for ends before the hold `close` waits for (parameters drop in reverse order, the
            // hold first).
            drop(self);
        }
    }
}

#[cfg(test)]
mod tests {
    use mixdog_core_api::domain::conformance::FsLanes;
    use mixdog_core_api::domain::conformance::check_file_service;

    use super::*;

    /// grep-printer 0.2.2's mark after a long line's preview when no match is coloured (standard.rs:1373-1374).
    const LONG_LINE_MARK: &str = " [... omitted end of long line]";

    fn root() -> (tempfile::TempDir, AbsPath) {
        let dir = tempfile::tempdir().unwrap();
        let root = AbsPath::new(crate::pathguard::canonical(dir.path()).unwrap()).unwrap();
        (dir, root)
    }

    fn put(path: &AbsPath, content: &[u8], precondition: WritePrecondition) -> WriteRequest {
        WriteRequest { path: path.clone(), content: content.to_vec(), precondition }
    }

    /// A batch rollback puts a read-only file back, with its mode, and leaves no staging file.
    #[cfg(unix)]
    #[test]
    fn a_read_only_file_is_restored_by_a_batch_rollback() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, root) = root();
        let target = root.as_path().join("ro.txt");
        fs::write(&target, b"replaced").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o444)).unwrap();
        restore_in_place(&target, b"original", Some(0o100444)).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"original");
        assert_eq!(fs::metadata(&target).unwrap().permissions().mode() & 0o7777, 0o444);
        // A private file is staged private: the staging file never has the default permissions.
        restore_in_place(&target, b"private", Some(0o100600)).unwrap();
        assert_eq!(fs::metadata(&target).unwrap().permissions().mode() & 0o7777, 0o600);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    /// A move without `overwrite` whose exclusive rename answers `answer`, after another writer created the destination
    /// in that same moment: the move fails, the source keeps its bytes and the other writer's destination stays.
    fn assert_refused_move_keeps_both(answer: io::Error, other_volume: bool) {
        let (_dir, root) = root();
        let (from, to) = (root.as_path().join("a.txt"), root.as_path().join("b.txt"));
        fs::write(&from, b"mine").unwrap();
        let racer = to.clone();
        rename_seam::set(move |_, _| {
            fs::write(&racer, b"theirs").unwrap();
            Err(answer)
        });
        assert_eq!(rename_path(&from, &to, false).unwrap_err().kind, FsErrorKind::NoExclusiveMove { other_volume });
        assert_eq!(fs::read(&from).unwrap(), b"mine");
        assert_eq!(fs::read(&to).unwrap(), b"theirs");
        assert_eq!(fs::read_dir(root.as_path()).unwrap().count(), 2);
    }

    /// Defect caught: a move that must not replace its destination fell back to copy-then-unlink across volumes, which
    /// overwrote a destination created meanwhile and removed the source.
    #[test]
    fn a_no_replace_move_across_volumes_moves_nothing_and_keeps_a_destination_created_meanwhile() {
        assert_refused_move_keeps_both(io::Error::from_raw_os_error(if cfg!(windows) { 17 } else { 18 }), true);
    }

    /// Defect caught: on a filesystem without an exclusive rename the move fell back to a rename that replaces, which
    /// destroyed a destination created meanwhile.
    #[cfg(any(all(target_os = "linux", target_env = "gnu"), target_os = "macos"))]
    #[test]
    fn a_no_replace_move_on_a_filesystem_without_an_exclusive_rename_moves_nothing() {
        assert_refused_move_keeps_both(io::Error::from_raw_os_error(if cfg!(target_os = "linux") { libc::EINVAL } else { libc::ENOTSUP }), false);
    }

    fn tmp_suffix_is_eight_hex(tmp_name: &str, target_name: &str) -> bool {
        tmp_name
            .strip_prefix(target_name)
            .and_then(|rest| rest.strip_prefix(".mixdog-tmp-"))
            .is_some_and(|id| id.len() == 8 && id.bytes().all(|b| b.is_ascii_hexdigit()))
    }

    /// A directory link (symlink on Unix, junction on Windows, which needs no privilege).
    fn make_dir_link(link: &Path, target: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        {
            let status = std::process::Command::new("cmd").arg("/C").arg("mklink").arg("/J").arg(link).arg(target).output().unwrap();
            assert!(status.status.success(), "{}", String::from_utf8_lossy(&status.stdout));
        }
    }

    fn remove_dir_link(link: &Path) {
        #[cfg(unix)]
        fs::remove_file(link).unwrap();
        #[cfg(windows)]
        fs::remove_dir(link).unwrap();
    }

    #[test]
    fn a_missing_intermediate_directory_under_an_alias_has_the_canonical_key() {
        let dir = tempfile::tempdir().unwrap();
        let root = canonical(dir.path()).unwrap();
        let real = root.join("Real");
        fs::create_dir(real.as_path()).unwrap();
        let link = root.join("link");
        make_dir_link(link.as_path(), real.as_path());
        let canonical_spelling = resolve_write(&real.join("new1").join("new2").join("f.txt")).unwrap();
        let aliased = resolve_write(&link.join("new1").join("new2").join("f.txt")).unwrap();
        assert!(aliased.key.same(&canonical_spelling.key));
        assert_eq!(aliased.path, canonical_spelling.path);
        if cfg!(windows) {
            // A case alias of the existing ancestor resolves to its stored case.
            let cased = resolve_write(&root.join("REAL").join("new1").join("new2").join("f.txt")).unwrap();
            assert_eq!(cased.path, canonical_spelling.path);
        }
    }

    #[test]
    fn names_that_differ_only_in_case_are_one_key_when_the_directory_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let root = canonical(dir.path()).unwrap();
        let (lower, upper) = (resolve_write(&root.join("foo.txt")).unwrap(), resolve_write(&root.join("FOO.TXT")).unwrap());
        fs::write(root.join("probe.tmp"), b"").unwrap();
        let insensitive = root.join("PROBE.TMP").exists();
        fs::remove_file(root.join("probe.tmp")).unwrap();
        // A name not yet there keeps its spelling, and the lock key compares spellings (Node's rule: lowercased on win32 only).
        assert_eq!(lower.key.same(&upper.key), cfg!(windows));
        // The key does not change once the file exists (and is found under the other spelling).
        fs::write(root.join("foo.txt"), b"x").unwrap();
        let created = resolve_write(&root.join("FOO.TXT")).unwrap();
        // Windows lowercases both spellings in the lock key whatever the directory's own case rule; elsewhere the existing file is found
        // under the other spelling only where the directory is insensitive.
        assert_eq!(created.key.same(&lower.key), cfg!(windows) || insensitive);
        assert!(resolve_write(&root.join("foo.txt")).unwrap().key.same(&lower.key));
    }

    fn needle_request(root: &AbsPath, deadline: Option<Instant>) -> SearchRequest {
        SearchRequest {
            root: root.clone(),
            pattern: "needle".into(),
            regex: false,
            case_sensitive: true,
            include_globs: Vec::new(),
            exclude_globs: Vec::new(),
            include_hidden: true,
            respect_ignore: false,
            multiline: false,
            pcre2: false,
            binary_as_text: false,
            limit: None,
            first_per_file: false,
            only_matching: false,
            deadline,
            class: SearchClass::Interactive,
        }
    }

    /// `lines` lines of `b'x'`, 1 KiB each, read through a counter: a file of any size with no match.
    struct Generated {
        left: u64,
        at: u64,
        read: Arc<AtomicU64>,
    }

    impl Read for Generated {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = buf.len().min(usize::try_from(self.left).unwrap_or(usize::MAX));
            for (i, b) in buf[..n].iter_mut().enumerate() {
                *b = if (self.at + i as u64) % 1024 == 1023 { b'\n' } else { b'x' };
            }
            self.at += n as u64;
            self.left -= n as u64;
            self.read.fetch_add(n as u64, Ordering::SeqCst);
            Ok(n)
        }
    }

    const GIB: u64 = 1 << 30;

    /// One file of 1 GiB with no match, through the search's file seam.
    fn one_gib_file(root: &AbsPath) -> (Listing, Opener, Arc<AtomicU64>) {
        let read = Arc::new(AtomicU64::new(0));
        let listing: Listing = Box::new(std::iter::once(Ok(Some(root.join("big.txt").as_path().to_path_buf()))));
        let counter = read.clone();
        let open: Opener = Box::new(move |_| Ok(Box::new(Generated { left: GIB, at: 0, read: counter.clone() }) as Box<dyn Read + Send>));
        (listing, open, read)
    }

    /// A walk whose directory read never returns until the sender is dropped; the receiver ends once the producer is
    /// in that read.
    fn hung_listing() -> (Listing, std::sync::mpsc::Sender<()>, oneshot::Receiver<()>) {
        let (listing, release, in_read, _) = hung_listing_gone();
        (listing, release, in_read)
    }

    /// [`hung_listing`], and a receiver that ends once the listing is dropped: the thread that held it has ended (its
    /// share of the slot, which it lets go of first, included).
    fn hung_listing_gone() -> (Listing, std::sync::mpsc::Sender<()>, oneshot::Receiver<()>, oneshot::Receiver<()>) {
        let (release, hung) = std::sync::mpsc::channel::<()>();
        let (entered, in_read) = oneshot::channel::<()>();
        let (ended, gone) = oneshot::channel::<()>();
        let state = Mutex::new((hung, Some(entered), ended));
        let listing: Listing = Box::new(std::iter::from_fn(move || {
            let mut state = state.lock().unwrap();
            state.1.take();
            let _ = state.0.recv();
            None
        }));
        (listing, release, in_read, gone)
    }

    /// A root on another volume than the temp folder's: only its volume is read ([`volume_of`]); the listings given name
    /// the files.
    fn other_volume() -> AbsPath {
        #[cfg(windows)]
        return AbsPath::new(r"\\mixdog-other-volume\share\x").unwrap();
        #[cfg(target_os = "linux")]
        return AbsPath::new("/proc/self").unwrap();
        #[cfg(target_os = "macos")]
        return AbsPath::new("/dev").unwrap();
        #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
        AbsPath::new("/").unwrap()
    }

    /// A listing of `file` alone, read with `File::open`.
    fn one_file(file: &Path) -> (Listing, Opener) {
        let listing: Listing = Box::new(std::iter::once(Ok(Some(file.to_path_buf()))));
        let open: Opener = Box::new(|path| Ok(Box::new(File::open(path)?) as Box<dyn Read + Send>));
        (listing, open)
    }

    fn no_files() -> Opener {
        Box::new(|_| unreachable!("no file is listed"))
    }

    const NODE_QUEUE: usize = 2_048;

    /// What the stuck listings of a test count: the reads entered and not returned, and the producers that started (a
    /// listing dropped on a stream's thread: a search refused before it started drops its listing with its stream).
    #[derive(Default)]
    struct StuckReads {
        in_read: std::sync::atomic::AtomicUsize,
        started: std::sync::atomic::AtomicUsize,
    }

    /// A producer that reads on the volume keyed `volume` ([`Ticket::read_on`]): refused, it answers the refusal; else,
    /// with `held`, it tells it entered its read and holds it until the sender is dropped, or it ends with no item.
    struct OnVolume {
        volume: &'static str,
        held: Option<(std::sync::mpsc::Receiver<()>, oneshot::Sender<()>)>,
    }

    /// A second fixed volume besides the temp folder's, where a folder can be made: its new folder, removed when dropped.
    #[cfg(windows)]
    fn folder_on_another_volume(than: &Path) -> Option<tempfile::TempDir> {
        use std::os::windows::ffi::OsStrExt as _;
        const DRIVE_FIXED: u32 = 3;
        let (ours, _) = volume_id(than)?;
        (b'A'..=b'Z').map(|letter| PathBuf::from(format!("{}:\\", char::from(letter)))).find_map(|drive| {
            let wide: Vec<u16> = drive.as_os_str().encode_wide().chain(Some(0)).collect();
            // SAFETY: a NUL-terminated drive root.
            let fixed = unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(wide.as_ptr()) } == DRIVE_FIXED;
            (fixed && volume_id(&drive).is_some_and(|(id, _)| id != ours)).then(|| tempfile::tempdir_in(&drive).ok()).flatten()
        })
    }

    /// A call is charged to the volume below the deepest mount point its path lies at or under, the root's under none
    /// (by whole components: `/r/mm` is not under `/r/m`); with no mount table, to its path itself, so a stall there
    /// refuses only calls on that same path, never the root's volume.
    #[test]
    fn a_call_is_charged_to_the_volume_of_the_path_it_reads() {
        let mounts = vec![(PathBuf::from("/r/m"), "m".to_owned()), (PathBuf::from("/r/m/n"), "n".to_owned())];
        let known = |path: &str| charged(Some(&mounts), "root", Path::new(path));
        assert_eq!([known("/r"), known("/r/a.txt"), known("/r/mm")], ["root", "root", "root"]);
        assert_eq!([known("/r/m"), known("/r/m/x"), known("/r/m/n"), known("/r/m/n/y")], ["m", "m", "n", "n"]);
        let unknown = |path: &str| charged(None, "root", Path::new(path));
        assert_eq!(unknown("/r/dead"), unknown("/r/dead"));
        assert!(unknown("/r/dead") != unknown("/r/a.txt") && unknown("/r/dead") != unknown("/r") && unknown("/r") != "root");
    }

    struct Gated {
        gated: Vec<PathBuf>,
        untyped: Vec<PathBuf>,
        calls: Arc<AtomicUsize>,
        release: Arc<(Mutex<bool>, std::sync::Condvar)>,
    }

    impl Gated {
        fn hold(&self, path: &Path) {
            if self.gated.iter().any(|gated| path.starts_with(gated)) {
                self.calls.fetch_add(1, Ordering::SeqCst);
                let (released, changed) = &*self.release;
                let mut released = released.lock().unwrap();
                while !*released {
                    released = changed.wait(released).unwrap();
                }
            }
        }
    }

    impl tree::Dirs for Gated {
        fn root(&self, root: &tree::Asked<'_>) -> io::Result<(EntryKind, bool)> {
            self.hold(root.path());
            tree::Dirs::root(&tree::RealDirs, root)
        }

        fn list(&self, dir: &tree::Asked<'_>) -> io::Result<Vec<io::Result<tree::Listed>>> {
            self.hold(dir.path());
            let listed = tree::Dirs::list(&tree::RealDirs, dir)?;
            let untyped = |listed: tree::Listed| if self.untyped.iter().any(|path| path == listed.path()) { listed.untyped() } else { listed };
            Ok(listed.into_iter().map(|entry| entry.map(untyped)).collect())
        }

        fn kind(&self, entry: &tree::Asked<'_>) -> io::Result<EntryKind> {
            self.hold(entry.path());
            tree::Dirs::kind(&tree::RealDirs, entry)
        }
    }

    fn listing_request(root: &AbsPath, prune: Vec<AbsPath>) -> WalkRequest {
        WalkRequest {
            root: root.clone(),
            recursive: true,
            include_hidden: false,
            respect_ignore: true,
            require_git: true,
            include_dirs: true,
            prune,
            descent: Default::default(),
            server: None,
        }
    }

    /// Counts the folders a walk reads.
    struct Reads(Arc<AtomicUsize>);

    impl tree::Dirs for Reads {
        fn root(&self, root: &tree::Asked<'_>) -> io::Result<(EntryKind, bool)> {
            tree::Dirs::root(&tree::RealDirs, root)
        }

        fn list(&self, dir: &tree::Asked<'_>) -> io::Result<Vec<io::Result<tree::Listed>>> {
            self.0.fetch_add(1, Ordering::SeqCst);
            tree::Dirs::list(&tree::RealDirs, dir)
        }

        fn kind(&self, entry: &tree::Asked<'_>) -> io::Result<EntryKind> {
            tree::Dirs::kind(&tree::RealDirs, entry)
        }
    }

    /// A mapped drive's device target names its share; a network mount point is keyed as `\\server\share\`.
    #[test]
    fn a_mapped_drive_is_keyed_by_the_share_it_maps() {
        assert_eq!(redirected_share(r"\Device\LanmanRedirector\;Z:0000000000012345\Srv\Share").as_deref(), Some(r"\\srv\share\"));
        assert_eq!(redirected_share(r"\Device\Mup\;LanmanRedirector\;Z:00000000000a1b2c\srv\share\sub").as_deref(), Some(r"\\srv\share\"));
        assert_eq!(redirected_share(r"\Device\HarddiskVolume3"), None);
        assert_eq!(share_key(r"\\?\UNC\Srv\Share\"), r"\\srv\share\");
        assert_eq!(share_key(r"\\srv\share"), r"\\srv\share\");
    }

    /// A stream that never polls next, for the burst below: whether it was refused (its one item, at once) or holds or
    /// waits for a slot (nothing yet).
    fn refused(stream: &mut Box<dyn EventSource<Result<SearchMatch, FsError>>>) -> bool {
        let next = stream.next();
        let mut next = std::pin::pin!(next);
        match next.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop())) {
            std::task::Poll::Ready(Some(Err(FsError { kind: FsErrorKind::Saturated, .. }))) => true,
            std::task::Poll::Pending => false,
            other => panic!("unexpected {other:?}"),
        }
    }

    /// A pipe's reading end that reports its first read as it starts, past the search's last check of its stop.
    #[cfg(windows)]
    struct Reading {
        pipe: io::PipeReader,
        started: Option<oneshot::Sender<()>>,
    }

    #[cfg(windows)]
    impl Read for Reading {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if let Some(started) = self.started.take() {
                let _ = started.send(());
            }
            self.pipe.read(buf)
        }
    }

    fn blocked_read(root: &AbsPath) -> (Listing, Opener, oneshot::Receiver<()>, Box<dyn Send>) {
        let (started, in_read) = oneshot::channel::<()>();
        #[cfg(windows)]
        {
            let (reader, writer) = io::pipe().unwrap();
            let pipe = Mutex::new(Some(Reading { pipe: reader, started: Some(started) }));
            let listing: Listing = Box::new(std::iter::once(Ok(Some(root.join("pipe").as_path().to_path_buf()))));
            let open: Opener = Box::new(move |_| Ok(Box::new(pipe.lock().unwrap().take().unwrap()) as Box<dyn Read + Send>));
            (listing, open, in_read, Box::new(writer))
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt as _;
            let fifo = root.join("fifo").as_path().to_path_buf();
            let name = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
            // SAFETY: a NUL-terminated path.
            assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0, "{}", io::Error::last_os_error());
            let started = Mutex::new(Some(started));
            let listing: Listing = Box::new(std::iter::once(Ok(Some(fifo))));
            let open: Opener = Box::new(move |path| {
                let opened = open_to_search(path);
                if let Some(started) = started.lock().unwrap().take() {
                    let _ = started.send(());
                }
                opened
            });
            (listing, open, in_read, Box::new(()))
        }
    }

    fn lanes() -> FsLanes {
        let tokens = mixdog_rt::testing::tokens();
        FsLanes { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io }
    }
    #[tokio::test]
    async fn passes_the_shared_file_service_conformance() {
        let (_dir, root) = root();
        check_file_service(&LocalFileService::new(), lanes(), root).await;
    }
    #[tokio::test]
    async fn concurrent_compare_and_set_has_one_winner() {
        let (_dir, root) = root();
        let fs = std::sync::Arc::new(LocalFileService::new());
        let file = root.join("f.txt");
        let l = lanes();
        let seed = |content: &[u8], precondition| WriteRequest { path: file.clone(), content: content.to_vec(), precondition };
        fs.write(l.durability, seed(b"base", WritePrecondition::Absent)).await.unwrap();
        let mut tasks = Vec::new();
        for i in 0..8u8 {
            let (fs, file) = (fs.clone(), file.clone());
            tasks.push(tokio::spawn(async move {
                let request = WriteRequest { path: file, content: vec![b'a' + i], precondition: WritePrecondition::ContentEquals(b"base".to_vec()) };
                fs.write(l.durability, request).await
            }));
        }
        let mut winners = 0;
        for task in tasks {
            match task.await.unwrap() {
                Ok(_) => winners += 1,
                Err(e) => assert!(matches!(e.kind, FsErrorKind::PreconditionFailed { .. })),
            }
        }
        assert_eq!(winners, 1);
    }
    #[tokio::test]
    async fn batch_rolls_back_and_leaves_no_temp_files() {
        let (_dir, root) = root();
        let fs = LocalFileService::new();
        let l = lanes();
        let (a, b) = (root.join("a.txt"), root.join("sub"));
        fs.write(l.durability, WriteRequest { path: a.clone(), content: b"old".to_vec(), precondition: WritePrecondition::Unconditional }).await.unwrap();
        // The second target is a directory: its write fails after the first file was replaced.
        std::fs::create_dir(b.as_path()).unwrap();
        let err = fs
            .write_batch(
                l.durability,
                vec![
                    WriteRequest { path: a.clone(), content: b"new".to_vec(), precondition: WritePrecondition::Unconditional },
                    WriteRequest { path: b.clone(), content: b"x".to_vec(), precondition: WritePrecondition::Unconditional },
                ],
            )
            .await
            .unwrap_err();
        assert_eq!(err.kind, FsErrorKind::IsADirectory);
        assert_eq!(std::fs::read(a.as_path()).unwrap(), b"old");
        let names: Vec<_> = std::fs::read_dir(root.as_path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert!(names.iter().all(|n| !n.contains("mixdog-tmp")), "{names:?}");
    }
    #[tokio::test]
    async fn stat_reports_nodes_ctime_inode_and_device() {
        let (_dir, root) = root();
        let file = root.join("f.txt");
        fs::write(file.as_path(), b"one").unwrap();
        let service = LocalFileService::new();
        let stat = service.stat(lanes().interactive, file.clone()).await.unwrap();
        let ctime_ns = stat.ctime.unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() as i128;
        let version = stat_version(file.as_path()).unwrap();
        assert_eq!((ctime_ns, stat.inode, stat.device), (version.ctime_ns, version.ino, version.dev));
        assert!(stat.inode != 0);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let meta = fs::metadata(file.as_path()).unwrap();
            assert_eq!((stat.inode, stat.device), (u128::from(meta.ino()), meta.dev()));
            assert_eq!(ctime_ns, i128::from(meta.ctime()) * 1_000_000_000 + i128::from(meta.ctime_nsec()));
        }
        // Another file is another inode on the same device; a rewrite moves the change time on.
        let other = root.join("g.txt");
        fs::write(other.as_path(), b"x").unwrap();
        let second = service.stat(lanes().interactive, other).await.unwrap();
        assert_eq!((second.device, second.inode == stat.inode), (stat.device, false));
        std::thread::sleep(Duration::from_millis(50));
        fs::write(file.as_path(), b"two").unwrap();
        let after = service.stat(lanes().interactive, file).await.unwrap();
        assert!(after.ctime > stat.ctime);
        assert_eq!((after.inode, after.device), (stat.inode, stat.device));
    }
    #[test]
    fn a_temp_file_that_cannot_be_created_names_the_open_step_with_the_temp_path() {
        let dir = tempfile::tempdir().unwrap();
        // The temp name is the target's plus 20 characters: past the 255-character name limit.
        let name = "n".repeat(250);
        let target = dir.path().join(&name);
        let error = atomic_write(&target, b"x", &Expect::Nothing, None).unwrap_err();
        let Some(FsStep::Open { path }) = error.step.as_deref() else { panic!("{error:?}") };
        let tmp_name = path.as_path().file_name().unwrap().to_string_lossy().into_owned();
        assert!(tmp_suffix_is_eight_hex(&tmp_name, &name), "{tmp_name}");
        assert!(!target.exists());
    }
    #[test]
    fn a_blocked_rename_names_the_rename_step_and_leaves_no_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        // A non-empty directory cannot be replaced by a file.
        let target = dir.path().join("occupied");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("inner"), b"x").unwrap();
        let sleeps = Arc::new(Mutex::new(Vec::new()));
        let recorded = sleeps.clone();
        let _sleeper = publish_sleep::set(move |delay| recorded.lock().unwrap().push(delay));
        let error = atomic_write(&target, b"x", &Expect::Nothing, None).unwrap_err();
        let Some(FsStep::Rename { from, to }) = error.step.as_deref() else { panic!("{error:?}") };
        assert_eq!(to.as_path(), target);
        assert!(tmp_suffix_is_eight_hex(&from.as_path().file_name().unwrap().to_string_lossy(), "occupied"));
        assert!(!from.as_path().exists(), "the temp file is removed");
        let sleeps = sleeps.lock().unwrap();
        #[cfg(windows)]
        {
            assert_eq!(sleeps.len(), RENAME_BACKOFFS_MS.len());
            for (got, base) in sleeps.iter().zip(RENAME_BACKOFFS_MS) {
                assert!((base..base + 40).contains(&(got.as_millis() as u64)), "{got:?} for base {base} ms");
            }
        }
        #[cfg(not(windows))]
        assert!(sleeps.is_empty());
    }
    /// A replaced file keeps its Hidden and System attributes, as the patch engine's writes keep them.
    #[cfg(windows)]
    #[test]
    fn a_replaced_file_keeps_its_hidden_and_system_attributes() {
        use std::os::windows::ffi::OsStrExt;
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_HIDDEN;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_SYSTEM;
        use windows_sys::Win32::Storage::FileSystem::SetFileAttributesW;
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("desktop.ini");
        fs::write(&target, b"old").unwrap();
        let marks = FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM;
        let wide: Vec<u16> = target.as_os_str().encode_wide().chain(Some(0)).collect();
        // SAFETY: `wide` is a NUL-terminated path that outlives the call.
        assert_ne!(unsafe { SetFileAttributesW(wide.as_ptr(), marks) }, 0);
        let locks = Arc::new(PathLocks::default());
        let request = WriteRequest { path: AbsPath::new(&target).unwrap(), content: b"new".to_vec(), precondition: WritePrecondition::Unconditional };
        write_resolved(&locks, &resolve_write(&target).unwrap(), &request, None, None).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new");
        assert_eq!(fs::metadata(&target).unwrap().file_attributes() & marks, marks);
    }
    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    /// Cancels `cancel` when the write reaches `stage`.
    fn cancel_at(stage: publish_barrier::Stage, cancel: &CancellationToken) -> publish_barrier::Guard {
        let cancel = cancel.clone();
        publish_barrier::set(move |at, _, _| {
            if at == stage {
                cancel.cancel();
            }
        })
    }

    /// A cancel that lands just before the rename publishes nothing: a replace leaves the old bytes, a create leaves
    /// no file and no placeholder, and no temp file stays.
    #[test]
    fn a_write_cancelled_just_before_its_rename_publishes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("f.txt");
        fs::write(&target, b"old").unwrap();
        let cancel = CancellationToken::new();
        let _barrier = cancel_at(publish_barrier::Stage::BeforeRename, &cancel);
        let error = atomic_write(&target, b"new", &Expect::Nothing, Some(&cancel)).unwrap_err();
        assert_eq!(error.kind, FsErrorKind::Cancelled { left: Vec::new() });
        assert_eq!(fs::read(&target).unwrap(), b"old");
        assert_eq!(names_in(dir.path()), ["f.txt"]);

        let cancel = CancellationToken::new();
        let _barrier = cancel_at(publish_barrier::Stage::BeforeRename, &cancel);
        let created = dir.path().join("new.txt");
        let error = atomic_write(&created, b"x", &Expect::Absent, Some(&cancel)).unwrap_err();
        assert_eq!(error.kind, FsErrorKind::Cancelled { left: Vec::new() });
        assert_eq!(names_in(dir.path()), ["f.txt"]);
    }

    /// A cancel that lands after the rename, before the write returns, is too late: the write answers as done and the
    /// new bytes are what the disk holds.
    #[test]
    fn a_cancel_after_the_rename_finds_the_write_done() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("f.txt");
        fs::write(&target, b"old").unwrap();
        let cancel = CancellationToken::new();
        let _barrier = cancel_at(publish_barrier::Stage::Renamed, &cancel);
        atomic_write(&target, b"new", &Expect::Nothing, Some(&cancel)).unwrap();
        assert!(cancel.is_cancelled());
        assert_eq!(fs::read(&target).unwrap(), b"new");
        assert_eq!(names_in(dir.path()), ["f.txt"]);
    }

    /// A cancelled write whose temp file cannot be removed says so: the answer names what is still on disk.
    #[test]
    fn a_cancelled_write_names_the_temp_file_it_could_not_remove() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("f.txt");
        fs::write(&target, b"old").unwrap();
        let cancel = CancellationToken::new();
        let seen = Rc::new(RefCell::new(None::<PathBuf>));
        let _barrier = {
            let (cancel, seen) = (cancel.clone(), seen.clone());
            publish_barrier::set(move |at, _, tmp| {
                if at == publish_barrier::Stage::BeforeRename {
                    cancel.cancel();
                    // A temp name that no longer removes as a file (a held file on Windows refuses the same way).
                    fs::remove_file(tmp).unwrap();
                    fs::create_dir(tmp).unwrap();
                    fs::write(tmp.join("inner"), b"x").unwrap();
                    *seen.borrow_mut() = Some(tmp.to_path_buf());
                }
            })
        };
        let error = atomic_write(&target, b"new", &Expect::Nothing, Some(&cancel)).unwrap_err();
        let tmp = seen.borrow().clone().unwrap();
        assert_eq!(error.kind, FsErrorKind::Cancelled { left: vec![AbsPath::new(&tmp).unwrap()] });
        assert_eq!(fs::read(&target).unwrap(), b"old");
        assert!(tmp.is_dir(), "the named leftover is on disk");
        assert_eq!(names_in(dir.path()).len(), 2);
    }

    /// A cancelled create whose placeholder is held open (a Windows sharing violation) names the placeholder, which is
    /// still on disk, instead of answering a clean cancel.
    #[cfg(windows)]
    #[test]
    fn a_cancelled_create_names_the_placeholder_it_could_not_remove() {
        use std::os::windows::fs::OpenOptionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let created = dir.path().join("new.txt");
        let cancel = CancellationToken::new();
        let held = Rc::new(RefCell::new(None::<File>));
        let _barrier = {
            let (cancel, held) = (cancel.clone(), held.clone());
            publish_barrier::set(move |at, target, _| {
                if at == publish_barrier::Stage::BeforeRename {
                    cancel.cancel();
                    *held.borrow_mut() = Some(OpenOptions::new().read(true).share_mode(0).open(target).unwrap());
                }
            })
        };
        let error = atomic_write(&created, b"x", &Expect::Absent, Some(&cancel)).unwrap_err();
        assert_eq!(error.kind, FsErrorKind::Cancelled { left: vec![AbsPath::new(&created).unwrap()] });
        drop(held.borrow_mut().take());
        assert_eq!(fs::read(&created).unwrap(), b"", "the named placeholder is the empty file left at the target");
        assert_eq!(names_in(dir.path()), ["new.txt"]);
    }

    /// A batch cancelled once its first file is published replaces no further file and restores the first one.
    #[test]
    fn a_batch_cancelled_after_its_first_file_publishes_no_further_file() {
        let dir = tempfile::tempdir().unwrap();
        // The barrier names the target as published, at its real path (no `/var` link, no short name).
        let root = canonical(dir.path()).unwrap();
        let (a, b) = (root.join("a.txt"), root.join("b.txt"));
        fs::write(&a, b"a0").unwrap();
        fs::write(&b, b"b0").unwrap();
        let cancel = CancellationToken::new();
        let _barrier = {
            let (cancel, first) = (cancel.clone(), a.clone());
            publish_barrier::set(move |at, target, _| {
                if at == publish_barrier::Stage::Renamed && target == first {
                    cancel.cancel();
                }
            })
        };
        let request = |path: &Path, content: &[u8]| WriteRequest {
            path: AbsPath::new(path).unwrap(),
            content: content.to_vec(),
            precondition: WritePrecondition::Unconditional,
        };
        let requests = [request(&a, b"a1"), request(&b, b"b1")];
        let error = write_batch_resolved(&Arc::new(PathLocks::default()), &requests, Some(&cancel)).unwrap_err();
        assert!(matches!(error.kind, FsErrorKind::Cancelled { .. }), "{error:?}");
        assert_eq!(fs::read(&a).unwrap(), b"a0");
        assert_eq!(fs::read(&b).unwrap(), b"b0");
        assert_eq!(names_in(dir.path()), ["a.txt", "b.txt"]);
    }
    #[test]
    fn a_successful_write_and_other_failures_carry_no_step() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("f.txt");
        atomic_write(&target, b"x", &Expect::Nothing, None).unwrap();
        assert!(plain(FsErrorKind::NotFound, &target).step.is_none());
    }
    #[test]
    fn version_catches_a_same_size_same_mtime_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("f.txt");
        fs::write(&target, b"one").unwrap();
        let before = stat_version(&target).unwrap();
        // A different file of the same size, given the same mtime, moved over the target: only the
        // inode and the change time tell the two apart (length and mtime alone cannot).
        let other = dir.path().join("other.txt");
        fs::write(&other, b"two").unwrap();
        OpenOptions::new().write(true).open(&other).unwrap().set_modified(fs::metadata(&target).unwrap().modified().unwrap()).unwrap();
        fs::rename(&other, &target).unwrap();
        let after = stat_version(&target).unwrap();
        assert_eq!((after.size, after.mtime_ns), (before.size, before.mtime_ns));
        assert_ne!(after, before);
        let err = atomic_write(&target, b"new", &Expect::Version(before), None).unwrap_err();
        assert!(matches!(err.kind, FsErrorKind::PreconditionFailed { actual: Some(ref a) } if a == b"two"), "{err:?}");
        assert_eq!(fs::read(&target).unwrap(), b"two");
        atomic_write(&target, b"new", &Expect::Version(after), None).unwrap();
    }

    #[test]
    fn checked_write_refuses_a_different_file_with_the_same_bytes_including_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("target.txt");
        let next = dir.path().join("replacement.txt");
        for bytes in [b"same".as_slice(), b"".as_slice()] {
            fs::write(&path, bytes).unwrap();
            let stat = stat_path(&path).unwrap();
            fs::write(&next, bytes).unwrap();
            fs::rename(&next, &path).unwrap();
            let request = WriteRequest {
                path: AbsPath::new(&path).unwrap(),
                content: b"must not be written".to_vec(),
                precondition: WritePrecondition::FileEquals { stat, bytes: bytes.to_vec() },
            };
            let error = write_resolved(&Arc::new(PathLocks::default()), &resolve_write(&path).unwrap(), &request, None, None).unwrap_err();
            assert!(matches!(error.kind, FsErrorKind::PreconditionFailed { .. }), "{error:?}");
            assert_eq!(fs::read(&path).unwrap().as_slice(), bytes);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_checked_replacement_does_not_replace_a_leaf_that_became_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let given = dir.path().join("target.txt");
        fs::write(&given, b"").unwrap();
        let path = canonical(&given).unwrap();
        let stat = stat_path(&path).unwrap();
        let expect = evaluate(&path, &WritePrecondition::FileEquals { stat, bytes: Vec::new() }).unwrap();
        let original = path.with_file_name("original.txt");
        fs::rename(&path, &original).unwrap();
        std::os::unix::fs::symlink(&original, &path).unwrap();
        let error = atomic_write(&path, b"must not be written", &expect, None).unwrap_err();
        assert!(matches!(error.kind, FsErrorKind::PreconditionFailed { actual: None }), "{error:?}");
        assert!(fs::symlink_metadata(path).unwrap().file_type().is_symlink());
        assert!(fs::read(original).unwrap().is_empty());
    }
    #[tokio::test]
    async fn two_spellings_of_one_file_have_one_winner() {
        let (_dir, root) = root();
        let fs = Arc::new(LocalFileService::new());
        let l = lanes();
        std::fs::create_dir(root.join("sub").as_path()).unwrap();
        let plain = root.join("f.txt");
        let dotted = AbsPath::new(root.as_path().join("sub").join("..").join("f.txt")).unwrap();
        assert!(resolve_write(plain.as_path()).unwrap().key.same(&resolve_write(dotted.as_path()).unwrap().key));
        fs.write(l.durability, put(&plain, b"base", WritePrecondition::Absent)).await.unwrap();
        #[cfg(unix)]
        let mut spellings = vec![plain.clone(), dotted.clone()];
        #[cfg(not(unix))]
        let spellings = vec![plain.clone(), dotted.clone()];
        #[cfg(unix)]
        {
            let alias = root.join("alias");
            std::os::unix::fs::symlink(root.as_path(), alias.as_path()).unwrap();
            spellings.push(AbsPath::new(alias.as_path().join("f.txt")).unwrap());
        }
        let mut tasks = Vec::new();
        for i in 0..12u8 {
            let (fs, file) = (fs.clone(), spellings[usize::from(i) % spellings.len()].clone());
            tasks.push(tokio::spawn(async move { fs.write(l.durability, put(&file, &[b'a' + i], WritePrecondition::ContentEquals(b"base".to_vec()))).await }));
        }
        let mut winners = 0;
        for task in tasks {
            match task.await.unwrap() {
                Ok(_) => winners += 1,
                Err(e) => assert!(matches!(e.kind, FsErrorKind::PreconditionFailed { .. }), "{e:?}"),
            }
        }
        assert_eq!(winners, 1);
    }
    #[tokio::test]
    async fn a_parent_link_retargeted_after_resolving_cannot_redirect_the_write() {
        let (_dir, root) = root();
        let (a, b) = (root.join("a"), root.join("b"));
        fs::create_dir(a.as_path()).unwrap();
        fs::create_dir(b.as_path()).unwrap();
        let link = root.join("link");
        make_dir_link(link.as_path(), a.as_path());
        let request = put(&AbsPath::new(link.as_path().join("f.txt")).unwrap(), b"payload", WritePrecondition::Absent);
        let resolved = resolve_write(request.path.as_path()).unwrap();
        // The link now points at B, as an attacker (or a racing process) would leave it.
        remove_dir_link(link.as_path());
        make_dir_link(link.as_path(), b.as_path());
        let locks = Arc::new(PathLocks::default());
        write_resolved(&locks, &resolved, &request, None, None).unwrap();
        assert_eq!(fs::read(a.join("f.txt").as_path()).unwrap(), b"payload", "the write must land where the path resolved");
        assert!(!b.join("f.txt").as_path().exists(), "the retargeted link redirected the write");
        assert!(fs::read_dir(b.as_path()).unwrap().next().is_none());
    }
    #[tokio::test]
    async fn case_variants_of_a_new_file_have_one_winner_in_an_insensitive_directory() {
        let (_dir, root) = root();
        if !cfg!(windows) {
            return;
        }
        let fs = Arc::new(LocalFileService::new());
        let l = lanes();
        let mut tasks = Vec::new();
        for i in 0..12u8 {
            let name = if i % 2 == 0 { "new.txt" } else { "NEW.TXT" };
            let (fs, file) = (fs.clone(), root.join(name));
            tasks.push(tokio::spawn(async move { fs.write(l.durability, put(&file, &[b'a' + i], WritePrecondition::Absent)).await }));
        }
        let mut winners = 0;
        for task in tasks {
            match task.await.unwrap() {
                Ok(_) => winners += 1,
                Err(e) => assert!(matches!(e.kind, FsErrorKind::PreconditionFailed { .. }), "{e:?}"),
            }
        }
        assert_eq!(winners, 1);
    }
    #[tokio::test]
    async fn a_held_file_does_not_stall_other_files_and_the_lock_map_empties() {
        let (_dir, root) = root();
        let fs = LocalFileService::new();
        let l = lanes();
        let busy = root.join("busy.txt");
        let held = fs.locks.acquire([resolve_write(busy.as_path()).unwrap().key]);
        for i in 0..80 {
            let file = root.join(&format!("other{i}.txt"));
            mixdog_rt::time::timeout(Duration::from_secs(5), fs.write(l.durability, put(&file, b"x", WritePrecondition::Unconditional)))
                .await
                .expect("a write to another file waited on the held one")
                .unwrap();
        }
        assert_eq!(fs.locks.len(), 1, "only the held file keeps a lock");
        let waiting = {
            let locks = fs.locks.clone();
            let key = resolve_write(busy.as_path()).unwrap().key;
            tokio::task::spawn_blocking(move || drop(locks.acquire([key])))
        };
        let locks = fs.locks.clone();
        tokio::task::spawn_blocking(move || locks.wait_for_waiters(1)).await.unwrap();
        assert!(!waiting.is_finished(), "the same file must wait");
        drop(held);
        waiting.await.unwrap();
        assert_eq!(fs.locks.len(), 0);
    }
    #[tokio::test]
    async fn an_unparseable_pattern_is_reported_with_the_parser_text() {
        let (_dir, root) = root();
        let fs = LocalFileService::new();
        let request = SearchRequest {
            root: root.clone(),
            pattern: "(".into(),
            regex: true,
            case_sensitive: true,
            include_globs: Vec::new(),
            exclude_globs: Vec::new(),
            include_hidden: true,
            respect_ignore: true,
            multiline: false,
            pcre2: false,
            binary_as_text: false,
            limit: None,
            first_per_file: false,
            only_matching: false,
            deadline: None,
            class: SearchClass::Interactive,
        };
        let mut stream = fs.search_text(lanes().maintenance, request);
        let err = stream.next().await.unwrap().unwrap_err();
        let FsErrorKind::InvalidPattern { message } = err.kind else { panic!("{err:?}") };
        assert!(message.starts_with("regex parse error:") && message.contains("unclosed group"), "{message}");
        assert!(stream.next().await.is_none());
    }
    #[tokio::test]
    async fn the_git_directory_is_not_walked_when_a_listing_requires_git() {
        let (_dir, root) = root_with_git_directory();
        let fs = LocalFileService::new();
        let l = lanes();
        let mut walk = fs.walk(
            l.maintenance,
            WalkRequest {
                root: root.clone(),
                recursive: true,
                include_dirs: true,
                include_hidden: true,
                respect_ignore: false,
                require_git: true,
                prune: Vec::new(),
                descent: Default::default(),
                server: None,
            },
        );
        let mut names = Vec::new();
        while let Some(e) = walk.next().await {
            names.push(e.unwrap().path.as_path().file_name().unwrap().to_string_lossy().into_owned());
        }
        assert_eq!(names, vec!["a.txt"]);
    }
    fn root_with_git_directory() -> (tempfile::TempDir, AbsPath) {
        let (dir, root) = root();
        std::fs::create_dir_all(root.join(".git/refs").as_path()).unwrap();
        std::fs::write(root.join(".git/config").as_path(), "needle\n").unwrap();
        std::fs::write(root.join("a.txt").as_path(), "needle\n").unwrap();
        (dir, root)
    }
    #[tokio::test]
    async fn the_git_directory_is_pruned_from_a_search_unless_the_root_is_inside_it() {
        let (_dir, root) = root_with_git_directory();
        let fs = LocalFileService::new();
        let l = lanes();
        let search = |root: AbsPath| {
            let request = SearchRequest {
                root,
                pattern: "needle".into(),
                regex: false,
                case_sensitive: true,
                include_globs: Vec::new(),
                exclude_globs: Vec::new(),
                include_hidden: true,
                respect_ignore: false,
                multiline: false,
                pcre2: false,
                binary_as_text: false,
                limit: None,
                first_per_file: false,
                only_matching: false,
                deadline: None,
                class: SearchClass::Interactive,
            };
            let mut s = fs.search_text(l.maintenance, request);
            async move {
                let mut out = Vec::new();
                while let Some(m) = s.next().await {
                    out.push(m.unwrap().path.as_path().file_name().unwrap().to_string_lossy().into_owned());
                }
                out
            }
        };
        assert_eq!(search(root.clone()).await, vec!["a.txt"]);
        assert_eq!(search(root.join(".git")).await, vec!["config"]);
    }
    #[tokio::test]
    async fn only_the_line_terminator_is_removed_from_a_match() {
        let (_dir, root) = root();
        let fs = LocalFileService::new();
        std::fs::write(root.join("f.txt").as_path(), b"needle\r\r\nneedle\r\nneedle\r").unwrap();
        let request = SearchRequest {
            root: root.clone(),
            pattern: "needle".into(),
            regex: false,
            case_sensitive: true,
            include_globs: Vec::new(),
            exclude_globs: Vec::new(),
            include_hidden: true,
            respect_ignore: true,
            multiline: false,
            pcre2: false,
            binary_as_text: false,
            limit: None,
            first_per_file: false,
            only_matching: false,
            deadline: None,
            class: SearchClass::Interactive,
        };
        let mut s = fs.search_text(lanes().maintenance, request);
        let mut texts = Vec::new();
        while let Some(m) = s.next().await {
            texts.push(m.unwrap().text);
        }
        // The last line has no terminator: the printer adds one, and `str::lines` drops the `\r` before it.
        assert_eq!(texts, vec!["needle\r", "needle", "needle"]);
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn writes_through_a_leaf_symlink() {
        let (_dir, root) = root();
        let fs = LocalFileService::new();
        let (real, link) = (root.join("real.txt"), root.join("link.txt"));
        std::fs::write(real.as_path(), b"one").unwrap();
        std::os::unix::fs::symlink(real.as_path(), link.as_path()).unwrap();
        fs.write(lanes().durability, WriteRequest { path: link.clone(), content: b"two".to_vec(), precondition: WritePrecondition::Unconditional })
            .await
            .unwrap();
        assert!(std::fs::symlink_metadata(link.as_path()).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read(real.as_path()).unwrap(), b"two");
    }
    #[tokio::test]
    async fn search_honours_ignore_files_globs_and_binary_files() {
        let (_dir, root) = root();
        let fs = LocalFileService::new();
        let l = lanes();
        std::fs::create_dir_all(root.join("src").as_path()).unwrap();
        std::fs::create_dir_all(root.join("skip").as_path()).unwrap();
        std::fs::create_dir_all(root.join(".git").as_path()).unwrap();
        std::fs::write(root.join(".gitignore").as_path(), "skip/\n").unwrap();
        std::fs::write(root.join("src/a.rs").as_path(), "let Needle = 1;\nneedle\r\n").unwrap();
        std::fs::write(root.join("src/b.txt").as_path(), "needle\n").unwrap();
        std::fs::write(root.join("skip/c.rs").as_path(), "needle\n").unwrap();
        std::fs::write(root.join("bin.rs").as_path(), b"needle\n\x00needle\n").unwrap();
        let run = |request: SearchRequest| {
            let mut s = fs.search_text(l.maintenance, request);
            async move {
                let mut out = Vec::new();
                while let Some(m) = s.next().await {
                    let m = m.unwrap();
                    out.push((m.path.as_path().file_name().unwrap().to_string_lossy().into_owned(), m.line, m.column, m.text));
                }
                out
            }
        };
        let base = SearchRequest {
            root: root.clone(),
            pattern: "needle".into(),
            regex: true,
            case_sensitive: false,
            include_globs: vec!["*.rs".into()],
            exclude_globs: Vec::new(),
            include_hidden: true,
            respect_ignore: true,
            multiline: false,
            pcre2: false,
            binary_as_text: false,
            limit: None,
            first_per_file: false,
            only_matching: false,
            deadline: None,
            class: SearchClass::Interactive,
        };
        let found = run(base.clone()).await;
        // ripgrep quits a file at its first NUL, emitting a binary-skipped sentinel (line 0, column 0); skip/ is gitignored.
        let matched: Vec<_> = found.iter().filter(|m| m.1 > 0).cloned().collect();
        assert_eq!(matched, vec![("a.rs".into(), 1, 5, "let Needle = 1;".into()), ("a.rs".into(), 2, 1, "needle".into())]);
        assert!(found.contains(&("bin.rs".into(), 0, 0, String::new())), "{found:?}");
        let all = run(SearchRequest { respect_ignore: false, ..base }).await;
        assert!(all.iter().any(|m| m.0 == "c.rs") && all.iter().filter(|m| m.1 > 0).all(|m| m.0 != "bin.rs"));
    }
    /// Node's server's `-U --multiline-dotall`, `-P` and `--text`: a match spanning lines is a line each, its first line
    /// counting the match; a lookahead compiles with PCRE2; a file holding a NUL is searched only as text.
    #[tokio::test]
    async fn search_spans_lines_takes_pcre2_and_reads_binary_files_as_text() {
        let (_dir, root) = root();
        let fs = LocalFileService::new();
        let l = lanes();
        std::fs::write(root.join("a.txt").as_path(), "a1\nb1\nmid\na1\nb1\n").unwrap();
        std::fs::write(root.join("bin.dat").as_path(), b"\x00\x01 needle in\n").unwrap();
        let run = |request: SearchRequest| {
            let mut s = fs.search_text(l.maintenance, request);
            async move {
                let mut out = Vec::new();
                while let Some(m) = s.next().await {
                    let m = m.unwrap();
                    out.push((m.path.as_path().file_name().unwrap().to_string_lossy().into_owned(), m.line, m.text, m.count));
                }
                out
            }
        };
        let base = SearchRequest { regex: true, ..needle_request(&root, None) };
        let spanning = run(SearchRequest { pattern: r"a1\nb1".into(), multiline: true, ..base.clone() }).await;
        let matched: Vec<_> = spanning.iter().filter(|m| m.1 > 0).cloned().collect();
        assert_eq!(
            matched,
            vec![
                ("a.txt".into(), 1, "a1".into(), 1),
                ("a.txt".into(), 2, "b1".into(), 0),
                ("a.txt".into(), 4, "a1".into(), 1),
                ("a.txt".into(), 5, "b1".into(), 0)
            ]
        );
        assert!(spanning.contains(&("bin.dat".into(), 0, String::new(), 0)), "{spanning:?}");
        let lookahead = SearchRequest { pattern: "needle(?= in)".into(), pcre2: true, ..base };
        assert_eq!(run(SearchRequest { binary_as_text: true, ..lookahead.clone() }).await, vec![("bin.dat".into(), 1, "\u{0}\u{1} needle in".into(), 1)]);
        assert_eq!(run(lookahead).await, vec![("bin.dat".into(), 0, String::new(), 0)]);
    }

    #[tokio::test]
    async fn a_long_multiline_lookahead_keeps_the_match_and_its_count() {
        let (_dir, root) = root();
        let fs = LocalFileService::new();
        let l = lanes();
        std::fs::write(root.join("a.txt").as_path(), format!("tag tag\n{}end\n", "x".repeat(200))).unwrap();
        let request = SearchRequest { pattern: r"tag(?=[\s\S]*end)".into(), regex: true, multiline: true, pcre2: true, ..needle_request(&root, None) };
        let mut parts = fs.search_text(l.maintenance, SearchRequest { only_matching: true, ..request.clone() });
        let mut summary = fs.search_summary(l.maintenance, request);
        let row = parts.next().await.transpose().unwrap();
        let count = summary.next().await.transpose().unwrap().map(|row| row.count);
        assert_eq!((row.as_ref().map(|row| row.text.as_str()), count), (Some("tag\ttag"), Some(2)));
    }

    #[tokio::test]
    async fn search_summary_emits_one_row_per_file_for_dense_and_multiline_matches() {
        let (_dir, root) = root();
        let fs = LocalFileService::new();
        let l = lanes();
        std::fs::write(root.join("a.txt").as_path(), "start\nend\n".repeat(1024)).unwrap();
        std::fs::write(root.join("b.txt").as_path(), "start\nend\n").unwrap();
        std::fs::write(root.join("c.txt").as_path(), "start\nnot a match\n").unwrap();
        let request = SearchRequest { pattern: r"start\nend".into(), regex: true, multiline: true, ..needle_request(&root, None) };
        for (first_per_file, expected) in [(false, [1024, 1]), (true, [1, 1])] {
            let mut stream = fs.search_summary(l.maintenance, SearchRequest { first_per_file, ..request.clone() });
            for (name, count) in ["a.txt", "b.txt"].into_iter().zip(expected) {
                let row = stream.next().await.unwrap().unwrap();
                assert_eq!(row.path, root.join(name));
                assert_eq!(row.count, count);
            }
            assert!(stream.next().await.is_none());
        }
    }

    #[test]
    fn search_summary_stops_on_cancel_even_with_matches_already_buffered() {
        let ctl = Control::new(Deadline::default());
        let matcher = grep::regex::RegexMatcher::new("needle").unwrap();
        let mut sink = Summarize { matcher: &matcher, ctl: &ctl, first_per_file: false, count: None, binary: false };
        ctl.halt();
        let error = SearcherBuilder::new().build().search_slice(&matcher, b"needle\nneedle\n", &mut sink).unwrap_err();
        assert!(matches!(halt_of(&error), Some(Halt::Stopped)));
    }

    /// A file whose read fails after its first chunk.
    struct Torn {
        file: File,
        read: bool,
    }

    impl Read for Torn {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if std::mem::replace(&mut self.read, true) {
                return Err(io::Error::other("torn"));
            }
            self.file.read(buf)
        }
    }

    /// 240 files in six folders: matches dense and sparse, spanning lines, past the preview's columns, before a NUL, in
    /// other cases, none; some whose open fails (`broken`), some whose read fails after its first chunk (`torn`), and
    /// some whose read fails so only the first time they are opened (`flaky`), through [`parity_opener`].
    fn wide_tree(root: &AbsPath) {
        for i in 0..240 {
            let dir = root.join(format!("d{}", i / 40));
            fs::create_dir_all(dir.as_path()).unwrap();
            let name = if i % 37 == 5 {
                format!("f{i:03}-broken.txt")
            } else if i % 31 == 11 {
                format!("f{i:03}-flaky.txt")
            } else if i % 29 == 7 {
                format!("f{i:03}-torn.txt")
            } else {
                format!("f{i:03}.txt")
            };
            let content = match i % 6 {
                0 => "needle one\nfiller\n".repeat(i % 5 + 1),
                1 => "nothing here\n".to_owned(),
                2 => "start\nend\nneedle start\nend\n".to_owned(),
                3 => "needle\n\0needle\n".to_owned(),
                4 => format!("{}needle\n", "x".repeat(700)),
                _ => "Needle\nneedle in\nneedle out\n".to_owned(),
            };
            fs::write(dir.join(name).as_path(), content).unwrap();
        }
    }

    /// The threads that open files, and how often each file is opened.
    #[derive(Default)]
    struct Opens {
        threads: std::collections::HashSet<std::thread::ThreadId>,
        times: std::collections::HashMap<PathBuf, usize>,
    }

    /// Opens files for [`wide_tree`]'s search, noting them in `opens`.
    fn parity_opener(opens: Arc<Mutex<Opens>>) -> SharedOpener {
        Arc::new(move |path: &Path| {
            let times = {
                let mut opens = opens.lock().unwrap();
                opens.threads.insert(std::thread::current().id());
                let times = opens.times.entry(path.to_path_buf()).or_default();
                *times += 1;
                *times
            };
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if name.contains("broken") {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, "broken"));
            }
            let file = File::open(path)?;
            let torn = name.contains("torn") || (name.contains("flaky") && times == 1);
            Ok(if torn { Box::new(Torn { file, read: false }) as Box<dyn Read + Send> } else { Box::new(file) })
        })
    }

    /// Opens files as they are.
    fn as_is() -> SharedOpener {
        Arc::new(|path: &Path| Ok(Box::new(File::open(path)?) as Box<dyn Read + Send>))
    }

    /// `request`'s search of its real tree through `open`, on several threads too when `parallel`.
    fn searched(
        producers: &Arc<Producers>,
        request: &SearchRequest,
        summary: bool,
        open: SharedOpener,
        parallel: bool,
    ) -> Box<dyn EventSource<Result<SearchMatch, FsError>>> {
        searched_in(producers, request, text_listing(request, Box::new(tree::RealDirs)).unwrap(), summary, open, parallel)
    }

    /// [`searched`] of the walk `walked`.
    fn searched_in(
        producers: &Arc<Producers>,
        request: &SearchRequest,
        walked: Walked,
        summary: bool,
        open: SharedOpener,
        parallel: bool,
    ) -> Box<dyn EventSource<Result<SearchMatch, FsError>>> {
        let alone = open.clone();
        Box::new(search_with_output(producers, request, walked, Box::new(move |path| alone(path)), summary, parallel.then_some(open)))
    }

    /// The name of the first file a parallel search reads on its readers: the one past [`PARALLEL_AFTER`].
    fn first_parallel() -> String {
        format!("f{PARALLEL_AFTER:03}.txt")
    }

    /// `n` files at `root`, `f000.txt` on, each one line `needle <i>`.
    fn numbered(root: &AbsPath, n: usize) {
        for i in 0..n {
            fs::write(root.join(format!("f{i:03}.txt")).as_path(), format!("needle {i}\n")).unwrap();
        }
    }

    /// Each item as its file's name and its line, or its error's kind and file's name: comparable across roots.
    fn shown(items: &[Result<SearchMatch, FsError>]) -> Vec<String> {
        let name = |path: &AbsPath| path.as_path().file_name().unwrap().to_string_lossy().into_owned();
        items
            .iter()
            .map(|item| match item {
                Ok(m) => format!("{} {} {} {} {:?}", name(&m.path), m.line, m.column, m.count, m.text),
                Err(error) => format!("{:?} {:?}", error.kind, error.path.as_ref().map(name)),
            })
            .collect()
    }

    /// Opens through `open` once each open past `from` (by name) is let through ([`Gate::pass`]).
    fn gated(gate: Arc<Gate>, from: String, open: SharedOpener) -> SharedOpener {
        Arc::new(move |path: &Path| {
            if path.file_name().unwrap().to_string_lossy().into_owned() >= from {
                gate.pass();
            }
            open(path)
        })
    }

    /// Opens that wait, as a call that does not return, until let through.
    #[derive(Default)]
    struct Gate {
        /// The opens that came, and the ones still to let through.
        state: Mutex<(usize, usize)>,
        changed: Condvar,
    }

    impl Gate {
        fn pass(&self) {
            let mut state = self.state.lock().unwrap();
            state.0 += 1;
            self.changed.notify_all();
            while state.1 == 0 {
                state = self.changed.wait(state).unwrap();
            }
            state.1 -= 1;
        }

        fn let_through(&self, n: usize) {
            self.state.lock().unwrap().1 += n;
            self.changed.notify_all();
        }

        fn came(&self) -> usize {
            self.state.lock().unwrap().0
        }
    }

    /// Waits until `f` holds, at most 10 s, failing with `what`.
    async fn reached(what: &str, mut f: impl FnMut() -> bool) {
        assert!(eventually(&mut f).await, "{what} within 10 s");
    }

    async fn drained(mut stream: Box<dyn EventSource<Result<SearchMatch, FsError>>>) -> Vec<Result<SearchMatch, FsError>> {
        let mut items = Vec::new();
        while let Some(item) = within("the search's next item", stream.next()).await {
            items.push(item);
        }
        items
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_parallel_search_delivers_what_the_search_on_one_thread_does_for_every_request_shape() {
        let (_dir, root) = root();
        wide_tree(&root);
        let producers = Arc::new(Producers::new(scheduler(8, NODE_QUEUE, CLOSE_GRACE)));
        let base = SearchRequest { regex: true, ..needle_request(&root, None) };
        let spanning = SearchRequest { pattern: r"start\nend".into(), multiline: true, ..base.clone() };
        let shapes = [
            (base.clone(), false),
            (SearchRequest { limit: Some(1), ..base.clone() }, false),
            (SearchRequest { limit: Some(150), ..base.clone() }, false),
            (SearchRequest { limit: Some(250), ..base.clone() }, false),
            (SearchRequest { first_per_file: true, ..base.clone() }, false),
            (SearchRequest { first_per_file: true, limit: Some(70), ..base.clone() }, false),
            (SearchRequest { case_sensitive: false, ..base.clone() }, false),
            (spanning.clone(), false),
            (SearchRequest { pattern: "needle(?= in)".into(), pcre2: true, ..base.clone() }, false),
            (SearchRequest { binary_as_text: true, ..base.clone() }, false),
            (base.clone(), true),
            (SearchRequest { first_per_file: true, ..base.clone() }, true),
            (spanning, true),
        ];
        for (request, summary) in shapes {
            let shape = format!(
                "{} limit {:?} first {} multiline {} pcre2 {} text {} summary {summary}",
                request.pattern, request.limit, request.first_per_file, request.multiline, request.pcre2, request.binary_as_text
            );
            let alone = drained(searched(&producers, &request, summary, parity_opener(Arc::default()), false)).await;
            let opens = Arc::new(Mutex::new(Opens::default()));
            let parallel = drained(searched(&producers, &request, summary, parity_opener(opens.clone()), true)).await;
            assert!(alone.iter().any(Result::is_ok), "{shape}");
            assert_eq!(format!("{parallel:#?}"), format!("{alone:#?}"), "{shape}");
            let opens = opens.lock().unwrap();
            assert!(opens.times.values().all(|times| *times == 1), "{shape}: each file is opened once");
            if request.limit.is_none() {
                assert!(opens.threads.len() > 1, "{shape}: its files are read on several threads");
            }
        }
    }

    /// Opens through [`as_is`], the open of [`first_parallel`] held until two files after it are opened on other threads
    /// (at most 2 s, well within [`within`]'s wait): `overlapped` tells whether they were.
    fn overlapping(overlapped: Arc<AtomicBool>) -> SharedOpener {
        let opened = Arc::new((Mutex::new(Vec::<String>::new()), Condvar::new()));
        let held = first_parallel();
        let open = as_is();
        Arc::new(move |path: &Path| {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let (names, changed) = &*opened;
            names.lock().unwrap().push(name.clone());
            changed.notify_all();
            if name == held {
                let names = names.lock().unwrap();
                let later = |names: &mut Vec<String>| names.iter().filter(|n| **n > held).count() < 2;
                let (_names, waited) = changed.wait_timeout_while(names, Duration::from_secs(2), later).unwrap();
                overlapped.store(!waited.timed_out(), Ordering::SeqCst);
            }
            open(path)
        })
    }

    /// Files read at once on several threads are delivered in path order: the first file read in parallel is held open
    /// until two files after it are opened on other threads, and every file is still delivered in its place.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn files_read_at_once_on_several_threads_are_delivered_in_path_order() {
        let (_dir, root) = root();
        numbered(&root, 100);
        let producers = Arc::new(Producers::new(scheduler(4, NODE_QUEUE, CLOSE_GRACE)));
        let overlapped = Arc::new(AtomicBool::new(false));
        let items = drained(searched(&producers, &needle_request(&root, None), false, overlapping(overlapped.clone()), true)).await;
        assert!(overlapped.load(Ordering::SeqCst), "two later files were opened while {} was held open", first_parallel());
        let delivered: Vec<(PathBuf, String)> = items.into_iter().map(|item| item.unwrap()).map(|m| (m.path.as_path().to_path_buf(), m.text)).collect();
        let expected: Vec<(PathBuf, String)> = (0..100).map(|i| (root.join(format!("f{i:03}.txt")).as_path().to_path_buf(), format!("needle {i}"))).collect();
        assert_eq!(delivered, expected);
    }

    /// A parallel search's deadline is answered as on one thread's: a replay's deadline that passes once
    /// [`PARALLEL_AFTER`] + 8 files with lines were delivered, after the readers were seen reading at once, ends both
    /// searches with the same items and the same `TimedOut`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_parallel_search_answers_its_deadline_as_the_search_on_one_thread_does() {
        let (_dir, root) = root();
        numbered(&root, 100);
        let producers = Arc::new(Producers::new(scheduler(4, NODE_QUEUE, CLOSE_GRACE)));
        deadline_script::set(root.as_path(), Some(deadline_script::Script::AfterFiles(PARALLEL_AFTER + 8)));
        let alone = drained(searched(&producers, &needle_request(&root, None), false, as_is(), false)).await;
        let overlapped = Arc::new(AtomicBool::new(false));
        let parallel = drained(searched(&producers, &needle_request(&root, None), false, overlapping(overlapped.clone()), true)).await;
        deadline_script::set(root.as_path(), None);
        assert!(overlapped.load(Ordering::SeqCst), "the deadline passed after reads at once");
        assert_eq!(shown(&parallel), shown(&alone));
        assert_eq!(alone.len(), PARALLEL_AFTER + 9);
        assert!(matches!(alone.last(), Some(Err(FsError { kind: FsErrorKind::TimedOut, .. }))), "{:?}", alone.last());
    }

    /// A parallel search stops at once on close: its readers end with it and give their places back.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_parallel_search_stops_on_close_and_its_readers_give_their_places_back() {
        let (_dir, root) = root();
        numbered(&root, 400);
        let producers = Arc::new(Producers::new(scheduler(4, NODE_QUEUE, CLOSE_GRACE)));
        let gate = Arc::new(Gate::default());
        let hold_from = format!("f{:03}.txt", PARALLEL_AFTER + 8);
        let mut stream = searched(&producers, &needle_request(&root, None), false, gated(gate.clone(), hold_from, as_is()), true);
        for i in 0..PARALLEL_AFTER + 8 {
            assert_eq!(within("an item", stream.next()).await.unwrap().unwrap().text, format!("needle {i}"));
        }
        reached("three readers at their gate", || gate.came() == 3).await;
        assert_eq!(producers.readers_started.load(Ordering::SeqCst), 3, "total 4: the search and three readers");
        let started = Instant::now();
        let mut closing = Box::pin(stream.close());
        tokio::select! {
            biased;
            () = &mut closing => panic!("close returned while three readers were still blocked at their gate"),
            () = until(&producers, "close halted the search", |c| c.abandoned == 1) => {}
        }
        tokio::task::yield_now().await;
        tokio::select! {
            biased;
            () = &mut closing => panic!("close returned before its blocked readers were released"),
            () = std::future::ready(()) => {}
        }
        gate.let_through(3);
        within("close once its readers are released", closing).await;
        assert!(started.elapsed() < CLOSE_GRACE, "{:?}", started.elapsed());
        assert_eq!(producers.counts(), ProducerCounts::default(), "close returns once its readers have ended");
        assert_eq!(producers.lock().readers, 0, "its readers gave their places back");
    }

    /// Reader threads take places in the capacity searches are admitted by: with a total of two, a search and its one
    /// reader leave none, so the next search waits until the file that reader is on is done.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn reader_threads_take_the_places_waiting_searches_are_admitted_by() {
        let (_dir, root) = root();
        numbered(&root, 60);
        let producers = Arc::new(Producers::new(scheduler(2, NODE_QUEUE, CLOSE_GRACE)));
        let gate = Arc::new(Gate::default());
        let first = searched(&producers, &needle_request(&root, None), false, gated(gate.clone(), first_parallel(), as_is()), true);
        reached("the reader at its gate", || gate.came() == 1).await;
        assert_eq!(producers.readers_started.load(Ordering::SeqCst), 1);
        let (_other, other) = self::root();
        fs::write(other.join("a.txt").as_path(), "needle\n").unwrap();
        let (listing, open) = one_file(other.join("a.txt").as_path());
        let second = search_over(&producers, &needle_request(&other, None), listing, open);
        until(&producers, "the next search waits", |c| c.waiting == 1 && c.live == 1).await;
        gate.let_through(usize::MAX / 2);
        assert_eq!(drained(first).await.len(), 60);
        assert_eq!(drained(second).await.len(), 1, "admitted once the reader ended");
    }

    /// A search given up while its readers are stuck counts every stuck thread, its own and each reader's, and the
    /// count falls as each returns.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn every_stuck_thread_of_a_given_up_search_is_counted_until_it_returns() {
        let (_dir, root) = root();
        numbered(&root, 60);
        let producers = Arc::new(Producers::new(scheduler(4, NODE_QUEUE, Duration::ZERO)));
        let gate = Arc::new(Gate::default());
        let stream = searched(&producers, &needle_request(&root, None), false, gated(gate.clone(), first_parallel(), as_is()), true);
        reached("three readers at their gate", || gate.came() == 3).await;
        drop(stream);
        // A given-up thread's end changes no count the scheduler keeps: `settled` sees it ([`probe::changed`]).
        settled(&producers, "the search given up, its thread and three readers stalled", ProducerCounts { stalled: 4, ..Default::default() }).await;
        assert_eq!(producers.lock().readers, 0, "the given-up readers' places are free");
        gate.let_through(1);
        settled(&producers, "one reader returned", ProducerCounts { stalled: 3, ..Default::default() }).await;
        gate.let_through(2);
        settled(&producers, "every thread returned", ProducerCounts::default()).await;
    }

    /// A search that arrives while a running one holds every reader place is not queued behind it: the readers give
    /// their places back as each finishes its file, the newcomer starts and ends while the first still runs, on its
    /// stream's thread alone, and the first takes places again once none waits, delivering every file in order.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_search_arriving_while_another_holds_every_reader_place_starts_while_it_runs() {
        let (_dir, root) = root();
        numbered(&root, 200);
        let producers = Arc::new(Producers::new(scheduler(2, NODE_QUEUE, CLOSE_GRACE)));
        let gate = Arc::new(Gate::default());
        let hold_from = format!("f{:03}.txt", PARALLEL_AFTER + 4);
        let mut running = searched(&producers, &needle_request(&root, None), false, gated(gate.clone(), hold_from, as_is()), true);
        for i in 0..PARALLEL_AFTER + 4 {
            assert_eq!(within("an item", running.next()).await.unwrap().unwrap().text, format!("needle {i}"));
        }
        reached("the reader at its gate", || gate.came() == 1).await;
        assert_eq!(producers.readers_started.load(Ordering::SeqCst), 1, "total 2: the search and its one reader");
        let (_other, other) = self::root();
        fs::write(other.join("a.txt").as_path(), "needle\n").unwrap();
        let (listing, open) = one_file(other.join("a.txt").as_path());
        let arriving = search_over(&producers, &needle_request(&other, None), listing, open);
        until(&producers, "the arriving search waits", |c| c.waiting == 1 && c.live == 1).await;
        gate.let_through(1);
        let arrived = within("the arriving search's answer", drained(arriving)).await;
        assert_eq!(arrived.len(), 1);
        assert_eq!(arrived[0].as_ref().unwrap().text, "needle");
        until(&producers, "the arriving search's end, the first still running", |c| c.live == 1).await;
        gate.let_through(usize::MAX / 2);
        let rest: Vec<String> = drained(running).await.into_iter().map(|item| item.unwrap().text).collect();
        assert_eq!(rest, (PARALLEL_AFTER + 4..200).map(|i| format!("needle {i}")).collect::<Vec<_>>());
        assert!(producers.readers_started.load(Ordering::SeqCst) > 1, "a reader started again once none waited");
    }

    /// Opens the files from `from` on (by name) as a read that blocks until it is cancelled (as [`blocked_read`]'s),
    /// the others as they are.
    fn blocking_from(from: String, scratch: &Path) -> SharedOpener {
        #[cfg(windows)]
        {
            let _ = scratch;
            let writers = Mutex::new(Vec::new());
            Arc::new(move |path: &Path| {
                if path.file_name().unwrap().to_string_lossy().into_owned() < from {
                    return Ok(Box::new(File::open(path)?) as Box<dyn Read + Send>);
                }
                let (reader, writer) = io::pipe()?;
                writers.lock().unwrap().push(writer);
                Ok(Box::new(reader) as Box<dyn Read + Send>)
            })
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt as _;
            let fifo = scratch.join("fifo");
            let name = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
            // SAFETY: a NUL-terminated path.
            assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0, "{}", io::Error::last_os_error());
            Arc::new(
                move |path: &Path| {
                    if path.file_name().unwrap().to_string_lossy().into_owned() < from { open_to_search(path) } else { open_to_search(&fifo) }
                },
            )
        }
    }

    /// A search cut by its limit frees its slot while its stream is still held: the reads its readers have in flight
    /// are cancelled as soon as it has its answer.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_search_cut_by_its_limit_frees_its_slot_while_its_stream_is_held() {
        let (_dir, root) = root();
        numbered(&root, 60);
        let scratch = tempfile::tempdir().unwrap();
        let producers = Arc::new(Producers::new(scheduler(4, NODE_QUEUE, CLOSE_GRACE)));
        let request = SearchRequest { limit: Some(PARALLEL_AFTER + 1), ..needle_request(&root, None) };
        let blocking = blocking_from(format!("f{:03}.txt", PARALLEL_AFTER + 1), scratch.path());
        let mut stream = searched(&producers, &request, false, blocking, true);
        for i in 0..=PARALLEL_AFTER {
            assert_eq!(within("an item", stream.next()).await.unwrap().unwrap().text, format!("needle {i}"));
        }
        assert!(within("the answer's end", stream.next()).await.is_none());
        until(&producers, "the slot freed, the stream held", |c| c.live == 0).await;
        assert_eq!(producers.lock().readers, 0);
        assert_eq!(producers.readers_started.load(Ordering::SeqCst), 3);
        drop(stream);
    }

    /// What a parallel search holds ahead of a consumer that stops reading is what the search on one thread holds: its
    /// queue and the one item its next file waits to queue, the readers of the files after it waiting at their first
    /// match with nothing of it built.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_parallel_search_holds_its_queue_and_one_item_ahead_of_a_stopped_consumer() {
        // Lines of 80,208 bytes, each its whole preview ([`a_consumer_that_stops_reading_holds_the_producer_at_its_queue_bytes`]).
        let line = format!("needle {}\n", format!("e{}", "\u{301}".repeat(200)).repeat(200));
        let producers = Arc::new(Producers::new(scheduler(4, NODE_QUEUE, CLOSE_GRACE)));
        for parallel in [false, true] {
            let (_dir, root) = root();
            for i in 0..PARALLEL_AFTER {
                fs::write(root.join(format!("f{i:03}.txt")).as_path(), "x\n").unwrap();
            }
            for i in PARALLEL_AFTER..PARALLEL_AFTER + 16 {
                fs::write(root.join(format!("f{i:03}.txt")).as_path(), line.repeat(20)).unwrap();
            }
            let opens = Arc::new(Mutex::new(Opens::default()));
            let mut stream = searched(&producers, &needle_request(&root, None), false, parity_opener(opens.clone()), parallel);
            let first = within("the first match", stream.next()).await.unwrap().unwrap();
            let fits = QUEUE_BYTES / first.weight();
            let found = || probe::search(root.as_path()).found;
            reached("the queue full", || found() == fits as u64 + 1).await;
            if parallel {
                reached("readers at the files after the next", || opens.lock().unwrap().times.len() >= PARALLEL_AFTER + 3).await;
            }
            reached("the producer parked on a full queue", || pause::parked(root.as_path()) >= 1).await;
            assert_eq!(found(), fits as u64 + 1, "parallel {parallel}: the queue and one item, nothing more");
            stream.close().await;
        }
    }

    /// A consumer paused past the deadline gets from a parallel search what it gets from one thread: the queue, the
    /// rest of the chunk the next file's search was in, then `TimedOut` naming that file.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_consumer_paused_past_the_deadline_gets_what_one_thread_answers() {
        let big: String = (0..3000).map(|n| format!("needle {n:05} {}\n", "y".repeat(100))).collect();
        let producers = Arc::new(Producers::new(scheduler(4, NODE_QUEUE, CLOSE_GRACE)));
        let mut answers = Vec::new();
        for parallel in [false, true] {
            let (_dir, root) = root();
            for i in 0..PARALLEL_AFTER + 8 {
                let content = if i == PARALLEL_AFTER { big.as_str() } else { "x\n" };
                fs::write(root.join(format!("f{i:03}.txt")).as_path(), content).unwrap();
            }
            let stream = searched(&producers, &needle_request(&root, None), false, as_is(), parallel);
            reached("the queue full", || probe::search(root.as_path()).found >= QUEUE as u64).await;
            reached("the producer parked on a full queue", || pause::parked(root.as_path()) >= 1).await;
            pause::expire(root.as_path());
            answers.push(shown(&drained(stream).await));
        }
        assert_eq!(answers[1], answers[0]);
        let last = answers[0].last().unwrap();
        assert_eq!(*last, format!("TimedOut {:?}", Some(first_parallel())), "{} items", answers[0].len());
        assert!(answers[0].len() < 3001);
    }

    /// No reader thread starts for a tree that ends at [`PARALLEL_AFTER`] files, or for one with a mount point below
    /// its root, which stays on one thread; both answer as one thread does.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn no_reader_starts_for_a_tree_that_ends_at_the_threshold_or_stays_on_one_thread() {
        let producers = Arc::new(Producers::new(scheduler(4, NODE_QUEUE, CLOSE_GRACE)));
        let (_small, small) = root();
        numbered(&small, PARALLEL_AFTER);
        let request = needle_request(&small, None);
        let alone = drained(searched(&producers, &request, false, as_is(), false)).await;
        assert_eq!(alone.len(), PARALLEL_AFTER);
        assert_eq!(shown(&drained(searched(&producers, &request, false, as_is(), true)).await), shown(&alone));

        let (_mounted, mounted) = root();
        numbered(&mounted, PARALLEL_AFTER + 20);
        let request = needle_request(&mounted, None);
        let walked = text_listing(&request, Box::new(tree::RealDirs)).unwrap();
        let point = mounted.join("mnt").as_path().to_path_buf();
        locked(&walked.volumes).table = Box::new(move || Some(vec![(point.clone(), "mounted".to_owned())]));
        let parallel = drained(searched_in(&producers, &request, walked, false, as_is(), true)).await;
        let alone = drained(searched(&producers, &request, false, as_is(), false)).await;
        assert_eq!(shown(&parallel), shown(&alone));
        assert_eq!(alone.len(), PARALLEL_AFTER + 20);
        assert_eq!(producers.readers_started.load(Ordering::SeqCst), 0);
    }

    /// A one-way signal between a test and the threads it holds at a point.
    #[derive(Default)]
    struct Latch {
        open: Mutex<bool>,
        changed: Condvar,
    }

    impl Latch {
        fn open(&self) {
            *self.open.lock().unwrap() = true;
            self.changed.notify_all();
        }

        fn is_open(&self) -> bool {
            *self.open.lock().unwrap()
        }

        /// A product thread held until the test opens it: no watchdog of its own, the test's waits have one.
        fn hold(&self) {
            let mut open = self.open.lock().unwrap();
            while !*open {
                open = self.changed.wait(open).unwrap();
            }
        }

        /// The test waits for a point to be reached, at most 10 s.
        fn wait(&self, what: &str) {
            let open = self.open.lock().unwrap();
            let (open, _) = self.changed.wait_timeout_while(open, Duration::from_secs(10), |open| !*open).unwrap();
            assert!(*open, "{what} within 10 s");
        }
    }

    fn latch() -> Arc<Latch> {
        Arc::default()
    }

    /// Waits until `f` holds, at most 10 s, blocking the thread: for a test whose clock is paused.
    fn poll_until(what: &str, mut f: impl FnMut() -> bool) {
        let until = Instant::now() + Duration::from_secs(10);
        while !f() {
            assert!(Instant::now() < until, "{what} within 10 s");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// `walked` with its walk held as it lists `held`: the walker is in a listing call nothing cancels until `release`
    /// opens, `entered` opened once it is.
    fn walk_held_at(walked: Walked, held: String, entered: Arc<Latch>, release: Arc<Latch>) -> Walked {
        let Walked { mut listing, volumes } = walked;
        let listing: Listing = Box::new(std::iter::from_fn(move || {
            let next = listing.next();
            if let Some(Ok(Some(file))) = &next
                && file.file_name().is_some_and(|name| name == held.as_str())
            {
                entered.open();
                release.hold();
            }
            next
        }));
        Walked { listing, volumes }
    }

    /// The name of the file after `n` past [`first_parallel`].
    fn after_first(n: usize) -> String {
        format!("f{:03}.txt", PARALLEL_AFTER + n)
    }

    /// A reader that ends while [`Producers::give_up`] has taken its search's scheduler finds none and waits for the
    /// readers' notes `give_up` holds: it is marked a given-up thread with the rest, its place freed, and its mark goes
    /// when it exits; the scheduler then admits a search with its full capacity.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_reader_ending_while_its_search_is_given_up_is_counted_until_it_exits() {
        let (_dir, root) = root();
        numbered(&root, 60);
        let producers = Arc::new(Producers::new(scheduler(2, NODE_QUEUE, Duration::ZERO)));
        let gate = Arc::new(Gate::default());
        let (paused, resume, unowned) = (latch(), latch(), latch());
        {
            let (paused, resume) = (paused.clone(), resume.clone());
            pause::set(root.as_path(), pause::Point::GiveUpOwnerTaken, move |_| {
                paused.open();
                resume.hold();
            });
            let unowned = unowned.clone();
            pause::set(root.as_path(), pause::Point::ReaderEndUnowned, move |_| unowned.open());
        }
        let mut stream = searched(&producers, &needle_request(&root, None), false, gated(gate.clone(), first_parallel(), as_is()), true);
        for i in 0..PARALLEL_AFTER {
            assert_eq!(within("an item", stream.next()).await.unwrap().unwrap().text, format!("needle {i}"));
        }
        reached("the reader at its gate", || gate.came() == 1).await;
        drop(stream);
        paused.wait("give_up past its taking of the scheduler");
        gate.let_through(1);
        unowned.wait("the reader's end finding no scheduler");
        resume.open();
        settled(&producers, "the reader's mark gone with it, and its search's", ProducerCounts::default()).await;
        assert_eq!(producers.lock().readers, 0, "no place left counted for a thread that is gone");
        pause::clear(root.as_path());

        let (_other, other) = self::root();
        numbered(&other, 60);
        let before = producers.readers_started.load(Ordering::SeqCst);
        assert_eq!(drained(searched(&producers, &needle_request(&other, None), false, as_is(), true)).await.len(), 60);
        assert_eq!(producers.readers_started.load(Ordering::SeqCst) - before, 1, "total 2: the search and one reader");
    }

    /// A search, total 2, whose walk is held as it lists the file after its head file, whose sole reader gave its place
    /// to a newcomer held in its read, and whose scan is at its retry for a reader ([`yielded`]).
    struct Yielded {
        producers: Arc<Producers>,
        root: AbsPath,
        running: Box<dyn EventSource<Result<SearchMatch, FsError>>>,
        /// The newcomer's items, taken by a task of its own: a stream starts its producer only when it is polled.
        arriving: tokio::task::JoinHandle<Vec<Result<SearchMatch, FsError>>>,
        /// Releases the walk.
        walk: Arc<Latch>,
        /// Releases the newcomer's read.
        newcomer: Arc<Latch>,
        _dirs: (tempfile::TempDir, tempfile::TempDir),
    }

    async fn yielded() -> Yielded {
        let (dir, root) = root();
        numbered(&root, 100);
        let producers = Arc::new(Producers::new(scheduler(2, NODE_QUEUE, CLOSE_GRACE)));
        let (walking, walk, at_take, take, retry) = (latch(), latch(), latch(), latch(), latch());
        {
            let (at_take, take) = (at_take.clone(), take.clone());
            let first = AtomicBool::new(true);
            pause::set(root.as_path(), pause::Point::ReaderTake, move |_| {
                if first.swap(false, Ordering::SeqCst) {
                    at_take.open();
                    take.hold();
                }
            });
            let retry = retry.clone();
            pause::set(root.as_path(), pause::Point::Regrow, move |_| retry.open());
        }
        let request = needle_request(&root, None);
        let walked = walk_held_at(text_listing(&request, Box::new(tree::RealDirs)).unwrap(), after_first(1), walking.clone(), walk.clone());
        let mut running = searched_in(&producers, &request, walked, false, as_is(), true);
        for i in 0..PARALLEL_AFTER {
            assert_eq!(within("an item", running.next()).await.unwrap().unwrap().text, format!("needle {i}"));
        }
        walking.wait("the walk held as it lists the file after the head file");
        at_take.wait("the sole reader before its first file");

        let (other_dir, other) = self::root();
        fs::write(other.join("a.txt").as_path(), "needle\n").unwrap();
        let (reading, newcomer) = (latch(), latch());
        let open: Opener = {
            let (reading, newcomer) = (reading.clone(), newcomer.clone());
            Box::new(move |path| {
                reading.open();
                newcomer.hold();
                Ok(Box::new(File::open(path)?) as Box<dyn Read + Send>)
            })
        };
        let listing: Listing = Box::new(std::iter::once(Ok(Some(other.join("a.txt").as_path().to_path_buf()))));
        let arriving = tokio::spawn(drained(search_over(&producers, &needle_request(&other, None), listing, open)));
        until(&producers, "the newcomer waits for a slot", |c| c.waiting == 1).await;
        take.open();
        reading.wait("the newcomer admitted in the reader's place, held in its read");
        retry.wait("the scan at its retry for a reader");
        Yielded { producers, root, running, arriving, walk, newcomer, _dirs: (dir, other_dir) }
    }

    /// Once the newcomer that took the sole reader's place ends, the scan's retry takes the place again and the head
    /// file's result arrives while the walk is still held.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_search_whose_readers_yielded_takes_a_place_again_while_its_walk_is_held() {
        let Yielded { producers, root, mut running, arriving, walk, newcomer, _dirs } = yielded().await;
        newcomer.open();
        assert_eq!(arriving.await.unwrap().len(), 1);
        let head = within("the head file's result", running.next()).await.unwrap().unwrap();
        assert_eq!(head.text, format!("needle {PARALLEL_AFTER}"));
        assert!(!walk.is_open(), "the walk is still held");
        walk.open();
        let rest: Vec<String> = drained(running).await.into_iter().map(|item| item.unwrap().text).collect();
        assert_eq!(rest, (PARALLEL_AFTER + 1..100).map(|i| format!("needle {i}")).collect::<Vec<_>>());
        settled(&producers, "every thread ended", ProducerCounts::default()).await;
        pause::clear(root.as_path());
    }

    /// A deadline that passes while the head file has no reader and the walk and the newcomer are both held is
    /// answered: the timeout naming the head file, the search's last item.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_search_whose_readers_yielded_answers_its_deadline_with_everything_held() {
        let Yielded { producers, root, mut running, arriving, walk, newcomer, _dirs } = yielded().await;
        pause::expire(root.as_path());
        let answer = within("a terminal answer", running.next()).await.unwrap().unwrap_err();
        assert!(matches!(answer.kind, FsErrorKind::TimedOut), "{answer:?}");
        assert_eq!(answer.path.map(|path| path.as_path().to_path_buf()), Some(root.join(first_parallel()).as_path().to_path_buf()));
        assert!(within("the end after the timeout", running.next()).await.is_none());
        assert!(!walk.is_open() && !newcomer.is_open(), "answered with both still held");
        newcomer.open();
        walk.open();
        assert_eq!(arriving.await.unwrap().len(), 1);
        settled(&producers, "every thread ended", ProducerCounts::default()).await;
        pause::clear(root.as_path());
    }

    /// A stop that ends the scan's wait for its handoff after the stream's thread took it, before its answer: the scan
    /// ends the window; the stream's thread, answering, finds it over, walks nothing, and the slot comes back as the
    /// threads end, with no give-up (the grace is ten seconds).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_handoff_stopped_before_its_answer_ends_the_walk_without_a_give_up() {
        let (_dir, root) = root();
        numbered(&root, 60);
        let producers = Arc::new(Producers::new(scheduler(2, NODE_QUEUE, Duration::from_secs(10))));
        let (asked, answer, failed, scan, walking) = (latch(), latch(), latch(), latch(), latch());
        {
            let (asked, answer) = (asked.clone(), answer.clone());
            pause::set(root.as_path(), pause::Point::ServeParallel, move |_| {
                asked.open();
                answer.hold();
            });
            let (failed, scan) = (failed.clone(), scan.clone());
            pause::set(root.as_path(), pause::Point::StartAskFailed, move |_| {
                failed.open();
                scan.hold();
            });
            let walking = walking.clone();
            pause::set(root.as_path(), pause::Point::Walk, move |_| walking.open());
        }
        let mut stream = searched(&producers, &needle_request(&root, None), false, as_is(), true);
        for i in 0..PARALLEL_AFTER {
            assert_eq!(within("an item", stream.next()).await.unwrap().unwrap().text, format!("needle {i}"));
        }
        asked.wait("the stream's thread holding the handoff");
        drop(stream);
        failed.wait("the scan ending the window of its unanswered handoff");
        answer.open();
        walking.wait("the stream's thread walking into the ended window");
        scan.open();
        settled(&producers, "the slot back with no give-up", ProducerCounts::default()).await;
        assert_eq!(producers.lock().readers, 0);
        assert_eq!(producers.readers_started.load(Ordering::SeqCst), 0, "no reader started for a handoff not answered");
        pause::clear(root.as_path());
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn a_timeout_before_the_window_is_published_frees_the_slot_with_the_walk_held() {
        let (_dir, root) = root();
        numbered(&root, 60);
        let producers = Arc::new(Producers::new(scheduler(2, NODE_QUEUE, Duration::ZERO)));
        let (handed, publish, walking, walk) = (latch(), latch(), latch(), latch());
        {
            let (handed, publish) = (handed.clone(), publish.clone());
            pause::set(root.as_path(), pause::Point::StartHanded, move |_| {
                handed.open();
                publish.hold();
            });
        }
        let request = needle_request(&root, Some(Instant::now() + Duration::from_secs(3600)));
        let walked = walk_held_at(text_listing(&request, Box::new(tree::RealDirs)).unwrap(), after_first(1), walking.clone(), walk.clone());
        let mut stream = searched_in(&producers, &request, walked, false, as_is(), true);
        handed.wait("the handoff answered, the window not published");
        walking.wait("the walk in its listing call");
        for i in 0..PARALLEL_AFTER {
            assert_eq!(stream.next().await.unwrap().unwrap().text, format!("needle {i}"));
        }
        let timeout = stream.next().await.unwrap().unwrap_err();
        assert!(matches!(timeout.kind, FsErrorKind::TimedOut), "{timeout:?}");
        poll_until("the slot free with the walk still held", || {
            let counts = producers.counts();
            counts.live == 0 && counts.abandoned == 0 && counts.stalled > 0
        });
        assert!(!walk.is_open() && !publish.is_open());
        publish.open();
        walk.open();
        poll_until("the stalled count back to zero", || producers.counts() == ProducerCounts::default());
        drop(stream);
        pause::clear(root.as_path());
    }

    /// A file whose first read is held until `release` opens, `reading` opened once it is.
    struct HeldRead {
        file: File,
        reading: Arc<Latch>,
        release: Arc<Latch>,
        first: bool,
    }

    impl Read for HeldRead {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if std::mem::take(&mut self.first) {
                self.reading.open();
                self.release.hold();
            }
            self.file.read(buf)
        }
    }

    /// The head file given its turn on time, its first read held across the deadline, returning its matching line: a
    /// parallel search delivers exactly what one thread does, ending in the timeout naming the file.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_first_read_held_across_the_deadline_answers_as_one_thread_does() {
        let producers = Arc::new(Producers::new(scheduler(4, NODE_QUEUE, CLOSE_GRACE)));
        let mut answers = Vec::new();
        for parallel in [false, true] {
            let (_dir, root) = root();
            numbered(&root, 60);
            let (reading, release, granted) = (latch(), latch(), latch());
            if parallel {
                let (granted, head) = (granted.clone(), root.join(first_parallel()).as_path().to_path_buf());
                pause::set(root.as_path(), pause::Point::Granted, move |path| {
                    if path == head {
                        granted.open();
                    }
                });
            } else {
                granted.open();
            }
            let open: SharedOpener = {
                let (reading, release, held) = (reading.clone(), release.clone(), first_parallel());
                Arc::new(move |path: &Path| {
                    let file = File::open(path)?;
                    Ok(if path.file_name().is_some_and(|name| name == held.as_str()) {
                        Box::new(HeldRead { file, reading: reading.clone(), release: release.clone(), first: true }) as Box<dyn Read + Send>
                    } else {
                        Box::new(file)
                    })
                })
            };
            let stream = searched(&producers, &needle_request(&root, None), false, open, parallel);
            reading.wait("the head file's first read under way");
            granted.wait("the head file's turn given");
            pause::expire(root.as_path());
            release.open();
            answers.push(shown(&drained(stream).await));
            pause::clear(root.as_path());
        }
        assert_eq!(answers[1], answers[0]);
        // What one thread answers is the measure, whichever it is: the searcher fills its buffer before it reports a
        // line, so a file of one short line is read again, past the deadline, before the line is delivered.
        assert_eq!(answers[0].last(), Some(&format!("TimedOut {:?}", Some(first_parallel()))), "{} items", answers[0].len());
    }

    /// A file whose second read fails, opening `errored` as it does.
    struct TornSignal {
        file: File,
        read: bool,
        errored: Arc<Latch>,
    }

    impl Read for TornSignal {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if std::mem::replace(&mut self.read, true) {
                self.errored.open();
                return Err(io::Error::other("torn"));
            }
            self.file.read(buf)
        }
    }

    /// A file read ahead that ended with a read error, whose turn comes after the deadline passed (between the scan's
    /// check before the entry and the turn), is answered only with the timeout naming it: on one thread its first
    /// read's check would have answered it so.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_file_failed_ahead_whose_turn_comes_late_answers_only_its_timeout() {
        let (_dir, root) = root();
        numbered(&root, 60);
        let torn = after_first(2);
        fs::write(root.join(&torn).as_path(), "x\n").unwrap();
        let producers = Arc::new(Producers::new(scheduler(4, NODE_QUEUE, CLOSE_GRACE)));
        let errored = latch();
        let open: SharedOpener = {
            let (errored, torn) = (errored.clone(), torn.clone());
            Arc::new(move |path: &Path| {
                let file = File::open(path)?;
                Ok(if path.file_name().is_some_and(|name| name == torn.as_str()) {
                    Box::new(TornSignal { file, read: false, errored: errored.clone() }) as Box<dyn Read + Send>
                } else {
                    Box::new(file)
                })
            })
        };
        {
            let (scope, head) = (root.as_path().to_path_buf(), root.join(&torn).as_path().to_path_buf());
            pause::set(root.as_path(), pause::Point::DeliverEntry, move |path| {
                if path == head {
                    errored.hold();
                    pause::expire(&scope);
                }
            });
        }
        let items = drained(searched(&producers, &needle_request(&root, None), false, open, true)).await;
        pause::clear(root.as_path());
        let mut expected: Vec<String> = (0..PARALLEL_AFTER + 2).map(|i| format!("f{i:03}.txt 1 1 1 {:?}", format!("needle {i}"))).collect();
        expected.push(format!("TimedOut {:?}", Some(torn)));
        assert_eq!(shown(&items), expected);
    }

    /// Waits until `f` holds, at most 10 s.
    async fn eventually(mut f: impl FnMut() -> bool) -> bool {
        let until = Instant::now() + Duration::from_secs(10);
        while Instant::now() < until {
            if f() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        f()
    }
    /// The memory a search holds ahead of its consumer is its queue: at most [`QUEUE_BYTES`] (1,048,576) bytes of
    /// matches' text and paths, or one match when one is larger, however long its line: a long line's preview is kept
    /// whole. A consumer that stops reading without dropping the stream holds the producer there.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_consumer_that_stops_reading_holds_the_producer_at_its_queue_bytes() {
        let (_dir, root) = root();
        // 300 matching lines of 80,208 bytes each: 207 grapheme clusters (200 of a letter and 200 combining marks), so
        // the whole line is its preview.
        let line = format!("needle {}\n", format!("e{}", "\u{301}".repeat(200)).repeat(200));
        std::fs::write(root.join("a.txt").as_path(), line.repeat(300)).unwrap();
        let producers = Arc::new(Producers::new(scheduler(16, NODE_QUEUE, Duration::from_secs(30))));
        let mut stream = searched(&producers, &needle_request(&root, None), false, as_is(), true);
        let first = stream.next().await.unwrap().unwrap();
        assert_eq!(first.text, format!("{}{LONG_LINE_MARK}", &line[..line.len() - 1]), "the preview is not cut short");
        let fits = QUEUE_BYTES / first.weight();
        let found = || probe::search(root.as_path()).found;
        assert!(eventually(|| found() == fits as u64 + 1).await, "found {}", found());
        assert!(eventually(|| pause::parked(root.as_path()) >= 1).await, "producer did not park on full queue");
        assert_eq!(found(), fits as u64 + 1, "the producer waits while the queue's bytes are taken");
        let mut queued_bytes = 0;
        for _ in 0..fits {
            let item = stream.next().await.unwrap().unwrap();
            assert_eq!(item.text, first.text);
            queued_bytes += item.weight();
        }
        assert!(queued_bytes <= QUEUE_BYTES, "{queued_bytes}");
        within("close stops the parked producer", stream.close()).await;
        assert_eq!(producers.counts(), ProducerCounts::default(), "close returns once the producer has ended, not given up");
        assert_eq!(probe::search(root.as_path()).live, 0, "close returns once the producer has ended");

        // A preview larger than the whole queue's bytes (1,200,008 bytes in 8 clusters) is queued whole, alone.
        let (_other, root) = self::root();
        let line = format!("needle {}", format!("e{}", "\u{301}".repeat(600_000)));
        assert!(line.len() > QUEUE_BYTES);
        std::fs::write(root.join("b.txt").as_path(), format!("{line}\n{line}\n")).unwrap();
        let mut stream = searched(&producers, &needle_request(&root, None), false, as_is(), true);
        for _ in 0..2 {
            let item = within("a match larger than the queue", stream.next()).await.unwrap().unwrap();
            assert_eq!(item.text, format!("{line}{LONG_LINE_MARK}"));
        }
        assert!(within("the search's end", stream.next()).await.is_none());
        within("close returns once the producer has ended", stream.close()).await;
        assert_eq!(producers.counts(), ProducerCounts::default());
    }
    /// A file of 1 GiB with no match is read in checked chunks: a stop or a deadline that arrives mid-file ends the
    /// search at the next chunk.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stop_or_a_deadline_mid_file_ends_the_search_of_a_huge_file() {
        let (_dir, root) = root();
        let producers = Arc::new(Producers::new(scheduler(16, NODE_QUEUE, Duration::from_secs(30))));
        // Pause mid-file so the stop is armed before the in-flight read returns, making the chunk bound exact.
        struct Paused {
            inner: Box<dyn Read + Send>,
            read: Arc<AtomicU64>,
            reached: Option<oneshot::Sender<()>>,
            release: std::sync::mpsc::Receiver<()>,
        }
        impl Read for Paused {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.read.load(Ordering::SeqCst) >= 16 << 20
                    && let Some(reached) = self.reached.take()
                {
                    let _ = reached.send(());
                    let _ = self.release.recv();
                }
                self.inner.read(buf)
            }
        }
        let (listing, open, read) = one_gib_file(&root);
        let (reached_tx, reached_rx) = oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let paused_read = read.clone();
        let paused_state = Mutex::new(Some((reached_tx, release_rx)));
        let open: Opener = Box::new(move |path| {
            let (reached, release) = paused_state.lock().unwrap().take().expect("one open");
            Ok(Box::new(Paused { inner: open(path)?, read: paused_read.clone(), reached: Some(reached), release }) as Box<dyn Read + Send>)
        });
        let mut stream = search_over(&producers, &needle_request(&root, None), listing, open);
        within("16 MiB read", reached_rx).await.unwrap();
        let before_close = read.load(Ordering::SeqCst);
        {
            let close = stream.close();
            let mut close = std::pin::pin!(close);
            let polled = close.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop()));
            assert!(polled.is_pending(), "close waits for the in-flight read");
            drop(release_tx);
            within("the stop ends the producer", close).await;
        }
        assert_eq!(producers.counts(), ProducerCounts::default(), "the stop is seen at the next read, not given up");
        let at_close = read.load(Ordering::SeqCst);
        assert!(at_close <= before_close + READ_CHUNK as u64, "read {} bytes past stop", at_close - before_close);
        assert_eq!(probe::search(root.as_path()).live, 0);
        assert_eq!(read.load(Ordering::SeqCst), at_close, "nothing is read after close returns");
        assert!(at_close < GIB);

        // The file's first read returns once the deadline has passed, so the deadline arrives mid-file however slowly the
        // search started.
        struct Held(Box<dyn Read + Send>, Instant);
        impl Read for Held {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                std::thread::sleep(self.1.saturating_duration_since(Instant::now()));
                self.0.read(buf)
            }
        }
        let (listing, open, read) = one_gib_file(&root);
        let deadline = Instant::now() + Duration::from_secs(2);
        let open: Opener = Box::new(move |path| Ok(Box::new(Held(open(path)?, deadline)) as Box<dyn Read + Send>));
        let mut stream = search_over(&producers, &needle_request(&root, Some(deadline)), listing, open);
        let err = stream.next().await.unwrap().unwrap_err();
        assert!(matches!(err.kind, FsErrorKind::TimedOut), "{err:?}");
        assert_eq!(err.path.map(|p| p.as_path().to_path_buf()), Some(root.join("big.txt").as_path().to_path_buf()), "the cut file is named");
        assert!(stream.next().await.is_none());
        within("close after deadline", stream.close()).await;
        assert_eq!(producers.counts(), ProducerCounts::default());
        assert!(read.load(Ordering::SeqCst) < GIB);
        assert_eq!(probe::search(root.as_path()).live, 0);

        // Dropping the stream stops the producer without waiting for it: it ends at its next read.
        let (listing, open, read) = one_gib_file(&root);
        let stream = search_over(&producers, &needle_request(&root, None), listing, open);
        assert!(eventually(|| read.load(Ordering::SeqCst) >= 16 << 20).await);
        drop(stream);
        until(&producers, "the dropped stream's producer ends at its next read", |c| c == ProducerCounts::default()).await;
        assert_eq!(probe::search(root.as_path()).live, 0);
        assert!(read.load(Ordering::SeqCst) < GIB);
    }
    /// A deadline the stream's timer observes after a file's search saw it, before `settle` has queued the
    /// path-bearing timeout, still reports the cut file instead of overtaking it with a pathless timeout.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_mid_file_deadline_is_not_overtaken_by_the_stream_timer_before_settle() {
        let (_dir, root) = root();
        let producers = Arc::new(Producers::new(scheduler(16, NODE_QUEUE, Duration::from_secs(30))));
        struct Gated {
            inner: Box<dyn Read + Send>,
            reached: Option<Arc<Latch>>,
            release: Arc<Latch>,
        }
        impl Read for Gated {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if let Some(reached) = self.reached.take() {
                    reached.open();
                    self.release.hold();
                }
                self.inner.read(buf)
            }
        }
        let (reached, release, settling, resume) = (latch(), latch(), latch(), latch());
        {
            let (settling, resume) = (settling.clone(), resume.clone());
            pause::set(root.as_path(), pause::Point::BeforeSettle, move |_| {
                settling.open();
                resume.hold();
            });
        }
        let (listing, open, _read) = one_gib_file(&root);
        let state = Mutex::new(Some((reached.clone(), release.clone())));
        let open: Opener = Box::new(move |path| {
            let (reached, release) = state.lock().unwrap().take().expect("one open");
            Ok(Box::new(Gated { inner: open(path)?, reached: Some(reached), release }) as Box<dyn Read + Send>)
        });
        let mut stream = search_over(&producers, &needle_request(&root, Some(Instant::now() + Duration::from_secs(3600))), listing, open);
        reached.wait("inside the file's first read");
        pause::expire(root.as_path());
        release.open();
        settling.wait("before settle queues the mid-file timeout");
        pause::expire_stream(root.as_path());
        let err = {
            let next = stream.next();
            let mut next = std::pin::pin!(next);
            match next.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop())) {
                std::task::Poll::Ready(item) => {
                    resume.open();
                    item.unwrap().unwrap_err()
                }
                std::task::Poll::Pending => {
                    resume.open();
                    within("the mid-file timeout", next).await.unwrap().unwrap_err()
                }
            }
        };
        assert!(matches!(err.kind, FsErrorKind::TimedOut), "{err:?}");
        assert_eq!(err.path.map(|p| p.as_path().to_path_buf()), Some(root.join("big.txt").as_path().to_path_buf()), "the cut file is named");
        assert!(within("end after mid-file timeout", stream.next()).await.is_none());
        within("close after mid-file timeout", stream.close()).await;
        assert_eq!(producers.counts(), ProducerCounts::default());
        assert_eq!(probe::search(root.as_path()).live, 0);
        pause::clear(root.as_path());
    }
    /// Waits until `test` holds of `producers`' counts, at most 10 s.
    async fn until(producers: &Producers, what: &str, test: impl Fn(ProducerCounts) -> bool) {
        let wait = async {
            loop {
                let changed = producers.changed.notified();
                let mut changed = std::pin::pin!(changed);
                changed.as_mut().enable();
                if test(producers.counts()) {
                    return;
                }
                changed.await;
            }
        };
        if tokio::time::timeout(Duration::from_secs(10), wait).await.is_err() {
            panic!("{what} within 10 s: {:?}", producers.counts());
        }
    }
    /// `wait`'s outcome, at most 10 s.
    async fn within<T>(what: &str, wait: impl Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(10), wait).await.unwrap_or_else(|_| panic!("{what} within 10 s"))
    }
    /// Node's scheduler with `total` searches at once and no interactive reserve, `queue` waiting places, its other
    /// defaults (the bulk limit 2 within `total`, the priority reserve of `queue`, the AIMD target and step), and a
    /// cancel grace of `grace`.
    fn scheduler(total: usize, queue: usize, grace: Duration) -> SchedulerConfig {
        SchedulerConfig {
            total,
            per_stream: total,
            interactive_reserve: 0,
            bulk: 2.min(total),
            queue,
            priority_reserve: if queue <= 1 { 0 } else { queue.div_ceil(8).clamp(1, 64).min(queue - 1) },
            aimd_target: Duration::from_millis(250),
            aimd_increase_every: 8,
            grace,
            local: MAX_LOCAL_PRODUCERS,
            stuck_per_volume: MAX_STUCK_PER_VOLUME,
            stuck_total: MAX_STUCK_TOTAL,
        }
    }
    /// A directory read that never returns: the deadline answers at once, and `close` waits its grace, then gives the
    /// thread up: its slot is free, and it is counted as stalled until its read returns.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_directory_read_that_never_returns_is_given_up_after_the_grace() {
        let (_dir, root) = root();
        let producers = Arc::new(Producers::new(scheduler(16, NODE_QUEUE, CLOSE_GRACE)));
        let (listing, release, in_read) = hung_listing();
        let mut stream = search_over(&producers, &needle_request(&root, Some(Instant::now() + Duration::from_secs(3600))), listing, no_files());
        // A producer the deadline finds not yet started never starts, and `close` has nothing to wait for: the deadline
        // passes only once the producer is in its read.
        let _ = within("the producer in its read", in_read).await;
        pause::expire_stream(root.as_path());
        let err = within("the deadline does not wait for the walk", stream.next()).await.unwrap().unwrap_err();
        assert!(matches!(err.kind, FsErrorKind::TimedOut) && err.path.is_none(), "{err:?}");
        let closing = Instant::now();
        within("close gives up after the grace", stream.close()).await;
        assert!(closing.elapsed() >= CLOSE_GRACE, "{:?}", closing.elapsed());
        assert_eq!(producers.counts(), ProducerCounts { stalled: 1, ..Default::default() }, "given up, still in its read, no slot");
        drop(release);
        settled(&producers, "the given-up thread ends once its read returns", ProducerCounts::default()).await;
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_producer_its_stream_lets_go_of_is_counted_until_it_ends_or_is_given_up() {
        let (_dir, root) = root();
        let producers = Arc::new(Producers::new(scheduler(16, NODE_QUEUE, CLOSE_GRACE)));
        let mut released = Vec::new();
        let mut search = async || {
            let (listing, release, in_read) = hung_listing();
            released.push(release);
            let stream = search_over(&producers, &needle_request(&root, None), listing, no_files());
            let _ = within("the producer in its read", in_read).await;
            stream
        };
        let mut closed = search().await;
        closed.close().await;
        assert_eq!(producers.counts(), ProducerCounts { stalled: 1, ..Default::default() }, "a close that waited out its grace");
        let mut cut = search().await;
        {
            let close = cut.close();
            let mut close = std::pin::pin!(close);
            let polled = close.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop()));
            assert!(polled.is_pending(), "the close waits for its producer");
        }
        assert_eq!(producers.counts(), ProducerCounts { live: 1, abandoned: 1, waiting: 0, stalled: 1 }, "a close its caller dropped");
        drop(search().await);
        assert_eq!(producers.counts(), ProducerCounts { live: 2, abandoned: 2, waiting: 0, stalled: 1 }, "a dropped stream");
        until(&producers, "the canceller gives both up after the grace", |c| c == ProducerCounts { stalled: 3, ..Default::default() }).await;
        drop(released);
        settled(&producers, "every producer ends once its read returns", ProducerCounts::default()).await;
        drop((closed, cut));
    }
    /// Waits until `producers`' counts are `want`, at most 10 s, woken at each change of the counts and at each end a
    /// test can see ([`probe::changed`]): a given-up producer's end changes no count the scheduler keeps and is reported
    /// to no one, so it is seen there.
    async fn settled(producers: &Producers, what: &str, want: ProducerCounts) {
        let wait = async {
            loop {
                let ended = probe::changed().notified();
                let mut ended = std::pin::pin!(ended);
                ended.as_mut().enable();
                let changed = producers.changed.notified();
                let mut changed = std::pin::pin!(changed);
                changed.as_mut().enable();
                if producers.counts() == want {
                    return;
                }
                tokio::select! {
                    () = ended => {}
                    () = changed => {}
                }
            }
        };
        if tokio::time::timeout(Duration::from_secs(10), wait).await.is_err() {
            panic!("{what} within 10 s: {:?}", producers.counts());
        }
    }
    /// Waits until the searches of `root` whose scan is alive are `live`, at most 10 s.
    async fn until_live(root: &AbsPath, live: u64) {
        let wait = async {
            loop {
                let changed = probe::changed().notified();
                let mut changed = std::pin::pin!(changed);
                changed.as_mut().enable();
                if probe::search(root.as_path()).live == live {
                    return;
                }
                changed.await;
            }
        };
        within("the scans' end", wait).await;
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ten_thousand_reads_that_ignore_the_cancel_hold_eight_threads_and_spare_other_volumes() {
        let (_dir, root) = root();
        let file = root.join("a.txt").as_path().to_path_buf();
        std::fs::write(&file, "needle\n").unwrap();
        let producers = Arc::new(Producers::new(scheduler(1, NODE_QUEUE, Duration::ZERO)));
        let mut held = Vec::new();
        let mut refusals = 0;
        for n in 0..10_000 {
            let (listing, release, in_read, gone) = hung_listing_gone();
            let mut stream = search_over(&producers, &needle_request(&root, None), listing, no_files());
            if n < MAX_STUCK_PER_VOLUME {
                let _ = within("a stuck search in its read", in_read).await;
                stream.close().await;
                held.push((release, gone));
            } else {
                let refusal = within("a refusal", stream.next()).await;
                let stalled = FsErrorKind::CancelStalled { search: CONTENT.to_owned(), grace_ms: 0 };
                assert!(matches!(&refusal, Some(Err(FsError { kind, path: None, .. })) if *kind == stalled), "{refusal:?}");
                assert!(within("the refused stream's end", stream.next()).await.is_none());
                refusals += 1;
            }
            assert!(producers.counts().stalled <= MAX_STUCK_PER_VOLUME);
        }
        assert_eq!(refusals, 10_000 - MAX_STUCK_PER_VOLUME);
        assert_eq!(producers.counts(), ProducerCounts { stalled: MAX_STUCK_PER_VOLUME, ..Default::default() });
        until_live(&root, 0).await;
        // Another volume answers.
        let (listing, open) = one_file(&file);
        let mut other = search_over(&producers, &needle_request(&other_volume(), None), listing, open);
        let hit = within("the other volume's match", other.next()).await.unwrap().unwrap();
        assert_eq!((hit.path.as_path(), hit.line), (file.as_path(), 1));
        assert!(within("the other volume's end", other.next()).await.is_none());
        other.close().await;
        // A late return.
        let before = producers.counts();
        let changed = producers.changed.notified();
        let mut changed = std::pin::pin!(changed);
        changed.as_mut().enable();
        let (release, gone) = held.pop().unwrap();
        drop(release);
        let _ = within("the released thread's end", gone).await;
        // Its volume's mark went with it, and no count the scheduler keeps moved.
        settled(&producers, "the released thread's mark", ProducerCounts { stalled: MAX_STUCK_PER_VOLUME - 1, ..before }).await;
        let polled = changed.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop()));
        assert!(polled.is_pending(), "a given-up thread's end notifies the scheduler's waiters of nothing");
        let (listing, open) = one_file(&file);
        let mut again = search_over(&producers, &needle_request(&root, None), listing, open);
        assert!(within("the volume's search again", again.next()).await.unwrap().is_ok());
        again.close().await;
        drop(held);
        settled(&producers, "every given-up thread's end", ProducerCounts::default()).await;
    }
    /// A walk whose first step never returns until the sender is dropped, counted in `reads`; the receiver ends once the
    /// producer is in that step.
    fn stuck_listing(reads: &Arc<StuckReads>) -> (Listing, std::sync::mpsc::Sender<()>, oneshot::Receiver<()>) {
        struct Stuck {
            reads: Arc<StuckReads>,
            hung: Mutex<(std::sync::mpsc::Receiver<()>, Option<oneshot::Sender<()>>)>,
        }
        impl Iterator for Stuck {
            type Item = Result<Option<PathBuf>, FsError>;
            fn next(&mut self) -> Option<Self::Item> {
                let hung = self.hung.get_mut().unwrap();
                self.reads.in_read.fetch_add(1, Ordering::SeqCst);
                if let Some(entered) = hung.1.take() {
                    let _ = entered.send(());
                }
                let _ = hung.0.recv();
                self.reads.in_read.fetch_sub(1, Ordering::SeqCst);
                None
            }
        }
        impl Drop for Stuck {
            fn drop(&mut self) {
                if std::thread::current().name() == Some("mixdog-fs-stream") {
                    self.reads.started.fetch_add(1, Ordering::SeqCst);
                }
            }
        }
        let (release, hung) = std::sync::mpsc::channel::<()>();
        let (entered, in_read) = oneshot::channel::<()>();
        (Box::new(Stuck { reads: reads.clone(), hung: Mutex::new((hung, Some(entered))) }), release, in_read)
    }
    /// Answers each of `streams` as a caller with a deadline does: its first item, or, once its producer is stuck in its
    /// read, nothing; then closes it (a stuck one is given up after the grace). How many were refused with Node's stalled
    /// answer, the others having been stuck.
    async fn answer_or_give_up(streams: Vec<(Box<dyn EventSource<Result<SearchMatch, FsError>>>, oneshot::Receiver<()>)>) -> usize {
        let mut searches = tokio::task::JoinSet::new();
        for (mut stream, mut in_read) in streams {
            searches.spawn(async move {
                // A producer refused before its read drops the listing, and with it the read's signal, unsent.
                let first = tokio::select! {
                    item = stream.next() => Some(item),
                    entered = &mut in_read => match entered {
                        Ok(()) => None,
                        Err(_) => Some(stream.next().await),
                    },
                };
                stream.close().await;
                match first {
                    None => false,
                    Some(Some(Err(FsError { kind: FsErrorKind::CancelStalled { .. }, path: None, .. }))) => true,
                    other => panic!("{other:?}"),
                }
            });
        }
        let all = async {
            let mut refused = 0;
            while let Some(answered) = searches.join_next().await {
                refused += usize::from(answered.unwrap());
            }
            refused
        };
        tokio::time::timeout(Duration::from_secs(60), all).await.expect("every search answered or given up within 60 s")
    }
    /// The given-up threads once only those in their reads are counted. A search answered with its volume's refusal is
    /// closed while its threads still end, so it is given up and counted until they are gone; one given up as it was
    /// admitted reaches its read a moment after it is counted.
    async fn stranded_in_their_reads(producers: &Producers, reads: &StuckReads) -> usize {
        let settled = || producers.counts() == ProducerCounts { stalled: reads.in_read.load(Ordering::SeqCst), ..Default::default() };
        assert!(eventually(settled).await, "each given-up thread is in its read: {} in read, {:?}", reads.in_read.load(Ordering::SeqCst), producers.counts());
        producers.counts().stalled
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn ten_thousand_searches_queued_on_a_volume_whose_reads_never_return_strand_at_most_the_stated_bound() {
        const SEARCHES: usize = 10_000;
        const AT_ONCE: usize = 2;
        let (_dir, root) = root();
        let config = scheduler(AT_ONCE, SEARCHES, Duration::from_millis(10));
        let producers = Arc::new(Producers::new(config));
        let reads = Arc::new(StuckReads::default());
        let mut releases = Vec::new();
        let streams: Vec<_> = (0..SEARCHES)
            .map(|_| {
                let (listing, release, in_read) = stuck_listing(&reads);
                releases.push(release);
                (search_over(&producers, &needle_request(&root, None), listing, no_files()), in_read)
            })
            .collect();
        assert_eq!(producers.counts(), ProducerCounts { live: AT_ONCE, waiting: SEARCHES - AT_ONCE, ..Default::default() }, "all queued");
        let refused = answer_or_give_up(streams).await;
        let stranded = stranded_in_their_reads(&producers, &reads).await;
        assert!((MAX_STUCK_PER_VOLUME..=MAX_STUCK_PER_VOLUME - 1 + AT_ONCE).contains(&stranded), "{stranded} stranded");
        assert!(stranded <= config.max_stranded_per_volume());
        assert_eq!(refused, SEARCHES - stranded);
        drop(releases);
        settled(&producers, "every stranded thread ends once its read returns", ProducerCounts::default()).await;
        assert!(eventually(|| reads.started.load(Ordering::SeqCst) >= stranded).await);
        let started = reads.started.load(Ordering::SeqCst);
        assert!(started - stranded <= AT_ONCE, "{started} started: a refused search starts no thread unless admitted before the bound");
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn nine_running_searches_that_stall_at_once_strand_at_most_the_stated_bound() {
        const AT_ONCE: usize = 9;
        const QUEUED: usize = 1_000;
        let (_dir, root) = root();
        let config = scheduler(AT_ONCE, NODE_QUEUE, Duration::ZERO);
        let producers = Arc::new(Producers::new(config));
        let reads = Arc::new(StuckReads::default());
        let mut releases = Vec::new();
        let mut search = || {
            let (listing, release, in_read) = stuck_listing(&reads);
            releases.push(release);
            (search_over(&producers, &needle_request(&root, None), listing, no_files()), in_read)
        };
        let mut running = Vec::new();
        for _ in 0..AT_ONCE {
            let (stream, in_read) = search();
            within("a running search in its read", in_read).await.unwrap();
            running.push(stream);
        }
        let queued: Vec<_> = (0..QUEUED).map(|_| search()).collect();
        assert_eq!(producers.counts(), ProducerCounts { live: AT_ONCE, waiting: QUEUED, ..Default::default() });
        // Their callers let go of all nine at once; the canceller gives them up together.
        drop(running);
        let refused = answer_or_give_up(queued).await;
        until(&producers, "the nine given up", |c| c.live == 0).await;
        let stranded = stranded_in_their_reads(&producers, &reads).await;
        assert!((AT_ONCE..=MAX_STUCK_PER_VOLUME - 1 + AT_ONCE).contains(&stranded), "{stranded} stranded");
        assert!(stranded <= config.max_stranded_per_volume());
        assert_eq!(refused, QUEUED - (stranded - AT_ONCE));
        let (listing, release, _) = stuck_listing(&reads);
        let mut after = search_over(&producers, &needle_request(&root, None), listing, no_files());
        assert!(matches!(within("a search made after", after.next()).await, Some(Err(FsError { kind: FsErrorKind::CancelStalled { .. }, .. }))));
        drop((after, release, releases));
        settled(&producers, "every stranded thread ends once its read returns", ProducerCounts::default()).await;
        assert!(eventually(|| reads.started.load(Ordering::SeqCst) >= stranded).await);
        let started = reads.started.load(Ordering::SeqCst);
        assert!(started - stranded <= AT_ONCE, "{started} started: a refused search starts no thread unless admitted before the bound");
    }
    impl Produce<SearchMatch> for OnVolume {
        fn run(self: Box<Self>, out: Out<SearchMatch>, hold: Hold) {
            if let Err(Some(refusal)) = hold.ticket.read_on(self.volume) {
                out.send(Err(FsError::new(refusal, None)));
                return;
            }
            if let Some((release, entered)) = self.held {
                let _ = entered.send(());
                let _ = release.recv();
            }
        }
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn three_stalled_volumes_reach_the_process_wide_bound_and_refuse_every_volume() {
        let (_dir, root) = root();
        let config = scheduler(16, NODE_QUEUE, Duration::ZERO);
        let producers = Arc::new(Producers::new(config));
        let make = |volume: &'static str, held| {
            let origin = Origin::new(Some(SearchClass::Interactive), root.as_path(), CONTENT);
            streamed(&producers, Box::new(OnVolume { volume, held }), Deadline::default(), origin, false)
        };
        let mut releases = Vec::new();
        let mut stall = async |volume: &'static str| {
            let (release, hung) = std::sync::mpsc::channel::<()>();
            let (entered, in_read) = oneshot::channel::<()>();
            let mut stream = make(volume, Some((hung, entered)));
            within("a stalled read", in_read).await.unwrap();
            stream.close().await;
            releases.push((volume, release));
        };
        for (volume, stalls) in [("a", MAX_STUCK_PER_VOLUME), ("b", MAX_STUCK_PER_VOLUME), ("c", MAX_STUCK_PER_VOLUME - 1)] {
            for _ in 0..stalls {
                stall(volume).await;
            }
        }
        assert_eq!(MAX_STUCK_TOTAL, 3 * MAX_STUCK_PER_VOLUME);
        assert_eq!(producers.counts(), ProducerCounts { stalled: MAX_STUCK_TOTAL - 1, ..Default::default() });
        let refused = async |volume: &'static str| {
            let before = producers.counts();
            let mut stream = make(volume, None);
            let first = within("the search's answer", stream.next()).await;
            stream.close().await;
            // With no grace, a close that finds the answering thread not yet ended gives it up, and it is counted
            // against the bounds until it ends a moment later.
            settled(&producers, "the answering thread ends", before).await;
            match first {
                None => false,
                Some(Err(FsError { kind: FsErrorKind::CancelStalled { .. }, path: None, .. })) => true,
                other => panic!("{other:?}"),
            }
        };
        assert!(!refused("d").await, "a fourth volume under the process-wide bound");
        assert!(!refused("c").await, "the third, under its bound");
        assert!(refused("a").await, "a volume at its bound");
        stall("c").await;
        assert_eq!(producers.counts().stalled, MAX_STUCK_TOTAL);
        assert!(MAX_STUCK_TOTAL <= config.max_stranded_total());
        assert!(refused("d").await, "a fourth volume at the process-wide bound");
        assert!(refused("c").await, "the third at the process-wide bound");
        let at = releases.iter().position(|(volume, _)| *volume == "b").unwrap();
        drop(releases.remove(at));
        settled(&producers, "one stuck read returns", ProducerCounts { stalled: MAX_STUCK_TOTAL - 1, ..Default::default() }).await;
        assert!(!refused("d").await, "the fourth again");
        assert!(!refused("b").await, "the volume whose read returned");
        drop(releases);
        settled(&producers, "every given-up thread ends", ProducerCounts::default()).await;
    }
    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn reads_stalled_under_a_junction_are_charged_to_the_volume_it_leads_to() {
        let (_dir, root) = root();
        let Some(other) = folder_on_another_volume(root.as_path()) else {
            eprintln!("skipped: no second fixed volume");
            return;
        };
        let target = AbsPath::new(crate::pathguard::canonical(other.path()).unwrap()).unwrap();
        let junction = root.join("j");
        let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(junction.as_path()).arg(target.as_path()).output().unwrap();
        assert!(made.status.success(), "{made:?}");
        let parent_file = root.join("a.txt").as_path().to_path_buf();
        let target_file = target.join("b.txt").as_path().to_path_buf();
        std::fs::write(&parent_file, "needle\n").unwrap();
        std::fs::write(&target_file, "needle\n").unwrap();
        let producers = Arc::new(Producers::new(scheduler(16, NODE_QUEUE, Duration::ZERO)));
        let reads = Arc::new(StuckReads::default());
        let mut releases = Vec::new();
        for _ in 0..MAX_STUCK_PER_VOLUME {
            let (listing, release, in_read) = stuck_listing(&reads);
            releases.push(release);
            let mut stream = search_over(&producers, &needle_request(&junction, None), listing, no_files());
            within("a search through the junction in its read", in_read).await.unwrap();
            stream.close().await;
        }
        assert_eq!(producers.counts(), ProducerCounts { stalled: MAX_STUCK_PER_VOLUME, ..Default::default() });
        let first = |root: &AbsPath, file: &Path| {
            let (listing, open) = one_file(file);
            search_over(&producers, &needle_request(root, None), listing, open)
        };
        let mut parent = first(&root, parent_file.as_path());
        let hit = within("the parent's match", parent.next()).await.unwrap().unwrap();
        assert_eq!(hit.path.as_path(), parent_file.as_path());
        parent.close().await;
        for (root, file) in [(&target, &target_file), (&junction, &target_file)] {
            let mut refused = first(root, file.as_path());
            let answer = within("a search on the junction's volume", refused.next()).await;
            assert!(matches!(&answer, Some(Err(FsError { kind: FsErrorKind::CancelStalled { .. }, path: None, .. }))), "{root:?}: {answer:?}");
            refused.close().await;
        }
        let healthy = root.join("healthy");
        std::fs::create_dir(healthy.as_path()).unwrap();
        std::fs::write(healthy.join("b.txt").as_path(), "needle\n").unwrap();
        std::fs::remove_dir(junction.as_path()).unwrap();
        let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(junction.as_path()).arg(healthy.as_path()).output().unwrap();
        assert!(made.status.success(), "{made:?}");
        let through = junction.join("b.txt").as_path().to_path_buf();
        let mut served = first(&junction, through.as_path());
        let hit = within("the retargeted junction's match", served.next()).await;
        assert!(matches!(&hit, Some(Ok(m)) if m.path.as_path() == through.as_path()), "{hit:?}");
        served.close().await;
        drop(releases);
        settled(&producers, "every given-up thread ends", ProducerCounts::default()).await;
        std::fs::remove_dir(junction.as_path()).unwrap();
    }
    /// A file that tells whether anything opened it: on Windows under a batch oplock, which an open breaks (the open then
    /// waits until the oplock is let go of); on Unix a FIFO with no writer, whose open for reading waits for one, which a
    /// writer's non-blocking open then finds.
    struct Tripwire {
        #[cfg(unix)]
        path: PathBuf,
        #[cfg(windows)]
        hold: deadline_script::OplockHold,
    }
    impl Tripwire {
        fn new(path: PathBuf) -> Self {
            #[cfg(windows)]
            let tripwire = {
                std::fs::write(&path, "").unwrap();
                Self { hold: deadline_script::OplockHold::new(&path).unwrap() }
            };
            #[cfg(unix)]
            let tripwire = {
                let name = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
                // SAFETY: a NUL-terminated path.
                assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0, "{}", io::Error::last_os_error());
                Self { path }
            };
            tripwire
        }

        fn opened(&self) -> bool {
            #[cfg(windows)]
            return self.hold.wait_broken(Duration::ZERO);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt as _;
                std::fs::OpenOptions::new().write(true).custom_flags(libc::O_NONBLOCK).open(&self.path).is_ok()
            }
        }
    }
    /// A deep list's walk stops at its depth and at the folders it leaves unread: the folders read are the root and the
    /// one folder of depth 1, whatever lies in the noise folder, the dotted folder and below depth 2.
    #[test]
    fn a_depth_bounded_walk_reads_no_folder_it_cannot_list_from() {
        let (_dir, root) = root();
        let chain = |top: &str| root.join(top).as_path().join("a/b/c/d/e/f/g/h/i/j/k/l/m/n/o/p");
        for dir in [chain("node_modules"), chain(".hidden"), chain("src/too/deep"), root.join("src/ok").as_path().to_path_buf()] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let reads = Arc::new(AtomicUsize::new(0));
        let descent = mixdog_core_api::domain::fs::Descent { max_depth: Some(2), bare: vec!["node_modules".into()], bare_dotted: true, guard: None };
        let request = WalkRequest { descent, ..listing_request(&root, Vec::new()) };
        let request = WalkRequest { include_hidden: true, respect_ignore: false, ..request };
        let listed: Vec<PathBuf> = walking(&request, Box::new(Reads(reads.clone()))).unwrap().walk.map(|e| e.unwrap().path).collect();
        let rel: Vec<String> = listed.iter().map(|p| p.strip_prefix(root.as_path()).unwrap().to_string_lossy().replace('\\', "/")).collect();
        assert_eq!(rel, ["", ".hidden", "node_modules", "src", "src/ok", "src/too"]);
        // root, then `src` (`.hidden` and `node_modules` are bare, `src/ok` and `src/too` lie at the depth).
        assert_eq!(reads.load(Ordering::SeqCst), 2);
    }
    /// A name rule's walk reads no folder the rule fails (one inside a noise folder, or a dotted one, that the name does not
    /// match), where the same walk without the rule reads them all; a rule that does not compile is the walk's error.
    #[test]
    fn a_guarded_walk_reads_no_folder_the_name_rule_fails_and_a_bad_rule_is_an_error() {
        let (_dir, root) = root();
        for dir in ["node_modules/pkg/deep", "node_modules/foo/inner", ".dot/sub", "src/foo/in", "src/other"] {
            std::fs::create_dir_all(root.join(dir).as_path()).unwrap();
        }
        let rule =
            mixdog_core_api::domain::fs::NameGuard { fragment: Some("foo".into()), noise: vec!["node_modules".into()], dotted: true, ..Default::default() };
        let count = |guard: Option<mixdog_core_api::domain::fs::NameGuard>| {
            let reads = Arc::new(AtomicUsize::new(0));
            let descent = mixdog_core_api::domain::fs::Descent { guard, ..Default::default() };
            let request = WalkRequest { descent, include_hidden: true, respect_ignore: false, ..listing_request(&root, Vec::new()) };
            walking(&request, Box::new(Reads(reads.clone()))).unwrap().walk.for_each(|e| drop(e.unwrap()));
            reads.load(Ordering::SeqCst)
        };
        // All twelve folders, the root included.
        assert_eq!(count(None), 12);
        // `node_modules/pkg`, `node_modules/foo/inner` (inside noise, no match) and `.dot` fail and stay unread.
        assert_eq!(count(Some(rule)), 7);
        let bad = mixdog_core_api::domain::fs::NameGuard { whole: Some("(".into()), ..Default::default() };
        let request =
            WalkRequest { descent: mixdog_core_api::domain::fs::Descent { guard: Some(bad), ..Default::default() }, ..listing_request(&root, Vec::new()) };
        assert!(matches!(walking(&request, Box::new(tree::RealDirs)), Err(e) if matches!(e.kind, FsErrorKind::InvalidPattern { .. })));
    }
    /// A walk that requires no repository honours a `.gitignore` outside one (Node's fuzzy inventory, `--no-require-git`).
    #[test]
    fn a_walk_that_requires_no_repository_honours_a_gitignore_outside_one() {
        let (_dir, root) = root();
        std::fs::write(root.join(".gitignore").as_path(), "*.log\n").unwrap();
        std::fs::write(root.join("a.txt").as_path(), "").unwrap();
        std::fs::write(root.join("b.log").as_path(), "").unwrap();
        let request = WalkRequest { include_hidden: true, require_git: false, ..listing_request(&root, Vec::new()) };
        let listed: Vec<PathBuf> = walking(&request, Box::new(tree::RealDirs)).unwrap().walk.map(|e| e.unwrap().path).collect();
        let rel: Vec<String> = listed.iter().map(|p| p.strip_prefix(root.as_path()).unwrap().to_string_lossy().replace('\\', "/")).collect();
        assert_eq!(rel, ["", ".gitignore", "a.txt"]);
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn excluded_children_are_never_listed_typed_or_opened() {
        let (_dir, root) = root();
        let files = [
            ("a.txt", "needle\n"),
            ("b/c.txt", "needle\n"),
            ("z/d.txt", "needle\n"),
            (".h/e.txt", "needle\n"),
            ("q/f.txt", "needle\n"),
            ("dead/g.txt", "needle\n"),
            (".ignore", "q\ndead/\n"),
        ];
        for (path, text) in files {
            let path = root.join(path).as_path().to_path_buf();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
        }
        let gated: Vec<PathBuf> = ["z", ".h", "q", "dead"].iter().map(|name| root.join(name).as_path().to_path_buf()).collect();
        let tripwires: Vec<Tripwire> = gated.iter().map(|child| Tripwire::new(child.join(".ignore"))).collect();
        let dead = root.join("dead").as_path().to_path_buf();
        // The mount table names `dead` a mount point (on Unix by its canonical path, as the kernel's table does).
        #[cfg(unix)]
        let point = std::fs::canonicalize(&dead).unwrap();
        #[cfg(not(unix))]
        let point = dead.clone();
        let table = || -> MountTable {
            let point = point.clone();
            Box::new(move || Some(vec![(point.clone(), "dead".to_owned())]))
        };
        let calls = Arc::new(AtomicUsize::new(0));
        let release = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let gate = || Box::new(Gated { gated: gated.clone(), untyped: vec![dead.clone()], calls: calls.clone(), release: release.clone() });
        let producers = Arc::new(Producers::new(scheduler(4, NODE_QUEUE, CLOSE_GRACE)));

        let request = SearchRequest { exclude_globs: vec!["z".into()], include_hidden: false, respect_ignore: true, ..needle_request(&root, None) };
        let opened = Arc::new(AtomicUsize::new(0));
        let (counted, excluded) = (opened.clone(), gated.clone());
        let open: Opener = Box::new(move |path| {
            if excluded.iter().any(|gated| path.starts_with(gated)) {
                counted.fetch_add(1, Ordering::SeqCst);
            }
            Ok(Box::new(File::open(path)?) as Box<dyn Read + Send>)
        });
        let walked = text_listing(&request, gate()).unwrap();
        locked(&walked.volumes).table = table();
        let mut search = search_with(&producers, &request, walked, open);
        let mut found = Vec::new();
        while let Some(hit) = within("the search's matches", search.next()).await {
            found.push(hit.unwrap().path);
        }
        search.close().await;
        let expected: Vec<PathBuf> = ["a.txt", "b/c.txt"].iter().map(|p| root.join(p).as_path().to_path_buf()).collect();
        assert_eq!(found.iter().map(|p| p.as_path().to_path_buf()).collect::<Vec<_>>(), expected);

        let prune = vec![root.join("z")];
        let origin = Origin::new(None, root.as_path(), "file inventory");
        let walk = walking(&listing_request(&root, prune), gate()).unwrap();
        locked(&walk.volumes).table = table();
        let mut walk: Streamed<DirEntry> = streamed(&producers, Box::new(walk), Deadline::default(), origin, false);
        let mut listed = Vec::new();
        while let Some(entry) = within("the listing's entries", walk.next()).await {
            listed.push(entry.unwrap().path.as_path().to_path_buf());
        }
        walk.close().await;
        let expected: Vec<PathBuf> = ["a.txt", "b", "b/c.txt"].iter().map(|p| root.join(p).as_path().to_path_buf()).collect();
        assert_eq!(listed, expected);

        assert_eq!((calls.load(Ordering::SeqCst), opened.load(Ordering::SeqCst)), (0, 0), "a call on an excluded child");
        assert!(tripwires.iter().all(|tripwire| !tripwire.opened()), "an ignore file of an excluded child was opened");
        *release.0.lock().unwrap() = true;
        release.1.notify_all();
        settled(&producers, "every producer ends", ProducerCounts::default()).await;
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn with_no_mount_table_a_stall_judging_an_entry_is_charged_to_that_entry() {
        let (_other_dir, other) = root();
        let (_dir, root) = root();
        std::fs::write(root.join("a.txt").as_path(), "needle\n").unwrap();
        std::fs::write(root.join(".ignore").as_path(), "dead/\n").unwrap();
        std::fs::create_dir(root.join("dead").as_path()).unwrap();
        std::fs::write(other.join("b.txt").as_path(), "needle\n").unwrap();
        let dead = root.join("dead").as_path().to_path_buf();
        let calls = Arc::new(AtomicUsize::new(0));
        let release = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let producers = Arc::new(Producers::new(scheduler(16, NODE_QUEUE, Duration::ZERO)));
        let request = |root: &AbsPath| SearchRequest { include_hidden: false, respect_ignore: true, ..needle_request(root, None) };
        let search = |root: &AbsPath| {
            let dirs = Box::new(Gated { gated: vec![dead.clone()], untyped: vec![dead.clone()], calls: calls.clone(), release: release.clone() });
            let walked = text_listing(&request(root), dirs).unwrap();
            locked(&walked.volumes).table = Box::new(|| None);
            search_with(&producers, &request(root), walked, Box::new(open_to_search))
        };
        let answers = async |stream: &mut Box<dyn EventSource<Result<SearchMatch, FsError>>>| {
            let mut answers = Vec::new();
            while let Some(answer) = within("the search's answers", stream.next()).await {
                answers.push(answer.map(|hit| hit.path.as_path().to_path_buf()).map_err(|error| error.kind));
            }
            stream.close().await;
            answers
        };
        for stalled in 1..=MAX_STUCK_PER_VOLUME {
            let mut stream = search(&root);
            assert!(eventually(|| calls.load(Ordering::SeqCst) >= stalled).await, "search {stalled} in its call on dead");
            stream.close().await;
        }
        assert_eq!(producers.counts(), ProducerCounts { stalled: MAX_STUCK_PER_VOLUME, ..Default::default() });
        let found = answers(&mut search(&root)).await;
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!(found[0], Ok(root.join("a.txt").as_path().to_path_buf()));
        assert!(matches!(found[1], Err(FsErrorKind::CancelStalled { .. })), "{found:?}");
        assert_eq!(calls.load(Ordering::SeqCst), MAX_STUCK_PER_VOLUME, "the refused search made no call on dead");
        assert_eq!(answers(&mut search(&other)).await, [Ok(other.join("b.txt").as_path().to_path_buf())]);
        *release.0.lock().unwrap() = true;
        release.1.notify_all();
        settled(&producers, "every given-up thread ends", ProducerCounts::default()).await;
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_burst_is_refused_at_the_search_nodes_scheduler_refuses() {
        let (_dir, root) = root();
        let config = SchedulerConfig { interactive_reserve: 1, ..scheduler(2, 4, Duration::ZERO) };
        assert_eq!((config.bulk, config.priority_reserve), (2, 1));
        for (class, running, refused_at) in [(SearchClass::Interactive, 3, 8), (SearchClass::Fuzzy, 2, 7), (SearchClass::Bulk, 2, 6)] {
            let producers = Arc::new(Producers::new(config));
            let mut held = Vec::new();
            let mut first_refused = None;
            for n in 1..=10 {
                let (listing, release, _) = hung_listing();
                let mut stream = search_over(&producers, &SearchRequest { class, ..needle_request(&root, None) }, listing, no_files());
                if refused(&mut stream) && first_refused.is_none() {
                    first_refused = Some(n);
                    assert_eq!(producers.counts(), ProducerCounts { live: running, waiting: refused_at - 1 - running, ..Default::default() }, "{class:?}");
                }
                held.push((stream, release));
            }
            assert_eq!(first_refused, Some(refused_at), "{class:?}");
            drop(held);
            settled(&producers, "the burst's producers end", ProducerCounts::default()).await;
        }
    }
    /// A producer held in a real blocking read (a pipe whose writer never writes, [`blocked_read`]) is cancelled once its
    /// stream lets go of it: the read fails, the thread ends and frees its slot, and the next search, which had no slot,
    /// runs. On Unix this is the FIFO's `poll` ended by the thread's interrupt, no signal.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_producer_in_a_blocked_pipe_read_is_cancelled_and_its_slot_serves_the_next_search() {
        let (_dir, root) = root();
        let file = root.join("a.txt").as_path().to_path_buf();
        std::fs::write(&file, "needle\n").unwrap();
        let producers = Arc::new(Producers::new(scheduler(1, NODE_QUEUE, CLOSE_GRACE)));
        let (listing, open, in_read, writer) = blocked_read(&root);
        let mut blocked = search_over(&producers, &needle_request(&root, None), listing, open);
        within("the producer in its pipe read", in_read).await.unwrap();
        let listing: Listing = Box::new(std::iter::once(Ok(Some(file.clone()))));
        let open: Opener = Box::new(|path| Ok(Box::new(File::open(path)?) as Box<dyn Read + Send>));
        let mut next = search_over(&producers, &needle_request(&root, None), listing, open);
        assert_eq!(producers.counts(), ProducerCounts { live: 1, waiting: 1, ..Default::default() }, "the next search has no slot");
        blocked.close().await;
        // Cancelled within the grace: it ended, nothing was given up, and its slot went to the waiting search.
        until(&producers, "the producer in its pipe read is cancelled and ends", |c| c == ProducerCounts { live: 1, ..Default::default() }).await;
        let hit = within("the next search's match", next.next()).await.unwrap().unwrap();
        assert_eq!((hit.path.as_path(), hit.line), (file.as_path(), 1));
        assert!(within("the next search's end", next.next()).await.is_none());
        next.close().await;
        drop(writer);
    }
    /// Past the slots, searches wait while fewer than the queue's capacity wait; the next is refused as Node's server
    /// refuses it, a bulk one already at the capacity less its reserve (9 less 2), and a walk Node does not queue runs on
    /// its own slots. Once the slot frees, the waiting searches run and the queue takes searches again.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_search_past_the_queue_capacity_is_refused_as_saturated_and_the_queue_recovers() {
        const QUEUE: usize = 9;
        let (_dir, root) = root();
        let file = root.join("a.txt").as_path().to_path_buf();
        std::fs::write(&file, "needle\n").unwrap();
        let producers = Arc::new(Producers::new(scheduler(1, QUEUE, CLOSE_GRACE)));
        let (listing, open, in_read, writer) = blocked_read(&root);
        let mut blocked = search_over(&producers, &needle_request(&root, None), listing, open);
        within("the producer in its pipe read", in_read).await.unwrap();
        let one_file = |class| {
            let listing: Listing = Box::new(std::iter::once(Ok(Some(file.clone()))));
            let open: Opener = Box::new(|path| Ok(Box::new(File::open(path)?) as Box<dyn Read + Send>));
            search_over(&producers, &SearchRequest { class, ..needle_request(&root, None) }, listing, open)
        };
        let saturated = |item: Option<Result<SearchMatch, FsError>>| matches!(item, Some(Err(FsError { kind: FsErrorKind::Saturated, .. })));
        let mut waiting: Vec<_> = (0..7).map(|_| one_file(SearchClass::Interactive)).collect();
        assert!(saturated(within("a bulk search past 7 waiting", one_file(SearchClass::Bulk).next()).await));
        waiting.extend((0..2).map(|_| one_file(SearchClass::Fuzzy)));
        assert_eq!(producers.counts(), ProducerCounts { live: 1, waiting: QUEUE, ..Default::default() });
        assert!(saturated(within("a search past 9 waiting", one_file(SearchClass::Interactive).next()).await));
        assert!(saturated(within("a fuzzy search past 9 waiting", one_file(SearchClass::Fuzzy).next()).await));
        let walking = walking(&listing_request(&root, Vec::new()), Box::new(tree::RealDirs)).unwrap();
        let origin = Origin::new(None, root.as_path(), "file inventory");
        let mut walk: Streamed<DirEntry> = streamed(&producers, Box::new(walking), Deadline::default(), origin, false);
        assert_eq!(producers.counts().waiting, QUEUE, "a walk Node does not queue runs at once");
        let mut walked = Vec::new();
        while let Some(entry) = within("the walk's entries", walk.next()).await {
            walked.push(entry.unwrap().path);
        }
        assert!(walked.iter().any(|p| p.as_path() == file.as_path()), "{walked:?}");
        walk.close().await;
        blocked.close().await;
        until(&producers, "the slot goes to the first waiting search", |c| c == ProducerCounts { live: 1, waiting: QUEUE - 1, ..Default::default() }).await;
        for stream in &mut waiting {
            let hit = within("a waiting search's match", stream.next()).await.unwrap().unwrap();
            assert_eq!((hit.path.as_path(), hit.line), (file.as_path(), 1));
            assert!(within("a waiting search's end", stream.next()).await.is_none());
            stream.close().await;
        }
        let mut again = one_file(SearchClass::Bulk);
        assert!(within("the queue takes searches again", again.next()).await.unwrap().is_ok());
        again.close().await;
        until(&producers, "every producer ends", |c| c == ProducerCounts::default()).await;
        drop(writer);
    }
    /// The native traversal over a real directory of 2,000 files: every file, in path order.
    #[tokio::test]
    async fn a_walk_lists_a_directory_of_two_thousand_files_in_path_order() {
        let (_dir, root) = root();
        let dir = root.join("many");
        std::fs::create_dir(dir.as_path()).unwrap();
        for i in 0..2_000 {
            std::fs::File::create(dir.as_path().join(format!("{i:04}.txt"))).unwrap();
        }
        let fs = LocalFileService::new();
        let request = WalkRequest {
            root: root.clone(),
            recursive: true,
            include_dirs: false,
            include_hidden: true,
            respect_ignore: false,
            require_git: true,
            prune: Vec::new(),
            descent: Default::default(),
            server: None,
        };
        let mut walk = fs.walk(lanes().maintenance, request);
        let mut names = Vec::new();
        while let Some(entry) = walk.next().await {
            names.push(entry.unwrap().path.as_path().file_name().unwrap().to_string_lossy().into_owned());
        }
        walk.close().await;
        let expected: Vec<String> = (0..2_000).map(|i| format!("{i:04}.txt")).collect();
        assert_eq!(names, expected);
    }
    /// A walk whose scheduler gives it reader places lists folders on helper threads and gives what the walk on its own
    /// thread gives, in the same order: nested ignore files, hidden entries and folders the rules leave out judged as
    /// there.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_walk_listed_on_helper_threads_gives_what_the_walk_on_one_thread_gives() {
        let (_dir, root) = root();
        std::fs::create_dir(root.join(".git").as_path()).unwrap();
        std::fs::write(root.join(".gitignore").as_path(), "*.log\nbuild/\n").unwrap();
        for a in 0..12 {
            for b in 0..6 {
                let dir = root.join(format!("d{a:02}/e{b}")).as_path().to_path_buf();
                std::fs::create_dir_all(dir.join("f")).unwrap();
                std::fs::write(dir.join("a.txt"), "").unwrap();
                std::fs::write(dir.join("b.log"), "").unwrap();
                std::fs::write(dir.join("f/c.txt"), "").unwrap();
            }
            std::fs::create_dir_all(root.join(format!("d{a:02}/build/x")).as_path()).unwrap();
            std::fs::create_dir_all(root.join(format!("d{a:02}/.hid/y")).as_path()).unwrap();
            std::fs::write(root.join(format!("d{a:02}/.gitignore")).as_path(), "e5/\n").unwrap();
        }
        let walked = |total: usize| {
            let root = root.clone();
            async move {
                let producers = Arc::new(Producers::new(scheduler(total, NODE_QUEUE, CLOSE_GRACE)));
                let walk = walking(&listing_request(&root, Vec::new()), Box::new(tree::RealDirs)).unwrap();
                let origin = Origin::new(None, root.as_path(), "file inventory");
                let mut stream: Streamed<DirEntry> = streamed(&producers, Box::new(walk), Deadline::default(), origin, false);
                let mut entries = Vec::new();
                while let Some(entry) = within("the walk's entries", stream.next()).await {
                    entries.push(entry.unwrap());
                }
                stream.close().await;
                until(&producers, "the walk ends", |c| c == ProducerCounts::default()).await;
                assert_eq!(producers.lock().readers, 0, "every helper gave its place back");
                (entries, producers.helpers_started.load(Ordering::SeqCst))
            }
        };
        let (alone, none) = walked(1).await;
        let (helped, started) = walked(4).await;
        assert_eq!(none, 0, "a total of 1 leaves the walk no reader place");
        assert!(started > 0, "a total of 4 gives the walk helper threads");
        assert_eq!(helped, alone);
        let rel: Vec<String> = alone.iter().map(|e| e.path.as_path().strip_prefix(root.as_path()).unwrap().to_string_lossy().replace('\\', "/")).collect();
        assert!(rel.iter().any(|p| p == "d00/e0/f/c.txt"), "{rel:?}");
        assert!(!rel.iter().any(|p| p.ends_with(".log") || p.contains("/build") || p.contains("/.hid") || p.contains("/e5")), "{rel:?}");
    }
    /// A walk whose consumer stops reading lists at most the folders its queue holds past where it stopped and the two per
    /// thread listing its helpers list ahead, and once let go of it ends at once, its helpers with it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_walk_its_consumer_stops_lists_a_bounded_number_of_folders_and_ends_with_its_helpers() {
        const FOLDERS: usize = 2_000;
        const TOTAL: usize = 4;
        let (_dir, root) = root();
        for i in 0..FOLDERS {
            std::fs::create_dir(root.join(format!("d{i:04}")).as_path()).unwrap();
        }
        let producers = Arc::new(Producers::new(scheduler(TOTAL, NODE_QUEUE, CLOSE_GRACE)));
        let reads = Arc::new(AtomicUsize::new(0));
        let request = WalkRequest { include_hidden: true, respect_ignore: false, ..listing_request(&root, Vec::new()) };
        let walk = walking(&request, Box::new(Reads(reads.clone()))).unwrap();
        let origin = Origin::new(None, root.as_path(), "file inventory");
        let mut stream: Streamed<DirEntry> = streamed(&producers, Box::new(walk), Deadline::default(), origin, false);
        within("the first entry", stream.next()).await.unwrap().unwrap();
        let started = Instant::now();
        stream.close().await;
        assert!(started.elapsed() < CLOSE_GRACE, "{:?}", started.elapsed());
        until(&producers, "the walk and its helpers end", |c| c == ProducerCounts::default()).await;
        assert!(producers.helpers_started.load(Ordering::SeqCst) > 0, "the walk listed on helper threads");
        assert_eq!(producers.lock().readers, 0, "the walk's end waits for its helpers, which gave their places back");
        // The root; each folder the walk reached, an entry of its own in the queue, the item it waits to queue, or the one
        // taken; and two per thread listing (the walk and at most `TOTAL - 1` helpers) ahead of it.
        let bound = 1 + QUEUE + 2 + 2 * TOTAL;
        let read = reads.load(Ordering::SeqCst);
        assert!(read <= bound, "{read} of {FOLDERS} folders read, past a bound of {bound}");
    }
}

/// `fs.stat` of `path` (links followed). The change time, inode and device are `fileVersion`'s own
/// reading (`stat_version`), so the two never disagree.
#[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
fn stat_path(path: &Path) -> Result<FileStat, FsError> {
    let (meta, version) = stat_with_version(path).map_err(|e| io_error(&e, path))?;
    Ok(stat_from_version(&meta, &version))
}

fn stat_from_version(meta: &fs::Metadata, version: &StatVersion) -> FileStat {
    let ns = version.ctime_ns;
    let magnitude = std::time::Duration::from_nanos(u64::try_from(ns.unsigned_abs()).unwrap_or(u64::MAX));
    let ctime = if ns >= 0 { std::time::UNIX_EPOCH.checked_add(magnitude) } else { std::time::UNIX_EPOCH.checked_sub(magnitude) };
    FileStat {
        kind: entry_kind(meta.file_type()),
        len: meta.len(),
        modified: meta.modified().ok(),
        ctime,
        inode: version.ino,
        device: version.dev,
        readonly: meta.permissions().readonly(),
    }
}

#[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
fn list_entries(path: &Path) -> Result<Vec<DirEntry>, FsError> {
    if fs::metadata(path).is_ok_and(|m| !m.is_dir()) {
        return Err(plain(FsErrorKind::NotADirectory, path));
    }
    let mut out = Vec::new();
    for entry in fs::read_dir(path).map_err(|e| io_error(&e, path))? {
        let entry = entry.map_err(|e| io_error(&e, path))?;
        let kind = entry.file_type().map(entry_kind).map_err(|e| io_error(&e, &entry.path()))?;
        if let Some(path) = AbsPath::new(entry.path()) {
            out.push(DirEntry { path, kind });
        }
    }
    Ok(out)
}

fn order_entries(entries: &mut [DirEntry]) {
    entries.sort_unstable_by(|a, b| a.path.as_path().cmp(b.path.as_path()));
}

#[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
fn open_read(path: &Path) -> Result<File, FsError> {
    let meta = fs::metadata(path).map_err(|e| io_error(&e, path))?;
    if meta.is_dir() {
        return Err(plain(FsErrorKind::IsADirectory, path));
    }
    if !meta.is_file() {
        return Err(plain(FsErrorKind::Special, path));
    }
    File::open(path).map_err(|e| io_error(&e, path))
}

fn read_at(file: &mut File, offset: u64, max_len: Option<u64>, total_len: u64) -> io::Result<FileBytes> {
    if offset != 0 {
        file.seek(SeekFrom::Start(offset))?;
    }
    let mut bytes = Vec::new();
    match max_len {
        Some(n) => file.take(n).read_to_end(&mut bytes)?,
        None => file.read_to_end(&mut bytes)?,
    };
    Ok(FileBytes { offset, bytes, total_len })
}
/// Node: `atomicWriteShouldFsync`; `MIXDOG_ATOMIC_FSYNC=0|false|no|off` opts out.
fn fsync_wanted() -> bool {
    !matches!(std::env::var("MIXDOG_ATOMIC_FSYNC").map(|v| v.to_lowercase()).as_deref(), Ok("0" | "false" | "no" | "off"))
}
/// One single-file write at its resolved path.
#[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
fn write_resolved(
    locks: &Arc<PathLocks>,
    resolved: &Resolved,
    request: &WriteRequest,
    cancel: Option<&CancellationToken>,
    mode: Option<u32>,
) -> Result<FileStat, FsError> {
    let _held = locks.acquire([resolved.key.clone()]);
    let target = resolved.path.as_path();
    let expect = evaluate(target, &request.precondition)?;
    atomic_write_with_mode(target, &request.content, &expect, cancel, mode)?;
    stat_path(target)
}
/// The multi-file write: every precondition first, then the files one by one; a failure, or a cancel seen before a
/// file is published, restores the files already replaced.
#[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
fn write_batch_resolved(locks: &Arc<PathLocks>, requests: &[WriteRequest], cancel: Option<&CancellationToken>) -> Result<Vec<FileStat>, FsError> {
    let resolved = requests.iter().map(|r| resolve_write(r.path.as_path())).collect::<Result<Vec<Resolved>, FsError>>()?;
    let targets: Vec<PathBuf> = resolved.iter().map(|r| r.path.clone()).collect();
    let _held = locks.acquire(resolved.iter().map(|r| r.key.clone()));
    // Every precondition and pre-image first: a failed condition writes nothing.
    let mut images = Vec::with_capacity(requests.len());
    let mut expects = Vec::with_capacity(requests.len());
    for (request, target) in requests.iter().zip(&targets) {
        expects.push(evaluate(target, &request.precondition)?);
        images.push(pre_image(target)?);
    }
    let mut written = 0;
    let mut failure = None;
    for (index, (request, target)) in requests.iter().zip(&targets).enumerate() {
        // Between files (Node's `throwIfAborted` per entry), and again inside the write just before its rename.
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            failure = Some(plain(FsErrorKind::Cancelled { left: Vec::new() }, target));
            break;
        }
        if let Err(e) = atomic_write(target, &request.content, &expects[index], cancel) {
            failure = Some(e);
            break;
        }
        written = index + 1;
    }
    if let Some(error) = failure {
        // Rollback: put every earlier file back in place, remove what the batch created.
        let mut unrestored = None;
        for image in images[..written].iter().rev() {
            let outcome = match &image.content {
                Some(content) => restore_in_place(&image.target, content, image.mode),
                None => match fs::remove_file(&image.target) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                    _ => Ok(()),
                },
            };
            if outcome.is_err() {
                unrestored.get_or_insert_with(|| image.target.clone());
            }
        }
        return Err(match unrestored {
            Some(path) => plain(FsErrorKind::OutcomeUnknown, &path),
            None => error,
        });
    }
    targets.iter().map(|t| stat_path(t)).collect()
}
/// Node: `atomicWrite`. The caller holds the write lock of `target`.
#[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
fn atomic_write(target: &Path, content: &[u8], expect: &Expect, cancel: Option<&CancellationToken>) -> Result<(), FsError> {
    atomic_write_with_mode(target, content, expect, cancel, None)
}
/// [`atomic_write`] of a file that has `mode` from its creation.
#[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
fn atomic_write_with_mode(target: &Path, content: &[u8], expect: &Expect, cancel: Option<&CancellationToken>, mode: Option<u32>) -> Result<(), FsError> {
    let existing = match expect {
        Expect::EditVersion { version, original } => {
            if !checked_handle(target, original, *version) {
                return Err(changed_edit(target));
            }
            Some(original.metadata().map_err(|e| io_error(&e, target))?)
        }
        _ => fs::metadata(target).ok(),
    };
    let tmp = temp_name(target);
    let fsync = fsync_wanted();
    write_temp(target, &tmp, content, existing.as_ref(), mode, fsync)?;
    #[cfg(windows)]
    if let Some(meta) = &existing {
        // The target's attributes (hidden, system, read-only) go to the temp file, as the patch
        // engine's `atomic_write_replace` keeps them; a read-only target then fails the rename
        // below exactly as it does for Node.
        let _ = fs::set_permissions(&tmp, meta.permissions());
    }
    // Windows keeps only the read-only attribute of a mode.
    #[cfg(windows)]
    if let Some(mode) = mode
        && let Ok(meta) = fs::metadata(&tmp)
    {
        let mut perms = meta.permissions();
        perms.set_readonly(mode & 0o222 == 0);
        let _ = fs::set_permissions(&tmp, perms);
    }
    if matches!(expect, Expect::Absent) {
        // assertExclusiveCreate: the placeholder claims the name.
        if let Err(e) = OpenOptions::new().write(true).create_new(true).open(target) {
            let _ = fs::remove_file(&tmp);
            return Err(if e.kind() == io::ErrorKind::AlreadyExists { precondition_failed(target) } else { io_error(&e, target) });
        }
    }
    publish_temp(target, &tmp, expect, cancel, fsync)
}
#[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
fn write_temp(target: &Path, tmp: &Path, content: &[u8], existing: Option<&fs::Metadata>, mode: Option<u32>, fsync: bool) -> Result<(), FsError> {
    let written = (|| -> Result<(), (FsStep, io::Error)> {
        let open_step = || FsStep::Open { path: AbsPath::new(tmp).expect("a resolved target is absolute") };
        let mut file = create_temp(tmp, existing, mode).map_err(|e| (open_step(), e))?;
        let result =
            file.write_all(content).map_err(|e| (FsStep::Write, e)).and_then(|()| if fsync { sync(&file).map_err(|e| (FsStep::Fsync, e)) } else { Ok(()) });
        drop(file);
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    })();
    written.map_err(|(step, e)| io_error(&e, target).at(step))
}
#[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
fn publish_temp(target: &Path, tmp: &Path, expect: &Expect, cancel: Option<&CancellationToken>, fsync: bool) -> Result<(), FsError> {
    let attempts = if cfg!(windows) { RENAME_BACKOFFS_MS.len() + 1 } else { 1 };
    // The final attempt has no backoff; Unix takes only that first, non-retried attempt.
    for (attempt, backoff) in RENAME_BACKOFFS_MS.iter().copied().map(Some).chain(std::iter::once(None)).take(attempts).enumerate() {
        // The lock serializes our own writes. This last check and the OS rename are
        // separate operations; portable rename has no compare-by-file-identity form.
        let conflict = match expect {
            Expect::EditVersion { version, original } if !checked_handle(target, original, *version) => Some(changed_edit(target)),
            Expect::Version(version) if !stat_version(target).is_ok_and(|seen| seen == *version) => Some(precondition_failed(target)),
            _ => None,
        };
        if let Some(conflict) = conflict {
            let _ = fs::remove_file(tmp);
            return Err(conflict);
        }
        #[cfg(test)]
        publish_barrier::reach(publish_barrier::Stage::BeforeRename, target, tmp);
        // Immediately before publishing (Node rechecks its signal here): a cancelled write never replaces the target.
        // A cancel that lands after this check finds the rename done, and the write answers as done.
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return Err(cancelled_write(target, tmp, matches!(expect, Expect::Absent)));
        }
        match fs::rename(tmp, target) {
            Ok(()) => {
                if fsync {
                    sync_directory(target);
                }
                #[cfg(test)]
                publish_barrier::reach(publish_barrier::Stage::Renamed, target, tmp);
                return Ok(());
            }
            Err(e) => {
                let transient = cfg!(windows) && (e.kind() == io::ErrorKind::PermissionDenied || e.raw_os_error() == Some(SHARING_VIOLATION));
                if transient && attempt + 1 < attempts {
                    let jitter = u64::from(uuid::Uuid::new_v4().as_bytes()[0]) % 40;
                    let delay = Duration::from_millis(backoff.expect("a retried attempt has a backoff") + jitter);
                    #[cfg(test)]
                    let slept = publish_sleep::sleep(delay);
                    #[cfg(not(test))]
                    let slept = false;
                    if !slept {
                        std::thread::sleep(delay);
                    }
                    continue;
                }
                let _ = fs::remove_file(tmp);
                if matches!(expect, Expect::Absent) {
                    let _ = cleanup_empty_placeholder(target);
                }
                let step = FsStep::Rename {
                    from: AbsPath::new(tmp).expect("a resolved target is absolute"),
                    to: AbsPath::new(target).expect("a resolved target is absolute"),
                };
                return Err(io_error(&e, target).at(step));
            }
        }
    }
    unreachable!("the last attempt returns")
}
#[async_trait]
impl FileService for LocalFileService {
    #[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
    async fn stat(&self, lane: InteractiveIo, path: AbsPath) -> Result<FileStat, FsError> {
        on_read(lane, move || {
            let p = path.as_path();
            stat_path(p)
        })
        .await?
    }

    #[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
    async fn stat_for_locator(&self, lane: InteractiveIo, path: AbsPath) -> Result<LocatorStat, FsError> {
        on_read(lane, move || {
            let p = path.as_path();
            #[cfg(windows)]
            let meta = crate::ident::open_attributes(p, 0).and_then(|file| file.metadata());
            #[cfg(not(windows))]
            let meta = fs::metadata(p);
            let meta = meta.map_err(|e| io_error(&e, p))?;
            Ok(LocatorStat { kind: entry_kind(meta.file_type()), len: meta.len(), modified: meta.modified().ok(), readonly: meta.permissions().readonly() })
        })
        .await?
    }

    #[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
    async fn lstat_for_locator(&self, lane: InteractiveIo, path: AbsPath) -> Result<LocatorStat, FsError> {
        on_read(lane, move || {
            let p = path.as_path();
            let meta = fs::symlink_metadata(p).map_err(|e| io_error(&e, p))?;
            Ok(LocatorStat { kind: entry_kind(meta.file_type()), len: meta.len(), modified: meta.modified().ok(), readonly: meta.permissions().readonly() })
        })
        .await?
    }

    #[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
    async fn read(&self, lane: InteractiveIo, path: AbsPath, range: ReadRange) -> Result<FileBytes, FsError> {
        on_read(lane, move || {
            let p = path.as_path();
            let mut file = open_read(p)?;
            let total = file.metadata().map_err(|e| io_error(&e, p))?.len();
            read_at(&mut file, range.offset.min(total), range.max_len, total).map_err(|e| io_error(&e, p))
        })
        .await?
    }

    #[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
    async fn read_versioned(&self, lane: InteractiveIo, path: AbsPath, offset: u64, max_len: u64) -> Result<(FileStat, FileBytes), FsError> {
        on_read(lane, move || {
            let p = path.as_path();
            let mut file = open_read(p)?;
            let (meta, before) = handle_stat_with_version(&file).map_err(|e| io_error(&e, p))?;
            let bytes = read_at(&mut file, offset, Some(max_len), meta.len()).map_err(|e| io_error(&e, p))?;
            let (_, after) = handle_stat_with_version(&file).map_err(|e| io_error(&e, p))?;
            if before != after {
                return Err(FsError::new(FsErrorKind::OutcomeUnknown, Some(path)));
            }
            Ok((stat_from_version(&meta, &before), bytes))
        })
        .await?
    }

    #[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
    async fn open_read_versioned(&self, lane: InteractiveIo, path: AbsPath, allow_symlink: bool) -> Result<Option<Box<dyn VersionedReader>>, FsError> {
        on_read(lane, move || {
            let p = path.as_path();
            let (file, meta, version) = open_read_nofollow_or_link(p, allow_symlink)?;
            let opened_path = handle_path(&file).ok();
            let stat = stat_from_version(&meta, &version);
            Ok(Some(Box::new(LocalVersionedReader { path, file: Arc::new(Mutex::new(file)), stat, version, opened_path }) as Box<dyn VersionedReader>))
        })
        .await?
    }

    #[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
    async fn list_dir(&self, lane: InteractiveIo, path: AbsPath) -> Result<Vec<DirEntry>, FsError> {
        on_read(lane, move || {
            let mut entries = list_entries(path.as_path())?;
            order_entries(&mut entries);
            Ok(entries)
        })
        .await?
    }

    #[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
    async fn list_dir_for_ranking(&self, lane: InteractiveIo, path: AbsPath, cap: usize) -> Result<(Vec<DirEntry>, bool), FsError> {
        on_read(lane, move || {
            let mut entries = list_entries(path.as_path())?;
            let unsorted = entries.len() < cap;
            if !unsorted {
                order_entries(&mut entries);
            }
            Ok((entries, unsorted))
        })
        .await?
    }

    #[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
    async fn write(&self, lane: DurabilityIo, request: WriteRequest) -> Result<FileStat, FsError> {
        let locks = self.locks.clone();
        on(lane, move || write_resolved(&locks, &resolve_write(request.path.as_path())?, &request, None, None)).await?
    }

    #[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
    async fn write_cancellable(&self, lane: DurabilityIo, request: WriteRequest, cancel: CancellationToken) -> Result<FileStat, FsError> {
        let locks = self.locks.clone();
        on(lane, move || write_resolved(&locks, &resolve_write(request.path.as_path())?, &request, Some(&cancel), None)).await?
    }

    #[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
    async fn write_with_mode(&self, lane: DurabilityIo, request: WriteRequest, mode: Option<u32>) -> Result<FileStat, FsError> {
        let locks = self.locks.clone();
        on(lane, move || write_resolved(&locks, &resolve_write(request.path.as_path())?, &request, None, mode)).await?
    }

    #[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
    async fn write_batch(&self, lane: DurabilityIo, requests: Vec<WriteRequest>) -> Result<Vec<FileStat>, FsError> {
        let locks = self.locks.clone();
        on(lane, move || write_batch_resolved(&locks, &requests, None)).await?
    }

    #[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
    async fn write_batch_cancellable(&self, lane: DurabilityIo, requests: Vec<WriteRequest>, cancel: CancellationToken) -> Result<Vec<FileStat>, FsError> {
        let locks = self.locks.clone();
        on(lane, move || write_batch_resolved(&locks, &requests, Some(&cancel))).await?
    }

    #[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
    async fn create_dir(&self, lane: DurabilityIo, path: AbsPath, recursive: bool) -> Result<(), FsError> {
        on(lane, move || {
            let p = path.as_path();
            let made = if recursive { fs::create_dir_all(p) } else { fs::create_dir(p) };
            made.map_err(|e| io_error(&e, p))
        })
        .await?
    }

    #[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
    async fn rename(&self, lane: DurabilityIo, from: AbsPath, to: AbsPath, overwrite: bool) -> Result<(), FsError> {
        on(lane, move || rename_path(from.as_path(), to.as_path(), overwrite)).await?
    }

    #[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
    async fn copy(&self, lane: DurabilityIo, from: AbsPath, to: AbsPath, overwrite: bool) -> Result<(), FsError> {
        on(lane, move || {
            let (f, t) = (from.as_path(), to.as_path());
            if !exists(f) {
                return Err(plain(FsErrorKind::NotFound, f));
            }
            if !overwrite && exists(t) {
                return Err(plain(FsErrorKind::AlreadyExists, t));
            }
            copy_tree(f, t).map_err(|e| io_error(&e, t))
        })
        .await?
    }

    #[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
    async fn remove(&self, lane: DurabilityIo, path: AbsPath, recursive: bool) -> Result<(), FsError> {
        on(lane, move || {
            let p = path.as_path();
            let meta = fs::symlink_metadata(p).map_err(|e| io_error(&e, p))?;
            let removed = if meta.is_dir() && !recursive { fs::remove_dir(p) } else { remove_any(p) };
            removed.map_err(|e| io_error(&e, p))
        })
        .await?
    }

    #[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
    async fn remove_empty_dir(&self, lane: DurabilityIo, path: AbsPath) -> Result<(), FsError> {
        on(lane, move || fs::remove_dir(path.as_path()).map_err(|e| io_error(&e, path.as_path()))).await?
    }

    /// Run by the service's [`Searches`] ([`walk_stream`]).
    fn walk(&self, _lane: MaintenanceIo, request: WalkRequest) -> Box<dyn EventSource<Result<DirEntry, FsError>>> {
        self.searches.walk(request)
    }

    fn walk_stamped(&self, _lane: MaintenanceIo, request: WalkRequest) -> Box<dyn EventSource<Result<WalkEntry, FsError>>> {
        self.searches.walk_stamped(request)
    }

    /// Run by the service's [`Searches`] ([`search_stream`]).
    fn search_text(&self, _lane: MaintenanceIo, request: SearchRequest) -> Box<dyn EventSource<Result<SearchMatch, FsError>>> {
        self.searches.search(request, false)
    }

    fn search_summary(&self, _lane: MaintenanceIo, request: SearchRequest) -> Box<dyn EventSource<Result<SearchMatch, FsError>>> {
        self.searches.search(request, true)
    }
}
struct LocalVersionedReader {
    path: AbsPath,
    file: Arc<Mutex<File>>,
    stat: FileStat,
    version: StatVersion,
    opened_path: Option<PathBuf>,
}

#[async_trait]
impl VersionedReader for LocalVersionedReader {
    fn opened_path(&self) -> Option<&Path> {
        self.opened_path.as_deref()
    }

    #[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
    async fn read_chunk(&self, lane: InteractiveIo, offset: u64, max_len: u64) -> Result<(FileStat, FileBytes), FsError> {
        let path = self.path.clone();
        let file = self.file.clone();
        let stat = self.stat.clone();
        let expected = self.version;
        on_read(lane, move || {
            let mut guard = locked(&file);
            let bytes = read_at(&mut guard, offset, Some(max_len), stat.len).map_err(|e| io_error(&e, path.as_path()))?;
            let (_, after) = handle_stat_with_version(&guard).map_err(|e| io_error(&e, path.as_path()))?;
            if after != expected {
                return Err(FsError::new(FsErrorKind::OutcomeUnknown, Some(path)));
            }
            Ok((stat, bytes))
        })
        .await?
    }
}

/// Opens `p` for reading without following a leaf symlink or reparse point; only follows a leaf link when
/// `allow_symlink` is true. Returns the open handle together with its handle-bound metadata and version.
#[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
fn open_read_nofollow_or_link(p: &Path, allow_symlink: bool) -> Result<(File, fs::Metadata, StatVersion), FsError> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        use std::os::windows::fs::OpenOptionsExt as _;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        match OpenOptions::new().read(true).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(p) {
            Ok(file) => {
                let (meta, version) = handle_stat_with_version(&file).map_err(|e| io_error(&e, p))?;
                if regular_leaf(&meta) {
                    return Ok((file, meta, version));
                }
                let is_reparse = meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0;
                drop(file);
                if is_reparse {
                    if !allow_symlink {
                        return Err(plain(FsErrorKind::PermissionDenied, p));
                    }
                    let file = open_read(p)?;
                    let (meta, version) = handle_stat_with_version(&file).map_err(|e| io_error(&e, p))?;
                    return Ok((file, meta, version));
                }
                if meta.is_dir() {
                    return Err(plain(FsErrorKind::IsADirectory, p));
                }
                Err(plain(FsErrorKind::Special, p))
            }
            Err(e) => {
                if let Ok(lmeta) = fs::symlink_metadata(p) {
                    if lmeta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                        if !allow_symlink {
                            return Err(plain(FsErrorKind::PermissionDenied, p));
                        }
                        let file = open_read(p)?;
                        let (meta, version) = handle_stat_with_version(&file).map_err(|e| io_error(&e, p))?;
                        return Ok((file, meta, version));
                    }
                    if lmeta.is_dir() {
                        return Err(plain(FsErrorKind::IsADirectory, p));
                    }
                }
                Err(io_error(&e, p))
            }
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        let lmeta = fs::symlink_metadata(p).map_err(|e| io_error(&e, p))?;
        if lmeta.is_dir() {
            return Err(plain(FsErrorKind::IsADirectory, p));
        }
        if lmeta.is_symlink() {
            if !allow_symlink {
                return Err(plain(FsErrorKind::PermissionDenied, p));
            }
            let file = open_read(p)?;
            let (meta, version) = handle_stat_with_version(&file).map_err(|e| io_error(&e, p))?;
            return Ok((file, meta, version));
        }
        if !lmeta.is_file() {
            return Err(plain(FsErrorKind::Special, p));
        }
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(p)
            .map_err(|e| if e.raw_os_error() == Some(libc::ELOOP) { plain(FsErrorKind::PermissionDenied, p) } else { io_error(&e, p) })?;
        let (meta, version) = handle_stat_with_version(&file).map_err(|e| io_error(&e, p))?;
        if meta.is_dir() {
            return Err(plain(FsErrorKind::IsADirectory, p));
        }
        if !meta.is_file() {
            return Err(plain(FsErrorKind::Special, p));
        }
        Ok((file, meta, version))
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = allow_symlink;
        let file = open_read(p)?;
        let (meta, version) = handle_stat_with_version(&file).map_err(|e| io_error(&e, p))?;
        Ok((file, meta, version))
    }
}

/// `request`'s walk, its entries as `T`: the walker runs on its own thread, at most [`QUEUE`] entries and [`QUEUE_BYTES`]
/// ahead of the consumer (see [`Streamed`]).
fn walk_stream<T: Weigh + Send + 'static>(request: &WalkRequest) -> Streamed<T>
where
    Walking: Produce<T>,
{
    let root = request.root.as_path();
    let walking = match walking(request, Box::new(tree::RealDirs)) {
        Ok(walking) => Box::new(walking),
        Err(error) => return failed(error),
    };
    #[cfg(feature = "replay-controls")]
    let full = request.server.is_some() && deadline_script::queue_full(root);
    #[cfg(not(feature = "replay-controls"))]
    let full = false;
    // A find's inventory is Node's fuzzy request, a glob's (and a walk Node makes itself) a file inventory.
    let search = if request.server == Some(SearchClass::Fuzzy) { "fuzzy" } else { "file inventory" };
    streamed(&PRODUCERS, walking, Deadline::default(), Origin::new(request.server, root, search), full)
}
/// `request`'s text search (`summary`: a row per file, [`FileService::search_summary`]): the search runs on its own
/// thread, at most [`QUEUE`] matches and [`QUEUE_BYTES`] ahead of the consumer (see [`Streamed`]).
fn search_stream(request: &SearchRequest, summary: bool) -> Streamed<SearchMatch> {
    let walked = match text_listing(request, Box::new(tree::RealDirs)) {
        Ok(walked) => walked,
        Err(error) => return failed(error),
    };
    search_with_output(&PRODUCERS, request, walked, Box::new(open_to_search), summary, Some(Arc::new(open_to_search)))
}
/// A walk or text search served to its consumer in another process (the search helper's to the core's): its producer
/// runs at most [`QUEUE`] items and [`QUEUE_BYTES`] ahead of that consumer, as it runs ahead of one in this process, since
/// an item's room in the queue is given back when the far consumer has taken it ([`Room::taken`]), not when this hands
/// it on.
pub struct Served<T>(Streamed<T>);
/// The queue of a [`Served`] stream, whose room its far consumer gives back.
pub struct Room(Arc<Control>);
impl Room {
    /// The far consumer took an item of `weight` bytes, the weight [`Served`] handed on with it.
    pub fn taken(&self, weight: usize) {
        self.0.taken(weight);
    }
}
/// `request`'s walk ([`walk_stream`]), served.
pub fn served_walk(request: &WalkRequest) -> Served<DirEntry> {
    Served(walk_stream(request))
}
/// `request`'s stamped walk ([`walk_stream`]), served.
pub fn served_walk_stamped(request: &WalkRequest) -> Served<WalkEntry> {
    Served(walk_stream(request))
}
/// `request`'s text search ([`search_stream`]), served.
pub fn served_search(request: &SearchRequest, summary: bool) -> Served<SearchMatch> {
    Served(search_stream(request, summary))
}
impl<T> Served<T> {
    pub fn room(&self) -> Room {
        Room(self.0.ctl.clone())
    }
}
impl Served<DirEntry> {
    /// The next entry or error, with its weight when it holds room in the queue until [`Room::taken`]; `None` at the end.
    pub async fn next(&mut self) -> Option<(Result<DirEntry, FsError>, Option<usize>)> {
        self.0.pull().await
    }

    /// [`EventSource::close`]: returns once nothing of the producer still runs.
    pub async fn close(&mut self) {
        self.0.close().await;
    }
}
impl Served<WalkEntry> {
    /// The next stamped entry or error, with its weight when it holds room in the queue until [`Room::taken`]; `None` at the end.
    pub async fn next(&mut self) -> Option<(Result<WalkEntry, FsError>, Option<usize>)> {
        self.0.pull().await
    }

    /// [`EventSource::close`]: returns once nothing of the producer still runs.
    pub async fn close(&mut self) {
        self.0.close().await;
    }
}
impl Served<SearchMatch> {
    /// The next match or error, with its weight when it holds room in the queue until [`Room::taken`]; `None` at the end.
    pub async fn next(&mut self) -> Option<(Result<SearchMatch, FsError>, Option<usize>)> {
        self.0.pull().await
    }

    /// [`EventSource::close`]: returns once nothing of the producer still runs.
    pub async fn close(&mut self) {
        self.0.close().await;
    }
}
/// A walk request's walk, its entries listed through `dirs` ([`tree`]).
#[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
fn walking(request: &WalkRequest, dirs: Box<dyn tree::Dirs>) -> Result<Walking, FsError> {
    let root = request.root.as_path();
    let mut builder = WalkBuilder::new(root);
    builder.overrides(overrides_for(root, Vec::new()).map_err(|error| invalid_pattern(&error, root))?);
    ignore_rules(&mut builder, request.respect_ignore, request.require_git);
    let prune = request.prune.iter().map(|p| p.as_path().to_path_buf()).collect();
    let rules = tree::Rules::new(root, &mut builder, !request.include_hidden, prune);
    let max_depth = request.descent.max_depth.or((!request.recursive).then_some(1));
    let volumes = Volumes::shared(root);
    let walk = tree::Tree::new(root, rules, max_depth, dirs, volumes.clone())
        .bare(request.descent.bare.clone(), request.descent.bare_dotted)
        .guard(request.descent.guard.as_ref())
        .map_err(|error| plain(FsErrorKind::InvalidPattern { message: error.to_string() }, root))?;
    Ok(Walking { walk, volumes, root: root.to_path_buf(), include_dirs: request.include_dirs })
}
/// A text search's walk, its entries listed through `dirs` ([`tree`]): siblings in name order, depth first, so the
/// files come in `PathBuf` order, the order Node's server answers in, each searched as the walk reaches it.
#[allow(clippy::result_large_err, reason = "preserve the canonical FileService FsError payload and public error contract")]
fn text_listing(request: &SearchRequest, dirs: Box<dyn tree::Dirs>) -> Result<Walked, FsError> {
    let root = request.root.as_path();
    // The excludes are overrides; the includes only choose among the files the ignore rules let through. A whitelist
    // override would list a gitignored file its glob names, which the ignore rules exist to hide.
    let globs = request.exclude_globs.iter().map(|g| format!("!{g}")).collect();
    let mut builder = WalkBuilder::new(root);
    builder.overrides(overrides_for(root, globs).map_err(|error| invalid_pattern(&error, root))?);
    let includes = include_matcher(root, &request.include_globs).map_err(|error| invalid_pattern(&error, root))?;
    // Node's grep leaves `--no-require-git` off: a `.gitignore` outside a repository is not read.
    ignore_rules(&mut builder, request.respect_ignore, true);
    let rules = tree::Rules::new(root, &mut builder, !request.include_hidden, Vec::new());
    let walk_root = root.to_path_buf();
    let volumes = Volumes::shared(root);
    // A refused call is the search's answer; a call after the producer was given up ends the walk.
    let listing: Listing = Box::new(tree::Tree::new(root, rules, None, dirs, volumes.clone()).alone().map_while(move |item| match item {
        Ok(entry) => {
            Some(Ok((entry.kind == EntryKind::File && includes.as_ref().is_none_or(|g| g.matched(&entry.path, false).is_ignore())).then_some(entry.path)))
        }
        Err(error) => match halt_of(&error) {
            Some(Halt::Refused(refusal)) => Some(Err(FsError::new(refusal.clone(), None))),
            Some(_) => None,
            None => Some(Err(io_error(&error, &walk_root))),
        },
    }));
    Ok(Walked { listing, volumes })
}
/// A text search's walk ([`text_listing`]) and the volumes it names its calls on ([`Volumes`]).
struct Walked {
    listing: Listing,
    volumes: SharedVolumes,
}
/// `request`'s search of the files `listing` names, each read through `open`, its producer counted in `producers`.
#[cfg_attr(not(test), allow(dead_code))]
fn search_over(producers: &Arc<Producers>, request: &SearchRequest, listing: Listing, open: Opener) -> Box<dyn EventSource<Result<SearchMatch, FsError>>> {
    search_with(producers, request, Walked { listing, volumes: Volumes::shared(request.root.as_path()) }, open)
}
/// [`search_over`] of a walk that names the volumes of its calls ([`Walked`], [`Volumes`]).
fn search_with(producers: &Arc<Producers>, request: &SearchRequest, walked: Walked, open: Opener) -> Box<dyn EventSource<Result<SearchMatch, FsError>>> {
    Box::new(search_with_output(producers, request, walked, open, false, None))
}

/// [`search_with`] of a summary (`summary`: a row per file) or not, its files read through `parallel` on several
/// threads too once the tree proves large ([`Parallel`]; `None`: on the stream's thread alone).
fn search_with_output(
    producers: &Arc<Producers>,
    request: &SearchRequest,
    Walked { listing, volumes }: Walked,
    open: Opener,
    summary: bool,
    parallel: Option<SharedOpener>,
) -> Streamed<SearchMatch> {
    // A pattern that does not parse is reported with the parser's own text, as Node shows it.
    let matcher = match compile(request) {
        Ok(m) => m,
        Err(message) => {
            return failed(FsError::new(FsErrorKind::InvalidPattern { message }, Some(request.root.clone())));
        }
    };
    let searching = Searching {
        matcher,
        // The server's searcher (serve_search/matching.rs:164-176), its heap limit included: a line its buffer cannot hold
        // within `search_heap_bytes()` fails the file's search.
        searcher: SearcherBuilder::new()
            .line_number(true)
            .multi_line(request.multiline)
            .heap_limit(Some(search_heap_bytes()))
            .binary_detection(if request.binary_as_text { BinaryDetection::none() } else { BinaryDetection::quit(b'\x00') })
            .build(),
        listing,
        open,
        parallel,
        left: request.limit,
        how: How { first_per_file: request.first_per_file, only_matching: request.only_matching, summary },
        volumes,
        #[cfg(feature = "count-jobs")]
        root: request.root.as_path().to_path_buf(),
        #[cfg(feature = "count-jobs")]
        _live: probe::Live::new(request.root.as_path()),
    };
    let origin = || Origin::new(Some(request.class), request.root.as_path(), CONTENT);
    #[cfg(feature = "replay-controls")]
    let after_files = match deadline_script::for_root(request.root.as_path()) {
        Some(deadline_script::Script::Silent) => {
            return streamed(producers, Box::new(deadline_script::Silent { _search: Box::new(searching) }), Deadline::default(), origin(), false);
        }
        Some(deadline_script::Script::Stuck) => {
            // Told now, so the held search is admitted, and given up, on its root's volume however soon its caller lets
            // go of it (a replay's timers pass at once).
            if let Some((volume, fixed)) = root_volume_id(request.root.as_path()) {
                remember_volume(request.root.as_path(), (&volume, fixed));
            }
            let held = deadline_script::Held { root: request.root.as_path().to_path_buf() };
            return streamed(producers, Box::new(held), Deadline::default(), origin(), false);
        }
        Some(deadline_script::Script::QueueFull) => return streamed(producers, Box::new(searching), Deadline::default(), origin(), true),
        Some(deadline_script::Script::Unpassed) => return streamed(producers, Box::new(searching), Deadline::default(), origin(), false),
        Some(deadline_script::Script::AfterFiles(n)) => Some(n),
        None => None,
    };
    #[cfg(feature = "replay-controls")]
    let deadline = Deadline { at: request.deadline, after_files };
    #[cfg(not(feature = "replay-controls"))]
    let deadline = Deadline { at: request.deadline };
    streamed(producers, Box::new(searching), deadline, origin(), false)
}
/// serve_search/config.rs `search_heap_bytes()` (:82-89, `MIXDOG_SEARCH_HEAP_BYTES`, default 32 MiB, within
/// 1 MiB..=128 MiB): the heap a file's search may take for its line buffer (matching.rs:171). A line the buffer cannot
/// hold within it fails the file's search, so it also bounds what one line of a search holds in memory.
fn search_heap_bytes() -> usize {
    bounded_env("MIXDOG_SEARCH_HEAP_BYTES", 32 << 20, 1 << 20, 128 << 20)
}
/// Node's search server's scheduler (b6f10295a `native/mixdog-graph/src/serve_search/scheduler.rs:197-232`), each limit
/// read from the environment variable it reads there, with its default and bounds (`config.rs`), and its client's
/// cancel grace. The streams that stand for a search-server request ([`SearchClass`]) are admitted by these, as the
/// server admits its requests; the other walks by [`MAX_LOCAL_PRODUCERS`].
#[derive(Clone, Copy, Debug)]
pub struct SchedulerConfig {
    /// The places of the searches running at once across the three classes and of their reader threads: the cores the
    /// OS reports (at least 2), since each place keeps at most one thread on a core, so more places add no throughput
    /// and fewer leave cores idle while searches wait; `MIXDOG_SEARCH_SERVER_MAX_INFLIGHT` above 0 replaces it, within
    /// 1..=16 (`server_parallelism()`, config.rs:139-146, whose default of the available parallelism within 2..=8 held
    /// a many-core machine to 8).
    pub total: usize,
    /// The threads one stream reads on, its own and its readers', when it holds the only slot: Node's
    /// `server_parallelism()` default (the cores the OS reports within 2..=8), at most `total`. Every reader of a search
    /// hands its files over through the search's one window, so past this bound a lone search on a many-core machine
    /// spends more on that handover than its readers add; more searches at once each still get their even share of
    /// `total` below it.
    pub per_stream: usize,
    /// `interactive_reserve(total)` (config.rs:154-160, `MIXDOG_SEARCH_INTERACTIVE_RESERVE`, 1, at most `total`): the
    /// interactive searches that may run past `total` while one waits (scheduler.rs:292-298).
    pub interactive_reserve: usize,
    /// The bulk searches (inventories, fan-out passes) running at once: half of `total` (at least 1), so interactive and
    /// fuzzy searches always find the other half; `MIXDOG_SEARCH_SERVER_MAX_BULK_INFLIGHT` above 0 replaces it, at most
    /// `total` (`bulk_parallelism()`, config.rs:148-152, whose default of 2 held every session's inventories to two at
    /// once).
    pub bulk: usize,
    /// `queue_capacity()` (config.rs:162-169, `MIXDOG_SEARCH_SERVER_QUEUE_CAPACITY`, 2,048, within 1..=8,192): the
    /// searches that may wait.
    pub queue: usize,
    /// `priority_queue_reserve(queue)` (config.rs:171-181): the waiting places a bulk search may not take.
    pub priority_reserve: usize,
    /// `aimd_target()` and `aimd_increase_every()` (config.rs:109-125), which move the bulk window.
    pub aimd_target: Duration,
    pub aimd_increase_every: usize,
    /// The client's cancel grace ([`cancel_grace`]).
    pub grace: Duration,
    /// [`MAX_LOCAL_PRODUCERS`].
    pub local: usize,
    /// [`MAX_STUCK_PER_VOLUME`].
    pub stuck_per_volume: usize,
    /// [`MAX_STUCK_TOTAL`].
    pub stuck_total: usize,
}
impl SchedulerConfig {
    fn from_env() -> Self {
        let available = std::thread::available_parallelism().map_or(2, |n| n.get());
        let total = positive_env("MIXDOG_SEARCH_SERVER_MAX_INFLIGHT").map_or_else(|| available.max(2), |n| n.clamp(1, 16));
        let queue = bounded_env("MIXDOG_SEARCH_SERVER_QUEUE_CAPACITY", 2_048, 1, 8_192);
        let priority_reserve = if queue <= 1 { 0 } else { bounded_env("MIXDOG_SEARCH_PRIORITY_QUEUE_RESERVE", queue.div_ceil(8).clamp(1, 64), 1, queue - 1) };
        Self {
            total,
            per_stream: available.clamp(2, 8).min(total),
            interactive_reserve: env_usize("MIXDOG_SEARCH_INTERACTIVE_RESERVE").unwrap_or(1).min(total),
            bulk: positive_env("MIXDOG_SEARCH_SERVER_MAX_BULK_INFLIGHT").unwrap_or((total / 2).max(1)).min(total),
            queue,
            priority_reserve,
            aimd_target: Duration::from_millis(bounded_env("MIXDOG_SEARCH_AIMD_TARGET_MS", 250, 10, 10_000) as u64),
            aimd_increase_every: bounded_env("MIXDOG_SEARCH_AIMD_INCREASE_EVERY", 8, 1, 1_024),
            grace: cancel_grace(),
            local: MAX_LOCAL_PRODUCERS,
            stuck_per_volume: MAX_STUCK_PER_VOLUME,
            stuck_total: MAX_STUCK_TOTAL,
        }
    }

    /// The given-up threads the process can ever hold: `stuck_total - 1` plus the producers that can run at once, 24 - 1
    /// plus `total` + 1 + 64 with the defaults (`total` the cores reported), as
    /// [`SchedulerConfig::max_stranded_per_volume`] counts them: a producer names any volume only while the process holds
    /// fewer than `stuck_total`.
    pub fn max_stranded_total(&self) -> usize {
        self.stuck_total - 1 + self.total + self.interactive_reserve + self.local
    }

    /// The given-up threads one volume can ever hold: `stuck_per_volume - 1` plus the producers that can run at once
    /// (`total + interactive_reserve + local`): 8 - 1 + `total` + 1 + 64 with the defaults. A producer
    /// names a volume as the one it reads on ([`Ticket::reading`], at its admission and before a call that reads on
    /// another, [`Producers::reading`]) only while that volume holds fewer than `stuck_per_volume`, under the lock its
    /// give-up is counted under; so given-up threads plus producers reading on the volume grow only by such a naming, to
    /// at most `stuck_per_volume - 1` plus every producer, and a give-up moves one from the second to the first. A
    /// content search's reader threads are counted as producers are: each takes a place of `total`, only while its
    /// volume holds fewer than `stuck_per_volume` ([`Producers::read_places`]), and each is a given-up thread of its own
    /// ([`Producers::give_up`]).
    pub fn max_stranded_per_volume(&self) -> usize {
        self.stuck_per_volume - 1 + self.total + self.interactive_reserve + self.local
    }

    /// `queue_admission_capacity` (config.rs:183-193): a bulk search is queued while fewer than the capacity less the
    /// priority reserve wait, any other while fewer than the capacity wait (scheduler.rs:234-247).
    fn admission(&self, class: SearchClass) -> usize {
        if class == SearchClass::Bulk { self.queue.saturating_sub(self.priority_reserve).max(1) } else { self.queue }
    }
}
/// serve_search/config.rs `bounded_env_usize` (:39-45) and `positive_env_usize` (:49-54).
fn env_usize(name: &str) -> Option<usize> {
    std::env::var(name).ok().and_then(|raw| raw.parse::<usize>().ok())
}
fn bounded_env(name: &str, default: usize, min: usize, max: usize) -> usize {
    env_usize(name).unwrap_or(default).clamp(min, max)
}
fn positive_env(name: &str) -> Option<usize> {
    env_usize(name).filter(|n| *n > 0)
}
/// `cancelGraceMs()` (native-search-client.mjs:489-493): `MIXDOG_SEARCH_CANCEL_GRACE_MS` when it is a number above 0
/// (whole milliseconds, at least 1), else [`CLOSE_GRACE`].
fn cancel_grace() -> Duration {
    std::env::var("MIXDOG_SEARCH_CANCEL_GRACE_MS")
        .ok()
        .and_then(|raw| raw.trim().parse::<f64>().ok())
        .filter(|ms| ms.is_finite() && *ms > 0.0)
        .map_or(CLOSE_GRACE, |ms| Duration::from_millis(ms.floor().max(1.0) as u64))
}
/// Every stream's producer threads, process-wide, as one Node process has one search server.
static PRODUCERS: LazyLock<Arc<Producers>> = LazyLock::new(|| Arc::new(Producers::new(SchedulerConfig::from_env())));
/// The stream producer threads alive now, process-wide ([`Producers`]).
pub fn producer_counts() -> ProducerCounts {
    PRODUCERS.counts()
}
/// What [`Producers`] counts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProducerCounts {
    /// Producers holding a slot: started, or admitted and about to start, and neither ended nor given up.
    pub live: usize,
    /// Of those, the ones their stream has let go of (closed, or dropped, a `close` cut short included) that are still
    /// running: a thread held in a blocking OS call (a directory read, an open or a read on a dead network share, a
    /// pipe) whose call is being cancelled ([`cancel_io`]). Each ends when its call returns, or is given up once the
    /// cancel grace has passed ([`Producers::give_up`]); nothing waits for it.
    pub abandoned: usize,
    /// Streams waiting for a slot, no thread yet.
    pub waiting: usize,
    /// Producer threads given up that have not ended, over every volume: each held a call the cancel did not end within
    /// its grace, holds no slot, and ends by itself if its call ever returns. Not a counter: each such thread holds a
    /// mark of its volume ([`Ticket::stuck`]) until it ends, and these are the marks alive.
    pub stalled: usize,
}
/// A stream's place in its [`Producers`]: its state ([`WAITING`] to [`ENDED`]), the server class whose slot it takes
/// (`None`: a walk Node does not send to its server), and when it was queued and started, the samples the bulk window
/// moves by (scheduler.rs `execute_scheduled_search`, :447-489).
struct Ticket {
    state: AtomicU8,
    class: Option<SearchClass>,
    queued_at: Instant,
    started_at: OnceLock<Instant>,
    /// The stream's root, the volume it was admitted by when made, and Node's name for its request ([`Origin`]).
    root: PathBuf,
    volume: String,
    search: &'static str,
    /// The volume its producer reads on now ([`Producers::reading`]), changed under the scheduler's lock: set at its
    /// admission, then named by the producer before a call that reads on another; a give-up charges it.
    reading: Mutex<Option<String>>,
    /// Its refusal at admission ([`admit`]): it never started.
    refused: OnceLock<FsErrorKind>,
    /// Set at admission when its root's last-found volume would refuse it but may have changed: its producer tells it
    /// afresh before anything else ([`Volumes::start`], [`Stuck::admission`]).
    retell: AtomicBool,
    /// The scheduler the producer's end is reported to, taken by whichever comes first: the end of the producer's
    /// threads ([`Started`]), which reports it, or its give-up ([`Producers::give_up`]), which settles everything at
    /// once. A given-up thread so holds no reference to the scheduler, and its end touches nothing of it.
    owner: Mutex<Option<Arc<Producers>>>,
    /// Set when the producer is given up: its volume's mark ([`Volume`]), dropped when its thread ends, which is how the
    /// volume's count of given-up threads falls.
    stuck: Mutex<Option<Arc<()>>>,
    /// Notified when the scheduler admits this stream ([`admit`]): only the stream given the slot wakes, however many
    /// wait.
    admitted: Notify,
    /// The threads its search reads files on besides its own while they run ([`Parallel`]): cancelled with its own
    /// thread ([`cancel_io`]), and each counted as a given-up thread when it is given up.
    readers: Mutex<Vec<ReaderThread>>,
    /// Its place in the streams made, in order ([`probe::answer_order`]).
    #[cfg(feature = "count-jobs")]
    seq: u64,
}
/// A reader thread of a parallel search ([`Parallel`]), from its place's taking ([`Producers::read_places`]) until its
/// end ([`ReaderEnd`]), which drops this: its handle, its interrupt and, once given up, its volume's mark.
struct ReaderThread {
    id: usize,
    /// Set once started.
    thread: Option<std::thread::JoinHandle<()>>,
    interrupt: Option<Arc<cancel_io::Interrupt>>,
    /// Set when its producer is given up while it runs ([`Producers::give_up`]): its place is free, and it is counted
    /// on the volume it reads on until it ends, as a given-up producer thread is ([`Volume`]).
    mark: Option<Arc<()>>,
}
impl Ticket {
    /// The ticket of a stream with a producer, reported to `owner`.
    fn new(origin: Origin, owner: &Arc<Producers>) -> Arc<Self> {
        let Origin { server, root, volume, search } = origin;
        Arc::new(Self {
            state: AtomicU8::new(ENDED),
            class: server,
            queued_at: Instant::now(),
            started_at: OnceLock::new(),
            root,
            volume,
            search,
            reading: Mutex::new(None),
            refused: OnceLock::new(),
            retell: AtomicBool::new(false),
            owner: Mutex::new(Some(owner.clone())),
            stuck: Mutex::new(None),
            admitted: Notify::new(),
            readers: Mutex::new(Vec::new()),
            #[cfg(feature = "count-jobs")]
            seq: probe::stream_made(),
        })
    }

    /// Its producer is about to make a call that reads on `volume` ([`Producers::reading`]); `Err(None)` once it was given
    /// up (its scheduler is no longer its own): it stops.
    fn read_on(&self, volume: &str) -> Result<(), Option<FsErrorKind>> {
        let owner = locked(&self.owner).clone();
        owner.map_or(Err(None), |producers| producers.reading(self, volume))
    }

    /// The ticket of a stream that is one item, no producer.
    fn detached() -> Arc<Self> {
        Arc::new(Self {
            state: AtomicU8::new(ENDED),
            class: None,
            queued_at: Instant::now(),
            started_at: OnceLock::new(),
            root: PathBuf::new(),
            volume: String::new(),
            search: CONTENT,
            reading: Mutex::new(None),
            refused: OnceLock::new(),
            retell: AtomicBool::new(false),
            owner: Mutex::new(None),
            stuck: Mutex::new(None),
            admitted: Notify::new(),
            readers: Mutex::new(Vec::new()),
            #[cfg(feature = "count-jobs")]
            seq: u64::MAX,
        })
    }
}
/// The scheduler's state (scheduler.rs `SchedulerState`, :58-74): the waiting streams of each class in arrival order,
/// the running ones of each class (interactive, fuzzy, bulk) and the bulk window, beside the walks Node does not queue.
struct Sched {
    counts: ProducerCounts,
    interactive: VecDeque<Arc<Ticket>>,
    fuzzy: VecDeque<Arc<Ticket>>,
    bulk: VecDeque<Arc<Ticket>>,
    local: VecDeque<Arc<Ticket>>,
    inflight: [usize; 3],
    /// The places of content searches' reader threads, counted with `inflight` against `total` ([`Producers::read_places`]).
    readers: usize,
    /// The number the next reader place is noted by ([`ReaderThread::id`]).
    next_reader: usize,
    local_live: usize,
    bulk_window: usize,
    healthy_completions: usize,
    /// The given-up threads of each volume holding any.
    volumes: std::collections::HashMap<String, Volume>,
    /// Node's name for the request of the latest producer given up, which a refusal for the process-wide bound names.
    last: &'static str,
}
impl Sched {
    /// `queue_depth()` (scheduler.rs:93-100): the searches waiting across the three classes.
    fn queue_depth(&self) -> usize {
        self.interactive.len() + self.fuzzy.len() + self.bulk.len()
    }

    fn queue(&mut self, class: Option<SearchClass>) -> &mut VecDeque<Arc<Ticket>> {
        match class {
            Some(SearchClass::Interactive) => &mut self.interactive,
            Some(SearchClass::Fuzzy) => &mut self.fuzzy,
            Some(SearchClass::Bulk) => &mut self.bulk,
            None => &mut self.local,
        }
    }
}
/// What a refusal reads of the given-up threads, under the scheduler's lock.
#[derive(Clone, Copy)]
struct Stuck<'a> {
    config: &'a SchedulerConfig,
    volumes: &'a std::collections::HashMap<String, Volume>,
    last: &'static str,
}
impl Stuck<'_> {
    /// Node's answer naming the request `last` and the cancel grace.
    fn answer(&self, last: &'static str) -> FsErrorKind {
        let grace_ms = u64::try_from(self.config.grace.as_millis()).unwrap_or(u64::MAX);
        FsErrorKind::CancelStalled { search: last.to_owned(), grace_ms }
    }

    /// The refusal of a stream that would read on `volume`: once the process holds [`SchedulerConfig::stuck_total`]
    /// given-up threads, whatever the volume, naming the latest one's request; else once `volume` holds
    /// [`SchedulerConfig::stuck_per_volume`], naming its latest one's.
    fn on(&self, volume: &str) -> Option<FsErrorKind> {
        if self.volumes.values().map(Volume::stuck).sum::<usize>() >= self.config.stuck_total {
            return Some(self.answer(self.last));
        }
        let volume = self.volumes.get(volume).filter(|v| v.stuck() >= self.config.stuck_per_volume)?;
        Some(self.answer(volume.last))
    }

    fn admission(&self, ticket: &Ticket) -> Result<bool, FsErrorKind> {
        if let Some(refusal) = self.on(&telling(&ticket.root)) {
            return Err(refusal);
        }
        let known = locked(&KNOWN).get(&ticket.root).map(|known| (known.volume.clone(), known.fixed));
        let (volume, fixed) = known.unwrap_or_else(|| (ticket.volume.clone(), false));
        let Some(refusal) = self.on(&volume) else { return Ok(false) };
        if !fixed {
            return Ok(true);
        }
        #[cfg(unix)]
        {
            let now = unix_io::volume_of(&ticket.root);
            if now != volume {
                return self.on(&now).map_or(Ok(false), Err);
            }
        }
        Err(refusal)
    }
}
/// Moves waiting streams of one queue to running while the queue's own count stays under `limit` and the total under
/// `ceiling` (scheduler.rs `admit_class`, :360-377). One refused ([`Stuck::admission`]) is answered instead, its refusal
/// its one item, and takes no slot; one admitted reads on its root's telling ([`Ticket::reading`], [`telling`]).
fn admit(
    queue: &mut VecDeque<Arc<Ticket>>,
    inflight: &mut usize,
    (limit, ceiling): (usize, usize),
    total: &mut usize,
    counts: &mut ProducerCounts,
    stuck: Stuck<'_>,
) {
    while *inflight < limit && *total < ceiling {
        let Some(ticket) = queue.pop_front() else { break };
        counts.waiting -= 1;
        let retell = match stuck.admission(&ticket) {
            Ok(retell) => retell,
            Err(refusal) => {
                ticket.state.store(ENDED, Ordering::SeqCst);
                let _ = ticket.refused.set(refusal);
                #[cfg(feature = "count-jobs")]
                probe::answered(ticket.seq);
                ticket.admitted.notify_one();
                continue;
            }
        };
        *inflight += 1;
        *total += 1;
        counts.live += 1;
        ticket.retell.store(retell, Ordering::SeqCst);
        *locked(&ticket.reading) = Some(telling(&ticket.root));
        ticket.state.store(RUNNING, Ordering::SeqCst);
        ticket.admitted.notify_one();
    }
}
/// The producer threads of a set of streams, admitted as Node's search server admits its searches ([`SchedulerConfig`]).
/// A stream's state moves through [`WAITING`] (queued), [`RUNNING`] (a slot is its), [`RELEASED`] (its stream let go of
/// it while it ran: abandoned until it ends), [`STALLED`] (given up: its slot back, its thread running on) and [`ENDED`];
/// the counts change with it, under one lock, whichever of the stream (close, drop), the canceller (the grace) and the
/// thread (its end) gets there first.
pub struct Producers {
    config: SchedulerConfig,
    sched: Mutex<Sched>,
    /// Notified on every change of the counts.
    changed: Notify,
    /// Whether a search waits for a slot, set at each dispatch: the readers of running searches give their places back
    /// meanwhile ([`Window::take`]). Read without the scheduler's lock, which a reader never takes.
    crowded: Arc<AtomicBool>,
    /// The windows of the parallel searches, woken when a search starts waiting ([`Producers::dispatch`]).
    windows: Mutex<Vec<std::sync::Weak<dyn Crew>>>,
    /// The reader threads ever started ([`Readers::spawn`]).
    #[cfg(test)]
    readers_started: AtomicUsize,
    /// The helper threads of walks ever started ([`tree::Tree`]).
    #[cfg(test)]
    helpers_started: AtomicUsize,
}
impl Producers {
    fn new(config: SchedulerConfig) -> Self {
        Self {
            crowded: Arc::new(AtomicBool::new(false)),
            windows: Mutex::new(Vec::new()),
            #[cfg(test)]
            readers_started: AtomicUsize::new(0),
            #[cfg(test)]
            helpers_started: AtomicUsize::new(0),
            config,
            sched: Mutex::new(Sched {
                counts: ProducerCounts::default(),
                interactive: VecDeque::new(),
                fuzzy: VecDeque::new(),
                bulk: VecDeque::new(),
                local: VecDeque::new(),
                inflight: [0; 3],
                readers: 0,
                next_reader: 0,
                local_live: 0,
                bulk_window: config.bulk.max(1),
                healthy_completions: 0,
                volumes: std::collections::HashMap::new(),
                last: CONTENT,
            }),
            changed: Notify::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Sched> {
        locked(&self.sched)
    }

    fn counts(&self) -> ProducerCounts {
        let s = self.lock();
        ProducerCounts { stalled: s.volumes.values().map(Volume::stuck).sum(), ..s.counts }
    }

    /// Places for at most `wanted` threads `ticket`'s stream reads on besides its own, noted on it ([`ReaderThread`]):
    /// the free ones, up to its share of the capacity, which is `total` divided evenly among the streams holding a slot
    /// (rounded up, its own thread's place included) and at most [`SchedulerConfig::per_stream`], so a stream that asks
    /// first leaves the others theirs. None while a
    /// search waits for a slot, or while the volume it reads on holds as many given-up threads as one may.
    fn read_places(&self, ticket: &Ticket, wanted: usize) -> Vec<usize> {
        let mut s = self.lock();
        let reading = locked(&ticket.reading).clone().unwrap_or_default();
        let stuck = Stuck { config: &self.config, volumes: &s.volumes, last: s.last };
        if ticket.state.load(Ordering::SeqCst) != RUNNING || s.queue_depth() > 0 || stuck.on(&reading).is_some() {
            return Vec::new();
        }
        let inflight = s.inflight.iter().sum::<usize>();
        let share = self.config.total.div_ceil((inflight + s.local_live).max(1)).min(self.config.per_stream).saturating_sub(1);
        let mut readers = locked(&ticket.readers);
        let free = self.config.total.saturating_sub(inflight + s.readers).min(share.saturating_sub(readers.len())).min(wanted);
        s.readers += free;
        let first = s.next_reader;
        s.next_reader += free;
        (first..first + free).inspect(|&id| readers.push(ReaderThread { id, thread: None, interrupt: None, mark: None })).collect()
    }

    /// `crew`'s threads are told when a search starts waiting ([`Producers::dispatch`]).
    fn watch(&self, crew: Arc<dyn Crew>) {
        let mut crews = locked(&self.windows);
        crews.retain(|crew| crew.strong_count() > 0);
        crews.push(Arc::downgrade(&crew));
    }

    /// Reader `id` of `ticket` ended: its place is free unless it was given up (freed then), and its note, with its
    /// handle, its interrupt and its mark, is dropped.
    fn reader_ended(&self, ticket: &Ticket, id: usize) {
        let mut s = self.lock();
        let ended = {
            let mut readers = locked(&ticket.readers);
            readers.iter().position(|reader| reader.id == id).map(|at| readers.swap_remove(at))
        };
        if ended.as_ref().is_some_and(|reader| reader.mark.is_none()) {
            s.readers -= 1;
        }
        self.dispatch(&mut s);
        drop(s);
        drop(ended);
        self.changed.notify_waiters();
    }

    fn enqueue(&self, ticket: &Arc<Ticket>, full: bool) -> Result<bool, FsErrorKind> {
        let mut s = self.lock();
        (Stuck { config: &self.config, volumes: &s.volumes, last: s.last }).admission(ticket).inspect_err(|_| {
            #[cfg(feature = "count-jobs")]
            probe::answered(ticket.seq);
        })?;
        if let Some(class) = ticket.class
            && (full || s.queue_depth() >= self.config.admission(class))
        {
            #[cfg(feature = "count-jobs")]
            probe::answered(ticket.seq);
            return Err(FsErrorKind::Saturated);
        }
        ticket.state.store(WAITING, Ordering::SeqCst);
        s.queue(ticket.class).push_back(ticket.clone());
        s.counts.waiting += 1;
        self.dispatch(&mut s);
        drop(s);
        self.changed.notify_waiters();
        Ok(ticket.state.load(Ordering::SeqCst) == RUNNING)
    }

    /// Gives free slots to waiting streams as the server's dispatcher does, one pass per change (scheduler.rs
    /// `dispatch_searches`, :379-421): interactive ones first, up to `total` and the interactive reserve while one waits
    /// (`interactive_dispatch_ceiling`, :292-298), then fuzzy ones up to `total`, then bulk ones up to `total` within the
    /// adaptive bulk limit (`adaptive_bulk_limit`, :300-307: the window, one while an interactive search runs or waits);
    /// then the walks Node does not queue, up to [`SchedulerConfig::local`].
    ///
    /// The server's dispatcher is a thread of its own, so a burst can queue several searches before it runs: here each is
    /// dispatched as it arrives, which is the server's admission when its dispatcher keeps up.
    fn dispatch(&self, s: &mut Sched) {
        let c = &self.config;
        // Content searches' reader threads take places in the same capacity ([`Producers::read_places`]).
        let mut total = s.inflight.iter().sum::<usize>() + s.readers;
        let ceiling = c.total + if s.interactive.is_empty() { 0 } else { c.interactive_reserve };
        let stuck = Stuck { config: c, volumes: &s.volumes, last: s.last };
        admit(&mut s.interactive, &mut s.inflight[0], (c.total + c.interactive_reserve, ceiling), &mut total, &mut s.counts, stuck);
        admit(&mut s.fuzzy, &mut s.inflight[1], (c.total, c.total), &mut total, &mut s.counts, stuck);
        let adaptive = c.bulk.min(s.bulk_window.max(1));
        let bulk = if s.inflight[0] > 0 || !s.interactive.is_empty() { adaptive.min(1) } else { adaptive };
        admit(&mut s.bulk, &mut s.inflight[2], (bulk, c.total), &mut total, &mut s.counts, stuck);
        let mut walks = s.local_live;
        admit(&mut s.local, &mut s.local_live, (c.local, c.local), &mut walks, &mut s.counts, stuck);
        // A search left waiting is not queued behind running ones: their readers give their places back as each
        // finishes its file, waking those waiting for one ([`Window::take`]). No lock a reader holds is taken here
        // under another: a window's is taken only after the scheduler's and the list's.
        let crowded = s.queue_depth() > 0;
        if !self.crowded.swap(crowded, Ordering::SeqCst) && crowded && s.readers > 0 {
            for crew in locked(&self.windows).iter().filter_map(std::sync::Weak::upgrade) {
                crew.wake();
            }
        }
    }

    fn reading(&self, ticket: &Ticket, volume: &str) -> Result<(), Option<FsErrorKind>> {
        let s = self.lock();
        if !matches!(ticket.state.load(Ordering::SeqCst), RUNNING | RELEASED) {
            return Err(None);
        }
        let mut reading = locked(&ticket.reading);
        if volume.is_empty() || reading.as_deref() == Some(volume) {
            return Ok(());
        }
        if let Some(refusal) = (Stuck { config: &self.config, volumes: &s.volumes, last: s.last }).on(volume) {
            return Err(Some(refusal));
        }
        *reading = Some(volume.to_owned());
        Ok(())
    }

    /// `ticket`'s slot is free.
    fn free(s: &mut Sched, ticket: &Ticket) {
        s.counts.live -= 1;
        match ticket.class {
            Some(class) => s.inflight[class_index(class)] -= 1,
            None => s.local_live -= 1,
        }
    }

    /// `ticket`'s stream lets go of its producer: one waiting leaves its queue, one admitted that never started gives its
    /// slot back, and one running is abandoned until it ends or is given up, its blocking OS call, if it is in one,
    /// cancelled through `thread` and its `interrupt` ([`cancel_io`]).
    fn release(self: &Arc<Self>, ticket: &Arc<Ticket>, thread: Option<std::thread::JoinHandle<()>>, interrupt: Option<Arc<cancel_io::Interrupt>>) {
        let mut s = self.lock();
        match (ticket.state.load(Ordering::SeqCst), thread) {
            (RUNNING, Some(thread)) => {
                ticket.state.store(RELEASED, Ordering::SeqCst);
                s.counts.abandoned += 1;
                drop(s);
                self.changed.notify_waiters();
                cancel_io::until_ended(thread, interrupt, ticket.clone(), self.clone());
                return;
            }
            (RUNNING, None) => {
                ticket.state.store(ENDED, Ordering::SeqCst);
                Self::free(&mut s, ticket);
            }
            (WAITING, _) => {
                ticket.state.store(ENDED, Ordering::SeqCst);
                s.queue(ticket.class).retain(|t| !Arc::ptr_eq(t, ticket));
                s.counts.waiting -= 1;
            }
            _ => return,
        }
        self.dispatch(&mut s);
        drop(s);
        self.changed.notify_waiters();
    }

    fn give_up(&self, ticket: &Ticket) {
        let mut s = self.lock();
        if ticket.state.load(Ordering::SeqCst) != RELEASED {
            return;
        }
        let charged = locked(&ticket.reading).clone().unwrap_or_else(|| ticket.volume.clone());
        // A volume whose given-up threads all ended is forgotten, so the volumes kept are the ones holding any.
        s.volumes.retain(|_, volume| volume.stuck() > 0);
        let volume = s.volumes.entry(charged).or_insert_with(|| Volume { marks: Arc::new(()), last: ticket.search });
        *locked(&ticket.stuck) = Some(volume.marks.clone());
        let mut readers = locked(&ticket.readers);
        if locked(&ticket.owner).take().is_none() {
            locked(&ticket.stuck).take();
            return;
        }
        #[cfg(test)]
        pause::at(&ticket.root, pause::Point::GiveUpOwnerTaken, &ticket.root);
        // Each reader thread still running is a given-up thread too, counted on the same volume (every call of a
        // parallel search reads on it, [`Volumes::single`]) until it ends; its place is free.
        let mut marked = 0;
        for reader in readers.iter_mut().filter(|reader| reader.mark.is_none()) {
            reader.mark = Some(volume.marks.clone());
            marked += 1;
        }
        drop(readers);
        volume.last = ticket.search;
        s.readers -= marked;
        s.last = ticket.search;
        ticket.state.store(STALLED, Ordering::SeqCst);
        s.counts.abandoned -= 1;
        Self::free(&mut s, ticket);
        s.bulk_window = self.config.bulk.max(1);
        s.healthy_completions = 0;
        self.dispatch(&mut s);
        drop(s);
        self.changed.notify_waiters();
    }

    /// `ticket`'s producer threads ended while the scheduler was theirs (it was not given up): its slot is free.
    fn end(&self, ticket: &Ticket) {
        let mut s = self.lock();
        if ticket.state.swap(ENDED, Ordering::SeqCst) == RELEASED {
            s.counts.abandoned -= 1;
        }
        Self::free(&mut s, ticket);
        #[cfg(feature = "count-jobs")]
        probe::answered(ticket.seq);
        if ticket.class.is_some() {
            self.observe(&mut s, ticket);
        }
        self.dispatch(&mut s);
        drop(s);
        self.changed.notify_waiters();
    }

    /// The bulk window after a search ends (scheduler.rs `observe_scheduler_latency`, :324-357): halved after a search
    /// that waited past the AIMD target, widened by one after `aimd_increase_every` quick admissions in a row while no
    /// interactive search waits. A search's time to run is not read: it grows with the tree it walks, so it tells how
    /// large the tree is, not how loaded the scheduler is (read, it held every large tree's inventories to one at a time).
    fn observe(&self, s: &mut Sched, ticket: &Ticket) {
        let started = ticket.started_at.get().copied().unwrap_or(ticket.queued_at);
        let queued = started.saturating_duration_since(ticket.queued_at);
        let (target, bulk) = (self.config.aimd_target, self.config.bulk);
        if queued > target {
            s.bulk_window = s.bulk_window.max(1).div_ceil(2);
            s.healthy_completions = 0;
        } else if queued <= target / 4 && s.interactive.is_empty() && s.bulk_window < bulk {
            s.healthy_completions += 1;
            if s.healthy_completions >= self.config.aimd_increase_every {
                s.bulk_window = (s.bulk_window + 1).min(bulk);
                s.healthy_completions = 0;
            }
        } else {
            s.healthy_completions = 0;
        }
    }
}
struct Started {
    ticket: Arc<Ticket>,
    _done: oneshot::Sender<()>,
}
/// A producer thread's share of its [`Started`].
type Hold = Arc<Started>;
impl Drop for Started {
    fn drop(&mut self) {
        let owner = locked(&self.ticket.owner).take();
        if let Some(producers) = owner {
            producers.end(&self.ticket);
        }
        drop(locked(&self.ticket.stuck).take());
        #[cfg(feature = "count-jobs")]
        probe::ended();
    }
}
/// A stream's producer: runs on a thread of its own, the stream's thread, until it is done or stopped.
trait Produce<T>: Send {
    /// Sends every item through `out`; returns once done, once `out` refuses an item, or at a check that finds the
    /// stream stopped. `hold` is the producer's slot: a thread the producer starts holds a clone of it.
    fn run(self: Box<Self>, out: Out<T>, hold: Hold);
}
struct Walking {
    walk: tree::Tree,
    /// The volumes its producer reads on, shared with its walk ([`Volumes`]).
    volumes: SharedVolumes,
    root: PathBuf,
    include_dirs: bool,
}
impl Walking {
    /// Sends each entry below the root as `item` makes it, and each walk error in its place.
    fn walk<T: Weigh>(self: Box<Self>, out: Out<T>, hold: Hold, item: fn(AbsPath, EntryKind, Option<std::time::SystemTime>) -> T) {
        let out = &out;
        let refused = |refusal: Option<FsErrorKind>| {
            if let Some(refusal) = refusal {
                out.send(Err(FsError::new(refusal, None)));
            }
        };
        let started = {
            let mut volumes = locked(&self.volumes);
            volumes.bind(&hold);
            volumes.start()
        };
        if let Err(refusal) = started {
            return refused(refusal);
        }
        let mut walk = self.walk;
        loop {
            if out.ctl.stopped() {
                return;
            }
            let Some(next) = walk.next() else { return };
            let sent = match next {
                Ok(entry) if entry.depth == 0 => true,
                Ok(entry) => {
                    if entry.kind == EntryKind::Dir && !self.include_dirs {
                        continue;
                    }
                    let Some(path) = AbsPath::new(entry.path) else { continue };
                    out.send(Ok(item(path, entry.kind, entry.modified)))
                }
                Err(error) => match halt_of(&error) {
                    Some(Halt::Refused(refusal)) => return refused(Some(refusal.clone())),
                    Some(_) => return,
                    None => out.send(Err(io_error(&error, &self.root))),
                },
            };
            if !sent {
                return;
            }
        }
    }
}
impl Produce<WalkEntry> for Walking {
    fn run(self: Box<Self>, out: Out<WalkEntry>, hold: Hold) {
        self.walk(out, hold, |path, kind, modified| WalkEntry { path, kind, modified });
    }
}
impl Produce<DirEntry> for Walking {
    fn run(self: Box<Self>, out: Out<DirEntry>, hold: Hold) {
        self.walk(out, hold, |path, kind, _| DirEntry { path, kind });
    }
}
/// Why a searched file's read stopped short.
#[derive(Debug)]
enum Halt {
    Stopped,
    Deadline,
    /// The file lies on a volume holding as many given-up threads as one may ([`Volumes`]): the search's answer.
    Refused(FsErrorKind),
}
impl std::fmt::Display for Halt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Halt::Stopped => "search stopped",
            Halt::Deadline => "search deadline passed",
            Halt::Refused(_) => "the file's volume holds as many given-up reads as one may",
        })
    }
}
impl std::error::Error for Halt {}
fn halt_of(error: &io::Error) -> Option<&Halt> {
    error.get_ref()?.downcast_ref::<Halt>()
}
struct Volumes {
    ticket: Option<Arc<Ticket>>,
    /// The producer's slot, not kept by this: a walk's helper threads each keep a clone of it ([`tree::Tree`]), so the
    /// producer ends only once they have, as for the other threads a producer starts.
    hold: std::sync::Weak<Started>,
    root: PathBuf,
    /// Where the mount points are read from ([`mount_table`]); a test puts a table of its own in its place.
    table: MountTable,
    /// The root's volume, empty until told or when it cannot be told.
    root_volume: String,
    /// The mount points below the root, as the walk names them, each with its volume ([`charged`]).
    mounts: Option<Vec<(PathBuf, String)>>,
    /// The volume named last.
    named: String,
}
type SharedVolumes = Arc<Mutex<Volumes>>;
impl Volumes {
    fn shared(root: &Path) -> SharedVolumes {
        Arc::new(Mutex::new(Self {
            ticket: None,
            hold: std::sync::Weak::new(),
            root: root.to_path_buf(),
            table: mount_table(),
            root_volume: String::new(),
            mounts: Some(Vec::new()),
            named: String::new(),
        }))
    }

    /// The producer that names the volumes, by its slot: until it is set, nothing is named.
    fn bind(&mut self, hold: &Hold) {
        self.ticket = Some(hold.ticket.clone());
        self.hold = Arc::downgrade(hold);
    }

    fn start(&mut self) -> Result<(), Option<FsErrorKind>> {
        let Some(ticket) = self.ticket.clone() else { return Ok(()) };
        #[cfg(unix)]
        let told = match unix_io::tell(&self.root, (self.table)()) {
            Ok(told) => {
                self.mounts = told.mounts;
                Some(told.volume).filter(|v| !v.is_empty()).inspect(|v| remember_volume(&self.root, (v, told.fixed)))
            }
            Err(_) => {
                self.mounts = None;
                None
            }
        };
        #[cfg(windows)]
        let told = {
            self.mounts = (self.table)();
            match fresh_volume(&self.root).filter(|_| !ticket.retell.load(Ordering::SeqCst)) {
                Some(volume) => Some(volume),
                None => volume_id(&self.root).inspect(|(volume, fixed)| remember_volume(&self.root, (volume, *fixed))).map(|(volume, _)| volume),
            }
        };
        #[cfg(not(any(unix, windows)))]
        let told: Option<String> = {
            self.mounts = (self.table)();
            None
        };
        let Some(id) = told else { return Ok(()) };
        self.root_volume.clone_from(&id);
        self.named.clone_from(&id);
        ticket.read_on(&id)
    }

    /// Before a call that reads on `path`: names its volume ([`charged`]) unless it was named last.
    fn name(&mut self, path: &Path) -> Result<(), Option<FsErrorKind>> {
        let Some(ticket) = &self.ticket else { return Ok(()) };
        let volume = charged(self.mounts.as_deref(), &self.root_volume, path);
        if volume == self.named {
            return Ok(());
        }
        ticket.read_on(&volume)?;
        self.named = volume;
        Ok(())
    }

    /// Whether every call below the root reads on the root's volume ([`charged`]): the mount table was read and names no
    /// mount point below it.
    fn single(&self) -> bool {
        self.mounts.as_ref().is_some_and(Vec::is_empty)
    }

    /// Whether the mount table names `path` a mount point: a folder, told without a call.
    fn mount_point(&self, path: &Path) -> bool {
        self.mounts.as_ref().is_some_and(|mounts| mounts.iter().any(|(point, _)| point == path))
    }
}
/// The serving thread of a text search ([`IoLink`]): makes the calls its scan asks for until the scan ends, reading at
/// most [`READ_CHUNK`] bytes at a time into a buffer of its own, each call after naming the volume it reads on
/// ([`Volumes`]). It lets go of its [`Hold`] before the rest of what it holds.
fn serve(link: &IoLink, mut listing: Listing, open: Opener, hold: Hold, volumes: SharedVolumes) {
    let mut file: Option<Box<dyn Read + Send>> = None;
    let mut chunk = vec![0; READ_CHUNK];
    let refused = locked(&volumes).start().err();
    let mut walk = None;
    while let Some(ask) = link.next_ask() {
        let (answer, read) = match ask {
            // Its reads on other threads name no volume: they are taken only while every call reads on the root's
            // volume, the one this thread names, so a give-up still charges the volume of every call in flight.
            Ask::Parallel(window, own) => {
                file = None;
                let parallel = refused.is_none() && locked(&volumes).single();
                if parallel {
                    walk = Some((window, own));
                }
                #[cfg(test)]
                {
                    let root = locked(&volumes).root.clone();
                    pause::at(&root, pause::Point::ServeParallel, &root);
                }
                (Answer::Parallel(parallel), 0)
            }
            Ask::Next => {
                file = None;
                match &refused {
                    None => (Answer::Next(listing.next()), 0),
                    Some(Some(refusal)) => (Answer::Next(Some(Err(FsError::new(refusal.clone(), None)))), 0),
                    Some(None) => break,
                }
            }
            Ask::Open(path) => {
                file = None;
                let named = locked(&volumes).name(&path);
                match named {
                    Err(Some(refusal)) => (Answer::Open(Err(io::Error::other(Halt::Refused(refusal)))), 0),
                    Err(None) => break,
                    Ok(()) => match open(&path) {
                        Ok(opened) => {
                            file = Some(opened);
                            (Answer::Open(Ok(())), 0)
                        }
                        Err(error) => (Answer::Open(Err(error)), 0),
                    },
                }
            }
            Ask::Read(n) => match file.as_mut().map_or(Ok(0), |f| f.read(&mut chunk[..n.min(READ_CHUNK)])) {
                Ok(read) => (Answer::Read(Ok(read)), read),
                Err(error) => (Answer::Read(Err(error)), 0),
            },
        };
        if !link.answer(answer, &chunk[..read]) {
            break;
        }
        if let Some((window, own)) = walk.take() {
            #[cfg(test)]
            {
                let root = locked(&volumes).root.clone();
                pause::at(&root, pause::Point::Walk, &root);
            }
            walk_into(&window, &mut listing, own);
            break;
        }
    }
    drop(hold);
    drop(file);
    drop(open);
    drop(listing);
}
impl Read for Linked<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.ctl.check()?;
        let n = buf.len().min(READ_CHUNK);
        let Some((Answer::Read(read), state)) = self.link.ask(self.ctl, Ask::Read(n)) else {
            return Err(io::Error::other(Halt::Stopped));
        };
        // A read [`cancel_io`] cancelled fails once the stop is set.
        let read = read.map_err(|error| if self.ctl.stopped() { io::Error::other(Halt::Stopped) } else { error })?;
        buf[..read].copy_from_slice(&state.bytes[..read]);
        Ok(read)
    }
}
struct Searching {
    matcher: Compiled,
    searcher: Searcher,
    listing: Listing,
    open: Opener,
    /// Opens files on the threads it reads on besides its own once the tree proves large ([`Parallel`]).
    parallel: Option<SharedOpener>,
    left: Option<usize>,
    how: How,
    /// The volumes its producer reads on, shared with its walk ([`Volumes`]).
    volumes: SharedVolumes,
    #[cfg(feature = "count-jobs")]
    root: PathBuf,
    #[cfg(feature = "count-jobs")]
    _live: probe::Live,
}
impl Produce<SearchMatch> for Searching {
    fn run(self: Box<Self>, out: Out<SearchMatch>, hold: Hold) {
        let Searching {
            matcher,
            searcher,
            listing,
            open,
            parallel,
            left,
            how,
            volumes,
            #[cfg(feature = "count-jobs")]
            root,
            #[cfg(feature = "count-jobs")]
            _live,
        } = *self;
        locked(&volumes).bind(&hold);
        let link = Arc::new(IoLink::default());
        let _ = out.ctl.link.set(link.clone());
        let failure = out.clone();
        #[cfg(feature = "count-jobs")]
        let found: Found = {
            let root = root.clone();
            Arc::new(move || probe::found(&root))
        };
        #[cfg(not(feature = "count-jobs"))]
        let found: Found = Arc::new(|| {});
        let scan = Scan {
            searcher,
            left,
            how,
            link: link.clone(),
            parallel: parallel.map(|open| Parallel { open, ticket: hold.ticket.clone(), found }),
            #[cfg(feature = "count-jobs")]
            root,
            #[cfg(feature = "count-jobs")]
            _live,
        };
        let scan_hold = hold.clone();
        let spawned = std::thread::Builder::new().name("mixdog-fs-scan".into()).spawn(move || {
            let _hold = scan_hold;
            let mut scan = scan;
            // As Node's server's `scan_file` runs its scan with whichever matcher it compiled.
            match &matcher {
                Compiled::Rust(matcher) => scan.run(matcher, &out),
                Compiled::Pcre2(matcher) => scan.run(matcher, &out),
            }
        });
        match spawned {
            Ok(_) => {
                drop(failure);
                serve(&link, listing, open, hold, volumes);
            }
            // The closure, dropped unrun, let go of its share of the slot.
            Err(error) => {
                failure.send(Err(FsError::new(FsErrorKind::Io { os_code: error.raw_os_error() }, None)));
            }
        }
    }
}
impl Scan {
    fn run<M: Matcher + Clone + Send + 'static>(&mut self, matcher: &M, out: &Out<SearchMatch>) {
        let ctl = &*out.ctl;
        #[cfg(feature = "count-jobs")]
        let root = self.root.clone();
        let found = || {
            #[cfg(feature = "count-jobs")]
            probe::found(&root);
        };
        let Scan { searcher, left, how, link, parallel, .. } = self;
        let how = *how;
        let link = &**link;
        let mut files = 0;
        while *left != Some(0) {
            if ctl.stopped() {
                return;
            }
            if ctl.expired() {
                out.send(Err(timed_out(None)));
                return;
            }
            let Some((Answer::Next(next), state)) = link.ask(ctl, Ask::Next) else { return };
            drop(state);
            let file = match next {
                None => break,
                Some(Ok(Some(file))) => file,
                Some(Ok(None)) => continue,
                // Its volume's refusal answers the search ([`Volumes`]).
                Some(Err(error)) if matches!(error.kind, FsErrorKind::CancelStalled { .. }) => {
                    out.send(Err(error));
                    return;
                }
                Some(Err(error)) => {
                    if !out.send(Err(error)) {
                        return;
                    }
                    continue;
                }
            };
            let Some(path) = AbsPath::new(&file) else { continue };
            // A tree that has more files than one thread searches alone is read on several from this file on,
            // delivered in the same order.
            if files == PARALLEL_AFTER
                && let Some(parallel) = parallel.take()
                && let Some(readers) = parallel.start(path.clone(), matcher, searcher, link, out, how)
            {
                return deliver(&readers, out, left);
            }
            files += 1;
            ctl.in_file.store(true, Ordering::SeqCst);
            let opened = match link.ask(ctl, Ask::Open(file)) {
                Some((Answer::Open(opened), state)) => {
                    drop(state);
                    opened
                }
                _ => Err(io::Error::other(Halt::Stopped)),
            };
            let mut sent = 0;
            let searched = opened.and_then(|()| {
                let mut queue = Queue { out, left: &mut *left, found: &found };
                search_file(searcher, matcher, Linked { link, ctl }, ctl, &path, how, &mut queue, &mut sent)
            });
            if !settle(out, left, sent, path, searched) {
                return;
            }
            ctl.in_file.store(false, Ordering::SeqCst);
        }
        if ctl.expired_at_end() {
            out.send(Err(timed_out(None)));
        }
    }
}

/// What a file's search reports: [`SearchRequest::first_per_file`], and a row per file ([`Summarize`]) rather than
/// one per printed line ([`Collect`]).
#[derive(Clone, Copy)]
struct How {
    first_per_file: bool,
    only_matching: bool,
    summary: bool,
}

/// One file's search, read from `reader`, its items through `turn` (`sent`: the items it took). `Ok(true)`: `turn`
/// took no more.
#[allow(clippy::too_many_arguments, reason = "one file's search as both the scan and a parallel reader make it")]
fn search_file<M: Matcher, R: Read>(
    searcher: &mut Searcher,
    matcher: &M,
    reader: R,
    ctl: &Control,
    path: &AbsPath,
    how: How,
    turn: &mut dyn Turn,
    sent: &mut usize,
) -> io::Result<bool> {
    if how.summary {
        let mut sink = Summarize { matcher, ctl, first_per_file: how.first_per_file, count: None, binary: false };
        searcher.search_reader(matcher, reader, &mut sink)?;
        if let Some(count) = sink.count {
            turn.wait()?;
            ctl.check()?;
            if !turn.emit(SearchMatch { path: path.clone(), line: 1, column: 1, text: String::new(), count }) {
                return Ok(true);
            }
            *sent = 1;
            if sink.binary && !turn.emit(SearchMatch { path: path.clone(), line: 0, column: 0, text: String::new(), count: 0 }) {
                return Ok(true);
            }
            return Ok(false);
        }
        if sink.binary {
            turn.wait()?;
            ctl.check()?;
            if !turn.emit(SearchMatch { path: path.clone(), line: 0, column: 0, text: String::new(), count: 0 }) {
                return Ok(true);
            }
            return Ok(false);
        }
        ctl.check()?;
        return Ok(false);
    }
    let printed = Printed::default();
    let mut printer =
        StandardBuilder::new().heading(false).path(false).max_columns(Some(MAX_COLUMNS)).max_columns_preview(true).build_no_color(printed.clone());
    let mut sink = Collect { printer: printer.sink(matcher), printed, matcher, path, turn, how, sent: 0, closed: false, binary: false };
    let searched = searcher.search_reader(matcher, reader, &mut sink);
    *sent = sink.sent;
    if searched.is_ok() && sink.binary && !sink.closed {
        sink.turn.wait()?;
        if *sink.turn.left() != Some(0) && !sink.turn.emit(SearchMatch { path: path.clone(), line: 0, column: 0, text: String::new(), count: 0 }) {
            return Ok(true);
        }
    }
    searched.map(|()| sink.closed)
}

/// The scan's answer to a file's search (`searched`, [`search_file`]) once its `sent` items are queued; `false`: the
/// search ends.
fn settle(out: &Out<SearchMatch>, left: &mut Option<usize>, sent: usize, path: AbsPath, searched: io::Result<bool>) -> bool {
    #[cfg(test)]
    pause::at(path.as_path(), pause::Point::BeforeSettle, path.as_path());
    match searched {
        Ok(true) => false,
        Ok(false) => {
            if sent > 0 {
                out.ctl.file_with_lines();
            }
            true
        }
        Err(error) => match halt_of(&error) {
            Some(Halt::Stopped) => false,
            Some(Halt::Deadline) => {
                out.send(Err(timed_out(Some(path))));
                false
            }
            Some(Halt::Refused(refusal)) => {
                out.send(Err(FsError::new(refusal.clone(), None)));
                false
            }
            None => {
                // Node's server answers nothing of a file whose search failed (matching.rs:213-250,
                // `scan_with_printer`): the error that names the file withdraws its lines already queued
                // (the consumer drops them), and they count no more against the request's limit.
                if let Some(left) = left.as_mut() {
                    *left += sent;
                }
                out.send(Err(io_error(&error, path.as_path())))
            }
        },
    }
}

/// Opens a file for its search on any thread a search reads on ([`Parallel`]).
type SharedOpener = Arc<dyn Fn(&Path) -> io::Result<Box<dyn Read + Send>> + Send + Sync>;

/// The files a content search reads on its stream's thread alone before it reads on several ([`Parallel`]): one file,
/// or a small tree, is searched as before, with no thread started for it.
const PARALLEL_AFTER: usize = 32;

/// The entries a parallel search's walk runs ahead of its delivery ([`Window`]).
const WINDOW: usize = 128;

/// How often a parallel search whose next file has no reader looks for a place to read it in ([`deliver`]).
const REGROW: Duration = Duration::from_millis(25);

struct Parallel {
    open: SharedOpener,
    ticket: Arc<Ticket>,
    /// The count-jobs probe of an item queued ([`probe::found`]).
    found: Found,
}

type Found = Arc<dyn Fn() + Send + Sync>;

impl Parallel {
    /// Takes the places for readers (none, when none is free), hands the walk to the stream's thread with `first` as the
    /// window's first file, and then starts the readers; `None`: the search stays on its own thread, no reader started
    /// (a mount point below the root, the volume's refusal, or the stream stopped).
    fn start<M: Matcher + Clone + Send + 'static>(
        self,
        first: AbsPath,
        matcher: &M,
        searcher: &Searcher,
        link: &IoLink,
        out: &Out<SearchMatch>,
        how: How,
    ) -> Option<Readers<M>> {
        let Parallel { open, ticket, found } = self;
        let producers = locked(&ticket.owner).clone()?;
        // With no place free the stream's thread reads the files itself ([`walk_into`]), which spares each read the
        // handoff to the thread making the calls, and its scan delivers them; readers start as places free up.
        let ids = producers.read_places(&ticket, usize::MAX);
        let window = Arc::new(Window::default());
        window.lock().slots.push_back(Slot::new(Entry::File(first)));
        let crew: Arc<dyn Crew> = window.clone();
        // A place not started is given back as its end drops.
        let ends: Vec<ReaderEnd> = ids.into_iter().map(|id| ReaderEnd::new(&ticket, &crew, id)).collect();
        let reader = Reader {
            matcher: matcher.clone(),
            searcher: searcher.clone(),
            open,
            window: window.clone(),
            ctl: out.ctl.clone(),
            how,
            found,
            #[cfg(test)]
            root: ticket.root.clone(),
        };
        let readers = Readers { reader, ticket, crowded: producers.crowded.clone() };
        out.ctl.parallel.store(true, Ordering::SeqCst);
        // A stream that took its end just before the flag was set let go of nothing ([`Streamed::next`]): it set the
        // stop first, so no walk is handed over to it.
        if out.ctl.stopped() {
            return None;
        }
        let handed = match link.ask(&out.ctl, Ask::Parallel(window.clone(), Box::new(readers.reader.clone()))) {
            Some((Answer::Parallel(handed), _)) => Some(handed),
            _ => None,
        };
        if handed != Some(true) {
            // A stop can end the wait after the stream's thread took the ask: the walk it may start finds the window
            // over.
            window.end();
            #[cfg(test)]
            pause::at(&readers.ticket.root, pause::Point::StartAskFailed, &readers.ticket.root);
            if handed == Some(false) {
                out.ctl.parallel.store(false, Ordering::SeqCst);
            }
            return None;
        }
        #[cfg(test)]
        pause::at(&readers.ticket.root, pause::Point::StartHanded, &readers.ticket.root);
        let _ = out.ctl.window.set(window.clone());
        // A stop set before the window was the stream's to end ([`Control::halt`]) found none.
        if out.ctl.stopped() {
            window.stop();
        }
        producers.watch(crew);
        for end in ends {
            readers.spawn(end);
        }
        Some(readers)
    }
}

/// What starts a parallel search's readers: one to clone for each, with the ticket their places are noted in.
struct Readers<M> {
    reader: Reader<M>,
    ticket: Arc<Ticket>,
    /// Whether a search waits for a slot ([`Producers::crowded`]).
    crowded: Arc<AtomicBool>,
}

impl<M: Matcher + Clone + Send + 'static> Readers<M> {
    /// Starts readers in the places free while no search waits ([`Producers::read_places`]): those its readers gave
    /// back while one waited, or freed by others since.
    fn grow(&self) {
        let Some(producers) = locked(&self.ticket.owner).clone() else { return };
        let crew: Arc<dyn Crew> = self.reader.window.clone();
        for id in producers.read_places(&self.ticket, usize::MAX) {
            self.spawn(ReaderEnd::new(&self.ticket, &crew, id));
        }
    }

    /// Starts the reader of `end`'s place.
    fn spawn(&self, end: ReaderEnd) {
        let (reader, crowded) = (self.reader.clone(), self.crowded.clone());
        if spawn_reader(&self.ticket, end, "mixdog-fs-read", move || reader.run(&crowded)) {
            #[cfg(test)]
            if let Some(producers) = locked(&self.ticket.owner).clone() {
                producers.readers_started.fetch_add(1, Ordering::SeqCst);
            }
        }
    }
}

/// Starts a thread `ticket`'s stream reads on besides its own, in `end`'s place, running `run`: its interrupt entered
/// and its handle noted, so it is cancelled with the stream's own thread ([`cancel_io`]). One that cannot start gives
/// its place back (its end drops with the closure); `false` then.
fn spawn_reader(ticket: &Arc<Ticket>, end: ReaderEnd, name: &str, run: impl FnOnce() + Send + 'static) -> bool {
    let id = end.id;
    let interrupt = cancel_io::Interrupt::new().ok().map(Arc::new);
    let entered = interrupt.clone();
    let spawned = std::thread::Builder::new().name(name.into()).spawn(move || {
        cancel_io::enter(entered);
        let _end = end;
        run();
    });
    let Ok(thread) = spawned else { return false };
    // A reader that already ended took its note with it.
    if let Some(note) = locked(&ticket.readers).iter_mut().find(|note| note.id == id) {
        note.thread = Some(thread);
        note.interrupt = interrupt;
    }
    true
}

/// What the threads a stream reads on besides its own work through: a text search's files ([`Window`]), or the folders
/// a walk lists ahead of it ([`tree::Tree`]). Told as each begins and ends ([`ReaderEnd`]), and woken when a search
/// starts waiting for a slot ([`Producers::dispatch`]).
trait Crew: Send + Sync {
    fn began(&self);
    fn ended(&self);
    fn wake(&self);
}

impl Crew for Window {
    fn began(&self) {
        self.lock().alive += 1;
    }

    fn ended(&self) {
        let mut win = self.lock();
        win.alive -= 1;
        self.changed.notify_all();
    }

    fn wake(&self) {
        Window::wake(self);
    }
}

/// A reader's end, however it comes (its thread's end, or never started): its place is given back
/// ([`Producers::reader_ended`]; once its producer was given up, its note goes, its mark with it), then its crew is
/// told (a window, [`walk_into`]).
struct ReaderEnd {
    ticket: Arc<Ticket>,
    crew: Arc<dyn Crew>,
    id: usize,
    /// The producer's slot a walk's helper keeps ([`Volumes::hold`]), let go of only after the place is given back: the
    /// producer's end, which may come with it, finds no reader of its own still noted.
    hold: Option<Hold>,
}

impl ReaderEnd {
    fn new(ticket: &Arc<Ticket>, crew: &Arc<dyn Crew>, id: usize) -> Self {
        crew.began();
        Self { ticket: ticket.clone(), crew: crew.clone(), id, hold: None }
    }

    /// The end of a reader that keeps the producer's slot `hold` until its place is given back.
    fn holding(mut self, hold: Hold) -> Self {
        self.hold = Some(hold);
        self
    }
}

impl Drop for ReaderEnd {
    fn drop(&mut self) {
        let owner = locked(&self.ticket.owner).clone();
        match owner {
            Some(producers) => producers.reader_ended(&self.ticket, self.id),
            None => {
                #[cfg(test)]
                pause::at(&self.ticket.root, pause::Point::ReaderEndUnowned, &self.ticket.root);
                let ended = {
                    let mut readers = locked(&self.ticket.readers);
                    readers.iter().position(|note| note.id == self.id).map(|at| readers.swap_remove(at))
                };
                // Its mark goes with its note: the count of given-up threads falls, which no count the scheduler
                // keeps tells, so it is told where a given-up producer's end is ([`Started`]).
                drop(ended);
                #[cfg(feature = "count-jobs")]
                probe::ended();
            }
        }
        self.crew.ended();
    }
}

/// A walked entry of a parallel search.
enum Entry {
    File(AbsPath),
    /// A walk error, delivered in its place.
    Failed(FsError),
    /// The walk's end.
    End,
}

/// A file's search in a parallel search.
enum Work {
    Pending,
    Running,
    /// Searched: whether it opened, its outcome ([`search_file`]) and, if its turn came, the budget it left and the
    /// items it queued.
    Finished {
        opened: bool,
        searched: io::Result<bool>,
        turn: Option<(Option<usize>, usize)>,
    },
}

/// An entry's place in the [`Window`].
struct Slot {
    entry: Entry,
    work: Work,
}

impl Slot {
    fn new(entry: Entry) -> Self {
        Self { entry, work: Work::Pending }
    }

    fn pending(&self) -> bool {
        matches!((&self.entry, &self.work), (Entry::File(_), Work::Pending))
    }
}

/// A file's turn to be delivered ([`Window::turn`]): the request's budget and the stream's queue, lent to its reader.
struct Grant {
    left: Option<usize>,
    out: Out<SearchMatch>,
    /// The deadline had passed when the turn came: on one thread the file's first read would have found it so.
    late: bool,
}

#[derive(Default)]
struct Window {
    state: Mutex<Win>,
    changed: Condvar,
    /// The search ended or was stopped: its walk and its readers stop at their next turn.
    over: AtomicBool,
}

#[derive(Default)]
struct Win {
    slots: VecDeque<Slot>,
    /// The number of the first slot: an entry's number is its place in the walk since it went parallel.
    head: u64,
    /// The next file's turn, until its reader takes it.
    turn: Option<(u64, Grant)>,
    /// The readers not yet ended ([`ReaderEnd`]).
    alive: usize,
}

impl Win {
    fn pop(&mut self) -> Slot {
        self.head += 1;
        self.slots.pop_front().expect("a slot to deliver")
    }

    /// The first file waiting for a reader, now its reader's, and its number.
    fn take(&mut self) -> Option<(u64, AbsPath)> {
        let head = self.head;
        let (at, slot) = self.slots.iter_mut().enumerate().find(|(_, slot)| slot.pending())?;
        slot.work = Work::Running;
        let Entry::File(path) = &slot.entry else { unreachable!("a pending slot is a file") };
        Some((head + at as u64, path.clone()))
    }
}

impl Window {
    fn lock(&self) -> MutexGuard<'_, Win> {
        locked(&self.state)
    }

    fn wait<'a>(&self, win: MutexGuard<'a, Win>) -> MutexGuard<'a, Win> {
        self.changed.wait(win).unwrap_or_else(PoisonError::into_inner)
    }

    fn over(&self) -> bool {
        self.over.load(Ordering::SeqCst)
    }

    /// The stream stopped ([`Control::halt`]).
    fn stop(&self) {
        let _win = self.lock();
        self.over.store(true, Ordering::SeqCst);
        self.changed.notify_all();
    }

    /// The scan ended: the entries left and a turn not taken are dropped.
    fn end(&self) {
        let mut win = self.lock();
        self.over.store(true, Ordering::SeqCst);
        win.slots.clear();
        win.turn = None;
        self.changed.notify_all();
    }

    /// Wakes the readers waiting for a file: a search waits for a slot ([`Producers::crowded`]).
    fn wake(&self) {
        let _win = self.lock();
        self.changed.notify_all();
    }

    /// A reader's next file, the first waiting for one, and its number; `None` once the search ended, or while a search
    /// waits for a slot (`crowded`): the reader then ends, between files, and gives its place back.
    fn take(&self, crowded: &AtomicBool) -> Option<(u64, AbsPath)> {
        let mut win = self.lock();
        loop {
            if self.over() || crowded.load(Ordering::SeqCst) {
                return None;
            }
            if let Some(file) = win.take() {
                return Some(file);
            }
            win = self.wait(win);
        }
    }

    /// Waits for file `seq`'s turn and takes its grant; the stop or the search's end ends the wait.
    fn turn(&self, ctl: &Control, seq: u64) -> io::Result<Grant> {
        let mut win = self.lock();
        loop {
            if self.over() || ctl.stopped() {
                return Err(io::Error::other(Halt::Stopped));
            }
            if win.turn.as_ref().is_some_and(|(at, _)| *at == seq)
                && let Some((_, grant)) = win.turn.take()
            {
                return Ok(grant);
            }
            win = self.wait(win);
        }
    }

    /// File `seq` was searched ([`Work::Finished`]).
    fn finished(&self, seq: u64, opened: bool, searched: io::Result<bool>, turn: Option<(Option<usize>, usize)>) {
        let mut win = self.lock();
        if self.over() {
            return;
        }
        let at = usize::try_from(seq - win.head).expect("a running file stays in the window");
        win.slots[at].work = Work::Finished { opened, searched, turn };
        self.changed.notify_all();
    }
}

fn walk_into(window: &Window, listing: &mut Listing, mut own: Box<dyn ReadFiles>) {
    let mut walked = false;
    loop {
        let file = {
            let mut win = window.lock();
            loop {
                if window.over() {
                    break None;
                }
                if win.alive == 0
                    && let Some(file) = win.take()
                {
                    break Some(Some(file));
                }
                if !walked && win.slots.len() < WINDOW {
                    break Some(None);
                }
                win = window.wait(win);
            }
        };
        match file {
            None => break,
            Some(Some((seq, path))) => own.file(seq, path),
            Some(None) => walked = !walk_one(window, listing),
        }
    }
    drop(own);
    let mut win = window.lock();
    while win.alive > 0 {
        win = window.wait(win);
    }
}

/// [`walk_into`]'s next entry into `window`; `false` once the walk has no more (its end, its volume's refusal, or the
/// search's end). Checks the stop between entries.
fn walk_one(window: &Window, listing: &mut Listing) -> bool {
    loop {
        if window.over() {
            return false;
        }
        let entry = match listing.next() {
            None => Entry::End,
            Some(Ok(None)) => continue,
            Some(Ok(Some(file))) => match AbsPath::new(&file) {
                Some(path) => Entry::File(path),
                None => continue,
            },
            Some(Err(error)) => Entry::Failed(error),
        };
        // Its volume's refusal ends the search ([`Volumes`]).
        let last = match &entry {
            Entry::End => true,
            Entry::Failed(error) => matches!(error.kind, FsErrorKind::CancelStalled { .. }),
            Entry::File(_) => false,
        };
        let mut win = window.lock();
        if window.over() {
            return false;
        }
        win.slots.push_back(Slot::new(entry));
        window.changed.notify_all();
        return !last;
    }
}

/// Searches a parallel search's files: a reader thread's ([`Reader::run`]) and the stream's thread's own
/// ([`walk_into`]).
trait ReadFiles: Send {
    /// Searches file `seq` of the window, `path`, and reports it ([`Window::finished`]).
    fn file(&mut self, seq: u64, path: AbsPath);
}

/// A parallel search's reader: searches the files of its [`Window`] as the scan would ([`search_file`]), each read
/// through [`Direct`], its items through its [`Lane`].
#[derive(Clone)]
struct Reader<M> {
    matcher: M,
    searcher: Searcher,
    open: SharedOpener,
    window: Arc<Window>,
    ctl: Arc<Control>,
    how: How,
    found: Found,
    /// The search's root, the scope of its pause points ([`pause`]).
    #[cfg(test)]
    root: PathBuf,
}

impl<M: Matcher + Send> Reader<M> {
    /// A reader thread: the window's files until the search ends or a search waits for a slot (`crowded`).
    fn run(mut self, crowded: &AtomicBool) {
        while let Some((seq, path)) = {
            #[cfg(test)]
            pause::at(&self.root, pause::Point::ReaderTake, &self.root);
            self.window.take(crowded)
        } {
            self.file(seq, path);
        }
    }
}

impl<M: Matcher + Send> ReadFiles for Reader<M> {
    fn file(&mut self, seq: u64, path: AbsPath) {
        let Reader { matcher, searcher, open, window, ctl, how, found, .. } = self;
        let (window, ctl) = (&**window, &**ctl);
        let mut lane = Lane { window, ctl, seq, grant: None, found: &**found };
        let mut sent = 0;
        let file = open(path.as_path());
        let opened = file.is_ok();
        let searched = file.and_then(|file| search_file(searcher, matcher, Direct { file, ctl, window }, ctl, &path, *how, &mut lane, &mut sent));
        // Its grant goes back with the file, the queue's sender with it.
        let turn = lane.grant.map(|grant| (grant.left, sent));
        window.finished(seq, opened, searched, turn);
    }
}

/// A reader's file ([`Window`]): nothing of it is queued, or built, before its turn.
struct Lane<'a> {
    window: &'a Window,
    ctl: &'a Control,
    seq: u64,
    grant: Option<Grant>,
    found: &'a dyn Fn(),
}

impl Turn for Lane<'_> {
    fn wait(&mut self) -> io::Result<()> {
        if self.grant.is_none() {
            let grant = self.window.turn(self.ctl, self.seq)?;
            // The deadline is the one the turn found, not the one a read begun before it returns past: on one thread
            // each read is checked before it starts, and what it returns is delivered.
            let late = grant.late;
            self.grant = Some(grant);
            if late {
                return Err(io::Error::other(Halt::Deadline));
            }
        }
        Ok(())
    }

    fn left(&mut self) -> &mut Option<usize> {
        &mut self.grant.as_mut().expect("the file's turn came").left
    }

    fn emit(&mut self, item: SearchMatch) -> bool {
        let matched = item.line > 0 || item.count > 0;
        let queued = self.grant.as_ref().expect("the file's turn came").out.send(Ok(item));
        if queued && matched {
            (self.found)();
        }
        queued
    }
}

/// A file as a parallel search's reader reads it: at most [`READ_CHUNK`] bytes at a time, each read after a check of
/// the stop, the deadline and the search's end, as the scan reads one ([`Linked`]).
struct Direct<'a> {
    file: Box<dyn Read + Send>,
    ctl: &'a Control,
    window: &'a Window,
}

impl Read for Direct<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.ctl.check()?;
        if self.window.over() {
            return Err(io::Error::other(Halt::Stopped));
        }
        let n = buf.len().min(READ_CHUNK);
        // A read [`cancel_io`] cancelled fails once the stop is set.
        self.file.read(&mut buf[..n]).map_err(|error| if self.ctl.stopped() { io::Error::other(Halt::Stopped) } else { error })
    }
}

fn deliver<M: Matcher + Clone + Send + 'static>(readers: &Readers<M>, out: &Out<SearchMatch>, left: &mut Option<usize>) {
    let ctl = &*out.ctl;
    let window = &*readers.reader.window;
    let _delivering = Delivering { window, ticket: readers.ticket.clone() };
    while *left != Some(0) {
        if ctl.stopped() {
            return;
        }
        if ctl.expired() {
            out.send(Err(timed_out(None)));
            return;
        }
        readers.grow();
        let mut win = window.lock();
        let next = loop {
            if window.over() {
                return;
            }
            let next = win.slots.front().map(|slot| match &slot.entry {
                Entry::File(path) => Some(path.clone()),
                _ => None,
            });
            match next {
                Some(next) => break next,
                None => win = window.wait(win),
            }
        };
        let Some(path) = next else {
            let slot = win.pop();
            window.changed.notify_all();
            drop(win);
            match slot.entry {
                Entry::End => break,
                Entry::Failed(error) if matches!(error.kind, FsErrorKind::CancelStalled { .. }) => {
                    out.send(Err(error));
                    return;
                }
                Entry::Failed(error) => {
                    if !out.send(Err(error)) {
                        return;
                    }
                    continue;
                }
                Entry::File(_) => unreachable!("a file is delivered through its items"),
            }
        };
        ctl.in_file.store(true, Ordering::SeqCst);
        // Paused without the window: a hook may wait for a reader, and a reader takes its file through the window. Only
        // this loop pops slots, so the head is still `path`'s; its work may have finished meanwhile, which is read below.
        #[cfg(test)]
        {
            drop(win);
            pause::at(&readers.ticket.root, pause::Point::DeliverEntry, path.as_path());
            win = window.lock();
            if window.over() {
                return;
            }
        }
        // On one thread the file would be read from now on, its first read after a check of the deadline.
        let late = ctl.expired();
        if !matches!(win.slots[0].work, Work::Finished { .. }) {
            let head = win.head;
            win.turn = Some((head, Grant { left: *left, out: out.clone(), late }));
            window.changed.notify_all();
            #[cfg(test)]
            pause::at(&readers.ticket.root, pause::Point::Granted, path.as_path());
        }
        let (opened, searched, turn) = loop {
            if window.over() {
                return;
            }
            if matches!(win.slots[0].work, Work::Finished { .. }) {
                let Work::Finished { opened, searched, turn } = win.pop().work else { unreachable!("a finished file") };
                break (opened, searched, turn);
            }
            // No reader is left to take it (each gave its place to a search that waited) and the walk may be in a
            // directory read: places free again are taken here, looked for now and then, as nothing tells of them.
            if win.alive == 0 && win.slots[0].pending() {
                #[cfg(test)]
                pause::at(&readers.ticket.root, pause::Point::Regrow, path.as_path());
                drop(win);
                readers.grow();
                win = window.lock();
                // The walk's thread may have taken it meanwhile ([`walk_into`]): its reads then report the deadline.
                if win.alive == 0 && !window.over() && win.slots[0].pending() {
                    // Nobody reads the file, so no read of it reports a deadline that passes meanwhile.
                    if ctl.expired() {
                        drop(win);
                        out.send(Err(timed_out(Some(path))));
                        return;
                    }
                    win = window.changed.wait_timeout(win, REGROW).unwrap_or_else(PoisonError::into_inner).0;
                }
                continue;
            }
            win = window.wait(win);
        };
        // On one thread a file opened past the deadline is answered by its first read's check, before anything is
        // read: so is one read ahead of a late turn, whatever its reads found or failed with.
        let stopped = matches!(searched.as_ref().err().and_then(halt_of), Some(Halt::Stopped));
        let searched = if late && opened && !stopped { Err(io::Error::other(Halt::Deadline)) } else { searched };
        // A file with no match finished without taking its turn.
        win.turn = None;
        window.changed.notify_all();
        drop(win);
        let sent = match turn {
            Some((after, sent)) => {
                *left = after;
                sent
            }
            None => 0,
        };
        if !settle(out, left, sent, path, searched) {
            return;
        }
        ctl.in_file.store(false, Ordering::SeqCst);
    }
    if ctl.expired_at_end() {
        out.send(Err(timed_out(None)));
    }
}

/// Ends a parallel search's window when its scan ends, however it ends: its readers stop at their next turn, and those
/// in a blocking call are cancelled, so the slot they hold is freed as soon as the search has its answer.
struct Delivering<'a> {
    window: &'a Window,
    ticket: Arc<Ticket>,
}

impl Drop for Delivering<'_> {
    fn drop(&mut self) {
        self.window.end();
        cancel_io::readers_until_ended(self.ticket.clone());
    }
}
struct Streamed<T> {
    rx: Option<mpsc::Receiver<Result<T, FsError>>>,
    ctl: Arc<Control>,
    /// Ends when the producer's thread ends.
    finished: Option<oneshot::Receiver<()>>,
    /// The deadline passed while the producer was inside a file: that file's read reports it.
    late: bool,
    producers: Arc<Producers>,
    /// The producer's place in `producers`.
    ticket: Arc<Ticket>,
    /// The producer, while it waits for a slot.
    waiting: Option<Waiting<T>>,
    /// The producer's thread once started (the one making its blocking calls), and its interrupt, through which
    /// [`cancel_io`] cancels its blocking call when it is let go of.
    thread: Option<std::thread::JoinHandle<()>>,
    interrupt: Option<Arc<cancel_io::Interrupt>>,
}
/// A stream that is one error: no producer.
fn failed<T>(error: FsError) -> Streamed<T> {
    Streamed {
        rx: Some(one_item(Err(error))),
        ctl: Arc::new(Control::new(Deadline::default())),
        finished: None,
        late: false,
        producers: PRODUCERS.clone(),
        ticket: Ticket::detached(),
        waiting: None,
        thread: None,
        interrupt: None,
    }
}
/// A stream of `producer`'s items: its producer starts at once if a slot is free, waits for one otherwise, or is refused
/// ([`Producers::enqueue`]): standing for a search-server request when the queue is full, or on a volume holding as
/// many given-up threads as one may.
fn streamed<T: Weigh + Send + 'static>(
    producers: &Arc<Producers>,
    producer: Box<dyn Produce<T>>,
    deadline: Deadline,
    origin: Origin,
    full: bool,
) -> Streamed<T> {
    let ticket = Ticket::new(origin, producers);
    let start = match producers.enqueue(&ticket, full) {
        Ok(start) => start,
        Err(refusal) => return failed(FsError::new(refusal, None)),
    };
    let (tx, rx) = mpsc::channel(QUEUE);
    let ctl = Arc::new(Control::new(deadline));
    #[cfg(test)]
    pause::control(&ticket.root, &ctl);
    let (done, finished) = oneshot::channel::<()>();
    let out = Out { tx, ctl: ctl.clone() };
    let mut stream = Streamed {
        rx: Some(rx),
        ctl,
        finished: Some(finished),
        late: false,
        producers: producers.clone(),
        ticket,
        waiting: Some(Waiting { producer, out, done }),
        thread: None,
        interrupt: None,
    };
    if start {
        stream.spawn();
    }
    stream
}
impl<T: Weigh + Send + 'static> Streamed<T> {
    /// Starts the waiting producer once its [`Producers`] gave it a slot; `false` while it still waits.
    fn try_start(&mut self) -> bool {
        if self.waiting.is_none() {
            return true;
        }
        if let Some(refusal) = self.ticket.refused.get() {
            self.waiting = None;
            self.finished = None;
            self.rx = Some(one_item(Err(FsError::new(refusal.clone(), None))));
            return true;
        }
        if self.ticket.state.load(Ordering::SeqCst) != RUNNING {
            return false;
        }
        self.spawn();
        true
    }

    /// Starts the producer's thread, its slot taken.
    fn spawn(&mut self) {
        let Some(Waiting { producer, out, done }) = self.waiting.take() else { return };
        let hold: Hold = Arc::new(Started { ticket: self.ticket.clone(), _done: done });
        // Without an interrupt (no descriptor for it) a call nothing else cancels is given up after the grace.
        let interrupt = cancel_io::Interrupt::new().ok().map(Arc::new);
        let entered = interrupt.clone();
        let spawned = std::thread::Builder::new().name("mixdog-fs-stream".into()).spawn(move || {
            cancel_io::enter(entered);
            let _ = hold.ticket.started_at.set(Instant::now());
            producer.run(out, hold);
        });
        match spawned {
            Ok(thread) => {
                self.thread = Some(thread);
                self.interrupt = interrupt;
            }
            // The closure, dropped unrun, gave up the slot and ended the queue.
            Err(error) => {
                self.rx = Some(one_item(Err(FsError::new(FsErrorKind::Io { os_code: error.raw_os_error() }, None))));
                self.finished = None;
            }
        }
    }

    /// Waits for a slot and starts the producer. Dropping this wait keeps the producer waiting in the stream. Woken only
    /// when this stream is admitted ([`Ticket::admitted`]): a change of the counts wakes no waiting stream, so a queue of
    /// thousands is not polled whole at each change.
    async fn started(&mut self) {
        let ticket = self.ticket.clone();
        loop {
            let admitted = ticket.admitted.notified();
            let mut admitted = std::pin::pin!(admitted);
            admitted.as_mut().enable();
            if self.try_start() {
                return;
            }
            admitted.await;
        }
    }

    /// The next item, with its weight when it came off the queue, its room not yet given back ([`Control::taken`]).
    async fn pull(&mut self) -> Option<(Result<T, FsError>, Option<usize>)> {
        self.rx.as_ref()?;
        self.started().await;
        let rx = self.rx.as_mut()?;
        let queued = |item: Option<Result<T, FsError>>| {
            item.map(|item| {
                let weight = item.weight();
                (item, Some(weight))
            })
        };
        let item = match self.ctl.deadline.at.filter(|_| !self.late) {
            Some(at) => tokio::select! {
                biased;
                item = rx.recv() => queued(item),
                () = self.ctl.passes(at) => {
                    if self.ctl.in_file.load(Ordering::SeqCst) {
                        self.late = true;
                        queued(rx.recv().await)
                    } else {
                        match rx.try_recv() {
                            Ok(item) => queued(Some(item)),
                            Err(mpsc::error::TryRecvError::Disconnected) => None,
                            Err(mpsc::error::TryRecvError::Empty) => {
                                self.ctl.halt();
                                Some((Err(timed_out(None)), None))
                            }
                        }
                    }
                }
            },
            None => queued(rx.recv().await),
        };
        if matches!(item, None | Some((Err(FsError { kind: FsErrorKind::TimedOut, .. }), _))) {
            self.rx = None;
            // A search read on several threads may have reads and its walk still in flight when it has its answer
            // ([`Parallel`]): they are let go of now, as a dropped stream's are, so one no cancel reaches is given up
            // after the grace and its slot is free while the caller still holds the stream.
            if self.ctl.parallel.load(Ordering::SeqCst) {
                self.ctl.halt();
                self.producers.release(&self.ticket, self.thread.take(), self.interrupt.take());
            }
        }
        item
    }
}
#[async_trait]
impl<T: Weigh + Send + 'static> EventSource<Result<T, FsError>> for Streamed<T> {
    async fn next(&mut self) -> Option<Result<T, FsError>> {
        let (item, weight) = self.pull().await?;
        if let Some(weight) = weight {
            self.ctl.taken(weight);
        }
        Some(item)
    }

    async fn close(&mut self) {
        self.ctl.halt();
        // A producer waiting on a full queue is released; one waiting for a slot never starts.
        self.rx = None;
        self.waiting = None;
        // Counted before the wait, so a caller that drops this `close` leaves the count right.
        self.producers.release(&self.ticket, self.thread.take(), self.interrupt.take());
        if let Some(finished) = self.finished.take()
            && tokio::time::timeout(self.producers.config.grace, finished).await.is_err()
        {
            self.producers.give_up(&self.ticket);
        }
    }
}
impl<T> Drop for Streamed<T> {
    fn drop(&mut self) {
        self.ctl.halt();
        self.producers.release(&self.ticket, self.thread.take(), self.interrupt.take());
    }
}
