//! Deterministic post-compaction exploration index and bounded fresh disk file
//! restoration. Tracks the files that reads and searches (`read`, `grep`,
//! `code_graph`) and mutations (`edit`, `apply_patch`, `write`) name, so compaction
//! keeps their paths and brings back the files edited last without duplicating what is
//! visible in the kept execution tail.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use mixdog_core_api::domain::provider::{Content, ContentPart, Role};
use mixdog_js::js_trim;
use mixdog_rt::{CancellationToken, InLane, InteractiveIo, LaneToken, Scope};
use serde_json::{Map, Value, json};

use super::dropped::Redactor;
use super::estimate::MessageMeter;
use super::messages::call_arguments;
use super::redact::redact_raw_secret_string;
use crate::message::{AgentMessage, ToolKind};

/// Maximum file lines (modified + read/referenced) inside the exploration index.
const MAX_INDEX_FILES: usize = 10;
/// Maximum files restored with fresh disk excerpts per compaction.
pub(super) const MAX_RESTORED_FILES: usize = 2;
/// Maximum disk read attempts per compaction (bounds latency when many files are missing/unavailable).
const MAX_DISK_READ_ATTEMPTS: usize = 8;
/// An excerpt of less would say little beside its header.
const MIN_EXCERPT_TOKENS: u64 = 64;
/// A shorter line (`}`, `return`) stands in many places of a file.
const MIN_EDITED_LINE_BYTES: usize = 12;
/// Of a longer line its start is enough to find it by.
const MAX_ANCHOR_CHARS: usize = 200;
/// The arguments that name an edited file: those of `edit` and `write`, then those of outside agents.
const EDITED_FILE_KEYS: [&str; 5] = ["file_path", "path", "Path", "AbsolutePath", "TargetFile"];
/// Do not read files larger than 2 MiB into memory during compaction restore.
const MAX_DISK_READ_BYTES: u64 = 2 * 1024 * 1024;
/// What one compaction waits in all for its skills, the permissions of its files and their content. A healthy disk answers
/// in milliseconds and a hook that starts a process in some tenths of a second, so every attempt fits; past this the model
/// has the few files it needs sooner by reading them.
const RESTORE_TIME: Duration = Duration::from_secs(5);
/// Maximum grep result headers scanned per tool call to surface active files.
const MAX_GREP_FILES_PER_CALL: usize = 6;

const NON_TEXT_EXTENSIONS: [&str; 29] = [
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "ico", "svg", "pdf", "zip", "gz", "tar", "7z", "rar", "exe", "dll", "so", "dylib", "wasm", "bin", "mp4", "mp3",
    "wav", "woff", "woff2", "ttf", "otf", "sqlite", "db",
];

/// Line window observed when a file was last read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LineWindow {
    pub offset: Option<u64>,
    pub limit: Option<u64>,
    pub tail: Option<u64>,
}

impl LineWindow {
    fn is_empty(self) -> bool {
        self.offset.is_none() && self.limit.is_none() && self.tail.is_none()
    }

    fn format_range(self) -> Option<String> {
        if let Some(tail) = self.tail {
            return Some(format!("tail {tail}"));
        }
        match (self.offset, self.limit) {
            (Some(start), Some(limit)) if limit > 0 => Some(format!("L{start}-{}", start.saturating_add(limit.saturating_sub(1)))),
            (Some(start), None | Some(0)) if start > 1 => Some(format!("L{start}+")),
            (None, Some(limit)) if limit > 0 => Some(format!("L1-{limit}")),
            _ => None,
        }
    }

    fn to_json(self) -> Value {
        let mut o = Map::new();
        if let Some(v) = self.offset {
            o.insert("offset".into(), json!(v));
        }
        if let Some(v) = self.limit {
            o.insert("limit".into(), json!(v));
        }
        if let Some(v) = self.tail {
            o.insert("tail".into(), json!(v));
        }
        Value::Object(o)
    }

    fn from_json(v: Option<&Value>) -> Option<Self> {
        let obj = v?.as_object()?;
        let w = Self {
            offset: obj.get("offset").and_then(Value::as_u64),
            limit: obj.get("limit").and_then(Value::as_u64),
            tail: obj.get("tail").and_then(Value::as_u64),
        };
        (!w.is_empty()).then_some(w)
    }
}

/// A fresh slice read from disk at compaction time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiskFileSlice {
    pub start_line: u64,
    pub end_line: u64,
    pub total_lines: u64,
    pub body: String,
    /// The one line of `body` is cut.
    cut: bool,
    /// The first and last line of the last edit, where it was found.
    edited: Option<(u64, u64)>,
}

/// Outcome of reading a candidate file freshly from disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiskReadOutcome {
    Content(DiskFileSlice),
    /// Confirmed absent on disk (`ErrorKind::NotFound`); safe to prune from the index.
    Deleted,
    /// Could not be restored (binary, non-text, too large, unresolvable path, glob, permission error); keep in index.
    Unavailable,
}

/// Supplies the session working directory and optional fresh disk slices for post-compaction
/// restoration.
#[async_trait]
pub trait FileRestorer: Send + Sync {
    /// Working directory used to canonicalize relative and absolute paths into one key space.
    fn cwd(&self) -> Option<&Path> {
        None
    }

    /// Whether this restorer may inspect or read files on disk.
    /// `false` for index-only mode: path canonicalization uses [`Self::cwd`] lexically and
    /// nothing touches the disk.
    fn reads_disk(&self) -> bool {
        true
    }

    /// Whether a literal file exists at `path` under `cwd` (disambiguating paths containing
    /// brace/bracket glob magic such as `app/[id]/page.tsx` off the async runtime thread).
    async fn literal_file_exists(&self, _path: &str) -> bool {
        false
    }

    /// The lines of `path` around its last edit (from its start where `edited` does not say where that is), in `max_chars`; 0
    /// asks only whether the file is gone.
    async fn read_slice(&self, path: &str, edited: Option<&EditedPlace>, max_chars: usize) -> DiskReadOutcome;
}

/// Supplies only the session `cwd` for lexical path canonicalization and cwd-relative index
/// display, without touching the disk or restoring file excerpts.
#[derive(Clone, Debug)]
pub struct IndexOnlyFileRestorer {
    cwd: PathBuf,
}

impl IndexOnlyFileRestorer {
    pub fn new(cwd: PathBuf) -> Self {
        Self { cwd }
    }
}

#[async_trait]
impl FileRestorer for IndexOnlyFileRestorer {
    fn cwd(&self) -> Option<&Path> {
        (!self.cwd.as_os_str().is_empty()).then_some(self.cwd.as_path())
    }

    fn reads_disk(&self) -> bool {
        false
    }

    async fn read_slice(&self, _path: &str, _edited: Option<&EditedPlace>, _max_chars: usize) -> DiskReadOutcome {
        DiskReadOutcome::Unavailable
    }
}

/// What is left of [`RESTORE_TIME`], shared by everything one compaction restores.
#[derive(Clone, Debug)]
pub struct RestoreTime(Arc<Mutex<Duration>>);

impl Default for RestoreTime {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(RESTORE_TIME)))
    }
}

impl RestoreTime {
    /// What `work` gives, or `None` where the time ends first: `work` is dropped then, or never started.
    pub(super) async fn within<F: Future>(&self, work: F) -> Option<F::Output> {
        let left = *self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if left.is_zero() {
            return None;
        }
        let started = tokio::time::Instant::now();
        let out = Scope::new().within(left).run(work).await.done();
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = left.saturating_sub(started.elapsed());
        out
    }
}

/// `inner` for as long as `time` lasts; after that nothing more can be restored.
pub(super) struct TimedRestorer<'a> {
    pub(super) inner: &'a dyn FileRestorer,
    pub(super) time: RestoreTime,
}

#[async_trait]
impl FileRestorer for TimedRestorer<'_> {
    fn cwd(&self) -> Option<&Path> {
        self.inner.cwd()
    }

    fn reads_disk(&self) -> bool {
        self.inner.reads_disk()
    }

    async fn literal_file_exists(&self, path: &str) -> bool {
        self.time.within(self.inner.literal_file_exists(path)).await.unwrap_or(false)
    }

    async fn read_slice(&self, path: &str, edited: Option<&EditedPlace>, max_chars: usize) -> DiskReadOutcome {
        self.time.within(self.inner.read_slice(path, edited, max_chars)).await.unwrap_or(DiskReadOutcome::Unavailable)
    }
}

/// What a session may have put into its context unasked.
#[async_trait]
pub trait SessionReads: Send + Sync {
    /// Whether the session's own `read` opens `path` now without asking anyone.
    async fn may_read(&self, path: &Path) -> bool;

    /// Whether `path`, or what its links lead to, is a file that holds credentials.
    fn holds_secrets(&self, lane: &InLane<InteractiveIo>, path: &Path) -> bool;
}

/// Reads current file slices directly from disk relative to the session's `cwd`.
#[derive(Clone)]
pub struct DiskFileRestorer {
    cwd: Option<PathBuf>,
    io: InteractiveIo,
    reads: Arc<dyn SessionReads>,
}

impl DiskFileRestorer {
    pub fn new(cwd: Option<PathBuf>, io: InteractiveIo, reads: Arc<dyn SessionReads>) -> Self {
        Self { cwd, io, reads }
    }

    /// Cancel-safe: a job still queued when the caller is dropped does not run.
    async fn on_lane<R: Send + 'static>(&self, job: impl FnOnce(&InLane<InteractiveIo>) -> R + Send + 'static) -> Option<R> {
        let cancel = CancellationToken::new();
        let _withdrawn = cancel.clone().drop_guard();
        let handle = self.io.submit_wait(&cancel, job).await.ok()?;
        handle.await.ok()
    }
}

#[async_trait]
impl FileRestorer for DiskFileRestorer {
    fn cwd(&self) -> Option<&Path> {
        self.cwd.as_deref()
    }

    async fn literal_file_exists(&self, path: &str) -> bool {
        let Some(cwd) = self.cwd.clone() else {
            return false;
        };
        let owned = path.to_owned();
        self.on_lane(move |lane| literal_magic_path_exists_sync(lane, &cwd, &owned)).await.unwrap_or(false)
    }

