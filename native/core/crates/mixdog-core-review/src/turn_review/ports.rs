//! What the turn review needs from the world around it. Each port has one real implementation
//! (composed in `mixdog-app-server-daemon`) and a scripted one in the tests.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use mixdog_core_api::turn_review::ReviewContent;
use serde_json::Value;

/// The Git baseline of one turn (Node's turn worktree snapshot): the tree of the work tree at the
/// start of the turn, kept so a review has a durable source.
#[async_trait]
pub trait WorktreeBase: Send + Sync {
    /// The canonical top level of the repository the turn ran in.
    fn root(&self) -> String;
    fn baseline_tree(&self) -> String;
    /// The recorded first states of the paths tools wrote (`baselineFiles` values), for the
    /// durable record.
    fn baseline_files(&self) -> Vec<Value>;
    /// A tool is about to replace `path`: its first-before bytes fill holes in the baseline
    /// (`recordTurnWorktreeFileChange`).
    fn record_file_change(&self, path: &str, before: &ReviewContent);
    /// The last refresh's review of the baseline against the worktree (the snapshot's `files`,
    /// `patch` and `patchTruncated`).
    fn review(&self) -> SnapshotReview;
    /// Brings the baseline's current capture up to date; `force` always captures afresh
    /// (`refreshTurnWorktreeSnapshot`).
    async fn refresh(&self, force: bool);
    /// The most recently captured tree OID (updated by `refresh`).
    fn current_tree(&self) -> String {
        self.baseline_tree()
    }
    /// Paths excluded during the most recent `capture_tree` (e.g. untracked > 2 MiB, unreadable,
    /// special/non-regular, nested repo) so seal never mistakes them for deletions.
    fn capture_excluded(&self) -> std::collections::HashMap<String, ExcludedPathEntry> {
        std::collections::HashMap::new()
    }
    /// Non-UTF-8 paths observed during the most recent `capture_tree` (reported honestly as not
    /// covered rather than silently skipped or lossily decoded).
    fn non_utf8_excluded(&self) -> Vec<Vec<u8>> {
        Vec::new()
    }
    /// Tracked paths that `diff-files` reported as stat-modified during turn-start `create`
    /// (before the shadow index was updated), synchronously captured before `begin_turn` returns.
    fn start_stat_dirty_tracked(&self) -> Vec<String> {
        Vec::new()
    }
    /// Tracked paths that `diff-files` reported as stat-modified during any `refresh` of this
    /// turn (before `add_paths` updated the shadow index), so LF-only ↔ CRLF-only edits
    /// under `core.autocrlf` are detected even when normalized Git tree OIDs are equal.
    fn stat_dirty_tracked(&self) -> Vec<String> {
        Vec::new()
    }
    /// Non-empty when the most recent `refresh` failed its snapshot scan.
    fn last_capture_error(&self) -> Option<String> {
        None
    }
    /// Whether that failure was the snapshot being removed mid-capture rather than a scan failure.
    fn last_capture_interrupted(&self) -> bool {
        false
    }
}

/// One path excluded during a snapshot `capture_tree`, with optional `lstat` stamp so seal can
/// skip untouched pre-existing large files instead of listing them on every turn.
#[derive(Clone, Debug, PartialEq)]
pub struct ExcludedPathEntry {
    pub reason: mixdog_core_api::turn_review::RecoveryExcludedReason,
    pub detail: String,
    /// `(size, mtime_ms, change_ms)` from `lstat`, when available.
    pub stamp: Option<(u64, f64, f64)>,
}

/// What a refreshed snapshot holds of its diff.
#[derive(Clone, Default, Debug)]
pub struct SnapshotReview {
    pub files: Vec<crate::turn_review::review_diff::Obj>,
    pub patch: String,
    pub patch_truncated: bool,
}

/// One raw path entry from comparing two shadow trees (`diff-tree -r --no-renames -z`),
/// preserving native untrimmed path identity and Git modes/OIDs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShadowDiffEntry {
    /// Exact raw path bytes emitted by Git `-z` (never trimmed or lossy-converted).
    pub raw_path: Vec<u8>,
    /// UTF-8 path string when `raw_path` is valid UTF-8 (untrimmed).
    pub rel_path: Option<String>,
    /// `"A"`, `"M"`, `"D"`, or `"T"`.
    pub status: String,
    pub old_mode: Option<String>,
    pub new_mode: Option<String>,
    pub old_oid: Option<String>,
    pub new_oid: Option<String>,
}

