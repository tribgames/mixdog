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
use super::not_found::list_absent;
use super::not_found::missing_code;
use crate::orch::util::spec_from_def;

const LIST_SPEC: &str = include_str!("specs/list.json");
const DEFAULT_PAGE: u64 = 100;
const ABSOLUTE_CAP: usize = 50_000;
const LINE_COUNT_MAX_BYTES: u64 = 2 * 1024 * 1024;

pub struct ListTool {
    spec: ToolSpec,
}

impl ListTool {
    pub fn new() -> Self {
        Self { spec: spec_from_def(LIST_SPEC, true, &[]) }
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

async fn line_count(ctx: &ToolContext, path: &AbsPath, len: u64) -> Option<u64> {
    if len > LINE_COUNT_MAX_BYTES || !super::common::followable(ctx, path).await {
        return None;
    }
    let bytes = ctx.files.read(ctx.io.interactive, path.clone(), ReadRange::default()).await.ok()?.bytes;
    if bytes.is_empty() {
        return Some(0);
    }
    let (text, _) = decode_text(&bytes).ok()?;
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

async fn meta_suffix(ctx: &ToolContext, path: &AbsPath, known: Option<LocatorStat>, meta: Metadata) -> String {
    if meta == Metadata::None {
        return String::new();
    }
    let stat = match known {
        Some(s) => s,
        None => match row_stat(ctx, path).await {
            Some(s) => s,
            None => return if cfg!(windows) { "\t?\t?".to_owned() } else { "\t?\t?\t?".to_owned() },
        },
    };
    let mtime = stat.modified.map(iso_utc).unwrap_or_else(|| "?".to_owned());
    let lines = if meta == Metadata::Full && stat.kind == EntryKind::File {
        line_count(ctx, path, stat.len).await.map(|n| format!("\t{n}")).unwrap_or_default()
    } else {
        String::new()
    };
    if cfg!(windows) { format!("\t{}\t{mtime}{lines}", stat.len) } else { format!("\t{}\t{mtime}\t{}{lines}", stat.len, mode_octal(ctx, path).await) }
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
    let (field, name) = if key == "offset" { ("offset", "offset") } else { ("head_limit", "limit") };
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
                format!("Error: list arg \"{name}\" must be >= 0 (0 means no cap); got {}", mixdog_js::number_to_string(n))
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
            let suffix = meta_suffix(ctx, &abs, Some(stat), meta).await;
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
        let mut lines = Vec::with_capacity(page.len() + 1);
        if meta == Metadata::None {
            for row in page {
                lines.push(format!("{}\t{}", row.name, type_name(row.kind)));
            }
        } else {
            use futures::StreamExt as _;
            let items: Vec<_> = page.iter().map(|row| (row.name.clone(), row.kind, row.path.clone(), row.stat)).collect();
            let rendered = guarded(ctx, "list", async move {
                futures::stream::iter(items.into_iter().map(|(name, kind, path, stat)| async move {
                    let suffix = meta_suffix(ctx, &path, stat, meta).await;
                    format!("{name}\t{}{suffix}", type_name(kind))
                }))
                .buffered(STATS_AHEAD)
                .collect::<Vec<_>>()
                .await
            })
            .await?;
            lines.extend(rendered);
        }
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

// ---- a glob-shaped path: Node's `list` answers it with its name search (`executeFindFilesTool`) ----

const FIND_ABSOLUTE_CAP: usize = 50_000;
const MAX_BRACE_VARIANTS: usize = 256;
const MAX_PATTERN_LENGTH: usize = 1024;
const MAX_REGEX_BODY_LENGTH: usize = 16_384;

/// Node `expandBraces`: the first innermost `{a,b}` expanded, recursively.
fn expand_braces(pattern: &str, out: &mut Vec<String>, prefix: &str) -> Result<(), String> {
    let open = pattern.char_indices().find(|&(i, c)| c == '{' && pattern[i + 1..].find(['{', '}']).is_some_and(|j| pattern.as_bytes()[i + 1 + j] == b'}'));
    let Some((start, _)) = open else {
        if out.len() >= MAX_BRACE_VARIANTS {
            return Err(format!("glob brace expansion exceeds {MAX_BRACE_VARIANTS} variants"));
        }
        out.push(format!("{prefix}{pattern}"));
        return Ok(());
    };
    let end = start + 1 + pattern[start + 1..].find('}').unwrap_or(0);
    let (before, after) = (&pattern[..start], &pattern[end + 1..]);
    for part in pattern[start + 1..end].split(',') {
        expand_braces(after, out, &format!("{prefix}{before}{part}"))?;
    }
    Ok(())
}

/// Node `compileVariant`: `**/` any directories, `**` anything, `*` and `?` within a segment, `[...]` a class.
fn compile_variant(variant: &str) -> String {
    let chars: Vec<char> = variant.chars().collect();
    let mut body = String::new();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        match ch {
            '*' if chars.get(i + 1) == Some(&'*') && chars.get(i + 2) == Some(&'/') => {
                body.push_str("(?:.*/)?");
                i += 2;
            }
            '*' if chars.get(i + 1) == Some(&'*') => {
                body.push_str(".*");
                i += 1;
            }
            '*' => body.push_str("[^/]*"),
            '?' => body.push_str("[^/]"),
            '[' => {
                let mut j = i + 1;
                let negate = matches!(chars.get(j), Some('!' | '^'));
                if negate {
                    j += 1;
                }
                let inner_start = j;
                if chars.get(j) == Some(&']') {
                    j += 1;
                }
                while j < chars.len() && chars[j] != ']' {
                    j += 1;
                }
                if j < chars.len() && j > inner_start {
                    let inner: String =
                        chars[inner_start..j].iter().map(|c| if matches!(c, '\\' | '[' | '&' | '~') { format!("\\{c}") } else { c.to_string() }).collect();
                    body.push_str(&format!("[{}{inner}]", if negate { "^" } else { "" }));
                    i = j;
                } else {
                    body.push_str("\\[");
                }
            }
            '.' | '+' | '^' | '$' | '{' | '}' | '(' | ')' | '|' | ']' | '\\' => {
                body.push('\\');
                body.push(ch);
            }
            _ => body.push(ch),
        }
        i += 1;
    }
    body
}

/// Node `compileSimpleGlob`: a case-insensitive whole-subject regex, with its DoS caps.
fn compile_simple_glob(pattern: &str) -> Result<regex::Regex, String> {
    let pattern = if cfg!(windows) { pattern.replace('\\', "/") } else { pattern.to_owned() };
    let length = pattern.encode_utf16().count();
    if length > MAX_PATTERN_LENGTH {
        return Err(format!("glob pattern length {length} exceeds limit {MAX_PATTERN_LENGTH}"));
    }
    let mut variants = Vec::new();
    expand_braces(&pattern, &mut variants, "")?;
    let compiled: Vec<String> = variants.iter().map(|v| compile_variant(v)).collect();
    let body = if compiled.len() == 1 { compiled[0].clone() } else { format!("(?:{})", compiled.join("|")) };
    if body.len() > MAX_REGEX_BODY_LENGTH {
        return Err(format!("glob regex body length {} exceeds limit {MAX_REGEX_BODY_LENGTH}", body.len()));
    }
    regex::Regex::new(&format!("(?i)^{body}$")).map_err(|e| e.to_string())
}

/// Node `formatListSize`: `-` for a directory, else KB (at least 1) or MB.
fn format_list_size(kind: EntryKind, bytes: u64) -> String {
    if kind == EntryKind::Dir {
        return "-".to_owned();
    }
    if bytes >= 1024 * 1024 {
        return format!("{:.1}MB", bytes as f64 / (1024.0 * 1024.0));
    }
    format!("{}KB", ((bytes as f64 / 1024.0).round() as u64).max(1))
}

struct FoundRow {
    path: AbsPath,
    order_path: String,
    ordinal: usize,
    kind: EntryKind,
    size: u64,
    /// Milliseconds since the epoch; 0 when unknown.
    mtime: f64,
    known: bool,
}

/// The type, size and modified-window filters of `find`; a date that does not parse fails the call, since a caller who
/// passed a filter believes the listing is filtered.
struct FindFilter {
    kind: TypeFilter,
    min_size: Option<f64>,
    max_size: Option<f64>,
    after: Option<f64>,
    before: Option<f64>,
}

impl FindFilter {
    fn parse(args: &JsonValue) -> Result<Self, ToolError> {
        let window = |key: &str| -> Result<Option<f64>, ToolError> {
            let given = args.get(key).filter(|v| match v {
                JsonValue::Null | JsonValue::Bool(false) => false,
                JsonValue::String(s) => !s.is_empty(),
                JsonValue::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
                _ => true,
            });
            match given {
                None => Ok(None),
                Some(value) => parse_modified_time(value).map(Some).ok_or_else(|| invalid_window(key, value)),
            }
        };
        let (after, before) = (window("modified_after")?, window("modified_before")?);
        let number = |key: &str| args.get(key).and_then(JsonValue::as_f64);
        let min_size = number("min_size").filter(|n| *n > 0.0);
        let max_size = number("max_size").filter(|n| *n >= 0.0);
        let kind = TypeFilter::of(args);
        let kind = if (min_size.is_some() || max_size.is_some()) && kind == TypeFilter::Any { TypeFilter::File } else { kind };
        Ok(Self { kind, min_size, max_size, after, before })
    }

    fn needs_stat(&self) -> bool {
        self.kind != TypeFilter::Any || self.min_size.is_some() || self.max_size.is_some() || self.after.is_some() || self.before.is_some()
    }

    fn admits(&self, stat: &LocatorStat, mtime: f64) -> bool {
        let is_file = stat.kind == EntryKind::File;
        !((self.kind == TypeFilter::File && !is_file)
            || (self.kind == TypeFilter::Dir && stat.kind != EntryKind::Dir)
            || (is_file && (self.min_size.is_some_and(|m| (stat.len as f64) < m) || self.max_size.is_some_and(|m| (stat.len as f64) > m)))
            || self.after.is_some_and(|a| mtime < a)
            || self.before.is_some_and(|b| mtime > b))
    }
}

fn contains_ignore_case(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if haystack.is_ascii() && needle_lower.is_ascii() {
        let needle = needle_lower.as_bytes();
        return haystack.len() >= needle.len() && haystack.as_bytes().windows(needle.len()).any(|w| w.eq_ignore_ascii_case(needle));
    }
    haystack.to_lowercase().contains(needle_lower)
}

/// The `name` argument as rg's `--iglob` and the matcher see it (`findNameMatcher`).
struct NameMatch {
    compiled: Option<(regex::Regex, Option<regex::Regex>)>,
    lowered: Option<String>,
    has_path: bool,
    #[cfg(test)]
    evals: std::sync::atomic::AtomicUsize,
}

impl NameMatch {
    fn new(pattern: Option<&str>) -> Result<Self, ToolError> {
        let is_glob = pattern.is_some_and(|n| n.contains(['*', '?', '[', ']', '{', '}']));
        let has_path = pattern.is_some_and(|n| n.contains(['/', '\\']));
        let compiled = match pattern.filter(|_| is_glob) {
            None => None,
            Some(pattern) => {
                let glob_error = |message: String| invalid("path", "glob", format!("Error: {message}"));
                let whole = compile_simple_glob(pattern).map_err(glob_error)?;
                let rest = pattern.strip_prefix("**/").map(compile_simple_glob).transpose().map_err(glob_error)?;
                Some((whole, rest))
            }
        };
        Ok(Self {
            compiled,
            lowered: pattern.map(str::to_lowercase),
            has_path,
            #[cfg(test)]
            evals: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    fn has_pattern(&self) -> bool {
        self.compiled.is_some() || self.lowered.is_some()
    }

    fn matches_str(&self, subject: &str) -> bool {
        #[cfg(test)]
        self.evals.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        match (&self.compiled, &self.lowered) {
            (Some((whole, rest)), _) => whole.is_match(subject) || rest.as_ref().is_some_and(|r| r.is_match(subject)),
            (None, Some(fragment)) => contains_ignore_case(subject, fragment.as_str()),
            (None, None) => true,
        }
    }

    /// Whether `path` under `root` survives `find`: enforces depth, name, hidden, and noise ancestor rules without
    /// allocating a `Vec<String>` per entry or re-evaluating the matcher on unblocked ancestors.
    fn keeps(&self, root: &std::path::Path, path: &std::path::Path, depth: Option<usize>, hidden: bool, include_noise: bool) -> bool {
        let Ok(rel) = path.strip_prefix(root) else { return false };
        let has_pattern = self.has_pattern();
        if !self.has_path {
            let mut comps = rel.components();
            let Some(last) = comps.next_back() else { return false };
            let last = last.as_os_str().to_string_lossy();
            // With no name rg has no glob to whitelist the entry, so a dotted one is skipped unless `hidden`.
            if !has_pattern && !hidden && last.starts_with('.') {
                return false;
            }
            if has_pattern && !self.matches_str(&last) {
                return false;
            }
            let mut seen_noise = false;
            let mut len = 1usize;
            for comp in comps {
                len += 1;
                if depth.is_some_and(|d| len > d) {
                    return false;
                }
                let part = comp.as_os_str().to_string_lossy();
                let blocked = (!include_noise && seen_noise) || (!hidden && part.starts_with('.'));
                if blocked && !(has_pattern && self.matches_str(&part)) {
                    return false;
                }
                if !include_noise && !seen_noise && is_noise(&part) {
                    seen_noise = true;
                }
            }
            return depth.is_none_or(|d| len <= d);
        }
        let mut count = 0usize;
        let mut bytes = 0usize;
        for comp in rel.components() {
            count += 1;
            if depth.is_some_and(|d| count > d) {
                return false;
            }
            bytes += comp.as_os_str().len() + 1;
        }
        if count == 0 {
            return false;
        }
        let mut rel_fwd = String::with_capacity(bytes.saturating_sub(1));
        for comp in rel.components() {
            if !rel_fwd.is_empty() {
                rel_fwd.push('/');
            }
            rel_fwd.push_str(&comp.as_os_str().to_string_lossy());
        }
        if !self.matches_str(&rel_fwd) {
            return false;
        }
        let mut seen_noise = false;
        let mut end = 0usize;
        for part in rel_fwd.split('/') {
            let next_end = if end == 0 { part.len() } else { end + 1 + part.len() };
            if next_end == rel_fwd.len() {
                break;
            }
            end = next_end;
            let blocked = (!include_noise && seen_noise) || (!hidden && part.starts_with('.'));
            if blocked && !self.matches_str(&rel_fwd[..end]) {
                return false;
            }
            if !include_noise && !seen_noise && is_noise(part) {
                seen_noise = true;
            }
        }
        true
    }

    /// The same rule the walk's `keep` applies to each ancestor, handed to the walk as data: a folder it fails is not entered.
    /// With no name no folder is named, so a folder inside a noise folder (unless `include_noise`), or a dotted one (without
    /// `hidden`), fails; the noise folder itself is entered, as `keep` keeps its direct children.
    fn guard(&self, hidden: bool, include_noise: bool) -> NameGuard {
        NameGuard {
            whole: self.compiled.as_ref().map(|(whole, _)| whole.as_str().to_owned()),
            rest: self.compiled.as_ref().and_then(|(_, rest)| rest.as_ref()).map(|rest| rest.as_str().to_owned()),
            fragment: if self.compiled.is_none() { self.lowered.clone() } else { None },
            path: self.has_path,
            noise: if include_noise { Vec::new() } else { NOISE_DIRS.iter().map(|n| (*n).to_owned()).collect() },
            dotted: !hidden,
        }
    }
}

/// Non-following stat for a walked candidate whose directory passed [`super::common::admit_dirs`]: walked regular files
/// and directories are checked via `lstat_for_locator` (binding admission to the object read), while any entry that
/// changed kind or was not walked as a plain file/dir runs full [`super::common::followable`] before `stat_for_locator`.
async fn stat_find_entry(ctx: &ToolContext, roots: &[String], allowed_dirs: &HashSet<PathBuf>, entry: &DirEntry) -> Option<(Option<LocatorStat>, bool)> {
    match entry.kind {
        EntryKind::File => {
            if let Some(parent) = entry.path.as_path().parent() {
                if !allowed_dirs.contains(parent) {
                    return None;
                }
                if super::path_admit::judge(roots, &entry.path.as_path().to_string_lossy(), super::path_admit::Access::Read).is_some() {
                    return None;
                }
                return match mixdog_rt::time::timeout(FIND_STAT_DEADLINE, ctx.files.lstat_for_locator(ctx.io.interactive, entry.path.clone())).await {
                    Ok(Ok(stat)) if stat.kind == EntryKind::File => Some((Some(stat), false)),
                    Ok(Ok(stat)) => {
                        if !super::common::followable(ctx, &entry.path).await {
                            return None;
                        }
                        let target = mixdog_rt::time::timeout(FIND_STAT_DEADLINE, ctx.files.stat_for_locator(ctx.io.interactive, entry.path.clone()))
                            .await
                            .ok()
                            .and_then(Result::ok);
                        Some((target, stat.kind == EntryKind::Symlink))
                    }
                    Ok(Err(_)) | Err(_) => Some((None, false)),
                };
            }
        }
        EntryKind::Dir => {
            if !allowed_dirs.contains(entry.path.as_path()) {
                return None;
            }
            return match mixdog_rt::time::timeout(FIND_STAT_DEADLINE, ctx.files.lstat_for_locator(ctx.io.interactive, entry.path.clone())).await {
                Ok(Ok(stat)) if stat.kind == EntryKind::Dir => Some((Some(stat), false)),
                Ok(Ok(stat)) => {
                    if !super::common::followable(ctx, &entry.path).await {
                        return None;
                    }
                    let target = mixdog_rt::time::timeout(FIND_STAT_DEADLINE, ctx.files.stat_for_locator(ctx.io.interactive, entry.path.clone()))
                        .await
                        .ok()
                        .and_then(Result::ok);
                    Some((target, stat.kind == EntryKind::Symlink))
                }
                Ok(Err(_)) | Err(_) => Some((None, false)),
            };
        }
        EntryKind::Symlink | EntryKind::Special => {}
    }
    if !super::common::followable(ctx, &entry.path).await {
        return None;
    }
    let stat = mixdog_rt::time::timeout(FIND_STAT_DEADLINE, ctx.files.stat_for_locator(ctx.io.interactive, entry.path.clone())).await.ok().and_then(Result::ok);
    Some((stat, entry.kind == EntryKind::Symlink))
}

/// Node `statPathsForMtime(candidates, …, 64, { deadlineMs: FIND_STAT_DEADLINE_MS })`: 64 stats at a time, each bounded by
/// the metadata deadline; one that fails or does not answer in time is listed with `-`, or left out when a size, type or
/// date filter needs its metadata. Returns the rows, how many had no metadata, and whether the answer is cache-safe.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn stat_candidates(ctx: &ToolContext, entries: Vec<DirEntry>, filter: &FindFilter, cache_safe: bool) -> Result<(Vec<FoundRow>, usize, bool), ToolError> {
    use futures::StreamExt as _;
    let mut dirs: HashSet<PathBuf> = HashSet::new();
    for entry in &entries {
        match entry.kind {
            EntryKind::File => {
                if let Some(parent) = entry.path.as_path().parent()
                    && !dirs.contains(parent)
                {
                    dirs.insert(parent.to_path_buf());
                }
            }
            EntryKind::Dir => {
                let dir = entry.path.as_path();
                if !dirs.contains(dir) {
                    dirs.insert(dir.to_path_buf());
                }
            }
            EntryKind::Symlink | EntryKind::Special => {}
        }
    }
    let allowed_dirs = guarded(ctx, "list", super::common::admit_dirs(ctx, dirs.into_iter().collect())).await??;
    let roots = super::path_admit::roots_of(ctx.cwd.as_path());
    guarded(ctx, "list", async {
        let mut stats = futures::stream::iter(entries.into_iter().enumerate().map(|(ordinal, entry)| {
            let roots = &roots;
            let allowed_dirs = &allowed_dirs;
            async move {
                let result = stat_find_entry(ctx, roots, allowed_dirs, &entry).await;
                (ordinal, entry, result)
            }
        }))
        .buffered(STATS_AHEAD);
        let mut rows = Vec::new();
        let mut unstatted = 0usize;
        let mut cache_safe = cache_safe;
        while let Some((ordinal, entry, result)) = stats.next().await {
            let Some((stat, followed_link)) = result else { continue };
            // Filtering and ordering use stat, which follows even links that do not survive the final filter.
            cache_safe &= !followed_link;
            let (kind, size, mtime, known) = if let Some(s) = stat {
                let mtime = s.modified.and_then(|m| m.duration_since(UNIX_EPOCH).ok()).map_or(0.0, |d| d.as_secs_f64() * 1000.0);
                if !filter.admits(&s, mtime) {
                    continue;
                }
                (if s.kind == EntryKind::Dir { EntryKind::Dir } else { EntryKind::File }, s.len, mtime, true)
            } else {
                unstatted += 1;
                if filter.needs_stat() {
                    continue;
                }
                (EntryKind::File, 0, 0.0, false)
            };
            rows.push(FoundRow { order_path: fwd(entry.path.as_path()), ordinal, path: entry.path, kind, size, mtime, known });
        }
        (rows, unstatted, cache_safe)
    })
    .await
}

fn found_line(row: &FoundRow, root: &std::path::Path) -> String {
    let shown = display_under(row.path.as_path(), root);
    if !row.known {
        return format!("{shown}\t-\t-");
    }
    let mtime = if row.mtime == 0.0 {
        "-".to_owned()
    } else {
        let at = UNIX_EPOCH + std::time::Duration::from_millis(row.mtime as u64);
        iso_utc(at).trim_end_matches('Z').replacen('T', " ", 1)
    };
    format!("{shown}\t{}\t{mtime}", format_list_size(row.kind, row.size))
}

/// Node `FIND_STAT_DEADLINE_MS`: how long one candidate's metadata is awaited.
const FIND_STAT_DEADLINE: std::time::Duration = std::time::Duration::from_millis(1_000);

const RELATIVE_WINDOW_MS: [(char, f64); 3] = [('m', 60_000.0), ('h', 3_600_000.0), ('d', 86_400_000.0)];

/// `parseModifiedTime`: a relative window (`90m`, `12h`, `7d`) back from now, or an ISO date/time; `None` when it is neither.
fn relative_window(text: &str) -> Option<f64> {
    let split = text.len().checked_sub(1).filter(|end| *end > 0 && text.is_char_boundary(*end))?;
    let (count, unit) = text.split_at(split);
    if !count.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (_, window) = RELATIVE_WINDOW_MS.iter().find(|(u, _)| unit.starts_with(*u))?;
    Some(count.parse::<f64>().ok()? * window)
}

pub(super) fn uses_relative_time(args: &JsonValue) -> bool {
    ["modified_after", "modified_before"].iter().any(|key| arg_str(args, key).and_then(relative_window).is_some())
}

fn parse_modified_time(value: &JsonValue) -> Option<f64> {
    let text = value.as_str()?;
    if let Some(window) = relative_window(text) {
        return Some(chrono::Utc::now().timestamp_millis() as f64 - window);
    }
    let time = mixdog_js::time::date_parse(text);
    (!time.is_nan()).then_some(time)
}

/// `invalidWindowError`.
fn invalid_window(field: &str, value: &JsonValue) -> ToolError {
    invalid(
        field,
        "window",
        format!(
            "Error: invalid {field} {}; expected an ISO date/time or a relative window like 90m / 12h / 7d",
            serde_json::to_string(value).unwrap_or_default()
        ),
    )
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

/// `executeFindFilesTool`, which `list` answers with for `mode: "find"` and for a glob-shaped `path` with no `name`: an rg
/// inventory under the static base (`--files --directories --no-ignore`, the noise-tree excludes, `--iglob` of the rest),
/// filtered by the name (a glob when it holds a wildcard, else a case-insensitive substring), the type, the size and the
/// modified window, sorted (newest first unless `sort` says otherwise) and paged.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn find_files(ctx: &ToolContext, args: &JsonValue) -> ToolOutcome {
    let raw = super::common::optional_path_arg(args, "path", |got| format!("Error: list arg \"path\" must be string (got {got})"))?.unwrap_or(".");
    let mut input = raw.to_owned();
    let mut name_pattern = arg_str(args, "name").filter(|n| !n.is_empty()).map(str::to_owned);
    if name_pattern.is_none() && has_glob_magic(raw) {
        let (base, rest) = extract_glob_base_directory(raw);
        input = base.unwrap_or_else(|| ".".to_owned());
        name_pattern = Some(rest);
    }
    let name_pattern = name_pattern.map(|n| n.trim_start_matches('/').to_owned()).filter(|n| !n.is_empty());
    let filter = FindFilter::parse(args)?;
    let sort = SortMode::of(args, SortMode::Mtime);
    let limit = head_limit(args)?.map_or(DEFAULT_PAGE as usize, |n| n as usize);
    let offset = page_offset(args)?;
    let (hidden, include_noise) = (arg_bool(args, "hidden"), arg_bool(args, "include_noise"));
    let depth = args.get("depth").filter(|v| !v.is_null()).map(|v| js_parse_int(v).filter(|n| *n != 0).unwrap_or(1).max(1) as usize);
    let name = NameMatch::new(name_pattern.as_deref())?;
    let root = match super::read::guarded_target(ctx, &input).await? {
        Ok(root) => root,
        Err(refusal) => return Ok(text_output(refusal)),
    };
    let stat = match guarded(ctx, "list", ctx.files.stat_for_locator(ctx.io.interactive, root.clone())).await? {
        Ok(s) => s,
        Err(e) => return stat_failure(ctx, &e, &root, &input).await,
    };
    if stat.kind != EntryKind::Dir {
        return Err(not_a_directory(&root));
    }
    let root_path = root.as_path().to_path_buf();
    let descent = Descent { max_depth: depth, guard: Some(name.guard(hidden, include_noise)), ..Descent::default() };
    let walked = super::search::walk_inventory(
        ctx,
        &root,
        descent,
        |entry| name.keeps(&root_path, entry.path.as_path(), depth, hidden, include_noise),
        FIND_ABSOLUTE_CAP,
    )
    .await?;
    let (mut rows, unstatted, cache_safe) = stat_candidates(ctx, walked.entries, &filter, !uses_relative_time(args)).await?;
    let total = rows.len();
    let page = ranked_page(&mut rows, offset, limit, |a, b| {
        match sort {
            SortMode::Name => mixdog_js::locale_compare(&a.order_path, &b.order_path),
            SortMode::Size => b.size.cmp(&a.size),
            SortMode::Mtime => b.mtime.total_cmp(&a.mtime),
        }
        .then_with(|| a.order_path.cmp(&b.order_path))
        .then_with(|| a.ordinal.cmp(&b.ordinal))
    });
    let mut lines: Vec<String> = page.iter().map(|row| found_line(row, &root_path)).collect();
    if total.saturating_sub(offset) > page.len() {
        let next = (offset + page.len()) as u64;
        lines.push(window_marker("entries", offset as u64 + 1, next, Some(total as u64), Some(next), None));
    }
    if walked.capped {
        lines.push(cap_marker(&format!("{FIND_ABSOLUTE_CAP} matches"), "walk cut, global sort inexact", None, "narrow the scope (path/name/modified_after)"));
    }
    if !walked.complete {
        lines.push("... walk INCOMPLETE (file enumeration timed out); matches are missing — narrow the scope (path/name/depth) and re-run".to_owned());
    }
    if unstatted > 0 {
        lines.push(format!(
            "... {unstatted} path(s) had no metadata within 1000ms; {}",
            if filter.needs_stat() { "excluded because a size/type/date filter is active" } else { "listed with \"-\" for size/date" }
        ));
    }
    let complete = walked.complete && !walked.capped && unstatted == 0;
    let text = if lines.is_empty() { "(no matches)".to_owned() } else { lines.join("\n") };
    Ok(list_completion(text, complete, cache_safe))
}

fn list_completion(text: String, complete: bool, cache_safe: bool) -> ToolOutput {
    let mut output = text_output(text);
    output.meta = Some(serde_json::json!({ "complete": complete, "cacheSafe": cache_safe }));
    output
}

/// `TREE_BRANCH_LINE_CAP`: the body rows a tree shows when its walk has no `head_limit` to stop at.
const TREE_BRANCH_LINE_CAP: usize = 500;

/// One level of a tree walk: its entries (directories first, then by name), the next to visit, and the prefix its rows carry.
struct TreeLevel {
    entries: Vec<DirEntry>,
    next: usize,
    prefix: String,
}

fn tree_level(mut entries: Vec<DirEntry>, prefix: String) -> TreeLevel {
    let name = |e: &DirEntry| e.path.as_path().file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    entries.sort_by(|a, b| {
        let (ad, bd) = (a.kind == EntryKind::Dir, b.kind == EntryKind::Dir);
        bd.cmp(&ad).then_with(|| mixdog_js::locale_compare(&name(a), &name(b)))
    });
    TreeLevel { entries, next: 0, prefix }
}

/// The tree's branch lines, the readdir warnings and the count of noise entries left out, gathered depth-first until
/// `gather_cap` lines are in (no stop when `limit` is 0).
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn walk_tree(ctx: &ToolContext, abs: &AbsPath, walk: &Walk<'_>, limit: u64, gather_cap: usize) -> Result<(Vec<String>, Vec<String>, usize), ToolError> {
    let Walk { raw, depth, hidden, include_noise, .. } = *walk;
    let root = match guarded(ctx, "list", ctx.files.list_dir(ctx.io.interactive, abs.clone())).await? {
        Ok(entries) => entries,
        Err(e) => return Err(fs_failure(&e, raw)),
    };
    let mut body: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut noise = 0usize;
    let mut stack = vec![tree_level(visible_counting(root, hidden, include_noise, &mut noise), String::new())];
    while let Some(level) = stack.last_mut() {
        let Some(entry) = level.entries.get(level.next).cloned() else {
            stack.pop();
            continue;
        };
        let is_last = level.next + 1 == level.entries.len();
        level.next += 1;
        let prefix = level.prefix.clone();
        let is_dir = entry.kind == EntryKind::Dir;
        let name = entry.path.as_path().file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        body.push(format!("{prefix}{}{name}{}", if is_last { "└── " } else { "├── " }, if is_dir { "/" } else { "" }));
        if limit != 0 && body.len() >= gather_cap {
            break;
        }
        if is_dir && stack.len() < depth && super::common::followable(ctx, &entry.path).await {
            let child_prefix = format!("{prefix}{}", if is_last { "    " } else { "│   " });
            match guarded(ctx, "list", ctx.files.list_dir(ctx.io.interactive, entry.path.clone())).await? {
                Ok(children) => stack.push(tree_level(visible_counting(children, hidden, include_noise, &mut noise), child_prefix)),
                Err(e) => warnings.push(format!("[warning] readdir failed ({}): {}", readdir_code(&e.kind), fwd(entry.path.as_path()))),
            }
        }
    }
    Ok((body, warnings, noise))
}

/// `executeTreeTool`: `mode: "tree"`, the folder as indented branch lines, directories first, to `depth` (default 3, at most
/// 6), paged by `offset` and `head_limit` (default 200).
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn tree_list(ctx: &ToolContext, args: &JsonValue) -> ToolOutcome {
    let raw = super::common::optional_path_arg(args, "path", |got| format!("Error: list arg \"path\" must be string (got {got})"))?.unwrap_or(".");
    let depth = clamped_depth(args, 3, 6);
    let (hidden, include_noise) = (arg_bool(args, "hidden"), arg_bool(args, "include_noise"));
    let limit = head_limit(args)?.unwrap_or(env_default_limit("MIXDOG_LIST_DEFAULT_HEAD_LIMIT", 200) as u64);
    let offset = page_offset(args)?;
    let abs = match super::read::guarded_target(ctx, raw).await? {
        Ok(abs) => abs,
        Err(refusal) => return Ok(text_output(refusal)),
    };
    let stat = match guarded(ctx, "list", ctx.files.stat(ctx.io.interactive, abs.clone())).await? {
        Ok(s) => s,
        Err(e) => return stat_failure(ctx, &e, &abs, raw).await,
    };
    if stat.kind != EntryKind::Dir {
        return Err(not_a_directory(&abs));
    }
    // The walk stops once the window and one more row are in (`treeGatherCap`); with `head_limit: 0` it runs to the end.
    let gather_cap = if limit > 0 { offset + limit as usize + 1 } else { offset + TREE_BRANCH_LINE_CAP + 1 };
    // The walk below the folder is a broad search: it takes its turn and is bounded as a deep list's inventory is.
    let tree = Walk { raw, depth, hidden, include_noise, kind: TypeFilter::Any };
    let walk = |_budget: u64| walk_tree(ctx, &abs, &tree, limit, gather_cap);
    let (body, warnings, noise) = super::search::broad_tree(ctx, walk).await?;
    // `renderTreeOutput`: `head_limit: 0` is no cap.
    let windowed = body.get(offset..).unwrap_or(&[]);
    let branch_limit = if limit == 0 { windowed.len() } else { limit as usize };
    let shown = &windowed[..windowed.len().min(branch_limit)];
    let mut lines = vec![format!("{}/", fwd(abs.as_path()))];
    lines.extend(shown.iter().cloned());
    if windowed.len() > shown.len() {
        // The walk stops gathering at the cap, so a body that filled it has an unknown total: `N+` keeps the caller paging.
        let total = if body.len() >= gather_cap { format!("{}+", body.len()) } else { body.len().to_string() };
        let next = offset + shown.len();
        lines.push(format!("[entries {}-{next} of {total}; offset:{next} for more]", offset + 1));
    }
    let complete = warnings.is_empty();
    if noise > 0 {
        lines.push(noise_note(noise));
    }
    lines.extend(warnings);
    let text = lines.join("\n");
    if text.len() > super::common::output_max_bytes() {
        let kept = byte_prefix(&text, super::common::output_max_bytes());
        return Ok(list_completion(
            format!("{kept}\n{}", cap_marker(&format_cap_size(super::common::output_max_bytes()), "", None, "narrow path or lower depth")),
            false,
            true,
        ));
    }
    Ok(list_completion(text, complete, true))
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "tests build real work trees and inspect filesystem metadata")]
mod list_audit_tests {
    use std::sync::Arc;

    use mixdog_core_api::domain::tool::Tool;
    use mixdog_workspace::localfs::LocalFileService;
    use serde_json::json;

    use super::super::tests::{context_seeded, context_seeded_local, small_dir, text_of};
    use super::{ListTool, iso_utc};

    #[tokio::test]
    async fn list_lists_real_bracketed_directory_instead_of_glob_search() {
        let (_dir, root) = small_dir();
        let ctx = context_seeded_local(
            &root,
            Arc::new(LocalFileService::new()),
            vec![("[id]/a.ts".to_owned(), b"export {};\n".to_vec()), ("{slug}/b.ts".to_owned(), b"export {};\n".to_vec())],
        );
        let list = ListTool::new();
        let (is_error, bracketed) = text_of(list.call(&ctx, json!({ "path": "[id]" })).await);
        assert!(!is_error, "{bracketed}");
        assert_eq!(bracketed, "a.ts\tfile");

        let (is_error, braced) = text_of(list.call(&ctx, json!({ "path": "{slug}" })).await);
        assert!(!is_error, "{braced}");
        assert_eq!(braced, "b.ts\tfile");
    }

    #[tokio::test]
    async fn list_pages_at_hundred_entries_by_default_and_supports_unlimited_limit_zero() {
        let (_dir, root) = small_dir();
        let seeds: Vec<(String, Vec<u8>)> = (0..300).map(|i| (format!("f{i:03}.txt"), b"x\n".to_vec())).collect();
        let ctx = context_seeded_local(&root, Arc::new(LocalFileService::new()), seeds);
        let (is_error, paged) = text_of(ListTool::new().call(&ctx, json!({})).await);
        assert!(!is_error, "{paged}");
        let paged_lines: Vec<&str> = paged.lines().collect();
        assert_eq!(paged_lines.len(), 101, "{paged}");
        assert!(paged.contains("[entries 1-100 of 300; offset:100 for more]"), "{paged}");

        let (is_error, all) = text_of(ListTool::new().call(&ctx, json!({ "limit": 0 })).await);
        assert!(!is_error, "{all}");
        let all_lines: Vec<&str> = all.lines().collect();
        assert_eq!(all_lines.len(), 300, "{all}");
        assert!(!all.contains("[entries ") && !all.contains("[output capped"), "{all}");
    }

    #[tokio::test]
    async fn list_declares_include_noise_in_schema_and_shows_noise_dirs() {
        let list = ListTool::new();
        assert_eq!(list.spec().input_schema["properties"]["include_noise"]["type"], json!("boolean"));
        let (_dir, root) = small_dir();
        let ctx = context_seeded_local(
            &root,
            Arc::new(LocalFileService::new()),
            vec![("node_modules/pkg/index.js".to_owned(), b"1\n".to_vec()), ("keep.txt".to_owned(), b"2\n".to_vec())],
        );
        let (is_error, shown) = text_of(list.call(&ctx, json!({ "include_noise": true })).await);
        assert!(!is_error, "{shown}");
        assert!(shown.lines().any(|l| l == "node_modules\tdir"), "{shown}");
        assert!(!shown.contains("noise entries excluded"), "{shown}");
    }

    #[tokio::test]
    async fn list_meta_on_hundred_rows_matches_per_row_stat() {
        let (_dir, root) = small_dir();
        let seeds: Vec<(String, Vec<u8>)> = (0..100).map(|i| (format!("r{i:02}.txt"), format!("row {i}\n").repeat((i % 4) + 1).into_bytes())).collect();
        let ctx = context_seeded_local(&root, Arc::new(LocalFileService::new()), seeds);
        let (is_error, text) = text_of(ListTool::new().call(&ctx, json!({ "meta": true })).await);
        assert!(!is_error, "{text}");
        let rows: Vec<&str> = text.lines().collect();
        assert_eq!(rows.len(), 100, "{text}");
        for (i, row) in rows.iter().enumerate() {
            let name = format!("r{i:02}.txt");
            let cols: Vec<&str> = row.split('\t').collect();
            let meta = std::fs::symlink_metadata(root.as_path().join(&name)).unwrap();
            let expected_mtime = meta.modified().ok().map(iso_utc).unwrap_or_else(|| "?".to_owned());
            let expected_lines = ((i % 4) + 1).to_string();
            assert_eq!(cols[0], name, "{row}");
            assert_eq!(cols[1], "file", "{row}");
            assert_eq!(cols[2], meta.len().to_string(), "{row}");
            assert_eq!(cols[3], expected_mtime, "{row}");
            if cfg!(windows) {
                assert_eq!(cols.len(), 5, "{row}");
                assert_eq!(cols[4], expected_lines, "{row}");
            } else {
                assert_eq!(cols.len(), 6, "{row}");
                assert_eq!(cols[5], expected_lines, "{row}");
            }
        }
    }

    #[tokio::test]
    async fn list_of_single_file_uses_project_relative_path() {
        let (_dir, root) = small_dir();
        let ctx = context_seeded_local(&root, Arc::new(LocalFileService::new()), vec![("sub/file.txt".to_owned(), b"ok\n".to_vec())]);
        let (is_error, text) = text_of(ListTool::new().call(&ctx, json!({ "path": "sub/file.txt" })).await);
        assert!(!is_error, "{text}");
        assert_eq!(text, "sub/file.txt\tfile");
    }

    #[tokio::test]
    async fn list_deep_noise_filter_counts_noise_and_ignores_case_on_windows() {
        let (_dir, root) = small_dir();
        let noise_dir = if cfg!(windows) { "sub/NODE_MODULES/a.js" } else { "sub/node_modules/a.js" };
        let ctx = context_seeded_local(
            &root,
            Arc::new(LocalFileService::new()),
            vec![(noise_dir.to_owned(), b"x\n".to_vec()), ("sub/keep.txt".to_owned(), b"y\n".to_vec())],
        );
        let (is_error, text) = text_of(ListTool::new().call(&ctx, json!({ "path": ".", "depth": 2 })).await);
        assert!(!is_error, "{text}");
        assert!(text.lines().any(|l| l == "sub/keep.txt\tfile"), "{text}");
        assert!(!text.to_lowercase().contains("node_modules"), "{text}");
        assert!(text.contains("1 noise entries excluded (include_noise:true to show)"), "{text}");
    }

    use std::collections::VecDeque;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

    use async_trait::async_trait;
    use mixdog_core_api::domain::common::{AbsPath, EventSource};
    use mixdog_core_api::domain::fs::{
        DirEntry, EntryKind, FileBytes, FileService, FileStat, FsError, FsErrorKind, LocatorStat, ReadRange, SearchMatch, SearchRequest, WalkRequest,
        WriteRequest,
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
    async fn find_uses_batched_dir_admit_and_lstat_for_walked_regular_entries() {
        let (_dir, root) = small_dir();
        let dirs = 20usize;
        let per_dir = 100usize;
        for d in 0..dirs {
            let sub = root.as_path().join(format!("d{d:02}"));
            std::fs::create_dir_all(&sub).unwrap();
            for f in 0..per_dir {
                std::fs::write(sub.join(format!("f{f:03}.txt")), b"payload\n").unwrap();
            }
        }
        let state = Arc::new(ListSpyState::default());
        let service = Arc::new(ListSpyFileService { inner: Arc::new(LocalFileService::new()), state: state.clone() });
        let ctx = context_seeded(&root, service, Vec::new()).await;

        let (is_error, text) = text_of(ListTool::new().call(&ctx, json!({ "mode": "find", "path": ".", "name": "*.txt" })).await);
        let stat_calls = state.stat_for_locator.load(AtomicOrdering::Relaxed);
        let lstat_calls = state.lstat_for_locator.load(AtomicOrdering::Relaxed);
        assert!(!is_error, "{text}");
        assert!(text.contains("[entries 1-100 of 2000; offset:100 for more]"), "{text}");
        // Only the root directory probe should use following stat_for_locator; regular files use non-following lstat.
        assert_eq!(stat_calls, 1, "walked regular files must not reach following stat_for_locator (got {stat_calls})");
        assert_eq!(lstat_calls, dirs * per_dir, "walked regular files must be stamped via lstat_for_locator (got {lstat_calls})");

        // Glob-shaped `path` (which routes to find_files) and directory entries also avoid following stat_for_locator.
        state.stat_for_locator.store(0, AtomicOrdering::Relaxed);
        state.lstat_for_locator.store(0, AtomicOrdering::Relaxed);
        let (is_error, glob_text) = text_of(ListTool::new().call(&ctx, json!({ "path": "**/*.txt" })).await);
        assert!(!is_error, "{glob_text}");
        assert!(glob_text.contains("[entries 1-100 of 2000; offset:100 for more]"), "{glob_text}");
        // 1 failed stat_for_locator on the glob string `**/*.txt` (to check if it's a literal dir) + 1 on root `.`.
        assert_eq!(state.stat_for_locator.load(AtomicOrdering::Relaxed), 2);
        assert_eq!(state.lstat_for_locator.load(AtomicOrdering::Relaxed), dirs * per_dir);

        state.stat_for_locator.store(0, AtomicOrdering::Relaxed);
        state.lstat_for_locator.store(0, AtomicOrdering::Relaxed);
        let (is_error, all_text) = text_of(ListTool::new().call(&ctx, json!({ "mode": "find", "path": ".", "name": "*" })).await);
        assert!(!is_error, "{all_text}");
        assert_eq!(state.stat_for_locator.load(AtomicOrdering::Relaxed), 1, "walked directories must also use lstat");
        assert_eq!(state.lstat_for_locator.load(AtomicOrdering::Relaxed), dirs + dirs * per_dir);
    }

    #[test]
    fn find_keep_avoids_redundant_ancestor_matching_on_unblocked_paths() {
        let root = std::path::PathBuf::from(if cfg!(windows) { r"C:\work\repo" } else { "/work/repo" });
        let name = super::NameMatch::new(Some("*.txt")).unwrap();
        let paths: Vec<std::path::PathBuf> =
            (0..20_000).map(|i| root.join("src").join("pkg").join("mod_a").join("sub").join(format!("file_{i:05}.txt"))).collect();
        let mut kept = 0usize;
        for path in &paths {
            if name.keeps(&root, path, None, false, false) {
                kept += 1;
            }
        }
        let evals = name.evals.load(AtomicOrdering::Relaxed);
        assert_eq!(kept, paths.len());
        assert_eq!(evals, paths.len(), "unblocked ancestors must not re-evaluate NameMatch (got {evals} for {} entries)", paths.len());

        // Path-qualified pattern also skips unblocked ancestors while enforcing noise/hidden whitelist rules.
        let path_name = super::NameMatch::new(Some("node_modules/pkg/*.js")).unwrap();
        assert!(!path_name.keeps(&root, &root.join("node_modules/pkg/a.js"), None, false, false));
        assert!(path_name.keeps(&root, &root.join("node_modules/pkg/a.js"), None, false, true));
        let whitelisted = super::NameMatch::new(Some("**/pkg*")).unwrap();
        assert!(whitelisted.keeps(&root, &root.join("node_modules/pkg/pkg.js"), None, false, false));
        assert!(!whitelisted.keeps(&root, &root.join("node_modules/other/pkg.js"), None, false, false));
        let none_name = super::NameMatch::new(None).unwrap();
        assert!(none_name.keeps(&root, &root.join("node_modules/direct"), None, false, false));
        assert!(!none_name.keeps(&root, &root.join("node_modules/direct/nested.js"), None, false, false));
        assert!(!none_name.keeps(&root, &root.join(".hidden"), None, false, false));
        assert!(none_name.keeps(&root, &root.join(".hidden"), None, true, false));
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

    #[tokio::test]
    async fn deep_list_falls_back_when_native_walk_yields_no_entries_on_error() {
        let (_dir, root) = small_dir();
        std::fs::create_dir_all(root.as_path().join("sub")).unwrap();
        std::fs::write(root.as_path().join("sub/a.txt"), b"ok\n").unwrap();

        let state = Arc::new(ListSpyState::default());
        *state.synthetic_walk.lock().unwrap() = Some(vec![Err(FsError::new(FsErrorKind::PermissionDenied, Some(root.clone())))]);
        let service = Arc::new(ListSpyFileService { inner: Arc::new(LocalFileService::new()), state: state.clone() });
        let ctx = context_seeded(&root, service, Vec::new()).await;

        let (is_error, text) = text_of(ListTool::new().call(&ctx, json!({ "path": ".", "depth": 2 })).await);
        assert!(!is_error, "{text}");
        assert!(text.contains("sub/a.txt\tfile"), "{text}");
        assert_eq!(state.walk.load(AtomicOrdering::Relaxed), 1);
        assert!(state.list_dir.load(AtomicOrdering::Relaxed) >= 2, "incomplete native walk must fall back to collect_rows");
    }
}