    async fn read_slice(&self, path: &str, edited: Option<&EditedPlace>, max_chars: usize) -> DiskReadOutcome {
        let trimmed = path.trim();
        if trimmed.is_empty() || trimmed.contains("://") || has_wildcard_glob(trimmed) || is_non_text_path(trimmed) {
            return DiskReadOutcome::Unavailable;
        }
        let Some(cwd) = self.cwd.clone() else {
            return DiskReadOutcome::Unavailable;
        };
        // Judged by the one path that is then read.
        let Some(named) = mixdog_tools::fs::read_root(&cwd, trimmed) else {
            return DiskReadOutcome::Unavailable;
        };
        if !self.reads.may_read(&named).await {
            return DiskReadOutcome::Unavailable;
        }
        let (reads, edited) = (self.reads.clone(), edited.cloned());
        self.on_lane(move |lane| {
            let admitted = mixdog_tools::fs::admit_read_path_sync(&cwd, &named.to_string_lossy());
            match admitted.filter(|path| !reads.holds_secrets(lane, path)) {
                Some(path) => read_disk_slice_sync(lane, &path, edited.as_ref(), max_chars),
                None => DiskReadOutcome::Unavailable,
            }
        })
        .await
        .unwrap_or(DiskReadOutcome::Unavailable)
    }
}

/// The file at `path` around its last edit, within `max_chars`; with room for nothing only whether it is there.
#[allow(clippy::disallowed_methods, reason = "runs only as an interactive-io lane job body (lane proof argument)")]
fn read_disk_slice_sync(_lane: &InLane<InteractiveIo>, path: &Path, edited: Option<&EditedPlace>, max_chars: usize) -> DiskReadOutcome {
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return DiskReadOutcome::Deleted,
        Err(_) => return DiskReadOutcome::Unavailable,
    };
    if !meta.is_file() || max_chars == 0 || meta.len() > MAX_DISK_READ_BYTES {
        return DiskReadOutcome::Unavailable;
    }
    let Ok(bytes) = std::fs::read(path) else {
        return DiskReadOutcome::Unavailable;
    };
    if bytes.iter().take(8192).any(|&b| b == 0) {
        return DiskReadOutcome::Unavailable;
    }
    let Ok(text) = String::from_utf8(bytes) else {
        return DiskReadOutcome::Unavailable;
    };
    slice_around(&text, edited, max_chars).map_or(DiskReadOutcome::Unavailable, DiskReadOutcome::Content)
}

fn slice_around(text: &str, edited: Option<&EditedPlace>, max_chars: usize) -> Option<DiskFileSlice> {
    let lines: Vec<&str> = text.lines().collect();
    let total_lines = lines.len() as u64;
    let edited = edited.and_then(|place| place.found_in(&lines));
    let whole = DiskFileSlice { start_line: 1, end_line: total_lines, total_lines, body: lines.join("\n"), cut: false, edited };
    shortened(whole, |slice| slice.body.chars().count() <= max_chars)
}

fn strip_win_device_prefix(path: &str) -> &str {
    path.strip_prefix(r"\\?\").or_else(|| path.strip_prefix("//?/")).unwrap_or(path)
}

fn has_wildcard_glob(path: &str) -> bool {
    strip_win_device_prefix(path).contains(['*', '?'])
}

fn has_glob_magic(path: &str) -> bool {
    strip_win_device_prefix(path).contains(['*', '?', '[', '{'])
}

/// Follows `read`'s literal-first rule for paths containing `[` or `{` (e.g. `app/[id]/page.tsx`
/// vs `app/{a,b}.ts`): a path with brace/bracket magic is treated as a literal file when it
/// actually exists on disk under `cwd`.
#[allow(clippy::disallowed_methods, reason = "runs only as an interactive-io lane job body (lane proof argument)")]
fn literal_magic_path_exists_sync(_lane: &InLane<InteractiveIo>, cwd: &Path, path: &str) -> bool {
    mixdog_tools::fs::admit_read_path_sync(cwd, path).is_some_and(|p| p.is_file())
}

async fn literal_magic_path_exists(path: &str, restorer: Option<&dyn FileRestorer>) -> bool {
    match restorer {
        Some(restorer) if restorer.reads_disk() => restorer.literal_file_exists(path).await,
        _ => false,
    }
}

fn is_non_text_path(path: &str) -> bool {
    let ext = Path::new(path).extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
    ext.as_deref().is_some_and(|e| NON_TEXT_EXTENSIONS.contains(&e))
}

fn normalize_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains("://") {
        return None;
    }
    let slashed = trimmed.replace('\\', "/");
    let stripped = slashed.strip_prefix("./").unwrap_or(&slashed);
    if stripped.is_empty() {
        return None;
    }
    Some(stripped.to_owned())
}