/// Dirty tracked and untracked paths observed at turn start (read-only, optional locks off).
#[derive(Clone, Default, Debug)]
pub struct StartDirtyScan {
    /// Paths that were dirty tracked or untracked at turn start (raw bytes + optional UTF-8).
    pub dirty_or_untracked: Vec<(Vec<u8>, Option<String>)>,
    /// Paths tracked cleanly in Git's index at turn start (normalized key set).
    pub tracked_keys: std::collections::HashSet<String>,
}

/// A checkout root as Git reported it: only [`ReviewWorktrees::repository_root`] makes one, so a read that takes it starts no
/// `rev-parse` of its own. Resolved once per capture, seal or undo, never kept longer: the folder may move or stop being a
/// checkout in between.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoryRoot(String);

impl RepositoryRoot {
    pub(super) fn resolved(root: String) -> Self {
        Self(root)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

/// The scope a recorded baseline is re-opened with.
#[derive(Clone, Default, Debug)]
pub struct ResumeScope {
    /// The paths the recording session owns; empty is unscoped.
    pub paths: Vec<String>,
    pub baseline_files: Vec<Value>,
}

#[async_trait]
pub trait ReviewWorktrees: Send + Sync {
    /// `resumeTurnWorktreeSnapshot`: a recorded baseline tree re-opened; `None` when it is gone.
    async fn resume(&self, worktree: &str, baseline_tree: &str, scope: &ResumeScope) -> Option<Arc<dyn WorktreeBase>>;
    /// `resumeTurnWorktreeFilePatch`: one file of a recorded baseline against the worktree now.
    async fn resume_file_patch(
        &self,
        worktree: &str,
        baseline_tree: &str,
        scope: &ResumeScope,
        path: &str,
        old_path: &str,
        max_bytes: usize,
    ) -> Option<crate::turn_review::review_diff::Obj>;
    /// `forgetTurnWorktreeRoot(root)`: the removed and the kept shadow paths.
    async fn forget_root(&self, root: &str) -> (Vec<std::path::PathBuf>, Vec<std::path::PathBuf>);
    /// `createTurnWorktreeSnapshot(worktree)`: `None` outside a repository.
    async fn create(&self, worktree: &str) -> Option<Arc<dyn WorktreeBase>>;
    /// `noteTurnWorktreeChange(paths)`: a boundary signal; `None` means anything may have changed.
    fn note_change(&self, paths: Option<&[String]>);
    /// `onTurnReviewChanged(listener)`: the listener runs once after the task that stamped a worktree
    /// or changed a snapshot's review.
    fn on_review_changed(&self, listener: Arc<dyn Fn() + Send + Sync>) -> Arc<dyn Fn() -> bool + Send + Sync>;
    /// `canonicalPath(path)`: the path with the symlinks of its nearest existing ancestor
    /// resolved, spelled the way Git reports the root.
    fn canonical_path(&self, path: &str) -> String;
    /// Resolves once every review signal raised so far has reached its listeners (what a Node caller gets from one `await` after the
    /// signal's task). Only a worktree port that dispatches signals has anything to wait for.
    #[cfg(any(test, feature = "test-support"))]
    async fn review_signal_settled(&self) {}

    /// Compare `baseline_tree` and `current_tree` in `root`'s shadow repository using
    /// `diff-tree -r --no-renames -z`. Strictly read-only, optional locks off. Here and in the reads below, `root` is `None`
    /// for a worktree that no longer resolves, which reads as nothing found.
    async fn diff_trees_raw(&self, root: Option<&RepositoryRoot>, baseline_tree: &str, current_tree: &str) -> Option<Vec<ShadowDiffEntry>>;

    /// Every UTF-8 file path of `tree` in `root`'s shadow repository (`ls-tree -r -z --name-only`);
    /// `None` when the tree cannot be read. Strictly read-only, optional locks off.
    async fn tree_paths(&self, root: Option<&RepositoryRoot>, tree: &str) -> Option<Vec<String>>;

    /// Read a blob from `baseline_tree` in `root`'s shadow repository with the repository's
    /// checkout filters applied (`cat-file --filters <tree>:<path>`). Strictly read-only.
    async fn read_shadow_blob_filtered(&self, root: Option<&RepositoryRoot>, tree: &str, rel_path: &str, max_bytes: u64) -> Option<Vec<u8>>;

    /// Read raw blob bytes from `tree` in `root`'s shadow repository without smudge filters
    /// (`cat-file blob <tree>:<path>`). Strictly read-only, optional locks off.
    async fn read_shadow_blob_raw(&self, root: Option<&RepositoryRoot>, tree: &str, rel_path: &str, max_bytes: u64) -> Option<Vec<u8>>;

    /// Those of `paths` Git checks out byte for byte as stored: a pinned `core.autocrlf=false` and no conversion or filter
    /// attribute. Their [`read_shadow_blob_filtered`](Self::read_shadow_blob_filtered) is their raw blob. A path left out may
    /// or may not be converted.
    async fn unconverted_paths(&self, _root: Option<&RepositoryRoot>, _paths: &[String]) -> std::collections::HashSet<String> {
        std::collections::HashSet::new()
    }

    /// List paths that are dirty tracked or untracked in `root` (strictly read-only,
    /// `--no-optional-locks`, `GIT_OPTIONAL_LOCKS=0`), plus tracked path keys.
    async fn dirty_and_untracked_paths(&self, root: Option<&RepositoryRoot>) -> Option<StartDirtyScan>;

    /// Evaluate whether `paths` were ignored by all `.gitignore` files (root and nested) in
    /// `tree` plus the source repository's `info/exclude`, using a scratch directory under
    /// `tmp_base` and never writing to the user's `.git`. Returns `None` on error (fail-closed).
    async fn check_paths_ignored_in_tree(
        &self,
        root: Option<&RepositoryRoot>,
        tree: &str,
        tmp_base: &Path,
        paths: &[String],
        max_file_bytes: u64,
        max_out_bytes: u64,
    ) -> Option<std::collections::HashSet<String>>;

    /// Resolves the Git checkout root for `worktree` without creating or modifying shadow storage.
    async fn repository_root(&self, _worktree: &str) -> Option<RepositoryRoot> {
        None
    }

    /// Measures existing shadow storage bytes and whether shadow work is active on `worktree`'s root,
    /// without creating or modifying storage.
    async fn shadow_usage(&self, _worktree: &str) -> Result<ShadowUsage, String> {
        Ok(ShadowUsage::default())
    }

    /// Retires and removes `repo_root`'s shadow storage under per-directory serialization if `is_busy()`
    /// reports idle and existing aggregate logical bytes match `expected_bytes` once the shadow directory
    /// lock is held.
    async fn clear_root_if_idle(
        &self,
        _repo_root: &str,
        _expected_bytes: u64,
        _is_busy: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<ShadowClearOutcome, ShadowClearError> {
        Ok(ShadowClearOutcome::default())
    }

    /// `createTurnWorktreeSnapshot(worktree)` attributed to `session_id` so the shadow repository
    /// durably tracks ownership of its captured objects.
    async fn create_for_session(&self, worktree: &str, _session_id: &str) -> Option<Arc<dyn WorktreeBase>> {
        self.create(worktree).await
    }

    /// Lists confined shadow repositories where `session_id` has durable ownership metadata.
    async fn list_session_shadow_targets(&self, _session_id: &str) -> Result<Vec<ShadowSessionTarget>, String> {
        Ok(Vec::new())
    }

    /// Releases `session_id`'s durable ownership in `target` under per-directory locking,
    /// reclaiming private disk data without harming surviving sessions or unverified legacy owners.
    /// Calls `load_surviving` only under the directory lock when `target` is a strictly tracked
    /// sole-owner directory with no unexpected refs and is otherwise eligible for full deletion.
    async fn purge_session_shadow_target(
        &self,
        _session_id: &str,
        _target: &ShadowSessionTarget,
        _is_busy: &(dyn Fn() -> bool + Send + Sync),
        _load_surviving: &(dyn Fn() -> SurvivingRefsFuture + Send + Sync),
    ) -> Result<(), ShadowClearError> {
        Ok(())
    }
}

/// One confined shadow repository candidate where a session has durable ownership metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShadowSessionTarget {
    pub dir_key: String,
    pub repo_root: Option<String>,
}

/// Boxed future resolving surviving durable store references for one shadow target, returning
/// `None` when surviving metadata cannot be verified (fail-closed).
pub type SurvivingRefsFuture = std::pin::Pin<Box<dyn std::future::Future<Output = Option<ShadowSurvivingRefs>> + Send>>;

/// Surviving durable store references to one shadow repository, collected fail-closed from
/// remaining sessions' metadata on disk before deleting a sole-owner directory.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShadowSurvivingRefs {
    pub any_surviving_root_reference: bool,
    pub referenced_oids: std::collections::HashSet<String>,
}

/// Read-only shadow storage measurement for one checkout root.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShadowUsage {
    pub repository_root: Option<String>,
    pub exists: bool,
    pub bytes: u64,
    pub busy: bool,
}

