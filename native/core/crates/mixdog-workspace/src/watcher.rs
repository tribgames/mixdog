//! The one OS watcher (DS §4.3): a single `notify` backend for the whole core,
//! every consumer attached by reference. Changes are pushed; nothing polls.
//! Events of a watch are collected for a fixed trailing 250 ms window and pushed
//! as one `fs/changed` per kind. A recursive watch of a checkout, or of a folder
//! inside one, also follows its repository's git dirs (a linked worktree keeps
//! them outside the folder, a sub-folder has them above it), skipping the object
//! store; those events carry kind `git`.

use std::collections::BTreeSet;
use std::collections::HashMap;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::sync::Weak;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use std::time::Instant;

use crossbeam_channel::Receiver;
use crossbeam_channel::Sender;
use crossbeam_channel::unbounded;
use notify::EventKind;
use notify::RecommendedWatcher;
use notify::RecursiveMode;
use notify::Watcher;
use notify::event::ModifyKind;

use crate::error::Reason;
use crate::error::WsError;
use crate::error::WsResult;
use crate::pathguard::comparable;
use crate::pathguard::is_within;
use crate::watch::BATCH_WINDOW_MS;
use crate::watch::RootIgnoreMatcher;
use crate::watch::git_event_delivered;
use crate::watch::is_dot_git_ignore_rule_path;
use crate::watch::is_git_ignore_rule_path;
use crate::watch::is_ignore_control_file;
use crate::watch::is_search_pruned_path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ChangeKind {
    Modified,
    Removed,
    Renamed,
    Git,
    Overflow,
}

impl ChangeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Modified => "modified",
            Self::Removed => "removed",
            Self::Renamed => "renamed",
            Self::Git => "git",
            Self::Overflow => "overflow",
        }
    }
}

/// Receives each pushed batch. Called on the watcher's worker thread, and by the end of a [`hold_root`] (its `Overflow`); it must
/// not block.
pub trait ChangeSink: Send + Sync + 'static {
    fn changed(&self, watch_id: &str, paths: Vec<String>, kind: ChangeKind);

    /// Whether this sink handles `watch_id`. Returning `false` allows fan-out sinks to skip cloning
    /// `paths` for watch owners that did not register `watch_id`.
    fn accepts(&self, _watch_id: &str) -> bool {
        true
    }

    /// Receives a shared path slice. Sinks that only inspect paths or share the `Arc` can override
    /// this to avoid cloning `Vec<String>` during fan-out.
    fn changed_shared(&self, watch_id: &str, paths: &Arc<[String]>, kind: ChangeKind) {
        if self.accepts(watch_id) {
            self.changed(watch_id, paths.to_vec(), kind);
        }
    }
}

enum Message {
    Event(notify::Result<notify::Event>, QueuedChange),
    Stop,
}

/// Covers ingress through application, not just the public feed's batch window.
/// The notify callback cannot take the watcher state lock: registering a watch
/// under that lock can wait for the backend thread.
struct QueuedChange(Option<Arc<AtomicUsize>>);

impl QueuedChange {
    fn new(pending: &Arc<AtomicUsize>, event: &notify::Result<notify::Event>) -> Self {
        let changes_coverage = event.as_ref().map_or(true, |event| event.need_rescan() || !matches!(event.kind, EventKind::Access(_)));
        Self(changes_coverage.then(|| {
            pending.fetch_add(1, Ordering::SeqCst);
            pending.clone()
        }))
    }
}