fn path_to_slash(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn canonical_path_key(path: &str, cwd: Option<&Path>) -> String {
    let resolved = cwd
        .and_then(|base| mixdog_tools::fs::read_root(base, path))
        .map(|p| path_to_slash(&p))
        .unwrap_or_else(|| normalize_path(path).unwrap_or_else(|| path.replace('\\', "/")));
    if cfg!(windows) { resolved.to_ascii_lowercase() } else { resolved }
}

/// Normalizes a path for display in the index and restored headers, preferring
/// cwd-relative form when the path resolves inside `cwd`.
fn display_path_for(raw: &str, cwd: Option<&Path>) -> Option<String> {
    let norm = normalize_path(raw)?;
    if let Some(base) = cwd
        && let Some(resolved) = mixdog_tools::fs::read_root(base, &norm)
    {
        let res_s = path_to_slash(&resolved);
        let base_s = path_to_slash(base);
        let base_trimmed = base_s.trim_end_matches('/');
        if !base_trimmed.is_empty() {
            let head_len = base_trimmed.len();
            let prefix_matches = res_s.as_bytes().get(head_len) == Some(&b'/')
                && if cfg!(windows) { res_s[..head_len].eq_ignore_ascii_case(base_trimmed) } else { &res_s[..head_len] == base_trimmed };
            if prefix_matches {
                let rel = &res_s[base_trimmed.len() + 1..];
                if !rel.is_empty() {
                    return Some(rel.to_owned());
                }
            }
        }
    }
    Some(norm)
}

/// Parses Mixdog's `read` line-coordinate suffixes (`path:100-140`, `path:50`,
/// `path:50:`, `path#L10-L30`, `path#L5`) into `(base_path, optional_window)`.
/// Single-line coordinates (`:50`, `#L5`) yield a 1-line window (`limit: Some(1)`),
/// matching `read`'s `apply_public_coordinate`.
fn parse_path_and_coordinate(raw: &str) -> (String, Option<LineWindow>) {
    let trimmed = raw.trim();
    // `#Lstart` or `#Lstart-Lend` / `#Lstart-end`
    if let Some(hash_idx) = trimmed.rfind('#')
        && hash_idx > 0
    {
        let after = &trimmed[hash_idx + 1..];
        if let Some(rest) = after.strip_prefix('L').or_else(|| after.strip_prefix('l'))
            && let Some(window) = parse_line_range_digits(rest, true)
        {
            return (trimmed[..hash_idx].to_owned(), Some(window));
        }
    }
    // `:start`, `:start:`, or `:start-end` (never splitting Windows drive letter `C:`)
    let no_trailing_colon = trimmed.strip_suffix(':').unwrap_or(trimmed);
    if let Some(colon_idx) = no_trailing_colon.rfind(':')
        && colon_idx > 1
    {
        let after = &no_trailing_colon[colon_idx + 1..];
        if let Some(window) = parse_line_range_digits(after, false) {
            return (no_trailing_colon[..colon_idx].to_owned(), Some(window));
        }
    }
    (trimmed.to_owned(), None)
}

fn parse_line_range_digits(spec: &str, allow_l_prefix_on_end: bool) -> Option<LineWindow> {
    if spec.is_empty() {
        return None;
    }
    if let Some((a, b)) = spec.split_once('-') {
        let b_digits = if allow_l_prefix_on_end { b.strip_prefix('L').or_else(|| b.strip_prefix('l')).unwrap_or(b) } else { b };
        if a.is_empty() || b_digits.is_empty() || !a.chars().all(|c| c.is_ascii_digit()) || !b_digits.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let start = a.parse::<u64>().ok().filter(|&n| n > 0)?;
        let end = b_digits.parse::<u64>().ok().filter(|&n| n >= start)?;
        return Some(LineWindow { offset: Some(start), limit: Some(end.saturating_sub(start).saturating_add(1)), tail: None });
    }
    if !spec.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let start = spec.parse::<u64>().ok().filter(|&n| n > 0)?;
    Some(LineWindow { offset: Some(start), limit: Some(1), tail: None })
}

fn join_base_path(base: Option<&str>, raw_path: &str) -> String {
    let trimmed = raw_path.trim();
    let Some(base) = base.map(str::trim).filter(|s| !s.is_empty()) else {
        return trimmed.to_owned();
    };
    let p = Path::new(trimmed);
    if p.is_absolute() || trimmed.starts_with('/') || trimmed.starts_with('\\') {
        return trimmed.to_owned();
    }
    format!("{}/{}", base.trim_end_matches(['/', '\\']), trimmed.trim_start_matches("./"))
}

struct BatchReadHeaders {
    has_failures: bool,
    all_keys: HashSet<String>,
    ok_keys: HashSet<String>,
}

/// Parses per-entry headers from a Mixdog batch `read` result (`read N...` followed by
/// `\n\n{path}{tag} [{status}]{suffix}` blocks as formatted by `read_batch`).
fn parse_batch_read_headers(result_text: &str, cwd: Option<&Path>) -> Option<BatchReadHeaders> {
    let first_line = result_text.lines().next()?;
    if !first_line.starts_with("read ") {
        return None;
    }
    let has_failures = first_line.contains(" failed)");
    let mut all_keys = HashSet::new();
    let mut ok_keys = HashSet::new();
    for section in result_text.split("\n\n").skip(1) {
        let Some(header) = section.lines().next() else { continue };
        let Some((path, is_ok)) = parse_batch_entry_header(header) else { continue };
        let (clean_path, _) = parse_path_and_coordinate(path);
        if clean_path.is_empty() {
            continue;
        }
        let key = canonical_path_key(&clean_path, cwd);
        all_keys.insert(key.clone());
        if is_ok {
            ok_keys.insert(key);
        }
    }
    Some(BatchReadHeaders { has_failures, all_keys, ok_keys })
}

fn batch_entry_failed(headers: Option<&BatchReadHeaders>, key: &str) -> bool {
    headers.is_some_and(|h| h.has_failures && !h.ok_keys.contains(key))
}

/// The paths a `read` call named with their line windows, and whether it was a batch read.
fn read_targets(args: &Value) -> (Vec<(&str, Option<LineWindow>)>, bool) {
    let base_window = line_window_from_args(args);
    if let Some(entries) = args.get("file_path").and_then(Value::as_array) {
        let targets = entries
            .iter()
            .filter_map(|entry| match entry {
                Value::String(path) => Some((path.as_str(), base_window)),
                Value::Object(obj) => {
                    obj.get("file_path").or_else(|| obj.get("path")).and_then(Value::as_str).map(|path| (path, line_window_from_args(entry).or(base_window)))
                }
                _ => None,
            })
            .collect();
        return (targets, true);
    }
    let single = args.get("file_path").or_else(|| args.get("path")).and_then(Value::as_str);
    (single.map(|path| (path, base_window)).into_iter().collect(), false)
}

/// Whether a `read` path is a glob query rather than one file: a path with brace/bracket magic
/// is a literal file when it exists on disk or the batch result names it.
async fn is_glob_read(
    clean_path: &str,
    key: &str,
    result_text: &str,
    batch_headers: Option<&BatchReadHeaders>,
    cwd: Option<&Path>,
    restorer: Option<&dyn FileRestorer>,
) -> bool {
    if has_wildcard_glob(clean_path) {
        return true;
    }
    if !has_glob_magic(clean_path) {
        return false;
    }
    match batch_headers {
        Some(_) if cwd.is_some() && restorer.is_some() => !literal_magic_path_exists(clean_path, restorer).await,
        Some(headers) => !headers.all_keys.contains(key),
        None => result_text.starts_with("read ") && !literal_magic_path_exists(clean_path, restorer).await,
    }
}

/// Parses `{path}{tag} [{status}]{suffix}` emitted by `read_batch::render_text` / `render_rich`.
fn parse_batch_entry_header(header: &str) -> Option<(&str, bool)> {
    if let Some(path) = mixdog_tools::fs::view_header_path(header) {
        return Some((path, true));
    }
    for (marker, is_ok) in [(" [ok]", true), (" [error]", false), (" [absent]", false)] {
        if let Some((before, after)) = header.rsplit_once(marker) {
            let valid_suffix =
                after.is_empty() || (after.starts_with(" (truncated ") && after.ends_with(')')) || (after.starts_with(" [= entry #") && after.ends_with(']'));
            if !valid_suffix {
                continue;
            }
            let path = strip_batch_mode_tag(before).trim();
            if !path.is_empty() {
                return Some((path, is_ok));
            }
        }
    }
    None
}

/// Strips an optional trailing ` [{mode}]` or ` [{mode} n={val}]` tag added by `Resolved::tag()`.
fn strip_batch_mode_tag(before_status: &str) -> &str {
    let trimmed = before_status.trim_end();
    if let Some(without_close) = trimmed.strip_suffix(']')
        && let Some((head, tag)) = without_close.rsplit_once(" [")
    {
        let mode_word = tag.split_whitespace().next().unwrap_or("");
        if matches!(mode_word, "tail" | "head" | "count" | "summary" | "pages" | "lines") {
            return head;
        }
    }
    trimmed
}

/// Parses bare `path:line:text` lines emitted by `grep` with `context: 0`.
fn parse_bare_grep_line_path(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('[') || trimmed.starts_with('#') {
        return None;
    }
    // Search for `:<digits>:` after byte 2 (skipping Windows drive colon `C:`).
    let bytes = trimmed.as_bytes();
    let mut i = 2usize;
    while i < bytes.len() {
        if bytes[i] == b':' {
            let rest = &trimmed[i + 1..];
            if let Some(next_colon) = rest.find(':')
                && next_colon > 0
                && rest[..next_colon].chars().all(|c| c.is_ascii_digit())
            {
                let path = &trimmed[..i];
                if !path.contains(' ') && (path.contains('/') || path.contains('\\') || path.contains('.')) {
                    return normalize_path(path);
                }
            }
        }
        i += 1;
    }
    None
}

fn looks_truncated_tail_read(text: &str) -> bool {
    text.contains("; offset:")
        || text.contains("for more]")
        || text.contains("[truncated")
        || text.contains("[preview truncated;")
        || text.contains("[preview of ")
        || text.contains("output capped")
}

/// The line number of a `<n>\t<text>` read row.
fn numbered_row(line: &str) -> Option<u64> {
    let (number, _) = line.split_once('\t')?;
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    number.parse().ok()
}

/// The delivered lines of a single-file read: its leading `<n>\t<text>` rows (under the `[path#TAG]` line that names the
/// view), or in a result stored before numbered rows the `[lines start-end]` header on line 1.
fn parse_delivered_lines_header(text: &str) -> Option<LineWindow> {
    let text = match text.split_once('\n') {
        Some((first, rest)) if mixdog_tools::fs::is_view_header(first) => rest,
        _ => text,
    };
    let (start, end) = match text.lines().next()?.trim().strip_prefix("[lines ") {
        Some(rest) => {
            let (a, b) = rest.split([']', ' ', ';']).next()?.split_once('-')?;
            (a.parse::<u64>().ok()?, b.parse::<u64>().ok()?)
        }
        None => {
            let mut rows = text.lines().map_while(numbered_row);
            let start = rows.next()?;
            (start, rows.last().unwrap_or(start))
        }
    };
    if start == 0 || end < start {
        return None;
    }
    Some(LineWindow { offset: Some(start), limit: Some(end.saturating_sub(start).saturating_add(1)), tail: None })
}

/// Whether a read of `window` shows the lines `first` to `last` of a file of `total`.
fn shows_lines(window: Option<LineWindow>, first: u64, last: u64, total: u64) -> bool {
    let Some(window) = window else { return true };
    if let Some(tail) = window.tail {
        return total.saturating_sub(tail) < first;
    }
    let start = window.offset.unwrap_or(1).max(1);
    start <= first && window.limit.is_none_or(|limit| limit == 0 || start.saturating_add(limit - 1) >= last)
}

fn is_compacted_stub_result(msg: &AgentMessage, text: &str) -> bool {
    if msg.compact_stub.is_some() {
        return true;
    }
    let trimmed = js_trim(text);
    trimmed.starts_with("[File read of ")
        || trimmed.starts_with("[Image read of ")
        || trimmed.starts_with("[Repeated ")
        || trimmed.starts_with("[Tool result body omitted")
        || trimmed.starts_with("[duplicate-of")
}

fn message_text(content: &Content) -> String {
    match content {
        Content::Text(t) => t.to_string(),
        Content::Parts(parts) => parts
            .iter()
            .filter_map(|p| match p {
                ContentPart::Text(t, _) => Some(t.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

/// Where a file was last edited: one line the edit wrote, by which the place is found again in the file as it is now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EditedPlace {
    /// The longest line written, which stands in the fewest places of a file; empty where nothing was written.
    line: String,
    /// The lines written beside it, which tell its place from another of the same line.
    above: String,
    below: String,
    /// How many lines of the edit stand before and after it.
    before: u64,
    after: u64,
    /// The line the edit started at when it was last seen.
    near: Option<u64>,
}

impl EditedPlace {
    fn of(written: &[&str], near: Option<u64>) -> Option<Self> {
        let Some(at) = (0..written.len()).filter(|at| !written[*at].trim().is_empty()).min_by_key(|at| std::cmp::Reverse(written[*at].trim().len())) else {
            return near.map(|_| Self { near, ..Self::default() });
        };
        let text = |at: Option<usize>| at.and_then(|at| written.get(at)).map_or_else(String::new, |line| line.trim().chars().take(MAX_ANCHOR_CHARS).collect());
        Some(Self {
            line: text(Some(at)),
            above: text(at.checked_sub(1)),
            below: text(Some(at + 1)),
            before: at as u64,
            after: (written.len() - 1 - at) as u64,
            near,
        })
    }

    /// The first and last line of the edit in `file`: where its line stands, between the lines beside it if it can, nearest to
    /// where it was; else the place it had.
    fn found_in(&self, file: &[&str]) -> Option<(u64, u64)> {
        let total = file.len() as u64;
        let stands = |at: Option<usize>, text: &str| at.and_then(|at| file.get(at)).is_some_and(|line| line.contains(text));
        // A string replaced inside a line is part of it.
        let mut places: Vec<usize> = (0..file.len()).filter(|at| !self.line.is_empty() && file[*at].contains(&self.line)).collect();
        if places.len() > 1 && self.near.is_none() && self.line.len() < MIN_EDITED_LINE_BYTES {
            places.clear();
        }
        let first_of = |at: usize| (at as u64 + 1).saturating_sub(self.before).max(1);
        let found = places.into_iter().min_by_key(|at| {
            let beside = usize::from(stands(at.checked_sub(1), &self.above)) + usize::from(stands(Some(at + 1), &self.below));
            (std::cmp::Reverse(beside), self.near.map_or(0, |near| first_of(*at).abs_diff(near)))
        });
        let first = found.map(first_of).or(self.near)?.min(total);
        (first > 0).then(|| (first, (first + self.before + self.after).min(total)))
    }

    fn to_json(&self) -> Value {
        json!({ "line": self.line, "above": self.above, "below": self.below, "before": self.before, "after": self.after, "near": self.near })
    }

    fn from_json(v: &Value) -> Self {
        let text = |name: &str| v.get(name).and_then(Value::as_str).unwrap_or_default().to_owned();
        let number = |name: &str| v.get(name).and_then(Value::as_u64);
        Self {
            line: text("line"),
            above: text("above"),
            below: text("below"),
            before: number("before").unwrap_or(0),
            after: number("after").unwrap_or(0),
            near: number("near"),
        }
    }
}

/// Whether `tool` is an outside agent's own edit, stored under `<agent>_edit`.
fn is_outside_edit(tool: &str) -> bool {
    tool.ends_with("_edit") && !tool.starts_with("mcp__")
}

/// The last edit of a file.
#[derive(Clone, Debug)]
struct Edit {
    /// `None` where it wrote the whole file.
    place: Option<EditedPlace>,
    /// The id of the call that made it.
    call: String,
    at: usize,
    /// Known only from the previous compaction: the file comes back this once more.
    carried: bool,
}

#[derive(Clone, Debug)]
struct FileEntry {
    path: String,
    modified: bool,
    direct_read: bool,
    window: Option<LineWindow>,
    edit: Option<Edit>,
    last_seen: usize,
    /// When it was last read or edited itself; `None` for one only searches named.
    worked_at: Option<usize>,
    touch_count: usize,
    /// Where the last result about it is recorded, as `archive:line`.
    place: Option<String>,
}

/// Deterministic working-set state extracted from a transcript and any prior
/// [`Source::CompactFileRestore`] row.
#[derive(Clone, Debug, Default)]
pub(super) struct FileRestoreState {
    cwd: Option<PathBuf>,
    files: HashMap<String, FileEntry>,
    /// Commits named in what was dropped, newest first ([`super::dropped_commits`]).
    commits: Vec<String>,
    /// Where the result being recorded is archived, and the call it answers.
    place: Option<String>,
    call: String,
    next_seq: usize,
    had_previous: bool,
    /// Where in the kept tail the steps that show their results whole start.
    whole_from: usize,
}

/// Budget and mode controls for [`FileRestoreState::build`].
#[derive(Clone, Copy, Debug)]
pub(super) struct RestoreOptions {
    /// What the whole message may take.
    pub(super) available_budget: u64,
    /// What the excerpts may take of it, and what one of them may.
    pub(super) excerpt_tokens: u64,
    pub(super) file_tokens: u64,
    /// What the message may take without its excerpts.
    pub(super) index_tokens: u64,
    pub(super) preview: bool,
}

impl FileRestoreState {
    pub(super) async fn extract(
        live: &[AgentMessage],
        previous: Option<&AgentMessage>,
        tail_volatile: &[AgentMessage],
        cwd: Option<&Path>,
        restorer: Option<&dyn FileRestorer>,
        archive_sha256: Option<&str>,
        quoted: bool,
    ) -> Self {
        let restorer = restorer.filter(|r| r.reads_disk());
        let mut state = Self { cwd: cwd.map(Path::to_path_buf), next_seq: 1, ..Self::default() };
        if let Some(prev) = previous {
            state.seed_from_previous(prev);
        }
        // Start live sequence numbers cleanly above any seeded entries.
        state.next_seq = state.next_seq.max(10_000);
        // Beside a summary the steps before the newest are quotes, which the next compaction may leave out: listed as well.
        let whole = if quoted { tail_volatile.iter().rposition(|m| !m.tool_calls().is_empty()).unwrap_or(tail_volatile.len()) } else { 0 };
        state.whole_from = whole;
        let kept_ids = tail_verbatim_tool_call_ids(&tail_volatile[whole..]);
        let mut calls: HashMap<&str, (&str, &Value)> = HashMap::new();
        for (index, msg) in live.iter().enumerate() {
            if msg.role() == Role::Assistant {
                for call in msg.tool_calls() {
                    if !call.id.is_empty() {
                        calls.insert(call.id.as_str(), (call.name.as_str(), &call.arguments));
                    }
                }
                continue;
            }
            if msg.role() != Role::Tool {
                continue;
            }
            let Some(id) = msg.tool_call_id() else { continue };
            let Some(&(tool_name, raw_args)) = calls.get(id) else { continue };
            let failed = msg.tool_kind == Some(ToolKind::Error) || msg.message.is_error;
            // A kept step shows itself what it did, and a patch that failed can still have written some of its files.
            if kept_ids.contains(id) || (failed && tool_name != "apply_patch") {
                continue;
            }
            let result_text = message_text(&msg.message.content);
            // Archived/superseded stubs from an earlier compaction were already recorded into
            // `previous` when they were excluded from `kept_ids`; do not re-count them.
            if state.had_previous && is_compacted_stub_result(msg, &result_text) {
                continue;
            }
            let args = call_arguments(raw_args);
            if state.had_previous && args.get("archived").is_some() {
                state.keep_edits_of(id);
                continue;
            }
            state.place = archive_sha256.map(|sha| format!("{}:{}", sha.chars().take(8).collect::<String>(), index + 1));
            id.clone_into(&mut state.call);
            if tool_name == "apply_patch" {
                state.record_patch(&args, &result_text, failed);
            } else if is_outside_edit(tool_name) {
                match &msg.ui_diff {
                    Some(diff) => state.record_patch(&json!({ "patch": diff }), "", false),
                    None => state.record_edit(&args, ""),
                }
            } else {
                state.record_tool(tool_name, &args, &result_text, restorer).await;
            }
        }
        state
    }

    fn bump_seq(&mut self) -> usize {
        let s = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        s
    }

    pub(super) fn should_emit(&self, replace_conversation: bool, omitted_groups: usize) -> bool {
        let has_content = !self.files.is_empty() || !self.commits.is_empty();
        has_content && (replace_conversation || omitted_groups > 0 || self.had_previous)
    }

    /// Lists the commits in `live` that `kept` lost, ahead of those the previous index listed.
    pub(super) fn list_dropped(&mut self, live: &[AgentMessage], kept: &[AgentMessage]) {
        self.commits = super::dropped_commits::dropped_commits(live, kept, &self.commits);
    }

    fn seed_from_previous(&mut self, prev: &AgentMessage) {
        let Some(meta) = prev.stored.as_ref().and_then(|s| s.get("meta")).and_then(|m| m.get("fileRestore")) else {
            return;
        };
        let Some(obj) = meta.as_object() else { return };
        if let Some(files) = obj.get("files").and_then(Value::as_array) {
            for item in files {
                let Some(raw) = item.get("path").and_then(Value::as_str) else { continue };
                let Some(path) = display_path_for(raw, self.cwd.as_deref()) else { continue };
                if has_wildcard_glob(&path) || is_non_text_path(&path) {
                    continue;
                }
                let key = canonical_path_key(&path, self.cwd.as_deref());
                let seq = self.bump_seq();
                let modified = item.get("modified").and_then(Value::as_bool).unwrap_or(false);
                let direct_read = item.get("directRead").and_then(Value::as_bool).unwrap_or(false);
                let edit = item.get("edit").map(|edit| Edit {
                    place: edit.get("place").filter(|place| place.is_object()).map(EditedPlace::from_json),
                    call: edit.get("call").and_then(Value::as_str).unwrap_or_default().to_owned(),
                    at: edit.get("order").and_then(Value::as_u64).unwrap_or(0) as usize,
                    carried: true,
                });
                self.files.insert(
                    key,
                    FileEntry {
                        path,
                        modified,
                        direct_read,
                        window: LineWindow::from_json(item.get("window")),
                        edit,
                        last_seen: seq,
                        worked_at: (modified || direct_read).then_some(seq),
                        touch_count: 1,
                        place: item.get("place").and_then(Value::as_str).map(str::to_owned),
                    },
                );
            }
        }
        if let Some(names) = obj.get("names").and_then(Value::as_array) {
            // Up to 1.5.10 paths, branches and task ids stood among them.
            self.commits = names.iter().filter_map(Value::as_str).filter(|name| super::dropped_commits::is_commit(name)).map(str::to_owned).collect();
        }
        self.had_previous = !self.files.is_empty() || !self.commits.is_empty();
    }

    fn touch_file(&mut self, raw_path: &str, modified: bool, direct_read: bool, window: Option<LineWindow>) {
        let Some(path) = display_path_for(raw_path, self.cwd.as_deref()) else { return };
        if has_wildcard_glob(&path) || is_non_text_path(&path) {
            return;
        }
        let key = canonical_path_key(&path, self.cwd.as_deref());
        let seq = self.bump_seq();
        let place = self.place.clone();
        let entry = self.files.entry(key).or_insert_with(|| FileEntry {
            path: String::new(),
            modified: false,
            direct_read: false,
            window: None,
            edit: None,
            last_seen: 0,
            worked_at: None,
            touch_count: 0,
            place: None,
        });
        entry.path = path;
        entry.modified |= modified;
        entry.direct_read |= direct_read;
        if direct_read {
            entry.window = window;
        }
        if modified || direct_read {
            entry.worked_at = Some(seq);
        }
        entry.last_seen = seq;
        entry.touch_count += 1;
        entry.place = place.or(entry.place.take());
    }

    fn note_edit(&mut self, raw_path: &str, place: Option<EditedPlace>) {
        let at = self.bump_seq();
        if let Some(entry) = self.files.get_mut(&canonical_path_key(raw_path, self.cwd.as_deref())) {
            entry.edit = Some(Edit { place, call: self.call.clone(), at, carried: false });
        }
    }

    /// `call` is still quoted, cut: its edits are those the previous compaction recorded, in their place among the others.
    fn keep_edits_of(&mut self, call: &str) {
        let mut kept: Vec<&mut FileEntry> = self.files.values_mut().filter(|file| file.edit.as_ref().is_some_and(|edit| edit.call == call)).collect();
        kept.sort_by_key(|file| file.edit.as_ref().map(|edit| edit.at));
        for file in kept {
            file.last_seen = self.next_seq;
            if let Some(edit) = &mut file.edit {
                (edit.at, edit.carried) = (self.next_seq, false);
            }
            self.next_seq += 1;
        }
    }

    fn forget_file(&mut self, raw_path: &str) -> Option<FileEntry> {
        self.files.remove(&canonical_path_key(raw_path, self.cwd.as_deref()))
    }

    /// The file at `from` is at `to` now, with what is known of it.
    fn move_file(&mut self, from: &str, to: &str) {
        let was = self.forget_file(from);
        self.touch_file(to, true, false, None);
        if let (Some(was), Some(entry)) = (was, self.files.get_mut(&canonical_path_key(to, self.cwd.as_deref()))) {
            entry.direct_read |= was.direct_read;
            entry.edit = was.edit;
        }
    }

    fn record_edit(&mut self, args: &Value, result_text: &str) {
        let Some(path) = EDITED_FILE_KEYS.iter().find_map(|key| args.get(*key)).and_then(Value::as_str) else { return };
        match (args.get("op").and_then(Value::as_str), args.get("to").and_then(Value::as_str)) {
            (Some("delete"), _) => drop(self.forget_file(path)),
            (Some("move"), Some(to)) => self.move_file(path, to),
            _ => {
                self.touch_file(path, true, false, None);
                self.note_edit(path, written_place(args, result_text));
            }
        }
    }

    /// Of a patch that `failed` in part, only the files its answer says were written.
    fn record_patch(&mut self, args: &Value, result_text: &str, failed: bool) {
        if args.get("dry_run").and_then(Value::as_bool) == Some(true) {
            return;
        }
        let base_path = args.get("base_path").and_then(Value::as_str);
        let patch = args.get("patch").or_else(|| args.get("input")).and_then(Value::as_str).unwrap_or_default();
        let cwd = self.cwd.clone();
        let key = |path: &str| canonical_path_key(path, cwd.as_deref());
        let committed: HashSet<String> = committed_files(result_text).into_iter().map(|path| key(&join_base_path(base_path, path))).collect();
        for section in patch_sections(patch) {
            let path = join_base_path(base_path, section.path);
            let now = section.moved_to.map_or_else(|| path.clone(), |to| join_base_path(base_path, to));
            if failed && !committed.contains(&key(&now)) {
                continue;
            }
            if section.op == PatchOp::Delete {
                self.forget_file(&path);
                continue;
            }
            if section.moved_to.is_some() {
                self.move_file(&path, &now);
            } else {
                self.touch_file(&now, true, false, None);
            }
            let place = EditedPlace::of(&section.written, section.near);
            if section.op == PatchOp::Add || place.is_some() {
                self.note_edit(&now, place);
            }
        }
    }

    async fn record_tool(&mut self, tool: &str, args: &Value, result_text: &str, restorer: Option<&dyn FileRestorer>) {
        match tool {
            "edit" | "write" => self.record_edit(args, result_text),
            "read" => self.record_read(args, result_text, restorer).await,
            "grep" => self.record_grep(args, result_text),
            "code_graph" => self.record_code_graph(args, result_text),
            _ => {}
        }
    }

    async fn record_single_read(
        &mut self,
        raw: &str,
        explicit_window: Option<LineWindow>,
        result_text: &str,
        batch_headers: Option<&BatchReadHeaders>,
        restorer: Option<&dyn FileRestorer>,
    ) {
        let (clean_path, coord_window) = parse_path_and_coordinate(raw);
        let key = canonical_path_key(&clean_path, self.cwd.as_deref());
        if is_glob_read(&clean_path, &key, result_text, batch_headers, self.cwd.as_deref(), restorer).await {
            return;
        }
        if batch_entry_failed(batch_headers, &key) {
            return;
        }
        let window = explicit_window.or(coord_window);
        self.touch_file(&clean_path, false, true, window);
    }

    async fn record_read(&mut self, args: &Value, result_text: &str, restorer: Option<&dyn FileRestorer>) {
        let (targets, batch) = read_targets(args);
        let batch_headers = if batch { parse_batch_read_headers(result_text, self.cwd.as_deref()) } else { None };
        for (path, window) in targets {
            self.record_single_read(path, window, result_text, batch_headers.as_ref(), restorer).await;
        }
    }

    fn record_grep(&mut self, args: &Value, result_text: &str) {
        if stringify_arg(args.get("pattern")).is_none() {
            return;
        }
        let mode = args.get("mode").and_then(Value::as_str).unwrap_or("content");
        for path in grep_files(result_text, mode, args.get("path")) {
            self.touch_file(&path, false, false, None);
        }
        if let Some(path_arg) = args.get("path").and_then(Value::as_str)
            && Path::new(path_arg).extension().is_some()
        {
            self.touch_file(path_arg, false, false, None);
        }
    }

    fn record_code_graph(&mut self, args: &Value, result_text: &str) {
        let named = match args.get("files") {
            Some(Value::String(path)) => vec![path.as_str()],
            Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).collect(),
            _ => Vec::new(),
        };
        for path in named.into_iter().filter_map(normalize_path) {
            self.touch_file(&path, false, false, None);
        }
        for path in result_text.lines().take(60).filter_map(parse_grep_header_path) {
            self.touch_file(&path, false, false, None);
        }
    }

    /// Builds a single synthetic [`Source::CompactFileRestore`] message carrying the index and, when `restorer` reads the
    /// disk, fresh excerpts of the files edited last whose edit `tail_volatile` does not show.
    pub(super) async fn build(
        mut self,
        tail_volatile: &[AgentMessage],
        restorer: Option<&dyn FileRestorer>,
        redactor: &dyn Redactor,
        meter: &MessageMeter<'_>,
        opts: RestoreOptions,
    ) -> Option<AgentMessage> {
        if opts.available_budget == 0 {
            return None;
        }
        let mut excerpts: Vec<String> = Vec::new();
        if !opts.preview
            && let Some(restorer) = restorer.filter(|r| r.reads_disk())
        {
            excerpts = self.excerpts(tail_volatile, restorer, meter, opts).await;
        }
        let (mut files, mut commits) = self.listed();
        let message = |files: &[&FileEntry], commits: &[&str], excerpts: &[String]| {
            let index = redact_raw_secret_string(&render_index(files, commits));
            assemble_restore_message(&index, excerpts, &persisted_index(files, commits), redactor)
        };
        while meter.compact_message(&message(&files, &commits, &[])) > opts.index_tokens && files.len() + commits.len() > 1 {
            drop_least(&mut files, &mut commits);
        }
        // The excerpts go first where the message does not fit, then the rows of the index.
        while !files.is_empty() || !commits.is_empty() {
            let msg = message(&files, &commits, &excerpts);
            if meter.compact_message(&msg) <= opts.available_budget {
                return Some(msg);
            }
            if excerpts.pop().is_none() {
                drop_least(&mut files, &mut commits);
            }
        }
        None
    }

    /// The files edited last, as they are on disk around their last edit. A file worked on that is gone from the disk goes
    /// from the index too.
    async fn excerpts(&mut self, tail_volatile: &[AgentMessage], restorer: &dyn FileRestorer, meter: &MessageMeter<'_>, opts: RestoreOptions) -> Vec<String> {
        let whole = &tail_volatile[self.whole_from.min(tail_volatile.len())..];
        let visible_in_tail = tail_visible_read_windows(whole, self.cwd.as_deref(), Some(restorer)).await;
        let mut worked: Vec<(String, FileEntry)> =
            self.files.iter().filter(|(_, entry)| entry.worked_at.is_some()).map(|(key, entry)| (key.clone(), entry.clone())).collect();
        let edited_at = |entry: &FileEntry| entry.edit.as_ref().map(|edit| edit.at);
        worked.sort_by(|(_, a), (_, b)| edited_at(b).cmp(&edited_at(a)).then(b.worked_at.cmp(&a.worked_at)).then_with(|| a.path.cmp(&b.path)));

        let mut excerpts: Vec<String> = Vec::new();
        let mut left = opts.excerpt_tokens;
        for (key, entry) in worked.into_iter().take(MAX_DISK_READ_ATTEMPTS) {
            let cap = left.min(opts.file_tokens);
            let edit = entry.edit.filter(|_| excerpts.len() < MAX_RESTORED_FILES && cap >= MIN_EXCERPT_TOKENS);
            // No token is more than four characters: what fits `cap` is read whole.
            let max_chars = edit.as_ref().map_or(0, |_| cap as usize * 4);
            let mut slice = match restorer.read_slice(&entry.path, edit.as_ref().and_then(|edit| edit.place.as_ref()), max_chars).await {
                DiskReadOutcome::Deleted => {
                    self.files.remove(&key);
                    continue;
                }
                DiskReadOutcome::Unavailable => continue,
                DiskReadOutcome::Content(slice) => slice,
            };
            if let (Some((first, _)), Some(place)) =
                (slice.edited, self.files.get_mut(&key).and_then(|kept| kept.edit.as_mut()).and_then(|edit| edit.place.as_mut()))
            {
                place.near = Some(first);
            }
            let (first, last) = slice.edited.unwrap_or((slice.start_line, slice.end_line));
            if visible_in_tail.get(&key).is_some_and(|windows| windows.iter().any(|window| shows_lines(*window, first, last, slice.total_lines))) {
                continue;
            }
            let lines = slice.body.split('\n').count();
            slice.body = redact_raw_secret_string(&slice.body);
            // A secret of several lines was in it: its lines are no longer where the numbers say.
            if slice.body.split('\n').count() != lines {
                continue;
            }
            let cost = |slice: &DiskFileSlice| meter.text_tokens_of(&format_excerpt(&entry.path, slice));
            let Some(slice) = shortened(slice, |slice| cost(slice) <= cap) else { continue };
            left -= cost(&slice);
            excerpts.push(format_excerpt(&entry.path, &slice));
        }
        excerpts
    }

    /// What the index can list, by what is worth most first: the files edited, those read, those only searches named; and the
    /// commits.
    fn listed(&self) -> (Vec<&FileEntry>, Vec<&str>) {
        let mut modified: Vec<&FileEntry> = self.files.values().filter(|f| f.modified).collect();
        modified.sort_by(|a, b| b.last_seen.cmp(&a.last_seen).then_with(|| a.path.cmp(&b.path)));
        modified.truncate(6);

        let mut read_files: Vec<&FileEntry> = self.files.values().filter(|f| !f.modified).collect();
        read_files.sort_by(|a, b| {
            b.direct_read
                .cmp(&a.direct_read)
                .then_with(|| b.last_seen.cmp(&a.last_seen))
                .then_with(|| b.touch_count.cmp(&a.touch_count))
                .then_with(|| a.path.cmp(&b.path))
        });
        read_files.truncate(MAX_INDEX_FILES.saturating_sub(modified.len()));
        modified.extend(read_files);
        (modified, self.commits.iter().map(String::as_str).collect())
    }
}

/// Drops the row the next step misses least: a file only searches named, then the oldest of the files or of the commits,
/// whichever there are more of.
fn drop_least(files: &mut Vec<&FileEntry>, commits: &mut Vec<&str>) {
    if files.len() > commits.len() || files.last().is_some_and(|file| !file.modified && !file.direct_read) {
        files.pop();
    } else {
        commits.pop();
    }
}

fn render_index(files: &[&FileEntry], commits: &[&str]) -> String {
    let placed = |f: &FileEntry| f.place.as_ref().map_or_else(String::new, |place| format!(" @{place}"));
    let (modified, read_files): (Vec<&FileEntry>, Vec<&FileEntry>) = files.iter().copied().partition(|f| f.modified);
    let mut lines: Vec<String> = Vec::new();
    if !files.is_empty() {
        lines.push("What these files hold is here only where <restored-files> or a step below shows it: read what else you need.".to_owned());
    }
    if files.iter().any(|f| f.place.is_some()) {
        lines.push("@archive:line is where the last result about a file is recorded.".to_owned());
    }
    if !modified.is_empty() {
        lines.push("Modified files:".to_owned());
        lines.extend(modified.iter().map(|f| format!("- `{}`{}", f.path, placed(f))));
    }
    if !read_files.is_empty() {
        lines.push("Read / referenced files:".to_owned());
        lines.extend(read_files.iter().map(|f| {
            let range = f.window.and_then(LineWindow::format_range).map_or_else(String::new, |range| format!(" ({range})"));
            format!("- `{}`{range}{}", f.path, placed(f))
        }));
    }
    if !commits.is_empty() {
        lines.push(format!("Also named in the dropped history, newest first: {}", commits.join(", ")));
    }
    lines.join("\n")
}

/// What the next compaction reads of the index.
fn persisted_index(files: &[&FileEntry], commits: &[&str]) -> Value {
    // Oldest first, so that reading it again keeps the order.
    let mut files = files.to_vec();
    files.sort_by_key(|f| f.last_seen);
    let mut edits: Vec<usize> = files.iter().filter_map(|f| f.edit.as_ref()).map(|edit| edit.at).collect();
    edits.sort_unstable();
    let files: Vec<Value> = files
        .into_iter()
        .map(|f| {
            let mut o = Map::new();
            o.insert("path".into(), json!(f.path));
            o.insert("modified".into(), json!(f.modified));
            o.insert("directRead".into(), json!(f.direct_read));
            if let Some(edit) = f.edit.as_ref().filter(|edit| !edit.carried) {
                let order = edits.iter().position(|at| *at == edit.at);
                o.insert("edit".into(), json!({ "order": order, "call": edit.call, "place": edit.place.as_ref().map(EditedPlace::to_json) }));
            }
            if let Some(w) = f.window {
                o.insert("window".into(), w.to_json());
            }
            if let Some(place) = &f.place {
                o.insert("place".into(), json!(place));
            }
            Value::Object(o)
        })
        .collect();
    json!({ "files": files, "names": commits })
}

fn format_excerpt(path: &str, slice: &DiskFileSlice) -> String {
    let header = if slice.total_lines == 0 {
        format!("### {path} [empty file]")
    } else {
        format!("### {path} [lines {}-{} of {}]", slice.start_line, slice.end_line, slice.total_lines)
    };
    if slice.body.is_empty() {
        return header;
    }
    if slice.cut || slice.end_line < slice.total_lines {
        let next = slice.end_line + u64::from(!slice.cut);
        format!("{header}\n{}\n[truncated at restore cap; use `read` with offset:{next} if needed]", slice.body)
    } else {
        format!("{header}\n{}", slice.body)
    }
}

/// The most of `slice` that `fits`: all of it, else its last edit (its first line where that is unknown) and as many lines
/// around it, else that edit from its start, else the start of its one line.
fn shortened(slice: DiskFileSlice, fits: impl Fn(&DiskFileSlice) -> bool) -> Option<DiskFileSlice> {
    if fits(&slice) {
        return Some(slice);
    }
    if slice.total_lines == 0 {
        return None;
    }
    let lines: Vec<&str> = slice.body.split('\n').collect();
    let (start, end) = (slice.start_line, slice.end_line);
    let (first, last) = slice.edited.map_or((start, start), |(first, last)| (first.clamp(start, end), last.clamp(start, end)));
    let part = |first: u64, last: u64| {
        let body = lines[(first - start) as usize..=(last - start) as usize].join("\n");
        DiskFileSlice { start_line: first, end_line: last, body, ..slice }
    };
    let line = lines[(first - start) as usize];
    let around = |more: u64| part(first.saturating_sub(more).max(start), last.saturating_add(more).min(end));
    let from_first = |more: u64| part(first, first + more);
    let begun = |chars: u64| DiskFileSlice { start_line: first, end_line: first, body: line.chars().take(chars as usize).collect(), cut: true, ..slice };
    let largest = |most: u64, piece: &dyn Fn(u64) -> DiskFileSlice| {
        let (mut kept, mut lo, mut hi) = (Some(piece(0)).filter(&fits)?, 0, most);
        while lo < hi {
            let mid = lo + (hi - lo).div_ceil(2);
            let more = piece(mid);
            if fits(&more) {
                (kept, lo) = (more, mid);
            } else {
                hi = mid - 1;
            }
        }
        Some(kept)
    };
    largest(end - start, &around)
        .or_else(|| largest(last - first, &from_first))
        .or_else(|| largest(line.chars().count() as u64, &begun).filter(|begun| !begun.body.is_empty()))
}

fn assemble_restore_message(index_text: &str, excerpts: &[String], persisted_meta: &Value, redactor: &dyn Redactor) -> AgentMessage {
    let mut sections: Vec<String> = Vec::new();
    if !index_text.is_empty() {
        sections.push(format!("<compacted-exploration-index>\n{index_text}\n</compacted-exploration-index>"));
    }
    if !excerpts.is_empty() {
        sections
            .push(format!("<restored-files>\nRecently used files, as they were on disk at the compaction:\n\n{}\n</restored-files>", excerpts.join("\n\n")));
    }
    let text = format!("<system-reminder>\n{}\n</system-reminder>", sections.join("\n\n"));
    let meta = json!({
        "source": "compact-file-restore",
        "synthetic": true,
        "fileRestore": persisted_meta,
    });
    let row = json!({ "role": "user", "content": text, "meta": meta });
    let redacted = redactor.redact(vec![row]).into_iter().next().expect("redactor preserves row");
    crate::message_row::message_of(&redacted).expect("compact file restore row")
}

/// Tool-call ids whose results survived verbatim (not superseded or archived) in `tail_volatile`.
fn tail_verbatim_tool_call_ids(tail: &[AgentMessage]) -> HashSet<&str> {
    tail.iter()
        .filter(|msg| msg.role() == Role::Tool && !is_compacted_stub_result(msg, &message_text(&msg.message.content)))
        .filter_map(AgentMessage::tool_call_id)
        .collect()
}

struct TailReadEntry<'a> {
    raw: &'a str,
    explicit_window: Option<LineWindow>,
    result_text: &'a str,
    is_batch_arg: bool,
    batch_headers: Option<&'a BatchReadHeaders>,
}

async fn record_tail_visible(
    visible: &mut HashMap<String, Vec<Option<LineWindow>>>,
    entry: TailReadEntry<'_>,
    cwd: Option<&Path>,
    restorer: Option<&dyn FileRestorer>,
) {
    let (clean, coord_window) = parse_path_and_coordinate(entry.raw);
    let Some(norm) = normalize_path(&clean) else { return };
    let key = canonical_path_key(&norm, cwd);
    if is_glob_read(&clean, &key, entry.result_text, entry.batch_headers, cwd, restorer).await || batch_entry_failed(entry.batch_headers, &key) {
        return;
    }
    let mut win = entry.explicit_window.or(coord_window);
    if !entry.is_batch_arg && looks_truncated_tail_read(entry.result_text) {
        if let Some(delivered) = parse_delivered_lines_header(entry.result_text) {
            win = Some(delivered);
        } else if win.is_some_and(|w| w.tail.is_some()) {
            return;
        } else {
            // Truncated forward read without a parseable `[lines a-b]` header still shows
            // its delivered prefix starting at `start`, preventing duplicate unbounded restore.
            let start = win.and_then(|w| w.offset).unwrap_or(1).max(1);
            win = Some(LineWindow { offset: Some(start), limit: Some(1), tail: None });
        }
    }
    visible.entry(key).or_default().push(win);
}

/// Collects canonical file keys and their delivered line windows whose content is
/// already present verbatim in `tail_volatile` via a non-error, non-superseded,
/// non-archived `read` result.
async fn tail_visible_read_windows(tail: &[AgentMessage], cwd: Option<&Path>, restorer: Option<&dyn FileRestorer>) -> HashMap<String, Vec<Option<LineWindow>>> {
    let mut calls: HashMap<&str, (&str, &Value)> = HashMap::new();
    for msg in tail {
        if msg.role() == Role::Assistant {
            for call in msg.tool_calls() {
                if !call.id.is_empty() {
                    calls.insert(call.id.as_str(), (call.name.as_str(), &call.arguments));
                }
            }
        }
    }
    let mut visible: HashMap<String, Vec<Option<LineWindow>>> = HashMap::new();
    for msg in tail {
        if msg.role() != Role::Tool || msg.tool_kind == Some(ToolKind::Error) || msg.message.is_error || msg.compact_stub.is_some() {
            continue;
        }
        let Some(id) = msg.tool_call_id() else { continue };
        let Some(&(tool, raw_args)) = calls.get(id) else { continue };
        if tool != "read" {
            continue;
        }
        let text = message_text(&msg.message.content);
        let trimmed = js_trim(&text);
        if trimmed.is_empty() || is_compacted_stub_result(msg, trimmed) {
            continue;
        }
        let args = call_arguments(raw_args);
        let (targets, is_batch_arg) = read_targets(&args);
        let batch_headers = if is_batch_arg { parse_batch_read_headers(&text, cwd) } else { None };
        for (raw, explicit_window) in targets {
            record_tail_visible(
                &mut visible,
                TailReadEntry { raw, explicit_window, result_text: &text, is_batch_arg, batch_headers: batch_headers.as_ref() },
                cwd,
                restorer,
            )
            .await;
        }
    }
    visible
}

fn line_window_from_args(args: &Value) -> Option<LineWindow> {
    let w = LineWindow {
        offset: args.get("offset").and_then(Value::as_u64),
        limit: args.get("limit").and_then(Value::as_u64),
        tail: args.get("tail").and_then(Value::as_u64),
    };
    (!w.is_empty()).then_some(w)
}

/// Where an `edit` or `write` call wrote last; `None` where it wrote the whole file or says nothing to find the place by.
fn written_place(args: &Value, result_text: &str) -> Option<EditedPlace> {
    let text = |of: &Value, keys: [&str; 3]| keys.iter().find_map(|key| of.get(*key).and_then(Value::as_str)).unwrap_or_default().to_owned();
    let place = |item: &Value| {
        let number = |key: &str| item.get(key).and_then(Value::as_u64);
        let first = item.get("lines").and_then(|lines| lines.get(0).unwrap_or(lines).as_u64());
        let near = first.or_else(|| number("before")).or_else(|| number("after").map(|n| n + 1));
        EditedPlace::of(&text(item, ["text", "new_string", "new_str"]).lines().collect::<Vec<_>>(), near)
    };
    let mut place = match args.get("edits").and_then(Value::as_array) {
        Some(items) => items.iter().rev().find_map(place)?,
        None if text(args, ["old_string", "old_str", ""]).is_empty() => return None,
        None => place(args)?,
    };
    // The numbers of the call are those before it, those of the answer's rows the ones after it.
    if let Some(near) = place.near.filter(|_| !place.line.is_empty()) {
        let shown = result_text.lines().filter(|row| row.contains(&place.line)).filter_map(numbered_row);
        place.near = shown.map(|number| number.saturating_sub(place.before).max(1)).min_by_key(|first| first.abs_diff(near)).or(Some(near));
    }
    Some(place)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PatchOp {
    Update,
    Add,
    Delete,
}

/// One file's section of an `apply_patch` call or of a unified diff.
struct PatchSection<'a> {
    op: PatchOp,
    path: &'a str,
    moved_to: Option<&'a str>,
    /// The new side of its last hunk, and the line the hunk says it starts at.
    written: Vec<&'a str>,
    near: Option<u64>,
}

fn patch_sections(patch: &str) -> Vec<PatchSection<'_>> {
    let mut sections: Vec<PatchSection<'_>> = Vec::new();
    for line in patch.lines() {
        let opened =
            [("*** Update File: ", PatchOp::Update), ("*** Add File: ", PatchOp::Add), ("*** Delete File: ", PatchOp::Delete), ("+++ b/", PatchOp::Update)]
                .into_iter()
                .find_map(|(lead, op)| Some((op, line.strip_prefix(lead)?)));
        if let Some((op, path)) = opened {
            sections.push(PatchSection { op, path: path.trim(), moved_to: None, written: Vec::new(), near: None });
            continue;
        }
        let Some(section) = sections.last_mut() else { continue };
        if let Some(to) = line.strip_prefix("*** Move to: ") {
            section.moved_to = Some(to.trim());
        } else if let Some(hunk) = line.strip_prefix("@@") {
            let numbers = hunk.trim_start().strip_prefix('-').and_then(|ranges| ranges.split_once(" +"));
            section.near = numbers.and_then(|(_, new)| new.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok());
            section.written.clear();
        } else if section.op == PatchOp::Update
            && let Some(written) = line.strip_prefix(['+', ' ']).or_else(|| line.is_empty().then_some(line))
        {
            section.written.push(written);
        }
    }
    sections
}

/// The files a patch that failed in part wrote all the same, as its answer lists them.
fn committed_files(answer: &str) -> Vec<&str> {
    let told = answer.lines().take_while(|line| !line.starts_with("--- failed section: ") && !line.starts_with("--- rejected file "));
    let rows = told.filter_map(|line| line.trim_start().strip_prefix("OK "));
    rows.filter_map(|row| match row.split_once(" (renamed from ") {
        Some((to, _)) => Some(to),
        None => ["Modify ", "Create ", "Delete "].iter().find_map(|kind| row.strip_prefix(kind)).map(|rest| rest.split(" — ").next().unwrap_or(rest)),
    })
    .collect()
}

fn stringify_arg(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
        Value::Array(items) => {
            let joined: Vec<&str> = items.iter().filter_map(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).collect();
            (!joined.is_empty()).then(|| joined.join(", "))
        }
        _ => None,
    }
}

/// Parses `# path/to/file.rs:42 [lines 41-43]` headers emitted by Mixdog's `grep` / `code_graph`.
fn parse_grep_header_path(line: &str) -> Option<String> {
    let rest = line.strip_prefix("# ")?;
    let before_bracket = rest.split(" [").next().unwrap_or(rest).trim();
    // Strip trailing `:line` (preserving Windows drive colons like `C:/...`).
    let path_part = match before_bracket.rfind(':') {
        Some(idx) if idx > 2 && before_bracket[idx + 1..].chars().all(|c| c.is_ascii_digit()) && !before_bracket[idx + 1..].is_empty() => {
            &before_bracket[..idx]
        }
        _ => before_bracket,
    };
    if path_part.contains(' ') || (!path_part.contains('/') && !path_part.contains('\\') && !path_part.contains('.')) {
        return None;
    }
    normalize_path(path_part)
}

/// `# path [2/26 hits, rest offset:2]` of a grep page cut to the first lines of each file, or `[2/26 hits…]` alone under
/// the section of one file: the file it names.
fn parse_grep_hit_count(line: &str) -> Option<Option<&str>> {
    let (path, note) = match line.strip_prefix("# ") {
        Some(rest) => rest.rsplit_once(" [").map(|(path, note)| (Some(path), note))?,
        None => (None, line.strip_prefix('[')?),
    };
    let (count, tail) = note.split_once(" hits")?;
    let counts = count.split('/').all(|n| n.trim_end_matches('+').parse::<usize>().is_ok());
    (counts && (tail == "]" || tail.starts_with(", rest offset:"))).then_some(path)
}

/// The first files a grep answer names. Its rows without a path are of the file named above them: a group's path line, the
/// `# grep <path>` line of a section, or the call's one `scope`.
fn grep_files(text: &str, mode: &str, scope: Option<&Value>) -> Vec<String> {
    let mut files: Vec<String> = Vec::new();
    let mut found = |path: Option<String>| {
        if let Some(path) = path
            && files.len() < MAX_GREP_FILES_PER_CALL
            && !files.contains(&path)
        {
            files.push(path);
        }
    };
    let mut owner = match scope {
        Some(Value::String(path)) => normalize_path(path),
        Some(Value::Array(paths)) if paths.len() == 1 => paths[0].as_str().and_then(normalize_path),
        _ => None,
    };
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        if let Some(section) = line.strip_prefix("# grep ") {
            owner = if section.contains("pattern:") { None } else { normalize_path(section) };
        } else if let Some(path) = parse_grep_hit_count(line) {
            found(path.map_or_else(|| owner.clone(), normalize_path));
            owner = None;
        } else if let Some(path) = parse_grep_header_path(line) {
            found(Some(path));
            owner = None;
        } else if line.starts_with("# :") && line.contains(" [lines ") && line.ends_with(']') {
            owner = None;
        } else if mode == "files" {
            let trimmed = line.trim();
            if !trimmed.is_empty() && !trimmed.starts_with(['[', '#']) && !trimmed.starts_with("No matches") && !trimmed.starts_with("(no matches") {
                found(normalize_path(trimmed));
            }
        } else if numbered_row(line).is_some() {
            found(owner.clone());
        } else if !line.is_empty() && !line.starts_with(['#', '[']) && lines.peek().is_some_and(|next| numbered_row(next).is_some()) {
            let path = line.strip_suffix(" hits)").and_then(|head| head.rsplit_once(" (")).map_or(line, |(path, _)| path);
            owner = normalize_path(path);
        } else {
            found(parse_bare_grep_line_path(line));
        }
    }
    files
}

