//! `list`: a directory's entries (one level, or `depth` levels), paged, optional metadata columns (T §3.2).

use std::cmp::Ordering;
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use async_trait::async_trait;
use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::fs::Descent;
use mixdog_core_api::domain::fs::DirEntry;
use mixdog_core_api::domain::fs::EntryKind;
use mixdog_core_api::domain::fs::FsErrorKind;
use mixdog_core_api::domain::fs::LocatorStat;
use mixdog_core_api::domain::fs::NameGuard;
use mixdog_core_api::domain::fs::ReadRange;
use mixdog_core_api::domain::tool::Tool;
use mixdog_core_api::domain::tool::ToolContext;
use mixdog_core_api::domain::tool::ToolError;
use mixdog_core_api::domain::tool::ToolOutcome;
use mixdog_core_api::domain::tool::ToolOutput;
use mixdog_core_api::domain::tool::ToolSpec;
use mixdog_protocol::JsonValue;
use mixdog_rt::LaneToken;

use super::common::*;
use super::line_index::LineIndex;
use super::line_index::settled;
use super::not_found::list_absent;
use super::not_found::missing_code;
use crate::orch::util::spec_from_def;

mod find;
mod tree;

use find::find_files;
pub(super) use find::uses_relative_time;
#[cfg(test)]
use find::{FindFilter, stat_candidates};
use tree::tree_list;

const LIST_SPEC: &str = include_str!("specs/list.json");
const DEFAULT_PAGE: u64 = 250;
const ABSOLUTE_CAP: usize = 50_000;
const LINE_COUNT_MAX_BYTES: u64 = 2 * 1024 * 1024;
/// The line count of a file past this size is kept for the next listing; reading a smaller one again costs little more
/// than proving it unchanged.
const KEPT_COUNT_MIN_BYTES: u64 = 64 * 1024;

pub struct ListTool {
    spec: ToolSpec,
    counts: LineIndex,
}

impl ListTool {
    pub fn new() -> Self {
        Self { spec: spec_from_def(LIST_SPEC, true, &[]), counts: LineIndex::default() }
    }
}

impl Default for ListTool {
    fn default() -> Self {
        Self::new()
    }
}

struct Row {
    name: String,
    kind: EntryKind,
    path: AbsPath,
    /// Read for a sort by size or time, and then reused by the `meta` columns.
    stat: Option<LocatorStat>,
    ordinal: usize,
}

fn type_name(kind: EntryKind) -> &'static str {
    match kind {
        EntryKind::File => "file",
        EntryKind::Dir => "dir",
        EntryKind::Symlink => "symlink",
        EntryKind::Special => "other",
    }
}

/// `LIST_WALK_TIMEOUT_MS`: how long a walk of the folder may run before the listing is cut and says so.
const WALK_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(20_000);

/// A listing's rows (named by their path under the listed folder), whether a cap cut it (`truncatedByCap`) and the
/// `[warning]` lines of the folders that could not be read.
struct Rows {
    rows: Vec<Row>,
    /// The entries the walk visited, before the type filter (`entriesVisited`).
    visited: usize,
    truncated: bool,
    warnings: Vec<String>,
    raw_path_ties: bool,
    /// The entries the noise filter removed from the folders the walk read.
    noise: usize,
}

/// JS `parseInt(value, 10)` of whatever it is given: it reads the text of the value (a number's, an array's elements joined)
/// up to its first character that is no digit; no digits is `NaN`, here `None`.
pub(super) fn js_parse_int(value: &JsonValue) -> Option<i64> {
    match value {
        // A number's text is in exponent form past 21 digits and below 1e-6, where its first digit stands alone.
        JsonValue::Number(n) => n.as_f64().filter(|f| *f == 0.0 || (1e-6..1e21).contains(&f.abs())).map(|f| f.trunc() as i64),
        JsonValue::String(s) => {
            let text = s.trim_start();
            let (sign, digits) = match text.strip_prefix('-') {
                Some(rest) => (-1, rest),
                None => (1, text.strip_prefix('+').unwrap_or(text)),
            };
            let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
            (end > 0).then(|| sign * digits[..end].parse::<i64>().unwrap_or(i64::MAX))
        }
        JsonValue::Array(items) => items.first().and_then(js_parse_int),
        _ => None,
    }
}

/// `Math.min(Math.max(parseInt(args.depth ?? fallback, 10) || fallback, 1), cap)`: no digits, or 0, is the fallback.
fn clamped_depth(args: &JsonValue, fallback: i64, cap: i64) -> usize {
    args.get("depth").and_then(js_parse_int).filter(|n| *n != 0).unwrap_or(fallback).clamp(1, cap) as usize
}

/// `NOISE_DIR_NAMES` as `walkDir` excludes them: a Windows name matches in any case.
pub(super) fn is_noise(name: &str) -> bool {
    if cfg!(windows) { NOISE_DIRS.iter().any(|noise| noise.eq_ignore_ascii_case(name)) } else { NOISE_DIRS.contains(&name) }
}

/// The entries `walkDir` visits in a folder: no dotted name unless `hidden`, no noise directory unless `include_noise`;
/// adds to `noise` the entries only the noise filter removed (a hidden name the `hidden` filter drops anyway is not one
/// of them).
fn visible_counting(entries: Vec<DirEntry>, hidden: bool, include_noise: bool, noise: &mut usize) -> Vec<DirEntry> {
    entries
        .into_iter()
        .filter(|e| {
            let Some(name) = e.path.as_path().file_name().map(|n| n.to_string_lossy()) else { return false };
            if !hidden && name.starts_with('.') {
                return false;
            }
            let excluded = !include_noise && e.kind == EntryKind::Dir && is_noise(&name);
            *noise += usize::from(excluded);
            !excluded
        })
        .collect()
}

