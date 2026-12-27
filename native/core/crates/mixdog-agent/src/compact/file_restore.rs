//! Deterministic post-compaction exploration index and bounded fresh disk file
//! restoration. Tracks the 6 read-only filesystem IO tools (`read`, `grep`,
//! `code_graph`, `glob`, `find`, `list`), read-only `git` inspection, and file
//! mutations (`edit`, `apply_patch`, `write`) so compaction preserves a bounded
//! working-set index and fresh disk excerpts without duplicating files already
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

/// Total bullet lines allowed across the deterministic exploration index.
pub const MAX_INDEX_LINES: usize = 20;
/// Maximum file lines (modified + read/referenced) inside the exploration index.
const MAX_INDEX_FILES: usize = 10;
/// Maximum files restored with fresh disk excerpts per compaction.
pub const MAX_RESTORED_FILES: usize = 5;
/// Maximum disk read attempts per compaction (bounds latency when many files are missing/unavailable).
const MAX_DISK_READ_ATTEMPTS: usize = 8;
/// Per-file token ceiling for a restored excerpt.
pub const PER_FILE_MAX_TOKENS: u64 = 5_000;
/// An excerpt of less would say little beside its header.
const MIN_EXCERPT_TOKENS: u64 = 64;
/// The compactions in a row a file is restored at with nothing reading or editing it in between.
const MAX_IDLE: u64 = 1;
/// Of an edited file too long to restore whole, the lines before and after the edit.
const EDIT_LINES_BEFORE: u64 = 40;
const EDIT_LINES_AFTER: u64 = 160;
/// A shorter line (`}`, `return`) stands in many places of a file.
const MIN_EDITED_LINE_BYTES: usize = 12;
/// Do not read files larger than 2 MiB into memory during compaction restore.
const MAX_DISK_READ_BYTES: u64 = 2 * 1024 * 1024;
/// What one compaction waits in all for its skills, the permissions of its files and their content. A healthy disk answers
/// in milliseconds and a hook that starts a process in some tenths of a second, so every attempt fits; past this the model
/// has the few files it needs sooner by reading them.
const RESTORE_TIME: Duration = Duration::from_secs(5);
/// Maximum grep result headers scanned per tool call to surface active files.
const MAX_GREP_FILES_PER_CALL: usize = 6;
/// Maximum characters for a single query summary line in the exploration index.
const MAX_QUERY_LABEL_CHARS: usize = 120;

const NON_TEXT_EXTENSIONS: [&str; 29] = [
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "ico", "svg", "pdf", "zip", "gz", "tar", "7z", "rar", "exe", "dll", "so", "dylib", "wasm", "bin", "mp4", "mp3",
    "wav", "woff", "woff2", "ttf", "otf", "sqlite", "db",
];

const READONLY_GIT_SUBCOMMANDS: [&str; 8] = ["status", "diff", "log", "show", "branch", "rev-parse", "ls-files", "blame"];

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
    pub truncated: bool,
}