/// Outcome of guarded per-root shadow storage removal.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShadowClearOutcome {
    pub cleared: bool,
    pub freed_bytes: u64,
    pub remaining_bytes: u64,
}

/// Failure of guarded per-root shadow storage removal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShadowClearError {
    Busy,
    Stale { expected_bytes: u64, actual_bytes: u64 },
    Failed(String),
}

pub struct GitRun {
    pub code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// `runGitOffThread`: one Git child to completion. An `Err` is a spawn failure, a timeout or an
/// output overflow (Node rejects).
#[async_trait]
pub trait ReviewGit: Send + Sync {
    async fn run_with(&self, cwd: &str, args: &[String], input: Vec<u8>, options: &GitOptions) -> Result<GitRun, String>;

    async fn run(&self, cwd: &str, args: &[String], input: Vec<u8>) -> Result<GitRun, String> {
        self.run_with(cwd, args, input, &GitOptions::default()).await
    }
}

/// The input of `git check-ignore -z --stdin`. It takes no literal pathspecs, so a name whose leading `:` it would read as magic
/// goes in as `./:name`; [`ignored_paths`] answers it as it was given.
pub(super) fn check_ignore_input(paths: &[impl AsRef<str>]) -> Vec<u8> {
    let mut input = Vec::new();
    for path in paths.iter().map(AsRef::as_ref) {
        if path.starts_with(':') {
            input.extend_from_slice(b"./");
        }
        input.extend_from_slice(path.as_bytes());
        input.push(0);
    }
    input
}

/// The paths `git check-ignore -z --stdin` answered.
pub(super) fn ignored_paths(stdout: &[u8]) -> impl Iterator<Item = &str> {
    stdout
        .split(|b| *b == 0)
        .filter(|path| !path.is_empty())
        .filter_map(|path| std::str::from_utf8(path).ok())
        .map(|path| path.strip_prefix("./").filter(|name| name.starts_with(':')).unwrap_or(path))
}

/// What runGitOffThread takes besides the arguments.
#[derive(Clone, Debug)]
pub struct GitOptions {
    /// nv: { GIT_INDEX_FILE }: the scratch index a command reads and writes.
    pub index_file: Option<std::path::PathBuf>,
    /// maxBytes: output past it fails the run with [OUTPUT_OVERFLOW].
    pub max_bytes: Option<u64>,
    /// timeoutMs: the child is killed and the run fails once it has run this long.
    pub timeout: Duration,
    /// Extra environment variables overlaid onto the git child process.
    pub extra_env: Vec<(String, String)>,
}

impl Default for GitOptions {
    fn default() -> Self {
        Self { index_file: None, max_bytes: None, timeout: COMMAND_TIMEOUT, extra_env: Vec::new() }
    }
}

/// `COMMAND_TIMEOUT_MS` of `turn-worktree-snapshot.mjs`: every shadow-repository command.
pub const COMMAND_TIMEOUT: Duration = Duration::from_millis(30_000);
/// The `timeoutMs: 300_000` of `scheduleShadowGc`.
pub const GC_TIMEOUT: Duration = Duration::from_millis(300_000);
/// `APPLY_TIMEOUT_MS` of `turn-changes.mjs`: the Git reads and the apply of an Undo/Reapply.
pub const APPLY_TIMEOUT: Duration = Duration::from_millis(60_000);
/// The `timeoutMs: 10_000` of `ignoredChangePaths` (`turn-snapshot.mjs`).
pub const IGNORED_PATHS_TIMEOUT: Duration = Duration::from_millis(10_000);

impl GitOptions {
    pub fn timeout(timeout: Duration) -> Self {
        Self { timeout, ..Self::default() }
    }
}

/// The Err of a run whose output passed maxBytes (Node's EMAXBUFFER).
pub const OUTPUT_OVERFLOW: &str = "EMAXBUFFER";

/// What [`ReviewDisk::current_text`] found.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum CurrentText {
    Absent,
    /// Unreadable, binary, large, or reached through a link.
    Unreadable,
    Text(String),
}