/// What `list` says of the entries its noise filter removed, so a folder holding only noise is not read as empty.
fn noise_note(noise: usize) -> String {
    format!("{noise} noise entries excluded (include_noise:true to show)")
}

/// `displayRelPath`: the entry's path under the listed folder, with forward slashes.
fn row_under(root: &std::path::Path, entry: DirEntry, ordinal: usize) -> Row {
    let name = fwd(entry.path.as_path().strip_prefix(root).unwrap_or(entry.path.as_path()));
    Row { name, kind: entry.kind, path: entry.path, stat: None, ordinal }
}

/// `tryNativeDeepListRows`: a list below the first level asks the search server for every file and directory to `depth`
/// (`rg --files --directories --max-depth`, no ignore file honoured, a dotted name only with `hidden`, nothing inside a
/// noise directory, the directory itself listed), as a broad search: it takes its turn on the broad-search gate. `None`
/// when the request was refused or ran past its budget, or the inventory was cut at the row cap: Node's own walk then
/// answers.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn native_rows(ctx: &ToolContext, abs: &AbsPath, walk: &Walk<'_>) -> Result<Option<Rows>, ToolError> {
    let Walk { depth, hidden, include_noise, kind, .. } = *walk;
    let root = abs.as_path();
    let keep = |entry: &DirEntry| {
        let Ok(rel) = entry.path.as_path().strip_prefix(root) else { return false };
        let mut parts = rel.components().map(|part| part.as_os_str().to_string_lossy());
        let Some(name) = parts.next_back() else { return false };
        (hidden || !name.starts_with('.'))
            && parts.enumerate().all(|(i, part)| i + 1 < depth && (hidden || !part.starts_with('.')) && (include_noise || !is_noise(part.as_ref())))
    };
    let descent = Descent { max_depth: Some(depth), bare: if include_noise { Vec::new() } else { noise_bare() }, bare_dotted: !hidden, guard: None };
    match super::search::broad_listing(ctx, abs, descent, keep, ABSOLUTE_CAP).await {
        Ok(walked) if walked.complete && !walked.capped => {
            let mut visited = 0usize;
            let mut noise = 0usize;
            let mut rows = Vec::new();
            for entry in walked.entries {
                if !include_noise && entry.kind == EntryKind::Dir && entry.path.as_path().file_name().is_some_and(|n| is_noise(&n.to_string_lossy())) {
                    noise += 1;
                    continue;
                }
                let ordinal = visited;
                visited += 1;
                if kind.keeps(entry.kind) {
                    rows.push(row_under(root, entry, ordinal));
                }
            }
            Ok(Some(Rows { rows, visited, truncated: false, warnings: Vec::new(), raw_path_ties: false, noise }))
        }
        Err(e) if matches!(e.code, mixdog_core_api::domain::tool::ToolErrorCode::Cancelled) => Err(e),
        _ => Ok(None),
    }
}

/// `walkDir`'s code for a folder it could not read, as `directoryReadFailureLine` words it.
fn readdir_code(kind: &FsErrorKind) -> &'static str {
    match kind {
        FsErrorKind::NotFound => "ENOENT",
        FsErrorKind::NotADirectory => "ENOTDIR",
        FsErrorKind::PermissionDenied => "EACCES",
        _ => "UNKNOWN",
    }
}

/// The `type` argument of `list` and `find` (`['any', 'file', 'dir'].includes(args.type) ? args.type : 'any'`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum TypeFilter {
    Any,
    File,
    Dir,
}

impl TypeFilter {
    fn of(args: &JsonValue) -> Self {
        match arg_str(args, "type") {
            Some("file") => Self::File,
            Some("dir") => Self::Dir,
            _ => Self::Any,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Any => "any",
            Self::File => "file",
            Self::Dir => "dir",
        }
    }

    fn keeps(self, kind: EntryKind) -> bool {
        match self {
            Self::Any => true,
            Self::File => kind == EntryKind::File,
            Self::Dir => kind == EntryKind::Dir,
        }
    }
}

/// The `sort` argument (`['name', 'mtime', 'size'].includes(args.sort)`), else `fallback`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SortMode {
    Name,
    Mtime,
    Size,
}

impl SortMode {
    fn of(args: &JsonValue, fallback: Self) -> Self {
        match arg_str(args, "sort") {
            Some("name") => Self::Name,
            Some("mtime") => Self::Mtime,
            Some("size") => Self::Size,
            _ => fallback,
        }
    }
}

/// What `list` was asked to collect: the folder's walk and the rows kept of it.
struct Walk<'a> {
    raw: &'a str,
    depth: usize,
    hidden: bool,
    include_noise: bool,
    kind: TypeFilter,
}