#[cfg(test)]
mod grep_index_tests {
    use serde_json::json;

    use super::*;

    /// Each text is one the `grep` tool writes for the call; the index names its files.
    #[test]
    fn the_index_names_the_files_of_every_shape_of_a_grep_answer() {
        let several = json!(["src/a.rs", "lib"]);
        let one = json!("src/a.rs");
        for (text, scope, files) in [
            ("# grep src/a.rs\n3\tx\n9\tx\n\n# grep lib\nlib/b.rs (2 hits)\n1\tx\n2\tx\nlib/c.rs\n7\tx", &several, vec!["src/a.rs", "lib/b.rs", "lib/c.rs"]),
            ("# grep src/a.rs\n3\tx\n\n(no matches) paths=[\"lib\"]", &several, vec!["src/a.rs"]),
            (
                "# grep src/a.rs\n[26 matches in 1 files, too long to show whole]\n[2/26 hits, rest offset:2]\n3\tx\n9\tx\n\n# grep lib\n[4 matches in 1 files, too long]\n# lib/b.rs [1/4 hits, rest offset:1]\n1\tx",
                &several,
                vec!["src/a.rs", "lib/b.rs"],
            ),
            ("# grep src/a.rs\n# src/a.rs:3 [lines 2-4]\n2\ty\n3\tx\n4\ty\n# :9 [lines 9-9]\n9\tx", &several, vec!["src/a.rs"]),
            ("# grep src/a.rs pattern:\"x\"\nsrc/a.rs:3:x\n\n# grep lib pattern:\"x\"\nlib/b.rs:1:x", &several, vec!["src/a.rs", "lib/b.rs"]),
            ("3\tx\n9\tx", &one, vec!["src/a.rs"]),
        ] {
            assert_eq!(grep_files(text, "content", Some(scope)), files, "{text}");
        }
        assert_eq!(grep_files("# grep lib\nlib/b.rs\n\n(no matches) paths=[\"src\"]", "files", Some(&several)), ["lib/b.rs"]);
    }
}