/// Synchronous reads for a job that runs on the interactive read lane.
pub trait ReadFs {
    fn read(&self, path: &Path) -> std::io::Result<Option<Vec<u8>>>;
    fn stat(&self, path: &Path) -> std::io::Result<Option<FileStamp>>;
    /// `readdir(path, { withFileTypes })`: `(name, is_file, is_dir)`; a missing directory is empty.
    fn list(&self, path: &Path) -> std::io::Result<Vec<(String, bool, bool)>>;
}

pub type ReadJob = Box<dyn FnOnce(&dyn ReadFs) + Send>;

/// Synchronous file access for a job that runs on the durability lane.
pub trait BlockingFs: ReadFs {
    /// `writeFileAtomicAsync(path, bytes, { createOnly, fsync })`.
    fn write_atomic(&self, path: &Path, bytes: &[u8], create_only: bool, fsync: bool) -> std::io::Result<()>;
    /// `rm(path, { force: true })`.
    fn remove(&self, path: &Path) -> std::io::Result<()>;
    /// `rm(path, { recursive: true, force: true })`.
    fn remove_tree(&self, path: &Path) -> std::io::Result<()>;
    /// `mkdir(path, { recursive: true, mode: 0o700 })`.
    fn create_private_dir_all(&self, path: &Path) -> std::io::Result<()>;
    /// Appends `bytes` to `path` (created when missing) and reads them back from where they were
    /// written. Bytes that are not all there are cut away (the file returns to its prior size)
    /// before the error is returned, so a later read never applies them and a partial line never
    /// stays in the middle of the file.
    fn append_verified(&self, path: &Path, bytes: &[u8]) -> std::io::Result<Appended>;
}