/// `collectListRows`: the native inventory when it can serve a deep list, else a depth-first walk of the folder, cut at
/// 50,000 rows or 20 s.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn collect_rows(ctx: &ToolContext, abs: &AbsPath, walk: &Walk<'_>) -> Result<Rows, ToolError> {
    let Walk { raw, depth, hidden, include_noise, kind } = *walk;
    if depth > 1
        && let Some(found) = native_rows(ctx, abs, walk).await?
    {
        return Ok(found);
    }
    let started = mixdog_rt::time::Instant::now();
    let mut out = Rows { rows: Vec::new(), visited: 0, truncated: false, warnings: Vec::new(), raw_path_ties: false, noise: 0 };
    let (root, unsorted) = match guarded(ctx, "list", async {
        if depth == 1 {
            ctx.files.list_dir_for_ranking(ctx.io.interactive, abs.clone(), ABSOLUTE_CAP).await
        } else {
            ctx.files.list_dir(ctx.io.interactive, abs.clone()).await.map(|entries| (entries, false))
        }
    })
    .await?
    {
        Ok(listing) => listing,
        Err(e) => return Err(fs_failure(&e, raw)),
    };
    let mut root = visible_counting(root, hidden, include_noise, &mut out.noise);
    if unsorted {
        // Below the cap only a timeout can make the subset depend on readdir order.
        out.visited = root.iter().take_while(|_| started.elapsed() <= WALK_TIMEOUT).count();
        out.truncated = out.visited < root.len();
        if out.truncated {
            root.sort_unstable_by(|a, b| a.path.cmp(&b.path));
        }
        out.raw_path_ties = true;
        out.rows = root
            .into_iter()
            .take(out.visited)
            .filter(|entry| kind.keeps(entry.kind))
            .enumerate()
            .map(|(ordinal, entry)| row_under(abs.as_path(), entry, ordinal))
            .collect();
        return Ok(out);
    }
    // One level of the walk per stack entry: its entries still to visit, each followed by what lies below it.
    let mut stack = vec![root.into_iter()];
    while let Some(level) = stack.last_mut() {
        let Some(entry) = level.next() else {
            stack.pop();
            continue;
        };
        if started.elapsed() > WALK_TIMEOUT {
            out.truncated = true;
            break;
        }
        out.visited += 1;
        let below = (entry.kind == EntryKind::Dir && stack.len() < depth).then(|| entry.path.clone());
        if kind.keeps(entry.kind) {
            out.rows.push(row_under(abs.as_path(), entry, out.visited - 1));
            if out.rows.len() >= ABSOLUTE_CAP {
                out.truncated = true;
                break;
            }
        }
        if let Some(dir) = below
            && super::common::followable(ctx, &dir).await
        {
            match guarded(ctx, "list", ctx.files.list_dir(ctx.io.interactive, dir.clone())).await? {
                Ok(children) => stack.push(visible_counting(children, hidden, include_noise, &mut out.noise).into_iter()),
                Err(e) => out.warnings.push(format!("[warning] readdir failed ({}): {}", readdir_code(&e.kind), fwd(dir.as_path()))),
            }
        }
    }
    Ok(out)
}

/// `YYYY-MM-DDTHH:MM:SSZ` of a system time (UTC, second precision).
fn iso_utc(t: SystemTime) -> String {
    let secs = t.duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Civil-from-days (proleptic Gregorian).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

#[cfg(unix)]
#[allow(clippy::disallowed_methods, reason = "runs only as an interactive-lane job body (mode_octal)")]
fn unix_mode(path: &std::path::Path) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::symlink_metadata(path).ok().map(|meta| meta.permissions().mode())
}

#[cfg(not(unix))]
fn unix_mode(_: &std::path::Path) -> Option<u32> {
    None
}

/// `_metaModeOctal`: `mode & 0o7777` of the entry's own `lstat` in at least three octal digits. `?` is for a mode that
/// cannot be read: the whole `st_mode`, file type included, is tested, so a file of mode 000 is `000`.
async fn mode_octal(ctx: &ToolContext, path: &AbsPath) -> String {
    let full = path.as_path().to_path_buf();
    let Ok(job) = ctx.io.interactive.submit(&ctx.cancel, move |_| unix_mode(&full)) else { return "?".to_owned() };
    match job.await {
        Ok(Some(mode)) if mode > 0 => format!("{:03o}", mode & 0o7777),
        _ => "?".to_owned(),
    }
}

/// A row's metadata is the entry's own, a link's not its target's (Node `lstat`, `listMetadataForPaths`).
async fn row_stat(ctx: &ToolContext, path: &AbsPath) -> Option<LocatorStat> {
    ctx.files.lstat_for_locator(ctx.io.interactive, path.clone()).await.ok()
}

async fn line_count(ctx: &ToolContext, counts: &LineIndex, path: &AbsPath, len: u64) -> Option<u64> {
    if len > LINE_COUNT_MAX_BYTES || !super::common::followable(ctx, path).await {
        return None;
    }
    if len <= KEPT_COUNT_MIN_BYTES {
        return counted_lines(ctx, path).await;
    }
    let key = path.as_path().to_string_lossy();
    let version = ctx.files.stat(ctx.io.interactive, path.clone()).await.ok().and_then(|stat| settled(&stat));
    if let Some(lines) = version.and_then(|version| counts.lines(&key, &version)) {
        return Some(lines);
    }
    match ctx.files.read_versioned(ctx.io.interactive, path.clone(), 0, LINE_COUNT_MAX_BYTES + 1).await {
        Ok((stat, read)) if read.bytes.len() as u64 <= LINE_COUNT_MAX_BYTES => {
            let lines = lines_of(&read.bytes)?;
            if let Some(version) = settled(&stat) {
                counts.note(&key, version, None, Some(lines));
            }
            Some(lines)
        }
        // It outgrew the limit as it was read.
        Ok(_) => None,
        // It changed as it was read: counted as it comes, and not kept.
        Err(_) => counted_lines(ctx, path).await,
    }
}

