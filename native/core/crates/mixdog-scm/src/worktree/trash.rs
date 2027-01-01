//! Deleting a checkout without following a link out of it. A folder that goes on its own is first
//! renamed into the store's `.trash`: one step that either takes the whole checkout or none of it
//! (Windows refuses while a process has anything of it open), so an interrupted removal never
//! leaves half a worktree in place. The files go afterwards, in the background ([`Disposal`]). What the trash still holds is
//! swept by every later pass.
//!
//! The sync functions are bodies of lane jobs.

#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "every blocking std::fs call in this module is the body of a lane job")]

use std::collections::HashMap;
use std::collections::HashSet;
use std::collections::VecDeque;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;

use mixdog_fsio::Unlaned;
use mixdog_rt::LaneKind;
use mixdog_rt::LaneToken;
use mixdog_rt::TaskClass;
use mixdog_statefile::Last;
use mixdog_statefile::last_check;
use mixdog_statefile::link_below;
use tokio_util::sync::CancellationToken;

use crate::error::ScmFailure;
use crate::repo::on_lane;
use crate::worktree::manager::Worktrees;
use crate::worktree::now_ms;
use crate::worktree::registry::STORE_DIR;

pub(crate) const TRASH_DIR: &str = ".trash";
const RECORD: &str = ".json";
/// Begins the name of a folder of the trash that is a person's to delete.
const APART: &str = "kept-";
pub(crate) const RETRIES: u32 = 6;
pub(crate) const RETRY_DELAY: Duration = Duration::from_millis(150);

/// What a deletion freed, and the first entry that could not go (relative to the folder) with why.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Cleared {
    pub bytes: u64,
    pub blocked: Option<(String, String)>,
}

impl Cleared {
    pub(crate) fn blocker(&self) -> Option<String> {
        self.blocked.as_ref().map(|(path, error)| if path.is_empty() { error.clone() } else { format!("{path}: {error}") })
    }
}

/// A directory whose contents are somewhere else: a mount point (unix), or a reparse point that
/// names no other path (Windows; a link that does is a symlink to the standard library).
fn holds_foreign_contents(path: &Path, meta: &std::fs::Metadata, volume: u64, mounts: Option<&HashSet<PathBuf>>) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.dev() != volume || mounts.is_none_or(|mounts| mounts.contains(path))
    }
    #[cfg(not(unix))]
    {
        let _ = (path, volume, mounts);
        crate::worktree::include::is_junction(meta)
    }
}

/// What is mounted from elsewhere below a folder.
pub(crate) struct Mounts {
    volume: u64,
    /// As they are spelled from the folder; None when they cannot be told.
    points: Option<HashSet<PathBuf>>,
}

#[cfg(test)]
pub(crate) static TEST_MOUNTS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

impl Mounts {
    /// `None`: the folder cannot be looked at.
    pub(crate) fn below(root: &Path) -> Option<Self> {
        let real = std::fs::canonicalize(root).ok()?;
        let volume = volume_of(&std::fs::metadata(&real).ok()?);
        let points = mixdog_statefile::mount_points();
        #[cfg(test)]
        let points = points.map(|points| points.into_iter().chain(TEST_MOUNTS.lock().unwrap().iter().cloned()).collect::<HashSet<_>>());
        let within = |points: HashSet<PathBuf>| points.iter().filter_map(|point| Some(root.join(point.strip_prefix(&real).ok()?))).collect();
        Some(Self { volume, points: points.map(within) })
    }

    /// Whether `path`, a file or folder below the folder, is one of them.
    pub(crate) fn holds(&self, path: &Path, meta: &std::fs::Metadata) -> bool {
        // A file of Windows with a reparse point is one all the same.
        (cfg!(unix) || meta.is_dir()) && holds_foreign_contents(path, meta, self.volume, self.points.as_ref())
            || self.points.as_ref().is_some_and(|points| points.contains(path))
    }
}

fn volume_of(meta: &std::fs::Metadata) -> u64 {
    #[cfg(unix)]
    {
        std::os::unix::fs::MetadataExt::dev(meta)
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        0
    }
}