impl Drop for QueuedChange {
    fn drop(&mut self) {
        if let Some(pending) = &self.0 {
            pending.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

/// The path a test awaits a backend event on, and when the first one came ([`await_backend_event`]).
#[cfg(feature = "count-jobs")]
static BACKEND_TOLD: Mutex<Option<(PathBuf, Option<Instant>)>> = Mutex::new(None);

/// When the worker thread took the awaited event from its queue, and when it handed a batch naming the path to the sink
/// ([`worker_took`], [`batch_pushed`]).
#[cfg(feature = "count-jobs")]
static WORKER_STEPS: Mutex<(Option<Instant>, Option<Instant>)> = Mutex::new((None, None));

/// From now on, the first backend callback of a watcher of this process that names `path` in a change (no access event, no error, no
/// pathless rescan) is timed ([`backend_told`]). A test places a late push with it: before that callback the wait is the OS's, after it
/// the service's, which [`worker_took`] and [`batch_pushed`] divide: the event's wait in the worker's queue, the batching window, and
/// what follows the push.
#[cfg(feature = "count-jobs")]
pub fn await_backend_event(path: &Path) {
    *BACKEND_TOLD.lock().unwrap_or_else(PoisonError::into_inner) = Some((path.to_path_buf(), None));
    *WORKER_STEPS.lock().unwrap_or_else(PoisonError::into_inner) = (None, None);
}

/// When the worker thread first took from its queue an event naming the path of [`await_backend_event`]: its batching window starts
/// no later. `None` while it has not.
#[cfg(feature = "count-jobs")]
pub fn worker_took() -> Option<Instant> {
    WORKER_STEPS.lock().unwrap_or_else(PoisonError::into_inner).0
}

/// When the worker thread first handed the sink a batch naming the path of [`await_backend_event`]; `None` while it has not.
#[cfg(feature = "count-jobs")]
pub fn batch_pushed() -> Option<Instant> {
    WORKER_STEPS.lock().unwrap_or_else(PoisonError::into_inner).1
}

/// Whether `named` is the path a test awaits ([`await_backend_event`]).
#[cfg(feature = "count-jobs")]
fn awaited(named: &Path) -> bool {
    BACKEND_TOLD.lock().unwrap_or_else(PoisonError::into_inner).as_ref().is_some_and(|(path, _)| comparable(named) == comparable(path))
}

/// When the event awaited by [`await_backend_event`] first came; `None` while none has.
#[cfg(feature = "count-jobs")]
pub fn backend_told() -> Option<Instant> {
    BACKEND_TOLD.lock().unwrap_or_else(PoisonError::into_inner).as_ref().and_then(|(_, told)| *told)
}

fn enqueue_event(tx: &Sender<Message>, pending: &Arc<AtomicUsize>, event: notify::Result<notify::Event>) {
    if let Ok(event) = &event
        && !event.need_rescan()
        && matches!(event.kind, EventKind::Access(_))
    {
        return;
    }
    #[cfg(feature = "count-jobs")]
    if let Ok(event) = &event
        && !matches!(event.kind, EventKind::Access(_))
        && let Some((path, told)) = BACKEND_TOLD.lock().unwrap_or_else(PoisonError::into_inner).as_mut()
        && told.is_none()
        && event.paths.iter().any(|named| comparable(named) == comparable(path))
    {
        *told = Some(Instant::now());
    }
    let change = QueuedChange::new(pending, &event);
    let _ = tx.send(Message::Event(event, change));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Delivery {
    /// Collects changed paths for a trailing window (`window_ms`) and pushes batches to the sink.
    Batched(u64),
    /// Tracks recursive OS coverage revisions only; never batches paths or pushes to the sink.
    CoverageOnly,
}

struct Sub {
    path: PathBuf,
    recursive: bool,
    git_dirs: Vec<PathBuf>,
    delivery: Delivery,
}

impl Sub {
    fn delivers_events(&self) -> bool {
        matches!(self.delivery, Delivery::Batched(_))
    }

    fn window_ms(&self) -> Option<u64> {
        match self.delivery {
            Delivery::Batched(window_ms) => Some(window_ms),
            Delivery::CoverageOnly => None,
        }
    }
}

#[derive(Default)]
struct OsPath {
    /// The path the watch was registered under (the first one of its case-folded key), and the one the backend knows it by
    /// unless it has a `.` or `..` step ([`Self::given`]).
    path: PathBuf,
    /// `path` resolved, as the backend may name it in events ([`crate::pathguard::resolved`]). Of a path with a `.` or `..`
    /// step: the path it was opened under ([`Self::given`]).
    real: PathBuf,
    /// What the backend was asked to open for this watch and is asked to close for it, and whether recursively; `None` while it
    /// holds none. `path` itself, or of a `path` with a `.` or `..` step its resolution by the OS
    /// ([`crate::pathguard::without_dot_steps`]): the backend is never given such a step.
    given: Option<(PathBuf, bool)>,
    recursive_refs: usize,
    /// Recursive subscribers directly rooted at this path (excludes external git-dir watches).
    recursive_sub_refs: usize,
    direct_refs: usize,
    /// Refcounted git dirs attached by recursive subscribers rooted at this path.
    git_dirs: Vec<(PathBuf, usize)>,
    coverage: Option<Arc<()>>,
    non_ignored_coverage: Option<Arc<()>>,
    ignore_matcher: Option<RootIgnoreMatcher>,
}

/// What a test's backend was asked.
#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq)]
enum Asked {
    Watch(PathBuf, bool),
    Unwatch(PathBuf),
}

enum Backend {
    Os(RecommendedWatcher),
    /// Opens nothing and records what it is asked: a test's controlled watcher sees only the events the test queues.
    #[cfg(test)]
    Recorded(Vec<Asked>),
}

impl Backend {
    fn watch(&mut self, path: &Path, recursive: bool) -> notify::Result<()> {
        match self {
            Self::Os(watcher) => watcher.watch(path, if recursive { RecursiveMode::Recursive } else { RecursiveMode::NonRecursive }),
            #[cfg(test)]
            Self::Recorded(asked) => {
                asked.push(Asked::Watch(path.to_path_buf(), recursive));
                Ok(())
            }
        }
    }

    fn unwatch(&mut self, path: &Path) {
        match self {
            Self::Os(watcher) => {
                let _ = watcher.unwatch(path);
            }
            #[cfg(test)]
            Self::Recorded(asked) => asked.push(Asked::Unwatch(path.to_path_buf())),
        }
    }

    /// Returns once the backend has acted on every unwatch sent to it before: Windows' backend only queues an unwatch for its own
    /// thread, which closes the handle later, and answers a configure request after everything queued ahead of it. The other
    /// backends unwatch within the call. A request the backend did not answer is no proof: an error.
    fn settle(&mut self) -> WsResult<()> {
        #[cfg(windows)]
        match self {
            Self::Os(watcher) => {
                watcher
                    .configure(notify::Config::default())
                    .map_err(|error| WsError::new(Reason::Io, format!("The file watcher did not confirm that it closed its watches: {error}")))?;
            }
            #[cfg(test)]
            Self::Recorded(_) => {}
        }
        Ok(())
    }
}

impl OsPath {
    /// Gives up what the backend holds for this watch; what it is then asked to close: what it was asked to open for it, else
    /// (as ever, though it holds none) the registered path, unless that has a `.` or `..` step.
    fn give_up(&mut self) -> Option<PathBuf> {
        self.given.take().map(|(given, _)| given).or_else(|| (!crate::pathguard::has_dot_step(&self.path)).then(|| self.path.clone()))
    }

    fn arm_coverage(&mut self) {
        self.coverage = Some(Arc::new(()));
        self.non_ignored_coverage = Some(Arc::new(()));
        self.ignore_matcher = None;
    }

    fn clear_coverage(&mut self) {
        self.coverage = None;
        self.non_ignored_coverage = None;
        self.ignore_matcher = None;
    }

    fn bump_all_coverage(&mut self) {
        if self.coverage.is_some() {
            self.coverage = Some(Arc::new(()));
        }
    }

    fn bump_non_ignored_coverage(&mut self) {
        if self.non_ignored_coverage.is_some() {
            self.non_ignored_coverage = Some(Arc::new(()));
        }
    }

    fn add_git_dirs(&mut self, git_dirs: &[PathBuf]) {
        let mut seen = Vec::with_capacity(git_dirs.len());
        for git in git_dirs {
            let key = comparable(git);
            if seen.contains(&key) {
                continue;
            }
            seen.push(key.clone());
            if let Some((_, refs)) = self.git_dirs.iter_mut().find(|(existing, _)| comparable(existing) == key) {
                *refs += 1;
            } else {
                self.git_dirs.push((git.clone(), 1));
            }
        }
    }

    fn remove_git_dirs(&mut self, git_dirs: &[PathBuf]) {
        let mut seen = Vec::with_capacity(git_dirs.len());
        for git in git_dirs {
            let key = comparable(git);
            if seen.contains(&key) {
                continue;
            }
            seen.push(key.clone());
            if let Some(pos) = self.git_dirs.iter().position(|(existing, _)| comparable(existing) == key) {
                self.git_dirs[pos].1 -= 1;
                if self.git_dirs[pos].1 == 0 {
                    self.git_dirs.swap_remove(pos);
                }
            }
        }
    }
}

struct State {
    watcher: Option<Backend>,
    subs: HashMap<String, Sub>,
    batched_subs: usize,
    os: HashMap<PathBuf, OsPath>,
    registry: crate::watch::WatchRegistry,
    /// Told when a hold's end opens a watch's handles again.
    sink: Arc<dyn ChangeSink>,
}

/// The roots no watcher of this process may hold a handle under, one entry per live [`RootHold`].
static HELD: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
/// Every watcher of this process, for a hold to reach the ones it did not create.
static WATCHERS: Mutex<Vec<Weak<Mutex<State>>>> = Mutex::new(Vec::new());

fn held(path: &Path) -> bool {
    HELD.lock().unwrap_or_else(PoisonError::into_inner).iter().any(|root| is_within(root, path))
}

fn live_watchers() -> Vec<Arc<Mutex<State>>> {
    let mut all = WATCHERS.lock().unwrap_or_else(PoisonError::into_inner);
    all.retain(|state| state.strong_count() > 0);
    all.iter().filter_map(Weak::upgrade).collect()
}

/// Keeps every watcher of this process from holding a handle at or under `root` until it is dropped: Windows refuses to rename or
/// delete a folder while a handle is open inside it. When this returns, the handles there are closed; watches registered there in
/// the meantime keep their registration without one. The drop opens them again, unless another hold still covers them, and tells
/// each watch it served `Overflow` (it may have missed changes, and the folder may have been replaced). An error when a watcher
/// could not confirm its handles closed; the hold is ended then.
pub fn hold_root(root: &Path) -> WsResult<RootHold> {
    HELD.lock().unwrap_or_else(PoisonError::into_inner).push(root.to_path_buf());
    let hold = RootHold { root: root.to_path_buf() };
    // After the push: a watch opened from now on sees the hold, and one opened before is closed here.
    for state in live_watchers() {
        state.lock().unwrap_or_else(PoisonError::into_inner).close_under(Some(root))?;
    }
    Ok(hold)
}

/// A live [`hold_root`].
pub struct RootHold {
    root: PathBuf,
}

impl Drop for RootHold {
    fn drop(&mut self) {
        {
            let mut held = HELD.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(at) = held.iter().position(|root| *root == self.root) {
                held.remove(at);
            }
        }
        for state in live_watchers() {
            let (sink, resumed) = {
                let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);
                (state.sink.clone(), state.reopen_under(&self.root))
            };
            for id in resumed {
                sink.changed(&id, Vec::new(), ChangeKind::Overflow);
            }
        }
    }
}

pub struct FolderWatcher {
    state: Arc<Mutex<State>>,
    stop: Sender<Message>,
    pending: Arc<AtomicUsize>,
}

/// The git dir and common dir of the repository a folder belongs to, found as
/// git finds it: the nearest `.git` at or above the folder, so a folder below
/// its repository's root follows that root's metadata. `.git` itself, or the
/// targets a linked worktree's `.git` file names.
#[allow(clippy::disallowed_methods, reason = "a stat per ancestor and two tiny reads, called only inside the lane job that registers a watch")]
pub fn git_dirs_of(dir: &Path) -> Vec<PathBuf> {
    let Some(checkout) = dir.ancestors().find(|folder| folder.join(".git").exists()) else {
        return Vec::new();
    };
    let dot_git = checkout.join(".git");
    let mut dirs = Vec::new();
    if dot_git.is_dir() {
        dirs.push(dot_git);
    } else if let Ok(text) = std::fs::read_to_string(&dot_git)
        && let Some(target) = text.trim().strip_prefix("gitdir:")
    {
        let git_dir = checkout.join(target.trim());
        if let Ok(common) = std::fs::read_to_string(git_dir.join("commondir")) {
            dirs.push(crate::pathguard::lexical(&git_dir.join(common.trim())));
        }
        dirs.push(crate::pathguard::lexical(&git_dir));
    }
    dirs.retain(|d| d.is_dir());
    dirs.dedup();
    dirs
}

/// A watch the backend refused, as Node's `fs.watch` threw it: libuv's code and text for the OS error, `watch '<path>'`.
#[allow(
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "a stat and an open that name a refused watch's error, called only inside the lane job that registers the watch"
)]
fn watch_failure(error: &notify::Error, path: &Path) -> WsError {
    // libuv opens the path itself and fails with what the system said; the backend checks the path first and says it in words of its
    // own, so a path the system cannot even stat is named by that system error.
    if let Err(stat) = std::fs::metadata(path) {
        return crate::nodeerr::io_error(&stat, "watch", path);
    }
    // libuv opens a directory to watch for listing (`FILE_LIST_DIRECTORY`, `FILE_FLAG_BACKUP_SEMANTICS`); a folder the user may not list
    // fails there with the system's own error, which the backend reports as a missing path.
    #[cfg(windows)]
    if path.is_dir() {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        if let Err(open) = std::fs::OpenOptions::new().read(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(path) {
            return crate::nodeerr::io_error(&open, "watch", path);
        }
    }
    let failure = match &error.kind {
        notify::ErrorKind::Io(io) => crate::nodeerr::io_error(io, "watch", path),
        notify::ErrorKind::PathNotFound => crate::nodeerr::io_error(&std::io::ErrorKind::NotFound.into(), "watch", path),
        // The inotify watch limit: libuv's ENOSPC.
        notify::ErrorKind::MaxFilesWatch => WsError::coded("ENOSPC", String::new()),
        _ => WsError::new(Reason::Io, format!("Cannot watch {}: {error}", path.display())),
    };
    // Node names the watch limit in words of its own (`node:internal/fs/watchers` FSWatcher.prototype[kFSWatchStart], Node 22.20).
    if failure.reason == Reason::Coded("ENOSPC") {
        return WsError::coded("ENOSPC", format!("ENOSPC: System limit for number of file watchers reached, watch '{}'", path.display()));
    }
    failure
}

fn classify(kind: &EventKind) -> ChangeKind {
    match kind {
        EventKind::Remove(_) => ChangeKind::Removed,
        EventKind::Modify(ModifyKind::Name(_)) => ChangeKind::Renamed,
        _ => ChangeKind::Modified,
    }
}

/// What follows `root` in `path`; `None` when `path` is neither `root` nor under it.
fn below(root: &Path, path: &Path) -> Option<PathBuf> {
    is_within(root, path).then(|| path.components().skip(root.components().count()).collect())
}

fn joined(root: &Path, rest: &Path) -> PathBuf {
    if rest.as_os_str().is_empty() { root.to_path_buf() } else { root.join(rest) }
}

impl State {
    /// Whether a watch of this watcher holds the very path `given` open at the backend. A path with a `.` or `..` step is
    /// opened under its resolution, which may be a path another watch was registered under as it stands: the backend is asked
    /// to open such a path once, and to close it when the last of them gives it up.
    fn holds(&self, given: &Path) -> Option<bool> {
        self.os.values().find_map(|entry| entry.given.as_ref().filter(|(held, _)| held == given).map(|(_, recursive)| *recursive))
    }

    /// Asks the backend to close `given`, which the watch asking has given up.
    fn close(&mut self, given: &Path) {
        if self.holds(given).is_none()
            && let Some(w) = self.watcher.as_mut()
        {
            w.unwatch(given);
        }
    }

    /// Asks the backend to open `given`; the mode it is open in then. A path another watch holds open is not opened again,
    /// but to become recursive: the watches that held it may have missed changes meanwhile and get a new revision, and when
    /// it does not open they are left without it.
    fn open(&mut self, given: &Path, recursive: bool) -> notify::Result<bool> {
        let held = self.holds(given);
        let State { watcher, os, .. } = self;
        let Some(w) = watcher.as_mut() else { return Ok(recursive) };
        match held {
            None => w.watch(given, recursive).map(|()| recursive),
            Some(open) if open || !recursive => Ok(open),
            Some(_) => {
                w.unwatch(given);
                let opened = w.watch(given, true);
                for entry in os.values_mut().filter(|entry| entry.given.as_ref().is_some_and(|(held, _)| held == given)) {
                    entry.given = opened.is_ok().then(|| (given.to_path_buf(), true));
                    if opened.is_ok() {
                        if entry.coverage.is_some() {
                            entry.arm_coverage();
                        }
                    } else {
                        entry.clear_coverage();
                    }
                }
                opened.map(|()| true)
            }
        }
    }

    fn apply(&mut self, path: &Path) -> WsResult<()> {
        let key = comparable(path);
        let Some(entry) = self.os.get_mut(&key) else { return Ok(()) };
        entry.clear_coverage();
        let recursive = entry.recursive_refs > 0;
        let path = entry.path.clone();
        if self.watcher.is_none() {
            entry.arm_coverage();
            return Ok(());
        }
        if let Some(was) = entry.give_up() {
            self.close(&was);
        }
        // Under a held root the registration stays without a handle; the hold's end opens it.
        if held(&path) {
            return Ok(());
        }
        let dotted = crate::pathguard::has_dot_step(&path);
        // Where a path with a step does not resolve, its watch fails as the backend's own open of it would.
        let given = crate::pathguard::without_dot_steps(&path).map_err(|error| crate::nodeerr::io_error(&error, "watch", &path))?;
        let open = self.open(&given, recursive).map_err(|error| watch_failure(&error, &path))?;
        if let Some(entry) = self.os.get_mut(&key) {
            // Resolved at each open: a hold's end may reopen the watch on a folder that replaced the old one.
            entry.real = if dotted { given.clone() } else { crate::pathguard::resolved(&path) };
            entry.given = Some((given, open));
            entry.arm_coverage();
        }
        Ok(())
    }

    /// Gives up every OS watch at or under `root` (every one for `None`), returning once the backend has closed their handles (and
    /// any it was told to close before).
    fn close_under(&mut self, root: Option<&Path>) -> WsResult<()> {
        if self.watcher.is_none() {
            return Ok(());
        }
        let under: Vec<PathBuf> =
            self.os.iter().filter(|(_, entry)| root.is_none_or(|root| is_within(root, &entry.path))).map(|(key, _)| key.clone()).collect();
        for key in under {
            let Some(entry) = self.os.get_mut(&key) else { continue };
            entry.clear_coverage();
            if let Some(was) = entry.give_up() {
                self.close(&was);
            }
        }
        self.watcher.as_mut().map_or(Ok(()), Backend::settle)
    }

    /// Opens again the OS watches under `root` that no other hold covers; the ids of the event-delivering watches they serve.
    fn reopen_under(&mut self, root: &Path) -> Vec<String> {
        let paths: Vec<PathBuf> = self.os.values().map(|entry| entry.path.clone()).filter(|path| is_within(root, path) && !held(path)).collect();
        for path in &paths {
            // One the mutation left missing stays closed; its watches are told all the same.
            let _ = self.apply(path);
        }
        if self.batched_subs == 0 {
            return Vec::new();
        }
        let reopened: Vec<PathBuf> = paths.iter().map(|path| comparable(path)).collect();
        self.subs
            .iter()
            .filter(|(_, sub)| sub.delivers_events() && std::iter::once(&sub.path).chain(&sub.git_dirs).any(|path| reopened.contains(&comparable(path))))
            .map(|(id, _)| id.clone())
            .collect()
    }

    fn add_os(&mut self, path: &Path, recursive: bool) -> WsResult<()> {
        let entry = self.os.entry(comparable(path)).or_insert_with(|| OsPath { path: path.to_path_buf(), real: path.to_path_buf(), ..OsPath::default() });
        let before = (entry.recursive_refs > 0, entry.direct_refs + entry.recursive_refs > 0);
        let uncovered = entry.coverage.is_none();
        if recursive {
            entry.recursive_refs += 1
        } else {
            entry.direct_refs += 1
        }
        let after = (entry.recursive_refs > 0, true);
        if (before != after || uncovered)
            && let Err(error) = self.apply(path)
        {
            self.remove_os(path, recursive);
            return Err(error);
        }
        Ok(())
    }

    /// A reported path in every form the watches are compared in: first as the backend named it, then with each registered root it
    /// is under replaced by that root's resolved form ([`OsPath::real`]). A backend names a file under one spelling of its folder
    /// only: inotify keeps one path per directory (the one registered last), macOS names the resolved one. The roots were resolved
    /// when their watches opened, so nothing is read from the disk here (a held root admits no handle).
    fn forms(&self, path: &Path) -> Vec<PathBuf> {
        let mut forms = vec![path.to_path_buf()];
        forms.extend(self.os.values().filter_map(|entry| Some(joined(&entry.real, &below(&entry.path, path)?))));
        forms
    }

    /// The path whose `forms` ([`Self::forms`]) these are, as the watch registered at `registered` names it: as the backend named it
    /// when that is the watch's own spelling, else the form under the watch's resolved root, moved to the registered one. `None`
    /// when no form is under the watch.
    fn spelled(&self, registered: &Path, forms: &[PathBuf]) -> Option<PathBuf> {
        if let Some(named) = forms.first().filter(|named| is_within(registered, named)) {
            return Some(named.clone());
        }
        let real = &self.os.get(&comparable(registered))?.real;
        forms.iter().find_map(|form| below(real, form)).map(|rest| joined(registered, &rest))
    }

    fn spelled_with(registered: &Path, real: &Path, forms: &[PathBuf]) -> Option<PathBuf> {
        if let Some(named) = forms.first().filter(|named| is_within(registered, named)) {
            return Some(named.clone());
        }
        forms.iter().find_map(|form| below(real, form)).map(|rest| joined(registered, &rest))
    }

    fn remove_os(&mut self, path: &Path, recursive: bool) {
        let key = comparable(path);
        let Some(entry) = self.os.get_mut(&key) else { return };
        let registered = entry.path.clone();
        let was_recursive = entry.recursive_refs > 0;
        if recursive {
            entry.recursive_refs = entry.recursive_refs.saturating_sub(1)
        } else {
            entry.direct_refs = entry.direct_refs.saturating_sub(1)
        }
        let empty = entry.recursive_refs + entry.direct_refs == 0;
        let still_recursive = entry.recursive_refs > 0;
        if empty {
            if let Some(was) = self.os.remove(&key).and_then(|mut entry| entry.give_up()) {
                self.close(&was);
            }
        } else if was_recursive != still_recursive {
            let _ = self.apply(&registered);
        }
    }
}

impl FolderWatcher {
    pub fn new(sink: Arc<dyn ChangeSink>) -> WsResult<Self> {
        Self::build(sink, true)
    }

    /// A watcher whose backend opens nothing and records what it is asked ([`Backend::Recorded`]): it sees only the events a
    /// test queues (`queue_test_change`).
    #[cfg(test)]
    pub(crate) fn without_backend(sink: Arc<dyn ChangeSink>) -> Self {
        Self::build(sink, false).expect("a watcher without a backend starts")
    }

    /// What the recording backend of [`Self::without_backend`] was asked so far.
    #[cfg(test)]
    fn asked(&self) -> Vec<Asked> {
        match &self.lock().watcher {
            Some(Backend::Recorded(asked)) => asked.clone(),
            _ => Vec::new(),
        }
    }

    fn build(sink: Arc<dyn ChangeSink>, backend: bool) -> WsResult<Self> {
        let (tx, rx) = unbounded::<Message>();
        let callback_tx = tx.clone();
        let pending = Arc::new(AtomicUsize::new(0));
        let callback_pending = pending.clone();
        let watcher = if backend {
            Backend::Os(
                notify::recommended_watcher(move |event| {
                    enqueue_event(&callback_tx, &callback_pending, event);
                })
                .map_err(|e| WsError::new(Reason::Io, format!("Cannot start the file watcher: {e}")))?,
            )
        } else {
            #[cfg(test)]
            {
                Backend::Recorded(Vec::new())
            }
            #[cfg(not(test))]
            unreachable!("only a test builds a watcher without the OS backend")
        };
        let state = Arc::new(Mutex::new(State {
            watcher: Some(watcher),
            subs: HashMap::new(),
            batched_subs: 0,
            os: HashMap::new(),
            registry: crate::watch::WatchRegistry::default(),
            sink: sink.clone(),
        }));
        WATCHERS.lock().unwrap_or_else(PoisonError::into_inner).push(Arc::downgrade(&state));
        let worker_state = state.clone();
        std::thread::Builder::new()
            .name("mixdog-fs-watcher".into())
            .spawn(move || run(rx, worker_state, sink))
            .map_err(|e| WsError::new(Reason::Io, e.to_string()))?;
        Ok(Self { state, stop: tx, pending })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().expect("watcher state")
    }

    /// Attaches `id` to `path`. Consumers of one `(path, recursive)` share one OS watch. Its events are pushed after the standard
    /// [`BATCH_WINDOW_MS`] window.
    pub fn watch(&self, id: &str, path: &Path, recursive: bool) -> WsResult<()> {
        self.watch_windowed(id, path, recursive, BATCH_WINDOW_MS)
    }

    /// Attaches `id` to `path` only if `allow` returns `true` under the watcher lock, preventing a watch from opening after its
    /// owner slot was already released concurrently.
    pub fn watch_if(&self, id: &str, path: &Path, recursive: bool, allow: impl FnOnce() -> bool) -> WsResult<bool> {
        let mut state = self.lock();
        if !allow() {
            return Ok(false);
        }
        Self::attach(&mut state, id, path, recursive, Delivery::Batched(BATCH_WINDOW_MS))?;
        Ok(true)
    }

    /// [`Self::watch`] with this watch's own batch window: its events are pushed `window_ms` after the first of a burst. The window is
    /// the watch's alone; every other watch keeps its own, and consumers of one OS watch share the events, not the timing.
    pub fn watch_windowed(&self, id: &str, path: &Path, recursive: bool, window_ms: u64) -> WsResult<()> {
        let mut state = self.lock();
        Self::attach(&mut state, id, path, recursive, Delivery::Batched(window_ms))
    }

    /// Attaches a coverage-only recursive watch `id` to `path`: shares OS watches and maintains
    /// coverage revisions like a recursive [`Self::watch`], without batching path strings or
    /// pushing events to the sink.
    pub fn watch_coverage(&self, id: &str, path: &Path) -> WsResult<()> {
        let mut state = self.lock();
        Self::attach(&mut state, id, path, true, Delivery::CoverageOnly)
    }

    fn attach(state: &mut State, id: &str, path: &Path, recursive: bool, delivery: Delivery) -> WsResult<()> {
        if state.subs.contains_key(id) {
            return Err(WsError::invalid("Watch id is already in use."));
        }
        let git_dirs = if recursive { git_dirs_of(path) } else { Vec::new() };
        state.registry.add(path, recursive);
        state.add_os(path, recursive).inspect_err(|_| {
            state.registry.remove(path, recursive);
        })?;
        if recursive && let Some(entry) = state.os.get_mut(&comparable(path)) {
            entry.recursive_sub_refs += 1;
            entry.add_git_dirs(&git_dirs);
        }
        for git in git_dirs.iter().filter(|g| !is_within(path, g)) {
            // A git dir that cannot be watched only loses its own events.
            let _ = state.add_os(git, true);
        }
        if matches!(delivery, Delivery::Batched(_)) {
            state.batched_subs += 1;
        }
        state.subs.insert(id.to_owned(), Sub { path: path.to_path_buf(), recursive, git_dirs, delivery });
        Ok(())
    }

    pub fn unwatch(&self, id: &str) {
        let mut state = self.lock();
        let Some(sub) = state.subs.remove(id) else { return };
        if sub.delivers_events() {
            state.batched_subs = state.batched_subs.saturating_sub(1);
        }
        if sub.recursive
            && let Some(entry) = state.os.get_mut(&comparable(&sub.path))
        {
            entry.recursive_sub_refs = entry.recursive_sub_refs.saturating_sub(1);
            entry.remove_git_dirs(&sub.git_dirs);
        }
        state.registry.remove(&sub.path, sub.recursive);
        state.remove_os(&sub.path, sub.recursive);
        for git in sub.git_dirs.iter().filter(|g| !is_within(&sub.path, g)) {
            state.remove_os(git, true);
        }
    }

    /// Subscriber ids whose watched path, resolved OS path, backend handle path, or attached git dirs lie at or under any root in `roots`.
    pub fn subs_under(&self, roots: &[PathBuf]) -> Vec<String> {
        let state = self.lock();
        let within = |path: &Path| roots.iter().any(|root| is_within(root, path));
        let path_under = |path: &Path| {
            within(path)
                || state
                    .os
                    .get(&comparable(path))
                    .is_some_and(|entry| within(&entry.path) || within(&entry.real) || entry.given.as_ref().is_some_and(|(given, _)| within(given)))
        };
        state.subs.iter().filter(|(_, sub)| std::iter::once(&sub.path).chain(&sub.git_dirs).any(|path| path_under(path))).map(|(id, _)| id.clone()).collect()
    }

    /// Waits for the OS backend to finish closing every handle unwatched before this call.
    pub fn settle(&self) -> WsResult<()> {
        let mut state = self.lock();
        state.watcher.as_mut().map_or(Ok(()), Backend::settle)
    }

    /// The current root revision under uninterrupted recursive coverage, shared
    /// by all subscribers. `None` means the registration cannot validate a cache.
    #[cfg(test)]
    pub(crate) fn coverage(&self, id: &str) -> Option<Arc<()>> {
        self.coverage_for(id, true)
    }

    /// Like [`Self::coverage`], choosing between all changes (`include_ignored = true`)
    /// and non-ignored changes (`include_ignored = false`, which skips build/dependency/git
    /// noise while still invalidating on ignore control files and rescans).
    pub(crate) fn coverage_for(&self, id: &str, include_ignored: bool) -> Option<Arc<()>> {
        let state = self.lock();
        if self.pending.load(Ordering::SeqCst) != 0 {
            return None;
        }
        let sub = state.subs.get(id).filter(|sub| sub.recursive)?;
        let os = state.os.get(&comparable(&sub.path))?;
        if include_ignored { os.coverage.clone() } else { os.non_ignored_coverage.clone() }
    }

    /// A cache can borrow an existing recursive watch, but not a direct watch
    /// or a registration whose backend has lost coverage.
    pub fn recursive_revision(&self, path: &Path) -> Option<Arc<()>> {
        self.recursive_revision_for(path, true)
    }

    /// Like [`Self::recursive_revision`], selecting either all-changes coverage
    /// (`include_ignored = true`) or non-ignored coverage (`include_ignored = false`).
    pub fn recursive_revision_for(&self, path: &Path, include_ignored: bool) -> Option<Arc<()>> {
        let state = self.lock();
        if self.pending.load(Ordering::SeqCst) != 0 {
            return None;
        }
        state
            .subs
            .values()
            .filter(|sub| sub.recursive && is_within(&sub.path, path))
            .filter_map(|sub| {
                let os = state.os.get(&comparable(&sub.path))?;
                let revision = if include_ignored { os.coverage.as_ref()? } else { os.non_ignored_coverage.as_ref()? };
                let git_covered = sub
                    .git_dirs
                    .iter()
                    .filter(|dir| !is_within(&sub.path, dir))
                    .all(|dir| state.os.get(&comparable(dir)).is_some_and(|watch| watch.recursive_refs > 0 && watch.coverage.is_some()));
                git_covered.then_some((sub.path.components().count(), revision))
            })
            .min_by_key(|(depth, _)| *depth)
            .map(|(_, revision)| revision.clone())
    }

    /// Live OS watches (shared ones counted once).
    pub fn open_watches(&self) -> usize {
        self.lock().os.len()
    }

    /// The batch window watch `id` was registered with; `None` for an id not watched or a coverage-only watch.
    #[cfg(feature = "count-jobs")]
    pub fn window_of(&self, id: &str) -> Option<u64> {
        self.lock().subs.get(id).and_then(Sub::window_ms)
    }
}

impl Drop for FolderWatcher {
    fn drop(&mut self) {
        let _ = self.stop.send(Message::Stop);
        let mut state = self.lock();
        // Closed before the backend goes: its own stop closes them later, on its thread (see `hold_root`).
        // Nothing is left to do for a backend that did not answer.
        let _ = state.close_under(None);
        state.watcher = None;
    }
}

type Pending = HashMap<(String, ChangeKind), BTreeSet<String>>;

fn route(state: &mut State, event: &notify::Event, pending: &mut Pending) {
    if matches!(event.kind, EventKind::Access(_)) || event.paths.is_empty() || state.subs.is_empty() {
        return;
    }
    let track_coverage = state.os.values().any(|os| os.recursive_sub_refs > 0 && os.coverage.is_some());
    let deliver_events = state.batched_subs > 0;
    if !track_coverage && !deliver_events {
        return;
    }
    let base_kind = classify(&event.kind);
    let mut changed_all_roots = BTreeSet::new();
    let mut changed_non_ignored_roots = BTreeSet::new();
    let mut invalidate_ignore_roots = BTreeSet::new();
    let mut ignore_candidates: Vec<(PathBuf, PathBuf)> = Vec::new();
    for reported in &event.paths {
        // Matched by resolved root, whatever spelling the backend named the file in; each watch takes it in its own spelling: two
        // watches may name one folder through different links.
        let forms = state.forms(reported);
        if track_coverage {
            // All-changes coverage observes every event, including ignored folders and git internals;
            // non-ignored coverage evaluates the root's cached ignore rules while unconditionally
            // pruning `.git` / `node_modules` and always invalidating on ignore control files.
            // Evaluated once per recursive root so coverage-only subscribers never duplicate work.
            for (root_key, os) in &state.os {
                if os.recursive_sub_refs == 0 || os.coverage.is_none() {
                    continue;
                }
                let in_folder = State::spelled_with(&os.path, &os.real, &forms);
                let mut matched_git = false;
                let mut recognized_as_git_by_all = false;
                for (git, refs) in &os.git_dirs {
                    let git_path = in_folder.as_ref().and_then(|path| is_within(git, path).then(|| path.clone())).or_else(|| state.spelled(git, &forms));
                    if let Some(path) = git_path {
                        matched_git = true;
                        // A git dir known to only some subscribers still counts as a folder path for the rest.
                        if *refs == os.recursive_sub_refs {
                            recognized_as_git_by_all = true;
                        }
                        let relative = below(git, &path).unwrap_or_default();
                        if is_git_ignore_rule_path(&relative) {
                            invalidate_ignore_roots.insert(root_key.clone());
                            changed_non_ignored_roots.insert(root_key.clone());
                        }
                    }
                }
                if matched_git || in_folder.is_some() {
                    changed_all_roots.insert(root_key.clone());
                }
                if !recognized_as_git_by_all && let Some(path) = in_folder {
                    let relative = below(&os.path, &path).unwrap_or_default();
                    if is_ignore_control_file(&relative) || is_dot_git_ignore_rule_path(&relative) {
                        invalidate_ignore_roots.insert(root_key.clone());
                        changed_non_ignored_roots.insert(root_key.clone());
                    } else if !changed_non_ignored_roots.contains(root_key) && !is_search_pruned_path(&relative) {
                        ignore_candidates.push((root_key.clone(), relative));
                    }
                }
            }
        }
        if deliver_events {
            for (id, sub) in &state.subs {
                if !sub.delivers_events() {
                    continue;
                }
                let in_folder = state.spelled(&sub.path, &forms);
                let in_git = in_folder
                    .as_ref()
                    .and_then(|path| sub.git_dirs.iter().find(|g| is_within(g, path)).map(|g| (g.as_path(), path.clone())))
                    .or_else(|| sub.git_dirs.iter().find_map(|g| state.spelled(g, &forms).map(|path| (g.as_path(), path))));
                let (path, kind) = match (in_git, in_folder) {
                    (Some((git, path)), _) => {
                        let relative = below(git, &path).unwrap_or_default();
                        if !git_event_delivered(&relative) {
                            continue;
                        }
                        (path, ChangeKind::Git)
                    }
                    (None, Some(path)) => {
                        if sub.recursive || path.parent().is_some_and(|p| comparable(p) == comparable(&sub.path)) || comparable(&path) == comparable(&sub.path)
                        {
                            (path, base_kind)
                        } else {
                            continue;
                        }
                    }
                    (None, None) => continue,
                };
                pending.entry((id.clone(), kind)).or_default().insert(path.to_string_lossy().into_owned());
            }
        }
    }
    for root in &invalidate_ignore_roots {
        if let Some(os) = state.os.get_mut(root) {
            os.ignore_matcher = None;
        }
    }
    for (root_key, relative) in ignore_candidates {
        if changed_non_ignored_roots.contains(&root_key) {
            continue;
        }
        let Some(os) = state.os.get_mut(&root_key) else {
            continue;
        };
        if os.non_ignored_coverage.is_none() {
            continue;
        }
        if held(&os.path) {
            changed_non_ignored_roots.insert(root_key);
            continue;
        }
        let matcher_root = os.real.clone();
        let matcher = os.ignore_matcher.get_or_insert_with(|| RootIgnoreMatcher::for_search(&matcher_root));
        if !matcher.is_search_noise(&relative) {
            changed_non_ignored_roots.insert(root_key);
        }
    }
    // Search freshness follows the OS root, not the subscriber that owned a
    // queued batch. The subscriber can disappear before that batch is pushed.
    for root in changed_all_roots {
        if let Some(path) = state.os.get_mut(&root) {
            path.bump_all_coverage();
        }
    }
    for root in changed_non_ignored_roots {
        if let Some(path) = state.os.get_mut(&root) {
            path.bump_non_ignored_coverage();
        }
    }
}

type Batch = Vec<((String, ChangeKind), BTreeSet<String>)>;

/// The fixed trailing window of each watch: the first event of a burst for a watch fixes that watch's deadline (its own
/// `window_ms`), later events join the same batch without moving it. Time is an argument, so the window is testable without a
/// clock.
#[derive(Default)]
struct Batcher {
    pending: Pending,
    flush_at: HashMap<String, Instant>,
}

impl Batcher {
    fn event(&mut self, state: &mut State, event: &notify::Event, now: Instant) {
        if event.need_rescan() {
            // A pathless event can conceal loss of the watch itself.
            self.lost(state, now);
            return;
        }
        if matches!(classify(&event.kind), ChangeKind::Removed | ChangeKind::Renamed) {
            let affected: Vec<PathBuf> = event.paths.iter().flat_map(|path| state.forms(path)).collect();
            for (root, path) in &mut state.os {
                if affected.iter().any(|affected| is_within(affected, root) || is_within(affected, &path.real)) {
                    path.clear_coverage();
                }
            }
        }
        route(state, event, &mut self.pending);
        self.arm(state, now);
    }

    /// Fixes the deadline of every watch that has events collected and none yet.
    fn arm(&mut self, state: &State, now: Instant) {
        for (id, _) in self.pending.keys() {
            if !self.flush_at.contains_key(id) {
                let window_ms = state.subs.get(id).and_then(Sub::window_ms).unwrap_or(BATCH_WINDOW_MS);
                self.flush_at.insert(id.clone(), now + Duration::from_millis(window_ms));
            }
        }
    }

    fn overflow(&mut self, state: &State, now: Instant) {
        if state.batched_subs == 0 {
            return;
        }
        for (id, sub) in &state.subs {
            if sub.delivers_events() {
                self.pending.entry((id.clone(), ChangeKind::Overflow)).or_default();
            }
        }
        self.arm(state, now);
    }

    /// A backend error cannot establish which registrations still cover their roots.
    fn lost(&mut self, state: &mut State, now: Instant) {
        for path in state.os.values_mut() {
            path.clear_coverage();
        }
        self.overflow(state, now);
    }

    /// The earliest deadline of a watch with events collected.
    fn deadline(&self) -> Option<Instant> {
        self.flush_at.values().min().copied()
    }

    /// The batches of the watches whose deadline has come; the others keep collecting.
    fn flush(&mut self, now: Instant) -> Batch {
        let due: Vec<String> = self.flush_at.iter().filter(|(_, at)| **at <= now).map(|(id, _)| id.clone()).collect();
        for id in &due {
            self.flush_at.remove(id);
        }
        let keys: Vec<(String, ChangeKind)> = self.pending.keys().filter(|(id, _)| due.contains(id)).cloned().collect();
        let mut batch: Batch = keys.into_iter().filter_map(|key| self.pending.remove(&key).map(|paths| (key, paths))).collect();
        batch.sort_by(|a, b| a.0.cmp(&b.0));
        batch
    }
}

#[cfg(test)]
pub(crate) fn queue_test_change(watcher: &FolderWatcher, path: PathBuf) {
    let event = notify::Event::new(EventKind::Modify(ModifyKind::Any)).add_path(path);
    let mut batcher = Batcher::default();
    batcher.event(&mut watcher.lock(), &event, Instant::now());
    // Deliberately do not deliver the batch: search freshness must not depend on it.
}

#[cfg(test)]
pub(crate) fn test_route_change(watcher: &FolderWatcher, path: PathBuf) -> Vec<(String, ChangeKind, Vec<String>)> {
    let event = notify::Event::new(EventKind::Modify(ModifyKind::Any)).add_path(path);
    let now = Instant::now();
    let mut batcher = Batcher::default();
    batcher.event(&mut watcher.lock(), &event, now);
    batcher.flush(now + Duration::from_millis(BATCH_WINDOW_MS)).into_iter().map(|((id, kind), paths)| (id, kind, paths.into_iter().collect())).collect()
}

fn run(rx: Receiver<Message>, state: Arc<Mutex<State>>, sink: Arc<dyn ChangeSink>) {
    let mut batcher = Batcher::default();
    loop {
        let message = match batcher.deadline() {
            Some(deadline) => match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(m) => Some(m),
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => None,
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => return,
            },
            None => match rx.recv() {
                Ok(m) => Some(m),
                Err(_) => return,
            },
        };
        let now = Instant::now();
        match message {
            Some(Message::Stop) => return,
            Some(Message::Event(event, queued)) => {
                #[cfg(feature = "count-jobs")]
                if let Ok(event) = &event
                    && !matches!(event.kind, EventKind::Access(_))
                    && event.paths.iter().any(|named| awaited(named))
                {
                    WORKER_STEPS.lock().unwrap_or_else(PoisonError::into_inner).0.get_or_insert(now);
                }
                let mut state = state.lock().expect("watcher state");
                match event {
                    Ok(event) => batcher.event(&mut state, &event, now),
                    Err(_) => batcher.lost(&mut state, now),
                }
                drop(queued);
            }
            None => {}
        }
        if batcher.deadline().is_some_and(|deadline| deadline <= now) {
            for ((id, kind), paths) in batcher.flush(now) {
                #[cfg(feature = "count-jobs")]
                if paths.iter().any(|named| awaited(Path::new(named))) {
                    WORKER_STEPS.lock().unwrap_or_else(PoisonError::into_inner).1.get_or_insert_with(Instant::now);
                }
                if sink.accepts(&id) {
                    sink.changed(&id, paths.into_iter().collect(), kind);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The watcher limit (inotify's `max_user_watches`) is answered as Node words it: libuv's ENOSPC with Node's own text in place of
    /// "no space left on device" (`node:internal/fs/watchers` FSWatcher.prototype[kFSWatchStart], Node 22.20).
    #[test]
    fn a_watch_over_the_watcher_limit_says_what_node_says() {
        let dir = tempfile::tempdir().unwrap();
        let error = watch_failure(&notify::Error::new(notify::ErrorKind::MaxFilesWatch), dir.path());
        assert_eq!(error.reason, Reason::Coded("ENOSPC"));
        assert_eq!(error.message, format!("ENOSPC: System limit for number of file watchers reached, watch '{}'", dir.path().display()));
    }
    use std::sync::mpsc;

    struct Collect(Mutex<mpsc::Sender<(String, Vec<String>, ChangeKind)>>);
    impl ChangeSink for Collect {
        fn changed(&self, id: &str, paths: Vec<String>, kind: ChangeKind) {
            let _ = self.0.lock().unwrap().send((id.to_owned(), paths, kind));
        }
    }

    fn watcher() -> (FolderWatcher, mpsc::Receiver<(String, Vec<String>, ChangeKind)>) {
        let (tx, rx) = mpsc::channel();
        (FolderWatcher::new(Arc::new(Collect(Mutex::new(tx)))).unwrap(), rx)
    }

    #[test]
    fn burst_is_batched_covers_all_paths_and_shares_one_os_watch() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::pathguard::canonical(dir.path()).unwrap();
        let (watcher, rx) = watcher();
        watcher.watch("w1", &root, true).unwrap();
        watcher.watch("w2", &root, true).unwrap();
        assert_eq!(watcher.open_watches(), 1);
        // Synthetic backend events and synthetic instants: the window is a function of the first
        // event's time alone, so no clock or OS timing is involved.
        let start = Instant::now();
        let mut batcher = Batcher::default();
        {
            let mut state = watcher.lock();
            for i in 0..200u32 {
                let event = notify::Event::new(EventKind::Modify(ModifyKind::Any)).add_path(root.join(format!("f{i}.txt")));
                batcher.event(&mut state, &event, start + Duration::from_millis(u64::from(i)));
            }
        }
        assert_eq!(batcher.deadline(), Some(start + Duration::from_millis(BATCH_WINDOW_MS)), "later events must not move the window");
        let batch = batcher.flush(start + Duration::from_millis(BATCH_WINDOW_MS));
        assert!(batcher.deadline().is_none());
        // One notification per watch, each covering every path.
        assert_eq!(batch.len(), 2);
        for ((id, kind), paths) in &batch {
            assert!(id == "w1" || id == "w2");
            assert_eq!(*kind, ChangeKind::Modified);
            assert_eq!(paths.iter().filter(|p| p.ends_with(".txt")).count(), 200);
        }
        drop(rx);
        watcher.unwatch("w1");
        watcher.unwatch("w2");
        assert_eq!(watcher.open_watches(), 0);
    }

    /// A watch with its own window is pushed when that window ends, ahead of a watch on the standard one, which keeps collecting.
    #[test]
    fn a_watch_with_its_own_window_is_pushed_on_it_and_others_keep_theirs() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::pathguard::canonical(dir.path()).unwrap();
        let (watcher, _rx) = watcher();
        watcher.watch_windowed("fast", &root, false, 40).unwrap();
        watcher.watch("slow", &root, false).unwrap();
        let start = Instant::now();
        let mut batcher = Batcher::default();
        {
            let mut state = watcher.lock();
            let event = notify::Event::new(EventKind::Modify(ModifyKind::Any)).add_path(root.join("a.txt"));
            batcher.event(&mut state, &event, start);
        }
        assert_eq!(batcher.deadline(), Some(start + Duration::from_millis(40)));
        let first = batcher.flush(start + Duration::from_millis(40));
        assert_eq!(first.iter().map(|((id, _), _)| id.as_str()).collect::<Vec<_>>(), ["fast"]);
        assert_eq!(batcher.deadline(), Some(start + Duration::from_millis(BATCH_WINDOW_MS)), "the other watch is not hurried");
        let second = batcher.flush(start + Duration::from_millis(BATCH_WINDOW_MS));
        assert_eq!(second.iter().map(|((id, _), _)| id.as_str()).collect::<Vec<_>>(), ["slow"]);
    }

    #[test]
    fn an_enqueued_change_blocks_coverage_before_the_worker_applies_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::pathguard::canonical(dir.path()).unwrap();
        // Drive synthetic events without an OS watcher so platform directory-creation events (macOS FSEvents) cannot race `pending`.
        let watcher = recording();
        watcher.watch("root", &root, true).unwrap();
        let before = watcher.recursive_revision(&root).unwrap();
        let (tx, worker_queue) = unbounded();
        let event = notify::Event::new(EventKind::Modify(ModifyKind::Any)).add_path(root.join("changed.txt"));
        enqueue_event(&tx, &watcher.pending, Ok(event));
        assert!(watcher.recursive_revision(&root).is_none());
        let Message::Event(Ok(event), queued) = worker_queue.recv().unwrap() else { panic!("queued change") };
        Batcher::default().event(&mut watcher.lock(), &event, Instant::now());
        assert!(watcher.recursive_revision(&root).is_none());
        drop(queued);
        assert!(!Arc::ptr_eq(&before, &watcher.recursive_revision(&root).unwrap()));
    }

    /// A watcher whose backend records what it is asked.
    fn recording() -> FolderWatcher {
        FolderWatcher::without_backend(Arc::new(Collect(Mutex::new(mpsc::channel().0))))
    }

    /// What a change of `changed`, named as the backend names it, gives each watch at the end of its window.
    fn batch_of(watcher: &FolderWatcher, changed: &Path) -> Batch {
        let (mut batcher, now) = (Batcher::default(), Instant::now());
        let event = notify::Event::new(EventKind::Modify(ModifyKind::Any)).add_path(changed.to_path_buf());
        batcher.event(&mut watcher.lock(), &event, now);
        batcher.flush(now + Duration::from_millis(BATCH_WINDOW_MS))
    }

    fn modified(id: &str, path: PathBuf) -> ((String, ChangeKind), BTreeSet<String>) {
        ((id.to_owned(), ChangeKind::Modified), BTreeSet::from([path.to_string_lossy().into_owned()]))
    }

    /// An install as a composed core watches it: `<base>/js/src` with `agents` in it, registered through `<base>/core/..`.
    /// Answers `(the tempdir, base, src, the spelling through core)`.
    fn install() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let base = crate::pathguard::canonical(dir.path()).unwrap();
        let src = base.join("js").join("src");
        std::fs::create_dir_all(src.join("agents")).unwrap();
        std::fs::create_dir_all(base.join("core")).unwrap();
        let through = base.join("core").join("..").join("js").join("src");
        (dir, base, src, through)
    }

    /// What the backend is asked to open and to close never holds a `.` or a `..`, whatever a watch was registered through, and
    /// also once its folder is gone: macOS' backend walks a path it cannot reach and never comes back from one
    /// ([`crate::pathguard::dotless`]). A composed core watches `<install>/core/../js/src`; the close of that watch never ended
    /// once the folder had been removed, and a test's runtime with it (release gate run 45099074939).
    #[test]
    fn the_backend_is_asked_no_path_with_a_dot_step_to_open_or_to_close() {
        let (_dir, base, src, through) = install();
        let watcher = recording();
        watcher.watch("parent", &through, false).unwrap();
        watcher.watch("root", &through.join(".").join("agents"), true).unwrap();
        assert_eq!(batch_of(&watcher, &src.join("a.txt")), [modified("parent", through.join("a.txt"))], "in the spelling it was registered in");
        std::fs::remove_dir_all(&base).unwrap();
        watcher.watch("late", &through, true).expect_err("the folder is gone");
        watcher.unwatch("root");
        watcher.unwatch("parent");
        let asked = watcher.asked();
        for path in asked.iter().map(|asked| match asked {
            Asked::Watch(path, _) | Asked::Unwatch(path) => path,
        }) {
            let stepped = path.components().any(|step| matches!(step, std::path::Component::CurDir | std::path::Component::ParentDir));
            assert!(!stepped && !path.to_string_lossy().contains("/./"), "the backend was asked {}", path.display());
        }
        let agents = src.join("agents");
        assert_eq!(asked, [Asked::Watch(src.clone(), false), Asked::Watch(agents.clone(), true), Asked::Unwatch(src), Asked::Unwatch(agents)]);
    }

    /// The same order on the OS's own backend: the watches close after their folder is gone.
    #[test]
    fn a_watch_registered_through_a_parent_step_closes_after_its_folder_is_gone() {
        let (_dir, base, _src, through) = install();
        let (watcher, _rx) = watcher();
        watcher.watch("parent", &through, false).unwrap();
        watcher.watch("root", &through.join("agents"), true).unwrap();
        // Windows keeps a folder a handle is open in; what it refuses to remove stays.
        let _ = std::fs::remove_dir_all(&base);
        watcher.unwatch("root");
        drop(watcher);
    }

    /// A watch through `<base>/core/..` that is opened again after `core` is gone (as a hold's end or a change of mode opens
    /// it) has what the OS answers: Unix no longer resolves the path, so the watch is closed, fails and claims no coverage;
    /// Windows applies `..` to the text and opens the folder. With `core` back it opens everywhere and covers again, its
    /// events in the spelling it was registered in.
    #[test]
    fn a_watch_through_a_parent_step_fails_while_that_folder_is_gone_and_covers_again_once_it_is_back() {
        let (_dir, base, src, through) = install();
        let watcher = recording();
        watcher.watch("w", &through, true).unwrap();
        let (open, close) = (Asked::Watch(src.clone(), true), Asked::Unwatch(src.clone()));
        std::fs::remove_dir(base.join("core")).unwrap();
        let opened = watcher.lock().apply(&through).is_ok();
        assert_eq!(opened, cfg!(windows), "`..` after a folder that is gone is the OS's answer");
        assert_eq!(watcher.recursive_revision(&through).is_some(), opened);
        let mut asked = vec![open.clone(), close.clone()];
        asked.extend(opened.then(|| open.clone()));
        assert_eq!(watcher.asked(), asked);

        std::fs::create_dir(base.join("core")).unwrap();
        watcher.lock().apply(&through).unwrap();
        asked.extend(opened.then(|| close.clone()));
        asked.push(open);
        assert_eq!(watcher.asked(), asked);
        assert!(watcher.recursive_revision(&through).is_some());
        assert_eq!(batch_of(&watcher, &src.join("b.txt")), [modified("w", through.join("b.txt"))]);
    }

    /// A path with a `..` step is opened under its resolution, which here is the very path another watch is registered under.
    /// The backend is asked to open that path once and to close it once, when the last of the two goes, whichever is registered
    /// first and whichever goes first (Windows' backend replaces a watch opened twice without closing its handle); each gets
    /// every event in its own spelling for as long as it is registered, and the one that stays misses nothing.
    #[test]
    fn a_path_opened_for_two_watches_is_opened_once_and_closed_when_the_last_of_them_goes() {
        let (_dir, _base, src, through) = install();
        let spelling = |id: &str| if id == "plain" { src.clone() } else { through.clone() };
        let (open, close) = (Asked::Watch(src.clone(), true), Asked::Unwatch(src.clone()));
        for (order, leaves_first) in
            [(["plain", "through"], "plain"), (["plain", "through"], "through"), (["through", "plain"], "plain"), (["through", "plain"], "through")]
        {
            let case = format!("registered {order:?}, {leaves_first} goes first");
            let stays = if leaves_first == "plain" { "through" } else { "plain" };
            let watcher = recording();
            for id in order {
                watcher.watch(id, &spelling(id), true).unwrap();
            }
            // A watch registered without a step is closed before it is opened, as ever, when nothing holds its path yet.
            let mut asked = if order[0] == "plain" { vec![close.clone(), open.clone()] } else { vec![open.clone()] };
            assert_eq!(watcher.asked(), asked, "{case}");
            assert_eq!(watcher.open_watches(), 2, "{case}");
            assert_eq!(batch_of(&watcher, &src.join("a.txt")), [modified("plain", src.join("a.txt")), modified("through", through.join("a.txt"))], "{case}");
            let before = watcher.recursive_revision(&spelling(stays)).expect("covered");
            watcher.unwatch(leaves_first);
            assert_eq!(watcher.asked(), asked, "{case}: the path stays open for the other watch");
            assert!(Arc::ptr_eq(&before, &watcher.recursive_revision(&spelling(stays)).expect("covered")), "{case}: nothing was missed");
            assert_eq!(batch_of(&watcher, &src.join("b.txt")), [modified(stays, spelling(stays).join("b.txt"))], "{case}");
            watcher.unwatch(stays);
            asked.push(close.clone());
            assert_eq!(watcher.asked(), asked, "{case}");
            assert_eq!(watcher.open_watches(), 0, "{case}");
        }
    }

    /// A hold closes the handles under its root before it returns (Windows renames the folder at once), keeps a watch registered
    /// meanwhile without one, never touches the watch of a folder outside it, and at its end opens them again on the new folder
    /// with an `Overflow` to each watch it served. The watch outside is read on a watcher whose backend records what it is asked
    /// and reports nothing of its own, beside one under the root: an OS backend reports events of a folder it watches (macOS its
    /// creation, made just before the watch opened), and each event is a revision of the watch.
    #[test]
    fn a_held_root_has_no_handle_until_the_hold_ends_and_other_watches_keep_theirs() {
        let dir = tempfile::tempdir().unwrap();
        let base = crate::pathguard::canonical(dir.path()).unwrap();
        let (root, other) = (base.join("plugin"), base.join("other"));
        std::fs::create_dir_all(root.join("skills")).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let (watcher, rx) = watcher();
        watcher.watch("skills", &root.join("skills"), true).unwrap();
        let recorded = recording();
        recorded.watch("skills", &root.join("skills"), true).unwrap();
        recorded.watch("other", &other, true).unwrap();
        let (untouched, before) = (recorded.recursive_revision(&other).unwrap(), recorded.asked().len());
        let hold = hold_root(&root).unwrap();
        assert!(watcher.recursive_revision(&root.join("skills")).is_none());
        watcher.watch("late", &root, false).unwrap();
        std::fs::rename(&root, base.join("plugin.backup")).expect("no handle is open under the held root");
        std::fs::create_dir_all(root.join("skills")).unwrap();
        drop(hold);
        let asked = recorded.asked();
        let during = &asked[before..];
        assert!(
            during.contains(&Asked::Unwatch(root.join("skills"))) && during.contains(&Asked::Watch(root.join("skills"), true)),
            "the hold did not close and reopen the watch under its root: {asked:?}"
        );
        assert!(
            !during.iter().any(|asked| matches!(asked, Asked::Watch(path, _) | Asked::Unwatch(path) if *path == other)),
            "the hold asked about the unrelated watch: {asked:?}"
        );
        assert!(Arc::ptr_eq(&untouched, &recorded.recursive_revision(&other).unwrap()), "the unrelated watch was reopened");
        let mut resumed: Vec<String> = rx.try_iter().filter(|(_, _, kind)| *kind == ChangeKind::Overflow).map(|(id, ..)| id).collect();
        resumed.sort();
        assert_eq!(resumed, ["late", "skills"]);
        std::fs::write(root.join("skills").join("new.txt"), "x").unwrap();
        loop {
            let (id, paths, _) = rx.recv_timeout(Duration::from_secs(5)).expect("the reopened watch reports the new folder");
            if id == "skills" && paths.iter().any(|p| p.ends_with("new.txt")) {
                break;
            }
        }
    }

    /// Two recursive watches on one folder through two spellings (a link and its target; macOS' `/var/…` and `/private/var/…`): an
    /// event reaches both, each in its own spelling, and both revisions change, whichever spelling the backend names the file in
    /// (macOS the resolved one, inotify the one registered last) and whichever watch was registered first.
    #[test]
    fn one_event_reaches_the_watches_of_both_spellings_of_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        let real = crate::pathguard::canonical(dir.path()).unwrap().join("project");
        std::fs::create_dir_all(&real).unwrap();
        let link = real.with_file_name("link-to-project");
        let shown = |path: &Path| BTreeSet::from([path.join("a.txt").to_string_lossy().into_owned()]);
        for order in [["real", "link"], ["link", "real"]] {
            for named in [&real, &link] {
                let case = format!("registered {order:?}, named under {}", named.display());
                let watcher = FolderWatcher::without_backend(Arc::new(Collect(Mutex::new(mpsc::channel().0))));
                for id in order {
                    watcher.watch(id, if id == "real" { &real } else { &link }, true).unwrap();
                }
                // What opening the link's watch on a backend finds; this watcher has none, and the link is not on the disk.
                watcher.lock().os.get_mut(&comparable(&link)).unwrap().real = real.clone();
                let (real_before, link_before) = (watcher.recursive_revision(&real).unwrap(), watcher.recursive_revision(&link).unwrap());
                let start = Instant::now();
                let mut batcher = Batcher::default();
                let event = notify::Event::new(EventKind::Modify(ModifyKind::Any)).add_path(named.join("a.txt"));
                batcher.event(&mut watcher.lock(), &event, start);
                let batch = batcher.flush(start + Duration::from_millis(BATCH_WINDOW_MS));
                assert_eq!(batch, [(("link".into(), ChangeKind::Modified), shown(&link)), (("real".into(), ChangeKind::Modified), shown(&real))], "{case}");
                assert!(!Arc::ptr_eq(&real_before, &watcher.recursive_revision(&real).unwrap()), "{case}");
                assert!(!Arc::ptr_eq(&link_before, &watcher.recursive_revision(&link).unwrap()), "{case}");
            }
        }
    }

    #[test]
    fn a_pathless_rescan_revokes_coverage_and_reaches_every_watch() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::pathguard::canonical(dir.path()).unwrap();
        let (watcher, _rx) = watcher();
        watcher.watch("one", &root, true).unwrap();
        watcher.watch("two", &root, true).unwrap();
        let before = watcher.coverage("one").expect("initial coverage");
        let rescan = notify::Event::new(EventKind::Other).set_flag(notify::event::Flag::Rescan);
        let start = Instant::now();
        let mut batcher = Batcher::default();
        batcher.event(&mut watcher.lock(), &rescan, start);
        assert!(watcher.coverage("one").is_none());
        assert!(watcher.coverage("two").is_none());
        let batch = batcher.flush(start + Duration::from_millis(BATCH_WINDOW_MS));
        assert_eq!(batch, [(("one".into(), ChangeKind::Overflow), BTreeSet::new()), (("two".into(), ChangeKind::Overflow), BTreeSet::new()),]);
        watcher.watch("reopened", &root, true).unwrap();
        let after = watcher.coverage("one").expect("rearmed coverage");
        assert!(!Arc::ptr_eq(&before, &after));
    }