#[cfg(test)]
mod edit_tests {
    use serde_json::json;

    use super::*;

    fn file(lines: impl IntoIterator<Item = String>) -> String {
        lines.into_iter().collect::<Vec<_>>().join("\n")
    }

    /// What an edit of `text` by `args` shows, in room for `max_chars`.
    fn shown(text: &str, args: &Value, max_chars: usize) -> DiskFileSlice {
        slice_around(text, written_place(args, "").as_ref(), max_chars).expect("a slice")
    }

    /// Defect caught: an excerpt cut to its first lines left out the edited line itself.
    #[test]
    fn the_edited_lines_stay_however_little_room_there_is() {
        let text =
            file((1..=2_000).map(|n| if n == 1_200 { "    let edited = the_new_call();".to_owned() } else { format!("    let value_{n} = compute({n});") }));
        let args = json!({ "file_path": "a.rs", "edits": [{ "lines": [1_198], "text": "    let edited = the_new_call();" }] });
        for room in [40, 100, 1_000, 20_000] {
            let slice = shown(&text, &args, room);
            assert!(slice.body.contains("the_new_call()") && slice.body.len() < room, "{room}: {slice:?}");
            assert!(slice.start_line <= 1_200 && slice.end_line >= 1_200);
        }
        // An edit longer than the room is shown from its start.
        let long = json!({ "file_path": "a.rs", "old_string": "x", "new_string": file((500..=900).map(|n| format!("    let value_{n} = compute({n});"))) });
        assert_eq!(shown(&text, &long, 1_000).start_line, 500);
    }