/// The bytes the deletion of a file gives back: none while another name keeps them (unix).
fn freed_by(meta: &std::fs::Metadata) -> u64 {
    #[cfg(unix)]
    {
        if std::os::unix::fs::MetadataExt::nlink(meta) > 1 {
            return 0;
        }
    }
    meta.len()
}

/// A read-only file (Windows) or a folder without write access (unix) must not keep its checkout.
fn make_writable(path: &Path, meta: &std::fs::Metadata) {
    let mut permissions = meta.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        permissions.set_mode(permissions.mode() | 0o700);
    }
    #[cfg(not(unix))]
    {
        #[allow(clippy::permissions_set_readonly_false, reason = "Windows only: the attribute, not a mode")]
        permissions.set_readonly(false);
    }
    let _ = std::fs::set_permissions(path, permissions);
}

struct Sweeper {
    root: PathBuf,
    volume: u64,
    /// None when they cannot be told.
    mounts: Option<HashSet<PathBuf>>,
    cleared: Cleared,
}

impl Sweeper {
    fn block(&mut self, path: &Path, error: String) -> bool {
        if self.cleared.blocked.is_none() {
            let rel = path.strip_prefix(&self.root).unwrap_or(path).to_string_lossy().replace('\\', "/");
            self.cleared.blocked = Some((rel, error));
        }
        false
    }

    /// Removes `path` whole; `false` when something of it stays.
    fn remove(&mut self, path: &Path) -> bool {
        mixdog_rt::job_progress();
        let meta = match std::fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return true,
            Err(error) => return self.block(path, error.to_string()),
        };
        if meta.file_type().is_symlink() {
            // The link itself: a directory link goes as a folder on Windows, as a file elsewhere.
            return match std::fs::remove_dir(path).or_else(|_| std::fs::remove_file(path)) {
                Ok(()) => true,
                Err(error) => self.block(path, format!("a link could not be removed ({error})")),
            };
        }
        if !meta.is_dir() {
            let removed = std::fs::remove_file(path).or_else(|error| {
                if error.kind() != std::io::ErrorKind::PermissionDenied {
                    return Err(error);
                }
                make_writable(path, &meta);
                std::fs::remove_file(path)
            });
            return match removed {
                Ok(()) => {
                    self.cleared.bytes += freed_by(&meta);
                    true
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
                Err(error) => self.block(path, error.to_string()),
            };
        }
        // Of the root the last check has asked it.
        if path != self.root && holds_foreign_contents(path, &meta, self.volume, self.mounts.as_ref()) {
            return match std::fs::remove_dir(path) {
                Ok(()) => true,
                Err(error) => self.block(path, format!("a folder mounted from elsewhere ({error})")),
            };
        }
        self.remove_folder(path, &meta)
    }

    fn remove_folder(&mut self, path: &Path, meta: &std::fs::Metadata) -> bool {
        #[cfg(unix)]
        make_writable(path, meta);
        let entries = match std::fs::read_dir(path) {
            Ok(entries) => entries,
            Err(error) => return self.block(path, error.to_string()),
        };
        let mut names = Vec::new();
        for entry in entries {
            match entry {
                Ok(entry) => names.push(entry.file_name()),
                Err(error) => return self.block(path, error.to_string()),
            }
        }
        // The checkout's `.git` goes last and only once nothing else is left, so what stays is still a worktree git knows.
        let (git, rest): (Vec<_>, Vec<_>) = names.into_iter().partition(|name| path == self.root && name.eq_ignore_ascii_case(".git"));
        let mut clear = true;
        for name in rest {
            clear &= self.remove(&path.join(name));
        }
        if !clear || !git.iter().all(|name| self.remove(&path.join(name))) {
            return false;
        }
        match std::fs::remove_dir(path) {
            Ok(()) => true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
            Err(error) => {
                #[cfg(not(unix))]
                if error.kind() == std::io::ErrorKind::PermissionDenied {
                    make_writable(path, meta);
                    if std::fs::remove_dir(path).is_ok() {
                        return true;
                    }
                }
                self.block(path, error.to_string())
            }
        }
    }
}