async fn counted_lines(ctx: &ToolContext, path: &AbsPath) -> Option<u64> {
    let range = ReadRange { offset: 0, max_len: Some(LINE_COUNT_MAX_BYTES + 1) };
    let read = ctx.files.read(ctx.io.interactive, path.clone(), range).await.ok()?;
    if read.bytes.len() as u64 > LINE_COUNT_MAX_BYTES {
        return None;
    }
    lines_of(&read.bytes)
}

fn lines_of(bytes: &[u8]) -> Option<u64> {
    if bytes.is_empty() {
        return Some(0);
    }
    let (text, _) = decode_text(bytes).ok()?;
    let nl = text.bytes().filter(|b| *b == b'\n').count() as u64;
    Some(if text.ends_with('\n') { nl } else { nl + 1 })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Metadata {
    None,
    Stat,
    Full,
}

impl Metadata {
    fn of(args: &JsonValue) -> Self {
        if arg_bool(args, "meta") {
            Self::Full
        } else if arg_bool(args, "stat_only") {
            Self::Stat
        } else {
            Self::None
        }
    }
}

/// A row's metadata columns but the line count, which is last, and the size of a file whose lines are to be counted.
async fn stat_columns(ctx: &ToolContext, path: &AbsPath, known: Option<LocatorStat>, meta: Metadata) -> (String, Option<u64>) {
    if meta == Metadata::None {
        return (String::new(), None);
    }
    let stat = match known {
        Some(s) => s,
        None => match row_stat(ctx, path).await {
            Some(s) => s,
            None => return (if cfg!(windows) { "\t?\t?".to_owned() } else { "\t?\t?\t?".to_owned() }, None),
        },
    };
    let mtime = stat.modified.map(iso_utc).unwrap_or_else(|| "?".to_owned());
    let columns = if cfg!(windows) { format!("\t{}\t{mtime}", stat.len) } else { format!("\t{}\t{mtime}\t{}", stat.len, mode_octal(ctx, path).await) };
    (columns, (meta == Metadata::Full && stat.kind == EntryKind::File).then_some(stat.len))
}

/// `row` with the line count of its file when `len` asks for one.
async fn with_line_count(ctx: &ToolContext, counts: &LineIndex, path: &AbsPath, (row, len): (String, Option<u64>)) -> String {
    match len {
        Some(len) => line_count(ctx, counts, path, len).await.map_or_else(|| row.clone(), |n| format!("{row}\t{n}")),
        None => row,
    }
}

/// The integer argument `key` of list as Node's guard leaves it (arg-guard.mjs `guardList`, `checkHeadLimit`,
/// `coerceIntegerString`): null is absent; a number must be a finite integer; a numeric string (`-?\d+(\.\d+)?`, trimmed,
/// integral) is its number; a negative value, a fraction and any other type are refused, with the guard's wording
/// (`head_limit` is worded `limit`, the name the model sees).
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
fn guarded_int(args: &JsonValue, key: &str) -> Result<Option<u64>, ToolError> {
    let Some(raw) = args.get(key).filter(|v| !v.is_null()) else { return Ok(None) };
    let coerced = match raw {
        JsonValue::String(s) => {
            let t = mixdog_js::js_trim(s);
            let unsigned = t.strip_prefix('-').unwrap_or(t);
            let (whole, fraction) = unsigned.split_once('.').map_or((unsigned, None), |(w, f)| (w, Some(f)));
            let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
            (digits(whole) && fraction.is_none_or(digits)).then(|| t.parse::<f64>().ok()).flatten().filter(|n| n.is_finite() && n.fract() == 0.0)
        }
        JsonValue::Number(n) => n.as_f64().filter(|n| n.is_finite() && n.fract() == 0.0),
        _ => None,
    };
    let field = if key == "offset" { "offset" } else { "head_limit" };
    let Some(n) = coerced else {
        let got = super::read_legacy::describe_type(raw);
        return Err(invalid(
            field,
            "type",
            if key == "offset" {
                format!("Error: list arg \"offset\" must be a non-negative integer (got {got})")
            } else {
                format!("Error: list arg \"limit\" must be a finite integer (got {got})")
            },
        ));
    };
    if n < 0.0 {
        return Err(invalid(
            field,
            "range",
            if key == "offset" {
                "Error: list arg \"offset\" must be a non-negative integer (got number)".to_owned()
            } else {
                format!("Error: list arg \"limit\" must be >= 0 (0 means no cap); got {}", mixdog_js::number_to_string(n))
            },
        ));
    }
    Ok(Some(n as u64))
}

async fn stat_failure(ctx: &ToolContext, e: &mixdog_core_api::domain::fs::FsError, abs: &AbsPath, raw: &str) -> ToolOutcome {
    match missing_code(&e.kind) {
        Some(code) => Ok(text_output(list_absent(ctx, abs, raw, code).await)),
        None => Err(fs_failure(e, raw)),
    }
}

fn not_a_directory(abs: &AbsPath) -> ToolError {
    fail(mixdog_core_api::domain::tool::ToolErrorCode::Io { os_code: None }, format!("Error: not a directory — {}", fwd(abs.as_path())))
}

/// Reads every row's metadata, [`STATS_AHEAD`] at a time; whether any row had none.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn stat_rows(ctx: &ToolContext, rows: &mut [Row]) -> Result<bool, ToolError> {
    use futures::StreamExt as _;
    guarded(ctx, "list", async {
        let mut stats = futures::stream::FuturesUnordered::new();
        let mut missing = false;
        for row in rows.iter_mut() {
            stats.push(async move {
                row.stat = row_stat(ctx, &row.path).await;
                row.stat.is_none()
            });
            if stats.len() == STATS_AHEAD {
                missing |= stats.next().await.expect("a full set of pending stat requests");
            }
        }
        while let Some(failed) = stats.next().await {
            missing |= failed;
        }
        missing
    })
    .await
}