    /// Defect caught: after a short replacement, a deletion or a formatter the file did not come back, although all of it fits.
    #[test]
    fn an_edit_that_is_hard_to_find_still_brings_the_file_back() {
        let by_text = |new: &str| json!({ "old_string": "what stood there", "new_string": new });
        let small = "a = 1;\nb = 2;\nb = 2;";
        for new in ["b = 2;", "", "let gone = since_the_formatter_ran( 1 );"] {
            assert_eq!(shown(small, &by_text(new), 100).body, small, "{new}");
        }
        let long = file((1..=900).map(|n| if n == 700 { "x = 7;".to_owned() } else { format!("line {n}") }));
        let hit = shown(&long, &by_text("x = 7;"), 200);
        assert!(hit.start_line > 600 && hit.body.contains("x = 7;"), "a short line that stands once is found: {hit:?}");
        for lost in ["line", "", "let gone = since_the_formatter_ran( 1 );"] {
            assert_eq!(shown(&long, &by_text(lost), 200).start_line, 1, "{lost}: without a place its start");
        }
        let deleted = shown(&long, &json!({ "edits": [{ "lines": [500, 510], "text": "" }] }), 200);
        assert!(deleted.start_line < 500 && deleted.end_line > 500, "{deleted:?}");
    }

    /// Defect caught: a line longer than the room was dropped without a word.
    #[test]
    fn a_line_longer_than_the_room_is_cut_between_two_characters() {
        let long = "편집한 줄입니다 ".repeat(300);
        let text = format!("first\n{long}\nlast");
        let slice = shown(&text, &json!({ "old_string": "x", "new_string": long }), 1_000);
        assert_eq!((slice.start_line, slice.end_line, slice.body.chars().count()), (2, 2, 1_000));
        assert!(long.starts_with(&slice.body));
        assert!(format_excerpt("a.rs", &slice).ends_with("\n[truncated at restore cap; use `read` with offset:2 if needed]"), "the cut line is named");
    }