/// Deletes `folder`, one below `root`, the root of the worktrees, where [`last_check`] lets it go: every link in it is unlinked
/// itself and its target never entered, its `.git` goes last. Tried again for a moment, as a busy Windows folder needs, and asked
/// again each time: whose the data folder is and what lies there may change in between.
pub(crate) fn remove_tree(root: &Path, folder: &Path, last: Last) -> Cleared {
    let mut total = Cleared::default();
    for attempt in 0..=RETRIES {
        if let Err(why) = last_check(&Unlaned, root, folder, last) {
            total.blocked = Some((String::new(), why.into()));
            return total;
        }
        let meta = match std::fs::symlink_metadata(folder) {
            Ok(meta) => meta,
            Err(error) => {
                total.blocked = (!crate::worktree::housekeeping::is_gone_from(&root.join("registry.json"), folder)).then(|| (String::new(), error.to_string()));
                return total;
            }
        };
        // The verbatim form reaches names the plain one cannot (`nul`, a trailing dot, long paths); a link is not resolved.
        let real = if meta.is_dir() { std::fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf()) } else { folder.to_path_buf() };
        let mut sweeper = Sweeper { root: real.clone(), volume: volume_of(&meta), mounts: mixdog_statefile::mount_points(), cleared: Cleared::default() };
        let gone = sweeper.remove(&real);
        total.bytes += sweeper.cleared.bytes;
        total.blocked = sweeper.cleared.blocked;
        if gone {
            return total;
        }
        if attempt < RETRIES {
            std::thread::sleep(RETRY_DELAY);
        }
    }
    total
}

/// The record earlier versions wrote beside `folder` of the trash: which one it was.
fn record_of(folder: &Path) -> PathBuf {
    let mut name = folder.as_os_str().to_owned();
    name.push(RECORD);
    PathBuf::from(name)
}

/// The label in a name [`into_trash`] gives: after it come the process, the time in milliseconds and a number.
fn label_of(name: &str) -> Option<&str> {
    let mut parts = name.rsplitn(4, '-');
    let [number, time, process] = [(); 3].map(|()| parts.next().filter(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit())));
    parts.next().filter(|label| !label.is_empty() && number.is_some() && process.is_some() && time.is_some_and(|time| time.len() == 13))
}

/// Why a folder did not move, by the system's answer: only what is certain to be open is told as open.
fn why_it_stays(error: &std::io::Error) -> String {
    let why = match error.kind() {
        _ if mixdog_fsio::is_held_open(error) => "something still has the folder open",
        std::io::ErrorKind::NotFound => "the folder is not there any more",
        // Windows says the same of a file open somewhere in it as of a folder nobody may move.
        std::io::ErrorKind::PermissionDenied if cfg!(windows) => "something may still have the folder open, or it may not be moved",
        _ => "the folder could not be moved",
    };
    format!("{why} ({error})")
}

/// Renames `folder`, one below `root`, the root of the worktrees, into the trash of `store_root`; the text of the refusal when
/// it stays. The name it gets is all the record of it there is: a full disk has no room for one of its own.
pub(crate) fn into_trash(root: &Path, folder: &Path, store_root: &Path, label: &str, last: Last) -> Result<PathBuf, String> {
    let target = name_in_trash(store_root, label);
    move_within(root, folder, &target, last).map(|()| target)
}

/// A name of the trash nothing has: what lies there by it is swept by whatever pass comes next.
pub(crate) fn name_in_trash(store_root: &Path, label: &str) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    store_root.join(TRASH_DIR).join(format!("{label}-{}-{}-{}", std::process::id(), now_ms(), NEXT.fetch_add(1, Ordering::Relaxed)))
}

/// The name in the trash of a folder no sweep may take; `token` ends in something else than the number a deletion's name ends in.
pub(crate) fn name_apart(store_root: &Path, token: &str) -> PathBuf {
    store_root.join(TRASH_DIR).join(format!("{APART}{token}"))
}