/// Size and time descend; name collation and then the original display-path tie-breaks are unchanged.
fn row_order(sort: SortMode, raw_path_ties: bool, a: &Row, b: &Row) -> Ordering {
    let size = |row: &Row| row.stat.as_ref().map_or(0, |s| s.len);
    let mtime = |row: &Row| row.stat.as_ref().and_then(|s| s.modified).and_then(|m| m.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
    match sort {
        SortMode::Name => mixdog_js::locale_compare(&a.name, &b.name),
        SortMode::Mtime => mtime(b).cmp(&mtime(a)),
        SortMode::Size => size(b).cmp(&size(a)),
    }
    .then_with(|| a.name.cmp(&b.name))
    .then_with(|| if raw_path_ties { a.path.cmp(&b.path) } else { Ordering::Equal })
    .then_with(|| a.ordinal.cmp(&b.ordinal))
}

#[async_trait]
impl Tool for ListTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    async fn call(&self, ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        super::search::with_broad_times(self.respond(ctx, args)).await
    }
}

impl ListTool {
    async fn respond(&self, ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        // `executeListTool`: the modes the schema does not show.
        match arg_str(&args, "mode") {
            Some("tree") => return tree_list(ctx, &args).await,
            Some("find") => return find_files(ctx, &args).await,
            _ => {}
        }
        // arg-guard.mjs (list): a `path` that is not a string is refused; a null or blank one is the cwd.
        let raw = super::common::optional_path_arg(&args, "path", |got| format!("Error: list arg \"path\" must be string (got {got})"))?.unwrap_or(".");
        let hidden = arg_bool(&args, "hidden");
        let meta = Metadata::of(&args);
        let include_noise = arg_bool(&args, "include_noise");
        let kind = TypeFilter::of(&args);
        let sort = SortMode::of(&args, SortMode::Name);
        let offset = page_offset(&args)?;
        let page = env_default_limit("MIXDOG_LIST_DEFAULT_HEAD_LIMIT", DEFAULT_PAGE as usize);
        let limit = match head_limit(&args)? {
            Some(0) => 0,
            Some(n) => (n as usize).min(page),
            None => page,
        };
        let has_name = arg_str(&args, "name").is_some_and(|name| !name.is_empty());
        let abs = match super::read::guarded_target(ctx, raw).await? {
            Ok(abs) => abs,
            Err(refusal) => return Ok(text_output(refusal)),
        };
        let stat = match guarded(ctx, "list", ctx.files.stat_for_locator(ctx.io.interactive, abs.clone())).await? {
            Ok(s) => s,
            Err(e) if !has_name && has_glob_magic(raw) && !matches!(e.kind, FsErrorKind::PermissionDenied) => {
                return find_files(ctx, &args).await;
            }
            Err(e) => return stat_failure(ctx, &e, &abs, raw).await,
        };
        if stat.kind != EntryKind::Dir {
            if stat.kind != EntryKind::File {
                return Err(not_a_directory(&abs));
            }
            let suffix = with_line_count(ctx, &self.counts, &abs, stat_columns(ctx, &abs, Some(stat), meta).await).await;
            let root_cwd = ctx.cwd.as_path().parent().is_none();
            let shown = if root_cwd { fwd(abs.as_path()) } else { display_path(abs.as_path(), &ctx.cwd) };
            return Ok(text_output(format!("{shown}\tfile{suffix}")));
        }
        let depth = clamped_depth(&args, 1, 10);
        let walk = Walk { raw, depth, hidden, include_noise, kind };
        let Rows { mut rows, visited, truncated, warnings, raw_path_ties, noise } = collect_rows(ctx, &abs, &walk).await?;
        // A sort by size or time reads every row's metadata first (`needsGlobalStat`).
        let mut missing_sort_stat = false;
        let mut cache_safe = meta == Metadata::None;
        if sort != SortMode::Name {
            cache_safe &= rows.iter().all(|row| row.kind != EntryKind::Symlink);
            missing_sort_stat = stat_rows(ctx, &mut rows).await?;
        }
        // Node's `recordDirectoryWalkTelemetry` (`list-tool.mjs:61`): the walk's entries after the hidden and noise
        // filters, up to the cap; the trace row's `payload.integrity`.
        let complete = !truncated && warnings.is_empty() && !missing_sort_stat;
        let integrity = serde_json::json!({
            "kind": "directory-walk",
            "status": if !complete { "partial" } else if visited == 0 { "empty" } else if rows.is_empty() { "filtered-empty" } else { "complete" },
            "entriesVisited": visited,
            "warnings": warnings.len(),
        });
        let text_output = |text: String, complete| {
            let mut output = text_output(text);
            output.meta = Some(serde_json::json!({
                "complete": complete,
                "cacheSafe": cache_safe,
                RESULT_TELEMETRY_META: { "integrity": integrity },
            }));
            output
        };
        let total = rows.len();
        let page = ranked_page(&mut rows, offset, limit, |a, b| row_order(sort, raw_path_ties, a, b));
        let mut lines = page_lines(ctx, &self.counts, page, meta).await?;
        if total.saturating_sub(offset) > page.len() {
            lines.push(window_marker("entries", offset as u64 + 1, (offset + page.len()) as u64, Some(total as u64), Some((offset + page.len()) as u64), None));
        }
        if truncated {
            lines.push(cap_marker(
                &format!("{ABSOLUTE_CAP} rows or {}ms", WALK_TIMEOUT.as_millis()),
                "listing incomplete",
                None,
                "narrow the path or lower depth",
            ));
        }
        lines.extend(warnings);
        if lines.is_empty() {
            return Ok(text_output(empty_message(ctx, &abs, raw, offset, total, hidden, kind, noise).await, complete && meta == Metadata::None));
        }
        if noise > 0 {
            lines.push(noise_note(noise));
        }
        let text = lines.join("\n");
        if text.len() > locator_max_bytes() {
            let (kept, dropped) = cap_lines(&text, locator_max_bytes());
            let shown = lines.len() - dropped;
            let marker = cap_marker(&format_cap_size(locator_max_bytes()), &format!("{shown} rows shown"), Some((offset + shown) as u64), "");
            return Ok(text_output(format!("{kept}\n{marker}"), false));
        }
        // Per-entry metadata may follow a symlink or fail without changing the listing.
        Ok(text_output(text, complete && meta == Metadata::None))
    }
}