    /// Of a line that stands in several places the one the edit wrote is shown: told by its number, else by the lines beside
    /// it, also after the file moved on and the edit is known only from the previous compaction.
    #[test]
    fn a_line_in_several_places_is_the_one_the_edit_wrote() {
        let text = file((1..=900).map(|n| if n % 100 == 50 { "    return the_same_line();".to_owned() } else { format!("line {n}") }));
        let by_line = json!({ "edits": [{ "lines": [2], "text": "a\nb\nc" }, { "lines": [548], "text": "    return the_same_line();" }] });
        let by_text = json!({ "old_string": "line 749", "new_string": "line 749\n    return the_same_line();\nline 751" });
        for (args, first, last) in [(by_line, 550, 550), (by_text, 749, 751)] {
            let mut place = written_place(&args, "").unwrap();
            assert_eq!(place.found_in(&text.lines().collect::<Vec<_>>()), Some((first, last)), "{args}");
            place.near = Some(first);
            let moved = format!("new first line\n{text}");
            assert_eq!(EditedPlace::from_json(&place.to_json()).found_in(&moved.lines().collect::<Vec<_>>()), Some((first + 1, last + 1)), "{args}");
        }
        let answer = "Updated a.rs (1 edit)\n349\tline 349\n350\t    return the_same_line();";
        let stale = json!({ "edits": [{ "lines": [420], "text": "    return the_same_line();" }] });
        assert_eq!(written_place(&stale, answer).unwrap().near, Some(350), "the answer's rows have the numbers after the edit");
    }