/// Renames `folder` to `target`, both below `root`, the root of the worktrees, and nothing at `target`; the text of the refusal
/// when it stays.
pub(crate) fn move_within(root: &Path, folder: &Path, target: &Path, last: Last) -> Result<(), String> {
    let mut refused = String::new();
    for attempt in 0..=RETRIES {
        for path in [folder, target] {
            last_check(&Unlaned, root, path, last)?;
        }
        if std::fs::symlink_metadata(target).is_ok() {
            return Err("something else is at the place it goes to".into());
        }
        // Made again for every try: a deletion that ends removes the empty trash.
        let moved = std::fs::create_dir_all(target.parent().unwrap_or(root)).and_then(|()| std::fs::rename(folder, target));
        match moved {
            Ok(()) => return Ok(()),
            Err(error) => refused = why_it_stays(&error),
        }
        if attempt < RETRIES {
            std::thread::sleep(RETRY_DELAY);
        }
    }
    Err(refused)
}

/// Renames `folder` to `target`, where nothing may be; tried again for a moment, as a busy Windows folder needs.
pub(crate) fn move_to_free(folder: &Path, target: &Path) -> std::io::Result<()> {
    let mut attempt = 0;
    loop {
        if std::fs::symlink_metadata(target).is_ok() {
            return Err(std::io::ErrorKind::AlreadyExists.into());
        }
        match std::fs::rename(folder, target) {
            Err(_) if attempt < RETRIES => std::thread::sleep(RETRY_DELAY),
            done => return done,
        }
        attempt += 1;
    }
}

/// Whether [`into_trash`] moved `folder` into the trash: by the name it gives. One whose record tells of another folder is not
/// ours, nor is one that cannot be looked at.
fn moved_by_us(folder: &Path) -> bool {
    let Some(label) = folder.file_name().and_then(|name| name.to_str()).and_then(label_of) else { return false };
    let is_gone = |error: std::io::Error| error.kind() == std::io::ErrorKind::NotFound;
    if !std::fs::symlink_metadata(folder).map_or_else(is_gone, |meta| meta.is_dir()) {
        return false;
    }
    let of_label = |record: Vec<u8>| {
        // One a stop cut off tells nothing.
        let told = serde_json::from_slice::<serde_json::Value>(&record).ok().and_then(|told| told["folder"].as_str().map(PathBuf::from));
        told.is_none_or(|from| from.components().next().is_some_and(|first| first.as_os_str() == label))
    };
    std::fs::read(record_of(folder)).map_or_else(is_gone, of_label)
}