/// The rows of `ready` in order, until together they pass what an answer holds: a row after that is cut whatever it says.
async fn rows_within<T>(ready: impl futures::Stream<Item = T>, len: impl Fn(&T) -> usize) -> Vec<T> {
    use futures::StreamExt as _;
    let mut ready = std::pin::pin!(ready);
    let (mut rows, mut bytes) = (Vec::new(), 0);
    while bytes <= locator_max_bytes()
        && let Some(row) = ready.next().await
    {
        bytes += len(&row) + usize::from(!rows.is_empty());
        rows.push(row);
    }
    rows
}

/// The page's rows as `name\ttype`, with the metadata columns when `meta` asks for them. Rows past what the answer holds
/// stay without theirs; they are only counted.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn page_lines(ctx: &ToolContext, counts: &LineIndex, page: &[Row], meta: Metadata) -> Result<Vec<String>, ToolError> {
    use futures::StreamExt as _;
    let bare = |row: &Row| format!("{}\t{}", row.name, type_name(row.kind));
    if meta == Metadata::None {
        return Ok(page.iter().map(bare).collect());
    }
    let items: Vec<_> = page.iter().map(|row| (bare(row), row.path.clone(), row.stat)).collect();
    let mut lines = guarded(ctx, "list", async move {
        let stats = futures::stream::iter(items.into_iter().map(|(bare, path, stat)| async move {
            let (columns, len) = stat_columns(ctx, &path, stat, meta).await;
            (path, (format!("{bare}{columns}"), len))
        }));
        let rows = rows_within(stats.buffered(STATS_AHEAD), |(_, (row, _))| row.len()).await;
        let counted = futures::stream::iter(rows.into_iter().map(|(path, row)| async move { with_line_count(ctx, counts, &path, row).await }));
        rows_within(counted.buffered(STATS_AHEAD), String::len).await
    })
    .await?;
    lines.extend(page[lines.len()..].iter().map(bare));
    Ok(lines)
}

