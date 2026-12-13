//! `list` mode `find`: an inventory under a base filtered by name, type, size and modified window, sorted and paged.

use super::*;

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

pub(super) struct FoundRow {
    pub(super) path: AbsPath,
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
pub(super) struct FindFilter {
    kind: TypeFilter,
    min_size: Option<f64>,
    max_size: Option<f64>,
    after: Option<f64>,
    before: Option<f64>,
}

impl FindFilter {
    pub(super) fn parse(args: &JsonValue) -> Result<Self, ToolError> {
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
pub(super) struct NameMatch {
    compiled: Option<(regex::Regex, Option<regex::Regex>)>,
    lowered: Option<String>,
    has_path: bool,
    #[cfg(test)]
    pub(super) evals: std::sync::atomic::AtomicUsize,
}

impl NameMatch {
    pub(super) fn new(pattern: Option<&str>) -> Result<Self, ToolError> {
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
    pub(super) fn keeps(&self, root: &std::path::Path, path: &std::path::Path, depth: Option<usize>, hidden: bool, include_noise: bool) -> bool {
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

/// Non-following stat for a walked candidate whose directory passed [`super::super::common::admit_dirs`]: walked regular files
/// and directories are checked via `lstat_for_locator` (binding admission to the object read), while any entry that
/// changed kind or was not walked as a plain file/dir runs full [`super::super::common::followable`] before `stat_for_locator`.
async fn stat_find_entry(ctx: &ToolContext, roots: &[String], allowed_dirs: &HashSet<PathBuf>, entry: &DirEntry) -> Option<(Option<LocatorStat>, bool)> {
    let walked_dir = match entry.kind {
        EntryKind::File => entry.path.as_path().parent(),
        EntryKind::Dir => Some(entry.path.as_path()),
        EntryKind::Symlink | EntryKind::Special => None,
    };
    if let Some(dir) = walked_dir {
        if !allowed_dirs.contains(dir) {
            return None;
        }
        if entry.kind == EntryKind::File
            && super::super::path_admit::judge(roots, &entry.path.as_path().to_string_lossy(), super::super::path_admit::Access::Read).is_some()
        {
            return None;
        }
        return match mixdog_rt::time::timeout(FIND_STAT_DEADLINE, ctx.files.lstat_for_locator(ctx.io.interactive, entry.path.clone())).await {
            Ok(Ok(stat)) if stat.kind == entry.kind => Some((Some(stat), false)),
            Ok(Ok(stat)) => {
                if !super::super::common::followable(ctx, &entry.path).await {
                    return None;
                }
                Some((follow_stat(ctx, &entry.path).await, stat.kind == EntryKind::Symlink))
            }
            Ok(Err(_)) | Err(_) => Some((None, false)),
        };
    }
    if !super::super::common::followable(ctx, &entry.path).await {
        return None;
    }
    Some((follow_stat(ctx, &entry.path).await, entry.kind == EntryKind::Symlink))
}

/// The following stat of a candidate, `None` when it fails or does not answer within [`FIND_STAT_DEADLINE`].
async fn follow_stat(ctx: &ToolContext, path: &AbsPath) -> Option<LocatorStat> {
    mixdog_rt::time::timeout(FIND_STAT_DEADLINE, ctx.files.stat_for_locator(ctx.io.interactive, path.clone())).await.ok().and_then(Result::ok)
}

/// Node `statPathsForMtime(candidates, …, 64, { deadlineMs: FIND_STAT_DEADLINE_MS })`: 64 stats at a time, each bounded by
/// the metadata deadline; one that fails or does not answer in time is listed with `-`, or left out when a size, type or
/// date filter needs its metadata. Returns the rows, how many had no metadata, and whether the answer is cache-safe.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
pub(super) async fn stat_candidates(
    ctx: &ToolContext,
    entries: Vec<DirEntry>,
    filter: &FindFilter,
    cache_safe: bool,
) -> Result<(Vec<FoundRow>, usize, bool), ToolError> {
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
    let allowed_dirs = guarded(ctx, "list", super::super::common::admit_dirs(ctx, dirs.into_iter().collect())).await??;
    let roots = super::super::path_admit::roots_of(ctx.cwd.as_path());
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

pub(in crate::fs) fn uses_relative_time(args: &JsonValue) -> bool {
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
/// `executeFindFilesTool`, which `list` answers with for `mode: "find"` and for a glob-shaped `path` with no `name`: an rg
/// inventory under the static base (`--files --directories --no-ignore`, the noise-tree excludes, `--iglob` of the rest),
/// filtered by the name (a glob when it holds a wildcard, else a case-insensitive substring), the type, the size and the
/// modified window, sorted (newest first unless `sort` says otherwise) and paged.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
pub(super) async fn find_files(ctx: &ToolContext, args: &JsonValue) -> ToolOutcome {
    let raw = super::super::common::optional_path_arg(args, "path", |got| format!("Error: list arg \"path\" must be string (got {got})"))?.unwrap_or(".");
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
    let root = match super::super::read::guarded_target(ctx, &input).await? {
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
    let walked = super::super::search::walk_inventory(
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