/// What lies in the trash of every repository's store in `data`. Nothing is listed through a link. With it why some could not be listed.
fn listed(data: &Path) -> (Vec<PathBuf>, Option<std::io::Error>) {
    let store = data.join(STORE_DIR);
    let mut unread = None;
    let mut list = |dir: &Path| -> Vec<PathBuf> {
        let mut found = Vec::new();
        if link_below(&Unlaned, &store, dir).is_some() {
            return found;
        }
        match std::fs::read_dir(dir) {
            Ok(rows) => {
                for row in rows {
                    match row {
                        Ok(row) => found.push(row.path()),
                        Err(error) => unread = Some(error),
                    }
                }
            }
            Err(error) if matches!(error.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => {}
            Err(error) => unread = Some(error),
        }
        found
    };
    let entries = list(&store).iter().flat_map(|root| list(&root.join(TRASH_DIR))).collect();
    (entries, unread)
}

/// Every folder an earlier deletion moved into the trash: what else lies there is not ours to delete.
fn leftovers(data: &Path) -> (std::collections::BTreeSet<PathBuf>, Option<std::io::Error>) {
    let (entries, unread) = listed(data);
    // A record whose folder is gone goes, too.
    let folder = |entry: PathBuf| entry.to_str().and_then(|name| name.strip_suffix(RECORD)).map_or(entry.clone(), PathBuf::from);
    (entries.into_iter().map(folder).filter(|folder| moved_by_us(folder)).collect(), unread)
}

/// The folders that were set apart ([`name_apart`]), as long as nobody takes them away.
fn set_apart(data: &Path) -> Vec<PathBuf> {
    let apart = |name: &str| name.starts_with(APART) && label_of(name).is_none();
    let mut found: Vec<PathBuf> =
        listed(data).0.into_iter().filter(|folder| folder.file_name().and_then(|name| name.to_str()).is_some_and(apart) && folder.is_dir()).collect();
    found.sort();
    found
}

/// Deletes one folder of the trash of `store`, the root of the worktrees; what it freed counts even when something stays.
fn delete(store: &Path, folder: &Path, freed: &AtomicU64) -> Cleared {
    // It was judged before it was moved here, where nothing works.
    let cleared = remove_tree(store, folder, Last { unused: true, unchanged: true, allowed: true });
    freed.fetch_add(cleared.bytes, Ordering::Relaxed);
    if cleared.blocked.is_none() {
        let _ = std::fs::remove_file(record_of(folder));
    }
    if let Some(trash) = folder.parent() {
        // Only when empty: another deletion may still use it.
        let _ = std::fs::remove_dir(trash);
        if let Some(root) = trash.parent() {
            crate::worktree::housekeeping::prune_empty_root(root);
        }
    }
    cleared
}

/// So many folders are deleted at once: the maintenance lane keeps threads for what somebody waits for.
const AT_ONCE: usize = 3;

/// The folders of the trash that are deleted in the background.
#[derive(Default)]
pub(crate) struct Disposal {
    due: Mutex<Due>,
    /// Told when a folder is done with.
    ended: tokio::sync::Notify,
}

#[derive(Default)]
struct Due {
    waiting: VecDeque<PathBuf>,
    /// Those that wait and those being deleted.
    known: HashSet<PathBuf>,
    workers: usize,
    /// What kept those that stay, until a sweep tells it.
    stuck: HashMap<PathBuf, String>,
    /// Those no worker took, until they are taken up again: the lane had no thread left that works, or the core ends.
    refused: HashSet<PathBuf>,
}

impl Disposal {
    fn due(&self) -> MutexGuard<'_, Due> {
        self.due.lock().expect("folders to delete")
    }

    /// Takes `folders` up; how many workers they need besides those at work.
    fn add(&self, folders: impl IntoIterator<Item = PathBuf>) -> usize {
        let mut due = self.due();
        for folder in folders {
            if due.known.insert(folder.clone()) {
                due.stuck.remove(&folder);
                due.refused.remove(&folder);
                due.waiting.push_back(folder);
            }
        }
        let more = due.waiting.len().min(AT_ONCE.saturating_sub(due.workers));
        due.workers += more;
        more
    }

    /// Resolves once none of `folders` is waiting or being deleted.
    async fn done_with(&self, folders: &HashSet<PathBuf>) {
        loop {
            let ended = self.ended.notified();
            tokio::pin!(ended);
            ended.as_mut().enable();
            if self.due().known.is_disjoint(folders) {
                return;
            }
            ended.await;
        }
    }
}

/// One job of the maintenance lane that deletes folders until none waits. Dropped unrun or cut off, it leaves its folders to the
/// next sweep.
struct Worker {
    disposal: Arc<Disposal>,
    store: PathBuf,
    freed: Arc<AtomicU64>,
    at: Option<PathBuf>,
    left: bool,
}

impl Worker {
    fn next(&mut self) -> Option<PathBuf> {
        let mut due = self.disposal.due();
        self.at = due.waiting.pop_front();
        if self.at.is_none() {
            due.workers -= 1;
            self.left = true;
        }
        self.at.clone()
    }