    #[test]
    fn git_dir_events_are_tagged_and_objects_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::pathguard::canonical(dir.path()).unwrap();
        std::fs::create_dir_all(root.join(".git/objects")).unwrap();
        let (watcher, rx) = watcher();
        watcher.watch("w", &root, true).unwrap();
        std::fs::write(root.join(".git/objects/blob"), "x").unwrap();
        std::fs::write(root.join(".git/index"), "x").unwrap();
        // Until the `.git/index` write is announced; the objects write came first and is filtered
        // by the watcher itself, so it would never arrive later.
        let mut git_paths: Vec<String> = Vec::new();
        while !git_paths.iter().any(|p| p.ends_with("index")) {
            let (_, paths, kind) = rx.recv().expect("the watcher is alive");
            if kind == ChangeKind::Git {
                git_paths.extend(paths);
            }
        }
        while let Ok((_, paths, kind)) = rx.try_recv() {
            if kind == ChangeKind::Git {
                git_paths.extend(paths);
            }
        }
        assert!(git_paths.iter().any(|p| p.ends_with("index")));
        assert!(!git_paths.iter().any(|p| p.contains("objects")));
    }

    /// The git events of a watch until both `wanted` file names were announced; panics if the watcher goes quiet first.
    fn git_events_until(rx: &mpsc::Receiver<(String, Vec<String>, ChangeKind)>, wanted: &[&str]) -> Vec<String> {
        let mut git_paths: Vec<String> = Vec::new();
        while !wanted.iter().all(|name| git_paths.iter().any(|p| p.ends_with(name))) {
            let (_, paths, kind) = rx.recv_timeout(Duration::from_secs(5)).expect("a git event");
            if kind == ChangeKind::Git {
                git_paths.extend(paths);
            }
        }
        git_paths
    }

    /// A project opened below its repository's root (`/repo/app`) follows the repository's own metadata: a commit (the branch ref
    /// moves) and a branch change (HEAD is rewritten) made outside the folder reach the watch as git events.
    #[test]
    fn a_folder_below_its_repository_root_sees_a_commit_and_a_branch_change_outside_it() {
        let dir = tempfile::tempdir().unwrap();
        let repo = crate::pathguard::canonical(dir.path()).unwrap();
        std::fs::create_dir_all(repo.join(".git/refs/heads")).unwrap();
        std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::create_dir_all(repo.join("app/src")).unwrap();
        let app = repo.join("app");
        assert_eq!(git_dirs_of(&app), vec![repo.join(".git")]);
        assert_eq!(git_dirs_of(&app.join("src")), vec![repo.join(".git")], "any depth below the root");
        let (watcher, rx) = watcher();
        watcher.watch("app", &app, true).unwrap();
        assert_eq!(watcher.open_watches(), 2, "the folder and its repository's git dir");
        std::fs::write(repo.join(".git/refs/heads/main"), "0123456789abcdef0123456789abcdef01234567\n").unwrap();
        std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/feature\n").unwrap();
        let git_paths = git_events_until(&rx, &["main", "HEAD"]);
        assert!(git_paths.iter().all(|p| is_within(&repo.join(".git"), Path::new(p))));
        watcher.unwatch("app");
        assert_eq!(watcher.open_watches(), 0);
    }

    /// A linked worktree's sub-folder follows the worktree's own git dir and the common dir its branches live in.
    #[test]
    fn a_folder_below_a_linked_worktree_follows_its_git_dir_and_common_dir() {
        let dir = tempfile::tempdir().unwrap();
        let base = crate::pathguard::canonical(dir.path()).unwrap();
        let common = base.join("main/.git");
        let git_dir = common.join("worktrees/wt");
        std::fs::create_dir_all(&git_dir).unwrap();
        std::fs::write(git_dir.join("commondir"), "../..\n").unwrap();
        std::fs::create_dir_all(base.join("wt/app")).unwrap();
        std::fs::write(base.join("wt/.git"), format!("gitdir: {}\n", git_dir.display())).unwrap();
        assert_eq!(git_dirs_of(&base.join("wt/app")), git_dirs_of(&base.join("wt")));
        assert_eq!(git_dirs_of(&base.join("wt/app")), vec![common, git_dir]);
    }

    /// A folder at its repository's root keeps its own `.git` (inside the watch: no second OS watch), as before.
    #[test]
    fn a_root_level_folder_keeps_its_own_git_dir() {
        let dir = tempfile::tempdir().unwrap();
        let repo = crate::pathguard::canonical(dir.path()).unwrap();
        std::fs::create_dir_all(repo.join(".git/refs/heads")).unwrap();
        assert_eq!(git_dirs_of(&repo), vec![repo.join(".git")]);
        let (watcher, rx) = watcher();
        watcher.watch("root", &repo, true).unwrap();
        assert_eq!(watcher.open_watches(), 1);
        std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/feature\n").unwrap();
        git_events_until(&rx, &["HEAD"]);
        watcher.unwatch("root");
    }

    #[test]
    fn external_write_is_pushed_by_the_os_event() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::pathguard::canonical(dir.path()).unwrap();
        std::fs::write(root.join("a.txt"), "1").unwrap();
        let (watcher, rx) = watcher();
        watcher.watch("w", &root, false).unwrap();
        std::fs::write(root.join("a.txt"), "2").unwrap();
        let (_, paths, _) = rx.recv().unwrap();
        assert!(paths.iter().any(|p| p.ends_with("a.txt")));
    }

    #[test]
    fn ignored_folder_noise_keeps_non_ignored_coverage_warm_while_control_files_and_rescans_invalidate_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::pathguard::canonical(dir.path()).unwrap();
        std::fs::create_dir_all(root.join(".git/objects")).unwrap();
        std::fs::create_dir_all(root.join(".git/logs")).unwrap();
        std::fs::create_dir_all(root.join(".git/info")).unwrap();
        std::fs::write(root.join(".gitignore"), "target/\n").unwrap();
        let watcher = recording();
        watcher.watch("w", &root, true).unwrap();

        let all_before = watcher.coverage_for("w", true).expect("all coverage");
        let non_ignored_before = watcher.coverage_for("w", false).expect("non-ignored coverage");

        // Ignored build artifacts (`target/` in `.gitignore`), `node_modules`, and `.git/` internals
        // invalidate all-changes coverage only.
        for noisy in [
            root.join("target/debug/foo.o"),
            root.join("node_modules/pkg/index.js"),
            root.join(".git/objects/ab/cd"),
            root.join(".git/logs/HEAD"),
            root.join(".git/COMMIT_EDITMSG"),
        ] {
            queue_test_change(&watcher, noisy);
        }
        let all_after_noise = watcher.coverage_for("w", true).expect("all coverage");
        let non_ignored_after_noise = watcher.coverage_for("w", false).expect("non-ignored coverage");
        assert!(!Arc::ptr_eq(&all_before, &all_after_noise), "all-changes coverage observes noise paths");
        assert!(Arc::ptr_eq(&non_ignored_before, &non_ignored_after_noise), "non-ignored coverage ignores gitignored and pruned paths");
        assert!(Arc::ptr_eq(&non_ignored_before, &watcher.recursive_revision_for(&root, false).unwrap()));

        // Trackable directories NOT in `.gitignore` (e.g. `build/installer.nsh`) and ignore control
        // files anywhere in the tree invalidate non-ignored coverage.
        let mut current = non_ignored_after_noise;
        for relevant in [
            root.join("build/installer.nsh"),
            root.join("apps/desktop/build/installer.nsh"),
            root.join("build/.gitignore"),
            root.join(".ignore"),
            root.join(".rgignore"),
            root.join(".git/info/exclude"),
            root.join("src/lib.rs"),
        ] {
            queue_test_change(&watcher, relevant.clone());
            let next = watcher.coverage_for("w", false).expect("covered");
            assert!(!Arc::ptr_eq(&current, &next), "expected {} to invalidate non-ignored coverage", relevant.display());
            current = next;
        }

        // Editing `.gitignore` invalidates both the cached matcher and non-ignored coverage, so a
        // previously ignored directory (`target/`) now invalidates non-ignored coverage too.
        std::fs::write(root.join(".gitignore"), "").unwrap();
        queue_test_change(&watcher, root.join(".gitignore"));
        let after_gitignore = watcher.coverage_for("w", false).expect("covered");
        assert!(!Arc::ptr_eq(&current, &after_gitignore), ".gitignore change must invalidate non-ignored coverage");
        queue_test_change(&watcher, root.join("target/debug/foo.o"));
        let after_unignored_target = watcher.coverage_for("w", false).expect("covered");
        assert!(!Arc::ptr_eq(&after_gitignore, &after_unignored_target), "rebuilt matcher must stop ignoring target/ after .gitignore edit");

        // A pathless rescan revokes both coverage revisions and clears the cached matcher.
        let rescan = notify::Event::new(EventKind::Other).set_flag(notify::event::Flag::Rescan);
        Batcher::default().event(&mut watcher.lock(), &rescan, Instant::now());
        assert!(watcher.coverage_for("w", true).is_none());
        assert!(watcher.coverage_for("w", false).is_none());
    }

    #[test]
    fn coverage_only_watch_updates_revisions_without_batching_or_delivering_events() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::pathguard::canonical(dir.path()).unwrap();
        std::fs::create_dir_all(root.join(".git/objects")).unwrap();
        std::fs::create_dir_all(root.join(".git/info")).unwrap();
        std::fs::write(root.join(".gitignore"), "target/\n").unwrap();

        let (tx, rx) = mpsc::channel();
        let watcher = FolderWatcher::without_backend(Arc::new(Collect(Mutex::new(tx))));
        watcher.watch_coverage("cov-1", &root).unwrap();
        watcher.watch_coverage("cov-2", &root).unwrap();
        assert_eq!(watcher.open_watches(), 1);
        #[cfg(feature = "count-jobs")]
        assert_eq!(watcher.window_of("cov-1"), None);

        let all_before = watcher.coverage_for("cov-1", true).expect("all coverage");
        let non_before = watcher.coverage_for("cov-1", false).expect("non-ignored coverage");
        assert!(Arc::ptr_eq(&all_before, &watcher.coverage_for("cov-2", true).unwrap()));
        assert!(Arc::ptr_eq(&non_before, &watcher.coverage_for("cov-2", false).unwrap()));
        assert!(Arc::ptr_eq(&all_before, &watcher.recursive_revision(&root).unwrap()));
        assert!(Arc::ptr_eq(&non_before, &watcher.recursive_revision_for(&root, false).unwrap()));

        let start = Instant::now();
        let mut batcher = Batcher::default();
        for noisy in [root.join("target/debug/foo.o"), root.join("node_modules/pkg/index.js"), root.join(".git/objects/ab/cd")] {
            let event = notify::Event::new(EventKind::Modify(ModifyKind::Any)).add_path(noisy);
            batcher.event(&mut watcher.lock(), &event, start);
        }
        assert!(batcher.deadline().is_none(), "coverage-only noise must not arm a batch deadline");
        assert!(batcher.flush(start + Duration::from_millis(BATCH_WINDOW_MS)).is_empty());

        let all_after_noise = watcher.coverage_for("cov-1", true).unwrap();
        let non_after_noise = watcher.coverage_for("cov-1", false).unwrap();
        assert!(!Arc::ptr_eq(&all_before, &all_after_noise));
        assert!(Arc::ptr_eq(&non_before, &non_after_noise));

        let mut current = non_after_noise;
        for relevant in [root.join("src/lib.rs"), root.join(".git/info/exclude")] {
            let event = notify::Event::new(EventKind::Modify(ModifyKind::Any)).add_path(relevant.clone());
            batcher.event(&mut watcher.lock(), &event, start);
            assert!(batcher.deadline().is_none());
            assert!(batcher.flush(start + Duration::from_millis(BATCH_WINDOW_MS)).is_empty());
            let next = watcher.coverage_for("cov-1", false).unwrap();
            assert!(!Arc::ptr_eq(&current, &next), "expected {} to bump non-ignored coverage", relevant.display());
            current = next;
        }

        std::fs::write(root.join(".gitignore"), "").unwrap();
        let gitignore_event = notify::Event::new(EventKind::Modify(ModifyKind::Any)).add_path(root.join(".gitignore"));
        batcher.event(&mut watcher.lock(), &gitignore_event, start);
        let after_gitignore = watcher.coverage_for("cov-1", false).unwrap();
        assert!(!Arc::ptr_eq(&current, &after_gitignore));

        let unignored_target = notify::Event::new(EventKind::Modify(ModifyKind::Any)).add_path(root.join("target/debug/foo.o"));
        batcher.event(&mut watcher.lock(), &unignored_target, start);
        let after_unignored = watcher.coverage_for("cov-1", false).unwrap();
        assert!(!Arc::ptr_eq(&after_gitignore, &after_unignored));
        assert!(batcher.deadline().is_none());

        let rescan = notify::Event::new(EventKind::Other).set_flag(notify::event::Flag::Rescan);
        batcher.event(&mut watcher.lock(), &rescan, start);
        assert!(watcher.coverage_for("cov-1", true).is_none());
        assert!(watcher.coverage_for("cov-1", false).is_none());
        assert!(watcher.recursive_revision(&root).is_none());
        assert!(batcher.deadline().is_none(), "rescan must not arm a batch deadline for coverage-only watches");
        assert!(batcher.flush(start + Duration::from_millis(BATCH_WINDOW_MS)).is_empty());

        watcher.watch_coverage("cov-3", &root).unwrap();
        let rearmed = watcher.coverage_for("cov-1", true).expect("rearmed coverage");
        assert!(!Arc::ptr_eq(&all_after_noise, &rearmed));

        let hold = hold_root(&root).unwrap();
        assert!(watcher.coverage_for("cov-1", true).is_none());
        drop(hold);
        let after_hold = watcher.coverage_for("cov-1", true).expect("reopened coverage");
        assert!(!Arc::ptr_eq(&rearmed, &after_hold));
        assert!(rx.try_recv().is_err(), "coverage-only watches must never deliver sink events");

        let mut under = watcher.subs_under(std::slice::from_ref(&root));
        under.sort();
        assert_eq!(under, ["cov-1", "cov-2", "cov-3"]);

        watcher.unwatch("cov-1");
        assert!(Arc::ptr_eq(&after_hold, &watcher.coverage_for("cov-2", true).unwrap()));
        watcher.unwatch("cov-2");
        watcher.unwatch("cov-3");
        assert_eq!(watcher.open_watches(), 0);
    }

    #[test]
    fn coverage_only_and_ordinary_watches_share_os_watch_while_only_ordinary_receives_batches_and_overflow() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::pathguard::canonical(dir.path()).unwrap();
        std::fs::create_dir_all(root.join(".git/info")).unwrap();

        for coverage_first in [true, false] {
            let (tx, rx) = mpsc::channel();
            let watcher = FolderWatcher::without_backend(Arc::new(Collect(Mutex::new(tx))));
            if coverage_first {
                watcher.watch_coverage("cov-1", &root).unwrap();
                watcher.watch("ordinary", &root, true).unwrap();
                watcher.watch_coverage("cov-2", &root).unwrap();
            } else {
                watcher.watch("ordinary", &root, true).unwrap();
                watcher.watch_coverage("cov-1", &root).unwrap();
                watcher.watch_coverage("cov-2", &root).unwrap();
            }
            assert_eq!(watcher.open_watches(), 1);
            let before = watcher.coverage_for("cov-1", true).unwrap();

            let start = Instant::now();
            let mut batcher = Batcher::default();
            for path in [root.join("src/main.rs"), root.join(".git/index")] {
                let event = notify::Event::new(EventKind::Modify(ModifyKind::Any)).add_path(path);
                batcher.event(&mut watcher.lock(), &event, start);
            }
            assert_eq!(batcher.deadline(), Some(start + Duration::from_millis(BATCH_WINDOW_MS)));
            let batch = batcher.flush(start + Duration::from_millis(BATCH_WINDOW_MS));
            assert_eq!(
                batch,
                [
                    (("ordinary".into(), ChangeKind::Modified), BTreeSet::from([root.join("src/main.rs").to_string_lossy().into_owned()])),
                    (("ordinary".into(), ChangeKind::Git), BTreeSet::from([root.join(".git/index").to_string_lossy().into_owned()])),
                ]
            );
            let after_change = watcher.coverage_for("cov-1", true).unwrap();
            assert!(!Arc::ptr_eq(&before, &after_change));
            assert!(Arc::ptr_eq(&after_change, &watcher.coverage("ordinary").unwrap()));

            let rescan = notify::Event::new(EventKind::Other).set_flag(notify::event::Flag::Rescan);
            batcher.event(&mut watcher.lock(), &rescan, start);
            assert!(watcher.coverage_for("cov-1", true).is_none());
            assert!(watcher.coverage("ordinary").is_none());
            let overflow = batcher.flush(start + Duration::from_millis(BATCH_WINDOW_MS));
            assert_eq!(overflow, [(("ordinary".into(), ChangeKind::Overflow), BTreeSet::new())]);

            let hold = hold_root(&root).unwrap();
            drop(hold);
            let resumed: Vec<_> = rx.try_iter().collect();
            assert_eq!(resumed, [("ordinary".to_owned(), Vec::new(), ChangeKind::Overflow)]);
            let reopened = watcher.coverage_for("cov-1", true).expect("reopened coverage");

            watcher.unwatch("ordinary");
            assert_eq!(watcher.open_watches(), 1);
            assert!(Arc::ptr_eq(&reopened, &watcher.coverage_for("cov-1", true).unwrap()));
            let event = notify::Event::new(EventKind::Modify(ModifyKind::Any)).add_path(root.join("after.rs"));
            batcher.event(&mut watcher.lock(), &event, start);
            assert!(batcher.deadline().is_none(), "no batch deadline once ordinary watch is gone");
            assert!(!Arc::ptr_eq(&reopened, &watcher.coverage_for("cov-1", true).unwrap()));

            watcher.unwatch("cov-1");
            watcher.unwatch("cov-2");
            assert_eq!(watcher.open_watches(), 0);
        }

        // A coverage-only watch on a subfolder below its repo root tracks external git-dir coverage without batching.
        let repo = root.join("subrepo");
        let app = repo.join("app");
        std::fs::create_dir_all(repo.join(".git/info")).unwrap();
        std::fs::create_dir_all(&app).unwrap();
        let watcher = recording();
        watcher.watch_coverage("app-cov", &app).unwrap();
        assert_eq!(watcher.open_watches(), 2);
        let all_before = watcher.coverage_for("app-cov", true).unwrap();
        let non_before = watcher.coverage_for("app-cov", false).unwrap();

        let start = Instant::now();
        let mut batcher = Batcher::default();
        let head = notify::Event::new(EventKind::Modify(ModifyKind::Any)).add_path(repo.join(".git/HEAD"));
        batcher.event(&mut watcher.lock(), &head, start);
        assert!(batcher.deadline().is_none());
        let all_after_head = watcher.coverage_for("app-cov", true).unwrap();
        let non_after_head = watcher.coverage_for("app-cov", false).unwrap();
        assert!(!Arc::ptr_eq(&all_before, &all_after_head));
        assert!(Arc::ptr_eq(&non_before, &non_after_head));

        let exclude = notify::Event::new(EventKind::Modify(ModifyKind::Any)).add_path(repo.join(".git/info/exclude"));
        batcher.event(&mut watcher.lock(), &exclude, start);
        assert!(batcher.deadline().is_none());
        assert!(!Arc::ptr_eq(&non_after_head, &watcher.coverage_for("app-cov", false).unwrap()));

        watcher.unwatch("app-cov");
        assert_eq!(watcher.open_watches(), 0);
    }

    #[test]
    fn coverage_only_watch_preserves_symlink_spellings_and_direct_watch_isolation() {
        let dir = tempfile::tempdir().unwrap();
        let real = crate::pathguard::canonical(dir.path()).unwrap().join("project");
        std::fs::create_dir_all(&real).unwrap();
        let link = real.with_file_name("link-to-project");

        for coverage_is_link in [true, false] {
            for named in [&real, &link] {
                let watcher = recording();
                if coverage_is_link {
                    watcher.watch("real", &real, true).unwrap();
                    watcher.watch_coverage("link", &link).unwrap();
                } else {
                    watcher.watch_coverage("real", &real).unwrap();
                    watcher.watch("link", &link, true).unwrap();
                }
                watcher.lock().os.get_mut(&comparable(&link)).unwrap().real = real.clone();
                let (real_before, link_before) = (watcher.coverage_for("real", false).unwrap(), watcher.coverage_for("link", false).unwrap());

                let batch = batch_of(&watcher, &named.join("a.txt"));
                let expected = if coverage_is_link { modified("real", real.join("a.txt")) } else { modified("link", link.join("a.txt")) };
                assert_eq!(batch, [expected]);
                assert!(!Arc::ptr_eq(&real_before, &watcher.coverage_for("real", false).unwrap()));
                assert!(!Arc::ptr_eq(&link_before, &watcher.coverage_for("link", false).unwrap()));
            }
        }

        // Direct batched watch and coverage-only recursive watch sharing one root stay isolated.
        let watcher = recording();
        watcher.watch("direct", &real, false).unwrap();
        watcher.watch_coverage("cov", &real).unwrap();
        assert_eq!(watcher.open_watches(), 1);
        let cov_before = watcher.coverage_for("cov", false).unwrap();

        let start = Instant::now();
        let mut batcher = Batcher::default();
        let deep = notify::Event::new(EventKind::Modify(ModifyKind::Any)).add_path(real.join("sub/deep.rs"));
        batcher.event(&mut watcher.lock(), &deep, start);
        assert!(batcher.deadline().is_none(), "nested file must not deliver to direct watch or coverage-only watch");
        let cov_after_deep = watcher.coverage_for("cov", false).unwrap();
        assert!(!Arc::ptr_eq(&cov_before, &cov_after_deep));

        let top = notify::Event::new(EventKind::Modify(ModifyKind::Any)).add_path(real.join("top.txt"));
        batcher.event(&mut watcher.lock(), &top, start);
        assert_eq!(batcher.flush(start + Duration::from_millis(BATCH_WINDOW_MS)), [modified("direct", real.join("top.txt"))]);
        assert!(!Arc::ptr_eq(&cov_after_deep, &watcher.coverage_for("cov", false).unwrap()));

        watcher.unwatch("cov");
        assert_eq!(watcher.open_watches(), 1);
        assert_eq!(batch_of(&watcher, &real.join("still.txt")), [modified("direct", real.join("still.txt"))]);
        watcher.unwatch("direct");
        assert_eq!(watcher.open_watches(), 0);
    }

    #[test]
    fn coverage_only_watch_enforces_duplicate_id_and_pending_queue_ordering() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::pathguard::canonical(dir.path()).unwrap();
        let watcher = recording();

        watcher.watch_coverage("dup", &root).unwrap();
        assert!(watcher.watch("dup", &root, true).is_err());
        assert!(watcher.watch_coverage("dup", &root).is_err());
        watcher.unwatch("dup");

        watcher.watch("dup", &root, false).unwrap();
        assert!(watcher.watch_coverage("dup", &root).is_err());
        watcher.unwatch("dup");

        watcher.watch_coverage("cov", &root).unwrap();
        let before = watcher.coverage_for("cov", true).unwrap();
        let (tx, worker_queue) = unbounded();

        let access = notify::Event::new(EventKind::Access(notify::event::AccessKind::Any)).add_path(root.join("read.txt"));
        enqueue_event(&tx, &watcher.pending, Ok(access));
        assert!(worker_queue.try_recv().is_err(), "non-rescan access event is dropped before worker queue");
        assert!(Arc::ptr_eq(&before, &watcher.coverage_for("cov", true).unwrap()));

        let modify = notify::Event::new(EventKind::Modify(ModifyKind::Any)).add_path(root.join("changed.txt"));
        enqueue_event(&tx, &watcher.pending, Ok(modify));
        assert!(watcher.coverage_for("cov", true).is_none());
        let Message::Event(Ok(event), queued) = worker_queue.recv().unwrap() else { panic!("queued modify") };
        let mut batcher = Batcher::default();
        batcher.event(&mut watcher.lock(), &event, Instant::now());
        assert!(watcher.coverage_for("cov", true).is_none());
        drop(queued);
        assert!(!Arc::ptr_eq(&before, &watcher.coverage_for("cov", true).unwrap()));
        assert!(batcher.deadline().is_none());

        let access_rescan = notify::Event::new(EventKind::Access(notify::event::AccessKind::Any)).set_flag(notify::event::Flag::Rescan);
        enqueue_event(&tx, &watcher.pending, Ok(access_rescan));
        assert!(watcher.coverage_for("cov", true).is_none());
        let Message::Event(Ok(event), queued) = worker_queue.recv().unwrap() else { panic!("queued rescan") };
        batcher.event(&mut watcher.lock(), &event, Instant::now());
        drop(queued);
        assert!(watcher.coverage_for("cov", true).is_none());
        assert!(batcher.deadline().is_none());
    }

    #[test]
    fn separate_git_dir_added_after_recursive_watch_still_invalidates_non_ignored_coverage() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::pathguard::canonical(dir.path()).unwrap();
        let watcher = recording();

        // Registered before `git init --separate-git-dir`: its snapshot has no git dirs.
        watcher.watch("before-git", &root, true).unwrap();

        let separate_git = root.join("custom-git");
        std::fs::create_dir_all(separate_git.join("info")).unwrap();
        std::fs::write(root.join(".git"), "gitdir: custom-git\n").unwrap();
        assert_eq!(git_dirs_of(&root), vec![separate_git.clone()]);

        watcher.watch_coverage("search", &root).unwrap();
        assert_eq!(watcher.open_watches(), 1);
        let all_before = watcher.coverage_for("search", true).unwrap();
        let non_before = watcher.coverage_for("search", false).unwrap();

        let tracked = separate_git.join("tracked.txt");
        std::fs::write(&tracked, "x").unwrap();
        let start = Instant::now();
        let mut batcher = Batcher::default();
        let event = notify::Event::new(EventKind::Modify(ModifyKind::Any)).add_path(tracked.clone());
        batcher.event(&mut watcher.lock(), &event, start);
        assert_eq!(batcher.flush(start + Duration::from_millis(BATCH_WINDOW_MS)), [modified("before-git", tracked)]);
        let all_after = watcher.coverage_for("search", true).unwrap();
        let non_after = watcher.coverage_for("search", false).unwrap();
        assert!(!Arc::ptr_eq(&all_before, &all_after));
        assert!(!Arc::ptr_eq(&non_before, &non_after), "files under a separate git dir unknown to an earlier subscriber must invalidate non-ignored coverage");

        // Once the earlier subscriber leaves, every remaining subscriber recognizes `custom-git` as Git.
        watcher.unwatch("before-git");
        let head = notify::Event::new(EventKind::Modify(ModifyKind::Any)).add_path(separate_git.join("HEAD"));
        batcher.event(&mut watcher.lock(), &head, start);
        assert!(batcher.deadline().is_none());
        let all_after_head = watcher.coverage_for("search", true).unwrap();
        let non_after_head = watcher.coverage_for("search", false).unwrap();
        assert!(!Arc::ptr_eq(&all_after, &all_after_head));
        assert!(Arc::ptr_eq(&non_after, &non_after_head));

        let exclude = notify::Event::new(EventKind::Modify(ModifyKind::Any)).add_path(separate_git.join("info/exclude"));
        batcher.event(&mut watcher.lock(), &exclude, start);
        assert!(batcher.deadline().is_none());
        assert!(!Arc::ptr_eq(&non_after_head, &watcher.coverage_for("search", false).unwrap()));

        watcher.unwatch("search");
        assert_eq!(watcher.open_watches(), 0);
    }
}
