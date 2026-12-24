//! The shadow repository (Node `turn-worktree-snapshot.mjs`): a bare repository of the review's own
//! per root, under `<data>/turn-worktree-snapshots-v1/<sha256(pathKey(root))[..24]>`, that borrows
//! the user's objects through `objects/info/alternates` and keeps its own index. A turn's baseline
//! tree and every tool-baseline blob are written there, so the user's `.git` is never written to
//! and their garbage collection never takes a baseline. Maintained by `git gc --auto`
//! (`--prune=7.days.ago`) one minute after its first use in the process, removed by [`forget_root`].
//!
//! Not ported: the batched blob hashing (`hashBlobs`, `addsReplaceNothing`), which only saves
//! process spawns; the per-entry path it falls back to produces the same tree and rows.
// Every std::fs call is behind `ReviewDisk`; the only sync probes are Node's `*Sync` ones.
#![allow(clippy::disallowed_methods, reason = "Node's canonicalPath is synchronous")]

use std::collections::BTreeMap;
use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;

/// One tool-written file for the baseline index: path, bytes, mode, and whether it is a link.
type ToolEntry = (String, Option<Vec<u8>>, Option<String>, bool);

use mixdog_rt::ChainGuard;
use mixdog_rt::KeyedChains;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

use indexmap::IndexMap;
use mixdog_core_api::turn_review::ReviewContent;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;
use sha2::Digest;
use sha2::Sha256;

use super::nodepath;
use super::patch::clean;
use super::patch::split_patch_sections;
use super::ports::COMMAND_TIMEOUT;
use super::ports::GC_TIMEOUT;
use super::ports::GitOptions;
use super::ports::GitRun;
use super::ports::OUTPUT_OVERFLOW;
use super::ports::RepositoryRoot;
use super::ports::ReviewDisk;
use super::ports::ReviewGit;
use super::ports::ShadowClearError;
use super::ports::ShadowClearOutcome;
use super::ports::ShadowSessionTarget;
use super::ports::ShadowUsage;
use super::ports::SurvivingRefsFuture;
use super::review_diff::Obj;
use super::review_diff::PATCH_TOO_LARGE;
use super::review_diff::REVIEW_FILE_PATCH_MAX_BYTES;
use super::review_diff::REVIEW_PATCH_MAX_BYTES;
use super::review_diff::ReviewPatchBudget;
use super::review_diff::patch_omitted_file;
use super::review_diff::review_diff_too_large;
use super::tracker::PATCH_EDIT_MAX_BYTES;

#[cfg(test)]
mod capture_tests;
#[cfg(test)]
mod ignore_tests;

type R<T> = Result<T, String>;

const COMMAND_MAX_BYTES: u64 = 8 * 1024 * 1024;
const PATCH_OUTPUT_SLACK_BYTES: u64 = 64 * 1024;
const PATCH_BATCH_FILES: usize = 32;
/// Windows starts no process whose command line passes 32,767 characters.
const PATH_ARGS_MAX_BYTES: usize = 16 * 1024;
pub(super) const MAX_UNTRACKED_FILE_BYTES: usize = 10 * 1024 * 1024;
const MAX_TOOL_BASELINE_BYTES: usize = PATCH_EDIT_MAX_BYTES;
const SHADOW_GC_PRUNE: &str = "7.days.ago";
const SHADOW_GC_DELAY: std::time::Duration = std::time::Duration::from_secs(60);
const REMOVED_CODE: &str = "TURN_WORKTREE_SNAPSHOT_REMOVED";
pub(super) const SHADOW_OWNERSHIP_FILE: &str = "mixdog-shadow-ownership.json";
const SHADOW_OWNERSHIP_VERSION: u64 = 1;