    fn run(mut self) {
        while let Some(folder) = self.next() {
            let blocker = delete(&self.store, &folder, &self.freed).blocker();
            let mut due = self.disposal.due();
            due.known.remove(&folder);
            if let Some(blocker) = blocker {
                tracing::warn!("worktree removal: {} is not deleted yet: {blocker}", folder.display());
                due.stuck.insert(folder, blocker);
            }
            drop(due);
            self.disposal.ended.notify_waiters();
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if self.left {
            return;
        }
        {
            let mut due = self.disposal.due();
            due.workers -= 1;
            if let Some(folder) = &self.at {
                due.known.remove(folder);
            }
            if due.workers == 0 {
                for folder in std::mem::take(&mut due.waiting) {
                    due.known.remove(&folder);
                    due.refused.insert(folder);
                }
            }
        }
        self.disposal.ended.notify_waiters();
    }
}

impl Worktrees {
    /// Has `folders` of the trash deleted in the background, on the maintenance lane whoever asks: while that is full they wait for
    /// their turn. What a stop of the core leaves is deleted by the next pass.
    pub(crate) fn dispose(&self, folders: impl IntoIterator<Item = PathBuf>) {
        for _ in 0..self.disposal().add(folders) {
            let worker =
                Worker { disposal: self.disposal().clone(), store: self.data_dir().join(STORE_DIR), freed: self.freed().clone(), at: None, left: false };
            let lane = self.scm().lane;
            drop(mixdog_rt::spawn("worktree.deletion", TaskClass::Work, async move {
                if let Err(refused) = lane.submit_wait(&CancellationToken::new(), move |_| worker.run()).await {
                    tracing::warn!("worktree removal: the files are deleted later: {refused}");
                }
            }));
        }
    }

    /// Waits until none of `folders` is waiting or being deleted; an error when the lane did not take all of them.
    async fn end_of(&self, folders: &HashSet<PathBuf>, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        tokio::select! {
            () = cancel.cancelled() => return Err(ScmFailure::Cancelled),
            () = self.disposal().done_with(folders) => {}
        }
        if self.disposal().due().refused.is_disjoint(folders) {
            return Ok(());
        }
        Err(ScmFailure::QueueFull { queue: LaneKind::MaintenanceIo.name().to_owned() })
    }

    /// Waits for the deletions that are under way.
    pub(crate) async fn deletions_end(&self, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        let known = self.disposal().due().known.clone();
        self.end_of(&known, cancel).await
    }

    /// The folders worktree `id` left in the trash that are still there; an error when that cannot be told.
    pub async fn left_of(&self, id: &str, cancel: &CancellationToken) -> Result<Vec<PathBuf>, ScmFailure> {
        let (data, id) = (self.data_dir().to_path_buf(), id.to_owned());
        let (mut left, unread) = on_lane(self.scm().lane, cancel, move || leftovers(&data)).await?;
        if let Some(error) = unread {
            return Err(error.into());
        }
        left.retain(|folder| folder.file_name().and_then(|name| name.to_str()).and_then(label_of) == Some(id.as_str()));
        Ok(left.into_iter().collect())
    }

    /// Waits until the files of the removed worktree `id` are gone; what keeps those that stay.
    pub async fn files_gone(&self, id: &str, cancel: &CancellationToken) -> Result<Option<String>, ScmFailure> {
        let left: HashSet<PathBuf> = self.left_of(id, cancel).await?.into_iter().collect();
        self.dispose(left.iter().cloned());
        self.end_of(&left, cancel).await?;
        let left = self.left_of(id, cancel).await?;
        let due = self.disposal().due();
        Ok(left.first().map(|folder| due.stuck.get(folder).cloned().unwrap_or_else(|| folder.display().to_string())))
    }

    /// Deletes one folder of the trash now, for a caller that needs its room.
    pub(crate) async fn empty_trash(&self, folder: PathBuf) {
        let (store, freed, shown) = (self.data_dir().join(STORE_DIR), self.freed().clone(), folder.display().to_string());
        // Decided already: a cancelled pass still finishes the folder it began.
        let deleted = match self.scm().lane.submit_wait(&CancellationToken::new(), move |_| delete(&store, &folder, &freed).blocker()).await {
            Ok(job) => job.await.unwrap_or_else(|dropped| Some(dropped.to_string())),
            Err(refused) => Some(refused.to_string()),
        };
        if let Some(why) = deleted {
            tracing::warn!("worktree removal: {shown} is not deleted yet: {why}");
        }
    }