#[allow(clippy::too_many_arguments, reason = "the listing's independent filters and counts")]
async fn empty_message(ctx: &ToolContext, abs: &AbsPath, raw: &str, offset: usize, total: usize, hidden: bool, kind: TypeFilter, noise: usize) -> String {
    if offset > 0 && total > 0 {
        return format!("(no entries after offset={offset}; total={total}) path={raw}");
    }
    if noise > 0 && total == 0 {
        return format!("(no entries shown) {} path={raw}", noise_note(noise));
    }
    if hidden && kind == TypeFilter::Any {
        return "(empty directory)".to_owned();
    }
    let mut filters = Vec::new();
    if kind != TypeFilter::Any {
        filters.push(format!("type={}", kind.name()));
    }
    if hidden {
        return format!("(no entries match filter) {} path={raw}", filters.join(", "));
    }
    let has_hidden = ctx
        .files
        .list_dir(ctx.io.interactive, abs.clone())
        .await
        .map(|es| es.iter().any(|e| e.path.as_path().file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'))))
        .unwrap_or(false);
    filters.push(if has_hidden { "hidden=false (dotfiles present — pass hidden:true to include)" } else { "hidden=false" }.to_owned());
    format!("(no entries match filter) {} path={raw}", filters.join(", "))
}

/// The `offset` argument: a non-negative integer, 0 when absent.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
fn page_offset(args: &JsonValue) -> Result<usize, ToolError> {
    Ok(guarded_int(args, "offset")?.map_or(0, |n| n as usize))
}

/// The `head_limit` argument: `limit` is its short spelling, and `head_limit` wins when it is given (a null counts as not
/// given: `dropUndefinedArgs` removes it first).
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
fn head_limit(args: &JsonValue) -> Result<Option<u64>, ToolError> {
    let spelling = if args.get("head_limit").is_some_and(|v| !v.is_null()) { "head_limit" } else { "limit" };
    guarded_int(args, spelling)
}

/// Partition both ends so a late page doesn't have to sort the prefix either.
/// Include the original ordinal in `compare` when two display paths can tie.
fn ranked_page<T>(rows: &mut [T], offset: usize, limit: usize, mut compare: impl FnMut(&T, &T) -> Ordering) -> &[T] {
    if offset >= rows.len() {
        return &[];
    }
    let end = if limit == 0 { rows.len() } else { offset.saturating_add(limit).min(rows.len()) };
    if end < rows.len() {
        rows.select_nth_unstable_by(end, &mut compare);
    }
    let rows = &mut rows[..end];
    if offset > 0 {
        rows.select_nth_unstable_by(offset, &mut compare);
    }
    let page = &mut rows[offset..];
    page.sort_unstable_by(compare);
    page
}

fn list_completion(text: String, complete: bool, cache_safe: bool) -> ToolOutput {
    let mut output = text_output(text);
    output.meta = Some(serde_json::json!({ "complete": complete, "cacheSafe": cache_safe }));
    output
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "tests build real work trees and inspect filesystem metadata")]
mod list_audit_tests {
    use std::sync::Arc;

    use mixdog_core_api::domain::tool::Tool;
    use mixdog_workspace::localfs::LocalFileService;
    use serde_json::json;

    use super::super::tests::{context_seeded, small_dir, text_of};
    use super::ListTool;

    use std::collections::VecDeque;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

    use async_trait::async_trait;
    use mixdog_core_api::domain::common::{AbsPath, EventSource};
    use mixdog_core_api::domain::fs::{
        DirEntry, EntryKind, FileBytes, FileService, FileStat, FsError, LocatorStat, ReadRange, SearchMatch, SearchRequest, WalkRequest, WriteRequest,
    };
    use mixdog_rt::{DurabilityIo, InteractiveIo, MaintenanceIo};

    #[derive(Default)]
    struct ListSpyState {
        stat_for_locator: AtomicUsize,
        lstat_for_locator: AtomicUsize,
        list_dir: AtomicUsize,
        walk: AtomicUsize,
        stat_locator_paths: Mutex<Vec<AbsPath>>,
        lstat_locator_paths: Mutex<Vec<AbsPath>>,
        synthetic_walk: Mutex<Option<Vec<Result<DirEntry, FsError>>>>,
        symlink_override: Mutex<Vec<AbsPath>>,
    }

    struct VecSource {
        items: VecDeque<Result<DirEntry, FsError>>,
    }

    #[async_trait]
    impl EventSource<Result<DirEntry, FsError>> for VecSource {
        async fn next(&mut self) -> Option<Result<DirEntry, FsError>> {
            self.items.pop_front()
        }

        async fn close(&mut self) {}
    }

    struct ListSpyFileService {
        inner: Arc<dyn FileService>,
        state: Arc<ListSpyState>,
    }

    #[async_trait]
    impl FileService for ListSpyFileService {
        async fn stat(&self, lane: InteractiveIo, path: AbsPath) -> Result<FileStat, FsError> {
            self.inner.stat(lane, path).await
        }

        async fn stat_for_locator(&self, lane: InteractiveIo, path: AbsPath) -> Result<LocatorStat, FsError> {
            self.state.stat_for_locator.fetch_add(1, AtomicOrdering::Relaxed);
            self.state.stat_locator_paths.lock().unwrap().push(path.clone());
            self.inner.stat_for_locator(lane, path).await
        }

        async fn lstat_for_locator(&self, lane: InteractiveIo, path: AbsPath) -> Result<LocatorStat, FsError> {
            self.state.lstat_for_locator.fetch_add(1, AtomicOrdering::Relaxed);
            self.state.lstat_locator_paths.lock().unwrap().push(path.clone());
            let mut stat = self.inner.lstat_for_locator(lane, path.clone()).await?;
            if self.state.symlink_override.lock().unwrap().contains(&path) {
                stat.kind = EntryKind::Symlink;
            }
            Ok(stat)
        }

        async fn read(&self, lane: InteractiveIo, path: AbsPath, range: ReadRange) -> Result<FileBytes, FsError> {
            self.inner.read(lane, path, range).await
        }

        async fn list_dir(&self, lane: InteractiveIo, path: AbsPath) -> Result<Vec<DirEntry>, FsError> {
            self.state.list_dir.fetch_add(1, AtomicOrdering::Relaxed);
            self.inner.list_dir(lane, path).await
        }

        async fn write(&self, lane: DurabilityIo, request: WriteRequest) -> Result<FileStat, FsError> {
            self.inner.write(lane, request).await
        }

        async fn write_batch(&self, lane: DurabilityIo, requests: Vec<WriteRequest>) -> Result<Vec<FileStat>, FsError> {
            self.inner.write_batch(lane, requests).await
        }

        async fn create_dir(&self, lane: DurabilityIo, path: AbsPath, recursive: bool) -> Result<(), FsError> {
            self.inner.create_dir(lane, path, recursive).await
        }

        async fn rename(&self, lane: DurabilityIo, from: AbsPath, to: AbsPath, overwrite: bool) -> Result<(), FsError> {
            self.inner.rename(lane, from, to, overwrite).await
        }

        async fn copy(&self, lane: DurabilityIo, from: AbsPath, to: AbsPath, overwrite: bool) -> Result<(), FsError> {
            self.inner.copy(lane, from, to, overwrite).await
        }

        async fn remove(&self, lane: DurabilityIo, path: AbsPath, recursive: bool) -> Result<(), FsError> {
            self.inner.remove(lane, path, recursive).await
        }

        fn walk(&self, lane: MaintenanceIo, request: WalkRequest) -> Box<dyn EventSource<Result<DirEntry, FsError>>> {
            self.state.walk.fetch_add(1, AtomicOrdering::Relaxed);
            if let Some(items) = self.state.synthetic_walk.lock().unwrap().take() {
                return Box::new(VecSource { items: items.into() });
            }
            self.inner.walk(lane, request)
        }

        fn search_text(&self, lane: MaintenanceIo, request: SearchRequest) -> Box<dyn EventSource<Result<SearchMatch, FsError>>> {
            self.inner.search_text(lane, request)
        }

        fn search_summary(&self, lane: MaintenanceIo, request: SearchRequest) -> Box<dyn EventSource<Result<SearchMatch, FsError>>> {
            self.inner.search_summary(lane, request)
        }
    }

    #[tokio::test]
    async fn find_refuses_unsafe_paths_and_rechecks_swapped_regular_file() {
        let (_dir, root) = small_dir();
        let sub = root.as_path().join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("good.txt"), b"ok\n").unwrap();
        std::fs::write(sub.join("swapped.txt"), b"orig\n").unwrap();

        let good = root.join("sub/good.txt");
        let swapped = root.join("sub/swapped.txt");
        let mut synthetic = vec![Ok(DirEntry { path: good.clone(), kind: EntryKind::File }), Ok(DirEntry { path: swapped.clone(), kind: EntryKind::File })];
        let refused_entries: Vec<AbsPath> = if cfg!(windows) {
            vec![root.join("sub/CON"), root.join("sub/good.txt:hidden"), AbsPath::new(r"\\host\share\secret.txt").unwrap()]
        } else {
            vec![AbsPath::new("/dev/zero").unwrap()]
        };
        for bad in &refused_entries {
            synthetic.push(Ok(DirEntry { path: bad.clone(), kind: EntryKind::File }));
        }

        let state = Arc::new(ListSpyState::default());
        *state.synthetic_walk.lock().unwrap() = Some(synthetic);
        // Simulate `swapped.txt` having been replaced by a symlink between walk and stat.
        state.symlink_override.lock().unwrap().push(swapped.clone());
        let service = Arc::new(ListSpyFileService { inner: Arc::new(LocalFileService::new()), state: state.clone() });
        let ctx = context_seeded(&root, service, Vec::new()).await;

        let out = ListTool::new().call(&ctx, json!({ "mode": "find", "path": ".", "name": "*" })).await.unwrap();
        // Swapped entry fell back to following stat, so cacheSafe must be false.
        assert_eq!(out.meta.as_ref().unwrap()["cacheSafe"], json!(false));
        let (_, text) = text_of(Ok(out));
        assert!(text.contains("sub/good.txt\t"), "{text}");
        assert!(text.contains("sub/swapped.txt\t"), "{text}");
        let lstats = state.lstat_locator_paths.lock().unwrap();
        let stats = state.stat_locator_paths.lock().unwrap();
        for bad in &refused_entries {
            assert!(!lstats.contains(bad), "refused path {bad:?} must never reach lstat_for_locator");
            assert!(!stats.contains(bad), "refused path {bad:?} must never reach stat_for_locator");
        }
        assert!(lstats.contains(&good) && !stats.contains(&good), "plain file must use lstat only");
        assert!(lstats.contains(&swapped) && stats.contains(&swapped), "swapped symlink must fall back to followable + stat_for_locator");

        // Exercise stat_candidates directly with UNC / device paths that would otherwise be filtered by strip_prefix.
        drop(lstats);
        drop(stats);
        state.lstat_locator_paths.lock().unwrap().clear();
        state.stat_locator_paths.lock().unwrap().clear();
        let direct_bad: Vec<DirEntry> = refused_entries
            .iter()
            .map(|p| DirEntry { path: p.clone(), kind: EntryKind::File })
            .chain(std::iter::once(DirEntry { path: good.clone(), kind: EntryKind::File }))
            .collect();
        let filter = super::FindFilter::parse(&json!({})).unwrap();
        let (rows, unstatted, cache_safe) = super::stat_candidates(&ctx, direct_bad, &filter, true).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].path, good);
        assert_eq!(unstatted, 0);
        assert!(cache_safe);
        let lstats = state.lstat_locator_paths.lock().unwrap();
        let stats = state.stat_locator_paths.lock().unwrap();
        for bad in &refused_entries {
            assert!(!lstats.contains(bad), "direct refused path {bad:?} must never reach lstat_for_locator");
            assert!(!stats.contains(bad), "direct refused path {bad:?} must never reach stat_for_locator");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn find_refuses_walked_file_replaced_by_symlink_to_refused_share() {
        let (_dir, root) = small_dir();
        let sub = root.as_path().join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("good.txt"), b"ok\n").unwrap();
        let victim = root.join("sub/victim.txt");
        std::fs::write(victim.as_path(), b"orig\n").unwrap();

        let state = Arc::new(ListSpyState::default());
        // Replace victim with a symlink to a refused UNC share before stat_candidates runs.
        let victim_path = victim.as_path().to_path_buf();
        let entries =
            vec![Ok(DirEntry { path: root.join("sub/good.txt"), kind: EntryKind::File }), Ok(DirEntry { path: victim.clone(), kind: EntryKind::File })];
        std::fs::remove_file(&victim_path).unwrap();
        mixdog_testkit::symlink_file("//host/share/secret.txt", &victim_path);
        *state.synthetic_walk.lock().unwrap() = Some(entries);
        let service = Arc::new(ListSpyFileService { inner: Arc::new(LocalFileService::new()), state: state.clone() });
        let ctx = context_seeded(&root, service, Vec::new()).await;

        let (is_error, text) = text_of(ListTool::new().call(&ctx, json!({ "mode": "find", "path": ".", "name": "*.txt" })).await);
        assert!(!is_error, "{text}");
        assert!(text.contains("sub/good.txt\t"), "{text}");
        assert!(!text.contains("victim.txt"), "{text}");
        assert!(!state.stat_locator_paths.lock().unwrap().contains(&victim), "swapped link to refused share must never reach stat_for_locator");
    }
}