/// Full SHA-256 hex digest of a session id, used as a durable ownership manifest key.
pub(super) fn shadow_session_key(session_id: &str) -> String {
    let digest = Sha256::digest(session_id.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn is_valid_git_oid(value: &str) -> bool {
    (value.len() == 40 || value.len() == 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_valid_shadow_dir_key(value: &str) -> bool {
    value.len() == 24 && value.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ShadowSessionEntry {
    updated_at: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ShadowOwnershipManifest {
    version: u64,
    tracked_from_creation: bool,
    #[serde(default)]
    legacy_tainted: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    removing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    root: Option<String>,
    #[serde(default)]
    sessions: BTreeMap<String, ShadowSessionEntry>,
}

impl ShadowOwnershipManifest {
    fn is_strictly_tracked(&self) -> bool {
        self.version == SHADOW_OWNERSHIP_VERSION
            && self.tracked_from_creation
            && !self.legacy_tainted
            && self.root.as_deref().is_some_and(|r| !clean(r).is_empty())
    }
}

enum OwnershipLoad {
    Missing,
    Valid(ShadowOwnershipManifest),
    Invalid(String),
}

fn ownership_path(git_dir: &Path) -> PathBuf {
    git_dir.join(SHADOW_OWNERSHIP_FILE)
}

async fn load_ownership_manifest(disk: &Arc<dyn ReviewDisk>, git_dir: &Path) -> OwnershipLoad {
    let path = ownership_path(git_dir);
    match disk.lstat(&path).await {
        Ok(None) => return OwnershipLoad::Missing,
        Ok(Some(stat)) if !stat.is_file || stat.is_symlink => {
            return OwnershipLoad::Invalid("ownership manifest is not a regular file".into());
        }
        Ok(Some(_)) => {}
        Err(err) => return OwnershipLoad::Invalid(err.to_string()),
    }
    let bytes = match disk.read(&path).await {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return OwnershipLoad::Missing,
        Err(err) => return OwnershipLoad::Invalid(err.to_string()),
    };
    let manifest: ShadowOwnershipManifest = match serde_json::from_slice(&bytes) {
        Ok(m) => m,
        Err(err) => return OwnershipLoad::Invalid(err.to_string()),
    };
    if manifest.version != SHADOW_OWNERSHIP_VERSION {
        return OwnershipLoad::Invalid(format!("unsupported ownership manifest version {}", manifest.version));
    }
    OwnershipLoad::Valid(manifest)
}

async fn save_ownership_manifest(disk: &Arc<dyn ReviewDisk>, git_dir: &Path, manifest: &ShadowOwnershipManifest) -> Result<(), String> {
    let path = ownership_path(git_dir);
    if let Some(stat) = disk.lstat(&path).await.map_err(|e| e.to_string())?
        && (!stat.is_file || stat.is_symlink)
    {
        return Err("refusing to overwrite non-regular or symlink shadow ownership manifest".into());
    }
    let bytes = serde_json::to_vec(manifest).map_err(|e| e.to_string())?;
    disk.write_atomic(&path, bytes).await.map_err(|e| e.to_string())
}

/// Checks without spawning Git whether `packed-refs`, `reftable`, or `refs/` contains any ref
/// entry. Shadow captures never write Git refs, so any unexpected ref blocks whole-directory
/// removal conservatively. Fails closed on symlinks, non-regular `packed-refs`, or I/O errors.
async fn has_any_ref_entry(disk: &Arc<dyn ReviewDisk>, git_dir: &Path) -> Result<bool, String> {
    if disk.lstat(&git_dir.join("reftable")).await.map_err(|e| e.to_string())?.is_some() {
        return Ok(true);
    }
    let packed = git_dir.join("packed-refs");
    if let Some(stat) = disk.lstat(&packed).await.map_err(|e| e.to_string())? {
        if !stat.is_file || stat.is_symlink {
            return Err("shadow packed-refs is not a regular file".into());
        }
        if let Some(bytes) = disk.read(&packed).await.map_err(|e| e.to_string())? {
            for line in String::from_utf8_lossy(&bytes).lines() {
                let trimmed = line.trim();
                if !trimmed.is_empty() && !trimmed.starts_with('#') && !trimmed.starts_with('^') {
                    return Ok(true);
                }
            }
        }
    }
    let refs_dir = git_dir.join("refs");
    if let Some(stat) = disk.lstat(&refs_dir).await.map_err(|e| e.to_string())? {
        if stat.is_symlink || !disk.is_dir(&refs_dir).await {
            return Err("shadow refs entry is not a directory".into());
        }
        let outcome: Arc<Mutex<Result<bool, String>>> = Arc::new(Mutex::new(Ok(false)));
        let outcome_out = Arc::clone(&outcome);
        disk.blocking_read(Box::new(move |fs| {
            let mut stack = vec![refs_dir];
            let mut found = false;
            let mut err: Option<String> = None;
            while let Some(dir) = stack.pop() {
                let entries = match fs.list(&dir) {
                    Ok(entries) => entries,
                    Err(e) => {
                        err = Some(e.to_string());
                        break;
                    }
                };
                for (name, _, is_dir) in entries {
                    if is_dir {
                        stack.push(dir.join(&name));
                    } else {
                        found = true;
                        break;
                    }
                }
                if found {
                    break;
                }
            }
            *outcome_out.lock().unwrap_or_else(|e| e.into_inner()) = match err {
                Some(e) => Err(e),
                None => Ok(found),
            };
        }))
        .await
        .map_err(|e| e.to_string())?;
        return outcome.lock().unwrap_or_else(|e| e.into_inner()).clone();
    }
    Ok(false)
}

async fn is_empty_confined_dir(disk: &Arc<dyn ReviewDisk>, store: &Path, dir: &Path) -> bool {
    if !matches!(disk.measure_shadow_tree(store, dir).await, Ok((true, 0))) {
        return false;
    }
    let path = dir.to_path_buf();
    let empty = Arc::new(AtomicBool::new(false));
    let empty_out = Arc::clone(&empty);
    if disk
        .blocking_read(Box::new(move |_| {
            if let Ok(meta) = std::fs::symlink_metadata(&path)
                && meta.is_dir()
                && let Ok(mut entries) = std::fs::read_dir(&path)
                && entries.next().is_none()
            {
                empty_out.store(true, Ordering::SeqCst);
            }
        }))
        .await
        .is_err()
    {
        return false;
    }
    empty.load(Ordering::SeqCst)
}

/// Runs a shadow-repository-only Git command with `cwd = git_dir` and no `--work-tree`, so it
/// still works when the original checkout was deleted and never touches the user's `.git`.
async fn run_bare_shadow_git(git: &Arc<dyn ReviewGit>, git_dir: &Path, args: &[&str], input: Vec<u8>, timeout: std::time::Duration) -> R<GitRun> {
    let cwd = git_dir.to_string_lossy().into_owned();
    let mut full = Vec::with_capacity(args.len() + 6);
    full.extend(["-c", "core.bare=true", "-c", "core.logAllRefUpdates=false", "--git-dir"].map(str::to_owned));
    full.push(cwd.clone());
    full.extend(args.iter().map(|a| (*a).to_owned()));
    let opts = GitOptions { timeout, max_bytes: Some(COMMAND_MAX_BYTES), ..GitOptions::default() };
    let out = git.run_with(&cwd, &full, input, &opts).await?;
    if out.code != 0 {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let detail = clean(&stderr);
        return Err(format!("git {} failed ({}): {}", args.join(" "), out.code, if detail.is_empty() { "no diagnostic" } else { detail }));
    }
    Ok(out)
}

/// `pathKey` of this module: forward slashes and folded on Windows; verbatim on Unix.
pub(super) fn shadow_key(value: &str) -> String {
    let text = super::patch::normalize_sep(clean(value));
    if cfg!(windows) { text.to_lowercase() } else { text }
}

fn plain(path: String) -> String {
    match path.strip_prefix(r"\\?\UNC\") {
        Some(rest) => format!(r"\\{rest}"),
        None => path.strip_prefix(r"\\?\").map(str::to_owned).unwrap_or(path),
    }
}

/// Whether `paths` can follow a Git command as arguments.
fn fits_command_line(paths: &[String]) -> bool {
    paths.iter().map(|path| path.len() + 1).sum::<usize>() <= PATH_ARGS_MAX_BYTES
}

/// `paths` in runs that can each follow a Git command as arguments.
pub(super) fn path_arg_chunks<'a>(paths: &'a [&'a str]) -> Vec<&'a [&'a str]> {
    let mut chunks = Vec::new();
    let (mut start, mut bytes) = (0, 0);
    for (at, path) in paths.iter().enumerate() {
        if at > start && bytes + path.len() + 1 > PATH_ARGS_MAX_BYTES {
            chunks.push(&paths[start..at]);
            (start, bytes) = (at, 0);
        }
        bytes += path.len() + 1;
    }
    if start < paths.len() {
        chunks.push(&paths[start..]);
    }
    chunks
}

/// The `update-index -z --index-info` lines of the rows of `diff-tree -r -z` that name a path of `scope`, or one under it.
fn scoped_index_entries(raw: &[u8], scope: &HashSet<String>) -> Vec<u8> {
    let mut entries = Vec::new();
    let mut fields = raw.split(|b| *b == 0);
    while let (Some(row), Some(path)) = (fields.next(), fields.next()) {
        let row = String::from_utf8_lossy(row);
        // `:<old mode> <new mode> <old oid> <new oid> <status>`; a deletion's new mode and oid are zeros.
        let columns: Vec<&str> = row.split(' ').collect();
        let [_, mode, _, oid, _] = columns[..] else { continue };
        let key = shadow_key(&String::from_utf8_lossy(path));
        if scope.contains(&key) || key.match_indices('/').any(|(at, _)| scope.contains(&key[..at])) {
            entries.extend_from_slice(format!("{mode} {oid}\t").as_bytes());
            entries.extend_from_slice(path);
            entries.push(0);
        }
    }
    entries
}

/// The `(path, blob oid)` of every `.gitignore`, root or nested, in `ls-tree -r -z` output.
fn gitignore_blobs_in_tree_listing(ls_tree_z: &[u8]) -> Vec<(String, String)> {
    let mut gitignore_entries: Vec<(String, String)> = Vec::new();
    for entry in ls_tree_z.split(|b| *b == 0) {
        let Some(tab) = entry.iter().position(|b| *b == b'\t') else {
            continue;
        };
        let Ok(rel) = std::str::from_utf8(&entry[tab + 1..]) else {
            continue;
        };
        if rel != ".gitignore" && !rel.ends_with("/.gitignore") {
            continue;
        }
        let header = std::str::from_utf8(&entry[..tab]).unwrap_or("");
        let mut parts = header.split_whitespace();
        let _mode = parts.next();
        let kind = parts.next();
        let oid = parts.next();
        if kind == Some("blob")
            && let Some(oid) = oid
        {
            gitignore_entries.push((rel.to_owned(), oid.to_owned()));
        }
    }
    gitignore_entries
}

/// `canonicalPath(value)`: `resolve` plus the symlinks of the nearest existing ancestor.
pub(super) fn canonical_path(value: &str) -> String {
    let full = nodepath::resolve_host(&[value]);
    let mut head = full.clone();
    // A path that is itself a link names the link, never the file it points to.
    if std::fs::symlink_metadata(&head).is_ok_and(|meta| meta.file_type().is_symlink()) {
        head = nodepath::resolve_host(&[&head, ".."]);
    }
    while !Path::new(&head).exists() {
        let parent = nodepath::resolve_host(&[&head, ".."]);
        if parent == head {
            return full;
        }
        head = parent;
    }
    let Ok(real) = std::fs::canonicalize(&head) else { return full };
    let rest = nodepath::relative_host(&head, &full);
    nodepath::resolve_host(&[&plain(real.to_string_lossy().into_owned()), &rest])
}

/// `safeRelativePath(root, value)`.
pub(super) fn safe_relative_path(root: &str, value: &str) -> R<String> {
    let requested = clean(value);
    if requested.is_empty() {
        return Err("turn review file path is required".into());
    }
    let full = nodepath::resolve_host(&[root, requested]);
    let rel = nodepath::relative_host(root, &full);
    let norm = super::patch::normalize_sep(&rel);
    if norm.is_empty() || norm == "." || nodepath::is_absolute_host(&rel) || norm.split('/').any(|s| s == "..") {
        return Err("turn review file path is outside the worktree".into());
    }
    Ok(norm)
}

/// Parse a NUL-separated Git path listing without trimming or lossy UTF-8 decoding.
/// Valid UTF-8 paths are returned verbatim; non-UTF-8 byte slices are returned separately so
/// recovery reports them honestly as not covered instead of silently skipping or corrupting names.
pub(super) fn nul_list_strict(bytes: &[u8]) -> (Vec<String>, Vec<Vec<u8>>) {
    let mut utf8 = Vec::new();
    let mut non_utf8 = Vec::new();
    for raw in bytes.split(|b| *b == 0) {
        if raw.is_empty() {
            continue;
        }
        match std::str::from_utf8(raw) {
            Ok(s) => utf8.push(s.to_owned()),
            Err(_) => non_utf8.push(raw.to_vec()),
        }
    }
    (utf8, non_utf8)
}

pub(super) fn nul_list(bytes: &[u8]) -> Vec<String> {
    nul_list_strict(bytes).0
}

/// Every attribute that can make a checkout differ from the stored blob.
const CONVERSION_ATTRIBUTES: [&str; 6] = ["text", "crlf", "eol", "ident", "filter", "working-tree-encoding"];

/// The paths of a `check-attr -z` listing none of whose [`CONVERSION_ATTRIBUTES`] is specified.
fn unspecified_paths(listing: &[u8]) -> HashSet<String> {
    let fields: Vec<&[u8]> = listing.split(|b| *b == 0).collect();
    let mut unspecified: HashSet<String> = HashSet::new();
    for path in fields.as_chunks::<{ 3 * CONVERSION_ATTRIBUTES.len() }>().0 {
        let plain = path.as_chunks::<3>().0.iter().all(|field| field[0] == path[0] && field[2] == b"unspecified");
        if plain && let Ok(path) = std::str::from_utf8(path[0]) {
            unspecified.insert(path.to_owned());
        }
    }
    unspecified
}

fn literal_pathspec(path: &str) -> String {
    format!(":(literal){path}")
}

/// A read-only Git run: optional locks off, so the user's `.git` is never written to.
pub(super) fn readonly_git_options(max_bytes: Option<u64>) -> GitOptions {
    GitOptions { max_bytes, extra_env: vec![("GIT_OPTIONAL_LOCKS".to_owned(), "0".to_owned())], ..GitOptions::default() }
}

/// The shadow repository's directory name for a root's key: the first 24 hex digits of its SHA-256.
pub(super) fn shadow_dir_name(key: &str) -> String {
    let digest = Sha256::digest(key.as_bytes());
    digest.iter().flat_map(|b| [b >> 4, b & 15]).take(24).map(|n| char::from_digit(n as u32, 16).expect("hex")).collect()
}

/// One recorded first state of a path (`baselineFiles`, or a pending tool baseline).
#[derive(Clone, Debug)]
pub(super) struct BaselineEntry {
    pub path: String,
    pub content: Option<Vec<u8>>,
    pub oid: Option<String>,
    pub omitted: bool,
    pub size: u64,
}

impl BaselineEntry {
    pub(super) fn from_value(value: &Value) -> Option<Self> {
        let map = value.as_object()?;
        Some(Self {
            path: map.get("path").and_then(Value::as_str)?.to_owned(),
            content: None,
            oid: map.get("oid").and_then(Value::as_str).filter(|o| !o.is_empty()).map(str::to_owned),
            omitted: map.get("omitted") == Some(&Value::Bool(true)),
            size: map.get("size").and_then(Value::as_f64).unwrap_or(0.0) as u64,
        })
    }
}

#[derive(Clone)]
struct Capture {
    seq: u64,
    stamp: u64,
    explicit: HashSet<String>,
    tree: String,
}

struct LastDiff {
    baseline: String,
    paths: Option<Vec<String>>,
    review: TreeReview,
}

#[derive(Default)]
struct RootState {
    initialized: bool,
    source_index_path: Option<String>,
    source_paths: Option<SourcePaths>,
    source_index_identity: Option<String>,
    source_tracked: HashSet<String>,
    line_ending_args: Vec<String>,
    change_stamp: u64,
    capture_seq: u64,
    last_capture: Option<Capture>,
    /// The SHA-256 of the index bytes `write-tree` last left here, and the tree they write.
    index_tree: Option<(String, String)>,
    last_diff: Option<LastDiff>,
    /// Scratch index names a capture could not remove; every later capture tries again.
    stale_scratch: Vec<PathBuf>,
    last_excluded: std::collections::HashMap<String, super::ports::ExcludedPathEntry>,
    last_non_utf8: Vec<Vec<u8>>,
    last_stat_dirty_tracked: Vec<String>,
    forgotten: bool,
}

#[derive(Clone, Default)]
struct SourcePaths {
    exclude: Option<String>,
    index: Option<String>,
    common_dir: Option<String>,
}

struct GcGate {
    cancelled: bool,
    running: bool,
}

struct Gc {
    gate: Arc<Mutex<GcGate>>,
    task: tokio::task::JoinHandle<()>,
}

/// One worktree root's shadow repository and in-memory state.
pub(super) struct Root {
    pub(super) root: String,
    canonical_key: String,
    dir_key: String,
    git_dir: PathBuf,
    state: Mutex<RootState>,
    gc: Mutex<Option<Gc>>,
    repos: Arc<ReposShared>,
}

struct ReposShared {
    store: PathBuf,
    git: Arc<dyn ReviewGit>,
    disk: Arc<dyn ReviewDisk>,
    /// Per-shadow-directory serialization shared across all `Root` handles (stale or fresh) and cleanup.
    dir_locks: Arc<KeyedChains>,
    states: Mutex<IndexMap<String, Arc<Root>>>,
    maintained: Mutex<HashSet<PathBuf>>,
    temp_seq: AtomicU64,
    /// `onTurnReviewChanged` listeners (`turn-boundary-signal.mjs`).
    review_listeners: Mutex<Listeners>,
    /// `reviewQueued` (`pending`) and whether a dispatch task is in flight (`running`), one lock so a
    /// signal either joins the delivery still to come or starts the next one.
    review_signal: Mutex<SignalState>,
    /// The latest dispatch task, for [`ShadowRepos::review_signal_settled`].
    #[cfg(any(test, feature = "test-support"))]
    review_dispatch: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

#[derive(Default)]
struct SignalState {
    pending: bool,
    running: bool,
}

type Listener = Arc<dyn Fn() + Send + Sync>;

/// How long a test waits for a signal's dispatch task: a failure guard, never a pause (the wait ends when the task does).
#[cfg(any(test, feature = "test-support"))]
const SIGNAL_DISPATCH_DEADLINE: std::time::Duration = std::time::Duration::from_secs(30);

/// A JS `Set` of functions as a delivery walks it: a function is in it once (adding it again changes nothing), and the walk sees
/// what happens to the set meanwhile. An entry removed before the walk reaches it is skipped, one added meanwhile is reached, and
/// one removed and added again goes to the end (so a walk that already ran it runs it again).
#[derive(Default)]
struct Listeners {
    /// Each entry's position in the set's order; later additions take larger numbers.
    entries: Vec<(u64, Listener)>,
    next: u64,
}

impl Listeners {
    fn position(&self, listener: &Listener) -> Option<usize> {
        self.entries.iter().position(|(_, held)| std::ptr::addr_eq(Arc::as_ptr(held), Arc::as_ptr(listener)))
    }

    /// `set.add(fn)`.
    fn add(&mut self, listener: &Listener) {
        if self.position(listener).is_none() {
            self.entries.push((self.next, listener.clone()));
            self.next += 1;
        }
    }

    /// `set.delete(fn)`: whether it was in the set.
    fn delete(&mut self, listener: &Listener) -> bool {
        let Some(at) = self.position(listener) else { return false };
        self.entries.remove(at);
        true
    }

    /// The entry after position `after` (none: the first), with its position.
    fn following(&self, after: Option<u64>) -> Option<(u64, Listener)> {
        self.entries.iter().find(|(at, _)| after.is_none_or(|seen| *at > seen)).cloned()
    }
}

impl ReposShared {
    /// `noteTurnReviewChanged`: signals within one task reach the listeners once, after it (Node queues
    /// one microtask). The dispatch is one task spawned from the signalling task, so on the runtime's
    /// worker it runs once that task yields (tokio keeps a freshly spawned task in the spawning worker's
    /// LIFO slot, which other workers do not steal). One dispatch is in flight at a time: a signal raised
    /// by a listener, as in Node, is delivered by the next round, after this one ends.
    fn note_review_changed(self: &Arc<Self>) {
        {
            let mut state = self.review_signal.lock().unwrap_or_else(|e| e.into_inner());
            state.pending = true;
            if state.running {
                return;
            }
            state.running = true;
        }
        let shared = self.clone();
        let dispatch = tokio::spawn(async move {
            loop {
                {
                    let mut state = shared.review_signal.lock().unwrap_or_else(|e| e.into_inner());
                    if !state.pending {
                        state.running = false;
                        return;
                    }
                    state.pending = false;
                }
                // `for (const fn of host.reviews)`: the live set, read again after every listener.
                let mut seen = None;
                loop {
                    let next = shared.review_listeners.lock().unwrap_or_else(|e| e.into_inner()).following(seen);
                    let Some((at, listener)) = next else { break };
                    seen = Some(at);
                    listener();
                }
            }
        });
        #[cfg(any(test, feature = "test-support"))]
        {
            *self.review_dispatch.lock().unwrap_or_else(|e| e.into_inner()) = Some(dispatch);
        }
        #[cfg(not(any(test, feature = "test-support")))]
        drop(dispatch);
    }
}

pub struct ShadowRepos {
    shared: Arc<ReposShared>,
}

/// A diff between two trees, bounded as a review reply.
#[derive(Clone, Default)]
pub(super) struct TreeReview {
    pub patch: String,
    pub files: Vec<Obj>,
    pub patch_truncated: bool,
    pub diff_too_large: bool,
    pub current_tree: String,
}

impl ShadowRepos {
    /// `store`: `<data>/turn-worktree-snapshots-v1`.
    pub fn new(store: PathBuf, git: Arc<dyn ReviewGit>, disk: Arc<dyn ReviewDisk>) -> Self {
        Self {
            shared: Arc::new(ReposShared {
                store,
                git,
                disk,
                dir_locks: KeyedChains::new(),
                states: Mutex::new(IndexMap::new()),
                maintained: Mutex::new(HashSet::new()),
                temp_seq: AtomicU64::new(0),
                review_listeners: Mutex::new(Listeners::default()),
                review_signal: Mutex::new(SignalState::default()),
                #[cfg(any(test, feature = "test-support"))]
                review_dispatch: Mutex::new(None),
            }),
        }
    }

    /// A bare `noteTurnReviewChanged()`, for the tests of the dispatch itself.
    #[cfg(test)]
    pub(super) fn raise_review_signal(&self) {
        self.shared.note_review_changed();
    }

    /// `onTurnReviewChanged(listener)`: registers it and returns `() => set.delete(fn)`. Like the set, the registration is the
    /// function's: one registered twice is one entry, and any unsubscribe that names it removes it, however often it was handed out.
    pub fn on_review_changed(&self, listener: Arc<dyn Fn() + Send + Sync>) -> Arc<dyn Fn() -> bool + Send + Sync> {
        self.shared.review_listeners.lock().unwrap_or_else(|e| e.into_inner()).add(&listener);
        let shared = Arc::downgrade(&self.shared);
        Arc::new(move || shared.upgrade().is_some_and(|shared| shared.review_listeners.lock().unwrap_or_else(|e| e.into_inner()).delete(&listener)))
    }

    /// Resolves once every signal raised so far has reached its listeners (what a Node caller gets from one
    /// `await` after the signal's task). A dispatch task that panicked or was cancelled fails the wait, and so does one that
    /// has not finished within [`SIGNAL_DISPATCH_DEADLINE`] (a listener that never returns).
    #[cfg(any(test, feature = "test-support"))]
    pub async fn review_signal_settled(&self) {
        self.review_signal_settled_within(SIGNAL_DISPATCH_DEADLINE).await;
    }

    /// [`review_signal_settled`](Self::review_signal_settled) with the deadline for each dispatch task named.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn review_signal_settled_within(&self, deadline: std::time::Duration) {
        loop {
            let dispatch = self.shared.review_dispatch.lock().unwrap_or_else(|e| e.into_inner()).take();
            let Some(mut dispatch) = dispatch else { break };
            match mixdog_rt::time::timeout(deadline, &mut dispatch).await {
                Ok(joined) => joined.expect("the review signal dispatch ended without delivering"),
                Err(_) => {
                    // Still in flight: a later wait can still join it.
                    *self.shared.review_dispatch.lock().unwrap_or_else(|e| e.into_inner()) = Some(dispatch);
                    panic!("the review signal dispatch to the onTurnReviewChanged listeners did not finish within {deadline:?}");
                }
            }
        }
        let state = self.shared.review_signal.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!state.pending && !state.running, "a signal is still waiting for its delivery");
    }

    /// `repositoryRoot(worktree)`.
    pub(super) async fn repository_root(&self, worktree: &str) -> Option<RepositoryRoot> {
        let cwd = nodepath::resolve_host(&[if clean(worktree).is_empty() { "." } else { clean(worktree) }]);
        let opts = readonly_git_options(None);
        let out = self
            .shared
            .git
            .run_with(&cwd, &["--no-optional-locks".to_owned(), "rev-parse".to_owned(), "--show-toplevel".to_owned()], Vec::new(), &opts)
            .await
            .ok()?;
        if out.code != 0 {
            return None;
        }
        let top = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        (!top.is_empty()).then(|| RepositoryRoot::resolved(nodepath::resolve_host(&[&top])))
    }

    /// `root`'s shadow repository under its capture lock, while the repository is still there.
    async fn live_root(&self, root: Option<&RepositoryRoot>) -> Option<(Arc<Root>, ChainGuard)> {
        let root = self.state_for_root(root?.as_str());
        let guard = root.lock().await;
        if root.st().forgotten || !root.exists(&root.git_dir.join("config")).await {
            return None;
        }
        Some((root, guard))
    }

    pub(super) fn state_for_root(&self, root: &str) -> Arc<Root> {
        let key = shadow_key(root);
        let dir_key = shadow_dir_name(&key);
        let git_dir = self.shared.store.join(&dir_key);
        let mut states = self.shared.states.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(state) = states.get(&key)
            && state.git_dir == git_dir
        {
            return state.clone();
        }
        let state = Arc::new(Root {
            root: root.to_owned(),
            // Matched beside `root`'s own spelling: a watcher on a canonical root reports this one.
            canonical_key: shadow_key(&canonical_path(root)),
            dir_key,
            git_dir,
            state: Mutex::new(RootState::default()),
            gc: Mutex::new(None),
            repos: self.shared.clone(),
        });
        states.insert(key, state.clone());
        state
    }

    fn candidate_dir_entries(&self, root: &str) -> (HashSet<String>, Vec<(String, PathBuf)>) {
        let text = clean(root);
        if text.is_empty() {
            return (HashSet::new(), Vec::new());
        }
        let keys: HashSet<String> = [shadow_key(&nodepath::resolve_host(&[text])), shadow_key(&canonical_path(text))].into_iter().collect();
        let mut targets: Vec<(String, PathBuf)> = Vec::new();
        for key in &keys {
            let dir_key = shadow_dir_name(key);
            let git_dir = self.shared.store.join(&dir_key);
            if !targets.iter().any(|(existing, _)| existing == &dir_key) {
                targets.push((dir_key, git_dir));
            }
        }
        {
            let states = self.shared.states.lock().unwrap_or_else(|e| e.into_inner());
            for (key, state) in states.iter() {
                if !keys.contains(key) && !keys.contains(&shadow_key(&state.root)) && !keys.contains(&state.canonical_key) {
                    continue;
                }
                if !targets.iter().any(|(existing, _)| existing == &state.dir_key) {
                    targets.push((state.dir_key.clone(), state.git_dir.clone()));
                }
            }
        }
        targets.sort_by(|a, b| a.0.cmp(&b.0));
        (keys, targets)
    }

    /// `noteTurnWorktreeChange(paths)`: a path dirties the roots it lies under and the roots it
    /// contains; `None` dirties every root.
    pub fn note_change(&self, paths: Option<&[String]>) {
        let states: Vec<Arc<Root>> = self.shared.states.lock().unwrap_or_else(|e| e.into_inner()).values().cloned().collect();
        if states.is_empty() {
            return;
        }
        let list: Vec<&String> = paths.unwrap_or(&[]).iter().filter(|v| !clean(v).is_empty()).collect();
        if list.is_empty() {
            for state in &states {
                state.state.lock().unwrap_or_else(|e| e.into_inner()).change_stamp += 1;
            }
            self.shared.note_review_changed();
            return;
        }
        let stamped = roots_touched_by(&states, &list);
        let any = !stamped.is_empty();
        for index in stamped {
            states[index].state.lock().unwrap_or_else(|e| e.into_inner()).change_stamp += 1;
        }
        if any {
            self.shared.note_review_changed();
        }
    }

    fn matching_states(&self, dir_keys: &HashSet<String>) -> Vec<(String, Arc<Root>)> {
        self.shared
            .states
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|(_, state)| dir_keys.contains(&state.dir_key))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    async fn retire_matching_states_locked(&self, dir_keys: &HashSet<String>) {
        for (key, state) in self.matching_states(dir_keys) {
            let gc = {
                let mut gc_slot = state.gc.lock().unwrap_or_else(|e| e.into_inner());
                state.state.lock().unwrap_or_else(|e| e.into_inner()).forgotten = true;
                gc_slot.take()
            };
            {
                let mut states = self.shared.states.lock().unwrap_or_else(|e| e.into_inner());
                if states.get(&key).is_some_and(|s| Arc::ptr_eq(s, &state)) {
                    states.shift_remove(&key);
                }
            }
            if let Some(gc) = gc {
                let running = {
                    let mut gate = gc.gate.lock().unwrap_or_else(|e| e.into_inner());
                    gate.cancelled = true;
                    gate.running
                };
                if running {
                    let _ = gc.task.await;
                } else {
                    gc.task.abort();
                    let _ = gc.task.await;
                }
            }
            self.shared.maintained.lock().unwrap_or_else(|e| e.into_inner()).remove(&state.git_dir);
        }
    }

    async fn measure_targets(&self, targets: &[(String, PathBuf)]) -> Result<(bool, u64), String> {
        let mut exists = false;
        let mut bytes: u64 = 0;
        for (_, git_dir) in targets {
            let (dir_exists, dir_bytes) = self.shared.disk.measure_shadow_tree(&self.shared.store, git_dir).await.map_err(|e| e.to_string())?;
            exists |= dir_exists;
            bytes = bytes.saturating_add(dir_bytes);
        }
        Ok((exists, bytes))
    }

    /// Read-only shadow storage measurement for `worktree`'s resolved Git checkout root.
    /// Never initializes storage or creates in-memory root state.
    pub(super) async fn usage_for_worktree(&self, worktree: &str) -> Result<ShadowUsage, String> {
        let Some(repo_root) = self.repository_root(worktree).await.map(RepositoryRoot::into_string) else {
            return Ok(ShadowUsage::default());
        };
        let (_, targets) = self.candidate_dir_entries(&repo_root);
        let busy = targets.iter().any(|(dir_key, _)| self.shared.dir_locks.is_busy(dir_key));
        let (exists, bytes) = self.measure_targets(&targets).await?;
        Ok(ShadowUsage { repository_root: Some(repo_root), exists, bytes, busy })
    }

    /// Serializes behind every pending shadow operation on `repo_root`, re-checks `is_busy()`
    /// and aggregate logical bytes against `expected_bytes` while holding the per-directory locks,
    /// retires matched states and GC, and removes only confined shadow directories under
    /// `<data>/turn-worktree-snapshots-v1`.
    pub(super) async fn clear_root_if_idle(
        &self,
        repo_root: &str,
        expected_bytes: u64,
        is_busy: &(dyn Fn() -> bool + Send + Sync),
    ) -> Result<ShadowClearOutcome, ShadowClearError> {
        let (_, targets) = self.candidate_dir_entries(repo_root);
        if targets.is_empty() {
            return Ok(ShadowClearOutcome::default());
        }
        let mut guards = Vec::with_capacity(targets.len());
        for (dir_key, _) in &targets {
            guards.push(self.shared.dir_locks.acquire(dir_key).await);
        }
        let dir_keys: HashSet<String> = targets.iter().map(|(k, _)| k.clone()).collect();
        if is_busy() || self.matching_states(&dir_keys).iter().any(|(_, state)| state.gc_running()) {
            return Err(ShadowClearError::Busy);
        }

        let mut present_dirs: Vec<&PathBuf> = Vec::new();
        for (_, git_dir) in &targets {
            if self.shared.disk.lstat(git_dir).await.map_err(|e| ShadowClearError::Failed(e.to_string()))?.is_some() {
                present_dirs.push(git_dir);
            }
        }
        if present_dirs.is_empty() {
            self.retire_matching_states_locked(&dir_keys).await;
            drop(guards);
            return Ok(ShadowClearOutcome::default());
        }

        let mut actual_bytes: u64 = 0;
        for git_dir in &present_dirs {
            let (dir_exists, dir_bytes) =
                self.shared.disk.measure_shadow_tree(&self.shared.store, git_dir).await.map_err(|e| ShadowClearError::Failed(e.to_string()))?;
            if !dir_exists {
                return Err(ShadowClearError::Failed(format!("shadow target is not a valid directory: {}", git_dir.display())));
            }
            actual_bytes = actual_bytes.saturating_add(dir_bytes);
        }
        if actual_bytes != expected_bytes {
            return Err(ShadowClearError::Stale { expected_bytes, actual_bytes });
        }

        self.retire_matching_states_locked(&dir_keys).await;

        let mut freed_bytes: u64 = 0;
        for git_dir in present_dirs {
            let (freed, first_err) =
                self.shared.disk.remove_shadow_tree(&self.shared.store, git_dir).await.map_err(|e| ShadowClearError::Failed(e.to_string()))?;
            freed_bytes = freed_bytes.saturating_add(freed);
            if let Some(err) = first_err {
                return Err(ShadowClearError::Failed(err.to_string()));
            }
            let still_present = self.shared.disk.lstat(git_dir).await.map_err(|e| ShadowClearError::Failed(e.to_string()))?.is_some();
            if still_present {
                return Err(ShadowClearError::Failed(format!("shadow directory remained after removal: {}", git_dir.display())));
            }
        }
        drop(guards);
        Ok(ShadowClearOutcome { cleared: true, freed_bytes, remaining_bytes: 0 })
    }

    /// Lists confined shadow repositories where `session_id` has durable ownership in
    /// `mixdog-shadow-ownership.json` (the sole positive owner proof). Never initializes storage
    /// or scans through symlinks/junctions; fails closed on corrupt ownership metadata or an
    /// invalid store root.
    pub(super) async fn list_session_shadow_targets(&self, session_id: &str) -> Result<Vec<ShadowSessionTarget>, String> {
        let sid_key = shadow_session_key(session_id);
        let dirs = self.shared.disk.list_shadow_dirs(&self.shared.store).await.map_err(|e| e.to_string())?;
        let mut targets = Vec::new();
        for dir_key in dirs {
            let git_dir = self.shared.store.join(&dir_key);
            match load_ownership_manifest(&self.shared.disk, &git_dir).await {
                OwnershipLoad::Valid(manifest) => {
                    if manifest.sessions.contains_key(&sid_key) {
                        targets.push(ShadowSessionTarget { dir_key, repo_root: manifest.root });
                    }
                }
                OwnershipLoad::Missing => {}
                OwnershipLoad::Invalid(err) => {
                    return Err(format!("shadow ownership metadata unreadable for {dir_key}: {err}"));
                }
            }
        }
        Ok(targets)
    }

    /// Releases `session_id`'s durable ownership inside `target` under its directory lock. Removes
    /// `target` via confined `remove_shadow_tree_deferring` (keeping the ownership manifest until
    /// every other entry is unlinked so retries retain positive proof) only when strictly tracked
    /// from creation with zero remaining owners, no unexpected Git refs, and zero live surviving
    /// metadata references (loaded lazily via `load_surviving` only for that candidate). Never
    /// deletes Git refs, never force-prunes, and never expires reflogs; when shared, legacy, or
    /// holding unexpected refs, releases only `session_id`'s ownership entry, clears the cached
    /// shadow `index`, and leaves space reclamation to existing conservative
    /// `git gc --auto --prune=7.days.ago` maintenance.
    pub(super) async fn purge_session_shadow_target(
        &self,
        session_id: &str,
        target: &ShadowSessionTarget,
        is_busy: &(dyn Fn() -> bool + Send + Sync),
        load_surviving: &(dyn Fn() -> SurvivingRefsFuture + Send + Sync),
    ) -> Result<(), ShadowClearError> {
        if !is_valid_shadow_dir_key(&target.dir_key) {
            return Err(ShadowClearError::Failed(format!("invalid shadow target name: {}", target.dir_key)));
        }
        let sid_key = shadow_session_key(session_id);
        let git_dir = self.shared.store.join(&target.dir_key);
        let guard = self.shared.dir_locks.acquire(&target.dir_key).await;
        let dir_keys: HashSet<String> = [target.dir_key.clone()].into_iter().collect();
        if is_busy() || self.matching_states(&dir_keys).iter().any(|(_, state)| state.gc_running()) {
            return Err(ShadowClearError::Busy);
        }

        let present = self.shared.disk.lstat(&git_dir).await.map_err(|e| ShadowClearError::Failed(e.to_string()))?;
        let Some(present) = present else {
            self.retire_matching_states_locked(&dir_keys).await;
            drop(guard);
            return Ok(());
        };
        if present.is_symlink || !self.shared.disk.is_dir(&git_dir).await {
            return Err(ShadowClearError::Failed(format!("shadow target is not a valid directory: {}", git_dir.display())));
        }
        let (confined_exists, _) =
            self.shared.disk.measure_shadow_tree(&self.shared.store, &git_dir).await.map_err(|e| ShadowClearError::Failed(e.to_string()))?;
        if !confined_exists {
            return Err(ShadowClearError::Failed(format!("shadow target is not confined: {}", git_dir.display())));
        }

        let mut manifest = match load_ownership_manifest(&self.shared.disk, &git_dir).await {
            OwnershipLoad::Valid(manifest) => manifest,
            OwnershipLoad::Missing => {
                drop(guard);
                return Ok(());
            }
            OwnershipLoad::Invalid(err) => {
                return Err(ShadowClearError::Failed(format!("shadow ownership metadata unreadable: {err}")));
            }
        };
        if !manifest.sessions.contains_key(&sid_key) {
            drop(guard);
            return Ok(());
        }

        let strictly_tracked = manifest.is_strictly_tracked();
        let other_sessions = manifest.sessions.keys().any(|k| k != &sid_key);
        let unexpected_refs =
            if strictly_tracked && !other_sessions { has_any_ref_entry(&self.shared.disk, &git_dir).await.map_err(ShadowClearError::Failed)? } else { false };

        // Defense in depth before removing an apparently unowned tracked directory: scan surviving
        // durable store metadata only here (never for shared/legacy/ref-holding targets) while the
        // directory lock is held, and verify no surviving record resolves to a live object. Once a
        // strictly tracked manifest has persisted `removing = true`, deletion was already certified
        // while the repo was intact; if an interrupted purge already removed `config`, `HEAD`, or
        // `objects`, do not treat stale same-root records as live (still re-verify if a full Git
        // repo layout exists, e.g. re-initialized by an older binary).
        let mut surviving_live = false;
        if strictly_tracked && !other_sessions && !unexpected_refs {
            let has_config = self
                .shared
                .disk
                .lstat(&git_dir.join("config"))
                .await
                .map_err(|e| ShadowClearError::Failed(e.to_string()))?
                .is_some_and(|st| st.is_file && !st.is_symlink);
            let certified_partial = manifest.removing
                && (!has_config
                    || !self
                        .shared
                        .disk
                        .lstat(&git_dir.join("HEAD"))
                        .await
                        .map_err(|e| ShadowClearError::Failed(e.to_string()))?
                        .is_some_and(|st| st.is_file && !st.is_symlink)
                    || !self
                        .shared
                        .disk
                        .lstat(&git_dir.join("objects"))
                        .await
                        .map_err(|e| ShadowClearError::Failed(e.to_string()))?
                        .is_some_and(|st| !st.is_symlink)
                    || !self.shared.disk.is_dir(&git_dir.join("objects")).await);
            if !certified_partial {
                let Some(surviving) = load_surviving().await else {
                    return Err(ShadowClearError::Busy);
                };
                if has_config && !surviving.referenced_oids.is_empty() {
                    let mut oids_to_check: Vec<String> = Vec::new();
                    for oid in &surviving.referenced_oids {
                        let norm = oid.to_ascii_lowercase();
                        if !is_valid_git_oid(&norm) {
                            surviving_live = true;
                            break;
                        }
                        oids_to_check.push(norm);
                    }
                    if !surviving_live && !oids_to_check.is_empty() {
                        let mut stdin = Vec::new();
                        for oid in &oids_to_check {
                            stdin.extend_from_slice(oid.as_bytes());
                            stdin.push(b'\n');
                        }
                        let out = run_bare_shadow_git(&self.shared.git, &git_dir, &["cat-file", "--batch-check=%(objecttype)"], stdin, COMMAND_TIMEOUT)
                            .await
                            .map_err(ShadowClearError::Failed)?;
                        let output = String::from_utf8_lossy(&out.stdout);
                        let mut lines = output.lines();
                        for oid in &oids_to_check {
                            let Some(line) = lines.next() else { return Err(ShadowClearError::Busy) };
                            if line.strip_suffix(" missing") != Some(oid.as_str()) {
                                surviving_live = true;
                                break;
                            }
                        }
                        if !surviving_live && lines.next().is_some() {
                            return Err(ShadowClearError::Busy);
                        }
                    }
                } else if !has_config && surviving.any_surviving_root_reference {
                    surviving_live = true;
                }
            }
        }

        if strictly_tracked && !other_sessions && !unexpected_refs && !surviving_live {
            if !manifest.removing {
                manifest.removing = true;
                save_ownership_manifest(&self.shared.disk, &git_dir, &manifest).await.map_err(ShadowClearError::Failed)?;
            }
            self.retire_matching_states_locked(&dir_keys).await;
            let (_, first_err) = self
                .shared
                .disk
                .remove_shadow_tree_deferring(&self.shared.store, &git_dir, SHADOW_OWNERSHIP_FILE)
                .await
                .map_err(|e| ShadowClearError::Failed(e.to_string()))?;
            let still_present = self.shared.disk.lstat(&git_dir).await.map_err(|e| ShadowClearError::Failed(e.to_string()))?.is_some();
            if first_err.is_some() || still_present {
                // If the deferred manifest was unlinked just before `rmdir` failed on an empty
                // root directory, restore it so retries remove the directory without ever
                // reclaiming a non-empty or recreated directory.
                if still_present
                    && matches!(load_ownership_manifest(&self.shared.disk, &git_dir).await, OwnershipLoad::Missing)
                    && is_empty_confined_dir(&self.shared.disk, &self.shared.store, &git_dir).await
                {
                    let _ = save_ownership_manifest(&self.shared.disk, &git_dir, &manifest).await;
                }
                if let Some(err) = first_err {
                    return Err(ShadowClearError::Failed(err.to_string()));
                }
                return Err(ShadowClearError::Failed(format!("shadow directory remained after removal: {}", git_dir.display())));
            }
        } else {
            // Shared, legacy/unverified, or ref-holding shadow store: never delete the directory,
            // never delete Git refs, and never force-prune or expire reflogs. Drop the cached
            // shadow index so stale untracked blobs are not pinned indefinitely and let normal
            // conservative maintenance reclaim space later.
            self.shared.disk.remove(&git_dir.join("index")).await.map_err(|e| ShadowClearError::Failed(e.to_string()))?;
            for (_, state) in self.matching_states(&dir_keys) {
                let mut st = state.st();
                st.initialized = false;
                st.last_capture = None;
            }
            manifest.sessions.remove(&sid_key);
            if surviving_live || unexpected_refs {
                manifest.legacy_tainted = true;
            }
            manifest.removing = false;
            save_ownership_manifest(&self.shared.disk, &git_dir, &manifest).await.map_err(ShadowClearError::Failed)?;
            for (_, state) in self.matching_states(&dir_keys) {
                state.schedule_gc();
            }
        }

        drop(guard);
        Ok(())
    }

    /// `forgetTurnWorktreeRoot(root)`: serialize behind the root's pending capture work, remove its
    /// shadow repository and state, and refuse any write a snapshot still holding the old state
    /// attempts afterwards. Returns the removed and the kept (undeletable) shadow paths.
    pub async fn forget_root(&self, root: &str) -> (Vec<PathBuf>, Vec<PathBuf>) {
        let (mut removed, mut kept) = (Vec::new(), Vec::new());
        let (_, targets) = self.candidate_dir_entries(root);
        if targets.is_empty() {
            return (removed, kept);
        }
        let mut guards = Vec::with_capacity(targets.len());
        for (dir_key, _) in &targets {
            guards.push(self.shared.dir_locks.acquire(dir_key).await);
        }
        let dir_keys: HashSet<String> = targets.iter().map(|(k, _)| k.clone()).collect();
        self.retire_matching_states_locked(&dir_keys).await;
        for (_, git_dir) in targets {
            if self.shared.disk.lstat(&git_dir).await.ok().flatten().is_none() {
                continue;
            }
            let _ = self.shared.disk.remove_shadow_tree(&self.shared.store, &git_dir).await;
            if self.shared.disk.lstat(&git_dir).await.ok().flatten().is_some() {
                kept.push(git_dir);
            } else {
                removed.push(git_dir);
            }
        }
        drop(guards);
        (removed, kept)
    }

    /// Compare `baseline_tree` and `current_tree` in `root`'s shadow repository via
    /// `diff-tree -r --no-renames -z`, preserving exact untrimmed native paths. Strictly read-only.
    pub(super) async fn diff_trees_raw(
        &self,
        root: Option<&RepositoryRoot>,
        baseline_tree: &str,
        current_tree: &str,
    ) -> Option<Vec<super::ports::ShadowDiffEntry>> {
        if clean(baseline_tree).is_empty() || clean(current_tree).is_empty() || baseline_tree == current_tree {
            return Some(Vec::new());
        }
        let (root, _guard) = self.live_root(root).await?;
        let opts = readonly_git_options(None);
        let mut args = vec!["--no-optional-locks".to_owned()];
        args.extend(root.shadow_args(&["diff-tree", "-r", "--no-renames", "-z", baseline_tree, current_tree], None).ok()?);
        let out = root.run_args(args, Vec::new(), &opts, true).await.ok()?;
        if out.code != 0 {
            return None;
        }
        let mut fields = out.stdout.split(|b| *b == 0);
        let mut entries = Vec::new();
        while let Some(meta) = fields.next() {
            if meta.is_empty() {
                continue;
            }
            let Some(path_bytes) = fields.next() else {
                break;
            };
            if path_bytes.is_empty() {
                continue;
            }
            let meta_str = String::from_utf8_lossy(meta);
            let meta_str = meta_str.strip_prefix(':').unwrap_or(&meta_str);
            let parts: Vec<&str> = meta_str.split_whitespace().collect();
            if parts.len() < 5 {
                continue;
            }
            let norm_mode = |m: &str| (m != "000000").then(|| m.to_owned());
            let norm_oid = |o: &str| (!o.chars().all(|c| c == '0')).then(|| o.to_owned());
            let rel_path = std::str::from_utf8(path_bytes).ok().map(str::to_owned);
            entries.push(super::ports::ShadowDiffEntry {
                raw_path: path_bytes.to_vec(),
                rel_path,
                status: parts[4].chars().next().map(|c| c.to_string()).unwrap_or_else(|| "M".to_owned()),
                old_mode: norm_mode(parts[0]),
                new_mode: norm_mode(parts[1]),
                old_oid: norm_oid(parts[2]),
                new_oid: norm_oid(parts[3]),
            });
        }
        Some(entries)
    }

    /// Every UTF-8 file path of `tree` in `root`'s shadow repository (`ls-tree -r -z --name-only`).
    /// Strictly read-only, optional locks off.
    pub(super) async fn tree_paths(&self, root: Option<&RepositoryRoot>, tree: &str) -> Option<Vec<String>> {
        if clean(tree).is_empty() {
            return None;
        }
        let (root, _guard) = self.live_root(root).await?;
        let opts = readonly_git_options(None);
        let mut args = vec!["--no-optional-locks".to_owned()];
        args.extend(root.shadow_args(&["ls-tree", "-r", "-z", "--name-only", tree], None).ok()?);
        let out = root.run_args(args, Vec::new(), &opts, true).await.ok()?;
        (out.code == 0).then(|| nul_list_strict(&out.stdout).0)
    }

    /// Read a blob from `tree` in `root`'s shadow repository with checkout filters applied
    /// (`cat-file --filters <tree>:<rel_path>`). Strictly read-only, optional locks off.
    pub(super) async fn read_shadow_blob_filtered(&self, root: Option<&RepositoryRoot>, tree: &str, rel_path: &str, max_bytes: u64) -> Option<Vec<u8>> {
        self.read_shadow_blob(root, tree, rel_path, max_bytes, "--filters").await
    }

    /// Read raw blob bytes from `tree` in `root`'s shadow repository without checkout/smudge
    /// filters (`cat-file blob <tree>:<rel_path>`). Strictly read-only, optional locks off.
    pub(super) async fn read_shadow_blob_raw(&self, root: Option<&RepositoryRoot>, tree: &str, rel_path: &str, max_bytes: u64) -> Option<Vec<u8>> {
        self.read_shadow_blob(root, tree, rel_path, max_bytes, "blob").await
    }

    /// `cat-file <mode> <tree>:<rel_path>`, up to `max_bytes`.
    async fn read_shadow_blob(&self, root: Option<&RepositoryRoot>, tree: &str, rel_path: &str, max_bytes: u64, mode: &str) -> Option<Vec<u8>> {
        if clean(tree).is_empty() || rel_path.is_empty() {
            return None;
        }
        let (root, _guard) = self.live_root(root).await?;
        let opts = readonly_git_options(Some(max_bytes.saturating_add(1)));
        let spec = format!("{tree}:{rel_path}");
        let mut args = vec!["--no-optional-locks".to_owned()];
        args.extend(root.shadow_args(&["cat-file", mode, &spec], None).ok()?);
        let out = root.run_args(args, Vec::new(), &opts, true).await.ok()?;
        if out.code != 0 || out.stdout.len() as u64 > max_bytes {
            return None;
        }
        Some(out.stdout)
    }

    /// `ReviewWorktrees::unconverted_paths`: `check-attr` looks an attribute up in every place `cat-file --filters` does (the
    /// folders' `.gitattributes`, `info/attributes`, the user's and the system's file), macros included.
    pub(super) async fn unconverted_paths(&self, root: Option<&RepositoryRoot>, paths: &[String]) -> HashSet<String> {
        let Some((root, _guard)) = self.live_root(root).await else {
            return HashSet::new();
        };
        if !root.autocrlf_pinned_off() {
            return HashSet::new();
        }
        let mut command = vec!["check-attr", "-z", "--stdin"];
        command.extend(CONVERSION_ATTRIBUTES);
        let Ok(args) = root.shadow_args(&command, None) else {
            return HashSet::new();
        };
        // `cat-file` reads no attributes from the index; `check-attr` would, so it gets an index that does not exist.
        let opts = GitOptions { index_file: Some(root.git_dir.join("index.none")), ..readonly_git_options(None) };
        let Ok(out) = root.run_args(args, paths.join("\0").into_bytes(), &opts, true).await else {
            return HashSet::new();
        };
        if out.code != 0 {
            return HashSet::new();
        }
        unspecified_paths(&out.stdout)
    }

    /// List dirty tracked and untracked non-ignored paths in `root` at turn start, strictly
    /// read-only against the user's repository (`--no-optional-locks`, `GIT_OPTIONAL_LOCKS=0`).
    pub(super) async fn dirty_and_untracked_paths(&self, root: Option<&RepositoryRoot>) -> Option<super::ports::StartDirtyScan> {
        let root = self.state_for_root(root?.as_str());
        let opts = readonly_git_options(None);
        let status_args: Vec<String> =
            ["--no-optional-locks", "-c", "core.quotepath=false", "status", "--porcelain=v1", "-z", "--untracked-files=all", "--no-renames"]
                .into_iter()
                .map(str::to_owned)
                .collect();
        let tracked_args: Vec<String> =
            ["--no-optional-locks", "-c", "core.quotepath=false", "ls-files", "--cached", "-z"].into_iter().map(str::to_owned).collect();
        let (status_out, tracked_out) =
            tokio::join!(root.run_args(status_args, Vec::new(), &opts, true), root.run_args(tracked_args, Vec::new(), &opts, true),);
        let status_out = status_out.ok()?;
        if status_out.code != 0 {
            return None;
        }
        let mut dirty_or_untracked = Vec::new();
        let mut seen = HashSet::new();
        let mut iter = status_out.stdout.split(|b| *b == 0);
        while let Some(entry) = iter.next() {
            if entry.len() <= 3 {
                continue;
            }
            let x = entry[0];
            let y = entry[1];
            let is_rename = matches!(x, b'R' | b'C') || matches!(y, b'R' | b'C');
            if is_rename {
                iter.next();
            }
            // Ignored or deleted on disk (`D`) has nothing to copy from the working tree.
            if (x == b'!' && y == b'!') || y == b'D' || (x == b'D' && y == b' ') {
                continue;
            }
            let raw_path = &entry[3..];
            if raw_path.is_empty() || raw_path.ends_with(b"/") {
                continue;
            }
            if seen.insert(raw_path.to_vec()) {
                let utf8 = std::str::from_utf8(raw_path).ok().map(str::to_owned);
                dirty_or_untracked.push((raw_path.to_vec(), utf8));
            }
        }
        let tracked_keys = match tracked_out {
            Ok(out) if out.code == 0 => nul_list(&out.stdout).into_iter().map(|p| shadow_key(&p)).collect(),
            _ => root.source_tracked(),
        };
        Some(super::ports::StartDirtyScan { dirty_or_untracked, tracked_keys })
    }

    /// Evaluate whether `paths` were ignored by all `.gitignore` files (root and nested
    /// `sub/.gitignore`) present in `tree`, plus the source repository's `info/exclude`, using a
    /// temporary scratch workspace under `tmp_base`. Strictly read-only on the user's `.git`.
    /// Returns `None` on failure (fail-closed).
    pub(super) async fn check_paths_ignored_in_tree(
        &self,
        root: Option<&RepositoryRoot>,
        tree: &str,
        tmp_base: &Path,
        paths: &[String],
        _max_file_bytes: u64,
        _max_out_bytes: u64,
    ) -> Option<HashSet<String>> {
        if paths.is_empty() {
            return Some(HashSet::new());
        }
        if clean(tree).is_empty() {
            return None;
        }
        let (root, _guard) = self.live_root(root).await?;

        // List every `.gitignore` blob (root or nested) in `tree`.
        let opts = readonly_git_options(None);
        let mut ls_args = vec!["--no-optional-locks".to_owned()];
        ls_args.extend(root.shadow_args(&["ls-tree", "-r", "-z", tree], None).ok()?);
        let ls_out = root.run_args(ls_args, Vec::new(), &opts, true).await.ok()?;
        if ls_out.code != 0 {
            return None;
        }
        let gitignore_entries = gitignore_blobs_in_tree_listing(&ls_out.stdout);

        let seq = self.shared.temp_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let scratch = tmp_base.join(format!("check-ignore-{}-{seq}", std::process::id()));
        let scratch_git = scratch.join(".git");
        let scratch_wt = scratch.join("wt");
        let exclude_src = root.source_git_paths().await.ok().and_then(|p| p.exclude);

        // Read every `.gitignore` blob from the shadow object store (no arbitrary size cap).
        let mut gitignore_files: Vec<(String, Vec<u8>)> = Vec::with_capacity(gitignore_entries.len());
        for (rel, oid) in gitignore_entries {
            let mut cat_args = vec!["--no-optional-locks".to_owned()];
            cat_args.extend(root.shadow_args(&["cat-file", "blob", &oid], None).ok()?);
            let out = root.run_args(cat_args, Vec::new(), &opts, true).await.ok()?;
            if out.code != 0 {
                return None;
            }
            gitignore_files.push((rel, out.stdout));
        }

        // Materialize minimal `.git` + `.gitignore` tree in scratch dir.
        let scratch_create = scratch.clone();
        let scratch_git_create = scratch_git.clone();
        let scratch_wt_create = scratch_wt.clone();
        let exclude_src_move = exclude_src.clone();
        let prep_ok: Arc<AtomicBool> = Arc::new(AtomicBool::new(false));
        let prep_flag = Arc::clone(&prep_ok);
        let _ = self
            .shared
            .disk
            .blocking(
                None,
                Box::new(move |_| {
                    let res = (|| -> std::io::Result<()> {
                        std::fs::create_dir_all(scratch_git_create.join("info"))?;
                        std::fs::create_dir_all(scratch_git_create.join("objects"))?;
                        std::fs::create_dir_all(scratch_git_create.join("refs"))?;
                        std::fs::write(scratch_git_create.join("HEAD"), b"ref: refs/heads/main\n")?;
                        std::fs::write(
                            scratch_git_create.join("config"),
                            b"[core]\n\trepositoryformatversion = 0\n\tfilemode = false\n\tbare = false\n\tlongpaths = true\n",
                        )?;
                        if let Some(ref src) = exclude_src_move
                            && let Ok(bytes) = std::fs::read(src)
                        {
                            let _ = std::fs::write(scratch_git_create.join("info").join("exclude"), bytes);
                        }
                        std::fs::create_dir_all(&scratch_wt_create)?;
                        for (rel, bytes) in gitignore_files {
                            if super::recovery_fs::validate_native_rel_path(&rel).is_err() {
                                continue;
                            }
                            let dst = scratch_wt_create.join(&rel);
                            if let Some(parent) = dst.parent() {
                                std::fs::create_dir_all(parent)?;
                            }
                            std::fs::write(&dst, bytes)?;
                        }
                        Ok(())
                    })();
                    if res.is_ok() {
                        prep_flag.store(true, Ordering::SeqCst);
                    } else {
                        let _ = std::fs::remove_dir_all(&scratch_create);
                    }
                }),
            )
            .await;

        if !prep_ok.load(Ordering::SeqCst) {
            return None;
        }

        let mut input = Vec::new();
        for p in paths {
            input.extend_from_slice(p.as_bytes());
            input.push(0);
        }
        let args = vec![
            "--no-optional-locks".to_owned(),
            "--git-dir".to_owned(),
            scratch_git.to_string_lossy().into_owned(),
            "--work-tree".to_owned(),
            scratch_wt.to_string_lossy().into_owned(),
            "check-ignore".to_owned(),
            "--no-index".to_owned(),
            "-z".to_owned(),
            "--stdin".to_owned(),
        ];
        let run_res = self.shared.git.run_with(&scratch_wt.to_string_lossy(), &args, input, &opts).await;

        let scratch_rm = scratch.clone();
        let _ = self
            .shared
            .disk
            .blocking(
                None,
                Box::new(move |_| {
                    let _ = std::fs::remove_dir_all(&scratch_rm);
                }),
            )
            .await;

        let out = run_res.ok()?;
        if out.code != 0 && out.code != 1 {
            return None;
        }
        let matched = out
            .stdout
            .split(|b| *b == 0)
            .filter(|s| !s.is_empty())
            .filter_map(|s| std::str::from_utf8(s).ok())
            .map(|p| if cfg!(windows) { p.to_lowercase() } else { p.to_owned() })
            .collect();
        Some(matched)
    }
}

/// Indexes of the roots a path lies under or contains.
fn roots_touched_by(states: &[Arc<Root>], paths: &[&String]) -> HashSet<usize> {
    let roots: Vec<(usize, String)> = states
        .iter()
        .enumerate()
        .flat_map(|(i, s)| {
            let mut keys = vec![shadow_key(&s.root)];
            if s.canonical_key != keys[0] {
                keys.push(s.canonical_key.clone());
            }
            keys.into_iter().map(move |k| (i, k))
        })
        .collect();
    let mut stamped: HashSet<usize> = HashSet::new();
    let mut seen: HashSet<String> = HashSet::new();
    for value in paths {
        if stamped.len() == states.len() {
            break;
        }
        let spelled = shadow_key(&nodepath::resolve_host(&[value.as_str()]));
        if !seen.insert(spelled) {
            continue;
        }
        let key = shadow_key(&canonical_path(value));
        let dir = if key.ends_with('/') { key.clone() } else { format!("{key}/") };
        for (index, root) in &roots {
            if key == *root || key.starts_with(&format!("{root}/")) || root.starts_with(&dir) {
                stamped.insert(*index);
            }
        }
    }
    stamped
}

/// The `--raw --numstat --patch -z` output of one `git diff`; `None` when it does not parse.
fn parse_combined_diff(text: &str) -> Option<Combined> {
    if text.is_empty() {
        return Some(Combined::default());
    }
    let mut name_status: Vec<String> = Vec::new();
    let mut cursor = 0usize;
    let token = |cursor: &mut usize| -> Option<String> {
        let end = text[*cursor..].find('\0')? + *cursor;
        let value = text[*cursor..end].to_owned();
        *cursor = end + 1;
        Some(value)
    };
    while text[cursor..].starts_with(':') {
        let header = token(&mut cursor)?;
        let status = header.rsplit(' ').next().unwrap_or("").to_owned();
        if status.is_empty() {
            return None;
        }
        let mut paths = vec![token(&mut cursor)];
        if status.starts_with('R') || status.starts_with('C') {
            paths.push(token(&mut cursor));
        }
        if paths.iter().any(|p| p.as_deref().is_none_or(str::is_empty)) {
            return None;
        }
        name_status.push(status);
        name_status.extend(paths.into_iter().flatten());
    }
    let numstat_end = if text[cursor..].starts_with('\0') { cursor } else { cursor + text[cursor..].find("\0\0")? + 1 };
    Some(Combined {
        statuses: parse_name_status(&format!("{}\0", name_status.join("\0"))),
        stats: parse_numstat(&text[cursor..numstat_end]),
        sections: sections_by_path(&text[numstat_end + 1..]),
    })
}

impl Root {
    fn disk(&self) -> &Arc<dyn ReviewDisk> {
        &self.repos.disk
    }

    fn st(&self) -> std::sync::MutexGuard<'_, RootState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn bump_change(&self) {
        self.st().change_stamp += 1;
    }

    /// `noteTurnReviewChanged()`: a capture changed what a review shows.
    pub(super) fn note_review_changed(&self) {
        self.repos.note_review_changed();
    }

    pub(super) fn change_stamp(&self) -> u64 {
        self.st().change_stamp
    }

    pub(super) fn capture_sequence(&self) -> u64 {
        self.st().capture_seq
    }

    pub(super) async fn lock(&self) -> ChainGuard {
        self.repos.dir_locks.acquire(&self.dir_key).await
    }

    pub(super) async fn disk_exists(&self, path: &str) -> bool {
        self.disk().stat(Path::new(path)).await.ok().flatten().is_some()
    }

    pub(super) async fn shadow_run(&self, args: &[&str], input: Vec<u8>) -> R<GitRun> {
        self.shadow(args, input).await
    }

    pub(super) async fn plain_run(&self, args: &[&str], input: Vec<u8>, allow_failure: bool) -> R<GitRun> {
        let mut full = Vec::with_capacity(args.len() + 1);
        full.push("--no-optional-locks".to_owned());
        full.extend(args.iter().map(|a| (*a).to_owned()));
        let opts = readonly_git_options(None);
        self.run_args(full, input, &opts, allow_failure).await
    }

    pub(super) fn source_tracked(&self) -> HashSet<String> {
        self.st().source_tracked.clone()
    }

    pub(super) fn last_excluded(&self) -> std::collections::HashMap<String, super::ports::ExcludedPathEntry> {
        self.st().last_excluded.clone()
    }

    pub(super) fn last_non_utf8(&self) -> Vec<Vec<u8>> {
        self.st().last_non_utf8.clone()
    }

    pub(super) fn last_stat_dirty_tracked(&self) -> Vec<String> {
        self.st().last_stat_dirty_tracked.clone()
    }

    /// Whether the snapshot's shadow state was removed (`forget_root`): what ends a capture as interrupted.
    pub(super) fn removed(&self) -> bool {
        self.st().forgotten
    }

    /// `assertStateLive`.
    fn assert_live(&self) -> R<()> {
        if self.removed() {
            return Err(format!("turn worktree snapshot for {} was removed ({REMOVED_CODE})", self.root));
        }
        Ok(())
    }

    /// `shadowArgs`.
    fn shadow_args(&self, args: &[&str], work_tree: Option<&str>) -> R<Vec<String>> {
        self.assert_live()?;
        let mut out = self.st().line_ending_args.clone();
        out.extend(["-c", "core.safecrlf=false", "-c", "core.quotepath=false", "--git-dir"].map(str::to_owned));
        out.push(self.git_dir.to_string_lossy().into_owned());
        out.push("--work-tree".into());
        out.push(work_tree.unwrap_or(&self.root).to_owned());
        out.extend(args.iter().map(|a| (*a).to_owned()));
        Ok(out)
    }

    /// `runGit`: a non-zero exit is an error unless `allow_failure`.
    async fn run_args(&self, args: Vec<String>, input: Vec<u8>, options: &GitOptions, allow_failure: bool) -> R<GitRun> {
        let out = self.repos.git.run_with(&self.root, &args, input, options).await?;
        if out.code != 0 && !allow_failure {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let detail = clean(&stderr);
            return Err(format!("git {} failed ({}): {}", args.join(" "), out.code, if detail.is_empty() { "no diagnostic" } else { detail }));
        }
        Ok(out)
    }

    async fn shadow(&self, args: &[&str], input: Vec<u8>) -> R<GitRun> {
        self.run_args(self.shadow_args(args, None)?, input, &GitOptions::default(), false).await
    }

    async fn plain_git(&self, args: &[&str], allow_failure: bool) -> R<GitRun> {
        if args.first().copied() == Some("init") {
            return self.run_args(args.iter().map(|a| (*a).to_owned()).collect(), Vec::new(), &GitOptions::default(), allow_failure).await;
        }
        self.plain_run(args, Vec::new(), allow_failure).await
    }

    async fn exists(&self, path: &Path) -> bool {
        self.disk().lstat(path).await.ok().flatten().is_some()
    }

    // ── state ──────────────────────────────────────────────────────────────

    /// `sourceGitPaths`: the source repository's info/exclude, index and common directory.
    async fn source_git_paths(&self) -> R<SourcePaths> {
        if let Some(paths) = self.st().source_paths.clone() {
            return Ok(paths);
        }
        let out =
            self.plain_git(&["rev-parse", "--path-format=absolute", "--git-path", "info/exclude", "--git-path", "index", "--git-common-dir"], true).await?;
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let lines: Vec<&str> = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).filter(|l| !l.is_empty()).collect();
        if out.code == 0 && lines.len() == 3 && lines.iter().all(|l| !clean(l).is_empty()) {
            let paths = SourcePaths {
                exclude: Some(nodepath::resolve_host(&[&self.root, clean(lines[0])])),
                index: Some(nodepath::resolve_host(&[&self.root, clean(lines[1])])),
                common_dir: Some(clean(lines[2]).to_owned()),
            };
            self.st().source_paths = Some(paths.clone());
            return Ok(paths);
        }
        let git_path = |suffix: &'static str| async move {
            let out = self.plain_git(&["rev-parse", "--path-format=absolute", "--git-path", suffix], true).await.ok()?;
            let value = clean(&String::from_utf8_lossy(&out.stdout)).to_owned();
            (out.code == 0 && !value.is_empty()).then(|| nodepath::resolve_host(&[&self.root, &value]))
        };
        let common = {
            let out = self.plain_git(&["rev-parse", "--path-format=absolute", "--git-common-dir"], true).await.ok();
            out.and_then(|o| {
                let value = clean(&String::from_utf8_lossy(&o.stdout)).to_owned();
                (o.code == 0 && !value.is_empty()).then_some(value)
            })
        };
        Ok(SourcePaths { exclude: git_path("info/exclude").await, index: git_path("index").await, common_dir: common })
    }

    /// `sourceLineEndingArgs`: the source repository's own line-ending conversion.
    async fn source_line_ending_args(&self) -> Vec<String> {
        let out = self.plain_git(&["config", "--get-regexp", "^core\\.(autocrlf|eol)$"], true).await;
        let mut values: IndexMap<String, String> = IndexMap::new();
        if let Ok(out) = out {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let line = line.trim();
                let lower = line.to_lowercase();
                for key in ["core.autocrlf", "core.eol"] {
                    if lower.starts_with(key) {
                        let rest = &line[key.len()..];
                        if rest.starts_with(char::is_whitespace)
                            && let Some(value) = rest.split_whitespace().next()
                        {
                            values.insert(key.to_owned(), value.to_owned());
                        }
                    }
                }
            }
        }
        values.into_iter().flat_map(|(key, value)| ["-c".to_owned(), format!("{key}={value}")]).collect()
    }

    /// Whether every shadow command runs with an explicit false `core.autocrlf` and no `core.eol`: line endings then change
    /// only where an attribute says so.
    fn autocrlf_pinned_off(&self) -> bool {
        let state = self.st();
        let [_, setting] = state.line_ending_args.as_slice() else { return false };
        setting.strip_prefix("core.autocrlf=").is_some_and(|value| ["false", "no", "off", "0"].iter().any(|off| value.eq_ignore_ascii_case(off)))
    }

    /// `syncSourceExclude`: the `mkdir` is awaited bare (its failure fails the initialisation, as it
    /// is one of `Promise.all`'s members); only the copy is `.catch(() => {})`.
    async fn sync_source_exclude(&self, source: Option<&str>) -> Result<(), String> {
        let Some(source) = source else { return Ok(()) };
        if !self.exists(Path::new(source)).await {
            return Ok(());
        }
        let target = self.git_dir.join("info").join("exclude");
        if let Some(dir) = target.parent() {
            self.disk().create_dir_all(dir).await.map_err(|e| e.to_string())?;
        }
        let _ = self.disk().copy_file(Path::new(source), &target).await;
        Ok(())
    }

    async fn sync_alternates(&self, common_dir: Option<&str>) {
        let Some(common) = common_dir else { return };
        let source_objects = PathBuf::from(nodepath::resolve_host(&[&self.root, common])).join("objects");
        if !self.exists(&source_objects).await {
            return;
        }
        let mut alternates = vec![source_objects.to_string_lossy().into_owned()];
        if let Ok(Some(bytes)) = self.disk().read(&source_objects.join("info").join("alternates")).await {
            for item in String::from_utf8_lossy(&bytes).lines().map(str::trim).filter(|l| !l.is_empty()) {
                if self.exists(Path::new(item)).await {
                    alternates.push(item.to_owned());
                }
            }
        }
        let mut seen = HashSet::new();
        alternates.retain(|a| seen.insert(a.clone()));
        let target = self.git_dir.join("objects").join("info").join("alternates");
        let _ = self.disk().write_atomic(&target, format!("{}\n", alternates.join("\n")).into_bytes()).await;
    }

    async fn source_index_identity(&self) -> R<String> {
        let path = {
            let cached = self.st().source_index_path.clone();
            match cached {
                Some(path) => Some(path),
                None => {
                    let path = self.source_git_paths().await?.index;
                    self.st().source_index_path = path.clone();
                    path
                }
            }
        };
        let Some(path) = path else { return Ok("missing".into()) };
        Ok(match self.disk().lstat(Path::new(&path)).await.ok().flatten() {
            Some(stat) => format!("{}:{}:{}", stat.size, stat.mtime_ms, stat.change_ms),
            None => "missing".into(),
        })
    }

    /// `refreshSourceTracked`.
    async fn refresh_source_tracked(&self, force: bool) -> R<()> {
        let identity = self.source_index_identity().await?;
        if !force && self.st().source_index_identity.as_deref() == Some(identity.as_str()) {
            return Ok(());
        }
        let out = self.plain_git(&["-c", "core.quotepath=false", "ls-files", "--cached", "-z"], true).await?;
        if out.code != 0 {
            return Ok(());
        }
        let mut state = self.st();
        state.source_tracked = nul_list(&out.stdout).iter().map(|p| shadow_key(p)).collect();
        state.source_index_identity = Some(identity);
        Ok(())
    }

    /// `ensureState`: the repository exists, borrows the source's objects and exclude list, and its
    /// index mirrors the source's.
    pub(super) async fn ensure_state(&self) -> R<()> {
        self.assert_live()?;
        let config = self.git_dir.join("config");
        let config_stat = self.disk().lstat(&config).await.map_err(|e| e.to_string())?;
        if let Some(st) = config_stat
            && (!st.is_file || st.is_symlink)
        {
            return Err("shadow repository config is not a regular file".into());
        }
        let has_config = config_stat.is_some();
        if self.st().initialized && has_config {
            return Ok(());
        }
        if let Some(parent) = self.git_dir.parent() {
            self.disk().create_dir_all(parent).await.map_err(|e| e.to_string())?;
        }
        let mut dir_stat = self.disk().lstat(&self.git_dir).await.map_err(|e| e.to_string())?;
        if let Some(st) = dir_stat
            && (st.is_symlink || !self.disk().is_dir(&self.git_dir).await)
        {
            return Err(format!("shadow repository path is not a directory: {}", self.git_dir.display()));
        }
        if dir_stat.is_some() && !has_config && self.exists(&self.git_dir.join(".git").join("config")).await {
            // The short-lived prototype layout (`git init <dir>` made <dir>/.git) is migrated.
            self.disk().remove_tree(&self.git_dir).await.map_err(|e| e.to_string())?;
            dir_stat = self.disk().lstat(&self.git_dir).await.map_err(|e| e.to_string())?;
        }
        let dir_existed = dir_stat.is_some();
        let existing_manifest = if dir_existed {
            match load_ownership_manifest(self.disk(), &self.git_dir).await {
                OwnershipLoad::Valid(manifest) => Some(manifest),
                OwnershipLoad::Missing => None,
                OwnershipLoad::Invalid(err) => return Err(format!("shadow ownership metadata unreadable: {err}")),
            }
        } else {
            None
        };
        let needs_init = !dir_existed || !has_config || existing_manifest.as_ref().is_some_and(|m| m.removing);
        if needs_init {
            self.plain_git(&["init", "--bare", &self.git_dir.to_string_lossy()], false).await?;
            // One atomic config write replaces nine serial `git config` processes.
            let text = [
                "[core]",
                "\trepositoryformatversion = 0",
                "\tbare = false",
                "\tlongpaths = true",
                "\tsymlinks = true",
                "\tfsmonitor = false",
                "\tuntrackedCache = true",
                "[feature]",
                "\tmanyFiles = true",
                "[index]",
                "\tversion = 4",
                "\tthreads = true",
                "",
            ]
            .join("\n");
            self.disk().write_atomic(&config, text.into_bytes()).await.map_err(|e| e.to_string())?;
            // Missing `config` is not proof of a new directory: only write a strict manifest when
            // `git_dir` did not already exist, so existing shared/legacy owners survive re-init.
            if !dir_existed {
                let manifest = ShadowOwnershipManifest {
                    version: SHADOW_OWNERSHIP_VERSION,
                    tracked_from_creation: true,
                    legacy_tainted: false,
                    removing: false,
                    root: Some(self.root.clone()),
                    sessions: BTreeMap::new(),
                };
                save_ownership_manifest(self.disk(), &self.git_dir, &manifest).await?;
            }
        }
        // Every (re)initialisation reads the source layout afresh.
        self.st().source_paths = None;
        let paths = self.source_git_paths().await?;
        let (line_ending, exclude, ..) =
            tokio::join!(self.source_line_ending_args(), self.sync_source_exclude(paths.exclude.as_deref()), self.sync_alternates(paths.common_dir.as_deref()));
        exclude?;
        self.st().line_ending_args = line_ending;
        self.refresh_source_tracked(true).await?;
        // Scratch indexes of a process that ended midway; none of this one's exists before the first use, and no other process
        // runs over a data directory this one holds the lock of.
        let dir = self.git_dir.clone();
        let _ = self
            .disk()
            .blocking(
                None,
                Box::new(move |_| {
                    for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                        let name = entry.file_name();
                        let name = name.to_string_lossy();
                        if ["index.capture-", "index.baseline-", "index.scope-"].iter().any(|scratch| name.starts_with(scratch)) {
                            let _ = std::fs::remove_file(entry.path());
                        }
                    }
                }),
            )
            .await;
        self.reset_shadow_index().await?;
        self.st().initialized = true;
        Ok(())
    }

    /// Durably records `session_id` as an owner of this shadow repository before objects or refs
    /// are written for it (caller holds the root lock). An unattributed capture marks the repo
    /// legacy-tainted; a pre-existing repo without a manifest stays `tracked_from_creation = false`;
    /// unreadable or corrupt ownership metadata fails closed so unattributed captures cannot run.
    pub(super) async fn register_session_owner(&self, session_id: Option<&str>) -> R<()> {
        self.assert_live()?;
        let cleaned = session_id.map(clean).filter(|s| !s.is_empty());
        match load_ownership_manifest(self.disk(), &self.git_dir).await {
            OwnershipLoad::Valid(mut manifest) => {
                let mut changed = false;
                if manifest.removing {
                    if manifest.is_strictly_tracked() {
                        // A prior sole-owner purge already verified zero remaining live owners
                        // before starting removal; drop its retry marker so retries skip the new owner.
                        manifest.sessions.clear();
                    }
                    manifest.removing = false;
                    changed = true;
                }
                if let Some(sid) = cleaned {
                    if let std::collections::btree_map::Entry::Vacant(entry) = manifest.sessions.entry(shadow_session_key(sid)) {
                        entry.insert(ShadowSessionEntry { updated_at: self.disk().now_ms() });
                        changed = true;
                    }
                    if manifest.root.is_none() {
                        manifest.root = Some(self.root.clone());
                        changed = true;
                    }
                } else if !manifest.legacy_tainted {
                    manifest.legacy_tainted = true;
                    changed = true;
                }
                if changed {
                    save_ownership_manifest(self.disk(), &self.git_dir, &manifest).await?;
                }
                Ok(())
            }
            OwnershipLoad::Missing => {
                if let Some(sid) = cleaned {
                    let mut sessions = BTreeMap::new();
                    sessions.insert(shadow_session_key(sid), ShadowSessionEntry { updated_at: self.disk().now_ms() });
                    let manifest = ShadowOwnershipManifest {
                        version: SHADOW_OWNERSHIP_VERSION,
                        tracked_from_creation: false,
                        legacy_tainted: true,
                        removing: false,
                        root: Some(self.root.clone()),
                        sessions,
                    };
                    save_ownership_manifest(self.disk(), &self.git_dir, &manifest).await?;
                }
                Ok(())
            }
            OwnershipLoad::Invalid(err) => Err(format!("shadow ownership metadata unreadable: {err}")),
        }
    }

    /// `resetShadowIndex`: the shadow index starts as a copy of the source index.
    async fn reset_shadow_index(&self) -> R<()> {
        self.st().last_capture = None;
        self.st().index_tree = None;
        let cached = self.st().source_index_path.clone();
        let source = match cached {
            Some(path) => Some(path),
            None => {
                let path = self.source_git_paths().await?.index;
                self.st().source_index_path = path.clone();
                path
            }
        };
        let target = self.git_dir.join("index");
        if let Some(source) = source.filter(|s| !s.is_empty())
            && self.exists(Path::new(&source)).await
        {
            let now = self.disk().now_ms();
            let temporary = PathBuf::from(format!("{}.{}.{}.tmp", target.display(), std::process::id(), now as u64));
            self.disk().copy_file(Path::new(&source), &temporary).await.map_err(|e| e.to_string())?;
            let _ = self.disk().remove(&target).await;
            self.disk().rename(&temporary, &target).await.map_err(|e| e.to_string())?;
            return Ok(());
        }
        // No index file is an empty index.
        let _ = self.disk().remove(&target).await;
        Ok(())
    }

    /// `changedWorktreePaths`: the paths a capture must add, the tracked paths `diff-files` saw
    /// as stat-dirty (before `git add` refreshes the shadow index), the large untracked ones it
    /// leaves out (with their `lstat` stamp so untouched pre-existing large files are skipped at
    /// seal), and any non-UTF-8 paths encountered (reported honestly as not covered).
    async fn changed_worktree_paths(&self) -> R<(Vec<String>, Vec<String>, Vec<(String, Option<(u64, f64, f64)>)>, Vec<Vec<u8>>)> {
        self.refresh_source_tracked(false).await?;
        let (tracked, untracked) = tokio::join!(
            self.shadow(&["diff-files", "--name-only", "-z", "--", "."], Vec::new()),
            self.shadow(&["ls-files", "--others", "--exclude-standard", "-z", "--", "."], Vec::new())
        );
        let (tracked, mut non_utf8) = nul_list_strict(&tracked?.stdout);
        let (untracked, non_utf8_u) = nul_list_strict(&untracked?.stdout);
        for raw in non_utf8_u {
            if !non_utf8.contains(&raw) {
                non_utf8.push(raw);
            }
        }
        let source_tracked = self.st().source_tracked.clone();
        let source_tracked_paths: Vec<String> = tracked.iter().filter(|v| source_tracked.contains(&shadow_key(v))).cloned().collect();
        let stat_dirty_tracked = source_tracked_paths.clone();
        let shadow_tracked: HashSet<String> = tracked.iter().map(|v| shadow_key(v)).collect();
        let mut changed_untracked: Vec<String> = Vec::new();
        let mut seen = HashSet::new();
        for value in tracked.iter().filter(|v| !source_tracked.contains(&shadow_key(v))).chain(untracked.iter()) {
            if seen.insert(value.clone()) {
                changed_untracked.push(value.clone());
            }
        }
        // Never hash a newly created multi-MB build artifact just to power a review bar.
        let (mut allowed, mut excluded) = (Vec::new(), Vec::new());
        for chunk in changed_untracked.chunks(16) {
            let fulls: Vec<PathBuf> = chunk.iter().map(|rel| PathBuf::from(nodepath::resolve_host(&[&self.root, rel]))).collect();
            let stats = futures::future::join_all(fulls.iter().map(|full| self.disk().lstat(full))).await;
            for (rel, stat) in chunk.iter().zip(stats) {
                match stat {
                    Ok(Some(stat)) if stat.is_file && stat.size as usize > MAX_UNTRACKED_FILE_BYTES => {
                        excluded.push((rel.clone(), Some((stat.size, stat.mtime_ms, stat.change_ms))));
                    }
                    Ok(Some(_)) => allowed.push(rel.clone()),
                    // A previously indexed untracked path was deleted: include the deletion.
                    _ => {
                        if shadow_tracked.contains(&shadow_key(rel)) {
                            allowed.push(rel.clone());
                        }
                    }
                }
            }
        }
        let mut paths = source_tracked_paths;
        let mut have: HashSet<String> = paths.iter().cloned().collect();
        for p in allowed {
            if have.insert(p.clone()) {
                paths.push(p);
            }
        }
        Ok((paths, stat_dirty_tracked, excluded, non_utf8))
    }

    /// A shadow command over `index` in place of the repository's own index file.
    async fn shadow_at(&self, index: &Path, args: &[&str], input: Vec<u8>, allow_failure: bool) -> R<GitRun> {
        let options = GitOptions { index_file: Some(index.to_path_buf()), ..GitOptions::default() };
        self.run_args(self.shadow_args(args, None)?, input, &options, allow_failure).await
    }

    /// The paths `index` holds, keyed; `None` when it cannot be listed.
    async fn index_keys(&self, index: &Path) -> Option<HashSet<String>> {
        let out = self.shadow_at(index, &["ls-files", "--cached", "-z"], Vec::new(), false).await.ok()?;
        Some(nul_list_strict(&out.stdout).0.iter().map(|p| shadow_key(p)).collect())
    }

    /// Adds `paths` to `index`, past any file Git cannot read, and records as `Excluded`
    /// exactly the paths the index then lacks. A path gone from both the disk and the index since
    /// it was listed stops the whole add: the rest is added without it. The number of Git
    /// processes is fixed whatever fails, the whole command included.
    async fn add_paths(&self, index: &Path, paths: &[String], excluded_map: &mut std::collections::HashMap<String, super::ports::ExcludedPathEntry>) {
        // Literal: a file name is never pathspec magic.
        const ADD: [&str; 8] =
            ["--literal-pathspecs", "add", "--ignore-errors", "--force", "--all", "--sparse", "--pathspec-from-file=-", "--pathspec-file-nul"];
        if paths.is_empty() {
            return;
        }
        let Err(err) = self.shadow_at(index, &ADD, format!("{}\0", paths.join("\0")).into_bytes(), false).await else { return };
        // `Err`: a path that cannot be inspected is not known to be gone.
        let mut on_disk = Vec::with_capacity(paths.len());
        for chunk in paths.chunks(16) {
            let fulls: Vec<PathBuf> = chunk.iter().map(|rel| PathBuf::from(nodepath::resolve_host(&[&self.root, rel]))).collect();
            on_disk.extend(futures::future::join_all(fulls.iter().map(|full| self.disk().lstat(full))).await);
        }
        let mut indexed = self.index_keys(index).await;
        if let Some(have) = &indexed {
            let matching: Vec<&str> =
                paths.iter().zip(&on_disk).filter(|(p, stat)| !matches!(stat, Ok(None)) || have.contains(&shadow_key(p))).map(|(p, _)| p.as_str()).collect();
            if !matching.is_empty() && matching.len() < paths.len() {
                let _ = self.shadow_at(index, &ADD, format!("{}\0", matching.join("\0")).into_bytes(), true).await;
                indexed = self.index_keys(index).await;
            }
        }
        let stale = self.shadow_at(index, &["diff-files", "--name-only", "-z", "--", "."], Vec::new(), false).await.ok();
        let stale: Option<HashSet<String>> = stale.map(|out| nul_list_strict(&out.stdout).0.iter().map(|p| shadow_key(p)).collect());
        for (p, stat) in paths.iter().zip(on_disk) {
            let key = shadow_key(p);
            // An index that cannot be asked holds nothing that is known to be current.
            let lacking = match (&indexed, &stale) {
                (Some(indexed), Some(stale)) => stale.contains(&key) || (!matches!(stat, Ok(None)) && !indexed.contains(&key)),
                _ => true,
            };
            if lacking {
                let stamp = stat.ok().flatten().map(|s| (s.size, s.mtime_ms, s.change_ms));
                excluded_map.insert(
                    p.clone(),
                    super::ports::ExcludedPathEntry { reason: mixdog_core_api::turn_review::RecoveryExcludedReason::Unreadable, detail: err.clone(), stamp },
                );
            }
        }
    }

    /// Removes `paths` and every scratch name an earlier capture failed to remove; what still
    /// cannot be removed waits for the next capture.
    async fn remove_scratch(&self, mut paths: Vec<PathBuf>) {
        paths.append(&mut std::mem::take(&mut self.st().stale_scratch));
        let mut left = Vec::new();
        for path in paths {
            if self.disk().remove(&path).await.is_err() {
                left.push(path);
            }
        }
        self.st().stale_scratch.append(&mut left);
    }

    /// `captureTreeUnlocked`: the tree of the worktree now (the caller holds the lock). `after`: a
    /// capture that began after that sequence, with no reported write since, is shared.
    pub(super) async fn capture_tree(&self, tool_paths: &HashSet<String>, after: Option<u64>) -> R<String> {
        self.ensure_state().await?;
        if let Some(after) = after {
            let state = self.st();
            if let Some(last) = &state.last_capture
                && last.seq > after
                && last.stamp == state.change_stamp
                && tool_paths.iter().all(|rel| last.explicit.contains(rel))
            {
                return Ok(last.tree.clone());
            }
        }
        let seq = {
            let mut state = self.st();
            state.capture_seq += 1;
            state.last_capture = None;
            state.capture_seq
        };
        let stamp = self.st().change_stamp;
        let (mut paths, stat_dirty_tracked, excluded_untracked, non_utf8) = self.changed_worktree_paths().await?;
        let explicit: Vec<&String> = tool_paths.iter().collect();
        for chunk in explicit.chunks(16) {
            let fulls: Vec<PathBuf> = chunk.iter().map(|rel| PathBuf::from(nodepath::resolve_host(&[&self.root, rel.as_str()]))).collect();
            let stats = futures::future::join_all(fulls.iter().map(|full| self.disk().lstat(full))).await;
            for (rel, stat) in chunk.iter().zip(stats) {
                match stat {
                    Ok(Some(stat)) if stat.is_file || stat.is_symlink => paths.push((*rel).clone()),
                    Ok(_) => {}
                    Err(e) => return Err(e.to_string()),
                }
            }
        }
        let mut excluded_map: std::collections::HashMap<String, super::ports::ExcludedPathEntry> = std::collections::HashMap::new();
        for (rel, st_stamp) in &excluded_untracked {
            excluded_map.insert(
                rel.clone(),
                super::ports::ExcludedPathEntry {
                    reason: mixdog_core_api::turn_review::RecoveryExcludedReason::OverSizeLimit,
                    detail: format!("untracked file exceeded {} bytes limit", MAX_UNTRACKED_FILE_BYTES),
                    stamp: *st_stamp,
                },
            );
        }
        let mut unique = Vec::new();
        let mut seen = HashSet::new();
        for p in paths {
            if seen.insert(p.clone()) {
                unique.push(p);
            }
        }
        let excluded: Vec<String> = excluded_untracked.into_iter().map(|(rel, _)| rel).filter(|rel| !tool_paths.contains(rel)).collect();
        // Every write goes to a second name of the index that then takes its place: a Git process
        // killed midway leaves its lock beside that name, never beside the index the next capture
        // reads. Git never writes an index file in place, only by renaming its lock over it, so a
        // hard link stands for a copy without one.
        let store = self.git_dir.join("index");
        let work = self.git_dir.join(format!("index.capture-{}-{}", std::process::id(), self.repos.temp_seq.fetch_add(1, Ordering::SeqCst) + 1));
        let known = self.st().index_tree.take();
        let written = async {
            if self.exists(&store).await && self.disk().hard_link(&store, &work).await.is_err() {
                let _ = self.disk().remove(&work).await;
                self.disk().copy_file(&store, &work).await.map_err(|e| e.to_string())?;
            }
            self.add_paths(&work, &unique, &mut excluded_map).await;
            if !excluded.is_empty() {
                // A small untracked file may already live in the persistent shadow index; one that grew
                // past the bound loses only its index entry.
                let input = format!("{}\0", excluded.join("\0")).into_bytes();
                self.shadow_at(&work, &["update-index", "--force-remove", "-z", "--stdin"], input, false).await?;
            }
            // `write-tree` rewrites the whole index every time: bytes it already wrote a tree from
            // write that tree again.
            let digest = self.disk().file_digest(&work, u64::MAX).await;
            if let (Some((was, tree)), Some(now)) = (known, &digest)
                && was == *now
            {
                return Ok((tree, digest));
            }
            let tree = clean(&String::from_utf8_lossy(&self.shadow_at(&work, &["write-tree"], Vec::new(), false).await?.stdout)).to_owned();
            // Hashed before publishing: what `store` holds afterwards may be another process's.
            let digest = self.disk().file_digest(&work, u64::MAX).await;
            self.disk().rename(&work, &store).await.map_err(|e| e.to_string())?;
            Ok::<_, String>((tree, digest))
        }
        .await;
        let mut lock = work.clone().into_os_string();
        lock.push(".lock");
        // POSIX renames a name over another name of the same file by doing nothing.
        self.remove_scratch(vec![work, PathBuf::from(lock)]).await;
        let (tree, digest) = written?;
        let mut st = self.st();
        st.index_tree = digest.map(|d| (d, tree.clone()));
        st.last_excluded = excluded_map;
        st.last_non_utf8 = non_utf8;
        st.last_stat_dirty_tracked = stat_dirty_tracked;
        st.last_capture = Some(Capture { seq, stamp, explicit: tool_paths.clone(), tree: tree.clone() });
        Ok(tree)
    }

    /// `recordedTreeUnlocked`: a collected or never-written baseline restores nothing.
    pub(super) async fn recorded_tree(&self, tree: &str) -> R<bool> {
        self.ensure_state().await?;
        let mut args = vec!["--no-optional-locks".to_owned()];
        args.extend(self.shadow_args(&["cat-file", "-t", tree], None)?);
        let opts = readonly_git_options(None);
        let out = self.run_args(args, Vec::new(), &opts, true).await?;
        Ok(out.code == 0 && clean(&String::from_utf8_lossy(&out.stdout)) == "tree")
    }

    // ── baselines ──────────────────────────────────────────────────────────

    /// `applyBaselineFilesUnlocked`: `tree` with `entries` (recorded first states) applied.
    /// `absent`: keys of paths known not to be in `tree`, whose removal is a no-op.
    pub(super) async fn apply_baseline_files(&self, tree: &str, all: &[BaselineEntry], absent: Option<&HashSet<String>>) -> R<(String, Vec<Value>)> {
        let mut files: Vec<Value> = Vec::new();
        // Omitted baselines change no tree: they are carried as metadata only.
        for entry in all.iter().filter(|e| e.omitted) {
            files.push(serde_json::json!({"path": safe_relative_path(&self.root, &entry.path)?, "oid": null, "omitted": true, "size": entry.size}));
        }
        let mut entries: Vec<ToolEntry> = Vec::new();
        for entry in all.iter().filter(|e| !e.omitted) {
            let path = safe_relative_path(&self.root, &entry.path)?;
            let noop = entry.content.is_none() && entry.oid.is_none() && absent.is_some_and(|a| a.contains(&shadow_key(&path)));
            entries.push((path, entry.content.clone(), entry.oid.clone(), noop));
        }
        if entries.iter().all(|e| e.3) {
            files.extend(entries.iter().map(|e| serde_json::json!({"path": e.0, "oid": null})));
            return Ok((tree.to_owned(), files));
        }
        let index = self.git_dir.join(format!("index.baseline-{}-{}", std::process::id(), self.repos.temp_seq.fetch_add(1, Ordering::SeqCst) + 1));
        let mut applied = files.clone();
        let outcome = self.apply_in_index(tree, &entries, &mut applied, Some(&index)).await;
        let _ = self.disk().remove(&index).await;
        let mut lock = index.into_os_string();
        lock.push(".lock");
        let _ = self.disk().remove(Path::new(&lock)).await;
        match outcome {
            Ok(tree) => Ok((tree, applied)),
            // The original sequence in the shadow index: it fails, if at all, as before.
            Err(_) => {
                let mut applied = files;
                let tree = self.apply_in_shadow_index(tree, &entries, &mut applied).await?;
                Ok((tree, applied))
            }
        }
    }

    async fn apply_in_index(&self, tree: &str, entries: &[ToolEntry], files: &mut Vec<Value>, index: Option<&Path>) -> R<String> {
        let options = GitOptions { index_file: index.map(Path::to_path_buf), ..GitOptions::default() };
        let run = |args: Vec<&str>, input: Vec<u8>| {
            let args = self.shadow_args(&args, None);
            let options = options.clone();
            async move { self.run_args(args?, input, &options, false).await }
        };
        run(vec!["read-tree", tree], Vec::new()).await?;
        let absent_oid = "0".repeat(tree.len());
        let mut index_info = Vec::new();
        for (path, content, recorded, noop) in entries {
            if *noop {
                files.push(serde_json::json!({"path": path, "oid": null}));
                continue;
            }
            let mut oid = recorded.clone();
            if let Some(bytes) = content {
                let out = run(vec!["hash-object", "-w", "--stdin", "--path", path], bytes.clone()).await?;
                oid = Some(clean(&String::from_utf8_lossy(&out.stdout)).to_owned());
            }
            // Mode 0 removes the entry.
            let (mode, object) = oid.as_deref().map_or(("0", absent_oid.as_str()), |oid| ("100644", oid));
            index_info.extend_from_slice(format!("{mode} {object}\t{path}\0").as_bytes());
            files.push(serde_json::json!({"path": path, "oid": oid}));
        }
        run(vec!["update-index", "-z", "--index-info"], index_info).await?;
        let out = run(vec!["write-tree"], Vec::new()).await?;
        Ok(clean(&String::from_utf8_lossy(&out.stdout)).to_owned())
    }

    /// `applyInShadowIndex`: the shadow index saved as a tree, used, restored.
    async fn apply_in_shadow_index(&self, tree: &str, entries: &[ToolEntry], files: &mut Vec<Value>) -> R<String> {
        let saved = clean(&String::from_utf8_lossy(&self.shadow(&["write-tree"], Vec::new()).await?.stdout)).to_owned();
        let outcome = self.apply_in_index(tree, entries, files, None).await;
        self.shadow(&["read-tree", &saved], Vec::new()).await?;
        outcome
    }

    // ── diffs ──────────────────────────────────────────────────────────────

    /// The `diff --git` sections of one patch read, keyed by path; `None` once its output passed `max_bytes`.
    async fn patch_sections_by_path(&self, baseline: &str, current: &str, pathspec: &[String], max_bytes: usize) -> R<Option<IndexMap<String, Vec<u8>>>> {
        let mut args = vec!["diff", "--no-ext-diff", "--unified=3", "--find-renames", baseline, current, "--"];
        args.extend(pathspec.iter().map(String::as_str));
        let options = GitOptions { max_bytes: Some(max_bytes as u64 + PATCH_OUTPUT_SLACK_BYTES), ..GitOptions::default() };
        match self.run_args(self.shadow_args(&args, None)?, Vec::new(), &options, false).await {
            Ok(out) => Ok(Some(sections_by_path(&String::from_utf8_lossy(&out.stdout)))),
            Err(e) if e == OUTPUT_OVERFLOW => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// `combinedTreeDiff`: a range's name-status, numstat and whole patch from one `git diff`.
    async fn combined_tree_diff(&self, range: &[String]) -> R<Option<Combined>> {
        let mut args = vec!["diff", "--raw", "--numstat", "--patch", "--no-ext-diff", "--unified=3", "-z"];
        args.extend(range.iter().map(String::as_str));
        let options = GitOptions { max_bytes: Some(COMMAND_MAX_BYTES + PATCH_OUTPUT_SLACK_BYTES), ..GitOptions::default() };
        let out = match self.run_args(self.shadow_args(&args, None)?, Vec::new(), &options, true).await {
            Ok(out) => out,
            Err(e) if e == OUTPUT_OVERFLOW => return Ok(None),
            Err(e) => return Err(e),
        };
        if out.code != 0 {
            return Ok(None);
        }
        Ok(parse_combined_diff(&String::from_utf8_lossy(&out.stdout)))
    }

    /// After the whole range overflowed: patches read in path batches, the smallest changes first.
    async fn batched_patch_sections(&self, baseline: &str, current: &str, files: &[Obj], sections: &mut IndexMap<String, Vec<u8>>) -> R<()> {
        let lines = |f: &Obj| f.get("additions").and_then(Value::as_f64).unwrap_or(0.0) + f.get("deletions").and_then(Value::as_f64).unwrap_or(0.0);
        let mut remaining = REVIEW_PATCH_MAX_BYTES as i64;
        let mut queue: Vec<&Obj> = files.iter().filter(|f| 2.0 * lines(f) <= REVIEW_FILE_PATCH_MAX_BYTES as f64).collect();
        queue.sort_by(|a, b| lines(a).partial_cmp(&lines(b)).unwrap_or(std::cmp::Ordering::Equal));
        let mut index = 0;
        while index < queue.len() && remaining > 0 {
            let mut stack: Vec<Vec<&Obj>> = vec![queue[index..(index + PATCH_BATCH_FILES).min(queue.len())].to_vec()];
            // Depth-first, first half first, as the recursive reads of the original run.
            while let Some(batch) = stack.pop() {
                if batch.is_empty() || remaining <= 0 {
                    continue;
                }
                let pathspec: Vec<String> = batch
                    .iter()
                    .flat_map(|f| {
                        let path = f.get("path").and_then(Value::as_str).map(literal_pathspec);
                        let old = f.get("oldPath").and_then(Value::as_str).filter(|p| !p.is_empty()).map(literal_pathspec);
                        [path, old].into_iter().flatten()
                    })
                    .collect();
                match self.patch_sections_by_path(baseline, current, &pathspec, remaining as usize).await? {
                    None => {
                        if batch.len() == 1 {
                            continue;
                        }
                        let half = batch.len().div_ceil(2);
                        stack.push(batch[half..].to_vec());
                        stack.push(batch[..half].to_vec());
                    }
                    Some(found) => {
                        for (key, section) in found {
                            if section.len() <= REVIEW_FILE_PATCH_MAX_BYTES {
                                remaining -= section.len() as i64;
                            }
                            sections.insert(key, section);
                        }
                    }
                }
            }
            index += PATCH_BATCH_FILES;
        }
        Ok(())
    }

    async fn bounded_tree_patch(&self, baseline: &str, current: &str, pathspec: &[String], files: Vec<Obj>) -> R<(String, Vec<Obj>)> {
        let mut sections = self.patch_sections_by_path(baseline, current, pathspec, COMMAND_MAX_BYTES as usize).await?;
        // Read whole, every file has its section; read in batches, a file without one was too large.
        let whole = sections.is_some();
        if sections.is_none() {
            let mut found = IndexMap::new();
            self.batched_patch_sections(baseline, current, &files, &mut found).await?;
            sections = Some(found);
        }
        Ok(bounded_from_sections(files, &sections.unwrap_or_default(), whole))
    }

    /// `diffTreesUnlocked`: the review of `current` against `baseline`, scoped to `paths`. Trees never
    /// change, so the last pair asked about answers again without Git.
    pub(super) async fn diff_trees(&self, baseline: &str, current: &str, paths: Option<&[String]>) -> R<TreeReview> {
        if baseline.is_empty() || current.is_empty() || baseline == current {
            return Ok(TreeReview { current_tree: current.to_owned(), ..TreeReview::default() });
        }
        if let Some(last) = &self.st().last_diff
            && last.baseline == baseline
            && last.review.current_tree == current
            && last.paths.as_deref() == paths
        {
            return Ok(last.review.clone());
        }
        let review = match paths {
            Some(p) if !fits_command_line(p) => {
                let scoped = self.scoped_tree(baseline, current, p).await?;
                if scoped == baseline { TreeReview::default() } else { self.diff_tree_pair(baseline, &scoped, None).await? }
            }
            _ => self.diff_tree_pair(baseline, current, paths).await?,
        };
        let review = TreeReview { current_tree: current.to_owned(), ..review };
        self.st().last_diff = Some(LastDiff { baseline: baseline.to_owned(), paths: paths.map(<[String]>::to_vec), review: review.clone() });
        Ok(review)
    }

    /// `baseline` with only the changes `current` made to `paths`: a scope of any size, in a fixed number of Git processes.
    async fn scoped_tree(&self, baseline: &str, current: &str, paths: &[String]) -> R<String> {
        let scope: HashSet<String> = paths.iter().map(|p| shadow_key(p)).collect();
        let raw = self.shadow(&["diff-tree", "-r", "-z", "--no-renames", baseline, current], Vec::new()).await?;
        let entries = scoped_index_entries(&raw.stdout, &scope);
        if entries.is_empty() {
            return Ok(baseline.to_owned());
        }
        let index = self.git_dir.join(format!("index.scope-{}-{}", std::process::id(), self.repos.temp_seq.fetch_add(1, Ordering::SeqCst) + 1));
        let written = async {
            self.shadow_at(&index, &["read-tree", baseline], Vec::new(), false).await?;
            self.shadow_at(&index, &["update-index", "-z", "--index-info"], entries, false).await?;
            let out = self.shadow_at(&index, &["write-tree"], Vec::new(), false).await?;
            Ok::<_, String>(clean(&String::from_utf8_lossy(&out.stdout)).to_owned())
        }
        .await;
        let mut lock = index.clone().into_os_string();
        lock.push(".lock");
        self.remove_scratch(vec![index, PathBuf::from(lock)]).await;
        written
    }

    async fn diff_tree_pair(&self, baseline: &str, current: &str, paths: Option<&[String]>) -> R<TreeReview> {
        // A scoped review restricts the range to the paths its session owns: the baseline describes
        // the whole worktree, concurrent sessions included.
        let pathspec: Vec<String> = match paths {
            Some(p) if !p.is_empty() => p.to_vec(),
            _ => vec![".".into()],
        };
        let mut range: Vec<String> = vec!["--find-renames".into(), baseline.into(), current.into(), "--".into()];
        range.extend(pathspec.iter().cloned());
        if let Some(combined) = self.combined_tree_diff(&range).await? {
            let files = review_files(&combined.statuses, &combined.stats);
            let (patch, files) = bounded_from_sections(files, &combined.sections, true);
            let diff_too_large = review_diff_too_large(&files, &patch);
            return Ok(TreeReview { patch, files, patch_truncated: false, diff_too_large, current_tree: current.to_owned() });
        }
        let range_refs: Vec<&str> = range.iter().map(String::as_str).collect();
        let mut ns = vec!["diff", "--name-status", "-z"];
        ns.extend(&range_refs);
        let mut num = vec!["diff", "--numstat", "-z"];
        num.extend(&range_refs);
        let (name_status, numstat) = tokio::join!(self.shadow(&ns, Vec::new()), self.shadow(&num, Vec::new()));
        let files =
            review_files(&parse_name_status(&String::from_utf8_lossy(&name_status?.stdout)), &parse_numstat(&String::from_utf8_lossy(&numstat?.stdout)));
        let (patch, files) = self.bounded_tree_patch(baseline, current, &pathspec, files).await?;
        let diff_too_large = review_diff_too_large(&files, &patch);
        Ok(TreeReview { patch, files, patch_truncated: false, diff_too_large, current_tree: current.to_owned() })
    }

    /// `filePatchUnlocked`: one file's patch between two trees, up to `max_bytes`.
    pub(super) async fn file_patch(&self, baseline: &str, current: &str, path: &str, old_path: &str, max_bytes: usize) -> R<Obj> {
        let mut reply = Obj::new();
        if baseline.is_empty() || current.is_empty() || baseline == current {
            reply.insert("patch".into(), Value::String(String::new()));
            return Ok(reply);
        }
        let pathspec: Vec<String> = [path, old_path].into_iter().filter(|p| !p.is_empty()).map(literal_pathspec).collect();
        let sections = self.patch_sections_by_path(baseline, current, &pathspec, max_bytes).await?;
        let section =
            sections.as_ref().and_then(|s| s.get(&shadow_key(path)).or_else(|| (!old_path.is_empty()).then(|| s.get(&shadow_key(old_path))).flatten()));
        if sections.is_none() || section.is_some_and(|s| s.len() > max_bytes) {
            reply.insert("patch".into(), Value::String(String::new()));
            reply.insert("patchOmitted".into(), Value::Bool(true));
            reply.insert("reason".into(), Value::String(PATCH_TOO_LARGE.into()));
            return Ok(reply);
        }
        reply.insert("patch".into(), Value::String(section.map(|s| String::from_utf8_lossy(s).into_owned()).unwrap_or_default()));
        Ok(reply)
    }

    // ── maintenance ────────────────────────────────────────────────────────

    fn gc_running(&self) -> bool {
        let slot = self.gc.lock().unwrap_or_else(|e| e.into_inner());
        slot.as_ref().is_some_and(|gc| !gc.task.is_finished() && gc.gate.lock().unwrap_or_else(|e| e.into_inner()).running)
    }

    /// `scheduleShadowGc`: one maintenance pass per repository per process, off the turn's critical path.
    pub(super) fn schedule_gc(self: &Arc<Self>) {
        let mut gc_slot = self.gc.lock().unwrap_or_else(|e| e.into_inner());
        if self.st().forgotten || gc_slot.is_some() {
            return;
        }
        if !self.repos.maintained.lock().unwrap_or_else(|e| e.into_inner()).insert(self.git_dir.clone()) {
            return;
        }
        let gate = Arc::new(Mutex::new(GcGate { cancelled: false, running: false }));
        let (root, gate_task) = (self.clone(), gate.clone());
        let task = tokio::spawn(async move {
            mixdog_rt::time::sleep(SHADOW_GC_DELAY).await;
            {
                // Serialize admission with the final size check, not the entire collection with foreground turns.
                let _guard = root.lock().await;
                let mut g = gate_task.lock().unwrap_or_else(|e| e.into_inner());
                if g.cancelled || root.st().forgotten {
                    return;
                }
                g.running = true;
            }
            // Outside the state lock: collection can run for minutes and git serializes itself
            // through gc.lock. `retire_matching_states_locked` waits for this before deleting the repository.
            let gc = ["-c", "gc.autoDetach=false", "gc", "--auto", &format!("--prune={SHADOW_GC_PRUNE}"), "--quiet"];
            if let Ok(args) = root.shadow_args(&gc, None) {
                let _ = root.run_args(args, Vec::new(), &GitOptions::timeout(GC_TIMEOUT), true).await;
            }
        });
        *gc_slot = Some(Gc { gate, task });
    }
}

// ── parsing ────────────────────────────────────────────────────────────────

#[derive(Default)]
struct Combined {
    statuses: IndexMap<String, NameStatus>,
    stats: IndexMap<String, NumStat>,
    sections: IndexMap<String, Vec<u8>>,
}

#[derive(Clone)]
struct NameStatus {
    path: String,
    old_path: Option<String>,
    status: String,
}

#[derive(Clone)]
struct NumStat {
    path: String,
    old_path: Option<String>,
    additions: Option<f64>,
    deletions: Option<f64>,
    binary: bool,
}

fn parse_name_status(text: &str) -> IndexMap<String, NameStatus> {
    let mut out = IndexMap::new();
    let tokens: Vec<&str> = text.split('\0').collect();
    let mut index = 0;
    while index < tokens.len() {
        let raw = tokens[index];
        index += 1;
        if raw.is_empty() {
            continue;
        }
        let code = raw.chars().next().unwrap_or('M');
        let old = tokens.get(index).copied().unwrap_or("");
        index += 1;
        if old.is_empty() {
            continue;
        }
        let renamed = code == 'R' || code == 'C';
        let new = if renamed {
            let value = tokens.get(index).copied().unwrap_or("");
            index += 1;
            value
        } else {
            old
        };
        if new.is_empty() {
            continue;
        }
        out.insert(
            shadow_key(new),
            NameStatus { path: super::patch::normalize_sep(new), old_path: renamed.then(|| super::patch::normalize_sep(old)), status: code.to_string() },
        );
    }
    out
}

fn parse_numstat(text: &str) -> IndexMap<String, NumStat> {
    let mut out = IndexMap::new();
    let mut cursor = 0usize;
    while cursor < text.len() {
        let Some(first_tab) = text[cursor..].find('\t').map(|i| i + cursor) else { break };
        let Some(second_tab) = text[first_tab + 1..].find('\t').map(|i| i + first_tab + 1) else { break };
        let Some(path_end) = text[second_tab + 1..].find('\0').map(|i| i + second_tab + 1) else { break };
        let added_raw = &text[cursor..first_tab];
        let deleted_raw = &text[first_tab + 1..second_tab];
        let mut path = text[second_tab + 1..path_end].to_owned();
        let mut old_path = None;
        cursor = path_end + 1;
        if path.is_empty() {
            let Some(old_end) = text[cursor..].find('\0').map(|i| i + cursor) else { break };
            let Some(new_end) = text[old_end + 1..].find('\0').map(|i| i + old_end + 1) else { break };
            old_path = Some(text[cursor..old_end].to_owned());
            path = text[old_end + 1..new_end].to_owned();
            cursor = new_end + 1;
        }
        if path.is_empty() {
            continue;
        }
        let count = |raw: &str| (raw != "-").then(|| raw.parse::<f64>().unwrap_or(0.0));
        out.insert(
            shadow_key(&path),
            NumStat {
                path: super::patch::normalize_sep(&path),
                old_path: old_path.filter(|p| !p.is_empty()).map(|p| super::patch::normalize_sep(&p)),
                additions: count(added_raw),
                deletions: count(deleted_raw),
                binary: added_raw == "-" || deleted_raw == "-",
            },
        );
    }
    out
}

fn sections_by_path(patch_text: &str) -> IndexMap<String, Vec<u8>> {
    let bytes = patch_text.as_bytes();
    let mut sections = IndexMap::new();
    for section in split_patch_sections(bytes) {
        let path = section.new_path.as_deref().or(section.old_path.as_deref());
        if let Some(path) = path.filter(|p| !p.is_empty()) {
            sections.insert(shadow_key(path), bytes[section.start..section.end].to_vec());
        }
    }
    sections
}

/// `reviewFiles`: review rows from the name-status and numstat reads of one range.
fn review_files(statuses: &IndexMap<String, NameStatus>, stats: &IndexMap<String, NumStat>) -> Vec<Obj> {
    let mut keys: Vec<&String> = statuses.keys().collect();
    keys.extend(stats.keys().filter(|k| !statuses.contains_key(*k)));
    let mut files: Vec<Obj> = keys
        .into_iter()
        .map(|key| {
            let (status, stat) = (statuses.get(key), stats.get(key));
            let path = status.map(|s| s.path.clone()).or_else(|| stat.map(|s| s.path.clone())).filter(|p| !p.is_empty()).unwrap_or_else(|| key.clone());
            let old_path = status.and_then(|s| s.old_path.clone()).or_else(|| stat.and_then(|s| s.old_path.clone()));
            let number = |v: Option<f64>| v.map_or(Value::Null, |n| Value::from(n as u64));
            let mut file = Obj::new();
            file.insert("path".into(), Value::String(path));
            file.insert("oldPath".into(), old_path.map_or(Value::Null, Value::String));
            file.insert("status".into(), Value::String(status.map_or_else(|| "M".to_owned(), |s| s.status.clone())));
            file.insert("additions".into(), number(stat.and_then(|s| s.additions)));
            file.insert("deletions".into(), number(stat.and_then(|s| s.deletions)));
            file.insert("binary".into(), Value::Bool(stat.is_some_and(|s| s.binary)));
            file
        })
        .collect();
    files.sort_by(|a, b| super::patch::cmp_change_path(a["path"].as_str().unwrap_or(""), b["path"].as_str().unwrap_or("")));
    files
}

/// `boundedTreePatchFromSections`: `files` with the patch `sections` that fit the reply caps;
/// `whole`: the sections are a complete read, so a file without one has no patch.
fn bounded_from_sections(files: Vec<Obj>, sections: &IndexMap<String, Vec<u8>>, whole: bool) -> (String, Vec<Obj>) {
    let mut budget = ReviewPatchBudget::default();
    let mut kept: Vec<u8> = Vec::new();
    let bounded = files
        .into_iter()
        .map(|file| {
            let section = sections.get(&shadow_key(file["path"].as_str().unwrap_or("")));
            match section {
                None if whole => file,
                Some(section) if budget.admit(section.len()) => {
                    kept.extend_from_slice(section);
                    file
                }
                _ => patch_omitted_file(file),
            }
        })
        .collect();
    (String::from_utf8_lossy(&kept).into_owned(), bounded)
}

pub(super) fn pending_content(before: &ReviewContent) -> (Option<Vec<u8>>, Option<u64>) {
    // recordTurnWorktreeFileChange: bytes beyond the tool-baseline bound are neither kept nor hashed.
    match before {
        ReviewContent::Absent => (None, None),
        ReviewContent::Bytes(bytes) if bytes.len() <= MAX_TOOL_BASELINE_BYTES => (Some(bytes.to_vec()), None),
        ReviewContent::Bytes(bytes) => (None, Some(bytes.len() as u64)),
        ReviewContent::Symlink(target) => (None, Some(target.len() as u64)),
        ReviewContent::Omitted { size, .. } => (None, Some(*size)),
    }
}