    pub(crate) async fn folders_apart(&self, cancel: &CancellationToken) -> Result<Vec<PathBuf>, ScmFailure> {
        let data = self.data_dir().to_path_buf();
        on_lane(self.scm().lane, cancel, move || set_apart(&data)).await
    }

    /// Finishes what earlier deletions left in the trash, but for those under way: `(folder, what blocks it)` of each that stays.
    pub(crate) async fn sweep_trash(&self, cancel: &CancellationToken) -> Result<Vec<(PathBuf, String)>, ScmFailure> {
        let data = self.data_dir().to_path_buf();
        let (mut left, unread) = on_lane(self.scm().lane, cancel, move || leftovers(&data)).await?;
        if let Some(error) = unread {
            tracing::warn!("worktree removal: what earlier removals left could not all be listed: {error}");
        }
        {
            let due = self.disposal().due();
            left.retain(|folder| !due.known.contains(folder));
        }
        let left: HashSet<PathBuf> = left.into_iter().collect();
        self.dispose(left.iter().cloned());
        self.end_of(&left, cancel).await?;
        let mut stuck: Vec<(PathBuf, String)> = std::mem::take(&mut self.disposal().due().stuck).into_iter().collect();
        stuck.sort();
        Ok(stuck)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::golden_tests::link_dir;
    use crate::golden_tests::real_tempdir;

    const LAST: Last = Last { unused: true, unchanged: true, allowed: true };

    #[test]
    fn links_inside_a_deleted_folder_are_unlinked_and_their_targets_untouched() {
        let dir = real_tempdir();
        let (doomed, outside) = (dir.path().join("doomed"), dir.path().join("outside"));
        std::fs::create_dir_all(doomed.join("a/b")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("kept.txt"), "kept").unwrap();
        std::fs::write(doomed.join("a/b/file"), "12345").unwrap();
        link_dir(&outside, &doomed.join("a").join("link"));
        link_dir(&dir.path().join("a-target-long-gone"), &doomed.join("dangling"));
        let cleared = remove_tree(dir.path(), &doomed, LAST);
        assert_eq!(cleared, Cleared { bytes: 5, blocked: None });
        assert!(!doomed.exists());
        assert_eq!(std::fs::read_to_string(outside.join("kept.txt")).unwrap(), "kept");
    }

    #[test]
    fn a_link_given_as_the_folder_goes_alone() {
        let dir = real_tempdir();
        let (outside, link) = (dir.path().join("outside"), dir.path().join("link"));
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("kept.txt"), "kept").unwrap();
        link_dir(&outside, &link);
        assert_eq!(remove_tree(dir.path(), &link, LAST).blocked, None);
        assert!(std::fs::symlink_metadata(&link).is_err());
        assert!(outside.join("kept.txt").exists());
    }

    #[test]
    fn read_only_files_and_folders_go_too() {
        let dir = real_tempdir();
        let doomed = dir.path().join("doomed");
        std::fs::create_dir_all(doomed.join("cache")).unwrap();
        let file = doomed.join("cache/locked");
        std::fs::write(&file, "x").unwrap();
        for path in [&file, &doomed.join("cache")] {
            let mut permissions = std::fs::metadata(path).unwrap().permissions();
            permissions.set_readonly(true);
            std::fs::set_permissions(path, permissions).unwrap();
        }
        assert_eq!(remove_tree(dir.path(), &doomed, LAST).blocked, None);
        assert!(!doomed.exists());
    }