/// Outcome of reading a candidate file freshly from disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiskReadOutcome {
    Content(DiskFileSlice),
    TooLarge {
        total_lines: Option<u64>,
        bytes: u64,
    },
    /// Confirmed absent on disk (`ErrorKind::NotFound`); safe to prune from the index.
    Deleted,
    /// Could not be restored (binary, non-text, unresolvable path, glob, permission error); keep in index.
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

    /// The lines of `path` in `window`, or, where they do not hold the line `edited`, those around it.
    async fn read_slice(&self, path: &str, window: Option<LineWindow>, edited: Option<&str>, max_chars: usize) -> DiskReadOutcome;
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

    async fn read_slice(&self, _path: &str, _window: Option<LineWindow>, _edited: Option<&str>, _max_chars: usize) -> DiskReadOutcome {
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

    async fn read_slice(&self, path: &str, window: Option<LineWindow>, edited: Option<&str>, max_chars: usize) -> DiskReadOutcome {
        self.time.within(self.inner.read_slice(path, window, edited, max_chars)).await.unwrap_or(DiskReadOutcome::Unavailable)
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

    async fn read_slice(&self, path: &str, window: Option<LineWindow>, edited: Option<&str>, max_chars: usize) -> DiskReadOutcome {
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
        let (reads, edited) = (self.reads.clone(), edited.map(str::to_owned));
        self.on_lane(move |lane| {
            let admitted = mixdog_tools::fs::admit_read_path_sync(&cwd, &named.to_string_lossy());
            match admitted.filter(|path| !reads.holds_secrets(lane, path)) {
                Some(path) => read_disk_slice_sync(lane, &path, window, edited.as_deref(), max_chars),
                None => DiskReadOutcome::Unavailable,
            }
        })
        .await
        .unwrap_or(DiskReadOutcome::Unavailable)
    }
}

#[allow(clippy::disallowed_methods, reason = "runs only as an interactive-io lane job body (lane proof argument)")]
fn read_disk_slice_sync(_lane: &InLane<InteractiveIo>, path: &Path, window: Option<LineWindow>, edited: Option<&str>, max_chars: usize) -> DiskReadOutcome {
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return DiskReadOutcome::Deleted,
        Err(_) => return DiskReadOutcome::Unavailable,
    };
    if !meta.is_file() {
        return DiskReadOutcome::Unavailable;
    }
    let bytes_len = meta.len();
    if bytes_len > MAX_DISK_READ_BYTES {
        return DiskReadOutcome::TooLarge { total_lines: None, bytes: bytes_len };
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
    let slice = slice_text_lines(&text, window, max_chars, bytes_len);
    let edited_at = edited.and_then(|edited| text.lines().position(|line| line.trim() == edited)).map(|index| index as u64 + 1);
    match (&slice, edited_at) {
        (DiskReadOutcome::Content(shown), Some(at)) if at < shown.start_line || at > shown.end_line => {
            let around =
                LineWindow { offset: Some(at.saturating_sub(EDIT_LINES_BEFORE).max(1)), limit: Some(EDIT_LINES_BEFORE + EDIT_LINES_AFTER), tail: None };
            slice_text_lines(&text, Some(around), max_chars, bytes_len)
        }
        _ => slice,
    }
}

/// Slices `text` by `window` and caps cleanly at line boundaries within `max_chars`.
pub(crate) fn slice_text_lines(text: &str, window: Option<LineWindow>, max_chars: usize, bytes_len: u64) -> DiskReadOutcome {
    let lines: Vec<&str> = text.lines().collect();
    let total_lines = lines.len() as u64;
    if total_lines == 0 {
        return DiskReadOutcome::Content(DiskFileSlice { start_line: 1, end_line: 0, total_lines: 0, body: String::new(), truncated: false });
    }
    let (mut start_1, mut end_1) = match window {
        Some(LineWindow { tail: Some(n), .. }) if n > 0 => (total_lines.saturating_sub(n).saturating_add(1).max(1), total_lines),
        Some(LineWindow { offset, limit, .. }) => {
            let s = offset.unwrap_or(1).max(1);
            let e = limit.filter(|&l| l > 0).map_or(total_lines, |l| s.saturating_add(l.saturating_sub(1)).min(total_lines));
            (s, e)
        }
        None => (1, total_lines),
    };
    if start_1 > total_lines {
        start_1 = total_lines.saturating_sub(50).max(1);
        end_1 = total_lines;
    }
    end_1 = end_1.max(start_1).min(total_lines);

    let start_idx = (start_1 - 1) as usize;
    let end_idx = (end_1 - 1) as usize;
    let mut body = String::new();
    let mut last_included = start_idx;
    let mut included = 0usize;
    let mut truncated = false;
    for (idx, line) in lines.iter().enumerate().take(end_idx + 1).skip(start_idx) {
        let extra = usize::from(!body.is_empty()) + line.len();
        if body.len() + extra > max_chars {
            truncated = true;
            break;
        }
        if !body.is_empty() {
            body.push('\n');
        }
        body.push_str(line);
        last_included = idx;
        included += 1;
    }
    if included == 0 {
        return DiskReadOutcome::TooLarge { total_lines: Some(total_lines), bytes: bytes_len };
    }
    let actual_end = (last_included + 1) as u64;
    if actual_end < end_1 {
        truncated = true;
    }
    DiskReadOutcome::Content(DiskFileSlice { start_line: start_1, end_line: actual_end, total_lines, body, truncated })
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

fn window_covers(tail_win: Option<LineWindow>, cand_win: Option<LineWindow>) -> bool {
    let Some(tw) = tail_win else {
        return true;
    };
    if tw.tail.is_none() && tw.offset.unwrap_or(1) <= 1 && tw.limit.is_none_or(|l| l == 0) {
        return true;
    }
    if let Some(cn) = cand_win.and_then(|cw| cw.tail) {
        return tw.tail.is_some_and(|tn| tn >= cn);
    }
    if tw.tail.is_some() {
        return false;
    }
    let t_start = tw.offset.unwrap_or(1).max(1);
    let c_start = cand_win.and_then(|cw| cw.offset).unwrap_or(1).max(1);
    if t_start > c_start {
        return false;
    }
    let t_end = tw.limit.filter(|&l| l > 0).map(|l| t_start.saturating_add(l.saturating_sub(1)));
    let c_end = cand_win.and_then(|cw| cw.limit).filter(|&l| l > 0).map(|l| c_start.saturating_add(l.saturating_sub(1)));
    match (t_end, c_end) {
        (None, _) => true,
        (Some(te), Some(ce)) => te >= ce,
        // An unbounded candidate (including `None`, which restores from line 1) would start at
        // `c_start`, duplicating the head lines already visible verbatim in `tail_volatile`.
        (Some(te), None) => te >= c_start,
    }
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

fn single_line_bounded(text: &str, max_chars: usize) -> String {
    let collapsed: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max_chars {
        return collapsed;
    }
    let prefix: String = collapsed.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{prefix}…")
}

#[derive(Clone, Debug)]
struct FileEntry {
    path: String,
    modified: bool,
    direct_read: bool,
    window: Option<LineWindow>,
    /// A line the last edit wrote, where no read came after it.
    edited: Option<String>,
    last_seen: usize,
    /// When it was last read or edited itself; `None` for one only searches named.
    worked_at: Option<usize>,
    /// The compactions since then.
    idle: u64,
    touch_count: usize,
    /// Where the last result about it is recorded, as `archive:line`.
    place: Option<String>,
}

#[derive(Clone, Debug)]
struct QueryEntry {
    key: String,
    label: String,
    last_seen: usize,
}

/// Deterministic working-set state extracted from a transcript and any prior
/// [`Source::CompactFileRestore`] row.
#[derive(Clone, Debug, Default)]
pub(super) struct FileRestoreState {
    cwd: Option<PathBuf>,
    files: HashMap<String, FileEntry>,
    queries: HashMap<String, QueryEntry>,
    /// Other names in what was dropped, newest first ([`super::dropped_names`]).
    names: Vec<String>,
    /// Where the result being recorded is archived.
    place: Option<String>,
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
    /// What the excerpts may take of it.
    pub(super) excerpt_tokens: u64,
    /// What the index itself may take, in estimated tokens.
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
            if msg.role() != Role::Tool || msg.tool_kind == Some(ToolKind::Error) || msg.message.is_error {
                continue;
            }
            let Some(id) = msg.tool_call_id() else { continue };
            let Some(&(tool_name, raw_args)) = calls.get(id) else { continue };
            // A kept step shows what it did; of a file it edited it shows only the edit, which the file read from disk completes.
            if kept_ids.contains(id) && !(restorer.is_some() && matches!(tool_name, "edit" | "write" | "apply_patch")) {
                continue;
            }
            let result_text = message_text(&msg.message.content);
            // Archived/superseded stubs from an earlier compaction were already recorded into
            // `previous` when they were excluded from `kept_ids`; do not re-count them.
            if state.had_previous && is_compacted_stub_result(msg, &result_text) {
                continue;
            }
            let args = call_arguments(raw_args);
            state.place = archive_sha256.map(|sha| format!("{}:{}", sha.chars().take(8).collect::<String>(), index + 1));
            state.record_tool(tool_name, &args, &result_text, restorer).await;
        }
        state
    }

    fn bump_seq(&mut self) -> usize {
        let s = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        s
    }

    pub(super) fn should_emit(&self, replace_conversation: bool, omitted_groups: usize) -> bool {
        let has_content = !self.files.is_empty() || !self.queries.is_empty() || !self.names.is_empty();
        has_content && (replace_conversation || omitted_groups > 0 || self.had_previous)
    }

    /// Lists the names in `live` that `kept` lost, ahead of those the previous index listed.
    pub(super) fn list_dropped(&mut self, live: &[AgentMessage], kept: &[AgentMessage], meter: &MessageMeter<'_>, room: u64) {
        let names = super::dropped_names::dropped_names(live, kept, &self.names, meter, room);
        let mut seen = HashSet::new();
        self.names =
            names.into_iter().map(|name| display_path_for(&name, self.cwd.as_deref()).unwrap_or(name)).filter(|name| seen.insert(name.clone())).collect();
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
                self.files.insert(
                    key,
                    FileEntry {
                        path,
                        modified,
                        direct_read,
                        window: LineWindow::from_json(item.get("window")),
                        edited: None,
                        last_seen: seq,
                        worked_at: (modified || direct_read).then_some(seq),
                        idle: item.get("idle").and_then(Value::as_u64).unwrap_or(0).saturating_add(1),
                        touch_count: 1,
                        place: item.get("place").and_then(Value::as_str).map(str::to_owned),
                    },
                );
            }
        }
        if let Some(queries) = obj.get("queries").and_then(Value::as_array) {
            for item in queries {
                let Some(key) = item.get("key").and_then(Value::as_str) else { continue };
                let Some(label) = item.get("label").and_then(Value::as_str) else { continue };
                let seq = self.bump_seq();
                self.queries.insert(key.to_owned(), QueryEntry { key: key.to_owned(), label: label.to_owned(), last_seen: seq });
            }
        }
        if let Some(names) = obj.get("names").and_then(Value::as_array) {
            self.names = names.iter().filter_map(Value::as_str).map(str::to_owned).collect();
        }
        if !self.files.is_empty() || !self.queries.is_empty() || !self.names.is_empty() {
            self.had_previous = true;
        }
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
            edited: None,
            last_seen: 0,
            worked_at: None,
            idle: 0,
            touch_count: 0,
            place: None,
        });
        entry.path = path;
        entry.modified |= modified;
        entry.direct_read |= direct_read;
        if direct_read {
            entry.window = window;
            entry.edited = None;
        }
        if modified || direct_read {
            entry.worked_at = Some(seq);
            entry.idle = 0;
        }
        entry.last_seen = seq;
        entry.touch_count += 1;
        entry.place = place.or(entry.place.take());
    }

    /// Notes what the last edit of `raw_path` wrote: its longest line, by which the edit is found in the file as it is now.
    fn note_edited<'a>(&mut self, raw_path: &str, written: impl Iterator<Item = &'a str>) {
        let longest = written.map(str::trim).max_by_key(|line| line.len()).filter(|line| line.len() >= MIN_EDITED_LINE_BYTES);
        let key = canonical_path_key(raw_path, self.cwd.as_deref());
        if let (Some(line), Some(entry)) = (longest, self.files.get_mut(&key)) {
            entry.edited = Some(line.to_owned());
        }
    }

    fn record_query(&mut self, key: String, label: String) {
        let seq = self.bump_seq();
        let label = single_line_bounded(&label, MAX_QUERY_LABEL_CHARS);
        self.queries.insert(key.clone(), QueryEntry { key, label, last_seen: seq });
    }

    async fn record_tool(&mut self, tool: &str, args: &Value, result_text: &str, restorer: Option<&dyn FileRestorer>) {
        match tool {
            "edit" | "write" => {
                if let Some(path) = args.get("file_path").or_else(|| args.get("path")).and_then(Value::as_str) {
                    self.touch_file(path, true, false, None);
                    let written = args.get("edits").and_then(Value::as_array).into_iter().flatten().filter_map(|edit| edit.get("text"));
                    self.note_edited(path, written.chain(args.get("new_string")).filter_map(Value::as_str).flat_map(str::lines));
                }
            }
            "apply_patch" => {
                let base_path = args.get("base_path").and_then(Value::as_str);
                let patch = args.get("patch").or_else(|| args.get("input")).and_then(Value::as_str).unwrap_or_default();
                let mut written: Vec<(String, Vec<&str>)> = Vec::new();
                for line in patch.lines() {
                    if let Some(p) = line.strip_prefix("*** Update File: ").or_else(|| line.strip_prefix("*** Add File: ")) {
                        let full = join_base_path(base_path, p);
                        self.touch_file(&full, true, false, None);
                        written.push((full, Vec::new()));
                    } else if let Some(p) = line.strip_prefix("*** Delete File: ") {
                        let full = join_base_path(base_path, p);
                        if let Some(norm) = normalize_path(&full) {
                            self.files.remove(&canonical_path_key(&norm, self.cwd.as_deref()));
                        }
                    } else if let Some(p) = line.strip_prefix("+++ b/") {
                        let full = join_base_path(base_path, p);
                        self.touch_file(&full, true, false, None);
                        written.push((full, Vec::new()));
                    } else if let Some(added) = line.strip_prefix('+')
                        && let Some((_, lines)) = written.last_mut()
                    {
                        lines.push(added);
                    }
                }
                for (path, lines) in written {
                    self.note_edited(&path, lines.into_iter());
                }
            }
            "read" => self.record_read(args, result_text, restorer).await,
            "grep" => self.record_grep(args, result_text),
            "code_graph" => self.record_code_graph(args, result_text),
            "glob" => self.record_path_scan("glob", args, "pattern", result_text),
            "find" => self.record_path_scan("find", args, "query", result_text),
            "list" => self.record_list(args, result_text),
            "git" => self.record_readonly_git(args),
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
            let label = format!("[read] '{clean_path}'");
            self.record_query(format!("read-glob:{clean_path}"), label);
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
        let pattern = stringify_arg(args.get("pattern")).unwrap_or_default();
        if pattern.is_empty() {
            return;
        }
        let scope = stringify_arg(args.get("path")).unwrap_or_else(|| ".".to_owned());
        let glob = args.get("glob").and_then(Value::as_str).unwrap_or_default();
        let mode = args.get("mode").and_then(Value::as_str).unwrap_or("content");

        let scope_part = if glob.is_empty() { scope.clone() } else { format!("{scope} ({glob})") };
        let key = format!("grep:{mode}:{pattern}:{scope_part}");

        let (matched_files, match_headers) = grep_matches(result_text, mode, args.get("path"));
        for path in &matched_files {
            self.touch_file(path, false, false, None);
        }
        if let Some(path_arg) = args.get("path").and_then(Value::as_str)
            && Path::new(path_arg).extension().is_some()
        {
            self.touch_file(path_arg, false, false, None);
        }

        let top = if matched_files.is_empty() {
            String::new()
        } else {
            let preview: Vec<&str> = matched_files.iter().take(2).map(String::as_str).collect();
            format!(" [{}]", preview.join(", "))
        };
        let trimmed_result = js_trim(result_text);
        let outcome = if match_headers > 0 {
            format!("{match_headers} hits{top}")
        } else if trimmed_result.is_empty() || trimmed_result.starts_with("No matches") || trimmed_result.starts_with("(no matches") {
            "0 hits".to_owned()
        } else {
            "completed".to_owned()
        };
        let label = format!("[grep] '{pattern}' in {scope_part} -> {outcome}");
        self.record_query(key, label);
    }

    fn record_code_graph(&mut self, args: &Value, result_text: &str) {
        let mode = args.get("mode").and_then(Value::as_str).unwrap_or("overview");
        let symbols = stringify_arg(args.get("symbols")).unwrap_or_default();
        let files_arg = stringify_arg(args.get("files")).unwrap_or_default();

        let target = match (symbols.is_empty(), files_arg.is_empty()) {
            (false, false) => format!("{symbols} in {files_arg}"),
            (false, true) => symbols,
            (true, false) => files_arg,
            (true, true) => "project".to_owned(),
        };
        let key = format!("code_graph:{mode}:{target}");

        let mut target_files: Vec<String> = Vec::new();
        match args.get("files") {
            Some(Value::String(s)) => {
                if let Some(norm) = normalize_path(s) {
                    target_files.push(norm);
                }
            }
            Some(Value::Array(items)) => {
                for item in items {
                    if let Some(norm) = item.as_str().and_then(normalize_path) {
                        target_files.push(norm);
                    }
                }
            }
            _ => {}
        }
        for path in &target_files {
            self.touch_file(path, false, false, None);
        }
        for line in result_text.lines().take(60) {
            if let Some(path) = parse_grep_header_path(line) {
                self.touch_file(&path, false, false, None);
            }
        }
        let label = format!("[code_graph] {mode} {target}");
        self.record_query(key, label);
    }

    fn record_path_scan(&mut self, tool: &str, args: &Value, query_field: &str, result_text: &str) {
        let query = stringify_arg(args.get(query_field)).unwrap_or_default();
        if query.is_empty() {
            return;
        }
        let scope = args.get("path").and_then(Value::as_str).unwrap_or(".");
        let count = result_text
            .lines()
            .filter(|l| {
                let t = l.trim();
                !t.is_empty() && !t.starts_with('[')
            })
            .count();
        let key = format!("{tool}:{query}:{scope}");
        let label = format!("[{tool}] '{query}' in {scope} -> {count} paths");
        self.record_query(key, label);
    }

    fn record_list(&mut self, args: &Value, result_text: &str) {
        let scope = args.get("path").and_then(Value::as_str).unwrap_or(".");
        let count = result_text.lines().filter(|l| !l.trim().is_empty() && !l.trim().starts_with('[')).count();
        let key = format!("list:{scope}");
        let label = format!("[list] {scope} -> {count} entries");
        self.record_query(key, label);
    }

    fn record_readonly_git(&mut self, args: &Value) {
        let action = args.get("action").and_then(Value::as_str).unwrap_or("command");
        if action != "command" {
            return;
        }
        let cmds: Vec<&str> = match args.get("command") {
            Some(Value::String(s)) => vec![s.as_str()],
            Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).collect(),
            _ => return,
        };
        for cmd in cmds {
            let trimmed = cmd.trim();
            let sub = trimmed.strip_prefix("git ").unwrap_or(trimmed).split_whitespace().next().unwrap_or_default();
            if READONLY_GIT_SUBCOMMANDS.contains(&sub) {
                let key = format!("git:{trimmed}");
                let label = format!("[git] {trimmed}");
                self.record_query(key, label);
            }
        }
    }

    /// Builds a single synthetic [`Source::CompactFileRestore`] message carrying
    /// the bounded exploration index and, when `restorer` reads the disk, up to
    /// [`MAX_RESTORED_FILES`] fresh excerpts of the files last read or edited that
    /// `tail_volatile` does not show.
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
        let restorer = restorer.filter(|r| r.reads_disk());
        let whole = &tail_volatile[self.whole_from.min(tail_volatile.len())..];
        let visible_in_tail = tail_visible_read_windows(whole, self.cwd.as_deref(), restorer).await;
        let mut excerpts: Vec<String> = Vec::new();
        let mut missing_keys: Vec<String> = Vec::new();

        if !opts.preview
            && let Some(restorer) = restorer
        {
            // Only files read or edited themselves are worth their content; search hits stay names.
            let mut candidates: Vec<(String, FileEntry)> = self
                .files
                .iter()
                .filter(|(key, entry)| {
                    entry.worked_at.is_some()
                        && entry.idle <= MAX_IDLE
                        && !visible_in_tail.get(*key).is_some_and(|windows| windows.iter().any(|tw| window_covers(*tw, entry.window)))
                })
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            candidates.sort_by(|(_, a), (_, b)| b.worked_at.cmp(&a.worked_at).then_with(|| a.path.cmp(&b.path)));

            let mut left = opts.excerpt_tokens;
            for (key, entry) in candidates.into_iter().take(MAX_DISK_READ_ATTEMPTS) {
                if excerpts.len() >= MAX_RESTORED_FILES || left < MIN_EXCERPT_TOKENS {
                    break;
                }
                let cap = left.min(PER_FILE_MAX_TOKENS);
                let excerpt = match restorer.read_slice(&entry.path, entry.window, entry.edited.as_deref(), cap as usize * 4).await {
                    DiskReadOutcome::Deleted => {
                        missing_keys.push(key);
                        continue;
                    }
                    DiskReadOutcome::Unavailable => continue,
                    DiskReadOutcome::TooLarge { total_lines, .. } => {
                        let lines_note = total_lines.map_or_else(String::new, |n| format!(" ({n} lines)"));
                        format!("- [omitted: `{}`{lines_note} — exceeds restore cap; use `read` with `offset`/`limit` if needed]", entry.path)
                    }
                    DiskReadOutcome::Content(mut slice) => {
                        let part = slice.start_line > 1 || slice.end_line < slice.total_lines;
                        if entry.edited.is_some()
                            && part
                            && let Some(kept) = self.files.get_mut(&key)
                        {
                            // The next compaction no longer knows the edit, only where it was.
                            kept.window = Some(LineWindow { offset: Some(slice.start_line), limit: Some(slice.end_line + 1 - slice.start_line), tail: None });
                        }
                        slice.body = redact_raw_secret_string(&slice.body);
                        let rendered = format_excerpt(&entry.path, &slice);
                        if meter.text_tokens_of(&rendered) <= cap {
                            rendered
                        } else {
                            let Some(shrunk) = shrink_excerpt_to_budget(&entry.path, &slice, meter, cap) else { continue };
                            shrunk
                        }
                    }
                };
                let cost = meter.text_tokens_of(&excerpt);
                if cost <= left {
                    left -= cost;
                    excerpts.push(excerpt);
                }
            }
        }

        for key in missing_keys {
            self.names.retain(|name| canonical_path_key(name, self.cwd.as_deref()) != key);
            self.files.remove(&key);
        }
        if self.files.is_empty() && self.queries.is_empty() && self.names.is_empty() && excerpts.is_empty() {
            return None;
        }

        let (mut index_text, mut persisted_meta) = self.render_index(meter, opts.index_tokens);
        // The excerpts go first where the message does not fit, then the names.
        loop {
            let msg = assemble_restore_message(&redact_raw_secret_string(&index_text), &excerpts, &persisted_meta, redactor);
            if meter.compact_message(&msg) <= opts.available_budget {
                return Some(msg);
            }
            if excerpts.pop().is_none() {
                if self.names.is_empty() {
                    return None;
                }
                self.names.clear();
                (index_text, persisted_meta) = self.render_index(meter, opts.index_tokens);
            }
        }
    }

    /// The index in about `room` tokens: the files, the searches in a quarter of what they leave, and the names in the rest.
    fn render_index(&self, meter: &MessageMeter<'_>, room: u64) -> (String, Value) {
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
        let read_cap = MAX_INDEX_FILES.saturating_sub(modified.len());
        read_files.truncate(read_cap);

        let used_file_lines = modified.len() + read_files.len();
        let query_cap = MAX_INDEX_LINES.saturating_sub(used_file_lines);
        let mut queries: Vec<&QueryEntry> = self.queries.values().collect();
        queries.sort_by(|a, b| b.last_seen.cmp(&a.last_seen).then_with(|| a.key.cmp(&b.key)));
        queries.truncate(query_cap);

        let placed = |f: &FileEntry| f.place.as_ref().map_or_else(String::new, |place| format!(" @{place}"));
        let mut lines: Vec<String> = Vec::new();
        if !(modified.is_empty() && read_files.is_empty()) {
            lines.push("What these files hold is here only where <restored-files> or a step below shows it: read what else you need.".to_owned());
        }
        if modified.iter().chain(&read_files).any(|f| f.place.is_some()) {
            lines.push("@archive:line is where the last result about a file is recorded.".to_owned());
        }
        if !modified.is_empty() {
            lines.push("Modified files:".to_owned());
            for f in &modified {
                lines.push(format!("- `{}`{}", f.path, placed(f)));
            }
        }
        if !read_files.is_empty() {
            lines.push("Read / referenced files:".to_owned());
            for f in &read_files {
                match f.window.and_then(LineWindow::format_range) {
                    Some(range) => lines.push(format!("- `{}` ({range}){}", f.path, placed(f))),
                    None => lines.push(format!("- `{}`{}", f.path, placed(f))),
                }
            }
        }
        let left = |lines: &[String]| room.saturating_sub(meter.text_tokens_of(&lines.join("\n")));
        let mut for_queries = left(&lines) / 4;
        let fitting = queries.iter().take_while(|q| {
            let cost = meter.text_tokens_of(&q.label) + 2;
            let fits = cost <= for_queries;
            for_queries = for_queries.saturating_sub(cost);
            fits
        });
        queries.truncate(fitting.count());
        if !queries.is_empty() {
            lines.push("Completed searches & queries:".to_owned());
            for q in &queries {
                lines.push(format!("- {}", q.label));
            }
        }
        let listed = lines.join("\n");
        let mut for_names = left(&lines).saturating_sub(12);
        let names: Vec<&str> = self
            .names
            .iter()
            .map(String::as_str)
            .filter(|name| !listed.contains(name))
            .take_while(|name| {
                let cost = meter.text_tokens_of(name) + 1;
                let fits = cost <= for_names;
                for_names = for_names.saturating_sub(cost);
                fits
            })
            .collect();
        if !names.is_empty() {
            lines.push(format!("Also named in the dropped history, newest first: {}", names.join(", ")));
        }

        // Persist oldest-first so re-seeding preserves relative recency order cleanly.
        let mut persisted_files: Vec<&FileEntry> = modified.into_iter().chain(read_files).collect();
        persisted_files.sort_by_key(|f| f.last_seen);
        let files_json: Vec<Value> = persisted_files
            .into_iter()
            .map(|f| {
                let mut o = Map::new();
                o.insert("path".into(), json!(f.path));
                o.insert("modified".into(), json!(f.modified));
                o.insert("directRead".into(), json!(f.direct_read));
                if f.idle > 0 {
                    o.insert("idle".into(), json!(f.idle));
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

        queries.sort_by_key(|q| q.last_seen);
        let queries_json: Vec<Value> = queries.into_iter().map(|q| json!({ "key": q.key, "label": q.label })).collect();

        (lines.join("\n"), json!({ "files": files_json, "queries": queries_json, "names": names }))
    }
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
    if slice.truncated {
        let next = slice.end_line.saturating_add(1);
        format!("{header}\n{}\n[truncated at restore cap; use `read` with offset:{next} if needed]", slice.body)
    } else {
        format!("{header}\n{}", slice.body)
    }
}

fn shrink_excerpt_to_budget(path: &str, slice: &DiskFileSlice, meter: &MessageMeter<'_>, token_cap: u64) -> Option<String> {
    let lines: Vec<&str> = slice.body.lines().collect();
    if lines.is_empty() {
        return None;
    }
    // Binary search largest prefix of lines that fits `token_cap`.
    let mut lo = 1usize;
    let mut hi = lines.len();
    let mut best: Option<String> = None;
    while lo <= hi {
        let mid = lo + (hi - lo) / 2;
        let candidate = DiskFileSlice {
            start_line: slice.start_line,
            end_line: slice.start_line.saturating_add((mid - 1) as u64),
            total_lines: slice.total_lines,
            body: lines[..mid].join("\n"),
            truncated: true,
        };
        let rendered = format_excerpt(path, &candidate);
        if meter.text_tokens_of(&rendered) <= token_cap {
            best = Some(rendered);
            lo = mid + 1;
        } else if mid == 1 {
            break;
        } else {
            hi = mid - 1;
        }
    }
    best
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
        .filter(|msg| msg.role() == Role::Tool && msg.tool_kind != Some(ToolKind::Error) && !msg.message.is_error && msg.compact_stub.is_none())
        .filter_map(|msg| {
            let text = message_text(&msg.message.content);
            let trimmed = js_trim(&text);
            if is_compacted_stub_result(msg, trimmed) {
                return None;
            }
            msg.tool_call_id()
        })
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
/// the section of one file: the file it names and its matches.
fn parse_grep_hit_count(line: &str) -> Option<(Option<&str>, usize)> {
    let (path, note) = match line.strip_prefix("# ") {
        Some(rest) => rest.rsplit_once(" [").map(|(path, note)| (Some(path), note))?,
        None => (None, line.strip_prefix('[')?),
    };
    let (count, tail) = note.split_once(" hits")?;
    if tail != "]" && !tail.starts_with(", rest offset:") {
        return None;
    }
    Some((path, count.rsplit('/').next()?.trim_end_matches('+').parse().ok()?))
}

/// The first files a grep answer names and how many matches it tells of. Its rows without a path are of the file named
/// above them: a group's path line, the `# grep <path>` line of a section, or the call's one `scope`.
fn grep_matches(text: &str, mode: &str, scope: Option<&Value>) -> (Vec<String>, usize) {
    let mut files: Vec<String> = Vec::new();
    let mut hits = 0usize;
    let mut found = |path: Option<String>, count: usize| {
        hits += count;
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
        } else if let Some((path, count)) = parse_grep_hit_count(line) {
            found(path.map_or_else(|| owner.clone(), normalize_path), count);
            owner = None;
        } else if let Some(path) = parse_grep_header_path(line) {
            found(Some(path), 1);
            owner = None;
        } else if line.starts_with("# :") && line.contains(" [lines ") && line.ends_with(']') {
            found(None, 1);
            owner = None;
        } else if mode == "files" {
            let trimmed = line.trim();
            if !trimmed.is_empty() && !trimmed.starts_with(['[', '#']) && !trimmed.starts_with("No matches") && !trimmed.starts_with("(no matches") {
                found(normalize_path(trimmed), 1);
            }
        } else if numbered_row(line).is_some() {
            if owner.is_some() {
                found(owner.clone(), 1);
            }
        } else if let Some(others) = line.strip_prefix("[also lines: ") {
            found(None, others.split(',').count());
        } else if !line.is_empty() && !line.starts_with(['#', '[']) && lines.peek().is_some_and(|next| numbered_row(next).is_some()) {
            let path = line.strip_suffix(" hits)").and_then(|head| head.rsplit_once(" (")).map_or(line, |(path, _)| path);
            owner = normalize_path(path);
        } else if let Some(path) = parse_bare_grep_line_path(line) {
            found(Some(path), 1);
        }
    }
    (files, hits)
}

#[cfg(test)]
mod grep_index_tests {
    use serde_json::json;

    use super::*;

    /// Each text is one the `grep` tool writes for the call; the index names its files and its matches.
    #[test]
    fn the_index_names_the_files_and_matches_of_every_shape_of_a_grep_answer() {
        let several = json!(["src/a.rs", "lib"]);
        let one = json!("src/a.rs");
        for (text, scope, files, hits) in [
            ("# grep src/a.rs\n3\tx\n9\tx\n\n# grep lib\nlib/b.rs (2 hits)\n1\tx\n2\tx\nlib/c.rs\n7\tx", &several, vec!["src/a.rs", "lib/b.rs", "lib/c.rs"], 5),
            ("# grep src/a.rs\n3\tx\n\n(no matches) paths=[\"lib\"]", &several, vec!["src/a.rs"], 1),
            (
                "# grep src/a.rs\n[26 matches in 1 files, too long to show whole]\n[2/26 hits, rest offset:2]\n3\tx\n9\tx\n\n# grep lib\n[4 matches in 1 files, too long]\n# lib/b.rs [1/4 hits, rest offset:1]\n1\tx",
                &several,
                vec!["src/a.rs", "lib/b.rs"],
                30,
            ),
            ("# grep src/a.rs\n# src/a.rs:3 [lines 2-4]\n2\ty\n3\tx\n4\ty\n# :9 [lines 9-9]\n9\tx", &several, vec!["src/a.rs"], 2),
            ("# grep src/a.rs pattern:\"x\"\nsrc/a.rs:3:x\n\n# grep lib pattern:\"x\"\nlib/b.rs:1:x", &several, vec!["src/a.rs", "lib/b.rs"], 2),
            ("3\tx\n9\tx", &one, vec!["src/a.rs"], 2),
        ] {
            assert_eq!(grep_matches(text, "content", Some(scope)), (files.into_iter().map(str::to_owned).collect(), hits), "{text}");
        }
        assert_eq!(grep_matches("# grep lib\nlib/b.rs\n\n(no matches) paths=[\"src\"]", "files", Some(&several)), (vec!["lib/b.rs".to_owned()], 1));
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