    fn conversation(steps: &[(&str, Value, &str, bool)]) -> Vec<AgentMessage> {
        let mut live = Vec::new();
        for (n, (tool, arguments, answer, failed)) in steps.iter().enumerate() {
            let call =
                mixdog_core_api::domain::provider::ToolCall { id: format!("c{n}"), name: (*tool).into(), arguments: arguments.clone(), native_type: None };
            live.push(AgentMessage::assistant("", vec![call]));
            live.push(AgentMessage::tool_text(format!("c{n}"), *answer, if *failed { ToolKind::Error } else { ToolKind::Normal }));
        }
        live
    }

    async fn after(steps: &[(&str, Value, &str, bool)]) -> FileRestoreState {
        FileRestoreState::extract(&conversation(steps), None, &[], None, None, None, true).await
    }

    /// The files whose edit is known, the last edited first.
    fn edited(state: &FileRestoreState) -> Vec<&str> {
        let mut files: Vec<&FileEntry> = state.files.values().filter(|file| file.edit.is_some()).collect();
        files.sort_by_key(|file| std::cmp::Reverse(file.edit.as_ref().unwrap().at));
        files.iter().map(|file| file.path.as_str()).collect()
    }

    #[tokio::test]
    async fn a_file_read_after_its_edit_is_still_an_edited_one() {
        let edit = |path: &str| json!({ "file_path": path, "old_string": "a", "new_string": "let a_long_enough_line = 1;" });
        let state = after(&[
            ("edit", edit("a.rs"), "Updated a.rs (1 replacement)", false),
            ("edit", edit("b.rs"), "Updated b.rs (1 replacement)", false),
            ("edit", edit("c.rs"), "Error: old_string not found", true),
            ("read", json!({ "file_path": "a.rs" }), "1\tx", false),
            ("read", json!({ "file_path": "d.rs" }), "1\tx", false),
            ("edit", json!({ "file_path": "b.rs", "op": "move", "to": "moved.rs" }), "Moved b.rs → moved.rs", false),
        ])
        .await;
        assert_eq!(edited(&state), ["moved.rs", "a.rs"]);
        assert!(!state.files.contains_key("b.rs") && !state.files.contains_key("c.rs"));
    }

    /// A patch that failed in part wrote the files its answer lists, and a moved file stands where it was moved to.
    #[tokio::test]
    async fn a_patch_tells_the_files_it_wrote() {
        let patch = "*** Begin Patch\n*** Update File: a.rs\n@@\n fn a() {\n-    old();\n+    the_new_call_of_a();\n }\n*** Update File: b.rs\n*** Move to: moved.rs\n@@\n-old\n+the_new_line_of_b\n*** Update File: c.rs\n@@\n-old\n+the_new_line_of_c\n*** Delete File: d.rs\n*** End Patch";
        let args = json!({ "patch": patch, "base_path": "src" });
        let read = ("read", json!({ "file_path": "src/b.rs" }), "1\tx", false);
        let whole = after(&[read.clone(), ("apply_patch", args.clone(), "apply_patch: applied 4 section(s)", false)]).await;
        assert_eq!(edited(&whole), ["src/c.rs", "src/moved.rs", "src/a.rs"]);
        assert!(!whole.files.contains_key("src/b.rs"));
        let part = "Error: apply_patch sequence stopped at section 3/4 (c.rs); 2 earlier section(s) were applied to disk (committed) and left in place; 1 later section(s) were skipped (not attempted).\nRetry only the failed and skipped sections; do not resend committed sections.\n--- applied (committed to disk) ---\nApplied 1 File (Native)\n  OK Modify a.rs — +1/-1\nOK moved.rs (renamed from b.rs, ~2 lines touched, engine=v4a-rename)\n--- failed section: c.rs ---\nhunk rejected\n--- skipped (not attempted): d.rs ---";
        assert_eq!(edited(&after(&[("apply_patch", args.clone(), part, true)]).await), ["src/moved.rs", "src/a.rs"]);
        assert!(after(&[("apply_patch", args, "Error: apply_patch: V4A parse failed", true)]).await.files.is_empty(), "nothing was written");
    }

    /// Defect caught: a patch over several files, quoted with its middle cut, was read again and named the wrong file as the one
    /// edited last. Its edits stay those recorded when it was whole, in their place among the others.
    #[tokio::test]
    async fn a_patch_cut_to_a_quote_keeps_the_edits_recorded_before() {
        let section = |path: &str| format!("*** Update File: {path}\n@@\n-old\n{}", format!("+the_new_line_of_{path}\n").repeat(60));
        let patch = json!({ "patch": format!("*** Begin Patch\n{}{}{}*** End Patch", section("b.rs"), section("c.rs"), section("d.rs")) });
        let edit = |path: &str| json!({ "file_path": path, "old_string": "a", "new_string": "let a_long_enough_line = 1;" });
        let mut steps = vec![("edit", edit("a.rs"), "Updated", false), ("apply_patch", patch, "applied", false), ("edit", edit("c.rs"), "Updated", false)];
        let first = after(&steps).await;
        assert_eq!(edited(&first), ["c.rs", "d.rs", "b.rs", "a.rs"]);
        let (files, commits) = first.listed();
        let row = json!({ "role": "user", "content": "x", "meta": { "source": "compact-file-restore", "synthetic": true, "fileRestore": persisted_index(&files, &commits) } });
        let previous = crate::message_row::message_of(&row).unwrap();

        let mut cut = super::super::conversation::quoted_arguments(&steps[1].1).expect("long enough to be cut");
        cut["archived"] = json!("whole: line 3 of archive 01234567");
        assert!(!cut["patch"].as_str().unwrap().contains("File: c.rs"), "the middle is gone: {cut}");
        steps[1].1 = cut;
        let again = FileRestoreState::extract(&conversation(&steps), Some(&previous), &[], None, None, None, true).await;
        assert_eq!(edited(&again), ["c.rs", "d.rs", "b.rs", "a.rs"]);
        let place = |state: &FileRestoreState| state.files["d.rs"].edit.as_ref().unwrap().place.clone();
        assert_eq!(place(&again), place(&first));
        assert!(again.files.values().all(|file| !file.edit.as_ref().unwrap().carried), "its quote is still there");
    }

    /// An outside agent's own edits, stored as `<agent>_edit`: by the diff of the row, else by the file its arguments name.
    #[tokio::test]
    async fn an_outside_agents_edits_are_edits() {
        let named = |key: &str, path: &str| json!({ key: path, "title": "Edit" });
        let steps = [("cursor_edit", named("path", "a.rs"), "ok", false), ("antigravity_edit", named("TargetFile", "b.rs"), "ok", false)];
        assert_eq!(edited(&after(&steps).await), ["b.rs", "a.rs"]);
        let mut live = conversation(&[("claude-code_edit", json!({ "title": "Edit two files" }), "ok", false)]);
        live[1].ui_diff = Some(
            "diff --git a/C:/w/c.rs b/C:/w/c.rs\n--- a/C:/w/c.rs\n+++ b/C:/w/c.rs\n@@ -40,2 +41,3 @@\n fn c() {\n+    the_new_call_of_c();\n }\ndiff --git a/C:/w/d.rs b/C:/w/d.rs\nnew file mode 100644\n--- /dev/null\n+++ b/C:/w/d.rs\n@@ -0,0 +1 @@\n+the_only_line_of_d\n".into(),
        );
        let state = FileRestoreState::extract(&live, None, &[], None, None, None, true).await;
        assert_eq!(edited(&state), ["C:/w/d.rs", "C:/w/c.rs"]);
        let of_c = state.files.values().find(|file| file.path.ends_with("c.rs")).unwrap().edit.as_ref().unwrap().place.as_ref().unwrap();
        assert_eq!((of_c.line.as_str(), of_c.near), ("the_new_call_of_c();", Some(41)));
    }
}

#[cfg(test)]
mod view_header_tests {
    #[test]
    fn tagged_batch_success_survives_a_failed_sibling() {
        let headers = super::parse_batch_read_headers("read 2 (1 failed)\n\n[app/[id]/a.rs#0A1B2C3D]\n1\tbody\n\nb.rs [error]\nError: missing", None).unwrap();
        assert!(headers.ok_keys.contains(&super::canonical_path_key("app/[id]/a.rs", None)));
        assert!(super::batch_entry_failed(Some(&headers), &super::canonical_path_key("b.rs", None)));
    }
}