    /// So many at once and each folder once; a worker that never ran, or was the last and is cut off, leaves the rest to the next sweep
    /// and says so.
    #[test]
    fn folders_are_deleted_a_few_at_once_and_what_no_worker_took_is_given_up() {
        let disposal = Arc::new(Disposal::default());
        let worker = || Worker { disposal: disposal.clone(), store: PathBuf::new(), freed: Arc::default(), at: None, left: false };
        let folders = |count: usize| (0..count).map(|n| PathBuf::from(n.to_string()));
        assert_eq!((disposal.add(folders(2)), disposal.add(folders(5)), disposal.add(folders(6))), (2, 1, 0));
        let [mut first, second, third] = [(); 3].map(|()| worker());
        assert_eq!(first.next(), Some(PathBuf::from("0")));
        drop((second, third));
        assert!(matches!(&*disposal.due(), Due { workers: 1, known, .. } if known.len() == 6));
        drop(first);
        let due = disposal.due();
        assert!(due.workers == 0 && due.known.is_empty() && due.waiting.is_empty() && due.refused.len() == 5);
    }

    /// Nothing is written for a folder moved away: the name of a record would not fit here.
    #[test]
    fn a_folder_moves_where_nothing_can_be_written() {
        let dir = real_tempdir();
        let doomed = dir.path().join("doomed");
        std::fs::create_dir_all(&doomed).unwrap();
        let label = "x".repeat(252 - format!("-{}-{}-0", std::process::id(), now_ms()).len());
        into_trash(dir.path(), &doomed, dir.path(), &label, LAST).unwrap();
        assert!(!doomed.exists());
        assert_eq!(std::fs::read_dir(dir.path().join(TRASH_DIR)).unwrap().count(), 1);
    }

    /// Whose the data folder is may change while a busy folder is tried again: nothing goes once it is another core's.
    #[cfg(windows)]
    #[test]
    fn a_folder_tried_again_is_asked_about_again() {
        use std::os::windows::fs::OpenOptionsExt;
        for moves in [true, false] {
            let dir = real_tempdir();
            let doomed = dir.path().join("doomed");
            std::fs::create_dir_all(&doomed).unwrap();
            let file = doomed.join("open.txt");
            std::fs::write(&file, "x").unwrap();
            let held = std::sync::Mutex::new(Some(std::fs::OpenOptions::new().read(true).share_mode(0).open(&file).unwrap()));
            // Asked once for each path of the first try; then the program lets go of the file and another core comes.
            let asked = std::sync::atomic::AtomicU32::new(0);
            let first = if moves { 2 } else { 1 };
            mixdog_statefile::own(
                dir.path(),
                std::sync::Arc::new(move || {
                    let ours = asked.fetch_add(1, Ordering::SeqCst) < first;
                    if !ours {
                        held.lock().unwrap().take();
                    }
                    ours
                }),
            );
            let why = if moves {
                into_trash(dir.path(), &doomed, dir.path(), "doomed", LAST).unwrap_err()
            } else {
                remove_tree(dir.path(), &doomed, LAST).blocker().unwrap()
            };
            assert!(why.contains("another core") && file.exists(), "{why}");
        }
    }

    /// A file a program holds open keeps its folder, is named as the blocker, and leaves `.git` in place.
    #[cfg(windows)]
    #[test]
    fn what_blocks_a_deletion_is_named_and_git_stays_until_the_rest_is_gone() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = real_tempdir();
        let doomed = dir.path().join("doomed");
        std::fs::create_dir_all(doomed.join("sub")).unwrap();
        std::fs::write(doomed.join(".git"), "gitdir: elsewhere").unwrap();
        std::fs::write(doomed.join("sub/open.txt"), "x").unwrap();
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(doomed.join("sub/open.txt")).unwrap();
        let cleared = remove_tree(dir.path(), &doomed, LAST);
        assert_eq!(cleared.blocked.as_ref().map(|(path, _)| path.as_str()), Some("sub/open.txt"));
        assert!(doomed.join(".git").exists());
        assert!(into_trash(dir.path(), &doomed, dir.path(), "doomed", LAST).is_err(), "an open file refuses the rename");
        assert!(doomed.join("sub/open.txt").exists());
        drop(held);
        assert_eq!(remove_tree(dir.path(), &doomed, LAST).blocked, None);
        assert!(!doomed.exists());
    }
}