/// What [`BlockingFs::append_verified`] left in the file.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Appended {
    /// The size the file had before the append.
    pub prior_size: u64,
    /// The file after it.
    pub stamp: FileStamp,
}

pub type BlockingJob = Box<dyn FnOnce(&dyn BlockingFs) + Send>;

/// What `currentFile` finds.
#[derive(Clone, PartialEq, Debug)]
pub enum CurrentFile {
    Absent,
    Unsafe,
    Present { file: std::path::PathBuf, size: u64, sig: String },
}

/// What `current_symlink` finds (never follows the final component).
#[derive(Clone, PartialEq, Debug)]
pub enum CurrentSymlink {
    Absent,
    Unsafe,
    Present { target: Vec<u8> },
}

/// lstat of a path (links are not followed).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct LinkStat {
    pub is_file: bool,
    pub is_symlink: bool,
    pub size: u64,
    /// mtimeMs and ctimeMs.
    pub mtime_ms: f64,
    pub change_ms: f64,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct FileStamp {
    pub mtime_ms: f64,
    pub size: u64,
}

/// The files of the review store (`<data>/turn-snapshots`), on the durability lane.
#[async_trait]
pub trait ReviewDisk: Send + Sync {
    async fn read(&self, path: &Path) -> std::io::Result<Option<Vec<u8>>>;
    async fn stat(&self, path: &Path) -> std::io::Result<Option<FileStamp>>;
    /// Writes by rename, flushed before it is published: a crash must not leave a record that
    /// reads as NUL.
    async fn write_atomic(&self, path: &Path, bytes: Vec<u8>) -> std::io::Result<()>;
    /// Removes a file; a missing one is not an error (`rm({ force: true })`).
    async fn remove(&self, path: &Path) -> std::io::Result<()>;
    async fn list(&self, dir: &Path) -> std::io::Result<Vec<(String, FileStamp)>>;
    async fn create_dir_all(&self, dir: &Path) -> std::io::Result<()>;
    /// lstat(path); a missing path is None.
    async fn lstat(&self, path: &Path) -> std::io::Result<Option<LinkStat>>;
    /// Runs `job` on the interactive read lane, so a read never queues behind writes.
    async fn blocking_read(&self, job: ReadJob) -> std::io::Result<()>;
    /// Runs `job` on the durability lane, under `lock`'s file lock (`<lock>.lock`, waited for as long as given)
    /// when given. A lock not taken in that time is the `Err`; the job did not run.
    async fn blocking(&self, lock: Option<(&Path, Duration)>, job: BlockingJob) -> std::io::Result<()>;
    /// `currentFile({ root, path })` of the session review: the recorded file read under the link
    /// rules of `currentText`.
    async fn current_file(&self, root: &str, path: &str) -> CurrentFile;
    /// Inspects a recorded symlink target (or plain-text placeholder when `core.symlinks=false`)
    /// without following the final link component while still forbidding link ancestors.
    async fn current_symlink(&self, root: &str, path: &str) -> CurrentSymlink;
    /// `readBounded(file, maxBytes)`: the whole file, `None` when it is larger or cannot be read.
    async fn read_bounded(&self, file: &Path, max_bytes: u64) -> Option<Vec<u8>>;
    /// `fileDigest`: the SHA-256 of a regular file up to `max_bytes`, `None` otherwise.
    async fn file_digest(&self, file: &Path, max_bytes: u64) -> Option<String>;
    /// rename(from, to).
    async fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()>;
    /// copyFile(from, to).
    async fn copy_file(&self, from: &Path, to: &Path) -> std::io::Result<()>;
    /// link(from, to): `to` becomes a second name of the file `from`.
    async fn hard_link(&self, from: &Path, to: &Path) -> std::io::Result<()>;
    /// rm(dir, { recursive: true, force: true }).
    async fn remove_tree(&self, dir: &Path) -> std::io::Result<()>;
    /// Measures logical regular-file bytes inside `dir` (a direct child of `store_dir`),
    /// never following symlinks, junctions or mount points and never initializing anything.
    /// Returns `(exists, bytes)`.
    async fn measure_shadow_tree(&self, store_dir: &Path, dir: &Path) -> std::io::Result<(bool, u64)>;
    /// Removes `dir` (a direct child of `store_dir`) without following symlinks/reparse points,
    /// without crossing filesystem boundaries, and without changing permissions on shared/hardlinked files.
    /// Reported bytes are file lengths, not physical blocks; Windows counts each hard link.
    async fn remove_shadow_tree(&self, store_dir: &Path, dir: &Path) -> std::io::Result<(u64, Option<std::io::Error>)>;
    /// Like [`Self::remove_shadow_tree`], but defers unlinking `last_file` (a single direct child
    /// file name inside `dir`) until every other entry is removed without error so a partial
    /// failure or crash retains positive retry evidence.
    async fn remove_shadow_tree_deferring(&self, store_dir: &Path, dir: &Path, last_file: &str) -> std::io::Result<(u64, Option<std::io::Error>)>;
    /// Lists confined 24-hex shadow directory names directly inside `store_dir` without following
    /// symlinks, junctions or mount boundaries and without initializing storage.
    async fn list_shadow_dirs(&self, store_dir: &Path) -> std::io::Result<Vec<String>>;
    /// Whether `path` is a directory now (`stat(path).isDirectory()`).
    async fn is_dir(&self, path: &Path) -> bool;
    /// `currentText(root, path)`: the recorded file's text now, read only through its recorded
    /// location (never through a link) and only when it is small UTF-8 text.
    async fn current_text(&self, root: &str, path: &str) -> CurrentText;
    /// `Date.now()`.
    fn now_ms(&self) -> f64;
}
